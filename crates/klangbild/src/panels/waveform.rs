//! Waveform: peaks and running RMS over time.

use std::f32::consts::SQRT_2;

use eframe::egui::{Align2, Color32, Mesh, Rect, Sense, Shape, Stroke, Ui, pos2, vec2};
use klangbild_core::{Reading, WaveLevel};

use super::{
    PanelCx, Readout, faint, hint,
    history::{
        Age, TimeAxis, layout, longest, name_parts, navigate, ruler, span_setting, tell_forgotten,
    },
    label, notice, pixel_at, pixels, tag,
};
use crate::{
    axis::round_values,
    cursor::{Cursor, Mark, When},
    layout::{PanelId, Side},
    live::Signal,
    settings::{ChannelMode, Choice as _, Vertical, Wave},
    theme::font,
    time::{Gap, Moment, Part},
    wave::WaveColumn,
    widgets::{Look, choose, explained, number, section, setting, slider, toggle},
};

/// How far a lane reaches beyond full scale, so that peaks above it still differ.
const REACH: f32 = 1.2;
/// Lowest level on the logarithmic scale without any gain, in dB below full scale.
const FLOOR: f32 = -60.0;

/// The sources in the picture, oldest first.
pub fn parts<'a>(view: &Wave, signal: &'a Signal, linked: bool) -> Vec<Part<'a>> {
    let axis = TimeAxis::for_panel(view.seconds, signal, linked);
    signal.timeline.parts(&axis.strip(1.0))
}

pub fn mark(view: &Wave, signal: &Signal, linked: bool, cursor: &Cursor) -> Mark {
    let axis = TimeAxis::for_panel(view.seconds, signal, linked);
    let when = |moment| axis.when(&signal.timeline, moment);
    Mark {
        pass: None,
        time: cursor.moment.map(when).unwrap_or_default(),
        hz: None,
    }
}

/// By the same steps as in a spectrogram, but over the samples that the waveform holds. It begins
/// before the first row of a spectrum and ends after the last one. There is no frequency to change.
pub fn step(view: &Wave, signal: &Signal, linked: bool, from: Mark, side: Side) -> Option<Moment> {
    let known = match from.time {
        When::At(position) => Some(position),
        _ => None,
    };
    let towards = match side {
        Side::Left if known.is_some() => -1.0,
        Side::Right if known.is_some() => 1.0,
        _ => 0.0,
    };
    let held = |position, forward| signal.wave.held_from(position, forward);
    let timeline = &signal.timeline;
    let hop = timeline.hop(klangbild_core::Series::Main);
    TimeAxis::for_panel(view.seconds, signal, linked).step(timeline, hop, held, known, towards)
}

/// One trace with a place of its own.
#[derive(Clone, Copy)]
struct Lane {
    rect: Rect,
    /// Which level of a block it shows.
    level: usize,
    /// In the margin, if there are several.
    letter: &'static str,
    name: &'static str,
    color: Color32,
}

/// Turns samples into heights.
#[derive(Clone, Copy)]
struct Scale {
    vertical: Vertical,
    /// The highest value that is possible without any sample above full scale.
    full: f32,
    /// In dB.
    gain: f32,
}

impl Scale {
    /// `mono` says that there is only one channel in the picture.
    fn new(view: &Wave, mono: bool) -> Self {
        Self {
            vertical: view.scale,
            full: match view.channel {
                _ if mono => 1.0,
                ChannelMode::Mid | ChannelMode::Side => SQRT_2,
                _ => 1.0,
            },
            gain: view.gain_db,
        }
    }

    /// Height above or below the middle of a lane, from -1 to 1.
    fn place(self, value: f32) -> f32 {
        let value = value / self.full;
        match self.vertical {
            Vertical::Linear => (value * decibels(self.gain) / REACH).clamp(-1.0, 1.0),
            Vertical::Decibels => {
                let level = level(value) + self.gain;
                let share = (level - FLOOR) / (level_of_reach() - FLOOR);
                share.clamp(0.0, 1.0) * value.signum()
            }
        }
    }

