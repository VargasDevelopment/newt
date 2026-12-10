// SPDX-License-Identifier: MIT
//! Capture epochs and targets for the last completed interactive paint.
use newt_core::{app::Action, frame::{INPUT_CAPS, SCREEN, Screen}, hit_target::HitTargets, preferences::Orientation};
use crate::{ResolvedTap, resolve, touch::{PanelEvent, TouchFrame, TouchOutcome,
    TouchThresholds, TouchTracker}};

pub type Targets = HitTargets<16>;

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
    /// If there is none, the caller must request a full composition.
    pub fn stage_shelf(&mut self) -> (&mut Targets, u32, bool) {
        let retain = self.shelf && matches!(self.phase, Phase::Published | Phase::Suspended);
        if retain {
            self.generation = self.generation.wrapping_add(1);
            self.phase = Phase::Staged;
        } else {
            self.stage(SCREEN);
        }
        self.shelf = true;
        (&mut self.targets, self.generation, retain)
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

    pub fn take(&mut self, mut receive: impl FnMut() -> Option<PanelEvent>) -> Option<ResolvedTap> {
        // Rejected contacts still need to consume their lift.
        while let Some(event) = receive() {
            if let Some(tap) = self.resolve(event) { return Some(tap); }
        }
        None
    }

    pub fn resolve(&mut self, event: PanelEvent) -> Option<ResolvedTap> {
        match event {
            PanelEvent::Touch(sample) => {
                // Consume lifts even in invalid frames, but never start a contact there.
                let active = if self.phase == Phase::Published { self.generation } else { sample.generation.wrapping_add(1) };
                let TouchOutcome::Tap(point) = self.tracker.sample(sample, active) else {
                    return None;
                };
                // Painted rectangles are exact: Back stops at the card edge,
                // and Books captions outside cover rectangles are inert.
                resolve(point, &self.targets, sample.generation, 0)
            }
            PanelEvent::HomeKey { generation } if self.phase == Phase::Published && generation == self.generation =>
                Some(ResolvedTap { action: Action::Back, index: None }),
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
