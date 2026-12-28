//! Every numeric acceptance check of `docs/research/signal.md` for the views and
//! meters, on synthetic signals, plus partition and gap behaviour. File-domain
//! checks (integer rails, decoding) live with the audit tests.

use std::f64::consts::{FRAC_1_SQRT_2, FRAC_PI_2, FRAC_PI_4, TAU};

use ebur128::{EbuR128, Mode};
use klangbild_core::{
    AnalysisConfig, Demand, Edge, Event, FLOOR_DB, Loudness, Meters, Projection, Reading,
    ScopeFrame, SpectrumRow, StereoFrame, TriggerMode,
};

use super::{
    Analyzer, Ring,
    bandwidth::BandwidthMeter,
    db_amplitude,
    levels::{Meter, Span},
    loudness::gated,
    scope::Scope,
    spectrum::{MelBank, Stft},
    stereo::{correlation, goniometer},
};

const F: u32 = 48_000;

fn near(actual: f64, expected: f64, tolerance: f64) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "{actual} is not within {tolerance} of {expected}"
    );
}

fn sine_at(rate: u32, f: f64, a: f64, phase: f64, n: usize) -> Vec<f32> {
    (0..n)
        .map(|i| (a * (TAU * f * i as f64 / rate as f64 + phase).sin()) as f32)
        .collect()
}

fn sine(f: f64, a: f64, n: usize) -> Vec<f32> {
    sine_at(F, f, a, 0.0, n)
}

/// What the spectra of every projection say about one stereo signal.
fn project(samples: &[f32]) -> Out {
    let mut analyzer = Analyzer::new(F, 2, 1, AnalysisConfig::default());
    analyzer.observe(&spectra(&Projection::ALL));
    let mut out = Out::default();
    feed(&mut analyzer, &mut out, samples);
    out
}

/// Demand for these spectra and nothing else.
fn spectra(projections: &[Projection]) -> Demand {
    Demand {
        spectra: projections.to_vec(),
        bass: Vec::new(),
        bands: Vec::new(),
        wave: false,
        attacks: false,
    }
}

fn projections(row: &SpectrumRow) -> Vec<Projection> {
    row.spectra.iter().map(|s| s.projection).collect()
}

/// 1500 → 6000 Hz over one second.
fn sweep() -> Vec<f32> {
    (0..F)
        .map(|i| {
            let t = i as f64 / F as f64;
            (0.5 * (TAU * (1500.0 * t + 2250.0 * t * t)).sin()) as f32
        })
        .collect()
}

fn scaled(x: &[f32], k: f32) -> Vec<f32> {
    x.iter().map(|v| v * k).collect()
}

fn stereo(l: &[f32], r: &[f32]) -> Vec<f32> {
    l.iter().zip(r).flat_map(|(&l, &r)| [l, r]).collect()
}

// --- Projections ---

#[test]
fn projections_of_known_signals_have_their_levels() {
    // A tone of amplitude 0.5 is −6.0206 dBFS, and mean power halves once more.
    let tone = sine(1500.0, 0.5, 4096);
    let half = scaled(&tone, 0.5);
    let none = vec![0.0; tone.len()];
    let inverted = scaled(&tone, -1.0);
    let silent = f32::NEG_INFINITY as f64;
    // Stereo, left, right, mid and side.
    for (name, left, right, expected) in [
        (
            "only left",
            &tone,
            &none,
            [-9.0309, -6.0206, silent, -9.0309, -9.0309],
        ),
        (
            "only right",
            &none,
            &tone,
            [-9.0309, silent, -6.0206, -9.0309, -9.0309],
        ),
        (
            "equal",
            &tone,
            &tone,
            [-6.0206, -6.0206, -6.0206, -3.0103, silent],
        ),
        (
            "opposite",
            &tone,
            &inverted,
            [-6.0206, -6.0206, -6.0206, silent, -3.0103],
        ),
        // (0.5 ± 0.25) / √2 are 0.53033 and 0.17678.
        (
            "left louder",
            &tone,
            &half,
            [-8.0618, -6.0206, -12.0412, -5.5091, -15.0515],
        ),
    ] {
        let out = project(&stereo(left, right));
        let row = &out.rows[0];
        assert_eq!(projections(row), Projection::ALL);
        for (spectrum, expected) in row.spectra.iter().zip(expected) {
            println!("{name}: {:?} {}", spectrum.projection, spectrum.stft_db[64]);
            let bands = || spectrum.mel_db.iter().filter(|db| db.is_finite());
            if expected == silent {
                let mut levels = spectrum.stft_db.iter().chain(bands());
                assert!(levels.all(|&db| db == FLOOR_DB), "{name}");
            } else {
                near(spectrum.stft_db[64] as f64, expected, 0.02);
                // The power of a sine is 3.01 dB below its peak. It is spread over triangles
                // that add up to one.
                let power: f64 = bands().map(|&db| 10f64.powf(db as f64 / 10.0)).sum();
                near(10.0 * power.log10(), expected - 3.0103, 0.05);
            }
        }
    }
}

#[test]
fn a_projection_is_the_spectrum_of_the_projected_samples() {
    let (left, right) = (noise(7, 0.1, 2048), noise(8, 0.2, 2048));
    let mixed = |sign: f32| -> Vec<f32> {
        let pairs = left.iter().zip(&right);
        pairs
            .map(|(l, r)| (l + sign * r) * FRAC_1_SQRT_2 as f32)
            .collect()
    };
    let out = project(&stereo(&left, &right));
    let spectra = &out.rows[0].spectra;
    for (at, samples) in [(1, &left), (2, &right), (3, &mixed(1.0)), (4, &mixed(-1.0))] {
        let alone = analyze(1, samples);
        let alone = &alone.rows[0].spectra[0];
        let pairs = spectra[at].stft_db.iter().zip(alone.stft_db.iter());
        let pairs = pairs.chain(spectra[at].mel_db.iter().zip(alone.mel_db.iter()));
        for (&projected, &expected) in pairs {
            if expected > -100.0 {
                near(projected as f64, expected as f64, 0.01);
            }
        }
    }
    // Mid and side together have the power of left and right.
    let power = |at: usize, k: usize| 10f64.powf(spectra[at].stft_db[k] as f64 / 10.0);
    for k in 0..1025 {
        let sum = power(1, k) + power(2, k);
        near((power(3, k) + power(4, k)) / sum, 1.0, 1e-3);
        near(2.0 * power(0, k) / sum, 1.0, 1e-3);
    }
}

