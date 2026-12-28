//! What the panels show, and the options each of them has.

mod audit;
#[cfg(test)]
pub mod bass;
mod colours;
pub mod compare;
mod graph;
mod history;
mod meters;
pub mod scope;
pub mod spectrum;
mod spoken;
mod stereo;
mod temporal;
mod waveform;

use std::{rc::Rc, time::Instant};

use eframe::egui::{self, Align2, Color32, Rect, Sense, Stroke, Theme, Ui, pos2, vec2};
use klangbild_core::{Demand, Projection, ScopeFrame, Stamp, Status};

use crate::{
    action::{Action, Keymap},
    command::Command,
    cursor::{Cursor, Link, Mark, When},
    layout::{LayoutId, Panel, PanelId, Side, View},
    live::{Layer, Live, Parts, Signal},
    local_time::Pass,
    settings::{ChannelMode, Choice as _, Scale, Settings, Trigger},
    theme::font,
    time::{Moment, Part},
    widgets::{Look, choose, elided, number, section, setting, toggle},
};

/// What a panel may read and change while it draws.
pub struct PanelCx<'a> {
    pub live: &'a mut Live,
    pub settings: &'a mut Settings,
    pub look: Look,
    pub theme: Theme,
    pub commands: &'a mut Vec<Command>,
    pub demo: bool,
    /// What the app is connecting to.
    pub target: &'a str,
    /// Whether the panel being drawn is the one in use. Only that one offers a way out when the
    /// source is missing; the others just say so.
    pub in_use: bool,
    /// Whether the header always shows the title of the panel, which names the channel.
    pub titled: bool,
    /// Seconds of display time, standing still while the panel does.
    pub clock: f64,
    /// Text of the path field in the file audit.
    pub audit_path: &'a mut String,
    /// The panel that a dropped file is for. Without one it is audited.
    pub takes_files: Option<PanelId>,
    /// The layout on screen.
    pub layout: LayoutId,
    /// The name of the layout that a reference is being measured for, if that is another one.
    pub job_for: Option<String>,
    pub link: Link,
}

/// What a panel shows in one frame. It is worked out once, before anything is drawn. Title, names,
/// controls, picture, readings and screen readers all take it from here, so they cannot disagree.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Scene {
    pub mark: Mark,
    /// Whether the cursor was set in this panel.
    is_own: bool,
    /// The moment that a spectrum is of.
    spectrum: Option<graph::Shown>,
    /// What a spectrum compares, if it does.
    compared: Option<Rc<compare::Compared>>,
    /// What to call the channel, if it is not the usual one.
    channel: Option<String>,
    /// Whether choosing a channel would change nothing, neither in the picture nor in what comes
    /// next.
    pub has_one_channel: bool,
}

impl Scene {
    pub fn new(panel: &Panel, live: &Live, cursor: Option<&Cursor>) -> Self {
        let signal = live.seen(panel.linked);
        let mark = mark(panel, live, cursor);
        let spectrum = match &panel.view {
            View::Spectrum(view) => Some(graph::Shown::new(view, panel.linked, live, mark)),
            _ => None,
        };
        let kinds = Kinds::of(
            &sources(&panel.view, signal, panel.linked, spectrum.as_ref()),
            signal,
        );
        let channel = match &panel.view {
            View::Spectrogram(view) => kinds.name(|mono| spectrum::name(view, Layer::Stft, mono)),
            view => {
                let channel = view.channel();
                kinds.name(|mono| channel.and_then(|it| it.name(mono)))
            }
        };
        let compared = match (&panel.view, &spectrum) {
            (View::Spectrum(view), Some(shown)) => {
                compare::Compared::new(view, shown, panel.linked, live).map(Rc::new)
            }
            _ => None,
        };
        Self {
            mark,
            compared,
            is_own: cursor.is_some_and(|it| it.panel == panel.id),
            spectrum,
            channel,
            has_one_channel: signal.is_mono() && !kinds.stereo,
        }
    }
}

/// The channel comes first, because a title without enough room loses its end.
pub fn title(panel: &Panel, scene: &Scene) -> String {
    let title = match &panel.view {
        View::Spectrogram(spectrum) if spectrum.scale == Scale::Linear => "Spectrogram (linear)",
        View::Bass(bass) if bass.0.scale == Scale::Linear => "Bass (linear)",
        View::Spectrum(graph) if graph.compare => "Spectrum (compare)",
        view => view.kind().label(),
    };
    let channel = scene.channel.as_ref();
    channel.map_or(title.to_owned(), |name| format!("{name} \u{b7} {title}"))
}

/// Draws a panel into `rect`. The ui may be clipped to less when a header covers the top.
pub fn show(ui: &mut Ui, rect: Rect, panel: &mut Panel, cx: &mut PanelCx<'_>) {
    let id = panel.id;
    // Splits in very small tiles can leave nothing, or less than nothing.
    if !rect.is_finite() || rect.width() < 1.0 || rect.height() < 1.0 {
        return;
    }
    cx.link.reading = None;
    match &mut panel.view {
        View::Spectrogram(view) => spectrum::show(ui, rect, id, view, Layer::Stft, cx),
        View::Mel(view) => spectrum::show(ui, rect, id, view, Layer::Mel, cx),
        View::Bass(view) => spectrum::show(ui, rect, id, &mut view.0, Layer::Bass, cx),
        View::Spectrum(_) => graph::show(ui, rect, panel, cx),
        View::Waveform(view) if temporal::active(cx.live.view(), panel.linked) => {
            temporal::show(ui, rect, id, view, cx)
        }
        View::Waveform(view) => waveform::show(ui, rect, id, view, cx),
        View::Scope(view) => scope::show(ui, rect, id, view, cx),
        View::Stereo(view) => stereo::show(ui, rect, id, view, cx),
        View::Meters(view) => meters::show(ui, rect, view, cx),
        View::Audit => audit::show(ui, rect, cx),
    }
    spoken::tell(ui, panel, cx);
}

