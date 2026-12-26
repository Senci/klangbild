//! Where the history lies in time, and what a picture of it shows in every column.
//!
//! There is one axis for everything: samples, counted along the picture. Every source keeps the
//! distances between its own samples on it, so rows, rulers, cursors and navigation agree by
//! construction. Rows are only storage: how many there are says nothing about how much time passed.
//!
//! Views exchange moments, never positions. Between two sources there is a border instead of time,
//! because nobody knows how long that took.

use std::collections::VecDeque;

use bytemuck::{Pod, Zeroable};

use crate::live::HISTORY;

/// Rows that can be shown. The newest ones overwrite the oldest in the ring, and as many as the
/// engine can deliver at once may arrive before a picture is drawn.
pub const KEPT: u64 = HISTORY as u64 - 256;
/// Sources remembered. Rows are forgotten long before.
const MAX_PIECES: usize = 256;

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

/// The part of the axis that one source has.
#[derive(Clone, Debug, PartialEq)]
struct Piece {
    era: Era,
    name: String,
    from: i64,
    /// End of the known input.
    to: i64,
    /// Position of its sample 0, known once anything arrived.
    offset: Option<i64>,
}

/// Rows that follow each other exactly one hop apart.
#[derive(Clone, Debug, PartialEq)]
struct Run {
    /// Number of the first row, counted from the first one ever.
    row: u64,
    rows: u64,
    /// Position of the centre of the first row.
    start: i64,
    /// Whether samples were lost right before it.
    lost: bool,
}

/// Why there is no row for a part of the axis.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gap {
    /// Samples never arrived.
    Lost,
    /// The samples are known to have arrived, but there is no row for them.
    Unanalysed,
    /// The analysis needs samples that are still to come.
    Pending,
    /// Between two sources.
    Border,
    /// Older than what is kept.
    Forgotten,
}

impl Gap {
    const ALL: [Self; 5] = [
        Self::Lost,
        Self::Unanalysed,
        Self::Pending,
        Self::Border,
        Self::Forgotten,
    ];

    /// As in the shader.
    fn bit(self) -> u32 {
        1 << self as u32
    }

    /// For people.
    pub fn text(self) -> &'static str {
        match self {
            Self::Lost => "input lost",
            Self::Unanalysed => "not analysed",
            Self::Pending => "not analysed yet",
            Self::Border => "source changed",
            Self::Forgotten => "no longer kept",
        }
    }
}

/// What one column of pixels shows. The shader and the pointer read the same ones.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct Column {
    /// Slot of the first row in the ring, and how many follow each other from there.
    pub first: u32,
    pub count: u32,
    /// Share of the row after it, or with a minus sign of the one before it.
    pub toward: f32,
    /// One bit for each kind of [`Gap`] inside.
    pub gaps: u32,
}

impl Column {
    /// The most important gap inside.
    pub fn gap(self) -> Option<Gap> {
        Gap::ALL.into_iter().find(|gap| self.gaps & gap.bit() != 0)
    }
}

/// Where a moment lies.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Place {
    At(f64),
    /// It belongs to time that is not kept.
    Earlier,
    /// It has not arrived yet.
    Later,
}

#[derive(Clone, Debug)]
pub struct Timeline {
    hop: i64,
    /// Samples behind one row.
    window: i64,
    sample_rate: u32,
    /// Rows ever written, as in the rings.
    total: u64,
    /// Oldest first. There are never more of them than rows.
    runs: VecDeque<Run>,
    pieces: VecDeque<Piece>,
}

impl Timeline {
    pub fn new(hop: usize, window: usize, sample_rate: u32) -> Self {
        Self {
            hop: hop.max(1) as i64,
            window: window.max(hop).max(1) as i64,
            sample_rate: sample_rate.max(1),
            total: 0,
            runs: VecDeque::new(),
            pieces: VecDeque::new(),
        }
    }

    /// Another source starts. Nothing of it has arrived yet.
    pub fn begin(&mut self, era: Era, name: &str) {
        if let Some(piece) = self.pieces.back_mut()
            && piece.era == era
        {
            if !name.is_empty() {
                name.clone_into(&mut piece.name);
            }
            return;
        }
        // One that never sent anything leaves no trace.
        if self.pieces.back().is_some_and(|it| it.offset.is_none()) {
            self.pieces.pop_back();
        }
        self.separate(era, name.to_owned());
    }