    /// Values to label on a lane, half of which is so many points high.
    fn ticks(self, half: f32) -> Vec<(f32, String)> {
        let signed = |value: f32, text: String| [(value, text.clone()), (-value, text)];
        match self.vertical {
            Vertical::Linear => {
                let top = self.full * REACH / decibels(self.gain);
                let ticks = round_values(-top, top, 2.0 * half, 24.0);
                let digits = ticks.decimals();
                let text = |value: f32| (value, number(value, digits));
                ticks.values.into_iter().map(text).collect()
            }
            Vertical::Decibels => {
                let shift = level(self.full) - self.gain;
                let (low, high) = (FLOOR + shift, level_of_reach() + shift);
                let ticks = round_values(low, high, half, 20.0);
                let digits = ticks.decimals();
                let values = ticks.values.into_iter().filter(|db| *db > low + 1.0);
                let values = values.map(|db| signed(decibels(db), number(db, digits)));
                values.flatten().collect()
            }
        }
    }
}

/// The level of an amplitude in dBFS.
fn level(value: f32) -> f32 {
    20.0 * value.abs().log10()
}

/// The amplitude of a level.
fn decibels(level: f32) -> f32 {
    10f32.powf(level / 20.0)
}

fn level_of_reach() -> f32 {
    level(REACH)
}

/// Rectangles of whole pixels in one shape.
struct Pixels {
    mesh: Mesh,
    plot: Rect,
    scale: f32,
}

impl Pixels {
    /// Fills columns and rows of pixels, counted from the top left of the picture.
    fn fill(&mut self, x: [f32; 2], y: [f32; 2], color: Color32) {
        let at = |x: f32, y: f32| self.plot.min + vec2(x, y) / self.scale;
        let rect = Rect::from_min_max(at(x[0], y[0]), at(x[1], y[1]));
        self.mesh.add_colored_rect(rect, color);
    }
}

fn peak_color(look: &Look, lane: Color32) -> Color32 {
    look.tokens.panel.lerp_to_gamma(lane, 0.5)
}

/// How samples of one channel relate to full scale.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
enum Clip {
    #[default]
    None,
    /// As high as it can be without going over.
    Full,
    /// Only possible for sources with floating point.
    Over,
}

impl Clip {
    /// Of the highest and of the lowest sample.
    fn of(level: &WaveLevel) -> [Self; 2] {
        [level.max, -level.min].map(|peak| match peak {
            _ if peak > 1.0 => Self::Over,
            _ if peak >= 1.0 => Self::Full,
            _ => Self::None,
        })
    }

    /// Height of its mark if there is so much room for it. The two kinds differ without a colour.
    fn height(self, room: f32) -> f32 {
        match self {
            Self::None => 0.0,
            Self::Full => (room / 3.0).round().max(1.0),
            Self::Over => room - 1.0,
        }
    }
}

/// What the marks at the edges of a lane say. Mid and side can be higher than 1 without clipping,
/// so they have none.
fn clips(levels: &[WaveLevel; 4], lane: usize) -> [Clip; 2] {
    match lane {
        0 | 1 => Clip::of(&levels[lane]),
        _ => [Clip::None; 2],
    }
}

/// Which inputs reached full scale, in words. With mid or side that can be either of the two
/// channels behind them, and it is never said about mid or side.
fn inputs_at_full_scale(levels: &[WaveLevel; 4], lanes: &[Lane], mono: bool) -> Vec<String> {
    let [left, right] = [0, 1].map(|input| {
        let is_behind = |lane: &Lane| lane.level == input || lane.level > 1;
        match Clip::of(&levels[input]).into_iter().max() {
            Some(clip) if lanes.iter().any(is_behind) => clip,
            _ => Clip::None,
        }
    });
    let inputs = match (left, right) {
        _ if mono => vec![("Input", left)],
        _ if left == right => vec![("Both inputs", left)],
        _ => vec![("Left input", left), ("Right input", right)],
    };
    let texts = inputs.into_iter().filter_map(|(input, clip)| match clip {
        Clip::None => None,
        Clip::Full => Some(format!("{input} at full scale")),
        Clip::Over => Some(format!("{input} over full scale")),
    });
    texts.collect()
}

