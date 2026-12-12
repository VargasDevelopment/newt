// SPDX-License-Identifier: MIT
//! Insights · Activity view: 5-month 7-day rolling curve, aligned daily bars,
//! honest zero/gap rendering, compact zero-`core::fmt` insight copy, and credit.
#![forbid(unsafe_code)]

use super::{Line, MONTHS, PAGE_LEFT, PAGE_WIDTH, TOUCH, month_name, nav};
use crate::{UiCanvas, para, stats::stats_day_axis, text, width};
use newt_core::{
    reading_history::{
        ActivityDayKind, ArchiveStatus, HistoryActivity, InsightCandidate, InsightCode, PeriodLabel,
    },
    reading_stats::MONTH_NONE,
    stats_clock::stats_date,
};
use newt_ui_canvas::{FINE_STIPPLE, LIGHT_STIPPLE};

/// Verbatim Insights credit required on every Insights view (`FINAL-STATS-UX-SPEC` §4).
pub const INSIGHTS_CREDIT: &[u8] = b"Powered by Amphibious Intelligence.";
pub(super) const SAVE_TIME_CAPTION: &[u8] = b"Approximate \xc2\xb7 grouped by time of save";
pub(super) const CREDIT_Y: i32 = nav::NAV_RULE_Y - 30;
const AXIS_W: i32 = 34;
pub(super) const BUCKETS_CAP: [&str; 4] = ["Morning", "Afternoon", "Evening", "Night"];
const BUCKETS_LOW: [&str; 4] = ["morning", "afternoon", "evening", "night"];

#[inline(never)]
pub(super) fn draw_credit(c: &mut UiCanvas<'_>) {
    let cw = width(INSIGHTS_CREDIT, 16, false).min(PAGE_WIDTH);
    text(c, PAGE_LEFT + (PAGE_WIDTH - cw) / 2, CREDIT_Y, INSIGHTS_CREDIT, 16, false, cw);
}

pub(super) fn draw_undated(c: &mut UiCanvas<'_>, title: &[u8]) {
    let head_y = nav::CONTENT_TOP + 8;
    text(c, PAGE_LEFT, head_y, title, 32, true, PAGE_WIDTH);
    para(c, PAGE_LEFT, head_y + 52, b"No dated Newt reading is available.", 19, PAGE_WIDTH, CREDIT_Y - 12);
    draw_credit(c);
}

/// Exact line-wrap fit check using the real atlas metrics (`UiCanvas::paragraph`).
#[inline(never)]
pub(super) fn fits_para(buf: &[u8], px: u32, max_w: i32, max_h: i32) -> bool {
    UiCanvas::new(None, max_w, max_h).paragraph(0, 0, Some(buf), px, max_w, max_h)
}

/// Paint a paragraph only at a size that fits completely within `max_h`; returns true if painted.
#[inline(never)]
pub(super) fn draw_fit_para(c: &mut UiCanvas<'_>, x: i32, y: i32, buf: &[u8], preferred_px: u32, max_w: i32, max_h: i32) -> bool {
    for px in [preferred_px, 17, 16] {
        if px <= preferred_px && fits_para(buf, px, max_w, max_h) {
            para(c, x, y, buf, px, max_w, y + max_h);
            return true;
        }
    }
    false
}

