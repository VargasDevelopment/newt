// SPDX-License-Identifier: MIT
//! Hub prompts publish touch targets through the same display receipt as Update.
use super::{Action, Board, Error, Events, Frame, PaintTouch, ImageError, ModeUi, Parts, TouchContinuity, UpdateView, frame, input};
use crate::hub_buttons::HubButtons;
use newt_core::frame::InteractionModality;
use newt_hub_protocol::device::credentials::Origin;
use newt_system_ui::{ButtonStyle, Card, HitTargetSink, ListRow, PageList, RowEnd, SystemBar, SystemButtons, SystemPage,
    PAGE_BODY_TOP, PAGE_BOTTOM, PAGE_LEFT, PAGE_TITLE_TOP, PAGE_WIDTH};

/// Single repaint-policy decision for Hub code editors:
/// - `Enter`: initial clean full refresh, retiring stale contacts and honoring cleanup budget.
/// - `Edit`: in-place fast repaint, preserving touch continuity and deferring cleanup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum EditorPaint {
    Enter,
    Edit,
}

impl EditorPaint {
    const fn continuity(self) -> TouchContinuity {
        match self {
            Self::Enter => TouchContinuity::Retire,
            Self::Edit => TouchContinuity::Preserve,
        }
    }

    const fn defer_cleanup(self) -> bool {
        matches!(self, Self::Edit)
    }

    const fn full_erase(self) -> bool {
        matches!(self, Self::Enter)
    }
}

/// Target indices for the A4 touch pairing keypad (`0..=9` are the digits).
pub(crate) const KEYPAD_CLEAR: u8 = 10;
pub(crate) const KEYPAD_DELETE: u8 = 11;
pub(crate) const KEYPAD_DONE: u8 = 12;

// Back + 12 keypad keys + Done = 14 targets; must fit in `touch_dispatch::TARGETS`.
const _: () = assert!(14 <= input::touch_dispatch::TARGETS, "every A4 pairing keypad control gets a touch target");

#[cfg(feature = "a4")]
struct HubTargets<'a>(Option<&'a mut input::touch_dispatch::Targets>);

#[cfg(feature = "a4")]
impl HitTargetSink for HubTargets<'_> {
    const COLLECTS_TARGETS: bool = frame::INPUT_CAPS.touch_first();

    fn record_scoped(&mut self, clip: Card, rect: Card, action: Action, index: Option<u8>, scope: u8) {
        if let Some(targets) = &mut self.0 { targets.record_scoped(clip, rect, action, index, scope); }
    }
}

#[cfg(not(feature = "a4"))]
type HubTargets<'a> = ();

#[inline(always)]
fn hub_targets<'a>(displayed: &'a mut crate::app_runtime::display::DisplayReceipt, interactive: bool) -> HubTargets<'a> {
    #[cfg(feature = "a4")]
    { HubTargets(interactive.then(|| displayed.touch.get().map(|t| t.stage(frame::SCREEN))).flatten()) }
    #[cfg(not(feature = "a4"))]
    { let _ = (displayed, interactive); }
}

impl<'sdk> ModeUi<'sdk> {
    pub(crate) fn publishes_hub_back(&mut self) -> bool {
        self.displayed.touch.get().is_some_and(|touch| touch.publishes_back())
    }

    pub(crate) fn publish_hub_touch(&mut self, control: &input::UiControl<'_>) {
        self.displayed.publish_touch(control);
    }

