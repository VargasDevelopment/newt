// SPDX-License-Identifier: MIT
//! Calendar marks share a fixed minute scale across all three layouts.
#![forbid(unsafe_code)]

use super::{Line, MONTHS, PAGE_LEFT, PAGE_WIDTH, TOUCH, month_name, nav};
use crate::{SystemPage, UiCanvas, text, width};
use newt_core::{
    app::Action,
    reading_history::{CalendarDay, HistoryCalendar, HistoryTap, HistoryVisit},
    reading_stats::MONTH_NONE,
    stats_graph_data::stats_weekday,
};
use newt_system_ui::{Card, HitTargetSink};
use newt_ui_canvas::{AnnularWedge, LIGHT_STIPPLE, MEDIUM_STIPPLE, Pattern, SOLID};

const MID: i32 = PAGE_LEFT + PAGE_WIDTH / 2;
const TOP: i32 = nav::CONTENT_TOP + 8;

fn centered(c: &mut UiCanvas<'_>, x: i32, y: i32, label: &[u8], size: u32, bold: bool) {
    let w = width(label, size, bold);
    text(c, x - w / 2, y, label, size, bold, w);
}

fn pattern(day: CalendarDay) -> &'static Pattern {
    match day {
        CalendarDay::UnderMinute | CalendarDay::Light => &LIGHT_STIPPLE,
        CalendarDay::Medium => &MEDIUM_STIPPLE,
        _ => &SOLID,
    }
}

fn mark(c: &mut UiCanvas<'_>, x: i32, y: i32, day: CalendarDay) {
    match day {
        CalendarDay::Blank => {}
        CalendarDay::Missing | CalendarDay::PreStart => {
            c.line(x - 4, y - 4, x + 4, y + 4, 1, true);
            c.line(x - 4, y + 4, x + 4, y - 4, 1, true);
        }
        CalendarDay::VerifiedZero => c.outline(x - 2, y - 2, 5, 5),
        _ => {
            for row in y - 8..y + 8 { c.span(row, x - 5, x + 6, pattern(day)); }
        }
    }
}

fn legend(c: &mut UiCanvas<'_>) {
    use CalendarDay::*;
    let y = nav::NAV_RULE_Y - 64;
    text(c, PAGE_LEFT, y, b"Minutes", 17, true, 90);
    for (dx, day, label) in [
        (105, VerifiedZero, "0"), (173, Light, "<20"), (266, Medium, "20-44"), (390, Heavy, "45+"),
    ] {
        mark(c, PAGE_LEFT + dx, y + 9, day);
        text(c, PAGE_LEFT + dx + 14, y, label.as_bytes(), 17, false, 68);
    }
    mark(c, PAGE_LEFT + 5, y + 41, Missing);
    text(c, PAGE_LEFT + 19, y + 32, b"No data", 17, false, 90);
    let hint = b"Days read count from 1 min";
    text(c, PAGE_LEFT + PAGE_WIDTH - width(hint, 17, false), y + 32, hint, 17, false, 250);
}

fn heatmap(c: &mut UiCanvas<'_>, data: &HistoryCalendar) {
    let pitch = if TOUCH { 22 } else { 24 };
    let first = nav::NAV_RULE_Y - 89 - pitch * 11;
    let x = PAGE_LEFT + PAGE_WIDTH - 428;
    for (day, label) in [(1,"1"), (5,"5"), (10,"10"), (15,"15"), (20,"20"), (25,"25"), (31,"31")] {
        centered(c, x + 14 * (day - 1), first - 32, label.as_bytes(), 16, true);
    }
    for (i, row) in data.rows.iter().enumerate() {
        let y = first + i as i32 * pitch;
        text(c, PAGE_LEFT, y - 9, MONTHS[i].as_bytes(), 17, false, 42);
        for (j, day) in row.days().enumerate() {
            mark(c, x + j as i32 * 14, y, day);
        }
    }
}