#[test]
fn rows_have_the_spectra_that_were_asked_for_last() {
    use Projection::{Left, Mid, Side, Stereo};
    let tone = sine(1500.0, 0.5, 9600);
    let samples = stereo(&tone, &scaled(&tone, 0.5));
    let mut analyzer = Analyzer::new(F, 2, 1, AnalysisConfig::default());
    let mut centre = None;
    let mut width = None;
    for (asked, expected) in [
        (None, vec![Stereo]),
        (Some(vec![Side, Left, Side, Left]), vec![Left, Side]),
        (Some(vec![]), vec![]),
        (Some(vec![Mid]), vec![Mid]),
    ] {
        if let Some(asked) = asked {
            analyzer.observe(&spectra(&asked));
        }
        let mut out = Out::default();
        feed(&mut analyzer, &mut out, &samples);
        assert!(!out.rows.is_empty() && !out.scopes.is_empty());
        for row in &out.rows {
            assert_eq!(projections(row), expected);
            // The rows go on without a hole.
            assert!(!row.gap_before);
            if let Some(before) = centre.replace(row.centre.frame) {
                assert_eq!(row.centre.frame, before + 512);
            }
        }
        // And the width does not depend on what is shown.
        let width_now = out.stereo.last().unwrap().width;
        let mut valid = width_now.iter().filter(|w| matches!(w, Reading::Valid(_)));
        let now = value(*valid.next().unwrap());
        near(now, *width.get_or_insert(now), 1e-4);
    }
    // New transforms keep the request.
    analyzer.configure(AnalysisConfig {
        fft_size: 4096,
        ..Default::default()
    });
    let mut out = Out::default();
    feed(&mut analyzer, &mut out, &samples);
    assert_eq!(projections(&out.rows[0]), [Mid]);
}

#[test]
fn a_mono_source_answers_with_its_only_channel() {
    use Projection::{Left, Side, Stereo};
    let tone = sine(1500.0, 0.5, 4096);
    for (asked, expected) in [(vec![Side, Left], vec![Stereo]), (vec![], vec![])] {
        let mut analyzer = Analyzer::new(F, 1, 1, AnalysisConfig::default());
        analyzer.observe(&spectra(&asked));
        let mut out = Out::default();
        feed(&mut analyzer, &mut out, &tone);
        assert_eq!(projections(&out.rows[0]), expected);
        for spectrum in &out.rows[0].spectra {
            near(spectrum.stft_db[64] as f64, -6.0206, 0.02);
        }
    }
}

/// `cargo test --release -p klangbild-engine load -- --ignored --nocapture`
#[test]
#[ignore = "a measurement, not a check"]
fn load_of_one_two_and_five_projections() {
    let seconds = 60;
    let frames = seconds * F as usize;
    let samples = stereo(&noise(1, 0.1, frames), &noise(2, 0.1, frames));
    for count in [0, 1, 2, 5] {
        let mut analyzer = Analyzer::new(F, 2, 1, AnalysisConfig::default());
        analyzer.observe(&spectra(&Projection::ALL[..count]));
        let mut hops: Vec<f64> = Vec::new();
        // One hop at a time, as the worker does it at most.
        for hop in samples.chunks(1024) {
            let start = std::time::Instant::now();
            analyzer.ingest(hop, &mut |event| drop(std::hint::black_box(event)));
            hops.push(start.elapsed().as_secs_f64() * 1e3);
        }
        let load = hops.iter().sum::<f64>() / (seconds as f64 * 1e3) * 100.0;
        hops.sort_by(f64::total_cmp);
        let p99 = hops[hops.len() * 99 / 100];
        println!("{count} projections: {load:.2} % of one core, p99 {p99:.3} ms per hop");
    }
}

/// Seeded standard normal noise (xorshift64* and Box-Muller).
fn noise(seed: u64, sigma: f64, n: usize) -> Vec<f32> {
    let mut state = seed;
    let mut uniform = move || {
        state ^= state >> 12;
        state ^= state << 25;
        state ^= state >> 27;
        (state.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11) as f64 / (1u64 << 53) as f64
    };
    (0..n)
        .map(|_| {
            let radius = (-2.0 * (1.0 - uniform()).ln()).sqrt();
            (sigma * radius * (TAU * uniform()).cos()) as f32
        })
        .collect()
}

#[derive(Default)]
struct Out {
    rows: Vec<SpectrumRow>,
    scopes: Vec<ScopeFrame>,
    stereo: Vec<StereoFrame>,
    meters: Vec<Meters>,
}

impl Out {
    fn take(&mut self, event: Event) {
        match event {
            Event::Spectrum(row) => self.rows.push(row),
            Event::Scope(frame) => self.scopes.push(frame),
            Event::Stereo(frame) => self.stereo.push(frame),
            Event::Meters(meters) => self.meters.push(meters),
            _ => panic!("unexpected event"),
        }
    }
}

fn feed(analyzer: &mut Analyzer, out: &mut Out, samples: &[f32]) {
    analyzer.ingest(samples, &mut |e| out.take(e));
}

fn analyze(channels: usize, samples: &[f32]) -> Out {
    let mut analyzer = Analyzer::new(F, channels, 1, AnalysisConfig::default());
    let mut out = Out::default();
    feed(&mut analyzer, &mut out, samples);
    out
}

fn measure(rate: u32, channels: usize, span: Span, samples: &[f32]) -> Meter {
    let mut meter = Meter::new(rate, channels, span);
    meter.push(samples, None);
    meter
}

/// The first full window of a signal.
fn transform(channels: usize, samples: &[f32]) -> Stft {
    let mut stft = Stft::new(channels, 2048, 512);
    let done = samples.chunks_exact(channels).any(|f| stft.push(f));
    assert!(done, "signal shorter than one window");
    stft.project(Projection::Stereo);
    stft
}

fn peak_index(values: impl IntoIterator<Item = f64>) -> usize {
    values
        .into_iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(&b.1))
        .unwrap()
        .0
}

