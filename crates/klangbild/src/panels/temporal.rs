//! A bounded view of two native ranges. The waveform shares an axis; histories are never blended.

use std::sync::Arc;

use eframe::egui::{Align2, Rect, Sense, Shape, Stroke, Ui, emath::GuiRounding as _, pos2};
use klangbild_core::{Projection, Series};

use super::{CursorStep, PanelCx, history::TimeAxis, label, pixel_at, pixels, spectrum, waveform};
use crate::{
    axis::FrequencyAxis,
    cursor::{Cursor, Found, Mark, When},
    layout::{PanelId, Side},
    live::{Layer, STORED_DB, Signal},
    local_time::{Mode, Pass},
    render::{Bins, HistoryPaint, HistoryView, palette_row, premultiplied},
    settings::Wave,
    theme::font,
    time::{Column, Moment, Part, Place, Strip},
    widgets::{elided, hertz, number},
};

pub fn active(signal: &Signal, linked: bool) -> bool {
    linked && signal.local.mode() != Mode::Off
}

pub(super) fn status(signal: &Signal) -> String {
    let status = signal.local.status();
    let waiting = signal.local.passes()[1].is_none()
        && !status.starts_with("Waiting")
        && status != "Collecting waveform";
    if waiting {
        format!("Waiting · {status}")
    } else {
        status.to_owned()
    }
}

pub(super) fn describe(signal: &Signal, held: bool) -> String {
    let mode = match signal.local.mode() {
        Mode::HitOnce => "Estimated attacks, one shot",
        Mode::HitRepeat => "Estimated attacks, repeat",
        Mode::Beats => "Local beat spans",
        Mode::Off => "Comparison off",
    };
    let [previous, current] = signal.local.passes();
    let time = |name, pass: Option<Pass>| {
        pass.map(|pass| {
            format!(
                "{name} {:.3} to {:.3} seconds from source start",
                pass.start.frame as f64 / f64::from(signal.sample_rate()),
                pass.end as f64 / f64::from(signal.sample_rate())
            )
        })
    };
    let mut text = vec![mode.to_owned(), status(signal)];
    text.extend(held.then_some("Held".to_owned()));
    text.extend(time("previous", previous));
    text.extend(time("current", current));
    if signal.local.missed() {
        text.push("Some estimates were not delivered".to_owned());
    }
    text.join(", ")
}

pub(super) fn parts(signal: &Signal) -> Vec<Part<'_>> {
    let [previous, Some(current)] = signal.local.passes() else {
        return Vec::new();
    };
    let Some([from, _]) = signal.pass_positions(previous.unwrap_or(current)) else {
        return Vec::new();
    };
    let Some([_, to]) = signal.pass_positions(current) else {
        return Vec::new();
    };
    signal
        .timeline
        .parts(&Strip::new(to as f64, (to - from) as f64, 1))
}

pub(super) fn mark(signal: &Signal, cursor: &Cursor) -> Mark {
    let mut mark = Mark::default();
    if cursor.moment.is_some() {
        mark.time = When::Absent("Cursor is outside the comparison");
        if let Some((pass, at)) = selected(signal, cursor)
            && let Place::At(at) = signal.timeline.find(at)
        {
            mark.time = When::At(at);
            mark.hz = cursor.hz;
            mark.pass = Some(pass);
        }
    }
    mark
}

fn contains(pass: Pass, at: Moment) -> bool {
    pass.start.era == at.era && (pass.start.frame..pass.end).contains(&at.frame)
}

fn selected(signal: &Signal, cursor: &Cursor) -> Option<(Pass, Moment)> {
    let at = cursor.moment?;
    // Bare native moments (from other linked panels) prefer the current pass in the overlap.
    // A comparison cursor has an exact range, including when that range rolls to previous.
    signal
        .local
        .passes()
        .into_iter()
        .rev()
        .flatten()
        .find(|pass| cursor.pass.is_none_or(|selected| selected == *pass) && contains(*pass, at))
        .map(|pass| (pass, at))
}

