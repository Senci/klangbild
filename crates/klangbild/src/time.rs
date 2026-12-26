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