/// What a panel shows of the cursor.
pub fn mark(panel: &Panel, live: &Live, cursor: Option<&Cursor>) -> Mark {
    let signal = live.seen(panel.linked);
    let Some(cursor) = cursor.filter(|it| it.reaches(panel.id, panel.linked)) else {
        return Mark::default();
    };
    let cursor = &cursor.seen_from(panel.id);
    match &panel.view {
        View::Spectrogram(view) => spectrum::mark(view, Layer::Stft, signal, panel.linked, cursor),
        View::Mel(view) => spectrum::mark(view, Layer::Mel, signal, panel.linked, cursor),
        View::Bass(view) => spectrum::mark(&view.0, Layer::Bass, signal, panel.linked, cursor),
        View::Spectrum(view) => graph::mark(view, signal, cursor),
        View::Waveform(_) if temporal::active(signal, panel.linked) => {
            temporal::mark(signal, cursor)
        }
        View::Waveform(view) => waveform::mark(view, signal, panel.linked, cursor),
        View::Scope(_) => scope::mark(live.scope_ms, signal, cursor),
        View::Stereo(_) => stereo::mark(signal, cursor),
        View::Meters(_) => meters::mark(signal, cursor),
        // A file has nothing to do with the signal.
        View::Audit => Mark::default(),
    }
}

/// Seconds after which a reading is an old one, and the oscilloscope is said to wait for its trigger.
/// Readings come about 30 times a second otherwise.
const OLD: f64 = 0.25;

fn end_of_trace(frame: &ScopeFrame) -> Stamp {
    Stamp {
        frame: frame.start.frame + frame.samples.len() as u64,
        ..frame.start
    }
}

/// Whether a view has no history, so that it cannot show the moment of the cursor.
pub fn shows_only_newest(view: &View) -> bool {
    matches!(view, View::Scope(_) | View::Stereo(_) | View::Meters(_))
}

/// Where the reading of a view without a history ends. It is always of the newest source.
fn end_of_reading(view: &View, signal: &Signal) -> Option<Stamp> {
    match view {
        View::Scope(_) => signal.scope.as_ref().map(end_of_trace),
        View::Stereo(_) => signal.stereo_reading().map(|frame| frame.end),
        View::Meters(_) => signal.meters.as_ref().map(|meters| meters.end),
        _ => None,
    }
}

/// How many seconds old the reading of a view without a history is, if there is one, and whether it
/// is an old trace that waits for its trigger.
fn age_of_reading(panel: &Panel, live: &Live) -> (Option<f64>, bool) {
    let signal = live.seen(panel.linked);
    let end = end_of_reading(&panel.view, signal);
    let age = end.and_then(|end| signal.timeline.behind(signal.moment(end)));
    // An old trace looks like the present, so it says what it is without being asked.
    let waits = matches!(panel.view, View::Scope(_)) && age.is_some_and(|age| age > OLD);
    (age, waits)
}

/// Of a trace that is so many seconds old.
fn waiting_text(age: f64) -> String {
    format!("waiting for trigger, {} s", number(-age as f32, 1))
}

/// What a panel says about its reading, or about the moment of the cursor if it does not show that.
/// A view without a history tells which moment its reading is from. `told` says that the header
/// calls it held already.
pub fn note(panel: &Panel, live: &Live, scene: &Scene, told: bool) -> Option<String> {
    // It has a history, but no place on screen that would say from when it is.
    if let Some(shown) = &scene.spectrum {
        return shown.note(told);
    }
    let signal = live.seen(panel.linked);
    let held = live.holds(panel.linked);
    let (age, waits) = age_of_reading(panel, live);
    // Any reading beside pictures that look back has to say it as well.
    let looks_back = signal.looks_back();
    match scene.mark.time {
        When::Absent(text) => Some(text.to_owned()),
        // Pointing at an old trace does not make it any younger.
        When::At(_) if !waits && !(looks_back && scene.is_own) => None,
        When::Unmarked if !waits && !looks_back => None,
        _ if held => {
            let age = age?;
            let at = match number(-age as f32, 2) {
                _ if age < 0.005 => "end".to_owned(),
                age => format!("{age} s"),
            };
            Some(match told {
                false => format!("held at {at}"),
                true if at == "end" => "at end".to_owned(),
                true => at,
            })
        }
        _ if waits => age.map(waiting_text),
        // Without a reading there is nothing that could be of any moment, and without a source the
        // last one is not of this one.
        _ => age.filter(|_| signal.is_running()).map(|age| match age {
            ..=OLD => "live".to_owned(),
            _ => format!("{} s", number(-age as f32, 1)),
        }),
    }
}

/// What can be done with a view, by hand or with these keys.
pub fn gestures(view: &View, keymap: &Keymap) -> Vec<(String, &'static str)> {
    let keys = |actions: &[Action]| {
        let texts = actions.iter().map(|action| keymap.text(*action));
        let texts: Vec<_> = texts.filter(|text| !text.is_empty()).collect();
        texts.join("  ")
    };
    let sides = |of: fn(Side) -> Action| keys(&[of(Side::Left), of(Side::Right)]);
    let mut all = Vec::new();
    if view.span().is_some() {
        let wheel = "Less or more time, up to now. In a frozen picture, around the pointer.";
        all.push(("Wheel".to_owned(), wheel));
        let pan = "Look back and forth in a frozen picture, as with a wheel to the side.";
        all.push((sides(Action::Pan), pan));
        all.push((sides(Action::Cursor), "Move the cursor in time."));
    } else if has_cursor(view) {
        all.push((sides(Action::Cursor), "Move the cursor in time."));
    }
    if matches!(
        view,
        View::Spectrogram(_) | View::Mel(_) | View::Bass(_) | View::Spectrum(_)
    ) {
        let frequency = [Side::Above, Side::Below].map(Action::Cursor);
        all.push((keys(&frequency), "Move the cursor in frequency."));
    }
    let freeze = "Freeze or resume all linked panels. Measuring goes on.";
    all.push((keys(&[Action::Freeze]), freeze));
    all.push((
        keys(&[Action::LinkPanel]),
        "Link this panel to the others, or not.",
    ));
    if has_cursor(view) {
        all.push(("Esc".to_owned(), "Hide the cursor until the pointer moves."));
    }
    // Without a key there is still the menu, but nothing to show here.
    all.retain(|(keys, _)| !keys.is_empty());
    all
}

#[derive(Default)]
pub struct CursorStep {
    pub moment: Option<Moment>,
    pub hz: Option<[f32; 2]>,
    pub pass: Option<Pass>,
}