/// How a column without a complete trace is drawn.
#[derive(Clone, Copy, PartialEq)]
enum Missing {
    /// Samples were lost, or nobody needed the waveform.
    Lost,
    Unanalysed,
    /// Not here yet, no longer kept, or between two sources.
    Calm,
    /// Only a part of the column, which has a trace.
    Partly,
}

fn missing(column: &WaveColumn) -> Option<Missing> {
    let (lost, unanalysed) = (column.time.has(Gap::Lost), column.time.has(Gap::Unanalysed));
    match column.levels {
        Some(_) => (lost || unanalysed).then_some(Missing::Partly),
        None if lost => Some(Missing::Lost),
        None if unanalysed => Some(Missing::Unanalysed),
        None => column.time.gap().map(|_| Missing::Calm),
    }
}

fn lanes(plot: Rect, view: &Wave, mono: bool, cx: &PanelCx<'_>) -> Vec<Lane> {
    let tokens = cx.look.tokens;
    let single = |level, name| {
        vec![Lane {
            rect: plot,
            level,
            letter: "",
            name,
            color: tokens.accent,
        }]
    };
    match view.channel {
        _ if mono => single(0, "Mono"),
        ChannelMode::Stereo => {
            let (top, bottom) = plot.split_top_bottom_at_fraction(0.5);
            let lane = |rect, level, letter, name, color| Lane {
                rect,
                level,
                letter,
                name,
                color,
            };
            vec![
                lane(top, 0, "L", "Left", tokens.accent),
                lane(bottom, 1, "R", "Right", tokens.trace),
            ]
        }
        ChannelMode::Left => single(0, view.channel.label()),
        ChannelMode::Right => single(1, view.channel.label()),
        ChannelMode::Mid => single(2, view.channel.label()),
        ChannelMode::Side => single(3, view.channel.label()),
    }
}

/// Room at the edges of a lane for the marks of clipping, in points.
fn margin(lane: Rect) -> f32 {
    if lane.height() < 40.0 { 3.0 } else { 7.0 }
}

