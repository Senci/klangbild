//! The analysis thread: drains the capture ring, or audits a file.

use std::{
    path::PathBuf,
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use klangbild_core::{AnalysisConfig, AuditId, Demand};

use crate::{
    analysis::Analyzer,
    audit,
    capture::rt::{Block, StreamShared},
    events::Events,
    mailbox::Mailbox,
};

/// What the worker is to measure; configuration, meter reset and shutdown
/// travel in their own slots of the mailbox.
pub(crate) enum Job {
    /// A new capture stream; replaces the previous one.
    Stream {
        epoch: u64,
        blocks: rtrb::Consumer<Block>,
        shared: Arc<StreamShared>,
    },
    Stop,
    Audit {
        epoch: u64,
        id: AuditId,
        path: PathBuf,
    },
}

/// What streams are analysed for, now and later.
#[derive(Default)]
pub(crate) struct Wishes {
    config: AnalysisConfig,
    demand: Demand,
}

/// Turns ring blocks into analyzer input, keeping track of what is missing.
pub(crate) struct Live {
    epoch: u64,
    blocks: rtrb::Consumer<Block>,
    shared: Arc<StreamShared>,
    analyzer: Option<Analyzer>,
    /// Dropped frames at the last meter reset.
    dropped_base: u64,
    /// Losses already published.
    losses: u64,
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
            losses: 0,
            pcm: Vec::new(),
        }
    }

    fn reset_meters(&mut self) {
        self.dropped_base = self.shared.dropped.load(Ordering::Relaxed);
        if let Some(analyzer) = &mut self.analyzer {
            analyzer.reset_meters();
        }
    }

    /// The analyzer, created for the format published before the first block or
    /// loss, with the loss count brought up to date.
    fn analyzer(&mut self, wishes: &Wishes) -> &mut Analyzer {
        let analyzer = self.analyzer.get_or_insert_with(|| {
            let rate = self.shared.rate.load(Ordering::Acquire);
            let channels = self.shared.channels.load(Ordering::Acquire) as usize;
            let mut analyzer = Analyzer::new(rate, channels, self.epoch, wishes.config);
            analyzer.observe(&wishes.demand);
            analyzer
        });
        analyzer.dropped_frames = self
            .shared
            .dropped
            .load(Ordering::Relaxed)
            .saturating_sub(self.dropped_base);
        analyzer
    }

    /// Analyses what is in the ring now; false if it was empty.
    pub fn drain(&mut self, wishes: &Wishes, events: &Events) -> bool {
        let epoch = self.epoch;
        let mut publish = |event| events.push_current(epoch, event);
        let available = self.blocks.slots();
        for _ in 0..available {
            let Ok(block) = self.blocks.pop() else { break };
            let channels = self.shared.channels.load(Ordering::Acquire) as usize;
            let mut pcm = std::mem::take(&mut self.pcm);
            pcm.clear();
            for frame in &block.pcm[..block.frames as usize] {
                pcm.extend_from_slice(&frame[..channels]);
            }
            let analyzer = self.analyzer(wishes);
            if block.frame != analyzer.frame() || block.gap_before {
                analyzer.gap(block.frame.saturating_sub(analyzer.frame()));
            }
            analyzer.ingest(&pcm, &mut publish);
            self.pcm = pcm;
        }
        // Checked after the ring: the block that would carry the loss may never
        // come.
        let losses = self.shared.losses.load(Ordering::Acquire);
        if losses != self.losses {
            self.losses = losses;
            self.analyzer(wishes).lost(&mut publish);
        }
        available > 0
    }
}

pub(crate) fn run(jobs: Arc<Mailbox<Job>>, events: Arc<Events>) {
    let mut wishes = Wishes::default();
    let mut live: Option<Live> = None;
    let mut busy = false;
    loop {
        // Sleep on the mailbox when there is no stream; poll about every
        // millisecond when there is one, because the audio thread never wakes us.
        let timeout = live
            .is_some()
            .then(|| Duration::from_millis(if busy { 0 } else { 1 }));
        let pending = jobs.wait(timeout);
        if pending.shutdown {
            return;
        }
        if let Some(new) = pending.configure {
            wishes.config = new;
            if let Some(analyzer) = live.as_mut().and_then(|l| l.analyzer.as_mut()) {
                analyzer.configure(new);
            }
        }
        if let Some(new) = pending.observe {
            if let Some(analyzer) = live.as_mut().and_then(|l| l.analyzer.as_mut()) {
                analyzer.observe(&new);
            }
            wishes.demand = new;
        }
        match pending.source {
            Some(Job::Stream {
                epoch,
                blocks,
                shared,
            }) => live = Some(Live::new(epoch, blocks, shared)),
            Some(Job::Stop) => live = None,
            Some(Job::Audit { epoch, id, path }) => {
                live = None;
                audit::run(id, path, epoch, &events);
            }
            None => {}
        }
        if pending.reset_meters
            && let Some(live) = &mut live
        {
            live.reset_meters();
        }
        busy = live
            .as_mut()
            .is_some_and(|live| live.drain(&wishes, &events));
    }
}

