//! End-to-end capture against a private PipeWire graph with synthetic tones.
//! Ignored by default; `tests/isolated-graph.sh` builds the graph and runs it.
//! It refuses to run anywhere else, so no real audio is ever captured.

use std::{
    f64::consts::TAU,
    path::PathBuf,
    process::{Child, Command as Process, Stdio},
    sync::{Arc, atomic::Ordering},
    time::{Duration, Instant},
};

use klangbild_core::{
    Channels, Command, Demand, Engine, Event, Meters, Projection, Series, SourceId, SourceInfo,
    SourceKind, SpectrumRow, Status, WaveBlock,
};

use crate::{
    alloc_check::{SECTIONS, VIOLATIONS},
    test_env::{drops_promptly, empty_dir, rerun, wait_for, witnessed},
};

/// A child process that is killed when dropped.
struct Spawned(Child);

impl Drop for Spawned {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn spawn(program: &str, args: &[&str]) -> Spawned {
    Spawned(
        Process::new(program)
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap_or_else(|e| panic!("cannot run {program}: {e}")),
    )
}

fn run(program: &str, args: &[&str]) {
    let status = Process::new(program)
        .args(args)
        .stdout(Stdio::null())
        .status()
        .unwrap_or_else(|e| panic!("cannot run {program}: {e}"));
    assert!(status.success(), "{program} {args:?} failed");
}

fn create_node(name: &str, class: &str, positions: &str) {
    create_node_with(name, class, positions, "");
}

fn create_node_with(name: &str, class: &str, positions: &str, extra: &str) {
    let spec = format!(
        "{{ factory.name=support.null-audio-sink node.name={name} node.description={name} \
         media.class={class} audio.position=[ {positions} ] object.linger=true {extra} }}"
    );
    run("pw-cli", &["create-node", "adapter", &spec]);
}

fn set_default_sink(name: &str) {
    let value = format!("{{\"name\":\"{name}\"}}");
    run(
        "pw-metadata",
        &[
            "0",
            "default.configured.audio.sink",
            &value,
            "Spa:String:JSON",
        ],
    );
}

/// Plays a minute of a sine into `target` as application `app`.
fn play(
    dir: &str,
    app: &str,
    target: &str,
    frequency: f64,
    amplitude: f64,
    channels: usize,
) -> Spawned {
    let samples: Vec<u8> = (0..48_000 * 60)
        .flat_map(|i| {
            let v = (amplitude * (TAU * frequency * i as f64 / 48_000.0).sin()) as f32;
            std::iter::repeat_n(v, channels)
        })
        .flat_map(f32::to_le_bytes)
        .collect();
    let path = PathBuf::from(dir).join(format!("{app}.f32"));
    std::fs::write(&path, samples).unwrap();
    // Without this the session manager moves players along with the default.
    let props = format!("{{ node.name={app} application.name={app} node.dont-move=true }}");
    spawn(
        "pw-cat",
        &[
            "--playback",
            "--raw",
            "--rate=48000",
            &format!("--channels={channels}"),
            "--format=f32",
            &format!("--target={target}"),
            "-P",
            &props,
            path.to_str().unwrap(),
        ],
    )
}

struct Ui<E> {
    engine: E,
    sources: Vec<SourceInfo>,
    statuses: Vec<Status>,
    rows: Vec<SpectrumRow>,
    bass: Vec<SpectrumRow>,
    waves: Vec<WaveBlock>,
    meters: Option<Meters>,
    stereo_frames: usize,
}

impl<E: Engine> Ui<E> {
    fn new(engine: E) -> Self {
        Self {
            engine,
            sources: Vec::new(),
            statuses: Vec::new(),
            rows: Vec::new(),
            bass: Vec::new(),
            waves: Vec::new(),
            meters: None,
            stereo_frames: 0,
        }
    }

    fn pump(&mut self) {
        while let Some(event) = self.engine.poll() {
            match event {
                Event::Sources(s) => self.sources = s,
                Event::Status(s) => {
                    println!("status: {s:?}");
                    self.statuses.push(s);
                }
                Event::Spectrum(row) if row.series == Series::Bass => self.bass.push(row),
                Event::Spectrum(row) => self.rows.push(row),
                Event::Wave { blocks, .. } => self.waves.extend_from_slice(&blocks),
                Event::Meters(m) => self.meters = Some(m),
                Event::Stereo(_) => self.stereo_frames += 1,
                _ => {}
            }
        }
    }

    fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            self.pump();
            if done(self) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for {what}; sources {:?}, statuses {:?}",
                self.sources,
                self.statuses
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn settle(&mut self, time: Duration) {
        let end = Instant::now() + time;
        while Instant::now() < end {
            self.pump();
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn source(&self, kind: SourceKind, label: &str) -> Option<&SourceInfo> {
        self.sources
            .iter()
            .find(|s| s.kind == kind && s.label.starts_with(label))
    }

    fn id(&self, kind: SourceKind, label: &str) -> SourceId {
        self.source(kind, label)
            .unwrap_or_else(|| panic!("no {kind:?} {label}: {:?}", self.sources))
            .id
            .clone()
    }

    /// Sends a command and waits for `Running` with `label` in it, then for
    /// half a second of audio. Returns the rows of that session.
    fn capture(&mut self, command: Command, label: &str) -> (Channels, Vec<SpectrumRow>) {
        self.statuses.clear();
        self.engine.send(command);
        self.await_running(label)
    }

    fn await_running(&mut self, label: &str) -> (Channels, Vec<SpectrumRow>) {
        let running = |ui: &Self| {
            ui.statuses.iter().rev().find_map(|s| match s {
                Status::Running {
                    label: l,
                    format,
                    source,
                    epoch,
                } if l.contains(label) => Some((*format, source.clone(), *epoch)),
                _ => None,
            })
        };
        self.until(label, |ui| running(ui).is_some());
        let (format, source, announced) = running(self).unwrap();
        assert_eq!(format.sample_rate, 48_000);
        // The resolved source is one of the listed ones, not display text.
        let listed = self.sources.iter().find(|s| s.id == source);
        let listed = listed.unwrap_or_else(|| panic!("{source:?} is not listed"));
        assert!(listed.label.contains(label), "{label}: {listed:?}");
        self.rows.clear();
        self.meters = None;
        self.stereo_frames = 0;
        self.settle(Duration::from_millis(700));
        assert!(self.rows.len() > 20, "no audio from {label}");
        let epoch = self.rows.last().unwrap().centre.epoch;
        assert_eq!(epoch, announced, "{label}");
        let rows = self
            .rows
            .iter()
            .filter(|r| r.centre.epoch == epoch)
            .cloned()
            .collect();
        (format.channels, rows)
    }
}

/// Selects the output called `name`, unplugs it, plugs `replacement` in under
/// the same name and reports whether the engine took it.
fn replug(ui: &mut Ui<impl Engine>, name: &str, replacement: &str) -> bool {
    ui.until("the source", |ui| {
        ui.source(SourceKind::Output, name).is_some()
    });
    let id = ui.id(SourceKind::Output, name);
    let running = |ui: &Ui<_>| {
        ui.statuses
            .iter()
            .any(|s| matches!(s, Status::Running { label, .. } if label == name))
    };
    ui.statuses.clear();
    ui.engine.send(Command::Select(id));
    ui.until("running", running);
    ui.statuses.clear();
    run("pw-cli", &["destroy", name]);
    ui.until("the loss", |ui| {
        ui.statuses
            .iter()
            .any(|s| matches!(s, Status::Lost { label } if label == name))
    });
    ui.statuses.clear();
    create_node_with(name, "Audio/Sink", "FL FR", replacement);
    ui.until("the new node", |ui| {
        ui.source(SourceKind::Output, name).is_some()
    });
    ui.settle(Duration::from_millis(1500));
    let taken = running(ui);
    println!("  {name} replaced by [{replacement}]: {:?}", ui.statuses);
    ui.statuses.clear();
    ui.engine.send(Command::Stop);
    ui.until("idle", |ui| ui.statuses.contains(&Status::Idle));
    run("pw-cli", &["destroy", name]);
    ui.until("removal", |ui| {
        ui.source(SourceKind::Output, name).is_none()
    });
    taken
}

#[test]
#[ignore = "needs the private graph of tests/isolated-graph.sh"]
fn a_format_reset_is_verified_anew() {
    let dir = private_graph();
    create_node("kb_reset", "Audio/Sink", "FL FR");
    let tone = play(&dir, "kb_tone", "kb_reset", 750.0, 0.1, 2);
    let (engine, witness) = witnessed();
    let mut ui = Ui::new(engine);
    ui.until("the source", |ui| {
        ui.source(SourceKind::Output, "kb_reset").is_some()
    });
    let id = ui.id(SourceKind::Output, "kb_reset");
    let (_, rows) = ui.capture(Command::Select(id), "kb_reset");
    let before = rows[0].centre.epoch;

    // Suspending clears the format; the same one is negotiated again over the
    // links that stayed. Whichever end is suspended, audio must come back.
    for node in ["klangbild.capture", "kb_reset"] {
        ui.statuses.clear();
        run("pw-cli", &["send-command", node, "Suspend", "{}"]);
        ui.settle(Duration::from_millis(1500));
        ui.rows.clear();
        ui.settle(Duration::from_millis(700));
        println!("  suspended {node}: {:?}", ui.statuses);
        assert!(ui.rows.len() > 20, "silently gated after suspending {node}");
        let now = ui.rows.last().unwrap().centre.epoch;
        assert!(node != "klangbild.capture" || now > before, "no new epoch");
    }

    // With a capture running.
    drops_promptly(ui.engine, &witness);
    drop(tone);
    run("pw-cli", &["destroy", "kb_reset"]);
}

#[test]
#[ignore = "needs the private graph of tests/isolated-graph.sh"]
fn a_pinned_device_returns_only_as_itself() {
    private_graph();
    let mut ui = Ui::new(crate::start(Arc::new(|| {})));
    let mut taken = |first: &str, second: &str| {
        create_node_with("kb_pin", "Audio/Sink", "FL FR", first);
        replug(&mut ui, "kb_pin", second)
    };
    assert!(taken("device.serial=KB-1", "device.serial=KB-1"));
    assert!(!taken("device.serial=KB-1", "device.serial=KB-2"));
    assert!(!taken(
        "device.serial=KB-1",
        "device.serial=KB-1 device.product.id=7"
    ));
    // Nothing tells a virtual device from another one of the same name.
    assert!(!taken("", ""));
}

/// Level of a bin in the last row.
fn level(rows: &[SpectrumRow], hz: f64) -> f32 {
    let bin = (hz * 2048.0 / 48_000.0).round() as usize;
    rows.last().unwrap().spectra[0].stft_db[bin]
}

fn expect_level(rows: &[SpectrumRow], hz: f64, amplitude: f32) {
    let (actual, expected) = (level(rows, hz), 20.0 * amplitude.log10());
    println!("  {hz} Hz: {actual:.3} dBFS (sent {expected:.3})");
    assert!((actual - expected).abs() < 0.2, "{actual} vs {expected}");
}

fn expect_absent(rows: &[SpectrumRow], hz: f64, reference: f32) {
    let actual = level(rows, hz);
    println!("  {hz} Hz: {actual:.3} dBFS (must be absent)");
    assert!(
        actual < 20.0 * reference.log10() - 40.0,
        "{hz} Hz leaked: {actual}"
    );
}

/// The private graph's directory; panics anywhere else.
fn private_graph() -> String {
    let dir = std::env::var("KLANGBILD_ISOLATED_GRAPH").expect("run tests/isolated-graph.sh");
    assert!(
        std::env::var("XDG_RUNTIME_DIR").is_ok_and(|r| r.starts_with(&dir))
            && std::env::var("PIPEWIRE_RUNTIME_DIR").is_ok_and(|r| r.starts_with(&dir)),
        "refusing to capture outside the private graph"
    );
    dir
}

#[test]
#[ignore = "needs the private graph of tests/isolated-graph.sh"]
fn capture_recovers_when_pipewire_becomes_usable() {
    private_graph();
    let system = std::path::Path::new("/usr/share/pipewire/client.conf");
    let config = match std::env::var_os("KLANGBILD_TEST_CONFIG") {
        Some(dir) => PathBuf::from(dir),
        None => empty_dir("live-recovery"),
    };
    let vars = [
        ("KLANGBILD_TEST_CONFIG", Some(config.as_os_str())),
        ("PIPEWIRE_CONFIG_DIR", Some(config.as_os_str())),
    ];
    if !rerun(
        module_path!(),
        "capture_recovers_when_pipewire_becomes_usable",
        &vars,
    ) {
        let _ = std::fs::remove_dir_all(&config);
        return;
    }
    let mut engine = crate::start(Arc::new(|| {}));
    wait_for(&mut engine, |e| match e {
        Event::Status(Status::Error(m)) if m.contains("capture is unavailable") => Some(()),
        _ => None,
    });
    // The command line tools inherit this configuration directory too.
    std::fs::copy(system, config.join("client.conf")).unwrap();
    wait_for(&mut engine, |e| match e {
        Event::Status(Status::Idle) => Some(()),
        _ => None,
    });
    create_node("kb_recovered", "Audio/Sink", "FL FR");
    wait_for(&mut engine, |e| match e {
        Event::Sources(s) => s.iter().any(|s| s.label == "kb_recovered").then_some(()),
        _ => None,
    });
    drop(engine);
    run("pw-cli", &["destroy", "kb_recovered"]);
}

#[test]
#[ignore = "needs the private graph of tests/isolated-graph.sh"]
fn live_capture_in_an_isolated_graph() {
    let dir = private_graph();

    create_node_with("kb_a", "Audio/Sink", "FL FR", "device.serial=KB-A");
    create_node("kb_b", "Audio/Sink", "FL FR");
    create_node("kb_six", "Audio/Sink", "FL FR FC LFE RL RR");
    create_node("kb_mic", "Audio/Source/Virtual", "MONO");
    set_default_sink("kb_a");
    let _one = play(&dir, "kb_one", "kb_a", 1500.0, 0.2, 2);
    let _two = play(&dir, "kb_two", "kb_a", 6000.0, 0.2, 2);
    let _other = play(&dir, "kb_other", "kb_b", 750.0, 0.1, 2);
    let _voice = play(&dir, "kb_voice", "0", 3000.0, 0.3, 1);
    // A virtual source is fed by linking into it.
    let linked = (0..50).any(|_| {
        std::thread::sleep(Duration::from_millis(100));
        Process::new("pw-link")
            .args(["kb_voice:output_MONO", "kb_mic:input_MONO"])
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    });
    assert!(linked, "cannot feed the virtual microphone");

    let (engine, witness) = witnessed();
    let mut ui = Ui::new(engine);
    ui.until("the source list", |ui| {
        ui.source(SourceKind::Output, "kb_a")
            .is_some_and(|s| s.is_default)
            && ui.source(SourceKind::Output, "kb_b").is_some()
            && ui.source(SourceKind::Input, "kb_mic").is_some()
            && ui.source(SourceKind::Application, "kb_one").is_some()
    });
    println!("sources:");
    for s in &ui.sources {
        println!(
            "  {} {:?} {} default={}",
            s.id.0, s.kind, s.label, s.is_default
        );
    }

    println!("default output");
    let (channels, rows) = ui.capture(Command::FollowDefaultOutput, "kb_a");
    assert_eq!(channels, Channels::Stereo);
    expect_level(&rows, 1500.0, 0.2);
    expect_level(&rows, 6000.0, 0.2);
    expect_absent(&rows, 750.0, 0.1);
    assert!(ui.stereo_frames > 5);
    let first_epoch = rows[0].centre.epoch;
    assert!(
        ui.sources.iter().all(|s| !s.label.contains("Klangbild")),
        "our own stream is hidden: {:?}",
        ui.sources
    );

    println!("two low notes, which only the bass series splits");
    create_node("kb_low", "Audio/Sink", "FL FR");
    let _low = play(&dir, "kb_low_a", "kb_low", 46.875, 0.25, 2);
    let _high = play(&dir, "kb_low_b", "kb_low", 58.593_75, 0.25, 2);
    ui.until("the source", |ui| {
        ui.source(SourceKind::Output, "kb_low").is_some()
    });
    ui.engine.send(Command::Observe(Demand {
        bass: Projection::ALL.to_vec(),
        ..Demand::default()
    }));
    let low = ui.id(SourceKind::Output, "kb_low");
    let (_, rows) = ui.capture(Command::Select(low), "kb_low");
    ui.settle(Duration::from_millis(1500));
    let epoch = rows[0].centre.epoch;
    let bass: Vec<_> = ui.bass.iter().filter(|r| r.centre.epoch == epoch).collect();
    // At least one second of rows that follow each other.
    assert!(bass.len() > 24, "{}", bass.len());
    for pair in bass.windows(2) {
        let step = pair[1].centre.frame - pair[0].centre.frame;
        assert!(pair[1].gap_before || step == 2048, "{step}");
    }
    let levels = |projection| {
        let spectra = &bass.last().unwrap().spectra;
        let own = spectra.iter().find(|it| it.projection == projection);
        own.unwrap().stft_db.clone()
    };
    let side = levels(Projection::Side);
    for projection in [Projection::Stereo, Projection::Left, Projection::Right] {
        let levels = levels(projection);
        println!(
            "  {projection:?}: bin 16 {:.2}, 18 {:.2}, 20 {:.2} dBFS",
            levels[16], levels[18], levels[20]
        );
        assert!((levels[16] + 12.04).abs() < 0.1 && (levels[20] + 12.04).abs() < 0.1);
        assert!(levels[18] < -90.0);
    }
    // Mid is 3 dB more than each of two equal channels, and nothing is in side.
    assert!((levels(Projection::Mid)[16] + 9.03).abs() < 0.1);
    assert!(side.iter().all(|level| *level < -100.0), "{side:?}");
    ui.engine.send(Command::Observe(Demand::default()));
    ui.settle(Duration::from_millis(200));
    ui.bass.clear();
    ui.settle(Duration::from_millis(400));
    assert!(ui.bass.is_empty(), "nobody asks for it any more");

    println!("single channels, also of the next source");
    let asked = vec![Projection::Side, Projection::Mid];
    ui.engine.send(Command::Observe(Demand {
        spectra: asked,
        bass: vec![Projection::Mid],
        bands: Vec::new(),
        wave: true,
        attacks: false,
    }));
    let (_, rows) = ui.capture(Command::FollowDefaultOutput, "kb_a");
    let last = rows.last().unwrap();
    let blocks = ui.waves.iter();
    let blocks: Vec<_> = blocks
        .filter(|it| it.start.epoch == last.centre.epoch)
        .collect();
    assert!(blocks.len() > 100, "{}", blocks.len());
    for pair in blocks.windows(2) {
        let end = pair[0].start.frame + u64::from(pair[0].frames);
        assert!(pair[1].gap_before || pair[1].start.frame == end);
    }
    let peak = blocks.iter().map(|it| it.levels[0].max).fold(0.0, f32::max);
    assert!((0.19..0.7).contains(&peak), "{peak}");
    let found: Vec<_> = last.spectra.iter().map(|s| s.projection).collect();
    assert_eq!(found, [Projection::Mid, Projection::Side]);
    // The same tone in both channels.
    expect_level(&rows, 1500.0, 0.2 * std::f32::consts::SQRT_2);
    assert!(last.spectra[1].stft_db.iter().all(|&db| db < -100.0));
    ui.engine.send(Command::Observe(Demand::default()));

    println!("the default changes");
    ui.statuses.clear();
    set_default_sink("kb_b");
    let (_, rows) = ui.await_running("kb_b");
    expect_level(&rows, 750.0, 0.1);
    expect_absent(&rows, 1500.0, 0.2);
    assert!(rows[0].centre.epoch > first_epoch);

    println!("one application");
    let id = ui.id(SourceKind::Application, "kb_one");
    let (_, rows) = ui.capture(Command::Select(id), "kb_one");
    expect_level(&rows, 1500.0, 0.2);
    expect_absent(&rows, 6000.0, 0.2);

    println!("mono microphone");
    let id = ui.id(SourceKind::Input, "kb_mic");
    let (channels, rows) = ui.capture(Command::Select(id), "kb_mic");
    assert_eq!(channels, Channels::Mono);
    expect_level(&rows, 3000.0, 0.3);
    assert_eq!(ui.stereo_frames, 0);

    println!("a pinned sink is unplugged and returns");
    let id = ui.id(SourceKind::Output, "kb_a");
    ui.capture(Command::Select(id), "kb_a");
    ui.statuses.clear();
    run("pw-cli", &["destroy", "kb_a"]);
    ui.until("the loss", |ui| {
        ui.statuses
            .iter()
            .any(|s| matches!(s, Status::Lost { label } if label == "kb_a"))
    });
    ui.settle(Duration::from_millis(1500));
    assert!(
        matches!(ui.statuses.last(), Some(Status::Lost { .. })),
        "nothing else may take its place: {:?}",
        ui.statuses
    );
    create_node_with("kb_a", "Audio/Sink", "FL FR", "device.serial=KB-A");
    ui.await_running("kb_a");

    println!("an application goes away and a new instance appears");
    let player = play(&dir, "kb_brief", "kb_b", 1500.0, 0.2, 2);
    ui.until("the new player", |ui| {
        ui.source(SourceKind::Application, "kb_brief").is_some()
    });
    let id = ui.id(SourceKind::Application, "kb_brief");
    ui.capture(Command::Select(id), "kb_brief");
    ui.statuses.clear();
    drop(player);
    ui.until("the loss", |ui| {
        ui.statuses.iter().any(|s| matches!(s, Status::Lost { .. }))
    });
    let _again = play(&dir, "kb_brief", "kb_b", 1500.0, 0.2, 2);
    ui.settle(Duration::from_millis(1500));
    assert!(
        matches!(ui.statuses.last(), Some(Status::Lost { .. })),
        "a new stream needs a new selection: {:?}",
        ui.statuses
    );

    println!("unsupported layout");
    ui.statuses.clear();
    let id = ui.id(SourceKind::Output, "kb_six");
    ui.engine.send(Command::Select(id));
    ui.until("the refusal", |ui| {
        ui.statuses
            .iter()
            .any(|s| matches!(s, Status::Error(m) if m.contains("unsupported channel layout")))
    });
    assert!(
        !ui.statuses
            .iter()
            .any(|s| matches!(s, Status::Running { .. }))
    );

    println!("a stalled UI loses no audio");
    ui.capture(Command::FollowDefaultOutput, "kb_b");
    // 3.5 s is about 330 rows, more than the queue keeps.
    std::thread::sleep(Duration::from_millis(3500));
    ui.rows.clear();
    ui.pump();
    assert_eq!(ui.rows.len(), crate::events::MAX_ROWS, "old rows are gone");
    ui.settle(Duration::from_millis(100));
    assert_eq!(ui.meters.as_ref().unwrap().dropped_frames, 0);
    assert!(ui.rows.iter().all(|r| !r.gap_before), "no audio was lost");

    ui.statuses.clear();
    ui.engine.send(Command::Stop);
    ui.until("idle", |ui| ui.statuses.contains(&Status::Idle));
    ui.settle(Duration::from_millis(200));
    ui.rows.clear();
    ui.settle(Duration::from_millis(300));
    assert!(ui.rows.is_empty(), "nothing is analysed after Stop");

    println!("the daemon restarts");
    ui.capture(Command::FollowDefaultOutput, "kb_b");
    ui.statuses.clear();
    let pid = std::env::var("KLANGBILD_PIPEWIRE_PID").unwrap();
    run("kill", &[&pid]);
    ui.until("the disconnect", |ui| {
        ui.sources.is_empty()
            && ui
                .statuses
                .iter()
                .any(|s| matches!(s, Status::Lost { label } if label == "Default output"))
    });
    std::thread::sleep(Duration::from_millis(500));
    let _daemon = spawn("pipewire", &[]);
    std::thread::sleep(Duration::from_millis(500));
    create_node("kb_c", "Audio/Sink", "FL FR");
    ui.until("the reconnect", |ui| {
        ui.source(SourceKind::Output, "kb_c").is_some()
    });
    ui.engine.send(Command::Stop);
    drops_promptly(ui.engine, &witness);

    let sections = SECTIONS.load(Ordering::SeqCst);
    let violations = VIOLATIONS.load(Ordering::SeqCst);
    println!("process callbacks: {sections}, allocations or frees inside them: {violations}");
    assert!(sections > 100);
    assert_eq!(violations, 0);
}