pub fn show(ui: &mut Ui, rect: Rect, panel: PanelId, view: &mut Wave, cx: &mut PanelCx<'_>) {
    let tokens = cx.look.tokens;
    let (plot, labels, second_scale) = layout(ui, rect, view.labels);
    let linked = cx.link.linked;
    let signal = cx.live.seen(linked);
    let axis = TimeAxis::for_panel(view.seconds, signal, linked);
    let strip = axis.strip(pixels(ui, plot)[0]);
    let columns = signal.wave.columns(&signal.timeline, &strip);
    let parts = signal.timeline.parts(&strip);
    let mono = match parts[..] {
        [] => signal.is_mono(),
        _ => parts.iter().all(|part| part.is_mono),
    };
    let lanes = lanes(plot, view, mono, cx);
    let scale = Scale::new(view, mono);

    for (index, lane) in lanes.iter().enumerate() {
        guides(ui, plot, lane, scale, view.grid, cx);
        if index > 0 {
            let line = Stroke::new(1.0, tokens.hairline);
            ui.painter().hline(plot.x_range(), lane.rect.top(), line);
        }
        if labels {
            label_lane(ui, plot, lane, scale, second_scale, cx);
        }
    }
    draw_missing(ui, plot, &columns, cx);
    for lane in &lanes {
        let trace = draw_lane(ui, plot, lane, scale, view.rms, &columns, cx);
        ui.painter().add(Shape::mesh(trace));
        if !labels && !lane.letter.is_empty() {
            label(ui, &cx.look, lane.rect, Align2::LEFT_BOTTOM, lane.letter);
        }
    }

    if labels {
        ruler(ui, plot, &axis, &parts, cx);
    }
    super::history::local_grid(ui, plot, &axis, cx);
    tell_forgotten(ui, plot, &axis, cx);
    let unanalysed = columns.iter().map(missing);
    let unanalysed: Vec<_> = unanalysed
        .map(|it| it == Some(Missing::Unanalysed))
        .collect();
    let (from, to) = longest(&unanalysed);
    let points = ui.ctx().pixels_per_point();
    let [from, to] = [from, to].map(|x| plot.left() + x as f32 / points);
    if to - from > 80.0 {
        let area = Rect::from_x_y_ranges(from..=to, plot.y_range());
        hint(ui, &cx.look, area, "The waveform was not analysed");
    }
    let name = |mono| view.channel.name(mono);
    name_parts(ui, plot, &axis, name, &parts, labels, cx);
    if view.channel == ChannelMode::Stereo && !mono {
        // Both lanes show the only channel there.
        for part in parts.iter().filter(|part| part.is_mono) {
            let [from, to] = [part.from, part.to].map(|at| axis.x(plot, at));
            let place = Rect::from_x_y_ranges(from..=to, plot.y_range());
            if place.width() >= 56.0 {
                let at = place.min + vec2(6.0, 6.0);
                let name = Readout::new("Mono");
                tag(ui, &cx.look, at, Align2::LEFT_TOP, &name, place);
            }
        }
    }

    let stopped = notice(ui, plot, cx);
    let response = ui.interact(plot, ui.scope_id().with("plot"), Sense::hover());
    if stopped {
        return;
    }
    navigate(ui, plot, panel, view.seconds, &axis, &response, cx);
    // From here on the pointer is a pixel, and points at what that shows.
    let pointer = cx.link.pointer(ui, &response);
    let pointer = pointer.map(|at| (at, pixel_at(ui, plot, at)[0]));
    let timeline = &cx.live.seen(cx.link.linked).timeline;
    let mut position = pointer.and_then(|(_, x)| {
        let time = columns[x].time;
        timeline.position_in(&strip, x, time)
    });
    if pointer.is_some() {
        let moment = position.and_then(|position| timeline.moment(position));
        cx.link.point(panel, moment, None);
    }
    // The column comes from the moment itself. On screen it could look like the next one.
    let marked = match cx.link.mark.time {
        When::At(position) => strip.column(position).map(|x| (position, x)),
        _ => None,
    };
    let read_mark = marked.filter(|_| view.readout || cx.link.is_steered(panel));
    let line = Stroke::new(1.0, tokens.text.gamma_multiply(0.35));
    let centre = |x: usize| plot.left() + (x as f32 + 0.5) / points;
    let (x, y) = match (pointer, read_mark) {
        (Some((at, x)), _) => (x, at.y),
        (None, Some((moment, x))) => {
            position = Some(moment);
            (x, plot.center().y)
        }
        _ => {
            // The cursor is somewhere else.
            if let Some((_, x)) = marked {
                ui.painter().vline(centre(x), plot.y_range(), line);
            }
            cx.link.caption(ui, &cx.look, plot, Align2::RIGHT_TOP);
            return;
        }
    };
    if !view.readout && pointer.is_some() {
        return;
    }
    ui.painter().vline(centre(x), plot.y_range(), line);
    let timeline = &cx.live.seen(cx.link.linked).timeline;
    let mono = position.and_then(|at| timeline.is_mono_at(at));
    let mut readout = read(&columns[x], &lanes, mono, timeline.sample_rate());
    if let Some(age) = position.and_then(|at| Age::new(cx.live, cx.link.linked, at)) {
        readout.add(format!("Cursor {}", age.text()));
    }
    cx.link.reading = Some(readout.spoken());
    let left = centre(x) > plot.center().x;
    let (anchor, offset) = if left {
        (Align2::RIGHT_BOTTOM, -8.0)
    } else {
        (Align2::LEFT_BOTTOM, 8.0)
    };
    let at = pos2(centre(x) + offset, y - 8.0);
    tag(ui, &cx.look, at, anchor, &readout, plot);
}