    pub(crate) fn with_hub_parts<R>(&mut self, control: &input::UiControl<'_>,
        work: impl FnOnce(&mut Board<'sdk>, &mut Parts<'_, 'sdk>) -> R,
    ) -> R {
        self.displayed.invalidate_touch(control);
        let result = self.with_parts(work);
        self.displayed.publish_touch(control);
        result
    }

    #[inline(always)]
    pub(crate) fn paint_hub_code(
        &mut self, frame: &mut Frame, control: &input::UiControl<'_>, phase: EditorPaint,
        digits: &[u8; 6], focus: Option<usize>,
    ) -> Result<(), Error> {
        self.with_parts(|board, parts| parts.paint_hub_code(board, frame, control, phase, digits, focus))
    }

    #[inline(always)]
    pub(crate) fn paint_hub_keypad(
        &mut self, frame: &mut Frame, control: &input::UiControl<'_>, phase: EditorPaint,
        digits: &[u8; 6], len: usize,
    ) -> Result<(), Error> {
        self.with_parts(|board, parts| parts.paint_hub_keypad(board, frame, control, phase, digits, len))
    }

    #[inline(always)]
    #[expect(clippy::too_many_arguments, reason = "explicit group state without allocation")]
    pub(crate) fn paint_hub_paper_code(
        &mut self, frame: &mut Frame, control: &input::UiControl<'_>, phase: EditorPaint,
        group: usize, chars: &[u8], focus: usize, bad_group: bool,
    ) -> Result<(), Error> {
        self.with_parts(|board, parts| {
            parts.paint_hub_paper_code(board, frame, control, phase, group, chars, focus, bad_group)
        })
    }

    pub(crate) fn next_hub_action(&mut self, view: &UpdateView<'_>, logical: &Frame,
        events: &mut Events<'_, '_>, synthetic: &mut bool, select: impl FnOnce(u8) -> bool,
    ) -> Result<Option<(Action, bool)>, ImageError> {
        if let Some((action, side, physical)) = self.next_action(view, Some(logical), events, synthetic)? {
            if physical { self.observe(InteractionModality::ButtonNavigation, action); }
            return Ok(Some((action, side)));
        }
        use input::touch_dispatch::{PanelAction, action_with_selection};
        let action = match self.take_panel(events) {
            Some(PanelAction::Home) => Some(Action::Back),
            Some(PanelAction::Tap(tap)) => action_with_selection(tap, select),
            None => None,
        };
        Ok(action.map(|action| {
            self.observe(InteractionModality::TouchDirect, action);
            (action, false)
        }))
    }
}

fn code_character(canvas: &mut newt_device_ui::UiCanvas<'_>, x: i32, byte: u8, selected: bool) {
    if selected { canvas.rect(x - 5, PAGE_BODY_TOP + 109, 42, 56, true); }
    canvas.text(x, PAGE_BODY_TOP + 112, Some(&[byte]), 36, true, 42, !selected);
}

fn editor_controls(page: &mut SystemPage<'_, impl HitTargetSink>, last: bool) {
    if !frame::INPUT_CAPS.touch_first() {
        return;
    }
    let top = PAGE_BODY_TOP + 280;
    let half = (PAGE_WIDTH - 16) / 2;
    let confirm_style = if page.canvas().shows_navigation_focus() { ButtonStyle::Filled } else { ButtonStyle::Outline };
    page.touch_button(Card { x: PAGE_LEFT, y: top, width: half, height: 56 }, b"-", ButtonStyle::Outline, Action::Previous, None);
    page.touch_button(Card { x: PAGE_LEFT + half + 16, y: top, width: half, height: 56 }, b"+", ButtonStyle::Outline, Action::Next, None);
    // Give `Done` a distinct target scope from `Next` so a rapid second `Next`
    // captured during the final character's repaint cannot submit the code,
    // while unchanged `-` and `+` targets stay live via preserved_generation.
    let confirm = Card { x: PAGE_LEFT, y: top + 72, width: PAGE_WIDTH, height: 56 };
    newt_system_ui::draw_touch_button(page.canvas(), confirm, if last { b"Done" } else { b"Next" }, confirm_style);
    page.record_scoped_target(confirm, Action::Activate, None, u8::from(last));
}

fn draw_centered_text(canvas: &mut newt_device_ui::UiCanvas<'_>, rect: Card, label: &[u8], pixels: u32, bold: bool) {
    let text_w = newt_ui_canvas::text_width(Some(label), pixels, bold).min(rect.width);
    let text_x = rect.x + (rect.width - text_w) / 2;
    let text_y = rect.y + (rect.height - pixels as i32) / 2 - 2;
    canvas.text(text_x, text_y, Some(label), pixels, bold, rect.width, true);
}

/// Stippled rounded border for the non-interactive disabled CTA (`len < 6`).
fn draw_muted_panel(canvas: &mut newt_device_ui::UiCanvas<'_>, rect: Card) {
    let (x, y, w, h) = (rect.x, rect.y, rect.width, rect.height);
    canvas.rect(x, y, w, h, false);
    for px in (x + 4..x + w - 4).step_by(2) {
        canvas.pixel(px, y, true);
        canvas.pixel(px, y + h - 1, true);
    }
    for py in (y + 4..y + h - 4).step_by(2) {
        canvas.pixel(x, py, true);
        canvas.pixel(x + w - 1, py, true);
    }
    for (dx, dy) in [(2, 1), (1, 3)] {
        canvas.pixel(x + dx, y + dy, true);
        canvas.pixel(x + w - 1 - dx, y + dy, true);
        canvas.pixel(x + dx, y + h - 1 - dy, true);
        canvas.pixel(x + w - 1 - dx, y + h - 1 - dy, true);
    }
}

/// Crisp 2 px rounded emphasis inside an existing `UiCanvas::panel(x, y, w, h)`.
fn draw_active_digit_frame(canvas: &mut newt_device_ui::UiCanvas<'_>, x: i32, y: i32, w: i32, h: i32) {
    canvas.rect(x + 4, y + 1, w - 8, 1, true);
    canvas.rect(x + 4, y + h - 2, w - 8, 1, true);
    canvas.rect(x + 1, y + 4, 1, h - 8, true);
    canvas.rect(x + w - 2, y + 4, 1, h - 8, true);
    for (dx, dy) in [(2, 2), (3, 2), (2, 3)] {
        canvas.pixel(x + dx, y + dy, true);
        canvas.pixel(x + w - 1 - dx, y + dy, true);
        canvas.pixel(x + dx, y + h - 1 - dy, true);
        canvas.pixel(x + w - 1 - dx, y + h - 1 - dy, true);
    }
    canvas.rect(x + 16, y + h - 13, 32, 3, true);
}

impl Parts<'_, '_> {
    pub(crate) fn take_hub_touch(&mut self) -> input::touch_dispatch::DeviceTouch {
        core::mem::take(&mut self.displayed.touch)
    }

