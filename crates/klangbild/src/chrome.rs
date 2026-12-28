//! Toolbar, notices and the empty window.

use std::time::{Duration, Instant};

use eframe::egui::{
    self, Align, Align2, Color32, Id, Layout, Popup, Rect, Response, RichText, Role, Sense, Stroke,
    StrokeKind, Ui, UiBuilder, WidgetInfo, pos2, vec2,
};
use klangbild_core::{Channels, SourceKind, Status};

use crate::{
    action::Action,
    app::{App, Overlay},
    command::Command,
    layout::{Kind, MAIN, TASKS, View, purpose},
    live::{Live, source_name},
    panels,
    settings::Choice as _,
    theme::font,
    widgets::{
        Icon, Look, elided, hairline, hertz, icon_button, menu_body, menu_item, menu_item_about,
        scrolled_if, text_button,
    },
    workspace::Window,
};

/// What the button of a notice is for. It is only offered as long as it would do just that, because
/// the user goes on with other things while a notice is there.
#[derive(Clone, Debug, PartialEq)]
pub enum Offer {
    /// The change that the notice is about. Its step in the history is known once it is recorded.
    Undo(Option<u64>),
    Unlock,
    /// A copy of the layout with this name.
    SaveAs(String),
    /// A name for the reference with this ID.
    Name(String),
}

impl Offer {
    fn label(&self) -> &'static str {
        match self {
            Self::Undo(_) => "Undo",
            Self::Unlock => "Unlock",
            Self::SaveAs(_) => "Save as\u{2026}",
            Self::Name(_) => "Name\u{2026}",
        }
    }

    fn command(&self) -> Command {
        match self {
            Self::Undo(_) => Command::Action(Action::Undo),
            Self::Unlock => Command::Action(Action::LockLayout),
            Self::SaveAs(_) => Command::Action(Action::SaveLayoutAs),
            Self::Name(id) => Command::AskName(id.clone()),
        }
    }
}

/// A short message at the bottom of the window in use.
pub struct Notice {
    text: String,
    pub offer: Option<Offer>,
    /// Seconds until it disappears.
    life: f64,
    until: Option<f64>,
}

impl Notice {
    fn new(text: impl Into<String>, life: f64) -> Self {
        Self {
            text: text.into(),
            offer: None,
            life,
            until: None,
        }
    }

    pub fn brief(text: impl Into<String>) -> Self {
        Self::new(text, 3.0)
    }

    /// Long enough to read twice.
    pub fn welcome(text: impl Into<String>) -> Self {
        Self::new(text, 15.0)
    }

    pub fn offering(text: impl Into<String>, offer: Offer) -> Self {
        Self {
            offer: Some(offer),
            ..Self::new(text, 7.0)
        }
    }

    #[cfg(test)]
    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn undoable(text: impl Into<String>) -> Self {
        Self::offering(text, Offer::Undo(None))
    }
}

/// What the app has to tell, at the bottom of the window in use.
pub fn notices(app: &mut App, ui: &mut Ui, number: u32, look: &Look) {
    if number != app.in_use {
        return;
    }
    if let Some(notice) = &mut app.notice {
        let now = ui.input(|input| input.time);
        let until = *notice.until.get_or_insert(now + notice.life);
        if now >= until {
            app.notice = None;
        } else {
            ui.ctx()
                .request_repaint_after(Duration::from_secs_f64(until - now));
        }
    }
    if app.notice.is_none() && app.question.is_none() && app.problems.is_empty() {
        return;
    }
    egui::Area::new(Id::unique(("notice", number)))
        .anchor(Align2::CENTER_BOTTOM, vec2(0.0, -14.0))
        .order(egui::Order::Foreground)
        .show(ui.ctx(), |ui| {
            let screen = ui.ctx().content_rect().size();
            let is_small = is_small(screen);
            scrolled_if(ui, is_small, screen.y - 24.0, |ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                // Even an empty scroll area takes room and covers what is below it.
                if !app.problems.is_empty() {
                    problems(app, ui, look);
                }
                if let Some(notice) = &app.notice {
                    let offer = notice.offer.as_ref();
                    match message(ui, look, &notice.text, offer.map(Offer::label)) {
                        Some(Answer::Act) => {
                            app.commands.extend(offer.map(Offer::command));
                            app.notice = None;
                        }
                        Some(Answer::Dismiss) => app.notice = None,
                        None => {}
                    }
                }
                if let Some(question) = &app.question {
                    match message(ui, look, &question.text, Some("Quit anyway")) {
                        // It has to stay, because it is what the user agrees to.
                        Some(Answer::Act) => app.commands.push(Command::Action(Action::Quit)),
                        Some(Answer::Dismiss) => app.question = None,
                        None => {}
                    }
                }
            });
        });
}

