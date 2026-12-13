// SPDX-License-Identifier: MIT
use super::*;
use crate::touch::TouchSample;
use newt_core::{app::{self, AppState}, frame::LayoutRect, hit_target::{HitTarget, Point}};

const CARD: LayoutRect = LayoutRect { left: 30, top: 20, right: 160, bottom: 160 };
const ROW: LayoutRect = LayoutRect { left: 50, top: 40, right: 140, bottom: 76 };
const ROW_POINT: Point = Point { x: 65, y: 55 };
const ACTIVATE: HitTarget = HitTarget { rect: ROW, action: Action::Activate, index: Some(2) };

fn sample(touch: &mut TouchDispatch, generation: u32, point: Option<Point>) -> Option<ResolvedTap> {
    touch.resolve(PanelEvent::Touch(TouchSample { at_ms: 30, generation, point })).map(|action| match action {
        PanelAction::Tap(tap) => tap,
        PanelAction::Home => panic!("a panel touch cannot return Home"),
    })
}

fn home_key(touch: &mut TouchDispatch, hold: bool, generation: u32) -> Option<PanelAction> {
    touch.resolve(PanelEvent::HomeKey { hold, generation })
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
    assert_eq!(home_key(&mut touch, false, transient), None);
    assert_eq!(home_key(&mut touch, true, transient), None);

    let targets = touch.stage(SCREEN);
    for _ in 0..TARGETS { assert!(targets.push(ACTIVATE)); }
    assert!(!targets.push(ACTIVATE));
    touch.completed(Orientation::Portrait);
    let overflow = touch.capture_frame().generation;
    assert_eq!(tap(&mut touch, overflow, ROW_POINT), None);

    let targets = touch.stage_shelf();
    assert!(targets.as_slice().is_empty());
}

#[test]
fn focus_only_repaint_retains_rectangles_and_retires_queued_samples() {
    let mut touch = TouchDispatch::default();
    stage(&mut touch);
    touch.completed(Orientation::Portrait);
    let shelf = touch.stage_shelf();
    assert!(shelf.as_slice().is_empty(), "a different portrait screen cannot supply shelf targets");
    assert!(shelf.push(ACTIVATE));
    touch.completed(Orientation::Portrait);
    let before = touch.capture_frame().generation;
    touch.suspend();
    let targets = touch.stage_shelf();
    assert_eq!(targets.generation(), before);
    assert_eq!(targets.as_slice(), &[ACTIVATE]);
    let blocking = touch.capture_frame().generation;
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
    assert_eq!(home_key(&mut touch, false, after), Some(PanelAction::Home));
}

#[test]
fn held_repaint_keeps_its_targets_live_until_the_page_changes() {
    let mut touch = TouchDispatch::default();
    stage(&mut touch);
    touch.completed(Orientation::Portrait);
    let shown = touch.capture_frame().generation;
    let key = Some(ResolvedTap { action: Action::Activate, index: Some(2) });
    // A typed key repaints the same targets: a tap made during that refresh
    // and one queued behind it both still land.
    touch.hold();
    assert_eq!(touch.capture_frame().generation, shown);
    assert_eq!(tap(&mut touch, shown, ROW_POINT), key);
    touch.completed(Orientation::Portrait);
    assert_eq!(tap(&mut touch, shown, ROW_POINT), key);
    // A key that changes the page retires them.
    touch.hold();
    touch.suspend();
    stage(&mut touch);
    touch.completed(Orientation::Portrait);
    assert_eq!(tap(&mut touch, shown, ROW_POINT), None);
    // Only a published page can be held.
    touch.invalidate();
    touch.hold();
    assert!(!touch.turning());
}

#[test]
fn wide_frames_cannot_supply_portrait_shelf_targets() {
    for orientation in [Orientation::LandscapeCcw, Orientation::LandscapeCw] {
        let mut touch = TouchDispatch::default();
        assert!(touch.stage_shelf().push(ACTIVATE));
        touch.completed(orientation);
        let targets = touch.stage_shelf();
        assert!(targets.as_slice().is_empty());
    }
}

