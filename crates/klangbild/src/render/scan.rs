//! Which bins each line of pixels in a picture shows.
//!
//! This is worked out once for a height and a range, in double precision, and both the shader and
//! the pointer take it from here. Two calculations that only look the same can round differently,
//! and then the brightest pixel is not the one that reads the peak.

use bytemuck::{Pod, Zeroable};
use klangbild_core::MEL_BANDS;

use super::SLOTS;
use crate::{
    axis::{FrequencyAxis, mel_limits},
    live::{Peak, Ring, UNSUPPORTED, dequantize},
    time::Column,
};

/// How far from the line between two pixels a bin can be and still count as being on it. It is more
/// than what a limit loses when it is stored in single precision, and much less than anybody can
/// see.
const NEAR: f64 = 1e-5;

/// How the bins of a row lie on a frequency axis.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bins {
    pub axis: FrequencyAxis,
    pub count: usize,
    pub fft: usize,
    pub rate: u32,
}

fn mel(hz: f64) -> f64 {
    2595.0 * (1.0 + hz / 700.0).log10()
}

fn from_mel(mel: f64) -> f64 {
    700.0 * (10f64.powf(mel / 2595.0) - 1.0)
}

impl Bins {
    /// Lowest and highest corner of the Mel filters in Mel.
    fn corners(&self) -> [f64; 2] {
        mel_limits(self.rate).map(|hz| mel(f64::from(hz)))
    }

    /// The frequency of a bin, or the middle of a Mel band.
    pub fn hz(&self, bin: usize) -> f64 {
        if let FrequencyAxis::Mel { .. } = self.axis {
            let [low, high] = self.corners();
            from_mel(low + (high - low) * (bin + 1) as f64 / (MEL_BANDS + 1) as f64)
        } else {
            bin as f64 * f64::from(self.rate) / self.fft as f64
        }
    }

    /// Where a frequency is among the bins. It is a whole number in the middle of one.
    pub fn place(&self, hz: f64) -> f64 {
        if let FrequencyAxis::Mel { .. } = self.axis {
            let [low, high] = self.corners();
            (mel(hz) - low) / (high - low) * (MEL_BANDS + 1) as f64 - 1.0
        } else {
            hz * self.fft as f64 / f64::from(self.rate)
        }
    }

    /// The frequency `line` of `height` lines up from the lowest one. Both ends are what was set.
    fn hz_at(&self, line: f64, height: f64) -> f64 {
        let ends = |min: f32, max: f32| [min, max].map(f64::from);
        match self.axis {
            FrequencyAxis::Linear { min, max } => {
                let [min, max] = ends(min, max);
                min + (max - min) * line / height
            }
            FrequencyAxis::Log { min, max } => {
                let [min, max] = ends(min, max);
                min * (max / min).powf(line / height)
            }
            FrequencyAxis::Mel { min, max } => {
                let [low, high] = ends(min, max).map(mel);
                from_mel(low + (high - low) * line / height)
            }
        }
    }
}

/// What one line of pixels shows of a row.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Pod, Zeroable)]
pub struct Line {
    /// The bins whose middle is in it: the first one, and how many. Each bin is in one line only.
    /// What is exactly between two lines is in the upper one, and what is exactly at an end of the
    /// range is in the last line there.
    pub first: u16,
    pub count: u16,
    /// The bin below the middle of the line, and how far it is from there to the next one. If the
    /// line has bins of its own and is at least one bin high, only those count, and this is the
    /// first of them.
    pub base: u32,
    pub part: f32,
    /// Octaves from 1 kHz to the middle of the line, but not from below 20 Hz.
    pub octaves: f32,
}