/// Whether a message needs its buttons below its text, and to be scrolled.
fn is_small(screen: egui::Vec2) -> bool {
    screen.x < 260.0 || screen.y < 200.0
}

fn problems(app: &mut App, ui: &mut Ui, look: &Look) {
    let height = ui.ctx().content_rect().height() * 0.5;
    egui::ScrollArea::vertical()
        .max_height(height)
        .stick_to_bottom(true)
        .show(ui, |ui| {
            let commands = &mut app.commands;
            app.problems.retain(|problem| {
                let button = problem.action.map(|(label, _)| label);
                let answer = message(ui, look, &problem.text, button);
                if matches!(answer, Some(Answer::Act)) {
                    let action = problem.action.map(|(_, action)| Command::Action(action));
                    commands.extend(action);
                }
                answer.is_none()
            });
        });
}

#[derive(Clone, Copy)]
enum Answer {
    Act,
    Dismiss,
}

fn message(ui: &mut Ui, look: &Look, text: &str, button: Option<&str>) -> Option<Answer> {
    let tokens = look.tokens;
    let screen = ui.ctx().content_rect();
    let frame = egui::Frame::new()
        .fill(tokens.raised)
        .stroke(Stroke::new(1.0, tokens.hairline))
        .corner_radius(9.0)
        .shadow(ui.visuals().popup_shadow)
        .inner_margin(egui::Margin::symmetric(12, 6));
    let is_small = is_small(screen.size());
    let beside = match button {
        _ if is_small => 60.0,
        Some(_) => 170.0,
        None => 90.0,
    };
    let width = (screen.width() - beside).clamp(60.0, 460.0);
    let mut answer = None;
    let mut buttons = |ui: &mut Ui| {
        if let Some(label) = button
            && text_button(ui, look, label, false).clicked()
        {
            answer = Some(Answer::Act);
        }
        if icon_button(ui, look, Icon::Close, "Dismiss", false).clicked() {
            answer = Some(Answer::Dismiss);
        }
    };
    frame.show(ui, |ui| {
        let galley = ui
            .painter()
            .layout(text.to_owned(), font::body(), tokens.text, width);
        if is_small {
            ui.set_width(width);
            ui.label(galley);
            ui.horizontal(buttons);
            return;
        }
        ui.horizontal(|ui| {
            ui.label(galley);
            if button.is_some() {
                ui.add_space(4.0);
            }
            buttons(ui);
        });
    });
    answer
}

/// The main window without panels.
pub fn empty_window(ui: &mut Ui, area: Rect, look: &Look, commands: &mut Vec<Command>) {
    let tokens = look.tokens;
    let size = vec2(area.width().min(330.0), 120.0);
    let block = Rect::from_center_size(area.center(), size);
    let layout = Layout::top_down(Align::Center);
    let mut ui = ui.new_child(UiBuilder::new().max_rect(block).layout(layout));
    let title = RichText::new("This window is empty").font(font::title());
    ui.label(title.color(tokens.text));
    let hint = RichText::new("Add a panel, or go back to the saved layout.");
    ui.label(hint.color(tokens.text_faint));
    ui.add_space(12.0);
    let row = vec2(size.x.min(206.0), if size.x < 206.0 { 64.0 } else { 30.0 });
    let (row, _) = ui.allocate_exact_size(row, Sense::hover());
    let layout = Layout::left_to_right(Align::Center).with_main_wrap(true);
    let mut ui = ui.new_child(UiBuilder::new().max_rect(row).layout(layout));
    let add = text_button(&mut ui, look, "Add panel", true);
    Popup::menu(&add).show(|ui| add_menu(ui, look, commands));
    if text_button(&mut ui, look, "Reset layout", false).clicked() {
        commands.push(Command::Action(Action::ResetLayout));
    }
}

