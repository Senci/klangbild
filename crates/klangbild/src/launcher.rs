//! Command palette, and the small dialogs that ask for one line of text.

use std::path::PathBuf;

use eframe::egui::{
    self, Align, Align2, Color32, Context, Id, Key, Layout, Margin, Modal, RichText, Sense, Stroke,
    TextEdit, Ui,
    text::{CCursor, CCursorRange},
    vec2,
};

use crate::{
    action::{ACTIONS, Action, fuzzy},
    app::App,
    appearance::parse_path,
    chrome::kind_label,
    command::Command,
    layout::{LayoutId, PanelId, purpose},
    live::{Live, source_name},
    settings::Choice as _,
    theme::font,
    widgets::{Look, elided, scrolled, scrolled_if, text_button},
    workspace::Window,
};

struct Entry {
    title: String,
    /// Shown on the right: its shortcut, or what kind of thing it is.
    detail: String,
    /// What of that is left where there is no room for all.
    short: String,
    command: Command,
    /// Whether it would do something now. If not, the detail says why.
    ready: bool,
}

pub struct Launcher {
    query: String,
    selected: usize,
    /// Whether the selection moved by keyboard and must be scrolled into view.
    follow: bool,
}

impl Launcher {
    pub fn new(query: String) -> Self {
        Self {
            query,
            selected: 0,
            follow: true,
        }
    }

    /// Returns whether it stays open.
    pub fn show(
        &mut self,
        ctx: &Context,
        look: &Look,
        app: &mut App,
        number: u32,
        live: &Live,
    ) -> bool {
        let screen = ctx.content_rect();
        let width = 520.0f32.min(screen.width() - 24.0);
        let is_low = screen.height() < LOW;
        let top = if is_low {
            4.0
        } else {
            (screen.height() * 0.12).min(90.0)
        };
        let mut run = None;
        let modal = dialog(look, "command palette", top).show(ctx, |ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing.y = 0.0;
            let (up, down, enter) = ui.input_mut(|input| {
                let none = egui::Modifiers::NONE;
                (
                    input.count_and_consume_key(none, Key::ArrowUp),
                    input.count_and_consume_key(none, Key::ArrowDown),
                    input.consume_key(none, Key::Enter),
                )
            });

            let field = TextEdit::singleline(&mut self.query)
                .id(Id::unique("command palette query"))
                .hint_text("Search actions, layouts and sources")
                .font(font::title())
                .frame(
                    egui::Frame::new()
                        .inner_margin(Margin::symmetric(16, if is_low { 5 } else { 13 })),
                )
                .desired_width(width);
            let response = ui.add(field);
            response.request_focus();
            if response.changed() {
                self.selected = 0;
                self.follow = true;
            }
            let line = Stroke::new(1.0, look.tokens.hairline);
            let rect = response.rect;
            ui.painter().hline(rect.x_range(), rect.bottom(), line);

            let entries = search(&self.query, app, number, live);
            if up + down > 0 {
                self.selected = (self.selected + down).saturating_sub(up);
                self.follow = true;
            }
            self.selected = self.selected.min(entries.len().saturating_sub(1));

            let height = if is_low {
                screen.height() - top - rect.height() - 6.0
            } else {
                (screen.height() - top - 90.0).clamp(80.0, 380.0)
            };
            scrolled(ui, "entries", height, |ui| {
                egui::Frame::new()
                    .inner_margin(if is_low { 1.0 } else { 6.0 })
                    .show(ui, |ui| {
                        if entries.is_empty() {
                            ui.add_space(10.0);
                            ui.vertical_centered(|ui| {
                                let text = RichText::new("Nothing matches");
                                ui.label(text.color(look.tokens.text_faint));
                            });
                            ui.add_space(12.0);
                        }
                        // Only a moving pointer takes the selection from the keyboard.
                        let moving = ui.input(|input| input.pointer.is_moving());
                        for (index, entry) in entries.iter().enumerate() {
                            let selected = index == self.selected;
                            let response = row(ui, look, entry, selected);
                            if selected && self.follow {
                                response.scroll_to_me(None);
                            }
                            if response.hovered() && moving {
                                self.selected = index;
                            }
                            if entry.ready && (response.clicked() || (selected && enter)) {
                                run = Some(entry.command.clone());
                            }
                        }
                        self.follow = false;
                    });
            });
        });
        let done = run.is_some();
        app.commands.extend(run);
        !done && !modal.should_close()
    }
}

