//! Oscilloscope.

use std::f32::consts::{FRAC_1_SQRT_2, SQRT_2};

use eframe::egui::{
    Align2, Color32, Rect, Sense, Shape, Stroke, Ui, emath::GuiRounding as _, pos2, vec2,
};
use klangbild_core::ScopeFrame;

use super::{PanelCx, Readout, name_channel, notice, pixels, tag};
use crate::{
    axis::round_values,
    cursor::{Cursor, Mark, When},
    layout::{PanelId, Side},
    live::Signal,
    render::{self, Segment, premultiplied},
    settings::{
        Analysis, Channel, ChannelMode, Choice as _, LINE_RANGE, Lanes, SCOPE_MS_RANGE, Scope,
        TRIGGER_RANGE, Trigger, ZOOM_RANGE,
    },
    theme::font,
    time::Moment,
    widgets::{choose, number, section, setting, slider, toggle},
};

/// The value of one trace. The factor is the same as in the spectra, so that mid and side together
/// have the power of left and right.
fn value(channel: ChannelMode, [left, right]: [f32; 2]) -> f32 {
    match channel {
        ChannelMode::Stereo | ChannelMode::Left => left,
        ChannelMode::Right => right,
        ChannelMode::Mid => (left + right) * FRAC_1_SQRT_2,
        ChannelMode::Side => (left - right) * FRAC_1_SQRT_2,
    }
}

/// The highest value that a trace can have without any sample above full scale.
fn full_scale(channel: ChannelMode) -> f32 {
    match channel {
        ChannelMode::Mid | ChannelMode::Side => SQRT_2,
        _ => 1.0,
    }
}

/// Where the trigger sits, as a share of the width; matches the engine's pre-trigger.
const TRIGGER_AT: f32 = 0.25;

/// Sample at the left edge, and number of samples across the picture.
fn span(frame: &ScopeFrame, milliseconds: f32) -> (f64, f64) {
    let length = f64::from(milliseconds) / 1000.0 * f64::from(frame.sample_rate);
    // The trigger point, not a sample, stays in place; that removes jitter.
    let origin = frame.trigger.unwrap_or(length * f64::from(TRIGGER_AT));
    (origin - length * f64::from(TRIGGER_AT), length)
}

/// The part of a record that is on screen, in samples.
fn visible(frame: &ScopeFrame, milliseconds: f32) -> std::ops::RangeInclusive<f64> {
    let (start, length) = span(frame, milliseconds);
    let last = frame.samples.len() as f64 - 1.0;
    start.max(0.0)..=(start + length).min(last)
}

pub fn mark(milliseconds: f32, signal: &Signal, cursor: &Cursor) -> Mark {
    let time = match (cursor.moment, &signal.scope) {
        (Some(moment), Some(frame)) => {
            let start = signal.moment(frame.start);
            let sample = moment.frame as f64 - start.frame as f64;
            let here = moment.era == start.era && visible(frame, milliseconds).contains(&sample);
            if here { When::At(sample) } else { When::Newest }
        }
        (Some(_), None) => When::Newest,
        (None, _) => When::Unmarked,
    };
    Mark {
        time,
        hz: None,
        pass: None,
    }
}

/// The nearest sample on screen. Every view points at whole samples, so that two of them never
/// disagree about a fraction.
fn snap(frame: &ScopeFrame, milliseconds: f32, sample: f64) -> Option<f64> {
    let visible = visible(frame, milliseconds);
    let (first, last) = (visible.start().ceil(), visible.end().floor());
    (first <= last).then(|| sample.round().clamp(first, last))
}

/// The moment of a sample in the record.
fn moment(signal: &Signal, frame: &ScopeFrame, sample: f64) -> Moment {
    let start = signal.moment(frame.start);
    Moment {
        frame: start.frame + sample as u64,
        ..start
    }
}

/// One hundredth of the picture, but never less than one sample. There is no frequency to change.
pub fn step(
    milliseconds: f32,
    signal: &Signal,
    from: Mark,
    side: Side,
) -> Option<(Option<Moment>, Option<[f32; 2]>)> {
    let frame = signal.scope.as_ref()?;
    let visible = visible(frame, milliseconds);
    let (first, last) = (visible.start().ceil(), visible.end().floor());
    let far = ((last - first) / 100.0).round().max(1.0);
    let sample = match (from.time, side) {
        (When::At(sample), Side::Left) => sample - far,
        (When::At(sample), Side::Right) => sample + far,
        (When::At(sample), _) => sample,
        _ => (first + last) / 2.0,
    };
    let sample = snap(frame, milliseconds, sample)?;
    Some((Some(moment(signal, frame, sample)), None))
}