/// What a column shows, in words. `mono` is about the source there.
fn read(column: &WaveColumn, lanes: &[Lane], mono: Option<bool>, rate: u32) -> Readout {
    let Some(levels) = &column.levels else {
        let gap = column.time.gap();
        return Readout::new(gap.map_or("no data", Gap::text));
    };
    // The only channel there is the first input, whichever one was chosen.
    let one = [Lane {
        name: "Mono",
        level: 0,
        ..lanes[0]
    }];
    let lanes = if mono == Some(true) { &one[..] } else { lanes };
    let mut readout = Readout::default();
    for lane in lanes {
        let shown = &levels[lane.level];
        let peak = number(level(shown.max.max(-shown.min)), 1);
        let rms = match shown.rms_dbfs {
            Reading::Valid(rms) | Reading::Provisional(rms) | Reading::Partial(rms) => {
                format!("RMS {} dBFS", number(rms, 1))
            }
            _ => "RMS not ready".to_owned(),
        };
        readout.add(format!("{} peak {peak} dBFS", lane.name));
        readout.detail(rms);
        let [first, last] =
            column.peak_frames[lane.level].map(|frame| u128::from(frame) * 1_000_000);
        let rate = u128::from(rate.max(1));
        // Round the endpoints outwards, not to the nearest number on either side.
        let seconds = |us: u128| format!("{}.{:06}", us / 1_000_000, us % 1_000_000);
        let (first, last) = (seconds(first / rate), seconds(last.div_ceil(rate)));
        let name = if lanes.len() == 1 {
            "Peak window".to_owned()
        } else {
            format!("{} peak window", lane.name)
        };
        readout.add(format!("{name} {first} to {last} s from source start"));
    }
    for text in inputs_at_full_scale(levels, lanes, mono == Some(true)) {
        readout.note(text);
    }
    if column.time.has(Gap::Lost) {
        readout.note("beside a gap with input loss");
    } else if column.time.has(Gap::Unanalysed) {
        readout.note("some not analysed");
    }
    readout
}

/// Lines behind a trace: silence and full scale, and the labelled values if there is a grid.
fn guides(ui: &Ui, plot: Rect, lane: &Lane, scale: Scale, grid: bool, cx: &PanelCx<'_>) {
    let tokens = cx.look.tokens;
    let half = lane.rect.height() / 2.0 - margin(lane.rect);
    let line = |value: f32, color: Color32| {
        let y = lane.rect.center().y - scale.place(value) * half;
        ui.painter()
            .hline(plot.x_range(), y, Stroke::new(1.0, color));
    };
    if half < 8.0 {
        return;
    }
    if grid {
        for (value, _) in scale.ticks(half) {
            line(value, tokens.grid);
        }
    }
    line(0.0, tokens.grid);
    for value in [scale.full, -scale.full] {
        if scale.place(value).abs() < 1.0 {
            line(value, tokens.hairline);
        }
    }
}