#[inline(never)]
pub(super) fn draw(c: &mut UiCanvas<'_>, a: &HistoryActivity) {
    let head_y = nav::CONTENT_TOP + 6;
    text(c, PAGE_LEFT, head_y, b"7-day average", 32, true, 236);
    if a.month_count > 0 {
        let mut span = [0u8; 40];
        format_span(a, &mut span);
        let sw = width(&span, 17, false).min(PAGE_WIDTH - 236);
        text(c, PAGE_LEFT + PAGE_WIDTH - sw, head_y + 12, &span, 17, false, sw);
    }

    // Reserve the Insights credit first; preserve coverage/error messages above it.
    draw_credit(c);

    let lead_y = head_y + 38;
    let lead_h = 54;
    let mut lead_buf = [0u8; 144];
    let (lead_px, lead_needs_caption, show_support) = fill_lead(a, &mut lead_buf);
    if !draw_fit_para(c, PAGE_LEFT, lead_y, &lead_buf, lead_px, PAGE_WIDTH, lead_h) {
        para(c, PAGE_LEFT, lead_y, &lead_buf, 16, PAGE_WIDTH, lead_y + lead_h);
    }

    // Legend row above chart tracks.
    let legend_y = lead_y + lead_h + 2;
    c.rect(PAGE_LEFT, legend_y + 8, 20, 2, true);
    text(c, PAGE_LEFT + 26, legend_y, b"Average (min)", 16, false, 160);
    let raw_lbl = b"Daily minutes";
    let rw = width(raw_lbl, 16, false);
    let rx = PAGE_LEFT + PAGE_WIDTH - rw;
    text(c, rx, legend_y, raw_lbl, 16, false, rw);
    c.rect(rx - 18, legend_y + 8, 3, 7, true);
    c.rect(rx - 13, legend_y + 2, 3, 13, true);
    c.rect(rx - 8, legend_y + 5, 3, 10, true);

    let plot_left = PAGE_LEFT + AXIS_W;
    let plot_w = PAGE_WIDTH - AXIS_W;
    let upper_top = legend_y + 22;
    let upper_h = if TOUCH { 112 } else { 130 };
    let lower_top = upper_top + upper_h + 14;
    let lower_h = if TOUCH { 58 } else { 72 };

    draw_tracks(c, a, plot_left, plot_w, upper_top, upper_h, lower_top, lower_h);

    // Month labels centered beneath each visible month span.
    let month_y = lower_top + lower_h + 8;
    let n = usize::from(a.day_count);
    for m in &a.months[..usize::from(a.month_count)] {
        if m.day_count == 0 { continue; }
        let cx = month_center_x(m.start_idx, m.day_count, n, plot_left, plot_w);
        let lbl = MONTHS[usize::from(m.month % 12)].as_bytes();
        let bold = !m.pre_start && m.status != ArchiveStatus::Loaded && m.missing_days > 0;
        let lw = width(lbl, 16, bold);
        text(c, (cx - lw / 2).clamp(plot_left, plot_left + plot_w - lw), month_y, lbl, 16, bold, lw);
    }

    // Supporting observation / save-time caption / honest explanation above the credit.
    let mut note_y = month_y + 24;
    let note_limit = CREDIT_Y - 8;
    if lead_needs_caption && note_y + 22 <= note_limit {
        text(c, PAGE_LEFT, note_y, SAVE_TIME_CAPTION, 16, false, PAGE_WIDTH);
        note_y += 22;
    }
    if show_support && let Some(sup) = a.insights.support {
        let cap_needed = sup.code.requires_save_time_caption() && !lead_needs_caption;
        let sup_limit = if cap_needed { note_limit - 22 } else { note_limit };
        let avail = sup_limit - note_y;
        if avail >= 22 {
            let mut sbuf = [0u8; 144];
            format_insight(&sup, &mut sbuf);
            if draw_fit_para(c, PAGE_LEFT, note_y, &sbuf, 17, PAGE_WIDTH, avail) {
                if cap_needed {
                    text(c, PAGE_LEFT, sup_limit + 2, SAVE_TIME_CAPTION, 16, false, PAGE_WIDTH);
                }
                return;
            }
        }
    }
    if note_y + 22 <= note_limit {
        let conflict = a.future_activity_seen || a.inconsistent_totals;
        let fallback: Option<&[u8]> = if conflict {
            Some(b"See All time for recorded totals.")
        } else if a.adjacent_mean_pairs == 0 && a.plotted_means > 0 {
            Some(b"Needs two consecutive 7-day averages to draw a line.")
        } else if a.adjacent_mean_pairs == 0 && a.has_any_raw {
            Some(b"Needs 7 consecutive completed days for a 7-day average.")
        } else if a.adjacent_mean_pairs == 0 && a.coverage.loaded_months == 0 {
            Some(b"No reading records available in these months.")
        } else if a.adjacent_mean_pairs == 0 {
            Some(b"No reading recorded in these months.")
        } else if a.focal_capped {
            Some(b"Some days reached the daily recording limit.")
        } else if a.coverage.absent_months > 0 && a.insights.lead.is_some() {
            Some(b"See All time for recorded totals.")
        } else {
            None
        };
        if let Some(msg) = fallback {
            let _ = draw_fit_para(c, PAGE_LEFT, note_y, msg, 17, PAGE_WIDTH, note_limit - note_y);
        }
    }
}

