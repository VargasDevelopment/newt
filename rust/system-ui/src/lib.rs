//! Shared non-reader shell, system bar, buttons and sleep frost. MIT; Inter OFL-1.1.
#![no_std]
#![forbid(unsafe_code)]
mod contract;
mod data;
mod layout;
mod page;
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
use newt_core::{frame::{LayoutRect, RuntimeModality, Screen as LayoutScreen}, hit_target::{HitTarget, HitTargets}};
pub use newt_core::{
    app::{Action, AppState, Screen},
    clock_format::{CLOCK_TEXT_BYTES, ClockFormat, format_clock_text},
    frame::{FRAME_BYTES, Frame, HEIGHT, WIDTH},
    preferences::Geometry,
};
pub use newt_ui_canvas::{HomePlane, UiCanvas};
pub use page::*;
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
const CONTENT_INSET: i32 = 22;
const TITLE_TOP_OFFSET: i32 = 20;
const BODY_TOP_OFFSET: i32 = TITLE_TOP_OFFSET + 62;
/// The card sits under the system bar and above the footer, inset from the
/// safe sides, so system pages follow the device's `Screen`.
pub const SYSTEM_CARD: Card = layout::SHELL.card;
pub const SYSTEM_CONTENT_LEFT: i32 = SYSTEM_CARD.x + CONTENT_INSET;
pub const SYSTEM_CONTENT_WIDTH: i32 = SYSTEM_CARD.width - 2 * CONTENT_INSET;
pub const SYSTEM_TITLE_TOP: i32 = SYSTEM_CARD.y + TITLE_TOP_OFFSET;
/// Where a page's rows or text start under its one-line title.
pub const SYSTEM_BODY_TOP: i32 = SYSTEM_CARD.y + BODY_TOP_OFFSET;
// Keep the content inside the card and the card clear of the bar and footer.
const _: () = assert!(
    SYSTEM_CARD.x >= 0
        && SYSTEM_CARD.y >= layout::SHELL.bar_bottom
        && SYSTEM_CARD.x + SYSTEM_CARD.width <= WIDTH as i32
        && SYSTEM_CARD.y + SYSTEM_CARD.height < layout::SHELL.footer_top
        && SYSTEM_CONTENT_LEFT >= SYSTEM_CARD.x
        && SYSTEM_CONTENT_WIDTH > 0
        && SYSTEM_CONTENT_LEFT + SYSTEM_CONTENT_WIDTH <= SYSTEM_CARD.x + SYSTEM_CARD.width
        && SYSTEM_TITLE_TOP >= SYSTEM_CARD.y
        && SYSTEM_BODY_TOP > SYSTEM_TITLE_TOP
        && SYSTEM_BODY_TOP < SYSTEM_CARD.y + SYSTEM_CARD.height
);

/// Where a page draws: what clips its pixels and targets, and its text column.
#[derive(Clone, Copy)]
struct Area {
    clip: Card,
    left: i32,
    width: i32,
}
const CARD_AREA: Area = Area { clip: SYSTEM_CARD, left: SYSTEM_CONTENT_LEFT, width: SYSTEM_CONTENT_WIDTH };

pub struct SystemPage<'a, Targets = ()> {
    canvas: UiCanvas<'a>,
    targets: Targets,
    area: Area,
}
impl<'a> SystemPage<'a> {
    pub fn new(
        frame: Option<&'a mut Frame>,
        bar: &SystemBar,
        buttons: SystemButtons<'_>,
        title: Option<&[u8]>,
    ) -> Self {
        let canvas = Self::draw(frame, bar, buttons, title, buttons.shows(ButtonSlot::Back), &mut ());
        Self { canvas, targets: (), area: CARD_AREA }
    }

    /// Draw a page whose Back action is declared independently of its rail label.
    pub fn with_contract(
        frame: Option<&'a mut Frame>,
        bar: &SystemBar,
        contract: ButtonContract<'_>,
        title: Option<&[u8]>,
    ) -> Self {
        let canvas = Self::draw(
            frame, bar, contract.buttons, title, contract.handled.contains(Action::Back), &mut (),
        );
        Self { canvas, targets: (), area: CARD_AREA }
    }

