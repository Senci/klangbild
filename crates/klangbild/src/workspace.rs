//! The windows on screen and the operations on them.

use std::collections::HashMap;

use eframe::egui::{Context, Id, LayerId, Order, Rect, Vec2, pos2, vec2};
use egui_dock::{DockState, Surface, SurfaceIndex};

use crate::{
    layout::{
        Axis, Layout, MAIN, MAX_PANELS, MAX_WINDOWS, Node, Panel, PanelId, Places, Renewed, Side,
        Space, View, WindowLayout, free_number, window_size,
    },
    settings::{OnClose, SPAN_RANGE},
    shares::Fits,
};

const REOPENABLE: usize = 20;

/// Why a change was refused. Nothing has changed then.
pub type Refused = &'static str;

const TOO_DEEP: Refused = "There are too many splits inside each other here";
const TOO_MANY_PANELS: Refused = "A layout holds up to 48 panels";
const TOO_MANY_WINDOWS: Refused = "A layout holds up to 16 windows";
const NO_WINDOW: Refused = "This window is closed";

pub struct Window {
    pub number: u32,
    pub dock: DockState<Panel>,
    /// What is saved, independent of the current window bounds.
    places: Places,
    /// What actually fitted, for laying out the splits in the next pass.
    shown_places: Places,
    fits: Fits,
    bounds: Option<(Rect, f32)>,
    /// Size asked for when the window opens. It stays constant, so that a resize by the
    /// compositor is never undone.
    pub requested: Vec2,
    pub size: Vec2,
    /// Hides everything but the signal.
    pub bare: bool,
    /// Shows one panel only, until restored.
    pub maximized: Option<PanelId>,
    /// Whether the window keeps itself open; see `app::keep_open`.
    pub adopted: bool,
}

impl Window {
    fn new(layout: &WindowLayout) -> Self {
        let size = Vec2::from(layout.size);
        let (dock, places) = layout.space.to_dock(None);
        Self {
            number: layout.number,
            dock,
            places,
            shown_places: Places::new(),
            fits: Fits::default(),
            bounds: None,
            requested: size,
            size,
            bare: layout.bare,
            maximized: None,
            adopted: false,
        }
    }

    pub fn space(&self) -> Space {
        Space::from_dock(&self.dock, &self.places)
    }

    /// Lets the dock draw into an area, with shares that fit there. Those that the user asked for
    /// stay, unless a divider is dragged.
    pub fn draw(&mut self, ctx: &Context, area: Rect, draw: impl FnOnce(&mut DockState<Panel>)) {
        let may_drop = ctx.input(|input| input.pointer.any_released());
        let bounds = Some((area, ctx.pixels_per_point()));
        let refit = self.bounds != bounds;
        if refit {
            self.bounds = bounds;
            for (surface, [x, y, w, h]) in &self.places {
                if let Some(state) = self.dock.get_window_state_mut(*surface) {
                    state.set_position(pos2(*x, *y)).set_size(vec2(*w, *h));
                }
            }
        }
        self.fits = Fits::draw(&mut self.dock, area, &self.shown_places, may_drop, draw);
        self.note_places(ctx, refit);
    }

    /// Fits are transient. Only a new group or a gesture on the window itself sets its request.
    fn note_places(&mut self, ctx: &Context, refit: bool) {
        if refit {
            // egui can constrain the position using the old size in the first pass.
            for (surface, [x, y, ..]) in &self.places {
                if let Some(state) = self.dock.get_window_state_mut(*surface) {
                    state.set_position(pos2(*x, *y));
                    ctx.request_repaint();
                }
            }
        }
        let gesture = ctx.dragged_id().or_else(|| ctx.drag_stopped_id());
        let mut places = Places::new();
        let mut shown = Places::new();
        for (surface, node) in self.dock.iter_surfaces_indexed() {
            if !matches!(node, Surface::Window(..)) {
                continue;
            }
            // The dock draws them as egui windows with this ID.
            let id = Id::unique(format!("window {surface:?}"));
            let drawn = ctx.memory(|memory| {
                // egui also remembers windows that are gone.
                let layer = LayerId::new(Order::Middle, id);
                let visible = memory.areas().is_visible(&layer);
                memory.area_rect(id).filter(|_| visible)
            });
            let drawn = drawn.filter(|rect| rect.is_finite() && rect.is_positive());
            let fitted = drawn.map(|rect| [rect.left(), rect.top(), rect.width(), rect.height()]);
            let previous = self.shown_places.get(&surface);
            let asked = self.places.get(&surface).copied();
            if let Some(mut asked) = asked.or(fitted) {
                if !refit && let (Some(drag), Some(before), Some(now)) = (gesture, previous, fitted)
                {
                    for (i, editable) in floating_edit(surface, drag).into_iter().enumerate() {
                        if editable && before[i] != now[i] {
                            asked[i] = now[i];
                        }
                    }
                }
                places.insert(surface, asked);
            }
            if let Some(now) = fitted.or(previous.copied()).or(asked) {
                if previous.is_none_or(|before| before[2..] != now[2..]) {
                    ctx.request_repaint();
                }
                shown.insert(surface, now);
            }
        }
        self.places = places;
        self.shown_places = shown;
    }

