//! Small building blocks shared by panels, menus and settings.

use eframe::egui::{
    self, Align2, Color32, CornerRadius, FontId, Margin, Painter, Pos2, Rect, Response, Role,
    Sense, Shape, Stroke, StrokeKind, Ui, Vec2, WidgetInfo, pos2, vec2,
};

use crate::{
    settings::Choice,
    theme::{Metrics, Tokens, font},
};

/// Colours and sizes, passed to everything that draws.
#[derive(Clone, Copy, PartialEq)]
pub struct Look {
    pub tokens: Tokens,
    pub metrics: Metrics,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Icon {
    Pause,
    Play,
    Search,
    Sliders,
    Gear,
    Layout,
    Plus,
    Minus,
    More,
    Expand,
    Restore,
    Window,
    Return,
    Close,
    Chevron,
    Check,
    Reset,
    Lock,
    Up,
    Down,
    File,
    Link,
    Unlink,
    Help,
}

impl Icon {
    pub fn paint(self, painter: &Painter, rect: Rect, color: Color32) {
        let c = rect.center();
        let s = 7.0;
        let at = |x: f32, y: f32| c + vec2(x, y) * s;
        let stroke = Stroke::new(1.3, color);
        let line = |points: &[(f32, f32)]| {
            let points = points.iter().map(|(x, y)| at(*x, *y)).collect();
            painter.add(Shape::line(points, stroke));
        };
        let frame = |min: (f32, f32), max: (f32, f32)| {
            let rect = Rect::from_min_max(at(min.0, min.1), at(max.0, max.1));
            painter.rect_stroke(rect, 1.5, stroke, StrokeKind::Middle);
        };
        match self {
            Self::Link | Self::Unlink => {
                // Two links of a chain, together or apart.
                let apart = if self == Self::Link { 0.0 } else { 0.2 };
                for side in [-1.0, 1.0] {
                    let inner = side * (apart - 0.1);
                    let outer = side * (0.8 + apart / 2.0);
                    let min = (f32::min(inner, outer), -0.32);
                    let link = Rect::from_min_max(at(min.0, min.1), at(inner.max(outer), 0.32));
                    painter.rect_stroke(link, 0.32 * s, stroke, StrokeKind::Middle);
                }
                if self == Self::Unlink {
                    line(&[(0.25, -0.85), (-0.25, 0.85)]);
                }
            }
            Self::Help => {
                painter.circle_stroke(c, 0.85 * s, stroke);
                line(&[
                    (-0.28, -0.25),
                    (-0.15, -0.45),
                    (0.15, -0.45),
                    (0.28, -0.22),
                    (0.0, 0.05),
                    (0.0, 0.18),
                ]);
                painter.circle_filled(at(0.0, 0.45), 1.0, color);
            }
            Self::Pause => {
                for x in [-0.4, 0.4] {
                    let bar = Rect::from_center_size(at(x, 0.0), vec2(2.4, 1.5 * s));
                    painter.rect_filled(bar, 1.0, color);
                }
            }
            Self::Play => {
                let points = vec![at(-0.5, -0.75), at(0.75, 0.0), at(-0.5, 0.75)];
                painter.add(Shape::convex_polygon(points, color, Stroke::NONE));
            }
            Self::Search => {
                painter.circle_stroke(at(-0.15, -0.15), 0.6 * s, stroke);
                line(&[(0.3, 0.3), (0.8, 0.8)]);
            }
            Self::Sliders => {
                for (y, knob) in [(-0.55, 0.3), (0.0, -0.35), (0.55, 0.15)] {
                    line(&[(-0.85, y), (knob - 0.24, y)]);
                    line(&[(knob + 0.24, y), (0.85, y)]);
                    painter.circle_stroke(at(knob, y), 0.24 * s, stroke);
                }
            }
            Self::Gear => {
                painter.circle_stroke(c, 0.3 * s, stroke);
                painter.circle_stroke(c, 0.66 * s, stroke);
                for tooth in 0..8 {
                    let angle = tooth as f32 * std::f32::consts::FRAC_PI_4;
                    let (x, y) = (angle.cos(), angle.sin());
                    painter.line_segment([at(0.7 * x, 0.7 * y), at(x, y)], Stroke::new(2.2, color));
                }
            }
            Self::Layout => {
                frame((-0.85, -0.7), (0.85, 0.7));
                line(&[(0.15, -0.7), (0.15, 0.7)]);
                line(&[(0.15, 0.0), (0.85, 0.0)]);
            }
            Self::Plus => {
                line(&[(-0.7, 0.0), (0.7, 0.0)]);
                line(&[(0.0, -0.7), (0.0, 0.7)]);
            }
            Self::Minus => line(&[(-0.7, 0.0), (0.7, 0.0)]),
            Self::More => {
                for x in [-0.65, 0.0, 0.65] {
                    painter.circle_filled(at(x, 0.0), 1.3, color);
                }
            }
            Self::Expand => {
                line(&[(0.1, -0.7), (0.7, -0.7), (0.7, -0.1)]);
                line(&[(-0.1, 0.7), (-0.7, 0.7), (-0.7, 0.1)]);
                line(&[(0.7, -0.7), (0.15, -0.15)]);
                line(&[(-0.7, 0.7), (-0.15, 0.15)]);
            }
            Self::Restore => {
                line(&[(0.15, -0.7), (0.15, -0.15), (0.7, -0.15)]);
                line(&[(-0.15, 0.7), (-0.15, 0.15), (-0.7, 0.15)]);
                line(&[(0.15, -0.15), (0.75, -0.75)]);
                line(&[(-0.15, 0.15), (-0.75, 0.75)]);
            }
            Self::Window => {
                line(&[
                    (-0.1, -0.7),
                    (-0.7, -0.7),
                    (-0.7, 0.7),
                    (0.7, 0.7),
                    (0.7, 0.1),
                ]);
                line(&[(0.25, -0.75), (0.75, -0.75), (0.75, -0.25)]);
                line(&[(0.75, -0.75), (0.05, -0.05)]);
            }
            Self::Return => {
                line(&[
                    (-0.1, -0.7),
                    (-0.7, -0.7),
                    (-0.7, 0.7),
                    (0.7, 0.7),
                    (0.7, 0.1),
                ]);
                line(&[(0.05, -0.55), (0.05, -0.05), (0.55, -0.05)]);
                line(&[(0.05, -0.05), (0.75, -0.75)]);
            }
            Self::Close => {
                line(&[(-0.55, -0.55), (0.55, 0.55)]);
                line(&[(0.55, -0.55), (-0.55, 0.55)]);
            }
            Self::Chevron => line(&[(-0.42, -0.2), (0.0, 0.24), (0.42, -0.2)]),
            Self::Check => line(&[(-0.6, 0.02), (-0.18, 0.45), (0.62, -0.42)]),
            Self::Reset => {
                let arc = (0..=14).map(|step| {
                    let angle = -2.2 + step as f32 / 14.0 * 4.9;
                    at(0.6 * angle.cos(), 0.6 * angle.sin())
                });
                painter.add(Shape::line(arc.collect(), stroke));
                line(&[(-0.4, -0.95), (-0.36, -0.46), (0.1, -0.56)]);
            }
            Self::Lock => {
                frame((-0.55, -0.05), (0.55, 0.75));
                line(&[
                    (-0.33, -0.05),
                    (-0.33, -0.45),
                    (-0.15, -0.72),
                    (0.15, -0.72),
                    (0.33, -0.45),
                    (0.33, -0.05),
                ]);
            }
            Self::Up => line(&[(-0.42, 0.2), (0.0, -0.24), (0.42, 0.2)]),
            Self::Down => line(&[(-0.42, -0.2), (0.0, 0.24), (0.42, -0.2)]),
            Self::File => {
                line(&[
                    (0.1, -0.85),
                    (-0.6, -0.85),
                    (-0.6, 0.85),
                    (0.6, 0.85),
                    (0.6, -0.35),
                    (0.1, -0.85),
                ]);
                line(&[(0.1, -0.85), (0.1, -0.35), (0.6, -0.35)]);
            }
        }
    }
}

fn focus_ring(ui: &Ui, response: &Response, rect: Rect, radius: u8, tokens: &Tokens) {
    if response.has_focus() {
        let stroke = Stroke::new(1.5, tokens.accent);
        ui.painter()
            .rect_stroke(rect, CornerRadius::same(radius), stroke, StrokeKind::Inside);
    }
}

pub fn icon_button(ui: &mut Ui, look: &Look, icon: Icon, name: &str, on: bool) -> Response {
    let size = Vec2::splat(look.metrics.control);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let enabled = ui.is_enabled();
    response.widget_info(|| WidgetInfo::selected(Role::Button, enabled, on, name));
    let tokens = &look.tokens;
    let (fill, color) = if on {
        (tokens.accent_soft, tokens.accent)
    } else if response.hovered() || response.has_focus() {
        (tokens.control_hover, tokens.text)
    } else {
        (Color32::TRANSPARENT, tokens.text_muted)
    };
    ui.painter().rect_filled(rect, 6.0, fill);
    icon.paint(ui.painter(), rect, color);
    focus_ring(ui, &response, rect, 6, tokens);
    response.on_hover_text(name)
}

/// The state that [`link_button`] can say next to its icon. The usual one needs no word.
pub fn link_word(linked: bool, frozen: bool) -> &'static str {
    match (linked, frozen) {
        (true, false) => "",
        (true, true) => "held",
        (false, false) => "own time",
        (false, true) => "live",
    }
}

