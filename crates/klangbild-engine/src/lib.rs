//! Klangbild's analysis engine: PipeWire capture, file audits and measurements.
//!
//! Definitions, units and tolerances follow `docs/research/signal.md`.
//!
//! Threads: the *control* thread owns the PipeWire main loop and orders all
//! commands; PipeWire's data thread only copies frames into a ring; the
//! *analysis* thread drains it (or audits a file) and fills a bounded event
//! queue for the UI. The profile of a file is measured on a thread of its own, so
//! that the live analysis goes on.

mod analysis;
pub mod attack;

pub use events::Events as EventQueue;
mod audit;
mod capture;
mod events;
mod mailbox;
mod profile;
mod worker;

#[cfg(test)]
mod alloc_check;
#[cfg(test)]
mod engine_tests;
#[cfg(test)]
mod test_env;

use std::{
    sync::Arc,
    thread::{self, JoinHandle},
};

use klangbild_core::{Command, Engine, Event, Waker};

use capture::Inbox;
use events::Events;
use mailbox::Mailbox;

struct LiveEngine {
    commands: Arc<Inbox>,
    events: Arc<Events>,
    threads: Vec<JoinHandle<()>>,
}

/// Starts the engine. `waker` is called from engine threads when the event queue
/// goes from drained to non-empty; drain with [`Engine::poll`] until `None`.
pub fn start(waker: Waker) -> impl Engine {
    let events = Arc::new(Events::new(waker));
    let (commands, signals) = Inbox::new();
    let jobs = Arc::new(Mailbox::default());
    let spawn = |name: &str, run: Box<dyn FnOnce() + Send>| {
        thread::Builder::new()
            .name(name.into())
            .spawn(run)
            .expect("the system can start a thread")
    };
    let threads = vec![
        spawn("klangbild-control", {
            let (commands, events, jobs) = (commands.clone(), events.clone(), jobs.clone());
            Box::new(move || capture::run(commands, signals, events, jobs))
        }),
        spawn("klangbild-analysis", {
            let events = events.clone();
            Box::new(move || worker::run(jobs, events))
        }),
    ];
    LiveEngine {
        commands,
        events,
        threads,
    }
}

impl Engine for LiveEngine {
    fn send(&mut self, command: Command) {
        self.commands.send(command);
    }

    fn poll(&mut self) -> Option<Event> {
        self.events.pop()
    }
}

impl Drop for LiveEngine {
    fn drop(&mut self) {
        // The control thread ends the session, which also cancels a running
        // audit, and then stops the analysis thread.
        self.commands.shutdown();
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}
