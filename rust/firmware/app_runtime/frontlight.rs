// SPDX-License-Identifier: MIT
//! A4 frontlight drawer, over the boot task's durable frontlight runtime.
#[path = "frontlight/paint.rs"]
mod paint;

use crate::{app_image::{Application, Events, Home}, nvs::NvsBlobBackend};
use newt_core::{
    app::{self, Action, DevicePage, Screen, SettingsRow},
    durable::Commit,
    frame::{Frame, SCREEN},
    frontlight::{Capability, Frontlight, Runtime},
    hit_target::Point,
    preferences::Orientation,
};
use newt_input_policy::{touch::{PanelEvent, TouchThresholds}, touch_dispatch::PanelAction};
use newt_ui_canvas::HomePlane;

// In landscape either edge can have the A4's 40 px home-button corners.
const LANDSCAPE_INSET: i32 = 40;
const SWIPE_BAND: i16 = 64;
const PULL_DISTANCE: i32 = 44;
const ROW: i32 = 64;
const STATUS: i32 = 84;
const FOOT: i32 = 20;

#[derive(Clone, Copy)]
enum Level { Brightness, Warmth }

#[derive(Clone, Copy)]
struct Rect { x: i32, y: i32, w: i32, h: i32 }

impl Rect {
    const fn new(x: i32, y: i32, w: i32, h: i32) -> Self { Self { x, y, w, h } }

    fn contains(self, point: Point) -> bool {
        let (x, y) = (i32::from(point.x), i32::from(point.y));
        (self.x..self.x + self.w).contains(&x) && (self.y..self.y + self.h).contains(&y)
    }
}

struct Layout { width: i32, height: i32, top: i32, inset: i32, dual: bool }

impl Layout {
    fn new(orientation: Orientation, dual: bool) -> Self {
        let screen = orientation.screen(SCREEN);
        Self {
            width: i32::from(screen.width), height: i32::from(screen.height),
            top: i32::from(screen.safe.top),
            inset: if orientation.is_landscape() { LANDSCAPE_INSET } else { i32::from(screen.safe.left) },
            dual,
        }
    }

    fn left(&self) -> i32 { self.inset + 24 }
    fn right(&self) -> i32 { self.width - self.left() }
    fn status_top(&self) -> i32 { self.top + ROW * (2 + i32::from(self.dual)) }
    fn sheet(&self, retry: bool) -> Rect {
        Rect::new(self.inset, self.top, self.width - 2 * self.inset, self.status_top() - self.top + FOOT + STATUS * i32::from(retry))
    }
    fn grabber(&self) -> Rect { Rect::new(self.width / 2 - 80, 0, 160, 48) }
    fn toggle(&self) -> Rect { Rect::new(self.left() - 8, self.top, 222, ROW) }
    fn close(&self) -> Rect { Rect::new(self.right() - 52, 0, 76, self.top + ROW) }
    fn rail(&self, level: Level) -> Rect {
        let y = self.top + ROW * match level { Level::Brightness => 1, Level::Warmth => 2 };
        let x = self.left() + 52;
        Rect::new(x, y, self.right() - 88 - x, ROW)
    }
    fn slider(&self, level: Level) -> Rect {
        let rail = self.rail(level);
        Rect::new(rail.x - 12, rail.y, rail.w + 24, rail.h)
    }
    fn retry(&self) -> Rect { Rect::new(self.right() - 128, self.status_top() + 10, 136, ROW) }
    /// Covers both `retry()` and the extra height added by `sheet(true)`.
    fn retry_band(&self) -> Rect {
        let sheet = self.sheet(true);
        Rect::new(sheet.x, self.status_top(), sheet.w, sheet.y + sheet.h - self.status_top())
    }
}

enum Contact {
    Tap { start: Point, last: Point, moved: bool },
    Slider { start: Point, level: Level, draft: Frontlight },
    Dismiss,
    /// Contact the drawer takes no part in (below the closed swipe band, or
    /// started in a changed retry band before the new frame completed).
    Inert,
}

pub(super) enum Input { Pass, Consume, Repaint }

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Controls { sliders: bool, retry: bool }

/// Control-availability changes completed by an open-drawer repaint. Contacts
/// started at or before `until_ms` see only controls that were already live,
/// while unchanged drawer controls keep the live touch generation.
#[derive(Clone, Copy)]
struct Pending {
    sliders_live: bool,
    retry_changed: bool,
    until_ms: u32,
}

