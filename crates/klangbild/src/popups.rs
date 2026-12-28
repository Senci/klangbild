//! Tests that everything in a popup can be reached and clicked, however small its window is. They
//! look at the areas that really take a click, not at what was painted.

use std::collections::{BTreeMap, HashMap};

use eframe::egui::{
    Event, Id, Key, Modifiers, MouseWheelUnit, Order, PointerButton, Pos2, Rect, TouchPhase,
    accesskit::{Role, Toggled},
    vec2,
};
use klangbild_core::{Channels, ProfileState, Projection};
use serde_json::json;

use crate::{
    action::Action,
    app::{tests::Bench, viewport_id},
    chrome::{Notice, Offer},
    command::Command,
    cursor::tests::{named, panel, press, tabs},
    layout::{Kind, MAIN, PanelId, View},
    settings::{ChannelMode, Choice as _, Headers},
};

/// Something that takes a click.
#[derive(Clone, Debug)]
struct Target {
    id: Id,
    name: String,
    role: Role,
    rect: Rect,
    /// The part of it that is not cut off.
    seen: Rect,
    selected: Option<bool>,
}

impl Target {
    fn is_whole(&self, screen: Rect) -> bool {
        let seen = self.seen.intersect(screen).expand(0.6);
        seen.contains_rect(self.rect)
    }
}

/// All of a window that is in front of the panels, or behind.
fn targets(bench: &Bench, in_front: bool) -> Vec<Target> {
    bench.ctx.viewport_for(viewport_id(MAIN), |viewport| {
        let widgets = &viewport.prev_pass.widgets;
        let layers = widgets.layers();
        let layers = layers.filter(|(layer, _)| (layer.order > Order::Background) == in_front);
        let all = layers.flat_map(|(_, all)| all);
        let known = all.filter_map(|widget| {
            let node = widget.id.accesskit_id();
            let (_, node) = bench.nodes.iter().find(|(id, _)| *id == node)?;
            let takes_clicks = widget.sense.senses_click() || widget.sense.senses_drag();
            // Areas and scrolled parts have no role of their own.
            let is_control = !matches!(
                node.role(),
                Role::Unknown | Role::GenericContainer | Role::ScrollBar
            );
            (widget.enabled && takes_clicks && is_control).then(|| Target {
                id: widget.id,
                name: node.label().unwrap_or_default().to_owned(),
                role: node.role(),
                rect: widget.rect,
                seen: widget.interact_rect,
                selected: node.toggled().map(|it| it == Toggled::True),
            })
        });
        known.collect()
    })
}

