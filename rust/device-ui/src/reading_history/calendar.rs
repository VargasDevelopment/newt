// SPDX-License-Identifier: MIT
//! Calendar marks share a fixed minute scale across all three layouts.
#![forbid(unsafe_code)]

use super::{Line, MONTHS, PAGE_LEFT, PAGE_WIDTH, TOUCH, month_name, nav};
use crate::{SystemPage, UiCanvas, text, width};
use newt_core::{
    app::Action,
    reading_history::{CalendarDay, CalendarScope, HistoryCalendar, HistoryTap, HistoryVisit},
    stats_graph_data::stats_weekday,
};
use newt_system_ui::{Card, HitTargetSink};
use newt_ui_canvas::{AnnularWedge, LIGHT_STIPPLE, MEDIUM_STIPPLE, Pattern, SOLID};

const MID: i32 = PAGE_LEFT + PAGE_WIDTH / 2;
const TOP: i32 = nav::CONTENT_TOP + 8;
const FULL_MARK_HALF: i32 = 5;
const HEATMAP: HeatmapLayout = HeatmapLayout::for_column(PAGE_LEFT, PAGE_WIDTH);
const _: () = assert!(
    HEATMAP.label_max_w >= HeatmapLayout::LABEL_RESERVE
        && HEATMAP.first_x - HEATMAP.mark_half >= PAGE_LEFT + HeatmapLayout::LABEL_RESERVE + HeatmapLayout::MIN_GUTTER
        && HEATMAP.col_x(30) + HEATMAP.mark_half < PAGE_LEFT + PAGE_WIDTH
        && HEATMAP.step - (HEATMAP.mark_half * 2 + 1) >= 3
);

/// Horizontal column geometry for the 31-day annual heatmap, derived purely
/// from the page column `[page_left, page_left + page_width)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct HeatmapLayout {
    label_x: i32,
    label_max_w: i32,
    first_x: i32,
    step: i32,
    mark_half: i32,
}

impl HeatmapLayout {
    /// Widest `MONTHS` glyph ink (`May`) at 17 px regular ends at `label_x + 32`;
    /// reserve 34 px plus at least 8 px of clear paper before day 1's leftmost ink.
    const LABEL_RESERVE: i32 = 34;
    const MIN_GUTTER: i32 = 8;
    /// Hard text-clip gap kept clear of day 1's leftmost ink pixel.
    const CLIP_GUTTER: i32 = 6;
    /// Centered `"31"` header at 16 px bold extends 6 px right of day 31's center;
    /// reserve 8 px so `"31"` and day 31's mark stay inside `page_left + page_width`.
    const RIGHT_PAD: i32 = 8;
    const MAX_STEP: i32 = 14;
    const MIN_STEP: i32 = 8;

    const fn for_column(page_left: i32, page_width: i32) -> Self {
        let mut step = Self::MAX_STEP;
        while step > Self::MIN_STEP {
            let half = Self::mark_half_for(step);
            let needed = Self::LABEL_RESERVE + Self::MIN_GUTTER + half + 30 * step + Self::RIGHT_PAD;
            if needed <= page_width {
                break;
            }
            step -= 1;
        }
        let mark_half = Self::mark_half_for(step);
        let first_x = page_left + page_width - Self::RIGHT_PAD - 30 * step;
        let max_w = first_x - mark_half - Self::CLIP_GUTTER - page_left;
        let label_max_w = if max_w > 42 { 42 } else { max_w };
        Self { label_x: page_left, label_max_w, first_x, step, mark_half }
    }

    /// Half-width of a filled day block (`2 * half + 1` px wide), leaving at least
    /// 3 px of clear paper between adjacent columns.
    const fn mark_half_for(step: i32) -> i32 {
        let half = (step - 4) / 2;
        if half > FULL_MARK_HALF { FULL_MARK_HALF } else { half }
    }

    const fn col_x(self, day_index: i32) -> i32 {
        self.first_x + day_index * self.step
    }
}

