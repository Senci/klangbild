//! Goniometer points and phase correlation.

use std::{f64::consts::FRAC_1_SQRT_2, sync::Arc};

use klangbild_core::Reading;

use super::Ring;

const MAX_POINTS: usize = 2048;

/// `[side, mid]` for the newest `window` frames, evenly thinned to 2048 points.
pub(crate) fn goniometer(left: &Ring, right: &Ring, window: usize) -> Arc<[[f32; 2]]> {
    let count = window.min(left.len());
    let points = count.min(MAX_POINTS);
    let k = FRAC_1_SQRT_2 as f32;
    let mut pairs = left.last(count).zip(right.last(count));
    let mut taken = 0;
    (0..points)
        .map(|i| {
            let index = i * count / points;
            let (l, r) = pairs.nth(index - taken).expect("index is below count");
            taken = index + 1;
            [(l - r) * k, (l + r) * k]
        })
        .collect()
}

/// Zero-lag Pearson correlation over the newest `window` frames.
pub(crate) fn correlation(left: &Ring, right: &Ring, window: usize) -> Reading<f32> {
    if window == 0 || left.len() < window {
        return Reading::Pending;
    }
    let n = window as f64;
    let mean = |ring: &Ring| ring.last(window).map(f64::from).sum::<f64>() / n;
    let (ml, mr) = (mean(left), mean(right));
    let (mut ll, mut rr, mut lr) = (0.0, 0.0, 0.0);
    for (l, r) in left.last(window).zip(right.last(window)) {
        let (l, r) = (l as f64 - ml, r as f64 - mr);
        ll += l * l;
        rr += r * r;
        lr += l * r;
    }
    if ll / n <= 1e-10 || rr / n <= 1e-10 {
        return Reading::Unavailable;
    }
    Reading::Valid((lr / (ll * rr).sqrt()).clamp(-1.0, 1.0) as f32)
}