    /// The panel that keyboard actions apply to.
    /// The panel that actions apply to.
    pub fn target(&self) -> Option<PanelId> {
        self.maximized.or_else(|| self.focused())
    }

    pub fn focused(&self) -> Option<PanelId> {
        let leaf = self
            .dock
            .focused_leaf()
            .and_then(|path| self.dock.leaf(path).ok())
            .or_else(|| self.dock.iter_leaves().next().map(|(_, leaf)| leaf))?;
        Some(leaf.tabs.get(leaf.active.0)?.id)
    }

    /// The panels on screen: the maximized one, or the one in front in every group.
    pub fn drawn(&self) -> Vec<&Panel> {
        if let Some(id) = self.maximized {
            let mut panels = self.dock.iter_all_tabs().map(|(_, panel)| panel);
            return panels.find(|panel| panel.id == id).into_iter().collect();
        }
        let leaves = self.dock.iter_leaves().map(|(_, leaf)| leaf);
        leaves
            .filter_map(|leaf| leaf.tabs.get(leaf.active.0))
            .collect()
    }

    /// Checks the arrangement after the dock let the user drag tabs, and undoes a drop that goes
    /// beyond the limits.
    pub fn check(&mut self, before: &Space) -> Result<(), Refused> {
        let focus = self.focused();
        let mut space = self.space();
        let dropped = space.clone();
        if !space.fit() {
            self.show(before, focus);
            return Err(TOO_DEEP);
        }
        if space != dropped {
            self.show(&space, focus);
        }
        Ok(())
    }

    fn show(&mut self, space: &Space, focus: Option<PanelId>) {
        (self.dock, self.places) = space.to_dock(focus);
        self.shown_places.clear();
        self.fits = Fits::default();
        self.bounds = None;
        let exists = |id| space.group(id).is_some();
        self.maximized = self.maximized.filter(|id| exists(*id));
    }
}

/// A split, tab or control dragged inside the floating group is not a geometry edit.
/// IDs are those of egui's Area move and Window edge handles, as used by egui_dock.
fn floating_edit(surface: SurfaceIndex, gesture: Id) -> [bool; 4] {
    let id = Id::unique(format!("window {surface:?}"));
    if gesture == id.with("move") {
        return [true, true, false, false];
    }
    let edge = Id::unique(LayerId::new(Order::Middle, id)).with("edge_drag");
    let on = |edges: &[&str]| edges.iter().any(|side| edge.with(side) == gesture);
    let left = on(&["left", "left_top", "left_bottom"]);
    let top = on(&["top", "left_top", "right_top"]);
    let right = on(&["right", "right_top", "right_bottom"]);
    let bottom = on(&["bottom", "left_bottom", "right_bottom"]);
    [left, top, left || right, top || bottom]
}

#[derive(Default)]
pub struct Workspace {
    pub windows: Vec<Window>,
    pub locked: bool,
    /// Closed panels and the windows they were in, newest last.
    pub closed: Vec<(u32, Panel)>,
}

impl Workspace {
    pub fn capture(&self) -> Layout {
        let window = |window: &Window| WindowLayout {
            number: window.number,
            size: window_size(window.size),
            bare: window.bare,
            space: window.space(),
        };
        Layout {
            locked: self.locked,
            windows: self.windows.iter().map(window).collect(),
        }
    }

    /// Shows a layout. Windows that stay open keep the size the compositor gave them.
    pub fn apply(&mut self, layout: &Layout) {
        let mut old = std::mem::take(&mut self.windows);
        self.locked = layout.locked;
        self.windows = layout
            .windows
            .iter()
            .map(|new| {
                let mut window = Window::new(new);
                if let Some(index) = old.iter().position(|old| old.number == new.number) {
                    let old = old.swap_remove(index);
                    window.adopted = old.adopted;
                    window.requested = old.requested;
                    window.size = old.size;
                    window.show(&new.space, old.focused());
                }
                window
            })
            .collect();
        // A panel that is on screen again is no longer closed.
        let shown: Vec<PanelId> = self.panels().map(|panel| panel.id).collect();
        self.closed.retain(|(_, panel)| !shown.contains(&panel.id));
    }

    /// Makes the panels on screen those of a copy, which looks just the same.
    pub fn renew(&mut self, ids: &Renewed) {
        for window in &mut self.windows {
            for (_, panel) in window.dock.iter_all_tabs_mut() {
                panel.id = ids.get(&panel.id).copied().unwrap_or(panel.id);
            }
            let maximized = &mut window.maximized;
            *maximized = maximized.map(|id| ids.get(&id).copied().unwrap_or(id));
        }
    }

    pub fn window(&self, number: u32) -> Option<&Window> {
        self.windows.iter().find(|window| window.number == number)
    }