/// Moves the cursor by one step inside a panel, or sets it if it is not there yet. Returns what it
/// points at.
pub fn step(panel: &Panel, live: &Live, cursor: Option<&Cursor>, side: Side) -> Option<CursorStep> {
    let signal = live.seen(panel.linked);
    if matches!(panel.view, View::Waveform(_)) && temporal::active(signal, panel.linked) {
        let cursor = cursor
            .filter(|it| it.reaches(panel.id, panel.linked))
            .map(|it| it.seen_from(panel.id));
        return Some(temporal::step(signal, cursor.as_ref(), side));
    }
    let from = mark(panel, live, cursor);
    match &panel.view {
        View::Spectrogram(view) => Some(spectrum::step(
            view,
            Layer::Stft,
            signal,
            panel.linked,
            from,
            side,
        )),
        View::Mel(view) => Some(spectrum::step(
            view,
            Layer::Mel,
            signal,
            panel.linked,
            from,
            side,
        )),
        View::Bass(view) => Some(spectrum::step(
            &view.0,
            Layer::Bass,
            signal,
            panel.linked,
            from,
            side,
        )),
        View::Spectrum(view) => {
            let own = cursor.filter(|it| it.reaches(panel.id, panel.linked));
            let set = own.and_then(|it| it.seen_from(panel.id).moment);
            Some(graph::step(view, signal, from, set, side))
        }
        View::Waveform(view) => {
            Some((waveform::step(view, signal, panel.linked, from, side), None))
        }
        View::Scope(_) => scope::step(live.scope_ms, signal, from, side),
        _ => None,
    }
    .map(|(moment, hz)| CursorStep {
        moment,
        hz,
        pass: None,
    })
}

/// Whether the keyboard can move the cursor in this view.
pub fn has_cursor(view: &View) -> bool {
    match view {
        View::Spectrogram(_)
        | View::Mel(_)
        | View::Bass(_)
        | View::Spectrum(_)
        | View::Waveform(_)
        | View::Scope(_) => true,
        View::Stereo(_) | View::Meters(_) | View::Audit => false,
    }
}

/// Settings of one panel, for its options menu.
pub fn options(ui: &mut Ui, panel: &mut Panel, cx: &mut PanelCx<'_>) {
    let look = cx.look;
    let id = panel.id;
    let mono = cx.link.scene.has_one_channel;
    let reason = channel_obstacle(&panel.view, mono);
    if let Some(channel) = panel.view.channel_mut() {
        channel_setting(ui, &look, channel, reason);
    }
    match &mut panel.view {
        View::Spectrogram(view) => spectrum::options(ui, id, view, Layer::Stft, cx),
        View::Mel(view) => spectrum::options(ui, id, view, Layer::Mel, cx),
        View::Bass(view) => spectrum::options(ui, id, &mut view.0, Layer::Bass, cx),
        View::Spectrum(view) => graph::options(ui, id, view, cx),
        View::Waveform(view) => waveform::options(ui, id, view, cx),
        View::Scope(view) => scope::options(ui, view, cx),
        View::Stereo(view) => stereo::options(ui, &look, view),
        View::Meters(view) => meters::options(ui, &look, view),
        View::Audit => return,
    }
    let note = "Linked panels share cursor, freeze and time span. An unlinked one keeps running \
                while the others are frozen.";
    section(ui, &look, "Shared time", note);
    let mut linked = panel.linked;
    setting(ui, &look, "Linked", &mut linked, &true, |ui, value| {
        toggle(ui, &look, value, "Linked");
    });
    if panel.linked
        && panel.view.span().is_some()
        && ui.button("Local time and comparison…").clicked()
    {
        cx.commands.push(Command::Action(Action::LocalSettings));
    }
    if linked != panel.linked {
        cx.commands.push(Command::On(id, Action::LinkPanel));
    }
}

/// Explains the colours and marks of a view that has more than one meaning in them. The scale says
/// it all for the others.
pub fn legend(ui: &mut Ui, look: &Look, view: &View) {
    match view {
        View::Spectrum(view) => graph::legend(ui, look, view),
        View::Waveform(_) => waveform::legend(ui, look),
        _ => {}
    }
}

pub fn has_options(view: &View) -> bool {
    !matches!(view, View::Audit)
}

/// Whether the panel moves by itself and needs a frame on every refresh.
pub fn is_animated(panel: &Panel, live: &Live) -> bool {
    let scrolling = live.is_scrolling(panel.linked);
    match panel.view {
        View::Waveform(_) if temporal::active(live.seen(panel.linked), panel.linked) => false,
        View::Spectrogram(_) | View::Mel(_) | View::Bass(_) | View::Waveform(_) => scrolling,
        // The light also has to fade.
        View::Stereo(_) => scrolling && live.seen(panel.linked).stereo_reading().is_some(),
        _ => false,
    }
}

/// Whether a panel looks different if the right edge of the held picture moves. `turned` says that
/// it begins or ends to look back, which even a view without a history tells.
pub fn follows_edge(view: &View, turned: bool) -> bool {
    let has_history = view.span().is_some() || matches!(view, View::Spectrum(_));
    has_history || (turned && shows_only_newest(view))
}

/// The data that a panel draws.
pub fn parts(view: &View, trigger: Trigger) -> Parts {
    match view {
        View::Spectrum(graph) if graph.compare => {
            let mut parts = Parts::BANDS;
            parts |= Parts::PROFILE;
            parts
        }
        View::Spectrogram(_) | View::Mel(_) | View::Spectrum(_) => Parts::SPECTRA,
        View::Bass(_) => Parts::BASS,
        View::Waveform(_) => Parts::WAVE,
        // A trace that waits for its trigger gets older with everything else that arrives.
        View::Scope(_) if trigger == Trigger::Normal => {
            let mut parts = Parts::SCOPE;
            parts |= Parts::METERS;
            parts
        }
        View::Scope(_) => Parts::SCOPE,
        View::Stereo(_) => Parts::STEREO,
        View::Meters(_) => Parts::METERS,
        View::Audit => Parts::AUDIT,
    }
}

/// What the open panels need from the engine together.
pub fn demand<'a>(panels: impl Iterator<Item = &'a Panel>) -> Demand {
    let mut demand = Demand {
        spectra: Vec::new(),
        bass: Vec::new(),
        bands: Vec::new(),
        wave: false,
        attacks: false,
    };
    for panel in panels {
        match &panel.view {
            View::Spectrogram(view) if view.mid_side => {
                demand.spectra.extend([Projection::Mid, Projection::Side]);
            }
            View::Spectrogram(view) | View::Mel(view) => {
                demand.spectra.push(view.channel.projection());
            }
            View::Bass(view) => demand.bass.push(view.0.channel.projection()),
            View::Spectrum(view) => {
                // The curves go on while it compares, so that they have no hole afterwards.
                demand.spectra.push(view.channel.projection());
                if view.compare {
                    demand.bands.push(view.channel.projection());
                }
            }
            // It has all channels, so another choice shows no gap.
            View::Waveform(_) => demand.wave = true,
            // The oscilloscope gets the samples of both channels.
            _ => {}
        }
    }
    for spectra in [&mut demand.spectra, &mut demand.bass, &mut demand.bands] {
        let asked = std::mem::take(spectra);
        let all = Projection::ALL.into_iter();
        *spectra = all.filter(|it| asked.contains(it)).collect();
    }
    demand
}

