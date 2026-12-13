// SPDX-License-Identifier: MIT
//! Inline requests and recorded examples, independent of title availability.
use super::{CONTENT_TOP, Line, MONTHS, NAV_RULE_Y, PAGE_LEFT, PAGE_WIDTH, TOUCH, activity, month_name, nav};
use crate::{SystemPage, UiCanvas, text};
use newt_core::{
    app::Action,
    reading_history::{BookChart, BookSummary, HistoryTap, HistoryView, HistoryVisit, Lookup, Observation, UNKNOWN},
    stats_graph_data::stats_weekday,
};
use newt_system_ui::{Card, HitTargetSink};

const ROW: Card = Card { x: PAGE_LEFT, y: 550, width: PAGE_WIDTH, height: 64 };

pub(super) fn cancel<T: HitTargetSink>(page: &mut SystemPage<'_, T>) {
    if TOUCH {
        text(page.canvas(), ROW.x, ROW.y + 20, b"Cancel", 21, true, PAGE_WIDTH);
        page.record_target(ROW, Action::Back, None);
    }
}

pub(super) fn request<T: HitTargetSink>(page: &mut SystemPage<'_, T>, visit: &HistoryVisit) {
    let label: &[u8] = match visit.lookup {
        Lookup::Failed => b"Some book records could not be read. Retry",
        Lookup::Refused => b"Not enough memory for book details. Retry",
        _ => match visit.view {
            HistoryView::AllTime => b"Show in progress",
            HistoryView::Compare => b"Compare books",
            HistoryView::ByBook => b"Show book details",
            _ if !TOUCH && !visit.books_button() => b"Dates then Books for finishes",
            _ => b"Show books finished",
        },
    };
    text(page.canvas(), ROW.x, ROW.y + 21, label, 19, TOUCH, ROW.width - 22);
    if TOUCH {
        page.canvas().rect(ROW.x, ROW.y, ROW.width, 1, true);
        nav::draw_chevron_right(page.canvas(), ROW.x + ROW.width - 9, ROW.y + 32);
        page.record_target(ROW, Action::Activate, Some(HistoryTap::Books.index()));
    }
}

pub(super) fn finishes(c: &mut UiCanvas<'_>, b: &BookSummary, buf: &mut [u8]) {
    let mut l = Line::new(buf);
    if b.partial {
        l.str("Some finishes could not be verified.");
    } else {
        l.u32(b.count.into());
        l.str(" finished");
        if b.count > 2 { l.str(" · Last two"); }
        if b.count == 1 { l.str(" · Title unavailable"); }
    }
    text(c, PAGE_LEFT, 553, buf, 19, false, PAGE_WIDTH);
    let mut l = Line::new(buf);
    for (i, &day) in b.latest.iter().enumerate() {
        if day == 0 { break; }
        if i != 0 { l.str(" and "); }
        let (_, month, day) = super::date_parts(day);
        l.u32(day.into());
        l.str(" ");
        l.str(MONTHS[usize::from(month - 1)]);
    }
    text(c, PAGE_LEFT, 582, buf, 19, false, PAGE_WIDTH);
}

pub(super) fn observation(b: &BookSummary, key: u16, annual: bool, buf: &mut [u8]) {
    use Observation::*;
    let mut l = Line::new(buf);
    match b.observation {
        OneBook => {
            l.str("One book accounted for ");
            l.dur(b.values[0], true);
            l.str(" of ");
            l.dur(b.values[1], true);
            if annual {
                l.str(" in Q");
                l.u32(u32::from((super::date_parts(b.counts[0]).1 - 1) / 3 + 1));
            }
        }
        TwoDates => {
            l.str(match b.counts[0] { 1 => "Two automatic finishes", 2 => "Two manual marks", _ => "An automatic and a manual finish" });
            l.str(" on ");
            l.str(["Mondays", "Tuesdays", "Wednesdays", "Thursdays", "Fridays", "Saturdays", "Sundays"][stats_weekday(b.latest[0])]);
            l.str(", ");
            l.u32(b.counts[1].into());
            l.str(" days apart");
        }
        rule => {
            l.str(match rule {
                Shared => "Days with 1 min+ in two or more books",
                Finishes => "Finishes and total reading time",
                _ => "Mean time per finished book through finish day",
            });
            for i in 0..2 {
                l.str(" · ");
                if annual { l.str(if i == 0 { "Jan-Jun" } else { "Jul-Dec" }); }
                else if key < 2100 { l.u32(u32::from(key - 1) + i as u32); }
                else { l.str(MONTHS[usize::from((key - 1 + i as u16) % 12)]); }
                l.str(" ");
                l.u32(b.counts[i].into());
                if rule == Shared { l.str(" of "); l.u32(b.values[i]); }
                else {
                    l.str(if rule == Finishes { " in " } else { " books, " });
                    l.dur(b.values[i], true);
                }
            }
        }
    }
    l.str(".");
}

