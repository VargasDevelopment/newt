// SPDX-License-Identifier: MIT
//! Insights · Habits: the focal month's time-of-save ring and a separate weekday series.
#![forbid(unsafe_code)]

use super::{
    Line, PAGE_LEFT, PAGE_WIDTH, TOUCH,
    activity::{self, BUCKETS_CAP, CREDIT_Y, SAVE_TIME_CAPTION},
    month_name, nav,
};
use crate::{UiCanvas, para, text, width};
use newt_core::reading_history::{ArchiveStatus, HistoryHabits, RING_TURN};
use newt_ui_canvas::{AnnularWedge, CROSSHATCH, FULL_TURN, HATCH_FWD, LIGHT_STIPPLE, Pattern, SOLID};

const _: () = assert!(RING_TURN == FULL_TURN);

/// Morning dots, Afternoon diagonal, Evening solid, Night crosshatch.
const PATTERNS: [&Pattern; 4] = [&LIGHT_STIPPLE, &HATCH_FWD, &SOLID, &CROSSHATCH];
const HOURS: [&[u8]; 4] = [b"05:00-12:00", b"12:00-17:00", b"17:00-21:00", b"21:00-05:00"];
const WEEKDAYS: [&[u8]; 7] = [b"Mon", b"Tue", b"Wed", b"Thu", b"Fri", b"Sat", b"Sun"];
const OUTER: i32 = if TOUCH { 100 } else { 107 };
const INNER: i32 = if TOUCH { 56 } else { 59 };
const RING_GAP: i32 = if TOUCH { 26 } else { 28 };
const BAR_H: i32 = if TOUCH { 32 } else { 40 };
const ROW_PITCH: i32 = 52;
const RING_TOP: i32 = nav::CONTENT_TOP + 46 + RING_GAP;
const LEGEND_X: i32 = PAGE_LEFT + 2 * OUTER + 28;
const CY: i32 = RING_TOP + OUTER;
const WEEKDAYS_Y: i32 = CY + OUTER + 10;
const BASE_Y: i32 = WEEKDAYS_Y + 42 + BAR_H;
/// Lowest note origin: below the weekday bars.
const NOTES_Y: i32 = BASE_Y + 26;
const NOTES_LIMIT: i32 = CREDIT_Y - 6;
/// Two 17 px lines, the measured canvas height every required note is tested against.
const NOTE_ROOM: i32 = 47;
const _: () = assert!(NOTES_LIMIT - NOTES_Y >= NOTE_ROOM);

/// Index of a unique positive maximum among displayed values, so values that tie after
/// formatting never crown a leader, and none at all on sparse or partial months.
fn leader(h: &HistoryHabits, seconds: impl Iterator<Item = u32>) -> Option<usize> {
    if !h.leader_supported() {
        return None;
    }
    // Labels floor to whole minutes and show 1-59 s as "<1": rank by that.
    let values = seconds.map(|s| if s < 60 { u32::from(s > 0) } else { s / 60 + 1 });
    let (mut best, mut at, mut tied) = (0, None, false);
    for (i, v) in values.enumerate() {
        if v > best {
            (best, at, tied) = (v, Some(i), false);
        } else if v == best && v > 0 {
            tied = true;
        }
    }
    if tied { None } else { at }
}

pub(super) fn draw_heading(c: &mut UiCanvas<'_>, h: &HistoryHabits) {
    let head_y = nav::CONTENT_TOP + 6;
    text(c, PAGE_LEFT, head_y, b"Time of day", 32, true, 220);
    let mut buf = [0u8; 40];
    let mut l = Line::new(&mut buf);
    l.str(month_name(h.month));
    l.bytes(b" ");
    l.u32(u32::from(h.month / 12));
    if h.in_progress {
        l.bytes(" · so far".as_bytes());
    }
    let w = width(&buf, 17, false).min(PAGE_WIDTH - 220);
    text(c, PAGE_LEFT + PAGE_WIDTH - w, head_y + 12, &buf, 17, false, w);
    text(c, PAGE_LEFT, head_y + 40, SAVE_TIME_CAPTION, 17, false, PAGE_WIDTH);
}

#[inline(never)]
pub(super) fn draw(c: &mut UiCanvas<'_>, h: &HistoryHabits) {
    draw_heading(c, h);
    activity::draw_credit(c);
    let note_y = match h.status {
        // Records that exceed the lifetime total leave no number of this month trustworthy.
        ArchiveStatus::Loaded if h.inconsistent_totals => RING_TOP,
        ArchiveStatus::Loaded => {
            draw_ring(c, h, PAGE_LEFT + OUTER + 2, CY);
            if !h.future_activity_seen {
                draw_legend(c, h, CY - 2 * ROW_PITCH + 2);
            }
            if h.covered_days == 0 {
                WEEKDAYS_Y
            } else {
                draw_weekdays(c, h);
                NOTES_Y
            }
        }
        status => {
            let mut buf = [0u8; 64];
            let mut l = Line::new(&mut buf);
            l.str(month_name(h.month));
            l.bytes(b" ");
            l.u32(u32::from(h.month / 12));
            l.bytes(match status {
                ArchiveStatus::Unsupported => b" is from a newer Newt.".as_slice(),
                ArchiveStatus::Absent if h.in_records => b" unavailable.",
                ArchiveStatus::Absent => b": no reading recorded.",
                _ => b" could not be read.",
            });
            para(c, PAGE_LEFT, RING_TOP, &buf, 21, PAGE_WIDTH, RING_TOP + 60);
            RING_TOP + 64
        }
    };
    draw_notes(c, h, note_y);
}

