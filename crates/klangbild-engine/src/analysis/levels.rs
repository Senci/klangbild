//! Level meters and audit counters: sample and true peak, rail hits, DC,
//! quiet-block RMS and loudness.

use std::collections::VecDeque;

use ebur128::{EbuR128, Mode};
use klangbild_core::{ChannelMeter, Loudness, Reading};

use super::{Ring, db_amplitude, loudness::Lufs, partial_if};

/// Per-sample rail classification, decided in the source's own number format.
pub(crate) const RAIL_POSITIVE: u8 = 1;
pub(crate) const RAIL_NEGATIVE: u8 = 2;
/// Beyond full scale, which only floating-point sources can be.
pub(crate) const OVER: u8 = 4;

pub(crate) fn float_flags(x: f64) -> u8 {
    let mut flags = 0;
    if x >= 1.0 {
        flags |= RAIL_POSITIVE;
    }
    if x <= -1.0 {
        flags |= RAIL_NEGATIVE;
    }
    if x.abs() > 1.0 {
        flags |= OVER;
    }
    flags
}

/// Which stretch DC offset and quiet-block RMS describe.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Span {
    /// DC over the last second, quiet blocks over the last 30 s.
    Live,
    /// Everything that was fed in.
    File,
}

/// Blocks of 30 s at 50 ms each.
const LIVE_BLOCKS: usize = 600;
const HISTOGRAM_BINS: usize = 2000;
const MIN_BLOCKS: u64 = 20;

enum Blocks {
    Recent(VecDeque<f64>),
    /// 0.1 dB bins from −160 to +40 dB.
    Histogram(Box<[u64; HISTOGRAM_BINS]>),
}

/// RMS of complete 50 ms blocks, and their 10th percentile.
struct Quiet {
    block: usize,
    n: usize,
    mean: f64,
    m2: f64,
    blocks: Blocks,
    total: u64,
    eligible: u64,
    stale: bool,
    estimate: Reading<f32>,
}

impl Quiet {
    fn new(rate: u32, span: Span) -> Self {
        Self {
            block: ((rate as f64 * 0.05).round() as usize).max(1),
            n: 0,
            mean: 0.0,
            m2: 0.0,
            blocks: match span {
                Span::Live => Blocks::Recent(VecDeque::with_capacity(LIVE_BLOCKS)),
                Span::File => Blocks::Histogram(Box::new([0; HISTOGRAM_BINS])),
            },
            total: 0,
            eligible: 0,
            stale: false,
            estimate: Reading::Pending,
        }
    }

    /// A block never spans a gap.
    fn restart_block(&mut self) {
        (self.n, self.mean, self.m2) = (0, 0.0, 0.0);
    }

    fn push(&mut self, x: f64) {
        self.n += 1;
        let delta = x - self.mean;
        self.mean += delta / self.n as f64;
        self.m2 += delta * (x - self.mean);
        if self.n < self.block {
            return;
        }
        // Constant blocks (digital silence) carry no noise information. Their
        // variance is exactly zero; any other block counts, however quiet.
        let rms = (self.m2 / self.n as f64).sqrt();
        self.restart_block();
        self.total += 1;
        self.stale = true;
        let nonzero = rms > 0.0;
        match &mut self.blocks {
            Blocks::Recent(recent) => {
                if recent.len() == LIVE_BLOCKS && recent.pop_front().is_some_and(|r| r > 0.0) {
                    self.eligible -= 1;
                }
                recent.push_back(rms);
                self.eligible += nonzero as u64;
            }
            Blocks::Histogram(bins) => {
                if nonzero {
                    let bin = ((db_amplitude(rms) + 160.0) * 10.0).floor();
                    bins[bin.clamp(0.0, (HISTOGRAM_BINS - 1) as f64) as usize] += 1;
                    self.eligible += 1;
                }
            }
        }
    }

