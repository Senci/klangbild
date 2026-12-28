//! What all pictures with a history have in common: the time axis with its ruler, the names of the
//! sources on it, and the ways to move along it.

use eframe::egui::{
    Align2, Color32, Pos2, Rect, Response, Stroke, Ui, emath::GuiRounding as _, pos2, vec2,
};

use super::{Kinds, PanelCx, Readout, faint, label, name_channel, pixel_at, pixels, tag};
use crate::{
    axis::round_values,
    command::Command,
    cursor::When,
    layout::PanelId,
    live::{Layer, Live, Signal},
    settings::SPAN_RANGE,
    theme::font,
    time::{Moment, Part, Place, Strip, Timeline},
    widgets::{elided, hertz, number, setting, slider},
};

/// The part of a history that a picture shows.
#[derive(Clone, Copy)]
pub struct TimeAxis {
    /// Right edge and width in whole samples, on the axis of the timeline.
    pub edge: f64,
    pub span: f64,
}

impl TimeAxis {
    pub fn new(seconds: f32, signal: &Signal) -> Self {
        Self {
            edge: signal.edge,
            span: (f64::from(seconds) * f64::from(signal.sample_rate())).round(),
        }
    }

    pub fn for_panel(seconds: f32, signal: &Signal, linked: bool) -> Self {
        let local = signal.local.preferences;
        let mut axis = Self::new(seconds, signal);
        if linked && local.enabled {
            axis.span = (local.beats * 60.0 * f64::from(signal.sample_rate()) / local.bpm).round();
        }
        axis
    }

    /// The columns of a picture that is so many pixels wide.
    pub fn strip(&self, width: f32) -> Strip {
        Strip::new(self.edge, self.span, width as usize)
    }

    /// Whether a picture of this shows a position, however wide it is.
    fn holds(&self, position: f64) -> bool {
        self.strip(1.0).column(position).is_some()
    }

    pub fn x(&self, plot: Rect, position: f64) -> f32 {
        plot.right() - ((self.edge - position) / self.span) as f32 * plot.width()
    }

    /// Where a moment is, or why it is not in the picture.
    pub fn when(&self, timeline: &Timeline, moment: Moment) -> When {
        match timeline.find(moment) {
            Place::At(position) if self.holds(position) => When::At(position),
            Place::At(position) if position < self.edge - self.span => {
                When::Absent("Cursor is earlier")
            }
            Place::At(_) | Place::Later => When::Absent("Cursor is later"),
            Place::Earlier => When::Absent("Cursor is earlier"),
        }
    }

    /// One hundredth of the picture before or after `known`, but never less than one row. Without a
    /// place to start from it is the middle.
    ///
    /// `held` returns a position if the view has something there, or else the next one in a
    /// direction (forward if that is set). What it does not have is stepped over. `hop` is how far
    /// apart its rows are.
    pub fn step(
        &self,
        timeline: &Timeline,
        hop: f64,
        held: impl Fn(f64, bool) -> Option<f64>,
        known: Option<f64>,
        towards: f64,
    ) -> Option<Moment> {
        let first = (self.edge - self.span).max(timeline.oldest() as f64);
        let start = known.unwrap_or((first + self.edge) / 2.0);
        let far = (self.span / 100.0).max(hop);
        let shown = |place: &f64| *place >= first && self.holds(*place);
        let next = |forward| held(start + towards * far, forward).filter(shown);
        // The last place on screen in a direction, for a step that is too long for what is left.
        let last = |forward: bool| {
            let (edge, back) = if forward {
                (self.edge - 1.0, -hop)
            } else {
                (first, hop)
            };
            let nearest = held(edge, !forward)?;
            // The nearest one can be just outside.
            let place = Some(nearest).filter(shown);
            let place = place.or_else(|| held(nearest + back, !forward));
            place.filter(|place| shown(place) && (*place > start) == forward)
        };
        let found = if known.is_some() && towards == 0.0 {
            None
        } else if towards != 0.0 {
            next(towards > 0.0).or_else(|| last(towards > 0.0))
        } else {
            next(false).or_else(|| next(true))
        };
        timeline.moment(found.unwrap_or(start))
    }
}

