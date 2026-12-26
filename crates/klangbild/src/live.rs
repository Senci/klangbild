//! Latest data from the engine, ready to draw.

use std::{
    collections::VecDeque,
    ops::Range,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::Receiver,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use eframe::egui::{Context, ViewportId};
use klangbild_core::{
    AnalysisConfig, AuditId, AuditReport, ChannelMeter, Channels, Command, Engine, Event, Format,
    MEL_BANDS, Meters, ScopeFrame, SourceId, SourceInfo, SpectrumRow, Stamp, Status, StereoFrame,
    Waker,
};

use crate::{
    time::{Era, Moment, Timeline},
    widgets::number,
};

/// Rows kept per spectrogram, about 43 s at 48 kHz.
pub const HISTORY: usize = 4096;
/// Calibrated range of stored levels, independent of what a panel displays.
pub const STORED_DB: (f32, f32) = (-110.0, 20.0);
/// Rows the display stays behind, so that uneven delivery does not make scrolling stutter.
const LAG: f64 = 3.0;

/// Stored for time without data.
pub const MISSING: u16 = 0;
/// Stored for bins that never have data. All other values are levels.
pub const UNSUPPORTED: u16 = 1;

/// Ring of quantized rows. The GPU texture has the same layout, so uploads are plain slices.
#[derive(Clone)]
pub struct Ring {
    bins: usize,
    data: Vec<u16>,
    /// Rows ever written.
    total: u64,
    /// Changes when the row format does; the texture must then be recreated.
    pub generation: u32,
}

impl Ring {
    pub fn new(bins: usize, generation: u32) -> Self {
        Self {
            bins,
            data: vec![0; bins * HISTORY],
            total: 0,
            generation,
        }
    }

    pub fn bins(&self) -> usize {
        self.bins
    }

    pub fn total(&self) -> u64 {
        self.total
    }

    pub fn rows(&self, slots: &Range<usize>) -> &[u16] {
        &self.data[slots.start * self.bins..slots.end * self.bins]
    }

    pub fn push(&mut self, levels: &[f32]) {
        let slot = slot(self.total);
        let row = &mut self.data[slot * self.bins..][..self.bins];
        for (stored, level) in row.iter_mut().zip(levels) {
            *stored = quantize(*level);
        }
        self.total += 1;
    }

    /// Like [`Self::push`], for a row in which some bins never have data.
    pub fn push_supported(&mut self, levels: &[f32], supported: &[bool]) {
        self.push(levels);
        let slot = slot(self.total - 1);
        let row = &mut self.data[slot * self.bins..][..self.bins];
        for (stored, supported) in row.iter_mut().zip(supported) {
            if !supported {
                *stored = UNSUPPORTED;
            }
        }
    }

    /// Empty rows keep missing time visible instead of closing the gap.
    pub fn push_gap(&mut self, rows: u64) {
        for _ in 0..rows.min(HISTORY as u64) {
            let slot = slot(self.total);
            self.data[slot * self.bins..][..self.bins].fill(MISSING);
            self.total += 1;
        }
    }

    /// Slots written since `seen`, as at most two contiguous ranges.
    pub fn unseen(&self, seen: u64) -> [Range<usize>; 2] {
        let count = (self.total - seen).min(HISTORY as u64) as usize;
        let start = slot(self.total - count as u64);
        let before_wrap = count.min(HISTORY - start);
        [start..start + before_wrap, 0..count - before_wrap]
    }

    /// What is stored for a row, counted back from the newest one, or `None` if it is not held.
    pub fn stored(&self, age: i64, bin: usize) -> Option<u16> {
        let age = u64::try_from(age).ok()?;
        let held = age < self.total.min(HISTORY as u64) && bin < self.bins;
        held.then(|| self.data[slot(self.total - 1 - age) * self.bins + bin])
    }

    /// Level at a row counted from the first one ever, or `None` if it is gone or missing.
    #[cfg(test)]
    pub fn level(&self, row: i64, bin: usize) -> Option<f32> {
        let stored = self.stored(self.total as i64 - 1 - row, bin)?;
        (stored > UNSUPPORTED).then(|| dequantize(f32::from(stored)))
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Peak {
    pub level: Option<f32>,
    /// Whether time is missing.
    pub missing: bool,
    /// Whether the analysis has no data for this frequency.
    pub unsupported: bool,
}

impl Peak {
    /// For people. What lies at the ends of the stored range is only known to be beyond them, so
    /// it does not get an exact number.
    pub fn text(self, unit: &str) -> String {
        let (low, high) = STORED_DB;
        match self.level {
            None if self.missing => "missing".to_owned(),
            None if self.unsupported => "no data at this FFT size".to_owned(),
            None => "no data".to_owned(),
            Some(level) => {
                let text = if level <= low + 0.01 {
                    format!("\u{2264} {}", number(low, 0))
                } else if level >= high - 0.01 {
                    format!("\u{2265} {}", number(high, 0))
                } else {
                    number(level, 1)
                };
                let note = if self.missing { ", partly missing" } else { "" };
                format!("{text} {unit}{note}")
            }
        }
    }
}

fn slot(row: u64) -> usize {
    (row % HISTORY as u64) as usize
}

/// 0 is reserved for missing data.
fn quantize(level: f32) -> u16 {
    let (low, high) = STORED_DB;
    let unit = ((level - low) / (high - low)).clamp(0.0, 1.0);
    (1 + (unit * 65_534.0).round() as u16).max(UNSUPPORTED + 1)
}

/// Also for levels between two stored ones.
pub fn dequantize(stored: f32) -> f32 {
    let (low, high) = STORED_DB;
    low + (stored - 1.0) / 65_534.0 * (high - low)
}

/// Peaks below this count as silence, in dBFS. Dither alone stays under it.
const SILENCE_DB: f32 = -90.0;
/// How long a source must be silent before it is worth mentioning.
const SILENCE_AFTER: Duration = Duration::from_secs(2);

/// One run of one source. Labels are no identity: two devices can share one.
#[derive(Clone, Debug, PartialEq)]
pub struct Stream {
    pub source: SourceId,
    pub epoch: u64,
    pub format: Format,
}

/// Everything the panels draw. A copy of it is a held moment.
pub struct Signal {
    pub status: Status,
    /// The run that all readings below belong to. It outlasts the loss of its source.
    pub stream: Option<Stream>,
    pub stft: Arc<Mutex<Ring>>,
    pub mel: Arc<Mutex<Ring>>,
    /// When each row of both rings was measured.
    pub timeline: Timeline,
    pub sample_rate: u32,
    hop: usize,
    /// Counts the engines, because each of them starts its epochs from the beginning.
    engine: u32,
    /// Right edge of the spectrograms in rows, slightly behind the newest one.
    pub edge: f64,
    pub scope: Option<ScopeFrame>,
    /// Recent frames with a running number, so that every goniometer draws each one once.
    pub stereo: VecDeque<(u64, StereoFrame)>,
    stereo_frames: u64,
    pub meters: Option<Meters>,
    /// When the source started, was last heard and last sent anything.
    started: Instant,
    heard: Option<Instant>,
    received: Instant,
}

impl Signal {
    fn new() -> Self {
        let now = Instant::now();
        Self {
            status: Status::Connecting,
            stream: None,
            stft: Arc::new(Mutex::new(Ring::new(1025, 0))),
            mel: Arc::new(Mutex::new(Ring::new(MEL_BANDS, 0))),
            timeline: Timeline::new(512, 48_000),
            sample_rate: 48_000,
            hop: 512,
            engine: 0,
            edge: 0.0,
            scope: None,
            stereo: VecDeque::new(),
            stereo_frames: 0,
            meters: None,
            started: now,
            heard: None,
            received: now,
        }
    }

    /// A copy that later data cannot change.
    fn snapshot(&self) -> Self {
        let copy = |ring: &Mutex<Ring>| {
            let ring = ring.lock().expect("never poisoned");
            Arc::new(Mutex::new(ring.clone()))
        };
        Self {
            status: self.status.clone(),
            stream: self.stream.clone(),
            stft: copy(&self.stft),
            mel: copy(&self.mel),
            timeline: self.timeline.clone(),
            scope: self.scope.clone(),
            stereo: self.stereo.clone(),
            meters: self.meters.clone(),
            ..*self
        }
    }

    fn newest(&self) -> f64 {
        self.stft.lock().expect("never poisoned").total as f64
    }

    pub fn rows_per_second(&self) -> f64 {
        f64::from(self.sample_rate) / self.hop as f64
    }

    pub fn is_running(&self) -> bool {
        matches!(self.status, Status::Running { .. })
    }

    pub fn label(&self) -> Option<&str> {
        match &self.status {
            Status::Running { label, .. } | Status::Lost { label } => Some(label),
            _ => None,
        }
    }

    pub fn format(&self) -> Option<Format> {
        match self.status {
            Status::Running { format, .. } => Some(format),
            _ => None,
        }
    }

    pub fn is_mono(&self) -> bool {
        let stream = self.stream.as_ref();
        stream.is_some_and(|stream| stream.format.channels == Channels::Mono)
    }

    /// The source being captured right now.
    pub fn source(&self) -> Option<&SourceId> {
        match &self.status {
            Status::Running { source, .. } => Some(source),
            _ => None,
        }
    }

    /// The newest stereo readings, if the source has two channels.
    pub fn stereo_reading(&self) -> Option<&StereoFrame> {
        self.stereo.back().map(|(_, frame)| frame)
    }

    /// Whether data belongs to the current run. Late data of an earlier one does not.
    fn belongs(&self, stamp: Stamp) -> bool {
        let stream = self.stream.as_ref();
        stream.is_some_and(|stream| stream.epoch == stamp.epoch)
    }

    /// The moment of a stamp that the current engine sent.
    pub fn moment(&self, stamp: Stamp) -> Moment {
        Moment {
            era: Era {
                engine: self.engine,
                epoch: stamp.epoch,
            },
            frame: stamp.frame,
        }
    }

    /// Time until the source counts as silent, zero if it does, `None` if nothing is running.
    pub fn silent_in(&self, now: Instant) -> Option<Duration> {
        let since = self.heard.unwrap_or(self.started);
        self.is_running()
            .then(|| SILENCE_AFTER.saturating_sub(now.duration_since(since)))
    }

    pub fn is_silent(&self, now: Instant) -> bool {
        self.silent_in(now) == Some(Duration::ZERO)
    }

    /// Whether the source was audible at any time since it started.
    pub fn was_heard(&self) -> bool {
        self.heard.is_some()
    }

    fn set_status(&mut self, status: Status) {
        if let Status::Running {
            source,
            epoch,
            format,
            ..
        } = &status
        {
            let stream = Some(Stream {
                source: source.clone(),
                epoch: *epoch,
                format: *format,
            });
            if self.stream != stream {
                // Readings of another run would be misleading.
                self.stream = stream;
                self.meters = None;
                self.scope = None;
                self.stereo.clear();
                self.heard = None;
                self.started = Instant::now();
            }
        }
        self.status = status;
    }

    fn push_row(&mut self, row: &SpectrumRow) {
        let centre = self.moment(row.centre);
        let mut stft = self.stft.lock().expect("never poisoned");
        let mut mel = self.mel.lock().expect("never poisoned");
        let new_format = stft.bins != row.stft_db.len()
            || self.sample_rate != row.sample_rate
            || self.hop != row.hop;
        if new_format {
            let generation = stft.generation + 1;
            *stft = Ring::new(row.stft_db.len(), generation);
            *mel = Ring::new(MEL_BANDS, generation);
            // Rows of another format cannot be compared, so their time is forgotten with them.
            self.timeline = Timeline::new(row.hop, row.sample_rate);
            self.sample_rate = row.sample_rate;
            self.hop = row.hop;
            self.edge = 0.0;
        }
        let empty = self.timeline.push(centre, row.gap_before);
        stft.push_gap(empty);
        mel.push_gap(empty);
        stft.push(&row.stft_db);
        mel.push_supported(&row.mel_db, &row.mel_supported);
    }

    /// Returns whether the frame belongs to a source with two channels.
    fn push_stereo(&mut self, frame: StereoFrame) -> bool {
        let stream = self.stream.as_ref();
        let two = stream.is_some_and(|stream| stream.format.channels == Channels::Stereo);
        if !two || !self.belongs(frame.end) {
            return false;
        }
        self.stereo_frames += 1;
        self.stereo.push_back((self.stereo_frames, frame));
        if self.stereo.len() > 32 {
            self.stereo.pop_front();
        }
        true
    }

    fn set_meters(&mut self, meters: Meters) {
        let audible = |channel: &ChannelMeter| channel.peak_dbfs >= SILENCE_DB;
        if meters.channels.iter().any(audible) {
            self.heard = Some(Instant::now());
        }
        self.meters = Some(meters);
    }
}

/// A frozen picture. There is only one, for all linked panels together, so that it takes a bounded
/// amount of memory.
struct Held {
    signal: Signal,
    /// Right edge when it was frozen. The one in the signal moves when the user looks back.
    newest: f64,
    clock: f64,
}

pub struct Live {
    pub sources: Vec<SourceInfo>,
    signal: Signal,
    /// The moment on screen while frozen. The signal itself goes on behind it.
    held: Option<Held>,
    last: f64,
    /// Seconds of display time.
    clock: f64,
    /// Length of the oscilloscope in milliseconds.
    pub scope_ms: f32,
    pub audit: Audit,
}

/// The file audit. It belongs to an engine of its own, so it does not depend on the source: a
/// report always comes from decoding the file it names, also while the demo plays.
#[derive(Default)]
pub struct Audit {
    /// The file being read and how far it is.
    pub running: Option<(PathBuf, Option<f32>)>,
    /// The newest request. Only its own outcome counts, also if a file is audited again.
    newest: AuditId,
    /// The last file that could be read. It stays when a later one fails.
    pub report: Option<AuditReport>,
    /// The last request, if it failed, and why.
    pub failed: Option<(PathBuf, String)>,
}

impl Audit {
    fn request(&mut self, path: PathBuf) -> AuditId {
        self.failed = None;
        self.running = Some((path, None));
        self.newest.0 += 1;
        self.newest
    }

    /// Takes the events of the file engine. Returns whether anything visible changed.
    fn drain(&mut self, engine: &mut dyn Engine) -> bool {
        let mut changed = false;
        while let Some(event) = engine.poll() {
            changed |= self.apply(event);
        }
        changed
    }

    fn apply(&mut self, event: Event) -> bool {
        // Anything else belongs to a request that was replaced.
        let newest = self.newest;
        let Some((_, progress)) = &mut self.running else {
            return false;
        };
        match event {
            Event::Status(Status::Auditing {
                id, progress: now, ..
            }) if id == newest => {
                *progress = now;
            }
            Event::Audit(report) if report.id == newest => {
                self.running = None;
                self.report = Some(report);
            }
            Event::Status(Status::AuditFailed { id, path, reason }) if id == newest => {
                self.running = None;
                self.failed = Some((path, reason));
            }
            _ => return false,
        }
        true
    }
}

/// The name of a source in lists. Sources that share a label also show the number that PipeWire
/// gave them.
pub fn source_name(sources: &[SourceInfo], source: &SourceInfo) -> String {
    let same = |other: &&SourceInfo| other.kind == source.kind && other.label == source.label;
    if sources.iter().filter(same).count() < 2 {
        return source.label.clone();
    }
    let number = source.id.0.rsplit([':', '.']).next().unwrap_or_default();
    format!("{} (#{number})", source.label)
}

impl Live {
    /// What to call a source on screen, or its label if it is no longer listed.
    pub fn name_of(&self, id: &SourceId, label: &str) -> String {
        let source = self.sources.iter().find(|source| source.id == *id);
        source.map_or(label.to_owned(), |source| {
            source_name(&self.sources, source)
        })
    }

    pub fn new() -> Self {
        Self {
            sources: Vec::new(),
            signal: Signal::new(),
            held: None,
            last: 0.0,
            clock: 0.0,
            scope_ms: AnalysisConfig::default().scope_ms,
            audit: Audit::default(),
        }
    }

    /// The signal as it is now, also while frozen.
    pub fn now(&self) -> &Signal {
        &self.signal
    }

    /// What linked panels show: the held moment, or else the signal as it is now.
    pub fn view(&self) -> &Signal {
        self.held.as_ref().map_or(&self.signal, |held| &held.signal)
    }

    pub fn is_frozen(&self) -> bool {
        self.held.is_some()
    }

    /// What a panel shows. Those that are not linked never stand still.
    pub fn seen(&self, linked: bool) -> &Signal {
        if linked { self.view() } else { &self.signal }
    }

    /// Whether a panel stands still.
    pub fn holds(&self, linked: bool) -> bool {
        linked && self.is_frozen()
    }

    /// Seconds of display time for a panel; stands still while it does.
    pub fn clock(&self, linked: bool) -> f64 {
        let held = self.held.as_ref().filter(|_| linked);
        held.map_or(self.clock, |held| held.clock)
    }

    /// Where the newest part of a picture ends, in rows. A frozen one can show an earlier part.
    pub fn newest_edge(&self, linked: bool) -> f64 {
        let held = self.held.as_ref().filter(|_| linked);
        held.map_or(self.signal.edge, |held| held.newest)
    }

    /// Holds the picture. Returns `false` if there is none yet.
    pub fn freeze(&mut self) -> bool {
        if self.signal.newest() == 0.0 {
            return false;
        }
        self.held = Some(Held {
            signal: self.signal.snapshot(),
            newest: self.signal.edge,
            clock: self.clock,
        });
        true
    }

    /// Moves the right edge of the frozen picture. `span` is the number of rows on screen, and at
    /// least half of them stay within what is held. A short history can be looked at closely too.
    pub fn look_at(&mut self, edge: f64, span: f64) {
        if let Some(held) = &mut self.held {
            let oldest = held.signal.timeline.oldest() as f64 + span / 2.0;
            let edge = edge.max(oldest.min(held.newest)).min(held.newest);
            held.signal.edge = edge;
        }
    }

    /// Goes back to the newest signal. What arrived in the meantime is already in the history.
    pub fn resume(&mut self) {
        if self.held.take().is_some() {
            self.signal.edge = (self.signal.newest() - LAG).max(0.0);
        }
    }

    /// Prepares for another engine, whose stamps have nothing to do with the old ones.
    pub fn reconnect(&mut self) {
        self.resume();
        self.sources.clear();
        self.signal.status = Status::Connecting;
        // The next engine counts its epochs from the start again.
        self.signal.stream = None;
        self.signal.stereo.clear();
        self.signal.engine += 1;
    }

    /// Takes all pending events. Returns what changed.
    pub fn drain(&mut self, engine: &mut dyn Engine) -> Parts {
        let silent = self.signal.is_silent(Instant::now());
        let mut changed = Parts::NONE;
        while let Some(event) = engine.poll() {
            changed |= self.apply(event);
        }
        if silent != self.signal.is_silent(Instant::now()) {
            changed |= Parts::STATUS;
        }
        changed
    }

    /// Advances the scroll position to `now` in seconds.
    pub fn advance(&mut self, now: f64) {
        let elapsed = (now - self.last).clamp(0.0, 1.0);
        self.last = self.last.max(now);
        self.clock += elapsed;
        let signal = &mut self.signal;
        let newest = signal.newest();
        let target = newest - LAG;
        signal.edge += elapsed * signal.rows_per_second();
        signal.edge += (target - signal.edge) * (elapsed * 4.0).min(1.0);
        signal.edge = signal.edge.clamp(newest - 12.0, newest);
    }

    /// Whether spectrograms still have to scroll. A source that sends nothing stands still.
    pub fn is_scrolling(&self, linked: bool) -> bool {
        !self.holds(linked)
            && self.signal.is_running()
            && self.signal.received.elapsed() < Duration::from_secs(1)
    }

    /// Returns what changed.
    fn apply(&mut self, event: Event) -> Parts {
        let signal = &mut self.signal;
        let changed = match event {
            Event::Sources(sources) => {
                self.sources = sources;
                return Parts::STATUS;
            }
            Event::Status(status) => {
                signal.set_status(status);
                return Parts::STATUS;
            }
            // Only the file engine is asked for audits.
            Event::Audit(_) => return Parts::NONE,
            Event::Spectrum(row) => {
                signal.push_row(&row);
                Parts::SPECTRA
            }
            Event::Scope(frame) if signal.belongs(frame.start) => {
                signal.scope = Some(frame);
                Parts::SCOPE
            }
            Event::Scope(_) => Parts::NONE,
            Event::Stereo(frame) => {
                if signal.push_stereo(frame) {
                    Parts::STEREO
                } else {
                    Parts::NONE
                }
            }
            Event::Meters(meters) => {
                signal.set_meters(meters);
                Parts::METERS
            }
        };
        signal.received = Instant::now();
        changed
    }
}

/// Kinds of data, so that only windows that show something new are drawn again.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Parts(u8);

impl Parts {
    pub const NONE: Self = Self(0);
    pub const SPECTRA: Self = Self(1);
    pub const SCOPE: Self = Self(2);
    pub const STEREO: Self = Self(4);
    pub const METERS: Self = Self(8);
    pub const AUDIT: Self = Self(16);
    /// The source, its state and the list of sources. Every window reacts to these.
    pub const STATUS: Self = Self(32);
    /// For a window that was not drawn yet.
    pub const ALL: Self = Self(63);

    fn overlaps(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }
}

impl std::ops::BitOrAssign for Parts {
    fn bitor_assign(&mut self, other: Self) {
        self.0 |= other.0;
    }
}

/// The data behind the panels of one window.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Shown {
    pub linked: Parts,
    /// Behind panels with a time of their own, which go on while the others are frozen.
    pub own: Parts,
}

impl Shown {
    pub const ALL: Self = Self {
        linked: Parts::ALL,
        own: Parts::ALL,
    };

    pub fn add(&mut self, parts: Parts, linked: bool) {
        if linked {
            self.linked |= parts;
        } else {
            self.own |= parts;
        }
    }
}

/// The engine and what it delivered, shared by all windows.
pub struct Feed {
    /// Missing only after the end.
    engine: Option<Box<dyn Engine>>,
    /// Decodes files. Started by the first audit and never replaced by the demo.
    files: Option<Box<dyn Engine>>,
    pub live: Live,
    /// Open windows and what each of them shows.
    windows: Vec<(ViewportId, Shown)>,
}

impl Feed {
    pub fn new(engine: Box<dyn Engine>) -> Self {
        Self {
            engine: Some(engine),
            files: None,
            live: Live::new(),
            windows: vec![(ViewportId::ROOT, Shown::ALL)],
        }
    }

    pub fn send(&mut self, command: Command) {
        if let Some(engine) = &mut self.engine {
            engine.send(command);
        }
    }

    /// Continues with another engine and returns the old one, which may need a while to stop.
    pub fn replace(&mut self, engine: Box<dyn Engine>) -> Option<Box<dyn Engine>> {
        self.live.reconnect();
        self.engine.replace(engine)
    }

    pub fn set_windows(&mut self, windows: impl Iterator<Item = ViewportId>) {
        let old = std::mem::take(&mut self.windows);
        let known = |id| old.iter().find(|(other, _)| *other == id);
        self.windows = windows
            .map(|id| known(id).copied().unwrap_or((id, Shown::ALL)))
            .collect();
    }

    pub fn windows(&self) -> impl Iterator<Item = ViewportId> {
        self.windows.iter().map(|(id, _)| *id)
    }

    /// Notes what a window has just drawn.
    pub fn set_shown(&mut self, window: ViewportId, shown: Shown) {
        if let Some((_, known)) = self.windows.iter_mut().find(|(id, _)| *id == window) {
            *known = shown;
        }
    }

    /// Windows that show something of what changed.
    fn affected(&self, changed: Parts) -> impl Iterator<Item = ViewportId> {
        let frozen = self.live.is_frozen();
        let concerned = move |shown: &Shown| {
            // The state of the source and an audit go on while the signal is frozen.
            let mut parts = Parts::STATUS;
            parts |= shown.own;
            if !frozen {
                parts |= shown.linked;
            } else if shown.linked.overlaps(Parts::AUDIT) {
                parts |= Parts::AUDIT;
            }
            parts.overlaps(changed)
        };
        let windows = self.windows.iter();
        windows
            .filter(move |(_, shown)| concerned(shown))
            .map(|(id, _)| *id)
    }

    /// Has a file decoded and measured. The source keeps playing.
    pub fn audit(&mut self, path: PathBuf, start: impl FnOnce() -> Box<dyn Engine>) {
        let id = self.live.audit.request(path.clone());
        let files = self.files.get_or_insert_with(start);
        files.send(Command::AuditFile { id, path });
    }

    /// Takes all pending events. Returns what changed on screen.
    fn drain(&mut self) -> Parts {
        let mut changed = Parts::NONE;
        if let Some(engine) = &mut self.engine {
            changed |= self.live.drain(engine.as_mut());
        }
        if let Some(files) = &mut self.files
            && self.live.audit.drain(files.as_mut())
        {
            changed |= Parts::AUDIT;
        }
        changed
    }
}

/// Collects events on a thread of its own, so that the queue is emptied even while every window
/// is hidden, and a frozen picture causes no redraws.
pub struct Pump {
    waker: Waker,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Pump {
    /// `waker` makes `wake` receive.
    pub fn start(feed: Arc<Mutex<Feed>>, waker: Waker, wake: Receiver<()>, ctx: Context) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = Arc::clone(&stop);
        let thread = std::thread::spawn(move || {
            while wake.recv().is_ok() && !stopped.load(Ordering::Acquire) {
                let mut feed = feed.lock().expect("never poisoned");
                let changed = feed.drain();
                // The lock is still held: asking for a window that just closed would revive it.
                for window in feed.affected(changed) {
                    // Moving pictures redraw by themselves; numbers need no more than this.
                    ctx.request_repaint_after_for(Duration::from_millis(33), window);
                }
            }
        });
        Self {
            waker,
            stop,
            thread: Some(thread),
        }
    }

    /// Ends the thread, then the engines. Returns whether they ended within `limit`.
    pub fn shut_down(&mut self, feed: &Mutex<Feed>, mut retired: Retired, limit: Duration) -> bool {
        self.stop.store(true, Ordering::Release);
        (self.waker)();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        let mut feed = feed.lock().expect("never poisoned");
        let engines = [feed.engine.take(), feed.files.take()];
        drop(feed);
        engines.into_iter().flatten().for_each(|it| retired.add(it));
        retired.wait(limit)
    }
}

/// Engines on their way out. Stopping one can take a moment, which must not hold up the interface.
#[derive(Default)]
pub struct Retired(Vec<JoinHandle<()>>);

impl Retired {
    pub fn add(&mut self, engine: Box<dyn Engine>) {
        self.0.retain(|thread| !thread.is_finished());
        self.0.push(std::thread::spawn(move || drop(engine)));
    }

    /// Whether all of them ended within `limit`.
    fn wait(self, limit: Duration) -> bool {
        wait_until(limit, || self.0.iter().all(JoinHandle::is_finished))
    }
}

/// Waits for something that happens on another thread. Returns whether it did within `limit`.
pub fn wait_until(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + limit;
    while !done() {
        if Instant::now() >= end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    true
}

#[cfg(test)]
pub mod tests {
    use klangbild_core::{Reading, SourceKind};

    use super::*;
    use klangbild_core::Stamp;

    pub fn row(epoch: u64, frame: u64, level: f32) -> SpectrumRow {
        SpectrumRow {
            centre: Stamp { epoch, frame },
            sample_rate: 48_000,
            hop: 512,
            gap_before: false,
            stft_db: vec![level; 1025].into(),
            mel_db: vec![level; MEL_BANDS].into(),
            mel_supported: vec![true; MEL_BANDS].into(),
        }
    }

    #[test]
    fn levels_survive_quantization() {
        for level in [-110.0, -60.02, -6.0206, 0.0, 12.0] {
            assert!((dequantize(f32::from(quantize(level))) - level).abs() < 0.002);
        }
        assert_eq!(quantize(f32::NEG_INFINITY), UNSUPPORTED + 1);
    }

    #[test]
    fn only_new_slots_are_uploaded_and_split_at_the_wrap() {
        let mut ring = Ring::new(4, 0);
        for _ in 0..3 {
            ring.push(&[0.0; 4]);
        }
        assert_eq!(ring.unseen(0), [0..3, 0..0]);
        assert_eq!(ring.unseen(2), [2..3, 0..0]);
        assert_eq!(ring.unseen(3), [3..3, 0..0]);

        ring.push_gap(HISTORY as u64 - 4);
        let seen = ring.total();
        for _ in 0..3 {
            ring.push(&[0.0; 4]);
        }
        assert_eq!(ring.unseen(seen), [HISTORY - 1..HISTORY, 0..2]);
        // A viewer that missed more than the ring holds gets all of it once.
        ring.push_gap(HISTORY as u64);
        let [first, second] = ring.unseen(0);
        assert_eq!(first.len() + second.len(), HISTORY);
    }

    #[test]
    fn old_rows_are_forgotten() {
        let mut ring = Ring::new(1, 0);
        ring.push(&[-6.0]);
        assert!((ring.level(0, 0).unwrap() + 6.0).abs() < 0.01);
        assert_eq!(ring.level(1, 0), None);
        assert_eq!(ring.level(-1, 0), None);
        assert_eq!(ring.level(0, 1), None);
        for _ in 0..HISTORY {
            ring.push(&[-20.0]);
        }
        assert_eq!(ring.level(0, 0), None);
        assert!(ring.level(1, 0).is_some());
    }

    /// Records commands and hands out prepared events.
    #[derive(Clone, Default)]
    struct Fake {
        sent: Arc<Mutex<Vec<Command>>>,
        events: Arc<Mutex<VecDeque<Event>>>,
    }

    impl Engine for Fake {
        fn send(&mut self, command: Command) {
            self.sent.lock().unwrap().push(command);
        }

        fn poll(&mut self) -> Option<Event> {
            self.events.lock().unwrap().pop_front()
        }
    }

    impl Fake {
        fn emit(&self, event: Event) {
            self.events.lock().unwrap().push_back(event);
        }
    }

    fn report(id: u64, path: &str, frames: u64) -> Event {
        Event::Audit(AuditReport {
            id: AuditId(id),
            path: path.into(),
            format: Format {
                sample_rate: 44_100,
                channels: Channels::Mono,
            },
            frames,
            incomplete: false,
            meters: Meters::default(),
            bandwidth: Default::default(),
        })
    }

    #[test]
    fn reports_come_from_the_file_engine_whatever_the_source_is() {
        let (source, files) = (Fake::default(), Fake::default());
        let mut feed = Feed::new(Box::new(source.clone()));
        let start = || Box::new(files.clone()) as Box<dyn Engine>;
        let frames = |feed: &Feed| feed.live.audit.report.as_ref().map(|report| report.frames);

        feed.audit("/tone.wav".into(), start);
        assert!(source.sent.lock().unwrap().is_empty());
        assert!(matches!(
            &files.sent.lock().unwrap()[..],
            [Command::AuditFile { .. }]
        ));
        source.emit(report(1, "/tone.wav", 43 * 48_000));
        feed.drain();
        assert_eq!(frames(&feed), None, "a source must not answer for a file");
        files.emit(report(1, "/tone.wav", 2 * 44_100));
        assert_eq!(feed.drain(), Parts::AUDIT);
        assert_eq!(frames(&feed), Some(2 * 44_100));

        // Switching to the demo and back changes neither the report nor who makes the next one.
        for id in 2..4 {
            let demo = Fake::default();
            feed.replace(Box::new(demo.clone()));
            assert_eq!(frames(&feed), Some(2 * 44_100));
            feed.audit("/tone.wav".into(), || panic!("already started"));
            demo.emit(report(id, "/tone.wav", 1));
            files.emit(report(id, "/tone.wav", 2 * 44_100));
            feed.drain();
            assert_eq!(frames(&feed), Some(2 * 44_100));
            assert!(demo.sent.lock().unwrap().is_empty());
        }
    }

    #[test]
    fn only_windows_that_show_a_change_are_drawn_again() {
        let source = Fake::default();
        let mut feed = Feed::new(Box::new(source.clone()));
        let [main, audit, scope] = [0, 1, 2].map(|n: u32| ViewportId::from_hash_of(n));
        feed.set_windows([main, audit, scope].into_iter());
        let linked = |parts: &[Parts]| {
            let mut shown = Shown::default();
            parts.iter().for_each(|part| shown.add(*part, true));
            shown
        };
        feed.set_shown(main, linked(&[Parts::SPECTRA, Parts::METERS]));
        feed.set_shown(audit, linked(&[Parts::AUDIT]));
        feed.set_shown(scope, linked(&[Parts::SCOPE]));
        // Opening another window does not forget what the others show.
        let new = ViewportId::from_hash_of(3);
        feed.set_windows([main, audit, scope, new].into_iter());
        feed.set_shown(new, Shown::default());

        let mut redrawn = |event: Event| {
            source.emit(event);
            let changed = feed.drain();
            feed.affected(changed).collect::<Vec<_>>()
        };
        assert_eq!(redrawn(running("output:1.5", 1, Channels::Stereo)).len(), 4);
        assert_eq!(redrawn(Event::Spectrum(row(1, 0, -10.0))), [main]);
        assert_eq!(redrawn(stereo(1)), []);
        let frame = ScopeFrame {
            start: Stamp { epoch: 1, frame: 0 },
            sample_rate: 48_000,
            trigger: None,
            samples: vec![[0.0; 2]; 4].into(),
        };
        assert_eq!(redrawn(Event::Scope(frame)), [scope]);
        assert_eq!(redrawn(Event::Meters(Meters::default())), [main]);
        assert_eq!(redrawn(Event::Sources(Vec::new())).len(), 4);
        // A mono source has no stereo picture, and late data changes nothing.
        feed.set_shown(scope, linked(&[Parts::STEREO]));
        let mut redrawn = |event: Event| {
            source.emit(event);
            let changed = feed.drain();
            feed.affected(changed).collect::<Vec<_>>()
        };
        assert_eq!(redrawn(stereo(1)), [scope]);
        redrawn(running("input:1.6", 2, Channels::Mono));
        assert_eq!(redrawn(stereo(2)), []);
        assert_eq!(redrawn(stereo(1)), []);

        // Behind a frozen picture only panels with their own time go on.
        let mut own = Shown::default();
        own.add(Parts::SPECTRA, false);
        feed.set_shown(new, own);
        feed.live.freeze();
        let mut redrawn = |event: Event| {
            source.emit(event);
            let changed = feed.drain();
            feed.affected(changed).collect::<Vec<_>>()
        };
        assert_eq!(redrawn(Event::Spectrum(row(1, 512, -10.0))), [new]);
        assert_eq!(redrawn(Event::Meters(Meters::default())), []);
        assert_eq!(redrawn(Event::Sources(Vec::new())).len(), 4);
    }

    #[test]
    fn a_frozen_picture_can_be_looked_through_within_its_limits() {
        let mut live = Live::new();
        for index in 0..5000 {
            live.apply(Event::Spectrum(row(1, index * 512, -10.0)));
        }
        live.advance(0.1);
        live.look_at(3000.0, 100.0);
        let newest = live.view().edge;
        assert!(newest > 4980.0, "only a frozen picture can be moved");
        live.freeze();
        live.look_at(3000.0, 100.0);
        assert_eq!((live.view().edge, live.newest_edge(true)), (3000.0, newest));
        live.look_at(0.0, 100.0);
        assert_eq!(live.view().edge, (5000 - HISTORY) as f64 + 50.0);
        live.look_at(9999.0, 100.0);
        assert_eq!(live.view().edge, newest);

        // A panel with its own time goes on meanwhile.
        live.look_at(3000.0, 100.0);
        let clock = live.clock(true);
        live.apply(Event::Spectrum(row(1, 5000 * 512, -20.0)));
        live.advance(0.2);
        assert!(live.seen(false).edge > newest && live.clock(false) > clock);
        assert_eq!((live.seen(true).edge, live.clock(true)), (3000.0, clock));
        assert!(live.is_scrolling(false) == live.now().is_running());
        assert!(!live.is_scrolling(true));
        live.resume();
        assert_eq!(live.view().edge, 5001.0 - LAG);
    }

    /// An engine that takes its time to stop and leaves word when it did.
    struct Slow {
        ended: Arc<AtomicBool>,
        waker: Waker,
        delay: Duration,
    }

    impl Engine for Slow {
        fn send(&mut self, _: Command) {
            (self.waker)();
        }

        fn poll(&mut self) -> Option<Event> {
            None
        }
    }

    impl Drop for Slow {
        fn drop(&mut self) {
            std::thread::sleep(self.delay);
            self.ended.store(true, Ordering::Release);
        }
    }

    #[test]
    fn everything_ends_in_order_without_holding_up_a_switch() {
        let (sender, wake) = std::sync::mpsc::sync_channel(1);
        let waker: Waker = Arc::new(move || {
            let _ = sender.try_send(());
        });
        let slow = |delay| {
            let ended = Arc::new(AtomicBool::new(false));
            let engine: Box<dyn Engine> = Box::new(Slow {
                ended: Arc::clone(&ended),
                waker: Arc::clone(&waker),
                delay: Duration::from_millis(delay),
            });
            (engine, ended)
        };
        let ((first, first_ended), (second, second_ended)) = (slow(150), slow(50));
        let (files, files_ended) = slow(50);
        let feed = Arc::new(Mutex::new(Feed::new(first)));
        let context = Context::default();
        let mut pump = Pump::start(Arc::clone(&feed), Arc::clone(&waker), wake, context);

        // An audit is still running at the end.
        feed.lock().unwrap().audit("/a.wav".into(), || files);
        let started = Instant::now();
        let mut retired = Retired::default();
        let old = feed.lock().unwrap().replace(second);
        retired.add(old.unwrap());
        assert!(
            started.elapsed() < Duration::from_millis(100),
            "the switch waited"
        );
        assert!(!first_ended.load(Ordering::Acquire));

        assert!(pump.shut_down(&feed, retired, Duration::from_secs(5)));
        for ended in [first_ended, second_ended, files_ended] {
            assert!(ended.load(Ordering::Acquire));
        }
        // Only this test still holds the feed: the thread of the pump is gone.
        assert_eq!(Arc::strong_count(&feed), 1);
        feed.lock().unwrap().send(Command::Stop);

        let mut stuck = Retired::default();
        stuck.add(slow(400).0);
        assert!(
            !stuck.wait(Duration::from_millis(10)),
            "an engine cannot hold up the end"
        );
    }

    fn failed(id: u64, path: &str) -> Event {
        Event::Status(Status::AuditFailed {
            id: AuditId(id),
            path: path.into(),
            reason: "not found".to_owned(),
        })
    }

    #[test]
    fn auditing_a_file_again_waits_for_the_new_outcome() {
        let files = Fake::default();
        let mut feed = Feed::new(Box::new(Fake::default()));
        let again = |feed: &mut Feed| {
            feed.audit("/a.wav".into(), || Box::new(files.clone()));
            match files.sent.lock().unwrap().last() {
                Some(Command::AuditFile { id, .. }) => id.0,
                other => panic!("{other:?}"),
            }
        };
        // The outcome of the first request is on its way when the file is there after all.
        let first = again(&mut feed);
        files.emit(failed(first, "/a.wav"));
        let second = again(&mut feed);
        assert_ne!(first, second);
        feed.drain();
        assert!(feed.live.audit.running.is_some() && feed.live.audit.failed.is_none());
        files.emit(report(second, "/a.wav", 88_200));
        feed.drain();
        let frames = |feed: &Feed| feed.live.audit.report.as_ref().map(|report| report.frames);
        assert_eq!(frames(&feed), Some(88_200));

        // The other way round: an old success does not hide that the file is gone.
        let third = again(&mut feed);
        files.emit(report(third, "/a.wav", 1));
        let fourth = again(&mut feed);
        files.emit(failed(fourth, "/a.wav"));
        feed.drain();
        assert_eq!(frames(&feed), Some(88_200));
        assert!(feed.live.audit.failed.is_some() && feed.live.audit.running.is_none());
    }

    #[test]
    fn an_audit_ignores_capture_problems_and_replaced_requests() {
        let mut audit = Audit::default();
        audit.request("/a.wav".into());
        audit.request("/b.wav".into());
        assert!(!audit.apply(report(1, "/a.wav", 1)));
        let problem = Status::Error("capture is unavailable: no PipeWire".to_owned());
        assert!(!audit.apply(Event::Status(problem)));
        assert!(!audit.apply(failed(1, "/a.wav")));
        assert!(audit.running.is_some());
        assert!(audit.apply(failed(2, "/b.wav")));
        let (path, reason) = audit.failed.clone().unwrap();
        assert_eq!((path, &reason[..]), (PathBuf::from("/b.wav"), "not found"));
        assert!(audit.running.is_none());
        audit.request("/c.wav".into());
        assert!(audit.failed.is_none(), "a new request replaces the failure");
    }

    #[test]
    fn missing_time_stays_visible() {
        let mut live = Live::new();
        live.apply(Event::Spectrum(row(1, 1024, -10.0)));
        live.apply(Event::Spectrum(row(1, 1536, -10.0)));
        live.apply(Event::Spectrum(row(1, 1536 + 4 * 512, -10.0)));
        let ring = live.now().stft.lock().unwrap();
        assert_eq!(ring.total(), 6);
        assert_eq!(ring.level(2, 0), None);
        assert!(ring.level(5, 0).is_some());
    }

    #[test]
    fn every_row_with_data_has_a_time_and_no_other() {
        let mut live = Live::new();
        let step = |live: &mut Live, epoch, frame| {
            live.apply(Event::Spectrum(row(epoch, frame, -10.0)));
        };
        for frame in [0, 1, 2, 6, 7] {
            step(&mut live, 1, frame * 512);
        }
        let mut lossy = row(1, 8 * 512, -10.0);
        lossy.gap_before = true;
        live.apply(Event::Spectrum(lossy));
        step(&mut live, 2, 0);
        live.reconnect();
        step(&mut live, 2, 0);
        step(&mut live, 2, 512);

        let signal = live.now();
        let rows = total(signal);
        assert_eq!(rows, 3 + 3 + 2 + 1 + 1 + 2 + 1 + 2 + 2);
        let mut moments = Vec::new();
        for row in 0..rows {
            let moment = signal.timeline.moment(row as f64 + 0.5);
            let mel = signal.mel.lock().unwrap().level(row as i64, 0);
            let data = level(signal, row as i64);
            assert_eq!(moment.is_some(), data.is_some(), "row {row}");
            assert_eq!(moment.is_some(), mel.is_some(), "row {row}");
            moments.extend(moment);
        }
        assert_eq!(moments.len(), 9);
        let unique = |at: usize| moments[..at].iter().all(|other| *other != moments[at]);
        assert!((0..moments.len()).all(unique), "{moments:?}");

        // A held moment keeps its times while the history goes on.
        live.freeze();
        step(&mut live, 2, 1024);
        assert_eq!(live.view().timeline.moment(rows as f64 + 0.5), None);
        assert!(live.now().timeline.moment(rows as f64 + 0.5).is_some());

        // Another analysis starts a new history. Its first row keeps its own time.
        let mut other = row(2, 9000, -10.0);
        other.stft_db = vec![-10.0; 513].into();
        live.apply(Event::Spectrum(other));
        let signal = live.now();
        let stamp = Stamp {
            epoch: 2,
            frame: 9000,
        };
        assert_eq!(signal.timeline.moment(0.5), Some(signal.moment(stamp)));
        assert_eq!(signal.timeline.moment(1.5), None);
    }

    fn total(signal: &Signal) -> u64 {
        signal.stft.lock().unwrap().total()
    }

    fn level(signal: &Signal, row: i64) -> Option<f32> {
        signal.stft.lock().unwrap().level(row, 0).map(f32::round)
    }

    #[test]
    fn freezing_holds_the_picture_while_the_history_goes_on() {
        let mut live = Live::new();
        assert!(!live.freeze(), "there is nothing to hold yet");
        for index in 0..20 {
            live.apply(Event::Spectrum(row(1, index * 512, -10.0)));
        }
        live.advance(0.1);
        assert!(live.freeze());
        let edge = live.view().edge;

        // Longer than the history lasts, so that the live ring overwrites the held rows.
        for index in 20..20 + HISTORY as u64 {
            live.apply(Event::Spectrum(row(1, index * 512, -30.0)));
        }
        live.apply(Event::Status(Status::Lost {
            label: "Player".to_owned(),
        }));
        live.advance(50.0);
        assert_eq!((total(live.view()), live.view().edge), (20, edge));
        assert_eq!(level(live.view(), 19), Some(-10.0));
        assert_eq!(live.view().status, Status::Connecting);
        assert!(matches!(live.now().status, Status::Lost { .. }));

        live.resume();
        let newest = 20 + HISTORY as u64;
        assert_eq!(total(live.view()), newest);
        assert_eq!(live.view().edge, newest as f64 - LAG);
        // Every row since then is there: the hold itself leaves no gap.
        for row in 20..newest as i64 {
            assert_eq!(level(live.view(), row), Some(-30.0));
        }
    }

    #[test]
    fn a_real_gap_during_a_hold_stays_visible() {
        let mut live = Live::new();
        live.apply(Event::Spectrum(row(1, 0, -10.0)));
        live.freeze();
        live.apply(Event::Spectrum(row(1, 3 * 512, -10.0)));
        live.resume();
        assert_eq!(total(live.view()), 4);
        assert_eq!(level(live.view(), 1), None);
        assert_eq!(level(live.view(), 3), Some(-10.0));
    }

    #[test]
    fn silence_is_noticed_after_a_while() {
        let meters = |peak_dbfs| {
            Event::Meters(Meters {
                channels: vec![ChannelMeter {
                    peak_dbfs,
                    ..Default::default()
                }],
                ..Default::default()
            })
        };
        let mut live = Live::new();
        let later = |live: &Live| live.now().is_silent(Instant::now() + SILENCE_AFTER);
        assert!(!later(&live), "nothing is running yet");
        live.apply(Event::Status(Status::Running {
            label: "Output".to_owned(),
            source: klangbild_core::SourceId("output".to_owned()),
            epoch: 1,
            format: Format {
                sample_rate: 48_000,
                channels: Channels::Stereo,
            },
        }));
        live.apply(meters(f32::NEG_INFINITY));
        assert!(!live.now().is_silent(Instant::now()));
        assert!(later(&live) && !live.now().was_heard());
        live.apply(meters(-20.0));
        assert!(!live.now().is_silent(Instant::now()));
        assert!(live.now().was_heard());
    }

    pub fn running(id: &str, epoch: u64, channels: Channels) -> Event {
        Event::Status(Status::Running {
            label: "Review".to_owned(),
            source: SourceId(id.to_owned()),
            epoch,
            format: Format {
                sample_rate: 48_000,
                channels,
            },
        })
    }

    pub fn stereo(epoch: u64) -> Event {
        Event::Stereo(StereoFrame {
            end: Stamp { epoch, frame: 1 },
            points: vec![[0.1, 0.2]; 4].into(),
            correlation: Reading::Valid(0.5),
            width: [Reading::Valid(0.1); 6],
        })
    }

    #[test]
    fn mono_never_shows_stereo_readings_of_an_earlier_source() {
        let mut live = Live::new();
        live.apply(stereo(1));
        assert!(
            live.now().stereo_reading().is_none(),
            "nothing is running yet"
        );
        live.apply(running("output:1.5", 1, Channels::Stereo));
        live.apply(stereo(1));
        live.apply(Event::Meters(Meters::default()));
        live.apply(Event::Spectrum(row(1, 0, -10.0)));
        assert!(live.now().stereo_reading().is_some());
        assert!(live.freeze());

        // The same label, another run.
        live.apply(running("input:1.6", 2, Channels::Mono));
        for epoch in [1, 2] {
            live.apply(stereo(epoch));
            assert!(live.now().stereo_reading().is_none(), "epoch {epoch}");
        }
        assert!(live.now().meters.is_none() && live.now().is_mono());
        assert!(
            live.view().stereo_reading().is_some(),
            "the held moment is stereo"
        );
        assert!(!live.view().is_mono());
        live.resume();
        assert!(live.view().stereo_reading().is_none());

        live.apply(running("output:1.5", 3, Channels::Stereo));
        live.apply(stereo(2));
        assert!(
            live.now().stereo_reading().is_none(),
            "late data of the mono run"
        );
        live.apply(stereo(3));
        assert!(live.now().stereo_reading().is_some());
        // Only the format changed.
        live.apply(running("output:1.5", 4, Channels::Mono));
        assert!(live.now().stereo_reading().is_none());
    }

    #[test]
    fn sources_with_the_same_label_stay_apart() {
        let source = |id: &str, label: &str| SourceInfo {
            id: SourceId(id.to_owned()),
            kind: SourceKind::Output,
            label: label.to_owned(),
            is_default: false,
        };
        let (first, second) = (
            source("output:1.70", "Review"),
            source("output:1.71", "Review"),
        );
        let mut live = Live::new();
        let all = vec![
            first.clone(),
            second.clone(),
            source("output:1.4", "Speakers"),
        ];
        live.apply(Event::Sources(all.clone()));
        let names: Vec<_> = all.iter().map(|it| source_name(&all, it)).collect();
        assert_eq!(names, ["Review (#70)", "Review (#71)", "Speakers"]);

        live.apply(running("output:1.70", 1, Channels::Stereo));
        assert_eq!(live.now().source(), Some(&first.id));
        assert_eq!(live.name_of(&first.id, "Review"), "Review (#70)");
        // Its namesake is not what was lost, so nothing is selected.
        live.apply(Event::Sources(vec![second]));
        live.apply(Event::Status(Status::Lost {
            label: "Review".to_owned(),
        }));
        assert_eq!(live.now().source(), None);
    }

    #[test]
    fn another_engine_starts_after_a_visible_gap() {
        let mut live = Live::new();
        live.apply(Event::Spectrum(row(1, 512, -10.0)));
        live.reconnect();
        live.apply(Event::Spectrum(row(1, 1024, -10.0)));
        assert_eq!(total(live.now()), 4);
        assert_eq!(level(live.now(), 1), None);
    }
}