    pub(crate) fn restore_hub_touch(&mut self, touch: input::touch_dispatch::DeviceTouch) {
        self.displayed.touch = touch;
        if let Some(touch) = self.displayed.touch.get() { touch.invalidate(); }
    }

    #[inline(never)]
    fn paint_hub_body(&mut self, board: &mut Board<'_>, logical: &mut Frame,
        touch: PaintTouch<'_>, defer_cleanup: bool,
        draw: &mut dyn FnMut(&SystemBar, &mut Frame, HubTargets<'_>) -> bool,
    ) -> Result<(), Error> {
        self.paint_body_core(board, Some(logical), 0, false, touch, defer_cleanup,
            &mut |bar, frame, displayed| draw(bar, frame, hub_targets(displayed, true)))
    }

    #[inline(always)]
    fn paint_hub_editor(&mut self, board: &mut Board<'_>, logical: &mut Frame,
        control: &input::UiControl<'_>, phase: EditorPaint,
        draw: &mut dyn FnMut(&SystemBar, &mut Frame, HubTargets<'_>),
    ) -> Result<(), Error> {
        self.paint_hub_body(
            board,
            logical,
            PaintTouch::Managed(control, phase.continuity()),
            phase.defer_cleanup(),
            &mut |bar, frame, targets| {
                draw(bar, frame, targets);
                phase.full_erase()
            },
        )
    }

    #[inline(never)]
    fn paint_hub_notice(&mut self, board: &mut Board<'_>, logical: &mut Frame, message: &[u8],
        buttons: SystemButtons<'static>, radio_on: bool, done: bool, interactive: bool, origin: Option<&Origin>,
    ) -> Result<(), Error> {
        self.paint_body_core(board, Some(logical), 0, radio_on, PaintTouch::Detached, false,
            &mut |bar, frame, displayed| {
                let mut page = SystemPage::primary(Some(frame), bar, buttons, Some(b"Sync"), hub_targets(displayed, interactive));
                page.canvas().paragraph(PAGE_LEFT, PAGE_BODY_TOP, Some(message), 24, PAGE_WIDTH, PAGE_BOTTOM);
                if let Some(origin) = origin {
                    newt_device_ui::draw_sync_origin(page.canvas(), origin.as_str());
                }
                if done { page.confirm_row(b"Done", || PAGE_BODY_TOP + 350); }
                interactive
            })
    }

    pub(crate) fn paint_hub_setup(&mut self, board: &mut Board<'_>, logical: &mut Frame, message: &[u8], done: bool) -> Result<(), Error> {
        let buttons = if done { SystemButtons::back_confirm(b"Back", Some(b"Done")) } else { SystemButtons::none() };
        self.paint_hub_notice(board, logical, message, buttons, false, done, true, None)
    }
    pub(crate) fn paint_hub_code(
        &mut self, board: &mut Board<'_>, logical: &mut Frame,
        control: &input::UiControl<'_>, phase: EditorPaint,
        digits: &[u8; 6], focus: Option<usize>,
    ) -> Result<(), Error> {
        debug_assert!(focus.is_some() || phase == EditorPaint::Enter);
        self.paint_hub_editor(board, logical, control, phase, &mut |bar, frame, targets| {
            let buttons = HubButtons::Code(focus).labels();
            let title: &[u8] = if focus.is_some() { b"Add this Newt" } else { b"Add another Newt" };
            let mut page = SystemPage::primary(Some(frame), bar, buttons, Some(title), targets);
            let prompt: &[u8] = if focus.is_some() { b"Enter the code from your main Newt." }
                else { b"On the other Newt, choose Settings, Sync, Add this Newt. Enter this code." };
            let canvas = page.canvas();
            canvas.paragraph(PAGE_LEFT, PAGE_BODY_TOP, Some(prompt), 24, PAGE_WIDTH, PAGE_BOTTOM);
            for (index, digit) in digits.iter().enumerate() {
                let x = 82 + index as i32 * 52 + if index >= 3 { 24 } else { 0 };
                code_character(canvas, x, b'0' + digit, focus == Some(index));
            }
            let hint: &[u8] = if focus.is_some() { b"Use - and + to change digits. Select moves forward. Press Done on the last digit." }
                else { b"Waiting for the other Newt. The code is valid for 10 minutes." };
            canvas.paragraph(PAGE_LEFT, PAGE_BODY_TOP + 210, Some(hint), 20, PAGE_WIDTH, PAGE_BOTTOM);
        })
    }

    pub(crate) fn paint_hub_keypad(
        &mut self, board: &mut Board<'_>, logical: &mut Frame,
        control: &input::UiControl<'_>, phase: EditorPaint,
        digits: &[u8; 6], len: usize,
    ) -> Result<(), Error> {
        if !frame::INPUT_CAPS.touch_first() {
            return Ok(());
        }
        const BOX_Y: i32 = PAGE_BODY_TOP + 54;
        const BOX_W: i32 = 64;
        const BOX_H: i32 = 72;
        const BOX_X: [i32; 6] = [46, 120, 194, 294, 368, 442];
        const KEY_TOP: i32 = PAGE_BODY_TOP + 154;
        const KEY_W: i32 = 152;
        const KEY_H: i32 = 72;
        const KEY_GAP: i32 = 12;
        const HALF_GAP: i32 = KEY_GAP / 2;
        const KEYS: [(&[u8], u8); 12] = [
            (b"1", 1), (b"2", 2), (b"3", 3),
            (b"4", 4), (b"5", 5), (b"6", 6),
            (b"7", 7), (b"8", 8), (b"9", 9),
            (b"Clear", KEYPAD_CLEAR), (b"0", 0), (b"Delete", KEYPAD_DELETE),
        ];
        const DONE_RECT: Card = Card { x: PAGE_LEFT, y: PAGE_BODY_TOP + 504, width: PAGE_WIDTH, height: 68 };

        let len = len.min(digits.len());
        self.paint_hub_editor(board, logical, control, phase, &mut |bar, frame, targets| {
            let mut page = SystemPage::primary(Some(frame), bar, SystemButtons::back_only(b"Back"), Some(b"Add this Newt"), targets);
            {
                let canvas = page.canvas();
                canvas.text(PAGE_LEFT, PAGE_BODY_TOP + 8, Some(b"Enter the code from your main Newt."), 21, false, PAGE_WIDTH, true);
                for (i, &x) in BOX_X.iter().enumerate() {
                    canvas.panel(x, BOX_Y, BOX_W, BOX_H);
                    if i < len {
                        let byte = [b'0' + digits[i]];
                        draw_centered_text(canvas, Card { x, y: BOX_Y, width: BOX_W, height: BOX_H }, &byte, 36, true);
                    } else if i == len {
                        draw_active_digit_frame(canvas, x, BOX_Y, BOX_W, BOX_H);
                    }
                }
            }
            for (slot, &(label, key)) in KEYS.iter().enumerate() {
                let col = (slot % 3) as i32;
                let row = (slot / 3) as i32;
                let x = PAGE_LEFT + col * (KEY_W + KEY_GAP);
                let y = KEY_TOP + row * (KEY_H + KEY_GAP);
                let visual = Card { x, y, width: KEY_W, height: KEY_H };
                let (pixels, bold) = if key <= 9 { (32, true) } else { (21, false) };
                {
                    let canvas = page.canvas();
                    canvas.panel(x, y, KEY_W, KEY_H);
                    draw_centered_text(canvas, visual, label, pixels, bold);
                }
                let hit = Card { x: x - HALF_GAP, y: y - HALF_GAP, width: KEY_W + KEY_GAP, height: KEY_H + KEY_GAP };
                page.record_target(hit, Action::Activate, Some(key));
            }
            if len == digits.len() {
                page.touch_button(DONE_RECT, b"Done", ButtonStyle::Filled, Action::Activate, Some(KEYPAD_DONE));
            } else {
                let canvas = page.canvas();
                draw_muted_panel(canvas, DONE_RECT);
                draw_centered_text(canvas, DONE_RECT, b"Enter 6 digits", 24, false);
            }
        })
    }

    #[expect(clippy::too_many_arguments, reason = "explicit group state without allocation")]
    pub(crate) fn paint_hub_paper_code(
        &mut self, board: &mut Board<'_>, logical: &mut Frame,
        control: &input::UiControl<'_>, phase: EditorPaint,
        group: usize, chars: &[u8], focus: usize, bad_group: bool,
    ) -> Result<(), Error> {
        let last = group == 15 && focus + 1 == chars.len();
        let mut prompt = *b"Enter your Recovery Backup code (group 00 of 16).";
        let g = (group + 1) as u8;
        prompt[39] = b'0' + (g / 10);
        prompt[40] = b'0' + (g % 10);
        let mut bad = *b"Check group 00 and try again.";
        bad[12] = prompt[39];
        bad[13] = prompt[40];
        self.paint_hub_editor(board, logical, control, phase, &mut |bar, frame, targets| {
            let buttons = HubButtons::PaperCode { last }.labels();
            let mut page = SystemPage::primary(Some(frame), bar, buttons, Some(b"Recovery Backup code"), targets);
            let canvas = page.canvas();
            canvas.paragraph(PAGE_LEFT, PAGE_BODY_TOP, Some(&prompt), 24, PAGE_WIDTH, PAGE_BOTTOM);
            for (index, &ch) in chars.iter().enumerate() {
                let x = 82 + index as i32 * 52;
                code_character(canvas, x, ch, focus == index);
            }
            let hint: &[u8] = if bad_group {
                &bad
            } else if frame::INPUT_CAPS.touch_first() {
                b"Use - and + to change the highlighted character. Tap Next or Done."
            } else {
                b"Use - and + to pick letters or numbers. Select moves forward."
            };
            canvas.paragraph(PAGE_LEFT, PAGE_BODY_TOP + 210, Some(hint), 20, PAGE_WIDTH, PAGE_BOTTOM);
            editor_controls(&mut page, last);
        })
    }
    pub(crate) fn paint_hub_online(&mut self, board: &mut Board<'_>, logical: &mut Frame,
        message: &[u8], origin: Option<&Origin>, cancellable: bool,
    ) -> Result<(), Error> {
        let buttons = if cancellable { SystemButtons::back_only(b"Back") } else { SystemButtons::none() };
        self.paint_hub_notice(board, logical, message, buttons, true, false, false, origin)
    }

    pub(crate) fn paint_hub_progress(&mut self, board: &mut Board<'_>, logical: &mut Frame, message: &[u8], radio_on: bool) -> Result<(), Error> {
        self.paint_hub_notice(board, logical, message, SystemButtons::none(), radio_on, false, false, None)
    }

    pub(crate) fn paint_hub_wait(&mut self, board: &mut Board<'_>, logical: &mut Frame,
        message: &[u8], origin: Option<&Origin>,
    ) -> Result<(), Error> {
        let buttons = SystemButtons::back_only(b"Back");
        self.paint_hub_notice(board, logical, message, buttons, false, false, true, origin)
    }
    pub(crate) fn paint_remove(&mut self, board: &mut Board<'_>, frame: &mut Frame, labels: &[[u8; 9]],
        focus: usize, confirmation: bool) -> Result<(), Error> {
        self.paint_hub_body(board, frame, PaintTouch::Detached, false, &mut |bar, frame, targets| {
            let buttons = HubButtons::Remove { focus, count: labels.len(), confirmation }.labels();
            let mut page = SystemPage::primary(Some(frame), bar, buttons, Some(b"Remove a Newt"), targets);
            if confirmation {
                // Name the target, never "this Newt": the reader holds the main Newt.
                let label = &labels[focus];
                let mut message = *b"Newt 0000 will lose access to Newt Hub. Its places stay on it.";
                message[..9].copy_from_slice(label);
                let mut action = *b"Remove Newt 0000";
                action[7..].copy_from_slice(label);
                page.canvas().center(PAGE_BODY_TOP + 70, Some(label), 34, true);
                page.canvas().paragraph(PAGE_LEFT, PAGE_BODY_TOP + 150, Some(&message), 24, PAGE_WIDTH, PAGE_BOTTOM);
                page.confirm_row(&action, || PAGE_BODY_TOP + 320);
            } else {
                page.canvas().paragraph(PAGE_LEFT, PAGE_BODY_TOP,
                    Some(b"Match the tag shown on the other Newt's Sync page."),
                    24, PAGE_WIDTH, PAGE_BOTTOM);
                let list = PageList::new(PAGE_BODY_TOP + 76, labels.len() as u32, Some(focus as u32));
                for (index, label) in labels.iter().enumerate() {
                    page.list_row(list, index as u32, ListRow {
                        label,
                        end: RowEnd::Opens,
                        target: index as u8,
                        rule: frame::INPUT_CAPS.touch_first() && index == 0,
                    });
                }
            }
            true
        })
    }
    pub(crate) fn paint_legacy_recovery(&mut self, board: &mut Board<'_>, frame: &mut Frame, label: &[u8; 9]) -> Result<(), Error> {
        self.paint_hub_body(board, frame, PaintTouch::Detached, false, &mut |bar, frame, targets| {
            let buttons = HubButtons::LegacyRecovery.labels();
            let mut page = SystemPage::primary(Some(frame), bar, buttons, Some(b"Remove a Newt"), targets);
            page.canvas().center(PAGE_BODY_TOP + 70, Some(label), 34, true);
            const NAMED: usize = b"An earlier removal did not finish. Choose Yes to clear it and restore Sync. ".len();
            let mut message = *b"An earlier removal did not finish. Choose Yes to clear it and restore Sync. Newt 0000 may lose access to Newt Hub; its places stay on it.";
            message[NAMED..NAMED + 9].copy_from_slice(label);
            page.canvas().paragraph(PAGE_LEFT, PAGE_BODY_TOP + 150, Some(&message), 24, PAGE_WIDTH, PAGE_BOTTOM);
            page.confirm_row(b"Yes", || PAGE_BODY_TOP + 365);
            true
        })
    }
    /// `same` is the focused choice, or `None` after Same is chosen. The
    /// numbers stay up then, so the reader can still check the other Newt.
    pub(crate) fn paint_hub_comparison(
        &mut self, board: &mut Board<'_>, logical: &mut Frame, digits: [u16; 3], same: Option<bool>, first: bool,
    ) -> Result<(), Error> {
        let mut numbers = *b"0000   0000   0000";
        for (start, number) in [0, 7, 14].into_iter().zip(digits) {
            numbers[start..start + 4].copy_from_slice(&newt_device_ui::sync_digits(number));
        }
        self.paint_hub_body(board, logical, PaintTouch::Detached, false, &mut |bar, frame, targets| {
            let buttons = HubButtons::Compare(same).labels();
            let title = if frame::INPUT_CAPS.touch_first() { None } else { Some(b"Compare numbers".as_slice()) };
            let mut page = SystemPage::primary(Some(frame), bar, buttons, title, targets);
            if frame::INPUT_CAPS.touch_first() {
                // Keep generous breathing room between `< Back` and the wider title.
                let label = b"Compare numbers";
                let width = newt_ui_canvas::text_width(Some(label), 32, true);
                let right = PAGE_LEFT + PAGE_WIDTH;
                let x = (160 + (right - 160 - width).max(0) / 2).max(160);
                page.canvas().text(x, PAGE_TITLE_TOP, Some(label), 32, true, right - x, true);
            }
            page.canvas().paragraph(
                PAGE_LEFT, PAGE_BODY_TOP, Some(b"Do both Newts show these numbers?"),
                24, PAGE_WIDTH, PAGE_BOTTOM,
            );
            page.canvas().center(PAGE_BODY_TOP + 100, Some(&numbers), 39, true);
            if let Some(same) = same {
                if frame::INPUT_CAPS.touch_first() {
                    let top = PAGE_BODY_TOP + 208;
                    let half = (PAGE_WIDTH - 16) / 2;
                    let shows_focus = page.canvas().shows_navigation_focus();
                    let style = |focused: bool| if shows_focus && focused { ButtonStyle::Filled } else { ButtonStyle::Outline };
                    page.touch_button(Card { x: PAGE_LEFT, y: top, width: half, height: 56 }, b"Same", style(same), Action::Activate, Some(0));
                    page.touch_button(Card { x: PAGE_LEFT + half + 16, y: top, width: half, height: 56 }, b"Different", style(!same), Action::Activate, Some(1));
                } else {
                    let list = PageList::new(PAGE_BODY_TOP + 195, 2, Some(u32::from(!same)));
                    page.list_row(list, 0, ListRow { label: b"Same", end: RowEnd::None, target: 0, rule: false });
                    page.list_row(list, 1, ListRow { label: b"Different", end: RowEnd::None, target: 1, rule: false });
                }
                let note_y = if frame::INPUT_CAPS.touch_first() { PAGE_BODY_TOP + 296 } else { PAGE_BODY_TOP + 345 };
                page.canvas().paragraph(
                    PAGE_LEFT, note_y, Some(b"Choose on both within 10 minutes."),
                    20, PAGE_WIDTH, PAGE_BOTTOM,
                );
            } else {
                page.canvas().paragraph(
                    PAGE_LEFT, PAGE_BODY_TOP + 195, Some(b"Confirmed. Waiting for the other Newt..."),
                    24, PAGE_WIDTH, PAGE_BOTTOM,
                );
            }
            first
        })
    }
}
