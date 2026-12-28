//! How the levels of a picture become colours, and what a panel says about that: contrast and tilt
//! change what can be seen, but never a level that is read.

use eframe::egui::{Align2, Mesh, Rect, Shape, Ui, pos2, vec2};

use super::{PanelCx, boxed, faint};
use crate::{
    axis::{FrequencyAxis, round_values},
    layout::View,
    render::mid_side_colour,
    settings::{CONTRAST_RANGE, LEVELS, Palette, Spectrum, TILT_RANGE},
    theme::{self, font},
    widgets::{Look, number, setting, slider},
};

/// Says that the brightness is not only the level, below the name of the channel if there is one.
/// It gets shorter in a small picture, but never goes away. Returns where it is.
pub fn tell_tilt(
    ui: &Ui,
    plot: Rect,
    view: &Spectrum,
    named: Option<Rect>,
    cx: &PanelCx<'_>,
) -> Option<Rect> {
    if view.tilt == 0.0 {
        return None;
    }
    let tilt = signed(view.tilt);
    let texts = [
        format!("Tilt {tilt} dB/oct"),
        format!("Tilt {tilt}"),
        "Tilt".to_owned(),
    ];
    // The rest of the width belongs to what is said about the cursor.
    let room = plot.width() * 0.4 - 18.0;
    let color = cx.look.tokens.text_muted;
    let mut galleys = texts
        .into_iter()
        .map(|text| ui.painter().layout_no_wrap(text, font::small(), color));
    let last = |galley: &std::sync::Arc<eframe::egui::Galley>| galley.text() == "Tilt";
    let galley = galleys.find(|it| it.size().x <= room || last(it));
    // A header that comes up covers nothing of it.
    let top = named.map_or(plot.top().max(cx.link.clear), |it| it.bottom() - 2.0);
    let at = pos2(plot.left(), top) + vec2(6.0, 6.0);
    galley.map(|galley| boxed(ui, &cx.look, at, Align2::LEFT_TOP, galley, plot))
}

/// How much louder or quieter than it is a level is coloured.
pub fn shift_text(raised: f32) -> String {
    format!("colour {} dB", signed(raised))
}

/// The same for screen readers, about the whole picture.
pub fn spoken_tilt(view: &View) -> Option<String> {
    let (View::Spectrogram(view) | View::Mel(view) | View::Bass(crate::settings::Bass(view))) =
        view
    else {
        return None;
    };
    let tilt = signed(view.tilt);
    (view.tilt != 0.0).then(|| format!("colours tilted by {tilt} dB per octave"))
}

/// The frequency that the scale of the colours is about: the one of the cursor, or else 1 kHz or the
/// nearest one that there is.
pub fn usual_hz(axis: FrequencyAxis, hz: Option<f32>) -> f32 {
    hz.unwrap_or_else(|| 1000_f32.clamp(axis.hz(0.0), axis.hz(1.0)))
}

