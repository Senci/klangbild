//! The cursor that all views share.
//!
//! It is a moment and a range of frequencies, never a place on screen. Every view works out for
//! itself what that means for it, and says so if it cannot show the moment.

use eframe::egui::{Align2, Rect, Response, Ui, Vec2, vec2};

use crate::{layout::PanelId, theme::font, time::Moment, widgets::Look};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cursor {
    /// `None` where the view it points at has no time, such as in a gap.
    pub moment: Option<Moment>,
    /// Lowest and highest frequency; equal for a single one.
    pub hz: Option<[f32; 2]>,
    /// The panel it was set in.
    pub panel: PanelId,
    pub window: u32,
    /// Set with the keyboard. It then stays with its moment until it is hidden or the pointer moves.
    pub by_key: bool,
}

/// What one panel shows of the cursor. A window is only drawn again if one of these changes.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Mark {
    pub time: When,
    pub hz: Option<[f32; 2]>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum When {
    /// There is nothing to say.
    #[default]
    Unmarked,
    /// In rows of the history or samples of a record, depending on the view.
    At(f64),
    /// Why the moment is not on screen.
    Absent(&'static str),
}

pub const ELSEWHERE: When = When::Absent("Not at the cursor");

/// The cursor while one window is drawn.
#[derive(Default)]
pub struct Link {
    pub cursor: Option<Cursor>,
    /// Where the pointer is in this window, if a view under it can tell.
    pub hovered: Option<Cursor>,
    /// For the panel being drawn.
    pub mark: Mark,
    pub window: u32,
}

impl Link {
    /// Position of the pointer over a view, unless the keyboard has moved the cursor since.
    pub fn pointer(&self, ui: &Ui, response: &Response) -> Option<eframe::egui::Pos2> {
        let moved = ui.input(|input| input.pointer.delta() != Vec2::ZERO);
        let by_key = self.cursor.is_some_and(|cursor| cursor.by_key);
        response.hover_pos().filter(|_| moved || !by_key)
    }

    /// Sets the cursor from the view under the pointer.
    pub fn point(&mut self, panel: PanelId, moment: Option<Moment>, hz: Option<[f32; 2]>) {
        self.hovered = Some(Cursor {
            moment,
            hz,
            panel,
            window: self.window,
            by_key: false,
        });
        self.cursor = self.hovered;
    }

    /// Whether the keyboard moves the cursor in this panel.
    pub fn is_steered(&self, panel: PanelId) -> bool {
        let steered = |cursor: Cursor| cursor.by_key && cursor.panel == panel;
        self.cursor.is_some_and(steered)
    }

    /// Says quietly in a corner why the moment is not here.
    pub fn caption(&self, ui: &Ui, look: &Look, area: Rect, corner: Align2) {
        let When::Absent(text) = self.mark.time else {
            return;
        };
        let tokens = look.tokens;
        let mut job = eframe::egui::text::LayoutJob::simple_singleline(
            text.to_owned(),
            font::small(),
            tokens.text_muted,
        );
        let width = area.width() - 16.0;
        job.wrap = eframe::egui::text::TextWrapping::truncate_at_width(width.max(0.0));
        let galley = ui.painter().layout_job(job);
        let size = galley.size() + vec2(8.0, 4.0);
        if width < 40.0 || size.y > area.height() {
            return;
        }
        let place = corner.align_size_within_rect(size, area.shrink(4.0));
        ui.painter()
            .rect_filled(place, 4.0, tokens.panel.gamma_multiply(0.9));
        ui.painter()
            .galley(place.min + vec2(4.0, 2.0), galley, tokens.text_muted);
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use eframe::egui::{Event, Key, Modifiers, Pos2, Shape, epaint::ClippedShape, pos2};
    use klangbild_core::{Channels, Event as EngineEvent, Meters, ScopeFrame, Stamp, StereoFrame};
    use serde_json::json;

    use super::*;
    use crate::{
        action::Action,
        app::tests::Bench,
        layout::{MAIN, Side},
        live::tests::{row, running, stereo},
        time::Era,
    };

    /// 600 rows, of which ten are missing, and the readings that go with the end of them.
    fn signal() -> Vec<EngineEvent> {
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

    fn tabs(kind: &str) -> serde_json::Value {
        json!({ "tabs": [{ "kind": kind }], "active": 0 })
    }

    fn split(axis: &str, first: serde_json::Value, second: serde_json::Value) -> serde_json::Value {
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
        // The right edge has to catch up with the end of the signal, which is row 600.
        for _ in 0..80 {
            bench.pass(MAIN, Vec::new());
        }
        bench.act(Action::Freeze);
        assert!(bench.rest(), "a frozen picture stands still");
        bench
    }

    /// The area of a picture in a window.
    fn plot(shapes: &[ClippedShape], index: usize) -> Rect {
        let pictures = shapes.iter().filter_map(|shape| match &shape.shape {
            Shape::Callback(callback) => Some(callback.rect),
            _ => None,
        });
        pictures.into_iter().nth(index).expect("a picture")
    }

    /// Lines of the cursor inside an area: places of the vertical and of the horizontal ones.
    fn lines(shapes: &[ClippedShape], area: Rect) -> (Vec<f32>, Vec<f32>) {
        let look = crate::widgets::tests::look();
        let color = look.tokens.text.gamma_multiply(0.35);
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

    fn texts(shapes: &[ClippedShape]) -> Vec<&str> {
        let mut texts = Vec::new();
        for shape in shapes {
            if let Shape::Text(text) = &shape.shape {
                texts.push(text.galley.text());
            }
        }
        texts
    }

    fn at(area: Rect, x: f32, y: f32) -> Pos2 {
        area.min + vec2(area.width() * x, area.height() * y)
    }

    fn press(key: Key) -> Vec<Event> {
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
        assert_eq!(lines(&main, picture), (vec![pointer.x], vec![pointer.y]));

        assert!(bench.is_asked(2) && bench.is_asked(4));
        assert!(!bench.is_asked(3), "a file has no part in this");
        let (second, _) = bench.pass(2, Vec::new());
        // The same 2 s, but of 5 s.
        let (vertical, horizontal) = lines(&second, mel);
        let expected = mel.left() + mel.width() * 3.0 / 5.0;
        assert!(
            (vertical[0] - expected).abs() < 1.0,
            "{vertical:?} {expected}"
        );
        let [low, high] = cursor.hz.unwrap();
        assert_eq!((low, vertical.len(), horizontal.len()), (high, 1, 1));
        // The meters only know the end.
        assert!(texts(&second).contains(&"Not at the cursor"));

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
        assert!(!texts(&second).contains(&"Not at the cursor"));
    }

    #[test]
    fn a_gap_has_a_frequency_but_no_moment() {
        let mut bench = bench("cursor-gap");
        let picture = plot(&bench.pass(MAIN, Vec::new()).0, 0);
        let mel = plot(&bench.pass(2, Vec::new()).0, 0);
        // Rows 400 to 410 of 600, at 93.75 rows per second.
        let x = 1.0 - (600.0 - 405.0) / 93.75 / 12.0;
        let over = |x| vec![Event::PointerMoved(at(picture, x, 0.5))];
        let (main, _) = bench.pass(MAIN, over(x));
        let cursor = bench.app.cursor.unwrap();
        assert_eq!(cursor.moment, None);
        assert!(texts(&main).iter().any(|text| text.ends_with("missing")));
        let (second, _) = bench.pass(2, Vec::new());
        let (vertical, horizontal) = lines(&second, mel);
        assert_eq!((vertical.len(), horizontal.len()), (0, 1));
        assert!(!texts(&second).contains(&"Not at the cursor"));

        // Another source that counts the same samples is not the same moment.
        bench.pass(MAIN, over(0.9));
        let mut other = bench.app.cursor.unwrap();
        other.moment.as_mut().unwrap().era = Era {
            engine: 0,
            epoch: 9,
        };
        other.window = 4;
        bench.app.cursor = Some(other);
        let (second, _) = bench.pass(2, Vec::new());
        assert_eq!(lines(&second, mel).0.len(), 0);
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
        // Row 590.5 + 480 / 512 of 600 at the edge.
        let rows = 600.0 - (590.5 + 480.0 / 512.0);
        let expected = picture.right() - picture.width() * rows / 93.75 / 12.0;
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
        assert!(!texts(&main).contains(&"Not at the cursor"));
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
            bench.app.cursor,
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

    fn panel(bench: &Bench, window: u32, index: usize) -> PanelId {
        let window = bench.app.workspace.window(window).unwrap();
        let mut panels = window.dock.iter_all_tabs().map(|(_, panel)| panel.id);
        panels.nth(index).unwrap()
    }
}
