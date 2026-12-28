//! Worker-side analysis. Everything here is deterministic in the sample stream:
//! how the input is split into blocks never changes the results.

pub(crate) mod bands;
pub(crate) mod bandwidth;
pub(crate) mod bass;
pub(crate) mod levels;
pub(crate) mod loudness;
pub(crate) mod scope;
pub(crate) mod spectrum;
pub(crate) mod stereo;
pub(crate) mod wave;

use std::ops::RangeInclusive;

use klangbild_core::{
    AnalysisConfig, AttackEvent, AttackKind, Demand, Event, Meters, PROFILE_SECONDS, ProfileEnd,
    ProfileId, Projection, Reading, Stamp, StereoFrame,
};

use bands::{Bands, Capture};
use bass::Bass;
use levels::{Meter, Span};
use scope::Scope;
use spectrum::Spectrum;
use wave::Wave;

/// Sample rates the engine accepts, live and from files. Below this the analysis
/// bands run out; above it lies no real PCM, while a forged header could make
/// rate-sized buffers take gigabytes.
pub(crate) const SAMPLE_RATES: RangeInclusive<u32> = 8_000..=768_000;

/// Must be called before anything is sized by a rate from outside.
pub(crate) fn check_rate(rate: u32) -> Result<(), String> {
    if SAMPLE_RATES.contains(&rate) {
        return Ok(());
    }
    Err(format!(
        "unsupported sample rate {rate} Hz; {} to {} Hz are supported",
        SAMPLE_RATES.start(),
        SAMPLE_RATES.end()
    ))
}

/// True peak and loudness have been checked at this rate only. Above it the
/// interpolator can under-read by more than 1 dB, below it it misses its target
/// rate.
pub(crate) fn validated(rate: u32) -> bool {
    rate == 48_000
}

/// Amplitude to dB; silence is −∞.
pub(crate) fn db_amplitude(a: f64) -> f64 {
    20.0 * a.log10()
}

/// Downgrades a reading that was computed over a stretch with missing samples.
pub(crate) fn partial_if(partial: bool, reading: Reading<f32>) -> Reading<f32> {
    match reading {
        Reading::Valid(v) | Reading::Provisional(v) if partial => Reading::Partial(v),
        other => other,
    }
}

/// Makes a user configuration safe to run.
pub(crate) fn sanitize(mut config: AnalysisConfig) -> AnalysisConfig {
    config.fft_size = config.fft_size.clamp(256, 16384).next_power_of_two();
    config.hop = config.hop.clamp(1, config.fft_size);
    config.scope_ms = if config.scope_ms.is_finite() {
        config.scope_ms.clamp(1.0, 1000.0)
    } else {
        20.0
    };
    if !config.trigger_level.is_finite() {
        config.trigger_level = 0.0;
    }
    config
}

/// Fixed-capacity history of the newest samples.
pub(crate) struct Ring {
    buf: Vec<f32>,
    head: usize,
    len: usize,
}

impl Ring {
    pub fn new(capacity: usize) -> Self {
        Self {
            buf: vec![0.0; capacity.max(1)],
            head: 0,
            len: 0,
        }
    }

    pub fn push(&mut self, x: f32) {
        self.buf[self.head] = x;
        self.head = (self.head + 1) % self.buf.len();
        self.len = (self.len + 1).min(self.buf.len());
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn clear(&mut self) {
        self.head = 0;
        self.len = 0;
    }

    /// The newest `n` (or all available) samples, oldest first.
    pub fn last(&self, n: usize) -> impl Iterator<Item = f32> + '_ {
        let n = n.min(self.len);
        let cap = self.buf.len();
        let start = (self.head + cap - n) % cap;
        let first = n.min(cap - start);
        self.buf[start..start + first]
            .iter()
            .chain(&self.buf[..n - first])
            .copied()
    }
}

/// Whether samples were lost that a series has not told about yet. It outlives the
/// analysis of the series, which starts over with other settings and other wishes.
#[derive(Default)]
pub(crate) struct Loss {
    is_new: bool,
    /// Whether the series has published anything that samples can be missing after.
    has_begun: bool,
}

impl Loss {
    fn note(&mut self, is_running: bool) {
        self.is_new |= is_running || self.has_begun;
    }

