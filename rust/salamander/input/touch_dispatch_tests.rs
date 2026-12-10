// SPDX-License-Identifier: MIT
use super::*;
use crate::touch::TouchSample;
use newt_core::{app::{self, AppState}, frame::LayoutRect, hit_target::{HitTarget, Point}};

const CARD: LayoutRect = LayoutRect { left: 30, top: 20, right: 160, bottom: 160 };
const ROW: LayoutRect = LayoutRect { left: 50, top: 40, right: 140, bottom: 76 };
const ROW_POINT: Point = Point { x: 65, y: 55 };
const ACTIVATE: HitTarget = HitTarget { rect: ROW, action: Action::Activate, index: Some(2) };

fn sample(touch: &mut TouchDispatch, generation: u32, point: Option<Point>) -> Option<ResolvedTap> {
    touch.resolve(PanelEvent::Touch(TouchSample { at_ms: 30, generation, point }))
}

fn tap(touch: &mut TouchDispatch, generation: u32, point: Point) -> Option<ResolvedTap> {
    assert_eq!(sample(touch, generation, Some(point)), None);
    sample(touch, generation, None)
}

fn stage(touch: &mut TouchDispatch) {
    assert!(touch.stage(SCREEN).push(ACTIVATE));
}

#[test]
fn prepaint_transition_and_refresh_epochs_cannot_activate() {
    let mut touch = TouchDispatch::default();
    let prepaint = touch.capture_frame().generation;
    stage(&mut touch);
    touch.completed(Orientation::Portrait);
    assert_eq!(tap(&mut touch, prepaint, ROW_POINT), None);

    let before = touch.capture_frame().generation;
    assert_eq!(sample(&mut touch, before, Some(ROW_POINT)), None);
    touch.suspend();
    let transition = touch.capture_frame().generation;
    stage(&mut touch);
    let blocking = touch.capture_frame().generation;
    touch.completed(Orientation::LandscapeCcw);
    let after = touch.capture_frame();
    assert_eq!(after.orientation, Orientation::LandscapeCcw);
    assert_eq!(sample(&mut touch, after.generation, None), None, "lift from previous frame");
    for stale in [before, transition, blocking] {
        assert_eq!(tap(&mut touch, stale, ROW_POINT), None, "stale epoch {stale}");
    }
    assert_eq!(tap(&mut touch, after.generation, ROW_POINT), Some(ResolvedTap { action: Action::Activate, index: Some(2) }));
}

#[test]
fn transient_paint_and_overflow_cannot_publish_partial_targets() {
    let mut touch = TouchDispatch::default();
    stage(&mut touch);
    touch.completed(Orientation::Portrait);
    touch.invalidate();
    touch.completed(Orientation::Portrait);
    let transient = touch.capture_frame().generation;
    assert_eq!(tap(&mut touch, transient, ROW_POINT), None);
    assert_eq!(touch.resolve(PanelEvent::HomeKey { generation: transient }), None);

    let targets = touch.stage(SCREEN);
    for _ in 0..16 { assert!(targets.push(ACTIVATE)); }
    assert!(!targets.push(ACTIVATE));
    touch.completed(Orientation::Portrait);
    let overflow = touch.capture_frame().generation;
    assert_eq!(tap(&mut touch, overflow, ROW_POINT), None);

    let (targets, _, retained) = touch.stage_shelf();
    assert!(!retained);
    assert!(targets.as_slice().is_empty());
}

#[test]
fn focus_only_repaint_retains_rectangles_and_retires_queued_samples() {
    let mut touch = TouchDispatch::default();
    stage(&mut touch);
    touch.completed(Orientation::Portrait);
    let (shelf, _, retained) = touch.stage_shelf();
    assert!(!retained, "a different portrait screen cannot supply shelf targets");
    assert!(shelf.push(ACTIVATE));
    touch.completed(Orientation::Portrait);
    let before = touch.capture_frame().generation;
    touch.suspend();
    let (targets, blocking, retained) = touch.stage_shelf();
    assert!(retained);
    assert_eq!(targets.as_slice(), &[ACTIVATE]);
    touch.completed(Orientation::Portrait);
    touch.resume();
    assert_eq!(tap(&mut touch, before, ROW_POINT), None);
    assert_eq!(tap(&mut touch, blocking, ROW_POINT), None);
    let after = touch.capture_frame().generation;
    touch.suspend();
    assert_eq!(tap(&mut touch, after, ROW_POINT), None);
    touch.resume();
    let after = touch.capture_frame().generation;
    assert!(tap(&mut touch, after, ROW_POINT).is_some());
    assert_eq!(touch.resolve(PanelEvent::HomeKey { generation: after }),
        Some(ResolvedTap { action: Action::Back, index: None }));
}

#[test]
fn rect_edges_do_not_extend_into_a_card_margin_or_caption() {
    let mut touch = TouchDispatch::default();
    let targets = touch.stage(SCREEN);
    assert!(targets.push(ACTIVATE));
    assert!(targets.push(HitTarget {
        rect: LayoutRect { left: 0, right: CARD.left, ..CARD },
        action: Action::Back,
        index: None,
    }));
    touch.completed(Orientation::Portrait);
    let epoch = touch.capture_frame().generation;
    assert_eq!(tap(&mut touch, epoch, Point { x: CARD.left as i16 - 1, y: 55 }),
        Some(ResolvedTap { action: Action::Back, index: None }));
    assert_eq!(tap(&mut touch, epoch, Point { x: CARD.left as i16, y: 55 }), None);
    assert_eq!(tap(&mut touch, epoch, Point { x: ROW_POINT.x, y: ROW.bottom as i16 + 8 }), None);
}

#[test]
fn indexed_tap_yields_one_activate_after_selecting_the_tapped_tile() {
    let mut touch = TouchDispatch::default();
    stage(&mut touch);
    touch.completed(Orientation::Portrait);
    let epoch = touch.capture_frame().generation;
    let tap = tap(&mut touch, epoch, ROW_POINT).unwrap();

    let mut state = AppState::default();
    let mut selections = 0;
    let action = action_with_selection(tap, |index| {
        selections += 1;
        assert_eq!(state.screen, app::Screen::Home);
        state.selected = u32::from(index);
        true
    }).unwrap();
    assert_eq!(selections, 1);
    assert!(app::dispatch(&mut state, action));
    assert_eq!(state.screen, app::Screen::Device);
    assert_eq!(action_with_selection(tap, |_| false), None);
}