    /// Draw a page and append its visible header Back target. The caller starts the generation.
    pub fn new_with_targets<'t, T: HitTargetSink>(
        frame: &'a mut Frame,
        bar: &SystemBar,
        buttons: SystemButtons<'_>,
        title: Option<&[u8]>,
        targets: &'t mut T,
    ) -> SystemPage<'a, &'t mut T> {
        let canvas = Self::draw(Some(frame), bar, buttons, title, buttons.shows(ButtonSlot::Back), targets);
        SystemPage { canvas, targets, area: CARD_AREA }
    }

    /// The same page composition with a caller-selected target sink.
    #[inline]
    pub fn collect<'t, T: HitTargetSink>(
        frame: Option<&'a mut Frame>,
        bar: &SystemBar,
        buttons: SystemButtons<'_>,
        title: Option<&[u8]>,
        targets: &'t mut T,
    ) -> SystemPage<'a, &'t mut T> {
        let canvas = if T::COLLECTS_TARGETS {
            Self::draw(frame, bar, buttons, title, buttons.shows(ButtonSlot::Back), targets)
        } else {
            Self::new(frame, bar, buttons, title).canvas
        };
        SystemPage { canvas, targets, area: CARD_AREA }
    }

    /// Draw a page with a Back action declared independently of its rail label.
    pub fn with_contract_and_targets<'t, T: HitTargetSink>(
        frame: &'a mut Frame,
        bar: &SystemBar,
        contract: ButtonContract<'_>,
        title: Option<&[u8]>,
        targets: &'t mut T,
    ) -> SystemPage<'a, &'t mut T> {
        let canvas = Self::draw(
            Some(frame), bar, contract.buttons, title, contract.handled.contains(Action::Back), targets,
        );
        SystemPage { canvas, targets, area: CARD_AREA }
    }

    fn draw(
        mut frame: Option<&'a mut Frame>,
        bar: &SystemBar,
        buttons: SystemButtons<'_>,
        title: Option<&[u8]>,
        has_back: bool,
        targets: &mut impl HitTargetSink,
    ) -> UiCanvas<'a> {
        draw_frosted_system_base(bar, HomePlane::Monochrome, frame.as_deref_mut());
        draw_system_footer(frame.as_deref_mut(), buttons, HomePlane::Monochrome);
        let mut canvas = UiCanvas::portrait(frame).with_modality(bar.modality);
        let c = SYSTEM_CARD;
        canvas.panel(c.x, c.y, c.width, c.height);
        canvas.clip(c.x, c.y, c.width, c.height);
        shell::draw_page_title(&mut canvas, &layout::SHELL, title, has_back, targets);
        canvas
    }
}

impl<'a, Targets: HitTargetSink> SystemPage<'a, Targets> {
    pub fn canvas(&mut self) -> &mut UiCanvas<'a> {
        &mut self.canvas
    }
    pub fn row(&mut self, top: i32, index: u32, label: Option<&[u8]>, focused: bool) {
        let Area { left, width, .. } = self.area;
        draw_system_row(&mut self.canvas, left, top, index, width, label, focused);
    }

    pub fn record_target(&mut self, rect: Card, action: Action, index: Option<u8>) {
        self.targets.record(self.area.clip, rect, action, index);
    }

    /// Draw an indexed row and append its target. Use `row` for non-interactive rows.
    /// `index` is its position on the page and `focus_index` is the action's focus index.
    pub fn selectable_row(
        &mut self,
        top: i32,
        index: u32,
        label: Option<&[u8]>,
        focused: bool,
        focus_index: u8,
    ) {
        if Targets::COLLECTS_TARGETS {
            self.selectable_row_width(top, index, self.area.width, label, focused, focus_index);
        } else {
            self.row(top, index, label, focused);
        }
    }

    pub fn selectable_row_width(
        &mut self, top: i32, index: u32, width: i32, label: Option<&[u8]>, focused: bool, focus_index: u8,
    ) {
        let row = row_rect(self.area.left, top, index, width);
        draw_selectable_row(&mut self.canvas, self.area.clip, row, label, focused, focus_index, &mut self.targets);
    }

    /// A page whose Confirm is its own action, not a row's, calls this with
    /// that label and where the row sits. A footer pill shows the label where
    /// there is one, so this draws only where the page shows the actions;
    /// `top` runs only there, so other devices pay nothing for it. A page whose
    /// text can run to its bottom keeps `CONFIRM_ROW_SPACE` free for it.
    #[inline(always)]
    pub fn confirm_row(&mut self, label: &[u8], top: impl FnOnce() -> i32) {
        if layout::SHELL.touch_actions {
            draw_confirm_row(&mut self.canvas, &layout::SHELL, self.area, top(), label, &mut self.targets);
        }
    }
}