fn month(c: &mut UiCanvas<'_>, data: &HistoryCalendar) {
    let key = data.date.month_key();
    let offset = stats_weekday(data.date.day() + 1 - u16::from(data.date.ymd().2));
    let pitch = if offset + data.month_length() > 35 { 34 } else { 40 };
    let x = |i: usize| PAGE_LEFT + (2 * i as i32 + 1) * PAGE_WIDTH / 14;
    let top = TOP + 104;
    for (i, name) in ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"].iter().enumerate() {
        centered(c, x(i), top, name.as_bytes(), 17, true);
    }
    c.rect(PAGE_LEFT, top + 27, PAGE_WIDTH, 1, true);
    for (i, day) in data.rows[usize::from(key % 12)].days().enumerate() {
        if day == CalendarDay::Blank { continue; }
        let slot = offset + i;
        let (cx, y) = (x(slot % 7), top + 36 + (slot / 7) as i32 * pitch);
        let mut buf = [0; 4];
        Line::new(&mut buf).u32(i as u32 + 1);
        let w = width(&buf, 19, true);
        if day.qualifies() { c.rect(cx - 26, y, 32, 28, true); }
        c.text(cx - 10 - w / 2, y + 4, Some(&buf), 19, true, w, !day.qualifies());
        mark(c, cx + 18, y + 14, day);
    }
    centered(c, MID, nav::NAV_RULE_Y - 90, b"Black dates mark days read.", 17, false);
}

// Lower squared radii from round((sqrt(previous_hi - 1) + 2.8)^2).
// A fixed difference of squares and a fixed sweep give every bar equal area.
fn bands(touch: bool) -> impl Iterator<Item = (u32, u32)> {
    let (starts, delta) = if touch {
        ([1444u16, 2886, 4399, 5973, 7602, 9283, 11012, 12786, 14604, 16464, 18364, 20303], 1150)
    } else {
        ([1521, 3251, 5061, 6939, 8878, 10873, 12921, 15018, 17163, 19353, 21587, 23863], 1420)
    };
    starts.into_iter().map(move |lo| (u32::from(lo), u32::from(lo) + delta))
}

fn rings(c: &mut UiCanvas<'_>, data: &HistoryCalendar) {
    let outer = if TOUCH { 147 } else { 160 };
    let cy = if TOUCH { 436 } else { 426 };
    for (row, (lo, hi)) in data.rows.iter().zip(bands(TOUCH)) {
        let radius = ((lo + hi) / 2).isqrt();
        for (j, day) in row.days().enumerate() {
            if day == CalendarDay::Blank { continue; }
            let ray = (j as u32 * 65536 + 15) / 31;
            let (inner, upper, sweep) = if day.qualifies() {
                (lo, hi, 1856)
            } else {
                ((radius - 1).pow(2), (radius + 1).pow(2), 20860 / radius)
            };
            let start = (ray as u16).wrapping_sub((sweep / 2) as u16);
            if let Some(wedge) = AnnularWedge::new(MID, cy, inner, upper, start, sweep) {
                c.annular_wedge(wedge, Some(if day.qualifies() { pattern(day) } else { &SOLID }));
            }
        }
    }
    let mut buf = [0; 5];
    Line::new(&mut buf).u32(data.days_read.into());
    centered(c, MID, cy - 23, &buf, 24, true);
    centered(c, MID, cy + 6, b"days", 16, false);
    for (dx, dy, label) in [(0,-outer-24,"1"), (outer+18,-30,"8"), (17,outer+5,"16"), (-outer-18,0,"24")] {
        centered(c, MID + dx, cy + dy, label.as_bytes(), 16, true);
    }
    centered(c, MID, nav::NAV_RULE_Y - 62, "January inside · December outside".as_bytes(), 19, false);
    centered(c, MID, nav::NAV_RULE_Y - 32, b"A bar marks one minute or more. A dot marks less.", 17, false);
}

