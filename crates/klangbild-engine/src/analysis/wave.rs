//! The waveform in blocks: extremes and running RMS of left, right, mid and side.

use std::f64::consts::FRAC_1_SQRT_2;

use klangbild_core::{Event, Reading, Stamp, WAVE_BLOCK, WaveBlock, WaveLevel};

use super::Loss;

/// Samples that are published together. A multiple of [`WAVE_BLOCK`].
const BATCH: u64 = 512;

/// Rolling sums of the squares of left, right, mid and side over the last `W`
/// samples.
///
/// Nothing is ever subtracted, so silence after a loud passage is exactly silent,
/// a side far below left and right keeps its level, and errors do not grow with
/// time: the sum is that of the samples since the
/// last multiple of `W` plus that of the remaining ones before it.
struct Rolling {
    /// Before `at` the squares of this round. From there on, sums of the squares
    /// of the last round from each position to the end.
    rounds: Vec<[f64; 4]>,
    at: usize,
    /// Of this round.
    sum: [f64; 4],
    is_full: bool,
}

impl Rolling {
    fn new(length: usize) -> Self {
        Self {
            rounds: vec![[0.0; 4]; length],
            at: 0,
            sum: [0.0; 4],
            is_full: false,
        }
    }

    fn clear(&mut self) {
        (self.at, self.sum, self.is_full) = (0, [0.0; 4], false);
    }

    fn push(&mut self, values: [f64; 4]) {
        let squares = values.map(|value| value * value);
        self.rounds[self.at] = squares;
        self.sum = add(self.sum, squares);
        self.at += 1;
        if self.at == self.rounds.len() {
            let mut sum = [0.0; 4];
            for entry in self.rounds.iter_mut().rev() {
                sum = add(sum, *entry);
                *entry = sum;
            }
            (self.at, self.sum, self.is_full) = (0, [0.0; 4], true);
        }
    }

    /// Mean powers, once there are enough samples.
    fn powers(&self) -> Option<[f64; 4]> {
        let earlier = self.is_full.then(|| self.rounds[self.at])?;
        Some(add(self.sum, earlier).map(|sum| sum / self.rounds.len() as f64))
    }
}

fn add(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    std::array::from_fn(|lane| a[lane] + b[lane])
}

pub(crate) struct Wave {
    rate: u32,
    rolling: Rolling,
    /// The block that is not complete yet.
    open: Option<WaveBlock>,
    /// Complete blocks of the current batch.
    blocks: Vec<WaveBlock>,
}

impl Wave {
    pub fn new(rate: u32) -> Self {
        Self {
            rate,
            rolling: Rolling::new((rate as f64 * 0.3).round() as usize),
            open: None,
            blocks: Vec::new(),
        }
    }

    /// Samples are missing before the next one.
    pub fn gap(&mut self) {
        self.close();
        self.rolling.clear();
    }

    /// Whether a block that is not published yet tells of a loss.
    pub fn holds_loss(&self) -> bool {
        self.blocks.iter().chain(&self.open).any(|it| it.gap_before)
    }

    /// For a mono source both samples are the same one, and `mono` is set.
    pub fn push(
        &mut self,
        at: Stamp,
        samples: [f32; 2],
        mono: bool,
        loss: &mut Loss,
    ) -> Option<Event> {
        // After a gap the batch before it may be left over.
        let first = self.blocks.first();
        let is_over = first.is_some_and(|it| it.start.frame / BATCH != at.frame / BATCH);
        let mut ready = is_over.then(|| self.publish());

        let [left, right] = samples.map(f64::from);
        let values = if mono {
            [left; 4]
        } else {
            let [mid, side] = [left + right, left - right];
            [left, right, mid * FRAC_1_SQRT_2, side * FRAC_1_SQRT_2]
        };
        self.rolling.push(values);
        let values = values.map(|value| value as f32);
        let block = self.open.get_or_insert_with(|| WaveBlock {
            start: at,
            frames: 0,
            gap_before: loss.take(),
            levels: values.map(|value| WaveLevel {
                min: value,
                max: value,
                rms_dbfs: Reading::Pending,
            }),
        });
        block.frames += 1;
        for (level, value) in block.levels.iter_mut().zip(values) {
            level.min = level.min.min(value);
            level.max = level.max.max(value);
        }
        let next = at.frame + 1;
        if next.is_multiple_of(WAVE_BLOCK as u64) {
            self.close();
            if next.is_multiple_of(BATCH) && ready.is_none() {
                ready = Some(self.publish());
            }
        }
        ready
    }

