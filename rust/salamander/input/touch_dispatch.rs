// SPDX-License-Identifier: MIT
//! Capture epochs and targets for the last completed interactive paint.
use newt_core::{app::Action, frame::{INPUT_CAPS, InteractionModality, LayoutRect, RuntimeModality, SCREEN, Screen}, hit_target::{HitTargets, Point}, preferences::Orientation};
use crate::{ResolvedTap, resolve, touch::{ArmedFrame, Direction, PanelEvent, TouchFrame, TouchOutcome,
    TouchThresholds, TouchTracker}};

/// Room for the densest page: the Wi-Fi password keyboard's 41 keys and Back.
/// A page with more targets publishes none, so pages assert they fit.
pub const TARGETS: usize = 42;
pub type Targets = HitTargets<TARGETS>;

/// Only admitted input can change presentation. A failed panel boot pins focus; a failed later upload shows it on the first navigation key.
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
    #[cfg(all(feature = "dev-usb", feature = "touch-ui"))]
    pub fn interactive_generation(&self) -> Option<u32> {
        let touch = self.0.first()?;
        (touch.phase == Phase::Published && !touch.has_pending()).then_some(touch.generation)
    }

    #[inline(always)]
    pub fn get(&mut self) -> Option<&mut TouchDispatch> { self.0.first_mut() }
}

pub struct TouchDispatch {
    targets: Targets,
    /// Pre-repaint targets retained across a partial-layout held repaint so
    /// contacts from `preserved_generation` resolve only on unchanged targets.
    prior: Targets,
    generation: u32,
    preserved_generation: Option<u32>,
    phase: Phase,
    surface: Surface,
    pending: Option<PanelAction>,
    orientation: Orientation,
    tracker: TouchTracker,
}

/// A press holds the published frame (`Held`); its repaint restages the targets
/// under the same generation (`Restaged`). If the repaint redraws the exact
/// same target list, the generation stays live. Otherwise `arm` pre-publishes
/// the next generation from visibility time (`Armed`), keeping any partial
/// `preserved_generation` for pre-visibility contacts on unchanged targets, and
/// `completed` confirms that generation once the refresh returns OK.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase { Invalid, Published, Suspended, Staged, Held, Restaged, Armed(ArmedFrame) }

#[derive(Clone, Copy, PartialEq, Eq)]
enum Surface { Other, Shelf, Page }

impl Default for TouchDispatch {
    fn default() -> Self {
        Self {
            targets: Targets::new(SCREEN),
            prior: Targets::new(SCREEN),
            generation: 0,
            preserved_generation: None,
            phase: Phase::Invalid,
            surface: Surface::Other,
            pending: None,
            orientation: Orientation::Portrait,
            tracker: TouchTracker::new(TouchThresholds::default()),
        }
    }
}

impl TouchDispatch {
    #[cfg(any(feature = "a4", test))]
    pub fn accepts(&self, generation: u32) -> bool {
        self.phase == Phase::Published
            && (generation == self.generation || self.preserved_generation == Some(generation))
    }

    pub fn capture_frame(&self) -> TouchFrame {
        TouchFrame {
            generation: self.generation,
            orientation: self.orientation,
            preserved_generation: self.preserved_generation,
            armed: match self.phase {
                Phase::Armed(armed) => Some(armed),
                _ => None,
            },
        }
    }

    pub fn publishes_back(&self) -> bool {
        self.phase == Phase::Published && self.targets.as_slice().iter().any(|target| target.action == Action::Back)
    }

    /// Retire the current epoch before a transition or transient paint.
    pub fn invalidate(&mut self) {
        let base = match self.phase {
            Phase::Armed(armed) => armed.generation,
            _ => self.generation,
        };
        self.generation = base.wrapping_add(1);
        self.preserved_generation = None;
        self.phase = Phase::Invalid;
        self.surface = Surface::Other;
        self.pending = None;
    }

