//! Where the history lies in time, and what a picture of it shows in every column.
//!
//! There is one axis for everything: samples, counted along the picture. Every source keeps the
//! distances between its own samples on it, so rows, rulers, cursors and navigation agree by
//! construction. Rows are only storage: how many there are says nothing about how much time passed.
//! Each series of spectra has rows of its own on it, which are numbered and forgotten for themselves.
//!
//! Views exchange moments, never positions. Between two sources there is a border instead of time,
//! because nobody knows how long that took.

use std::{collections::VecDeque, ops::Range};

use bytemuck::{Pod, Zeroable};
use klangbild_core::{BASS_FFT_SIZE, BASS_HOP, Series};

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
    /// Whether it has only one channel.
    mono: bool,
}

/// What a picture shows of one source.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Part<'a> {
    /// Where it begins and ends in the picture.
    pub from: f64,
    pub to: f64,
    /// The name of the source, if that is known.
    pub name: &'a str,
    pub is_mono: bool,
    pub is_newest: bool,
}

/// A single row.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Row {
    /// Counted from the first one ever.
    pub number: u64,
    pub centre: f64,
    /// How many there are right before it, each one hop apart. Losses, time without an analysis and
    /// other sources end that.
    pub before: u64,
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

/// The rows of one series.
#[derive(Clone, Debug)]
struct Track {
    hop: i64,
    /// Samples behind one row.
    window: i64,
    /// Rows ever written, as in the rings.
    total: u64,
    /// Oldest first. There are never more of them than rows.
    runs: VecDeque<Run>,
    /// Where it begins, if what was before was dropped only here.
    from: Option<i64>,
    /// Whether anybody asks for it, so that more is to come.
    is_wanted: bool,
}

impl Track {
    fn new(hop: usize, window: usize, is_wanted: bool) -> Self {
        Self {
            hop: hop.max(1) as i64,
            window: window.max(hop).max(1) as i64,
            total: 0,
            runs: VecDeque::new(),
            from: None,
            is_wanted,
        }
    }

    fn last_centre(&self, run: &Run) -> i64 {
        run.start + (run.rows as i64 - 1) * self.hop
    }

    /// The part of the axis that some rows stand for.
    fn cover(&self, run: &Run) -> Covered {
        Covered {
            from: run.start - self.hop / 2,
            to: self.last_centre(run) + self.hop - self.hop / 2,
            lost: run.lost,
        }
    }

    /// Drops the first rows for which this is so. Returns where the others begin if there were any.
    fn drop_rows(&mut self, gone: impl Fn(&Run) -> u64) -> Option<i64> {
        let mut dropped = false;
        while let Some(run) = self.runs.front_mut() {
            let gone = gone(run).min(run.rows);
            if gone == 0 {
                break;
            }
            dropped = true;
            run.row += gone;
            run.start += gone as i64 * self.hop;
            run.rows -= gone;
            run.lost = false;
            if run.rows == 0 {
                self.runs.pop_front();
            }
        }
        let first = self.runs.front().filter(|_| dropped)?;
        Some(first.start - self.hop / 2)
    }

    /// How many runs start at or before a position.
    fn runs_before(&self, position: f64) -> usize {
        let half = self.hop as f64 / 2.0;
        self.runs
            .partition_point(|run| run.start as f64 - half <= position)
    }
}

/// A part of the axis that there is data for without a hole.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Covered {
    pub from: i64,
    pub to: i64,
    /// Whether samples were lost right before it.
    pub lost: bool,
}

/// Why there is no data for a part of the axis.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gap {
    /// Somewhere in here samples were lost. Which ones is not known: the analysis had to start
    /// over, so the samples around them have no rows either.
    Lost,
    /// The samples are known to have arrived, but there is no row for them.
    Unanalysed,
    /// The analysis needs samples that are still to come.
    Pending,
    /// Between two sources.
    Border,
    /// Older than what is kept.
    Forgotten,
    /// The same as [`Self::Pending`] in a held picture, where nothing comes any more.
    Unfinished,
}

impl Gap {
    const ALL: [Self; 6] = [
        Self::Lost,
        Self::Unanalysed,
        Self::Pending,
        Self::Unfinished,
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
            Self::Lost => "analysis gap with input loss",
            Self::Unanalysed => "not analysed",
            Self::Pending => "not analysed yet",
            Self::Border => "source changed",
            Self::Forgotten => "no longer kept",
            Self::Unfinished => "not analysed before the freeze",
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
    /// For a picture that comes too late for its rows.
    pub fn forgotten() -> Self {
        Self {
            gaps: Gap::Forgotten.bit(),
            ..Self::default()
        }
    }

    /// The most important gap inside.
    pub fn gap(self) -> Option<Gap> {
        Gap::ALL.into_iter().find(|gap| self.gaps & gap.bit() != 0)
    }

    /// Whether a gap of this kind is inside.
    pub fn has(self, gap: Gap) -> bool {
        self.gaps & gap.bit() != 0
    }

    /// Whether it touches the border between two sources. It then has neither a level nor a moment,
    /// because they could be of either.
    pub fn is_border(self) -> bool {
        self.gaps & Gap::Border.bit() != 0
    }
}

/// A part of the axis, divided into columns of pixels. Whatever is about a column asks this, so
/// that the picture, the pointer and the stamps agree on where it begins and ends.
///
/// It counts whole samples. A width in samples that is not whole would have to be rounded, and then
/// a picture could begin a little before the sample it was asked to begin with.
#[derive(Clone, Copy, Debug)]
pub struct Strip {
    start: i64,
    span: i64,
    width: i64,
    end: i64,
}

impl Strip {
    /// `span` samples up to `edge`, which is not part of it.
    pub fn new(edge: f64, span: f64, width: usize) -> Self {
        let span = (span.round() as i64).max(1);
        Self {
            start: edge.round() as i64 - span,
            span,
            width: width.max(1) as i64,
            end: edge.round() as i64,
        }
    }