#[inline(never)]
fn fill_lead(a: &HistoryActivity, buf: &mut [u8]) -> (u32, bool, bool) {
    let mut l = Line::new(buf);
    if a.future_activity_seen {
        l.bytes(b"The clock appears earlier than saved records.");
    } else if a.inconsistent_totals {
        l.bytes(b"Saved source records do not match.");
    } else if a.coverage.newer_months > 0 {
        l.bytes(b"Some months are from a newer Newt.");
    } else if a.coverage.has_errors() && a.coverage.first_unreadable_month != MONTH_NONE {
        l.str(month_name(a.coverage.first_unreadable_month));
        l.bytes(b" could not be read. Showing available dates.");
    } else if !a.clock_trusted {
        l.bytes(b"The clock is unset. Showing stored history.");
    } else if let Some(lead) = a.insights.lead {
        format_insight(&lead, buf);
        return (19, lead.code.requires_save_time_caption(), true);
    } else if a.coverage.absent_months > 0 && a.coverage.first_missing_month != MONTH_NONE {
        l.str(month_name(a.coverage.first_missing_month));
        l.bytes(b" unavailable. Showing available dates.");
    } else {
        format_focal_fact(a, buf);
        return (19, false, false);
    }
    (17, false, false)
}

#[inline(never)]
fn day_x(i: usize, count: usize, left: i32, w: i32) -> i32 {
    if count <= 1 { left + w / 2 } else { left + (i as i32 * (w - 2)) / (count as i32 - 1) }
}

fn month_center_x(start: u8, count: u8, total: usize, left: i32, w: i32) -> i32 {
    (day_x(usize::from(start), total, left, w)
        + day_x(usize::from(start + count - 1), total, left, w))
        / 2
}

#[inline(never)]
pub(super) fn draw_cross(c: &mut UiCanvas<'_>, cx: i32, cy: i32, r: i32) {
    c.line(cx - r, cy - r, cx + r, cy + r, 1, true);
    c.line(cx - r, cy + r, cx + r, cy - r, 1, true);
}

#[inline(never)]
fn draw_axis_num(c: &mut UiCanvas<'_>, right: i32, y: i32, val: u32) {
    let mut lbl = [0u8; 8];
    Line::new(&mut lbl).u32(val);
    let lw = width(&lbl, 15, false);
    text(c, right - lw, y, &lbl, 15, false, lw);
}

