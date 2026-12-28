//! Spectrum: the levels of one moment over frequency, with what was right before it.

use std::rc::Rc;

use eframe::egui::{
    Align2, Color32, CursorIcon, Rect, Role, Sense, Shape, Stroke, Ui, WidgetInfo, pos2, vec2,
};

use klangbild_core::Series;

use super::{
    OLD, PanelCx, Readout, compare, hint,
    history::{Age, CLEARED, layout, tell_size},
    name_channel, notice, pixel_at, pixels, spectrum, tag,
};
use crate::{
    axis::{FREQUENCIES, FrequencyAxis, round_values, stft_bin},
    cursor::{Cursor, Found, Mark, When},
    layout::{Panel, PanelId, Side},
    live::{Layer, Live, Missing, Peak, Signal},
    settings::{ChannelMode, Choice as _, Graph},
    slice::{Edges, Partition, Strongest},
    theme::font,
    time::{Gap, Moment, Part, Place, Strip},
    widgets::{Look, explained, hertz_short, number, section, segmented, setting, toggle},
};

/// Seconds of the mean and of the maximum.
const MEAN: f64 = 0.5;
const HIGHEST: f64 = 1.0;
/// How strong the area of the chosen column is.
pub const CHOSEN: f32 = 0.09;

/// One of the three curves. They differ in weight and pattern, not only in colour.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Curve {
    Live,
    Mean,
    Highest,
}

impl Curve {
    const ALL: [Self; 3] = [Self::Live, Self::Mean, Self::Highest];

    fn name(self) -> &'static str {
        match self {
            Self::Live => "Live",
            Self::Mean => "Mean 500 ms",
            Self::Highest => "Max 1 s",
        }
    }

    /// Before its level in a reading, and where there is little room.
    fn short(self) -> &'static str {
        match self {
            Self::Live => "live",
            Self::Mean => "mean",
            Self::Highest => "max",
        }
    }

    fn about(self) -> &'static str {
        match self {
            Self::Live => "The spectrum of this moment",
            Self::Mean => "Mean power of the 500 ms before it",
            Self::Highest => "Highest level of the second before it",
        }
    }

    fn is_on(self, view: &Graph) -> bool {
        match self {
            Self::Live => view.live,
            Self::Mean => view.mean,
            Self::Highest => view.max,
        }
    }

    fn switch(self, view: &mut Graph) -> &mut bool {
        match self {
            Self::Live => &mut view.live,
            Self::Mean => &mut view.mean,
            Self::Highest => &mut view.max,
        }
    }

    fn stroke(self, look: &Look) -> Stroke {
        let tokens = look.tokens;
        match self {
            Self::Live => Stroke::new(1.0, tokens.text_muted),
            Self::Mean => Stroke::new(2.4, tokens.accent),
            Self::Highest => Stroke::new(1.2, tokens.trace),
        }
    }

    /// A line through these points in the way of this curve.
    fn draw(
        self,
        points: impl AsRef<[eframe::egui::Pos2]> + Into<Vec<eframe::egui::Pos2>>,
        look: &Look,
    ) -> Shape {
        let stroke = self.stroke(look);
        match self {
            Self::Highest => dashed(points.as_ref(), stroke),
            _ => Shape::line(points.into(), stroke),
        }
    }
}

/// A finely dashed line. The gaps are shorter than anything that has to be seen in it. The pattern
/// starts over at fixed places, so that a change at one end does not make all of it crawl.
pub fn dashed(points: &[eframe::egui::Pos2], stroke: Stroke) -> Shape {
    const ON: f32 = 4.0;
    const OFF: f32 = 2.5;
    const PLACES: f32 = 24.0;
    let mut dashes = Vec::new();
    let mut along = 0.0;
    for pair in points.windows(2) {
        let (from, way) = (pair[0], pair[1] - pair[0]);
        let length = way.length();
        if (from.x / PLACES).floor() != (pair[1].x / PLACES).floor() {
            along = 0.0;
        }
        let mut at = 0.0;
        while at < length {
            let phase = (along + at) % (ON + OFF);
            let left = if phase < ON { ON } else { ON + OFF } - phase;
            let to = (at + left.max(0.01)).min(length);
            if phase < ON {
                let ends = [at, to].map(|it| from + way * (it / length));
                dashes.push(Shape::line_segment(ends, stroke));
            }
            at = to;
        }
        along += length;
    }
    Shape::Vec(dashes)
}

pub fn axis(view: &Graph, signal: &Signal) -> FrequencyAxis {
    spectrum::frequency_axis(view.scale, view.min_hz, view.max_hz, signal.sample_rate())
}

/// Which moment a graph shows, and why.
#[derive(Clone, Copy, Debug, PartialEq)]
enum State {
    /// Nothing has arrived yet.
    Waiting,
    /// The newest one of a running source.
    Live,
    /// Also the newest one, but the signal has gone on without a spectrum.
    Late,
    /// The end of a held picture. It can look back to an earlier part.
    Held { back: bool },
    /// The one of the cursor.
    Chosen,
    /// The one of the cursor is not here, and no other one stands in for it.
    Gone(&'static str),
}

/// The moment that a graph shows: that of a spectrum, or for a comparison the end of the audio that is
/// compared. It is worked out once for each frame, as a part of the [`Scene`],
/// and nothing else decides about it.
///
/// [`Scene`]: super::Scene
#[derive(Clone, Debug, PartialEq)]
pub struct Shown {
    state: State,
    /// Where it is on the axis of the timeline.
    at: Option<f64>,
    /// Whether the source there has only one channel.
    mono: Option<bool>,
    age: Option<Age>,
    frozen: bool,
}

impl Shown {
    pub fn new(view: &Graph, linked: bool, live: &Live, mark: Mark) -> Self {
        let signal = live.seen(linked);
        let frozen = live.holds(linked);
        let now = if view.compare {
            signal.heard_until()
        } else {
            signal.row_now()
        };
        let (state, at) = match (mark.time, now) {
            (When::At(position), _) => (State::Chosen, Some(position)),
            (When::Absent(why), _) => (State::Gone(why), None),
            (_, None) => (State::Waiting, None),
            (_, row) if frozen => {
                let back = signal.looks_back();
                (State::Held { back }, row)
            }
            (_, Some(row)) if is_old(signal, row) => (State::Late, Some(row)),
            (_, row) => (State::Live, row),
        };
        Self {
            state,
            at,
            mono: at.and_then(|at| signal.timeline.is_mono_at(at)),
            age: at.and_then(|at| Age::new(live, linked, at)),
            frozen,
        }
    }

    /// Its source.
    pub fn parts<'a>(&self, signal: &'a Signal) -> Vec<Part<'a>> {
        let Some(at) = self.at else {
            return Vec::new();
        };
        // The end of a source is not a part of it any more.
        let parts = |edge| signal.timeline.parts(&Strip::new(edge, 1.0, 1));
        let there = parts(at.floor() + 1.0);
        if there.is_empty() {
            parts(at.floor())
        } else {
            there
        }
    }

    pub fn at(&self) -> Option<f64> {
        self.at
    }

    /// Up to where the audio goes that may be in what is before this spectrum. With the cursor that
    /// is its moment, and otherwise the end of what is behind the last spectrum on screen.
    fn until(&self, signal: &Signal) -> Option<f64> {
        let at = self.at?;
        if self.state == State::Chosen {
            return Some(at);
        }
        let end = at + signal.timeline.window(Series::Main) as f64 / 2.0;
        Some(signal.heard_until().map_or(end, |heard| heard.min(end)))
    }

    pub fn mono(&self) -> Option<bool> {
        self.mono
    }

    pub fn age(&self) -> Option<&Age> {
        self.age.as_ref()
    }

    /// Why there is nothing to show without a moment.
    pub fn absence(&self) -> &'static str {
        match self.state {
            State::Gone(why) => why,
            _ => "No signal yet",
        }
    }

    /// What a time that is counted back from this moment ends with, if that is not now.
    pub fn end_name(&self) -> Option<&'static str> {
        match self.state {
            State::Waiting | State::Live => None,
            State::Late => Some("the last spectrum"),
            State::Held { back: false } => Some("the freeze"),
            State::Held { back: true } => Some("this moment"),
            State::Chosen | State::Gone(_) => Some("the cursor"),
        }
    }

    /// Whether it is of now, which needs no words.
    pub fn is_now(&self) -> bool {
        matches!(self.state, State::Waiting | State::Live)
    }

    /// Says from when it is, if that is not now and nothing in the graph itself does. `told` says
    /// that the header calls it held already.
    pub fn note(&self, told: bool) -> Option<String> {
        let age = self.age.as_ref()?;
        match (self.state, age) {
            (State::Held { back: true }, Age::Seconds(_)) if !told => {
                Some(format!("held at {}", age.text()))
            }
            (State::Held { back: true } | State::Late | State::Chosen, _) => Some(age.text()),
            _ => None,
        }
    }

    /// From when it is, for screen readers.
    pub fn describe(&self) -> String {
        let time = match (self.state, &self.age) {
            (State::Gone(_), _) => "chosen moment not available".to_owned(),
            (State::Live, _) => "now".to_owned(),
            (_, Some(age)) => age.spoken(),
            (_, None) if self.at.is_some() => "between two sources".to_owned(),
            (_, None) => "no signal yet".to_owned(),
        };
        if self.frozen {
            format!("{time}, frozen")
        } else {
            time
        }
    }
}

pub fn mark(view: &Graph, signal: &Signal, cursor: &Cursor) -> Mark {
    let time = cursor
        .moment
        .map(|moment| match signal.timeline.find(moment) {
            Place::At(position) => When::At(position),
            Place::Later => When::Absent("The chosen moment has no spectrum yet"),
            Place::Earlier => When::Absent("The chosen moment is no longer kept"),
        });
    Mark {
        pass: None,
        time: time.unwrap_or_default(),
        hz: spectrum::mark_hz(axis(view, signal), cursor.hz),
    }
}

/// One row in time, or one hundredth of the picture in frequency but never less than one bin. A
/// step in frequency leaves the time alone, so that a running graph goes on. `chosen` is the moment
/// that was set before, also if it is not here.
pub fn step(
    view: &Graph,
    signal: &Signal,
    from: Mark,
    chosen: Option<Moment>,
    side: Side,
) -> (Option<Moment>, Option<[f32; 2]>) {
    let timeline = &signal.timeline;
    let set = match from.time {
        When::At(position) => Some(position),
        _ => None,
    };
    let row = |towards: f64| match set {
        Some(at) => {
            let known = timeline.row_at(at).map_or(at, |row| row.centre);
            let next = timeline.row_from(
                Series::Main,
                known + towards * timeline.hop(Series::Main),
                towards > 0.0,
            );
            next.or(Some(at))
        }
        None => signal.row_now(),
    };
    let at_row = |towards| row(towards).and_then(|position| timeline.moment(position));
    let (moment, up) = match side {
        Side::Left => (at_row(-1.0), 0.0),
        Side::Right => (at_row(1.0), 0.0),
        Side::Above => (chosen, 1.0),
        Side::Below => (chosen, -1.0),
    };
    let axis = axis(view, signal);
    if view.compare {
        return (moment, compare::step(axis, from.hz, side));
    }
    let size = signal.fft_size(Layer::Stft);
    let bin = |hz: f32| stft_bin(hz, size, signal.sample_rate());
    let hz = |bin: f32| bin / stft_bin(1.0, size, signal.sample_rate());
    let (lowest, highest) = (bin(axis.hz(0.0)).ceil(), bin(axis.hz(1.0)).floor());
    let to = match from.hz {
        Some([low, high]) => {
            let now = (axis.position(low) + axis.position(high)) / 2.0;
            let far = bin(axis.hz(now + up * 0.01)).round();
            let known = bin(axis.hz(now)).round();
            if up > 0.0 {
                far.max(known + 1.0)
            } else if up < 0.0 {
                far.min(known - 1.0)
            } else {
                known
            }
        }
        // The first step only brings the cursor to the middle.
        None => bin(axis.hz(0.5)).round(),
    };
    let to = hz(to.min(highest).max(lowest));
    (moment, Some([to, to]))
}

/// Whether a running graph shows something that is not of now.
fn is_old(signal: &Signal, position: f64) -> bool {
    // The newest row is always as old as half of the samples behind it.
    let age = signal.timeline.age(position, signal.timeline.end());
    age.is_none_or(|age| age > OLD + signal.timeline.support(Series::Main))
}

/// What there is to draw of one curve.
struct Trace {
    curve: Curve,
    /// Of the needed bins, or `None` until there is enough time behind it.
    levels: Option<Vec<f32>>,
}

/// Where the picture is, whether it has labels, and where its legend is if there is room for one.
///
/// The legend has a line of its own, so it never covers a curve. It is below, because a header that
/// appears near the pointer covers what is at the top.
pub fn areas(ui: &Ui, rect: Rect, labels: bool) -> (Rect, bool, Option<Rect>) {
    let (mut plot, labels, _) = layout(ui, rect, labels);
    let scale = ui.ctx().pixels_per_point();
    let legend = (labels && rect.height() > 150.0).then(|| {
        plot.max.y = ((plot.bottom() - 18.0) * scale).round() / scale;
        let top = plot.bottom() + 21.0;
        Rect::from_x_y_ranges(plot.x_range(), top..=top + 16.0)
    });
    (plot, labels, legend)
}

