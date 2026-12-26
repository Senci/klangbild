//! Triggered oscilloscope records.

use std::collections::VecDeque;

use klangbild_core::{AnalysisConfig, Edge, ScopeFrame, Stamp, TriggerMode};

const HYSTERESIS: f32 = 0.01;

pub(crate) struct Scope {
    rate: u32,
    /// Trigger on the right channel.
    right: bool,
    /// +1 for a rising edge, −1 for a falling one; samples and level are
    /// multiplied by it so that only the rising case needs code.
    sign: f32,
    level: f32,
    mode: TriggerMode,
    length: usize,
    pre: usize,
    holdoff: f64,
    ring: VecDeque<[f32; 2]>,
    capacity: usize,
    /// Frame index of `ring[0]`.
    first: u64,
    previous: Option<f32>,
    armed: bool,
    /// Last trigger position, or where the current segment started.
    last_trigger: Option<f64>,
    quiet_since: u64,
    pending: VecDeque<f64>,
    /// Newest complete record not yet published: start frame and trigger.
    complete: Option<(u64, f64)>,
}

impl Scope {
    /// `tick` is the publication interval in frames.
    pub fn new(rate: u32, config: &AnalysisConfig, tick: usize) -> Self {
        let length = ((config.scope_ms as f64 * rate as f64 / 1000.0).round() as usize).max(2);
        let sign = match config.trigger_edge {
            Edge::Rising => 1.0,
            Edge::Falling => -1.0,
        };
        let capacity = length + tick + 2;
        Self {
            rate,
            right: config.trigger_channel == 1,
            sign,
            level: config.trigger_level * sign,
            mode: config.trigger_mode,
            length,
            pre: length / 4,
            holdoff: rate as f64 * 0.01,
            ring: VecDeque::with_capacity(capacity),
            capacity,
            first: 0,
            previous: None,
            armed: false,
            last_trigger: None,
            quiet_since: 0,
            pending: VecDeque::new(),
            complete: None,
        }
    }

    pub fn gap(&mut self) {
        self.ring.clear();
        self.previous = None;
        self.armed = false;
        self.last_trigger = None;
        self.pending.clear();
        self.complete = None;
    }

    fn end(&self) -> u64 {
        self.first + self.ring.len() as u64
    }

    #[cfg(test)]
    pub fn last_trigger(&self) -> Option<f64> {
        self.last_trigger
    }

    pub fn push(&mut self, index: u64, frame: [f32; 2]) {
        if self.ring.is_empty() {
            self.first = index;
            self.quiet_since = index;
        }
        if self.ring.len() == self.capacity {
            self.ring.pop_front();
            self.first += 1;
        }
        self.ring.push_back(frame);

        let x = frame[self.right as usize] * self.sign;
        let held = self
            .last_trigger
            .is_some_and(|t| index as f64 - t < self.holdoff);
        if !held {
            if let Some(previous) = self.previous
                && self.armed
                && previous < self.level
                && x >= self.level
            {
                let tau = (index - 1) as f64 + ((self.level - previous) / (x - previous)) as f64;
                self.last_trigger = Some(tau);
                self.armed = false;
                // A record must be fully covered by this segment.
                if tau.floor() >= (self.first + self.pre as u64) as f64 {
                    self.pending.push_back(tau);
                }
            } else if x <= self.level - HYSTERESIS {
                self.armed = true;
            }
        }
        self.previous = Some(x);

        while let Some(&tau) = self.pending.front() {
            let start = tau.floor() as u64 - self.pre as u64;
            if self.end() < start + self.length as u64 {
                break;
            }
            self.pending.pop_front();
            self.complete = Some((start, tau));
        }
    }

    fn record(&self, epoch: u64, start: u64, trigger: Option<f64>) -> Option<ScopeFrame> {
        let offset = usize::try_from(start.checked_sub(self.first)?).ok()?;
        Some(ScopeFrame {
            start: Stamp {
                epoch,
                frame: start,
            },
            sample_rate: self.rate,
            trigger: trigger.map(|t| t - start as f64),
            samples: self
                .ring
                .range(offset..offset + self.length)
                .copied()
                .collect(),
        })
    }

    /// Called once per publication interval.
    pub fn publish(&mut self, epoch: u64) -> Option<ScopeFrame> {
        if let Some((start, tau)) = self.complete.take() {
            return self.record(epoch, start, Some(tau));
        }
        let now = self.end();
        let since = self.last_trigger.unwrap_or(self.quiet_since as f64);
        let timed_out = now as f64 - since >= self.rate as f64 * 0.1;
        if self.mode == TriggerMode::Auto && timed_out && self.ring.len() >= self.length {
            return self.record(epoch, now - self.length as u64, None);
        }
        None
    }
}
