//! Shared non-reader shell, system bar, buttons and sleep frost. MIT; Inter OFL-1.1.
#![no_std]
#![forbid(unsafe_code)]
#[cfg(feature = "hub")]
extern crate newt_hub_mark;

mod contract;
mod data;
mod layout;
mod page;
mod pager;
mod shell;
mod sleep_frost;

#[cfg(test)]
mod target_tests;

#[cfg(test)]
mod test_device {
    use newt_core::frame::{ButtonSet, FooterPolicy, HintPlacement, InputCaps, SCREEN, Screen, TouchCaps};

    pub const A4: Screen = Screen { width: 552, height: 768, footer: FooterPolicy::None, ..SCREEN };
    pub const A4_CAPS: InputCaps = InputCaps {
        buttons: ButtonSet::PREVIOUS.union(ButtonSet::NEXT).union(ButtonSet::SLEEP),
        hints: HintPlacement::None,
        touch: Some(TouchCaps { contacts: 1, wake: false }),
        home_key: true,
    };
}
pub use contract::*;
pub use sleep_frost::{SLEEP_FROST_SCRATCH_BYTES, SleepFrostError, frost_sleep_backdrop_in_place};
use core::ffi::CStr;
use newt_core::{frame::{LayoutRect, RuntimeModality, Screen as LayoutScreen}, hit_target::{HitTarget, HitTargets}, list_window::ListWindow};
pub use newt_core::{
    app::{Action, AppState, Screen},
    clock_format::{CLOCK_TEXT_BYTES, ClockFormat, format_clock_text},
    frame::{FRAME_BYTES, Frame, HEIGHT, WIDTH},
    preferences::Geometry,
};
pub use newt_ui_canvas::{HomePlane, UiCanvas};
pub use page::*;
pub use pager::*;
pub use shell::*;

#[derive(Clone, Copy)]
pub struct SystemBar {
    pub clock: [u8; 6],
    pub format: ClockFormat,
    pub battery_known: bool,
    pub battery_percent: u16,
    pub radio_on: bool,
    pub modality: RuntimeModality,
}
impl Default for SystemBar {
    fn default() -> Self {
        Self::new(None, ClockFormat::TwentyFourHour, false, 0)
    }
}
impl SystemBar {
    pub fn new(
        clock: Option<&CStr>,
        format: ClockFormat,
        battery_known: bool,
        battery_percent: u16,
    ) -> Self {
        let mut snapshot = *b"--:--\0";
        if let Some(clock) = clock {
            snapshot.fill(0);
            let n = clock.to_bytes().len().min(5);
            snapshot[..n].copy_from_slice(&clock.to_bytes()[..n]);
        }
        Self {
            clock: snapshot,
            format,
            battery_known: battery_known && battery_percent <= 100,
            battery_percent,
            radio_on: false,
            modality: RuntimeModality::default(),
        }
    }
}
/// Bottom-bar button labels for a system page. Intentionally does not
/// implement `Default`, so call sites cannot silently omit slots with
/// `..SystemButtons::default()`.
///
/// ```compile_fail
/// use newt_system_ui::SystemButtons;
/// let _ = SystemButtons { back: Some(b"Back"), ..SystemButtons::default() };
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SystemButtons<'a> {
    pub back: Option<&'a [u8]>,
    pub confirm: Option<&'a [u8]>,
    pub previous: Option<&'a [u8]>,
    pub next: Option<&'a [u8]>,
}
impl<'a> SystemButtons<'a> {
    /// Non-interactive or busy progress screen with no bottom-bar buttons.
    pub const fn none() -> Self {
        Self { back: None, confirm: None, previous: None, next: None }
    }
    /// Back, Cancel, or Done-only screen.
    pub const fn back_only(label: &'a [u8]) -> Self {
        Self { back: Some(label), confirm: None, previous: None, next: None }
    }
    /// Confirm-only screen with no Back action.
    pub const fn confirm_only(label: &'a [u8]) -> Self {
        Self { back: None, confirm: Some(label), previous: None, next: None }
    }
    /// Back plus optional Confirm action (no Previous/Next navigation).
    pub const fn back_confirm(back: &'a [u8], confirm: Option<&'a [u8]>) -> Self {
        Self { back: Some(back), confirm, previous: None, next: None }
    }
    /// Explicit four-slot constructor naming every slot.
    pub const fn explicit(
        back: Option<&'a [u8]>,
        confirm: Option<&'a [u8]>,
        previous: Option<&'a [u8]>,
        next: Option<&'a [u8]>,
    ) -> Self {
        Self { back, confirm, previous, next }
    }
    /// Active label for one bottom-bar slot (`None` if absent or empty/NUL).
    pub const fn label_for(self, slot: ButtonSlot) -> Option<&'a [u8]> {
        let raw = match slot {
            ButtonSlot::Back => self.back,
            ButtonSlot::Confirm => self.confirm,
            ButtonSlot::Previous => self.previous,
            ButtonSlot::Next => self.next,
        };
        match raw {
            Some(bytes) if !bytes.is_empty() && bytes[0] != 0 => Some(bytes),
            _ => None,
        }
    }
    /// Whether the given bottom-bar slot renders a button pill.
    pub const fn shows(self, slot: ButtonSlot) -> bool {
        self.label_for(slot).is_some()
    }
}
pub const fn clamped_list_buttons<'a>(
    back: Option<&'a [u8]>,
    confirm: Option<&'a [u8]>,
    position: u32,
    count: u32,
) -> SystemButtons<'a> {
    SystemButtons {
        back,
        confirm,
        previous: if position > 0 { Some(b"Up") } else { None },
        next: if position.wrapping_add(1) < count { Some(b"Down") } else { None },
    }
}
pub const SYSTEM_ROW_PITCH: i32 = 43;
/// Where a page draws: what clips its pixels and targets, and its text column.
#[derive(Clone, Copy)]
struct Area {
    clip: Card,
    left: i32,
    width: i32,
}

