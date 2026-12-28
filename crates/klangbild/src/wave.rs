//! The waveform as far as it is kept, and what a picture of it shows in every column.
//!
//! It lies on the axis of the [`Timeline`] and has no time of its own. A column holds every block
//! that has a sample in it, so a peak is always in the column of its sample.
//!
//! The resolution is one block of [`WAVE_BLOCK`](klangbild_core::WAVE_BLOCK) samples, which is less
//! than a millisecond. Where in it a peak was is not known. So a peak can be in the next column as
//! well if a block ends between two of them, and in all columns of its block if these are narrower:
//! at 48 kHz and one second, the shortest time, in up to three on 1920 pixels and four on 3840. From
//! 2.6 s on no column of these is narrower than a block. Nothing finer is kept for less.

use std::{collections::VecDeque, sync::Arc};

use klangbild_core::{WaveBlock, WaveLevel};

use crate::{
    live::HISTORY,
    local_time::Coverage,
    time::{Column, Covered, Strip, Timeline},
};

/// Blocks in memory. Usually the timeline forgets earlier. This is for a source that is torn into
/// many short ones.
const MAX_BLOCKS: usize = HISTORY * 32;
/// Samples that can be on their way from the engine.
const LATE: i64 = 1024;

/// Blocks as they arrived. A held picture shares them.
#[derive(Clone)]
struct Batch {
    /// Position of sample 0 of their source.
    offset: i64,
    blocks: Arc<[WaveBlock]>,
}

/// A block and where it begins and ends on the axis.
type Placed<'a> = (i64, i64, &'a WaveBlock);

impl Batch {
    fn placed(&self) -> impl Iterator<Item = Placed<'_>> {
        self.blocks.iter().map(|block| {
            let from = block.start.frame as i64 + self.offset;
            (from, from + i64::from(block.frames), block)
        })
    }

    fn end(&self) -> i64 {
        self.placed().last().map_or(i64::MIN, |(_, to, _)| to)
    }
}

#[derive(Clone, Default)]
pub struct Waveform {
    /// Oldest first.
    batches: VecDeque<Batch>,
    blocks: usize,
    /// Where there are blocks without a hole between them.
    covered: VecDeque<Covered>,
}

/// What one column of pixels shows.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WaveColumn {
    /// Left, right, mid and side. The running RMS is the last one in the column.
    pub levels: Option<[WaveLevel; 4]>,
    /// Inclusive native sample bounds of one block containing each lane's absolute peak.
    /// Valid with `levels`. On ties use the first contributing block.
    pub peak_frames: [[u64; 2]; 4],
    /// Without rows. It tells about gaps, as in every other picture.
    pub time: Column,
}

impl WaveColumn {
    fn add(&mut self, block: &WaveBlock) {
        let first = block.start.frame;
        let bounds = [first, first + u64::from(block.frames.saturating_sub(1))];
        let Some(levels) = &mut self.levels else {
            self.levels = Some(block.levels);
            self.peak_frames = [bounds; 4];
            return;
        };
        let peak = |level: WaveLevel| level.max.max(-level.min);
        for ((level, new), frames) in levels
            .iter_mut()
            .zip(block.levels)
            .zip(&mut self.peak_frames)
        {
            if peak(new) > peak(*level) {
                *frames = bounds;
            }
            level.min = level.min.min(new.min);
            level.max = level.max.max(new.max);
            level.rms_dbfs = new.rms_dbfs;
        }
    }
}

impl Waveform {
    /// Adds blocks of the newest source, whose sample 0 is at `offset`. What is not after the last
    /// one would give a moment a second place.
    pub fn push(&mut self, offset: i64, blocks: Arc<[WaveBlock]>) {
        let batch = Batch { offset, blocks };
        let last = self.covered.back().map_or(i64::MIN, |it| it.to);
        if batch.placed().next().is_none_or(|(from, ..)| from < last) {
            return;
        }
        for (from, to, block) in batch.placed() {
            match self.covered.back_mut() {
                Some(it) if it.to == from && !block.gap_before => it.to = to,
                _ => self.covered.push_back(Covered {
                    from,
                    to,
                    lost: block.gap_before,
                }),
            }
        }
        self.blocks += batch.blocks.len();
        self.batches.push_back(batch);
    }

