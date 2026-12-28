//! Tests of the layouts by task: that each is useful at once, and that going from one to another
//! disturbs nothing.

use std::sync::{Arc, Mutex};

use eframe::egui::{Key, Rect, Shape, epaint::ClippedShape, vec2};
use klangbild_core::{
    AnalysisConfig, Channels, Command as EngineCommand, Engine, Event, ProfileState, Projection,
};
use serde_json::{Value, json};

use crate::{
    action::Action,
    app::tests::Bench,
    command::Command,
    cursor::tests::{click, named, panel, press, texts},
    demo::{Analyzer, BLOCK},
    document::Document,
    layout::{BUILTIN, Kind, LATER, MAIN, TASKS, View, builtin, purpose},
    panels::compare::tests::{measured, profile},
    settings::{Headers, MeterItem, OnClose},
};

const F: u32 = 48_000;

fn layout(name: &str) -> Command {
    Command::Layout(name.to_owned())
}

fn kinds(bench: &Bench, number: u32) -> Vec<Kind> {
    let window = bench.app.workspace.window(number).unwrap();
    let panels = window.dock.iter_all_tabs();
    panels.map(|(_, panel)| panel.view.kind()).collect()
}

fn reference(bench: &Bench, id: u64) -> Option<String> {
    let mut panels = bench.app.workspace.panels();
    match &panels.find(|panel| panel.id == id)?.view {
        View::Spectrum(view) => view.reference.as_ref().map(|it| it.id.clone()),
        _ => None,
    }
}

/// What a window says, after it had time to arrange itself.
fn shown(bench: &mut Bench, number: u32) -> Vec<ClippedShape> {
    for _ in 0..3 {
        bench.pass(number, Vec::new());
    }
    bench.pass(number, Vec::new()).0
}

/// A pass that has something of everything.
fn signal(bench: &mut Bench) {
    bench.feed(vec![named("Deck", 1, Channels::Stereo)]);
    let mut analyzer = analyzer();
    let demand = bench.feed_lock().observed().unwrap().clone();
    analyzer.observe(&demand);
    let mut events = Vec::new();
    for block in 0..400 {
        events.extend(analyzer.process(&tone(block), 0));
    }
    bench.feed(events);
}

fn analyzer() -> Analyzer {
    Analyzer::new(1, AnalysisConfig::default(), false)
}

fn tone(block: usize) -> [[f32; 2]; BLOCK] {
    std::array::from_fn(|index| {
        let at = (block * BLOCK + index) as f32;
        let level = |hz: f32| 0.2 * (at * hz * std::f32::consts::TAU / F as f32).sin();
        [level(220.0) + level(3000.0), level(220.0)]
    })
}

#[test]
fn each_task_has_what_the_design_asks_for() {
    assert_eq!(BUILTIN[0], "Overview", "that is what a first start shows");
    assert_eq!(Document::default().current().name, "Overview");
    let mut words: Vec<_> = BUILTIN.iter().map(|name| purpose(name)).collect();
    assert!(words.iter().all(|it| !it.is_empty() && it.len() <= 32));
    words.sort_unstable();
    words.dedup();
    assert_eq!(words.len(), BUILTIN.len());
    assert!(TASKS.iter().all(|name| LATER.contains(name)));

    let of = |name: &str| {
        let layout = builtin(name).unwrap();
        let windows = layout.windows.iter().map(|window| {
            let panels = window.space.panels();
            let views = panels.iter().map(|panel| panel.view.clone());
            (window.bare, window.size, views.collect::<Vec<_>>())
        });
        windows.collect::<Vec<_>>()
    };
    let is_comparison = |view: &View| matches!(view, View::Spectrum(it) if it.compare);
    let list = |views: &[View]| views.iter().map(View::kind).collect::<Vec<_>>();

    let [(false, _, mix)] = &of("Mix")[..] else {
        panic!("one window")
    };
    let (graph, past) = (Kind::Spectrum, Kind::Spectrogram);
    assert_eq!(list(mix), [graph, past, Kind::Waveform, Kind::Meters]);
    assert!(!is_comparison(&mix[0]));
    assert!(matches!(&mix[3], View::Meters(it) if it.items == [MeterItem::Levels]));

    let [(false, _, master), (false, size, meters)] = &of("Master")[..] else {
        panic!("two windows")
    };
    assert_eq!(list(master), [graph, Kind::Stereo]);
    assert!(is_comparison(&master[0]));
    assert_eq!((list(meters), *size), (vec![Kind::Meters], [280.0, 640.0]));

    let [(false, _, audit)] = &of("File audit")[..] else {
        panic!("one window")
    };
    assert_eq!(list(audit), [Kind::Audit, graph]);
    assert!(is_comparison(&audit[1]));

    let [(true, size, tile)] = &of("Tile")[..] else {
        panic!("one bare window")
    };
    assert_eq!((list(tile), *size), (vec![graph], [260.0, 160.0]));
    let curves = |view: &View| match view {
        View::Spectrum(it) => [it.live, it.mean, it.max],
        _ => [false; 3],
    };
    assert_eq!(curves(&tile[0]), [false, true, true]);
    assert_eq!(curves(&mix[0]), [true; 3]);
}