    /// Clip a shorter pass without stretching its samples to match the longer pass.
    pub fn limited(mut self, end: i64) -> Self {
        self.end = self.end.min(end);
        self
    }

    pub fn end(&self) -> i64 {
        self.end
    }

    /// The samples in a column: those whose distance from the start, times the width, is at least
    /// `x` spans and less than `x + 1`. There may be none if it is magnified that much.
    pub fn samples(&self, x: usize) -> Range<i64> {
        let first = |x: i64| self.start + (x * self.span + self.width - 1) / self.width;
        first(x as i64).min(self.end)..first(x as i64 + 1).min(self.end)
    }

    /// The middle of a column, which can lie between two samples.
    pub fn centre(&self, x: usize) -> f64 {
        self.start as f64 + (x as f64 + 0.5) * self.span as f64 / self.width as f64
    }

    /// The column that a position is in, or `None` if it is not in the picture. The nearest one
    /// would show something else.
    pub fn column(&self, position: f64) -> Option<usize> {
        let sample = position.floor() as i64 - self.start;
        let inside = (0..self.span).contains(&sample) && position < self.end as f64;
        inside.then(|| (sample * self.width / self.span) as usize)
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
    sample_rate: u32,
    main: Track,
    bass: Track,
    pieces: VecDeque<Piece>,
    /// Where the kept history begins, once something before it was dropped.
    kept_from: Option<i64>,
    /// Whether this is of a held picture, so that nothing comes any more.
    is_held: bool,
}

impl Timeline {
    /// `hop` and `window` are those of the main series.
    pub fn new(hop: usize, window: usize, sample_rate: u32) -> Self {
        Self {
            sample_rate: sample_rate.max(1),
            main: Track::new(hop, window, true),
            bass: Track::new(BASS_HOP, BASS_FFT_SIZE, false),
            pieces: VecDeque::new(),
            kept_from: None,
            is_held: false,
        }
    }

    fn track(&self, series: Series) -> &Track {
        match series {
            Series::Main => &self.main,
            Series::Bass => &self.bass,
        }
    }

    fn track_mut(&mut self, series: Series) -> &mut Track {
        match series {
            Series::Main => &mut self.main,
            Series::Bass => &mut self.bass,
        }
    }

    /// Notes whether anybody asks for the bass.
    pub fn want_bass(&mut self, is_wanted: bool) {
        self.bass.is_wanted = is_wanted;
    }

    /// The same for a held picture.
    pub fn held(&self) -> Self {
        Self {
            is_held: true,
            ..self.clone()
        }
    }

    /// From now on, rows of the main series have so many samples behind them. Those that are there
    /// cannot be compared with them. They count as dropped if there was anything in them, and as
    /// not analysed otherwise. The time itself and everything else on it stay.
    pub fn resize(&mut self, window: usize, had_levels: bool) {
        let main = &mut self.main;
        main.window = main.hop.max(window as i64);
        if !had_levels {
            return;
        }
        let last = main.runs.back().map(|run| main.cover(run).to);
        main.from = last.max(main.from);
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
            mono: false,
        });
        if self.pieces.len() > MAX_PIECES {
            self.pieces.pop_front();
            // Rows without a source would have no time.
            let from = self.pieces[0].from;
            for track in [&mut self.main, &mut self.bass] {
                while track.runs.pop_front_if(|run| run.start < from).is_some() {}
            }
            self.kept_from = Some(from);
        }
    }

    /// Notes that the input is known up to this moment, whether it is analysed or not.
    pub fn heard(&mut self, end: Moment) {
        self.hear(end, self.main.window);
    }

    /// `window` is how many samples before that are behind the news.
    fn hear(&mut self, end: Moment, window: i64) {
        self.begin(end.era, "");
        let piece = self.pieces.back_mut().expect("just begun");
        let frame = end.frame as i64;
        let from = piece.from;
        // The first row can still be about samples before the first news.
        let offset = *piece
            .offset
            .get_or_insert_with(|| from - (frame - window).max(0));
        piece.to = piece.to.max(frame + offset);
    }

    /// Adds a row. `lost` says that samples are missing since the one before it. Returns `false`
    /// for one that is not after the last one. It would give the same moment a second place.
    pub fn push(&mut self, series: Series, centre: Moment, lost: bool) -> bool {
        let Track { hop, window, .. } = *self.track(series);
        let frame = centre.frame as i64;
        let mut next = None;
        if let Some(piece) = self.pieces.back()
            && let Some(offset) = piece.offset
            && piece.era >= centre.era
        {
            let last = self.track(series).runs.back();
            let last = last.filter(|run| run.start >= piece.from);
            next = last.map(|run| run.start + run.rows as i64 * hop);
            if piece.era > centre.era || frame + offset < next.unwrap_or(piece.from) {
                return false;
            }
        }
        let end = Moment {
            frame: centre.frame + (window / 2) as u64,
            ..centre
        };
        self.hear(end, window);
        let piece = self.pieces.back().expect("just heard");
        let start = frame + piece.offset.expect("just heard");
        let track = self.track_mut(series);
        match track.runs.back_mut() {
            Some(run) if next == Some(start) && !lost => run.rows += 1,
            _ => track.runs.push_back(Run {
                row: track.total,
                rows: 1,
                start,
                lost,
            }),
        }
        track.total += 1;
        self.forget();
        true
    }