fn value(reading: Reading<f32>) -> f64 {
    match reading {
        Reading::Valid(v) => v as f64,
        other => panic!("expected a valid reading, got {other:?}"),
    }
}

// --- STFT spectrogram ---

#[test]
fn stft_tone_level_and_power() {
    let tone = sine(1500.0, 0.5, 2048);
    let antiphase = stereo(&tone, &scaled(&tone, -1.0));
    for (channels, signal) in [(1, &tone), (2, &antiphase)] {
        let row = &analyze(channels, signal).rows[0];
        assert_eq!(row.spectra[0].stft_db.len(), 1025);
        assert_eq!(row.centre.frame, 1024);
        assert_eq!(
            peak_index(row.spectra[0].stft_db.iter().map(|&v| v as f64)),
            64
        );
        near(row.spectra[0].stft_db[64] as f64, -6.0206, 0.02);
        near(transform(channels, signal).power.iter().sum(), 0.125, 1e-5);
    }
}

#[test]
fn stft_dc_is_not_doubled() {
    let row = &analyze(1, &[0.25; 2048]).rows[0];
    near(row.spectra[0].stft_db[0] as f64, -12.041, 0.02);
    // A periodic Hann window puts the same one-sided amplitude into bin 1, so
    // bin 0 ties for the maximum rather than being the only peak.
    assert!(
        row.spectra[0]
            .stft_db
            .iter()
            .all(|&v| v <= row.spectra[0].stft_db[0] + 0.001)
    );
    near(row.spectra[0].stft_db[1] as f64, -12.041, 0.02);
}

#[test]
fn sweep_ridge_follows_stft_and_mel() {
    let out = analyze(1, &sweep());
    assert_eq!(out.rows.len(), (48_000 - 2048) / 512 + 1);
    let mel = MelBank::new(F, 2048);
    let bin = F as f64 / 2048.0;
    // Only full windows exist, so there are no partial end windows to skip.
    for row in &out.rows {
        let target = 1500.0 + 4500.0 * row.centre.frame as f64 / F as f64;
        let ridge = peak_index(row.spectra[0].stft_db.iter().map(|&v| v as f64));
        near(ridge as f64 * bin, target, bin);
        let nearest = peak_index(mel.centres.iter().map(|c| {
            let m = |f: f64| (1.0 + f / 700.0).ln();
            -(m(*c) - m(target)).abs()
        }));
        let band = peak_index(row.spectra[0].mel_db.iter().map(|&v| v as f64));
        assert!(band.abs_diff(nearest) <= 1, "{band} vs {nearest}");
    }
}

// --- Mel pseudo-spectrogram ---

#[test]
fn mel_band_power() {
    let tone = sine(1500.0, 0.5, 2048);
    let antiphase = stereo(&tone, &scaled(&tone, -1.0));
    let mel = MelBank::new(F, 2048);
    let bands = |signal: &[f32]| -> Vec<f64> {
        mel.apply(&transform(2, signal).power)
            .map(|b| b.expect("every band has support at 2048 points"))
            .collect()
    };
    let quiet = bands(&antiphase);
    assert_eq!(quiet.len(), 80);
    assert_eq!(peak_index(quiet.iter().copied()), 26);
    near(mel.centres[26], 1505.69, 0.01);
    near(10.0 * quiet[26].log10(), -9.627, 0.08);
    assert!(quiet.iter().sum::<f64>() <= 0.125 + 1e-5);
    near(
        analyze(2, &antiphase).rows[0].spectra[0].mel_db[26] as f64,
        -9.627,
        0.08,
    );

    let loud = bands(&scaled(&antiphase, 2.0));
    let mut compared = 0;
    for (q, l) in quiet.iter().zip(&loud) {
        // Below −120 dB a band holds only rounding noise.
        if *q > 1e-12 {
            near(10.0 * (l / q).log10(), 6.0206, 0.02);
            compared += 1;
        }
    }
    assert!(compared >= 2);

    assert!(bands(&[0.0; 4096]).iter().all(|&b| b == 0.0));
}

#[test]
fn mel_marks_bands_without_fft_support() {
    let mut analyzer = Analyzer::new(
        F,
        1,
        1,
        AnalysisConfig {
            fft_size: 256,
            hop: 128,
            ..Default::default()
        },
    );
    let mut out = Out::default();
    feed(&mut analyzer, &mut out, &[0.0; 256]);
    let mel = &out.rows[0].spectra[0].mel_db;
    assert!(mel.contains(&f32::NEG_INFINITY));
    assert!(
        mel.iter()
            .all(|&v| v == f32::NEG_INFINITY || v == klangbild_core::FLOOR_DB)
    );
}

#[test]
fn mel_bands_without_a_bin_are_marked_apart_from_silence() {
    // At 96 kHz with FFT 1024, band 0 spans about 20–82 Hz and bin 1 is at
    // 93.75 Hz.
    for (rate, fft_size) in [(96_000, 1024), (48_000, 256), (48_000, 2048)] {
        let config = AnalysisConfig {
            fft_size,
            hop: fft_size / 2,
            ..Default::default()
        };
        // The band edges of signal.md, independent of the filter bank.
        let mel = |f: f64| 2595.0 * (1.0 + f / 700.0).log10();
        let (low, high) = (mel(20.0), mel(20_000f64.min(rate as f64 / 2.0)));
        let edge =
            |i: usize| 700.0 * (10f64.powf((low + (high - low) * i as f64 / 81.0) / 2595.0) - 1.0);
        let bin_hz = rate as f64 / fft_size as f64;
        let expected: Vec<bool> = (0..80)
            .map(|j| {
                (0..=fft_size / 2)
                    .map(|k| k as f64 * bin_hz)
                    .any(|f| f > edge(j) && f < edge(j + 2))
            })
            .collect();
        assert_eq!(expected[0], fft_size == 2048, "{rate} {fft_size}");

        for amplitude in [0.0, 0.5] {
            let mut analyzer = Analyzer::new(rate, 1, 1, config);
            let mut out = Out::default();
            let signal = sine_at(rate, 1500.0, amplitude, 0.0, fft_size);
            feed(&mut analyzer, &mut out, &signal);
            let row = &out.rows[0];
            assert_eq!(&row.mel_supported[..], &expected[..], "{rate} {fft_size}");
            for (&level, &supported) in row.spectra[0].mel_db.iter().zip(row.mel_supported.iter()) {
                // Supported bands always carry a level, silent ones the floor.
                assert_eq!(level.is_finite(), supported, "{rate} {fft_size}: {level}");
            }
        }
    }
}

