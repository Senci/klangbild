//! What screen readers say about a plot, which is nothing but colours to them.

use eframe::egui::{Role, Ui};
use klangbild_core::Reading;

use super::{PanelCx, end_of_reading, sources, title};
use crate::{
    layout::{Panel, View},
    live::Live,
    settings::ChannelMode,
    widgets::number,
};

/// Names what a panel shows and from when, and tells the reading at the cursor.
pub fn tell(ui: &Ui, panel: &Panel, cx: &PanelCx<'_>) {
    // A file has no plot, only text.
    if panel.view == View::Audit {
        return;
    }
    let id = ui.unique_id();
    // Nothing is put into words if nobody listens.
    if ui.ctx().accesskit_node_builder(id, |_| ()).is_none() {
        return;
    }
    let name = format!("{}: {}", title(panel, cx.live), period(panel, cx));
    let link = &cx.link;
    let reading = link.reading.as_ref().or(link.note.as_ref()).cloned();
    let reading = match &panel.view {
        View::Stereo(_) | View::Meters(_) => newest(&panel.view, cx.live, link.linked),
        _ => reading,
    };
    ui.ctx().accesskit_node_builder(id, |node| {
        node.set_role(Role::Figure);
        node.set_label(name);
        if let Some(reading) = reading {
            // They pause at a comma.
            node.set_value(reading.replace("   ", ", ").replace('\n', ", "));
        }
    });
}

/// How much time a panel shows, up to when, and of which earlier sources.
fn period(panel: &Panel, cx: &PanelCx<'_>) -> String {
    let live = &cx.live;
    let signal = live.seen(panel.linked);
    let held = live.holds(panel.linked);
    let before = |seconds: f64| match seconds {
        ..0.005 => "the end".to_owned(),
        _ => format!("{} s before the end", number(seconds as f32, 2)),
    };
    if let Some(seconds) = panel.view.span() {
        let back = live.newest_edge(panel.linked) - signal.edge;
        let back = back / f64::from(signal.sample_rate());
        let until = match held {
            true => format!("{}, frozen", before(back)),
            false if signal.is_running() => "now".to_owned(),
            false => "the end".to_owned(),
        };
        let digits = usize::from(seconds.fract() != 0.0);
        let mut text = format!("{} s up to {until}", number(seconds, digits));
        for part in sources(&panel.view, signal) {
            if !part.is_newest && !part.name.is_empty() {
                text += &format!(", from {}", part.name);
            }
        }
        return text;
    }
    let end = end_of_reading(&panel.view, signal);
    let age = end.and_then(|end| signal.timeline.behind(signal.moment(end)));
    let when = match age {
        None => "no signal yet".to_owned(),
        Some(age) if held && age >= 0.005 => format!("frozen {}", before(age)),
        Some(_) if held => "frozen at the end".to_owned(),
        Some(_) if signal.is_running() => "now".to_owned(),
        Some(_) => "last reading".to_owned(),
    };
    match panel.view {
        View::Scope(_) => format!("{} ms, {when}", number(live.scope_ms, 0)),
        _ => when,
    }
}

/// The readings of a view that has no cursor of its own.
fn newest(view: &View, live: &Live, linked: bool) -> Option<String> {
    let signal = live.seen(linked);
    let say = |reading: Reading<f32>, digits: usize, unit: &str| match reading {
        Reading::Pending => "not enough signal yet".to_owned(),
        Reading::Unavailable => "undefined".to_owned(),
        Reading::Valid(value) => format!("{}{unit}", number(value, digits)),
        Reading::Provisional(value) => format!("about {}{unit}", number(value, digits)),
        Reading::Partial(value) => {
            format!("{}{unit}, some samples missing", number(value, digits))
        }
    };
    if let View::Stereo(_) = view {
        let frame = signal.stereo_reading()?;
        return Some(format!("Correlation {}", say(frame.correlation, 2, "")));
    }
    let meters = signal.meters.as_ref()?;
    let mut parts = Vec::new();
    for (index, channel) in meters.channels.iter().enumerate() {
        let name = match (index, meters.channels.len()) {
            (_, 1) => "Mono".to_owned(),
            (0, 2) => ChannelMode::Left.name(false).unwrap_or_default().to_owned(),
            (_, 2) => ChannelMode::Right
                .name(false)
                .unwrap_or_default()
                .to_owned(),
            _ => format!("Channel {}", index + 1),
        };
        let level = number(channel.peak_dbfs, 1);
        let highest = number(channel.max_peak_dbfs, 1);
        parts.push(format!("{name}: peak {level} dBFS, highest {highest} dBFS"));
    }
    let loudness = meters.loudness.integrated;
    parts.push(format!(
        "Integrated loudness: {}",
        say(loudness, 1, " LUFS")
    ));
    Some(parts.join(", "))
}
