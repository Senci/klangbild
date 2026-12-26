//! The analysis thread: drains the capture ring, or audits a file.

use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::Ordering,
        mpsc::{Receiver, RecvTimeoutError},
    },
    time::Duration,
};

use klangbild_core::AnalysisConfig;

use crate::{
    analysis::Analyzer,
    audit,
    capture::rt::{Block, StreamShared},
    events::Events,
};

pub(crate) enum Job {
    /// A new capture stream; replaces the previous one.
    Stream {
        epoch: u64,
        blocks: rtrb::Consumer<Block>,
        shared: Arc<StreamShared>,
    },
    Stop,
    Configure(AnalysisConfig),
    ResetMeters,
    Audit {
        epoch: u64,
        path: PathBuf,
    },
    Shutdown,
}

/// Turns ring blocks into analyzer input, keeping track of what is missing.
pub(crate) struct Live {
    epoch: u64,
    blocks: rtrb::Consumer<Block>,
    shared: Arc<StreamShared>,
    analyzer: Option<Analyzer>,
    /// Dropped frames at the last meter reset.
    dropped_base: u64,
    pcm: Vec<f32>,
}

impl Live {
    pub fn new(epoch: u64, blocks: rtrb::Consumer<Block>, shared: Arc<StreamShared>) -> Self {
        Self {
            epoch,
            blocks,
            shared,
            analyzer: None,
            dropped_base: 0,
            pcm: Vec::new(),
        }
    }

    fn reset_meters(&mut self) {
        self.dropped_base = self.shared.dropped.load(Ordering::Relaxed);
        if let Some(analyzer) = &mut self.analyzer {
            analyzer.reset_meters();
        }
    }

    /// Analyses what is in the ring now; false if it was empty.
    pub fn drain(&mut self, config: AnalysisConfig, events: &Events) -> bool {
        let available = self.blocks.slots();
        for _ in 0..available {
            let Ok(block) = self.blocks.pop() else { break };
            // Published before the first block was pushed.
            let rate = self.shared.rate.load(Ordering::Acquire);
            let channels = self.shared.channels.load(Ordering::Acquire) as usize;
            let epoch = self.epoch;
            let analyzer = self
                .analyzer
                .get_or_insert_with(|| Analyzer::new(rate, channels, epoch, config));
            if block.frame != analyzer.frame() || block.gap_before {
                analyzer.gap(block.frame.saturating_sub(analyzer.frame()));
            }
            analyzer.dropped_frames = self
                .shared
                .dropped
                .load(Ordering::Relaxed)
                .saturating_sub(self.dropped_base);
            self.pcm.clear();
            for frame in &block.pcm[..block.frames as usize] {
                self.pcm.extend_from_slice(&frame[..channels]);
            }
            analyzer.ingest(&self.pcm, &mut |event| events.push_current(epoch, event));
        }
        available > 0
    }
}

pub(crate) fn run(jobs: Receiver<Job>, events: Arc<Events>) {
    let mut config = AnalysisConfig::default();
    let mut live: Option<Live> = None;
    let mut busy = false;
    loop {
        // Sleep on the channel when there is no stream; poll about every
        // millisecond when there is one, because the audio thread never wakes us.
        let job = if live.is_none() {
            jobs.recv().map_err(|_| RecvTimeoutError::Disconnected)
        } else {
            jobs.recv_timeout(Duration::from_millis(if busy { 0 } else { 1 }))
        };
        match job {
            Ok(Job::Stream {
                epoch,
                blocks,
                shared,
            }) => live = Some(Live::new(epoch, blocks, shared)),
            Ok(Job::Stop) => live = None,
            Ok(Job::Configure(new)) => {
                config = new;
                if let Some(analyzer) = live.as_mut().and_then(|l| l.analyzer.as_mut()) {
                    analyzer.configure(config);
                }
            }
            Ok(Job::ResetMeters) => {
                if let Some(live) = &mut live {
                    live.reset_meters();
                }
            }
            Ok(Job::Audit { epoch, path }) => {
                live = None;
                audit::run(path, epoch, &events);
            }
            Ok(Job::Shutdown) | Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => {}
        }
        busy = live
            .as_mut()
            .is_some_and(|live| live.drain(config, &events));
    }
}

#[cfg(test)]
mod tests {
    use klangbild_core::{Event, Reading};

    use super::*;
    use crate::capture::rt::{BLOCK, Broken, RING_BLOCKS, RtWriter};

    fn setup() -> (RtWriter, Live, Arc<Events>) {
        let shared = Arc::new(StreamShared::default());
        shared.rate.store(48_000, Ordering::Relaxed);
        shared.channels.store(1, Ordering::Relaxed);
        shared.ready.store(true, Ordering::Release);
        let (writer, blocks) = RtWriter::new(shared.clone());
        let events = Arc::new(Events::new(Arc::new(|| {})));
        let epoch = events.next_epoch();
        (writer, Live::new(epoch, blocks, shared), events)
    }

    fn feed(writer: &mut RtWriter, value: f32, frames: usize) {
        let data: Vec<u8> = std::iter::repeat_n(value, frames)
            .flat_map(f32::to_le_bytes)
            .collect();
        writer.chunk(&data, 0, data.len() as u32, 4, Broken::default());
    }

    fn drain(live: &mut Live, events: &Events) -> Vec<Event> {
        live.drain(AnalysisConfig::default(), events);
        std::iter::from_fn(|| events.pop()).collect()
    }

    #[test]
    fn ring_overflow_reaches_the_ui_as_counted_loss() {
        let (mut writer, mut live, events) = setup();
        // The worker stalls: two blocks more than the ring holds.
        for _ in 0..RING_BLOCKS + 2 {
            feed(&mut writer, 0.5, BLOCK);
        }
        drain(&mut live, &events);
        for _ in 0..RING_BLOCKS {
            feed(&mut writer, 0.5, BLOCK);
        }
        let out = drain(&mut live, &events);
        let meters = out
            .iter()
            .find_map(|e| match e {
                Event::Meters(m) => Some(m),
                _ => None,
            })
            .unwrap();
        assert_eq!(meters.dropped_frames, 2 * BLOCK as u64);
        assert!(matches!(
            meters.channels[0].true_peak_dbtp,
            Reading::Partial(_)
        ));
        assert!(
            out.iter()
                .any(|e| matches!(e, Event::Spectrum(row) if row.gap_before))
        );
        let analyzed = live.analyzer.as_ref().unwrap().frame();
        assert_eq!(analyzed, ((2 * RING_BLOCKS + 2) * BLOCK) as u64);

        live.reset_meters();
        for _ in 0..8 {
            feed(&mut writer, 0.5, BLOCK);
        }
        let meters = drain(&mut live, &events)
            .into_iter()
            .find_map(|e| match e {
                Event::Meters(m) => Some(m),
                _ => None,
            })
            .unwrap();
        assert_eq!(meters.dropped_frames, 0);
    }

    #[test]
    fn results_of_an_ended_session_are_discarded() {
        let (mut writer, mut live, events) = setup();
        for _ in 0..16 {
            feed(&mut writer, 0.5, BLOCK);
        }
        events.next_epoch();
        assert!(drain(&mut live, &events).is_empty());
    }
}
