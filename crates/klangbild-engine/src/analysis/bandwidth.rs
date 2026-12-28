//! Effective bandwidth and a possible low-pass edge. A heuristic about the
//! signal; it says nothing about codecs or provenance.

use klangbild_core::{Bandwidth, Projection, Reading};

use super::spectrum::Stft;

const SIZE: usize = 4096;
const HOP: usize = 2048;
const BAND_HZ: f64 = 250.0;
/// Bands per kHz.
const KHZ: usize = 4;
/// Frames quieter than −55 dBFS (excluding DC) are not evidence.
const ACTIVE_POWER: f64 = 3.162_277_660_168_379_5e-6;

pub(crate) struct BandwidthMeter {
    rate: u32,
    channels: usize,
    /// One single-channel transform each, because the mean is removed per channel.
    stft: Stft,
    frames: Vec<Vec<f32>>,
    frame: [f32; 1],
    total: Vec<f64>,
    current: Vec<f64>,
    active: u64,
    partial: bool,
}

impl BandwidthMeter {
    pub fn new(rate: u32, channels: usize) -> Self {
        Self {
            rate,
            channels,
            stft: Stft::new(1, SIZE, SIZE),
            frames: (0..channels).map(|_| Vec::with_capacity(SIZE)).collect(),
            frame: [0.0],
            total: vec![0.0; SIZE / 2 + 1],
            current: vec![0.0; SIZE / 2 + 1],
            active: 0,
            partial: false,
        }
    }

    /// Takes finite interleaved frames.
    pub fn push(&mut self, samples: &[f32]) {
        for frame in samples.chunks_exact(self.channels) {
            for (buffer, &x) in self.frames.iter_mut().zip(frame) {
                buffer.push(x);
            }
            if self.frames[0].len() == SIZE {
                self.analyse();
                for buffer in &mut self.frames {
                    buffer.drain(..HOP);
                }
            }
        }
    }

    pub fn gap(&mut self) {
        self.frames.iter_mut().for_each(Vec::clear);
        self.partial = true;
    }

    fn analyse(&mut self) {
        self.current.fill(0.0);
        for buffer in &self.frames {
            let mean = (buffer.iter().map(|&x| x as f64).sum::<f64>() / SIZE as f64) as f32;
            for &x in buffer {
                self.frame[0] = x - mean;
                self.stft.push(&self.frame);
            }
            self.stft.project(Projection::Stereo);
            for (sum, p) in self.current.iter_mut().zip(&self.stft.power) {
                *sum += p / self.channels as f64;
            }
        }
        if self.current[1..].iter().sum::<f64>() > ACTIVE_POWER {
            self.active += 1;
            for (sum, p) in self.total.iter_mut().zip(&self.current) {
                *sum += p;
            }
        }
    }

    pub fn finish(&self) -> Reading<Bandwidth> {
        // At least 2 s of active hops.
        if self.active * (HOP as u64) < 2 * self.rate as u64 {
            return Reading::Unavailable;
        }
        let power: Vec<f64> = self.total.iter().map(|p| p / self.active as f64).collect();
        let bin_hz = self.rate as f64 / SIZE as f64;
        let threshold = 0.99 * power[1..].iter().sum::<f64>();
        let mut cumulative = 0.0;
        let k99 = (1..power.len())
            .find(|&k| {
                cumulative += power[k];
                cumulative >= threshold
            })
            .unwrap_or(power.len() - 1);
        let edge = self.edge(&power, bin_hz);
        let bandwidth = Bandwidth {
            energy_99_hz: (k99 as f64 * bin_hz) as f32,
            possible_edge_hz: edge.map(|(hz, _)| hz as f32),
            edge_drop_db: edge.map(|(_, drop)| drop as f32),
        };
        if self.partial {
            Reading::Partial(bandwidth)
        } else {
            Reading::Valid(bandwidth)
        }
    }

    /// First frequency where the level falls by 25 dB and stays down.
    fn edge(&self, power: &[f64], bin_hz: f64) -> Option<(f64, f64)> {
        // Only full 250 Hz bands; Nyquist joins the last one if it is its upper edge.
        let nyquist = self.rate as f64 / 2.0;
        let count = (nyquist / BAND_HZ).floor() as usize;
        // Without the 2–8 kHz reference bands there is nothing to compare with.
        if count < 8 * KHZ {
            return None;
        }
        let mut bands = vec![0.0; count];
        for (k, p) in power.iter().enumerate() {
            let f = k as f64 * bin_hz;
            let band = (f / BAND_HZ) as usize;
            if band < count {
                bands[band] += p;
            } else if f == count as f64 * BAND_HZ {
                bands[count - 1] += p;
            }
        }
        let db: Vec<f64> = bands.iter().map(|p| 10.0 * p.max(1e-30).log10()).collect();

        // 2–8 kHz is the reference.
        let reference = &db[2 * KHZ..8 * KHZ];
        let max = reference.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        if reference.iter().filter(|&&b| b >= max - 25.0).count() < 18 {
            return None;
        }
        let floor = median(reference) - 20.0;
        (32..=count.checked_sub(2 * KHZ)?).find_map(|k| {
            let before = median(&db[k - KHZ..k]);
            let after = median(&db[k..k + KHZ]);
            let stays_down = db[k + KHZ..k + 2 * KHZ].iter().all(|&b| b <= before - 25.0);
            (before >= floor && before - after >= 25.0 && stays_down)
                .then_some((k as f64 * BAND_HZ, before - after))
        })
    }
}

fn median(values: &[f64]) -> f64 {
    let mut sorted = values.to_vec();
    sorted.sort_by(f64::total_cmp);
    let n = sorted.len();
    (sorted[(n - 1) / 2] + sorted[n / 2]) / 2.0
}

#[cfg(test)]
mod capacity_tests {
    use super::*;

    #[test]
    fn every_channel_frame_is_preallocated() {
        for channels in [1, 2] {
            let meter = BandwidthMeter::new(48_000, channels);
            assert!(meter.frames.iter().all(|frame| frame.capacity() >= SIZE));
        }
    }
}
