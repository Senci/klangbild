//! Goniometer, correlation and stereo width.

use eframe::egui::{Align2, Id, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui, pos2, vec2};
use klangbild_core::{Reading, StereoFrame, WIDTH_BAND_EDGES};

use super::{PanelCx, meters::shown, notice, pixels};
use crate::{
    cursor::{Cursor, Link, Mark, When},
    layout::PanelId,
    live::Signal,
    render::{PhosphorPaint, Segment},
    settings::{LINE_RANGE, Stereo, ZOOM_RANGE},
    theme::font,
    widgets::{Look, hertz, number, setting, slider, toggle},
};

/// Length of the point history in one frame, in seconds.
const RECORD: f64 = 0.05;
const BANDS: [&str; 6] = ["20", "125", "500", "1k", "4k", "8k"];

/// How far a panel has drawn.
#[derive(Clone, Copy, Default)]
struct Progress {
    frame: u64,
    end: Option<(u64, u64)>,
    size: [f32; 2],
    pass: u64,
    stream: Option<u64>,
    clock: f64,
    /// Until when old light is still visible.
    glows_until: f64,
}

/// Lowest and highest frequency of a width band.
fn band_range(index: usize) -> [f32; 2] {
    let top = WIDTH_BAND_EDGES.get(index + 1).copied().unwrap_or(20_000.0);
    [WIDTH_BAND_EDGES[index], top]
}

/// The newest points are the only ones on screen, and the bands know their frequencies.
pub fn mark(signal: &Signal, cursor: &Cursor) -> Mark {
    let shown = signal.stereo_reading().is_some_and(|frame| {
        let end = signal.moment(frame.end);
        let length = (RECORD * f64::from(signal.sample_rate())) as u64;
        cursor.moment.is_some_and(|moment| {
            let range = end.frame.saturating_sub(length)..=end.frame;
            moment.era == end.era && range.contains(&moment.frame)
        })
    });
    let hz = cursor.hz.and_then(|[low, high]| {
        let centre = (low * high).sqrt();
        let holds = |range: &[f32; 2]| (range[0]..range[1]).contains(&centre);
        (0..BANDS.len()).map(band_range).find(holds)
    });
    Mark {
        pass: None,
        time: match cursor.moment {
            Some(_) if !shown => When::Newest,
            _ => When::Unmarked,
        },
        hz: hz.filter(|_| !signal.is_mono()),
    }
}