fn add_menu(ui: &mut Ui, look: &Look, commands: &mut Vec<Command>) {
    menu_body(ui, 190.0, |ui| {
        for kind in Kind::ALL {
            if menu_item(ui, look, None, kind.label(), "").clicked() {
                commands.push(Command::Action(Action::Add(*kind)));
                ui.close();
            }
        }
    });
}

pub fn kind_label(kind: SourceKind) -> &'static str {
    match kind {
        SourceKind::Output => "Output",
        SourceKind::Input => "Input",
        SourceKind::Application => "Application",
    }
}

pub fn toolbar(app: &mut App, ui: &mut Ui, bar: Rect, look: &Look, live: &Live) {
    let tokens = look.tokens;
    let line = Stroke::new(1.0, tokens.hairline);
    ui.painter().hline(bar.x_range(), bar.bottom() - 0.5, line);
    let inner = bar.shrink2(vec2(8.0, 0.0));

    let layout = Layout::right_to_left(Align::Center);
    let builder = UiBuilder::new().max_rect(inner).layout(layout);
    let mut right = ui.new_child(builder.id_salt("right"));
    right.spacing_mut().item_spacing.x = 2.0;
    let settings = matches!(&app.overlay, Some((MAIN, Overlay::Preferences(_))));
    // In the narrowest windows the source and the search stay; the search finds the rest.
    let tiny = bar.width() < 200.0;
    if !tiny {
        tool(
            app,
            &mut right,
            look,
            Icon::Gear,
            Action::Settings,
            settings,
        );
    }
    tool(
        app,
        &mut right,
        look,
        Icon::Search,
        Action::CommandPalette,
        false,
    );
    if !tiny {
        let add = icon_button(&mut right, look, Icon::Plus, "Add panel", false);
        Popup::menu(&add).show(|ui| add_menu(ui, look, &mut app.commands));
    }
    if app.workspace.locked {
        tool(app, &mut right, look, Icon::Lock, Action::LockLayout, true);
    }
    let current = app.document.current();
    let mut name = current.name.clone();
    if current.is_modified() {
        name.push_str(" *");
    }
    let width = if bar.width() < 560.0 { 0.0 } else { 170.0 };
    let mark = Mark::Icon(Icon::Layout);
    let layouts = dropdown(&mut right, look, "Layout", mark, &name, width);
    Popup::menu(&layouts).show(|ui| layout_menu(app, ui, look));
    let end = right.min_rect().left();

    let area = inner.with_max_x(end - 6.0);
    let layout = Layout::left_to_right(Align::Center);
    let builder = UiBuilder::new().max_rect(area).layout(layout);
    let mut left = ui.new_child(builder.id_salt("left"));
    left.spacing_mut().item_spacing.x = 4.0;
    let frozen = live.is_frozen();
    let icon = if frozen { Icon::Play } else { Icon::Pause };
    tool(app, &mut left, look, icon, Action::Freeze, frozen);

    let signal = live.now();
    let silent = signal.is_silent(Instant::now());

    let (label, color) = match &signal.status {
        Status::Running { label, source, .. } => {
            let color = if silent {
                tokens.text_faint
            } else {
                tokens.accent
            };
            (live.name_of(source, label), color)
        }
        Status::Idle => ("Choose a source".to_owned(), tokens.text_faint),
        Status::Connecting => ("Connecting\u{2026}".to_owned(), tokens.text_faint),
        Status::Lost { label } => (format!("{label}: gone"), tokens.warning),
        // The source engine is never asked for audits.
        Status::Error(_) | Status::Auditing { .. } | Status::AuditFailed { .. } => {
            ("Source error".to_owned(), tokens.warning)
        }
    };
    let room = left.available_width().min(260.0);
    let source = dropdown(&mut left, look, "Source", Mark::Dot(color), &label, room);
    Popup::menu(&source).show(|ui| source_menu(app, ui, look, live));

    let mut facts = Vec::new();
    // Whether the panels are about what runs now.
    let mut current = true;
    if frozen {
        let mut panels = app.workspace.panels();
        let some_go_on = panels.any(|panel| !panel.linked && panel.view != View::Audit);
        let frozen = if some_go_on {
            "Linked frozen"
        } else {
            "Frozen"
        };
        // They may show another source than the one that is running now. Other windows have no
        // toolbar, and what is hidden is nothing to talk about.
        let drawn = app.workspace.window(MAIN).map(Window::drawn);
        let (sources, is_current) =
            panels::held_sources(&drawn.unwrap_or_default(), live, app.cursor.as_ref());
        current = is_current;
        let mut text = format!("{frozen}{sources}");
        let color = tokens.accent;
        let full = left
            .painter()
            .layout_no_wrap(text.clone(), font::label(), color);
        if left.available_width() < full.size().x + 10.0 {
            frozen.clone_into(&mut text);
        }
        facts.push((text, color));
    } else if silent {
        facts.push(("Silent".to_owned(), tokens.text_muted));
    }
    // The first source's own name already says it.
    if app.demo && label != "Demo signal" {
        facts.push(("Demo signal".to_owned(), tokens.text_muted));
    }
    if let Some(format) = signal.format().filter(|_| current) {
        let channels = match format.channels {
            Channels::Mono => "mono".to_owned(),
            Channels::Stereo => "stereo".to_owned(),
            Channels::Other(count) => format!("{count} channels"),
        };
        let text = format!("{} {channels}", hertz(format.sample_rate as f32));
        facts.push((text, tokens.text_faint));
    }
    for (text, color) in facts {
        let galley = left.painter().layout_no_wrap(text, font::label(), color);
        if left.available_width() < galley.size().x + 10.0 {
            break;
        }
        left.add_space(8.0);
        let (rect, _) = left.allocate_exact_size(galley.size(), Sense::hover());
        left.painter().galley(rect.min, galley, color);
    }
}

