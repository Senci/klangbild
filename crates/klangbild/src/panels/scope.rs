//! Oscilloscope.

use eframe::egui::{Align2, Color32, Rect, Shape, Stroke, Ui, pos2, vec2};

use super::{PanelCx, notice, pixels};
use crate::{
    axis::round_values,
    layout::PanelId,
    render::{self, Segment, premultiplied},
    settings::{Analysis, Lanes, Scope, Trigger},
    theme::font,
    widgets::{choose, number, section, setting, slider, toggle},
};

/// Where the trigger sits, as a share of the width; matches the engine's pre-trigger.
const TRIGGER_AT: f32 = 0.25;

pub fn show(ui: &mut Ui, rect: Rect, panel: PanelId, view: &mut Scope, cx: &mut PanelCx<'_>) {
    let tokens = cx.look.tokens;
    let labels = view.labels && rect.width() > 220.0 && rect.height() > 110.0;
    let mut plot = rect;
    if labels {
        plot.min += vec2(38.0, 6.0);
        plot.max -= vec2(6.0, 20.0);
    } else {
        plot = plot.shrink(2.0);
    }
    let mono = cx.live.view().is_mono();
    let split = view.lanes == Lanes::Split && !mono && plot.height() > 60.0;
    let lanes: Vec<(Rect, Vec<usize>)> = if split {
        let (top, bottom) = plot.split_top_bottom_at_fraction(0.5);
        vec![(top, vec![0]), (bottom, vec![1])]
    } else if mono {
        vec![(plot, vec![0])]
    } else {
        vec![(plot, vec![1, 0])]
    };
    let milliseconds = cx.settings.analysis.scope_ms;
    let color = |channel: usize| {
        if channel == 0 {
            tokens.accent
        } else {
            tokens.trace
        }
    };

    let grid = Stroke::new(1.0, tokens.grid);
    let start = -TRIGGER_AT * milliseconds;
    let times = round_values(start, start + milliseconds, plot.width(), 80.0);
    let step = times.step;
    let ticks: Vec<(f32, f32)> = times
        .values
        .into_iter()
        .map(|time| {
            (
                time,
                plot.left() + plot.width() * (TRIGGER_AT + time / milliseconds),
            )
        })
        .filter(|(_, x)| plot.x_range().contains(*x))
        .collect();
    if view.grid {
        for (_, x) in &ticks {
            ui.painter().vline(*x, plot.y_range(), grid);
        }
    }
    for (index, (lane, channels)) in lanes.iter().enumerate() {
        let half = lane.height() / 2.0 - 3.0;
        if view.grid {
            for level in [-1.0, 0.0, 1.0] {
                let y = lane.center().y - level * half;
                ui.painter().hline(lane.x_range(), y, grid);
            }
        }
        if index > 0 {
            let line = Stroke::new(1.0, tokens.hairline);
            ui.painter().hline(lane.x_range(), lane.top(), line);
        }
        if labels {
            let top = 1.0 / view.gain;
            let decimals = if view.gain > 4.0 {
                2
            } else {
                usize::from(view.gain > 1.0)
            };
            for level in [top, 0.0, -top] {
                let y = lane.center().y - level / top * (half - 5.0);
                let at = pos2(plot.left() - 7.0, y);
                let text = number(level, decimals);
                let color = tokens.text_faint;
                ui.painter()
                    .text(at, Align2::RIGHT_CENTER, text, font::small(), color);
            }
            let mut x = lane.left() + 8.0;
            for channel in channels.iter().rev() {
                let name = if mono { "Mono" } else { ["L", "R"][*channel] };
                let at = pos2(x, lane.top() + 12.0);
                let text = ui.painter().text(
                    at,
                    Align2::LEFT_CENTER,
                    name,
                    font::strong(),
                    color(*channel),
                );
                x = text.right() + 8.0;
            }
        }
    }
    if labels {
        for (time, x) in &ticks {
            let decimals = usize::from(step < 1.0);
            let text = format!("{} ms", number(*time, decimals));
            let at = pos2(*x, plot.bottom() + 11.0);
            if at.x > plot.left() + 14.0 && at.x < plot.right() - 14.0 {
                let color = tokens.text_faint;
                ui.painter()
                    .text(at, Align2::CENTER_CENTER, text, font::small(), color);
            }
        }
    }

    if let Some(frame) = &cx.live.view().scope {
        let size = pixels(ui, plot);
        let scale = size[0] / plot.width();
        let mut segments = Vec::new();
        let length = milliseconds / 1000.0 * frame.sample_rate as f32;
        let dx = size[0] / length;
        // The trigger point, not a sample, stays in place; that removes jitter.
        let origin = frame.trigger.unwrap_or(f64::from(length * TRIGGER_AT)) as f32;
        for (lane, channels) in &lanes {
            let centre = (lane.center().y - plot.top()) * scale;
            let half = (lane.height() / 2.0 - 3.0) * scale;
            for channel in channels {
                let x = |index: f32| (index - origin) * dx + size[0] * TRIGGER_AT;
                let y = |value: f32| {
                    let value = (value * view.gain).clamp(-1.2, 1.2);
                    centre - value * half
                };
                let samples = frame.samples.iter().map(|sample| sample[*channel]);
                let points = reduce(samples, dx, &x, &y);
                let color = premultiplied(color(*channel));
                segments.extend(points.windows(2).map(|pair| Segment {
                    from: pair[0],
                    to: pair[1],
                    color,
                }));
            }
        }
        let width = view.width * scale;
        ui.painter()
            .add(render::trace(plot, panel, size, width, segments));

        let x = plot.left() + plot.width() * TRIGGER_AT;
        let triggered = frame.trigger.is_some();
        if triggered {
            let tip = pos2(x, plot.top() + 6.0);
            let points = vec![tip - vec2(4.5, 6.0), tip + vec2(4.5, -6.0), tip];
            let mark = Shape::convex_polygon(points, tokens.text_muted, Stroke::NONE);
            ui.painter().add(mark);
        } else if labels && cx.live.view().is_running() {
            let at = plot.right_top() + vec2(-8.0, 12.0);
            let color = tokens.text_faint;
            ui.painter()
                .text(at, Align2::RIGHT_CENTER, "No trigger", font::label(), color);
        }
        let level = cx.settings.analysis.trigger_level;
        let channel = cx.settings.analysis.trigger_channel as usize;
        let lane = if split { lanes[channel].0 } else { plot };
        let y = lane.center().y - level * view.gain * (lane.height() / 2.0 - 3.0);
        if level != 0.0 && lane.y_range().contains(y) {
            let points = [pos2(lane.left(), y), pos2(lane.right(), y)];
            let line = Stroke::new(1.0, tokens.text_faint);
            ui.painter()
                .extend(Shape::dashed_line(&points, line, 4.0, 4.0));
        }
    } else if cx.live.view().is_running() {
        let waiting = if cx.settings.analysis.trigger == Trigger::Normal {
            "Waiting for the trigger"
        } else {
            "Waiting for signal"
        };
        let color: Color32 = tokens.text_faint;
        ui.painter().text(
            plot.center(),
            Align2::CENTER_CENTER,
            waiting,
            font::body(),
            color,
        );
    }
    notice(ui, plot, cx);
}