#[test]
fn home_tap_and_hold_return_home_only_from_the_current_frame() {
    let mut touch = TouchDispatch::default();
    stage(&mut touch);
    touch.completed(Orientation::Portrait);
    let before = touch.capture_frame().generation;
    // Pressed while the next screen was still refreshing.
    stage(&mut touch);
    let blocking = touch.capture_frame().generation;
    touch.completed(Orientation::Portrait);
    let shown = touch.capture_frame().generation;
    for stale in [before, blocking] {
        assert_eq!(home_key(&mut touch, false, stale), None, "stale tap {stale}");
        assert_eq!(home_key(&mut touch, true, stale), None, "stale hold {stale}");
    }
    assert_eq!(home_key(&mut touch, false, shown), Some(PanelAction::Home));
    assert_eq!(home_key(&mut touch, true, shown), Some(PanelAction::Home));
    let mut queued = [PanelEvent::HomeKey { hold: true, generation: before },
        PanelEvent::HomeKey { hold: true, generation: shown }].into_iter();
    assert_eq!(touch.take(|| queued.next()), Some(PanelAction::Home), "a stale hold cannot hide the next one");
    touch.suspend();
    assert_eq!(home_key(&mut touch, true, shown), None, "dispatch retired the frame");
    let suspended = touch.capture_frame().generation;
    assert_eq!(home_key(&mut touch, false, suspended), Some(PanelAction::Home));
}

/// The Backs a Home press sends, given whether each one changed something and
/// the screen it left showing.
fn home_return(screens: &[(bool, app::Screen)]) -> usize {
    let mut home = HomeReturn::default();
    home.start();
    let mut backs = 0;
    for &(changed, screen) in screens {
        if !home.take() { break; }
        backs += 1;
        home.settle(changed, !matches!(screen, app::Screen::Home));
    }
    backs
}

