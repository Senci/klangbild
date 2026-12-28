//! Compare: what the input of a spectrum was like for the last half minute, against a reference. Both
//! are levels per third octave, so neither is a curve of the usual graph.

use std::{rc::Rc, sync::Arc};

use eframe::egui::{
    self, Align2, Color32, CursorIcon, Pos2, Rect, RichText, Role, Sense, Shape, Stroke,
    StrokeKind, Ui, WidgetInfo, pos2, vec2,
};
use klangbild_core::{
    PROFILE_BANDS, PROFILE_MIN_ROWS, PROFILE_SECONDS, Profile, ProfileEnd, band_bins, band_edges,
};

use super::{
    PanelCx, Readout, audit::invite_drop, faint, graph, hint, history::Age, link, notice, pixel_at,
    pixels, tag,
};
use crate::{
    action::Action,
    axis::{FrequencyAxis, round_values},
    command::Command,
    cursor::Cursor,
    layout::{Owner, PanelId, Side},
    live::{Live, NoPast, Past},
    reference::{self, Running, unequal},
    settings::{ChannelMode, Choice as _, Graph, OFFSET_RANGE},
    theme::font,
    widgets::{
        Icon, Look, SILENT_DB, hertz, menu_item, number, section, segmented, setting, slider,
        text_button, toggle,
    },
};

/// With fewer bins than this the level of a band depends on where exactly they lie in it.
const FEW: usize = 3;

/// The window spreads a tone over two bins on each side, so with so many at most each of them is
/// within reach of a tone beside the band.
const REACHED: usize = 4;

/// A picture that is not higher has no room for a reading beside a card.
const LOW: f32 = 180.0;

/// What a panel compares in one frame.
#[derive(Clone, Debug, PartialEq)]
pub struct Compared {
    /// The input, or why there is nothing of it.
    input: Result<Past, String>,
    reference: Against,
    /// By how many decibels the reference is moved.
    offset: f64,
}

#[derive(Clone, Debug, PartialEq)]
enum Against {
    /// None is chosen.
    Nothing,
    /// The chosen one is not here, with what to say about it.
    Missing(String),
    Known {
        name: String,
        profile: Arc<Profile>,
        /// Why the two cannot be compared.
        unequal: Option<String>,
    },
}

/// Two levels of one band, as far as there are any.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Pair {
    input: Option<f64>,
    /// With its offset.
    reference: Option<f64>,
    max: Option<f64>,
}

impl Pair {
    /// How much louder the input is. Without any power on either side there is no answer.
    fn difference(self) -> Option<f64> {
        Some(self.input? - self.reference?)
    }
}

/// In decibels, if there is any. What rounding leaves of silence is none, or it would look like a
/// huge difference to it.
fn level(power: f64) -> Option<f64> {
    let level = 10.0 * power.log10();
    (level >= f64::from(SILENT_DB)).then_some(level)
}

impl Compared {
    pub fn new(view: &Graph, shown: &graph::Shown, linked: bool, live: &Live) -> Option<Self> {
        if !view.compare {
            return None;
        }
        let signal = live.seen(linked);
        let mono = shown.mono();
        let input = match shown.at() {
            Some(at) => signal
                .past(view.channel.projection(), at)
                .map_err(|why| match why {
                    NoPast::Channel => {
                        let name = if mono == Some(true) {
                            "Mono"
                        } else {
                            view.channel.label()
                        };
                        format!("{name} was not compared at this moment")
                    }
                    NoPast::Few { rows, .. } if rows > 2 * PROFILE_MIN_ROWS => {
                        "Too little signal to compare".to_owned()
                    }
                    NoPast::Few { active_rows, .. } => {
                        format!("Collecting the input: {active_rows} of {PROFILE_MIN_ROWS} steps")
                    }
                }),
            None => Err(shown.absence().to_owned()),
        };
        let known = |id: &str| live.references.find(id);
        let reference = match &view.reference {
            None => Against::Nothing,
            Some(reference) => match known(&reference.id) {
                Some(entry) => {
                    let projection = match mono {
                        Some(true) => ChannelMode::Stereo.projection(),
                        _ => view.channel.projection(),
                    };
                    Against::Known {
                        name: entry.label(),
                        profile: Arc::clone(&entry.profile),
                        unequal: unequal(&entry.profile, projection),
                    }
                }
                None => Against::Missing(match live.references.last_name(reference) {
                    "" => "The reference is not here".to_owned(),
                    name => format!("The reference \u{201c}{name}\u{201d} is not here"),
                }),
            },
        };
        Some(Self {
            input,
            reference,
            offset: f64::from(view.offset_db),
        })
    }

    /// The reference, if it can stand beside the input.
    fn profile(&self) -> Option<&Profile> {
        match &self.reference {
            Against::Known {
                profile,
                unequal: None,
                ..
            } => Some(profile),
            _ => None,
        }
    }

    fn pair(&self, band: usize) -> Pair {
        let input = self.input.as_ref().ok();
        let input = input.filter(|it| !band_bins(it.sample_rate, band).is_empty());
        let reference = self
            .profile()
            .filter(|it| !band_bins(it.sample_rate, band).is_empty());
        let moved = |power: f64| level(power).map(|level| level + self.offset);
        Pair {
            input: input.and_then(|it| level(it.mean[band])),
            reference: reference.and_then(|it| moved(it.mean[band])),
            max: reference.and_then(|it| moved(it.max[band])),
        }
    }

    /// What the reference is called, with its offset.
    fn reference_name(&self) -> Option<String> {
        let Against::Known { name, .. } = &self.reference else {
            return None;
        };
        Some(if self.offset == 0.0 {
            name.clone()
        } else {
            format!("{name} {} dB", signed(self.offset))
        })
    }

    /// Over which time the input is, in words, and what that ends with if it is not now.
    fn time(&self, end: Option<&str>) -> String {
        match (self.length(), end) {
            (None, _) => "not ready".to_owned(),
            (Some(length), None) => format!("last {length}"),
            (Some(length), Some(end)) => format!("{length} before {end}"),
        }
    }

    /// How long that is, once there is a level.
    fn length(&self) -> Option<String> {
        let seconds = self.input.as_ref().ok()?.seconds;
        let seconds = number(seconds as f32, usize::from(seconds < 9.95));
        Some(format!("{seconds} s"))
    }

    /// What is compared with what, for screen readers.
    pub fn describe(&self, end: Option<&str>) -> String {
        let time = match &self.input {
            Ok(_) => format!("mean of the {}", self.time(end)),
            Err(_) => "input not ready".to_owned(),
        };
        match &self.reference {
            Against::Nothing => format!("{time}, no reference chosen"),
            Against::Missing(why) => format!("{time}. {why}"),
            Against::Known {
                unequal: Some(why), ..
            } => format!("{time}. {why}"),
            Against::Known { .. } => {
                let name = self.reference_name().unwrap_or_default();
                format!("{time}, compared with {name}")
            }
        }
    }
}

/// With a sign, unless it is nothing.
fn signed(value: f64) -> String {
    let text = number(value as f32, 1);
    if value > 0.0 && text != "0.0" {
        format!("+{text}")
    } else {
        text
    }
}

fn band_at(hz: f32) -> Option<usize> {
    (0..PROFILE_BANDS).find(|band| {
        let [low, high] = band_edges(*band);
        low <= f64::from(hz) && f64::from(hz) < high
    })
}

fn centre(band: usize) -> f32 {
    let [low, high] = band_edges(band);
    (low * high).sqrt() as f32
}

/// Goes from band to band.
pub fn step(axis: FrequencyAxis, from: Option<[f32; 2]>, side: Side) -> Option<[f32; 2]> {
    let bands: Vec<_> = (0..PROFILE_BANDS)
        .filter(|band| (0.0..=1.0).contains(&axis.position(centre(*band))))
        .collect();
    let (first, last) = (*bands.first()?, *bands.last()?);
    let to = match from {
        None => bands[bands.len() / 2],
        Some([low, high]) => {
            let hz = (low * high).sqrt();
            let next = |up: bool| match up {
                true => bands.iter().find(|band| centre(**band) > hz * 1.001),
                false => bands.iter().rfind(|band| centre(**band) < hz * 0.999),
            };
            match side {
                Side::Above => next(true).copied().unwrap_or(last),
                Side::Below => next(false).copied().unwrap_or(first),
                _ => return from,
            }
        }
    };
    Some([centre(to); 2])
}

/// The lines differ in weight and pattern, not only in colour.
#[derive(Clone, Copy, PartialEq)]
enum Line {
    Input,
    Reference,
    Max,
}

impl Line {
    fn stroke(self, look: &Look) -> Stroke {
        let tokens = look.tokens;
        match self {
            Self::Input => Stroke::new(2.4, tokens.accent),
            Self::Reference => Stroke::new(1.6, tokens.text),
            Self::Max => Stroke::new(1.0, tokens.text_muted),
        }
    }

    fn draw(self, points: Vec<Pos2>, look: &Look) -> Shape {
        match self {
            Self::Reference => graph::dashed(&points, self.stroke(look)),
            _ => Shape::line(points, self.stroke(look)),
        }
    }
}

/// Steps over the bands that have a level. Where one has none the line is interrupted.
fn steps(
    levels: impl Fn(usize) -> Option<f64>,
    x: impl Fn(f64) -> f32,
    y: impl Fn(f64) -> f32,
) -> Vec<Vec<Pos2>> {
    let mut lines = vec![Vec::new()];
    for band in 0..PROFILE_BANDS {
        let Some(level) = levels(band) else {
            lines.push(Vec::new());
            continue;
        };
        let line = lines.last_mut().expect("there is always one");
        line.extend(band_edges(band).map(|hz| pos2(x(hz), y(level))));
    }
    lines.retain(|line| !line.is_empty());
    lines
}