pub(super) fn step(signal: &Signal, cursor: Option<&Cursor>, side: Side) -> CursorStep {
    let [previous, current] = signal.local.passes();
    let Some(current) = current else {
        return CursorStep::default();
    };
    let (selected, here) = cursor
        .and_then(|it| selected(signal, it))
        .map(|(pass, at)| (pass, at.frame))
        .unwrap_or((current, current.trigger));
    let stride = ((selected.end - selected.start.frame) / 100).max(1);
    let relative = here - selected.start.frame;
    let (pass, frame) = match side {
        Side::Left => (selected, here.saturating_sub(stride)),
        Side::Right => (selected, here.saturating_add(stride)),
        Side::Above => {
            let Some(previous) = previous else {
                return CursorStep::default();
            };
            (previous, previous.start.frame + relative)
        }
        Side::Below => (current, current.start.frame + relative),
    };
    CursorStep {
        moment: Some(Moment {
            frame: frame.clamp(pass.start.frame, pass.end - 1),
            ..pass.start
        }),
        pass: Some(pass),
        hz: None,
    }
}

#[derive(Clone, Copy)]
struct PassView {
    pass: Pass,
    time: TimeAxis,
    from: i64,
    to: i64,
}

struct Inspection {
    pass: Pass,
    moment: Moment,
    hz: Option<f32>,
    text: String,
}

impl PassView {
    fn new(signal: &Signal, pass: Pass, span: u64) -> Option<Self> {
        let [from, to] = signal.pass_positions(pass)?;
        let time = TimeAxis {
            edge: from as f64 + span as f64,
            span: span as f64,
        };
        Some(Self {
            pass,
            time,
            from,
            to,
        })
    }

    fn includes(self, position: f64) -> bool {
        position >= self.from as f64 && position < self.to as f64
    }

    fn strip(self, width: f32) -> Strip {
        self.time.strip(width).limited(self.to)
    }

    fn relative(self, position: f64, rate: u32) -> f64 {
        (position - self.from as f64) / f64::from(rate)
    }

    fn label(self, signal: &Signal, name: &str, position: f64) -> String {
        let rate = signal.sample_rate();
        let native = self.pass.start.frame as f64 + position - self.from as f64;
        format!(
            "{name} · {} s into span · {} s from source start",
            number(self.relative(position, rate) as f32, 3),
            number((native / f64::from(rate)) as f32, 3)
        )
    }
}

/// The same actual row may occupy multiple pixels when magnified, but never borrow a row
/// centred outside the pass, interpolate successive rows, or stretch across missing material.
fn history_columns(signal: &Signal, view: PassView, strip: &Strip) -> Vec<Column> {
    let (mut cols, _) = signal.columns(Projection::Stereo, Layer::Stft, strip);
    for (x, column) in cols.iter_mut().enumerate() {
        if strip.samples(x).start >= view.to
            || (column.count == 1
                && signal
                    .timeline
                    .centre_in(Series::Main, *column, 0)
                    .is_none_or(|at| !view.includes(at)))
        {
            column.count = 0;
        }
        column.toward = 0.0;
    }
    cols
}

