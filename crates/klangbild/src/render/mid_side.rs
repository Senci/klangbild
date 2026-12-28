//! Paired-bin Mid + Side sampling. Keep the shader's `*_pair` functions in step with this.

use super::{HistoryView, SLOTS};
use crate::{
    live::{Peak, Ring, STORED_DB, UNSUPPORTED, dequantize},
    time::Column,
};

/// The selected pair (or interpolation of pairs), never independent component peaks.
pub struct PairReading {
    pub peak: Peak,
    pub components: Option<[f32; 2]>,
    /// Undefined at the storage floor. Mono callers must not present this as stereo balance.
    pub side_fraction: Option<f32>,
}

fn db(power: f32) -> f32 {
    10.0 * power.max(1e-11).log10()
}
fn sum(pair: [f32; 2]) -> f32 {
    pair[0] + pair[1]
}
fn mix(a: [f32; 2], b: [f32; 2], part: f32) -> [f32; 2] {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * part)
}

fn bin_pair(mid: &Ring, side: &Ring, slot: u32, bin: i64) -> [f32; 2] {
    let last = mid.bins().min(side.bins()) as i64 - 1;
    let bin = bin.clamp(0, last) as usize;
    let stored = [mid.stored(slot, bin), side.stored(slot, bin)];
    if stored.iter().any(|v| *v <= UNSUPPORTED) {
        return [-1.0; 2];
    }
    stored.map(|v| {
        if v <= UNSUPPORTED + 1 {
            0.0
        } else {
            10.0_f32.powf(dequantize(f32::from(v)) * 0.1)
        }
    })
}

fn row_pair(mid: &Ring, side: &Ring, slot: u32, low: f32, high: f32) -> [f32; 2] {
    let pair = |bin| bin_pair(mid, side, slot, bin);
    if high - low < 1.0 {
        let centre = (low + high) * 0.5;
        let base = centre.floor() as i64;
        let (a, b) = (pair(base), pair(base + 1));
        let part = centre - centre.floor();
        if a[0] < 0.0 || b[0] < 0.0 {
            return if part < 0.5 { a } else { b };
        }
        let between = mix(a, b, part);
        // As in `row_level`: a bin does not get darker in its own pixel.
        let own = low.ceil();
        let bin = if own as i64 == base { a } else { b };
        return if own < high && sum(bin) > sum(between) {
            bin
        } else {
            between
        };
    }
    let last = mid.bins().min(side.bins()) as i64 - 1;
    let first = (low.ceil() as i64).clamp(0, last);
    let end = (high.ceil() as i64 - 1).clamp(first, last);
    let mut best = [-1.0; 2];
    for bin in first..=end {
        let candidate = pair(bin);
        if sum(candidate) > sum(best) {
            best = candidate;
        }
    }
    best
}

impl HistoryView {
    pub fn read_pair(
        &self,
        mid: &Ring,
        side: &Ring,
        columns: &[Column],
        [x, y]: [usize; 2],
    ) -> PairReading {
        let column = columns.get(x).copied().unwrap_or_default();
        let (low, high) = (self.bin_at(y as f32 + 1.0), self.bin_at(y as f32));
        let row = |after: u32| row_pair(mid, side, (column.first + after) % SLOTS, low, high);
        let mut pair = [-1.0; 2];
        for after in 0..column.count {
            let candidate = row(after);
            if sum(candidate) > sum(pair) {
                pair = candidate;
            }
        }
        if column.toward != 0.0 && pair[0] >= 0.0 {
            let other = row(if column.toward > 0.0 { 1 } else { SLOTS - 1 });
            if other[0] >= 0.0 {
                pair = mix(pair, other, column.toward.abs());
            }
        }
        let known = pair[0] >= 0.0;
        PairReading {
            peak: Peak {
                level: known.then(|| db(sum(pair) * 0.5).max(STORED_DB.0)),
                gap: column.gap(),
                unsupported: false,
            },
            components: known.then(|| pair.map(db)),
            side_fraction: (known && sum(pair) > 0.0).then(|| pair[1] / sum(pair)),
        }
    }
}