    fn forget(&mut self) {
        for track in [&mut self.main, &mut self.bass] {
            let oldest = track.total.saturating_sub(KEPT);
            let from = track.drop_rows(|run| oldest.saturating_sub(run.row));
            self.kept_from = from.max(self.kept_from);
        }
        // All of them end at the same place. A row that is partly after it stays.
        if let Some(kept) = self.kept_from {
            for track in [&mut self.main, &mut self.bass] {
                let (hop, after) = (track.hop, track.hop - track.hop / 2);
                let gone = |at: i64| (kept - after - at).div_euclid(hop) + 1;
                track.drop_rows(|run| gone(run.start).max(0) as u64);
            }
        }
        let oldest = self.oldest();
        while self.pieces.len() > 1 && self.pieces[0].to < oldest {
            self.pieces.pop_front();
        }
    }

    /// Notes that the newest source has only one channel.
    pub fn mark_mono(&mut self) {
        if let Some(piece) = self.pieces.back_mut() {
            piece.mono = true;
        }
    }

    /// Whether the source at a position has only one channel, or `None` where there is none.
    pub fn is_mono_at(&self, position: f64) -> Option<bool> {
        self.piece_at(position).map(|piece| piece.mono)
    }

    /// The sources that a picture shows, oldest first.
    pub fn parts(&self, strip: &Strip) -> Vec<Part<'_>> {
        let first = strip.start.max(self.oldest());
        let end = strip.start + strip.span;
        let parts = self.pieces.iter().map(|piece| Part {
            from: piece.from.max(first) as f64,
            to: piece.to.min(end) as f64,
            name: &piece.name,
            is_mono: piece.mono,
            is_newest: Some(piece) == self.pieces.back(),
        });
        parts.filter(|part| part.from < part.to).collect()
    }

    /// Rows ever written.
    pub fn total(&self, series: Series) -> u64 {
        self.track(series).total
    }

    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    pub fn hop(&self, series: Series) -> f64 {
        self.track(series).hop as f64
    }

    /// Samples behind each row.
    pub fn window(&self, series: Series) -> usize {
        self.track(series).window as usize
    }

    /// Seconds from the centre of a row to the end of the samples behind it.
    pub fn support(&self, series: Series) -> f64 {
        self.track(series).window as f64 / 2.0 / f64::from(self.sample_rate)
    }

    /// The source that is on the axis last, if anything of it has arrived.
    pub fn era(&self) -> Option<Era> {
        let piece = self.pieces.back()?;
        piece.offset.map(|_| piece.era)
    }

    /// The exclusive native input watermark, independent of scrolling and paint cadence.
    pub fn watermark(&self) -> Option<Moment> {
        let last = self.pieces.back()?;
        let frame = u64::try_from(last.to.checked_sub(last.offset?)?).ok()?;
        Some(Moment {
            era: last.era,
            frame,
        })
    }

    /// Position of sample 0 of a source, if that is the newest one and anything of it has arrived.
    pub fn offset(&self, era: Era) -> Option<i64> {
        let newest = self.pieces.back().filter(|piece| piece.era == era);
        newest?.offset
    }

    /// Seconds of history that are kept if nothing is missing.
    pub fn horizon(&self) -> f64 {
        KEPT as f64 * self.hop(Series::Main) / f64::from(self.sample_rate)
    }

    /// Where older history was dropped, if it was.
    pub fn forgotten(&self) -> Option<f64> {
        self.kept_from.map(|from| from as f64)
    }

    /// Where the rows of the main series begin, if older ones were dropped because of their size.
    pub fn resized(&self) -> Option<f64> {
        let from = self.main.from.filter(|from| *from > self.oldest())?;
        Some(from as f64)
    }

    /// Whether the main series has nothing at a position because of that.
    pub fn is_cleared(&self, position: f64) -> bool {
        position >= self.oldest() as f64 && self.resized().is_some_and(|from| position < from)
    }

    /// Position up to which the input is known.
    pub fn end(&self) -> f64 {
        self.pieces.back().map_or(0, |piece| piece.to) as f64
    }

    /// The last position at or before another one up to which the input is known. On a border that is
    /// the end of the source before it.
    pub fn known_until(&self, position: f64) -> Option<f64> {
        let mut pieces = self.pieces.iter().rev();
        let piece = pieces.find(|piece| (piece.from as f64) < position)?;
        Some(position.min(piece.to as f64))
    }

    /// First position that is still kept.
    pub fn oldest(&self) -> i64 {
        let first = self.pieces.front().map_or(0, |piece| piece.from);
        self.kept_from.unwrap_or(first)
    }

    /// The same for the rows of one series.
    fn oldest_of(&self, track: &Track) -> i64 {
        track.from.unwrap_or(i64::MIN).max(self.oldest())
    }

    /// A loss reported with a retained Main row, as a conservative fallback without Wave.
    pub fn last_loss(&self) -> Option<i64> {
        let from = self.era_start() as i64;
        self.main
            .runs
            .iter()
            .rev()
            .take_while(|run| run.start >= from)
            .find(|run| run.lost)
            .map(|run| run.start)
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

    /// Seconds from a moment to the end of the known input, also if it is no longer kept. `None` if
    /// it is of an earlier source.
    pub fn behind(&self, moment: Moment) -> Option<f64> {
        let newest = self.pieces.back().filter(|it| it.era == moment.era)?;
        let samples = newest.to - newest.offset? - moment.frame as i64;
        Some(samples.max(0) as f64 / f64::from(self.sample_rate))
    }

    /// The name of the newest source.
    pub fn newest_source(&self) -> &str {
        self.pieces.back().map_or("", |piece| &piece.name)
    }

    /// The name of the source at a position, unless it is the newest one.
    pub fn earlier_source(&self, position: f64) -> Option<&str> {
        let piece = self.piece_at(position)?;
        (Some(piece) != self.pieces.back()).then_some(&piece.name[..])
    }

    /// Where each earlier source ends and the next one starts, with the name of the earlier one,
    /// from the newest one back.
    #[cfg(test)]
    pub fn borders(&self) -> impl Iterator<Item = (f64, f64, &str)> {
        let pairs = self.pieces.iter().zip(self.pieces.iter().skip(1));
        pairs
            .rev()
            .map(|(old, new)| (old.to as f64, new.from as f64, &old.name[..]))
    }

    /// Centre of the last row of the main series before a position, of the source that is there. On
    /// a border that is the one before it.
    pub fn last_row(&self, position: f64) -> Option<f64> {
        let main = Series::Main;
        let row = self.row_from(main, position - 1.0, false)?;
        let row = if row < position {
            row
        } else {
            self.row_from(main, row - self.hop(main), false)?
        };
        let from = self.piece_at(position - 1.0).map(|piece| piece.from);
        from.is_none_or(|from| row >= from as f64).then_some(row)
    }

    /// Centre of the row of a series at a position, or else of the next one in a direction.
    pub fn row_from(&self, series: Series, position: f64, forward: bool) -> Option<f64> {
        let track = self.track(series);
        let hop = track.hop as f64;
        let oldest = self.oldest_of(track) as f64;
        let position = if forward {
            position.max(oldest)
        } else {
            position
        };
        let split = track.runs_before(position);
        let found = 'found: {
            if let Some(run) = split.checked_sub(1).map(|at| &track.runs[at]) {
                let row = ((position - run.start as f64) / hop).round();
                if row < run.rows as f64 {
                    break 'found Some(run.start as f64 + row.max(0.0) * hop);
                }
                if !forward {
                    break 'found Some(track.last_centre(run) as f64);
                }
            }
            let next = track.runs.get(split).filter(|_| forward);
            next.map(|run| run.start as f64)
        };
        // One that is only partly kept has its middle before that.
        found
            .map(|row| {
                if row < oldest && forward {
                    row + hop
                } else {
                    row
                }
            })
            .filter(|row| *row >= oldest)
    }

    /// Every stretch without data, in order. A loss that is too short to leave one is still listed.
    /// What is missing at the end of the newest source is still to come from `pending` on.
    fn gaps(
        &self,
        covered: impl Iterator<Item = Covered>,
        oldest: i64,
        pending: i64,
    ) -> Vec<(i64, i64, Gap)> {
        let mut gaps = Vec::new();
        if self.kept_from.is_some() || oldest > self.oldest() {
            gaps.push((i64::MIN, oldest, Gap::Forgotten));
        }
        let mut covered = covered.filter(|part| part.to > oldest).peekable();
        let mut before: Option<&Piece> = None;
        for piece in &self.pieces {
            if let Some(before) = before {
                gaps.push((before.to, piece.from, Gap::Border));
            }
            before = Some(piece);
            let mut at = piece.from.max(oldest);
            while let Some(part) = covered.next_if(|part| part.from <= piece.to) {
                let from = part.from.max(at);
                // What was lost before the oldest one is of no interest.
                let lost = part.lost && part.from >= oldest;
                if from > at || lost {
                    let kind = if lost { Gap::Lost } else { Gap::Unanalysed };
                    gaps.push((at, from, kind));
                }
                at = part.to;
            }
            if at < piece.to {
                let newest = self.pieces.back() == Some(piece);
                let pending = if newest { pending } else { i64::MAX };
                let split = pending.clamp(at, piece.to);
                if at < split {
                    gaps.push((at, split, Gap::Unanalysed));
                }
                if split < piece.to {
                    let kind = if self.is_held {
                        Gap::Unfinished
                    } else {
                        Gap::Pending
                    };
                    gaps.push((split, piece.to, kind));
                }
            }
        }
        gaps
    }

    /// The gaps that each column of a picture touches, for data that covers these parts of the
    /// axis. They are in order. Nothing but a border counts in a column that has one. What is
    /// missing at the end is still to come from `pending` on.
    pub fn gaps_in(
        &self,
        strip: &Strip,
        covered: impl Iterator<Item = Covered>,
        pending: i64,
    ) -> Vec<Column> {
        self.gaps_after(strip, covered, self.oldest(), pending)
    }

    fn gaps_after(
        &self,
        strip: &Strip,
        covered: impl Iterator<Item = Covered>,
        oldest: i64,
        pending: i64,
    ) -> Vec<Column> {
        let gaps = self.gaps(covered, oldest, pending);
        let mut open = 0;
        let columns = (0..strip.width as usize).map(|x| {
            let samples = strip.samples(x);
            let mut column = Column::default();
            while gaps.get(open).is_some_and(|gap| gap.1 < samples.start) {
                open += 1;
            }
            for (start, end, kind) in &gaps[open..] {
                if *start >= samples.end {
                    break;
                }
                // One without a length belongs to the column it lies in.
                if *end > samples.start || (start == end && samples.contains(start)) {
                    column.gaps |= kind.bit();
                }
            }
            if column.is_border() {
                column.gaps = Gap::Border.bit();
            }
            column
        });
        columns.collect()
    }

    /// From where on rows of a series can still come, if there are none.
    fn pending(&self, series: Series) -> i64 {
        let track = self.track(series);
        match series {
            _ if !track.is_wanted => i64::MAX,
            // It always runs and needs samples around a row, so there is always something to come.
            Series::Main => i64::MIN,
            // It may have been asked for only now. Nothing comes for what is further back than half
            // a window and half a row. Readings can be a little ahead of the rows.
            Series::Bass => {
                let late = 2 * self.main.hop;
                self.end() as i64 - track.window / 2 - track.hop / 2 - late
            }
        }
    }

    /// What the columns show of a series. Every row is in the one that its centre is in, whatever
    /// else is in there, except where another source begins. Around that it is as wide as its hop.
    pub fn columns(&self, series: Series, strip: &Strip) -> Vec<Column> {
        let track = self.track(series);
        let oldest = self.oldest_of(track);
        let covered = track.runs.iter().map(|run| track.cover(run));
        let mut columns = self.gaps_after(strip, covered, oldest, self.pending(series));
        for (x, column) in columns.iter_mut().enumerate() {
            if !column.is_border() {
                let samples = strip.samples(x);
                gather(track, column, samples.start.max(oldest)..samples.end);
                if column.count == 0 && strip.centre(x) >= oldest as f64 {
                    magnify(track, column, strip.centre(x));
                }
            }
        }
        columns
    }

    /// Leaves only the rows whose numbers are in one of these ranges, which are in order. For the
    /// others there was no analysis of what the picture is about.
    pub fn restrict(&self, series: Series, columns: &mut [Column], known: &[Range<u64>]) {
        let slots = HISTORY as u64;
        let last = self.track(series).total.saturating_sub(1);
        for column in columns.iter_mut().filter(|column| column.count > 0) {
            let back = (last % slots + slots - u64::from(column.first)) % slots;
            let first = last.saturating_sub(back);
            let end = first + u64::from(column.count);
            let from = known.partition_point(|range| range.end <= first);
            let parts = known[from..].iter().take_while(|range| range.start < end);
            let parts = parts.map(|range| range.start.max(first)..range.end.min(end));
            let (mut whole, mut rows) = (None::<Range<u64>>, 0);
            for part in parts {
                rows += part.end - part.start;
                whole = Some(whole.map_or(part.start, |whole| whole.start)..part.end);
            }
            if rows == end - first {
                continue;
            }
            column.gaps |= Gap::Unanalysed.bit();
            if let Some(whole) = whole {
                // Rows between two parts are empty in the ring.
                column.first = slot(whole.start);
                column.count = (whole.end - whole.start) as u32;
            } else {
                (column.first, column.count, column.toward) = (0, 0, 0.0);
            }
        }
    }

    /// The sample that a column stands for, or `None` if there is no time in it.
    pub fn position_in(&self, strip: &Strip, x: usize, column: Column) -> Option<f64> {
        let samples = strip.samples(x);
        let middle = samples.start + (samples.end - samples.start) / 2;
        // The first and the last column can begin before the history, or end after it.
        let at = middle.max(self.oldest()).min(self.end() as i64);
        (samples.contains(&at) && !column.is_border()).then_some(at as f64)
    }

    /// Centre of a row that a column shows, counted from the first one there.
    pub fn centre_in(&self, series: Series, column: Column, after: u32) -> Option<f64> {
        let track = self.track(series);
        let slots = HISTORY as u64;
        let last = track.total.checked_sub(1)?;
        let slot = u64::from(column.first + after) % slots;
        let row = last.checked_sub((last % slots + slots - slot) % slots)?;
        let holds = |run: &&Run| (run.row..run.row + run.rows).contains(&row);
        let run = track.runs.iter().rev().find(holds)?;
        Some((run.start + (row - run.row) as i64 * track.hop) as f64)
    }

    /// The row of the main series that stands for a position, or `None` in a gap. The next one would
    /// be of another moment.
    pub fn row_at(&self, position: f64) -> Option<Row> {
        if position < self.oldest_of(&self.main) as f64 {
            return None;
        }
        let (run, row, _) = row_in(&self.main, position)?;
        Some(Row {
            number: run.row + row,
            centre: (run.start + row as i64 * self.main.hop) as f64,
            before: row,
        })
    }

    /// Why the main series has nothing at a position.
    pub fn gap_at(&self, position: f64) -> Option<Gap> {
        let strip = Strip::new(position.floor() + 1.0, 1.0, 1);
        self.columns(Series::Main, &strip)[0].gap()
    }
}

