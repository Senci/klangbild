//! The assembled engine, started where no PipeWire daemon can be reached.

use std::{
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

use klangbild_core::{Command, Engine, Event, Status};

use crate::test_env::offline;

/// The waker runs on the engine's threads; holding it up holds up the control
/// thread while commands arrive.
#[test]
fn pending_commands_do_not_pile_up() {
    if !offline(module_path!(), "pending_commands_do_not_pile_up", &[]) {
        return;
    }
    let (entered, has_entered) = mpsc::channel();
    let (release, released) = mpsc::channel::<()>();
    let released = Mutex::new(Some(released));
    let mut engine = crate::start(Arc::new(move || {
        if let Some(released) = released.lock().unwrap().take() {
            entered.send(()).unwrap();
            let _ = released.recv();
        }
    }));
    // The first event is the report that there is no daemon.
    has_entered.recv_timeout(Duration::from_secs(5)).unwrap();
    for _ in 0..1000 {
        engine.send(Command::ResetMeters);
        engine.send(Command::Configure(Default::default()));
        engine.send(Command::FollowDefaultOutput);
        engine.send(Command::Stop);
    }
    release.send(()).unwrap();

    let mut statuses = Vec::new();
    let until = Instant::now() + Duration::from_millis(500);
    while Instant::now() < until {
        match engine.poll() {
            Some(Event::Status(status)) => statuses.push(status),
            Some(_) => {}
            None => std::thread::sleep(Duration::from_millis(2)),
        }
    }
    let idle = statuses.iter().filter(|s| **s == Status::Idle).count();
    assert_eq!(idle, 1, "the Stop survives, once: {statuses:?}");
    assert_eq!(statuses.len(), 2, "{statuses:?}");
}