/// Letter and scale in the margins of the picture. A linear scale has levels to its right.
fn label_lane(
    ui: &Ui,
    plot: Rect,
    lane: &Lane,
    scale: Scale,
    second_scale: bool,
    cx: &PanelCx<'_>,
) {
    let half = lane.rect.height() / 2.0 - margin(lane.rect);
    let y = |value: f32| lane.rect.center().y - scale.place(value) * half;
    let color = cx.look.tokens.text_faint;
    let text = |x: f32, y: f32, anchor: Align2, text: String| {
        if y > lane.rect.top() + 5.0 && y < lane.rect.bottom() - 5.0 {
            ui.painter()
                .text(pos2(x, y), anchor, text, font::small(), color);
        }
    };
    for (value, name) in scale.ticks(half) {
        text(plot.left() - 7.0, y(value), Align2::RIGHT_CENTER, name);
    }
    if !lane.letter.is_empty() {
        let at = pos2(plot.left() - 34.0, lane.rect.center().y);
        ui.painter().text(
            at,
            Align2::LEFT_CENTER,
            lane.letter,
            font::strong(),
            lane.color,
        );
    }
    if !second_scale || scale.vertical != Vertical::Linear {
        return;
    }
    for sign in [1.0, -1.0] {
        let mut last = f32::INFINITY;
        for db in [0.0, -6.0, -12.0, -20.0, -30.0, -40.0, -50.0, -60.0] {
            let place = scale.place(decibels(db));
            // Away from its neighbour and from the middle, and not where all is cut off.
            if place < 1.0 && (last - place) * half >= 14.0 && place * half >= 7.0 {
                let at = y(sign * decibels(db));
                let name = number(db, 0);
                text(plot.right() + 9.0, at, Align2::LEFT_CENTER, name);
                last = place;
            }
        }
    }
}

/// Peaks, the running RMS inside them, and marks where samples reach full scale.
pub(super) fn comparison(
    ui: &Ui,
    plot: Rect,
    view: &Wave,
    current: &[WaveColumn],
    previous: Option<&[WaveColumn]>,
    cx: &PanelCx<'_>,
) {
    let mono = cx.live.view().is_mono();
    let scale = Scale::new(view, mono);
    let lanes = lanes(plot, view, mono, cx);
    let points = ui.ctx().pixels_per_point();
    let px = |x: usize| plot.left() + (x as f32 + 0.5) / points;
    for lane in &lanes {
        guides(ui, plot, lane, scale, view.grid, cx);
        let mesh = draw_lane(ui, plot, lane, scale, false, current, cx);
        ui.painter().add(Shape::mesh(mesh));
        let Some(previous) = previous else { continue };
        let half = lane.rect.height() / 2.0 - margin(lane.rect);
        if half <= 0.0 {
            continue;
        }
        let y = |v| lane.rect.center().y - scale.place(v) * half;
        for high in [false, true] {
            let trace = previous
                .iter()
                .enumerate()
                .filter_map(|(x, col)| {
                    let level = col.levels?[lane.level];
                    Some(pos2(px(x), y(if high { level.max } else { level.min })))
                })
                .collect::<Vec<_>>();
            if trace.len() > 1 {
                ui.painter()
                    .add(Shape::line(trace, Stroke::new(1.0, cx.look.tokens.text)));
            }
        }
    }
}

