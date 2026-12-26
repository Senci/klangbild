//! The windows on screen and the operations on them.

use eframe::egui::{Rect, Vec2, vec2};
use egui_dock::DockState;

use crate::{
    layout::{Layout, MAIN, Node, Panel, PanelId, Side, Space, WindowLayout, free_number},
    settings::OnClose,
};

const REOPENABLE: usize = 20;

pub struct Window {
    pub number: u32,
    pub dock: DockState<Panel>,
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
        Self {
            number: layout.number,
            dock: layout.space.to_dock(None),
            requested: size,
            size,
            bare: layout.bare,
            maximized: None,
            adopted: false,
        }
    }

    pub fn space(&self) -> Space {
        Space::from_dock(&self.dock)
    }

    /// The panel that keyboard actions apply to.
    pub fn focused(&self) -> Option<PanelId> {
        let leaf = self
            .dock
            .focused_leaf()
            .and_then(|path| self.dock.leaf(path).ok())
            .or_else(|| self.dock.iter_leaves().next().map(|(_, leaf)| leaf))?;
        Some(leaf.tabs.get(leaf.active.0)?.id)
    }

    fn show(&mut self, space: &Space, focus: Option<PanelId>) {
        self.dock = space.to_dock(focus);
        let exists = |id| space.group(id).is_some();
        self.maximized = self.maximized.filter(|id| exists(*id));
    }
}

#[derive(Default)]
pub struct Workspace {
    pub windows: Vec<Window>,
    pub locked: bool,
    /// Closed panels and the windows they were in, newest last.
    closed: Vec<(u32, Panel)>,
}

impl Workspace {
    pub fn capture(&self) -> Layout {
        let window = |window: &Window| WindowLayout {
            number: window.number,
            size: window.size.into(),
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
                    let focus = old.focused();
                    window.dock = new
                        .space
                        .to_dock(focus.filter(|id| new.space.group(*id).is_some()));
                }
                window
            })
            .collect();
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

    /// Number of the window with the first matching panel.
    pub fn holder(&self, matches: impl Fn(&Panel) -> bool) -> Option<u32> {
        let mut windows = self.windows.iter();
        let window = windows.find(|window| window.dock.find_tab_from(&matches).is_some())?;
        Some(window.number)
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

    /// Changes the arrangement of one window and keeps the focus where it was.
    pub fn edit<T>(&mut self, number: u32, change: impl FnOnce(&mut Space) -> T) -> Option<T> {
        let window = self.window_mut(number)?;
        let focus = window.focused();
        let mut space = window.space();
        let result = change(&mut space);
        let focus = focus.filter(|id| space.group(*id).is_some());
        window.show(&space, focus);
        Some(result)
    }

    /// Adds a panel next to the focused one: beside it if there is room, otherwise as a tab.
    pub fn add(&mut self, number: u32, panel: Panel) {
        let id = panel.id;
        let Some(window) = self.window(number) else {
            return;
        };
        let focus = window.focused();
        let leaf = window.dock.focused_leaf();
        let room = leaf
            .and_then(|path| window.dock.leaf(path).ok())
            .map_or(Vec2::ZERO, |leaf| leaf.rect.size());
        self.edit(number, |space| match focus {
            Some(target) if room.x > 560.0 && room.x >= room.y => {
                space.add_beside(target, Side::Right, panel);
            }
            Some(target) if room.y > 420.0 => space.add_beside(target, Side::Below, panel),
            focus => space.add_tab(focus, panel),
        });
        self.focus(number, id);
    }

    pub fn close_panel(&mut self, number: u32, id: PanelId) {
        let panel = self.edit(number, |space| space.take(id)).flatten();
        if let Some(panel) = panel {
            self.remember_closed(number, panel);
        }
    }

    /// Keeps a closed panel for reopening and drops a detached window that became empty.
    pub fn remember_closed(&mut self, number: u32, panel: Panel) {
        self.closed.push((number, panel));
        if self.closed.len() > REOPENABLE {
            self.closed.remove(0);
        }
        self.drop_if_empty(number);
    }

    fn drop_if_empty(&mut self, number: u32) {
        self.windows.retain(|window| {
            window.number != number
                || number == MAIN
                || window.dock.iter_all_tabs().next().is_some()
        });
    }

    /// Brings back the panel closed last, in its old window if that still exists.
    pub fn reopen(&mut self, current: u32) -> Option<u32> {
        let (number, panel) = self.closed.pop()?;
        let number = if self.window(number).is_some() {
            number
        } else {
            current
        };
        self.add(number, panel);
        Some(number)
    }

    /// Moves a panel, or its whole tab group, into a new window. Returns the window's number, or
    /// `None` if that would only replace a detached window by itself.
    pub fn detach(&mut self, number: u32, id: PanelId, group: bool) -> Option<u32> {
        let window = self.window(number)?;
        let space = window.space();
        let moved: Vec<PanelId> = if group {
            let group = space.group(id)?;
            group.panels().iter().map(|panel| panel.id).collect()
        } else {
            vec![id]
        };
        if number != MAIN && space.panels().len() == moved.len() {
            return None;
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
        Some(new)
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
        self.edit(MAIN, |space| space.attach(window.space(), side));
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
                    self.closed.push((number, panel.clone()));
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
    use crate::layout::{Kind, View, builtin};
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
        assert_eq!(workspace.detach(number, group[0], true), None);
        // One of its tabs does, and gets the next number.
        assert_eq!(workspace.detach(number, group[0], false), Some(3));
        assert_eq!(workspace.windows.len(), 3);
    }

    #[test]
    fn numbers_are_reused_so_that_window_rules_keep_matching() {
        let mut workspace = workspace("Overview");
        let panels = ids(&workspace, MAIN);
        workspace.detach(MAIN, panels[0], false);
        workspace.detach(MAIN, panels[1], false);
        workspace.return_window(2);
        assert_eq!(workspace.detach(MAIN, panels[2], false), Some(2));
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
        assert_eq!(closed.reopen(MAIN), Some(MAIN));
        assert_eq!(closed.reopen(MAIN), Some(MAIN));
        assert_eq!(closed.reopen(MAIN), None);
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
        workspace.add(MAIN, Panel::new(View::new(Kind::Mel)));
        assert_eq!(workspace.panels().count(), 1);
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
