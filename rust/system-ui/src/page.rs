// SPDX-License-Identifier: MIT
//! Primary pages: white paper under the
//! header, a title band with an unboxed Back on touch, and full-width list rows.
use crate::{
    Action, Area, ButtonSlot, Card, Frame, HitTargetSink, HomePlane, SystemBar, SystemButtons, SystemPage, UiCanvas,
    WIDTH, draw_frosted_system_header, draw_system_footer, layout::{self, PageLayout}, shell::BACK_FONT,
};
use newt_ui_canvas::atlas;

/// The primary canvas bounds for painters that release the canvas during I/O.
pub const PAGE_CLIP: Card = layout::PAGE.clip;
/// The page's text column; rows and targets span the safe width beyond it.
/// Floating cards are for modals only.
pub const PAGE_LEFT: i32 = layout::PAGE.left;
pub const PAGE_WIDTH: i32 = layout::PAGE.width;
/// Where a primary page's 32 px title starts; a page without one may draw its own there.
pub const PAGE_TITLE_TOP: i32 = layout::PAGE.title_top;
/// The widest one-line title; Back may narrow it on touch.
pub const PAGE_TITLE_WIDTH: i32 = layout::PAGE.title_width;
/// Where a primary page's body starts under its title band.
pub const PAGE_BODY_TOP: i32 = layout::PAGE.body_top;
/// Where a primary page's text must end.
pub const PAGE_BOTTOM: i32 = layout::PAGE.bottom;
const _: () = assert!(
    layout::PAGE.clip.x >= 0
        && layout::PAGE.clip.y == layout::SHELL.bar_bottom
        && layout::PAGE.clip.x + layout::PAGE.clip.width <= WIDTH as i32
        && layout::PAGE.clip.y + layout::PAGE.clip.height <= layout::SHELL.footer_top
        && PAGE_LEFT >= layout::PAGE.clip.x
        && PAGE_WIDTH > 0
        && PAGE_LEFT + PAGE_WIDTH <= layout::PAGE.clip.x + layout::PAGE.clip.width
        && PAGE_BODY_TOP < PAGE_BOTTOM
);

const PAGE_AREA: Area = Area { clip: PAGE_CLIP, left: PAGE_LEFT, width: PAGE_WIDTH };

impl<'a> SystemPage<'a> {
    /// Draw a primary page: white paper under the header, the title band, and
    /// Back in that band where no rail labels it. The caller starts the generation.
    pub fn primary<T: HitTargetSink>(
        frame: Option<&'a mut Frame>,
        bar: &SystemBar,
        buttons: SystemButtons<'_>,
        title: Option<&[u8]>,
        mut targets: T,
    ) -> SystemPage<'a, T> {
        let has_back = buttons.shows(ButtonSlot::Back);
        // One drawing body serves both sinks, as in `collect`.
        let canvas = if T::COLLECTS_TARGETS {
            Self::draw_primary(frame, bar, buttons, title, has_back, &mut targets)
        } else {
            Self::draw_primary(frame, bar, buttons, title, has_back, &mut ())
        };
        SystemPage { canvas, targets, area: PAGE_AREA }
    }

    fn draw_primary(
        mut frame: Option<&'a mut Frame>,
        bar: &SystemBar,
        buttons: SystemButtons<'_>,
        title: Option<&[u8]>,
        has_back: bool,
        targets: &mut impl HitTargetSink,
    ) -> UiCanvas<'a> {
        if let Some(frame) = frame.as_deref_mut() {
            // Paper under the header; the footer and any drawer paint over it.
            frame[layout::SHELL.bar_bottom as usize * (WIDTH / 8)..].fill(0);
        }
        draw_frosted_system_header(bar, HomePlane::Monochrome, frame.as_deref_mut());
        draw_system_footer(frame.as_deref_mut(), buttons, HomePlane::Monochrome);
        let mut canvas = UiCanvas::portrait(frame).with_modality(bar.modality);
        let c = PAGE_CLIP;
        canvas.clip(c.x, c.y, c.width, c.height);
        draw_primary_title(&mut canvas, &layout::PAGE, title, has_back, targets);
        canvas
    }
}

