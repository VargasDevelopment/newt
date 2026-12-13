// SPDX-License-Identifier: MIT
//! Insights · Compare: cumulative time for the latest two closed years on one linear scale.
#![forbid(unsafe_code)]

use super::{
    Line, MONTHS, PAGE_LEFT, PAGE_WIDTH, TOUCH,
    activity::{self, CREDIT_Y},
    month_name, nav,
};
use crate::{UiCanvas, para, text, width};
use newt_core::{
    reading_history::{CivilDate, CompareState, CompareStop, CompareYear, HistoryCompare, Lookup, Observation},
    reading_stats::FIRST_MONTH,
};
use newt_ui_canvas::{HATCH_FWD, HATCH_REV};

const AXIS_W: i32 = 52;
const PLOT_H: i32 = if TOUCH { 170 } else { 204 };
const HEAD_Y: i32 = nav::CONTENT_TOP + 6;
const LEGEND_Y: i32 = HEAD_Y + 44;
const BASE_Y: i32 = LEGEND_Y + 60 + PLOT_H;
const NOTES_Y: i32 = BASE_Y + 32;
/// One 17 px line at its measured canvas height.
const NOTE: i32 = 21;
const NOTES_LIMIT: i32 = CREDIT_Y - 6;
// Two stop reasons and the leap pairing always fit; only optional prose competes for room.
const _: () = assert!(NOTES_Y + 3 * NOTE <= NOTES_LIMIT);
// One required note still leaves a two-line insight its smallest measured height.
const _: () = assert!(NOTES_Y + NOTE + PROSE[5].1 <= NOTES_LIMIT);
/// Gridline steps in minutes; the first whose four intervals cover the data wins.
/// The last covers 366 capped days.
const STEPS: [u32; 24] = [
    15, 30, 60, 90, 120, 180, 240, 300, 360, 480, 600, 900,
    1200, 1800, 2400, 3000, 4800, 6000, 9000, 12000, 18000, 30000, 60000, 150000,
];
const INITIALS: &[u8; 12] = b"JFMAMJJASOND";

#[inline(never)]
pub(super) fn draw(c: &mut UiCanvas<'_>, h: &HistoryCompare, lookup: Lookup) {
    text(c, PAGE_LEFT, HEAD_Y, b"Time read", 32, true, 200);
    activity::draw_credit(c);
    let body_y = HEAD_Y + 52;
    let mut buf = [0u8; 112];
    let mut l = Line::new(&mut buf);
    match h.state {
        // A rolled-back clock could name an older pair than the real latest one.
        _ if h.future_activity_seen => l.bytes(b"The clock appears earlier than saved records. Compare needs the correct date."),
        // Conflicting totals cannot justify either curve, so no pair is drawn.
        _ if h.inconsistent_totals => l.bytes(b"Saved source records do not match. Compare needs consistent records."),
        CompareState::ClockUnset => l.bytes(b"The clock is unset. Compare needs today's date to find the last two full years."),
        CompareState::TooEarly => {
            l.bytes(b"Compare shows the last two full calendar years, starting in ");
            l.u32(u32::from(FIRST_MONTH / 12 + 2));
            l.bytes(b".");
        }
        // Records begin after 1 January of the later year, so neither year can start.
        // Any other empty pair still draws, so its stop notes say why.
        CompareState::Ready if h.later.valid_days == 0 && h.later.stop == CompareStop::PreStart => {
            l.bytes(b"No reading is recorded from 1 January ");
            l.u32(u32::from(h.earlier.year));
            l.bytes(b". Compare shows ");
            l.u32(u32::from(h.earlier.year));
            l.bytes(b" and ");
            l.u32(u32::from(h.later.year));
            l.bytes(b" once both are on record.");
        }
        CompareState::Ready => {
            draw_ready(c, h, lookup);
            return;
        }
    }
    para(c, PAGE_LEFT, body_y, &buf, 21, PAGE_WIDTH, CREDIT_Y - 12);
}

