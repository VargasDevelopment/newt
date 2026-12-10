// SPDX-License-Identifier: MIT
use super::*;
use newt_core::{
    frame::{FooterPolicy, Insets, LayoutRect, Screen},
    hit_target::HitTarget,
};

const SCREEN: Screen = Screen {
    width: 552,
    height: 768,
    safe: Insets::ZERO,
    footer: FooterPolicy::None,
};

fn target(left: u16, top: u16, right: u16, bottom: u16, index: u8) -> HitTarget {
    HitTarget {
        rect: LayoutRect { left, top, right, bottom },
        action: Action::Activate,
        index: Some(index),
    }
}

#[test]
fn full_render_latches_overflow_until_clear_and_does_not_resolve_partial_list() {
    let mut targets: HitTargets = HitTargets::new(SCREEN);
    for index in 0..16 {
        assert!(targets.push(target(10, 10, 20, 20, index)));
    }
    assert!(!targets.overflowed());
    assert!(!targets.push(target(10, 10, 10, 20, 16)));
    assert!(!targets.overflowed());
    assert!(!targets.push(target(10, 10, 20, 20, 16)));
    assert!(targets.overflowed());
    assert_eq!(targets.as_slice().len(), 16);
    assert_eq!(resolve(Point { x: 10, y: 10 }, &targets, 0, 0), None);
    let landscape = Screen { width: SCREEN.height, height: SCREEN.width, ..SCREEN };
    targets.clear(landscape, 1);
    assert!(targets.as_slice().is_empty());
    assert!(!targets.overflowed());
    assert_eq!(targets.generation(), 1);
    assert!(targets.push(target(600, 10, 620, 20, 17)));
    assert_eq!(resolve(Point { x: 600, y: 10 }, &targets, 1, 0), Some(ResolvedTap { action: Action::Activate, index: Some(17) }));
}

#[test]
fn rejects_invalid_rectangles_and_off_screen_taps() {
    let mut targets = HitTargets::<1>::new(SCREEN);
    for rect in [
        target(15, 10, 14, 20, 0),
        target(10, 20, 15, 20, 0),
        target(10, 10, SCREEN.width + 1, 20, 0),
    ] {
        assert!(!targets.push(rect));
    }
    assert!(targets.push(HitTarget {
        rect: LayoutRect { left: 0, top: 0, right: SCREEN.width, bottom: SCREEN.height },
        action: Action::Back,
        index: None,
    }));
    for (x, y) in [(i16::MIN, 0), (0, -1), (552, 100), (100, 768)] {
        assert_eq!(resolve(Point { x, y }, &targets, 0, u16::MAX), None);
    }
    assert_eq!(resolve(Point { x: 551, y: 767 }, &targets, 0, 0), Some(ResolvedTap { action: Action::Back, index: None }));
}

#[test]
fn current_generation_is_required_even_when_new_target_has_same_rect() {
    let mut targets = HitTargets::<2>::new(SCREEN);
    assert!(targets.push(target(10, 10, 20, 20, 0)));
    targets.clear(SCREEN, 1);
    assert!(targets.push(target(10, 10, 20, 20, 1)));
    let tap = Point { x: 10, y: 10 };
    assert_eq!(resolve(tap, &targets, 0, 3), None);
    assert_eq!(resolve(tap, &targets, 1, 3), Some(ResolvedTap { action: Action::Activate, index: Some(1) }));
}

#[test]
fn slop_is_a_bounded_radius_from_the_last_included_pixel() {
    let mut targets = HitTargets::<2>::new(SCREEN);
    assert!(targets.push(target(100, 100, 180, 180, 0)));
    assert!(targets.push(target(200, 100, 208, 180, 1)));
    let hit = Some(ResolvedTap { action: Action::Activate, index: Some(0) });
    for (x, y, slop, result) in [
        (179, 179, 0, hit),
        (180, 179, 0, None),
        (180, 179, 1, hit),
        (182, 183, 5, hit),
        (183, 183, 5, None),
        (68, 100, u16::MAX, hit),
        (67, 100, u16::MAX, None),
        (211, 100, u16::MAX, Some(ResolvedTap { action: Action::Activate, index: Some(1) })),
        (212, 100, u16::MAX, None),
    ] {
        assert_eq!(resolve(Point { x, y }, &targets, 0, slop), result);
    }
}

#[test]
fn matches_rank_by_distance_then_area_then_registration_order() {
    let mut targets = HitTargets::<4>::new(SCREEN);
    assert!(targets.push(target(31, 10, 41, 20, 7)));
    assert!(targets.push(target(31, 10, 41, 20, 2)));
    assert!(targets.push(target(0, 0, 30, 30, 4)));
    assert!(targets.push(target(10, 10, 20, 20, 6)));
    for (point, index) in [
        (Point { x: 29, y: 15 }, 4), // Direct beats slop on a smaller target.
        (Point { x: 15, y: 15 }, 6), // Overlap favors the smaller target.
        (Point { x: 30, y: 15 }, 7), // Equal distances favor area then registration.
        (Point { x: 42, y: 15 }, 7), // Nearer than the larger target.
    ] {
        assert_eq!(resolve(point, &targets, 0, 16), Some(ResolvedTap { action: Action::Activate, index: Some(index) }));
    }
}