pub(super) fn show(ui: &mut Ui, rect: Rect, panel: PanelId, wave: &Wave, cx: &mut PanelCx<'_>) {
    let signal = cx.live.view();
    let title = if signal.local.mode() == Mode::Beats {
        "Local beat comparison"
    } else {
        "Estimated hit comparison"
    };
    let status = status(signal);
    let compact = rect.width() < 370.0;
    let ready = signal.local.passes()[1].is_some();
    let heading = if ready && !compact {
        format!("{title} · {status}")
    } else {
        status
    };
    let rect = rect.round_to_pixels(ui.ctx().pixels_per_point());
    if rect.width() < 1.0 || rect.height() < 1.0 {
        return;
    }
    label(ui, &cx.look, rect, Align2::LEFT_TOP, &heading);

    let [previous, Some(current)] = signal.local.passes() else {
        return;
    };
    if rect.height() < 50.0 {
        return;
    }
    let working = rect
        .with_min_y(rect.top() + 22.0)
        .with_max_y(rect.bottom() - 15.0);
    let span =
        (current.end - current.start.frame).max(previous.map_or(0, |p| p.end - p.start.frame));
    let Some(current) = PassView::new(signal, current, span) else {
        return;
    };
    let previous = previous.and_then(|pass| PassView::new(signal, pass, span));
    let wave_box = working
        .with_max_y(working.top() + working.height() * 0.48)
        .round_to_pixels(ui.ctx().pixels_per_point());
    let histories = working.with_min_y(wave_box.bottom());
    let (top, bottom) = histories.split_top_bottom_at_fraction(0.5);
    let [top, bottom] = [top, bottom].map(|r| r.round_to_pixels(ui.ctx().pixels_per_point()));
    let [w, _] = pixels(ui, wave_box);
    let strip = current.strip(w);
    let newest = signal.wave.columns(&signal.timeline, &strip);
    let older = previous.map(|view| signal.wave.columns(&signal.timeline, &view.strip(w)));
    waveform::comparison(ui, wave_box, wave, &newest, older.as_deref(), cx);
    if cx.live.view().local.mode() != Mode::Beats {
        let x = current.time.x(
            wave_box,
            current.from as f64 + (current.pass.trigger - current.pass.start.frame) as f64,
        );
        ui.painter().vline(
            x,
            working.y_range(),
            Stroke::new(1.0, cx.look.tokens.text_muted),
        );
    }
    let end = span as f64 / f64::from(signal.sample_rate());
    let notice = if signal.local.missed() {
        " · estimates missed"
    } else {
        ""
    };
    let footer = format!("0 – {} s{notice}", number(end as f32, 3));
    label(ui, &cx.look, rect, Align2::LEFT_BOTTOM, &footer);
    let legend = if previous.is_some() && compact {
        "Outline: previous"
    } else if previous.is_some() {
        "Outline: previous · solid: current"
    } else {
        "Current envelope"
    };
    if wave_box.height() >= 26.0 {
        label(ui, &cx.look, wave_box, Align2::RIGHT_TOP, legend);
    }

    // Both strips use the same Main stereo ring and frequency scale, with distinct GPU resources
    // for their columns and uniforms. The normal view and duplicates can still share this ring.
    let mut inspected = None;
    if let Some(old) = previous {
        inspected = history(ui, top, panel, old, true, cx);
    } else {
        label(ui, &cx.look, top, Align2::LEFT_CENTER, "Previous: waiting");
    }
    inspected = history(ui, bottom, panel, current, false, cx).or(inspected);
    let response = ui.interact(
        wave_box,
        ui.scope_id().with("comparison-wave"),
        Sense::hover(),
    );
    if let Some(at) = cx.link.pointer(ui, &response) {
        let x = pixel_at(ui, wave_box, at)[0];
        if let Some(position) = signal_at(cx, current, &strip, x) {
            let signal = cx.live.view();
            let text = current.label(signal, "Current envelope", position);
            inspected = signal.timeline.moment(position).map(|moment| Inspection {
                pass: current.pass,
                moment,
                hz: None,
                text,
            });
        }
    }
    if let Some(Inspection {
        pass,
        moment,
        hz,
        text,
    }) = inspected
    {
        cx.link
            .point_with_pass(panel, Some(moment), hz.map(|hz| [hz; 2]), Some(pass));
        cx.link.found(Found {
            moment: Some(moment),
            hz,
        });
        label(ui, &cx.look, wave_box, Align2::LEFT_BOTTOM, &text);
        cx.link.reading = Some(text);
    } else if let (When::At(at), Some(pass)) = (cx.link.mark.time, cx.link.mark.pass)
        && let Some((view, name)) = if pass == current.pass {
            Some((current, "Current"))
        } else {
            previous
                .filter(|old| old.pass == pass)
                .map(|view| (view, "Previous"))
        }
    {
        ui.painter().vline(
            view.time.x(wave_box, at),
            wave_box.y_range(),
            Stroke::new(1.0, cx.look.tokens.text),
        );
        let text = view.label(cx.live.view(), name, at);
        label(ui, &cx.look, wave_box, Align2::LEFT_BOTTOM, &text);
        cx.link.reading = Some(text);
    }
}

fn signal_at(cx: &PanelCx<'_>, view: PassView, strip: &Strip, x: usize) -> Option<f64> {
    cx.live
        .view()
        .timeline
        .position_in(strip, x, Column::default())
        .filter(|at| view.includes(*at))
}