    /// Arm a staged or changed restaged frame at refresh kickoff so contacts
    /// starting at or after `from_ms` capture under its generation `S` and
    /// `orientation`. Same-layout held repaints already keep their live
    /// generation and stay in `Restaged`. Returns true when capture state changed.
    pub fn arm(&mut self, orientation: Orientation, from_ms: u32) -> bool {
        if matches!(self.phase, Phase::Armed(_)) {
            self.disarm();
        }
        if self.repainting() && self.orientation == orientation && !self.targets.as_slice().is_empty() {
            return false;
        }
        if !matches!(self.phase, Phase::Staged | Phase::Restaged)
            || self.targets.overflowed()
            || self.targets.as_slice().is_empty()
        {
            return false;
        }
        self.preserved_generation = self.partial_preserved(orientation);
        let generation = self.generation.wrapping_add(1);
        self.targets.retag(generation);
        self.phase = Phase::Armed(ArmedFrame { generation, orientation, from_ms });
        true
    }

    /// Retire an armed generation after a recoverable failed pass while
    /// keeping the staged targets for a fallback refresh.
    pub fn disarm(&mut self) -> bool {
        let Phase::Armed(armed) = self.phase else { return false; };
        self.generation = armed.generation.wrapping_add(1);
        self.preserved_generation = None;
        self.phase = Phase::Staged;
        true
    }

    fn partial_preserved(&self, orientation: Orientation) -> Option<u32> {
        let partial = self.phase == Phase::Restaged
            && self.surface == Surface::Other
            && self.orientation == orientation
            && !self.prior.overflowed()
            && !self.prior.as_slice().is_empty()
            && self.targets.screen() == self.prior.screen();
        if partial && has_shared_target(&self.prior, &self.targets) {
            Some(self.generation)
        } else {
            None
        }
    }

    /// Record the next frame's targets. A held frame keeps its generation
    /// while `completed` checks whether the repaint drew the same targets.
    pub fn stage(&mut self, screen: Screen) -> &mut Targets {
        self.stage_on(screen, Surface::Other)
    }

    // A reading page and its "Book unavailable" stand-in draw the same
    // rectangles, so a held repaint that changes surface retires at once.
    fn stage_on(&mut self, screen: Screen, surface: Surface) -> &mut Targets {
        if self.phase == Phase::Held && self.surface == surface {
            if surface == Surface::Other {
                self.prior.copy_from(&self.targets);
            }
            self.preserved_generation = None;
            self.targets.restage(screen);
            self.phase = Phase::Restaged;
        } else {
            self.invalidate();
            self.targets.clear(screen, self.generation);
            self.phase = Phase::Staged;
        }
        self.surface = surface;
        &mut self.targets
    }

    /// A Books focus repaint retains only a previously published target list.
    /// An empty list forces a full paint. Keep the published list's generation
    /// distinct from the blocking contact epoch until completed() retags it.
    /// A held shelf restages like any page. A shelf turn keeps the tiles but
    /// changes their books: Books has no page key, so its presses release the
    /// hold first.
    pub fn stage_shelf(&mut self) -> &mut Targets {
        if self.phase == Phase::Held { return self.stage_on(SCREEN, Surface::Shelf); }
        let retain = self.surface == Surface::Shelf && self.orientation == Orientation::Portrait
            && matches!(self.phase, Phase::Published | Phase::Suspended);
        if retain {
            self.generation = self.generation.wrapping_add(1);
            self.preserved_generation = None;
            self.phase = Phase::Staged;
        } else {
            self.stage(SCREEN);
        }
        self.surface = Surface::Shelf;
        &mut self.targets
    }

    /// Reading pages swipe and coalesce turns (see `collect_turn`).
    pub fn stage_page(&mut self, screen: Screen) -> &mut Targets {
        self.stage_on(screen, Surface::Page)
    }