/// What there is to say about the trigger, if the picture has none.
pub fn trigger_text(signal: &Signal, trigger: Trigger) -> Option<&'static str> {
    match &signal.scope {
        _ if !signal.is_running() => None,
        Some(frame) => frame.trigger.is_none().then_some("No trigger"),
        None if trigger == Trigger::Normal => Some("Waiting for the trigger"),
        None => Some("Waiting for signal"),
    }
}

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
    // The GPU draws whole pixels, so ruler and cursor have to start there as well.
    let plot = plot.round_to_pixels(ui.ctx().pixels_per_point());
    let mono = cx.live.seen(cx.link.linked).is_mono();
    use ChannelMode::{Left, Right, Stereo};
    let single = mono || view.channel != Stereo;
    let split = view.lanes == Lanes::Split && !single && plot.height() > 60.0;
    let lanes: Vec<(Rect, Vec<ChannelMode>)> = if split {
        let (top, bottom) = plot.split_top_bottom_at_fraction(0.5);
        vec![(top, vec![Left]), (bottom, vec![Right])]
    } else if mono {
        vec![(plot, vec![Left])]
    } else if single {
        vec![(plot, vec![view.channel])]
    } else {
        vec![(plot, vec![Right, Left])]
    };
    let full = if mono { 1.0 } else { full_scale(view.channel) };
    let milliseconds = cx.settings.analysis.scope_ms;
    let color = |channel: ChannelMode| {
        if channel == Right {
            tokens.trace
        } else {
            tokens.accent
        }
    };

    let grid = Stroke::new(1.0, tokens.grid);
    let start = -TRIGGER_AT * milliseconds;
    let times = round_values(start, start + milliseconds, plot.width(), 80.0);
    let decimals = times.decimals();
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
            let top = full / view.gain;
            let decimals = if view.gain > 4.0 {
                2
            } else {
                usize::from(view.gain > 1.0 || full > 1.0)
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
                let name = match channel {
                    _ if mono => "Mono",
                    channel if single => channel.label(),
                    Left => "L",
                    _ => "R",
                };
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
            let text = format!("{} ms", number(*time, decimals));
            let at = pos2(*x, plot.bottom() + 11.0);
            if at.x > plot.left() + 14.0 && at.x < plot.right() - 14.0 {
                let color = tokens.text_faint;
                ui.painter()
                    .text(at, Align2::CENTER_CENTER, text, font::small(), color);
            }
        }
    }

    let signal = cx.live.seen(cx.link.linked);
    let trigger_text = trigger_text(signal, cx.settings.analysis.trigger);
    if let Some(frame) = &signal.scope {
        let size = pixels(ui, plot);
        let scale = size[0] / plot.width();
        let mut segments = Vec::new();
        let (start, length) = span(frame, milliseconds);
        let dx = size[0] / length as f32;
        let start = start as f32;
        for (lane, channels) in &lanes {
            let centre = (lane.center().y - plot.top()) * scale;
            let half = (lane.height() / 2.0 - 3.0) * scale;
            for channel in channels {
                let x = |index: f32| (index - start) * dx;
                let y = |value: f32| {
                    let value = (value / full * view.gain).clamp(-1.2, 1.2);
                    centre - value * half
                };
                let samples = frame.samples.iter().map(|sample| value(*channel, *sample));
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
        } else if let Some(text) = trigger_text.filter(|_| labels) {
            let at = plot.right_top() + vec2(-8.0, 12.0);
            let color = tokens.text_faint;
            ui.painter()
                .text(at, Align2::RIGHT_CENTER, text, font::label(), color);
        }
        let level = cx.settings.analysis.trigger_level;
        let channel = cx.settings.analysis.trigger_channel;
        let lane = if split {
            lanes[channel as usize].0
        } else {
            plot
        };
        // The level is about one of the two channels, so other traces have no place for it.
        let own = if channel == Channel::Left {
            Left
        } else {
            Right
        };
        let belongs = mono || !single || view.channel == own;
        let y = lane.center().y - level * view.gain * (lane.height() / 2.0 - 3.0);
        if belongs && level != 0.0 && lane.y_range().contains(y) {
            let points = [pos2(lane.left(), y), pos2(lane.right(), y)];
            let line = Stroke::new(1.0, tokens.text_faint);
            ui.painter()
                .extend(Shape::dashed_line(&points, line, 4.0, 4.0));
        }
    } else if let Some(text) = trigger_text {
        let color: Color32 = tokens.text_faint;
        ui.painter().text(
            plot.center(),
            Align2::CENTER_CENTER,
            text,
            font::body(),
            color,
        );
    }
    if !labels {
        name_channel(ui, plot, view.channel.name(mono), cx);
    }
    if !notice(ui, plot, cx) {
        cursor(ui, plot, panel, milliseconds, view.channel, cx);
    }
}