    fn update(&mut self) {
        if !std::mem::take(&mut self.stale) {
            return;
        }
        if self.eligible < MIN_BLOCKS {
            self.estimate = if self.eligible == 0 && self.total >= MIN_BLOCKS {
                Reading::Unavailable
            } else {
                Reading::Pending
            };
            return;
        }
        let rank = (self.eligible as f64 * 0.1).ceil() as u64;
        let db = match &self.blocks {
            Blocks::Recent(recent) => {
                let mut sorted: Vec<f64> = recent.iter().copied().filter(|&r| r > 0.0).collect();
                let (_, r, _) = sorted.select_nth_unstable_by(rank as usize - 1, f64::total_cmp);
                db_amplitude(*r)
            }
            Blocks::Histogram(bins) => {
                let mut seen = 0;
                let bin = bins
                    .iter()
                    .position(|&count| {
                        seen += count;
                        seen >= rank
                    })
                    .expect("rank is within the eligible count");
                -160.0 + (bin as f64 + 0.5) * 0.1
            }
        };
        self.estimate = Reading::Valid(db as f32);
    }
}

pub(crate) struct Channel {
    max_peak: f32,
    pub rail_hits: u64,
    pub longest_rail_run: u64,
    /// Runs of two or more samples on the same rail.
    pub rail_runs: u64,
    pub overs: u64,
    run_rail: u8,
    run: u64,
    sum: f64,
    quiet: Quiet,
    history: Ring,
}

impl Channel {
    fn push(&mut self, x: f32, flags: u8) {
        self.max_peak = self.max_peak.max(x.abs());
        let rail = flags & (RAIL_POSITIVE | RAIL_NEGATIVE);
        if rail == 0 {
            self.run = 0;
        } else {
            self.rail_hits += 1;
            self.run = if rail == self.run_rail {
                self.run + 1
            } else {
                1
            };
            self.rail_runs += (self.run == 2) as u64;
            self.longest_rail_run = self.longest_rail_run.max(self.run);
        }
        self.run_rail = rail;
        self.overs += (flags & OVER != 0) as u64;
        self.sum += x as f64;
        self.quiet.push(x as f64);
        self.history.push(x);
    }
}

/// Interpolated peak from a separate `ebur128` meter.
struct TruePeak {
    rate: u32,
    /// `None` from 192 kHz, where there is no interpolation.
    meter: Option<EbuR128>,
    /// Maximum of the segments before the last gap, linear.
    before: Vec<f64>,
}

impl TruePeak {
    fn new(rate: u32, channels: usize) -> Self {
        Self {
            rate,
            meter: Self::meter(rate, channels),
            before: vec![0.0; channels],
        }
    }

    fn meter(rate: u32, channels: usize) -> Option<EbuR128> {
        (rate < 192_000)
            .then(|| EbuR128::new(channels as u32, rate, Mode::TRUE_PEAK).ok())
            .flatten()
    }

    fn push(&mut self, samples: &[f32]) {
        if let Some(meter) = &mut self.meter {
            meter
                .add_frames_f32(samples)
                .expect("whole interleaved frames");
        }
    }

    fn peak(&self, channel: usize) -> f64 {
        let current = self
            .meter
            .as_ref()
            .and_then(|m| m.true_peak(channel as u32).ok())
            .unwrap_or(0.0);
        current.max(self.before[channel])
    }

    fn gap(&mut self) {
        for c in 0..self.before.len() {
            self.before[c] = self.peak(c);
        }
        self.meter = Self::meter(self.rate, self.before.len());
    }

    /// Lets the interpolator ring out at a genuine end of signal.
    fn flush(&mut self) {
        let zeros = vec![0.0; 48 * self.before.len()];
        self.push(&zeros);
    }

    fn reading(&self, channel: usize, sample_peak: f32) -> Reading<f32> {
        if self.meter.is_none() {
            return Reading::Unavailable;
        }
        let db = db_amplitude(self.peak(channel).max(sample_peak as f64)) as f32;
        // Validated at 48 kHz only. Above it the 2× and 4× interpolators can
        // under-read by more than 1 dB, below it they miss the 192 kHz target.
        if self.rate == 48_000 {
            Reading::Valid(db)
        } else {
            Reading::Provisional(db)
        }
    }
}

pub(crate) struct Meter {
    rate: u32,
    span: Span,
    pub per_channel: Vec<Channel>,
    true_peak: TruePeak,
    loudness: Option<Lufs>,
    frames: u64,
    gapped: bool,
}