pub fn show(ui: &mut Ui, rect: Rect, panel: &mut Panel, cx: &mut PanelCx<'_>) {
    let (id, linked) = (panel.id, panel.linked);
    let scene = Rc::clone(&cx.link.scene);
    let Some(shown) = &scene.spectrum else {
        return;
    };
    let crate::layout::View::Spectrum(view) = &mut panel.view else {
        return;
    };
    if let Some(compared) = &scene.compared {
        compare::show(ui, rect, id, linked, view, compared, cx);
        return;
    }
    let tokens = cx.look.tokens;
    let (plot, labels, legend) = areas(ui, rect, view.labels);
    let scale = ui.ctx().pixels_per_point();

    let signal = cx.live.seen(linked);
    let axis = axis(view, signal);
    let width = pixels(ui, plot)[0] as usize;
    let bins = signal.bins();
    let edges = Edges::new(view.columns, width);
    let columns = edges.columns();
    let partition = Partition::new(axis, columns, bins, signal.sample_rate());
    let needed = partition.needed();
    let traces = shown.at.map(|at| {
        let projection = view.channel.projection();
        // Each one holds the rows, so there is never more than one at a time.
        let mut levels = Some(signal.slice(projection, at)?.levels(&needed));
        let before = signal.slice_before(projection, shown.until(signal).unwrap_or(at));
        let curves = Curve::ALL.into_iter().filter(|curve| curve.is_on(view));
        let traces = curves.map(|curve| Trace {
            curve,
            levels: match curve {
                Curve::Live => levels.take(),
                Curve::Mean => before.as_ref().and_then(|it| it.mean(MEAN, &needed)),
                Curve::Highest => before.as_ref().and_then(|it| it.highest(HIGHEST, &needed)),
            },
        });
        Ok(traces.collect::<Vec<_>>())
    });

    let (lowest, range) = (view.min_db, view.max_db - view.min_db);
    let y = |level: f32| {
        // What is too high stays at the edge. What is too low is not there, instead of looking like
        // the lowest level.
        let unit = ((level - lowest) / range).min(1.0);
        (plot.bottom() - unit * plot.height()).min(plot.bottom() + 3.0)
    };
    let x = |unit: f32| plot.left() + unit * plot.width();
    grid(ui, plot, axis, view, labels, cx);

    let (traces, why) = match traces {
        Some(Ok(traces)) => (traces, None),
        Some(Err(missing)) => {
            let is_cleared = shown.at.is_some_and(|at| signal.timeline.is_cleared(at));
            let why = match missing {
                Missing::Row(_) if is_cleared => capital(CLEARED),
                _ => explain(missing, view.channel, shown.mono),
            };
            (Vec::new(), Some(why))
        }
        None => match shown.state {
            State::Gone(why) => (Vec::new(), Some(why.to_owned())),
            _ if cx.live.seen(linked).is_running() => {
                (Vec::new(), Some("No spectrum yet".to_owned()))
            }
            _ => (Vec::new(), None),
        },
    };
    let painter = ui.painter().with_clip_rect(plot.intersect(ui.clip_rect()));
    let bars = view.columns.is_some();
    let ends = |column: usize| {
        let pixels = edges.pixels(column);
        [pixels.start, pixels.end].map(|x| plot.left() + x as f32 / scale)
    };
    // The heavy line first, so that the fine ones stay visible on it.
    let mean = traces.iter().filter(|trace| trace.curve == Curve::Mean);
    let others = traces.iter().filter(|trace| trace.curve != Curve::Mean);
    for trace in mean.chain(others) {
        let Some(levels) = &trace.levels else {
            continue;
        };
        if bars {
            for column in 0..columns {
                let Some((_, level)) = partition.strongest(levels, column) else {
                    continue;
                };
                let [left, right] = ends(column);
                let gap = if right - left > 4.0 { 1.0 } else { 0.0 };
                let top = y(level);
                if trace.curve == Curve::Live {
                    let bar = Rect::from_min_max(pos2(left, top), pos2(right - gap, plot.bottom()));
                    painter.rect_filled(bar, 0.0, tokens.text_muted.gamma_multiply(0.45));
                } else {
                    let ends = [pos2(left, top), pos2(right - gap, top)];
                    painter.add(trace.curve.draw(ends, &cx.look));
                }
            }
            continue;
        }
        let corners = partition.corners(levels);
        let points: Vec<_> = corners
            .into_iter()
            .map(|(bin, level)| pos2(x(partition.position(bin)), y(level)))
            .collect();
        painter.add(trace.curve.draw(points, &cx.look));
    }

    if let Some(line) = legend {
        show_legend(ui, line, view, &traces, shown.is_now(), cx);
    }
    if let Some(text) = &why {
        hint(ui, &cx.look, plot, text);
        cx.link.reading = Some(text.clone());
    }
    name_channel(ui, plot, scene.channel.as_deref(), cx);
    tell_size(ui, plot, cx);

    let stopped = notice(ui, plot, cx);
    let response = ui.interact(plot, ui.scope_id().with("plot"), Sense::hover());
    if stopped {
        return;
    }
    let pointer = cx.link.pointer(ui, &response);
    let pointer = pointer.map(|at| (at, pixel_at(ui, plot, at)[0]));
    let centre = |x: usize| plot.left() + (x as f32 + 0.5) / scale;
    if let Some((_, pixel)) = pointer {
        // There is no time under the pointer. A moment that the keyboard has set stays, but only
        // where it belongs.
        let keeps = |it: &Cursor| it.panel == id || (it.by_key && it.reaches(id, linked));
        let moment = cx.link.cursor.filter(keeps);
        let moment = moment.and_then(|it| it.seen_from(id).moment);
        let hz = axis.hz((pixel as f32 + 0.5) / width as f32);
        cx.link.point(id, moment, Some([hz, hz]));
    }
    let mark = cx.link.mark;
    let line = Stroke::new(1.0, tokens.text.gamma_multiply(0.35));
    let marked = mark.hz.map(|range| {
        range.map(|hz| {
            let pixel = (axis.position(hz) * width as f32).floor();
            pixel.clamp(0.0, width as f32 - 1.0) as usize
        })
    });
    // The keyboard goes from bin to bin, so the line stays in the column that has the bin.
    let steered = marked.zip(mark.hz).filter(|_| cx.link.is_steered(id));
    let steered = steered.map(|([x, _], [hz, _])| {
        let Some((column, _)) = partition.find(hz) else {
            return x;
        };
        let pixels = edges.pixels(column);
        x.clamp(pixels.start, pixels.end - 1)
    });
    let read = pointer.map(|(_, x)| x).or(steered);
    if read.is_none() {
        if let Some([low, high]) = marked {
            ui.painter().vline(centre(low), plot.y_range(), line);
            if high > low {
                ui.painter().vline(centre(high), plot.y_range(), line);
            }
        }
        cx.link.caption(ui, &cx.look, plot, Align2::RIGHT_TOP);
        return;
    }
    let is_known = why.is_none() && !traces.is_empty();
    let told = read.filter(|_| is_known).map(|pixel| {
        let column = edges.column(pixel);
        (column, reading(&partition, &traces, column))
    });
    // Linked views go to the bin that is read here. A column is much wider than what is pointed at,
    // and its strongest bin can change all the time, so there they keep to the pointer.
    if let Some((column, found)) = &told
        && !bars
        && !partition.inside(*column).is_empty()
        && let Some((bin, _)) = found.at
    {
        cx.link.found(Found {
            moment: None,
            hz: Some(partition.hz(bin)),
        });
    }
    let Some(pixel) = read.filter(|_| view.readout || pointer.is_none()) else {
        cx.link.caption(ui, &cx.look, plot, Align2::RIGHT_TOP);
        return;
    };
    ui.painter().vline(centre(pixel), plot.y_range(), line);
    let Some((column, found)) = told else {
        cx.link.caption(ui, &cx.look, plot, Align2::RIGHT_TOP);
        return;
    };
    if bars {
        // Which of them it is about. The dot is at the bin inside that is its peak.
        let [left, right] = ends(column);
        let area = Rect::from_x_y_ranges(left..=right, plot.y_range());
        painter.rect_filled(area, 0.0, tokens.text.gamma_multiply(CHOSEN));
    }
    if let Some((bin, level)) = found.at {
        let at = pos2(x(partition.position(bin)), y(level));
        if plot.expand(1.0).contains(at) {
            painter.circle_filled(at, 3.0, tokens.text);
        }
    }
    let mut readout = Readout::default();
    readout.channel(shown.mono.and_then(|mono| view.channel.name(mono)));
    readout.0.extend(found.readout.0);
    let hz = if pointer.is_some() {
        axis.hz((pixel as f32 + 0.5) / width as f32)
    } else {
        mark.hz.expect("keyboard cursor has a frequency")[0]
    };
    readout.detail(format!("Cursor {}", crate::widgets::cursor_frequency(hz)));
    readout.age(shown.age.as_ref().filter(|_| !shown.is_now()));
    cx.link.reading = Some(readout.spoken());
    let left = centre(pixel) > plot.center().x;
    let (anchor, offset) = if left {
        (Align2::RIGHT_BOTTOM, -8.0)
    } else {
        (Align2::LEFT_BOTTOM, 8.0)
    };
    let height = pointer.map_or(plot.center().y, |(at, _)| at.y);
    let at = pos2(centre(pixel) + offset, height - 8.0);
    tag(ui, &cx.look, at, anchor, &readout, plot);
}

fn explain(missing: Missing, channel: ChannelMode, mono: Option<bool>) -> String {
    let name = match mono {
        Some(true) => "Mono",
        _ => channel.label(),
    };
    match missing {
        Missing::Channel => format!("{name} was not analysed"),
        Missing::Row(gap) => capital(gap.map_or("no data", Gap::text)),
    }
}

fn capital(text: &str) -> String {
    text[..1].to_uppercase() + &text[1..]
}

/// What a column shows, in words, and the bin that the first curve has there.
struct Reading {
    readout: Readout,
    at: Option<Strongest>,
}

fn reading(partition: &Partition, traces: &[Trace], column: usize) -> Reading {
    let start = partition.needed().start;
    let nearest = partition
        .inside(column)
        .is_empty()
        .then(|| partition.nearest(column));
    let find = |levels: &[f32]| match nearest {
        Some(bin) => bin.map(|bin| (bin, levels[bin - start])),
        None => partition.strongest(levels, column),
    };
    let mut readout = Readout::default();
    let mut texts = Vec::new();
    let mut at: Option<Strongest> = None;
    for trace in traces {
        let found = trace.levels.as_ref().map(|levels| find(levels));
        let name = match trace.curve {
            Curve::Live => String::new(),
            curve => format!("{} ", curve.short()),
        };
        let Some(found) = found else {
            texts.push(format!("{name}not ready"));
            continue;
        };
        let Some((bin, level)) = found else {
            continue;
        };
        let peak = Peak {
            level: Some(level),
            gap: None,
            unsupported: false,
        };
        let unit = if at.is_none() { "dBFS" } else { "dB" };
        let mut text = format!("{name}{}", peak.text(unit));
        match at {
            None => {
                let nearest = nearest.map_or("", |_| "nearest bin ");
                readout.add(format!("{nearest}{}", partition.name(bin)));
                at = Some((bin, level));
            }
            // The strongest one can be another in each curve.
            Some((first, _)) if first != bin => {
                text += &format!(" at {}", partition.name(bin));
            }
            _ => {}
        }
        texts.push(text);
    }
    // The other curves are details of the first one.
    let mut texts = texts.into_iter();
    if let Some(first) = texts.next() {
        readout.add(first);
        texts.for_each(|text| readout.detail(text));
    }
    Reading { readout, at }
}

/// The lines and names of frequencies.
pub fn frequency_grid(
    ui: &Ui,
    plot: Rect,
    axis: FrequencyAxis,
    view: &Graph,
    labels: bool,
    cx: &PanelCx<'_>,
) {
    let tokens = cx.look.tokens;
    let color = tokens.text_faint;
    let line = Stroke::new(1.0, tokens.grid);
    let small = font::small();
    for hz in axis.ticks(44.0 / plot.width()) {
        let x = plot.left() + axis.position(hz) * plot.width();
        if view.grid {
            ui.painter().vline(x, plot.y_range(), line);
        }
        if labels {
            let at = pos2(x, plot.bottom() + 11.0);
            let text = hertz_short(hz);
            ui.painter()
                .text(at, Align2::CENTER_CENTER, text, small.clone(), color);
        }
    }
}

pub fn grid(
    ui: &Ui,
    plot: Rect,
    axis: FrequencyAxis,
    view: &Graph,
    labels: bool,
    cx: &PanelCx<'_>,
) {
    frequency_grid(ui, plot, axis, view, labels, cx);
    let tokens = cx.look.tokens;
    let color = tokens.text_faint;
    let line = Stroke::new(1.0, tokens.grid);
    let small = font::small();
    // Whole numbers, because there is no room for others.
    let spacing = (plot.height() / (view.max_db - view.min_db)).max(28.0);
    let levels = round_values(view.min_db, view.max_db, plot.height(), spacing);
    let decimals = levels.decimals();
    for level in levels.values {
        let share = (level - view.min_db) / (view.max_db - view.min_db);
        let y = plot.bottom() - share * plot.height();
        if view.grid {
            ui.painter().hline(plot.x_range(), y, line);
        }
        if labels {
            let at = pos2(plot.left() - 7.0, y.max(plot.top() + 3.0));
            let text = number(level, decimals);
            ui.painter()
                .text(at, Align2::RIGHT_CENTER, text, small.clone(), color);
        }
    }
}

/// Names the curves with a piece of each. A click switches one off or on.
fn show_legend(
    ui: &mut Ui,
    line: Rect,
    view: &mut Graph,
    traces: &[Trace],
    is_now: bool,
    cx: &PanelCx<'_>,
) {
    const SAMPLE: f32 = 16.0;
    const SPACE: f32 = 14.0;
    let tokens = cx.look.tokens;
    let ready = |curve: Curve| {
        let mut own = traces.iter().filter(|trace| trace.curve == curve);
        own.all(|trace| trace.levels.is_some())
    };
    let layout = |text: String| {
        let painter = ui.painter();
        painter.layout_no_wrap(text, font::small(), Color32::PLACEHOLDER)
    };
    let name = |curve: Curve, short: bool| {
        let name = match curve {
            Curve::Live if !is_now => "Moment",
            _ if short => curve.short(),
            _ => curve.name(),
        };
        match ready(curve) {
            true => name.to_owned(),
            false => format!("{name}, not ready"),
        }
    };
    let all = [false, true].map(|short| Curve::ALL.map(|curve| layout(name(curve, short))));
    // The others keep their place when the name of the first one changes.
    let first = layout("Moment".to_owned()).size().x;
    let width = |names: &[std::sync::Arc<eframe::egui::Galley>; 3]| {
        let names: f32 = names.iter().map(|name| name.size().x.max(first)).sum();
        names + 3.0 * (SAMPLE + 5.0) + 2.0 * SPACE
    };
    // The options have them too, for panels without enough room.
    let Some(galleys) = all.into_iter().find(|names| width(names) <= line.width()) else {
        return;
    };
    let mut left = line.left();
    for (curve, galley) in Curve::ALL.into_iter().zip(galleys) {
        let size = vec2(SAMPLE + 5.0 + galley.size().x, line.height());
        let place = Rect::from_min_size(pos2(left, line.top()), size);
        left = place.right().max(place.left() + SAMPLE + 5.0 + first) + SPACE;
        let id = ui.scope_id().with(curve.name());
        let response = ui.interact(place.expand2(vec2(4.0, 1.0)), id, Sense::click());
        if response.clicked() {
            let on = curve.switch(view);
            *on = !*on;
        }
        let on = curve.is_on(view);
        // What it says, and never the short form.
        let spoken = name(curve, false);
        response.widget_info(|| WidgetInfo::selected(Role::CheckBox, true, on, &spoken));
        let color = match (on, response.hovered() || response.has_focus()) {
            (_, true) => tokens.text,
            (true, false) => tokens.text_muted,
            (false, false) => tokens.text_faint,
        };
        let y = place.center().y;
        let sample = [
            pos2(place.left(), y + 2.5),
            pos2(place.left() + SAMPLE, y - 2.5),
        ];
        if on {
            ui.painter().add(curve.draw(sample, &cx.look));
        }
        let at = pos2(place.left() + SAMPLE + 5.0, y - galley.size().y / 2.0);
        if !on {
            let line = Stroke::new(1.0, color);
            let across = at.x..=at.x + galley.size().x;
            ui.painter().hline(across, y + 0.5, line);
        }
        ui.painter()
            .galley_with_override_text_color(at, galley, color);
        if response.has_focus() {
            let line = Stroke::new(1.0, tokens.accent);
            ui.painter().hline(place.x_range(), place.bottom(), line);
        }
        let text = format!("{}. Click to switch it on or off.", curve.about());
        response
            .on_hover_cursor(CursorIcon::PointingHand)
            .on_hover_text(text);
    }
}

