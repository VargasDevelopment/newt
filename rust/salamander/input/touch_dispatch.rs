// SPDX-License-Identifier: MIT
//! Capture epochs and targets for the last completed interactive paint.
use newt_core::{app::Action, frame::{INPUT_CAPS, InteractionModality, RuntimeModality, SCREEN, Screen}, hit_target::{HitTargets, Point}, preferences::Orientation};
use crate::{ResolvedTap, resolve, touch::{Direction, PanelEvent, TouchFrame, TouchOutcome,
    TouchThresholds, TouchTracker}};

/// Room for the densest page: the Wi-Fi password keyboard's 41 keys and Back.
/// A page with more targets publishes none, so pages assert they fit.
pub const TARGETS: usize = 42;
pub type Targets = HitTargets<TARGETS>;

/// Only admitted input can change presentation. A failed panel boot pins focus.
#[derive(Default)]
pub struct ModalityTracker {
    touch_ready: [bool; INPUT_CAPS.touch_first() as usize],
    current: RuntimeModality,
}

impl ModalityTracker {
    pub fn begin(&mut self) {
        #[cfg(feature = "a4")]
        self.start(crate::a4_panel::ready());
    }

    #[cfg(any(feature = "a4", test))]
    fn start(&mut self, ready: bool) {
        self.touch_ready.fill(ready);
        self.current = RuntimeModality::from_touch_ready(ready);
    }

    pub fn current(&self) -> RuntimeModality { self.current }

    /// The touch firmware upload ends after the first paint has chosen touch
    /// presentation. If it failed, focus shows from the next input on.
    #[cfg(any(feature = "a4", test))]
    fn lost(&mut self, ready: bool) -> bool {
        let lost = !ready && self.touch_ready.first() == Some(&true);
        if lost { self.start(false); }
        lost
    }

    /// Report a visual change so the dispatcher can coalesce it with its ordinary paint.
    #[inline(always)]
    pub fn observe(&mut self, source: InteractionModality, action: Action, reading_page: bool) -> bool {
        #[cfg(feature = "a4")]
        if self.lost(crate::a4_panel::ready()) { return true; }
        if self.touch_ready.first() != Some(&true) || action == Action::Sleep
            || reading_page && matches!(action, Action::Previous | Action::Next)
            || source == InteractionModality::ButtonNavigation
                && !matches!(action, Action::Previous | Action::Next | Action::Activate | Action::Back)
        {
            return false;
        }
        let next = RuntimeModality::new(source);
        next != core::mem::replace(&mut self.current, next)
    }
}


/// What one accepted panel event asks of the runtime.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelAction {
    Tap(ResolvedTap),
    /// A Home-key press. The runtime returns Home through `HomeReturn`.
    Home,
}

/// Back presses one Home-key press may send, the first included. This covers all
/// Quick Start steps, the zone picker and the return through Settings.
const HOME_BACKS: u8 = 8;

/// A Home-key press returns Home through ordinary Back presses, so each screen
/// keeps its own exit (overlays close, reading progress saves) and may refuse.
/// Power stays Sleep only.
#[derive(Default)]
pub struct HomeReturn {
    /// Backs left, armed only between `start`/`settle` and the next `take`.
    armed: u8,
    /// Backs left including the one being dispatched; zero for other presses.
    current: u8,
}

impl HomeReturn {
    pub fn start(&mut self) {
        self.armed = HOME_BACKS;
    }

    /// Call once before every press. Whether that press is the return's next
    /// Back. A Back that never reaches `settle` ends the return.
    pub fn take(&mut self) -> bool {
        self.current = core::mem::take(&mut self.armed);
        self.current != 0
    }

    /// After a dispatched press: continue only after a Back that changed
    /// something, while a screen it can leave is still showing.
    pub fn settle(&mut self, changed: bool, leavable: bool) {
        let current = core::mem::take(&mut self.current);
        self.armed = if changed && leavable { current.saturating_sub(1) } else { 0 };
    }
}