impl<Targets: HitTargetSink> SystemPage<'_, Targets> {
    /// One row of a primary-page list. The row and its target span the safe
    /// width; its text sits in the page column. With navigation focus the
    /// focused row is solid black; touch shows no focus.
    pub fn list_row(&mut self, list: PageList, index: u32, row: ListRow<'_>) {
        let Area { clip, left, width } = self.area;
        let top = list.row_top(index);
        let shows_focus = self.canvas.shows_navigation_focus();
        let black = shows_focus && list.focus == Some(index);
        if layout::SHELL.touch_actions && matches!(row.end, RowEnd::Action) {
            let inset_y = if list.pitch >= 52 { 4 } else { 2 };
            let button = Card { x: left, y: top + inset_y, width, height: list.pitch - inset_y * 2 };
            let style = if black { crate::ButtonStyle::Filled } else { crate::ButtonStyle::Outline };
            crate::draw_touch_button(&mut self.canvas, button, row.label, style);
        } else {
            let after_black = shows_focus && index > 0 && list.focus == Some(index - 1);
            let c = &mut self.canvas;
            if black {
                c.rect(left, top, width, list.pitch, true);
            } else if row.rule && !after_black {
                c.rect(left, top, width, 1, true);
            }
            let baseline = top + list.pitch / 2 + 8;
            let mut text_right = left + width - LIST_TEXT_INSET;
            let value = match row.end {
                RowEnd::Value(value) => Some((value, LIST_PIXELS)),
                RowEnd::Quiet(value) => Some((value, QUIET_PIXELS)),
                RowEnd::Opens if layout::SHELL.touch_actions => {
                    let (x, y) = (left + width - CHEVRON_INSET, top + list.pitch / 2);
                    c.line(x - CHEVRON_WIDTH, y - CHEVRON_HALF, x, y, 2, !black);
                    c.line(x, y, x - CHEVRON_WIDTH, y + CHEVRON_HALF, 2, !black);
                    text_right = x - CHEVRON_WIDTH - LIST_TEXT_INSET;
                    None
                }
                RowEnd::Opens | RowEnd::Action | RowEnd::None => None,
            };
            if let Some((value, pixels)) = value {
                let value_width = newt_ui_canvas::text_width(Some(value), pixels, false)
                    .min(text_right - left - LIST_TEXT_INSET);
                let x = text_right - value_width;
                c.text(x, baseline - pixels as i32, Some(value), pixels, false, value_width, !black);
                text_right = x - LIST_TEXT_INSET;
            }
            let x = left + LIST_TEXT_INSET;
            c.text(x, baseline - LIST_PIXELS as i32, Some(row.label), LIST_PIXELS, black, text_right - x, !black);
        }
        let rect = Card { x: clip.x, y: top, width: clip.width, height: list.pitch };
        self.targets.record(clip, rect, Action::Activate, Some(row.target));
    }
}

const LIST_PIXELS: u32 = 21;
const QUIET_PIXELS: u32 = 18;
/// Label and value inset from the column's edges.
const LIST_TEXT_INSET: i32 = 11;
/// The touch chevron: its tip this far inside the column, `2 * CHEVRON_HALF` tall.
const CHEVRON_INSET: i32 = 10;
const CHEVRON_WIDTH: i32 = 7;
const CHEVRON_HALF: i32 = 8;
/// The tallest and shortest list pitch: short lists stay calm, and a list too
/// long for the page keeps rows a finger tall and clips like a long card.
const LIST_MAX_PITCH: i32 = 56;
const LIST_MIN_PITCH: i32 = 44;
/// Room under a list for a two-line 21 px note and its gap.
pub const LIST_NOTE_SPACE: i32 = LIST_NOTE_GAP + 30 + 26;
const LIST_NOTE_GAP: i32 = 10;

/// How a list row ends on its right.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowEnd<'a> {
    None,
    /// The row's current value, such as a time zone.
    Value(&'a [u8]),
    /// A value the row cannot change, such as no other firmware: drawn smaller.
    Quiet(&'a [u8]),
    /// The row opens a page or an action: a chevron on touch, nothing beside buttons.
    Opens,
    /// A standalone action row in a list: a rounded touch button on touch-first
    /// devices, plain list row beside physical buttons.
    Action,
}

impl RowEnd<'_> {
    /// Resolves to `RowEnd::Action` on touch-first devices and `RowEnd::None` on
    /// button-rail devices so button-only firmware pays zero code-size cost.
    pub const ACTION: Self = if layout::SHELL.touch_actions { Self::Action } else { Self::None };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ListRow<'a> {
    pub label: &'a [u8],
    pub end: RowEnd<'a>,
    /// The focus index its target activates.
    pub target: u8,
    /// A 1 px rule above the row starts a group.
    pub rule: bool,
}

