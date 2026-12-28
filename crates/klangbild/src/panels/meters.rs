//! Levels, loudness and signal faults.

use std::ops::Range;

use eframe::egui::{self, Align2, Color32, FontId, Rect, Sense, Stroke, Ui, UiBuilder, pos2, vec2};
use klangbild_core::{ChannelMeter, Meters as Values, Reading};

use super::{PanelCx, notice, spoken::is_heard};
use crate::{
    action::Action,
    axis::round_values,
    command::Command,
    cursor::{Cursor, Mark, ONLY_NEWEST, When},
    live::Signal,
    settings::{Choice as _, MeterItem, Meters},
    theme::font,
    widgets::{
        Icon, Look, elided, icon_button, level as as_text, number, section, setting, slider, toggle,
    },
};

/// DC offsets from this size on are marked.
const DC_LIMIT: f32 = 1e-3;

/// A reading as text, with what to say about it when the pointer rests on it.
pub struct Shown {
    pub text: String,
    pub note: &'static str,
    pub warn: bool,
}

impl Shown {
    fn is_doubtful(&self) -> bool {
        self.text.starts_with('\u{2248}') || self.text.ends_with('*')
    }

    /// In words instead of the marks, which nobody can hear.
    pub fn spoken(&self, unit: &str) -> String {
        let note = self.note.to_lowercase();
        if matches!(&self.text[..], "\u{2013}" | "n/a") {
            return note;
        }
        let text = self.text.trim_start_matches("\u{2248} ");
        let text = text.trim_end_matches(" *");
        let text = format!("{text} {unit}").trim_end().to_owned();
        match self.is_doubtful() || (self.warn && !note.is_empty()) {
            true => format!("{text}, {note}"),
            false => text,
        }
    }
}

/// The longest text of readings with the same marks of doubt. Room for it keeps a panel still while
/// the digits change.
fn longest<'a>(readings: impl IntoIterator<Item = &'a Shown>) -> String {
    let (mut before, mut after) = ("", "");
    for reading in readings {
        if reading.text.starts_with('\u{2248}') {
            before = "\u{2248} ";
        }
        if reading.text.ends_with('*') {
            after = " *";
        }
    }
    format!("{before}\u{2212}88.8{after}")
}

pub fn shown(reading: Reading<f32>, format: impl Fn(f32) -> String) -> Shown {
    let (text, note) = match reading {
        Reading::Pending => ("\u{2013}".to_owned(), "Not enough signal yet"),
        Reading::Unavailable => ("n/a".to_owned(), "Not defined for this signal or format"),
        Reading::Valid(value) => (format(value), ""),
        Reading::Provisional(value) => (
            format!("\u{2248} {}", format(value)),
            "Not validated for this sample rate or layout",
        ),
        Reading::Partial(value) => (
            format!("{} *", format(value)),
            "Some samples were missing or invalid",
        ),
    };
    Shown {
        text,
        note,
        warn: false,
    }
}

/// Like [`shown`] for true peak and loudness, which are not validated for every sample rate. A
/// partial reading cannot say so itself.
pub fn rated(reading: Reading<f32>, unvalidated: bool) -> Shown {
    let mut shown = shown(reading, as_text);
    if unvalidated && matches!(reading, Reading::Partial(_)) {
        shown.text = format!("\u{2248} {}", shown.text);
        shown.note = "Some samples were missing or invalid, and this sample rate is not validated";
    }
    shown
}

fn value(reading: Reading<f32>) -> Option<f32> {
    match reading {
        Reading::Valid(value) | Reading::Provisional(value) | Reading::Partial(value) => {
            Some(value)
        }
        _ => None,
    }
}

/// Longest time that a reading which follows the signal looks back, in seconds.
const MOMENTARY: f64 = 0.4;

/// Readings are only known for the newest moment.
pub fn mark(signal: &Signal, cursor: &Cursor) -> Mark {
    let shown = signal.meters.as_ref().zip(cursor.moment);
    let shown = shown.is_some_and(|(meters, moment)| {
        let end = signal.moment(meters.end);
        let length = (MOMENTARY * f64::from(signal.sample_rate())) as u64;
        let range = end.frame.saturating_sub(length)..=end.frame;
        moment.era == end.era && range.contains(&moment.frame)
    });
    Mark {
        pass: None,
        time: match cursor.moment {
            Some(_) if !shown => When::Newest,
            _ => When::Unmarked,
        },
        hz: None,
    }
}