/// Same RGB/luminance mapping as `blend_colour` in history.wgsl, also used by the legend.
pub fn colour(fraction: f32, unit: f32, light: bool) -> [f32; 3] {
    let blue = [0.22, 0.52, 0.95];
    let neutral = [0.55; 3];
    let amber = [0.95, 0.55, 0.12];
    let (a, b, t) = if fraction < 0.5 {
        (blue, neutral, fraction * 2.0)
    } else {
        (neutral, amber, (fraction - 0.5) * 2.0)
    };
    let hue: [f32; 3] = std::array::from_fn(|i| a[i] + (b[i] - a[i]) * t);
    let luma = hue[0] * 0.2126 + hue[1] * 0.7152 + hue[2] * 0.0722;
    let background = if light {
        [0.96; 3]
    } else {
        [0.025, 0.030, 0.040]
    };
    std::array::from_fn(|i| {
        background[i] + (hue[i] * 0.40 / luma - background[i]) * unit.clamp(0.0, 1.0)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytemuck::Zeroable;

    fn view(bins: usize, height: f32) -> HistoryView {
        HistoryView {
            size: [1.0, height],
            axis: [0.0, bins as f32],
            bin_scale: 1.0,
            ..HistoryView::zeroed()
        }
    }
    fn column(count: u32) -> [Column; 1] {
        [Column {
            count,
            ..Column::default()
        }]
    }

    #[test]
    fn synthetic_projection_cases_preserve_stereo_mean_power() {
        // signal.md:49: equal, opposite, left only, and right at half amplitude.
        for (mid, side, wanted, fraction) in [
            (-3.0103, -110.0, -6.0206, 0.0),
            (-110.0, -3.0103, -6.0206, 1.0),
            (-9.0309, -9.0309, -9.0309, 0.5),
            (-5.5091, -15.0515, -8.0618, 0.1),
        ] {
            let (mut m, mut s) = (Ring::new(1, 0), Ring::new(1, 0));
            m.push(&[mid]);
            s.push(&[side]);
            let read = view(1, 1.0).read_pair(&m, &s, &column(1), [0, 0]);
            assert!((read.peak.level.unwrap() - wanted).abs() < 0.02);
            assert!((read.side_fraction.unwrap() - fraction).abs() < 0.001);
        }
    }

    #[test]
    fn compressed_bins_and_times_never_combine_independent_maxima() {
        let (mut m, mut s) = (Ring::new(2, 0), Ring::new(2, 0));
        m.push(&[-3.0, -90.0]);
        s.push(&[-90.0, -4.0]);
        m.push(&[-90.0, -90.0]);
        s.push(&[-4.0, -90.0]);
        let read = view(2, 1.0).read_pair(&m, &s, &column(2), [0, 0]);
        assert!((read.peak.level.unwrap() - (-6.0103)).abs() < 0.02);
        assert!(read.side_fraction.unwrap() < 0.001);
    }

    #[test]
    fn interpolation_uses_linear_paired_powers_and_silence_has_no_balance() {
        let (mut m, mut s) = (Ring::new(1, 0), Ring::new(1, 0));
        m.push(&[-3.0103]);
        s.push(&[-110.0]);
        m.push(&[-110.0]);
        s.push(&[-3.0103]);
        let cols = [Column {
            count: 1,
            toward: 0.5,
            ..Column::default()
        }];
        let read = view(1, 1.0).read_pair(&m, &s, &cols, [0, 0]);
        assert!((read.peak.level.unwrap() + 6.0206).abs() < 0.02);
        assert!((read.side_fraction.unwrap() - 0.5).abs() < 0.001);
        let (mut m, mut s) = (Ring::new(1, 0), Ring::new(1, 0));
        m.push(&[f32::NEG_INFINITY]);
        s.push(&[f32::NEG_INFINITY]);
        let read = view(1, 1.0).read_pair(&m, &s, &column(1), [0, 0]);
        assert_eq!(read.peak.level, Some(-110.0));
        assert_eq!(read.side_fraction, None);
        let missing = Ring::new(1, 0);
        assert!(
            view(1, 1.0)
                .read_pair(&m, &missing, &column(1), [0, 0])
                .peak
                .level
                .is_none()
        );
    }
}
