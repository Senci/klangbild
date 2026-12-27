//! The wheel, and two fingers, over a picture with a time axis.
//!
//! egui smooths the notches of a wheel as well, but there nothing can be taken back: what is left of
//! a turn that was undone comes along with the next one. Here every window has a movement of its
//! own, made of nothing but what has arrived since it was last stopped.

use eframe::egui::{
    Event, InputOptions, Modifiers, MouseWheelUnit, MultiTouchInfo, Pos2, TouchId, TouchPhase,
    Vec2, emath, vec2,
};

use crate::layout::PanelId;

/// Points of a wheel for a zoom by the factor e.
const ZOOM: f32 = 240.0;

/// Movements have the way to the side in points as `x`, and the logarithm of a zoom as `y`.
#[derive(Clone, Debug, Default)]
pub struct Wheel {
    /// What is left of the notches before the last pass.
    rest: Vec2,
    /// New notches, which are spread over some passes.
    notches: Vec2,
    /// New movements of fingers, which are smooth already.
    fingers: Vec2,
    /// The picture that the rest belongs to.
    panel: Option<PanelId>,
    /// Keys held since fingers were put on a touchpad. Letting go of one while they still move does
    /// not turn a movement to the side into a zoom.
    held: Option<Modifiers>,
    taken: bool,
    /// The fingers on a touchscreen, and where they were put down.
    down: Vec<(TouchId, Pos2)>,
    pinch: Option<Pinch>,
}

/// Two fingers on a touchscreen.
#[derive(Clone, Debug)]
struct Pinch {
    /// When they were put down, which tells one gesture from the next.
    start: f64,
    /// The point in the middle between them.
    centre: Pos2,
    /// The zoom since the last pass.
    factor: f32,
    /// The picture they were put down on. It keeps them, wherever they go.
    panel: Option<PanelId>,
    /// The point in the middle when they were put down, in the first pass that knows of them.
    begins: Option<Pos2>,
}

impl Wheel {
    pub fn feed(&mut self, event: &Event, options: &InputOptions, page: f32) {
        let (unit, delta, phase, mut keys) = match event {
            Event::Zoom(factor) => {
                self.fingers.y += factor.ln();
                return;
            }
            Event::Touch { id, phase, pos, .. } => {
                if *phase != TouchPhase::Move {
                    self.down.retain(|(other, _)| other != id);
                }
                if *phase == TouchPhase::Start {
                    self.down.push((*id, *pos));
                }
                return;
            }
            Event::MouseWheel {
                unit,
                delta,
                phase,
                modifiers,
                ..
            } => (*unit, *delta, *phase, *modifiers),
            _ => return,
        };
        let smooth = unit == MouseWheelUnit::Point;
        if smooth {
            if phase == TouchPhase::Start {
                self.held = Some(keys);
            }
            if let Some(held) = &mut self.held {
                *held |= keys;
                keys = *held;
            }
            // The last movement still belongs to the gesture, unless it was called off.
            if matches!(phase, TouchPhase::End | TouchPhase::Cancel) {
                self.held = None;
            }
            if phase == TouchPhase::Cancel {
                return;
            }
        }
        let mut points = match unit {
            MouseWheelUnit::Point => delta,
            MouseWheelUnit::Line => delta * options.line_scroll_speed,
            MouseWheelUnit::Page => delta * page,
        };
        let aside = keys.matches_any(options.horizontal_scroll_modifier);
        let upright = keys.matches_any(options.vertical_scroll_modifier);
        if aside && !upright {
            points = vec2(points.x + points.y, 0.0);
        } else if upright && !aside {
            points = vec2(0.0, points.x + points.y);
        }
        let movement = if keys.matches_any(options.zoom_modifier) {
            vec2(0.0, (points.x + points.y) * options.scroll_zoom_speed)
        } else {
            vec2(points.x, points.y / ZOOM)
        };
        if smooth {
            self.fingers += movement;
        } else {
            self.notches += movement;
        }
    }

    /// The movement for this pass over a picture: the way to the side in points, and the factor of
    /// a zoom.
    pub fn take(&mut self, panel: PanelId, seconds: f32) -> (f32, f32) {
        self.taken = true;
        if self.panel.replace(panel) != Some(panel) {
            // A turn does not go on over another picture.
            self.rest = Vec2::ZERO;
        }
        self.rest += std::mem::take(&mut self.notches);
        let mut now = std::mem::take(&mut self.fingers);
        // As fast as everything else that scrolls.
        let share = emath::exponential_smooth_factor(0.9, 0.1, seconds);
        for (axis, point) in [(0, 1.0), (1, 1.0 / ZOOM)] {
            let rest = self.rest[axis];
            let part = if rest.abs() < point {
                rest
            } else {
                rest * share
            };
            now[axis] += part;
            self.rest[axis] -= part;
        }
        (now.x, now.y.exp())
    }

    /// Notes where the fingers are in this pass. They may have moved since they were put down.
    pub fn touch(&mut self, touch: Option<MultiTouchInfo>) {
        let sum = |sum: Vec2, (_, at): &(TouchId, Pos2)| sum + at.to_vec2();
        let origin = self.down.iter().fold(Vec2::ZERO, sum) / self.down.len().max(1) as f32;
        let before = self.pinch.take();
        self.pinch = touch.map(|touch| {
            let known = before.filter(|pinch| pinch.start == touch.start_time);
            Pinch {
                start: touch.start_time,
                centre: touch.center_pos,
                factor: touch.zoom_delta,
                begins: known.is_none().then(|| origin.to_pos2()),
                panel: known.and_then(|pinch| pinch.panel),
            }
        });
    }