/// The zero-length array keeps the controller out of devices without touch.
#[derive(Default)]
pub struct DeviceTouch([TouchDispatch; INPUT_CAPS.touch.is_some() as usize]);

impl DeviceTouch {
    #[inline(always)]
    pub fn get(&mut self) -> Option<&mut TouchDispatch> { self.0.first_mut() }
}

pub struct TouchDispatch {
    targets: Targets,
    generation: u32,
    phase: Phase,
    surface: Surface,
    pending: Option<PanelAction>,
    orientation: Orientation,
    tracker: TouchTracker,
}

/// `Turning` holds the published targets through a repaint (see `hold`).
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase { Invalid, Published, Suspended, Staged, Turning }

#[derive(Clone, Copy, PartialEq, Eq)]
enum Surface { Other, Shelf, Page }

impl Default for TouchDispatch {
    fn default() -> Self {
        Self {
            targets: Targets::new(SCREEN),
            generation: 0,
            phase: Phase::Invalid,
            surface: Surface::Other,
            pending: None,
            orientation: Orientation::Portrait,
            tracker: TouchTracker::new(TouchThresholds::default()),
        }
    }
}

impl TouchDispatch {
    #[cfg(feature = "a4")]
    pub fn accepts(&self, generation: u32) -> bool {
        self.phase == Phase::Published && generation == self.generation
    }

    pub fn capture_frame(&self) -> TouchFrame {
        TouchFrame { generation: self.generation, orientation: self.orientation }
    }

    /// Retire the current epoch before a transition or transient paint.
    pub fn invalidate(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.phase = Phase::Invalid;
        self.surface = Surface::Other;
        self.pending = None;
    }

    pub fn stage(&mut self, screen: Screen) -> &mut Targets {
        self.invalidate();
        self.targets.clear(screen, self.generation);
        self.phase = Phase::Staged;
        &mut self.targets
    }

    /// A Books focus repaint retains only a previously published target list.
    /// An empty list forces a full paint. Keep the published list's generation
    /// distinct from the blocking contact epoch until completed() retags it.
    pub fn stage_shelf(&mut self) -> &mut Targets {
        let retain = self.surface == Surface::Shelf && self.orientation == Orientation::Portrait
            && matches!(self.phase, Phase::Published | Phase::Suspended);
        if retain {
            self.generation = self.generation.wrapping_add(1);
            self.phase = Phase::Staged;
        } else {
            self.stage(SCREEN);
        }
        self.surface = Surface::Shelf;
        &mut self.targets
    }

    /// Only an uninterrupted page turn can reuse the previous page's zones.
    /// Opening a book, closing an overlay and rotating all stage fresh targets.
    pub fn stage_page(&mut self, screen: Screen, orientation: Orientation) -> Option<&mut Targets> {
        if self.phase == Phase::Turning && self.orientation == orientation && self.targets.screen() == screen {
            return None;
        }
        self.stage(screen);
        self.surface = Surface::Page;
        Some(&mut self.targets)
    }

    /// A second epoch change rejects contacts captured while a refresh blocked.
    /// Transient paints publish no targets.
    pub fn completed(&mut self, orientation: Orientation) {
        if self.phase == Phase::Turning && self.orientation == orientation {
            self.phase = Phase::Published;
            return;
        }
        let staged = self.phase == Phase::Staged;
        let surface = self.surface;
        self.invalidate();
        self.orientation = orientation;
        if staged && !self.targets.overflowed() && !self.targets.as_slice().is_empty() {
            self.targets.retag(self.generation);
            self.phase = Phase::Published;
            self.surface = surface;
        }
    }

    pub fn suspend_for(&mut self, action: Action) {
        if self.surface == Surface::Page && matches!(action, Action::Next | Action::Previous) {
            self.hold();
        } else {
            self.suspend();
        }
    }

    /// Keep the published targets through a repaint that draws the same ones
    /// (a page turn, a typed key), so contacts aimed at them stay live. A later
    /// `suspend` or `stage` still retires them.
    pub fn hold(&mut self) {
        if self.phase == Phase::Published {
            self.phase = Phase::Turning;
        } else {
            self.suspend();
        }
    }