fn after_ms(now: u32, since: u32) -> bool {
    let delta = now.wrapping_sub(since);
    delta != 0 && delta < 0x8000_0000
}

pub(crate) struct Drawer {
    dual: bool,
    saved: Frontlight,
    retry: Option<Frontlight>,
    open: bool,
    contact: Option<Contact>,
    pending: Option<Pending>,
}

impl Drawer {
    pub(super) fn from_runtime(runtime: &Runtime) -> Option<Self> {
        let capability = runtime.capability();
        (capability != Capability::None).then(|| Self {
            dual: capability == Capability::DualBankWarmth,
            saved: runtime.saved(),
            retry: None,
            open: false,
            contact: None,
            pending: None,
        })
    }

    pub(super) fn open(&mut self) { self.open = true; }

    pub(crate) fn is_open(&self) -> bool { self.open }

    /// Where the open drawer's taps land: on live sliders or not, with or
    /// without its retry row. The rest of the sheet never moves.
    pub(super) fn controls(&self) -> Option<Controls> {
        self.open.then_some(Controls { sliders: self.saved.enabled(), retry: self.retry.is_some() })
    }

    /// Record control-availability changes completed at `now`. Merging into a
    /// live `Pending` stays exact because `input()` clears it on any sample
    /// after `until_ms`, so a live `Pending` can only come from a back-to-back
    /// repaint triggered while the prior frame's contacts were still in flight.
    pub(super) fn note_painted(&mut self, before: Controls, now: u32) {
        let Some(after) = self.controls() else { return; };
        let carried = self.pending.unwrap_or(Pending { sliders_live: true, retry_changed: false, until_ms: now });
        let next = Pending {
            sliders_live: carried.sliders_live && before.sliders,
            retry_changed: carried.retry_changed || before.retry != after.retry,
            until_ms: now,
        };
        self.pending = (next.retry_changed || (after.sliders && !next.sliders_live)).then_some(next);
    }

    pub(super) fn touching(&self) -> bool {
        !matches!(self.contact, None | Some(Contact::Inert))
    }

    pub(super) fn close(&mut self, home: &mut Home<'_>) -> bool {
        self.cancel_contact(home);
        self.pending = None;
        core::mem::replace(&mut self.open, false)
    }

    fn cancel_contact(&mut self, home: &mut Home<'_>) {
        if matches!(self.contact.take(), Some(Contact::Slider { .. })) {
            home.light.cancel(&mut home.bus.board);
        }
    }

    fn save(&mut self, home: &mut Home<'_>, choice: Frontlight) {
        let result = home.light.commit(&mut NvsBlobBackend::new(&mut home.nvs), choice, &mut home.bus.board);
        self.saved = home.light.saved();
        self.retry = (result == Commit::Unconfirmed).then_some(choice);
    }