    /// What the next publication says.
    pub fn take(&mut self) -> bool {
        self.has_begun = true;
        std::mem::take(&mut self.is_new)
    }
}

/// Live analysis of one mono or FL/FR stream.
pub(crate) struct Analyzer {
    attacks: Option<crate::attack::Detector>,
    attack_boundary: Option<AttackEvent>,
    rate: u32,
    channels: usize,
    epoch: u64,
    /// Index of the next frame.
    frame: u64,
    config: AnalysisConfig,
    meter: Meter,
    /// Contiguous stereo samples, independent of the meter reset boundary.
    stereo_history: Option<[Ring; 2]>,
    spectrum: Spectrum,
    spectrum_loss: Loss,
    /// The spectra to compute, without repetition and in a fixed order.
    wanted: Vec<Projection>,
    /// Only while somebody needs it, with the spectra to compute.
    bass: Option<(Bass, Vec<Projection>)>,
    bass_loss: Loss,
    /// The same for the band powers.
    bands: Option<(Bands, Vec<Projection>)>,
    bands_loss: Loss,
    /// The live profile job, and whether samples are missing after what it has.
    capture: Option<(ProfileId, Capture, bool)>,
    scope: Scope,
    /// Only while somebody needs it.
    wave: Option<Wave>,
    wave_loss: Loss,
    /// Display publications happen every `tick` frames, about 30 Hz.
    tick: usize,
    until_tick: usize,
    /// Samples were found missing and no publication has shown it yet.
    unpublished_loss: bool,
    pub dropped_frames: u64,
}

impl Analyzer {
    pub fn new(rate: u32, channels: usize, epoch: u64, config: AnalysisConfig) -> Self {
        assert!(channels == 1 || channels == 2);
        let config = sanitize(config);
        let tick = (rate as usize / 30).max(1);
        Self {
            rate,
            channels,
            epoch,
            frame: 0,
            attacks: None,
            attack_boundary: None,
            config,
            meter: Meter::new(rate, channels, Span::Live),
            stereo_history: (channels == 2)
                .then(|| std::array::from_fn(|_| Ring::new((rate as usize).div_ceil(10)))),
            spectrum: Spectrum::new(rate, channels, &config),
            spectrum_loss: Loss::default(),
            wanted: vec![Projection::Stereo],
            bass: None,
            bass_loss: Loss::default(),
            bands: None,
            bands_loss: Loss::default(),
            capture: None,
            scope: Scope::new(rate, &config, tick),
            wave: None,
            wave_loss: Loss::default(),
            tick,
            until_tick: tick,
            unpublished_loss: false,
            dropped_frames: 0,
        }
    }

    /// Index of the frame the next sample will get.
    pub fn frame(&self) -> u64 {
        self.frame
    }

    /// Continues at a new position after samples were lost. Nothing is analysed
    /// across the gap; cumulative readings become partial.
    pub fn gap(&mut self, lost: u64) {
        self.frame += lost;
        let at = self.end();
        if let Some(detector) = &mut self.attacks {
            detector.clear();
            self.attack_boundary = Some(AttackEvent::new(at, AttackKind::Gap));
        }
        self.meter.gap();
        if let Some(history) = &mut self.stereo_history {
            history.iter_mut().for_each(Ring::clear);
        }
        self.spectrum.gap();
        self.scope.gap();
        self.spectrum_loss.note(true);
        self.bass_loss.note(self.bass.is_some());
        self.bands_loss.note(self.bands.is_some());
        self.wave_loss.note(self.wave.is_some());
        if let Some((bass, _)) = &mut self.bass {
            bass.gap();
        }
        if let Some((bands, _)) = &mut self.bands {
            bands.gap();
        }
        if let Some((_, capture, is_broken)) = &mut self.capture {
            *is_broken = capture.frames() > 0;
        }
        if let Some(wave) = &mut self.wave {
            wave.gap();
        }
    }

    /// Audio is known to be missing, but where is only known once more arrives.
    /// Cumulative readings become partial at once; histories stay untouched
    /// until [`Self::gap`] places the loss.
    pub fn lost(&mut self, out: &mut dyn FnMut(Event)) {
        self.meter.mark_incomplete();
        out(Event::Meters(self.meters()));
    }