/// Which level has which colour, beside the picture. With a tilt that is different for each
/// frequency, so it says for which one it is. Without a palette the colours are those of the blend.
pub fn level_scale(
    ui: &Ui,
    plot: Rect,
    view: &Spectrum,
    palette: Option<Palette>,
    hz: f32,
    cx: &PanelCx<'_>,
) {
    let color = cx.look.tokens.text_faint;
    let bar = Rect::from_min_max(
        pos2(plot.right() + 9.0, plot.top()),
        pos2(plot.right() + 13.0, plot.bottom()),
    );
    if let Some(palette) = palette {
        let strip = curved_gradient(bar, palette, cx.theme, true, view.contrast);
        ui.painter().add(strip);
    } else {
        // Neutral hue: this scale describes brightness, not the Mid/Side balance.
        for index in 0..32 {
            let t = view.brightness(index as f32 / 31.0);
            let colour = mid_side_colour(0.5, t, cx.theme == eframe::egui::Theme::Light);
            let colour = eframe::egui::Color32::from_rgb(
                (colour[0] * 255.0) as u8,
                (colour[1] * 255.0) as u8,
                (colour[2] * 255.0) as u8,
            );
            let part = Rect::from_min_max(
                pos2(
                    bar.left(),
                    bar.bottom() - (index + 1) as f32 * bar.height() / 32.0,
                ),
                pos2(
                    bar.right(),
                    bar.bottom() - index as f32 * bar.height() / 32.0,
                ),
            );
            ui.painter().rect_filled(part, 0.0, colour);
        }
    }
    let raised = view.raised(hz);
    let (low, high) = (view.min_db - raised, view.max_db - raised);
    // Whole numbers, because there is no room for others.
    let spacing = (plot.height() / (high - low)).max(34.0);
    let levels = round_values(low, high, plot.height(), spacing);
    let decimals = levels.decimals();
    if high < LEVELS[0] {
        // Even the lowest level that is measured has the brightest colour, which is beside this.
        let at = pos2(bar.right() + 6.0, plot.top());
        let text = format!("all\nfrom\n{}", number(LEVELS[0], 0));
        ui.painter()
            .text(at, Align2::LEFT_TOP, text, font::small(), color);
    }
    // Lower ones are never measured.
    for level in levels.values.into_iter().filter(|it| *it >= LEVELS[0]) {
        let y = plot.bottom() - (level - low) / (high - low) * plot.height();
        let y = y.clamp(plot.top() + 5.0, plot.bottom() - 5.0);
        let at = pos2(bar.right() + 6.0, y);
        let text = number(level, decimals);
        ui.painter()
            .text(at, Align2::LEFT_CENTER, text, font::small(), color);
    }
    if view.tilt != 0.0 {
        // Below the numbers that it belongs to, and with its unit, because the time is beside it.
        let at = pos2(plot.right() + 46.0, plot.bottom() + 11.0);
        ui.painter()
            .text(at, Align2::RIGHT_CENTER, about(hz), font::small(), color);
    }
}

/// A frequency in few letters. A tilt differs by less than 0.2 dB between two of them.
fn about(hz: f32) -> String {
    match hz {
        ..999.5 => format!("{} Hz", number(hz, 0)),
        ..9950.0 => {
            let text = number(hz / 1000.0, 1);
            format!("{} kHz", text.trim_end_matches(".0"))
        }
        _ => format!("{} kHz", number(hz / 1000.0, 0)),
    }
}

/// The palette as a strip, loud at the top or at the right.
pub fn gradient(rect: Rect, palette: Palette, theme: eframe::egui::Theme, vertical: bool) -> Shape {
    curved_gradient(rect, palette, theme, vertical, 1.0)
}

/// The same with the colours where a contrast puts them.
fn curved_gradient(
    rect: Rect,
    palette: Palette,
    theme: eframe::egui::Theme,
    vertical: bool,
    contrast: f32,
) -> Shape {
    let lut = theme::lut(palette, theme);
    let mut mesh = Mesh::default();
    let steps = 32;
    for index in 0..=steps {
        let t = index as f32 / steps as f32;
        let color = lut[(t * 255.0) as usize];
        // Even steps of the colour, so that it is right between them as well.
        let t = if contrast == 1.0 {
            t
        } else {
            t.powf(1.0 / contrast)
        };
        if vertical {
            let y = rect.bottom() - t * rect.height();
            mesh.colored_vertex(pos2(rect.left(), y), color);
            mesh.colored_vertex(pos2(rect.right(), y), color);
        } else {
            let x = rect.left() + t * rect.width();
            mesh.colored_vertex(pos2(x, rect.top()), color);
            mesh.colored_vertex(pos2(x, rect.bottom()), color);
        }
        if index > 0 {
            let base = 2 * index - 2;
            mesh.add_triangle(base, base + 1, base + 2);
            mesh.add_triangle(base + 1, base + 2, base + 3);
        }
    }
    Shape::mesh(mesh)
}