#[test]
fn home_return_backs_out_until_home_and_stops_at_a_refusal() {
    use app::Screen::{Device, EpubReading, Home};
    // The deepest chain today: What's New, About, Settings, then Home.
    let mut state = AppState { screen: Device, about: app::AboutView::WhatsNew, ..AppState::default() };
    let mut home = HomeReturn::default();
    home.start();
    let mut backs = 0;
    while home.take() {
        backs += 1;
        let changed = app::dispatch(&mut state, Action::Back);
        home.settle(changed, state.screen != Home);
    }
    assert_eq!((state.screen, backs), (Home, 3));
    assert_eq!(home_return(&[(true, EpubReading), (false, EpubReading), (true, Device)]), 2, "a refused Back ends the return");
    assert_eq!(home_return(&[(true, Device); 20]), 8, "a Back that never leaves is bounded");

    // A Back diverted before `settle`, then an unrelated press that changes a screen.
    let mut home = HomeReturn::default();
    home.start();
    assert!(home.take());
    assert!(!home.take(), "the diverted Back ended the return");
    home.settle(true, true);
    assert!(!home.take(), "an unrelated press cannot restart it");
    assert!(!HomeReturn::default().take(), "no Back without a hold");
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

#[test]
fn cancelled_contact_cannot_tap_on_lift() {
    let mut touch = TouchDispatch::default();
    stage(&mut touch);
    touch.completed(Orientation::Portrait);
    let generation = touch.capture_frame().generation;
    assert_eq!(sample(&mut touch, generation, Some(ROW_POINT)), None);
    assert_eq!(touch.resolve(PanelEvent::Cancel), None);
    assert_eq!(sample(&mut touch, generation, None), None);
    assert!(tap(&mut touch, generation, ROW_POINT).is_some());
}

#[test]
fn modality_changes_only_for_admitted_navigation() {
    use InteractionModality::{ButtonNavigation, TouchDirect};

    let mut tracker = ModalityTracker::default();
    assert_eq!(core::mem::size_of::<ModalityTracker>(), 2 * usize::from(INPUT_CAPS.touch_first()));
    tracker.start(false);
    assert!(!tracker.observe(TouchDirect, Action::Activate, false));
    assert!(tracker.current().shows_navigation_focus());

    tracker.start(true);
    assert!(!tracker.observe(ButtonNavigation, Action::Sleep, false));
    assert!(!tracker.observe(ButtonNavigation, Action::Next, true));
    assert_eq!(tracker.current().shows_navigation_focus(), !INPUT_CAPS.touch_first());
    assert_eq!(tracker.observe(ButtonNavigation, Action::Next, false), INPUT_CAPS.touch_first());
    assert!(tracker.current().shows_navigation_focus());
    assert!(!tracker.observe(ButtonNavigation, Action::Next, false));
    assert!(!tracker.observe(TouchDirect, Action::Next, true));
    assert_eq!(tracker.observe(TouchDirect, Action::Activate, false), INPUT_CAPS.touch_first());
    assert!(!tracker.observe(TouchDirect, Action::Activate, false));
}

#[test]
fn touch_lost_after_the_first_paint_shows_focus() {
    let mut tracker = ModalityTracker::default();
    tracker.start(true);
    assert!(!tracker.lost(true));
    assert_eq!(tracker.lost(false), INPUT_CAPS.touch_first());
    assert!(tracker.current().shows_navigation_focus());
    assert!(!tracker.lost(false));
}

fn reading_page() -> TouchDispatch {
    let mut touch = TouchDispatch::default();
    let targets = touch.stage_page(SCREEN, Orientation::Portrait).unwrap();
    for (n, action) in [Action::Previous, Action::Activate, Action::Next].into_iter().enumerate() {
        let left = n as u16 * 100;
        assert!(targets.push(HitTarget {
            rect: LayoutRect { left, top: 0, right: left + 100, bottom: 200 }, action, index: None,
        }));
    }
    touch.completed(Orientation::Portrait);
    touch
}

fn page_event(generation: u32, x: Option<i16>) -> PanelEvent {
    PanelEvent::Touch(TouchSample { at_ms: 50, generation, point: x.map(|x| Point { x, y: 100 }) })
}

#[test]
fn turns_coalesce_while_refreshing_and_home_wins_in_either_order() {
    for (xs, expected) in [
        (&[250, -1][..], Some(Action::Next)),
        (&[250, -1, 250, -1, 50, -1], Some(Action::Next)),
        (&[150, -1], None),
        (&[150, 214, -1], Some(Action::Previous)),
        (&[150, 86, -1], Some(Action::Next)),
    ] {
        let mut touch = reading_page();
        touch.suspend_for(Action::Next);
        let generation = touch.capture_frame().generation;
        assert!(touch.stage_page(SCREEN, Orientation::Portrait).is_none());
        let mut events = xs.iter().map(|&x| page_event(generation, (x >= 0).then_some(x)));
        touch.collect_turn(|| events.next(), |_| true);
        touch.completed(Orientation::Portrait);
        assert_eq!(touch.take_pending(), expected.map(|action| PanelAction::Tap(ResolvedTap { action, index: None })));
        assert_eq!(touch.take_pending(), None);
    }
    for first in [true, false] {
        let mut touch = reading_page();
        let generation = touch.capture_frame().generation;
        touch.suspend_for(Action::Previous);
        let home = PanelEvent::HomeKey { hold: false, generation };
        let (down, up) = (page_event(generation, Some(50)), page_event(generation, None));
        let mut events = if first { [home, down, up] } else { [down, up, home] }.into_iter();
        touch.collect_turn(|| events.next(), |_| true);
        touch.completed(Orientation::Portrait);
        assert_eq!(touch.take_pending(), Some(PanelAction::Home));
        assert_eq!(touch.take_pending(), None);
    }
}

#[test]
fn turn_refresh_respects_the_contact_owner_through_lift() {
    let mut touch = reading_page();
    let generation = touch.capture_frame().generation;
    touch.suspend_for(Action::Next);
    let mut down = Some(page_event(generation, Some(250)));
    touch.collect_turn(|| down.take(), |_| false);
    touch.completed(Orientation::Portrait);
    assert_eq!(touch.resolve(page_event(generation, None)), None);
    assert!(!touch.has_pending());
    assert_eq!(tap(&mut touch, generation, Point { x: 250, y: 100 }).unwrap().action, Action::Next);
}

#[test]
fn overlay_or_rotation_retires_turns_and_swipes() {
    for rotation in [true, false] {
        let mut touch = reading_page();
        let generation = touch.capture_frame().generation;
        touch.suspend_for(Action::Next);
        let mut events = [Some(50), None].map(|x| page_event(generation, x)).into_iter();
        touch.collect_turn(|| events.next(), |_| true);
        assert!(touch.has_pending());
        if rotation {
            let orientation = Orientation::LandscapeCw;
            assert!(touch.stage_page(orientation.screen(SCREEN), orientation).unwrap().push(ACTIVATE));
            touch.completed(orientation);
        } else {
            stage(&mut touch);
            touch.completed(Orientation::Portrait);
        }
        assert_eq!(touch.take_pending(), None);
        assert_eq!(tap(&mut touch, generation, ROW_POINT), None);
        if rotation { continue; }
        let shown = touch.capture_frame().generation;
        for x in [Some(150), Some(40), None] {
            assert_eq!(touch.resolve(page_event(shown, x)), None);
        }
    }
}

#[test]
fn shelf_swipes_turn_and_menu_swipes_stay_inert() {
    for (shelf, from, to, expected) in [
        (true, 150, 40, Some(Action::Next)),
        (true, 40, 150, Some(Action::Previous)),
        (false, 150, 40, None),
        (false, 40, 150, None),
    ] {
        let mut touch = TouchDispatch::default();
        if shelf { assert!(touch.stage_shelf().push(ACTIVATE)); } else { stage(&mut touch); }
        touch.completed(Orientation::Portrait);
        let shown = touch.capture_frame().generation;
        let swiped = [Some(from), Some(to), None].into_iter()
            .fold(None, |turned, x| turned.or(touch.resolve(page_event(shown, x))));
        assert_eq!(swiped, expected.map(|action| PanelAction::Tap(ResolvedTap { action, index: None })));
    }
}