fn cursor(
    ui: &Ui,
    plot: Rect,
    panel: PanelId,
    milliseconds: f32,
    channel_mode: ChannelMode,
    cx: &mut PanelCx<'_>,
) {
    let response = ui.interact(plot, ui.scope_id().with("plot"), Sense::hover());
    let pointer = cx.link.pointer(ui, &response);
    let signal = cx.live.seen(cx.link.linked);
    let note = cx.link.caption(ui, &cx.look, plot, Align2::RIGHT_BOTTOM);
    // It stays where it is, so that one can point at it. That is about the note then, and not about
    // the trace behind it.
    let pointer = pointer.filter(|at| !note.is_some_and(|note| note.contains(*at)));
    let Some(frame) = &signal.scope else {
        return;
    };
    let (start, length) = span(frame, milliseconds);
    let x = |sample: f64| plot.left() + ((sample - start) / length) as f32 * plot.width();
    let line = Stroke::new(1.0, cx.look.tokens.text.gamma_multiply(0.35));
    let mut own = cx.link.is_steered(panel);
    let mut time = cx.link.mark.time;
    if let Some(at) = pointer {
        let sample = start + f64::from((at.x - plot.left()) / plot.width()) * length;
        if !visible(frame, milliseconds).contains(&sample) {
            return;
        }
        let Some(sample) = snap(frame, milliseconds, sample) else {
            return;
        };
        (own, time) = (true, When::At(sample));
        let moment = moment(signal, frame, sample);
        cx.link.point(panel, Some(moment), None);
    }
    let When::At(sample) = time else {
        return;
    };
    let x = x(sample);
    ui.painter().vline(x, plot.y_range(), line);
    if own {
        let after = (sample - start) / length - f64::from(TRIGGER_AT);
        let channel = channel_mode.name(signal.is_mono());
        let mut readout = Readout::default();
        readout.channel(channel);
        readout.add(format!("{} ms", number(after as f32 * milliseconds, 2)));
        cx.link.reading = frame.samples.get(sample as usize).map(|sample| {
            let level = |channel| number(value(channel, *sample), 2);
            let levels = match cx.live.seen(cx.link.linked).is_mono() {
                false if channel_mode == ChannelMode::Stereo => {
                    let [left, right] = [ChannelMode::Left, ChannelMode::Right].map(level);
                    format!("left {left}, right {right}")
                }
                true => level(ChannelMode::Left),
                false => level(channel_mode),
            };
            let mut spoken = readout.clone();
            spoken.add(levels);
            spoken.spoken()
        });
        let left = x > plot.center().x;
        let (anchor, offset) = if left {
            (Align2::RIGHT_BOTTOM, -8.0)
        } else {
            (Align2::LEFT_BOTTOM, 8.0)
        };
        let at = pos2(x + offset, pointer.map_or(plot.center().y, |at| at.y) - 8.0);
        // The reading keeps clear of the note if there is room above it.
        let mut bounds = plot;
        if let Some(note) = note.filter(|note| note.top() - plot.top() > 60.0) {
            bounds.max.y = note.top();
        }
        tag(ui, &cx.look, at, anchor, &readout, bounds);
    }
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
    if view.channel == ChannelMode::Stereo {
        let lanes = &mut view.lanes;
        setting(
            ui,
            &look,
            "Left and right",
            lanes,
            &default.lanes,
            |ui, value| {
                choose(ui, &look, value);
            },
        );
    }
    setting(
        ui,
        &look,
        "Vertical zoom",
        &mut view.gain,
        &default.gain,
        |ui, value| {
            slider(ui, value, ZOOM_RANGE, true, |value| {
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
            slider(ui, value, LINE_RANGE, false, |value| number(value, 1));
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
            slider(ui, value, SCOPE_MS_RANGE, true, |value| {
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
            slider(ui, value, TRIGGER_RANGE, false, |value| number(value, 2));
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

    #[test]
    fn traces_have_the_levels_of_the_spectra() {
        use ChannelMode::{Left, Mid, Right, Side, Stereo};
        let half = 0.5 * FRAC_1_SQRT_2;
        for (sample, expected) in [
            ([0.5, 0.0], [0.5, 0.0, half, half]),
            ([0.5, 0.5], [0.5, 0.5, 2.0 * half, 0.0]),
            ([0.5, -0.5], [0.5, -0.5, 0.0, 2.0 * half]),
            (
                [0.5, 0.25],
                [0.5, 0.25, 0.75 * FRAC_1_SQRT_2, 0.25 * FRAC_1_SQRT_2],
            ),
        ] {
            for (channel, expected) in [Left, Right, Mid, Side].into_iter().zip(expected) {
                let found = value(channel, sample);
                assert!(
                    (found - expected).abs() < 1e-6,
                    "{channel:?} {sample:?}: {found}"
                );
            }
        }
        // Nothing within full scale leaves the picture.
        for channel in [Stereo, Left, Right, Mid, Side] {
            let corners = [[1.0, 1.0], [1.0, -1.0], [-1.0, 1.0], [-1.0, -1.0]];
            let highest = corners
                .map(|it| value(channel, it).abs())
                .into_iter()
                .fold(0.0, f32::max);
            assert!((highest - full_scale(channel)).abs() < 1e-6, "{channel:?}");
        }
    }
}
