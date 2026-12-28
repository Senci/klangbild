//! The cursor that all views share.
//!
//! It is a moment and a range of frequencies, never a place on screen. Every view works out for
//! itself what that means for it, and says so if it cannot show the moment.

use std::rc::Rc;

use eframe::egui::{Align2, Rect, Response, Sense, Ui, Vec2, vec2};

use crate::{
    layout::PanelId, local_time::Pass, panels::Scene, theme::font, time::Moment, wheel::Wheel,
    widgets::Look,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cursor {
    /// `None` where the view it points at has no time, such as between two sources.
    pub moment: Option<Moment>,
    /// Two comparison passes can contain the same native moment.
    pub pass: Option<Pass>,
    /// Lowest and highest frequency; equal for a single one.
    pub hz: Option<[f32; 2]>,
    /// The panel it was set in.
    pub panel: PanelId,
    pub window: u32,
    /// Whether it was set in a linked panel. Otherwise it stays in its own.
    pub linked: bool,
    /// Set with the keyboard. It then stays with its moment until it is hidden or the pointer moves.
    pub by_key: bool,
    pub found: Found,
}

/// What the view reads where the cursor is, as far as that is one bin or one row. The bin is inside
/// of the pixel that is pointed at. So is the row, except beside a gap or at an end, where a row is
/// as wide as its hop.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Found {
    pub moment: Option<Moment>,
    pub hz: Option<f32>,
}

impl Cursor {
    /// The cursor as a panel has it. The one that it was set in keeps the place itself, so nothing
    /// moves under the pointer. All others go to what was found there.
    pub fn seen_from(self, panel: PanelId) -> Self {
        if self.panel == panel {
            return self;
        }
        Self {
            moment: self.found.moment.or(self.moment),
            hz: self.found.hz.map(|hz| [hz, hz]).or(self.hz),
            ..self
        }
    }

    /// What other panels show of this one, for the time until it is known what a new one finds.
    pub fn kept(self) -> Found {
        if self.found == Found::default() {
            return self.found;
        }
        Found {
            moment: self.found.moment.or(self.moment),
            hz: self.found.hz.or(self.hz.map(|[low, _]| low)),
        }
    }

    pub fn reaches(&self, panel: PanelId, linked: bool) -> bool {
        self.panel == panel || (self.linked && linked)
    }
}

