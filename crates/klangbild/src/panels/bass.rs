//! Tests of the bass view. It is drawn by the same code as a spectrogram, so these are about what is
//! different: its own rows, which are far apart and come late.

use std::collections::BTreeMap;

use eframe::egui::{Event, Key, Pos2, Rect, Shape, epaint::ClippedShape, pos2, vec2};
use klangbild_core::{
    BASS_FFT_SIZE, BASS_HOP, Channels, Event as EngineEvent, Projection, Series, Spectrum,
    SpectrumRow, Stamp, bass_bins,
};
use serde_json::{Value, json};

use crate::{
    action::{ACTIONS, Action},
    app::tests::Bench,
    command::Command,
    cursor::{
        Cursor,
        tests::{
            channel, levels, lines, named, panel, press, rows, signal, split, steady, tabs, texts,
        },
    },
    layout::{Kind, MAIN, PanelId, View},
    live::{HISTORY, Layer, dequantize, tests::memory},
    settings::{Bass, Headers},
    time::{Era, Gap, Moment, Place, Strip, Timeline},
};

const HOP: u64 = BASS_HOP as u64;
const HALF: u64 = BASS_FFT_SIZE as u64 / 2;

pub fn row(epoch: u64, centre: u64, channels: &[(Projection, f32)]) -> SpectrumRow {
    let spectrum = |(projection, level): &(Projection, f32)| Spectrum {
        projection: *projection,
        stft_db: vec![*level; bass_bins(48_000)].into(),
        mel_db: [].into(),
    };
    SpectrumRow {
        series: Series::Bass,
        centre: Stamp {
            epoch,
            frame: centre,
        },
        sample_rate: 48_000,
        fft_size: BASS_FFT_SIZE,
        hop: BASS_HOP,
        gap_before: false,
        spectra: channels.iter().map(spectrum).collect(),
        mel_supported: [].into(),
    }
}

/// The bass rows `from..to` of a source that started at 0.
pub fn bass(
    epoch: u64,
    rows: std::ops::Range<u64>,
    channels: &[(Projection, f32)],
) -> Vec<EngineEvent> {
    let event = |index| EngineEvent::Spectrum(row(epoch, HALF + index * HOP, channels));
    rows.map(event).collect()
}

fn alone(root: Value) -> Value {
    json!({ "windows": [{ "number": 1, "root": root }] })
}

/// Edge, both kinds of rows up to a second, and nothing that is left to come.
fn both(epoch: u64, seconds: u64, main: f32, low: f32) -> Vec<EngineEvent> {
    let count = (seconds * 48_000 - 2 * HALF) / HOP + 1;
    let mut events = rows(
        epoch,
        0..(seconds * 48_000 - 2048) / 512 + 1,
        &[(Projection::Stereo, main)],
    );
    events.extend(bass(epoch, 0..count, &[(Projection::Stereo, low)]));
    events
}

fn picture(shapes: &[ClippedShape], index: usize) -> Rect {
    let pictures = shapes.iter().filter_map(|shape| match &shape.shape {
        Shape::Callback(callback) => Some(callback.rect),
        _ => None,
    });
    pictures.into_iter().nth(index).expect("a picture")
}

/// The label at the pointer, in its parts.
fn said(shapes: &[ClippedShape]) -> Vec<String> {
    let texts = texts(shapes)
        .into_iter()
        .map(|it| it.replace('\u{a0}', " "));
    let mut texts = texts.map(|it| it.replace("   ", "\n"));
    let found = texts.find(|it| it.contains("Hz\n") || it.contains("cents)\n"));
    found.map_or_else(Vec::new, |it| it.split('\n').map(str::to_owned).collect())
}

fn number_in(text: &str) -> f64 {
    let text = text.replace('\u{2212}', "-");
    let mut words = text.split(' ').filter_map(|word| word.parse().ok());
    words.next().unwrap_or(f64::NAN)
}

fn moment(epoch: u64, frame: u64) -> Moment {
    let era = Era { engine: 0, epoch };
    Moment { era, frame }
}

fn put(bench: &mut Bench, panel: PanelId, moment: Moment, hz: f32) {
    bench.app.cursor = Some(Cursor {
        pass: None,
        moment: Some(moment),
        hz: Some([hz, hz]),
        panel,
        window: MAIN,
        linked: true,
        by_key: true,
        found: Default::default(),
    });
}

/// Rows with everything that can lie between them, and the end of the known input.
fn scene() -> (Vec<(Moment, bool)>, Moment) {
    let mut all = Vec::new();
    let mut add = |epoch, centre: u64, lost| all.push((moment(epoch, centre), lost));
    for index in 0..40 {
        add(1, HALF + index * HOP, false);
    }
    // 777 samples are lost, and a whole window has to come after them.
    let next = HALF + 39 * HOP + HALF + 300 + 777 + HALF;
    for index in (0..50).filter(|index| !(20..25).contains(index)) {
        // Five in between never reached the app.
        add(1, next + index * HOP, index == 0);
    }
    for index in 0..60 {
        add(2, HALF + index * HOP, false);
    }
    // Shortly before the next row.
    (all, moment(2, HALF + 60 * HOP + HALF - 1))
}

#[test]
fn every_row_is_at_its_centre_and_as_wide_as_its_hop() {
    let (rows, end) = scene();
    let mut timeline = Timeline::new(512, 2048, 48_000);
    timeline.want_bass(true);
    for (moment, lost) in &rows {
        assert!(timeline.push(Series::Bass, *moment, *lost));
    }
    timeline.heard(end);
    let place = |moment| match timeline.find(moment) {
        Place::At(position) => position,
        other => panic!("{other:?}"),
    };
    let centres: Vec<f64> = rows.iter().map(|(moment, _)| place(*moment)).collect();
    let (hop, last) = (HOP as f64, *centres.last().unwrap());
    let right = place(end);
    let mut seen = [0; 5];
    for seconds in [1.0, 2.2, 5.0, 11.3, 40.0] {
        for width in [1, 97, 333, 526, 1021, 1920, 3840] {
            for back in [0.0, 1.0, 9_999.0, 150_000.0] {
                let edge = right - back;
                let strip = Strip::new(edge, seconds * 48_000.0, width);
                let columns = timeline.columns(Series::Bass, &strip);
                assert!(
                    timeline
                        .columns(Series::Main, &strip)
                        .iter()
                        .all(|it| it.count == 0)
                );
                for (x, column) in columns.iter().enumerate() {
                    if column.is_border() {
                        assert_eq!(column.count, 0);
                        seen[0] += 1;
                        continue;
                    }
                    let (samples, centre) = (strip.samples(x), strip.centre(x));
                    let inside = |at: &f64| samples.contains(&(*at as i64));
                    let near = |at: &f64| (at - hop / 2.0..at + hop / 2.0).contains(&centre);
                    let first = centres.iter().position(inside);
                    let case = format!("{seconds} s, {width} px, {back}, column {x}: {column:?}");
                    if let Some(first) = first {
                        let count = centres.iter().filter(|at| inside(at)).count();
                        assert_eq!(
                            (column.first, column.count),
                            (first as u32, count as u32),
                            "{case}"
                        );
                        assert_eq!(column.toward, 0.0, "{case}");
                        seen[1] += 1;
                    } else if let Some(near) = centres.iter().position(near) {
                        assert_eq!((column.first, column.count), (near as u32, 1), "{case}");
                        // Towards a row on that side, or only this one at an edge.
                        let share = (centre - centres[near]) / hop;
                        let other = (near as f64 + share.signum()) as usize;
                        let next_to = centres.get(other).is_some_and(|it| {
                            other != near && ((it - centres[near]).abs() - hop).abs() < 0.5
                        });
                        let share = if next_to { share } else { 0.0 };
                        assert!(
                            (f64::from(column.toward) - share).abs() < 1e-3,
                            "{case} {share}"
                        );
                        seen[2] += 1;
                    } else {
                        assert_eq!(column.count, 0, "{case}");
                    }
                    // Nothing is stretched to now, and that is no gap.
                    if samples.start as f64 >= last + hop / 2.0 && samples.start < right as i64 {
                        assert_eq!(
                            (column.count, column.gap()),
                            (0, Some(Gap::Pending)),
                            "{case}"
                        );
                        seen[3] += 1;
                    } else if centre < last {
                        assert!(!column.has(Gap::Pending) || width < 100, "{case}");
                        seen[4] += usize::from(column.has(Gap::Lost));
                    }
                }
            }
        }
    }
    assert!(seen.iter().all(|count| *count > 20), "{seen:?}");
    // What was lost and what only did not arrive are told apart.
    let gap = |frame| {
        let strip = Strip::new(place(moment(1, frame)) + 1.0, 1.0, 1);
        timeline.columns(Series::Bass, &strip)[0].gap()
    };
    let next = HALF + 39 * HOP + HALF + 300 + 777 + HALF;
    assert_eq!(gap(next - HALF), Some(Gap::Lost));
    assert_eq!(gap(next + 22 * HOP), Some(Gap::Unanalysed));
    assert_eq!(gap(next + 30 * HOP), None);
}

#[test]
fn the_pointer_reads_what_its_column_has_everywhere() {
    // Every row has a level of its own.
    let level = |index: u64| -6.0 - (index * 37 % 83) as f32;
    let count = 440;
    let mut checked = 0;
    let mut faults = BTreeMap::new();
    for scale in ["log", "linear"] {
        for pixel in [1.0, 1.25, 1.5, 2.0] {
            let mut bench = Bench::new("bass-pointer");
            bench.scale = pixel;
            let settings = json!({ "seconds": 12.0, "scale": scale, "min_db": -110.0 });
            let root = json!({ "tabs": [{ "kind": "bass", "settings": settings }], "active": 0 });
            bench.arrange(alone(root));
            bench.pass(MAIN, Vec::new());
            let id = panel(&bench, MAIN, 0);
            bench.feed(vec![named("Deck", 1, Channels::Stereo)]);
            bench.feed(
                (0..count)
                    .flat_map(|it| bass(1, it..it + 1, &[(Projection::Stereo, level(it))]))
                    .collect(),
            );
            bench.act(Action::Freeze);
            for seconds in [1.0, 3.3, 12.0, 18.0] {
                bench.run(Command::Span(id, seconds, None));
                for width in [230.0, 401.0, 777.0, 1280.0] {
                    bench.size = Some(vec2(width, 330.0));
                    bench.pass(MAIN, vec![Event::PointerGone]);
                    let (shapes, _) = bench.pass(MAIN, Vec::new());
                    let plot = picture(&shapes, 0);
                    let pixels = (plot.width() * pixel).round() as usize;
                    let end = HALF + (count - 1) * HOP + HALF;
                    let span = (f64::from(seconds) * 48_000.0).round();
                    for step in 0..60 {
                        let x = (step * 1009 + 13 * step * step) % pixels;
                        let to = pos2(plot.left() + (x as f32 + 0.5) / pixel, plot.center().y);
                        bench.pass(MAIN, vec![Event::PointerMoved(to)]);
                        let (shapes, _) = bench.pass(MAIN, Vec::new());
                        let parts = said(&shapes);
                        let case = format!("{scale} {pixel} {seconds} s {width}, {x}: {parts:?}");
                        // From the stamps alone.
                        let from = end as f64 - span + x as f64 * span / pixels as f64;
                        let to = from + span / pixels as f64;
                        let at = |index: u64| (HALF + index * HOP) as f64;
                        let inside =
                            (0..count).filter(|it| (from.ceil()..to.ceil()).contains(&at(*it)));
                        let loudest = inside.map(level).reduce(f32::max);
                        let place = ((from + to) / 2.0 - HALF as f64) / HOP as f64;
                        let expected = loudest.map(f64::from).or_else(|| {
                            let last = (count - 1) as f64;
                            if place >= last + 0.5 {
                                return None;
                            }
                            let place = place.clamp(0.0, last);
                            let [low, high] =
                                [place.floor(), place.ceil()].map(|it| f64::from(level(it as u64)));
                            Some(low + (high - low) * place.fract())
                        });
                        let time = number_in(parts.last().unwrap());
                        // Beside the first and the last row the level is that of the row.
                        let nearest = place.clamp(0.0, (count - 1) as f64);
                        let is_held = loudest.is_none() && expected.is_some() && place != nearest;
                        let wanted = if is_held {
                            HALF as f64 + nearest * HOP as f64
                        } else {
                            (from + to) / 2.0
                        };
                        let wanted = -(end as f64 - wanted) / 48_000.0;
                        assert!(
                            (time - wanted).abs() < 0.0062 + span / pixels as f64 / 48_000.0,
                            "{case} {wanted}"
                        );
                        let is_right = match expected {
                            Some(level) => {
                                let read = parts.iter().find(|it| it.contains("dBFS"));
                                read.is_some_and(|it| (number_in(it) - level).abs() < 0.07)
                            }
                            None => parts[1] == "not analysed before the freeze",
                        };
                        if !is_right {
                            faults.entry(format!("{case} {expected:?}")).or_insert(0);
                        }
                        checked += 1;
                        // The cursor has the moment that it says.
                        let moment = bench.app.cursor.unwrap().moment.unwrap();
                        assert!((moment.frame as f64 - from).abs() <= span / pixels as f64 + 1.0);
                    }
                }
            }
        }
    }
    assert!(
        faults.is_empty(),
        "{} of {checked}: {:?}",
        faults.len(),
        faults.iter().next()
    );
    assert!(checked > 7000);
}