/// The kinds of sources that a panel shows. It can still be about an earlier source while another one
/// plays, or about several.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Kinds {
    stereo: bool,
    mono: bool,
}

impl Kinds {
    fn of(parts: &[Part<'_>], signal: &Signal) -> Self {
        let mut kinds = Self::default();
        for part in parts {
            kinds.mono |= part.is_mono;
            kinds.stereo |= !part.is_mono;
        }
        // The other views have only the newest readings, and an empty picture waits for some.
        if kinds == Self::default() {
            kinds.mono = signal.is_mono();
            kinds.stereo = !kinds.mono;
        }
        kinds
    }

    /// What to call the channel of all of them, if it is not the usual one. `name` knows it for one
    /// source, which can be mono.
    fn name(self, name: impl Fn(bool) -> Option<&'static str>) -> Option<String> {
        let first = name(!self.stereo)?;
        Some(match (self.stereo, self.mono) {
            (true, true) => format!("{first}, {}", name(true)?),
            _ => first.to_owned(),
        })
    }
}

/// The sources in a view with a history, oldest first.
fn sources<'a>(
    view: &View,
    signal: &'a Signal,
    linked: bool,
    spectrum: Option<&graph::Shown>,
) -> Vec<Part<'a>> {
    match view {
        View::Spectrogram(view) => spectrum::parts(view, Layer::Stft, signal, linked),
        View::Mel(view) => spectrum::parts(view, Layer::Mel, signal, linked),
        View::Bass(view) => spectrum::parts(&view.0, Layer::Bass, signal, linked),
        View::Spectrum(_) => spectrum.map_or_else(Vec::new, |it| it.parts(signal)),
        View::Waveform(_) if temporal::active(signal, linked) => temporal::parts(signal),
        View::Waveform(view) => waveform::parts(view, signal, linked),
        _ => Vec::new(),
    }
}

/// What to add about the sources of the held panels on screen, and whether the format of the one that
/// plays now is worth telling beside it. A name alone holds for all of these panels. Several earlier
/// sources are named in the pictures.
pub fn held_sources(drawn: &[&Panel], live: &Live, cursor: Option<&Cursor>) -> (String, bool) {
    let signal = live.view();
    let goes_on = signal.stream == live.now().stream;
    let (mut earlier, mut in_picture, mut at_end) = (Vec::new(), false, false);
    for panel in drawn.iter().filter(|panel| panel.linked) {
        let scene = Scene::new(panel, live, cursor);
        for part in sources(&panel.view, signal, panel.linked, scene.spectrum.as_ref()) {
            in_picture |= part.is_newest;
            if !part.is_newest && !earlier.contains(&part.name) {
                earlier.push(part.name);
            }
        }
        at_end |= end_of_reading(&panel.view, signal).is_some();
    }
    let newest = (in_picture || at_end).then(|| signal.timeline.newest_source());
    let (only, end) = match (&earlier[..], newest) {
        ([], newest) => (newest.filter(|_| !goes_on), None),
        ([only], newest) if !in_picture => (Some(*only), newest.filter(|name| name != only)),
        (_, newest) => (None, newest.filter(|_| !goes_on || !in_picture)),
    };
    let known = |name: &&str| !name.is_empty();
    let only = only.filter(known).map(|name| format!(": {name}"));
    let end = end.filter(known).map(|name| format!(", end: {name}"));
    let current = goes_on && (in_picture || earlier.is_empty());
    let text = only.unwrap_or_default() + &end.unwrap_or_default();
    (text, current)
}

/// Names the channel in a picture, if it is not the usual one and no header does it. Returns where.
fn name_channel(ui: &Ui, plot: Rect, name: Option<&str>, cx: &PanelCx<'_>) -> Option<Rect> {
    let name = name.filter(|_| !cx.titled)?;
    let at = plot.min + vec2(6.0, 6.0);
    let name = Readout::new(name);
    Some(tag(ui, &cx.look, at, Align2::LEFT_TOP, &name, plot))
}

/// Why channel selection is unavailable for this view.
pub fn channel_obstacle(view: &View, mono: bool) -> Option<&'static str> {
    if view.channel().is_none() {
        Some("Focus a spectrogram or the oscilloscope first")
    } else if matches!(view, View::Spectrogram(view) if view.mid_side) {
        Some("Channel choice resumes when Mid + Side is off.")
    } else if mono {
        Some("This source has only one channel")
    } else {
        None
    }
}

/// The choice of the channel, in the options and in the menu of a panel.
pub fn channel_setting(ui: &mut Ui, look: &Look, channel: &mut ChannelMode, reason: Option<&str>) {
    ui.add_enabled_ui(reason.is_none(), |ui| {
        let default = ChannelMode::Stereo;
        setting(ui, look, "Channel", channel, &default, |ui, value| {
            choose(ui, look, value);
        });
    });
    if let Some(reason) = reason {
        faint(ui, look, reason);
    }
}

/// A line of explanation below a setting.
fn faint(ui: &mut Ui, look: &Look, text: &str) {
    let text = egui::RichText::new(text).font(font::small());
    ui.label(text.color(look.tokens.text_faint));
}

