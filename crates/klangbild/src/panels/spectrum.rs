//! Spectrogram and Mel view.

use eframe::egui::{Align2, Color32, Mesh, Rect, Sense, Shape, Stroke, Ui, pos2, vec2};
use klangbild_core::MEL_BANDS;

use super::{PanelCx, notice, pixels, tag};
use crate::{
    axis::{FrequencyAxis, hz_to_mel, mel_range, round_values, stft_bin},
    layout::PanelId,
    live::{HISTORY, STORED_DB},
    render::{self, HistoryView, Source, palette_row, premultiplied},
    settings::{Choice as _, FFT_SIZES, Palette, Spectrum},
    theme::{self, font},
    widgets::{choose, hertz, hertz_short, number, section, segmented, setting, slider, toggle},
};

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

    let rate = cx.live.view().sample_rate;
    let nyquist = rate as f32 / 2.0;
    let (min, max) = if mel {
        let (low, high) = mel_range(rate);
        let (low, high) = (crate::axis::mel_to_hz(low), crate::axis::mel_to_hz(high));
        (view.min_hz.max(low), view.max_hz.min(high))
    } else {
        (view.min_hz, view.max_hz.min(nyquist))
    };
    let min = min.min(max * 0.6);
    let axis = if mel {
        FrequencyAxis::Mel { min, max }
    } else {
        FrequencyAxis::new(view.scale, min, max)
    };
    let palette = view.palette.unwrap_or(cx.settings.appearance.palette);

    let ring = if mel {
        &cx.live.view().mel
    } else {
        &cx.live.view().stft
    };
    let (bins, total) = {
        let ring = ring.lock().expect("never poisoned");
        (ring.bins(), ring.total())
    };
    let size = pixels(ui, plot);
    let rows = f64::from(view.seconds) * cx.live.view().rows_per_second();
    let rows_per_px = (rows / f64::from(size[0])) as f32;
    let (axis_range, bin_scale, bin_offset) = mapping(axis, bins, rate);
    let (stored_low, stored_high) = STORED_DB;
    let decibels = (stored_high - stored_low) / 65_535.0;
    let range = view.max_db - view.min_db;
    let uniforms = HistoryView {
        size,
        rows_per_px,
        lag: (total as f64 - cx.live.view().edge) as f32,
        axis: axis_range,
        bin_scale,
        bin_offset,
        level_scale: decibels / range,
        level_offset: (stored_low - view.min_db) / range,
        newest: ((total + HISTORY as u64 - 1) % HISTORY as u64) as u32,
        valid: total.min(HISTORY as u64) as u32,
        logarithmic: u32::from(matches!(axis, FrequencyAxis::Log { .. })),
        palette: palette_row(palette, cx.theme),
        _padding: [0.0; 2],
        gap: premultiplied(tokens.text_faint.gamma_multiply(0.35)),
    };
    let source = if mel { Source::Mel } else { Source::Stft };
    ui.painter()
        .add(render::history(plot, panel, source, ring, uniforms));

    let y = |hz: f32| plot.bottom() - axis.position(hz) * plot.height();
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
        let signal = cx.live.view();
        let known = (signal.edge - signal.timeline.era_start() as f64) / signal.rows_per_second();
        time_labels(ui, plot, view.seconds, known as f32, tokens.text_faint);
    }
    if scale_bar {
        let bar = Rect::from_min_max(
            pos2(plot.right() + 9.0, plot.top()),
            pos2(plot.right() + 13.0, plot.bottom()),
        );
        ui.painter().add(gradient(bar, palette, cx.theme, true));
        for level in round_values(view.min_db, view.max_db, plot.height(), 34.0).values {
            let y = plot.bottom() - (level - view.min_db) / range * plot.height();
            let y = y.clamp(plot.top() + 5.0, plot.bottom() - 5.0);
            let at = pos2(bar.right() + 6.0, y);
            let color = tokens.text_faint;
            ui.painter().text(
                at,
                Align2::LEFT_CENTER,
                number(level, 0),
                font::small(),
                color,
            );
        }
    }

    let stopped = notice(ui, plot, cx);
    let pointer = ui
        .interact(plot, ui.scope_id().with("plot"), Sense::hover())
        .hover_pos();
    if let Some(at) = pointer.filter(|_| view.readout && !stopped) {
        let line = Stroke::new(1.0, tokens.text.gamma_multiply(0.35));
        ui.painter().hline(plot.x_range(), at.y, line);
        ui.painter().vline(at.x, plot.y_range(), line);
        let hz = axis.hz((plot.bottom() - at.y) / plot.height());
        let signal = cx.live.view();
        let position = signal.edge - f64::from((plot.right() - at.x) / plot.width()) * rows;
        let when = match signal.timeline.age(position, signal.edge) {
            Some(age) => format!("   {} s", number(-age as f32, 2)),
            None if signal.timeline.moment(position).is_some() => "   earlier source".to_owned(),
            None => String::new(),
        };
        let ring = if mel {
            &cx.live.view().mel
        } else {
            &cx.live.view().stft
        };
        // Exactly what the pixel under the pointer shows.
        let pixel = (at - plot.min) / plot.size() * vec2(size[0], size[1]);
        let ring = ring.lock().expect("never poisoned");
        let peak = uniforms.read(&ring, pixel.x, pixel.y);
        drop(ring);
        let level = peak.text(if mel { "dB in band" } else { "dBFS" });
        let text = format!("{}   {level}{when}", hertz(hz));
        let left = at.x > plot.center().x;
        let anchor = if left {
            Align2::RIGHT_BOTTOM
        } else {
            Align2::LEFT_BOTTOM
        };
        let offset = vec2(if left { -8.0 } else { 8.0 }, -8.0);
        tag(ui, &cx.look, at + offset, anchor, &text, plot);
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

/// Labels the time that is known, in seconds before the right edge.
fn time_labels(ui: &Ui, plot: Rect, seconds: f32, known: f32, color: Color32) {
    let ticks = round_values(0.0, seconds, plot.width(), 70.0);
    let y = plot.bottom() + 11.0;
    for (index, age) in ticks.values.into_iter().enumerate() {
        let x = plot.right() - age / seconds * plot.width();
        if x < plot.left() + 12.0 || (index > 0 && age > known) {
            break;
        }
        let (anchor, text) = if index == 0 {
            (Align2::RIGHT_CENTER, "now".to_owned())
        } else {
            let decimals = usize::from(ticks.step < 1.0);
            (
                Align2::CENTER_CENTER,
                format!("{} s", number(-age, decimals)),
            )
        };
        ui.painter()
            .text(pos2(x, y), anchor, text, font::small(), color);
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

pub fn options(ui: &mut Ui, view: &mut Spectrum, mel: bool, cx: &mut PanelCx<'_>) {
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
    setting(
        ui,
        &look,
        "Time shown",
        &mut view.seconds,
        &default.seconds,
        |ui, value| {
            slider(ui, value, 1.0..=40.0, true, |value| {
                format!("{} s", number(value, 1))
            });
        },
    );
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
    use super::*;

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