pub fn show(
    ui: &mut Ui,
    rect: Rect,
    id: PanelId,
    linked: bool,
    view: &mut Graph,
    compared: &Rc<Compared>,
    cx: &mut PanelCx<'_>,
) {
    let scene = Rc::clone(&cx.link.scene);
    let Some(shown) = &scene.spectrum else {
        return;
    };
    let tokens = cx.look.tokens;
    let (plot, labels, legend) = graph::areas(ui, rect, view.labels);
    let axis = graph::axis(view, cx.live.seen(linked));
    let [width, _] = pixels(ui, plot);
    let x = |hz: f64| plot.left() + axis.position(hz as f32) * plot.width();
    let is_known = compared.profile().is_some();
    let difference = view.difference && is_known;
    let range = if difference {
        [-view.difference_db, view.difference_db]
    } else {
        [view.min_db, view.max_db]
    };
    let y = |level: f64| {
        let unit = (level as f32 - range[0]) / (range[1] - range[0]);
        let low = if difference { 0.0 } else { 3.0 };
        // As in the usual graph: what is too high stays at the edge, what is too low is not there.
        (plot.bottom() - unit.min(1.0) * plot.height()).min(plot.bottom() + low)
    };
    if difference {
        grid(ui, plot, axis, view, labels, cx);
    } else {
        graph::grid(ui, plot, axis, view, labels, cx);
    }
    let painter = ui.painter().with_clip_rect(plot.intersect(ui.clip_rect()));
    let draw = |line: Line, levels: &dyn Fn(usize) -> Option<f64>| {
        for points in steps(levels, x, y) {
            painter.add(line.draw(points, &cx.look));
        }
    };
    if difference {
        let levels = |band| compared.pair(band).difference();
        for band in 0..PROFILE_BANDS {
            if let Some(level) = levels(band) {
                let [left, right] = band_edges(band).map(x);
                let area = Rect::from_two_pos(pos2(left, y(0.0)), pos2(right, y(level)));
                painter.rect_filled(area, 0.0, tokens.accent.gamma_multiply(0.16));
            }
        }
        draw(Line::Input, &levels);
        // What goes on beyond the axis must not look as if it ended there.
        for band in 0..PROFILE_BANDS {
            let Some(up) = levels(band).and_then(|it| beyond(it, view.difference_db)) else {
                continue;
            };
            let [left, right] = band_edges(band).map(x);
            let size = ((right - left) / 2.0 - 1.0).clamp(2.0, 5.0);
            let (end, inwards) = if up {
                (plot.top(), size)
            } else {
                (plot.bottom(), -size)
            };
            let tip = pos2((left + right) / 2.0, end + inwards * 0.4);
            let base = tip.y + inwards;
            let points = vec![tip, pos2(tip.x - size, base), pos2(tip.x + size, base)];
            painter.add(Shape::convex_polygon(points, tokens.accent, Stroke::NONE));
        }
    } else {
        if view.reference_max {
            draw(Line::Max, &|band| compared.pair(band).max);
        }
        // The heavy line first, so that the other one stays visible on it.
        draw(Line::Input, &|band| compared.pair(band).input);
        draw(Line::Reference, &|band| compared.pair(band).reference);
    }

    let is_now = shown.is_now();
    let told =
        legend.is_some_and(|line| show_legend(ui, line, view, compared, shown.end_name(), cx));
    let named = if told {
        if let Some(name) = scene.channel.as_ref().filter(|_| !cx.titled) {
            super::label(ui, &cx.look, plot.shrink(4.0), Align2::LEFT_TOP, name);
        }
        None
    } else {
        let channel = scene.channel.as_deref();
        brief(
            ui,
            plot,
            id,
            compared,
            difference,
            channel,
            shown.end_name(),
            cx,
        )
    };

    let stopped = notice(ui, plot, cx);
    let response = ui.interact(plot, ui.scope_id().with("plot"), Sense::hover());
    if stopped {
        return;
    }
    // The name stays free as long as there is room for both.
    let below = named.map(|it| plot.with_min_y(it.bottom()));
    let free = below.filter(|it| it.height() > 50.0).unwrap_or(plot);
    let busy = card(ui, free, id, compared, cx);
    if cx.takes_files == Some(id) {
        invite_drop(ui, rect, "Drop to use as reference", cx);
    }
    if let Err(why) = &compared.input {
        cx.link.reading = Some(why.clone());
        if !busy {
            hint(ui, &cx.look, plot, why);
        }
    }

    let pointer = cx.link.pointer(ui, &response);
    let pointer = pointer.map(|at| (at, pixel_at(ui, plot, at)[0]));
    let scale = ui.ctx().pixels_per_point();
    let middle = |x: usize| plot.left() + (x as f32 + 0.5) / scale;
    if let Some((_, pixel)) = pointer {
        // As in the usual graph: there is no time under the pointer.
        let keeps = |it: &Cursor| it.panel == id || (it.by_key && it.reaches(id, linked));
        let moment = cx.link.cursor.filter(keeps).and_then(|it| it.moment);
        let hz = axis.hz((pixel as f32 + 0.5) / width);
        cx.link.point(id, moment, Some([hz, hz]));
    }
    let mark = cx.link.mark;
    let marked = mark.hz.map(|range| {
        range.map(|hz| (axis.position(hz) * width).floor().clamp(0.0, width - 1.0) as usize)
    });
    let line = Stroke::new(1.0, tokens.text.gamma_multiply(0.35));
    let steered = marked.filter(|_| cx.link.is_steered(id)).map(|it| it[0]);
    let read = pointer.map(|(_, x)| x).or(steered);
    let Some(pixel) = read.filter(|_| view.readout || pointer.is_none()) else {
        for x in marked.into_iter().flatten().chain(read) {
            ui.painter().vline(middle(x), plot.y_range(), line);
        }
        cx.link.caption(ui, &cx.look, plot, Align2::RIGHT_TOP);
        return;
    };
    ui.painter().vline(middle(pixel), plot.y_range(), line);
    let hz = match (pointer, mark.hz) {
        (None, Some([hz, _])) => hz,
        _ => axis.hz((pixel as f32 + 0.5) / width),
    };
    let band = band_at(hz);
    if let Some(band) = band {
        let [left, right] = band_edges(band).map(x);
        let area = Rect::from_x_y_ranges(left..=right, plot.y_range());
        painter.rect_filled(area, 0.0, tokens.text.gamma_multiply(graph::CHOSEN));
    }
    if compared.input.is_err() && !is_known {
        cx.link.caption(ui, &cx.look, plot, Align2::RIGHT_TOP);
        return;
    }
    let mut readout = Readout::default();
    readout.channel(scene.channel.as_deref());
    readout.0.extend(
        reading(
            compared,
            band,
            view.reference_max,
            difference.then_some(range[1]),
        )
        .0,
    );
    let is_end = |age: &&Age| matches!(age, Age::Seconds(seconds) if *seconds < 0.005);
    readout.age(shown.age().filter(|age| !is_now && !is_end(age)));
    // On screen its line is enough.
    let cursor = crate::widgets::cursor_frequency(hz);
    cx.link.reading = Some(format!("{}. Cursor {cursor}", readout.spoken()));
    let (anchor, offset) = if middle(pixel) > plot.center().x {
        (Align2::RIGHT_BOTTOM, -8.0)
    } else {
        (Align2::LEFT_BOTTOM, 8.0)
    };
    let height = pointer.map_or(plot.center().y, |(at, _)| at.y);
    let at = pos2(middle(pixel) + offset, height - 8.0);
    // In a low picture it would lie on what can be done there.
    if !busy || plot.height() > LOW {
        tag(ui, &cx.look, at, anchor, &readout, free);
    }
}

/// "1.27 to 1.6 kHz"
fn range_text(band: usize) -> String {
    let [low, high] = band_edges(band).map(|hz| hertz(hz as f32));
    let unit = |text: &str| text.split(' ').nth(1).map(str::to_owned);
    if unit(&low) == unit(&high) {
        let low = low.split(' ').next().unwrap_or_default();
        format!("{low} to {high}")
    } else {
        format!("{low} to {high}")
    }
}

/// What is known about a band.
///
/// `range` is how far an axis of the difference reaches, if there is one.
fn reading(
    compared: &Compared,
    band: Option<usize>,
    with_max: bool,
    range: Option<f32>,
) -> Readout {
    let mut readout = Readout::default();
    let Some(band) = band else {
        readout.add("outside of the bands");
        return readout;
    };
    readout.add(range_text(band));
    let input = compared.input.as_ref().ok().map(|it| it.sample_rate);
    let reference = compared.profile().map(|it| it.sample_rate);
    let bins = |rate: u32| band_bins(rate, band).len();
    let support = |rate: u32| match bins(rate) {
        0 => "no data".to_owned(),
        1 => "only 1 bin".to_owned(),
        few @ ..FEW => format!("only {few} bins"),
        many => format!("{many} bins"),
    };
    match (input, reference) {
        (Some(input), Some(reference)) if bins(input) != bins(reference) => {
            readout.detail(format!(
                "input {}, reference {}",
                support(input),
                support(reference)
            ));
        }
        (Some(rate), _) | (None, Some(rate)) => readout.detail(support(rate)),
        (None, None) => {}
    }
    let pair = compared.pair(band);
    let text = |rate: Option<u32>, level: Option<f64>| match (rate, level) {
        (Some(rate), _) if bins(rate) == 0 => "no data".to_owned(),
        (_, Some(level)) => format!("{} dB", number(level as f32, 1)),
        _ => "silent".to_owned(),
    };
    if input.is_some() {
        readout.note(format!("input {}", text(input, pair.input)));
    }
    if reference.is_some() {
        readout.note(format!("reference {}", text(reference, pair.reference)));
        if compared.offset != 0.0 {
            readout.detail(format!("moved by {} dB", signed(compared.offset)));
        }
        if with_max && pair.max.is_some() {
            readout.detail(format!("its maximum {}", text(reference, pair.max)));
        }
    }
    if input.is_some() && reference.is_some() {
        readout.add(match pair.difference() {
            Some(difference) => format!("difference {} dB", signed(difference)),
            None => "difference unavailable".to_owned(),
        });
        let is_beyond = |it| range.is_some_and(|range| beyond(it, range).is_some());
        if pair.difference().is_some_and(is_beyond) {
            readout.detail("beyond the axis".to_owned());
        }
    }
    let is_reached = |rate: u32| (1..=REACHED).contains(&bins(rate));
    if input.into_iter().chain(reference).any(is_reached) {
        readout.detail("Nearby notes can spill into this band".to_owned());
    }
    readout
}

/// Whether a difference is beyond an axis that reaches so far, by more than can be read: above it, or
/// else below.
fn beyond(difference: f64, range: f32) -> Option<bool> {
    (difference.abs() >= f64::from(range) + 0.05).then_some(difference > 0.0)
}

/// Says what is compared with what where there is no room for the legend, and opens the options, which
/// have everything else. Returns where it is.
#[expect(
    clippy::too_many_arguments,
    reason = "all of them are parts of one line of text"
)]
fn brief(
    ui: &Ui,
    plot: Rect,
    id: PanelId,
    compared: &Compared,
    difference: bool,
    channel: Option<&str>,
    end: Option<&str>,
    cx: &mut PanelCx<'_>,
) -> Option<Rect> {
    // Space for the dots, and around everything.
    const DOTS: f32 = 16.0;
    const AROUND: egui::Vec2 = vec2(7.0, 4.0);
    let tokens = cx.look.tokens;
    let area = plot.shrink(4.0);
    let room = area.width() - 2.0 * AROUND.x - DOTS;
    if room < 24.0 || area.height() < 26.0 {
        return None;
    }
    let name = compared
        .reference_name()
        .filter(|_| compared.profile().is_some());
    let name = match name {
        Some(name) if difference => format!("\u{2212} {name}"),
        Some(name) => format!("and {name}"),
        // The card says so, and needs the place.
        None if plot.height() <= LOW => return None,
        None => "without a reference".to_owned(),
    };
    let channel = channel.map_or(String::new(), |it| format!("{it} \u{b7} "));
    let input = format!("{channel}Input, {}", compared.time(end));
    // How long is worth more than up to when, which a frozen picture says anyway.
    let length = compared.length().unwrap_or_else(|| "not ready".to_owned());
    let short = format!("{channel}Input, {length}");
    let is_low = area.height() < 50.0;
    let ways = [
        format!("{input} {name}"),
        format!("{input}\n{name}"),
        format!("{short}\n{name}"),
        format!("Input {length} {name}"),
    ];
    let layout = |text: &String| {
        let (text, color) = (text.clone(), Color32::PLACEHOLDER);
        ui.painter().layout_no_wrap(text, font::small(), color)
    };
    let fits = |text: &&String| layout(text).size().x <= room && !(is_low && text.contains('\n'));
    let galley = match ways.iter().find(fits) {
        Some(text) => layout(text),
        // The end of a long name is what can be missed most.
        None => {
            let text = ways[if is_low { 3 } else { 2 }].clone();
            let color = Color32::PLACEHOLDER;
            let mut job = egui::text::LayoutJob::simple(text, font::small(), color, room);
            job.wrap = egui::text::TextWrapping {
                max_width: room,
                max_rows: if is_low { 1 } else { 2 },
                break_anywhere: true,
                ..Default::default()
            };
            ui.painter().layout_job(job)
        }
    };
    let size = galley.size() + 2.0 * AROUND + vec2(DOTS, 0.0);
    let place = Rect::from_min_size(area.min, size);
    let button = ui.interact(place, ui.scope_id().with("brief"), Sense::click());
    button.widget_info(|| WidgetInfo::labeled(Role::Button, true, "Options of the comparison"));
    let is_marked = button.hovered() || button.has_focus();
    let color = if is_marked {
        tokens.text
    } else {
        tokens.text_muted
    };
    let edge = if is_marked {
        tokens.accent
    } else {
        tokens.hairline
    };
    let fill = tokens.raised.gamma_multiply(0.94);
    let edge = Stroke::new(1.0, edge);
    ui.painter()
        .rect(place, 5.0, fill, edge, StrokeKind::Inside);
    ui.painter()
        .galley_with_override_text_color(place.min + AROUND, galley, color);
    for dot in 0..3 {
        let at = pos2(place.right() - 6.0 - 4.0 * dot as f32, place.center().y);
        ui.painter().circle_filled(at, 1.1, color);
    }
    if button.clicked() {
        cx.commands.push(Command::On(id, Action::PanelOptions));
    }
    button
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text("Options of the comparison");
    Some(place)
}

