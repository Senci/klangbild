//! Bounded event queue from the engine threads to the UI. A slow UI loses old
//! display publications; audio and analysis never wait for it.

use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex, MutexGuard,
        atomic::{AtomicU64, Ordering},
    },
};

use klangbild_core::{AttackKind, Event, ProfileState, Series, Status, Waker};

pub(crate) const MAX_ROWS: usize = 256;
/// Rows of the bass, which last as long as the others at the usual hop.
const MAX_BASS: usize = 64;
/// Rows of band powers, which have the same hop as the bass.
const MAX_BANDS: usize = 64;
/// Batches of wave blocks. They last at least as long as the rows.
const MAX_WAVES: usize = 256;
const MAX_STATUSES: usize = 64;
const MAX_ATTACKS: usize = 64;

#[derive(Default)]
struct State {
    queue: VecDeque<Event>,
    /// The waker has been called and the queue has not been drained since.
    woken: bool,
}

/// Worker-to-interface event queue; also used by the synthetic engine.
pub struct Events {
    // A mutex rather than one ring per kind: held only to move an event, never
    // by the audio thread, and coalescing needs to edit what is queued.
    state: Mutex<State>,
    /// The current source session. Results from older ones are discarded.
    epoch: AtomicU64,
    waker: Waker,
}

impl Events {
    pub fn new(waker: Waker) -> Self {
        Self {
            state: Mutex::default(),
            epoch: AtomicU64::new(0),
            waker,
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::Acquire)
    }

    /// Ends the current session: nothing tagged with an older epoch gets in.
    pub fn next_epoch(&self) -> u64 {
        let mut state = self.lock();
        state
            .queue
            .retain(|event| !matches!(event, Event::Attack(_)));
        self.epoch.fetch_add(1, Ordering::AcqRel) + 1
    }

    pub fn push(&self, event: Event) {
        self.insert(self.lock(), event);
    }

    /// Pushes only if `epoch` is still the current session.
    pub fn push_current(&self, epoch: u64, event: Event) {
        let state = self.lock();
        if epoch == self.epoch() {
            self.insert(state, event);
        }
    }

    fn insert(&self, mut state: MutexGuard<'_, State>, mut event: Event) {
        let queue = &mut state.queue;
        match &mut event {
            Event::Spectrum(row) => {
                // Each series for itself, so that neither displaces the other.
                let series = row.series;
                let same = |e: &Event| matches!(e, Event::Spectrum(it) if it.series == series);
                let most = match series {
                    Series::Main => MAX_ROWS,
                    Series::Bass => MAX_BASS,
                };
                if queue.iter().filter(|e| same(e)).count() == most
                    && let Some(at) = queue.iter().position(same)
                    && let Some(Event::Spectrum(old)) = queue.remove(at)
                    && old.gap_before
                {
                    // The loss mark must survive the row that carried it, but it says nothing
                    // about another session.
                    let next = queue.iter_mut().find_map(|e| match e {
                        Event::Spectrum(next) if next.series == series => Some(next),
                        _ => None,
                    });
                    let next = next.unwrap_or(row);
                    next.gap_before |= next.centre.epoch == old.centre.epoch;
                }
            }
            Event::Wave { blocks, .. } => {
                let is_wave = |e: &Event| matches!(e, Event::Wave { .. });
                if queue.iter().filter(|e| is_wave(e)).count() == MAX_WAVES
                    && let Some(at) = queue.iter().position(is_wave)
                    && let Some(Event::Wave { blocks: old, .. }) = queue.remove(at)
                    && let Some(lost) = old.iter().rfind(|block| block.gap_before)
                {
                    // As for the rows.
                    let next = queue.iter_mut().find_map(|e| match e {
                        Event::Wave { blocks, .. } => Some(blocks),
                        _ => None,
                    });
                    let next = Arc::make_mut(next.unwrap_or(blocks));
                    if let Some(next) = next.first_mut() {
                        next.gap_before |= next.start.epoch == lost.start.epoch;
                    }
                }
            }
            Event::Bands(row) => {
                let is_bands = |e: &Event| matches!(e, Event::Bands(_));
                if queue.iter().filter(|e| is_bands(e)).count() == MAX_BANDS
                    && let Some(at) = queue.iter().position(is_bands)
                    && let Some(Event::Bands(old)) = queue.remove(at)
                    && old.gap_before
                {
                    // As for the rows.
                    let next = queue.iter_mut().find_map(|e| match e {
                        Event::Bands(next) => Some(next),
                        _ => None,
                    });
                    let next = next.unwrap_or(row);
                    next.gap_before |= next.centre.epoch == old.centre.epoch;
                }
            }
            // Progress is only worth its newest state. How a job ended is never dropped, and
            // there are no more of those than somebody has started.
            Event::Profile { .. } => queue.retain(|e| {
                let state = match e {
                    Event::Profile { state, .. } => Some(state),
                    _ => None,
                };
                !matches!(state, Some(ProfileState::Running { .. }))
            }),
            // Only the newest of these matters.
            Event::Scope(_)
            | Event::Stereo(_)
            | Event::Meters(_)
            | Event::Sources(_)
            | Event::Audit(_) => {
                let kind = std::mem::discriminant(&event);
                queue.retain(|e| std::mem::discriminant(e) != kind);
            }
            Event::Attack(attack) => {
                if attack.at.epoch != self.epoch() {
                    return;
                }
                let same = |event: &Event| matches!(event, Event::Attack(_));
                if queue.iter().filter(|e| same(e)).count() == MAX_ATTACKS
                    && let Some(at) = queue.iter().position(same)
                    && let Some(Event::Attack(old)) = queue.remove(at)
                {
                    let next = queue
                        .iter_mut()
                        .find_map(|e| match e {
                            Event::Attack(next) => Some(next),
                            _ => None,
                        })
                        .unwrap_or(attack);
                    next.missed_before = true;
                    next.audio_loss_before |=
                        old.audio_loss_before || old.kind != AttackKind::Estimate;
                }
            }
            Event::Status(status) => {
                if let Status::Auditing { .. } = status
                    && matches!(queue.back(), Some(Event::Status(Status::Auditing { .. })))
                {
                    queue.pop_back();
                }
                let statuses = queue
                    .iter()
                    .filter(|e| matches!(e, Event::Status(_)))
                    .count();
                if statuses == MAX_STATUSES
                    && let Some(at) = queue.iter().position(|e| matches!(e, Event::Status(_)))
                {
                    queue.remove(at);
                }
            }
        }
        queue.push_back(event);
        let wake = !std::mem::replace(&mut state.woken, true);
        drop(state);
        if wake {
            (self.waker)();
        }
    }

