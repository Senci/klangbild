//! STFT, log-Mel band power and stereo width, all from one FFT per channel.

use std::{collections::VecDeque, f64::consts::TAU, sync::Arc};

use klangbild_core::{
    AnalysisConfig, FLOOR_DB, MEL_BANDS, Reading, SpectrumRow, Stamp, WIDTH_BAND_EDGES,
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
    /// `mean_c A_c²` per bin, `A` the one-sided tone amplitude.
    pub tone_square: Vec<f64>,
    /// `mean_c P_c` per bin, one-sided windowed mean-square power.
    pub power: Vec<f64>,
    /// Mid and side power per bin; empty for mono.
    pub mid_side: Vec<[f64; 2]>,
}

impl Stft {
    pub fn new(channels: usize, n: usize, hop: usize) -> Self {
        let fft = RealFftPlanner::<f32>::new().plan_fft_forward(n);
        let window = hann(n);
        let bins = n / 2 + 1;
        Self {
            n,
            hop,
            window_sum: window.iter().map(|&w| w as f64).sum(),
            window_square_sum: window.iter().map(|&w| (w as f64).powi(2)).sum(),
            window,
            history: vec![Vec::with_capacity(n); channels],
            input: fft.make_input_vec(),
            bins: vec![fft.make_output_vec(); channels],
            scratch: fft.make_scratch_vec(),
            tone_square: vec![0.0; bins],
            power: vec![0.0; bins],
            mid_side: vec![[0.0; 2]; if channels == 2 { bins } else { 0 }],
            fft,
        }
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
        let channels = self.history.len();
        for (history, bins) in self.history.iter().zip(&mut self.bins) {
            for ((out, &x), &w) in self.input.iter_mut().zip(history).zip(&self.window) {
                *out = x * w;
            }
            self.fft
                .process_with_scratch(&mut self.input, bins, &mut self.scratch)
                .expect("buffers come from the plan");
        }
        let nyquist = self.n / 2;
        let power_scale = 1.0 / (self.n as f64 * self.window_square_sum);
        for k in 0..=nyquist {
            let d = if k == 0 || k == nyquist { 1.0 } else { 2.0 };
            let square: f64 = self
                .bins
                .iter()
                .map(|bins| widen(bins[k]).norm_sqr())
                .sum::<f64>()
                / channels as f64;
            self.tone_square[k] = square * (d / self.window_sum).powi(2);
            self.power[k] = square * d * power_scale;
            if channels == 2 {
                let (l, r) = (widen(self.bins[0][k]), widen(self.bins[1][k]));
                let half = 0.5 * d * power_scale;
                self.mid_side[k] = [(l + r).norm_sqr() * half, (l - r).norm_sqr() * half];
            }
        }
    }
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
    gap_before: bool,
}

impl Spectrum {
    pub fn new(rate: u32, channels: usize, config: &AnalysisConfig) -> Self {
        Self {
            rate,
            stft: Stft::new(channels, config.fft_size, config.hop),
            mel: MelBank::new(rate, config.fft_size),
            width: Width::new(rate, config.fft_size, config.hop),
            gap_before: false,
        }
    }

    pub fn gap(&mut self) {
        self.stft.clear();
        self.width.rows.clear();
        self.gap_before = true;
    }

    /// Adds the frame with index `index`; returns a row when a window completes.
    pub fn push(&mut self, frame: &[f32], epoch: u64, index: u64) -> Option<SpectrumRow> {
        if !self.stft.push(frame) {
            return None;
        }
        if frame.len() == 2 {
            self.width.push(&self.stft.mid_side);
        }
        let n = self.stft.n as u64;
        Some(SpectrumRow {
            centre: Stamp {
                epoch,
                frame: index + 1 - n + n / 2,
            },
            sample_rate: self.rate,
            hop: self.stft.hop,
            gap_before: std::mem::take(&mut self.gap_before),
            stft_db: self
                .stft
                .tone_square
                .iter()
                .map(|&a| floored_db(a))
                .collect(),
            // Silence sits on the floor; a band without any FFT bin is −∞ and
            // marked in `mel_supported`.
            mel_db: self
                .mel
                .apply(&self.stft.power)
                .map(|p| p.map_or(f32::NEG_INFINITY, floored_db))
                .collect(),
            mel_supported: self.mel.supported.clone(),
        })
    }

    pub fn width(&self) -> [Reading<f32>; WIDTH_BANDS] {
        self.width.readings()
    }
}