/// Explains the curves with a piece of each.
pub fn legend(ui: &mut Ui, look: &Look, view: &Graph) {
    if view.compare {
        compare::legend(ui, look);
        return;
    }
    section(ui, look, "What it shows", "");
    for curve in Curve::ALL {
        explained(ui, look, 18.0, curve.about(), |ui, place| {
            let ends = [place.left_center(), place.right_center()];
            ui.painter().add(curve.draw(ends, look));
        });
    }
    ui.add_space(6.0);
}

pub fn options(ui: &mut Ui, id: PanelId, view: &mut Graph, cx: &mut PanelCx<'_>) {
    let look = cx.look;
    compare::options(ui, id, view, cx);
    section(ui, &look, "Picture", "");
    let default = Graph::default();
    spectrum::scale_setting(ui, &look, &mut view.scale, &default.scale);
    let range = [&mut view.min_hz, &mut view.max_hz];
    let usual = [default.min_hz, default.max_hz];
    let rate = cx.live.seen(cx.link.linked).sample_rate();
    let there = (rate, spectrum::limits(rate));
    spectrum::frequency_settings(ui, &look, range, usual, FREQUENCIES, there);
    let names = ["Lowest level", "Highest level"];
    let range = [&mut view.min_db, &mut view.max_db];
    spectrum::level_settings(ui, &look, names, range, [default.min_db, default.max_db]);
    let curves = Curve::ALL.into_iter().filter(|_| !view.compare);
    for curve in curves.collect::<Vec<_>>() {
        let usual = curve.is_on(&default);
        let value = curve.switch(view);
        setting(ui, &look, curve.name(), value, &usual, |ui, value| {
            toggle(ui, &look, value, curve.name());
        });
    }
    if !view.compare {
        let columns = &mut view.columns;
        setting(ui, &look, "Columns", columns, &default.columns, |ui, it| {
            let choices = [
                (None, "Off"),
                (Some(24), "24"),
                (Some(48), "48"),
                (Some(96), "96"),
            ];
            segmented(ui, &look, it, &choices);
        });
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
    if view.compare {
        // It has an FFT size of its own, which is a part of the method.
        return;
    }
    section(ui, &look, "Analysis", "Shared by all panels and windows.");
    spectrum::fft_setting(ui, cx);
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use eframe::egui::{Event, Key, Pos2, epaint::ClippedShape};
    use klangbild_core::{Channels, Event as EngineEvent, Projection, Spectrum, SpectrumRow};
    use serde_json::{Value, json};

    use super::*;
    use crate::{
        action::{ACTIONS, Action},
        app::tests::Bench,
        cursor::tests::{
            click, cursor_color, draw_until_calm, heard, levels, lines, named, observed, panel,
            place, press, rows, split, steady, tabs, texts,
        },
        layout::{BUILTIN, Kind, LATER, MAIN, View, builtin},
        lenient,
        live::tests::{row, running},
        settings::Headers,
        widgets::{hertz_apart, tests::look},
    };

    /// A panel with these settings.
    fn graph(settings: Value) -> Value {
        json!({ "tabs": [{ "kind": "spectrum", "settings": settings }], "active": 0 })
    }

    fn alone(root: Value) -> Value {
        json!({ "windows": [{ "number": 1, "root": root }] })
    }

    /// A row in which every bin has a level of its own.
    fn row_with(
        epoch: u64,
        frame: u64,
        bins: usize,
        projections: &[Projection],
        level: impl Fn(usize) -> f32,
    ) -> SpectrumRow {
        let stft: std::sync::Arc<[f32]> = (0..bins).map(level).collect();
        let spectrum = |projection: &Projection| Spectrum {
            projection: *projection,
            stft_db: stft.clone(),
            mel_db: vec![-50.0; 80].into(),
        };
        SpectrumRow {
            fft_size: 2 * (bins - 1),
            spectra: projections.iter().map(spectrum).collect(),
            ..row(epoch, frame, 0.0)
        }
    }

    /// Without it a long test would be told that its source is silent.
    fn audible() -> EngineEvent {
        EngineEvent::Meters(klangbild_core::Meters {
            end: klangbild_core::Stamp { epoch: 1, frame: 1 },
            channels: vec![klangbild_core::ChannelMeter {
                peak_dbfs: -6.0,
                ..Default::default()
            }],
            ..Default::default()
        })
    }

    /// The area of the picture, which its grid spans.
    fn area(shapes: &[ClippedShape]) -> Rect {
        let grid = look().tokens.grid;
        let mut area = Rect::NOTHING;
        for shape in shapes {
            if let Shape::LineSegment {
                points: [a, b],
                stroke,
            } = &shape.shape
                && stroke.color == grid
            {
                area = area.union(Rect::from_two_pos(*a, *b));
            }
        }
        area
    }

    /// Corners of a solid curve.
    fn corners(shapes: &[ClippedShape], curve: Curve) -> Vec<Pos2> {
        let stroke = curve.stroke(&look());
        let mut paths = shapes.iter().filter_map(|shape| match &shape.shape {
            Shape::Path(path)
                if path.stroke.width == stroke.width
                    && path.stroke.color
                        == eframe::egui::epaint::ColorMode::Solid(stroke.color)
                    && path.points.len() > 2 =>
            {
                Some(path.points.clone())
            }
            _ => None,
        });
        paths.next().unwrap_or_default()
    }

    /// Ends of all dashes in the picture.
    fn dashes(shapes: &[ClippedShape]) -> Vec<Pos2> {
        let stroke = Curve::Highest.stroke(&look());
        let mut ends = Vec::new();
        for shape in shapes {
            let mut add = |shape: &Shape| {
                if let Shape::LineSegment {
                    points,
                    stroke: own,
                } = shape
                    && *own == stroke
                {
                    ends.extend(points);
                }
            };
            match &shape.shape {
                Shape::Vec(all) => all.iter().for_each(&mut add),
                other => add(other),
            }
        }
        ends
    }

    /// What is said at the pointer or at the cursor of the keyboard.
    fn said(shapes: &[ClippedShape]) -> String {
        let texts = texts(shapes);
        let text = texts.into_iter().find(|text| text.contains("dBFS"));
        let text = text.unwrap_or_default().replace('\u{a0}', " ");
        text.replace('\n', " | ")
            .replace("   ", " | ")
            .replace(", ", " | ")
    }

    fn level_in(text: &str) -> f32 {
        let text = text.trim().replace('\u{2212}', "-");
        let mut words = text.split(' ').filter_map(|word| word.parse().ok());
        words.next().unwrap_or(f32::NAN)
    }

    /// Puts the cursor of the keyboard into a panel.
    fn put(bench: &mut Bench, panel: PanelId, moment: Option<Moment>, hz: Option<f32>) {
        bench.app.cursor = Some(Cursor {
            pass: None,
            moment,
            hz: hz.map(|hz| [hz, hz]),
            panel,
            window: MAIN,
            linked: true,
            by_key: true,
            found: Default::default(),
        });
    }

    fn at(bench: &Bench, epoch: u64, frame: u64) -> Option<Moment> {
        let era = bench.feed_lock().live.view().timeline.era().unwrap();
        Some(Moment {
            era: crate::time::Era { epoch, ..era },
            frame,
        })
    }

    #[test]
    fn curves_and_pointer_show_the_bins_at_every_size_range_and_scale() {
        let peaks = |bins: usize, first: usize| {
            let every = if bins > 2000 { 97 } else { 41 };
            let peak = move |bin: usize| {
                let own = bin >= 2 && bin % every == first;
                own.then(|| -8.0 - (bin / every % 40) as f32)
            };
            move |bin: usize| peak(bin).unwrap_or(-95.0 - (bin % 7) as f32)
        };
        let (mut drawn, mut read, mut nearest) = (0, 0, 0);
        for bins in [1025, 4097] {
            let now = peaks(bins, 5);
            let earlier = peaks(bins, 23);
            // The earlier ones are only in the maximum: 60 rows ago, which is more than 500 ms.
            let highest = |bin: usize| now(bin).max(earlier(bin));
            let mut bench = Bench::new("graph-sweep");
            bench.feed(vec![running("output:1.5", 1, Channels::Stereo), audible()]);
            let half = bins as u64 - 1;
            let rows = (0..160).map(|index| {
                let frame = half + index * 512;
                let stereo = [Projection::Stereo];
                EngineEvent::Spectrum(match index {
                    99 => row_with(1, frame, bins, &stereo, earlier),
                    _ => row_with(1, frame, bins, &stereo, now),
                })
            });
            bench.feed(rows.collect());
            for (scale, min, max) in [
                ("log", 30.0, 20_000.0),
                ("linear", 30.0, 20_000.0),
                ("log", 100.0, 900.0),
                ("linear", 8_000.0, 14_000.0),
                ("log", 5_000.0, 24_000.0),
            ] {
                let settings = json!({
                    "scale": scale, "min_hz": min, "max_hz": max, "min_db": -110.0,
                });
                bench.arrange(alone(graph(settings)));
                for (width, pixel) in [
                    (200.0, 1.0),
                    (333.0, 1.25),
                    (701.0, 1.5),
                    (1280.0, 1.0),
                    (1013.0, 2.0),
                ] {
                    bench.scale = pixel;
                    bench.size = Some(vec2(width, 640.0));
                    bench.pass(MAIN, vec![Event::PointerGone]);
                    let (shapes, _) = bench.pass(MAIN, Vec::new());
                    let area = area(&shapes);
                    let columns = (area.width() * pixel).round() as usize;
                    let case = format!("{bins} {scale} {min} {max} {width} * {pixel}");
                    let hz = |bin: usize| bin as f64 * 24_000.0 / (bins - 1) as f64;
                    let (min, max): (f64, f64) = (min, max);
                    let unit = |bin: usize| match scale {
                        "log" => (hz(bin) / min).ln() / (max / min).ln(),
                        _ => (hz(bin) - min) / (max - min),
                    };
                    let x = |bin: usize| area.left() + unit(bin) as f32 * area.width();
                    let y = |level: f32| area.bottom() - (level + 110.0) / 116.0 * area.height();
                    let inside: Vec<_> = (1..bins)
                        .filter(|bin| (0.0..=1.0).contains(&unit(*bin)))
                        .collect();
                    let column = |bin: usize| unit(bin) * columns as f64;
                    // Those that are certainly in the same column, and those that could be.
                    let near = |bin: usize, x: usize, slack: f64| {
                        let last = x + 1 == columns;
                        let to = (x + 1) as f64 + if last { 0.1 } else { slack };
                        (x as f64 - slack..to).contains(&column(bin))
                    };
                    for curve in [Curve::Live, Curve::Mean] {
                        let corners = corners(&shapes, curve);
                        assert!(corners.len() > 5, "{case}");
                        assert!(corners.is_sorted_by(|a, b| a.x < b.x), "{case}");
                        for corner in &corners {
                            // Each of them is a bin with its own level.
                            let real = (1..bins).any(|bin| {
                                (x(bin) - corner.x).abs() < 0.05
                                    && (y(now(bin)) - corner.y).abs() < 0.1
                            });
                            assert!(real, "{corner:?} is no bin, {case}");
                        }
                        for bin in inside.iter().copied().filter(|bin| now(*bin) > -60.0) {
                            let own = column(bin) as usize;
                            let beaten = inside.iter().any(|it| {
                                near(*it, own.min(columns - 1), 0.02) && now(*it) > now(bin)
                            });
                            let shown = corners.iter().any(|corner| {
                                (corner.x - x(bin)).abs() < 0.05
                                    && (corner.y - y(now(bin))).abs() < 0.1
                            });
                            assert!(shown || beaten, "peak {bin} is missing, {case}");
                            drawn += 1;
                        }
                    }
                    let dashes = dashes(&shapes);
                    for bin in inside.iter().copied().filter(|bin| earlier(*bin) > -60.0) {
                        let tip = pos2(x(bin), y(earlier(bin)));
                        let own = (column(bin) as usize).min(columns - 1);
                        let mut others = inside.iter().filter(|it| near(**it, own, 0.02));
                        let beaten = others.any(|it| highest(*it) > highest(bin));
                        let shown = dashes.iter().any(|end| end.distance(tip) < 3.0);
                        assert!(shown || beaten, "maximum {bin} is missing, {case}");
                    }

                    let is_peak = |bin: &usize| highest(*bin) > -60.0;
                    let peaks = inside.iter().copied().filter(is_peak);
                    let mut asked: Vec<_> = peaks
                        .flat_map(|bin| {
                            let own = column(bin) as usize;
                            [own.saturating_sub(1), own, own + 1]
                        })
                        .chain([0, columns / 3, columns / 2, columns - 1])
                        .filter(|it| *it < columns)
                        .collect();
                    asked.sort_unstable();
                    asked.dedup();
                    let step = asked.len() / 14 + 1;
                    for pointed in asked.into_iter().step_by(step) {
                        let left = (area.left() * pixel).round();
                        let to = (left + pointed as f32 + 0.5) / pixel;
                        let pointer = pos2(to, area.center().y);
                        bench.pass(MAIN, vec![Event::PointerMoved(pointer)]);
                        let (shapes, _) = bench.pass(MAIN, Vec::new());
                        let text = said(&shapes);
                        let line = lines(&shapes, area).0;
                        assert_eq!(line.len(), 1, "{case}");
                        assert!((line[0] - to).abs() < 0.02 / pixel, "{line:?} {to}, {case}");
                        let sure: Vec<_> = inside
                            .iter()
                            .copied()
                            .filter(|bin| near(*bin, pointed, -0.02))
                            .collect();
                        let maybe: Vec<_> = inside
                            .iter()
                            .copied()
                            .filter(|bin| near(*bin, pointed, 0.02))
                            .collect();
                        let parts: Vec<_> = text.split(" | ").collect();
                        let case = format!("{text} at {pointed}, {case}");
                        assert!(parts.len() >= 4, "{case}");
                        let values = [(1, true), (2, true), (3, false)];
                        if let Some(name) = parts[0].strip_prefix("nearest bin ") {
                            assert!(sure.is_empty(), "{case}");
                            let middle = pointed as f64 + 0.5;
                            let far = |bin: usize| (column(bin) - middle).abs();
                            let least = (1..bins).map(far).fold(f64::MAX, f64::min);
                            let mut best = (1..bins).filter(|bin| far(*bin) < least + 0.05);
                            let right = best.any(|bin| {
                                let level = |live: bool| if live { now(bin) } else { highest(bin) };
                                name == hertz_apart(hz(bin) as f32, hz(1) as f32)
                                    && values.iter().all(|(part, live)| {
                                        (level_in(parts[*part]) - level(*live)).abs() < 0.06
                                    })
                            });
                            assert!(right, "{case}");
                            nearest += 1;
                            continue;
                        }
                        assert!(!maybe.is_empty(), "{case}");
                        for (part, live) in values {
                            let level = |bin: &usize| if live { now(*bin) } else { highest(*bin) };
                            let of = |bins: &[usize]| {
                                bins.iter().map(level).fold(f32::NEG_INFINITY, f32::max)
                            };
                            let shown = level_in(parts[part]);
                            let fits = shown > of(&sure) - 0.06 && shown < of(&maybe) + 0.06;
                            assert!(fits, "{part}: {case}");
                        }
                        let shown = level_in(parts[1]);
                        let named = maybe.iter().any(|bin| {
                            parts[0] == hertz_apart(hz(*bin) as f32, hz(1) as f32)
                                && (now(*bin) - shown).abs() < 0.06
                        });
                        assert!(named, "{case}");
                        read += 1;
                    }
                }
            }
        }
        assert!(
            drawn > 1500 && read > 250 && nearest > 60,
            "{drawn} {read} {nearest}"
        );
    }

    #[test]
    fn columns_show_the_peak_in_each() {
        let level = |bin: usize| {
            if bin % 50 == 7 {
                -12.0 - (bin / 50) as f32
            } else {
                -80.0
            }
        };
        for columns in Graph::COLUMNS {
            for width in [200.0, 640.0, 1280.0] {
                let mut bench = Bench::new("graph-columns");
                bench.size = Some(vec2(width, 500.0));
                let settings = json!({
                    "columns": columns, "mean": false, "max": false, "scale": "linear",
                });
                bench.arrange(alone(graph(settings)));
                bench.feed(vec![running("output:1.5", 1, Channels::Stereo)]);
                let stereo = [Projection::Stereo];
                let row = row_with(1, 1024, 1025, &stereo, level);
                bench.feed(vec![EngineEvent::Spectrum(row)]);
                let (shapes, _) = bench.pass(MAIN, Vec::new());
                let area = area(&shapes);
                let color = look().tokens.text_muted.gamma_multiply(0.45);
                let bars = shapes.iter().filter_map(|shape| match &shape.shape {
                    Shape::Rect(bar) if bar.fill == color => Some(bar.rect),
                    _ => None,
                });
                let bars: Vec<_> = bars.collect();
                assert_eq!(bars.len(), columns);
                for (index, bar) in bars.iter().enumerate() {
                    let share = |index: usize| 30.0 + 19_970.0 * index as f64 / columns as f64;
                    let hz = share(index)..share(index + 1);
                    let inside = (0..1025).filter(|bin| hz.contains(&(*bin as f64 * 23.4375)));
                    let peak = inside.map(level).fold(f32::NEG_INFINITY, f32::max);
                    let top = area.bottom() - (peak + 90.0) / 96.0 * area.height();
                    assert!((bar.top() - top).abs() < 0.1, "{index} of {columns}");
                    let left = area.left() + area.width() * index as f32 / columns as f32;
                    assert!((bar.left() - left).abs() <= 0.51 && bar.width() >= 1.0);
                }
            }
        }
    }

    #[test]
    fn the_level_is_that_of_the_spectrogram_at_every_moment_and_frequency() {
        // The same over three bins and three rows, so that no picture has to blend anything.
        let level = |row: u64, bin: usize, of: usize| {
            let mixed = (row / 3 * 7919 + bin as u64 / 3 * 104_729 + of as u64 * 31) % 800;
            -5.0 - mixed as f32 / 10.0
        };
        let mut compared = 0;
        for (index, channel) in ["stereo", "left", "right", "mid", "side"]
            .iter()
            .enumerate()
        {
            let mut bench = Bench::new("graph-level");
            let range = json!({
                "channel": channel, "min_hz": 1000.0, "max_hz": 1600.0, "seconds": 1.0,
            });
            let mut own = range.clone();
            own.as_object_mut().unwrap().remove("seconds");
            let below = json!({
                "tabs": [{ "kind": "spectrogram", "settings": range }], "active": 0,
            });
            bench.arrange(alone(split("column", graph(own), below)));
            let ids = [0, 1].map(|index| panel(&bench, MAIN, index));
            bench.feed(vec![running("output:1.5", 1, Channels::Stereo)]);
            for number in 0..150 {
                let frame = 1024 + number * 512;
                let spectra = Projection::ALL.iter().enumerate().map(|(of, projection)| {
                    let one =
                        row_with(1, frame, 1025, &[*projection], |bin| level(number, bin, of));
                    one.spectra[0].clone()
                });
                let row = SpectrumRow {
                    spectra: spectra.collect(),
                    ..row(1, frame, 0.0)
                };
                bench.feed(vec![EngineEvent::Spectrum(row)]);
            }
            bench.act(Action::Freeze);
            bench.rest();
            let of = Projection::ALL
                .iter()
                .position(|it| *it == ChannelMode::ALL[index].projection())
                .unwrap();
            for number in (64..145).step_by(9) {
                for bin in [46, 52, 58, 64] {
                    let hz = bin as f32 * 23.4375;
                    let frame = 1024 + number * 512;
                    let shown = ids.map(|id| {
                        let moment = at(&bench, 1, frame);
                        put(&mut bench, id, moment, Some(hz));
                        bench.pass(MAIN, Vec::new());
                        said(&bench.pass(MAIN, Vec::new()).0)
                    });
                    let of_level = |text: &String| {
                        let part = text.split(" | ").find(|part| part.contains("dBFS"));
                        level_in(part.unwrap_or_default())
                    };
                    let [graph, picture] = [of_level(&shown[0]), of_level(&shown[1])];
                    let expected = level(number, bin, of);
                    assert!((graph - expected).abs() < 0.06, "{shown:?} {expected}");
                    assert_eq!(graph, picture, "{shown:?}");
                    // Both say the same time and channel.
                    let ends = shown
                        .each_ref()
                        .map(|text| text.rsplit(" | ").next().unwrap());
                    assert_eq!(ends[0], ends[1]);
                    assert_eq!(shown[0].contains("Side"), *channel == "side");
                    compared += 1;
                }
            }
        }
        assert_eq!(compared, 5 * 9 * 4);
    }

    /// A graph over a spectrogram with ten seconds that rise by 0.05 dB from row to row.
    fn rising(name: &str) -> (Bench, [PanelId; 2]) {
        let mut bench = Bench::new(name);
        bench.arrange(alone(split(
            "column",
            graph(json!({})),
            tabs("spectrogram"),
        )));
        let ids = [0, 1].map(|index| panel(&bench, MAIN, index));
        bench.feed(vec![named("Deck", 1, Channels::Stereo)]);
        let level = |index: u64| index as f32 * 0.05 - 60.0;
        let rows =
            (0..940).map(|index| EngineEvent::Spectrum(row(1, 1024 + index * 512, level(index))));
        bench.feed(rows.collect());
        (bench, ids)
    }

    #[test]
    fn the_cursor_is_shared_in_both_directions() {
        let (mut bench, [graph, picture]) = rising("graph-cursor");
        draw_until_calm(&mut bench);
        bench.act(Action::Freeze);
        bench.rest();
        let (shapes, _) = bench.pass(MAIN, Vec::new());
        let above = area(&shapes);
        let below = shapes.iter().find_map(|shape| match &shape.shape {
            Shape::Callback(callback) => Some(callback.rect),
            _ => None,
        });
        let below = below.unwrap();
        // The same edges, so that they line up with everything above and below.
        assert_eq!((above.left(), above.right()), (below.left(), below.right()));
        let height = |shapes: &[ClippedShape]| corners(shapes, Curve::Live)[100].y;
        let newest = height(&shapes);

        // Pointing at a moment shows its spectrum, and marks its frequency.
        let point = below.min + vec2(below.width() * 0.5, below.height() * 0.3);
        bench.pass(MAIN, vec![Event::PointerMoved(point)]);
        let (shapes, _) = bench.pass(MAIN, Vec::new());
        let cursor = bench.app.cursor.unwrap();
        let (moment, [hz, _]) = (cursor.moment.unwrap(), cursor.hz.unwrap());
        let index = (moment.frame as f32 - 1024.0) / 512.0;
        let level = index.round() * 0.05 - 60.0;
        let expected = above.bottom() - (level + 90.0) / 96.0 * above.height();
        assert!((height(&shapes) - expected).abs() < 0.2 && height(&shapes) > newest + 5.0);
        let line = lines(&shapes, above).0;
        // It marks the bin that is read there, which is in the pixel that is pointed at.
        let found = cursor.found.hz.unwrap();
        assert_eq!(found % (48_000.0 / 2048.0), 0.0);
        assert!((found / hz - 1.0).abs() < 0.5 * 666f32.ln() / below.height() + 1e-4);
        let hz = found;
        let x = above.left() + (hz / 30.0).ln() / (20_000f32 / 30.0).ln() * above.width();
        assert!(
            line.len() == 1 && (line[0] - x).abs() <= 0.5,
            "{line:?} {x}"
        );
        // It says from when it is, like the reading at the pointer.
        let age = |text: &str| text.contains(" s") && text.starts_with('\u{2212}');
        let texts = texts(&shapes);
        let reading = texts.iter().find(|text| text.contains("dBFS")).unwrap();
        let note = texts
            .iter()
            .filter(|text| age(text))
            .any(|text| reading.ends_with(text));
        assert!(note, "{texts:?}");

        // Pointing at a frequency marks it in the picture, but no moment: there is none here.
        let point = above.min + vec2(above.width() * 0.4, above.height() * 0.5);
        bench.pass(MAIN, vec![Event::PointerMoved(point)]);
        let (shapes, _) = bench.pass(MAIN, Vec::new());
        let cursor = bench.app.cursor.unwrap();
        assert_eq!((cursor.moment, cursor.panel), (None, graph));
        let (vertical, horizontal) = lines(&shapes, below);
        assert!(vertical.is_empty() && horizontal.len() == 1);
        let hz = cursor.hz.unwrap()[0];
        let y = below.bottom() - (hz / 30.0).ln() / (20_000f32 / 30.0).ln() * below.height();
        assert!((horizontal[0] - y).abs() < 0.6);
        assert_eq!(height(&shapes), newest, "it shows the newest moment again");

        // A moment that the keyboard has set stays while the pointer looks at frequencies.
        let set = at(&bench, 1, 1024 + 300 * 512);
        put(&mut bench, picture, set, Some(1000.0));
        bench.pass(MAIN, Vec::new());
        bench.pass(MAIN, vec![Event::PointerMoved(point + vec2(30.0, 0.0))]);
        bench.pass(MAIN, vec![Event::PointerMoved(point)]);
        let (shapes, _) = bench.pass(MAIN, Vec::new());
        assert_eq!(bench.app.cursor.unwrap().moment, set);
        assert!(
            said(&shapes).contains("\u{2212}45.0 dBFS"),
            "{}",
            said(&shapes)
        );
        bench.pass(MAIN, vec![Event::PointerGone]);
        assert_eq!(bench.app.cursor, None);
        assert!(bench.rest());
    }

    #[test]
    fn arrows_go_from_row_to_row_and_from_bin_to_bin() {
        let (mut bench, [graph, _]) = rising("graph-keys");
        bench.act(Action::Freeze);
        bench.app.workspace.focus(MAIN, graph);
        bench.rest();
        let mut step = |key: Key| {
            bench.pass(MAIN, press(key));
            let cursor = bench.app.cursor.unwrap();
            let shapes = bench.pass(MAIN, Vec::new()).0;
            (
                cursor.moment.map(|it| it.frame),
                cursor.hz.unwrap()[0],
                said(&shapes),
            )
        };
        // A step in frequency leaves the time alone.
        let (moment, first, text) = step(Key::ArrowUp);
        assert_eq!(moment, None);
        let bin = |hz: f32| hz / 23.4375;
        assert!((bin(first) - bin(first).round()).abs() < 1e-3);
        assert!(
            text.starts_with(&hertz_apart(first, 23.4375)),
            "{text} {first}"
        );
        let (_, higher, text) = step(Key::ArrowUp);
        assert!(
            higher > first && text.starts_with(&hertz_apart(higher, 23.4375)),
            "{text}"
        );
        assert_eq!(step(Key::ArrowDown).1, first);
        // Then one row for each step, from the newest one on.
        let last = 1024 + 939 * 512;
        for back in 0..4 {
            let (moment, hz, text) = step(Key::ArrowLeft);
            assert_eq!((moment, hz), (Some(last - back * 512), first));
            let level = (939 - back) as f32 * 0.05 - 60.0;
            let shown = level_in(text.split(" | ").nth(1).unwrap());
            assert!((shown - level).abs() < 0.06, "{text}");
        }
        assert_eq!(step(Key::ArrowRight).0, Some(last - 2 * 512));
        // At the ends it stays, and it reaches every bin at the low end.
        for _ in 0..5 {
            step(Key::ArrowRight);
        }
        assert_eq!(step(Key::ArrowRight).0, Some(last));
        let mut lowest = first;
        for _ in 0..200 {
            let hz = step(Key::ArrowDown).1;
            assert!(hz <= lowest);
            lowest = hz;
        }
        assert_eq!(lowest, 46.875);
        assert_eq!(step(Key::ArrowUp).1, 70.3125);
    }

    #[test]
    fn a_running_graph_goes_on_while_its_frequency_is_steered() {
        let (mut bench, [graph, _]) = rising("graph-live");
        bench.app.workspace.focus(MAIN, graph);
        bench.pass(MAIN, press(Key::ArrowUp));
        let level = |bench: &mut Bench| said(&bench.pass(MAIN, Vec::new()).0);
        assert!(level(&mut bench).contains("\u{2212}13.1 dBFS"));
        bench.feed(vec![EngineEvent::Spectrum(row(1, 1024 + 940 * 512, -30.0))]);
        let text = level(&mut bench);
        assert!(
            text.contains("\u{2212}30.0 dBFS") && !text.ends_with(" s"),
            "{text}"
        );
        // With a moment it stays there.
        bench.pass(MAIN, press(Key::ArrowLeft));
        bench.feed(vec![EngineEvent::Spectrum(row(1, 1024 + 941 * 512, -50.0))]);
        let text = level(&mut bench);
        assert!(
            text.contains("\u{2212}30.0 dBFS") && text.ends_with(" s"),
            "{text}"
        );
    }

    #[test]
    fn a_gap_has_no_spectrum_and_ends_the_averages() {
        let mut bench = Bench::new("graph-gaps");
        bench.arrange(alone(graph(json!({}))));
        let id = panel(&bench, MAIN, 0);
        bench.feed(vec![running("output:1.5", 1, Channels::Stereo)]);
        let mut events = rows(1, 0..200, &[(Projection::Stereo, -20.0)]);
        // 40 rows are missing with a loss, and later ten that never arrived.
        let mut after = rows(1, 240..500, &[(Projection::Stereo, -40.0)]);
        if let EngineEvent::Spectrum(row) = &mut after[0] {
            row.gap_before = true;
        }
        after.drain(150..160);
        events.extend(after);
        bench.feed(events);
        bench.act(Action::Freeze);
        let mut look = |index: u64| {
            let moment = at(&bench, 1, 1024 + index * 512);
            put(&mut bench, id, moment, Some(1500.0));
            bench.pass(MAIN, Vec::new());
            let (shapes, _) = bench.pass(MAIN, Vec::new());
            let all: Vec<_> = texts(&shapes).into_iter().map(str::to_owned).collect();
            (said(&shapes), all, corners(&shapes, Curve::Live).len())
        };
        let text = look(199).0;
        assert!(
            text.contains("mean \u{2212}20.0 dB | max \u{2212}20.0 dB"),
            "{text}"
        );
        // No row next to it stands in for a moment that has none.
        let (text, all, curves) = look(220);
        assert_eq!((&text[..], curves), ("", 0));
        assert!(
            all.contains(&"Analysis gap with input loss".to_owned()),
            "{all:?}"
        );
        let (text, all, _) = look(394);
        assert_eq!(text, "");
        assert!(all.contains(&"Not analysed".to_owned()), "{all:?}");
        // The first one after each gap, and when each window is full. Half of a spectrum, which is two
        // rows, is after its moment and does not count yet.
        for start in [240, 400] {
            for (rows, mean, highest) in [
                (1, false, false),
                (48, false, false),
                (49, true, false),
                (95, true, false),
                (96, true, true),
            ] {
                let (text, all, curves) = look(start + rows - 1);
                assert!(text.contains("\u{2212}40.0 dBFS") && curves > 0, "{text}");
                let ready = [("mean", mean), ("max", highest)];
                for (name, ready) in ready {
                    let level = format!("{name} \u{2212}40.0 dB");
                    let waits = format!("{name} not ready");
                    assert_eq!(text.contains(&level), ready, "{start} {rows}: {text}");
                    assert_eq!(text.contains(&waits), !ready, "{start} {rows}: {text}");
                }
                let waits = all.iter().filter(|text| text.ends_with(", not ready"));
                let expected = 2 - usize::from(mean) - usize::from(highest);
                assert_eq!(waits.count(), expected, "{all:?}");
            }
        }
    }

    #[test]
    fn sources_channels_and_formats_are_never_mixed() {
        let mut bench = Bench::new("graph-sources");
        bench.ctx.enable_accesskit();
        bench.app.document.settings.appearance.headers = Headers::Hidden;
        bench.arrange(alone(graph(json!({ "channel": "side" }))));
        let id = panel(&bench, MAIN, 0);

        // A label begins with the channel.
        let show = |bench: &mut Bench| {
            bench.pass(MAIN, Vec::new());
            let (shapes, _) = bench.pass(MAIN, Vec::new());
            let spoken = bench.spoken.iter().find(|it| it.0.contains("Spectrum: "));
            let texts: Vec<_> = texts(&shapes).into_iter().map(str::to_owned).collect();
            (spoken.unwrap().clone(), texts, said(&shapes))
        };
        bench.feed(vec![named("Mic", 1, Channels::Mono)]);
        assert_eq!(show(&mut bench).0.0, "Mono \u{b7} Spectrum: no signal yet");
        bench.feed(rows(1, 0..200, &[(Projection::Stereo, -20.0)]));
        let ((label, _), shown, _) = show(&mut bench);
        assert_eq!(label, "Mono \u{b7} Spectrum: now");
        assert!(shown.contains(&"Mono".to_owned()));

        // The next source has nothing yet, and the old one does not stand in for it.
        bench.feed(vec![named("Deck", 2, Channels::Stereo)]);
        let ((label, value), ..) = show(&mut bench);
        assert_eq!(label, "Side \u{b7} Spectrum: no signal yet");
        assert_eq!(value, "No spectrum yet");
        // Then another channel than the one that is shown.
        bench.feed(rows(2, 0..60, &[(Projection::Left, -30.0)]));
        assert_eq!(show(&mut bench).0.1, "Side was not analysed");
        bench.feed(rows(2, 60..107, &[(Projection::Side, -50.0)]));
        put(&mut bench, id, None, Some(1500.0));
        let text = show(&mut bench).2;
        let expected = "Side | 1.5 kHz | \u{2212}50.0 dBFS | mean \u{2212}50.0 dB | max not ready | Cursor 1.5 kHz (F#6 +23 cents)";
        assert_eq!(text, expected);

        // A frozen graph shows any of them, and says which one it is.
        bench.act(Action::Freeze);
        let moment = at(&bench, 1, 1024 + 150 * 512);
        put(&mut bench, id, moment, Some(1500.0));
        let ((label, value), shown, text) = show(&mut bench);
        assert_eq!(label, "Mono \u{b7} Spectrum: from Mic, frozen");
        assert_eq!(value, text.replace(" | ", ", "));
        assert!(
            text.starts_with("Mono | 1.5 kHz | \u{2212}20.0 dBFS"),
            "{text}"
        );
        assert!(text.ends_with(" | from Mic"), "{shown:?}");
        // Looking back does the same without any cursor.
        bench.app.cursor = None;
        bench.feed_lock().live.look_at(90_000.0, 1000.0);
        let ((label, _), shown, _) = show(&mut bench);
        assert_eq!(label, "Mono \u{b7} Spectrum: from Mic, frozen");
        assert!(shown.contains(&"from Mic".to_owned()), "{shown:?}");

        // Another size of the FFT begins again, with nothing of the old one.
        bench.act(Action::Freeze);
        let side = [Projection::Side];
        let big = (0..60).map(|index| {
            let row = row_with(2, 80_000 + index * 512, 4097, &side, |_| -33.0);
            EngineEvent::Spectrum(row)
        });
        bench.feed(big.collect());
        put(&mut bench, id, None, Some(1500.0));
        let text = show(&mut bench).2;
        assert!(
            text.contains("\u{2212}33.0 dBFS | mean \u{2212}33.0 dB | max not ready"),
            "{text}"
        );
        // And another sample rate has its own frequencies.
        let mut other = named("File", 3, Channels::Stereo);
        if let EngineEvent::Status(klangbild_core::Status::Running { format, .. }) = &mut other {
            format.sample_rate = 96_000;
        }
        let mut row = row_with(
            3,
            1024,
            1025,
            &side,
            |bin| if bin == 32 { -9.0 } else { -70.0 },
        );
        row.sample_rate = 96_000;
        bench.feed(vec![other, EngineEvent::Spectrum(row)]);
        put(&mut bench, id, None, Some(1500.0));
        let text = show(&mut bench).2;
        assert!(
            text.contains("1.5 kHz | \u{2212}9.0 dBFS | mean not ready"),
            "{text}"
        );
    }

    #[test]
    fn it_says_from_when_it_is_only_if_that_is_not_now() {
        let (mut bench, [id, _]) = rising("graph-when");
        bench.ctx.enable_accesskit();
        let label = |bench: &mut Bench| {
            bench.pass(MAIN, Vec::new());
            heard(bench, MAIN, "Spectrum")
        };
        assert_eq!(label(&mut bench).0, "Spectrum: now");
        let has = |shown: &[String], text: &str| shown.iter().any(|it| it == text);
        assert!(has(&label(&mut bench).2, "Live"));
        // The signal goes on without its spectrum.
        bench.feed(steady(1, 481_792..530_432, levels([0.1; 4], -20.0)));
        let (name, _, shown) = label(&mut bench);
        // It counts from the edge of the running picture, which is still catching up.
        let age = level_in(&name["Spectrum: ".len()..]);
        assert!((0.85..1.03).contains(&age), "{name}");
        assert!(name.ends_with(" s before the end"), "{name}");
        assert!(has(&shown, "Moment") && !has(&shown, "Live"), "{shown:?}");
        bench.act(Action::Freeze);
        assert!(label(&mut bench).0.ends_with(" s before the end, frozen"));

        // Looking back, both pictures end with the same moment.
        let edge = 1024.0 + 400.0 * 512.0 + 1.0;
        bench.feed_lock().live.look_at(edge, 48_000.0);
        put(&mut bench, id, None, Some(1500.0));
        let (name, value, _) = label(&mut bench);
        let row = value.contains("\u{2212}40.0 dBFS");
        assert!(row, "{value}");
        let end = bench.feed_lock().live.view().timeline.end();
        let age = number(((end - edge + 1.0) / 48_000.0) as f32, 2);
        assert_eq!(name, format!("Spectrum: {age} s before the end, frozen"));
        assert!(value.ends_with(&format!("\u{2212}{age} s")), "{value}");

        // Its own time goes on.
        bench.app.cursor = None;
        bench.app.workspace.focus(MAIN, id);
        bench.act(Action::LinkPanel);
        bench.feed(vec![EngineEvent::Spectrum(row_of_now())]);
        assert_eq!(label(&mut bench).0, "Spectrum: now");
    }

    fn row_of_now() -> SpectrumRow {
        row(1, 531_456, -10.0)
    }

    #[test]
    fn a_click_in_the_legend_switches_a_curve_and_can_be_undone() {
        let (mut bench, _) = rising("graph-legend");
        let shown = |bench: &mut Bench| {
            let (shapes, _) = bench.pass(MAIN, Vec::new());
            let solid = [Curve::Live, Curve::Mean].map(|it| corners(&shapes, it).len() > 2);
            [solid[0], solid[1], dashes(&shapes).len() > 20]
        };
        assert_eq!(shown(&mut bench), [true; 3]);
        for (index, name) in ["Live", "Mean 500 ms", "Max 1 s"].iter().enumerate() {
            let (shapes, _) = bench.pass(MAIN, Vec::new());
            let at = place(&shapes, name).unwrap().center();
            bench.pass(MAIN, vec![Event::PointerMoved(at)]);
            bench.pass(MAIN, click(at));
            bench.settle();
            let mut expected = [true; 3];
            expected[index] = false;
            assert_eq!(shown(&mut bench), expected, "{name}");
            let saved = serde_json::to_value(bench.app.workspace.capture()).unwrap();
            let key = ["live", "mean", "max"][index];
            assert!(
                saved
                    .to_string()
                    .contains(&format!("\"settings\":{{\"{key}\":false}}"))
            );
            bench.act(Action::Undo);
            assert_eq!(shown(&mut bench), [true; 3], "{name}");
        }
    }

    #[test]
    fn a_hidden_graph_keeps_its_channel_and_is_not_drawn() {
        let mut bench = Bench::new("graph-hidden");
        let mut both = tabs("meters");
        let hidden = graph(json!({ "channel": "side" }))["tabs"][0].clone();
        both["tabs"].as_array_mut().unwrap().push(hidden);
        bench.arrange(alone(both));
        assert_eq!(observed(&bench), [Projection::Side]);
        bench.feed(vec![running("output:1.5", 1, Channels::Stereo)]);
        for part in 0..4 {
            bench.feed(rows(
                1,
                part * 50..(part + 1) * 50,
                &[(Projection::Side, -25.0)],
            ));
            assert!(bench.rest());
            let (shapes, _) = bench.pass(MAIN, Vec::new());
            assert!(corners(&shapes, Curve::Mean).is_empty());
        }
        let shown = panel(&bench, MAIN, 1);
        bench.app.workspace.focus(MAIN, shown);
        put(&mut bench, shown, None, Some(1500.0));
        bench.pass(MAIN, Vec::new());
        let text = said(&bench.pass(MAIN, Vec::new()).0);
        assert!(
            text.contains("max \u{2212}25.0 dB"),
            "it has all of its history: {text}"
        );
        // Held or idle, nothing is drawn again.
        bench.act(Action::Freeze);
        assert!(bench.rest());
        let (_, delay) = bench.pass(MAIN, Vec::new());
        assert!(delay > Duration::from_secs(1));
    }

    #[test]
    fn only_what_differs_is_saved_and_only_what_makes_sense_is_read() {
        let usual = View::new(Kind::Spectrum);
        assert_eq!(
            serde_json::to_value(&usual).unwrap(),
            json!({ "kind": "spectrum", "settings": {} })
        );
        let own = Graph {
            channel: ChannelMode::Side,
            columns: Some(48),
            mean: false,
            max_db: 0.0,
            ..Graph::default()
        };
        let saved = serde_json::to_value(&own).unwrap();
        let expected = json!({ "channel": "side", "columns": 48, "mean": false, "max_db": 0.0 });
        assert_eq!(saved, expected);
        let read = |value: Value| {
            let mut issues = Vec::new();
            let graph: Graph = lenient::read(&value, &mut issues);
            (graph, issues)
        };
        assert_eq!(read(saved), (own, vec![]));
        assert_eq!(read(json!({})), (Graph::default(), vec![]));
        let (graph, issues) = read(json!({ "columns": 25, "min_db": 50.0, "live": false }));
        let expected = Graph {
            live: false,
            ..Graph::default()
        };
        assert_eq!((graph, issues.len()), (expected, 2));
    }

    #[test]
    fn it_is_easy_to_find_and_in_no_older_layout() {
        for name in BUILTIN.into_iter().filter(|name| !LATER.contains(name)) {
            let layout = serde_json::to_string(&builtin(name).unwrap()).unwrap();
            assert!(!layout.contains("\"spectrum\""), "{name}");
        }
        let entry = |it: &&crate::action::Entry| it.action == Action::Add(Kind::Spectrum);
        let entry = ACTIONS.iter().find(entry).unwrap();
        for wanted in [
            "spectrum",
            "add spec",
            "analyzer",
            "fft",
            "frequency",
            "graph",
        ] {
            assert!(entry.score(wanted, "", "").is_some(), "{wanted}");
        }
        assert!(Kind::ALL.contains(&Kind::Spectrum));
    }

    #[test]
    fn solid_curves_reuse_the_points_allocation() {
        for curve in [Curve::Live, Curve::Mean] {
            let points = vec![pos2(1.0, 2.0), pos2(3.0, 4.0), pos2(5.0, 6.0)];
            let original = points.as_ptr();
            let Shape::Path(path) = curve.draw(points, &look()) else {
                panic!("expected a solid path");
            };
            assert_eq!(
                path.points.as_ptr(),
                original,
                "{curve:?} copied its points"
            );
        }
    }

    #[test]
    fn dashes_hide_nothing_that_is_longer_than_their_gaps() {
        let stroke = Stroke::new(1.0, Color32::WHITE);
        for x in 0..60 {
            let x = x as f32 * 0.7;
            let tip = pos2(x + 1.0, 10.0);
            let points = [pos2(x, 90.0), tip, pos2(x + 2.0, 90.0)];
            let Shape::Vec(dashes) = dashed(&points, stroke) else {
                panic!("it is a list");
            };
            let ends = dashes.iter().flat_map(|dash| match dash {
                Shape::LineSegment { points, .. } => *points,
                other => panic!("{other:?}"),
            });
            let near = ends.map(|end| end.distance(tip)).fold(f32::MAX, f32::min);
            assert!(near <= 2.6, "{near} at {x}");
        }
    }

    #[test]
    #[ignore = "a measurement"]
    fn how_much_a_graph_costs() {
        let color = cursor_color();
        assert_ne!(color, Color32::TRANSPARENT);
        for bins in [1025, 4097] {
            for count in [0, 1, 4] {
                for held in [false, true] {
                    let mut bench = Bench::new("graph-cost");
                    let one = || graph(json!({}));
                    bench.arrange(alone(match count {
                        0 => tabs("audit"),
                        1 => one(),
                        _ => split(
                            "column",
                            split("row", one(), one()),
                            split("row", one(), one()),
                        ),
                    }));
                    bench.size = Some(vec2(1920.0, 1080.0));
                    bench.feed(vec![running("output:1.5", 1, Channels::Stereo)]);
                    let mut state = 1u32;
                    let mut noise = move || {
                        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                        -70.0 + (state >> 16) as f32 / 65_536.0 * 20.0
                    };
                    let stereo = [Projection::Stereo];
                    let mut next = |index: u64| {
                        let levels: Vec<_> = (0..bins).map(|_| noise()).collect();
                        let frame = bins as u64 + index * 512;
                        let row = row_with(1, frame, bins, &stereo, |bin| levels[bin]);
                        EngineEvent::Spectrum(row)
                    };
                    bench.feed((0..200).map(&mut next).collect());
                    if held {
                        bench.act(Action::Freeze);
                    }
                    bench.rest();
                    let mut times = Vec::new();
                    for index in 200..400 {
                        bench.feed(vec![next(index)]);
                        let start = Instant::now();
                        let (shapes, _) = bench.pass(MAIN, Vec::new());
                        std::hint::black_box(bench.ctx.tessellate(shapes, 1.0));
                        times.push(start.elapsed().as_secs_f64() * 1000.0);
                    }
                    times.sort_by(f64::total_cmp);
                    let state = if held { "held" } else { "live" };
                    println!(
                        "FFT {}, {count} panels, {state}: {:.2} ms, 99 % below {:.2} ms",
                        2 * (bins - 1),
                        times[100],
                        times[198]
                    );
                }
            }
        }
    }

    /// Title, spoken name and spoken value of the graph, and everything on screen.
    fn names(bench: &mut Bench) -> (String, String, String, Vec<String>) {
        bench.pass(MAIN, Vec::new());
        let (shapes, _) = bench.pass(MAIN, Vec::new());
        let shown: Vec<_> = texts(&shapes).into_iter().map(str::to_owned).collect();
        let is_title = |text: &&String| text.ends_with("Spectrum");
        let title = shown.iter().find(is_title).cloned().unwrap_or_default();
        let mut spoken = bench.spoken.iter();
        let (label, value) = spoken.find(|it| it.0.contains("Spectrum: ")).unwrap();
        (title, label.clone(), value.clone(), shown)
    }

    #[test]
    fn title_and_spoken_name_are_about_the_spectrum_on_screen() {
        for mono_first in [false, true] {
            for headers in [Headers::Shown, Headers::Hidden] {
                let mut bench = Bench::new("graph-names");
                bench.ctx.enable_accesskit();
                bench.app.document.settings.appearance.headers = headers;
                let own = graph(json!({ "channel": "side" }));
                bench.arrange(alone(split("column", own, tabs("spectrogram"))));
                let ids = [0, 1].map(|index| panel(&bench, MAIN, index));
                bench.app.workspace.focus(MAIN, ids[0]);
                for epoch in 1..=2 {
                    let mono = (epoch == 1) == mono_first;
                    let (name, channels) = if mono {
                        ("Mic", Channels::Mono)
                    } else {
                        ("Deck", Channels::Stereo)
                    };
                    bench.feed(vec![named(name, epoch, channels)]);
                    let levels = [(Projection::Stereo, -12.0), (Projection::Side, -51.0)];
                    bench.feed(rows(epoch, 0..260, &levels));
                }
                bench.act(Action::Freeze);
                let [old, new] = if mono_first {
                    [("Mono", "Mic"), ("Side", "Deck")]
                } else {
                    [("Side", "Deck"), ("Mono", "Mic")]
                };
                let check = |bench: &mut Bench, (channel, source): (&str, &str), is_old: bool| {
                    let (title, label, _, shown) = names(bench);
                    let case = format!("{headers:?} {channel} {source}: {label} {shown:?}");
                    let name = format!("{channel} \u{b7} Spectrum");
                    if headers == Headers::Shown {
                        assert_eq!(title, name, "{case}");
                    } else {
                        assert!(shown.contains(&channel.to_owned()), "{case}");
                    }
                    assert!(label.starts_with(&format!("{name}: ")), "{case}");
                    let from = format!("from {source}");
                    assert_eq!(label.contains(&from), is_old, "{case}");
                    let told = shown.iter().any(|text| text.contains(&from));
                    assert_eq!(told, is_old, "{case}");
                    // Whether there is a choice is about the same spectrum. Side can come back in
                    // a picture that ends with it.
                    let choice = !bench.app.is_mono(ids[0]);
                    assert_eq!(choice, channel == "Side" || new.0 == "Side", "{case}");
                };
                check(&mut bench, new, false);
                // The cursor can be of the graph or of another panel.
                for id in ids {
                    let moment = at(&bench, 1, 1024 + 151 * 512);
                    put(&mut bench, id, moment, Some(1500.0));
                    check(&mut bench, old, true);
                }
                bench.app.cursor = None;
                check(&mut bench, new, false);
                bench.feed_lock().live.look_at(96_000.0, 48_000.0);
                check(&mut bench, old, true);
                // Back on the newer one while the picture ends with the older one.
                let moment = at(&bench, 2, 1024 + 100 * 512);
                put(&mut bench, ids[1], moment, Some(1500.0));
                check(&mut bench, new, false);
            }
        }
    }

    #[test]
    fn the_toolbar_names_the_source_of_the_moment_that_is_shown() {
        let mut bench = Bench::new("graph-toolbar");
        bench.arrange(json!({ "windows": [
            { "number": 1, "root": graph(json!({})) },
            { "number": 2, "root": tabs("spectrogram") },
        ] }));
        for (epoch, name) in [(1, "Mic"), (2, "Deck")] {
            bench.feed(vec![named(name, epoch, Channels::Stereo)]);
            bench.feed(rows(epoch, 0..260, &[(Projection::Stereo, -12.0)]));
        }
        bench.act(Action::Freeze);
        let told = |bench: &mut Bench| {
            let shown = names(bench).3;
            shown.into_iter().find(|text| text.starts_with("Frozen"))
        };
        bench.ctx.enable_accesskit();
        assert_eq!(told(&mut bench).unwrap(), "Frozen");
        let moment = at(&bench, 1, 1024 + 151 * 512);
        let history = panel(&bench, 2, 0);
        put(&mut bench, history, moment, None);
        assert_eq!(told(&mut bench).unwrap(), "Frozen: Mic");
    }

    #[test]
    fn a_moment_never_gets_into_a_panel_that_it_does_not_reach() {
        for (linked, reaches) in [
            ([true, true], true),
            ([false, true], false),
            ([true, false], false),
            ([false, false], false),
        ] {
            let mut bench = Bench::new("graph-reach");
            bench.ctx.enable_accesskit();
            let mut own = graph(json!({}));
            let mut picture = tabs("spectrogram");
            own["tabs"][0]["linked"] = json!(linked[0]);
            picture["tabs"][0]["linked"] = json!(linked[1]);
            bench.arrange(json!({ "windows": [
                { "number": 1, "root": picture },
                { "number": 2, "root": own },
            ] }));
            let [picture, own] = [(MAIN, 0), (2, 0)].map(|(window, at)| panel(&bench, window, at));
            bench.feed(vec![named("Deck", 1, Channels::Stereo), audible()]);
            bench.feed(rows(1, 0..940, &[(Projection::Stereo, -20.0)]));
            let set = at(&bench, 1, 1024 + 700 * 512);
            put(&mut bench, picture, set, Some(1000.0));
            bench.app.cursor.as_mut().unwrap().linked = linked[1];
            bench.rest();
            bench.pass(2, vec![Event::PointerMoved(pos2(170.0, 350.0))]);
            // Into it, further in it, and a while later.
            for x in [180.0, 200.0, 220.0, 221.0] {
                bench.pass(2, vec![Event::PointerMoved(pos2(x, 350.0))]);
                let (shapes, _) = bench.pass(2, Vec::new());
                let cursor = bench.app.cursor.unwrap();
                assert_eq!(cursor.panel, own);
                assert_eq!(cursor.moment, set.filter(|_| reaches), "{linked:?}");
                let shown = texts(&shapes);
                assert_eq!(shown.contains(&"Moment"), reaches, "{linked:?} {shown:?}");
                assert_eq!(shown.contains(&"Live"), !reaches, "{linked:?} {shown:?}");
                let label = &bench
                    .spoken
                    .iter()
                    .find(|it| it.0.starts_with("Spectrum: "));
                let is_now = label.unwrap().0 == "Spectrum: now";
                assert_eq!(is_now, !reaches, "{linked:?} {label:?}");
            }
            // A moment of its own stays under its pointer.
            bench.app.workspace.focus(2, own);
            let set = at(&bench, 1, 1024 + 800 * 512);
            put(&mut bench, own, set, Some(1000.0));
            bench.app.cursor.as_mut().unwrap().window = 2;
            bench.rest();
            bench.pass(2, vec![Event::PointerMoved(pos2(240.0, 350.0))]);
            bench.pass(2, vec![Event::PointerMoved(pos2(260.0, 350.0))]);
            assert_eq!(bench.app.cursor.unwrap().moment, set, "{linked:?}");
        }
    }

    #[test]
    fn no_view_takes_over_a_moment_from_outside_when_it_is_unlinked() {
        for kind in [
            "spectrogram",
            "mel",
            "bass",
            "spectrum",
            "waveform",
            "scope",
            "stereo",
            "meters",
        ] {
            let mut bench = Bench::new("reach-kinds");
            let mut own = tabs(kind);
            own["tabs"][0]["linked"] = json!(false);
            bench.arrange(json!({ "windows": [
                { "number": 1, "root": tabs("spectrogram") },
                { "number": 2, "root": own },
            ] }));
            bench.feed(crate::cursor::tests::signal());
            let picture = panel(&bench, MAIN, 0);
            let set = at(&bench, 1, 1024 + 333 * 512);
            put(&mut bench, picture, set, Some(1000.0));
            bench.rest();
            for x in 0..40 {
                let to = pos2(20.0 + x as f32 * 10.0, 100.0 + x as f32 * 14.0);
                bench.pass(2, vec![Event::PointerMoved(to)]);
                let cursor = bench.app.cursor.unwrap();
                let own = cursor.panel != picture;
                assert!(!own || cursor.moment != set, "{kind} {to:?}");
            }
        }
    }

    #[test]
    fn a_chosen_moment_that_is_no_longer_kept_never_turns_into_another_one() {
        let expired = "The chosen moment is no longer kept";
        for steered in [true, false] {
            let mut bench = Bench::new("graph-expired");
            bench.ctx.enable_accesskit();
            bench.arrange(alone(split(
                "column",
                graph(json!({})),
                tabs("spectrogram"),
            )));
            let [own, picture] = [0, 1].map(|index| panel(&bench, MAIN, index));
            bench.app.workspace.focus(MAIN, own);
            bench.feed(vec![named("Deck", 1, Channels::Stereo), audible()]);
            bench.feed(rows(1, 0..140, &[(Projection::Stereo, -43.0)]));
            let set = at(&bench, 1, 1024 + 100 * 512);
            put(
                &mut bench,
                if steered { own } else { picture },
                set,
                Some(1500.0),
            );
            assert!(names(&mut bench).1.ends_with(" s before the end"));
            for part in 1..=45 {
                let from = 40 + part * 100;
                bench.feed(rows(1, from..from + 100, &[(Projection::Stereo, -7.0)]));
                let (_, label, value, shown) = names(&mut bench);
                let (shapes, _) = bench.pass(MAIN, Vec::new());
                let kept = part * 100 + 40 < 3840 + 40;
                if kept {
                    assert!(shown.contains(&"Moment".to_owned()));
                    continue;
                }
                assert_eq!(label, "Spectrum: chosen moment not available");
                assert_eq!(value, expired);
                assert!(shown.contains(&expired.to_owned()), "{shown:?}");
                assert!(!shown.contains(&"Live".to_owned()), "{shown:?}");
                assert!(!shown.iter().any(|text| text.contains("dBFS")), "{shown:?}");
                for curve in [Curve::Live, Curve::Mean] {
                    assert!(corners(&shapes, curve).is_empty());
                }
                assert!(dashes(&shapes).len() < 20);
            }
            assert_eq!(bench.app.cursor.unwrap().moment, set);
            // Neither the pointer nor a step in frequency makes it a live one.
            let inside = pos2(640.0, 260.0);
            bench.pass(MAIN, vec![Event::PointerMoved(inside)]);
            bench.pass(MAIN, vec![Event::PointerMoved(inside + vec2(9.0, 0.0))]);
            assert_eq!(bench.app.cursor.unwrap().panel, own);
            assert_eq!(names(&mut bench).2, expired);
            for key in [Key::ArrowUp, Key::ArrowDown] {
                bench.pass(MAIN, press(key));
                assert_eq!(bench.app.cursor.unwrap().moment, set);
                assert_eq!(names(&mut bench).2, expired);
            }
            // Only somebody who asks for it gets another one.
            bench.act(Action::HideCursor);
            let (_, label, _, shown) = names(&mut bench);
            assert_eq!(label, "Spectrum: now");
            assert!(shown.contains(&"Live".to_owned()));
        }
    }

    #[test]
    fn a_column_reads_what_is_painted_at_both_sides_of_every_edge() {
        let mut checked = 0;
        for (scale, min, max) in [
            ("log", 30.0, 20_000.0),
            ("linear", 30.0, 20_000.0),
            ("log", 300.0, 9_000.0),
            ("linear", 5_000.0, 21_000.0),
        ] {
            for columns in Graph::COLUMNS {
                // Every column has a level of its own.
                let level = |bin: usize| {
                    let hz = bin as f64 * 48_000.0 / 8192.0;
                    let unit = match scale {
                        "log" => (hz.max(1.0) / min).ln() / (max / min).ln(),
                        _ => (hz - min) / (max - min),
                    };
                    let column = (unit.clamp(0.0, 0.9999) * columns as f64) as usize;
                    -8.0 - (column * 37 % columns) as f32 * 0.8
                };
                let mut bench = Bench::new("graph-edges");
                let settings = json!({
                    "columns": columns, "scale": scale, "min_hz": min, "max_hz": max,
                    "mean": false, "max": false,
                });
                bench.arrange(alone(graph(settings)));
                bench.feed(vec![named("Deck", 1, Channels::Stereo), audible()]);
                let row = row_with(1, 4096, 4097, &[Projection::Stereo], level);
                bench.feed(vec![EngineEvent::Spectrum(row)]);
                bench.act(Action::Freeze);
                for (width, pixel) in [
                    (184.0, 1.0),
                    (333.0, 1.25),
                    (526.0, 1.25),
                    (840.0, 1.25),
                    (701.0, 1.5),
                    (930.0, 1.75),
                    (1280.0, 1.0),
                    (611.0, 2.0),
                ] {
                    bench.scale = pixel;
                    bench.size = Some(vec2(width, 440.0));
                    bench.pass(MAIN, vec![Event::PointerGone]);
                    let (shapes, _) = bench.pass(MAIN, Vec::new());
                    let area = area(&shapes);
                    let color = look().tokens.text_muted.gamma_multiply(0.45);
                    let bars = shapes.iter().filter_map(|shape| match &shape.shape {
                        Shape::Rect(bar) if bar.fill == color => {
                            let db = (area.bottom() - bar.rect.top()) / area.height() * 96.0 - 90.0;
                            Some(((bar.rect.left() * pixel).round() as i32, db))
                        }
                        _ => None,
                    });
                    let bars: Vec<_> = bars.collect();
                    assert!(bars.len() > 10);
                    let every = bars.len() / 24 + 1;
                    for (index, (left, db)) in bars.iter().enumerate().step_by(every) {
                        let before = index.checked_sub(1).map(|index| bars[index]);
                        // A column can have no bin and no bar, and then the nearest bin is read.
                        let sides = [Some((*left, *db)), before.map(|(_, db)| (left - 1, db))];
                        for (x, painted) in sides.into_iter().flatten() {
                            let to = pos2((x as f32 + 0.5) / pixel, area.center().y);
                            bench.pass(MAIN, vec![Event::PointerMoved(to)]);
                            let (shapes, _) = bench.pass(MAIN, Vec::new());
                            let text = said(&shapes);
                            let case = format!(
                                "{scale} {min} {columns} in {width} * {pixel}, pixel {x}: {text}"
                            );
                            if text.starts_with("nearest") {
                                assert_ne!(x, *left, "{case}");
                                continue;
                            }
                            let shown = level_in(text.split(" | ").nth(1).unwrap());
                            assert!((shown - painted).abs() < 0.07, "{painted} {case}");
                            checked += 1;
                        }
                    }
                }
            }
        }
        assert!(checked > 2500, "{checked}");
    }

    #[test]
    fn the_keyboard_reads_the_column_that_has_its_bin() {
        let level = |bin: usize| -10.0 - (bin % 71) as f32;
        for columns in Graph::COLUMNS {
            let mut bench = Bench::new("graph-steered");
            bench.scale = 1.25;
            let settings = json!({
                "columns": columns, "scale": "linear", "min_hz": 1000.0, "max_hz": 9000.0,
            });
            bench.arrange(alone(graph(settings)));
            let id = panel(&bench, MAIN, 0);
            bench.app.workspace.focus(MAIN, id);
            bench.feed(vec![named("Deck", 1, Channels::Stereo), audible()]);
            let row = row_with(1, 1024, 1025, &[Projection::Stereo], level);
            bench.feed(vec![EngineEvent::Spectrum(row)]);
            for bin in 43..384 {
                put(&mut bench, id, None, Some(bin as f32 * 23.4375));
                bench.pass(MAIN, Vec::new());
                let (shapes, _) = bench.pass(MAIN, Vec::new());
                let column = |bin: usize| {
                    let unit = (bin as f64 * 23.4375 - 1000.0) / 8000.0;
                    (unit * columns as f64) as usize
                };
                let inside = (43..384).filter(|it| column(*it) == column(bin));
                let peak = inside.map(level).fold(f32::NEG_INFINITY, f32::max);
                let text = said(&shapes);
                let shown = level_in(text.split(" | ").nth(1).unwrap());
                assert!(
                    (shown - peak).abs() < 0.06,
                    "{columns} {bin}: {text} {peak}"
                );
            }
        }
    }

    #[test]
    fn the_chosen_column_is_marked_and_the_dot_is_at_its_peak() {
        let mut bench = Bench::new("graph-chosen");
        bench.scale = 1.25;
        let settings = json!({ "columns": 24, "scale": "linear", "mean": false, "max": false });
        bench.arrange(alone(graph(settings)));
        bench.feed(vec![named("Deck", 1, Channels::Stereo), audible()]);
        let level = |bin: usize| if bin % 35 == 11 { -20.0 } else { -70.0 };
        let row = row_with(1, 1024, 1025, &[Projection::Stereo], level);
        bench.feed(vec![EngineEvent::Spectrum(row)]);
        let marks = |shapes: &[ClippedShape]| {
            let color = look().tokens.text.gamma_multiply(CHOSEN);
            let areas = shapes.iter().filter_map(|shape| match &shape.shape {
                Shape::Rect(it) if it.fill == color => Some(it.rect),
                _ => None,
            });
            let dots = shapes.iter().filter_map(|shape| match &shape.shape {
                Shape::Circle(it) if it.radius == 3.0 => Some(it.center),
                _ => None,
            });
            (areas.collect::<Vec<_>>(), dots.collect::<Vec<_>>())
        };
        let (shapes, _) = bench.pass(MAIN, Vec::new());
        assert_eq!(marks(&shapes), (vec![], vec![]));
        let area = area(&shapes);
        for x in [0.03, 0.31, 0.62, 0.97] {
            let to = pos2(area.left() + x * area.width(), area.center().y);
            bench.pass(MAIN, vec![Event::PointerMoved(to)]);
            let (shapes, _) = bench.pass(MAIN, Vec::new());
            let (areas, dots) = marks(&shapes);
            let ([chosen], [dot]) = (&areas[..], &dots[..]) else {
                panic!("{areas:?} {dots:?}");
            };
            assert!(chosen.x_range().contains(to.x) && chosen.x_range().contains(dot.x));
            assert!((chosen.width() - area.width() / 24.0).abs() < 1.0);
            assert_eq!(chosen.y_range(), area.y_range());
            let y = area.bottom() - 70.0 / 96.0 * area.height();
            assert!((dot.y - y).abs() < 0.1);
        }
    }

    #[test]
    fn whatever_moves_a_held_picture_redraws_all_that_depends_on_it() {
        use crate::command::Command;
        // The last one is behind another tab, which has nothing to do with time.
        for (kind, hidden) in [
            ("spectrum", false),
            ("spectrogram", false),
            ("bass", false),
            ("waveform", false),
            ("scope", false),
            ("stereo", false),
            ("meters", false),
            ("spectrum", true),
        ] {
            let mut bench = Bench::new("graph-pan");
            bench.ctx.enable_accesskit();
            let mut other = tabs(kind);
            if hidden {
                let front = tabs("audit")["tabs"][0].clone();
                other["tabs"].as_array_mut().unwrap().insert(0, front);
            }
            bench.arrange(json!({ "windows": [
                { "number": 1, "root": tabs("spectrogram") },
                { "number": 2, "root": other },
            ] }));
            bench.feed(crate::cursor::tests::signal());
            bench.feed(rows(1, 602..1100, &[(Projection::Stereo, -51.0)]));
            let id = panel(&bench, MAIN, 0);
            bench.app.workspace.focus(MAIN, id);
            bench.act(Action::Freeze);
            assert!(bench.rest());
            let shown = |bench: &mut Bench| {
                let (shapes, _) = bench.pass(2, Vec::new());
                format!("{shapes:?} {:?}", bench.spoken)
            };
            let end = bench.feed_lock().live.view().edge;
            let mut before = shown(&mut bench);
            let steps: [(&str, Command); 6] = [
                ("pan", Command::Action(Action::Pan(Side::Left))),
                ("zoom", Command::Span(id, 5.0, Some(end - 200_000.0))),
                ("undo", Command::Action(Action::Undo)),
                ("redo", Command::Action(Action::Redo)),
                ("back", Command::Pan(9e9)),
                (
                    "resume",
                    Command::Source(klangbild_core::SourceId("output:1.5".to_owned())),
                ),
            ];
            for (name, command) in steps {
                assert!(!bench.is_asked(2));
                let edge = bench.feed_lock().live.view().edge;
                bench.run(command);
                let moved = bench.feed_lock().live.view().edge != edge;
                assert!(moved || name == "resume", "{kind} {name}");
                let asked = bench.is_asked(2);
                let now = shown(&mut bench);
                assert!(asked || now == before, "{kind} {name} is not redrawn");
                assert!(
                    !hidden || !asked || name == "resume",
                    "{kind} {name} hidden"
                );
                bench.rest();
                before = shown(&mut bench);
            }
        }
    }

    #[test]
    fn the_legend_can_be_clicked_with_every_kind_of_header() {
        for headers in [Headers::Shown, Headers::Hover, Headers::Hidden] {
            for scale in [1.0, 1.25] {
                for (window, size) in [(MAIN, vec2(840.0, 574.0)), (2, vec2(420.0, 300.0))] {
                    let mut bench = Bench::new("graph-reachable");
                    bench.app.document.settings.appearance.headers = headers;
                    bench.scale = scale;
                    bench.arrange(json!({ "windows": [
                        { "number": 1, "root": graph(json!({})) },
                        { "number": 2, "root": graph(json!({})) },
                    ] }));
                    bench.size = Some(size);
                    bench.feed(vec![named("Deck", 1, Channels::Stereo), audible()]);
                    bench.feed(rows(1, 0..200, &[(Projection::Stereo, -30.0)]));
                    bench.act(Action::Freeze);
                    bench.rest();
                    let drawn = |bench: &mut Bench| {
                        let (shapes, _) = bench.pass(window, Vec::new());
                        corners(&shapes, Curve::Mean).len() > 2
                    };
                    let (shapes, _) = bench.pass(window, Vec::new());
                    let case = format!("{headers:?} {scale} {window}");
                    let name = place(&shapes, "Mean 500 ms").expect(&case).center();
                    let middle = area(&shapes).center();
                    for (from, on) in [(middle, false), (pos2(name.x, 1.0), true)] {
                        // It takes a while to get there, and to click.
                        for step in 0..=12 {
                            let to = from + (name - from) * (step as f32 / 12.0);
                            bench.pass(window, vec![Event::PointerMoved(to)]);
                        }
                        for _ in 0..30 {
                            bench.pass(window, Vec::new());
                        }
                        let [_, down, up] = <[Event; 3]>::try_from(click(name)).unwrap();
                        bench.pass(window, vec![down]);
                        bench.pass(window, Vec::new());
                        bench.pass(window, vec![up]);
                        for step in 0..=12 {
                            let to = name + (middle - name) * (step as f32 / 12.0);
                            bench.pass(window, vec![Event::PointerMoved(to)]);
                        }
                        assert_eq!(drawn(&mut bench), on, "{case}");
                    }
                }
            }
        }
    }

    #[test]
    fn nothing_to_click_or_to_point_at_is_below_a_header_on_hover() {
        let mut bench = Bench::new("hover-controls");
        bench.app.document.settings.appearance.headers = Headers::Hover;
        let root = split("column", tabs("meters"), tabs("spectrogram"));
        bench.arrange(json!({ "windows": [
            { "number": 1, "root": root },
            { "number": 2, "root": tabs("stereo") },
            { "number": 3, "root": tabs("audit") },
            { "number": 4, "root": graph(json!({})) },
        ] }));
        bench.feed(crate::cursor::tests::signal());
        bench.act(Action::Freeze);
        let picture = panel(&bench, MAIN, 1);
        let moment = at(&bench, 1, 1024 + 300 * 512);
        put(&mut bench, picture, moment, None);
        let header = look().metrics.header;
        for window in [2, 4] {
            let (shapes, _) = bench.pass(window, Vec::new());
            let note = texts(&shapes).into_iter().find(|text| {
                text.starts_with('\u{2212}') && text.ends_with(" s")
                    || *text == "at end"
                    || text.starts_with("held at")
            });
            let note = note.unwrap_or_else(|| panic!("{:?}", texts(&shapes)));
            assert!(
                place(&shapes, note).unwrap().top() > header,
                "{window} {note}"
            );
        }
        // Forms begin below it as well, also if they are scrolled.
        bench.size = Some(vec2(320.0, 90.0));
        let (shapes, _) = bench.pass(3, Vec::new());
        let title = place(&shapes, "Audit an audio file").unwrap();
        assert!(title.top() > header, "{title:?}");
    }

    #[test]
    fn a_small_reading_keeps_the_whole_name_of_its_source() {
        for name in ["Output, USB", "Studio   A, 1, 2", "Left, over, right"] {
            for (kind, channel) in [
                ("spectrum", "side"),
                ("spectrogram", "side"),
                ("mel", "stereo"),
                ("bass", "side"),
                ("waveform", "stereo"),
                ("waveform", "side"),
            ] {
                let mut bench = Bench::new("compact-name");
                bench.ctx.enable_accesskit();
                bench.app.document.settings.appearance.headers = Headers::Hidden;
                let mut root = tabs(kind);
                root["tabs"][0]["settings"] = json!({ "channel": channel });
                bench.arrange(json!({ "windows": [
                    { "number": 1, "root": tabs("audit") },
                    { "number": 2, "root": root },
                ] }));
                let id = panel(&bench, 2, 0);
                for (epoch, name) in [(1, name), (2, "Output, HDMI")] {
                    bench.feed(vec![named(name, epoch, Channels::Stereo)]);
                    let all = [Projection::Side, Projection::Stereo].map(|it| (it, -4.0));
                    bench.feed(rows(epoch, 0..150, &all));
                    bench.feed(crate::panels::bass::bass(epoch, 0..30, &all));
                    let peaks = levels([1.06, 0.86, 0.3, 0.2], -18.8);
                    bench.feed(steady(epoch, 0..76_800, peaks));
                }
                bench.act(Action::Freeze);
                for (w, h) in [
                    (180.0, 145.0),
                    (180.0, 125.0),
                    (220.0, 160.0),
                    (330.0, 130.0),
                    (200.0, 70.0),
                ] {
                    bench.size = Some(vec2(w, h));
                    let moment = at(&bench, 1, 1024 + 120 * 512);
                    let hz = if kind == "bass" { 150.0 } else { 1500.0 };
                    put(&mut bench, id, moment, Some(hz));
                    bench.app.cursor.as_mut().unwrap().window = 2;
                    bench.pass(2, Vec::new());
                    let (shapes, _) = bench.pass(2, Vec::new());
                    let from = format!("from {name}");
                    let has = |text: &str| {
                        let words = |text: &str| {
                            let words = text.split_whitespace().map(str::to_owned);
                            words.collect::<Vec<_>>().join(" ")
                        };
                        words(&text.replace('\u{a0}', " ")).ends_with(&words(&from))
                    };
                    let shown = texts(&shapes);
                    let found = shown.iter().any(|text| text.contains("dB") && has(text));
                    assert!(found, "{kind} {channel} {w}x{h}: {shown:?}");
                    let value = bench.spoken.iter().find(|it| it.1.contains("dB"));
                    assert!(value.is_some_and(|it| it.1.ends_with(&from)), "{value:?}");
                }
            }
        }
    }
    #[test]
    fn a_legend_entry_is_called_what_it_says() {
        let mut bench = Bench::new("legend-names");
        bench.ctx.enable_accesskit();
        bench.arrange(alone(graph(json!({}))));
        let id = panel(&bench, MAIN, 0);
        bench.feed(vec![named("Deck", 1, Channels::Stereo), audible()]);
        bench.feed(rows(1, 0..60, &[(Projection::Stereo, -20.0)]));
        let entries = |bench: &mut Bench| {
            let shown = names(bench).3;
            let is_entry = |text: &&String| {
                let starts = ["Live", "Moment", "Mean 500 ms", "Max 1 s"];
                starts.iter().any(|it| text.starts_with(it))
            };
            let shown: Vec<_> = shown.iter().filter(is_entry).cloned().collect();
            for name in &shown {
                let same = |it: &(String, String)| it.0 == *name;
                assert!(bench.spoken.iter().any(same), "{name}: {:?}", bench.spoken);
            }
            shown
        };
        let now = entries(&mut bench);
        assert_eq!(now, ["Live", "Mean 500 ms", "Max 1 s, not ready"]);
        let moment = at(&bench, 1, 1024 + 20 * 512);
        put(&mut bench, id, moment, None);
        let then = entries(&mut bench);
        assert_eq!(
            then,
            ["Moment", "Mean 500 ms, not ready", "Max 1 s, not ready"]
        );
    }

    #[test]
    fn only_a_view_without_a_history_says_that_it_shows_the_newest_reading() {
        for (kind, expected) in [("stereo", true), ("spectrum", false)] {
            let mut bench = Bench::new("note-help");
            let mut own = tabs(kind);
            if kind == "spectrum" {
                // Otherwise the reading at the pointer takes the place of the note.
                own = graph(json!({ "readout": false }));
            }
            bench.arrange(alone(split("row", own, tabs("spectrogram"))));
            bench.feed(crate::cursor::tests::signal());
            bench.act(Action::Freeze);
            bench.feed_lock().live.look_at(200_000.0, 48_000.0);
            bench.rest();
            let (shapes, _) = bench.pass(MAIN, Vec::new());
            let shown = texts(&shapes);
            let note = shown.into_iter().find(|text| {
                text.starts_with("held at") || text.starts_with('\u{2212}') && text.ends_with(" s")
            });
            let note = place(&shapes, note.unwrap()).unwrap().center();
            let mut said = false;
            // It takes a while until something explains itself.
            bench.pass(MAIN, vec![Event::PointerMoved(note - vec2(0.0, 1.0))]);
            bench.pass(MAIN, vec![Event::PointerMoved(note)]);
            for _ in 0..120 {
                let (shapes, _) = bench.pass(MAIN, Vec::new());
                said |= texts(&shapes).contains(&crate::cursor::ONLY_NEWEST);
            }
            assert_eq!(said, expected, "{kind}");
        }
    }

    #[test]
    fn two_bins_in_a_reading_never_have_the_same_name() {
        let mut bench = Bench::new("graph-bins");
        let settings = json!({ "columns": 24, "scale": "linear", "min_hz": 9_000.0 });
        bench.arrange(alone(graph(settings)));
        bench.feed(vec![named("Deck", 1, Channels::Stereo), audible()]);
        // The strongest one moves by a single bin at the end.
        let bin = 1748;
        for index in 0..100 {
            let level = |at: usize| match at {
                _ if at == bin + usize::from(index == 99) => -10.0,
                _ if at == bin => -11.0,
                _ => -80.0,
            };
            let row = row_with(1, 4096 + index * 512, 4097, &[Projection::Stereo], level);
            bench.feed(vec![EngineEvent::Spectrum(row)]);
        }
        let area = area(&bench.pass(MAIN, Vec::new()).0);
        let unit = (bin as f32 * 5.859_375 - 9_000.0) / 11_000.0;
        let to = pos2(area.left() + unit * area.width(), area.center().y);
        bench.pass(MAIN, vec![Event::PointerMoved(to)]);
        let text = said(&bench.pass(MAIN, Vec::new()).0);
        assert!(text.starts_with("10.248 kHz | "), "{text}");
        assert!(text.contains("at 10.242 kHz"), "{text}");
    }

    #[test]
    fn the_note_of_an_oscilloscope_stays_where_it_is_and_explains_itself() {
        for (width, height) in [(1280.0, 800.0), (420.0, 330.0), (250.0, 160.0)] {
            for scale in [1.0, 1.25] {
                let mut bench = Bench::new("scope-note");
                bench.scale = scale;
                bench.arrange(json!({ "windows": [
                    { "number": 1, "root": tabs("spectrogram") },
                    { "number": 2, "root": tabs("scope") },
                ] }));
                bench.feed(crate::cursor::tests::signal());
                bench.act(Action::Freeze);
                bench.feed_lock().live.look_at(200_000.0, 48_000.0);
                bench.rest();
                bench.size = Some(vec2(width, height));
                let find = |shapes: &[ClippedShape]| {
                    let shown = texts(shapes);
                    let own = |text: &&str| {
                        text.starts_with("held at")
                            || text.starts_with('\u{2212}') && text.ends_with(" s")
                    };
                    let note = shown.into_iter().find(own).map(str::to_owned);
                    note.and_then(|note| place(shapes, &note))
                };
                bench.pass(2, Vec::new());
                let (shapes, _) = bench.pass(2, Vec::new());
                let note = find(&shapes).unwrap();
                let case = format!("{width}x{height} at {scale}");
                // Wherever the pointer is, it stays, and the reading does not cover it.
                for x in 1..20 {
                    for y in 1..20 {
                        let to = pos2(width * x as f32 / 20.0, height * y as f32 / 20.0);
                        bench.pass(2, vec![Event::PointerMoved(to)]);
                        let (shapes, _) = bench.pass(2, Vec::new());
                        assert_eq!(find(&shapes), Some(note), "{case}: {to:?}");
                        let reading = texts(&shapes)
                            .into_iter()
                            .find(|it| it.ends_with(" ms") && it.contains('.'));
                        let reading = reading.and_then(|it| place(&shapes, it));
                        let covered = reading.is_some_and(|it| it.intersects(note));
                        assert!(
                            !covered || height < 200.0,
                            "{case}: {to:?} {reading:?} {note:?}"
                        );
                    }
                }
                // From the middle to the note, and a pause there.
                let start = pos2(width * 0.4, height * 0.5);
                for step in 0..=12 {
                    let to = start + (note.center() - start) * (step as f32 / 12.0);
                    bench.pass(2, vec![Event::PointerMoved(to)]);
                }
                let mut said = false;
                for _ in 0..120 {
                    let (shapes, _) = bench.pass(2, Vec::new());
                    said |= texts(&shapes).contains(&crate::cursor::ONLY_NEWEST);
                }
                assert!(said, "{case}");
            }
        }
    }

    #[test]
    fn a_short_fft_takes_no_average_over_from_the_source_before() {
        let mut bench = Bench::new("graph-short");
        bench.app.document.settings.appearance.headers = Headers::Hidden;
        bench.arrange(alone(graph(json!({}))));
        let id = panel(&bench, MAIN, 0);
        for (epoch, level) in [(1, -20.0), (2, -50.0)] {
            bench.feed(vec![named("Deck", epoch, Channels::Stereo)]);
            let rows = (0..200).map(|index| {
                let centre = 512 + index * 512;
                EngineEvent::Spectrum(row_with(epoch, centre, 513, &[Projection::Stereo], |_| {
                    level
                }))
            });
            bench.feed(rows.collect());
        }
        bench.act(Action::Freeze);
        // The first row of a source is only half a window, and just one hop, after its beginning.
        for (frame, is_ready) in [(300, false), (511, false), (1100, false), (60_000, true)] {
            let moment = at(&bench, 2, frame);
            put(&mut bench, id, moment, Some(1500.0));
            bench.pass(MAIN, Vec::new());
            let text = said(&bench.pass(MAIN, Vec::new()).0);
            assert!(text.contains("\u{2212}50.0 dBFS"), "{frame}: {text}");
            assert_eq!(
                text.contains("mean \u{2212}50.0 dB"),
                is_ready,
                "{frame}: {text}"
            );
            assert_eq!(
                text.contains("mean not ready"),
                !is_ready,
                "{frame}: {text}"
            );
        }
    }

    #[test]
    fn linked_views_go_to_the_bin_that_the_graph_reads() {
        let (mut bench, [graph, picture]) = rising("graph-found");
        draw_until_calm(&mut bench);
        bench.act(Action::Freeze);
        bench.rest();
        let (shapes, _) = bench.pass(MAIN, Vec::new());
        let above = area(&shapes);
        let marked = |bench: &Bench| {
            let mut panels = bench.app.workspace.panels();
            let panel = panels.find(|it| it.id == picture).unwrap();
            let feed = bench.feed_lock();
            crate::panels::mark(panel, &feed.live, bench.app.cursor.as_ref())
                .hz
                .unwrap()[0]
        };
        let bin = 48_000.0 / 2048.0;
        let mut kinds = [0; 2];
        for x in 0..above.width() as usize {
            let point = pos2(above.left() + x as f32 + 0.5, above.center().y);
            bench.pass(MAIN, vec![Event::PointerMoved(point)]);
            let (shapes, _) = bench.pass(MAIN, Vec::new());
            let own = bench.app.cursor.unwrap().hz.unwrap()[0];
            let hz = marked(&bench);
            // It stays inside of the pixel, and is a bin if there is one.
            let half = 666f32.ln() / above.width() / 2.0;
            assert!((hz / own).ln().abs() <= half + 1e-4, "{own} {hz}");
            let is_near = said(&shapes).contains("nearest bin");
            assert_eq!(
                hz == own || hz % bin != 0.0,
                is_near,
                "{own} {hz} {}",
                said(&shapes)
            );
            kinds[usize::from(is_near)] += 1;
        }
        assert!(kinds.iter().all(|it| *it > 100), "{kinds:?}");
        // With the keyboard as well.
        bench.pass(MAIN, vec![Event::PointerGone]);
        bench.app.workspace.focus(MAIN, graph);
        // The first key only brings the cursor there.
        bench.pass(MAIN, press(Key::ArrowUp));
        bench.pass(MAIN, Vec::new());
        for _ in 0..3 {
            let before = marked(&bench);
            bench.pass(MAIN, press(Key::ArrowRight));
            bench.pass(MAIN, Vec::new());
            assert_eq!(marked(&bench), before);
            bench.pass(MAIN, press(Key::ArrowUp));
            bench.pass(MAIN, Vec::new());
            let own = bench.app.cursor.unwrap().hz.unwrap()[0];
            assert!(marked(&bench) > before && (marked(&bench) / own - 1.0).abs() < 0.01);
        }
    }

    #[test]
    fn levels_beside_a_narrow_range_are_whole_and_not_cut_off() {
        for range in [[-110.0, -100.0], [-20.0, -10.0], [-95.0, -80.0]] {
            let mut bench = Bench::new("graph-narrow");
            let settings = json!({ "min_db": range[0], "max_db": range[1] });
            bench.arrange(json!({ "windows": [{ "number": 1, "root":
                { "tabs": [{ "kind": "spectrum", "settings": settings }], "active": 0 } }] }));
            bench.size = Some([800.0, 900.0].into());
            bench.pass(MAIN, Vec::new());
            let (shapes, _) = bench.pass(MAIN, Vec::new());
            let labels: Vec<_> = shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    Shape::Text(text) => {
                        let place = text.galley.rect.translate(text.pos.to_vec2());
                        let number = text
                            .galley
                            .text()
                            .replace('\u{2212}', "-")
                            .parse::<f32>()
                            .ok()?;
                        (place.right() < 40.0).then_some((number, place, shape.clip_rect))
                    }
                    _ => None,
                })
                .collect();
            assert!(labels.len() >= 8, "{labels:?}");
            for (level, place, clip) in labels {
                assert!(
                    level.fract() == 0.0 && clip.contains_rect(place),
                    "{level} {place:?} {clip:?}"
                );
            }
        }
    }
}