fn draw_lane(
    ui: &Ui,
    plot: Rect,
    lane: &Lane,
    scale: Scale,
    has_rms: bool,
    columns: &[WaveColumn],
    cx: &PanelCx<'_>,
) -> Mesh {
    let points = ui.ctx().pixels_per_point();
    let row = |y: f32| ((y - plot.top()) * points).round();
    let (top, bottom) = (row(lane.rect.top()), row(lane.rect.bottom()));
    let edge = (margin(lane.rect) * points).round();
    let middle = ((top + bottom) / 2.0).floor() + 0.5;
    let half = ((bottom - top) / 2.0 - edge).max(0.5);
    let y = |value: f32| middle - scale.place(value) * half;
    let mut pixels = Pixels {
        mesh: Mesh::default(),
        plot,
        scale: points,
    };
    let tokens = cx.look.tokens;
    let peaks = peak_color(&cx.look, lane.color);
    // Whole pixels, so that nothing gets too faint to see.
    let bar = |high: f32, low: f32| [y(high).floor(), y(low).ceil().max(y(high).floor() + 1.0)];
    for (x, column) in columns.iter().enumerate() {
        let Some(levels) = &column.levels else {
            continue;
        };
        let x = [x as f32, x as f32 + 1.0];
        let shown = &levels[lane.level];
        pixels.fill(x, bar(shown.max, shown.min), peaks);
        let Reading::Valid(rms) = shown.rms_dbfs else {
            continue;
        };
        let rms = decibels(rms);
        if !has_rms || rms == 0.0 {
            continue;
        }
        let (high, low) = (shown.max.min(rms), shown.min.max(-rms));
        if high >= low {
            pixels.fill(x, bar(high, low), lane.color);
        }
        // It lags behind, so it can be outside after a loud passage.
        for value in [rms, -rms] {
            if !(shown.min..=shown.max).contains(&value) {
                let y = y(value).floor();
                pixels.fill(x, [y, y + 1.0], peaks);
            }
        }
    }
    // Marks have a place of their own beside the trace, and a height for each kind.
    let clips = columns.iter().map(|column| {
        let levels = column.levels.as_ref();
        levels.map_or([Clip::None; 2], |levels| clips(levels, lane.level))
    });
    let clips: Vec<_> = clips.collect();
    let wide = (3.0 * points).round();
    for side in 0..2 {
        for (from, to) in stretches(&clips, |clip| clip[side] != Clip::None) {
            let kind = clips[from..to].iter().map(|clip| clip[side]).max();
            let height = kind.unwrap_or_default().height(edge);
            // A single sample must be visible.
            let more = ((wide - (to - from) as f32) / 2.0).max(0.0).round();
            let left = (from as f32 - more).max(0.0);
            let right = (to as f32 + more).min(columns.len() as f32);
            let y = match side {
                0 => [top, top + height],
                _ => [bottom - height, bottom],
            };
            pixels.fill([left, right], y, tokens.warning);
        }
    }
    pixels.mesh
}

/// Where neighbours that share something begin and end.
fn stretches<T: PartialEq>(items: &[T], wanted: impl Fn(&T) -> bool) -> Vec<(usize, usize)> {
    let mut found: Vec<(usize, usize)> = Vec::new();
    for (index, item) in items.iter().enumerate().filter(|(_, item)| wanted(item)) {
        match found.last_mut() {
            Some((from, to)) if *to == index && items[*from] == *item => *to = index + 1,
            _ => found.push((index, index + 1)),
        }
    }
    found
}

/// Marks time without a trace like the spectrogram does: lines rise where samples were lost, the
/// same ones are broken where nothing was analysed, and what is still to come is just calm.
fn draw_missing(ui: &Ui, plot: Rect, columns: &[WaveColumn], cx: &PanelCx<'_>) {
    let points = ui.ctx().pixels_per_point();
    let color = cx.look.tokens.text_faint.gamma_multiply(0.35);
    let kinds: Vec<_> = columns.iter().map(missing).collect();
    let mut flat = Pixels {
        mesh: Mesh::default(),
        plot,
        scale: points,
    };
    let height = (plot.height() * points).round();
    for (from, to) in stretches(&kinds, Option::is_some) {
        let x = [from as f32, to as f32];
        let width = (to - from) as f32 / points;
        match kinds[from] {
            Some(Missing::Lost | Missing::Unanalysed) if width >= 9.0 => {
                let x = x.map(|x| plot.left() + x / points);
                let area = Rect::from_x_y_ranges(x[0]..=x[1], plot.y_range());
                let broken = kinds[from] == Some(Missing::Unanalysed);
                let clip = area.intersect(ui.clip_rect());
                let lines = Shape::mesh(diagonals(area, broken, color));
                ui.painter().with_clip_rect(clip).add(lines);
            }
            Some(Missing::Calm) => flat.fill(x, [0.0, height], color.gamma_multiply(0.5)),
            // Too narrow for lines.
            _ => flat.fill(x, [0.0, height], color),
        }
    }
    ui.painter().add(Shape::mesh(flat.mesh));
}