/// Where the picture goes, whether there is room for labels around it, and for a scale to its
/// right.
///
/// The left and the right edge depend on nothing but the width. So a moment is in the same column
/// of all pictures above each other, also if one of them is low or has no labels.
pub fn layout(ui: &Ui, rect: Rect, labels: bool) -> (Rect, bool, bool) {
    let (wide, wider) = (rect.width() > 240.0, rect.width() > 420.0);
    let mut plot = rect;
    if wide {
        plot.min.x += 38.0;
        plot.max.x -= if wider { 48.0 } else { 6.0 };
    }
    let labels = labels && wide && rect.height() > 110.0;
    if labels {
        plot.min.y += 6.0;
        plot.max.y -= 20.0;
    }
    let scale = labels && wider;
    // Pictures consist of whole pixels, so everything on top of them has to start there as well.
    (
        plot.round_to_pixels(ui.ctx().pixels_per_point()),
        labels,
        scale,
    )
}

/// Time on screen, in seconds before the newest part of the picture. The ruler and screen readers
/// say the same about it.
struct Times {
    /// At the right edge.
    back: f32,
    seconds: f32,
    /// How far back it is known.
    known: f32,
    /// What to call the newest moment.
    newest: &'static str,
}

impl Times {
    fn new(axis: &TimeAxis, live: &Live, linked: bool) -> Self {
        // Before the current source started, nobody knows how long ago something was.
        let signal = live.seen(linked);
        let rate = f64::from(signal.sample_rate());
        let newest = live.newest_edge(linked);
        Self {
            back: ((newest - axis.edge) / rate) as f32,
            seconds: (axis.span / rate) as f32,
            known: ((newest - signal.timeline.era_start()) / rate) as f32,
            newest: if live.holds(linked) {
                "frozen"
            } else if signal.is_running() {
                "now"
            } else {
                "end"
            },
        }
    }
}

/// The time and the earlier sources of a picture in words. There is no duration for more than one
/// source, because nobody knows how long the change took.
pub fn describe(seconds: f32, live: &Live, linked: bool) -> String {
    let timeline = &live.seen(linked).timeline;
    let signal = live.seen(linked);
    let axis = TimeAxis::for_panel(seconds, signal, linked);
    let times = Times::new(&axis, live, linked);
    let parts = timeline.parts(&axis.strip(1.0));
    let detail = linked && signal.local.preferences.enabled;
    let seconds = times.seconds;
    let duration = format!(
        "{} s",
        number(
            seconds,
            if detail {
                2
            } else {
                usize::from(seconds.fract() != 0.0)
            }
        )
    );
    let name = |part: &Part<'_>| match part.name {
        "" => "an earlier source".to_owned(),
        name => name.to_owned(),
    };
    let mut texts = Vec::new();
    let is_newest = parts.last().is_none_or(|part| part.is_newest);
    match &parts[..] {
        [] => texts.push(duration),
        [part] => {
            // A part of the picture can be the border beside it.
            let start = (axis.edge - axis.span).max(timeline.oldest() as f64);
            let whole = part.from < start + 1.0 && (is_newest || part.to > axis.edge - 1.0);
            texts.extend(whole.then_some(duration));
            texts.extend((!is_newest).then(|| format!("from {}", name(part))));
        }
        several => texts.push(several.iter().map(name).collect::<Vec<_>>().join(", then ") + ","),
    }
    if is_newest {
        texts.push(match times.newest {
            _ if times.back >= 0.005 => format!("up to {}", before_the_end(times.back)),
            "now" => "up to now".to_owned(),
            _ => "up to the end".to_owned(),
        });
    }
    let held = if live.holds(linked) { ", frozen" } else { "" };
    let mut text = texts.join(" ") + held;
    if detail {
        let prefs = signal.local.preferences;
        let phase = if signal.local.grid(timeline.era()).is_some() {
            "beat one set"
        } else {
            "waiting for beat one"
        };
        text += &format!(
            ", local beats, {:.2} BPM, {:.2} beats, {phase}",
            prefs.bpm, prefs.beats
        );
    }
    text
}

