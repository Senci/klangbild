//! The assembled engine, started where no PipeWire daemon can be reached.

use std::{
    ffi::OsStr,
    path::Path,
    sync::{Arc, Mutex, mpsc},
    time::{Duration, Instant},
};

use klangbild_core::{
    AuditId, Command, Engine, Event, ProfileId, ProfileSource, ProfileState, Projection, Status,
};

use crate::{
    audit::tests::{Wav, float_wav, programme, wav},
    test_env::{drops_promptly, empty_dir, offline, wait_for, witnessed},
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

fn audit_of(id: u64, file: &Wav) -> Command {
    Command::AuditFile {
        id: AuditId(id),
        path: file.0.clone(),
    }
}

fn audits_and_stops(engine: &mut impl Engine, file: &Wav) {
    engine.send(audit_of(1, file));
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
    let (mut engine, witness) = witnessed();
    error_containing(&mut engine, "capture is unavailable");
    audits_and_stops(&mut engine, &file);
    engine.send(Command::FollowDefaultOutput);
    error_containing(&mut engine, "capture is unavailable");
    audits_and_stops(&mut engine, &file);
    drops_promptly(engine, &witness);
}

/// Drops the engine once an audit of `file` is well under way.
fn drops_promptly_while_auditing(file: &Wav) {
    let (mut engine, witness) = witnessed();
    engine.send(audit_of(1, file));
    wait_for(&mut engine, |event| match event {
        Event::Status(Status::Auditing { .. }) => Some(()),
        _ => None,
    });
    std::thread::sleep(Duration::from_millis(300));
    while let Some(event) = engine.poll() {
        assert!(!matches!(event, Event::Audit(_)), "the audit is too short");
    }
    drops_promptly(engine, &witness);
}

/// `head` followed by zeros up to `len` bytes, which take no space on disk.
fn sparse(name: &str, head: &[u8], len: u64) -> Wav {
    let path = std::env::temp_dir().join(format!("klangbild-{}-{name}", std::process::id()));
    let file = Wav(path);
    std::fs::write(&file.0, head).unwrap();
    let handle = std::fs::File::options().write(true).open(&file.0).unwrap();
    handle.set_len(len).unwrap();
    file
}

#[test]
fn drop_ends_a_running_audit() {
    if !offline(module_path!(), "drop_ends_a_running_audit", &[]) {
        return;
    }
    // A float WAV header declaring 2 GB of stereo at 48 kHz.
    let data = 2u32 << 30;
    let mut head = b"RIFF".to_vec();
    head.extend((36 + data).to_le_bytes());
    head.extend(b"WAVEfmt ");
    for field in [16u32, 0x0002_0003, 48_000, 384_000, 0x0020_0008] {
        head.extend(field.to_le_bytes());
    }
    head.extend(b"data");
    head.extend(data.to_le_bytes());
    let file = sparse("long.wav", &head, head.len() as u64 + u64::from(data));
    drops_promptly_while_auditing(&file);
}

#[test]
fn drop_ends_an_audit_that_is_searching_a_damaged_file() {
    let test = "drop_ends_an_audit_that_is_searching_a_damaged_file";
    if !offline(module_path!(), test, &[]) {
        return;
    }
    // A few silent MPEG-1 layer III frames, then nothing the reader can find
    // the next one in: a single read of a packet walks the whole rest.
    let mut frame = [0; 417];
    frame[..4].copy_from_slice(&[0xff, 0xfb, 0x90, 0x00]);
    let file = sparse("junk.mp3", &frame.repeat(8), 16 << 30);
    drops_promptly_while_auditing(&file);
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
fn drop_is_prompt_while_waiting_for_a_daemon() {
    if !offline(
        module_path!(),
        "drop_is_prompt_while_waiting_for_a_daemon",
        &[],
    ) {
        return;
    }
    let (mut engine, witness) = witnessed();
    // A machine without PipeWire's configuration waits for that instead.
    error_containing(&mut engine, "capture is unavailable");
    drops_promptly(engine, &witness);
}

/// The first outcome of a retry must be its own, not the one still queued from
/// the request before it.
#[test]
fn a_retry_of_the_same_path_gets_its_own_outcome() {
    let test = "a_retry_of_the_same_path_gets_its_own_outcome";
    if !offline(module_path!(), test, &[]) {
        return;
    }
    let file = float_wav("retry", 2, &programme(1));
    let bytes = std::fs::read(&file.0).unwrap();
    std::fs::remove_file(&file.0).unwrap();
    let mut engine = crate::start(Arc::new(|| {}));
    // Ids are the caller's: any value, in any order.
    let (first, second) = (AuditId(u64::MAX), AuditId(7));
    let request = |id| Command::AuditFile {
        id,
        path: file.0.clone(),
    };
    engine.send(request(first));
    std::thread::sleep(Duration::from_millis(500));
    std::fs::write(&file.0, bytes).unwrap();
    engine.send(request(second));
    std::thread::sleep(Duration::from_millis(500));
    // Both outcomes are waiting, and each says whose it is.
    let mut failed = false;
    wait_for(&mut engine, |event| match event {
        Event::Status(Status::AuditFailed { id, path, .. }) => {
            assert_eq!((id, path), (first, file.0.clone()));
            failed = true;
            None
        }
        Event::Status(Status::Auditing { id, .. }) => {
            assert!(id == first || id == second, "{id:?}");
            None
        }
        Event::Audit(report) => {
            assert_eq!((report.id, &report.path), (second, &file.0));
            Some(())
        }
        _ => None,
    });
    assert!(failed, "the first request had its own outcome");
}

#[test]
fn a_decoder_crash_fails_only_its_own_audit() {
    let test = "a_decoder_crash_fails_only_its_own_audit";
    if !offline(module_path!(), test, &[]) {
        return;
    }
    // 40 000 channels of 16-bit samples overflow the header parser of the
    // pinned symphonia, which panics where arithmetic is checked.
    let bad = wav("crash", 1, 16, 40_000, &[0; 4]);
    let good = float_wav("after-crash", 2, &programme(1));
    let (mut engine, witness) = witnessed();
    engine.send(audit_of(1, &bad));
    let reason = wait_for(&mut engine, |event| match event {
        Event::Status(Status::AuditFailed { id, reason, .. }) => {
            assert_eq!(id, AuditId(1));
            Some(reason)
        }
        _ => None,
    });
    assert!(reason.contains("decoder crashed"), "{reason}");
    engine.send(audit_of(2, &good));
    let answered = wait_for(&mut engine, |event| match event {
        Event::Audit(report) => Some(report.id),
        _ => None,
    });
    assert_eq!(answered, AuditId(2));
    drops_promptly(engine, &witness);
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

fn profile_of(id: u64, path: &Path) -> Command {
    Command::CaptureProfile {
        id: ProfileId(id),
        from: ProfileSource::File(path.to_owned()),
        projection: Projection::Stereo,
    }
}

/// The next end of any job.
fn profile_end(engine: &mut impl Engine) -> (u64, ProfileState) {
    wait_for(engine, |event| match event {
        Event::Profile { id, state } if !matches!(state, ProfileState::Running { .. }) => {
            Some((id.0, state))
        }
        _ => None,
    })
}

#[test]
fn files_have_profiles_without_a_daemon() {
    if !offline(module_path!(), "files_have_profiles_without_a_daemon", &[]) {
        return;
    }
    let file = float_wav("profile", 2, &programme(5));
    let (mut engine, witness) = witnessed();
    error_containing(&mut engine, "capture is unavailable");
    engine.send(profile_of(1, &file.0));
    let (id, state) = profile_end(&mut engine);
    assert!(
        id == 1 && matches!(state, ProfileState::Done(_)),
        "{state:?}"
    );
    // A broken file only fails its own job.
    engine.send(profile_of(2, Path::new("/nonexistent")));
    assert!(matches!(
        profile_end(&mut engine),
        (2, ProfileState::Failed(_))
    ));
    engine.send(profile_of(3, &file.0));
    assert!(matches!(
        profile_end(&mut engine),
        (3, ProfileState::Done(_))
    ));
    // An audit and a profile do not end each other, in either order.
    engine.send(audit_of(1, &file));
    engine.send(profile_of(4, &file.0));
    let (mut audited, mut measured) = (false, false);
    wait_for(&mut engine, |event| {
        match event {
            Event::Audit(_) => audited = true,
            Event::Profile {
                id: ProfileId(4),
                state: ProfileState::Done(_),
            } => measured = true,
            _ => {}
        }
        (audited && measured).then_some(())
    });
    // Nothing plays here.
    engine.send(Command::CaptureProfile {
        id: ProfileId(5),
        from: ProfileSource::Live,
        projection: Projection::Stereo,
    });
    assert!(matches!(
        profile_end(&mut engine),
        (5, ProfileState::Failed(_))
    ));
    drops_promptly(engine, &witness);
}

#[test]
fn drop_ends_a_running_profile() {
    if !offline(module_path!(), "drop_ends_a_running_profile", &[]) {
        return;
    }
    // As for audits: two gigabytes, and a file that is searched in a single read.
    let data = 2u32 << 30;
    let mut head = b"RIFF".to_vec();
    head.extend((36 + data).to_le_bytes());
    head.extend(b"WAVEfmt ");
    for field in [16u32, 0x0002_0003, 48_000, 384_000, 0x0020_0008] {
        head.extend(field.to_le_bytes());
    }
    head.extend(b"data");
    head.extend(data.to_le_bytes());
    let long = sparse(
        "long-profile.wav",
        &head,
        head.len() as u64 + u64::from(data),
    );
    let mut frame = [0; 417];
    frame[..4].copy_from_slice(&[0xff, 0xfb, 0x90, 0x00]);
    let junk = sparse("junk-profile.mp3", &frame.repeat(8), 16 << 30);
    for file in [&long, &junk] {
        let (mut engine, witness) = witnessed();
        engine.send(profile_of(1, &file.0));
        std::thread::sleep(Duration::from_millis(400));
        while let Some(event) = engine.poll() {
            let is_end = |state: &ProfileState| !matches!(state, ProfileState::Running { .. });
            let is_over = matches!(&event, Event::Profile { state, .. } if is_end(state));
            assert!(!is_over, "the job is too short: {event:?}");
        }
        // Replaced by another one first, which must not have to wait for it.
        let small = float_wav("after-long", 2, &programme(2));
        engine.send(profile_of(2, &small.0));
        assert_eq!(profile_end(&mut engine).0, 2);
        engine.send(profile_of(3, &file.0));
        std::thread::sleep(Duration::from_millis(100));
        drops_promptly(engine, &witness);
    }
}