fn grid(ui: &Ui, plot: Rect, axis: FrequencyAxis, view: &Graph, labels: bool, cx: &PanelCx<'_>) {
    let tokens = cx.look.tokens;
    graph::frequency_grid(ui, plot, axis, view, labels, cx);
    let range = view.difference_db;
    let levels = round_values(-range, range, plot.height(), 24.0);
    let decimals = levels.decimals();
    for level in levels.values {
        let y = plot.center().y - level / range * plot.height() / 2.0;
        let is_zero = level.abs() < levels.step / 2.0;
        if is_zero {
            let line = Stroke::new(1.0, tokens.text_muted);
            ui.painter().hline(plot.x_range(), y, line);
        } else if view.grid {
            let line = Stroke::new(1.0, tokens.grid);
            ui.painter().hline(plot.x_range(), y, line);
        }
        if labels {
            let at = pos2(plot.left() - 7.0, y.max(plot.top() + 3.0));
            let text = match number(level, decimals) {
                text if level > 0.0 && !is_zero => format!("+{text}"),
                text => text,
            };
            let color = tokens.text_faint;
            ui.painter()
                .text(at, Align2::RIGHT_CENTER, text, font::small(), color);
        }
    }
}

/// A name with what it is the name of.
fn titled(name: &str) -> String {
    match name.strip_prefix("Unnamed") {
        Some(offset) => format!("Unnamed reference{offset}"),
        None => format!("Reference {name}"),
    }
}

/// Names the lines with a piece of each. Returns whether there was room for it.
fn show_legend(
    ui: &mut Ui,
    line: Rect,
    view: &mut Graph,
    compared: &Compared,
    end: Option<&str>,
    cx: &PanelCx<'_>,
) -> bool {
    const SAMPLE: f32 = 16.0;
    const SPACE: f32 = 14.0;
    let tokens = cx.look.tokens;
    let name = compared
        .reference_name()
        .filter(|_| compared.profile().is_some());
    let time = compared.time(end);
    let mut items = Vec::new();
    match &name {
        Some(name) if view.difference => {
            items.push((
                Some(Line::Input),
                format!("Input, {time}, minus {}", titled(name)),
            ));
        }
        _ => items.push((Some(Line::Input), format!("Input, {time}"))),
    }
    if let Some(name) = name {
        if !view.difference {
            items.push((Some(Line::Reference), titled(&name)));
            items.push((Some(Line::Max), "Its maximum".to_owned()));
        }
        let other = if view.difference {
            "Levels"
        } else {
            "Difference"
        };
        items.push((None, other.to_owned()));
    }
    let galleys: Vec<_> = items
        .into_iter()
        .map(|(line, text)| {
            let layout =
                ui.painter()
                    .layout_no_wrap(text.clone(), font::small(), Color32::PLACEHOLDER);
            (line, text, layout)
        })
        .collect();
    let sample = |line: Option<Line>| line.map_or(0.0, |_| SAMPLE + 5.0);
    let widths = galleys
        .iter()
        .map(|(line, _, it)| sample(*line) + it.size().x);
    let whole = widths.sum::<f32>() + SPACE * (galleys.len() - 1) as f32;
    if whole > line.width() {
        return false;
    }
    let mut left = line.left();
    for (kind, text, galley) in galleys {
        let size = vec2(sample(kind) + galley.size().x, line.height());
        let mut place = Rect::from_min_size(pos2(left, line.top()), size);
        left = place.right() + SPACE;
        let is_switch = kind.is_none();
        if is_switch {
            place = place.translate(vec2(line.right() - place.right(), 0.0));
        }
        let is_max = kind == Some(Line::Max);
        let is_on = !is_max || view.reference_max;
        let mut color = if is_on {
            tokens.text_muted
        } else {
            tokens.text_faint
        };
        if is_max || is_switch {
            let id = ui.scope_id().with(if is_max { "max" } else { "switch" });
            let response = ui.interact(place.expand2(vec2(4.0, 1.0)), id, Sense::click());
            if response.clicked() {
                let value = if is_max {
                    &mut view.reference_max
                } else {
                    &mut view.difference
                };
                *value = !*value;
            }
            let role = if is_max { Role::CheckBox } else { Role::Button };
            response.widget_info(|| match is_max {
                true => WidgetInfo::selected(role, true, is_on, "Maximum of the reference"),
                false => WidgetInfo::labeled(role, true, &text),
            });
            if response.hovered() || response.has_focus() {
                color = tokens.text;
            } else if is_switch {
                color = tokens.accent;
            }
            if response.has_focus() {
                let line = Stroke::new(1.0, tokens.accent);
                ui.painter().hline(place.x_range(), place.bottom(), line);
            }
            let help = match (is_max, view.difference) {
                (true, _) => "The loudest step of the reference in each band. Click to switch it.",
                (_, false) => "Show how much louder or quieter the input is than the reference",
                _ => "Show both levels",
            };
            response
                .on_hover_cursor(CursorIcon::PointingHand)
                .on_hover_text(help);
        }
        let y = place.center().y;
        if let Some(kind) = kind.filter(|_| is_on) {
            let ends = vec![pos2(place.left(), y), pos2(place.left() + SAMPLE, y)];
            ui.painter().add(kind.draw(ends, &cx.look));
        }
        let at = pos2(place.left() + sample(kind), y - galley.size().y / 2.0);
        if !is_on {
            let across = at.x..=at.x + galley.size().x;
            ui.painter().hline(across, y + 0.5, Stroke::new(1.0, color));
        }
        ui.painter()
            .galley_with_override_text_color(at, galley, color);
    }
    true
}

/// How far a job is, in words.
///
/// `layout` is the name of the one that it is for, if that is not on screen.
fn progress_text(running: &Running, layout: Option<&str>) -> String {
    let what = match (&running.file, layout) {
        (Some(name), None) => format!("Analysing {name}"),
        (None, None) => "Capturing the reference".to_owned(),
        (Some(name), Some(layout)) => format!("Analysing {name} for \u{201c}{layout}\u{201d}"),
        (None, Some(layout)) => format!("Capturing for \u{201c}{layout}\u{201d}"),
    };
    let seconds = |it: f64| number(it as f32, 1);
    match running.state {
        None => format!("{what}\u{2026}"),
        Some(it) => match it.total {
            Some(total) => format!(
                "{what}: {} of {} s",
                seconds(it.seconds),
                number(total as f32, 0)
            ),
            None => format!("{what}: {} s", seconds(it.seconds)),
        },
    }
}

/// How much of it counts.
fn coverage_text(running: &Running) -> Option<String> {
    let it = running.state?;
    Some(format!("Signal in {} of {} steps", it.active_rows, it.rows))
}

/// A job that runs, or what can be done without a reference. Returns whether there is something.
fn card(ui: &mut Ui, plot: Rect, id: PanelId, compared: &Compared, cx: &mut PanelCx<'_>) -> bool {
    let act = |action| Command::On(id, action);
    let references = &cx.live.references;
    let failed = references.failed.as_ref();
    let owner = Owner {
        layout: cx.layout,
        panel: id,
    };
    let failed = failed.filter(|(of, _)| *of == owner).map(|(_, why)| why);
    let next = (
        format!("Use the next {PROFILE_SECONDS} s"),
        act(Action::CaptureReference),
    );
    let file = ("Analyse a file".to_owned(), act(Action::ReferenceFile));
    let other = ("Choose another".to_owned(), act(Action::PanelOptions));
    let saved = ("Choose a saved one".to_owned(), act(Action::PanelOptions));
    let mut share = None;
    let mut detail = None;
    // A panel that has its own reference goes on showing it.
    let running = references.running.as_ref();
    let running = running.filter(|it| it.owner == owner || compared.profile().is_none());
    let (title, links) = if let Some(running) = running {
        share = running
            .state
            .and_then(|it| Some((it.seconds / it.total?) as f32));
        detail = coverage_text(running);
        let mut links = vec![("Cancel".to_owned(), act(Action::CancelReference))];
        if references.keep_obstacle().is_none() {
            links.insert(0, ("Stop and keep".to_owned(), act(Action::KeepReference)));
        }
        (progress_text(running, cx.job_for.as_deref()), links)
    } else if let Some(why) = failed {
        (format!("No reference: {why}"), vec![next, file])
    } else {
        match &compared.reference {
            Against::Nothing => {
                let mut links = vec![next, file];
                if !references.all().is_empty() {
                    links.push(saved);
                }
                detail = compared.input.as_ref().err().cloned();
                ("Compare with a reference".to_owned(), links)
            }
            Against::Missing(why)
            | Against::Known {
                unequal: Some(why), ..
            } => (why.clone(), vec![other, next]),
            Against::Known { .. } => return false,
        }
    };
    // A frequency that is marked from outside is told instead.
    if cx.link.reading.is_none() && cx.link.mark.hz.is_none() {
        cx.link.reading = Some(match &detail {
            Some(detail) => format!("{title}. {detail}"),
            None => title.clone(),
        });
    }

    let tokens = cx.look.tokens;
    let layout = |text: String, font, color| {
        let room = (plot.width() - 32.0).clamp(1.0, 420.0);
        ui.painter().layout(text, font, color, room)
    };
    let title = layout(title, font::strong(), tokens.text);
    let detail = detail.map(|it| layout(it, font::label(), tokens.text_muted));
    let widths: Vec<_> = links
        .iter()
        .map(|(text, _)| {
            let text = layout(text.clone(), font::body(), tokens.accent);
            text.size().x + 20.0
        })
        .collect();
    const ROW: f32 = 22.0;
    let room = plot.width() - 24.0;
    let beside = widths.iter().sum::<f32>();
    let is_stacked = beside > room;
    // Below each other they need no space between them.
    let widths: Vec<_> = widths
        .into_iter()
        .map(|it| if is_stacked { it - 12.0 } else { it })
        .collect();
    let room = if is_stacked { room + 12.0 } else { room };
    let rows = if is_stacked { links.len() } else { 1 } as f32 * ROW;
    let across = widths.iter().copied().fold(0.0, f32::max);
    let across = if is_stacked { across } else { beside };
    let text = title.size().y + detail.as_ref().map_or(0.0, |it| it.size().y + 2.0);
    let bar = if share.is_some() { 9.0 } else { 0.0 };
    let whole = text + bar + 6.0 + rows + 14.0;
    // Without room for the links there are still the options and the keys.
    let has_links = whole <= plot.height() - 8.0 && across <= room;
    let height = if has_links { whole } else { text + bar + 12.0 };
    if height > plot.height() || room < 40.0 {
        return true;
    }
    let widest = detail
        .as_ref()
        .map_or(0.0, |it| it.size().x)
        .max(title.size().x);
    let widest = widest.max(if has_links { across } else { 0.0 });
    let size = vec2((widest + 28.0).min(plot.width() - 4.0), height);
    // Low, where the levels of most music leave room, if there are any to look at.
    let place = if compared.profile().is_some() || compared.input.is_ok() {
        Align2::CENTER_BOTTOM.align_size_within_rect(size, plot.shrink(4.0))
    } else {
        Align2::CENTER_CENTER.align_size_within_rect(size, plot)
    };
    let edge = Stroke::new(1.0, tokens.hairline);
    let fill = tokens.raised.gamma_multiply(0.94);
    ui.painter()
        .rect(place, 7.0, fill, edge, StrokeKind::Inside);
    let mut top = place.top() + 7.0;
    for galley in [Some(title), detail].into_iter().flatten() {
        let at = pos2(place.center().x - galley.size().x / 2.0, top);
        top += galley.size().y + 2.0;
        ui.painter().galley(at, galley, tokens.text);
    }
    if let Some(share) = share {
        let bar = Rect::from_min_size(
            pos2(place.left() + 14.0, top + 2.0),
            vec2(size.x - 28.0, 3.0),
        );
        ui.painter().rect_filled(bar, 1.5, tokens.control);
        let done = bar.with_max_x(bar.left() + bar.width() * share.clamp(0.0, 1.0));
        ui.painter().rect_filled(done, 1.5, tokens.accent);
        top += bar.height() + 4.0;
    }
    if has_links {
        top += 4.0;
        let mut left = place.center().x - across / 2.0;
        for ((text, command), width) in links.into_iter().zip(widths) {
            let width = if is_stacked { across } else { width };
            let at = Rect::from_min_size(pos2(left, top), vec2(width, ROW));
            if is_stacked {
                top += ROW;
            } else {
                left += width;
            }
            if link(ui, &cx.look, at, &text) {
                cx.commands.push(command);
            }
        }
    }
    true
}