/// Below this height of a window a dialog uses all of it and scrolls.
const LOW: f32 = 260.0;

/// A dialog near the top of the window.
fn dialog(look: &Look, name: &str, top: f32) -> Modal {
    let id = Id::unique(name);
    let area = Modal::default_area(id).anchor(Align2::CENTER_TOP, vec2(0.0, top));
    let tokens = &look.tokens;
    let frame = egui::Frame::new()
        .fill(tokens.raised)
        .stroke(Stroke::new(1.0, tokens.hairline))
        .corner_radius(10.0)
        .shadow(egui::Shadow {
            offset: [0, 10],
            blur: 36,
            spread: 0,
            color: Color32::from_black_alpha(if tokens.dark { 130 } else { 50 }),
        });
    let veil = Color32::from_black_alpha(if tokens.dark { 90 } else { 40 });
    Modal::new(id).area(area).frame(frame).backdrop_color(veil)
}

fn row(ui: &mut Ui, look: &Look, entry: &Entry, selected: bool) -> egui::Response {
    let tokens = &look.tokens;
    let size = vec2(ui.available_width(), look.metrics.row - 4.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| {
        let name = format!("{} ({})", entry.title, entry.detail);
        egui::WidgetInfo::selected(egui::Role::Button, entry.ready, selected, name)
    });
    if !ui.is_rect_visible(rect) {
        return response;
    }
    if selected {
        ui.painter().rect_filled(rect, 6.0, tokens.control_hover);
    }
    // In a narrow window the title matters more than the shortcut, but not more than the reason
    // why something cannot be done.
    let room = rect.width() - 32.0;
    let width = |text: &str, font| {
        let color = Color32::PLACEHOLDER;
        let galley = ui.painter().layout_no_wrap(text.to_owned(), font, color);
        galley.size().x
    };
    let title = width(&entry.title, font::body());
    let fits = |detail: &str| title + width(detail, font::label()) <= room;
    let text = if fits(&entry.detail) || entry.short.is_empty() {
        &entry.detail
    } else {
        &entry.short
    };
    let detail = if fits(text) {
        room
    } else if entry.ready {
        0.0
    } else {
        room / 2.0
    };
    let used = elided(
        ui.painter(),
        rect.right_center() - vec2(10.0, 0.0),
        Align2::RIGHT_CENTER,
        detail,
        if detail > 0.0 { text } else { "" },
        font::label(),
        tokens.text_faint,
    );
    let color = if !entry.ready {
        tokens.text_faint
    } else if selected {
        tokens.text
    } else {
        tokens.text_muted
    };
    let left = rect.left_center() + vec2(10.0, 0.0);
    elided(
        ui.painter(),
        left,
        Align2::LEFT_CENTER,
        room - used,
        &entry.title,
        font::body(),
        color,
    );
    response
}

#[cfg(test)]
mod layout_tests {
    use super::*;
    use crate::{
        app::tests::Bench,
        cursor::tests::texts,
        layout::{BUILTIN, MAIN},
    };

    fn found(bench: &Bench, query: &str) -> Vec<Entry> {
        let feed = bench.feed_lock();
        search(query, &bench.app, MAIN, &feed.live)
    }

    fn is_layout(entry: &Entry, name: &str) -> bool {
        matches!(&entry.command, Command::Layout(it) if it == name)
    }

