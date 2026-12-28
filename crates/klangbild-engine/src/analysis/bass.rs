//! The slow, fine analysis below 300 Hz, only while somebody asks for it.
//!
//! It has nothing in common with the main one but the samples and the formulas, so
//! neither can change the other. See [`Series::Bass`].

use klangbild_core::{BASS_FFT_SIZE, BASS_HOP, Projection, Series, SpectrumRow, bass_bins};

use super::spectrum::Stft;

pub(crate) struct Bass {
    rate: u32,
    stft: Stft,
}

impl Bass {
    pub fn new(rate: u32, channels: usize) -> Self {
        Self {
            rate,
            stft: Stft::lowest(channels, BASS_FFT_SIZE, BASS_HOP, bass_bins(rate)),
        }
    }

    pub fn gap(&mut self) {
        self.stft.clear();
    }

    /// Adds the frame with index `index`; returns a row with the `wanted` spectra when
    /// a window completes. Whether there was a loss before it is not known here.
    pub fn push(
        &mut self,
        frame: &[f32],
        epoch: u64,
        index: u64,
        wanted: &[Projection],
    ) -> Option<SpectrumRow> {
        if !self.stft.push(frame) {
            return None;
        }
        let spectra = wanted.iter().map(|&projection| {
            self.stft.project(projection);
            klangbild_core::Spectrum {
                projection,
                stft_db: self.stft.tones(),
                mel_db: [].into(),
            }
        });
        Some(SpectrumRow {
            series: Series::Bass,
            spectra: spectra.collect(),
            centre: self.stft.centre(epoch, index),
            sample_rate: self.rate,
            fft_size: BASS_FFT_SIZE,
            hop: BASS_HOP,
            gap_before: false,
            mel_supported: [].into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use std::f64::consts::{FRAC_1_SQRT_2, TAU};

    use klangbild_core::{AnalysisConfig, Demand, Event, FLOOR_DB};

    use super::*;
    use crate::analysis::Analyzer;

    const F: u32 = 48_000;
    const N: usize = BASS_FFT_SIZE;
    const RATES: [u32; 4] = [44_100, 48_000, 96_000, 192_000];

    fn near(actual: f32, expected: f64, tolerance: f64) {
        assert!(
            (f64::from(actual) - expected).abs() <= tolerance,
            "{actual} is not within {tolerance} of {expected}"
        );
    }

    fn tone(rate: u32, hz: f64, amplitude: f64) -> impl Fn(usize) -> f64 {
        move |n| amplitude * (TAU * hz * n as f64 / f64::from(rate)).sin()
    }

    fn mono(count: usize, signal: impl Fn(usize) -> f64) -> Vec<f32> {
        (0..count).map(|n| signal(n) as f32).collect()
    }

    fn noise(seed: u64, count: usize) -> Vec<f32> {
        let mut state = seed;
        let mut next = move || {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (state >> 40) as f32 / (1u32 << 23) as f32 - 1.0
        };
        (0..count).map(|_| next() * 0.4).collect()
    }

    fn demand(spectra: &[Projection], bass: &[Projection]) -> Demand {
        Demand {
            spectra: spectra.to_vec(),
            bass: bass.to_vec(),
            bands: Vec::new(),
            wave: false,
            attacks: false,
        }
    }

    fn analyzer(rate: u32, channels: usize, bass: &[Projection]) -> Analyzer {
        let mut analyzer = Analyzer::new(rate, channels, 7, AnalysisConfig::default());
        analyzer.observe(&demand(&[Projection::Stereo], bass));
        analyzer
    }

    /// The bass rows of a signal, which arrives in uneven parts.
    fn feed(analyzer: &mut Analyzer, channels: usize, samples: &[f32]) -> Vec<SpectrumRow> {
        let mut rows = Vec::new();
        let (mut at, mut size) = (0, 1);
        while at < samples.len() {
            size = size * 7 % 1021 + 1;
            let end = (at + size * channels).min(samples.len());
            analyzer.ingest(&samples[at..end], &mut |event| match event {
                Event::Spectrum(row) if row.series == Series::Bass => rows.push(row),
                _ => {}
            });
            at = end;
        }
        rows
    }

    fn rows(rate: u32, channels: usize, bass: &[Projection], samples: &[f32]) -> Vec<SpectrumRow> {
        feed(&mut analyzer(rate, channels, bass), channels, samples)
    }

    fn frames(rows: &[SpectrumRow]) -> Vec<u64> {
        rows.iter().map(|row| row.centre.frame).collect()
    }

    /// Bins that are higher than both of their neighbours.
    fn peaks(levels: &[f32]) -> Vec<usize> {
        let higher = |k: &usize| levels[*k] > levels[k - 1] && levels[*k] > levels[k + 1];
        (1..levels.len() - 1).filter(higher).collect()
    }

    #[test]
    fn rows_have_the_bins_up_to_300_hz_and_exact_stamps() {
        for (rate, bins) in [
            (8_000, 615),
            (44_100, 112),
            (48_000, 103),
            (96_000, 52),
            (192_000, 26),
            (768_000, 7),
        ] {
            let samples = vec![0.0; N + 3 * BASS_HOP + 5];
            let rows = rows(rate, 1, &[Projection::Stereo], &samples);
            assert_eq!(frames(&rows), [8192, 10_240, 12_288, 14_336], "{rate}");
            for row in &rows {
                assert_eq!(
                    (row.sample_rate, row.fft_size, row.hop),
                    (rate, N, BASS_HOP)
                );
                assert_eq!((row.centre.epoch, row.gap_before), (7, false));
                let [spectrum] = &row.spectra[..] else {
                    panic!("one was asked for");
                };
                assert_eq!(spectrum.stft_db.len(), bins, "{rate}");
                assert_eq!(bass_bins(rate), bins);
                let hz = |bin: usize| bin as f64 * f64::from(rate) / N as f64;
                assert!(hz(bins - 1) <= 300.0 && hz(bins) > 300.0);
                assert!(spectrum.mel_db.is_empty() && row.mel_supported.is_empty());
                assert!(spectrum.stft_db.iter().all(|level| *level == FLOOR_DB));
            }
            // Not one sample earlier.
            let short = &samples[..N - 1];
            assert!(super::tests::rows(rate, 1, &[Projection::Stereo], short).is_empty());
        }
    }

    #[test]
    fn tones_have_their_level_at_every_rate() {
        for rate in RATES {
            let step = f64::from(rate) / N as f64;
            for bin in [8.0, 12.0, 20.0] {
                // On a bin, and in the middle between two, where Hann loses 1.42 dB.
                for (off, level) in [(0.0, -6.0206), (0.5, -7.4442)] {
                    let samples = mono(N + BASS_HOP, tone(rate, (bin + off) * step, 0.5));
                    for row in rows(rate, 1, &[Projection::Stereo], &samples) {
                        let levels = &row.spectra[0].stft_db;
                        near(levels[bin as usize], level, 0.01);
                        near(
                            levels[bin as usize + 1],
                            level - 6.0206 * (1.0 - 2.0 * off),
                            0.02,
                        );
                        let far = bin as usize + 4;
                        assert!(off > 0.0 || levels[far] < -90.0, "{}", levels[far]);
                    }
                }
            }
        }
    }

    #[test]
    fn two_notes_are_split_that_the_main_series_shows_as_one() {
        let (low, high) = (tone(F, 46.875, 0.25), tone(F, 58.593_75, 0.25));
        let samples = mono(N + 4 * BASS_HOP, |n| low(n) + high(n));
        let mut analyzer = analyzer(F, 1, &[Projection::Stereo]);
        let (mut main, mut bass) = (Vec::new(), Vec::new());
        analyzer.ingest(&samples, &mut |event| match event {
            Event::Spectrum(row) if row.series == Series::Bass => bass.push(row),
            Event::Spectrum(row) => main.push(row),
            _ => {}
        });
        assert_eq!(bass.len(), 5);
        for row in &bass {
            let levels = &row.spectra[0].stft_db;
            near(levels[16], -12.0412, 0.03);
            near(levels[20], -12.0412, 0.03);
            assert!(levels[18] < -90.0, "{}", levels[18]);
            let loud = peaks(levels).into_iter().filter(|k| levels[*k] > -60.0);
            assert_eq!(loud.collect::<Vec<_>>(), [16, 20]);
        }
        assert!(main.len() > 40);
        // Both are within half a bin there: one band, which pulses with their difference.
        let mut power = [0.0; 8];
        let mut range = [f32::INFINITY, f32::NEG_INFINITY];
        for row in &main {
            assert_eq!((row.series, row.fft_size), (Series::Main, 2048));
            let levels = &row.spectra[0].stft_db;
            range = [range[0].min(levels[2]), range[1].max(levels[2])];
            for (sum, level) in power.iter_mut().zip(&levels[..]) {
                *sum += 10f32.powf(level / 10.0);
            }
        }
        assert_eq!(peaks(&power), [2]);
        assert!(range[1] - range[0] > 20.0, "{range:?}");
    }

    #[test]
    fn every_channel_agrees_with_a_direct_transform() {
        let count = N + BASS_HOP;
        let (left, right) = (noise(1, count), noise(2, count));
        let both: Vec<f32> = left
            .iter()
            .zip(&right)
            .flat_map(|(l, r)| [*l, *r])
            .collect();
        let rows = rows(F, 2, &Projection::ALL, &both);
        assert_eq!(rows.len(), 2);
        let row = &rows[1];
        let order = row.spectra.iter().map(|it| it.projection);
        assert_eq!(order.collect::<Vec<_>>(), Projection::ALL);
        let bin = |samples: &[f32], k: usize| {
            let (mut re, mut im) = (0.0, 0.0);
            for (n, x) in samples[BASS_HOP..].iter().enumerate() {
                let window = 0.5 - 0.5 * (TAU * n as f64 / N as f64).cos();
                let (sin, cos) = (TAU * (k * n % N) as f64 / N as f64).sin_cos();
                re += f64::from(*x) * window * cos;
                im -= f64::from(*x) * window * sin;
            }
            let one = if k == 0 { 1.0 } else { 2.0 };
            [re, im].map(|part| part * one / (N as f64 / 2.0))
        };
        for k in (0..103).step_by(6) {
            let (l, r) = (bin(&left, k), bin(&right, k));
            let power = |of: &dyn Fn(usize) -> f64| of(0).powi(2) + of(1).powi(2);
            let (pl, pr) = (power(&|i| l[i]), power(&|i| r[i]));
            let expected = [
                (pl + pr) / 2.0,
                pl,
                pr,
                power(&|i| (l[i] + r[i]) * FRAC_1_SQRT_2),
                power(&|i| (l[i] - r[i]) * FRAC_1_SQRT_2),
            ];
            for (spectrum, power) in row.spectra.iter().zip(expected) {
                near(spectrum.stft_db[k], 10.0 * power.log10(), 0.002);
            }
        }
    }

    #[test]
    fn mono_answers_every_request_with_its_only_channel() {
        let samples = noise(3, N);
        let expected = &rows(F, 1, &[Projection::Stereo], &samples)[0].spectra[0];
        for asked in [vec![Projection::Side], Projection::ALL.to_vec()] {
            let rows = rows(F, 1, &asked, &samples);
            let [spectrum] = &rows[0].spectra[..] else {
                panic!("{asked:?}");
            };
            assert_eq!(spectrum.projection, Projection::Stereo);
            assert_eq!(spectrum.stft_db, expected.stft_db);
        }
    }

    #[test]
    fn a_tone_starts_and_stops_where_its_samples_are() {
        let hz = 32.0 * f64::from(F) / N as f64;
        let (start, stop) = (40_960, 90_112);
        let sound = tone(F, hz, 0.5);
        let inside = |n: usize| (start..stop).contains(&n);
        let samples = mono(140_000, |n| if inside(n) { sound(n) } else { 0.0 });
        let mut seen = [0; 3];
        for row in rows(F, 1, &[Projection::Stereo], &samples) {
            let centre = row.centre.frame as usize;
            let level = row.spectra[0].stft_db[32];
            let covered = (centre - N / 2..centre + N / 2)
                .filter(|n| inside(*n))
                .count();
            if covered == 0 {
                // Nothing before it begins and after it has ended.
                assert_eq!(level, FLOOR_DB, "{centre}");
                seen[0] += 1;
            } else if covered == N {
                near(level, -6.0206, 0.01);
                seen[1] += 1;
            } else if centre == start || centre == stop {
                // The middle of the window is at the edge, so half of it is there.
                near(level, -12.0412, 0.05);
                seen[2] += 1;
            }
        }
        assert!(seen[0] > 10 && seen[1] > 10 && seen[2] == 2, "{seen:?}");
    }

    #[test]
    fn a_loss_starts_it_over_and_is_marked_once() {
        let samples = noise(4, 60_000);
        for before in [0, 100, N - 1, N, 20_000] {
            for lost in [0, 1, 3000] {
                let mut analyzer = analyzer(F, 1, &[Projection::Stereo]);
                let first = feed(&mut analyzer, 1, &samples[..before]);
                assert_eq!(
                    first.len(),
                    (before + BASS_HOP).saturating_sub(N) / BASS_HOP
                );
                analyzer.gap(lost);
                let after = feed(&mut analyzer, 1, &samples[before..before + N + BASS_HOP]);
                let begin = before as u64 + lost;
                assert_eq!(frames(&after), [begin + 8192, begin + 10_240]);
                assert_eq!([after[0].gap_before, after[1].gap_before], [true, false]);
                // Nothing of before the loss is in it.
                let own = rows(F, 1, &[Projection::Stereo], &samples[before..before + N]);
                assert_eq!(after[0].spectra[0].stft_db, own[0].spectra[0].stft_db);
            }
        }
        // A sample that is no number is a loss as well.
        let mut broken = samples[..3 * N].to_vec();
        broken[N + 50] = f32::NAN;
        let rows = rows(F, 1, &[Projection::Stereo], &broken);
        let after = (N + 51 + N / 2) as u64;
        assert_eq!(frames(&rows)[..2], [8192, after]);
        assert!(!rows[0].gap_before && rows[1].gap_before);
    }

    /// Everything but the bass, exactly as it was published.
    fn others(events: &[Event]) -> Vec<String> {
        let other =
            |event: &&Event| !matches!(event, Event::Spectrum(row) if row.series == Series::Bass);
        events
            .iter()
            .filter(other)
            .map(|it| format!("{it:?}"))
            .collect()
    }

    #[test]
    fn nothing_else_changes_when_it_is_switched_on_or_off() {
        let part = 11_111;
        let (left, right) = (noise(5, 8 * part), noise(6, 8 * part));
        let both: Vec<f32> = left
            .iter()
            .zip(&right)
            .flat_map(|(l, r)| [*l, *r])
            .collect();
        for (channels, samples) in [(1, &left), (2, &both)] {
            let run = |switches: &[&[Projection]]| {
                let mut analyzer = Analyzer::new(F, channels, 7, AnalysisConfig::default());
                let mut events = Vec::new();
                for (index, part) in samples.chunks(part * channels).enumerate() {
                    analyzer.observe(&Demand {
                        wave: true,
                        ..demand(
                            &[Projection::Stereo, Projection::Side],
                            switches[index % switches.len()],
                        )
                    });
                    if index == 5 {
                        analyzer.gap(300);
                    }
                    analyzer.ingest(part, &mut |event| events.push(event));
                }
                events
            };
            let without = run(&[&[]]);
            assert_eq!(others(&without).len(), without.len(), "nobody asked for it");
            assert!(without.len() > 200);
            for switches in [
                &[&Projection::ALL[..]][..],
                &[&[], &Projection::ALL[..], &[Projection::Mid]][..],
            ] {
                let with = run(switches);
                assert!(with.len() > without.len());
                assert_eq!(others(&with), others(&without));
            }
        }
    }

    #[test]
    fn it_starts_when_asked_and_goes_on_with_other_channels() {
        let samples = noise(7, 6 * N);
        let both: Vec<f32> = samples.iter().flat_map(|x| [*x, -*x]).collect();
        let mut analyzer = analyzer(F, 2, &[]);
        assert!(feed(&mut analyzer, 2, &both[..2 * 5000]).is_empty());
        analyzer.observe(&demand(&[], &[Projection::Left]));
        let first = feed(&mut analyzer, 2, &both[2 * 5000..2 * (5000 + N)]);
        assert_eq!(
            frames(&first),
            [5000 + 8192],
            "it has only heard what came since"
        );
        assert!(!first[0].gap_before, "nothing was lost");
        // Another channel, or another size of the main analysis, does not start it over.
        analyzer.observe(&demand(&[], &[Projection::Side, Projection::Left]));
        analyzer.configure(AnalysisConfig {
            fft_size: 8192,
            ..AnalysisConfig::default()
        });
        let at = 5000 + N;
        let next = feed(&mut analyzer, 2, &both[2 * at..2 * (at + BASS_HOP)]);
        assert_eq!(frames(&next), [5000 + 10_240]);
        let found: Vec<_> = next[0].spectra.iter().map(|it| it.projection).collect();
        assert_eq!(found, [Projection::Left, Projection::Side]);
        assert_eq!(next[0].spectra[0].stft_db.len(), 103);
        // Off and on again is a new start.
        analyzer.observe(&demand(&[], &[]));
        analyzer.observe(&demand(&[], &[Projection::Left]));
        let at = at + BASS_HOP;
        let again = feed(&mut analyzer, 2, &both[2 * at..2 * (at + N)]);
        assert_eq!(frames(&again), [at as u64 + 8192]);
    }

    #[test]
    #[ignore = "a measurement"]
    fn how_much_the_bass_costs() {
        let count = F as usize * 60;
        let (left, right) = (noise(1, count), noise(2, count));
        let both: Vec<f32> = left
            .iter()
            .zip(&right)
            .flat_map(|(l, r)| [*l, *r])
            .collect();
        for round in 0..3 {
            for (name, spectra, bass) in [
                ("stereo spectrum", 1, 0),
                ("and one bass", 1, 1),
                ("and five", 1, 5),
                ("five spectra", 5, 0),
                ("and five bass", 5, 5),
            ] {
                let mut analyzer = Analyzer::new(F, 2, 1, AnalysisConfig::default());
                let [spectra, bass] = [spectra, bass].map(|count| &Projection::ALL[..count]);
                analyzer.observe(&demand(spectra, bass));
                let (start, mut slowest) = (std::time::Instant::now(), 0.0f64);
                for part in both.chunks(1024) {
                    let start = std::time::Instant::now();
                    analyzer.ingest(part, &mut |_| {});
                    slowest = slowest.max(start.elapsed().as_secs_f64() * 1e6);
                }
                let load = start.elapsed().as_secs_f64() / 60.0 * 100.0;
                println!("{round} {name}: {load:.3} % of a core, at most {slowest:.0} us");
            }
        }
    }

    /// First frame of every marked row and block, for main, bass and waveform.
    fn marks(events: &[Event]) -> [Vec<u64>; 3] {
        let mut marks = [const { Vec::new() }; 3];
        for event in events {
            match event {
                Event::Spectrum(row) if row.gap_before => {
                    let first = row.centre.frame - row.fft_size as u64 / 2;
                    marks[usize::from(row.series == Series::Bass)].push(first);
                }
                Event::Wave { blocks, .. } => {
                    let lost = blocks.iter().filter(|it| it.gap_before);
                    marks[2].extend(lost.map(|it| it.start.frame));
                }
                _ => {}
            }
        }
        marks
    }

    #[test]
    fn a_loss_is_told_once_whatever_is_changed_before_that() {
        type Change = (&'static str, fn(&mut Analyzer));
        let all = || Demand {
            wave: true,
            ..demand(&[Projection::Stereo], &[Projection::Stereo])
        };
        let size = |analyzer: &mut Analyzer, fft_size| {
            analyzer.configure(AnalysisConfig {
                fft_size,
                ..AnalysisConfig::default()
            });
        };
        let changes: [Change; 7] = [
            ("nothing", |_| {}),
            ("smaller", |it| {
                it.configure(AnalysisConfig {
                    fft_size: 1024,
                    ..AnalysisConfig::default()
                });
            }),
            ("larger", |it| {
                it.configure(AnalysisConfig {
                    fft_size: 8192,
                    ..AnalysisConfig::default()
                });
            }),
            ("back and forth", |it| {
                for fft_size in [8192, 1024, 4096] {
                    it.configure(AnalysisConfig {
                        fft_size,
                        ..AnalysisConfig::default()
                    });
                }
            }),
            ("without spectra", |it| {
                it.observe(&Demand {
                    wave: true,
                    ..demand(&[], &[Projection::Stereo])
                });
            }),
            ("other channels", |it| {
                it.observe(&Demand {
                    wave: true,
                    ..demand(&[Projection::Mid], &Projection::ALL)
                });
            }),
            ("off and on", |it| it.observe(&demand(&[], &[]))),
        ];
        let samples = noise(8, 2 * 50_000);
        for (name, change) in changes {
            for lost in [None, Some(137)] {
                // How much arrives between the loss and the change: nothing, a part of a block of
                // the waveform, some of its blocks, and less than the first rows need.
                for early in [0, 40, 700, 900] {
                    let mut analyzer = Analyzer::new(F, 2, 7, AnalysisConfig::default());
                    size(&mut analyzer, 4096);
                    analyzer.observe(&all());
                    let mut events = Vec::new();
                    let mut play = |analyzer: &mut Analyzer, count: usize| {
                        analyzer.ingest(&samples[..2 * count], &mut |event| events.push(event));
                    };
                    play(&mut analyzer, 40_000);
                    if let Some(lost) = lost {
                        analyzer.gap(lost);
                    }
                    let resume = analyzer.frame();
                    play(&mut analyzer, early);
                    change(&mut analyzer);
                    if name == "off and on" {
                        play(&mut analyzer, 5000);
                        analyzer.observe(&all());
                    }
                    play(&mut analyzer, 50_000);
                    play(&mut analyzer, 50_000);
                    let case = format!("{name}, {lost:?}, {early}");
                    for (series, marks) in marks(&events).into_iter().enumerate() {
                        assert_eq!(marks.len(), usize::from(lost.is_some()), "{series} {case}");
                        assert!(marks.iter().all(|it| *it >= resume), "{series} {case}");
                    }

                    // Another source has nothing to do with it.
                    analyzer.gap(5);
                    let mut next = Analyzer::new(F, 2, 8, AnalysisConfig::default());
                    next.observe(&all());
                    let mut events = Vec::new();
                    next.ingest(&samples, &mut |event| events.push(event));
                    assert!(marks(&events).iter().all(Vec::is_empty), "{case}");
                }
            }
        }
    }

    #[test]
    fn a_loss_while_a_series_is_off_is_told_if_it_had_rows_before() {
        let samples = noise(9, 2 * 40_000);
        for before in [false, true] {
            let mut analyzer = Analyzer::new(F, 2, 7, AnalysisConfig::default());
            let on = Demand {
                wave: true,
                ..demand(&[], &[Projection::Stereo])
            };
            let mut events = Vec::new();
            for step in 0..4 {
                match step {
                    0 if before => analyzer.observe(&on),
                    1 => analyzer.observe(&demand(&[], &[])),
                    2 => {
                        analyzer.gap(100);
                        analyzer.ingest(&samples[..2000], &mut |event| events.push(event));
                    }
                    3 => analyzer.observe(&on),
                    _ => {}
                }
                analyzer.ingest(&samples, &mut |event| events.push(event));
            }
            let [main, bass, wave] = marks(&events).map(|it| it.len());
            // The first rows ever have nothing before them that could be missing.
            assert_eq!(
                [main, bass, wave],
                [1, usize::from(before), usize::from(before)]
            );
        }
    }

    #[test]
    fn another_fft_size_leaves_the_oscilloscope_alone() {
        let samples = noise(10, 2 * 48_000);
        let run = |sizes: &[usize]| {
            let mut analyzer = Analyzer::new(F, 2, 7, AnalysisConfig::default());
            let mut frames = Vec::new();
            for (index, part) in samples.chunks(2 * 1111).enumerate() {
                analyzer.configure(AnalysisConfig {
                    fft_size: sizes[index % sizes.len()],
                    ..AnalysisConfig::default()
                });
                analyzer.ingest(part, &mut |event| {
                    if let Event::Scope(frame) = event {
                        frames.push(format!("{frame:?}"));
                    }
                });
            }
            frames
        };
        let usual = run(&[2048]);
        assert!(usual.len() > 20);
        assert_eq!(run(&[2048, 8192, 1024]), usual);
    }

    #[test]
    fn a_reset_of_the_meters_has_no_part_in_any_loss() {
        let all = Demand {
            wave: true,
            ..demand(
                &[Projection::Stereo, Projection::Side],
                &[Projection::Stereo],
            )
        };
        let samples = noise(11, 2 * 120_000);
        // All that is not from the meters, with a reset at each of these frames.
        let run = |lost: Option<u64>, resets: &[usize]| {
            let mut analyzer = Analyzer::new(F, 2, 7, AnalysisConfig::default());
            analyzer.observe(&all);
            let mut events = Vec::new();
            for (index, part) in samples.chunks(2 * 100).enumerate() {
                let at = index * 100;
                // Before and after the loss at the same place.
                if resets.contains(&at) {
                    analyzer.reset_meters();
                }
                if at == 60_000
                    && let Some(lost) = lost
                {
                    analyzer.gap(lost);
                }
                if resets.contains(&(at + 1)) {
                    analyzer.reset_meters();
                }
                analyzer.ingest(part, &mut |event| events.push(event));
            }
            // The stereo field takes its points from the samples that the meters hold.
            events.retain(|event| !matches!(event, Event::Meters(_) | Event::Stereo(_)));
            let told = marks(&events).map(|it| it.len());
            let events: Vec<_> = events.iter().map(|it| format!("{it:?}")).collect();
            (told, events)
        };
        for lost in [None, Some(0), Some(137)] {
            let usual = run(lost, &[]);
            assert_eq!(usual.0, [usize::from(lost.is_some()); 3]);
            assert!(usual.1.len() > 300);
            for resets in [
                &[20_000][..],
                &[60_000],
                &[60_001],
                // While the loss waits for the first row of the bass.
                &[60_100, 61_000, 70_000],
                &[59_900, 60_000, 60_001, 60_100],
            ] {
                assert!(run(lost, resets) == usual, "{lost:?} {resets:?}");
            }
        }
    }
}