/// What makes more or less of a picture visible, without another level in it.
pub fn settings(ui: &mut Ui, look: &Look, view: &mut Spectrum, default: &Spectrum) {
    let (value, usual) = (&mut view.contrast, &default.contrast);
    setting(ui, look, "Contrast", value, usual, |ui, value| {
        slider(ui, value, CONTRAST_RANGE, true, |value| number(value, 2));
    });
    let (value, usual) = (&mut view.tilt, &default.tilt);
    setting(ui, look, "Tilt per octave", value, usual, |ui, value| {
        slider(ui, value, TILT_RANGE, false, |value| {
            format!("{} dB", signed(value))
        });
    });
    faint(
        ui,
        look,
        "Less contrast shows more of the quiet sound. Positive tilt lifts colours above 1 kHz and \
         lowers those below, negative tilt does the reverse. Only the colours change, never the \
         levels you read.",
    );
}

/// A number of dB with its sign, as short as it can be.
fn signed(value: f32) -> String {
    let text = number(value, if value.abs() < 0.1 { 2 } else { 1 });
    let text = if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.')
    } else {
        &text
    };
    let sign = if value > 0.0 && text != "0" { "+" } else { "" };
    format!("{sign}{text}")
}

#[cfg(test)]
mod tests {
    use eframe::egui::{Event, Key, Theme, epaint::ClippedShape};
    use klangbild_core::{Channels, Projection};
    use serde_json::{Value, json};

    use super::*;
    use crate::{
        action::Action,
        app::tests::Bench,
        command::Command,
        cursor::tests::{at, heard, lines, named, panel, placed, plot, press, rows, split, texts},
        layout::MAIN,
        settings::Headers,
        theme::lut,
    };

    const KINDS: [(&str, &str); 4] = [
        ("spectrogram", "Spectrogram"),
        ("mel", "Mel"),
        ("bass", "Bass"),
        ("blend", "Mid + Side \u{b7} Spectrogram"),
    ];

    fn panel_of(kind: &str, tilt: f32, contrast: f32) -> Value {
        let mut settings = json!({ "tilt": tilt, "contrast": contrast, "min_db": -80.0 });
        let kind = if kind == "blend" {
            settings["mid_side"] = json!(true);
            "spectrogram"
        } else {
            kind
        };
        json!({ "tabs": [{ "kind": kind, "settings": settings }], "active": 0 })
    }

    fn bench(name: &str, root: Value) -> Bench {
        use Projection::{Mid, Side, Stereo};
        let mut bench = Bench::new(&format!("colours-{name}"));
        bench.arrange(json!({ "windows": [{ "number": 1, "root": root }] }));
        bench.feed(vec![named("Deck", 1, Channels::Stereo)]);
        bench.feed(rows(
            1,
            0..600,
            &[(Stereo, -30.0), (Mid, -33.0), (Side, -33.0)],
        ));
        bench.feed(crate::panels::bass::bass(1, 0..146, &[(Stereo, -30.0)]));
        settle(&mut bench);
        bench.app.notice = None;
        bench
    }

    fn settle(bench: &mut Bench) {
        for _ in 0..80 {
            bench.pass(MAIN, Vec::new());
        }
    }

    fn frame(bench: &mut Bench) -> Vec<ClippedShape> {
        bench.pass(MAIN, Vec::new());
        bench.pass(MAIN, Vec::new()).0
    }

    fn is_badge(text: &&str) -> bool {
        text.starts_with("Tilt") && *text != "Tilt per octave"
    }

