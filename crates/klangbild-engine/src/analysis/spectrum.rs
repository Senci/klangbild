//! STFT, log-Mel band power and stereo width, all from one FFT per channel.
//!
//! What a [`Projection`] shows is taken from the complex bins `L` and `R` of these
//! transforms, which is the same as transforming the projected samples:
//!
//! - Stereo `(|L|² + |R|²) / 2`, or `|L|²` for mono
//! - Left `|L|²`, right `|R|²`
//! - Mid `|L + R|² / 2`, side `|L − R|² / 2`
//!
//! Mid and side therefore hold the sum of the power of left and right, and stereo
//! holds half of it.

use std::{collections::VecDeque, f64::consts::TAU, sync::Arc};

use klangbild_core::{
    AnalysisConfig, FLOOR_DB, MEL_BANDS, Projection, Reading, Series, SpectrumRow, Stamp,
    WIDTH_BAND_EDGES,
};
use realfft::{RealFftPlanner, RealToComplex, num_complex::Complex};

const WIDTH_BANDS: usize = WIDTH_BAND_EDGES.len();

/// Periodic Hann window.
pub(crate) fn hann(n: usize) -> Vec<f32> {
    (0..n)
        .map(|i| (0.5 - 0.5 * (TAU * i as f64 / n as f64).cos()) as f32)
        .collect()
}

fn hz_to_mel(f: f64) -> f64 {
    2595.0 * (1.0 + f / 700.0).log10()
}

fn mel_to_hz(m: f64) -> f64 {
    700.0 * (10f64.powf(m / 2595.0) - 1.0)
}

/// Triangular HTK Mel filters without area normalization.
pub(crate) struct MelBank {
    /// First bin and weights per band; empty when no bin falls inside.
    bands: Vec<(usize, Vec<f64>)>,
    /// Which bands have any bin.
    pub supported: Arc<[bool]>,
    #[cfg(test)]
    pub centres: Vec<f64>,
}

impl MelBank {
    pub fn new(rate: u32, fft_size: usize) -> Self {
        let top = hz_to_mel(20_000f64.min(rate as f64 / 2.0));
        let bottom = hz_to_mel(20.0);
        let edges: Vec<f64> = (0..MEL_BANDS + 2)
            .map(|i| mel_to_hz(bottom + (top - bottom) * i as f64 / (MEL_BANDS + 1) as f64))
            .collect();
        let bin_hz = rate as f64 / fft_size as f64;
        let bands: Vec<(usize, Vec<f64>)> = edges
            .windows(3)
            .map(|e| {
                let first = (e[0] / bin_hz).floor() as usize + 1;
                let weights = (first..=fft_size / 2)
                    .map(|k| {
                        let f = k as f64 * bin_hz;
                        ((f - e[0]) / (e[1] - e[0])).min((e[2] - f) / (e[2] - e[1]))
                    })
                    .take_while(|&w| w > 0.0)
                    .collect();
                (first, weights)
            })
            .collect();
        Self {
            supported: bands
                .iter()
                .map(|(_, weights)| !weights.is_empty())
                .collect(),
            bands,
            #[cfg(test)]
            centres: edges[1..=MEL_BANDS].to_vec(),
        }
    }

    /// Linear band power, or `None` where the FFT has no support.
    pub fn apply<'a>(&'a self, power: &'a [f64]) -> impl Iterator<Item = Option<f64>> + 'a {
        self.bands.iter().map(|(first, weights)| {
            (!weights.is_empty()).then(|| {
                weights
                    .iter()
                    .zip(&power[*first..])
                    .map(|(w, p)| w * p)
                    .sum()
            })
        })
    }
}

/// Short-time Fourier transform over the newest `n` frames every `hop` frames.
pub(crate) struct Stft {
    pub n: usize,
    hop: usize,
    fft: Arc<dyn RealToComplex<f32>>,
    window: Vec<f32>,
    window_sum: f64,
    window_square_sum: f64,
    history: Vec<Vec<f32>>,
    input: Vec<f32>,
    bins: Vec<Vec<Complex<f32>>>,
    scratch: Vec<Complex<f32>>,
    /// Square of the one-sided tone amplitude per bin, of what was projected last.
    tone_square: Vec<f64>,
    /// One-sided windowed mean-square power per bin, of the same.
    pub power: Vec<f64>,
    /// Mid and side power per bin; empty for mono and where nobody needs it.
    pub mid_side: Vec<[f64; 2]>,
}