/// Keeps what it is sent.
struct Listener(Arc<Mutex<Vec<EngineCommand>>>);

impl Engine for Listener {
    fn send(&mut self, command: EngineCommand) {
        self.0.lock().unwrap().push(command);
    }

    fn poll(&mut self) -> Option<Event> {
        None
    }
}

#[test]
fn going_through_all_layouts_asks_for_other_pictures_and_nothing_else() {
    let mut bench = Bench::new("tasks-engine");
    let sent = Arc::default();
    let listener = Box::new(Listener(Arc::clone(&sent)));
    drop(bench.feed_lock().replace(listener));
    bench.feed(vec![named("Deck", 1, Channels::Stereo)]);
    bench.settle();
    sent.lock().unwrap().clear();

    // One hears about every switch, and the other one about none.
    let [mut moved, mut still] = [(); 2].map(|()| analyzer());
    let demand = bench.feed_lock().observed().unwrap().clone();
    moved.observe(&demand);
    still.observe(&demand);
    let mut meters = [Vec::new(), Vec::new()];
    let mut block = 0;
    for name in BUILTIN.iter().chain(BUILTIN.iter().rev()) {
        bench.run(layout(name));
        assert_eq!(bench.app.document.current().name, *name);
        let demand = bench.feed_lock().observed().unwrap().clone();
        moved.observe(&demand);
        for _ in 0..60 {
            let frames = tone(block);
            block += 1;
            for (analyzer, meters) in [&mut moved, &mut still].into_iter().zip(&mut meters) {
                let events = analyzer.process(&frames, 0);
                meters.extend(events.into_iter().filter_map(|event| match event {
                    Event::Meters(meters) => Some(format!("{meters:?}")),
                    _ => None,
                }));
            }
        }
    }
    assert!(meters[0].len() > 10);
    assert_eq!(meters[0], meters[1]);
    let other: Vec<_> = sent
        .lock()
        .unwrap()
        .iter()
        .filter(|command| !matches!(command, EngineCommand::Observe(_)))
        .map(|command| format!("{command:?}"))
        .collect();
    assert_eq!(other, [""; 0]);
}

#[test]
fn a_capture_goes_on_while_another_layout_is_shown() {
    for is_modified in [false, true] {
        let mut bench = Bench::new(&format!("tasks-capture-{is_modified}"));
        // As large as it was built, so that not even its size makes a draft of it.
        bench.size = Some(vec2(1000.0, 760.0));
        bench.feed(vec![named("Deck", 1, Channels::Stereo)]);
        bench.run(layout("Master"));
        let id = panel(&bench, MAIN, 0);
        if is_modified {
            bench.app.edit_graph(id, |view| view.offset_db = 3.0);
            bench.settle();
        }
        let job = bench.feed_lock().live.references.start(id, None);
        let master = bench.app.document.current().clone();
        assert_eq!(master.working() == builtin("Master").unwrap(), !is_modified);
        bench.run(layout("Overview"));
        assert!(bench.feed_lock().live.references.running.is_some());

        // Back in between, it is the same panel, which has the buttons for it.
        bench.run(layout("Master"));
        assert_eq!(panel(&bench, MAIN, 0), id);
        let shapes = shown(&mut bench, MAIN);
        assert!(texts(&shapes).contains(&"Cancel"), "{:?}", texts(&shapes));

        bench.run(layout("Overview"));
        let level = |band: usize| -40.0 - band as f64;
        let state = ProfileState::Done(Box::new(profile(F, Projection::Stereo, level)));
        bench.feed(vec![Event::Profile { id: job, state }]);
        bench.settle();
        let notice = bench.notice();
        assert!(notice.contains("\u{201c}Master\u{201d}"), "{notice}");
        let overview = bench.app.document.current();
        assert!(!overview.is_modified() && overview.name == "Overview");

        bench.run(layout("Master"));
        let ready = bench.feed_lock().live.references.all()[0].id.clone();
        assert_eq!(reference(&bench, id), Some(ready));
        // The switch is one step to undo, and the reference the one before it.
        bench.act(Action::Undo);
        bench.act(Action::Undo);
        bench.run(layout("Master"));
        assert_eq!(reference(&bench, panel(&bench, MAIN, 0)), None);
    }
}