#[test]
fn the_two_series_never_mix() {
    let mut bench = Bench::new("bass-series");
    let root = split("column", tabs("spectrogram"), tabs("bass"));
    bench.arrange(alone(root));
    bench.pass(MAIN, Vec::new());
    bench.feed(vec![named("Deck", 1, Channels::Stereo)]);
    // In the order in which they arrive.
    let mut events = both(1, 10, -70.0, -20.0);
    let end = |event: &EngineEvent| match event {
        EngineEvent::Spectrum(row) => row.centre.frame + row.fft_size as u64 / 2,
        _ => unreachable!(),
    };
    events.sort_by_key(end);
    let half = events.len() / 2;
    let later = events.split_off(half);
    bench.feed(events);
    let read = |bench: &Bench, layer: Layer| {
        let feed = bench.feed_lock();
        let signal = feed.live.now();
        let strip = Strip::new(signal.timeline.end(), 10.0 * 48_000.0, 900);
        let (columns, missing) = signal.columns(Projection::Stereo, layer, &strip);
        let ring = signal.ring(Projection::Stereo, layer).lock().unwrap();
        let columns = columns.iter().filter(|it| it.count > 0);
        let levels = columns.map(|it| dequantize(f32::from(ring.stored(it.first, 9))).round());
        let mut levels: Vec<_> = levels.collect();
        let count = levels.len();
        levels.dedup();
        let missing = missing.iter().filter(|it| **it).count();
        (levels, count, ring.total(), missing)
    };
    bench.feed(later);
    let (main, low) = (read(&bench, Layer::Stft), read(&bench, Layer::Bass));
    assert_eq!(main.0, [-70.0]);
    assert_eq!(low.0, [-20.0]);
    assert_eq!((main.2, low.2), (934, 227));
    assert_eq!(bench.feed_lock().live.now().bins(), 1025);

    // Another size of the main analysis forgets its rows, and nothing else.
    let before = bench.feed_lock().live.now().timeline.end();
    let mut other = rows(1, 940..941, &[(Projection::Stereo, -50.0)]);
    if let EngineEvent::Spectrum(row) = &mut other[0] {
        row.fft_size = 4096;
        row.spectra[0].stft_db = vec![-50.0; 2049].into();
    }
    bench.feed(other);
    let (main, after) = (read(&bench, Layer::Stft), read(&bench, Layer::Bass));
    assert_eq!((main.0, main.1 < 4), (vec![-50.0], true));
    assert_eq!((after.0, after.2), (low.0, low.2));
    assert!(after.1 + 5 >= low.1, "{} {}", after.1, low.1);
    let feed = bench.feed_lock();
    let timeline = &feed.live.now().timeline;
    assert!(timeline.end() > before, "time goes on");
    let early = Place::At(match timeline.find(moment(1, 48_000)) {
        Place::At(at) => at,
        other => panic!("{other:?}"),
    });
    let Place::At(early) = early else {
        unreachable!()
    };
    assert_eq!(timeline.gap_at(early), Some(Gap::Forgotten));
    assert!(timeline.row_at(early).is_none());
    drop(feed);

    // What is no row of the bass leaves everything as it is.
    for change in [
        |row: &mut SpectrumRow| row.hop = 512,
        |row: &mut SpectrumRow| row.spectra[0].stft_db = vec![0.0; 1025].into(),
    ] {
        let mut wrong = row(1, 600_000, &[(Projection::Stereo, 0.0)]);
        change(&mut wrong);
        bench.feed(vec![EngineEvent::Spectrum(wrong)]);
        assert_eq!(read(&bench, Layer::Bass).2, low.2);
    }

    // Neither does a rate that its source does not have.
    let mut wrong = row(1, 700_000, &[(Projection::Stereo, 0.0)]);
    wrong.sample_rate = 96_000;
    wrong.spectra[0].stft_db = vec![0.0; bass_bins(96_000)].into();
    bench.feed(vec![EngineEvent::Spectrum(wrong)]);
    assert_eq!(read(&bench, Layer::Bass).2, low.2);
    assert_eq!(read(&bench, Layer::Bass).0, [-20.0]);

    // Another rate starts all of it over.
    let mut start = named("Fast", 2, Channels::Stereo);
    if let EngineEvent::Status(klangbild_core::Status::Running { format, .. }) = &mut start {
        format.sample_rate = 96_000;
    }
    bench.feed(vec![start]);
    let mut fast = row(2, 900_000, &[(Projection::Stereo, -33.0)]);
    fast.sample_rate = 96_000;
    fast.spectra[0].stft_db = vec![-33.0; bass_bins(96_000)].into();
    bench.feed(vec![EngineEvent::Spectrum(fast)]);
    assert_eq!(read(&bench, Layer::Bass).2, 1);
    assert_eq!(read(&bench, Layer::Stft).2, 0);
    let feed = bench.feed_lock();
    assert_eq!(feed.live.now().sample_rate(), 96_000);
    let ring = feed.live.now().ring(Projection::Stereo, Layer::Bass);
    assert_eq!(ring.lock().unwrap().bins(), 52);
}

#[test]
fn a_panel_opened_later_says_what_it_does_not_have() {
    for held in [false, true] {
        let mut bench = Bench::new("bass-late");
        bench.arrange(alone(tabs("spectrogram")));
        bench.pass(MAIN, Vec::new());
        bench.feed(vec![named("Deck", 1, Channels::Stereo)]);
        let stereo = [(Projection::Stereo, -20.0)];
        bench.feed(rows(1, 0..940, &stereo));
        if held {
            bench.act(Action::Freeze);
        }
        bench.arrange(alone(tabs("bass")));
        bench.pass(MAIN, Vec::new());
        let kinds = |bench: &Bench| {
            let feed = bench.feed_lock();
            let signal = feed.live.view();
            let strip = Strip::new(signal.timeline.end(), 480_000.0, 4800);
            let columns = signal.timeline.columns(Series::Bass, &strip);
            let count = |gap| {
                columns
                    .iter()
                    .filter(|it| it.count == 0 && it.gap() == gap)
                    .count()
            };
            let rows = columns.iter().filter(|it| it.count > 0).count();
            [Some(Gap::Unanalysed), Some(Gap::Pending), Some(Gap::Lost)]
                .map(count)
                .into_iter()
                .chain([rows])
                .collect::<Vec<_>>()
        };
        let [missing, pending, lost, rows_there] = kinds(&bench)[..] else {
            unreachable!()
        };
        assert_eq!((lost, rows_there), (0, 0));
        // A held picture never gets any.
        assert_eq!(pending > 0, !held, "{pending}");
        assert!(
            (missing + pending).abs_diff(4800) < 25,
            "{missing} {pending}"
        );
        assert!(
            pending < 120,
            "about half a window and half a row: {pending}"
        );
        let (shapes, _) = bench.pass(MAIN, Vec::new());
        assert!(
            texts(&shapes).contains(&"Bass was not analysed"),
            "{:?}",
            texts(&shapes)
        );
        if held {
            continue;
        }
        // The first row is about half a window after the start, and nothing before it was a loss.
        let begin = 939 * 512 + 2048;
        for index in 940..=970 {
            bench.feed(rows(1, index..index + 1, &stereo));
            let heard = 1024 + index * 512 + 1024;
            let ready = (heard as i64 - begin as i64 - 2 * HALF as i64).div_euclid(HOP as i64) + 1;
            let now = kinds(&bench);
            assert_eq!(now[2], 0);
            assert!(ready <= 0, "the test stops before the first one");
            assert!(now[1] > 60 && now[1] < 120, "{now:?}");
        }
        let start = begin + HALF;
        for index in 0..20 {
            bench.feed(vec![EngineEvent::Spectrum(row(
                1,
                start + index * HOP,
                &stereo,
            ))]);
        }
        let now = kinds(&bench);
        assert_eq!(now[2], 0, "{now:?}");
        assert!((now[3] as f64 - 20.0 * 20.48).abs() < 3.0, "{now:?}");
        // Right after a row its successor and the rest of the window are missing.
        assert!(
            (now[1] as f64 - (HALF - HOP / 2) as f64 / 100.0).abs() < 3.0,
            "{now:?}"
        );
    }
}

#[test]
fn a_long_run_keeps_the_same_time_as_the_others_in_bounded_memory() {
    let mut bench = Bench::new("bass-long");
    let all =
        ["stereo", "left", "right", "mid", "side"].map(|it| channel("bass", it)["tabs"][0].clone());
    let bottom = json!({ "tabs": all, "active": 0 });
    bench.arrange(alone(split("column", tabs("spectrogram"), bottom)));
    bench.pass(MAIN, Vec::new());
    bench.feed(vec![named("Deck", 1, Channels::Stereo)]);
    let five = Projection::ALL.map(|it| (it, -20.0));
    let one = bass_bins(48_000) * HISTORY * 2;
    let mut most = 0;
    for part in 0..90u64 {
        // One bass row for every four others.
        bench.feed(rows(
            1,
            part * 100..part * 100 + 100,
            &[(Projection::Stereo, -60.0)],
        ));
        let low = (part * 25).saturating_sub(7)..((part + 1) * 25).saturating_sub(7);
        bench.feed(bass(1, low, &five));
        let feed = bench.feed_lock();
        most = most.max(memory(&feed.live, Series::Bass));
        let signal = feed.live.now();
        let timeline = &signal.timeline;
        let (end, oldest) = (timeline.end(), timeline.oldest() as f64);
        let strip = Strip::new(end, 41.5 * 48_000.0, 830);
        let (columns, _) = signal.columns(Projection::Side, Layer::Bass, &strip);
        for (x, column) in columns.iter().enumerate() {
            let samples = strip.samples(x);
            // A row that is only partly kept is still there.
            let is_kept = timeline.forgotten().is_some() && samples.end as f64 > oldest;
            assert!(
                !is_kept || !column.has(Gap::Unanalysed),
                "{part} {x} {column:?}"
            );
            let inside = samples.start as f64 > oldest && (samples.end as f64) < end - 9300.0;
            // It is there from the same place on, without a gap where the oldest ones went.
            if inside && samples.start as u64 > HALF {
                assert!(column.count > 0, "{part} {x} {column:?}");
                assert_eq!(column.gap(), None, "{part} {x}");
            } else if (samples.end as f64) < oldest {
                assert_eq!(
                    (column.count, column.gap()),
                    (0, timeline.forgotten().map(|_| Gap::Forgotten))
                );
            }
        }
    }
    let feed = bench.feed_lock();
    let kept = feed.live.now().timeline.end() - feed.live.now().timeline.oldest() as f64;
    assert!((kept / 48_000.0 - 40.96).abs() < 0.1, "{kept}");
    assert!(most <= 5 * one, "{most}");
    assert!(one < 900_000, "less than a megabyte for each channel");
}

