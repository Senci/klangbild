//! Spectrogram and Mel view.

use std::sync::Arc;

use eframe::egui::{Align2, Mesh, Rect, Sense, Shape, Stroke, Ui, pos2, vec2};
use klangbild_core::MEL_BANDS;

use super::{
    PanelCx, Readout, hint,
    history::{
        Age, TimeAxis, layout, longest, name_parts, navigate, ruler, span_setting, tell_forgotten,
    },
    notice, pixel_at, pixels, tag,
};
use crate::{
    axis::{FrequencyAxis, hz_to_mel, mel_range, round_values, stft_bin},
    cursor::{Cursor, Mark, When},
    layout::{PanelId, Side},
    live::{STORED_DB, Signal},
    render::{HistoryPaint, HistoryView, mid_side_colour, palette_row, premultiplied},
    settings::{ChannelMode, Choice as _, FFT_SIZES, Palette, Scale, Spectrum},
    theme::{self, font},
    time::{Moment, Part},
    widgets::{
        Look, choose, hertz, hertz_short, number, section, segmented, setting, slider, toggle,
    },
};

pub const MID_SIDE_HELP: &str = "Mid + Side: blue is Mid, neutral is equal power, amber is Side. \
Brightness follows stereo-equivalent mean power (Mid power + Side power) / 2. \
Each pair is from the same bin and time; compressed pixels keep the strongest combined pair. \
Mono is neutral with its own level, not an equal Mid/Side measurement. Missing pairs are not filled in.";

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
    fn new(view: &Spectrum, mel: bool, signal: &Signal) -> Self {
        let rate = signal.sample_rate();
        Self {
            axis: if mel {
                let (low, high) = mel_range(rate);
                let (low, high) = (crate::axis::mel_to_hz(low), crate::axis::mel_to_hz(high));
                let max = view.max_hz.min(high);
                let min = view.min_hz.max(low).min(max * 0.6);
                FrequencyAxis::Mel { min, max }
            } else {
                frequency_axis(view.scale, view.min_hz, view.max_hz, rate)
            },
            time: TimeAxis::new(view.seconds, signal),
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
            blend: [0.0; 2],
            gap: [0.0; 4],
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
    let max = max.min(sample_rate as f32 / 2.0);
    FrequencyAxis::new(scale, min.min(max * 0.6), max)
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
pub fn parts<'a>(view: &Spectrum, mel: bool, signal: &'a Signal) -> Vec<Part<'a>> {
    let projection = Projection::new(view, mel, signal);
    signal.timeline.parts(&projection.time.strip(1.0))
}

