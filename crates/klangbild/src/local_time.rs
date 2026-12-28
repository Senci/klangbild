//! Local projection and comparison ranges. No transport, DSP, or copied signal data.

use std::collections::VecDeque;

use klangbild_core::{AttackEvent, AttackKind, Demand, Projection};

use crate::time::{Era, Moment};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Preferences {
    pub enabled: bool,
    pub bpm: f64,
    pub beats: f64,
    pub accent: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            enabled: false,
            bpm: 120.0,
            beats: 4.0,
            accent: true,
        }
    }
}

impl Preferences {
    pub const SPANS: std::ops::RangeInclusive<f64> = 0.25..=16.0;

    pub fn valid(self) -> bool {
        BPM.contains(&self.bpm) && Self::SPANS.contains(&self.beats)
    }
}

pub const BPM: std::ops::RangeInclusive<f64> = 30.0..=240.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grid {
    pub anchor: Moment,
    pub rate: u32,
    pub bpm: f64,
}

impl Grid {
    pub fn period(self) -> f64 {
        60.0 * f64::from(self.rate) / self.bpm
    }

    pub fn tick(self, index: i64) -> Option<u64> {
        self.boundary(index, 1.0)
    }

    fn boundary(self, index: i64, beats: f64) -> Option<u64> {
        let delta = (index as f64 * beats * self.period()).round();
        if !(-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0).contains(&delta) {
            return None;
        }
        self.anchor.frame.checked_add_signed(delta as i64)
    }

    pub fn index_at(self, frame: u64) -> f64 {
        (i128::from(frame) - i128::from(self.anchor.frame)) as f64 / self.period()
    }
}

#[derive(Clone, Debug, Default)]
struct Taps {
    last: Option<std::time::Duration>,
    deltas: VecDeque<f64>,
}

