//! Small worker-side onset heuristic shared by live capture and the demo.

use klangbild_core::{AttackEvent, AttackKind, Stamp};

#[derive(Default)]
struct History {
    sum: f64,
    frames: u32,
    previous: Option<f64>,
    accepted: Option<u64>,
}

/// Measures energy in nonoverlapping blocks of native samples. Use one detector per source;
/// keep the channel count fixed and clear on gaps. No PCM is retained.
pub struct Detector {
    block: u32,
    holdoff: u64,
    history: History,
}

impl Detector {
    pub fn new(rate: u32) -> Self {
        // Nearest frame, with positive half ties rounded up.
        Self {
            block: ((u64::from(rate) + 100) / 200).max(1) as u32,
            holdoff: (u64::from(rate) + 5) / 10,
            history: History::default(),
        }
    }

    pub fn clear(&mut self) {
        self.history = History::default();
    }

    /// Adds one finite, contiguous frame of physical channels. Publishes only when the
    /// current block completes; the stamp is the block start, not its final sample.
    pub fn push(&mut self, at: Stamp, frame: &[f32]) -> Option<AttackEvent> {
        let history = &mut self.history;
        for &sample in frame {
            let x = f64::from(sample);
            history.sum += x * x;
        }
        history.frames += 1;
        if history.frames != self.block {
            return None;
        }
        history.frames = 0;
        let mean = std::mem::take(&mut history.sum) / (f64::from(self.block) * frame.len() as f64);
        let previous = history.previous.replace(mean)?;
        let start = at.frame - u64::from(self.block - 1);
        if qualifies(previous, mean)
            && history
                .accepted
                .is_none_or(|last| start - last >= self.holdoff)
        {
            history.accepted = Some(start);
            Some(AttackEvent::new(
                Stamp { frame: start, ..at },
                AttackKind::Estimate,
            ))
        } else {
            None
        }
    }
}

fn qualifies(previous: f64, energy: f64) -> bool {
    energy >= 1e-4 && energy >= 10.0 * previous.max(1e-12)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attack_threshold_is_inclusive_in_energy_space() {
        let threshold = 1e-4_f64;
        assert!(qualifies(0.0, threshold));
        assert!(!qualifies(0.0, threshold.next_down()));
    }
}
