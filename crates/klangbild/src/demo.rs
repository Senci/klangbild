//! Synthetic engine for `--demo`: generated signals, measured for real.
//!
//! The analysis follows `docs/research/signal.md` closely enough to exercise every view. It is not
//! the reference implementation.

use std::{
    f32::consts::{FRAC_1_SQRT_2, SQRT_2, TAU},
    sync::{
        Arc,
        mpsc::{Receiver, RecvTimeoutError, Sender, channel},
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use ebur128::{EbuR128, Mode};
use klangbild_core::{
    AnalysisConfig, AttackEvent, AttackKind, BASS_FFT_SIZE, BASS_HOP, BandPowers, BandRow, BandSum,
    ChannelMeter, Channels, Command, Demand, Edge, Engine, Event, FLOOR_DB, Format, Loudness,
    MEL_BANDS, Meters, PROFILE_FFT_SIZE, PROFILE_HOP, PROFILE_SECONDS, ProfileEnd, ProfileId,
    ProfileSource, ProfileState, Projection, Reading, ScopeFrame, Series, SourceId, SourceInfo,
    SourceKind, Spectrum, SpectrumRow, Stamp, Status, StereoFrame, TriggerMode, WAVE_BLOCK,
    WIDTH_BAND_EDGES, Waker, WaveBlock, WaveLevel, band_bins, bass_bins,
};
use klangbild_engine::{EventQueue, attack::Detector};
use realfft::{RealFftPlanner, RealToComplex, num_complex::Complex};

use crate::axis::{mel_range, mel_to_hz};

const RATE: usize = 48_000;
pub const BLOCK: usize = 256;
/// Length of the programme, and the silence at its end that is dropped as a gap.
const PROGRAMME: f32 = 48.0;
const GAP: f32 = 0.35;
/// How long the disconnecting source lasts.
const LIFETIME: f32 = 8.0;

const SOURCES: [(&str, SourceKind, &str); 4] = [
    ("demo:signal", SourceKind::Output, "Demo signal"),
    (
        "demo:microphone",
        SourceKind::Input,
        "Demo microphone (mono)",
    ),
    (
        "demo:player",
        SourceKind::Application,
        "Demo player (disconnects)",
    ),
    (
        "demo:silence",
        SourceKind::Output,
        "Demo output (slow, silent)",
    ),
];

pub struct Demo {
    /// Missing only at the end.
    commands: Option<Sender<Command>>,
    events: Arc<EventQueue>,
    worker: Option<JoinHandle<()>>,
}

impl Demo {
    pub fn start(waker: Waker) -> Self {
        let (commands, receiver) = channel();
        let events = Arc::new(EventQueue::new(waker));
        let output = Arc::clone(&events);
        let worker = std::thread::Builder::new()
            .name("demo-engine".to_owned())
            .spawn(move || run(&receiver, &output))
            .expect("threads can be created");
        Self {
            commands: Some(commands),
            events,
            worker: Some(worker),
        }
    }
}

impl Drop for Demo {
    fn drop(&mut self) {
        // Closing the command channel wakes the worker if it is waiting.
        self.commands = None;
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl Engine for Demo {
    fn send(&mut self, command: Command) {
        if let Some(commands) = &self.commands {
            // The worker lives as long as this sender.
            let _ = commands.send(command);
        }
    }

    fn poll(&mut self) -> Option<Event> {
        self.events.pop()
    }
}

enum Job {
    Idle,
    /// A source that takes until then to answer.
    Connect {
        source: usize,
        until: Instant,
    },
    Play {
        source: usize,
        analyzer: Box<Analyzer>,
        start: Instant,
        frame: usize,
        skipped: u64,
    },
}

fn run(commands: &Receiver<Command>, events: &EventQueue) {
    let sources = SOURCES.map(|(id, kind, label)| SourceInfo {
        id: SourceId(id.to_owned()),
        kind,
        label: label.to_owned(),
        is_default: id == SOURCES[0].0,
    });
    let send = |event| events.push(event);
    send(Event::Sources(sources.to_vec()));

    let mut config = AnalysisConfig::default();
    let mut wanted = Demand::default();
    let connect = |source: usize| {
        let delay = if source == 3 {
            send(Event::Status(Status::Connecting));
            Duration::from_millis(1500)
        } else {
            Duration::ZERO
        };
        Job::Connect {
            source,
            until: Instant::now() + delay,
        }
    };
    let play = |source: usize, config: AnalysisConfig, wanted: &Demand| {
        let epoch = events.next_epoch();
        let channels = if source == 1 {
            Channels::Mono
        } else {
            Channels::Stereo
        };
        send(Event::Status(Status::Running {
            label: SOURCES[source].2.to_owned(),
            source: SourceId(SOURCES[source].0.to_owned()),
            epoch,
            format: Format {
                sample_rate: RATE as u32,
                channels,
            },
        }));
        let mut analyzer = Analyzer::new(epoch, config, source == 1);
        analyzer.observe(wanted);
        Job::Play {
            source,
            analyzer: Box::new(analyzer),
            start: Instant::now(),
            frame: 0,
            skipped: 0,
        }
    };
    let mut job = Job::Idle;

    loop {
        let command = match &job {
            // Nothing to do: sleep until a command arrives.
            Job::Idle => match commands.recv() {
                Ok(command) => Some(command),
                Err(_) => return,
            },
            Job::Connect { source, until } => {
                let left = until.saturating_duration_since(Instant::now());
                match commands.recv_timeout(left) {
                    Ok(command) => Some(command),
                    Err(RecvTimeoutError::Timeout) => {
                        job = play(*source, config, &wanted);
                        None
                    }
                    Err(RecvTimeoutError::Disconnected) => return,
                }
            }
            Job::Play { .. } => match commands.try_recv() {
                Ok(command) => Some(command),
                Err(std::sync::mpsc::TryRecvError::Empty) => None,
                Err(_) => return,
            },
        };
        if let Some(Command::FollowDefaultOutput | Command::Select(_) | Command::Stop) = command
            && let Job::Play { analyzer, .. } = &mut job
        {
            analyzer.end_capture(ProfileEnd::Interrupted).map(send);
        }
        match command {
            Some(Command::FollowDefaultOutput) => {
                job = connect(0);
            }
            Some(Command::Select(id)) => match SOURCES.iter().position(|source| source.0 == id.0) {
                Some(source) => {
                    job = connect(source);
                }
                None => {
                    send(Event::Status(Status::Error(
                        "This source is gone.".to_owned(),
                    )));
                    job = Job::Idle;
                }
            },
            Some(Command::Stop) => {
                send(Event::Status(Status::Idle));
                job = Job::Idle;
            }
            Some(Command::ResetMeters) => {
                if let Job::Play { analyzer, .. } = &mut job {
                    analyzer.reset_meters();
                }
            }
            Some(Command::Configure(new)) => {
                config = new;
                if let Job::Play { analyzer, .. } = &mut job {
                    analyzer.configure(new);
                }
            }
            Some(Command::Observe(new)) => {
                if let Job::Play { analyzer, .. } = &mut job {
                    analyzer.observe(&new);
                }
                wanted = new;
            }
            Some(Command::AuditFile { id, path }) => {
                // Generated numbers must never stand next to the name of a real file.
                let reason = "the demo does not read files".to_owned();
                send(Event::Status(Status::AuditFailed { id, path, reason }));
            }
            Some(Command::CaptureProfile {
                id,
                from,
                projection,
            }) => {
                let why = match (&mut job, from) {
                    (_, ProfileSource::File(_)) => "the demo does not read files",
                    (Job::Play { analyzer, .. }, _) => {
                        analyzer.capture(id, projection);
                        continue;
                    }
                    _ => "no source is running",
                };
                let state = ProfileState::Failed(why.to_owned());
                send(Event::Profile { id, state });
            }
            Some(Command::EndProfile { id, keep }) => {
                if let Job::Play { analyzer, .. } = &mut job
                    && analyzer
                        .bands
                        .capture
                        .as_ref()
                        .is_some_and(|it| it.id == id)
                {
                    let end = analyzer.end_capture(ProfileEnd::Stopped);
                    end.filter(|_| keep).map(send);
                }
            }
            None => {}
        }

        let Job::Play {
            source,
            analyzer,
            start,
            frame,
            skipped,
        } = &mut job
        else {
            continue;
        };
        let due = (start.elapsed().as_secs_f32() * RATE as f32) as usize;
        if *frame + BLOCK > due {
            std::thread::sleep(Duration::from_millis(3));
            continue;
        }
        let seconds = *frame as f32 / RATE as f32;
        if *source == 2 && seconds > LIFETIME {
            analyzer.end_capture(ProfileEnd::Interrupted).map(send);
            send(Event::Status(Status::Lost {
                label: SOURCES[2].2.to_owned(),
            }));
            job = Job::Idle;
            continue;
        }
        if *source == 0 && seconds % PROGRAMME > PROGRAMME - GAP {
            analyzer.gap(BLOCK).into_iter().for_each(send);
            *skipped += BLOCK as u64;
        } else {
            let samples: Vec<[f32; 2]> = (*frame..*frame + BLOCK)
                .map(|frame| sample(*source, frame))
                .collect();
            for event in analyzer.process(&samples, *skipped) {
                send(event);
            }
        }
        *frame += BLOCK;
    }
}

/// One frame of a demo source.
fn sample(source: usize, frame: usize) -> [f32; 2] {
    let t = frame as f32 / RATE as f32;
    match source {
        1 => {
            // A voice-like buzz with moving formants and room noise.
            let gate = (t * 0.45).sin().max(0.0).sqrt() * (0.6 + 0.4 * (t * 9.0).sin());
            let pitch = 118.0 + 9.0 * (t * 1.7).sin();
            let formant = 700.0 + 420.0 * (t * 2.3).sin();
            let voice: f32 = (1..28)
                .map(|harmonic| {
                    let hz = pitch * harmonic as f32;
                    let near = |centre: f32| (-((hz - centre) / 260.0).powi(2)).exp();
                    let gain = near(formant) + 0.5 * near(formant * 2.6) + 0.05;
                    // Phase from the integrated pitch keeps the glide continuous.
                    let cycles = harmonic as f32 * (118.0 * t - 9.0 / 1.7 * (t * 1.7).cos() / TAU);
                    gain * (TAU * cycles.fract()).sin()
                })
                .sum();
            [0.11 * gate * voice + 0.0015 * noise(frame, 7) + 0.002; 2]
        }
        2 => music(t, frame),
        3 => [0.0; 2],
        _ => tour(t % PROGRAMME, frame),
    }
}

/// Music, a sweep, moving stereo noise, clipping, silence.
fn tour(t: f32, frame: usize) -> [f32; 2] {
    match t {
        ..24.0 => music(t, frame),
        ..32.0 => {
            // Logarithmic sweep from 30 Hz to 18 kHz while the phase between channels turns.
            let (t, length) = (t - 24.0, 8.0);
            let rate = (18_000.0f64 / 30.0).ln() / length;
            let phase = std::f64::consts::TAU * 30.0 / rate * ((rate * f64::from(t)).exp() - 1.0);
            let phase = (phase % std::f64::consts::TAU) as f32;
            let edge = (t * 20.0).min((length as f32 - t) * 20.0).clamp(0.0, 1.0);
            let turn = TAU * 0.25 * t;
            [0.4 * edge * phase.sin(), 0.4 * edge * (phase + turn).sin()]
        }
        ..39.0 => {
            // Noise that widens from mono to fully out of phase.
            let angle = (t - 32.0) / 7.0 * TAU / 4.0;
            let (mid, side) = (
                noise(frame, 1),
                noise(frame, 2) * 0.6 + noise(frame, 1) * 0.4,
            );
            let (mid, side) = (0.11 * mid * angle.cos(), 0.11 * side * angle.sin());
            [mid + side, mid - side]
        }
        ..43.0 => {
            // Driven past full scale, once hard at the rail and once over it.
            let drive = if t < 41.0 { 1.0 } else { 1.06 };
            let wave = 1.5 * (TAU * 220.0 * t).sin() * (0.7 + 0.3 * (TAU * t).sin());
            let left = wave.clamp(-drive, drive);
            [left, 0.8 * left + 0.01]
        }
        _ => [0.0; 2],
    }
}

fn music(t: f32, frame: usize) -> [f32; 2] {
    const CHORDS: [[f32; 3]; 4] = [
        [220.0, 261.63, 329.63],
        [174.61, 220.0, 261.63],
        [130.81, 196.0, 329.63],
        [196.0, 246.94, 293.66],
    ];
    let chord = CHORDS[(t / 3.0) as usize % 4];
    let into_chord = t % 3.0;
    let swell = (into_chord * 4.0).min((3.0 - into_chord) * 4.0).min(1.0);
    let mut out = [0.0f32; 2];
    let mut add = |value: f32, pan: f32| {
        out[0] += value * (1.0 - pan).sqrt();
        out[1] += value * (1.0 + pan).sqrt();
    };

    // Each note sounds on both sides with a slowly turning phase, which makes the chords wide.
    let brightness = 3.5 + 2.5 * (t * 0.5).sin();
    for (voice, root) in chord.iter().enumerate() {
        let pan = (voice as f32 - 1.0) * 0.6;
        for harmonic in 1..=9 {
            let harmonic = harmonic as f32;
            let gain = swell * 0.105 / harmonic * (-harmonic / brightness).exp();
            let phase = TAU * root * harmonic * t;
            let turn = 1.2 * harmonic.sqrt() * (0.6 * t + voice as f32 * 2.1).sin();
            add(gain * phase.sin(), pan - 0.4);
            add(gain * (phase + turn).sin(), pan + 0.4);
        }
    }

    let beat = t % 0.5;
    let kick = (TAU * (48.0 * beat + 6.0 * (1.0 - (-beat * 28.0).exp()))).sin();
    add(0.28 * (-beat * 9.0).exp() * kick, 0.0);
    let bass = chord[0] / 4.0;
    add(0.1 * (-beat * 3.0).exp() * (TAU * bass * t).sin(), 0.0);

    let step = (t / 0.125) as usize;
    let into_step = t % 0.125;
    let note = chord[step * 2 % 3] * [2.0, 4.0, 3.0, 8.0][step % 4];
    let pan = (step as f32 * 2.4).sin() * 0.8;
    for (partial, gain) in [(1.0, 0.085), (2.0, 0.035), (3.01, 0.018), (5.02, 0.008)] {
        let decay = (-into_step * 16.0 * partial).exp() * (into_step * 900.0).min(1.0);
        add(gain * decay * (TAU * note * partial * t).sin(), pan);
    }

    let off_beat = (t + 0.25) % 0.5;
    let hiss = noise(frame, 3) - noise(frame.wrapping_sub(1), 3);
    add(0.028 * (-off_beat * 38.0).exp() * hiss, 0.25);
    add(0.0006 * noise(frame, 4), 0.0);
    out
}

/// White noise between -1 and 1 that depends only on the position.
fn noise(frame: usize, seed: u32) -> f32 {
    let mut x = (frame as u32).wrapping_mul(0x9E37_79B9) ^ seed.wrapping_mul(0x85EB_CA6B);
    x = (x ^ (x >> 15)).wrapping_mul(0x2C1B_3C6D);
    x = (x ^ (x >> 12)).wrapping_mul(0x297A_2D39);
    x ^= x >> 15;
    x as f32 / u32::MAX as f32 * 2.0 - 1.0
}

fn db(amplitude: f32) -> f32 {
    20.0 * amplitude.log10()
}

#[derive(Clone, Copy, Default)]
struct ChannelState {
    max: f32,
    hits: u64,
    run: u64,
    run_sign: i8,
    longest_run: u64,
    overs: u64,
}

/// Whether samples are missing that a series has not told about yet, by the rules of the engine.
#[derive(Default)]
struct Loss {
    is_new: bool,
    has_begun: bool,
}

impl Loss {
    fn note(&mut self, is_running: bool) {
        self.is_new |= is_running || self.has_begun;
    }

    fn take(&mut self) -> bool {
        self.has_begun = true;
        std::mem::take(&mut self.is_new)
    }
}

/// What the waveform remembers since it was asked for, or since the last gap.
#[derive(Clone, Copy, Default)]
struct WaveState {
    /// Sums of squares behind the running RMS.
    powers: [i64; 4],
    samples: usize,
}

/// The slow analysis of low frequencies.
struct Bass {
    wanted: Vec<Projection>,
    /// How many there are since it was asked for, or since the last gap.
    samples: usize,
    fft: Arc<dyn RealToComplex<f32>>,
    window: Vec<f32>,
}

impl Bass {
    fn new() -> Self {
        Self {
            wanted: Vec::new(),
            samples: 0,
            fft: RealFftPlanner::new().plan_fft_forward(BASS_FFT_SIZE),
            window: hann(BASS_FFT_SIZE),
        }
    }
}

/// Levels per third octave, for the interface and for one reference, by the rules of the engine.
struct Bands {
    wanted: Vec<Projection>,
    /// How many samples there are since it was asked for, or since the last gap.
    samples: usize,
    loss: Loss,
    capture: Option<Capture>,
    fft: Arc<dyn RealToComplex<f32>>,
    window: Vec<f32>,
}

struct Capture {
    id: ProfileId,
    projection: Projection,
    samples: usize,
    sum: BandSum,
    /// Samples are missing after those that it has.
    is_broken: bool,
}

impl Bands {
    fn new() -> Self {
        Self {
            wanted: Vec::new(),
            samples: 0,
            loss: Loss::default(),
            capture: None,
            fft: RealFftPlanner::new().plan_fft_forward(PROFILE_FFT_SIZE),
            window: hann(PROFILE_FFT_SIZE),
        }
    }

    /// Whether a row ends with the last of so many samples.
    fn is_due(samples: usize) -> bool {
        samples >= PROFILE_FFT_SIZE && (samples - PROFILE_FFT_SIZE).is_multiple_of(PROFILE_HOP)
    }
}

fn hann(size: usize) -> Vec<f32> {
    let window = |index: usize| 0.5 - 0.5 * (TAU * index as f32 / size as f32).cos();
    (0..size).map(window).collect()
}

/// Both channels of some frames, which are as many as the window has.
fn transform(
    frames: &[[f32; 2]],
    window: &[f32],
    fft: &dyn RealToComplex<f32>,
) -> [Vec<Complex<f32>>; 2] {
    std::array::from_fn(|channel| {
        let input = frames.iter().zip(window);
        let mut input: Vec<f32> = input.map(|(it, window)| it[channel] * window).collect();
        let mut output = fft.make_output_vec();
        fft.process(&mut input, &mut output)
            .expect("the sizes match");
        output
    })
}

/// The squared magnitude of a bin.
fn square(projection: Projection, left: Complex<f32>, right: Complex<f32>) -> f32 {
    match projection {
        Projection::Stereo => (left.norm_sqr() + right.norm_sqr()) / 2.0,
        Projection::Left => left.norm_sqr(),
        Projection::Right => right.norm_sqr(),
        Projection::Mid => (left + right).norm_sqr() / 2.0,
        Projection::Side => (left - right).norm_sqr() / 2.0,
    }
}

pub struct Analyzer {
    epoch: u64,
    config: AnalysisConfig,
    wanted: Vec<Projection>,
    /// Only while somebody needs it.
    bass: Option<Bass>,
    bass_loss: Loss,
    bands: Bands,
    /// Only while somebody needs it.
    wave: Option<WaveState>,
    wave_loss: Loss,
    attacks: Option<Detector>,
    attack_skipping: bool,
    mono: bool,
    frame: u64,
    /// Most recent samples; long enough for every window.
    recent: Vec<[f32; 2]>,
    gap_before: bool,
    since_hop: usize,
    since_publish: usize,
    fft: Arc<dyn RealToComplex<f32>>,
    window: Vec<f32>,
    /// First bin and weights of each Mel band.
    mel: Vec<(usize, Vec<f32>)>,
    width: Option<[[f32; 2]; WIDTH_BAND_EDGES.len()]>,
    ebu: EbuR128,
    channels: [ChannelState; 2],
    /// RMS of finished 50 ms blocks.
    quiet: [Vec<f32>; 2],
    since_block: usize,
}

impl Analyzer {
    pub fn new(epoch: u64, config: AnalysisConfig, mono: bool) -> Self {
        let mut analyzer = Self {
            epoch,
            config,
            wanted: vec![Projection::Stereo],
            bass: None,
            bass_loss: Loss::default(),
            bands: Bands::new(),
            wave: None,
            wave_loss: Loss::default(),
            attacks: None,
            attack_skipping: false,
            mono,
            frame: 0,
            recent: Vec::new(),
            gap_before: false,
            since_hop: 0,
            since_publish: 0,
            fft: RealFftPlanner::new().plan_fft_forward(config.fft_size),
            window: Vec::new(),
            mel: Vec::new(),
            width: None,
            ebu: Self::loudness_meter(mono),
            channels: Default::default(),
            quiet: Default::default(),
            since_block: 0,
        };
        analyzer.configure(config);
        analyzer
    }

    fn loudness_meter(mono: bool) -> EbuR128 {
        let mode = Mode::M | Mode::S | Mode::I | Mode::TRUE_PEAK;
        EbuR128::new(if mono { 1 } else { 2 }, RATE as u32, mode).expect("a common format")
    }

    fn configure(&mut self, config: AnalysisConfig) {
        self.config = config;
        let size = config.fft_size;
        self.fft = RealFftPlanner::new().plan_fft_forward(size);
        self.window = hann(size);
        let (low, high) = mel_range(RATE as u32);
        let step = (high - low) / (MEL_BANDS + 1) as f32;
        let bin_hz = RATE as f32 / size as f32;
        self.mel = (0..MEL_BANDS)
            .map(|band| {
                let edge = |index: usize| mel_to_hz(low + step * (band + index) as f32);
                let (from, centre, to) = (edge(0), edge(1), edge(2));
                let first = (from / bin_hz).ceil() as usize;
                let last = (to / bin_hz) as usize;
                let weight = |bin: usize| {
                    let hz = bin as f32 * bin_hz;
                    ((hz - from) / (centre - from))
                        .min((to - hz) / (to - centre))
                        .max(0.0)
                };
                (first, (first..=last).map(weight).collect())
            })
            .collect();
    }

    /// The same rules as in the engine.
    pub fn observe(&mut self, demand: &Demand) {
        self.wave = demand.wave.then(|| self.wave.unwrap_or_default());
        if demand.attacks {
            self.attacks
                .get_or_insert_with(|| Detector::new(RATE as u32));
        } else {
            self.attacks = None;
        }
        let mono = self.mono;
        let asked = |spectra: &[Projection]| -> Vec<_> {
            let has = |projection: &Projection| match mono {
                true => *projection == Projection::Stereo && !spectra.is_empty(),
                false => spectra.contains(projection),
            };
            Projection::ALL.into_iter().filter(has).collect()
        };
        self.wanted = asked(&demand.spectra);
        let wanted = asked(&demand.bass);
        self.bass = (!wanted.is_empty()).then(|| Bass {
            wanted,
            ..self.bass.take().unwrap_or_else(Bass::new)
        });
        let wanted = asked(&demand.bands);
        if self.bands.wanted.is_empty() {
            self.bands.samples = 0;
        }
        self.bands.wanted = wanted;
    }

    fn reset_meters(&mut self) {
        self.channels = Default::default();
        self.quiet = Default::default();
        self.ebu = Self::loudness_meter(self.mono);
    }

    fn gap(&mut self, frames: usize) -> Option<Event> {
        let at = self.stamp(0);
        let mut notice = None;
        if let Some(detector) = &mut self.attacks {
            detector.clear();
            if !std::mem::replace(&mut self.attack_skipping, true) {
                notice = Some(Event::Attack(AttackEvent::new(at, AttackKind::LossPending)));
            }
        }
        self.frame += frames as u64;
        self.recent.clear();
        self.width = None;
        self.gap_before = true;
        self.bass_loss.note(self.bass.is_some());
        self.wave_loss.note(self.wave.is_some());
        self.bands.loss.note(!self.bands.wanted.is_empty());
        self.bands.samples = 0;
        if let Some(capture) = &mut self.bands.capture {
            capture.is_broken = capture.samples > 0;
        }
        if let Some(bass) = &mut self.bass {
            bass.samples = 0;
        }
        self.wave = self.wave.map(|_| WaveState::default());
        self.since_hop = 0;
        notice
    }

    fn stamp(&self, back: usize) -> Stamp {
        Stamp {
            epoch: self.epoch,
            frame: self.frame.saturating_sub(back as u64),
        }
    }

    fn latest(&self, seconds: f32) -> &[[f32; 2]] {
        let count = (seconds * RATE as f32) as usize;
        &self.recent[self.recent.len().saturating_sub(count)..]
    }

    pub fn process(&mut self, samples: &[[f32; 2]], skipped: u64) -> Vec<Event> {
        let mut events = Vec::new();
        let start = self.stamp(0);
        // A loss already announced still needs a resume, even with estimates disabled.
        if !samples.is_empty() && std::mem::take(&mut self.attack_skipping) {
            events.push(Event::Attack(AttackEvent::new(start, AttackKind::Resumed)));
        }
        if let Some(detector) = &mut self.attacks {
            let channels = if self.mono { 1 } else { 2 };
            for (index, frame) in samples.iter().enumerate() {
                let at = Stamp {
                    frame: start.frame + index as u64,
                    ..start
                };
                events.extend(detector.push(at, &frame[..channels]).map(Event::Attack));
            }
        }
        self.measure(samples);
        events.extend(self.wave(samples.len()));
        self.since_hop += samples.len();
        if self.since_hop >= self.config.hop && self.recent.len() >= self.config.fft_size {
            self.since_hop = 0;
            events.push(Event::Spectrum(self.spectrum()));
        }
        events.extend(self.bass(samples.len()).map(Event::Spectrum));
        events.extend(self.bands(samples.len()));
        events.extend(self.collect(samples.len()));
        self.since_publish += samples.len();
        if self.since_publish >= RATE / 30 {
            self.since_publish = 0;
            events.extend(self.scope().map(Event::Scope));
            events.push(Event::Stereo(self.stereo()));
            events.push(Event::Meters(self.meters(skipped)));
            events.extend(self.progress());
        }
        events
    }

    /// The band powers of the newest samples.
    fn powers(&self, wanted: &[Projection]) -> Vec<(Projection, BandPowers)> {
        let Bands { fft, window, .. } = &self.bands;
        let frames = &self.recent[self.recent.len() - PROFILE_FFT_SIZE..];
        let [left, right] = transform(frames, window, fft.as_ref());
        let squares: f32 = window.iter().map(|it| it * it).sum();
        let scale = 2.0 / (PROFILE_FFT_SIZE as f32 * squares);
        let powers = |projection| {
            let power = |bin: usize| square(projection, left[bin], right[bin]) * scale;
            std::array::from_fn(|band| band_bins(RATE as u32, band).map(power).sum())
        };
        wanted.iter().map(|it| (*it, powers(*it))).collect()
    }

    fn bands(&mut self, count: usize) -> Option<Event> {
        if self.bands.wanted.is_empty() {
            return None;
        }
        self.bands.samples += count;
        if !Bands::is_due(self.bands.samples) {
            return None;
        }
        Some(Event::Bands(BandRow {
            centre: self.stamp(PROFILE_FFT_SIZE / 2),
            sample_rate: RATE as u32,
            gap_before: self.bands.loss.take(),
            bands: self.powers(&self.bands.wanted),
        }))
    }

    fn capture(&mut self, id: ProfileId, projection: Projection) {
        self.bands.capture = Some(Capture {
            id,
            projection: if self.mono {
                Projection::Stereo
            } else {
                projection
            },
            samples: 0,
            sum: BandSum::default(),
            is_broken: false,
        });
    }

    fn end_capture(&mut self, end: ProfileEnd) -> Option<Event> {
        let capture = self.bands.capture.take()?;
        Some(Event::Profile {
            id: capture.id,
            state: capture.sum.finish(capture.projection, RATE as u32, end),
        })
    }

    /// Feeds the reference that is being measured. Returns its result once there is one.
    fn collect(&mut self, count: usize) -> Option<Event> {
        let capture = self.bands.capture.as_mut()?;
        if capture.is_broken {
            return self.end_capture(ProfileEnd::Interrupted);
        }
        capture.samples += count;
        let (samples, projection) = (capture.samples, capture.projection);
        if Bands::is_due(samples) {
            let [(_, powers)] = self.powers(&[projection])[..] else {
                unreachable!("one was asked for");
            };
            self.bands.capture.as_mut()?.sum.add(&powers);
        }
        (samples >= RATE * PROFILE_SECONDS as usize)
            .then(|| self.end_capture(ProfileEnd::Complete))
            .flatten()
    }

    fn progress(&self) -> Option<Event> {
        let capture = self.bands.capture.as_ref()?;
        Some(Event::Profile {
            id: capture.id,
            state: ProfileState::Running {
                frames: capture.samples as u64,
                sample_rate: RATE as u32,
                total: Some(RATE as u64 * u64::from(PROFILE_SECONDS)),
                rows: capture.sum.rows,
                active_rows: capture.sum.active_rows,
            },
        })
    }

    /// Blocks of the newest samples, by the same rules as in the engine. The power of the last
    /// 300 ms is kept as whole numbers, so that nothing is left of it in silence.
    fn wave(&mut self, count: usize) -> Option<Event> {
        const ONE: f64 = (1u64 << 45) as f64;
        const WINDOW: usize = RATE * 3 / 10;
        let mut state = self.wave?;
        let mono = self.mono;
        let lanes = |[left, right]: [f32; 2]| match mono {
            true => [left; 4],
            false => {
                let [mid, side] = [left + right, left - right];
                [left, right, mid * FRAC_1_SQRT_2, side * FRAC_1_SQRT_2]
            }
        };
        let square = |value: f32| (f64::from(value).powi(2) * ONE).round() as i64;
        let first = self.recent.len() - count;
        let mut blocks = Vec::new();
        for from in (first..self.recent.len()).step_by(WAVE_BLOCK) {
            let to = (from + WAVE_BLOCK).min(self.recent.len());
            let mut levels = lanes(self.recent[from]).map(|value| WaveLevel {
                min: value,
                max: value,
                rms_dbfs: Reading::Pending,
            });
            for at in from..to {
                let is_full = state.samples >= WINDOW;
                let old = is_full.then(|| lanes(self.recent[at - WINDOW]));
                state.samples += 1;
                for (lane, value) in lanes(self.recent[at]).into_iter().enumerate() {
                    levels[lane].min = levels[lane].min.min(value);
                    levels[lane].max = levels[lane].max.max(value);
                    state.powers[lane] += square(value) - old.map_or(0, |old| square(old[lane]));
                }
            }
            if state.samples >= WINDOW {
                for (level, power) in levels.iter_mut().zip(state.powers) {
                    let mean = power as f64 / ONE / WINDOW as f64;
                    level.rms_dbfs = Reading::Valid((10.0 * mean.log10()) as f32);
                }
            }
            blocks.push(WaveBlock {
                start: self.stamp(self.recent.len() - from),
                frames: (to - from) as u32,
                gap_before: self.wave_loss.take(),
                levels,
            });
        }
        self.wave = Some(state);
        Some(Event::Wave {
            sample_rate: RATE as u32,
            blocks: blocks.into(),
        })
    }

    /// Feeds the running measurements.
    fn measure(&mut self, samples: &[[f32; 2]]) {
        self.frame += samples.len() as u64;
        self.recent.extend_from_slice(samples);
        let excess = self.recent.len().saturating_sub(RATE + RATE / 2);
        if excess > RATE / 4 {
            self.recent.drain(..excess);
        }
        let added = if self.mono {
            let mono: Vec<f32> = samples.iter().map(|frame| frame[0]).collect();
            self.ebu.add_frames_f32(&mono)
        } else {
            self.ebu.add_frames_f32(samples.as_flattened())
        };
        added.expect("the frame count matches");
        for frame in samples {
            for (state, sample) in self.channels.iter_mut().zip(frame) {
                state.max = state.max.max(sample.abs());
                state.overs += u64::from(sample.abs() > 1.0);
                let sign = if sample.abs() >= 1.0 {
                    sample.signum() as i8
                } else {
                    0
                };
                state.hits += u64::from(sign != 0);
                state.run = if sign != 0 && sign == state.run_sign {
                    state.run + 1
                } else {
                    1
                };
                state.run_sign = sign;
                if sign != 0 {
                    state.longest_run = state.longest_run.max(state.run);
                }
            }
        }
        self.since_block += samples.len();
        if self.since_block >= RATE / 20 {
            self.since_block = 0;
            for channel in 0..2 {
                let block = self.latest(0.05);
                let count = block.len() as f32;
                let mean = block.iter().map(|frame| frame[channel]).sum::<f32>() / count;
                let square = |frame: &[f32; 2]| (frame[channel] - mean).powi(2);
                let rms = (block.iter().map(square).sum::<f32>() / count).sqrt();
                if rms > 0.0 {
                    self.quiet[channel].push(rms);
                }
                if self.quiet[channel].len() > 600 {
                    self.quiet[channel].remove(0);
                }
            }
        }
    }

    fn spectrum(&mut self) -> SpectrumRow {
        let size = self.config.fft_size;
        let frames = &self.recent[self.recent.len() - size..];
        let spectra = transform(frames, &self.window, self.fft.as_ref());
        let sum: f32 = self.window.iter().sum();
        let square_sum: f32 = self.window.iter().map(|window| window * window).sum();
        let last = size / 2;
        let sides = |bin: usize| if bin == 0 || bin == last { 1.0f32 } else { 2.0 };
        let power = |square: f32, bin: usize| sides(bin) * square / (size as f32 * square_sum);
        let measure = |projection: &Projection| {
            let square = |bin: usize| square(*projection, spectra[0][bin], spectra[1][bin]);
            let tone = |bin: usize| {
                let amplitude = sides(bin) / sum;
                (10.0 * (square(bin) * amplitude * amplitude).log10()).max(FLOOR_DB)
            };
            let band = |(first, weights): &(usize, Vec<f32>)| {
                let bins = weights.iter().zip(*first..);
                let band: f32 = bins
                    .filter(|(_, bin)| *bin <= last)
                    .map(|(weight, bin)| weight * power(square(bin), bin))
                    .sum();
                (10.0 * band.log10()).max(FLOOR_DB)
            };
            Spectrum {
                projection: *projection,
                stft_db: (0..=last).map(tone).collect(),
                mel_db: self.mel.iter().map(band).collect(),
            }
        };
        let measured = self.wanted.iter().map(measure).collect();

        // Smoothed mid and side power per band.
        let width = self.width.get_or_insert_with(Default::default);
        for (band, [mid, side]) in width.iter_mut().enumerate() {
            let bin = |hz: f32| (hz * size as f32 / RATE as f32).ceil() as usize;
            let from = bin(WIDTH_BAND_EDGES[band]);
            let to = WIDTH_BAND_EDGES
                .get(band + 1)
                .map_or(last + 1, |hz| bin(*hz));
            let (mut new_mid, mut new_side) = (0.0, 0.0);
            let bins = spectra[0].iter().zip(&spectra[1]).enumerate();
            for (bin, (left, right)) in bins.skip(from).take(to - from) {
                new_mid += power((left + right).norm_sqr() / 2.0, bin);
                new_side += power((left - right).norm_sqr() / 2.0, bin);
            }
            *mid += (new_mid - *mid) * 0.15;
            *side += (new_side - *side) * 0.15;
        }

        SpectrumRow {
            series: Series::Main,
            centre: self.stamp(size / 2),
            sample_rate: RATE as u32,
            fft_size: size,
            hop: self.config.hop,
            gap_before: std::mem::take(&mut self.gap_before),
            spectra: measured,
            mel_supported: self
                .mel
                .iter()
                .map(|(_, weights)| weights.iter().any(|&weight| weight > 0.0))
                .collect(),
        }
    }

    /// The next row of the bass if these newest samples complete one. The first one takes
    /// [`BASS_FFT_SIZE`] of them.
    fn bass(&mut self, count: usize) -> Option<SpectrumRow> {
        let centre = self.stamp(BASS_FFT_SIZE / 2);
        let bass = self.bass.as_mut()?;
        bass.samples += count;
        let after = bass.samples.checked_sub(BASS_FFT_SIZE)?;
        if after % BASS_HOP >= count {
            return None;
        }
        let frames = &self.recent[self.recent.len() - BASS_FFT_SIZE..];
        let [left, right] = transform(frames, &bass.window, bass.fft.as_ref());
        let sum: f32 = bass.window.iter().sum();
        let level = |projection, bin: usize| {
            let amplitude = if bin == 0 { 1.0 } else { 2.0 } / sum;
            let square = square(projection, left[bin], right[bin]);
            (10.0 * (square * amplitude * amplitude).log10()).max(FLOOR_DB)
        };
        let spectra = bass.wanted.iter().map(|projection| Spectrum {
            projection: *projection,
            stft_db: (0..bass_bins(RATE as u32))
                .map(|bin| level(*projection, bin))
                .collect(),
            mel_db: [].into(),
        });
        Some(SpectrumRow {
            series: Series::Bass,
            centre,
            sample_rate: RATE as u32,
            fft_size: BASS_FFT_SIZE,
            hop: BASS_HOP,
            spectra: spectra.collect(),
            gap_before: self.bass_loss.take(),
            mel_supported: [].into(),
        })
    }

    fn scope(&self) -> Option<ScopeFrame> {
        let length = (self.config.scope_ms / 1000.0 * RATE as f32) as usize;
        let samples = self.latest(length as f32 / RATE as f32 + 0.1);
        if samples.len() <= length {
            return None;
        }
        let channel = if self.mono {
            0
        } else {
            self.config.trigger_channel
        };
        let sign = match self.config.trigger_edge {
            Edge::Rising => 1.0,
            Edge::Falling => -1.0,
        };
        let level = self.config.trigger_level * sign;
        let value = |index: usize| samples[index][channel] * sign;
        let before = length / 4;
        // The newest crossing with a complete record that was armed below the level.
        let crossing = (before + 1..=samples.len() - (length - before))
            .rev()
            .find(|&index| {
                value(index - 1) < level && value(index) >= level && {
                    let earlier = (0..index).rev().map(value);
                    let mut armed = earlier.take_while(|value| *value < level);
                    armed.any(|value| value <= level - 0.01)
                }
            });
        let (start, trigger) = match crossing {
            Some(index) => {
                let (a, b) = (value(index - 1), value(index));
                let start = index - before;
                let position = (index - 1 - start) as f64 + f64::from((level - a) / (b - a));
                (start, Some(position))
            }
            None if self.config.trigger_mode == TriggerMode::Normal => return None,
            None => (samples.len() - length, None),
        };
        Some(ScopeFrame {
            start: self.stamp(samples.len() - start),
            sample_rate: RATE as u32,
            trigger,
            samples: samples[start..start + length].into(),
        })
    }

    fn stereo(&self) -> StereoFrame {
        let samples = self.latest(0.05);
        let points = samples
            .iter()
            .step_by(samples.len().div_ceil(2048).max(1))
            .map(|[left, right]| [(left - right) / SQRT_2, (left + right) / SQRT_2])
            .collect();
        let window = self.latest(0.1);
        let count = window.len() as f64;
        let mean = |channel: usize| {
            window
                .iter()
                .map(|frame| f64::from(frame[channel]))
                .sum::<f64>()
                / count
        };
        let (left, right) = (mean(0), mean(1));
        let (mut ll, mut rr, mut lr) = (0.0, 0.0, 0.0);
        for frame in window {
            let (l, r) = (f64::from(frame[0]) - left, f64::from(frame[1]) - right);
            ll += l * l;
            rr += r * r;
            lr += l * r;
        }
        let defined = !self.mono && ll / count > 1e-10 && rr / count > 1e-10;
        let correlation = if !self.mono && window.len() < RATE / 10 {
            Reading::Pending
        } else if defined {
            Reading::Valid((lr / (ll * rr).sqrt()).clamp(-1.0, 1.0) as f32)
        } else {
            Reading::Unavailable
        };
        StereoFrame {
            end: self.stamp(0),
            points,
            correlation,
            width: self
                .width
                .map_or([Reading::Pending; WIDTH_BAND_EDGES.len()], |width| {
                    width.map(|[mid, side]| {
                        if self.mono || mid + side < 1e-8 {
                            Reading::Unavailable
                        } else {
                            Reading::Valid(side / (mid + side))
                        }
                    })
                }),
        }
    }

    fn meters(&self, dropped_frames: u64) -> Meters {
        let since_start = self.frame as f32 / RATE as f32;
        let channels = (0..if self.mono { 1 } else { 2 })
            .map(|channel| {
                let state = &self.channels[channel];
                let samples =
                    |seconds: f32| self.latest(seconds).iter().map(move |frame| frame[channel]);
                let true_peak = self.ebu.true_peak(channel as u32).unwrap_or(0.0) as f32;
                let mut quiet = self.quiet[channel].clone();
                quiet.sort_by(f32::total_cmp);
                ChannelMeter {
                    peak_dbfs: db(samples(0.1).map(f32::abs).fold(0.0, f32::max)),
                    max_peak_dbfs: db(state.max),
                    true_peak_dbtp: Reading::Valid(db(true_peak.max(state.max))),
                    rail_hits: state.hits,
                    longest_rail_run: state.longest_run,
                    overs: state.overs,
                    dc_offset: if since_start < 1.0 {
                        Reading::Pending
                    } else {
                        let sum: f64 = samples(1.0).map(f64::from).sum();
                        Reading::Valid((sum / self.latest(1.0).len() as f64) as f32)
                    },
                    quiet_rms_dbfs: if quiet.len() < 20 {
                        Reading::Pending
                    } else {
                        Reading::Valid(db(quiet[quiet.len().div_ceil(10) - 1]))
                    },
                }
            })
            .collect();
        let reading = |value: Result<f64, ebur128::Error>, after: f32| match value {
            Ok(value) if since_start >= after => Reading::Valid(value as f32),
            _ => Reading::Pending,
        };
        Meters {
            end: self.stamp(0),
            channels,
            loudness: Loudness {
                momentary: reading(self.ebu.loudness_momentary(), 0.4),
                short_term: reading(self.ebu.loudness_shortterm(), 3.0),
                integrated: reading(self.ebu.loudness_global(), 0.4),
            },
            dropped_frames,
            // The demo programme runs at 48 kHz.
            unvalidated: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use klangbild_core::AuditId;

    use super::*;

    fn analyzed(seconds: f32, signal: impl Fn(f32) -> [f32; 2]) -> Analyzer {
        let mut analyzer = Analyzer::new(1, AnalysisConfig::default(), false);
        let samples: Vec<_> = (0..(seconds * RATE as f32) as usize)
            .map(|frame| signal(frame as f32 / RATE as f32))
            .collect();
        analyzer.measure(&samples);
        analyzer
    }

    #[test]
    fn a_tone_lands_in_its_bin_and_band() {
        let mut analyzer = analyzed(0.5, |t| {
            let tone = 0.5 * (TAU * 1500.0 * t).sin();
            [tone, -tone]
        });
        let row = analyzer.spectrum();
        assert!((row.spectra[0].stft_db[64] + 6.02).abs() < 0.05);
        assert!((row.spectra[0].mel_db[26] + 9.627).abs() < 0.1);
        let Reading::Valid(correlation) = analyzer.stereo().correlation else {
            panic!("a tone has a correlation");
        };
        assert!((correlation + 1.0).abs() < 1e-3);
    }

    #[test]
    fn local_hit_comparison_draws_two_real_synthetic_passes_and_rolls_back() {
        use crate::{
            action::Action,
            app::tests::Bench,
            cursor::tests::{named, tabs},
            local_time::Mode,
            time::Strip,
        };
        use eframe::egui::{self, Shape};
        use serde_json::json;

        let mut bench = Bench::new("two-hits");
        bench.ctx.enable_accesskit();
        bench.arrange(json!({"windows": [{"number": 1, "root": tabs("meters")}]}));
        bench.feed(vec![named("Fixture", 1, Channels::Stereo)]);
        let mut analyzer = Analyzer::new(1, AnalysisConfig::default(), false);
        let default = bench.feed_lock().observed().unwrap().clone();
        assert!(!default.attacks && !default.wave);
        analyzer.observe(&default);
        let mut elapsed = 0;
        let mut dry = Analyzer::new(1, AnalysisConfig::default(), false);
        let mut feed = |bench: &mut Bench, analyzer: &mut Analyzer, end: usize| {
            while elapsed < end {
                let to = (elapsed + 512).min(end);
                let pcm: Vec<_> = (elapsed..to)
                    .map(|frame| {
                        let hit = match frame {
                            4800..5040 => Some((4800, 0.5, 1500.0)),
                            16_800..17_040 => Some((16_800, 0.75, 6000.0)),
                            _ => None,
                        };
                        let v = hit.map_or(0.0, |(start, gain, hz)| {
                            gain * (TAU * hz * (frame - start) as f32 / RATE as f32).cos()
                        });
                        [v, -v]
                    })
                    .collect();
                let events = analyzer.process(&pcm, 0);
                let baseline = dry.process(&pcm, 0);
                let meters = |events: Vec<Event>| -> Vec<_> {
                    events
                        .into_iter()
                        .filter_map(|ev| match ev {
                            Event::Meters(meters) => Some(format!("{meters:?}")),
                            _ => None,
                        })
                        .collect()
                };
                assert_eq!(
                    meters(events.clone()),
                    meters(baseline),
                    "meters at {elapsed}"
                );
                bench.feed(events);
                elapsed = to;
            }
        };
        feed(&mut bench, &mut analyzer, 2400);
        bench.act(Action::CompareTime(Mode::HitRepeat));
        let demand = bench.feed_lock().observed().unwrap().clone();
        assert!(demand.attacks && demand.wave && demand.spectra.contains(&Projection::Stereo));
        analyzer.observe(&demand);
        feed(&mut bench, &mut analyzer, 16_000);
        assert_eq!(
            bench
                .feed_lock()
                .live
                .now()
                .local
                .passes()
                .map(|p| p.map(|p| p.trigger)),
            [None, Some(4800)]
        );
        feed(&mut bench, &mut analyzer, 30_000);
        let expected = [(3360, 15_360, 4800), (15_360, 27_360, 16_800)];
        let verify = |bench: &Bench| {
            let feed = bench.feed_lock();
            let signal = feed.live.view();
            for (p, expected) in signal.local.passes().into_iter().zip(expected) {
                let p = p.expect("both passes are real");
                assert_eq!((p.start.frame, p.end, p.trigger), expected);
                let [from, to] = signal.pass_positions(p).unwrap();
                let strip = Strip::new(to as f64, (to - from) as f64, 250);
                let waveform = signal.wave.columns(&signal.timeline, &strip);
                let peak = waveform
                    .iter()
                    .position(|col| {
                        col.levels.is_some_and(|levels| {
                            levels[0].max >= if p.trigger == 4800 { 0.5 } else { 0.75 }
                        })
                    })
                    .unwrap();
                assert!((29..=31).contains(&peak), "trigger pixel {peak}");
            }
        };
        verify(&bench);
        // Two separate viewports and an unrelated unlinked view; compare at fractional scale.
        bench.arrange(json!({"windows": [
            {"number": 1, "root": tabs("waveform")},
            {"number": 2, "root": tabs("waveform")},
            {"number": 3, "root": {"tabs": [{"kind": "waveform", "linked": false}], "active":0}}
        ]}));
        bench.scale = 1.25;
        for (window, width) in [(1, 770.0), (2, 188.0)] {
            bench.size = Some(egui::vec2(width, 360.0));
            let (shapes, _) = bench.pass(window, Vec::new());
            let strips: Vec<_> = shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    Shape::Callback(callback) => Some(callback.rect),
                    _ => None,
                })
                .collect();
            assert_eq!(strips.len(), 2, "window {window}");
            assert_eq!(strips[0].x_range(), strips[1].x_range());
            assert!(strips[0].bottom() <= strips[1].top());
            assert!(shapes.iter().any(|it| matches!(it.shape, Shape::Path(_))));
            assert!(
                bench
                    .spoken
                    .iter()
                    .any(|(name, _)| name.contains("previous 0.070 to 0.320 seconds")
                        && name.contains("current 0.320 to 0.570 seconds")),
                "window {window}: {:?}",
                bench.spoken
            );
            let at = egui::pos2(
                strips[0].left() + strips[0].width() * 0.18,
                strips[0].center().y,
            );
            bench.pass(window, vec![egui::Event::PointerMoved(at)]);
            assert!(
                bench
                    .spoken
                    .iter()
                    .any(|(_, value)| value.contains("Previous")
                        && value.contains("s from source start")),
                "window {window}: {:?}",
                bench.spoken
            );
        }
        let (unlinked, _) = bench.pass(3, Vec::new());
        assert!(
            !unlinked
                .iter()
                .any(|it| matches!(it.shape, Shape::Callback(_)))
        );
        bench.act(Action::Freeze);
        bench.feed(analyzer.gap(512).into_iter().collect());
        assert_eq!(bench.feed_lock().live.now().local.passes(), [None; 2]);
        verify(&bench); // early loss without resumed PCM cannot alter either held pass
        let mut next = named("Fixture", 2, Channels::Mono);
        if let Event::Status(Status::Running { format, .. }) = &mut next {
            format.sample_rate = 44_100;
        }
        bench.feed(vec![next]);
        bench.feed(vec![Event::Attack(AttackEvent::new(
            Stamp {
                epoch: 1,
                frame: 33_600,
            },
            AttackKind::Estimate,
        ))]);
        assert_eq!(bench.feed_lock().live.now().sample_rate(), 44_100);
        assert_eq!(bench.feed_lock().live.now().local.passes(), [None; 2]);
        verify(&bench); // a new format and a late estimate cannot change either held pass
        bench.act(Action::LocalBeats(false));
        assert_eq!(bench.feed_lock().live.view().local.mode(), Mode::Off);
        assert!(!bench.feed_lock().observed().unwrap().attacks);
        let (normal, _) = bench.pass(2, Vec::new());
        assert!(
            !normal
                .iter()
                .any(|it| matches!(it.shape, Shape::Callback(_)))
        );
    }

    fn comparison_bench(name: &str) -> (crate::app::tests::Bench, Analyzer) {
        use crate::{
            app::tests::Bench,
            cursor::tests::{named, tabs},
        };

        let mut bench = Bench::new(name);
        bench.arrange(serde_json::json!({"windows": [{"number": 1, "root": tabs("waveform")}]}));
        bench.feed(vec![named("Test", 1, Channels::Stereo)]);
        let mut analyzer = Analyzer::new(1, AnalysisConfig::default(), false);
        analyzer.observe(bench.feed_lock().observed().unwrap());
        (bench, analyzer)
    }

    #[test]
    fn demo_comparison_recovers_when_input_resumes_in_seconds_mode() {
        use crate::{action::Action, local_time::Mode};

        let (mut bench, mut analyzer) = comparison_bench("loss-in-seconds");
        bench.act(Action::LocalBeats(true));
        analyzer.observe(bench.feed_lock().observed().unwrap());
        for _ in 0..10 {
            bench.feed(analyzer.process(&[[0.0; 2]; 480], 0));
        }
        bench.act(Action::BeatAtAttack);
        bench.feed(analyzer.process(&[[0.6; 2]; 480], 0));
        let era = bench.feed_lock().live.now().timeline.era();
        assert!(bench.feed_lock().live.now().local.grid(era).is_some());
        bench.act(Action::CompareTime(Mode::HitRepeat));
        analyzer.observe(bench.feed_lock().observed().unwrap());
        bench.feed(analyzer.gap(512).into_iter().collect());
        assert!(bench.feed_lock().live.now().local.grid(era).is_none());
        bench.act(Action::LocalBeats(false));
        let demand = bench.feed_lock().observed().unwrap().clone();
        assert!(!demand.attacks);
        analyzer.observe(&demand);
        assert!(only_attacks(analyzer.process(&[], 512)).is_empty());

        // Turning analysis back on before PCM arrives must not unblock an arm.
        bench.act(Action::CompareTime(Mode::HitRepeat));
        assert!(
            bench
                .feed_lock()
                .live
                .now()
                .local
                .status()
                .starts_with("Audio interrupted")
        );
        bench.act(Action::LocalBeats(false));
        analyzer.observe(bench.feed_lock().observed().unwrap());
        for _ in 0..12 {
            bench.feed(analyzer.process(&[[0.0; 2]; 480], 512));
        }
        bench.act(Action::LocalBeats(true));
        bench.act(Action::CompareTime(Mode::HitRepeat));
        analyzer.observe(bench.feed_lock().observed().unwrap());
        for i in 0..50 {
            let pcm = if i == 8 { [0.6, -0.6] } else { [0.0; 2] };
            bench.feed(analyzer.process(&[pcm; 480], 512));
        }
        let feed = bench.feed_lock();
        let local = &feed.live.now().local;
        let (grid, passes, status) = (local.grid(era), local.passes(), local.status());
        drop(feed);
        assert!(grid.is_none(), "must set a new phase");
        assert_eq!(
            passes.map(|p| p.map(|p| p.trigger)),
            [None, Some(15_392)],
            "{status}"
        );
    }

    #[test]
    fn missing_wave_publication_breaks_beat_pair_but_not_grid() {
        use crate::{action::Action, local_time::Mode};

        let (mut bench, mut analyzer) = comparison_bench("beat-delivery-hole");
        bench.app.document.settings.analysis.local_beats = 0.25;
        bench.act(Action::LocalBeats(true));
        analyzer.observe(bench.feed_lock().observed().unwrap());
        for _ in 0..10 {
            bench.feed(analyzer.process(&[[0.0; 2]; 480], 0));
        }
        bench.act(Action::BeatAtAttack);
        bench.feed(analyzer.process(&[[0.6; 2]; 480], 0));
        bench.act(Action::CompareTime(Mode::Beats));
        analyzer.observe(bench.feed_lock().observed().unwrap());

        for i in 11..74 {
            let mut events = analyzer.process(&[[0.0; 2]; 480], 0);
            if i == 40 {
                let count = events.len();
                events.retain(|e| !matches!(e, Event::Wave { .. }));
                assert_eq!(count - events.len(), 1);
            }
            bench.feed(events);
            if i == 61 || i == 73 {
                let feed = bench.feed_lock();
                let signal = feed.live.now();
                let grid = signal.local.grid(signal.timeline.era());
                let passes = signal.local.passes();
                drop(feed);
                assert_eq!(grid.unwrap().anchor.frame, 4800);
                let expected = if i == 61 {
                    [None, Some((22_800, 28_800))]
                } else {
                    [Some((22_800, 28_800)), Some((28_800, 34_800))]
                };
                assert_eq!(passes.map(|p| p.map(|p| (p.start.frame, p.end))), expected);
            }
        }
    }

    fn overlapping_hits(name: &str) -> crate::app::tests::Bench {
        use crate::{action::Action, local_time::Mode};

        let (mut bench, mut analyzer) = comparison_bench(name);
        bench.ctx.enable_accesskit();
        for _ in 0..10 {
            bench.feed(analyzer.process(&[[0.0; 2]; 240], 0));
        }
        bench.act(Action::CompareTime(Mode::HitRepeat));
        analyzer.observe(bench.feed_lock().observed().unwrap());
        for i in 10..120 {
            let v = match i {
                20 => 0.6,
                65 => 0.8,
                _ => 0.0,
            };
            bench.feed(analyzer.process(&[[v, -v]; 240], 0));
        }
        let passes = bench.feed_lock().live.now().local.passes();
        assert_eq!(
            passes.map(|p| p.map(|p| p.trigger)),
            [Some(4800), Some(15_600)]
        );
        assert!(passes[1].unwrap().start.frame < passes[0].unwrap().end);
        let panel = bench.app.workspace.panels().next().unwrap().id;
        bench.app.workspace.focus(1, panel);
        bench
    }

    #[test]
    fn overlap_keys_keep_pass_in_both_directions_and_switch_at_equal_offsets() {
        use crate::{
            action::Action,
            layout::Side::{Above, Below, Left, Right},
        };

        let mut bench = overlapping_hits("overlap-keys");
        let checks = [
            (Left, 15_480, "Current"),
            (Left, 15_360, "Current"),
            (Left, 15_240, "Current"),
            (Right, 15_360, "Current"),
            (Right, 15_480, "Current"),
            (Right, 15_600, "Current"),
            (Above, 4800, "Previous"),
            (Right, 4920, "Previous"),
            (Below, 15_720, "Current"),
            (Left, 15_600, "Current"),
        ];
        for (key, frame, name) in checks {
            bench.act(Action::Cursor(key));
            bench.pass(1, Vec::new());
            assert_eq!(bench.app.cursor.unwrap().moment.unwrap().frame, frame);
            assert!(
                bench
                    .spoken
                    .iter()
                    .any(|(_, value)| value.starts_with(name)),
                "{frame}: {:?}",
                bench.spoken
            );
        }
    }

    #[test]
    fn overlap_pointer_marks_only_its_strip_and_keeps_that_pass_on_key_handoff() {
        use crate::{
            action::Action,
            cursor::tests::plot,
            layout::Side::{Left, Right},
        };
        use eframe::egui::{Event::PointerMoved, Rect, Shape, epaint::ClippedShape, pos2};

        let marks = |shapes: &[ClippedShape], strip: Rect| {
            shapes
                .iter()
                .filter(|shape| {
                    matches!(
                        shape.shape,
                        Shape::LineSegment { points: [a, b], .. }
                            if a.x == b.x && strip.x_range().contains(a.x)
                                && a.y == strip.top() && b.y == strip.bottom()
                    )
                })
                .count()
        };

        let mut bench = overlapping_hits("overlap-pointer");
        let (shapes, _) = bench.pass(1, Vec::new());
        let previous = plot(&shapes, 0);
        let current = plot(&shapes, 1);
        bench.pass(
            1,
            vec![PointerMoved(pos2(
                previous.left() + previous.width() * 0.96,
                previous.center().y,
            ))],
        );
        let (shapes, _) = bench.pass(1, Vec::new());
        let frame = bench.app.cursor.unwrap().moment.unwrap().frame;
        assert!((14_160..15_240).contains(&frame), "pointer frame {frame}");
        assert!(
            bench
                .spoken
                .iter()
                .any(|(_, value)| value.starts_with("Previous"))
        );
        assert_eq!(marks(&shapes, previous), 1);
        assert_eq!(marks(&shapes, current), 0);

        for (key, at) in [(Right, frame + 120), (Left, frame)] {
            bench.act(Action::Cursor(key));
            let (shapes, _) = bench.pass(1, Vec::new());
            assert_eq!(bench.app.cursor.unwrap().moment.unwrap().frame, at);
            assert!(
                bench
                    .spoken
                    .iter()
                    .any(|(_, value)| value.starts_with("Previous"))
            );
            assert_eq!(marks(&shapes, previous), 1);
            assert_eq!(marks(&shapes, current), 0);
        }
    }

    fn only_attacks(events: Vec<Event>) -> Vec<(klangbild_core::AttackKind, u64)> {
        events
            .into_iter()
            .filter_map(|event| match event {
                Event::Attack(attack) => Some((attack.kind, attack.at.frame)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn demo_attack_uses_native_block_starts_and_preserves_partial_state_across_reset() {
        use klangbild_core::AttackKind::Estimate;
        for mono in [false, true] {
            let mut analyzer = Analyzer::new(9, AnalysisConfig::default(), mono);
            analyzer.observe(&Demand {
                attacks: true,
                ..Demand::default()
            });
            assert!(only_attacks(analyzer.process(&[[0.0; 2]; 240], 0)).is_empty());
            assert!(only_attacks(analyzer.process(&[[0.5, -0.5]; 239], 0)).is_empty());
            analyzer.reset_meters();
            assert_eq!(
                only_attacks(analyzer.process(&[[0.5, -0.5]], 0)),
                [(Estimate, 240)]
            );
        }
    }

    #[test]
    fn demo_attack_restarts_at_the_end_of_consecutive_skips() {
        use klangbild_core::AttackKind::{Estimate, LossPending, Resumed};
        let mut analyzer = Analyzer::new(9, AnalysisConfig::default(), false);
        analyzer.observe(&Demand {
            attacks: true,
            ..Demand::default()
        });
        assert_eq!(only_attacks(analyzer.process(&[[0.0; 2]; 240], 0)), []);
        assert_eq!(
            only_attacks(analyzer.process(&[[0.5; 2]; 240], 0)),
            [(Estimate, 240)]
        );
        assert_eq!(
            only_attacks(analyzer.gap(BLOCK).into_iter().collect()),
            [(LossPending, 480)]
        );
        assert!(analyzer.gap(BLOCK).is_none());
        assert_eq!(
            only_attacks(analyzer.process(&[[0.5; 2]; 240], 512)),
            [(Resumed, 992)]
        );
        assert!(only_attacks(analyzer.process(&[[0.0; 2]; 240], 512)).is_empty());
        assert_eq!(
            only_attacks(analyzer.process(&[[0.5; 2]; 240], 512)),
            [(Estimate, 1472)]
        );
    }

    #[test]
    fn demo_attack_demand_does_not_change_other_publications() {
        let replay = |attacks| {
            let mut analyzer = Analyzer::new(9, AnalysisConfig::default(), false);
            analyzer.observe(&Demand {
                attacks,
                wave: true,
                ..Demand::default()
            });
            (0..60)
                .flat_map(|i| {
                    let value = if i % 30 == 2 { [0.5, -0.5] } else { [0.0; 2] };
                    analyzer.process(&[value; BLOCK], 0)
                })
                .filter(|e| !matches!(e, Event::Attack(_)))
                .map(|e| format!("{e:?}"))
                .collect::<Vec<_>>()
        };
        let ordinary = replay(false);
        assert!(ordinary.iter().any(|e| e.starts_with("Meters")));
        assert_eq!(ordinary, replay(true));
    }

    #[test]
    fn meter_reset_preserves_demo_stereo_history() {
        let mut analyzer = analyzed(0.1, |t| {
            let tone = 0.9 * (TAU * 1500.0 * t).sin();
            [tone, -tone]
        });
        analyzer.spectrum();
        let before = analyzer.stereo();
        assert!(!before.points.is_empty());
        assert_eq!(before.correlation, Reading::Valid(-1.0));
        assert!(before.width.contains(&Reading::Valid(1.0)));
        analyzer.reset_meters();
        let after = analyzer.stereo();
        assert_eq!(after.end, before.end);
        assert_eq!(after.points, before.points);
        assert_eq!(after.correlation, before.correlation);
        assert_eq!(after.width, before.width);
        assert_eq!(
            analyzer.meters(0).channels[0].max_peak_dbfs,
            f32::NEG_INFINITY
        );
    }

    #[test]
    fn demo_gap_clears_the_stereo_field() {
        let mut analyzer = analyzed(0.1, |t| {
            let tone = 0.9 * (TAU * 1500.0 * t).sin();
            [tone, -tone]
        });
        analyzer.spectrum();
        assert!(analyzer.stereo().width.contains(&Reading::Valid(1.0)));
        let _ = analyzer.gap(BLOCK);
        let after = analyzer.stereo();
        assert!(after.points.is_empty());
        assert_eq!(after.correlation, Reading::Pending);
        assert_eq!(after.width, [Reading::Pending; WIDTH_BAND_EDGES.len()]);
    }

    #[test]
    fn the_demo_computes_what_is_asked_for() {
        use Projection::{Left, Mid, Right, Side, Stereo};
        let mut analyzer = analyzed(0.5, |t| [0.5 * (TAU * 1500.0 * t).sin(), 0.0]);
        for (mono, asked, expected) in [
            (
                false,
                vec![Side, Left, Left],
                vec![(Left, -6.02), (Side, -9.03)],
            ),
            (
                false,
                vec![Right, Mid, Stereo],
                vec![(Stereo, -9.03), (Right, FLOOR_DB), (Mid, -9.03)],
            ),
            (false, vec![], vec![]),
            (true, vec![Side, Mid], vec![(Stereo, -9.03)]),
        ] {
            analyzer.mono = mono;
            analyzer.observe(&Demand {
                spectra: asked,
                ..Demand::default()
            });
            let row = analyzer.spectrum();
            assert_eq!(row.spectra.len(), expected.len());
            for (spectrum, (projection, level)) in row.spectra.iter().zip(expected) {
                assert_eq!(spectrum.projection, projection);
                assert!(
                    (spectrum.stft_db[64] - level).abs() < 0.05,
                    "{projection:?}"
                );
            }
        }
    }

    #[test]
    fn the_demo_has_a_waveform_like_the_engine() {
        let tone = |frame: usize| 0.5 * (TAU * 1500.0 * frame as f32 / RATE as f32).sin();
        for mono in [false, true] {
            let mut analyzer = Analyzer::new(1, AnalysisConfig::default(), mono);
            let mut play = |from: usize, to: usize, wave: bool| {
                analyzer.observe(&Demand {
                    spectra: Vec::new(),
                    bass: Vec::new(),
                    bands: Vec::new(),
                    wave,
                    attacks: false,
                });
                let mut blocks = Vec::new();
                for start in (from..to).step_by(BLOCK) {
                    let samples: Vec<_> = (start..start + BLOCK)
                        .map(|frame| {
                            let left = if frame < 2 * RATE { tone(frame) } else { 0.0 };
                            [left, if mono { left } else { -left }]
                        })
                        .collect();
                    for event in analyzer.process(&samples, 0) {
                        if let Event::Wave { blocks: new, .. } = event {
                            blocks.extend_from_slice(&new);
                        }
                    }
                }
                blocks
            };
            // Nothing is computed until somebody asks, so the RMS begins there as well.
            let begin = RATE / 2 / BLOCK * BLOCK;
            assert!(play(0, begin, false).is_empty());
            let end = 3 * RATE / BLOCK * BLOCK;
            let blocks = play(begin, end, true);
            assert_eq!(blocks.len(), (end - begin) / WAVE_BLOCK);
            assert!(blocks.iter().all(|block| !block.gap_before));
            for (index, block) in blocks.iter().enumerate() {
                let start = begin + index * WAVE_BLOCK;
                assert_eq!(block.start.frame, start as u64);
                let to = start + WAVE_BLOCK;
                let rms = block.levels.map(|level| level.rms_dbfs);
                if to < begin + RATE * 3 / 10 {
                    assert_eq!(rms, [Reading::Pending; 4]);
                } else if to <= 2 * RATE || to >= 2 * RATE + RATE * 3 / 10 {
                    let tone = if to <= 2 * RATE {
                        -9.0309
                    } else {
                        f32::NEG_INFINITY
                    };
                    let levels = match mono {
                        true => [tone; 4],
                        false => [tone, tone, f32::NEG_INFINITY, tone + 3.0103],
                    };
                    for (rms, level) in rms.into_iter().zip(levels) {
                        let Reading::Valid(rms) = rms else {
                            panic!("{rms:?}");
                        };
                        assert!(rms == level || (rms - level).abs() < 0.01, "{rms} {level}");
                    }
                }
            }
            // Something loud right before the gap.
            analyzer.process(&[[0.9; 2]; BLOCK], 0);
            let _ = analyzer.gap(BLOCK);
            let Event::Wave { blocks, .. } = &analyzer.process(&[[0.1; 2]; BLOCK], 0)[0] else {
                panic!("it is asked for");
            };
            assert_eq!(blocks[0].start.frame, (end + 2 * BLOCK) as u64);
            assert_eq!(blocks[0].levels[0].rms_dbfs, Reading::Pending);
            let marks: Vec<_> = blocks.iter().map(|block| block.gap_before).collect();
            assert_eq!(marks.iter().position(|mark| *mark), Some(0));
            assert_eq!(marks.iter().filter(|mark| **mark).count(), 1);
            // Nothing from before the gap is in the first complete one after it.
            let mut newest = Reading::Pending;
            for _ in 1..RATE * 3 / 10 / BLOCK {
                assert_eq!(newest, Reading::Pending);
                let events = analyzer.process(&[[0.1; 2]; BLOCK], 0);
                if let Some(Event::Wave { blocks, .. }) = events.first() {
                    newest = blocks[blocks.len() - 1].levels[0].rms_dbfs;
                }
            }
            let Event::Wave { blocks, .. } = &analyzer.process(&[[0.1; 2]; BLOCK], 0)[0] else {
                panic!("it is asked for");
            };
            let Reading::Valid(rms) = blocks[blocks.len() - 1].levels[0].rms_dbfs else {
                panic!("300 ms are over");
            };
            assert!((rms + 20.0).abs() < 0.01, "{rms}");
        }
    }

    #[test]
    fn the_tour_contains_what_the_views_need() {
        let at = |seconds: f32| sample(0, (seconds * RATE as f32) as usize);
        assert_eq!(at(45.0), [0.0; 2]);
        let loudest = (39 * RATE..43 * RATE)
            .map(|frame| sample(0, frame)[0].abs())
            .fold(0.0, f32::max);
        assert!(loudest > 1.0);
        let music = (0..24 * RATE)
            .step_by(7)
            .map(|frame| sample(0, frame)[0].abs())
            .fold(0.0, f32::max);
        assert!((0.3..1.0).contains(&music), "{music}");
    }

    #[test]
    fn the_worker_ends_with_the_demo() {
        for source in ["demo:silence", "demo:signal"] {
            let waker: Waker = Arc::new(|| {});
            let mut demo = Demo::start(Arc::clone(&waker));
            demo.send(Command::Select(SourceId(source.to_owned())));
            let started = Instant::now();
            // Either it waits for the slow source, or it is busy.
            while !matches!(
                demo.poll(),
                Some(Event::Status(Status::Connecting | Status::Running { .. }))
            ) {
                assert!(started.elapsed() < Duration::from_secs(5));
                std::thread::sleep(Duration::from_millis(1));
            }
            let started = Instant::now();
            drop(demo);
            assert_eq!(Arc::strong_count(&waker), 1, "{source}: it still runs");
            assert!(started.elapsed() < Duration::from_millis(500), "{source}");
        }
    }

    #[test]
    fn the_demo_never_reports_on_a_file() {
        let file = std::env::temp_dir().join(format!("klangbild-demo-{}", std::process::id()));
        std::fs::write(&file, "not audio").unwrap();
        let mut demo = Demo::start(Arc::new(|| {}));
        demo.send(Command::AuditFile {
            id: AuditId(7),
            path: file.clone(),
        });
        let started = Instant::now();
        let answer = loop {
            match demo.poll() {
                Some(Event::Audit(report)) => panic!("invented a report: {report:?}"),
                Some(Event::Status(Status::AuditFailed { id, path, reason })) => {
                    assert_eq!((id, path), (AuditId(7), file.clone()));
                    break reason;
                }
                _ => assert!(started.elapsed() < Duration::from_secs(5), "no answer"),
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        assert!(answer.contains("does not read files"));
        std::fs::remove_file(file).unwrap();
    }

    #[test]
    fn the_demo_has_a_bass_like_the_engine() {
        // The two notes that only this one splits.
        let note =
            |hz: f32, frame: usize| 0.25 * (TAU * hz * (frame % 48_000) as f32 / 48_000.0).sin();
        let tone = |frame: usize| note(46.875, frame % 4096) + note(58.593_75, frame % 4096);
        for mono in [false, true] {
            let mut analyzer = Analyzer::new(1, AnalysisConfig::default(), mono);
            let play = |analyzer: &mut Analyzer, from: usize, to: usize| {
                let mut rows = Vec::new();
                for start in (from..to).step_by(BLOCK) {
                    let samples: Vec<_> = (start..start + BLOCK).map(|it| [tone(it); 2]).collect();
                    for event in analyzer.process(&samples, 0) {
                        match event {
                            Event::Spectrum(row) if row.series == Series::Bass => rows.push(row),
                            _ => {}
                        }
                    }
                }
                rows
            };
            assert!(play(&mut analyzer, 0, 40_960).is_empty(), "nobody asked");
            let bass = |bass: &[Projection]| Demand {
                bass: bass.to_vec(),
                ..Demand::default()
            };
            analyzer.observe(&bass(&[Projection::Side, Projection::Left]));
            let rows = play(&mut analyzer, 40_960, 40_960 + 24_576);
            let centres: Vec<_> = rows.iter().map(|row| row.centre.frame).collect();
            assert_eq!(centres, [0, 1, 2, 3, 4].map(|it| 40_960 + 8192 + it * 2048));
            for row in &rows {
                assert_eq!(
                    (row.hop, row.fft_size, row.gap_before),
                    (2048, 16_384, false)
                );
                let expected = if mono {
                    vec![Projection::Stereo]
                } else {
                    vec![Projection::Left, Projection::Side]
                };
                assert_eq!(
                    row.spectra
                        .iter()
                        .map(|it| it.projection)
                        .collect::<Vec<_>>(),
                    expected
                );
                let levels = &row.spectra[0].stft_db;
                assert_eq!(levels.len(), 103);
                assert!((levels[16] + 12.04).abs() < 0.05 && (levels[20] + 12.04).abs() < 0.05);
                assert!(levels[18] < -80.0, "{}", levels[18]);
                if !mono {
                    assert_eq!(row.spectra[1].stft_db[16], FLOOR_DB);
                }
            }
            // A gap starts it over. Another channel does not.
            let _ = analyzer.gap(BLOCK);
            let from = 40_960 + 24_576 + BLOCK;
            assert!(play(&mut analyzer, from, from + 10_240).is_empty());
            analyzer.observe(&bass(&[Projection::Stereo]));
            let rows = play(&mut analyzer, from + 10_240, from + 18_432);
            let found: Vec<_> = rows
                .iter()
                .map(|it| (it.centre.frame, it.gap_before))
                .collect();
            let from = from as u64 + 8192;
            assert_eq!(found, [(from, true), (from + 2048, false)]);
        }
    }

    #[test]
    fn the_demo_tells_a_loss_once_whatever_is_asked_for_before_that() {
        let all = Demand {
            bass: vec![Projection::Stereo],
            wave: true,
            ..Demand::default()
        };
        let none = Demand {
            spectra: Vec::new(),
            ..Demand::default()
        };
        for (off_before, off_after) in [(false, true), (true, false), (true, true)] {
            let mut analyzer = Analyzer::new(1, AnalysisConfig::default(), false);
            let mut marks = [0; 3];
            let mut play = |analyzer: &mut Analyzer, blocks: usize| {
                for _ in 0..blocks {
                    for event in analyzer.process(&[[0.1; 2]; BLOCK], 0) {
                        match event {
                            Event::Spectrum(row) if row.gap_before => {
                                marks[usize::from(row.series == Series::Bass)] += 1;
                            }
                            Event::Wave { blocks, .. } => {
                                marks[2] += blocks.iter().filter(|it| it.gap_before).count();
                            }
                            _ => {}
                        }
                    }
                }
            };
            analyzer.observe(&all);
            play(&mut analyzer, 100);
            if off_before {
                analyzer.observe(&none);
            }
            analyzer.reset_meters();
            let _ = analyzer.gap(BLOCK);
            analyzer.reset_meters();
            if off_after {
                analyzer.observe(&none);
            }
            analyzer.configure(AnalysisConfig {
                fft_size: 8192,
                ..AnalysisConfig::default()
            });
            play(&mut analyzer, 3);
            analyzer.observe(&all);
            play(&mut analyzer, 100);
            assert_eq!(marks, [1; 3], "{off_before} {off_after}");
        }
    }

    #[test]
    fn the_input_on_screen_is_what_a_reference_of_the_same_samples_would_be() {
        use crate::{
            app::tests::Bench,
            cursor::tests::{named, tabs},
        };
        for (projection, mono) in [
            (Projection::Stereo, false),
            (Projection::Side, false),
            (Projection::Side, true),
        ] {
            let mut bench = Bench::new("same-profile");
            bench.arrange(serde_json::json!({ "windows": [
                { "number": 1, "root": tabs("spectrum") }
            ] }));
            let channels = if mono {
                Channels::Mono
            } else {
                Channels::Stereo
            };
            bench.feed(vec![named("Deck", 1, channels)]);
            let mut analyzer = Analyzer::new(1, AnalysisConfig::default(), mono);
            analyzer.observe(&Demand {
                spectra: vec![projection],
                bands: vec![projection],
                ..Demand::default()
            });
            analyzer.capture(ProfileId(1), projection);
            let mut result = None;
            let mut phase = 0.0;
            for block in 0..RATE * PROFILE_SECONDS as usize / BLOCK {
                let frames = [(); BLOCK].map(|()| {
                    // It rises in pitch, so that every row differs.
                    phase += TAU * (100.0 + block as f32) / RATE as f32;
                    let right = if mono {
                        phase.sin()
                    } else {
                        (0.7 * phase).cos()
                    };
                    [0.4 * phase.sin(), 0.4 * right]
                });
                let mut events = analyzer.process(&frames, 0);
                if let Some(at) = events.iter().position(|event| {
                    matches!(
                        event,
                        Event::Profile {
                            state: ProfileState::Done(_),
                            ..
                        }
                    )
                }) {
                    result = Some(events.remove(at));
                }
                bench.feed(events);
            }
            let Some(Event::Profile {
                state: ProfileState::Done(profile),
                ..
            }) = result
            else {
                panic!("{result:?}");
            };
            assert_eq!((profile.rows, profile.active_rows), (700, 700));
            let feed = bench.feed_lock();
            let signal = feed.live.now();
            let past = signal.past(projection, signal.timeline.end()).unwrap();
            for (a, b) in past.mean.iter().zip(profile.mean) {
                assert!((a - b).abs() <= b * 1e-12, "{a} {b}");
            }
            assert_eq!((past.seconds * 48_000.0) as u64, profile.frames);
        }
    }

    /// A tone of 1500 Hz with another amplitude from time to time, played into a comparison.
    struct Played {
        bench: crate::app::tests::Bench,
        panel: crate::layout::PanelId,
        analyzer: Analyzer,
        samples: Vec<f32>,
    }

    /// The band that the tone is in.
    const TONE: usize = 17;

    impl Played {
        fn new(name: &str) -> Self {
            use crate::cursor::tests::{named, panel};
            let mut bench = crate::app::tests::Bench::new(name);
            bench.ctx.enable_accesskit();
            let settings = serde_json::json!({ "compare": true });
            bench.arrange(serde_json::json!({ "windows": [{ "number": 1, "root": {
                "tabs": [{ "kind": "spectrum", "settings": settings }], "active": 0
            } }] }));
            bench.feed(vec![named("Deck", 1, Channels::Stereo)]);
            let panel = panel(&bench, crate::layout::MAIN, 0);
            let mut analyzer = Analyzer::new(1, AnalysisConfig::default(), false);
            analyzer.observe(&bench.feed_lock().observed().unwrap().clone());
            Self {
                bench,
                panel,
                analyzer,
                samples: Vec::new(),
            }
        }

        /// Plays up to a frame. Returns what the engine says instead of telling it.
        fn events(&mut self, until: usize, amplitude: impl Fn(usize) -> f32) -> Vec<Event> {
            let mut events = Vec::new();
            while self.samples.len() < until {
                let from = self.samples.len();
                let frames: [_; BLOCK] = std::array::from_fn(|index| {
                    let at = from + index;
                    let phase = (at % 32) as f32 * TAU / 32.0;
                    [amplitude(at) * phase.sin(); 2]
                });
                self.samples.extend(frames.iter().map(|it| it[0]));
                events.extend(self.analyzer.process(&frames, 0));
            }
            events
        }

        fn play(&mut self, until: usize, amplitude: impl Fn(usize) -> f32) {
            let events = self.events(until, amplitude);
            self.bench.feed(events);
        }

        /// Switches the comparison, as the user does.
        fn switch(&mut self) {
            let compare = crate::action::Action::Compare;
            self.bench
                .run(crate::command::Command::On(self.panel, compare));
            let demand = self.bench.feed_lock().observed().unwrap().clone();
            self.analyzer.observe(&demand);
        }

        fn point(&mut self, frame: Option<usize>) {
            let era = crate::time::Era {
                engine: 0,
                epoch: 1,
            };
            self.bench.app.cursor = Some(crate::cursor::Cursor {
                pass: None,
                panel: self.panel,
                window: crate::layout::MAIN,
                linked: true,
                moment: frame.map(|frame| crate::time::Moment {
                    era,
                    frame: frame as u64,
                }),
                hz: Some([1500.0; 2]),
                by_key: true,
                found: Default::default(),
            });
        }

        /// What the panel says at a moment, and what screen readers hear.
        fn read(&mut self, frame: Option<usize>) -> String {
            self.point(frame);
            self.bench.pass(crate::layout::MAIN, Vec::new());
            let (shapes, _) = self.bench.pass(crate::layout::MAIN, Vec::new());
            let mut all: Vec<_> = crate::cursor::tests::texts(&shapes)
                .into_iter()
                .map(str::to_owned)
                .collect();
            let spoken = self.bench.spoken.iter();
            all.extend(spoken.flat_map(|it| [it.0.clone(), it.1.clone()]));
            all.join("|").replace('\u{a0}', " ")
        }

        /// The level of the tone from its samples in a time in which it does not change.
        fn steady(&self, range: std::ops::Range<usize>) -> f64 {
            let squares = self.samples[range.clone()].iter();
            let sum: f64 = squares.map(|it| f64::from(*it).powi(2)).sum();
            10.0 * (sum / range.len() as f64).log10()
        }

        /// The mean of all whole windows from one frame up to another, by the definition of the
        /// transform and from nothing but the samples.
        fn windows(&self, from: usize, to: usize) -> f64 {
            const N: usize = 8192;
            let turn = std::f64::consts::TAU / N as f64;
            let window: Vec<f64> = (0..N)
                .map(|n| 0.5 - 0.5 * (turn * n as f64).cos())
                .collect();
            let squares: f64 = window.iter().map(|it| it * it).sum();
            // 1269.9 to 1600 Hz. An attack is in all of them.
            let bins = 217..=273;
            let waves: Vec<Vec<(f64, f64)>> = bins
                .map(|bin| {
                    (0..N)
                        .map(|n| (turn * (bin * n % N) as f64).sin_cos())
                        .collect()
                })
                .collect();
            let mut powers = Vec::new();
            let mut start = from;
            while start + N <= to {
                let part = &self.samples[start..start + N];
                let power = waves.iter().map(|wave| {
                    let mut sum = (0.0, 0.0);
                    for ((sample, window), (sin, cos)) in part.iter().zip(&window).zip(wave) {
                        sum.0 += f64::from(*sample) * window * cos;
                        sum.1 += f64::from(*sample) * window * sin;
                    }
                    2.0 * (sum.0 * sum.0 + sum.1 * sum.1) / (N as f64 * squares)
                });
                powers.push(power.sum::<f64>());
                start += 2048;
            }
            10.0 * (powers.iter().sum::<f64>() / powers.len() as f64).log10()
        }

        /// The level and the time that the panel has at a moment.
        fn past(&self, frame: Option<usize>) -> (f64, f64) {
            let feed = self.bench.feed_lock();
            let panels: Vec<_> = self.bench.app.workspace.panels().collect();
            let panel = panels.iter().find(|it| it.id == self.panel).unwrap();
            let cursor = self.bench.app.cursor.filter(|_| frame.is_some());
            let past = crate::panels::compare::tests::past(panel, &feed.live, cursor.as_ref());
            (10.0 * past.mean[TONE].log10(), past.seconds)
        }
    }

    fn close(actual: f64, expected: f64) {
        assert!(
            (actual - expected).abs() < 0.02,
            "{actual} is not {expected}"
        );
    }

    #[test]
    fn a_compared_time_is_one_run_without_a_hole() {
        const S: usize = RATE;
        for how in ["switched", "queue", "both"] {
            let mut played = Played::new("one-run");
            played.play(5 * S, |_| 0.5);
            let first = played.samples.len();
            if how == "queue" {
                // Full, but nothing was lost of the audio, so nobody calls it a loss.
                let mut events = played.events(15 * S, |_| 0.5);
                let quiet = played.samples.len();
                events.extend(played.events(quiet + 8192, |_| 0.005));
                events.retain(|event| !matches!(event, Event::Bands(_)));
                played.bench.feed(events);
            } else {
                played.switch();
                played.play(15 * S, |_| 0.5);
                played.switch();
            }
            let border = (15 * S).next_multiple_of(BLOCK);
            // Not enough of the new run yet, whatever there was before it.
            played.play(border + S / 2, |_| 0.005);
            let shown = played.read(None);
            let told = shown.contains(" of 20 steps") && !shown.contains("input \u{2212}");
            assert!(told, "{how}: {shown}");
            if how == "both" {
                let mut events = played.events(border + 3 * S, |_| 0.005);
                events.retain(|event| !matches!(event, Event::Bands(_)));
                played.bench.feed(events);
            }
            let start = played.samples.len();
            played.play(start + 5 * S, |_| 0.005);
            let shown = played.read(None);
            assert!(shown.contains("input \u{2212}49.0 dB"), "{how}: {shown}");
            let (level, seconds) = played.past(None);
            close(level, played.steady(border..played.samples.len()));
            // As long as the run, which lost less than a window and a step at both ends.
            let since = if how == "both" { start } else { border };
            let whole = (played.samples.len() - since) as f64 / S as f64;
            let slack = if how == "switched" { 0.05 } else { 0.18 };
            assert!((whole - seconds).abs() < slack, "{how}: {whole} {seconds}");

            // What was measured before is still there to look back at.
            played.bench.act(crate::action::Action::Freeze);
            let shown = played.read(Some(first));
            assert!(shown.contains("input \u{2212}9.0 dB"), "{how}: {shown}");
            let (level, seconds) = played.past(Some(first));
            close(level, played.steady(0..first));
            assert!(seconds > 4.9 && seconds <= 5.01, "{how}: {seconds}");
            // And in between there is nothing.
            let shown = played.read(Some(10 * S));
            assert!(
                shown.contains("was not compared at this moment"),
                "{how}: {shown}"
            );
        }
    }

    #[test]
    fn nothing_after_the_chosen_moment_is_in_what_is_before_it() {
        const S: usize = RATE;
        // Somewhere between all grids.
        let attack = 98_401 + 3 * S;
        let mut played = Played::new("attack");
        let loud = move |at: usize| if at < attack { 0.005 } else { 0.5 };
        played.play(attack + 2 * S, loud);
        let end = played.samples.len();
        let before = |played: &Played, moment: usize| played.steady(0..moment);
        // It runs. Its end is the end of the audio, up to which the last whole window reaches.
        let (level, seconds) = played.past(None);
        close(level, played.windows(0, end));
        assert!(end as f64 / S as f64 - seconds < 2048.0 / S as f64);

        for frozen in [false, true] {
            if frozen {
                played.bench.act(crate::action::Action::Freeze);
                let (level, _) = played.past(None);
                close(level, played.windows(0, end));
                let shown = played.read(None);
                assert!(shown.contains("7.0 s before the freeze"), "{shown}");
                assert!(!shown.contains(" 0.00 s"), "{shown}");
            }
            for moment in [
                attack - 9000,
                attack - 4096,
                attack - 97,
                attack - 1,
                attack,
            ] {
                let shown = played.read(Some(moment));
                assert!(shown.contains("input \u{2212}49.0 dB"), "{moment}: {shown}");
                let (level, seconds) = played.past(Some(moment));
                close(level, before(&played, moment));
                let named = format!(
                    "{} s before the cursor",
                    crate::widgets::number(seconds as f32, 1)
                );
                assert!(shown.contains(&named), "{named}: {shown}");
                let whole = moment as f64 / S as f64;
                assert!(
                    (0.0..2048.5 / S as f64).contains(&(whole - seconds)),
                    "{whole} {seconds}"
                );
            }
            // After it, whole windows count that end there at the latest.
            for later in [500, 3000, 9000, 40_000] {
                let moment = attack + later;
                played.point(Some(moment));
                close(played.past(Some(moment)).0, played.windows(0, moment));
            }
        }
        // The same for a frozen picture whose right edge is moved to before the attack.
        for edge in [attack - 2000, attack - 1] {
            let mut feed = played.bench.feed_lock();
            feed.live.look_at(edge as f64, 1000.0);
            drop(feed);
            let shown = played.read(None);
            assert!(shown.contains("input \u{2212}49.0 dB"), "{edge}: {shown}");
            assert!(shown.contains("s before this moment"), "{edge}: {shown}");
            close(played.past(None).0, before(&played, edge));
        }
    }

    #[test]
    fn mean_and_maximum_of_the_graph_never_reach_over_rows_that_are_missing() {
        const S: usize = RATE;
        for holes in [1, 3, 200] {
            let mut played = Played::new("graph-hole");
            played.switch();
            let max = |view: &mut crate::settings::Graph| (view.mean, view.max) = (true, true);
            played.bench.app.edit_graph(played.panel, max);
            played.bench.settle();
            played.play(3 * S, |_| 0.5);
            let before = played.read(None);
            assert!(before.contains("mean \u{2212}6.0 dB"), "{before}");
            // A full queue drops rows without a loss of audio, so no row tells of one.
            let mut left = holes;
            let mut events = played.events(3 * S + 250 * 512, |_| 0.5);
            events.retain(|event| {
                let is_row = matches!(event, Event::Spectrum(_));
                let is_dropped = is_row && left > 0;
                left -= usize::from(is_dropped);
                !is_dropped
            });
            let from = events.len().saturating_sub(1);
            assert!(from > 0);
            // Right after the hole there is too little for either.
            let mut rows = 0;
            events.retain(|event| {
                rows += usize::from(matches!(event, Event::Spectrum(_)));
                rows <= 20
            });
            played.bench.feed(events);
            let shown = played.read(None);
            assert!(shown.contains("mean not ready"), "{holes}: {shown}");
            assert!(shown.contains("max not ready"), "{holes}: {shown}");
        }
    }

    #[test]
    fn mean_and_maximum_of_the_graph_hold_nothing_after_the_cursor() {
        const S: usize = RATE;
        let attack = 98_401 + S;
        let mut played = Played::new("graph-attack");
        played.switch();
        let max = |view: &mut crate::settings::Graph| (view.mean, view.max) = (true, true);
        played.bench.app.edit_graph(played.panel, max);
        played.bench.settle();
        played.play(
            attack + 2 * S,
            move |at| if at < attack { 0.005 } else { 0.5 },
        );
        let size = played.bench.feed_lock().live.now().bins() * 2 - 2;
        // The level of the tone in one window, from nothing but the samples.
        let level = |played: &Played, from: usize| {
            let turn = std::f64::consts::TAU / size as f64;
            let (mut sum, mut weight) = ((0.0, 0.0), 0.0);
            for (n, sample) in played.samples[from..from + size].iter().enumerate() {
                let window = 0.5 - 0.5 * (turn * n as f64).cos();
                let (sin, cos) = (std::f64::consts::TAU * n as f64 / 32.0).sin_cos();
                sum.0 += f64::from(*sample) * window * cos;
                sum.1 += f64::from(*sample) * window * sin;
                weight += window;
            }
            4.0 * (sum.0 * sum.0 + sum.1 * sum.1) / (weight * weight)
        };
        // All windows of a time whose last sample is before a moment.
        let expected = |played: &Played, moment: usize, seconds: f64| {
            let last = (moment - size) / 512;
            let count = (seconds * S as f64 / 512.0).ceil() as usize;
            let powers = (last + 1 - count..=last).map(|row| level(played, row * 512));
            powers.collect::<Vec<_>>()
        };
        let db = |power: f64| crate::widgets::number(10.0 * power.log10() as f32, 1);
        for frozen in [false, true] {
            if frozen {
                played.bench.act(crate::action::Action::Freeze);
            }
            for moment in [
                attack - 700,
                attack - 1,
                attack,
                attack + 700,
                attack + 9000,
            ] {
                let shown = played.read(Some(moment));
                let mean = expected(&played, moment, 0.5);
                let mean = db(mean.iter().sum::<f64>() / mean.len() as f64);
                let max = db(expected(&played, moment, 1.0)
                    .into_iter()
                    .fold(0.0, f64::max));
                assert!(
                    shown.contains(&format!("mean {mean} dB")),
                    "{moment} {mean}: {shown}"
                );
                assert!(
                    shown.contains(&format!("max {max} dB")),
                    "{moment} {max}: {shown}"
                );
                if moment <= attack {
                    assert_eq!((&*mean, &*max), ("\u{2212}46.0", "\u{2212}46.0"));
                }
            }
        }
        // A picture that is held at an earlier edge ends there in the same way.
        played
            .bench
            .feed_lock()
            .live
            .look_at(attack as f64 - 1.0, 1000.0);
        let shown = played.read(None);
        assert!(shown.contains("max \u{2212}46.0 dB"), "{shown}");
    }
}
