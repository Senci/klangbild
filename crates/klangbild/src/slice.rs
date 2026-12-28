//! The spectrum of one moment, and what was right before it.
//!
//! Nothing is kept for this. Everything is worked out from the rows that the spectrogram shows, for
//! whatever moment is asked for, so both always agree and looking back needs nothing else.

use std::{
    ops::Range,
    sync::{LazyLock, MutexGuard},
};

use crate::{
    axis::{FrequencyAxis, stft_bin},
    live::{Ring, dequantize},
    widgets::hertz_apart,
};

/// Powers of all levels that a ring can store. `10^(level / 10)` for each bin of so many rows would
/// take longer than everything else in a frame.
pub static POWERS: LazyLock<Vec<f32>> = LazyLock::new(|| {
    let power = |stored| 10f32.powf(dequantize(stored as f32) / 10.0);
    (0..=u32::from(u16::MAX)).map(power).collect()
});

/// One row of a ring, and how many right before it are of the same source without anything missing
/// in between.
pub struct Slice<'a> {
    pub ring: MutexGuard<'a, Ring>,
    /// Counted from the first one ever.
    pub row: u64,
    pub before: u64,
    /// Samples from one row to the next.
    pub hop: i64,
    pub sample_rate: u32,
}

impl Slice<'_> {
    pub fn bins(&self) -> usize {
        self.ring.bins()
    }

    /// Levels of these bins in dBFS, as they are stored.
    pub fn levels(&self, bins: &Range<usize>) -> Vec<f32> {
        let mut levels = Vec::new();
        self.each_row(1, |row| {
            levels = row[bins.clone()].iter().map(|it| level(*it)).collect();
        });
        levels
    }

    /// Mean power of each bin over the time that ends with this row, as a level. `None` until there
    /// are rows for all of it: those whose centre is less than that time before the one of this row.
    /// What is stored as the lowest level counts as that, so a mean is never too low.
    pub fn mean(&self, seconds: f64, bins: &Range<usize>) -> Option<Vec<f32>> {
        let rows = self.rows_in(seconds)?;
        let mut sums = vec![0f32; bins.len()];
        let powers = &POWERS[..];
        self.each_row(rows, |row| {
            for (sum, stored) in sums.iter_mut().zip(&row[bins.clone()]) {
                *sum += powers[usize::from(*stored)];
            }
        });
        let mean = |sum: f32| 10.0 * (sum / rows as f32).log10();
        Some(sums.into_iter().map(mean).collect())
    }

    /// The highest level of each bin over the same kind of time.
    pub fn highest(&self, seconds: f64, bins: &Range<usize>) -> Option<Vec<f32>> {
        let rows = self.rows_in(seconds)?;
        let mut highest = vec![0u16; bins.len()];
        self.each_row(rows, |row| {
            for (highest, stored) in highest.iter_mut().zip(&row[bins.clone()]) {
                *highest = (*highest).max(*stored);
            }
        });
        Some(highest.into_iter().map(level).collect())
    }

    /// How many rows have their centre in so much time up to this one, if all of them are there.
    fn rows_in(&self, seconds: f64) -> Option<u64> {
        let samples = (seconds * f64::from(self.sample_rate)).round() as i64;
        let rows = ((samples + self.hop - 1) / self.hop).max(1) as u64;
        (rows <= self.before + 1).then_some(rows)
    }

    /// Goes through the last rows up to this one.
    fn each_row(&self, count: u64, mut read: impl FnMut(&[u16])) {
        let bins = self.bins();
        for mut slots in self.ring.unseen(self.row + 1 - count, self.row + 1) {
            while !slots.is_empty() {
                let (rows, count) = self.ring.rows(&slots);
                rows.chunks_exact(bins).for_each(&mut read);
                slots.start += count;
            }
        }
    }
}

fn level(stored: u16) -> f32 {
    dequantize(f32::from(stored))
}

/// Which bins are in which column of a picture whose frequency goes from left to right. The curve,
/// the columns and the pointer all ask this.
pub struct Partition {
    /// First bin of each column, and the one after the last column.
    first: Vec<usize>,
    axis: FrequencyAxis,
    bins: usize,
    sample_rate: u32,
}

/// Where the columns of a picture begin and end, in whole pixels from its left edge. What is painted
/// and what the pointer reads both come from this.
pub struct Edges(Vec<usize>);

impl Edges {
    /// There are never more columns than pixels, so every one of them has at least one.
    pub fn new(columns: Option<usize>, width: usize) -> Self {
        let columns = columns.unwrap_or(width).clamp(1, width);
        let edge = |column: usize| (2 * column * width + columns) / (2 * columns);
        Self((0..=columns).map(edge).collect())
    }