#[inline(never)]
fn draw_ready(c: &mut UiCanvas<'_>, h: &HistoryCompare, lookup: Lookup) {
    let monthly = h.monthly();
    let mode: &[u8] = if monthly { b"Cumulative by month" } else { b"Cumulative from 1 Jan" };
    let mw = width(mode, 17, false);
    text(c, PAGE_LEFT + PAGE_WIDTH - mw, HEAD_Y + 12, mode, 17, false, mw);
    draw_legend(c, &h.later, monthly, LEGEND_Y, true);
    draw_legend(c, &h.earlier, monthly, LEGEND_Y + 24, false);

    let (left, w) = (PAGE_LEFT + AXIS_W, PAGE_WIDTH - AXIS_W);
    let base = BASE_Y;
    let most = [&h.earlier, &h.later].iter().map(|y| y.through(y.plotted_days(monthly))).max().unwrap_or(0);
    let step = STEPS.iter().copied().find(|s| *s * 240 >= most).unwrap_or(STEPS[23]);
    draw_axis(c, left, w, base, step);
    draw_curves(c, h, monthly, left, w, base, step * 240);
    for (m, initial) in INITIALS.iter().enumerate() {
        let lbl = core::slice::from_ref(initial);
        let lw = width(lbl, 16, false);
        text(c, left + (2 * m as i32 + 1) * w / 24 - lw / 2, base + 6, lbl, 16, false, lw);
    }
    draw_notes(c, h, monthly, lookup);

}

#[inline(never)]
fn draw_legend(c: &mut UiCanvas<'_>, y: &CompareYear, monthly: bool, top: i32, later: bool) {
    let mid = top + 9;
    if later {
        c.rect(PAGE_LEFT, mid - 1, 24, 2, true);
        c.rect(PAGE_LEFT + 30, mid - 3, 6, 6, true);
    } else {
        for x in [0, 8, 16] { c.rect(PAGE_LEFT + x, mid, 4, 1, true); }
        c.outline(PAGE_LEFT + 30, mid - 3, 6, 6);
    }
    let mut buf = [0u8; 48];
    let mut l = Line::new(&mut buf);
    l.u32(u32::from(y.year));
    // The legend states what the curve draws; the stop note names the interrupted date.
    let shown = y.plotted_days(monthly);
    if shown == 0 {
        l.bytes(if y.valid_days == 0 { " · No data".as_bytes() } else { " · No whole month".as_bytes() });
    } else {
        l.bytes(" · ".as_bytes());
        l.dur(y.through(shown), true);
        if shown < y.length() {
            l.bytes(b" to ");
            push_day(&mut l, y, shown);
        }
    }
    text(c, PAGE_LEFT + 44, top, &buf, 17, later, PAGE_WIDTH - 44);
}

/// `"14 Mar"` for the `n`th day (1-based) of `y`.
fn push_day(l: &mut Line<'_>, y: &CompareYear, n: u16) {
    let date = CivilDate::first_of_month(y.year * 12).and_then(|d| d.checked_add_days(i32::from(n) - 1));
    if let Some((_, month, day)) = date.map(CivilDate::ymd) {
        l.u32(u32::from(day));
        l.bytes(b" ");
        l.str(MONTHS[usize::from(month.saturating_sub(1)) % 12]);
    }
}

#[inline(never)]
fn draw_axis(c: &mut UiCanvas<'_>, left: i32, w: i32, base: i32, step: u32) {
    c.rect(left, base, w, 1, true);
    for i in 0..=4u32 {
        let y = base - i as i32 * PLOT_H / 4;
        if i > 0 {
            for x in (left..left + w).step_by(4) { c.pixel(x, y, true); }
        }
        let minutes = step * i;
        let mut lbl = [0u8; 12];
        let mut l = Line::new(&mut lbl);
        if minutes % 60 == 0 {
            l.u32(minutes / 60);
            l.bytes(b" h");
        } else {
            l.u32(minutes);
            l.bytes(b" min");
        }
        let lw = width(&lbl, 15, false);
        text(c, left - 6 - lw, y - 9, &lbl, 15, false, lw);
    }
}

/// Cumulative seconds at the right edge of column `x`, or `None` past the series' trusted end.
/// Monthly mode interpolates straight between month ends so no synthetic day is drawn; each
/// month end owns a whole column, so a series that stops there ends on its exact total.
fn level(y: &CompareYear, monthly: bool, x: i32, w: i32) -> Option<u32> {
    if y.valid_days == 0 { return None; }
    let (x, w) = ((x + 1) as u32, w as u32);
    if !monthly {
        let d = (x * u32::from(y.length()) / w) as u16;
        return (d <= y.valid_days).then(|| y.through(d));
    }
    let edge = |k: u8| u32::from(k) * w / 12;
    // Largest k with floor(k*w/12) <= x, capped at the last segment.
    let k = (((x + 1) * 12 - 1) / w).min(11) as u8;
    let before = if k == 0 { 0 } else { y.month_end(k - 1) };
    if edge(k) == x {
        return (before <= y.valid_days).then(|| y.through(before));
    }
    let after = y.month_end(k);
    if after > y.valid_days { return None; }
    let (v0, v1) = (y.through(before), y.through(after));
    let (dx, span) = (x - edge(k), edge(k + 1) - edge(k));
    Some(v0 + (v1 - v0) * dx / span)
}