#[cfg(test)]
thread_local! {
    /// How many tables this thread has made.
    pub static BUILT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Where the level of a pixel comes from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Source {
    /// The bin that has it, twice, or the two that it lies between.
    pub bins: [usize; 2],
    /// Whether that is one bin whose middle is in the pixel.
    pub is_own: bool,
    /// The row that has it, counted from the first one of the column. `None` is between two rows.
    pub row: Option<u32>,
}

impl Source {
    pub fn new(bins: [usize; 2], line: Line, row: u32) -> Self {
        Self {
            bins,
            is_own: bins[0] == bins[1] && line.own().contains(&bins[0]),
            row: Some(row),
        }
    }

    /// For a level between that of this row and of another one.
    pub fn toward(self, bins: [usize; 2], line: Line) -> Self {
        let bins = [self.bins[0].min(bins[0]), self.bins[1].max(bins[1])];
        Self {
            row: None,
            ..Self::new(bins, line, 0)
        }
    }
}

/// What the pointer reads at a pixel.
pub struct Reading {
    pub peak: Peak,
    /// `None` if there is no level.
    pub source: Option<Source>,
}

/// All lines of a picture, from the top.
#[derive(Debug)]
pub struct Scan {
    bins: Bins,
    pub lines: Vec<Line>,
}

impl Scan {
    pub fn new(bins: Bins, height: usize) -> Self {
        #[cfg(test)]
        BUILT.set(BUILT.get() + 1);
        let height = height.max(1);
        let last = bins.count.saturating_sub(1);
        let edge = |line: usize| {
            let place = bins.place(bins.hz_at(line as f64, height as f64));
            let whole = place.round();
            if (place - whole).abs() < NEAR {
                whole
            } else {
                place
            }
        };
        let edges: Vec<_> = (0..=height).map(edge).collect();
        // Both limits belong to the range, however little the way along the axis is off, or what was
        // lost when they were stored in single precision.
        let limit = |line: usize, off: f64| {
            let hz = bins.hz_at(line as f64, height as f64);
            bins.place(hz * (1.0 + off))
        };
        let least = f64::from(f32::EPSILON);
        let lowest = limit(0, -least).ceil();
        let end = limit(height, least).floor() + 1.0;
        let line = |up: usize| {
            let (low, high) = (edges[up], edges[up + 1]);
            let first = if up == 0 { lowest } else { low.ceil() };
            let end = if up + 1 == height { end } else { high.ceil() };
            let [first, end] = [first, end].map(|it| it.clamp(0.0, bins.count as f64) as usize);
            let count = end.saturating_sub(first);
            let middle = ((low + high) / 2.0).clamp(0.0, last as f64);
            let (base, part) = if count > 0 && high - low >= 1.0 {
                (first, 0.0)
            } else {
                (middle.floor() as usize, middle.fract() as f32)
            };
            let hz = bins.hz_at(up as f64 + 0.5, height as f64);
            Line {
                first: first as u16,
                count: count as u16,
                base: base as u32,
                part,
                octaves: (hz.max(20.0) / 1000.0).log2() as f32,
            }
        };
        Self {
            bins,
            lines: (0..height).rev().map(line).collect(),
        }
    }

    pub fn is_for(&self, bins: &Bins, height: usize) -> bool {
        self.bins == *bins && self.lines.len() == height.max(1)
    }

    /// The line at a pixel, counted from the top.
    pub fn line(&self, y: usize) -> Line {
        self.lines[y.min(self.lines.len() - 1)]
    }

    /// What a pixel shows, counted from the top left. The same steps as in the shader. Of several
    /// bins and rows with the same level it is always from the earliest row, and there the lowest
    /// bin.
    pub fn read(&self, ring: &Ring, columns: &[Column], [x, y]: [usize; 2]) -> Reading {
        let line = self.line(y);
        let column = columns.get(x).copied().unwrap_or_default();
        let row = |after: u32| line.level(ring, (column.first + after) % SLOTS);
        let mut best: Option<(f32, Source)> = None;
        for after in 0..column.count {
            let (level, bins) = row(after);
            if best.is_none_or(|(best, _)| level > best) {
                best = Some((level, Source::new(bins, line, after)));
            }
        }
        if column.toward != 0.0
            && let Some((near, source)) = best.filter(|(level, _)| *level > 0.0)
        {
            let (far, bins) = row(if column.toward > 0.0 { 1 } else { SLOTS - 1 });
            if far > 0.0 {
                let level = near + (far - near) * column.toward.abs();
                best = Some((level, source.toward(bins, line)));
            }
        }
        let known = best.filter(|(level, _)| *level > 0.0);
        Reading {
            peak: Peak {
                level: known.map(|(level, _)| dequantize(level)),
                gap: column.gap(),
                unsupported: best.is_some() && known.is_none(),
            },
            source: known.map(|(_, source)| source),
        }
    }
}

impl Line {
    pub fn own(self) -> std::ops::Range<usize> {
        usize::from(self.first)..usize::from(self.first) + usize::from(self.count)
    }

    /// As in the shader: 0 if there is no data for these bins. Also the bin that has this level, or
    /// the two that it is between.
    fn level(self, ring: &Ring, slot: u32) -> (f32, [usize; 2]) {
        let level = |bin: usize| match ring.stored(slot, bin) {
            ..=UNSUPPORTED => 0.0,
            stored => f32::from(stored),
        };
        // A bin whose middle is in this line is in no other one, so it must not get darker here.
        let base = self.base as usize;
        let own = self.own().map(|bin| (level(bin), [bin; 2]));
        let own = own.reduce(|best, own| if own.0 > best.0 { own } else { best });
        if self.part == 0.0 {
            return own.unwrap_or_else(|| (level(base), [base; 2]));
        }
        let (a, b) = (level(base), level(base + 1));
        if a == 0.0 || b == 0.0 {
            // Nothing to blend with.
            return if self.part < 0.5 {
                (a, [base; 2])
            } else {
                (b, [base + 1; 2])
            };
        }
        let between = a + (b - a) * self.part;
        own.filter(|own| own.0 >= between)
            .unwrap_or((between, [base, base + 1]))
    }
}
