//! Panels inside one window: headers, tools, menus, and dragging them around.

use std::rc::Rc;

use eframe::egui::{
    self, Align, CornerRadius, Id, Layout as UiLayout, Popup, PopupCloseBehavior, Rect, Response,
    RichText, Sense, Stroke, Ui, UiBuilder, WidgetText, pos2, vec2,
};
use egui_dock::{TabViewer, tab_viewer::OnCloseResponse};

use crate::{
    action::{Action, Keymap},
    command::Command,
    cursor::Mark,
    layout::{Axis, MAIN, Panel, PanelId, View},
    live::Shown,
    panels::{self, PanelCx, Scene},
    settings::Headers,
    theme::font,
    widgets::{
        Icon, hairline, icon_button, keycap, link_button, link_word, menu_body, menu_item, number,
        section, setting, slider,
    },
};

/// Shares of a panel along the width and height, if a divider bounds it.
pub type Shares = Vec<(PanelId, [Option<f32>; 2])>;

pub struct Viewer<'a> {
    pub cx: PanelCx<'a>,
    pub keymap: &'a Keymap,
    pub window: u32,
    pub headers: Headers,
    pub locked: bool,
    pub focused: Option<PanelId>,
    pub shares: Shares,
    /// Panel whose options are open.
    pub options: &'a mut Option<PanelId>,
    /// Panel that was clicked, wherever the click landed.
    pub pressed: Option<PanelId>,
    /// Panel whose tab is being dragged.
    pub dragged: Option<PanelId>,
    /// Panels the dock removed during this frame.
    pub closed: Vec<Panel>,
    /// Whether anything on screen needs a frame on every refresh.
    pub animated: bool,
    /// The data behind the panels on screen.
    pub shown: Shown,
    /// What the panels on screen show of the cursor.
    pub marks: Vec<(PanelId, Mark)>,
    /// What the panels show in this frame, as far as anything has asked.
    pub scenes: Vec<(PanelId, Rc<Scene>)>,
    /// Where the titles in the tab bars begin.
    pub titles: Vec<(PanelId, f32)>,
}

/// How much of the link button fits next to a title. The title comes first.
#[derive(Clone, Copy, PartialEq)]
enum Room {
    None,
    Icon,
    Word,
}

impl TabViewer for Viewer<'_> {
    type Tab = Panel;

    fn id(&mut self, panel: &mut Panel) -> Id {
        Id::unique(("panel", panel.id))
    }

    fn title(&mut self, panel: &mut Panel) -> WidgetText {
        let title = panels::title(panel, &self.scene(panel));
        RichText::new(title).font(font::strong()).into()
    }

    fn ui(&mut self, ui: &mut Ui, panel: &mut Panel) {
        let body = ui.max_rect();
        let header = if self.headers == Headers::Hidden {
            0.0
        } else {
            self.cx.look.metrics.header
        };
        let whole = body.with_min_y(body.top() - header);
        let left = self.titles.iter().find(|(id, _)| *id == panel.id);
        let left = left.map_or(whole.left() + 8.0, |(_, left)| *left);
        let end = left + title_width(ui, panel, &self.scene(panel)) + 4.0;
        let room = self.room(ui, panel, whole.right() - 4.0 - end).0;
        let told = self.headers == Headers::Shown && room == Room::Word;
        self.cx.titled = self.headers == Headers::Shown;
        self.panel(ui, whole, body, panel, room, told);
    }

    fn on_tab_button(&mut self, panel: &mut Panel, response: &Response) {
        let tokens = self.cx.look.tokens;
        let painter = response
            .ctx
            .layer_painter(response.layer_id)
            .with_clip_rect(response.interact_rect);
        let rect = response.rect;
        // The dock leaves this much at both sides.
        self.titles.push((panel.id, rect.left() + 8.0));
        let covered = self.headers == Headers::Hover && !header_revealed(response, rect);
        if response.hovered() && !self.locked && !covered {
            let at = Rect::from_center_size(
                pos2(rect.right() - 12.0, rect.center().y),
                vec2(16.0, 16.0),
            );
            Icon::Close.paint(&painter, at.shrink(1.0), tokens.text_faint);
        }
        if self.focused == Some(panel.id) && self.shares.len() > 1 && !covered {
            let line = rect.left() + 8.0..=rect.right() - 33.0;
            let y = rect.bottom() - 3.0;
            painter.hline(line, y, Stroke::new(1.5, tokens.accent));
        }
        if response.double_clicked() {
            self.run(panel.id, Action::Maximize);
        }
        // While a tab is dragged, the dock shows a stand-in for it with an ID derived from it.
        let dragged = response.ctx.dragged_id();
        if dragged.is_some_and(|id| id.with("dragged") == response.id) {
            self.dragged = Some(panel.id);
        }
        response.context_menu(|ui| self.menu(ui, panel));
    }

    fn on_close(&mut self, panel: &mut Panel) -> OnCloseResponse {
        if self.locked {
            return OnCloseResponse::Ignore;
        }
        self.closed.push(panel.clone());
        OnCloseResponse::Close
    }

    fn is_closeable(&self, _: &Panel) -> bool {
        !self.locked
    }

    fn allowed_in_windows(&self, _: &mut Panel) -> bool {
        !self.locked
    }

    fn scroll_bars(&self, _: &Panel) -> [bool; 2] {
        [false, false]
    }
}

