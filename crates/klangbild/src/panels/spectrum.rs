//! Spectrogram, Mel view and the slow, fine view of the bass.

use std::sync::Arc;

use eframe::egui::{Align, Align2, Rect, Sense, Stroke, Ui, pos2, text::LayoutJob, vec2};
use klangbild_core::{BASS_TOP_HZ, MEL_BANDS, Series};

use super::{
    PanelCx, Readout, colours, faint, hint,
    history::{
        Age, CLEARED, TimeAxis, layout, longest, name_parts, navigate, ruler, span_setting,
        tell_cleared, tell_forgotten, tell_size,
    },
    label, notice, pixel_at, pixels, tag_beside,
};
use crate::{
    axis::{
        FREQUENCIES, FrequencyAxis, highest_start, hz_to_mel, lowest_end, mel_limits, mel_range,
        shown_range, stft_bin,
    },
    cursor::{Cursor, Mark, When},
    layout::{PanelId, Side},
    live::{Layer, STORED_DB, Signal},
    render::{HistoryPaint, HistoryView, mid_side_colour, palette_row, premultiplied},
    settings::{
        Bass, ChannelMode, Choice as _, FFT_SIZES, LEAST_DB, LEVELS, Palette, Scale, Spectrum,
    },
    theme::font,
    time::{Column, Gap, Moment, Part},
    widgets::{
        Look, choose, hertz, hertz_apart, hertz_short, musical_note, number, section, segmented,
        setting, slider, toggle,
    },
    window::text_width,
};

pub const MID_SIDE_HELP: &str = "Mid + Side: blue is Mid, neutral is equal power, amber is Side. \
Brightness follows stereo-equivalent mean power (Mid power + Side power) / 2. \
Each pair is from the same bin and time; compressed pixels keep the strongest combined pair. \
Mono is neutral with its own level, not an equal Mid/Side measurement. Missing pairs are not filled in.";

/// Mel and the bass have the same settings, but no blend.
pub fn is_blended(view: &Spectrum, layer: Layer) -> bool {
    view.mid_side && layer == Layer::Stft
}

/// What to call the channels of one source in a picture, if they are not the usual ones.
pub fn name(view: &Spectrum, layer: Layer, mono: bool) -> Option<&'static str> {
    match (is_blended(view, layer), mono) {
        (true, true) => Some("Mono"),
        (true, false) => Some("Mid + Side"),
        _ => view.channel.name(mono),
    }
}

/// A separate, non-overlapping legend. Tiny tiles retain the title and full hover/accessibility help.
fn blend_legend(ui: &mut Ui, rect: Rect, cx: &PanelCx<'_>) -> Rect {
    if rect.width() < 150.0 || rect.height() < 72.0 {
        return rect;
    }
    let legend = Rect::from_min_max(pos2(rect.left(), rect.bottom() - 38.0), rect.max);
    let mono = cx.link.scene.has_one_channel;
    if mono {
        ui.painter().text(
            legend.center_top() + vec2(0.0, 9.0),
            Align2::CENTER_CENTER,
            "Mono · M/S unavailable",
            font::small(),
            cx.look.tokens.text,
        );
    } else {
        for (index, (name, fraction)) in [("Mid", 0.0), ("Equal", 0.5), ("Side", 1.0)]
            .into_iter()
            .enumerate()
        {
            let centre = pos2(
                legend.left() + legend.width() * (index as f32 + 0.5) / 3.0,
                legend.top() + 9.0,
            );
            let rgb = mid_side_colour(fraction, 1.0, cx.theme == eframe::egui::Theme::Light);
            let colour = eframe::egui::Color32::from_rgb(
                (rgb[0] * 255.0) as u8,
                (rgb[1] * 255.0) as u8,
                (rgb[2] * 255.0) as u8,
            );
            ui.painter().rect_filled(
                Rect::from_center_size(centre - vec2(20.0, 0.0), vec2(6.0, 6.0)),
                1.0,
                colour,
            );
            ui.painter().text(
                centre + vec2(3.0, 0.0),
                Align2::CENTER_CENTER,
                name,
                font::small(),
                cx.look.tokens.text,
            );
        }
    }
    let caption = if mono {
        "Brightness: mono level"
    } else if legend.width() >= 310.0 {
        "Brightness: stereo mean · Mono: no M/S"
    } else {
        "Brightness: mean power"
    };
    ui.painter().text(
        legend.center_bottom() - vec2(0.0, 10.0),
        Align2::CENTER_CENTER,
        caption,
        font::small(),
        cx.look.tokens.text_muted,
    );
    ui.interact(
        legend,
        ui.scope_id().with("mid-side-legend"),
        Sense::hover(),
    )
    .on_hover_text(MID_SIDE_HELP);
    Rect::from_min_max(rect.min, pos2(rect.right(), legend.top()))
}

/// Where time and frequency lie in a picture.
struct Projection {
    axis: FrequencyAxis,
    time: TimeAxis,
}

impl Projection {
    fn new(view: &Spectrum, layer: Layer, signal: &Signal) -> Self {
        let rate = signal.sample_rate();
        Self {
            axis: if layer == Layer::Mel {
                let [min, max] = shown_range([view.min_hz, view.max_hz], mel_limits(rate));
                FrequencyAxis::Mel { min, max }
            } else {
                frequency_axis(view.scale, view.min_hz, view.max_hz, rate)
            },
            time: TimeAxis::new(view.seconds, signal),
        }
    }

