//! Test-only helpers for tests that start the engine. Those run in a child
//! process that cannot reach any PipeWire daemon, so they neither need one nor
//! touch the session's audio.

use std::{
    ffi::OsStr,
    path::PathBuf,
    process::Command as Process,
    sync::{Arc, Weak},
    time::{Duration, Instant},
};

use klangbild_core::{Engine, Event};

const CHILD: &str = "KLANGBILD_TEST_CHILD";

/// An empty scratch directory.
pub(crate) fn empty_dir(name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("klangbild-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&path);
    std::fs::create_dir(&path).unwrap();
    path
}

/// [`rerun`] with every way to a PipeWire daemon cut off.
pub(crate) fn offline(module: &str, test: &str, vars: &[(&str, Option<&OsStr>)]) -> bool {
    let nowhere = Some(OsStr::new("/nonexistent"));
    let mut all = vec![
        (
            "PIPEWIRE_REMOTE",
            Some(OsStr::new("klangbild-test-offline")),
        ),
        ("PIPEWIRE_RUNTIME_DIR", nowhere),
        ("XDG_RUNTIME_DIR", nowhere),
    ];
    all.extend_from_slice(vars);
    rerun(module, test, &all)
}

/// True in the child, which then runs the test body. The parent runs the named
/// test again with `vars` set or removed, and fails if the child does.
///
/// `module` is the caller's `module_path!()`.
pub(crate) fn rerun(module: &str, test: &str, vars: &[(&str, Option<&OsStr>)]) -> bool {
    let module = module.split_once("::").expect("crate::module").1;
    let name = format!("{module}::{test}");
    if std::env::var(CHILD).is_ok_and(|child| child == name) {
        return true;
    }
    let mut child = Process::new(std::env::current_exe().unwrap());
    child
        .args([&name, "--exact", "--nocapture", "--include-ignored"])
        .env(CHILD, &name);
    for &(key, value) in vars {
        match value {
            Some(value) => child.env(key, value),
            None => child.env_remove(key),
        };
    }
    let output = child.output().unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.status.success() && text.contains("1 passed"),
        "{name} failed:\n{text}"
    );
    false
}

/// An engine and a witness that it is gone: every engine thread holds the
/// waker, so the witness dies only once they all have ended.
pub(crate) fn witnessed() -> (impl Engine, Weak<()>) {
    let alive = Arc::new(());
    let witness = Arc::downgrade(&alive);
    let engine = crate::start(Arc::new(move || {
        let _ = &alive;
    }));
    (engine, witness)
}

/// Dropping the engine ends and joins its threads without a noticeable wait.
pub(crate) fn drops_promptly(engine: impl Engine, witness: &Weak<()>) {
    let started = Instant::now();
    drop(engine);
    let took = started.elapsed();
    assert!(took < Duration::from_secs(2), "drop took {took:?}");
    assert!(
        witness.upgrade().is_none(),
        "an engine thread is still alive"
    );
}

/// Polls until `done` returns something or ten seconds pass.
pub(crate) fn wait_for<T>(engine: &mut impl Engine, mut done: impl FnMut(Event) -> Option<T>) -> T {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        match engine.poll() {
            Some(event) => {
                if let Some(found) = done(event) {
                    return found;
                }
            }
            None => std::thread::sleep(Duration::from_millis(2)),
        }
    }
    panic!("the engine did not deliver in time");
}