/// All rows whose centre is in a column.
fn gather(track: &Track, column: &mut Column, samples: Range<i64>) {
    let gone = |run: &Run| track.last_centre(run) < samples.start;
    for run in track.runs.range(track.runs.partition_point(gone)..) {
        // The first row at or after a sample.
        let row = |at: i64| ((at - run.start).max(0) + track.hop - 1) / track.hop;
        let (begin, end) = (row(samples.start), row(samples.end).min(run.rows as i64));
        if begin >= end {
            break;
        }
        if column.count == 0 {
            column.first = slot(run.row + begin as u64);
        }
        column.count += (end - begin) as u32;
    }
}

/// The run and the row in it that a position belongs to, and its distance from the centre of that
/// in rows.
fn row_in(track: &Track, position: f64) -> Option<(&Run, u64, f64)> {
    let run = &track.runs[track.runs_before(position).checked_sub(1)?];
    let place = (position - run.start as f64) / track.hop as f64;
    let row = place.round().max(0.0);
    (row < run.rows as f64).then_some((run, row as u64, place - row))
}

/// The row at a position, blended with its neighbour. Never across a gap.
fn magnify(track: &Track, column: &mut Column, position: f64) {
    let Some((run, row, toward)) = row_in(track, position) else {
        return;
    };
    let other = row as f64 + toward.signum();
    column.first = slot(run.row + row);
    column.count = 1;
    if other >= 0.0 && other < run.rows as f64 {
        column.toward = toward as f32;
    }
}