    /// Publish what the completed paint staged. An armed paint confirms its
    /// pre-published generation `S` without bumping it. A held repaint that
    /// drew exactly the same targets in the same orientation keeps its
    /// generation, so contacts made during its refresh still land. A held
    /// `Surface::Other` repaint with partial target changes preserves the
    /// immediately preceding generation solely for taps on semantically
    /// identical, unoccluded targets. Transient paints publish no targets.
    pub fn completed(&mut self, orientation: Orientation) {
        if let Phase::Armed(armed) = self.phase {
            if armed.orientation == orientation {
                self.generation = armed.generation;
                self.orientation = armed.orientation;
                self.phase = Phase::Published;
                self.pending = None;
                return;
            }
            self.generation = armed.generation;
            self.phase = Phase::Staged;
        }
        if self.repainting() && self.orientation == orientation && !self.targets.as_slice().is_empty() {
            self.preserved_generation = None;
            self.phase = Phase::Published;
            return;
        }
        let preserved = self.partial_preserved(orientation);
        let staged = matches!(self.phase, Phase::Staged | Phase::Restaged);
        let surface = self.surface;
        self.invalidate();
        self.orientation = orientation;
        if staged && !self.targets.overflowed() && !self.targets.as_slice().is_empty() {
            self.targets.retag(self.generation);
            self.phase = Phase::Published;
            self.surface = surface;
            self.preserved_generation = preserved;
        }
    }

    /// Keep the published targets live through the press's repaint. `suspend`
    /// or `invalidate` retires them; a repaint with different targets advances
    /// the generation and preserves only semantically identical targets.
    pub fn hold(&mut self) {
        if matches!(self.phase, Phase::Published | Phase::Held) { self.phase = Phase::Held; } else { self.suspend(); }
    }

    pub fn suspend(&mut self) {
        self.pending = None;
        self.preserved_generation = None;
        match self.phase {
            Phase::Published | Phase::Held => {
                self.generation = self.generation.wrapping_add(1);
                self.phase = Phase::Suspended;
            }
            Phase::Restaged | Phase::Armed(_) => self.invalidate(),
            Phase::Invalid | Phase::Suspended | Phase::Staged => {}
        }
    }

    /// A no-op action or paint may keep the last completed frame. A repaint
    /// that staged or armed but never completed leaves the panel unknown, so it retires.
    pub fn resume(&mut self) {
        match self.phase {
            Phase::Held => self.phase = Phase::Published,
            Phase::Restaged | Phase::Armed(_) => self.invalidate(),
            Phase::Suspended => {
                self.phase = Phase::Staged;
                self.completed(self.orientation);
            }
            Phase::Invalid | Phase::Published | Phase::Staged => {}
        }
    }

    /// Between a press and the end of its repaint: no further tap dispatches.
    pub fn held(&self) -> bool { matches!(self.phase, Phase::Held | Phase::Restaged) }

    /// Queued contacts must wait in the transport while a frame is held or armed.
    pub fn deferring(&self) -> bool { matches!(self.phase, Phase::Held | Phase::Restaged | Phase::Armed(_)) }

    fn repainting(&self) -> bool { self.phase == Phase::Restaged && self.targets.repeats() }

    /// Drain the producer's existing queue at the end of a page turn's
    /// blocking refresh. Coalesce turns, give Home priority, and keep a menu
    /// tap when no turn is pending.
    pub fn collect_turn(&mut self, mut receive: impl FnMut() -> Option<PanelEvent>,
        page_start: impl Fn(Point) -> bool,
    ) {
        if !self.turning() { return; }
        while let Some(event) = receive() {
            match self.gesture(event, &page_start) {
                Some(PanelAction::Home) => self.pending = Some(PanelAction::Home),
                Some(action @ PanelAction::Tap(ResolvedTap { action: Action::Next | Action::Previous | Action::Activate, .. })) => {
                    self.pending.get_or_insert(action);
                }
                _ => {}
            }
        }
    }

    /// A reading page repainting the same page targets.
    pub fn turning(&self) -> bool { self.surface == Surface::Page && self.repainting() }