#[test]
fn a_draft_waits_for_its_layout_and_reset_brings_the_original_back() {
    for name in TASKS {
        let mut bench = Bench::new(&format!("tasks-draft-{}", name.replace(' ', "-")));
        bench.run(layout(name));
        assert!(!bench.app.document.current().is_modified(), "{name}");
        bench.app.workspace.locked = false;
        bench.act(Action::Add(Kind::Scope));
        let changed = bench.app.workspace.capture();
        assert!(bench.app.document.current().is_modified(), "{name}");

        bench.run(layout("Overview"));
        bench.run(layout(name));
        assert_eq!(bench.app.workspace.capture(), changed, "{name}");
        // Also over a restart.
        let text = bench.app.document.to_json();
        let again = Document::parse(&text, &mut Vec::new()).unwrap();
        assert_eq!(again.current().name, name);
        assert_eq!(again.current().working(), changed);

        bench.act(Action::ResetLayout);
        let original = builtin(name).unwrap().arrangement();
        assert_eq!(bench.app.workspace.capture().arrangement(), original);
        assert!(!bench.app.document.current().is_modified(), "{name}");
    }
}

#[test]
fn the_meters_of_master_close_as_the_setting_says_and_come_back() {
    for on_close in [OnClose::ReturnPanels, OnClose::ClosePanels] {
        let mut bench = Bench::new(&format!("tasks-master-{on_close:?}"));
        bench.app.document.settings.windows.on_close = on_close;
        bench.run(layout("Master"));
        assert_eq!(kinds(&bench, 2), [Kind::Meters]);
        let meters = panel(&bench, 2, 0);

        bench.app.workspace.close_window(2, on_close);
        bench.record();
        assert!(bench.app.workspace.window(2).is_none());
        let is_here = kinds(&bench, MAIN).contains(&Kind::Meters);
        assert_eq!(is_here, on_close == OnClose::ReturnPanels);
        let after = bench.app.workspace.capture();

        // It stays closed over a switch and a restart, until the user wants it back.
        bench.run(layout("Mix"));
        bench.run(layout("Master"));
        assert_eq!(bench.app.workspace.capture(), after);
        let text = bench.app.document.to_json();
        let again = Document::parse(&text, &mut Vec::new()).unwrap();
        assert_eq!(again.current().working(), after);
        if on_close == OnClose::ClosePanels {
            bench.act(Action::ReopenPanel);
            assert!(bench.app.workspace.panels().any(|it| it.id == meters));
        }
        bench.act(Action::ResetLayout);
        assert_eq!(kinds(&bench, 2), [Kind::Meters]);
    }
}

#[test]
fn a_layout_without_controls_says_how_to_get_them_back() {
    let mut bench = Bench::new("tasks-bare");
    let has_controls = |bench: &mut Bench| {
        let shapes = shown(bench, MAIN);
        texts(&shapes).iter().any(|text| text.starts_with("Tile"))
    };
    bench.run(layout("Tile"));
    assert!(!has_controls(&mut bench));
    let hint = "B or Esc brings the controls back";
    assert!(bench.notice().contains(hint), "{}", bench.notice());
    for event in press(Key::Escape) {
        bench.pass(MAIN, vec![event]);
    }
    bench.settle();
    assert!(has_controls(&mut bench));

    // It is said once, when they go away.
    bench.act(Action::ResetLayout);
    bench.app.notice = None;
    bench.run(layout("Tile"));
    assert!(!has_controls(&mut bench));
    assert_eq!(bench.notice(), "");
    bench.act(Action::BareMode);
    // Others say nothing.
    bench.app.notice = None;
    for name in ["Mix", "Tile"] {
        bench.run(layout(name));
        // The controls that the user brought back stay.
        assert_eq!(bench.notice(), "", "{name}");
    }
}