/// An icon that runs an action, named after it and its shortcut.
fn tool(app: &mut App, ui: &mut Ui, look: &Look, icon: Icon, action: Action, on: bool) {
    let title = action.entry().title;
    let keys = app.keys(action);
    let name = if keys.is_empty() {
        title.to_owned()
    } else {
        format!("{title} ({keys})")
    };
    if icon_button(ui, look, icon, &name, on).clicked() {
        app.commands.push(Command::Action(action));
    }
}

enum Mark {
    Dot(Color32),
    Icon(Icon),
}

/// A quiet button that opens a menu. Without enough width it shows only its mark.
fn dropdown(
    ui: &mut Ui,
    look: &Look,
    name: &str,
    mark: Mark,
    text: &str,
    max_width: f32,
) -> Response {
    let tokens = look.tokens;
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font::strong(), tokens.text);
    let compact = max_width < 70.0;
    let width = if compact {
        look.metrics.control
    } else {
        (galley.size().x + 50.0).min(max_width)
    };
    let size = vec2(width, look.metrics.control);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let full = format!("{name}: {text}");
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, &full));
    if response.hovered() || response.has_focus() {
        ui.painter().rect_filled(rect, 6.0, tokens.control_hover);
    }
    if response.has_focus() {
        let stroke = Stroke::new(1.5, tokens.accent);
        ui.painter()
            .rect_stroke(rect, 6.0, stroke, StrokeKind::Inside);
    }
    let x = if compact {
        rect.center().x
    } else {
        rect.left() + 14.0
    };
    let at = pos2(x, rect.center().y);
    match mark {
        Mark::Dot(color) => {
            ui.painter().circle_filled(at, 3.5, color);
        }
        Mark::Icon(icon) => {
            let place = Rect::from_center_size(at, vec2(16.0, 16.0));
            icon.paint(ui.painter(), place, tokens.text_muted);
        }
    }
    if !compact {
        let left = at + vec2(13.0, 0.0);
        elided(
            ui.painter(),
            left,
            Align2::LEFT_CENTER,
            rect.right() - 20.0 - left.x,
            text,
            font::strong(),
            tokens.text,
        );
        let chevron = Rect::from_center_size(pos2(rect.right() - 11.0, at.y), vec2(12.0, 12.0));
        Icon::Chevron.paint(ui.painter(), chevron, tokens.text_faint);
    }
    response.on_hover_text(full)
}

fn source_menu(app: &mut App, ui: &mut Ui, look: &Look, live: &Live) {
    menu_body(ui, 270.0, |ui| source_items(app, ui, look, live));
}