#[inline(never)]
fn draw_tracks(
    c: &mut UiCanvas<'_>, a: &HistoryActivity, plot_left: i32, plot_w: i32,
    upper_top: i32, upper_h: i32, lower_top: i32, lower_h: i32,
) {
    let n = usize::from(a.day_count)
        .min(a.kinds.len())
        .min(a.raw_seconds.len())
        .min(a.mean_num_sec.len());
    if n == 0 { return; }
    let (kinds, raws, means) = (&a.kinds[..n], &a.raw_seconds[..n], &a.mean_num_sec[..n]);
    let (upper_bot, lower_bot) = (upper_top + upper_h, lower_top + lower_h);

    let (step_min, steps) = if a.max_mean_num_sec == 0 {
        (10, 3)
    } else {
        stats_day_axis(((a.max_mean_num_sec + 6) / 7).max(60), 3)
    };
    let scale_denom = step_min * steps * 420;
    let raw_top_min = if a.max_raw_seconds == 0 {
        30
    } else {
        let (st, cnt) = stats_day_axis(a.max_raw_seconds.max(60), 3);
        st * cnt
    };
    let raw_scale_sec = raw_top_min * 60;

    if a.adjacent_mean_pairs > 0 {
        for s in 0..=steps {
            let y = upper_bot - (upper_h * s as i32) / steps as i32;
            draw_axis_num(c, plot_left - 6, y - 8, step_min * s);
        }
    }
    draw_axis_num(c, plot_left - 6, lower_top - 4, raw_top_min);
    draw_axis_num(c, plot_left - 6, lower_bot - 8, 0);

    // Single pass over all days: baselines, dotted gridlines, rolling curve + stipple, and raw bars.
    let mut prev: Option<(i32, i32)> = None;
    for i in 0..n {
        let kind = kinds[i];
        if !kind.has_raw_observation() {
            prev = None;
            continue;
        }
        let x = day_x(i, n, plot_left, plot_w);
        let span_w = if kinds.get(i + 1).is_some_and(|k| k.has_raw_observation()) {
            (day_x(i + 1, n, plot_left, plot_w) - x).max(1)
        } else {
            2
        };
        c.rect(x, lower_bot, span_w, 1, true);
        let sec = raws[i];
        if sec > 0 {
            let bh = ((u32::from(sec) * lower_h as u32) / raw_scale_sec).max(1).min(lower_h as u32) as i32;
            if kind == ActivityDayKind::TodayProvisional {
                for row in lower_bot - bh..lower_bot {
                    c.span(row, x, x + 2, &LIGHT_STIPPLE);
                }
                // Guarantee visible ink even when bh == 1 lands on an odd LIGHT_STIPPLE row.
                c.pixel(x, lower_bot - bh, true);
            } else {
                c.rect(x, lower_bot - bh, 2, bh, true);
            }
        }
        if a.adjacent_mean_pairs > 0 {
            c.rect(x, upper_bot, span_w, 1, true);
            for s in 1..=steps {
                let gy = upper_bot - (upper_h * s as i32) / steps as i32;
                for gx in x..x + span_w {
                    if (gx - plot_left) % 4 == 0 { c.pixel(gx, gy, true); }
                }
            }
            if kind == ActivityDayKind::Plotted {
                let dy = ((means[i] * upper_h as u32 + scale_denom / 2) / scale_denom)
                    .min(upper_h as u32) as i32;
                let y = upper_bot - dy;
                // Always paint every plotted point (including isolated points); join/fill only adjacent points.
                c.rect(x, (y - 1).max(upper_top), 2, 2, true);
                if let Some((px, py)) = prev {
                    let dx = (x - px).max(1);
                    for sx in px..=x {
                        let sy = py + (y - py) * (sx - px) / dx;
                        for fy in sy..upper_bot { c.span(fy, sx, sx + 1, &FINE_STIPPLE); }
                    }
                    c.line(px, py, x, y, 2, true);
                }
                prev = Some((x, y));
            } else {
                prev = None;
            }
        }
    }

    // Explicit gap markers on both tracks for contiguous unobserved runs (Missing or PreStart),
    // strictly clipped inside each run's measured pixel span [x0, x1 + 2).
    let nd = b"No data";
    let nw = width(nd, 16, true);
    let mut i = 0;
    while i < n {
        if !matches!(kinds[i], ActivityDayKind::Missing | ActivityDayKind::PreStart) {
            i += 1;
            continue;
        }
        let start = i;
        let mut any_missing = false;
        while i < n && matches!(kinds[i], ActivityDayKind::Missing | ActivityDayKind::PreStart) {
            any_missing |= kinds[i] == ActivityDayKind::Missing;
            i += 1;
        }
        let x0 = day_x(start, n, plot_left, plot_w);
        let x1 = day_x(i - 1, n, plot_left, plot_w);
        let run_px = (x1 - x0 + 2).max(2);
        let cx = (x0 + x1 + 1) / 2;
        if run_px <= 2 {
            // Single-day gap: 2 px mark strictly within [x0, x0 + 2) with zero spill.
            for cy in [upper_top + upper_h / 2, lower_top + lower_h / 2] {
                c.pixel(x0, cy - 1, true);
                c.pixel(x0 + 1, cy, true);
                c.pixel(x0, cy + 1, true);
            }
            continue;
        }
        let max_r = ((run_px - 1) / 2).min(6);
        let r_hi = max_r.min(6);
        let r_lo = max_r.min(5);
        let cx_hi = cx.clamp(x0 + r_hi, x1 + 1 - r_hi);
        let cx_lo = cx.clamp(x0 + r_lo, x1 + 1 - r_lo);
        if any_missing && run_px >= nw + 4 {
            draw_cross(c, cx_hi, upper_top + upper_h / 2 - 12, r_hi);
            text(c, (cx_hi - nw / 2).clamp(x0, (x1 + 2 - nw).max(x0)), upper_top + upper_h / 2 + 4, nd, 16, true, nw);
        } else {
            draw_cross(c, cx_hi, upper_top + upper_h / 2, r_hi);
        }
        draw_cross(c, cx_lo, lower_top + lower_h / 2, r_lo);
    }
}