    pub fn columns(&self) -> usize {
        self.0.len() - 1
    }

    pub fn pixels(&self, column: usize) -> Range<usize> {
        self.0[column]..self.0[column + 1]
    }

    /// The column that a pixel belongs to.
    pub fn column(&self, pixel: usize) -> usize {
        let after = self.0.partition_point(|edge| *edge <= pixel);
        (after - 1).min(self.columns() - 1)
    }
}

/// A bin and its level.
pub type Strongest = (usize, f32);

impl Partition {
    pub fn new(axis: FrequencyAxis, columns: usize, bins: usize, sample_rate: u32) -> Self {
        let bin = |x: usize| {
            stft_bin(
                axis.hz(x as f32 / columns as f32),
                2 * (bins - 1),
                sample_rate,
            )
        };
        let mut first: Vec<_> = (0..columns)
            .map(|x| (bin(x).ceil() as usize).min(bins))
            .collect();
        // The upper end of the range belongs to it.
        let end = (bin(columns) + 0.001).floor() as usize + 1;
        first.push(end.min(bins).max(first[columns - 1]));
        Self {
            first,
            axis,
            bins,
            sample_rate,
        }
    }

    pub fn columns(&self) -> usize {
        self.first.len() - 1
    }

    pub fn hz(&self, bin: usize) -> f32 {
        bin as f32 * self.sample_rate as f32 / (2 * (self.bins - 1)) as f32
    }

    /// The frequency of a bin in words. No other bin has the same.
    pub fn name(&self, bin: usize) -> String {
        hertz_apart(self.hz(bin), self.hz(1))
    }

    /// Where a bin is on the axis, from 0 to 1.
    pub fn position(&self, bin: usize) -> f32 {
        self.axis.position(self.hz(bin))
    }

    /// All bins in the picture and one more at each side, so that a line reaches the edges. There is
    /// no 0 Hz on a logarithmic axis.
    pub fn needed(&self) -> Range<usize> {
        let lowest = usize::from(!matches!(self.axis, FrequencyAxis::Linear { .. }));
        let start = self.first[0].saturating_sub(1).max(lowest);
        let end = (self.first[self.columns()] + 1).min(self.bins);
        start.min(end)..end
    }

    /// The column that has the bin next to a frequency, and that bin. `None` if no bin is in the
    /// picture.
    pub fn find(&self, hz: f32) -> Option<(usize, usize)> {
        let (first, end) = (self.first[0], self.first[self.columns()]);
        let bin = stft_bin(hz, 2 * (self.bins - 1), self.sample_rate).round() as usize;
        let bin = bin.max(first).min(end.checked_sub(1)?);
        // The last column that begins there or before. Those without any bin begin there as well.
        let column = self.first.partition_point(|it| *it <= bin).checked_sub(1)?;
        Some((column, bin))
    }

    pub fn inside(&self, column: usize) -> Range<usize> {
        self.first[column]..self.first[column + 1]
    }

    /// The strongest bin of a column. `levels` begin with the first needed bin.
    pub fn strongest(&self, levels: &[f32], column: usize) -> Option<Strongest> {
        let start = self.needed().start;
        let bins = self.inside(column).filter_map(|bin| {
            let level = levels.get(bin.checked_sub(start)?)?;
            Some((bin, *level))
        });
        bins.reduce(|best, bin| if bin.1 > best.1 { bin } else { best })
    }

    /// The bin next to the middle of a column, for one that has none.
    pub fn nearest(&self, column: usize) -> Option<usize> {
        let middle = (column as f32 + 0.5) / self.columns() as f32;
        let after = self.first[column];
        let needed = self.needed();
        let both = [after.checked_sub(1), Some(after)].into_iter().flatten();
        let far = |bin: &usize| (self.position(*bin) - middle).abs();
        both.filter(|bin| needed.contains(bin))
            .min_by(|a, b| far(a).total_cmp(&far(b)))
    }

    /// The corners of a curve: the strongest bin of each column, and those next to the picture. A
    /// line between them invents nothing, and no peak is missing.
    pub fn corners(&self, levels: &[f32]) -> Vec<Strongest> {
        let needed = self.needed();
        let level = |bin: usize| levels.get(bin - needed.start).map(|level| (bin, *level));
        let before = (needed.start < self.first[0]).then(|| level(needed.start));
        let last = self.first[self.columns()];
        let after = (last < needed.end).then(|| level(last));
        let inside = (0..self.columns()).map(|column| self.strongest(levels, column));
        let all = before.into_iter().chain(inside).chain(after);
        all.flatten().collect()
    }
}

