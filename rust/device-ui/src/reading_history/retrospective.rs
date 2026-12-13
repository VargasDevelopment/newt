// SPDX-License-Identifier: MIT
//! Monthly daily bars and Annual month spines share the same shelf and zero scale.
#![forbid(unsafe_code)]

use super::{CONTENT_TOP, Line, MONTHS, NAV_RULE_Y, PAGE_LEFT, PAGE_WIDTH, activity, month_name};
use crate::{UiCanvas, text, width};
use newt_core::reading_history::{BookSummary, Lookup, Observation, Retrospective};
use newt_ui_canvas::{CROSSHATCH, HATCH_FWD};

const TOP: i32 = CONTENT_TOP + 14;
const SHELF: i32 = NAV_RULE_Y - 214;
const HEIGHT: i32 = SHELF - TOP - 124;

#[inline(never)]
pub(super) fn draw(c: &mut UiCanvas<'_>, r: &Retrospective, lookup: Lookup, books: &BookSummary) {
    let mut buf = [0; 128];
    let mut l = Line::new(&mut buf);
    if !r.annual {
        l.str(month_name(r.month));
        l.str(" ");
    }
    l.u32(u32::from(r.month / 12));
    if r.annual { l.str(" in books"); }
    text(c, PAGE_LEFT, TOP, &buf, 40, true, PAGE_WIDTH - 100);
    let label: &[u8] = if r.annual { b"ANNUAL" } else { b"MONTHLY" };
    let w = width(label, 16, true);
    text(c, PAGE_LEFT + PAGE_WIDTH - w, TOP + 16, label, 16, true, w);

    if !r.available() {
        unavailable(r, &mut buf);
        crate::para(c, PAGE_LEFT, TOP + 72, &buf, 21, PAGE_WIDTH, NAV_RULE_Y);
        return;
    }
    let mut l = Line::new(&mut buf);
    l.time_and_days(r.seconds, r.capped, r.days_read);
    if r.in_progress { l.str(" so far"); }
    let px = if width(&buf, 24, false) <= PAGE_WIDTH { 24 } else { 21 };
    text(c, PAGE_LEFT, TOP + 50, &buf, px, false, PAGE_WIDTH);

    chart(c, r, books.markers);
    if books.observation != Observation::None {
        super::books::observation(books, r.month, r.annual, &mut buf);
    } else {
        observation(r, &mut buf);
    }
    activity::draw_fit_para(c, PAGE_LEFT, SHELF + 35, &buf, 19, PAGE_WIDTH, 52);
    if lookup == Lookup::Ready {
        super::books::finishes(c, books, &mut buf);
    }
    let mut l = Line::new(&mut buf);
    if r.clock_unset { l.str("The clock is unset. "); }
    l.coverage(&r.coverage, r.partial);
    crate::para(c, PAGE_LEFT, NAV_RULE_Y - 47, &buf, 17, PAGE_WIDTH, NAV_RULE_Y);
}

fn unavailable(r: &Retrospective, buf: &mut [u8]) {
    let mut l = Line::new(buf);
    if r.future_activity_seen {
        l.str("Dates conflict with the clock. Check the date.");
    } else if r.inconsistent_totals {
        l.str("The saved records disagree with All time.");
    } else if r.coverage.is_complete() {
        l.str("No dated Newt reading is available.");
    } else {
        l.coverage(&r.coverage, false);
        if r.coverage.newer_months == 0 && r.coverage.has_errors() {
            l.str(" Check the SD card, then open Stats again.");
        }
    }
}

fn observation(r: &Retrospective, buf: &mut [u8]) {
    if let Some(lead) = r.lead {
        activity::format_insight(&lead, buf);
        return;
    }
    let mut l = Line::new(buf);
    if r.capped {
        l.str("Some days reached the recording limit. Times shown are minimums.");
        return;
    }
    let Some((i, seconds)) = r.featured_bar() else {
        l.str("No reading time was recorded on the dates shown.");
        return;
    };
    if r.peak().is_some() {
        l.str(month_name(i as u16));
        l.str(" led with ");
        l.dur(seconds, true);
    } else {
        let current = r.in_progress && i + 1 == r.bars().len();
        l.str(if current { "You've read for " } else { "You read for " });
        l.dur(seconds, true);
        if r.annual {
            l.str(" in ");
            l.str(month_name(i as u16));
        } else {
            l.str(" on ");
            l.u32(i as u32 + 1);
            l.str(" ");
            l.str(month_name(r.month));
        }
        if current { l.str(" so far"); }
    }
    l.str(".");
}

