use std::{
    f64::consts::TAU,
    sync::atomic::{AtomicUsize, Ordering},
};

use klangbild_core::{AnalysisConfig, Demand, PROFILE_BANDS, Profile};

use super::*;
use crate::{
    analysis::Analyzer,
    audit::tests::{Wav, flac, float_wav, raw, wav, wav_at},
};

fn done(state: ProfileState) -> Profile {
    match state {
        ProfileState::Done(profile) => *profile,
        other => panic!("{other:?}"),
    }
}

fn whole(file: &Wav, projection: Projection) -> Result<ProfileState, String> {
    measure(&file.0, projection, || RUN, |_| ())
}

fn bytes(samples: &[f32]) -> Vec<u8> {
    samples.iter().flat_map(|it| it.to_le_bytes()).collect()
}

/// Something with a different level in every band and channel that also changes.
fn programme(rate: u32, seconds: usize) -> Vec<f32> {
    (0..seconds * rate as usize)
        .flat_map(|n| {
            let t = n as f64 / f64::from(rate);
            let tone = |hz: f64, a: f64| a * (TAU * hz * t).sin();
            let swell = 0.5 + 0.4 * (TAU * 0.1 * t).sin();
            let left = swell * (tone(60.0, 0.3) + tone(1500.0, 0.1) + tone(9000.0, 0.02));
            let right = tone(60.0, 0.2) + swell * tone(400.0, 0.2);
            [left as f32, right as f32]
        })
        .collect()
}

#[test]
fn a_file_and_the_same_audio_live_have_one_profile() {
    // Half a minute once, and shorter at the other rates, which costs less.
    for (rate, seconds) in [(44_100, 4), (48_000, 30), (96_000, 4), (192_000, 4)] {
        let samples = programme(rate, seconds);
        let file = wav_at(rate, &format!("same-{rate}"), 3, 32, 2, &bytes(&samples));
        // Which channels they take is the same code at every rate.
        let all = if rate == 48_000 { 1 } else { 5 };
        for projection in Projection::ALL.into_iter().rev().take(all) {
            let from_file = done(whole(&file, projection).unwrap());
            assert_eq!(from_file.end, ProfileEnd::Complete);
            assert_eq!(
                (from_file.sample_rate, from_file.projection),
                (rate, projection)
            );
            let mut analyzer = Analyzer::new(rate, 2, 1, AnalysisConfig::default());
            analyzer.observe(&Demand {
                spectra: Vec::new(),
                ..Demand::default()
            });
            analyzer.capture(ProfileId(1), projection);
            let mut live = None;
            for part in samples.chunks(2 * 1111) {
                analyzer.ingest(part, &mut |event| {
                    if let Event::Profile { state, .. } = event {
                        live = Some(state);
                    }
                });
            }
            // It would wait for the rest of its half minute.
            if let Some(Event::Profile { state, .. }) = analyzer.end_capture(ProfileEnd::Stopped) {
                live = Some(state);
            }
            let live = done(live.unwrap());
            assert_eq!(
                (live.rows, live.active_rows),
                (from_file.rows, from_file.active_rows)
            );
            for band in 0..PROFILE_BANDS {
                for (a, b) in [(live.mean, from_file.mean), (live.max, from_file.max)] {
                    let (a, b) = (a[band], b[band]);
                    let apart = 10.0 * (a / b).log10();
                    assert!(
                        a == b || apart.abs() < 0.01,
                        "{rate} {projection:?} {band} {apart}"
                    );
                }
            }
        }
    }
}

#[test]
fn a_mono_file_has_one_channel_for_every_choice() {
    let samples: Vec<f32> = programme(48_000, 3).chunks(2).map(|it| it[0]).collect();
    let file = float_wav("mono-profile", 1, &samples);
    let first = done(whole(&file, Projection::Stereo).unwrap());
    for projection in Projection::ALL {
        assert_eq!(done(whole(&file, projection).unwrap()), first);
    }
    assert_eq!(first.projection, Projection::Stereo);
}