fn history(
    ui: &mut Ui,
    plot: Rect,
    panel: PanelId,
    view: PassView,
    previous: bool,
    cx: &PanelCx<'_>,
) -> Option<Inspection> {
    if plot.height() < 1.0 {
        return None;
    }
    let signal = cx.live.view();
    let name = match (previous, signal.is_mono()) {
        (true, false) => "Previous · Stereo STFT",
        (true, true) => "Previous · Mono STFT",
        (false, false) => "Current · Stereo STFT",
        (false, true) => "Current · Mono STFT",
    };
    let size = pixels(ui, plot);
    let strip = view.strip(size[0]);
    let columns = history_columns(signal, view, &strip);
    let rate = signal.sample_rate();
    let fft = signal.fft_size(Layer::Stft);
    let ring = signal.ring(Projection::Stereo, Layer::Stft);
    let (bins, total, refused) = {
        let ring = ring.lock().expect("never poisoned");
        (
            ring.bins(),
            ring.total(),
            ring.refused
                .contains(&(panel, if previous { 1 } else { 2 })),
        )
    };
    let bounds = FrequencyAxis::Log {
        min: 20.0,
        max: (rate as f32 / 2.0).min(20_000.0),
    };
    let bins = Bins {
        axis: bounds,
        count: bins,
        fft,
        rate,
    };
    let scan = ui
        .push_id(("comparison-scan", previous), |ui| {
            spectrum::scan(ui, bins, size[1] as usize)
        })
        .inner;
    let scale = (STORED_DB.1 - STORED_DB.0) / 65_535.0 / 110.0;
    let known = columns.iter().any(|column| column.count > 0);
    if known {
        let paint = HistoryPaint {
            panel,
            strip: if previous { 1 } else { 2 },
            ring: Arc::clone(ring),
            side: None,
            total,
            columns: columns.clone(),
            scan: Arc::clone(&scan),
            refused,
            window: (ui.ctx().clone(), ui.ctx().viewport_id()),
            view: HistoryView {
                size,
                level_scale: scale,
                level_offset: 0.0,
                palette: palette_row(cx.settings.appearance.palette, cx.theme),
                gap: premultiplied(cx.look.tokens.text_faint.gamma_multiply(0.35)),
                tilt: 0.0,
                contrast: 1.0,
                blend: [0.0; 2],
                _padding: 0,
                _more_padding: [0.0; 2],
            },
        };
        ui.painter().add(Shape::Callback(paint.callback(plot)));
    }
    let label_text = if refused {
        "History unavailable on GPU"
    } else if !known {
        "History: waiting or not retained"
    } else {
        name
    };
    if plot.height() >= 34.0 {
        label(ui, &cx.look, plot, Align2::LEFT_TOP, label_text);
    } else if plot.height() >= 13.0 {
        let compact = if refused || !known {
            "No STFT"
        } else if previous {
            "Previous"
        } else {
            "Current"
        };
        let painter = ui.painter().with_clip_rect(plot);
        elided(
            &painter,
            pos2(plot.left() + 5.0, plot.top() + 2.0),
            Align2::LEFT_TOP,
            (plot.width() - 10.0).max(1.0),
            compact,
            font::small(),
            cx.look.tokens.text,
        );
    }
    ui.painter().hline(
        plot.x_range(),
        plot.top(),
        Stroke::new(1.0, cx.look.tokens.hairline),
    );
    if let When::At(position) = cx.link.mark.time
        && cx.link.mark.pass == Some(view.pass)
    {
        let x = view.time.x(plot, position);
        ui.painter()
            .vline(x, plot.y_range(), Stroke::new(1.0, cx.look.tokens.text));
    }
    let response = ui.interact(
        plot,
        ui.scope_id().with(("compare-history", previous)),
        Sense::hover(),
    );
    let pixel = pixel_at(ui, plot, cx.link.pointer(ui, &response)?);
    let read = scan.read(&ring.lock().expect("never poisoned"), &columns, pixel);
    let row = read.source.and_then(|source| {
        signal
            .timeline
            .centre_in(Series::Main, columns[pixel[0]], source.row?)
    });
    let position = row
        .filter(|at| view.includes(*at))
        .or_else(|| signal_at(cx, view, &strip, pixel[0]))?;
    let hz = read
        .source
        .filter(|source| source.is_own && !refused)
        .map(|source| bins.hz(source.bins[0]) as f32);
    let mut text = view.label(
        signal,
        if previous { "Previous" } else { "Current" },
        position,
    );
    if let Some(hz) = hz {
        text += &format!(" · {}", hertz(hz));
    }
    text += &format!(
        " · {}",
        if refused {
            "History unavailable on GPU".to_owned()
        } else {
            read.peak.text("dBFS")
        }
    );
    signal.timeline.moment(position).map(|moment| Inspection {
        pass: view.pass,
        moment,
        hz,
        text,
    })
}