/// Whether a panel shares its time and stands still, which a click on it changes. `text` leaves
/// room for a word. Quiet unless there is something to tell.
pub fn link_button(
    ui: &mut Ui,
    look: &Look,
    linked: bool,
    frozen: bool,
    text: bool,
    keys: &str,
) -> Response {
    let tokens = &look.tokens;
    let (icon, name) = match (linked, frozen) {
        (true, false) => (Icon::Link, "Linked: it shares cursor, freeze and time span"),
        (true, true) => (Icon::Link, "Linked, and held with the other linked panels"),
        (false, false) => (Icon::Unlink, "Own time: it is not linked"),
        (false, true) => (Icon::Unlink, "Own time: it goes on while others are held"),
    };
    let verb = if linked {
        "Click to unlink"
    } else {
        "Click to link"
    };
    let keys = if keys.is_empty() {
        String::new()
    } else {
        format!(" ({keys})")
    };
    let word = if text { link_word(linked, frozen) } else { "" };
    let galley = ui
        .painter()
        .layout_no_wrap(word.to_owned(), font::small(), Color32::PLACEHOLDER);
    let side = 20.0f32.min(look.metrics.control);
    let gap = if word.is_empty() { 0.0 } else { 5.0 };
    let size = vec2(side + galley.size().x + gap, side);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::Button, true, linked, name));
    let color = if response.hovered() || response.has_focus() {
        tokens.text
    } else if linked && frozen {
        tokens.accent
    } else if linked {
        tokens.text_faint
    } else {
        tokens.text_muted
    };
    let icon_at = Rect::from_min_size(rect.min, Vec2::splat(side));
    icon.paint(ui.painter(), icon_at, color);
    let at = pos2(icon_at.right(), rect.center().y - galley.size().y / 2.0);
    ui.painter().galley(at, galley, color);
    focus_ring(ui, &response, rect, 5, tokens);
    response.on_hover_text(format!("{name}.\n{verb}{keys}."))
}