/// A time that is some seconds back from the newest one, in words.
pub fn before_the_end(seconds: f32) -> String {
    match seconds {
        ..0.005 => "at the end".to_owned(),
        _ => format!("{} s before the end", number(seconds, 2)),
    }
}

/// Times and the names of earlier sources below a picture.
pub fn ruler(ui: &Ui, plot: Rect, axis: &TimeAxis, parts: &[Part<'_>], cx: &PanelCx<'_>) {
    let color = cx.look.tokens.text_faint;
    let times = Times::new(axis, cx.live, cx.link.linked);
    let newest = cx.live.newest_edge(cx.link.linked);
    let rate = f64::from(cx.live.seen(cx.link.linked).sample_rate());
    let x = |age: f32| axis.x(plot, newest - f64::from(age) * rate);
    let taken = time_labels(ui, plot, &times, x, color);
    // Before that there are only names.
    for (index, part) in parts.iter().enumerate().filter(|(_, it)| !it.is_newest) {
        let x = (axis.x(plot, part.to) - 6.0).min(taken - 8.0);
        // Before the first one is nothing that could need the room.
        let from = match index {
            0 => plot.left(),
            _ => axis.x(plot, part.from),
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
            color,
        );
    }
}

/// Draw only ticks of the newest confirmed segment. The existing seconds ruler is unchanged.
pub fn local_grid(ui: &Ui, plot: Rect, axis: &TimeAxis, cx: &PanelCx<'_>) {
    if !cx.link.linked {
        return;
    }
    let signal = cx.live.view();
    let prefs = signal.local.preferences;
    if !prefs.enabled {
        return;
    }
    let timeline = &signal.timeline;
    let grid = signal.local.grid(timeline.era());
    if let Some(grid) = grid
        && let Some(offset) = timeline.offset(grid.anchor.era)
    {
        let left = (axis.edge - axis.span).max(signal.local_start() as f64);
        let right = axis.edge.min(timeline.end());
        let native = |at: f64| (at as i64).saturating_sub(offset).max(0) as u64;
        let first = native(left).max(signal.local.floor());
        let last = native(right);
        if left <= right && first <= last {
            let start = grid.index_at(first).floor() as i64;
            let end = grid.index_at(last).ceil() as i64;
            let step = (50.0 * axis.span / (grid.period() * f64::from(plot.width().max(1.0))))
                .ceil()
                .max(1.0) as i64;
            let stride = if step > 1 { ((step + 3) / 4) * 4 } else { 1 };
            let index = start.div_euclid(stride) * stride;
            let painter = ui.painter().with_clip_rect(plot);
            for k in (index..=end).step_by(stride as usize) {
                let Some(frame) = grid.tick(k).filter(|frame| (first..=last).contains(frame))
                else {
                    continue;
                };
                let x = axis.x(plot, frame as f64 + offset as f64);
                let accent = prefs.accent && k.rem_euclid(4) == 0;
                let color = cx
                    .look
                    .tokens
                    .accent
                    .gamma_multiply(if accent { 0.5 } else { 0.24 });
                painter.vline(x, plot.y_range(), Stroke::new(1.0, color));
                if plot.height() >= 45.0 && x > plot.left() + 16.0 && x < plot.right() - 16.0 {
                    painter.text(
                        pos2(x, plot.top() + 4.0),
                        Align2::CENTER_TOP,
                        k + 1,
                        font::small(),
                        cx.look.tokens.text,
                    );
                }
            }
        }
    }
    let seconds = axis.span / f64::from(signal.sample_rate());
    let title = if plot.width() < 160.0 {
        format!("Local {:.2}s", seconds)
    } else if grid.is_some() {
        format!(
            "Local · {:.2} s · {} BPM",
            seconds,
            number(prefs.bpm as f32, 1)
        )
    } else if signal.local.awaiting_anchor() {
        format!("Local · {:.2} s · waiting for attack", seconds)
    } else {
        format!("Local · {:.2} s · waiting for beat one", seconds)
    };
    if plot.height() >= 34.0 {
        label(ui, &cx.look, plot, Align2::LEFT_TOP, &title);
    } else if plot.height() >= 13.0 {
        elided(
            &ui.painter().with_clip_rect(plot),
            plot.min + vec2(3.0, 0.0),
            Align2::LEFT_TOP,
            (plot.width() - 6.0).max(1.0),
            &title,
            font::small(),
            cx.look.tokens.text,
        );
    }
}

/// `x` is the place of an age. Returns where the leftmost label begins.
fn time_labels(ui: &Ui, plot: Rect, times: &Times, x: impl Fn(f32) -> f32, color: Color32) -> f32 {
    let mut taken = plot.right() + 8.0;
    let end = times.back + times.seconds;
    let ticks = round_values(times.back, end, plot.width(), 70.0);
    let decimals = ticks.decimals();
    let y = plot.bottom() + 11.0;
    for age in ticks.values {
        let x = x(age);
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

/// Says where older history was dropped. It would look as if nothing had been there.
pub fn tell_forgotten(ui: &Ui, plot: Rect, axis: &TimeAxis, cx: &PanelCx<'_>) {
    let signal = cx.live.seen(cx.link.linked);
    let Some(end) = signal.timeline.forgotten() else {
        return;
    };
    let room = axis.x(plot, end) - plot.left() - 16.0;
    // Before another source, nobody knows how long that is.
    let kept = signal
        .timeline
        .age(end, cx.live.newest_edge(cx.link.linked));
    let text = match kept {
        Some(seconds) => format!("Only {} s are kept", number(seconds as f32, 1)),
        None => "Older time is not kept".to_owned(),
    };
    if room > 60.0 {
        elided(
            ui.painter(),
            pos2(plot.left() + 8.0 + room / 2.0, plot.center().y),
            Align2::CENTER_CENTER,
            room,
            &text,
            font::small(),
            cx.look.tokens.text_faint,
        );
    }
}

/// Says where the rows of another FFT size end, and why they are gone.
pub fn tell_cleared(ui: &Ui, plot: Rect, axis: &TimeAxis, cx: &PanelCx<'_>) {
    let signal = cx.live.seen(cx.link.linked);
    let timeline = &signal.timeline;
    let Some(end) = timeline.resized() else {
        return;
    };
    let (from, to) = (axis.x(plot, timeline.oldest() as f64), axis.x(plot, end));
    if to <= plot.left() || to >= plot.right() {
        return;
    }
    let color = cx.look.tokens.text_faint;
    ui.painter()
        .vline(to, plot.y_range(), Stroke::new(1.0, color));
    let from = from.max(plot.left());
    let size = signal.fft_size(Layer::Stft);
    if to - from > 76.0 {
        elided(
            ui.painter(),
            pos2((from + to) / 2.0, plot.center().y),
            Align2::CENTER_CENTER,
            to - from - 16.0,
            &format!("Cleared when the FFT size changed to {size}"),
            font::small(),
            color,
        );
    }
}

/// Names the FFT size of a picture that nothing is added to, if that is not the one that is set.
pub fn tell_size(ui: &Ui, plot: Rect, cx: &PanelCx<'_>) {
    let signal = cx.live.seen(cx.link.linked);
    if let Some(size) = signal.other_size(cx.settings.analysis.fft_size) {
        let text = format!("FFT {size}");
        label(ui, &cx.look, plot, Align2::LEFT_BOTTOM, &text);
    }
}

/// What a reading says there.
pub const CLEARED: &str = "cleared by another FFT size";

/// Says in the picture which part of it is from which channel and source, as far as nothing else
/// does. Returns where it does that at the top left.
pub fn name_parts(
    ui: &Ui,
    plot: Rect,
    axis: &TimeAxis,
    name: impl Fn(bool) -> Option<&'static str>,
    parts: &[Part<'_>],
    ruler: bool,
    cx: &PanelCx<'_>,
) -> Option<Rect> {
    let area = |part: &Part<'_>| {
        let [from, to] = [part.from, part.to].map(|at| axis.x(plot, at));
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
    let mut named = None;
    if let [(_, mono)] = kinds[..] {
        named = name_channel(ui, plot, name(mono), cx);
    } else if kinds.is_empty() {
        let mono = cx.live.seen(cx.link.linked).is_mono();
        named = name_channel(ui, plot, name(mono), cx);
    } else {
        let fits = |(place, _): &(Rect, bool)| place.width() >= 56.0;
        if cx.titled || kinds.iter().all(fits) {
            for (place, mono) in kinds.iter().filter(|it| fits(it)) {
                if let Some(name) = name(*mono) {
                    let at = place.min + vec2(6.0, 6.0);
                    let name = Readout::new(name);
                    let shown = tag(ui, &cx.look, at, Align2::LEFT_TOP, &name, *place);
                    named = named.or(Some(shown));
                }
            }
        } else {
            let both = Kinds {
                stereo: true,
                mono: true,
            };
            named = name_channel(ui, plot, both.name(name).as_deref(), cx);
        }
    }
    if ruler {
        return named;
    }
    for part in parts
        .iter()
        .filter(|it| !it.is_newest && !it.name.is_empty())
    {
        label(ui, &cx.look, area(part), Align2::RIGHT_BOTTOM, part.name);
    }
    named
}

/// How long ago something was, or which source it is from if nobody knows that.
#[derive(Clone, Debug, PartialEq)]
pub enum Age {
    Seconds(f64),
    /// Its name can be unknown, and is empty then.
    Source(String),
}

impl Age {
    pub fn new(live: &Live, linked: bool, position: f64) -> Option<Self> {
        let timeline = &live.seen(linked).timeline;
        if let Some(age) = timeline.age(position, live.newest_edge(linked)) {
            // The edge of a running picture is a little behind the newest row.
            return Some(Self::Seconds(age.max(0.0)));
        }
        let source = timeline.earlier_source(position)?;
        Some(Self::Source(source.to_owned()))
    }

    /// Short, for a picture.
    pub fn text(&self) -> String {
        match self {
            Self::Seconds(age) => format!("{} s", number(-*age as f32, 2)),
            Self::Source(name) if name.is_empty() => "earlier source".to_owned(),
            Self::Source(name) => format!("from {name}"),
        }
    }

    /// In words, for screen readers.
    pub fn spoken(&self) -> String {
        match self {
            Self::Seconds(age) => before_the_end(*age as f32),
            Self::Source(name) if name.is_empty() => "from an earlier source".to_owned(),
            Self::Source(name) => format!("from {name}"),
        }
    }
}

/// Where the longest stretch of columns begins and ends.
pub fn longest(columns: &[bool]) -> (usize, usize) {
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
pub fn navigate(
    ui: &Ui,
    plot: Rect,
    panel: PanelId,
    seconds: f32,
    axis: &TimeAxis,
    response: &Response,
    cx: &mut PanelCx<'_>,
) {
    let frozen = cx.live.holds(cx.link.linked);
    let local = cx.link.linked && cx.live.view().local.preferences.enabled;
    let zoom = |factor: f32, at: Pos2| {
        // The newest moment stays at the edge while the picture runs.
        let strip = axis.strip(pixels(ui, plot)[0]);
        let anchor = frozen.then(|| strip.centre(pixel_at(ui, plot, at)[0]));
        (factor != 1.0 && !local).then(|| Command::Span(panel, seconds / factor, anchor))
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
        let samples = f64::from(aside / plot.width()) * axis.span;
        cx.commands.push(Command::Pan(-samples));
    }
}

/// The option for the time span. It also belongs to the other linked panels.
pub fn span_setting(ui: &mut Ui, panel: PanelId, shown: f32, default: f32, cx: &mut PanelCx<'_>) {
    let look = cx.look;
    if cx.link.linked && cx.live.view().local.preferences.enabled {
        faint(
            ui,
            &look,
            "Local beats use the span in Local time settings. The seconds span is kept.",
        );
        return;
    }
    let mut seconds = shown;
    setting(
        ui,
        &look,
        "Time shown",
        &mut seconds,
        &default,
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
    if seconds != shown {
        cx.commands.push(Command::Span(panel, seconds, None));
    }
}