pub fn show(ui: &mut Ui, rect: Rect, view: &mut Meters, cx: &mut PanelCx<'_>) {
    let look = cx.look;
    // Bars that are alone in a low strip get all of it, so that no channel is out of sight.
    let is_strip = view.items[..] == [MeterItem::Levels] && rect.height() < LEVELS_HEIGHT + 16.0;
    let area = rect.shrink2(vec2(14.0, if is_strip { 2.0 } else { 8.0 }));
    let strip = is_strip.then_some(area.height());
    let empty = Values::default();
    let values = cx
        .live
        .seen(cx.link.linked)
        .meters
        .as_ref()
        .unwrap_or(&empty);
    let note = cx.link.note.as_deref();
    let is_other = cx.link.mark.time == When::Newest;
    let mut content = ui.new_child(UiBuilder::new().max_rect(area));
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .show(&mut content, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            if let Some(text) = losses(values) {
                remark(ui, &text, look.tokens.warning);
            }
            worst(ui, &look, &values.channels, view.peak_limit);
            let mut rest = &view.items[..];
            while let [item, others @ ..] = rest {
                match item {
                    MeterItem::Loudness => {
                        loudness(
                            ui,
                            &look,
                            values,
                            view.target_lufs,
                            note.zip(Some(is_other)),
                            cx.live.now().is_running() && !cx.live.holds(cx.link.linked),
                            cx.commands,
                        );
                        rest = others;
                    }
                    MeterItem::Levels => {
                        levels(ui, &look, &values.channels, view, strip);
                        rest = others;
                    }
                    _ => {
                        let is_row = |item: &MeterItem| {
                            !matches!(item, MeterItem::Loudness | MeterItem::Levels)
                        };
                        let count = rest.iter().take_while(|item| is_row(item)).count();
                        let (rows, others) = rest.split_at(count);
                        table(ui, &look, rows, values, view.peak_limit);
                        rest = others;
                    }
                }
            }
            if view.items.is_empty() {
                let color = look.tokens.text_faint;
                ui.label(egui::RichText::new(HIDDEN).color(color));
            }
        });
    // The loudness has a line for it, where it covers no reading.
    let has_line = view.items.contains(&MeterItem::Loudness);
    let said = is_heard(ui).then(|| describe(view, values));
    if notice(ui, rect, cx) {
        return;
    }
    cx.link.reading = said;
    if !has_line {
        cx.link.caption(ui, &look, rect, Align2::RIGHT_BOTTOM);
    }
}

const HIDDEN: &str = "All readings are hidden.";

fn losses(values: &Values) -> Option<String> {
    let lost = values.dropped_frames;
    (lost > 0).then(|| format!("{} samples lost since start", grouped(lost)))
}

/// All readings that this panel shows, in its order, for screen readers.
fn describe(view: &Meters, meters: &Values) -> String {
    let channels = &meters.channels;
    let mut all: Vec<_> = losses(meters).into_iter().collect();
    all.extend(summary(channels, view.peak_limit).map(|(text, _)| text));
    let name = |index: usize| match (index, channels.len()) {
        (_, 1) => "mono".to_owned(),
        (0, 2) => "left".to_owned(),
        (_, 2) => "right".to_owned(),
        _ => format!("channel {}", index + 1),
    };
    for item in &view.items {
        match item {
            MeterItem::Loudness => {
                let [main, others @ ..] = loudness_readings(meters);
                all.push(format!("Integrated loudness: {}", main.1.spoken("LUFS")));
                if let Some((distance, side)) = distance(meters, view.target_lufs) {
                    all.push(format!("{} LU {side} target", number(distance.abs(), 1)));
                }
                let texts = others.map(|(name, it)| format!("{name}: {}", it.spoken("LUFS")));
                all.extend(texts);
            }
            MeterItem::Levels => all.extend(channels.iter().enumerate().map(|(index, it)| {
                let (level, highest) = (as_text(it.peak_dbfs), as_text(it.max_peak_dbfs));
                let mut name = name(index);
                name[..1].make_ascii_uppercase();
                format!("{name}: peak {level} dBFS, highest {highest} dBFS")
            })),
            item if !channels.is_empty() => {
                let cells = channels.iter().enumerate().map(|(index, channel)| {
                    let cell = cell(*item, channel, meters.unvalidated, view.peak_limit);
                    format!("{} {}", name(index), cell.spoken(unit(*item)))
                });
                let cells: Vec<_> = cells.collect();
                all.push(format!("{}: {}", item.label(), cells.join(", ")));
            }
            _ => {}
        }
    }
    if view.items.is_empty() {
        all.push(HIDDEN.to_owned());
    }
    all.join(", ")
}