#[test]
fn it_shares_the_cursor_with_all_others_in_both_directions() {
    let mut bench = Bench::new("bass-cursor");
    let graph = json!({ "tabs": [{ "kind": "spectrum" }], "active": 0 });
    let pictures = split("column", tabs("spectrogram"), tabs("bass"));
    bench.arrange(json!({ "windows": [
        { "number": 1, "root": pictures },
        { "number": 2, "root": graph },
    ] }));
    bench.pass(MAIN, Vec::new());
    bench.feed(vec![named("Deck", 1, Channels::Stereo)]);
    // The same steady tone.
    bench.feed(both(1, 10, -23.0, -23.0));
    bench.act(Action::Freeze);
    bench.rest();
    let (shapes, _) = bench.pass(MAIN, Vec::new());
    let areas = [0, 1].map(|index| picture(&shapes, index));
    assert_eq!(areas[0].x_range(), areas[1].x_range(), "the same edges");
    let hz = |area: Rect, y: f32, [low, high]: [f32; 2]| {
        low * (high / low).powf((area.bottom() - y) / area.height())
    };
    let ranges = [[30.0, 20_000.0], [20.0, 300.0]];
    for (from, to) in [(1, 0), (0, 1)] {
        for (x, y) in [(0.3, 0.5), (0.62, 0.7), (0.9, 0.2)] {
            // Something that both show.
            let y = if from == 0 {
                areas[0].bottom() - (0.02 + y * 0.3) * areas[0].height()
            } else {
                areas[1].top() + y * areas[1].height()
            };
            let pointer = pos2(areas[from].left() + x * areas[from].width(), y);
            bench.pass(MAIN, vec![Event::PointerMoved(pointer)]);
            let (shapes, _) = bench.pass(MAIN, Vec::new());
            let read = said(&shapes);
            assert!((number_in(&read[1]) + 23.0).abs() < 0.06, "{read:?}");
            let (vertical, horizontal) = lines(&shapes, areas[to]);
            assert!((vertical[0] - pointer.x).abs() <= 1.0, "the same column");
            let wanted = hz(areas[from], pointer.y, ranges[from]);
            if (ranges[to][0]..=ranges[to][1]).contains(&wanted) {
                let marked = hz(areas[to], horizontal[0], ranges[to]);
                assert!((marked / wanted - 1.0).abs() < 0.02, "{marked} {wanted}");
            }
            // The graph is of that moment, from the main series, with this frequency.
            let (second, _) = bench.pass(2, Vec::new());
            let shown = texts(&second);
            assert!(shown.contains(&"Moment"), "{shown:?}");
            assert!(bench.app.cursor.unwrap().hz.is_some());
        }
    }
    // The other one reads the same level at the same moment.
    let ids = [0, 1].map(|index| panel(&bench, MAIN, index));
    let mut levels = Vec::new();
    for id in ids {
        put(&mut bench, id, moment(1, 240_000), 100.0);
        bench.pass(MAIN, Vec::new());
        let (shapes, _) = bench.pass(MAIN, Vec::new());
        let read = said(&shapes);
        levels.push((read[1].clone(), read.last().unwrap().clone()));
    }
    assert_eq!(levels[0], levels[1]);
}

#[test]
fn the_arrows_step_from_row_to_row_and_over_gaps() {
    let mut bench = Bench::new("bass-arrows");
    let root = json!({ "tabs": [{ "kind": "bass", "settings": { "seconds": 2.0 } }], "active": 0 });
    bench.arrange(alone(root));
    bench.pass(MAIN, Vec::new());
    let id = panel(&bench, MAIN, 0);
    bench.app.workspace.focus(MAIN, id);
    bench.feed(vec![named("Deck", 1, Channels::Stereo)]);
    let stereo = [(Projection::Stereo, -20.0)];
    bench.feed(bass(1, 0..60, &stereo));
    // Lost: 5000 samples, and all that is needed for the next one.
    let after = HALF + 59 * HOP + 2 * HALF + 5000;
    for index in 0..10 {
        let mut row = row(1, after + index * HOP, &stereo);
        row.gap_before = index == 0;
        bench.feed(vec![EngineEvent::Spectrum(row)]);
    }
    bench.act(Action::Freeze);
    put(&mut bench, id, moment(1, after + 9 * HOP), 100.0);
    let mut seen = vec![after + 9 * HOP];
    for _ in 0..25 {
        bench.pass(MAIN, press(Key::ArrowLeft));
        seen.push(bench.app.cursor.unwrap().moment.unwrap().frame);
    }
    let down = (0..10).rev().map(|it| after + it * HOP);
    let expected: Vec<_> = down
        .chain((44..60).rev().map(|it| HALF + it * HOP))
        .collect();
    assert_eq!(seen, expected);
    let before = bench.app.cursor.unwrap().hz.unwrap()[0];
    bench.pass(MAIN, press(Key::ArrowUp));
    let after = bench.app.cursor.unwrap().hz.unwrap()[0];
    assert!(after > before && after < before * 1.05);
}

#[test]
fn it_tells_the_price_of_its_detail_from_the_real_rate() {
    for (rate, late, blur, step) in [
        (44_100, "0.19 s", "0.37 s", "2.7 Hz"),
        (48_000, "0.17 s", "0.34 s", "2.9 Hz"),
        (96_000, "0.09 s", "0.17 s", "5.9 Hz"),
        (192_000, "0.04 s", "0.09 s", "11.7 Hz"),
    ] {
        for headers in [Headers::Shown, Headers::Hidden] {
            let mut bench = Bench::new("bass-price");
            bench.ctx.enable_accesskit();
            bench.app.document.settings.appearance.headers = headers;
            bench.arrange(alone(tabs("bass")));
            bench.pass(MAIN, Vec::new());
            let mut start = named("Deck", 1, Channels::Stereo);
            if let EngineEvent::Status(klangbild_core::Status::Running { format, .. }) = &mut start
            {
                format.sample_rate = rate;
            }
            bench.feed(vec![start]);
            for index in 0..40 {
                let mut row = row(1, HALF + index * HOP, &[(Projection::Stereo, -20.0)]);
                row.sample_rate = rate;
                row.spectra[0].stft_db = vec![-20.0; bass_bins(rate)].into();
                bench.feed(vec![EngineEvent::Spectrum(row)]);
            }
            let (shapes, _) = bench.pass(MAIN, Vec::new());
            let short = format!("{late} behind input, {blur} window");
            assert!(
                texts(&shapes).contains(&short.as_str()),
                "{:?}",
                texts(&shapes)
            );
            let told = bench
                .spoken
                .iter()
                .find(|it| it.0.starts_with("Bass: "))
                .unwrap();
            assert!(told.0.ends_with(&short), "{told:?}");
            let id = panel(&bench, MAIN, 0);
            bench.app.workspace.focus(MAIN, id);
            bench.act(Action::PanelOptions);
            let mut all = String::new();
            for _ in 0..4 {
                let (shapes, _) = bench.pass(MAIN, Vec::new());
                all = texts(&shapes).join(" ").replace('\n', " ");
                all += &bench
                    .spoken
                    .iter()
                    .map(|it| format!("{} {}", it.0, it.1))
                    .collect::<String>();
            }
            assert!(
                all.contains(step) && all.contains(late) && all.contains(blur),
                "{step} {all}"
            );
            assert!(!all.contains("FFT size"), "it has none to choose");
        }
    }
}

#[test]
fn what_is_missing_at_the_right_edge_is_named_when_there_is_room() {
    for frozen in [false, true] {
        let mut bench = Bench::new("bass-pending");
        let root =
            json!({ "tabs": [{ "kind": "bass", "settings": { "seconds": 1.0 } }], "active": 0 });
        bench.arrange(alone(root));
        bench.pass(MAIN, Vec::new());
        bench.feed(vec![named("Deck", 1, Channels::Stereo)]);
        bench.feed(both(1, 5, -60.0, -20.0));
        if frozen {
            bench.act(Action::Freeze);
        }
        for _ in 0..80 {
            bench.pass(MAIN, Vec::new());
        }
        let (shapes, _) = bench.pass(MAIN, Vec::new());
        let shown = texts(&shapes);
        let missing = if frozen {
            "not analysed before the freeze"
        } else {
            "not analysed yet"
        };
        assert!(shown.contains(&missing), "{frozen}: {shown:?}");
        assert!(
            !shown
                .iter()
                .any(|it| it.contains("gap") || it.contains("was not")),
            "{shown:?}"
        );
        let area = picture(&shapes, 0);
        let to = pos2(area.right() - 3.0, area.center().y);
        bench.pass(MAIN, vec![Event::PointerMoved(to)]);
        let (shapes, _) = bench.pass(MAIN, Vec::new());
        assert_eq!(said(&shapes)[1], missing);
    }
}

#[test]
fn channels_sources_and_mono_follow_the_same_rules() {
    use Projection::{Side, Stereo};
    let mut bench = Bench::new("bass-channels");
    bench.ctx.enable_accesskit();
    bench.arrange(alone(channel("bass", "side")));
    bench.pass(MAIN, Vec::new());
    assert_eq!(bench.feed_lock().observed().unwrap().bass, [Side]);
    assert_eq!(bench.feed_lock().observed().unwrap().spectra, []);
    let id = panel(&bench, MAIN, 0);
    bench.app.workspace.focus(MAIN, id);
    bench.feed(vec![named("Mic", 1, Channels::Mono)]);
    bench.feed(bass(1, 0..60, &[(Stereo, -12.0)]));
    let title = |bench: &mut Bench| {
        bench.pass(MAIN, Vec::new());
        let (shapes, _) = bench.pass(MAIN, Vec::new());
        let texts = texts(&shapes).into_iter().map(str::to_owned);
        texts.collect::<Vec<_>>()
    };
    assert!(title(&mut bench).contains(&"Mono \u{b7} Bass".to_owned()));
    bench.feed(vec![named("Deck", 2, Channels::Stereo)]);
    bench.feed(bass(2, 0..60, &[(Side, -40.0), (Stereo, -9.0)]));
    bench.act(Action::Freeze);
    assert!(title(&mut bench).contains(&"Side, Mono \u{b7} Bass".to_owned()));
    // Mono audio belongs to every choice, and each reading is of its own source.
    for (choice, second) in [("side", Some("Side")), ("stereo", None)] {
        let mode = if second.is_some() {
            crate::settings::ChannelMode::Side
        } else {
            crate::settings::ChannelMode::Stereo
        };
        bench.act(Action::Channel(mode));
        for (epoch, level, source) in [
            (1, -12.0, Some("from Mic")),
            (2, if second.is_some() { -40.0 } else { -9.0 }, None),
        ] {
            put(&mut bench, id, moment(epoch, HALF + 30 * HOP), 100.0);
            bench.pass(MAIN, Vec::new());
            let (shapes, _) = bench.pass(MAIN, Vec::new());
            let text = texts(&shapes).join("|").replace('\u{a0}', " ");
            assert!(
                text.contains(&format!("\u{2212}{:.1} dBFS", -level)),
                "{choice} {epoch} {text}"
            );
            if let Some(source) = source {
                assert!(text.contains(source), "{text}");
            }
            let value = bench
                .spoken
                .iter()
                .find(|it| it.1.contains("dBFS"))
                .unwrap();
            let name = if epoch == 1 {
                second.map(|_| "Mono")
            } else {
                second
            };
            assert!(value.1.starts_with(name.unwrap_or("between ")), "{value:?}");
        }
        bench.act(Action::HideCursor);
    }
    // A channel that nobody had asked for.
    bench.act(Action::Freeze);
    bench.act(Action::Channel(crate::settings::ChannelMode::Mid));
    bench.feed(rows(2, 0..400, &[(Stereo, -9.0)]));
    let shown = title(&mut bench);
    assert!(
        shown.contains(&"Bass (mid) was not analysed".to_owned()),
        "{shown:?}"
    );
}

