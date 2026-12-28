//! Contract between the analysis engine and the user interface.
//!
//! Definitions, units and tolerances live in `docs/research/signal.md`.

use std::{path::PathBuf, sync::Arc};

mod profile;

pub use profile::*;

/// Lower display limit for spectral levels, in dB.
pub const FLOOR_DB: f32 = -110.0;
/// Rows in the Mel pseudo-spectrogram.
pub const MEL_BANDS: usize = 80;
/// Lower edges in Hz of the stereo width bands; the last one ends at Nyquist.
pub const WIDTH_BAND_EDGES: [f32; 6] = [20.0, 125.0, 500.0, 1000.0, 4000.0, 8000.0];
/// Samples in a whole [`WaveBlock`].
pub const WAVE_BLOCK: usize = 32;

/// Samples behind each row of [`Series::Bass`], from one row to the next, and the
/// highest frequency in it.
pub const BASS_FFT_SIZE: usize = 16_384;
pub const BASS_HOP: usize = 2_048;
pub const BASS_TOP_HZ: usize = 300;

/// Bins of a row of [`Series::Bass`]: from 0 Hz to the last one that is not above
/// [`BASS_TOP_HZ`] or Nyquist.
pub fn bass_bins(sample_rate: u32) -> usize {
    let last = BASS_TOP_HZ * BASS_FFT_SIZE / sample_rate.max(1) as usize;
    last.min(BASS_FFT_SIZE / 2) + 1
}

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

/// Which analysis a [`SpectrumRow`] is from. Each has its own steps in time and
/// frequency, its own gaps and its own delay, so their rows are never part of one
/// history or one picture.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Series {
    /// All frequencies, with the size and hop of [`AnalysisConfig`].
    #[default]
    Main,
    /// Up to [`BASS_TOP_HZ`] with [`BASS_FFT_SIZE`] and [`BASS_HOP`], whatever the
    /// configuration says. Finer in frequency than the main one, but each row takes
    /// more time in: its level is spread over `BASS_FFT_SIZE` samples, and it comes
    /// half as many after its centre.
    Bass,
}

/// What is published besides readings that cost next to nothing. The union of
/// what all views need.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Demand {
    /// Each one is computed once, however often it is named. Without any the
    /// rows go on empty, so that the time axis has no hole.
    pub spectra: Vec<Projection>,
    /// The same for rows of [`Series::Bass`]. Without any there are no such rows and
    /// nothing is computed for them.
    pub bass: Vec<Projection>,
    /// The same for [`Event::Bands`].
    pub bands: Vec<Projection>,
    /// Whether to publish [`Event::Wave`].
    pub wave: bool,
    /// Whether to estimate attacks from the next contiguous input. Off by default.
    pub attacks: bool,
}

impl Default for Demand {
    fn default() -> Self {
        Self {
            spectra: vec![Projection::Stereo],
            bass: Vec::new(),
            bands: Vec::new(),
            wave: false,
            attacks: false,
        }
    }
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
    /// What to publish from now on, instead of [`Demand::default`]. Holds for
    /// every later source. All other events are not affected.
    Observe(Demand),
    /// Measure a [`Profile`]. There is one such job at a time: a newer one ends the
    /// one before it without a result. Nothing else is affected, neither by a live
    /// nor by a file job.
    CaptureProfile {
        id: ProfileId,
        from: ProfileSource,
        /// A mono source answers every request with [`Projection::Stereo`].
        projection: Projection,
    },
    /// End a job early. With `keep` its result is what was measured until then,
    /// without there is none. Does nothing to any other job.
    EndProfile {
        id: ProfileId,
        keep: bool,
    },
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
    /// Tone levels in dBFS from 0 Hz on, bin `k` at `k * rate / fft_size`. The main
    /// series has `fft_size / 2 + 1` of them, the bass [`bass_bins`].
    pub stft_db: Arc<[f32]>,
    /// `MEL_BANDS` integrated band powers in dB. Not comparable to tone dBFS. Empty
    /// for the bass.
    pub mel_db: Arc<[f32]>,
}

