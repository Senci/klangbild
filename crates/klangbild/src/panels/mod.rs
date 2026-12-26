//! What the panels show, and the options each of them has.

mod audit;
mod meters;
pub mod scope;
pub mod spectrum;
mod stereo;

use std::time::Instant;

use eframe::egui::{self, Align2, Color32, Rect, Sense, Stroke, Theme, Ui, pos2, vec2};
use klangbild_core::Status;

use crate::{
    action::Action,
    command::Command,
    layout::{Panel, View},
    live::Live,
    settings::Settings,
    theme::font,
    widgets::{Look, elided},
};

/// What a panel may read and change while it draws.
pub struct PanelCx<'a> {
    pub live: &'a mut Live,
    pub settings: &'a mut Settings,
    pub look: Look,
    pub theme: Theme,
    pub commands: &'a mut Vec<Command>,
    pub demo: bool,
    /// What the app is connecting to.
    pub target: &'a str,
    /// Whether the panel being drawn is the one in use. Only that one offers a way out when the
    /// source is missing; the others just say so.
    pub in_use: bool,
    /// Seconds, standing still while frozen.
    pub clock: f64,
    /// Text of the path field in the file audit.
    pub audit_path: &'a mut String,
}

/// Draws a panel into `rect`. The ui may be clipped to less when a header covers the top.
pub fn show(ui: &mut Ui, rect: Rect, panel: &mut Panel, cx: &mut PanelCx<'_>) {
    let id = panel.id;
    match &mut panel.view {
        View::Spectrogram(view) => spectrum::show(ui, rect, id, view, false, cx),
        View::Mel(view) => spectrum::show(ui, rect, id, view, true, cx),
        View::Scope(view) => scope::show(ui, rect, id, view, cx),
        View::Stereo(view) => stereo::show(ui, rect, id, view, cx),
        View::Meters(view) => meters::show(ui, rect, view, cx),
        View::Audit => audit::show(ui, rect, cx),
    }
}

/// Settings of one panel, for its options menu.
pub fn options(ui: &mut Ui, panel: &mut Panel, cx: &mut PanelCx<'_>) {
    let look = cx.look;
    match &mut panel.view {
        View::Spectrogram(view) => spectrum::options(ui, view, false, cx),
        View::Mel(view) => spectrum::options(ui, view, true, cx),
        View::Scope(view) => scope::options(ui, view, cx),
        View::Stereo(view) => stereo::options(ui, &look, view),
        View::Meters(view) => meters::options(ui, &look, view),
        View::Audit => {}
    }
}

pub fn has_options(view: &View) -> bool {
    !matches!(view, View::Audit)
}

/// Whether the panel moves by itself and needs a frame on every refresh.
pub fn is_animated(view: &View, live: &Live) -> bool {
    match view {
        View::Spectrogram(_) | View::Mel(_) | View::Stereo(_) => live.is_scrolling(),
        _ => false,
    }
}

