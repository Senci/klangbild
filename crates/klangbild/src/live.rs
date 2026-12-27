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
    MEL_BANDS, Meters, Projection, ScopeFrame, SourceId, SourceInfo, Spectrum, SpectrumRow, Stamp,
    Status, StereoFrame, Waker,
};

use crate::{
    time::{Column, Era, Gap, Moment, Strip, Timeline},
    widgets::number,
};

/// Rows in memory per spectrogram, about 43 s at 48 kHz.
pub const HISTORY: usize = 4096;
/// Memory for the histories of one signal, and as much on the GPU. A frozen picture takes the same
/// again, so all of them together stay below 96 MiB on either side.
const BUDGET: usize = 48 << 20;
/// Calibrated range of stored levels, independent of what a panel displays.
pub const STORED_DB: (f32, f32) = (-110.0, 20.0);
/// Rows the display stays behind, so that uneven delivery does not make scrolling stutter.
const LAG: f64 = 3.0;

/// Stored for bins that never have data. All greater values are levels.
pub const UNSUPPORTED: u16 = 1;

/// How many projections there is memory for at an FFT size.
pub fn room_for(fft_size: usize) -> usize {
    let bins = fft_size / 2 + 1 + MEL_BANDS;
    let one = bins * HISTORY * size_of::<u16>();
    (BUDGET / one).clamp(1, Projection::ALL.len())
}

/// Ring of quantized rows. The GPU texture has the same layout, so uploads are plain slices.
#[derive(Clone)]
pub struct Ring {
    bins: usize,
    data: Vec<u16>,
    /// Rows ever written.
    total: u64,
}