fn slot(row: u64) -> u32 {
    (row % HISTORY as u64) as u32
}

#[cfg(test)]
pub mod tests {
    use super::*;

    const HOP: u64 = 512;
    const WINDOW: u64 = 2048;

    /// Two sources with single loud rows, losses and rows that were never delivered. Where
    /// everything has to be is worked out here from the stamps alone.
    pub struct Scene {
        pub rows: Vec<Placed>,
        /// End of the first source, and start of the second one.
        pub border: [f64; 2],
        pub end: f64,
    }

    pub struct Placed {
        pub epoch: u64,
        pub frame: u64,
        pub lost: bool,
        pub loud: bool,
        pub at: f64,
    }

    /// What has to be seen in a column.
    #[derive(Clone, Copy, Debug, PartialEq)]
    pub enum Seen {
        Border,
        /// A row, and whether one of them is loud.
        Row(bool),
        /// No row has its centre there, and whether a loud one covers a part of it.
        Between(bool),
    }

    impl Scene {
        pub fn new() -> Self {
            let mut rows = Vec::new();
            let mut source = |epoch, count, loud: &[u64], jumps: &[(u64, u64, bool)], from: f64| {
                let mut frame = 1024;
                for index in 0..count {
                    let jump = jumps.iter().find(|jump| jump.0 == index);
                    if index > 0 {
                        frame += jump.map_or(HOP, |jump| jump.1);
                    }
                    rows.push(Placed {
                        epoch,
                        frame,
                        lost: jump.is_some_and(|jump| jump.2),
                        loud: loud.contains(&index),
                        at: from + frame as f64,
                    });
                }
                from + frame as f64 + 1024.0
            };
            // Loud rows alone between two losses, and at both sides of the border.
            let lost = |index, samples| (index, WINDOW + samples, true);
            let jumps = [lost(60, 511), lost(61, 1), (100, 4 * HOP, false)];
            let first = source(1, 150, &[47, 60, 90, 149], &jumps, 0.0);
            let border = [first, first + 4800.0];
            let jumps = [lost(70, 77), lost(71, 5000)];
            let end = source(2, 120, &[40, 70, 119], &jumps, border[1]);
            Self { rows, border, end }
        }

