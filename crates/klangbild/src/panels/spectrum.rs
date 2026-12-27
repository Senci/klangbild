//! Spectrogram and Mel view.

use std::sync::Arc;

use eframe::egui::{
    Align2, Color32, Mesh, Pos2, Rect, Response, Sense, Shape, Stroke, Ui, emath::GuiRounding as _,
    pos2, vec2,
};
use klangbild_core::MEL_BANDS;

use super::{Kinds, PanelCx, faint, hint, label, name_channel, notice, pixel_at, pixels, tag};
use crate::{
    axis::{FrequencyAxis, hz_to_mel, mel_range, round_values, stft_bin},
    command::Command,
    cursor::{Cursor, Mark, When},
    layout::{PanelId, Side},
    live::{STORED_DB, Signal},
    render::{HistoryPaint, HistoryView, palette_row, premultiplied},
    settings::{ChannelMode, Choice as _, FFT_SIZES, Palette, SPAN_RANGE, Spectrum},
    theme::{self, font},
    time::{Moment, Part, Place, Strip},
    widgets::{
        choose, elided, hertz, hertz_short, number, section, segmented, setting, slider, toggle,
    },
};

/// Where time and frequency lie in a picture.
struct Projection {
    axis: FrequencyAxis,
    /// Right edge and width in whole samples, on the axis of the timeline.
    edge: f64,
    span: f64,
}

impl Projection {
    fn new(view: &Spectrum, mel: bool, signal: &Signal) -> Self {
        let rate = signal.sample_rate();
        let nyquist = rate as f32 / 2.0;
        let (min, max) = if mel {
            let (low, high) = mel_range(rate);
            let (low, high) = (crate::axis::mel_to_hz(low), crate::axis::mel_to_hz(high));
            (view.min_hz.max(low), view.max_hz.min(high))
        } else {
            (view.min_hz, view.max_hz.min(nyquist))
        };
        let min = min.min(max * 0.6);
        Self {
            axis: if mel {
                FrequencyAxis::Mel { min, max }
            } else {
                FrequencyAxis::new(view.scale, min, max)
            },
            edge: signal.edge,
            span: (f64::from(view.seconds) * f64::from(rate)).round(),
        }
    }

    /// What the shader needs to draw this, without its colours.
    fn picture(&self, view: &Spectrum, size: [f32; 2], bins: usize, rate: u32) -> HistoryView {
        let (axis, bin_scale, bin_offset) = mapping(self.axis, bins, rate);
        let (stored_low, stored_high) = STORED_DB;
        let decibels = (stored_high - stored_low) / 65_535.0;
        let range = view.max_db - view.min_db;
        HistoryView {
            size,
            axis,
            bin_scale,
            bin_offset,
            level_scale: decibels / range,
            level_offset: (stored_low - view.min_db) / range,
            logarithmic: u32::from(matches!(self.axis, FrequencyAxis::Log { .. })),
            palette: 0,
            _padding: [0.0; 2],
            gap: [0.0; 4],
        }
    }

    /// Whether a picture of this shows a position, however wide it is.
    fn holds(&self, position: f64) -> bool {
        self.strip(1.0).column(position).is_some()
    }

    fn x(&self, plot: Rect, position: f64) -> f32 {
        plot.right() - ((self.edge - position) / self.span) as f32 * plot.width()
    }

    /// The columns of a picture that is so many pixels wide.
    fn strip(&self, width: f32) -> Strip {
        Strip::new(self.edge, self.span, width as usize)
    }

    fn y(&self, plot: Rect, hz: f32) -> f32 {
        plot.bottom() - self.axis.position(hz) * plot.height()
    }

    fn hz(&self, plot: Rect, y: f32) -> f32 {
        self.axis.hz((plot.bottom() - y) / plot.height())
    }
}

/// The sources in the picture, oldest first.
pub fn parts<'a>(view: &Spectrum, mel: bool, signal: &'a Signal) -> Vec<Part<'a>> {
    let projection = Projection::new(view, mel, signal);
    signal.timeline.parts(&projection.strip(1.0))
}