impl Ring {
    /// One that starts empty after `total` rows, which count as written.
    pub fn new(bins: usize, total: u64) -> Self {
        Self {
            bins,
            data: vec![0; bins * HISTORY],
            total,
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

    /// Adds a row that holds nothing.
    fn skip(&mut self) {
        let slot = slot(self.total);
        self.data[slot * self.bins..][..self.bins].fill(0);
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

    /// Slots of the rows from `seen` up to `until`, as at most two contiguous ranges.
    pub fn unseen(&self, seen: u64, until: u64) -> [Range<usize>; 2] {
        let until = until.min(self.total);
        let first = seen.max(self.total.saturating_sub(HISTORY as u64));
        let count = until.saturating_sub(first) as usize;
        let start = slot(first);
        let before_wrap = count.min(HISTORY - start);
        [start..start + before_wrap, 0..count - before_wrap]
    }

    /// What is stored in a slot.
    pub fn stored(&self, slot: u32, bin: usize) -> u16 {
        self.data[slot as usize * self.bins + bin]
    }

    /// Level at a row counted from the first one ever, or `None` if it is gone.
    #[cfg(test)]
    pub fn level(&self, row: u64, bin: usize) -> Option<f32> {
        let held = row < self.total && self.total - row <= HISTORY as u64;
        let stored = held.then(|| self.stored(slot(row) as u32, bin))?;
        (stored > UNSUPPORTED).then(|| dequantize(f32::from(stored)))
    }
}

/// The levels of one projection. Its rings have a row for each one of the timeline, also where there
/// was no analysis of this projection.
struct History {
    projection: Projection,
    stft: Arc<Mutex<Ring>>,
    mel: Arc<Mutex<Ring>>,
    /// Numbers of the rows that were analysed, in order.
    known: VecDeque<Range<u64>>,
}

impl History {
    fn new(projection: Projection, bins: usize, total: u64) -> Self {
        Self {
            projection,
            stft: Arc::new(Mutex::new(Ring::new(bins, total))),
            mel: Arc::new(Mutex::new(Ring::new(MEL_BANDS, total))),
            known: VecDeque::new(),
        }
    }

    fn push(&mut self, spectrum: Option<&Spectrum>, supported: &[bool]) {
        let mut stft = self.stft.lock().expect("never poisoned");
        let mut mel = self.mel.lock().expect("never poisoned");
        let row = stft.total;
        if let Some(spectrum) = spectrum {
            stft.push(&spectrum.stft_db);
            mel.push_supported(&spectrum.mel_db, supported);
            match self.known.back_mut() {
                Some(range) if range.end == row => range.end += 1,
                _ => self.known.push_back(row..row + 1),
            }
        } else {
            stft.skip();
            mel.skip();
        }
        let oldest = (row + 1).saturating_sub(HISTORY as u64);
        while self
            .known
            .pop_front_if(|range| range.end <= oldest)
            .is_some()
        {}
    }

    /// A copy that later rows cannot change.
    fn snapshot(&self) -> Self {
        let copy = |ring: &Mutex<Ring>| {
            let ring = ring.lock().expect("never poisoned");
            Arc::new(Mutex::new(ring.clone()))
        };
        Self {
            projection: self.projection,
            stft: copy(&self.stft),
            mel: copy(&self.mel),
            known: self.known.clone(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Peak {
    pub level: Option<f32>,
    /// Why there is nothing for a part of this time, or for all of it.
    pub gap: Option<Gap>,
    /// Whether the analysis has no data for this frequency.
    pub unsupported: bool,
}

impl Peak {
    /// For people. What lies at the ends of the stored range is only known to be beyond them, so
    /// it does not get an exact number.
    pub fn text(self, unit: &str) -> String {
        let (low, high) = STORED_DB;
        match self.level {
            None if self.unsupported => "no data at this FFT size".to_owned(),
            None => self.gap.map_or("no data", Gap::text).to_owned(),
            Some(level) => {
                let text = if level <= low + 0.01 {
                    format!("\u{2264} {}", number(low, 0))
                } else if level >= high - 0.01 {
                    format!("\u{2265} {}", number(high, 0))
                } else {
                    number(level, 1)
                };
                let note = match self.gap {
                    Some(Gap::Lost) => ", beside a gap with input loss",
                    Some(Gap::Unanalysed) => ", some not analysed",
                    _ => "",
                };
                format!("{text} {unit}{note}")
            }
        }
    }
}

fn slot(row: u64) -> usize {
    (row % HISTORY as u64) as usize
}

/// 0 is what an empty slot holds.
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
    /// The projections that the engine is asked for, as far as there is memory for them.
    wanted: Vec<Projection>,
    /// At least one, and besides those above others that were shown before, as long as there is
    /// memory for them.
    histories: Vec<History>,
    /// Number of the first row of the newest source.
    first: u64,
    /// Where the rows of all rings lie in time, and what the input was. It also knows a source of
    /// which nothing has arrived yet, unlike the rows.
    pub timeline: Timeline,
    /// Counts the engines, because each of them starts its epochs from the beginning.
    engine: u32,
    /// Right edge of the spectrograms on the axis of the timeline, slightly behind the input.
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
            wanted: vec![Projection::Stereo],
            histories: vec![History::new(Projection::Stereo, 1025, 0)],
            first: 0,
            timeline: Timeline::new(512, 2048, 48_000),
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
        Self {
            status: self.status.clone(),
            stream: self.stream.clone(),
            wanted: self.wanted.clone(),
            histories: self.histories.iter().map(History::snapshot).collect(),
            timeline: self.timeline.clone(),
            scope: self.scope.clone(),
            stereo: self.stereo.clone(),
            meters: self.meters.clone(),
            ..*self
        }
    }

    pub fn sample_rate(&self) -> u32 {
        self.timeline.sample_rate()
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
        self.status = status;
        let Status::Running {
            source,
            epoch,
            format,
            ..
        } = &self.status
        else {
            return;
        };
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
            self.end_source();
        }
    }

    /// What is on screen belongs to an earlier source from now on, although nothing of the new one
    /// has arrived.
    fn end_source(&mut self) {
        let stream = self.stream.as_ref();
        let (epoch, rate) = stream.map_or((0, self.sample_rate()), |stream| {
            (stream.epoch, stream.format.sample_rate)
        });
        if rate != self.sample_rate() {
            // Samples of another length cannot share an axis.
            self.restart(self.bins(), self.timeline.hop() as usize, rate);
        }
        let era = Era {
            engine: self.engine,
            epoch,
        };
        let name = self.label().unwrap_or_default().to_owned();
        self.timeline.begin(era, &name);
        self.first = self.timeline.total();
        if self.is_mono() {
            self.timeline.mark_mono();
        }
    }

    /// Starts an empty history of rows with another format. The old rings stay as they are for a
    /// picture that is about to be drawn from them.
    fn restart(&mut self, bins: usize, hop: usize, sample_rate: u32) {
        let first = self.wanted.first().copied().unwrap_or_default();
        self.histories = vec![History::new(first, bins, 0)];
        self.timeline = Timeline::new(hop, 2 * bins.saturating_sub(1), sample_rate);
        self.edge = 0.0;
    }

    fn bins(&self) -> usize {
        let ring = self.histories[0].stft.lock().expect("never poisoned");
        ring.bins
    }

    fn history(&self, projection: Projection) -> Option<&History> {
        let mut histories = self.histories.iter();
        histories.find(|history| history.projection == projection)
    }

    /// The history to show for a projection, and the first row that is about it. One without a
    /// history of its own shows the only channel of a mono source from another one.
    fn source_of(&self, projection: Projection) -> (&History, u64) {
        if let Some(own) = self.history(projection) {
            return (own, 0);
        }
        let mut wanted = self.wanted.iter().filter_map(|it| self.history(*it));
        match wanted.next().filter(|_| self.is_mono()) {
            Some(other) => (other, self.first),
            None => (&self.histories[0], u64::MAX),
        }
    }

    /// The rows for a projection. Only [`Self::columns`] tells which of them are about it.
    pub fn ring(&self, projection: Projection, mel: bool) -> &Arc<Mutex<Ring>> {
        let (history, _) = self.source_of(projection);
        if mel { &history.mel } else { &history.stft }
    }

    /// What the columns of a picture show of a projection, and whether each of them would show more
    /// of another one.
    pub fn columns(&self, projection: Projection, strip: &Strip) -> (Vec<Column>, Vec<bool>) {
        let all = self.timeline.columns(strip);
        let mut columns = all.clone();
        let (history, first) = self.source_of(projection);
        let known = history.known.iter().filter(|range| range.end > first);
        let known = known.map(|range| range.start.max(first)..range.end);
        self.timeline.restrict(&mut columns, &known.collect());
        let pairs = all.iter().zip(&columns);
        let missing = pairs.map(|(all, own)| all.count > 0 && own.count == 0);
        let missing = missing.collect();
        (columns, missing)
    }

    /// The part of a row that belongs into the history of a projection. All of them show the only
    /// channel of a mono source.
    fn part<'a>(&self, row: &'a SpectrumRow, projection: Projection) -> Option<&'a Spectrum> {
        if self.is_mono() {
            let asked = self.wanted.contains(&projection);
            return row.spectra.first().filter(|_| asked);
        }
        let mut spectra = row.spectra.iter();
        spectra.find(|spectrum| spectrum.projection == projection)
    }

    /// Makes histories for what is asked for and has arrived. Those that nobody asks for any longer
    /// give way if there is not enough memory.
    fn admit(&mut self, row: &SpectrumRow, total: u64) {
        let bins = self.bins();
        let room = room_for(2 * bins.saturating_sub(1));
        for projection in self.wanted.clone() {
            if self.history(projection).is_some() || self.part(row, projection).is_none() {
                continue;
            }
            if self.histories.len() >= room {
                let histories = self.histories.iter().enumerate();
                let spare = histories
                    .filter(|(_, history)| !self.wanted.contains(&history.projection))
                    .min_by_key(|(_, history)| history.known.back().map(|range| range.end));
                let Some((spare, _)) = spare else {
                    return;
                };
                self.histories.remove(spare);
            }
            self.histories.push(History::new(projection, bins, total));
        }
    }

    /// Returns whether the row belongs to the current source.
    fn push_row(&mut self, row: &SpectrumRow) -> bool {
        if self.stream.is_some() && !self.belongs(row.centre) {
            return false;
        }
        // A row without spectra goes with those of any FFT size.
        let own = self.bins();
        let bins = row.spectra.first().map_or(own, |it| it.stft_db.len());
        let (hop, rate) = (self.timeline.hop() as usize, self.sample_rate());
        if (own, hop, rate) != (bins, row.hop, row.sample_rate) {
            // Rows of another format cannot be compared, so their time is forgotten with them.
            self.restart(bins, row.hop, row.sample_rate);
            if self.stream.is_some() {
                self.end_source();
            }
        }
        let total = self.timeline.total();
        if !self.timeline.push(self.moment(row.centre), row.gap_before) {
            return false;
        }
        self.admit(row, total);
        let mut histories = std::mem::take(&mut self.histories);
        for history in &mut histories {
            history.push(self.part(row, history.projection), &row.mel_supported);
        }
        let wanted = &self.wanted;
        let is_empty = |it: &History| it.known.is_empty() && !wanted.contains(&it.projection);
        if let Some(at) = histories.iter().position(is_empty)
            && histories.len() > 1
        {
            // Nothing of it is left. Others follow with the next row.
            histories.remove(at);
        }
        self.histories = histories;
        true
    }

    /// Notes that the input is known up to a stamp.
    fn hear(&mut self, end: Stamp) {
        if self.belongs(end) {
            self.timeline.heard(self.moment(end));
        }
    }

    /// Whether the frame belongs to the current source, and that has two channels.
    fn takes_stereo(&self, frame: &StereoFrame) -> bool {
        let stream = self.stream.as_ref();
        let two = stream.is_some_and(|stream| stream.format.channels == Channels::Stereo);
        two && self.belongs(frame.end)
    }

    fn push_stereo(&mut self, frame: StereoFrame) {
        self.hear(frame.end);
        self.stereo_frames += 1;
        self.stereo.push_back((self.stereo_frames, frame));
        if self.stereo.len() > 32 {
            self.stereo.pop_front();
        }
    }

    fn set_scope(&mut self, frame: ScopeFrame) {
        self.hear(Stamp {
            frame: frame.start.frame + frame.samples.len() as u64,
            ..frame.start
        });
        self.scope = Some(frame);
    }

    fn set_meters(&mut self, meters: Meters) {
        self.hear(meters.end);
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
    /// Counts the holds, because a place in one of them means nothing in another.
    number: u32,
    clock: f64,
}

/// The part of a frozen picture that is on screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Viewpoint {
    hold: u32,
    pub edge: f64,
}

pub struct Live {
    pub sources: Vec<SourceInfo>,
    signal: Signal,
    /// The moment on screen while frozen. The signal itself goes on behind it.
    held: Option<Held>,
    holds: u32,
    last: f64,
    /// Seconds of display time.
    clock: f64,
    /// Length of the oscilloscope in milliseconds.
    pub scope_ms: f32,
    pub audit: Audit,
    /// Projections on screen that there is no memory for.
    refused: Vec<Projection>,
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
            holds: 0,
            last: 0.0,
            clock: 0.0,
            scope_ms: AnalysisConfig::default().scope_ms,
            audit: Audit::default(),
            refused: Vec::new(),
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

    /// Notes which projections are on screen. Returns those that the engine should compute: as many
    /// as there is memory for, and first the ones that it computes already.
    pub fn want(&mut self, shown: &[Projection], fft_size: usize) -> &[Projection] {
        let old = std::mem::take(&mut self.signal.wanted);
        let known = old.iter().filter(|it| shown.contains(it));
        let new = shown.iter().filter(|it| !old.contains(it));
        let (room, all) = (room_for(fft_size), known.chain(new));
        self.signal.wanted = all.clone().take(room).copied().collect();
        self.refused = all.skip(room).copied().collect();
        &self.signal.wanted
    }

    /// Whether there is no memory for a projection that is on screen.
    pub fn refuses(&self, projection: Projection) -> bool {
        self.refused.contains(&projection)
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

    /// The position that counts as now in a picture. A frozen one can show an earlier part.
    pub fn newest_edge(&self, linked: bool) -> f64 {
        let held = self.held.as_ref().filter(|_| linked);
        held.map_or(self.signal.edge, |held| held.signal.timeline.end())
    }

    /// Holds the picture up to the newest known input, where all readings end. Returns `false` if
    /// nothing of the current source has arrived: an earlier one must not be held in its name.
    /// Neither can the picture be held without a running source, because it would go on saying so
    /// when there is one again.
    pub fn freeze(&mut self) -> bool {
        if !self.signal.is_running() || self.signal.timeline.era().is_none() {
            return false;
        }
        let mut signal = self.signal.snapshot();
        signal.edge = signal.timeline.end();
        self.holds += 1;
        self.held = Some(Held {
            signal,
            number: self.holds,
            clock: self.clock,
        });
        true
    }

    pub fn viewpoint(&self) -> Option<Viewpoint> {
        self.held.as_ref().map(|held| Viewpoint {
            hold: held.number,
            edge: held.signal.edge,
        })
    }

    /// Whether the frozen picture is the one that this place was in.
    pub fn has(&self, viewpoint: Viewpoint) -> bool {
        self.viewpoint()
            .is_some_and(|now| now.hold == viewpoint.hold)
    }

    /// Moves the right edge of the frozen picture. `span` is the length on screen in samples, and at
    /// least half of them stay within what is held. A short history can be looked at closely too.
    pub fn look_at(&mut self, edge: f64, span: f64) {
        if let Some(held) = &mut self.held {
            let newest = held.signal.timeline.end();
            let oldest = held.signal.timeline.oldest() as f64 + span / 2.0;
            let edge = edge.max(oldest.min(newest)).min(newest).round();
            held.signal.edge = edge;
        }
    }

    /// Goes back to the newest signal. What arrived in the meantime is already in the history.
    pub fn resume(&mut self) {
        if self.held.take().is_some() {
            let timeline = &self.signal.timeline;
            self.signal.edge = (timeline.end() - LAG * timeline.hop()).max(0.0);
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
        self.signal.end_source();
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
        let (newest, hop) = (signal.timeline.end(), signal.timeline.hop());
        let target = newest - LAG * hop;
        signal.edge += elapsed * f64::from(signal.sample_rate());
        signal.edge += (target - signal.edge) * (elapsed * 4.0).min(1.0);
        signal.edge = signal.edge.clamp(newest - 12.0 * hop, newest).round();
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
            Event::Spectrum(row) if signal.push_row(&row) => Parts::SPECTRA,
            Event::Scope(frame) if signal.belongs(frame.start) => {
                signal.set_scope(frame);
                Parts::SCOPE
            }
            Event::Stereo(frame) if signal.takes_stereo(&frame) => {
                signal.push_stereo(frame);
                Parts::STEREO
            }
            Event::Meters(meters) if signal.belongs(meters.end) => {
                signal.set_meters(meters);
                Parts::METERS
            }
            // Late data of an earlier source.
            Event::Spectrum(_) | Event::Scope(_) | Event::Stereo(_) | Event::Meters(_) => {
                return Parts::NONE;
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
    /// One bit for each projection that has to be computed for them.
    projections: u8,
}

impl Shown {
    pub const ALL: Self = Self {
        linked: Parts::ALL,
        own: Parts::ALL,
        projections: 0,
    };

    pub fn add(&mut self, parts: Parts, linked: bool) {
        if linked {
            self.linked |= parts;
        } else {
            self.own |= parts;
        }
    }

    pub fn ask(&mut self, projection: Projection) {
        self.projections |= 1 << projection as u8;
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
    /// What the engine was asked for last.
    observed: Option<Vec<Projection>>,
}

impl Feed {
    pub fn new(engine: Box<dyn Engine>) -> Self {
        Self {
            engine: Some(engine),
            files: None,
            live: Live::new(),
            windows: vec![(ViewportId::ROOT, Shown::ALL)],
            observed: None,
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
        self.observed = None;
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

    /// What the engine was asked for last.
    #[cfg(test)]
    pub fn observed(&self) -> &[Projection] {
        self.observed.as_deref().unwrap_or_default()
    }

    /// Asks the engine for what all windows show together, if that is something else than before.
    pub fn observe(&mut self, fft_size: usize) {
        let shown = self.windows.iter().map(|(_, shown)| shown.projections);
        let shown = shown.fold(0, |all, own| all | own);
        let on_screen = |it: &Projection| shown & (1 << *it as u8) != 0;
        let shown: Vec<_> = Projection::ALL.into_iter().filter(on_screen).collect();
        let wanted = self.live.want(&shown, fft_size);
        if self.observed.as_deref() != Some(wanted) {
            let wanted = wanted.to_vec();
            self.observed = Some(wanted.clone());
            self.send(Command::Observe(wanted));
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
    use crate::time::{KEPT, Place, Strip};

    pub fn spectrum(projection: Projection, level: f32) -> Spectrum {
        Spectrum {
            projection,
            stft_db: vec![level; 1025].into(),
            mel_db: vec![level; MEL_BANDS].into(),
        }
    }

    pub fn row(epoch: u64, frame: u64, level: f32) -> SpectrumRow {
        SpectrumRow {
            centre: Stamp { epoch, frame },
            sample_rate: 48_000,
            hop: 512,
            gap_before: false,
            spectra: vec![spectrum(Projection::Stereo, level)],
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
        let push = |ring: &mut Ring, rows| (0..rows).for_each(|_| ring.push(&[0.0; 4]));
        push(&mut ring, 3);
        assert_eq!(ring.unseen(0, 3), [0..3, 0..0]);
        assert_eq!(ring.unseen(2, 3), [2..3, 0..0]);
        assert_eq!(ring.unseen(3, 3), [3..3, 0..0]);
        // A picture from before the newest rows, and one from before those already uploaded.
        assert_eq!(ring.unseen(1, 2), [1..2, 0..0]);
        assert!(ring.unseen(3, 2).iter().all(Range::is_empty));

        push(&mut ring, HISTORY - 4);
        let seen = ring.total();
        push(&mut ring, 3);
        assert_eq!(ring.unseen(seen, seen + 3), [HISTORY - 1..HISTORY, 0..2]);
        // A viewer that missed more than the ring holds gets all of it once.
        push(&mut ring, HISTORY);
        let [first, second] = ring.unseen(0, ring.total());
        assert_eq!(first.len() + second.len(), HISTORY);
    }

    #[test]
    fn old_rows_are_forgotten() {
        let mut ring = Ring::new(1, 0);
        ring.push(&[-6.0]);
        assert!((ring.level(0, 0).unwrap() + 6.0).abs() < 0.01);
        assert_eq!(ring.level(1, 0), None);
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
        let meters = |epoch| {
            Event::Meters(Meters {
                end: Stamp { epoch, frame: 1 },
                ..Default::default()
            })
        };
        assert_eq!(redrawn(meters(1)), [main]);
        assert_eq!(redrawn(meters(0)), []);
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
        feed.live.apply(Event::Spectrum(row(2, 0, -10.0)));
        assert!(feed.live.freeze());
        let mut redrawn = |event: Event| {
            source.emit(event);
            let changed = feed.drain();
            feed.affected(changed).collect::<Vec<_>>()
        };
        assert_eq!(redrawn(Event::Spectrum(row(2, 512, -10.0))), [new]);
        assert_eq!(redrawn(Event::Spectrum(row(1, 512, -10.0))), []);
        assert_eq!(redrawn(meters(2)), []);
        assert_eq!(redrawn(Event::Sources(Vec::new())).len(), 4);
    }

    #[test]
    fn a_frozen_picture_can_be_looked_through_within_its_limits() {
        let mut live = Live::new();
        live.apply(running("output:1.5", 1, Channels::Stereo));
        for index in 0..5000 {
            live.apply(Event::Spectrum(row(1, index * 512, -10.0)));
        }
        live.advance(0.1);
        let at = |row: u64| (row * 512) as f64;
        live.look_at(at(3000), at(100));
        assert!(
            live.view().edge > at(4980),
            "only a frozen picture can be moved"
        );
        live.freeze();
        let newest = live.view().edge;
        live.look_at(at(3000), at(100));
        assert_eq!(
            (live.view().edge, live.newest_edge(true)),
            (at(3000), newest)
        );
        live.look_at(0.0, at(100));
        assert_eq!(live.view().edge, at(5000 - KEPT) - 256.0 + at(50));
        live.look_at(at(9999), at(100));
        assert_eq!(live.view().edge, newest);

        // A panel with its own time goes on meanwhile.
        live.look_at(at(3000), at(100));
        let clock = live.clock(true);
        for index in 5000..5010 {
            live.apply(Event::Spectrum(row(1, index * 512, -20.0)));
        }
        live.advance(0.2);
        assert!(live.seen(false).edge > newest && live.clock(false) > clock);
        assert_eq!((live.seen(true).edge, live.clock(true)), (at(3000), clock));
        assert!(live.is_scrolling(false) == live.now().is_running());
        assert!(!live.is_scrolling(true));
        live.resume();
        assert_eq!(live.view().edge, at(5009) + 1024.0 - LAG * 512.0);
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

    /// Position of a sample of the first engine.
    fn place(signal: &Signal, epoch: u64, frame: u64) -> f64 {
        match signal.timeline.find(signal.moment(Stamp { epoch, frame })) {
            Place::At(position) => position,
            other => panic!("{epoch}, {frame}: {other:?}"),
        }
    }

    fn end_of(signal: &Signal) -> Moment {
        let end = signal.timeline.moment(signal.timeline.end());
        end.expect("something has arrived")
    }

    #[test]
    fn a_hold_reaches_the_newest_input_and_marks_what_is_not_analysed() {
        let mut live = Live::new();
        live.apply(running("output:1.5", 1, Channels::Stereo));
        for index in 0..=96 {
            live.apply(Event::Spectrum(row(1, 1024 + index * 512, -30.0)));
        }
        let start = Stamp {
            epoch: 1,
            frame: 50_240,
        };
        live.apply(Event::Scope(ScopeFrame {
            start,
            sample_rate: 48_000,
            trigger: None,
            samples: vec![[0.5, -0.5]; 960].into(),
        }));
        live.apply(Event::Meters(Meters {
            end: Stamp {
                epoch: 1,
                frame: 51_300,
            },
            ..Default::default()
        }));
        live.advance(1.0);
        assert!(live.view().edge < 51_300.0, "it scrolls a little behind");
        assert!(live.freeze());
        // Everything that has a reading is within reach, not only the rows.
        let held = live.view();
        assert_eq!(held.edge, 51_300.0);
        assert_eq!(end_of(held).frame, 51_300);
        assert!(place(held, 1, 50_240) < held.edge);
        live.look_at(f64::MAX, 48_000.0);
        assert_eq!(live.view().edge, 51_300.0);
        // The last row is centred at 50176. What follows is neither stretched nor silent.
        let timeline = &live.view().timeline;
        let gap = |frame: f64| timeline.columns(&Strip::new(frame + 1.0, 1.0, 1))[0].gap();
        assert_eq!(gap(50_300.0), None);
        assert_eq!(gap(50_500.0), Some(Gap::Pending));
    }

    #[test]
    fn only_a_running_source_can_be_held() {
        let mut live = Live::new();
        live.apply(running("output:1.5", 1, Channels::Stereo));
        live.apply(Event::Spectrum(row(1, 1024, -30.0)));
        // One from before stays, whatever happens to the source.
        assert!(live.freeze());
        for status in [
            Status::Connecting,
            Status::Idle,
            Status::Error("no PipeWire".to_owned()),
            Status::Lost {
                label: "Player".to_owned(),
            },
        ] {
            live.apply(Event::Status(status.clone()));
            assert!(live.view().is_running(), "{status:?}");
            live.resume();
            assert!(!live.freeze(), "{status:?}");
            // The same run goes on, and its picture is still there.
            live.apply(running("output:1.5", 1, Channels::Stereo));
            assert!(live.freeze(), "{status:?}");
        }
    }

    #[test]
    fn a_hold_never_shows_an_old_source_under_a_new_name() {
        let mut live = Live::new();
        live.apply(running("output:1.5", 1, Channels::Stereo));
        for index in 0..100 {
            live.apply(Event::Spectrum(row(1, index * 512, -30.0)));
        }
        live.advance(0.5);
        assert!(live.freeze());
        // A hold from before the switch stays what it was.
        let edge = live.view().edge;
        live.apply(running("output:2.1", 2, Channels::Stereo));
        let held = live.view();
        assert_eq!(held.stream.as_ref().unwrap().epoch, 1);
        assert!(held.timeline.age(edge - 5000.0, edge).is_some());
        live.resume();

        // Nothing of the new source has arrived.
        assert!(!live.freeze(), "an old picture under a new name");
        // What is still on screen is no longer recent, but earlier.
        let now = live.now();
        let old = place(now, 1, 50 * 512);
        assert_eq!(now.timeline.age(old, now.timeline.end()), None);
        assert_eq!(now.timeline.earlier_source(old), Some("Review"));
        // Rows that were on their way still have the old name on them.
        assert_eq!(
            live.apply(Event::Spectrum(row(1, 100 * 512, 0.0))),
            Parts::NONE
        );

        // Its first readings can come before its first row.
        live.apply(Event::Meters(Meters {
            end: Stamp {
                epoch: 2,
                frame: 1600,
            },
            ..Default::default()
        }));
        assert!(live.freeze());
        let held = live.view();
        assert_eq!(end_of(held).era.epoch, 2);
        let old = place(held, 1, 50 * 512);
        assert_eq!(held.timeline.age(old, held.edge), None);
        assert_eq!(held.timeline.earlier_source(old), Some("Review"));
        live.resume();

        // The same goes for another engine, before it says anything.
        live.reconnect();
        assert!(!live.freeze());
        live.apply(running("output:2.1", 1, Channels::Stereo));
        assert!(!live.freeze());
    }

    #[test]
    fn late_readings_of_an_earlier_source_change_nothing() {
        let mut live = Live::new();
        live.apply(running("output:1.5", 1, Channels::Stereo));
        live.apply(running("output:2.1", 2, Channels::Stereo));
        live.apply(Event::Spectrum(row(2, 1024, -80.0)));
        let end = live.now().timeline.end();
        live.apply(Event::Meters(Meters {
            end: Stamp {
                epoch: 1,
                frame: 9000,
            },
            channels: vec![ChannelMeter {
                peak_dbfs: -2.0,
                ..Default::default()
            }],
            ..Default::default()
        }));
        assert!(live.now().meters.is_none() && !live.now().was_heard());
        // A repeated row takes no place in the rings, which would then disagree with the axis.
        live.apply(Event::Spectrum(row(2, 1024, -10.0)));
        assert_eq!((total(live.now()), live.now().timeline.end()), (1, end));
        assert_eq!(level(live.now(), 0), Some(-80.0));
    }

    #[test]
    fn another_sample_rate_starts_a_new_axis_at_once() {
        let mut live = Live::new();
        live.apply(running("output:1.5", 1, Channels::Stereo));
        live.apply(Event::Spectrum(row(1, 1024, -30.0)));
        let old = Arc::clone(live.now().ring(Projection::Stereo, false));
        let Event::Status(Status::Running {
            label,
            source,
            mut format,
            ..
        }) = running("output:1.5", 2, Channels::Stereo)
        else {
            unreachable!()
        };
        format.sample_rate = 96_000;
        live.apply(Event::Status(Status::Running {
            label,
            source,
            epoch: 2,
            format,
        }));
        // Readings come before the first row, and count samples of half the length.
        live.apply(Event::Meters(Meters {
            end: Stamp {
                epoch: 2,
                frame: 96_000,
            },
            ..Default::default()
        }));
        let now = live.now();
        assert_eq!((now.sample_rate(), total(now)), (96_000, 0));
        let half = now.timeline.age(place(now, 2, 95_040), now.timeline.end());
        assert!((half.unwrap() - 0.01).abs() < 1e-9, "{half:?}");
        // A picture that is about to be drawn still has its rows.
        assert_eq!(old.lock().unwrap().total(), 1);
        let mut first = row(2, 96_512, -10.0);
        first.sample_rate = 96_000;
        live.apply(Event::Spectrum(first));
        assert_eq!(total(live.now()), 1);
        assert_eq!(end_of(live.now()).frame, 96_512 + 1024);

        // Another FFT size within the same source keeps its times.
        let mut other = row(2, 200_000, -10.0);
        (other.sample_rate, other.spectra[0].stft_db) = (96_000, vec![-10.0; 513].into());
        live.apply(Event::Spectrum(other));
        let now = live.now();
        assert_eq!(total(now), 1);
        assert_eq!(
            now.timeline.moment(place(now, 2, 200_000)).unwrap().frame,
            200_000
        );
        assert_eq!(now.timeline.earlier_source(place(now, 2, 200_000)), None);
        assert!(live.freeze());
    }

    fn total(signal: &Signal) -> u64 {
        let ring = signal.ring(Projection::Stereo, false);
        ring.lock().unwrap().total()
    }

    fn level(signal: &Signal, row: u64) -> Option<f32> {
        let ring = signal.ring(Projection::Stereo, false);
        ring.lock().unwrap().level(row, 0).map(f32::round)
    }

    /// A row with one level for each projection.
    pub fn row_of(epoch: u64, frame: u64, levels: &[(Projection, f32)]) -> SpectrumRow {
        let spectra = levels.iter().map(|(it, level)| spectrum(*it, *level));
        SpectrumRow {
            spectra: spectra.collect(),
            ..row(epoch, frame, 0.0)
        }
    }

    /// What a picture of all rows shows of a projection, one column for each row. `None` is not
    /// analysed.
    fn picture(signal: &Signal, projection: Projection, rows: usize) -> Vec<Option<f32>> {
        let strip = Strip::new(signal.timeline.end() - 768.0, rows as f64 * 512.0, rows);
        let (columns, missing) = signal.columns(projection, &strip);
        let ring = signal.ring(projection, false).lock().unwrap();
        let level = |(column, missing): (&Column, &bool)| {
            assert_eq!(column.count, u32::from(!missing));
            assert_eq!(column.gap(), missing.then_some(Gap::Unanalysed));
            let stored = (!missing).then(|| ring.stored(column.first, 0))?;
            Some(dequantize(f32::from(stored)).round())
        };
        columns.iter().zip(&missing).map(level).collect()
    }

    #[test]
    fn every_projection_has_its_own_history_on_the_same_axis() {
        use Projection::{Left, Side, Stereo};
        let mut live = Live::new();
        live.apply(running("output:1.5", 1, Channels::Stereo));
        let mut frame = 1024;
        let mut play = |live: &mut Live, wanted: &[Projection], levels: &[_], rows: usize| {
            live.want(wanted, 2048);
            for _ in 0..rows {
                live.apply(Event::Spectrum(row_of(1, frame, levels)));
                frame += 512;
            }
        };
        play(&mut live, &[Stereo], &[(Stereo, -10.0)], 3);
        play(&mut live, &[Left, Side], &[(Left, -20.0), (Side, -30.0)], 2);
        play(&mut live, &[], &[], 1);
        play(
            &mut live,
            &[Stereo, Left],
            &[(Stereo, -40.0), (Left, -50.0)],
            2,
        );
        let (a, b, c) = (Some(-10.0), Some(-20.0), Some(-30.0));
        let (d, e) = (Some(-40.0), Some(-50.0));
        let now = |live: &Live, it| picture(live.now(), it, 8);
        assert_eq!(now(&live, Stereo), [a, a, a, None, None, None, d, d]);
        assert_eq!(now(&live, Left), [None, None, None, b, b, None, e, e]);
        assert_eq!(now(&live, Side), [None, None, None, c, c, None, None, None]);
        // One that was never asked for shows nothing, and not another one.
        assert_eq!(now(&live, Projection::Mid), [None; 8]);

        // A held picture keeps what it has while the rest goes on.
        assert!(live.freeze());
        // Longer than the rings, so that every slot is written again.
        play(&mut live, &[Side], &[(Side, -60.0)], HISTORY);
        play(&mut live, &[Stereo], &[(Stereo, -70.0)], 2);
        assert_eq!(
            picture(live.view(), Left, 8),
            [None, None, None, b, b, None, e, e]
        );
        assert_eq!(
            now(&live, Stereo),
            [vec![None; 6], vec![Some(-70.0); 2]].concat()
        );
        // Nothing of the left channel is kept any longer, so neither is its memory.
        assert!(live.now().history(Left).is_none() && live.now().history(Side).is_some());
        // Several rows in one column: only the known ones count, and the rest is named.
        let strip = Strip::new(live.now().timeline.end() - 768.0, 8.0 * 512.0, 1);
        let column = live.now().columns(Stereo, &strip).0[0];
        assert_eq!((column.count, column.gap()), (2, Some(Gap::Unanalysed)));

        // A hole between two parts holds nothing of the loud rows that had its slots before.
        play(&mut live, &[Left], &[(Left, -5.0)], HISTORY);
        play(&mut live, &[Left], &[(Left, -80.0)], 1);
        play(&mut live, &[], &[], 4);
        play(&mut live, &[Left], &[(Left, -80.0)], 1);
        let strip = Strip::new(live.now().timeline.end() - 768.0, 6.0 * 512.0, 1);
        let column = live.now().columns(Left, &strip).0[0];
        assert_eq!(column.count, 6);
        let ring = live.now().ring(Left, false).lock().unwrap();
        let slots = (0..6).map(|row| (column.first + row) % HISTORY as u32);
        let loudest = slots.map(|slot| ring.stored(slot, 0)).max().unwrap();
        assert_eq!(dequantize(f32::from(loudest)).round(), -80.0);
    }

    #[test]
    fn a_projection_goes_on_through_a_mono_source() {
        use Projection::{Side, Stereo};
        let mut live = Live::new();
        live.want(&[Side], 2048);
        live.apply(running("output:1.5", 1, Channels::Stereo));
        live.apply(Event::Spectrum(row_of(1, 1024, &[(Side, -10.0)])));
        live.apply(running("input:1.5", 2, Channels::Mono));
        live.apply(Event::Spectrum(row_of(2, 1024, &[(Stereo, -20.0)])));
        let now = live.now();
        let ring = now.ring(Side, false).lock().unwrap();
        assert_eq!(ring.level(0, 0).map(f32::round), Some(-10.0));
        assert_eq!(ring.level(1, 0).map(f32::round), Some(-20.0));
        let mono = |epoch| now.timeline.is_mono_at(place(now, epoch, 1024));
        assert_eq!([mono(1), mono(2)], [false, true]);
    }

    #[test]
    fn a_mono_source_needs_only_one_place() {
        use Projection::{Left, Side, Stereo};
        let mut live = Live::new();
        live.apply(running("output:1.5", 1, Channels::Stereo));
        // Something that was shown before still has its history, but no part in what follows.
        live.apply(Event::Spectrum(row_of(1, 1024, &[(Stereo, -10.0)])));
        assert_eq!(live.want(&[Left, Side], 8192), [Left]);
        let both = [(Left, -30.0), (Side, -40.0)];
        live.apply(Event::Spectrum(row_of(1, 1536, &both[..1])));
        live.apply(running("input:1.5", 2, Channels::Mono));
        for index in 0..4 {
            let mono = row_of(2, 1024 + index * 512, &[(Stereo, -20.0)]);
            live.apply(Event::Spectrum(mono));
        }
        assert!(live.refuses(Side));
        assert!(live.freeze());
        for signal in [live.now(), live.view()] {
            for projection in [Left, Side] {
                let mono = picture(signal, projection, 4);
                assert_eq!(mono, [Some(-20.0); 4], "{projection:?}");
            }
            // What came before was another source, whose side nobody knows.
            let strip = Strip::new(place(signal, 1, 1536) + 256.0, 512.0, 1);
            assert_eq!(
                signal.columns(Side, &strip).0[0].gap(),
                Some(Gap::Unanalysed)
            );
            assert_eq!(signal.columns(Left, &strip).0[0].count, 1);
        }
        // With two channels again there is none for it.
        live.resume();
        live.apply(running("output:1.5", 3, Channels::Stereo));
        live.apply(Event::Spectrum(row_of(3, 1024, &both[..1])));
        assert_eq!(picture(live.now(), Side, 1), [None]);
    }

    /// Memory of all histories, held ones included.
    fn memory(live: &Live) -> usize {
        let held = live.held.iter().map(|held| &held.signal);
        let histories = held.chain([&live.signal]).flat_map(|it| &it.histories);
        let bytes = |ring: &Mutex<Ring>| ring.lock().unwrap().data.len() * size_of::<u16>();
        histories.map(|it| bytes(&it.stft) + bytes(&it.mel)).sum()
    }

    #[test]
    fn all_histories_together_stay_within_their_memory() {
        let sized = |frame, wanted: &[Projection], fft_size: usize| {
            let mut row = row_of(
                1,
                frame,
                &wanted.iter().map(|it| (*it, -20.0)).collect::<Vec<_>>(),
            );
            for spectrum in &mut row.spectra {
                spectrum.stft_db = vec![-20.0; fft_size / 2 + 1].into();
            }
            row
        };
        let mut live = Live::new();
        live.apply(running("output:1.5", 1, Channels::Stereo));
        let mut frame = 100_000;
        for (fft_size, room) in [(8192, 1), (1024, 5), (4096, 2), (2048, 5), (8192, 1)] {
            assert_eq!(room_for(fft_size), room);
            // One after the other, as when somebody tries them all, and then all at once.
            let mut all: Vec<_> = Projection::ALL.map(|it| vec![it]).into();
            all.push(Projection::ALL.to_vec());
            for (index, shown) in all.iter().enumerate() {
                let before = live.now().wanted.clone();
                let wanted = live.want(shown, fft_size).to_vec();
                assert_eq!(wanted.len(), room.min(shown.len()));
                let refused = shown.iter().filter(|it| live.refuses(**it)).count();
                assert_eq!(wanted.len() + refused, shown.len());
                // Whoever had a place keeps it.
                let stays = before.iter().filter(|it| shown.contains(it)).take(room);
                assert!(stays.into_iter().all(|it| wanted.contains(it)));
                // Rows of the last FFT size can still be on their way.
                let late = (index == 0).then_some(2048);
                for size in late.into_iter().chain([fft_size]) {
                    live.apply(Event::Spectrum(sized(frame, &wanted, size)));
                    frame += 512;
                    assert!(memory(&live) <= 2 * BUDGET, "{}", memory(&live));
                }
                assert!(wanted.iter().all(|it| live.now().history(*it).is_some()));
                assert!(live.freeze());
                assert!(memory(&live) <= 2 * BUDGET, "{}", memory(&live));
            }
        }
    }

    #[test]
    fn the_engine_is_asked_for_what_all_windows_show_together() {
        use Projection::{Left, Side, Stereo};
        let source = Fake::default();
        let mut feed = Feed::new(Box::new(source.clone()));
        let [main, other] = [0, 1].map(|n: u32| ViewportId::from_hash_of(n));
        feed.set_windows([main, other].into_iter());
        let asked = |feed: &mut Feed, windows: [&[Projection]; 2], fft_size| {
            for (window, projections) in [main, other].into_iter().zip(windows) {
                let mut shown = Shown::default();
                projections.iter().for_each(|it| shown.ask(*it));
                feed.set_shown(window, shown);
            }
            feed.observe(fft_size);
            let sent = source.sent.lock().unwrap().drain(..).collect::<Vec<_>>();
            let observed = sent.into_iter().map(|command| match command {
                Command::Observe(projections) => projections,
                other => panic!("{other:?}"),
            });
            observed.collect::<Vec<_>>()
        };
        assert_eq!(asked(&mut feed, [&[Stereo, Stereo], &[]], 2048), [[Stereo]]);
        assert!(asked(&mut feed, [&[], &[Stereo]], 2048).is_empty());
        let both = asked(&mut feed, [&[Side, Left], &[Left]], 2048);
        assert_eq!(both, [[Left, Side]]);
        assert_eq!(asked(&mut feed, [&[Side, Left], &[Left]], 8192), [[Left]]);
        assert_eq!(asked(&mut feed, [&[], &[]], 8192), [[]; 1]);
        // Another engine knows nothing of that.
        let demo = Fake::default();
        feed.replace(Box::new(demo.clone()));
        feed.observe(8192);
        assert!(matches!(&demo.sent.lock().unwrap()[..], [Command::Observe(it)] if it.is_empty()));
    }

    #[test]
    fn freezing_holds_the_picture_while_the_history_goes_on() {
        let mut live = Live::new();
        assert!(!live.freeze(), "there is nothing to hold yet");
        live.apply(running("output:1.5", 1, Channels::Stereo));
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
        assert_eq!(edge, 19.0 * 512.0 + 1024.0);
        assert_eq!(level(live.view(), 19), Some(-10.0));
        assert!(live.view().is_running());
        assert!(matches!(live.now().status, Status::Lost { .. }));

        live.resume();
        let newest = 20 + HISTORY as u64;
        assert_eq!(total(live.view()), newest);
        assert_eq!(live.view().edge, live.view().timeline.end() - LAG * 512.0);
        // Every row since then is there: the hold itself leaves no gap.
        for row in 20..newest {
            assert_eq!(level(live.view(), row), Some(-30.0));
        }
    }

    #[test]
    fn a_real_gap_during_a_hold_stays_visible() {
        let mut live = Live::new();
        live.apply(running("output:1.5", 1, Channels::Stereo));
        live.apply(Event::Spectrum(row(1, 1024, -10.0)));
        assert!(live.freeze());
        let mut after = row(1, 1024 + 3 * 512, -10.0);
        after.gap_before = true;
        live.apply(Event::Spectrum(after));
        live.resume();
        let now = live.view();
        assert_eq!(total(now), 2);
        let (from, to) = (place(now, 1, 1024), place(now, 1, 1024 + 3 * 512));
        assert_eq!(to - from, 3.0 * 512.0);
        let gap = |at: f64| now.timeline.columns(&Strip::new(at + 1.0, 1.0, 1))[0].gap();
        assert_eq!(
            [from, from + 700.0, to].map(gap),
            [None, Some(Gap::Lost), None]
        );
    }

    #[test]
    fn a_loss_is_not_said_to_be_where_samples_arrived() {
        // Two complete windows, and one lost sample between them.
        let mut live = Live::new();
        live.apply(running("output:1.5", 1, Channels::Stereo));
        live.apply(Event::Spectrum(row(1, 1024, -10.0)));
        let mut after = row(1, 1024 + 2049, -10.0);
        after.gap_before = true;
        live.apply(Event::Spectrum(after));
        // Sample 1500 is part of the first window, so it is known to have arrived.
        let now = live.now();
        let at = place(now, 1, 1500);
        let gap = now.timeline.columns(&Strip::new(at + 1.0, 1.0, 1))[0].gap();
        let peak = |level| Peak {
            level,
            gap,
            unsupported: false,
        };
        assert_eq!(peak(None).text("dBFS"), "analysis gap with input loss");
        let beside = peak(Some(-10.0)).text("dBFS");
        assert_eq!(beside, "\u{2212}10.0 dBFS, beside a gap with input loss");
    }

    #[test]
    fn silence_is_noticed_after_a_while() {
        let meters = |peak_dbfs| {
            Event::Meters(Meters {
                end: Stamp { epoch: 1, frame: 1 },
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
        live.apply(Event::Meters(Meters {
            end: Stamp { epoch: 1, frame: 1 },
            ..Default::default()
        }));
        assert!(live.now().meters.is_some());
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
}
