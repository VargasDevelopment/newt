// SPDX-License-Identifier: MIT
//! Individual-book reading statistics pages painted over Reading history's shared shell.
#![forbid(unsafe_code)]

use super::{
    CONTENT_TOP, Line, PAGE_BODY_TOP, PAGE_LEFT, PAGE_WIDTH, TOUCH, calendar,
    draw_all_time_periods_row, draw_lower_nav, foot_line, habits, history_buttons, metric_count,
    metric_row, render_days, render_unavailable,
};
use crate::{
    SystemBar, SystemPage, UiCanvas,
    stats::{StatsAvailability, format_stats_day, stats_finish_day},
    text,
};
use newt_core::{
    app::Action,
    reading_history::{
        BookEmptyReason, BookStatsSnapshot, BookTimeOfDay, CivilDate, HistoryCalendar, HistoryDays,
        HistoryVisit,
    },
    reading_stats::finished,
};
use newt_system_ui::{ButtonStyle, Card, HitTargetSink, SystemButtons};

/// Borrowed single-book view content (12 B, zero large enum copies).
pub enum BookStatsContent<'a> {
    AllTime(&'a BookStatsSnapshot),
    Days(&'a HistoryDays),
    Calendar(&'a HistoryCalendar),
    TimeOfDay(&'a BookTimeOfDay),
    Undated,
    Empty(BookEmptyReason),
    Fault(StatsAvailability),
}

/// The book's title takes the tab strip's place so shared painters keep their vertical layout.
fn title_strip(c: &mut UiCanvas<'_>, title: &[u8]) {
    let (y, rule) = if TOUCH { (PAGE_BODY_TOP + 16, 206) } else { (PAGE_BODY_TOP + 12, 174) };
    text(c, PAGE_LEFT, y, title, 21, true, PAGE_WIDTH);
    c.rect(PAGE_LEFT, rule, PAGE_WIDTH, 1, true);
}

/// Paint one book's stats screen on the shared dedicated primary-page shell.
#[inline(never)]
pub fn render_book_stats_to(
    title: &[u8],
    visit: &HistoryVisit,
    content: &BookStatsContent<'_>,
    bar: &SystemBar,
    frame: Option<&mut crate::Frame>,
    targets: &mut impl HitTargetSink,
) {
    let buttons = match *content {
        BookStatsContent::Empty(_) => SystemButtons::back_confirm(b"Back", (!TOUCH).then_some(b"Open".as_slice())),
        BookStatsContent::Fault(avail) => history_buttons(visit, avail),
        _ => history_buttons(visit, StatsAvailability::Ready),
    };
    let mut page = SystemPage::primary(frame, bar, buttons, Some(b"Book stats"), targets);
    title_strip(page.canvas(), title);
    let mut nav = true;
    match content {
        BookStatsContent::AllTime(snap) => {
            render_book_all_time(page.canvas(), snap);
            draw_all_time_periods_row(&mut page);
        }
        BookStatsContent::Days(days) => render_days(page.canvas(), days),
        BookStatsContent::Calendar(cal) => calendar::draw(&mut page, visit, cal),
        BookStatsContent::TimeOfDay(tod) => habits::draw_book_time_of_day(page.canvas(), tod),
        BookStatsContent::Undated => {
            foot_line(page.canvas(), CONTENT_TOP + 24, b"No dated Newt reading is available.");
        }
        BookStatsContent::Empty(reason) => {
            render_book_empty_body(page.canvas(), *reason);
            if TOUCH {
                page.touch_button(
                    Card { x: PAGE_LEFT, y: 654, width: PAGE_WIDTH, height: 56 },
                    b"Open book",
                    ButtonStyle::Filled,
                    Action::Activate,
                    None,
                );
            }
            nav = false;
        }
        BookStatsContent::Fault(avail) => {
            render_unavailable(page.canvas(), *avail, true);
            nav = false;
        }
    }
    if nav { draw_lower_nav(&mut page, visit); }
}

#[inline(never)]
fn day_row(c: &mut UiCanvas<'_>, top: i32, label: &[u8], day: Option<u16>) {
    let mut buf = [0u8; 40];
    let val: &[u8] = match day {
        None => b"Not yet",
        Some(d) if CivilDate::from_day(d).is_some() => {
            format_stats_day(d, &mut buf);
            &buf
        }
        Some(_) => b"Unknown",
    };
    metric_row(c, top, label, val);
}

#[inline(never)]
fn render_book_all_time(c: &mut UiCanvas<'_>, snap: &BookStatsSnapshot) {
    text(c, PAGE_LEFT, CONTENT_TOP + if TOUCH { 4 } else { 6 }, b"All time", 32, true, PAGE_WIDTH);
    let pitch = if TOUCH { 34 } else { 38 };
    let mut top = CONTENT_TOP + if TOUCH { 46 } else { 50 };
    let mut line = [0u8; 64];
    Line::new(&mut line).dur(snap.total_seconds, false);
    metric_row(c, top, b"Time read", &line);
    top += pitch;
    metric_count(c, top, b"Sessions (1 min+)", snap.total_sessions, "session", "sessions");
    top += pitch;
    metric_count(c, top, b"Page turns", snap.total_pages, "page", "pages");
    top += pitch;
    day_row(c, top, b"Started", Some(snap.facts.first_day));
    top += pitch;
    day_row(c, top, b"Last read", Some(snap.facts.last_day));
    top += pitch;
    day_row(c, top, b"Finished", finished(&snap.facts).then(|| stats_finish_day(&snap.facts)));
    top += pitch;
    if snap.has_cross_ink() {
        {
            let mut l = Line::new(&mut line);
            l.bytes(b"Includes ");
            if snap.days.imported.seconds != 0 {
                l.dur(snap.days.imported.seconds, false);
                l.bytes(b" read");
            } else {
                l.bytes(b"reading");
            }
            l.bytes(b" in CrossInk.");
        }
        text(c, PAGE_LEFT, if TOUCH { 556 } else { top + 10 }, &line, 17, false, PAGE_WIDTH);
    }
}

const SECRET_HEADLINE: &[u8] = b"This one's still a secret.";
const SECRET_BODY: &[&[u8]] = &[
    b"Nothing to show yet, and the book",
    b"isn't telling. Open it and find out.",
];
const READ_BEFORE_NOTE: &[&[u8]] = &[
    b"Read it before? Open it once",
    b"and its history comes back.",
];
const MISMATCH_HEADLINE: &[u8] = b"Have we met?";
const MISMATCH_BODY: &[&[u8]] = &[
    b"This file looks new to Newt. If it's a book",
    b"you've read, open it once and its",
    b"history comes back.",
];

#[inline(never)]
fn render_book_empty_body(c: &mut UiCanvas<'_>, reason: BookEmptyReason) {
    let (headline, lines, note): (&[u8], &[&[u8]], &[&[u8]]) = match reason {
        BookEmptyReason::NoHint => (SECRET_HEADLINE, SECRET_BODY, READ_BEFORE_NOTE),
        BookEmptyReason::NoRecords => (SECRET_HEADLINE, SECRET_BODY, &[]),
        BookEmptyReason::Mismatch => (MISMATCH_HEADLINE, MISMATCH_BODY, &[]),
    };
    let mid = PAGE_LEFT + PAGE_WIDTH / 2;
    let top = CONTENT_TOP + if TOUCH { 34 } else { 62 };
    pond(c, mid, top);
    let mut y = top + 196;
    calendar::centered(c, mid, y, headline, 32, true);
    y += 50;
    for (block, size, step) in [(lines, 21, 30), (note, 17, 24)] {
        if block.is_empty() { continue; }
        for &s in block {
            calendar::centered(c, mid, y, s, size, false);
            y += step;
        }
        y += 16;
    }
}

/// A closed book standing in still water. Lines and stipple spans only (no bitmap).
#[inline(never)]
fn pond(c: &mut UiCanvas<'_>, x: i32, y: i32) {
    use newt_ui_canvas::LIGHT_STIPPLE;
    const COS: [u8; 9] = [255, 250, 236, 212, 180, 142, 98, 50, 0];
    const RINGS: [(u8, u8, u8); 3] = [(62, 9, 2), (102, 18, 2), (146, 28, 1)];
    const RECTS: [(u8, u8, u8, u8, bool); 5] = [
        (0, 0, 92, 124, true), (3, 3, 86, 121, false), (14, 0, 2, 124, true),
        (36, 34, 32, 2, true), (42, 42, 20, 2, true),
    ];
    let left = x - 46;
    for &(dx, dy, rw, rh, ink) in &RECTS {
        c.rect(left + i32::from(dx), y + i32::from(dy), i32::from(rw), i32::from(rh), ink);
    }
    for row in y + 3..y + 124 {
        c.span(row, left + 3, left + 14, &LIGHT_STIPPLE);
    }
    c.outline(left + 30, y + 24, 44, 30);
    let water = y + 124;
    for &(rx, ry, brush) in &RINGS {
        let (rx, ry) = (i32::from(rx), i32::from(ry));
        let (mut x0, mut y0) = (rx - 1, 0);
        for i in 0..8usize {
            let (x1, y1) = ((i32::from(COS[i + 1]) * rx) >> 8, (i32::from(COS[7 - i]) * ry) >> 8);
            for k in 0..4i32 {
                let (dx0, dx1) = if k & 1 == 0 { (-x0, -x1) } else { (x0, x1) };
                let (dy0, dy1) = if k < 2 { (y0, y1) } else { (-y0, -y1) };
                if k < 2 || x1 >= 52 {
                    c.line(x + dx0, water + dy0, x + dx1, water + dy1, brush, true);
                }
            }
            (x0, y0) = (x1, y1);
        }
    }
    c.rect(left - 1, y + 122, 94, 2, true);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::width;

    #[test]
    fn empty_copy_fits_narrower_x3_column() {
        const X3_WIDTH: i32 = 476;
        assert!(width(SECRET_HEADLINE, 32, true) <= X3_WIDTH);
        assert!(width(MISMATCH_HEADLINE, 32, true) <= X3_WIDTH);
        for &line in SECRET_BODY.iter().chain(MISMATCH_BODY.iter()) {
            assert!(width(line, 21, false) <= X3_WIDTH);
        }
        for &line in READ_BEFORE_NOTE {
            assert!(width(line, 17, false) <= X3_WIDTH);
        }
        assert!(width(b"Minutes by weekday in Newt (last 12 months)", 17, true) <= X3_WIDTH);
        assert!(width(b"Minutes by weekday in Newt (newest 6 blocks)", 17, true) <= X3_WIDTH);
        assert!(width(b"No time-of-day data", 17, false) <= 200);
    }
}