/// Integrated, momentary and short-term.
fn loudness_readings(meters: &Values) -> [(&'static str, Shown); 3] {
    let values = &meters.loudness;
    [
        ("Integrated", values.integrated),
        ("Momentary", values.momentary),
        ("Short-term", values.short_term),
    ]
    .map(|(name, reading)| (name, rated(reading, meters.unvalidated)))
}

/// How far the integrated loudness is from the target, and on which side.
fn distance(meters: &Values, target: f32) -> Option<(f32, &'static str)> {
    let value = value(meters.loudness.integrated).filter(|value| value.is_finite())?;
    let distance = value - target;
    Some((distance, if distance >= 0.0 { "above" } else { "below" }))
}

pub fn remark(ui: &mut Ui, text: &str, color: Color32) {
    let text = egui::RichText::new(text).font(font::label()).color(color);
    ui.add(egui::Label::new(text).wrap());
    ui.add_space(4.0);
}

/// Names the loudest channel and all channels with a problem. With more than two channels these
/// may be far down in the table.
pub fn worst(ui: &mut Ui, look: &Look, channels: &[ChannelMeter], peak_limit: f32) {
    if let Some((text, warn)) = summary(channels, peak_limit) {
        let tokens = look.tokens;
        let color = if warn {
            tokens.warning
        } else {
            tokens.text_muted
        };
        remark(ui, &text, color);
    }
}

fn summary(channels: &[ChannelMeter], peak_limit: f32) -> Option<(String, bool)> {
    if channels.len() <= 2 {
        return None;
    }
    let peak = |channel: &ChannelMeter| channel.max_peak_dbfs;
    let numbered = || channels.iter().enumerate();
    let (loudest, channel) = numbered().max_by(|(_, a), (_, b)| peak(a).total_cmp(&peak(b)))?;
    if peak(channel) == f32::NEG_INFINITY {
        return Some((format!("All {} channels are silent", channels.len()), false));
    }
    let mut text = format!(
        "Highest peak: channel {}, {} dBFS",
        loudest + 1,
        as_text(peak(channel))
    );
    let mut warn = false;
    for (problem, item) in [
        ("Full-scale samples", MeterItem::Clipping),
        ("True peak too high", MeterItem::TruePeak),
        ("DC offset", MeterItem::DcOffset),
    ] {
        let affected: Vec<_> = numbered()
            .filter(|(_, channel)| match item {
                MeterItem::Clipping => channel.rail_hits > 0,
                item => cell(item, channel, false, peak_limit).warn,
            })
            .map(|(index, _)| (index + 1).to_string())
            .collect();
        if affected.is_empty() {
            continue;
        }
        warn = true;
        let more = match affected.len().saturating_sub(8) {
            0 => String::new(),
            more => format!(" and {more} more"),
        };
        let shown = affected[..affected.len().min(8)].join(", ");
        text += &format!(". {problem}: channel {shown}{more}");
    }
    Some((text, warn))
}

/// Digits in groups of three.
pub fn grouped(count: u64) -> String {
    let digits = count.to_string();
    let mut text = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            text.push('\u{2009}');
        }
        text.push(digit);
    }
    text
}