/// Explains the lines.
pub fn legend(ui: &mut Ui, look: &Look) {
    section(ui, look, "What it shows", "");
    for (line, text) in [
        (
            Line::Input,
            "Mean power of the input per third octave, over the last 30 s or as long as it runs",
        ),
        (
            Line::Reference,
            "Mean power of the reference, moved by its offset",
        ),
        (Line::Max, "The loudest step of the reference in each band"),
    ] {
        ui.horizontal(|ui| {
            let (place, _) = ui.allocate_exact_size(vec2(18.0, 12.0), Sense::hover());
            let ends = vec![place.left_center(), place.right_center()];
            ui.painter().add(line.draw(ends, look));
            let text = RichText::new(text).font(font::label());
            let text = text.color(look.tokens.text_muted);
            ui.add(eframe::egui::Label::new(text).wrap());
        });
    }
    faint(
        ui,
        look,
        "A band is left out where the FFT has no bin in it. Only steps with signal count.",
    );
    ui.add_space(6.0);
}

/// The settings of the comparison. Its switch is there in any case.
pub fn options(ui: &mut Ui, id: PanelId, view: &mut Graph, cx: &mut PanelCx<'_>) {
    let look = cx.look;
    let default = Graph::default();
    setting(
        ui,
        &look,
        "Compare",
        &mut view.compare,
        &false,
        |ui, value| {
            toggle(ui, &look, value, "Compare");
        },
    );
    if !view.compare {
        let help = "Levels per third octave against another piece of audio, instead of curves.";
        faint(ui, &look, help);
        return;
    }
    let act = |action| Command::On(id, action);
    let height = (cx.live.references.all().len() + 1) as f32 * (look.metrics.control + 1.0);
    let chosen = view.reference.as_ref().map(|it| it.id.clone());
    section(ui, &look, "Reference", "");
    eframe::egui::ScrollArea::vertical()
        .id_salt("references")
        .max_height(height.min(190.0))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let icon = |on: bool| on.then_some(Icon::Check);
            if menu_item(ui, &look, icon(chosen.is_none()), "None", "").clicked() {
                view.reference = None;
            }
            for entry in cx.live.references.all() {
                let is_on = chosen.as_ref() == Some(&entry.id);
                let about = entry.about();
                ui.push_id(&entry.id, |ui| {
                    if menu_item(ui, &look, icon(is_on), &entry.label(), &about).clicked() {
                        view.reference = Some(entry.reference());
                    }
                });
            }
        });
    let entry = chosen.as_ref().and_then(|it| cx.live.references.find(it));
    let missing = chosen.is_some() && entry.is_none();
    if missing {
        faint(
            ui,
            &look,
            "The chosen reference is not here. Choose another one.",
        );
    }
    let asked = ui.scope_id().with("delete");
    // It is about one reference, so another choice is an answer as well.
    let about: Option<String> = ui.data(|data| data.get_temp(asked));
    let is_asked = about.is_some() && about == chosen;
    let mut ask = (about.is_some() && !is_asked).then_some(false);
    if let Some(entry) = entry {
        faint(ui, &look, &details(&entry.profile));
        if let Some(why) = entry.obstacle() {
            faint(ui, &look, why);
        } else if !entry.is_saved() {
            faint(ui, &look, "It is not kept until it has a name.");
        }
        ui.add_space(4.0);
        ui.horizontal_wrapped(|ui| {
            if is_asked {
                let text = format!("Delete {} for good?", entry.label());
                ui.label(RichText::new(text).color(look.tokens.text));
                if text_button(ui, &look, "Delete", true).clicked() {
                    let id = entry.id.clone();
                    cx.commands.push(Command::DeleteReference(id));
                    ask = Some(false);
                }
                if text_button(ui, &look, "Keep", false).clicked() {
                    ask = Some(false);
                }
                return;
            }
            if entry.obstacle().is_none() {
                let text = if entry.is_saved() {
                    "Rename\u{2026}"
                } else {
                    "Name\u{2026}"
                };
                if text_button(ui, &look, text, !entry.is_saved()).clicked() {
                    cx.commands.push(Command::AskName(entry.id.clone()));
                }
            }
            let text = if entry.is_saved() {
                "Delete\u{2026}"
            } else {
                "Discard\u{2026}"
            };
            if text_button(ui, &look, text, false).clicked() {
                ask = Some(true);
            }
        });
    }
    if let Some(ask) = ask {
        ui.data_mut(|data| match chosen.filter(|_| ask) {
            Some(id) => {
                data.insert_temp(asked, id);
            }
            None => data.remove::<String>(asked),
        });
    }
    ui.add_space(6.0);
    let running = cx.live.references.running.as_ref();
    let running = running.map(|it| progress_text(it, cx.job_for.as_deref()));
    if let Some(text) = running {
        faint(ui, &look, &text);
        ui.horizontal_wrapped(|ui| {
            let why = cx.live.references.keep_obstacle();
            ui.add_enabled_ui(why.is_none(), |ui| {
                if text_button(ui, &look, "Stop and keep", false).clicked() {
                    cx.commands.push(act(Action::KeepReference));
                }
            });
            if text_button(ui, &look, "Cancel", false).clicked() {
                cx.commands.push(act(Action::CancelReference));
            }
        });
    } else {
        ui.horizontal_wrapped(|ui| {
            let next = format!("Use the next {PROFILE_SECONDS} s");
            if text_button(ui, &look, &next, false).clicked() {
                cx.commands.push(act(Action::CaptureReference));
            }
            if text_button(ui, &look, "Analyse a file\u{2026}", false).clicked() {
                cx.commands.push(act(Action::ReferenceFile));
            }
        });
    }
    ui.add_space(6.0);
    let offset = &mut view.offset_db;
    setting(
        ui,
        &look,
        "Offset of the reference",
        offset,
        &default.offset_db,
        |ui, it| {
            slider(ui, it, OFFSET_RANGE, false, |value| {
                format!("{} dB", signed(value.into()))
            });
        },
    );
    let shown = &mut view.difference;
    setting(ui, &look, "Show", shown, &default.difference, |ui, it| {
        segmented(ui, &look, it, &[(false, "Levels"), (true, "Difference")]);
    });
    let range = &mut view.difference_db;
    setting(
        ui,
        &look,
        "Difference up to",
        range,
        &default.difference_db,
        |ui, it| {
            let choices = Graph::DIFFERENCES.map(|db| {
                (
                    db,
                    match db {
                        6.0 => "6 dB",
                        12.0 => "12 dB",
                        _ => "24 dB",
                    },
                )
            });
            segmented(ui, &look, it, &choices);
        },
    );
    let max = &mut view.reference_max;
    setting(
        ui,
        &look,
        "Maximum of the reference",
        max,
        &default.reference_max,
        |ui, it| {
            toggle(ui, &look, it, "Maximum of the reference");
        },
    );
}

/// All about a reference, in one line.
fn details(profile: &Profile) -> String {
    let end = match profile.end {
        ProfileEnd::Complete => "",
        ProfileEnd::OpenEnd => {
            ". Its file does not say how long it should be, so a missing end would \
                                not show"
        }
        ProfileEnd::Stopped => ", stopped early",
        ProfileEnd::Interrupted => ", interrupted",
    };
    format!(
        "{}, {} at {}, signal in {} of {} steps{end}",
        reference::channel(profile),
        reference::seconds(profile),
        hertz(profile.sample_rate as f32),
        profile.active_rows,
        profile.rows
    )
}

#[cfg(test)]
pub mod tests {
    use eframe::egui::{Event, Modifiers, PointerButton};
    use klangbild_core::{
        BandRow, Channels, Event as EngineEvent, PROFILE_FFT_SIZE, PROFILE_HOP, PROFILE_METHOD,
        ProfileState, Projection, Stamp,
    };
    use serde_json::{Value, json};

    use super::*;
    use crate::{
        app::tests::Bench,
        cursor::tests::{named, panel, rows, split, tabs, texts},
        layout::{MAIN, View},
        reference::Reference,
        settings::Headers,
        time::{Era, Moment},
    };

    const F: u32 = 48_000;

    fn compare(settings: Value) -> Value {
        let mut all = json!({ "compare": true, "min_hz": 20.0, "max_hz": 22_000.0 });
        for (key, value) in settings.as_object().unwrap() {
            all[key] = value.clone();
        }
        json!({ "tabs": [{ "kind": "spectrum", "settings": all }], "active": 0 })
    }

    fn alone(root: Value) -> Value {
        json!({ "windows": [{ "number": 1, "root": root }] })
    }

    /// Rows of band powers that follow each other from a frame on, with levels in dB.
    fn powers(
        epoch: u64,
        from: u64,
        count: u64,
        channels: &[Projection],
        level: impl Fn(u64, usize) -> f64,
    ) -> Vec<EngineEvent> {
        let row = |index: u64| {
            let bands = std::array::from_fn(|band| {
                let is_known = !band_bins(F, band).is_empty();
                let power = 10f64.powf(level(index, band) / 10.0) as f32;
                if is_known { power } else { 0.0 }
            });
            EngineEvent::Bands(BandRow {
                centre: Stamp {
                    epoch,
                    frame: from + PROFILE_FFT_SIZE as u64 / 2 + index * PROFILE_HOP as u64,
                },
                sample_rate: F,
                gap_before: false,
                bands: channels.iter().map(|it| (*it, bands)).collect(),
            })
        };
        (0..count).map(row).collect()
    }

    /// Main rows for so many seconds.
    fn main_rows(epoch: u64, seconds: u64, channels: &[Projection]) -> Vec<EngineEvent> {
        let levels: Vec<_> = channels.iter().map(|it| (*it, -20.0)).collect();
        rows(epoch, 0..seconds * u64::from(F) / 512, &levels)
    }

    pub fn profile(rate: u32, projection: Projection, level: impl Fn(usize) -> f64) -> Profile {
        let power = |over: f64| {
            std::array::from_fn(|band| {
                let is_known = !band_bins(rate, band).is_empty();
                let power = 10f64.powf((level(band) + over) / 10.0);
                if is_known { power } else { 0.0 }
            })
        };
        Profile {
            method: PROFILE_METHOD,
            projection,
            sample_rate: rate,
            frames: (PROFILE_FFT_SIZE + 699 * PROFILE_HOP) as u64,
            rows: 700,
            active_rows: 690,
            end: ProfileEnd::Complete,
            mean: power(0.0),
            max: power(3.0),
        }
    }

    /// Gives a panel a reference, as if it had just been measured.
    pub fn measured(bench: &mut Bench, panel: PanelId, profile: Profile) {
        let owner = bench.app.owner(panel);
        let id = bench.feed_lock().live.references.start(owner, None);
        let state = ProfileState::Done(Box::new(profile));
        bench.feed(vec![EngineEvent::Profile { id, state }]);
        bench.settle();
    }

    /// What a panel shows of its input.
    pub fn past(panel: &crate::layout::Panel, live: &Live, cursor: Option<&Cursor>) -> Past {
        let scene = super::super::Scene::new(panel, live, cursor);
        scene.compared.unwrap().input.clone().unwrap()
    }

    fn graph(bench: &Bench, id: PanelId) -> Graph {
        let mut panels = bench.app.workspace.panels();
        let panel = panels.find(|it| it.id == id).unwrap();
        let View::Spectrum(view) = &panel.view else {
            panic!("a spectrum");
        };
        view.clone()
    }

    fn all_text(bench: &mut Bench, window: u32) -> Vec<String> {
        bench.pass(window, Vec::new());
        let (shapes, _) = bench.pass(window, Vec::new());
        let texts = texts(&shapes).into_iter();
        texts.map(|it| it.replace('\u{a0}', " ")).collect()
    }

    fn put(bench: &mut Bench, panel: PanelId, frame: Option<u64>, hz: Option<f32>) {
        let engine = 0;
        bench.app.cursor = Some(Cursor {
            panel,
            window: MAIN,
            linked: true,
            moment: frame.map(|frame| Moment {
                era: Era { engine, epoch: 1 },
                frame,
            }),
            hz: hz.map(|hz| [hz; 2]),
            by_key: true,
        });
    }