    pub fn window_mut(&mut self, number: u32) -> Option<&mut Window> {
        self.windows
            .iter_mut()
            .find(|window| window.number == number)
    }

    pub fn panels(&self) -> impl Iterator<Item = &Panel> {
        self.windows
            .iter()
            .flat_map(|window| window.dock.iter_all_tabs().map(|(_, panel)| panel))
    }

    /// Notes the names that references have now in the panels that use them. Returns whether one is
    /// new.
    pub fn rename_references(&mut self, names: &HashMap<String, String>) -> bool {
        let mut is_new = false;
        for window in &mut self.windows {
            for (_, panel) in window.dock.iter_all_tabs_mut() {
                if let View::Spectrum(view) = &mut panel.view
                    && let Some(reference) = &mut view.reference
                    && let Some(name) = names.get(&reference.id)
                    && reference.name != *name
                {
                    reference.name.clone_from(name);
                    is_new = true;
                }
            }
        }
        is_new
    }

    /// Number of the window with the first matching panel.
    pub fn holder(&self, matches: impl Fn(&Panel) -> bool) -> Option<u32> {
        let mut windows = self.windows.iter();
        let window = windows.find(|window| window.dock.find_tab_from(&matches).is_some())?;
        Some(window.number)
    }

    fn panels_mut(&mut self) -> impl Iterator<Item = &mut Panel> {
        let windows = self.windows.iter_mut();
        windows.flat_map(|window| window.dock.iter_all_tabs_mut().map(|(_, panel)| panel))
    }

    /// Seconds that the linked panels show.
    pub fn span(&self) -> Option<f32> {
        let linked = self.panels().filter(|panel| panel.linked);
        linked.into_iter().find_map(|panel| panel.view.span())
    }

    /// Changes the span of a panel, and with it that of all linked ones if it is one of them.
    /// Returns the panels that changed.
    pub fn set_span(&mut self, id: PanelId, seconds: f32) -> Vec<PanelId> {
        let mut panels = self.panels();
        let Some(linked) = panels
            .find(|panel| panel.id == id)
            .map(|panel| panel.linked)
        else {
            return Vec::new();
        };
        drop(panels);
        let seconds = seconds.clamp(*SPAN_RANGE.start(), *SPAN_RANGE.end());
        let mut changed = Vec::new();
        for panel in self.panels_mut() {
            let meant = panel.id == id || (linked && panel.linked);
            if meant
                && let Some(span) = panel.view.span_mut()
                && *span != seconds
            {
                *span = seconds;
                changed.push(panel.id);
            }
        }
        changed
    }

    /// Gives a linked panel the span of the others.
    pub fn join(&mut self, id: PanelId) {
        let others = self.panels().filter(|panel| panel.linked && panel.id != id);
        let Some(seconds) = others.into_iter().find_map(|panel| panel.view.span()) else {
            return;
        };
        if let Some(panel) = self.panel_mut(id).filter(|panel| panel.linked)
            && let Some(span) = panel.view.span_mut()
        {
            *span = seconds;
        }
    }

    pub fn panel_mut(&mut self, id: PanelId) -> Option<&mut Panel> {
        self.windows.iter_mut().find_map(|window| {
            let mut tabs = window.dock.iter_all_tabs_mut().map(|(_, panel)| panel);
            tabs.find(|panel| panel.id == id)
        })
    }

    pub fn focus(&mut self, number: u32, id: PanelId) {
        let Some(window) = self.window_mut(number) else {
            return;
        };
        if let Some(path) = window.dock.find_tab_from(|panel| panel.id == id) {
            window.dock.set_focused_node_and_surface(path.node_path());
            // The tab was just found.
            let _ = window.dock.set_active_tab(path);
        }
        if window.maximized.is_some() {
            window.maximized = Some(id);
        }
    }

    /// Changes the arrangement of one window and keeps the focus where it was. A result beyond the
    /// limits is refused as a whole.
    pub fn edit<T>(
        &mut self,
        number: u32,
        change: impl FnOnce(&mut Space) -> T,
    ) -> Result<T, Refused> {
        let window = self.window_mut(number).ok_or(NO_WINDOW)?;
        let focus = window.focused();
        let mut space = window.space();
        let result = change(&mut space);
        if !space.fit() {
            return Err(TOO_DEEP);
        }
        window.show(&space, focus);
        Ok(result)
    }

    /// Makes a panel larger or smaller by a part of what its divider divides, beginning with what is
    /// on screen. Nothing changes if there is no room for that.
    pub fn resize(
        &mut self,
        number: u32,
        id: PanelId,
        axis: Axis,
        step: f32,
    ) -> Result<(), Refused> {
        let window = self.window(number).ok_or(NO_WINDOW)?;
        let Some(share) = window.fits.step(&window.dock, id, axis, step) else {
            return Ok(());
        };
        self.edit(number, |space| space.set_share(id, axis, share))
    }

