// SPDX-License-Identifier: MIT
//! Capture epochs and targets for the last completed interactive paint.
use newt_core::{app::Action, frame::{INPUT_CAPS, InteractionModality, RuntimeModality, SCREEN, Screen}, hit_target::HitTargets, preferences::Orientation};
use crate::{ResolvedTap, resolve, touch::{PanelEvent, TouchFrame, TouchOutcome,
    TouchThresholds, TouchTracker}};

pub type Targets = HitTargets<16>;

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

    /// Report a visual change so the dispatcher can coalesce it with its ordinary paint.
    #[inline(always)]
    pub fn observe(&mut self, source: InteractionModality, action: Action, reading_page: bool) -> bool {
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
    /// A Home-key hold. The runtime returns Home through `HomeReturn`.
    Home,
}

/// Back presses one Home-key hold may send, the first included. The deepest
/// chain today is three; the margin covers a page added later.
const HOME_BACKS: u8 = 8;

/// A Home-key hold returns Home through ordinary Back presses, so each screen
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
    shelf: bool,
    orientation: Orientation,
    tracker: TouchTracker,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase { Invalid, Published, Suspended, Staged }

impl Default for TouchDispatch {
    fn default() -> Self {
        Self {
            targets: Targets::new(SCREEN),
            generation: 0,
            phase: Phase::Invalid,
            shelf: false,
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
        self.shelf = false;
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
        let retain = self.shelf && self.orientation == Orientation::Portrait
            && matches!(self.phase, Phase::Published | Phase::Suspended);
        if retain {
            self.generation = self.generation.wrapping_add(1);
            self.phase = Phase::Staged;
        } else {
            self.stage(SCREEN);
        }
        self.shelf = true;
        &mut self.targets
    }

    /// A second epoch change rejects contacts captured while a refresh blocked.
    /// Transient paints publish no targets.
    pub fn completed(&mut self, orientation: Orientation) {
        let staged = self.phase == Phase::Staged;
        let shelf = self.shelf;
        self.invalidate();
        self.orientation = orientation;
        if staged && !self.targets.overflowed() && !self.targets.as_slice().is_empty() {
            self.targets.retag(self.generation);
            self.phase = Phase::Published;
            self.shelf = shelf;
        }
    }

    pub fn suspend(&mut self) {
        if self.phase == Phase::Published {
            self.generation = self.generation.wrapping_add(1);
            self.phase = Phase::Suspended;
        }
    }

    /// A no-op action or paint may keep the last completed frame.
    pub fn resume(&mut self) {
        if self.phase == Phase::Suspended {
            self.phase = Phase::Staged;
            self.completed(self.orientation);
        }
    }

    pub fn take(&mut self, mut receive: impl FnMut() -> Option<PanelEvent>) -> Option<PanelAction> {
        // Rejected contacts still need to consume their lift.
        while let Some(event) = receive() {
            if let Some(action) = self.resolve(event) { return Some(action); }
        }
        None
    }

    pub fn resolve(&mut self, event: PanelEvent) -> Option<PanelAction> {
        match event {
            PanelEvent::Cancel => {
                self.tracker = TouchTracker::new(TouchThresholds::default());
                None
            }
            PanelEvent::Touch(sample) => {
                // Consume lifts even in invalid frames, but never start a contact there.
                let active = if self.phase == Phase::Published { self.generation } else { sample.generation.wrapping_add(1) };
                let TouchOutcome::Tap(point) = self.tracker.sample(sample, active) else {
                    return None;
                };
                // Painted rectangles are exact: Back stops at the card edge,
                // and Books captions outside cover rectangles are inert.
                resolve(point, &self.targets, sample.generation, 0).map(PanelAction::Tap)
            }
            PanelEvent::HomeKey { hold, generation } if self.phase == Phase::Published && generation == self.generation =>
                Some(if hold { PanelAction::Home } else { PanelAction::Tap(ResolvedTap { action: Action::Back, index: None }) }),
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
