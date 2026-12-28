//! The shares of split panels that the user asked for, apart from what fits at the moment.
//!
//! The dock holds the shares that were asked for, and everything that is saved or undone comes from
//! there. Only while it draws does it get what fits into the window. Afterwards each share goes back
//! to what it was, except for one that the user moved in that very pass.

use std::{collections::HashMap, ops::RangeInclusive};

use eframe::egui::{Rect, pos2, vec2};
use egui_dock::{DockState, Node, NodeIndex, SplitNode, SurfaceIndex};

use crate::layout::{Axis, Panel, PanelId, Places};

/// Width or height that a divider leaves to the panels on both of its sides.
const LEAST: f32 = 56.0;

type At = (SurfaceIndex, NodeIndex);

/// One divider in one pass.
struct Fit {
    asked: f32,
    shown: f32,
    /// What the dock gets for it.
    given: f32,
    limits: RangeInclusive<f32>,
}

/// What fitted when the dock was drawn last.
#[derive(Default)]
pub struct Fits {
    fits: HashMap<At, Fit>,
    /// The groups of panels, which tell whether the arrangement is still the same.
    groups: Vec<(At, Vec<PanelId>)>,
    /// Whether `given` differs by rounding errors where the shares do, so that a divider is known
    /// again wherever a dropped tab moves it to. That can move a line by a pixel.
    is_distinct: bool,
}

impl Fits {
    /// Draws the dock into an area with shares that fit there. Returns what they were.
    /// `may_drop` says that a tab can be dropped or closed in this pass.
    pub fn draw(
        dock: &mut DockState<Panel>,
        area: Rect,
        places: &Places,
        may_drop: bool,
        draw: impl FnOnce(&mut DockState<Panel>),
    ) -> Self {
        let mut fits = Self {
            groups: groups(dock),
            is_distinct: may_drop,
            ..Self::default()
        };
        for surface in surfaces(dock) {
            let root = if surface == SurfaceIndex::main() {
                area
            } else {
                let Some([x, y, width, height]) = places.get(&surface).copied() else {
                    continue;
                };
                Rect::from_min_size(pos2(x, y), vec2(width, height))
            };
            fits.fit(dock, (surface, NodeIndex::root()), root);
        }
        draw(dock);
        fits.take_back(dock);
        fits
    }

    fn fit(&mut self, dock: &mut DockState<Panel>, at: At, rect: Rect) {
        let Some((axis, split)) = split(dock, at) else {
            return;
        };
        let range = match axis {
            Axis::Row => rect.width(),
            Axis::Column => rect.height(),
        };
        let asked = split.fraction;
        let limits = limits(range);
        let shown = asked.clamp(*limits.start(), *limits.end());
        // Two that show the same can have been asked for differently, and one half is also what the
        // dock gives to a new divider.
        let is_taken = |given: f32| {
            let mut fits = self.fits.values();
            (given == 0.5 && asked != 0.5) || fits.any(|it| it.given == given && it.asked != asked)
        };
        let mut given = shown;
        while self.is_distinct && is_taken(given) {
            given = given.next_down();
        }
        split.fraction = given;
        let (first, second) = match axis {
            Axis::Row => rect.split_left_right_at_fraction(shown),
            Axis::Column => rect.split_top_bottom_at_fraction(shown),
        };
        let fit = Fit {
            asked,
            shown,
            given,
            limits,
        };
        self.fits.insert(at, fit);
        self.fit(dock, (at.0, at.1.left()), first);
        self.fit(dock, (at.0, at.1.right()), second);
    }

    fn take_back(&self, dock: &mut DockState<Panel>) {
        let is_moved = groups(dock) != self.groups;
        for surface in surfaces(dock) {
            for node in 0..dock[surface].len() {
                let at = (surface, NodeIndex(node));
                let Some((_, split)) = split(dock, at) else {
                    continue;
                };
                let here = self.fits.get(&at);
                let known = if is_moved {
                    // One that is not known came with the tab that was dropped.
                    let mut fits = self.fits.values();
                    fits.find(|fit| fit.given == split.fraction)
                } else {
                    here.filter(|fit| fit.given == split.fraction)
                };
                if let Some(fit) = known {
                    split.fraction = fit.asked;
                } else if let Some(fit) = here.filter(|_| !is_moved) {
                    let (start, end) = (*fit.limits.start(), *fit.limits.end());
                    let wanted = split.fraction.clamp(start, end);
                    // Pushed against its limit it stays where it is, also for later.
                    let is_same = wanted == fit.shown && split.fraction != 0.5;
                    split.fraction = if is_same { fit.asked } else { wanted };
                }
            }
        }
    }