/// What one panel shows of the cursor. A window is only drawn again if one of these changes.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Mark {
    pub time: When,
    pub hz: Option<[f32; 2]>,
    pub pass: Option<Pass>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum When {
    /// There is nothing to say.
    #[default]
    Unmarked,
    /// On the axis of the timeline or in samples of a record, depending on the view.
    At(f64),
    /// Why the moment is not on screen.
    Absent(&'static str),
    /// The view has only its newest reading, and that is about another moment.
    Newest,
}

/// Explains the note of such a view.
pub const ONLY_NEWEST: &str = "This view has no history, so it shows its newest reading and not \
                               the moment of the cursor. An age counts back from the newest \
                               input, or from the end of a frozen picture.";

/// The cursor while one window is drawn.
#[derive(Default)]
pub struct Link {
    pub cursor: Option<Cursor>,
    /// Where the pointer is in this window, if a view under it can tell.
    pub hovered: Option<Cursor>,
    /// Whether it was hidden, and the pointer has not moved since.
    pub hidden: bool,
    /// The movement of the wheel in this window.
    pub wheel: Wheel,
    /// For the panel being drawn.
    pub scene: Rc<Scene>,
    pub mark: Mark,
    /// What that panel says about the moment, if it does not show it.
    pub note: Option<String>,
    /// Whether it is a view that has only its newest reading.
    pub only_newest: bool,
    /// Where a header ends that can come up over that panel. What can be pointed at is below it.
    pub clear: f32,
    /// Whether that panel shares its time with others.
    pub linked: bool,
    /// What can be read in that panel, for screen readers. It is set where that is drawn.
    pub reading: Option<String>,
    pub window: u32,
}

impl Link {
    /// Position of the pointer over a view, unless the keyboard has moved or hidden the cursor since.
    pub fn pointer(&self, ui: &Ui, response: &Response) -> Option<eframe::egui::Pos2> {
        let moved = ui.input(|input| input.pointer.delta() != Vec2::ZERO);
        let by_key = self.cursor.is_some_and(|cursor| cursor.by_key);
        response
            .hover_pos()
            .filter(|_| moved || !(by_key || self.hidden))
    }

    /// Sets the cursor from the view under the pointer.
    pub fn point(&mut self, panel: PanelId, moment: Option<Moment>, hz: Option<[f32; 2]>) {
        self.point_with_pass(panel, moment, hz, None);
    }

    pub fn point_with_pass(
        &mut self,
        panel: PanelId,
        moment: Option<Moment>,
        hz: Option<[f32; 2]>,
        pass: Option<Pass>,
    ) {
        self.hovered = Some(Cursor {
            moment,
            pass,
            hz,
            panel,
            window: self.window,
            linked: self.linked,
            by_key: false,
            found: Found::default(),
        });
        self.cursor = self.hovered;
    }

    /// Before a panel is drawn: what was found there for a cursor of the keyboard is only known until
    /// now, and only stays if it is found again.
    pub fn look_again(&mut self, panel: PanelId) {
        if self.is_steered(panel) {
            self.found(Found::default());
        }
    }

    /// Notes what is read at the cursor, which the pointer or the keyboard has set in the panel that
    /// is being drawn.
    pub fn found(&mut self, found: Found) {
        self.cursor = self.cursor.map(|cursor| Cursor { found, ..cursor });
        self.hovered = self.cursor;
    }

    /// Whether the keyboard moves the cursor in this panel.
    pub fn is_steered(&self, panel: PanelId) -> bool {
        let steered = |cursor: Cursor| cursor.by_key && cursor.panel == panel;
        self.cursor.is_some_and(steered)
    }

    /// Says quietly in a corner what this view shows instead of the moment. Returns where.
    pub fn caption(&self, ui: &Ui, look: &Look, area: Rect, corner: Align2) -> Option<Rect> {
        let text = self.note.as_ref()?;
        let area = area.with_min_y(area.top().max(self.clear).min(area.bottom()));
        let tokens = look.tokens;
        let mut job = eframe::egui::text::LayoutJob::simple_singleline(
            text.clone(),
            font::small(),
            tokens.text_muted,
        );
        let width = area.width() - 16.0;
        job.wrap = eframe::egui::text::TextWrapping::truncate_at_width(width.max(0.0));
        let galley = ui.painter().layout_job(job);
        let size = galley.size() + vec2(8.0, 4.0);
        if width < 40.0 || size.y > area.height() {
            return None;
        }
        let place = corner.align_size_within_rect(size, area.shrink(4.0));
        ui.painter()
            .rect_filled(place, 4.0, tokens.panel.gamma_multiply(0.9));
        ui.painter()
            .galley(place.min + vec2(4.0, 2.0), galley, tokens.text_muted);
        if self.only_newest && matches!(self.mark.time, When::Newest | When::Unmarked) {
            ui.interact(place, ui.scope_id().with("note"), Sense::hover())
                .on_hover_text(ONLY_NEWEST);
        }
        Some(place)
    }
}

#[cfg(test)]
pub mod tests {
    use std::{sync::Arc, time::Duration};

    use eframe::egui::{
        Color32, Event, Key, Modifiers, PointerButton, Pos2, Shape, TouchDeviceId, TouchId,
        TouchPhase, epaint::ClippedShape, pos2,
    };
    use klangbild_core::{
        Channels, Event as EngineEvent, Meters, Projection, Reading, ScopeFrame, Stamp,
        StereoFrame, WaveBlock, WaveLevel,
    };
    use serde_json::json;

    use super::*;
    use crate::live::Layer;
    use crate::{
        action::Action,
        app::tests::Bench,
        command::Command,
        layout::{Kind, MAIN, Side, View},
        live::tests::{row, row_of, running, stereo},
        settings::{ChannelMode, Headers, Vertical, Wave},
        time::{Era, Strip},
        wave::WaveColumn,
    };

    /// End of the signal in samples: the last row is centred at 599 * 512.
    const END: f64 = 601.0 * 512.0;

    /// 600 rows, of which ten are missing, and the readings that go with the end of them.
    pub fn signal() -> Vec<EngineEvent> {
        let mut events = vec![running("output:1.5", 1, Channels::Stereo)];
        let rows = (0..600).filter(|index| !(400..410).contains(index));
        events.extend(rows.map(|index| EngineEvent::Spectrum(row(1, index * 512, -30.0))));
        let end = Stamp {
            epoch: 1,
            frame: 600 * 512,
        };
        let EngineEvent::Stereo(frame) = stereo(1) else {
            unreachable!()
        };
        events.push(EngineEvent::Stereo(StereoFrame { end, ..frame }));
        events.push(EngineEvent::Meters(Meters {
            end,
            channels: vec![Default::default(); 2],
            ..Default::default()
        }));
        events.push(EngineEvent::Scope(ScopeFrame {
            start: Stamp {
                epoch: 1,
                frame: 590 * 512,
            },
            sample_rate: 48_000,
            trigger: Some(240.0),
            samples: vec![[0.5, -0.5]; 960].into(),
        }));
        events
    }

    pub fn tabs(kind: &str) -> serde_json::Value {
        json!({ "tabs": [{ "kind": kind }], "active": 0 })
    }

    pub fn split(
        axis: &str,
        first: serde_json::Value,
        second: serde_json::Value,
    ) -> serde_json::Value {
        json!({ "split": axis, "ratio": 0.5, "first": first, "second": second })
    }

    /// A spectrogram over an oscilloscope, a Mel view with another time span over meters in the
    /// second window, and a stereo field and a file audit in windows of their own. All of it
    /// stands still.
    fn bench(name: &str) -> Bench {
        let mut bench = Bench::new(name);
        let mut mel = tabs("mel");
        mel["tabs"][0]["settings"] = json!({ "seconds": 5.0 });
        bench.arrange(json!({ "windows": [
            { "number": 1, "root": split("column", tabs("spectrogram"), tabs("scope")) },
            { "number": 2, "root": split("column", mel, tabs("meters")) },
            { "number": 3, "root": tabs("audit") },
            { "number": 4, "root": tabs("stereo") },
        ] }));
        bench.feed(signal());
        // The right edge has to catch up with the end of the signal, which is at `END`.
        for _ in 0..80 {
            bench.pass(MAIN, Vec::new());
        }
        bench.act(Action::Freeze);
        assert!(bench.rest(), "a frozen picture stands still");
        bench
    }

    /// The area of a picture in a window.
    pub fn plot(shapes: &[ClippedShape], index: usize) -> Rect {
        let pictures = shapes.iter().filter_map(|shape| match &shape.shape {
            Shape::Callback(callback) => Some(callback.rect),
            _ => None,
        });
        pictures.into_iter().nth(index).expect("a picture")
    }

    /// Lines of the cursor inside an area: places of the vertical and of the horizontal ones.
    pub fn lines(shapes: &[ClippedShape], area: Rect) -> (Vec<f32>, Vec<f32>) {
        let color = cursor_color();
        let (mut vertical, mut horizontal) = (Vec::new(), Vec::new());
        for shape in shapes {
            if let Shape::LineSegment {
                points: [a, b],
                stroke,
            } = &shape.shape
                && stroke.color == color
                && area.expand(1.0).contains(*a)
            {
                if a.x == b.x {
                    vertical.push(a.x);
                } else {
                    horizontal.push(a.y);
                }
            }
        }
        (vertical, horizontal)
    }

    pub fn texts(shapes: &[ClippedShape]) -> Vec<&str> {
        let mut texts = Vec::new();
        for shape in shapes {
            if let Shape::Text(text) = &shape.shape {
                texts.push(text.galley.text());
            }
        }
        texts
    }

    pub fn at(area: Rect, x: f32, y: f32) -> Pos2 {
        area.min + vec2(area.width() * x, area.height() * y)
    }

    pub fn press(key: Key) -> Vec<Event> {
        [true, false]
            .map(|pressed| Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers: Modifiers::NONE,
            })
            .to_vec()
    }

    #[test]
    fn one_moment_is_shown_in_every_window_that_has_it() {
        let mut bench = bench("cursor-windows");
        let picture = plot(&bench.pass(MAIN, Vec::new()).0, 0);
        let mel = plot(&bench.pass(2, Vec::new()).0, 0);
        assert!(bench.rest());

        // 2 s before the right edge of 12 s.
        let pointer = at(picture, 10.0 / 12.0, 0.4);
        let (main, _) = bench.pass(MAIN, vec![Event::PointerMoved(pointer)]);
        let cursor = bench.app.cursor.unwrap();
        assert!(cursor.moment.is_some() && cursor.hz.is_some());
        // On the pixel under the pointer.
        let (vertical, horizontal) = lines(&main, picture);
        let near = pos2(vertical[0], horizontal[0]) - pointer;
        assert!(near.x.abs() <= 0.5 && near.y.abs() <= 0.5, "{near:?}");

        assert!(bench.is_asked(2) && bench.is_asked(4));
        assert!(!bench.is_asked(3), "a file has no part in this");
        let (second, _) = bench.pass(2, Vec::new());
        // The same 2 s, but of 5 s.
        let (vertical, horizontal) = lines(&second, mel);
        let expected = mel.left() + mel.width() * 3.0 / 5.0;
        assert!(
            (vertical[0] - expected).abs() < 1.1,
            "{vertical:?} {expected}"
        );
        let [low, high] = cursor.hz.unwrap();
        assert_eq!((low, vertical.len(), horizontal.len()), (high, 1, 1));
        // The meters only know the end, and say so.
        assert!(texts(&second).contains(&"\u{2212}0.01 s"));

        // Afterwards everything stands still, although the pointer rests on the picture.
        assert!(bench.rest());
        let (_, delay) = bench.pass(MAIN, Vec::new());
        assert!(delay > Duration::from_secs(1), "{delay:?}");
        assert_eq!(bench.app.cursor, Some(cursor));

        // To the side only the time changes. The stereo field shows nothing else then.
        let aside = vec![Event::PointerMoved(pointer - vec2(40.0, 0.0))];
        bench.pass(MAIN, aside);
        assert!(bench.is_asked(2));
        assert!(!bench.is_asked(4), "its band and its caption stay the same");

        bench.pass(MAIN, vec![Event::PointerGone]);
        assert_eq!(bench.app.cursor, None);
        assert!(bench.is_asked(2) && !bench.is_asked(3));
        let (second, _) = bench.pass(2, Vec::new());
        assert_eq!(lines(&second, mel), (vec![], vec![]));
        assert!(!texts(&second).iter().any(|text| is_note(text)));
    }

    #[test]
    fn a_gap_keeps_its_time_and_a_border_has_none() {
        let mut bench = bench("cursor-gap");
        let picture = plot(&bench.pass(MAIN, Vec::new()).0, 0);
        let mel = plot(&bench.pass(2, Vec::new()).0, 0);
        let x = |frame: f64| 1.0 - (END - frame) as f32 / 48_000.0 / 12.0;
        let over = |x| vec![Event::PointerMoved(at(picture, x, 0.5))];
        // Rows 400 to 410 were never delivered.
        let (main, _) = bench.pass(MAIN, over(x(405.0 * 512.0)));
        let frame = bench.app.cursor.unwrap().moment.unwrap().frame;
        assert!(frame.abs_diff(405 * 512) < 600, "{frame}");
        assert!(
            texts(&main)
                .iter()
                .any(|text| text.contains("not analysed"))
        );
        let (second, _) = bench.pass(2, Vec::new());
        assert_eq!(lines(&second, mel).0.len(), 1);

        // Another source that counts the same samples is not the same moment.
        let mut other = bench.app.cursor.unwrap();
        other.moment.as_mut().unwrap().era = Era {
            engine: 0,
            epoch: 9,
        };
        other.window = 4;
        bench.app.cursor = Some(other);
        let (second, _) = bench.pass(2, Vec::new());
        assert_eq!(lines(&second, mel).0.len(), 0);

        // Between two sources there is a frequency, but no time.
        bench.act(Action::Freeze);
        bench.feed(vec![
            running("output:2.1", 2, Channels::Stereo),
            EngineEvent::Spectrum(row(2, 1024, -30.0)),
        ]);
        bench.act(Action::Freeze);
        assert!(bench.rest());
        let border = bench.feed_lock().live.view().edge - 2048.0 - 2400.0;
        let edge = bench.feed_lock().live.view().edge;
        let x = 1.0 - (edge - border) as f32 / 48_000.0 / 12.0;
        let (main, _) = bench.pass(MAIN, over(x));
        assert_eq!(bench.app.cursor.unwrap().moment, None);
        assert!(
            texts(&main)
                .iter()
                .any(|text| text.contains("source changed"))
        );
        let (second, _) = bench.pass(2, Vec::new());
        let (vertical, horizontal) = lines(&second, mel);
        assert_eq!((vertical.len(), horizontal.len()), (0, 1));
        assert!(!texts(&second).iter().any(|text| is_note(text)));
        // And what lies before it has the name of its source instead of an age.
        let (main, _) = bench.pass(MAIN, over(0.8));
        assert!(texts(&main).iter().any(|text| text.contains("from Review")));
    }

    #[test]
    fn the_ruler_the_cursor_and_the_stamps_agree_across_uneven_losses() {
        let mut bench = Bench::new("cursor-losses");
        bench.arrange(json!({ "windows": [{ "number": 1, "root": tabs("spectrogram") }] }));
        let mut events = vec![running("output:1.5", 1, Channels::Stereo)];
        let mut frame = 1024;
        for _ in 0..200 {
            // A complete window, then 511 lost samples, then another complete window.
            let mut row = row(1, frame, -30.0);
            row.gap_before = frame > 1024;
            events.push(EngineEvent::Spectrum(row));
            frame += 2048 + 511;
        }
        bench.feed(events);
        for _ in 0..80 {
            bench.pass(MAIN, Vec::new());
        }
        bench.act(Action::Freeze);
        assert!(bench.rest());
        let picture = plot(&bench.pass(MAIN, Vec::new()).0, 0);
        let mut read = |x| {
            let (shapes, _) = bench.pass(MAIN, vec![Event::PointerMoved(at(picture, x, 0.5))]);
            let moment = bench.app.cursor.unwrap().moment;
            let labels = shapes.iter().filter_map(|shape| match &shape.shape {
                Shape::Text(text) => {
                    let label = text
                        .galley
                        .text()
                        .strip_suffix(" s")?
                        .replace('\u{2212}', "-");
                    let centre = text.pos.x + text.galley.rect.center().x;
                    Some((label.parse::<f32>().ok()?, centre))
                }
                _ => None,
            });
            (moment, labels.collect::<Vec<_>>())
        };
        // All moments, where they are known, lie as far apart as on screen.
        let known: Vec<_> = (10..=99)
            .filter_map(|x| Some((x as f32 / 100.0, read(x as f32 / 100.0).0?)))
            .collect();
        let (first, last) = (known[0], known[known.len() - 1]);
        let seconds = (last.1.frame - first.1.frame) as f32 / 48_000.0;
        let shown = (last.0 - first.0) * 12.0;
        assert!(
            (seconds - shown).abs() < 0.02,
            "{seconds} s are drawn as {shown} s"
        );
        // And so do the numbers below the picture.
        let labels = read(0.5).1;
        let (left, right) = (labels[labels.len() - 1], labels[0]);
        let shown = (right.1 - left.1) / picture.width() * 12.0;
        assert!((right.0 - left.0 - shown).abs() < 0.02, "{labels:?}");
    }

    #[test]
    fn the_pointer_reads_its_own_pixel_at_every_size_and_scale() {
        use crate::time::tests::{Scene, Seen};
        let scene = Scene::new();
        let mut bench = Bench::new("cursor-pixels");
        bench.arrange(json!({ "windows": [{ "number": 1, "root": tabs("spectrogram") }] }));
        let picture = panel(&bench, MAIN, 0);
        let mut events = vec![running("output:1.5", 1, Channels::Stereo)];
        for placed in &scene.rows {
            if placed.epoch == 2 && placed.frame == 1024 {
                events.push(running("output:2.1", 2, Channels::Stereo));
            }
            let level = if placed.loud { -5.0 } else { -80.0 };
            let mut row = row(placed.epoch, placed.frame, level);
            row.gap_before = placed.lost;
            events.push(EngineEvent::Spectrum(row));
        }
        bench.feed(events);
        bench.act(Action::Freeze);
        assert!(bench.rest());

        let (mut faults, mut checked) = (std::collections::BTreeMap::new(), 0);
        for scale in [1.0, 1.25, 1.5, 2.0] {
            bench.scale = scale;
            for (points, seconds) in [(200.0, 40.0), (200.0, 4.0), (411.0, 1.9), (730.0, 4.0)] {
                bench.size = Some(vec2(points, 300.0));
                bench.app.workspace.set_span(picture, seconds);
                bench.rest();
                let rect = plot(&bench.pass(MAIN, Vec::new()).0, 0);
                // As the renderer does it.
                let left = (rect.left() * scale).round();
                let width = ((rect.right() * scale).round() - left) as usize;
                let span = f64::from(seconds) * 48_000.0;
                for x in scene.columns(span, width) {
                    for within in [0.0, 0.5] {
                        let pointer = pos2((left + x as f32 + within) / scale, rect.center().y);
                        let (main, _) = bench.pass(MAIN, vec![Event::PointerMoved(pointer)]);
                        let known = |text: &&str| {
                            let says = ["dBFS", "changed", "analysed", "lost", "loss", "no data"];
                            text.contains("Hz") && says.iter().any(|word| text.contains(word))
                        };
                        let texts = texts(&main);
                        let reading = *texts.iter().find(|text| known(text)).expect("a readout");
                        let moment = bench.app.cursor.unwrap().moment;
                        let [from, to] = scene.column(span, width, x);
                        let (loud, quiet) = (
                            reading.contains("\u{2212}5.0 dBFS"),
                            reading.contains("\u{2212}80.0 dBFS"),
                        );
                        let fault = match scene.seen([from, to]) {
                            Seen::Border if !reading.contains("source changed") => "border unnamed",
                            Seen::Border if reading.contains(" s") && reading.contains("dB") => {
                                "a level on the border"
                            }
                            Seen::Border if moment.is_some() => "a moment on the border",
                            Seen::Row(true) if quiet => "a loud row that is read as quiet",
                            Seen::Row(true) if !loud => "a loud row that is not read",
                            Seen::Row(false) if !quiet => "a quiet row that is not read",
                            Seen::Between(false) if loud => "a loud row where there is none",
                            _ => "",
                        };
                        // The moment lies in the same column as what is read.
                        let start = |epoch| if epoch == 2 { scene.border[1] } else { 0.0 };
                        let at = moment.map(|it| start(it.era.epoch) + it.frame as f64);
                        let misplaced = at.is_some_and(|at| at < from - 1.0 || at > to + 1.0);
                        let fault = if fault.is_empty() && misplaced {
                            "a moment of another column"
                        } else {
                            fault
                        };
                        if !fault.is_empty() {
                            *faults.entry(fault).or_insert(0) += 1;
                        }
                        checked += 1;
                    }
                }
            }
        }
        assert!(checked > 600, "{checked}");
        assert!(faults.is_empty(), "{faults:?} of {checked}");
    }

    /// Bars that are one pixel wide, by their column in a picture: first row and the one after the
    /// last, in pixels.
    fn bars(
        shapes: &[ClippedShape],
        color: Color32,
        left: f32,
        scale: f32,
    ) -> std::collections::BTreeMap<usize, [i32; 2]> {
        let mut bars = std::collections::BTreeMap::new();
        for shape in shapes {
            let Shape::Mesh(mesh) = &shape.shape else {
                continue;
            };
            let bar = |corners: &&[eframe::egui::epaint::Vertex]| corners[0].color == color;
            for corners in mesh.vertices.chunks(4).filter(bar) {
                let area = Rect::from_points(&[corners[0].pos, corners[3].pos]);
                let pixel = |at: f32| (at * scale).round() as i32;
                let x = pixel(area.left()) - (left * scale).round() as i32;
                assert_eq!(pixel(area.right()) - pixel(area.left()), 1);
                let y = [pixel(area.top()), pixel(area.bottom())];
                assert_eq!(bars.insert(x as usize, y), None, "one bar in a column");
            }
        }
        bars
    }

    /// Colour of the peaks in the lanes of a waveform.
    fn peak_colors() -> [Color32; 2] {
        let tokens = crate::widgets::tests::look().tokens;
        [tokens.accent, tokens.trace].map(|it| tokens.panel.lerp_to_gamma(it, 0.5))
    }

    /// The scene of the waveform with rows for a spectrogram.
    fn waves(scene: &crate::wave::tests::Scene, rms: Reading<f32>) -> Vec<EngineEvent> {
        let mut events = Vec::new();
        let batches = scene.batches(|_| rms);
        for (source, parts) in [
            (1, vec![(0, 40_010, false), (40_087, 100_000, true)]),
            (2, vec![(0, 30_000, false), (35_000, 60_000, true)]),
        ] {
            let id = format!("output:{source}.1");
            events.push(running(&id, source, Channels::Stereo));
            let blocks = batches.iter().filter(|it| it[0].start.epoch == source);
            events.extend(blocks.map(|blocks| EngineEvent::Wave {
                sample_rate: 48_000,
                blocks: Arc::clone(blocks),
            }));
            for (start, end, lost) in parts {
                for centre in (start + 1024..=end - 1024).step_by(512) {
                    let mut row = row(source, centre, -40.0);
                    row.gap_before = lost && centre == start + 1024;
                    events.push(EngineEvent::Spectrum(row));
                }
            }
        }
        events
    }

    #[test]
    fn a_waveform_its_pointer_and_the_samples_agree_at_every_size_and_scale() {
        let scene = crate::wave::tests::Scene::new();
        let mut bench = Bench::new("wave-pixels");
        let root = split("column", tabs("spectrogram"), tabs("waveform"));
        bench.arrange(json!({ "windows": [{ "number": 1, "root": root }] }));
        let panels = [0, 1].map(|index| panel(&bench, MAIN, index));
        bench.feed(waves(&scene, Reading::Pending));
        bench.act(Action::Freeze);
        assert!(bench.rest());
        assert_eq!(
            bench.feed_lock().live.view().timeline.end() as i64,
            scene.end
        );

        let (mut drawn, mut read) = (0, 0);
        for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
            bench.scale = scale;
            for points in [200.0, 411.0, 733.0] {
                bench.size = Some(vec2(points, 500.0));
                let mut full = 0.0;
                // The highest peak is in the first one.
                for seconds in [3.5f32, 1.9, 1.0] {
                    for id in panels {
                        bench.app.workspace.set_span(id, seconds);
                    }
                    bench.rest();
                    let (shapes, _) = bench.pass(MAIN, Vec::new());
                    let rect = plot(&shapes, 0);
                    let left = (rect.left() * scale).round();
                    let width = ((rect.right() * scale).round() - left) as usize;
                    let span = (f64::from(seconds) * 48_000.0).round() as i64;
                    let case = format!("{points} * {scale}, {seconds} s");
                    let [bars, others] =
                        peak_colors().map(|color| bars(&shapes, color, rect.left(), scale));
                    // One pixel where the signal is silent.
                    let silence = |bars: &std::collections::BTreeMap<usize, [i32; 2]>| {
                        let thin = bars.values().find(|bar| bar[1] - bar[0] == 1);
                        thin.expect("silence")[0]
                    };
                    let (middle, other) = (silence(&bars), silence(&others));
                    let mut special = Vec::new();
                    for x in 0..width {
                        let samples = scene.column(scene.end, span, width, x);
                        let around = samples.start - 31..samples.end + 31;
                        let border = scene.border[0]..scene.border[1];
                        let is_border = samples.start < border.end && border.start < samples.end;
                        let Some([top, bottom]) = bars.get(&x) else {
                            let least = scene.reach(&samples, 1.0) + scene.reach(&samples, -1.0);
                            assert!(is_border || least == 0.0, "{x} is empty, {case}");
                            // Where the trace ends.
                            if x == 0 || bars.contains_key(&(x - 1)) {
                                special.push(x);
                            }
                            continue;
                        };
                        assert!(!is_border, "a trace on the border, {x}, {case}");
                        let sides = [(1.0, middle - top), (-1.0, bottom - middle - 1)];
                        if full == 0.0 && scene.reach(&samples, 1.0) == 1.0 {
                            full = sides[0].1 as f32;
                            assert!(full > 20.0, "{full}");
                        }
                        for (sign, shown) in sides {
                            let least = scene.reach(&samples, sign) * full;
                            let most = scene.reach(&around, sign) * full;
                            let shown = shown as f32;
                            let fits = shown >= least - 1.5 && shown <= most + 1.5;
                            assert!(fits, "{shown} for {least} to {most} at {x}, {case}");
                            if least > 0.0 {
                                special.push(x);
                                drawn += 1;
                                // The other channel is turned around and half as high.
                                let [top, bottom] = others[&x];
                                let half = if sign > 0.0 {
                                    bottom - other - 1
                                } else {
                                    other - top
                                };
                                let half = 2.0 * half as f32;
                                assert!(
                                    half >= least - 3.0 && half <= most + 3.0,
                                    "{half}, {case}"
                                );
                            }
                        }
                    }

                    let mut asked: Vec<_> = special
                        .iter()
                        .flat_map(|x| [x.saturating_sub(1), *x, *x + 1])
                        .filter(|x| *x < width)
                        .collect();
                    asked.sort_unstable();
                    asked.dedup();
                    // Some of them each time, in the end all.
                    let step = asked.len() / 12 + 1;
                    let lower = pos2(
                        rect.left(),
                        bars[bars.keys().next().unwrap()][0] as f32 / scale,
                    );
                    let area = Rect::from_min_size(lower, vec2(rect.width(), 1.0));
                    for x in asked.into_iter().skip(points as usize % step).step_by(step) {
                        let samples = scene.column(scene.end, span, width, x);
                        let around = samples.start - 31..samples.end + 31;
                        let centre = (left + x as f32 + 0.5) / scale;
                        let place = |line: f32| ((line - rect.left()) * scale).floor() as usize;
                        for y in [rect.center().y, middle as f32 / scale] {
                            bench.pass(MAIN, vec![Event::PointerMoved(pos2(centre, y))]);
                            let (shapes, _) = bench.pass(MAIN, Vec::new());
                            // One moment is in the same column of both pictures.
                            let moment = bench.app.cursor.and_then(|cursor| cursor.moment);
                            let lines = [rect, area].map(|area| {
                                let lines = shapes.iter().filter_map(|shape| match &shape.shape {
                                    Shape::LineSegment {
                                        points: [a, b],
                                        stroke,
                                    } if a.x == b.x
                                        && stroke.color == cursor_color()
                                        && a.y < area.bottom()
                                        && b.y > area.top() =>
                                    {
                                        Some(place(a.x))
                                    }
                                    _ => None,
                                });
                                lines.collect::<Vec<_>>()
                            });
                            let known = usize::from(moment.is_some());
                            let here = y == rect.center().y;
                            let expected = [
                                [x].repeat(known.max(usize::from(here))),
                                [x].repeat(known.max(usize::from(!here))),
                            ];
                            assert_eq!(lines, expected, "{x}, {case}");
                            if here {
                                continue;
                            }
                            let texts = texts(&shapes);
                            let start = "Left peak ";
                            let reading = texts.iter().find(|text| text.starts_with(start));
                            let Some(reading) = reading else {
                                assert!(!bars.contains_key(&x), "{texts:?} at {x}, {case}");
                                continue;
                            };
                            let shown = &reading[start.len()..];
                            let shown = shown
                                .split_whitespace()
                                .next()
                                .unwrap()
                                .replace('\u{2212}', "-");
                            let shown = match shown.parse::<f32>() {
                                Ok(level) => 10f32.powf(level / 20.0),
                                // Silence.
                                Err(_) => 0.0,
                            };
                            let [least, most] = [&samples, &around]
                                .map(|range| scene.reach(range, 1.0).max(scene.reach(range, -1.0)));
                            let fits = shown >= least - 0.01 && shown <= most + 0.01;
                            assert!(fits, "{reading} for {least} to {most} at {x}, {case}");
                            read += 1;
                        }
                    }
                }
            }
        }
        assert!(drawn > 1500 && read > 300, "{drawn} {read}");
    }

    pub fn cursor_color() -> Color32 {
        let look = crate::widgets::tests::look();
        look.tokens.text.gamma_multiply(0.35)
    }

    #[test]
    fn the_keyboard_reads_every_row_it_stops_at() {
        let mut bench = Bench::new("cursor-rows");
        bench.arrange(json!({ "windows": [{ "number": 1, "root": tabs("spectrogram") }] }));
        let picture = panel(&bench, MAIN, 0);
        let mut events = vec![running("output:1.5", 1, Channels::Stereo)];
        // Neighbours are far apart.
        let level = |index: u64| -20.0 - (index * 37 % 60) as f32;
        let row = |index| row(1, 1024 + index * 512, level(index));
        events.extend((0..1200).map(|index| EngineEvent::Spectrum(row(index))));
        bench.feed(events);
        bench.act(Action::Freeze);
        bench.app.workspace.focus(MAIN, picture);
        let mut faults = Vec::new();
        for (points, scale, seconds, pans) in [
            (836.0, 1.0, 12.0, 2),
            (444.0, 1.0, 8.0, 1),
            (444.0, 1.25, 8.0, 1),
            (1500.0, 2.0, 8.0, 1),
            (300.0, 1.5, 1.0, 0),
            (977.0, 1.0, 1.7, 3),
            (1280.0, 1.0, 1.0, 5),
        ] {
            bench.size = Some(vec2(points, 300.0));
            bench.scale = scale;
            bench.app.workspace.set_span(picture, seconds);
            let newest = bench.feed_lock().live.view().timeline.end();
            bench.run(Command::Pan(newest));
            (0..pans).for_each(|_| bench.act(Action::Pan(Side::Left)));
            bench.rest();
            let edge = bench.feed_lock().live.view().edge as u64;
            let span = (f64::from(seconds) * 48_000.0).round() as u64;
            let area = plot(&bench.pass(MAIN, Vec::new()).0, 0);
            let width = ((area.right() * scale).round() - (area.left() * scale).round()) as u64;
            // From close to the right edge to the edge itself, and back over a part of the picture.
            for start in 1..12 {
                let pointer = pos2(area.right() - start as f32, area.center().y);
                bench.pass(MAIN, vec![Event::PointerMoved(pointer)]);
                for key in [vec![Key::ArrowRight; 3], vec![Key::ArrowLeft; 9]].concat() {
                    bench.pass(MAIN, press(key));
                    let (main, _) = bench.pass(MAIN, Vec::new());
                    let frame = bench.app.cursor.unwrap().moment.unwrap().frame;
                    if !frame.is_multiple_of(512) {
                        // Still where the pointer was, because no row follows.
                        continue;
                    }
                    let column = |frame: u64| {
                        let sample = (frame + span).checked_sub(edge)?;
                        (sample < span).then_some(sample * width / span)
                    };
                    // The loudest of the rows that share its column is drawn there.
                    let own = column(frame);
                    let rows = (0..1200).filter(|index| column(1024 + index * 512) == own);
                    let loudest = rows.map(level).fold(f32::MIN, f32::max);
                    let texts = texts(&main);
                    let read = texts.iter().find_map(|text| text.split_once(" dBFS"));
                    let read = read.map(|(read, _)| read.replace('\u{2212}', "-"));
                    // A narrower tooltip can put the level on its own line.
                    let read = read
                        .and_then(|read| read.split_whitespace().next_back()?.parse::<f32>().ok());
                    let fits = read.is_some_and(|read| (read - loudest).abs() < 0.06);
                    if own.is_none() || !fits {
                        faults.push((points, scale, frame, read, loudest));
                    }
                }
            }
        }
        assert!(faults.is_empty(), "{} {faults:?}", faults.len());
    }

    #[test]
    fn the_keyboard_reaches_both_ends_of_a_picture() {
        let mut bench = bench("cursor-ends");
        let own = panel(&bench, MAIN, 0);
        bench.app.workspace.focus(MAIN, own);
        for seconds in [2.0, 3.3, 5.0] {
            bench.app.workspace.set_span(own, seconds);
            // The end of the picture is between two rows, closer to the one after it.
            let newest = bench.feed_lock().live.view().timeline.end();
            let now = bench.feed_lock().live.view().edge;
            bench.run(Command::Pan(newest - 9856.0 - now));
            let edge = bench.feed_lock().live.view().edge as u64;
            let start = edge - (f64::from(seconds) * 48_000.0).round() as u64;
            // Rows are 512 samples apart.
            let last = edge / 512 * 512;
            let first = start.next_multiple_of(512);
            for (key, end) in [(Key::ArrowRight, last), (Key::ArrowLeft, first)] {
                (0..120).for_each(|_| drop(bench.pass(MAIN, press(key))));
                let frame = bench.app.cursor.unwrap().moment.unwrap().frame;
                assert_eq!(frame, end, "{seconds} s, {key:?}");
            }
        }
    }

    #[test]
    fn a_moment_right_after_a_picture_is_not_in_it() {
        let mut bench = bench("cursor-edge");
        let own = panel(&bench, MAIN, 0);
        bench.app.workspace.focus(MAIN, own);
        bench.app.workspace.set_span(own, 2.0);
        bench.rest();
        let picture = plot(&bench.pass(MAIN, Vec::new()).0, 0);
        bench.pass(MAIN, vec![Event::PointerMoved(at(picture, 0.9, 0.5))]);
        bench.pass(MAIN, press(Key::ArrowLeft));
        let marked = bench.app.cursor.unwrap().moment.unwrap();
        let edge = |bench: &Bench| bench.feed_lock().live.view().edge;
        for (after, seen) in [(0.0, false), (1.0, true)] {
            let place = bench.feed_lock().live.view().timeline.find(marked);
            let crate::time::Place::At(position) = place else {
                panic!("{place:?}");
            };
            let wanted = position + after;
            let now = edge(&bench);
            bench.run(Command::Pan(wanted - now));
            assert_eq!(edge(&bench), wanted);
            let (main, _) = bench.pass(MAIN, Vec::new());
            let area = plot(&main, 0);
            assert_eq!(lines(&main, area).0.len(), usize::from(seen), "{after}");
            assert_eq!(texts(&main).contains(&"Cursor is later"), !seen, "{after}");
            let reads = texts(&main).iter().any(|text| text.contains("dBFS"));
            assert_eq!(reads, seen, "{after}");
            if seen {
                // On the last pixel, and not beyond it.
                let x = lines(&main, area).0[0];
                assert!(
                    (area.right() - 1.0..area.right()).contains(&x),
                    "{x} {area:?}"
                );
            }
        }
    }

    #[test]
    fn a_trace_is_drawn_where_the_pointer_reads_it() {
        let mut bench = bench("cursor-trace");
        let mut faults = Vec::new();
        for scale in [1.0, 1.1, 1.25, 1.33333, 1.5, 1.75, 2.0] {
            bench.scale = scale;
            for points in [413.0, 700.0, 1281.0] {
                bench.size = Some(vec2(points, 611.0));
                bench.rest();
                let trace = plot(&bench.pass(MAIN, Vec::new()).0, 1);
                // The renderer rounds the corners to whole pixels.
                let left = (trace.left() * scale).round();
                let width = (trace.right() * scale).round() - left;
                for sample in [1.0, 240.0, 517.0, 958.0] {
                    let drawn = (left + sample / 960.0 * width) / scale;
                    let pointer = Event::PointerMoved(pos2(drawn, trace.center().y));
                    let (main, _) = bench.pass(MAIN, vec![pointer]);
                    let line = lines(&main, trace).0;
                    // The line has to be there at all.
                    let error = line.first().map_or(9.0, |line| (line - drawn) * scale);
                    if error.abs() > 0.05 {
                        faults.push((scale, points, sample, error));
                    }
                }
            }
        }
        assert!(faults.is_empty(), "{} {faults:?}", faults.len());
    }

    #[test]
    fn a_scope_and_a_band_point_into_the_history() {
        let mut bench = bench("cursor-scope");
        let shapes = bench.pass(MAIN, Vec::new()).0;
        let (picture, scope) = (plot(&shapes, 0), plot(&shapes, 1));
        bench.pass(MAIN, vec![Event::PointerMoved(at(scope, 0.5, 0.5))]);
        let cursor = bench.app.cursor.unwrap();
        // The trigger is a quarter into 20 ms, at sample 240.
        let frame = cursor.moment.unwrap().frame;
        assert!(frame.abs_diff(590 * 512 + 480) < 3, "{frame}");
        assert_eq!(cursor.hz, None);
        let (main, _) = bench.pass(MAIN, Vec::new());
        let (vertical, horizontal) = lines(&main, picture);
        let seconds = (END - (590 * 512 + 480) as f64) / 48_000.0;
        let expected = picture.right() - picture.width() * seconds as f32 / 12.0;
        assert!(
            (vertical[0] - expected).abs() < 1.0,
            "{vertical:?} {expected}"
        );
        assert_eq!(horizontal.len(), 0, "a waveform has no frequency");

        // The bands are at the bottom of the stereo field. The third one is 500 Hz to 1 kHz.
        bench.pass(MAIN, vec![Event::PointerGone]);
        let (field, _) = bench.pass(4, Vec::new());
        let find = |wanted: &str| {
            let mut texts = field.iter().filter_map(|shape| match &shape.shape {
                Shape::Text(text) if text.galley.text() == wanted => Some(text.pos),
                _ => None,
            });
            texts.next().expect("a label")
        };
        let band = pos2(find("500").x + 6.0, find("500").y - 20.0);
        bench.pass(4, vec![Event::PointerMoved(band)]);
        let cursor = bench.app.cursor.unwrap();
        assert_eq!((cursor.moment, cursor.hz), (None, Some([500.0, 1000.0])));
        let (main, _) = bench.pass(MAIN, Vec::new());
        assert_eq!(lines(&main, picture).1.len(), 2, "both ends of the band");
        assert!(!texts(&main).iter().any(|text| is_note(text)));
    }

    #[test]
    fn two_scopes_point_at_the_same_sample() {
        let mut bench = bench("cursor-samples");
        bench.act(Action::Freeze);
        bench.arrange(json!({ "windows": [
            { "number": 1, "root": tabs("scope") },
            { "number": 2, "root": tabs("scope") },
        ] }));
        bench.app.document.settings.analysis.scope_ms = 1.0;
        bench.size = Some(vec2(1100.0, 400.0));
        bench.feed(vec![EngineEvent::Scope(ScopeFrame {
            start: Stamp {
                epoch: 1,
                frame: 590 * 512,
            },
            sample_rate: 48_000,
            // The trigger lies between two samples.
            trigger: Some(12.3),
            samples: vec![[0.5, -0.5]; 48].into(),
        })]);
        bench.act(Action::Freeze);
        assert!(bench.rest());
        let plot_1 = plot(&bench.pass(MAIN, Vec::new()).0, 0);
        // The record ends a little before the picture does.
        for step in 1..=48 {
            let x = step as f32 / 50.0;
            let pointer = Event::PointerMoved(at(plot_1, x, 0.5));
            let (main, _) = bench.pass(MAIN, vec![pointer]);
            let (second, _) = bench.pass(2, Vec::new());
            let own = lines(&main, plot_1).0[0] - plot_1.left();
            let plot_2 = plot(&second, 0);
            let other = lines(&second, plot_2).0[0] - plot_2.left();
            assert!((own - other).abs() < 0.01, "{x}: {own} and {other}");
            // The nearest one of 48, except at the very ends of the record.
            let near = (own / plot_1.width() - x).abs();
            assert!(near < 1.02 / 48.0, "{x}: {near}");
        }
    }

    #[test]
    fn the_keyboard_moves_the_cursor_and_escape_hides_it() {
        let mut bench = bench("cursor-keys");
        let picture = plot(&bench.pass(MAIN, Vec::new()).0, 0);
        bench.app.workspace.focus(MAIN, panel(&bench, MAIN, 0));

        // The pointer rests on the picture all the time.
        bench.pass(MAIN, vec![Event::PointerMoved(at(picture, 0.2, 0.2))]);
        bench.pass(MAIN, press(Key::ArrowLeft));
        let start = bench.app.cursor.unwrap();
        assert!(start.by_key);
        bench.pass(MAIN, press(Key::ArrowUp));
        let higher = bench.app.cursor.unwrap();
        assert_eq!(higher.moment, start.moment);
        assert!(higher.hz.unwrap()[0] > start.hz.unwrap()[0]);
        assert!(bench.rest());
        assert_eq!(
            bench.app.cursor.map(|now| Cursor {
                found: higher.found,
                ..now
            }),
            Some(higher),
            "a resting pointer does not take over"
        );
        let (second, _) = bench.pass(2, Vec::new());
        let mel = plot(&second, 0);
        assert_eq!(lines(&second, mel).1.len(), 1);

        // Across the gap, one step after the other, without ever pointing into it.
        let mut frames = Vec::new();
        for _ in 0..70 {
            bench.pass(MAIN, press(Key::ArrowRight));
            frames.push(bench.app.cursor.unwrap().moment.unwrap().frame / 512);
        }
        assert!(frames.is_sorted());
        assert!(
            frames[0] < 400 && *frames.last().unwrap() > 410,
            "{frames:?}"
        );
        assert!(!frames.iter().any(|row| (400..410).contains(row)));
        assert!(*frames.last().unwrap() < 600);

        bench.pass(MAIN, press(Key::Escape));
        assert_eq!(bench.app.cursor, None);
        assert!(bench.rest());

        // The pointer takes over as soon as it moves.
        bench.pass(MAIN, press(Key::ArrowLeft));
        assert!(bench.app.cursor.unwrap().by_key);
        bench.pass(MAIN, vec![Event::PointerMoved(at(picture, 0.7, 0.2))]);
        assert!(!bench.app.cursor.unwrap().by_key);
        assert!(bench.app.obstacle(Action::HideCursor, MAIN).is_none());
        // Meters have nothing to move along.
        let obstacle = |bench: &Bench| bench.app.obstacle(Action::Cursor(Side::Left), 2);
        bench.app.workspace.focus(2, panel(&bench, 2, 0));
        assert_eq!(obstacle(&bench), None);
        bench.app.workspace.focus(2, panel(&bench, 2, 1));
        assert!(obstacle(&bench).unwrap().contains("spectrogram"));
    }

    fn spans(bench: &Bench) -> Vec<f32> {
        let panels = bench.app.workspace.panels();
        panels.filter_map(|panel| panel.view.span()).collect()
    }

    /// Notches of a wheel, in points.
    fn wheel(delta: Vec2) -> Event {
        turn(delta, Modifiers::NONE)
    }

    fn turn(delta: Vec2, modifiers: Modifiers) -> Event {
        Event::MouseWheel {
            unit: eframe::egui::MouseWheelUnit::Line,
            delta: delta / 40.0,
            phase: eframe::egui::TouchPhase::Move,
            source: eframe::egui::MouseWheelSource::Unknown,
            modifiers,
        }
    }

    fn undo() -> Vec<Event> {
        let mut events = press(Key::Z);
        for event in &mut events {
            if let Event::Key { modifiers, .. } = event {
                *modifiers = Modifiers::CTRL;
            }
        }
        events
    }

    /// More of the signal: rows from `from` on.
    fn more(bench: &mut Bench, from: u64) {
        let rows = (from..from + 100).map(|at| EngineEvent::Spectrum(row(1, at * 512, -30.0)));
        bench.feed(rows.collect());
    }

    #[test]
    fn a_picture_that_is_connecting_is_not_frozen() {
        let mut bench = bench("connecting");
        bench.act(Action::Freeze);
        let connecting = EngineEvent::Status(klangbild_core::Status::Connecting);
        bench.feed(vec![connecting]);
        bench.act(Action::Freeze);
        assert!(!bench.app.is_frozen());
        assert!(bench.notice().contains("running"), "{}", bench.notice());
        // Then the source is there, and nothing says that it is connecting.
        bench.feed(vec![
            running("output:2.1", 2, Channels::Stereo),
            EngineEvent::Spectrum(row(2, 1024, -30.0)),
        ]);
        bench.act(Action::Freeze);
        assert!(bench.app.is_frozen());
        let (main, _) = bench.pass(MAIN, Vec::new());
        assert!(!texts(&main).iter().any(|text| text.contains("Connecting")));
    }

    #[test]
    fn freezing_holds_linked_panels_everywhere_and_nothing_else() {
        let mut bench = bench("link-freeze");
        let edge = |bench: &Bench, linked: bool| {
            let feed = bench.feed_lock();
            let signal = feed.live.seen(linked);
            (
                signal.edge,
                signal
                    .ring(Default::default(), Layer::Stft)
                    .lock()
                    .unwrap()
                    .total(),
            )
        };
        let own = panel(&bench, 2, 0);
        let held = edge(&bench, true);

        // The history goes on behind the picture, and an unlinked panel shows it.
        bench.app.workspace.focus(2, own);
        bench.pass(2, press(Key::L));
        assert!(!bench.app.workspace.panel_mut(own).unwrap().linked);
        more(&mut bench, 600);
        for _ in 0..80 {
            bench.pass(2, Vec::new());
        }
        assert_eq!(edge(&bench, true), held);
        assert_eq!(edge(&bench, false).1, held.1 + 100);
        assert!(edge(&bench, false).0 > held.0 + 90.0 * 512.0);
        let (_, running) = bench.pass(2, Vec::new());
        // It has to catch up with the change of the layout first.
        for _ in 0..5 {
            bench.pass(MAIN, Vec::new());
        }
        let (_, still) = bench.pass(MAIN, Vec::new());
        assert!(running < Duration::from_millis(50), "{running:?}");
        assert!(still > Duration::from_millis(500), "{still:?}");
        let (second, _) = bench.pass(2, Vec::new());
        assert!(texts(&second).contains(&"live"), "in its header");
        assert!(texts(&second).contains(&"now"));
        assert!(texts(&bench.pass(MAIN, Vec::new()).0).contains(&"frozen"));

        // Its cursor is its own, too.
        let mel = plot(&second, 0);
        bench.pass(2, vec![Event::PointerMoved(at(mel, 0.5, 0.5))]);
        assert!(bench.app.cursor.is_some());
        let (main, _) = bench.pass(MAIN, Vec::new());
        assert_eq!(lines(&main, plot(&main, 0)), (vec![], vec![]));
        bench.pass(2, vec![Event::PointerGone]);

        // Linked again it stands still with the others, and undo takes the link back.
        bench.pass(2, press(Key::L));
        bench.settle();
        assert!(bench.rest(), "everything stands still again");
        assert!(texts(&bench.pass(2, Vec::new()).0).contains(&"frozen"));
        bench.act(Action::Undo);
        assert!(!bench.app.workspace.panel_mut(own).unwrap().linked);
        bench.act(Action::Redo);

        bench.act(Action::Freeze);
        assert_eq!(edge(&bench, true).1, held.1 + 100, "nothing was lost");
    }

    #[test]
    fn the_wheel_changes_the_time_of_all_linked_panels() {
        let mut bench = bench("link-zoom");
        let picture = plot(&bench.pass(MAIN, Vec::new()).0, 0);
        assert_eq!(
            spans(&bench),
            [12.0, 5.0],
            "files keep the spans they were saved with"
        );
        let pointer = at(picture, 0.7, 0.5);
        bench.pass(MAIN, vec![Event::PointerMoved(pointer)]);
        let moment = bench.app.cursor.unwrap().moment.unwrap();
        assert!(bench.rest());

        bench.pass(MAIN, vec![wheel(vec2(0.0, 120.0))]);
        for _ in 0..30 {
            bench.pass(MAIN, Vec::new());
        }
        let zoomed = spans(&bench);
        assert!(zoomed[0] < 10.0 && zoomed[0] == zoomed[1], "{zoomed:?}");
        // The moment under the pointer stayed there.
        let now = bench.app.cursor.unwrap().moment.unwrap();
        assert_eq!(now.era, moment.era);
        assert!(
            now.frame.abs_diff(moment.frame) < 1024,
            "{now:?} {moment:?}"
        );
        assert!(bench.is_asked(2));
        assert!(!bench.is_asked(3), "a file audit has no time span");
        bench.settle();
        assert!(bench.rest());

        // One turn of the wheel is one step to undo.
        bench.act(Action::Undo);
        assert_eq!(spans(&bench), [12.0, 5.0]);
        bench.act(Action::Redo);
        assert_eq!(spans(&bench), zoomed);
        assert!(bench.rest());

        // Sideways it looks through the frozen picture, but never past its end.
        let edge = |bench: &Bench| bench.feed_lock().live.view().edge;
        let newest = edge(&bench);
        bench.pass(MAIN, vec![wheel(vec2(200.0, 0.0))]);
        for _ in 0..30 {
            bench.pass(MAIN, Vec::new());
        }
        assert!(edge(&bench) < newest - 10.0 * 512.0);
        assert!(bench.is_asked(2) && !bench.is_asked(3));
        bench.pass(MAIN, vec![wheel(vec2(-900.0, 0.0))]);
        for _ in 0..30 {
            bench.pass(MAIN, Vec::new());
        }
        assert_eq!(edge(&bench), bench.feed_lock().live.newest_edge(true));
    }

    #[test]
    fn what_the_cursor_says_covers_nothing_and_is_not_cut_off() {
        let mut bench = bench("cursor-room");
        let heights = (200..460).step_by(20).map(|height| (420.0, height as f32));
        let widths = [150.0, 230.0, 900.0].map(|width| (width, 260.0));
        for (width, height) in widths.into_iter().chain(heights) {
            bench.arrange(json!({ "windows": [
                { "number": 1, "root": tabs("spectrogram") },
                { "number": 2, "root": tabs("meters") },
            ] }));
            bench.size = Some(vec2(width, height));
            assert!(bench.rest());
            let picture = plot(&bench.pass(MAIN, Vec::new()).0, 0);
            let pointer = Event::PointerMoved(at(picture, 0.7, 0.1));
            let (main, _) = bench.pass(MAIN, vec![pointer]);
            let reading = main.iter().find_map(|shape| match &shape.shape {
                Shape::Text(text) if text.galley.text().contains("dBFS") => {
                    Some(text.galley.rect.translate(text.pos.to_vec2()))
                }
                _ => None,
            });
            let reading = reading.expect("a readout");
            assert!(
                picture.contains_rect(reading),
                "{width}: {reading:?} {picture:?}"
            );

            let (second, _) = bench.pass(2, Vec::new());
            let place = |shape: &ClippedShape| match &shape.shape {
                Shape::Text(text) if !text.galley.text().is_empty() => Some((
                    text.galley.text().to_owned(),
                    text.galley
                        .mesh_bounds
                        .translate(text.pos.to_vec2())
                        .intersect(shape.clip_rect),
                )),
                _ => None,
            };
            let places: Vec<_> = second.iter().filter_map(place).collect();
            let caption = places.iter().find(|(text, _)| is_note(text));
            let caption = caption.expect("it says so").1;
            for (text, at) in places
                .iter()
                .filter(|(_, at)| at.is_positive() && *at != caption)
            {
                assert!(
                    !at.intersects(caption),
                    "{width} x {height}: it covers {text:?}"
                );
            }
            bench.pass(MAIN, vec![Event::PointerGone]);
        }
    }

    #[test]
    fn notches_of_one_turn_are_undone_together() {
        let mut bench = bench("link-turn");
        let picture = plot(&bench.pass(MAIN, Vec::new()).0, 0);
        bench.pass(MAIN, vec![Event::PointerMoved(at(picture, 0.7, 0.5))]);
        let turn = |bench: &mut Bench| {
            for _ in 0..3 {
                bench.pass(MAIN, vec![wheel(vec2(0.0, 60.0))]);
                // The display is far faster than a hand.
                for _ in 0..12 {
                    bench.pass(MAIN, Vec::new());
                }
            }
            bench.settle();
            spans(bench)
        };
        let first = turn(&mut bench);
        // After a pause it is another step.
        for _ in 0..40 {
            bench.pass(MAIN, Vec::new());
        }
        let second = turn(&mut bench);
        assert!(second[0] < first[0] && first[0] < 12.0);
        bench.act(Action::Undo);
        assert_eq!(spans(&bench), first);
        bench.act(Action::Undo);
        assert_eq!(spans(&bench), [12.0, 5.0]);
    }

    #[test]
    fn undo_ends_a_wheel_that_is_still_gliding() {
        for delay in [0, 1, 5, 10, 50] {
            let mut bench = bench(&format!("link-glide-{delay}"));
            let picture = plot(&bench.pass(MAIN, Vec::new()).0, 0);
            bench.pass(MAIN, vec![Event::PointerMoved(at(picture, 0.7, 0.3))]);
            let edge = |bench: &Bench| bench.feed_lock().live.view().edge;
            let before = edge(&bench);
            // It zooms and pans at once.
            bench.pass(MAIN, vec![wheel(vec2(80.0, 120.0))]);
            assert_ne!(spans(&bench), [12.0, 5.0]);
            for _ in 0..delay {
                bench.pass(MAIN, Vec::new());
            }
            bench.pass(MAIN, undo());
            let lifted = Event::MouseWheel {
                unit: eframe::egui::MouseWheelUnit::Point,
                delta: Vec2::ZERO,
                phase: eframe::egui::TouchPhase::End,
                source: eframe::egui::MouseWheelSource::Unknown,
                modifiers: Modifiers::NONE,
            };
            bench.pass(MAIN, vec![lifted]);
            bench.settle();
            assert!(bench.rest());
            assert_eq!(spans(&bench), [12.0, 5.0], "after {delay} passes");
            assert_eq!(edge(&bench), before, "after {delay} passes");
            assert!(bench.app.history.can_redo(), "after {delay} passes");
            // The next movement counts again, and is a step of its own.
            bench.pass(MAIN, vec![wheel(vec2(0.0, 60.0))]);
            bench.settle();
            assert!(spans(&bench)[0] < 12.0);
            bench.act(Action::Undo);
            assert!(bench.rest());
            assert_eq!((spans(&bench), edge(&bench)), (vec![12.0, 5.0], before));
        }
    }

    /// A picture with that channel, one row for each hop.
    pub fn channel(kind: &str, channel: &str) -> serde_json::Value {
        let settings = json!({ "channel": channel });
        json!({ "tabs": [{ "kind": kind, "settings": settings }], "active": 0 })
    }

    /// What the engine was asked for, in a fixed order.
    pub fn observed(bench: &Bench) -> Vec<Projection> {
        let feed = bench.feed_lock();
        let asked = feed.observed().map(|it| it.spectra.clone());
        asked.unwrap_or_default()
    }

    pub fn rows(
        epoch: u64,
        rows: std::ops::Range<u64>,
        levels: &[(Projection, f32)],
    ) -> Vec<EngineEvent> {
        let row = |index| EngineEvent::Spectrum(row_of(epoch, 1024 + index * 512, levels));
        rows.map(row).collect()
    }

    #[test]
    fn a_picture_says_which_channel_it_is() {
        use Projection::{Left, Side, Stereo};
        let names = ["Stereo", "Left", "Right", "Mid", "Side", "Mono"];
        let mut bench = Bench::new("channel-names");
        let levels = [(Stereo, -10.0), (Left, -20.0), (Side, -30.0)];
        for headers in [Headers::Shown, Headers::Hover, Headers::Hidden] {
            bench.app.document.settings.appearance.headers = headers;
            bench.arrange(json!({ "windows": [
                { "number": 1, "root": split("column", channel("spectrogram", "side"), tabs("mel")) },
                { "number": 2, "root": split("column", channel("mel", "left"), channel("scope", "mid")) },
            ] }));
            bench.feed(vec![running("output:1.5", 1, Channels::Stereo)]);
            bench.feed(rows(1, 0..600, &levels));
            for _ in 0..80 {
                bench.pass(MAIN, Vec::new());
                bench.pass(2, Vec::new());
            }
            assert_eq!(observed(&bench), [Stereo, Left, Side]);
            let shown = headers == Headers::Shown;
            let (main, _) = bench.pass(MAIN, Vec::new());
            let (other, _) = bench.pass(2, Vec::new());
            let (main_texts, other_texts) = (texts(&main), texts(&other));
            // Once and not twice, in the header or else in the picture. The dock draws a header that
            // nobody can see as well.
            if shown {
                assert!(main_texts.contains(&"Side \u{b7} Spectrogram"));
                assert!(other_texts.contains(&"Left \u{b7} Mel"));
                assert!(other_texts.contains(&"Mid \u{b7} Oscilloscope"));
            }
            assert_eq!(
                main_texts.contains(&"Side"),
                !shown,
                "{headers:?} {main_texts:?}"
            );
            assert_eq!(other_texts.contains(&"Left"), !shown);
            // The oscilloscope names its trace anyway.
            assert!(other_texts.contains(&"Mid"), "{other_texts:?}");

            // The reading at the pointer, and the one at the linked cursor in the same way.
            let side = plot(&main, 0);
            bench.pass(MAIN, vec![Event::PointerMoved(at(side, 0.6, 0.5))]);
            let (main, _) = bench.pass(MAIN, Vec::new());
            let is_side =
                |text: &&str| text.starts_with("Side   ") && text.contains("\u{2212}30.0 dBFS");
            assert!(texts(&main).iter().any(is_side), "{:?}", texts(&main));
            bench.pass(MAIN, press(Key::ArrowLeft));
            let (main, _) = bench.pass(MAIN, Vec::new());
            assert!(texts(&main).iter().any(is_side));
            // The usual one looks as it always did.
            let mel = plot(&main, 1);
            bench.pass(MAIN, vec![Event::PointerMoved(at(mel, 0.6, 0.5))]);
            let (main, _) = bench.pass(MAIN, Vec::new());
            let reading = texts(&main)
                .into_iter()
                .find(|text| text.contains("dB in band"));
            let reading = reading.unwrap();
            assert!(reading.contains("\u{2212}10.0 dB"), "{reading}");
            assert!(
                !names.iter().any(|name| reading.contains(name)),
                "{reading}"
            );
            assert!(!texts(&main).contains(&"Stereo"));
            bench.pass(MAIN, vec![Event::PointerGone]);
        }
    }

    #[test]
    fn time_without_an_analysis_of_a_channel_says_so() {
        use Projection::{Side, Stereo};
        let mut bench = Bench::new("channel-late");
        bench.arrange(json!({ "windows": [{ "number": 1, "root": tabs("spectrogram") }] }));
        bench.feed(vec![running("output:1.5", 1, Channels::Stereo)]);
        bench.feed(rows(1, 0..600, &[(Stereo, -10.0)]));
        let run = |bench: &mut Bench| (0..80).for_each(|_| drop(bench.pass(MAIN, Vec::new())));
        run(&mut bench);
        let picture = panel(&bench, MAIN, 0);
        bench.app.workspace.focus(MAIN, picture);
        let read = |bench: &mut Bench, x: f32| {
            let area = plot(&bench.pass(MAIN, Vec::new()).0, 0);
            bench.pass(MAIN, vec![Event::PointerMoved(at(area, x, 0.5))]);
            let (main, _) = bench.pass(MAIN, Vec::new());
            let texts = texts(&main).into_iter().map(str::to_owned);
            texts.collect::<Vec<_>>()
        };
        let has = |texts: &[String], wanted: &str| texts.iter().any(|text| text.contains(wanted));
        assert!(!has(&read(&mut bench, 0.9), "analysed"));

        bench.act(Action::Channel(ChannelMode::Side));
        assert_eq!(observed(&bench), [Side]);
        let texts = read(&mut bench, 0.9);
        assert!(has(&texts, "Side was not analysed"), "{texts:?}");
        assert!(has(&texts, "   not analysed"), "{texts:?}");
        assert!(!has(&texts, "dBFS"), "no level is made up: {texts:?}");
        // From now on it is there, next to the part that never was.
        bench.feed(rows(1, 600..1000, &[(Side, -40.0)]));
        run(&mut bench);
        assert!(has(&read(&mut bench, 0.9), "\u{2212}40.0 dBFS"));
        let texts = read(&mut bench, 0.3);
        assert!(has(&texts, "Side was not analysed") && has(&texts, "   not analysed"));

        // Undo brings the channel back, and with it what is known of it.
        bench.rest();
        bench.act(Action::Undo);
        run(&mut bench);
        assert_eq!(
            bench
                .app
                .workspace
                .panel_mut(picture)
                .unwrap()
                .view
                .channel(),
            Some(ChannelMode::Stereo)
        );
        assert_eq!(observed(&bench), [Stereo]);
        assert!(has(&read(&mut bench, 0.3), "\u{2212}10.0 dBFS"));
        assert!(has(&read(&mut bench, 0.9), "Stereo was not analysed"));
        bench.act(Action::Redo);
        assert_eq!(
            bench
                .app
                .workspace
                .panel_mut(picture)
                .unwrap()
                .view
                .channel(),
            Some(ChannelMode::Side)
        );

        // The same in a held picture: what was not analysed before stays so.
        bench.act(Action::Freeze);
        bench.feed(rows(1, 1000..1400, &[(Projection::Mid, -50.0)]));
        bench.act(Action::Channel(ChannelMode::Mid));
        assert_eq!(observed(&bench), [Projection::Mid]);
        assert!(has(&read(&mut bench, 0.5), "Mid was not analysed"));
    }

    #[test]
    fn hints_about_a_channel_fit_into_narrow_panels() {
        let mut bench = Bench::new("channel-narrow");
        bench.arrange(json!({ "windows": [{ "number": 1, "root": channel("mel", "side") }] }));
        bench.feed(vec![running("output:1.5", 1, Channels::Stereo)]);
        bench.feed(rows(1, 0..1200, &[(Projection::Stereo, -10.0)]));
        for width in [170.0, 230.0, 330.0, 700.0] {
            bench.size = Some(vec2(width, 400.0));
            bench.rest();
            for _ in 0..80 {
                bench.pass(MAIN, Vec::new());
            }
            let (shapes, _) = bench.pass(MAIN, Vec::new());
            let area = plot(&shapes, 0);
            let hint = shapes.iter().find_map(|shape| match &shape.shape {
                Shape::Text(text) if text.galley.text().contains("Side was not") => {
                    Some(text.galley.rect.translate(text.pos.to_vec2()))
                }
                _ => None,
            });
            let Some(hint) = hint else {
                assert!(area.width() < 90.0, "{width}: nothing said");
                continue;
            };
            assert!(area.contains_rect(hint), "{width}: {hint:?} {area:?}");
        }
    }

    #[test]
    fn a_mono_source_offers_no_other_channel() {
        use Projection::{Side, Stereo};
        let mut bench = Bench::new("channel-mono");
        let window = |tabs| json!({ "windows": [{ "number": 1, "root": tabs }] });
        bench.arrange(window(channel("spectrogram", "side")));
        bench.feed(vec![running("output:1.5", 1, Channels::Stereo)]);
        bench.feed(rows(1, 0..300, &[(Side, -30.0)]));
        bench.feed(vec![running("input:1.5", 2, Channels::Mono)]);
        bench.feed(rows(2, 0..300, &[(Stereo, -10.0)]));
        for _ in 0..80 {
            bench.pass(MAIN, Vec::new());
        }
        let picture = panel(&bench, MAIN, 0);
        bench.app.workspace.focus(MAIN, picture);
        let (main, _) = bench.pass(MAIN, Vec::new());
        assert!(texts(&main).contains(&"Side, Mono \u{b7} Spectrogram"));
        // Each moment is named after its own source.
        let area = plot(&main, 0);
        for (x, name, level) in [(0.9, "Mono   ", "10.0"), (0.6, "Side   ", "30.0")] {
            bench.pass(MAIN, vec![Event::PointerMoved(at(area, x, 0.5))]);
            let (main, _) = bench.pass(MAIN, Vec::new());
            let reading = texts(&main).into_iter().find(|text| text.contains("dBFS"));
            let reading = reading.unwrap();
            assert!(
                reading.starts_with(name) && reading.contains(level),
                "{reading}"
            );
        }
        // As soon as nothing else is in view there is no choice.
        bench.feed(rows(2, 300..1300, &[(Stereo, -10.0)]));
        for _ in 0..80 {
            bench.pass(MAIN, Vec::new());
        }
        let (main, _) = bench.pass(MAIN, Vec::new());
        assert!(texts(&main).contains(&"Mono \u{b7} Spectrogram"));
        let reason = Some("This source has only one channel");
        for entry in crate::action::ACTIONS {
            if matches!(entry.action, Action::Channel(_)) {
                assert_eq!(bench.app.obstacle(entry.action, MAIN), reason);
                bench.act(entry.action);
            }
        }
        // The choice waits for a source with two channels.
        let own = |bench: &mut Bench| {
            bench
                .app
                .workspace
                .panel_mut(picture)
                .unwrap()
                .view
                .channel()
        };
        assert_eq!(own(&mut bench), Some(ChannelMode::Side));
        bench.feed(vec![running("output:1.5", 3, Channels::Stereo)]);
        bench.pass(MAIN, Vec::new());
        assert_eq!(
            bench.app.obstacle(Action::Channel(ChannelMode::Mid), MAIN),
            None
        );
        // Nothing of it is in view yet.
        let title = |bench: &mut Bench, wanted: &str| {
            let (main, _) = bench.pass(MAIN, Vec::new());
            assert!(texts(&main).contains(&wanted), "{:?}", texts(&main));
        };
        title(&mut bench, "Mono \u{b7} Spectrogram");
        bench.feed(rows(3, 0..300, &[(Side, -30.0)]));
        for _ in 0..80 {
            bench.pass(MAIN, Vec::new());
        }
        title(&mut bench, "Side, Mono \u{b7} Spectrogram");
    }

    /// The reading at a place in a picture, without moving the pointer there for good.
    fn reading(bench: &mut Bench, window: u32, index: usize, [x, y]: [f32; 2]) -> String {
        let area = plot(&bench.pass(window, Vec::new()).0, index);
        bench.pass(window, vec![Event::PointerMoved(at(area, x, y))]);
        let (shapes, _) = bench.pass(window, Vec::new());
        let mut texts = texts(&shapes).into_iter();
        let text = texts.find(|text| {
            let ends = ["Hz   ", "Hz\n", "cents)   ", "cents)\n"];
            ends.iter().any(|end| text.contains(end))
        });
        let text = text.unwrap_or_default().replace('\n', "   ");
        bench.pass(window, vec![Event::PointerGone]);
        text
    }

    /// Where exactly this text is on screen.
    pub fn placed(shapes: &[ClippedShape], wanted: &str) -> Vec<Rect> {
        let place = |shape: &ClippedShape| match &shape.shape {
            Shape::Text(text) if text.galley.text() == wanted => {
                Some(text.galley.rect.translate(text.pos.to_vec2()))
            }
            _ => None,
        };
        shapes.iter().filter_map(place).collect()
    }

    pub fn named(label: &str, epoch: u64, channels: Channels) -> EngineEvent {
        let mut event = running(&format!("output:{epoch}.5"), epoch, channels);
        if let EngineEvent::Status(klangbild_core::Status::Running { label: old, .. }) = &mut event
        {
            label.clone_into(old);
        }
        event
    }

    #[test]
    fn names_are_about_what_is_in_view() {
        use Projection::{Right, Side, Stereo};
        let picture = |kind: &str, name: &str, seconds: f32| {
            let settings = json!({ "channel": name, "seconds": seconds });
            json!({ "tabs": [{ "kind": kind, "settings": settings }], "active": 0 })
        };
        let arrange = |bench: &mut Bench, seconds| {
            let pictures = [("spectrogram", "side"), ("mel", "right")];
            let [first, second] = pictures.map(|(kind, name)| picture(kind, name, seconds));
            let root = split(
                "column",
                split("column", first, second),
                channel("scope", "mid"),
            );
            bench.arrange(json!({ "windows": [{ "number": 1, "root": root }] }));
        };
        let cases = [Headers::Shown, Headers::Hover, Headers::Hidden]
            .map(|headers| [(headers, 900.0), (headers, 250.0), (headers, 180.0)]);
        for (headers, width) in cases.into_iter().flatten() {
            let what = format!("{headers:?}, {width}");
            let mut bench = Bench::new("channel-in-view");
            bench.app.document.settings.appearance.headers = headers;
            bench.size = Some(vec2(width, 800.0));
            arrange(&mut bench, 12.0);
            bench.feed(vec![named("Old mic", 1, Channels::Mono)]);
            bench.feed(rows(1, 0..1200, &[(Stereo, -17.0)]));
            bench.feed(vec![named("Player", 2, Channels::Stereo)]);
            bench.feed(rows(2, 0..400, &[(Side, -47.0), (Right, -57.0)]));
            let first = panel(&bench, MAIN, 0);
            bench.app.workspace.focus(MAIN, first);
            bench.act(Action::Freeze);
            let look = |bench: &mut Bench, edge: Option<f64>, seconds: f64| {
                let mut feed = bench.feed_lock();
                let edge = edge.unwrap_or(feed.live.view().timeline.end());
                feed.live.look_at(edge, seconds * 48_000.0);
                drop(feed);
                bench.pass(MAIN, Vec::new());
                bench.pass(MAIN, Vec::new()).0
            };
            let titled = headers == Headers::Shown;
            let choice = Action::Channel(ChannelMode::Left);

            // Both ends of the earlier source are outside.
            let shapes = look(&mut bench, Some(600_000.0), 12.0);
            let found = texts(&shapes);
            let wrong = |text: &&&str| {
                text.contains("Side") || text.starts_with("Right") && !text.contains("click")
            };
            assert_eq!(found.iter().find(wrong), None, "{what}");
            for title in ["Mono \u{b7} Spectrogram", "Mono \u{b7} Mel"] {
                assert!(!titled || found.contains(&title), "{what}: {found:?}");
            }
            let names = found.iter().filter(|text| **text == "Mono").count();
            assert_eq!(names, if titled { 0 } else { 2 }, "{what}: {found:?}");
            // The oscilloscope has the newest trace, wherever the pictures are.
            if titled {
                assert!(found.contains(&"Mid \u{b7} Oscilloscope"), "{what}");
            }
            let plots = [0, 1].map(|index| plot(&shapes, index));
            let sources = placed(&shapes, "Old mic");
            assert_eq!(sources.len(), 2, "{what}: {found:?}");
            for (plot, source) in plots.iter().zip(&sources) {
                assert!(
                    plot.expand2(vec2(0.0, 20.0)).contains_rect(*source),
                    "{what}"
                );
            }
            assert_eq!(bench.app.obstacle(choice, MAIN), None, "{what}");

            // Parts of both.
            let shapes = look(&mut bench, None, 12.0);
            let found = texts(&shapes);
            for title in ["Side, Mono \u{b7} Spectrogram", "Right, Mono \u{b7} Mel"] {
                assert!(!titled || found.contains(&title), "{what}: {found:?}");
            }
            let plots = [0, 1].map(|index| plot(&shapes, index));
            // The newer one has 4.3 of the 12 seconds.
            for (plot, own) in plots.iter().zip(["Side", "Right"]) {
                let border = plot.right() - 0.36 * plot.width();
                let inside = |text| {
                    let places = placed(&shapes, text).into_iter();
                    places
                        .filter(|it| plot.contains_rect(*it))
                        .collect::<Vec<_>>()
                };
                let (own_name, mono) = (inside(own), inside("Mono"));
                if width > 200.0 {
                    let [own_name, mono] = [&own_name, &mono].map(|it| it.first().unwrap());
                    assert!(own_name.left() > border && mono.right() < border, "{what}");
                } else if !titled {
                    let both = inside(&format!("{own}, Mono"));
                    assert!(own_name.len() + both.len() == 1, "{what}: {found:?}");
                }
            }

            // Only the newer one.
            arrange(&mut bench, 2.0);
            let shapes = look(&mut bench, None, 2.0);
            let found = texts(&shapes);
            let old = |text: &&&str| text.contains("Mono") || text.contains("Old mic");
            assert_eq!(found.iter().find(old), None, "{what}");
            let title = "Side \u{b7} Spectrogram";
            assert!(!titled || found.contains(&title), "{what}: {found:?}");
        }
    }

    #[test]
    fn looking_back_is_told_by_the_toolbar_and_by_views_without_a_history() {
        use Projection::Stereo;
        let mut bench = Bench::new("look-back");
        let root = split("column", tabs("spectrogram"), tabs("meters"));
        bench.arrange(json!({ "windows": [{ "number": 1, "root": root }] }));
        let meters = |epoch, frame| {
            EngineEvent::Meters(Meters {
                end: Stamp { epoch, frame },
                ..Meters::default()
            })
        };
        bench.feed(vec![named("Old mic", 1, Channels::Mono)]);
        bench.feed(rows(1, 0..1200, &[(Stereo, -17.0)]));
        bench.feed(vec![named("Player", 2, Channels::Stereo)]);
        bench.feed(rows(2, 0..300, &[(Stereo, -47.0)]));
        bench.feed(vec![meters(2, 1024 + 299 * 512 + 1024)]);
        bench.act(Action::Freeze);
        let look = |bench: &mut Bench, back: f64| {
            let mut feed = bench.feed_lock();
            let edge = feed.live.view().timeline.end() - back;
            feed.live.look_at(edge, 576_000.0);
            drop(feed);
            bench.pass(MAIN, Vec::new());
            let (shapes, _) = bench.pass(MAIN, Vec::new());
            let texts = texts(&shapes).into_iter().map(str::to_owned);
            texts.collect::<Vec<_>>()
        };
        let has = |texts: &[String], wanted: &str| texts.iter().any(|text| text == wanted);
        // The newest part, as always.
        let newest = look(&mut bench, 0.0);
        assert!(has(&newest, "Frozen") && has(&newest, "48 kHz stereo"));
        assert!(!has(&newest, "at end") && !has(&newest, "held at end"));
        // Only the earlier source. What runs now has another format.
        let earlier = look(&mut bench, 170_000.0);
        assert!(has(&earlier, "Frozen: Old mic, end: Player"), "{earlier:?}");
        assert!(!has(&earlier, "48 kHz stereo"), "{earlier:?}");
        let told = has(&earlier, "at end") || has(&earlier, "held at end");
        assert!(told, "the meters are not about the picture: {earlier:?}");
        // Something of both.
        let both = look(&mut bench, 50_000.0);
        assert!(
            has(&both, "Frozen") && has(&both, "48 kHz stereo"),
            "{both:?}"
        );
    }

    #[test]
    fn the_toolbar_is_about_the_panels_on_screen() {
        use Projection::Stereo;
        let mut bench = Bench::new("toolbar-shown");
        let mut both = tabs("meters");
        let hidden = tabs("mel")["tabs"][0].clone();
        both["tabs"].as_array_mut().unwrap().push(hidden);
        let right = split("column", both, tabs("scope"));
        bench.arrange(json!({ "windows": [
            { "number": 1, "root": split("row", tabs("spectrogram"), right) },
            { "number": 2, "root": tabs("mel") },
        ] }));
        for (epoch, name) in [(1, "Player"), (2, "Mic"), (3, "DAW")] {
            bench.feed(vec![named(name, epoch, Channels::Stereo)]);
            bench.feed(rows(epoch, 0..300, &[(Stereo, -17.0)]));
        }
        let end = Stamp {
            epoch: 3,
            frame: 1024 + 299 * 512,
        };
        bench.feed(vec![
            EngineEvent::Meters(Meters {
                end,
                ..Meters::default()
            }),
            EngineEvent::Scope(ScopeFrame {
                start: Stamp {
                    frame: end.frame - 960,
                    ..end
                },
                sample_rate: 48_000,
                trigger: None,
                samples: vec![[0.5, -0.5]; 960].into(),
            }),
        ]);
        bench.act(Action::Freeze);
        // Every window has a pass, as after any change in the app.
        let told = |bench: &mut Bench| {
            bench.pass(2, Vec::new());
            bench.pass(MAIN, Vec::new());
            let (shapes, _) = bench.pass(MAIN, Vec::new());
            let texts = texts(&shapes);
            let is_state = |text: &&&str| text.starts_with("Frozen") || text.starts_with("Linked");
            let state = texts.iter().find(is_state);
            let format = texts.contains(&"48 kHz stereo");
            (state.map(|text| (*text).to_owned()), format)
        };
        let is = |text: &str, format| (Some(text.to_owned()), format);
        let maximized = |bench: &mut Bench, index| {
            let id = panel(bench, MAIN, index);
            bench.app.workspace.focus(MAIN, id);
            bench.act(Action::Maximize);
            let shown = told(bench);
            bench.act(Action::Maximize);
            shown
        };
        let look = |bench: &mut Bench, back: f64, seconds: f32| {
            let panels = bench.app.workspace.panels().map(|panel| panel.id);
            for id in panels.collect::<Vec<_>>() {
                let panel = bench.app.workspace.panel_mut(id).unwrap();
                if let Some(span) = panel.view.span_mut() {
                    *span = seconds;
                }
            }
            let mut feed = bench.feed_lock();
            let edge = feed.live.view().timeline.end() - back;
            feed.live.look_at(edge, f64::from(seconds) * 48_000.0);
        };
        let [spectrogram, meters, mel, scope] = [0, 1, 2, 3];
        // All of what follows is about the first source, the second and the last one.
        for changed in [false, true] {
            if changed {
                // Behind the hold.
                bench.feed(vec![named("Headset", 4, Channels::Stereo)]);
                bench.feed(rows(4, 0..100, &[(Stereo, -30.0)]));
            }
            // At the end and with a part of each.
            look(&mut bench, 0.0, 12.0);
            let last = if changed {
                is("Frozen: DAW", false)
            } else {
                is("Frozen", true)
            };
            let mixed = if changed {
                is("Frozen, end: DAW", false)
            } else {
                is("Frozen", true)
            };
            assert_eq!(told(&mut bench), mixed);
            assert_eq!(maximized(&mut bench, spectrogram), mixed);
            assert_eq!(maximized(&mut bench, meters), last);

            // Only the one in the middle, in all pictures.
            look(&mut bench, 200_000.0, 1.0);
            let apart = is("Frozen: Mic, end: DAW", false);
            assert_eq!(told(&mut bench), apart);
            for index in [meters, scope] {
                assert_eq!(maximized(&mut bench, index), last, "{index}, {changed}");
                assert_eq!(told(&mut bench), apart, "restored");
            }
            assert_eq!(maximized(&mut bench, spectrogram), is("Frozen: Mic", false));

            // The parts of two earlier ones are named in the picture.
            look(&mut bench, 260_000.0, 2.0);
            assert_eq!(told(&mut bench), is("Frozen, end: DAW", false));
            assert_eq!(maximized(&mut bench, spectrogram), is("Frozen", false));
        }

        // A tab in front of a picture, which another window shows as well.
        look(&mut bench, 200_000.0, 1.0);
        let picture = panel(&bench, MAIN, spectrogram);
        bench.app.workspace.focus(MAIN, picture);
        bench.act(Action::ClosePanel);
        assert_eq!(told(&mut bench), is("Frozen: DAW", false));
        let mel = panel(&bench, MAIN, mel - 1);
        bench.app.workspace.focus(MAIN, mel);
        assert_eq!(told(&mut bench), is("Frozen: Mic, end: DAW", false));
        // One that goes on is no part of what is held.
        bench.act(Action::LinkPanel);
        let unlinked = told(&mut bench).0.unwrap();
        assert_eq!(unlinked, "Linked frozen: DAW");
        bench.act(Action::LinkPanel);

        // With little room it says less, but nothing else.
        let mut said = Vec::new();
        for width in (300..1200).step_by(20) {
            bench.size = Some(vec2(width as f32, 700.0));
            said.extend(told(&mut bench).0);
        }
        said.dedup();
        assert_eq!(said, ["Frozen", "Frozen: Mic, end: DAW"]);
    }

    #[test]
    fn names_below_a_picture_leave_room_for_the_time() {
        let mut faults = Vec::new();
        for newest in [20, 60, 100, 200, 400] {
            let mut bench = Bench::new("ruler-room");
            let root = tabs("spectrogram");
            bench.arrange(json!({ "windows": [{ "number": 1, "root": root }] }));
            let levels = [(Projection::Stereo, -17.0)];
            bench.feed(vec![named("Demo microphone (mono)", 1, Channels::Mono)]);
            bench.feed(rows(1, 0..500, &levels));
            bench.feed(vec![named("Player", 2, Channels::Stereo)]);
            bench.feed(rows(2, 0..newest, &levels));
            for frozen in [false, true] {
                if frozen {
                    bench.act(Action::Freeze);
                }
                for width in (180..900).step_by(30) {
                    bench.size = Some(vec2(width as f32, 400.0));
                    for _ in 0..40 {
                        bench.pass(MAIN, Vec::new());
                    }
                    let (shapes, _) = bench.pass(MAIN, Vec::new());
                    let area = plot(&shapes, 0);
                    let ruler = Rect::from_x_y_ranges(
                        area.left()..=area.right(),
                        area.bottom() + 1.0..=area.bottom() + 21.0,
                    );
                    let places = shapes.iter().filter_map(|shape| match &shape.shape {
                        Shape::Text(text) => {
                            let place = text.galley.rect.translate(text.pos.to_vec2());
                            let below = ruler.contains(place.center());
                            below.then(|| (place, text.galley.text().to_owned()))
                        }
                        _ => None,
                    });
                    let places: Vec<_> = places.collect();
                    for (index, (place, text)) in places.iter().enumerate() {
                        let clash = |(other, _): &&(Rect, String)| {
                            place.expand2(vec2(2.0, 0.0)).intersects(*other)
                        };
                        if let Some((_, other)) = places[index + 1..].iter().find(clash) {
                            faults.push((newest, width, text.clone(), other.clone()));
                        }
                    }
                }
            }
        }
        assert!(faults.is_empty(), "{}: {:?}", faults.len(), &faults[..3]);
    }

    #[test]
    fn mid_side_hover_and_accessibility_describe_pairs_mono_and_missing() {
        use Projection::{Mid, Side, Stereo};
        for (name, channels, spectra) in [
            (
                "paired",
                Channels::Stereo,
                vec![(Mid, -3.0103), (Side, -110.0)],
            ),
            ("missing", Channels::Stereo, vec![(Mid, -3.0103)]),
            ("mono", Channels::Mono, vec![(Stereo, -15.0)]),
        ] {
            let mut bench = Bench::new(&format!("mid-side-{name}"));
            bench.ctx.enable_accesskit();
            let mut root = tabs("spectrogram");
            root["tabs"][0]["settings"] = json!({"mid_side": true, "channel": "right"});
            bench.arrange(json!({"windows": [{"number": 1, "root": root}]}));
            bench.feed(vec![named("Synthetic", 1, channels)]);
            bench.feed(rows(1, 0..1200, &spectra));
            bench.act(Action::Freeze);
            let text = reading(&mut bench, MAIN, 0, [0.8, 0.5]);
            let title = if channels == Channels::Mono {
                "Mono · Spectrogram"
            } else {
                "Mid + Side · Spectrogram"
            };
            // `reading` deliberately removes the pointer; put it back for the spoken value.
            let area = plot(&bench.pass(MAIN, Vec::new()).0, 0);
            bench.pass(MAIN, vec![Event::PointerMoved(at(area, 0.8, 0.5))]);
            let (label, value, shown) = heard(&mut bench, MAIN, title);
            assert!(label.contains("(Mid power + Side power) / 2"), "{label}");
            assert!(label.contains("Mono is neutral"), "{label}");
            match name {
                "paired" => {
                    assert!(
                        text.contains("Side share") && text.contains("6.0"),
                        "{text}"
                    );
                    assert!(
                        value.contains("Mid") && value.contains("Side share"),
                        "{value}"
                    );
                    for label in ["Mid", "Equal", "Side"] {
                        assert!(shown.iter().any(|s| s == label), "{shown:?}");
                    }
                }
                "missing" => {
                    assert!(text.contains("not analysed"), "{text}");
                    assert!(!value.contains("Side share"), "{value}");
                }
                "mono" => {
                    assert!(text.contains("M/S unavailable: mono source"), "{text}");
                    assert!(!value.contains("Side share"), "{value}");
                    assert!(
                        shown.iter().any(|s| s == "Mono · M/S unavailable"),
                        "{shown:?}"
                    );
                }
                _ => unreachable!(),
            }
        }
    }

    #[test]
    fn screen_readers_hear_what_a_plot_shows_from_when_and_at_the_cursor() {
        let mut bench = bench("spoken");
        bench.ctx.enable_accesskit();
        let hear = |bench: &mut Bench, window: u32, name: &str| {
            bench.pass(window, Vec::new());
            // The tab has the same name, but tells nothing else.
            let start = format!("{name}: ");
            let mut all = bench.spoken.iter();
            let found = all.find(|(label, _)| label.starts_with(&start)).cloned();
            found.unwrap_or_else(|| panic!("{name}: {:?}", bench.spoken))
        };
        let (label, value) = hear(&mut bench, MAIN, "Spectrogram");
        assert_eq!(label, "Spectrogram: 12 s up to the end, frozen");
        assert_eq!(value, "");
        assert_eq!(
            hear(&mut bench, 2, "Mel").0,
            "Mel: 5 s up to the end, frozen"
        );
        let scope = hear(&mut bench, MAIN, "Oscilloscope").0;
        assert_eq!(scope, "Oscilloscope: 20 ms, frozen 0.10 s before the end");
        let (label, value) = hear(&mut bench, 4, "Stereo field");
        assert_eq!(label, "Stereo field: frozen 0.01 s before the end");
        assert!(value.starts_with("Correlation "), "{value}");
        let (label, value) = hear(&mut bench, 2, "Meters");
        assert_eq!(label, "Meters: frozen 0.01 s before the end");
        assert!(
            value.contains("Integrated loudness: not enough signal"),
            "{value}"
        );

        // The reading is the one at the cursor, also if the keyboard moves it.
        let shown = reading(&mut bench, MAIN, 0, [0.5, 0.5]);
        let area = plot(&bench.pass(MAIN, Vec::new()).0, 0);
        bench.pass(MAIN, vec![Event::PointerMoved(at(area, 0.5, 0.5))]);
        assert!(shown.contains("dBFS") && shown.contains("cents"), "{shown}");
        assert_eq!(
            hear(&mut bench, MAIN, "Spectrogram").1,
            shown.replace("   ", ", ")
        );
        bench.pass(MAIN, vec![Event::PointerGone]);
        let id = panel(&bench, MAIN, 0);
        bench.app.workspace.focus(MAIN, id);
        for _ in 0..3 {
            bench.pass(MAIN, press(Key::ArrowLeft));
        }
        let before = hear(&mut bench, MAIN, "Spectrogram").1;
        bench.pass(MAIN, press(Key::ArrowLeft));
        let after = hear(&mut bench, MAIN, "Spectrogram").1;
        assert!(
            before.contains("dBFS") && after.contains("dBFS"),
            "{before}, {after}"
        );
        assert_ne!(before, after);
    }

    /// Name and value of a plot for screen readers, and what is on screen.
    pub fn heard(bench: &mut Bench, window: u32, name: &str) -> (String, String, Vec<String>) {
        let (shapes, _) = bench.pass(window, Vec::new());
        let start = format!("{name}: ");
        let mut all = bench.spoken.iter();
        let found = all.find(|(label, _)| label.starts_with(&start)).cloned();
        let (label, value) = found.unwrap_or_else(|| panic!("{name}: {:?}", bench.spoken));
        let shown = texts(&shapes).into_iter().map(str::to_owned).collect();
        (label, value, shown)
    }

    #[test]
    fn screen_readers_hear_that_an_old_trace_is_old() {
        let mut bench = Bench::new("spoken-trigger");
        bench.ctx.enable_accesskit();
        bench.arrange(json!({ "windows": [{ "number": 1, "root": tabs("scope") }] }));
        // Before the first trace, both say what it waits for.
        bench.feed(vec![running("output:1.5", 1, Channels::Stereo)]);
        let (label, _, shown) = heard(&mut bench, MAIN, "Oscilloscope");
        assert!(
            shown.contains(&"Waiting for signal".to_owned()),
            "{shown:?}"
        );
        assert_eq!(label, "Oscilloscope: 20 ms, waiting for signal");

        bench.feed(signal());
        let (label, value, _) = heard(&mut bench, MAIN, "Oscilloscope");
        assert_eq!((&label[..], &value[..]), ("Oscilloscope: 20 ms, now", ""));
        // The signal goes on, but the trigger finds nothing.
        bench.feed(rows(1, 602..1100, &[(Projection::Stereo, -20.0)]));
        let (label, value, shown) = heard(&mut bench, MAIN, "Oscilloscope");
        let wait = shown
            .iter()
            .find(|text| text.starts_with("waiting for trigger"));
        assert_eq!(label, format!("Oscilloscope: 20 ms, {}", wait.unwrap()));
        assert_eq!(value, "", "the name says it already");
        // Pointing at it makes it no younger.
        bench.pass(MAIN, vec![Event::PointerMoved(pos2(591.0, 213.0))]);
        let (label, value, shown) = heard(&mut bench, MAIN, "Oscilloscope");
        assert!(label.ends_with(wait.unwrap()), "{label}");
        assert!(
            value.contains(" ms, left 0.50, right \u{2212}0.50"),
            "{value}"
        );
        assert!(shown.contains(wait.unwrap()), "{shown:?}");
        bench.act(Action::Freeze);
        let (label, ..) = heard(&mut bench, MAIN, "Oscilloscope");
        assert!(label.contains("ms, frozen 5.4"), "{label}");
        assert!(label.ends_with(" s before the end"), "{label}");
    }

    #[test]
    fn a_reading_that_stayed_behind_is_not_of_now() {
        let mut bench = Bench::new("spoken-behind");
        bench.ctx.enable_accesskit();
        let root = split("column", tabs("meters"), tabs("stereo"));
        bench.arrange(json!({ "windows": [{ "number": 1, "root": root }] }));
        bench.feed(signal());
        for name in ["Meters", "Stereo field"] {
            let (label, ..) = heard(&mut bench, MAIN, name);
            assert_eq!(label, format!("{name}: now"));
        }
        // Only the spectrum goes on.
        bench.feed(rows(1, 602..1100, &[(Projection::Stereo, -20.0)]));
        // Somebody asks for another moment, so both have to say which one they show.
        bench.app.cursor = Some(Cursor {
            moment: Some(Moment {
                era: Era {
                    engine: 0,
                    epoch: 1,
                },
                frame: 48_000,
            }),
            pass: None,
            hz: None,
            panel: panel(&bench, MAIN, 0),
            window: MAIN,
            linked: true,
            by_key: true,
            found: Default::default(),
        });
        bench.pass(MAIN, Vec::new());
        for name in ["Meters", "Stereo field"] {
            let (label, _, shown) = heard(&mut bench, MAIN, name);
            assert_eq!(label, format!("{name}: 5.37 s before the end"));
            assert!(!shown.contains(&"live".to_owned()), "{shown:?}");
            let age = "\u{2212}5.4 s".to_owned();
            assert_eq!(
                shown.iter().filter(|text| **text == age).count(),
                2,
                "{shown:?}"
            );
        }
    }

    #[test]
    fn screen_readers_hear_no_time_across_two_sources() {
        for kind in ["Waveform", "Spectrogram", "Mel"] {
            let mut bench = Bench::new("spoken-sources");
            bench.ctx.enable_accesskit();
            let mut root = tabs(&kind.to_lowercase());
            root["tabs"][0]["settings"] = json!({ "seconds": 1.0 });
            bench.arrange(json!({ "windows": [{ "number": 1, "root": root }] }));
            for (epoch, name) in [(1, "Mic"), (2, "Music")] {
                bench.feed(vec![named(name, epoch, Channels::Stereo)]);
                bench.feed(steady(epoch, 0..102_400, levels([0.5; 4], -9.0)));
                bench.feed(rows(epoch, 0..196, &[(Projection::Stereo, -20.0)]));
            }
            bench.act(Action::Freeze);
            let mut label = |edge: f64| {
                bench.feed_lock().live.look_at(edge, 48_000.0);
                bench.rest();
                let label = heard(&mut bench, MAIN, kind).0;
                label[kind.len() + 2..].to_owned()
            };
            assert_eq!(label(f64::MAX), "1 s up to the end, frozen");
            assert_eq!(label(90_000.0), "1 s from Mic, frozen");
            // The border itself is no time at all.
            assert_eq!(label(104_000.0), "from Mic, frozen");
            let both = label(130_000.0);
            let end = "s before the end, frozen";
            assert!(both.starts_with("Mic, then Music, up to 1."), "{both}");
            assert!(both.ends_with(end), "{both}");
            let last = label(180_000.0);
            assert!(
                last.starts_with("1 s up to 0.") && last.ends_with(end),
                "{last}"
            );
        }
    }

    #[test]
    fn screen_readers_hear_only_readings_that_are_shown() {
        let mut bench = Bench::new("spoken-shown");
        bench.ctx.enable_accesskit();
        let mut value = |kind: &str, name: &str, settings: serde_json::Value, hz| {
            let mut root = tabs(kind);
            root["tabs"][0]["settings"] = settings;
            bench.arrange(json!({ "windows": [{ "number": 1, "root": root }] }));
            let mut events = signal();
            for event in &mut events {
                if let EngineEvent::Meters(meters) = event {
                    meters.channels[0].peak_dbfs = -12.0;
                    meters.channels[0].dc_offset = Reading::Valid(0.02);
                    meters.loudness.integrated = Reading::Valid(-20.0);
                    meters.loudness.momentary = Reading::Partial(-18.5);
                }
            }
            bench.feed(events);
            bench.app.cursor = Some(Cursor {
                moment: None,
                pass: None,
                hz,
                panel: panel(&bench, MAIN, 0),
                window: MAIN,
                linked: true,
                by_key: true,
                found: Default::default(),
            });
            bench.pass(MAIN, Vec::new());
            heard(&mut bench, MAIN, name).1
        };
        let mut meters = |items: &[&str]| {
            let settings = json!({ "items": items, "target_lufs": -23.0 });
            value("meters", "Meters", settings, None)
        };
        assert_eq!(meters(&[]), "All readings are hidden.");
        let loudness = meters(&["loudness"]);
        let parts = [
            "Integrated loudness: \u{2212}20.0 LUFS",
            "3.0 LU above target",
            "Momentary: \u{2212}18.5 LUFS, some samples were missing or invalid",
            "Short-term: not enough signal yet",
        ];
        for part in parts {
            assert!(loudness.contains(part), "{part} in {loudness}");
        }
        assert!(!loudness.contains("dBFS"), "{loudness}");
        let levels = meters(&["levels"]);
        assert!(levels.contains("Left: peak \u{2212}12.0 dBFS"), "{levels}");
        assert!(!levels.contains("LUFS"), "{levels}");
        let offset = meters(&["dc-offset"]);
        assert_eq!(
            offset,
            "DC offset: left 2.00 %, right not enough signal yet"
        );

        let band = Some([600.0, 700.0]);
        let mut stereo = |correlation: bool, bands: bool, hz| {
            let settings = json!({ "correlation": correlation, "bands": bands });
            value("stereo", "Stereo field", settings, hz)
        };
        assert_eq!(stereo(true, true, None), "Correlation +0.50");
        assert_eq!(stereo(false, true, None), "");
        assert_eq!(stereo(false, false, band), "");
        assert_eq!(stereo(true, false, band), "Correlation +0.50");
        let chosen = "Side energy from 500 Hz to 1 kHz: 10 %";
        assert_eq!(stereo(false, true, band), chosen);
        assert_eq!(
            stereo(true, true, band),
            format!("Correlation +0.50, {chosen}")
        );
    }

    #[test]
    fn screen_readers_hear_what_covers_a_picture() {
        let mut bench = bench("spoken-gone");
        bench.ctx.enable_accesskit();
        bench.act(Action::Freeze);
        bench.feed(vec![EngineEvent::Status(klangbild_core::Status::Lost {
            label: "Player".to_owned(),
        })]);
        for (window, name) in [
            (MAIN, "Spectrogram"),
            (MAIN, "Oscilloscope"),
            (2, "Mel"),
            (2, "Meters"),
            (4, "Stereo field"),
        ] {
            let (_, value, shown) = heard(&mut bench, window, name);
            assert!(value.ends_with("is gone"), "{name}: {value}");
            assert!(shown.contains(&value), "{name}: {value} {shown:?}");
        }
    }

    #[test]
    fn a_gap_and_a_border_are_not_named_after_another_source() {
        use Projection::Side;
        let mut bench = Bench::new("channel-gap");
        let root = channel("spectrogram", "side");
        bench.arrange(json!({ "windows": [{ "number": 1, "root": root }] }));
        bench.feed(vec![named("Player", 1, Channels::Stereo)]);
        bench.feed(rows(1, 0..400, &[(Side, -30.0)]));
        // Nobody asked for anything during the mono source.
        bench.feed(vec![named("Mic", 2, Channels::Mono)]);
        bench.feed(rows(2, 0..300, &[]));
        bench.feed(vec![named("Player", 3, Channels::Stereo)]);
        bench.feed(rows(3, 0..300, &[(Side, -30.0)]));
        bench.act(Action::Freeze);
        let (shapes, _) = bench.pass(MAIN, Vec::new());
        assert_eq!(placed(&shapes, "Mono was not analysed").len(), 1);
        assert!(placed(&shapes, "Side was not analysed").is_empty());
        let border = {
            let feed = bench.feed_lock();
            let signal = feed.live.view();
            let (from, to, _) = signal.timeline.borders().next().unwrap();
            1.0 - (signal.edge - (from + to) / 2.0) / (12.0 * 48_000.0)
        };
        let text = reading(&mut bench, MAIN, 0, [border as f32, 0.5]);
        assert!(text.contains("source changed"), "{text}");
        assert!(!text.contains("Side") && !text.contains("Mono"), "{text}");
    }

    #[test]
    fn a_stereo_part_in_view_can_be_chosen_from() {
        use Projection::{Mid, Side, Stereo};
        let mut bench = Bench::new("channel-part");
        let root = channel("spectrogram", "side");
        bench.arrange(json!({ "windows": [{ "number": 1, "root": root }] }));
        bench.feed(vec![named("Player", 1, Channels::Stereo)]);
        bench.feed(rows(1, 0..600, &[(Side, -30.0), (Mid, -40.0)]));
        bench.feed(vec![named("New mic", 2, Channels::Mono)]);
        bench.feed(rows(2, 0..300, &[(Stereo, -10.0)]));
        for _ in 0..80 {
            bench.pass(MAIN, Vec::new());
        }
        let picture = panel(&bench, MAIN, 0);
        bench.app.workspace.focus(MAIN, picture);
        bench.act(Action::Freeze);
        let (shapes, _) = bench.pass(MAIN, Vec::new());
        assert!(texts(&shapes).contains(&"Side, Mono \u{b7} Spectrogram"));
        assert_eq!(
            bench.app.obstacle(Action::Channel(ChannelMode::Mid), MAIN),
            None
        );
        // Also by hand, in the menu of the panel.
        let area = plot(&shapes, 0);
        let button = |pressed| Event::PointerButton {
            pos: area.center(),
            button: PointerButton::Secondary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        bench.pass(MAIN, vec![Event::PointerMoved(area.center()), button(true)]);
        bench.pass(MAIN, vec![button(false)]);
        bench.pass(MAIN, Vec::new());
        let (shapes, _) = bench.pass(MAIN, Vec::new());
        assert!(!texts(&shapes).contains(&"This source has only one channel."));
        let mid = placed(&shapes, "Mid")[0].center();
        let button = |pressed| Event::PointerButton {
            pos: mid,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        bench.pass(MAIN, vec![Event::PointerMoved(mid), button(true)]);
        bench.pass(MAIN, vec![button(false)]);
        bench.pass(MAIN, press(Key::Escape));
        bench.settle();
        let (shapes, _) = bench.pass(MAIN, Vec::new());
        assert!(texts(&shapes).contains(&"Mid, Mono \u{b7} Spectrogram"));
    }

    #[test]
    fn mono_rows_stay_after_undo_and_a_change_of_layout() {
        use Projection::{Mid, Side, Stereo};
        let both = |name: &str| {
            let root = split("column", channel("spectrogram", name), channel("mel", name));
            json!({ "windows": [{ "number": 1, "root": root }] })
        };
        let mut bench = Bench::new("channel-mono-kept");
        bench.arrange(both("side"));
        bench.feed(vec![running("output:1.5", 1, Channels::Stereo)]);
        bench.feed(rows(1, 0..300, &[(Side, -30.0)]));
        let first = panel(&bench, MAIN, 0);
        bench.app.workspace.focus(MAIN, first);
        bench.act(Action::Channel(ChannelMode::Mid));
        bench.feed(rows(1, 300..500, &[(Side, -30.0), (Mid, -40.0)]));
        bench.feed(vec![running("input:1.5", 2, Channels::Mono)]);
        bench.feed(rows(2, 0..500, &[(Stereo, -17.0)]));
        for _ in 0..80 {
            bench.pass(MAIN, Vec::new());
        }
        // The mono part is about the right half. Before it only what was asked for is known.
        let check = |bench: &mut Bench, names: [&str; 2], known: [bool; 2]| {
            for (index, (name, known)) in names.into_iter().zip(known).enumerate() {
                let mono = reading(bench, MAIN, index, [0.8, 0.5]);
                assert!(mono.starts_with("Mono   "), "{mono}");
                assert!(mono.contains("\u{2212}17.0 dB"), "{mono}");
                let before = reading(bench, MAIN, index, [0.2, 0.5]);
                assert!(before.starts_with(name), "{before}");
                assert_eq!(before.contains(" dB"), known, "{before}");
                assert_eq!(before.contains("not analysed"), !known, "{before}");
            }
        };
        for held in [false, true] {
            if held {
                bench.act(Action::Freeze);
            }
            check(&mut bench, ["Mid", "Side"], [false, true]);
            bench.act(Action::Undo);
            check(&mut bench, ["Side", "Side"], [true, true]);
            bench.act(Action::Redo);
            check(&mut bench, ["Mid", "Side"], [false, true]);
        }
        for (name, title, known) in [("right", "Right", false), ("side", "Side", true)] {
            bench.arrange(both(name));
            check(&mut bench, [title; 2], [known; 2]);
        }
    }

    #[test]
    fn panels_behind_others_keep_their_history() {
        use Projection::{Left, Mid, Right, Stereo};
        let behind = |front: serde_json::Value, back: serde_json::Value| json!({ "tabs": [front["tabs"][0], back["tabs"][0]], "active": 0 });
        let mut bench = Bench::new("channel-hidden");
        let first = behind(tabs("meters"), channel("spectrogram", "right"));
        let second = behind(tabs("scope"), channel("mel", "stereo"));
        bench.arrange(json!({ "windows": [
            { "number": 1, "root": split("column", channel("spectrogram", "left"), first) },
            { "number": 2, "root": second },
        ] }));
        bench.feed(vec![running("output:1.5", 1, Channels::Stereo)]);
        let [left, meters, hidden] = [0, 1, 2].map(|index| panel(&bench, MAIN, index));
        let mut at = 0;
        // The engine computes what it was asked for, whatever is on screen at the time.
        let mut play = |bench: &mut Bench| {
            for _ in 0..3 {
                bench.pass(MAIN, Vec::new());
                bench.pass(2, Vec::new());
            }
            let levels: Vec<_> = observed(bench).into_iter().map(|it| (it, -20.0)).collect();
            bench.feed(rows(1, at..at + 100, &levels));
            at += 100;
        };
        play(&mut bench);
        for id in [left, meters] {
            bench.app.workspace.focus(MAIN, id);
            bench.act(Action::Maximize);
            play(&mut bench);
            bench.act(Action::Maximize);
            play(&mut bench);
        }
        bench.app.workspace.focus(MAIN, hidden);
        play(&mut bench);
        bench.app.workspace.focus(MAIN, meters);
        play(&mut bench);
        assert_eq!(observed(&bench), [Stereo, Left, Right]);
        let feed = bench.feed_lock();
        let signal = feed.live.now();
        for projection in [Stereo, Left, Right] {
            let strip = Strip::new(signal.timeline.end() - 768.0, 690.0 * 512.0, 690);
            let (columns, missing) = signal.columns(projection, Layer::Stft, &strip);
            let gaps = columns.iter().filter(|column| column.gap().is_some());
            assert_eq!(gaps.count(), 0, "{projection:?}");
            assert!(!missing.contains(&true), "{projection:?}");
        }
        drop(feed);

        // What no open panel shows is not computed: a closed one, and those of another layout.
        bench.app.workspace.focus(MAIN, hidden);
        bench.act(Action::ClosePanel);
        assert_eq!(observed(&bench), [Stereo, Left]);
        bench.act(Action::ReopenPanel);
        assert_eq!(observed(&bench), [Stereo, Left, Right]);
        bench.arrange(json!({ "windows": [{ "number": 1, "root": behind(
            channel("scope", "side"), channel("mel", "mid")) }] }));
        assert_eq!(observed(&bench), [Mid], "a scope needs no spectrum");
    }

    #[test]
    fn all_channels_fit_at_every_fft_size() {
        let mut bench = Bench::new("channel-all");
        let names = ["stereo", "left", "right", "mid", "side"];
        let all = names.map(|name| channel("spectrogram", name)["tabs"][0].clone());
        bench.arrange(json!({ "windows": [
            { "number": 1, "root": { "tabs": all, "active": 0 } }] }));
        bench.feed(vec![running("output:1.5", 1, Channels::Stereo)]);
        let mut at = 0;
        for fft_size in crate::settings::FFT_SIZES {
            bench.app.document.settings.analysis.fft_size = fft_size;
            bench.rest();
            assert_eq!(observed(&bench), Projection::ALL, "{fft_size}");
            let levels = Projection::ALL.map(|it| (it, -20.0));
            for event in rows(1, at..at + 50, &levels) {
                let EngineEvent::Spectrum(mut row) = event else {
                    unreachable!()
                };
                row.fft_size = fft_size;
                for spectrum in &mut row.spectra {
                    spectrum.stft_db = vec![-20.0; fft_size / 2 + 1].into();
                }
                bench.feed(vec![EngineEvent::Spectrum(row)]);
            }
            at += 50;
            for held in [false, true] {
                if held {
                    bench.act(Action::Freeze);
                }
                for index in 0..5 {
                    let id = panel(&bench, MAIN, index);
                    bench.app.workspace.focus(MAIN, id);
                    let (main, _) = bench.pass(MAIN, Vec::new());
                    let has = |word: &str| texts(&main).iter().any(|text| text.contains(word));
                    assert!(
                        !has("memory") && !has("analysed"),
                        "{fft_size} {held} {index}"
                    );
                    let feed = bench.feed_lock();
                    let signal = feed.live.view();
                    let ring = signal
                        .ring(Projection::ALL[index], Layer::Stft)
                        .lock()
                        .unwrap();
                    assert_eq!(ring.bins(), fft_size / 2 + 1);
                    assert!(ring.stored(at as u32 - 1, 7) > 1);
                }
            }
            bench.act(Action::Freeze);
        }
    }

    #[test]
    fn quick_changes_leave_no_wrong_label_and_no_memory() {
        use crate::settings::Choice as _;

        // One level for each channel, so that a wrong one gives itself away.
        let level = |it: Projection| -20.0 - 10.0 * it as u8 as f32;
        let name = |it: ChannelMode| it.name(false).map(|name| format!("{name}   "));
        let layouts = [
            split("column", tabs("spectrogram"), tabs("mel")),
            split(
                "row",
                tabs("spectrogram"),
                split("column", tabs("scope"), tabs("spectrogram")),
            ),
            json!({ "tabs": [tabs("mel")["tabs"][0], tabs("spectrogram")["tabs"][0]], "active": 1 }),
        ];
        let mut bench = Bench::new("channel-storm");
        let arrange = |bench: &mut Bench, index: usize| {
            bench.arrange(json!({ "windows": [{ "number": 1, "root": layouts[index] }] }));
        };
        arrange(&mut bench, 0);
        bench.feed(vec![running("output:1.5", 1, Channels::Stereo)]);
        let (mut at, mut seed, mut read) = (0, 7_u32, 0);
        let mut random = |below: u32| {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (seed >> 16) % below
        };
        let sizes = crate::settings::FFT_SIZES;
        let (mut epoch, mut channels) = (1, Channels::Stereo);
        for step in 0..300 {
            let before = bench.app.document.settings.analysis.fft_size;
            let asked = observed(&bench);
            match random(9) {
                0 => arrange(&mut bench, random(3) as usize),
                1 => {
                    let size = sizes[random(sizes.len() as u32) as usize];
                    bench.app.document.settings.analysis.fft_size = size;
                }
                2 => bench.act(Action::Freeze),
                3 => bench.act(Action::Undo),
                4 => {
                    epoch += 1;
                    channels = [Channels::Mono, Channels::Stereo][random(2) as usize];
                    bench.feed(vec![running("output:1.5", epoch, channels)]);
                }
                _ => {
                    let count = bench.app.workspace.panels().count() as u32;
                    let id = panel(&bench, MAIN, random(count) as usize);
                    bench.app.workspace.focus(MAIN, id);
                    let channel = ChannelMode::ALL[random(5) as usize];
                    bench.act(Action::Channel(channel));
                }
            }
            bench.pass(MAIN, Vec::new());
            // First what the engine had already computed before it knew, then what is wanted now.
            let after = bench.app.document.settings.analysis.fft_size;
            let now = observed(&bench);
            for (size, projections, count) in [(before, asked, 2), (after, now, 40)] {
                let mut levels: Vec<_> = projections.iter().map(|it| (*it, level(*it))).collect();
                if channels == Channels::Mono {
                    levels = vec![(Projection::Stereo, -75.0)];
                }
                let mut events = rows(epoch, at..at + count, &levels);
                at += count;
                for event in &mut events {
                    let EngineEvent::Spectrum(row) = event else {
                        unreachable!()
                    };
                    row.fft_size = size;
                    for spectrum in &mut row.spectra {
                        let level = spectrum.stft_db[0];
                        spectrum.stft_db = vec![level; size / 2 + 1].into();
                    }
                }
                bench.feed(events);
            }
            let (shapes, _) = bench.pass(MAIN, Vec::new());
            let callbacks = shapes.iter();
            let callbacks = callbacks.filter(|it| matches!(it.shape, Shape::Callback(_)));
            for index in 0..callbacks.count() {
                let area = plot(&shapes, index);
                bench.pass(MAIN, vec![Event::PointerMoved(at_edge(area))]);
                let (main, _) = bench.pass(MAIN, Vec::new());
                let texts = texts(&main);
                let is_reading = |text: &&&str| {
                    text.contains("dBFS")
                        || text.contains("dB in band")
                        || text.ends_with("analysed") && text.contains("Hz")
                };
                // The oscilloscope has none.
                let Some(reading) = texts.iter().find(is_reading) else {
                    continue;
                };
                let mono = "\u{2212}75.0 dB";
                if reading.starts_with("Mono   ") {
                    // It is known for every channel, also in a held picture.
                    assert!(reading.contains(mono), "{step}: {reading}");
                    read += 1;
                    continue;
                }
                let known = |it: &&ChannelMode| match name(**it) {
                    Some(name) => reading.starts_with(&name),
                    None => ChannelMode::ALL[1..]
                        .iter()
                        .all(|other| !reading.starts_with(&name(*other).unwrap())),
                };
                let channel = *ChannelMode::ALL.iter().find(known).unwrap();
                let shown = bench
                    .app
                    .workspace
                    .panels()
                    .map(|panel| panel.view.channel());
                assert!(
                    shown.into_iter().any(|it| it == Some(channel)),
                    "{step}: {reading}"
                );
                let text = format!("\u{2212}{:.1} dB", -level(channel.projection()));
                let held = bench.app.is_frozen();
                assert!(
                    reading.contains(&text)
                        || held && reading.contains("not analysed")
                        || channel == ChannelMode::Stereo && reading.contains(mono),
                    "{step}, {after}: {reading}, not {text}"
                );
                read += 1;
            }
            bench.pass(MAIN, vec![Event::PointerGone]);
            let feed = bench.feed_lock();
            // At most every channel once for the running and once for the held picture.
            let one = (sizes.iter().max().unwrap() / 2 + 1 + klangbild_core::MEL_BANDS) * 2 * 4096;
            assert!(
                crate::live::tests::memory(&feed.live, klangbild_core::Series::Main) <= 10 * one
            );
        }
        assert!(read > 250, "{read}");
    }

    /// Just inside the newest moment of a picture.
    fn at_edge(area: Rect) -> Pos2 {
        at(area, 0.995, 0.5)
    }

    /// Blocks of a steady signal from one sample to another, all with the same levels.
    pub fn steady(
        epoch: u64,
        frames: std::ops::Range<u64>,
        levels: [WaveLevel; 4],
    ) -> Vec<EngineEvent> {
        let block = |frame| WaveBlock {
            start: Stamp { epoch, frame },
            frames: 32,
            gap_before: false,
            levels,
        };
        let batch = |start: u64| EngineEvent::Wave {
            sample_rate: 48_000,
            blocks: (start..start + 512).step_by(32).map(block).collect(),
        };
        frames.step_by(512).map(batch).collect()
    }

    /// Peaks of the four levels and one RMS for all.
    pub fn levels(peaks: [f32; 4], rms: f32) -> [WaveLevel; 4] {
        peaks.map(|peak| WaveLevel {
            min: -peak,
            max: peak,
            rms_dbfs: Reading::Valid(rms),
        })
    }

    pub fn draw_until_calm(bench: &mut Bench) -> Vec<ClippedShape> {
        for _ in 0..80 {
            bench.pass(MAIN, Vec::new());
        }
        bench.pass(MAIN, Vec::new()).0
    }

    fn wants_wave(bench: &Bench) -> bool {
        bench.feed_lock().observed().is_some_and(|it| it.wave)
    }

    /// Whether every column of the last seconds has a trace.
    fn is_complete(bench: &Bench, seconds: f64) -> bool {
        let feed = bench.feed_lock();
        let signal = feed.live.view();
        let strip = Strip::new(signal.timeline.end(), seconds * 48_000.0, 500);
        let columns = signal.wave.columns(&signal.timeline, &strip);
        let whole = |it: &WaveColumn| it.levels.is_some() && it.time.gap().is_none();
        columns.iter().all(whole)
    }

    #[test]
    fn one_stamp_is_in_one_column_of_all_pictures_whatever_their_height_and_labels() {
        let peak = 153_600;
        let mut data = steady(1, 0..614_400, levels([0.01; 4], -40.0));
        for event in &mut data {
            if let EngineEvent::Wave { blocks, .. } = event {
                for block in Arc::make_mut(blocks) {
                    if block.start.frame == peak {
                        block.levels[0].max = 0.9;
                    }
                }
            }
        }
        let mut bench = Bench::new("same-columns");
        bench.feed(vec![running("output:1.5", 1, Channels::Stereo)]);
        bench.feed(data);
        bench.feed(rows(1, 0..1197, &[(Projection::Stereo, -25.0)]));
        let (mut seen, mut low) = (0, 0);
        for switches in 0..8 {
            let picture = |index: usize| {
                let kind = ["spectrogram", "mel", "waveform"][index];
                let labels = switches & (1 << index) != 0;
                json!({ "tabs": [{ "kind": kind, "settings": { "labels": labels } }], "active": 0 })
            };
            // All three below each other in different heights, and one in a window of its own.
            let below = split("column", picture(1), picture(2));
            let mut root = split("column", picture(0), below);
            root["ratio"] = json!([0.6, 0.2][switches % 2]);
            root["second"]["ratio"] = json!([0.7, 0.35][switches / 2 % 2]);
            bench.arrange(json!({ "windows": [
                { "number": 1, "root": root },
                { "number": 2, "root": picture(switches % 3) },
            ] }));
            bench.app.cursor = Some(Cursor {
                moment: Some(Moment {
                    era: Era {
                        engine: 0,
                        epoch: 1,
                    },
                    frame: peak + 16,
                }),
                pass: None,
                hz: None,
                panel: panel(&bench, MAIN, 0),
                window: MAIN,
                linked: true,
                by_key: true,
                found: Default::default(),
            });
            if !bench.feed_lock().live.is_frozen() {
                bench.act(Action::Freeze);
            }
            for scale in [1.0, 1.25, 1.5, 1.75, 2.0] {
                bench.scale = scale;
                for width in [230.0, 300.0, 511.0, 840.0] {
                    let mut columns = Vec::new();
                    let mut peaks = Vec::new();
                    let mut edges = Vec::new();
                    for height in [230.0, 415.0, 900.0] {
                        bench.size = Some(vec2(width, height));
                        for window in [MAIN, 2] {
                            bench.pass(window, Vec::new());
                            let (shapes, _) = bench.pass(window, Vec::new());
                            for shape in &shapes {
                                let pixel = |x: f32| (x * scale).round() as i32;
                                match &shape.shape {
                                    Shape::LineSegment {
                                        points: [a, b],
                                        stroke,
                                    } if a.x == b.x && stroke.color == cursor_color() => {
                                        columns.push((a.x * scale).floor() as i32);
                                        low += usize::from(b.y - a.y < 110.0);
                                    }
                                    Shape::Callback(it) => {
                                        edges.push([it.rect.left(), it.rect.right()].map(pixel));
                                    }
                                    _ => {}
                                }
                            }
                            let bars = bars(&shapes, peak_colors()[0], 0.0, scale);
                            let Some(tall) = bars.values().map(|bar| bar[1] - bar[0]).max() else {
                                continue;
                            };
                            let ends = [bars.keys().next(), bars.keys().last()];
                            let [first, last] = ends.map(|x| *x.unwrap() as i32);
                            edges.push([first, last + 1]);
                            let is_peak = |it: &(&usize, &[i32; 2])| it.1[1] - it.1[0] == tall;
                            let found = bars.iter().filter(is_peak).map(|(x, _)| *x as i32);
                            peaks.push(found.collect::<Vec<_>>());
                        }
                    }
                    let case = format!("{switches:03b}, {width} * {scale}");
                    let same = |it: &[i32; 2]| *it == edges[0];
                    assert!(edges.iter().all(same), "{case}: {edges:?}");
                    assert!(columns.len() >= 9, "{case}: {columns:?}");
                    let line = columns[0];
                    assert!(columns.iter().all(|x| *x == line), "{case}: {columns:?}");
                    let holds = |peak: &Vec<i32>| peak.contains(&line);
                    assert!(peaks.iter().all(holds), "{case}: {line} {peaks:?}");
                    seen += columns.len();
                }
            }
        }
        assert!(seen > 1500 && low > 400, "{seen} {low}");
    }

    #[test]
    fn a_hidden_waveform_goes_on_without_being_drawn() {
        let mut bench = Bench::new("wave-hidden");
        assert!(!wants_wave(&bench), "the usual layout needs none");
        let mut both = tabs("meters");
        let hidden = tabs("waveform")["tabs"][0].clone();
        both["tabs"].as_array_mut().unwrap().push(hidden);
        bench.arrange(json!({ "windows": [{ "number": 1, "root": both }] }));
        assert!(wants_wave(&bench) && observed(&bench).is_empty());
        bench.feed(vec![running("output:1.5", 1, Channels::Stereo)]);
        let signal = levels([0.5, 0.25, 0.5, 0.2], -20.0);
        let is_drawn = |shapes: &[ClippedShape]| {
            let mut meshes = shapes.iter().filter_map(|it| match &it.shape {
                Shape::Mesh(mesh) => Some(mesh),
                _ => None,
            });
            meshes.any(|it| it.vertices.iter().any(|at| at.color == peak_colors()[0]))
        };
        for part in 0..5 {
            bench.feed(steady(1, part * 51_200..(part + 1) * 51_200, signal));
            assert!(bench.rest(), "its blocks ask for no redraw");
            assert!(!is_drawn(&bench.pass(MAIN, Vec::new()).0));
        }
        let waveform = panel(&bench, MAIN, 1);
        bench.app.workspace.focus(MAIN, waveform);
        assert!(is_drawn(&draw_until_calm(&mut bench)));
        assert!(is_complete(&bench, 5.0));
        // All channels are there from the beginning, whichever is chosen.
        bench.act(Action::Channel(ChannelMode::Side));
        assert!(is_complete(&bench, 5.0) && wants_wave(&bench));
        bench.act(Action::ClosePanel);
        assert!(!wants_wave(&bench));
        bench.act(Action::Undo);
        assert!(wants_wave(&bench));
    }

    #[test]
    fn a_frozen_waveform_stands_still_and_goes_on_behind() {
        let mut bench = Bench::new("wave-frozen");
        let root = split("column", tabs("spectrogram"), tabs("waveform"));
        bench.arrange(json!({ "windows": [{ "number": 1, "root": root }] }));
        bench.feed(vec![running("output:1.5", 1, Channels::Stereo)]);
        bench.feed(steady(1, 0..102_400, levels([0.5; 4], -20.0)));
        draw_until_calm(&mut bench);
        bench.act(Action::Freeze);
        assert!(bench.rest());
        let shown = |bench: &mut Bench| {
            let (shapes, _) = bench.pass(MAIN, Vec::new());
            let left = plot(&shapes, 0).left();
            bars(&shapes, peak_colors()[0], left, 1.0)
        };
        let held = shown(&mut bench);
        assert!(held.len() > 100);
        bench.feed(steady(1, 102_400..204_800, levels([0.9; 4], -10.0)));
        assert!(bench.rest(), "nothing changes on screen");
        assert_eq!(shown(&mut bench), held);
        // Blocks of an older source, or with another rate, belong nowhere.
        let end = |bench: &Bench| bench.feed_lock().live.now().timeline.end();
        let before = end(&bench);
        bench.feed(steady(0, 0..5120, levels([1.0; 4], 0.0)));
        let mut wrong = steady(1, 204_800..209_920, levels([1.0; 4], 0.0));
        for event in &mut wrong {
            if let EngineEvent::Wave { sample_rate, .. } = event {
                *sample_rate = 44_100;
            }
        }
        bench.feed(wrong);
        assert_eq!(end(&bench), before);
        bench.act(Action::Freeze);
        draw_until_calm(&mut bench);
        assert!(is_complete(&bench, 4.2));
        assert_ne!(shown(&mut bench), held);
    }

    #[test]
    fn a_waveform_says_what_it_shows_and_what_it_does_not_know() {
        let mut bench = Bench::new("wave-names");
        bench.app.document.settings.appearance.headers = Headers::Hidden;
        let root = split("column", tabs("spectrogram"), tabs("waveform"));
        bench.arrange(json!({ "windows": [{ "number": 1, "root": root }] }));
        let waveform = panel(&bench, MAIN, 1);
        bench.app.workspace.focus(MAIN, waveform);
        bench.feed(vec![named("Microphone", 1, Channels::Mono)]);
        bench.feed(steady(1, 0..102_400, levels([0.5; 4], -20.0)));
        let shapes = draw_until_calm(&mut bench);
        let count = |shapes: &[ClippedShape], color| {
            let left = plot(shapes, 0).left();
            bars(shapes, color, left, 1.0).len()
        };
        let [first, second] = peak_colors();
        // One lane.
        assert!(count(&shapes, first) > 100 && count(&shapes, second) == 0);
        assert!(!texts(&shapes).contains(&"R"));

        bench.feed(vec![named("Player", 2, Channels::Stereo)]);
        let signal = levels([0.5, 0.25, 0.5, 0.2], -20.0);
        bench.feed(steady(2, 0..102_400, signal));
        // Wave events alone never dismiss the silent-source overlay on a slow test run.
        bench.feed(vec![EngineEvent::Meters(Meters {
            end: Stamp {
                epoch: 2,
                frame: 102_400,
            },
            channels: signal[..2]
                .iter()
                .map(|lane| klangbild_core::ChannelMeter {
                    peak_dbfs: 20.0 * lane.max.log10(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        })]);
        let shapes = draw_until_calm(&mut bench);
        assert!(count(&shapes, first) > 100 && count(&shapes, second) > 100);
        let said = texts(&shapes);
        assert!(
            said.contains(&"Mono") && said.contains(&"Microphone"),
            "{said:?}"
        );
        bench.act(Action::Channel(ChannelMode::Side));
        let shapes = draw_until_calm(&mut bench);
        assert!(texts(&shapes).contains(&"Side") && count(&shapes, second) == 0);

        // A reading names the only channel of the first source, and the chosen one of the second.
        let mut read = |x: f32| {
            let area = plot(&bench.pass(MAIN, Vec::new()).0, 0);
            let below = at(area, x, 0.5) + vec2(0.0, 380.0);
            bench.pass(MAIN, vec![Event::PointerMoved(below)]);
            let (shapes, _) = bench.pass(MAIN, Vec::new());
            let texts = texts(&shapes);
            let reading = texts.into_iter().find(|text| text.contains("RMS"));
            reading.map(str::to_owned).unwrap_or_default()
        };
        let old = read(0.75);
        let expected = "Mono peak \u{2212}6.0 dBFS, RMS \u{2212}20.0 dBFS";
        assert!(old.starts_with(expected), "{old}");
        let new = read(0.95);
        assert!(new.starts_with("Side peak \u{2212}14.0 dBFS"), "{new}");

        // Opened late, it does not make up what was before.
        let mut bench = Bench::new("wave-late");
        bench.arrange(json!({ "windows": [{ "number": 1, "root": tabs("spectrogram") }] }));
        bench.feed(vec![running("output:1.5", 1, Channels::Stereo)]);
        bench.feed(rows(1, 0..600, &[(Projection::Stereo, -10.0)]));
        bench.act(Action::Add(Kind::Waveform));
        let shapes = draw_until_calm(&mut bench);
        let hint = "The waveform was not analysed";
        let said = texts(&shapes);
        assert!(said.iter().any(|text| text.contains(hint)), "{said:?}");
        for color in peak_colors() {
            assert!(bars(&shapes, color, 0.0, 1.0).is_empty());
        }
    }

    #[test]
    fn clipping_is_marked_beside_the_trace_and_not_only_by_colour() {
        let warning = crate::widgets::tests::look().tokens.warning;
        let marks = |name: &str, peaks: [f32; 4]| {
            let mut bench = Bench::new("wave-clip");
            let root = channel("waveform", name);
            bench.arrange(json!({ "windows": [{ "number": 1, "root": root }] }));
            bench.feed(vec![running("output:1.1", 1, Channels::Stereo)]);
            let mut events = steady(1, 0..480_256, levels([0.1; 4], -30.0));
            // One block in the middle.
            if let EngineEvent::Wave { blocks, .. } = &mut events[600] {
                Arc::make_mut(blocks)[5].levels = levels(peaks, -30.0);
            }
            bench.feed(events);
            let mut found = Vec::new();
            for shape in &draw_until_calm(&mut bench) {
                if let Shape::Mesh(mesh) = &shape.shape {
                    let corners = mesh.vertices.chunks(4);
                    let marks = corners.filter(|it| it[0].color == warning);
                    found.extend(marks.map(|it| Rect::from_points(&[it[0].pos, it[3].pos])));
                }
            }
            found
        };
        // Nothing below full scale, however little.
        assert!(marks("left", [0.9999, 0.5, 0.9, 0.5]).is_empty());
        let full = marks("left", [1.0, 0.5, 0.9, 0.5]);
        let over = marks("left", [1.25, 0.5, 0.9, 0.5]);
        // At both edges, wide enough to be seen, and of two heights.
        assert_eq!((full.len(), over.len()), (2, 2));
        assert!(full.iter().chain(&over).all(|mark| mark.width() >= 3.0));
        assert!(
            over[0].height() > full[0].height() + 1.0,
            "{full:?} {over:?}"
        );
        assert!(over[0].center().y < over[1].center().y);
        assert_eq!(marks("stereo", [1.0, 0.5, 0.9, 0.5]).len(), 2);
        assert_eq!(marks("stereo", [1.0, 1.0, 0.9, 0.5]).len(), 4);
        // Mid and side can be higher than 1 without clipping, and have no full scale of their own.
        for name in ["mid", "side"] {
            for peaks in [[0.95, 0.9, 1.3, 1.2], [1.0, 1.1, 1.3, 1.2]] {
                assert!(marks(name, peaks).is_empty(), "{name}");
            }
        }
    }

    #[test]
    fn no_value_or_unit_of_a_reading_is_cut_off_in_a_narrow_panel() {
        let mut faults = Vec::new();
        for (kind, name) in [
            ("waveform", "stereo"),
            ("waveform", "side"),
            ("spectrogram", "side"),
            ("spectrum", "side"),
            ("mel", "stereo"),
            ("bass", "side"),
            ("scope", "mid"),
        ] {
            let mut bench = Bench::new("narrow-reading");
            bench.app.document.settings.appearance.headers = Headers::Hidden;
            let root = channel(kind, name);
            bench.arrange(json!({ "windows": [
                { "number": 1, "root": tabs("audit") },
                { "number": 2, "root": root },
            ] }));
            let mut events = signal();
            events.retain(|event| !matches!(event, EngineEvent::Spectrum(_)));
            if kind == "bass" {
                // In the order in which it would arrive.
                let low = [(Projection::Side, -18.8)];
                events.splice(1..1, crate::panels::bass::bass(1, 0..290, &low));
            }
            bench.feed(events);
            let peaks = levels([1.06, 0.86, 0.3, 0.2], -18.8);
            bench.feed(steady(1, 0..614_400, peaks));
            let projections = [Projection::Side, Projection::Stereo].map(|it| (it, -20.0));
            bench.feed(rows(1, 0..1197, &projections));
            bench.act(Action::Freeze);
            let mut checks = 0;
            for width in (110..460).step_by(7) {
                for height in [112.0, 155.0, 222.0] {
                    for scale in [1.0, 1.25, 2.0] {
                        bench.scale = scale;
                        bench.size = Some(vec2(width as f32, height));
                        bench.pass(2, vec![Event::PointerGone]);
                        for x in [0.55, 0.8] {
                            let at = pos2(width as f32 * x, height * 0.6);
                            bench.pass(2, vec![Event::PointerMoved(at)]);
                            let (shapes, _) = bench.pass(2, Vec::new());
                            let is_reading = |text: &str| {
                                [" ms", "dBFS", "dB in band"]
                                    .iter()
                                    .any(|it| text.contains(it))
                                    && (kind != "scope" || text.starts_with("Mid"))
                                    && (kind != "spectrum" || text.contains("dBFS"))
                            };
                            let mut readings =
                                shapes.iter().filter_map(|shape| match &shape.shape {
                                    Shape::Text(text) => {
                                        let plain = text.galley.text().replace('\u{a0}', " ");
                                        is_reading(&plain).then_some((shape.clip_rect, text, plain))
                                    }
                                    _ => None,
                                });
                            let Some((clip, text, plain)) = readings.next() else {
                                continue;
                            };
                            checks += 1;
                            let place = text.galley.rect.translate(text.pos.to_vec2());
                            let window = Rect::from_min_size(Pos2::ZERO, bench.size.unwrap());
                            let area = clip.intersect(window);
                            // Also in the smallest windows, which leave out what matters less.
                            let whole = area.contains_rect(place);
                            let has_level = plain.contains("dB") || kind == "scope";
                            let has_time = plain.contains("\u{2212}") && plain.ends_with(" s");
                            let has_time = has_time || kind == "scope";
                            // A unit stays with its number.
                            let torn = text.galley.rows.iter().skip(1).any(|row| {
                                let row = row.text();
                                ["dBFS", "dB", "ms", "Hz", "kHz", "s"]
                                    .contains(&row.split_whitespace().next().unwrap_or("s"))
                            });
                            if !whole || torn || !has_level || !has_time {
                                faults.push(format!("{kind} {name} {width}x{height}: {plain:?}"));
                            }
                        }
                    }
                }
            }
            assert!(checks > 800, "{kind} {name}: {checks}");
        }
        faults.dedup();
        assert!(
            faults.is_empty(),
            "{}: {:#?}",
            faults.len(),
            &faults[..faults.len().min(12)]
        );
    }

    #[test]
    fn the_options_of_a_waveform_explain_what_it_shows() {
        let explained = [
            "Lowest and highest sample",
            "Level of the last 300 ms (RMS)",
            "A sample at full scale",
            "A sample above full scale",
        ];
        for (kind, expected) in [("waveform", 4), ("spectrogram", 0)] {
            let mut bench = Bench::new("wave-legend");
            bench.ctx.enable_accesskit();
            bench.arrange(json!({ "windows": [{ "number": 1, "root": tabs(kind) }] }));
            let id = panel(&bench, MAIN, 0);
            bench.app.workspace.focus(MAIN, id);
            // It is no permanent part of the picture.
            let count = |bench: &mut Bench| {
                draw_until_calm(bench);
                // Also what has to be scrolled to.
                let said = |text: &&&str| {
                    let is_text =
                        |(label, value): &(String, String)| label == **text || value == **text;
                    bench.spoken.iter().any(is_text)
                };
                explained.iter().filter(said).count()
            };
            assert_eq!(count(&mut bench), 0);
            bench.act(Action::PanelOptions);
            assert_eq!(count(&mut bench), expected, "{kind}");
        }
    }

    #[test]
    fn what_is_kept_does_not_depend_on_where_one_looks() {
        let mut bench = Bench::new("kept");
        let mut root = tabs("spectrogram");
        root["tabs"][0]["settings"] = json!({ "seconds": 40.0 });
        bench.arrange(json!({ "windows": [{ "number": 1, "root": root }] }));
        let levels = [(Projection::Stereo, -20.0)];
        bench.feed(vec![named("Mic", 1, Channels::Stereo)]);
        bench.feed(rows(1, 0..4500, &levels));
        bench.act(Action::Freeze);
        let kept = |bench: &mut Bench, back: f64| {
            let [end, oldest] = {
                let mut feed = bench.feed_lock();
                let end = feed.live.view().timeline.end();
                feed.live.look_at(end - back * 48_000.0, 40.0 * 48_000.0);
                [end, feed.live.view().timeline.forgotten().unwrap()]
            };
            let (shapes, _) = bench.pass(MAIN, Vec::new());
            let texts = texts(&shapes);
            let text = texts.iter().find(|text| text.contains("kept"));
            let text = text.expect("the picture begins before that");
            ((*text).to_owned(), (end - oldest) / 48_000.0)
        };
        for back in [8.0, 14.0, 20.0] {
            let (text, seconds) = kept(&mut bench, back);
            assert_eq!(text, format!("Only {seconds:.1} s are kept"), "{back}");
        }
        // Nobody knows how long ago it was before another source.
        bench.act(Action::Freeze);
        bench.feed(vec![named("Music", 2, Channels::Stereo)]);
        bench.feed(rows(2, 0..500, &levels));
        bench.act(Action::Freeze);
        assert_eq!(kept(&mut bench, 12.0).0, "Older time is not kept");
    }

    /// Presses an arrow until the cursor stays where it is, and returns where it was.
    fn walk(bench: &mut Bench, key: Key) -> Vec<Moment> {
        let mut moments = Vec::new();
        for _ in 0..400 {
            bench.pass(MAIN, press(key));
            let moment = bench.app.cursor.and_then(|cursor| cursor.moment);
            let moment = moment.expect("the cursor has a moment");
            if moments.last() == Some(&moment) {
                return moments;
            }
            moments.push(moment);
        }
        panic!("it never ends: {moments:?}");
    }

    #[test]
    fn waveform_peak_window_is_not_the_cursor_time() {
        let mut bench = Bench::new("wave-peak-window");
        bench.ctx.enable_accesskit();
        let mut wave = tabs("waveform");
        wave["tabs"][0]["settings"] = json!({ "seconds": 1.0, "channel": "left" });
        bench.size = Some(vec2(440.0, 500.0));
        bench.scale = 1.25;
        let main = split("column", tabs("spectrogram"), wave.clone());
        bench.arrange(json!({ "windows": [
            { "number": 1, "root": main }, { "number": 2, "root": wave }
        ] }));
        bench.feed(vec![named("Synth", 1, Channels::Stereo)]);
        bench.feed(steady(1, 0..47_616, levels([0.125; 4], -20.0)));
        bench.feed(vec![EngineEvent::Wave {
            sample_rate: 48_000,
            blocks: (47_616..48_000)
                .step_by(32)
                .map(|frame| WaveBlock {
                    start: Stamp { epoch: 1, frame },
                    frames: 32,
                    gap_before: false,
                    levels: levels([if frame == 47_968 { 0.75 } else { 0.125 }; 4], -20.0),
                })
                .collect(),
        }]);
        bench.act(Action::Freeze);
        bench.rest();
        let id = panel(&bench, MAIN, 1);
        bench.app.workspace.focus(MAIN, id);
        let area = plot(&bench.pass(MAIN, Vec::new()).0, 0);
        let pointer = pos2(area.right() - 0.4, 375.0);
        bench.pass(MAIN, vec![Event::PointerMoved(pointer)]);
        let expected = "Peak window 0.999333 to 0.999980 s";
        let (shapes, _) = bench.pass(MAIN, Vec::new());
        let shown = texts(&shapes).join(" ");
        assert!(shown.contains(expected), "{shown}");
        assert!(shown.contains("Cursor"), "{shown}");
        assert!(
            heard(&mut bench, MAIN, "Left · Waveform")
                .1
                .contains(expected)
        );
        // A linked window projects the cursor, but uses its own pixel and visible blocks.
        bench.size = Some(vec2(330.0, 420.0));
        bench.scale = 1.125;
        let (_, spoken, shown) = heard(&mut bench, 2, "Left · Waveform");
        assert!(
            shown.join(" ").replace('\u{a0}', " ").contains(expected),
            "{shown:?}"
        );
        assert!(spoken.contains(expected), "{spoken}");
        bench.size = Some(vec2(440.0, 500.0));
        bench.scale = 1.25;
        let mut frames = walk(&mut bench, Key::ArrowRight);
        assert_eq!(frames.pop().unwrap().frame, 47_999);
        let (shapes, _) = bench.pass(MAIN, Vec::new());
        assert!(texts(&shapes).join(" ").contains(expected));
        assert_eq!(bench.app.cursor.unwrap().panel, id);
        assert!(
            heard(&mut bench, MAIN, "Left · Waveform")
                .1
                .contains(expected)
        );
    }

    #[test]
    fn arrows_reach_both_ends_of_a_waveform_without_any_spectrum() {
        // The first row needs 8192 samples.
        for end in [512, 7168, 49_152] {
            let mut bench = Bench::new("wave-keys-short");
            let mut root = tabs("waveform");
            root["tabs"][0]["settings"] = json!({ "seconds": 1.0 });
            bench.arrange(json!({ "windows": [{ "number": 1, "root": root }] }));
            let id = panel(&bench, MAIN, 0);
            bench.app.workspace.focus(MAIN, id);
            bench.app.document.settings.analysis.fft_size = 8192;
            bench.rest();
            bench.feed(vec![named("Synth", 1, Channels::Stereo)]);
            for start in (0..end).step_by(512) {
                if start + 512 >= 8192 {
                    let mut row = row(1, start + 512 - 4096, -25.0);
                    row.spectra.clear();
                    bench.feed(vec![EngineEvent::Spectrum(row)]);
                }
                bench.feed(steady(1, start..start + 512, levels([0.4; 4], -20.0)));
            }
            bench.act(Action::Freeze);
            bench.rest();
            let right = walk(&mut bench, Key::ArrowRight);
            let left = walk(&mut bench, Key::ArrowLeft);
            let first = end.saturating_sub(48_000);
            assert_eq!(right.last().unwrap().frame, end - 1);
            assert_eq!(left.last().unwrap().frame, first);
            // By the same coarse steps as in a spectrogram, and never on the spot.
            let frames: Vec<_> = left.iter().rev().map(|moment| moment.frame).collect();
            let steps: Vec<_> = frames.windows(2).map(|pair| pair[1] - pair[0]).collect();
            assert!(steps.iter().skip(1).all(|step| *step == 512), "{steps:?}");
            let texts = texts(&bench.pass(MAIN, Vec::new()).0).join(" ");
            assert!(texts.contains("Left peak \u{2212}8.0 dBFS"), "{texts}");
        }
    }

    #[test]
    fn arrows_in_a_waveform_skip_what_it_does_not_hold() {
        let scene = crate::wave::tests::Scene::new();
        let mut bench = Bench::new("wave-keys-gaps");
        let root = split("column", tabs("waveform"), tabs("spectrogram"));
        bench.arrange(json!({ "windows": [{ "number": 1, "root": root }] }));
        let panels = [0, 1].map(|index| panel(&bench, MAIN, index));
        bench.feed(waves(&scene, Reading::Pending));
        bench.act(Action::Freeze);
        for id in panels {
            bench.app.workspace.set_span(id, 3.5);
        }
        bench.app.workspace.focus(MAIN, panels[0]);
        bench.rest();
        walk(&mut bench, Key::ArrowLeft);
        let right = walk(&mut bench, Key::ArrowRight);
        let mut left = walk(&mut bench, Key::ArrowLeft);
        left.reverse();
        let mut ends = Vec::new();
        for moments in [right, left] {
            let mut visited = std::collections::HashSet::new();
            let places = moments.iter().map(|moment| {
                let holds = |part: &(u64, std::ops::Range<u64>, bool)| {
                    part.0 == moment.era.epoch && part.1.contains(&moment.frame)
                };
                visited.insert(scene.parts.iter().position(holds).expect("a gap"));
                scene.at(moment.era.epoch, moment.frame)
            });
            let places: Vec<_> = places.collect();
            assert!(places.is_sorted_by(|a, b| a < b), "{places:?}");
            assert_eq!(visited.len(), scene.parts.len(), "{visited:?}");
            ends.push([places[0], places[places.len() - 1]]);
        }
        // The first press of each walk is one step away from where the other one ended.
        let last = scene.end - 1;
        assert_eq!(ends, [[1680, last], [0, last - 1680]]);
        // Both pictures show the moment, also if only one has anything there.
        bench.pass(MAIN, Vec::new());
        let (shapes, _) = bench.pass(MAIN, Vec::new());
        let whole = Rect::EVERYTHING;
        let lines = lines(&shapes, whole).0;
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0], lines[1]);
    }

    #[test]
    fn a_reading_says_which_input_reached_full_scale() {
        let read = |name: &str, channels: Channels, peaks: [f32; 4]| {
            let mut bench = Bench::new("wave-input");
            let root = channel("waveform", name);
            bench.arrange(json!({ "windows": [{ "number": 1, "root": root }] }));
            bench.feed(vec![running("output:1.1", 1, channels)]);
            bench.feed(steady(1, 0..480_256, levels(peaks, -30.0)));
            bench.act(Action::Freeze);
            let frame = 300_000;
            bench.app.cursor = Some(Cursor {
                moment: Some(Moment {
                    era: Era {
                        engine: 0,
                        epoch: 1,
                    },
                    frame,
                }),
                pass: None,
                hz: None,
                panel: panel(&bench, MAIN, 0),
                window: MAIN,
                linked: true,
                by_key: true,
                found: Default::default(),
            });
            bench.pass(MAIN, Vec::new());
            let (shapes, _) = bench.pass(MAIN, Vec::new());
            let texts = texts(&shapes);
            let reading = texts.into_iter().find(|text| text.contains("RMS"));
            let reading = reading.unwrap().replace('\n', "   ");
            let parts = reading
                .split("   ")
                .filter(|part| part.contains("full scale"));
            parts.map(str::to_owned).collect::<Vec<_>>()
        };
        use Channels::{Mono, Stereo};
        let none: [&str; 0] = [];
        let left = "Left input over full scale";
        for name in ["stereo", "left", "mid", "side"] {
            assert_eq!(read(name, Stereo, [1.06, 0.86, 0.3, 0.2]), [left], "{name}");
            assert_eq!(read(name, Stereo, [0.9, 0.8, 1.3, 1.2]), none, "{name}");
        }
        // A panel for one channel is only about that one.
        assert_eq!(read("right", Stereo, [1.06, 0.86, 0.3, 0.2]), none);
        assert_eq!(read("left", Stereo, [0.9, 1.0, 0.3, 0.2]), none);
        for name in ["stereo", "right", "side"] {
            let right = "Right input at full scale";
            assert_eq!(read(name, Stereo, [0.9, 1.0, 0.3, 0.2]), [right], "{name}");
        }
        let both = "Both inputs at full scale";
        assert_eq!(read("mid", Stereo, [1.0, 1.0, 1.4, 0.0]), [both]);
        let each = [left, "Right input at full scale"];
        assert_eq!(read("side", Stereo, [1.1, 1.0, 1.4, 0.1]), each);
        // The only channel of a mono source is its input, whatever is chosen.
        for name in ["stereo", "side"] {
            let expected = ["Input over full scale"];
            assert_eq!(read(name, Mono, [1.1; 4]), expected, "{name}");
        }
    }

    #[test]
    fn a_mono_source_has_the_same_scale_whatever_channel_is_chosen() {
        let heights = ["left", "mid", "side"].map(|name| {
            let mut bench = Bench::new("wave-mono-scale");
            let root = channel("waveform", name);
            bench.arrange(json!({ "windows": [{ "number": 1, "root": root }] }));
            bench.feed(vec![running("output:1.1", 1, Channels::Mono)]);
            bench.feed(steady(1, 0..480_256, levels([0.9; 4], -30.0)));
            let shapes = draw_until_calm(&mut bench);
            let bars = bars(&shapes, peak_colors()[0], 0.0, 1.0);
            let [top, bottom] = bars.values().next().unwrap();
            bottom - top
        });
        assert_eq!(heights, [heights[0]; 3]);
    }

    #[test]
    fn scale_and_gain_of_a_waveform_change_the_picture_and_can_be_undone() {
        let mut bench = Bench::new("wave-scale");
        let root = split("column", tabs("spectrogram"), channel("waveform", "left"));
        bench.arrange(json!({ "windows": [{ "number": 1, "root": root }] }));
        let waveform = panel(&bench, MAIN, 1);
        bench.feed(vec![running("output:1.5", 1, Channels::Stereo)]);
        bench.feed(steady(1, 0..512_000, levels([0.25; 4], -30.0)));
        draw_until_calm(&mut bench);
        bench.act(Action::Freeze);
        bench.rest();
        let height = |bench: &mut Bench| {
            let (shapes, _) = bench.pass(MAIN, Vec::new());
            let left = plot(&shapes, 0).left();
            let bars = bars(&shapes, peak_colors()[0], left, 1.0);
            let [top, bottom] = bars.values().next().unwrap();
            (bottom - top) as f32
        };
        let change = |bench: &mut Bench, change: &dyn Fn(&mut Wave)| {
            let panel = bench.app.workspace.panel_mut(waveform).unwrap();
            let View::Waveform(view) = &mut panel.view else {
                unreachable!()
            };
            change(view);
            bench.record();
        };
        let usual = height(&mut bench);
        change(&mut bench, &|view| view.gain_db = 6.0206);
        let louder = height(&mut bench);
        assert!((louder / usual - 2.0).abs() < 0.05, "{usual} {louder}");
        change(&mut bench, &|view| view.scale = Vertical::Decibels);
        let logarithmic = height(&mut bench);
        assert!(logarithmic > louder * 1.3, "{louder} {logarithmic}");
        bench.act(Action::Undo);
        assert_eq!(height(&mut bench), louder);
        bench.act(Action::Undo);
        assert_eq!(height(&mut bench), usual);
    }

    #[test]
    fn the_waveform_is_easy_to_find_and_changes_no_layout() {
        use crate::{
            action::ACTIONS,
            layout::{BUILTIN, LATER, builtin},
        };
        for name in BUILTIN.into_iter().filter(|name| !LATER.contains(name)) {
            let layout = serde_json::to_string(&builtin(name).unwrap()).unwrap();
            assert!(!layout.contains("waveform"), "{name}");
        }
        let add = |it: &&crate::action::Entry| it.action == Action::Add(Kind::Waveform);
        let entry = ACTIONS.iter().find(add).unwrap();
        for wanted in ["waveform", "add wave", "peaks", "rms", "amplitude"] {
            assert!(entry.score(wanted, "", "").is_some(), "{wanted}");
        }
    }

    #[test]
    #[ignore = "a measurement"]
    fn how_much_a_waveform_costs() {
        let mut bench = Bench::new("wave-cost");
        bench.arrange(json!({ "windows": [{ "number": 1, "root": tabs("waveform") }] }));
        let id = panel(&bench, MAIN, 0);
        bench.feed(vec![running("output:1.5", 1, Channels::Stereo)]);
        bench.feed(steady(1, 0..2_457_600, levels([0.5; 4], -20.0)));
        draw_until_calm(&mut bench);
        for (width, seconds) in [
            (1280.0, 12.0),
            (1280.0, 40.0),
            (3840.0, 12.0),
            (3840.0, 40.0),
        ] {
            bench.size = Some(vec2(width, 800.0));
            bench.app.workspace.set_span(id, seconds);
            bench.pass(MAIN, Vec::new());
            let start = std::time::Instant::now();
            for _ in 0..100 {
                let feed = bench.feed_lock();
                let signal = feed.live.view();
                let span = f64::from(seconds) * 48_000.0;
                let strip = Strip::new(signal.edge, span, width as usize);
                std::hint::black_box(signal.wave.columns(&signal.timeline, &strip));
            }
            let columns = start.elapsed().as_secs_f64() * 10.0;
            let start = std::time::Instant::now();
            for _ in 0..100 {
                bench.pass(MAIN, Vec::new());
            }
            let pass = start.elapsed().as_secs_f64() * 10.0;
            println!("{width} px, {seconds} s: columns {columns:.2} ms, whole pass {pass:.2} ms");
        }
        let bytes = size_of::<WaveBlock>();
        let size = 40.0 * 1500.0 * bytes as f64 / (1024.0 * 1024.0);
        println!("{size:.1} MiB for 40 s, {bytes} bytes each");
    }

    #[test]
    fn a_hidden_picture_is_not_drawn() {
        let mut bench = Bench::new("channel-still");
        let mut both = tabs("meters");
        let hidden = channel("spectrogram", "side")["tabs"][0].clone();
        both["tabs"].as_array_mut().unwrap().push(hidden);
        bench.arrange(json!({ "windows": [{ "number": 1, "root": both }] }));
        bench.feed(vec![running("output:1.5", 1, Channels::Stereo)]);
        assert_eq!(observed(&bench), [Projection::Side]);
        for block in 0..5 {
            let at = block * 100;
            bench.feed(rows(1, at..at + 100, &[(Projection::Side, -20.0)]));
            assert!(bench.rest(), "its rows ask for no redraw");
            let (shapes, _) = bench.pass(MAIN, Vec::new());
            let callback = |shape: &ClippedShape| matches!(shape.shape, Shape::Callback(_));
            assert!(!shapes.iter().any(callback), "and nothing goes to the GPU");
        }
    }

    /// What a touchscreen reports for two fingers, as winit and egui pass it on: the first one is
    /// also a pointer with its button down.
    struct Fingers([Pos2; 2]);

    impl Fingers {
        fn touch(&self, finger: usize, phase: TouchPhase) -> Event {
            Event::Touch {
                device_id: TouchDeviceId(1),
                id: TouchId(finger as u64),
                phase,
                pos: self.0[finger],
                force: None,
            }
        }

        fn button(&self, pressed: bool) -> Event {
            Event::PointerButton {
                pos: self.0[0],
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            }
        }

        fn first(&self) -> Vec<Event> {
            let moved = Event::PointerMoved(self.0[0]);
            vec![self.touch(0, TouchPhase::Start), moved, self.button(true)]
        }

        fn second(&self) -> Vec<Event> {
            vec![self.touch(1, TouchPhase::Start)]
        }

        fn slide(&mut self, to: [Pos2; 2]) -> Vec<Event> {
            self.0 = to;
            let moved = Event::PointerMoved(to[0]);
            let [first, second] = [0, 1].map(|finger| self.touch(finger, TouchPhase::Move));
            vec![first, moved, second]
        }

        fn lift(&self) -> Vec<Event> {
            let [first, second] = [0, 1].map(|finger| self.touch(finger, TouchPhase::End));
            vec![first, self.button(false), Event::PointerGone, second]
        }
    }

    /// Two fingers around a point, one next to the other.
    fn around(centre: Pos2, half: f32) -> [Pos2; 2] {
        [centre - vec2(half, 0.0), centre + vec2(half, 0.0)]
    }

    #[test]
    fn two_fingers_zoom_the_picture_they_began_on() {
        // In both windows, with both fingers at once or one after the other.
        for (over, together) in [(1, true), (1, false), (2, true), (2, false)] {
            let mut bench = bench("touch-pinch");
            let picture = plot(&bench.pass(over, Vec::new()).0, 0);
            let edge = |bench: &Bench| bench.feed_lock().live.view().edge;
            let before = edge(&bench);
            let centre = at(picture, 0.6, 0.5);
            // The moment in the middle between the fingers.
            let seconds = if over == 1 { 12.0 } else { 5.0 };
            let under = |edge: f64, span: f64| edge - 0.4 * span * 48_000.0;
            let anchor = under(before, seconds);

            let mut fingers = Fingers(around(centre, 40.0));
            if together {
                let both = [fingers.first(), fingers.second()].concat();
                bench.pass(over, both);
            } else {
                bench.pass(over, fingers.first());
                bench.pass(over, fingers.second());
            }
            bench.pass(over, Vec::new());
            for half in [50.0, 60.0, 70.0, 80.0] {
                bench.pass(over, fingers.slide(around(centre, half)));
            }
            let half = seconds as f32 / 2.0;
            for span in spans(&bench) {
                assert!((span - half).abs() < 0.001, "{over} {together}: {span}");
            }
            let moved = under(edge(&bench), seconds / 2.0) - anchor;
            let pixel = seconds * 48_000.0 / f64::from(picture.width());
            assert!(moved.abs() < pixel, "{over} {together}: {moved} samples");
            bench.pass(over, fingers.lift());
            bench.settle();
            assert!(bench.rest());
            assert!((spans(&bench)[0] - half).abs() < 0.001);
            // All of it is one step.
            bench.act(Action::Undo);
            assert_eq!((spans(&bench), edge(&bench)), (vec![12.0, 5.0], before));
        }
    }

    #[test]
    fn two_fingers_change_nothing_but_the_picture_they_began_on() {
        let mut bench = bench("touch-elsewhere");
        let (shapes, _) = bench.pass(MAIN, Vec::new());
        let [picture, trace] = [0, 1].map(|index| plot(&shapes, index));
        // From the oscilloscope on to the spectrogram.
        let mut fingers = Fingers(around(trace.center(), 40.0));
        bench.pass(MAIN, [fingers.first(), fingers.second()].concat());
        for half in [60.0, 90.0, 120.0] {
            bench.pass(MAIN, fingers.slide(around(picture.center(), half)));
        }
        bench.pass(MAIN, fingers.lift());
        bench.settle();
        assert_eq!(spans(&bench), [12.0, 5.0], "it began on the oscilloscope");

        // The other way round it goes on.
        let mut fingers = Fingers(around(picture.center(), 40.0));
        bench.pass(MAIN, [fingers.first(), fingers.second()].concat());
        bench.pass(MAIN, Vec::new());
        bench.pass(MAIN, fingers.slide(around(trace.center(), 80.0)));
        bench.pass(MAIN, fingers.lift());
        bench.settle();
        assert_eq!(spans(&bench), [6.0, 6.0], "it began on the picture");
        bench.act(Action::Undo);

        // Something that lies over the picture keeps it for itself, also if it closes meanwhile.
        let open = Command::Action(Action::CommandPalette);
        bench.app.commands.push(open);
        for _ in 0..3 {
            bench.pass(MAIN, Vec::new());
        }
        let centre = pos2(640.0, picture.top() + 90.0);
        let above = bench.ctx.layer_id_at(centre).unwrap();
        assert_ne!(above.order, eframe::egui::Order::Background);
        let mut fingers = Fingers(around(centre, 40.0));
        bench.pass(MAIN, [fingers.first(), fingers.second()].concat());
        bench.pass(MAIN, fingers.slide(around(centre, 60.0)));
        bench.app.overlay = None;
        bench.pass(MAIN, fingers.slide(around(centre, 90.0)));
        bench.pass(MAIN, fingers.lift());
        bench.settle();
        assert_eq!(spans(&bench), [12.0, 5.0], "it began on the palette");
    }

    #[test]
    fn a_finger_that_rests_during_a_pinch_opens_no_menu() {
        let mut bench = bench("touch-menu");
        let picture = plot(&bench.pass(MAIN, Vec::new()).0, 0);
        let menu = |shapes: &[ClippedShape]| texts(shapes).contains(&"Duplicate");
        let from = around(picture.center(), 40.0);
        let mut fingers = Fingers(from);
        bench.pass(MAIN, [fingers.first(), fingers.second()].concat());
        // For longer than a long press takes.
        for step in 0..100 {
            let to = from[1] + vec2(step as f32, 0.0);
            let (shapes, _) = bench.pass(MAIN, fingers.slide([from[0], to]));
            assert!(!menu(&shapes), "after {step} passes");
        }
        assert!(spans(&bench)[0] < 7.0);
        bench.pass(MAIN, fingers.lift());
        bench.settle();
        // One finger alone still opens it.
        let mut shown = false;
        bench.pass(MAIN, fingers.first());
        for _ in 0..100 {
            shown |= menu(&bench.pass(MAIN, Vec::new()).0);
        }
        assert!(shown);
    }

    #[test]
    fn a_cancelled_turn_never_comes_back() {
        let touchpad = Event::MouseWheel {
            unit: eframe::egui::MouseWheelUnit::Point,
            delta: vec2(0.0, -30.0),
            phase: eframe::egui::TouchPhase::Move,
            source: eframe::egui::MouseWheelSource::Unknown,
            modifiers: Modifiers::NONE,
        };
        let next = [
            ("pan", turn(vec2(0.0, 40.0), Modifiers::SHIFT)),
            ("back", wheel(vec2(0.0, -40.0))),
            ("on", wheel(vec2(0.0, 40.0))),
            ("pinch", Event::Zoom(1.2)),
            ("touchpad", touchpad),
        ];
        // Moves the wheel in a window after an earlier turn there, which was undone in the same or
        // in another window some passes before.
        let run = |over: u32, cancelled: Option<(u32, usize)>, event: &Event| {
            let mut bench = bench("link-cancelled");
            for number in [1, 2] {
                let picture = plot(&bench.pass(number, Vec::new()).0, 0);
                let pointer = Event::PointerMoved(at(picture, 0.7, 0.4));
                bench.pass(number, vec![pointer]);
            }
            let edge = |bench: &Bench| bench.feed_lock().live.view().edge;
            let before = edge(&bench);
            if let Some((by, delay)) = cancelled {
                bench.pass(over, vec![wheel(vec2(0.0, 40.0)); 3]);
                bench.pass(over, Vec::new());
                bench.pass(by, undo());
                (0..delay).for_each(|_| drop(bench.pass(over, Vec::new())));
                assert_eq!((spans(&bench), edge(&bench)), (vec![12.0, 5.0], before));
                assert!(bench.app.history.can_redo());
            }
            bench.pass(over, vec![event.clone()]);
            for _ in 0..30 {
                bench.pass(1, Vec::new());
                bench.pass(2, Vec::new());
            }
            let after = (spans(&bench), edge(&bench), bench.app.history.can_redo());
            if after.0 != [12.0, 5.0] {
                // It is a step of its own.
                bench.act(Action::Undo);
                assert_eq!((spans(&bench), edge(&bench)), (vec![12.0, 5.0], before));
            }
            after
        };
        let mut faults = Vec::new();
        for (name, event) in &next {
            for over in [1, 2] {
                let expected = run(over, None, event);
                assert!(expected.0 != [12.0, 5.0] || *name == "pan", "{expected:?}");
                for by in [1, 2] {
                    for delay in [0, 1, 2, 4, 8, 24] {
                        let found = run(over, Some((by, delay)), event);
                        let near = (found.0[0] - expected.0[0]).abs() < 0.001
                            && (found.1 - expected.1).abs() < 5.0
                            && (*name != "pan" || found.2);
                        if !near {
                            faults.push((name, over, by, delay, found, expected.clone()));
                        }
                    }
                }
            }
        }
        assert!(faults.is_empty(), "{} {faults:?}", faults.len());
    }

    #[test]
    fn undo_brings_back_the_place_and_not_only_the_span() {
        let mut bench = bench("link-place");
        let picture = plot(&bench.pass(MAIN, Vec::new()).0, 0);
        bench.pass(MAIN, vec![Event::PointerMoved(at(picture, 0.7, 0.3))]);
        assert!(bench.rest());
        let state = |bench: &Bench| {
            let edge = bench.feed_lock().live.view().edge;
            (edge, bench.app.cursor.unwrap().moment, spans(bench))
        };
        let before = state(&bench);
        bench.pass(MAIN, vec![wheel(vec2(0.0, 120.0))]);
        bench.settle();
        assert!(bench.rest());
        let zoomed = state(&bench);
        assert!(zoomed.0 < before.0 && zoomed.2 != before.2);
        for _ in 0..2 {
            bench.act(Action::Undo);
            assert!(bench.rest());
            assert_eq!(state(&bench), before);
            bench.act(Action::Redo);
            assert!(bench.rest());
            assert_eq!(state(&bench), zoomed);
        }
        // In another frozen picture that place means nothing.
        bench.act(Action::Freeze);
        more(&mut bench, 600);
        bench.act(Action::Freeze);
        bench.act(Action::Undo);
        assert!(bench.rest());
        let live = &bench.feed_lock().live;
        assert_eq!(live.view().edge, live.newest_edge(true));
    }

    #[test]
    fn a_window_whose_history_is_hidden_is_left_alone() {
        let mut bench = bench("link-hidden");
        let mut hidden = tabs("audit");
        hidden["tabs"]
            .as_array_mut()
            .unwrap()
            .push(json!({ "kind": "mel" }));
        bench.arrange(json!({ "windows": [
            { "number": 1, "root": tabs("spectrogram") },
            { "number": 2, "root": hidden },
            { "number": 3, "root": tabs("mel") },
        ] }));
        assert!(bench.rest());
        let picture = panel(&bench, MAIN, 0);
        bench.app.workspace.focus(MAIN, picture);
        bench.settle();
        assert!(bench.rest());
        let saved = |bench: &Bench| std::fs::read_to_string(bench.file()).unwrap_or_default();

        bench.app.commands.push(Command::Pan(-9600.0));
        bench.pass(MAIN, Vec::new());
        assert!(bench.is_asked(3) && !bench.is_asked(2), "moved");
        assert!(bench.rest());

        // Until the change is recorded and saved as well.
        let before = saved(&bench);
        bench.pass(MAIN, press(Key::Plus));
        assert!(bench.is_asked(3) && !bench.is_asked(2), "zoomed");
        let end = std::time::Instant::now() + Duration::from_secs(5);
        while saved(&bench) == before && std::time::Instant::now() < end {
            bench.pass(MAIN, Vec::new());
            assert!(!bench.is_asked(2), "recorded");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_ne!(saved(&bench), before);
        std::thread::sleep(Duration::from_millis(100));
        assert!(!bench.is_asked(2), "saved");
        // The hidden one has the new span nevertheless.
        assert_eq!(spans(&bench), [9.6; 3]);
    }

    #[test]
    fn numbers_on_the_time_axes_are_all_different() {
        let mut bench = bench("axis-numbers");
        bench.arrange(json!({ "windows": [
            { "number": 1, "root": tabs("spectrogram") },
            { "number": 2, "root": tabs("scope") },
        ] }));
        bench.size = Some(vec2(1600.0, 500.0));
        for (seconds, milliseconds, back) in
            [(1.0, 1.0, 0.0), (1.0, 2.0, 60_000.0), (12.0, 20.0, 0.0)]
        {
            let picture = panel(&bench, MAIN, 0);
            bench.app.workspace.set_span(picture, seconds);
            bench.app.document.settings.analysis.scope_ms = milliseconds;
            bench.run(Command::Pan(-back));
            assert!(bench.rest());
            for number in [MAIN, 2] {
                let (shapes, _) = bench.pass(number, Vec::new());
                let unit = if number == MAIN { " s" } else { " ms" };
                let mut labels = texts(&shapes);
                labels.retain(|text| text.ends_with(unit) && text.len() < 16);
                let count = labels.len();
                labels.sort_unstable();
                labels.dedup();
                assert!(count > 5 && labels.len() == count, "{seconds}: {labels:?}");
            }
        }
    }

    #[test]
    fn history_that_is_not_kept_is_not_offered_in_silence() {
        let mut bench = Bench::new("horizon");
        bench.arrange(json!({ "windows": [{ "number": 1, "root": tabs("spectrogram") }] }));
        let mut feed = |rows: std::ops::Range<u64>| {
            let rows = rows.map(|index| {
                let row = row(1, 1024 + index * 512, -30.0);
                let sample_rate = 192_000;
                EngineEvent::Spectrum(klangbild_core::SpectrumRow { sample_rate, ..row })
            });
            bench.feed(rows.collect());
            for _ in 0..80 {
                bench.pass(MAIN, Vec::new());
            }
            let (shapes, _) = bench.pass(MAIN, Vec::new());
            let texts = texts(&shapes);
            texts
                .into_iter()
                .find(|text| text.contains("kept"))
                .map(str::to_owned)
        };
        // At first it only has not been recorded yet. 12 s never fit at this rate.
        assert_eq!(feed(0..1000), None);
        assert_eq!(feed(1000..5000).unwrap(), "Only 10.2 s are kept");
    }

    #[test]
    fn different_changes_are_undone_one_by_one() {
        let mut bench = bench("link-kinds");
        let picture = panel(&bench, MAIN, 0);
        bench.app.workspace.focus(MAIN, picture);
        bench.settle();
        let linked = |bench: &mut Bench| bench.app.workspace.panel_mut(picture).unwrap().linked;
        // One pass is 20 ms, far less than the pause that ends a turn of the wheel.
        bench.pass(MAIN, press(Key::Plus));
        bench.pass(MAIN, press(Key::L));
        bench.pass(MAIN, press(Key::Plus));
        bench.settle();
        assert_eq!(
            (spans(&bench), linked(&mut bench)),
            (vec![9.6 / 1.25, 9.6], false)
        );
        bench.act(Action::Undo);
        assert_eq!((spans(&bench), linked(&mut bench)), (vec![9.6, 9.6], false));
        bench.act(Action::Undo);
        assert_eq!((spans(&bench), linked(&mut bench)), (vec![9.6, 9.6], true));
        bench.act(Action::Undo);
        assert_eq!(spans(&bench), [12.0, 5.0]);
    }

    #[test]
    fn the_cursor_reaches_whom_its_panel_is_linked_to_now() {
        // Every way in which the panel can leave the others.
        type Leave = fn(&mut Bench, PanelId);
        let ways: [(&str, Leave); 4] = [
            ("unlink", |bench, _| {
                bench.pass(MAIN, press(Key::L));
            }),
            ("close", |bench, _| bench.act(Action::ClosePanel)),
            ("undo", |bench, id| {
                // It was unlinked, linked again, and that is undone.
                bench.app.workspace.panel_mut(id).unwrap().linked = false;
                bench.settle();
                bench.app.workspace.panel_mut(id).unwrap().linked = true;
                bench.settle();
                bench.pass(MAIN, press(Key::ArrowLeft));
                bench.act(Action::Undo);
            }),
            ("layout", |bench, _| bench.act(Action::Layout(1))),
        ];
        for (name, leave) in ways {
            let mut bench = bench(&format!("cursor-{name}"));
            let source = panel(&bench, MAIN, 0);
            let mel = panel(&bench, 2, 0);
            bench.app.workspace.focus(MAIN, source);
            bench.pass(MAIN, press(Key::ArrowLeft));
            assert!(bench.rest());
            let (second, _) = bench.pass(2, Vec::new());
            assert_eq!(lines(&second, plot(&second, 0)).0.len(), 1, "{name}");

            leave(&mut bench, source);
            // An unlinked panel goes on, so there is no rest.
            bench.rest();
            if bench.app.workspace.panel_mut(mel).is_none() {
                assert_eq!(bench.app.cursor, None, "{name}");
                continue;
            }
            let (second, _) = bench.pass(2, Vec::new());
            let marks = lines(&second, plot(&second, 0));
            assert_eq!(marks, (vec![], vec![]), "{name}");
        }

        // Moving the panel to another window is not leaving.
        let mut bench = bench("cursor-moved");
        bench.app.workspace.focus(MAIN, panel(&bench, MAIN, 0));
        bench.pass(MAIN, press(Key::ArrowLeft));
        let cursor = bench.app.cursor.unwrap();
        bench.act(Action::DetachPanel);
        let now = bench.app.cursor.unwrap();
        assert_eq!((now.moment, now.linked), (cursor.moment, true));
        assert_ne!(now.window, cursor.window);
    }

    #[test]
    fn time_is_reachable_with_the_keyboard() {
        let mut bench = bench("link-keys");
        let picture = panel(&bench, MAIN, 0);
        bench.app.workspace.focus(MAIN, picture);
        bench.pass(MAIN, press(Key::Minus));
        assert_eq!(spans(&bench), [15.0, 15.0]);
        bench.pass(MAIN, press(Key::Plus));
        bench.pass(MAIN, press(Key::Plus));
        assert_eq!(spans(&bench), [9.6, 9.6]);
        // The oscilloscope has no span of its own, but shares the time of the others.
        bench.app.workspace.focus(MAIN, panel(&bench, MAIN, 1));
        bench.pass(MAIN, press(Key::Num0));
        assert_eq!(spans(&bench), [12.0, 12.0]);

        let edge = |bench: &Bench| bench.feed_lock().live.view().edge;
        let newest = edge(&bench);
        let shift = |key| {
            let event = Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::SHIFT,
            };
            vec![event]
        };
        bench.run(Command::Action(Action::Pan(Side::Left)));
        // The signal is shorter than the span, so half of the picture is the limit.
        assert_eq!(edge(&bench), 12.0 * 48_000.0 / 2.0);
        bench.run(Command::Action(Action::Pan(Side::Right)));
        assert_eq!(edge(&bench), newest);
        bench.pass(MAIN, press(Key::Plus));
        bench.app.workspace.set_span(picture, 2.0);
        bench.pass(MAIN, shift(Key::ArrowLeft));
        assert!(
            (edge(&bench) - (newest - 9600.0)).abs() < 0.01,
            "{}",
            edge(&bench)
        );
        bench.pass(MAIN, shift(Key::ArrowRight));
        assert_eq!(edge(&bench), newest);

        // Every reason is told instead of doing nothing.
        let why = |bench: &Bench, action| bench.app.obstacle(action, MAIN).unwrap_or("");
        assert_eq!(why(&bench, Action::Pan(Side::Left)), "");
        bench.act(Action::Freeze);
        assert!(why(&bench, Action::Pan(Side::Left)).contains("Freeze"));
        bench.app.workspace.focus(MAIN, picture);
        bench.act(Action::LinkPanel);
        bench.act(Action::Freeze);
        assert!(why(&bench, Action::Pan(Side::Left)).contains("unlinked"));
    }

    /// Where a text is, without the space around its letters.
    pub fn place(shapes: &[ClippedShape], wanted: &str) -> Option<Rect> {
        shapes.iter().find_map(|shape| match &shape.shape {
            Shape::Text(text) if text.galley.text() == wanted => {
                let ink = text.galley.mesh_bounds.translate(text.pos.to_vec2());
                Some(ink.intersect(shape.clip_rect))
            }
            _ => None,
        })
    }

    /// Whether a text says which moment a reading is from. No axis has such digits here.
    fn is_note(text: &str) -> bool {
        let age = text
            .strip_prefix('\u{2212}')
            .and_then(|it| it.strip_suffix(" s"));
        let digits = age.and_then(|age| age.split_once('.'));
        let is_age = digits.is_some_and(|(_, digits)| digits.len() == 2);
        is_age || text == "live" || text == "at end" || text.starts_with("held at")
    }

    pub fn click(at: Pos2) -> Vec<Event> {
        let button = |pressed| Event::PointerButton {
            pos: at,
            button: eframe::egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        vec![Event::PointerMoved(at), button(true), button(false)]
    }

    #[test]
    fn a_reading_tells_which_moment_it_is_from() {
        let mut bench = bench("note");
        bench.act(Action::Freeze);
        bench.arrange(json!({ "windows": [
            { "number": 1, "root": tabs("spectrogram") },
            { "number": 2, "root": tabs("meters") },
            { "number": 3, "root": tabs("scope") },
            { "number": 4, "root": tabs("stereo") },
        ] }));
        let notes = |bench: &mut Bench| {
            [2, 3, 4].map(|number| {
                let (shapes, _) = bench.pass(number, Vec::new());
                let mut texts = texts(&shapes).into_iter();
                let note = texts.find(|text| is_note(text));
                note.unwrap_or("").to_owned()
            })
        };
        let picture = plot(&bench.pass(MAIN, Vec::new()).0, 0);
        assert_eq!(notes(&mut bench), ["", "", ""], "there is nothing to say");
        bench.pass(MAIN, vec![Event::PointerMoved(at(picture, 0.5, 0.5))]);
        assert_eq!(notes(&mut bench), ["live"; 3]);
        bench.act(Action::Freeze);
        assert!(bench.rest());
        // The meters end at 600 * 512, the record at 590 * 512 + 960. The input goes on until
        // 601 * 512, which is what the ages in the picture count from as well.
        let expected = ["\u{2212}0.01", "\u{2212}0.10", "\u{2212}0.01"];
        // The header says that it is held, so the note does not.
        assert_eq!(notes(&mut bench), expected.map(|age| format!("{age} s")));
        for headers in [Headers::Hover, Headers::Hidden] {
            bench.app.document.settings.appearance.headers = headers;
            let full = expected.map(|age| format!("held at {age} s"));
            assert_eq!(notes(&mut bench), full, "{headers:?}");
        }
        // Nor does it if there is only room for the title.
        bench.app.document.settings.appearance.headers = Headers::Shown;
        bench.size = Some(vec2(120.0, 300.0));
        assert_eq!(notes(&mut bench)[1], "held at \u{2212}0.10 s");
        bench.size = None;
        // Without a moment there is nothing to compare with.
        bench.pass(MAIN, vec![Event::PointerGone]);
        assert_eq!(notes(&mut bench), ["", "", ""]);

        // A reading of the last input has no offset.
        bench.act(Action::Freeze);
        let end = Stamp {
            epoch: 1,
            frame: 601 * 512,
        };
        bench.feed(vec![EngineEvent::Meters(Meters {
            end,
            ..Default::default()
        })]);
        bench.act(Action::Freeze);
        bench.pass(MAIN, vec![Event::PointerMoved(at(picture, 0.5, 0.5))]);
        assert_eq!(notes(&mut bench)[0], "at end");
        bench.app.document.settings.appearance.headers = Headers::Hidden;
        assert_eq!(notes(&mut bench)[0], "held at end");
    }

    #[test]
    fn a_waiting_trigger_shows_the_age_of_its_trace() {
        let mut bench = bench("trigger");
        bench.act(Action::Freeze);
        bench.arrange(json!({ "windows": [
            { "number": 1, "root": tabs("spectrogram") },
            { "number": 2, "root": tabs("scope") },
        ] }));
        bench.app.document.settings.analysis.trigger = crate::settings::Trigger::Normal;
        // Far more than the history keeps, and no new trace.
        for from in (600..5600).step_by(100) {
            more(&mut bench, from);
        }
        let picture = plot(&bench.pass(MAIN, Vec::new()).0, 0);
        // The trace ended at 590 * 512 + 960, and the input at 5601 * 512.
        let seconds = (5601.0 * 512.0 - (590.0 * 512.0 + 960.0)) / 48_000.0;
        let expected = format!("waiting for trigger, \u{2212}{seconds:.1} s");
        for x in [None, Some(0.9)] {
            let pointer = x.map(|x| Event::PointerMoved(at(picture, x, 0.5)));
            bench.pass(MAIN, pointer.into_iter().collect());
            let (shapes, _) = bench.pass(2, Vec::new());
            let texts = texts(&shapes);
            assert!(!texts.contains(&"live"), "{x:?}: {texts:?}");
            assert!(texts.contains(&expected.as_str()), "{x:?}: {texts:?}");
        }
        // Also while the pointer is on the trace itself, or next to it.
        for (milliseconds, x) in [(20.0, 0.5), (20.0, 0.97), (40.0, 0.9)] {
            bench.app.document.settings.analysis.scope_ms = milliseconds;
            let trace = plot(&bench.pass(2, Vec::new()).0, 0);
            bench.pass(2, vec![Event::PointerMoved(at(trace, x, 0.9))]);
            let (shapes, _) = bench.pass(2, Vec::new());
            let texts = texts(&shapes);
            let reads = texts
                .iter()
                .any(|text| text.ends_with(" ms") && text.contains('.'));
            assert_eq!(reads, milliseconds == 20.0, "{texts:?}");
            assert!(texts.contains(&expected.as_str()), "{x}: {texts:?}");
            // Both can be read.
            let ink = |text: &&str| place(&shapes, text).unwrap();
            let note = ink(&expected.as_str());
            let tag = texts.iter().rfind(|text| text.ends_with(" ms"));
            if let Some(tag) = tag.filter(|_| reads) {
                assert!(!ink(tag).intersects(note), "{x}: {tag} covers the note");
            }
        }
        bench.pass(2, vec![Event::PointerGone]);
        bench.app.document.settings.analysis.scope_ms = 20.0;
        // The age stays when the picture is held, although its row is long gone.
        bench.act(Action::Freeze);
        bench.pass(MAIN, vec![Event::PointerMoved(at(picture, 0.8, 0.5))]);
        let age = format!("\u{2212}{seconds:.2} s");
        let (shapes, _) = bench.pass(2, Vec::new());
        let texts = texts(&shapes);
        assert!(texts.iter().any(|text| text.contains(&age)), "{texts:?}");

        // The window is drawn while the trace gets older, but only for such a trigger.
        use crate::{live::Parts, panels::parts, settings::Trigger};
        let scope = View::new(Kind::Scope);
        assert_ne!(parts(&scope, Trigger::Normal), Parts::SCOPE);
        assert_eq!(parts(&scope, Trigger::Auto), Parts::SCOPE);
    }

    #[test]
    fn nothing_is_called_live_without_a_source() {
        let mut bench = bench("cursor-gone");
        let own = panel(&bench, 2, 0);
        bench.app.workspace.panel_mut(own).unwrap().linked = false;
        let says = |bench: &mut Bench, word: &str| {
            let (shapes, _) = bench.pass(2, Vec::new());
            texts(&shapes).contains(&word)
        };
        assert!(says(&mut bench, "live") && says(&mut bench, "now"));
        for status in [
            klangbild_core::Status::Lost {
                label: "Player".to_owned(),
            },
            klangbild_core::Status::Connecting,
            klangbild_core::Status::Idle,
        ] {
            bench.feed(vec![EngineEvent::Status(status.clone())]);
            assert!(!says(&mut bench, "live"), "{status:?}");
            assert!(!says(&mut bench, "now"), "{status:?}");
            assert!(says(&mut bench, "own time"), "{status:?}");
            // The others are still held.
            assert!(says(&mut bench, "held"), "{status:?}");
        }
    }

    #[test]
    fn a_view_without_a_reading_is_not_called_live() {
        let mut bench = Bench::new("cursor-no-trace");
        bench.arrange(json!({ "windows": [
            { "number": 1, "root": tabs("spectrogram") },
            { "number": 2, "root": tabs("scope") },
        ] }));
        bench.app.document.settings.analysis.trigger = crate::settings::Trigger::Normal;
        let mut events = vec![running("output:1.5", 1, Channels::Stereo)];
        let rows = (0..200).map(|index| row(1, 1024 + index * 512, -30.0));
        events.extend(rows.map(EngineEvent::Spectrum));
        bench.feed(events);
        let picture = plot(&bench.pass(MAIN, Vec::new()).0, 0);
        bench.pass(MAIN, vec![Event::PointerMoved(at(picture, 0.95, 0.5))]);
        assert!(bench.app.cursor.unwrap().moment.is_some());
        let (second, _) = bench.pass(2, Vec::new());
        let texts = texts(&second);
        assert!(texts.contains(&"Waiting for the trigger"), "{texts:?}");
        assert!(!texts.iter().any(|text| is_note(text)), "{texts:?}");
    }

    #[test]
    fn escape_hides_the_cursor_until_the_pointer_moves() {
        let mut bench = bench("cursor-hide");
        bench.app.workspace.focus(MAIN, panel(&bench, MAIN, 0));
        let picture = plot(&bench.pass(MAIN, Vec::new()).0, 0);
        let pointer = at(picture, 0.8, 0.3);
        for by_key in [false, true] {
            bench.pass(MAIN, vec![Event::PointerMoved(pointer)]);
            if by_key {
                bench.pass(MAIN, press(Key::ArrowLeft));
            }
            assert_eq!(bench.app.cursor.unwrap().by_key, by_key);
            bench.pass(MAIN, press(Key::Escape));
            assert!(bench.rest());
            assert_eq!(bench.app.cursor, None, "the pointer has not moved");
            let (second, _) = bench.pass(2, Vec::new());
            assert_eq!(lines(&second, plot(&second, 0)), (vec![], vec![]));
            let moved = pointer + vec2(3.0, 0.0);
            bench.pass(MAIN, vec![Event::PointerMoved(moved)]);
            assert!(bench.app.cursor.is_some());
            assert!(bench.rest());
            assert!(bench.app.cursor.is_some(), "and it stays");
        }
        // The keyboard brings it back as well.
        bench.pass(MAIN, press(Key::Escape));
        bench.pass(MAIN, press(Key::ArrowLeft));
        assert!(bench.rest() && bench.app.cursor.unwrap().by_key);
    }

    #[test]
    fn a_header_shows_link_and_state_and_changes_the_link() {
        let mut bench = bench("header");
        let own = panel(&bench, 2, 0);
        let linked = |bench: &mut Bench| bench.app.workspace.panel_mut(own).unwrap().linked;
        let (second, _) = bench.pass(2, Vec::new());
        let held = place(&second, "held").expect("a state");
        bench.pass(2, click(held.center()));
        bench.pass(2, Vec::new());
        assert!(!linked(&mut bench));
        let (second, _) = bench.pass(2, vec![Event::PointerGone]);
        let live = place(&second, "live").expect("another state");
        // Both are visible at once: what goes on, and that the rest is held.
        assert!(place(&second, "held").is_some());
        let main = bench.pass(MAIN, Vec::new()).0;
        assert!(texts(&main).contains(&"Linked frozen"));
        bench.act(Action::Freeze);
        let second = bench.pass(2, Vec::new()).0;
        assert!(place(&second, "own time").is_some());
        let live = pos2(live.right(), live.center().y);
        bench.pass(2, click(live));
        bench.pass(2, Vec::new());
        assert!(linked(&mut bench));
        // Linked and running is the normal state, which needs no words.
        bench.settle();
        let second = bench.pass(2, vec![Event::PointerGone]).0;
        assert!(
            !texts(&second)
                .iter()
                .any(|text| ["held", "live", "own time"].contains(text))
        );
    }

    #[test]
    fn a_header_has_room_for_its_state() {
        let mut bench = bench("header-room");
        for kind in ["spectrogram", "mel", "bass", "scope", "stereo", "meters"] {
            bench.arrange(json!({ "windows": [
                { "number": 1, "root": tabs("audit") },
                { "number": 2, "root": tabs(kind) },
            ] }));
            for width in (90..420).step_by(15) {
                bench.size = Some(vec2(width as f32, 300.0));
                assert!(bench.rest());
                let (second, _) = bench.pass(2, Vec::new());
                let Some(held) = place(&second, "held") else {
                    assert!(width <= 170, "{kind}, {width}");
                    continue;
                };
                for shape in &second {
                    let Shape::Text(text) = &shape.shape else {
                        continue;
                    };
                    let ink = text.galley.mesh_bounds.translate(text.pos.to_vec2());
                    let ink = ink.intersect(shape.clip_rect);
                    let name = text.galley.text();
                    let apart = name == "held" || !ink.is_positive() || !ink.intersects(held);
                    assert!(apart, "{kind}, {width}: {name}");
                }
            }
        }
    }

    #[test]
    fn nothing_covers_the_title_of_a_narrow_panel() {
        let mut bench = bench("title-room");
        let mut faults = Vec::new();
        for (kind, title) in [
            ("spectrogram", "Spectrogram"),
            ("mel", "Mel"),
            ("bass", "Bass"),
            ("scope", "Oscilloscope"),
            ("stereo", "Stereo field"),
            ("meters", "Meters"),
        ] {
            bench.arrange(json!({ "windows": [
                { "number": 1, "root": tabs("audit") },
                { "number": 2, "root": tabs(kind) },
            ] }));
            let own = panel(&bench, 2, 0);
            for (linked, maximized) in [(true, false), (false, false), (false, true), (true, true)]
            {
                bench.app.workspace.panel_mut(own).unwrap().linked = linked;
                bench.app.workspace.window_mut(2).unwrap().maximized = maximized.then_some(own);
                for width in (90..300).step_by(6) {
                    bench.size = Some(vec2(width as f32, 300.0));
                    bench.pass(2, Vec::new());
                    let (shapes, _) = bench.pass(2, Vec::new());
                    let is_title = |shape: &ClippedShape| matches!(&shape.shape, Shape::Text(text) if text.galley.text() == title);
                    let index = shapes.iter().position(is_title).expect("a title");
                    let ink = place(&shapes[index..], title).unwrap().shrink(1.0);
                    let over = shapes[index + 1..].iter().any(|shape| {
                        // A text without letters has no extent at all.
                        let area = shape.shape.visual_bounding_rect();
                        area.is_finite()
                            && area.intersect(shape.clip_rect).intersect(ink).is_positive()
                    });
                    if over {
                        faults.push((title, linked, maximized, width));
                    }
                }
            }
        }
        assert!(faults.is_empty(), "{} {faults:?}", faults.len());
    }

    #[test]
    fn help_is_there_when_a_panel_is_maximized() {
        let mut bench = bench("maximized-help");
        let picture = panel(&bench, MAIN, 0);
        bench.app.workspace.window_mut(MAIN).unwrap().maximized = Some(picture);
        let (main, _) = bench.pass(MAIN, Vec::new());
        let title = place(&main, "Spectrogram").expect("a title");
        // The first button after the title.
        let mut at = pos2(title.right() + 5.0, title.center().y);
        let shown = loop {
            bench.pass(MAIN, click(at));
            let (main, _) = bench.pass(MAIN, Vec::new());
            let texts: Vec<_> = texts(&main).into_iter().map(str::to_owned).collect();
            if texts.iter().any(|text| text.starts_with("Hide the cursor")) {
                break texts;
            }
            at.x += 10.0;
            assert!(at.x < 3000.0, "no help");
        };
        assert!(!shown.iter().any(|text| text == "Reset panel"), "{shown:?}");
    }

    #[test]
    fn help_names_the_keys_that_work() {
        use crate::{action::Keymap, panels::gestures};
        let mut own = std::collections::BTreeMap::new();
        own.insert("freeze".to_owned(), Some("F".to_owned()));
        own.insert("link".to_owned(), None);
        let keymap = Keymap::new(&own);
        let keys = |kind| -> Vec<String> {
            let all = gestures(&View::new(kind), &keymap);
            all.into_iter().map(|(keys, _)| keys).collect()
        };
        let picture = keys(Kind::Spectrogram);
        assert_eq!(picture[0], "Wheel");
        for expected in [
            "F",
            "Esc",
            "Shift+\u{2190}  Shift+\u{2192}",
            "\u{2191}  \u{2193}",
        ] {
            assert!(picture.iter().any(|keys| keys == expected), "{picture:?}");
        }
        assert!(!picture.iter().any(|keys| keys == "Space" || keys == "L"));
        assert_eq!(keys(Kind::Meters), ["F"]);
    }

    pub fn panel(bench: &Bench, window: u32, index: usize) -> PanelId {
        let window = bench.app.workspace.window(window).unwrap();
        let mut panels = window.dock.iter_all_tabs().map(|(_, panel)| panel.id);
        panels.nth(index).unwrap()
    }

    #[test]
    fn a_mono_part_names_its_input_whatever_channel_is_chosen() {
        for name in ["stereo", "left", "right", "mid", "side"] {
            let mut bench = Bench::new("wave-mono-input");
            bench.ctx.enable_accesskit();
            let root = channel("waveform", name);
            bench.arrange(json!({ "windows": [{ "number": 1, "root": root }] }));
            bench.feed(vec![named("Test", 1, Channels::Mono)]);
            bench.feed(steady(1, 0..102_400, levels([1.06; 4], -9.0)));
            bench.feed(vec![named("Mix", 2, Channels::Stereo)]);
            bench.feed(steady(
                2,
                0..102_400,
                levels([1.06, 0.84, 1.34, 0.156], -9.0),
            ));
            bench.act(Action::Freeze);
            bench.rest();
            let mut read = |x: f32| {
                bench.pass(MAIN, vec![Event::PointerMoved(pos2(x, 276.0))]);
                bench.pass(MAIN, Vec::new());
                let mut values = bench.spoken.iter().map(|(_, value)| value);
                values
                    .find(|value| value.contains("peak"))
                    .cloned()
                    .unwrap()
            };
            let mono = read(920.0);
            assert!(mono.starts_with("Mono peak 0.5 dBFS"), "{name}: {mono}");
            assert!(mono.contains(", Input over full scale, "), "{name}: {mono}");
            let stereo = read(1190.0);
            let left = stereo.contains("Left input over full scale");
            assert_eq!(left, name != "right", "{name}: {stereo}");
        }
    }

    #[test]
    fn opening_the_menu_of_a_panel_moves_no_divider() {
        for (ratio, axis) in [(0.97, "row"), (0.985, "column"), (0.6, "row")] {
            let mut bench = Bench::new("menu-share");
            let mut root = split(axis, tabs("spectrogram"), tabs("meters"));
            root["ratio"] = json!(ratio);
            bench.arrange(json!({ "windows": [{ "number": 1, "root": root }] }));
            bench.feed(signal());
            bench.rest();
            let before = bench.app.workspace.capture();
            let to = pos2(500.0, 300.0);
            let button = |pressed| Event::PointerButton {
                pos: to,
                button: PointerButton::Secondary,
                pressed,
                modifiers: Default::default(),
            };
            bench.pass(MAIN, vec![Event::PointerMoved(to)]);
            bench.pass(MAIN, vec![button(true)]);
            bench.pass(MAIN, vec![button(false)]);
            let mut shown = String::new();
            for _ in 0..4 {
                shown = texts(&bench.pass(MAIN, Vec::new()).0).join("|");
            }
            let name = if axis == "row" { "Width" } else { "Height" };
            assert!(shown.contains(name), "{shown}");
            assert_eq!(bench.app.workspace.capture(), before, "{ratio} {axis}");
        }
    }
}