#[test]
fn a_file_that_cannot_be_measured_says_why() {
    let says = |file: &Wav, why: &str| match whole(file, Projection::Stereo) {
        Err(error) | Ok(ProfileState::Failed(error)) => {
            assert!(error.contains(why), "{error}");
        }
        other => panic!("{other:?}"),
    };
    let samples = programme(48_000, 2);
    says(&float_wav("three", 3, &samples[..180_000]), "3 channels");
    says(&float_wav("short", 2, &samples[..20_000]), "too short");
    says(
        &float_wav("silent", 2, &vec![0.0; 200_000]),
        "too little signal",
    );
    says(&wav("nothing", 3, 32, 2, &[]), "no decodable audio");
    says(
        &wav_at(4_000, "slow", 3, 32, 2, &bytes(&samples)),
        "sample rate",
    );
    let text = Wav(std::env::temp_dir().join(format!("klangbild-{}-text.wav", std::process::id())));
    std::fs::write(&text.0, "no audio at all").unwrap();
    says(&text, "unsupported file");
    says(&Wav("/nonexistent/klangbild".into()), "No such file");
    says(&Wav(std::env::temp_dir().join("")), "not a regular file");
}

#[test]
fn a_damaged_file_is_measured_up_to_the_damage() {
    let samples = programme(48_000, 6);
    // Cut off: the header promises more. Also where a packet ends, which reads like the end.
    let file = float_wav("cut", 2, &samples);
    let all = std::fs::read(&file.0).unwrap();
    for frames in (1150..1155).map(|size| 100 * size).chain([200_000]) {
        std::fs::write(&file.0, &all[..44 + 8 * frames]).unwrap();
        let cut = done(whole(&file, Projection::Stereo).unwrap());
        assert_eq!(cut.end, ProfileEnd::Interrupted, "{frames}");
    }
    let cut = done(whole(&file, Projection::Stereo).unwrap());
    let expected = float_wav("cut-expected", 2, &samples[..400_000]);
    let expected = done(whole(&expected, Projection::Stereo).unwrap());
    assert_eq!((cut.rows, cut.mean), (expected.rows, expected.mean));

    // A value that is none: what comes after it is not joined to what came before.
    let mut broken = samples;
    broken[400_001] = f32::INFINITY;
    let inf = float_wav("inf", 2, &broken);
    let broken = done(whole(&inf, Projection::Stereo).unwrap());
    assert_eq!(
        (broken.end, broken.mean),
        (ProfileEnd::Interrupted, expected.mean)
    );
}

#[test]
fn a_file_job_ends_at_every_read() {
    let file = float_wav("ended", 2, &programme(48_000, 10));
    let count = |limit: usize, ask: u8| {
        let asked = AtomicUsize::new(0);
        let ask = || match asked.fetch_add(1, Ordering::Relaxed) >= limit {
            true => ask,
            false => RUN,
        };
        let mut rows = 0;
        let result = measure(&file.0, Projection::Stereo, ask, |state| {
            if let ProfileState::Running { rows: now, .. } = state {
                rows = now;
            }
        });
        (result, asked.load(Ordering::Relaxed), rows)
    };
    let (_, all, _) = count(usize::MAX, RUN);
    assert!(all > 100, "{all}");
    for limit in (0..all - 1).step_by(7) {
        for ask in [KEEP, CANCEL] {
            let (result, asked, _) = count(limit, ask);
            // Never more than a few questions after the answer: it reads nothing more.
            assert!(asked <= limit + 8, "{limit} {asked}");
            match result {
                Ok(ProfileState::Done(profile)) => {
                    assert_eq!(profile.end, ProfileEnd::Stopped, "{limit}");
                }
                Ok(ProfileState::Failed(why)) | Err(why) => {
                    assert!(why.contains("stopped"), "{limit} {why}");
                }
                Ok(other) => panic!("{other:?}"),
            }
        }
    }
}

#[test]
fn a_reference_from_a_file_with_an_open_end_says_so() {
    for (length, end) in [(0, ProfileEnd::OpenEnd), (96_000, ProfileEnd::Complete)] {
        let file = raw(&format!("open-{length}.flac"), &flac(500, length));
        let profile = done(whole(&file, Projection::Stereo).unwrap());
        assert_eq!((profile.end, profile.rows), (end, 43));
    }
    let file = raw("cut-open.flac", &flac(300, 96_000));
    let profile = done(whole(&file, Projection::Stereo).unwrap());
    assert_eq!(profile.end, ProfileEnd::Interrupted);
}