/// A button with text; `primary` marks the one suggested action.
pub fn text_button(ui: &mut Ui, look: &Look, text: &str, primary: bool) -> Response {
    let tokens = &look.tokens;
    let mut job = egui::text::LayoutJob::simple_singleline(
        text.to_owned(),
        font::strong(),
        Color32::PLACEHOLDER,
    );
    job.wrap = egui::text::TextWrapping::truncate_at_width((ui.max_rect().width() - 24.0).max(1.0));
    let galley = ui.painter().layout_job(job);
    let size = vec2(galley.size().x + 24.0, look.metrics.control + 2.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    let enabled = ui.is_enabled();
    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, text));
    let hovered = response.hovered();
    let (fill, color) = match (primary, hovered) {
        (true, false) => (tokens.accent, tokens.on_accent),
        (true, true) => (tokens.accent.gamma_multiply(0.88), tokens.on_accent),
        (false, false) => (tokens.control, tokens.text),
        (false, true) => (tokens.control_hover, tokens.text),
    };
    ui.painter().rect_filled(rect, 6.0, fill);
    let at = rect.center() - galley.size() / 2.0;
    ui.painter().galley(at, galley, color);
    focus_ring(ui, &response, rect.expand(2.0), 8, tokens);
    response
}

/// All options of a setting side by side.
pub fn choose<T: Choice>(ui: &mut Ui, look: &Look, value: &mut T) {
    let options: Vec<_> = T::ALL.iter().map(|it| (*it, it.label())).collect();
    segmented(ui, look, value, &options);
}

/// Mutually exclusive options side by side.
pub fn segmented<T: PartialEq + Copy>(
    ui: &mut Ui,
    look: &Look,
    value: &mut T,
    options: &[(T, &str)],
) {
    let tokens = &look.tokens;
    ui.spacing_mut().item_spacing.x = 0.0;
    let height = look.metrics.control;
    let galleys: Vec<_> = options
        .iter()
        .map(|(_, label)| {
            ui.painter()
                .layout_no_wrap((*label).to_owned(), font::label(), Color32::PLACEHOLDER)
        })
        .collect();
    let widths: Vec<f32> = galleys
        .iter()
        .map(|galley| galley.size().x + 18.0)
        .collect();
    // Several rows if one would run out of the window.
    let room = (ui.available_width() - 4.0).max(0.0);
    let mut places = Vec::new();
    let (mut at, mut widest) = (vec2(0.0, 0.0), 0.0f32);
    for width in widths {
        if at.x > 0.0 && at.x + width > room {
            at = vec2(0.0, at.y + height - 4.0);
        }
        places.push((at, width));
        at.x += width;
        widest = widest.max(at.x);
    }
    let size = vec2(widest + 4.0, at.y + height);
    let (outer, _) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().rect_filled(outer, 6.0, tokens.control);
    for (((option, label), galley), (at, width)) in options.iter().zip(galleys).zip(places) {
        let rect = Rect::from_min_size(outer.min + vec2(2.0, 2.0) + at, vec2(width, height - 4.0));
        let id = ui.scope_id().with(("segment", *label, outer.left() as i32));
        let response = ui.interact(rect, id, Sense::click());
        let on = value == option;
        let enabled = ui.is_enabled();
        response.widget_info(|| WidgetInfo::selected(Role::RadioButton, enabled, on, *label));
        if on {
            let fill = if tokens.dark {
                tokens.control_hover
            } else {
                tokens.raised
            };
            ui.painter().rect_filled(rect, 4.5, fill);
        }
        let color = if on || response.hovered() {
            tokens.text
        } else {
            tokens.text_muted
        };
        let at = rect.center() - galley.size() / 2.0;
        ui.painter().galley(at, galley, color);
        focus_ring(ui, &response, rect, 5, tokens);
        if response.clicked() {
            *value = *option;
        }
    }
}

