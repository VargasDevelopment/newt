// SPDX-License-Identifier: MIT
//! Insights · Habits: the focal month's time-of-save ring and a separate weekday series.
#![forbid(unsafe_code)]

use super::{
    Line, PAGE_LEFT, PAGE_WIDTH, TOUCH,
    activity::{self, BUCKETS_CAP, CREDIT_Y, SAVE_TIME_CAPTION},
    month_name, nav,
};
use crate::{UiCanvas, para, text, width};
use newt_core::reading_history::{ArchiveStatus, BookTimeOfDay, HistoryHabits, RING_TURN};
use newt_ui_canvas::{AnnularWedge, CROSSHATCH, FULL_TURN, Pattern, SOLID};

const _: () = assert!(RING_TURN == FULL_TURN);

/// 4/64 staggered dots, 4 px apart. The shared 25% stipple averaged to the same gray as the
/// thin hatch on a 200+ PPI panel, so Morning is markedly lighter here than every other group.
const MORNING_DOTS: Pattern = Pattern([0x88, 0x00, 0x00, 0x00, 0x22, 0x00, 0x00, 0x00]);
/// 24/64 forward (`/`) diagonal, 3 px runs on an 8 px period: bolder than Night's 1 px lattice.
const AFTERNOON_HATCH: Pattern = Pattern([0x07, 0x0E, 0x1C, 0x38, 0x70, 0xE0, 0xC1, 0x83]);
/// Morning dots, Afternoon diagonal, Evening solid, Night crosshatch; ring and legend share it.
const PATTERNS: [&Pattern; 4] = [&MORNING_DOTS, &AFTERNOON_HATCH, &SOLID, &CROSSHATCH];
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

pub(super) fn draw_heading_text(c: &mut UiCanvas<'_>, right: &[u8]) {
    let head_y = nav::CONTENT_TOP + 6;
    text(c, PAGE_LEFT, head_y, b"Time of day", 32, true, 220);
    let w = width(right, 17, false).min(PAGE_WIDTH - 220);
    text(c, PAGE_LEFT + PAGE_WIDTH - w, head_y + 12, right, 17, false, w);
    text(c, PAGE_LEFT, head_y + 40, SAVE_TIME_CAPTION, 17, false, PAGE_WIDTH);
}

pub(super) fn draw_heading(c: &mut UiCanvas<'_>, h: &HistoryHabits) {
    let mut buf = [0u8; 40];
    let mut l = Line::new(&mut buf);
    l.str(month_name(h.month));
    l.bytes(b" ");
    l.u32(u32::from(h.month / 12));
    if h.in_progress {
        l.bytes(" · so far".as_bytes());
    }
    draw_heading_text(c, &buf);
}

