// SPDX-License-Identifier: MIT
//! Lower navigation bar and button contract for the dedicated Reading history screen.
#![forbid(unsafe_code)]

use crate::{SystemButtons, SystemPage, UiCanvas, stats::StatsAvailability, text, width};
use newt_core::{
    app::Action,
    reading_history::{HistoryMode, HistoryTab, HistoryTap, HistoryView, HistoryVisit},
};
use newt_system_ui::{
    ActionSet, ButtonContract, ButtonSlot, Card, HitTargetSink, PAGE_BODY_TOP, PAGE_BOTTOM,
    PAGE_LEFT, PAGE_TITLE_TOP, PAGE_WIDTH,
};

pub(super) const TOUCH: bool = newt_core::frame::INPUT_CAPS.touch_first();
pub(super) const CONTENT_TOP: i32 = if TOUCH { 208 } else { 175 };
pub(super) const NAV_RULE_Y: i32 = if TOUCH { PAGE_BOTTOM - 62 } else { PAGE_BOTTOM - 54 };
const NAV_HEIGHT: i32 = 64;
const SAFE_LEFT: i32 = if TOUCH { PAGE_LEFT - 12 } else { PAGE_LEFT };
const SAFE_RIGHT: i32 = if TOUCH { PAGE_LEFT + PAGE_WIDTH + 12 } else { PAGE_LEFT + PAGE_WIDTH };
const STEP_WIDTH: i32 = 98;
const STEP_GAP: i32 = 8;
const DIVIDER_GAP: i32 = 4;

/// Hardware bottom-bar buttons for the dedicated Reading history screen.
#[inline(never)]
pub fn history_buttons(visit: &HistoryVisit, availability: StatsAvailability) -> SystemButtons<'static> {
    if availability != StatsAvailability::Ready {
        return SystemButtons::back_only(b"Back");
    }
    let request = visit.books_button().then_some(if visit.view == HistoryView::ByBook {
        b"Load".as_slice()
    } else { b"Books".as_slice() });
    if visit.mode == HistoryMode::Dates {
        return SystemButtons::explicit(
            Some(b"Views"),
            request.or_else(|| visit.can_toggle().then_some(if visit.rings() { b"Map".as_slice() } else { b"Rings" })),
            visit.can_step_earlier().then_some(b"Earlier".as_slice()),
            visit.can_step_later().then_some(b"Later".as_slice()),
        );
    }
    SystemButtons::explicit(
        Some(b"Back"),
        request.or_else(|| (!TOUCH && visit.can_enter_dates()).then_some(b"Dates".as_slice())),
        visit.view.previous().map(|_| b"Prev".as_slice()),
        visit.view.next().map(|_| b"Next".as_slice()),
    )
}

/// Button contract binding `history_buttons` to `HistoryVisit::dispatch_with_input`.
/// On X3 (`!TOUCH`), side keys (Up/Down) switch tabs even when a movement
/// slot is omitted from the bottom rail (e.g. Activity or Stats view endpoints).
pub fn history_contract(visit: &HistoryVisit, availability: StatsAvailability) -> ButtonContract<'static> {
    let buttons = history_buttons(visit, availability);
    let unlabeled = if availability == StatsAvailability::Ready && !TOUCH {
        ActionSet::SYSTEM_SLEEP
            .with_if(!buttons.shows(ButtonSlot::Previous), Action::Previous)
            .with_if(!buttons.shows(ButtonSlot::Next), Action::Next)
    } else {
        ActionSet::SYSTEM_SLEEP
    };
    ButtonContract::from_buttons(buttons, unlabeled)
}

#[inline(never)]
fn view_label(view: HistoryView) -> &'static [u8] {
    match view {
        HistoryView::AllTime => b"All time",
        HistoryView::Days => b"Days",
        HistoryView::Month => b"Month",
        HistoryView::Year => b"Year",
        HistoryView::TimeOfDay => b"Time of day",
        HistoryView::Habits => b"Habits",
        HistoryView::Activity => b"Activity",
        HistoryView::Compare => b"Compare",
        HistoryView::Annual => b"Annual",
        HistoryView::Monthly => b"Monthly",
        HistoryView::ByBook => b"By book",
    }
}