    /// The share of a panel after a step from what is on screen, or `None` if it cannot go there.
    pub fn step(&self, dock: &DockState<Panel>, id: PanelId, axis: Axis, step: f32) -> Option<f32> {
        let path = dock.find_tab_from(|panel| panel.id == id)?;
        let mut node = path.node;
        loop {
            let parent = node.parent()?;
            let split = match &dock[path.surface][parent] {
                Node::Horizontal(split) if axis == Axis::Row => Some(split),
                Node::Vertical(split) if axis == Axis::Column => Some(split),
                _ => None,
            };
            if let Some(split) = split {
                // An arrangement that was not drawn yet has nothing but what was asked for.
                let fit = self.fits.get(&(path.surface, parent));
                let shown = fit.map_or(split.fraction, |fit| fit.shown);
                let limits = fit.map_or(0.0..=1.0, |fit| fit.limits.clone());
                let is_first = node == parent.left();
                let step = if is_first { step } else { -step };
                let wanted = (shown + step).clamp(*limits.start(), *limits.end());
                let share = if is_first { wanted } else { 1.0 - wanted };
                return (wanted != shown).then_some(share);
            }
            node = parent;
        }
    }
}

/// The part of a line for the first side of a divider. A line that is too short for two panels has
/// more freedom again, because no share would be right there.
fn limits(range: f32) -> RangeInclusive<f32> {
    if range <= 0.0 {
        return 0.0..=1.0;
    }
    let least = (LEAST / range).min(1.0);
    least.min(1.0 - least)..=least.max(1.0 - least)
}

fn split(dock: &mut DockState<Panel>, (surface, node): At) -> Option<(Axis, &mut SplitNode)> {
    if node.0 >= dock[surface].len() {
        return None;
    }
    match &mut dock[surface][node] {
        Node::Horizontal(split) => Some((Axis::Row, split)),
        Node::Vertical(split) => Some((Axis::Column, split)),
        _ => None,
    }
}

fn surfaces(dock: &DockState<Panel>) -> Vec<SurfaceIndex> {
    let surfaces = dock.iter_surfaces_indexed();
    let there = surfaces.filter(|(_, surface)| surface.node_tree().is_some());
    there.map(|(index, _)| index).collect()
}

fn groups(dock: &DockState<Panel>) -> Vec<(At, Vec<PanelId>)> {
    let leaves = dock.iter_leaves().map(|(path, leaf)| {
        let panels = leaf.tabs.iter().map(|panel| panel.id);
        ((path.surface, path.node), panels.collect())
    });
    leaves.collect()
}

#[cfg(test)]
mod tests {
    use eframe::egui::{Event, Modifiers, PointerButton, Pos2, Rect, pos2, vec2};
    use egui_dock::{NodeIndex, SurfaceIndex};
    use serde_json::{Value, json};

    use crate::{
        action::Action,
        app::tests::Bench,
        command::Command,
        cursor::tests::{panel, split, tabs, texts},
        document,
        layout::{Axis, Kind, MAIN, Panel, PanelId, Side, View},
        settings::Headers,
    };

    const FULL: [f32; 2] = [1600.0, 900.0];
    /// Too small for the shares below in both directions.
    const SMALL: [f32; 2] = [320.0, 240.0];
    /// No panel gets smaller than this by a divider, as long as there is room for two of them.
    const LEAST: f32 = 56.0;
    const ASKED: [f32; 4] = [0.852_823_44, 0.770_783_6, 0.91, 0.732_911_05];

    /// A layout as somebody has it who moved every divider.
    fn asked() -> Value {
        let at = |ratio: f32, axis, first, second| {
            let mut node = split(axis, first, second);
            node["ratio"] = json!(ratio);
            node
        };
        let pictures = at(ASKED[2], "row", tabs("spectrogram"), tabs("spectrum"));
        let left = at(ASKED[1], "column", pictures, tabs("scope"));
        let right = at(ASKED[3], "column", tabs("stereo"), tabs("meters"));
        at(ASKED[0], "row", left, right)
    }