/// Explains why nothing moves and offers a way on. Returns whether it covers the picture.
fn notice(ui: &mut Ui, rect: Rect, cx: &mut PanelCx<'_>) -> bool {
    let signal = cx.live.seen(cx.link.linked);
    let choose = ("Choose a source", Command::Search("source ".to_owned()));
    let output = ("Default output", Command::Action(Action::FollowDefault));
    let demo = ("Demo signal", Command::Action(Action::PlayDemo));
    // Never offers what is already playing.
    let other = if cx.demo { output.clone() } else { demo };
    let (title, links) = match &signal.status {
        // Only the panel in use speaks up, and only if there was no sound at all.
        Status::Running { label, .. } => {
            let silent = !cx.live.holds(cx.link.linked) && signal.is_silent(Instant::now());
            if !silent || signal.was_heard() || !cx.in_use {
                return false;
            }
            (format!("{label} is silent"), vec![choose, other])
        }
        Status::Idle => ("No source".to_owned(), vec![choose, other]),
        Status::Connecting if cx.in_use => (
            format!("Connecting to {}\u{2026}", cx.target),
            vec![choose, other],
        ),
        Status::Connecting => ("Connecting\u{2026}".to_owned(), Vec::new()),
        Status::Lost { label } if cx.in_use => (format!("{label} is gone"), vec![choose, output]),
        Status::Lost { .. } => ("Source is gone".to_owned(), Vec::new()),
        // Files have an engine of their own and a panel that shows its state.
        Status::Auditing { .. } | Status::AuditFailed { .. } => return false,
        Status::Error(message) => (message.clone(), vec![choose, other]),
    };
    let tokens = cx.look.tokens;
    let veil = tokens.panel.gamma_multiply(0.86);
    ui.painter().rect_filled(rect, 0.0, veil);

    let row = 22.0;
    let stacked = rect.width() < 280.0;
    let rows = if stacked { links.len() } else { 1 };
    let height = rows as f32 * row;
    let roomy = cx.in_use && !links.is_empty() && rect.height() > height + 44.0;
    let centre = rect.center();
    let up = if roomy { height / 2.0 } else { 0.0 };
    elided(
        ui.painter(),
        centre - vec2(0.0, up),
        Align2::CENTER_CENTER,
        rect.width() - 24.0,
        &title,
        font::strong(),
        if cx.in_use {
            tokens.text
        } else {
            tokens.text_faint
        },
    );
    cx.link.reading = Some(title);
    if !roomy {
        return true;
    }
    let width = 124.0;
    let top = centre.y - up + 14.0;
    let count = links.len() as f32;
    for (index, (text, command)) in links.into_iter().enumerate() {
        let index = index as f32;
        let offset = if stacked {
            vec2(-width / 2.0, index * row)
        } else {
            vec2((index - count / 2.0) * width, 0.0)
        };
        let at = Rect::from_min_size(pos2(centre.x, top) + offset, vec2(width, row));
        if link(ui, &cx.look, at, text) {
            cx.commands.push(command);
        }
    }
    true
}

fn link(ui: &mut Ui, look: &Look, at: Rect, text: &str) -> bool {
    let tokens = look.tokens;
    let response = ui.interact(at, ui.scope_id().with(text), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, text));
    let color = if response.hovered() || response.has_focus() {
        tokens.text
    } else {
        tokens.accent
    };
    let shown = ui.painter().text(
        at.center(),
        Align2::CENTER_CENTER,
        text,
        font::body(),
        color,
    );
    if response.has_focus() {
        let line = Stroke::new(1.0, tokens.accent);
        ui.painter()
            .hline(shown.x_range(), shown.bottom() + 1.0, line);
    }
    let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
    response.clicked()
}

/// A reading in its parts. A small panel leaves out the right ones, and nobody has to find them in
/// a text again, where the name of a source can look like anything.
#[derive(Clone, Debug, Default, PartialEq)]
struct Readout(Vec<Item>);

#[derive(Clone, Debug, PartialEq)]
struct Item {
    text: String,
    /// The same in fewer letters, for where there is too little room.
    short: Option<String>,
    /// What says more about it, and goes first if there is too little room.
    details: Vec<String>,
    room: Room,
}

/// What an item is worth where there is too little room, the first to go last.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Room {
    /// Always has some.
    Kept,
    Note,
    /// Follows from something else in the reading.
    Derived,
}

impl Readout {
    fn new(text: impl Into<String>) -> Self {
        let mut one = Self::default();
        one.add(text);
        one
    }

    /// Something that always stays, such as a level, a time or a source.
    fn add(&mut self, text: impl Into<String>) {
        self.push(text, Room::Kept);
    }

    fn note(&mut self, text: impl Into<String>) {
        self.push(text, Room::Note);
    }

    fn derived(&mut self, text: impl Into<String>) {
        self.push(text, Room::Derived);
    }

    fn push(&mut self, text: impl Into<String>, room: Room) {
        self.0.push(Item {
            text: text.into(),
            short: None,
            details: Vec::new(),
            room,
        });
    }

    /// Says more about what was added last.
    fn detail(&mut self, text: impl Into<String>) {
        if let Some(last) = self.0.last_mut() {
            last.details.push(text.into());
        }
    }

    /// Gives what was added last a shorter form.
    fn short(&mut self, text: impl Into<String>) {
        if let Some(last) = self.0.last_mut() {
            last.short = Some(text.into());
        }
    }

    fn channel(&mut self, name: Option<&str>) {
        if let Some(name) = name {
            self.note(name);
        }
    }

    fn age(&mut self, age: Option<&history::Age>) {
        if let Some(age) = age {
            self.add(age.text());
        }
    }

    fn join(&self, between: &str, within: &str) -> String {
        let items = self.0.iter().map(|item| {
            let details = item.details.iter().map(String::as_str);
            let texts: Vec<_> = std::iter::once(&item.text[..]).chain(details).collect();
            texts.join(within)
        });
        items.collect::<Vec<_>>().join(between)
    }

    /// For screen readers, which pause at a comma.
    fn spoken(&self) -> String {
        self.join(", ", ", ")
    }

    /// Leaves out what matters least. Returns `false` if everything that is left has to stay.
    fn shorten(&mut self) -> bool {
        if self.0.iter().any(|item| !item.details.is_empty()) {
            self.0.iter_mut().for_each(|item| item.details.clear());
            return true;
        }
        if self.0.iter().any(|item| item.short.is_some()) {
            for item in &mut self.0 {
                if let Some(short) = item.short.take() {
                    item.text = short;
                }
            }
            return true;
        }
        let least = self.0.iter().map(|item| item.room).max();
        let least = least.filter(|room| *room != Room::Kept);
        let at = least.and_then(|room| self.0.iter().position(|item| item.room == room));
        at.map(|at| self.0.remove(at)).is_some()
    }
}

/// Label on the picture itself, readable on any colour. It takes as many lines as it needs, so that
/// nothing of it is cut off: one for each part, then one for each detail, and in the end wherever
/// there is a space, but never between a number and its unit.
///
/// If that is higher than the picture, it says less. What is still too long after that ends with an
/// ellipsis, which can only be the name of a source.
fn tag(
    ui: &Ui,
    look: &Look,
    at: egui::Pos2,
    anchor: Align2,
    readout: &Readout,
    bounds: Rect,
) -> Rect {
    tag_beside(ui, look, at, anchor, readout, bounds, None)
}