        /// The first sample of a column in a picture of the end, and the first one after it. Worked
        /// out in whole samples and from the right, unlike in [`Strip`].
        pub fn column(&self, span: f64, width: usize, x: usize) -> [f64; 2] {
            let (span, width) = (span.round() as i64, width as i64);
            [x, x + 1].map(|x| self.end - ((width - x as i64) * span / width) as f64)
        }

        pub fn seen(&self, [from, to]: [f64; 2]) -> Seen {
            if from < self.border[1] && to > self.border[0] {
                return Seen::Border;
            }
            let inside = |row: &&Placed| (from..to).contains(&row.at);
            let loud = self.rows.iter().filter(inside).map(|row| row.loud);
            if let Some(loud) = loud.reduce(|a, b| a || b) {
                return Seen::Row(loud);
            }
            let half = HOP as f64 / 2.0;
            let covers = |row: &Placed| row.loud && row.at + half >= from && row.at - half <= to;
            Seen::Between(self.rows.iter().any(covers))
        }

        /// Columns where something can go wrong, and some others.
        pub fn columns(&self, span: f64, width: usize) -> Vec<usize> {
            let special = |row: &&Placed| row.loud || row.lost;
            let special = self.rows.iter().filter(special).map(|row| row.at);
            let mut columns = Vec::new();
            for at in special.chain(self.border) {
                let x = (at - self.end + span) / span * width as f64;
                columns.extend([x - 1.0, x, x + 1.0]);
            }
            columns.extend([0.3, 0.9, 0.97].map(|part| part * width as f64));
            columns.retain(|x| (0.0..width as f64).contains(x));
            let mut columns: Vec<_> = columns.into_iter().map(|x| x as usize).collect();
            columns.sort_unstable();
            columns.dedup();
            columns
        }
    }

    #[test]
    fn a_column_never_mixes_sources_and_never_hides_a_row() {
        let scene = Scene::new();
        let mut timeline = timeline(&[]);
        for row in &scene.rows {
            timeline.push(Series::Main, at(row.epoch, row.frame), row.lost);
        }
        assert_eq!(timeline.end(), scene.end);
        let mut faults = std::collections::BTreeMap::new();
        for width in (20..400).step_by(19).chain([1000, 1777, 3001]) {
            for span in [0.3, 1.0, 1.9, 4.0, 12.0, 40.0].map(|seconds| seconds * 48_000.0) {
                let strip = Strip::new(scene.end, span, width);
                let columns = timeline.columns(Series::Main, &strip);
                for (x, column) in columns.iter().enumerate() {
                    let range = scene.column(span, width, x);
                    let rows = column.first..column.first + column.count;
                    let fault = match scene.seen(range) {
                        Seen::Border if column.count > 0 => "a level on the border",
                        Seen::Border if column.gap() != Some(Gap::Border) => "a border unnamed",
                        Seen::Row(_) if rows.is_empty() => "a hidden row",
                        Seen::Row(_) if column.toward != 0.0 => "a row that is mixed with others",
                        _ => continue,
                    };
                    *faults.entry(fault).or_insert(0) += 1;
                }
                // Every row is where its stamp says.
                for (slot, row) in scene.rows.iter().enumerate() {
                    let Some(x) = strip.column(row.at) else {
                        assert!(row.at < scene.end - span.round());
                        continue;
                    };
                    let [from, to] = scene.column(span, width, x);
                    assert!((from..to).contains(&row.at));
                    let column = columns[x];
                    let rows = column.first..column.first + column.count;
                    if !column.is_border() && !rows.contains(&(slot as u32)) {
                        *faults.entry("a row elsewhere").or_insert(0) += 1;
                    }
                    let moment = timeline.position_in(&strip, x, column);
                    let moment = moment.and_then(|position| timeline.moment(position));
                    let era = moment.map(|moment| moment.era.epoch);
                    let expected = (!column.is_border()).then_some(row.epoch);
                    assert_eq!(era, expected, "{width} px, {span}: {column:?}");
                }
            }
        }
        assert!(faults.is_empty(), "{faults:?}");
    }