fn source_items(app: &mut App, ui: &mut Ui, look: &Look, live: &Live) {
    let check = |on: bool| on.then_some(Icon::Check);
    let mut chosen = None;
    let follows = app.following && !app.demo;
    let signal = live.now();
    // What the default is at the moment.
    let resolved = signal.source().zip(signal.label()).filter(|_| follows);
    let resolved = resolved.map_or(String::new(), |(id, label)| live.name_of(id, label));
    if menu_item(ui, look, check(follows), "Default output", &resolved).clicked() {
        chosen = Some(Command::Action(Action::FollowDefault));
    }
    // The source that runs, or the one that was asked for until it does. Never a namesake.
    let active = match &signal.status {
        _ if follows => None,
        Status::Running { source, .. } => Some(source),
        Status::Connecting => app.requested.as_ref(),
        _ => None,
    }
    .cloned();
    let mut group = |ui: &mut Ui, title: &str, kinds: &[SourceKind]| {
        let sources = live.sources.iter();
        for (index, source) in sources
            .filter(|source| kinds.contains(&source.kind))
            .enumerate()
        {
            if index == 0 {
                heading(ui, look, title);
            }
            let icon = check(active.as_ref() == Some(&source.id));
            let name = source_name(&live.sources, source);
            if menu_item(ui, look, icon, &name, "").clicked() {
                chosen = Some(Command::Source(source.id.clone()));
            }
        }
    };
    let all = [
        SourceKind::Output,
        SourceKind::Application,
        SourceKind::Input,
    ];
    if app.demo {
        group(ui, "Demo", &all);
    } else {
        group(ui, "Outputs", &all[..1]);
        group(ui, "Applications", &all[1..2]);
        group(ui, "Inputs and microphones", &all[2..]);
        heading(ui, look, "Demo");
        if menu_item(ui, look, None, "Demo signal", "").clicked() {
            chosen = Some(Command::Action(Action::PlayDemo));
        }
    }
    hairline(ui, look);
    item(app, ui, look, Action::OpenFile);
    let running = live.now().is_running();
    ui.add_enabled_ui(running, |ui| {
        if menu_item(ui, look, None, "Stop listening", "").clicked() {
            chosen = Some(Command::Action(Action::StopSource));
        }
    });
    if chosen.is_some() {
        ui.close();
    }
    app.commands.extend(chosen);
}

