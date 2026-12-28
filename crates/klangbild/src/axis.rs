//! Mapping between panel positions, frequencies and texture bins, and axis ticks.

use klangbild_core::WIDTH_BAND_EDGES;

use crate::settings::Scale;

/// Lowest and highest frequency that a panel can be set to.
pub const FREQUENCIES: [f32; 2] = [10.0, 96_000.0];
/// How many times the lowest frequency the highest one has to be at least.
const NARROWEST: f32 = 1.5;

/// The highest frequency that a range can begin with if it ends with this one.
pub fn highest_start(max: f32) -> f32 {
    max / NARROWEST
}

/// The lowest frequency that a range can end with if it begins with this one.
pub fn lowest_end(min: f32) -> f32 {
    min * NARROWEST
}

/// Whether a range is wide enough. Whatever [`highest_start`] and [`lowest_end`] allow is, also
/// after rounding.
fn is_range(min: f32, max: f32) -> bool {
    min <= highest_start(max) * 1.00001
}

/// Whether a panel with these limits can be set to a range.
pub fn is_allowed([min, max]: [f32; 2], [lowest, highest]: [f32; 2]) -> bool {
    min >= lowest && max <= highest && is_range(min, max)
}

/// What is shown of a range where there is only something between these limits: the range that is
/// set, as far as they reach. If too little is left of it, the narrowest one below its end.
pub fn shown_range([min, max]: [f32; 2], [lowest, highest]: [f32; 2]) -> [f32; 2] {
    let max = max.max(lowest_end(lowest)).min(highest);
    let min = min.max(lowest);
    if is_range(min, max) {
        [min, max]
    } else {
        [highest_start(max), max]
    }
}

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

/// Lowest and highest edge of the Mel filter bank in Hz.
pub fn mel_limits(sample_rate: u32) -> [f32; 2] {
    [
        WIDTH_BAND_EDGES[0],
        (sample_rate as f32 / 2.0).min(20_000.0),
    ]
}

/// The same in Mel.
pub fn mel_range(sample_rate: u32) -> (f32, f32) {
    let [low, high] = mel_limits(sample_rate).map(hz_to_mel);
    (low, high)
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
            return round_values(min, max, 1.0, spacing).values;
        }
        if spacing.is_nan() || spacing <= 0.0 {
            return Vec::new();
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

/// Values to label on a linear axis.
pub struct RoundValues {
    /// Distance between two of them.
    pub step: f32,
    pub values: Vec<f32>,
}

impl RoundValues {
    /// Digits after the point that tell two neighbours apart.
    pub fn decimals(&self) -> usize {
        // Steps are 1, 2 or 5 times a power of ten, so nothing lies close to the next digit.
        (0.01 - self.step.log10().floor()).clamp(0.0, 6.0) as usize
    }
}

/// Upper limit for one axis, whatever its length claims to be.
const MAX_TICKS: f32 = 256.0;

/// Round values from `min` to `max` on an axis of the given length, at least `spacing` apart.
///
/// Returns none if nothing fits, also for the inverted or undefined lengths that very small tiles
/// can produce. The count depends on the length alone, so that a wrong step cannot flood a frame.
pub fn round_values(min: f32, max: f32, length: f32, spacing: f32) -> RoundValues {
    let fitting = length / spacing;
    let step = nice_step((max - min) / fitting);
    let drawable = length > 0.0 && spacing > 0.0 && fitting.is_finite() && min < max;
    let first = (min / step).ceil();
    let values = if drawable && first.is_finite() {
        let limit = (fitting.min(MAX_TICKS) as usize) + 2;
        (0..limit)
            .map(|index| (first + index as f32) * step)
            .take_while(|value| *value <= max)
            .collect()
    } else {
        Vec::new()
    };
    RoundValues { step, values }
}

/// The smallest of 1, 2 or 5 times a power of ten that is at least `minimum`.
fn nice_step(minimum: f32) -> f32 {
    let base = 10f32.powf(minimum.max(1e-6).log10().floor());
    [1.0, 2.0, 5.0, 10.0]
        .map(|factor| factor * base)
        .into_iter()
        .find(|step| *step >= minimum * 0.999)
        .unwrap_or(10.0 * base)
}

/// Texture column of a frequency in an STFT row, as a fractional bin.
pub fn stft_bin(hz: f32, fft_size: usize, sample_rate: u32) -> f32 {
    hz * fft_size as f32 / sample_rate as f32
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Choice as _;

    #[test]
    fn neighbours_on_an_axis_never_look_the_same() {
        use crate::widgets::number;
        for exponent in -3..5 {
            for factor in [1.0, 1.3, 2.7, 4.9, 7.7] {
                let length = factor * 10f32.powi(exponent);
                let ticks = round_values(-length * 0.8, length * 0.2, 1600.0, 70.0);
                let text = |value: &f32| number(*value, ticks.decimals());
                let texts: Vec<_> = ticks.values.iter().map(text).collect();
                assert!(texts.windows(2).all(|pair| pair[0] != pair[1]), "{texts:?}");
                // And they are no longer than they have to be.
                let last = |text: &String| text.contains('.') && text.ends_with('0');
                assert!(!texts.iter().all(last), "{texts:?}");
            }
        }
    }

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
        assert_eq!(stft_bin(1500.0, 2048, 48_000), 64.0);
    }

    #[test]
    fn tick_count_is_bounded_for_any_geometry() {
        let odd = [
            f32::NAN,
            f32::INFINITY,
            f32::NEG_INFINITY,
            -1e9,
            -8.0,
            -0.0,
            0.0,
        ];
        for length in odd.into_iter().chain([1e-9, 1.0, 40.0, 1e9]) {
            for spacing in [f32::NAN, -26.0, 0.0, 1e-9, 34.0] {
                for (min, max) in [(-60.0, 3.0), (0.0, 1e9), (5.0, 5.0), (f32::NAN, 1.0)] {
                    let ticks = round_values(min, max, length, spacing).values;
                    assert!(ticks.len() <= 258, "{length} {spacing} {min} {max}");
                }
            }
            for scale in Scale::ALL {
                let axis = FrequencyAxis::new(*scale, 30.0, 20_000.0);
                assert!(axis.ticks(26.0 / length).len() <= 258, "{length}");
            }
        }
        assert!(round_values(-60.0, 3.0, -7.0, 34.0).values.is_empty());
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
        let levels = round_values(-60.0, 3.0, 300.0, 34.0);
        assert_eq!(levels.step, 10.0);
        assert_eq!(levels.values.len(), 7);
        assert_eq!(levels.values[0], -60.0);
        assert_eq!(nice_step(0.3), 0.5);
        assert_eq!(nice_step(12.0), 20.0);
    }
}