/// Explains why nothing moves and offers a way on. Returns whether it covers the picture.
fn notice(ui: &mut Ui, rect: Rect, cx: &mut PanelCx<'_>) -> bool {
    let signal = cx.live.view();
    let choose = ("Choose a source", Command::Search("source ".to_owned()));
    let output = ("Default output", Command::Action(Action::FollowDefault));
    let demo = ("Demo signal", Command::Action(Action::PlayDemo));
    // Never offers what is already playing.
    let other = if cx.demo { output.clone() } else { demo };
    let (title, links) = match &signal.status {
        // Only the panel in use speaks up, and only if there was no sound at all.
        Status::Running { label, .. } => {
            let silent = !cx.live.is_frozen() && signal.is_silent(Instant::now());
            if !silent || signal.was_heard() || !cx.in_use {
                return false;
            }
            (format!("{label} is silent"), vec![choose, other])
        }
        Status::Idle => ("No source".to_owned(), vec![choose, other]),
        Status::Connecting if cx.in_use => (
            format!("Connecting to {}\u{2026}", cx.target),
            vec![choose, other],
        ),
        Status::Connecting => ("Connecting\u{2026}".to_owned(), Vec::new()),
        Status::Lost { label } if cx.in_use => (format!("{label} is gone"), vec![choose, output]),
        Status::Lost { .. } => ("Source is gone".to_owned(), Vec::new()),
        Status::Auditing { .. } => ("Auditing a file\u{2026}".to_owned(), Vec::new()),
        Status::AuditFailed { reason, .. } => (reason.clone(), vec![choose, other]),
        Status::Error(message) => (message.clone(), vec![choose, other]),
    };
    let tokens = cx.look.tokens;
    let veil = tokens.panel.gamma_multiply(0.86);
    ui.painter().rect_filled(rect, 0.0, veil);

    let row = 22.0;
    let stacked = rect.width() < 280.0;
    let rows = if stacked { links.len() } else { 1 };
    let height = rows as f32 * row;
    let roomy = cx.in_use && !links.is_empty() && rect.height() > height + 44.0;
    let centre = rect.center();
    let up = if roomy { height / 2.0 } else { 0.0 };
    elided(
        ui.painter(),
        centre - vec2(0.0, up),
        Align2::CENTER_CENTER,
        rect.width() - 24.0,
        &title,
        font::strong(),
        if cx.in_use {
            tokens.text
        } else {
            tokens.text_faint
        },
    );
    if !roomy {
        return true;
    }
    let width = 124.0;
    let top = centre.y - up + 14.0;
    let count = links.len() as f32;
    for (index, (text, command)) in links.into_iter().enumerate() {
        let index = index as f32;
        let offset = if stacked {
            vec2(-width / 2.0, index * row)
        } else {
            vec2((index - count / 2.0) * width, 0.0)
        };
        let at = Rect::from_min_size(pos2(centre.x, top) + offset, vec2(width, row));
        if link(ui, &cx.look, at, text) {
            cx.commands.push(command);
        }
    }
    true
}

fn link(ui: &mut Ui, look: &Look, at: Rect, text: &str) -> bool {
    let tokens = look.tokens;
    let response = ui.interact(at, ui.scope_id().with(text), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, text));
    let color = if response.hovered() || response.has_focus() {
        tokens.text
    } else {
        tokens.accent
    };
    let shown = ui.painter().text(
        at.center(),
        Align2::CENTER_CENTER,
        text,
        font::body(),
        color,
    );
    if response.has_focus() {
        let line = Stroke::new(1.0, tokens.accent);
        ui.painter()
            .hline(shown.x_range(), shown.bottom() + 1.0, line);
    }
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    response.clicked()
}

/// Label on the picture itself, readable on any colour.
fn tag(ui: &Ui, look: &Look, at: egui::Pos2, anchor: Align2, text: &str, bounds: Rect) {
    let tokens = look.tokens;
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font::label(), tokens.text);
    let size = galley.size() + vec2(14.0, 8.0);
    let mut rect = anchor.anchor_size(at, size);
    // Keep it inside the panel.
    let push =
        |low: f32, high: f32, min: f32, max: f32| (min - low).max(0.0) - (high - max).max(0.0);
    rect = rect.translate(vec2(
        push(
            rect.left(),
            rect.right(),
            bounds.left() + 4.0,
            bounds.right() - 4.0,
        ),
        push(
            rect.top(),
            rect.bottom(),
            bounds.top() + 4.0,
            bounds.bottom() - 4.0,
        ),
    ));
    ui.painter().rect(
        rect,
        5.0,
        tokens.raised.gamma_multiply(0.94),
        Stroke::new(1.0, tokens.hairline),
        egui::StrokeKind::Inside,
    );
    let at = rect.min + vec2(7.0, 4.0);
    ui.painter().galley(at, galley, Color32::PLACEHOLDER);
}

/// Physical size of a rectangle, matching the viewport egui gives to paint callbacks.
fn pixels(ui: &Ui, rect: Rect) -> [f32; 2] {
    let scale = ui.ctx().pixels_per_point();
    let edge = |points: f32| (points * scale).round();
    [
        (edge(rect.right()) - edge(rect.left())).max(1.0),
        (edge(rect.bottom()) - edge(rect.top())).max(1.0),
    ]
}
