//! Settings, as a sheet beside the signal so that every change is visible at once.

use eframe::egui::{
    self, Align, Align2, Color32, Context, Event, Id, Key, Label, Layout, Margin, Rect, RichText,
    Role, Sense, Stroke, TextEdit, Ui, UiBuilder, Vec2, WidgetInfo, vec2,
};

use crate::{
    action::{ACTIONS, Action, Chord, Keymap, bind, displaced},
    app::{App, app_id, window_title},
    command::Command,
    layout::MAIN,
    live::Live,
    panels::{
        PanelCx,
        scope::trigger_settings,
        spectrum::{fft_setting, swatch},
    },
    settings::{Accent, Appearance, Choice as _, Palette, SCALE_RANGE, Settings, Windows},
    theme::{Tokens, font},
    widgets::{
        BAR, Icon, Look, choose, hairline, icon_button, keycap, number, scrolled_if, section,
        segmented, setting, text_button, toggle,
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Tab {
    Appearance,
    Windows,
    Analysis,
    LocalTime,
    Shortcuts,
}

pub struct Preferences {
    tab: Tab,
    filter: String,
    /// The action that waits for a key, and a pressed one that is already taken.
    recording: Option<(Action, Option<Chord>)>,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            tab: Tab::Appearance,
            filter: String::new(),
            recording: None,
        }
    }
}

/// Below this height the sheet covers all of the window and scrolls as a whole.
const LOW: f32 = 260.0;

impl Preferences {
    pub fn local_time() -> Self {
        Self {
            tab: Tab::LocalTime,
            ..Self::default()
        }
    }

    pub fn is_recording(&self) -> bool {
        self.recording.is_some()
    }

    /// Returns whether it stays open.
    pub fn show(
        &mut self,
        ctx: &Context,
        area: Rect,
        look: &Look,
        theme: egui::Theme,
        app: &mut App,
        live: &mut Live,
    ) -> bool {
        let tokens = look.tokens;
        // A low window has no room for the toolbar as well.
        let is_low = area.height() < LOW;
        let area = if is_low { ctx.content_rect() } else { area };
        let width = 420.0f32.min(area.width());
        let sheet = area.with_min_x(area.right() - width);
        let mut open = true;
        egui::Area::new(Id::unique("settings"))
            .order(egui::Order::Middle)
            .fixed_pos(sheet.min)
            .constrain(false)
            .show(ctx, |ui| {
                let (rect, _) = ui.allocate_exact_size(sheet.size(), Sense::click());
                let shadow = egui::Shadow {
                    offset: [0, 0],
                    blur: 24,
                    spread: 0,
                    color: Color32::from_black_alpha(if tokens.dark { 90 } else { 26 }),
                };
                let painter = ui.painter().with_clip_rect(area);
                painter.add(shadow.as_shape(rect, 0.0));
                painter.rect_filled(rect, 0.0, tokens.raised);
                let line = Stroke::new(1.0, tokens.hairline);
                painter.vline(rect.left(), rect.y_range(), line);

                let margin = if width < 360.0 { 10.0 } else { 18.0 };
                let inner = rect.shrink2(vec2(margin, if is_low { 2.0 } else { 10.0 }));
                let mut ui = ui.new_child(UiBuilder::new().max_rect(inner));
                open = self.contents(&mut ui, look, theme, app, live, is_low);
            });
        open
    }