pub fn show(ui: &mut Ui, rect: Rect, panel: PanelId, view: &mut Stereo, cx: &mut PanelCx<'_>) {
    let look = cx.look;
    let tokens = look.tokens;
    let area = rect.shrink2(vec2(12.0, 8.0));

    // Readings go below or beside the picture, and disappear before the picture gets too small.
    let beside = area.width() > area.height() * 1.45;
    let correlation = 30.0f32;
    let bands = 74.0;
    let (mut picture, info) = if beside {
        let width = (area.width() - area.height()).clamp(0.0, 220.0);
        let (left, right) = area.split_left_right_at_x(area.right() - width);
        let height = (correlation + 14.0 + bands).min(area.height());
        let info = Rect::from_center_size(right.center(), vec2(right.width() - 16.0, height));
        (left, info)
    } else {
        let spare = area.height() - 110.0;
        let mut height = 0.0;
        if view.correlation && spare > correlation {
            height += correlation;
        }
        if view.bands && spare > height + bands + 40.0 {
            height += bands + 10.0;
        }
        let (top, bottom) = area.split_top_bottom_at_y(area.bottom() - height);
        (top, bottom)
    };
    let side = picture.width().min(picture.height());
    picture = Rect::from_center_size(picture.center(), vec2(side, side));

    let centre = picture.center();
    let reach = side / 2.0 - if side > 130.0 { 12.0 } else { 2.0 };
    if view.grid && reach > 10.0 {
        let line = Stroke::new(1.0, tokens.grid);
        let corners = [
            vec2(0.0, -reach),
            vec2(reach, 0.0),
            vec2(0.0, reach),
            vec2(-reach, 0.0),
        ];
        let points = corners.map(|corner| centre + corner);
        ui.painter().add(Shape::closed_line(
            points.to_vec(),
            Stroke::new(1.0, tokens.hairline),
        ));
        ui.painter().line_segment([points[0], points[2]], line);
        ui.painter().line_segment([points[1], points[3]], line);
        let half = vec2(reach, reach) / 2.0;
        ui.painter()
            .line_segment([centre - half, centre + half], line);
        let half = vec2(half.x, -half.y);
        ui.painter()
            .line_segment([centre - half, centre + half], line);
        if side > 130.0 {
            let offset = reach / 2.0 + 9.0;
            for (x, text) in [(-offset, "L"), (offset, "R")] {
                let at = centre + vec2(x, -offset);
                let color = tokens.text_faint;
                ui.painter()
                    .text(at, Align2::CENTER_CENTER, text, font::small(), color);
            }
            let at = centre + vec2(0.0, -reach - 7.0);
            let color = tokens.text_faint;
            ui.painter()
                .text(at, Align2::CENTER_CENTER, "Mono", font::small(), color);
        }
    }

    let mono = cx.live.seen(cx.link.linked).is_mono();
    if side > 20.0 && !mono {
        phosphor(ui, picture, reach, panel, view, cx);
    }
    if mono && cx.live.seen(cx.link.linked).is_running() {
        let color = tokens.text_faint;
        ui.painter().text(
            centre,
            Align2::CENTER_CENTER,
            "Mono source",
            font::body(),
            color,
        );
    }

    let latest = cx.live.seen(cx.link.linked).stereo_reading().cloned();
    let latest = latest
        .filter(|_| cx.live.seen(cx.link.linked).is_running() || cx.live.holds(cx.link.linked));
    let mut top = info.top();
    let mut said = Vec::new();
    if mono && cx.live.seen(cx.link.linked).is_running() {
        said.push("Mono source".to_owned());
    }
    if info.width() > 90.0 {
        if view.correlation && info.bottom() - top >= correlation - 1.0 {
            let at = Rect::from_min_size(pos2(info.left(), top), vec2(info.width(), correlation));
            let shown = draw_correlation(ui, &look, at, latest.as_ref());
            said.push(format!("Correlation {shown}"));
            top += correlation + 10.0;
        }
        if view.bands && info.bottom() - top >= bands - 1.0 {
            let at = Rect::from_min_size(pos2(info.left(), top), vec2(info.width(), bands));
            let hovered = draw_bands(ui, &look, at, latest.as_ref(), &cx.link);
            said.extend(describe_band(latest.as_ref(), &cx.link));
            if let Some(index) = hovered.filter(|_| latest.is_some()) {
                cx.link.point(panel, None, Some(band_range(index)));
            }
        }
    }
    if !notice(ui, rect, cx) {
        cx.link.caption(ui, &look, rect, Align2::RIGHT_TOP);
        cx.link.reading = Some(said.join(", "));
    }
}

/// The band that is outlined, which is at the cursor.
fn chosen_band(link: &Link) -> Option<usize> {
    (0..BANDS.len()).find(|index| link.mark.hz == Some(band_range(*index)))
}

/// The height of the bar at the cursor, for screen readers.
fn describe_band(frame: Option<&StereoFrame>, link: &Link) -> Option<String> {
    let index = chosen_band(link)?;
    let reading = frame.map(|frame| frame.width[index]).unwrap_or_default();
    let share = shown(reading, |value| number(value * 100.0, 0)).spoken("%");
    let [low, high] = band_range(index).map(hertz);
    Some(match index + 1 < BANDS.len() {
        true => format!("Side energy from {low} to {high}: {share}"),
        false => format!("Side energy from {low}: {share}"),
    })
}