/// Thin lines that rise to the right across an area, in one shape.
fn diagonals(area: Rect, broken: bool, color: Color32) -> Mesh {
    const SPACING: f32 = 9.0;
    let mut mesh = Mesh::default();
    let mut line = |sum: f32, top: f32, bottom: f32| {
        let base = mesh.vertices.len() as u32;
        for (y, aside) in [(top, 0.0), (top, 1.4), (bottom, 1.4), (bottom, 0.0)] {
            mesh.colored_vertex(pos2(sum - y + aside, y), color);
        }
        mesh.add_triangle(base, base + 1, base + 2);
        mesh.add_triangle(base, base + 2, base + 3);
    };
    // They stay in place while the area changes.
    let spacing = if broken { 2.0 * SPACING } else { SPACING };
    let mut sum = ((area.left() + area.top()) / spacing).floor() * spacing;
    while sum < area.right() + area.bottom() {
        let from = area.top().max(sum - area.right());
        let to = area.bottom().min(sum - area.left());
        if !broken && from < to {
            line(sum, from, to);
        }
        let mut dash = (from / SPACING).floor() * SPACING;
        while broken && dash < to {
            let (top, bottom) = (dash.max(from), (dash + SPACING / 2.0).min(to));
            if top < bottom {
                line(sum, top, bottom);
            }
            dash += SPACING;
        }
        sum += spacing;
    }
    mesh
}

/// Explains the picture with a piece of each thing in it.
pub fn legend(ui: &mut Ui, look: &Look) {
    let tokens = look.tokens;
    let accent = tokens.accent;
    section(ui, look, "What it shows", "");
    let mark = |clip: Clip| (clip.height(7.0), tokens.warning);
    for ((height, color), text) in [
        ((9.0, peak_color(look, accent)), "Lowest and highest sample"),
        ((9.0, accent), "Level of the last 300 ms (RMS)"),
        (mark(Clip::Full), "A sample at full scale"),
        (mark(Clip::Over), "A sample above full scale"),
    ] {
        explained(ui, look, 14.0, text, |ui, place| {
            let piece = Rect::from_center_size(place.center(), vec2(12.0, height));
            ui.painter().rect_filled(piece, 0.0, color);
        });
    }
    // A menu would spread the words over the whole line.
    ui.horizontal_wrapped(|ui| {
        faint(
            ui,
            look,
            "Mid and side have no marks. Their reading names an input that is too high.",
        );
        faint(ui, look, "The peak window bounds a peak in the source; the cursor is a separate time. The exact sample within a block is not kept.");
    });
    ui.add_space(6.0);
}

pub fn options(ui: &mut Ui, panel: PanelId, view: &mut Wave, cx: &mut PanelCx<'_>) {
    let look = cx.look;
    let default = Wave::default();
    let vertical = &mut view.scale;
    setting(
        ui,
        &look,
        "Vertical scale",
        vertical,
        &default.scale,
        |ui, value| {
            choose(ui, &look, value);
        },
    );
    let gain = &mut view.gain_db;
    setting(ui, &look, "Gain", gain, &default.gain_db, |ui, value| {
        slider(ui, value, Wave::GAIN, false, |value| {
            format!("{} dB", number(value, 1))
        });
    });
    span_setting(ui, panel, view.seconds, default.seconds, cx);
    for (label, value, default) in [
        ("Running RMS, 300 ms", &mut view.rms, default.rms),
        ("Grid", &mut view.grid, default.grid),
        ("Axis labels", &mut view.labels, default.labels),
        ("Readout at pointer", &mut view.readout, default.readout),
    ] {
        setting(ui, &look, label, value, &default, |ui, value| {
            toggle(ui, &look, value, label);
        });
    }
}