#[inline(never)]
fn draw_ring(c: &mut UiCanvas<'_>, h: &HistoryHabits, cx: i32, cy: i32) {
    let Some(turns) = h.ring() else {
        // No attributed time, or time that may postdate today: no ring rather than a false claim.
        let msg: &[u8] = if h.future_activity_seen { b"Needs the correct date" } else { b"No reading recorded" };
        let w = width(msg, 17, false);
        text(c, cx - w / 2, cy - 10, msg, 17, false, w);
        return;
    };
    let (inner, outer) = (INNER as u16, OUTER as u16);
    for (k, pattern) in PATTERNS.iter().enumerate() {
        let sweep = turns[k + 1] - turns[k];
        if let Some(wedge) = AnnularWedge::from_radii(cx, cy, inner, outer, turns[k] as u16, sweep) {
            c.annular_wedge(wedge, Some(pattern));
        }
    }
    // Hairline edges keep the light Morning dots legible against paper.
    for r in [INNER - 1, OUTER] {
        if let Some(edge) = AnnularWedge::from_radii(cx, cy, r as u16, r as u16 + 1, 0, FULL_TURN) {
            c.annular_wedge(edge, None);
        }
    }
    let total = h.buckets.iter().map(|&b| u64::from(b)).sum::<u64>().min(u64::from(u32::MAX)) as u32;
    let room = 2 * INNER - 8;
    let mut buf = [0u8; 24];
    Line::new(&mut buf).dur(total, true);
    let px = if width(&buf, 21, true) <= room { 21 } else { 17 };
    if width(&buf, px, true) > room {
        // Whole hours when "h min" overflows the hole; the legend keeps the exact split.
        let mut l = Line::new(&mut buf);
        l.u32(total / 3600);
        l.bytes(b" h");
    }
    let w = width(&buf, px, true).min(room);
    text(c, cx - w / 2, cy - 18, &buf, px, true, w);
    let tw = width(b"total", 16, false);
    text(c, cx - tw / 2, cy + 8, b"total", 16, false, tw);
}

#[inline(never)]
fn draw_legend(c: &mut UiCanvas<'_>, h: &HistoryHabits, top: i32) {
    let (x, right) = (LEGEND_X, PAGE_LEFT + PAGE_WIDTH);
    let lead = leader(h, h.buckets.iter().copied());
    for (k, pattern) in PATTERNS.iter().enumerate() {
        let y = top + ROW_PITCH * k as i32;
        for row in y + 3..y + 19 {
            c.span(row, x, x + 16, pattern);
        }
        c.outline(x, y + 3, 16, 16);
        let bold = lead == Some(k);
        let mut buf = [0u8; 24];
        Line::new(&mut buf).dur(h.buckets[k], true);
        let vw = width(&buf, 17, bold);
        text(c, right - vw, y + 1, &buf, 17, bold, vw);
        let (label, room) = (BUCKETS_CAP[k].as_bytes(), label_room(vw));
        // A long total (up to 564 h) leaves the label less room: step down, never ellipsize.
        let px = if width(label, 19, bold) <= room { 19 } else { 17 };
        text(c, x + 26, y, label, px, bold, room);
        text(c, x + 26, y + 24, HOURS[k], 15, false, right - x - 26);
    }
}

/// Legend label width left of a value `vw` px wide.
fn label_room(vw: i32) -> i32 {
    (PAGE_LEFT + PAGE_WIDTH - vw - 8 - LEGEND_X - 26).max(0)
}

/// Monday-Sunday daily seconds on one zero baseline.
#[inline(never)]
fn draw_weekdays(c: &mut UiCanvas<'_>, h: &HistoryHabits) {
    text(c, PAGE_LEFT, WEEKDAYS_Y, b"Minutes by weekday", 17, true, PAGE_WIDTH);
    let base = BASE_Y;
    let col = PAGE_WIDTH / 7;
    let most = h.weekday_seconds.iter().copied().max().unwrap_or(0);
    // A capped total is a lower bound, so it could outrank any leader but itself.
    let lead = leader(h, h.weekday_seconds.iter().copied())
        .filter(|&i| h.capped_weekdays & !(1 << i) == 0);
    c.rect(PAGE_LEFT, base, PAGE_WIDTH, 1, true);
    for (i, &sec) in h.weekday_seconds.iter().enumerate() {
        let mid = PAGE_LEFT + col * i as i32 + col / 2;
        let bold = lead == Some(i);
        let bh = if most == 0 { 0 } else { ((u64::from(sec) * BAR_H as u64).div_ceil(u64::from(most))) as i32 };
        if bh > 0 {
            c.rect(mid - 14, base - bh, 28, bh, true);
        }
        if h.weekday_days[i] == 0 {
            // No trusted date fell on this weekday: a dash, not a zero.
            c.rect(mid - 5, base - 11, 10, 2, true);
        } else {
            let mut buf = [0u8; 12];
            let mut l = Line::new(&mut buf);
            if (1..60).contains(&sec) {
                l.bytes(b"<1");
            } else {
                l.u32(sec / 60);
            }
            if h.capped_weekdays & (1 << i) != 0 {
                l.bytes(b"+");
            }
            let vw = width(&buf, 15, bold);
            text(c, mid - vw / 2, base - bh - 20, &buf, 15, bold, vw);
        }
        let dw = width(WEEKDAYS[i], 16, bold);
        text(c, mid - dw / 2, base + 5, WEEKDAYS[i], 16, bold, dw);
    }
}