fn title_width(ui: &Ui, panel: &Panel, scene: &Scene) -> f32 {
    text_width(ui, panels::title(panel, scene), font::strong())
}

pub fn text_width(ui: &Ui, text: String, font: egui::FontId) -> f32 {
    let galley = ui
        .painter()
        .layout_no_wrap(text, font, egui::Color32::PLACEHOLDER);
    galley.size().x
}

/// With headers on hover, whether the pointer is close enough to the header to show it.
fn header_revealed(response: &Response, header: Rect) -> bool {
    let near = header.y_range().expand(14.0);
    let pointer = response.ctx.input(|input| input.pointer.latest_pos());
    pointer.is_some_and(|at| near.contains(at.y))
}

impl Viewer<'_> {
    /// What a panel shows. The title asks first, and everything after it gets the same answer.
    fn scene(&mut self, panel: &Panel) -> Rc<Scene> {
        if let Some((_, scene)) = self.scenes.iter().find(|(id, _)| *id == panel.id) {
            return Rc::clone(scene);
        }
        let cursor = self.cx.link.cursor.as_ref();
        let scene = Rc::new(Scene::new(panel, self.cx.live, cursor));
        self.scenes.push((panel.id, Rc::clone(&scene)));
        scene
    }

    fn run(&mut self, id: PanelId, action: Action) {
        self.cx.commands.push(Command::On(id, action));
    }

    /// Whether there is a held picture that a panel is part of, or goes on in spite of. Without a
    /// source nothing goes on.
    fn differs(&self, panel: &Panel) -> bool {
        let live = &self.cx.live;
        live.is_frozen() && (panel.linked || live.now().is_running())
    }

    /// What fits of the link button, and the width that it takes.
    fn room(&self, ui: &Ui, panel: &Panel, width: f32) -> (Room, f32) {
        let icon = 20.0f32.min(self.cx.look.metrics.control) + 2.0;
        let word = link_word(panel.linked, self.differs(panel));
        let word = text_width(ui, word.to_owned(), font::small()) + 5.0;
        // A file has a time of its own, which has nothing to do with this.
        if panel.view == View::Audit || width < icon {
            (Room::None, 0.0)
        } else if width < icon + word {
            (Room::Icon, icon)
        } else {
            (Room::Word, icon + word)
        }
    }

    /// Draws a panel that fills `whole`, of which `body` is what the header leaves free. `told`
    /// says that the header always shows whether it is held.
    fn panel(
        &mut self,
        ui: &mut Ui,
        whole: Rect,
        body: Rect,
        panel: &mut Panel,
        room: Room,
        told: bool,
    ) {
        let id = panel.id;
        self.animated |= panels::is_animated(panel, self.cx.live);
        let trigger = self.cx.settings.analysis.trigger;
        self.shown
            .add(panels::parts(&panel.view, trigger), panel.linked);
        self.cx.clock = self.cx.live.clock(panel.linked);
        let pointer = ui.input(|input| input.pointer.latest_pos());
        let on_top = |at: egui::Pos2| ui.ctx().layer_id_at(at) == Some(ui.layer_id());
        let inside = pointer.is_some_and(|at| whole.contains(at) && on_top(at));
        if inside && ui.input(|input| input.pointer.any_pressed()) {
            self.pressed = Some(id);
        }
        let options_open = *self.options == Some(id);
        let dragging = ui.ctx().dragged_id().is_some();
        let near_header = pointer.is_some_and(|at| at.y < body.top() + 14.0);
        let revealed = match self.headers {
            Headers::Shown => true,
            Headers::Hover => (inside && near_header) || options_open || (inside && dragging),
            Headers::Hidden => false,
        };

        // With headers on hover the picture keeps its place and the header only covers it, so
        // nothing jumps when it appears.
        let rect = if self.headers == Headers::Hover {
            whole
        } else {
            body
        };
        let clip = if revealed { body } else { rect };
        let mut content = ui.new_child(UiBuilder::new().max_rect(rect).id_salt("content"));
        content.set_clip_rect(clip);
        content
            .painter()
            .rect_filled(clip, 0.0, self.cx.look.tokens.panel);
        // The first of two fingers may rest, which is no long press for the menu.
        let fingers = content.input(|input| input.multi_touch().is_some());
        let sense = if fingers {
            Sense::hover()
        } else {
            Sense::click()
        };
        let background = content.interact(clip, content.scope_id().with("menu"), sense);
        self.cx.in_use = self.focused == Some(id);
        let scene = self.scene(panel);
        let link = &mut self.cx.link;
        link.linked = panel.linked;
        link.clear = body.top();
        link.only_newest = panels::shows_only_newest(&panel.view);
        link.mark = scene.mark;
        link.note = panels::note(panel, self.cx.live, &scene, told);
        link.scene = scene;
        panels::show(&mut content, rect, panel, &mut self.cx);
        // The panel under the pointer has just moved the cursor.
        let link = &self.cx.link;
        let mark = match &link.hovered {
            Some(cursor) if cursor.panel == id => panels::mark(panel, self.cx.live, Some(cursor)),
            _ => link.mark,
        };
        self.marks.push((id, mark));
        background.context_menu(|ui| self.menu(ui, panel));

        if self.headers == Headers::Hidden {
            // Without a header the options open at the top right corner of the panel.
            if options_open {
                let corner = Rect::from_min_size(whole.right_top(), vec2(0.0, 0.0));
                let anchor = ui.interact(corner, ui.scope_id().with("options"), Sense::hover());
                self.options_menu(&anchor, panel);
            }
            return;
        }
        let strip = whole.with_max_y(body.top());
        let mut tools = ui.new_child(
            UiBuilder::new()
                .max_rect(strip.shrink2(vec2(4.0, 0.0)))
                .layout(UiLayout::right_to_left(Align::Center))
                .id_salt("tools"),
        );
        tools.set_clip_rect(strip);
        let left = if revealed && room != Room::None {
            tools.spacing_mut().item_spacing.x = 0.0;
            self.link(&mut tools, panel, strip, room)
        } else {
            strip.right()
        };
        self.tools(
            &mut tools,
            panel,
            strip.with_max_x(left),
            inside && revealed,
        );
    }

    /// The part of the header that always tells about time. Returns its left edge.
    fn link(&mut self, ui: &mut Ui, panel: &Panel, strip: Rect, room: Room) -> f32 {
        let look = self.cx.look;
        // Drawn over the other tabs of a full tab bar.
        let back = ui.painter().add(egui::Shape::Noop);
        let button = link_button(
            ui,
            &look,
            panel.linked,
            self.differs(panel),
            room == Room::Word,
            &self.keymap.text(Action::LinkPanel),
        );
        let covered = strip.with_min_x(button.rect.left() - 2.0);
        let fill = egui::Shape::rect_filled(covered, 0.0, look.tokens.panel);
        ui.painter().set(back, fill);
        if button.clicked() {
            self.run(panel.id, Action::LinkPanel);
        }
        covered.left()
    }

    /// What can be done with the picture by hand and with keys.
    fn gestures(&self, ui: &mut Ui, view: &View) {
        let look = self.cx.look;
        for (keys, text) in panels::gestures(view, self.keymap) {
            ui.horizontal_wrapped(|ui| {
                keycap(ui, &look, &keys);
                let text = RichText::new(text).font(font::label());
                ui.label(text.color(look.tokens.text_muted));
            });
            ui.add_space(4.0);
        }
    }

    fn help(&self, ui: &mut Ui, view: &View) -> Response {
        let help = icon_button(ui, &self.cx.look, Icon::Help, "Gestures and keys", false);
        Popup::menu(&help).show(|ui| {
            menu_body(ui, 300.0, |ui| {
                egui::Frame::new().inner_margin(8.0).show(ui, |ui| {
                    panels::legend(ui, &self.cx.look, view);
                    self.gestures(ui, view);
                });
            });
        });
        help
    }

    fn tools(&mut self, ui: &mut Ui, panel: &mut Panel, strip: Rect, hovered: bool) {
        let look = self.cx.look;
        let id = panel.id;
        let open = *self.options == Some(id);
        let focus = ui.scope_id().with("focused");
        let had_focus = ui.data(|data| data.get_temp(focus).unwrap_or(false));
        let shown = hovered || open || had_focus;
        let opacity = ui.ctx().animate_bool(ui.scope_id().with("shown"), shown);
        ui.set_opacity(opacity);
        ui.spacing_mut().item_spacing.x = 0.0;

        let has_help = panels::has_cursor(&panel.view) && strip.width() > 240.0;
        let count = match strip.width() {
            width if width <= 190.0 => 1,
            _ if has_help => 4,
            _ => 3,
        };
        let width = count as f32 * look.metrics.control + 8.0;
        let back = strip.with_min_x(strip.right() - width);
        if shown {
            ui.painter().rect_filled(back, 0.0, look.tokens.panel);
        }
        let more = icon_button(ui, &look, Icon::More, "Panel menu", false);
        Popup::menu(&more).show(|ui| self.menu(ui, panel));
        let mut any = more.has_focus();
        if count > 1 {
            let expand = icon_button(ui, &look, Icon::Expand, "Maximize", false);
            if expand.clicked() {
                self.run(id, Action::Maximize);
            }
            any |= expand.has_focus();
            if panels::has_options(&panel.view) {
                let options = icon_button(ui, &look, Icon::Sliders, "Panel options", open);
                if options.clicked() {
                    *self.options = if open { None } else { Some(id) };
                }
                any |= options.has_focus();
                self.options_menu(&options, panel);
            }
            if has_help {
                any |= self.help(ui, &panel.view).has_focus();
            }
        } else {
            self.options_menu(&more, panel);
        }
        ui.data_mut(|data| data.insert_temp(focus, any));
        if any != had_focus {
            ui.ctx().request_repaint();
        }
    }

    pub fn options_menu(&mut self, anchor: &Response, panel: &mut Panel) {
        let mut open = *self.options == Some(panel.id);
        if !open {
            return;
        }
        let look = self.cx.look;
        let available = anchor.ctx.content_rect();
        Popup::from_response(anchor)
            .id(Id::unique(("panel options", panel.id)))
            .open_bool(&mut open)
            .align(egui::RectAlign::BOTTOM_END)
            .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                let width = 372.0f32.min(available.width() - 40.0);
                ui.set_width(width);
                egui::Frame::new().inner_margin(8.0).show(ui, |ui| {
                    let heading = RichText::new(panels::title(panel, &self.cx.link.scene))
                        .font(font::title());
                    let heading = heading.color(look.tokens.text);
                    let mut reset = |ui: &mut Ui| {
                        ui.add_enabled_ui(!panel.is_default(), |ui| {
                            let text = "Reset panel";
                            if crate::widgets::text_button(ui, &look, text, false).clicked() {
                                let reset = Command::On(panel.id, Action::ResetPanel);
                                self.cx.commands.push(reset);
                            }
                        });
                    };
                    if width < 280.0 {
                        ui.label(heading);
                        reset(ui);
                    } else {
                        ui.horizontal(|ui| {
                            ui.label(heading);
                            ui.with_layout(UiLayout::right_to_left(Align::Center), reset);
                        });
                    }
                    ui.add_space(2.0);
                    let height = (available.height() - 120.0).max(120.0);
                    egui::ScrollArea::vertical()
                        .max_height(height)
                        .min_scrolled_height(height.min(560.0))
                        .show(ui, |ui| {
                            // Keeps controls clear of the scroll bar.
                            ui.set_max_width(ui.available_width() - 10.0);
                            panels::options(ui, panel, &mut self.cx);
                            panels::legend(ui, &look, &panel.view);
                            section(ui, &look, "Gestures and keys", "");
                            self.gestures(ui, &panel.view);
                        });
                });
            });
        if !open {
            *self.options = None;
        }
    }

    /// Everything that can be done with one panel.
    fn menu(&mut self, ui: &mut Ui, panel: &mut Panel) {
        let look = self.cx.look;
        let id = panel.id;
        menu_body(ui, 280.0, |ui| self.menu_items(ui, look, id, panel));
    }

    fn menu_items(&mut self, ui: &mut Ui, look: crate::widgets::Look, id: PanelId, panel: &Panel) {
        if let Some(old) = panel.view.channel() {
            let mono = self.scene(panel).has_one_channel;
            let reason = panels::channel_obstacle(&panel.view, mono);
            let mut channel = old;
            egui::Frame::new()
                .inner_margin(egui::Margin::symmetric(9, 0))
                .show(ui, |ui| {
                    panels::channel_setting(ui, &look, &mut channel, reason);
                });
            if channel != old {
                self.cx
                    .commands
                    .push(Command::On(id, Action::Channel(channel)));
            }
        }
        let mut item = |ui: &mut Ui, icon, label: &str, action: Action, enabled: bool| {
            let keys = self.keymap.text(action);
            ui.add_enabled_ui(enabled, |ui| {
                if menu_item(ui, &look, icon, label, &keys).clicked() {
                    self.cx.commands.push(Command::On(id, action));
                    ui.close();
                }
            });
        };
        let free = !self.locked;
        let grouped = self.shares.len() > 1;
        if panels::has_options(&panel.view) {
            let icon = Some(Icon::Sliders);
            item(ui, icon, "Options", Action::PanelOptions, true);
        }
        if let View::Spectrum(view) = &panel.view {
            let icon = view.compare.then_some(Icon::Check);
            item(ui, icon, "Compare with a reference", Action::Compare, true);
        }
        if panel.view != View::Audit {
            let label = if panel.linked {
                "Unlink: keep its own time"
            } else {
                "Link to the other panels"
            };
            item(ui, None, label, Action::LinkPanel, true);
        }
        let icon = Some(Icon::Expand);
        item(ui, icon, "Maximize or restore", Action::Maximize, true);
        let icon = Some(Icon::Window);
        let movable = free && (self.window == MAIN || grouped);
        item(
            ui,
            icon,
            "Open in its own window",
            Action::DetachPanel,
            movable,
        );
        item(
            ui,
            None,
            "Open tab group in its own window",
            Action::DetachGroup,
            movable,
        );
        if self.window != MAIN {
            let icon = Some(Icon::Return);
            item(
                ui,
                icon,
                "Return window to main window",
                Action::ReturnWindow,
                free,
            );
        }
        item(ui, None, "Duplicate", Action::DuplicatePanel, free);
        item(
            ui,
            Some(Icon::Reset),
            "Reset settings",
            Action::ResetPanel,
            true,
        );

        let shares = self.shares.iter().find(|(other, _)| *other == id);
        let shares = shares.map_or([None; 2], |(_, shares)| *shares);
        if shares.iter().any(Option::is_some) && free {
            hairline(ui, &look);
            for (axis, name, share) in [
                (Axis::Row, "Width", shares[0]),
                (Axis::Column, "Height", shares[1]),
            ] {
                let Some(share) = share else { continue };
                let mut percent = share * 100.0;
                egui::Frame::new()
                    .inner_margin(egui::Margin::symmetric(9, 0))
                    .show(ui, |ui| {
                        let default = percent;
                        setting(ui, &look, name, &mut percent, &default, |ui, value| {
                            let format = |value| format!("{} %", number(value, 0));
                            // A divider can be further out, and must not move by itself.
                            let range = value.min(5.0)..=value.max(95.0);
                            slider(ui, value, range, false, format);
                        });
                    });
                if (percent - share * 100.0).abs() > 0.01 {
                    let command = Command::Share(id, axis, percent / 100.0);
                    self.cx.commands.push(command);
                }
            }
            let mut item = |ui: &mut Ui, label: &str, action: Action| {
                let keys = self.keymap.text(action);
                if menu_item(ui, &look, None, label, &keys).clicked() {
                    self.cx.commands.push(Command::On(id, action));
                    ui.close();
                }
            };
            item(ui, "Equal sizes in this window", Action::Equalize);
        }
        hairline(ui, &look);
        let keys = self.keymap.text(Action::BareMode);
        if menu_item(ui, &look, None, "Bare mode", &keys).clicked() {
            self.run(id, Action::BareMode);
            ui.close();
        }
        let keys = self.keymap.text(Action::ClosePanel);
        ui.add_enabled_ui(free, |ui| {
            if menu_item(ui, &look, Some(Icon::Close), "Close", &keys).clicked() {
                self.run(id, Action::ClosePanel);
                ui.close();
            }
        });
    }

    /// One panel instead of the whole arrangement.
    pub fn maximized(&mut self, ui: &mut Ui, panel: &mut Panel) {
        let whole = ui.max_rect();
        let look = self.cx.look;
        let header = if self.headers == Headers::Hidden {
            0.0
        } else {
            look.metrics.header
        };
        let (strip, body) = whole.split_top_bottom_at_y(whole.top() + header);
        // What fits next to the title, the most important first.
        let control = look.metrics.control;
        let mut free =
            strip.width() - 16.0 - title_width(ui, panel, &self.scene(panel)) - 4.0 - control;
        let has_options = panels::has_options(&panel.view) && free >= control;
        if has_options {
            free -= control;
        }
        let (room, used) = self.room(ui, panel, free);
        let has_help = panels::has_cursor(&panel.view) && free - used >= control;
        let told = header > 0.0 && room == Room::Word;
        self.cx.titled = header > 0.0;
        let headers = std::mem::replace(&mut self.headers, Headers::Hidden);
        self.panel(ui, body, body, panel, Room::None, told);
        self.headers = headers;
        if header == 0.0 {
            return;
        }
        ui.painter()
            .rect_filled(strip, CornerRadius::ZERO, look.tokens.panel);
        let inner = strip.shrink2(vec2(8.0, 0.0));
        let text = RichText::new(panels::title(panel, &self.scene(panel))).font(font::strong());
        let text = text.color(look.tokens.text);
        // The way back always has its place, so a title that is too long ends before it.
        let place = inner.with_max_x((inner.right() - control - 4.0).max(inner.left()));
        ui.new_child(
            UiBuilder::new()
                .max_rect(place)
                .layout(UiLayout::left_to_right(Align::Center)),
        )
        .add(egui::Label::new(text).truncate());
        let mut bar = ui.new_child(UiBuilder::new().max_rect(inner));
        bar.with_layout(UiLayout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            if room != Room::None {
                self.link(ui, panel, strip.with_max_x(ui.max_rect().right()), room);
            }
            if icon_button(ui, &look, Icon::Restore, "Restore", true).clicked() {
                self.run(panel.id, Action::Maximize);
            }
            if has_options {
                let open = *self.options == Some(panel.id);
                let options = icon_button(ui, &look, Icon::Sliders, "Panel options", open);
                if options.clicked() {
                    *self.options = if open { None } else { Some(panel.id) };
                }
            }
            if has_help {
                self.help(ui, &panel.view);
            }
        });
    }
}