/// A system page. `SystemPage::primary` is its only constructor: the stacked
/// card it replaced is gone, so no page can draw that chrome again.
pub struct SystemPage<'a, Targets = ()> {
    canvas: UiCanvas<'a>,
    targets: Targets,
    area: Area,
}

/// Visual emphasis for a touch-first rounded button (`layout::SHELL.touch_actions`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ButtonStyle {
    /// White interior, 1 px rounded black outline, centered label.
    Outline,
    /// Solid black rounded fill, centered white bold label (primary CTA / keyboard focus).
    Filled,
}

/// Standard height for a full-width touch button (`confirm_row` and standalone CTAs).
pub const TOUCH_BUTTON_HEIGHT: i32 = 52;

impl<'a, Targets: HitTargetSink> SystemPage<'a, Targets> {
    pub fn canvas(&mut self) -> &mut UiCanvas<'a> {
        &mut self.canvas
    }
    pub fn record_target(&mut self, rect: Card, action: Action, index: Option<u8>) {
        self.targets.record(self.area.clip, rect, action, index);
    }

    pub fn record_scoped_target(&mut self, rect: Card, action: Action, index: Option<u8>, scope: u8) {
        self.targets.record_scoped(self.area.clip, rect, action, index, scope);
    }

    /// Draw the touch pager in `band` (see `draw_pager`) with targets clipped to the page.
    pub fn pager(&mut self, band: Card, previous: bool, next: bool) {
        draw_pager(&mut self.canvas, self.area.clip, band, previous, next, &mut self.targets);
    }

    /// Draw a rounded touch button and record its hit target clipped to the page.
    /// Zero cost on button-rail devices where `layout::SHELL.touch_actions` is false.
    #[inline(always)]
    pub fn touch_button(
        &mut self,
        rect: Card,
        label: &[u8],
        style: ButtonStyle,
        action: Action,
        index: Option<u8>,
    ) {
        if layout::SHELL.touch_actions {
            draw_touch_button_in(
                &mut self.canvas, &layout::SHELL, self.area.clip,
                TouchButton { rect, label, style, action, index }, &mut self.targets,
            );
        }
    }

    /// A page whose Confirm is its own action, not a row's, calls this with
    /// that label and where the row sits. A footer pill shows the label where
    /// there is one, so this draws only where the page shows the actions;
    /// `top` runs only there, so other devices pay nothing for it. A page whose
    /// text can run to its bottom keeps `CONFIRM_ROW_SPACE` free for it.
    #[inline(always)]
    pub fn confirm_row(&mut self, label: &[u8], top: impl FnOnce() -> i32) {
        self.action_row(label, Action::Activate, top);
    }

    /// Touch equivalent of a single labelled button, with no selection index.
    #[inline(always)]
    pub fn action_row(&mut self, label: &[u8], action: Action, top: impl FnOnce() -> i32) {
        if layout::SHELL.touch_actions {
            let rect = Card { x: self.area.left, y: top(), width: self.area.width, height: TOUCH_BUTTON_HEIGHT };
            let style = if self.canvas.shows_navigation_focus() { ButtonStyle::Filled } else { ButtonStyle::Outline };
            self.touch_button(rect, label, style, action, None);
        }
    }
}