    #[test]
    fn a_picture_has_exactly_the_edges_it_was_asked_for() {
        let mut faults = std::collections::BTreeMap::new();
        for span in [384_000, 91_200, 99_991] {
            // A source of exactly this length, with another one before and after it.
            let mut timeline = timeline(&[(1, 1024), (1, 1536)]);
            let rows = (span - WINDOW) / HOP + 1;
            for row in 0..rows {
                timeline.push(Series::Main, at(2, 1024 + row * HOP), false);
            }
            timeline.heard(at(2, span));
            timeline.push(Series::Main, at(3, 1024), false);
            let start = place(&timeline, at(2, 0));
            let end = place(&timeline, at(2, span));
            assert_eq!(end - start, span as f64);
            let before = timeline.borders().map(|(from, to, _)| (from, to));
            let before: Vec<_> = before.collect();
            assert_eq!(
                (before[0].0, before[1].1),
                (end, start),
                "right at both edges"
            );
            for width in 1..=4000 {
                let columns = timeline.columns(Series::Main, &Strip::new(end, span as f64, width));
                let mut fault = |what| *faults.entry((what, span)).or_insert(0) += 1;
                if columns[0].is_border() {
                    fault("a border at the left edge");
                }
                if columns[width - 1].is_border() {
                    fault("a border at the right edge");
                }
                // Both ends of the source are there, where whole samples say.
                for row in [0, rows - 1] {
                    let sample = 1024 + row * HOP;
                    let column = columns[(sample * width as u64 / span) as usize];
                    let slots = column.first..column.first + column.count;
                    if column.toward != 0.0 || !slots.contains(&(2 + row as u32)) {
                        fault("a row that is missing");
                    }
                }
                // One sample more at each side does touch the borders, but in one column only.
                if width % 97 == 2 {
                    let strip = Strip::new(end + 1.0, span as f64 + 2.0, width);
                    let columns = timeline.columns(Series::Main, &strip);
                    let borders = columns.iter().filter(|column| column.is_border());
                    let ends = [columns[0], columns[width - 1]];
                    if borders.count() != 2 || !ends.iter().all(|column| column.is_border()) {
                        fault("a border that is missing");
                    }
                }
            }
        }
        assert!(faults.is_empty(), "{faults:?}");
    }

    fn at(epoch: u64, frame: u64) -> Moment {
        Moment {
            era: Era { engine: 0, epoch },
            frame,
        }
    }

