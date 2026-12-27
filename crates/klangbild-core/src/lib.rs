//! Contract between the analysis engine and the user interface.
//!
//! Definitions, units and tolerances live in `docs/research/signal.md`.

use std::{path::PathBuf, sync::Arc};

/// Lower display limit for spectral levels, in dB.
pub const FLOOR_DB: f32 = -110.0;
/// Rows in the Mel pseudo-spectrogram.
pub const MEL_BANDS: usize = 80;
/// Lower edges in Hz of the stereo width bands; the last one ends at Nyquist.
pub const WIDTH_BAND_EDGES: [f32; 6] = [20.0, 125.0, 500.0, 1000.0, 4000.0, 8000.0];

/// A measurement that may not exist or may not be fully trustworthy.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Reading<T> {
    /// Not enough signal yet.
    #[default]
    Pending,
    /// Undefined for this signal or format.
    Unavailable,
    Valid(T),
    /// Computed, but not validated for this sample rate or layout.
    Provisional(T),
    /// Computed over a stretch with missing or invalid samples.
    Partial(T),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SourceKind {
    Output,
    Input,
    Application,
}

/// Connection-time identity. Not a durable preference.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SourceId(pub String);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceInfo {
    pub id: SourceId,
    pub kind: SourceKind,
    pub label: String,
    pub is_default: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channels {
    Mono,
    Stereo,
    /// Per-channel file audits only; stereo views are unavailable.
    Other(u16),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Format {
    pub sample_rate: u32,
    pub channels: Channels,
}

/// `epoch` changes whenever the source or format changes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stamp {
    pub epoch: u64,
    pub frame: u64,
}

/// What a spectrum is taken from.
///
/// Mid is `(L + R) / √2` and side `(L − R) / √2`, applied before levels are
/// taken. Together they hold the power of left and right. The same signal in both
/// channels is therefore 3.01 dB higher in mid than in each of them and absent in
/// side, and a signal in one channel is 3.01 dB lower in both.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Projection {
    /// Mean power of the channels, not the spectrum of their sum, so sound out
    /// of phase stays. For a mono source that is its only channel.
    #[default]
    Stereo,
    Left,
    Right,
    Mid,
    Side,
}