/// The same, but it makes way for something that has to stay in sight, if there is room for both.
fn tag_beside(
    ui: &Ui,
    look: &Look,
    at: egui::Pos2,
    anchor: Align2,
    readout: &Readout,
    bounds: Rect,
    other: Option<Rect>,
) -> Rect {
    let room = bounds.size() - vec2(22.0, 16.0);
    let mut readout = readout.clone();
    let mut galley = wrapped(ui, look, &readout, room.x, usize::MAX);
    while galley.size().y > room.y && readout.shorten() {
        galley = wrapped(ui, look, &readout, room.x, usize::MAX);
    }
    if galley.size().y > room.y {
        let line = galley.rows.first().map_or(1.0, |row| row.height());
        let lines = (room.y / line).max(1.0) as usize;
        galley = wrapped(ui, look, &readout, room.x, lines);
    }
    let Some(other) = other else {
        return boxed(ui, look, at, anchor, galley, bounds);
    };
    let beside = bounds.with_min_x(other.right() - 2.0);
    let below = bounds.with_min_y(other.bottom() - 2.0);
    let free = |text: egui::Vec2| {
        [bounds, beside, below].into_iter().find(|bounds| {
            let place = place_box(at, anchor, text, *bounds);
            !place.intersects(other) && bounds.contains_rect(place)
        })
    };
    let mut fits = free(galley.size());
    // Rather say less than cover it, but if that does not help either, say all.
    let mut less = readout;
    while fits.is_none() && less.shorten() {
        let shorter = wrapped(ui, look, &less, room.x, usize::MAX);
        fits = free(shorter.size());
        if fits.is_some() {
            galley = shorter;
        }
    }
    boxed(ui, look, at, anchor, galley, fits.unwrap_or(bounds))
}

fn wrapped(
    ui: &Ui,
    look: &Look,
    readout: &Readout,
    room: f32,
    lines: usize,
) -> std::sync::Arc<egui::Galley> {
    let color = look.tokens.text;
    let ways = [("   ", ", "), ("\n", ", "), ("\n", "\n")];
    let texts = ways.map(|(between, within)| readout.join(between, within));
    for text in &texts {
        let painter = ui.painter();
        let galley = painter.layout_no_wrap(text.clone(), font::label(), color);
        if galley.size().x <= room && galley.rows.len() <= lines {
            return galley;
        }
    }
    let mut last = ' ';
    let joined = texts[2].chars().map(|letter| {
        let is_unit = letter == ' ' && last.is_ascii_digit();
        last = letter;
        if is_unit { '\u{a0}' } else { letter }
    });
    let (text, room) = (joined.collect(), room.max(1.0));
    let mut job = egui::text::LayoutJob::simple(text, font::label(), color, room);
    job.wrap.max_rows = lines;
    ui.painter().layout_job(job)
}

/// Says something in the middle of an area, in several lines if it is narrow.
fn hint(ui: &Ui, look: &Look, area: Rect, text: &str) {
    let color = look.tokens.text;
    let mut job = egui::text::LayoutJob::simple(
        text.to_owned(),
        font::label(),
        color,
        (area.width() - 22.0).max(1.0),
    );
    job.halign = egui::Align::Center;
    let galley = ui.painter().layout_job(job);
    boxed(ui, look, area.center(), Align2::CENTER_CENTER, galley, area);
}

/// Names something in a corner of an area, cut off if there is too little room. Without enough for
/// a few letters it says nothing.
fn label(ui: &Ui, look: &Look, area: Rect, corner: Align2, text: &str) {
    let width = area.width() - 22.0;
    if width < 24.0 || area.height() < 34.0 {
        return;
    }
    let (font, color) = (font::small(), look.tokens.text_muted);
    let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(width);
    let galley = ui.painter().layout_job(job);
    let at = corner.pos_in_rect(&area);
    boxed(ui, look, at, corner, galley, area);
}

/// Where a label with a text of this size goes. It stays inside of the bounds.
fn place_box(at: egui::Pos2, anchor: Align2, text: egui::Vec2, bounds: Rect) -> Rect {
    let rect = anchor.anchor_size(at, text + vec2(14.0, 8.0));
    let push =
        |low: f32, high: f32, min: f32, max: f32| (min - low).max(0.0) - (high - max).max(0.0);
    rect.translate(vec2(
        push(
            rect.left(),
            rect.right(),
            bounds.left() + 4.0,
            bounds.right() - 4.0,
        ),
        push(
            rect.top(),
            rect.bottom(),
            bounds.top() + 4.0,
            bounds.bottom() - 4.0,
        ),
    ))
}

fn boxed(
    ui: &Ui,
    look: &Look,
    at: egui::Pos2,
    anchor: Align2,
    galley: std::sync::Arc<egui::Galley>,
    bounds: Rect,
) -> Rect {
    let tokens = look.tokens;
    let rect = place_box(at, anchor, galley.size(), bounds);
    ui.painter().rect(
        rect,
        5.0,
        tokens.raised.gamma_multiply(0.94),
        Stroke::new(1.0, tokens.hairline),
        egui::StrokeKind::Inside,
    );
    // Centred text begins left of its origin.
    let at = rect.min + vec2(7.0, 4.0) - galley.rect.min.to_vec2();
    ui.painter().galley(at, galley, Color32::PLACEHOLDER);
    rect
}

/// Physical size of a rectangle, matching the viewport egui gives to paint callbacks.
fn pixels(ui: &Ui, rect: Rect) -> [f32; 2] {
    let scale = ui.ctx().pixels_per_point();
    let edge = |points: f32| (points * scale).round();
    [
        (edge(rect.right()) - edge(rect.left())).max(1.0),
        (edge(rect.bottom()) - edge(rect.top())).max(1.0),
    ]
}

/// The physical pixel under a point, counted from the top left of a rectangle as it is drawn. Next
/// to the rectangle it is the nearest one inside.
fn pixel_at(ui: &Ui, rect: Rect, at: egui::Pos2) -> [usize; 2] {
    let scale = ui.ctx().pixels_per_point();
    let [width, height] = pixels(ui, rect);
    let along = |at: f32, from: f32, count: f32| {
        // The pointer came as pixels. Points are rounded, which can put it just before an edge.
        let pixel = (at * scale + 1.0 / 256.0).floor() - (from * scale).round();
        pixel.clamp(0.0, count - 1.0) as usize
    };
    [
        along(at.x, rect.left(), width),
        along(at.y, rect.top(), height),
    ]
}

#[cfg(test)]
pub mod tests {
    use std::collections::VecDeque;

    use eframe::egui::{Context, RawInput, Shape, epaint::ClippedShape};
    use klangbild_core::{
        AuditReport, ChannelMeter, Channels, Command as EngineCommand, Engine, Event, Format,
        Meters, Reading, ScopeFrame, SourceId, StereoFrame,
    };