pub fn mark(view: &Spectrum, mel: bool, signal: &Signal, cursor: &Cursor) -> Mark {
    let projection = Projection::new(view, mel, signal);
    let start = projection.edge - projection.span;
    let time = cursor
        .moment
        .map(|moment| match signal.timeline.find(moment) {
            Place::At(position) if projection.holds(position) => When::At(position),
            Place::At(position) if position < start => When::Absent("Cursor is earlier"),
            Place::At(_) | Place::Later => When::Absent("Cursor is later"),
            Place::Earlier => When::Absent("Cursor is earlier"),
        });
    let unit = |hz: f32| projection.axis.position(hz);
    // A range that is only partly on screen is cut off at the edge.
    let hz = cursor
        .hz
        .filter(|[low, high]| unit(*high) >= 0.0 && unit(*low) <= 1.0);
    let (bottom, top) = (projection.axis.hz(0.0), projection.axis.hz(1.0));
    Mark {
        time: time.unwrap_or_default(),
        hz: hz.map(|range| range.map(|hz| hz.clamp(bottom, top))),
    }
}

/// One hundredth of the picture, but never less than one row. Time without rows is stepped over.
pub fn step(
    view: &Spectrum,
    mel: bool,
    signal: &Signal,
    from: Mark,
    side: Side,
) -> (Option<Moment>, Option<[f32; 2]>) {
    let projection = Projection::new(view, mel, signal);
    let timeline = &signal.timeline;
    let known = match from.time {
        When::At(position) => Some(position),
        _ => None,
    };
    let is_set = known.is_some() || from.hz.is_some();
    let (towards, up) = match side {
        Side::Left => (-1.0, 0.0),
        Side::Right => (1.0, 0.0),
        Side::Above => (0.0, 1.0),
        Side::Below => (0.0, -1.0),
    };
    // The first step only brings the cursor to the middle.
    let (towards, up) = if is_set { (towards, up) } else { (0.0, 0.0) };

    let first = (projection.edge - projection.span).max(timeline.oldest() as f64);
    let start = known.unwrap_or((first + projection.edge) / 2.0);
    let far = (projection.span / 100.0).max(timeline.hop());
    let shown = |row: &f64| *row >= first && projection.holds(*row);
    let row = |forward| {
        let row = timeline.row_from(start + towards * far, forward);
        row.filter(shown)
    };
    // The last row on screen in a direction, for a step that is too long for what is left.
    let last = |forward: bool| {
        let (edge, back) = if forward {
            (projection.edge - 1.0, -timeline.hop())
        } else {
            (first, timeline.hop())
        };
        let nearest = timeline.row_from(edge, !forward)?;
        // The nearest one can be just outside.
        let row = Some(nearest).filter(shown);
        let row = row.or_else(|| timeline.row_from(nearest + back, !forward));
        row.filter(|row| shown(row) && (*row > start) == forward)
    };
    let found = if known.is_some() && towards == 0.0 {
        None
    } else if towards != 0.0 {
        row(towards > 0.0).or_else(|| last(towards > 0.0))
    } else {
        row(false).or_else(|| row(true))
    };
    let moment = timeline.moment(found.unwrap_or(start));

    let unit = from.hz.map_or(0.5, |[low, high]| {
        let axis = projection.axis;
        (axis.position(low) + axis.position(high)) / 2.0
    });
    let hz = projection.axis.hz((unit + up * 0.01).clamp(0.0, 1.0));
    (moment, Some([hz, hz]))
}