    /// Oldest pending event. The waker is armed again once this returns `None`.
    pub fn pop(&self) -> Option<Event> {
        let mut state = self.lock();
        let event = state.queue.pop_front();
        if event.is_none() {
            state.woken = false;
        }
        event
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use klangbild_core::{
        AuditReport, Channels, Format, Meters, Reading, SpectrumRow, Stamp, WaveBlock,
    };

    use super::*;

    fn attack(epoch: u64, frame: u64, kind: klangbild_core::AttackKind) -> Event {
        Event::Attack(klangbild_core::AttackEvent::new(
            Stamp { epoch, frame },
            kind,
        ))
    }

    #[test]
    fn attack_fifo_reports_eviction_to_the_first_reader() {
        use klangbild_core::AttackKind::{Estimate, LossPending, Resumed};
        for (first, audio_loss) in [(Estimate, false), (LossPending, true)] {
            let events = Events::new(Arc::new(|| {}));
            let epoch = events.next_epoch();
            events.push_current(epoch, attack(epoch, 0, first));
            if audio_loss {
                events.push_current(epoch, attack(epoch, 1, Resumed));
            }
            for i in 2..=100 {
                events.push_current(epoch, attack(epoch, i, Estimate));
            }
            for i in 0..MAX_ROWS as u64 + 100 {
                events.push(row(i, false));
            }
            let read = std::iter::from_fn(|| events.pop())
                .filter_map(|event| match event {
                    Event::Attack(attack) => Some(attack),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(read.len(), 64);
            assert_eq!(
                read.iter().map(|e| e.at.frame).collect::<Vec<_>>(),
                (37..=100).collect::<Vec<_>>()
            );
            assert!(read[0].missed_before);
            assert_eq!(read[0].audio_loss_before, audio_loss);
            assert!(
                read[1..]
                    .iter()
                    .all(|e| !e.missed_before && !e.audio_loss_before)
            );
        }
    }

    #[test]
    fn attack_fifo_discards_an_ended_epoch_including_unread_loss_marks() {
        use klangbild_core::AttackKind::{Estimate, LossPending};
        let events = Events::new(Arc::new(|| {}));
        let old = events.next_epoch();
        for i in 0..=100 {
            events.push_current(old, attack(old, i, LossPending));
        }
        let now = events.next_epoch();
        events.push_current(old, attack(old, 101, Estimate));
        events.push_current(now, attack(now, 240, Estimate));
        let Some(Event::Attack(e)) = events.pop() else {
            panic!("expected current attack")
        };
        assert_eq!(
            e,
            klangbild_core::AttackEvent::new(
                Stamp {
                    epoch: now,
                    frame: 240
                },
                Estimate
            )
        );
        assert!(events.pop().is_none());
    }

    fn audit(frames: u64) -> Event {
        Event::Audit(AuditReport {
            id: Default::default(),
            path: "audit".into(),
            format: Format {
                sample_rate: 48_000,
                channels: Channels::Mono,
            },
            frames,
            incomplete: false,
            open_end: false,
            meters: Meters::default(),
            bandwidth: Reading::Unavailable,
        })
    }

    #[test]
    fn unread_audit_results_do_not_pile_up() {
        let events = Events::new(Arc::new(|| {}));
        for i in 1..=750 {
            events.push(audit(i));
            events.push(Event::Status(Status::Idle));
        }
        let audits: Vec<u64> = std::iter::from_fn(|| events.pop())
            .filter_map(|e| match e {
                Event::Audit(report) => Some(report.frames),
                _ => None,
            })
            .collect();
        assert_eq!(audits, [750], "only the newest result is kept");
    }

    fn row(frame: u64, gap_before: bool) -> Event {
        Event::Spectrum(SpectrumRow {
            series: Series::Main,
            centre: Stamp { epoch: 0, frame },
            sample_rate: 48_000,
            fft_size: 2048,
            hop: 512,
            gap_before,
            spectra: Vec::new(),
            mel_supported: Arc::new([]),
        })
    }

    #[test]
    fn slow_ui_loses_only_old_display_events() {
        let wakes = Arc::new(AtomicUsize::new(0));
        let count = wakes.clone();
        let events = Events::new(Arc::new(move || {
            count.fetch_add(1, Ordering::SeqCst);
        }));

        events.push(Event::Status(Status::Idle));
        events.push(row(0, true));
        for i in 1..1000 {
            events.push(row(i, false));
            events.push(Event::Meters(Meters {
                dropped_frames: i,
                ..Meters::default()
            }));
        }
        assert_eq!(wakes.load(Ordering::SeqCst), 1);

        let drained: Vec<Event> = std::iter::from_fn(|| events.pop()).collect();
        assert_eq!(drained.len(), 1 + MAX_ROWS + 1);
        assert!(matches!(drained[0], Event::Status(Status::Idle)));
        let Event::Spectrum(first) = &drained[1] else {
            panic!("rows stay in order");
        };
        assert_eq!(first.centre.frame, 1000 - MAX_ROWS as u64);
        assert!(first.gap_before, "the dropped row's loss mark moves on");
        let Some(Event::Meters(last)) = drained.last() else {
            panic!("newest meters are last");
        };
        assert_eq!(last.dropped_frames, 999);

        events.push(Event::Status(Status::Idle));
        assert_eq!(wakes.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_slow_ui_loses_each_series_for_itself() {
        let events = Events::new(Arc::new(|| {}));
        let bass = |frame, gap_before| {
            let Event::Spectrum(row) = row(frame, gap_before) else {
                unreachable!()
            };
            Event::Spectrum(SpectrumRow {
                series: Series::Bass,
                ..row
            })
        };
        // The first row of each has a loss before it, at different times.
        events.push(row(0, false));
        events.push(bass(0, true));
        for frame in 1..1000 {
            events.push(row(frame, frame == 500));
            if frame % 4 == 0 {
                events.push(bass(frame, false));
            }
        }
        let of = |rows: &[SpectrumRow], series| {
            let own = rows.iter().filter(|row| row.series == series);
            own.map(|row| (row.centre.frame, row.gap_before)).unzip()
        };
        let rows: Vec<_> = std::iter::from_fn(|| events.pop())
            .filter_map(|event| match event {
                Event::Spectrum(row) => Some(row),
                _ => None,
            })
            .collect();
        for (series, count, step) in [(Series::Main, MAX_ROWS, 1), (Series::Bass, MAX_BASS, 4)] {
            let (frames, marks): (Vec<u64>, Vec<bool>) = of(&rows, series);
            // The newest ones in order, and one mark, at the first of them.
            let newest = 1000 / step * step - step;
            let first = newest - (count as u64 - 1) * step;
            let expected: Vec<_> = (first..=newest).step_by(step as usize).collect();
            assert_eq!(frames, expected, "{series:?}");
            assert!(marks[0] && !marks[1..].contains(&true), "{series:?}");
        }
    }

    #[test]
    fn a_loss_is_never_carried_into_another_session() {
        let events = Events::new(Arc::new(|| {}));
        let session = |epoch, frame, gap_before| {
            let Event::Spectrum(mut row) = row(frame, gap_before) else {
                unreachable!()
            };
            row.centre.epoch = epoch;
            Event::Spectrum(row)
        };
        events.push(session(1, 0, true));
        for frame in 0..MAX_ROWS as u64 {
            events.push(session(2, frame, false));
        }
        let marked = std::iter::from_fn(|| events.pop())
            .filter(|event| matches!(event, Event::Spectrum(row) if row.gap_before));
        assert_eq!(marked.count(), 0, "nothing was lost in the second session");
    }

    #[test]
    fn a_slow_ui_loses_only_old_blocks_and_no_mark_of_a_loss() {
        let block = |epoch, frame, gap_before| WaveBlock {
            start: Stamp { epoch, frame },
            frames: 32,
            gap_before,
            levels: Default::default(),
        };
        let batch = |blocks: &[WaveBlock]| Event::Wave {
            sample_rate: 48_000,
            blocks: blocks.into(),
        };
        // The mark says nothing about another session.
        for (epoch, moves_on) in [(1, true), (2, false)] {
            let events = Events::new(Arc::new(|| {}));
            // The loss is inside the batch that has to go.
            events.push(batch(&[block(1, 0, false), block(1, 100, true)]));
            for index in 1..=MAX_WAVES as u64 {
                events.push(batch(&[block(epoch, index * 512, false)]));
            }
            let left: Vec<_> = std::iter::from_fn(|| events.pop())
                .filter_map(|event| match event {
                    Event::Wave { blocks, .. } => Some(blocks[0]),
                    _ => None,
                })
                .collect();
            assert_eq!(left.len(), MAX_WAVES);
            assert_eq!(left[0].start.frame, 512);
            assert_eq!(left[0].gap_before, moves_on);
            assert!(left[1..].iter().all(|block| !block.gap_before));
        }
    }

    #[test]
    fn stale_sessions_are_discarded() {
        let events = Events::new(Arc::new(|| {}));
        let old = events.next_epoch();
        let new = events.next_epoch();
        events.push_current(old, row(1, false));
        assert!(events.pop().is_none());
        events.push_current(new, row(2, false));
        assert!(events.pop().is_some());
    }

    fn bands(epoch: u64, index: u64, gap_before: bool) -> Event {
        Event::Bands(klangbild_core::BandRow {
            centre: Stamp {
                epoch,
                frame: 2048 * index,
            },
            sample_rate: 48_000,
            gap_before,
            bands: Vec::new(),
        })
    }

    #[test]
    fn band_powers_are_bounded_and_keep_the_mark_of_a_loss() {
        for (after, survives) in [(1, true), (2, false)] {
            let events = Events::new(Arc::new(|| {}));
            events.push(bands(1, 0, true));
            for index in 1..=MAX_BANDS as u64 {
                events.push(bands(after, index, false));
            }
            let marks: Vec<_> = std::iter::from_fn(|| events.pop())
                .map(|event| match event {
                    Event::Bands(row) => (row.centre.frame / 2048, row.gap_before),
                    other => panic!("{other:?}"),
                })
                .collect();
            assert_eq!(marks.len(), MAX_BANDS);
            assert_eq!(marks[0], (1, survives));
            assert!(marks[1..].iter().all(|it| !it.1));
        }
    }

    #[test]
    fn only_the_newest_progress_waits_but_every_end_of_a_job() {
        use klangbild_core::ProfileId;
        let events = Events::new(Arc::new(|| {}));
        let push = |id, state| {
            events.push(Event::Profile {
                id: ProfileId(id),
                state,
            });
        };
        let running = |frames| ProfileState::Running {
            frames,
            sample_rate: 48_000,
            total: None,
            rows: 0,
            active_rows: 0,
        };
        (0..100).for_each(|frames| push(1, running(frames)));
        push(1, ProfileState::Failed("first".into()));
        (0..100).for_each(|frames| push(2, running(frames)));
        push(2, ProfileState::Failed("second".into()));
        (0..100).for_each(|frames| push(3, running(frames)));
        let left: Vec<_> = std::iter::from_fn(|| events.pop())
            .map(|event| match event {
                Event::Profile { id, state } => (id.0, state),
                other => panic!("{other:?}"),
            })
            .collect();
        let expected = [
            (1, ProfileState::Failed("first".into())),
            (2, ProfileState::Failed("second".into())),
            (3, running(99)),
        ];
        assert_eq!(left, expected);
    }
}