#[inline(never)]
fn chart(c: &mut UiCanvas<'_>, r: &Retrospective, markers: u32) {
    let max = r.bars().flatten().max().unwrap_or(0);
    let mut buf = [0; 48];
    let mut l = Line::new(&mut buf);
    l.str(if r.annual { "Time per month" } else { "Time per day" });
    if max > 0 {
        l.str(" · 0 to ");
        l.dur(max, true);
    }
    text(c, PAGE_LEFT, TOP + 92, &buf, 17, false, PAGE_WIDTH - 110);
    if r.bars().any(|v| v.is_none()) {
        let x = PAGE_LEFT + PAGE_WIDTH - 87;
        activity::draw_cross(c, x, TOP + 101, 5);
        text(c, x + 13, TOP + 92, b"No data", 17, false, 74);
    }
    c.rect(PAGE_LEFT, SHELF, PAGE_WIDTH, 1, true);
    let n = r.slots();
    let center = |i: usize| PAGE_LEFT + (2 * i as i32 + 1) * PAGE_WIDTH / (2 * n as i32);
    for (i, value) in r.bars().enumerate() {
        let x = center(i);
        let marked = !r.annual && markers & (1 << i) != 0;
        if marked {
            for d in 0..4 { c.rect(x - d, SHELF + 2 + d, 1 + d * 2, 1, true); }
        }
        match value {
            None => activity::draw_cross(c, x, SHELF - 8, 4),
            Some(0) => c.outline(x - 2, SHELF - 6, 5, 5),
            Some(sec) => {
                let h = ((sec * HEIGHT as u32 + max / 2) / max).max(1) as i32;
                if r.annual {
                    spine(c, x - 14, h, r.peak() == Some(i));
                } else if marked {
                    c.rect(x - 5, SHELF - h, 11, h, true);
                } else {
                    c.outline(x - 5, SHELF - h, 11, h);
                    for y in SHELF - h..SHELF { c.span(y, x - 5, x + 6, &HATCH_FWD); }
                }
            }
        }
    }
    let mut right = PAGE_LEFT;
    for i in 0..n {
        let s = if r.annual {
            MONTHS[i].as_bytes()
        } else {
            if markers != 0 {
                if markers & (1 << i) == 0 { continue; }
            } else if !matches!(i, 0 | 4 | 9 | 14 | 19 | 24) && i != n - 1 { continue; }
            Line::new(&mut buf).u32(i as u32 + 1);
            &buf
        };
        let w = width(s, 15, false);
        let x = (center(i) - w / 2).min(PAGE_LEFT + PAGE_WIDTH - w);
        if x >= right {
            text(c, x, SHELF + 7, s, 15, false, w);
            right = x + w + 2;
        }
    }
}

fn spine(c: &mut UiCanvas<'_>, x: i32, h: i32, peak: bool) {
    let top = SHELF - h;
    c.rect(x, top, 28, h, true);
    if h < 18 { return; }
    for y in [top + 6, top + 9, SHELF - 7] {
        c.rect(x + 2, y, 24, 1, false);
    }
    if peak {
        c.rect(x + 2, top + 10, 24, h - 17, false);
        for y in top + 10..SHELF - 7 { c.span(y, x + 2, x + 26, &CROSSHATCH); }
    }
}

#[test]
fn datelines_totals_and_compound_coverage_notes_fit_both_layouts() {
    use newt_core::reading_history::{ArchiveStatus, CoverageCounts};
    let mut buf = [0; 128];
    for month in 0..12 {
        let mut l = Line::new(&mut buf);
        l.str(month_name(month));
        l.str(" 2088");
        assert!(width(&buf, 40, true) <= PAGE_WIDTH - 100);

        for status in [ArchiveStatus::Absent, ArchiveStatus::Unsupported, ArchiveStatus::Corrupt] {
            let mut coverage = CoverageCounts::default();
            coverage.record(2027 * 12 + month, status);
            coverage.record(2028 * 12, ArchiveStatus::Loaded);
            let mut l = Line::new(&mut buf);
            l.str("The clock is unset. ");
            l.coverage(&coverage, true);
            assert!(activity::fits_para(&buf, 17, PAGE_WIDTH, 47));
        }
    }
    let mut l = Line::new(&mut buf);
    l.time_and_days(366 * 65535, true, 366);
    l.str(" so far");
    assert!(width(&buf, 21, false) <= PAGE_WIDTH);
}

#[test]
fn unavailable_months_and_years_name_the_gap_without_promising_a_chart() {
    use newt_core::reading_history::ArchiveStatus;
    let mut buf = [0; 128];
    for annual in [false, true] {
        let mut r = Retrospective::default();
        r.annual = annual;
        unavailable(&r, &mut buf);
        assert_eq!(crate::cstr(&buf), b"No dated Newt reading is available.");
        r.coverage.record(2027 * 12 + 4, ArchiveStatus::Absent);
        unavailable(&r, &mut buf);
        assert_eq!(crate::cstr(&buf), b"May unavailable.");
        r.coverage.record(2027 * 12 + 5, ArchiveStatus::Corrupt);
        unavailable(&r, &mut buf);
        assert_eq!(crate::cstr(&buf), b"June could not be read. Check the SD card, then open Stats again.");
    }
}