pub fn show(
    ui: &mut Ui,
    rect: Rect,
    panel: PanelId,
    view: &mut Spectrum,
    mel: bool,
    cx: &mut PanelCx<'_>,
) {
    let tokens = cx.look.tokens;
    let labels = view.labels && rect.width() > 240.0 && rect.height() > 110.0;
    let scale_bar = labels && rect.width() > 420.0;
    let mut plot = rect;
    if labels {
        plot.min += vec2(38.0, 6.0);
        plot.max -= vec2(if scale_bar { 48.0 } else { 6.0 }, 20.0);
    }
    // The GPU draws whole pixels, so everything on top of the picture has to start there as well.
    let scale = ui.ctx().pixels_per_point();
    let plot = plot.round_to_pixels(scale);

    let rate = cx.live.seen(cx.link.linked).sample_rate();
    let projection = Projection::new(view, mel, cx.live.seen(cx.link.linked));
    let axis = projection.axis;
    let palette = view.palette.unwrap_or(cx.settings.appearance.palette);

    let shown = view.channel.projection();
    let ring = cx.live.seen(cx.link.linked).ring(shown, mel);
    let (bins, total, refused) = {
        let ring = ring.lock().expect("never poisoned");
        (ring.bins(), ring.total(), ring.refused.contains(&panel))
    };
    let size = pixels(ui, plot);
    let range = view.max_db - view.min_db;
    let uniforms = HistoryView {
        palette: palette_row(palette, cx.theme),
        gap: premultiplied(tokens.text_faint.gamma_multiply(0.35)),
        ..projection.picture(view, size, bins, rate)
    };
    let strip = projection.strip(size[0]);
    let (columns, missing) = cx.live.seen(cx.link.linked).columns(shown, &strip);
    let paint = HistoryPaint {
        panel,
        ring: Arc::clone(ring),
        total,
        columns: columns.clone(),
        view: uniforms,
        refused,
        window: (ui.ctx().clone(), ui.ctx().viewport_id()),
    };
    ui.painter().add(paint.callback(plot));

    let parts = cx.live.seen(cx.link.linked).timeline.parts(&strip);
    let y = |hz: f32| projection.y(plot, hz);
    let spacing = 26.0 / plot.height();
    let ticks = axis.ticks(spacing);
    if view.grid {
        for hz in &ticks {
            let line = Stroke::new(1.0, tokens.text.gamma_multiply(0.13));
            ui.painter().hline(plot.x_range(), y(*hz), line);
        }
    }
    if labels {
        for hz in &ticks {
            let at = pos2(plot.left() - 7.0, y(*hz));
            if at.y > plot.top() + 5.0 && at.y < plot.bottom() - 3.0 {
                let text = hertz_short(*hz);
                let color = tokens.text_faint;
                ui.painter()
                    .text(at, Align2::RIGHT_CENTER, text, font::small(), color);
            }
        }
        // Before the current source started, nobody knows how long ago something was.
        let linked = cx.link.linked;
        let signal = cx.live.seen(linked);
        let rate = f64::from(rate);
        let newest = cx.live.newest_edge(linked);
        let times = Times {
            back: ((newest - projection.edge) / rate) as f32,
            seconds: (projection.span / rate) as f32,
            known: ((newest - signal.timeline.era_start()) / rate) as f32,
            newest: if cx.live.holds(linked) {
                "frozen"
            } else if signal.is_running() {
                "now"
            } else {
                "end"
            },
        };
        let taken = time_labels(ui, plot, &times, tokens.text_faint);
        // Before that there are only names.
        for (index, part) in parts.iter().enumerate().filter(|(_, it)| !it.is_newest) {
            let x = (projection.x(plot, part.to) - 6.0).min(taken - 8.0);
            // Before the first one is nothing that could need the room.
            let from = match index {
                0 => plot.left(),
                _ => projection.x(plot, part.from),
            };
            let room = x - from;
            if part.name.is_empty() || room < 40.0 {
                continue;
            }
            elided(
                ui.painter(),
                pos2(x, plot.bottom() + 11.0),
                Align2::RIGHT_CENTER,
                room.min(160.0),
                part.name,
                font::small(),
                tokens.text_faint,
            );
        }
    }
    if scale_bar {
        let bar = Rect::from_min_max(
            pos2(plot.right() + 9.0, plot.top()),
            pos2(plot.right() + 13.0, plot.bottom()),
        );
        ui.painter().add(gradient(bar, palette, cx.theme, true));
        let levels = round_values(view.min_db, view.max_db, plot.height(), 34.0);
        let decimals = levels.decimals();
        for level in levels.values {
            let y = plot.bottom() - (level - view.min_db) / range * plot.height();
            let y = y.clamp(plot.top() + 5.0, plot.bottom() - 5.0);
            let at = pos2(bar.right() + 6.0, y);
            let color = tokens.text_faint;
            ui.painter().text(
                at,
                Align2::LEFT_CENTER,
                number(level, decimals),
                font::small(),
                color,
            );
        }
    }

    let timeline = &cx.live.seen(cx.link.linked).timeline;
    if let Some(end) = timeline.forgotten() {
        // It would look as if nothing had been there.
        let room = projection.x(plot, end) - plot.left() - 16.0;
        let kept = (projection.edge - end) / f64::from(rate);
        if room > 60.0 {
            elided(
                ui.painter(),
                pos2(plot.left() + 8.0 + room / 2.0, plot.center().y),
                Align2::CENTER_CENTER,
                room,
                &format!("Only {} s are kept", number(kept as f32, 1)),
                font::small(),
                tokens.text_faint,
            );
        }
    }

    let (from, to) = longest(&missing);
    let mono = timeline.is_mono_at(strip.centre((from + to) / 2));
    let [from, to] = [from, to].map(|x| plot.left() + x as f32 / scale);
    if refused {
        let text = "The graphics card has no memory for this picture";
        hint(ui, &cx.look, plot, text);
    } else if to - from > 80.0 {
        // The lines there could also be a loss, or a source that delivered nothing.
        let name = match mono {
            Some(true) => "Mono",
            _ => view.channel.label(),
        };
        let text = format!("{name} was not analysed");
        let area = Rect::from_x_y_ranges(from..=to, plot.y_range());
        hint(ui, &cx.look, area, &text);
    }
    name_parts(ui, plot, &projection, view.channel, &parts, labels, cx);

    let stopped = notice(ui, plot, cx);
    let response = ui.interact(plot, ui.scope_id().with("plot"), Sense::hover());
    if stopped {
        return;
    }
    navigate(ui, plot, panel, view.seconds, &projection, &response, cx);
    // From here on the pointer is a pixel, and points at what that shows.
    let pointer = cx.link.pointer(ui, &response);
    let pointer = pointer.map(|at| pixel_at(ui, plot, at));
    let centre =
        |[x, y]: [usize; 2]| plot.min + (vec2(x as f32, y as f32) + vec2(0.5, 0.5)) / scale;
    let timeline = &cx.live.seen(cx.link.linked).timeline;
    let mut position = pointer.and_then(|[x, _]| timeline.position_in(&strip, x, columns[x]));
    if let Some(pixel) = pointer {
        let moment = position.and_then(|position| timeline.moment(position));
        let hz = projection.hz(plot, centre(pixel).y);
        cx.link.point(panel, moment, Some([hz, hz]));
    }
    let mark = cx.link.mark;
    // The column comes from the moment itself. On screen it could look like the next one.
    let marked = match mark.time {
        When::At(position) => strip.column(position).map(|x| (position, x)),
        _ => None,
    };
    let steered = match (marked, mark.hz) {
        (Some((moment, x)), Some([hz, _])) if cx.link.is_steered(panel) && pointer.is_none() => {
            position = Some(moment);
            let pixel = [x, pixel_at(ui, plot, pos2(plot.left(), y(hz)))[1]];
            Some((pos2(centre(pixel).x, y(hz)), pixel))
        }
        _ => None,
    };
    let line = Stroke::new(1.0, tokens.text.gamma_multiply(0.35));
    let hovered = pointer.map(|pixel| (centre(pixel), pixel));
    let Some((at, pixel)) = hovered.or(steered) else {
        // The cursor is somewhere else.
        if let Some((_, x)) = marked {
            ui.painter().vline(centre([x, 0]).x, plot.y_range(), line);
        }
        if let Some([low, high]) = mark.hz {
            ui.painter().hline(plot.x_range(), y(low), line);
            if high > low {
                ui.painter().hline(plot.x_range(), y(high), line);
            }
        }
        cx.link.caption(ui, &cx.look, plot, Align2::RIGHT_TOP);
        return;
    };
    if !view.readout && pointer.is_some() {
        return;
    }
    ui.painter().hline(plot.x_range(), at.y, line);
    ui.painter().vline(at.x, plot.y_range(), line);
    let hz = projection.hz(plot, at.y);
    let signal = cx.live.seen(cx.link.linked);
    let newest = cx.live.newest_edge(cx.link.linked);
    let timeline = &signal.timeline;
    // On a border the level is of neither source, so there is no time to go with it either.
    let position = position.filter(|_| !columns[pixel[0]].is_border());
    let when = match position.map(|position| (timeline.age(position, newest), position)) {
        Some((Some(age), _)) => format!("   {} s", number(-age as f32, 2)),
        Some((None, position)) => match timeline.earlier_source(position) {
            Some("") => "   earlier source".to_owned(),
            Some(name) => format!("   from {name}"),
            None => String::new(),
        },
        None => String::new(),
    };
    let ring = signal.ring(shown, mel).lock().expect("never poisoned");
    let peak = uniforms.read(&ring, &columns, pixel);
    drop(ring);
    let level = peak.text(if mel { "dB in band" } else { "dBFS" });
    // The channel at that moment, which can be of another source than the newest one. A border is
    // of none.
    let mono = position.and_then(|at| timeline.is_mono_at(at));
    let channel = mono.and_then(|mono| view.channel.name(mono));
    let channel = channel.map(|name| format!("{name}   "));
    let channel = channel.unwrap_or_default();
    let text = format!("{channel}{}   {level}{when}", hertz(hz));
    cx.link.reading = Some(text.clone());
    let left = at.x > plot.center().x;
    let anchor = if left {
        Align2::RIGHT_BOTTOM
    } else {
        Align2::LEFT_BOTTOM
    };
    let offset = vec2(if left { -8.0 } else { 8.0 }, -8.0);
    tag(ui, &cx.look, at + offset, anchor, &text, plot);
}