    pub fn suspend(&mut self) {
        self.pending = None;
        if self.phase == Phase::Turning { self.invalidate(); }
        if self.phase == Phase::Published {
            self.generation = self.generation.wrapping_add(1);
            self.phase = Phase::Suspended;
        }
    }

    /// A no-op action or paint may keep the last completed frame.
    pub fn resume(&mut self) {
        if self.phase == Phase::Turning {
            self.phase = Phase::Published;
        } else if self.phase == Phase::Suspended {
            self.phase = Phase::Staged;
            self.completed(self.orientation);
        }
    }

    pub fn turning(&self) -> bool { self.phase == Phase::Turning }

    /// Drain the producer's existing queue at the end of the blocking refresh.
    /// Coalesce turns, give Home priority and never replay a menu tap.
    pub fn collect_turn(&mut self, mut receive: impl FnMut() -> Option<PanelEvent>,
        page_start: impl Fn(Point) -> bool,
    ) {
        if !self.turning() { return; }
        while let Some(event) = receive() {
            match self.gesture(event, &page_start) {
                Some(PanelAction::Home) => self.pending = Some(PanelAction::Home),
                Some(action @ PanelAction::Tap(ResolvedTap { action: Action::Next | Action::Previous, .. })) => {
                    self.pending.get_or_insert(action);
                }
                _ => {}
            }
        }
    }

    pub fn has_pending(&self) -> bool { self.pending.is_some() }

    pub fn take_pending(&mut self) -> Option<PanelAction> {
        if self.phase == Phase::Published { self.pending.take() } else { None }
    }

    pub fn take(&mut self, mut receive: impl FnMut() -> Option<PanelEvent>) -> Option<PanelAction> {
        // Rejected contacts still need to consume their lift.
        while let Some(event) = receive() {
            if let Some(action) = self.resolve(event) { return Some(action); }
        }
        None
    }

    pub fn resolve(&mut self, event: PanelEvent) -> Option<PanelAction> {
        self.gesture(event, |_| true)
    }

    fn gesture(&mut self, event: PanelEvent, page_start: impl Fn(Point) -> bool) -> Option<PanelAction> {
        let interactive = matches!(self.phase, Phase::Published | Phase::Turning);
        match event {
            PanelEvent::Cancel => {
                self.tracker = TouchTracker::new(TouchThresholds::default());
                None
            }
            PanelEvent::Touch(sample) => {
                let active = if interactive { self.generation } else { sample.generation.wrapping_add(1) };
                let action = match self.tracker.sample_if(sample, active, page_start) {
                    TouchOutcome::Tap(point) => {
                        return resolve(point, &self.targets, sample.generation, 0).map(PanelAction::Tap);
                    }
                    // Pages turn, and so do Books' shelves; menus keep swipes inert.
                    TouchOutcome::Swipe(Direction::Left) if self.surface != Surface::Other => Action::Next,
                    TouchOutcome::Swipe(Direction::Right) | TouchOutcome::LeftEdgeBack
                        if self.surface != Surface::Other => Action::Previous,
                    _ => return None,
                };
                Some(PanelAction::Tap(ResolvedTap { action, index: None }))
            }
            PanelEvent::HomeKey { generation, .. } if generation == self.generation
                && (interactive || self.phase == Phase::Suspended) => Some(PanelAction::Home),
            PanelEvent::HomeKey { .. } => None,
        }
    }
}

/// Apply an indexed selection before yielding the single action to dispatch.
/// A stale or inapplicable index cannot fall through to the previous selection.
pub fn action_with_selection(tap: ResolvedTap, select: impl FnOnce(u8) -> bool) -> Option<Action> {
    match tap.index {
        Some(index) if tap.action == Action::Activate && select(index) => Some(Action::Activate),
        Some(_) => None,
        None => Some(tap.action),
    }
}

#[cfg(test)]
#[path = "touch_dispatch_tests.rs"]
mod tests;