    /// What the shader needs to draw this, without its palette.
    fn picture(&self, view: &Spectrum, size: [f32; 2], fft: usize, rate: u32) -> HistoryView {
        let (axis, bin_scale, bin_offset) = mapping(self.axis, fft, rate);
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
            blend: [0.0; 2],
            gap: [0.0; 4],
            tilt: view.tilt / range,
            contrast: view.contrast,
            mel: u32::from(matches!(self.axis, FrequencyAxis::Mel { .. })),
            _padding: 0,
        }
    }

    fn y(&self, plot: Rect, hz: f32) -> f32 {
        plot.bottom() - self.axis.position(hz) * plot.height()
    }

    fn hz(&self, plot: Rect, y: f32) -> f32 {
        self.axis.hz((plot.bottom() - y) / plot.height())
    }
}

/// The part of a range that a sample rate has.
pub fn frequency_axis(scale: Scale, min: f32, max: f32, sample_rate: u32) -> FrequencyAxis {
    let [min, max] = shown_range([min, max], limits(sample_rate));
    FrequencyAxis::new(scale, min, max)
}

/// What there is at a sample rate, except for the Mel view.
pub fn limits(sample_rate: u32) -> [f32; 2] {
    [FREQUENCIES[0], sample_rate as f32 / 2.0]
}

/// What an axis shows of the frequencies of the cursor. A range that is only partly on it is cut
/// off at the edge.
pub fn mark_hz(axis: FrequencyAxis, hz: Option<[f32; 2]>) -> Option<[f32; 2]> {
    let [low, high] = hz?;
    let shown = axis.position(high) >= 0.0 && axis.position(low) <= 1.0;
    let (bottom, top) = (axis.hz(0.0), axis.hz(1.0));
    shown.then(|| [low, high].map(|hz| hz.clamp(bottom, top)))
}

/// The sources in the picture, oldest first.
pub fn parts<'a>(view: &Spectrum, layer: Layer, signal: &'a Signal) -> Vec<Part<'a>> {
    let projection = Projection::new(view, layer, signal);
    signal.timeline.parts(&projection.time.strip(1.0))
}

pub fn mark(view: &Spectrum, layer: Layer, signal: &Signal, cursor: &Cursor) -> Mark {
    let projection = Projection::new(view, layer, signal);
    let when = |moment| projection.time.when(&signal.timeline, moment);
    let time = cursor.moment.map(when);
    Mark {
        time: time.unwrap_or_default(),
        hz: mark_hz(projection.axis, cursor.hz),
    }
}

