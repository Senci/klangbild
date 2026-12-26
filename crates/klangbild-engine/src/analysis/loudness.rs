//! EBU R 128 loudness. `ebur128` does K-weighting and the 400 ms / 3 s windows.
//! The integrated gate is our own, over a list of block energies: restarting
//! the filters at a gap must not lose the programme measured so far.

use ebur128::{EbuR128, Mode};
use klangbild_core::{Loudness, Reading};

use super::{partial_if, validated};

const OFFSET: f64 = -0.691;
/// Gating blocks arrive at 10 Hz; the whole-programme reading ends after 8 h.
const MAX_BLOCKS: usize = 8 * 3600 * 10;

fn lufs(energy: f64) -> f64 {
    OFFSET + 10.0 * energy.log10()
}

fn energy(lufs: f64) -> f64 {
    10f64.powf((lufs - OFFSET) / 10.0)
}

/// ITU-R BS.1770 gating of 400 ms block energies.
pub(crate) fn gated(blocks: &[f64]) -> f64 {
    let mean_above = |gate: f64| {
        let (sum, n) = blocks
            .iter()
            .filter(|&&e| e > gate)
            .fold((0.0, 0u64), |(sum, n), e| (sum + e, n + 1));
        (n > 0).then(|| sum / n as f64)
    };
    let absolute = energy(-70.0);
    let Some(mean) = mean_above(absolute) else {
        return f64::NEG_INFINITY;
    };
    let relative = energy(lufs(mean) - 10.0);
    mean_above(relative.max(absolute)).map_or(f64::NEG_INFINITY, lufs)
}

pub(crate) struct Lufs {
    rate: u32,
    channels: usize,
    meter: EbuR128,
    /// Frames per 100 ms.
    step: usize,
    in_step: usize,
    /// Complete steps since the filters last restarted.
    segment_steps: u64,
    steps: u64,
    blocks: Vec<f64>,
    momentary: Reading<f32>,
    short_term: Reading<f32>,
    integrated: Reading<f32>,
    partial: bool,
    /// A gap ended the segment. The filters restart with the next samples, so
    /// that a file ending in damage still has its last segment to read.
    restart: bool,
}

fn meter(channels: usize, rate: u32) -> Option<EbuR128> {
    EbuR128::new(channels as u32, rate, Mode::S).ok()
}

impl Lufs {
    /// `None` where loudness is not offered: above 48 kHz or beyond stereo.
    pub fn new(rate: u32, channels: usize) -> Option<Self> {
        if rate > 48_000 || !(1..=2).contains(&channels) {
            return None;
        }
        Some(Self {
            rate,
            channels,
            meter: meter(channels, rate)?,
            step: (rate as usize + 5) / 10,
            in_step: 0,
            segment_steps: 0,
            steps: 0,
            blocks: Vec::new(),
            momentary: Reading::Pending,
            short_term: Reading::Pending,
            integrated: Reading::Pending,
            partial: false,
            restart: false,
        })
    }

    pub fn gap(&mut self) {
        self.restart = true;
        self.momentary = Reading::Pending;
        self.short_term = Reading::Pending;
        self.partial = true;
    }

    pub fn push(&mut self, mut samples: &[f32]) {
        if !samples.is_empty() && std::mem::take(&mut self.restart) {
            self.meter = meter(self.channels, self.rate).expect("same parameters as before");
            self.in_step = 0;
            self.segment_steps = 0;
        }
        while !samples.is_empty() {
            let frames = (self.step - self.in_step).min(samples.len() / self.channels);
            let (now, rest) = samples.split_at(frames * self.channels);
            samples = rest;
            self.meter
                .add_frames_f32(now)
                .expect("whole interleaved frames");
            self.in_step += frames;
            if self.in_step == self.step {
                self.in_step = 0;
                self.boundary();
            }
        }
    }

    fn reading(&self, value: f64) -> Reading<f32> {
        if validated(self.rate) {
            Reading::Valid(value as f32)
        } else {
            Reading::Provisional(value as f32)
        }
    }

    /// Runs every 100 ms.
    fn boundary(&mut self) {
        self.segment_steps += 1;
        self.steps += 1;
        if self.segment_steps >= 4 {
            let m = self.meter.loudness_momentary().expect("momentary mode");
            self.momentary = self.reading(m);
            if self.blocks.len() < MAX_BLOCKS {
                self.blocks.push(energy(m));
            } else {
                self.partial = true;
            }
        }
        if self.segment_steps >= 30 {
            let s = self.meter.loudness_shortterm().expect("short-term mode");
            self.short_term = self.reading(s);
        }
        if self.steps.is_multiple_of(10) {
            self.integrate();
        }
    }

    /// End of a file: momentary and short-term are read at the last sample of
    /// the last contiguous segment, not at its last 100 ms tick. No partial
    /// block enters the integrated reading.
    pub fn finish(&mut self) {
        let frames = self.segment_steps * self.step as u64 + self.in_step as u64;
        if frames >= 4 * self.step as u64 {
            let m = self.meter.loudness_momentary().expect("momentary mode");
            self.momentary = self.reading(m);
        }
        if frames >= 30 * self.step as u64 {
            let s = self.meter.loudness_shortterm().expect("short-term mode");
            self.short_term = self.reading(s);
        }
        self.integrate();
    }

    fn integrate(&mut self) {
        if !self.blocks.is_empty() {
            self.integrated = self.reading(gated(&self.blocks));
        }
    }

    pub fn loudness(&self) -> Loudness {
        Loudness {
            momentary: self.momentary,
            short_term: self.short_term,
            integrated: partial_if(self.partial, self.integrated),
        }
    }
}