    use super::*;
    use crate::{
        layout::Kind,
        settings::{Accent, Density, Scale},
        theme::{self, Metrics, Tokens},
        widgets::tests::{assert_reachable, look},
    };

    /// Hands out prepared events.
    pub struct Script(pub VecDeque<Event>);

    impl Engine for Script {
        fn send(&mut self, _: EngineCommand) {}

        fn poll(&mut self) -> Option<Event> {
            self.0.pop_front()
        }
    }

    fn live(channels: usize) -> Live {
        let format = Format {
            sample_rate: 48_000,
            channels: match channels {
                1 => Channels::Mono,
                2 => Channels::Stereo,
                count => Channels::Other(count as u16),
            },
        };
        let meter = |channel: usize| ChannelMeter {
            peak_dbfs: -20.0 + channel as f32,
            max_peak_dbfs: 0.5,
            rail_hits: 43_648,
            longest_rail_run: 5,
            ..Default::default()
        };
        let meters = Meters {
            channels: (0..channels).map(meter).collect(),
            dropped_frames: 5,
            ..Default::default()
        };
        let mut live = Live::new();
        live.drain(&mut Script(VecDeque::from([
            Event::Status(Status::Running {
                label: "Test".to_owned(),
                format,
                source: SourceId("test".to_owned()),
                epoch: 0,
            }),
            Event::Scope(ScopeFrame {
                start: Default::default(),
                sample_rate: 48_000,
                trigger: Some(240.0),
                samples: vec![[0.5, -0.5]; 960].into(),
            }),
            Event::Stereo(StereoFrame {
                end: Default::default(),
                points: vec![[0.1, 0.2]; 64].into(),
                correlation: Reading::Valid(0.5),
                width: [Reading::Valid(0.2); 6],
            }),
            Event::Meters(meters.clone()),
        ])));
        live.audit.report = Some(AuditReport {
            id: Default::default(),
            path: "/music/file.wav".into(),
            format,
            frames: 480_000,
            incomplete: true,
            open_end: false,
            meters,
            bandwidth: Default::default(),
        });
        live
    }

    /// Paints one panel and returns the number of shapes.
    fn paint(ctx: &Context, rect: Rect, view: &View, live: &mut Live, look: Look) -> usize {
        draw(ctx, rect, view, live, look).len()
    }

    /// All texts of one panel in the order of painting.
    fn painted(ctx: &Context, rect: Rect, view: &View, live: &mut Live, look: Look) -> Vec<String> {
        let shapes = draw(ctx, rect, view, live, look);
        let text = |shape: &ClippedShape| match &shape.shape {
            Shape::Text(text) => Some(text.galley.text().to_owned()),
            _ => None,
        };
        shapes.iter().filter_map(text).collect()
    }

    fn draw(
        ctx: &Context,
        rect: Rect,
        view: &View,
        live: &mut Live,
        look: Look,
    ) -> Vec<ClippedShape> {
        let theme = if look.tokens.dark {
            Theme::Dark
        } else {
            Theme::Light
        };
        let mut panel = Panel::new(view.clone());
        let mut settings = Settings::default();
        let output = ctx.run_ui(RawInput::default(), |ui| {
            let mut cx = PanelCx {
                live,
                settings: &mut settings,
                look,
                theme,
                commands: &mut Vec::new(),
                demo: false,
                target: "",
                in_use: true,
                titled: true,
                clock: 0.0,
                audit_path: &mut String::new(),
                takes_files: None,
                layout: Default::default(),
                job_for: None,
                link: Link {
                    linked: panel.linked,
                    ..Link::default()
                },
            };
            show(ui, rect, &mut panel, &mut cx);
        });
        let shapes = output.shapes.clone();
        output.drop_without_applying_deltas();
        shapes
    }

