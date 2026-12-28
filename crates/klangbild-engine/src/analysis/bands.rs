//! Third-octave band powers: rows for the interface, and profiles.
//!
//! Both use the same transform and the same bands, and [`BandSum`] decides for both
//! which rows count.

use std::ops::Range;

use klangbild_core::{
    BandPowers, BandRow, BandSum, PROFILE_BANDS, PROFILE_FFT_SIZE, PROFILE_HOP, PROFILE_METHOD,
    PROFILE_MIN_ROWS, Profile, ProfileEnd, ProfileState, Projection, band_bins,
};

use super::spectrum::Stft;

pub(crate) struct Bands {
    rate: u32,
    stft: Stft,
    bins: [Range<usize>; PROFILE_BANDS],
}

impl Bands {
    pub fn new(rate: u32, channels: usize) -> Self {
        let bins = PROFILE_FFT_SIZE / 2 + 1;
        Self {
            rate,
            stft: Stft::lowest(channels, PROFILE_FFT_SIZE, PROFILE_HOP, bins),
            bins: std::array::from_fn(|band| band_bins(rate, band)),
        }
    }

    pub fn gap(&mut self) {
        self.stft.clear();
    }

    fn powers(&mut self, projection: Projection) -> BandPowers {
        self.stft.project(projection);
        let power = &self.stft.power;
        std::array::from_fn(|band| power[self.bins[band].clone()].iter().sum::<f64>() as f32)
    }

    /// Adds the frame with index `index`; returns a row with the `wanted` channels when a
    /// window completes. Whether there was a loss before it is not known here.
    pub fn push(
        &mut self,
        frame: &[f32],
        epoch: u64,
        index: u64,
        wanted: &[Projection],
    ) -> Option<BandRow> {
        if !self.stft.push(frame) {
            return None;
        }
        let bands = wanted.iter().map(|&it| (it, self.powers(it))).collect();
        Some(BandRow {
            centre: self.stft.centre(epoch, index),
            sample_rate: self.rate,
            gap_before: false,
            bands,
        })
    }
}

/// One profile in the making. Its first window starts with its first frame.
pub(crate) struct Capture {
    bands: Bands,
    projection: Projection,
    sum: BandSum,
    frames: u64,
    total: Option<u64>,
}

impl Capture {
    /// `total` is how many frames there will be, if that is known.
    pub fn new(rate: u32, channels: usize, projection: Projection, total: Option<u64>) -> Self {
        Self {
            bands: Bands::new(rate, channels),
            projection: if channels == 1 {
                Projection::Stereo
            } else {
                projection
            },
            sum: BandSum::default(),
            frames: 0,
            total,
        }
    }

    pub fn frames(&self) -> u64 {
        self.frames
    }

    pub fn is_full(&self) -> bool {
        self.total.is_some_and(|total| self.frames >= total)
    }

    /// Adds one frame. There must be none missing before it.
    pub fn push(&mut self, frame: &[f32]) {
        self.frames += 1;
        if self.bands.stft.push(frame) {
            let powers = self.bands.powers(self.projection);
            self.sum.add(&powers);
        }
    }

    pub fn progress(&self) -> ProfileState {
        ProfileState::Running {
            frames: self.frames,
            sample_rate: self.bands.rate,
            total: self.total,
            rows: self.sum.rows,
            active_rows: self.sum.active_rows,
        }
    }

    pub fn finish(&self, end: ProfileEnd) -> ProfileState {
        let BandSum {
            rows, active_rows, ..
        } = self.sum;
        let Some([mean, max]) = self.sum.levels() else {
            let why = match end {
                ProfileEnd::Complete if rows >= PROFILE_MIN_ROWS => "too little signal",
                ProfileEnd::Complete => "too short",
                ProfileEnd::Stopped => "stopped too early",
                ProfileEnd::Interrupted => "interrupted too early",
            };
            return ProfileState::Failed(format!(
                "{why}: {active_rows} of at least {PROFILE_MIN_ROWS} steps with signal"
            ));
        };
        ProfileState::Done(Box::new(Profile {
            method: PROFILE_METHOD,
            projection: self.projection,
            sample_rate: self.bands.rate,
            frames: PROFILE_FFT_SIZE as u64 + u64::from(rows - 1) * PROFILE_HOP as u64,
            rows,
            active_rows,
            end,
            mean,
            max,
        }))
    }
}

#[cfg(test)]
mod tests {
    use std::f64::consts::TAU;

