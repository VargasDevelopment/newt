// SPDX-License-Identifier: MIT
//! Normalize panel coordinates and recognize one gesture per contact.
#![forbid(unsafe_code)]

use newt_core::{frame::Screen, hit_target::Point, preferences::Orientation};

/// Map calibrated native panel coordinates to logical pixels. The native
/// raster is landscape-ccw, just as in the frame transform. Clamp to the
/// last pixel of each native axis before rotating. The caller must exclude
/// non-panel samples (such as hardware key reports) before normalization.
pub const fn normalize_touch(
    raw_x: i32,
    raw_y: i32,
    portrait: Screen,
    orientation: Orientation,
) -> Option<Point> {
    let max_x = portrait.height as i32 - 1;
    let max_y = portrait.width as i32 - 1;
    if max_x < 0 || max_y < 0 || max_x > i16::MAX as i32 || max_y > i16::MAX as i32 {
        return None;
    }
    let x = clamp_pixel(raw_x, max_x);
    let y = clamp_pixel(raw_y, max_y);
    Some(match orientation {
        Orientation::Portrait => Point { x: max_y as i16 - y, y: x },
        Orientation::LandscapeCcw => Point { x, y },
        Orientation::LandscapeCw => Point { x: max_x as i16 - x, y: max_y as i16 - y },
    })
}

const fn clamp_pixel(value: i32, max: i32) -> i16 {
    if value < 0 { 0 } else if value > max { max as i16 } else { value as i16 }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TouchSample {
    /// Millisecond clock at capture, allowed to wrap.
    pub at_ms: u32,
    /// Logical point while down, or `None` on lift.
    pub point: Option<Point>,
    /// Screen generation at capture, before enqueueing.
    pub generation: u32,
}

/// Staged frame armed at refresh kickoff, capturing new contacts from `from_ms`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArmedFrame {
    pub generation: u32,
    pub orientation: Orientation,
    pub from_ms: u32,
}

/// Orientation and generation supplied together to the panel input source.
/// Queued events retain the stamp at capture, including while refresh blocks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TouchFrame {
    pub generation: u32,
    pub orientation: Orientation,
    /// Immediately preceding generation whose in-flight panel contact may still
    /// complete across a partial-layout held repaint.
    pub preserved_generation: Option<u32>,
    /// Next frame armed at refresh kickoff, taking effect once `now >= from_ms`.
    pub armed: Option<ArmedFrame>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelEvent {
    Touch(TouchSample),
    /// The transport lost contact continuity or dropped samples.
    Cancel,
    /// The capacitive Home key: a tap or hold returns Home.
    HomeKey { hold: bool, generation: u32 },
}

#[must_use]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TouchOutcome {
    None,
    Tap(Point),
    Hold(Point),
    Swipe(Direction),
    LeftEdgeBack,
}

/// Pixel thresholds for gesture recognition.
#[derive(Clone, Copy, Debug)]
pub struct TouchThresholds {
    /// Maximum displacement on either axis for a tap.
    pub tap_slop: u16,
    /// Minimum displacement on the dominant axis, beyond tap slop.
    pub swipe_distance: u16,
    /// Width of the left-edge strip for a rightward Back gesture.
    pub left_edge_width: u16,
}

impl Default for TouchThresholds {
    fn default() -> Self {
        Self { tap_slop: 32, swipe_distance: 64, left_edge_width: 24 }
    }
}

struct Contact {
    start_ms: u32,
    start: Point,
    generation: u32,
    moved: bool,
}

enum State {
    Idle,
    Tracking(Contact),
    UntilLift,
}

pub struct TouchTracker {
    state: State,
    thresholds: TouchThresholds,
}

impl TouchTracker {
    pub const fn new(thresholds: TouchThresholds) -> Self {
        Self { state: State::Idle, thresholds }
    }