#[inline(never)]
pub(super) fn centered(c: &mut UiCanvas<'_>, x: i32, y: i32, label: &[u8], size: u32, bold: bool) {
    let w = width(label, size, bold).min(PAGE_WIDTH);
    text(c, x - w / 2, y, label, size, bold, w);
}

fn pattern(day: CalendarDay) -> &'static Pattern {
    match day {
        CalendarDay::UnderMinute | CalendarDay::Light => &LIGHT_STIPPLE,
        CalendarDay::Medium => &MEDIUM_STIPPLE,
        _ => &SOLID,
    }
}

#[inline(never)]
fn mark(c: &mut UiCanvas<'_>, x: i32, y: i32, day: CalendarDay, half: i32) {
    match day {
        CalendarDay::Blank => {}
        CalendarDay::Missing | CalendarDay::PreStart => {
            let r = half.min(4);
            c.line(x - r, y - r, x + r, y + r, 1, true);
            c.line(x - r, y + r, x + r, y - r, 1, true);
        }
        CalendarDay::VerifiedZero => {
            let r = half.min(2);
            c.outline(x - r, y - r, r * 2 + 1, r * 2 + 1);
        }
        _ => {
            for row in y - 8..y + 8 { c.span(row, x - half, x + half + 1, pattern(day)); }
        }
    }
}

fn legend_in(c: &mut UiCanvas<'_>, page_left: i32, page_width: i32, nav_rule_y: i32, mark_half: i32) {
    use CalendarDay::*;
    let y = nav_rule_y - 64;
    let title = b"Minutes";
    let title_w = width(title, 17, true);
    text(c, page_left, y, title, 17, true, title_w);
    let items: [(CalendarDay, &[u8]); 4] = [
        (VerifiedZero, b"0"), (Light, b"<20"), (Medium, b"20-44"), (Heavy, b"45+"),
    ];
    let text_dx = mark_half + 9;
    let left_radius = |day| if day == VerifiedZero { mark_half.min(2) } else { mark_half };
    let mut metrics = [(0i32, 0i32); 4];
    let mut total_items = 0i32;
    for (i, &(day, label)) in items.iter().enumerate() {
        let lw = width(label, 17, false);
        let iw = left_radius(day) + text_dx + lw;
        metrics[i] = (lw, iw);
        total_items += iw;
    }
    let free = (page_width - title_w - total_items).max(0);
    let mut used = title_w;
    for (i, &(day, label)) in items.iter().enumerate() {
        let (lw, iw) = metrics[i];
        let x = page_left + used + free * (i as i32 + 1) / 4;
        let cx = x + left_radius(day);
        mark(c, cx, y + 9, day, mark_half);
        let rem = page_left + page_width - (cx + text_dx);
        if rem > 0 {
            text(c, cx + text_dx, y, label, 17, false, lw.min(rem));
        }
        used += iw;
    }
    let no_data_r = mark_half.min(4);
    mark(c, page_left + no_data_r + 1, y + 41, Missing, mark_half);
    text(c, page_left + no_data_r + 15, y + 32, b"No data", 17, false, 90);
    let hint = b"Days read count from 1 min";
    let hint_w = width(hint, 17, false);
    text(c, page_left + page_width - hint_w, y + 32, hint, 17, false, hint_w);
}

fn draw_annual_in(
    c: &mut UiCanvas<'_>,
    data: &HistoryCalendar,
    layout: HeatmapLayout,
    page_width: i32,
    nav_rule_y: i32,
    touch: bool,
) {
    heatmap_in(c, data, layout, nav_rule_y, touch);
    legend_in(c, layout.label_x, page_width, nav_rule_y, layout.mark_half);
}

