//! Klangbild's analysis engine: PipeWire capture, file audits and measurements.
//!
//! Definitions, units and tolerances follow `docs/research/signal.md`.
//!
//! Threads: the *control* thread owns the PipeWire main loop and orders all
//! commands; PipeWire's data thread only copies frames into a ring; the
//! *analysis* thread drains it (or audits a file) and fills a bounded event
//! queue for the UI.

mod analysis;
mod audit;
mod capture;
mod events;
mod worker;

#[cfg(test)]
mod alloc_check;

use std::{
    sync::{Arc, mpsc},
    thread::{self, JoinHandle},
};

use klangbild_core::{Command, Engine, Event, Waker};
use pipewire::channel::Sender;

use capture::Msg;
use events::Events;

struct LiveEngine {
    commands: Sender<Msg>,
    events: Arc<Events>,
    threads: Vec<JoinHandle<()>>,
}

/// Starts the engine. `waker` is called from engine threads when the event queue
/// goes from drained to non-empty; drain with [`Engine::poll`] until `None`.
pub fn start(waker: Waker) -> impl Engine {
    let events = Arc::new(Events::new(waker));
    let (commands, inbox) = pipewire::channel::channel();
    let (jobs, job_queue) = mpsc::channel();
    let spawn = |name: &str, run: Box<dyn FnOnce() + Send>| {
        thread::Builder::new()
            .name(name.into())
            .spawn(run)
            .expect("the system can start a thread")
    };
    let threads = vec![
        spawn("klangbild-control", {
            let events = events.clone();
            Box::new(move || capture::run(inbox, events, jobs))
        }),
        spawn("klangbild-analysis", {
            let events = events.clone();
            Box::new(move || worker::run(job_queue, events))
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
        // Fails only if the control thread is gone, which it has reported.
        let _ = self.commands.send(Msg::Command(command));
    }

    fn poll(&mut self) -> Option<Event> {
        self.events.pop()
    }
}

impl Drop for LiveEngine {
    fn drop(&mut self) {
        // The control thread ends the session, which also cancels a running
        // audit, and then stops the analysis thread.
        let _ = self.commands.send(Msg::Shutdown);
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}