impl Projection {
    pub const ALL: [Self; 5] = [Self::Stereo, Self::Left, Self::Right, Self::Mid, Self::Side];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Edge {
    Rising,
    Falling,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TriggerMode {
    Auto,
    Normal,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AnalysisConfig {
    /// Power of two.
    pub fft_size: usize,
    pub hop: usize,
    pub scope_ms: f32,
    /// 0 is left or mono, 1 is right.
    pub trigger_channel: usize,
    pub trigger_edge: Edge,
    pub trigger_level: f32,
    pub trigger_mode: TriggerMode,
}

impl Default for AnalysisConfig {
    fn default() -> Self {
        Self {
            fft_size: 2048,
            hop: 512,
            scope_ms: 20.0,
            trigger_channel: 0,
            trigger_edge: Edge::Rising,
            trigger_level: 0.0,
            trigger_mode: TriggerMode::Auto,
        }
    }
}

/// Names one audit request. The caller chooses a fresh one for every
/// [`Command::AuditFile`] and gets it back unchanged with every event of that
/// audit, so that a retry of a path is never answered by the request before it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct AuditId(pub u64);

#[derive(Clone, Debug)]
pub enum Command {
    /// Follow the default output, including later default changes.
    FollowDefaultOutput,
    Select(SourceId),
    /// Audit a whole file. Progress and the result arrive as events. An audit
    /// that a newer command ends has no result.
    AuditFile {
        id: AuditId,
        path: PathBuf,
    },
    Stop,
    ResetMeters,
    Configure(AnalysisConfig),
    /// The spectra to publish from now on, instead of only
    /// [`Projection::Stereo`]. Each one is computed once, however often it is
    /// named. Without any the rows go on empty, so that the time axis has no
    /// hole. Holds for every later source. All other events are not affected.
    Observe(Vec<Projection>),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Status {
    Idle,
    Connecting,
    Running {
        label: String,
        format: Format,
        /// The source actually captured, as listed in [`Event::Sources`]; when
        /// following the default output, the output it resolved to.
        source: SourceId,
        /// The epoch of every stamp that belongs to this run.
        epoch: u64,
    },
    /// The source went away. Never silently replaced by another one.
    Lost {
        label: String,
    },
    Auditing {
        id: AuditId,
        path: PathBuf,
        progress: Option<f32>,
    },
    /// The audit of `path` ended without a report. Capture is not affected.
    AuditFailed {
        id: AuditId,
        path: PathBuf,
        reason: String,
    },
    /// A capture problem.
    Error(String),
}

/// The levels of one [`Projection`].
#[derive(Clone, Debug)]
pub struct Spectrum {
    pub projection: Projection,
    /// `fft_size / 2 + 1` tone levels in dBFS, bin `k` at `k * rate / fft_size`.
    pub stft_db: Arc<[f32]>,
    /// `MEL_BANDS` integrated band powers in dB. Not comparable to tone dBFS.
    pub mel_db: Arc<[f32]>,
}

/// One spectrogram column in time.
#[derive(Clone, Debug)]
pub struct SpectrumRow {
    pub centre: Stamp,
    pub sample_rate: u32,
    pub hop: usize,
    /// Samples were lost since the previous row.
    pub gap_before: bool,
    /// All of the same samples: one for each projection asked for, in the order of
    /// [`Projection::ALL`]. A mono source has nothing but [`Projection::Stereo`]
    /// and answers every request with it. Empty if none was asked for.
    pub spectra: Vec<Spectrum>,
    /// For each Mel band, whether any FFT bin falls inside it. Where none does
    /// there is no data: its `mel_db` entry is not a level and not silence.
    pub mel_supported: Arc<[bool]>,
}

#[derive(Clone, Debug)]
pub struct ScopeFrame {
    pub start: Stamp,
    pub sample_rate: u32,
    /// Position in `samples` of the trigger; `None` when free-running.
    pub trigger: Option<f64>,
    /// Left and right; both equal for mono.
    pub samples: Arc<[[f32; 2]]>,
}

#[derive(Clone, Debug)]
pub struct StereoFrame {
    pub end: Stamp,
    /// `[side, mid]`, each divided by sqrt(2). Oldest first, at most 2048.
    pub points: Arc<[[f32; 2]]>,
    /// -1 to +1.
    pub correlation: Reading<f32>,
    /// Side-energy fraction 0 to 1 for each of `WIDTH_BAND_EDGES`.
    pub width: [Reading<f32>; 6],
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ChannelMeter {
    /// Trailing 100 ms.
    pub peak_dbfs: f32,
    pub max_peak_dbfs: f32,
    pub true_peak_dbtp: Reading<f32>,
    pub rail_hits: u64,
    pub longest_rail_run: u64,
    pub overs: u64,
    pub dc_offset: Reading<f32>,
    /// Quiet-block RMS. Not equipment self-noise.
    pub quiet_rms_dbfs: Reading<f32>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Loudness {
    pub momentary: Reading<f32>,
    pub short_term: Reading<f32>,
    pub integrated: Reading<f32>,
}

#[derive(Clone, Debug, Default)]
pub struct Meters {
    pub end: Stamp,
    pub channels: Vec<ChannelMeter>,
    pub loudness: Loudness,
    pub dropped_frames: u64,
    /// True peak and loudness are not validated for this sample rate. They say
    /// so as [`Reading::Provisional`], but a reading that is also
    /// [`Reading::Partial`] can only carry this here.
    pub unvalidated: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Bandwidth {
    pub energy_99_hz: f32,
    /// Heuristic. Does not prove a lossy source.
    pub possible_edge_hz: Option<f32>,
    pub edge_drop_db: Option<f32>,
}

#[derive(Clone, Debug)]
pub struct AuditReport {
    pub id: AuditId,
    pub path: PathBuf,
    pub format: Format,
    pub frames: u64,
    /// Decoding errors or gaps occurred; whole-file readings are partial.
    pub incomplete: bool,
    pub meters: Meters,
    pub bandwidth: Reading<Bandwidth>,
}

#[derive(Clone, Debug)]
pub enum Event {
    Sources(Vec<SourceInfo>),
    Status(Status),
    Spectrum(SpectrumRow),
    Scope(ScopeFrame),
    Stereo(StereoFrame),
    Meters(Meters),
    Audit(AuditReport),
}

/// Called off the UI thread when events are ready; must be cheap.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// Implemented by the live engine and by the demo source. Neither call blocks.
pub trait Engine: Send {
    fn send(&mut self, command: Command);
    /// Next pending event, oldest first.
    fn poll(&mut self) -> Option<Event>;
}