    /// The factor of a zoom with two fingers and the point between them, if they were put down on
    /// this picture. `shows` tells whether a point is on it and nothing lies above.
    pub fn pinch(&mut self, panel: PanelId, shows: impl Fn(Pos2) -> bool) -> Option<(f32, Pos2)> {
        let pinch = self.pinch.as_mut()?;
        if pinch.panel.is_none() && pinch.begins.is_some_and(shows) {
            pinch.panel = Some(panel);
        }
        // Two fingers at the same point have no distance to compare with.
        let factor = Some(pinch.factor).filter(|factor| factor.is_normal());
        (pinch.panel == Some(panel)).then_some((factor.unwrap_or(1.0), pinch.centre))
    }

    /// Drops everything that has not been taken yet.
    pub fn stop(&mut self) {
        (self.rest, self.notches, self.fingers) = Default::default();
    }

    /// Ends a pass. A movement that no picture took is over. Returns whether there is more to come.
    pub fn end_pass(&mut self) -> bool {
        if !std::mem::take(&mut self.taken) {
            self.stop();
        }
        self.rest != Vec2::ZERO
    }
}

#[cfg(test)]
mod tests {
    use eframe::egui::MouseWheelSource;

    use super::*;

    fn moved(unit: MouseWheelUnit, delta: Vec2, phase: TouchPhase, modifiers: Modifiers) -> Event {
        Event::MouseWheel {
            unit,
            delta,
            phase,
            source: MouseWheelSource::Unknown,
            modifiers,
        }
    }

    fn feed(wheel: &mut Wheel, event: &Event) {
        wheel.feed(event, &InputOptions::default(), 500.0);
    }

    /// The whole movement, and in how many passes it came.
    fn all(wheel: &mut Wheel, panel: PanelId) -> (Vec2, usize) {
        let mut sum = Vec2::ZERO;
        for pass in 1..100 {
            let (aside, zoom) = wheel.take(panel, 0.01);
            sum += vec2(aside, zoom.ln());
            if !wheel.end_pass() {
                return (sum, pass);
            }
        }
        panic!("it never ends");
    }

    #[test]
    fn a_movement_goes_as_far_as_it_was_made() {
        use MouseWheelUnit::{Line, Point};
        let none = Modifiers::NONE;
        for (unit, delta, keys, expected) in [
            (Line, vec2(0.0, 1.0), none, vec2(0.0, 40.0 / 240.0)),
            (Line, vec2(2.0, -1.0), none, vec2(80.0, -40.0 / 240.0)),
            (Line, vec2(0.0, 1.0), Modifiers::SHIFT, vec2(40.0, 0.0)),
            (
                Line,
                vec2(1.0, 0.0),
                Modifiers::ALT,
                vec2(0.0, 40.0 / 240.0),
            ),
            (Line, vec2(0.0, 1.0), Modifiers::COMMAND, vec2(0.0, 0.2)),
            (Point, vec2(3.0, 24.0), none, vec2(3.0, 0.1)),
        ] {
            let mut wheel = Wheel::default();
            feed(&mut wheel, &moved(unit, delta, TouchPhase::Move, keys));
            let (sum, passes) = all(&mut wheel, 7);
            assert!((sum - expected).length() < 1e-3, "{sum:?} {expected:?}");
            assert_eq!(passes > 1, unit == Line, "fingers need no smoothing");
        }
    }

    #[test]
    fn a_movement_ends_where_nothing_takes_it() {
        let notch = moved(
            MouseWheelUnit::Line,
            vec2(0.0, 1.0),
            TouchPhase::Move,
            Modifiers::NONE,
        );
        let mut wheel = Wheel::default();
        // Over another picture, over none, and when it is stopped.
        feed(&mut wheel, &notch);
        wheel.take(7, 0.01);
        assert!(wheel.end_pass());
        assert_eq!(wheel.take(8, 0.01), (0.0, 1.0));
        wheel.end_pass();
        feed(&mut wheel, &notch);
        assert!(!wheel.end_pass());
        assert_eq!(wheel.take(8, 0.01), (0.0, 1.0));
        wheel.end_pass();
        feed(&mut wheel, &notch);
        wheel.take(8, 0.01);
        wheel.stop();
        assert_eq!(wheel.take(8, 0.01), (0.0, 1.0));
    }

    #[test]
    fn fingers_keep_their_direction_until_they_are_lifted() {
        let mut wheel = Wheel::default();
        let mut slide = |phase, keys| {
            let event = moved(MouseWheelUnit::Point, vec2(0.0, 24.0), phase, keys);
            feed(&mut wheel, &event);
            all(&mut wheel, 7).0
        };
        slide(TouchPhase::Start, Modifiers::SHIFT);
        assert_eq!(slide(TouchPhase::Move, Modifiers::NONE), vec2(24.0, 0.0));
        slide(TouchPhase::End, Modifiers::NONE);
        let next = slide(TouchPhase::Move, Modifiers::NONE);
        assert!(next.x == 0.0 && next.y > 0.0);
    }

    #[test]
    fn the_last_movement_of_fingers_keeps_its_direction() {
        for (end, last) in [(TouchPhase::End, 24.0), (TouchPhase::Cancel, 0.0)] {
            let mut wheel = Wheel::default();
            let mut slide = |phase, keys| {
                let event = moved(MouseWheelUnit::Point, vec2(0.0, 24.0), phase, keys);
                feed(&mut wheel, &event);
                all(&mut wheel, 7).0
            };
            slide(TouchPhase::Start, Modifiers::SHIFT);
            slide(TouchPhase::Move, Modifiers::NONE);
            // A cancelled one was not meant.
            assert_eq!(slide(end, Modifiers::NONE), vec2(last, 0.0), "{end:?}");
            let next = slide(TouchPhase::Start, Modifiers::NONE);
            assert!(next.x == 0.0 && next.y > 0.0);
        }
    }
}