    fn click_on(bench: &mut Bench, text: &str) {
        let (shapes, _) = bench.pass(MAIN, Vec::new());
        let found = shapes.iter().find_map(|shape| match &shape.shape {
            Shape::Text(it) if it.galley.text() == text => Some(it.pos + it.galley.size() / 2.0),
            _ => None,
        });
        let at = found.unwrap_or_else(|| panic!("{text} is not in {:?}", texts(&shapes)));
        let button = |pressed| Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        bench.pass(MAIN, vec![Event::PointerMoved(at)]);
        bench.pass(MAIN, vec![button(true)]);
        bench.pass(MAIN, vec![button(false)]);
        bench.settle();
    }

    /// The number after the last place of a word.
    fn number_after(text: &str, word: &str) -> f64 {
        let mut parts = text.rsplit(word);
        let rest = parts.next().filter(|_| parts.next().is_some());
        let rest = rest.unwrap_or_else(|| panic!("{word}: {text}"));
        let rest = rest.trim_start().replace('\u{2212}', "-");
        let end = rest.find(|it: char| !"+-.0123456789".contains(it));
        rest[..end.unwrap_or(rest.len())].parse().unwrap()
    }

    fn with_reference(settings: Value) -> (Bench, PanelId) {
        // Tests run beside each other, and each needs a folder of its own.
        static COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let number = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut bench = Bench::new(&format!("compare-{number}"));
        bench.ctx.enable_accesskit();
        bench.arrange(alone(compare(settings)));
        let id = panel(&bench, MAIN, 0);
        bench.feed(vec![named("Deck", 1, Channels::Stereo)]);
        (bench, id)
    }

    fn input(band: usize) -> f64 {
        -20.0 - 0.7 * band as f64
    }

    fn other(band: usize) -> f64 {
        -31.0 + 0.4 * band as f64 - if band.is_multiple_of(2) { 0.0 } else { 3.3 }
    }

    #[test]
    fn every_band_reads_both_levels_and_their_difference() {
        for (offset, rate) in [(0.0, F), (2.0, F), (-24.0, F), (13.5, 192_000)] {
            for difference in [false, true] {
                let settings = json!({ "offset_db": offset, "difference": difference });
                let (mut bench, id) = with_reference(settings);
                bench.feed(main_rows(1, 32, &[Projection::Stereo]));
                bench.feed(powers(1, 0, 747, &[Projection::Stereo], |_, band| {
                    input(band)
                }));
                measured(&mut bench, id, profile(rate, Projection::Stereo, other));
                for band in 0..PROFILE_BANDS {
                    put(&mut bench, id, None, Some(centre(band)));
                    let shown = all_text(&mut bench, MAIN);
                    let read = shown.iter().find(|it| it.contains("input ")).unwrap();
                    let is_known = !band_bins(rate, band).is_empty();
                    assert!(
                        (number_after(read, "input") - input(band)).abs() < 0.051,
                        "{read}"
                    );
                    if is_known {
                        let reference = other(band) + offset;
                        let apart = input(band) - reference;
                        let read_it = [
                            number_after(read, "reference"),
                            number_after(read, "difference"),
                            number_after(read, "its maximum"),
                        ];
                        for (read_it, expected) in
                            read_it.into_iter().zip([reference, apart, reference + 3.0])
                        {
                            assert!((read_it - expected).abs() < 0.051, "{expected} {read}");
                        }
                    } else {
                        assert!(read.contains("reference no data"), "{read}");
                        assert!(read.contains("difference unavailable"), "{read}");
                    }
                    assert_eq!(read.contains("moved by"), offset != 0.0, "{read}");
                    let spoken = bench
                        .spoken
                        .iter()
                        .find(|it| it.0.starts_with("Spectrum (compare): "));
                    let (name, value) = spoken.unwrap();
                    assert!(
                        name.contains("mean of the last 30 s, compared with"),
                        "{name}"
                    );
                    assert!(
                        value.contains("input") && value.contains("difference"),
                        "{value}"
                    );
                }
            }
        }
    }

    #[test]
    fn the_steps_are_where_their_levels_are() {
        for difference in [false, true] {
            let settings = json!({ "offset_db": 4.0, "difference": difference });
            let (mut bench, id) = with_reference(settings);
            bench.feed(main_rows(1, 32, &[Projection::Stereo]));
            bench.feed(powers(1, 0, 747, &[Projection::Stereo], |_, band| {
                input(band)
            }));
            measured(&mut bench, id, profile(F, Projection::Stereo, other));
            bench.pass(MAIN, Vec::new());
            let (shapes, _) = bench.pass(MAIN, Vec::new());
            let look = crate::widgets::tests::look();
            let path = |line: Line| {
                let stroke = line.stroke(&look);
                shapes.iter().find_map(|shape| match &shape.shape {
                    Shape::Path(path)
                        if path.stroke.width == stroke.width && path.points.len() > 20 =>
                    {
                        Some(path.points.clone())
                    }
                    _ => None,
                })
            };
            let points = path(Line::Input).unwrap();
            assert_eq!(points.len(), 2 * PROFILE_BANDS);
            let level = |band: usize| {
                let apart = input(band) - other(band) - 4.0;
                if difference { apart } else { input(band) }
            };
            // All of them are on one straight scale, whose ends are the range that is set.
            let view = Graph::default();
            let (low, high) = if difference {
                (-12.0, 12.0)
            } else {
                (view.min_db.into(), view.max_db.into())
            };
            let shown = |band: usize| level(band).clamp(low, high);
            let [a, b] = [0, PROFILE_BANDS - 1];
            let scale = f64::from(points[2 * b].y - points[2 * a].y) / (shown(b) - shown(a));
            for band in 0..PROFILE_BANDS {
                let y = f64::from(points[2 * a].y) + (shown(band) - shown(a)) * scale;
                for point in &points[2 * band..2 * band + 2] {
                    assert!(
                        (f64::from(point.y) - y).abs() < 0.05,
                        "{band} {point:?} {y}"
                    );
                }
            }
            // The maximum is above the mean, and in the way of nothing in the difference.
            assert_eq!(path(Line::Max).is_some(), !difference);
        }
    }

    #[test]
    fn bands_without_a_bin_interrupt_the_line_and_are_not_silence() {
        let (mut bench, id) = with_reference(json!({ "difference": false }));
        bench.feed(main_rows(1, 32, &[Projection::Stereo]));
        // One band is silent, which is no level either.
        let level = |_, band| {
            if band == 9 {
                f64::NEG_INFINITY
            } else {
                input(band)
            }
        };
        bench.feed(powers(1, 0, 747, &[Projection::Stereo], level));
        measured(&mut bench, id, profile(192_000, Projection::Stereo, other));
        let count = |line: &dyn Fn(usize) -> Option<f64>| {
            steps(line, |hz| hz as f32, |level| level as f32).len()
        };
        let compared = {
            let mut panels = bench.app.workspace.panels();
            let panel = panels.find(|it| it.id == id).unwrap();
            let feed = bench.feed_lock();
            let scene = super::super::Scene::new(panel, &feed.live, None);
            scene.compared.unwrap()
        };
        assert_eq!(count(&|band| compared.pair(band).input), 2);
        // From the third on, without 50 to 63 Hz.
        assert_eq!(count(&|band| compared.pair(band).reference), 2);
        assert_eq!(compared.pair(0).reference, None);
        assert_eq!(compared.pair(9).difference(), None);
        for (band, expected) in [(0, "reference no data"), (9, "input silent")] {
            put(&mut bench, id, None, Some(centre(band)));
            let shown = all_text(&mut bench, MAIN).join("|");
            assert!(
                shown.contains(expected) && shown.contains("difference unavailable"),
                "{shown}"
            );
        }
        // How well it is known: one bin for the lowest at 48 kHz.
        put(&mut bench, id, None, Some(centre(1)));
        let shown = all_text(&mut bench, MAIN).join("|");
        assert!(shown.contains("reference no data"), "{shown}");
    }

    #[test]
    fn the_input_is_the_mean_of_half_a_minute_before_the_moment_that_is_shown() {
        let (mut bench, id) = with_reference(json!({}));
        bench.feed(main_rows(1, 80, &[Projection::Stereo]));
        // Its power rises, so that every window has another mean.
        let level = |index: u64, band: usize| input(band) - 20.0 + 0.01 * index as f64;
        bench.feed(powers(1, 0, 1872, &[Projection::Stereo], level));
        bench.act(Action::Freeze);
        let expected = |frame: Option<u64>| {
            let half = PROFILE_FFT_SIZE as u64 / 2;
            let (window, hop) = (30 * u64::from(F), PROFILE_HOP as u64);
            let ends = (0..1872).map(|it| (it, 2 * half + it * hop));
            let last = ends
                .clone()
                .rfind(|it| frame.is_none_or(|frame| it.1 <= frame))
                .unwrap()
                .1;
            let inside = ends.filter(|it| it.1 <= last && it.1 - 2 * half + window >= last);
            let powers: Vec<_> = inside
                .map(|it| 10f64.powf(level(it.0, 12) / 10.0))
                .collect();
            assert!(powers.len() <= 700);
            10.0 * (powers.iter().sum::<f64>() / powers.len() as f64).log10()
        };
        for frame in [
            None,
            Some(3_700_000),
            Some(3_000_000),
            Some(2_500_000),
            Some(1_900_000),
        ] {
            put(&mut bench, id, frame, Some(centre(12)));
            let shown = all_text(&mut bench, MAIN);
            let read = shown.iter().find(|it| it.contains("input "));
            let read = read.unwrap_or_else(|| panic!("{frame:?}: {shown:?}"));
            let level = number_after(read, "input");
            assert!(
                (level - expected(frame)).abs() < 0.051,
                "{frame:?} {read} {}",
                expected(frame)
            );
            let feed = bench.feed_lock();
            let signal = feed.live.view();
            let end = frame.map_or(signal.timeline.end(), |frame| frame as f64);
            let past = signal.past(Projection::Stereo, end).unwrap();
            drop(feed);
            assert!((10.0 * past.mean[12].log10() - expected(frame)).abs() < 1e-5);
            assert!(
                past.seconds <= 30.0 && past.seconds > 29.9,
                "{}",
                past.seconds
            );
            // The time is told as in every other panel that looks back.
            let name = &bench
                .spoken
                .iter()
                .find(|it| it.0.starts_with("Spectrum (compare): "))
                .unwrap()
                .0;
            assert!(name.contains("30 s"), "{name}");
            let end = if frame.is_some() {
                "the cursor"
            } else {
                "the freeze"
            };
            let expected = format!("30 s before {end}");
            assert!(name.contains(&expected), "{name}");
            assert!(shown.iter().any(|it| it.contains(&expected)), "{shown:?}");
        }
    }

    #[test]
    fn the_mean_never_reaches_over_a_loss_or_into_another_source() {
        for what in ["loss", "source"] {
            let (mut bench, id) = with_reference(json!({}));
            bench.feed(main_rows(1, 20, &[Projection::Stereo]));
            bench.feed(powers(1, 0, 460, &[Projection::Stereo], |_, _| -10.0));
            let border = 20 * u64::from(F);
            let (epoch, from) = if what == "loss" {
                (1, border + 7000)
            } else {
                (2, 0)
            };
            if what == "source" {
                bench.feed(vec![named("Other", 2, Channels::Stereo)]);
            }
            let later = |bench: &mut Bench, rows_from: u64, count: u64| {
                let mut main = rows(epoch, 0..count * 4 + 12, &[(Projection::Stereo, -20.0)]);
                let mut bands = powers(epoch, from, count, &[Projection::Stereo], |_, _| -40.0);
                for (index, event) in main.iter_mut().enumerate() {
                    if let EngineEvent::Spectrum(row) = event {
                        row.centre.frame += from;
                        row.gap_before = index == 0 && what == "loss";
                    }
                }
                if let EngineEvent::Bands(row) = &mut bands[0] {
                    row.gap_before = what == "loss";
                }
                let from = if rows_from == 0 {
                    0
                } else {
                    4 * rows_from as usize + 12
                };
                bench.feed(main.split_off(from));
                bench.feed(bands.split_off(rows_from as usize));
            };
            // Too few yet: it says so and shows nothing of what was before.
            later(&mut bench, 0, 12);
            put(&mut bench, id, None, Some(centre(12)));
            let shown = all_text(&mut bench, MAIN).join("|");
            assert!(shown.contains("12 of 20 steps"), "{what}: {shown}");
            assert!(!shown.contains("\u{2212}10.0 dB"), "{what}: {shown}");
            later(&mut bench, 12, 60);
            measured(&mut bench, id, profile(F, Projection::Stereo, other));
            let shown = all_text(&mut bench, MAIN).join("|");
            assert!(
                (number_after(&shown, "input") + 40.0).abs() < 0.051,
                "{what}: {shown}"
            );
            // It says how long that is, as it is not half a minute.
            let seconds = (PROFILE_FFT_SIZE + 59 * PROFILE_HOP) as f64 / f64::from(F);
            let name = &bench
                .spoken
                .iter()
                .find(|it| it.0.starts_with("Spectrum (compare): "))
                .unwrap()
                .0;
            let told = format!("last {} s", number(seconds as f32, 1));
            assert!(name.contains(&told), "{what}: {told} {name}");
        }
    }