/// `note` replaces the caption. Its flag says whether it is about the moment of the readings.
fn loudness(
    ui: &mut Ui,
    look: &Look,
    meters: &Values,
    target: f32,
    note: Option<(&str, bool)>,
    enabled: bool,
    commands: &mut Vec<Command>,
) {
    let tokens = look.tokens;
    let [(_, main), others @ ..] = loudness_readings(meters);
    let painter = ui.painter().clone();
    let layout =
        |text: &str, font: FontId, color| painter.layout_no_wrap(text.to_owned(), font, color);
    let unit = layout("LUFS", font::label(), tokens.text_muted);
    let names = layout("Short-term", font::label(), tokens.text_muted)
        .size()
        .x;
    let room = |reading: &Shown, font| layout(&longest([reading]), font, tokens.text).size().x;
    let values_width = others
        .iter()
        .map(|(_, reading)| room(reading, font::strong()))
        .fold(0.0, f32::max);
    let width = ui.available_width();
    let needed = room(&main, font::display()) + unit.size().x + names + values_width + 32.0;
    let wide = width >= needed;
    let stacked = !wide && width / 2.0 < values_width + 24.0;
    let height = match (wide, stacked) {
        (true, _) => 62.0,
        (_, false) => 88.0,
        (_, true) => 106.0,
    };
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());

    let mut size = if width < 160.0 {
        FontId::proportional(25.0)
    } else {
        font::display()
    };
    let mut big = layout(&main.text, size.clone(), tokens.text);
    if big.size().x > width {
        // A mark of doubt must not be what gets cut off.
        size.size *= width / big.size().x * 0.98;
        big = layout(&main.text, size, tokens.text);
    }
    let at = Rect::from_min_size(rect.left_top() + vec2(-1.0, 2.0), big.size());
    ui.painter().galley(at.min, big, tokens.text);
    let big = at;
    let id = ui.scope_id().with("reset-loudness");
    let help = "Reset loudness and all live meters, including peaks, clipping, DC, quiet-block RMS and lost-sample count. Measurement restarts; signal history is kept.";
    let mut requested = ui.data(|data| data.get_temp::<f64>(id));
    if enabled {
        let response = ui.interact(big.expand(3.0), id, Sense::click());
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, true, "Reset loudness and live meters")
        });
        if response.clicked() {
            commands.push(Command::Action(Action::ResetMeters));
            let at = ui.input(|input| input.time);
            requested = Some(at);
            ui.data_mut(|data| data.insert_temp(id, at));
        }
        if response.has_focus() {
            ui.painter().rect_stroke(
                big.expand(3.0),
                2.0,
                Stroke::new(1.0, tokens.text),
                egui::StrokeKind::Outside,
            );
        }
        response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(if main.note.is_empty() {
                help.to_owned()
            } else {
                format!("{}\n{help}", main.note)
            });
    } else {
        ui.interact(big, id, Sense::hover())
            .on_hover_text("Reset is available on a live, unheld reading.");
    }
    let feedback = requested.is_some_and(|at| ui.input(|input| input.time) - at < 1.5);
    if feedback {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(100));
    }
    // Without room beside the number, the unit goes to the line below.
    let beside = big.right() + 6.0 + unit.size().x <= rect.right();
    let below = match distance(meters, target) {
        Some((distance, side)) => {
            let sign = if distance >= 0.0 { "+" } else { "" };
            let signed = format!("{sign}{}", number(distance, 1));
            let distance = number(distance.abs(), 1);
            if width < 200.0 && beside {
                format!("{distance} LU {side}")
            } else if width < 200.0 {
                format!("LUFS, {signed} LU")
            } else {
                format!("Integrated, {distance} LU {side} target")
            }
        }
        None if beside => "Integrated".to_owned(),
        None => "LUFS, integrated".to_owned(),
    };
    if beside {
        let at = pos2(big.right() + 6.0, big.bottom() - 7.0 - unit.size().y);
        ui.painter().galley(at, unit, tokens.text_muted);
    }
    let caption = pos2(rect.left(), big.bottom() + 6.0);
    let used = elided(
        ui.painter(),
        caption,
        Align2::LEFT_CENTER,
        width,
        if feedback {
            "Reset requested"
        } else if matches!(meters.loudness.integrated, Reading::Pending) && note.is_none() {
            "Warming up"
        } else {
            note.map_or(&below, |(text, _)| text)
        },
        font::label(),
        if note.is_some() {
            tokens.text_muted
        } else {
            tokens.text_faint
        },
    );
    if !enabled {
        hint(ui, big, "integrated", main.note);
    }
    if let Some((_, true)) = note {
        let place = Rect::from_center_size(caption + vec2(used / 2.0, 0.0), vec2(used, 12.0));
        hint(ui, place, "moment", ONLY_NEWEST);
    }

    for (index, (name, reading)) in others.into_iter().enumerate() {
        let index = index as f32;
        let (label_at, value_at) = if wide {
            let y = rect.top() + 14.0 + index * 20.0;
            (
                pos2(rect.right() - values_width - 8.0, y),
                pos2(rect.right(), y),
            )
        } else {
            let label = if stacked {
                pos2(rect.left(), rect.bottom() - 30.0 + index * 18.0)
            } else {
                let left = rect.left() + index * rect.width() / 2.0;
                pos2(left, rect.bottom() - 12.0)
            };
            let text = ui.painter().text(
                label,
                Align2::LEFT_CENTER,
                &name[..1],
                font::label(),
                tokens.text_muted,
            );
            // Below each other, the numbers start at the same place.
            let at = pos2(text.right().max(rect.left() + 10.0) + 6.0, label.y);
            let text = ui.painter().text(
                at,
                Align2::LEFT_CENTER,
                reading.text,
                font::strong(),
                tokens.text,
            );
            hint(ui, text, name, reading.note);
            continue;
        };
        ui.painter().text(
            label_at,
            Align2::RIGHT_CENTER,
            name,
            font::label(),
            tokens.text_muted,
        );
        let text = ui.painter().text(
            value_at,
            Align2::RIGHT_CENTER,
            reading.text,
            font::strong(),
            tokens.text,
        );
        hint(ui, text, name, reading.note);
    }
}