    /// All dividers from the outside to the inside, first sides first.
    fn ratios(layout: &impl serde::Serialize) -> Vec<f32> {
        fn walk(value: &Value, out: &mut Vec<f32>) {
            match value {
                Value::Object(map) => {
                    out.extend(map.get("ratio").map(|it| it.as_f64().unwrap() as f32));
                    let order = ["windows", "root", "floating", "first", "second"];
                    let inner = order.into_iter().filter_map(|key| map.get(key));
                    inner.for_each(|it| walk(it, out));
                }
                Value::Array(list) => list.iter().for_each(|it| walk(it, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        walk(&serde_json::to_value(layout).unwrap(), &mut out);
        out
    }

    fn now(bench: &Bench) -> Vec<f32> {
        ratios(&bench.app.workspace.capture())
    }

    fn size(bench: &mut Bench, [width, height]: [f32; 2]) {
        bench.size = Some(vec2(width, height));
        let windows = bench.app.workspace.windows.iter();
        let numbers: Vec<_> = windows.map(|window| window.number).collect();
        for _ in 0..3 {
            for number in &numbers {
                bench.pass(*number, Vec::new());
            }
        }
        bench.settle();
    }

    /// The layout above as one of the user, which is saved as it is.
    fn bench(name: &str) -> Bench {
        let mut bench = Bench::new(&format!("shares-{name}"));
        bench.size = Some(FULL.into());
        bench.arrange(json!({ "windows": [{ "number": 1, "root": asked() }] }));
        bench.run(Command::SaveAs("Mine".to_owned()));
        size(&mut bench, FULL);
        assert_eq!(now(&bench), ASKED);
        assert!(!bench.app.document.current().is_modified());
        bench
    }

    fn scope(bench: &Bench) -> PanelId {
        let mut panels = bench.app.workspace.panels();
        panels.find(|it| it.view.kind() == Kind::Scope).unwrap().id
    }

    /// Where a node of the main surface was drawn.
    fn rect(bench: &Bench, node: NodeIndex) -> Rect {
        let window = bench.app.workspace.window(MAIN).unwrap();
        window.dock[SurfaceIndex::main()][node].rect().unwrap()
    }

    fn groups(bench: &Bench, number: u32) -> Vec<Rect> {
        let window = bench.app.workspace.window(number).unwrap();
        window
            .dock
            .iter_leaves()
            .map(|(_, leaf)| leaf.rect)
            .collect()
    }

    fn button(at: Pos2, pressed: bool) -> Event {
        Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        }
    }

    fn drag(bench: &mut Bench, number: u32, from: Pos2, to: Pos2) {
        bench.pass(number, vec![Event::PointerMoved(from)]);
        bench.pass(number, vec![button(from, true)]);
        for step in 1..=8 {
            let at = from + (to - from) * (step as f32 / 8.0);
            bench.pass(number, vec![Event::PointerMoved(at)]);
        }
        bench.pass(number, vec![button(to, false)]);
        bench.pass(number, vec![Event::PointerGone]);
        bench.record();
    }

    /// The divider below the pictures on the left, away from all others.
    fn below_the_pictures(bench: &Bench) -> Pos2 {
        let above = rect(bench, NodeIndex::root().left().left());
        pos2(above.left() + above.width() * 0.25, above.bottom())
    }

    fn close(actual: f32, expected: f32) {
        assert!(
            (actual - expected).abs() < 0.004,
            "{actual} is not {expected}"
        );
    }

    #[test]
    fn no_size_of_a_window_changes_what_was_asked_for() {
        for (scale, zoom) in [(1.0, 1.0), (1.25, 1.0), (1.0, 2.0)] {
            let mut bench = bench("sweep");
            bench.app.document.settings.appearance.scale = zoom;
            bench.scale = scale;
            size(&mut bench, FULL);
            let before = bench.app.document.to_json();
            let steps = bench.app.history.steps;
            for width in [180, 211, 260, 320, 399, 480, 640, 900, 1600] {
                for height in [100, 131, 160, 180, 240, 360, 480, 600, 900] {
                    let small = [width as f32, height as f32].map(|it| it / scale / zoom);
                    size(&mut bench, small);
                    assert_eq!(now(&bench), ASKED, "{small:?}");
                    assert!(!bench.app.document.current().is_modified(), "{small:?}");
                }
                size(&mut bench, FULL);
                assert_eq!(bench.app.document.to_json(), before, "{width}");
            }
            assert_eq!(bench.app.history.steps, steps, "nothing to undo");
        }
    }

    #[test]
    fn panels_keep_their_least_size_and_come_back_exactly() {
        let mut bench = bench("fits");
        let full = groups(&bench, MAIN);
        for small in [SMALL, [480.0, 200.0], [260.0, 900.0]] {
            size(&mut bench, small);
            let areas = groups(&bench, MAIN);
            let least = |side: fn(&Rect) -> f32| areas.iter().map(side).fold(f32::MAX, f32::min);
            // The line between two panels takes a point from them.
            assert!(least(Rect::width) > LEAST - 1.5, "{small:?}: {areas:?}");
            assert!(least(Rect::height) > LEAST - 1.5, "{small:?}: {areas:?}");
            size(&mut bench, FULL);
            assert_eq!(groups(&bench, MAIN), full);
        }
    }

    #[test]
    fn a_first_picture_that_is_small_has_room_for_all() {
        let mut bench = bench("first");
        size(&mut bench, SMALL);
        let settled = groups(&bench, MAIN);
        // As after a start: nothing was drawn yet.
        let layout = bench.app.document.current().working();
        bench.app.workspace.apply(&layout);
        bench.pass(MAIN, Vec::new());
        assert_eq!(groups(&bench, MAIN), settled);
        assert_eq!(now(&bench), ASKED);
    }

    #[test]
    fn dragging_a_divider_in_a_small_window_changes_that_one_only() {
        let mut bench = bench("drag");
        size(&mut bench, SMALL);
        let steps = bench.app.history.steps;
        let from = below_the_pictures(&bench);
        let height = rect(&bench, NodeIndex::root().left()).height();
        drag(&mut bench, MAIN, from, from - vec2(0.0, 40.0));
        let after = now(&bench);
        // From where it was on screen.
        close(after[1], 1.0 - LEAST / height - 40.0 / height);
        assert_eq!(
            [after[0], after[2], after[3]],
            [ASKED[0], ASKED[2], ASKED[3]]
        );
        assert!(bench.app.document.current().is_modified());
        assert_eq!(bench.app.history.steps, steps + 1);
        size(&mut bench, FULL);
        assert_eq!(now(&bench), after);

        size(&mut bench, SMALL);
        bench.act(Action::Undo);
        assert_eq!(now(&bench), ASKED);
        assert!(!bench.app.document.current().is_modified());
        bench.act(Action::Redo);
        assert_eq!(now(&bench), after);
    }

    #[test]
    fn a_divider_that_cannot_move_on_changes_nothing() {
        let mut bench = bench("against");
        size(&mut bench, SMALL);
        let from = below_the_pictures(&bench);
        drag(&mut bench, MAIN, from, from + vec2(0.0, 40.0));
        assert_eq!(now(&bench), ASKED);
        // Nor does a key that asks for the same.
        let scope = scope(&bench);
        for _ in 0..3 {
            bench.run(Command::On(scope, Action::Resize(Side::Above)));
        }
        assert_eq!(now(&bench), ASKED);
        // The other way it moves at once.
        bench.run(Command::On(scope, Action::Resize(Side::Below)));
        let height = rect(&bench, NodeIndex::root().left()).height();
        let after = now(&bench);
        close(after[1], 1.0 - LEAST / height - 0.03);
        assert_eq!(
            [after[0], after[2], after[3]],
            [ASKED[0], ASKED[2], ASKED[3]]
        );
    }

    #[test]
    fn a_double_click_halves_one_divider() {
        let mut bench = bench("halves");
        size(&mut bench, SMALL);
        let at = below_the_pictures(&bench);
        bench.pass(MAIN, vec![Event::PointerMoved(at)]);
        for pressed in [true, false, true, false] {
            bench.pass(MAIN, vec![button(at, pressed)]);
        }
        bench.record();
        assert_eq!(now(&bench), [ASKED[0], 0.5, ASKED[2], ASKED[3]]);
    }

    #[test]
    fn typed_shares_count_whatever_fits() {
        let mut bench = bench("typed");
        size(&mut bench, SMALL);
        let scope = scope(&bench);
        bench.run(Command::Share(scope, Axis::Column, 0.05));
        let expected = [ASKED[0], 0.95, ASKED[2], ASKED[3]];
        assert_eq!(now(&bench), expected);
        size(&mut bench, FULL);
        assert_eq!(now(&bench), expected);
        // Together with one that nobody touched.
        size(&mut bench, SMALL);
        bench.act(Action::Equalize);
        size(&mut bench, FULL);
        let equal = now(&bench);
        assert_eq!(equal[1..], [0.5; 3]);
        close(equal[0], 2.0 / 3.0);
    }

    #[test]
    fn the_menu_shows_the_shares_that_were_asked_for() {
        // Too narrow for the shares, but high enough for the menu.
        for area in [FULL, [320.0, 900.0]] {
            let mut bench = bench("menu");
            size(&mut bench, area);
            let at =
                rect(&bench, NodeIndex::root().left().right()).center_bottom() - vec2(0.0, 8.0);
            let button = |pressed| Event::PointerButton {
                pos: at,
                button: PointerButton::Secondary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            bench.pass(MAIN, vec![Event::PointerMoved(at)]);
            bench.pass(MAIN, vec![button(true)]);
            bench.pass(MAIN, vec![button(false)]);
            let mut shapes = Vec::new();
            for _ in 0..4 {
                shapes = bench.pass(MAIN, Vec::new()).0;
            }
            let shown = texts(&shapes).join("|").replace('\u{a0}', " ");
            for expected in ["85 %", "23 %"] {
                assert!(shown.contains(expected), "{area:?}: {shown}");
            }
            assert_eq!(now(&bench), ASKED);
        }
    }

    #[test]
    fn all_that_happens_in_a_small_window_keeps_the_shares() {
        let mut bench = bench("life");
        size(&mut bench, SMALL);
        let id = panel(&bench, MAIN, 0);
        for _ in 0..2 {
            bench.run(Command::On(id, Action::Maximize));
            size(&mut bench, [260.0, 160.0]);
        }
        assert_eq!(now(&bench), ASKED);
        for _ in 0..2 {
            bench.act(Action::Freeze);
            size(&mut bench, SMALL);
        }
        for headers in [Headers::Hidden, Headers::Hover, Headers::Shown] {
            bench.app.document.settings.appearance.headers = headers;
            size(&mut bench, SMALL);
        }
        for name in ["Overview", "Mine"] {
            bench.run(Command::Layout(name.to_owned()));
            size(&mut bench, [260.0, 160.0]);
        }
        assert_eq!(now(&bench), ASKED);
        assert!(!bench.app.document.current().is_modified());

        // Saved and exported as it was asked for, with a copy of a panel or without.
        for copies in 0..2 {
            let layout = bench.app.workspace.capture();
            let expected = if copies == 0 {
                ASKED.to_vec()
            } else {
                vec![ASKED[0], ASKED[1], ASKED[2], ASKED[3], 0.5]
            };
            let text = document::export("Mine", &layout);
            let exported: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(ratios(&exported["layout"]), expected);
            assert_eq!(ratios(&layout), expected);
            bench.act(Action::SaveLayout);
            size(&mut bench, SMALL);
            let text = bench.app.document.to_json();
            let again = document::Document::parse(&text, &mut Vec::new()).unwrap();
            assert_eq!(ratios(&again.current().working()), expected);
            bench.app.workspace.apply(&again.current().working());
            size(&mut bench, SMALL);
            assert_eq!(now(&bench), expected);
            if copies == 0 {
                let id = panel(&bench, MAIN, 1);
                bench.app.workspace.focus(MAIN, id);
                // Beside the panel, because there is no room for that by itself.
                let copy = Panel::new(View::new(Kind::Mel));
                let beside = bench.app.workspace.edit(MAIN, |space| {
                    space.add_beside(id, Side::Right, copy);
                });
                beside.unwrap();
                bench.record();
            }
        }
        let id = panel(&bench, MAIN, 0);
        let before = now(&bench);
        bench.run(Command::On(id, Action::DuplicatePanel));
        size(&mut bench, SMALL);
        assert_eq!(now(&bench), before, "a copy in the same group");
    }

    #[test]
    fn detached_windows_and_floating_groups_keep_their_shares() {
        let root = |kind| tabs(kind);
        let column = |ratio: f32, a, b| {
            let mut node = split("column", root(a), root(b));
            node["ratio"] = json!(ratio);
            node
        };
        let layout = json!({ "windows": [
            { "number": 1, "root": column(0.05, "spectrogram", "scope"), "floating": [{
                "rect": [40.0, 60.0, 200.0, 170.0],
                "root": column(0.9, "stereo", "meters"),
            }] },
            { "number": 2, "root": column(0.95, "mel", "bass") },
        ] });
        let mut bench = Bench::new("shares-windows");
        bench.size = Some(FULL.into());
        bench.arrange(layout);
        let expected = [0.05, 0.9, 0.95];
        for area in [FULL, SMALL, [180.0, 100.0], [700.0, 300.0], FULL] {
            size(&mut bench, area);
            assert_eq!(now(&bench), expected, "{area:?}");
        }
        assert!(bench.rest(), "nothing keeps it busy");

        // The dividers work there as well, each for itself.
        size(&mut bench, [500.0, 300.0]);
        let above = groups(&bench, 2)[0];
        let from = pos2(above.center().x, above.bottom());
        drag(&mut bench, 2, from, from - vec2(0.0, 60.0));
        let after = now(&bench);
        assert_eq!(after[..2], expected[..2]);
        close(after[2], 1.0 - (LEAST + 60.0) / 300.0);
        let floating = groups(&bench, MAIN)[2];
        let from = pos2(floating.center().x, floating.bottom());
        drag(&mut bench, MAIN, from, from - vec2(0.0, 20.0));
        let last = now(&bench);
        assert_eq!([last[0], last[2]], [after[0], after[2]]);
        assert!(last[1] < 0.75 && last[1] > 0.3, "{last:?}");
    }

    #[test]
    fn a_tab_that_is_dropped_in_a_small_window_changes_no_other_share() {
        for is_beside in [true, false] {
            let mut bench = bench("drop");
            size(&mut bench, [360.0, 300.0]);
            // The tab of the oscilloscope to the lower half of the panel for stereo.
            let from = rect(&bench, NodeIndex::root().left().right()).min + vec2(24.0, 14.0);
            let over = rect(&bench, NodeIndex::root().right().left());
            let to = if is_beside {
                pos2(over.center().x, over.bottom() - 8.0)
            } else {
                over.center()
            };
            drag(&mut bench, MAIN, from, to);
            let after = now(&bench);
            let mut left = after.clone();
            // It leaves its place, and the divider beside that is gone.
            for kept in [ASKED[0], ASKED[2], ASKED[3]] {
                let at = left.iter().position(|it| *it == kept);
                left.remove(at.unwrap_or_else(|| panic!("{kept}: {after:?}")));
            }
            assert!(left.is_empty() || left == [0.5], "{after:?}");
            assert!(after != ASKED, "it was dropped");
            size(&mut bench, FULL);
            assert_eq!(now(&bench), after);
        }
    }

    #[test]
    fn two_dividers_that_look_the_same_keep_different_shares_when_a_tab_is_dropped() {
        // Both columns are at their limit here, and the drop changes the place of one of them.
        for _ in 0..12 {
            let mut bench = bench("same");
            size(&mut bench, [360.0, 240.0]);
            let [left, right] = [NodeIndex::root().left(), NodeIndex::root().right()];
            let bottom = |node: NodeIndex| rect(&bench, node.left()).bottom();
            assert_eq!(bottom(left), bottom(right));
            let from = rect(&bench, left.left().left()).min + vec2(24.0, 14.0);
            let to = rect(&bench, left.left().right()).center();
            drag(&mut bench, MAIN, from, to);
            assert_eq!(now(&bench), [ASKED[0], ASKED[1], ASKED[3]]);
        }
    }

    #[test]
    fn a_floating_group_that_the_window_makes_smaller_fits_without_another_reason_to_draw() {
        let mut node = split("column", tabs("stereo"), tabs("meters"));
        node["ratio"] = json!(0.9);
        let mut bench = Bench::new("shares-floating");
        bench.size = Some(FULL.into());
        bench.arrange(
            json!({ "windows": [{ "number": 1, "root": tabs("scope"), "floating": [{
            "rect": [40.0, 60.0, 300.0, 600.0], "root": node,
        }] }] }),
        );
        size(&mut bench, FULL);
        for area in [[700.0, 260.0], FULL, [260.0, 200.0], [700.0, 420.0]] {
            bench.size = Some(area.into());
            bench.pass(MAIN, Vec::new());
            for _ in 0..20 {
                if bench.is_asked(MAIN) {
                    bench.pass(MAIN, Vec::new());
                }
            }
            let quiet = groups(&bench, MAIN);
            for _ in 0..3 {
                bench.pass(MAIN, Vec::new());
            }
            assert_eq!(groups(&bench, MAIN), quiet);
            assert!(quiet[2].height() > LEAST - 1.5, "{quiet:?}");
        }
    }

    /// Two windows with a divider each.
    fn pair(name: &str) -> Bench {
        let root = |a, b| split("column", tabs(a), tabs(b));
        let mut bench = Bench::new(&format!("shares-{name}"));
        bench.size = Some(vec2(700.0, 500.0));
        bench.arrange(json!({ "windows": [
            { "number": 1, "root": root("spectrogram", "scope") },
            { "number": 2, "root": root("mel", "bass") },
        ] }));
        bench.settle();
        bench
    }

    #[test]
    fn one_drag_is_one_step_whichever_window_is_drawn_in_between() {
        for (dragged, other) in [(MAIN, 2), (2, MAIN)] {
            let mut bench = pair("steps");
            let (before, steps) = (now(&bench), bench.app.history.steps);
            let above = groups(&bench, dragged)[0];
            let from = pos2(above.center().x, above.bottom());
            bench.pass(dragged, vec![Event::PointerMoved(from)]);
            bench.pass(dragged, vec![button(from, true)]);
            for step in 1..=8 {
                let at = from - vec2(0.0, 10.0 * step as f32);
                bench.pass(dragged, vec![Event::PointerMoved(at)]);
                for _ in 0..4 {
                    // The pointer passes over it as well.
                    bench.pass(other, vec![Event::PointerMoved(at)]);
                }
                assert_eq!(bench.app.history.steps, steps, "{dragged}: still held");
            }
            bench.pass(dragged, vec![button(from - vec2(0.0, 80.0), false)]);
            bench.settle();
            assert_eq!(bench.app.history.steps, steps + 1, "{dragged}");
            let after = now(&bench);
            assert!(after != before);
            bench.act(Action::Undo);
            assert_eq!(now(&bench), before, "{dragged}");
            bench.act(Action::Redo);
            assert_eq!(now(&bench), after, "{dragged}");
        }
    }

    #[test]
    fn a_reference_arriving_during_a_drag_does_not_split_it() {
        use crate::{
            cursor::tests::{named, panel},
            layout::View,
            panels::compare::tests::profile,
        };
        use klangbild_core::{Channels, Event as EngineEvent, ProfileState, Projection};

        let mut bench = pair("reference-during-drag");
        bench.arrange(json!({ "windows": [
            { "number": 1, "root": split("column", tabs("spectrum"), tabs("scope")) },
            { "number": 2, "root": split("column", tabs("mel"), tabs("bass")) },
        ] }));
        bench.feed(vec![named("Synth", 1, Channels::Stereo)]);
        let owner = panel(&bench, MAIN, 0);
        bench.run(Command::On(owner, Action::CaptureReference));
        bench.settle();
        let job = bench
            .feed_lock()
            .live
            .references
            .running
            .as_ref()
            .unwrap()
            .id;
        let (before, steps) = (now(&bench), bench.app.history.steps);
        let top = groups(&bench, 2)[0];
        let from = pos2(top.center().x, top.bottom());
        bench.pass(2, vec![Event::PointerMoved(from)]);
        bench.pass(2, vec![button(from, true)]);
        bench.pass(2, vec![Event::PointerMoved(from - vec2(0.0, 40.0))]);
        assert_ne!(now(&bench), before);
        bench.feed(vec![EngineEvent::Profile {
            id: job,
            state: ProfileState::Done(Box::new(profile(48_000, Projection::Stereo, |_| -22.0))),
        }]);
        bench.pass(MAIN, Vec::new());
        assert_eq!(
            bench.app.history.steps, steps,
            "no partial drag was recorded"
        );
        let to = from - vec2(0.0, 100.0);
        bench.pass(2, vec![Event::PointerMoved(to)]);
        bench.pass(2, vec![button(to, false)]);
        bench.settle();
        let after = now(&bench);
        let reference = |bench: &Bench| {
            let panel = bench
                .app
                .workspace
                .panels()
                .find(|panel| panel.id == owner)
                .unwrap();
            match &panel.view {
                View::Spectrum(view) => view.reference.clone(),
                _ => panic!("expected a spectrum"),
            }
        };
        let result = reference(&bench).expect("attached to the requesting panel");
        assert_eq!(bench.app.history.steps, steps + 2);
        bench.act(Action::Undo);
        assert_eq!(now(&bench), after);
        assert!(reference(&bench).is_none());
        assert!(bench.feed_lock().live.references.find(&result.id).is_some());
        bench.act(Action::Undo);
        assert_eq!(now(&bench), before);
        bench.act(Action::Redo);
        assert_eq!(now(&bench), after);
        bench.act(Action::Redo);
        assert_eq!(reference(&bench), Some(result));
    }

    #[test]
    fn a_window_that_closes_during_a_drag_holds_nothing_up() {
        let mut bench = pair("closes");
        let above = groups(&bench, 2)[0];
        let from = pos2(above.center().x, above.bottom());
        bench.pass(2, vec![Event::PointerMoved(from)]);
        bench.pass(2, vec![button(from, true)]);
        bench.pass(2, vec![Event::PointerMoved(from - vec2(0.0, 40.0))]);
        bench.closing = vec![2];
        bench.frame();
        bench.closing.clear();
        assert!(bench.app.workspace.window(2).is_none());
        // It would never end if something still waited for the button.
        for _ in 0..20 {
            bench.pass(MAIN, Vec::new());
        }
        assert_eq!(bench.app.settle, 0);
    }

    #[test]
    fn every_built_in_layout_keeps_its_shares_in_small_windows() {
        let names: Vec<_> = crate::layout::BUILTIN.to_vec();
        for (scale, zoom) in [(1.0, 1.0), (1.25, 1.0), (1.0, 2.0)] {
            let mut bench = Bench::new("shares-built-in");
            bench.app.document.settings.appearance.scale = zoom;
            bench.scale = scale;
            let mut windows = Vec::new();
            for name in &names {
                size(&mut bench, FULL);
                bench.run(Command::Layout((*name).to_owned()));
                size(&mut bench, FULL);
                windows.push(bench.app.workspace.windows.len());
                let asked = now(&bench);
                let built = crate::layout::builtin(name).unwrap();
                assert_eq!(asked, ratios(&built), "{name}");
                let before = bench.app.document.to_json();
                let steps = bench.app.history.steps;
                let sizes = [
                    [180.0, 100.0],
                    [260.0, 160.0],
                    [320.0, 180.0],
                    [320.0, 900.0],
                    [1600.0, 131.0],
                    [480.0, 360.0],
                    [640.0, 480.0],
                    [900.0, 600.0],
                ];
                let sizes = sizes.map(|area| area.map(|it: f32| it / scale / zoom));
                for small in sizes {
                    size(&mut bench, small);
                    assert_eq!(now(&bench), asked, "{name} {small:?}");
                    let is_modified = bench.app.document.current().is_modified();
                    assert!(!is_modified, "{name} {small:?}");
                }
                size(&mut bench, FULL);
                assert_eq!(bench.app.document.to_json(), before, "{name}");
                assert_eq!(bench.app.history.steps, steps, "{name}");
                // Chosen while the window is that small already.
                for small in sizes {
                    bench.run(Command::Layout("Overview".to_owned()));
                    size(&mut bench, small);
                    bench.run(Command::Layout((*name).to_owned()));
                    size(&mut bench, small);
                    assert_eq!(now(&bench), asked, "{name} {small:?} chosen there");
                    assert!(!bench.app.document.current().is_modified());
                }
            }
            let pairs = windows.iter().filter(|count| **count == 2).count();
            assert!(pairs >= 2, "Master and Two windows: {windows:?}");
        }
    }

    #[test]
    fn a_layout_with_two_windows_keeps_the_shares_of_both() {
        let mut bench = bench("sweep-two");
        let mut second = asked();
        second["ratio"] = json!(0.05);
        bench.arrange(json!({ "windows": [
            { "number": 1, "root": asked() },
            { "number": 2, "root": second },
        ] }));
        bench.run(Command::SaveAs("Pair of mine".to_owned()));
        size(&mut bench, FULL);
        let expected = [&ASKED[..], &[0.05], &ASKED[1..]].concat();
        assert_eq!(now(&bench), expected);
        let before = bench.app.document.to_json();
        for width in [180.0, 260.0, 320.0, 480.0, 900.0] {
            for height in [100.0, 160.0, 240.0, 600.0] {
                // One of them alone gets small, as on a tiling desktop.
                for number in [MAIN, 2] {
                    bench.size = Some(vec2(width, height));
                    for _ in 0..3 {
                        bench.pass(number, Vec::new());
                    }
                    bench.size = Some(FULL.into());
                    bench.pass(if number == MAIN { 2 } else { MAIN }, Vec::new());
                    bench.settle();
                    assert_eq!(now(&bench), expected, "{number}: {width}x{height}");
                }
            }
        }
        size(&mut bench, FULL);
        assert!(!bench.app.document.current().is_modified());
        assert_eq!(bench.app.document.to_json(), before);
    }
}