    fn timeline(centres: &[(u64, u64)]) -> Timeline {
        let mut timeline = Timeline::new(HOP as usize, WINDOW as usize, 48_000);
        for (epoch, frame) in centres {
            timeline.push(Series::Main, at(*epoch, *frame), false);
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
        timeline.columns(Series::Main, &Strip::new(position + 1.0, 1.0, 1))[0].gap()
    }

    #[test]
    fn losses_that_are_no_whole_rows_do_not_shift_time() {
        let mut timeline = timeline(&[(1, 1024)]);
        let mut frame = 1024;
        for _ in 0..10 {
            // A complete window, then 511 lost samples, then another complete window.
            frame += WINDOW + 511;
            timeline.push(Series::Main, at(1, frame), true);
        }
        let first = place(&timeline, at(1, 1024));
        let last = place(&timeline, at(1, frame));
        assert_eq!(last - first, (frame - 1024) as f64);
        let age = timeline.age(first, last).unwrap();
        assert!((age - 25_590.0 / 48_000.0).abs() < 1e-9, "{age}");
        // The picture has every row where its time is, at any magnification.
        for width in [40, 333, 5000] {
            let (edge, span) = (last + 2048.0, 30_000.0);
            let columns = timeline.columns(Series::Main, &Strip::new(edge, span, width));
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
        timeline.push(Series::Main, at(1, 1536 + 4 * HOP), false);
        // One sample was lost, so the analysis had to start over.
        let after = 1536 + 4 * HOP + WINDOW + 1;
        timeline.push(Series::Main, at(1, after), true);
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
        timeline.push(Series::Main, at(1, after + HOP), true);
        for width in [16, 700] {
            let columns =
                timeline.columns(Series::Main, &Strip::new(timeline.end(), 1700.0, width));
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
        timeline.push(Series::Main, at(2, 2048), false);
        assert_eq!(timeline.era(), Some(at(2, 0).era));
        assert_eq!(timeline.moment(old), Some(at(1, 1536)));
        let new = place(&timeline, at(2, 2048));
        assert_eq!(timeline.moment(new), Some(at(2, 2048)));
        assert!(timeline.age(new, timeline.end()).is_some());
        assert_eq!(timeline.earlier_source(new), None);
        let columns = timeline.columns(
            Series::Main,
            &Strip::new(timeline.end(), timeline.end(), 500),
        );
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
        timeline.push(Series::Main, restarted(1024), false);
        let again = place(&timeline, restarted(1024));
        assert_ne!(again, place(&timeline, at(1, 1024)));
        assert_eq!(timeline.moment(again), Some(restarted(1024)));
        // A late row of an earlier source has no place any longer.
        assert!(!timeline.push(Series::Main, at(2, 5000), false));
        assert_eq!(timeline.era(), Some(restarted(0).era));
    }

    #[test]
    fn a_repeated_row_changes_nothing() {
        let mut timeline = timeline(&[(1, 1024), (1, 1536), (1, 2048)]);
        let end = timeline.end();
        let known = [1024, 1536, 2048].map(|frame| place(&timeline, at(1, frame)));
        for frame in [1536, 2048, 1024, 2559, 0] {
            timeline.push(Series::Main, at(1, frame), false);
            assert_eq!(timeline.end(), end, "{frame}");
            assert_eq!(timeline.borders().count(), 0, "{frame}");
            let now = [1024, 1536, 2048].map(|frame| place(&timeline, at(1, frame)));
            assert_eq!(now, known, "{frame}");
        }
        // It took no slot either.
        timeline.push(Series::Main, at(1, 2560), false);
        let position = place(&timeline, at(1, 2560));
        assert_eq!(
            timeline.columns(Series::Main, &Strip::new(position + 1.0, 2.0, 1))[0].first,
            3
        );
    }

    #[test]
    fn moments_are_found_where_they_came_from() {
        let mut timeline = timeline(&[(1, 1024), (1, 1536), (1, 5000)]);
        timeline.push(Series::Main, at(3, 1024), false);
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
        assert!(
            empty
                .columns(Series::Main, &Strip::new(0.0, 100.0, 4))
                .iter()
                .all(|it| it.count == 0)
        );
    }

    #[test]
    fn a_source_that_is_joined_late_starts_where_it_was_joined() {
        let mut timeline = timeline(&[]);
        timeline.heard(at(1, 1_000_000));
        // The first row is about samples before the first news.
        timeline.push(Series::Main, at(1, 999_500), false);
        assert!(timeline.end() < 10_000.0);
        assert!(place(&timeline, at(1, 999_500)) >= 0.0);
        assert_eq!(timeline.find(at(1, 500_000)), Place::Earlier);
    }

    #[test]
    fn forgotten_rows_have_no_time_and_take_no_memory() {
        // Every second row is missing, so that every row is a run of its own.
        let mut timeline = timeline(&[]);
        for row in 0..3 * KEPT {
            timeline.push(Series::Main, at(1, 1024 + 2 * row * HOP), false);
        }
        assert!(timeline.main.runs.len() as u64 <= KEPT);
        assert_eq!(timeline.find(at(1, 1024)), Place::Earlier);
        let oldest = timeline.oldest() as f64;
        assert_eq!(timeline.moment(oldest - 1.0), None);
        assert!(timeline.moment(oldest).is_some());
        let columns = timeline.columns(Series::Main, &Strip::new(oldest + 100.0, 200.0, 2));
        assert_eq!(columns[0].gap(), Some(Gap::Forgotten));
        assert_eq!((columns[0].count, columns[1].count), (0, 1));

        // Sources that come and go leave nothing behind either.
        for epoch in 2..2000 {
            timeline.begin(at(epoch, 0).era, "Short");
            timeline.heard(at(epoch, 100));
        }
        assert!(timeline.pieces.len() <= MAX_PIECES);
        assert!(!timeline.gaps([].into_iter(), 0, 0).is_empty());
    }

    #[test]
    fn a_source_that_is_forgotten_takes_its_rows_along() {
        let mut timeline = timeline(&[(1, 1024), (1, 1536)]);
        let old = place(&timeline, at(1, 1024));
        for epoch in 2..2 + MAX_PIECES as u64 {
            timeline.heard(at(epoch, 1600));
        }
        assert_eq!(timeline.moment(old), None);
        let column = timeline.columns(Series::Main, &Strip::new(old + 1.0, 2.0, 1))[0];
        assert_eq!((column.count, column.gap()), (0, Some(Gap::Forgotten)));
        assert_eq!(timeline.forgotten(), Some(timeline.oldest() as f64));
        // What comes afterwards is where it belongs.
        let next = at(2 + MAX_PIECES as u64, 1024);
        timeline.push(Series::Main, next, false);
        let position = place(&timeline, next);
        let column = timeline.columns(Series::Main, &Strip::new(position + 1.0, 2.0, 1))[0];
        assert_eq!((column.first, column.count), (2, 1));
    }

    #[test]
    fn every_row_is_in_exactly_one_column_of_a_compressed_picture() {
        let mut timeline = timeline(&[]);
        let mut frame = 1024;
        for row in 0..500 {
            timeline.push(Series::Main, at(1, frame), false);
            frame += if row % 37 == 0 { 2300 } else { HOP };
        }
        let end = timeline.end();
        for width in [7, 60, 211] {
            let mut rows = Vec::new();
            for column in timeline.columns(Series::Main, &Strip::new(end, end, width)) {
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
        assert_eq!(timeline.row_from(Series::Main, a + 100.0, true), Some(a));
        assert_eq!(timeline.row_from(Series::Main, b - 100.0, false), Some(b));
        assert_eq!(timeline.row_from(Series::Main, b + 2000.0, true), Some(c));
        assert_eq!(timeline.row_from(Series::Main, b + 2000.0, false), Some(b));
        assert_eq!(timeline.row_from(Series::Main, c + 2000.0, true), None);
        assert_eq!(timeline.row_from(Series::Main, a - 2000.0, false), None);
        assert_eq!(timeline.row_from(Series::Main, a - 2000.0, true), Some(a));
    }
}