/// Where a primary-page list's rows sit: every row the same pitch, as tall as
/// the list fits above the page bottom less `LIST_NOTE_SPACE`. The note room is
/// kept even with no note showing, so a notice or a first button press never
/// moves rows under a finger.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageList {
    top: i32,
    pitch: i32,
    focus: Option<u32>,
}

impl PageList {
    pub const fn new(top: i32, count: u32, focus: Option<u32>) -> Self {
        let room = PAGE_BOTTOM - top - LIST_NOTE_SPACE;
        let pitch = if count == 0 { LIST_MAX_PITCH } else { room / count as i32 };
        let pitch = if pitch > LIST_MAX_PITCH {
            LIST_MAX_PITCH
        } else if pitch < LIST_MIN_PITCH {
            LIST_MIN_PITCH
        } else {
            pitch
        };
        Self { top, pitch, focus }
    }
    pub const fn row_top(self, index: u32) -> i32 {
        self.top + index as i32 * self.pitch
    }
    /// Where a note under the first `count` rows starts.
    pub const fn note_top(self, count: u32) -> i32 {
        self.row_top(count) + LIST_NOTE_GAP
    }
}

/// The typographic Back in a primary page's title band: a chevron and the
/// word, no box. Offsets are from the target's top-left.
const PAGE_BACK_CHEVRON_X: i32 = 13;
const PAGE_BACK_CHEVRON_MIDDLE: i32 = 24;
const PAGE_BACK_CHEVRON_HALF: i32 = 8;
const PAGE_BACK_LABEL_X: i32 = 32;
const PAGE_BACK_BASELINE: i32 = 32;
const PAGE_TITLE_PIXELS: u32 = 32;