// --- Oscilloscope ---

#[test]
fn scope_trigger_accuracy_and_holdoff() {
    let (f, phase) = (997.0, 0.301);
    let signal = sine_at(F, f, 0.5, phase, F as usize);
    let config = AnalysisConfig::default();
    let mut scope = Scope::new(F, &config, 1600);
    let mut triggers: Vec<f64> = Vec::new();
    for (i, &x) in signal.iter().enumerate() {
        scope.push(i as u64, [x, x]);
        if let Some(t) = scope.last_trigger()
            && triggers.last() != Some(&t)
        {
            triggers.push(t);
        }
    }
    assert!(triggers.len() > 90);
    let step = TAU * f / F as f64;
    for &tau in &triggers {
        let cycle = ((tau * step + phase) / TAU).round();
        near(tau, (cycle * TAU - phase) / step, 0.02);
    }
    assert!(triggers.windows(2).all(|w| w[1] - w[0] >= 480.0));
}

#[test]
fn scope_publishes_triggered_records_with_pretrigger() {
    let signal = sine_at(F, 997.0, 0.5, 0.301, 9600);
    let out = analyze(1, &signal);
    assert!(!out.scopes.is_empty());
    for frame in &out.scopes {
        assert_eq!(frame.samples.len(), 960);
        let at = frame.trigger.expect("a periodic signal stays triggered");
        assert!((240.0..241.0).contains(&at), "{at}");
        let start = frame.start.frame as usize;
        assert_eq!(frame.samples[17], [signal[start + 17]; 2]);
    }
}

fn chatter(n: usize) -> Vec<f32> {
    (0..n)
        .map(|i| if i % 2 == 0 { 0.005 } else { -0.005 })
        .collect()
}

#[test]
fn scope_ignores_chatter_and_auto_free_runs() {
    let mut scope = Scope::new(F, &AnalysisConfig::default(), 1600);
    for (i, x) in chatter(F as usize).into_iter().enumerate() {
        scope.push(i as u64, [x, x]);
    }
    assert_eq!(scope.last_trigger(), None);

    let mut analyzer = Analyzer::new(F, 1, 1, AnalysisConfig::default());
    let mut out = Out::default();
    // 100 ms plus one 30 Hz publication interval.
    feed(&mut analyzer, &mut out, &chatter(4800 + 1600));
    let frame = out.scopes.first().expect("Auto shows something in time");
    assert_eq!(frame.trigger, None);
    assert!(frame.start.frame + frame.samples.len() as u64 <= 4800 + 1600);
}

#[test]
fn scope_normal_mode_holds_the_last_trigger() {
    let mut analyzer = Analyzer::new(
        F,
        1,
        1,
        AnalysisConfig {
            trigger_mode: TriggerMode::Normal,
            ..Default::default()
        },
    );
    let mut out = Out::default();
    feed(&mut analyzer, &mut out, &chatter(9600));
    assert!(out.scopes.is_empty());
    feed(&mut analyzer, &mut out, &sine(100.0, 0.5, 9600));
    let published = out.scopes.len();
    assert!(published > 0);
    feed(&mut analyzer, &mut out, &chatter(48_000));
    assert!(out.scopes.len() <= published + 1);
}

#[test]
fn scope_falling_edge_and_level() {
    let mut analyzer = Analyzer::new(
        F,
        2,
        1,
        AnalysisConfig {
            trigger_channel: 1,
            trigger_edge: Edge::Falling,
            trigger_level: 0.2,
            ..Default::default()
        },
    );
    let mut out = Out::default();
    let right = sine(100.0, 0.5, 9600);
    feed(&mut analyzer, &mut out, &stereo(&vec![0.0; 9600], &right));
    let frame = out.scopes.last().unwrap();
    let at = frame.trigger.unwrap();
    let before = frame.samples[at as usize][1];
    let after = frame.samples[at as usize + 1][1];
    assert!(before > 0.2 && after <= 0.2, "{before} {after}");
}

#[test]
fn one_sample_pulse_survives_into_the_record() {
    // The engine publishes every sample; min/max decimation is the display's.
    let mut signal = vec![0.0f32; 9600];
    signal[4321] = 1.0;
    let out = analyze(1, &signal);
    let holding: Vec<_> = out
        .scopes
        .iter()
        .filter(|s| (s.start.frame..s.start.frame + 960).contains(&4321))
        .collect();
    assert!(!holding.is_empty());
    for frame in holding {
        assert_eq!(frame.samples[4321 - frame.start.frame as usize], [1.0; 2]);
    }
}

// --- Goniometer and correlation ---

fn ring(samples: &[f32]) -> Ring {
    let mut ring = Ring::new(samples.len());
    samples.iter().for_each(|&x| ring.push(x));
    ring
}

#[test]
fn goniometer_axes_and_energy() {
    let x: Vec<f32> = noise(7, 0.3, 2000)
        .iter()
        .map(|v| v.clamp(-1.0, 1.0))
        .collect();
    let zero = vec![0.0; x.len()];
    let points = |l: &[f32], r: &[f32]| goniometer(&ring(l), &ring(r), l.len());

    for [s, m] in points(&x, &x).iter() {
        assert!(s.abs() <= 1e-6, "dual mono is vertical: {s} {m}");
    }
    for [s, m] in points(&x, &scaled(&x, -1.0)).iter() {
        assert!(m.abs() <= 1e-6, "antiphase is horizontal: {s} {m}");
    }
    for [s, m] in points(&x, &zero).iter() {
        near(*s as f64, *m as f64, 1e-6);
    }
    let y = noise(8, 0.3, 2000);
    let both = points(&x, &y);
    assert_eq!(both.len(), 2000);
    for ([s, m], (l, r)) in both.iter().zip(x.iter().zip(&y)) {
        let (s, m, l, r) = (*s as f64, *m as f64, *l as f64, *r as f64);
        near(s * s + m * m, l * l + r * r, 1e-6);
        near(s, (l - r) * FRAC_1_SQRT_2, 1e-6);
    }
}