/// Height below a page's text for its `confirm_row`: a 16 px gap, the
/// 36 px row and the few pixels a paragraph's last line may end past its limit.
/// Zero where a footer shows Confirm, so those pages keep their whole height.
pub const CONFIRM_ROW_SPACE: i32 = if layout::SHELL.touch_actions { 56 } else { 0 };

/// A tap anywhere on the row is the page's Confirm; it selects nothing.
fn draw_confirm_row(
    canvas: &mut UiCanvas<'_>, layout: &layout::ShellLayout, area: Area, top: i32, label: &[u8],
    targets: &mut impl HitTargetSink,
) {
    if !layout.touch_actions {
        return;
    }
    let row = row_rect(area.left, top, 0, area.width);
    draw_row(canvas, row, Some(label), true);
    targets.record(area.clip, row, Action::Activate, None);
}

// Share the same row setup across the system painters on X3.
#[inline(never)]
pub fn draw_system_row(
    c: &mut UiCanvas<'_>,
    left: i32,
    top: i32,
    index: u32,
    width: i32,
    label: Option<&[u8]>,
    focused: bool,
) {
    draw_row(c, row_rect(left, top, index, width), label, focused);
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
    fn record(&mut self, clip: Card, rect: Card, action: Action, index: Option<u8>);
}

impl HitTargetSink for () {
    const COLLECTS_TARGETS: bool = false;
    fn record(&mut self, _: Card, _: Card, _: Action, _: Option<u8>) {}
}

impl<const N: usize> HitTargetSink for HitTargets<N> {
    fn record(&mut self, clip: Card, rect: Card, action: Action, index: Option<u8>) {
        if let Some(rect) = clip.visible_rect(rect, self.screen()) {
            let _ = self.push(HitTarget { rect, action, index });
        }
    }
}

impl<T: HitTargetSink + ?Sized> HitTargetSink for &mut T {
    const COLLECTS_TARGETS: bool = T::COLLECTS_TARGETS;
    fn record(&mut self, clip: Card, rect: Card, action: Action, index: Option<u8>) {
        (**self).record(clip, rect, action, index);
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
) -> ListOverlayResult {
    let last = list.count() - 1;
    *focus = (*focus).min(last);
    match action {
        Action::Previous if *focus == 0 => ListOverlayResult::Clamped,
        Action::Previous => {
            *focus -= 1;
            ListOverlayResult::Moved
        }
        Action::Next if *focus == last => ListOverlayResult::Clamped,
        Action::Next => {
            *focus += 1;
            ListOverlayResult::Moved
        }
        Action::Activate => ListOverlayResult::Picked,
        Action::Back => ListOverlayResult::Cancelled,
        Action::Sleep | Action::Read => ListOverlayResult::Unhandled,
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
pub fn list_overlay_card(list: &ListOverlay<'_>) -> Card {
    let height = 76 + i32::from(list.count().min(9)) * SYSTEM_ROW_PITCH + 28;
    Card {
        x: 40,
        y: (HEIGHT as i32 - height) / 2,
        width: 448,
        height,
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
            bar_y: 0,
            footer_y: 0,
        },
        HomePlane::Monochrome,
    );
    let focus = focus.min(list.count() - 1);
    let shown = list.count().min(9);
    let first = focus.saturating_sub(shown / 2).min(list.count() - shown);
    let card = list_overlay_card(list);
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
