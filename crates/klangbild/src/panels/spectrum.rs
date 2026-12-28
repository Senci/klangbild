//! Spectrogram, Mel view and the slow, fine view of the bass.

use std::sync::Arc;

use bytemuck::Zeroable as _;
use eframe::egui::{Align, Align2, Rect, Sense, Stroke, Ui, pos2, text::LayoutJob, vec2};
use klangbild_core::{BASS_TOP_HZ, Series};

use super::{
    PanelCx, Readout, colours, faint, hint,
    history::{
        Age, CLEARED, TimeAxis, layout, longest, name_parts, navigate, ruler, span_setting,
        tell_cleared, tell_forgotten, tell_size,
    },
    label, notice, pixel_at, pixels, tag_beside,
};
use crate::{
    axis::{FREQUENCIES, FrequencyAxis, highest_start, lowest_end, mel_limits, shown_range},
    cursor::{Cursor, Found, Mark, When},
    layout::{PanelId, Side},
    live::{Layer, Peak, STORED_DB, Signal},
    render::{
        Bins, HistoryPaint, HistoryView, PairReading, Scan, Source, mid_side_colour, palette_row,
        premultiplied,
    },
    settings::{
        Bass, ChannelMode, Choice as _, FFT_SIZES, LEAST_DB, LEVELS, Palette, Scale, Spectrum,
    },
    theme::font,
    time::{Column, Gap, Moment, Part},
    widgets::{
        Look, choose, hertz, hertz_apart, hertz_between, hertz_short, musical_note, number,
        section, segmented, setting, slider, toggle, with_note,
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
    fn new(view: &Spectrum, layer: Layer, signal: &Signal, linked: bool) -> Self {
        let rate = signal.sample_rate();
        Self {
            axis: if layer == Layer::Mel {
                let [min, max] = shown_range([view.min_hz, view.max_hz], mel_limits(rate));
                FrequencyAxis::Mel { min, max }
            } else {
                frequency_axis(view.scale, view.min_hz, view.max_hz, rate)
            },
            time: TimeAxis::for_panel(view.seconds, signal, linked),
        }
    }

    /// What the shader needs to draw this, without its palette.
    fn picture(view: &Spectrum, size: [f32; 2]) -> HistoryView {
        let (stored_low, stored_high) = STORED_DB;
        let whole = stored_high - stored_low;
        let range = view.max_db - view.min_db;
        // A low contrast makes much of very little right above the darkest level, so there it has to
        // be the level exactly as `dequantize` has it. Without contrast and tilt it is 0.002 dB off
        // at most, which no colour shows, and every picture stays the same bit for bit.
        let (decibels, first) = if view.contrast == 1.0 && view.tilt == 0.0 {
            (whole / 65_535.0, stored_low)
        } else {
            let decibels = whole / 65_534.0;
            (decibels, stored_low - decibels)
        };
        HistoryView {
            size,
            level_scale: decibels / range,
            level_offset: (first - view.min_db) / range,
            tilt: view.tilt / range,
            contrast: view.contrast,
            ..HistoryView::zeroed()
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
pub fn parts<'a>(view: &Spectrum, layer: Layer, signal: &'a Signal, linked: bool) -> Vec<Part<'a>> {
    let projection = Projection::new(view, layer, signal, linked);
    signal.timeline.parts(&projection.time.strip(1.0))
}

pub fn mark(view: &Spectrum, layer: Layer, signal: &Signal, linked: bool, cursor: &Cursor) -> Mark {
    let projection = Projection::new(view, layer, signal, linked);
    let when = |moment| projection.time.when(&signal.timeline, moment);
    let time = cursor.moment.map(when);
    Mark {
        pass: None,
        time: time.unwrap_or_default(),
        hz: mark_hz(projection.axis, cursor.hz),
    }
}

/// One hundredth of the picture, but never less than one row. Time without rows is stepped over.
pub fn step(
    view: &Spectrum,
    layer: Layer,
    signal: &Signal,
    linked: bool,
    from: Mark,
    side: Side,
) -> (Option<Moment>, Option<[f32; 2]>) {
    let projection = Projection::new(view, layer, signal, linked);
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
    let projection = Projection::new(view, layer, cx.live.seen(cx.link.linked), cx.link.linked);
    let axis = projection.axis;
    let palette = view.palette.unwrap_or(cx.settings.appearance.palette);

    let shown = if blend {
        klangbild_core::Projection::Mid
    } else {
        view.channel.projection()
    };
    let side = blend.then_some(klangbild_core::Projection::Side);
    let ring = cx.live.seen(cx.link.linked).ring(shown, layer);
    let (total, refused) = {
        let ring = ring.lock().expect("never poisoned");
        (ring.total(), ring.refused.contains(&(panel, 0)))
    };
    let fft = cx.live.seen(cx.link.linked).fft_size(layer);
    let size = pixels(ui, plot);
    let bins = Bins {
        axis,
        count: ring.lock().expect("never poisoned").bins(),
        fft,
        rate,
    };
    let scan = scan(ui, bins, size[1] as usize);
    let uniforms = HistoryView {
        palette: palette_row(palette, cx.theme),
        blend: [
            f32::from(blend),
            f32::from(cx.theme == eframe::egui::Theme::Light),
        ],
        gap: premultiplied(tokens.text_faint.gamma_multiply(0.35)),
        ..Projection::picture(view, size)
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
        strip: 0,
        ring: Arc::clone(ring),
        side: side.map(|side| Arc::clone(signal.ring(side, layer))),
        total,
        columns: columns.clone(),
        scan: Arc::clone(&scan),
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
    super::history::local_grid(ui, plot, &projection.time, cx);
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
    let read = hovered.or(steered).map(|(_, pixel)| {
        let signal = cx.live.seen(cx.link.linked);
        Reading::at(signal, layer, (shown, side), &scan, &columns, pixel)
    });
    if let Some(read) = &read {
        // The time is that of the row.
        position = read.row.or(position);
        let timeline = &cx.live.seen(cx.link.linked).timeline;
        cx.link.found(Found {
            moment: read.row.and_then(|row| timeline.moment(row)),
            hz: read.own_bin().map(|bin| bins.hz(bin) as f32),
        });
    }
    let Some(((at, pixel), read)) = hovered.or(steered).zip(read) else {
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
    let Reading {
        pair, peak, source, ..
    } = read;
    // The channel at that moment, which can be of another source than the newest one. A border is
    // of none.
    let mono = position.and_then(|at| timeline.is_mono_at(at));
    let mut readout = Readout::default();
    readout.channel(mono.and_then(|mono| name(view, layer, mono)));
    // The bin that has the level. What lies between two of them is no peak of its own, so there only
    // the cursor has a note.
    let is_mel = layer == Layer::Mel;
    let step = match layer {
        Layer::Bass => 0.1,
        _ => rate as f32 / fft as f32,
    };
    let name = |hz: f32| {
        if is_mel {
            hertz(hz)
        } else {
            hertz_apart(hz, step)
        }
    };
    let mut note = musical_note(hz);
    match source {
        Some(Source {
            bins: [low, high],
            is_own,
            ..
        }) => {
            let [low, high] = [low, high].map(|bin| bins.hz(bin) as f32);
            if low == high {
                let nearest = match (is_own, is_mel) {
                    (true, _) => "",
                    (false, true) => "nearest band ",
                    (false, false) => "nearest bin ",
                };
                readout.add(format!("{nearest}{}", name(low)));
                note = musical_note(low);
            } else {
                let step = if is_mel { 1.0 } else { step };
                let range = hertz_between([low, high], step);
                readout.add(format!("between {range}"));
                readout.short(range.replace(" and ", "\u{2013}"));
                let cursor = match layer {
                    Layer::Bass => hertz_apart(hz, 0.1),
                    _ => hertz(hz),
                };
                readout.detail(format!("Cursor {}", with_note(cursor, hz)));
                note = None;
            }
        }
        // There is nothing but the place.
        None if layer == Layer::Bass => readout.add(hertz_apart(hz, 0.1)),
        None => readout.add(hertz(hz)),
    }
    let unit = if is_mel { "dB in band" } else { "dBFS" };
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
    if let Some(note) = note {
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

/// What a pixel shows, and where that comes from.
struct Reading {
    pair: Option<PairReading>,
    peak: Peak,
    source: Option<Source>,
    /// Place of the row that has the level. `None` if it is between two of them.
    row: Option<f64>,
}

impl Reading {
    /// `projection` is what the picture shows, and Side for a blend.
    fn at(
        signal: &Signal,
        layer: Layer,
        (projection, side): (
            klangbild_core::Projection,
            Option<klangbild_core::Projection>,
        ),
        scan: &Scan,
        columns: &[Column],
        pixel: [usize; 2],
    ) -> Self {
        let own = signal.ring(projection, layer);
        let ring = own.lock().expect("never poisoned");
        let (pair, peak, source) = if let Some(side) = side {
            let side = signal.ring(side, layer);
            // Mono-only histories can be aliases. Never lock the same mutex twice.
            let pair = if Arc::ptr_eq(own, side) {
                scan.read_pair(&ring, &ring, columns, pixel)
            } else {
                let side = side.lock().expect("never poisoned");
                scan.read_pair(&ring, &side, columns, pixel)
            };
            let (peak, source) = (pair.peak, pair.source);
            (Some(pair), peak, source)
        } else {
            let read = scan.read(&ring, columns, pixel);
            (None, read.peak, read.source)
        };
        let after = source.and_then(|it| it.row);
        let centre = |after| {
            let timeline = &signal.timeline;
            timeline.centre_in(layer.series(), columns[pixel[0]], after)
        };
        Self {
            pair,
            peak,
            source,
            row: after.and_then(centre),
        }
    }

    /// The bin that has the level, if it is in the pixel.
    fn own_bin(&self) -> Option<usize> {
        self.source.filter(|it| it.is_own).map(|it| it.bins[0])
    }
}

/// Which bins the lines of a picture show. It is kept until the range or the height changes.
pub(super) fn scan(ui: &Ui, bins: Bins, height: usize) -> Arc<Scan> {
    let id = ui.scope_id().with("scan");
    let known = ui.data(|data| data.get_temp::<Arc<Scan>>(id));
    let known = known.filter(|scan| scan.is_for(&bins, height));
    known.unwrap_or_else(|| {
        let scan = Arc::new(Scan::new(bins, height));
        ui.data_mut(|data| data.insert_temp(id, Arc::clone(&scan)));
        scan
    })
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

    use klangbild_core::{Event, MEL_BANDS};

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
            pass: None,
            moment,
            hz: Some([440.0; 2]),
            panel: 0,
            window: 1,
            linked: true,
            by_key: false,
            found: Default::default(),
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
                    let mark = mark(&view, layer, signal, false, &cursor);
                    let When::At(position) = mark.time else {
                        panic!("{seconds} s: {mark:?}");
                    };
                    let projection = Projection::new(&view, layer, signal, false);
                    let plot = Rect::from_min_size(pos2(50.0, 20.0), vec2(width, 200.0));
                    let ring = signal.ring(Default::default(), layer).lock().unwrap();
                    let bins = Bins {
                        axis: projection.axis,
                        count: ring.bins(),
                        fft: signal.fft_size(layer),
                        rate: 48_000,
                    };
                    let picture = Scan::new(bins, 200);
                    let strip = projection.time.strip(width);
                    let columns = signal.timeline.columns(layer.series(), &strip);
                    let column = strip.column(position).unwrap();
                    let level = picture.read(&ring, &columns, [column, 100]).peak.level;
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
        let bins = Bins {
            axis,
            count: MEL_BANDS,
            fft: 2048,
            rate: 48_000,
        };
        assert!((bins.place(1505.69) - 26.0).abs() < 0.001);
        assert_eq!(bins.place(1500.0).round(), 26.0);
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
            let kind = Bins {
                axis,
                count: bins,
                fft,
                rate: RATE,
            };
            for (contrast, tilt) in [(1.0, 0.0), (0.5, 3.0), (2.0, -3.0), (1.0, 3.0), (0.7, 0.0)] {
                let ranges = [[-100.0, 0.0], [-90.0, -80.0]];
                for (blend, [min_db, max_db]) in [false, true]
                    .into_iter()
                    .flat_map(|it| ranges.map(|range| (it, range)))
                {
                    if blend && layer != Layer::Stft {
                        continue;
                    }
                    let view = Spectrum {
                        contrast,
                        tilt,
                        scale,
                        min_db,
                        max_db,
                        ..Spectrum::default()
                    };
                    let size = Picture::SIZE.map(|it| it as f32);
                    let picture = Projection::picture(&view, size);
                    for (index, palette) in Palette::ALL.iter().enumerate() {
                        for theme in [Theme::Dark, Theme::Light] {
                            let is_light = theme == Theme::Light;
                            let uniforms = HistoryView {
                                palette: palette_row(*palette, theme),
                                blend: [f32::from(blend), f32::from(is_light)],
                                ..picture
                            };
                            let levels = |bin: usize, row: usize| {
                                let some = ((bin * 7 + row * 11 + index) % 124) as f32;
                                // All levels, or those right at the darkest colour, where a low
                                // contrast makes much of very little.
                                if max_db == 0.0 {
                                    -112.0 + some
                                } else {
                                    min_db + (some - 40.0) * 0.002
                                }
                            };
                            let scan = Scan::new(kind, Picture::SIZE[1]);
                            let shown = screen.draw(uniforms, scan, bins, levels);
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
                                            "{layer:?} {contrast} {tilt} {min_db} {blend} {palette:?} \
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

    /// A kind of picture, with a place for each tone that is worked out here once more.
    #[derive(Clone, Copy, Debug)]
    struct Setup {
        layer: Layer,
        axis: FrequencyAxis,
        fft: usize,
    }

    const RATE: u32 = 48_000;

    impl Setup {
        fn new(layer: Layer, scale: Scale, fft: usize, [min, max]: [f32; 2]) -> Self {
            let axis = match layer {
                Layer::Mel => FrequencyAxis::Mel { min, max },
                _ => FrequencyAxis::new(scale, min, max),
            };
            Self { layer, axis, fft }
        }

        fn bins(&self) -> usize {
            match self.layer {
                Layer::Mel => MEL_BANDS,
                Layer::Bass => klangbild_core::bass_bins(RATE),
                Layer::Stft => self.fft / 2 + 1,
            }
        }

        fn hz(&self, bin: usize) -> f64 {
            match self.layer {
                // Corners in equal steps of ln(700 + f) from 20 Hz to 20 kHz.
                Layer::Mel => 720.0 * (20_700.0_f64 / 720.0).powf((bin + 1) as f64 / 81.0) - 700.0,
                _ => bin as f64 * f64::from(RATE) / self.fft as f64,
            }
        }

        /// The pixel that a frequency is in, from the top. What is on the line between two of them
        /// is in the upper one, and both ends of the range are in the picture.
        fn pixel(&self, hz: f64, height: usize) -> Option<usize> {
            let ([min, max], place): ([f32; 2], fn(f64) -> f64) = match self.axis {
                FrequencyAxis::Linear { min, max } => ([min, max], |hz| hz),
                FrequencyAxis::Log { min, max } => ([min, max], f64::ln),
                FrequencyAxis::Mel { min, max } => ([min, max], |hz| (700.0 + hz).ln()),
            };
            // As exactly as a limit can be set.
            let is = |a: f64, b: f32| (a - f64::from(b)).abs() <= a * 1e-7;
            let [low, high] = [min, max].map(|it| place(f64::from(it)));
            let y = (high - place(hz)) / (high - low) * height as f64;
            let near = y.round();
            let y = if (y - near).abs() < 1e-5 { near } else { y };
            if is(hz, max) {
                Some(0)
            } else if is(hz, min) {
                Some(height - 1)
            } else {
                (y > 0.0 && y <= height as f64).then(|| y.ceil() as usize - 1)
            }
        }

        /// What the analysis has for one loud thing: a bin alone, or a sine of -10 dBFS.
        fn row(&self, tone: Tone) -> Vec<f32> {
            let bins = self.bins();
            match tone {
                Tone::Bin(loud) => (0..bins)
                    .map(|bin| if bin == loud { -10.0 } else { -90.0 })
                    .collect(),
                Tone::Sine(hz) => {
                    let at = hz * self.fft as f64 / f64::from(RATE);
                    let power = |bin: usize| 0.1 * hann(bin as f64 - at).powi(2);
                    let level = |power: f64| 10.0 * power.max(1e-11).log10() as f32;
                    if self.layer != Layer::Mel {
                        return (0..bins).map(|bin| level(power(bin))).collect();
                    }
                    let corner = |index: usize| if index == 0 { 20.0 } else { self.hz(index - 1) };
                    let all: Vec<_> = (0..=self.fft / 2).map(power).collect();
                    let band = |band: usize| {
                        let [a, b, c] = [band, band + 1, band + 2].map(corner);
                        let sum = all.iter().enumerate().map(|(bin, power)| {
                            let hz = bin as f64 * f64::from(RATE) / self.fft as f64;
                            power * ((hz - a) / (b - a)).min((c - hz) / (c - b)).max(0.0)
                        });
                        level(sum.sum())
                    };
                    (0..bins).map(band).collect()
                }
            }
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Tone {
        Bin(usize),
        Sine(f64),
    }

    /// Amplitude of a sine so many bins beside its frequency, through a periodic Hann window.
    fn hann(off: f64) -> f64 {
        let x = std::f64::consts::PI * off;
        if off.abs() < 1e-9 {
            1.0
        } else if (off.abs() - 1.0).abs() < 1e-9 {
            0.5
        } else {
            (x.sin() / (x * (1.0 - off * off))).abs()
        }
    }

    #[test]
    fn a_sine_through_the_window_has_these_levels() {
        let (size, at) = (1024, 100.3);
        let turn =
            |bin: f64, index: usize| 2.0 * std::f64::consts::PI * bin * index as f64 / size as f64;
        for bin in 96..106 {
            let (mut re, mut im) = (0.0, 0.0);
            for index in 0..size {
                let sample = (0.5 - 0.5 * turn(1.0, index).cos()) * (turn(at, index) + 0.7).sin();
                re += sample * turn(bin as f64, index).cos();
                im -= sample * turn(bin as f64, index).sin();
            }
            // The window has a sum of half its length.
            let measured = f64::hypot(re, im) * 4.0 / size as f64;
            assert!((measured - hann(bin as f64 - at)).abs() < 1e-3, "{bin}");
        }
    }

    /// Everything that can go wrong with the bins of a picture: heights, ranges and kinds.
    fn setups() -> Vec<(Setup, Vec<usize>)> {
        let all = |setup| {
            (
                setup,
                vec![36, 56, 96, 133, 185, 234, 260, 349, 369, 420, 640, 900],
            )
        };
        let (log, linear) = (Scale::Log, Scale::Linear);
        let (stft, usual) = (Layer::Stft, [30.0, 20_000.0]);
        // Band 26 is centred at 1505.69 Hz, see signal.md.
        let mel = Setup::new(Layer::Mel, log, 2048, usual);
        assert!((mel.hz(26) - 1505.69).abs() < 0.01);
        let band = |band: usize| Setup::new(Layer::Mel, log, 2048, usual).hz(band) as f32;
        vec![
            all(Setup::new(stft, log, 2048, usual)),
            all(Setup::new(stft, linear, 2048, usual)),
            all(Setup::new(stft, log, 8192, usual)),
            all(Setup::new(Layer::Mel, log, 2048, [20.0, 20_000.0])),
            all(Setup::new(
                Layer::Bass,
                log,
                klangbild_core::BASS_FFT_SIZE,
                [20.0, 300.0],
            )),
            // Places exactly between two pixels.
            (
                Setup::new(stft, linear, 2048, [100.0, 4000.0]),
                vec![78, 117, 156, 234, 312, 468],
            ),
            (
                Setup::new(stft, log, 2048, [500.0, 1500.0]),
                vec![101, 202, 505],
            ),
            // Bins exactly on both ends.
            (
                Setup::new(stft, linear, 2048, [750.0, 12_000.0]),
                vec![76, 150, 300, 900],
            ),
            (
                Setup::new(stft, linear, 1024, [750.0, 24_000.0]),
                vec![100, 450],
            ),
            (
                Setup::new(stft, log, 2048, [1500.0, 6000.0]),
                vec![40, 150, 300, 900],
            ),
            (
                Setup::new(Layer::Bass, linear, 16_384, [93.75, 187.5]),
                vec![20, 64, 300],
            ),
            (
                Setup::new(Layer::Mel, log, 2048, [band(20), band(60)]),
                vec![30, 80, 333],
            ),
        ]
    }

    /// Bins to look at in a picture: those at its ends, and some all over it.
    fn some_bins(setup: &Setup) -> Vec<usize> {
        let inside = |bin: &usize| setup.pixel(setup.hz(*bin), 1).is_some();
        let all: Vec<_> = (0..setup.bins()).filter(inside).collect();
        let step = (all.len() / 26).max(1);
        let mut some: Vec<_> = all.iter().copied().step_by(step).collect();
        some.extend(all.iter().rev().take(3).chain(all.iter().take(3)));
        some.sort_unstable();
        some.dedup();
        some
    }

    #[test]
    fn every_pixel_has_the_level_that_is_read_there() {
        use crate::{render::tests::Picture, theme::lut};
        use eframe::egui::Theme;
        let Some(mut screen) = Picture::new() else {
            eprintln!("skipped: no Vulkan device");
            return;
        };
        let grey = lut(Palette::Mono, Theme::Dark).map(|it| it.to_array());
        // The level that a colour stands for, in steps of a third of a dB.
        let seen = |pixel: [u8; 3]| {
            let far = |at: &usize| {
                (0..3)
                    .map(|c| u32::from(grey[*at][c].abs_diff(pixel[c])))
                    .sum::<u32>()
            };
            (0..grey.len()).min_by_key(far).unwrap() as f32 / 255.0 * 100.0 - 100.0
        };
        let view = Spectrum {
            min_db: -100.0,
            ..Spectrum::default()
        };
        // Between colour and reading, and between reading and tone in its own pixel.
        let mut worst = [
            [(0.0_f32, String::new()), (0.0, String::new())],
            [(0.0, String::new()), (0.0, String::new())],
        ];
        let (mut checked, mut wrong) = (0, [0; 2]);
        for (setup, heights) in setups() {
            let bins = some_bins(&setup);
            for height in heights {
                for kind in 0..2 {
                    let tone = |bin: usize| match kind {
                        0 => Tone::Bin(bin),
                        // Every other one lies between two bins.
                        _ => Tone::Sine(
                            setup.hz(bin) + (bin % 2) as f64 * 0.37 * 48_000.0 / setup.fft as f64,
                        ),
                    };
                    for blend in [false, true] {
                        if blend && setup.layer != Layer::Stft {
                            continue;
                        }
                        for bins in bins.chunks(Picture::SIZE[0]) {
                            let rows: Vec<_> =
                                bins.iter().map(|bin| setup.row(tone(*bin))).collect();
                            let level = |bin: usize, row: usize| {
                                let row = &rows[row.min(rows.len() - 1)];
                                row[bin.min(row.len() - 1)]
                            };
                            let shown = shown(&mut screen, &setup, &view, height, blend, &level);
                            for (at, (level, share, pixel)) in shown.into_iter().enumerate() {
                                let [x, y] = [at % Picture::SIZE[0], at / Picture::SIZE[0]];
                                let what = || {
                                    format!(
                                        "{setup:?} {height} bin {} {kind} {blend} y {y}: {level}",
                                        bins[x.min(bins.len() - 1)]
                                    )
                                };
                                let off = if blend {
                                    let unit = ((level + 100.0) / 100.0).clamp(0.0, 1.0);
                                    let expected =
                                        mid_side_colour(share.unwrap_or(0.5), unit, false);
                                    let off = |c: usize| {
                                        (f32::from(pixel[c]) / 255.0 - expected[c]).abs() * 100.0
                                    };
                                    (0..3).map(off).fold(0.0, f32::max)
                                } else {
                                    (seen(pixel) - level.max(-100.0)).abs()
                                };
                                checked += 1;
                                wrong[kind] += usize::from(off > 1.0);
                                if off > worst[kind][0].0 {
                                    worst[kind][0] = (off, what());
                                }
                                if blend
                                    || x >= bins.len()
                                    || setup.pixel(setup.hz(bins[x]), height) != Some(y)
                                {
                                    continue;
                                }
                                let loudest = rows[x].iter().copied().fold(f32::MIN, f32::max);
                                let off = (loudest - level).abs();
                                if off > worst[kind][1].0 {
                                    worst[kind][1] = (off, what());
                                }
                            }
                        }
                    }
                }
            }
        }
        for (kind, worst) in ["one bin", "a sine"].iter().zip(&worst) {
            println!("{kind}: colour against reading {:?}", worst[0]);
            println!(
                "{kind}: reading against the tone in its pixel {:?}",
                worst[1]
            );
        }
        println!("{wrong:?} of {checked} pixels read another level than they show");
        assert!(
            worst.iter().all(|it| it[0].0 < 1.0 && it[1].0 < 0.01),
            "{worst:#?}"
        );
    }

    fn shown(
        screen: &mut crate::render::tests::Picture,
        setup: &Setup,
        view: &Spectrum,
        height: usize,
        blend: bool,
        level: &dyn Fn(usize, usize) -> f32,
    ) -> Vec<(f32, Option<f32>, [u8; 3])> {
        use crate::render::tests::Picture;
        let size = [Picture::SIZE[0] as f32, height as f32];
        let uniforms = HistoryView {
            palette: palette_row(Palette::Mono, eframe::egui::Theme::Dark),
            blend: [f32::from(blend), 0.0],
            ..Projection::picture(view, size)
        };
        let bins = Bins {
            axis: setup.axis,
            count: setup.bins(),
            fft: setup.fft,
            rate: RATE,
        };
        let scan = Scan::new(bins, height);
        screen.draw(uniforms, scan, setup.bins(), level)
    }

    #[test]
    fn the_table_of_bins_is_only_made_for_another_range_or_height() {
        use crate::{app::tests::Bench, cursor::tests, layout::MAIN, render::BUILT};
        use klangbild_core::Channels;
        use serde_json::json;
        let mut bench = Bench::new("table");
        let root = tests::split("column", tests::tabs("spectrogram"), tests::tabs("mel"));
        bench.arrange(json!({ "windows": [
            { "number": 1, "root": root },
            { "number": 2, "root": tests::tabs("bass") },
        ] }));
        bench.feed(vec![tests::named("Deck", 1, Channels::Stereo)]);
        let made = |bench: &mut Bench| {
            let before = BUILT.get();
            for _ in 0..5 {
                bench.pass(MAIN, Vec::new());
                bench.pass(2, Vec::new());
            }
            BUILT.get() - before
        };
        made(&mut bench);
        let id = tests::panel(&bench, MAIN, 0);
        let set = |bench: &mut Bench, change: fn(&mut Spectrum)| {
            let panel = bench.app.workspace.panel_mut(id).unwrap();
            let crate::layout::View::Spectrogram(view) = &mut panel.view else {
                unreachable!()
            };
            change(view);
        };
        // Rows that arrive, colours, time and the pointer need no other one.
        for at in 0..20 {
            bench.feed(vec![Event::Spectrum(row(1, 2048 + at * 512, -20.0))]);
            assert_eq!(made(&mut bench), 0);
        }
        set(&mut bench, |view| {
            (view.tilt, view.contrast, view.min_db) = (3.0, 0.5, -70.0)
        });
        assert_eq!(made(&mut bench), 0);
        set(&mut bench, |view| view.seconds = 3.0);
        assert_eq!(made(&mut bench), 0);
        let over = vec2(300.0, 200.0).to_pos2();
        bench.pass(MAIN, vec![eframe::egui::Event::PointerMoved(over)]);
        assert_eq!(made(&mut bench), 0);
        set(&mut bench, |view| view.max_hz = 4000.0);
        assert_eq!(made(&mut bench), 1);
        set(&mut bench, |view| view.scale = Scale::Linear);
        assert_eq!(made(&mut bench), 1);
        bench.size = Some(vec2(700.0, 500.0));
        assert_eq!(made(&mut bench), 3, "all of them have another height");
        bench.size = Some(vec2(500.0, 500.0));
        assert_eq!(made(&mut bench), 0, "only the width");
    }

    #[test]
    fn both_ends_of_a_range_belong_to_it() {
        let own = |axis, fft, count, height| {
            let bins = Bins {
                axis,
                count,
                fft,
                rate: RATE,
            };
            let scan = Scan::new(bins, height);
            let [top, bottom] = [0, height - 1].map(|y| scan.line(y).own());
            // Every bin of the range is in one line, and in no second one.
            let all: usize = scan.lines.iter().map(|line| line.own().len()).sum();
            assert_eq!(all, top.end - bottom.start, "{axis:?} {height}");
            [bottom.start, top.end - 1]
        };
        for height in [1, 2, 7, 40, 150, 300, 449, 450, 900, 2160] {
            for (fft, factor) in [(1024, 1), (2048, 2), (8192, 8)] {
                for [min, max] in [[32, 512], [64, 256], [1, 200], [101, 303], [219, 393]] {
                    let hz = |bin: usize| (bin as f64 * 46.875) as f32;
                    for scale in [Scale::Linear, Scale::Log] {
                        let axis = FrequencyAxis::new(scale, hz(min), hz(max));
                        let found = own(axis, fft, fft / 2 + 1, height);
                        assert_eq!(found, [min * factor, max * factor], "{axis:?} {height}");
                        // The next ones that can be set outside of a bin leave it out.
                        let (min, max) = (hz(min) * 1.00001, hz(max) * 0.99999);
                        let axis = FrequencyAxis::new(scale, min, max);
                        let inside = own(axis, fft, fft / 2 + 1, height);
                        assert_eq!(inside, [found[0] + 1, found[1] - 1], "{axis:?} {height}");
                    }
                }
            }
            for [low, high] in [[0, 79], [20, 60], [33, 41]] {
                let mel = Setup::new(Layer::Mel, Scale::Log, 2048, [20.0, 20_000.0]);
                let [min, max] = [low, high].map(|band| mel.hz(band) as f32);
                let found = own(FrequencyAxis::Mel { min, max }, 2048, MEL_BANDS, height);
                assert_eq!(found, [low, high], "Mel {height}");
            }
        }
    }

    use crate::{
        app::tests::Bench,
        cursor::tests::{heard, lines, named, panel, plot},
        layout::MAIN,
    };
    use eframe::egui::{Event as Input, Pos2};
    use serde_json::json;

    /// A frozen picture of one kind, and a linked Mel view in another window.
    struct Still {
        bench: Bench,
        seconds: f64,
        name: &'static str,
        /// Centre of each row.
        rows: Vec<u64>,
    }

    impl Still {
        /// `level` is that of a bin in a row. In a blend it is that of Mid, and Side is silent.
        fn new(
            kind: &str,
            setup: Setup,
            seconds: f64,
            level: impl Fn(usize, usize) -> f32,
        ) -> Self {
            let (min_hz, max_hz) = (setup.axis.hz(0.0), setup.axis.hz(1.0));
            let is_linear = matches!(setup.axis, FrequencyAxis::Linear { .. });
            let mut settings = json!({
                "min_hz": min_hz.round(), "max_hz": max_hz.round(), "seconds": seconds,
                "scale": if is_linear { "linear" } else { "log" },
            });
            let name = match kind {
                "blend" if is_linear => "Mid + Side \u{b7} Spectrogram (linear)",
                "blend" => "Mid + Side \u{b7} Spectrogram",
                "mel" => "Mel",
                "bass" => "Bass",
                _ if is_linear => "Spectrogram (linear)",
                _ => "Spectrogram",
            };
            if kind == "blend" {
                settings["mid_side"] = json!(true);
            }
            let kind = if kind == "blend" { "spectrogram" } else { kind };
            // Each one has a folder of its own.
            static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let number = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let mut bench = Bench::new(&format!("found-{number}"));
            bench.ctx.enable_accesskit();
            bench.app.document.settings.appearance.headers = crate::settings::Headers::Hidden;
            let root = json!({ "tabs": [{ "kind": kind, "settings": settings }], "active": 0 });
            let same = json!({ "min_hz": 20.0, "seconds": seconds });
            let linked = json!({ "tabs": [{ "kind": "mel", "settings": same }], "active": 0 });
            bench.arrange(json!({ "windows": [
                { "number": 1, "root": root }, { "number": 2, "root": linked },
            ] }));
            bench.pass(MAIN, Vec::new());
            let mut events = vec![named("Deck", 1, klangbild_core::Channels::Stereo)];
            let is_bass = setup.layer == Layer::Bass;
            let hop = if is_bass { 2048 } else { 512 };
            let mut rows = Vec::new();
            for index in 0..(1.1 * seconds * 48_000.0) as u64 / hop {
                let centre = setup.fft as u64 / 2 + index * hop;
                rows.push(centre);
                let row_at = index as usize;
                let levels = |by: f32| -> Arc<[f32]> {
                    (0..setup.bins())
                        .map(|bin| level(bin, row_at) + by)
                        .collect()
                };
                use klangbild_core::Projection::{Mid, Side, Stereo};
                let kinds = [(Stereo, 0.0), (Mid, 0.0), (Side, -200.0)];
                let mut event = if is_bass {
                    crate::panels::bass::bass(1, index..index + 1, &kinds).remove(0)
                } else {
                    Event::Spectrum(crate::live::tests::row_of(1, centre, &kinds))
                };
                let Event::Spectrum(row) = &mut event else {
                    unreachable!()
                };
                row.fft_size = setup.fft;
                for (spectrum, (_, by)) in row.spectra.iter_mut().zip(kinds) {
                    match setup.layer {
                        Layer::Mel => spectrum.mel_db = levels(by),
                        _ => spectrum.stft_db = levels(by),
                    }
                }
                events.push(event);
            }
            bench.feed(events);
            for _ in 0..80 {
                bench.pass(MAIN, Vec::new());
            }
            bench.act(crate::action::Action::Freeze);
            bench.settle();
            bench.app.notice = None;
            Self {
                bench,
                seconds,
                name,
                rows,
            }
        }

        /// Where the picture is, and how many pixels it has.
        fn plot(&mut self) -> (Rect, [usize; 2]) {
            // It would lie on the picture.
            self.bench.app.notice = None;
            let plot = plot(&self.bench.pass(MAIN, Vec::new()).0, 0);
            let size = plot.size() * self.bench.scale;
            (plot, [size.x.round() as usize, size.y.round() as usize])
        }

        fn strip(&self, width: usize) -> crate::time::Strip {
            let feed = self.bench.feed_lock();
            let edge = feed.live.seen(true).edge;
            crate::time::Strip::new(edge, self.seconds * 48_000.0, width)
        }

        fn point(&mut self, plot: Rect, [x, y]: [usize; 2]) -> Pos2 {
            let to = plot.min + vec2(x as f32 + 0.5, y as f32 + 0.5) / self.bench.scale;
            self.bench.pass(MAIN, vec![Input::PointerMoved(to)]);
            to
        }

        /// What the linked panel in the other window marks.
        fn linked(&self) -> (f64, f32) {
            let id = panel(&self.bench, 2, 0);
            let mut panels = self.bench.app.workspace.panels();
            let other = panels.find(|it| it.id == id).unwrap();
            let feed = self.bench.feed_lock();
            let mark = crate::panels::mark(other, &feed.live, self.bench.app.cursor.as_ref());
            drop(feed);
            let When::At(position) = mark.time else {
                panic!("{mark:?} {:?}", self.bench.app.cursor)
            };
            (position, mark.hz.unwrap()[0])
        }
    }

    /// What a peak has to be called: its frequency, note and cents.
    fn names(setup: &Setup, bin: usize) -> [String; 2] {
        let hz = setup.hz(bin) as f32;
        let step = RATE as f32 / setup.fft as f32;
        let frequency = match setup.layer {
            Layer::Mel => hertz(hz),
            Layer::Bass => hertz_apart(hz, 0.1),
            Layer::Stft => hertz_apart(hz, step),
        };
        [frequency, musical_note(hz).unwrap()]
    }

    #[test]
    fn a_peak_has_its_own_frequency_note_and_time_at_every_size() {
        let (log, linear, usual) = (Scale::Log, Scale::Linear, [30.0, 20_000.0]);
        let bass = klangbild_core::BASS_FFT_SIZE;
        let mut faults = Vec::new();
        let mut checked = 0;
        for (kind, setup, bin) in [
            (
                "spectrogram",
                Setup::new(Layer::Stft, linear, 2048, usual),
                4,
            ),
            ("spectrogram", Setup::new(Layer::Stft, log, 2048, usual), 4),
            (
                "spectrogram",
                Setup::new(Layer::Stft, log, 2048, usual),
                413,
            ),
            ("blend", Setup::new(Layer::Stft, linear, 2048, usual), 4),
            ("mel", Setup::new(Layer::Mel, log, 2048, usual), 26),
            (
                "bass",
                Setup::new(Layer::Bass, log, bass, [20.0, 300.0]),
                32,
            ),
        ] {
            if [4, 32].contains(&bin) {
                assert_eq!(names(&setup, bin)[1], "F#2 +23 cents");
            }
            for seconds in [4.0, 12.0, 40.0] {
                let hop = if kind == "bass" { 2048.0 } else { 512.0 };
                let loud = (0.7 * seconds * 48_000.0 / hop) as usize;
                let level = |at: usize, row: usize| {
                    if (at, row) == (bin, loud) {
                        -10.0
                    } else {
                        -90.0
                    }
                };
                let mut still = Still::new(kind, setup, seconds, level);
                for scale in [1.0, 1.25, 2.0] {
                    still.bench.scale = scale;
                    for size in [
                        [180.0, 96.0],
                        [320.0, 240.0],
                        [800.0, 255.0],
                        [1440.0, 900.0],
                    ] {
                        still.bench.size = Some(size.into());
                        still.bench.settle();
                        let (plot, [width, height]) = still.plot();
                        let centre = still.rows[loud] as f64;
                        let x = still.strip(width).column(centre).unwrap();
                        let y = setup.pixel(setup.hz(bin), height).unwrap();
                        still.point(plot, [x, y]);
                        let (_, said, _) = heard(&mut still.bench, MAIN, still.name);
                        assert!(
                            still.bench.app.cursor.is_some(),
                            "{kind} {seconds} {scale} {size:?} {plot:?} {width}x{height} {x},{y}"
                        );
                        let [frequency, note] = names(&setup, bin);
                        let edge = still.strip(width).centre(width - 1);
                        let edge = edge + still.seconds * 24_000.0 / width as f64;
                        let age = number(((centre - edge) / 48_000.0) as f32, 2);
                        let what = format!(
                            "{kind} {bin} {seconds} s {scale} {size:?} {frequency} {note} {age}: {said}"
                        );
                        let parts: Vec<_> = said.split(", ").collect();
                        let level = if kind == "blend" {
                            "\u{2212}13.0"
                        } else {
                            "\u{2212}10.0"
                        };
                        let is_right = parts.contains(&&frequency[..])
                            && parts.contains(&&note[..])
                            && parts.contains(&&format!("{age} s")[..])
                            && parts.iter().any(|it| it.starts_with(level));
                        let (time, hz) = still.linked();
                        let off = (f64::from(hz) / setup.hz(bin) - 1.0).abs();
                        if !is_right || time != centre || off > 1e-6 {
                            faults.push(format!(
                                "{what} | linked {hz} Hz, {} samples off",
                                time - centre
                            ));
                        }
                        checked += 1;
                    }
                }
            }
        }
        assert!(
            faults.is_empty(),
            "{} of {checked}: {:#?}",
            faults.len(),
            &faults[..faults.len().min(6)]
        );
    }

    #[test]
    fn nothing_jumps_while_the_pointer_moves_slowly() {
        let setup = Setup::new(Layer::Stft, Scale::Log, 2048, [30.0, 20_000.0]);
        let level =
            |bin: usize, row: usize| -80.0 + ((bin * 31 + row * 17 + bin * row) % 67) as f32;
        let mut still = Still::new("spectrogram", setup, 40.0, level);
        still.bench.size = Some(vec2(420.0, 300.0));
        still.bench.settle();
        let (plot, [width, height]) = still.plot();
        let strip = still.strip(width);
        let mut moved = 0;
        let mut look = |still: &mut Still, [x, y]: [usize; 2]| {
            let to = still.point(plot, [x, y]);
            let (shapes, _) = still.bench.pass(MAIN, Vec::new());
            // The crosshair is where the pointer is.
            let (vertical, horizontal) = lines(&shapes, plot);
            assert_eq!((vertical.len(), horizontal.len()), (1, 1));
            assert!((vertical[0] - to.x).abs() < 0.51 && (horizontal[0] - to.y).abs() < 0.51);
            // A linked marker stays inside of what the pointed pixel stands for.
            let (time, hz) = still.linked();
            let samples = strip.samples(x);
            assert!(samples.contains(&(time as i64)), "{time} in {samples:?}");
            let [low, high] = [y + 1, y].map(|y| setup.axis.hz(1.0 - y as f32 / height as f32));
            assert!(
                (low * 0.9999..=high * 1.0001).contains(&hz),
                "{hz} in {low} to {high}"
            );
            let middle = setup.axis.hz(1.0 - (y as f32 + 0.5) / height as f32);
            moved += usize::from((hz / middle - 1.0).abs() > 1e-4);
            // Without a move nothing changes.
            still.bench.pass(MAIN, Vec::new());
            assert_eq!(still.linked(), (time, hz));
            hz
        };
        let mut last = f32::MAX;
        for y in 20..height - 20 {
            let hz = look(&mut still, [200, y]);
            assert!(hz < last, "always on, never back: {last} {hz}");
            last = hz;
        }
        for x in 100..200 {
            look(&mut still, [x, 60]);
        }
        assert!(moved > 100, "it goes to bins: {moved}");
    }

    #[test]
    fn a_level_between_two_bins_is_not_called_a_peak() {
        let setup = Setup::new(
            Layer::Bass,
            Scale::Linear,
            klangbild_core::BASS_FFT_SIZE,
            [30.0, 60.0],
        );
        let level = |bin: usize, _: usize| if bin == 14 { -10.0 } else { -40.0 };
        let mut still = Still::new("bass", setup, 12.0, level);
        still.bench.size = Some(vec2(800.0, 600.0));
        still.bench.settle();
        let (plot, [_, height]) = still.plot();
        let [low, peak] = [13, 14].map(|bin| setup.pixel(setup.hz(bin), height).unwrap());
        assert!(low > peak + 20);
        let mut told = |y: usize| {
            still.point(plot, [300, y]);
            let (_, said, _) = heard(&mut still.bench, MAIN, "Bass (linear)");
            let hz = still.bench.app.cursor.unwrap().hz.unwrap()[0];
            (said, hz, still.linked().1)
        };
        let (said, _, linked) = told(peak);
        assert!(
            said.starts_with("41 Hz, \u{2212}10.0 dBFS, E1 -8 cents"),
            "{said}"
        );
        assert_eq!(linked, 14.0 * 48_000.0 / 16_384.0);
        for y in [peak + 1, (low + peak) / 2, low - 1] {
            let (said, hz, linked) = told(y);
            let own = crate::widgets::with_note(hertz_apart(hz, 0.1), hz);
            let start = format!("between 38.1 and 41 Hz, Cursor {own}, ");
            assert!(said.starts_with(&start), "{start}: {said}");
            // The note is only that of the cursor, which says so.
            assert_eq!(said.matches("cents").count(), 1, "{said}");
            assert_eq!(linked, hz);
        }
    }

    #[test]
    fn a_key_moves_the_linked_views_once() {
        let setup = Setup::new(Layer::Stft, Scale::Log, 2048, [30.0, 20_000.0]);
        let level = |bin: usize, row: usize| -80.0 + ((bin * 31 + row * 17) % 67) as f32;
        let mut still = Still::new("spectrogram", setup, 40.0, level);
        let id = panel(&still.bench, MAIN, 0);
        still.bench.app.workspace.focus(MAIN, id);
        for side in ["left", "up", "up", "left", "up", "up"] {
            let key = if side == "up" {
                eframe::egui::Key::ArrowUp
            } else {
                eframe::egui::Key::ArrowLeft
            };
            let had_found = still
                .bench
                .app
                .cursor
                .is_some_and(|it| it.found != Found::default());
            let before = had_found.then(|| still.linked());
            still.bench.pass(MAIN, crate::cursor::tests::press(key));
            // Not known yet, so nothing has moved.
            if let Some(before) = before {
                assert_eq!(still.linked(), before);
            }
            still.bench.pass(MAIN, Vec::new());
            let after = still.linked();
            still.bench.pass(MAIN, Vec::new());
            assert_eq!(still.linked(), after);
        }
    }

    #[test]
    fn a_broken_field_takes_no_valid_one_with_it() {
        use crate::{lenient, settings::Graph};
        for broken in [
            json!(false),
            json!(-1),
            json!(1e100),
            json!({}),
            json!([]),
            json!(null),
        ] {
            for key in ["contrast", "tilt"] {
                // Limits that both have to change, as they do not go with the usual other one.
                for [min_hz, max_hz, min_db, max_db] in
                    [[10.0, 25.0, -110.0, -95.0], [150.0, 290.0, 5.0, 20.0]]
                {
                    let broken = if (key, &broken) == ("tilt", &json!(-1)) {
                        json!(-9)
                    } else {
                        broken.clone()
                    };
                    let saved = json!({
                        key: broken, "min_hz": min_hz, "max_hz": max_hz, "min_db": min_db, "max_db": max_db,
                        "seconds": 3.0,
                    });
                    let mut issues = [Vec::new(), Vec::new()];
                    let view: Spectrum = lenient::read(&saved, &mut issues[0]);
                    let bass: Bass = lenient::read(&saved, &mut issues[1]);
                    assert_eq!(issues, [[key], [key]], "{saved}");
                    for view in [view, bass.0] {
                        let is = [
                            view.min_hz,
                            view.max_hz,
                            view.min_db,
                            view.max_db,
                            view.seconds,
                        ];
                        assert_eq!(is, [min_hz, max_hz, min_db, max_db, 3.0], "{saved}");
                        assert_eq!((view.contrast, view.tilt), (1.0, 0.0));
                    }
                }
            }
        }
        let saved = json!({ "min_hz": 10.0, "max_hz": 25.0, "min_db": -110.0, "max_db": -95.0, "columns": "x" });
        let mut issues = Vec::new();
        let graph: Graph = lenient::read(&saved, &mut issues);
        assert_eq!(issues, ["columns"]);
        assert_eq!(
            [graph.min_hz, graph.max_hz, graph.min_db, graph.max_db],
            [10.0, 25.0, -110.0, -95.0]
        );
        // Limits that do not go together are still told.
        let mut issues = Vec::new();
        let view: Spectrum =
            lenient::read(&json!({ "min_hz": 500.0, "max_hz": 100.0 }), &mut issues);
        assert_eq!(
            (view.min_hz, view.max_hz, issues),
            (30.0, 100.0, vec!["min_hz".to_owned()])
        );
    }
}