#[test]
fn goniometer_thins_to_2048_of_the_last_50_ms() {
    let tone = sine(440.0, 0.5, 9600);
    let out = analyze(2, &stereo(&tone, &tone));
    assert_eq!(out.stereo.last().unwrap().points.len(), 2048);
    assert!(analyze(1, &tone).stereo.is_empty(), "mono has no field");
}

#[test]
fn phase_correlation() {
    // 150 whole cycles in the 100 ms window, with different DC offsets.
    let shifted = |phase, dc: f32| -> Vec<f32> {
        sine_at(F, 1500.0, 0.5, phase, 4800)
            .iter()
            .map(|v| v + dc)
            .collect()
    };
    let l = shifted(0.0, 0.2);
    for (phase, expected) in [(0.0, 1.0), (std::f64::consts::PI, -1.0), (FRAC_PI_2, 0.0)] {
        let r = shifted(phase, -0.1);
        near(
            value(correlation(&ring(&l), &ring(&r), 4800)),
            expected,
            1e-4,
        );
        let out = analyze(2, &stereo(&l, &r));
        near(
            value(out.stereo.last().unwrap().correlation),
            expected,
            1e-4,
        );
    }
    let flat = vec![0.3; 4800];
    assert_eq!(
        correlation(&ring(&l), &ring(&flat), 4800),
        Reading::Unavailable
    );
    assert_eq!(correlation(&ring(&l), &ring(&l), 4801), Reading::Pending);
}

// --- Width by band ---

#[test]
fn width_by_band() {
    let tone = sine(1500.0, 0.5, 9600);
    let zero = vec![0.0; 9600];
    for (right, expected) in [
        (tone.clone(), 0.0),
        (scaled(&tone, -1.0), 1.0),
        (zero.clone(), 0.5),
    ] {
        let out = analyze(2, &stereo(&tone, &right));
        let width = out.stereo.last().unwrap().width;
        // 1500 Hz is in [1000, 4000).
        near(value(width[3]), expected, 0.001);
        for (band, reading) in width.iter().enumerate() {
            if band != 3 {
                assert_eq!(*reading, Reading::Unavailable, "band {band}");
            }
        }
    }
    let silent = analyze(2, &stereo(&zero, &zero));
    assert_eq!(
        silent.stereo.last().unwrap().width,
        [Reading::Unavailable; 6]
    );
    assert_eq!(silent.stereo[0].width, [Reading::Pending; 6]);
}

// --- Sample and true peak ---

#[test]
fn sample_peak() {
    let impulse = |v: f32| {
        let mut x = vec![0.0f32; 4800];
        x[1234] = v;
        x
    };
    for (v, expected) in [(0.5, -6.0206), (-0.5, -6.0206), (1.1, 0.8279)] {
        let channel = measure(F, 1, Span::Live, &impulse(v)).channels()[0];
        near(channel.max_peak_dbfs as f64, expected, 0.01);
        near(channel.peak_dbfs as f64, expected, 0.01);
    }
    let silent = measure(F, 1, Span::Live, &[0.0; 4800]).channels()[0];
    assert_eq!(silent.peak_dbfs, f32::NEG_INFINITY);
    assert_eq!(silent.max_peak_dbfs, f32::NEG_INFINITY);

    // The trailing reading forgets after 100 ms, the maximum does not.
    let mut meter = measure(F, 1, Span::Live, &impulse(0.5));
    meter.push(&[0.0; 4800], None);
    let channel = meter.channels()[0];
    assert_eq!(channel.peak_dbfs, f32::NEG_INFINITY);
    near(channel.max_peak_dbfs as f64, -6.0206, 0.01);
}

fn true_peak(rate: u32, samples: &[f32]) -> (f64, Reading<f32>) {
    let mut meter = measure(rate, 1, Span::File, samples);
    meter.finish(true);
    let channel = meter.channels()[0];
    (channel.max_peak_dbfs as f64, channel.true_peak_dbtp)
}

#[test]
fn true_peak_between_samples() {
    let (sample, peak) = true_peak(F, &sine_at(F, 12_000.0, 1.0, FRAC_PI_4, F as usize));
    near(sample, -3.0103, 0.01);
    near(value(peak), 0.0, 0.30);
}

#[test]
fn true_peak_rate_and_phase_sweep() {
    // A quarter-rate tone is the worst case for sample peaks; from 88.2 kHz the
    // 12 kHz of the 48 kHz case is used. Fades keep the abrupt onset out of the
    // steady-state reading.
    let sweep = |rate: u32, tone: f64| {
        let mut errors = Vec::new();
        for step in 0..=4 {
            let mut x = sine_at(
                rate,
                tone,
                0.5,
                FRAC_PI_4 * step as f64 / 4.0,
                rate as usize / 5,
            );
            let n = x.len();
            for i in 0..480 {
                x[i] *= i as f32 / 480.0;
                x[n - 1 - i] *= i as f32 / 480.0;
            }
            let (_, peak) = true_peak(rate, &x);
            let db = match peak {
                Reading::Valid(v) if rate == 48_000 => v,
                Reading::Provisional(v) if rate != 48_000 => v,
                other => panic!("{rate}: {other:?}"),
            };
            errors.push(db as f64 - db_amplitude(0.5));
        }
        errors
    };
    for (rate, tone) in [
        (44_100, 11_025.0),
        (48_000, 12_000.0),
        (88_200, 12_000.0),
        (96_000, 12_000.0),
    ] {
        // EBU Tech 3341 true-peak tolerance: +0.2 / −0.4 dB.
        for error in sweep(rate, tone) {
            assert!(
                (-0.4..=0.2).contains(&error),
                "{tone} Hz at {rate} Hz: {error}"
            );
        }
    }
    // Known limit of the 2× interpolator, not covered by signal.md: a 24 kHz
    // tone at 96 kHz can under-read by 20·log10(cos(π/8)) = 0.69 dB.
    let worst = sweep(96_000, 24_000.0)
        .into_iter()
        .fold(f64::INFINITY, f64::min);
    assert!((-0.70..-0.66).contains(&worst), "{worst}");
}