    /// Drops what ends before a position, or is too much.
    pub fn forget(&mut self, oldest: i64) {
        let mut oldest = oldest;
        while let Some(batch) = self.batches.front()
            && (batch.end() <= oldest || self.blocks > MAX_BLOCKS)
        {
            oldest = oldest.max(batch.end());
            self.blocks -= batch.blocks.len();
            self.batches.pop_front();
        }
        while self.covered.pop_front_if(|it| it.to <= oldest).is_some() {}
        if let Some(first) = self.covered.front_mut()
            && first.from < oldest
        {
            (first.from, first.lost) = (oldest, false);
        }
    }

    /// Whether a half-open range is entirely inside a single contiguous run. A later run proves
    /// a hole; the end of the last run does not (its next publication could just be late).
    pub fn coverage(&self, from: i64, to: i64) -> Coverage {
        let next = self.covered.partition_point(|it| it.to <= from);
        match self.covered.get(next) {
            Some(it) if it.from > from => Coverage::Missing,
            Some(it) if it.to >= to => Coverage::Ready,
            Some(_) if next + 1 < self.covered.len() => Coverage::Missing,
            _ => Coverage::Pending,
        }
    }

    /// The real loss marked by the latest Wave run of the current source, not a publication hole.
    pub fn last_loss(&self, from: i64) -> Option<i64> {
        self.covered
            .iter()
            .rev()
            .take_while(|it| it.from >= from)
            .find(|it| it.lost)
            .map(|it| it.from)
    }

    /// The sample at a position if it is in a block, or else the next one in a direction that is.
    pub fn held_from(&self, position: f64, forward: bool) -> Option<f64> {
        let at = position.round() as i64;
        let next = self.covered.partition_point(|it| it.to <= at);
        let sample = match self.covered.get(next) {
            Some(it) if it.from <= at => at,
            it if forward => it?.from,
            _ => self.covered[next.checked_sub(1)?].to - 1,
        };
        Some(sample as f64)
    }

    /// What the columns of a picture show.
    pub fn columns(&self, timeline: &Timeline, strip: &Strip) -> Vec<WaveColumn> {
        // What is missing at the end is on its way, or was never asked for.
        let last = self.covered.back().map_or(i64::MIN, |it| it.to);
        let pending = match last.saturating_add(LATE) >= timeline.end() as i64 {
            true => i64::MIN,
            false => i64::MAX,
        };
        let gaps = timeline.gaps_in(strip, self.covered.iter().copied(), pending);
        let first = strip.samples(0).start.max(timeline.oldest());
        let skip = self.batches.partition_point(|batch| batch.end() <= first);
        let mut blocks = self.batches.range(skip..).flat_map(Batch::placed);
        let mut next = blocks.find(|(_, to, _)| *to > first);
        let columns = gaps.into_iter().enumerate().map(|(x, time)| {
            let mut column = WaveColumn {
                time,
                ..WaveColumn::default()
            };
            let mut samples = strip.samples(x);
            if samples.is_empty() && strip.centre(x) < strip.end() as f64 {
                // Magnified so much that no sample begins in it.
                samples.start = strip.centre(x).floor() as i64;
                samples.end = samples.start + 1;
            }
            while let Some((from, to, block)) = next
                && from < samples.end
            {
                // On a border it could be of either source.
                if !samples.is_empty() && to > samples.start && !time.is_border() {
                    column.add(block);
                }
                if to > samples.end {
                    // The next column has a part of it too.
                    break;
                }
                next = blocks.next();
            }
            column
        });
        columns.collect()
    }
}

#[cfg(test)]
pub mod tests {
    use std::{f32::consts::FRAC_1_SQRT_2, ops::Range};

    use klangbild_core::{Reading, Stamp, WAVE_BLOCK};

    use super::*;
    use crate::time::{Era, Gap, Moment};

    const BLOCK: u64 = WAVE_BLOCK as u64;