#[cfg(test)]
mod tests {
    use klangbild_core::{BASS_FFT_SIZE, BASS_HOP, Event, Meters, Projection, Reading, Series};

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
        live.drain(&Wishes::default(), events);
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

    fn meters(events: &[Event]) -> Option<&Meters> {
        events.iter().find_map(|e| match e {
            Event::Meters(m) => Some(m),
            _ => None,
        })
    }

    #[test]
    fn resetting_live_meters_restarts_loudness_without_restarting_the_stream() {
        let (mut writer, mut live, events) = setup();
        for _ in 0..300 {
            feed(&mut writer, 0.5, BLOCK);
            live.drain(&Wishes::default(), &events);
        }
        let before = drain(&mut live, &events);
        assert!(matches!(
            meters(&before).unwrap().loudness.integrated,
            Reading::Valid(_)
        ));
        let frame = live.analyzer.as_ref().unwrap().frame();
        live.reset_meters();
        assert_eq!(live.analyzer.as_ref().unwrap().frame(), frame);
        for _ in 0..8 {
            feed(&mut writer, 0.1, BLOCK);
        }
        let first = drain(&mut live, &events);
        let first = meters(&first).unwrap();
        assert_eq!(first.loudness.integrated, Reading::Pending);
        assert!(first.channels[0].max_peak_dbfs < -19.0);
        for _ in 0..300 {
            feed(&mut writer, 0.1, BLOCK);
            live.drain(&Wishes::default(), &events);
        }
        let after = drain(&mut live, &events);
        assert!(matches!(
            meters(&after).unwrap().loudness.integrated,
            Reading::Valid(_)
        ));
        assert!(live.analyzer.as_ref().unwrap().frame() > frame);
    }

    /// A chunk the graph flags as corrupted, after which nothing more arrives.
    fn corrupt(writer: &mut RtWriter, frames: usize) {
        let data = vec![0; frames * 4];
        let broken = Broken {
            corrupted: true,
            discontinuity: false,
        };
        writer.chunk(&data, 0, data.len() as u32, 4, broken);
    }

    #[test]
    fn a_loss_shows_without_any_further_audio() {
        let (mut writer, mut live, events) = setup();
        for _ in 0..300 {
            feed(&mut writer, 0.5, BLOCK);
            live.drain(&Wishes::default(), &events);
        }
        let before = drain(&mut live, &events);
        assert!(matches!(
            meters(&before).unwrap().loudness.integrated,
            Reading::Valid(_)
        ));
        let end = meters(&before).unwrap().end;

        corrupt(&mut writer, BLOCK);
        let after = drain(&mut live, &events);
        let shown = meters(&after).expect("the loss is published");
        assert_eq!(shown.dropped_frames, BLOCK as u64);
        assert!(matches!(shown.loudness.integrated, Reading::Partial(_)));
        assert!(matches!(
            shown.channels[0].true_peak_dbtp,
            Reading::Partial(_)
        ));
        // Nothing was analysed or spliced on the way.
        assert!(shown.end.frame >= end.frame && shown.end.frame <= 300 * BLOCK as u64);
        assert_eq!(after.len(), 1, "{after:?}");
        assert!(drain(&mut live, &events).is_empty(), "published once");

        // Audio resumes: the gap is applied where it happened.
        for _ in 0..16 {
            feed(&mut writer, 0.5, BLOCK);
        }
        let resumed = drain(&mut live, &events);
        assert_eq!(meters(&resumed).unwrap().dropped_frames, BLOCK as u64);
        assert!(
            resumed
                .iter()
                .any(|e| matches!(e, Event::Spectrum(row) if row.gap_before))
        );
        let analyzed = live.analyzer.as_ref().unwrap().frame();
        assert_eq!(analyzed, 317 * BLOCK as u64);
    }

    #[test]
    fn a_loss_before_the_first_block_or_of_unknown_length_shows_too() {
        let (mut writer, mut live, events) = setup();
        corrupt(&mut writer, BLOCK);
        let out = drain(&mut live, &events);
        assert_eq!(meters(&out).unwrap().dropped_frames, BLOCK as u64);

        for _ in 0..8 {
            feed(&mut writer, 0.5, BLOCK);
            live.drain(&Wishes::default(), &events);
        }
        live.reset_meters();
        drain(&mut live, &events);
        for loss in [|w: &mut RtWriter| corrupt(w, 0), RtWriter::unreadable] {
            loss(&mut writer);
            let out = drain(&mut live, &events);
            let shown = meters(&out).expect("the loss is published");
            assert!(matches!(
                shown.channels[0].true_peak_dbtp,
                Reading::Partial(_)
            ));
            live.reset_meters();
        }
    }