/// Says in the picture which part of it is from which channel and source, as far as nothing else
/// does.
fn name_parts(
    ui: &Ui,
    plot: Rect,
    projection: &Projection,
    channel: ChannelMode,
    parts: &[Part<'_>],
    ruler: bool,
    cx: &PanelCx<'_>,
) {
    let area = |part: &Part<'_>| {
        let [from, to] = [part.from, part.to].map(|at| projection.x(plot, at));
        Rect::from_x_y_ranges(from.max(plot.left())..=to.min(plot.right()), plot.y_range())
    };
    // Neighbours of the same kind need one name only.
    let mut kinds: Vec<(Rect, bool)> = Vec::new();
    for part in parts {
        match kinds.last_mut() {
            Some((place, mono)) if *mono == part.is_mono => *place = place.union(area(part)),
            _ => kinds.push((area(part), part.is_mono)),
        }
    }
    if let [(_, mono)] = kinds[..] {
        name_channel(ui, plot, channel.name(mono), cx);
    } else if kinds.is_empty() {
        let mono = cx.live.seen(cx.link.linked).is_mono();
        name_channel(ui, plot, channel.name(mono), cx);
    } else {
        let fits = |(place, _): &(Rect, bool)| place.width() >= 56.0;
        if cx.titled || kinds.iter().all(fits) {
            for (place, mono) in kinds.iter().filter(|it| fits(it)) {
                if let Some(name) = channel.name(*mono) {
                    let at = place.min + vec2(6.0, 6.0);
                    tag(ui, &cx.look, at, Align2::LEFT_TOP, name, *place);
                }
            }
        } else {
            let both = Kinds {
                stereo: true,
                mono: true,
            };
            name_channel(ui, plot, both.name(channel).as_deref(), cx);
        }
    }
    if ruler {
        return;
    }
    for part in parts
        .iter()
        .filter(|it| !it.is_newest && !it.name.is_empty())
    {
        label(ui, &cx.look, area(part), Align2::RIGHT_BOTTOM, part.name);
    }
}

