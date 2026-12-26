//! Where every row of the history lies in time.
//!
//! Views exchange moments, never rows or pixels. Rows of missing time and the border between two
//! sources have no moment, so nothing can be compared across them by accident.

use std::collections::VecDeque;

use crate::live::HISTORY;

/// One uninterrupted capture. Every engine counts its epochs from the start again, so the engine
/// belongs to it. Later ones are greater.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Era {
    pub engine: u32,
    pub epoch: u64,
}

/// One sample of the signal.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Moment {
    pub era: Era,
    pub frame: u64,
}

/// Rows that follow each other exactly one hop apart.
#[derive(Clone, Debug, PartialEq)]
struct Run {
    /// Number of the first row, counted from the first one ever.
    row: u64,
    rows: u64,
    /// Centre of the first row.
    start: Moment,
}

/// Where a moment lies in the history.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Place {
    /// Position in rows.
    Row(f64),
    /// There is no data for it, although there is for the time around it.
    Missing,
    /// It belongs to time that was forgotten.
    Earlier,
    /// It was not analysed yet.
    Later,
}

/// Rows left empty between two sources. How much time passed there is unknown.
const BORDER: u64 = 2;

/// Time of the rows in a ring. A row covers the space from its number to the next one, and its
/// centre is the moment it was measured at.
#[derive(Clone, Debug)]
pub struct Timeline {
    hop: u64,
    sample_rate: u32,
    /// Rows ever written, empty ones included. The same as in the rings.
    total: u64,
    /// Oldest first. There are never more of them than rows in the history.
    runs: VecDeque<Run>,
}

impl Timeline {
    pub fn new(hop: usize, sample_rate: u32) -> Self {
        Self {
            hop: hop.max(1) as u64,
            sample_rate: sample_rate.max(1),
            total: 0,
            runs: VecDeque::new(),
        }
    }

    /// Adds a row and returns how many empty ones belong before it.
    pub fn push(&mut self, centre: Moment, gap_before: bool) -> u64 {
        let next = self.runs.back().map(|run| Moment {
            frame: run.start.frame + run.rows * self.hop,
            ..run.start
        });
        let empty = match next {
            None => 0,
            Some(next) if next == centre && !gap_before => 0,
            Some(next) if next.era == centre.era && centre.frame >= next.frame => {
                ((centre.frame - next.frame) / self.hop).max(1)
            }
            // Another source, or time that runs backwards.
            Some(_) => BORDER,
        };
        let empty = empty.min(HISTORY as u64);
        self.total += empty;
        match self.runs.back_mut() {
            Some(run) if empty == 0 => run.rows += 1,
            _ => self.runs.push_back(Run {
                row: self.total,
                rows: 1,
                start: centre,
            }),
        }
        self.total += 1;
        let oldest = self.oldest();
        self.runs.retain(|run| run.row + run.rows > oldest);
        empty
    }

    /// Number of the oldest row that is still held.
    pub fn oldest(&self) -> u64 {
        self.total.saturating_sub(HISTORY as u64)
    }

    /// The moment at a position in rows, or `None` where there is no time: in a gap, between two
    /// sources, or outside of what is held.
    pub fn moment(&self, position: f64) -> Option<Moment> {
        if position < self.oldest() as f64 {
            return None;
        }
        let row = position.floor() as u64;
        let run = self
            .runs
            .iter()
            .find(|run| (run.row..run.row + run.rows).contains(&row))?;
        Some(Moment {
            frame: self.frame(run, position).round().max(0.0) as u64,
            ..run.start
        })
    }

    /// The opposite of [`Self::moment`].
    pub fn find(&self, moment: Moment) -> Place {
        let half = self.hop as f64 / 2.0;
        let mut same = false;
        for run in self.runs.iter().rev() {
            if run.start.era != moment.era {
                continue;
            }
            let after = moment.frame as f64 - run.start.frame as f64;
            let last = ((run.rows - 1) * self.hop) as f64;
            if after > last + half {
                // Behind this run and before the next one, if there is any.
                let newest = !same && self.runs.back() == Some(run);
                return if newest { Place::Later } else { Place::Missing };
            }
            same = true;
            if after >= -half {
                let position = run.row as f64 + 0.5 + after / self.hop as f64;
                let held = position >= self.oldest() as f64;
                return if held {
                    Place::Row(position)
                } else {
                    Place::Earlier
                };
            }
        }
        let later = |run: &Run| moment.era > run.start.era;
        if self.runs.back().is_none_or(later) {
            Place::Later
        } else {
            Place::Earlier
        }
    }