/// Height below a page's text for its `confirm_row`: a 16 px gap, the 52 px
/// rounded touch button, and 4 px for the few pixels a paragraph's last line
/// may end past its limit. Zero where a footer shows Confirm, so those pages
/// keep their whole height.
pub const CONFIRM_ROW_SPACE: i32 = if layout::SHELL.touch_actions { TOUCH_BUTTON_HEIGHT + 16 + 4 } else { 0 };

/// Draw a touch-first rounded button (`r = 4`, built on `UiCanvas::panel`)
/// without recording a hit target. Callers that own a `SystemPage` should
/// prefer `SystemPage::touch_button`.
#[inline(never)]
pub fn draw_touch_button(canvas: &mut UiCanvas<'_>, rect: Card, label: &[u8], style: ButtonStyle) {
    if rect.width < 8 || rect.height < 8 {
        return;
    }
    let filled = style == ButtonStyle::Filled;
    if filled {
        // Exact r = 4 rounded silhouette matching `UiCanvas::panel`.
        canvas.rect(rect.x, rect.y, rect.width, rect.height, false);
        canvas.rect(rect.x + 4, rect.y, rect.width - 8, rect.height, true);
        canvas.rect(rect.x + 2, rect.y + 1, rect.width - 4, rect.height - 2, true);
        canvas.rect(rect.x + 1, rect.y + 2, rect.width - 2, rect.height - 4, true);
        canvas.rect(rect.x, rect.y + 4, rect.width, rect.height - 8, true);
    } else {
        canvas.panel(rect.x, rect.y, rect.width, rect.height);
    }
    let pixels = if rect.height < 46 { 21 } else { 24 };
    let pad = 12;
    let max_w = (rect.width - pad * 2).max(0);
    let text_w = newt_ui_canvas::text_width(Some(label), pixels, filled).min(max_w);
    let text_x = rect.x + (rect.width - text_w) / 2;
    let text_y = rect.y + (rect.height - pixels as i32) / 2 - 2;
    canvas.text(text_x, text_y, Some(label), pixels, filled, max_w, !filled);
}

struct TouchButton<'a> {
    rect: Card,
    label: &'a [u8],
    style: ButtonStyle,
    action: Action,
    index: Option<u8>,
}

fn draw_touch_button_in(
    canvas: &mut UiCanvas<'_>, layout: &layout::ShellLayout, clip: Card,
    button: TouchButton<'_>, targets: &mut impl HitTargetSink,
) {
    if !layout.touch_actions {
        return;
    }
    draw_touch_button(canvas, button.rect, button.label, button.style);
    targets.record(clip, button.rect, button.action, button.index);
}

fn draw_selectable_row(
    canvas: &mut UiCanvas<'_>, card: Card, row: Card,
    label: Option<&[u8]>, focused: bool, focus_index: u8, targets: &mut impl HitTargetSink,
) {
    draw_row(canvas, row, label, focused);
    targets.record(card, row, Action::Activate, Some(focus_index));
}

fn row_rect(left: i32, top: i32, index: u32, width: i32) -> Card {
    // The focus underline covers rows 34 and 35 from the text origin.
    Card { x: left, y: top + index as i32 * SYSTEM_ROW_PITCH, width, height: 36 }
}