/// Where the longest stretch of columns begins and ends.
fn longest(columns: &[bool]) -> (usize, usize) {
    let mut best = (0, 0);
    let mut from = 0;
    for (x, on) in columns.iter().enumerate() {
        if !on {
            from = x + 1;
        } else if x + 1 - from > best.1 - best.0 {
            best = (from, x + 1);
        }
    }
    best
}

/// The wheel over the picture and two fingers on it change the time span. Sideways the wheel moves a
/// frozen picture.
fn navigate(
    ui: &Ui,
    plot: Rect,
    panel: PanelId,
    seconds: f32,
    projection: &Projection,
    response: &Response,
    cx: &mut PanelCx<'_>,
) {
    let frozen = cx.live.holds(cx.link.linked);
    let zoom = |factor: f32, at: Pos2| {
        // The newest moment stays at the edge while the picture runs.
        let strip = projection.strip(pixels(ui, plot)[0]);
        let anchor = frozen.then(|| strip.centre(pixel_at(ui, plot, at)[0]));
        (factor != 1.0).then(|| Command::Span(panel, seconds / factor, anchor))
    };
    // The first finger counts as a button that is held down, so nothing is hovered meanwhile.
    let shows = |at| plot.contains(at) && ui.ctx().layer_id_at(at) == Some(ui.layer_id());
    if let Some((factor, centre)) = cx.link.wheel.pinch(panel, shows) {
        cx.commands.extend(zoom(factor, centre));
        return;
    }
    let Some(at) = response.hover_pos() else {
        return;
    };
    let seconds_passed = ui.input(|input| input.stable_dt.min(0.1));
    let (aside, factor) = cx.link.wheel.take(panel, seconds_passed);
    cx.commands.extend(zoom(factor, at));
    if aside != 0.0 && frozen {
        let samples = f64::from(aside / plot.width()) * projection.span;
        cx.commands.push(Command::Pan(-samples));
    }
}