    /// Seconds from the moment at `position` to the one at `edge`, or `None` if that is unknown
    /// because one of them has no time or belongs to another source.
    pub fn age(&self, position: f64, edge: f64) -> Option<f64> {
        let newest = self.runs.back()?;
        let moment = self.moment(position)?;
        let known = moment.era == newest.start.era;
        let frames = self.frame(newest, edge) - moment.frame as f64;
        known.then(|| frames / f64::from(self.sample_rate))
    }

    /// The first row that is known to belong to the current source. Time does not reach further
    /// back than this.
    pub fn era_start(&self) -> u64 {
        let Some(newest) = self.runs.back() else {
            return self.total;
        };
        let same = |run: &&Run| run.start.era == newest.start.era;
        let first = self.runs.iter().rev().take_while(same).last();
        first.map_or(self.total, |run| run.row.max(self.oldest()))
    }

    /// Sample at a position, also slightly outside of the run.
    fn frame(&self, run: &Run, position: f64) -> f64 {
        let rows = position - run.row as f64 - 0.5;
        run.start.frame as f64 + rows * self.hop as f64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOP: u64 = 512;

    fn at(epoch: u64, frame: u64) -> Moment {
        Moment {
            era: Era { engine: 0, epoch },
            frame,
        }
    }

    fn timeline(rows: &[(u64, u64)]) -> Timeline {
        let mut timeline = Timeline::new(HOP as usize, 48_000);
        for (epoch, frame) in rows {
            timeline.push(at(*epoch, *frame), false);
        }
        timeline
    }

    #[test]
    fn a_row_covers_one_hop_around_its_centre() {
        let timeline = timeline(&[(1, 1024), (1, 1536), (1, 2048)]);
        assert_eq!(timeline.moment(0.5), Some(at(1, 1024)));
        assert_eq!(timeline.moment(2.5), Some(at(1, 2048)));
        assert_eq!(timeline.moment(1.0), Some(at(1, 1280)));
        assert_eq!(timeline.moment(1.25), Some(at(1, 1408)));
        for outside in [-0.1, 3.0, 99.0] {
            assert_eq!(timeline.moment(outside), None, "{outside}");
        }
        let one_second = 48_000.0 / HOP as f64;
        let long: Vec<_> = (0..200).map(|row| (1, row * HOP)).collect();
        let long = self::timeline(&long);
        let age = long.age(199.0 - one_second, 199.0).unwrap();
        assert!((age - 1.0).abs() < 1e-4, "{age}");
    }

    #[test]
    fn moments_are_found_where_they_came_from() {
        let mut timeline = timeline(&[(1, 0), (1, 512), (1, 1024)]);
        timeline.push(at(1, 512 * 7), true);
        timeline.push(at(3, 0), false);
        timeline.push(at(3, 512), false);
        let mut found = 0;
        for step in 0..timeline.total * 16 {
            let position = step as f64 / 16.0;
            if let Some(moment) = timeline.moment(position) {
                // Before the first sample there is nothing to find.
                let start = moment.frame == 0;
                let near = |other: f64| (other - position).abs() <= 0.002;
                let place = timeline.find(moment);
                let back = matches!(place, Place::Row(other) if start || near(other));
                assert!(back, "{position}: {moment:?} at {place:?}");
                found += 1;
            }
        }
        assert_eq!(found, 6 * 16);
        assert_eq!(timeline.find(at(1, 512 * 5)), Place::Missing, "in the gap");
        let end = timeline.find(at(1, 512 * 9));
        assert_eq!(end, Place::Missing, "the source ended before that");
        assert_eq!(timeline.find(at(2, 0)), Place::Earlier, "never analysed");
        assert_eq!(timeline.find(at(3, 512 * 3)), Place::Later);
        assert_eq!(timeline.find(at(4, 0)), Place::Later);
        assert_eq!(Timeline::new(512, 48_000).find(at(1, 0)), Place::Later);

        for row in 0..HISTORY as u64 {
            timeline.push(at(3, 1024 + row * HOP), false);
        }
        assert_eq!(timeline.find(at(3, 512)), Place::Earlier, "forgotten");
        assert_eq!(timeline.find(at(1, 512)), Place::Earlier);
    }

    #[test]
    fn a_gap_has_no_time_and_keeps_its_length() {
        let mut timeline = timeline(&[(1, 0), (1, 512)]);
        // Three rows are missing.
        assert_eq!(timeline.push(at(1, 512 * 5), true), 3);
        assert_eq!(timeline.moment(1.99).unwrap().frame, 763);
        for inside in [2.0, 3.5, 4.99] {
            assert_eq!(timeline.moment(inside), None);
            assert_eq!(timeline.age(inside, 6.0), None);
        }
        assert_eq!(timeline.moment(5.5), Some(at(1, 512 * 5)));
        // Across the gap the samples still count exactly.
        let age = timeline.age(0.5, 5.5).unwrap();
        assert!((age - 5.0 * 512.0 / 48_000.0).abs() < 1e-9);
        assert_eq!(timeline.era_start(), 0);

        // Less than a row is lost: the time after it is right, and the loss is visible.
        assert_eq!(timeline.push(at(1, 512 * 6 + 100), false), 1);
        assert_eq!(timeline.moment(7.5), Some(at(1, 512 * 6 + 100)));
        // A reported loss is visible even if the rows seem to follow each other.
        assert_eq!(timeline.push(at(1, 512 * 7 + 100), true), 1);
    }

    #[test]
    fn time_never_crosses_from_one_source_to_another() {
        let mut timeline = timeline(&[(1, 0), (1, 512)]);
        // The numbers continue, but it is another source.
        assert_eq!(timeline.push(at(2, 1024), false), BORDER);
        timeline.push(at(2, 1536), false);
        assert_eq!(timeline.moment(1.5), Some(at(1, 512)));
        assert_eq!(timeline.moment(2.5), None);
        assert_eq!(timeline.moment(4.5), Some(at(2, 1024)));
        assert_eq!(timeline.age(1.5, 6.0), None, "nobody knows how long ago");
        assert!(timeline.age(4.5, 6.0).is_some());
        assert_eq!(timeline.era_start(), 4);

        // Another engine starts with the same epoch and the same samples.
        let restarted = Moment {
            era: Era {
                engine: 1,
                epoch: 1,
            },
            frame: 0,
        };
        assert_eq!(timeline.push(restarted, false), BORDER);
        assert_eq!(timeline.moment(8.5), Some(restarted));
        assert_ne!(timeline.moment(0.5), timeline.moment(8.5));
        assert_eq!(timeline.age(0.5, 9.0), None);
        // Time that runs backwards is not joined either.
        timeline.push(
            Moment {
                frame: 4096,
                ..restarted
            },
            false,
        );
        assert_eq!(timeline.push(restarted, false), BORDER);
    }

    #[test]
    fn forgotten_rows_have_no_time_and_take_no_memory() {
        let mut timeline = timeline(&[]);
        assert_eq!((timeline.moment(0.0), timeline.era_start()), (None, 0));
        // Every second row is lost, so that every row is a run of its own.
        for row in 0..3 * HISTORY as u64 {
            timeline.push(at(1, 2 * row * HOP), false);
        }
        assert!(timeline.runs.len() <= HISTORY);
        let oldest = timeline.oldest() as f64;
        assert_eq!(timeline.moment(oldest - 1.5), None);
        assert_eq!(timeline.moment(0.5), None);
        assert!(timeline.moment(timeline.total as f64 - 0.5).is_some());
        // A single long run is cut off in the middle.
        let mut timeline = self::timeline(&[]);
        for row in 0..HISTORY as u64 + 100 {
            timeline.push(at(1, row * HOP), false);
        }
        assert_eq!((timeline.runs.len(), timeline.era_start()), (1, 100));
        assert_eq!(timeline.moment(99.5), None);
        assert_eq!(timeline.moment(100.5), Some(at(1, 100 * HOP)));
        // A gap longer than the history leaves nothing to compare with.
        timeline.push(at(1, 1 << 40), true);
        assert_eq!(timeline.runs.len(), 1);
    }
}