#[test]
fn a_hidden_panel_keeps_its_history_and_causes_no_drawing() {
    let mut bench = Bench::new("bass-hidden");
    let mut group = tabs("meters");
    group["tabs"]
        .as_array_mut()
        .unwrap()
        .push(tabs("bass")["tabs"][0].clone());
    bench.arrange(json!({ "windows": [
        { "number": 1, "root": tabs("audit") },
        { "number": 2, "root": group },
        { "number": 3, "root": tabs("bass") },
    ] }));
    for window in [1, 2, 3] {
        bench.pass(window, Vec::new());
    }
    bench.feed(vec![named("Deck", 1, Channels::Stereo)]);
    bench.rest();
    bench.feed(bass(1, 0..100, &[(Projection::Stereo, -20.0)]));
    // One that is on screen is drawn again for its own rows, and not for the others.
    let own = crate::panels::parts(&View::new(Kind::Bass), crate::settings::Trigger::Auto);
    assert_eq!(own, crate::live::Parts::BASS);
    let hidden = panel(&bench, 2, 1);
    bench.app.workspace.focus(2, hidden);
    let (shapes, _) = bench.pass(2, Vec::new());
    let shown = texts(&shapes).join(" ");
    assert!(!shown.contains("not analysed"), "{shown}");
    let demand = bench.feed_lock().observed().unwrap().clone();
    assert_eq!(
        (demand.spectra, demand.bass),
        (vec![], vec![Projection::Stereo])
    );
    // Without any there is nothing to compute.
    bench.arrange(alone(tabs("spectrogram")));
    bench.pass(MAIN, Vec::new());
    assert_eq!(bench.feed_lock().observed().unwrap().bass, []);
}

#[test]
fn settings_are_saved_only_where_they_differ() {
    let usual = View::new(Kind::Bass);
    assert_eq!(
        serde_json::to_value(&usual).unwrap(),
        json!({ "kind": "bass", "settings": {} })
    );
    let mut issues = Vec::new();
    let read = |settings: Value, issues: &mut Vec<String>| -> Bass {
        crate::lenient::read(&settings, issues)
    };
    assert_eq!(read(json!({}), &mut issues), Bass::default());
    let changed = json!({ "scale": "linear", "max_hz": 150.0, "channel": "mid", "seconds": 4.0 });
    let bass = read(changed.clone(), &mut issues);
    assert_eq!(
        (bass.0.min_hz, bass.0.max_hz, bass.0.seconds),
        (20.0, 150.0, 4.0)
    );
    assert_eq!(serde_json::to_value(&bass).unwrap(), changed);
    assert!(issues.is_empty());
    // One bad value falls back alone.
    let bad = json!({ "max_hz": 900.0, "min_hz": 5.0, "grid": true, "min_db": "loud" });
    let bass = read(bad, &mut issues);
    assert!(bass.0.grid);
    assert_eq!(
        bass.0,
        crate::settings::Spectrum {
            grid: true,
            ..Bass::default().0
        }
    );
    assert_eq!(issues, ["max_hz", "min_db", "min_hz"]);
    assert_eq!(
        [Bass::default().0.min_hz, Bass::default().0.max_hz],
        [20.0, 300.0]
    );
}

#[test]
fn it_is_easy_to_find() {
    let add = |it: &&crate::action::Entry| it.action == Action::Add(Kind::Bass);
    let entry = ACTIONS.iter().find(add).unwrap();
    for wanted in ["bass", "add bass", "sub", "kick", "low", "sidechain"] {
        assert!(entry.score(wanted, "", "").is_some(), "{wanted}");
    }
    let mut bench = Bench::new("bass-add");
    bench.act(Action::Add(Kind::Bass));
    bench.pass(MAIN, Vec::new());
    assert!(!bench.feed_lock().observed().unwrap().bass.is_empty());
    bench.act(Action::Undo);
    bench.pass(MAIN, Vec::new());
    assert!(bench.feed_lock().observed().unwrap().bass.is_empty());
}

#[test]
fn it_is_usable_at_every_size_and_with_every_header() {
    for headers in [Headers::Shown, Headers::Hover, Headers::Hidden] {
        for (width, height) in [
            (40.0, 30.0),
            (85.0, 60.0),
            (145.0, 90.0),
            (240.0, 111.0),
            (600.0, 80.0),
            (300.0, 700.0),
        ] {
            let mut bench = Bench::new("bass-small");
            bench.scale = 1.25;
            bench.app.document.settings.appearance.headers = headers;
            bench.arrange(json!({ "windows": [
                { "number": 1, "root": tabs("audit") },
                { "number": 2, "root": tabs("bass") },
            ] }));
            bench.pass(2, Vec::new());
            bench.feed(signal());
            bench.feed(bass(1, 0..140, &[(Projection::Stereo, -20.0)]));
            bench.act(Action::Freeze);
            bench.size = Some(vec2(width, height));
            let id = panel(&bench, 2, 0);
            put(&mut bench, id, moment(1, HALF + 100 * HOP), 100.0);
            bench.app.cursor.as_mut().unwrap().window = 2;
            bench.pass(2, Vec::new());
            let (shapes, _) = bench.pass(2, Vec::new());
            let window = Rect::from_min_size(Pos2::ZERO, vec2(width, height));
            for shape in shapes
                .iter()
                .filter(|it| matches!(it.shape, Shape::Text(_)))
            {
                let Shape::Text(text) = &shape.shape else {
                    unreachable!()
                };
                let seen = shape.clip_rect.intersect(window);
                if text.galley.text().contains("dBFS") && height >= 80.0 && width >= 145.0 {
                    assert!(
                        seen.expand(0.5).contains_rect(text.visual_bounding_rect()),
                        "{headers:?} {width} {height}"
                    );
                }
            }
            // The keyboard still reads a level.
            if height >= 80.0 && width >= 145.0 {
                assert!(
                    texts(&shapes).iter().any(|it| it.contains("dBFS")),
                    "{headers:?} {width} {height}"
                );
            }
        }
    }
}

#[test]
#[ignore = "a measurement"]
fn how_much_a_bass_view_costs() {
    for count in [0, 1, 5] {
        for held in [false, true] {
            let mut bench = Bench::new("bass-cost");
            let names = ["stereo", "left", "right", "mid", "side"];
            let mut views = names.iter().take(count).map(|name| channel("bass", name));
            let first = views.next().unwrap_or_else(|| tabs("audit"));
            let root = views.fold(first, |all, view| split("column", all, view));
            bench.arrange(alone(root));
            bench.size = Some(vec2(1920.0, 1080.0));
            bench.pass(MAIN, Vec::new());
            bench.feed(vec![named("Deck", 1, Channels::Stereo)]);
            let five = Projection::ALL.map(|it| (it, -20.0));
            let next = |index: u64| {
                let mut events = rows(1, index * 4..index * 4 + 4, &[]);
                events.extend(bass(1, index..index + 1, &five[..count]));
                events
            };
            (0..1000).for_each(|index| bench.feed(next(index)));
            if held {
                bench.act(Action::Freeze);
            }
            bench.rest();
            let mut times = Vec::new();
            for index in 1000..1300 {
                bench.feed(next(index));
                let start = std::time::Instant::now();
                let (shapes, _) = bench.pass(MAIN, Vec::new());
                std::hint::black_box(bench.ctx.tessellate(shapes, 1.0));
                times.push(start.elapsed().as_secs_f64() * 1000.0);
            }
            times.sort_by(f64::total_cmp);
            println!(
                "{count} views, {}: {:.2} ms, 99 % below {:.2} ms, {} kB",
                if held { "held" } else { "live" },
                times[150],
                times[297],
                memory(&bench.feed_lock().live, Series::Bass) / 1000,
            );
        }
    }
}

/// What the engine sends for `frames` while its main size is `size`, which was set at the first of
/// them: `main` for the spectra, and a waveform and a bass if they are asked for.
fn engine(
    frames: std::ops::Range<u64>,
    size: usize,
    main: &[(Projection, f32)],
    [wave, low]: [bool; 2],
) -> Vec<EngineEvent> {
    let mut events = Vec::new();
    let (first, size) = (frames.start, size as u64);
    for end in (first + size..=frames.end).step_by(512) {
        let mut row = crate::live::tests::row_of(1, end - size / 2, main);
        row.fft_size = size as usize;
        for spectrum in &mut row.spectra {
            spectrum.stft_db = vec![main[0].1; size as usize / 2 + 1].into();
        }
        events.push((end, EngineEvent::Spectrum(row)));
    }
    if low {
        for end in (2 * HALF..=frames.end)
            .step_by(BASS_HOP)
            .filter(|end| *end > first)
        {
            let row = row(1, end - HALF, &[(Projection::Stereo, -20.0)]);
            events.push((end, EngineEvent::Spectrum(row)));
        }
    }
    if wave {
        let blocks = steady(1, frames.clone(), levels([0.5; 4], -9.0));
        let ends = (first + 512..=frames.end).step_by(512);
        events.extend(ends.zip(blocks));
    }
    events.sort_by_key(|(end, _)| *end);
    events.into_iter().map(|(_, event)| event).collect()
}

#[test]
fn nothing_is_ever_later_than_the_audio_that_arrived() {
    const END: u64 = 102_400;
    let stereo = [(Projection::Stereo, -30.0)];
    for (name, wave, low) in [
        ("wave", true, false),
        ("bass", false, true),
        ("both", true, true),
    ] {
        for (old, new) in [
            (None, 1024),
            (None, 2048),
            (None, 8192),
            (Some(8192), 1024),
            (Some(8192), 2048),
            (Some(1024), 8192),
            (Some(2048), 4096),
        ] {
            let case = format!("{name}, {old:?} to {new}");
            let mut bench = Bench::new("clock");
            bench.arrange(alone(tabs("spectrogram")));
            bench.pass(MAIN, Vec::new());
            bench.feed(vec![named("Deck", 1, Channels::Stereo)]);
            let start = old.map_or(0, |old| {
                bench.feed(engine(0..51_200, old, &stereo, [wave, low]));
                51_200
            });
            // Nobody asks for a spectrum any more, and the rows go on without any.
            let only = |kind: &str| alone(tabs(kind));
            bench.arrange(match (wave, low) {
                (true, true) => alone(split("column", tabs("waveform"), tabs("bass"))),
                (true, _) => only("waveform"),
                _ => only("bass"),
            });
            bench.pass(MAIN, Vec::new());
            assert_eq!(bench.feed_lock().observed().unwrap().spectra, []);
            for from in (start..END).step_by(5120) {
                bench.feed(engine(start..from + 5120, new, &[], [wave, low]));
                let feed = bench.feed_lock();
                let end = feed.live.now().timeline.end();
                assert!(end <= (from + 5120) as f64, "{case}: {end}");
            }
            bench.act(Action::Freeze);
            {
                let feed = bench.feed_lock();
                let signal = feed.live.view();
                let timeline = &signal.timeline;
                assert_eq!(
                    (timeline.end(), signal.edge),
                    (END as f64, END as f64),
                    "{case}"
                );
                assert_eq!(signal.fft_size(Layer::Stft), new, "{case}");
                let last = timeline.moment(timeline.end()).unwrap();
                assert_eq!(last, moment(1, END), "{case}");
                assert_eq!(timeline.moment(timeline.end() + 1.0), None, "{case}");
                assert_eq!(timeline.find(moment(1, END + 1)), Place::Later, "{case}");
                let age = super::history::Age::new(&feed.live, true, 43_008.0).unwrap();
                assert_eq!(age.text(), "\u{2212}1.24 s", "{case}");
            }
            // It says so to the pointer as well.
            let id = panel(&bench, MAIN, 0);
            put(&mut bench, id, moment(1, 43_008), 100.0);
            bench.pass(MAIN, Vec::new());
            let (shapes, _) = bench.pass(MAIN, Vec::new());
            let shown = texts(&shapes).join("|").replace('\u{a0}', " ");
            assert!(shown.contains("\u{2212}1.24 s"), "{case}: {shown}");
            bench.act(Action::HideCursor);
            bench.act(Action::Freeze);

            // Views of the main series that are opened now have the size of the rows.
            let graph = json!({ "tabs": [{ "kind": "spectrum" }], "active": 0 });
            bench.arrange(alone(split("column", tabs("spectrogram"), graph)));
            bench.pass(MAIN, Vec::new());
            let all = engine(start..END + 20_480, new, &stereo, [false, false]);
            let is_new = |event: &EngineEvent| {
                matches!(event, EngineEvent::Spectrum(row)
                    if row.centre.frame + new as u64 / 2 > END)
            };
            bench.feed(all.into_iter().filter(is_new).collect());
            let feed = bench.feed_lock();
            let signal = feed.live.now();
            assert_eq!(signal.timeline.end(), (END + 20_480) as f64, "{case}");
            assert_eq!(signal.bins(), new / 2 + 1, "{case}");
            let slice = signal.slice(Projection::Stereo, signal.row_now().unwrap());
            let levels = slice.ok().unwrap().levels(&(5..6));
            assert!((levels[0] + 30.0).abs() < 0.01, "{case}");
        }
    }
}