pub fn toggle(ui: &mut Ui, look: &Look, on: &mut bool, name: &str) -> Response {
    let tokens = &look.tokens;
    let (rect, response) = ui.allocate_exact_size(vec2(30.0, 18.0), Sense::click());
    if response.clicked() {
        *on = !*on;
    }
    let (enabled, state) = (ui.is_enabled(), *on);
    response.widget_info(|| WidgetInfo::selected(Role::CheckBox, enabled, state, name));
    let amount = ui.ctx().animate_bool(response.id, *on);
    let off = if response.hovered() {
        tokens.control_hover
    } else {
        tokens.control
    };
    let fill = if *on { tokens.accent } else { off };
    ui.painter().rect_filled(rect, 9.0, fill);
    let x = egui::lerp(rect.left() + 9.0..=rect.right() - 9.0, amount);
    let knob = if *on {
        tokens.on_accent
    } else {
        tokens.text_muted
    };
    ui.painter()
        .circle_filled(pos2(x, rect.center().y), 5.5, knob);
    focus_ring(ui, &response, rect.expand(2.0), 11, tokens);
    response
}

/// A labelled setting. An arrow to restore the default appears once it differs. The control moves
/// below the label if there is no room beside it.
pub fn setting<T: PartialEq + Clone>(
    ui: &mut Ui,
    look: &Look,
    label: &str,
    value: &mut T,
    default: &T,
    control: impl FnOnce(&mut Ui, &mut T),
) {
    ui.push_id(label, |ui| {
        let tokens = &look.tokens;
        let width = ui.available_width();
        let reset = 24.0;
        let text = ui.painter().layout(
            label.to_owned(),
            font::body(),
            tokens.text_muted,
            (width - reset).max(1.0),
        );
        let height = look.metrics.row.max(text.size().y + 8.0);
        let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
        let text_at = pos2(rect.left(), rect.center().y - text.size().y / 2.0);
        let (text, beside) = (text.rect.translate(text_at.to_vec2()), {
            let needed = text.size().x + reset;
            ui.painter().galley(text_at, text, tokens.text_muted);
            needed
        });
        // The width of the control is known once it was drawn beside its label.
        let id = ui.scope_id().with("room");
        let known: Option<(f32, f32)> = ui.data(|data| data.get_temp(id));
        let layout = egui::Layout::right_to_left(egui::Align::Center);
        if known.is_some_and(|(at, needed)| at == width && needed > width) {
            let size = vec2(width, look.metrics.control);
            ui.allocate_ui_with_layout(size, layout.with_main_wrap(true), |ui| {
                ui.spacing_mut().item_spacing.y = 4.0;
                control(ui, value);
            });
            ui.add_space(6.0);
        } else {
            let mut row = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(layout));
            control(&mut row, value);
            let needed = beside + row.min_rect().width();
            ui.data_mut(|data| data.insert_temp(id, (width, needed)));
            if needed > width {
                ui.ctx().request_discard("a control moves below its label");
            }
        }
        if value != default {
            let at = Rect::from_center_size(
                pos2(text.right() + 12.0, rect.center().y),
                Vec2::splat(18.0),
            );
            let response = ui.interact(at, ui.scope_id().with("reset"), Sense::click());
            let name = format!("Reset {label}");
            response.widget_info(|| WidgetInfo::labeled(Role::Button, true, &name));
            let color = if response.hovered() || response.has_focus() {
                tokens.accent
            } else {
                tokens.text_faint
            };
            Icon::Reset.paint(ui.painter(), at, color);
            if response.on_hover_text("Restore default").clicked() {
                *value = default.clone();
            }
        }
    });
}