    #[test]
    fn only_equal_channels_are_compared() {
        let (mut bench, id) = with_reference(json!({ "channel": "side" }));
        bench.feed(main_rows(1, 32, &[Projection::Side]));
        bench.feed(powers(1, 0, 747, &[Projection::Side], |_, band| {
            input(band)
        }));
        measured(&mut bench, id, profile(F, Projection::Stereo, other));
        put(&mut bench, id, None, Some(centre(12)));
        let shown = all_text(&mut bench, MAIN).join("|");
        assert!(
            shown.contains("The reference is of Stereo, but this shows Side"),
            "{shown}"
        );
        assert!(
            shown.contains("input") && !shown.contains("difference "),
            "{shown}"
        );
        // The other channel was not measured for the input at that time.
        bench.act(Action::Channel(ChannelMode::Stereo));
        let shown = all_text(&mut bench, MAIN).join("|");
        assert!(
            shown.contains("Stereo was not compared at this moment"),
            "{shown}"
        );

        // A mono source has one channel, whatever is chosen, and its references too.
        let (mut bench, id) = with_reference(json!({ "channel": "right" }));
        bench.feed(vec![named("Mic", 2, Channels::Mono)]);
        bench.feed(main_rows(2, 32, &[Projection::Stereo]));
        bench.feed(powers(2, 0, 747, &[Projection::Stereo], |_, band| {
            input(band)
        }));
        measured(&mut bench, id, profile(F, Projection::Stereo, other));
        put(&mut bench, id, None, Some(centre(12)));
        let shown = all_text(&mut bench, MAIN).join("|");
        let expected = input(12) - other(12);
        assert!(
            (number_after(&shown, "difference") - expected).abs() < 0.051,
            "{shown}"
        );
    }

    #[test]
    fn a_reference_that_is_missing_is_named_and_another_one_offered() {
        let reference = json!({ "id": "0123456789abcdef", "name": "Old mix" });
        let (mut bench, id) = with_reference(json!({ "reference": reference }));
        bench.feed(main_rows(1, 32, &[Projection::Stereo]));
        bench.feed(powers(1, 0, 747, &[Projection::Stereo], |_, band| {
            input(band)
        }));
        let shown = all_text(&mut bench, MAIN).join("|");
        assert!(
            shown.contains("The reference \u{201c}Old mix\u{201d} is not here"),
            "{shown}"
        );
        click_on(&mut bench, "Choose another");
        let shown = all_text(&mut bench, MAIN).join("|");
        assert!(shown.contains("Analyse a file\u{2026}"), "{shown}");
        // Nothing else happened to the choice.
        assert_eq!(graph(&bench, id).reference.unwrap().name, "Old mix");
    }

    #[test]
    fn a_reference_is_started_stopped_and_cancelled_in_the_panel() {
        let running = |bench: &mut Bench, active_rows: u32| {
            let id = bench
                .feed_lock()
                .live
                .references
                .running
                .as_ref()
                .unwrap()
                .id;
            let state = ProfileState::Running {
                frames: 12 * u64::from(F),
                sample_rate: F,
                total: Some(30 * u64::from(F)),
                rows: 278,
                active_rows,
            };
            bench.feed(vec![EngineEvent::Profile { id, state }]);
            id
        };
        let (mut bench, id) = with_reference(json!({}));
        bench.feed(main_rows(1, 32, &[Projection::Stereo]));
        bench.feed(powers(1, 0, 747, &[Projection::Stereo], |_, band| {
            input(band)
        }));
        let shown = all_text(&mut bench, MAIN).join("|");
        assert!(shown.contains("Compare with a reference"), "{shown}");
        click_on(&mut bench, "Use the next 30 s");
        assert!(bench.feed_lock().live.references.running.is_some());
        let first = running(&mut bench, 19);
        let shown = all_text(&mut bench, MAIN).join("|");
        assert!(shown.contains("12.0 of 30 s"), "{shown}");
        assert!(shown.contains("Signal in 19 of 278 steps"), "{shown}");
        assert!(!shown.contains("Stop and keep"), "{shown}");
        let obstacle = bench.app.obstacle(Action::KeepReference, MAIN);
        assert!(
            obstacle.is_some_and(|why| why.contains("signal")),
            "{obstacle:?}"
        );
        running(&mut bench, 200);
        click_on(&mut bench, "Stop and keep");
        // It waits for the answer of the engine.
        assert!(bench.feed_lock().live.references.running.is_some());
        let state = ProfileState::Done(Box::new(Profile {
            end: ProfileEnd::Stopped,
            ..profile(F, Projection::Stereo, other)
        }));
        bench.feed(vec![EngineEvent::Profile {
            id: first,
            state: state.clone(),
        }]);
        bench.settle();
        assert!(graph(&bench, id).reference.is_some());
        assert!(
            bench.notice().contains("kept once it has a name"),
            "{}",
            bench.notice()
        );
        // Back to no reference in one step, and forward again.
        bench.act(Action::Undo);
        assert_eq!(graph(&bench, id).reference, None);
        assert!(graph(&bench, id).compare);

        click_on(&mut bench, "Use the next 30 s");
        let second = running(&mut bench, 100);
        click_on(&mut bench, "Cancel");
        assert!(bench.feed_lock().live.references.running.is_none());
        // Whatever comes later from it is of no interest.
        bench.feed(vec![EngineEvent::Profile { id: second, state }]);
        bench.settle();
        assert_eq!(graph(&bench, id).reference, None);
        assert_eq!(bench.feed_lock().live.references.all().len(), 1);
        // Also while another one runs.
        click_on(&mut bench, "Use the next 30 s");
        let late = ProfileState::Failed("late".into());
        bench.feed(vec![EngineEvent::Profile {
            id: second,
            state: late,
        }]);
        assert!(bench.feed_lock().live.references.running.is_some());
        // A failure is told where it was asked for.
        let id = bench
            .feed_lock()
            .live
            .references
            .running
            .as_ref()
            .unwrap()
            .id;
        let state = ProfileState::Failed("too little signal: 3 of at least 20".into());
        bench.feed(vec![EngineEvent::Profile { id, state }]);
        let shown = all_text(&mut bench, MAIN).join("|");
        assert!(shown.contains("No reference: too little signal"), "{shown}");
    }

    #[test]
    fn the_arrows_go_from_band_to_band() {
        let (mut bench, id) = with_reference(json!({}));
        bench.feed(main_rows(1, 32, &[Projection::Stereo]));
        bench.feed(powers(1, 0, 747, &[Projection::Stereo], |_, band| {
            input(band)
        }));
        bench.app.workspace.focus(MAIN, id);
        put(&mut bench, id, None, Some(1000.0));
        let start = band_at(1000.0).unwrap();
        for (side, expected) in [
            (Side::Above, start + 1),
            (Side::Above, start + 2),
            (Side::Below, start + 1),
            (Side::Below, start),
        ] {
            bench.act(Action::Cursor(side));
            let hz = bench.app.cursor.unwrap().hz.unwrap();
            assert_eq!(band_at(hz[0]), Some(expected), "{hz:?}");
        }
        (0..40).for_each(|_| bench.act(Action::Cursor(Side::Above)));
        let hz = bench.app.cursor.unwrap().hz.unwrap()[0];
        let view = graph(&bench, id);
        let last = (0..PROFILE_BANDS)
            .rev()
            .find(|it| centre(*it) <= view.max_hz);
        assert_eq!(band_at(hz), last);
    }