/// One hundredth of the picture, but never less than one row. Time without rows is stepped over.
pub fn step(
    view: &Spectrum,
    layer: Layer,
    signal: &Signal,
    from: Mark,
    side: Side,
) -> (Option<Moment>, Option<[f32; 2]>) {
    let projection = Projection::new(view, layer, signal);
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

    let series = layer.series();
    let rows = |position, forward| timeline.row_from(series, position, forward);
    let hop = timeline.hop(series);
    let moment = projection.time.step(timeline, hop, rows, known, towards);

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
    layer: Layer,
    cx: &mut PanelCx<'_>,
) {
    let tokens = cx.look.tokens;
    let blend = is_blended(view, layer);
    // Keep side margins unchanged, so linked time still occupies the same columns.
    let rect = if blend {
        blend_legend(ui, rect, cx)
    } else {
        rect
    };
    let (plot, labels, scale_bar) = layout(ui, rect, view.labels);
    let scale = ui.ctx().pixels_per_point();

    let rate = cx.live.seen(cx.link.linked).sample_rate();
    let projection = Projection::new(view, layer, cx.live.seen(cx.link.linked));
    let axis = projection.axis;
    let palette = view.palette.unwrap_or(cx.settings.appearance.palette);

    let shown = if blend {
        klangbild_core::Projection::Mid
    } else {
        view.channel.projection()
    };
    let ring = cx.live.seen(cx.link.linked).ring(shown, layer);
    let (total, refused) = {
        let ring = ring.lock().expect("never poisoned");
        (ring.total(), ring.refused.contains(&panel))
    };
    let fft = cx.live.seen(cx.link.linked).fft_size(layer);
    let size = pixels(ui, plot);
    let uniforms = HistoryView {
        palette: palette_row(palette, cx.theme),
        blend: [
            f32::from(blend),
            f32::from(cx.theme == eframe::egui::Theme::Light),
        ],
        gap: premultiplied(tokens.text_faint.gamma_multiply(0.35)),
        ..projection.picture(view, size, fft, rate)
    };
    let strip = projection.time.strip(size[0]);
    let signal = cx.live.seen(cx.link.linked);
    let (columns, missing) = if blend {
        signal.paired_columns(&strip)
    } else {
        signal.columns(shown, layer, &strip)
    };
    let paint = HistoryPaint {
        panel,
        ring: Arc::clone(ring),
        side: blend.then(|| Arc::clone(signal.ring(klangbild_core::Projection::Side, layer))),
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
            // Beside its line, or as close to it as there is room at an edge.
            let beside = y(*hz).clamp(plot.top() + 5.0, plot.bottom() - 3.0);
            let at = pos2(plot.left() - 7.0, beside);
            let text = hertz_short(*hz);
            let color = tokens.text_faint;
            ui.painter()
                .text(at, Align2::RIGHT_CENTER, text, font::small(), color);
        }
        ruler(ui, plot, &projection.time, &parts, cx);
    }
    tell_forgotten(ui, plot, &projection.time, cx);
    let timeline = &cx.live.seen(cx.link.linked).timeline;

    let (from, to) = longest(&missing);
    let mono = timeline.is_mono_at(strip.centre((from + to) / 2));
    let [from, to] = [from, to].map(|x| plot.left() + x as f32 / scale);
    if refused {
        let text = "The graphics card has no memory for this picture";
        hint(ui, &cx.look, plot, text);
    } else if to - from > 80.0 {
        // The lines there could also be a loss, or a source that delivered nothing.
        let name = match (layer, mono, view.channel) {
            (Layer::Bass, Some(true), _) | (Layer::Bass, _, ChannelMode::Stereo) => {
                "Bass".to_owned()
            }
            (Layer::Bass, _, channel) => format!("Bass ({})", channel.label().to_lowercase()),
            (_, Some(true), _) => "Mono".to_owned(),
            _ if blend => "Mid + Side".to_owned(),
            (_, _, channel) => channel.label().to_owned(),
        };
        let text = format!("{name} was not analysed");
        let area = Rect::from_x_y_ranges(from..=to, plot.y_range());
        hint(ui, &cx.look, area, &text);
    }
    let named = name_parts(
        ui,
        plot,
        &projection.time,
        |mono| name(view, layer, mono),
        &parts,
        labels,
        cx,
    );
    if layer == Layer::Bass {
        tell_pending(ui, plot, &columns, cx);
        if labels {
            tell_price(ui, plot, cx);
        }
    } else {
        tell_cleared(ui, plot, &projection.time, cx);
        tell_size(ui, plot, cx);
    }

    let tilted = colours::tell_tilt(ui, plot, view, named, cx);

    let is_one_source = parts.iter().all(|it| it.is_newest);
    let stopped = notice(ui, plot, cx);
    let response = ui.interact(plot, ui.scope_id().with("plot"), Sense::hover());
    let tell_scale = |ui: &Ui, hz: Option<f32>, cx: &PanelCx<'_>| {
        if scale_bar {
            let colours = (!blend).then_some(palette);
            colours::level_scale(ui, plot, view, colours, colours::usual_hz(axis, hz), cx);
        }
    };
    if stopped {
        tell_scale(ui, None, cx);
        return;
    }
    navigate(
        ui,
        plot,
        panel,
        view.seconds,
        &projection.time,
        &response,
        cx,
    );
    // From here on the pointer is a pixel, and points at what that shows.
    let pointer = cx.link.pointer(ui, &response);
    let pointer = pointer.map(|at| pixel_at(ui, plot, at));
    let centre =
        |[x, y]: [usize; 2]| plot.min + (vec2(x as f32, y as f32) + vec2(0.5, 0.5)) / scale;
    // The frequency of the cursor can also come from another panel.
    let marked_hz = cx.link.mark.hz.map(|[low, high]| (low * high).sqrt());
    let pointed_hz = pointer.map(|pixel| projection.hz(plot, centre(pixel).y));
    tell_scale(ui, pointed_hz.or(marked_hz), cx);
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
        // A small picture has room for this or for a reading. The names of earlier sources are at
        // the same height.
        if layer == Layer::Bass && !labels && is_one_source {
            tell_price(ui, plot, cx);
        }
        return;
    };
    if !view.readout && pointer.is_some() {
        return;
    }
    ui.painter().hline(plot.x_range(), at.y, line);
    ui.painter().vline(at.x, plot.y_range(), line);
    let hz = projection.hz(plot, at.y);
    let signal = cx.live.seen(cx.link.linked);
    let timeline = &signal.timeline;
    // On a border the level is of neither source, so there is no time to go with it either.
    let position = position.filter(|_| !columns[pixel[0]].is_border());
    let ring = signal.ring(shown, layer).lock().expect("never poisoned");
    // Above the middle of the last bin the picture goes on with that one.
    let last = (ring.bins() - 1) as f32 * rate as f32 / fft as f32;
    let is_beyond = layer != Layer::Mel && hz > last;
    let pair = if blend {
        let side = signal.ring(klangbild_core::Projection::Side, layer);
        // Mono-only histories can be aliases. Never lock the same mutex twice.
        Some(if Arc::ptr_eq(signal.ring(shown, layer), side) {
            uniforms.read_pair(&ring, &ring, &columns, pixel)
        } else {
            uniforms.read_pair(
                &ring,
                &side.lock().expect("never poisoned"),
                &columns,
                pixel,
            )
        })
    } else {
        None
    };
    let peak = pair
        .as_ref()
        .map_or_else(|| uniforms.read(&ring, &columns, pixel), |pair| pair.peak);
    drop(ring);
    // The channel at that moment, which can be of another source than the newest one. A border is
    // of none.
    let mono = position.and_then(|at| timeline.is_mono_at(at));
    let mut readout = Readout::default();
    readout.channel(mono.and_then(|mono| name(view, layer, mono)));
    readout.add(match layer {
        _ if is_beyond => format!("nearest bin {}", hertz_apart(last, 0.1)),
        Layer::Bass => hertz_apart(hz, 0.1),
        _ => hertz(hz),
    });
    let unit = if layer == Layer::Mel {
        "dB in band"
    } else {
        "dBFS"
    };
    let is_cleared = layer != Layer::Bass && position.is_some_and(|at| timeline.is_cleared(at));
    readout.add(if is_cleared && peak.level.is_none() {
        CLEARED.to_owned()
    } else {
        peak.text(unit)
    });
    if let Some(pair) = pair {
        if mono == Some(true) {
            readout.detail("M/S unavailable: mono source");
        } else if let Some([mid, side]) = pair.components {
            let component = |level| {
                crate::live::Peak {
                    level: Some(level),
                    gap: None,
                    unsupported: false,
                }
                .text("dBFS")
            };
            readout.detail(format!("Mid {}; Side {}", component(mid), component(side)));
            readout.detail(pair.side_fraction.map_or_else(
                || "Balance undefined at storage floor".to_owned(),
                |fraction| {
                    format!(
                        "Side share \u{2248} {}% of paired power",
                        number(fraction * 100.0, 0)
                    )
                },
            ));
            readout.detail("Brightness: stereo-equivalent mean power");
        } else if position.is_some() && columns[pixel[0]].has(crate::time::Gap::Unanalysed) {
            readout.detail("Mid + Side was not analysed together");
        }
    }
    if let Some(note) = peak.note() {
        readout.detail(note);
    }
    // The level is the measured one. A small panel has no scale, so this has to stay.
    if view.tilt != 0.0 && peak.level.is_some() {
        readout.add(colours::shift_text(view.raised(hz)));
    }
    // Of the frequency that is named above.
    if let Some(note) = musical_note(if is_beyond { last } else { hz }) {
        readout.derived(note);
    }
    let age = position.and_then(|at| Age::new(cx.live, cx.link.linked, at));
    readout.age(age.as_ref());
    cx.link.reading = Some(readout.spoken());
    let left = at.x > plot.center().x;
    let anchor = if left {
        Align2::RIGHT_BOTTOM
    } else {
        Align2::LEFT_BOTTOM
    };
    let offset = vec2(if left { -8.0 } else { 8.0 }, -8.0);
    tag_beside(ui, &cx.look, at + offset, anchor, &readout, plot, tilted);
}