    #[test]
    fn local_comparison_waits_in_the_waveform_at_narrow_sizes() {
        let mut live = live(2);
        live.arm_comparison(crate::local_time::Mode::HitRepeat);
        for width in [95.0, 212.0, 720.0] {
            let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(width, 152.0));
            let texts = painted(
                &Context::default(),
                rect,
                &View::new(Kind::Waveform),
                &mut live,
                look(),
            );
            assert!(
                texts.iter().any(|text| text.contains("Waiting")),
                "{texts:?}"
            );
        }
    }

    #[test]
    fn panel_options_are_reachable_in_a_narrow_window() {
        let mut live = live(2);
        for kind in Kind::ALL {
            let mut panel = Panel::new(View::new(*kind));
            if !has_options(&panel.view) {
                continue;
            }
            for width in [94.0, 130.0, 230.0, 346.0] {
                assert_reachable(kind.label(), width, |ui| {
                    let mut cx = PanelCx {
                        live: &mut live,
                        settings: &mut Settings::default(),
                        look: look(),
                        theme: Theme::Dark,
                        commands: &mut Vec::new(),
                        demo: false,
                        target: "",
                        in_use: true,
                        titled: true,
                        clock: 0.0,
                        audit_path: &mut String::new(),
                        takes_files: None,
                        layout: Default::default(),
                        job_for: None,
                        link: Link::default(),
                    };
                    options(ui, &mut panel, &mut cx);
                });
            }
        }
    }

    #[test]
    fn every_channel_is_drawn_in_a_narrow_panel() {
        let ctx = Context::default();
        theme::install_fonts(&ctx);
        let mut live = live(6);
        for (kind, width) in [
            (Kind::Meters, 180.0),
            (Kind::Audit, 230.0),
            (Kind::Audit, 480.0),
        ] {
            let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(width, 2000.0));
            let texts = painted(&ctx, rect, &View::new(kind), &mut live, look());
            for channel in 1..=6 {
                let name = channel.to_string();
                assert!(
                    texts.contains(&name),
                    "{kind:?} at {width}: {channel} in {texts:?}"
                );
            }
            let first = texts
                .iter()
                .position(|text| text.contains("Highest peak: channel 6"));
            let table = texts.iter().position(|text| text == "6");
            assert!(first.is_some() && first < table, "{kind:?}: {texts:?}");
        }
    }

    #[test]
    fn readings_never_overlap_at_any_width() {
        let ctx = Context::default();
        theme::install_fonts(&ctx);
        let view = View::new(Kind::Meters);
        let readings: [fn(f32) -> Reading<f32>; 4] = [
            |_| Reading::Pending,
            Reading::Valid,
            Reading::Provisional,
            Reading::Partial,
        ];
        let mut faults = Vec::new();
        for reading in readings {
            let mut live = live(2);
            let mut meters = Meters {
                unvalidated: true,
                ..live.now().meters.clone().unwrap()
            };
            meters.loudness.integrated = reading(-23.4);
            meters.loudness.momentary = reading(-10.6);
            meters.loudness.short_term = reading(-38.8);
            for channel in &mut meters.channels {
                channel.true_peak_dbtp = reading(-10.8);
                channel.quiet_rms_dbfs = reading(-68.8);
            }
            live.drain(&mut Script(VecDeque::from([Event::Meters(meters)])));
            for width in 112..460 {
                let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(width as f32, 900.0));
                let mut texts: Vec<(String, Rect)> = Vec::new();
                for shape in draw(&ctx, rect, &view, &mut live, look()) {
                    let Shape::Text(text) = &shape.shape else {
                        continue;
                    };
                    let name = text.galley.text().to_owned();
                    if name.is_empty() {
                        continue;
                    }
                    // Where there is ink; lines of text may be closer than their boxes.
                    let at = text.galley.mesh_bounds.translate(text.pos.to_vec2());
                    if at.right() > rect.right() {
                        faults.push(format!("{width}: {name:?} is cut off"));
                    }
                    for (other, place) in &texts {
                        if at.intersects(*place) {
                            faults.push(format!("{width}: {name:?} covers {other:?}"));
                        }
                    }
                    texts.push((name, at));
                }
                assert!(
                    texts.iter().any(|(name, _)| name.starts_with('S')),
                    "{width}"
                );
            }
        }
        assert!(
            faults.is_empty(),
            "{}: {:?}",
            faults.len(),
            &faults[..faults.len().min(40)]
        );
    }

    #[test]
    fn a_mono_source_has_one_bar() {
        let ctx = Context::default();
        theme::install_fonts(&ctx);
        let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(420.0, 900.0));
        let meters = View::new(Kind::Meters);
        let texts = painted(&ctx, rect, &meters, &mut live(1), look());
        assert_eq!(texts.iter().filter(|text| *text == "M").count(), 1);
    }

    #[test]
    fn a_failed_audit_names_its_file_above_the_previous_result() {
        let ctx = Context::default();
        theme::install_fonts(&ctx);
        let mut live = live(2);
        live.audit.failed = Some(("/music/missing.wav".into(), "not found".to_owned()));
        let rect = Rect::from_min_size(pos2(0.0, 0.0), vec2(420.0, 900.0));
        let texts = painted(&ctx, rect, &View::Audit, &mut live, look());
        let at = |wanted: &str| texts.iter().position(|text| text == wanted);
        let order = [
            "missing.wav was not audited",
            "not found",
            "Try again",
            "Previous result",
            "file.wav",
        ]
        .map(at);
        assert!(
            order.iter().all(Option::is_some) && order.is_sorted(),
            "{texts:?}"
        );

        live.audit.report = None;
        let texts = painted(&ctx, rect, &View::Audit, &mut live, look());
        assert!(
            texts
                .iter()
                .any(|text| text == "missing.wav was not audited")
        );
        assert!(texts.iter().all(|text| text != "Previous result"));
    }

    #[test]
    fn the_name_of_the_width_bands_is_never_cut_off() {
        let ctx = Context::default();
        theme::install_fonts(&ctx);
        let mut live = live(2);
        let view = View::new(Kind::Stereo);
        let mut names = std::collections::HashSet::new();
        for width in 100..500 {
            for height in [240.0, 330.0, 700.0] {
                let rect = Rect::from_min_size(pos2(5.0, 5.0), vec2(width as f32, height));
                for shape in draw(&ctx, rect, &view, &mut live, look()) {
                    let Shape::Text(text) = &shape.shape else {
                        continue;
                    };
                    let name = text.galley.text();
                    if name.starts_with("Side") {
                        names.insert(name.to_owned());
                        let place = text.galley.rect.translate(text.pos.to_vec2());
                        let inside = rect.contains_rect(place) && !text.galley.elided;
                        assert!(inside, "{name}, {width}x{height}");
                    }
                }
            }
        }
        assert!(names.contains("Side energy by band"), "{names:?}");
    }

    #[test]
    fn every_panel_paints_a_bounded_frame_at_any_size() {
        let ctx = Context::default();
        theme::install_fonts(&ctx);
        let mut views: Vec<View> = Kind::ALL.iter().map(|kind| View::new(*kind)).collect();
        let mut linear = crate::settings::Spectrum {
            scale: Scale::Linear,
            grid: true,
            ..Default::default()
        };
        views.push(View::Spectrogram(linear.clone()));
        let mut blended = linear.clone();
        blended.mid_side = true;
        views.push(View::Spectrogram(blended));
        (linear.tilt, linear.contrast) = (3.0, 0.5);
        views.push(View::Spectrogram(linear.clone()));
        linear.seconds = 1.0;
        views.push(View::Mel(linear));

        let sides = [
            -50.0, -1.0, 0.0, 0.5, 1.0, 10.0, 28.0, 45.0, 60.0, 70.0, 85.0, 86.0, 87.0, 90.0,
            100.0, 112.0, 130.0, 160.0, 221.0, 241.0, 250.0, 421.0, 900.0, 3000.0,
        ];
        for theme in [Theme::Dark, Theme::Light] {
            let look = Look {
                tokens: Tokens::new(theme, Accent::Teal),
                metrics: Metrics::new(Density::Comfortable),
            };
            for channels in [1, 2, 6] {
                let mut live = live(channels);
                for view in &views {
                    for width in sides {
                        for height in [-20.0, 0.0, 1.0, 30.0, 90.0, 111.0, 200.0, 700.0] {
                            let rect = Rect::from_min_size(pos2(5.0, 5.0), vec2(width, height));
                            let shapes = paint(&ctx, rect, view, &mut live, look);
                            let kind = view.kind();
                            assert!(shapes < 600, "{kind:?} {width}x{height}: {shapes}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn an_audit_says_that_an_end_is_not_confirmed_without_calling_it_a_fault() {
        let ctx = Context::default();
        let rect = Rect::from_min_size(Default::default(), vec2(500.0, 900.0));
        for (incomplete, open_end) in [(false, false), (false, true), (true, false)] {
            let mut live = live(2);
            let report = live.audit.report.as_mut().unwrap();
            (report.incomplete, report.open_end) = (incomplete, open_end);
            let shown = painted(&ctx, rect, &View::Audit, &mut live, look()).join("|");
            let says = shown.contains("does not say how long it should be");
            assert_eq!(says, open_end, "{shown}");
            assert_eq!(
                shown.contains("could not be decoded"),
                incomplete,
                "{shown}"
            );
        }
    }
}