#[inline(never)]
pub(super) fn draw(c: &mut UiCanvas<'_>, h: &HistoryHabits) {
    draw_heading(c, h);
    activity::draw_credit(c);
    let note_y = match h.status {
        // Records that exceed the lifetime total leave no number of this month trustworthy.
        ArchiveStatus::Loaded if h.inconsistent_totals => RING_TOP,
        ArchiveStatus::Loaded => {
            draw_ring_and_legend(c, h, false);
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
fn draw_ring(c: &mut UiCanvas<'_>, h: &HistoryHabits, cx: i32, cy: i32, no_tod: bool) {
    let Some(turns) = h.ring() else {
        // No attributed time, or time that may postdate today: no ring rather than a false claim.
        let msg: &[u8] = if h.future_activity_seen {
            b"Needs the correct date"
        } else if no_tod {
            b"No time-of-day data"
        } else {
            b"No reading recorded"
        };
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
    let total = h.buckets.iter().copied().fold(0, u32::saturating_add);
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
    draw_weekdays_labeled(c, h, b"Minutes by weekday");
}

#[inline(never)]
fn draw_weekdays_labeled(c: &mut UiCanvas<'_>, h: &HistoryHabits, heading: &[u8]) {
    text(c, PAGE_LEFT, WEEKDAYS_Y, heading, 17, true, PAGE_WIDTH);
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

#[inline(never)]
fn draw_ring_and_legend(c: &mut UiCanvas<'_>, h: &HistoryHabits, no_tod: bool) {
    draw_ring(c, h, PAGE_LEFT + OUTER + 2, CY, no_tod);
    if !h.future_activity_seen {
        draw_legend(c, h, CY - 2 * ROW_PITCH + 2);
    }
}

/// Per-book Time of day: shares Habits' ring, legend and weekday bar painters.
#[inline(never)]
pub(super) fn draw_book_time_of_day(c: &mut UiCanvas<'_>, tod: &BookTimeOfDay) {
    draw_heading_text(c, b"All time");
    draw_ring_and_legend(c, &tod.habits, true);
    let mut buf = [0u8; 144];
    let note_y = if tod.habits.covered_days > 0 {
        {
            let mut l = Line::new(&mut buf);
            l.bytes(b"Minutes by weekday");
            if tod.has_cross_ink { l.bytes(b" in Newt"); }
            if tod.truncated_to_year {
                l.bytes(if tod.budget_truncated { b" (newest 6 blocks)".as_slice() } else { b" (last 12 months)" });
            }
        }
        draw_weekdays_labeled(c, &tod.habits, &buf);
        buf[0] = 0;
        NOTES_Y + 4
    } else {
        WEEKDAYS_Y
    };
    {
        let mut l = Line::new(&mut buf);
        if tod.habits.future_activity_seen {
            l.bytes(b"The clock appears earlier than saved records.");
        } else {
            if tod.unknown_seconds != 0 {
                l.dur(tod.unknown_seconds, false);
                l.bytes(b" has no recorded time of day.");
            }
            if tod.habits.capped_weekdays != 0 {
                let s = b" + means a day hit the recording limit.";
                l.bytes(&s[usize::from(tod.unknown_seconds == 0)..]);
            }
        }
    }
    if buf[0] != 0 {
        para(c, PAGE_LEFT, note_y, &buf, 17, PAGE_WIDTH, nav::NAV_RULE_Y - 6);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cstr;
    use newt_core::reading_history::CivilDate;
    use newt_ui_canvas::{FRAME_BYTES, WIDTH};

    fn ink(p: &Pattern) -> u32 {
        p.0.iter().map(|row| row.count_ones()).sum()
    }

    #[test]
    fn time_of_day_patterns_step_up_from_morning_to_night_afternoon_evening() {
        let [morning, afternoon, evening, night] = PATTERNS.map(ink);
        assert!(morning < night && night < afternoon && afternoon < evening, "{:?}", PATTERNS.map(ink));
    }

    #[test]
    fn morning_dots_stand_apart_and_stay_dotted_inside_a_swatch() {
        for (x, y) in (0..8).flat_map(|x| (0..8).map(move |y| (x, y))) {
            if MORNING_DOTS.ink_at(x, y) {
                for (dx, dy) in (-1..=1).flat_map(|dx| (-1..=1).map(move |dy| (dx, dy))) {
                    assert!((dx, dy) == (0, 0) || !MORNING_DOTS.ink_at(x + dx, y + dy), "({x},{y}) touches");
                }
            }
        }
        // At every panel phase, the 14 px interior inside a swatch's outline shows nine dots or more.
        for (ox, oy) in (0..8).flat_map(|x| (0..8).map(move |y| (x, y))) {
            let dots = (ox..ox + 14).flat_map(|x| (oy..oy + 14).map(move |y| (x, y)));
            assert!(dots.filter(|&(x, y)| MORNING_DOTS.ink_at(x, y)).count() >= 9, "phase ({ox},{oy})");
        }
    }

    #[test]
    fn afternoon_hatch_is_a_bold_forward_diagonal_unlike_night() {
        for (y, &row) in AFTERNOON_HATCH.0.iter().enumerate() {
            // One unbroken 3 px run per row (about 2 px across the stripe), moving 1 px left a row.
            assert!((0..8).any(|n| row.rotate_left(n) == 0xE0), "row {y}: {row:#04x}");
            assert_eq!(AFTERNOON_HATCH.0[(y + 1) % 8], row.rotate_left(1), "row {y}");
        }
        // Night's crosshatch never inks two neighbours in a row: 1 px lines only.
        assert!(CROSSHATCH.0.iter().all(|&row| row & row.rotate_left(1) == 0));
    }

    #[test]
    fn ring_and_legend_fill_each_group_with_its_own_pattern() {
        let h = HistoryHabits { status: ArchiveStatus::Loaded, buckets: [3600; 4], ..HistoryHabits::default() };
        let (cx, top) = (PAGE_LEFT + OUTER + 2, CY - 2 * ROW_PITCH + 2);
        let mut frame = [0u8; FRAME_BYTES];
        {
            let mut c = UiCanvas::portrait(Some(&mut frame));
            draw_ring(&mut c, &h, cx, CY, false);
            draw_legend(&mut c, &h, top);
        }
        let black = |x: i32, y: i32| frame[(y * WIDTH as i32 + x) as usize / 8] & (0x80 >> (x & 7)) != 0;
        // Equal groups make quarter wedges, clockwise from noon; sample an 8 px block mid-wedge.
        let d = (INNER + OUTER) / 2 * 707 / 1000;
        // Spelled out, not read from PATTERNS, so a fill swapped back in the table fails here too.
        let fills = [&MORNING_DOTS, &AFTERNOON_HATCH, &SOLID, &CROSSHATCH];
        for (k, (pattern, (sx, sy))) in fills.iter().zip([(1, -1), (1, 1), (-1, 1), (-1, -1)]).enumerate() {
            let (wx, wy) = (cx + sx * d - 4, CY + sy * d - 4);
            let swatch_y = top + ROW_PITCH * k as i32 + 4;
            let wedge = (wx..wx + 8).flat_map(|x| (wy..wy + 8).map(move |y| (x, y)));
            let swatch = (LEGEND_X + 1..LEGEND_X + 15).flat_map(|x| (swatch_y..swatch_y + 14).map(move |y| (x, y)));
            for (x, y) in wedge.chain(swatch) {
                assert_eq!(black(x, y), pattern.ink_at(x, y), "group {k} at ({x},{y})");
            }
        }
    }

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