    /// The block ends with the newest sample, at its usual place or at a loss.
    fn close(&mut self) {
        let Some(mut block) = self.open.take() else {
            return;
        };
        if let Some(powers) = self.rolling.powers() {
            for (level, power) in block.levels.iter_mut().zip(powers) {
                level.rms_dbfs = Reading::Valid((10.0 * power.log10()) as f32);
            }
        }
        self.blocks.push(block);
    }

    fn publish(&mut self) -> Event {
        let blocks = self.blocks.as_slice().into();
        self.blocks.clear();
        Event::Wave {
            sample_rate: self.rate,
            blocks,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::f64::consts::TAU;

    use klangbild_core::{AnalysisConfig, Demand, Projection};

    use super::*;
    use crate::analysis::Analyzer;

    const F: u32 = 48_000;
    /// Samples behind one RMS at that rate.
    const WINDOW: usize = 14_400;

    /// The waveform and nothing else that can be left out.
    fn analyzer(rate: u32, channels: usize) -> Analyzer {
        let mut analyzer = Analyzer::new(rate, channels, 1, AnalysisConfig::default());
        analyzer.observe(&Demand {
            spectra: Vec::new(),
            bass: Vec::new(),
            bands: Vec::new(),
            wave: true,
            attacks: false,
        });
        analyzer
    }

    fn feed(analyzer: &mut Analyzer, blocks: &mut Vec<WaveBlock>, samples: &[f32]) {
        analyzer.ingest(samples, &mut |event| {
            if let Event::Wave { blocks: new, .. } = event {
                blocks.extend_from_slice(&new);
            }
        });
    }

    fn wave(channels: usize, samples: &[f32]) -> Vec<WaveBlock> {
        let mut blocks = Vec::new();
        feed(&mut analyzer(F, channels), &mut blocks, samples);
        blocks
    }

    fn sine(count: usize) -> Vec<f32> {
        let phase = |i: usize| TAU * 1500.0 * i as f64 / f64::from(F);
        (0..count).map(|i| (0.5 * phase(i).sin()) as f32).collect()
    }

    /// Something between -0.5 and 0.5 that never repeats.
    fn noise(seed: u32, count: usize) -> Vec<f32> {
        let mut state = seed;
        let mut next = || {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 8) as f32 / (1 << 24) as f32 - 0.5
        };
        (0..count).map(|_| next()).collect()
    }

    fn frames(left: &[f32], right: &[f32]) -> Vec<[f32; 2]> {
        left.iter().zip(right).map(|(l, r)| [*l, *r]).collect()
    }

    fn rms(block: &WaveBlock, lane: usize) -> Option<f64> {
        match block.levels[lane].rms_dbfs {
            Reading::Valid(db) => Some(db.into()),
            Reading::Pending => None,
            other => panic!("{other:?}"),
        }
    }

    fn end(block: &WaveBlock) -> u64 {
        block.start.frame + u64::from(block.frames)
    }

    fn near(actual: f64, expected: f64, tolerance: f64) {
        assert!(
            (actual - expected).abs() <= tolerance,
            "{actual} {expected}"
        );
    }

    /// Left, right, mid and side of one frame.
    fn lanes([l, r]: [f32; 2]) -> [f64; 4] {
        let (l, r) = (f64::from(l), f64::from(r));
        [l, r, (l + r) * FRAC_1_SQRT_2, (l - r) * FRAC_1_SQRT_2]
    }

    /// Compares blocks with the samples they stand for, the first of which is `first`.
    fn expect_blocks(blocks: &[WaveBlock], frames: &[[f32; 2]], first: u64) {
        for block in blocks {
            let from = (block.start.frame - first) as usize;
            let to = from + block.frames as usize;
            for lane in 0..4 {
                let values = || frames[from..to].iter().map(|frame| lanes(*frame)[lane]);
                let level = block.levels[lane];
                near(level.min.into(), values().fold(f64::MAX, f64::min), 1e-6);
                near(level.max.into(), values().fold(f64::MIN, f64::max), 1e-6);
                // Also if a loss cut the block off.
                assert_eq!(rms(block, lane).is_some(), to >= WINDOW, "{to}");
                let Some(db) = rms(block, lane) else { continue };
                let square = |frame: &[f32; 2]| lanes(*frame)[lane].powi(2);
                let power = frames[to - WINDOW..to].iter().map(square).sum::<f64>() / WINDOW as f64;
                near(10f64.powf(db / 10.0), power, 1e-6 * power + 1e-15);
            }
        }
    }

    #[test]
    fn no_peak_is_lost_wherever_it_is_in_a_block() {
        for at in 480..480 + 3 * WAVE_BLOCK {
            for (channel, value) in [(0, 1.1), (0, -0.7), (1, 0.3), (1, -1.0)] {
                let mut signal = vec![[0.0; 2]; 2048];
                signal[at][channel] = value;
                let blocks = wave(2, signal.as_flattened());
                assert_eq!(blocks.len(), 2048 / WAVE_BLOCK);
                expect_blocks(&blocks, &signal, 0);
                let holds = |it: &&WaveBlock| (it.start.frame..end(it)).contains(&(at as u64));
                let level = blocks.iter().find(holds).unwrap().levels[channel];
                assert_eq!((level.min, level.max), (value.min(0.0), value.max(0.0)));
            }
        }
    }

    #[test]
    fn running_rms_of_known_signals() {
        let silent = f64::NEG_INFINITY;
        for (name, signal, expected) in [
            // It has 450 whole periods in the window.
            ("sine", sine(48_000), -9.0309),
            ("constant", vec![0.5; 48_000], -6.0206),
            ("negative constant", vec![-0.5; 48_000], -6.0206),
            ("silence", vec![0.0; 48_000], silent),
        ] {
            let blocks = wave(2, frames(&signal, &signal).as_flattened());
            for block in &blocks {
                let all = [expected, expected, expected + 3.0103, silent];
                for (lane, expected) in all.into_iter().enumerate() {
                    let pending = end(block) < WINDOW as u64;
                    match rms(block, lane) {
                        None => assert!(pending, "{name}, {lane}"),
                        Some(_) if pending => panic!("{name}, {lane} is too early"),
                        Some(db) if expected == silent => assert_eq!(db, silent, "{name}"),
                        Some(db) => near(db, expected, 0.01),
                    }
                }
            }
        }
    }

    #[test]
    fn a_step_shows_both_levels_and_the_rms_follows_it() {
        let step = 20_010;
        let mut signal = vec![0.0; 48_000];
        signal[step..].fill(0.5);
        for block in wave(1, &signal) {
            let value = |at: u64| if at >= step as u64 { 0.5 } else { 0.0 };
            let (first, last) = (value(block.start.frame), value(end(&block) - 1));
            let level = block.levels[0];
            assert_eq!((level.min, level.max), (first, last));
            let Some(db) = rms(&block, 0) else { continue };
            let inside = end(&block).saturating_sub(step as u64).min(WINDOW as u64);
            near(
                10f64.powf(db / 10.0),
                0.25 * inside as f64 / WINDOW as f64,
                1e-7,
            );
        }
    }

    #[test]
    fn silence_after_a_loud_signal_is_exactly_silent() {
        let silent = |it: &&WaveBlock, lane| rms(it, lane) == Some(f64::NEG_INFINITY);
        // A multiple of the block, plus one window.
        let mut signal = noise(3, 100_000);
        signal.extend(vec![0.0; WINDOW + 512]);
        let blocks = wave(1, &signal);
        let first = blocks.iter().find(|it| silent(it, 0)).unwrap();
        assert_eq!(end(first), 114_400);

        // Once both channels are the same for one window, there is nothing left in side.
        let left = noise(4, 60_000);
        let mut right = noise(5, 60_000);
        right[20_000..].copy_from_slice(&left[20_000..]);
        let blocks = wave(2, frames(&left, &right).as_flattened());
        let first = blocks.iter().find(|it| silent(it, 3)).unwrap();
        assert_eq!(end(first), 34_400);
    }

    #[test]
    fn mid_and_side_come_from_the_samples() {
        // Both channels have the same extremes, but never at the same time.
        let left: Vec<f32> = (0..20_000).map(|i| [0.5, -0.5][i % 2]).collect();
        let right: Vec<f32> = left.iter().map(|value| -value).collect();
        let blocks = wave(2, frames(&left, &right).as_flattened());
        let last = blocks.last().unwrap();
        let [l, r, mid, side] = last.levels.map(|level| (level.min, level.max));
        assert_eq!([l, r, mid], [(-0.5, 0.5), (-0.5, 0.5), (0.0, 0.0)]);
        near(side.1.into(), FRAC_1_SQRT_2, 1e-6);
        assert_eq!(rms(last, 2), Some(f64::NEG_INFINITY));
        near(rms(last, 3).unwrap(), -3.0103, 0.001);

        let signal = frames(&noise(1, 40_000), &noise(2, 40_000));
        expect_blocks(&wave(2, signal.as_flattened()), &signal, 0);
    }

    #[test]
    fn hardly_different_channels_have_the_right_side() {
        for difference in [1e-4f32, 1e-5, 1e-6, 1e-7] {
            let [left, right] = [0.6, 0.6 - difference];
            let exact = (f64::from(left) - f64::from(right)) * FRAC_1_SQRT_2;
            for (signal, lane) in [([left, right], 3), ([left, -right], 2)] {
                let blocks = wave(2, vec![signal; 40_000].as_flattened());
                let levels = blocks.iter().filter_map(|block| rms(block, lane));
                let levels: Vec<_> = levels.collect();
                assert!(levels.len() > 700);
                for db in levels {
                    near(db, 20.0 * exact.log10(), 0.001);
                }
            }
        }
    }

    #[test]
    fn a_loss_is_never_joined_over() {
        let signal = frames(&noise(6, 40_000), &noise(7, 40_000));
        // Also one without a length, and where a block or a batch ends or begins anyway.
        for (before, lost) in [
            (15_000, 1000),
            (15_001, 1),
            (15_010, 0),
            (15_008, 7),
            (15_360, 512),
            (15_359, 1),
            (15_359, 512),
        ] {
            let (head, tail) = signal.split_at(before);
            let (mut analyzer, mut blocks) = (analyzer(F, 2), Vec::new());
            feed(&mut analyzer, &mut blocks, head.as_flattened());
            analyzer.gap(lost);
            feed(&mut analyzer, &mut blocks, tail.as_flattened());
            let after = before as u64 + lost;
            let marked: Vec<_> = blocks.iter().filter(|it| it.gap_before).collect();
            assert_eq!(marked.len(), 1, "{before}, {lost}");
            assert_eq!(marked[0].start.frame, after);
            let split = blocks.iter().position(|it| it.gap_before).unwrap();
            let (first, second) = blocks.split_at(split);
            assert_eq!(end(first.last().unwrap()), before as u64);
            // The RMS starts over as well.
            expect_blocks(first, head, 0);
            expect_blocks(second, tail, after);
            for pair in first.windows(2).chain(second.windows(2)) {
                assert_eq!(end(&pair[0]), pair[1].start.frame);
                assert!(end(&pair[0]).is_multiple_of(WAVE_BLOCK as u64));
            }
        }
    }

    #[test]
    fn samples_that_are_no_numbers_are_a_loss() {
        let mut signal = vec![0.25; 4096];
        for bad in [1000, 1001, 1003, 2047] {
            signal[bad] = f32::NAN;
        }
        let blocks = wave(1, &signal);
        let marked = blocks.iter().filter(|it| it.gap_before);
        let starts: Vec<_> = marked.map(|it| it.start.frame).collect();
        assert_eq!(starts, [1002, 1004, 2048]);
        assert_eq!(blocks.iter().map(|it| it.frames).sum::<u32>(), 4096 - 4);
    }

    #[test]
    fn it_does_not_matter_how_the_input_was_split() {
        let signal = frames(&noise(8, 20_000), &noise(9, 20_000));
        let whole = wave(2, signal.as_flattened());
        for size in [1, 7, 31, 480, 513, 9999] {
            let (mut analyzer, mut blocks) = (analyzer(F, 2), Vec::new());
            for part in signal.chunks(size) {
                feed(&mut analyzer, &mut blocks, part.as_flattened());
            }
            assert_eq!(blocks, whole, "{size}");
        }
    }

    #[test]
    fn all_levels_of_a_mono_source_are_its_channel() {
        let signal = noise(10, 20_000);
        let blocks = wave(1, &signal);
        let twice = wave(2, frames(&signal, &signal).as_flattened());
        assert_eq!(blocks.len(), twice.len());
        for (mono, both) in blocks.iter().zip(&twice) {
            assert_eq!(mono.levels, [both.levels[0]; 4]);
        }
    }

    #[test]
    fn it_is_only_computed_when_asked_for() {
        let tone = sine(4096);
        let (mut analyzer, mut blocks) = (analyzer(F, 1), Vec::new());
        let all = 4096 / WAVE_BLOCK;
        let demand = |wave| Demand {
            spectra: vec![Projection::Stereo],
            bass: Vec::new(),
            bands: Vec::new(),
            wave,
            attacks: false,
        };
        feed(&mut analyzer, &mut blocks, &tone);
        // Another wish besides changes nothing.
        analyzer.observe(&demand(true));
        feed(&mut analyzer, &mut blocks, &tone);
        assert_eq!(blocks.len(), 2 * all);
        analyzer.observe(&demand(false));
        feed(&mut analyzer, &mut blocks, &tone);
        assert_eq!(blocks.len(), 2 * all);
        // Later there is a hole, but nothing was lost.
        analyzer.observe(&demand(true));
        feed(&mut analyzer, &mut blocks, &tone);
        let first = blocks[2 * all];
        assert_eq!((first.start.frame, first.gap_before), (3 * 4096, false));

        let (mut usual, mut none) = (
            Analyzer::new(F, 1, 1, AnalysisConfig::default()),
            Vec::new(),
        );
        feed(&mut usual, &mut none, &tone);
        assert!(none.is_empty(), "nobody asked");
    }

    #[test]
    fn the_window_follows_the_sample_rate() {
        for (rate, window) in [(8_000, 2_400), (44_100, 13_230), (192_000, 57_600)] {
            let mut blocks = Vec::new();
            feed(&mut analyzer(rate, 1), &mut blocks, &vec![0.5; 2 * window]);
            let first = blocks.iter().find(|it| rms(it, 0).is_some()).unwrap();
            assert!(end(first) - (window as u64) < WAVE_BLOCK as u64, "{rate}");
            near(rms(first, 0).unwrap(), -6.0206, 0.001);
        }
    }

    #[test]
    #[ignore = "a measurement"]
    fn how_much_the_waveform_costs() {
        let count = F as usize * 60;
        let signal = frames(&noise(1, count), &noise(2, count));
        for round in 0..3 {
            for (name, spectra, wave) in [
                ("neither", 0, false),
                ("waveform", 0, true),
                ("stereo spectrum", 1, false),
                ("both", 1, true),
            ] {
                let mut analyzer = Analyzer::new(F, 2, 1, AnalysisConfig::default());
                analyzer.observe(&Demand {
                    spectra: Projection::ALL[..spectra].to_vec(),
                    bass: Vec::new(),
                    bands: Vec::new(),
                    wave,
                    attacks: false,
                });
                let (start, mut slowest) = (std::time::Instant::now(), 0.0f64);
                for part in signal.chunks(512) {
                    let start = std::time::Instant::now();
                    analyzer.ingest(part.as_flattened(), &mut |_| {});
                    slowest = slowest.max(start.elapsed().as_secs_f64() * 1e6);
                }
                let load = start.elapsed().as_secs_f64() / 60.0 * 100.0;
                println!("{round} {name}: {load:.3} % of a core, at most {slowest:.0} us");
            }
        }
    }
}