pub fn slider(
    ui: &mut Ui,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    logarithmic: bool,
    format: impl Fn(f32) -> String + 'static,
) {
    // Typed numbers may lie between the steps of the rail.
    let speed = (range.end() - range.start()) / 300.0;
    let entry = range.clone();
    let rail = ui.available_width() - 66.0 - 2.0 * ui.spacing().item_spacing.x;
    ui.scope(|ui| {
        ui.spacing_mut().slider_width = rail.clamp(16.0, 118.0);
        ui.spacing_mut().interact_size.y = 14.0;
        let accent = ui.visuals().selection.stroke.color;
        let visuals = ui.visuals_mut();
        visuals.selection.bg_fill = accent.gamma_multiply(0.55);
        let widgets = &mut visuals.widgets;
        widgets.inactive.bg_fill = accent;
        for state in [&mut widgets.hovered, &mut widgets.active] {
            state.bg_fill = accent;
            state.expansion = 1.0;
        }
        for state in [
            &mut widgets.inactive,
            &mut widgets.hovered,
            &mut widgets.active,
        ] {
            state.fg_stroke = Stroke::NONE;
        }
        let rail = egui::Slider::new(value, range)
            .logarithmic(logarithmic)
            .smart_aim(true)
            .show_value(false);
        ui.add(rail);
    });
    ui.spacing_mut().interact_size.x = 66.0;
    ui.add(
        egui::DragValue::new(value)
            .range(entry)
            .speed(speed)
            .custom_formatter(move |value, _| format(value as f32))
            .custom_parser(parse_number),
    );
}

/// Reads "1.5k", "-12 dB" or "80 %".
pub fn parse_number(text: &str) -> Option<f64> {
    let text = text.trim().replace('\u{2212}', "-").replace(',', ".");
    let end = text
        .find(|c: char| !(c.is_ascii_digit() || ".-+".contains(c)))
        .unwrap_or(text.len());
    let number: f64 = text[..end].parse().ok()?;
    let kilo = text[end..].trim_start().starts_with(['k', 'K']);
    Some(if kilo { number * 1000.0 } else { number })
}

/// One line of a legend: a mark and what it means, which wraps beside it.
pub fn explained(ui: &mut Ui, look: &Look, width: f32, text: &str, mark: impl FnOnce(&Ui, Rect)) {
    const GAP: f32 = 8.0;
    let room = (ui.available_width() - width - GAP).max(1.0);
    let color = look.tokens.text_muted;
    let text = ui
        .painter()
        .layout(text.to_owned(), font::label(), color, room);
    let size = vec2(width + GAP + text.size().x, text.size().y.max(12.0));
    let (rect, response) = ui.allocate_exact_size(size, Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(Role::Label, true, text.text()));
    // The mark belongs to the first line.
    let line = text.rows.first().map_or(12.0, |row| row.height());
    let place = Rect::from_center_size(
        pos2(rect.left() + width / 2.0, rect.top() + line / 2.0),
        vec2(width, 12.0),
    );
    mark(ui, place);
    let at = pos2(rect.left() + width + GAP, rect.top());
    ui.painter().galley(at, text, color);
}

/// Heading of a group of settings.
pub fn section(ui: &mut Ui, look: &Look, title: &str, note: &str) {
    ui.add_space(10.0);
    ui.label(
        egui::RichText::new(title)
            .font(font::strong())
            .color(look.tokens.text),
    );
    if !note.is_empty() {
        ui.add(
            egui::Label::new(
                egui::RichText::new(note)
                    .font(font::label())
                    .color(look.tokens.text_faint),
            )
            .wrap(),
        );
    }
    ui.add_space(2.0);
}

/// The width of a scroll bar, which floats over the content. A control below it would scroll away
/// when it is pressed there.
pub const BAR: f32 = 10.0;

/// The inside of a popup with settings. All of it scrolls, because in a small window nothing beside
/// the scrolled part would leave room for it.
pub fn popup_body(ui: &mut Ui, width: f32, content: impl FnOnce(&mut Ui)) {
    // What the frame of a popup takes, with its line.
    const FRAME: f32 = 16.0;
    let room = ui.ctx().content_rect().size() - vec2(FRAME, FRAME);
    let width = width.min(room.x);
    ui.set_width(width);
    egui::ScrollArea::vertical()
        .max_height(room.y)
        .min_scrolled_height(0.0)
        .show(ui, |ui| {
            let margin = if width < 280.0 { 2.0 } else { 8.0 };
            let place = Margin {
                left: margin as i8,
                right: BAR as i8,
                top: margin as i8,
                bottom: margin as i8,
            };
            egui::Frame::new().inner_margin(place).show(ui, |ui| {
                ui.set_width(width - margin - BAR);
                content(ui);
            });
        });
}