    #[test]
    fn the_exact_name_of_a_layout_comes_first() {
        let mut bench = Bench::new("palette-exact");
        // Also names that are words of actions, or the key of one.
        for name in ["Freeze", "L", "Tëst Ünit"] {
            bench.run(Command::SaveAs(name.to_owned()));
        }
        let names = BUILTIN.into_iter().chain(["Freeze", "L", "Tëst Ünit"]);
        for name in names {
            for query in [
                name.to_owned(),
                name.to_lowercase(),
                format!(" {} ", name.to_uppercase()),
            ] {
                let all = found(&bench, &query);
                let titles: Vec<_> = all.iter().take(3).map(|it| &it.title).collect();
                assert!(is_layout(&all[0], name), "{query:?}: {titles:?}");
            }
        }
        // A part of a name changes nothing for others.
        let first = &found(&bench, "freez")[0];
        assert!(matches!(first.command, Command::Action(Action::Freeze)));
    }

    #[test]
    fn layouts_show_their_shortcut() {
        let mut bench = Bench::new("palette-keys");
        let keys: Vec<_> = (0..9)
            .map(|it| bench.app.keys(Action::Layout(it)))
            .collect();
        assert!(keys.iter().all(|it| !it.is_empty()), "{keys:?}");
        let all = found(&bench, "layout");
        for (index, layout) in bench.app.document.layouts.iter().enumerate() {
            let entry = all.iter().find(|it| is_layout(it, &layout.name)).unwrap();
            match keys.get(index) {
                Some(keys) => assert!(entry.detail.ends_with(&keys[..]), "{}", entry.detail),
                // The tenth has none, and does not name another one.
                None => assert!(!entry.detail.contains("Ctrl"), "{}", entry.detail),
            }
        }
        // It stays where there is no room for the words beside it.
        for width in [900.0, 300.0] {
            bench.size = Some(vec2(width, 600.0));
            bench
                .app
                .commands
                .push(Command::Action(Action::CommandPalette));
            for _ in 0..3 {
                bench.pass(MAIN, Vec::new());
            }
            let typed = egui::Event::Text("Mix".to_owned());
            bench.pass(MAIN, vec![typed]);
            let (shapes, _) = bench.pass(MAIN, Vec::new());
            let place = bench
                .app
                .document
                .layouts
                .iter()
                .position(|it| it.name == "Mix");
            let expected = &keys[place.unwrap()];
            let shown = texts(&shapes).join("|");
            assert!(
                shown.contains(&expected[..]),
                "{width}: {expected} in {shown}"
            );
            bench.app.overlay = None;
            bench.settle();
        }
    }
}

#[cfg(test)]
mod blend_tests {
    use super::*;
    use crate::{
        app::tests::Bench,
        layout::{Kind, MAIN, Node, Panel, View},
        settings::ChannelMode,
    };

    #[test]
    fn palette_explains_blend_and_reenables_channel() {
        let mut bench = Bench::new("palette-blend");
        let mut panel = Panel::new(View::new(Kind::Spectrogram));
        let id = panel.id;
        if let View::Spectrogram(view) = &mut panel.view {
            view.mid_side = true;
        }
        let mut layout = bench.app.workspace.capture();
        layout.windows[0].space.root = Some(Node::tabs(vec![panel]));
        bench.app.workspace.apply(&layout);
        bench.settle();
        let find = |bench: &Bench| {
            let feed = bench.feed_lock();
            search("channel right", &bench.app, MAIN, &feed.live)
                .into_iter()
                .find(|entry| {
                    matches!(
                        entry.command,
                        Command::Action(Action::Channel(ChannelMode::Right))
                    )
                })
                .map(|entry| (entry.ready, entry.detail))
                .unwrap()
        };
        assert_eq!(
            find(&bench),
            (
                false,
                "Channel choice resumes when Mid + Side is off.".into()
            )
        );
        if let View::Spectrogram(view) = &mut bench.app.workspace.panel_mut(id).unwrap().view {
            view.mid_side = false;
        }
        assert!(find(&bench).0);
    }
}

