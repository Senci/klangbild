//! Latest data from the engine, ready to draw.

use std::{
    collections::{HashSet, VecDeque},
    ops::Range,
    path::PathBuf,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
        mpsc::Receiver,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

use eframe::egui::{Context, ViewportId};
use klangbild_core::{
    AnalysisConfig, AuditId, AuditReport, BandRow, BandSum, ChannelMeter, Channels, Command,
    Demand, Engine, Event, Format, MEL_BANDS, Meters, PROFILE_BANDS, PROFILE_FFT_SIZE, PROFILE_HOP,
    PROFILE_SECONDS, ProfileSource, ProfileState, Projection, ScopeFrame, Series, SourceId,
    SourceInfo, Spectrum, SpectrumRow, Stamp, Status, StereoFrame, Waker, WaveBlock, bass_bins,
};

use crate::{
    layout::{Owner, PanelId},
    local_time::{Coverage, LocalTime, Mode, Pass, Preferences},
    reference::{References, Running},
    slice::Slice,
    time::{Column, Era, Gap, Moment, Place, Strip, Timeline},
    wave::Waveform,
    widgets::number,
};

/// Rows in memory per spectrogram, about 43 s at 48 kHz. With the Mel bands, one projection takes
/// 9 MiB at an FFT size of 2048 and 33 MiB at 8192, on the GPU as well. All five with a held picture
/// of each take ten times that.
pub const HISTORY: usize = 4096;
/// Rows that are kept and copied together.
const BLOCK: usize = 64;
/// Calibrated range of stored levels, independent of what a panel displays.
pub const STORED_DB: (f32, f32) = (-110.0, 20.0);
/// Rows the display stays behind, so that uneven delivery does not make scrolling stutter.
const LAG: f64 = 3.0;

/// Stored for bins that never have data. All greater values are levels.
pub const UNSUPPORTED: u16 = 1;

/// Ring of quantized rows. The GPU texture has the same layout, so uploads are plain slices.
///
/// A copy shares its blocks with the original until one of them writes to a block. So holding a
/// picture takes no time, and memory only for what arrives afterwards.
#[derive(Clone)]
pub struct Ring {
    bins: usize,
    blocks: Vec<Arc<[u16]>>,
    /// Rows ever written.
    total: u64,
    /// The ring that this is a copy of, if any.
    origin: Weak<Mutex<Ring>>,
    /// Panels whose picture of it did not fit on the graphics card. Others can still show it,
    /// because every picture also needs something of its own there.
    pub refused: HashSet<(PanelId, u8)>,
}

impl Ring {
    /// One that starts empty after `total` rows, which count as written.
    pub fn new(bins: usize, total: u64) -> Self {
        let empty: Arc<[u16]> = vec![0; bins * BLOCK].into();
        Self {
            bins,
            blocks: vec![empty; HISTORY / BLOCK],
            total,
            origin: Weak::new(),
            refused: HashSet::new(),
        }
    }

    /// A copy that later rows of the original do not change.
    pub fn hold(ring: &Arc<Mutex<Self>>) -> Arc<Mutex<Self>> {
        let mut copy = ring.lock().expect("never poisoned").clone();
        copy.origin = Arc::downgrade(ring);
        copy.refused.clear();
        Arc::new(Mutex::new(copy))
    }

    pub fn is_copy_of(&self, other: &Weak<Mutex<Self>>) -> bool {
        self.origin.ptr_eq(other)
    }

    pub fn bins(&self) -> usize {
        self.bins
    }

    pub fn total(&self) -> u64 {
        self.total
    }

    /// The first ones of these rows that lie next to each other in memory, and how many they are.
    pub fn rows(&self, slots: &Range<usize>) -> (&[u16], usize) {
        let first = slots.start % BLOCK;
        let count = slots.len().min(BLOCK - first);
        let block = &self.blocks[slots.start / BLOCK];
        let rows = &block[first * self.bins..(first + count) * self.bins];
        (rows, count)
    }

    fn row_mut(&mut self, slot: usize) -> &mut [u16] {
        let block = Arc::make_mut(&mut self.blocks[slot / BLOCK]);
        &mut block[slot % BLOCK * self.bins..][..self.bins]
    }

    pub fn push(&mut self, levels: &[f32]) {
        let row = self.row_mut(slot(self.total));
        for (stored, level) in row.iter_mut().zip(levels) {
            *stored = quantize(*level);
        }
        self.total += 1;
    }

    /// A copy that has nothing but these rows, which are in order and still there. It shares whole
    /// blocks of them.
    fn only(&self, rows: &VecDeque<Range<u64>>) -> Self {
        let mut copy = Self::new(self.bins, self.total);
        let mut slots = vec![Vec::new(); self.blocks.len()];
        for row in rows.iter().cloned().flatten() {
            slots[slot(row) / BLOCK].push(slot(row));
        }
        for (index, slots) in slots.into_iter().enumerate() {
            let block = &self.blocks[index];
            if slots.len() == BLOCK {
                copy.blocks[index] = Arc::clone(block);
                continue;
            }
            for slot in slots {
                let from = &block[slot % BLOCK * self.bins..][..self.bins];
                copy.row_mut(slot).copy_from_slice(from);
            }
        }
        copy
    }

    /// Adds a row that holds nothing.
    fn skip(&mut self) {
        self.row_mut(slot(self.total)).fill(0);
        self.total += 1;
    }

    /// Like [`Self::push`], for a row in which some bins never have data.
    pub fn push_supported(&mut self, levels: &[f32], supported: &[bool]) {
        self.push(levels);
        let row = self.row_mut(slot(self.total - 1));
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
        let slot = slot as usize;
        self.blocks[slot / BLOCK][slot % BLOCK * self.bins + bin]
    }

    /// Level at a row counted from the first one ever, or `None` if it is gone.
    #[cfg(test)]
    pub fn level(&self, row: u64, bin: usize) -> Option<f32> {
        let held = row < self.total && self.total - row <= HISTORY as u64;
        let stored = held.then(|| self.stored(slot(row) as u32, bin))?;
        (stored > UNSUPPORTED).then(|| dequantize(f32::from(stored)))
    }
}

/// The kinds of rows that a picture can have.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layer {
    Stft,
    Mel,
    Bass,
}

impl Layer {
    pub fn series(self) -> Series {
        match self {
            Self::Stft | Self::Mel => Series::Main,
            Self::Bass => Series::Bass,
        }
    }
}

/// The levels of one projection. Its rings have a row for each one of the timeline, also where there
/// was no analysis of this projection. Rows of mono sources are in the rings of all of them.
struct History {
    projection: Projection,
    stft: Arc<Mutex<Ring>>,
    /// The bass has none.
    mel: Option<Arc<Mutex<Ring>>>,
    /// Numbers of the stereo rows that were analysed for this projection, in order.
    known: VecDeque<Range<u64>>,
}

/// Adds the number of the newest row to some that are in order, and forgets those that the rings no
/// longer have.
fn note_row(rows: &mut VecDeque<Range<u64>>, row: Option<u64>, total: u64) {
    match (row, rows.back_mut()) {
        (Some(row), Some(range)) if range.end == row => range.end += 1,
        (Some(row), _) => rows.push_back(row..row + 1),
        (None, _) => {}
    }
    let oldest = total.saturating_sub(HISTORY as u64);
    while rows.pop_front_if(|range| range.end <= oldest).is_some() {}
    if let Some(range) = rows.front_mut() {
        range.start = range.start.max(oldest);
    }
}

impl History {
    fn new(series: Series, projection: Projection, bins: usize, total: u64) -> Self {
        let ring = |bins| Arc::new(Mutex::new(Ring::new(bins, total)));
        Self {
            projection,
            stft: ring(bins),
            mel: (series == Series::Main).then(|| ring(MEL_BANDS)),
            known: VecDeque::new(),
        }
    }

    /// One that has the rows of mono sources from another one.
    fn beside(&self, projection: Projection, mono: &VecDeque<Range<u64>>) -> Self {
        let copy = |ring: &Mutex<Ring>| {
            let ring = ring.lock().expect("never poisoned");
            Arc::new(Mutex::new(ring.only(mono)))
        };
        Self {
            projection,
            stft: copy(&self.stft),
            mel: self.mel.as_deref().map(copy),
            known: VecDeque::new(),
        }
    }