#[test]
fn true_peak_is_valid_only_at_48_khz() {
    let tone = sine(1000.0, 0.5, 4800);
    for rate in [8_000, 44_100, 48_001, 88_200, 96_000, 176_400] {
        let (_, peak) = true_peak(rate, &tone);
        assert!(matches!(peak, Reading::Provisional(_)), "{rate}: {peak:?}");
    }
    assert!(matches!(true_peak(48_000, &tone).1, Reading::Valid(_)));
}

#[test]
fn true_peak_at_end_of_file_and_high_rates() {
    // The overshoot between the last two samples appears only while flushing.
    let mut x = vec![0.0f32; 4800];
    x[4798] = 0.5;
    x[4799] = 0.5;
    let (sample, peak) = true_peak(F, &x);
    assert!(value(peak) > sample + 1.0, "{sample} {peak:?}");

    let (_, peak) = true_peak(192_000, &x);
    assert_eq!(peak, Reading::Unavailable);
}

#[test]
fn peaks_are_independent_of_block_partition() {
    let x = noise(3, 0.3, 48_000);
    let measured = |block: usize| {
        let mut meter = Meter::new(F, 1, Span::File);
        x.chunks(block).for_each(|c| meter.push(c, None));
        meter.finish(true);
        meter.channels()
    };
    let whole = measured(x.len());
    for block in [1, 7, 256, 4096] {
        assert_eq!(measured(block), whole, "block {block}");
    }
}

// --- Loudness ---

fn loudness(channels: usize, samples: &[f32], block: usize) -> (f64, f64, f64) {
    let mut meter = Meter::new(F, channels, Span::File);
    samples
        .chunks(block * channels)
        .for_each(|c| meter.push(c, None));
    meter.finish(true);
    let l = meter.loudness();
    (value(l.momentary), value(l.short_term), value(l.integrated))
}

#[test]
fn lufs_reference_tone_and_gate() {
    let ten = 10 * F as usize;
    let tone = sine(997.0, 0.1, ten);
    let (m, s, i) = loudness(1, &tone, 4096);
    for v in [m, s, i] {
        near(v, -23.01, 0.1);
    }

    // 40 dB quieter material is gated out of the integrated value.
    let mut gated_tail = tone.clone();
    gated_tail.extend(sine(997.0, 0.001, ten));
    near(loudness(1, &gated_tail, 4096).2, i, 0.15);

    let duplicated = loudness(2, &stereo(&tone, &tone), 4096);
    near(duplicated.2 - i, 3.0103, 0.05);

    for block in [1, 193, 4800, ten] {
        let split = loudness(1, &tone, block);
        near(split.0, m, 0.01);
        near(split.1, s, 0.01);
        near(split.2, i, 0.01);
    }
}

#[test]
fn lufs_silence_pending_and_rates() {
    let mut meter = Meter::new(F, 1, Span::Live);
    meter.push(&[0.0; 19_199], None);
    assert_eq!(meter.loudness(), Loudness::default(), "no window yet");
    meter.push(&vec![0.0; 4 * F as usize], None);
    let silent = meter.loudness();
    for v in [silent.momentary, silent.short_term, silent.integrated] {
        assert_eq!(v, Reading::Valid(f32::NEG_INFINITY));
    }

    let mut low = Meter::new(44_100, 1, Span::Live);
    low.push(&sine_at(44_100, 997.0, 0.1, 0.0, 44_100 * 4), None);
    match low.loudness().short_term {
        Reading::Provisional(v) => near(v as f64, -23.01, 0.1),
        other => panic!("{other:?}"),
    }
    for (rate, channels) in [(96_000, 1), (48_000, 6)] {
        let meter = Meter::new(rate, channels, Span::File);
        assert_eq!(meter.loudness().integrated, Reading::Unavailable);
    }
}

#[test]
fn own_gate_matches_ebur128() {
    // Level steps exercise both the absolute and the relative gate.
    let mut x = Vec::new();
    for amplitude in [0.2, 0.02, 0.5, 0.000_01, 0.1, 0.004] {
        x.extend(sine(400.0, amplitude, 3 * F as usize + 1234));
    }
    let mut reference = EbuR128::new(1, F, Mode::I).unwrap();
    reference.add_frames_f32(&x).unwrap();
    near(
        loudness(1, &x, 1000).2,
        reference.loudness_global().unwrap(),
        0.01,
    );
    assert_eq!(gated(&[]), f64::NEG_INFINITY);
}

// --- Clipping ---

#[test]
fn float_clipping_counts() {
    let x = [0.0, 1.0, 1.0, 0.0, -1.0, -1.0, -1.0, 0.0, 0.99, 1.02, 0.0];
    for block in [1, 2, 3, x.len()] {
        let mut meter = Meter::new(F, 1, Span::File);
        x.chunks(block).for_each(|c| meter.push(c, None));
        let channel = &meter.per_channel[0];
        assert_eq!(channel.rail_hits, 6);
        assert_eq!(channel.rail_runs, 2);
        assert_eq!(channel.longest_rail_run, 3);
        assert_eq!(channel.overs, 1);
    }
}

// --- DC offset ---

#[test]
fn dc_offset() {
    let tone = sine(1000.0, 0.25, F as usize);
    let shifted: Vec<f32> = tone.iter().map(|v| v + 0.01).collect();
    for span in [Span::Live, Span::File] {
        let dc = value(measure(F, 1, span, &shifted).channels()[0].dc_offset);
        near(dc, 0.01, 1e-5);
        near(db_amplitude(dc), -40.0, 0.01);
        near(
            value(measure(F, 1, span, &tone).channels()[0].dc_offset),
            0.0,
            1e-5,
        );
    }
    let short = measure(F, 1, Span::Live, &tone[..47_999]).channels()[0];
    assert_eq!(short.dc_offset, Reading::Pending);
}

// --- Quiet-block RMS ---

#[test]
fn quiet_block_rms() {
    let x = noise(42, 0.001, 5 * F as usize);
    let shifted: Vec<f32> = x.iter().map(|v| v + 0.01).collect();
    for span in [Span::Live, Span::File] {
        let quiet = |s: &[f32]| value(measure(F, 1, span, s).channels()[0].quiet_rms_dbfs);
        near(quiet(&x), -60.0, 0.5);
        near(quiet(&shifted), quiet(&x), 0.1);

        for silent in [0.0, 0.25] {
            let channel = measure(F, 1, span, &vec![silent; 5 * F as usize]).channels()[0];
            assert_eq!(channel.quiet_rms_dbfs, Reading::Unavailable);
        }
        // Fewer than 20 blocks are not enough.
        let channel = measure(F, 1, span, &x[..19 * 2400]).channels()[0];
        assert_eq!(channel.quiet_rms_dbfs, Reading::Pending);
    }
}