fn format_span(a: &HistoryActivity, out: &mut [u8]) {
    let (first, last) = (a.months[0].month, a.months[usize::from(a.month_count - 1)].month);
    let mut l = Line::new(out);
    l.str(MONTHS[usize::from(first % 12)]);
    if first != last {
        if first / 12 != last / 12 {
            l.bytes(b" ");
            l.u32(u32::from(first / 12));
        }
        l.bytes(b" to ");
        l.str(MONTHS[usize::from(last % 12)]);
    }
    l.bytes(b" ");
    l.u32(u32::from(last / 12));
}

#[inline(never)]
fn format_focal_fact(a: &HistoryActivity, out: &mut [u8]) {
    let mut l = Line::new(out);
    if a.focal_month == MONTH_NONE {
        l.bytes(b"No dated Newt reading is available.");
        return;
    }
    l.str(month_name(a.focal_month));
    l.bytes(b" ");
    l.u32(u32::from(a.focal_month / 12));
    if a.focal_in_progress { l.bytes(" · so far".as_bytes()); }
    if a.focal_covered_days == 0 {
        l.bytes(" · No data".as_bytes());
    } else if a.focal_seconds == 0 {
        l.bytes(" · 0 min recorded".as_bytes());
    } else {
        l.bytes(" · ".as_bytes());
        l.maybe_capped(a.focal_seconds, a.focal_capped);
        l.bytes(" · ".as_bytes());
        l.u32(u32::from(a.focal_qual_days));
        l.str(if a.focal_qual_days == 1 { " day read" } else { " days read" });
    }
}

#[inline(never)]
fn push_period(l: &mut Line<'_>, label: PeriodLabel) {
    match label {
        PeriodLabel::Month(m) => l.str(month_name(m)),
        PeriodLabel::OpenMonth(m, n) => {
            l.bytes(b"1-");
            l.u32(u32::from(n));
            l.bytes(b" ");
            l.str(MONTHS[usize::from(m % 12)]);
        }
        PeriodLabel::Year(y) => l.u32(u32::from(y)),
        _ => {}
    }
}