    pub(super) fn input(&mut self, home: &mut Home<'_>, event: PanelEvent, orientation: Orientation) -> Input {
        let layout = Layout::new(orientation, self.dual);
        let PanelEvent::Touch(sample) = event else {
            if event == PanelEvent::Cancel { self.cancel_contact(home); }
            return Input::Pass;
        };
        self.pending = self.pending.filter(|p| !after_ms(sample.at_ms, p.until_ms));
        let fallback = if self.open { Input::Consume } else { Input::Pass };
        if let Some(point) = sample.point {
            if self.contact.is_none() && ((!self.open && point.y >= SWIPE_BAND)
                || (self.open && self.pending.is_some_and(|p| p.retry_changed)
                    && layout.retry_band().contains(point)))
            {
                self.contact = Some(Contact::Inert);
                return fallback;
            }
            let level = match self.contact {
                Some(Contact::Dismiss | Contact::Inert) => return fallback,
                Some(Contact::Slider { start, level, .. }) => {
                    let dx = i32::from(point.x) - i32::from(start.x);
                    let up = i32::from(start.y) - i32::from(point.y);
                    if up >= i32::from(TouchThresholds::default().swipe_distance) && up > dx.abs() {
                        self.cancel_contact(home);
                        self.contact = Some(Contact::Dismiss);
                        return fallback;
                    }
                    Some((start, level))
                }
                None if self.open && self.saved.enabled()
                    && self.pending.is_none_or(|p| p.sliders_live) => {
                    [Level::Brightness, Level::Warmth].into_iter().find(|&level| {
                        (self.dual || matches!(level, Level::Brightness)) && layout.slider(level).contains(point)
                    }).map(|level| (point, level))
                }
                _ => None,
            };
            if let Some((start, level)) = level {
                let rail = layout.rail(level);
                let x = (i32::from(point.x) - rail.x).clamp(0, rail.w);
                let value = ((x * 100 + rail.w / 2) / rail.w) as u8;
                let (brightness, warmth) = match level {
                    Level::Brightness => (value, self.saved.warmth()),
                    Level::Warmth => (self.saved.brightness(), value),
                };
                let draft = Frontlight::new(true, brightness, warmth);
                home.light.preview(draft, sample.at_ms, &mut home.bus.board);
                self.contact = Some(Contact::Slider { start, level, draft });
            } else if let Some(Contact::Tap { start, last, moved, .. }) = &mut self.contact {
                *last = point;
                let dx = (i32::from(point.x) - i32::from(start.x)).abs();
                let dy = (i32::from(point.y) - i32::from(start.y)).abs();
                *moved |= dx.max(dy) > i32::from(TouchThresholds::default().tap_slop);
            } else {
                self.contact = Some(Contact::Tap { start: point, last: point, moved: false });
            }
            return fallback;
        }

        match self.contact.take() {
            Some(Contact::Slider { draft, .. }) => self.save(home, draft),
            Some(Contact::Dismiss) => { self.close(home); }
            Some(Contact::Tap { start, last, moved }) => {
                let thresholds = TouchThresholds::default();
                let dx = i32::from(last.x) - i32::from(start.x);
                let dy = i32::from(last.y) - i32::from(start.y);
                let tap = !moved;
                if !self.open {
                    if (tap && layout.grabber().contains(start)) || (dy >= PULL_DISTANCE && dy > dx.abs()) {
                        self.open();
                    } else { return Input::Pass; }
                } else if -dy >= i32::from(thresholds.swipe_distance) && -dy > dx.abs() {
                    self.close(home);
                } else if !tap {
                    return fallback;
                } else if layout.toggle().contains(start) {
                    self.save(home, Frontlight::new(!self.saved.enabled(), self.saved.brightness(), self.saved.warmth()));
                } else if let Some(choice) = self.retry.filter(|_| layout.retry().contains(start)) {
                    self.save(home, choice);
                } else if layout.close().contains(start) || !layout.sheet(self.retry.is_some()).contains(start) {
                    self.close(home);
                } else {
                    return fallback;
                }
            }
            Some(Contact::Inert) | None => return fallback,
        }
        Input::Repaint
    }

    pub(crate) fn compose(&self, frame: &mut Frame, orientation: Orientation) {
        self.paint(frame, Layout::new(orientation, self.dual), HomePlane::Monochrome);
    }

    pub(super) fn compose_home(&self, frame: &mut Frame, plane: HomePlane) {
        self.paint(frame, Layout::new(Orientation::Portrait, self.dual), plane);
    }
}

/// The welcome First Breath plays over: first-run Quick Start's first step
/// (never a journey begun from Settings, even one a card carries to a new
/// device), not interrupted by a computer setup.
pub(super) fn welcome_showing(ui: &Application<'_>) -> bool {
    ui.app.screen == Screen::QuickStart && ui.quick_start.step == newt_core::quick_start::Step::Welcome
        && !ui.quick_start.from_settings && ui.visit.setup_phase() == crate::computer_setup::Phase::Idle
}