/// Turns samples into points. Where several share a pixel, both extremes stay visible.
fn reduce(
    samples: impl ExactSizeIterator<Item = f32>,
    dx: f32,
    x: &dyn Fn(f32) -> f32,
    y: &dyn Fn(f32) -> f32,
) -> Vec<[f32; 2]> {
    let per_pixel = (1.0 / dx).floor() as usize;
    if per_pixel < 2 {
        return samples
            .enumerate()
            .map(|(index, value)| [x(index as f32), y(value)])
            .collect();
    }
    let samples: Vec<f32> = samples.collect();
    let mut points = Vec::with_capacity(samples.len() / per_pixel * 2 + 2);
    for (index, chunk) in samples.chunks(per_pixel).enumerate() {
        let first = index * per_pixel;
        let (mut low, mut high) = (0, 0);
        for (offset, value) in chunk.iter().enumerate() {
            if *value < chunk[low] {
                low = offset;
            }
            if *value > chunk[high] {
                high = offset;
            }
        }
        for offset in [low.min(high), low.max(high)] {
            points.push([x((first + offset) as f32), y(chunk[offset])]);
        }
    }
    points
}

pub fn options(ui: &mut Ui, view: &mut Scope, cx: &mut PanelCx<'_>) {
    let look = cx.look;
    let default = Scope::default();
    setting(
        ui,
        &look,
        "Channels",
        &mut view.lanes,
        &default.lanes,
        |ui, value| {
            choose(ui, &look, value);
        },
    );
    setting(
        ui,
        &look,
        "Vertical zoom",
        &mut view.gain,
        &default.gain,
        |ui, value| {
            slider(ui, value, 1.0..=64.0, true, |value| {
                format!("{} \u{d7}", number(value, 1))
            });
        },
    );
    setting(
        ui,
        &look,
        "Line width",
        &mut view.width,
        &default.width,
        |ui, value| {
            slider(ui, value, 0.5..=5.0, false, |value| number(value, 1));
        },
    );
    for (label, value, default) in [
        ("Grid", &mut view.grid, default.grid),
        ("Labels", &mut view.labels, default.labels),
    ] {
        setting(ui, &look, label, value, &default, |ui, value| {
            toggle(ui, &look, value, label);
        });
    }
    section(
        ui,
        &look,
        "Time and trigger",
        "Shared by all panels and windows.",
    );
    trigger_settings(ui, cx);
}

pub fn trigger_settings(ui: &mut Ui, cx: &mut PanelCx<'_>) {
    let look = cx.look;
    let default = Analysis::default();
    let value = &mut cx.settings.analysis;
    setting(
        ui,
        &look,
        "Time shown",
        &mut value.scope_ms,
        &default.scope_ms,
        |ui, value| {
            slider(ui, value, 1.0..=200.0, true, |value| {
                format!("{} ms", number(value, 1))
            });
        },
    );
    setting(
        ui,
        &look,
        "Trigger",
        &mut value.trigger,
        &default.trigger,
        |ui, value| {
            choose(ui, &look, value);
        },
    );
    let channel = &mut value.trigger_channel;
    setting(
        ui,
        &look,
        "Trigger channel",
        channel,
        &default.trigger_channel,
        |ui, value| {
            choose(ui, &look, value);
        },
    );
    let slope = &mut value.trigger_slope;
    setting(
        ui,
        &look,
        "Trigger edge",
        slope,
        &default.trigger_slope,
        |ui, value| {
            choose(ui, &look, value);
        },
    );
    let level = &mut value.trigger_level;
    setting(
        ui,
        &look,
        "Trigger level",
        level,
        &default.trigger_level,
        |ui, value| {
            slider(ui, value, -1.0..=1.0, false, |value| number(value, 2));
        },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_single_sample_pulse_survives_reduction() {
        let mut samples = vec![0.0f32; 1600];
        samples[777] = 1.0;
        samples[778] = -1.0;
        let points = reduce(samples.into_iter(), 1.0 / 16.0, &|x| x, &|y| y);
        assert_eq!(points.len(), 200);
        assert!(points.iter().any(|point| point[1] == 1.0));
        assert!(points.iter().any(|point| point[1] == -1.0));
        assert!(points.windows(2).all(|pair| pair[0][0] <= pair[1][0]));
    }
}