fn click(bench: &mut Bench, at: Pos2) {
    let button = |pressed| Event::PointerButton {
        pos: at,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    bench.pass(MAIN, vec![Event::PointerMoved(at)]);
    bench.pass(MAIN, vec![button(true)]);
    bench.pass(MAIN, vec![button(false)]);
    bench.pass(MAIN, Vec::new());
}

/// Turns the wheel over what is in front, and waits until it stands still.
fn scroll(bench: &mut Bench, points: f32) {
    // The popup covers nearly all of such a window, and its middle always.
    let at = bench.size.unwrap().to_pos2() / 2.0;
    bench.pass(MAIN, vec![Event::PointerMoved(at)]);
    let wheel = Event::MouseWheel {
        unit: MouseWheelUnit::Point,
        delta: vec2(0.0, points),
        phase: TouchPhase::Move,
        source: eframe::egui::MouseWheelSource::Unknown,
        modifiers: Modifiers::NONE,
    };
    bench.pass(MAIN, vec![wheel]);
    // egui spreads one step over several passes.
    let is_moving = |bench: &Bench| {
        let id = viewport_id(MAIN);
        bench
            .ctx
            .viewport_for(id, |viewport| viewport.input.is_scrolling())
    };
    for _ in 0..200 {
        bench.pass(MAIN, Vec::new());
        if !is_moving(bench) {
            break;
        }
    }
    bench.pass(MAIN, Vec::new());
}

/// Scrolls through a popup. Returns what never was there as a whole, and how many were.
fn missing(bench: &mut Bench, step: f32) -> (Vec<String>, usize) {
    let screen = Rect::from_min_size(Pos2::ZERO, bench.size.unwrap());
    scroll(bench, 1.0e5);
    let mut all: HashMap<Id, (Target, bool)> = HashMap::new();
    let mut last = Vec::new();
    for _ in 0..2000 {
        let now = targets(bench, true);
        for target in &now {
            let whole = target.is_whole(screen);
            let entry = all.entry(target.id).or_insert((target.clone(), false));
            if whole && !entry.1 {
                *entry = (target.clone(), true);
            }
        }
        let places: Vec<_> = now.iter().map(|it| (it.id, it.rect.min)).collect();
        if places == last {
            break;
        }
        last = places;
        scroll(bench, -step);
    }
    let count = all.values().filter(|it| it.1).count();
    let missing = all.into_values().filter(|it| !it.1);
    let mut missing: Vec<_> = missing
        .map(|(it, _)| {
            format!(
                "{} {:?}: {:?} seen {:?}",
                it.name, it.role, it.rect, it.seen
            )
        })
        .collect();
    missing.sort();
    (missing, count)
}

/// Scrolls until something is there as a whole.
fn find(bench: &mut Bench, id: Id) -> Option<Target> {
    let screen = Rect::from_min_size(Pos2::ZERO, bench.size.unwrap());
    scroll(bench, 1.0e5);
    let mut last = None;
    for _ in 0..200 {
        let found = targets(bench, true).into_iter().find(|it| it.id == id);
        match found {
            Some(target) if target.is_whole(screen) => return Some(target),
            Some(target) if last == Some(target.rect.min) => return None,
            found => last = found.map(|it| it.rect.min),
        }
        scroll(bench, -24.0);
    }
    None
}

/// A window with one panel. The sizes are in points, the last one is the smallest there can be.
const SIZES: [([f32; 2], f32); 5] = [
    ([180.0, 96.0], 1.0),
    ([180.0, 96.0], 1.25),
    ([180.0, 96.0], 2.0),
    ([260.0, 160.0], 1.0),
    ([140.0, 80.0], 1.0),
];

fn bench(name: &str, kind: &str, size: [f32; 2], scale: f32, headers: Headers) -> Bench {
    let mut bench = Bench::new(&format!("popup-{name}"));
    bench.ctx.enable_accesskit();
    bench.app.document.settings.appearance.headers = headers;
    bench.size = Some(size.into());
    bench.scale = scale;
    bench.arrange(json!({ "windows": [{ "number": 1, "root": tabs(kind) }] }));
    bench.feed(vec![named("Deck", 1, Channels::Stereo)]);
    bench.app.notice = None;
    bench
}

const KINDS: [&str; 8] = [
    "spectrogram",
    "mel",
    "bass",
    "spectrum",
    "waveform",
    "scope",
    "stereo",
    "meters",
];

/// Gives a panel a reference that has a name.
fn reference(bench: &mut Bench, panel: PanelId, number: usize) {
    bench.run(Command::On(panel, Action::CaptureReference));
    let id = bench
        .feed_lock()
        .live
        .references
        .running
        .as_ref()
        .unwrap()
        .id;
    let measured = crate::panels::compare::tests::profile(48_000, Projection::Stereo, |_| -22.0);
    let state = ProfileState::Done(Box::new(measured));
    bench.feed(vec![klangbild_core::Event::Profile { id, state }]);
    bench.settle();
    let entry = bench.feed_lock().live.references.all()[0].id.clone();
    bench.app.commands.push(Command::AskName(entry));
    bench.frame();
    bench.app.overlay = None;
    bench.run(Command::NameReference(format!("Reference {number}")));
    assert!(crate::live::wait_until(
        std::time::Duration::from_secs(5),
        || {
            bench.frame();
            bench.app.is_at_rest()
        }
    ));
    bench.settle();
}

fn open_options(bench: &mut Bench) {
    let id = panel(bench, MAIN, 0);
    bench.run(Command::On(id, Action::PanelOptions));
    for _ in 0..4 {
        bench.pass(MAIN, Vec::new());
    }
}

#[test]
fn all_options_can_be_reached_in_the_smallest_windows() {
    assert_eq!(
        KINDS.len() + 1,
        Kind::ALL.len(),
        "all but the audit, which has none"
    );
    let mut faults = BTreeMap::new();
    for kind in KINDS {
        for (size, scale) in SIZES {
            for headers in [Headers::Shown, Headers::Hidden] {
                // Without a header they only open from another corner.
                if headers == Headers::Hidden && size != SIZES[4].0 {
                    continue;
                }
                let mut bench = bench("options", kind, size, scale, headers);
                if kind == "spectrum" {
                    let id = panel(&bench, MAIN, 0);
                    bench.app.edit_graph(id, |view| view.compare = scale == 1.0);
                }
                let id = panel(&bench, MAIN, 0);
                if kind == "spectrum" && scale == 1.0 {
                    // Enough of them to be scrolled inside of the options.
                    for number in 0..9 {
                        reference(&mut bench, id, number);
                    }
                }
                bench.run(Command::On(id, Action::Channel(ChannelMode::Left)));
                bench.app.notice = None;
                open_options(&mut bench);
                // Rows of a list inside pass by with less room around them.
                let step = if kind == "spectrum" && scale == 1.0 {
                    5.0
                } else {
                    24.0
                };
                let (missing, count) = missing(&mut bench, step);
                let case = format!("{kind} {size:?} {scale} {headers:?}");
                assert!(count > 3 || !missing.is_empty(), "{case}: {count}");
                if !missing.is_empty() {
                    faults.insert(case, missing);
                }
            }
        }
    }
    assert!(faults.is_empty(), "{} cases: {faults:#?}", faults.len());
}

#[test]
fn the_heading_scrolls_away_with_the_options() {
    let mut bench = bench("heading", "spectrum", [180.0, 96.0], 1.0, Headers::Shown);
    open_options(&mut bench);
    let title = |bench: &mut Bench| {
        let (shapes, _) = bench.pass(MAIN, Vec::new());
        let mut texts = shapes.iter().rev().filter_map(|shape| match &shape.shape {
            eframe::egui::Shape::Text(it) if it.galley.text() == "Spectrum" => Some(
                it.galley
                    .rect
                    .translate(it.pos.to_vec2())
                    .intersect(shape.clip_rect),
            ),
            _ => None,
        });
        texts.next().filter(|it| it.is_positive())
    };
    scroll(&mut bench, 1.0e5);
    let at_first = title(&mut bench).expect("a heading at the top");
    assert!(
        at_first.left() >= 0.0 && at_first.width() > 40.0,
        "{at_first:?}"
    );
    scroll(&mut bench, -400.0);
    // The header of the panel has the same word, but is behind the popup.
    let popup = targets(&bench, true);
    assert!(popup.iter().any(|it| it.seen.is_positive()));
    let later = title(&mut bench);
    assert!(later.is_none_or(|it| it != at_first), "{later:?}");
}

#[test]
fn the_outermost_choices_take_real_clicks() {
    for kind in KINDS {
        for (size, scale) in SIZES {
            let mut bench = bench("clicks", kind, size, scale, Headers::Shown);
            open_options(&mut bench);
            scroll(&mut bench, 1.0e5);
            let choices = targets(&bench, true).into_iter();
            let choices: Vec<_> = choices.filter(|it| it.role == Role::RadioButton).collect();
            let has_none = ["stereo", "meters"].contains(&kind);
            assert_eq!(choices.is_empty(), has_none, "{kind}");
            let side = |at: fn(&Rect) -> f32| {
                let mut all = choices.clone();
                all.sort_by(|a, b| at(&a.rect).total_cmp(&at(&b.rect)));
                all
            };
            let (from_left, from_right) = (side(Rect::left), side(Rect::right));
            let left = from_left.iter().take(3).map(|it| (it, true));
            let right = from_right.iter().rev().take(3).map(|it| (it, false));
            for (choice, is_left) in left.chain(right) {
                let case = format!("{kind} {size:?} {scale}: {}", choice.name);
                // Another choice can take one away, such as those of a trigger.
                let is_there = |bench: &Bench| {
                    let all = targets(bench, true);
                    all.iter().any(|it| it.id == choice.id)
                };
                if !is_there(&bench) {
                    continue;
                }
                let target = find(&mut bench, choice.id);
                let target = target.unwrap_or_else(|| panic!("{case} is never there"));
                let edge = if is_left {
                    target.rect.left() + 0.5
                } else {
                    target.rect.right() - 0.5
                };
                click(&mut bench, Pos2::new(edge, target.rect.center().y));
                let mut now = targets(&bench, true).into_iter();
                let now = now.rfind(|it| it.id == choice.id);
                assert_eq!(
                    now.as_ref().and_then(|it| it.selected),
                    Some(true),
                    "{case}: {target:?} {now:?}"
                );
            }
        }
    }
}

/// Opens something else than options in a window with a spectrum. Returns whether it is there.
fn open(bench: &mut Bench, what: &str) -> bool {
    let by_name = |bench: &mut Bench, name: &str| {
        let mut all = targets(bench, false).into_iter();
        let found = all.rfind(|it| it.name.starts_with(name));
        if let Some(it) = &found {
            click(bench, it.seen.center());
        }
        found.is_some()
    };
    let ask = |bench: &mut Bench, command: Command| {
        // Nothing settles while a question has the keyboard.
        bench.app.commands.push(command);
        true
    };
    let id = panel(bench, MAIN, 0);
    let there = match what {
        "panel menu" => by_name(bench, "Panel menu"),
        "help" => by_name(bench, "Gestures and keys"),
        "layouts" => by_name(bench, "Layout"),
        "sources" => by_name(bench, "Source"),
        "add" => by_name(bench, "Add panel"),
        "palette" => ask(bench, Command::Action(Action::CommandPalette)),
        "settings" => ask(bench, Command::Action(Action::Settings)),
        "save as" => ask(bench, Command::Action(Action::SaveLayoutAs)),
        "path" => {
            let then = crate::launcher::Then::Reference(id);
            let prompt = crate::launcher::Prompt::path(then, "Overview");
            bench.app.overlay = Some((MAIN, crate::app::Overlay::Prompt(prompt)));
            true
        }
        "notice" => {
            let text = "The reference for \u{201c}A layout with a long name\u{201d} is ready. Its \
                        file does not say how long it should be. It is kept once it has a name";
            bench.app.notice = Some(Notice::offering(text, Offer::Unlock));
            bench.app.workspace.locked = true;
            true
        }
        _ => unreachable!(),
    };
    for _ in 0..4 {
        bench.pass(MAIN, Vec::new());
    }
    there
}

#[test]
fn nothing_else_that_opens_reaches_past_a_small_window() {
    let mut faults = BTreeMap::new();
    for what in [
        "panel menu",
        "help",
        "layouts",
        "sources",
        "add",
        "palette",
        "settings",
        "save as",
        "path",
        "notice",
    ] {
        let mut opened = 0;
        for (size, scale) in SIZES.into_iter().chain([([320.0, 180.0], 1.0)]) {
            let mut bench = bench("other", "spectrum", size, scale, Headers::Shown);
            if !open(&mut bench, what) {
                continue;
            }
            opened += 1;
            let (missing, count) = missing(&mut bench, 10.0);
            // The help has only text.
            if !missing.is_empty() || (count == 0 && what != "help") {
                faults.insert(format!("{what} {size:?} {scale}"), (count, missing));
            }
        }
        assert!(opened > 0, "{what} was never there");
    }
    assert!(faults.is_empty(), "{} cases: {faults:#?}", faults.len());
}

#[test]
fn options_close_as_they_did() {
    let mut bench = bench("close", "spectrum", [180.0, 96.0], 1.0, Headers::Shown);
    open_options(&mut bench);
    assert!(!targets(&bench, true).is_empty());
    for event in press(Key::Escape) {
        bench.pass(MAIN, vec![event]);
    }
    bench.settle();
    bench.pass(MAIN, Vec::new());
    assert!(targets(&bench, true).is_empty());
    let mut panels = bench.app.workspace.panels();
    assert!(panels.all(|it| matches!(it.view, View::Spectrum(_))));
}

#[test]
fn a_number_being_typed_is_one_step_whichever_window_is_drawn_in_between() {
    let mut bench = Bench::new("popup-typed");
    bench.ctx.enable_accesskit();
    bench.size = Some(vec2(900.0, 700.0));
    bench.arrange(json!({ "windows": [
        { "number": 1, "root": tabs("spectrum") },
        { "number": 2, "root": tabs("spectrum") },
    ] }));
    open_options(&mut bench);
    let value = |bench: &Bench| {
        let layout = serde_json::to_string(&bench.app.workspace.capture()).unwrap();
        layout.contains("\"min_hz\":40")
    };
    let fields = targets(&bench, true).into_iter();
    let mut fields = fields.filter(|it| it.role == Role::SpinButton);
    let field = fields.next().unwrap();
    click(&mut bench, field.rect.center());
    let steps = bench.app.history.steps;
    let keys = Modifiers::COMMAND;
    let all = Event::Key {
        key: Key::A,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: keys,
    };
    bench.pass(MAIN, vec![all]);
    for typed in ["4", "0"] {
        bench.pass(MAIN, vec![Event::Text(typed.to_owned())]);
        for _ in 0..4 {
            bench.pass(2, vec![Event::PointerMoved(Pos2::new(9.0, 9.0))]);
        }
        assert_eq!(bench.app.history.steps, steps, "{typed}");
    }
    for event in press(Key::Enter) {
        bench.pass(MAIN, vec![event]);
    }
    // The popup is still open, but nothing is being typed.
    bench.pass(MAIN, Vec::new());
    bench.settle();
    assert!(value(&bench), "{:?}", bench.app.workspace.capture());
    assert_eq!(bench.app.history.steps, steps + 1);

    // A field that is left open there holds up nothing here.
    click(&mut bench, field.rect.center());
    bench.app.in_use = 2;
    bench.pass(MAIN, vec![Event::WindowFocused(false)]);
    bench.app.commands.push(Command::Action(Action::LockLayout));
    bench.pass(2, vec![Event::WindowFocused(true)]);
    for _ in 0..4 {
        bench.pass(2, Vec::new());
    }
    assert_eq!(bench.app.settle, 0);
}