    /// Adds a panel next to the focused one: beside it if there is room, otherwise as a tab.
    pub fn add(&mut self, number: u32, panel: Panel) -> Result<(), Refused> {
        let id = panel.id;
        let window = self.window(number).ok_or(NO_WINDOW)?;
        if self.panels().count() >= MAX_PANELS {
            return Err(TOO_MANY_PANELS);
        }
        let focus = window.focused();
        let leaf = window.dock.focused_leaf();
        let room = leaf
            .and_then(|path| window.dock.leaf(path).ok())
            .map_or(Vec2::ZERO, |leaf| leaf.rect.size());
        let side = if room.x > 560.0 && room.x >= room.y {
            Some(Side::Right)
        } else {
            (room.y > 420.0).then_some(Side::Below)
        };
        let beside = focus.zip(side).is_some_and(|(target, side)| {
            let panel = panel.clone();
            self.edit(number, |space| space.add_beside(target, side, panel))
                .is_ok()
        });
        if !beside {
            self.edit(number, |space| space.add_tab(focus, panel))?;
        }
        self.focus(number, id);
        self.join(id);
        Ok(())
    }

    pub fn close_panel(&mut self, number: u32, id: PanelId) {
        if let Ok(Some(panel)) = self.edit(number, |space| space.take(id)) {
            self.remember_closed(number, panel);
        }
    }

    /// Keeps a closed panel for reopening and drops a detached window that became empty.
    pub fn remember_closed(&mut self, number: u32, panel: Panel) {
        self.push_closed(number, panel);
        self.drop_if_empty(number);
    }

    fn push_closed(&mut self, number: u32, panel: Panel) {
        self.closed.push((number, panel));
        if self.closed.len() > REOPENABLE {
            self.closed.remove(0);
        }
    }

    fn drop_if_empty(&mut self, number: u32) {
        self.windows.retain(|window| {
            window.number != number
                || number == MAIN
                || window.dock.iter_all_tabs().next().is_some()
        });
    }

    /// Brings back the panel closed last, in its old window if that still exists.
    pub fn reopen(&mut self, current: u32) -> Result<u32, Refused> {
        let closed = self.closed.last().cloned();
        let (number, panel) = closed.ok_or("There is no closed panel")?;
        let number = if self.window(number).is_some() {
            number
        } else {
            current
        };
        self.add(number, panel)?;
        self.closed.pop();
        Ok(number)
    }

    /// Moves a panel, or its whole tab group, into a new window. Returns the window's number.
    pub fn detach(&mut self, number: u32, id: PanelId, group: bool) -> Result<u32, Refused> {
        let window = self.window(number).ok_or(NO_WINDOW)?;
        let space = window.space();
        let moved: Vec<PanelId> = if group {
            let group = space.group(id).ok_or("This panel is closed")?;
            group.panels().iter().map(|panel| panel.id).collect()
        } else {
            vec![id]
        };
        if number != MAIN && space.panels().len() == moved.len() {
            return Err("This panel already has its own window");
        }
        if self.windows.len() >= MAX_WINDOWS {
            return Err(TOO_MANY_WINDOWS);
        }
        let shown = window
            .dock
            .find_tab_from(|panel| panel.id == id)
            .and_then(|path| window.dock.leaf(path.node_path()).ok())
            .map(|leaf| leaf.rect);
        let size = shown
            .filter(|rect: &Rect| rect.is_finite() && rect.is_positive())
            .map_or(vec2(640.0, 420.0), |rect| rect.size());
        let panels = self.edit(number, |space| {
            let take = |id: &PanelId| space.take(*id);
            moved.iter().filter_map(take).collect::<Vec<_>>()
        })?;
        let new = free_number(&self.capture().windows);
        self.windows.push(Window::new(&WindowLayout {
            number: new,
            size: size.max(vec2(320.0, 220.0)).into(),
            bare: false,
            space: Space {
                root: Some(Node::tabs(panels)),
                floating: Vec::new(),
            },
        }));
        self.focus(new, id);
        Ok(new)
    }

    /// Moves everything in a detached window to the main window, keeping its arrangement.
    pub fn return_window(&mut self, number: u32) -> bool {
        if number == MAIN || self.window(MAIN).is_none() {
            return false;
        }
        let Some(index) = self
            .windows
            .iter()
            .position(|window| window.number == number)
        else {
            return false;
        };
        let window = self.windows.remove(index);
        let focus = window.focused();
        let main = self.window(MAIN).map_or(Vec2::ZERO, |main| main.size);
        let side = if main.x >= main.y {
            Side::Right
        } else {
            Side::Below
        };
        let returned = window.space();
        let attached = self.edit(MAIN, |space| space.attach(returned.clone(), side));
        if attached.is_err() {
            // Tabs always fit, and no panel may get lost.
            let _ = self.edit(MAIN, |space| {
                for panel in returned.panels() {
                    space.add_tab(None, panel.clone());
                }
            });
        }
        if let Some(focus) = focus {
            self.focus(MAIN, focus);
        }
        true
    }