    fn push(&mut self, spectrum: Option<&Spectrum>, supported: &[bool], mono: bool) {
        let mut stft = self.stft.lock().expect("never poisoned");
        let mel = self.mel.as_ref();
        let mel = mel.map(|mel| mel.lock().expect("never poisoned"));
        let row = stft.total;
        match spectrum {
            Some(spectrum) => stft.push(&spectrum.stft_db),
            None => stft.skip(),
        }
        if let Some(mut mel) = mel {
            match spectrum {
                Some(spectrum) => mel.push_supported(&spectrum.mel_db, supported),
                None => mel.skip(),
            }
        }
        let own = spectrum.filter(|_| !mono).map(|_| row);
        note_row(&mut self.known, own, row + 1);
    }

    /// A copy that later rows cannot change.
    fn snapshot(&self) -> Self {
        Self {
            projection: self.projection,
            stft: Ring::hold(&self.stft),
            mel: self.mel.as_ref().map(Ring::hold),
            known: self.known.clone(),
        }
    }
}

/// What is kept of one series. Nothing of another one ever gets in here.
struct Spectra {
    series: Series,
    /// The projections that the engine is asked for.
    wanted: Vec<Projection>,
    /// At least one, and besides those above others that were shown before, until nothing is left
    /// of them.
    histories: Vec<History>,
    /// Numbers of the analysed rows of mono sources, in order. They belong to no choice of a
    /// channel, so they are in all histories.
    mono: VecDeque<Range<u64>>,
}

impl Spectra {
    /// Empty after `total` rows, which count as written.
    fn new(series: Series, wanted: Vec<Projection>, bins: usize, total: u64) -> Self {
        let first = wanted.first().copied().unwrap_or_default();
        Self {
            series,
            histories: vec![History::new(series, first, bins, total)],
            wanted,
            mono: VecDeque::new(),
        }
    }

    fn snapshot(&self) -> Self {
        Self {
            series: self.series,
            wanted: self.wanted.clone(),
            histories: self.histories.iter().map(History::snapshot).collect(),
            mono: self.mono.clone(),
        }
    }

    fn bins(&self) -> usize {
        let ring = self.histories[0].stft.lock().expect("never poisoned");
        ring.bins
    }

    /// Whether anything of it was ever analysed.
    fn has_levels(&self) -> bool {
        !self.mono.is_empty() || self.histories.iter().any(|it| !it.known.is_empty())
    }

    fn history(&self, projection: Projection) -> Option<&History> {
        let mut histories = self.histories.iter();
        histories.find(|history| history.projection == projection)
    }

    /// Numbers of the rows that say something about a projection, in order.
    fn known(&self, projection: Projection) -> Vec<Range<u64>> {
        let own = self.history(projection).map(|it| &it.known);
        let known = own.into_iter().flatten().chain(&self.mono);
        let mut known: Vec<_> = known.cloned().collect();
        known.sort_unstable_by_key(|range| range.start);
        known
    }

    /// Makes histories for what is asked for and has arrived. Mono sources need none of their own.
    fn admit(&mut self, row: &SpectrumRow, is_mono: bool) {
        if is_mono {
            return;
        }
        for projection in self.wanted.clone() {
            if self.history(projection).is_none() && part(row, projection, false).is_some() {
                let new = self.histories[0].beside(projection, &self.mono);
                self.histories.push(new);
            }
        }
    }

    /// Adds a row, before which there were `total`.
    fn push(&mut self, row: &SpectrumRow, is_mono: bool, total: u64) {
        self.admit(row, is_mono);
        for history in &mut self.histories {
            let part = part(row, history.projection, is_mono);
            history.push(part, &row.mel_supported, is_mono);
        }
        let measured = is_mono && !row.spectra.is_empty();
        note_row(&mut self.mono, measured.then_some(total), total + 1);
        // During a mono source, those that are asked for have nothing of their own either.
        let needed = |it: &History| !is_mono && self.wanted.contains(&it.projection);
        let is_empty = |it: &History| it.known.is_empty() && !needed(it);
        if let Some(at) = self.histories.iter().position(is_empty)
            && self.histories.len() > 1
        {
            // Nothing of it is left. Others follow with the next row.
            self.histories.remove(at);
        }
    }
}

/// The part of a row that belongs into the history of a projection. The only channel of a mono
/// source belongs into all of them.
fn part(row: &SpectrumRow, projection: Projection, is_mono: bool) -> Option<&Spectrum> {
    if is_mono {
        return row.spectra.first();
    }
    let mut spectra = row.spectra.iter();
    spectra.find(|spectrum| spectrum.projection == projection)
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
    /// it does not get an exact number. Or why there is no level.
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
                format!("{text} {unit}")
            }
        }
    }

    /// What is missing beside a level.
    pub fn note(self) -> Option<&'static str> {
        self.level?;
        match self.gap? {
            Gap::Lost => Some("beside a gap with input loss"),
            Gap::Unanalysed => Some("some not analysed"),
            _ => None,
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

/// Why there is no spectrum for a moment.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Missing {
    /// There is no row at all.
    Row(Option<Gap>),
    /// There is one, but not of this channel.
    Channel,
}

/// One run of one source. Labels are no identity: two devices can share one.
#[derive(Clone, Debug, PartialEq)]
pub struct Stream {
    pub source: SourceId,
    pub epoch: u64,
    pub format: Format,
}

/// The mean of the input for a while.
#[derive(Clone, Debug, PartialEq)]
pub struct Past {
    /// Linear power per band.
    pub mean: [f64; PROFILE_BANDS],
    /// How long it was.
    pub seconds: f64,
    pub sample_rate: u32,
}

/// Why there is none.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NoPast {
    /// Nobody asked for this channel at that time.
    Channel,
    /// So many steps with signal are not enough.
    Few { rows: u32, active_rows: u32 },
}

