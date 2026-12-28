//! Lists sources and prints meter readings, or audits a file.
//!
//!     probe                 list sources, meter the default output for 5 s
//!     probe --attacks       meter the default output and report attack estimates
//!     probe --list          list sources only; captures nothing
//!     probe --source ID     meter one source from the list for 5 s
//!     probe FILE            audit a file
//!
//! Nothing is recorded or saved.

use std::{
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

use klangbild_core::{
    AttackKind, AuditId, Command, Demand, Engine, Event, Meters, Reading, SourceId, SourceInfo,
    Status, Waker,
};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (wake, woken) = mpsc::channel();
    let waker: Waker = Arc::new(move || {
        let _ = wake.send(());
    });
    let mut engine = klangbild_engine::start(waker);
    let listen = |engine: &mut dyn Engine, time: Duration, done: &mut dyn FnMut(Event) -> bool| {
        let deadline = Instant::now() + time;
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            while let Some(event) = engine.poll() {
                if done(event) {
                    return true;
                }
            }
            let _ = woken.recv_timeout(left);
        }
        false
    };

    let follow = match args.as_slice() {
        [] => Command::FollowDefaultOutput,
        [flag] if flag == "--attacks" => {
            engine.send(Command::Observe(Demand {
                attacks: true,
                ..Demand::default()
            }));
            Command::FollowDefaultOutput
        }
        [flag] if flag == "--list" => {
            list(&mut engine, &listen);
            return;
        }
        [flag, id] if flag == "--source" => {
            list(&mut engine, &listen);
            Command::Select(SourceId(id.clone()))
        }
        [path] if !path.starts_with('-') => {
            engine.send(Command::AuditFile {
                id: AuditId(1),
                path: path.into(),
            });
            let finished = listen(&mut engine, Duration::from_secs(3600), &mut |event| {
                match event {
                    Event::Status(Status::Auditing {
                        progress: Some(p), ..
                    }) => println!("auditing {:3.0} %", p * 100.0),
                    // Capture being unavailable does not stop an audit.
                    Event::Status(Status::Error(message)) => eprintln!("{message}"),
                    Event::Status(Status::AuditFailed { path, reason, .. }) => {
                        eprintln!("{}: {reason}", path.display());
                        std::process::exit(1);
                    }
                    Event::Audit(report) => {
                        println!(
                            "{:?}, {} frames{}",
                            report.format,
                            report.frames,
                            if report.incomplete {
                                ", INCOMPLETE"
                            } else {
                                ""
                            }
                        );
                        print_meters(&report.meters);
                        println!("bandwidth: {:?}", report.bandwidth);
                        return true;
                    }
                    _ => {}
                }
                false
            });
            std::process::exit(if finished { 0 } else { 1 });
        }
        _ => {
            eprintln!("usage: probe [--attacks | --list | --source ID | FILE]");
            std::process::exit(2);
        }
    };
    if args.is_empty() {
        list(&mut engine, &listen);
    }

    engine.send(follow);
    let mut printed = Instant::now();
    let mut latest: Option<Meters> = None;
    listen(&mut engine, Duration::from_secs(5), &mut |event| {
        match event {
            Event::Status(status) => println!("status: {status:?}"),
            Event::Meters(meters) => latest = Some(meters),
            Event::Attack(attack) => {
                let label = match attack.kind {
                    AttackKind::Estimate => "Estimated attack",
                    AttackKind::LossPending => "Audio interrupted (analysis watermark)",
                    AttackKind::Gap => "Audio gap ended",
                    AttackKind::Resumed => "Audio resumed",
                };
                let at = attack.at;
                println!(
                    "{label}: epoch {}, frame {}; publication gap: {}, lost audio notice: {}",
                    at.epoch, at.frame, attack.missed_before, attack.audio_loss_before
                );
            }
            _ => {}
        }
        if printed.elapsed() >= Duration::from_secs(1)
            && let Some(meters) = latest.take()
        {
            printed = Instant::now();
            print_meters(&meters);
        }
        false
    });
    engine.send(Command::Stop);
}

type Listen<'a> = dyn Fn(&mut dyn Engine, Duration, &mut dyn FnMut(Event) -> bool) -> bool + 'a;

fn list(engine: &mut dyn Engine, listen: &Listen<'_>) {
    let mut sources: Vec<SourceInfo> = Vec::new();
    // The list settles quickly; later events refine application labels.
    listen(engine, Duration::from_millis(500), &mut |event| {
        match event {
            Event::Sources(new) => sources = new,
            Event::Status(Status::Error(message)) => eprintln!("{message}"),
            _ => {}
        }
        false
    });
    println!("sources:");
    for s in sources {
        let mark = if s.is_default { " (default)" } else { "" };
        println!("  {:<12} {:?}: {}{mark}", s.id.0, s.kind, s.label);
    }
}

fn show(reading: Reading<f32>) -> String {
    match reading {
        Reading::Pending => "pending".into(),
        Reading::Unavailable => "n/a".into(),
        Reading::Valid(v) => format!("{v:.2}"),
        Reading::Provisional(v) => format!("{v:.2} (provisional)"),
        Reading::Partial(v) => format!("{v:.2} (partial)"),
    }
}

fn print_meters(meters: &Meters) {
    for (i, c) in meters.channels.iter().enumerate() {
        println!(
            "  ch{i}: peak {:.2} max {:.2} dBFS, true {} dBTP, rails {} (run {}) overs {}, \
             DC {}, quiet RMS {}",
            c.peak_dbfs,
            c.max_peak_dbfs,
            show(c.true_peak_dbtp),
            c.rail_hits,
            c.longest_rail_run,
            c.overs,
            match c.dc_offset {
                Reading::Valid(v) | Reading::Partial(v) => format!("{v:+.5}"),
                other => show(other),
            },
            show(c.quiet_rms_dbfs),
        );
    }
    let l = meters.loudness;
    println!(
        "  LUFS M {} S {} I {}; dropped frames {}",
        show(l.momentary),
        show(l.short_term),
        show(l.integrated),
        meters.dropped_frames
    );
}