    /// The compositor or the user closed a detached window.
    pub fn close_window(&mut self, number: u32, on_close: OnClose) {
        match on_close {
            OnClose::ReturnPanels => {
                self.return_window(number);
            }
            OnClose::ClosePanels if number != MAIN => {
                let window = self.window(number);
                let panels = window.map(|window| window.space()).unwrap_or_default();
                for panel in panels.panels() {
                    self.push_closed(number, panel.clone());
                }
                self.windows.retain(|window| window.number != number);
            }
            OnClose::ClosePanels => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        layout::{Floating, Kind, View, builtin},
        settings::Choice as _,
    };
    use eframe::egui::{RawInput, Ui, WidgetText};
    use egui_dock::{DockArea, TabViewer};
    use serde_json::json;

    fn workspace(name: &str) -> Workspace {
        let mut workspace = Workspace::default();
        workspace.apply(&builtin(name).unwrap());
        workspace
    }

    fn ids(workspace: &Workspace, number: u32) -> Vec<PanelId> {
        let space = workspace.window(number).unwrap().space();
        space.panels().iter().map(|panel| panel.id).collect()
    }

    fn sorted(workspace: &Workspace) -> Vec<PanelId> {
        let mut ids: Vec<_> = workspace.panels().map(|panel| panel.id).collect();
        ids.sort_unstable();
        ids
    }

    #[test]
    fn detach_and_return_keep_every_panel_and_its_settings() {
        let mut workspace = workspace("Overview");
        let all = sorted(&workspace);
        let scope = ids(&workspace, MAIN)[2];
        if let Some(View::Scope(view)) = workspace.panel_mut(scope).map(|panel| &mut panel.view) {
            view.gain = 7.0;
        }

        let number = workspace.detach(MAIN, scope, false).unwrap();
        assert_eq!(number, 2);
        assert_eq!(ids(&workspace, 2), [scope]);
        assert_eq!(workspace.window(2).unwrap().focused(), Some(scope));
        assert_eq!(sorted(&workspace), all);

        assert!(workspace.return_window(2));
        assert_eq!(workspace.windows.len(), 1);
        assert_eq!(sorted(&workspace), all);
        assert_eq!(workspace.window(MAIN).unwrap().focused(), Some(scope));
        let view = &workspace.panel_mut(scope).unwrap().view;
        assert!(matches!(view, View::Scope(view) if view.gain == 7.0));
    }

    #[test]
    fn a_tab_group_moves_as_one() {
        let mut workspace = workspace("Overview");
        let group = &ids(&workspace, MAIN)[..2];
        let number = workspace.detach(MAIN, group[1], true).unwrap();
        assert_eq!(ids(&workspace, number), group);
        // The only group of a detached window has nowhere better to go.
        assert!(workspace.detach(number, group[0], true).is_err());
        // One of its tabs does, and gets the next number.
        assert_eq!(workspace.detach(number, group[0], false), Ok(3));
        assert_eq!(workspace.windows.len(), 3);
    }

    #[test]
    fn numbers_are_reused_so_that_window_rules_keep_matching() {
        let mut workspace = workspace("Overview");
        let panels = ids(&workspace, MAIN);
        workspace.detach(MAIN, panels[0], false).unwrap();
        workspace.detach(MAIN, panels[1], false).unwrap();
        workspace.return_window(2);
        assert_eq!(workspace.detach(MAIN, panels[2], false), Ok(2));
    }

    #[test]
    fn closing_a_window_returns_or_closes_its_panels() {
        let mut returned = workspace("Two windows");
        let all = sorted(&returned);
        returned.close_window(2, OnClose::ReturnPanels);
        assert_eq!(returned.windows.len(), 1);
        assert_eq!(sorted(&returned), all);

        let mut closed = workspace("Two windows");
        let main = ids(&closed, MAIN);
        closed.close_window(2, OnClose::ClosePanels);
        assert_eq!(sorted(&closed), {
            let mut main = main;
            main.sort_unstable();
            main
        });
        assert_eq!(closed.reopen(MAIN), Ok(MAIN));
        assert_eq!(closed.reopen(MAIN), Ok(MAIN));
        assert!(closed.reopen(MAIN).is_err());
        assert_eq!(closed.panels().count(), all.len());
    }

    #[test]
    fn closing_the_last_panel_closes_a_detached_window_but_not_the_main_one() {
        let mut workspace = workspace("Two windows");
        for id in ids(&workspace, 2) {
            workspace.close_panel(2, id);
        }
        assert!(workspace.window(2).is_none());
        for id in ids(&workspace, MAIN) {
            workspace.close_panel(MAIN, id);
        }
        assert_eq!(workspace.panels().count(), 0);
        workspace
            .add(MAIN, Panel::new(View::new(Kind::Mel)))
            .unwrap();
        assert_eq!(workspace.panels().count(), 1);
    }

    /// What a restart does to a workspace.
    fn restarted(workspace: &Workspace) -> Workspace {
        let saved = serde_json::to_string(&workspace.capture()).unwrap();
        let mut issues = Vec::new();
        let layout = Layout::parse(&serde_json::from_str(&saved).unwrap(), &mut issues).unwrap();
        assert!(issues.is_empty(), "{issues:?}");
        assert_eq!(layout, workspace.capture());
        let mut restored = Workspace::default();
        restored.apply(&layout);
        assert_eq!(restored.capture(), layout);
        restored
    }

    #[test]
    fn every_edit_can_be_saved_and_read_again() {
        let mut workspace = workspace("Overview");
        let sides = [Side::Right, Side::Below, Side::Left, Side::Above];
        for step in 0..120 {
            // Focus stays on the newest panel, which nests as deeply as possible.
            let number = workspace.windows[step / 7 % workspace.windows.len()].number;
            let id = workspace.window(number).unwrap().focused().unwrap();
            let _ = workspace.add(
                number,
                Panel::new(View::new(Kind::ALL[step % Kind::ALL.len()])),
            );
            let newest = workspace.window(number).unwrap().focused().unwrap();
            let side = sides[step / (1 + step % 3) % 4];
            let before = workspace.capture();
            if workspace
                .edit(number, |space| space.shift(newest, side))
                .is_err()
            {
                assert_eq!(workspace.capture(), before, "a refusal changes nothing");
            }
            match step % 11 {
                3 => drop(workspace.edit(number, |space| space.set_share(id, side.axis(), 0.01))),
                5 => drop(workspace.edit(number, Space::equalize)),
                7 => drop(workspace.detach(number, newest, step % 2 == 0)),
                10 => drop(workspace.return_window(2)),
                _ => {}
            }
            restarted(&workspace);
        }
        assert_eq!(workspace.panels().count(), MAX_PANELS);
        assert!(
            workspace
                .add(MAIN, Panel::new(View::new(Kind::Mel)))
                .is_err()
        );
        while workspace.windows.len() > 1 {
            let last = workspace.windows.last().unwrap().number;
            assert!(workspace.return_window(last));
        }
        assert_eq!(workspace.panels().count(), MAX_PANELS);
        for id in ids(&workspace, MAIN) {
            let _ = workspace.detach(MAIN, id, false);
        }
        assert_eq!(workspace.windows.len(), MAX_WINDOWS);
        restarted(&workspace);
    }

    #[test]
    fn linked_panels_share_one_span() {
        let mut workspace = workspace("Two windows");
        let spans = |workspace: &Workspace| -> Vec<f32> {
            let spans = workspace.panels().map(|panel| panel.view.span());
            spans.flatten().collect()
        };
        let windows = |workspace: &mut Workspace, id, seconds| -> Vec<u32> {
            let changed = workspace.set_span(id, seconds);
            let holder = |id: PanelId| workspace.holder(|panel| panel.id == id);
            let mut windows: Vec<_> = changed.into_iter().filter_map(holder).collect();
            windows.dedup();
            windows
        };
        assert_eq!(spans(&workspace), [12.0, 12.0]);
        let main = ids(&workspace, MAIN);
        workspace.detach(MAIN, main[1], false).unwrap();
        // The Mel view is in the third window now; the second one has nothing to do with it.
        assert_eq!(windows(&mut workspace, main[0], 4.0), [MAIN, 3]);
        assert_eq!(spans(&workspace), [4.0, 4.0]);
        assert!(workspace.set_span(main[0], 4.0).is_empty());
        // New and reopened panels join in.
        workspace
            .add(MAIN, Panel::new(View::new(Kind::Spectrogram)))
            .unwrap();
        assert_eq!(spans(&workspace), [4.0; 3]);

        workspace.panel_mut(main[1]).unwrap().linked = false;
        assert_eq!(windows(&mut workspace, main[1], 900.0), [3]);
        assert_eq!(workspace.span(), Some(4.0));
        let own = workspace.panel_mut(main[1]).unwrap();
        assert_eq!(own.view.span(), Some(40.0), "within the limits");
        assert_eq!(windows(&mut workspace, main[0], 2.0), [MAIN]);
        workspace.panel_mut(main[1]).unwrap().linked = true;
        workspace.join(main[1]);
        assert_eq!(spans(&workspace), [2.0; 3]);
        restarted(&workspace);
    }

    #[test]
    fn a_drop_beyond_the_limits_is_undone() {
        let mut workspace = workspace("Stereo");
        let mut depth = 0;
        loop {
            let window = &mut workspace.windows[0];
            let before = window.space();
            // What the dock does when a tab is dropped on an edge.
            let mut after = before.clone();
            let target = after.panels().last().unwrap().id;
            let side = [Side::Right, Side::Below][depth % 2];
            after.add_beside(target, side, Panel::new(View::new(Kind::Scope)));
            window.show(&after, None);
            if window.check(&before).is_err() {
                assert_eq!(window.space(), before);
                break;
            }
            depth += 1;
            assert!(depth < 20);
        }
        restarted(&workspace);
    }

    #[test]
    fn tiny_windows_can_be_read_again() {
        let mut workspace = workspace("Overview");
        workspace.windows[0].size = vec2(84.0, 20_000.0);
        restarted(&workspace);
    }

    #[test]
    fn restoring_keeps_the_selected_tab_of_every_group() {
        let tabs = |active: usize| {
            let kinds = [Kind::Mel, Kind::Scope, Kind::Stereo];
            let tabs = kinds.map(|kind| json!({ "kind": kind }));
            json!({ "tabs": tabs, "active": active })
        };
        let saved = json!({ "windows": [
            { "number": 1, "root": {
                "split": "row", "ratio": 0.5, "first": tabs(1), "second": tabs(2),
            } },
            { "number": 2, "root": tabs(2) },
        ] });
        let mut issues = Vec::new();
        let layout = Layout::parse(&saved, &mut issues).unwrap();
        assert!(issues.is_empty(), "{issues:?}");
        let shown = |workspace: &Workspace| {
            let docks = workspace.windows.iter().map(|window| &window.dock);
            let leaves = docks.flat_map(|dock| dock.iter_leaves());
            let kinds = leaves.map(|(_, leaf)| leaf.tabs[leaf.active.0].view.kind());
            kinds.collect::<Vec<_>>()
        };
        let wanted = [Kind::Scope, Kind::Stereo, Kind::Stereo];
        let mut workspace = Workspace::default();
        workspace.apply(&layout);
        assert_eq!(shown(&workspace), wanted);
        // An edit elsewhere and a restart do not change it either.
        workspace.edit(MAIN, Space::equalize).unwrap();
        assert_eq!(shown(&workspace), wanted);
        assert_eq!(shown(&restarted(&workspace)), wanted);
    }

    #[test]
    fn closing_a_tab_keeps_the_selected_one() {
        let mut space = Space::single(Panel::new(View::new(Kind::Mel)));
        let first = space.panels()[0].id;
        space.add_tab(None, Panel::new(View::new(Kind::Scope)));
        space.add_tab(None, Panel::new(View::new(Kind::Stereo)));
        let (selected, _) = space.to_dock(None);
        let last = space.panels()[2].id;
        assert_eq!(selected.iter_leaves().next().unwrap().1.active.0, 2);
        space.take(first);
        let (dock, _) = space.to_dock(None);
        let leaf = dock.iter_leaves().next().unwrap().1;
        assert_eq!(leaf.tabs[leaf.active.0].id, last);
    }

    #[test]
    fn floating_groups_keep_their_place_before_they_are_painted() {
        let mut layout = builtin("Overview").unwrap();
        layout.windows[0].space.floating.push(Floating {
            rect: [30.0, 40.0, 360.0, 210.0],
            root: Node::tabs(vec![Panel::new(View::new(Kind::Mel))]),
        });
        let mut workspace = Workspace::default();
        workspace.apply(&layout);
        assert_eq!(workspace.capture(), layout);
        // An edit elsewhere in the window builds the dock anew.
        workspace.edit(MAIN, Space::equalize).unwrap();
        let floating = &workspace.capture().windows[0].space.floating;
        assert_eq!(floating[0].rect, [30.0, 40.0, 360.0, 210.0]);
        restarted(&workspace);
    }

    #[test]
    fn floating_groups_fit_without_overwriting_requested_geometry() {
        use eframe::egui::{Event, Modifiers, PointerButton, Pos2};

        struct Blank;
        impl TabViewer for Blank {
            type Tab = Panel;
            fn id(&mut self, panel: &mut Panel) -> Id {
                Id::unique(panel.id)
            }
            fn title(&mut self, _: &mut Panel) -> WidgetText {
                "Panel".into()
            }
            fn ui(&mut self, ui: &mut Ui, _: &mut Panel) {
                ui.take_available_space();
            }
        }
        let mut layout = builtin("Overview").unwrap();
        layout.windows[0].space.floating.push(Floating {
            rect: [900.0, 40.0, 360.0, 210.0],
            root: Node::tabs(vec![Panel::new(View::new(Kind::Mel))]),
        });
        let mut workspace = Workspace::default();
        workspace.apply(&layout);
        let ctx = Context::default();
        let frame = |workspace: &mut Workspace, width: f32, events| {
            let window = &mut workspace.windows[0];
            let screen = Rect::from_min_size(Default::default(), vec2(width, 700.0));
            let input = RawInput {
                screen_rect: Some(screen),
                events,
                ..Default::default()
            };
            let output = ctx.run_ui(input, |ui| {
                window.draw(&ctx, screen, |dock| {
                    DockArea::new(dock)
                        .window_bounds(screen)
                        .show_inside(ui, &mut Blank);
                });
            });
            output.drop_without_applying_deltas();
            ctx.memory(|memory| {
                let id = Id::unique("window SurfaceIndex(1)");
                let rect = memory.area_rect(id).expect("floating group drawn");
                [rect.left(), rect.top(), rect.width(), rect.height()]
            })
        };
        let paint = |workspace: &mut Workspace, width: f32| {
            frame(workspace, width, Vec::new());
            frame(workspace, width, Vec::new());
            frame(workspace, width, Vec::new())
        };
        let drag = |workspace: &mut Workspace, width, from: Pos2, to: Pos2| {
            let button = |pos, pressed| Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            };
            frame(workspace, width, vec![Event::PointerMoved(from)]);
            frame(workspace, width, vec![button(from, true)]);
            frame(workspace, width, vec![Event::PointerMoved(to)]);
            frame(workspace, width, vec![button(to, false)]);
            paint(workspace, width)
        };
        let saved = |workspace: &Workspace| workspace.capture().windows[0].space.floating[0].rect;
        let near = |a: [f32; 4], b: [f32; 4]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1.5);
        let wide = paint(&mut workspace, 1400.0);
        assert!(near(wide, [900.0, 40.0, 360.0, 210.0]), "{wide:?}");
        // A smaller window can move and shrink the fitted group, not the saved request.
        let narrow = paint(&mut workspace, 1000.0);
        assert!(narrow[0] < 700.0 && narrow[2..] == wide[2..], "{narrow:?}");
        paint(&mut workspace, 280.0);
        assert_eq!(saved(&workspace), layout.windows[0].space.floating[0].rect);
        let restored = paint(&mut workspace, 1400.0);
        assert!(near(restored, wide), "{restored:?} {wide:?}");
        workspace.edit(MAIN, Space::equalize).unwrap();
        workspace = restarted(&workspace);
        let again = paint(&mut workspace, 1400.0);
        assert!(near(again, wide), "{again:?} {wide:?}");

