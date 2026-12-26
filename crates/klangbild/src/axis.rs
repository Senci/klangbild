//! Mapping between panel positions, frequencies and texture bins, and axis ticks.

use klangbild_core::{MEL_BANDS, WIDTH_BAND_EDGES};

use crate::settings::Scale;

/// Frequency axis of a spectrogram: 0 is the bottom, 1 the top.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FrequencyAxis {
    Linear { min: f32, max: f32 },
    Log { min: f32, max: f32 },
    Mel { min: f32, max: f32 },
}

pub fn hz_to_mel(hz: f32) -> f32 {
    2595.0 * (1.0 + hz / 700.0).log10()
}

pub fn mel_to_hz(mel: f32) -> f32 {
    700.0 * (10f32.powf(mel / 2595.0) - 1.0)
}

/// Lowest and highest edge of the Mel filter bank.
pub fn mel_range(sample_rate: u32) -> (f32, f32) {
    let top = (sample_rate as f32 / 2.0).min(20_000.0);
    (hz_to_mel(WIDTH_BAND_EDGES[0]), hz_to_mel(top))
}

impl FrequencyAxis {
    pub fn new(scale: Scale, min: f32, max: f32) -> Self {
        match scale {
            Scale::Linear => Self::Linear { min, max },
            Scale::Log => Self::Log { min, max },
        }
    }

    pub fn hz(self, position: f32) -> f32 {
        match self {
            Self::Linear { min, max } => min + (max - min) * position,
            Self::Log { min, max } => min * (max / min).powf(position),
            Self::Mel { min, max } => {
                let (low, high) = (hz_to_mel(min), hz_to_mel(max));
                mel_to_hz(low + (high - low) * position)
            }
        }
    }

    pub fn position(self, hz: f32) -> f32 {
        match self {
            Self::Linear { min, max } => (hz - min) / (max - min),
            Self::Log { min, max } => (hz / min).ln() / (max / min).ln(),
            Self::Mel { min, max } => {
                let (low, high) = (hz_to_mel(min), hz_to_mel(max));
                (hz_to_mel(hz) - low) / (high - low)
            }
        }
    }

    /// Round frequencies to label, at least `spacing` apart in axis units.
    pub fn ticks(self, spacing: f32) -> Vec<f32> {
        let (Self::Linear { min, max } | Self::Log { min, max } | Self::Mel { min, max }) = self;
        if let Self::Linear { .. } = self {
            let step = nice_step((max - min) * spacing);
            let first = (min / step).ceil() as i32;
            return (first..)
                .map(|index| index as f32 * step)
                .take_while(|hz| *hz <= max)
                .collect();
        }
        // Prefer decades, then 1-2-5, then the rest.
        let mut ticks: Vec<f32> = Vec::new();
        for digits in [&[1][..], &[2, 5], &[3, 4, 6, 7, 8, 9]] {
            for decade in 1..5 {
                for digit in digits {
                    let hz = *digit as f32 * 10f32.powi(decade);
                    let at = self.position(hz);
                    let free = ticks
                        .iter()
                        .all(|other| (self.position(*other) - at).abs() >= spacing);
                    if (min..=max).contains(&hz) && free {
                        ticks.push(hz);
                    }
                }
            }
        }
        ticks.sort_by(f32::total_cmp);
        ticks
    }
}

/// The smallest of 1, 2 or 5 times a power of ten that is at least `minimum`.
pub fn nice_step(minimum: f32) -> f32 {
    let base = 10f32.powf(minimum.max(1e-6).log10().floor());
    [1.0, 2.0, 5.0, 10.0]
        .map(|factor| factor * base)
        .into_iter()
        .find(|step| *step >= minimum * 0.999)
        .unwrap_or(10.0 * base)
}

/// Texture column of a frequency in an STFT row, as a fractional bin.
pub fn stft_bin(hz: f32, bins: usize, sample_rate: u32) -> f32 {
    hz * 2.0 * (bins - 1) as f32 / sample_rate as f32
}

/// Fractional Mel band of a frequency; the centre of band `k` is `k`.
pub fn mel_band(hz: f32, sample_rate: u32) -> f32 {
    let (low, high) = mel_range(sample_rate);
    (hz_to_mel(hz) - low) / (high - low) * (MEL_BANDS + 1) as f32 - 1.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn axes_invert_and_cover_their_range() {
        for axis in [
            FrequencyAxis::Linear {
                min: 20.0,
                max: 20_000.0,
            },
            FrequencyAxis::Log {
                min: 20.0,
                max: 20_000.0,
            },
            FrequencyAxis::Mel {
                min: 20.0,
                max: 20_000.0,
            },
        ] {
            assert!((axis.hz(0.0) - 20.0).abs() < 0.01);
            assert!((axis.hz(1.0) - 20_000.0).abs() < 10.0);
            for position in [0.1, 0.5, 0.9] {
                assert!((axis.position(axis.hz(position)) - position).abs() < 1e-4);
            }
        }
        let log = FrequencyAxis::Log {
            min: 10.0,
            max: 10_000.0,
        };
        assert!((log.position(100.0) - 1.0 / 3.0).abs() < 1e-5);
    }

    #[test]
    fn bins_match_the_signal_definition() {
        // 1500 Hz at 48 kHz: STFT bin 64, and Mel band 26 centred at 1505.69 Hz.
        assert_eq!(stft_bin(1500.0, 1025, 48_000), 64.0);
        assert!((mel_band(1505.69, 48_000) - 26.0).abs() < 0.01);
        assert_eq!(mel_band(1500.0, 48_000).round(), 26.0);
    }

    #[test]
    fn ticks_are_round_and_apart() {
        let log = FrequencyAxis::Log {
            min: 30.0,
            max: 20_000.0,
        };
        assert_eq!(log.ticks(0.3), [100.0, 1000.0, 10_000.0]);
        assert!(log.ticks(0.06).contains(&5000.0));
        let linear = FrequencyAxis::Linear {
            min: 30.0,
            max: 20_000.0,
        };
        assert_eq!(linear.ticks(0.2), [5000.0, 10_000.0, 15_000.0, 20_000.0]);
        assert_eq!(nice_step(0.3), 0.5);
        assert_eq!(nice_step(12.0), 20.0);
    }
}