    /// The clock position of a counter-only loss is not known yet.
    pub fn pending_attack_loss(&self) -> Option<Event> {
        self.attacks.as_ref()?;
        Some(Event::Attack(AttackEvent::new(
            self.end(),
            AttackKind::LossPending,
        )))
    }

    pub fn resume_attacks(&mut self) {
        // The worker has placed an already published loss at the start of a real block.
        // Complete that notice even if attack estimation was turned off in the meantime.
        self.attack_boundary = Some(AttackEvent::new(self.end(), AttackKind::Resumed));
    }

    fn end(&self) -> Stamp {
        Stamp {
            epoch: self.epoch,
            frame: self.frame,
        }
    }

    fn meters(&mut self) -> Meters {
        Meters {
            end: self.end(),
            channels: self.meter.channels(),
            loudness: self.meter.loudness(),
            dropped_frames: self.dropped_frames,
            unvalidated: !validated(self.rate),
        }
    }

    pub fn configure(&mut self, config: AnalysisConfig) {
        let config = sanitize(config);
        if (config.fft_size, config.hop) != (self.config.fft_size, self.config.hop) {
            self.spectrum = Spectrum::new(self.rate, self.channels, &config);
        }
        // The spectra have nothing to do with the oscilloscope.
        let AnalysisConfig { fft_size, hop, .. } = self.config;
        if (AnalysisConfig {
            fft_size,
            hop,
            ..config
        }) != self.config
        {
            self.scope = Scope::new(self.rate, &config, self.tick);
        }
        self.config = config;
    }

    /// The spectra to compute for a request.
    fn asked(&self, projections: &[Projection]) -> Vec<Projection> {
        match self.channels {
            _ if projections.is_empty() => Vec::new(),
            2 => {
                let all = Projection::ALL.into_iter();
                all.filter(|it| projections.contains(it)).collect()
            }
            _ => vec![Projection::Stereo],
        }
    }

    /// Starts a profile of the next [`PROFILE_SECONDS`] instead of a running one.
    pub fn capture(&mut self, id: ProfileId, projection: Projection) {
        let total = u64::from(PROFILE_SECONDS) * u64::from(self.rate);
        let capture = Capture::new(self.rate, self.channels, projection, Some(total));
        self.capture = Some((id, capture, false));
    }

    /// Ends the profile job, if there is one, and returns what it has.
    pub fn end_capture(&mut self, end: ProfileEnd) -> Option<Event> {
        let (id, capture, _) = self.capture.take()?;
        let state = capture.finish(end);
        Some(Event::Profile { id, state })
    }

    pub fn captures(&self) -> Option<ProfileId> {
        self.capture.as_ref().map(|(id, ..)| *id)
    }

    /// Ends a profile job before samples that do not follow those it has.
    fn end_broken_capture(&mut self, out: &mut dyn FnMut(Event)) {
        if self.capture.as_ref().is_some_and(|it| it.2) {
            self.end_capture(ProfileEnd::Interrupted)
                .into_iter()
                .for_each(out);
        }
    }

    /// Changes which spectra the next rows have, and whether there are a bass, band powers
    /// and a waveform. Everything else goes on.
    pub fn observe(&mut self, demand: &Demand) {
        if demand.attacks {
            self.attacks
                .get_or_insert_with(|| crate::attack::Detector::new(self.rate));
        } else {
            self.attacks = None;
            self.attack_boundary = None;
        }
        let Demand {
            spectra,
            bass,
            bands,
            wave,
            attacks: _,
        } = demand;
        if !wave {
            let old = self.wave.take();
            // Some of its blocks can still be waiting for their publication.
            self.wave_loss.is_new |= old.is_some_and(|wave| wave.holds_loss());
        } else if self.wave.is_none() {
            self.wave = Some(Wave::new(self.rate));
        }
        self.wanted = self.asked(spectra);
        let asked = self.asked(bass);
        self.bass = (!asked.is_empty()).then(|| {
            // Other channels are taken from the same transforms.
            let running = self.bass.take().map(|(bass, _)| bass);
            let bass = running.unwrap_or_else(|| Bass::new(self.rate, self.channels));
            (bass, asked)
        });
        let asked = self.asked(bands);
        self.bands = (!asked.is_empty()).then(|| {
            let running = self.bands.take().map(|(bands, _)| bands);
            let bands = running.unwrap_or_else(|| Bands::new(self.rate, self.channels));
            (bands, asked)
        });
    }