fn summary(c: &mut UiCanvas<'_>, data: &HistoryCalendar) {
    let mut note_buf = [0; 96];
    {
        let mut line = Line::new(&mut note_buf);
        let coverage = data.coverage;
        if data.future_activity_seen {
            line.str("Dates conflict with the clock. Check the date.");
        } else if data.inconsistent_totals {
            line.str("The saved records disagree with All time.");
        } else if !data.clock_trusted() {
            line.str("The clock is unset. Only saved dates are shown.");
        } else if coverage.newer_months != 0 {
            line.str("A newer Newt saved some records. No changes made.");
        } else if coverage.first_unreadable_month != MONTH_NONE {
            line.str(month_name(coverage.first_unreadable_month));
            line.str(" could not be read. Showing available dates.");
        } else if coverage.first_missing_month != MONTH_NONE {
            line.str(month_name(coverage.first_missing_month));
            line.str(" unavailable. Showing available dates.");
        } else if data.partial {
            line.str("Records cover only part of this period.");
        } else if data.annual && data.in_progress() {
            line.str("Rings need a full year of records.");
        }
    }
    if data.future_activity_seen || data.inconsistent_totals || data.coverage.loaded_months == 0 {
        text(c, PAGE_LEFT, TOP + 42, b"See All time for recorded totals.", 19, false, PAGE_WIDTH);
        text(c, PAGE_LEFT, TOP + 68, &note_buf, 17, false, PAGE_WIDTH);
        return;
    }
    let mut turns_buf = [0; 32];
    {
        let mut line = Line::new(&mut turns_buf);
        if data.turns == u32::MAX { line.str("At least "); }
        line.u32(data.turns);
        line.str(if data.turns == 1 { " page turn" } else { " page turns" });
    }
    let tw = width(&turns_buf, 17, false);
    let mut buf = [0; 64];
    let mut line = Line::new(&mut buf);
    line.maybe_capped(data.seconds, data.capped);
    line.str(" · ");
    line.u32(data.days_read.into());
    line.str(if data.days_read == 1 { " day read" } else { " days read" });
    let available = PAGE_WIDTH - tw - 12;
    if width(&buf, 21, true) <= available {
        text(c, PAGE_LEFT, TOP + 40, &buf, 21, true, available);
        text(c, PAGE_LEFT + PAGE_WIDTH - tw, TOP + 44, &turns_buf, 17, false, tw);
        text(c, PAGE_LEFT, TOP + 68, &note_buf, 17, false, PAGE_WIDTH);
    } else if width(&buf, 16, true) <= available {
        text(c, PAGE_LEFT, TOP + 42, &buf, 16, true, available);
        text(c, PAGE_LEFT + PAGE_WIDTH - tw, TOP + 42, &turns_buf, 17, false, tw);
        text(c, PAGE_LEFT, TOP + 68, &note_buf, 17, false, PAGE_WIDTH);
    } else {
        let size = if width(&buf, 19, true) <= PAGE_WIDTH { 19 } else { 16 };
        text(c, PAGE_LEFT, TOP + 38, &buf, size, true, PAGE_WIDTH);
        text(c, PAGE_LEFT, TOP + 58, &turns_buf, 16, false, PAGE_WIDTH);
        text(c, PAGE_LEFT, TOP + 76, &note_buf, 16, false, PAGE_WIDTH);
    }
}

pub(super) fn draw<T: HitTargetSink>(
    page: &mut SystemPage<'_, T>, visit: &HistoryVisit, data: &HistoryCalendar,
) {
    let mut buf = [0; 64];
    let mut title = Line::new(&mut buf);
    if visit.rings() {
        title.str("A year in rings");
    } else {
        if !data.annual {
            title.str(month_name(data.date.month_key()));
            title.str(" ");
        }
        title.u32(data.date.ymd().0.into());
        if data.in_progress() { title.str(" · so far"); }
    }
    text(page.canvas(), PAGE_LEFT, TOP, &buf, 32, true, PAGE_WIDTH);
    if TOUCH && visit.can_toggle() {
        let target = Card { x: PAGE_LEFT + PAGE_WIDTH - 120, y: 208, width: 132, height: 56 };
        let label: &[u8] = if visit.rings() { b"Heatmap" } else { b"Rings" };
        let right = PAGE_LEFT + PAGE_WIDTH - 22;
        text(page.canvas(), right - width(label, 19, true), target.y + 18, label, 19, true, 100);
        nav::draw_chevron_right(page.canvas(), right + 18, target.y + 28);
        page.record_target(target, Action::Activate, Some(HistoryTap::ToggleYear.index()));
    }
    let c = page.canvas();
    if visit.rings() {
        let mut ybuf = [0; 8];
        Line::new(&mut ybuf).u32(data.date.ymd().0.into());
        text(c, PAGE_LEFT, TOP + 40, &ybuf, 21, false, 120);
        rings(c, data);
    } else {
        summary(c, data);
        if data.annual { heatmap(c, data); } else { month(c, data); }
        legend(c);
    }
}

#[test]
fn equal_area_bands_keep_a_constant_squared_width_and_radial_gap() {
    for (touch, area) in [(true, 1150), (false, 1420)] {
        let mut previous = 0;
        for (lo, hi) in bands(touch) {
            assert_eq!(hi - lo, area);
            assert!(lo > previous);
            if previous > 0 {
                // Fixed-point gap between the outermost included radius and the next band.
                let gap = (lo * 10000).isqrt() - ((previous - 1) * 10000).isqrt();
                assert!((279..=281).contains(&gap));
            }
            assert!(AnnularWedge::new(0, 0, lo, hi, 0, 1856).is_some());
            previous = hi;
        }
    }
}