/// Range of an axis for the shader, and the factor and offset from its values to bins.
fn mapping(axis: FrequencyAxis, fft: usize, rate: u32) -> ([f32; 2], f32, f32) {
    match axis {
        FrequencyAxis::Linear { min, max } => ([min, max], stft_bin(1.0, fft, rate), 0.0),
        FrequencyAxis::Log { min, max } => ([min.ln(), max.ln()], stft_bin(1.0, fft, rate), 0.0),
        FrequencyAxis::Mel { min, max } => {
            let (low, high) = mel_range(rate);
            let bands = (MEL_BANDS + 1) as f32 / (high - low);
            ([hz_to_mel(min), hz_to_mel(max)], bands, -low * bands - 1.0)
        }
    }
}

/// What the detail of the bass costs in time, in seconds.
pub struct Price {
    late: f64,
    blur: f64,
    /// Between two bins, in Hz.
    step: f32,
}

impl Price {
    pub fn of(signal: &Signal) -> Self {
        let late = signal.timeline.support(Series::Bass);
        Self {
            late,
            blur: 2.0 * late,
            step: signal.sample_rate() as f32 / signal.fft_size(Layer::Bass) as f32,
        }
    }

    /// How far it is behind the input and how much sound is in each level.
    fn times(&self) -> [String; 2] {
        [self.late, self.blur].map(|time| format!("{} s", number(time as f32, 2)))
    }

    /// Both, then only the first one, and then as short as it gets.
    pub fn texts(&self) -> [String; 3] {
        let [late, blur] = self.times();
        [
            format!("{late} behind input, {blur} window"),
            format!("{late} behind input"),
            format!("{late} behind"),
        ]
    }

    fn explain(&self) -> String {
        let [late, blur] = self.times();
        format!(
            "One level every {} Hz, up to {BASS_TOP_HZ} Hz. For that, each one is taken from a window \
             of {blur}. So the picture is {late} behind the input, and what starts or stops is \
             blurred over the window.",
            number(self.step, 1)
        )
    }
}

/// Says what the detail costs, with as much of it as there is room for.
fn tell_price(ui: &Ui, plot: Rect, cx: &PanelCx<'_>) {
    if plot.height() < 60.0 {
        return;
    }
    let texts = Price::of(cx.live.seen(cx.link.linked)).texts();
    let fits =
        |text: &&String| text_width(ui, (*text).clone(), font::small()) < plot.width() - 22.0;
    if let Some(text) = texts.iter().find(fits) {
        label(ui, &cx.look, plot, Align2::LEFT_BOTTOM, text);
    }
}