fn draw_primary_title(
    canvas: &mut UiCanvas<'_>,
    page: &PageLayout,
    title: Option<&[u8]>,
    has_back: bool,
    targets: &mut impl HitTargetSink,
) {
    if let (Some(back), Some(back_hit), true) = (page.back, page.back_hit, has_back) {
        let (x, y) = (back.x + PAGE_BACK_CHEVRON_X, back.y + PAGE_BACK_CHEVRON_MIDDLE);
        let half = PAGE_BACK_CHEVRON_HALF;
        canvas.line(x + half, y - half, x, y, 2, true);
        canvas.line(x, y, x + half, y + half, 2, true);
        let top = back.y + PAGE_BACK_BASELINE - BACK_FONT as i32;
        let label_width = back.width - PAGE_BACK_LABEL_X;
        canvas.text(back.x + PAGE_BACK_LABEL_X, top, Some(b"Back"), BACK_FONT, false, label_width, true);
        targets.record(back_hit, back_hit, Action::Back, None);
    }
    let fits = atlas::text_width(title, PAGE_TITLE_PIXELS, true).min(page.title_width);
    let left = match page.title_centre {
        Some(centre) => (centre - fits / 2).max(page.title_left),
        None => page.title_left,
    };
    let width = page.title_left + page.title_width - left;
    if width > 0 {
        canvas.text(left, page.title_top, title, PAGE_TITLE_PIXELS, true, width, true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{FRAME_BYTES, HitTarget, HitTargets, LayoutRect};
    use newt_core::frame::SCREEN;

    #[test]
    fn primary_list_rows_and_their_targets_span_the_safe_width() {
        let mut frame = [0; FRAME_BYTES];
        let mut targets = HitTargets::<4>::new(SCREEN);
        let list = PageList::new(PAGE_BODY_TOP, 3, Some(0));
        let mut page = SystemPage::primary(Some(&mut frame), &SystemBar::default(), SystemButtons::none(), None, &mut targets);
        page.list_row(list, 0, ListRow { label: b"First", end: RowEnd::Opens, target: 7, rule: false });
        page.list_row(list, 1, ListRow { label: b"Quiet", end: RowEnd::Quiet(b"None"), target: 8, rule: true });
        page.list_row(list, 2, ListRow { label: b"Third", end: RowEnd::Value(b"On"), target: 9, rule: true });
        let clip = layout::PAGE.clip;
        let row = |index: u32, focus: u8| HitTarget::new(
            LayoutRect {
                left: clip.x as u16,
                top: list.row_top(index) as u16,
                right: (clip.x + clip.width) as u16,
                bottom: list.row_top(index + 1) as u16,
            },
            Action::Activate,
            Some(focus),
        );
        assert_eq!(targets.as_slice(), &[row(0, 7), row(1, 8), row(2, 9)]);

        let ink = |x: i32, y: i32| frame[(y as usize * WIDTH + x as usize) / 8] & (0x80 >> (x % 8)) != 0;
        // Button focus fills its row across the column; text inside it is white.
        let (top, pitch) = (list.row_top(0), list.row_top(1) - list.row_top(0));
        assert!(ink(PAGE_LEFT, top) && ink(PAGE_LEFT + PAGE_WIDTH - 1, top + pitch - 1));
        assert!(!ink(PAGE_LEFT - 1, top + 1) && !ink(PAGE_LEFT + PAGE_WIDTH, top + 1));
        assert!((top..top + pitch).any(|y| (PAGE_LEFT..PAGE_LEFT + 100).any(|x| !ink(x, y))));
        // The rule under a focused row would thicken it, so it is left out; later rules draw.
        let interior = PAGE_LEFT + PAGE_WIDTH / 2;
        assert!(!ink(interior, list.row_top(1)));
        assert!(ink(interior, list.row_top(2)));
    }

    #[test]
    fn list_pitch_fits_the_page_between_finger_and_calm_bounds() {
        // Rows stay between a finger's height and a calm pitch; a list that fits
        // leaves its note's room below whether or not a note shows.
        for count in [1, 4, 10, 11, 40] {
            let list = PageList::new(PAGE_BODY_TOP, count, None);
            let pitch = list.row_top(1) - list.row_top(0);
            assert!((LIST_MIN_PITCH..=LIST_MAX_PITCH).contains(&pitch), "count={count} pitch={pitch}");
            assert!(list.row_top(count) <= PAGE_BOTTOM - LIST_NOTE_SPACE || pitch == LIST_MIN_PITCH, "count={count}");
        }
        // Keep room for a two-line note even one row beyond A4’s ten Settings rows.
        let rows = if layout::SHELL.touch_actions { 11 } else { 10 };
        let settings = PageList::new(PAGE_BODY_TOP, rows, None);
        assert!(settings.row_top(1) - settings.row_top(0) > LIST_MIN_PITCH);
        assert!(settings.note_top(rows) + 30 + 26 <= PAGE_BOTTOM);
    }

    #[test]
    fn primary_back_hit_covers_top_left_corner_without_overlapping_frontlight_grabber() {
        use crate::test_device::{A4, A4_CAPS};
        use newt_core::frame::{Insets, Screen};
        let a4 = Screen { safe: Insets { top: 24, right: 24, bottom: 8, left: 24 }, ..A4 };
        let shell = layout::ShellLayout::new(a4, A4_CAPS);
        let page = layout::PageLayout::new(shell, a4);
        let mut targets = HitTargets::<4>::new(a4);
        let mut frame = [0; FRAME_BYTES];
        let mut canvas = UiCanvas::new(Some(&mut frame), i32::from(a4.width), (FRAME_BYTES * 8 / usize::from(a4.width)) as i32);
        canvas.clip(page.clip.x, page.clip.y, page.clip.width, page.clip.height);
        draw_primary_title(&mut canvas, &page, Some(b"Settings"), true, &mut targets);
        assert_eq!(
            targets.as_slice(),
            &[HitTarget::new(LayoutRect { left: 0, top: 0, right: 128, bottom: 152 }, Action::Back, None)]
        );
        // Zero overlap with A4 frontlight grabber (x 196..356, y 0..48) or body (y >= 152).
        let back = targets.as_slice()[0].rect;
        assert!(back.right <= 196, "Back hit overlapped frontlight grabber");
        assert_eq!(back.bottom as i32, page.body_top);
        // Drawing pixels remain strictly inside the drawn Back region (x 24..128, y 88..152) and title.
        let width = usize::from(a4.width);
        let ink = |x: usize, y: usize| frame[(y * width + x) / 8] & (0x80 >> (x % 8)) != 0;
        for y in 0..88usize {
            for x in 0..128usize {
                assert!(!ink(x, y), "unexpected ink in header corner ({x}, {y})");
            }
        }
        for y in 88..152usize {
            for x in 0..24usize {
                assert!(!ink(x, y), "unexpected ink in left bezel strip ({x}, {y})");
            }
        }
    }
}