#[inline(never)]
fn push_rate_minutes(l: &mut Line<'_>, sec: u32) {
    let mins = sec / 60;
    if mins == 0 {
        l.bytes(b"under 1 min");
    } else if mins < 60 {
        l.u32(mins);
        l.str(if mins == 1 { " minute" } else { " minutes" });
    } else {
        l.dur(sec, true);
    }
}

/// Format a scored Month-scope Insights candidate with zero `core::fmt` overhead.
/// Never exposes internal scores.
#[inline(never)]
pub(super) fn format_insight(c: &InsightCandidate, out: &mut [u8]) {
    format_fields(c.code, c.flag, c.aux, c.val_a, c.val_b, c.label_a, c.label_b, out);
}

#[inline(never)]
fn format_fields(
    code: InsightCode, flag: u8, aux: u8, val_a: u32, val_b: u32,
    label_a: PeriodLabel, label_b: PeriodLabel, out: &mut [u8],
) {
    let mut l = Line::new(out);
    match code {
        InsightCode::T1 => {
            l.bytes(b"You averaged ");
            push_rate_minutes(&mut l, val_a);
            l.bytes(b" a day in ");
            push_period(&mut l, label_a);
            l.bytes(b" and ");
            push_rate_minutes(&mut l, val_b);
            l.bytes(b" in ");
            push_period(&mut l, label_b);
        }
        InsightCode::S1 => {
            l.str(BUCKETS_CAP[usize::from(flag) % 4]);
            l.bytes(b" led in ");
            push_period(&mut l, label_a);
            l.bytes(b" and ");
            l.str(BUCKETS_LOW[usize::from(aux) % 4]);
            l.bytes(b" in ");
            push_period(&mut l, label_b);
        }
        InsightCode::T5 => {
            l.u32(val_b);
            l.str(if val_b == 1 { " time group held 20%+ in " } else { " time groups held 20%+ in " });
            push_period(&mut l, label_b);
            l.str(if flag != 0 { ", up from " } else { ", down from " });
            l.u32(val_a);
            l.bytes(b" in ");
            push_period(&mut l, label_a);
        }
        InsightCode::S2 => {
            l.bytes(b"Weekends held ");
            if (aux & 2) == 0 { l.bytes(b"about "); }
            l.u32(val_a);
            l.bytes(b"% in ");
            push_period(&mut l, label_a);
            l.bytes(b" and ");
            if (aux & 1) == 0 { l.bytes(b"about "); }
            l.u32(val_b);
            l.bytes(b"% in ");
            push_period(&mut l, label_b);
        }
        InsightCode::S3 => {
            l.str(if flag != 0 { "More reading days in " } else { "Fewer reading days in " });
            push_period(&mut l, label_b);
            l.bytes(b" than ");
            push_period(&mut l, label_a);
            l.bytes(b": ");
            push_rate_minutes(&mut l, val_b);
            l.bytes(b" vs ");
            push_rate_minutes(&mut l, val_a);
            l.bytes(b" per reading day");
        }
        InsightCode::T4 => {
            if val_a == val_b {
                l.bytes(b"All ");
                l.dur(val_a, true);
                l.bytes(b" in ");
                push_period(&mut l, label_a);
                l.bytes(b" came on weekends");
            } else {
                l.bytes(b"Weekends accounted for ");
                l.dur(val_a, true);
                l.bytes(b" of ");
                l.dur(val_b, true);
                l.bytes(b" in ");
                push_period(&mut l, label_a);
            }
        }
        InsightCode::R4 => {
            l.bytes(b"In ");
            push_period(&mut l, label_a);
            l.bytes(b", the median reading day was ");
            push_rate_minutes(&mut l, val_a);
            l.str(if flag == 2 { "; two days reached " } else { "; one day reached " });
            l.dur(val_b, true);
        }
        InsightCode::M1 => {
            let d = stats_date(val_a as u16);
            l.u32(u32::from(d.day));
            l.bytes(b" ");
            l.str(MONTHS[usize::from(d.month.saturating_sub(1)) % 12]);
            l.bytes(b" held the most reading time in ");
            push_period(&mut l, label_a);
            l.bytes(b", at ");
            l.dur(val_b, true);
        }
        InsightCode::K1 => {
            if flag == 0 {
                l.bytes(b"Each of ");
                push_period(&mut l, label_a);
                l.bytes(b"'s four full weeks had ");
                l.u32(val_a);
                l.str(if val_a == 1 { " reading day" } else { " reading days" });
            } else {
                push_period(&mut l, label_a);
                l.bytes(b"'s four full weeks each had ");
                l.u32(val_a);
                l.bytes(b" to ");
                l.u32(val_b);
                l.bytes(b" reading days");
            }
        }
        _ => return,
    }
    l.bytes(b".");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cstr_str(buf: &[u8]) -> &str {
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        core::str::from_utf8(&buf[..end]).unwrap_or("")
    }

    #[test]
    fn all_month_insight_templates_fit_without_truncation_and_name_scope() {
        let sep = 2028 * 12 + 8;
        let oct = 2028 * 12 + 9;
        let open_a = PeriodLabel::OpenMonth(sep, 28);
        let open_b = PeriodLabel::OpenMonth(oct, 28);
        let closed_a = PeriodLabel::Month(sep);
        let closed_b = PeriodLabel::Month(oct);
        let cases = [
            (InsightCode::T1, 1, 0, 1800, 900, closed_a, closed_b),
            (InsightCode::T1, 1, 0, 2700, 900, open_a, open_b),
            (InsightCode::S1, 0, 2, 70, 70, closed_a, closed_b),
            (InsightCode::T5, 0, 0, 3, 1, closed_a, closed_b),
            (InsightCode::T5, 1, 0, 1, 3, closed_a, closed_b),
            (InsightCode::S2, 1, 0, 20, 75, open_a, open_b),
            (InsightCode::S3, 1, 0, 2700, 1200, open_a, open_b),
            (InsightCode::S3, 0, 0, 1200, 2700, closed_a, closed_b),
            (InsightCode::T4, 1, 55, 45_000, 64_800, closed_a, PeriodLabel::None),
            (InsightCode::R4, 2, 0, 1200, 6300, closed_a, PeriodLabel::None),
            (InsightCode::M1, 0, 0, 1000, 8100, closed_a, PeriodLabel::None),
            (InsightCode::K1, 1, 4, 4, 5, closed_a, PeriodLabel::None),
            (InsightCode::K1, 0, 4, 4, 4, closed_a, PeriodLabel::None),
        ];
        for (code, flag, aux, val_a, val_b, label_a, label_b) in cases {
            let mut buf = [0u8; 144];
            format_fields(code, flag, aux, val_a, val_b, label_a, label_b, &mut buf);
            let s = cstr_str(&buf);
            assert!(!s.is_empty(), "empty format for {code:?}");
            // Must fit completely in the 54 px lead area on both X3 (476 px) and A4 (480 px).
            for w in [476, 480] {
                assert!(
                    fits_para(&buf, 19, w, 54) || fits_para(&buf, 17, w, 54) || fits_para(&buf, 16, w, 54),
                    "truncated lead for {code:?} at width {w}: {s}"
                );
            }
            match code {
                InsightCode::T5 if val_b == 1 => {
                    assert!(s.contains("1 time group "), "{s}");
                    assert!(s.contains("September") && s.contains("October"), "{s}");
                }
                InsightCode::S3 if label_a == open_a => {
                    assert!(s.contains("1-28 Sep") && s.contains("1-28 Oct") && s.contains("per reading day"), "{s}");
                }
                InsightCode::R4 => assert!(s.contains("September") && s.contains("median reading day"), "{s}"),
                _ => {}
            }
        }
    }
}