/// Top-level tabs and X3 side-key hint.
pub(super) fn draw_upper_tabs<T: HitTargetSink>(page: &mut SystemPage<'_, T>, visit: &HistoryVisit) {
    let active_tab = visit.tab();
    let rule_y = if TOUCH { 206 } else { 174 };
    let tab_top = PAGE_BODY_TOP;
    let tab_h = CONTENT_TOP - tab_top;
    let text_y = tab_top + if TOUCH { 18 } else { 14 };
    if !TOUCH {
        let hint = b"Side keys change tabs";
        let hw = width(hint, 16, false);
        text(page.canvas(), PAGE_LEFT + PAGE_WIDTH - hw, PAGE_TITLE_TOP + 14, hint, 16, false, hw);
    }
    page.canvas().rect(PAGE_LEFT, rule_y, PAGE_WIDTH, 1, true);
    let (first, second) = if TOUCH { (152, 300) } else { (144, 286) };
    for (tab, label, tx0, tx1) in [
        (HistoryTab::Stats, b"Stats".as_slice(), SAFE_LEFT, first),
        (HistoryTab::Insights, b"Insights".as_slice(), first, second),
        (HistoryTab::Retrospectives, b"Retrospectives".as_slice(), second, SAFE_RIGHT),
    ] {
        let active = tab == active_tab;
        let (cx0, cx1) = (tx0.max(PAGE_LEFT), tx1.min(PAGE_LEFT + PAGE_WIDTH));
        let lw = width(label, 21, active).min(cx1 - cx0);
        text(page.canvas(), cx0 + (cx1 - cx0 - lw) / 2, text_y, label, 21, active, lw);
        if active {
            page.canvas().rect(cx0, rule_y - 3, cx1 - cx0, 4, true);
        } else if TOUCH {
            let rect = Card { x: tx0, y: tab_top, width: tx1 - tx0, height: tab_h };
            page.record_target(rect, Action::Activate, Some(HistoryTap::Tab(tab).index()));
        }
    }
}

#[inline(never)]
fn draw_chevron_left(c: &mut UiCanvas<'_>, tip_x: i32, mid_y: i32) {
    c.line(tip_x + 7, mid_y - 7, tip_x, mid_y, 2, true);
    c.line(tip_x, mid_y, tip_x + 7, mid_y + 7, 2, true);
}

#[inline(never)]
pub(super) fn draw_chevron_right(c: &mut UiCanvas<'_>, tip_x: i32, mid_y: i32) {
    c.line(tip_x - 7, mid_y - 7, tip_x, mid_y, 2, true);
    c.line(tip_x, mid_y, tip_x - 7, mid_y + 7, 2, true);
}

/// Dedicated A4 All time -> Time of day row at y [476, 540) per Section 2.
#[inline(never)]
pub(super) fn draw_all_time_periods_row<T: HitTargetSink>(page: &mut SystemPage<'_, T>) {
    if !TOUCH { return; }
    let row = Card { x: PAGE_LEFT, y: 476, width: PAGE_WIDTH, height: 64 };
    page.canvas().rect(row.x, row.y, row.width, 1, true);
    page.canvas().rect(row.x, row.y + row.height - 1, row.width, 1, true);
    text(page.canvas(), row.x, row.y + 21, b"Time of day", 21, true, row.width - 24);
    draw_chevron_right(page.canvas(), row.x + row.width - 10, row.y + row.height / 2);
    page.record_target(row, Action::Activate, Some(HistoryTap::View(HistoryView::TimeOfDay).index()));
}

#[inline(never)]
pub(super) fn draw_lower_nav<T: HitTargetSink>(page: &mut SystemPage<'_, T>, visit: &HistoryVisit) {
    page.canvas().rect(PAGE_LEFT, NAV_RULE_Y, PAGE_WIDTH, 1, true);
    if TOUCH { draw_a4_nav(page, visit); } else { draw_x3_nav(page.canvas(), visit); }
}