    pub fn reset_meters(&mut self) {
        self.meter = Meter::new(self.rate, self.channels, Span::Live);
        self.dropped_frames = 0;
    }

    /// Takes interleaved frames.
    pub fn ingest(&mut self, mut samples: &[f32], out: &mut dyn FnMut(Event)) {
        let ch = self.channels;
        self.attack_boundary
            .take()
            .map(Event::Attack)
            .into_iter()
            .for_each(&mut *out);
        self.end_broken_capture(out);
        while samples.len() >= ch {
            let limit = (samples.len() / ch).min(self.until_tick);
            let n = samples[..limit * ch]
                .chunks_exact(ch)
                .position(|f| f.iter().any(|x| !x.is_finite()))
                .unwrap_or(limit);
            if n == 0 {
                // A non-finite frame is missing data, not signal.
                self.gap(1);
                self.attack_boundary
                    .take()
                    .map(Event::Attack)
                    .into_iter()
                    .for_each(&mut *out);
                self.end_broken_capture(out);
                self.unpublished_loss = true;
                samples = &samples[ch..];
                continue;
            }
            let (run, rest) = samples.split_at(n * ch);
            samples = rest;
            self.meter.push(run, None);
            for frame in run.chunks_exact(ch) {
                let lr = [frame[0], frame[ch - 1]];
                if let Some([left, right]) = &mut self.stereo_history {
                    left.push(lr[0]);
                    right.push(lr[1]);
                }
                let row = self
                    .spectrum
                    .push(frame, self.epoch, self.frame, &self.wanted);
                if let Some(mut row) = row {
                    row.gap_before = self.spectrum_loss.take();
                    out(Event::Spectrum(row));
                }
                if let Some((bass, wanted)) = &mut self.bass
                    && let Some(mut row) = bass.push(frame, self.epoch, self.frame, wanted)
                {
                    row.gap_before = self.bass_loss.take();
                    out(Event::Spectrum(row));
                }
                if let Some((bands, wanted)) = &mut self.bands
                    && let Some(mut row) = bands.push(frame, self.epoch, self.frame, wanted)
                {
                    row.gap_before = self.bands_loss.take();
                    out(Event::Bands(row));
                }
                if let Some((_, capture, _)) = &mut self.capture {
                    capture.push(frame);
                    if capture.is_full() {
                        let end = self.end_capture(ProfileEnd::Complete);
                        end.into_iter().for_each(&mut *out);
                    }
                }
                self.scope.push(self.frame, lr);
                let at = self.end();
                if let Some(detector) = &mut self.attacks
                    && let Some(event) = detector.push(at, frame)
                {
                    out(Event::Attack(event));
                }
                if let Some(wave) = &mut self.wave
                    && let Some(event) = wave.push(at, lr, ch == 1, &mut self.wave_loss)
                {
                    out(event);
                }
                self.frame += 1;
            }
            self.until_tick -= n;
            if self.until_tick == 0 {
                self.until_tick = self.tick;
                self.publish(out);
            }
        }
        // No tick may ever follow, so a loss cannot wait for one.
        if std::mem::take(&mut self.unpublished_loss) {
            out(Event::Meters(self.meters()));
        }
    }

    fn publish(&mut self, out: &mut dyn FnMut(Event)) {
        self.unpublished_loss = false;
        let end = self.end();
        if let Some((id, capture, _)) = &self.capture {
            let state = capture.progress();
            out(Event::Profile { id: *id, state });
        }
        if let Some(scope) = self.scope.publish(self.epoch) {
            out(Event::Scope(scope));
        }
        if let Some([left, right]) = &self.stereo_history {
            out(Event::Stereo(StereoFrame {
                end,
                points: stereo::goniometer(left, right, self.rate as usize / 20),
                correlation: stereo::correlation(
                    left,
                    right,
                    (self.rate as f64 * 0.1).round() as usize,
                ),
                width: self.spectrum.width(),
            }));
        }
        out(Event::Meters(self.meters()));
    }
}

#[cfg(test)]
mod acceptance;
#[cfg(test)]
mod attack_tests;