pub fn mark(view: &Spectrum, mel: bool, signal: &Signal, cursor: &Cursor) -> Mark {
    let projection = Projection::new(view, mel, signal);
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

    let rows = |position, forward| timeline.row_from(position, forward);
    let moment = projection.time.step(timeline, rows, known, towards);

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
    let blend = view.mid_side && !mel;
    // Keep side margins unchanged, so linked time still occupies the same columns.
    let rect = if blend {
        blend_legend(ui, rect, cx)
    } else {
        rect
    };
    let (plot, labels, scale_bar) = layout(ui, rect, view.labels);
    let scale = ui.ctx().pixels_per_point();

    let rate = cx.live.seen(cx.link.linked).sample_rate();
    let projection = Projection::new(view, mel, cx.live.seen(cx.link.linked));
    let axis = projection.axis;
    let palette = view.palette.unwrap_or(cx.settings.appearance.palette);

    let shown = if blend {
        klangbild_core::Projection::Mid
    } else {
        view.channel.projection()
    };
    let ring = cx.live.seen(cx.link.linked).ring(shown, mel);
    let (bins, total, refused) = {
        let ring = ring.lock().expect("never poisoned");
        (ring.bins(), ring.total(), ring.refused.contains(&panel))
    };
    let size = pixels(ui, plot);
    let range = view.max_db - view.min_db;
    let uniforms = HistoryView {
        palette: palette_row(palette, cx.theme),
        blend: [
            f32::from(blend),
            f32::from(cx.theme == eframe::egui::Theme::Light),
        ],
        gap: premultiplied(tokens.text_faint.gamma_multiply(0.35)),
        ..projection.picture(view, size, bins, rate)
    };
    let strip = projection.time.strip(size[0]);
    let signal = cx.live.seen(cx.link.linked);
    let (columns, missing) = if blend {
        signal.paired_columns(&strip)
    } else {
        signal.columns(shown, &strip)
    };
    let paint = HistoryPaint {
        panel,
        ring: Arc::clone(ring),
        side: blend.then(|| Arc::clone(signal.ring(klangbild_core::Projection::Side, false))),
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
        ruler(ui, plot, &projection.time, &parts, cx);
    }
    if scale_bar {
        let bar = Rect::from_min_max(
            pos2(plot.right() + 9.0, plot.top()),
            pos2(plot.right() + 13.0, plot.bottom()),
        );
        if blend {
            // Neutral hue: this scale describes brightness, not the Mid/Side balance.
            for index in 0..32 {
                let t = index as f32 / 31.0;
                let colour = mid_side_colour(0.5, t, cx.theme == eframe::egui::Theme::Light);
                let colour = eframe::egui::Color32::from_rgb(
                    (colour[0] * 255.0) as u8,
                    (colour[1] * 255.0) as u8,
                    (colour[2] * 255.0) as u8,
                );
                let part = Rect::from_min_max(
                    pos2(
                        bar.left(),
                        bar.bottom() - (index + 1) as f32 * bar.height() / 32.0,
                    ),
                    pos2(
                        bar.right(),
                        bar.bottom() - index as f32 * bar.height() / 32.0,
                    ),
                );
                ui.painter().rect_filled(part, 0.0, colour);
            }
        } else {
            ui.painter().add(gradient(bar, palette, cx.theme, true));
        }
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
        let name = match mono {
            Some(true) => "Mono",
            _ if blend => "Mid + Side",
            _ => view.channel.label(),
        };
        let text = format!("{name} was not analysed");
        let area = Rect::from_x_y_ranges(from..=to, plot.y_range());
        hint(ui, &cx.look, area, &text);
    }
    name_parts(
        ui,
        plot,
        &projection.time,
        if blend {
            ChannelMode::Stereo
        } else {
            view.channel
        },
        &parts,
        labels,
        cx,
    );

    let stopped = notice(ui, plot, cx);
    let response = ui.interact(plot, ui.scope_id().with("plot"), Sense::hover());
    let response = if blend {
        response.on_hover_text(MID_SIDE_HELP)
    } else {
        response
    };
    if stopped {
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
    let timeline = &signal.timeline;
    // On a border the level is of neither source, so there is no time to go with it either.
    let position = position.filter(|_| !columns[pixel[0]].is_border());
    let ring = signal.ring(shown, mel).lock().expect("never poisoned");
    let pair = if blend {
        let side = signal.ring(klangbild_core::Projection::Side, false);
        // Mono-only histories can be aliases. Never lock the same mutex twice.
        Some(if Arc::ptr_eq(signal.ring(shown, false), side) {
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
    readout.channel(if blend {
        Some(if mono == Some(true) {
            "Mono"
        } else {
            "Mid + Side"
        })
    } else {
        mono.and_then(|mono| view.channel.name(mono))
    });
    readout.add(hertz(hz));
    readout.add(peak.text(if mel { "dB in band" } else { "dBFS" }));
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
    if let Some(note) = crate::widgets::musical_note(hz) {
        readout.note(note);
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
    tag(ui, &cx.look, at + offset, anchor, &readout, plot);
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

pub fn scale_setting(ui: &mut Ui, look: &Look, scale: &mut Scale, default: &Scale) {
    setting(ui, look, "Frequency scale", scale, default, |ui, value| {
        choose(ui, look, value);
    });
}

/// The lowest and the highest frequency.
pub fn frequency_settings(
    ui: &mut Ui,
    look: &Look,
    [min, max]: [&mut f32; 2],
    [usual_min, usual_max]: [f32; 2],
) {
    let top = *max;
    setting(
        ui,
        look,
        "Lowest frequency",
        min,
        &usual_min,
        |ui, value| {
            slider(ui, value, 10.0..=(top / 1.5).min(10_000.0), true, hertz);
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
            slider(ui, value, (bottom * 1.5).max(100.0)..=48_000.0, true, hertz);
        },
    );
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
        slider(ui, value, -110.0..=(top - 10.0), false, decibels);
    });
    let bottom = *min;
    setting(ui, look, highest, max, &usual_max, |ui, value| {
        slider(ui, value, (bottom + 10.0)..=10.0, false, decibels);
    });
}

pub fn options(ui: &mut Ui, panel: PanelId, view: &mut Spectrum, mel: bool, cx: &mut PanelCx<'_>) {
    let look = cx.look;
    let default = Spectrum::default();
    if !mel {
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
        super::faint(ui, &look, MID_SIDE_HELP);
        scale_setting(ui, &look, &mut view.scale, &default.scale);
    }
    let range = [&mut view.min_hz, &mut view.max_hz];
    frequency_settings(ui, &look, range, [default.min_hz, default.max_hz]);
    let names = ["Darkest level", "Brightest level"];
    let range = [&mut view.min_db, &mut view.max_db];
    level_settings(ui, &look, names, range, [default.min_db, default.max_db]);
    span_setting(ui, panel, view.seconds, default.seconds, cx);
    let theme = cx.theme;
    let general = cx.settings.appearance.palette;
    if view.mid_side && !mel {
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
                    let strip = projection.time.strip(width);
                    let columns = signal.timeline.columns(&strip);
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
}