/// Scrolls what is higher than this, and only then keeps it clear of the bar. egui would move the
/// content bit by bit when the bar appears, away from a pointer that is about to press.
pub fn scrolled(ui: &mut Ui, id: &str, height: f32, content: impl FnOnce(&mut Ui)) {
    let known = ui.scope_id().with((id, "overflows"));
    let overflows: bool = ui.data(|data| data.get_temp(known).unwrap_or_default());
    let shown = egui::ScrollArea::vertical()
        .id_salt(id)
        .max_height(height)
        // Inside of something that scrolls, or in an area, there seems to be less room.
        .min_scrolled_height(height)
        .show(ui, |ui| {
            if overflows {
                ui.set_max_width(ui.available_width() - BAR);
            }
            content(ui);
        });
    let now = shown.content_size.y > height + 0.5;
    if now != overflows {
        ui.data_mut(|data| data.insert_temp(known, now));
        ui.ctx().request_discard("a scroll bar needs room");
    }
}

/// Shows something as it is, or scrolled in a window that is too small for it.
pub fn scrolled_if(ui: &mut Ui, is_small: bool, height: f32, content: impl FnOnce(&mut Ui)) {
    if !is_small {
        content(ui);
        return;
    }
    scrolled(ui, "small", height, content);
}

/// The inside of a menu: never wider or taller than the window, scrolling if necessary.
pub fn menu_body(ui: &mut Ui, width: f32, content: impl FnOnce(&mut Ui)) {
    let screen = ui.ctx().content_rect().size();
    ui.set_width(width.min(screen.x - 24.0));
    ui.spacing_mut().item_spacing.y = 0.0;
    scrolled(ui, "menu", screen.y - 24.0, content);
}

/// One line of a menu, with an optional check mark and shortcut.
pub fn menu_item(
    ui: &mut Ui,
    look: &Look,
    icon: Option<Icon>,
    label: &str,
    shortcut: &str,
) -> Response {
    menu_item_about(ui, look, icon, label, "", shortcut)
}

/// The same with a few words beside the label, as far as there is room.
pub fn menu_item_about(
    ui: &mut Ui,
    look: &Look,
    icon: Option<Icon>,
    label: &str,
    about: &str,
    shortcut: &str,
) -> Response {
    // Where they begin, so that they are below each other.
    const COLUMN: f32 = 96.0;
    let tokens = &look.tokens;
    let enabled = ui.is_enabled();
    let layout = |text: &str, font: FontId, width: f32| {
        let color = Color32::PLACEHOLDER;
        let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color);
        job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(0.0));
        ui.painter().layout_job(job)
    };
    let width = ui.available_width();
    let room = width - 40.0;
    let mut keys = layout(shortcut, font::label(), f32::INFINITY);
    let gap = if shortcut.is_empty() { 0.0 } else { 28.0 };
    let whole = layout(label, font::body(), f32::INFINITY);
    let text = if whole.size().x + gap + keys.size().x > room {
        // The label matters more than its shortcut.
        keys = layout("", font::label(), 0.0);
        layout(label, font::body(), room)
    } else {
        whole
    };
    let size = vec2(width, look.metrics.control + 1.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| {
        let name = match about {
            "" => label.to_owned(),
            about => format!("{label}: {about}"),
        };
        WidgetInfo::labeled(Role::Button, enabled, name)
    });
    if enabled && (response.hovered() || response.has_focus()) {
        ui.painter().rect_filled(rect, 5.0, tokens.control_hover);
    }
    let color = if enabled {
        tokens.text
    } else {
        tokens.text_faint
    };
    if let Some(icon) = icon {
        let at = Rect::from_center_size(rect.left_center() + vec2(15.0, 0.0), Vec2::splat(16.0));
        let color = if icon == Icon::Check {
            tokens.accent
        } else {
            tokens.text_muted
        };
        icon.paint(ui.painter(), at, color);
    }
    let y = |height: f32| rect.center().y - height / 2.0;
    let text_at = pos2(rect.left() + 30.0, y(text.size().y));
    let keys_at = pos2(rect.right() - 9.0 - keys.size().x, y(keys.size().y));
    let about_at = pos2(
        text_at.x + COLUMN.max(text.size().x + 12.0),
        rect.center().y,
    );
    let left = keys_at.x - gap.min(12.0) - about_at.x;
    if !about.is_empty() && left > 40.0 {
        let color = tokens.text_faint;
        elided(
            ui.painter(),
            about_at,
            Align2::LEFT_CENTER,
            left,
            about,
            font::label(),
            color,
        );
    }
    ui.painter().galley(text_at, text, color);
    ui.painter().galley(keys_at, keys, tokens.text_faint);
    focus_ring(ui, &response, rect, 5, tokens);
    response
}