/// Range of an axis for the shader, and the factor and offset from its values to bins.
fn mapping(axis: FrequencyAxis, bins: usize, rate: u32) -> ([f32; 2], f32, f32) {
    match axis {
        FrequencyAxis::Linear { min, max } => ([min, max], stft_bin(1.0, bins, rate), 0.0),
        FrequencyAxis::Log { min, max } => ([min.ln(), max.ln()], stft_bin(1.0, bins, rate), 0.0),
        FrequencyAxis::Mel { min, max } => {
            let (low, high) = mel_range(rate);
            let bands = (MEL_BANDS + 1) as f32 / (high - low);
            ([hz_to_mel(min), hz_to_mel(max)], bands, -low * bands - 1.0)
        }
    }
}

/// Time on screen, in seconds before the newest part of the picture.
struct Times {
    /// At the right edge.
    back: f32,
    seconds: f32,
    /// How far back it is known.
    known: f32,
    /// What to call the newest moment.
    newest: &'static str,
}

/// Returns where the leftmost label begins.
fn time_labels(ui: &Ui, plot: Rect, times: &Times, color: Color32) -> f32 {
    let mut taken = plot.right() + 8.0;
    let end = times.back + times.seconds;
    let ticks = round_values(times.back, end, plot.width(), 70.0);
    let decimals = ticks.decimals();
    let y = plot.bottom() + 11.0;
    for age in ticks.values {
        let x = plot.right() - (age - times.back) / times.seconds * plot.width();
        if x < plot.left() + 12.0 || (age > 0.0 && age > times.known) {
            break;
        }
        let (anchor, text) = if age <= 0.0 {
            (Align2::RIGHT_CENTER, times.newest.to_owned())
        } else if x > plot.right() - 14.0 {
            // It would be cut off.
            continue;
        } else {
            (
                Align2::CENTER_CENTER,
                format!("{} s", number(-age, decimals)),
            )
        };
        let place = ui
            .painter()
            .text(pos2(x, y), anchor, text, font::small(), color);
        taken = taken.min(place.left());
    }
    taken
}

/// The palette as a strip, loud at the top or at the right.
pub fn gradient(rect: Rect, palette: Palette, theme: eframe::egui::Theme, vertical: bool) -> Shape {
    let lut = theme::lut(palette, theme);
    let mut mesh = Mesh::default();
    let steps = 32;
    for index in 0..=steps {
        let t = index as f32 / steps as f32;
        let color = lut[(t * 255.0) as usize];
        if vertical {
            let y = rect.bottom() - t * rect.height();
            mesh.colored_vertex(pos2(rect.left(), y), color);
            mesh.colored_vertex(pos2(rect.right(), y), color);
        } else {
            let x = rect.left() + t * rect.width();
            mesh.colored_vertex(pos2(x, rect.top()), color);
            mesh.colored_vertex(pos2(x, rect.bottom()), color);
        }
        if index > 0 {
            let base = 2 * index - 2;
            mesh.add_triangle(base, base + 1, base + 2);
            mesh.add_triangle(base + 1, base + 2, base + 3);
        }
    }
    Shape::mesh(mesh)
}