fn search(query: &str, app: &App, number: u32, live: &Live) -> Vec<Entry> {
    let window = app.workspace.window(number);
    let focused = window.and_then(Window::target);
    let mut panels = app.workspace.panels();
    let target = panels.find(|panel| Some(panel.id) == focused);
    let target = target.map_or("", |panel| panel.view.kind().label());
    let actions = ACTIONS.iter().filter_map(|entry| {
        let action = entry.action;
        // Layouts are listed by name instead of by number.
        if matches!(action, Action::CommandPalette | Action::Layout(_)) {
            return None;
        }
        let obstacle = app.obstacle(action, number);
        // What cannot be done now is only of interest to someone who looks for it.
        if obstacle.is_some() && query.trim().is_empty() {
            return None;
        }
        let keys = app.keys(action);
        let target = if action.needs_panel() { target } else { "" };
        let score = entry.score(query, &keys, target)?;
        let detail = match obstacle {
            Some(reason) => reason.to_owned(),
            None => format!("{target}  {keys}").trim().to_owned(),
        };
        let found = Entry {
            title: entry.title.to_owned(),
            detail,
            short: String::new(),
            command: Command::Action(action),
            ready: obstacle.is_none(),
        };
        Some((score, found))
    });
    let layouts = app.document.layouts.iter().enumerate();
    let layouts = layouts.map(|(index, layout)| {
        let about = if layout.name == app.document.current().name {
            "Current"
        } else if layout.builtin {
            purpose(&layout.name)
        } else {
            ""
        };
        let keys = app.layout_keys(index);
        Entry {
            title: format!("Layout: {}", layout.name),
            detail: format!("{about}  {keys}").trim().to_owned(),
            short: keys,
            command: Command::Layout(layout.name.clone()),
            ready: true,
        }
    });
    let sources = live.sources.iter().map(|source| Entry {
        title: format!("Source: {}", source_name(&live.sources, source)),
        detail: kind_label(source.kind).to_owned(),
        short: String::new(),
        command: Command::Source(source.id.clone()),
        ready: true,
    });

    let named = layouts
        .chain(sources)
        .filter_map(|entry| Some((fuzzy(query, &entry.title)?, entry)));
    let mut scored: Vec<(usize, Entry)> = actions.chain(named).collect();
    // Who types all of a name means that layout. Stable, so equal matches keep the order of the
    // registry.
    let wanted = query.trim().to_lowercase();
    let is_named = |entry: &Entry| match &entry.command {
        Command::Layout(name) => name.trim().to_lowercase() == wanted,
        _ => false,
    };
    scored.sort_by_key(|(score, entry)| (!is_named(entry), !entry.ready, *score));
    scored.into_iter().map(|(_, entry)| entry).collect()
}

/// What happens with a line of text or a chosen file.
#[derive(Clone, Copy, PartialEq)]
pub enum Then {
    SaveAs,
    Rename,
    Audit,
    Import,
    Export,
    /// For this panel.
    Reference(PanelId),
    NameReference,
}

impl Then {
    pub fn title(self) -> &'static str {
        match self {
            Self::SaveAs => "Save layout as",
            Self::Rename => "Rename layout",
            Self::Audit => "Audit an audio file",
            Self::Import => "Import a layout",
            Self::Export => "Export this layout",
            Self::Reference(_) => "Analyse a file as reference",
            Self::NameReference => "Name this reference",
        }
    }

    fn confirm(self) -> &'static str {
        match self {
            Self::SaveAs => "Save",
            Self::Rename => "Rename",
            Self::Audit => "Audit",
            Self::Import => "Import",
            Self::Export => "Export",
            Self::Reference(_) => "Analyse",
            Self::NameReference => "Keep",
        }
    }

    pub fn with_path(self, path: PathBuf) -> Option<Command> {
        match self {
            Self::Audit => Some(Command::Audit(path)),
            Self::Import => Some(Command::Import(path)),
            Self::Export => Some(Command::Export(path)),
            Self::Reference(panel) => Some(Command::Reference(panel, path)),
            Self::SaveAs | Self::Rename | Self::NameReference => None,
        }
    }

    fn with_text(self, text: &str) -> Option<Command> {
        let name = text.trim();
        match self {
            Self::SaveAs | Self::Rename | Self::NameReference if name.is_empty() => None,
            Self::NameReference => Some(Command::NameReference(name.to_owned())),
            Self::SaveAs => Some(Command::SaveAs(name.to_owned())),
            Self::Rename => Some(Command::Rename(name.to_owned())),
            Self::Audit | Self::Import | Self::Export | Self::Reference(_) => {
                self.with_path(parse_path(text)?)
            }
        }
    }
}