pub fn hairline(ui: &mut Ui, look: &Look) {
    let width = ui.available_width().max(10.0);
    let (rect, _) = ui.allocate_exact_size(vec2(width, 9.0), Sense::hover());
    ui.painter().hline(
        rect.x_range(),
        rect.center().y,
        Stroke::new(1.0, look.tokens.hairline),
    );
}

/// A key combination in its own small box.
pub fn keycap(ui: &mut Ui, look: &Look, text: &str) {
    let galley =
        ui.painter()
            .layout_no_wrap(text.to_owned(), font::label(), look.tokens.text_muted);
    let (rect, _) = ui.allocate_exact_size(galley.size() + vec2(12.0, 5.0), Sense::hover());
    ui.painter().rect_filled(rect, 4.0, look.tokens.control);
    let at = rect.center() - galley.size() / 2.0;
    ui.painter().galley(at, galley, look.tokens.text_muted);
}

/// Text that is cut off with an ellipsis instead of overflowing. Returns the used width.
pub fn elided(
    painter: &Painter,
    at: Pos2,
    anchor: Align2,
    width: f32,
    text: &str,
    font: FontId,
    color: Color32,
) -> f32 {
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width.max(0.0));
    let galley = painter.layout_job(job);
    let rect = anchor.anchor_size(at, galley.size());
    let used = galley.size().x;
    painter.galley(rect.min, galley, color);
    used
}

/// Number with a real minus sign.
pub fn number(value: f32, decimals: usize) -> String {
    if value == f32::NEG_INFINITY {
        return "\u{2212}\u{221e}".to_owned();
    }
    // Avoid "-0.0".
    let rounded = format!("{value:.decimals$}");
    let zero = rounded
        .trim_start_matches('-')
        .chars()
        .all(|c| "0.".contains(c));
    if zero {
        rounded.trim_start_matches('-').to_owned()
    } else {
        rounded.replace('-', "\u{2212}")
    }
}

/// Far below anything audible, a level is silence and not a number.
pub const SILENT_DB: f32 = -120.0;

/// A level in decibels or LUFS.
pub fn level(value: f32) -> String {
    let silent = value < SILENT_DB;
    number(if silent { f32::NEG_INFINITY } else { value }, 1)
}

pub fn hertz(hz: f32) -> String {
    let trim = |text: String| text.trim_end_matches('0').trim_end_matches('.').to_owned();
    if hz >= 9_995.0 {
        format!("{} kHz", trim(format!("{:.1}", hz / 1000.0)))
    } else if hz >= 1000.0 {
        format!("{} kHz", trim(format!("{:.2}", hz / 1000.0)))
    } else {
        format!("{hz:.0} Hz")
    }
}

/// Nearest equal-tempered note to a frequency, not a detected pitch.
pub fn musical_note(hz: f32) -> Option<String> {
    if !hz.is_finite() || hz <= 0.0 {
        return None;
    }
    let semitones = 69.0 + 12.0 * (f64::from(hz) / 440.0).log2();
    let nearest = semitones.round() as i32;
    let cents = ((semitones - f64::from(nearest)) * 100.0).round() as i32;
    let names = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    Some(format!(
        "{}{} {:+} cents",
        names[nearest.rem_euclid(12) as usize],
        nearest.div_euclid(12) - 1,
        cents
    ))
}

/// Frequency and its nearest note, derived from the unrounded frequency.
pub fn cursor_frequency(hz: f32) -> String {
    with_note(hertz(hz), hz)
}

/// The same for a frequency that is already written down.
pub fn with_note(frequency: String, hz: f32) -> String {
    match musical_note(hz) {
        Some(note) => format!("{frequency} ({note})"),
        None => frequency,
    }
}

/// Like [`hertz`], with as many digits as it takes to tell frequencies apart that are `step` Hz from
/// each other.
pub fn hertz_apart(hz: f32, step: f32) -> String {
    let (value, unit, usual) = match hz {
        ..999.5 => (hz, "Hz", 0),
        ..9_995.0 => (hz / 1000.0, "kHz", 2),
        _ => (hz / 1000.0, "kHz", 1),
    };
    let step = if unit == "Hz" { step } else { step / 1000.0 };
    let needed = (-step.log10()).ceil().max(0.0) as usize;
    let text = format!("{value:.0$}", usual.max(needed));
    let text = if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.')
    } else {
        &text
    };
    format!("{text} {unit}")
}

/// The range between two frequencies that are `step` Hz from each other: "1.01 and 1.03 kHz".
pub fn hertz_between([low, high]: [f32; 2], step: f32) -> String {
    let [low, high] = [low, high].map(|hz| hertz_apart(hz, step));
    let (value, unit) = low.split_once(' ').unwrap_or((&low, ""));
    let low = if high.ends_with(&format!(" {unit}")) {
        value
    } else {
        &low
    };
    format!("{low} and {high}")
}