    #[test]
    fn local_comparison_wave_coverage_needs_an_unbroken_retained_run() {
        let mut wave = Waveform::default();
        let block = |frame, gap_before| WaveBlock {
            start: Stamp { epoch: 1, frame },
            frames: WAVE_BLOCK as _,
            gap_before,
            levels: std::array::from_fn(|_| WaveLevel {
                min: 0.0,
                max: 0.0,
                rms_dbfs: Reading::Pending,
            }),
        };
        let n = BLOCK as i64;
        wave.push(0, [block(0, false)].into());
        assert_eq!(wave.coverage(0, n), Coverage::Ready);
        assert_eq!(wave.coverage(0, n + 1), Coverage::Pending);
        wave.push(0, [block(2 * BLOCK, false)].into());
        assert_eq!(wave.coverage(0, 3 * n), Coverage::Missing); // evicted publication
        wave.push(0, [block(3 * BLOCK, true)].into());
        assert_eq!(wave.coverage(2 * n, 4 * n), Coverage::Missing); // zero-length audio discontinuity
        assert_eq!(wave.coverage(3 * n, 4 * n), Coverage::Ready);
        wave.forget(3 * n + 1);
        assert_eq!(wave.coverage(3 * n, 4 * n), Coverage::Missing);
    }

    /// A silent signal of two sources with single peaks, two losses and a part that was not
    /// analysed. Where everything has to be is worked out here from the samples alone.
    pub struct Scene {
        /// Source, samples, and whether some were lost before them.
        pub parts: Vec<(u64, Range<u64>, bool)>,
        /// Source, sample and height in the left channel. All heights are different. The right
        /// channel has the opposite of half of it.
        pub peaks: Vec<(u64, u64, f32)>,
        /// End of the first source, and start of the second one.
        pub border: [i64; 2],
        pub end: i64,
    }

    impl Scene {
        pub fn new() -> Self {
            let parts = vec![
                (1, 0..40_010, false),
                (1, 40_087..70_000, true),
                (1, 75_008..100_000, false),
                (2, 0..30_000, false),
                (2, 35_000..60_000, true),
            ];
            let mut peaks = Vec::new();
            for (source, part, _) in &parts {
                let (first, last) = (part.start, part.end - 1);
                let inside = (1..12).map(|index| first + index * 2_039 + index % 5);
                peaks.extend(
                    [first, last]
                        .into_iter()
                        .chain(inside)
                        .map(|at| (*source, at)),
                );
            }
            let height = |index: usize| (1.0 - index as f32 * 0.01) * [1.0, -1.0][index % 2];
            let peaks = peaks.into_iter().enumerate();
            Self {
                parts,
                peaks: peaks
                    .map(|(index, (source, at))| (source, at, height(index)))
                    .collect(),
                border: [100_000, 104_800],
                end: 164_800,
            }
        }

        /// Where a sample is on the axis.
        pub fn at(&self, source: u64, frame: u64) -> i64 {
            [0, self.border[1]][source as usize - 1] + frame as i64
        }

        /// Blocks as the engine cuts them, in its batches.
        pub fn batches(&self, rms: impl Fn(u64) -> Reading<f32>) -> Vec<Arc<[WaveBlock]>> {
            let mut batches = Vec::new();
            for (source, part, lost) in &self.parts {
                let mut batch: Vec<WaveBlock> = Vec::new();
                let mut start = part.start;
                while start < part.end {
                    let end = ((start / BLOCK + 1) * BLOCK).min(part.end);
                    let inside =
                        |it: &&(u64, u64, f32)| it.0 == *source && (start..end).contains(&it.1);
                    let left = self.peaks.iter().filter(inside).map(|it| it.2);
                    let (min, max) =
                        left.fold((0f32, 0f32), |it, peak| (it.0.min(peak), it.1.max(peak)));
                    let level = |factor: f32| WaveLevel {
                        min: (min * factor).min(max * factor),
                        max: (min * factor).max(max * factor),
                        rms_dbfs: rms(start),
                    };
                    if start % 512 == 0 && !batch.is_empty() {
                        batches.push(std::mem::take(&mut batch).into());
                    }
                    batch.push(WaveBlock {
                        start: Stamp {
                            epoch: *source,
                            frame: start,
                        },
                        frames: (end - start) as u32,
                        gap_before: *lost && start == part.start,
                        levels: [1.0, -0.5, 0.5 * FRAC_1_SQRT_2, 1.5 * FRAC_1_SQRT_2].map(level),
                    });
                    start = end;
                }
                batches.push(batch.into());
            }
            batches
        }

        /// Samples of a column in a picture that ends at `edge`. In whole numbers and from the
        /// right, unlike in [`Strip`].
        pub fn column(&self, edge: i64, span: i64, width: usize, x: usize) -> Range<i64> {
            let start = |x: usize| edge - (width - x) as i64 * span / width as i64;
            start(x)..start(x + 1)
        }