#[inline(never)]
fn draw_notes(c: &mut UiCanvas<'_>, h: &HistoryHabits, top: i32) {
    let mut buf = [0u8; 144];
    format_notes(h, &mut buf);
    if buf[0] != 0 {
        let _ = activity::draw_fit_para(c, PAGE_LEFT, top, &buf, 17, PAGE_WIDTH, NOTES_LIMIT - top);
    }
}

/// The note under the chart: every required caveat that applies, else the observation.
/// Conflicting totals replace the chart, so they stand alone; otherwise one clock caveat
/// leads and the data caveats are always appended.
fn format_notes(h: &HistoryHabits, buf: &mut [u8]) {
    if h.inconsistent_totals {
        Line::new(buf).bytes(b"Saved source records do not match. Habits needs consistent records.");
        return;
    }
    let state: &[u8] = if h.future_activity_seen {
        b"The clock appears earlier than saved records."
    } else if !h.clock_trusted {
        b"The clock is unset."
    } else {
        b""
    };
    if state.is_empty() && h.records_start.is_none() && h.capped_weekdays == 0 {
        if let Some(lead) = h.insights.lead {
            activity::format_insight(&lead, buf);
        }
        return;
    }
    let mut l = Line::new(buf);
    l.bytes(state);
    if let Some(start) = h.records_start {
        l.bytes(if state.is_empty() { b"Records start on " } else { b" Records start on " });
        l.u32(u32::from(start.ymd().2));
        l.bytes(b" ");
        l.str(month_name(h.month));
        l.bytes(b".");
    }
    if h.capped_weekdays != 0 {
        let first = state.is_empty() && h.records_start.is_none();
        l.bytes(if first { b"+ means a day hit the recording limit." } else { b" + means a day hit the recording limit." });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cstr;
    use newt_core::reading_history::CivilDate;

    #[test]
    fn every_caveat_combination_is_stated_and_fits_its_reserved_room() {
        // September is the widest month name; 476 px is the narrower (X3) column.
        let month = 2027 * 12 + 8;
        let base = HistoryHabits { month, status: ArchiveStatus::Loaded, clock_trusted: true, ..HistoryHabits::default() };
        let states: [(HistoryHabits, &str); 4] = [
            (base, ""),
            (HistoryHabits { future_activity_seen: true, ..base }, "clock appears earlier"),
            (HistoryHabits { inconsistent_totals: true, ..base }, "do not match"),
            (HistoryHabits { clock_trusted: false, ..base }, "clock is unset"),
        ];
        for (state, phrase) in states {
            for start in [None, CivilDate::from_ymd(2027, 9, 30)] {
                for capped in [0, 1] {
                    let h = HistoryHabits { records_start: start, capped_weekdays: capped, ..state };
                    if phrase.is_empty() && start.is_none() && capped == 0 {
                        continue;
                    }
                    let mut buf = [0u8; 144];
                    format_notes(&h, &mut buf);
                    let note = core::str::from_utf8(cstr(&buf)).unwrap_or_default();
                    assert!(note.contains(phrase), "{note:?}");
                    // Conflicting totals withhold the chart, so its data caveats go with it.
                    let charted = !h.inconsistent_totals;
                    assert_eq!(note.contains("Records start on 30 September."), charted && start.is_some(), "{note:?}");
                    assert_eq!(note.contains("+ means a day hit"), charted && capped != 0, "{note:?}");
                    assert!(!note.starts_with(' ') && !note.ends_with(' '), "{note:?}");
                    assert!(activity::fits_para(&buf, 17, 476, NOTE_ROOM), "{note:?}");
                }
            }
        }
    }

    #[test]
    fn every_legend_label_fits_beside_the_longest_total() {
        // A month holds at most 31 capped days: 564 h 59 min is the widest total.
        let mut buf = [0u8; 24];
        let mut widest = 0;
        for hours in [100, 444, 488, 564] {
            for minutes in 0..60 {
                Line::new(&mut buf).dur(hours * 3600 + minutes * 60, true);
                widest = widest.max(width(&buf, 17, true));
            }
        }
        for label in BUCKETS_CAP {
            assert!(width(label.as_bytes(), 17, true) <= label_room(widest), "{label}");
        }
    }
}