    /// Consume samples in capture order, including lift. Advance the live
    /// generation at a screen transition or refresh boundary. Resolve any
    /// returned tap against the sample generation, even if dispatch is deferred.
    pub fn sample(&mut self, sample: TouchSample, active_generation: u32) -> TouchOutcome {
        self.sample_if(sample, active_generation, |_| true, false)
    }

    // Decide ownership on Down, even when the lift comes after a refresh.
    pub(super) fn sample_if(&mut self, sample: TouchSample, active_generation: u32,
        accept_start: impl FnOnce(Point) -> bool, holds: bool,
    ) -> TouchOutcome {
        let next = if sample.point.is_some() { State::UntilLift } else { State::Idle };
        let state = core::mem::replace(&mut self.state, next);
        let state = match state {
            State::Tracking(contact) if contact.generation != active_generation => State::UntilLift,
            state => state,
        };
        if sample.generation != active_generation {
            return TouchOutcome::None;
        }
        match (state, sample.point) {
            (State::Idle, Some(point)) => {
                if !accept_start(point) { return TouchOutcome::None; }
                self.state = State::Tracking(Contact {
                    start_ms: sample.at_ms,
                    start: point,
                    generation: sample.generation,
                    moved: false,
                });
            }
            (State::Tracking(mut contact), Some(point)) => {
                let dx = i32::from(point.x) - i32::from(contact.start.x);
                let dy = i32::from(point.y) - i32::from(contact.start.y);
                let travel = dx.unsigned_abs().max(dy.unsigned_abs());
                if travel > u32::from(self.thresholds.tap_slop) {
                    contact.moved = true;
                    if travel >= u32::from(self.thresholds.swipe_distance) {
                        return self.swipe(contact.start, dx, dy);
                    }
                }
                if holds && !contact.moved && sample.at_ms.wrapping_sub(contact.start_ms) >= crate::HOLD_MS {
                    // The replacement state already suppresses the rest of this contact.
                    return TouchOutcome::Hold(contact.start);
                }
                self.state = State::Tracking(contact);
            }
            (State::Tracking(contact), None) if !contact.moved => {
                return TouchOutcome::Tap(contact.start);
            }
            _ => {}
        }
        TouchOutcome::None
    }

    fn swipe(&self, start: Point, dx: i32, dy: i32) -> TouchOutcome {
        if dx.unsigned_abs() >= dy.unsigned_abs() {
            if dx < 0 {
                return TouchOutcome::Swipe(Direction::Left);
            }
            if start.x >= 0 && (start.x as u16) < self.thresholds.left_edge_width {
                return TouchOutcome::LeftEdgeBack;
            }
            TouchOutcome::Swipe(Direction::Right)
        } else if dy < 0 {
            TouchOutcome::Swipe(Direction::Up)
        } else {
            TouchOutcome::Swipe(Direction::Down)
        }
    }
}

#[cfg(all(feature = "dev-usb", feature = "touch-ui"))]
#[derive(Clone, Copy)]
pub enum Gesture {
    Tap(Point),
    Hold(Point),
    Swipe(Point, Point),
}

#[cfg(all(feature = "dev-usb", feature = "touch-ui"))]
pub struct InjectedContact {
    pub ticket: u32,
    pub generation: u32,
    pub gesture: Gesture,
}

#[cfg(all(feature = "dev-usb", feature = "touch-ui"))]
impl InjectedContact {
    /// End at the real clock. Only the shelf interprets elapsed time as a hold.
    pub fn samples(self, now: u32) -> impl Iterator<Item = PanelEvent> {
        let (start, motion, duration) = match self.gesture {
            Gesture::Tap(point) => (point, None, 0),
            Gesture::Hold(point) => (point, Some(point), crate::HOLD_MS),
            Gesture::Swipe(start, end) => (start, Some(end), 0),
        };
        let sample = |at_ms, point| PanelEvent::Touch(TouchSample { at_ms, point, generation: self.generation });
        [Some(sample(now.wrapping_sub(duration), Some(start))),
         motion.map(|p| sample(now, Some(p))), Some(sample(now, None))].into_iter().flatten()
    }
}

#[cfg(test)]
mod tests;