/// Says what the empty part at the right edge is, if there is room.
fn tell_pending(ui: &Ui, plot: Rect, columns: &[Column], cx: &PanelCx<'_>) {
    let linked = cx.link.linked;
    let kind = if cx.live.holds(linked) {
        Gap::Unfinished
    } else {
        Gap::Pending
    };
    let pending = |it: &Column| it.count == 0 && it.gap() == Some(kind);
    let (from, to) = longest(&columns.iter().map(pending).collect::<Vec<_>>());
    let scale = ui.ctx().pixels_per_point();
    let [from, to] = [from, to].map(|x| plot.left() + x as f32 / scale);
    // Enough for each of its words.
    if to - from > 70.0 {
        let (text, color) = (kind.text().to_owned(), cx.look.tokens.text_faint);
        let mut job = LayoutJob::simple(text, font::small(), color, to - from - 12.0);
        job.halign = Align::Center;
        let galley = ui.painter().layout_job(job);
        let at = pos2((from + to) / 2.0, plot.center().y - galley.size().y / 2.0);
        ui.painter().galley(at, galley, color);
    }
}

pub fn scale_setting(ui: &mut Ui, look: &Look, scale: &mut Scale, default: &Scale) {
    setting(ui, look, "Frequency scale", scale, default, |ui, value| {
        choose(ui, look, value);
    });
}

/// The lowest and the highest frequency. `limits` are those of the panel, and `there` those of what
/// it shows at a sample rate.
pub fn frequency_settings(
    ui: &mut Ui,
    look: &Look,
    [min, max]: [&mut f32; 2],
    [usual_min, usual_max]: [f32; 2],
    [lowest, highest]: [f32; 2],
    (rate, there): (u32, [f32; 2]),
) {
    let top = *max;
    setting(
        ui,
        look,
        "Lowest frequency",
        min,
        &usual_min,
        |ui, value| {
            let end = highest_start(top).max(*value);
            slider(ui, value, lowest..=end, true, hertz);
        },
    );
    let bottom = *min;
    setting(
        ui,
        look,
        "Highest frequency",
        max,
        &usual_max,
        |ui, value| {
            let start = lowest_end(bottom).min(*value);
            slider(ui, value, start..=highest, true, hertz);
        },
    );
    let set = [*min, *max];
    let shown = shown_range(set, there);
    if shown != set {
        let [from, to] = shown.map(hertz);
        let rate = hertz(rate as f32);
        faint(ui, look, &format!("At {rate} it shows {from} to {to}."));
    }
}

/// The lowest and the highest level.
pub fn level_settings(
    ui: &mut Ui,
    look: &Look,
    [lowest, highest]: [&str; 2],
    [min, max]: [&mut f32; 2],
    [usual_min, usual_max]: [f32; 2],
) {
    let decibels = |value| format!("{} dB", number(value, 0));
    let top = *max;
    setting(ui, look, lowest, min, &usual_min, |ui, value| {
        slider(ui, value, LEVELS[0]..=(top - LEAST_DB), false, decibels);
    });
    let bottom = *min;
    setting(ui, look, highest, max, &usual_max, |ui, value| {
        slider(ui, value, (bottom + LEAST_DB)..=LEVELS[1], false, decibels);
    });
}

pub fn options(
    ui: &mut Ui,
    panel: PanelId,
    view: &mut Spectrum,
    layer: Layer,
    cx: &mut PanelCx<'_>,
) {
    let look = cx.look;
    let (default, own) = match layer {
        Layer::Bass => (Bass::default().0, Bass::RANGE),
        _ => (Spectrum::default(), FREQUENCIES),
    };
    let rate = cx.live.seen(cx.link.linked).sample_rate();
    let there = match layer {
        Layer::Mel => mel_limits(rate),
        _ => limits(rate),
    };
    if layer == Layer::Stft {
        setting(
            ui,
            &look,
            "Mid + Side blend",
            &mut view.mid_side,
            &false,
            |ui, value| {
                toggle(ui, &look, value, "Mid + Side blend");
            },
        );
        faint(ui, &look, MID_SIDE_HELP);
    }
    if layer != Layer::Mel {
        scale_setting(ui, &look, &mut view.scale, &default.scale);
    }
    let range = [&mut view.min_hz, &mut view.max_hz];
    let usual = [default.min_hz, default.max_hz];
    frequency_settings(ui, &look, range, usual, own, (rate, there));
    let names = ["Darkest level", "Brightest level"];
    let range = [&mut view.min_db, &mut view.max_db];
    level_settings(ui, &look, names, range, [default.min_db, default.max_db]);
    colours::settings(ui, &look, view, &default);
    span_setting(ui, panel, view.seconds, default.seconds, cx);
    let theme = cx.theme;
    let general = cx.settings.appearance.palette;
    if is_blended(view, layer) {
        super::faint(
            ui,
            &look,
            "Fixed Mid/Side colours; the palette returns when the blend is off.",
        );
    } else {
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
    }
    for (label, value, default) in [
        ("Grid", &mut view.grid, default.grid),
        ("Axis labels", &mut view.labels, default.labels),
        ("Readout at pointer", &mut view.readout, default.readout),
    ] {
        setting(ui, &look, label, value, &default, |ui, value| {
            toggle(ui, &look, value, label);
        });
    }
    if layer == Layer::Bass {
        // It has a size of its own, so there is nothing to choose.
        let price = Price::of(cx.live.seen(cx.link.linked));
        section(ui, &look, "Analysis", &price.explain());
        return;
    }
    section(ui, &look, "Analysis", "Shared by all panels and windows.");
    fft_setting(ui, cx);
}