    fn contents(
        &mut self,
        ui: &mut Ui,
        look: &Look,
        theme: egui::Theme,
        app: &mut App,
        live: &mut Live,
        is_low: bool,
    ) -> bool {
        // There the parts above and below would leave no room for the settings.
        let height = ui.available_height();
        let mut open = true;
        scrolled_if(ui, is_low, height, |ui| {
            ui.horizontal(|ui| {
                let title = RichText::new("Settings").font(font::title());
                ui.label(title.color(look.tokens.text));
                // As high as the button, also where the height is not limited.
                let size = vec2(ui.available_width(), look.metrics.control);
                ui.allocate_ui_with_layout(size, Layout::right_to_left(Align::Center), |ui| {
                    open = !icon_button(ui, look, Icon::Close, "Close settings", false).clicked();
                });
            });
            ui.add_space(6.0);
            let before = self.tab;
            let tabs = [
                (Tab::Appearance, "Appearance"),
                (Tab::Windows, "Windows"),
                (Tab::Analysis, "Analysis"),
                (Tab::LocalTime, "Local time"),
                (Tab::Shortcuts, "Shortcuts"),
            ];
            segmented(ui, look, &mut self.tab, &tabs);
            if before != self.tab {
                self.recording = None;
            }
            ui.add_space(2.0);

            let tab = self.tab;
            let narrow = ui.available_width() < 250.0;
            let rows = if narrow { 2.0 } else { 1.0 };
            let footer = (look.metrics.control + 4.0) * rows + 16.0;
            let mut content = |ui: &mut Ui| match self.tab {
                Tab::Appearance => {
                    let keys = app.keys(Action::PanelOptions);
                    let settings = &mut app.document.settings.appearance;
                    appearance(ui, look, theme, settings, &keys);
                }
                Tab::Windows => windows(ui, look, app),
                Tab::Analysis => analysis(ui, look, theme, app, live),
                Tab::LocalTime => local_time(ui, look, app, live),
                Tab::Shortcuts => self.shortcuts(ui, look, app),
            };
            if is_low {
                content(ui);
            } else {
                egui::ScrollArea::vertical()
                    .id_salt(tab)
                    .max_height((ui.available_height() - footer).max(40.0))
                    .auto_shrink(false)
                    .show(ui, |ui| {
                        ui.set_max_width(ui.available_width() - BAR);
                        content(ui);
                    });
            }
            hairline(ui, look);
            ui.horizontal_wrapped(|ui| {
                for action in [Action::Undo, Action::Redo] {
                    ui.add_enabled_ui(app.can(action, MAIN), |ui| {
                        if text_button(ui, look, action.entry().title, false).clicked() {
                            app.commands.push(Command::Action(action));
                        }
                    });
                }
                if !narrow {
                    let layout = Layout::right_to_left(Align::Center);
                    ui.with_layout(layout, |ui| reset_all(ui, look, app));
                }
            });
            if narrow {
                reset_all(ui, look, app);
            }
        });
        open
    }

    fn shortcuts(&mut self, ui: &mut Ui, look: &Look, app: &mut App) {
        ui.add_space(8.0);
        let field = TextEdit::singleline(&mut self.filter)
            .hint_text("Find an action")
            .desired_width(f32::INFINITY)
            .margin(Margin::symmetric(9, 6));
        ui.add(field);
        let overrides = &mut app.document.settings.shortcuts;
        self.record(ui, overrides);
        let keymap = Keymap::new(overrides);
        let filter = self.filter.to_lowercase();
        let mut group = "";
        for entry in ACTIONS {
            let keys = keymap.text(entry.action);
            let named = entry.title.to_lowercase().contains(&filter);
            if !named
                && entry
                    .score(&filter, &keys, "")
                    .is_none_or(|score| score > 3)
            {
                continue;
            }
            if entry.group != group {
                group = entry.group;
                section(ui, look, group, "");
            }
            let action = entry.action;
            let recording = self.recording.filter(|(active, _)| *active == action);
            let chord = keymap.chord(action);
            let mut value = overrides.get(entry.id).cloned();
            let changed = value.is_some();
            let (mut record, mut clear) = (false, false);
            setting(ui, look, entry.title, &mut value, &None, |ui, _| {
                if recording.is_some() {
                    let text = RichText::new("Press keys, or Esc to cancel");
                    ui.label(text.font(font::label()).color(look.tokens.accent));
                    return;
                }
                let text = chord.map_or("Set".to_owned(), Chord::label);
                let name = format!("Change the shortcut for: {}", entry.title);
                let key = key_button(ui, look, &text, chord.is_some(), &name);
                record = key.clicked();
                if chord.is_some() {
                    clear = clear_button(ui, look, &key, entry.title);
                }
            });
            if let Some((keys, other)) = displaced(overrides, entry) {
                let text = format!("{} is yours for: {}", keys.label(), other.title);
                let text = RichText::new(text).font(font::small());
                ui.label(text.color(look.tokens.text_faint));
            }
            if changed && value.is_none() {
                overrides.remove(entry.id);
            }
            if clear {
                bind(overrides, action, None);
            }
            if record {
                self.recording = Some((action, None));
            }
            if let Some((_, Some(taken))) = recording {
                let others = keymap.conflicts(action, taken);
                match conflict(ui, look, taken, &others) {
                    Some(true) => {
                        for other in others {
                            bind(overrides, other, None);
                        }
                        bind(overrides, action, Some(taken));
                        self.recording = None;
                    }
                    Some(false) => self.recording = None,
                    None => {}
                }
            }
        }
    }