#[inline(never)]
pub(super) fn draw(c: &mut UiCanvas<'_>, chart: &BookChart, state: Lookup) {
    let mut buf = [0; 96];
    let mut l = Line::new(&mut buf);
    l.str(month_name(chart.month));
    l.str(" ");
    l.u32(u32::from(chart.month / 12));
    text(c, PAGE_LEFT, CONTENT_TOP + 10, &buf, 32, true, PAGE_WIDTH);
    let y = CONTENT_TOP + 55;
    if state == Lookup::Hidden {
        text(c, PAGE_LEFT, y, b"No verified dates for this month.", 19, false, PAGE_WIDTH);
    } else if state != Lookup::Ready {
        text(c, PAGE_LEFT, y, b"Scan saved records for up to three examples.", 19, false, PAGE_WIDTH);
    } else {
        let peak = u32::from(chart.rows.iter().flatten().copied().filter(|&v| v != UNKNOWN).max().unwrap_or(0)).div_ceil(60) * 60;
        let mut l = Line::new(&mut buf);
        if peak == 0 {
            l.str("No verified book days for this month.");
        } else {
            l.str("Examples · Daily 0 to ");
            l.dur(peak, true);
            l.str(" · Dash 0 · Cross no data");
        }
        text(c, PAGE_LEFT, y, &buf, 17, false, PAGE_WIDTH);
        for (i, row) in chart.rows.iter().enumerate() {
            if row.iter().all(|&s| s == 0) { break; }
            let top = y + 25 + i as i32 * 72;
            let mut l = Line::new(&mut buf);
            l.str("Book ");
            l.u32(i as u32 + 1);
            text(c, PAGE_LEFT, top, &buf, 17, false, PAGE_WIDTH);
            for (j, &sec) in row[..usize::from(chart.elapsed)].iter().enumerate() {
                let x = PAGE_LEFT + 7 + j as i32 * 15;
                let base = top + 60;
                match sec {
                    UNKNOWN => activity::draw_cross(c, x, base - 4, 3),
                    0 => c.rect(x - 3, base - 1, 7, 1, true),
                    _ => {
                        let h = (36 * i32::from(sec) / peak as i32).max(2);
                        c.rect(x - 3, base - h, 7, h, true);
                    }
                }
            }
        }
        if chart.partial { text(c, PAGE_LEFT, y + 246, b"Some book days are unavailable.", 17, false, PAGE_WIDTH); }
    }
    let base = if state == Lookup::Ready { NAV_RULE_Y - 38 } else { 482 };
    let peak = chart.library.iter().flatten().max().copied().unwrap_or(0).div_ceil(60) * 60;
    let mut l = Line::new(&mut buf);
    l.str("All books · Monthly 0 to ");
    l.dur(peak, true);
    text(c, PAGE_LEFT, base - 85, &buf, 17, true, PAGE_WIDTH);
    let mut prior = None;
    for (i, &value) in chart.library.iter().enumerate() {
        let x = PAGE_LEFT + 38 + i as i32 * 79;
        let m = usize::from((chart.month - 5 + i as u16) % 12);
        text(c, x - 14, base + 7, MONTHS[m].as_bytes(), 16, false, 52);
        if let Some(sec) = value {
            let top = base - (sec * 52 / peak.max(1)) as i32;
            c.rect(x - 3, top - 3, 7, 7, true);
            if let Some(prev) = prior { c.line(x - 79, prev, x, top, 2, true); }
            prior = Some(top);
        } else {
            activity::draw_cross(c, x, base - 5, 4);
            prior = None;
        }
    }
}