#[inline(never)]
fn draw_curves(c: &mut UiCanvas<'_>, h: &HistoryCompare, monthly: bool, left: i32, w: i32, base: i32, scale: u32) {
    let to_y = |v: u32| base - (u64::from(v) * PLOT_H as u64 / u64::from(scale.max(1))) as i32;
    // Every plotted series rises from zero at 1 January, one column left of its first sample.
    let origin = |y: &CompareYear| (y.plotted_days(monthly) > 0).then_some(base);
    let (mut prev_e, mut prev_l, mut dash) = (origin(&h.earlier), origin(&h.later), 0);
    for x in 0..w {
        let col = left + x;
        let e = level(&h.earlier, monthly, x, w).map(to_y);
        let l = level(&h.later, monthly, x, w).map(to_y);
        // Hatch only the gap between the curves; the direction flips where they cross.
        if let (Some(ye), Some(yl)) = (e, l) {
            let pattern = if yl < ye { &HATCH_FWD } else { &HATCH_REV };
            for y in ye.min(yl) + 1..ye.max(yl) { c.span(y, col, col + 1, pattern); }
        }
        if let (Some(p), Some(y)) = (prev_e, e) {
            dashed_step(c, col - 1, p, y, &mut dash);
        }
        if let (Some(p), Some(y)) = (prev_l, l) {
            c.line(col - 1, p, col, y, 2, true);
        }
        if let (Some(y), None) = (prev_e, e) { end_marker(c, col - 1, y, &h.earlier, false); }
        if let (Some(y), None) = (prev_l, l) { end_marker(c, col - 1, y, &h.later, true); }
        (prev_e, prev_l) = (e, l);
    }
    if let Some(y) = prev_e { end_marker(c, left + w - 1, y, &h.earlier, false); }
    if let Some(y) = prev_l { end_marker(c, left + w - 1, y, &h.later, true); }
}

/// One column of the earlier-year curve: 4 px on, 4 px off, measured along the curve so a
/// steep rise is dashed rather than skipped.
fn dashed_step(c: &mut UiCanvas<'_>, x0: i32, y0: i32, y1: i32, phase: &mut u32) {
    let n = (y1 - y0).abs().max(1);
    for i in 1..=n {
        if (*phase / 4) % 2 == 0 {
            c.pixel(x0 + i32::from(2 * i >= n), y0 + (y1 - y0) * i / n, true);
        }
        *phase += 1;
    }
}

/// Square at a complete year's end; a cross where a series stops early.
fn end_marker(c: &mut UiCanvas<'_>, x: i32, y: i32, series: &CompareYear, later: bool) {
    if !series.complete() {
        activity::draw_cross(c, x, y, 4);
    } else if later {
        c.rect(x - 3, y - 3, 7, 7, true);
    } else {
        c.rect(x - 3, y - 3, 7, 7, false);
        c.outline(x - 3, y - 3, 7, 7);
    }
}

#[inline(never)]
fn draw_notes(c: &mut UiCanvas<'_>, h: &HistoryCompare, monthly: bool, lookup: Lookup) {
    let (mut top, limit) = (NOTES_Y, NOTES_LIMIT);
    let mut buf = [0u8; 144];
    if monthly {
        let leap = if h.later.length() == 366 { h.later.year } else { h.earlier.year };
        let mut l = Line::new(&mut buf);
        l.bytes(b"Paired by month: February ");
        l.u32(u32::from(leap));
        l.bytes(b" has 29 days.");
        text(c, PAGE_LEFT, top, &buf, 17, false, PAGE_WIDTH);
        top += NOTE;
    }
    if lookup != Lookup::Hidden {
        if lookup != Lookup::Ready { return; }
        if h.books.observation != Observation::None {
            super::books::observation(&h.books, h.later.year, false, &mut buf);
            draw_prose(c, top, &buf, limit - top);
            return;
        }
    }
    // Stop reasons and the leap pairing explain the chart, and an eligible insight outranks the
    // descriptive difference, so their room is reserved before the difference is fitted.
    let stops = [&h.earlier, &h.later].iter().filter(|y| !y.complete()).count() as i32;
    let mut required = stops * NOTE;
    if let Some(lead) = h.lead {
        activity::format_insight(&lead, &mut buf);
        let fits = |&&(px, tall): &&(u32, i32)| activity::fits_para(&buf, px, PAGE_WIDTH, tall);
        required += PROSE.iter().filter(fits).map(|&(_, tall)| tall + 2).min().unwrap_or(0);
    }
    format_fact(h, monthly, &mut buf);
    if buf[0] != 0 {
        top += draw_prose(c, top, &buf, limit - required - top);
    }
    for series in [&h.earlier, &h.later] {
        if series.complete() { continue; }
        stop_note(series, &mut buf);
        text(c, PAGE_LEFT, top, &buf, 17, false, PAGE_WIDTH);
        top += NOTE;
    }
    if let Some(lead) = h.lead {
        activity::format_insight(&lead, &mut buf);
        if buf[0] != 0 {
            draw_prose(c, top, &buf, limit - top);
        }
    }
}