    #[test]
    fn it_is_clear_what_is_compared_at_every_size() {
        for headers in [Headers::Shown, Headers::Hover, Headers::Hidden] {
            for theme in [
                crate::settings::ThemeChoice::Dark,
                crate::settings::ThemeChoice::Light,
            ] {
                for difference in [false, true] {
                    for size in [
                        [90.0, 60.0],
                        [140.0, 90.0],
                        [200.0, 120.0],
                        [300.0, 170.0],
                        [420.0, 260.0],
                        [900.0, 500.0],
                    ] {
                        let (mut bench, id) = with_reference(json!({ "difference": difference }));
                        let appearance = &mut bench.app.document.settings.appearance;
                        (appearance.headers, appearance.theme) = (headers, theme);
                        bench.scale = 1.25;
                        bench.feed(main_rows(1, 32, &[Projection::Stereo]));
                        bench.feed(powers(1, 0, 747, &[Projection::Stereo], |_, it| input(it)));
                        measured(&mut bench, id, profile(F, Projection::Stereo, other));
                        bench.app.notice = None;
                        bench.size = Some(vec2(size[0], size[1] + 70.0));
                        let shown = all_text(&mut bench, MAIN).join("|");
                        let told = shown.contains("Unnamed") && shown.contains("Input");
                        assert!(told, "{headers:?} {difference} {size:?}: {shown}");
                        put(&mut bench, id, None, Some(centre(12)));
                        let shown = all_text(&mut bench, MAIN).join("|");
                        assert!(
                            shown.contains("difference"),
                            "{headers:?} {size:?}: {shown}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn bands_are_measured_only_for_a_panel_that_compares() {
        let mut bench = Bench::new("compare-demand");
        bench.arrange(alone(tabs("spectrum")));
        let id = panel(&bench, MAIN, 0);
        let observed = |bench: &Bench| bench.feed_lock().observed().unwrap().clone();
        assert!(observed(&bench).bands.is_empty());
        let before = bench.app.workspace.capture();
        bench.act(Action::Compare);
        assert_eq!(observed(&bench).bands, [Projection::Stereo]);
        assert_eq!(observed(&bench).spectra, [Projection::Stereo]);
        bench.act(Action::Compare);
        assert!(observed(&bench).bands.is_empty());
        assert_eq!(bench.app.workspace.capture(), before);
        bench.act(Action::Compare);
        bench.act(Action::Undo);
        assert!(!graph(&bench, id).compare);

        // What it shows only changes with these.
        let parts = |compare: bool| {
            let view = View::Spectrum(Graph {
                compare,
                ..Graph::default()
            });
            crate::panels::parts(&view, crate::settings::Trigger::Auto)
        };
        use crate::live::Parts;
        assert!(parts(true).overlaps(Parts::BANDS) && parts(true).overlaps(Parts::PROFILE));
        assert!(!parts(true).overlaps(Parts::SPECTRA) && !parts(false).overlaps(Parts::BANDS));

        // Behind another tab it goes on collecting, and asks for no drawing.
        let mut root = compare(json!({}));
        root["tabs"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "kind": "audit" }));
        root["active"] = json!(1);
        bench.arrange(alone(root));
        assert_eq!(observed(&bench).bands, [Projection::Stereo]);
        bench.feed(vec![named("Deck", 1, Channels::Stereo)]);
        bench.feed(main_rows(1, 2, &[Projection::Stereo]));
        bench.rest();
        let changed = {
            let mut feed = bench.feed_lock();
            let mut events = crate::panels::tests::Script(
                powers(1, 0, 30, &[Projection::Stereo], |_, _| -20.0).into(),
            );
            feed.live.drain(&mut events)
        };
        assert_eq!(changed, crate::live::Parts::BANDS);
        assert!(!bench.is_asked(MAIN));
        assert!(
            bench
                .feed_lock()
                .live
                .now()
                .past(Projection::Stereo, 60_000.0)
                .is_ok()
        );
    }

    #[test]
    fn a_frequency_is_marked_in_both_directions() {
        let mut bench = Bench::new("compare-linked");
        bench.ctx.enable_accesskit();
        bench.arrange(alone(split(
            "column",
            tabs("spectrogram"),
            compare(json!({})),
        )));
        bench.feed(vec![named("Deck", 1, Channels::Stereo)]);
        bench.feed(main_rows(1, 32, &[Projection::Stereo]));
        bench.feed(powers(1, 0, 747, &[Projection::Stereo], |_, band| {
            input(band)
        }));
        bench.act(Action::Freeze);
        let ids = [0, 1].map(|index| panel(&bench, MAIN, index));
        put(&mut bench, ids[0], Some(1_400_000), Some(1000.0));
        all_text(&mut bench, MAIN);
        let value = |bench: &Bench, name: &str| {
            let own = bench.spoken.iter().find(|it| it.0.starts_with(name));
            own.unwrap().1.clone()
        };
        assert!(
            value(&bench, "Spectrum (compare): ").starts_with("Cursor 1 kHz"),
            "{:?}",
            bench.spoken
        );
        put(&mut bench, ids[1], None, Some(1000.0));
        all_text(&mut bench, MAIN);
        let own = value(&bench, "Spectrum (compare): ").replace('\u{a0}', " ");
        assert!(
            own.contains("input") && own.contains("Cursor 1 kHz"),
            "{own}"
        );
        assert!(
            value(&bench, "Spectrogram: ").starts_with("Cursor 1 kHz"),
            "{:?}",
            bench.spoken
        );
    }

    #[test]
    #[ignore = "a measurement"]
    fn how_much_a_comparison_costs() {
        for (name, count) in [("a usual graph", 0), ("one comparison", 1), ("four", 4)] {
            let mut bench = Bench::new("compare-cost");
            let one = || compare(json!({}));
            bench.arrange(alone(match count {
                0 => tabs("spectrum"),
                1 => one(),
                _ => split(
                    "column",
                    split("row", one(), one()),
                    split("row", one(), one()),
                ),
            }));
            bench.size = Some(vec2(1920.0, 1080.0));
            bench.feed(vec![named("Deck", 1, Channels::Stereo)]);
            bench.feed(main_rows(1, 80, &[Projection::Stereo]));
            bench.feed(powers(1, 0, 1871, &[Projection::Stereo], |_, band| {
                input(band)
            }));
            for index in 0..count {
                let id = panel(&bench, MAIN, index);
                measured(&mut bench, id, profile(F, Projection::Stereo, other));
            }
            bench.rest();
            let mut times: Vec<_> = (0..300)
                .map(|_| {
                    let start = std::time::Instant::now();
                    let (shapes, _) = bench.pass(MAIN, Vec::new());
                    std::hint::black_box(bench.ctx.tessellate(shapes, 1.0));
                    start.elapsed().as_secs_f64() * 1000.0
                })
                .collect();
            times.sort_by(f64::total_cmp);
            println!(
                "{name}: {:.2} ms, 99 % below {:.2} ms",
                times[150], times[297]
            );
        }
        println!(
            "a row: {} bytes",
            size_of::<BandRow>() + size_of::<(Projection, [f32; 29])>()
        );
    }

    #[test]
    fn a_job_covers_neither_other_comparisons_nor_a_reading() {
        let mut bench = Bench::new("compare-cards");
        bench.arrange(alone(split("row", compare(json!({})), compare(json!({})))));
        bench.feed(vec![named("Deck", 1, Channels::Stereo)]);
        bench.feed(main_rows(1, 32, &[Projection::Stereo]));
        bench.feed(powers(1, 0, 747, &[Projection::Stereo], |_, band| {
            input(band)
        }));
        let ids = [0, 1].map(|index| panel(&bench, MAIN, index));
        let cards = |bench: &mut Bench| {
            let shown = all_text(bench, MAIN);
            shown
                .iter()
                .filter(|it| it.contains("Capturing the reference"))
                .count()
        };
        bench.run(Command::On(ids[1], Action::CaptureReference));
        assert_eq!(cards(&mut bench), 2);
        // The first one has something to show meanwhile.
        bench.act(Action::CancelReference);
        measured(&mut bench, ids[0], profile(F, Projection::Stereo, other));
        bench.run(Command::On(ids[1], Action::CaptureReference));
        assert_eq!(cards(&mut bench), 1);

        for (height, is_read) in [(190.0, false), (700.0, true)] {
            let (mut bench, id) = with_reference(json!({}));
            bench.app.document.settings.appearance.headers = Headers::Hidden;
            bench.feed(main_rows(1, 32, &[Projection::Stereo]));
            bench.feed(powers(1, 0, 747, &[Projection::Stereo], |_, band| {
                input(band)
            }));
            bench.size = Some(vec2(300.0, height));
            put(&mut bench, id, None, Some(centre(12)));
            let shown = all_text(&mut bench, MAIN).join("|");
            assert_eq!(shown.contains("input \u{2212}"), is_read, "{shown}");
            let own = bench
                .spoken
                .iter()
                .find(|it| it.0.starts_with("Spectrum (compare): "));
            assert!(own.unwrap().1.contains("input"), "{own:?}");
        }
    }

    /// Presses a button of a notice and gives a name in the question that follows.
    fn name_by_notice(bench: &mut Bench, name: &str) {
        let button = "Name\u{2026}";
        let (shapes, _) = bench.pass(MAIN, Vec::new());
        let mut places = shapes.iter().filter_map(|shape| match &shape.shape {
            Shape::Text(it) if it.galley.text() == button => Some(it.pos + it.galley.size() / 2.0),
            _ => None,
        });
        // The notice is drawn last.
        let at = places.next_back().expect("a notice with a button");
        let mut events = crate::cursor::tests::click(at);
        for event in events.drain(..) {
            bench.pass(MAIN, vec![event]);
        }
        assert!(bench.app.overlay.is_some(), "it asks for a name");
        bench.app.overlay = None;
        bench.run(Command::NameReference(name.to_owned()));
        assert!(crate::live::wait_until(
            std::time::Duration::from_secs(5),
            || {
                bench.frame();
                bench.app.is_at_rest()
            }
        ));
        bench.settle();
    }

    #[test]
    fn a_ready_reference_is_named_whatever_has_the_focus() {
        for what in ["panel", "window", "saved", "closed", "several"] {
            let mut bench = Bench::new("ready-name");
            let windows = if what == "window" {
                json!([
                    { "number": 1, "root": compare(json!({})) },
                    { "number": 2, "root": compare(json!({})) },
                ])
            } else {
                let two = split("row", compare(json!({})), compare(json!({})));
                json!([{ "number": 1, "root": two }])
            };
            bench.arrange(json!({ "windows": windows }));
            bench.feed(vec![named("Deck", 1, Channels::Stereo)]);
            let left = panel(&bench, MAIN, 0);
            let right = match what {
                "window" => panel(&bench, 2, 0),
                _ => panel(&bench, MAIN, 1),
            };
            measured(&mut bench, left, profile(F, Projection::Stereo, input));
            let first = graph(&bench, left).reference.unwrap().id;
            if what == "saved" {
                name_by_notice(&mut bench, "Old");
            }
            bench.app.notice = None;
            // Started for the right one and finished while the left one is in use.
            let owner = bench.app.owner(right);
            let job = bench.feed_lock().live.references.start(owner, None);
            bench.app.workspace.focus(MAIN, left);
            if what == "closed" {
                bench.app.workspace.close_panel(MAIN, right);
                bench.settle();
            }
            let state = ProfileState::Done(Box::new(profile(F, Projection::Stereo, other)));
            bench.feed(vec![EngineEvent::Profile { id: job, state }]);
            bench.settle();
            if what == "several" {
                // The user goes on to do something else.
                bench.run(Command::On(left, Action::Compare));
            }
            let id_of = |bench: &Bench| {
                let feed = bench.feed_lock();
                let all = feed.live.references.all().iter();
                let new: Vec<_> = all.filter(|it| it.id != first).cloned().collect();
                assert_eq!(new.len(), 1);
                new[0].clone()
            };
            name_by_notice(&mut bench, "New");
            assert_eq!(id_of(&bench).name, "New", "{what}");
            assert!(id_of(&bench).is_saved());
            let old = bench
                .feed_lock()
                .live
                .references
                .find(&first)
                .unwrap()
                .name
                .clone();
            assert_eq!(old, if what == "saved" { "Old" } else { "" }, "{what}");
        }
    }

    #[test]
    fn a_notice_about_a_reference_goes_with_it() {
        for how in ["discarded", "named"] {
            let (mut bench, id) = with_reference(json!({}));
            measured(&mut bench, id, profile(F, Projection::Stereo, other));
            assert!(bench.notice().contains("The reference is ready"));
            let reference = graph(&bench, id).reference.unwrap().id;
            if how == "discarded" {
                bench.run(Command::DeleteReference(reference));
            } else {
                name_by_notice(&mut bench, "Mix");
                assert!(bench.notice().contains("kept as"), "{}", bench.notice());
            }
            assert!(
                !bench.notice().contains("is ready"),
                "{how}: {}",
                bench.notice()
            );
        }
    }

    #[test]
    fn a_band_with_few_bins_says_that_notes_beside_it_reach_into_it() {
        const HINT: &str = "Nearby notes can spill into this band";
        for rate in [F, 192_000] {
            let (mut bench, id) = with_reference(json!({}));
            bench.feed(main_rows(1, 32, &[Projection::Stereo]));
            bench.feed(powers(1, 0, 747, &[Projection::Stereo], |_, band| {
                input(band)
            }));
            measured(&mut bench, id, profile(rate, Projection::Stereo, other));
            for band in 0..PROFILE_BANDS {
                put(&mut bench, id, None, Some(centre(band)));
                let shown = all_text(&mut bench, MAIN).join("|");
                // The window spreads a tone over two bins on each side.
                let bins = [F, rate].map(|rate| band_bins(rate, band).len());
                let is_reached = bins.iter().any(|count| (1..=4).contains(count));
                assert_eq!(shown.contains(HINT), is_reached, "{rate} {band}: {shown}");
                // Its level is told all the same.
                assert!(
                    (number_after(&shown, "input") - input(band)).abs() < 0.051,
                    "{shown}"
                );
            }
        }
    }

    #[test]
    fn the_question_before_deleting_belongs_to_one_reference() {
        let (mut bench, id) = with_reference(json!({}));
        bench.size = Some(vec2(1000.0, 1400.0));
        measured(&mut bench, id, profile(F, Projection::Stereo, input));
        name_by_notice(&mut bench, "First");
        let first = graph(&bench, id).reference.unwrap();
        measured(&mut bench, id, profile(F, Projection::Stereo, other));
        name_by_notice(&mut bench, "Second");
        bench.app.notice = None;
        let second = graph(&bench, id).reference.unwrap();
        bench.run(Command::On(id, Action::PanelOptions));
        let choose = |bench: &mut Bench, reference: &Reference| {
            bench
                .app
                .edit_graph(id, |view| view.reference = Some(reference.clone()));
            all_text(bench, MAIN).join("|")
        };
        choose(&mut bench, &second);
        click_on(&mut bench, "Delete\u{2026}");
        let shown = all_text(&mut bench, MAIN).join("|");
        assert!(
            shown.contains("Delete \u{201c}Second\u{201d} for good?"),
            "{shown}"
        );
        for reference in [&first, &second] {
            let shown = choose(&mut bench, reference);
            assert!(!shown.contains("for good?"), "{}: {shown}", reference.name);
        }
        // Answered, it deletes what it named.
        click_on(&mut bench, "Delete\u{2026}");
        click_on(&mut bench, "Delete");
        assert!(crate::live::wait_until(
            std::time::Duration::from_secs(5),
            || {
                bench.frame();
                bench.app.is_at_rest()
            }
        ));
        let feed = bench.feed_lock();
        let left: Vec<_> = feed
            .live
            .references
            .all()
            .iter()
            .map(|it| &*it.name)
            .collect();
        assert_eq!(left, ["First"]);
    }

    #[test]
    fn a_reference_that_was_deleted_is_not_here() {
        let (mut bench, id) = with_reference(json!({}));
        measured(&mut bench, id, profile(F, Projection::Stereo, other));
        // As it was before it had a name, which a saved layout or a step back still has.
        let unnamed = graph(&bench, id).reference.unwrap();
        assert_eq!(unnamed.name, "");
        name_by_notice(&mut bench, "Mix");
        bench.run(Command::DeleteReference(unnamed.id.clone()));
        assert!(crate::live::wait_until(
            std::time::Duration::from_secs(5),
            || {
                bench.frame();
                bench.app.is_at_rest()
            }
        ));
        bench.settle();
        for reference in [graph(&bench, id).reference.unwrap(), unnamed] {
            bench
                .app
                .edit_graph(id, |view| view.reference = Some(reference));
            let shown = all_text(&mut bench, MAIN).join("|");
            assert!(
                shown.contains("The reference \u{201c}Mix\u{201d} is not here"),
                "{shown}"
            );
        }
        // One that nobody here knows anything about.
        let unknown = Reference {
            id: "0123456789abcdef".to_owned(),
            name: String::new(),
        };
        bench
            .app
            .edit_graph(id, |view| view.reference = Some(unknown));
        let shown = all_text(&mut bench, MAIN).join("|");
        assert!(shown.contains("The reference is not here"), "{shown}");
        assert!(!shown.contains("had no name"), "{shown}");
    }

    #[test]
    fn a_small_panel_keeps_name_time_and_a_way_to_the_actions() {
        // The picture itself, without a header.
        for size in [
            [112.0, 70.0],
            [150.0, 90.0],
            [200.0, 118.0],
            [272.0, 144.0],
            [340.0, 130.0],
        ] {
            for (difference, frozen) in [(false, false), (true, false), (true, true)] {
                let (mut bench, id) = with_reference(json!({ "difference": difference }));
                bench.app.document.settings.appearance.headers = Headers::Hidden;
                bench.feed(main_rows(1, 32, &[Projection::Stereo]));
                bench.feed(powers(1, 0, 747, &[Projection::Stereo], |_, band| {
                    input(band)
                }));
                measured(&mut bench, id, profile(F, Projection::Stereo, other));
                name_by_notice(&mut bench, "Mix");
                bench.app.notice = None;
                if frozen {
                    bench.act(Action::Freeze);
                }
                bench.size = Some(vec2(size[0], size[1] + 74.0));
                bench.pass(MAIN, Vec::new());
                let (shapes, _) = bench.pass(MAIN, Vec::new());
                let told = format!("{size:?} {difference} {frozen}: {:?}", texts(&shapes));
                // Not only in the text, but with all of its letters on screen.
                let whole: String = shapes
                    .iter()
                    .filter_map(|shape| match &shape.shape {
                        Shape::Text(it) if !it.galley.elided => Some(it.galley.text()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("|");
                assert!(whole.contains("\u{201c}Mix\u{201d}"), "{told}");
                assert!(whole.contains("30 s"), "{told}");
                // What is under the pointer does not lie on it.
                put(&mut bench, id, None, Some(centre(12)));
                bench.pass(MAIN, Vec::new());
                let (shapes, _) = bench.pass(MAIN, Vec::new());
                let place = |part: &str| {
                    shapes.iter().find_map(|shape| match &shape.shape {
                        Shape::Text(it) if it.galley.text().contains(part) => {
                            Some(Rect::from_min_size(it.pos, it.galley.size()))
                        }
                        _ => None,
                    })
                };
                if size[1] > 110.0 {
                    let (name, read) =
                        (place("\u{201c}Mix").unwrap(), place("difference").unwrap());
                    assert!(!name.intersects(read), "{name:?} {read:?} {told}");
                }
                bench.app.cursor = None;
                if whole.contains("Its maximum") || whole.contains("Levels") {
                    // There is room for the legend with its switches.
                    assert!(size[0] > 300.0, "{told}");
                    continue;
                }
                // The options have everything that there is no room for.
                let options = bench
                    .spoken
                    .iter()
                    .find(|it| it.0.contains("Options of the comparison"));
                assert!(options.is_some(), "{told}: {:?}", bench.spoken);
                let text = place("\u{201c}Mix").unwrap().center();
                for event in crate::cursor::tests::click(text) {
                    bench.pass(MAIN, vec![event]);
                }
                bench.settle();
                bench.size = Some(vec2(900.0, 1200.0));
                let shown = all_text(&mut bench, MAIN).join("|");
                assert!(shown.contains("Offset of the reference"), "{told}: {shown}");
            }
        }
    }

    #[test]
    fn a_difference_beyond_the_axis_does_not_look_like_its_end() {
        let look = crate::widgets::tests::look();
        // Bands beyond it upwards, downwards, and exactly at both ends.
        let far = [(3, 24.8), (9, -30.0), (10, -12.1), (14, 12.0), (17, -12.0)];
        let apart = |band: usize| far.iter().find(|it| it.0 == band).map_or(1.0, |it| it.1);
        let (mut bench, id) = with_reference(json!({ "difference": true }));
        bench.feed(main_rows(1, 32, &[Projection::Stereo]));
        let level = |_, band: usize| -40.0 + apart(band);
        bench.feed(powers(1, 0, 747, &[Projection::Stereo], level));
        measured(&mut bench, id, profile(F, Projection::Stereo, |_| -40.0));
        bench.pass(MAIN, Vec::new());
        let (shapes, _) = bench.pass(MAIN, Vec::new());
        let marks: Vec<_> = shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                Shape::Path(path) if path.points.len() == 3 && path.fill == look.tokens.accent => {
                    Some(path.points.clone())
                }
                _ => None,
            })
            .collect();
        // The point of each is where the band goes on.
        let is_up: Vec<_> = marks.iter().map(|it| it[0].y < it[1].y).collect();
        assert_eq!(is_up, [true, false, false], "{marks:?}");
        for band in 0..PROFILE_BANDS {
            put(&mut bench, id, None, Some(centre(band)));
            let shown = all_text(&mut bench, MAIN).join("|");
            let is_beyond = apart(band).abs() > 12.05;
            assert_eq!(
                shown.contains("beyond the axis"),
                is_beyond,
                "{band}: {shown}"
            );
        }
        // Both levels have an axis of their own.
        bench.app.edit_graph(id, |view| view.difference = false);
        let shown = all_text(&mut bench, MAIN).join("|");
        assert!(!shown.contains("beyond the axis"), "{shown}");
    }

    #[test]
    fn no_time_is_named_before_anything_was_measured() {
        for size in [None, Some(vec2(200.0, 200.0))] {
            let (mut bench, id) = with_reference(json!({}));
            bench.size = size;
            bench.feed(main_rows(1, 1, &[Projection::Stereo]));
            bench.feed(powers(1, 0, 12, &[Projection::Stereo], |_, band| {
                input(band)
            }));
            measured(&mut bench, id, profile(F, Projection::Stereo, other));
            bench.app.notice = None;
            let mut shown = all_text(&mut bench, MAIN);
            shown.extend(bench.spoken.iter().map(|it| it.0.clone()));
            let shown = shown.join("|");
            assert!(shown.contains("Input, not ready"), "{shown}");
            assert!(shown.contains("input not ready, compared with"), "{shown}");
            assert!(
                !shown.contains("last 30 s") && !shown.contains("mean of"),
                "{shown}"
            );
        }
    }

    #[test]
    fn nothing_lies_on_the_name_in_a_small_panel() {
        for size in [
            [200.0, 118.0],
            [272.0, 144.0],
            [300.0, 170.0],
            [420.0, 230.0],
        ] {
            for what in ["nothing", "running", "failed"] {
                let (mut bench, id) = with_reference(json!({}));
                bench.app.document.settings.appearance.headers = Headers::Hidden;
                bench.feed(main_rows(1, 32, &[Projection::Stereo]));
                bench.feed(powers(1, 0, 747, &[Projection::Stereo], |_, band| {
                    input(band)
                }));
                measured(&mut bench, id, profile(F, Projection::Stereo, other));
                if what == "nothing" {
                    // There is one to choose, which needs a line more.
                    bench.app.edit_graph(id, |view| view.reference = None);
                } else {
                    let owner = bench.app.owner(id);
                    let job = bench.feed_lock().live.references.start(owner, None);
                    if what == "failed" {
                        let state = ProfileState::Failed("too short".into());
                        bench.feed(vec![EngineEvent::Profile { id: job, state }]);
                    }
                }
                bench.app.notice = None;
                bench.size = Some(vec2(size[0], size[1] + 44.0));
                bench.pass(MAIN, Vec::new());
                let (shapes, _) = bench.pass(MAIN, Vec::new());
                let place = |part: &str| {
                    shapes.iter().find_map(|shape| match &shape.shape {
                        Shape::Text(it) if it.galley.text().contains(part) => {
                            let size = it.galley.size();
                            // Centred text begins left of its origin.
                            Some(Rect::from_min_size(
                                it.pos + it.galley.rect.min.to_vec2(),
                                size,
                            ))
                        }
                        _ => None,
                    })
                };
                let title = match what {
                    "nothing" => "Compare with a reference",
                    "running" => "Capturing the reference",
                    _ => "No reference: too short",
                };
                let told = format!("{what} {size:?}: {:?}", texts(&shapes));
                let name = place("Input");
                assert!(what == "nothing" || name.is_some(), "{told}");
                if let (Some(card), Some(name)) = (place(title), name) {
                    // The card has a frame around its text.
                    let card = card.expand2(vec2(10.0, 6.0));
                    assert!(!card.intersects(name), "{card:?} {name:?} {told}");
                } else {
                    assert!(what != "nothing" || place(title).is_some(), "{told}");
                }
            }
        }
    }

    #[test]
    fn a_silent_band_has_neither_a_level_nor_a_difference() {
        // Rounding leaves something like this in a band without any signal.
        let nothing = |band: usize| if band == 12 { -150.0 } else { -40.0 };
        for (silent, offset) in [("reference", 0.0), ("reference", 24.0), ("input", 0.0)] {
            for difference in [false, true] {
                let settings = json!({ "difference": difference, "offset_db": offset });
                let (mut bench, id) = with_reference(settings);
                bench.feed(main_rows(1, 32, &[Projection::Stereo]));
                let is_input = silent == "input";
                let heard = move |_, band| if is_input { nothing(band) } else { -40.0 };
                bench.feed(powers(1, 0, 747, &[Projection::Stereo], heard));
                let stored = move |band| if is_input { -40.0 } else { nothing(band) };
                measured(&mut bench, id, profile(F, Projection::Stereo, stored));
                put(&mut bench, id, None, Some(centre(12)));
                let mut shown = all_text(&mut bench, MAIN);
                shown.extend(bench.spoken.iter().map(|it| it.1.clone()));
                let shown = shown.join("|").replace('\u{a0}', " ");
                assert!(shown.contains(&format!("{silent} silent")), "{shown}");
                assert!(shown.contains("difference unavailable"), "{shown}");
                assert!(!shown.contains('\u{221e}'), "{shown}");
                assert!(!shown.contains("beyond the axis"), "{shown}");
                put(&mut bench, id, None, Some(centre(13)));
                let shown = all_text(&mut bench, MAIN).join("|");
                assert!(!shown.contains("silent"), "{shown}");
            }
        }
        // A quiet one that is moved down is still a number.
        let (mut bench, id) = with_reference(json!({ "offset_db": -24.0 }));
        bench.feed(main_rows(1, 32, &[Projection::Stereo]));
        bench.feed(powers(1, 0, 747, &[Projection::Stereo], |_, _| -40.0));
        measured(
            &mut bench,
            id,
            profile(F, Projection::Stereo, |band| {
                if band == 12 { -110.0 } else { -40.0 }
            }),
        );
        bench.app.notice = None;
        put(&mut bench, id, None, Some(centre(12)));
        let shown = all_text(&mut bench, MAIN).join("|");
        assert!(
            (number_after(&shown, "reference") + 134.0).abs() < 0.051,
            "{shown}"
        );
        assert!(
            (number_after(&shown, "difference") - 94.0).abs() < 0.051,
            "{shown}"
        );
    }
}