#[test]
fn a_row_with_other_bins_than_its_size_has_is_not_taken() {
    let mut bench = Bench::new("clock-odd");
    bench.arrange(alone(tabs("spectrogram")));
    bench.pass(MAIN, Vec::new());
    bench.feed(vec![named("Deck", 1, Channels::Stereo)]);
    bench.feed(rows(1, 0..20, &[(Projection::Stereo, -30.0)]));
    let mut events = rows(1, 20..21, &[(Projection::Stereo, -30.0)]);
    if let EngineEvent::Spectrum(row) = &mut events[0] {
        row.fft_size = 8192;
    }
    bench.feed(events);
    let feed = bench.feed_lock();
    let signal = feed.live.now();
    assert_eq!((signal.fft_size(Layer::Stft), signal.bins()), (2048, 1025));
    assert_eq!(signal.timeline.end(), 2048.0 + 19.0 * 512.0);
    assert_eq!(signal.timeline.total(Series::Main), 20);
}

/// The main rows or the bass of a source with another rate, whose level rises with the frequency.
fn rising(kind: &str, rate: u32, count: u64) -> Vec<EngineEvent> {
    let mut start = named("Deck", 1, Channels::Stereo);
    if let EngineEvent::Status(klangbild_core::Status::Running { format, .. }) = &mut start {
        format.sample_rate = rate;
    }
    let row = |index: u64| {
        let mut row = match kind {
            "bass" => row(1, HALF + index * HOP, &[(Projection::Stereo, 0.0)]),
            "blend" => crate::live::tests::row_of(1, 1024 + index * 512, &pair(0.0, 0.0)),
            _ => crate::live::tests::row_of(1, 1024 + index * 512, &[(Projection::Stereo, 0.0)]),
        };
        row.sample_rate = rate;
        let bins = if kind == "bass" {
            bass_bins(rate)
        } else {
            1025
        };
        let step = rate as f32 / row.fft_size as f32;
        let level = |bin| rises(kind, bin as f32 * step);
        for spectrum in &mut row.spectra {
            spectrum.stft_db = (0..bins).map(level).collect();
        }
        EngineEvent::Spectrum(row)
    };
    std::iter::once(start).chain((0..count).map(row)).collect()
}

fn rises(kind: &str, hz: f32) -> f32 {
    // The bass has so few bins at high rates that only a straight line is right between them.
    match kind {
        "bass" => -100.0 + 0.3 * hz,
        _ => -100.0 + 90.0 * (hz / 96_000.0).sqrt(),
    }
}

#[test]
fn the_range_that_is_set_is_the_one_that_is_shown() {
    use crate::axis::FrequencyAxis;
    let mut checked = 0;
    for kind in ["spectrogram", "blend", "bass", "mel", "graph"] {
        let ranges: &[[f32; 2]] = match kind {
            "bass" => &[
                [20.0, 300.0],
                [180.0, 300.0],
                [190.0, 300.0],
                [200.0, 300.0],
                [10.0, 15.0],
                [66.0, 99.0],
                [133.3, 199.95],
            ],
            _ => &[
                [30.0, 20_000.0],
                [200.0, 300.0],
                [2500.0, 4000.0],
                [2666.0, 4000.0],
                [13_333.0, 20_000.0],
                [10_000.0, 48_000.0],
                [30_000.0, 90_000.0],
                [20.0, 30.0],
            ],
        };
        for rate in [8_000, 11_025, 48_000, 192_000] {
            let name = match kind {
                "graph" => "spectrum",
                "blend" => "spectrogram",
                kind => kind,
            };
            let mut bench = Bench::new("range");
            let blend = if kind == "blend" {
                json!({ "mid_side": true })
            } else {
                json!({})
            };
            bench.arrange(alone(tab(name, blend)));
            bench.pass(MAIN, Vec::new());
            let hop = if kind == "bass" { HOP } else { 512 };
            bench.feed(rising(kind, rate, u64::from(rate) * 5 / hop));
            bench.act(Action::Freeze);
            let id = panel(&bench, MAIN, 0);
            let point = |bench: &mut Bench, to: Pos2| {
                bench.pass(MAIN, vec![Event::PointerMoved(to)]);
                let (shapes, _) = bench.pass(MAIN, Vec::new());
                let hz = bench
                    .app
                    .cursor
                    .filter(|it| !it.by_key)
                    .and_then(|it| it.hz);
                (hz.map(|it| it[0]), said(&shapes))
            };
            // Where the picture is does not depend on its range.
            let across = kind == "graph";
            let at = |along: f32| {
                if across {
                    pos2(along, 300.0)
                } else {
                    pos2(640.0, along)
                }
            };
            let inside: Vec<_> = (0..1280)
                .map(|step| step as f32 + 0.5)
                .filter(|along| across || *along < 800.0)
                .filter(|along| point(&mut bench, at(*along)).0.is_some())
                .collect();
            let pixels = inside.len() as f32;
            assert!(pixels > 300.0, "{kind} {pixels}");
            for scale in ["log", "linear"] {
                for [min, max] in ranges {
                    let mut settings = json!({ "scale": scale, "min_hz": min, "max_hz": max });
                    if kind != "graph" {
                        settings["seconds"] = json!(4.0);
                    }
                    if kind == "blend" {
                        settings["mid_side"] = json!(true);
                    }
                    // As it comes from a file.
                    let mut issues = Vec::new();
                    let value = json!({ "kind": name, "settings": settings });
                    let view = View::parse(&value, &mut issues).unwrap();
                    assert!(issues.is_empty(), "{kind} {settings}: {issues:?}");
                    bench.app.workspace.panel_mut(id).unwrap().view = view;
                    bench.pass(MAIN, Vec::new());

                    let nyquist = rate as f32 / 2.0;
                    let [lowest, highest] = match kind {
                        "mel" => [20.0, nyquist.min(20_000.0)],
                        _ => [10.0, nyquist],
                    };
                    let top = max.min(highest);
                    let bottom = min.max(lowest);
                    // Only what cannot be shown is replaced.
                    let can_be = bottom * 1.5 <= top * 1.0001;
                    let bottom = if can_be { bottom } else { top / 1.5 };
                    let axis = match (kind, scale) {
                        ("mel", _) => FrequencyAxis::Mel {
                            min: bottom,
                            max: top,
                        },
                        (_, "log") => FrequencyAxis::Log {
                            min: bottom,
                            max: top,
                        },
                        _ => FrequencyAxis::Linear {
                            min: bottom,
                            max: top,
                        },
                    };
                    for (index, along) in inside.iter().enumerate() {
                        if index % 97 != 0 && index + 1 != inside.len() {
                            continue;
                        }
                        let (hz, read) = point(&mut bench, at(*along));
                        let place = (index as f32 + 0.5) / pixels;
                        let place = if across { place } else { 1.0 - place };
                        let shown = axis.position(hz.unwrap());
                        let case = format!("{kind} {scale} {min} to {max} at {rate}, {place}");
                        assert!(
                            (shown - place).abs() * pixels < 0.6,
                            "{case}: {hz:?} {read:?}"
                        );
                        // The picture has the same range as the pointer.
                        if ["spectrogram", "blend", "bass"].contains(&kind) {
                            let ends = [-1.0, 1.0].map(|it| axis.hz(place + it / pixels));
                            let last = (bass_bins(rate) - 1) as f32 * rate as f32 / 16_384.0;
                            let limit = if kind == "bass" { last } else { nyquist };
                            let [low, high] = ends.map(|hz| rises(kind, hz.clamp(0.0, limit)));
                            let level = read.iter().find(|it| it.contains("dBFS")).unwrap();
                            let level = number_in(level) as f32;
                            let bin = if kind == "bass" {
                                0.0
                            } else {
                                rate as f32 / 2048.0
                            };
                            let next = rises(kind, ends[1].min(limit) + bin) - high;
                            let slack = 0.12 + next;
                            assert!(
                                (low - slack..=high + slack).contains(&level),
                                "{case}: {read:?} {low} {high}"
                            );
                        }
                        checked += 1;
                    }
                }
            }
        }
    }
    assert!(checked > 1500, "{checked}");
}

#[test]
fn looking_at_the_options_changes_nothing() {
    for (kind, settings) in [
        (
            "spectrogram",
            json!({ "min_hz": 30_000.0, "max_hz": 90_000.0, "max_db": 20.0 }),
        ),
        ("spectrogram", json!({ "min_hz": 20.0, "max_hz": 50.0 })),
        (
            "spectrogram",
            json!({
                "mid_side": true, "channel": "right", "palette": "ember", "min_hz": 30_000.0,
                "max_hz": 90_000.0, "min_db": -110.0, "max_db": 20.0
            }),
        ),
        ("mel", json!({ "min_hz": 12_000.0, "max_hz": 48_000.0 })),
        ("bass", json!({ "min_hz": 30.0, "max_hz": 60.0 })),
        ("bass", json!({ "min_hz": 133.375, "max_hz": 200.0625 })),
        (
            "spectrum",
            json!({ "min_hz": 20.0, "max_hz": 60_000.0, "max_db": 20.0 }),
        ),
        (
            "spectrum",
            json!({ "min_hz": 15_000.0, "max_hz": 22_500.0 }),
        ),
    ] {
        let mut bench = Bench::new("range-options");
        let root = json!({ "tabs": [{ "kind": kind, "settings": settings }], "active": 0 });
        bench.arrange(alone(root));
        bench.pass(MAIN, Vec::new());
        bench.feed(signal());
        let id = panel(&bench, MAIN, 0);
        bench.app.workspace.focus(MAIN, id);
        let view = |bench: &mut Bench| {
            let view = &bench.app.workspace.panel_mut(id).unwrap().view;
            serde_json::to_value(view).unwrap()["settings"].clone()
        };
        let before = view(&mut bench);
        for (name, value) in settings.as_object().unwrap() {
            assert_eq!(before[name], *value, "{kind}");
        }
        bench.act(Action::PanelOptions);
        let mut shown = String::new();
        for _ in 0..4 {
            shown = texts(&bench.pass(MAIN, Vec::new()).0).join("|");
        }
        assert_eq!(view(&mut bench), before, "{kind}");
        // What the source cannot have is told.
        let is_whole = settings["max_hz"].as_f64().unwrap() <= 24_000.0;
        let end = if kind == "mel" {
            "to 20 kHz."
        } else {
            "to 24 kHz."
        };
        let note = shown.contains("At 48 kHz it shows ") && shown.contains(end);
        assert_eq!(note, !is_whole, "{kind} {settings}: {shown}");
    }
}