    /// Takes the next key for the action that waits for one. A key that is already in use is kept
    /// until the user decides.
    fn record(&mut self, ui: &Ui, overrides: &mut Overrides) {
        let Some((action, _)) = self.recording else {
            return;
        };
        let mut pressed = None;
        ui.input_mut(|input| {
            input.events.retain(|event| {
                if let Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } = event
                {
                    pressed = Some((*key, *modifiers));
                    return false;
                }
                true
            });
        });
        let Some((key, modifiers)) = pressed else {
            return;
        };
        if key == Key::Escape {
            self.recording = None;
        } else if let Some(chord) = Chord::new(modifiers, key) {
            if Keymap::new(overrides).conflicts(action, chord).is_empty() {
                bind(overrides, action, Some(chord));
                self.recording = None;
            } else {
                self.recording = Some((action, Some(chord)));
            }
        }
    }
}

type Overrides = std::collections::BTreeMap<String, Option<String>>;

/// Asks whether to take a key from other actions.
fn conflict(ui: &mut Ui, look: &Look, chord: Chord, others: &[Action]) -> Option<bool> {
    let names: Vec<_> = others.iter().map(|other| other.entry().title).collect();
    ui.horizontal_wrapped(|ui| {
        keycap(ui, look, &chord.label());
        let text = format!("is already used for: {}", names.join(", "));
        ui.label(RichText::new(text).color(look.tokens.warning));
    });
    let mut answer = None;
    ui.horizontal_wrapped(|ui| {
        if text_button(ui, look, "Use it here instead", true).clicked() {
            answer = Some(true);
        }
        if text_button(ui, look, "Cancel", false).clicked() {
            answer = Some(false);
        }
    });
    ui.add_space(8.0);
    answer
}

/// Quiet until the pointer or the keyboard focus is near, but always there.
fn clear_button(ui: &mut Ui, look: &Look, key: &egui::Response, title: &str) -> bool {
    let id = ui.scope_id().with("clear");
    let focused = ui.data(|data| data.get_temp(id).unwrap_or(false));
    let near = focused || key.has_focus() || ui.rect_contains_pointer(ui.max_rect());
    let name = format!("Remove the shortcut for: {title}");
    let button = ui.scope(|ui| {
        ui.multiply_opacity(if near { 1.0 } else { 0.35 });
        icon_button(ui, look, Icon::Close, &name, false)
    });
    let button = button.inner;
    // Asked first, because the closure holds the lock of the context.
    let focused = button.has_focus();
    ui.data_mut(|data| data.insert_temp(id, focused));
    button.clicked()
}

fn key_button(ui: &mut Ui, look: &Look, text: &str, set: bool, name: &str) -> egui::Response {
    let tokens = look.tokens;
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font::label(), Color32::PLACEHOLDER);
    let size = vec2(galley.size().x + 14.0, 20.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, name));
    let fill = if response.hovered() || response.has_focus() {
        tokens.control_hover
    } else if set {
        tokens.control
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, 4.0, fill);
    let color = if set { tokens.text } else { tokens.text_faint };
    let at = rect.center() - galley.size() / 2.0;
    ui.painter().galley(at, galley, color);
    response
}

fn note(ui: &mut Ui, look: &Look, text: &str) {
    let text = RichText::new(text).font(font::label());
    ui.add(Label::new(text.color(look.tokens.text_faint)).wrap());
}

fn reset_all(ui: &mut Ui, look: &Look, app: &mut App) {
    let changed = app.document.settings != Settings::default();
    ui.add_enabled_ui(changed, |ui| {
        if text_button(ui, look, "Reset all", false).clicked() {
            app.commands.push(Command::Action(Action::ResetSettings));
        }
    });
}