fn draw_row(canvas: &mut UiCanvas<'_>, row: Card, label: Option<&[u8]>, focused: bool) {
    canvas.focus(row.x, row.y, row.width, label, focused);
}

/// A paint can collect the rectangles it draws or use the zero-sized `()` sink.
pub trait HitTargetSink {
    const COLLECTS_TARGETS: bool = true;
    fn record(&mut self, clip: Card, rect: Card, action: Action, index: Option<u8>) {
        self.record_scoped(clip, rect, action, index, 0);
    }
    fn record_scoped(&mut self, clip: Card, rect: Card, action: Action, index: Option<u8>, scope: u8);
}

impl HitTargetSink for () {
    const COLLECTS_TARGETS: bool = false;
    fn record_scoped(&mut self, _: Card, _: Card, _: Action, _: Option<u8>, _: u8) {}
}

impl<const N: usize> HitTargetSink for HitTargets<N> {
    fn record_scoped(&mut self, clip: Card, rect: Card, action: Action, index: Option<u8>, scope: u8) {
        if let Some(rect) = clip.visible_rect(rect, self.screen()) {
            let _ = self.push(HitTarget { rect, action, index, scope });
        }
    }
}

impl<T: HitTargetSink + ?Sized> HitTargetSink for &mut T {
    const COLLECTS_TARGETS: bool = T::COLLECTS_TARGETS;
    fn record_scoped(&mut self, clip: Card, rect: Card, action: Action, index: Option<u8>, scope: u8) {
        (**self).record_scoped(clip, rect, action, index, scope);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Card {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}
impl Card {
    fn visible_rect(self, rect: Self, screen: LayoutScreen) -> Option<LayoutRect> {
        let left = self.x.max(rect.x).max(0);
        let top = self.y.max(rect.y).max(0);
        let right = self.x.saturating_add(self.width)
            .min(rect.x.saturating_add(rect.width))
            .min(i32::from(screen.width));
        let bottom = self.y.saturating_add(self.height)
            .min(rect.y.saturating_add(rect.height))
            .min(i32::from(screen.height));
        if left >= right || top >= bottom {
            return None;
        }
        Some(LayoutRect {
            left: left as u16,
            top: top as u16,
            right: right as u16,
            bottom: bottom as u16,
        })
    }
}
/// Constructor enforces the original template's 1..=255 row invariant.
pub struct ListOverlay<'a> {
    pub title: Option<&'a [u8]>,
    labels: &'a [Option<&'a [u8]>],
    pub current: Option<u8>,
}
impl<'a> ListOverlay<'a> {
    pub fn new(title: Option<&'a [u8]>, labels: &'a [Option<&'a [u8]>]) -> Option<Self> {
        (1..=255)
            .contains(&labels.len())
            .then_some(Self { title, labels, current: None })
    }
    pub fn count(&self) -> u8 {
        self.labels.len() as u8
    }
    pub fn window(&self) -> ListWindow {
        ListWindow::overlay(self.count().into())
    }
    /// Touch turns the rows with a pager under them when they overflow the card.
    fn paged(&self, modality: RuntimeModality) -> bool {
        let window = self.window();
        !modality.shows_navigation_focus() && window.shown < window.count
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListOverlayResult {
    Unhandled,
    Clamped,
    Moved,
    Picked,
    Cancelled,
}
pub fn dispatch_list_overlay(
    list: &ListOverlay<'_>,
    focus: &mut u8,
    action: Action,
    modality: RuntimeModality,
) -> ListOverlayResult {
    let last = list.count() - 1;
    *focus = (*focus).min(last);
    match action {
        Action::Previous | Action::Next => {
            match list.window().step((*focus).into(), action == Action::Next, modality) {
                Some(next) => {
                    *focus = next as u8;
                    ListOverlayResult::Moved
                }
                None => ListOverlayResult::Clamped,
            }
        }
        Action::Activate => ListOverlayResult::Picked,
        Action::Back => ListOverlayResult::Cancelled,
        Action::Sleep | Action::Read | Action::BookDetails => ListOverlayResult::Unhandled,
    }
}
pub fn list_overlay_buttons(list: &ListOverlay<'_>, focus: u8) -> SystemButtons<'static> {
    clamped_list_buttons(
        Some(b"Cancel"),
        Some(b"Save"),
        focus.into(),
        list.count().into(),
    )
}
pub fn list_overlay_contract(list: &ListOverlay<'_>, focus: u8) -> ButtonContract<'static> {
    ButtonContract::from_buttons(list_overlay_buttons(list, focus), ActionSet::SYSTEM_SLEEP)
}
pub fn list_overlay_card(list: &ListOverlay<'_>, modality: RuntimeModality) -> Card {
    let height = 76 + list.window().shown as i32 * SYSTEM_ROW_PITCH + 28;
    // A pager extends the card down, so the rows stay where focus put them.
    let pager = if list.paged(modality) { PAGER_HEIGHT } else { 0 };
    Card {
        x: 40,
        y: (HEIGHT as i32 - height) / 2,
        width: 448,
        height: height + pager,
    }
}
pub fn render_list_overlay(
    list: &ListOverlay<'_>,
    focus: u8,
    backdrop: Option<&Frame>,
    frame: Option<&mut Frame>,
) {
    render_list_overlay_to(list, focus, backdrop, frame, RuntimeModality::default(), &mut ());
}

pub fn render_list_overlay_to(
    list: &ListOverlay<'_>, focus: u8, backdrop: Option<&Frame>, frame: Option<&mut Frame>,
    modality: RuntimeModality, targets: &mut impl HitTargetSink,
) {
    let Some(frame) = frame else { return };
    frost_sleep_backdrop(
        backdrop,
        Some(frame),
        Geometry {
            width: newt_core::frame::WIDTH as u16,
            height: newt_core::frame::HEIGHT as u16,
            margin: 0,
            content_bottom: 0,
            ink_bottom: 0,
            bar_y: 0,
            footer_y: 0,
        },
        HomePlane::Monochrome,
    );
    let focus = focus.min(list.count() - 1);
    let shown = list.window().shown as u8;
    let first = list.window().first(focus.into()) as u8;
    let card = list_overlay_card(list, modality);
    let mut c = UiCanvas::portrait(Some(frame)).with_modality(modality);
    c.panel(card.x, card.y, card.width, card.height);
    c.text(62, card.y + 24, list.title, 24, true, 404, true);
    for i in 0..shown {
        let row = row_rect(62, card.y + 76, i.into(), 382);
        let index = first + i;
        let current = newt_core::frame::INPUT_CAPS.touch_first() && list.current == Some(index);
        if current {
            // Keep the saved choice and its label legible when the cursor moves.
            c.clip(card.x, card.y, row.x - card.x + row.width - 95, card.height);
        }
        draw_selectable_row(&mut c, card, row, list.labels[usize::from(index)], index == focus, index, targets);
        if current {
            c.clip(card.x, card.y, card.width, card.height);
            c.text(row.x + row.width - 95, row.y + 4, Some(b"/ current"), 17, true, 95, true);
        }
    }
    if list.paged(modality) {
        let band = Card { x: 62, y: card.y + 76 + i32::from(shown) * SYSTEM_ROW_PITCH, width: 382, height: PAGER_HEIGHT };
        let last = list.window().count - list.window().shown;
        draw_pager(&mut c, card, band, first > 0, u32::from(first) < last, targets);
    }
    let screen = Card { x: 0, y: 0, width: WIDTH as i32, height: HEIGHT as i32 };
    let bottom = card.y + card.height;
    let right = card.x + card.width;
    for rect in [
        Card { height: card.y, ..screen },
        Card { y: bottom, height: screen.height - bottom, ..screen },
        Card { x: 0, y: card.y, width: card.x, height: card.height },
        Card { x: right, y: card.y, width: screen.width - right, height: card.height },
    ] {
        targets.record(screen, rect, Action::Back, None);
    }
    if list.count() > shown {
        let track = i32::from(shown) * SYSTEM_ROW_PITCH - 8;
        c.rect(470, card.y + 80, 1, track, true);
        c.rect(
            468,
            card.y + 80 + track * i32::from(first) / i32::from(list.count()),
            5,
            track * i32::from(shown) / i32::from(list.count()),
            true,
        );
    }
}