impl Stft {
    pub fn new(channels: usize, n: usize, hop: usize) -> Self {
        let bins = n / 2 + 1;
        Self {
            mid_side: vec![[0.0; 2]; if channels == 2 { bins } else { 0 }],
            ..Self::lowest(channels, n, hop, bins)
        }
    }

    /// One that looks only at the first `bins`, and not at `mid_side`.
    pub fn lowest(channels: usize, n: usize, hop: usize, bins: usize) -> Self {
        let fft = RealFftPlanner::<f32>::new().plan_fft_forward(n);
        let window = hann(n);
        Self {
            n,
            hop,
            window_sum: window.iter().map(|&w| w as f64).sum(),
            window_square_sum: window.iter().map(|&w| (w as f64).powi(2)).sum(),
            window,
            history: (0..channels).map(|_| Vec::with_capacity(n)).collect(),
            input: fft.make_input_vec(),
            bins: vec![fft.make_output_vec(); channels],
            scratch: fft.make_scratch_vec(),
            tone_square: vec![0.0; bins],
            power: vec![0.0; bins],
            mid_side: Vec::new(),
            fft,
        }
    }

    #[cfg(test)]
    pub fn capacities(&self) -> Vec<usize> {
        self.history.iter().map(Vec::capacity).collect()
    }

    pub fn clear(&mut self) {
        self.history.iter_mut().for_each(Vec::clear);
    }

    /// Adds one frame; true when a new spectrum is available.
    pub fn push(&mut self, frame: &[f32]) -> bool {
        for (history, &x) in self.history.iter_mut().zip(frame) {
            history.push(x);
        }
        if self.history[0].len() < self.n {
            return false;
        }
        self.transform();
        for history in &mut self.history {
            history.drain(..self.hop);
        }
        true
    }

    fn transform(&mut self) {
        for (history, bins) in self.history.iter().zip(&mut self.bins) {
            for ((out, &x), &w) in self.input.iter_mut().zip(history).zip(&self.window) {
                *out = x * w;
            }
            self.fft
                .process_with_scratch(&mut self.input, bins, &mut self.scratch)
                .expect("buffers come from the plan");
        }
        let half = 0.5 * self.power_scale();
        let bins = self.bins[0].iter().zip(self.bins.last().unwrap());
        for (k, (out, (&l, &r))) in self.mid_side.iter_mut().zip(bins).enumerate() {
            let (l, r) = (widen(l), widen(r));
            let scale = one_sided(k, self.n) * half;
            *out = [(l + r).norm_sqr() * scale, (l - r).norm_sqr() * scale];
        }
    }

    fn power_scale(&self) -> f64 {
        1.0 / (self.n as f64 * self.window_square_sum)
    }

    /// Fills `tone_square` and `power` from the newest transforms.
    pub fn project(&mut self, projection: Projection) {
        let power_scale = self.power_scale();
        // For mono both are the only channel.
        let (left, right) = (&self.bins[0], self.bins.last().unwrap());
        let count = self.power.len();
        for (k, (&l, &r)) in left.iter().zip(right).take(count).enumerate() {
            let (l, r) = (widen(l), widen(r));
            let square = match projection {
                Projection::Stereo => 0.5 * (l.norm_sqr() + r.norm_sqr()),
                Projection::Left => l.norm_sqr(),
                Projection::Right => r.norm_sqr(),
                Projection::Mid => 0.5 * (l + r).norm_sqr(),
                Projection::Side => 0.5 * (l - r).norm_sqr(),
            };
            let d = one_sided(k, self.n);
            self.tone_square[k] = square * (d / self.window_sum).powi(2);
            self.power[k] = square * d * power_scale;
        }
    }

    /// Tone levels in dBFS of what was projected last. Silence sits on the floor.
    pub fn tones(&self) -> Arc<[f32]> {
        self.tone_square.iter().map(|&a| floored_db(a)).collect()
    }

    /// The middle of the window whose last frame has the index `index`.
    pub fn centre(&self, epoch: u64, index: u64) -> Stamp {
        let n = self.n as u64;
        Stamp {
            epoch,
            frame: index + 1 - n + n / 2,
        }
    }
}

/// Every bin but the first and the last stands for a negative frequency as well.
fn one_sided(k: usize, n: usize) -> f64 {
    if k == 0 || k == n / 2 { 1.0 } else { 2.0 }
}

fn widen(c: Complex<f32>) -> Complex<f64> {
    Complex::new(c.re as f64, c.im as f64)
}

/// Rolling side-energy fraction per width band.
pub(crate) struct Width {
    band_of_bin: Vec<Option<usize>>,
    rows: VecDeque<[[f64; 2]; WIDTH_BANDS]>,
    length: usize,
}