/// Short axis label: 500, 2k, 10k.
pub fn hertz_short(hz: f32) -> String {
    if hz >= 1000.0 {
        format!("{}k", (hz / 100.0).round() / 10.0)
    } else {
        format!("{hz:.0}")
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::{
        settings::{Accent, Density, ThemeChoice},
        theme,
    };

    #[test]
    fn musical_notes_use_exact_frequency_and_handle_non_notes() {
        assert_eq!(cursor_frequency(440.0), "440 Hz (A4 +0 cents)");
        assert_eq!(musical_note(261.62558).as_deref(), Some("C4 +0 cents"));
        assert_eq!(musical_note(220.0).as_deref(), Some("A3 +0 cents"));
        assert_eq!(musical_note(445.0).as_deref(), Some("A4 +20 cents"));
        assert_eq!(musical_note(435.0).as_deref(), Some("A4 -20 cents"));
        assert_ne!(musical_note(440.4), musical_note(440.0));
        for hz in [0.0, -1.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            assert_eq!(musical_note(hz), None);
        }
        assert_eq!(cursor_frequency(0.0), "0 Hz");
    }

    pub fn look() -> Look {
        Look {
            tokens: Tokens::new(egui::Theme::Dark, Accent::Teal),
            metrics: Metrics::new(Density::Comfortable),
        }
    }

    /// Draws something in a column of the given width and checks that every control can be
    /// reached: nothing that takes clicks or drags lies beside the column, and nothing overlaps.
    pub fn assert_reachable(name: &str, width: f32, mut add: impl FnMut(&mut Ui)) {
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        let column = Rect::from_min_size(pos2(20.0, 0.0), vec2(width, 4000.0));
        let mut rects: Vec<Rect> = Vec::new();
        for _ in 0..3 {
            let output = ctx.run_ui(egui::RawInput::default(), |ui| {
                add(&mut ui.new_child(egui::UiBuilder::new().max_rect(column)));
            });
            output.drop_without_applying_deltas();
            rects = ctx.viewport(|viewport| {
                let widgets = &viewport.prev_pass.widgets;
                let all = widgets.layers().flat_map(|(_, widgets)| widgets);
                let active = all.filter(|widget| widget.enabled && widget.sense.interactive());
                active.map(|widget| widget.rect).collect()
            });
        }
        rects.retain(|rect| rect.height() < 200.0);
        assert!(!rects.is_empty(), "{name} has no controls");
        for (index, rect) in rects.iter().enumerate() {
            let inside = rect.left() >= column.left() - 1.0 && rect.right() <= column.right() + 1.0;
            assert!(
                inside,
                "{name} at {width}: {rect:?} is outside of {column:?}"
            );
            for other in &rects[index + 1..] {
                let common = rect.intersect(*other);
                let overlap = common.is_positive() && common.area() > 0.5 * rect.area();
                assert!(!overlap, "{name} at {width}: {rect:?} covers {other:?}");
            }
        }
    }

    #[test]
    fn controls_move_below_their_label_in_narrow_windows() {
        for width in [94.0, 120.0, 140.0, 230.0, 384.0] {
            assert_reachable("setting", width, |ui| {
                let look = look();
                ui.spacing_mut().item_spacing.y = 2.0;
                let mut theme = ThemeChoice::Light;
                let default = ThemeChoice::System;
                setting(ui, &look, "Theme", &mut theme, &default, |ui, value| {
                    choose(ui, &look, value);
                });
                let label = "A rather long name for a level";
                setting(ui, &look, label, &mut 5.0, &1.0, |ui, value| {
                    slider(ui, value, 0.0..=9.0, false, |value| number(value, 1));
                });
            });
        }
    }

    #[test]
    fn numbers_read_well() {
        assert_eq!(number(-12.34, 1), "\u{2212}12.3");
        assert_eq!(number(-0.01, 1), "0.0");
        assert_eq!(number(f32::NEG_INFINITY, 1), "\u{2212}\u{221e}");
        assert_eq!(level(-3091.2), number(f32::NEG_INFINITY, 1));
        assert_eq!(level(-23.04), number(-23.0, 1));
        assert_eq!(hertz(440.0), "440 Hz");
        assert_eq!(hertz(1500.0), "1.5 kHz");
        assert_eq!(hertz(20_000.0), "20 kHz");
        assert_eq!(hertz_short(2500.0), "2.5k");
    }

    #[test]
    fn typed_values_may_carry_units() {
        assert_eq!(parse_number("1.5k"), Some(1500.0));
        assert_eq!(parse_number("2 kHz"), Some(2000.0));
        assert_eq!(parse_number("\u{2212}12 dB"), Some(-12.0));
        assert_eq!(parse_number("80 %"), Some(80.0));
        assert_eq!(parse_number("loud"), None);
    }
}
