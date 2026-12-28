//! The analysis thread: drains the capture ring, or audits a file.

use std::{
    path::PathBuf,
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

use klangbild_core::{
    AnalysisConfig, AuditId, Demand, Event, ProfileEnd, ProfileId, ProfileState, Projection,
};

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
    /// Losses whose actual boundary has arrived on the ring.
    placed_losses: u64,
    /// Last counter-only loss published on the attack stream.
    attack_notice: u64,
    /// A profile job that waits for the format of the stream.
    waiting: Option<(ProfileId, Projection)>,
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
            placed_losses: 0,
            attack_notice: 0,
            waiting: None,
            pcm: Vec::new(),
        }
    }

    fn reset_meters(&mut self) {
        self.dropped_base = self.shared.dropped.load(Ordering::Relaxed);
        if let Some(analyzer) = &mut self.analyzer {
            analyzer.reset_meters();
        }
    }

    fn capture(&mut self, id: ProfileId, projection: Projection) {
        match &mut self.analyzer {
            Some(analyzer) => analyzer.capture(id, projection),
            None => self.waiting = Some((id, projection)),
        }
    }

    /// Which profile job runs or waits here.
    fn captures(&self) -> Option<ProfileId> {
        let waiting = self.waiting.map(|(id, _)| id);
        waiting.or_else(|| self.analyzer.as_ref()?.captures())
    }

    fn end_capture(&mut self, end: ProfileEnd) -> Option<Event> {
        if let Some((id, _)) = self.waiting.take() {
            return Some(failed(id, "nothing has arrived from the source yet"));
        }
        self.analyzer.as_mut()?.end_capture(end)
    }

    /// The analyzer, created for the format published before the first block or
    /// loss, with the loss count brought up to date.
    fn analyzer(&mut self, wishes: &Wishes) -> &mut Analyzer {
        let analyzer = self.analyzer.get_or_insert_with(|| {
            let rate = self.shared.rate.load(Ordering::Acquire);
            let channels = self.shared.channels.load(Ordering::Acquire) as usize;
            let mut analyzer = Analyzer::new(rate, channels, self.epoch, wishes.config);
            analyzer.observe(&wishes.demand);
            if let Some((id, projection)) = self.waiting.take() {
                analyzer.capture(id, projection);
            }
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
        // A job names itself, so its result counts also after the source has ended.
        let mut publish = |event| match event {
            Event::Profile { .. } => events.push(event),
            _ => events.push_current(epoch, event),
        };
        let available = self.blocks.slots();
        for _ in 0..available {
            let Ok(block) = self.blocks.pop() else { break };
            let channels = self.shared.channels.load(Ordering::Acquire) as usize;
            let mut pcm = std::mem::take(&mut self.pcm);
            pcm.clear();
            for frame in &block.pcm[..block.frames as usize] {
                pcm.extend_from_slice(&frame[..channels]);
            }
            let pending = self.attack_notice > self.placed_losses;
            let new_boundary = block.losses_before != self.placed_losses;
            self.placed_losses = block.losses_before;
            let still_pending = self.attack_notice > self.placed_losses;
            let analyzer = self.analyzer(wishes);
            if new_boundary || block.frame != analyzer.frame() || block.gap_before {
                analyzer.gap(block.frame.saturating_sub(analyzer.frame()));
                if pending && !still_pending {
                    analyzer.resume_attacks();
                }
            }
            analyzer.ingest(&pcm, &mut |event| {
                // A contiguous run that precedes the announced loss is still real PCM.
                // Analyse it, but do not offer triggers there after the early notice.
                if !still_pending || !matches!(event, Event::Attack(_)) {
                    publish(event);
                }
            });
            self.pcm = pcm;
        }
        // Checked after the ring: the block that would carry the loss may never
        // come.
        let losses = self.shared.losses.load(Ordering::Acquire);
        if losses != self.losses {
            self.losses = losses;
            self.analyzer(wishes).lost(&mut publish);
        }
        if losses > self.placed_losses
            && losses > self.attack_notice
            && let Some(notice) = self.analyzer(wishes).pending_attack_loss()
        {
            self.attack_notice = losses;
            publish(notice);
        }
        available > 0
    }
}

fn failed(id: ProfileId, why: &str) -> Event {
    let state = ProfileState::Failed(why.to_owned());
    Event::Profile { id, state }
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
        if pending.source.is_some()
            && let Some(live) = &mut live
        {
            // Whatever comes next is not the same source.
            let end = live.end_capture(ProfileEnd::Interrupted);
            end.into_iter().for_each(|event| events.push(event));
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
        if let Some((id, _, projection)) = pending.profiles.start {
            match &mut live {
                Some(live) => live.capture(id, projection),
                None => events.push(failed(id, "no source is running")),
            }
        }
        if let Some((id, keep)) = pending.profiles.end
            && let Some(live) = &mut live
            && live.captures() == Some(id)
        {
            let end = live.end_capture(ProfileEnd::Stopped);
            end.into_iter()
                .filter(|_| keep)
                .for_each(|event| events.push(event));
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

    fn attack_wishes() -> Wishes {
        Wishes {
            demand: Demand {
                attacks: true,
                ..Demand::default()
            },
            ..Wishes::default()
        }
    }

    fn attack_events(live: &mut Live, events: &Events) -> Vec<(klangbild_core::AttackKind, u64)> {
        live.drain(&attack_wishes(), events);
        std::iter::from_fn(|| events.pop())
            .filter_map(|e| match e {
                Event::Attack(attack) => Some((attack.kind, attack.at.frame)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn attack_reports_counter_only_loss_then_places_the_boundary_once() {
        use klangbild_core::AttackKind::{Estimate, LossPending, Resumed};
        let (mut writer, mut live, events) = setup();
        feed(&mut writer, 0.0, BLOCK);
        assert!(attack_events(&mut live, &events).is_empty());
        feed(&mut writer, 0.5, BLOCK);
        corrupt(&mut writer, BLOCK);
        assert_eq!(
            attack_events(&mut live, &events),
            [(Estimate, 240), (LossPending, 512)]
        );
        assert!(attack_events(&mut live, &events).is_empty());
        // The first complete loud block after the gap must not retrigger.
        feed(&mut writer, 0.5, BLOCK);
        feed(&mut writer, 0.0, BLOCK);
        feed(&mut writer, 0.5, BLOCK);
        assert_eq!(
            attack_events(&mut live, &events),
            [(Resumed, 768), (Estimate, 1248)]
        );
        assert!(attack_events(&mut live, &events).is_empty());
    }

    #[test]
    fn attack_does_not_double_announce_a_placed_loss_or_hide_the_next_trailing_loss() {
        use klangbild_core::AttackKind::{Gap, LossPending, Resumed};
        let (mut writer, mut live, events) = setup();
        feed(&mut writer, 0.0, BLOCK);
        writer.unreadable();
        feed(&mut writer, 0.0, BLOCK);
        assert_eq!(attack_events(&mut live, &events), [(Gap, 256)]);
        writer.unreadable();
        assert_eq!(attack_events(&mut live, &events), [(LossPending, 512)]);
        feed(&mut writer, 0.0, BLOCK);
        writer.unreadable();
        assert_eq!(
            attack_events(&mut live, &events),
            [(Resumed, 512), (LossPending, 768)]
        );
    }

    #[test]
    fn announced_live_loss_resumes_once_even_with_attack_demand_off() {
        use klangbild_core::AttackKind::{Estimate, LossPending, Resumed};
        let (mut writer, mut live, events) = setup();
        feed(&mut writer, 0.0, BLOCK);
        assert!(attack_events(&mut live, &events).is_empty());
        corrupt(&mut writer, BLOCK);
        assert_eq!(attack_events(&mut live, &events), [(LossPending, 256)]);

        let off = Wishes::default();
        live.analyzer(&off).observe(&off.demand);
        let drain_off = |live: &mut Live| {
            live.drain(&off, &events);
            std::iter::from_fn(|| events.pop())
                .filter_map(|ev| match ev {
                    Event::Attack(attack) => Some((attack.kind, attack.at.frame)),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert!(drain_off(&mut live).is_empty(), "no PCM has arrived");
        feed(&mut writer, 0.8, BLOCK);
        assert_eq!(drain_off(&mut live), [(Resumed, 512)]);
        assert!(drain_off(&mut live).is_empty());

        live.analyzer(&attack_wishes())
            .observe(&attack_wishes().demand);
        feed(&mut writer, 0.0, BLOCK);
        feed(&mut writer, 0.8, BLOCK);
        assert_eq!(attack_events(&mut live, &events), [(Estimate, 1008)]);
    }

    #[test]
    fn live_attack_demand_does_not_change_other_publications() {
        let replay = |attacks| {
            let (mut writer, mut live, events) = setup();
            let wishes = Wishes {
                demand: Demand {
                    attacks,
                    wave: true,
                    ..Demand::default()
                },
                ..Wishes::default()
            };
            let mut read = Vec::new();
            let mut received_attacks = 0;
            for i in 0..50 {
                feed(&mut writer, if i % 23 == 2 { 0.5 } else { 0.0 }, BLOCK);
                live.drain(&wishes, &events);
                for event in std::iter::from_fn(|| events.pop()) {
                    if matches!(event, Event::Attack(_)) {
                        received_attacks += 1;
                    } else {
                        read.push(format!("{event:?}"));
                    }
                }
            }
            (received_attacks, read)
        };
        let (off, ordinary) = replay(false);
        let (on, with_attacks) = replay(true);
        assert_eq!(off, 0);
        assert!(on > 0);
        assert!(ordinary.iter().any(|e| e.starts_with("Meters")));
        assert_eq!(ordinary, with_attacks);
    }

    #[test]
    fn attack_follows_ring_overflow_without_using_the_meter_reset_counter() {
        use klangbild_core::AttackKind::{LossPending, Resumed};
        let (mut writer, mut live, events) = setup();
        for _ in 0..RING_BLOCKS + 2 {
            feed(&mut writer, 0.0, BLOCK);
        }
        assert_eq!(
            attack_events(&mut live, &events),
            [(LossPending, (RING_BLOCKS * BLOCK) as u64)]
        );
        live.reset_meters();
        feed(&mut writer, 0.0, BLOCK);
        assert_eq!(
            attack_events(&mut live, &events),
            [(Resumed, ((RING_BLOCKS + 2) * BLOCK) as u64)]
        );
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
                bands: Vec::new(),
                wave: true,
                attacks: false,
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
                bands: Vec::new(),
                wave: true,
                attacks: false,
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

    /// Runs the thread itself and plays noise until `stop` says so. Returns all events of jobs.
    fn with_worker(act: impl FnOnce(&Mailbox<Job>, &dyn Fn(u64) -> Job, &dyn Fn() -> Vec<Event>)) {
        let jobs = Arc::new(Mailbox::default());
        let events = Arc::new(Events::new(Arc::new(|| {})));
        let thread = std::thread::spawn({
            let (jobs, events) = (jobs.clone(), events.clone());
            move || super::run(jobs, events)
        });
        let playing = Arc::new(std::sync::atomic::AtomicBool::new(true));
        // It only goes on while somebody looks, so that no job ends by itself in between.
        let budget = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let players = std::cell::RefCell::new(Vec::new());
        let stream = |frames: u64| {
            let shared = Arc::new(StreamShared::default());
            let (mut writer, blocks) = RtWriter::new(shared.clone());
            if frames > 0 {
                shared.rate.store(48_000, Ordering::Relaxed);
                shared.channels.store(1, Ordering::Relaxed);
                shared.ready.store(true, Ordering::Release);
                let (playing, budget) = (playing.clone(), budget.clone());
                players.borrow_mut().push(std::thread::spawn(move || {
                    // A square wave: a constant would have nothing in any band.
                    let mut left = frames;
                    let mut value = 0.5;
                    while left > 0 && playing.load(Ordering::Relaxed) {
                        // However slow the worker is, nothing gets lost.
                        if writer.room() < 2 || budget.load(Ordering::Relaxed) == 0 {
                            std::thread::sleep(Duration::from_millis(1));
                            continue;
                        }
                        budget.fetch_sub(1, Ordering::Relaxed);
                        feed(&mut writer, value, BLOCK);
                        value = -value;
                        left = left.saturating_sub(BLOCK as u64);
                    }
                }));
            }
            Job::Stream {
                epoch: events.next_epoch(),
                blocks,
                shared,
            }
        };
        let jobs_events = || {
            budget.store(16, Ordering::Relaxed);
            let all = std::iter::from_fn(|| events.pop());
            all.filter(|it| matches!(it, Event::Profile { .. }))
                .collect()
        };
        act(&jobs, &stream, &jobs_events);
        playing.store(false, Ordering::Relaxed);
        for player in players.into_inner() {
            player.join().unwrap();
        }
        jobs.post(|pending| pending.shutdown = true);
        thread.join().unwrap();
    }

    fn start(jobs: &Mailbox<Job>, id: u64) {
        let (id, from) = (ProfileId(id), klangbild_core::ProfileSource::Live);
        jobs.post(|pending| pending.profiles.start(id, from, Projection::Stereo));
    }

    /// Waits until a job says something that is not progress.
    fn outcome(events: &dyn Fn() -> Vec<Event>) -> (u64, ProfileState) {
        let until = std::time::Instant::now() + Duration::from_secs(60);
        while std::time::Instant::now() < until {
            for event in events() {
                if let Event::Profile { id, state } = event
                    && !matches!(state, ProfileState::Running { .. })
                {
                    return (id.0, state);
                }
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("the job never ended");
    }

    /// Waits until a job has so many rows that it can have a result.
    fn running(events: &dyn Fn() -> Vec<Event>, wanted: u64) {
        let until = std::time::Instant::now() + Duration::from_secs(60);
        while std::time::Instant::now() < until {
            for event in events() {
                match event {
                    Event::Profile {
                        id,
                        state: ProfileState::Running { active_rows, .. },
                    } if id.0 == wanted && active_rows > 25 => return,
                    Event::Profile {
                        state: ProfileState::Running { .. },
                        ..
                    } => {}
                    other => panic!("{other:?}"),
                }
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("no progress");
    }

    const LONG: u64 = 1 << 40;

    #[test]
    fn a_job_ends_with_its_source_and_says_so() {
        for what in ["stop", "stream", "audit"] {
            with_worker(|jobs, stream, events| {
                let first = stream(LONG);
                jobs.post(|pending| pending.source = Some(first));
                start(jobs, 3);
                running(events, 3);
                let next = match what {
                    "stop" => Job::Stop,
                    "stream" => stream(LONG),
                    _ => Job::Audit {
                        epoch: 99,
                        id: AuditId(1),
                        path: "/nonexistent".into(),
                    },
                };
                jobs.post(|pending| pending.source = Some(next));
                let (id, state) = outcome(events);
                let ProfileState::Done(profile) = state else {
                    panic!("{what}: {state:?}");
                };
                assert_eq!((id, profile.end), (3, ProfileEnd::Interrupted), "{what}");
                assert!(
                    profile.active_rows > 25 && profile.rows < 700,
                    "{profile:?}"
                );
            });
        }
    }

    #[test]
    fn a_job_can_be_kept_cancelled_and_replaced() {
        with_worker(|jobs, stream, events| {
            let first = stream(LONG);
            jobs.post(|pending| pending.source = Some(first));
            start(jobs, 1);
            running(events, 1);
            // Another one is not meant.
            jobs.post(|pending| pending.profiles.end(ProfileId(7), true));
            running(events, 1);
            std::thread::sleep(Duration::from_millis(50));
            running(events, 1);
            jobs.post(|pending| pending.profiles.end(ProfileId(1), true));
            std::thread::sleep(Duration::from_millis(30));
            jobs.post(|pending| pending.profiles.end(ProfileId(1), true));
            let (id, state) = outcome(events);
            let ProfileState::Done(profile) = state else {
                panic!("{state:?}");
            };
            assert_eq!((id, profile.end), (1, ProfileEnd::Stopped));

            // Cancelled and replaced ones say nothing more.
            start(jobs, 2);
            running(events, 2);
            jobs.post(|pending| pending.profiles.end(ProfileId(2), false));
            std::thread::sleep(Duration::from_millis(50));
            start(jobs, 4);
            running(events, 4);
            start(jobs, 5);
            running(events, 5);
            jobs.post(|pending| pending.profiles.end(ProfileId(5), true));
            assert_eq!(outcome(events).0, 5);
        });
    }

    #[test]
    fn a_job_that_never_got_a_sample_has_no_result() {
        with_worker(|jobs, stream, events| {
            start(jobs, 1);
            let (id, state) = outcome(events);
            let is = |state: &ProfileState, why: &str| matches!(state, ProfileState::Failed(it) if it.contains(why));
            assert!(id == 1 && is(&state, "no source"), "{state:?}");
            // Started and stopped at once, before the worker looked.
            let silent = stream(0);
            jobs.post(|pending| {
                pending.source = Some(silent);
                let from = klangbild_core::ProfileSource::Live;
                pending
                    .profiles
                    .start(ProfileId(2), from, Projection::Stereo);
                pending.profiles.end(ProfileId(2), true);
            });
            let (id, state) = outcome(events);
            assert!(id == 2 && is(&state, "nothing has arrived"), "{state:?}");
            // One that waits for its source begins with it.
            start(jobs, 3);
            std::thread::sleep(Duration::from_millis(20));
            jobs.post(|pending| pending.source = Some(Job::Stop));
            assert!(is(&outcome(events).1, "nothing has arrived"));
        });
    }
}
