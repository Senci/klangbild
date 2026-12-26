//! Audit of a whole file.

use eframe::egui::{
    self, Align2, Rect, RichText, Sense, Stroke, StrokeKind, Ui, UiBuilder, pos2, vec2,
};
use klangbild_core::{AuditReport, Channels, Reading};

use super::{
    PanelCx,
    meters::{remark, shown, table, worst},
};
use crate::{
    action::Action,
    appearance::parse_path,
    command::Command,
    settings::{MeterItem, Meters},
    theme::font,
    widgets::{Icon, elided, hertz, level, number, text_button},
};

pub fn show(ui: &mut Ui, rect: Rect, cx: &mut PanelCx<'_>) {
    let area = rect.shrink2(vec2(14.0, 8.0));
    let mut content = ui.new_child(UiBuilder::new().max_rect(area));
    if let Some((path, progress)) = cx.live.audit.running.clone() {
        progress_view(&mut content, area, &path, progress, cx);
    } else if let Some(report) = cx.live.audit.report.clone() {
        egui::ScrollArea::vertical()
            .auto_shrink(false)
            .show(&mut content, |ui| {
                if cx.live.audit.failed.is_some() {
                    failure(ui, cx);
                    ui.add_space(10.0);
                    let previous = RichText::new("Previous result").font(font::label());
                    ui.label(previous.color(cx.look.tokens.text_faint));
                }
                report_view(ui, &report, cx);
            });
    } else {
        empty_view(&mut content, area, cx);
    }

    let hovering = ui.input(|input| !input.raw.hovered_files.is_empty());
    if hovering {
        let tokens = cx.look.tokens;
        let frame = rect.shrink(6.0);
        ui.painter()
            .rect_filled(frame, 8.0, tokens.raised.gamma_multiply(0.9));
        let stroke = Stroke::new(1.5, tokens.accent);
        ui.painter()
            .rect_stroke(frame, 8.0, stroke, StrokeKind::Inside);
        ui.painter().text(
            frame.center(),
            Align2::CENTER_CENTER,
            "Drop to audit",
            font::strong(),
            tokens.text,
        );
    }
}

fn empty_view(ui: &mut Ui, area: Rect, cx: &mut PanelCx<'_>) {
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .show(ui, |ui| {
            let roomy = area.height() > 210.0;
            let height = if roomy { 190.0 } else { 100.0 };
            ui.add_space(((area.height() - height) / 2.0).max(0.0));
            ui.vertical_centered(|ui| {
                ui.set_max_width(area.width().min(340.0));
                invitation(ui, roomy, cx);
            });
        });
}

fn invitation(ui: &mut Ui, roomy: bool, cx: &mut PanelCx<'_>) {
    let tokens = cx.look.tokens;
    if roomy {
        let (at, _) = ui.allocate_exact_size(vec2(40.0, 40.0), Sense::hover());
        ui.painter()
            .circle_filled(at.center(), 19.0, tokens.control);
        Icon::File.paint(ui.painter(), at, tokens.text_muted);
        ui.add_space(6.0);
    }
    ui.label(
        RichText::new("Audit an audio file")
            .font(font::strong())
            .color(tokens.text),
    );
    ui.label(
        RichText::new("Loudness, peaks, clipping and bandwidth of the whole file.")
            .font(font::label())
            .color(tokens.text_faint),
    );
    if cx.live.audit.failed.is_some() {
        ui.add_space(6.0);
        failure(ui, cx);
    }
    ui.add_space(8.0);
    path_field(ui, cx);
}

/// Names the file that could not be audited, so that no other result is taken for its own.
fn failure(ui: &mut Ui, cx: &mut PanelCx<'_>) {
    let Some((path, reason)) = &cx.live.audit.failed else {
        return;
    };
    let tokens = cx.look.tokens;
    let name = path.file_name().unwrap_or(path.as_os_str());
    let title = format!("{} was not audited", name.to_string_lossy());
    let title = RichText::new(title).font(font::strong());
    ui.add(egui::Label::new(title.color(tokens.warning)).wrap())
        .on_hover_text(path.display().to_string());
    remark(ui, reason, tokens.text_muted);
    if text_button(ui, &cx.look, "Try again", false).clicked() {
        cx.commands.push(Command::Audit(path.clone()));
    }
}

/// Path entry that also accepts pasted `file://` addresses.
fn path_field(ui: &mut Ui, cx: &mut PanelCx<'_>) {
    let button = 76.0;
    let room = ui.available_width() - button - 8.0;
    if room >= 100.0 {
        ui.horizontal(|ui| path_controls(ui, room, cx));
    } else {
        path_controls(ui, ui.available_width(), cx);
    }
}

fn path_controls(ui: &mut Ui, width: f32, cx: &mut PanelCx<'_>) {
    let look = cx.look;
    let field = egui::TextEdit::singleline(cx.audit_path)
        .hint_text("Path, or drop a file here")
        .desired_width(width)
        .margin(egui::Margin::symmetric(8, 5));
    let response = ui.add(field);
    let entered = response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
    let path = parse_path(cx.audit_path);
    if path.is_some() {
        if text_button(ui, &look, "Audit", true).clicked() || entered {
            cx.commands.extend(path.map(Command::Audit));
        }
    } else if text_button(ui, &look, "Browse", false).clicked() {
        cx.commands.push(Command::Action(Action::OpenFile));
    }
}

