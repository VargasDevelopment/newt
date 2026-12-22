// SPDX-License-Identifier: MIT
use super::*;
use newt_core::frame::{FooterPolicy, Insets};

const PORTRAIT: Screen = Screen {
    width: 552,
    height: 768,
    safe: Insets::ZERO,
    footer: FooterPolicy::None,
};
const START: Point = Point { x: 100, y: 100 };

#[test]
fn normalization_follows_packed_frame_orientation_and_clamps_native_axes() {
    for (orientation, interior, low_high, high_low) in [
        (Orientation::Portrait, Point { x: 529, y: 40 }, Point { x: 0, y: 0 }, Point { x: 551, y: 767 }),
        (Orientation::LandscapeCcw, Point { x: 40, y: 22 }, Point { x: 0, y: 551 }, Point { x: 767, y: 0 }),
        (Orientation::LandscapeCw, Point { x: 727, y: 529 }, Point { x: 767, y: 0 }, Point { x: 0, y: 551 }),
    ] {
        let screen = orientation.screen(PORTRAIT);
        for (x, y, expected) in [
            (40, 22, interior),
            (i32::MIN, i32::MAX, low_high),
            (i32::MAX, i32::MIN, high_low),
        ] {
            assert_eq!(normalize_touch(x, y, PORTRAIT, orientation), Some(expected));
            assert!((0..screen.width).contains(&(expected.x as u16)));
            assert!((0..screen.height).contains(&(expected.y as u16)));
        }
    }
    for width in [0, u16::MAX] {
        let portrait = Screen { width, ..PORTRAIT };
        assert_eq!(normalize_touch(0, 0, portrait, Orientation::Portrait), None);
    }
}

#[test]
fn a4_digitizer_centre_matches_the_native_bus_witness_in_each_orientation() {
    for (orientation, x, y) in [
        (Orientation::Portrait, 291, 371),
        (Orientation::LandscapeCcw, 371, 260),
        (Orientation::LandscapeCw, 396, 291),
    ] {
        assert_eq!(normalize_touch(371, 260, PORTRAIT, orientation), Some(Point { x, y }));
    }
}

fn sample(tracker: &mut TouchTracker, at_ms: u32, point: Option<Point>) -> TouchOutcome {
    tracker.sample(TouchSample { at_ms, point, generation: 0 }, 0)
}

#[test]
fn tap_commits_at_lift_only_and_uses_the_contact_start() {
    let mut tracker = TouchTracker::new(TouchThresholds::default());
    assert_eq!(sample(&mut tracker, 0, Some(START)), TouchOutcome::None);
    assert_eq!(sample(&mut tracker, 20, Some(Point { x: 132, y: 100 })), TouchOutcome::None);
    assert_eq!(sample(&mut tracker, 40, None), TouchOutcome::Tap(START));
    assert_eq!(sample(&mut tracker, 50, None), TouchOutcome::None);
}

#[test]
fn swipe_or_left_edge_back_commits_once_and_suppresses_tap_and_hold() {
    for (start, end, outcome) in [
        (START, Point { x: 36, y: 100 }, TouchOutcome::Swipe(Direction::Left)),
        (START, Point { x: 164, y: 100 }, TouchOutcome::Swipe(Direction::Right)),
        (START, Point { x: 100, y: 36 }, TouchOutcome::Swipe(Direction::Up)),
        (START, Point { x: 100, y: 164 }, TouchOutcome::Swipe(Direction::Down)),
        (Point { x: 23, y: 100 }, Point { x: 87, y: 100 }, TouchOutcome::LeftEdgeBack),
        (Point { x: 24, y: 100 }, Point { x: 88, y: 100 }, TouchOutcome::Swipe(Direction::Right)),
        (Point { x: 23, y: 100 }, Point { x: 23, y: 164 }, TouchOutcome::Swipe(Direction::Down)),
    ] {
        let mut tracker = TouchTracker::new(TouchThresholds::default());
        assert_eq!(sample(&mut tracker, 0, Some(start)), TouchOutcome::None);
        assert_eq!(sample(&mut tracker, 30, Some(end)), outcome);
        assert_eq!(sample(&mut tracker, 800, Some(start)), TouchOutcome::None);
        assert_eq!(sample(&mut tracker, 900, None), TouchOutcome::None);
    }
}

