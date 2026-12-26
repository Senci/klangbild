//! The assembled engine, started where no PipeWire daemon can be reached.

use std::{
    ffi::OsStr,
    path::Path,
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

use klangbild_core::{Command, Engine, Event, Status};

use crate::{
    audit::tests::{Wav, float_wav, programme},
    test_env::{empty_dir, offline, wait_for},
};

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

fn error_containing(engine: &mut impl Engine, what: &str) -> String {
    wait_for(engine, |event| match event {
        Event::Status(Status::Error(message)) if message.contains(what) => Some(message),
        _ => None,
    })
}

fn audits_and_stops(engine: &mut impl Engine, file: &Wav) {
    engine.send(Command::AuditFile(file.0.clone()));
    let report = wait_for(engine, |event| match event {
        Event::Audit(report) => Some(report),
        _ => None,
    });
    assert_eq!(report.frames, 48_000);
    engine.send(Command::Stop);
    wait_for(engine, |event| match event {
        Event::Status(Status::Idle) => Some(()),
        _ => None,
    });
}

/// Everything but capture works, and capture says why it does not.
fn without_capture() {
    let file = float_wav("unavailable", 2, &programme(1));
    let mut engine = crate::start(Arc::new(|| {}));
    error_containing(&mut engine, "capture is unavailable");
    audits_and_stops(&mut engine, &file);
    engine.send(Command::FollowDefaultOutput);
    error_containing(&mut engine, "capture is unavailable");
    audits_and_stops(&mut engine, &file);
    let started = Instant::now();
    drop(engine);
    assert!(started.elapsed() < Duration::from_secs(2));
}

/// Runs `body` in a child where `broken` points at an empty directory.
fn with_empty(test: &str, broken: &str, body: impl FnOnce(&Path)) {
    let other = match broken {
        "PIPEWIRE_CONFIG_DIR" => "PIPEWIRE_MODULE_DIR",
        _ => "PIPEWIRE_CONFIG_DIR",
    };
    let name = format!("{test}-dir");
    let dir = match std::env::var_os(broken) {
        Some(dir) if std::env::var_os("KLANGBILD_TEST_CHILD").is_some() => dir.into(),
        _ => empty_dir(&name),
    };
    let vars: [(&str, Option<&OsStr>); 2] = [(broken, Some(dir.as_os_str())), (other, None)];
    if offline(module_path!(), test, &vars) {
        body(&dir);
    } else {
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn audits_work_without_a_pipewire_config() {
    with_empty(
        "audits_work_without_a_pipewire_config",
        "PIPEWIRE_CONFIG_DIR",
        |_| without_capture(),
    );
}

#[test]
fn audits_work_without_pipewire_modules() {
    with_empty(
        "audits_work_without_pipewire_modules",
        "PIPEWIRE_MODULE_DIR",
        |_| without_capture(),
    );
}

#[test]
fn capture_setup_is_retried() {
    with_empty("capture_setup_is_retried", "PIPEWIRE_CONFIG_DIR", |dir| {
        let system = Path::new("/usr/share/pipewire/client.conf");
        if !system.exists() {
            eprintln!("skipped: no {}", system.display());
            return;
        }
        let mut engine = crate::start(Arc::new(|| {}));
        error_containing(&mut engine, "cannot initialize PipeWire");
        std::fs::copy(system, dir.join("client.conf")).unwrap();
        // Set up now; there is still no daemon to connect to.
        error_containing(&mut engine, "not reachable");
        std::fs::remove_file(dir.join("client.conf")).unwrap();
    });
}