fn heatmap_in(
    c: &mut UiCanvas<'_>,
    data: &HistoryCalendar,
    layout: HeatmapLayout,
    nav_rule_y: i32,
    touch: bool,
) {
    let pitch = if touch { 22 } else { 24 };
    let first = nav_rule_y - 89 - pitch * 11;
    for (day, label) in [(1,"1"), (5,"5"), (10,"10"), (15,"15"), (20,"20"), (25,"25"), (31,"31")] {
        centered(c, layout.col_x(day - 1), first - 32, label.as_bytes(), 16, true);
    }
    for (i, row) in data.rows.iter().enumerate() {
        let y = first + i as i32 * pitch;
        text(c, layout.label_x, y - 9, MONTHS[i].as_bytes(), 17, false, layout.label_max_w);
        for (j, day) in row.days().enumerate() {
            mark(c, layout.col_x(j as i32), y, day, layout.mark_half);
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
        mark(c, cx + 18, y + 14, day, FULL_MARK_HALF);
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
        if data.future_activity_seen {
            line.str("Dates conflict with the clock. Check the date.");
        } else if data.inconsistent_totals {
            line.str("The saved records disagree with All time.");
        } else if !data.clock_trusted() {
            line.str("The clock is unset. Only saved dates are shown.");
        } else if data.annual && data.in_progress() && !data.partial {
            line.str("Rings need a full year of records.");
        } else {
            line.coverage(&data.coverage, data.partial);
        }
    }
    if data.future_activity_seen || data.inconsistent_totals || data.coverage.loaded_months == 0 {
        text(c, PAGE_LEFT, TOP + 42, b"See All time for recorded totals.", 19, false, PAGE_WIDTH);
        text(c, PAGE_LEFT, TOP + 68, &note_buf, 17, false, PAGE_WIDTH);
        return;
    }
    let mut turns_buf = [0; 32];
    if let CalendarScope::Book { start } = data.scope {
        // Per-book records do not store daily page turns.
        if let Some(start) = start && data.clock_trusted() && data.coverage.is_complete() {
            let mut tmp = [0u8; 24];
            crate::stats::format_stats_day(start.day(), &mut tmp);
            let mut line = Line::new(&mut note_buf);
            line.bytes(b"Started ");
            line.bytes(crate::cstr(&tmp));
            line.bytes(b".");
        }
    } else {
        let mut line = Line::new(&mut turns_buf);
        if data.turns == u32::MAX { line.str("At least "); }
        line.u32(data.turns);
        line.str(if data.turns == 1 { " page turn" } else { " page turns" });
    }
    let tw = width(&turns_buf, 17, false);
    let mut buf = [0; 64];
    Line::new(&mut buf).time_and_days(data.seconds, data.capped, data.days_read);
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

#[inline(never)]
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
        page.record_scoped_target(target, Action::Activate, Some(HistoryTap::ToggleYear.index()), visit.view as u8 + 1);
    }
    let c = page.canvas();
    if visit.rings() {
        let mut ybuf = [0; 8];
        Line::new(&mut ybuf).u32(data.date.ymd().0.into());
        text(c, PAGE_LEFT, TOP + 40, &ybuf, 21, false, 120);
        rings(c, data);
    } else {
        summary(c, data);
        if data.annual {
            draw_annual_in(c, data, HEATMAP, PAGE_WIDTH, nav::NAV_RULE_Y, TOUCH);
        } else {
            month(c, data);
            legend_in(c, PAGE_LEFT, PAGE_WIDTH, nav::NAV_RULE_Y, FULL_MARK_HALF);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use newt_core::{
        frame::{FRAME_BYTES, HEIGHT, WIDTH},
        reading_history::{ArchiveStatus, CivilDate},
        reading_stats::{
            StatsCounters, StatsFold, StatsLease, StatsMark, StatsSeed,
            empty_stats_month, fold_ledger, seed_ledger,
        },
        stats_clock::stats_clock,
        time_zone::ClockTime,
    };

    /// Supported & target screen layouts: (name, page_left, page_width, nav_rule_y, touch).
    /// Covers 480 px screens (X4 Classic / X4 Pro with 26 px or 24 px margins, touch & non-touch),
    /// 528 px X3 (button-only), and 552 px A4 (both bezel-inset 480 px and full 504 px columns).
    const LAYOUTS: &[(&str, i32, i32, i32, bool)] = &[
        ("480px-26-touch", 26, 428, 674, true),
        ("480px-26-keys", 26, 428, 670, false),
        ("480px-24-touch", 24, 432, 674, true),
        ("480px-24-keys", 24, 432, 670, false),
        ("x3-528px", 26, 476, 670, false),
        ("a4-552px-inset", 36, 480, 674, true),
        ("a4-552px-full", 24, 504, 674, true),
    ];

    fn ink(frame: &[u8; FRAME_BYTES], x: i32, y: i32) -> bool {
        let idx = (y as usize) * WIDTH + (x as usize);
        frame[idx / 8] & (0x80 >> (idx % 8)) != 0
    }

    fn populated_calendar(fill: impl Fn(usize, usize) -> Option<u16>) -> HistoryCalendar {
        let dec31 = CivilDate::from_ymd(2027, 12, 31).unwrap();
        let next_jan1 = CivilDate::from_ymd(2028, 1, 1).unwrap();
        let mut ledger = seed_ledger(&StatsSeed {
            open: true,
            lease: StatsLease { digest: [1; 32], ..StatsLease::default() },
            ..StatsSeed::default()
        });
        let clock = |year, month, day| stats_clock(ClockTime { year, month, day, hour: 12, ..ClockTime::default() });
        let prev_dec = CivilDate::from_ymd(2026, 12, 31).unwrap().month_key();
        let next_jan = next_jan1.month_key();
        // Span 2026-12..2028-01 so all twelve 2027 months come strictly from the loader closure
        // without oldest-month PreStart masking January.
        ledger = fold_ledger(&ledger, &StatsFold {
            counters: StatsCounters { milliseconds: 60_000, pages: 1, sessions: 1 },
            clock: clock(2026, 12, 31), end_reached: false, mark: StatsMark::None,
            cross_ink_finished: false, permille: 0,
        }, Some(&empty_stats_month(prev_dec)));
        ledger = fold_ledger(&ledger, &StatsFold {
            counters: StatsCounters { milliseconds: 120_000, pages: 2, sessions: 2 },
            clock: clock(2028, 1, 1), end_reached: false, mark: StatsMark::None,
            cross_ink_finished: false, permille: 0,
        }, Some(&empty_stats_month(next_jan)));
        const DAYS_2027: [usize; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
        HistoryCalendar::query(dec31, true, Some(next_jan1), &ledger, None, |month_key, block| {
            let m = usize::from(month_key % 12);
            *block = empty_stats_month(month_key);
            let mut has_any = false;
            for d in 0..DAYS_2027[m] {
                if let Some(secs) = fill(m, d) {
                    block.day_seconds[d] = secs;
                    block.bucket_seconds[0] += u32::from(secs);
                    has_any = true;
                }
            }
            if has_any { ArchiveStatus::Loaded } else { ArchiveStatus::Absent }
        })
    }

    fn paint_heatmap_layer(
        data: &HistoryCalendar, layout: HeatmapLayout, nav_rule_y: i32, touch: bool,
    ) -> [u8; FRAME_BYTES] {
        let mut frame = [0u8; FRAME_BYTES];
        let mut c = UiCanvas::portrait(Some(&mut frame));
        heatmap_in(&mut c, data, layout, nav_rule_y, touch);
        frame
    }

    fn paint_marks_only(
        data: &HistoryCalendar, layout: HeatmapLayout, nav_rule_y: i32, touch: bool,
    ) -> [u8; FRAME_BYTES] {
        let mut frame = [0u8; FRAME_BYTES];
        let mut c = UiCanvas::portrait(Some(&mut frame));
        let pitch = if touch { 22 } else { 24 };
        let first = nav_rule_y - 89 - pitch * 11;
        for (i, row) in data.rows.iter().enumerate() {
            let y = first + i as i32 * pitch;
            for (j, day) in row.days().enumerate() {
                mark(&mut c, layout.col_x(j as i32), y, day, layout.mark_half);
            }
        }
        frame
    }

    fn row_ink_x_bounds(frame: &[u8; FRAME_BYTES], x0: i32, x1: i32, y0: i32, y1: i32) -> Option<(i32, i32)> {
        let mut min_x = i32::MAX;
        let mut max_x = i32::MIN;
        for y in y0.max(0)..y1.min(HEIGHT as i32) {
            for x in x0.max(0)..x1.min(WIDTH as i32) {
                if ink(frame, x, y) {
                    min_x = min_x.min(x);
                    max_x = max_x.max(x);
                }
            }
        }
        (min_x <= max_x).then_some((min_x, max_x))
    }

    fn has_label_mark_overlap_or_small_gutter(
        data: &HistoryCalendar, layout: HeatmapLayout, page_left: i32, page_width: i32,
        nav_rule_y: i32, touch: bool, min_gutter: i32,
    ) -> Option<(&'static str, i32, i32)> {
        let blank = HistoryCalendar::empty_book(
            CivilDate::from_ymd(2026, 12, 31).unwrap(), true, Some(CivilDate::from_ymd(2026, 12, 31).unwrap()),
        );
        let labels_frame = paint_heatmap_layer(&blank, layout, nav_rule_y, touch);
        let marks_frame = paint_marks_only(data, layout, nav_rule_y, touch);
        let pitch = if touch { 22 } else { 24 };
        let first = nav_rule_y - 89 - pitch * 11;
        for i in 0..12 {
            let y = first + i as i32 * pitch;
            let (y0, y1) = (y - 9, y + 9);
            // Direct pixel-level overlap check anywhere in the row band.
            for py in y0..y1 {
                for px in 0..WIDTH as i32 {
                    if ink(&labels_frame, px, py) && ink(&marks_frame, px, py) {
                        return Some((MONTHS[i], px, px));
                    }
                }
            }
            let (_, label_right) = row_ink_x_bounds(&labels_frame, 0, WIDTH as i32, y0, y1).unwrap();
            let (mark_left, mark_right) = row_ink_x_bounds(&marks_frame, 0, WIDTH as i32, y0, y1).unwrap();
            let white_gutter = mark_left - label_right - 1;
            if white_gutter < min_gutter || mark_left < page_left || mark_right >= page_left + page_width {
                return Some((MONTHS[i], label_right, mark_left));
            }
        }
        None
    }

    fn ink_segments_in(
        frame: &[u8; FRAME_BYTES], x0: i32, x1: i32, y0: i32, y1: i32, min_gap: i32,
    ) -> [Option<(i32, i32)>; 16] {
        let mut out = [None; 16];
        let mut count = 0usize;
        let mut cur: Option<(i32, i32)> = None;
        for x in x0.max(0)..x1.min(WIDTH as i32) {
            let lit = (y0..y1).any(|y| ink(frame, x, y));
            if lit {
                match cur {
                    Some((a, b)) if x <= b + min_gap => cur = Some((a, x)),
                    Some(seg) => {
                        if count < out.len() { out[count] = Some(seg); count += 1; }
                        cur = Some((x, x));
                    }
                    None => cur = Some((x, x)),
                }
            }
        }
        if let Some(seg) = cur && count < out.len() {
            out[count] = Some(seg);
        }
        out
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

    #[test]
    fn year_heatmap_geometry_and_pixels_stay_clear_across_all_layouts() {
        let heavy = populated_calendar(|_, _| Some(3600));
        let missing = populated_calendar(|_, _| None);
        let zero = populated_calendar(|_, _| Some(0));
        let mixed = populated_calendar(|m, d| match (m, d % 4) {
            (0..=9, _) => None,
            (_, 0) => Some(3600),
            (_, 1) => Some(1800),
            (_, 2) => Some(600),
            _ => Some(0),
        });
        let blank = HistoryCalendar::empty_book(
            CivilDate::from_ymd(2026, 12, 31).unwrap(), true, Some(CivilDate::from_ymd(2026, 12, 31).unwrap()),
        );

        // Confirm fixtures actually produced the intended CalendarDay kind on every month.
        for i in 0..12 {
            assert_eq!(heavy.rows[i].days().next(), Some(CalendarDay::Heavy));
            assert_eq!(missing.rows[i].days().next(), Some(CalendarDay::Missing));
            assert_eq!(zero.rows[i].days().next(), Some(CalendarDay::VerifiedZero));
        }

        // Confirm LABEL_RESERVE covers every month's measured text_width on the Inter atlas.
        for &m in &MONTHS {
            assert!(
                width(m.as_bytes(), 17, false) <= HeatmapLayout::LABEL_RESERVE + 1,
                "month {m} width {} exceeds reserve", width(m.as_bytes(), 17, false)
            );
        }

        for &(name, page_left, page_width, nav_rule_y, touch) in LAYOUTS {
            let page_right = page_left + page_width;
            let layout = HeatmapLayout::for_column(page_left, page_width);

            // 1. Every month label fits unclipped inside label_max_w and leaves >= 6 px clear gutter.
            for &m in &MONTHS {
                assert!(
                    width(m.as_bytes(), 17, false) <= layout.label_max_w,
                    "{name}: month {m} width {} exceeds label_max_w {}",
                    width(m.as_bytes(), 17, false), layout.label_max_w
                );
            }
            assert!(
                layout.first_x - layout.mark_half >= page_left + HeatmapLayout::LABEL_RESERVE + 6,
                "{name}: day 1 left edge {} too close to label",
                layout.first_x - layout.mark_half
            );
            assert!(
                layout.col_x(30) + layout.mark_half < page_right,
                "{name}: day 31 right edge {} exceeds page_right {page_right}",
                layout.col_x(30) + layout.mark_half
            );
            assert!(
                layout.step - (layout.mark_half * 2 + 1) >= 3,
                "{name}: inter-column gap < 3 px (step={}, half={})",
                layout.step, layout.mark_half
            );

            // 2. Pixel-level verification: zero overlap & >= 8 px clear paper gutter on every month
            // for both Heavy 45+ solid blocks and Missing X marks.
            for (kind, cal) in [("heavy", &heavy), ("missing", &missing)] {
                assert_eq!(
                    has_label_mark_overlap_or_small_gutter(cal, layout, page_left, page_width, nav_rule_y, touch, 8),
                    None,
                    "{name}/{kind}: label/mark overlap or insufficient gutter"
                );
            }

            // 3. Full rendered heatmap stays strictly inside [page_left, page_right) for every mark kind.
            let pitch = if touch { 22 } else { 24 };
            let first = nav_rule_y - 89 - pitch * 11;
            for (kind, cal) in [("heavy", &heavy), ("missing", &missing), ("zero", &zero), ("mixed", &mixed)] {
                let frame = paint_heatmap_layer(cal, layout, nav_rule_y, touch);
                let (min_x, max_x) = row_ink_x_bounds(&frame, 0, WIDTH as i32, first - 36, first + 12 * pitch).unwrap();
                assert!(
                    min_x >= page_left && max_x < page_right,
                    "{name}/{kind}: ink [{min_x}..={max_x}] outside [{page_left}..{page_right})"
                );
                // Verify adjacent filled and missing columns remain separated by >= 3 px clear paper.
                if matches!(kind, "heavy" | "missing") {
                    for j in 0..30 {
                        let gap_x0 = layout.col_x(j) + layout.mark_half + 1;
                        let gap_x1 = layout.col_x(j + 1) - layout.mark_half;
                        assert!(gap_x1 - gap_x0 >= 3, "{name}/{kind}: narrow gap between cols {j} and {}", j + 1);
                        assert!(
                            row_ink_x_bounds(&frame, gap_x0, gap_x1, first - 8, first + 11 * pitch + 8).is_none(),
                            "{name}/{kind}: unexpected ink in gap [{gap_x0}..{gap_x1}) between cols {j} and {}", j + 1
                        );
                    }
                }
            }

            // 4. Day header numbers drawn by `heatmap_in` stay in-bounds, non-overlapping,
            // and centered over their exact day columns (1, 5, 10, 15, 20, 25, 31).
            let labels_only = paint_heatmap_layer(&blank, layout, nav_rule_y, touch);
            let header_segs = ink_segments_in(&labels_only, 0, WIDTH as i32, first - 34, first - 14, 4);
            let header_count = header_segs.iter().filter(|s| s.is_some()).count();
            assert_eq!(header_count, 7, "{name}: expected 7 day headers from heatmap_in, got {header_segs:?}");
            let mut prev_right = page_left - 1;
            for (seg, day) in header_segs.iter().zip([1, 5, 10, 15, 20, 25, 31]) {
                let (hx0, hx1) = seg.unwrap();
                let cx = layout.col_x(day - 1);
                assert!(hx0 >= page_left && hx1 < page_right, "{name}: day header {day} [{hx0}..={hx1}] out of bounds");
                assert!(hx0 > prev_right + 4, "{name}: day header {day} collides with previous (prev_right={prev_right}, hx0={hx0})");
                let mid = (hx0 + hx1) / 2;
                assert!((mid - cx).abs() <= 2, "{name}: day header {day} mid {mid} drifted from col center {cx}");
                prev_right = hx1;
            }

            // 5. All 12 month labels render non-empty ink strictly left of day 1's mark.
            for i in 0..12 {
                let y = first + i as i32 * pitch;
                let (lx0, lx1) = row_ink_x_bounds(&labels_only, 0, WIDTH as i32, y - 9, y + 9).unwrap();
                assert!(lx0 >= page_left, "{name}: {} clipped on left ({lx0} < {page_left})", MONTHS[i]);
                let gutter = (layout.first_x - layout.mark_half) - lx1 - 1;
                assert!(gutter >= 8, "{name}: {} gutter {gutter} < 8 px", MONTHS[i]);
            }

            // 6. Full annual render (`draw_annual_in`) keeps legend rows strictly within
            // [page_left, page_right), separates items cleanly, and draws every legend swatch
            // with the exact pixel width and pattern of a heatmap mark.
            let mut lframe = [0u8; FRAME_BYTES];
            let mut lc = UiCanvas::portrait(Some(&mut lframe));
            draw_annual_in(&mut lc, &blank, layout, page_width, nav_rule_y, touch);
            let ly = nav_rule_y - 64;
            let (r1_min, r1_max) = row_ink_x_bounds(&lframe, 0, WIDTH as i32, ly - 2, ly + 20).unwrap();
            let (r2_min, r2_max) = row_ink_x_bounds(&lframe, 0, WIDTH as i32, ly + 30, ly + 52).unwrap();
            assert!(
                r1_min >= page_left && r1_max < page_right,
                "{name}: legend row 1 [{r1_min}..={r1_max}] outside [{page_left}..{page_right})"
            );
            assert!(
                r2_min >= page_left && r2_max < page_right,
                "{name}: legend row 2 [{r2_min}..={r2_max}] outside [{page_left}..{page_right})"
            );
            // Row 1 separates into 5 groups (Minutes, 0, <20, 20-44, 45+) with > 18 px between groups.
            let r1_groups = ink_segments_in(&lframe, 0, WIDTH as i32, ly - 2, ly + 20, 18);
            assert_eq!(
                r1_groups.iter().filter(|s| s.is_some()).count(), 5,
                "{name}: expected 5 separated legend row-1 groups, got {r1_groups:?}"
            );
            let assert_swatch = |swatch_x0: i32, swatch_x1: i32, cy: i32, day: CalendarDay| {
                let expected_w = match day {
                    CalendarDay::VerifiedZero => layout.mark_half.min(2) * 2 + 1,
                    CalendarDay::Missing => layout.mark_half.min(4) * 2 + 1,
                    _ => layout.mark_half * 2 + 1,
                };
                assert_eq!(
                    swatch_x1 - swatch_x0 + 1, expected_w,
                    "{name}: legend swatch {day:?} width {} != expected {expected_w}",
                    swatch_x1 - swatch_x0 + 1
                );
                let cx = (swatch_x0 + swatch_x1) / 2;
                let mut expected = [0u8; FRAME_BYTES];
                let mut ec = UiCanvas::portrait(Some(&mut expected));
                mark(&mut ec, cx, cy, day, layout.mark_half);
                for py in cy - 8..cy + 8 {
                    for px in swatch_x0..=swatch_x1 {
                        assert_eq!(
                            ink(&lframe, px, py), ink(&expected, px, py),
                            "{name}: legend swatch {day:?} pixel mismatch at ({px},{py})"
                        );
                    }
                }
            };
            for (group, day) in r1_groups[1..5].iter().zip([
                CalendarDay::VerifiedZero, CalendarDay::Light, CalendarDay::Medium, CalendarDay::Heavy,
            ]) {
                let (gx0, gx1) = group.unwrap();
                let sub = ink_segments_in(&lframe, gx0, gx1 + 1, ly - 2, ly + 20, 4);
                let (sx0, sx1) = sub[0].unwrap();
                assert_swatch(sx0, sx1, ly + 9, day);
            }
            // Row 2 separates into 2 groups (No data, Days read count from 1 min) with > 30 px between groups.
            let r2_groups = ink_segments_in(&lframe, 0, WIDTH as i32, ly + 30, ly + 52, 30);
            assert_eq!(
                r2_groups.iter().filter(|s| s.is_some()).count(), 2,
                "{name}: expected 2 separated legend row-2 groups, got {r2_groups:?}"
            );
            let (ng0, ng1) = r2_groups[0].unwrap();
            let sub2 = ink_segments_in(&lframe, ng0, ng1 + 1, ly + 30, ly + 52, 4);
            let (mx0, mx1) = sub2[0].unwrap();
            assert_swatch(mx0, mx1, ly + 41, CalendarDay::Missing);
        }
    }

    #[test]
    fn negative_control_legacy_offset_428_overlaps_month_labels_on_480px_screens() {
        // Reproduces the exact pre-fix formula `x = PAGE_LEFT + PAGE_WIDTH - 428, step = 14, half = 5`
        // from commit 11bee6bf and proves the pixel detector catches the overlap on 480 px layouts
        // for both Heavy blocks and Missing X marks.
        let heavy = populated_calendar(|_, _| Some(3600));
        let missing = populated_calendar(|_, _| None);
        for &(page_left, page_width, touch) in &[(26, 428, true), (24, 432, true), (26, 428, false)] {
            let legacy = HeatmapLayout {
                label_x: page_left,
                label_max_w: 42,
                first_x: page_left + page_width - 428,
                step: 14,
                mark_half: 5,
            };
            for cal in [&heavy, &missing] {
                assert!(
                    has_label_mark_overlap_or_small_gutter(cal, legacy, page_left, page_width, 674, touch, 6).is_some(),
                    "legacy layout on ({page_left}, {page_width}) must fail overlap check"
                );
                let fixed = HeatmapLayout::for_column(page_left, page_width);
                assert_eq!(
                    has_label_mark_overlap_or_small_gutter(cal, fixed, page_left, page_width, 674, touch, 8),
                    None,
                    "fixed layout on ({page_left}, {page_width}) must pass"
                );
            }
        }
    }
}