#[test]
fn ultraquiet_blocks_are_not_silence() {
    // About −194 dBFS: far below the histogram, yet every block varies.
    let x = noise(11, 2e-10, 5 * F as usize);
    let quiet = |span| value(measure(F, 1, span, &x).channels()[0].quiet_rms_dbfs);
    // A file's histogram saturates in its lowest bin, −160 to −159.9 dB.
    near(quiet(Span::File), -159.95, 0.001);
    near(quiet(Span::Live), -194.0, 0.5);
}

#[test]
fn live_quiet_blocks_cover_30_seconds() {
    let mut meter = measure(F, 1, Span::Live, &noise(1, 0.001, 5 * F as usize));
    meter.push(&noise(2, 0.1, 31 * F as usize), None);
    near(value(meter.channels()[0].quiet_rms_dbfs), -20.0, 0.5);
}

// --- Effective bandwidth ---

fn bandwidth(samples: &[f32]) -> Reading<klangbild_core::Bandwidth> {
    let mut meter = BandwidthMeter::new(F, 1);
    meter.push(samples);
    meter.finish()
}

/// Removes everything from `cutoff` upwards in one whole-signal transform.
fn brickwall(x: &[f32], cutoff: f64) -> Vec<f32> {
    let n = x.len();
    let mut planner = realfft::RealFftPlanner::<f32>::new();
    let forward = planner.plan_fft_forward(n);
    let inverse = planner.plan_fft_inverse(n);
    let mut input = x.to_vec();
    let mut spectrum = forward.make_output_vec();
    forward.process(&mut input, &mut spectrum).unwrap();
    let first = (cutoff * n as f64 / F as f64).ceil() as usize;
    spectrum[first..].fill(Default::default());
    let mut out = inverse.make_output_vec();
    inverse.process(&mut spectrum, &mut out).unwrap();
    scaled(&out, 1.0 / n as f32)
}

#[test]
fn effective_bandwidth() {
    let white = noise(42, 0.1, 5 * F as usize);
    let Reading::Valid(full) = bandwidth(&white) else {
        panic!("white noise has a bandwidth");
    };
    near(full.energy_99_hz as f64, 23_760.0, 250.0);
    assert_eq!(full.possible_edge_hz, None);
    assert_eq!(full.edge_drop_db, None);

    let Reading::Valid(low) = bandwidth(&brickwall(&white, 16_000.0)) else {
        panic!("band-limited noise has a bandwidth");
    };
    near(low.energy_99_hz as f64, 15_840.0, 250.0);
    near(low.possible_edge_hz.unwrap() as f64, 16_000.0, 250.0);
    assert!(low.edge_drop_db.unwrap() >= 25.0);

    match bandwidth(&sine(1000.0, 0.5, 5 * F as usize)) {
        Reading::Valid(tone) => assert_eq!(tone.possible_edge_hz, None),
        other => panic!("{other:?}"),
    }
    for flat in [0.0, 0.05] {
        assert_eq!(bandwidth(&vec![flat; 5 * F as usize]), Reading::Unavailable);
    }
    // Less than 2 s of active hops.
    assert_eq!(bandwidth(&white[..90_000]), Reading::Unavailable);
}

#[test]
fn bandwidth_without_a_full_band_has_no_edge() {
    let mut meter = BandwidthMeter::new(400, 1);
    meter.push(&sine_at(400, 20.0, 0.5, 0.0, 4096 * 2));
    match meter.finish() {
        Reading::Valid(b) => assert_eq!(b.possible_edge_hz, None),
        other => panic!("{other:?}"),
    }
}

// --- Partition and gaps ---

#[test]
fn analyzer_output_is_independent_of_block_partition() {
    let l = noise(5, 0.2, 3 * F as usize);
    let r = sine(331.0, 0.4, l.len());
    let signal = stereo(&l, &r);
    let run = |block: usize| {
        let mut analyzer = Analyzer::new(F, 2, 1, AnalysisConfig::default());
        let mut events = Vec::new();
        for chunk in signal.chunks(block * 2) {
            analyzer.ingest(chunk, &mut |e| events.push(format!("{e:?}")));
        }
        events
    };
    let whole = run(l.len());
    for block in [1, 100, 256, 1600, 4096] {
        let split = run(block);
        assert_eq!(split.len(), whole.len(), "block {block}");
        for (a, b) in split.iter().zip(&whole) {
            assert_eq!(a, b, "block {block}");
        }
    }
}

#[test]
fn nothing_is_analysed_across_a_gap() {
    let mut analyzer = Analyzer::new(F, 2, 1, AnalysisConfig::default());
    let mut out = Out::default();
    let loud = sine(1500.0, 0.5, 4 * F as usize);
    feed(&mut analyzer, &mut out, &stereo(&loud, &loud));
    let before = out.rows.len();
    let last = out.meters.last().unwrap();
    assert!(matches!(last.loudness.momentary, Reading::Valid(_)));

    analyzer.gap(1000);
    let resume = 4 * F as u64 + 1000;
    assert_eq!(analyzer.frame(), resume);
    let mut after = Out::default();
    let quiet = vec![0.25f32; F as usize];
    feed(&mut analyzer, &mut after, &stereo(&quiet, &quiet));

    assert!(out.rows[..before].iter().all(|r| !r.gap_before));
    assert!(after.rows[0].gap_before);
    assert!(after.rows[1..].iter().all(|r| !r.gap_before));
    // The first window after the gap starts at the resume position and holds
    // only new data: DC, nothing at 1500 Hz.
    assert_eq!(after.rows[0].centre.frame, resume + 1024);
    assert!(after.rows[0].spectra[0].stft_db[64] < -100.0);
    for scope in &after.scopes {
        assert!(scope.start.frame >= resume);
        assert!(scope.samples.iter().all(|s| *s == [0.25; 2]));
    }
    let first = &after.meters[0];
    assert_eq!(first.loudness.momentary, Reading::Pending);
    assert_eq!(first.channels[0].dc_offset, Reading::Pending);
    assert!(matches!(first.loudness.integrated, Reading::Partial(_)));
    assert!(matches!(
        first.channels[0].true_peak_dbtp,
        Reading::Partial(_)
    ));
    // Cumulative maxima survive.
    near(first.channels[0].max_peak_dbfs as f64, -6.0206, 0.01);

    analyzer.reset_meters();
    let mut reset = Out::default();
    feed(&mut analyzer, &mut reset, &stereo(&quiet, &quiet));
    let last = reset.meters.last().unwrap();
    assert!(matches!(last.loudness.integrated, Reading::Valid(_)));
    near(last.channels[0].max_peak_dbfs as f64, -12.04, 0.01);
}