fn hint(ui: &Ui, rect: Rect, name: &str, note: &'static str) {
    if !note.is_empty() {
        ui.interact(rect, ui.scope_id().with(("note", name)), Sense::hover())
            .on_hover_text(note);
    }
}

/// Height of the bars of two channels with their scale.
const LEVELS_HEIGHT: f32 = 58.0;

/// `strip` is the height that there is for all of it, if that is not enough for the scale as well.
fn levels(ui: &mut Ui, look: &Look, channels: &[ChannelMeter], view: &Meters, strip: Option<f32>) {
    let tokens = look.tokens;
    // Without a signal there is a place for both sides.
    let count = if channels.is_empty() {
        2
    } else {
        channels.len()
    };
    let row = strip.map_or(19.0, |height| (height / count as f32).clamp(13.0, 19.0));
    let below = if strip.is_some() { 0.0 } else { 20.0 };
    let size = vec2(ui.available_width(), row * count as f32 + below);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let bar = Rect::from_min_max(
        rect.min
            + vec2(
                16.0,
                if strip.is_some() {
                    row / 2.0 - 7.0
                } else {
                    4.0
                },
            ),
        pos2(rect.right() - 42.0, rect.bottom()),
    );
    // Without room for a bar, the numbers alone still say what matters.
    let has_bar = bar.width() >= 24.0;
    let top = 3.0;
    let x = |level: f32| {
        let unit = (level - view.floor_db) / (top - view.floor_db);
        bar.left() + unit.clamp(0.0, 1.0) * bar.width()
    };
    for index in 0..count {
        let y = bar.top() + index as f32 * row + 7.0;
        let slot = Rect::from_x_y_ranges(bar.x_range(), y - 3.5..=y + 3.5);
        let name = name(index, channels.len());
        ui.painter().text(
            pos2(rect.left(), y),
            Align2::LEFT_CENTER,
            name,
            font::label(),
            tokens.text_muted,
        );
        if has_bar {
            ui.painter().rect_filled(slot, 2.0, tokens.control);
        }
        let Some(channel) = channels.get(index) else {
            continue;
        };
        let level = channel.peak_dbfs;
        let fill = |from: f32, to: f32, color: Color32| {
            if has_bar && to > from {
                let part = Rect::from_x_y_ranges(x(from)..=x(to), slot.y_range());
                ui.painter().rect_filled(part, 2.0, color);
            }
        };
        fill(view.floor_db, level.min(view.peak_limit), tokens.accent);
        fill(view.peak_limit, level, tokens.warning);
        let hold = channel.max_peak_dbfs;
        if has_bar && hold > view.floor_db {
            let mark = Rect::from_center_size(pos2(x(hold), y), vec2(2.0, 11.0));
            let color = if hold > view.peak_limit {
                tokens.warning
            } else {
                tokens.text_muted
            };
            ui.painter().rect_filled(mark, 1.0, color);
        }
        ui.painter().text(
            pos2(rect.right(), y),
            Align2::RIGHT_CENTER,
            as_text(level),
            font::strong(),
            tokens.text,
        );
    }
    if strip.is_some() {
        return;
    }
    let scale = round_values(view.floor_db, top, bar.width(), 34.0);
    let decimals = scale.decimals();
    for level in scale.values.into_iter().filter(|_| has_bar) {
        let at = pos2(x(level), bar.top() + count as f32 * row + 4.0);
        ui.painter().vline(
            at.x,
            at.y - 6.0..=at.y - 3.0,
            Stroke::new(1.0, tokens.hairline),
        );
        let color = tokens.text_faint;
        ui.painter().text(
            at,
            Align2::CENTER_TOP,
            number(level, decimals),
            font::small(),
            color,
        );
    }
    ui.add_space(8.0);
}

/// Name of a channel in a source with `count` channels.
fn name(channel: usize, count: usize) -> String {
    match (channel, count) {
        (_, 1) => "M".to_owned(),
        (0, ..=2) => "L".to_owned(),
        (1, ..=2) => "R".to_owned(),
        _ => (channel + 1).to_string(),
    }
}

/// Width of a value column, and how many channels fit. Values need at least `needed`.
fn columns(width: f32, channels: usize, needed: f32) -> (f32, usize) {
    // The label keeps at least enough room for its short form.
    let column = (width * 0.27).clamp(38.0, 66.0).max(needed);
    let fit = ((width - 34.0).min(width * 0.75) / column) as usize;
    (column, channels.max(1).min(fit.max(1)))
}