/// One spectrogram column in time.
#[derive(Clone, Debug)]
pub struct SpectrumRow {
    pub series: Series,
    /// The middle of the `fft_size` samples that the row is taken from. All of them
    /// are of one source without a loss, so the first row comes that many after the
    /// start, after a loss, or after the series was asked for.
    pub centre: Stamp,
    pub sample_rate: u32,
    pub fft_size: usize,
    pub hop: usize,
    /// Samples were lost since the previous row of this series, whatever was asked for
    /// in between. For its first row in a session: since it was asked for.
    pub gap_before: bool,
    /// All of the same samples: one for each projection asked for, in the order of
    /// [`Projection::ALL`]. A mono source has nothing but [`Projection::Stereo`]
    /// and answers every request with it. Empty if none was asked for.
    pub spectra: Vec<Spectrum>,
    /// For each Mel band, whether any FFT bin falls inside it. Where none does
    /// there is no data: its `mel_db` entry is not a level and not silence. Empty for
    /// the bass.
    pub mel_supported: Arc<[bool]>,
}

/// What one channel did during a [`WaveBlock`].
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WaveLevel {
    /// Lowest and highest sample; 1 is full scale. Zero is only between them if
    /// the signal was there.
    pub min: f32,
    pub max: f32,
    /// `10 log10(Σx² / W)` over the `W = round(0.3 · rate)` samples up to the
    /// end of the block, DC included and without the 3.01 dB that some meters
    /// add for sines. Silence is −∞. Pending until there are `W` samples without
    /// a loss since the start of this computation.
    pub rms_dbfs: Reading<f32>,
}

/// A few samples in a row, reduced without losing a peak.
///
/// Blocks end at multiples of [`WAVE_BLOCK`], counted from sample 0 of the epoch.
/// Only a loss, or the start of this computation, makes one shorter. So no block
/// ever spans a loss, and it does not matter how the input was split.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WaveBlock {
    pub start: Stamp,
    /// How many samples it stands for, from `start` on. At least one.
    pub frames: u32,
    /// Samples were lost since the block before it, whatever was asked for in
    /// between. Where a block does not begin at the end of that one and this is not
    /// set, there was only no publication.
    pub gap_before: bool,
    /// Left, right, mid and side. The last two are computed from the samples as
    /// in [`Projection`], never from the extremes of left and right. They can
    /// exceed 1 without a sample above full scale, so only left and right say
    /// something about clipping. All four of a mono source are its only channel.
    pub levels: [WaveLevel; 4],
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
    /// Nothing in the file says how long it should be, so nobody can tell whether its end is
    /// missing. That is usual for some formats and no fault.
    pub open_end: bool,
    pub meters: Meters,
    pub bandwidth: Reading<Bandwidth>,
}

/// Sparse attack-stream publications. An estimate is neither a beat nor a sample-exact onset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttackKind {
    /// Start of a completed energy block, not when it was published.
    Estimate,
    /// Audio was interrupted. The stamp is the analysis watermark, not a located gap.
    LossPending,
    /// First possible sample after a newly located audio discontinuity.
    Gap,
    /// First possible sample beyond a discontinuity already announced as `LossPending`.
    Resumed,
}

/// In order within a source epoch. Status still owns source/format changes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AttackEvent {
    pub at: Stamp,
    pub kind: AttackKind,
    /// The attack FIFO evicted one or more preceding publications, even if this is the
    /// first report read for the epoch. This alone does not mean PCM was lost.
    pub missed_before: bool,
    /// An actual audio discontinuity notice was among those evicted; invalidate phase
    /// conservatively. Any located gap or resume carried by this event still applies.
    pub audio_loss_before: bool,
}

impl AttackEvent {
    pub fn new(at: Stamp, kind: AttackKind) -> Self {
        Self {
            at,
            kind,
            missed_before: false,
            audio_loss_before: false,
        }
    }
}

#[derive(Clone, Debug)]
pub enum Event {
    Sources(Vec<SourceInfo>),
    Status(Status),
    Spectrum(SpectrumRow),
    /// Blocks in order of time, about 512 samples at once.
    Wave {
        sample_rate: u32,
        blocks: Arc<[WaveBlock]>,
    },
    Scope(ScopeFrame),
    Stereo(StereoFrame),
    Meters(Meters),
    Audit(AuditReport),
    Bands(BandRow),
    Attack(AttackEvent),
    Profile {
        id: ProfileId,
        state: ProfileState,
    },
}

/// Called off the UI thread when events are ready; must be cheap.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// Implemented by the live engine and by the demo source. Neither call blocks.
pub trait Engine: Send {
    fn send(&mut self, command: Command);
    /// Next pending event, oldest first.
    fn poll(&mut self) -> Option<Event>;
}
