//! Levels per third octave, for comparing one piece of audio with another.
//!
//! Profile v1 is item 6 of the measurements in `docs/research/product-design.md`. The
//! numbers are powers, not tone levels: a tone and a band of noise with the same power
//! read the same, and a sine with amplitude 0.5 has −9.03 dB.

use std::{ops::Range, path::PathBuf};

use crate::{Projection, Stamp};

/// Names everything that decides what a number in a [`Profile`] means. Profiles of
/// different methods cannot be compared.
pub const PROFILE_METHOD: u32 = 1;
/// Samples behind each row, with a periodic Hann window, and from one row to the next.
pub const PROFILE_FFT_SIZE: usize = 8_192;
pub const PROFILE_HOP: usize = 2_048;
/// Third octaves from 25 Hz to about 20.3 kHz.
pub const PROFILE_BANDS: usize = 29;
/// How much of a live source a job takes, and how far back an input is compared.
pub const PROFILE_SECONDS: u32 = 30;
/// Rows whose bands hold more power than this together count. Others are silence.
pub const PROFILE_ACTIVE_POWER: f64 = 1e-6;
/// With fewer rows that count there is no result.
pub const PROFILE_MIN_ROWS: u32 = 20;

/// Linear power per band; 0 where a band has no support, see [`band_bins`].
pub type BandPowers = [f32; PROFILE_BANDS];

/// Where a band begins and ends in Hz. The end belongs to the next one.
pub fn band_edges(band: usize) -> [f64; 2] {
    [band, band + 1].map(|edge| 25.0 * 2f64.powf(edge as f64 / 3.0))
}

/// The bins whose centres are in a band. None if the band reaches above Nyquist or lies
/// between two bins: then nothing is known about it, which is not silence.
pub fn band_bins(sample_rate: u32, band: usize) -> Range<usize> {
    let rate = f64::from(sample_rate.max(1));
    let [low, high] = band_edges(band);
    if high > rate / 2.0 {
        return 0..0;
    }
    let bin = |hz: f64| (hz * PROFILE_FFT_SIZE as f64 / rate).ceil() as usize;
    bin(low)..bin(high)
}

/// The band powers of [`PROFILE_FFT_SIZE`] samples.
#[derive(Clone, Debug)]
pub struct BandRow {
    /// The middle of the samples, all of them of one source without a loss.
    pub centre: Stamp,
    pub sample_rate: u32,
    /// Samples were lost since the row before it, as in [`SpectrumRow`](crate::SpectrumRow).
    pub gap_before: bool,
    /// One for each projection asked for, in the order of [`Projection::ALL`]. A mono
    /// source has nothing but [`Projection::Stereo`].
    pub bands: Vec<(Projection, BandPowers)>,
}

/// Collects rows. The only way to a mean or a maximum, live, from a file and on screen, so
/// that all of them count the same rows.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BandSum {
    pub rows: u32,
    /// Those with more than [`PROFILE_ACTIVE_POWER`]. Only they are in the sums.
    pub active_rows: u32,
    sum: [f64; PROFILE_BANDS],
    max: [f64; PROFILE_BANDS],
}

impl BandSum {
    pub fn add(&mut self, row: &BandPowers) {
        self.rows += 1;
        if row.iter().copied().map(f64::from).sum::<f64>() <= PROFILE_ACTIVE_POWER {
            return;
        }
        self.active_rows += 1;
        for ((sum, max), power) in self.sum.iter_mut().zip(&mut self.max).zip(row) {
            *sum += f64::from(*power);
            *max = max.max(f64::from(*power));
        }
    }

    /// Mean and maximum of the rows that count, if there are [`PROFILE_MIN_ROWS`] of them.
    pub fn levels(&self) -> Option<[[f64; PROFILE_BANDS]; 2]> {
        let count = f64::from(self.active_rows);
        (self.active_rows >= PROFILE_MIN_ROWS).then(|| [self.sum.map(|sum| sum / count), self.max])
    }

    /// The result of a job whose rows followed each other without a gap, or why there is none.
    pub fn finish(
        &self,
        projection: Projection,
        sample_rate: u32,
        end: ProfileEnd,
    ) -> ProfileState {
        let Self {
            rows, active_rows, ..
        } = *self;
        let Some([mean, max]) = self.levels() else {
            let why = match end {
                ProfileEnd::Complete | ProfileEnd::OpenEnd if rows >= PROFILE_MIN_ROWS => {
                    "too little signal"
                }
                ProfileEnd::Complete | ProfileEnd::OpenEnd => "too short",
                ProfileEnd::Stopped => "stopped too early",
                ProfileEnd::Interrupted => "interrupted too early",
            };
            return ProfileState::Failed(format!(
                "{why}: {active_rows} of at least {PROFILE_MIN_ROWS} steps with signal"
            ));
        };
        ProfileState::Done(Box::new(Profile {
            method: PROFILE_METHOD,
            projection,
            sample_rate,
            frames: PROFILE_FFT_SIZE as u64 + u64::from(rows - 1) * PROFILE_HOP as u64,
            rows,
            active_rows,
            end,
            mean,
            max,
        }))
    }
}