fn heading(ui: &mut Ui, look: &Look, text: &str) {
    ui.add_space(6.0);
    let size = vec2(ui.available_width(), 20.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().text(
        rect.left_center() + vec2(9.0, 0.0),
        Align2::LEFT_CENTER,
        text,
        font::label(),
        look.tokens.text_faint,
    );
}

/// A menu entry straight from the registry.
fn item(app: &mut App, ui: &mut Ui, look: &Look, action: Action) {
    let keys = app.keys(action);
    ui.add_enabled_ui(app.can(action, MAIN), |ui| {
        if menu_item(ui, look, None, action.entry().title, &keys).clicked() {
            app.commands.push(Command::Action(action));
            ui.close();
        }
    });
}

fn layout_menu(app: &mut App, ui: &mut Ui, look: &Look) {
    menu_body(ui, 380.0, |ui| layout_items(app, ui, look));
}

fn layout_items(app: &mut App, ui: &mut Ui, look: &Look) {
    let current = app.document.current().name.clone();
    let layouts = &app.document.layouts;
    let place = |name: &str| layouts.iter().position(|it| it.builtin && it.name == name);
    let tasks: Vec<_> = TASKS.into_iter().filter_map(place).collect();
    let is_general = |index: &usize| layouts[*index].builtin && !tasks.contains(index);
    let general: Vec<_> = (0..layouts.len()).filter(is_general).collect();
    let own: Vec<_> = (0..layouts.len())
        .filter(|it| !layouts[*it].builtin)
        .collect();
    let mut chosen = None;
    egui::ScrollArea::vertical()
        .max_height(420.0)
        .show(ui, |ui| {
            for (title, group) in [("Yours", own), ("For a task", tasks), ("General", general)] {
                if group.is_empty() {
                    continue;
                }
                heading(ui, look, title);
                for index in group {
                    let layout = &layouts[index];
                    let keys = app.layout_keys(index);
                    let changed = if layout.is_modified() { " *" } else { "" };
                    let check = (layout.name == current).then_some(Icon::Check);
                    let label = format!("{}{changed}", layout.name);
                    let about = if layout.builtin {
                        purpose(&layout.name)
                    } else {
                        ""
                    };
                    if menu_item_about(ui, look, check, &label, about, &keys).clicked() {
                        chosen = Some(layout.name.clone());
                        ui.close();
                    }
                }
            }
        });
    app.commands.extend(chosen.map(Command::Layout));
    for group in [
        &[
            Action::SaveLayout,
            Action::SaveLayoutAs,
            Action::ResetLayout,
        ][..],
        &[
            Action::RenameLayout,
            Action::DuplicateLayout,
            Action::DeleteLayout,
            Action::ImportLayout,
            Action::ExportLayout,
        ],
        &[Action::Equalize, Action::LockLayout, Action::BareMode],
    ] {
        hairline(ui, look);
        for action in group {
            item(app, ui, look, *action);
        }
    }
}

impl App {
    /// The shortcut of an action as text, or nothing.
    pub fn keys(&self, action: Action) -> String {
        self.keymap.text(action)
    }

    /// The shortcut of a layout by its place in the list. Only the first ones have one.
    pub fn layout_keys(&self, index: usize) -> String {
        if index < 9 {
            self.keys(Action::Layout(index))
        } else {
            String::new()
        }
    }

    /// Whether an action would do anything right now.
    pub fn can(&self, action: Action, number: u32) -> bool {
        self.obstacle(action, number).is_none()
    }

    /// Why an action would do nothing right now, and what helps.
    pub fn obstacle(&self, action: Action, number: u32) -> Option<&'static str> {
        if self.workspace.locked && action.rearranges() {
            return Some("Unlock the layout first");
        }
        let current = self.document.current();
        let window = self.workspace.window(number);
        let (possible, reason) = match action {
            action if action.needs_panel() => {
                let target = window.and_then(Window::target);
                let mut panels = self.workspace.panels();
                let panel = panels.find(|panel| Some(panel.id) == target);
                let view = panel.map(|panel| &panel.view);
                let timed = self.timed_panel(number);
                if view.is_none() {
                    (false, "Open or focus a panel first")
                } else if action == Action::LinkPanel {
                    let audit = view == Some(&View::Audit);
                    (!audit, "A file audit has no time to share")
                } else if matches!(action, Action::Channel(_)) {
                    let panel = panel.expect("panel exists when its view exists");
                    let reason = panels::channel_obstacle(&panel.view, self.is_mono(panel.id));
                    (reason.is_none(), reason.unwrap_or(""))
                } else if matches!(
                    action,
                    Action::LessTime | Action::MoreTime | Action::DefaultTime
                ) {
                    (timed.is_some(), "Focus a spectrogram first")
                } else if matches!(action, Action::Pan(_)) {
                    let own = timed.is_some_and(|panel| !panel.linked);
                    match (own, self.is_frozen()) {
                        (true, _) => (false, "An unlinked panel does not freeze"),
                        (_, false) => (false, "Freeze the picture first"),
                        _ => (timed.is_some(), "Focus a spectrogram first"),
                    }
                } else if matches!(action, Action::Cursor(_)) {
                    let steerable = view.is_some_and(panels::has_cursor);
                    (steerable, "Focus a spectrogram or the oscilloscope first")
                } else {
                    (true, "")
                }
            }
            action if action.needs_spectrum() => {
                let has_reference = || {
                    let panel = self.compared_panel(number, action);
                    panel.is_some_and(|(_, view)| view.reference.is_some())
                };
                if self.compared_panel(number, action).is_none() {
                    (false, "Open a spectrum first")
                } else if action == Action::NameReference {
                    (has_reference(), "This panel has no reference")
                } else {
                    let is_busy = action != Action::Compare && self.measuring.is_some();
                    (!is_busy, "Another reference is being measured")
                }
            }
            Action::KeepReference | Action::CancelReference => match self.measuring {
                None => (false, "No reference is being measured"),
                Some(Some(why)) if action == Action::KeepReference => (false, why),
                Some(_) => (true, ""),
            },
            Action::TapTempo | Action::BeatAtCursor | Action::BeatAtAttack => {
                if self.is_frozen() {
                    (false, "Resume the linked picture first")
                } else {
                    (
                        self.document.settings.analysis.local_grid,
                        "Turn on local beats first",
                    )
                }
            }
            Action::LocalBeats(true)
            | Action::CompareTime(
                crate::local_time::Mode::HitOnce | crate::local_time::Mode::HitRepeat,
            ) => (!self.is_frozen(), "Resume the linked picture first"),
            Action::CompareTime(crate::local_time::Mode::Beats) => {
                if self.is_frozen() {
                    (false, "Resume the linked picture first")
                } else {
                    (
                        self.document.settings.analysis.local_grid,
                        "Turn on local beats and set beat one first",
                    )
                }
            }
            Action::HideCursor => (self.cursor.is_some(), "There is no cursor"),
            Action::Undo => (self.history.can_undo(), "Nothing to undo"),
            Action::Redo => (self.history.can_redo(), "Nothing to redo"),
            Action::SaveLayout | Action::ResetLayout => {
                (current.is_modified(), "The layout has no changes")
            }
            Action::RenameLayout | Action::DeleteLayout => {
                (!current.builtin, "Built in; save a copy first")
            }
            Action::ReturnWindow => (number != MAIN, "Only in a detached window"),
            Action::ReopenPanel => (!self.workspace.closed.is_empty(), "No closed panel"),
            Action::SetAside => (self.saver.is_protected(), "Nothing is in the way of saving"),
            Action::Layout(index) => (index < self.document.layouts.len(), "No such layout"),
            _ => (true, ""),
        };
        (!possible).then_some(reason)
    }
}