        /// How far the left channel reaches up, or down for a sign of -1, in these samples.
        pub fn reach(&self, samples: &Range<i64>, sign: f32) -> f32 {
            let inside = |it: &&(u64, u64, f32)| samples.contains(&self.at(it.0, it.1));
            let peaks = self.peaks.iter().filter(inside).map(|it| it.2 * sign);
            peaks.fold(0.0, f32::max)
        }

        /// Samples that somebody has analysed.
        fn known(&self) -> impl Iterator<Item = (u64, Range<i64>)> {
            let place = |(source, part, _): &(u64, Range<u64>, bool)| {
                (
                    *source,
                    self.at(*source, part.start)..self.at(*source, part.end),
                )
            };
            self.parts.iter().map(place)
        }
    }

    fn moment(source: u64, frame: u64) -> Moment {
        Moment {
            era: Era {
                engine: 0,
                epoch: source,
            },
            frame,
        }
    }

    /// Everything of a scene, and up to where it is kept.
    fn build(scene: &Scene, rms: impl Fn(u64) -> Reading<f32>) -> (Timeline, Waveform) {
        let mut timeline = Timeline::new(512, 2048, 48_000);
        let mut wave = Waveform::default();
        for blocks in scene.batches(rms) {
            let last = blocks[blocks.len() - 1];
            let end = last.start.frame + u64::from(last.frames);
            let end = moment(last.start.epoch, end);
            timeline.heard(end);
            wave.push(timeline.offset(end.era).unwrap(), blocks);
        }
        (timeline, wave)
    }

    fn meet(a: &Range<i64>, b: &Range<i64>) -> bool {
        a.start < b.end && b.start < a.end
    }

    #[test]
    fn every_column_shows_exactly_what_its_samples_did() {
        let scene = Scene::new();
        let (timeline, wave) = build(&scene, |start| Reading::Valid(-((start / BLOCK) as f32)));
        assert_eq!(timeline.end() as i64, scene.end);
        let border = scene.border[0]..scene.border[1];
        let lost = [40_010..40_087, scene.at(2, 30_000)..scene.at(2, 35_000)];
        let unanalysed = 70_000..75_008;
        let (mut peaks, mut columns) = (0, 0);
        for width in (20..400).step_by(19).chain([1000, 1777, 3001]) {
            for span in [48_000, 91_200, 164_800] {
                for edge in [scene.end, scene.end - 1, scene.end - 60_017] {
                    let strip = Strip::new(edge as f64, span as f64, width);
                    let shown = wave.columns(&timeline, &strip);
                    assert_eq!(shown.len(), width);
                    for (x, column) in shown.iter().enumerate() {
                        let samples = scene.column(edge, span, width, x);
                        let place = format!("{x} of {width}, {span} up to {edge}, {samples:?}");
                        columns += 1;
                        assert_eq!(column.time.is_border(), meet(&samples, &border), "{place}");
                        if column.time.is_border() {
                            assert_eq!(column.levels, None, "{place}");
                            continue;
                        }
                        let has = |parts: &[Range<i64>]| parts.iter().any(|it| meet(it, &samples));
                        assert_eq!(column.time.has(Gap::Lost), has(&lost), "{place}");
                        let is_missing = has(std::slice::from_ref(&unanalysed));
                        assert_eq!(column.time.has(Gap::Unanalysed), is_missing, "{place}");
                        let last = scene.known().filter(|it| meet(&it.1, &samples)).last();
                        assert_eq!(column.levels.is_some(), last.is_some(), "{place}");
                        let (Some(levels), Some((source, part))) = (column.levels, last) else {
                            continue;
                        };
                        // The newest RMS in the column.
                        let last = part.end.min(samples.end) - 1 - scene.at(source, 0);
                        let rms = Reading::Valid(-((last as u64 / BLOCK) as f32));
                        assert_eq!(levels[0].rms_dbfs, rms, "{place}");
                        for (source, frame, height) in &scene.peaks {
                            let at = scene.at(*source, *frame);
                            let found = [levels[0].min, levels[0].max].contains(height);
                            let is_beaten = levels[0].min < *height && *height < levels[0].max;
                            if samples.contains(&at) {
                                assert!(found || is_beaten, "{height} at {at} is not in {place}");
                                peaks += 1;
                            }
                            let around = samples.start - 31..samples.end + 31;
                            assert!(
                                around.contains(&at) || !found,
                                "{height} of {at} is in {place}"
                            );
                        }
                    }
                }
            }
        }
        assert!(peaks > 5_000 && columns > 50_000, "{peaks} {columns}");
    }