/// Everything the panels draw. A copy of it is a held moment.
pub struct Signal {
    pub status: Status,
    /// The run that all readings below belong to. It outlasts the loss of its source.
    pub stream: Option<Stream>,
    main: Spectra,
    bass: Spectra,
    /// On the same axis as the rows. Empty where no panel needed it.
    pub wave: Waveform,
    pub local: LocalTime,
    /// Levels per third octave, oldest first, with their places on the same axis.
    bands: VecDeque<(f64, Era, Arc<BandRow>)>,
    /// Where the rows of all rings lie in time, and what the input was. It also knows a source of
    /// which nothing has arrived yet, unlike the rows.
    pub timeline: Timeline,
    /// Counts the engines, because each of them starts its epochs from the beginning.
    engine: u32,
    /// Right edge of the spectrograms on the axis of the timeline, slightly behind the input.
    pub edge: f64,
    /// Whether this is a held moment.
    is_held: bool,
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
            main: Spectra::new(Series::Main, vec![Projection::Stereo], 1025, 0),
            bass: Spectra::new(Series::Bass, Vec::new(), bass_bins(48_000), 0),
            wave: Waveform::default(),
            local: LocalTime::default(),
            bands: VecDeque::new(),
            timeline: Timeline::new(512, 2048, 48_000),
            engine: 0,
            edge: 0.0,
            is_held: false,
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
            main: self.main.snapshot(),
            bass: self.bass.snapshot(),
            wave: self.wave.clone(),
            local: self.local.clone(),
            bands: self.bands.clone(),
            timeline: self.timeline.held(),
            scope: self.scope.clone(),
            stereo: self.stereo.clone(),
            meters: self.meters.clone(),
            is_held: true,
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
        let was_running = self.is_running();
        self.status = status;
        if was_running && !self.is_running() {
            self.local.source_changed();
        }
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
            self.local.source_changed();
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
            let hop = self.timeline.hop(Series::Main) as usize;
            self.restart(self.fft_size(Layer::Stft), hop, rate);
        }
        let era = Era {
            engine: self.engine,
            epoch,
        };
        let name = self.label().unwrap_or_default().to_owned();
        self.timeline.begin(era, &name);
        if self.is_mono() {
            self.timeline.mark_mono();
        }
    }

    /// Starts an empty history with another format. The old rings stay as they are for a picture that
    /// is about to be drawn from them.
    fn restart(&mut self, fft_size: usize, hop: usize, sample_rate: u32) {
        let [main, bass] =
            [&mut self.main, &mut self.bass].map(|it| std::mem::take(&mut it.wanted));
        self.main = Spectra::new(Series::Main, main, fft_size / 2 + 1, 0);
        self.bass = Spectra::new(Series::Bass, bass, bass_bins(sample_rate), 0);
        // It lies on the axis that ends here.
        self.wave = Waveform::default();
        self.bands.clear();
        self.timeline = Timeline::new(hop, fft_size, sample_rate);
        self.timeline.want_bass(!self.bass.wanted.is_empty());
        self.edge = 0.0;
    }

    /// Bins of the main series.
    pub fn bins(&self) -> usize {
        self.main.bins()
    }

    fn spectra(&self, series: Series) -> &Spectra {
        match series {
            Series::Main => &self.main,
            Series::Bass => &self.bass,
        }
    }

    /// Samples behind each row.
    pub fn fft_size(&self, layer: Layer) -> usize {
        self.timeline.window(layer.series())
    }

    /// The FFT size behind a picture of the main series that nothing is added to, if that is not the
    /// one that is set.
    pub fn other_size(&self, set: usize) -> Option<usize> {
        let size = self.fft_size(Layer::Stft);
        let is_still = self.is_held || !self.is_running();
        (is_still && self.main.has_levels() && size != set).then_some(size)
    }

    /// The rows of a projection. One without a history has only those of mono sources, which every
    /// other one has as well. [`Self::columns`] shows nothing else of it.
    pub fn ring(&self, projection: Projection, layer: Layer) -> &Arc<Mutex<Ring>> {
        let spectra = self.spectra(layer.series());
        let history = spectra.history(projection);
        let history = history.unwrap_or(&spectra.histories[0]);
        match layer {
            Layer::Mel => history.mel.as_ref().expect("the main series has it"),
            Layer::Stft | Layer::Bass => &history.stft,
        }
    }

    /// What the columns of a picture show of a projection, and whether each of them would show more
    /// of another one, or if somebody had asked for this series before.
    pub fn columns(
        &self,
        projection: Projection,
        layer: Layer,
        strip: &Strip,
    ) -> (Vec<Column>, Vec<bool>) {
        let series = layer.series();
        let all = self.timeline.columns(series, strip);
        let mut columns = all.clone();
        let known = self.spectra(series).known(projection);
        self.timeline.restrict(series, &mut columns, &known);
        let pairs = all.iter().zip(&columns);
        // The main series always runs.
        let never = |own: &Column| series == Series::Bass && own.gap() == Some(Gap::Unanalysed);
        let missing = pairs.map(|(all, own)| own.count == 0 && (all.count > 0 || never(own)));
        let missing = missing.collect();
        (columns, missing)
    }

    /// Simultaneous Mid/Side coverage, plus mono rows (which have no stereo balance).
    /// Intersect *row ranges*, not per-pixel component maxima or independently trimmed columns.
    pub fn paired_columns(&self, strip: &Strip) -> (Vec<Column>, Vec<bool>) {
        let all = self.timeline.columns(Series::Main, strip);
        let mid = self.main.history(Projection::Mid).map(|h| &h.known);
        let side = self.main.history(Projection::Side).map(|h| &h.known);
        let mut known = Vec::new();
        if let (Some(mid), Some(side)) = (mid, side) {
            let (mut m, mut s) = (0, 0);
            while m < mid.len() && s < side.len() {
                let start = mid[m].start.max(side[s].start);
                let end = mid[m].end.min(side[s].end);
                if start < end {
                    known.push(start..end);
                }
                if mid[m].end <= side[s].end {
                    m += 1;
                } else {
                    s += 1;
                }
            }
        }
        known.extend(self.main.mono.iter().cloned());
        known.sort_unstable_by_key(|range| range.start);
        let mut columns = all.clone();
        self.timeline.restrict(Series::Main, &mut columns, &known);
        let missing = all
            .iter()
            .zip(&columns)
            .map(|(all, pair)| all.count > 0 && pair.count == 0)
            .collect();
        (columns, missing)
    }

    /// Whether a held picture ends before the newest input that it knows.
    pub fn looks_back(&self) -> bool {
        self.is_held && self.edge < self.timeline.end()
    }

    /// Centre of the row that a view shows if nobody asks for another moment: the newest one, or in
    /// a held picture the last one up to its right edge. An earlier source never stands in for one
    /// that has none yet.
    pub fn row_now(&self) -> Option<f64> {
        if self.is_held {
            return self.timeline.last_row(self.edge);
        }
        let newest = self.timeline.last_row(self.timeline.end());
        newest.filter(|row| *row >= self.timeline.era_start())
    }

    /// The spectrum at a position, or why there is none.
    pub fn slice(&self, projection: Projection, position: f64) -> Result<Slice<'_>, Missing> {
        let Some(row) = self.timeline.row_at(position) else {
            return Err(Missing::Row(self.timeline.gap_at(position)));
        };
        let known = self.main.known(projection);
        let Some(known) = known.iter().find(|range| range.contains(&row.number)) else {
            return Err(Missing::Channel);
        };
        let ring = self.ring(projection, Layer::Stft);
        Ok(Slice {
            ring: ring.lock().expect("never poisoned"),
            row: row.number,
            before: row.before.min(row.number - known.start),
            hop: self.timeline.hop(Series::Main) as i64,
            sample_rate: self.sample_rate(),
        })
    }

    /// The last spectrum that has nothing after a position in it. `None` if the one that should end
    /// there is missing, or if it is of another source.
    pub fn slice_before(&self, projection: Projection, position: f64) -> Option<Slice<'_>> {
        let main = Series::Main;
        let hop = self.timeline.hop(main);
        // Rows stand at the middle of their samples.
        let latest = position - self.timeline.window(main) as f64 / 2.0;
        let near = self.timeline.row_from(main, latest, false)?;
        let centre = if near <= latest {
            near
        } else {
            self.timeline.row_from(main, near - hop, false)?
        };
        let era = |at| self.timeline.moment(at).map(|it| it.era);
        if latest - centre >= hop || era(centre) != era(position) {
            return None;
        }
        self.slice(projection, centre).ok()
    }

    /// The mean of what was up to a position, at most as long as a reference takes. It is one unbroken
    /// run and has the rows that a reference would have of these samples. Rows can be missing for more
    /// reasons than a loss, and nobody tells all of them, so only their places decide.
    pub fn past(&self, projection: Projection, at: f64) -> Result<Past, NoPast> {
        let few = NoPast::Few {
            rows: 0,
            active_rows: 0,
        };
        let (half, hop) = (PROFILE_FFT_SIZE as f64 / 2.0, PROFILE_HOP as f64);
        // Rows stand at the middle of their samples, but all of these have to be there by then.
        let after = self.bands.partition_point(|it| it.0 + half <= at);
        let newest = after.checked_sub(1).map(|it| &self.bands[it]);
        // Another one would be complete by now if nothing was missing.
        let Some(newest) = newest.filter(|it| at - (it.0 + half) <= hop) else {
            // It only began, or nobody had asked for it at that time.
            let is_new = after == self.bands.len() && !self.is_held;
            return Err(if is_new || self.is_young(at) {
                few
            } else {
                NoPast::Channel
            });
        };
        if self.timeline.moment(at).map(|it| it.era) != Some(newest.1) {
            return Err(few);
        }
        let end = newest.0 + half;
        let start = end - f64::from(PROFILE_SECONDS) * f64::from(self.sample_rate());
        let mut sum = BandSum::default();
        let mut first = newest.0;
        for (centre, era, row) in self.bands.iter().take(after).rev() {
            if sum.rows > 0 && first - centre != hop {
                break;
            }
            let own = |wanted: Projection| row.bands.iter().find(|it| it.0 == wanted);
            let mono = || own(Projection::Stereo).filter(|_| row.bands.len() == 1);
            let is_mono = self.timeline.is_mono_at(*centre) == Some(true);
            let powers = own(projection).or_else(|| mono().filter(|_| is_mono));
            let Some((_, powers)) = powers.filter(|_| *era == newest.1 && centre - half >= start)
            else {
                break;
            };
            sum.add(powers);
            first = *centre;
        }
        if sum.rows == 0 {
            return Err(NoPast::Channel);
        }
        let Some([mean, _]) = sum.levels() else {
            return Err(NoPast::Few {
                rows: sum.rows,
                active_rows: sum.active_rows,
            });
        };
        Ok(Past {
            mean,
            seconds: (end - first + half) / f64::from(self.sample_rate()),
            sample_rate: self.sample_rate(),
        })
    }

    /// Whether a source began or samples were lost so shortly before a position that there can be no
    /// whole window up to there.
    fn is_young(&self, at: f64) -> bool {
        let window = self.timeline.window(Series::Main) as f64;
        let begun = self.timeline.row_at(at - window / 2.0).map(|row| {
            let hop = self.timeline.hop(Series::Main);
            row.centre - row.before as f64 * hop - window / 2.0
        });
        // Rows that were dropped because of their size say nothing about the audio.
        let is_cleared = |from: f64| {
            let resized = self.timeline.resized();
            resized.is_some_and(|it| (it - from).abs() <= window)
        };
        begun.is_some_and(|from| at - from < PROFILE_FFT_SIZE as f64 && !is_cleared(from))
    }

    /// Up to where the audio is known that a view shows if nobody asks for another moment: all of it,
    /// or in a held picture that up to its right edge. An earlier source never stands in for one of
    /// which nothing has arrived.
    pub fn heard_until(&self) -> Option<f64> {
        if self.is_held {
            return self.timeline.known_until(self.edge);
        }
        self.timeline.era().map(|_| self.timeline.end())
    }

    /// Returns whether the row belongs to the current source.
    fn push_bands(&mut self, row: BandRow) -> bool {
        let era = Era {
            engine: self.engine,
            epoch: row.centre.epoch,
        };
        let offset = self.timeline.offset(era);
        let Some(offset) = offset.filter(|_| self.belongs(row.centre)) else {
            return false;
        };
        let at = (row.centre.frame as i64 + offset) as f64;
        let is_later = self.bands.back().is_none_or(|it| it.0 < at);
        if row.sample_rate != self.sample_rate() || !is_later {
            return false;
        }
        self.bands.push_back((at, era, Arc::new(row)));
        // What the oldest moment that is still there has behind it.
        let reach = f64::from(PROFILE_SECONDS + 1) * f64::from(self.sample_rate());
        let oldest = self.timeline.oldest() as f64 - reach;
        while self.bands.front().is_some_and(|it| it.0 < oldest) {
            self.bands.pop_front();
        }
        true
    }

    /// Returns whether the row belongs to the current source.
    fn push_row(&mut self, row: &SpectrumRow) -> bool {
        if self.stream.is_some() && !self.belongs(row.centre) {
            return false;
        }
        let series = row.series;
        let stream = self.stream.as_ref();
        let rate = stream.map_or(row.sample_rate, |it| it.format.sample_rate);
        let [main_hop, bass_hop] =
            [Series::Main, Series::Bass].map(|it| self.timeline.hop(it) as usize);
        // What a row says about itself counts. It can be without spectra, and those of the bass end
        // long before its FFT does.
        let (bins, is_odd) = match series {
            Series::Main => (row.fft_size / 2 + 1, false),
            Series::Bass => {
                let own = (self.fft_size(Layer::Bass), bass_hop);
                (bass_bins(rate), own != (row.fft_size, row.hop))
            }
        };
        let fits = |it: &Spectrum| it.stft_db.len() == bins;
        if is_odd || rate != row.sample_rate || !row.spectra.iter().all(fits) {
            // Not what a row of this source looks like.
            return false;
        }
        let (size, hop) = match series {
            Series::Main => (row.fft_size, row.hop),
            Series::Bass => (self.fft_size(Layer::Stft), main_hop),
        };
        if (main_hop, self.sample_rate()) != (hop, rate) {
            // Samples of another length cannot share an axis, so all time is forgotten.
            self.restart(size, hop, rate);
            if self.stream.is_some() {
                self.end_source();
            }
        } else if self.fft_size(Layer::Stft) != size {
            // Rows of another size cannot be compared. The bass and the waveform have nothing to do
            // with that.
            let total = self.timeline.total(series);
            let had_levels = self.main.has_levels();
            let wanted = std::mem::take(&mut self.main.wanted);
            self.main = Spectra::new(series, wanted, bins, total);
            self.timeline.resize(size, had_levels);
        }
        let total = self.timeline.total(series);
        let moment = self.moment(row.centre);
        if !self.timeline.push(series, moment, row.gap_before) {
            return false;
        }
        self.wave.forget(self.timeline.oldest());
        let is_mono = self.is_mono();
        let spectra = match series {
            Series::Main => &mut self.main,
            Series::Bass => &mut self.bass,
        };
        spectra.push(row, is_mono, total);
        true
    }

    /// Disallow a range from another native sample clock or earlier than retained coverage.
    fn advance_local(&mut self) {
        let wave = &self.wave;
        let time = &self.timeline;
        self.local.advance(|pass| {
            let Some([from, to]) = Self::positions(time, pass) else {
                return Coverage::Missing;
            };
            if from < time.oldest() || (from as f64) < time.era_start() {
                return Coverage::Missing;
            }
            wave.coverage(from, to)
        });
    }

    fn positions(timeline: &Timeline, pass: Pass) -> Option<[i64; 2]> {
        let offset = timeline.offset(pass.start.era)?;
        let position = |frame| {
            i64::try_from(frame)
                .ok()
                .and_then(|frame| frame.checked_add(offset))
        };
        Some([position(pass.start.frame)?, position(pass.end)?])
    }

    pub fn local_start(&self) -> i64 {
        let from = self.timeline.era_start() as i64;
        // If the app saw a dedicated loss/resume notice, the native floor is authoritative.
        if self.local.floor() != 0
            && let Some(offset) = self
                .timeline
                .era()
                .and_then(|era| self.timeline.offset(era))
        {
            return from
                .max(offset.saturating_add(i64::try_from(self.local.floor()).unwrap_or(i64::MAX)));
        }
        // Entering Local beat mode after a gap still cannot project through a loss we already know
        // about. The FFT fallback knows only the centre of the first new window.
        self.wave
            .last_loss(from)
            .max(self.timeline.last_loss())
            .unwrap_or(from)
    }

    pub fn pass_positions(&self, pass: Pass) -> Option<[i64; 2]> {
        Self::positions(&self.timeline, pass)
    }

    /// Adds blocks of the waveform. Returns whether they belong to the current source.
    fn push_wave(&mut self, sample_rate: u32, blocks: Arc<[WaveBlock]>) -> bool {
        let Some(last) = blocks.last().copied() else {
            return false;
        };
        if !self.belongs(last.start) || sample_rate != self.sample_rate() {
            return false;
        }
        self.hear(Stamp {
            frame: last.start.frame + u64::from(last.frames),
            ..last.start
        });
        let era = self.moment(last.start).era;
        if let Some(offset) = self.timeline.offset(era) {
            self.wave.push(offset, blocks);
        }
        self.wave.forget(self.timeline.oldest());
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

fn inside_source(signal: &Signal, at: Moment) -> bool {
    let Place::At(at) = signal.timeline.find(at) else {
        return false;
    };
    if !(signal.timeline.era_start()..signal.timeline.end()).contains(&at) {
        return false;
    }
    if (at as i64) < signal.local_start() {
        return false;
    }
    let strip = Strip::new(at + 1.0, 1.0, 1);
    let column = signal.timeline.columns(Series::Main, &strip)[0];
    !column.has(Gap::Lost) && !column.is_border()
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
    pub references: References,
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

    /// Takes an event of the file engine. Returns whether anything visible changed.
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
            references: References::default(),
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

    /// Notes what the engine is asked for.
    pub fn want(&mut self, demand: &Demand) {
        let signal = &mut self.signal;
        demand.spectra.clone_into(&mut signal.main.wanted);
        demand.bass.clone_into(&mut signal.bass.wanted);
        signal.timeline.want_bass(!demand.bass.is_empty());
    }

    pub fn is_frozen(&self) -> bool {
        self.held.is_some()
    }

    /// What a panel shows. Those that are not linked never stand still.
    pub fn seen(&self, linked: bool) -> &Signal {
        if linked { self.view() } else { &self.signal }
    }

    pub fn configure_local(&mut self, preferences: Preferences) {
        self.signal.local.configure(preferences);
        // Turning the feature off always restores seconds, even in a held picture. Other edits
        // must not reinterpret a held snapshot's phase or span.
        if !preferences.enabled
            && let Some(held) = &mut self.held
        {
            held.signal.local.configure(preferences);
        }
    }

    pub fn stop_comparison(&mut self) {
        self.signal.local.arm(Mode::Off, None, 0);
        if let Some(held) = &mut self.held {
            held.signal.local.arm(Mode::Off, None, 0);
        }
    }

    pub fn arm_comparison(&mut self, mode: Mode) {
        let signal = &mut self.signal;
        let from = signal
            .is_running()
            .then(|| signal.timeline.watermark())
            .flatten();
        signal.local.arm(mode, from, signal.sample_rate());
    }

    pub fn anchor_next(&mut self) -> bool {
        let signal = &mut self.signal;
        signal.is_running()
            && signal
                .timeline
                .watermark()
                .is_some_and(|at| signal.local.next_attack(at))
    }

    pub fn anchor_cursor(&mut self, at: Moment) -> bool {
        let signal = &mut self.signal;
        let valid = signal.is_running()
            && signal.timeline.era() == Some(at.era)
            && inside_source(signal, at);
        valid && signal.local.anchor(at, signal.sample_rate())
    }

    pub fn tap_local(&mut self, now: f64, displayed: Option<Moment>) -> Option<f64> {
        let signal = &mut self.signal;
        let at = displayed.filter(|at| {
            signal.is_running()
                && signal.timeline.era() == Some(at.era)
                && inside_source(signal, *at)
        })?;
        signal.local.tap(now, at, signal.sample_rate())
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
            self.signal.edge = (timeline.end() - LAG * timeline.hop(Series::Main)).max(0.0);
        }
    }

    /// Prepares for another engine, whose stamps have nothing to do with the old ones.
    pub fn reconnect(&mut self) {
        self.resume();
        self.sources.clear();
        self.signal.status = Status::Connecting;
        // The next engine counts its epochs from the start again.
        self.signal.stream = None;
        self.signal.scope = None;
        self.signal.stereo.clear();
        self.signal.engine += 1;
        self.signal.local.source_changed();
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
        let timeline = &signal.timeline;
        let (newest, hop) = (timeline.end(), timeline.hop(Series::Main));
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
            Event::Attack(attack) => {
                if !signal.is_running() || !signal.belongs(attack.at) {
                    return Parts::NONE;
                }
                signal
                    .local
                    .attack(attack, signal.moment(attack.at), signal.sample_rate());
                signal.advance_local();
                return Parts::LOCAL;
            }
            Event::Profile { id, state } => {
                return match self.references.apply(id, state) {
                    true => Parts::PROFILE,
                    false => Parts::NONE,
                };
            }
            Event::Bands(row) => {
                if !signal.push_bands(row) {
                    return Parts::NONE;
                }
                Parts::BANDS
            }
            Event::Spectrum(row) if signal.push_row(&row) => match row.series {
                Series::Main => {
                    signal.advance_local();
                    Parts::SPECTRA
                }
                Series::Bass => Parts::BASS,
            },
            Event::Wave {
                sample_rate,
                blocks,
            } => {
                if !signal.push_wave(sample_rate, blocks) {
                    return Parts::NONE;
                }
                signal.advance_local();
                Parts::WAVE
            }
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
pub struct Parts(u16);

impl Parts {
    pub const NONE: Self = Self(0);
    pub const SPECTRA: Self = Self(1);
    pub const SCOPE: Self = Self(2);
    pub const STEREO: Self = Self(4);
    pub const METERS: Self = Self(8);
    pub const AUDIT: Self = Self(16);
    /// The source, its state and the list of sources. Every window reacts to these.
    pub const STATUS: Self = Self(32);
    pub const WAVE: Self = Self(64);
    pub const BASS: Self = Self(128);
    pub const BANDS: Self = Self(256);
    /// The job that measures a reference.
    pub const PROFILE: Self = Self(512);
    pub const LOCAL: Self = Self(1024);
    /// For a window that was not drawn yet.
    pub const ALL: Self = Self(u16::MAX);

    pub fn overlaps(self, other: Self) -> bool {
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
    /// What the engine was asked for last.
    observed: Option<Demand>,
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
        let is_live = |running: &Running| running.file.is_none();
        if self.live.references.running.as_ref().is_some_and(is_live) {
            // Its source ends here, and what it has until then is still worth something.
            self.send(Command::Stop);
            wait_until(Duration::from_millis(200), || {
                let mut events = std::iter::from_fn(|| self.engine.as_mut()?.poll());
                let ends = |event: &Event| {
                    matches!(event, Event::Profile { state, .. }
                        if !matches!(state, ProfileState::Running { .. }))
                };
                let end = events.find(ends);
                if let Some(Event::Profile { id, state }) = end {
                    self.live.references.apply(id, state);
                }
                self.live.references.running.is_none()
            });
            self.live.references.interrupt();
        }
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
    pub fn observed(&self) -> Option<&Demand> {
        self.observed.as_ref()
    }

    /// Asks the engine for what the open panels need, if that is something else than before.
    pub fn observe(&mut self, mut needed: Demand) {
        self.live.now().local.demand(&mut needed);
        if self.observed.as_ref() != Some(&needed) {
            self.live.want(&needed);
            self.observed = Some(needed.clone());
            self.send(Command::Observe(needed));
        }
    }

    /// Windows that show something of what changed.
    fn affected(&self, changed: Parts) -> impl Iterator<Item = ViewportId> {
        let frozen = self.live.is_frozen();
        let concerned = move |shown: &Shown| {
            // The state of the source and work on files and references go on while the signal is
            // frozen.
            let mut parts = Parts::STATUS;
            parts |= shown.own;
            for goes_on in [Parts::AUDIT, Parts::PROFILE] {
                if shown.linked.overlaps(goes_on) {
                    parts |= goes_on;
                }
            }
            if !frozen {
                parts |= shown.linked;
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
    pub(crate) fn drain(&mut self) -> Parts {
        let mut changed = Parts::NONE;
        if let Some(engine) = &mut self.engine {
            changed |= self.live.drain(engine.as_mut());
        }
        if let Some(files) = &mut self.files {
            while let Some(event) = files.poll() {
                if let Event::Profile { id, state } = event {
                    if self.live.references.apply(id, state) {
                        changed |= Parts::PROFILE;
                    }
                } else if self.live.audit.apply(event) {
                    changed |= Parts::AUDIT;
                }
            }
        }
        changed
    }

    /// Has the next half minute or a file measured as a reference for a panel. Everything else goes
    /// on.
    pub fn capture(
        &mut self,
        owner: Owner,
        file: Option<PathBuf>,
        projection: Projection,
        start: impl FnOnce() -> Box<dyn Engine>,
    ) {
        self.end_capture(false);
        let id = self.live.references.start(owner, file.as_deref());
        match file {
            Some(path) => {
                let files = self.files.get_or_insert_with(start);
                files.send(Command::CaptureProfile {
                    id,
                    from: ProfileSource::File(path),
                    projection,
                });
            }
            None => self.send(Command::CaptureProfile {
                id,
                from: ProfileSource::Live,
                projection,
            }),
        }
    }

    /// Ends that job, with what it has or without a result.
    pub fn end_capture(&mut self, keep: bool) {
        let references = &mut self.live.references;
        let Some(running) = &references.running else {
            return;
        };
        let end = Command::EndProfile {
            id: running.id,
            keep,
        };
        let is_file = running.file.is_some();
        if !keep {
            references.cancel();
        }
        match &mut self.files {
            Some(files) if is_file => files.send(end),
            _ => self.send(end),
        }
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
    use std::collections::HashMap;

    use klangbild_core::{Reading, SourceKind, WaveLevel};

    use super::*;
    use crate::time::{KEPT, Place, Strip};
    use crate::wave::WaveColumn;

    pub fn spectrum(projection: Projection, level: f32) -> Spectrum {
        Spectrum {
            projection,
            stft_db: vec![level; 1025].into(),
            mel_db: vec![level; MEL_BANDS].into(),
        }
    }

    /// Demand for these spectra and nothing else.
    pub fn asked(spectra: &[Projection]) -> Demand {
        Demand {
            spectra: spectra.to_vec(),
            ..Demand::default()
        }
    }

    pub fn row(epoch: u64, frame: u64, level: f32) -> SpectrumRow {
        SpectrumRow {
            centre: Stamp { epoch, frame },
            series: Series::Main,
            sample_rate: 48_000,
            fft_size: 2048,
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
            open_end: false,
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
        // A bass view needs nothing of the other series.
        feed.set_shown(new, linked(&[Parts::BASS]));

        let mut redrawn = |event: Event| {
            source.emit(event);
            let changed = feed.drain();
            feed.affected(changed).collect::<Vec<_>>()
        };
        assert_eq!(redrawn(running("output:1.5", 1, Channels::Stereo)).len(), 4);
        assert_eq!(redrawn(Event::Spectrum(row(1, 0, -10.0))), [main]);
        let bass = |centre| {
            Event::Spectrum(crate::panels::bass::row(
                1,
                centre,
                &[(Projection::Stereo, -10.0)],
            ))
        };
        assert_eq!(redrawn(bass(8192)), [new]);
        assert_eq!(redrawn(bass(8192)), [], "the same one again");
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
        let gap =
            |frame: f64| timeline.columns(Series::Main, &Strip::new(frame + 1.0, 1.0, 1))[0].gap();
        assert_eq!(gap(50_300.0), None);
        assert_eq!(gap(50_500.0), Some(Gap::Unfinished));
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
        let old = Arc::clone(live.now().ring(Projection::Stereo, Layer::Stft));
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
        (other.sample_rate, other.fft_size) = (96_000, 1024);
        other.spectra[0].stft_db = vec![-10.0; 513].into();
        live.apply(Event::Spectrum(other));
        let now = live.now();
        // The one before counts, but nothing of it is there.
        assert_eq!((total(now), level(now, 0)), (2, None));
        assert_eq!(level(now, 1), Some(-10.0));
        assert_eq!(
            now.timeline.moment(place(now, 2, 200_000)).unwrap().frame,
            200_000
        );
        assert_eq!(now.timeline.earlier_source(place(now, 2, 200_000)), None);
        assert!(live.freeze());
    }

    fn total(signal: &Signal) -> u64 {
        let ring = signal.ring(Projection::Stereo, Layer::Stft);
        ring.lock().unwrap().total()
    }

    fn level(signal: &Signal, row: u64) -> Option<f32> {
        let ring = signal.ring(Projection::Stereo, Layer::Stft);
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
        let (columns, missing) = signal.columns(projection, Layer::Stft, &strip);
        let ring = signal.ring(projection, Layer::Stft).lock().unwrap();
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
            live.want(&asked(wanted));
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
        assert!(live.now().main.history(Left).is_none() && live.now().main.history(Side).is_some());
        // Several rows in one column: only the known ones count, and the rest is named.
        let strip = Strip::new(live.now().timeline.end() - 768.0, 8.0 * 512.0, 1);
        let column = live.now().columns(Stereo, Layer::Stft, &strip).0[0];
        assert_eq!((column.count, column.gap()), (2, Some(Gap::Unanalysed)));

        // A hole between two parts holds nothing of the loud rows that had its slots before.
        play(&mut live, &[Left], &[(Left, -5.0)], HISTORY);
        play(&mut live, &[Left], &[(Left, -80.0)], 1);
        play(&mut live, &[], &[], 4);
        play(&mut live, &[Left], &[(Left, -80.0)], 1);
        let strip = Strip::new(live.now().timeline.end() - 768.0, 6.0 * 512.0, 1);
        let column = live.now().columns(Left, Layer::Stft, &strip).0[0];
        assert_eq!(column.count, 6);
        let ring = live.now().ring(Left, Layer::Stft).lock().unwrap();
        let slots = (0..6).map(|row| (column.first + row) % HISTORY as u32);
        let loudest = slots.map(|slot| ring.stored(slot, 0)).max().unwrap();
        assert_eq!(dequantize(f32::from(loudest)).round(), -80.0);
    }

    #[test]
    fn mid_side_coverage_requires_simultaneous_rows_and_preserves_mono() {
        use Projection::{Mid, Side, Stereo};
        let mut live = Live::new();
        live.want(&asked(&[Mid, Side]));
        live.apply(running("output:1.5", 1, Channels::Stereo));
        let spectra = [
            vec![(Mid, -3.0)],
            vec![(Side, -4.0)],
            vec![(Mid, -3.0), (Side, -4.0)],
            vec![],
            vec![(Mid, -3.0), (Side, -4.0)],
        ];
        for (index, spectra) in spectra.iter().enumerate() {
            live.apply(Event::Spectrum(row_of(
                1,
                1024 + index as u64 * 512,
                spectra,
            )));
        }
        let signal = live.now();
        for (index, missing) in [true, true, false, true, false].into_iter().enumerate() {
            let centre = place(signal, 1, 1024 + index as u64 * 512);
            let (columns, absent) = signal.paired_columns(&Strip::new(centre + 256.0, 512.0, 1));
            assert_eq!(columns[0].count, u32::from(!missing), "row {index}");
            assert_eq!(absent, [missing], "row {index}");
        }
        // Mid and Side exist in this pixel, but never together. That is NOT an equal-power pair.
        let first = place(signal, 1, 1024);
        let (columns, missing) = signal.paired_columns(&Strip::new(first + 768.0, 1024.0, 1));
        assert_eq!(columns[0].count, 0);
        assert_eq!(missing, [true]);
        let end = place(signal, 1, 1024 + 4 * 512) + 256.0;
        let (columns, _) = signal.paired_columns(&Strip::new(end, 5.0 * 512.0, 1));
        assert!(columns[0].has(Gap::Unanalysed));
        live.apply(running("input:1.5", 2, Channels::Mono));
        live.apply(Event::Spectrum(row_of(2, 1024, &[(Stereo, -15.0)])));
        let signal = live.now();
        let centre = place(signal, 2, 1024);
        let (columns, missing) = signal.paired_columns(&Strip::new(centre + 256.0, 512.0, 1));
        assert_eq!(columns[0].count, 1);
        assert_eq!(missing, [false]);
        assert_eq!(signal.timeline.is_mono_at(centre), Some(true));
    }

    #[test]
    fn a_projection_goes_on_through_a_mono_source() {
        use Projection::{Side, Stereo};
        let mut live = Live::new();
        live.want(&asked(&[Side]));
        live.apply(running("output:1.5", 1, Channels::Stereo));
        live.apply(Event::Spectrum(row_of(1, 1024, &[(Side, -10.0)])));
        live.apply(running("input:1.5", 2, Channels::Mono));
        live.apply(Event::Spectrum(row_of(2, 1024, &[(Stereo, -20.0)])));
        let now = live.now();
        let ring = now.ring(Side, Layer::Stft).lock().unwrap();
        assert_eq!(ring.level(0, 0).map(f32::round), Some(-10.0));
        assert_eq!(ring.level(1, 0).map(f32::round), Some(-20.0));
        let mono = |epoch| now.timeline.is_mono_at(place(now, epoch, 1024));
        assert_eq!([mono(1), mono(2)], [Some(false), Some(true)]);
    }

    #[test]
    fn a_trace_does_not_outlast_its_engine() {
        let mut live = Live::new();
        live.apply(running("input:1.5", 1, Channels::Mono));
        live.apply(Event::Scope(ScopeFrame {
            start: Stamp { epoch: 1, frame: 0 },
            sample_rate: 48_000,
            trigger: None,
            samples: vec![[0.5, 0.5]; 960].into(),
        }));
        assert!(live.now().scope.is_some());
        // Its stamp would be about the next engine, and its channels about no source at all.
        live.reconnect();
        assert!(live.now().scope.is_none());
    }

    #[test]
    fn every_channel_finds_the_rows_of_mono_sources() {
        use Projection::{Left, Mid, Side, Stereo};
        let play = |live: &mut Live, epoch, from: u64, count, levels: &[_]| {
            for index in from..from + count {
                let row = row_of(epoch, 1024 + index * 512, levels);
                live.apply(Event::Spectrum(row));
            }
        };
        // What both rings show at a row of a source.
        let level = |signal: &Signal, projection, epoch, index: u64| {
            let centre = place(signal, epoch, 1024 + index * 512);
            let strip = Strip::new(centre + 256.0, 512.0, 1);
            let (columns, missing) = signal.columns(projection, Layer::Stft, &strip);
            assert_eq!(columns[0].count == 0, missing[0]);
            let read = |layer| {
                let ring = signal.ring(projection, layer).lock().unwrap();
                let stored = (columns[0].count > 0).then(|| ring.stored(columns[0].first, 0));
                stored.map(|stored| dequantize(f32::from(stored)).round())
            };
            assert_eq!(read(Layer::Stft), read(Layer::Mel));
            read(Layer::Stft)
        };
        let mut live = Live::new();
        live.want(&asked(&[Side]));
        live.apply(running("output:1.5", 1, Channels::Stereo));
        play(&mut live, 1, 0, 3, &[(Side, -10.0)]);
        live.apply(running("input:1.5", 2, Channels::Mono));
        play(&mut live, 2, 0, 3, &[(Stereo, -20.0)]);
        // Nobody asked for anything, so this is a real gap.
        live.want(&asked(&[]));
        play(&mut live, 2, 3, 2, &[]);
        live.want(&asked(&[Mid]));
        play(&mut live, 2, 5, 2, &[(Stereo, -25.0)]);
        live.apply(running("output:1.5", 3, Channels::Stereo));
        play(&mut live, 3, 0, 3, &[(Mid, -30.0)]);
        live.apply(running("input:1.5", 4, Channels::Mono));
        play(&mut live, 4, 0, 3, &[(Stereo, -40.0)]);
        assert!(live.freeze());
        // A channel that is asked for only now has them as well.
        live.apply(running("output:1.5", 5, Channels::Stereo));
        live.want(&asked(&[Left]));
        play(&mut live, 5, 0, 3, &[(Left, -50.0)]);

        for signal in [live.now(), live.view()] {
            for it in Projection::ALL {
                let only = |own, level| (it == own).then_some(level);
                assert_eq!(level(signal, it, 1, 1), only(Side, -10.0), "{it:?}");
                assert_eq!(level(signal, it, 2, 1), Some(-20.0), "{it:?}");
                assert_eq!(level(signal, it, 2, 3), None, "{it:?}");
                assert_eq!(level(signal, it, 2, 6), Some(-25.0), "{it:?}");
                assert_eq!(level(signal, it, 3, 1), only(Mid, -30.0), "{it:?}");
                assert_eq!(level(signal, it, 4, 1), Some(-40.0), "{it:?}");
            }
        }
        let now = live.now();
        assert_eq!(level(now, Left, 5, 1), Some(-50.0));
        assert_eq!(level(now, Side, 5, 1), None);
    }

    #[test]
    fn rows_that_are_gone_are_not_noted_any_longer() {
        use Projection::{Side, Stereo};
        let mut live = Live::new();
        live.want(&asked(&[Stereo, Side]));
        let check = |live: &Live| {
            let signal = live.now();
            let oldest = signal
                .timeline
                .total(Series::Main)
                .saturating_sub(HISTORY as u64);
            let known = signal.main.histories.iter().map(|history| &history.known);
            for range in known.chain([&signal.main.mono]).flatten() {
                assert!(range.start >= oldest, "{range:?} of {oldest}");
            }
        };
        let rows = HISTORY as u64 + 500;
        for (epoch, channels) in [(1, Channels::Mono), (2, Channels::Stereo)] {
            live.apply(running("output:1.5", epoch, channels));
            for index in 0..rows {
                let mut levels = vec![(Stereo, -20.0)];
                if channels == Channels::Stereo {
                    levels.push((Side, -30.0));
                }
                live.apply(Event::Spectrum(row_of(epoch, 1024 + index * 512, &levels)));
                if index % 100 == 0 || index + 1 == rows {
                    check(&live);
                }
            }
        }
    }

    #[test]
    fn a_waveform_goes_on_when_the_axis_starts_over() {
        let wave = |epoch: u64, sample_rate: u32, batches: std::ops::Range<u64>, peak: f32| {
            let level = WaveLevel {
                max: peak,
                ..WaveLevel::default()
            };
            batches.map(move |batch| {
                let block = |index: u64| WaveBlock {
                    start: Stamp {
                        epoch,
                        frame: batch * 512 + index * 32,
                    },
                    frames: 32,
                    gap_before: false,
                    levels: [level; 4],
                };
                Event::Wave {
                    sample_rate,
                    blocks: (0..16).map(block).collect(),
                }
            })
        };
        // How many of the last 100 columns, of one batch each, have a trace of that height.
        let known = |live: &Live, peak: f32| {
            let signal = live.now();
            let strip = Strip::new(signal.timeline.end(), 51_200.0, 100);
            let columns = signal.wave.columns(&signal.timeline, &strip);
            let shows = |it: &&WaveColumn| it.levels.is_some_and(|it| it[0].max == peak);
            columns.iter().filter(shows).count()
        };
        let mut live = Live::new();
        let feed = |live: &mut Live, events: &mut dyn Iterator<Item = Event>| {
            for event in events {
                live.apply(event);
            }
        };
        live.apply(running("output:1.5", 1, Channels::Stereo));
        feed(&mut live, &mut wave(1, 48_000, 0..2000, 0.1));
        assert_eq!(known(&live, 0.1), 100);

        // Samples of another length.
        let mut other = running("output:2.5", 2, Channels::Stereo);
        if let Event::Status(Status::Running { format, .. }) = &mut other {
            format.sample_rate = 44_100;
        }
        live.apply(other);
        feed(&mut live, &mut wave(2, 44_100, 0..60, 0.2));
        assert_eq!(known(&live, 0.2), 60);
        feed(&mut live, &mut wave(2, 44_100, 60..200, 0.2));
        assert_eq!(known(&live, 0.2), 100);

        // Another size of the FFT in the middle of a source.
        let mut row = row(2, 200 * 512, -20.0);
        (row.sample_rate, row.fft_size) = (44_100, 4096);
        row.spectra[0].stft_db = vec![-20.0; 2049].into();
        live.apply(Event::Spectrum(row));
        feed(&mut live, &mut wave(2, 44_100, 200..400, 0.3));
        assert_eq!(known(&live, 0.3), 100);
    }

    #[test]
    fn a_mono_source_takes_the_memory_of_one_channel() {
        let one = (1025 + MEL_BANDS) * HISTORY * size_of::<u16>();
        let mut live = Live::new();
        live.want(&asked(&Projection::ALL));
        live.apply(running("output:1.5", 1, Channels::Stereo));
        let levels = Projection::ALL.map(|it| (it, -20.0));
        for index in 0..100 {
            live.apply(Event::Spectrum(row_of(1, 1024 + index * 512, &levels)));
        }
        live.apply(running("input:1.5", 2, Channels::Mono));
        let play = |live: &mut Live, from: u64| {
            for index in from..from + HISTORY as u64 + 10 {
                live.apply(Event::Spectrum(row(2, 1024 + index * 512, -30.0)));
            }
        };
        play(&mut live, 0);
        assert_eq!(
            memory(&live, Series::Main),
            one,
            "all channels are the same one"
        );
        assert!(live.freeze());
        play(&mut live, 5000);
        assert_eq!(memory(&live, Series::Main), 2 * one);
        // Channels that come next share these rows, except in blocks that get others.
        live.resume();
        live.apply(running("output:1.5", 3, Channels::Stereo));
        live.apply(Event::Spectrum(row_of(3, 1024, &levels)));
        let blocks = 5 * one / (HISTORY / BLOCK);
        assert!(
            memory(&live, Series::Main) <= one + 2 * blocks,
            "{}",
            memory(&live, Series::Main)
        );
        for it in Projection::ALL {
            let ring = live.now().ring(it, Layer::Stft).lock().unwrap();
            let newest = ring.total() - 1;
            assert_eq!(ring.level(newest, 0).map(f32::round), Some(-20.0));
            let mut rows = newest + 1 - HISTORY as u64..newest;
            assert!(rows.all(|row| ring.level(row, 0).map(f32::round) == Some(-30.0)));
        }
    }

    #[test]
    fn holding_a_picture_copies_nothing_and_later_rows_do_not_change_it() {
        use Projection::Stereo;
        let mut live = Live::new();
        live.apply(running("output:1.5", 1, Channels::Stereo));
        let mut frame = 1024;
        let mut play = |live: &mut Live, level: f32, rows: usize| {
            for _ in 0..rows {
                live.apply(Event::Spectrum(row(1, frame, level)));
                frame += 512;
            }
        };
        // The ring is full and in the middle of its next round.
        play(&mut live, -20.0, HISTORY + 1000);
        assert!(live.freeze());
        let place = |signal: &Signal, slot: usize| {
            let ring = signal.ring(Stereo, Layer::Stft).lock().unwrap();
            ring.rows(&(slot..slot + 1)).0.as_ptr()
        };
        let shared = |live: &Live| {
            let slots = 0..HISTORY;
            let same = slots.filter(|at| place(live.now(), *at) == place(live.view(), *at));
            same.count()
        };
        assert_eq!(shared(&live), HISTORY, "both have the same memory");
        for (rows, left) in [(1, HISTORY - 64), (200, HISTORY - 4 * 64), (HISTORY, 0)] {
            play(&mut live, -60.0, rows);
            assert!(shared(&live) >= left, "only what changes is copied");
            let held = live.view().ring(Stereo, Layer::Stft).lock().unwrap();
            let level = |ring: &Ring, slot| dequantize(f32::from(ring.stored(slot, 9))).round();
            assert!((0..HISTORY as u32).all(|slot| level(&held, slot) == -20.0));
            let now = live.now().ring(Stereo, Layer::Stft).lock().unwrap();
            let newest = slot(now.total() - 1) as u32;
            assert_eq!(level(&now, newest), -60.0);
        }
        assert_eq!(shared(&live), 0);
    }

    /// Memory of all histories in bytes, held ones included. What they share counts once.
    pub fn memory(live: &Live, series: Series) -> usize {
        let held = live.held.iter().map(|held| &held.signal);
        let histories = held.chain([&live.signal]).map(|it| it.spectra(series));
        let histories = histories.flat_map(|it| &it.histories);
        let rings = histories
            .flat_map(|it| [Some(&it.stft), it.mel.as_ref()])
            .flatten();
        let blocks = rings.flat_map(|ring| ring.lock().unwrap().blocks.clone());
        let sizes = blocks.map(|block| (block.as_ptr(), size_of_val(&block[..])));
        sizes.collect::<HashMap<_, _>>().values().sum()
    }

    #[test]
    fn memory_grows_with_what_is_kept_and_no_further() {
        let bins = 4097 + MEL_BANDS;
        let one = bins * HISTORY * size_of::<u16>();
        let mut live = Live::new();
        live.want(&asked(&Projection::ALL));
        live.apply(running("output:1.5", 1, Channels::Stereo));
        let mut frame = 100_000;
        let mut play = |live: &mut Live, rows: usize| {
            for _ in 0..rows {
                // As the engine does it: only what it was asked for.
                let wanted = live.now().main.wanted.iter().map(|it| (*it, -20.0));
                let mut row = row_of(1, frame, &wanted.collect::<Vec<_>>());
                row.fft_size = 8192;
                for spectrum in &mut row.spectra {
                    spectrum.stft_db = vec![-20.0; 4097].into();
                }
                live.apply(Event::Spectrum(row));
                frame += 512;
            }
        };
        // Blocks that were never written are shared as well.
        let spare = one / (HISTORY / BLOCK) * 5;
        play(&mut live, BLOCK);
        assert!(memory(&live, Series::Main) <= 2 * spare);
        play(&mut live, HISTORY);
        assert_eq!(memory(&live, Series::Main), 5 * one);
        for _ in 0..3 {
            assert!(live.freeze());
            assert_eq!(
                memory(&live, Series::Main),
                5 * one,
                "holding takes nothing yet"
            );
            play(&mut live, 1000);
            assert!(memory(&live, Series::Main) <= 5 * one + 17 * spare);
        }
        play(&mut live, HISTORY);
        assert_eq!(
            memory(&live, Series::Main),
            10 * one,
            "nothing is shared any longer"
        );
        live.resume();
        assert_eq!(memory(&live, Series::Main), 5 * one);
        // What nobody asks for goes when nothing is left of it.
        live.want(&asked(&Projection::ALL[..1]));
        play(&mut live, HISTORY + 5);
        assert_eq!(memory(&live, Series::Main), one);
    }

    #[test]
    fn the_engine_is_asked_only_for_something_else() {
        use Projection::{Left, Side, Stereo};
        let source = Fake::default();
        let mut feed = Feed::new(Box::new(source.clone()));
        let demand = |needed: &[Projection], wave| Demand {
            bands: Vec::new(),
            bass: Vec::new(),
            spectra: needed.to_vec(),
            wave,
            attacks: false,
        };
        let asked = |feed: &mut Feed, needed: &[Projection], wave| {
            feed.observe(demand(needed, wave));
            let sent = source.sent.lock().unwrap().drain(..).collect::<Vec<_>>();
            let observed = sent.into_iter().map(|command| match command {
                Command::Observe(demand) => demand,
                other => panic!("{other:?}"),
            });
            observed.collect::<Vec<_>>()
        };
        let once = |needed: &[Projection], wave| [demand(needed, wave)];
        assert_eq!(asked(&mut feed, &[Stereo], false), once(&[Stereo], false));
        assert!(asked(&mut feed, &[Stereo], false).is_empty());
        assert_eq!(asked(&mut feed, &[Stereo], true), once(&[Stereo], true));
        assert!(asked(&mut feed, &[Stereo], true).is_empty());
        let two = [Left, Side];
        assert_eq!(asked(&mut feed, &two, false), once(&two, false));
        assert_eq!(asked(&mut feed, &[], false), once(&[], false));
        // Another engine knows nothing of that.
        let demo = Fake::default();
        feed.replace(Box::new(demo.clone()));
        feed.observe(demand(&[], false));
        let sent = demo.sent.lock().unwrap();
        assert!(matches!(&sent[..], [Command::Observe(it)] if *it == demand(&[], false)));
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
        let gap = |at: f64| {
            now.timeline
                .columns(Series::Main, &Strip::new(at + 1.0, 1.0, 1))[0]
                .gap()
        };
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
        let gap = now
            .timeline
            .columns(Series::Main, &Strip::new(at + 1.0, 1.0, 1))[0]
            .gap();
        let peak = |level| Peak {
            level,
            gap,
            unsupported: false,
        };
        assert_eq!(peak(None).text("dBFS"), "analysis gap with input loss");
        let beside = peak(Some(-10.0));
        assert_eq!(beside.text("dBFS"), "\u{2212}10.0 dBFS");
        assert_eq!(beside.note(), Some("beside a gap with input loss"));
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

    #[test]
    fn a_capture_ends_with_its_engine_but_a_file_goes_on() {
        let running = |frames| ProfileState::Running {
            frames,
            sample_rate: 48_000,
            total: None,
            rows: 0,
            active_rows: 0,
        };
        for (file, answers) in [(false, true), (false, false), (true, false)] {
            let (old, files) = (Fake::default(), Fake::default());
            let mut feed = Feed::new(Box::new(old.clone()));
            let path = file.then(|| PathBuf::from("/music/a.wav"));
            let start = || Box::new(files.clone()) as Box<dyn Engine>;
            let owner = Owner {
                layout: crate::layout::LayoutId::fresh(),
                panel: 7,
            };
            feed.capture(owner, path, Projection::Side, start);
            let id = feed.live.references.running.as_ref().unwrap().id;
            let asked = if file { &files } else { &old };
            let sent = asked.sent.lock().unwrap().last().cloned();
            assert!(
                matches!(sent, Some(Command::CaptureProfile { id: own, .. }) if own == id),
                "{sent:?}"
            );
            asked.emit(Event::Profile {
                id,
                state: running(48_000),
            });
            assert!(feed.drain().overlaps(Parts::PROFILE));
            if answers {
                let state = ProfileState::Failed("interrupted too early".into());
                old.emit(Event::Profile { id, state });
            }
            drop(feed.replace(Box::new(Fake::default())));
            assert_eq!(feed.live.references.running.is_some(), file);
            let failed = feed.live.references.failed.as_ref().map(|it| it.1.as_str());
            let expected = match (file, answers) {
                (true, _) => None,
                (_, true) => Some("interrupted too early"),
                _ => Some("the source has ended"),
            };
            assert_eq!(failed, expected);
            // Ending it goes to the engine that has it.
            feed.end_capture(false);
            let sent = files.sent.lock().unwrap().last().cloned();
            assert_eq!(
                matches!(sent, Some(Command::EndProfile { keep: false, .. })),
                file
            );
        }
    }
}