pub struct Prompt {
    then: Then,
    text: String,
    note: String,
    /// The layout that it is about, if it is about one.
    pub layout: Option<LayoutId>,
    fresh: bool,
}

impl Prompt {
    pub fn new(then: Then, text: String) -> Self {
        Self {
            then,
            text,
            note: String::new(),
            layout: None,
            fresh: true,
        }
    }

    /// Says which one of several things it is about.
    pub fn about(then: Then, text: String, note: String) -> Self {
        Self {
            note,
            ..Self::new(then, text)
        }
    }

    pub fn about_layout(self, layout: Option<LayoutId>) -> Self {
        Self { layout, ..self }
    }

    /// Asks for a path because the desktop offers no file dialog.
    pub fn path(then: Then, layout: &str) -> Self {
        let text = if then == Then::Export {
            format!("~/{layout}.json")
        } else {
            String::new()
        };
        Self {
            note: "This desktop offers no file dialog. Enter a path instead.".to_owned(),
            ..Self::new(then, text)
        }
    }

    /// Returns whether it stays open.
    pub fn show(&mut self, ctx: &Context, look: &Look, commands: &mut Vec<Command>) -> bool {
        let tokens = look.tokens;
        let screen = ctx.content_rect();
        let width = 380.0f32.min(screen.width() - 24.0);
        let is_low = screen.height() < LOW;
        let top = if is_low {
            4.0
        } else {
            (screen.height() * 0.2).min(150.0)
        };
        let mut done = false;
        let modal = dialog(look, "prompt", top).show(ctx, |ui| {
            ui.set_width(width);
            let margin = if width < 220.0 { 4.0 } else { 16.0 };
            scrolled_if(ui, is_low, screen.height() - top - 6.0, |ui| {
                egui::Frame::new().inner_margin(margin).show(ui, |ui| {
                    let title = RichText::new(self.then.title()).font(font::title());
                    ui.label(title.color(tokens.text));
                    if !self.note.is_empty() {
                        let note = RichText::new(&self.note).font(font::label());
                        ui.label(note.color(tokens.text_faint));
                    }
                    ui.add_space(8.0);
                    let id = Id::unique("prompt text");
                    let output = TextEdit::singleline(&mut self.text)
                        .id(id)
                        .desired_width(f32::INFINITY)
                        .margin(Margin::symmetric(9, 7))
                        .show(ui);
                    if std::mem::take(&mut self.fresh) {
                        output.response.request_focus();
                        // Select everything, so that typing replaces the suggestion.
                        let mut state = output.state;
                        let end = CCursor::new(self.text.chars().count());
                        let all = CCursorRange::two(CCursor::new(0), end);
                        state.cursor.set_char_range(Some(all));
                        state.store(ui.ctx(), id);
                    }
                    ui.add_space(12.0);

                    let command = self.then.with_text(&self.text);
                    let enter = ui.input(|input| input.key_pressed(Key::Enter));
                    let size = vec2(ui.available_width(), look.metrics.control + 2.0);
                    let layout = Layout::right_to_left(Align::Center).with_main_wrap(true);
                    ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
                    ui.allocate_ui_with_layout(size, layout, |row| {
                        let confirmed = row
                            .add_enabled_ui(command.is_some(), |ui| {
                                text_button(ui, look, self.then.confirm(), true).clicked()
                            })
                            .inner;
                        if command.is_some() && (confirmed || enter) {
                            commands.extend(command);
                            done = true;
                        }
                        done |= text_button(row, look, "Cancel", false).clicked();
                    });
                });
            });
        });
        !done && !modal.should_close()
    }
}