#[test]
fn the_menu_groups_the_layouts_and_shows_their_real_shortcuts() {
    let own = |name: &str| json!({ "name": name, "builtin": false, "saved": builtin("Stereo") });
    for own in [vec![], vec![own("Live"), own("Mix")]] {
        let mut bench = Bench::new(&format!("tasks-menu-{}", own.len()));
        let value: Value = serde_json::from_str(&bench.app.document.to_json()).unwrap();
        let mut value = value;
        value["layouts"].as_array_mut().unwrap().extend(own.clone());
        let text = value.to_string();
        bench.app.document = Document::parse(&text, &mut Vec::new()).unwrap();
        bench.ctx.enable_accesskit();
        bench.size = Some(vec2(900.0, 1200.0));
        let place = |shapes: &[ClippedShape], wanted: &str| {
            let mut all = shapes.iter().filter_map(|shape| match &shape.shape {
                Shape::Text(it) if it.galley.text() == wanted => {
                    Some(Rect::from_min_size(it.pos, it.galley.size()))
                }
                _ => None,
            });
            all.next_back()
        };
        let shapes = shown(&mut bench, MAIN);
        let at = place(&shapes, "Overview").unwrap().center();
        for event in click(at) {
            bench.pass(MAIN, vec![event]);
        }
        let shapes = shown(&mut bench, MAIN);
        let y = |wanted: &str| place(&shapes, wanted).map(|it| it.center().y);
        let task = y("For a task").expect("a group for tasks");
        let general = y("General").expect("a group for the others");
        assert!(task < general);
        assert_eq!(y("Yours").is_some(), !own.is_empty());

        let layouts = &bench.app.document.layouts;
        for (index, layout) in layouts.iter().enumerate() {
            let line = y(&layout.name).unwrap_or_else(|| panic!("{}", layout.name));
            let group = match layout.builtin {
                false => y("Yours").unwrap()..task,
                true if TASKS.contains(&&*layout.name) => task..general,
                true => general..f32::INFINITY,
            };
            assert!(group.contains(&line), "{}", layout.name);
            // What the menu lies on is drawn before it.
            let first = |shape: &ClippedShape| match &shape.shape {
                Shape::Text(it) => ["Yours", "For a task"].contains(&it.galley.text()),
                _ => false,
            };
            let menu = shapes.iter().position(first).unwrap();
            let beside: Vec<_> = shapes[menu..]
                .iter()
                .filter_map(|shape| match &shape.shape {
                    Shape::Text(it) => {
                        let rect = Rect::from_min_size(it.pos, it.galley.size());
                        let is_beside = (rect.center().y - line).abs() < 3.0;
                        is_beside.then(|| (rect, it.galley.text().to_owned()))
                    }
                    _ => None,
                })
                .collect();
            let says = |wanted: &str| beside.iter().any(|(_, text)| text == wanted);
            assert!(!layout.builtin || says(purpose(&layout.name)), "{beside:?}");
            let keys = format!("Ctrl+{}", index + 1);
            assert_eq!(says(&keys), index < 9, "{} {beside:?}", layout.name);
            for (index, (a, _)) in beside.iter().enumerate() {
                let others = &beside[index + 1..];
                assert!(others.iter().all(|(b, _)| !a.intersects(*b)), "{beside:?}");
            }
            if layout.builtin {
                let name = format!("{}: {}", layout.name, purpose(&layout.name));
                assert!(bench.spoken.iter().any(|it| it.0 == name), "{name}");
            }
        }
    }
}