#[test]
fn beyond_the_last_bin_the_reading_names_that_bin() {
    for (rate, last) in [
        (48_000, "298.8 Hz"),
        (88_200, "296.1 Hz"),
        (176_400, "290.7 Hz"),
        (192_000, "293 Hz"),
    ] {
        for scale in ["linear", "log"] {
            let mut bench = Bench::new("bass-last-bin");
            let settings = json!({ "seconds": 4.0, "scale": scale });
            let root = json!({ "tabs": [{ "kind": "bass", "settings": settings }], "active": 0 });
            bench.arrange(alone(root));
            bench.pass(MAIN, Vec::new());
            bench.feed(rising("bass", rate, u64::from(rate) * 5 / HOP));
            bench.act(Action::Freeze);
            let (shapes, _) = bench.pass(MAIN, Vec::new());
            let plot = picture(&shapes, 0);
            let centre = (bass_bins(rate) - 1) as f32 * rate as f32 / 16_384.0;
            let mut seen = [0; 2];
            for pixel in 0..60 {
                let to = pos2(plot.center().x, plot.top() + pixel as f32 + 0.5);
                bench.pass(MAIN, vec![Event::PointerMoved(to)]);
                let read = said(&bench.pass(MAIN, Vec::new()).0);
                let hz = bench.app.cursor.unwrap().hz.unwrap()[0];
                // The bin itself is in one pixel, and all above that is beyond it.
                let hz_at = |pixel: f32| {
                    let up = 1.0 - pixel / plot.height();
                    if scale == "log" {
                        20.0 * 15f32.powf(up)
                    } else {
                        20.0 + 280.0 * up
                    }
                };
                assert!((hz_at(pixel as f32 + 0.5) - hz).abs() < 0.01);
                let is_beyond = hz_at(pixel as f32 + 1.0) > centre;
                let is_own = !is_beyond && hz_at(pixel as f32) >= centre;
                let name = format!("nearest bin {last}");
                assert_eq!(read[0] == name, is_beyond, "{rate} {scale} {hz}: {read:?}");
                assert_eq!(read[0] == last, is_own, "{rate} {scale} {hz}: {read:?}");
                if is_beyond || is_own {
                    let level = number_in(&read[1]) as f32;
                    assert!((level - rises("bass", centre)).abs() < 0.06, "{read:?}");
                }
                seen[usize::from(is_beyond)] += 1;
            }
            assert!(seen.iter().all(|it| *it > 0), "{rate} {scale} {seen:?}");
        }
    }
}

#[test]
fn a_frozen_picture_does_not_promise_that_more_will_come() {
    for (kind, word) in [
        ("bass", "not analysed"),
        ("spectrogram", "not analysed"),
        ("waveform", ""),
    ] {
        for frozen in [false, true] {
            let mut bench = Bench::new("bass-frozen-edge");
            bench.ctx.enable_accesskit();
            let settings = json!({ "seconds": 1.0 });
            let root = json!({ "tabs": [{ "kind": kind, "settings": settings }], "active": 0 });
            bench.arrange(alone(root));
            bench.pass(MAIN, Vec::new());
            bench.feed(vec![named("Deck", 1, Channels::Stereo)]);
            bench.feed(both(1, 5, -60.0, -20.0));
            bench.feed(vec![EngineEvent::Meters(klangbild_core::Meters {
                end: Stamp {
                    epoch: 1,
                    frame: 5 * 48_000 + 1000,
                },
                ..Default::default()
            })]);
            if frozen {
                bench.act(Action::Freeze);
            }
            for _ in 0..80 {
                bench.pass(MAIN, Vec::new());
            }
            let (shapes, _) = bench.pass(MAIN, Vec::new());
            let area = if kind == "waveform" {
                None
            } else {
                Some(picture(&shapes, 0))
            };
            let right = area.map_or(1229.0, |it| it.right());
            let to = pos2(right - 3.0, 400.0);
            bench.pass(MAIN, vec![Event::PointerMoved(to)]);
            let (again, _) = bench.pass(MAIN, Vec::new());
            let mut all: Vec<_> = texts(&shapes).into_iter().map(str::to_owned).collect();
            all.extend(texts(&again).into_iter().map(str::to_owned));
            all.extend(bench.spoken.iter().map(|it| it.1.clone()));
            let all = all.join("|").replace(['\u{a0}', '\n'], " ");
            assert!(all.contains(word), "{kind} {frozen}: {all}");
            assert_eq!(
                all.contains("not analysed yet"),
                !frozen && !word.is_empty(),
                "{kind} {all}"
            );
            let before = all.matches("not analysed before the freeze").count();
            let expected = match (kind, frozen) {
                // In the picture, at the pointer, and for screen readers.
                ("bass", true) => 3,
                ("spectrogram", true) => 2,
                _ => 0,
            };
            assert!(
                before >= expected && (before > 0) == (expected > 0),
                "{kind} {before}: {all}"
            );
        }
    }
}

#[test]
fn a_small_tile_still_tells_the_delay() {
    for (width, height, expected) in [
        (640.0, 300.0, Some("0.17 s behind input, 0.34 s window")),
        (320.0, 180.0, Some("0.17 s behind input, 0.34 s window")),
        (220.0, 150.0, Some("0.17 s behind input, 0.34 s window")),
        (180.0, 105.0, Some("0.17 s behind input")),
        (120.0, 90.0, Some("0.17 s behind input")),
        (100.0, 90.0, Some("0.17 s behind")),
        (70.0, 90.0, None),
        (180.0, 50.0, None),
    ] {
        let mut bench = Bench::new("bass-small-price");
        bench.app.document.settings.appearance.headers = Headers::Hidden;
        bench.arrange(json!({ "windows": [
            { "number": 1, "root": tabs("audit") },
            { "number": 2, "root": tabs("bass") },
        ] }));
        bench.pass(2, Vec::new());
        bench.feed(vec![named("Deck", 1, Channels::Stereo)]);
        bench.feed(bass(1, 0..140, &[(Projection::Stereo, -20.0)]));
        bench.act(Action::Freeze);
        bench.size = Some(vec2(width, height));
        bench.pass(2, Vec::new());
        let find = |bench: &mut Bench| {
            let (shapes, _) = bench.pass(2, Vec::new());
            let shown = texts(&shapes).into_iter().find(|it| it.contains("behind"));
            shown.map(str::to_owned)
        };
        assert_eq!(find(&mut bench).as_deref(), expected, "{width}x{height}");
        // A reading needs the room of a small one.
        let id = panel(&bench, 2, 0);
        put(&mut bench, id, moment(1, HALF + 100 * HOP), 100.0);
        bench.app.cursor.as_mut().unwrap().window = 2;
        bench.pass(2, Vec::new());
        assert_eq!(
            find(&mut bench).is_some(),
            height > 160.0,
            "{width}x{height}"
        );
    }
}

#[test]
fn another_fft_size_says_where_older_rows_end_and_why() {
    let stereo = [(Projection::Stereo, -30.0)];
    let cleared = "Cleared when the FFT size changed to 8192";
    let mut bench = Bench::new("fft-change");
    bench.ctx.enable_accesskit();
    let graph = tabs("spectrum");
    let pictures = split("column", tabs("spectrogram"), tabs("mel"));
    bench.arrange(json!({ "windows": [
        { "number": 1, "root": pictures },
        { "number": 2, "root": split("column", graph, tabs("bass")) },
    ] }));
    for window in [MAIN, 2] {
        bench.pass(window, Vec::new());
    }
    let now = |bench: &mut Bench| {
        [MAIN, 2].map(|window| {
            bench.pass(window, Vec::new());
            let (shapes, _) = bench.pass(window, Vec::new());
            let mut all: Vec<_> = texts(&shapes).into_iter().map(str::to_owned).collect();
            all.extend(
                bench
                    .spoken
                    .iter()
                    .flat_map(|it| [it.0.clone(), it.1.clone()]),
            );
            all
        })
    };
    let has = |all: &[String], word: &str| all.iter().filter(|it| it.contains(word)).count();
    bench.feed(vec![named("Deck", 1, Channels::Stereo)]);
    bench.feed(engine(0..245_760, 2048, &stereo, [false, true]));
    bench.act(Action::Freeze);
    let before = now(&mut bench);
    assert_eq!(has(&before.concat(), "FFT"), 0, "{before:?}");

    // The held picture stays, and tells what it was made with. Not so the bass.
    bench.app.document.settings.analysis.fft_size = 8192;
    bench.feed(engine(245_760..368_640, 8192, &stereo, [false, true]));
    let [pictures, second] = now(&mut bench);
    assert_eq!(
        has(&pictures, "FFT size 2048"),
        2,
        "two names: {pictures:?}"
    );
    assert_eq!(pictures.iter().filter(|it| *it == "FFT 2048").count(), 2);
    assert_eq!(has(&second, "FFT size 2048"), 1, "{second:?}");
    assert_eq!(second.iter().filter(|it| *it == "FFT 2048").count(), 1);
    assert_eq!(has(&pictures, "Cleared"), 0);
    let id = panel(&bench, MAIN, 0);
    bench.app.workspace.focus(MAIN, id);
    bench.act(Action::PanelOptions);
    let options = now(&mut bench)[0].join(" ");
    assert!(
        options.contains("The frozen picture was made with 2048"),
        "{options}"
    );
    bench.act(Action::PanelOptions);

    // Now it is the new one, and says what happened to the old part.
    bench.act(Action::Freeze);
    for _ in 0..80 {
        now(&mut bench);
    }
    let [pictures, second] = now(&mut bench);
    assert_eq!(has(&pictures, cleared), 2, "{pictures:?}");
    assert_eq!(
        (has(&second, "Cleared"), has(&pictures, "FFT 2048")),
        (0, 0)
    );
    // Held, because a running source without any level counts as silent after a while, and that is
    // said instead of a reading.
    bench.act(Action::Freeze);
    let old = moment(1, 200_000);
    put(&mut bench, id, old, 100.0);
    let [pictures, second] = now(&mut bench);
    assert!(
        has(&pictures, "cleared by another FFT size") >= 1,
        "{pictures:?}"
    );
    assert!(
        has(&second, "Cleared by another FFT size") >= 1,
        "{second:?}"
    );
    assert_eq!(has(&[pictures, second].concat(), "no longer kept"), 0);

    // While it runs, the next rows have the size that is set.
    bench.act(Action::Freeze);
    bench.app.cursor = None;
    bench.app.document.settings.analysis.fft_size = 1024;
    let running = now(&mut bench).concat();
    assert_eq!(
        has(&running, "FFT 8192") + has(&running, "FFT size 8192,"),
        0,
        "{running:?}"
    );

    // Without any spectra before, nothing was cleared.
    let mut bench = Bench::new("fft-change-none");
    bench.arrange(alone(tabs("waveform")));
    bench.pass(MAIN, Vec::new());
    bench.feed(vec![named("Deck", 1, Channels::Stereo)]);
    bench.feed(engine(0..245_760, 2048, &[], [true, false]));
    bench.arrange(alone(tabs("spectrogram")));
    bench.pass(MAIN, Vec::new());
    bench.feed(engine(245_760..368_640, 8192, &stereo, [false, false]));
    bench.act(Action::Freeze);
    let (shapes, _) = bench.pass(MAIN, Vec::new());
    let shown = texts(&shapes).join("|");
    assert!(shown.contains("Stereo was not analysed"), "{shown}");
    assert!(!shown.contains("Cleared"), "{shown}");
}

#[test]
fn a_loss_is_still_one_after_another_fft_size() {
    let stereo = [(Projection::Stereo, -30.0)];
    let mut bench = Bench::new("fft-loss");
    bench.arrange(alone(split("column", tabs("spectrogram"), tabs("bass"))));
    bench.pass(MAIN, Vec::new());
    bench.feed(vec![named("Deck", 1, Channels::Stereo)]);
    bench.feed(engine(0..65_536, 8192, &stereo, [false, false]));
    let mut after = engine(67_721..100_000, 2048, &stereo, [false, false]);
    if let EngineEvent::Spectrum(row) = &mut after[0] {
        row.gap_before = true;
    }
    bench.feed(after);
    let feed = bench.feed_lock();
    let timeline = &feed.live.now().timeline;
    assert_eq!(timeline.gap_at(65_600.0), Some(Gap::Lost));
    assert_eq!(timeline.gap_at(30_000.0), Some(Gap::Forgotten));
    assert_eq!(timeline.gap_at(80_000.0), None);
}