impl Meter {
    pub fn new(rate: u32, channels: usize, span: Span) -> Self {
        // Live DC needs a second of history, the trailing peak 100 ms.
        let history = match span {
            Span::Live => rate as usize,
            Span::File => rate as usize / 10,
        };
        Self {
            rate,
            span,
            per_channel: (0..channels)
                .map(|_| Channel {
                    max_peak: 0.0,
                    rail_hits: 0,
                    longest_rail_run: 0,
                    rail_runs: 0,
                    overs: 0,
                    run_rail: 0,
                    run: 0,
                    sum: 0.0,
                    quiet: Quiet::new(rate, span),
                    history: Ring::new(history),
                })
                .collect(),
            true_peak: TruePeak::new(rate, channels),
            loudness: Lufs::new(rate, channels),
            frames: 0,
            gapped: false,
        }
    }

    /// Takes finite interleaved frames; `flags` overrides the float rail test
    /// for integer sources.
    pub fn push(&mut self, samples: &[f32], flags: Option<&[u8]>) {
        let channels = self.per_channel.len();
        for (i, &x) in samples.iter().enumerate() {
            let flags = flags.map_or_else(|| float_flags(x as f64), |f| f[i]);
            self.per_channel[i % channels].push(x, flags);
        }
        self.frames += (samples.len() / channels) as u64;
        self.true_peak.push(samples);
        if let Some(loudness) = &mut self.loudness {
            loudness.push(samples);
        }
    }

    pub fn gap(&mut self) {
        self.gapped = true;
        for channel in &mut self.per_channel {
            channel.run = 0;
            channel.run_rail = 0;
            channel.quiet.restart_block();
            channel.history.clear();
        }
        self.true_peak.gap();
        if let Some(loudness) = &mut self.loudness {
            loudness.gap();
        }
    }

    /// Marks readings partial even without a positioned gap, e.g. a truncated file.
    pub fn mark_incomplete(&mut self) {
        self.gapped = true;
    }

    /// End of a file. `clean_end` says that the signal is known to end here;
    /// if it may go on, silence must not be assumed to follow.
    pub fn finish(&mut self, clean_end: bool) {
        if clean_end {
            self.true_peak.flush();
        }
        if let Some(loudness) = &mut self.loudness {
            loudness.finish();
        }
    }

    /// Histories of the first two channels.
    pub fn stereo_history(&self) -> (&Ring, &Ring) {
        (&self.per_channel[0].history, &self.per_channel[1].history)
    }

    pub fn channels(&mut self) -> Vec<ChannelMeter> {
        let (span, rate, frames, gapped) = (self.span, self.rate, self.frames, self.gapped);
        let true_peak = &self.true_peak;
        self.per_channel
            .iter_mut()
            .enumerate()
            .map(|(c, channel)| {
                channel.quiet.update();
                let trailing = channel
                    .history
                    .last(rate as usize / 10)
                    .fold(0.0f32, |m, x| m.max(x.abs()));
                let dc_offset = match span {
                    Span::Live if channel.history.len() == rate as usize => {
                        let sum: f64 = channel.history.last(rate as usize).map(f64::from).sum();
                        Reading::Valid((sum / rate as f64) as f32)
                    }
                    Span::File if frames > 0 => {
                        partial_if(gapped, Reading::Valid((channel.sum / frames as f64) as f32))
                    }
                    _ => Reading::Pending,
                };
                ChannelMeter {
                    peak_dbfs: db_amplitude(trailing as f64) as f32,
                    max_peak_dbfs: db_amplitude(channel.max_peak as f64) as f32,
                    true_peak_dbtp: partial_if(gapped, true_peak.reading(c, channel.max_peak)),
                    rail_hits: channel.rail_hits,
                    longest_rail_run: channel.longest_rail_run,
                    overs: channel.overs,
                    dc_offset,
                    quiet_rms_dbfs: match span {
                        Span::File => partial_if(gapped, channel.quiet.estimate),
                        Span::Live => channel.quiet.estimate,
                    },
                }
            })
            .collect()
    }

    pub fn loudness(&self) -> Loudness {
        let mut loudness = match &self.loudness {
            Some(l) => l.loudness(),
            None => Loudness {
                momentary: Reading::Unavailable,
                short_term: Reading::Unavailable,
                integrated: Reading::Unavailable,
            },
        };
        loudness.integrated = partial_if(self.gapped, loudness.integrated);
        loudness
    }
}