impl Application<'_> {
    #[cfg(feature = "hub")]
    pub(crate) fn set_hub_prompt(&mut self, home: &mut Home<'_>, active: bool) {
        self.displayed.hub_prompt = active;
        if active && let Some(drawer) = &mut self.displayed.frontlight {
            drawer.close(home);
        }
    }

    pub(crate) fn frontlight_allowed(&self) -> bool {
        // A drawer gesture must never intercept a Sync decision or a reading-position offer.
        #[cfg(feature = "hub")]
        match self.app.screen {
            Screen::EpubReading if self.displayed.hub_prompt => return false,
            Screen::Device if app::device_page(&self.app) == DevicePage::Sync => return false,
            _ => {}
        }
        self.app.frontlight && self.visit.setup_phase() == crate::computer_setup::Phase::Idle && match self.app.screen {
            Screen::Home | Screen::Reading | Screen::EpubReading | Screen::Stats => true,
            Screen::Library => !self.library.loading && self.library.add_books_page.is_none(),
            Screen::TinyApp => self.prompt.page().is_none(),
            Screen::Device => !self.app.zone_list_open,
            _ => false,
        }
    }

    pub(crate) fn collect_page_turn(&mut self, events: &mut Events<'_, '_>) {
        let orientation = self.displayed.orientation();
        let Some(touch) = self.displayed.touch.get() else { return; };
        if !touch.turning() { return; }
        // The grabber overlaps the top of the forward zone. Its tap must
        // never turn a page, even when the drawer cannot open mid-refresh.
        let grabber = self.displayed.frontlight.as_mut().map(|drawer| {
            drawer.contact = None;
            Layout::new(orientation, drawer.dual).grabber()
        });
        touch.collect_turn(|| events.queue.try_receive_panel(), |p| !grabber.is_some_and(|r| r.contains(p)));
    }

    pub(super) fn take_panel(&mut self, home: &mut Home<'_>, events: &mut Events<'_, '_>,
        changed: &mut bool, home_painted: bool,
    ) -> Option<(PanelAction, bool)> {
        let allowed = self.frontlight_allowed() && (!self.home_unseen || home_painted);
        let orientation = self.displayed.orientation();
        let touch = self.displayed.touch.get()?;
        if touch.deferring() { return None; }
        if let Some(action) = touch.take_pending() { return Some((action, true)); }
        #[cfg(all(feature = "dev-usb", feature = "touch-ui"))]
        let mut injected = crate::app_dev::take_touch(self.bridge, events)
            .map(|contact| contact.samples(home.bus.board.millis()));
        #[cfg(not(all(feature = "dev-usb", feature = "touch-ui")))]
        let mut injected: Option<core::iter::Empty<PanelEvent>> = None;
        let physical = injected.is_none();
        let mut resolved = None;
        while let Some(event) = match &mut injected {
            Some(samples) => samples.next(),
            None => events.queue.try_receive_panel(),
        } {
            // Any contact ends First Breath before it is handled.
            home.light.end_breath(&mut home.bus.board);
            if allowed && let Some(drawer) = &mut self.displayed.frontlight {
                if let PanelEvent::Touch(sample) = event
                    && !touch.accepts(sample.generation)
                {
                    drawer.cancel_contact(home);
                } else {
                    match drawer.input(home, event, orientation) {
                        Input::Pass => {}
                        Input::Consume => continue,
                        Input::Repaint => {
                            // A drawer gesture never reaches the run loop's dispatch.
                            newt_c3_board::wake_mark!(ActionAccepted, 0x100);
                            // Give the underlying tracker this lift as well. The
                            // next contact must start against the new frame,
                            // which keeps this one's epoch if its page key holds.
                            touch.resolve(event);
                            touch.hold();
                            self.frontlight_paint_needed();
                            #[cfg(feature = "dev-usb")]
                            if physical { self.bridge.physical_input(); }
                            *changed = true;
                            return None;
                        }
                    }
                }
            }
            if let Some(action) = touch.resolve(event) {
                if physical { return Some((action, true)); }
                // A swipe or hold resolves before lift. Finish the contact
                // before returning the action, even if it changes screens.
                resolved = Some((action, false));
            }
        }
        resolved
    }

    pub(super) fn frontlight_paint_needed(&mut self) {
        self.home_refresh.invalidate_home();
        newt_library_current_ui::invalidate_frame(&mut self.library);
    }

    /// The drawer owns every press while open. Sleep still goes to its owner.
    pub(super) fn frontlight_action(&mut self, home: &mut Home<'_>, action: Action) -> Input {
        if let Some(drawer) = &mut self.displayed.frontlight
            && drawer.is_open()
        {
            drawer.close(home);
            if action != Action::Sleep { return Input::Repaint; }
        } else if action == Action::Activate && self.frontlight_allowed()
            && self.app.screen == Screen::Device && app::device_page(&self.app) == DevicePage::Settings
            && self.app.settings_row == SettingsRow::Frontlight
            && let Some(drawer) = &mut self.displayed.frontlight
        {
            drawer.open();
            return Input::Repaint;
        }
        Input::Pass
    }
}