    fn separate(&mut self, era: Era, name: String) {
        let border = i64::from(self.sample_rate / 10).max(1);
        let from = self.pieces.back().map_or(0, |piece| piece.to + border);
        self.pieces.push_back(Piece {
            era,
            name,
            from,
            to: from,
            offset: None,
        });
        if self.pieces.len() > MAX_PIECES {
            self.pieces.pop_front();
        }
    }

    /// Notes that the input is known up to this moment, whether it is analysed or not.
    pub fn heard(&mut self, end: Moment) {
        self.begin(end.era, "");
        let window = self.window;
        let piece = self.pieces.back_mut().expect("just begun");
        let frame = end.frame as i64;
        let from = piece.from;
        // The first row can still be about samples before the first news.
        let offset = *piece
            .offset
            .get_or_insert_with(|| from - (frame - window).max(0));
        piece.to = piece.to.max(frame + offset);
    }

    /// Adds a row. `lost` says that samples are missing since the one before it.
    pub fn push(&mut self, centre: Moment, lost: bool) {
        let half = (self.window / 2) as u64;
        let end = Moment {
            frame: centre.frame + half,
            ..centre
        };
        self.heard(end);
        let piece = self.pieces.back().expect("just heard");
        let mut start = centre.frame as i64 + piece.offset.expect("just heard");
        let last = self.runs.back().filter(|run| run.start >= piece.from);
        let next = last.map(|run| run.start + run.rows as i64 * self.hop);
        if next.is_some_and(|next| start < next) {
            // Time that runs backwards cannot continue on the same stretch.
            let name = piece.name.clone();
            self.separate(centre.era, name);
            self.heard(end);
            let piece = self.pieces.back().expect("just begun");
            start = centre.frame as i64 + piece.offset.expect("just heard");
        }
        match self.runs.back_mut() {
            Some(run) if next == Some(start) && !lost => run.rows += 1,
            _ => self.runs.push_back(Run {
                row: self.total,
                rows: 1,
                start,
                lost,
            }),
        }
        self.total += 1;
        self.forget();
    }