pub fn fft_setting(ui: &mut Ui, cx: &mut PanelCx<'_>) {
    let look = cx.look;
    let default = crate::settings::Analysis::default().fft_size;
    let value = &mut cx.settings.analysis.fft_size;
    setting(ui, &look, "FFT size", value, &default, |ui, value| {
        let names = FFT_SIZES.map(|size| size.to_string());
        let names = names.iter().map(String::as_str);
        let options: Vec<_> = FFT_SIZES.into_iter().zip(names).collect();
        segmented(ui, &look, value, &options);
    });
    let shown = cx.live.seen(cx.link.linked);
    if let Some(size) = shown.other_size(cx.settings.analysis.fft_size) {
        let picture = if cx.live.holds(cx.link.linked) {
            "frozen"
        } else {
            "last"
        };
        faint(
            ui,
            &look,
            &format!("The {picture} picture was made with {size}."),
        );
    }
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
        .add(colours::gradient(rect.shrink(2.0), palette, theme, false));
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
    fn mid_side_setting_is_opt_in_persistent_and_lenient() {
        use serde_json::json;
        let usual = serde_json::to_value(Spectrum::default()).unwrap();
        assert!(usual.get("mid_side").is_none());
        let mut issues = Vec::new();
        let saved: Spectrum = crate::lenient::read(&json!({"mid_side": true}), &mut issues);
        assert!(issues.is_empty());
        let saved = serde_json::to_value(saved).unwrap();
        assert_eq!(saved["mid_side"], true);
        let restored: Spectrum = serde_json::from_value(saved.clone()).unwrap();
        assert_eq!(serde_json::to_value(restored).unwrap(), saved);
        let invalid: Spectrum = crate::lenient::read(
            &json!({"mid_side": "invalid", "min_db": -75.0}),
            &mut issues,
        );
        assert_eq!(invalid.min_db, -75.0);
        assert!(
            serde_json::to_value(invalid)
                .unwrap()
                .get("mid_side")
                .is_none()
        );
        assert_eq!(issues, ["mid_side"]);
    }

    #[test]
    fn mid_side_requests_both_projections_without_changing_other_panels() {
        use crate::{
            layout::{Panel, View},
            settings::ChannelMode,
        };
        use klangbild_core::Projection;
        let view = Spectrum {
            mid_side: true,
            channel: ChannelMode::Right,
            ..Default::default()
        };
        let panels = [Panel::new(View::Spectrogram(view.clone()))];
        assert_eq!(
            super::super::demand(panels.iter()).spectra,
            [Projection::Mid, Projection::Side]
        );
        let panels = [Panel::new(View::Mel(view))];
        assert_eq!(
            super::super::demand(panels.iter()).spectra,
            [Projection::Right]
        );
    }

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
        for layer in [Layer::Stft, Layer::Mel] {
            // Panels of different sizes and time spans, from many rows per pixel to many pixels
            // per row.
            for width in [97.0, 333.0, 1021.0] {
                for seconds in [2.2, 5.0, 12.0, 40.0] {
                    let view = Spectrum {
                        seconds,
                        ..Spectrum::default()
                    };
                    let mark = mark(&view, layer, signal, &cursor);
                    let When::At(position) = mark.time else {
                        panic!("{seconds} s: {mark:?}");
                    };
                    let projection = Projection::new(&view, layer, signal);
                    let plot = Rect::from_min_size(pos2(50.0, 20.0), vec2(width, 200.0));
                    let ring = signal.ring(Default::default(), layer).lock().unwrap();
                    let size = [width, 200.0];
                    let picture = projection.picture(&view, size, signal.fft_size(layer), 48_000);
                    let strip = projection.time.strip(width);
                    let columns = signal.timeline.columns(layer.series(), &strip);
                    let column = strip.column(position).unwrap();
                    let level = picture.read(&ring, &columns, [column, 100]).level;
                    assert!(level.unwrap() > -11.0, "{width} px, {seconds} s: {level:?}");
                    // The line that marks it is there as well.
                    let x = projection.time.x(plot, position) - plot.left();
                    assert!((x - column as f32 - 0.5).abs() < 0.51, "{x} {column}");
                    // And back: the pointer at this place means the same moment.
                    let back = signal.timeline.position_in(&strip, column, columns[column]);
                    let back = signal.timeline.moment(back.unwrap()).unwrap();
                    let wanted = moment.unwrap();
                    let samples_per_px = projection.time.span / f64::from(width);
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

    #[test]
    fn a_loud_bin_is_there_at_every_size_and_range() {
        use crate::{live::Ring, time::Column};
        const RATE: u32 = 48_000;
        let mut faults = std::collections::BTreeMap::new();
        for (name, layer, scale, fft) in [
            ("log", Layer::Stft, Scale::Log, 2048),
            ("linear", Layer::Stft, Scale::Linear, 1024),
            ("Mel", Layer::Mel, Scale::Log, 2048),
            (
                "bass",
                Layer::Bass,
                Scale::Log,
                klangbild_core::BASS_FFT_SIZE,
            ),
        ] {
            let bins = match layer {
                Layer::Mel => MEL_BANDS,
                Layer::Bass => klangbild_core::bass_bins(RATE),
                Layer::Stft => fft / 2 + 1,
            };
            // Each row has its loud bin somewhere else, and a column of its own.
            let mut ring = Ring::new(bins, 0);
            for loud in 0..bins {
                let mut levels = vec![-90.0; bins];
                levels[loud] = -10.0;
                ring.push(&levels);
            }
            let columns: Vec<_> = (0..bins as u32)
                .map(|first| Column {
                    first,
                    count: 1,
                    ..Column::default()
                })
                .collect();
            for (min_hz, max_hz) in [(30.0, 20_000.0), (20.0, 300.0), (400.0, 4000.0)] {
                let view = Spectrum {
                    scale,
                    min_hz,
                    max_hz,
                    ..Spectrum::default()
                };
                let axis = match layer {
                    Layer::Mel => FrequencyAxis::Mel {
                        min: min_hz,
                        max: max_hz,
                    },
                    _ => frequency_axis(scale, min_hz, max_hz, RATE),
                };
                let projection = Projection {
                    axis,
                    time: TimeAxis {
                        edge: 0.0,
                        span: 1.0,
                    },
                };
                for height in [40, 68, 96, 133, 180, 260, 420, 640, 900, 1800] {
                    let size = [bins as f32, height as f32];
                    let picture = projection.picture(&view, size, fft, RATE);
                    for x in 0..bins {
                        // Where it is, from the axis of the shader.
                        let value = (x as f32 - picture.bin_offset) / picture.bin_scale;
                        let value = if picture.logarithmic == 1 {
                            value.ln()
                        } else {
                            value
                        };
                        let [from, to] = picture.axis;
                        let y = (1.0 - (value - from) / (to - from)) * height as f32;
                        if !(1.0..height as f32 - 1.0).contains(&y) {
                            continue;
                        }
                        let near = (y as usize).saturating_sub(1)..(y as usize + 2).min(height);
                        let levels = near.map(|y| picture.read(&ring, &columns, [x, y]));
                        let level = levels.filter_map(|it| it.level).fold(f32::MIN, f32::max);
                        if (level + 10.0).abs() > 0.1 {
                            let entry = faults.entry(name).or_insert((0, 0.0_f32));
                            *entry = (entry.0 + 1, entry.1.min(level));
                        }
                    }
                }
            }
        }
        assert!(
            faults.is_empty(),
            "how many, and the worst for -10 dB: {faults:?}"
        );
    }

    /// The formula of the design, written down once more.
    fn formula(view: &Spectrum, db: f32, hz: f32) -> f32 {
        let raised = db + view.tilt * (hz.max(20.0) / 1000.0).log2();
        let unit = (raised - view.min_db) / (view.max_db - view.min_db);
        unit.clamp(0.0, 1.0).powf(view.contrast)
    }

    #[test]
    fn colours_follow_the_formula_of_the_design() {
        let view = |contrast, tilt| Spectrum {
            min_db: -110.0,
            contrast,
            tilt,
            ..Spectrum::default()
        };
        let unit = |view: &Spectrum, db: f32, hz: f32| {
            let place = (db + view.raised(hz) - view.min_db) / (view.max_db - view.min_db);
            view.brightness(place.clamp(0.0, 1.0))
        };
        assert_eq!(unit(&view(1.0, 0.0), -55.0, 5000.0), 0.5);
        assert_eq!(unit(&view(2.0, 0.0), -55.0, 50.0), 0.25);
        // One octave above 1 kHz, one below, and no further down than 20 Hz.
        assert_eq!(view(1.0, 3.0).raised(2000.0), 3.0);
        assert_eq!(view(1.0, 3.0).raised(500.0), -3.0);
        assert_eq!(view(1.0, 3.0).raised(1000.0), 0.0);
        assert_eq!(view(1.0, 3.0).raised(20.0), view(1.0, 3.0).raised(5.0));
        for (contrast, tilt) in [(0.5, -3.0), (1.0, 1.5), (2.0, 3.0), (1.3, 0.0)] {
            let view = view(contrast, tilt);
            for db in [-140.0, -110.0, -72.3, -20.0, 0.0, 12.0] {
                for hz in [5.0, 20.0, 333.0, 1000.0, 20_000.0] {
                    assert!((unit(&view, db, hz) - formula(&view, db, hz)).abs() < 1e-6);
                }
            }
        }
    }

    #[test]
    fn the_card_colours_every_picture_by_the_formula() {
        use crate::{render::tests::Picture, settings::Choice as _};
        use eframe::egui::Theme;
        const RATE: u32 = 48_000;
        let Some(mut screen) = Picture::new() else {
            eprintln!("skipped: no Vulkan device");
            return;
        };
        let mut worst = (0.0_f32, String::new());
        for (layer, scale, [min_hz, max_hz]) in [
            (Layer::Stft, Scale::Log, [30.0, 20_000.0]),
            (Layer::Stft, Scale::Linear, [10.0, 24_000.0]),
            (Layer::Mel, Scale::Log, [30.0, 20_000.0]),
            (Layer::Bass, Scale::Log, [10.0, 300.0]),
        ] {
            let (fft, bins) = match layer {
                Layer::Stft => (2048, 1025),
                Layer::Mel => (2048, MEL_BANDS),
                Layer::Bass => (
                    klangbild_core::BASS_FFT_SIZE,
                    klangbild_core::bass_bins(RATE),
                ),
            };
            let axis = match layer {
                Layer::Mel => FrequencyAxis::Mel {
                    min: min_hz,
                    max: max_hz,
                },
                _ => frequency_axis(scale, min_hz, max_hz, RATE),
            };
            let projection = Projection {
                axis,
                time: TimeAxis {
                    edge: 0.0,
                    span: 1.0,
                },
            };
            for (contrast, tilt) in [(1.0, 0.0), (0.5, 3.0), (2.0, -3.0), (1.0, 3.0), (0.7, 0.0)] {
                for blend in [false, true] {
                    if blend && layer != Layer::Stft {
                        continue;
                    }
                    let view = Spectrum {
                        contrast,
                        tilt,
                        scale,
                        min_db: -100.0,
                        ..Spectrum::default()
                    };
                    let size = Picture::SIZE.map(|it| it as f32);
                    let picture = projection.picture(&view, size, fft, RATE);
                    for (index, palette) in Palette::ALL.iter().enumerate() {
                        for theme in [Theme::Dark, Theme::Light] {
                            let is_light = theme == Theme::Light;
                            let uniforms = HistoryView {
                                palette: palette_row(*palette, theme),
                                blend: [f32::from(blend), f32::from(is_light)],
                                ..picture
                            };
                            let levels = |bin: usize, row: usize| {
                                -112.0 + ((bin * 7 + row * 11 + index) % 124) as f32
                            };
                            let shown = screen.draw(uniforms, bins, levels);
                            let lut = crate::theme::lut(*palette, theme);
                            for (at, (level, side, pixel)) in shown.into_iter().enumerate() {
                                let y = at / Picture::SIZE[0];
                                let hz = axis.hz(1.0 - (y as f32 + 0.5) / size[1]);
                                let unit = formula(&view, level, hz);
                                let expected = if blend {
                                    mid_side_colour(side.unwrap_or(0.5), unit, is_light)
                                        .map(|it| it * 255.0)
                                } else {
                                    let place = unit * 255.0;
                                    let [a, b] = [place.floor(), (place.floor() + 1.0).min(255.0)]
                                        .map(|it| lut[it as usize].to_array());
                                    std::array::from_fn(|it| {
                                        let (a, b) = (f32::from(a[it]), f32::from(b[it]));
                                        a + (b - a) * place.fract()
                                    })
                                };
                                for (is, expected) in pixel.into_iter().zip(expected) {
                                    let off = (f32::from(is) - expected).abs();
                                    if off > worst.0 {
                                        let what = format!(
                                            "{layer:?} {contrast} {tilt} {blend} {palette:?} \
                                             {theme:?} at {at}: {pixel:?} for {expected}"
                                        );
                                        worst = (off, what);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        println!("worst difference in 1/255: {worst:?}");
        assert!(worst.0 <= 1.0, "{worst:?}");
    }

    #[test]
    fn contrast_and_tilt_are_saved_only_if_they_are_set() {
        use serde_json::json;
        for (saved, issues) in [
            (json!({ "contrast": 0.5, "tilt": -3.0 }), &[][..]),
            (json!({ "contrast": 2.0, "tilt": 0.0 }), &[]),
            (
                json!({ "contrast": 0.4, "tilt": 3.5 }),
                &["contrast", "tilt"],
            ),
            (json!({ "contrast": "much", "tilt": 1.0 }), &["contrast"]),
        ] {
            let (mut own, mut other) = (Vec::new(), Vec::new());
            let view: Spectrum = crate::lenient::read(&saved, &mut own);
            let bass: Bass = crate::lenient::read(&saved, &mut other);
            for (view, written, found) in [
                (&view, serde_json::to_value(&view).unwrap(), own),
                (&bass.0, serde_json::to_value(&bass).unwrap(), other),
            ] {
                let mut found = found;
                found.sort();
                assert_eq!(found, issues, "{saved}");
                let kept = |key: &str, usual: f32| {
                    let value = saved[key].as_f64().filter(|_| !issues.contains(&key));
                    value.map(|it| it as f32).filter(|it| *it != usual)
                };
                assert_eq!(view.contrast, kept("contrast", 1.0).unwrap_or(1.0));
                assert_eq!(view.tilt, kept("tilt", 0.0).unwrap_or(0.0));
                for (key, usual) in [("contrast", 1.0), ("tilt", 0.0)] {
                    let written = written.get(key).map(|it| it.as_f64().unwrap() as f32);
                    assert_eq!(written, kept(key, usual), "{key} of {saved}");
                }
            }
        }
    }
}