pub fn options(ui: &mut Ui, panel: PanelId, view: &mut Spectrum, mel: bool, cx: &mut PanelCx<'_>) {
    let look = cx.look;
    let default = Spectrum::default();
    if !mel {
        setting(
            ui,
            &look,
            "Frequency scale",
            &mut view.scale,
            &default.scale,
            |ui, value| {
                choose(ui, &look, value);
            },
        );
    }
    let top = view.max_hz;
    setting(
        ui,
        &look,
        "Lowest frequency",
        &mut view.min_hz,
        &default.min_hz,
        |ui, value| {
            slider(ui, value, 10.0..=(top / 1.5).min(10_000.0), true, hertz);
        },
    );
    let bottom = view.min_hz;
    setting(
        ui,
        &look,
        "Highest frequency",
        &mut view.max_hz,
        &default.max_hz,
        |ui, value| {
            slider(ui, value, (bottom * 1.5).max(100.0)..=48_000.0, true, hertz);
        },
    );
    let decibels = |value| format!("{} dB", number(value, 0));
    let top = view.max_db;
    setting(
        ui,
        &look,
        "Darkest level",
        &mut view.min_db,
        &default.min_db,
        |ui, value| {
            slider(ui, value, -110.0..=(top - 10.0), false, decibels);
        },
    );
    let bottom = view.min_db;
    setting(
        ui,
        &look,
        "Brightest level",
        &mut view.max_db,
        &default.max_db,
        |ui, value| {
            slider(ui, value, (bottom + 10.0)..=10.0, false, decibels);
        },
    );
    let mut seconds = view.seconds;
    setting(
        ui,
        &look,
        "Time shown",
        &mut seconds,
        &default.seconds,
        |ui, value| {
            slider(ui, value, SPAN_RANGE, true, |value| {
                format!("{} s", number(value, 1))
            });
        },
    );
    let timeline = &cx.live.seen(cx.link.linked).timeline;
    if timeline.horizon() < f64::from(*SPAN_RANGE.end()) {
        let text = format!(
            "At {} the last {} s are kept.",
            hertz(timeline.sample_rate() as f32),
            number(timeline.horizon() as f32, 0)
        );
        faint(ui, &look, &text);
    }
    if seconds != view.seconds {
        // It also belongs to the other linked panels.
        cx.commands.push(Command::Span(panel, seconds, None));
    }
    let theme = cx.theme;
    let general = cx.settings.appearance.palette;
    setting(
        ui,
        &look,
        "Palette",
        &mut view.palette,
        &None,
        |ui, value| {
            ui.spacing_mut().item_spacing.x = 5.0;
            for palette in Palette::ALL.iter().rev() {
                let on = value.unwrap_or(general) == *palette;
                if swatch(ui, &look, *palette, theme, on, 30.0) {
                    *value = Some(*palette);
                }
            }
        },
    );
    for (label, value, default) in [
        ("Grid", &mut view.grid, default.grid),
        ("Axis labels", &mut view.labels, default.labels),
        ("Readout at pointer", &mut view.readout, default.readout),
    ] {
        setting(ui, &look, label, value, &default, |ui, value| {
            toggle(ui, &look, value, label);
        });
    }
    section(ui, &look, "Analysis", "Shared by all panels and windows.");
    fft_setting(ui, cx);
}

pub fn fft_setting(ui: &mut Ui, cx: &mut PanelCx<'_>) {
    let look = cx.look;
    let default = crate::settings::Analysis::default().fft_size;
    let value = &mut cx.settings.analysis.fft_size;
    setting(ui, &look, "FFT size", value, &default, |ui, value| {
        let names = ["1024", "2048", "4096", "8192"];
        let options: Vec<_> = FFT_SIZES.into_iter().zip(names).collect();
        segmented(ui, &look, value, &options);
    });
}

