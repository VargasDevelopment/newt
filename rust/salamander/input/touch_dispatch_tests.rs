// SPDX-License-Identifier: MIT
use super::*;
use crate::touch::TouchSample;
use newt_core::{app::{self, AppState}, frame::LayoutRect, hit_target::{HitTarget, Point}};

const CARD: LayoutRect = LayoutRect { left: 30, top: 20, right: 160, bottom: 160 };
const ROW: LayoutRect = LayoutRect { left: 50, top: 40, right: 140, bottom: 76 };
const ROW_POINT: Point = Point { x: 65, y: 55 };
const ACTIVATE: HitTarget = HitTarget::new(ROW, Action::Activate, Some(2));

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
fn armed_transition_accepts_contacts_from_visibility() {
    let mut touch = TouchDispatch::default();
    let prepaint = touch.capture_frame().generation;
    assert_eq!(touch.capture_frame().armed, None);
    stage(&mut touch);
    touch.completed(Orientation::Portrait);
    assert_eq!(tap(&mut touch, prepaint, ROW_POINT), None);

    // Transition: old published -> suspend -> stage -> arm(LandscapeCcw, 1_160) -> completed.
    let before = touch.capture_frame().generation;
    assert_eq!(sample(&mut touch, before, Some(ROW_POINT)), None);
    // An in-flight contact from the old screen is cancelled by the native panel at suspend().
    touch.suspend();
    let transition = touch.capture_frame().generation;
    assert_eq!(touch.resolve(PanelEvent::Cancel), None);
    stage(&mut touch);
    let blocking = touch.capture_frame().generation;
    assert!(touch.arm(Orientation::LandscapeCcw, 1_160));
    let armed_frame = touch.capture_frame();
    let armed = armed_frame.armed.expect("staged transition must arm");
    assert_eq!(armed.orientation, Orientation::LandscapeCcw);
    assert_eq!(armed.from_ms, 1_160);
    assert_ne!(armed.generation, blocking);
    assert_eq!(armed_frame.generation, blocking);
    assert!(touch.deferring());

    // Nothing resolves while Armed; queued armed contacts stay in the transport until completed().
    let mut queued = [
        PanelEvent::Touch(TouchSample { at_ms: 1_160, generation: armed.generation, point: Some(ROW_POINT) }),
        PanelEvent::Touch(TouchSample { at_ms: 1_180, generation: armed.generation, point: None }),
    ].into_iter().peekable();
    assert_eq!(touch.take(|| queued.next()), None);
    assert!(queued.peek().is_some(), "armed frame must leave contacts queued for completion");
    assert!(!touch.accepts(armed.generation));

    // Direct resolve() while Armed never activates either; an uncancelled stale contact cannot lift into armed.
    let mut while_armed = TouchDispatch::default();
    stage(&mut while_armed);
    while_armed.completed(Orientation::Portrait);
    let prior = while_armed.capture_frame().generation;
    assert_eq!(sample(&mut while_armed, prior, Some(ROW_POINT)), None);
    while_armed.suspend();
    stage(&mut while_armed);
    assert!(while_armed.arm(Orientation::Portrait, 500));
    let armed_gen = while_armed.capture_frame().armed.unwrap().generation;
    assert_eq!(tap(&mut while_armed, armed_gen, ROW_POINT), None);
    while_armed.completed(Orientation::Portrait);
    assert_eq!(sample(&mut while_armed, armed_gen, None), None, "lift from previous frame");

    // Completion confirms S without bumping it, and the queued lift-before-completed tap resolves.
    touch.completed(Orientation::LandscapeCcw);
    let after = touch.capture_frame();
    assert_eq!(after.generation, armed.generation);
    assert_eq!(after.orientation, Orientation::LandscapeCcw);
    assert_eq!(after.armed, None);
    assert!(!touch.deferring());
    assert_eq!(
        touch.take(|| queued.next()),
        Some(PanelAction::Tap(ResolvedTap { action: Action::Activate, index: Some(2) })),
        "down >= from_ms lifting before completed must resolve after completed"
    );

    // Contact down >= from_ms lifting after completed also resolves cleanly.
    assert_eq!(sample(&mut touch, after.generation, Some(ROW_POINT)), None);
    assert_eq!(sample(&mut touch, after.generation, None), Some(ResolvedTap { action: Action::Activate, index: Some(2) }));

    // Contacts from queued-behind-press, suspended, and pre-from_ms blocking epochs all reject.
    for stale in [before, transition, blocking] {
        assert_eq!(tap(&mut touch, stale, ROW_POINT), None, "stale epoch {stale}");
    }

    // Failed refresh / re-stage / suspend / invalidate / disarm without completion retires S.
    for fail in [0u8, 1, 2, 3, 4] {
        let mut t = TouchDispatch::default();
        stage(&mut t);
        assert!(t.arm(Orientation::Portrait, 200));
        let failed_s = t.capture_frame().armed.unwrap().generation;
        match fail {
            0 => { stage(&mut t); }
            1 => { t.invalidate(); }
            2 => { t.suspend(); }
            3 => { t.resume(); }
            _ => { assert!(t.disarm()); }
        }
        assert_eq!(t.capture_frame().armed, None);
        if fail == 0 || fail == 4 {
            assert!(t.arm(Orientation::Portrait, 400));
            let next_s = t.capture_frame().armed.unwrap().generation;
            assert_ne!(next_s, failed_s, "retired armed generation must never be reused (fail={fail})");
            t.completed(Orientation::Portrait);
        } else {
            t.completed(Orientation::Portrait);
        }
        assert_eq!(tap(&mut t, failed_s, ROW_POINT), None, "failed armed epoch must reject (fail={fail})");
    }

    // Partial-layout held repaint: arm preserves pre-from_ms unchanged targets AND confirms S.
    let other_rect = LayoutRect { left: 10, top: 10, right: 40, bottom: 30 };
    let other_a = HitTarget::new(other_rect, Action::Activate, Some(1));
    let other_b = HitTarget::new(other_rect, Action::Activate, Some(3));
    let mut partial = TouchDispatch::default();
    let s = partial.stage(SCREEN);
    assert!(s.push(ACTIVATE) && s.push(other_a));
    partial.completed(Orientation::Portrait);
    let g0 = partial.capture_frame().generation;
    partial.hold();
    let s = partial.stage(SCREEN);
    assert!(s.push(ACTIVATE) && s.push(other_b));
    assert!(partial.arm(Orientation::Portrait, 500));
    let armed_partial = partial.capture_frame();
    assert_eq!(armed_partial.generation, g0);
    assert_eq!(armed_partial.preserved_generation, Some(g0));
    let s_gen = armed_partial.armed.unwrap().generation;
    partial.completed(Orientation::Portrait);
    assert_eq!(partial.capture_frame().generation, s_gen);
    assert_eq!(partial.capture_frame().preserved_generation, Some(g0));
    assert_eq!(tap(&mut partial, g0, ROW_POINT), Some(ResolvedTap { action: Action::Activate, index: Some(2) }));
    assert_eq!(tap(&mut partial, g0, Point { x: 20, y: 20 }), None);
    assert_eq!(tap(&mut partial, s_gen, Point { x: 20, y: 20 }), Some(ResolvedTap { action: Action::Activate, index: Some(3) }));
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

/// A press on a published frame, then its repaint drawing `targets`.
fn held_repaint(touch: &mut TouchDispatch, targets: &[HitTarget], orientation: Orientation) {
    touch.hold();
    let staged = touch.stage(SCREEN);
    // The overflow case pushes one target too many.
    for &target in targets { let _ = staged.push(target); }
    touch.completed(orientation);
}

#[test]
fn same_layout_repaint_keeps_taps_live_through_its_refresh() {
    let mut touch = TouchDispatch::default();
    stage(&mut touch);
    touch.completed(Orientation::Portrait);
    let shown = touch.capture_frame().generation;
    let key = Some(ResolvedTap { action: Action::Activate, index: Some(2) });
    // A toggle redraws the same rows: no epoch changes from the press through
    // the refresh, so taps made or lifted meanwhile still land.
    touch.hold();
    assert!(touch.held());
    assert_eq!(touch.capture_frame().generation, shown);
    assert!(touch.stage(SCREEN).push(ACTIVATE));
    assert_eq!(touch.capture_frame().generation, shown, "the refresh blocks on the shown epoch");
    touch.completed(Orientation::Portrait);
    assert!(!touch.held());
    assert_eq!(touch.capture_frame().generation, shown);
    assert_eq!(tap(&mut touch, shown, ROW_POINT), key);
    for _ in 0..7 { held_repaint(&mut touch, &[ACTIVATE], Orientation::Portrait); }
    assert_eq!(tap(&mut touch, shown, ROW_POINT), key, "rapid repeats keep one epoch");
    // A press that changed nothing keeps the frame without a repaint.
    touch.hold();
    touch.resume();
    assert_eq!(tap(&mut touch, shown, ROW_POINT), key);
}

#[test]
fn any_layout_difference_retires_a_held_repaint() {
    let moved = HitTarget { rect: LayoutRect { top: ROW.top + 1, ..ROW }, ..ACTIVATE };
    let other = HitTarget { index: Some(3), ..ACTIVATE };
    let back = HitTarget { action: Action::Back, ..ACTIVATE };
    let overflow = [ACTIVATE; TARGETS + 1];
    for (name, targets, orientation) in [
        ("moved row", &[moved][..], Orientation::Portrait),
        ("other index", &[other], Orientation::Portrait),
        ("other action", &[back], Orientation::Portrait),
        ("extra target", &[ACTIVATE, ACTIVATE], Orientation::Portrait),
        ("no targets", &[], Orientation::Portrait),
        ("rotation", &[ACTIVATE], Orientation::LandscapeCw),
        ("overflow", &overflow, Orientation::Portrait),
    ] {
        let mut touch = TouchDispatch::default();
        assert!(touch.stage(SCREEN).push(ACTIVATE));
        touch.completed(Orientation::Portrait);
        let shown = touch.capture_frame().generation;
        held_repaint(&mut touch, targets, orientation);
        assert_ne!(touch.capture_frame().generation, shown, "{name}");
        assert_eq!(tap(&mut touch, shown, ROW_POINT), None, "{name}");
    }
    // A shorter list, and an identical list on another screen size.
    for (staged, screen) in [(&[ACTIVATE][..], SCREEN), (&[ACTIVATE, ACTIVATE], Orientation::LandscapeCw.screen(SCREEN))] {
        let mut touch = TouchDispatch::default();
        let targets = touch.stage(SCREEN);
        assert!(targets.push(ACTIVATE) && targets.push(ACTIVATE));
        touch.completed(Orientation::Portrait);
        let shown = touch.capture_frame().generation;
        touch.hold();
        let restaged = touch.stage(screen);
        for &target in staged { assert!(restaged.push(target)); }
        touch.completed(Orientation::Portrait);
        assert_eq!(tap(&mut touch, shown, ROW_POINT), None);
    }
}

#[test]
fn a_press_that_leaves_its_page_retires_before_the_repaint() {
    let mut touch = TouchDispatch::default();
    stage(&mut touch);
    touch.completed(Orientation::Portrait);
    let shown = touch.capture_frame().generation;
    // Holiday outfits draws the same rows Sleep screen did: the run loop
    // releases the hold before painting, so identical targets still retire.
    touch.hold();
    touch.suspend();
    assert!(!touch.held());
    let transition = touch.capture_frame().generation;
    stage(&mut touch);
    touch.completed(Orientation::Portrait);
    for stale in [shown, transition] { assert_eq!(tap(&mut touch, stale, ROW_POINT), None); }
    // A repaint that staged but never completed leaves an unknown frame.
    let mut touch = TouchDispatch::default();
    stage(&mut touch);
    touch.completed(Orientation::Portrait);
    let shown = touch.capture_frame().generation;
    touch.hold();
    stage(&mut touch);
    touch.resume();
    assert!(!touch.held());
    assert_eq!(tap(&mut touch, shown, ROW_POINT), None);
    let current = touch.capture_frame().generation;
    assert_eq!(tap(&mut touch, current, ROW_POINT), None);
    // Only a published frame can be held.
    touch.invalidate();
    touch.hold();
    assert!(!touch.held());
    // "Book unavailable" draws a reading page's zones, but not as a page.
    let mut touch = reading_page();
    let shown = touch.capture_frame().generation;
    touch.hold();
    let targets = touch.stage(SCREEN);
    for target in reading_page_zones() { assert!(targets.push(target)); }
    touch.completed(Orientation::Portrait);
    assert_eq!(tap(&mut touch, shown, Point { x: 150, y: 100 }), None);
}

/// The drawer open over Books holds the shelf: it keeps its epoch only if the
/// shelf UI, which clears its own list, draws the same tiles again. Shelf turns
/// never get here: Books has no page key.
#[test]
fn a_held_shelf_keeps_its_epoch_only_for_the_same_tiles() {
    for (tiles, kept) in [(&[ACTIVATE][..], true), (&[ACTIVATE, ACTIVATE], false)] {
        let mut touch = TouchDispatch::default();
        assert!(touch.stage_shelf().push(ACTIVATE));
        touch.completed(Orientation::Portrait);
        let shown = touch.capture_frame().generation;
        touch.hold();
        let targets = touch.stage_shelf();
        targets.clear(SCREEN, targets.generation());
        for &tile in tiles { assert!(targets.push(tile)); }
        touch.completed(Orientation::Portrait);
        assert_eq!(tap(&mut touch, shown, ROW_POINT).is_some(), kept);
    }
}

#[test]
fn a_held_frame_leaves_its_contacts_queued_until_the_repaint() {
    let mut touch = TouchDispatch::default();
    stage(&mut touch);
    touch.completed(Orientation::Portrait);
    let shown = touch.capture_frame().generation;
    let mut queued = [PanelEvent::Touch(TouchSample { at_ms: 30, generation: shown, point: Some(ROW_POINT) }),
        PanelEvent::Touch(TouchSample { at_ms: 30, generation: shown, point: None })].into_iter().peekable();
    touch.hold();
    assert_eq!(touch.take(|| queued.next()), None);
    assert!(queued.peek().is_some(), "a held frame drained its queue");
    assert_eq!(tap(&mut touch, shown, ROW_POINT), None, "a held frame resolved a tap");
    assert!(touch.stage(SCREEN).push(ACTIVATE));
    touch.completed(Orientation::Portrait);
    assert_eq!(touch.take(|| queued.next()),
        Some(PanelAction::Tap(ResolvedTap { action: Action::Activate, index: Some(2) })));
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
    assert!(targets.push(HitTarget::new(
        LayoutRect { left: 0, right: CARD.left, ..CARD },
        Action::Back,
        None,
    )));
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

fn reading_page() -> TouchDispatch {
    let mut touch = TouchDispatch::default();
    page_targets(&mut touch);
    touch.completed(Orientation::Portrait);
    touch
}

fn reading_page_zones() -> [HitTarget; 3] {
    let zone = |left, action| HitTarget::new(LayoutRect { left, top: 0, right: left + 100, bottom: 200 }, action, None);
    [zone(0, Action::Previous), zone(100, Action::Activate), zone(200, Action::Next)]
}

fn page_targets(touch: &mut TouchDispatch) {
    let targets = touch.stage_page(SCREEN);
    for target in reading_page_zones() { assert!(targets.push(target)); }
}

/// A turn press, then its repaint staging the same page zones.
fn turning_page() -> (TouchDispatch, u32) {
    let mut touch = reading_page();
    let generation = touch.capture_frame().generation;
    touch.hold();
    page_targets(&mut touch);
    assert!(touch.turning());
    (touch, generation)
}

fn page_event(generation: u32, x: Option<i16>) -> PanelEvent {
    PanelEvent::Touch(TouchSample { at_ms: 50, generation, point: x.map(|x| Point { x, y: 100 }) })
}

#[test]
fn turns_coalesce_while_refreshing_and_home_wins_in_either_order() {
    for (xs, expected) in [
        (&[250, -1][..], Some(Action::Next)),
        (&[250, -1, 250, -1, 50, -1], Some(Action::Next)),
        (&[250, -1, 150, -1], Some(Action::Next)),
        (&[150, 214, -1], Some(Action::Previous)),
        (&[150, 86, -1], Some(Action::Next)),
    ] {
        let (mut touch, generation) = turning_page();
        let mut events = xs.iter().map(|&x| page_event(generation, (x >= 0).then_some(x)));
        touch.collect_turn(|| events.next(), |_| true);
        touch.completed(Orientation::Portrait);
        assert_eq!(touch.take_pending(), expected.map(|action| PanelAction::Tap(ResolvedTap { action, index: None })));
        assert_eq!(touch.take_pending(), None);
    }
    for first in [true, false] {
        let (mut touch, generation) = turning_page();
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
fn menu_tap_during_turn_refresh_dispatches_after_it() {
    let (mut touch, generation) = turning_page();
    let mut events = [page_event(generation, Some(150)), page_event(generation, None)].into_iter();
    touch.collect_turn(|| events.next(), |_| true);
    touch.completed(Orientation::Portrait);
    assert_eq!(
        touch.take_pending(),
        Some(PanelAction::Tap(ResolvedTap { action: Action::Activate, index: None }))
    );
    assert_eq!(touch.take_pending(), None);

    // Home outranks a menu tap in either capture order.
    for home_first in [true, false] {
        let (mut touch, generation) = turning_page();
        let home = PanelEvent::HomeKey { hold: false, generation };
        let (down, up) = (page_event(generation, Some(150)), page_event(generation, None));
        let mut events = if home_first { [home, down, up] } else { [down, up, home] }.into_iter();
        touch.collect_turn(|| events.next(), |_| true);
        touch.completed(Orientation::Portrait);
        assert_eq!(touch.take_pending(), Some(PanelAction::Home));
        assert_eq!(touch.take_pending(), None);
    }
}

#[test]
fn turn_refresh_respects_the_contact_owner_through_lift() {
    let (mut touch, generation) = turning_page();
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
        let (mut touch, generation) = if rotation { turning_page() } else {
            // Opening the overlay leaves the page, so the run loop releases the hold.
            let mut touch = reading_page();
            let generation = touch.capture_frame().generation;
            touch.hold();
            touch.suspend();
            stage(&mut touch);
            (touch, generation)
        };
        let mut events = [Some(50), None].map(|x| page_event(generation, x)).into_iter();
        touch.collect_turn(|| events.next(), |_| true);
        assert_eq!(touch.has_pending(), rotation, "only a held page repaint collects turns");
        touch.completed(if rotation { Orientation::LandscapeCw } else { Orientation::Portrait });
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

#[test]
fn partial_layout_repaint_preserves_semantically_identical_targets_only() {
    let back_rect = LayoutRect { left: 24, top: 88, right: 128, bottom: 152 };
    let tab_stats_rect = LayoutRect { left: 24, top: 156, right: 152, bottom: 208 };
    let tab_insights_rect = LayoutRect { left: 152, top: 156, right: 300, bottom: 208 };
    let tab_retro_rect = LayoutRect { left: 300, top: 156, right: 528, bottom: 208 };
    let body_rect = LayoutRect { left: 36, top: 476, right: 516, bottom: 540 };
    let scoped_rect = LayoutRect { left: 36, top: 550, right: 516, bottom: 614 };

    let back = HitTarget::new(back_rect, Action::Back, None);
    let tab_stats = HitTarget::new(tab_stats_rect, Action::Activate, Some(9));
    let tab_insights = HitTarget::new(tab_insights_rect, Action::Activate, Some(10));
    let tab_retro = HitTarget::new(tab_retro_rect, Action::Activate, Some(15));
    let body_a = HitTarget::new(body_rect, Action::Activate, Some(4));
    let body_b = HitTarget::new(body_rect, Action::Activate, Some(12));
    let scoped_v1 = HitTarget::new(scoped_rect, Action::Activate, Some(17)).with_scope(1);
    let scoped_v2 = HitTarget::new(scoped_rect, Action::Activate, Some(17)).with_scope(2);

    let pt = |r: LayoutRect| Point { x: ((r.left + r.right) / 2) as i16, y: ((r.top + r.bottom) / 2) as i16 };

    let mut touch = TouchDispatch::default();
    let targets = touch.stage(SCREEN);
    for t in [back, tab_insights, tab_retro, body_a, scoped_v1] { assert!(targets.push(t)); }
    touch.completed(Orientation::Portrait);
    let g0 = touch.capture_frame().generation;
    assert_eq!(touch.capture_frame().preserved_generation, None);

    // Partial-layout repaint: Back & Retrospectives stay identical (even with shifted
    // slice order), Insights disappears, Stats appears, body changes index, scoped changes scope.
    held_repaint(&mut touch, &[back, body_b, tab_stats, tab_retro, scoped_v2], Orientation::Portrait);
    let frame = touch.capture_frame();
    assert_ne!(frame.generation, g0);
    assert_eq!(frame.preserved_generation, Some(g0));
    let g1 = frame.generation;
    // Both current and preserved generations are accepted by the frontlight drawer gate,
    // so an open drawer (or top grabber) still owns preserved contacts over unchanged targets.
    assert!(touch.accepts(g0) && touch.accepts(g1));
    assert!(!touch.accepts(g0.wrapping_sub(1)));

    // Preserved targets still dispatch under G0.
    assert_eq!(tap(&mut touch, g0, pt(back_rect)), Some(ResolvedTap { action: Action::Back, index: None }));
    assert_eq!(tap(&mut touch, g0, pt(tab_retro_rect)), Some(ResolvedTap { action: Action::Activate, index: Some(15) }));
    // Disappeared, newly appeared, changed-index, and changed-scope targets reject under G0.
    assert_eq!(tap(&mut touch, g0, pt(tab_insights_rect)), None);
    assert_eq!(tap(&mut touch, g0, pt(tab_stats_rect)), None);
    assert_eq!(tap(&mut touch, g0, pt(body_rect)), None);
    assert_eq!(tap(&mut touch, g0, pt(scoped_rect)), None);
    // Mismatched Down(G0) + Up(G1) never dispatches.
    assert_eq!(sample(&mut touch, g0, Some(pt(tab_retro_rect))), None);
    assert_eq!(sample(&mut touch, g1, None), None);
    // Post-repaint contacts (G1) dispatch on all new targets.
    assert_eq!(tap(&mut touch, g1, pt(tab_stats_rect)), Some(ResolvedTap { action: Action::Activate, index: Some(9) }));
    assert_eq!(tap(&mut touch, g1, pt(body_rect)), Some(ResolvedTap { action: Action::Activate, index: Some(12) }));
    assert_eq!(tap(&mut touch, g1, pt(scoped_rect)), Some(ResolvedTap { action: Action::Activate, index: Some(17) }));

    // Queued contact during held repaint drains and dispatches on preserved target via take().
    let mut touch = TouchDispatch::default();
    let targets = touch.stage(SCREEN);
    for t in [back, tab_retro, body_a] { assert!(targets.push(t)); }
    touch.completed(Orientation::Portrait);
    let shown = touch.capture_frame().generation;
    let mut queued = [
        PanelEvent::Touch(TouchSample { at_ms: 30, generation: shown, point: Some(pt(tab_retro_rect)) }),
        PanelEvent::Touch(TouchSample { at_ms: 60, generation: shown, point: None }),
    ].into_iter();
    touch.hold();
    assert_eq!(touch.take(|| queued.next()), None);
    let restaged = touch.stage(SCREEN);
    for t in [back, tab_stats, tab_retro, body_b] { assert!(restaged.push(t)); }
    touch.completed(Orientation::Portrait);
    assert_eq!(touch.take(|| queued.next()),
        Some(PanelAction::Tap(ResolvedTap { action: Action::Activate, index: Some(15) })));

    // Contact straddling completed(): Down(G0) tracked before repaint, Up(G0) after repaint.
    let mut touch = TouchDispatch::default();
    let targets = touch.stage(SCREEN);
    for t in [back, tab_retro, body_a] { assert!(targets.push(t)); }
    touch.completed(Orientation::Portrait);
    let shown = touch.capture_frame().generation;
    assert_eq!(sample(&mut touch, shown, Some(pt(tab_retro_rect))), None);
    held_repaint(&mut touch, &[back, tab_retro, body_b], Orientation::Portrait);
    assert_eq!(sample(&mut touch, shown, None), Some(ResolvedTap { action: Action::Activate, index: Some(15) }));
    let mid = touch.capture_frame().generation;
    assert_eq!(sample(&mut touch, mid, Some(pt(body_rect))), None);
    held_repaint(&mut touch, &[back, tab_retro, body_a], Orientation::Portrait);
    assert_eq!(sample(&mut touch, mid, None), None, "straddling lift on changed body must reject");
}

#[test]
fn partial_layout_repaint_rejects_moved_resized_and_occluded_targets() {
    let tab_rect = LayoutRect { left: 300, top: 156, right: 500, bottom: 208 };
    let tab = HitTarget::new(tab_rect, Action::Activate, Some(15));
    let tab_pt = Point { x: 400, y: 180 };
    let inner_rect = LayoutRect { left: 380, top: 160, right: 420, bottom: 200 };
    let inner = HitTarget::new(inner_rect, Action::Back, None);
    let outer_rect = LayoutRect { left: 280, top: 140, right: 520, bottom: 220 };
    let outer = HitTarget::new(outer_rect, Action::Back, None);
    let other_rect = LayoutRect { left: 24, top: 500, right: 200, bottom: 560 };
    let other_a = HitTarget::new(other_rect, Action::Activate, Some(1));
    let other_b = HitTarget::new(other_rect, Action::Activate, Some(2));
    let moved = HitTarget::new(LayoutRect { left: tab_rect.left + 1, ..tab_rect }, Action::Activate, Some(15));
    let resized = HitTarget::new(LayoutRect { right: tab_rect.right - 1, ..tab_rect }, Action::Activate, Some(15));

    for (name, before, after) in [
        ("moved 1px", &[tab, other_a][..], &[moved, other_b][..]),
        ("resized 1px", &[tab, other_a][..], &[resized, other_b][..]),
        ("occluded in new", &[tab, other_a][..], &[tab, inner, other_b][..]),
        ("uncovered from old", &[tab, inner, other_a][..], &[tab, other_b][..]),
        ("backdrop added behind", &[tab, other_a][..], &[outer, tab, other_b][..]),
        ("z-order swapped", &[tab, inner, other_a][..], &[inner, tab, other_b][..]),
        ("duplicate added", &[tab, other_a][..], &[tab, tab, other_b][..]),
    ] {
        let mut touch = TouchDispatch::default();
        let staged = touch.stage(SCREEN);
        for &t in before { assert!(staged.push(t), "{name} before"); }
        touch.completed(Orientation::Portrait);
        let g0 = touch.capture_frame().generation;
        touch.hold();
        let restaged = touch.stage(SCREEN);
        for &t in after { assert!(restaged.push(t), "{name} after"); }
        touch.completed(Orientation::Portrait);
        assert_eq!(tap(&mut touch, g0, tab_pt), None, "{name}");
    }
}

#[test]
fn partial_layout_safety_invariants_reject_stale_surface_shelf_orientation_and_old_epochs() {
    let tab_rect = LayoutRect { left: 300, top: 156, right: 528, bottom: 208 };
    let tab = HitTarget::new(tab_rect, Action::Activate, Some(15));
    let tab_pt = Point { x: 400, y: 180 };
    let body_a = HitTarget::new(LayoutRect { left: 36, top: 476, right: 516, bottom: 540 }, Action::Activate, Some(1));
    let body_b = HitTarget::new(LayoutRect { left: 36, top: 476, right: 516, bottom: 540 }, Action::Activate, Some(2));
    let body_c = HitTarget::new(LayoutRect { left: 36, top: 476, right: 516, bottom: 540 }, Action::Activate, Some(3));

    // Two repaints behind (G0 after G0 -> G1 -> G2) is rejected; G1 is preserved.
    let mut touch = TouchDispatch::default();
    let s = touch.stage(SCREEN);
    assert!(s.push(tab) && s.push(body_a));
    touch.completed(Orientation::Portrait);
    let g0 = touch.capture_frame().generation;
    held_repaint(&mut touch, &[tab, body_b], Orientation::Portrait);
    let g1 = touch.capture_frame().generation;
    assert_eq!(touch.capture_frame().preserved_generation, Some(g0));
    // HomeKey never dispatches on a preserved generation.
    assert_eq!(home_key(&mut touch, false, g0), None);
    assert_eq!(home_key(&mut touch, true, g0), None);
    held_repaint(&mut touch, &[tab, body_c], Orientation::Portrait);
    assert_eq!(touch.capture_frame().preserved_generation, Some(g1));
    assert!(!touch.accepts(g0) && touch.accepts(g1));
    assert_eq!(tap(&mut touch, g0, tab_pt), None, "two-repaint-old contact must reject");
    assert_eq!(tap(&mut touch, g1, tab_pt), Some(ResolvedTap { action: Action::Activate, index: Some(15) }));

    // A same-layout repaint clears an older preserved generation.
    held_repaint(&mut touch, &[tab, body_c], Orientation::Portrait);
    assert_eq!(touch.capture_frame().preserved_generation, None);
    assert!(!touch.accepts(g1));
    assert_eq!(tap(&mut touch, g1, tab_pt), None);

    // No shared targets -> preserved_generation stays None.
    held_repaint(&mut touch, &[body_a], Orientation::Portrait);
    assert_eq!(touch.capture_frame().preserved_generation, None);

    // Books shelf (Surface::Shelf) NEVER partially preserves targets across tile changes.
    let tile0 = HitTarget::new(LayoutRect { left: 30, top: 180, right: 250, bottom: 420 }, Action::Activate, Some(0));
    let tile1 = HitTarget::new(LayoutRect { left: 280, top: 180, right: 500, bottom: 420 }, Action::Activate, Some(1));
    let mut shelf = TouchDispatch::default();
    let s = shelf.stage_shelf();
    assert!(s.push(tile0) && s.push(tile1));
    shelf.completed(Orientation::Portrait);
    let shelf_g0 = shelf.capture_frame().generation;
    shelf.hold();
    let s = shelf.stage_shelf();
    s.clear(SCREEN, s.generation());
    assert!(s.push(tile0));
    shelf.completed(Orientation::Portrait);
    assert_eq!(shelf.capture_frame().preserved_generation, None);
    assert_eq!(tap(&mut shelf, shelf_g0, Point { x: 100, y: 260 }), None);

    // Reading page (Surface::Page) NEVER partially preserves targets across zone changes.
    let mut page = reading_page();
    let page_g0 = page.capture_frame().generation;
    page.hold();
    let s = page.stage_page(SCREEN);
    assert!(s.push(reading_page_zones()[0]));
    page.completed(Orientation::Portrait);
    assert_eq!(page.capture_frame().preserved_generation, None);
    assert_eq!(tap(&mut page, page_g0, Point { x: 50, y: 100 }), None);

    // Orientation change, screen-size change, suspend(), and invalidate() all clear preservation.
    let mut touch = TouchDispatch::default();
    let s = touch.stage(SCREEN);
    assert!(s.push(tab) && s.push(body_a));
    touch.completed(Orientation::Portrait);
    let g = touch.capture_frame().generation;
    held_repaint(&mut touch, &[tab, body_b], Orientation::LandscapeCw);
    assert_eq!(touch.capture_frame().preserved_generation, None);
    assert_eq!(tap(&mut touch, g, tab_pt), None);

    let mut touch = TouchDispatch::default();
    let s = touch.stage(SCREEN);
    assert!(s.push(tab) && s.push(body_a));
    touch.completed(Orientation::Portrait);
    let g = touch.capture_frame().generation;
    touch.hold();
    touch.suspend();
    let s = touch.stage(SCREEN);
    assert!(s.push(tab) && s.push(body_b));
    touch.completed(Orientation::Portrait);
    assert_eq!(touch.capture_frame().preserved_generation, None);
    assert_eq!(tap(&mut touch, g, tab_pt), None);

    // Overflowed target list never preserves.
    let mut touch = TouchDispatch::default();
    let s = touch.stage(SCREEN);
    assert!(s.push(tab));
    touch.completed(Orientation::Portrait);
    let g = touch.capture_frame().generation;
    let mut overflow = [body_a; TARGETS + 1];
    overflow[0] = tab;
    held_repaint(&mut touch, &overflow, Orientation::Portrait);
    assert_eq!(touch.capture_frame().preserved_generation, None);
    assert_eq!(tap(&mut touch, g, tab_pt), None);
}
