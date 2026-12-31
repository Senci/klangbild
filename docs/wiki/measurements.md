---
title: Measurements
type: concept
updated: 2026-12-31
sources:
  - docs/research/signal.md
  - crates/klangbild-core/src/lib.rs
---

# Measurements

Formulas, defaults and tolerances live in the [signal research](../research/signal.md). This page covers meaning and wording.

| View | Shows | Do not claim |
|---|---|---|
| Spectrogram | Tone level per frequency, in dBFS | Noise density |
| Mel view | Power per Mel band, more rows for low frequencies | Better frequency resolution, or tone dBFS |
| Oscilloscope | Waveform aligned to a trigger | |
| Goniometer | Side horizontally, mid vertically | |
| Correlation | -1 to +1 over the last 100 ms | That a negative value means bad audio |
| Width per band | Share of side energy, 0 to 1 | Perceived image size |
| True peak | Estimated level between samples | Certified measurement |
| LUFS | Momentary, short-term, integrated | EBU compliance |
| Clipping | Runs at full scale | That earlier clipping is always found |
| Quiet-block RMS | Level of the quietest blocks | Equipment noise floor |
| Bandwidth and edge | A sharp high-frequency cutoff | That a file was once lossy, or which codec |

## Wording

- Undefined is not zero. Silence has no correlation; use `Reading::Unavailable`.
- `Meters::unvalidated` says that the sample rate is not validated, also when a reading can only say `Partial`. Show both facts.
- `SpectrumRow::mel_supported` marks Mel bands that contain an FFT bin. A band without one has no data; never show it as silence or fill it by interpolation.
- Live and demo can estimate attacks on demand from the rise between complete 5 ms energy blocks. Call it an **estimated attack**, not a beat, an exact onset or a judgment of the sound. Meter reset does not interrupt this stream. Estimates can set the local grid’s phase or align a hit comparison.

## Spectra and channels

- Average channel power, not samples: averaging left and right first hides out-of-phase sound.
- Mid is `(L + R) / √2` and side `(L − R) / √2`. Equal channels are 3.01 dB higher in mid than in each channel. Stereo is the mean power of the channels, not the spectrum of their sum.
- The bass series uses 16384 samples and a hop of 2048, whatever the settings say, and publishes the bins up to 300 Hz. Tones 12 Hz apart are separated at 48 kHz. It costs about 0.1 % of one core on the builder's machine.
- Profile v1 for references: FFT 8192, hop 2048, 29 third octaves from 25 Hz, mean and maximum of linear power over the rows with signal, at least 20 of them. These are band powers: a sine of amplitude 0.5 reads -9.03 dB, not its tone level. Bands without a whole range or a bin have no value.

## Peaks and loudness

- True peak is valid at 48 kHz only and provisional at other rates. At 96 kHz it can read more than 1 dB low.
- For files, momentary and short-term loudness are read at the last sample. A damaged ending never adds an invented peak.
- Integrated loudness uses our own gate over `ebur128` blocks, so gaps do not join separate audio. It matched FFmpeg within 0.05 LU.
- LUFS is a candidate for validation at 48 kHz only. Below that it is provisional; above it is withheld for now.

## Resetting meters

- Clicking the live integrated loudness requests a meter reset. Loudness, peaks, clipping, DC, quiet-block RMS and the lost-sample count restart together; signal history and source do not. The request is asynchronous, so the previous reading can remain briefly; pending integrated loudness says "Warming up".
- Resetting meters does not interrupt the goniometer, correlation or stereo width in live capture or demo. Their analysis starts over at a real input gap or source change rather than joining old and new samples.

## Cost

- Measured by the builder on a Ryzen 5 5600X: 0.86, 0.95 and 1.24 % of one core for one, two and five channels. App memory with five channels is 66 MiB at FFT 2048 and 186 MiB at 8192, and up to 349 MiB with a held picture; the GPU needs up to 320 MiB more.

## Local time and comparison

- Seconds and native sample stamps remain authoritative. The local quarter-note grid is a display projection, not transport, beat detection, tempo tracking or latency compensation.
- Hit comparison asks for 30 ms before an estimated attack and 220 ms after it. A pass needs contiguous retained waveform coverage. The waveform is a block envelope (normally up to 32 native frames per extrema block), not raw samples or a sample-accurate peak location. Only one previous completed pass is shown.
- The two spectrogram strips show the existing mono or stereo-mean Main history, with independent actual row times and the same log frequency/colour scales. A row’s FFT window can extend beyond a pass. No history is re-triggered or interpolated in time to fill missing support.
- Beat comparison takes adjacent complete grid spans with no pre-roll. A missing waveform publication breaks the pair but keeps grid phase; comparison starts a new pair with the next complete span. Actual input loss or a format change invalidates phase. Range expiry, missing waveform coverage and late spectrum rows are displayed separately from silence. Held pictures keep the ranges and source clocks they held.

Input: [capture](capture.md). Display: [rendering](rendering.md).