    #[test]
    fn a_tilt_is_told_at_every_size_and_nothing_else_is_covered_by_it() {
        for (kind, _) in KINDS {
            for headers in [Headers::Shown, Headers::Hover, Headers::Hidden] {
                for tilt in [0.0, 3.0, -1.5] {
                    let mut bench = bench("told", panel_of(kind, tilt, 1.0));
                    bench.app.document.settings.appearance.headers = headers;
                    for size in [
                        [180.0, 96.0],
                        [260.0, 160.0],
                        [320.0, 180.0],
                        [640.0, 480.0],
                        [1440.0, 900.0],
                        [96.0, 300.0],
                        [60.0, 300.0],
                    ] {
                        bench.size = Some(size.into());
                        let shapes = frame(&mut bench);
                        let what = format!("{kind} {headers:?} {tilt} {size:?}");
                        let shown = texts(&shapes);
                        let badges: Vec<_> = shown.iter().copied().filter(is_badge).collect();
                        if tilt == 0.0 {
                            assert!(badges.is_empty(), "{what}: {shown:?}");
                            continue;
                        }
                        let [badge] = badges[..] else {
                            panic!("{what}: {shown:?}")
                        };
                        if size[0] >= 180.0 {
                            assert!(badge.contains(&signed(tilt)), "{what}: {badge}");
                        }
                        let area = plot(&shapes, 0);
                        let place = placed(&shapes, badge)[0];
                        assert!(area.contains_rect(place), "{what}: {place:?} in {area:?}");
                        // The name of the channel is at the same corner.
                        for name in ["Mid + Side", "Mono"] {
                            for other in placed(&shapes, name) {
                                assert!(!other.intersects(place), "{what}: {name}");
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn a_header_that_comes_up_does_not_cover_what_is_said_about_the_tilt() {
        let mut bench = bench("header", panel_of("spectrogram", 3.0, 1.0));
        bench.app.document.settings.appearance.headers = Headers::Hover;
        bench.size = Some([320.0, 180.0].into());
        let area = plot(&frame(&mut bench), 0);
        bench.pass(MAIN, vec![Event::PointerMoved(at(area, 0.9, 0.05))]);
        for _ in 0..20 {
            bench.pass(MAIN, Vec::new());
        }
        let shapes = frame(&mut bench);
        let title = placed(&shapes, "Spectrogram");
        assert!(
            !title.is_empty(),
            "the header is there: {:?}",
            texts(&shapes)
        );
        let badge = texts(&shapes)
            .into_iter()
            .find(is_badge)
            .unwrap()
            .to_owned();
        let badge = placed(&shapes, &badge)[0];
        assert!(badge.top() > title[0].bottom(), "{badge:?} {title:?}");
    }

    /// The levels beside a picture with their height, from 0 to 1.
    fn scale(shapes: &[ClippedShape], area: Rect) -> Vec<(f32, f32)> {
        let right = |shape: &&ClippedShape| match &shape.shape {
            Shape::Text(text) => {
                let place = text.galley.rect.translate(text.pos.to_vec2());
                place.left() > area.right() && place.center().y <= area.bottom()
            }
            _ => false,
        };
        let labels = shapes.iter().filter(right).filter_map(|shape| {
            let Shape::Text(text) = &shape.shape else {
                return None;
            };
            let y = text.galley.rect.translate(text.pos.to_vec2()).center().y;
            let level = text.galley.text().replace('\u{2212}', "-").parse().ok()?;
            Some((level, (area.bottom() - y) / area.height()))
        });
        labels.collect()
    }

    /// The colour of the strip beside a picture at a height.
    fn strip_colour(shapes: &[ClippedShape], area: Rect, height: f32) -> [f32; 3] {
        let strips = shapes.iter().filter_map(|shape| match &shape.shape {
            Shape::Mesh(mesh) if mesh.calc_bounds().left() > area.right() => Some(mesh),
            _ => None,
        });
        let mesh = strips.into_iter().next().expect("a strip");
        let y = area.bottom() - height * area.height();
        let ends = mesh.vertices.chunks(2).map(|it| it[0]).collect::<Vec<_>>();
        let pair = ends
            .windows(2)
            .find(|it| it[1].pos.y <= y && y <= it[0].pos.y);
        let [a, b] = pair.expect("inside")[..] else {
            unreachable!()
        };
        let part = (a.pos.y - y) / (a.pos.y - b.pos.y).max(1e-6);
        let (a, b) = (a.color.to_array(), b.color.to_array());
        std::array::from_fn(|it| f32::from(a[it]) * (1.0 - part) + f32::from(b[it]) * part)
    }

    #[test]
    fn the_scale_is_right_for_the_frequency_of_the_cursor() {
        for (kind, _) in KINDS {
            for (tilt, contrast) in [(0.0, 1.0), (3.0, 1.0), (-3.0, 2.0), (0.0, 0.5), (1.5, 0.5)] {
                let root = split(
                    "column",
                    panel_of(kind, tilt, contrast),
                    panel_of("mel", 0.0, 1.0),
                );
                let mut bench = bench("scale", root);
                bench.app.document.settings.appearance.headers = Headers::Shown;
                let view = Spectrum {
                    tilt,
                    contrast,
                    min_db: -80.0,
                    ..Spectrum::default()
                };
                let area = plot(&frame(&mut bench), 0);
                let other = plot(&frame(&mut bench), 1);
                // No cursor, one here at different heights, and one in the other panel.
                let places = [
                    None,
                    Some(at(area, 0.6, 0.1)),
                    Some(at(area, 0.6, 0.5)),
                    Some(at(area, 0.6, 0.93)),
                    Some(at(other, 0.6, 0.9)),
                ];
                let mut seen = std::collections::BTreeSet::new();
                for place in places {
                    let event = place.map_or(Event::PointerGone, Event::PointerMoved);
                    bench.pass(MAIN, vec![event]);
                    let shapes = frame(&mut bench);
                    let what = format!("{kind} {tilt} {contrast} {place:?}");
                    let corner = Rect::from_min_size(area.right_bottom(), vec2(48.0, 20.0));
                    let about = texts(&shapes).into_iter().find(|it| {
                        placed(&shapes, it)
                            .iter()
                            .any(|it| corner.contains_rect(*it))
                    });
                    assert_eq!(about.is_some(), tilt != 0.0, "{what}");
                    let about = about.map(str::to_owned);
                    // The frequency that is read there, as exactly as the panel knows it.
                    let mark = bench.app.cursor.as_ref().and_then(|it| it.hz);
                    let hz = mark.map(|it| it[0]);
                    // One that a picture does not have says nothing about its colours.
                    let hz = hz.filter(|hz| kind != "bass" || *hz <= 300.0);
                    let hz = hz.unwrap_or(if kind == "bass" { 300.0 } else { 1000.0 });
                    if let Some(about) = about {
                        assert_eq!(about, super::about(hz), "{what}");
                        let [now, told] = ["now", &about].map(|it| placed(&shapes, it)[0]);
                        assert!(told.left() > now.right() + 4.0, "{what}: {about}");
                        seen.insert(about);
                    }
                    let labels = scale(&shapes, area);
                    assert!(labels.len() >= 4, "{what}: {labels:?}");
                    for (level, height) in labels {
                        // Labels at the very ends are moved so that they are not cut off.
                        if !(0.03..=0.97).contains(&height) {
                            continue;
                        }
                        let raised = level + tilt * (hz.max(20.0) / 1000.0).log2();
                        let unit = ((raised + 80.0) / 80.0).clamp(0.0, 1.0);
                        assert!((unit - height).abs() < 0.012, "{what}: {level} at {height}");
                        if kind == "blend" {
                            continue;
                        }
                        // The colour beside the number is the one that the picture has for it.
                        let place = view.brightness(unit) * 255.0;
                        let lut = lut(Palette::Lagoon, Theme::Dark);
                        let expected = lut[place.round() as usize].to_array();
                        let is = strip_colour(&shapes, area, unit);
                        // In luminance, because single channels of neighbours can jump.
                        let luma = |[r, g, b]: [f32; 3]| 0.21 * r + 0.72 * g + 0.07 * b;
                        let [r, g, b, _] = expected.map(f32::from);
                        let off = (luma(is) - luma([r, g, b])).abs();
                        assert!(off < 5.0, "{what}: {level}: {is:?} for {expected:?}");
                    }
                }
                assert!(tilt == 0.0 || seen.len() >= 3, "{seen:?}");
            }
        }
    }

    #[test]
    fn a_reading_makes_way_for_what_is_said_about_the_tilt() {
        for (kind, _) in KINDS {
            for size in [
                [180.0, 96.0],
                [180.0, 124.0],
                [260.0, 160.0],
                [900.0, 700.0],
            ] {
                let mut bench = bench("way", panel_of(kind, 3.0, 1.0));
                bench.app.document.settings.appearance.headers = Headers::Hidden;
                bench.size = Some(size.into());
                let area = plot(&frame(&mut bench), 0);
                for x in [0.02, 0.2, 0.45, 0.55, 0.8, 0.98] {
                    for y in [0.02, 0.3, 0.7, 0.98] {
                        bench.pass(MAIN, vec![Event::PointerMoved(at(area, x, y))]);
                        let shapes = frame(&mut bench);
                        let what = format!("{kind} {size:?} {x} {y}: {:?}", texts(&shapes));
                        let badge = texts(&shapes).into_iter().find(is_badge).expect(&what);
                        let badge = placed(&shapes, badge)[0];
                        let is_reading = |it: &&str| it.contains("Hz") && *it != "48 kHz stereo";
                        let reading = texts(&shapes).into_iter().rfind(is_reading);
                        let reading = placed(&shapes, reading.expect(&what))[0];
                        // Both with their frames.
                        let frame = vec2(7.0, 4.0);
                        let is_covered = badge.intersects(reading.expand2(frame));
                        assert!(!is_covered, "{what}: {badge:?} {reading:?}");
                        assert!(area.contains_rect(reading), "{what}: {reading:?} {area:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn the_strip_of_the_blend_follows_the_contrast() {
        let shades = |contrast: f32| {
            let mut bench = bench("blend-strip", panel_of("blend", 0.0, contrast));
            let shapes = frame(&mut bench);
            let area = plot(&shapes, 0);
            let parts = shapes.iter().filter_map(|shape| match &shape.shape {
                Shape::Rect(it) if it.rect.left() > area.right() && it.rect.width() < 5.0 => {
                    Some(it.fill.g())
                }
                _ => None,
            });
            parts.collect::<Vec<_>>()
        };
        for contrast in [0.5, 1.0, 2.0] {
            let shades = shades(contrast);
            assert_eq!(shades.len(), 32);
            for (index, shade) in shades.into_iter().enumerate() {
                let unit = (index as f32 / 31.0).powf(contrast);
                let expected = mid_side_colour(0.5, unit, false)[1] * 255.0;
                assert!(
                    (f32::from(shade) - expected).abs() <= 1.0,
                    "{contrast} {index}"
                );
            }
        }
    }

    #[test]
    fn a_reading_keeps_its_level_and_adds_how_it_is_coloured() {
        for (kind, name) in KINDS {
            for size in [[900.0, 700.0], [180.0, 96.0]] {
                let read = |tilt: f32, contrast: f32| {
                    let mut bench = bench("reading", panel_of(kind, tilt, contrast));
                    bench.ctx.enable_accesskit();
                    bench.app.document.settings.appearance.headers = Headers::Hidden;
                    bench.size = Some(size.into());
                    let area = plot(&frame(&mut bench), 0);
                    bench.pass(MAIN, vec![Event::PointerMoved(at(area, 0.6, 0.2))]);
                    let (title, spoken, shown) = heard(&mut bench, MAIN, name);
                    let reading = shown
                        .iter()
                        .find(|it| it.contains("Hz") && it.contains("dB"));
                    let shown = reading
                        .unwrap_or_else(|| panic!("{kind} {size:?}: {shown:?}"))
                        .clone();
                    (title, spoken, shown)
                };
                let (title, spoken, shown) = read(0.0, 1.0);
                assert!(
                    !title.contains("tilt")
                        && !spoken.contains("colour")
                        && !shown.contains("colour")
                );
                assert_eq!(
                    read(0.0, 2.0),
                    (title.clone(), spoken.clone(), shown.clone())
                );
                let (tilted, with, on_screen) = read(3.0, 0.5);
                assert!(
                    tilted.contains(", colours tilted by +3 dB per octave"),
                    "{tilted}"
                );
                // It is one part more, and all others are the same.
                let parts = |text: &str| -> Vec<String> {
                    text.replace('\u{a0}', " ")
                        .split(", ")
                        .map(str::to_owned)
                        .collect()
                };
                let (mut with, added) = (parts(&with), "colour ");
                let count = with.len();
                with.retain(|it| !it.starts_with(added));
                assert_eq!(with.len() + 1, count);
                assert_eq!(with, parts(&spoken));
                let on_screen = on_screen.replace('\u{a0}', " ");
                assert!(on_screen.contains(added), "{kind} {size:?}: {on_screen}");
                assert!(on_screen.contains("dBFS") || on_screen.contains("dB in band"));
            }
        }
    }

    #[test]
    fn colours_ask_the_engine_for_nothing_and_can_be_undone() {
        let mut bench = bench("undo", panel_of("spectrogram", 0.0, 1.0));
        let id = panel(&bench, MAIN, 0);
        bench.act(Action::Freeze);
        let asked = |bench: &Bench| bench.feed_lock().observed().cloned();
        let set = |bench: &Bench| {
            let mut panels = bench.app.workspace.panels();
            let View::Spectrogram(view) = &panels.next().unwrap().view else {
                unreachable!()
            };
            (view.contrast, view.tilt)
        };
        let (before, total) = (asked(&bench), |bench: &Bench| {
            let feed = bench.feed_lock();
            let signal = feed.live.seen(true);
            let ring = signal.ring(Projection::Stereo, crate::live::Layer::Stft);
            ring.lock().unwrap().total()
        });
        let rows = total(&bench);
        if let Some(panel) = bench.app.workspace.panel_mut(id)
            && let View::Spectrogram(view) = &mut panel.view
        {
            (view.contrast, view.tilt) = (0.5, 3.0);
        }
        // As any other change of a setting that is on screen.
        bench.record();
        bench.settle();
        assert!(texts(&frame(&mut bench)).iter().any(is_badge));
        assert!(bench.feed_lock().live.holds(true), "still frozen");
        assert_eq!((asked(&bench), total(&bench)), (before, rows));
        bench.act(Action::Undo);
        assert_eq!(set(&bench), (1.0, 0.0));
        assert!(!texts(&frame(&mut bench)).iter().any(is_badge));
        bench.act(Action::Redo);
        assert_eq!(set(&bench), (0.5, 3.0));
        bench.run(Command::On(id, Action::ResetPanel));
        assert_eq!(set(&bench), (1.0, 0.0));
    }

    #[test]
    fn numbers_have_their_sign_and_no_more_digits_than_they_need() {
        for (value, expected) in [
            (3.0, "+3"),
            (-1.5, "\u{2212}1.5"),
            (0.0, "0"),
            (0.04, "+0.04"),
            (-0.001, "0"),
            (12.96, "+13"),
        ] {
            assert_eq!(signed(value), expected);
        }
    }

    #[test]
    fn the_keyboard_reads_the_same_as_the_pointer() {
        let mut bench = bench("keys", panel_of("spectrogram", 3.0, 1.0));
        for _ in 0..3 {
            bench.pass(MAIN, press(Key::ArrowLeft));
        }
        let shapes = frame(&mut bench);
        let area = plot(&shapes, 0);
        assert!(!lines(&shapes, area).1.is_empty());
        let reading = texts(&shapes).into_iter().find(|it| it.contains("dBFS"));
        assert!(reading.unwrap().contains("colour "));
    }

    #[test]
    fn a_narrow_scale_has_whole_numbers_with_room_or_says_that_all_is_bright() {
        let mut told = [0; 2];
        for (kind, _) in KINDS {
            for tilt in [0.0, 3.0, -3.0] {
                for (scale, size) in [
                    (1.25, [1000.0, 970.0]),
                    (1.0, [800.0, 900.0]),
                    (2.0, [700.0, 500.0]),
                ] {
                    for [min_db, max_db] in [[-110.0, -100.0], [-95.0, -80.0]] {
                        let mut root = panel_of(kind, tilt, 0.5);
                        root["tabs"][0]["settings"]["min_db"] = json!(min_db);
                        root["tabs"][0]["settings"]["max_db"] = json!(max_db);
                        let mut bench = bench("narrow", root);
                        bench.scale = scale;
                        bench.size = Some(size.into());
                        let area = plot(&frame(&mut bench), 0);
                        for y in [0.03, 0.2, 0.45, 0.7, 0.95] {
                            bench.pass(MAIN, vec![Event::PointerMoved(at(area, 0.4, y))]);
                            let shapes = frame(&mut bench);
                            let hz = bench.app.cursor.unwrap().hz.unwrap()[0];
                            let what = format!("{kind} {tilt} {scale} {min_db} {hz}");
                            let labels: Vec<_> = shapes
                                .iter()
                                .filter_map(|shape| match &shape.shape {
                                    Shape::Text(text) => {
                                        let place = text.galley.rect.translate(text.pos.to_vec2());
                                        let is_beside = place.left() > area.right() + 13.0
                                            && place.top() < area.bottom();
                                        let is_beside = is_beside && place.bottom() > area.top();
                                        is_beside.then(|| {
                                            (text.galley.text().to_owned(), place, shape.clip_rect)
                                        })
                                    }
                                    _ => None,
                                })
                                .collect();
                            for (text, place, clip) in &labels {
                                assert!(
                                    clip.contains_rect(*place),
                                    "{what}: {text} {place:?} {clip:?}"
                                );
                            }
                            let numbers: Vec<f32> = labels
                                .iter()
                                .filter_map(|it| it.0.replace('\u{2212}', "-").parse().ok())
                                .collect();
                            assert!(
                                labels.iter().all(|it| !it.0.contains('.')),
                                "{what}: {labels:?}"
                            );
                            assert!(
                                numbers.windows(2).all(|it| it[0] != it[1]),
                                "{what}: {numbers:?}"
                            );
                            let top = max_db - tilt * (hz.max(20.0) / 1000.0).log2();
                            let is_all_bright = top < LEVELS[0];
                            assert_eq!(numbers.is_empty(), is_all_bright, "{what}: {labels:?}");
                            if is_all_bright {
                                assert_eq!(labels.len(), 1, "{what}");
                                assert_eq!(labels[0].0, "all\nfrom\n\u{2212}110", "{what}");
                                // Beside the brightest colour, which is what it is about.
                                assert!(labels[0].1.top() < area.top() + 10.0, "{what}");
                            }
                            told[usize::from(is_all_bright)] += 1;
                        }
                    }
                }
            }
        }
        assert!(told.iter().all(|it| *it > 10), "{told:?}");
    }

    #[test]
    fn the_help_is_right_for_both_signs_of_a_tilt() {
        let mut bench = bench("help", panel_of("mel", -3.0, 1.0));
        bench.size = Some([900.0, 2400.0].into());
        let id = panel(&bench, MAIN, 0);
        bench.app.workspace.focus(MAIN, id);
        bench.act(Action::PanelOptions);
        for _ in 0..4 {
            bench.pass(MAIN, Vec::new());
        }
        let shapes = frame(&mut bench);
        let shown = texts(&shapes).join(" ").replace('\n', " ");
        assert!(shown.contains("Positive tilt lifts colours above 1 kHz and lowers those below, negative tilt does the reverse."), "{shown}");
    }

    #[test]
    fn the_shift_of_a_colour_is_that_of_the_pixel_and_not_of_the_bin() {
        let mut bench = bench("shift", panel_of("spectrogram", 3.0, 1.0));
        bench.ctx.enable_accesskit();
        bench.app.document.settings.appearance.headers = Headers::Hidden;
        bench.size = Some([900.0, 160.0].into());
        let area = plot(&frame(&mut bench), 0);
        let view = Spectrum {
            tilt: 3.0,
            ..Spectrum::default()
        };
        let mut apart = 0;
        for y in 2..area.height() as usize - 2 {
            let to = pos2(
                area.left() + 0.8 * area.width(),
                area.top() + y as f32 + 0.5,
            );
            bench.pass(MAIN, vec![Event::PointerMoved(to)]);
            let (_, said, _) = heard(&mut bench, MAIN, "Spectrogram");
            let cursor = bench.app.cursor.unwrap();
            let own = shift_text(view.raised(cursor.hz.unwrap()[0]));
            assert!(said.split(", ").any(|part| part == own), "{own}: {said}");
            let found = cursor.found.hz.map(|hz| shift_text(view.raised(hz)));
            apart += usize::from(found.is_some_and(|found| found != own));
        }
        assert!(apart > 5, "{apart}");
    }
}