    fn forget(&mut self) {
        let oldest = self.total.saturating_sub(KEPT);
        while let Some(run) = self.runs.front_mut()
            && run.row < oldest
        {
            let gone = (oldest - run.row).min(run.rows);
            run.row += gone;
            run.start += gone as i64 * self.hop;
            run.rows -= gone;
            run.lost = false;
            if run.rows == 0 {
                self.runs.pop_front();
            }
        }
        let oldest = self.oldest();
        while self.pieces.len() > 1 && self.pieces[0].to < oldest {
            self.pieces.pop_front();
        }
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn hop(&self) -> f64 {
        self.hop as f64
    }

    /// The source that is on the axis last, if anything of it has arrived.
    pub fn era(&self) -> Option<Era> {
        let piece = self.pieces.back()?;
        piece.offset.map(|_| piece.era)
    }

    /// Seconds of history that are kept if nothing is missing.
    pub fn horizon(&self) -> f64 {
        KEPT as f64 * self.hop() / f64::from(self.sample_rate)
    }

    /// Where older history was dropped, if it was.
    pub fn forgotten(&self) -> Option<f64> {
        (self.total > KEPT).then(|| self.oldest() as f64)
    }

    /// Position up to which the input is known.
    pub fn end(&self) -> f64 {
        self.pieces.back().map_or(0, |piece| piece.to) as f64
    }

    /// First position that is still kept.
    pub fn oldest(&self) -> i64 {
        match self.runs.front() {
            Some(run) if self.total > KEPT => run.start - self.hop / 2,
            _ => self.pieces.front().map_or(0, |piece| piece.from),
        }
    }

    /// Where the newest source starts. Time is not known to reach further back.
    pub fn era_start(&self) -> f64 {
        let from = self.pieces.back().map_or(0, |piece| piece.from);
        from.max(self.oldest()) as f64
    }

    fn piece_at(&self, position: f64) -> Option<&Piece> {
        let at = position.round() as i64;
        if at < self.oldest() {
            return None;
        }
        let holds = |piece: &&Piece| (piece.from..=piece.to).contains(&at);
        self.pieces.iter().rev().find(holds)
    }

    /// The moment at a position, or `None` where there is none: between two sources, before what
    /// is kept, or after the known input. A gap within a source has moments, because the stamps
    /// around it count what is missing.
    pub fn moment(&self, position: f64) -> Option<Moment> {
        let piece = self.piece_at(position)?;
        let frame = position.round() as i64 - piece.offset?;
        Some(Moment {
            era: piece.era,
            frame: frame.max(0) as u64,
        })
    }

    /// The opposite of [`Self::moment`].
    pub fn find(&self, moment: Moment) -> Place {
        let Some(newest) = self.pieces.back() else {
            return Place::Later;
        };
        if moment.era > newest.era {
            return Place::Later;
        }
        let same = |piece: &&Piece| piece.era == moment.era;
        for piece in self.pieces.iter().rev().filter(same) {
            let at = piece.offset.map(|offset| moment.frame as i64 + offset);
            if at.is_none_or(|at| at > piece.to) {
                if piece == newest {
                    return Place::Later;
                }
            } else if let Some(at) = at
                && at >= piece.from.max(self.oldest())
            {
                return Place::At(at as f64);
            }
        }
        Place::Earlier
    }

    /// Seconds from a position to `reference`, or `None` if that is unknown, because the position
    /// has no time or belongs to an earlier source.
    pub fn age(&self, position: f64, reference: f64) -> Option<f64> {
        let known = self.piece_at(position)? == self.pieces.back()?;
        known.then(|| (reference - position) / f64::from(self.sample_rate))
    }

    /// The name of the source at a position, unless it is the newest one.
    pub fn earlier_source(&self, position: f64) -> Option<&str> {
        let piece = self.piece_at(position)?;
        (Some(piece) != self.pieces.back()).then_some(&piece.name[..])
    }

    /// Where each earlier source ends and the next one starts, with the name of the earlier one,
    /// from the newest one back.
    pub fn borders(&self) -> impl Iterator<Item = (f64, f64, &str)> {
        let pairs = self.pieces.iter().zip(self.pieces.iter().skip(1));
        pairs
            .rev()
            .map(|(old, new)| (old.to as f64, new.from as f64, &old.name[..]))
    }

    /// Centre of the row at a position, or else of the next one in a direction.
    pub fn row_from(&self, position: f64, forward: bool) -> Option<f64> {
        let split = self.runs_before(position);
        if let Some(run) = split.checked_sub(1).map(|at| &self.runs[at]) {
            let row = ((position - run.start as f64) / self.hop()).round();
            if row < run.rows as f64 {
                return Some(run.start as f64 + row.max(0.0) * self.hop());
            }
            if !forward {
                return Some(self.last_centre(run) as f64);
            }
        }
        let next = self.runs.get(split).filter(|_| forward);
        next.map(|run| run.start as f64)
    }

    /// How many runs start at or before a position.
    fn runs_before(&self, position: f64) -> usize {
        let half = self.hop() / 2.0;
        self.runs
            .partition_point(|run| run.start as f64 - half <= position)
    }

    fn last_centre(&self, run: &Run) -> i64 {
        run.start + (run.rows as i64 - 1) * self.hop
    }

    /// Every stretch without rows, in order. A loss that is too short to leave one is still listed.
    fn gaps(&self) -> Vec<(i64, i64, Gap)> {
        let mut gaps = Vec::new();
        let oldest = self.oldest();
        if self.total > KEPT {
            gaps.push((i64::MIN, oldest, Gap::Forgotten));
        }
        let first = self.pieces.front().map_or(0, |piece| piece.from);
        let known = |run: &&Run| run.start < first - self.hop;
        let mut runs = self.runs.iter().skip_while(known).peekable();
        let mut before: Option<&Piece> = None;
        for piece in &self.pieces {
            if let Some(before) = before {
                gaps.push((before.to, piece.from, Gap::Border));
            }
            before = Some(piece);
            let mut at = piece.from.max(oldest);
            while let Some(run) = runs.next_if(|run| run.start <= piece.to) {
                let from = (run.start - self.hop / 2).max(at);
                if from > at || run.lost {
                    let kind = if run.lost { Gap::Lost } else { Gap::Unanalysed };
                    gaps.push((at, from, kind));
                }
                at = self.last_centre(run) + self.hop - self.hop / 2;
            }
            if at < piece.to {
                let newest = self.pieces.back() == Some(piece);
                let kind = if newest {
                    Gap::Pending
                } else {
                    Gap::Unanalysed
                };
                gaps.push((at, piece.to, kind));
            }
        }
        gaps
    }

    /// What `width` columns show between `edge - span` and `edge`. Where many rows share a column,
    /// it has all whose centre is inside, so every row is in exactly one of them.
    pub fn columns(&self, edge: f64, span: f64, width: usize) -> Vec<Column> {
        let gaps = self.gaps();
        let mut open = 0;
        let step = span / width as f64;
        let left = |x: usize| edge - (width - x) as f64 * step;
        let mut columns = Vec::with_capacity(width);
        for x in 0..width {
            let (from, to) = (left(x), left(x + 1));
            let mut column = Column::default();
            while gaps.get(open).is_some_and(|gap| (gap.1 as f64) < from) {
                open += 1;
            }
            for (start, end, kind) in &gaps[open..] {
                let (start, end) = (*start as f64, *end as f64);
                if start >= to {
                    break;
                }
                // One without a length belongs to the column it lies in.
                if end > from || (start == end && start >= from) {
                    column.gaps |= kind.bit();
                }
            }
            if step >= self.hop() {
                self.gather(&mut column, from, to);
            }
            if column == Column::default() {
                self.magnify(&mut column, (from + to) / 2.0);
            }
            columns.push(column);
        }
        columns
    }

    /// All rows whose centre is in a column.
    fn gather(&self, column: &mut Column, from: f64, to: f64) {
        let gone = |run: &Run| (self.last_centre(run) as f64) < from;
        for run in self.runs.range(self.runs.partition_point(gone)..) {
            let row = |at: f64| ((at - run.start as f64) / self.hop()).ceil().max(0.0) as u64;
            let (begin, end) = (row(from), row(to).min(run.rows));
            if begin >= end {
                break;
            }
            if column.count == 0 {
                column.first = slot(run.row + begin);
            }
            column.count += (end - begin) as u32;
        }
    }

    /// The row at a position, blended with its neighbour. Never across a gap.
    fn magnify(&self, column: &mut Column, position: f64) {
        let split = self.runs_before(position);
        let Some(run) = split.checked_sub(1).map(|at| &self.runs[at]) else {
            return;
        };
        let place = (position - run.start as f64) / self.hop();
        let row = place.round().max(0.0);
        if row >= run.rows as f64 {
            return;
        }
        let toward = place - row;
        let other = row + toward.signum();
        column.first = slot(run.row + row as u64);
        column.count = 1;
        if other >= 0.0 && other < run.rows as f64 {
            column.toward = toward as f32;
        }
    }
}

fn slot(row: u64) -> u32 {
    (row % HISTORY as u64) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOP: u64 = 512;
    const WINDOW: u64 = 2048;

    fn at(epoch: u64, frame: u64) -> Moment {
        Moment {
            era: Era { engine: 0, epoch },
            frame,
        }
    }

    fn timeline(centres: &[(u64, u64)]) -> Timeline {
        let mut timeline = Timeline::new(HOP as usize, WINDOW as usize, 48_000);
        for (epoch, frame) in centres {
            timeline.push(at(*epoch, *frame), false);
        }
        timeline
    }

    fn place(timeline: &Timeline, moment: Moment) -> f64 {
        match timeline.find(moment) {
            Place::At(position) => position,
            other => panic!("{moment:?}: {other:?}"),
        }
    }

    /// The gap at a moment, as a picture of this one sample shows it.
    fn gap(timeline: &Timeline, moment: Moment) -> Option<Gap> {
        let position = place(timeline, moment);
        timeline.columns(position + 1.0, 1.0, 1)[0].gap()
    }

    #[test]
    fn losses_that_are_no_whole_rows_do_not_shift_time() {
        let mut timeline = timeline(&[(1, 1024)]);
        let mut frame = 1024;
        for _ in 0..10 {
            // A complete window, then 511 lost samples, then another complete window.
            frame += WINDOW + 511;
            timeline.push(at(1, frame), true);
        }
        let first = place(&timeline, at(1, 1024));
        let last = place(&timeline, at(1, frame));
        assert_eq!(last - first, (frame - 1024) as f64);
        let age = timeline.age(first, last).unwrap();
        assert!((age - 25_590.0 / 48_000.0).abs() < 1e-9, "{age}");
        // The picture has every row where its time is, at any magnification.
        for width in [40, 333, 5000] {
            let (edge, span) = (last + 2048.0, 30_000.0);
            let columns = timeline.columns(edge, span, width);
            for row in 0..11 {
                let centre = place(&timeline, at(1, 1024 + row * (WINDOW + 511)));
                let x = (centre - (edge - span)) / span * width as f64;
                let column = columns[x as usize];
                let rows = column.first..column.first + column.count;
                assert!(
                    rows.contains(&(row as u32)),
                    "{width} px, {row}: {column:?}"
                );
            }
        }
    }

    #[test]
    fn lost_input_and_missing_rows_are_told_apart() {
        let mut timeline = timeline(&[(1, 1024), (1, 1536)]);
        // Three rows were never delivered.
        timeline.push(at(1, 1536 + 4 * HOP), false);
        // One sample was lost, so the analysis had to start over.
        let after = 1536 + 4 * HOP + WINDOW + 1;
        timeline.push(at(1, after), true);
        assert_eq!(gap(&timeline, at(1, 1536)), None);
        assert_eq!(gap(&timeline, at(1, 1536 + 2 * HOP)), Some(Gap::Unanalysed));
        assert_eq!(gap(&timeline, at(1, 1536 + 5 * HOP)), Some(Gap::Lost));
        assert_eq!(
            gap(&timeline, at(1, 100)),
            Some(Gap::Unanalysed),
            "too early"
        );
        assert_eq!(gap(&timeline, at(1, after + 1000)), Some(Gap::Pending));
        // The stamps count what is missing, so there are moments in a gap.
        let inside = at(1, 1536 + 5 * HOP);
        assert_eq!(timeline.moment(place(&timeline, inside)), Some(inside));

        // A loss that leaves no space at all is still marked, in one column.
        timeline.push(at(1, after + HOP), true);
        for width in [16, 700] {
            let columns = timeline.columns(timeline.end(), 1700.0, width);
            let lost = columns.iter().filter(|it| it.gap() == Some(Gap::Lost));
            assert_eq!(lost.count(), 1, "{width}");
        }
    }

    #[test]
    fn time_never_crosses_from_one_source_to_another() {
        let mut timeline = timeline(&[(1, 1024), (1, 1536)]);
        let end = timeline.end();
        timeline.begin(at(2, 0).era, "Speakers");
        assert_eq!(timeline.era(), None, "nothing of it has arrived");
        // What is already there belongs to the earlier source from now on.
        let old = place(&timeline, at(1, 1536));
        assert_eq!(timeline.age(old, timeline.end()), None);
        assert_eq!(timeline.earlier_source(old), Some(""));
        assert!(timeline.end() > end);
        assert_eq!(timeline.moment((end + timeline.end()) / 2.0), None);

        // The numbers continue, but it is another source.
        timeline.push(at(2, 2048), false);
        assert_eq!(timeline.era(), Some(at(2, 0).era));
        assert_eq!(timeline.moment(old), Some(at(1, 1536)));
        let new = place(&timeline, at(2, 2048));
        assert_eq!(timeline.moment(new), Some(at(2, 2048)));
        assert!(timeline.age(new, timeline.end()).is_some());
        assert_eq!(timeline.earlier_source(new), None);
        let columns = timeline.columns(timeline.end(), timeline.end(), 500);
        assert!(columns.iter().any(|it| it.gap() == Some(Gap::Border)));
        // No row is blended with one of the other source.
        for column in columns.iter().filter(|column| column.toward != 0.0) {
            let other = column.first as f32 + column.toward.signum();
            assert_eq!(column.first < 2, other < 2.0, "{column:?}");
        }

        // Another engine starts with the same epoch and the same samples.
        let restarted = |frame| Moment {
            era: Era {
                engine: 1,
                epoch: 1,
            },
            frame,
        };
        timeline.push(restarted(1024), false);
        let again = place(&timeline, restarted(1024));
        assert_ne!(again, place(&timeline, at(1, 1024)));
        assert_eq!(timeline.moment(again), Some(restarted(1024)));
        // Time that runs backwards is not joined either.
        timeline.push(restarted(9000), false);
        timeline.push(restarted(1024), false);
        assert!(place(&timeline, restarted(1024)) > again);
    }

    #[test]
    fn moments_are_found_where_they_came_from() {
        let mut timeline = timeline(&[(1, 1024), (1, 1536), (1, 5000)]);
        timeline.push(at(3, 1024), false);
        timeline.heard(at(3, 4000));
        let mut found = 0;
        for position in 0..timeline.end() as i64 {
            if let Some(moment) = timeline.moment(position as f64) {
                assert_eq!(timeline.find(moment), Place::At(position as f64));
                found += 1;
            }
        }
        assert_eq!(found, 5000 + 1024 + 1 + 4000);
        assert_eq!(timeline.find(at(2, 0)), Place::Earlier, "never heard");
        assert_eq!(timeline.find(at(3, 4001)), Place::Later);
        assert_eq!(timeline.find(at(4, 0)), Place::Later);
        let empty = Timeline::new(512, 2048, 48_000);
        assert_eq!(empty.find(at(1, 0)), Place::Later);
        assert_eq!((empty.moment(0.0), empty.end()), (None, 0.0));
        assert!(empty.columns(0.0, 100.0, 4).iter().all(|it| it.count == 0));
    }

    #[test]
    fn a_source_that_is_joined_late_starts_where_it_was_joined() {
        let mut timeline = timeline(&[]);
        timeline.heard(at(1, 1_000_000));
        // The first row is about samples before the first news.
        timeline.push(at(1, 999_500), false);
        assert!(timeline.end() < 10_000.0);
        assert!(place(&timeline, at(1, 999_500)) >= 0.0);
        assert_eq!(timeline.find(at(1, 500_000)), Place::Earlier);
    }

    #[test]
    fn forgotten_rows_have_no_time_and_take_no_memory() {
        // Every second row is missing, so that every row is a run of its own.
        let mut timeline = timeline(&[]);
        for row in 0..3 * KEPT {
            timeline.push(at(1, 1024 + 2 * row * HOP), false);
        }
        assert!(timeline.runs.len() as u64 <= KEPT);
        assert_eq!(timeline.find(at(1, 1024)), Place::Earlier);
        let oldest = timeline.oldest() as f64;
        assert_eq!(timeline.moment(oldest - 1.0), None);
        assert!(timeline.moment(oldest).is_some());
        let columns = timeline.columns(oldest + 100.0, 200.0, 2);
        assert_eq!(columns[0].gap(), Some(Gap::Forgotten));
        assert_eq!((columns[0].count, columns[1].count), (0, 1));

        // Sources that come and go leave nothing behind either.
        for epoch in 2..2000 {
            timeline.begin(at(epoch, 0).era, "Short");
            timeline.heard(at(epoch, 100));
        }
        assert!(timeline.pieces.len() <= MAX_PIECES);
        assert!(!timeline.gaps().is_empty());
    }

    #[test]
    fn every_row_is_in_exactly_one_column_of_a_compressed_picture() {
        let mut timeline = timeline(&[]);
        let mut frame = 1024;
        for row in 0..500 {
            timeline.push(at(1, frame), false);
            frame += if row % 37 == 0 { 2300 } else { HOP };
        }
        let end = timeline.end();
        for width in [7, 60, 211] {
            let mut rows = Vec::new();
            for column in timeline.columns(end, end, width) {
                rows.extend(column.first..column.first + column.count);
            }
            assert!(rows.is_sorted_by(|a, b| a < b), "{width}");
            assert_eq!(rows.len(), 500, "{width}");
        }
    }

    #[test]
    fn steps_go_from_row_to_row_and_over_gaps() {
        let timeline = timeline(&[(1, 1024), (1, 1536), (1, 9000)]);
        let [a, b, c] = [1024, 1536, 9000].map(|frame| place(&timeline, at(1, frame)));
        assert_eq!(timeline.row_from(a + 100.0, true), Some(a));
        assert_eq!(timeline.row_from(b - 100.0, false), Some(b));
        assert_eq!(timeline.row_from(b + 2000.0, true), Some(c));
        assert_eq!(timeline.row_from(b + 2000.0, false), Some(b));
        assert_eq!(timeline.row_from(c + 2000.0, true), None);
        assert_eq!(timeline.row_from(a - 2000.0, false), None);
        assert_eq!(timeline.row_from(a - 2000.0, true), Some(a));
    }
}