    pub fn has_pending(&self) -> bool { self.pending.is_some() }

    pub fn take_pending(&mut self) -> Option<PanelAction> {
        if self.phase == Phase::Published { self.pending.take() } else { None }
    }

    /// The next action, if the frame is not held or armed: a held or armed
    /// frame's contacts wait in the queue for its repaint to finish.
    pub fn take(&mut self, mut receive: impl FnMut() -> Option<PanelEvent>) -> Option<PanelAction> {
        if self.deferring() { return None; }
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
        // A held frame's targets are being replaced; only a page turn reads them.
        let interactive = self.phase == Phase::Published || self.turning();
        match event {
            PanelEvent::Cancel => {
                self.tracker = TouchTracker::new(TouchThresholds::default());
                None
            }
            PanelEvent::Touch(sample) => {
                let preserved = self.phase == Phase::Published
                    && self.preserved_generation == Some(sample.generation);
                let active = if interactive && (sample.generation == self.generation || preserved) {
                    sample.generation
                } else {
                    sample.generation.wrapping_add(1)
                };
                let gesture = self.tracker.sample_if(sample, active, page_start, self.surface == Surface::Shelf);
                let action = match gesture {
                    TouchOutcome::Tap(point) | TouchOutcome::Hold(point) => {
                        let mut tap = if preserved {
                            resolve_preserved(point, &self.prior, &self.targets, sample.generation)
                        } else {
                            resolve(point, &self.targets, sample.generation, 0)
                        }?;
                        if matches!(gesture, TouchOutcome::Hold(_)) {
                            tap.index?;
                            tap.action = Action::BookDetails;
                        }
                        return Some(PanelAction::Tap(tap));
                    }
                    // Pages turn, and so do Books' shelves; menus keep swipes inert.
                    TouchOutcome::Swipe(Direction::Left)
                        if !preserved && self.surface != Surface::Other => Action::Next,
                    TouchOutcome::Swipe(Direction::Right) | TouchOutcome::LeftEdgeBack
                        if !preserved && self.surface != Surface::Other => Action::Previous,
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
        Some(index) if matches!(tap.action, Action::Activate | Action::BookDetails) && select(index) => Some(tap.action),
        Some(_) => None,
        None => Some(tap.action),
    }
}

fn rect_contains(rect: LayoutRect, x: u16, y: u16) -> bool {
    rect.left <= x && x < rect.right && rect.top <= y && y < rect.bottom
}

fn has_shared_target(prior: &Targets, current: &Targets) -> bool {
    current.as_slice().iter().any(|target| prior.as_slice().contains(target))
}

/// Resolve a tap from the immediately preceding held generation only when the
/// ordered set of targets covering `point` is non-empty and identical (rect,
/// action, index, scope, and z-order) in both the pre-repaint and new frames.
fn resolve_preserved(
    point: Point,
    prior: &Targets,
    current: &Targets,
    expected_generation: u32,
) -> Option<ResolvedTap> {
    if prior.generation() != expected_generation || prior.overflowed() || current.overflowed()
        || prior.screen() != current.screen()
    {
        return None;
    }
    let (x, y) = (u16::try_from(point.x).ok()?, u16::try_from(point.y).ok()?);
    let screen = current.screen();
    if x >= screen.width || y >= screen.height {
        return None;
    }
    let mut old_hits = prior.as_slice().iter().filter(|t| rect_contains(t.rect, x, y));
    let mut new_hits = current.as_slice().iter().filter(|t| rect_contains(t.rect, x, y));
    let mut any = false;
    loop {
        match (old_hits.next(), new_hits.next()) {
            (Some(a), Some(b)) if a == b => any = true,
            (None, None) => break,
            _ => return None,
        }
    }
    if !any { return None; }
    resolve(point, current, current.generation(), 0)
}

#[cfg(test)]
#[path = "touch_dispatch_tests.rs"]
mod tests;