fn draw_a4_nav<T: HitTargetSink>(page: &mut SystemPage<'_, T>, visit: &HistoryVisit) {
    let (text_y, mid_y) = (NAV_RULE_Y + 21, NAV_RULE_Y + 32);
    use HistoryView::*;
    let dated = visit.view.dated();
    if dated {
        if visit.can_step_earlier() {
            let rect = Card { x: SAFE_LEFT, y: NAV_RULE_Y, width: STEP_WIDTH, height: NAV_HEIGHT };
            draw_chevron_left(page.canvas(), SAFE_LEFT + 12, mid_y);
            text(page.canvas(), SAFE_LEFT + 28, text_y, b"Earlier", 19, false, STEP_WIDTH - 28);
            page.record_scoped_target(rect, Action::Activate, Some(HistoryTap::Earlier.index()), visit.view as u8 + 1);
        }
        if visit.can_step_later() {
            let rect = Card { x: SAFE_RIGHT - STEP_WIDTH, y: NAV_RULE_Y, width: STEP_WIDTH, height: NAV_HEIGHT };
            let lw = width(b"Later", 19, false);
            text(page.canvas(), SAFE_RIGHT - 28 - lw, text_y, b"Later", 19, false, lw);
            draw_chevron_right(page.canvas(), SAFE_RIGHT - 12, mid_y);
            page.record_scoped_target(rect, Action::Activate, Some(HistoryTap::Later.index()), visit.view as u8 + 1);
        }
    }
    let views: &[HistoryView] = match visit.view {
        Days => &[Month, Year, AllTime],
        Month => &[Days, Year, AllTime],
        Year => &[Days, Month, AllTime],
        AllTime => &[Days, Month, Year],
        TimeOfDay => &[Days, Year, AllTime],
        Habits => &[Activity, Compare],
        Activity => &[Habits, Compare],
        Compare => &[Habits, Activity],
        Monthly => &[Annual, ByBook],
        Annual => &[Monthly, ByBook],
        ByBook => &[Annual, Monthly],
    };
    let inset = if dated { STEP_WIDTH + STEP_GAP } else { 0 };
    let left = SAFE_LEFT + inset;
    let available = SAFE_RIGHT - inset - left;
    let n = views.len() as i32;
    for (i, &view) in views.iter().enumerate() {
        let i = i as i32;
        let divider = left + available * i / n;
        if i != 0 { page.canvas().rect(divider, NAV_RULE_Y + 22, 1, 19, true); }
        // Four inert pixels on each side of the 1 px divider (`FINAL-STATS-UX-SPEC` §2).
        let x = divider + if i == 0 { 0 } else { 1 + DIVIDER_GAP };
        let end = left + available * (i + 1) / n - if i == n - 1 { 0 } else { DIVIDER_GAP };
        let rect = Card { x, y: NAV_RULE_Y, width: end - x, height: NAV_HEIGHT };
        let label = view_label(view);
        let lw = width(label, 19, true).min(rect.width);
        text(page.canvas(), rect.x + (rect.width - lw) / 2, text_y, label, 19, true, lw);
        page.record_target(rect, Action::Activate, Some(HistoryTap::View(view).index()));
    }
}

fn draw_x3_nav(c: &mut UiCanvas<'_>, visit: &HistoryVisit) {
    let (text_y, mid_y) = (NAV_RULE_Y + 18, NAV_RULE_Y + 29);
    if visit.mode == HistoryMode::Dates {
        let tw = width(b"Dates", 19, true);
        let tx = PAGE_LEFT + (PAGE_WIDTH - tw) / 2;
        c.rect(tx - 12, NAV_RULE_Y, tw + 24, 4, true);
        text(c, tx, text_y, b"Dates", 19, true, tw);
        if visit.can_step_earlier() {
            draw_chevron_left(c, PAGE_LEFT + 2, mid_y);
            text(c, PAGE_LEFT + 18, text_y, b"Earlier", 19, false, 100);
        }
        if visit.can_step_later() {
            let lw = width(b"Later", 19, false);
            text(c, PAGE_LEFT + PAGE_WIDTH - 18 - lw, text_y, b"Later", 19, false, lw);
            draw_chevron_right(c, PAGE_LEFT + PAGE_WIDTH - 2, mid_y);
        }
        return;
    }
    let group = visit.view.group();
    let mut x = PAGE_LEFT;
    for (i, view) in group.iter().enumerate() {
        let w = if group.len() == 5 { [72, 88, 72, 102, PAGE_WIDTH - 334][i] } else { PAGE_WIDTH / group.len() as i32 };
        let active = *view == visit.view;
        let label = view_label(*view);
        let lw = width(label, 19, active).min(w);
        if active { c.rect(x + 8, NAV_RULE_Y, w - 16, 4, true); }
        text(c, x + (w - lw) / 2, text_y, label, 19, active, lw);
        x += w;
    }
}