#[cfg(test)]
mod tests {
    use eframe::egui::{Pos2, Shape};
    use klangbild_core::{Channels, Event, SourceId, SourceInfo};

    use super::*;
    use crate::{
        app::tests::Bench, live::tests::running, panels::tests::Script, widgets::tests::look,
    };

    /// The entries of the source menu that carry a check mark.
    fn checked(bench: &mut Bench, live: &Live) -> Vec<String> {
        let (ctx, look) = (bench.ctx.clone(), look());
        let output = ctx.run_ui(Default::default(), |ui| {
            source_items(&mut bench.app, ui, &look, live);
        });
        let mut texts: Vec<(Pos2, String)> = Vec::new();
        let mut marks = Vec::new();
        for shape in &output.shapes {
            let rect = shape.shape.visual_bounding_rect();
            match &shape.shape {
                Shape::Text(text) => {
                    texts.push((rect.left_center(), text.galley.text().to_owned()));
                }
                // Check marks are drawn as lines; there are no other icons in this menu.
                Shape::Path(_) => marks.push(rect.center()),
                _ => {}
            }
        }
        output.drop_without_applying_deltas();
        let mut found = Vec::new();
        for mark in marks {
            let row = texts.iter().filter(|(at, _)| (at.y - mark.y).abs() < 10.0);
            let label = row.min_by(|(a, _), (b, _)| a.x.total_cmp(&b.x));
            found.push(label.expect("a mark belongs to an entry").1.clone());
        }
        found
    }

    #[test]
    fn the_menu_marks_the_source_that_runs_and_never_its_namesake() {
        let source = |number: u32| SourceInfo {
            id: SourceId(format!("output:1.{number}")),
            kind: SourceKind::Output,
            label: "Review".to_owned(),
            is_default: number == 70,
        };
        let mut bench = Bench::new("menu");
        let mut live = Live::new();
        let mut apply = |events: Vec<Event>| {
            live.drain(&mut Script(events.into()));
            checked(&mut bench, &live)
        };
        let run = |number: u32, epoch: u64| {
            running(&format!("output:1.{number}"), epoch, Channels::Stereo)
        };
        let marks = apply(vec![
            Event::Sources(vec![source(70), source(71)]),
            run(70, 1),
        ]);
        assert_eq!(marks, ["Default output"]);

        bench.run(Command::Source(source(71).id));
        let mut apply = |events: Vec<Event>| {
            live.drain(&mut Script(events.into()));
            checked(&mut bench, &live)
        };
        assert_eq!(
            apply(vec![Event::Status(Status::Connecting)]),
            ["Review (#71)"]
        );
        assert_eq!(apply(vec![run(71, 2)]), ["Review (#71)"]);
        // It goes away, and its namesake stays.
        let lost = Event::Status(Status::Lost {
            label: "Review".to_owned(),
        });
        let gone = Event::Sources(vec![source(70)]);
        assert_eq!(apply(vec![lost, gone]), [""; 0]);
        // It comes back with another ID, but nobody chose that.
        assert_eq!(
            apply(vec![Event::Sources(vec![source(70), source(72)])]),
            [""; 0]
        );
        assert_eq!(apply(vec![run(72, 3)]), ["Review (#72)"]);
    }
}