    #[test]
    fn what_is_forgotten_is_gone_and_nothing_else() {
        let scene = Scene::new();
        let (timeline, whole) = build(&scene, |_| Reading::Pending);
        let strip = Strip::new(scene.end as f64, scene.end as f64, 1030);
        let before = whole.columns(&timeline, &strip);
        for oldest in [1, 511, 512, 40_050, 72_000, 102_000, 104_900, 150_001] {
            let mut wave = whole.clone();
            wave.forget(oldest);
            assert!(
                wave.covered
                    .iter()
                    .all(|it| it.from >= oldest && it.from < it.to)
            );
            assert_eq!(wave.covered.back().unwrap().to, scene.end);
            let count: usize = wave.batches.iter().map(|it| it.blocks.len()).sum();
            assert_eq!(wave.blocks, count);
            // At most one batch is there for a part of it only.
            let first = wave.batches[0].placed().next().unwrap().0;
            assert!(first + 512 >= oldest.min(75_008), "{first} {oldest}");
            for (x, column) in wave.columns(&timeline, &strip).iter().enumerate() {
                let samples = scene.column(scene.end, scene.end, 1030, x);
                if samples.start >= oldest {
                    assert_eq!(*column, before[x], "{x}, {oldest}");
                }
            }
        }
        // A source that is torn into very short blocks cannot fill the memory.
        let (mut wave, mut at) = (Waveform::default(), 0);
        for _ in 0..MAX_BLOCKS / 16 + 100 {
            let block = |index: u64| WaveBlock {
                start: Stamp {
                    epoch: 1,
                    frame: at + index * 3,
                },
                frames: 2,
                gap_before: true,
                levels: [WaveLevel::default(); 4],
            };
            wave.push(0, (0..16).map(block).collect());
            wave.forget(0);
            at += 48;
        }
        assert!(wave.blocks <= MAX_BLOCKS && wave.covered.len() <= MAX_BLOCKS);
        assert_eq!(wave.covered.back().unwrap().to, at as i64 - 1);
    }

    #[test]
    fn blocks_from_the_past_are_ignored() {
        let scene = Scene::new();
        let (_, mut wave) = build(&scene, |_| Reading::Pending);
        let (blocks, covered) = (wave.blocks, wave.covered.clone());
        let again = scene.batches(|_| Reading::Pending);
        wave.push(scene.border[1], Arc::clone(&again[again.len() - 1]));
        wave.push(scene.border[1], Arc::new([]));
        assert_eq!((wave.blocks, wave.covered), (blocks, covered));
    }

    #[test]
    fn what_is_missing_at_the_end_is_on_its_way_or_was_never_asked_for() {
        let gap = |heard: u64| {
            let (mut timeline, mut wave) = (Timeline::new(512, 2048, 48_000), Waveform::default());
            let scene = Scene {
                parts: vec![(1, 0..48_128, false)],
                ..Scene::new()
            };
            for blocks in scene.batches(|_| Reading::Pending) {
                timeline.heard(moment(1, blocks[0].start.frame + 512));
                wave.push(0, blocks);
            }
            timeline.heard(moment(1, 48_128 + heard));
            let strip = Strip::new(timeline.end(), 48_000.0, 1000);
            let columns = wave.columns(&timeline, &strip);
            (columns[999].levels.is_some(), columns[999].time.gap())
        };
        assert_eq!(gap(0), (true, None));
        assert_eq!(gap(512), (false, Some(Gap::Pending)));
        assert_eq!(gap(1024), (false, Some(Gap::Pending)));
        assert_eq!(gap(9600), (false, Some(Gap::Unanalysed)));
        // Nobody needed it at all.
        let mut timeline = Timeline::new(512, 2048, 48_000);
        timeline.heard(moment(1, 512));
        timeline.heard(moment(1, 48_000));
        let strip = Strip::new(timeline.end(), 40_000.0, 100);
        let columns = Waveform::default().columns(&timeline, &strip);
        let unanalysed = |it: &WaveColumn| it.time.gap() == Some(Gap::Unanalysed);
        assert!(columns.iter().all(unanalysed), "{columns:?}");
    }
}