#[test]
fn stationary_press_of_any_length_is_a_tap() {
    for hold_ms in [100u32, 649, 650, 2_000] {
        for start_ms in [0u32, u32::MAX - 500] {
            let mut tracker = TouchTracker::new(TouchThresholds::default());
            assert_eq!(sample(&mut tracker, start_ms, Some(START)), TouchOutcome::None);
            assert_eq!(
                sample(&mut tracker, start_ms.wrapping_add(hold_ms / 2), Some(START)),
                TouchOutcome::None,
                "hold_ms={hold_ms} start_ms={start_ms}"
            );
            assert_eq!(
                sample(&mut tracker, start_ms.wrapping_add(hold_ms), Some(START)),
                TouchOutcome::None,
                "hold_ms={hold_ms} start_ms={start_ms}"
            );
            assert_eq!(
                sample(&mut tracker, start_ms.wrapping_add(hold_ms).wrapping_add(16), None),
                TouchOutcome::Tap(START),
                "hold_ms={hold_ms} start_ms={start_ms}"
            );
        }
    }
}

#[test]
fn dragging_past_tap_slop_disqualifies_stationary_gestures_even_after_returning() {
    let mut tracker = TouchTracker::new(TouchThresholds::default());
    assert_eq!(sample(&mut tracker, 0, Some(START)), TouchOutcome::None);
    assert_eq!(sample(&mut tracker, 20, Some(Point { x: 133, y: 100 })), TouchOutcome::None);
    assert_eq!(sample(&mut tracker, 800, Some(START)), TouchOutcome::None);
    assert_eq!(sample(&mut tracker, 900, None), TouchOutcome::None);
}

#[test]
fn stale_in_flight_or_queued_contacts_cannot_commit_in_the_new_generation() {
    for generation_at_first_delivery in [0, 1] {
        let mut tracker = TouchTracker::new(TouchThresholds::default());
        let down = TouchSample { at_ms: 0, point: Some(START), generation: 0 };
        assert_eq!(tracker.sample(down, generation_at_first_delivery), TouchOutcome::None);
        // The held finger may now produce samples stamped with the new generation.
        let next = TouchSample { at_ms: 800, point: Some(Point { x: 200, y: 100 }), generation: 1 };
        assert_eq!(tracker.sample(next, 1), TouchOutcome::None);
        let lift = TouchSample { point: None, ..next };
        assert_eq!(tracker.sample(lift, 1), TouchOutcome::None);
        let fresh = TouchSample { at_ms: 900, point: Some(START), ..next };
        assert_eq!(tracker.sample(fresh, 1), TouchOutcome::None);
        assert_eq!(tracker.sample(TouchSample { point: None, ..fresh }, 1), TouchOutcome::Tap(START));
    }
}

#[test]
fn stale_lift_does_not_commit_a_queued_tap() {
    let mut tracker = TouchTracker::new(TouchThresholds::default());
    let down = TouchSample { at_ms: 0, point: Some(START), generation: 0 };
    assert_eq!(tracker.sample(down, 0), TouchOutcome::None);
    let lift = TouchSample { at_ms: 40, point: None, ..down };
    assert_eq!(tracker.sample(lift, 1), TouchOutcome::None);
}

#[test]
fn only_stationary_current_shelf_holds_fire_once() {
    for (elapsed, dx, active, expected) in [
        (599, 0, 0, TouchOutcome::Tap(START)),
        (600, 32, 0, TouchOutcome::Hold(START)),
        (620, 33, 0, TouchOutcome::None),
        (620, 0, 1, TouchOutcome::None),
    ] {
        let mut tracker = TouchTracker::new(TouchThresholds::default());
        let start = u32::MAX - 100;
        let mut send = |at, point, generation| tracker.sample_if(
            TouchSample { at_ms: start.wrapping_add(at), point, generation: 0 }, generation, |_| true, true);
        assert_eq!(send(0, Some(START), 0), TouchOutcome::None);
        let held = send(elapsed, Some(Point { x: START.x + dx, ..START }), active);
        let lift = send(elapsed, None, active);
        assert_eq!((held, lift), if elapsed < 600 { (TouchOutcome::None, expected) } else { (expected, TouchOutcome::None) });
    }
}