#[test]
fn the_edge_of_a_frozen_picture_is_named_in_a_strip_that_is_not_wide() {
    for (width, expected) in [(1280.0, true), (840.0, true), (560.0, true), (360.0, false)] {
        let mut bench = Bench::new("bass-edge-name");
        let root =
            json!({ "tabs": [{ "kind": "bass", "settings": { "seconds": 1.0 } }], "active": 0 });
        bench.arrange(alone(root));
        bench.size = Some(vec2(width, 500.0));
        bench.pass(MAIN, Vec::new());
        bench.feed(vec![named("Deck", 1, Channels::Stereo)]);
        bench.feed(both(1, 5, -60.0, -20.0));
        bench.act(Action::Freeze);
        let (shapes, _) = bench.pass(MAIN, Vec::new());
        let area = picture(&shapes, 0);
        let label = shapes.iter().find_map(|shape| match &shape.shape {
            Shape::Text(text) if text.galley.text() == "not analysed before the freeze" => {
                Some(text.visual_bounding_rect())
            }
            _ => None,
        });
        assert_eq!(label.is_some(), expected, "{width}");
        if let Some(label) = label {
            // From the end of the last row to the right edge.
            let from = area.right() - area.width() * (HALF - HOP / 2) as f32 / 48_000.0;
            assert!(
                label.left() >= from && label.right() <= area.right(),
                "{width} {label:?}"
            );
        }
    }
}

fn tab(kind: &str, settings: Value) -> Value {
    json!({ "tabs": [{ "kind": kind, "settings": settings }], "active": 0 })
}

fn pair(mid: f32, side: f32) -> [(Projection, f32); 2] {
    [(Projection::Mid, mid), (Projection::Side, side)]
}

/// All that is written in a window or told by it.
fn told(bench: &mut Bench, window: u32) -> Vec<String> {
    bench.pass(window, Vec::new());
    let (shapes, _) = bench.pass(window, Vec::new());
    let mut all: Vec<_> = texts(&shapes).into_iter().map(str::to_owned).collect();
    all.extend(
        bench
            .spoken
            .iter()
            .flat_map(|it| [it.0.clone(), it.1.clone()]),
    );
    all.iter().map(|it| it.replace('\u{a0}', " ")).collect()
}

#[test]
fn the_blend_of_mid_and_side_stays_in_the_spectrogram() {
    use crate::settings::ChannelMode;
    for (kind, name) in [("bass", "Bass"), ("mel", "Mel")] {
        // From a file, and if anything should ever set it in between.
        for forced in [false, true] {
            let mut bench = Bench::new("no-blend");
            bench.ctx.enable_accesskit();
            bench.arrange(alone(tab(
                kind,
                json!({ "mid_side": true, "channel": "side" }),
            )));
            bench.pass(MAIN, Vec::new());
            let id = panel(&bench, MAIN, 0);
            bench.app.workspace.focus(MAIN, id);
            if forced {
                match &mut bench.app.workspace.panel_mut(id).unwrap().view {
                    View::Bass(view) => view.0.mid_side = true,
                    View::Mel(view) => view.mid_side = true,
                    _ => unreachable!(),
                }
                bench.pass(MAIN, Vec::new());
            }
            let demand = bench.feed_lock().observed().unwrap().clone();
            let side = vec![Projection::Side];
            let expected = if kind == "bass" {
                (vec![], side)
            } else {
                (side, vec![])
            };
            assert_eq!((demand.spectra, demand.bass), expected, "{kind}");

            bench.feed(vec![named("Deck", 1, Channels::Stereo)]);
            bench.feed(rows(1, 0..940, &pair(-9.0, -40.0)));
            bench.feed(bass(1, 0..228, &pair(-9.0, -40.0)));
            bench.act(Action::Freeze);
            put(&mut bench, id, moment(1, 300_000), 100.0);
            let shown = told(&mut bench, MAIN);
            assert!(shown.contains(&format!("Side \u{b7} {name}")), "{shown:?}");
            assert!(
                shown.iter().any(|it| it.contains("\u{2212}40.0 dB")),
                "{shown:?}"
            );
            let options = |bench: &mut Bench| {
                bench.act(Action::PanelOptions);
                let all = [told(bench, MAIN), told(bench, MAIN), told(bench, MAIN)].concat();
                bench.act(Action::PanelOptions);
                all
            };
            for text in [shown, options(&mut bench)].concat() {
                for word in ["Mid", "Equal", "Side share", "blend", "Brightness"] {
                    // The channel choice has the names of all channels.
                    let is_choice = text == "Mid";
                    assert!(is_choice || !text.contains(word), "{kind} {forced}: {text}");
                }
            }
            // The channel is free.
            let right = Action::Channel(ChannelMode::Right);
            assert_eq!(bench.app.obstacle(right, MAIN), None);
            bench.act(right);
            let view = &bench.app.workspace.panel_mut(id).unwrap().view;
            assert_eq!(view.channel(), Some(ChannelMode::Right));
        }
    }
    // The field costs a bass panel nothing else, whatever is in it, and is not kept.
    for value in [json!(true), json!(false), json!("odd"), json!(null)] {
        let mut issues = Vec::new();
        let settings = json!({ "mid_side": value, "grid": true, "max_hz": 150.0 });
        let read: Bass = crate::lenient::read(&settings, &mut issues);
        assert_eq!(issues, [] as [String; 0]);
        let expected = json!({ "grid": true, "max_hz": 150.0 });
        assert_eq!(serde_json::to_value(&read).unwrap(), expected);
        assert!(!read.0.mid_side);
    }
}

/// Written anew here: the number of the nearest key and how far it is off.
fn key(hz: f64) -> (i32, i32) {
    let cents = (1200.0 * (hz / 440.0).log2()).round() as i32 + 6900;
    let number = (cents + 50).div_euclid(100);
    (number, cents - 100 * number)
}

/// The same from words such as "D#2 -16 cents".
fn key_in(text: &str) -> (i32, i32) {
    let words: Vec<_> = text.trim_matches(['(', ')']).split(' ').collect();
    let [name, cents, "cents"] = words[..] else {
        panic!("{text}");
    };
    let split = name
        .find(|it: char| it.is_ascii_digit() || it == '-')
        .unwrap();
    let names = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    let within = names.iter().position(|it| *it == &name[..split]).unwrap() as i32;
    let octave: i32 = name[split..].parse().unwrap();
    (12 * (octave + 1) + within, cents.parse().unwrap())
}

#[test]
fn a_bass_reading_has_the_note_of_the_frequency_that_it_names() {
    for rate in [44_100, 48_000, 176_400, 192_000] {
        for scale in ["log", "linear"] {
            let mut bench = Bench::new("bass-note");
            bench.ctx.enable_accesskit();
            bench.arrange(alone(tab(
                "bass",
                json!({ "seconds": 4.0, "scale": scale }),
            )));
            bench.pass(MAIN, Vec::new());
            bench.feed(rising("bass", rate, u64::from(rate) * 5 / HOP));
            bench.act(Action::Freeze);
            let (shapes, _) = bench.pass(MAIN, Vec::new());
            let plot = picture(&shapes, 0);
            let last = f64::from(rate) * (bass_bins(rate) - 1) as f64 / BASS_FFT_SIZE as f64;
            let mut seen = [0; 3];
            for y in 0..plot.height() as usize {
                // Beside the tip at the bottom of a new window.
                let to = pos2(plot.left() + 200.0, plot.top() + y as f32 + 0.5);
                bench.pass(MAIN, vec![Event::PointerMoved(to)]);
                let (shapes, _) = bench.pass(MAIN, Vec::new());
                let read = said(&shapes);
                let step = f64::from(rate) / BASS_FFT_SIZE as f64;
                // Between two bins only the cursor has a note, and it says that it is the cursor's.
                if let Some(range) = read[0].strip_prefix("between ") {
                    let hz = f64::from(bench.app.cursor.unwrap().hz.unwrap()[0]);
                    let (range, cursor) = range.split_once(", Cursor ").unwrap();
                    let (low, high) = range.split_once(" and ").unwrap();
                    let bin = (hz / step).floor();
                    assert!((number_in(low) - bin * step).abs() < 0.06, "{hz} {read:?}");
                    assert!(
                        (number_in(high) - (bin + 1.0) * step).abs() < 0.06,
                        "{hz} {read:?}"
                    );
                    let (cursor, note) = cursor.split_once(" (").unwrap();
                    assert!((number_in(cursor) - hz).abs() < 0.06, "{hz} {read:?}");
                    let (found, expected) = (key_in(note), key(hz));
                    let apart = (100 * (found.0 - expected.0) + found.1 - expected.1).abs();
                    assert!(apart <= 1 && read.len() == 3, "{hz} {read:?}");
                    seen[2] += 1;
                    continue;
                }
                let [name, _, note, _] = &read[..] else {
                    panic!(
                        "{rate} {scale} {y} of {plot:?}: {read:?} {:?}",
                        texts(&shapes)
                    );
                };
                let hz = f64::from(bench.app.cursor.unwrap().hz.unwrap()[0]);
                let is_beyond = name.starts_with("nearest bin");
                assert!(!is_beyond || hz > last, "{read:?}");
                // The bin that is in this pixel, which is half a pixel away at most.
                let named = if is_beyond {
                    last
                } else {
                    (hz / step).round() * step
                };
                let half = if scale == "log" {
                    hz * 15f64.ln()
                } else {
                    280.0
                } / f64::from(plot.height())
                    / 2.0;
                assert!(
                    is_beyond || (named - hz).abs() < half * 1.01,
                    "{hz} {read:?}"
                );
                let (found, expected) = (key_in(note), key(named));
                let apart = (100 * (found.0 - expected.0) + found.1 - expected.1).abs();
                assert!(apart <= 1, "{rate} {named}: {read:?} {expected:?}");
                // And it is the one of the number that everybody can read there.
                let number = number_in(&name.replace("nearest bin ", ""));
                let read_off = 1200.0 * (number / named).log2();
                assert!(read_off.abs() < 0.06 / named * 1800.0, "{read:?}");
                let spoken = bench.spoken.iter().any(|it| it.1.contains(note.as_str()));
                assert!(spoken, "{read:?} {:?}", bench.spoken);
                seen[usize::from(is_beyond)] += 1;
            }
            // On a slope the pixel of a bin can show a level on the way to the next one.
            assert!(
                seen[0] > 8 && seen[2] > 100 && (seen[1] > 0 || rate < 100_000),
                "{seen:?}"
            );
        }
    }
}

#[test]
fn a_cursor_from_elsewhere_is_told_with_its_note_in_a_bass_view() {
    let mut bench = Bench::new("bass-linked-note");
    bench.ctx.enable_accesskit();
    bench.arrange(alone(split("column", tabs("spectrogram"), tabs("bass"))));
    bench.pass(MAIN, Vec::new());
    bench.feed(vec![named("Deck", 1, Channels::Stereo)]);
    bench.feed(both(1, 10, -23.0, -23.0));
    bench.act(Action::Freeze);
    let ids = [0, 1].map(|index| panel(&bench, MAIN, index));
    let value = |bench: &Bench, name: &str| {
        let own = bench.spoken.iter().find(|it| it.0.starts_with(name));
        own.unwrap().1.clone()
    };
    for (hz, expected) in [
        (55.0, "Cursor 55 Hz (A1 +0 cents)"),
        (61.735, "Cursor 61.7 Hz (B1 +0 cents)"),
        (100.4, "Cursor 100.4 Hz (G2 +42 cents)"),
        (299.9, "Cursor 299.9 Hz (D4 +36 cents)"),
        // Not in this view.
        (1500.0, ""),
    ] {
        put(&mut bench, ids[0], moment(1, 240_000), hz);
        told(&mut bench, MAIN);
        assert_eq!(value(&bench, "Bass: "), expected);
    }
    // The other way round, with the digits that a spectrogram has.
    put(&mut bench, ids[1], moment(1, 240_000), 100.4);
    told(&mut bench, MAIN);
    assert_eq!(
        value(&bench, "Spectrogram: "),
        "Cursor 100 Hz (G2 +42 cents)"
    );
    let own = value(&bench, "Bass: ");
    assert!(
        own.starts_with(
            "between 99.6 and 102.5 Hz, Cursor 100.4 Hz (G2 +42 cents), \u{2212}23.0 dBFS"
        ),
        "{own}"
    );
}

