// SPDX-License-Identifier: MIT
//! Lower navigation bar and button contract for the dedicated Reading history screen.
#![forbid(unsafe_code)]

use crate::{SystemButtons, SystemPage, UiCanvas, stats::StatsAvailability, text, width};
use newt_core::{
    app::Action,
    reading_history::{HistoryMode, HistoryTap, HistoryView, HistoryVisit},
};
use newt_system_ui::{
    ActionSet, ButtonContract, Card, HitTargetSink, PAGE_BOTTOM, PAGE_LEFT, PAGE_WIDTH,
};

pub(super) const TOUCH: bool = newt_core::frame::INPUT_CAPS.touch_first();
pub(super) const NAV_RULE_Y: i32 = if TOUCH { PAGE_BOTTOM - 62 } else { PAGE_BOTTOM - 54 };
const NAV_HEIGHT: i32 = 64;
const SAFE_LEFT: i32 = if TOUCH { PAGE_LEFT - 12 } else { PAGE_LEFT };
const SAFE_RIGHT: i32 = if TOUCH { PAGE_LEFT + PAGE_WIDTH + 12 } else { PAGE_LEFT + PAGE_WIDTH };
const STEP_WIDTH: i32 = 98;
const STEP_GAP: i32 = 8;
const DIVIDER_GAP: i32 = 4;

/// Hardware bottom-bar buttons for the dedicated Reading history screen.
pub fn history_buttons(visit: &HistoryVisit, availability: StatsAvailability) -> SystemButtons<'static> {
    if availability != StatsAvailability::Ready {
        return SystemButtons::back_only(b"Back");
    }
    if visit.mode == HistoryMode::Dates {
        return SystemButtons::explicit(
            Some(b"Views"),
            visit.can_toggle().then_some(if visit.rings() { b"Map".as_slice() } else { b"Rings" }),
            visit.can_step_earlier().then_some(b"Earlier".as_slice()),
            visit.can_step_later().then_some(b"Later".as_slice()),
        );
    }
    SystemButtons::explicit(
        Some(b"Back"),
        (!TOUCH && visit.can_enter_dates()).then_some(b"Dates".as_slice()),
        visit.view.previous().map(|_| b"Prev".as_slice()),
        visit.view.next().map(|_| b"Next".as_slice()),
    )
}

/// Button contract binding `history_buttons` to `HistoryVisit::dispatch`.
pub fn history_contract(visit: &HistoryVisit, availability: StatsAvailability) -> ButtonContract<'static> {
    ButtonContract::from_buttons(history_buttons(visit, availability), ActionSet::SYSTEM_SLEEP)
}

fn view_label(view: HistoryView) -> &'static [u8] {
    match view {
        HistoryView::AllTime => b"All time",
        HistoryView::Days => b"Days",
        HistoryView::Month => b"Month",
        HistoryView::Year => b"Year",
        HistoryView::TimeOfDay => b"Time of day",
    }
}

fn draw_chevron_left(c: &mut UiCanvas<'_>, tip_x: i32, mid_y: i32) {
    c.line(tip_x + 7, mid_y - 7, tip_x, mid_y, 2, true);
    c.line(tip_x, mid_y, tip_x + 7, mid_y + 7, 2, true);
}

pub(super) fn draw_chevron_right(c: &mut UiCanvas<'_>, tip_x: i32, mid_y: i32) {
    c.line(tip_x - 7, mid_y - 7, tip_x, mid_y, 2, true);
    c.line(tip_x, mid_y, tip_x - 7, mid_y + 7, 2, true);
}

/// Dedicated A4 All time -> Time of day row at y [476, 540) per Section 2.
pub(super) fn draw_all_time_periods_row<T: HitTargetSink>(page: &mut SystemPage<'_, T>) {
    if !TOUCH { return; }
    let row = Card { x: PAGE_LEFT, y: 476, width: PAGE_WIDTH, height: 64 };
    page.canvas().rect(row.x, row.y, row.width, 1, true);
    page.canvas().rect(row.x, row.y + row.height - 1, row.width, 1, true);
    text(page.canvas(), row.x, row.y + 21, b"Time of day", 21, true, row.width - 24);
    draw_chevron_right(page.canvas(), row.x + row.width - 10, row.y + row.height / 2);
    page.record_target(row, Action::Activate, Some(HistoryTap::View(HistoryView::TimeOfDay).index()));
}

pub(super) fn draw_lower_nav<T: HitTargetSink>(page: &mut SystemPage<'_, T>, visit: &HistoryVisit) {
    page.canvas().rect(PAGE_LEFT, NAV_RULE_Y, PAGE_WIDTH, 1, true);
    if TOUCH { draw_a4_nav(page, visit); } else { draw_x3_nav(page.canvas(), visit); }
}

fn draw_a4_nav<T: HitTargetSink>(page: &mut SystemPage<'_, T>, visit: &HistoryVisit) {
    let (text_y, mid_y) = (NAV_RULE_Y + 21, NAV_RULE_Y + 32);
    use HistoryView::*;
    let views = match visit.view {
        Days => [Month, Year, AllTime],
        Month => [Days, Year, AllTime],
        Year => [Days, Month, AllTime],
        AllTime => [Days, Month, Year],
        TimeOfDay => [Days, Year, AllTime],
    };
    let dated = matches!(visit.view, Days | Month | Year);
    let inset = if dated { STEP_WIDTH + STEP_GAP } else { 0 };
    let left = SAFE_LEFT + inset;
    let available = SAFE_RIGHT - inset - left;
    if dated {
        if visit.can_step_earlier() {
            let rect = Card { x: SAFE_LEFT, y: NAV_RULE_Y, width: STEP_WIDTH, height: NAV_HEIGHT };
            draw_chevron_left(page.canvas(), SAFE_LEFT + 12, mid_y);
            text(page.canvas(), SAFE_LEFT + 28, text_y, b"Earlier", 19, false, STEP_WIDTH - 28);
            page.record_target(rect, Action::Activate, Some(HistoryTap::Earlier.index()));
        }
        if visit.can_step_later() {
            let rect = Card { x: SAFE_RIGHT - STEP_WIDTH, y: NAV_RULE_Y, width: STEP_WIDTH, height: NAV_HEIGHT };
            let lw = width(b"Later", 19, false);
            text(page.canvas(), SAFE_RIGHT - 28 - lw, text_y, b"Later", 19, false, lw);
            draw_chevron_right(page.canvas(), SAFE_RIGHT - 12, mid_y);
            page.record_target(rect, Action::Activate, Some(HistoryTap::Later.index()));
        }
    }
    for (i, view) in views.into_iter().enumerate() {
        let i = i as i32;
        let divider = left + available * i / 3;
        if i != 0 { page.canvas().rect(divider, NAV_RULE_Y + 22, 1, 19, true); }
        let x = divider + if i == 0 { 0 } else { DIVIDER_GAP };
        let end = left + available * (i + 1) / 3 - if i == 2 { 0 } else { DIVIDER_GAP };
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
    let mut x = PAGE_LEFT;
    for (i, view) in HistoryView::ALL.iter().enumerate() {
        let w = [72, 88, 72, 102, PAGE_WIDTH - 334][i];
        let active = *view == visit.view;
        let label = view_label(*view);
        let lw = width(label, 19, active).min(w);
        if active { c.rect(x + 8, NAV_RULE_Y, w - 16, 4, true); }
        text(c, x + (w - lw) / 2, text_y, label, 19, active, lw);
        x += w;
    }
}