        // Moving vertically while horizontally constrained must not save the fitted x.
        let [x, y, w, h] = paint(&mut workspace, 1000.0);
        let from = pos2(x + w * 0.5, y + h * 0.5);
        drag(&mut workspace, 1000.0, from, from + vec2(0.0, 60.0));
        assert_eq!(saved(&workspace), [900.0, 100.0, 360.0, 210.0]);

        // A deliberate edge resize persists, unlike a fit caused by the containing window.
        let [x, y, w, h] = paint(&mut workspace, 1400.0);
        let from = pos2(x + w, y + h * 0.5);
        drag(&mut workspace, 1400.0, from, from + vec2(50.0, 0.0));
        let edited = saved(&workspace);
        assert!(near(edited, [900.0, 100.0, 410.0, 210.0]), "{edited:?}");
        paint(&mut workspace, 280.0);
        workspace = restarted(&workspace);
        assert_eq!(saved(&workspace), edited);
        let again = paint(&mut workspace, 1400.0);
        assert!(near(again, edited), "{again:?} {edited:?}");
    }

    #[test]
    fn closing_many_windows_keeps_a_bounded_list() {
        let mut workspace = workspace("Overview");
        for _ in 0..3 * REOPENABLE {
            workspace
                .add(MAIN, Panel::new(View::new(Kind::Mel)))
                .unwrap();
            let id = workspace.window(MAIN).unwrap().focused().unwrap();
            let number = workspace.detach(MAIN, id, false).unwrap();
            workspace.close_window(number, OnClose::ClosePanels);
        }
        assert_eq!(workspace.closed.len(), REOPENABLE);
    }

    #[test]
    fn restoring_keeps_windows_even_if_some_panels_are_invalid() {
        let saved = json!({
            "windows": [
                { "number": 1, "root": { "tabs": [{ "kind": "scope" }, { "kind": "gone" }] } },
                { "number": 2, "size": [400, 300], "root": { "tabs": [{ "kind": "gone" }] } },
                { "number": 5, "size": [500, 350], "root": {
                    "split": "column", "ratio": 0.4,
                    "first": { "tabs": [{ "kind": "gone" }] },
                    "second": { "tabs": [{ "kind": "meters", "settings": { "floor_db": 5 } }] },
                } },
            ],
        });
        let mut issues = Vec::new();
        let layout = Layout::parse(&saved, &mut issues).unwrap();
        let mut workspace = Workspace::default();
        workspace.apply(&layout);

        let numbers: Vec<_> = workspace
            .windows
            .iter()
            .map(|window| window.number)
            .collect();
        assert_eq!(numbers, [1, 5]);
        assert_eq!(workspace.window(5).unwrap().requested, vec2(500.0, 350.0));
        assert_eq!(workspace.panels().count(), 2);
        assert!(!issues.is_empty());
        assert_eq!(workspace.capture(), layout);
    }

    #[test]
    fn switching_layouts_keeps_open_windows_as_they_are() {
        let mut workspace = workspace("Two windows");
        for window in &mut workspace.windows {
            window.adopted = true;
            window.size = vec2(333.0, 444.0);
        }
        let mut other = builtin("Two windows").unwrap();
        other.windows[1].number = 3;
        workspace.apply(&other);
        let main = workspace.window(MAIN).unwrap();
        assert!(main.adopted && main.size == vec2(333.0, 444.0));
        assert!(!workspace.window(3).unwrap().adopted);
        assert!(workspace.window(2).is_none());
    }
}
