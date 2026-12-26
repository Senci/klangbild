//! Latest data from the engine, ready to draw.

use std::{
    collections::VecDeque,
    ops::Range,
    path::PathBuf,
    sync::{Arc, Mutex, mpsc::Receiver},
    time::Duration,
};

use eframe::egui::{Context, ViewportId};
use klangbild_core::{
    AuditReport, Channels, Engine, Event, Format, MEL_BANDS, Meters, ScopeFrame, SourceInfo,
    SpectrumRow, Status, StereoFrame,
};

/// Rows kept per spectrogram, about 43 s at 48 kHz.
pub const HISTORY: usize = 4096;
/// Calibrated range of stored levels, independent of what a panel displays.
pub const STORED_DB: (f32, f32) = (-110.0, 20.0);
/// Rows the display stays behind, so that uneven delivery does not make scrolling stutter.
const LAG: f64 = 3.0;

/// Ring of quantized rows. The GPU texture has the same layout, so uploads are plain slices.
pub struct Ring {
    bins: usize,
    data: Vec<u16>,
    /// Rows ever written.
    total: u64,
    /// Changes when the row format does; the texture must then be recreated.
    pub generation: u32,
}

impl Ring {
    fn new(bins: usize, generation: u32) -> Self {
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

    fn push(&mut self, levels: &[f32]) {
        let slot = slot(self.total);
        let row = &mut self.data[slot * self.bins..][..self.bins];
        for (stored, level) in row.iter_mut().zip(levels) {
            *stored = quantize(*level);
        }
        self.total += 1;
    }

    /// Empty rows keep missing time visible instead of closing the gap.
    fn push_gap(&mut self, rows: u64) {
        for _ in 0..rows.min(HISTORY as u64) {
            let slot = slot(self.total);
            self.data[slot * self.bins..][..self.bins].fill(0);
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

    /// Level at a row counted from the first one ever, or `None` if it is gone or missing.
    pub fn level(&self, row: i64, bin: usize) -> Option<f32> {
        let row = u64::try_from(row).ok()?;
        let held = row < self.total && row + HISTORY as u64 >= self.total;
        if !held || bin >= self.bins {
            return None;
        }
        let stored = self.data[slot(row) * self.bins + bin];
        (stored > 0).then(|| dequantize(stored))
    }
}

fn slot(row: u64) -> usize {
    (row % HISTORY as u64) as usize
}

/// 0 is reserved for missing data.
fn quantize(level: f32) -> u16 {
    let (low, high) = STORED_DB;
    let unit = ((level - low) / (high - low)).clamp(0.0, 1.0);
    1 + (unit * 65_534.0).round() as u16
}

fn dequantize(stored: u16) -> f32 {
    let (low, high) = STORED_DB;
    low + f32::from(stored - 1) / 65_534.0 * (high - low)
}

pub struct Live {
    pub status: Status,
    pub sources: Vec<SourceInfo>,
    pub stft: Arc<Mutex<Ring>>,
    pub mel: Arc<Mutex<Ring>>,
    pub sample_rate: u32,
    hop: usize,
    last_row: Option<(u64, u64)>,
    /// Right edge of the spectrograms in rows, slightly behind the newest one.
    edge: f64,
    last: f64,
    /// Seconds of display time; stands still while frozen.
    pub clock: f64,
    pub scope: Option<ScopeFrame>,
    /// Recent frames with a running number, so that every goniometer draws each one once.
    pub stereo: VecDeque<(u64, StereoFrame)>,
    pub meters: Option<Meters>,
    pub audit: Option<AuditReport>,
    pub audit_error: Option<String>,
    auditing: Option<PathBuf>,
    pub frozen: bool,
}

impl Live {
    pub fn new() -> Self {
        Self {
            status: Status::Idle,
            sources: Vec::new(),
            stft: Arc::new(Mutex::new(Ring::new(1025, 0))),
            mel: Arc::new(Mutex::new(Ring::new(MEL_BANDS, 0))),
            sample_rate: 48_000,
            hop: 512,
            last_row: None,
            edge: 0.0,
            last: 0.0,
            clock: 0.0,
            scope: None,
            stereo: VecDeque::new(),
            meters: None,
            audit: None,
            audit_error: None,
            auditing: None,
            frozen: false,
        }
    }

    /// Takes all pending events. Returns whether anything visible changed.
    pub fn drain(&mut self, engine: &mut dyn Engine) -> bool {
        let mut changed = false;
        while let Some(event) = engine.poll() {
            let about_signal = !matches!(
                event,
                Event::Sources(_) | Event::Status(_) | Event::Audit(_)
            );
            changed |= !(self.frozen && about_signal);
            self.apply(event);
        }
        changed
    }

    /// Advances the scroll position to `now` in seconds.
    pub fn advance(&mut self, now: f64) {
        let elapsed = (now - self.last).clamp(0.0, 1.0);
        self.last = self.last.max(now);
        if !self.frozen {
            self.clock += elapsed;
            let newest = self.newest();
            let target = newest - LAG;
            self.edge += elapsed * self.rows_per_second();
            self.edge += (target - self.edge) * (elapsed * 4.0).min(1.0);
            self.edge = self.edge.clamp(newest - 12.0, newest);
        }
    }

    fn newest(&self) -> f64 {
        self.stft.lock().expect("never poisoned").total as f64
    }

    pub fn edge(&self) -> f64 {
        self.edge
    }

    pub fn rows_per_second(&self) -> f64 {
        f64::from(self.sample_rate) / self.hop as f64
    }

    pub fn is_running(&self) -> bool {
        matches!(self.status, Status::Running { .. })
    }

    pub fn format(&self) -> Option<Format> {
        match self.status {
            Status::Running { format, .. } => Some(format),
            _ => None,
        }
    }

    pub fn is_mono(&self) -> bool {
        self.format()
            .is_some_and(|format| format.channels == Channels::Mono)
    }

    /// Whether spectrograms still have to scroll.
    pub fn is_scrolling(&self) -> bool {
        !self.frozen && self.is_running()
    }

    fn apply(&mut self, event: Event) {
        match event {
            Event::Sources(sources) => self.sources = sources,
            Event::Status(status) => self.set_status(status),
            Event::Audit(report) => {
                self.auditing = None;
                self.audit_error = None;
                self.audit = Some(report);
            }
            // While frozen the picture stays as it is; the skipped time shows up as a gap.
            _ if self.frozen => {}
            Event::Spectrum(row) => self.push_row(&row),
            Event::Scope(frame) => self.scope = Some(frame),
            Event::Stereo(frame) => {
                let number = self.stereo.back().map_or(1, |(number, _)| number + 1);
                self.stereo.push_back((number, frame));
                if self.stereo.len() > 32 {
                    self.stereo.pop_front();
                }
            }
            Event::Meters(meters) => self.meters = Some(meters),
        }
    }

    fn set_status(&mut self, status: Status) {
        match &status {
            Status::Auditing { path, .. } => {
                self.auditing = Some(path.clone());
                self.audit_error = None;
            }
            Status::Error(message) if self.auditing.is_some() => {
                self.auditing = None;
                self.audit_error = Some(message.clone());
            }
            Status::Running { label, .. } => {
                // Readings of another source would be misleading.
                let same =
                    matches!(&self.status, Status::Running { label: old, .. } if old == label);
                if !same && !self.frozen {
                    self.meters = None;
                    self.scope = None;
                }
            }
            _ => {}
        }
        self.status = status;
    }

    /// Remembers which file was requested, so that an error can be shown next to it.
    pub fn expect_audit(&mut self, path: PathBuf) {
        self.audit_error = None;
        self.auditing = Some(path);
    }

    fn push_row(&mut self, row: &SpectrumRow) {
        let mut stft = self.stft.lock().expect("never poisoned");
        let mut mel = self.mel.lock().expect("never poisoned");
        let new_format = stft.bins != row.stft_db.len()
            || self.sample_rate != row.sample_rate
            || self.hop != row.hop;
        if new_format {
            let generation = stft.generation + 1;
            *stft = Ring::new(row.stft_db.len(), generation);
            *mel = Ring::new(MEL_BANDS, generation);
            self.sample_rate = row.sample_rate;
            self.hop = row.hop;
            self.edge = 0.0;
        } else if let Some((epoch, frame)) = self.last_row {
            let missing = if epoch == row.centre.epoch {
                let step = row.centre.frame.saturating_sub(frame);
                (step / row.hop as u64).saturating_sub(1)
            } else {
                2
            };
            let missing = missing.max(u64::from(row.gap_before));
            stft.push_gap(missing);
            mel.push_gap(missing);
        }
        self.last_row = Some((row.centre.epoch, row.centre.frame));
        stft.push(&row.stft_db);
        mel.push(&row.mel_db);
    }
}

/// The engine and what it delivered, shared by all windows.
pub struct Feed {
    pub engine: Box<dyn Engine>,
    pub live: Live,
    /// Open windows, to be redrawn when data arrives.
    pub viewports: Vec<ViewportId>,
}

/// Collects events on a thread of its own, so that the queue is emptied even while every window
/// is hidden, and a frozen picture causes no redraws.
pub fn pump(feed: Arc<Mutex<Feed>>, wake: Receiver<()>, ctx: Context) {
    std::thread::spawn(move || {
        while wake.recv().is_ok() {
            let viewports = {
                let mut feed = feed.lock().expect("never poisoned");
                let Feed {
                    engine,
                    live,
                    viewports,
                } = &mut *feed;
                if !live.drain(engine.as_mut()) {
                    continue;
                }
                viewports.clone()
            };
            for viewport in viewports {
                // Moving pictures redraw by themselves; numbers need no more than this.
                ctx.request_repaint_after_for(Duration::from_millis(33), viewport);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use klangbild_core::Stamp;

    fn row(epoch: u64, frame: u64, level: f32) -> SpectrumRow {
        SpectrumRow {
            centre: Stamp { epoch, frame },
            sample_rate: 48_000,
            hop: 512,
            gap_before: false,
            stft_db: vec![level; 1025].into(),
            mel_db: vec![level; MEL_BANDS].into(),
        }
    }

    #[test]
    fn levels_survive_quantization() {
        for level in [-110.0, -60.02, -6.0206, 0.0, 12.0] {
            assert!((dequantize(quantize(level)) - level).abs() < 0.002);
        }
        assert_eq!(quantize(f32::NEG_INFINITY), 1);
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

    #[test]
    fn missing_time_stays_visible() {
        let mut live = Live::new();
        live.apply(Event::Spectrum(row(1, 1024, -10.0)));
        live.apply(Event::Spectrum(row(1, 1536, -10.0)));
        live.apply(Event::Spectrum(row(1, 1536 + 4 * 512, -10.0)));
        let ring = live.stft.lock().unwrap();
        assert_eq!(ring.total(), 6);
        assert_eq!(ring.level(2, 0), None);
        assert!(ring.level(5, 0).is_some());
    }

    #[test]
    fn a_frozen_picture_ignores_signal_but_not_status() {
        let mut live = Live::new();
        live.frozen = true;
        live.apply(Event::Spectrum(row(1, 1024, -10.0)));
        let label = "Player".to_owned();
        live.apply(Event::Status(Status::Lost { label }));
        assert_eq!(live.stft.lock().unwrap().total(), 0);
        assert!(matches!(live.status, Status::Lost { .. }));
    }
}