fn phosphor(
    ui: &mut Ui,
    picture: Rect,
    reach: f32,
    panel: PanelId,
    view: &Stereo,
    cx: &mut PanelCx<'_>,
) {
    let id = Id::unique(("goniometer", panel));
    let mut progress: Progress = ui.data(|data| data.get_temp(id)).unwrap_or_default();
    let elapsed = (cx.clock - progress.clock).max(0.0);
    let size = pixels(ui, picture);
    let pass = ui.ctx().cumulative_pass_nr();
    let stream = cx
        .live
        .seen(cx.link.linked)
        .stream
        .as_ref()
        .map(|stream| stream.epoch);
    // After a resize or a time out of sight the light is drawn again from the recent frames. That
    // also brings back a held picture. Light of another source does not linger.
    // Time runs backwards when a panel goes back from the running signal to a frozen one.
    let backwards = cx.clock < progress.clock;
    let restart =
        progress.size != size || pass > progress.pass + 1 || progress.stream != stream || backwards;
    if restart {
        progress = Progress::default();
    }
    (progress.clock, progress.size, progress.pass) = (cx.clock, size, pass);
    progress.stream = stream;

    let scale = size[0] / picture.width();
    let centre = [size[0] / 2.0, size[1] / 2.0];
    // Full scale in one channel reaches the middle of an edge of the diamond.
    let gain = reach * scale / std::f32::consts::SQRT_2 * view.gain;
    // Left is drawn on the left, so the side axis (left minus right) points that way.
    let place = |[side, mid]: [f32; 2]| [centre[0] - side * gain, centre[1] - mid * gain];

    let rate = f64::from(cx.live.seen(cx.link.linked).sample_rate());
    let mut segments = Vec::new();
    let newest = cx
        .live
        .seen(cx.link.linked)
        .stereo
        .back()
        .map(|(_, frame)| frame.end);
    for (number, frame) in &cx.live.seen(cx.link.linked).stereo {
        if *number <= progress.frame {
            continue;
        }
        progress.frame = *number;
        let points = &frame.points;
        // Frames overlap; only the part since the last one adds light.
        let new = match progress.end {
            Some((epoch, end)) if epoch == frame.end.epoch && end <= frame.end.frame => {
                (frame.end.frame - end) as f64 / (RECORD * rate)
            }
            _ => 1.0,
        };
        progress.end = Some((frame.end.epoch, frame.end.frame));
        let count = (points.len() as f64 * new.min(1.0)) as usize;
        let start = points.len().saturating_sub(count + 1);
        let new = &points[start..];
        // Every sample carries the same energy: slow strokes glow, fast ones stay faint.
        // What happened before the newest frame has already faded a little.
        let age = newest
            .filter(|newest| newest.epoch == frame.end.epoch)
            .map_or(0.0, |newest| {
                newest.frame.saturating_sub(frame.end.frame) as f64 / rate
            });
        let faded = (-age / f64::from(view.afterglow)).exp() as f32;
        let energy = 260.0 * faded / points.len().max(1) as f32 * scale;
        segments.extend(new.windows(2).map(|pair| {
            let (from, to) = (place(pair[0]), place(pair[1]));
            let length = (to[0] - from[0]).hypot(to[1] - from[1]);
            Segment {
                from,
                to,
                color: [energy / (length + 4.0 * scale); 4],
            }
        }));
    }
    if !segments.is_empty() {
        progress.glows_until = cx.clock + f64::from(view.afterglow) * 7.0;
    }
    let tokens = cx.look.tokens;
    let paint = PhosphorPaint {
        panel,
        size: size.map(|side| side as u32),
        width: view.width * scale,
        segments,
        fade: if restart {
            0.0
        } else {
            (-elapsed / f64::from(view.afterglow)).exp() as f32
        },
        color: tokens.accent,
        hot: if tokens.dark {
            tokens.text
        } else {
            tokens.accent.lerp_to_gamma(tokens.text, 0.6)
        },
    };
    ui.painter().add(paint.callback(picture));
    if !cx.live.holds(cx.link.linked) && cx.clock < progress.glows_until {
        ui.ctx().request_repaint();
    }
    ui.data_mut(|data| data.insert_temp(id, progress));
}

/// Returns the value as it is on screen.
fn draw_correlation(ui: &Ui, look: &Look, rect: Rect, frame: Option<&StereoFrame>) -> String {
    let tokens = look.tokens;
    let painter = ui.painter();
    let reading = frame.map(|frame| frame.correlation).unwrap_or_default();
    let value = match reading {
        Reading::Valid(value) | Reading::Provisional(value) | Reading::Partial(value) => {
            Some(value)
        }
        _ => None,
    };
    let y = rect.top() + 7.0;
    let text = |at: Pos2, anchor, text: String, color| {
        painter.text(at, anchor, text, font::label(), color);
    };
    let name = "Correlation".to_owned();
    text(
        pos2(rect.left(), y),
        Align2::LEFT_CENTER,
        name,
        tokens.text_muted,
    );
    let (shown, color) = match value {
        Some(value) if value >= 0.005 => (format!("+{value:.2}"), tokens.text),
        Some(value) => (number(value, 2), tokens.text),
        None => ("undefined".to_owned(), tokens.text_faint),
    };
    let at = pos2(rect.right(), y);
    text(at, Align2::RIGHT_CENTER, shown.clone(), color);

    let bar = Rect::from_min_max(
        pos2(rect.left(), rect.top() + 19.0),
        pos2(rect.right(), rect.top() + 22.0),
    );
    painter.rect_filled(bar, 1.5, tokens.control);
    let middle = bar.center().x;
    painter.vline(
        middle,
        bar.y_range().expand(3.0),
        Stroke::new(1.0, tokens.hairline),
    );
    if let Some(value) = value {
        let x = middle + value * bar.width() / 2.0;
        let fill = Rect::from_x_y_ranges(middle.min(x)..=middle.max(x), bar.y_range());
        painter.rect_filled(fill, 1.5, tokens.accent.gamma_multiply(0.55));
        let knob = Rect::from_center_size(pos2(x, bar.center().y), vec2(3.0, 11.0));
        painter.rect_filled(knob, 1.5, tokens.accent);
    }
    shown
}