#[test]
fn meter_reset_preserves_the_next_stereo_publication() {
    let (mut reset, mut control) = (
        Analyzer::new(F, 2, 1, AnalysisConfig::default()),
        Analyzer::new(F, 2, 1, AnalysisConfig::default()),
    );
    let tick = F as usize / 30;
    let tone = sine(1500.0, 0.9, tick * 3);
    let tone = stereo(&tone, &scaled(&tone, -1.0));
    reset.ingest(&tone, &mut |_| ());
    control.ingest(&tone, &mut |_| ());
    reset.reset_meters();
    let quiet = vec![0.0; tick * 2];
    let receive = |analyzer: &mut Analyzer| {
        let mut out = Out::default();
        feed(analyzer, &mut out, &quiet);
        out
    };
    let expected = receive(&mut control);
    let actual = receive(&mut reset);
    let (actual_stereo, expected_stereo) = (&actual.stereo[0], &expected.stereo[0]);
    assert_eq!(actual_stereo.end, expected_stereo.end);
    assert_eq!(expected_stereo.correlation, Reading::Valid(-1.0));
    assert_eq!(actual_stereo.correlation, expected_stereo.correlation);
    assert_eq!(actual_stereo.points, expected_stereo.points);
    assert_eq!(actual_stereo.width, expected_stereo.width);
    assert_eq!(
        actual.meters[0].channels[0].max_peak_dbfs,
        f32::NEG_INFINITY
    );
    assert_eq!(actual.meters[0].channels[0].peak_dbfs, f32::NEG_INFINITY);

    reset.gap(1);
    let after = receive(&mut reset);
    assert_eq!(after.stereo[0].correlation, Reading::Pending);
    assert!(
        after.stereo[0]
            .points
            .iter()
            .all(|&point| point == [0.0; 2])
    );
}

#[test]
fn non_finite_frames_are_gaps() {
    let mut x = sine(1500.0, 0.5, 9600);
    x[5000] = f32::NAN;
    let out = analyze(1, &x);
    let channel = out.meters.last().unwrap().channels[0];
    near(channel.max_peak_dbfs as f64, -6.0206, 0.01);
    assert_eq!(channel.overs, 0);
    assert!(out.rows.iter().any(|r| r.gap_before));
    assert!(
        out.rows
            .iter()
            .all(|r| r.spectra[0].stft_db.iter().all(|v| v.is_finite()))
    );
    // The dropped frame still counts in the stream position.
    assert_eq!(out.meters.last().unwrap().end.frame, 5 * 1600 + 1);
}

#[test]
fn a_partial_reading_does_not_hide_an_unvalidated_rate() {
    for (rate, unvalidated) in [(44_100, true), (48_000, false), (96_000, true)] {
        let mut analyzer = Analyzer::new(rate, 1, 1, AnalysisConfig::default());
        let mut out = Out::default();
        feed(
            &mut analyzer,
            &mut out,
            &sine(1500.0, 0.5, 4 * rate as usize),
        );
        analyzer.gap(1);
        feed(&mut analyzer, &mut out, &sine(1500.0, 0.5, rate as usize));
        let meters = out.meters.last().unwrap();
        let peak = meters.channels[0].true_peak_dbtp;
        assert!(matches!(peak, Reading::Partial(_)), "{rate}: {peak:?}");
        // Loudness is not offered above 48 kHz.
        let integrated = meters.loudness.integrated;
        assert!(
            matches!(integrated, Reading::Partial(_)) || rate > 48_000,
            "{rate}: {integrated:?}"
        );
        assert_eq!(meters.unvalidated, unvalidated, "{rate}");
    }
}

#[test]
fn a_non_finite_tail_shows_without_a_later_tick() {
    let mut analyzer = Analyzer::new(F, 1, 1, AnalysisConfig::default());
    let mut out = Out::default();
    feed(&mut analyzer, &mut out, &sine(1500.0, 0.5, 4 * F as usize));
    let peak = |out: &Out| out.meters.last().unwrap().channels[0].true_peak_dbtp;
    assert!(matches!(peak(&out), Reading::Valid(_)));

    // Less than a tick, and nothing follows.
    let published = out.meters.len();
    feed(&mut analyzer, &mut out, &[f32::NAN; 256]);
    let meters = out.meters.last().unwrap();
    assert!(matches!(peak(&out), Reading::Partial(_)), "{meters:?}");
    assert!(matches!(meters.loudness.integrated, Reading::Partial(_)));
    assert_eq!(meters.end.frame, 4 * F as u64 + 256);
    assert_eq!(out.meters.len(), published + 1, "one update per call");
}

#[test]
fn configure_changes_views_without_resetting_meters() {
    let mut analyzer = Analyzer::new(F, 1, 1, AnalysisConfig::default());
    let mut out = Out::default();
    feed(&mut analyzer, &mut out, &[1.5; 4800]);
    analyzer.configure(AnalysisConfig {
        fft_size: 1000,
        hop: 0,
        scope_ms: 5.0,
        ..Default::default()
    });
    let mut after = Out::default();
    feed(&mut analyzer, &mut after, &[0.0; 9600]);
    assert_eq!(
        after.rows[0].spectra[0].stft_db.len(),
        513,
        "rounded to 1024"
    );
    assert_eq!(after.scopes.last().unwrap().samples.len(), 240);
    assert_eq!(after.meters.last().unwrap().channels[0].overs, 4800);
}