/// All text that can be seen, with its place. What is cut off by an edge counts as far as it is seen,
/// and what is behind something else does not.
fn seen(shapes: &[ClippedShape]) -> Vec<(Rect, String)> {
    let mut seen: Vec<(Rect, String)> = Vec::new();
    for shape in shapes {
        match &shape.shape {
            Shape::Text(it) => {
                let rect = it.galley.rect.translate(it.pos.to_vec2());
                let rect = rect.intersect(shape.clip_rect);
                if rect.width() > 1.0 && rect.height() > 1.0 {
                    seen.push((rect, it.galley.text().to_owned()));
                }
            }
            Shape::Rect(it) if it.fill.a() > 225 => {
                let front = it.rect.intersect(shape.clip_rect).expand(1.0);
                seen.retain(|(rect, _)| !front.contains_rect(*rect));
            }
            _ => {}
        }
    }
    seen
}

#[test]
fn every_layout_is_usable_in_small_windows() {
    // The first ones are 640 x 480 pixels at the scales 1, 1.25 and 2.
    let sizes = [
        ([640.0, 480.0], 1.0),
        ([512.0, 384.0], 1.25),
        ([320.0, 240.0], 2.0),
        ([1440.0, 900.0], 1.0),
    ];
    for name in ["Mix", "Bass", "Master", "File audit"] {
        for (size, scale) in sizes {
            for headers in [Headers::Shown, Headers::Hover, Headers::Hidden] {
                let mut bench = Bench::new("tasks-small");
                bench.app.document.settings.appearance.headers = headers;
                bench.size = Some(vec2(size[0], size[1]));
                bench.scale = scale;
                bench.run(layout(name));
                let saved = bench.app.workspace.capture().arrangement();
                signal(&mut bench);
                bench.app.notice = None;
                let shapes = shown(&mut bench, MAIN);
                let all = seen(&shapes);
                let case = format!("{name} {size:?} {headers:?}");
                for (index, (a, text)) in all.iter().enumerate() {
                    for (b, other) in &all[index + 1..] {
                        let both = a.intersect(*b);
                        let is_over = both.width() > 1.5 && both.height() > 3.0;
                        assert!(!is_over, "{case}: {text:?} {a:?} and {other:?} {b:?}");
                    }
                }
                let has = |wanted: &str| all.iter().any(|(_, text)| text.contains(wanted));
                let whole = |wanted: &str| {
                    let mut all = all.iter().filter(|(_, text)| text == wanted);
                    all.any(|(rect, _)| rect.height() > 9.0)
                };
                match name {
                    "Mix" => assert!(whole("L") && whole("R"), "{case}: {all:?}"),
                    "Master" => assert!(whole("Use the next 30 s"), "{case}: {all:?}"),
                    "File audit" => {
                        assert!(has("Audit an audio file"), "{case}");
                        // With all of the button around it, and the margin of the panel.
                        let browse = all.iter().find(|(_, text)| text == "Browse");
                        let is_whole = browse.is_some_and(|it| it.0.bottom() + 14.0 <= size[1]);
                        assert!(is_whole, "{case}: {all:?}");
                        assert!(whole("Analyse a file"), "{case}: {all:?}");
                    }
                    _ => {}
                }
                // A narrower toolbar has only the icon of the menu.
                assert!(size[0] < 640.0 || whole(name), "{case}: the menu");
                // Pictures are never lower than what is around them.
                let rows = if name == "Mix" || name == "Bass" {
                    3.0
                } else {
                    1.0
                };
                let has_header = has(if name == "Mix" {
                    "Spectrogram"
                } else {
                    "Waveform"
                });
                let is_low = size[1] < 300.0;
                if rows > 1.0 && headers != Headers::Hover {
                    let expected = headers == Headers::Shown && !is_low;
                    assert_eq!(has_header, expected, "{case}: {all:?}");
                }
                assert_eq!(bench.app.workspace.capture().arrangement(), saved);
                assert_eq!(bench.app.document.settings.appearance.headers, headers);
            }
        }
    }
}

#[test]
fn a_reference_that_was_measured_for_a_closed_panel_changes_no_layout() {
    let mut bench = Bench::new("tasks-closed");
    bench.run(layout("Master"));
    let id = panel(&bench, MAIN, 0);
    bench.app.workspace.close_panel(MAIN, id);
    bench.record();
    let before = bench.app.workspace.capture();
    measured(&mut bench, id, profile(F, Projection::Stereo, |_| -40.0));
    assert_eq!(bench.app.workspace.capture(), before);
    assert!(bench.notice().contains("The reference is ready"));
}