impl Width {
    pub fn new(rate: u32, fft_size: usize, hop: usize) -> Self {
        let nyquist = fft_size / 2;
        let band_of_bin = (0..=nyquist)
            .map(|k| {
                let f = k as f32 * rate as f32 / fft_size as f32;
                // Nyquist belongs to the band below it, so the last nonempty
                // band keeps its upper endpoint.
                WIDTH_BAND_EDGES
                    .iter()
                    .rposition(|&lo| if k == nyquist { lo < f } else { lo <= f })
            })
            .collect();
        let length = ((rate as f64 * 0.1 / hop as f64).round() as usize).max(1);
        Self {
            band_of_bin,
            rows: VecDeque::with_capacity(length),
            length,
        }
    }

    fn push(&mut self, mid_side: &[[f64; 2]]) {
        let mut row = [[0.0; 2]; WIDTH_BANDS];
        for (&[m, s], band) in mid_side.iter().zip(&self.band_of_bin) {
            if let Some(b) = *band {
                row[b][0] += m;
                row[b][1] += s;
            }
        }
        if self.rows.len() == self.length {
            self.rows.pop_front();
        }
        self.rows.push_back(row);
    }

    pub fn readings(&self) -> [Reading<f32>; WIDTH_BANDS] {
        std::array::from_fn(|b| {
            if self.rows.len() < self.length {
                return Reading::Pending;
            }
            let (m, s) = self
                .rows
                .iter()
                .fold((0.0, 0.0), |(m, s), row| (m + row[b][0], s + row[b][1]));
            // Undefined below −80 dBFS average band power.
            if (m + s) / (self.length as f64) < 1e-8 {
                Reading::Unavailable
            } else {
                Reading::Valid((s / (m + s)) as f32)
            }
        })
    }
}

fn floored_db(power: f64) -> f32 {
    (10.0 * power.log10()).max(FLOOR_DB as f64) as f32
}

pub(crate) struct Spectrum {
    rate: u32,
    stft: Stft,
    mel: MelBank,
    width: Width,
}

impl Spectrum {
    pub fn new(rate: u32, channels: usize, config: &AnalysisConfig) -> Self {
        Self {
            rate,
            stft: Stft::new(channels, config.fft_size, config.hop),
            mel: MelBank::new(rate, config.fft_size),
            width: Width::new(rate, config.fft_size, config.hop),
        }
    }

    pub fn gap(&mut self) {
        self.stft.clear();
        self.width.rows.clear();
    }

    /// Adds the frame with index `index`; returns a row with the `wanted` spectra
    /// when a window completes. Whether there was a loss before it is not known here.
    pub fn push(
        &mut self,
        frame: &[f32],
        epoch: u64,
        index: u64,
        wanted: &[Projection],
    ) -> Option<SpectrumRow> {
        if !self.stft.push(frame) {
            return None;
        }
        if frame.len() == 2 {
            self.width.push(&self.stft.mid_side);
        }
        let spectra = wanted.iter().map(|&projection| self.levels(projection));
        let spectra = spectra.collect();
        Some(SpectrumRow {
            series: Series::Main,
            centre: self.stft.centre(epoch, index),
            sample_rate: self.rate,
            fft_size: self.stft.n,
            hop: self.stft.hop,
            gap_before: false,
            spectra,
            mel_supported: self.mel.supported.clone(),
        })
    }

    fn levels(&mut self, projection: Projection) -> klangbild_core::Spectrum {
        self.stft.project(projection);
        // A band without any FFT bin is −∞ and marked in `mel_supported`.
        let bands = self.mel.apply(&self.stft.power);
        klangbild_core::Spectrum {
            projection,
            stft_db: self.stft.tones(),
            mel_db: bands
                .map(|p| p.map_or(f32::NEG_INFINITY, floored_db))
                .collect(),
        }
    }

    pub fn width(&self) -> [Reading<f32>; WIDTH_BANDS] {
        self.width.readings()
    }
}

#[cfg(test)]
mod capacity_tests {
    use super::*;

    #[test]
    fn every_channel_history_is_preallocated() {
        for channels in [1, 2] {
            // The bass has the same buffers, and a loss only empties them.
            for mut stft in [
                Stft::new(channels, 256, 128),
                Stft::lowest(channels, 256, 128, 10),
            ] {
                stft.clear();
                assert_eq!(stft.history.len(), channels);
                assert!(
                    stft.history
                        .iter()
                        .all(|history| history.capacity() >= stft.n)
                );
            }
        }
    }
}
