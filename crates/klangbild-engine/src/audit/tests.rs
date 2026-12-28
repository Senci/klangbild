use std::{
    f64::consts::TAU,
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use klangbild_core::{AuditId, Command, Engine, Reading};

use crate::test_env::{offline, wait_for};

use super::*;

/// A WAV file in the scratch directory, removed on drop.
pub(crate) struct Wav(pub PathBuf);

impl Drop for Wav {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// `format` is 1 for integer PCM and 3 for float; `data` is little-endian.
pub(crate) fn wav(name: &str, format: u16, bits: u16, channels: u16, data: &[u8]) -> Wav {
    wav_at(48_000, name, format, bits, channels, data)
}

pub(crate) fn wav_at(
    rate: u32,
    name: &str,
    format: u16,
    bits: u16,
    channels: u16,
    data: &[u8],
) -> Wav {
    let block = channels.wrapping_mul(bits / 8);
    let mut file = Vec::new();
    file.extend(b"RIFF");
    file.extend((36 + data.len() as u32).to_le_bytes());
    file.extend(b"WAVEfmt ");
    file.extend(16u32.to_le_bytes());
    file.extend(format.to_le_bytes());
    file.extend(channels.to_le_bytes());
    file.extend(rate.to_le_bytes());
    file.extend(rate.saturating_mul(block as u32).to_le_bytes());
    file.extend(block.to_le_bytes());
    file.extend(bits.to_le_bytes());
    file.extend(b"data");
    file.extend((data.len() as u32).to_le_bytes());
    file.extend(data);
    let path = std::env::temp_dir().join(format!("klangbild-{}-{name}.wav", std::process::id()));
    std::fs::write(&path, file).unwrap();
    Wav(path)
}

pub(crate) fn float_wav(name: &str, channels: u16, samples: &[f32]) -> Wav {
    let data: Vec<u8> = samples.iter().flat_map(|v| v.to_le_bytes()).collect();
    wav(name, 3, 32, channels, &data)
}

fn report(file: &Wav) -> AuditReport {
    audit(AuditId(0), &file.0, 1, || false, |_| ())
        .expect("decodable")
        .expect("not cancelled")
}

#[test]
fn integer_rails_use_source_codes() {
    // 32767 and −32768 are rails at 16 bits, 32766 is not.
    let codes: [i16; 8] = [32767, 0, -32768, -32768, 0, 32766, 32766, -32767];
    let data: Vec<u8> = codes.iter().flat_map(|v| v.to_le_bytes()).collect();
    let report = report(&wav("s16", 1, 16, 1, &data));
    let channel = report.meters.channels[0];
    assert_eq!(channel.rail_hits, 3);
    assert_eq!(channel.longest_rail_run, 2);
    assert_eq!(channel.overs, 0);
    assert!(!report.incomplete);
    assert_eq!(report.frames, 8);
    assert_eq!(report.format.channels, Channels::Mono);

    // 24 bit: 0x7FFFFF and −0x800000, not 0x7FFFFE.
    let codes: [i32; 4] = [0x7F_FFFF, 0x7F_FFFE, -0x80_0000, -0x7F_FFFF];
    let data: Vec<u8> = codes
        .iter()
        .flat_map(|v| v.to_le_bytes().into_iter().take(3))
        .collect();
    let channel = report_channel(&wav("s24", 1, 24, 1, &data));
    assert_eq!(channel.rail_hits, 2);
}

fn report_channel(file: &Wav) -> klangbild_core::ChannelMeter {
    report(file).meters.channels[0]
}

#[test]
fn float_file_counts_and_levels() {
    let x = [0.0, 1.0, 1.0, 0.0, -1.0, -1.0, -1.0, 0.0, 0.99, 1.02, 0.0];
    let channel = report_channel(&float_wav("rails", 1, &x));
    assert_eq!(
        (channel.rail_hits, channel.longest_rail_run, channel.overs),
        (6, 3, 1)
    );
    near(channel.max_peak_dbfs, 20.0 * 1.02f32.log10(), 1e-4);
}

fn near(actual: f32, expected: f32, tolerance: f32) {
    assert!(
        (actual - expected).abs() <= tolerance,
        "{actual} is not within {tolerance} of {expected}"
    );
}

/// Stereo 997 Hz at −20 dBFS with +0.01 DC on the right.
pub(crate) fn programme(seconds: usize) -> Vec<f32> {
    (0..seconds * 48_000)
        .flat_map(|i| {
            let v = (0.1 * (TAU * 997.0 * i as f64 / 48_000.0).sin()) as f32;
            [v, v + 0.01]
        })
        .collect()
}

#[test]
fn whole_file_report() {
    let file = float_wav("programme", 2, &programme(10));
    let mut progress = Vec::new();
    let report = audit(AuditId(0), &file.0, 7, || false, |p| progress.extend(p))
        .unwrap()
        .unwrap();

    assert_eq!(report.frames, 480_000);
    assert_eq!(report.format.sample_rate, 48_000);
    assert_eq!(report.format.channels, Channels::Stereo);
    assert_eq!(report.meters.end.epoch, 7);
    assert!(!report.incomplete);
    assert!(progress.windows(2).all(|w| w[0] <= w[1]));
    assert!(progress.len() > 2 && *progress.last().unwrap() == 1.0);

    let [left, right] = [report.meters.channels[0], report.meters.channels[1]];
    match (left.dc_offset, right.dc_offset) {
        (Reading::Valid(l), Reading::Valid(r)) => {
            near(l, 0.0, 1e-5);
            near(r, 0.01, 1e-5);
        }
        other => panic!("{other:?}"),
    }
    match report.meters.loudness.integrated {
        Reading::Valid(v) => near(v, -23.01 + 3.01, 0.1),
        other => panic!("{other:?}"),
    }
    assert!(matches!(left.true_peak_dbtp, Reading::Valid(_)));
    let Reading::Valid(bandwidth) = report.bandwidth else {
        panic!("{:?}", report.bandwidth);
    };
    near(bandwidth.energy_99_hz, 997.0, 30.0);
    assert_eq!(bandwidth.possible_edge_hz, None);
}

#[test]
fn damaged_files_are_partial_or_rejected() {
    let file = float_wav("truncated", 2, &programme(4));
    let bytes = std::fs::read(&file.0).unwrap();
    std::fs::write(&file.0, &bytes[..bytes.len() / 2]).unwrap();
    let truncated = report(&file);
    assert!(truncated.incomplete);
    assert!(truncated.frames < 4 * 48_000);
    assert!(matches!(
        truncated.meters.loudness.integrated,
        Reading::Partial(_)
    ));
    assert!(matches!(
        truncated.meters.channels[0].dc_offset,
        Reading::Partial(_)
    ));
    assert!(matches!(truncated.bandwidth, Reading::Unavailable));

    let mut x = programme(1);
    x[1000] = f32::INFINITY;
    let damaged = report(&float_wav("nonfinite", 2, &x));
    assert!(damaged.incomplete);
    assert_eq!(damaged.frames, 47_999);
    assert!(damaged.meters.channels[0].max_peak_dbfs < 0.0);

    std::fs::write(&file.0, b"not audio at all").unwrap();
    assert!(audit(AuditId(0), &file.0, 1, || false, |_| ()).is_err());
    assert!(audit(AuditId(0), Path::new("/nonexistent"), 1, || false, |_| ()).is_err());
    assert!(audit(AuditId(0), &std::env::temp_dir(), 1, || false, |_| ()).is_err());
}

/// Four seconds of silence, then 89 ms of a loud tone: all of it after the last
/// 100 ms tick.
fn late_burst() -> Vec<f32> {
    let mut x = vec![0.0f32; 4 * 48_000];
    x.extend((0..48 * 89).map(|i| (0.9 * (TAU * 997.0 * i as f64 / 48_000.0).sin()) as f32));
    x
}

fn valid(reading: Reading<f32>) -> f32 {
    match reading {
        Reading::Valid(v) => v,
        other => panic!("{other:?}"),
    }
}

#[test]
fn file_loudness_reaches_the_last_sample() {
    let loudness = report(&float_wav("burst", 1, &late_burst()))
        .meters
        .loudness;
    // Independent BS.1770 K-weighting and direct trailing sums.
    near(valid(loudness.momentary), -10.4502, 0.1);
    near(valid(loudness.short_term), -19.2008, 0.1);
    // Gating blocks stay whole and on the 100 ms grid.
    assert_eq!(valid(loudness.integrated), f32::NEG_INFINITY);
}

#[test]
fn file_loudness_uses_the_last_contiguous_segment() {
    // Damage in the very last frame: the segment before it is the last one.
    let mut x = late_burst();
    x.push(f32::NAN);
    let loudness = report(&float_wav("damaged-end", 1, &x)).meters.loudness;
    near(valid(loudness.momentary), -10.4502, 0.1);
    near(valid(loudness.short_term), -19.2008, 0.1);

    // Less than a window after the last damage: nothing to show for it.
    x.extend([0.0; 4800]);
    let loudness = report(&float_wav("short-end", 1, &x)).meters.loudness;
    assert_eq!(loudness.momentary, Reading::Pending);
    assert_eq!(loudness.short_term, Reading::Pending);

    let short = report(&float_wav("short", 1, &[0.1; 19_199]));
    assert_eq!(short.meters.loudness.momentary, Reading::Pending);
}

fn true_peak(report: &AuditReport) -> Reading<f32> {
    report.meters.channels[0].true_peak_dbtp
}

#[test]
fn a_truncated_file_gets_no_invented_over() {
    // Faded in and out, so that the complete file has no overshoot anywhere.
    let n = 48_000;
    let tone: Vec<f32> = (0..n)
        .map(|i| {
            let fade = (i.min(n - 1 - i) as f64 / 480.0).min(1.0);
            (0.99 * fade * (TAU * 997.0 * i as f64 / 48_000.0).sin()) as f32
        })
        .collect();
    let file = float_wav("cut", 1, &tone);
    let Reading::Valid(complete) = true_peak(&report(&file)) else {
        panic!("a complete file has a valid true peak");
    };
    assert!(complete < 0.0, "{complete}");

    // Cut 1000 frames without telling the header.
    let bytes = std::fs::read(&file.0).unwrap();
    std::fs::write(&file.0, &bytes[..bytes.len() - 4 * 1000]).unwrap();
    let cut = report(&file);
    assert!(cut.incomplete);
    let Reading::Partial(peak) = true_peak(&cut) else {
        panic!("{:?}", true_peak(&cut));
    };
    near(peak, complete, 0.01);
}

#[test]
fn a_complete_file_is_measured_to_its_end() {
    // The overshoot exists only after the last sample.
    let mut x = vec![0.0f32; 4800];
    x[4798] = 0.5;
    x[4799] = 0.5;
    let report = report(&float_wav("end", 1, &x));
    let Reading::Valid(peak) = true_peak(&report) else {
        panic!("{:?}", true_peak(&report));
    };
    assert!(
        peak > report.meters.channels[0].max_peak_dbfs + 1.0,
        "{peak}"
    );
}

#[test]
fn a_damaged_file_at_another_rate_keeps_both_qualifiers() {
    let mut x = programme(5);
    x[1000] = f32::NAN;
    let bytes: Vec<u8> = x.iter().flat_map(|v| v.to_le_bytes()).collect();
    let file = wav_at(44_100, "partial-44k", 3, 32, 2, &bytes);
    let meters = report(&file).meters;
    let peak = meters.channels[0].true_peak_dbtp;
    assert!(matches!(peak, Reading::Partial(_)), "{peak:?}");
    assert!(meters.unvalidated);
}

#[test]
fn unsupported_sample_rates_are_refused() {
    let data = vec![0; 2 * 4096];
    for rate in [1, 400, 7_999, 768_001, 500_000_000, u32::MAX] {
        let file = wav_at(rate, "rate", 1, 16, 1, &data);
        let error = audit(AuditId(0), &file.0, 1, || false, |_| ()).expect_err("out of range");
        assert!(error.contains("sample rate"), "{rate}: {error}");
    }
    for rate in [8_000, 384_000, 768_000] {
        let file = wav_at(rate, "rate", 1, 16, 1, &data);
        assert_eq!(report(&file).format.sample_rate, rate);
    }
}

#[test]
fn a_fifo_is_rejected_without_blocking() {
    let path = std::env::temp_dir().join(format!("klangbild-{}-fifo.wav", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let made = std::process::Command::new("mkfifo").arg(&path).status();
    assert!(made.unwrap().success());
    let fifo = Wav(path);

    let (done, result) = std::sync::mpsc::channel();
    let audited = fifo.0.clone();
    std::thread::spawn(move || {
        done.send(audit(AuditId(0), &audited, 1, || false, |_| ()).map(|report| report.is_some()))
    });
    let result = result.recv_timeout(Duration::from_secs(2));
    if result.is_err() {
        // Unblock the thread before failing.
        drop(File::options().write(true).open(&fifo.0));
    }
    let error = result
        .expect("blocked on a FIFO without a writer")
        .unwrap_err();
    assert!(error.contains("not a regular file"), "{error}");
}

#[test]
fn a_cancelled_audit_touches_no_file() {
    let result = audit(AuditId(0), Path::new("/nonexistent"), 1, || true, |_| ());
    assert!(matches!(result, Ok(None)));
}

#[test]
fn cancellation_stops_without_a_report() {
    let file = float_wav("cancel", 2, &programme(2));
    let calls = AtomicUsize::new(0);
    let cancelled = || calls.fetch_add(1, Ordering::Relaxed) >= 8;
    let result = audit(AuditId(0), &file.0, 1, cancelled, |_| ());
    assert!(matches!(result, Ok(None)));
}

fn audit_of(id: u64, path: &Path) -> Command {
    Command::AuditFile {
        id: AuditId(id),
        path: path.to_owned(),
    }
}

#[test]
fn engine_audits_cancels_and_shuts_down() {
    if !offline(module_path!(), "engine_audits_cancels_and_shuts_down", &[]) {
        return;
    }
    let file = float_wav("engine", 2, &programme(8));
    let mut engine = crate::start(Arc::new(|| {}));

    engine.send(audit_of(1, &file.0));
    let report = wait_for(&mut engine, |e| match e {
        Event::Audit(report) => Some(report),
        _ => None,
    });
    assert_eq!(report.frames, 8 * 48_000);
    wait_for(&mut engine, |e| match e {
        Event::Status(Status::Idle) => Some(()),
        _ => None,
    });

    // Stop cancels: no report for the second run.
    engine.send(audit_of(1, &file.0));
    wait_for(&mut engine, |e| match e {
        Event::Status(Status::Auditing { .. }) => Some(()),
        _ => None,
    });
    engine.send(Command::Stop);
    wait_for(&mut engine, |e| match e {
        Event::Status(Status::Idle) => Some(()),
        Event::Audit(_) => panic!("cancelled audit reported"),
        _ => None,
    });
    std::thread::sleep(Duration::from_millis(200));
    while let Some(event) = engine.poll() {
        // Errors about the missing daemon may arrive at any time.
        assert!(!matches!(
            event,
            Event::Audit(_) | Event::Status(Status::Auditing { .. })
        ));
    }

    // A new command also cancels, and the engine drops cleanly mid-audit.
    engine.send(audit_of(1, &file.0));
    engine.send(audit_of(2, Path::new("/nonexistent")));
    wait_for(&mut engine, |e| match e {
        Event::Status(Status::AuditFailed { id, path, reason }) => {
            assert_eq!(
                (id, path.as_path()),
                (AuditId(2), Path::new("/nonexistent"))
            );
            assert!(!reason.is_empty() && !reason.contains("/nonexistent"));
            Some(())
        }
        Event::Audit(_) => panic!("replaced audit reported"),
        _ => None,
    });
    engine.send(audit_of(1, &file.0));
    let started = Instant::now();
    drop(engine);
    assert!(started.elapsed() < Duration::from_secs(2));
}

/// A file with this content, removed on drop.
pub(crate) fn raw(name: &str, content: &[u8]) -> Wav {
    let path = std::env::temp_dir().join(format!("klangbild-{}-{name}", std::process::id()));
    std::fs::write(&path, content).unwrap();
    Wav(path)
}

/// Silent MP3 frames of 1152 samples each with these bit rates, by their index in the table.
fn mp3(rates: &[u8]) -> Vec<u8> {
    const KBPS: [usize; 15] = [
        0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
    ];
    let frame = |rate: &u8| {
        let mut frame = vec![0; 144 * KBPS[usize::from(*rate)] * 1000 / 48_000];
        frame[..4].copy_from_slice(&[0xff, 0xfb, (rate << 4) | 0b0100, 0]);
        frame
    };
    rates.iter().flat_map(frame).collect()
}

/// The same with a header that says how many there are.
fn counted_mp3(rates: &[u8], tag: &[u8; 4]) -> Vec<u8> {
    let mut first = mp3(&[9]);
    first[36..40].copy_from_slice(tag);
    first[43] = 1;
    first[44..48].copy_from_slice(&(rates.len() as u32).to_be_bytes());
    first.extend(mp3(rates));
    first
}

/// A synthetic 48 kHz Xing/LAME stream: 576 samples of encoder delay and
/// 1800 of encoded padding, including a wholly padding-only packet at the end
/// after the decoder delay is accounted for.
fn padded_mp3() -> Vec<u8> {
    let mut bytes = counted_mp3(&[9; 32], b"Xing");
    bytes[48..57].copy_from_slice(b"LAME3.100");
    bytes[69..72].copy_from_slice(&((576u32 << 12) | 1800).to_be_bytes()[1..]);
    bytes
}

#[test]
fn mp3_small_declared_shortfall_is_partial() {
    for missing in 1..=3 {
        let mut bytes = counted_mp3(&[9; 32], b"Info");
        bytes.truncate(bytes.len() - 384 * missing);
        let result = report(&raw("short-info.mp3", &bytes));
        assert_eq!(result.frames, (32 - missing) as u64 * 1152);
        assert!(result.incomplete, "missing {missing} MPEG frames");
        assert!(!result.open_end);
        assert!(matches!(
            result.meters.channels[0].dc_offset,
            Reading::Partial(_)
        ));
    }
}

#[test]
fn mp3_uses_the_declared_encoder_trim() {
    let result = report(&raw("padded-xing.mp3", &padded_mp3()));
    assert_eq!(result.frames, 32 * 1152 - 576 - 1800);
    assert!(!result.incomplete && !result.open_end);
    assert!(matches!(
        result.meters.channels[0].dc_offset,
        Reading::Valid(_)
    ));
}

#[test]
fn mp3_missing_a_padding_only_packet_is_still_short_of_its_header() {
    let mut bytes = padded_mp3();
    bytes.truncate(bytes.len() - 384);
    let result = report(&raw("short-padded-xing.mp3", &bytes));
    // The programme sample count alone cannot detect this truncation.
    assert_eq!(result.frames, 32 * 1152 - 576 - 1800);
    assert!(result.incomplete && !result.open_end);
}

#[test]
fn mp3_tag_text_in_payload_does_not_confirm_length() {
    let mut bytes = mp3(&[9; 32]);
    bytes[384 + 64..384 + 72].copy_from_slice(b"Xing\0\0\0\x01");
    let result = report(&raw("incidental-xing.mp3", &bytes));
    assert_eq!(result.frames, 32 * 1152);
    assert!(!result.incomplete && result.open_end);
}

#[test]
fn mp3_vbri_counts_coded_packets() {
    let packets = 32u32;
    let mut bytes = mp3(&[9; 33]);
    bytes[36..42].copy_from_slice(b"VBRI\0\x01");
    bytes[50..54].copy_from_slice(&packets.to_be_bytes());
    let result = report(&raw("whole-vbri.mp3", &bytes));
    assert_eq!(result.frames, u64::from(packets) * 1152);
    assert!(!result.incomplete && !result.open_end);
    bytes.truncate(bytes.len() - 384);
    let result = report(&raw("short-vbri.mp3", &bytes));
    assert_eq!(result.frames, u64::from(packets - 1) * 1152);
    assert!(result.incomplete && !result.open_end);
}

/// A square wave of 125 Hz as FLAC with frames of 192 samples, each with one value. The length is
/// left out if it is 0.
pub(crate) fn flac(frames: u32, length: u64) -> Vec<u8> {
    let crc = |bytes: &[u8], width: u32, polynomial: u32| {
        let top = 1u32 << (width - 1);
        bytes.iter().fold(0u32, |crc, byte| {
            (0..8).fold(crc ^ (u32::from(*byte) << (width - 8)), |crc, _| {
                let next = crc << 1;
                (if crc & top != 0 {
                    next ^ polynomial
                } else {
                    next
                }) & (2 * top - 1)
            })
        })
    };
    let mut file = b"fLaC\x80\x00\x00\x22".to_vec();
    file.extend([0, 192, 0, 192, 0, 0, 0, 0, 0, 0]);
    // 48 kHz, one channel, 16 bits.
    file.extend(((48_000u64 << 44) | (15 << 36) | length).to_be_bytes());
    file.extend([0; 16]);
    for number in 0..frames {
        let mut frame = vec![0xff, 0xf8, 0x1a, 0x08];
        // The number is written like a letter in UTF-8.
        let letter = char::from_u32(number).unwrap();
        frame.extend(letter.encode_utf8(&mut [0; 4]).as_bytes());
        frame.push(crc(&frame, 8, 0x07) as u8);
        let value: i16 = if number % 2 == 0 { 8000 } else { -8000 };
        frame.push(0);
        frame.extend(value.to_be_bytes());
        frame.extend((crc(&frame, 16, 0x8005) as u16).to_be_bytes());
        file.extend(frame);
    }
    file
}

/// Silent AAC with 1024 samples in each frame.
fn adts(frames: usize) -> Vec<u8> {
    let data = [0x21, 0x10, 0x04, 0x60, 0x8c, 0x1c];
    let size = 7 + data.len() as u8;
    let mut frame = vec![0xff, 0xf1, 0x4c, 0x80, size >> 3, (size << 5) | 0x1f, 0xfc];
    frame.extend(data);
    frame.repeat(frames)
}

#[test]
fn an_end_that_nothing_confirms_is_told_and_no_fault() {
    let usual = [9u8; 200];
    let id3 = [&b"ID3\x04\x00\x00\x00\x00\x02\x00"[..], &[0; 256]].concat();
    let whole = |file: &Wav| {
        let report = report(file);
        (report.frames, report.incomplete, report.open_end)
    };
    let all = 200 * 1152;
    for (name, content, expected) in [
        ("plain.mp3", mp3(&usual), (all, false, true)),
        ("cut.mp3", mp3(&usual[..90]), (90 * 1152, false, true)),
        (
            "tagged.mp3",
            [&id3[..], &mp3(&usual)].concat(),
            (all, false, true),
        ),
        (
            "xing.mp3",
            counted_mp3(&usual, b"Xing"),
            (all, false, false),
        ),
        (
            "info.mp3",
            counted_mp3(&usual, b"Info"),
            (all, false, false),
        ),
        (
            "both.mp3",
            [&id3[..], &counted_mp3(&usual, b"Info")].concat(),
            (all, false, false),
        ),
        ("plain.aac", adts(100), (102_400, false, true)),
        ("pipe.flac", flac(500, 0), (96_000, false, true)),
        ("whole.flac", flac(500, 96_000), (96_000, false, false)),
    ] {
        assert_eq!(whole(&raw(name, &content)), expected, "{name}");
    }
    // What says that something is missing is still believed.
    let long = counted_mp3(&usual, b"Xing");
    let (frames, incomplete, open_end) = whole(&raw("cut-xing.mp3", &long[..long.len() / 2]));
    assert!(frames < all && incomplete && !open_end);
    let (_, incomplete, open_end) = whole(&raw("cut.flac", &flac(300, 96_000)));
    assert!(incomplete && !open_end);
}

#[test]
fn an_estimated_length_cuts_nothing_off() {
    // The first frames say little about how many there are: far more, or fewer.
    let falling = [vec![14; 40], vec![5; 400]].concat();
    let rising = [vec![1; 40], vec![14; 200]].concat();
    for (name, rates) in [("falling.mp3", falling), ("rising.mp3", rising)] {
        let report = report(&raw(name, &mp3(&rates)));
        assert_eq!(report.frames, 1152 * rates.len() as u64, "{name}");
        assert!(!report.incomplete && report.open_end, "{name}");
    }
}

#[test]
fn a_piped_wav_is_whole_and_says_that_nothing_confirms_it() {
    let file = float_wav("piped", 2, &programme(1));
    let mut content = std::fs::read(&file.0).unwrap();
    content[4..8].copy_from_slice(&[0xff; 4]);
    content[40..44].copy_from_slice(&[0xff; 4]);
    std::fs::write(&file.0, content).unwrap();
    let report = report(&file);
    assert_eq!(report.frames, 48_000);
    assert!(!report.incomplete && report.open_end);
}