#[cfg(test)]
mod tests {
    use std::{f64::consts::TAU, sync::Mutex};

    use super::*;
    use crate::settings::Scale;

    const RATE: u32 = 48_000;

    fn ring(bins: usize, rows: impl IntoIterator<Item = Vec<f32>>) -> Mutex<Ring> {
        let mut ring = Ring::new(bins, 0);
        rows.into_iter().for_each(|row| ring.push(&row));
        Mutex::new(ring)
    }

    fn slice(ring: &Mutex<Ring>, row: u64, before: u64, hop: i64) -> Slice<'_> {
        Slice {
            ring: ring.lock().unwrap(),
            row,
            before,
            hop,
            sample_rate: RATE,
        }
    }

    fn near(actual: f32, expected: f64) {
        assert!(
            (f64::from(actual) - expected).abs() < 0.02,
            "{actual} {expected}"
        );
    }

    #[test]
    fn means_are_of_power_and_expire_exactly() {
        // A single loud row in silence, at every distance from the one that is looked at.
        for hop in [512, 256, 1024] {
            let count = |samples: i64| (0..).take_while(|it| it * hop < samples).count() as u64;
            let (mean, highest) = (count(24_000), count(48_000));
            let rows = (0..700).map(|row| vec![if row == 300 { -6.0206 } else { -110.0 }]);
            let ring = ring(1, rows);
            for row in 290..700 {
                let slice = slice(&ring, row, row, hop);
                let inside = |rows: u64| (300..300 + rows).contains(&row);
                let level = slice.mean(0.5, &(0..1)).unwrap()[0];
                let power = f64::from(u8::from(inside(mean))) * 0.25 / mean as f64;
                near(level, 10.0 * (power + 1e-11).log10());
                let level = slice.highest(1.0, &(0..1)).unwrap()[0];
                near(level, if inside(highest) { -6.0206 } else { -110.0 });
            }
        }
        // The vectors of the design, for windows of two rows.
        let ring = ring(1, [-6.0206, -12.0412, -12.0412].map(|level| vec![level]));
        let two = 1024.0 / 48_000.0;
        for (row, mean, highest) in [(1, -8.0618, -6.0206), (2, -12.0412, -12.0412)] {
            let slice = slice(&ring, row, row, 512);
            near(slice.mean(two, &(0..1)).unwrap()[0], mean);
            near(slice.highest(two, &(0..1)).unwrap()[0], highest);
        }
    }

    #[test]
    fn nothing_is_said_before_the_time_is_full() {
        let ring = ring(3, (0..200).map(|_| vec![-20.0, -30.0, -40.0]));
        for before in 0..120 {
            let slice = slice(&ring, 150, before, 512);
            // 24000 and 48000 samples hold 47 and 94 rows.
            assert_eq!(slice.mean(0.5, &(1..3)).is_some(), before >= 46, "{before}");
            assert_eq!(
                slice.highest(1.0, &(1..3)).is_some(),
                before >= 93,
                "{before}"
            );
            assert_eq!(slice.levels(&(1..3)).len(), 2);
        }
        let slice = slice(&ring, 150, 100, 512);
        let mean = slice.mean(0.5, &(1..3)).unwrap();
        near(mean[0], -30.0);
        near(mean[1], -40.0);
    }

    #[test]
    fn rows_are_found_wherever_they_are_in_the_ring() {
        let level = |row: u64| -((row % 97) as f32);
        let ring = ring(2, (0..9_000).map(|row| vec![level(row), -50.0]));
        for row in (9_000 - 3_900..9_000).step_by(7) {
            let slice = slice(&ring, row, 200, 512);
            near(slice.levels(&(0..2))[0], level(row).into());
            let powers = (row - 46..=row).map(|row| 10f64.powf(f64::from(level(row)) / 10.0));
            let mean = powers.sum::<f64>() / 47.0;
            near(slice.mean(0.5, &(0..2)).unwrap()[0], 10.0 * mean.log10());
            let highest = (row - 93..=row).map(level).fold(-200.0, f32::max);
            near(slice.highest(1.0, &(0..2)).unwrap()[0], highest.into());
        }
    }

    /// Levels of all bins of a Hann window, by the definition in `signal.md`.
    fn transform(size: usize, signal: impl Fn(usize) -> f64) -> Vec<f32> {
        let window = |n: usize| 0.5 - 0.5 * (TAU * n as f64 / size as f64).cos();
        let samples: Vec<_> = (0..size).map(|n| signal(n) * window(n)).collect();
        let level = |bin: usize| {
            let (mut re, mut im) = (0.0, 0.0);
            for (n, sample) in samples.iter().enumerate() {
                let (sin, cos) = (TAU * (bin * n % size) as f64 / size as f64).sin_cos();
                re += sample * cos;
                im -= sample * sin;
            }
            let one = if bin == 0 || bin == size / 2 {
                1.0
            } else {
                2.0
            };
            let amplitude = one * (re * re + im * im).sqrt() / (size as f64 / 2.0);
            (20.0 * amplitude.log10()) as f32
        };
        (0..=size / 2).map(level).collect()
    }

    #[test]
    fn known_signals_have_their_level_in_every_curve() {
        const SIZE: usize = 1024;
        const HZ: f64 = RATE as f64 / SIZE as f64;
        let tone = |hz: f64, amplitude: f64| {
            move |n: usize| amplitude * (TAU * hz * n as f64 / f64::from(RATE)).sin()
        };
        let curves = |row: Vec<f32>, hz: [f32; 2], columns: usize, column: usize| {
            let ring = ring(SIZE / 2 + 1, (0..94).map(|_| row.clone()));
            let axis = FrequencyAxis::new(Scale::Log, hz[0], hz[1]);
            let partition = Partition::new(axis, columns, SIZE / 2 + 1, RATE);
            let slice = slice(&ring, 93, 93, 512);
            let needed = partition.needed();
            [
                slice.levels(&needed),
                slice.mean(0.5, &needed).unwrap(),
                slice.highest(1.0, &needed).unwrap(),
            ]
            .map(|levels| partition.strongest(&levels, column))
        };
        // On a bin, and in the middle between two, where a Hann window loses 1.42 dB.
        for (bins, level) in [(32.0, -6.0206), (32.5, -7.4442)] {
            let row = transform(SIZE, tone(bins * HZ, 0.5));
            for (bin, shown) in curves(row, [1000.0, 2000.0], 1, 0).map(Option::unwrap) {
                assert!([32, 33].contains(&bin));
                near(shown, level);
            }
        }
        // Two in one column: the stronger one, and not the sum.
        let two = |n| tone(290.0 * HZ, 0.25)(n) + tone(294.0 * HZ, 0.5)(n);
        for (bin, shown) in
            curves(transform(SIZE, two), [10_000.0, 20_000.0], 4, 1).map(Option::unwrap)
        {
            assert_eq!(bin, 294);
            near(shown, -6.0206);
        }
        for (_, shown) in
            curves(transform(SIZE, |_| 0.0), [30.0, 20_000.0], 8, 5).map(Option::unwrap)
        {
            near(shown, -110.0);
        }
    }

    #[test]
    fn the_mean_of_noise_is_its_power() {
        const SIZE: usize = 256;
        let mut state = 1u64;
        let mut noise = move || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1);
            (state >> 32) as f64 / f64::from(u32::MAX) - 0.5
        };
        let rows: Vec<_> = (0..94)
            .map(|_| {
                let samples: Vec<_> = (0..SIZE).map(|_| noise()).collect();
                transform(SIZE, |n| samples[n])
            })
            .collect();
        let ring = ring(SIZE / 2 + 1, rows);
        let mean = slice(&ring, 93, 93, 512).mean(0.5, &(4..124)).unwrap();
        let power = mean
            .iter()
            .map(|level| 10f64.powf(f64::from(*level) / 10.0));
        let power = power.sum::<f64>() / 120.0;
        // Tone power of white noise in a bin is 6 / N of its variance, which is 1 / 12.
        let expected = 10.0 * (6.0 / SIZE as f64 / 12.0).log10();
        // A mean of the levels would be 2.5 dB lower.
        assert!((10.0 * power.log10() - expected).abs() < 0.3);
    }

    #[test]
    fn every_bin_is_in_one_column_and_every_column_names_a_real_bin() {
        for bins in [513, 1025, 4097] {
            for sample_rate in [44_100, 48_000, 96_000] {
                for (scale, min, max) in [
                    (Scale::Log, 30.0, 20_000.0),
                    (Scale::Linear, 10.0, 22_050.0),
                    (Scale::Log, 700.0, 1_100.0),
                    (Scale::Linear, 10_000.0, 15_300.0),
                ] {
                    for columns in [1, 24, 96, 333, 1920] {
                        let axis = FrequencyAxis::new(scale, min, max);
                        let partition = Partition::new(axis, columns, bins, sample_rate);
                        let hz = |bin: usize| {
                            let size = (2 * (bins - 1)) as f64;
                            bin as f64 * f64::from(sample_rate) / size
                        };
                        let unit = |bin: usize| {
                            let (min, max) = (f64::from(min), f64::from(max));
                            match scale {
                                Scale::Linear => (hz(bin) - min) / (max - min),
                                Scale::Log => (hz(bin) / min).ln() / (max / min).ln(),
                            }
                        };
                        let case = format!("{bins} {sample_rate} {min} {columns}");
                        let mut next = partition.inside(0).start;
                        assert!(next == 0 || unit(next - 1) < 1e-5, "{case}");
                        for column in 0..columns {
                            let inside = partition.inside(column);
                            assert_eq!(inside.start, next, "{case}");
                            next = inside.end;
                            for bin in inside {
                                let at = unit(bin) * columns as f64;
                                let range = column as f64 - 0.02..column as f64 + 1.02;
                                assert!(range.contains(&at), "{bin} at {at}, {case}");
                            }
                            // The nearest one by looking at all of them.
                            let middle = (column as f64 + 0.5) / columns as f64;
                            let far = |bin: usize| (unit(bin) - middle).abs();
                            let best = (1..bins).map(far).fold(f64::MAX, f64::min);
                            if partition.inside(column).is_empty() {
                                let found = partition.nearest(column).unwrap();
                                assert!(far(found) < best + 1e-4, "{found}, {case}");
                            }
                        }
                        assert!(next == bins || unit(next) > 1.0 - 1e-5, "{case}");
                    }
                }
            }
        }
    }

    #[test]
    fn every_pixel_belongs_to_the_column_that_is_painted_there() {
        for width in 1..2200 {
            for wanted in [None, Some(24), Some(48), Some(96)] {
                let edges = Edges::new(wanted, width);
                let columns = wanted.unwrap_or(width).min(width);
                assert_eq!(edges.columns(), columns);
                let mut next = 0;
                for column in 0..columns {
                    let pixels = edges.pixels(column);
                    assert!(pixels.start == next && pixels.end > next);
                    let exact = (column * width) as f64 / columns as f64;
                    assert!((next as f64 - exact).abs() <= 0.5);
                    for pixel in [pixels.start, pixels.end - 1] {
                        assert_eq!(edges.column(pixel), column, "{wanted:?} {width} {pixel}");
                    }
                    next = pixels.end;
                }
                assert_eq!(next, width);
            }
        }
    }

    #[test]
    fn every_bin_has_a_name_of_its_own() {
        for sample_rate in [8_000, 44_100, 48_000, 96_000, 192_000] {
            for size in [1024, 2048, 4096, 8192] {
                let bins = size / 2 + 1;
                let axis = FrequencyAxis::new(Scale::Log, 30.0, 20_000.0);
                let partition = Partition::new(axis, 100, bins, sample_rate);
                let names = (0..bins).map(|bin| partition.name(bin));
                let names: std::collections::HashSet<_> = names.collect();
                assert_eq!(names.len(), bins, "{sample_rate} {size}");
            }
        }
        // No more digits than that takes.
        let axis = FrequencyAxis::new(Scale::Log, 30.0, 20_000.0);
        let partition = Partition::new(axis, 100, 1025, RATE);
        let names = [2, 43, 64, 437].map(|bin| partition.name(bin));
        assert_eq!(names, ["47 Hz", "1.01 kHz", "1.5 kHz", "10.24 kHz"]);
    }

    #[test]
    fn both_limits_belong_to_the_range_of_a_graph() {
        use crate::settings::Scale;
        let (mut lost, mut checked) = ([0; 2], 0);
        for size in [1024, 2048, 4096, 8192] {
            let step = 48_000.0 / size as f32;
            for scale in [Scale::Log, Scale::Linear] {
                for low in (1..size / 8).step_by(3) {
                    for high in [low * 2, low * 3 + 1, size / 2] {
                        let axis = FrequencyAxis::new(scale, low as f32 * step, high as f32 * step);
                        for columns in [31, 480, 1333] {
                            let partition = Partition::new(axis, columns, size / 2 + 1, 48_000);
                            lost[0] += usize::from(partition.inside(0).start != low);
                            lost[1] += usize::from(partition.inside(columns - 1).end != high + 1);
                            checked += 1;
                        }
                    }
                }
            }
        }
        assert_eq!(lost, [0, 0], "of {checked}");
    }
}