/// A palette to pick.
pub fn swatch(
    ui: &mut Ui,
    look: &crate::widgets::Look,
    palette: Palette,
    theme: eframe::egui::Theme,
    on: bool,
    width: f32,
) -> bool {
    use eframe::egui::{Role, StrokeKind, WidgetInfo};
    let (rect, response) = ui.allocate_exact_size(vec2(width, 18.0), Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::RadioButton, true, on, palette.label()));
    ui.painter()
        .add(gradient(rect.shrink(2.0), palette, theme, false));
    let stroke = if on {
        Stroke::new(1.5, look.tokens.accent)
    } else if response.hovered() || response.has_focus() {
        Stroke::new(1.0, look.tokens.text_muted)
    } else {
        Stroke::new(1.0, look.tokens.hairline)
    };
    ui.painter()
        .rect_stroke(rect, 4.0, stroke, StrokeKind::Inside);
    response.on_hover_text(palette.label()).clicked()
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;

    use klangbild_core::Event;

    use super::*;
    use crate::{
        live::{Live, tests::row},
        panels::tests::Script,
    };

    #[test]
    fn the_cursor_lies_on_the_pixel_that_shows_its_moment() {
        let loud = 700;
        let mut live = Live::new();
        let level = |index| if index == loud { -10.0 } else { -80.0 };
        let rows = (0..900u64).map(|index| Event::Spectrum(row(1, index * 512, level(index))));
        live.drain(&mut Script(rows.collect::<VecDeque<_>>()));
        live.advance(0.02);
        let signal = live.view();
        let moment = signal.timeline.moment((loud * 512) as f64);
        let cursor = Cursor {
            moment,
            hz: Some([440.0; 2]),
            panel: 0,
            window: 1,
            linked: true,
            by_key: false,
        };
        let mut seen = 0;
        for mel in [false, true] {
            // Panels of different sizes and time spans, from many rows per pixel to many pixels
            // per row.
            for width in [97.0, 333.0, 1021.0] {
                for seconds in [2.2, 5.0, 12.0, 40.0] {
                    let view = Spectrum {
                        seconds,
                        ..Spectrum::default()
                    };
                    let mark = mark(&view, mel, signal, &cursor);
                    let When::At(position) = mark.time else {
                        panic!("{seconds} s: {mark:?}");
                    };
                    let projection = Projection::new(&view, mel, signal);
                    let plot = Rect::from_min_size(pos2(50.0, 20.0), vec2(width, 200.0));
                    let ring = signal.ring(Default::default(), mel).lock().unwrap();
                    let size = [width, 200.0];
                    let picture = projection.picture(&view, size, ring.bins(), 48_000);
                    let strip = projection.strip(width);
                    let columns = signal.timeline.columns(&strip);
                    let column = strip.column(position).unwrap();
                    let level = picture.read(&ring, &columns, [column, 100]).level;
                    assert!(level.unwrap() > -11.0, "{width} px, {seconds} s: {level:?}");
                    // The line that marks it is there as well.
                    let x = projection.x(plot, position) - plot.left();
                    assert!((x - column as f32 - 0.5).abs() < 0.51, "{x} {column}");
                    // And back: the pointer at this place means the same moment.
                    let back = signal.timeline.position_in(&strip, column, columns[column]);
                    let back = signal.timeline.moment(back.unwrap()).unwrap();
                    let wanted = moment.unwrap();
                    let samples_per_px = projection.span / f64::from(width);
                    let error = back.frame.abs_diff(wanted.frame) as f64;
                    assert!(back.era == wanted.era && error < samples_per_px.max(2.0));
                    seen += 1;
                }
            }
        }
        assert_eq!(seen, 24);
    }

    #[test]
    fn mel_bands_match_the_signal_definition() {
        // Band 26 is centred at 1505.69 Hz at 48 kHz.
        let axis = FrequencyAxis::Mel {
            min: 30.0,
            max: 20_000.0,
        };
        let (_, scale, offset) = mapping(axis, MEL_BANDS, 48_000);
        let band = |hz: f32| hz_to_mel(hz) * scale + offset;
        assert!((band(1505.69) - 26.0).abs() < 0.01);
        assert_eq!(band(1500.0).round(), 26.0);
    }
}