/// Readings with one column per channel. Channels that do not fit side by side continue below.
pub fn table(ui: &mut Ui, look: &Look, items: &[MeterItem], meters: &Values, peak_limit: f32) {
    let channels = &meters.channels;
    let width = ui.available_width();
    // Even without a signal there is a place for both sides.
    let (column, fit) = columns(width, channels.len().max(2), marked(ui, items, meters));
    let count = channels.len();
    for start in (0..count.max(1)).step_by(fit) {
        let shown = start..(start + fit).min(count);
        ui.push_id(start, |ui| {
            if start > 0 {
                ui.add_space(8.0);
            }
            if count != 1 {
                let names = if count == 0 { 0..fit } else { shown.clone() };
                table_head(ui, look, names, count, column);
            }
            for item in items {
                table_row(
                    ui,
                    look,
                    *item,
                    &channels[shown.clone()],
                    column,
                    meters.unvalidated,
                    peak_limit,
                );
            }
        });
    }
}

/// Room for values with the marks of doubt that these readings carry, or 0 without any. It depends
/// on the marks alone, so that the columns do not move with the digits.
fn marked(ui: &Ui, items: &[MeterItem], meters: &Values) -> f32 {
    let cells = meters.channels.iter().flat_map(|channel| {
        let cell = |item: &MeterItem| cell(*item, channel, meters.unvalidated, 0.0);
        items.iter().map(cell)
    });
    let cells: Vec<Shown> = cells.filter(Shown::is_doubtful).collect();
    if cells.is_empty() {
        return 0.0;
    }
    let painter = ui.painter();
    let galley = painter.layout_no_wrap(longest(&cells), font::body(), Color32::PLACEHOLDER);
    galley.size().x + 12.0
}

fn table_head(ui: &mut Ui, look: &Look, shown: Range<usize>, count: usize, column: f32) {
    let size = vec2(ui.available_width(), 18.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    for (index, channel) in shown.clone().enumerate() {
        let x = rect.right() - (shown.len() - 1 - index) as f32 * column;
        ui.painter().text(
            pos2(x, rect.center().y),
            Align2::RIGHT_CENTER,
            name(channel, count),
            font::label(),
            look.tokens.text_faint,
        );
    }
}

fn cell(item: MeterItem, channel: &ChannelMeter, unvalidated: bool, peak_limit: f32) -> Shown {
    match item {
        MeterItem::TruePeak => {
            let mut cell = rated(channel.true_peak_dbtp, unvalidated);
            cell.warn = value(channel.true_peak_dbtp).is_some_and(|value| value > peak_limit);
            cell
        }
        MeterItem::SamplePeak => Shown {
            text: as_text(channel.max_peak_dbfs),
            note: "Highest sample since the last reset",
            warn: channel.max_peak_dbfs >= 0.0,
        },
        MeterItem::Clipping => Shown {
            text: grouped(channel.rail_hits),
            note: if channel.longest_rail_run >= 2 {
                "Several full-scale samples in a row: possible clipping"
            } else {
                "Samples at full scale"
            },
            warn: channel.longest_rail_run >= 2,
        },
        MeterItem::DcOffset => {
            let mut cell = shown(channel.dc_offset, |value| number(value * 100.0, 2));
            cell.warn = value(channel.dc_offset).is_some_and(|value| value.abs() >= DC_LIMIT);
            cell
        }
        MeterItem::QuietRms => shown(channel.quiet_rms_dbfs, as_text),
        MeterItem::Loudness | MeterItem::Levels => Shown {
            text: String::new(),
            note: "",
            warn: false,
        },
    }
}

fn short_label(item: MeterItem) -> &'static str {
    match item {
        MeterItem::TruePeak => "True",
        MeterItem::SamplePeak => "Peak",
        MeterItem::Clipping => "Hits",
        MeterItem::DcOffset => "DC %",
        MeterItem::QuietRms => "Quiet",
        MeterItem::Loudness | MeterItem::Levels => item.label(),
    }
}

fn unit(item: MeterItem) -> &'static str {
    match item {
        MeterItem::TruePeak => "dBTP",
        MeterItem::SamplePeak | MeterItem::QuietRms => "dBFS",
        MeterItem::DcOffset => "%",
        _ => "",
    }
}

