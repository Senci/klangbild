//! What screen readers say about a plot, which is nothing but colours to them.
//!
//! Nothing is measured or worked out here. The name of a plot comes from the same functions as its
//! ruler and its header, and its value is what the panel has just drawn.

use eframe::egui::{Role, Ui};

use super::{
    OLD, PanelCx, age_of_reading, graph::Shown, history, scope, spectrum::Price, temporal, title,
    waiting_text,
};
use crate::{
    layout::{Panel, View},
    widgets::{hertz, hertz_apart, number, with_note},
};

/// Whether anybody listens. Nothing has to be put into words otherwise.
pub fn is_heard(ui: &Ui) -> bool {
    let node = ui.ctx().accesskit_node_builder(ui.unique_id(), |_| ());
    node.is_some()
}

/// Names what a panel shows and from when, and tells the reading at the cursor.
pub fn tell(ui: &Ui, panel: &Panel, cx: &PanelCx<'_>) {
    // A file has no plot, only text.
    if panel.view == View::Audit || !is_heard(ui) {
        return;
    }
    let link = &cx.link;
    let signal = cx.live.seen(panel.linked);
    let (time, reading) = match panel.view.span() {
        Some(_)
            if matches!(panel.view, View::Waveform(_))
                && temporal::active(signal, panel.linked) =>
        {
            (
                temporal::describe(signal, cx.live.holds(panel.linked)),
                link.reading.as_ref(),
            )
        }
        // It says why there is no reading, if the moment of the cursor is somewhere else.
        Some(seconds) => (
            history::describe(seconds, cx.live, panel.linked),
            link.reading.as_ref().or(link.note.as_ref()),
        ),
        // The age is in the name already.
        None => {
            let shown = link.scene.spectrum.as_ref();
            let time = shown.map_or_else(|| time_of_reading(panel, cx), Shown::describe);
            (time, link.reading.as_ref())
        }
    };
    // A linked crosshair may mark a frequency without a local tooltip.
    let linked_frequency = match (reading, link.mark.hz) {
        (None, Some([low, high])) if low == high => cursor(&panel.view, low),
        _ => None,
    };
    let reading = reading.map(String::as_str).or(linked_frequency.as_deref());
    let mut name = format!("{}: {time}", title(panel, &link.scene));
    if let View::Bass(_) = panel.view {
        let [price, ..] = Price::of(cx.live.seen(panel.linked)).texts();
        name += &format!(", {price}");
    }
    if let (Some(compared), Some(shown)) = (&link.scene.compared, &link.scene.spectrum) {
        name += &format!(", {}", compared.describe(shown.end_name()));
    }
    let is_main = link.scene.compared.is_none()
        && matches!(
            panel.view,
            View::Spectrogram(_) | View::Mel(_) | View::Spectrum(_)
        );
    let other = signal.other_size(cx.settings.analysis.fft_size);
    if let Some(size) = other.filter(|_| is_main) {
        name += &format!(", FFT size {size}");
    }
    if let Some(tilt) = super::colours::spoken_tilt(&panel.view) {
        name += &format!(", {tilt}");
    }
    if matches!(&panel.view, View::Spectrogram(view) if view.mid_side) {
        name.push_str(". ");
        name.push_str(super::spectrum::MID_SIDE_HELP);
    }
    ui.ctx().accesskit_node_builder(ui.unique_id(), |node| {
        node.set_role(Role::Figure);
        node.set_label(name);
        if let Some(reading) = reading {
            node.set_value(reading);
        }
    });
}

/// Of which moment the reading of a view without a history is.
fn time_of_reading(panel: &Panel, cx: &PanelCx<'_>) -> String {
    let live = &cx.live;
    let signal = live.seen(panel.linked);
    let time = match age_of_reading(panel, live) {
        (None, _) => None,
        (Some(age), _) if live.holds(panel.linked) => {
            Some(format!("frozen {}", history::before_the_end(age as f32)))
        }
        (Some(age), true) => Some(waiting_text(age)),
        (Some(..=OLD), _) if signal.is_running() => Some("now".to_owned()),
        (Some(age), _) if signal.is_running() => Some(history::before_the_end(age as f32)),
        (Some(_), _) => Some("last reading".to_owned()),
    };
    if !matches!(panel.view, View::Scope(_)) {
        return time.unwrap_or_else(|| "no signal yet".to_owned());
    }
    let trigger = scope::trigger_text(signal, cx.settings.analysis.trigger);
    let mut texts = vec![format!("{} ms", number(live.scope_ms, 0))];
    texts.extend(time);
    texts.extend(trigger.map(str::to_lowercase));
    texts.join(", ")
}

/// The frequency of a cursor that is set in another panel, with the digits of the readings here.
fn cursor(view: &View, hz: f32) -> Option<String> {
    let frequency = match view {
        View::Bass(_) => hertz_apart(hz, 0.1),
        View::Spectrogram(_) | View::Mel(_) | View::Spectrum(_) => hertz(hz),
        _ => return None,
    };
    Some(format!("Cursor {}", with_note(frequency, hz)))
}