impl Taps {
    fn tap(&mut self, now: f64) -> Option<f64> {
        let now = std::time::Duration::try_from_secs_f64(now).ok();
        let before = std::mem::replace(&mut self.last, now);
        let delta = now
            .zip(before)
            .and_then(|(now, before)| now.checked_sub(before));
        let delta = delta.map(|elapsed| elapsed.as_secs_f64());
        let Some(delta) = delta.filter(|it| (0.25..=2.0).contains(it)) else {
            self.deltas.clear();
            return None;
        };
        if self.deltas.len() == 5 {
            self.deltas.pop_front();
        }
        self.deltas.push_back(delta);
        let n = self.deltas.len();
        if n < 3 {
            return None;
        }
        let mut sorted = [0.0; 5];
        for (to, from) in sorted.iter_mut().zip(&self.deltas) {
            *to = *from;
        }
        sorted[..n].sort_unstable_by(f64::total_cmp);
        Some(120.0 / (sorted[(n - 1) / 2] + sorted[n / 2]))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Off,
    HitOnce,
    HitRepeat,
    Beats,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pass {
    pub start: Moment,
    pub end: u64,
    pub trigger: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Coverage {
    Ready,
    Pending,
    Missing,
}

#[derive(Clone, Debug, Default)]
struct Comparison {
    mode: Mode,
    hits: Option<(Moment, u32)>,
    candidates: VecDeque<Pass>,
    beats: Option<BeatRun>,
    previous: Option<Pass>,
    current: Option<Pass>,
    reason: Option<&'static str>,
    missed: bool,
}

#[derive(Clone, Copy, Debug)]
struct BeatRun {
    grid: Grid,
    beats: f64,
    index: i64,
}

impl BeatRun {
    fn new(grid: Grid, beats: f64, from: Moment) -> Option<Self> {
        if from.era != grid.anchor.era {
            return None;
        }
        // Nearest-sample rounding can put the preceding mathematical boundary at `from`.
        let mut index = (grid.index_at(from.frame) / beats).floor() as i64;
        if grid
            .boundary(index, beats)
            .is_none_or(|frame| frame < from.frame)
        {
            index = index.checked_add(1)?;
        }
        grid.boundary(index, beats)
            .filter(|frame| *frame >= from.frame)?;
        Some(Self { grid, beats, index })
    }

    fn next(self) -> Option<Pass> {
        let frame = self.grid.boundary(self.index, self.beats)?;
        let end = self.grid.boundary(self.index.checked_add(1)?, self.beats)?;
        Some(Pass {
            start: Moment {
                frame,
                ..self.grid.anchor
            },
            end,
            trigger: frame,
        })
    }
}

impl Comparison {
    fn arm(&mut self, mode: Mode, from: Moment, rate: u32) {
        *self = Self {
            mode,
            hits: Some((from, rate)),
            ..Self::default()
        };
    }

    fn stop(&mut self, reason: &'static str) {
        *self = Self {
            mode: self.mode,
            reason: Some(reason),
            ..Self::default()
        };
    }

    fn estimate(&mut self, at: Moment) {
        let Some((from, rate)) = self.hits else {
            return;
        };
        if at.era != from.era
            || at.frame < from.frame
            || self.current.is_some_and(|pass| at.frame < pass.end)
            || self
                .candidates
                .back()
                .is_some_and(|pass| at.frame <= pass.trigger)
        {
            return;
        }
        let pre = (0.03 * f64::from(rate)).round() as u64;
        let length = (0.25 * f64::from(rate)).round() as u64;
        let Some(frame) = at.frame.checked_sub(pre) else {
            self.reason = Some("Need pre-roll");
            return;
        };
        let Some(end) = frame.checked_add(length) else {
            return;
        };
        if self.candidates.len() >= 64 {
            self.stop("Too many unread estimates; re-arm");
            return;
        }
        self.candidates.push_back(Pass {
            start: Moment { frame, ..at },
            end,
            trigger: at.frame,
        });
    }

    fn advance(&mut self, covered: impl Fn(Pass) -> Coverage) {
        if self.previous.is_some_and(|p| covered(p) != Coverage::Ready) {
            self.previous = None;
            self.reason = Some("Previous pass no longer retained");
        }
        if self.current.is_some_and(|p| covered(p) != Coverage::Ready) {
            self.current = None;
            self.previous = None;
            self.reason = Some("Pass no longer retained");
        }
        // Bounded even if a large backlog or a series of publication holes arrives together.
        for _ in 0..64 {
            let next = match self.beats {
                Some(run) => run.next(),
                None => self.candidates.front().copied(),
            };
            let Some(pass) = next else { break };
            let coverage = covered(pass);
            if coverage == Coverage::Pending {
                break;
            }
            if let Some(run) = &mut self.beats {
                let Some(next) = run.index.checked_add(1) else {
                    self.beats = None;
                    break;
                };
                run.index = next;
            } else {
                self.candidates.pop_front();
            }
            if coverage == Coverage::Missing {
                self.reason = Some("Waveform support missing");
                if self.mode == Mode::Beats {
                    // A publication hole breaks the run of complete spans, not the clock.
                    self.previous = None;
                    self.current = None;
                }
                continue;
            }
            self.reason = None;
            self.previous = self.current.replace(pass).filter(|previous| {
                self.mode != Mode::Beats
                    || (previous.start.era == pass.start.era && previous.end == pass.start.frame)
            });
            if self.mode == Mode::HitOnce {
                self.hits = None;
                self.candidates.clear();
                break;
            }
            while self
                .candidates
                .front()
                .is_some_and(|other| other.trigger < pass.end)
            {
                self.candidates.pop_front();
            }
        }
    }
}

/// State of the shared clock, cloned into the existing Hold snapshot. Wave and spectra keep their
/// own retention. Nothing here changes their stamps, offsets, or demand outside this view.
#[derive(Clone, Debug, Default)]
pub struct LocalTime {
    pub preferences: Preferences,
    grid: Option<Grid>,
    next_anchor: Option<Moment>,
    floor: u64,
    loss_pending: bool,
    taps: Taps,
    comparison: Comparison,
}

impl LocalTime {
    pub fn configure(&mut self, preferences: Preferences) {
        let old = std::mem::replace(&mut self.preferences, preferences);
        if !preferences.enabled {
            self.grid = None;
            self.next_anchor = None;
            self.taps = Taps::default();
        } else if old.bpm != preferences.bpm {
            if let Some(grid) = &mut self.grid {
                grid.bpm = preferences.bpm;
            }
            self.taps = Taps::default();
        }
        if self.mode() == Mode::Beats
            && (old.bpm != preferences.bpm
                || old.beats != preferences.beats
                || !preferences.enabled)
        {
            self.comparison.stop("Grid changed; re-arm beat spans");
        }
    }

    pub fn demand(&self, demand: &mut Demand) {
        demand.attacks |= self.preferences.enabled || self.mode() != Mode::Off;
        if self.mode() != Mode::Off {
            demand.wave = true;
            if !demand.spectra.contains(&Projection::Stereo) {
                demand.spectra.push(Projection::Stereo);
            }
        }
    }

    pub fn source_changed(&mut self) {
        self.floor = 0;
        self.loss_pending = false;
        self.discontinuity("Source changed; re-arm");
    }

    fn discontinuity(&mut self, reason: &'static str) {
        self.grid = None;
        self.next_anchor = None;
        self.taps = Taps::default();
        self.comparison.stop(reason);
    }

    pub fn grid(&self, era: Option<Era>) -> Option<Grid> {
        self.grid.filter(|grid| Some(grid.anchor.era) == era)
    }

    pub fn floor(&self) -> u64 {
        self.floor
    }

    pub fn awaiting_anchor(&self) -> bool {
        self.next_anchor.is_some()
    }

    pub fn anchor(&mut self, at: Moment, rate: u32) -> bool {
        if !self.preferences.enabled || rate == 0 || self.loss_pending || at.frame < self.floor {
            return false;
        }
        self.grid = Some(Grid {
            anchor: at,
            rate,
            bpm: self.preferences.bpm,
        });
        self.next_anchor = None;
        if self.mode() == Mode::Beats {
            self.comparison.stop("Grid changed; re-arm beat spans");
        }
        true
    }

    pub fn tap(&mut self, now: f64, at: Moment, rate: u32) -> Option<f64> {
        if self.loss_pending || at.frame < self.floor {
            return None;
        }
        let bpm = self.taps.tap(now)?;
        self.preferences.bpm = bpm;
        self.anchor(at, rate).then_some(bpm)
    }

    pub fn next_attack(&mut self, after: Moment) -> bool {
        if self.loss_pending {
            return false;
        }
        self.next_anchor = Some(after);
        true
    }

    pub fn arm(&mut self, mode: Mode, from: Option<Moment>, rate: u32) {
        // A new hit arm can be the second one-shot. Keep the last complete pass of this source,
        // never the in-flight window. A beat arm intentionally starts a new pair.
        let hits = |mode| matches!(mode, Mode::HitOnce | Mode::HitRepeat);
        let saved = (hits(mode) && hits(self.mode()))
            .then_some(self.comparison.current)
            .flatten();
        self.comparison = Comparison {
            mode,
            ..Comparison::default()
        };
        if mode == Mode::Off {
            return;
        }
        let Some(mut from) = from else {
            self.comparison.stop("Need a running source; re-arm");
            return;
        };
        from.frame = from.frame.max(self.floor);
        if self.loss_pending {
            self.comparison
                .stop("Audio interrupted; re-arm after it resumes");
        } else if mode == Mode::Beats {
            self.comparison.beats = self
                .grid(Some(from.era))
                .and_then(|grid| BeatRun::new(grid, self.preferences.beats, from));
            if self.comparison.beats.is_none() {
                self.comparison.stop("Set beat one, then re-arm beat spans");
            }
        } else {
            self.comparison.arm(mode, from, rate);
            self.comparison.current = saved.filter(|pass| pass.start.era == from.era);
        }
    }

    pub fn mode(&self) -> Mode {
        self.comparison.mode
    }

    pub fn passes(&self) -> [Option<Pass>; 2] {
        [self.comparison.previous, self.comparison.current]
    }

    pub fn status(&self) -> &'static str {
        let c = &self.comparison;
        match (
            c.reason,
            c.current,
            c.previous,
            c.candidates.is_empty(),
            c.beats.is_some(),
            c.hits.is_some(),
            c.mode,
        ) {
            (_, _, _, _, _, _, Mode::Off) => "Comparison off",
            (Some(reason), _, _, _, _, _, _) => reason,
            (_, Some(_), Some(_), _, _, _, _) => "Two passes",
            (_, Some(_), _, _, _, false, Mode::HitOnce) => "One pass complete",
            (_, Some(_), _, _, _, _, _) => "One pass · waiting for the next",
            (_, _, _, false, _, _, _) => "Collecting waveform",
            (_, _, _, _, true, _, _) => "Waiting for a complete beat span",
            (_, _, _, _, _, true, _) => "Waiting for estimated attack",
            _ => "Re-arm to compare",
        }
    }

    pub fn missed(&self) -> bool {
        self.comparison.missed
    }

    pub fn attack(&mut self, event: AttackEvent, at: Moment, rate: u32) {
        if event.audio_loss_before {
            self.floor = at.frame;
            self.loss_pending = event.kind == AttackKind::LossPending;
            self.discontinuity("Audio-loss notice missed; re-arm");
        }
        match event.kind {
            AttackKind::LossPending => {
                self.loss_pending = true;
                self.discontinuity("Audio interrupted; re-arm after it resumes");
            }
            AttackKind::Gap => {
                self.loss_pending = false;
                self.floor = at.frame;
                self.discontinuity("Audio gap; re-arm");
            }
            AttackKind::Resumed => {
                self.loss_pending = false;
                self.floor = at.frame;
                // The early notice has already invalidated phase and passes.
                if self.comparison.reason == Some("Audio interrupted; re-arm after it resumes") {
                    self.comparison.reason = Some("Audio resumed; re-arm");
                }
            }
            AttackKind::Estimate
                if !self.loss_pending && !event.audio_loss_before && at.frame >= self.floor =>
            {
                if self
                    .next_anchor
                    .is_some_and(|from| from.era == at.era && from.frame <= at.frame)
                {
                    self.anchor(at, rate);
                }
                self.comparison.missed |= event.missed_before && self.comparison.hits.is_some();
                self.comparison.estimate(at);
            }
            AttackKind::Estimate => {}
        }
    }

    pub fn advance(&mut self, covered: impl Fn(Pass) -> Coverage) {
        let floor = self.floor;
        self.comparison.advance(|pass| {
            if pass.start.frame < floor {
                Coverage::Missing
            } else {
                covered(pass)
            }
        });
    }
}

#[cfg(test)]
mod tests;