/// Measured canvas heights: one line at 19/17/16 px, then two.
const PROSE: [(u32, i32); 6] = [(19, 23), (17, 21), (16, 20), (19, 51), (17, 47), (16, 45)];

/// Draw `buf` in the fewest lines and largest size that fit `room`; returns the height used.
fn draw_prose(c: &mut UiCanvas<'_>, top: i32, buf: &[u8], room: i32) -> i32 {
    for (px, h) in PROSE {
        if h <= room && activity::fits_para(buf, px, PAGE_WIDTH, h) {
            para(c, PAGE_LEFT, top, buf, px, PAGE_WIDTH, top + h);
            return h + 2;
        }
    }
    0
}

/// The descriptive difference over the longest prefix both series cover.
#[inline(never)]
fn format_fact(h: &HistoryCompare, monthly: bool, out: &mut [u8]) {
    let (e, l) = (&h.earlier, &h.later);
    let mut line = Line::new(out);
    let full = e.complete() && l.complete();
    let (through_e, through_l) = if monthly {
        let months = (0..12u8).take_while(|&m| e.month_end(m) <= e.valid_days && l.month_end(m) <= l.valid_days).count() as u8;
        if months == 0 { return; }
        if !full {
            line.bytes(b"Through ");
            line.str(month_name(l.year * 12 + u16::from(months - 1)));
            line.bytes(b", ");
        }
        (e.month_end(months - 1), l.month_end(months - 1))
    } else {
        let days = e.valid_days.min(l.valid_days);
        if days == 0 { return; }
        if !full {
            line.bytes(b"Through ");
            push_day(&mut line, l, days);
            line.bytes(b", ");
        }
        (days, days)
    };
    if full { line.bytes(b"Over the full year, "); }
    let (a, b) = (e.through(through_e), l.through(through_l));
    line.u32(u32::from(l.year));
    if a == b {
        line.bytes(b" matched ");
    } else {
        line.bytes(b" ran ");
        line.dur(a.abs_diff(b), true);
        line.str(if b > a { " ahead of " } else { " behind " });
    }
    line.u32(u32::from(e.year));
    line.bytes(b".");
}

fn stop_note(y: &CompareYear, out: &mut [u8]) {
    let mut l = Line::new(out);
    l.u32(u32::from(y.year));
    if y.valid_days == 0 {
        l.bytes(b" has no data: ");
    } else {
        l.bytes(b" stops after ");
        push_day(&mut l, y, y.valid_days);
        l.bytes(b": ");
    }
    l.bytes(match y.stop {
        CompareStop::PreStart => b"records begin later.".as_slice(),
        CompareStop::Unreadable => b"a month could not be read.",
        CompareStop::Newer => b"a month needs a newer Newt.",
        CompareStop::Capped => b"a day hit the recording limit.",
        CompareStop::Missing | CompareStop::Complete => b"a month is unavailable.",
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monthly_series_ends_on_its_exact_month_end_total() {
        // 2027 against leap 2028: January complete, February missing.
        let mut y = CompareYear { year: 2028, valid_days: 31, stop: CompareStop::Missing, ..CompareYear::default() };
        y.days[..31].fill(600);
        for w in [424, 452, 476] {
            let last = (0..w).map_while(|x| level(&y, true, x, w)).last();
            assert_eq!(last, Some(31 * 600), "plot width {w}");
        }
    }

    #[test]
    fn every_stop_note_fits_one_line() {
        let stops = [CompareStop::PreStart, CompareStop::Missing, CompareStop::Unreadable, CompareStop::Newer, CompareStop::Capped];
        for stop in stops {
            for valid_days in 0..366 {
                let y = CompareYear { year: 2028, valid_days, stop, ..CompareYear::default() };
                let mut buf = [0u8; 144];
                stop_note(&y, &mut buf);
                // 476 px is the narrower (X3) column.
                assert!(width(&buf, 17, false) <= 476, "{stop:?} after day {valid_days}");
            }
        }
    }
}