fn appearance(ui: &mut Ui, look: &Look, theme: egui::Theme, settings: &mut Appearance, keys: &str) {
    let default = Appearance::default();
    ui.add_space(6.0);

    let value = &mut settings.theme;
    setting(ui, look, "Theme", value, &default.theme, |ui, value| {
        choose(ui, look, value);
    });
    let value = &mut settings.accent;
    setting(ui, look, "Accent", value, &default.accent, |ui, value| {
        ui.spacing_mut().item_spacing.x = 4.0;
        for accent in Accent::ALL.iter().rev() {
            if accent_dot(ui, look, theme, *accent, value == accent) {
                *value = *accent;
            }
        }
    });
    let value = &mut settings.palette;
    setting(
        ui,
        look,
        "Signal palette",
        value,
        &default.palette,
        |ui, value| {
            ui.spacing_mut().item_spacing.x = 5.0;
            for palette in Palette::ALL.iter().rev() {
                if swatch(ui, look, *palette, theme, value == palette, 42.0) {
                    *value = *palette;
                }
            }
        },
    );
    let value = &mut settings.scale;
    setting(
        ui,
        look,
        "Interface size",
        value,
        &default.scale,
        |ui, value| {
            // Buttons, because a slider would move away from the pointer while it changes the size.
            ui.spacing_mut().item_spacing.x = 2.0;
            let larger = icon_button(ui, look, Icon::Plus, "Larger", false).clicked();
            let (rect, _) = ui.allocate_exact_size(vec2(48.0, 20.0), Sense::hover());
            ui.painter().text(
                rect.center(),
                Align2::CENTER_CENTER,
                format!("{} %", number(*value * 100.0, 0)),
                font::body(),
                look.tokens.text,
            );
            let smaller = icon_button(ui, look, Icon::Minus, "Smaller", false).clicked();
            if larger || smaller {
                let step = if larger { 0.1 } else { -0.1 };
                let rounded = ((*value + step) * 10.0).round() / 10.0;
                *value = rounded.clamp(*SCALE_RANGE.start(), *SCALE_RANGE.end());
            }
        },
    );
    let value = &mut settings.density;
    setting(ui, look, "Density", value, &default.density, |ui, value| {
        choose(ui, look, value);
    });
    let value = &mut settings.headers;
    setting(
        ui,
        look,
        "Panel headers",
        value,
        &default.headers,
        |ui, value| {
            choose(ui, look, value);
        },
    );
    ui.add_space(8.0);
    let keys = if keys.is_empty() {
        String::new()
    } else {
        format!(", or press {keys}")
    };
    let text = format!(
        "Ranges, grids, labels and line widths belong to each panel. Right-click a panel{keys}."
    );
    note(ui, look, &text);
}

fn accent_dot(ui: &mut Ui, look: &Look, theme: egui::Theme, accent: Accent, on: bool) -> bool {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::RadioButton, true, on, accent.label()));
    let color = Tokens::new(theme, accent).accent;
    ui.painter().circle_filled(rect.center(), 6.5, color);
    if on || response.hovered() || response.has_focus() {
        let ring = if on { color } else { look.tokens.text_faint };
        ui.painter()
            .circle_stroke(rect.center(), 9.5, Stroke::new(1.5, ring));
    }
    response.on_hover_text(accent.label()).clicked()
}

fn windows(ui: &mut Ui, look: &Look, app: &mut App) {
    let default = Windows::default();
    let value = &mut app.document.settings.windows.on_close;
    ui.add_space(6.0);
    setting(
        ui,
        look,
        "Closing a window",
        value,
        &default.on_close,
        |ui, value| {
            choose(ui, look, value);
        },
    );
    let mut locked = app.workspace.locked;
    setting(
        ui,
        look,
        "Lock this layout",
        &mut locked,
        &false,
        |ui, value| {
            toggle(ui, look, value, "Lock this layout");
        },
    );
    if locked != app.workspace.locked {
        app.commands.push(Command::Action(Action::LockLayout));
    }

    let text = "Hyprland rules can match these app IDs. A window keeps its number across restarts.";
    section(ui, look, "Open windows", text);
    for window in &app.workspace.windows {
        let id = app_id(window.number);
        let title = window_title(window.number);
        setting(ui, look, &title, &mut (), &(), |ui, _| {
            let copy = key_button(ui, look, &id, true, &format!("Copy {id}"));
            if copy.on_hover_text("Click to copy").clicked() {
                ui.ctx().copy_text(id.clone());
            }
        });
    }
}

fn analysis(ui: &mut Ui, look: &Look, theme: egui::Theme, app: &mut App, live: &mut Live) {
    let clock = live.clock(true);
    let mut cx = PanelCx {
        live,
        settings: &mut app.document.settings,
        look: *look,
        theme,
        commands: &mut app.commands,
        demo: app.demo,
        in_use: false,
        titled: true,
        target: "",
        clock,
        audit_path: &mut String::new(),
        takes_files: None,
        layout: Default::default(),
        job_for: None,
        link: Default::default(),
    };
    ui.add_space(8.0);
    let text = "One analysis feeds every panel in every window, so these apply everywhere.";
    note(ui, look, text);
    let text = "Larger sizes separate close tones better, but blur time.";
    section(ui, look, "Spectrograms", text);
    fft_setting(ui, &mut cx);
    section(ui, look, "Oscilloscope", "");
    trigger_settings(ui, &mut cx);
}