/// Returns the band under the pointer.
fn draw_bands(
    ui: &Ui,
    look: &Look,
    rect: Rect,
    frame: Option<&StereoFrame>,
    link: &Link,
) -> Option<usize> {
    let tokens = look.tokens;
    let painter = ui.painter();
    let color = tokens.text_muted;
    // Fewer words where there is no room for all of them.
    let names = ["Side energy by band", "Side by band", "Side"];
    let names = names.map(|name| painter.layout_no_wrap(name.to_owned(), font::label(), color));
    if let Some(name) = names.into_iter().find(|it| it.size().x <= rect.width()) {
        let at = rect.left_top() + vec2(0.0, 6.0 - name.size().y / 2.0);
        painter.galley(at, name, color);
    }
    let column = rect.width() / 6.0;
    let bars = Rect::from_min_max(rect.min + vec2(0.0, 18.0), rect.max - vec2(0.0, 14.0));
    for (index, name) in BANDS.iter().enumerate() {
        let left = rect.left() + index as f32 * column;
        let slot = Rect::from_x_y_ranges(left..=left + column - 4.0, bars.y_range());
        painter.rect_filled(slot, 2.0, tokens.control);
        if chosen_band(link) == Some(index) {
            let line = Stroke::new(1.0, tokens.text_muted);
            painter.rect_stroke(slot, 2.0, line, StrokeKind::Outside);
        }
        let reading = frame.map(|frame| frame.width[index]).unwrap_or_default();
        if let Reading::Valid(value) | Reading::Provisional(value) | Reading::Partial(value) =
            reading
        {
            let height = (value * slot.height()).max(1.0);
            let fill = slot.with_min_y(slot.bottom() - height);
            painter.rect_filled(fill, 2.0, tokens.accent.gamma_multiply(0.75));
        }
        if column < 27.0 && index % 2 == 1 {
            // No room for every name.
            continue;
        }
        let at = pos2(left, rect.bottom() - 5.0);
        let text = if index == 5 {
            format!("{name}+")
        } else {
            (*name).to_owned()
        };
        painter.text(
            at,
            Align2::LEFT_CENTER,
            text,
            font::small(),
            tokens.text_faint,
        );
    }
    let response = ui.interact(bars, ui.scope_id().with("bands"), Sense::hover());
    let at = link.pointer(ui, &response)?;
    let index = ((at.x - bars.left()) / column) as usize;
    Some(index.min(BANDS.len() - 1))
}

pub fn options(ui: &mut Ui, look: &Look, view: &mut Stereo) {
    let default = Stereo::default();
    setting(
        ui,
        look,
        "Zoom",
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
        look,
        "Afterglow",
        &mut view.afterglow,
        &default.afterglow,
        |ui, value| {
            slider(ui, value, Stereo::AFTERGLOW, true, |value| {
                format!("{} s", number(value, 2))
            });
        },
    );
    setting(
        ui,
        look,
        "Line width",
        &mut view.width,
        &default.width,
        |ui, value| {
            slider(ui, value, LINE_RANGE, false, |value| number(value, 1));
        },
    );
    for (label, value, default) in [
        ("Grid", &mut view.grid, default.grid),
        ("Correlation", &mut view.correlation, default.correlation),
        ("Side energy by band", &mut view.bands, default.bands),
    ] {
        setting(ui, look, label, value, &default, |ui, value| {
            toggle(ui, look, value, label);
        });
    }
}