fn progress_view(
    ui: &mut Ui,
    area: Rect,
    path: &std::path::Path,
    progress: Option<f32>,
    cx: &PanelCx<'_>,
) {
    let tokens = cx.look.tokens;
    let width = area.width().min(300.0);
    let bar = Rect::from_center_size(area.center(), vec2(width, 3.0));
    let name = path.file_name().unwrap_or(path.as_os_str());
    let name = name.to_string_lossy();
    elided(
        ui.painter(),
        bar.center_top() - vec2(0.0, 18.0),
        Align2::CENTER_CENTER,
        width,
        &name,
        font::strong(),
        tokens.text,
    );
    ui.painter().rect_filled(bar, 1.5, tokens.control);
    let (fill, text) = match progress {
        Some(progress) => (progress, format!("{:.0} %", progress * 100.0)),
        None => (0.0, "Reading\u{2026}".to_owned()),
    };
    let done = bar.with_max_x(bar.left() + bar.width() * fill.clamp(0.0, 1.0));
    ui.painter().rect_filled(done, 1.5, tokens.accent);
    ui.painter().text(
        bar.center_bottom() + vec2(0.0, 14.0),
        Align2::CENTER_CENTER,
        text,
        font::label(),
        tokens.text_muted,
    );
}

fn report_view(ui: &mut Ui, report: &AuditReport, cx: &mut PanelCx<'_>) {
    let look = cx.look;
    let tokens = look.tokens;
    let width = ui.available_width();
    let note = |ui: &mut Ui, text: &str, color| {
        let text = RichText::new(text).font(font::label()).color(color);
        ui.add(egui::Label::new(text).wrap());
    };
    ui.spacing_mut().item_spacing.y = 2.0;

    let name = report.path.file_name().unwrap_or(report.path.as_os_str());
    let (rect, response) = ui.allocate_exact_size(vec2(width, 20.0), Sense::hover());
    elided(
        ui.painter(),
        rect.left_center(),
        Align2::LEFT_CENTER,
        width,
        &name.to_string_lossy(),
        font::strong(),
        tokens.text,
    );
    response.on_hover_text(report.path.display().to_string());
    let seconds = report.frames / u64::from(report.format.sample_rate.max(1));
    let channels = match report.format.channels {
        Channels::Mono => "mono".to_owned(),
        Channels::Stereo => "stereo".to_owned(),
        Channels::Other(count) => format!("{count} channels"),
    };
    let facts = format!(
        "{}:{:02}  \u{b7}  {}  \u{b7}  {channels}",
        seconds / 60,
        seconds % 60,
        hertz(report.format.sample_rate as f32),
    );
    note(ui, &facts, tokens.text_faint);
    if report.incomplete {
        let text = "Parts of the file could not be decoded. Readings marked * cover the rest.";
        note(ui, text, tokens.warning);
    }

    ui.add_space(6.0);
    // What needs attention comes first, because a small panel shows little more.
    let channels = &report.meters.channels;
    let limit = Meters::default().peak_limit;
    worst(ui, &look, channels, limit);
    if channels.iter().any(|channel| channel.longest_rail_run >= 2) {
        let longest = channels
            .iter()
            .map(|channel| channel.longest_rail_run)
            .max();
        let text = format!(
            "Possible clipping: up to {} full-scale samples in a row. Clipping that was turned \
             down later cannot be seen here.",
            longest.unwrap_or(0)
        );
        remark(ui, &text, tokens.warning);
    }
    ui.add_space(8.0);
    let integrated = shown(report.meters.loudness.integrated, level);
    line(
        ui,
        cx,
        "Integrated loudness",
        &format!("{} LUFS", integrated.text),
    );
    ui.add_space(4.0);
    let items = [
        MeterItem::TruePeak,
        MeterItem::SamplePeak,
        MeterItem::Clipping,
        MeterItem::DcOffset,
        MeterItem::QuietRms,
    ];
    table(ui, &look, &items, channels, limit);

    ui.add_space(8.0);
    match report.bandwidth {
        Reading::Valid(bandwidth)
        | Reading::Provisional(bandwidth)
        | Reading::Partial(bandwidth) => {
            let text = format!("up to {}", hertz(bandwidth.energy_99_hz));
            line(ui, cx, "99 % of the energy", &text);
            if let Some(edge) = bandwidth.possible_edge_hz {
                let drop = bandwidth.edge_drop_db.map_or(String::new(), |drop| {
                    format!(", dropping by about {} dB", number(drop, 0))
                });
                let text = format!(
                    "The level falls sharply near {}{drop}. Lossy encoding can cause this, and so \
                     can mastering, filtering or resampling. It proves none of them.",
                    hertz(edge)
                );
                note(ui, &text, tokens.text_faint);
            } else {
                note(ui, "No sharp high-frequency edge found.", tokens.text_faint);
            }
        }
        _ => line(ui, cx, "Bandwidth", "not enough signal"),
    }
    ui.add_space(12.0);
    path_field(ui, cx);
}

fn line(ui: &mut Ui, cx: &PanelCx<'_>, name: &str, value: &str) {
    let tokens = cx.look.tokens;
    let size = vec2(ui.available_width(), 20.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().text(
        rect.left_center(),
        Align2::LEFT_CENTER,
        name,
        font::body(),
        tokens.text_muted,
    );
    ui.painter().text(
        pos2(rect.right(), rect.center().y),
        Align2::RIGHT_CENTER,
        value,
        font::strong(),
        tokens.text,
    );
}