/// Names one job. The caller chooses a fresh one for every
/// [`CaptureProfile`](crate::Command::CaptureProfile).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct ProfileId(pub u64);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProfileSource {
    /// The next [`PROFILE_SECONDS`] of whatever is analysed, from the first sample that
    /// arrives. If the source is still connecting, the job waits for it.
    Live,
    /// A whole file at its own rate.
    File(PathBuf),
}

/// Why a job stopped collecting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProfileEnd {
    /// All that was asked for.
    Complete,
    /// Ended early by [`EndProfile`](crate::Command::EndProfile).
    Stopped,
    /// All that the file has, but nothing in it says how long it should be. Its end could be
    /// missing without a trace, which is no fault that anybody has seen.
    OpenEnd,
    /// Samples were lost, the source or its format changed, or the rest of the file cannot
    /// be read. It covers what came before.
    Interrupted,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    /// [`PROFILE_METHOD`] for new ones.
    pub method: u32,
    pub projection: Projection,
    pub sample_rate: u32,
    /// Samples from the first to the last one in any row.
    pub frames: u64,
    pub rows: u32,
    pub active_rows: u32,
    pub end: ProfileEnd,
    /// Linear power of the active rows; 0 where [`band_bins`] has none.
    pub mean: [f64; PROFILE_BANDS],
    pub max: [f64; PROFILE_BANDS],
}

#[derive(Clone, Debug, PartialEq)]
pub enum ProfileState {
    Running {
        /// Samples so far, at `sample_rate`, which is 0 as long as nothing arrived.
        frames: u64,
        sample_rate: u32,
        /// How many there will be, if it is known.
        total: Option<u64>,
        rows: u32,
        active_rows: u32,
    },
    /// Nothing follows for this job after this or after `Failed`.
    Done(Box<Profile>),
    /// Why there is no result, for people.
    Failed(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn db(power: f64) -> f64 {
        10.0 * power.log10()
    }

    #[test]
    fn bands_are_third_octaves_with_whole_support() {
        let [low, high] = band_edges(17);
        assert!(
            (low - 1269.92).abs() < 0.01 && high == 1600.0,
            "{low} {high}"
        );
        assert_eq!(band_edges(0)[0], 25.0);
        for rate in [8_000, 44_100, 48_000, 96_000, 192_000] {
            for band in 0..PROFILE_BANDS {
                let [low, high] = band_edges(band);
                let hz = |bin: usize| bin as f64 * f64::from(rate) / PROFILE_FFT_SIZE as f64;
                let all = 0..=PROFILE_FFT_SIZE / 2;
                let inside = all.filter(|bin| low <= hz(*bin) && hz(*bin) < high);
                let inside: Vec<_> = inside.collect();
                let is_whole = high <= f64::from(rate) / 2.0;
                let expected = if is_whole { inside } else { Vec::new() };
                assert_eq!(
                    band_bins(rate, band).collect::<Vec<_>>(),
                    expected,
                    "{rate} {band}"
                );
            }
        }
        // Between two bins, not silent.
        assert!(band_bins(192_000, 0).is_empty() && band_bins(192_000, 1).is_empty());
        assert_eq!(band_bins(48_000, 0).len(), 1);
        assert!(band_bins(8_000, 21).is_empty() && !band_bins(8_000, 20).is_empty());
    }

    #[test]
    fn only_rows_with_signal_count() {
        let row = |power: f32| {
            let mut row = [0.0; PROFILE_BANDS];
            row[17] = power;
            row
        };
        let mut sum = BandSum::default();
        for index in 0..40 {
            sum.add(&row(if index % 2 == 0 { 0.125 } else { 0.031_25 }));
            // Exactly at the limit is still silence.
            sum.add(&row(1e-6));
            sum.add(&row(0.0));
        }
        assert_eq!((sum.rows, sum.active_rows), (120, 40));
        let [mean, max] = sum.levels().unwrap();
        assert!((db(mean[17]) + 11.0721).abs() < 0.0001, "{}", db(mean[17]));
        assert!((db(max[17]) + 9.0309).abs() < 0.0001, "{}", db(max[17]));
        // The input at -9.03 dB against that mean, which is moved up by 2 dB.
        assert!((db(0.125) - db(mean[17]) - 2.0 - 0.0412).abs() < 0.0001);

        let mut sum = BandSum::default();
        (0..19).for_each(|_| sum.add(&row(0.1)));
        assert_eq!(sum.levels(), None);
        sum.add(&row(0.1));
        assert!(sum.levels().is_some());
    }
}