    #[test]
    fn a_loss_at_the_end_of_a_full_ring_shows() {
        let (mut writer, mut live, events) = setup();
        // The source delivers two blocks more than fit, then stops.
        for _ in 0..RING_BLOCKS + 2 {
            feed(&mut writer, 0.5, BLOCK);
        }
        let out = drain(&mut live, &events);
        let shown = meters(&out).unwrap();
        assert_eq!(shown.dropped_frames, 2 * BLOCK as u64);
        assert!(matches!(
            shown.channels[0].true_peak_dbtp,
            Reading::Partial(_)
        ));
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

    #[test]
    fn a_demand_holds_for_later_streams() {
        let wishes = Wishes {
            demand: Demand {
                spectra: vec![Projection::Side, Projection::Left],
                bass: vec![Projection::Side],
                wave: true,
            },
            ..Wishes::default()
        };
        // Also one that has begun before anything was known about its format.
        for channels in [2, 1, 2] {
            let (mut writer, mut live, events) = setup();
            live.shared.channels.store(channels, Ordering::Relaxed);
            for _ in 0..16 {
                let data = [0.5f32.to_le_bytes(); BLOCK * 2].concat();
                let size = BLOCK * channels as usize * 4;
                writer.chunk(
                    &data[..size],
                    0,
                    size as u32,
                    4 * channels as i32,
                    Broken::default(),
                );
            }
            live.drain(&wishes, &events);
            let mut frames = 0;
            let rows = std::iter::from_fn(|| events.pop()).filter_map(|event| match event {
                Event::Spectrum(row) => Some(row),
                Event::Wave { blocks, .. } => {
                    frames += blocks.iter().map(|it| it.frames as usize).sum::<usize>();
                    None
                }
                _ => None,
            });
            let expected = match channels {
                1 => vec![Projection::Stereo],
                _ => vec![Projection::Left, Projection::Side],
            };
            let (mut count, mut bass) = (0, 0);
            for row in rows {
                let found: Vec<_> = row.spectra.iter().map(|s| s.projection).collect();
                if row.series == Series::Bass {
                    assert_eq!(found, expected[expected.len() - 1..]);
                    bass += 1;
                    continue;
                }
                assert_eq!(found, expected);
                count += 1;
            }
            assert!(count > 0);
            assert_eq!(
                bass,
                (16 * BLOCK + BASS_HOP).saturating_sub(BASS_FFT_SIZE) / BASS_HOP
            );
            assert_eq!(frames, 16 * BLOCK / 512 * 512);
        }
    }

    #[test]
    fn a_meter_reset_neither_swallows_nor_invents_a_loss() {
        let wishes = Wishes {
            demand: Demand {
                spectra: vec![Projection::Stereo],
                bass: vec![Projection::Stereo],
                wave: true,
            },
            ..Wishes::default()
        };
        for loses in [false, true] {
            // Before the loss is in the ring, before the worker has seen it, and after that but
            // before the bass can tell.
            for reset in [None, Some(0), Some(1), Some(2)] {
                let (mut writer, mut live, events) = setup();
                let mut marks = [0; 3];
                let mut rows = [0; 3];
                let mut read = |live: &mut Live| {
                    live.drain(&wishes, &events);
                    for event in std::iter::from_fn(|| events.pop()) {
                        match event {
                            Event::Spectrum(row) => {
                                let series = usize::from(row.series == Series::Bass);
                                marks[series] += usize::from(row.gap_before);
                                rows[series] += 1;
                            }
                            Event::Wave { blocks, .. } => {
                                marks[2] += blocks.iter().filter(|it| it.gap_before).count();
                                rows[2] += blocks.len();
                            }
                            _ => {}
                        }
                    }
                };
                let mut play = |live: &mut Live, writer: &mut RtWriter, blocks| {
                    for _ in 0..blocks {
                        feed(writer, 0.5, BLOCK);
                        read(live);
                    }
                };
                let several = 40_000 / BLOCK;
                play(&mut live, &mut writer, several);
                if reset == Some(0) {
                    live.reset_meters();
                }
                if loses {
                    for _ in 0..RING_BLOCKS + 2 {
                        feed(&mut writer, 0.5, BLOCK);
                    }
                }
                if reset == Some(1) {
                    live.reset_meters();
                }
                play(&mut live, &mut writer, 2);
                if reset == Some(2) {
                    live.reset_meters();
                }
                play(&mut live, &mut writer, several);
                assert_eq!(marks, [usize::from(loses); 3], "{loses} {reset:?}");
                assert!(rows.iter().all(|count| *count > 10), "{rows:?}");
            }
        }
    }
}