fn table_row(
    ui: &mut Ui,
    look: &Look,
    item: MeterItem,
    channels: &[ChannelMeter],
    column: f32,
    unvalidated: bool,
    peak_limit: f32,
) {
    let tokens = look.tokens;
    let width = ui.available_width();
    let size = vec2(width, look.metrics.row - 9.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    ui.painter().hline(
        rect.x_range(),
        rect.top(),
        Stroke::new(1.0, tokens.hairline),
    );
    let fit = channels.len();
    let label_width = width - fit.max(1) as f32 * column + 2.0;
    let label = if width < 200.0 {
        short_label(item)
    } else {
        item.label()
    };
    let used = elided(
        ui.painter(),
        rect.left_center(),
        Align2::LEFT_CENTER,
        label_width,
        label,
        font::body(),
        tokens.text_muted,
    );
    if used + 40.0 < label_width && width >= 200.0 {
        ui.painter().text(
            rect.left_center() + vec2(used + 6.0, 0.5),
            Align2::LEFT_CENTER,
            unit(item),
            font::small(),
            tokens.text_faint,
        );
    }
    let size = if column < 50.0 {
        font::label()
    } else {
        font::body()
    };
    for (index, channel) in channels.iter().enumerate() {
        let mut cell = cell(item, channel, unvalidated, peak_limit);
        if item == MeterItem::Clipping && column < 50.0 && channel.rail_hits >= 10_000 {
            cell.text = format!("{}k", grouped(channel.rail_hits / 1000));
        }
        let at = pos2(
            rect.right() - (fit - 1 - index) as f32 * column,
            rect.center().y,
        );
        let color = if cell.warn {
            tokens.warning
        } else {
            tokens.text
        };
        let text = ui
            .painter()
            .text(at, Align2::RIGHT_CENTER, cell.text, size.clone(), color);
        if cell.warn {
            ui.painter()
                .circle_filled(text.left_center() - vec2(6.0, 0.0), 2.0, tokens.warning);
        }
        hint(ui, text, &format!("{}{index}", item.label()), cell.note);
    }
}

pub fn options(ui: &mut Ui, look: &Look, view: &mut Meters) {
    let default = Meters::default();
    let lufs = |value| format!("{} LUFS", number(value, 1));
    let decibels = |value| format!("{} dB", number(value, 1));
    let target = &mut view.target_lufs;
    setting(
        ui,
        look,
        "Loudness target",
        target,
        &default.target_lufs,
        |ui, value| {
            slider(ui, value, Meters::TARGETS, false, lufs);
        },
    );
    let limit = &mut view.peak_limit;
    setting(
        ui,
        look,
        "Peak warning above",
        limit,
        &default.peak_limit,
        |ui, value| {
            slider(ui, value, Meters::PEAK_LIMITS, false, decibels);
        },
    );
    setting(
        ui,
        look,
        "Bars start at",
        &mut view.floor_db,
        &default.floor_db,
        |ui, value| {
            slider(ui, value, Meters::FLOORS, false, decibels);
        },
    );

    section(ui, look, "Readings", "");
    let mut moved = None;
    let hidden = MeterItem::ALL
        .iter()
        .filter(|item| !view.items.contains(item));
    let all: Vec<MeterItem> = view.items.iter().chain(hidden).copied().collect();
    let count = view.items.len();
    for (index, item) in all.into_iter().enumerate() {
        ui.push_id(item.label(), |ui| {
            let size = vec2(ui.available_width(), look.metrics.row - 4.0);
            ui.allocate_ui_with_layout(
                size,
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    let visible = index < count;
                    let mut on = visible;
                    if toggle(ui, look, &mut on, item.label()).clicked() {
                        if on {
                            view.items.push(item);
                        } else {
                            view.items.retain(|other| *other != item);
                        }
                    }
                    if visible {
                        ui.add_space(4.0);
                        ui.spacing_mut().item_spacing.x = 0.0;
                        ui.add_enabled_ui(index + 1 < count, |ui| {
                            if icon_button(ui, look, Icon::Down, "Move down", false).clicked() {
                                moved = Some((index, index + 1));
                            }
                        });
                        ui.add_enabled_ui(index > 0, |ui| {
                            if icon_button(ui, look, Icon::Up, "Move up", false).clicked() {
                                moved = Some((index, index - 1));
                            }
                        });
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        let color = if visible {
                            look.tokens.text
                        } else {
                            look.tokens.text_faint
                        };
                        let text = egui::RichText::new(item.label()).color(color);
                        ui.add(egui::Label::new(text).truncate());
                    });
                },
            );
        });
    }
    if let Some((from, to)) = moved.filter(|(from, to)| from.max(to) < &view.items.len()) {
        view.items.swap(from, to);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clicking_integrated_loudness_requests_reset() {
        let ctx = egui::Context::default();
        let look = crate::widgets::tests::look();
        let values = Values::default();
        let enabled = std::cell::Cell::new(false);
        let mut commands = Vec::new();
        let mut draw = |ui: &mut Ui| {
            loudness(
                ui,
                &look,
                &values,
                -14.0,
                None,
                enabled.get(),
                &mut commands,
            );
        };
        let input = |events| egui::RawInput {
            screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(400.0, 300.0))),
            events,
            ..Default::default()
        };
        let output = ctx.run_ui(input(vec![]), &mut draw);
        let position = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "\u{2013}" => {
                    Some(text.pos + vec2(2.0, 2.0))
                }
                _ => None,
            })
            .unwrap();
        output.drop_without_applying_deltas();
        let button = |pressed| egui::Event::PointerButton {
            pos: position,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        let events = || {
            vec![
                egui::Event::PointerMoved(position),
                button(true),
                button(false),
            ]
        };
        let output = ctx.run_ui(input(events()), &mut draw);
        output.drop_without_applying_deltas();
        enabled.set(true);
        let output = ctx.run_ui(input(vec![]), &mut draw);
        output.drop_without_applying_deltas();
        let output = ctx.run_ui(input(events()), &mut draw);
        assert!(output.shapes.iter().any(|shape| matches!(&shape.shape, egui::Shape::Text(text) if text.galley.text() == "Reset requested")));
        output.drop_without_applying_deltas();
        let key = |key| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        // A pointer click need not give a button keyboard focus. Navigate to it first.
        let output = ctx.run_ui(input(vec![key(egui::Key::Tab)]), &mut draw);
        output.drop_without_applying_deltas();
        let output = ctx.run_ui(input(vec![key(egui::Key::Enter)]), &mut draw);
        output.drop_without_applying_deltas();
        assert_eq!(
            commands,
            vec![
                Command::Action(Action::ResetMeters),
                Command::Action(Action::ResetMeters)
            ]
        );
    }

    #[test]
    fn a_problem_in_the_last_channel_is_named_first() {
        let mut channels = vec![ChannelMeter::default(); 6];
        for channel in &mut channels {
            channel.max_peak_dbfs = f32::NEG_INFINITY;
        }
        let (text, warn) = summary(&channels, -1.0).unwrap();
        assert!(text.contains("silent") && !warn);
        channels[5].max_peak_dbfs = 0.0;
        channels[5].rail_hits = 696;
        let (text, warn) = summary(&channels, -1.0).unwrap();
        assert!(warn);
        assert!(text.contains("channel 6, 0.0 dBFS"), "{text}");
        assert!(text.contains("Full-scale samples: channel 6"), "{text}");
        assert_eq!(
            summary(&channels[..2], -1.0),
            None,
            "two channels are always visible"
        );
    }

    #[test]
    fn channels_keep_their_own_names() {
        assert_eq!([name(0, 1), name(0, 2), name(1, 2)], ["M", "L", "R"]);
        // Also where only two of them fit side by side.
        assert_eq!([name(0, 6), name(1, 6), name(5, 6)], ["1", "2", "6"]);
    }

    #[test]
    fn both_channels_fit_even_in_a_narrow_tile() {
        for width in [112.0, 160.0, 250.0, 600.0] {
            let (column, fit) = columns(width, 2, 0.0);
            assert_eq!(fit, 2, "{width}");
            assert!(width - 2.0 * column >= 34.0, "{width}");
        }
    }

    #[test]
    fn a_partial_reading_still_tells_that_it_is_not_validated() {
        assert_eq!(rated(Reading::Partial(-14.0), false).text, "\u{2212}14.0 *");
        let both = rated(Reading::Partial(-14.0), true);
        assert_eq!(both.text, "\u{2248} \u{2212}14.0 *");
        assert!(both.note.contains("missing") && both.note.contains("not validated"));
        assert_eq!(rated(Reading::Pending, true).text, "\u{2013}");
    }

    #[test]
    fn uncertainty_is_visible() {
        let text = |reading| shown(reading, |value| number(value, 1)).text;
        assert_eq!(text(Reading::Pending), "\u{2013}");
        assert_eq!(text(Reading::Unavailable), "n/a");
        assert_eq!(text(Reading::Valid(-14.0)), "\u{2212}14.0");
        assert_eq!(text(Reading::Provisional(-14.0)), "\u{2248} \u{2212}14.0");
        assert_eq!(text(Reading::Partial(-14.0)), "\u{2212}14.0 *");
        assert_eq!(grouped(1_234_567), "1\u{2009}234\u{2009}567");
        assert_eq!(grouped(12), "12");
    }
}
