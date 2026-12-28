//! Requests waiting for a thread. Each kind has one slot: a newer request
//! replaces an older one that was not taken yet, so a stalled receiver cannot
//! make the queue grow, and the newest intent (a Stop included) always wins.

use std::{
    mem,
    sync::{Condvar, Mutex, MutexGuard},
    time::Duration,
};

use klangbild_core::{AnalysisConfig, Demand, ProfileId, ProfileSource, Projection};

/// Requests about profile jobs. A job that is ended before anybody has begun it still
/// has to say so, so its start and its end wait together.
#[derive(Default)]
pub(crate) struct Profiles {
    pub start: Option<(ProfileId, ProfileSource, Projection)>,
    /// Comes after the start.
    pub end: Option<(ProfileId, bool)>,
}

impl Profiles {
    /// The newest job replaces all others, and whatever was still to be done with them.
    pub fn start(&mut self, id: ProfileId, from: ProfileSource, projection: Projection) {
        self.start = Some((id, from, projection));
        self.end = None;
    }

    pub fn end(&mut self, id: ProfileId, keep: bool) {
        if self.start.as_ref().is_none_or(|start| start.0 == id) {
            self.end = Some((id, keep));
        }
    }

    fn is_empty(&self) -> bool {
        self.start.is_none() && self.end.is_none()
    }
}

pub(crate) struct Pending<T> {
    /// The newest request that changes what is being measured.
    pub source: Option<T>,
    pub configure: Option<AnalysisConfig>,
    pub observe: Option<Demand>,
    pub reset_meters: bool,
    pub profiles: Profiles,
    pub shutdown: bool,
}

impl<T> Default for Pending<T> {
    fn default() -> Self {
        Self {
            source: None,
            configure: None,
            observe: None,
            reset_meters: false,
            profiles: Profiles::default(),
            shutdown: false,
        }
    }
}

impl<T> Pending<T> {
    fn is_empty(&self) -> bool {
        self.source.is_none()
            && self.configure.is_none()
            && self.observe.is_none()
            && !self.reset_meters
            && self.profiles.is_empty()
            && !self.shutdown
    }
}

pub(crate) struct Mailbox<T> {
    pending: Mutex<Pending<T>>,
    posted: Condvar,
}

impl<T> Default for Mailbox<T> {
    fn default() -> Self {
        Self {
            pending: Mutex::default(),
            posted: Condvar::new(),
        }
    }
}

impl<T> Mailbox<T> {
    fn lock(&self) -> MutexGuard<'_, Pending<T>> {
        self.pending.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn post(&self, change: impl FnOnce(&mut Pending<T>)) {
        change(&mut self.lock());
        self.posted.notify_one();
    }

    pub fn take(&self) -> Pending<T> {
        mem::take(&mut *self.lock())
    }

    /// Takes what is pending, waiting for something to arrive for at most
    /// `timeout`, or for as long as it takes without one.
    pub fn wait(&self, timeout: Option<Duration>) -> Pending<T> {
        let pending = self.lock();
        let empty = |p: &mut Pending<T>| p.is_empty();
        let mut pending = match timeout {
            Some(timeout) => {
                self.posted
                    .wait_timeout_while(pending, timeout, empty)
                    .unwrap_or_else(|e| e.into_inner())
                    .0
            }
            None => self
                .posted
                .wait_while(pending, empty)
                .unwrap_or_else(|e| e.into_inner()),
        };
        mem::take(&mut *pending)
    }
}