    use klangbild_core::{AnalysisConfig, Demand, Event, ProfileId, band_edges};

    use super::*;
    use crate::analysis::Analyzer;

    const N: usize = PROFILE_FFT_SIZE;
    const HOP: usize = PROFILE_HOP;
    const F: u32 = 48_000;
    const RATES: [u32; 4] = [44_100, 48_000, 96_000, 192_000];

    fn db(power: f64) -> f64 {
        10.0 * power.log10()
    }

    fn near(actual: f64, expected: f64, tolerance: f64) {
        assert!(
            (actual - expected).abs() <= tolerance,
            "{actual} is not within {tolerance} of {expected}"
        );
    }

    fn sine(rate: u32, hz: f64, amplitude: f64, count: usize) -> Vec<f32> {
        (0..count)
            .map(|n| (amplitude * (TAU * hz * n as f64 / f64::from(rate)).sin()) as f32)
            .collect()
    }

    fn noise(seed: u64, count: usize) -> Vec<f32> {
        let mut state = seed;
        (0..count)
            .map(|_| {
                state = state
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1_442_695_040_888_963_407);
                ((state >> 40) as f32 / (1u32 << 23) as f32 - 1.0) * 0.4
            })
            .collect()
    }

    fn done(state: ProfileState) -> Profile {
        match state {
            ProfileState::Done(profile) => *profile,
            other => panic!("{other:?}"),
        }
    }

    fn profile(rate: u32, samples: &[f32]) -> ProfileState {
        let mut capture = Capture::new(rate, 1, Projection::Stereo, None);
        samples.chunks(1).for_each(|frame| capture.push(frame));
        capture.finish(ProfileEnd::Complete)
    }

    fn seconds(rate: u32, seconds: usize) -> usize {
        rate as usize * seconds
    }

    #[test]
    fn a_sine_has_its_power_in_its_band_at_every_rate() {
        for rate in RATES {
            let profile = done(profile(rate, &sine(rate, 1500.0, 0.5, seconds(rate, 5))));
            near(db(profile.mean[17]), -9.0309, 0.05);
            near(db(profile.max[17]), -9.0309, 0.05);
            assert_eq!(profile.active_rows, profile.rows);
            assert_eq!(profile.sample_rate, rate);
            for band in 0..PROFILE_BANDS {
                let is_known = !band_bins(rate, band).is_empty();
                if !is_known {
                    assert_eq!([profile.mean[band], profile.max[band]], [0.0; 2]);
                } else if band.abs_diff(17) > 1 {
                    assert!(db(profile.mean[band]) < -60.0, "{rate} {band}");
                }
            }
        }
    }

    #[test]
    fn two_levels_have_the_mean_of_their_power_and_the_higher_maximum() {
        for rate in RATES {
            let half = seconds(rate, 15);
            let mut samples = sine(rate, 1500.0, 0.5, half);
            samples.extend(sine(rate, 1500.0, 0.25, half));
            let reference = done(profile(rate, &samples));
            near(db(reference.mean[17]), -11.0721, 0.02);
            near(db(reference.max[17]), -9.0309, 0.02);
            let input = done(profile(rate, &sine(rate, 1500.0, 0.5, half)));
            near(
                db(input.mean[17]) - db(reference.mean[17]) - 2.0,
                0.0412,
                0.02,
            );
        }
    }

    #[test]
    fn half_a_minute_has_700_rows() {
        for (rate, rows) in [
            (44_100, 642),
            (48_000, 700),
            (96_000, 1403),
            (192_000, 2809),
        ] {
            let profile = done(profile(rate, &sine(rate, 1000.0, 0.1, seconds(rate, 30))));
            assert_eq!((profile.rows, profile.end), (rows, ProfileEnd::Complete));
            let fitting = (30 * rate as usize - N) / HOP + 1;
            assert_eq!(rows as usize, fitting);
            assert_eq!(profile.frames, (N + (fitting - 1) * HOP) as u64);
        }
    }

    #[test]
    fn it_takes_twenty_rows_with_signal() {
        let tone = |rows: usize| sine(F, 1000.0, 0.1, N + (rows - 1) * HOP);
        let ProfileState::Failed(why) = profile(F, &tone(19)) else {
            panic!("19 rows are too few");
        };
        assert!(why.contains("too short") && why.contains("19 of"), "{why}");
        assert_eq!(done(profile(F, &tone(20))).active_rows, 20);

        for samples in [
            vec![0.0; seconds(F, 30)],
            sine(F, 1000.0, 1e-4, seconds(F, 30)),
        ] {
            let ProfileState::Failed(why) = profile(F, &samples) else {
                panic!("silence is no reference");
            };
            assert!(
                why.contains("too little signal") && why.contains(" 0 of"),
                "{why}"
            );
        }
        // Silence around a signal neither counts nor lowers the mean.
        let mut samples = vec![0.0; 5 * HOP];
        samples.extend(sine(F, 1500.0, 0.5, seconds(F, 10)));
        samples.extend(vec![0.0; seconds(F, 15)]);
        let profile = done(profile(F, &samples));
        let expected = seconds(F, 10) / HOP;
        assert!(
            (expected..expected + 6).contains(&(profile.active_rows as usize)),
            "{} {expected}",
            profile.active_rows
        );
        near(db(profile.mean[17]), -9.0309, 0.1);
    }

    /// Written anew, with a transform that is as slow as its definition.
    fn slow_power(samples: &[f64], rate: u32, band: usize) -> f64 {
        let window = |n: usize| 0.5 - 0.5 * (TAU * n as f64 / N as f64).cos();
        let squares: f64 = (0..N).map(|n| window(n).powi(2)).sum();
        let [low, high] = band_edges(band);
        (0..=N / 2)
            .filter(|bin| {
                let hz = *bin as f64 * f64::from(rate) / N as f64;
                low <= hz && hz < high
            })
            .map(|bin| {
                let turn = TAU * bin as f64 / N as f64;
                let (mut re, mut im) = (0.0, 0.0);
                for (n, sample) in samples.iter().enumerate() {
                    let (sin, cos) = (turn * n as f64).sin_cos();
                    re += sample * window(n) * cos;
                    im -= sample * window(n) * sin;
                }
                2.0 * (re * re + im * im) / (N as f64 * squares)
            })
            .sum()
    }

    #[test]
    fn every_channel_agrees_with_the_definition() {
        let count = N + 21 * HOP;
        let (left, right) = (noise(1, count), noise(2, count));
        let right: Vec<f32> = right
            .iter()
            .zip(&left)
            .map(|(r, l)| 0.3 * r + 0.2 * l)
            .collect();
        let stereo: Vec<f32> = left
            .iter()
            .zip(&right)
            .flat_map(|(l, r)| [*l, *r])
            .collect();
        // Rows of every channel against their samples.
        let of = |projection: Projection, n: usize| -> [f64; 2] {
            let (l, r) = (f64::from(left[n]), f64::from(right[n]));
            match projection {
                Projection::Stereo => [l / 2f64.sqrt(), r / 2f64.sqrt()],
                Projection::Left => [l, 0.0],
                Projection::Right => [r, 0.0],
                Projection::Mid => [(l + r) / 2f64.sqrt(), 0.0],
                Projection::Side => [(l - r) / 2f64.sqrt(), 0.0],
            }
        };
        let mut bands = Bands::new(F, 2);
        let mut rows = Vec::new();
        for (index, frame) in stereo.chunks(2).enumerate() {
            rows.extend(bands.push(frame, 3, index as u64, &Projection::ALL));
        }
        assert_eq!(rows.len(), 22);
        for index in [0, 21] {
            let row = &rows[index];
            assert_eq!(row.centre.frame, (index * HOP + N / 2) as u64);
            for (projection, powers) in &row.bands {
                for band in [0, 3, 9, 15] {
                    let part = |lane: usize| -> Vec<f64> {
                        (index * HOP..index * HOP + N)
                            .map(|n| of(*projection, n)[lane])
                            .collect()
                    };
                    let expected: f64 = (0..2).map(|it| slow_power(&part(it), F, band)).sum();
                    near(db(f64::from(powers[band])), db(expected), 0.001);
                }
            }
        }
        // A capture is made of the same rows.
        for (at, projection) in Projection::ALL.into_iter().enumerate() {
            let mut capture = Capture::new(F, 2, projection, None);
            stereo.chunks(2).for_each(|frame| capture.push(frame));
            let profile = done(capture.finish(ProfileEnd::Stopped));
            assert_eq!(
                (profile.projection, profile.end),
                (projection, ProfileEnd::Stopped)
            );
            for band in 0..PROFILE_BANDS {
                let all = rows.iter().map(|row| f64::from(row.bands[at].1[band]));
                near(profile.mean[band], all.clone().sum::<f64>() / 22.0, 1e-12);
                near(profile.max[band], all.fold(0.0, f64::max), 1e-12);
            }
        }
    }

    fn demand(bands: &[Projection]) -> Demand {
        Demand {
            spectra: vec![Projection::Stereo, Projection::Side],
            bass: vec![Projection::Mid],
            bands: bands.to_vec(),
            wave: true,
        }
    }

    /// What an analyzer says about these samples if they come in such parts. The job starts
    /// with the first sample at or after a frame.
    fn run(
        channels: usize,
        samples: &[f32],
        parts: &[usize],
        bands: &[Projection],
        job: Option<(usize, Projection)>,
        loss: Option<(usize, u64)>,
    ) -> Vec<Event> {
        let mut analyzer = Analyzer::new(F, channels, 5, AnalysisConfig::default());
        analyzer.observe(&demand(bands));
        let mut events = Vec::new();
        let (mut at, mut parts) = (0, parts.iter().cycle());
        let mut job = job;
        let mut loss = loss;
        while at < samples.len() / channels {
            let mut count = (*parts.next().unwrap()).min(samples.len() / channels - at);
            for stop in [job.map(|it| it.0), loss.map(|it| it.0)]
                .into_iter()
                .flatten()
            {
                if stop > at {
                    count = count.min(stop - at);
                }
            }
            if let Some((from, projection)) = job
                && from == at
            {
                analyzer.capture(ProfileId(9), projection);
                job = None;
            }
            if let Some((from, lost)) = loss
                && from == at
            {
                analyzer.gap(lost);
                loss = None;
            }
            let part = &samples[at * channels..(at + count) * channels];
            analyzer.ingest(part, &mut |event| events.push(event));
            at += count;
        }
        events
    }

    fn results(events: &[Event]) -> Vec<ProfileState> {
        let state = |event: &Event| match event {
            Event::Profile { id, state } => {
                assert_eq!(*id, ProfileId(9));
                (!matches!(state, ProfileState::Running { .. })).then(|| state.clone())
            }
            _ => None,
        };
        events.iter().filter_map(state).collect()
    }

    #[test]
    fn it_does_not_matter_how_the_input_is_split() {
        let samples = noise(4, 2 * seconds(F, 31));
        let from = 12_345;
        let mut first = None;
        for parts in [&[256][..], &[1, 7, 4000, 33], &[100_000], &[2047, 2049]] {
            let job = Some((from, Projection::Side));
            let events = run(2, &samples, parts, &[], job, None);
            let [state] = &results(&events)[..] else {
                panic!("one result");
            };
            let profile = done(state.clone());
            assert_eq!((profile.rows, profile.end), (700, ProfileEnd::Complete));
            assert_eq!(*first.get_or_insert(profile.clone()), profile);
        }
        // It starts exactly where it was asked for.
        let mut capture = Capture::new(F, 2, Projection::Side, None);
        let part = &samples[2 * from..2 * (from + seconds(F, 30))];
        part.chunks(2).for_each(|frame| capture.push(frame));
        assert_eq!(done(capture.finish(ProfileEnd::Complete)), first.unwrap());
    }

    #[test]
    fn a_loss_ends_a_job_with_what_came_before_it() {
        let samples = noise(5, 2 * seconds(F, 20));
        let job = Some((1000, Projection::Stereo));
        let at = seconds(F, 8);
        for lost in [0, 1, 9999] {
            let events = run(2, &samples, &[480], &[], job, Some((at, lost)));
            let [state] = &results(&events)[..] else {
                panic!("one result");
            };
            let profile = done(state.clone());
            assert_eq!(profile.end, ProfileEnd::Interrupted);
            let mut capture = Capture::new(F, 2, Projection::Stereo, None);
            samples[2000..2 * at]
                .chunks(2)
                .for_each(|frame| capture.push(frame));
            assert_eq!(done(capture.finish(ProfileEnd::Interrupted)), profile);
        }
        // So does a sample that is none.
        let mut broken = samples.clone();
        broken[2 * at + 1] = f32::NAN;
        let state = results(&run(2, &broken, &[480], &[], job, None));
        assert_eq!(done(state[0].clone()).end, ProfileEnd::Interrupted);
        // Too early for a result.
        let state = results(&run(2, &samples, &[480], &[], job, Some((20_000, 5))));
        assert!(matches!(&state[..], [ProfileState::Failed(why)] if why.contains("interrupted")));
        // Before its first sample there is nothing that the next ones would be joined to.
        let job = Some((9600, Projection::Stereo));
        let longer = noise(6, 2 * seconds(F, 31));
        let state = results(&run(2, &longer, &[480], &[], job, Some((9600, 77))));
        assert_eq!(done(state[0].clone()).end, ProfileEnd::Complete);
    }

    #[test]
    fn nothing_else_changes_while_a_job_runs() {
        for channels in [1, 2] {
            let samples = noise(7, channels * seconds(F, 32));
            let loss = Some((200_000, 3));
            let others = |events: Vec<Event>| -> Vec<String> {
                let is_other = |it: &Event| !matches!(it, Event::Bands(_) | Event::Profile { .. });
                let events = events.iter().filter(|it| is_other(it));
                events.map(|it| format!("{it:?}")).collect()
            };
            let usual = others(run(channels, &samples, &[256], &[], None, loss));
            assert!(usual.len() > 3000);
            let all = &Projection::ALL;
            for job in [
                None,
                Some((0, Projection::Mid)),
                Some((44_444, Projection::Left)),
            ] {
                let with = others(run(channels, &samples, &[256], all, job, loss));
                assert!(with == usual, "{channels} {job:?}");
            }
        }
    }

    #[test]
    fn rows_for_the_screen_stand_at_their_centre_and_tell_a_loss_once() {
        let samples = noise(8, 2 * seconds(F, 6));
        let at = seconds(F, 3);
        let wanted = [Projection::Side, Projection::Left];
        let events = run(2, &samples, &[300], &wanted, None, Some((at, 5000)));
        let rows: Vec<_> = events
            .iter()
            .filter_map(|event| match event {
                Event::Bands(row) => Some(row),
                _ => None,
            })
            .collect();
        let before = (at - N) / HOP + 1;
        for (index, row) in rows.iter().enumerate() {
            let from = match index.checked_sub(before) {
                None => index * HOP,
                Some(after) => at + 5000 + after * HOP,
            };
            assert_eq!(
                (row.centre.epoch, row.centre.frame),
                (5, (from + N / 2) as u64)
            );
            assert_eq!(row.gap_before, index == before);
            let names: Vec<_> = row.bands.iter().map(|it| it.0).collect();
            assert_eq!(names, [Projection::Left, Projection::Side]);
        }
        assert_eq!(rows.len(), 2 * before);
        // A mono source has one answer for all, also for a job.
        let events = run(
            1,
            &samples,
            &[300],
            &wanted,
            Some((0, Projection::Side)),
            None,
        );
        let of = |it: &Event| match it {
            Event::Bands(row) => Some(row.bands.iter().map(|it| it.0).collect::<Vec<_>>()),
            _ => None,
        };
        assert!(
            events
                .iter()
                .filter_map(of)
                .all(|it| it == [Projection::Stereo])
        );
        let capture = Capture::new(F, 1, Projection::Side, None);
        assert_eq!(capture.projection, Projection::Stereo);
    }

    #[test]
    fn a_long_job_needs_no_more_memory_than_a_short_one() {
        let mut capture = Capture::new(F, 2, Projection::Stereo, None);
        let samples = noise(9, 2 * seconds(F, 60));
        samples.chunks(2).for_each(|frame| capture.push(frame));
        assert_eq!(capture.bands.stft.capacities(), [N; 2]);
        assert!(size_of::<Capture>() < 2000, "{}", size_of::<Capture>());
    }

    /// `cargo test --release -p klangbild-engine -- --ignored --nocapture cost_of_bands`
    #[test]
    #[ignore = "measures"]
    fn cost_of_bands() {
        let samples = noise(10, 2 * seconds(F, 60));
        for (name, bands, job) in [
            ("nothing", &[][..], false),
            ("one channel", &Projection::ALL[..1], false),
            ("five channels", &Projection::ALL[..], false),
            ("a job", &[], true),
            ("one channel and a job", &Projection::ALL[..1], true),
        ] {
            let mut analyzer = Analyzer::new(F, 2, 5, AnalysisConfig::default());
            analyzer.observe(&Demand {
                bands: bands.to_vec(),
                ..Demand::default()
            });
            let start = std::time::Instant::now();
            for (index, part) in samples.chunks(512).enumerate() {
                if job && index % 5000 == 0 {
                    analyzer.capture(ProfileId(1), Projection::Stereo);
                }
                analyzer.ingest(part, &mut |_| ());
            }
            let share = start.elapsed().as_secs_f64() / 60.0 * 100.0;
            println!("{name}: {share:.3} % of a core");
        }
    }
}