#[test]
fn a_blend_follows_the_size_the_range_and_the_end_of_the_main_rows() {
    let spectra = pair(-20.0, -20.0);
    let mut bench = Bench::new("blend-size");
    bench.ctx.enable_accesskit();
    bench.arrange(alone(tab("spectrogram", json!({ "mid_side": true }))));
    bench.pass(MAIN, Vec::new());
    bench.feed(vec![named("Deck", 1, Channels::Stereo)]);
    bench.feed(engine(0..245_760, 2048, &spectra, [false; 2]));
    bench.act(Action::Freeze);
    let id = panel(&bench, MAIN, 0);
    let has = |all: &[String], word: &str| all.iter().any(|it| it.contains(word));

    // The held pair stays as it is and names its size.
    bench.app.document.settings.analysis.fft_size = 8192;
    bench.feed(engine(245_760..368_640, 8192, &spectra, [false; 2]));
    put(&mut bench, id, moment(1, 200_000), 1000.0);
    let shown = told(&mut bench, MAIN);
    assert!(shown.contains(&"FFT 2048".to_owned()), "{shown:?}");
    assert!(has(&shown, ", FFT size 2048"), "{shown:?}");
    assert!(has(&shown, "\u{2212}20.0 dBFS"), "{shown:?}");
    assert!(has(&shown, "Side share \u{2248} 50%"), "{shown:?}");

    // The next one says why the older pairs are gone, and that is no missing channel.
    bench.act(Action::Freeze);
    bench.act(Action::HideCursor);
    bench.act(Action::Freeze);
    let shown = told(&mut bench, MAIN);
    assert!(
        has(&shown, "Cleared when the FFT size changed to 8192"),
        "{shown:?}"
    );
    assert!(
        !has(&shown, "FFT 2048") && !has(&shown, "not analysed"),
        "{shown:?}"
    );
    put(&mut bench, id, moment(1, 200_000), 1000.0);
    let shown = told(&mut bench, MAIN);
    assert!(has(&shown, "cleared by another FFT size"), "{shown:?}");
    assert!(
        !has(&shown, "Side share") && !has(&shown, "together"),
        "{shown:?}"
    );
    put(&mut bench, id, moment(1, 320_000), 1000.0);
    let shown = told(&mut bench, MAIN);
    assert!(has(&shown, "Side share \u{2248} 50%"), "{shown:?}");
    let ends = |bench: &Bench| {
        let feed = bench.feed_lock();
        let signal = feed.live.view();
        let bins = [Projection::Mid, Projection::Side]
            .map(|it| signal.ring(it, Layer::Stft).lock().unwrap().bins());
        (signal.timeline.end(), bins)
    };
    assert_eq!(ends(&bench), (368_640.0, [4097; 2]));

    // Opened after a time without any spectra, during which the size became smaller.
    for (old, new) in [(8192, 1024), (1024, 8192)] {
        let mut bench = Bench::new("blend-late");
        bench.arrange(alone(tabs("waveform")));
        bench.pass(MAIN, Vec::new());
        bench.feed(vec![named("Deck", 1, Channels::Stereo)]);
        bench.feed(engine(0..51_200, old, &[], [true, false]));
        bench.feed(engine(51_200..102_400, new, &[], [true, false]));
        bench.arrange(alone(tab("spectrogram", json!({ "mid_side": true }))));
        bench.pass(MAIN, Vec::new());
        assert_eq!(
            bench.feed_lock().observed().unwrap().spectra,
            [Projection::Mid, Projection::Side]
        );
        assert_eq!(bench.feed_lock().live.now().timeline.end(), 102_400.0);
        let next = engine(51_200..204_800, new, &spectra, [false; 2]);
        let is_new = |event: &EngineEvent| {
            matches!(event, EngineEvent::Spectrum(row)
                if row.centre.frame + new as u64 / 2 > 102_400)
        };
        bench.feed(next.into_iter().filter(is_new).collect());
        bench.act(Action::Freeze);
        assert_eq!(ends(&bench), (204_800.0, [new / 2 + 1; 2]));
        let shown = told(&mut bench, MAIN);
        assert!(has(&shown, "Mid + Side was not analysed"), "{shown:?}");
        assert!(!has(&shown, "Cleared"), "{shown:?}");
    }
}

#[test]
fn a_blend_reads_pairs_of_the_same_rows_after_another_size() {
    // Mid and Side are never there together before the size changes, and always after it.
    let mut bench = Bench::new("blend-pairs");
    bench.arrange(alone(tab("spectrogram", json!({ "mid_side": true }))));
    bench.pass(MAIN, Vec::new());
    bench.feed(vec![named("Deck", 1, Channels::Stereo)]);
    bench.feed(engine(
        0..51_200,
        2048,
        &pair(-20.0, -20.0)[..1],
        [false; 2],
    ));
    bench.feed(engine(
        51_200..102_400,
        2048,
        &pair(-20.0, -20.0)[1..],
        [false; 2],
    ));
    bench.feed(engine(
        102_400..204_800,
        1024,
        &pair(-20.0, -20.0),
        [false; 2],
    ));
    let feed = bench.feed_lock();
    let signal = feed.live.now();
    let strip = Strip::new(204_800.0, 204_800.0, 200);
    let (columns, missing) = signal.paired_columns(&strip);
    for (x, column) in columns.iter().enumerate() {
        let samples = strip.samples(x);
        if samples.start >= 103_936 && samples.end < 203_776 {
            assert!(column.count > 0 && !missing[x], "{x} {column:?}");
        } else if samples.end < 101_000 {
            assert_eq!(
                (column.count, column.gap()),
                (0, Some(Gap::Forgotten)),
                "{x}"
            );
        }
    }
}

#[test]
fn a_blend_names_every_part_and_nothing_on_a_border() {
    for headers in [Headers::Shown, Headers::Hidden] {
        let mut bench = Bench::new("blend-border");
        bench.app.document.settings.appearance.headers = headers;
        bench.arrange(alone(tab(
            "spectrogram",
            json!({ "mid_side": true, "seconds": 8.0 }),
        )));
        bench.pass(MAIN, Vec::new());
        bench.feed(vec![named("Mic", 1, Channels::Mono)]);
        bench.feed(rows(1, 0..300, &[(Projection::Stereo, -12.0)]));
        bench.act(Action::Freeze);
        let shown = told(&mut bench, MAIN);
        let is_named = |all: &[String], name: &str| all.iter().any(|it| it == name);
        assert!(
            is_named(&shown, "Mono") == (headers == Headers::Hidden),
            "{shown:?}"
        );
        bench.act(Action::Freeze);
        bench.feed(vec![named("Deck", 2, Channels::Stereo)]);
        bench.feed(rows(2, 0..300, &pair(-9.0, -40.0)));
        bench.act(Action::Freeze);
        let shown = told(&mut bench, MAIN);
        for name in ["Mono", "Mid + Side"] {
            assert!(is_named(&shown, name), "{headers:?} {name}: {shown:?}");
        }
        let (shapes, _) = bench.pass(MAIN, Vec::new());
        let plot = picture(&shapes, 0);
        let mut borders = 0;
        for x in 0..plot.width() as usize {
            let to = pos2(plot.left() + x as f32 + 0.5, plot.center().y);
            bench.pass(MAIN, vec![Event::PointerMoved(to)]);
            let read = texts(&bench.pass(MAIN, Vec::new()).0).join("|");
            if read.contains(Gap::Border.text()) {
                borders += 1;
                let reading = read.split('|').find(|it| it.contains(Gap::Border.text()));
                assert!(!reading.unwrap().contains("Mid + Side"), "{reading:?}");
            }
        }
        assert!((1..30).contains(&borders), "{borders}");
    }
}

#[test]
fn a_small_reading_drops_its_note_before_its_channel() {
    let mut seen = [0; 3];
    for (kind, settings) in [
        ("bass", json!({ "channel": "side" })),
        ("spectrogram", json!({ "channel": "side" })),
        ("mel", json!({ "channel": "side" })),
        ("spectrogram", json!({ "mid_side": true })),
    ] {
        let channel = if settings["mid_side"] == true {
            "Mid + Side"
        } else {
            "Side"
        };
        for width in (70..400).step_by(15) {
            for height in (50..200).step_by(15) {
                let mut bench = Bench::new("small-note");
                bench.app.document.settings.appearance.headers = Headers::Hidden;
                bench.arrange(json!({ "windows": [
                    { "number": 1, "root": tabs("audit") },
                    { "number": 2, "root": tab(kind, settings.clone()) },
                ] }));
                bench.feed(vec![named("Deck", 1, Channels::Stereo)]);
                bench.feed(rows(1, 0..560, &pair(-9.0, -40.0)));
                bench.feed(bass(1, 0..140, &pair(-9.0, -40.0)));
                bench.act(Action::Freeze);
                bench.size = Some(vec2(width as f32, height as f32));
                bench.pass(2, Vec::new());
                let id = panel(&bench, 2, 0);
                put(&mut bench, id, moment(1, 200_000), 100.0);
                bench.app.cursor.as_mut().unwrap().window = 2;
                bench.pass(2, Vec::new());
                let (shapes, _) = bench.pass(2, Vec::new());
                let all = texts(&shapes);
                let Some(read) = all.iter().find(|it| it.contains("Hz") && it.contains("dB"))
                else {
                    continue;
                };
                let read = read.replace(['\u{a0}', '\n'], " ");
                let (note, name) = (read.contains("cents"), read.contains(channel));
                assert!(name || !note, "{kind} {width}x{height}: {read}");
                assert!(read.contains(" dB"), "{read}");
                seen[usize::from(note) + usize::from(name)] += 1;
            }
        }
    }
    assert!(seen.iter().all(|it| *it > 0), "{seen:?}");
}

#[test]
fn a_low_or_narrow_picture_names_two_frequencies() {
    for kind in ["bass", "spectrogram", "mel", "spectrum"] {
        for scale in ["log", "linear"] {
            for [min, max] in [[200.0, 300.0], [20.0, 30.0], [110.0, 170.0], [190.5, 290.0]] {
                // The smallest sizes that have labels, and usual ones.
                for size in [vec2(260.0, 150.0), vec2(460.0, 170.0), vec2(900.0, 400.0)] {
                    let mut bench = Bench::new("narrow-labels");
                    let settings = json!({ "scale": scale, "min_hz": min, "max_hz": max });
                    bench.app.document.settings.appearance.headers = Headers::Hidden;
                    bench.arrange(json!({ "windows": [
                        { "number": 1, "root": tabs("audit") },
                        { "number": 2, "root": tab(kind, settings) },
                    ] }));
                    bench.feed(vec![named("Deck", 1, Channels::Stereo)]);
                    bench.size = Some(size);
                    bench.pass(2, Vec::new());
                    let (shapes, _) = bench.pass(2, Vec::new());
                    let all = texts(&shapes);
                    let is_named =
                        |it: &&&str| it.parse::<f32>().is_ok_and(|hz| (min..=max).contains(&hz));
                    let mut named: Vec<_> = all.iter().filter(is_named).collect();
                    let count = named.len();
                    named.sort_unstable();
                    named.dedup();
                    let told = format!("{kind} {scale} {min}-{max} {size:?}: {all:?}");
                    assert!(named.len() >= 2 && named.len() == count, "{told}");
                }
            }
        }
    }
}