fn local_time(ui: &mut Ui, look: &Look, app: &mut App, live: &Live) {
    use crate::local_time::{BPM, Mode, Preferences as Defaults};
    let frozen = live.is_frozen();
    let defaults = Defaults::default();
    let analysis = &mut app.document.settings.analysis;
    section(
        ui,
        look,
        "Local beats",
        "Quarter-note grid for linked panels. Seconds stay visible; audio and meters do not change.",
    );
    ui.add_enabled_ui(!frozen, |ui| {
        setting(
            ui,
            look,
            "Use local beats",
            &mut analysis.local_grid,
            &defaults.enabled,
            |ui, value| {
                toggle(ui, look, value, "Use local beats");
            },
        );
        setting(
            ui,
            look,
            "Tempo (BPM)",
            &mut analysis.local_bpm,
            &defaults.bpm,
            |ui, value| {
                ui.add(
                    egui::DragValue::new(value)
                        .range(BPM)
                        .speed(0.25)
                        .max_decimals(3)
                        .suffix(" BPM"),
                )
                .widget_info(|| egui::WidgetInfo::slider(true, *value, "Local tempo in BPM"));
            },
        );
        setting(
            ui,
            look,
            "Span (beats)",
            &mut analysis.local_beats,
            &defaults.beats,
            |ui, value| {
                ui.add(
                    egui::DragValue::new(value)
                        .range(Defaults::SPANS)
                        .speed(0.25)
                        .max_decimals(3)
                        .suffix(" beats"),
                )
                .widget_info(|| egui::WidgetInfo::slider(true, *value, "Local span in beats"));
            },
        );
        ui.horizontal_wrapped(|ui| {
            for beats in [1.0, 2.0, 4.0, 8.0] {
                if ui
                    .selectable_label(analysis.local_beats == beats, format!("{beats} beats"))
                    .clicked()
                {
                    analysis.local_beats = beats;
                }
            }
        });
        setting(
            ui,
            look,
            "Accent every four",
            &mut analysis.local_accent,
            &defaults.accent,
            |ui, value| {
                toggle(ui, look, value, "Accent every four");
            },
        );
    });
    let local = &live.view().local;
    let status = if frozen {
        "Held · resume to change phase or arm"
    } else if local.awaiting_anchor() {
        "Waiting for the next estimated attack"
    } else if local.grid(live.now().timeline.era()).is_some() {
        "Beat one is set"
    } else if analysis.local_grid {
        "Waiting for beat one"
    } else {
        "Seconds"
    };
    note(ui, look, status);
    let grid = analysis.local_grid;
    let mut button = |ui: &mut Ui, action: Action, enabled| {
        ui.add_enabled_ui(enabled, |ui| {
            if text_button(ui, look, action.entry().title, false).clicked() {
                app.commands.push(Command::Action(action));
            }
        });
    };
    ui.horizontal_wrapped(|ui| {
        for action in [Action::TapTempo, Action::BeatAtCursor, Action::BeatAtAttack] {
            button(ui, action, grid && !frozen);
        }
        button(ui, Action::LocalBeats(false), true);
    });
    section(
        ui,
        look,
        "Compare in linked Waveform",
        "Hits: estimated attack, 30 ms before it in a 250 ms view. Beat spans: no pre-roll.",
    );
    note(ui, look, local.status());
    ui.horizontal_wrapped(|ui| {
        for mode in [Mode::HitOnce, Mode::HitRepeat, Mode::Beats, Mode::Off] {
            button(
                ui,
                Action::CompareTime(mode),
                mode == Mode::Off || (!frozen && (mode != Mode::Beats || grid)),
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::widgets::tests::{assert_reachable, look};

    #[test]
    fn every_appearance_setting_is_reachable_in_a_narrow_window() {
        for width in [130.0, 212.0, 230.0, 384.0] {
            assert_reachable("appearance", width, |ui| {
                let mut settings = Appearance {
                    scale: 1.2,
                    ..Appearance::default()
                };
                appearance(ui, &look(), egui::Theme::Dark, &mut settings, "O");
                let tabs = [
                    "Appearance",
                    "Windows",
                    "Analysis",
                    "Local time",
                    "Shortcuts",
                ];
                let tabs: Vec<_> = tabs.iter().map(|tab| (*tab, *tab)).collect();
                segmented(ui, &look(), &mut "Windows", &tabs);
            });
        }
    }

    #[test]
    fn a_shortcut_can_be_removed_without_a_pointer() {
        assert_reachable("shortcut", 230.0, |ui| {
            let title = Action::ReturnWindow.entry().title;
            setting(ui, &look(), title, &mut (), &(), |ui, _| {
                let before = ui.min_rect().width();
                let key = key_button(ui, &look(), "Ctrl+Shift+M", true, "key");
                clear_button(ui, &look(), &key, title);
                assert!(ui.min_rect().width() - before >= key.rect.width() + 20.0);
            });
        });
    }
}
