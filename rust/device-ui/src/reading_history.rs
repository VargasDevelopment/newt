// SPDX-License-Identifier: MIT
//! Dedicated Reading history primary-page shell, navigation and views.
#![forbid(unsafe_code)]

mod activity;
mod axis;
mod book;
mod books;
mod calendar;
mod compare;
mod habits;
mod nav;
mod retrospective;
pub use activity::INSIGHTS_CREDIT;
pub use book::{BookStatsContent, render_book_stats_to};
pub use nav::{history_buttons, history_contract};

use crate::{
    SystemBar, SystemPage, UiCanvas, cstr, para,
    screens::MONTHS,
    stats::{
        StatsAvailability, StatsBox, draw_stats_days, draw_stats_periods_history,
        format_stats_duration,
    },
    text, width,
};
use nav::{CONTENT_TOP, NAV_RULE_Y, TOUCH, draw_all_time_periods_row, draw_lower_nav, draw_upper_tabs};
use newt_core::{
    reading_history::{
        ArchiveStatus, CivilDate, CoverageCounts, DayEvidence, HistoryActivity, HistoryCalendar, HistoryCompare,
        HistoryDays, HistoryHabits, HistoryPeriods, HistorySummary, HistoryTab, HistoryView, HistoryVisit,
        BookChart, BookLabel, BookSummary, Lookup, Retrospective, system_history_days,
    },
    reading_stats::{DAY_UNSET, ImportOrigin, MONTH_NONE},
    stats_graph_data::STATS_GRAPH_MAX_DAYS,
};
use newt_system_ui::{HitTargetSink, PAGE_BODY_TOP, PAGE_LEFT, PAGE_WIDTH};

const FULL_MONTHS: [&str; 12] = [
    "January", "February", "March", "April", "May", "June",
    "July", "August", "September", "October", "November", "December",
];

#[derive(Default)]
pub enum HistoryContent {
    #[default]
    None,
    AllTime(HistorySummary),
    Calendar(HistoryCalendar),
    Activity(HistoryActivity),
    Habits(HistoryHabits),
    Compare(HistoryCompare),
    Retrospective(Retrospective, BookSummary, [BookLabel; 2]),
    ByBook(BookChart),
    Undated,
    Days(HistoryDays),
    TimeOfDay(HistoryPeriods),
}

#[derive(Default)]
pub struct ReadingHistoryView {
    pub availability: StatsAvailability,
    pub content: HistoryContent,
}

/// Fill the renderer's fresh view in place so the largest report only lives once on the stack.
#[cfg(not(feature = "hub"))]
pub type HistorySource<'a> = dyn FnMut(&mut HistoryVisit, u8, &mut ReadingHistoryView) + 'a;
/// The last argument is the frame as the caller left it. It carries the other
/// Newts' months until drawing starts.
#[cfg(feature = "hub")]
pub type HistorySource<'a> = dyn FnMut(&mut HistoryVisit, u8, &mut ReadingHistoryView, &[u8]) + 'a;

/// Compact NUL-terminated ASCII/UTF-8 line builder without `core::fmt` overhead.
struct Line<'a> {
    buf: &'a mut [u8],
    len: usize,
}

impl<'a> Line<'a> {
    #[inline(never)]
    fn new(buf: &'a mut [u8]) -> Self {
        if let Some(first) = buf.first_mut() { *first = 0; }
        Self { buf, len: 0 }
    }

    #[inline(never)]
    fn bytes(&mut self, src: &[u8]) {
        let cap = self.buf.len().saturating_sub(1);
        let n = src.len().min(cap.saturating_sub(self.len));
        self.buf[self.len..self.len + n].copy_from_slice(&src[..n]);
        self.len += n;
        if self.len < self.buf.len() { self.buf[self.len] = 0; }
    }

    #[inline(never)]
    fn str(&mut self, s: &str) { self.bytes(s.as_bytes()); }

    #[inline(never)]
    fn u32(&mut self, mut n: u32) {
        let mut digits = [0u8; 10];
        let mut i = digits.len();
        loop {
            i -= 1;
            digits[i] = b'0' + (n % 10) as u8;
            n /= 10;
            if n == 0 { break; }
        }
        self.bytes(&digits[i..]);
    }

    #[inline(never)]
    fn dur(&mut self, seconds: u32, compact: bool) {
        if (1..60).contains(&seconds) {
            self.bytes(if compact { b"< 1 min" } else { b"Less than a minute" });
        } else {
            let mut tmp = [0u8; 24];
            format_stats_duration(seconds, &mut tmp);
            self.bytes(cstr(&tmp));
        }
    }

    #[inline(never)]
    fn time_and_days(&mut self, seconds: u32, capped: bool, days: u16) {
        self.maybe_capped(seconds, capped);
        self.str(" · ");
        self.u32(days.into());
        self.str(if days == 1 { " day read" } else { " days read" });
    }

    #[inline(never)]
    fn coverage(&mut self, coverage: &CoverageCounts, partial: bool) {
        if coverage.newer_months != 0 {
            self.str("A newer Newt saved some records. No changes made.");
        } else if !coverage.is_complete() {
            if coverage.first_unreadable_month != MONTH_NONE {
                self.str(month_name(coverage.first_unreadable_month));
                self.str(" could not be read.");
            } else {
                self.str(month_name(coverage.first_missing_month));
                self.str(" unavailable.");
            }
            if coverage.loaded_months != 0 { self.str(" Showing available dates."); }
        } else if partial {
            self.str("Records cover only part of this period.");
        }
    }

    #[inline(never)]
    fn maybe_capped(&mut self, seconds: u32, capped: bool) {
        if capped {
            self.bytes(b"At least ");
            self.dur(seconds, true);
        } else {
            self.dur(seconds, false);
        }
    }
}

/// Paint Reading history on the shared dedicated primary-page shell.
/// `stats` runs once for the active view, even when `frame` is `None`.
pub fn render_history_to(
    visit: &mut HistoryVisit,
    bar: &SystemBar,
    frame: Option<&mut crate::Frame>,
    stats: &mut HistorySource<'_>,
    targets: &mut impl HitTargetSink,
) {
    let mut data = ReadingHistoryView::default();
    #[cfg(not(feature = "hub"))]
    stats(visit, system_history_days(TOUCH), &mut data);
    #[cfg(feature = "hub")]
    stats(visit, system_history_days(TOUCH), &mut data, frame.as_deref().map_or(&[], |frame| &frame[..]));
    let mut page = SystemPage::primary(
        frame, bar, history_buttons(visit, data.availability), Some(b"Reading history"), targets,
    );
    if visit.counting() {
        render_unavailable(page.canvas(), StatsAvailability::Counting, false);
        books::cancel(&mut page);
        return;
    }
    if data.availability != StatsAvailability::Ready {
        let insights = visit.tab() == HistoryTab::Insights;
        render_unavailable(page.canvas(), data.availability, insights);
        if insights {
            activity::draw_credit(page.canvas());
        }
        return;
    }
    draw_upper_tabs(&mut page, visit);
    match &data.content {
        HistoryContent::AllTime(summary) => {
            render_all_time(page.canvas(), summary, visit.lookup);
            draw_all_time_periods_row(&mut page);
        }
        HistoryContent::Calendar(data) => calendar::draw(&mut page, visit, data),
        HistoryContent::Activity(data) => activity::draw(page.canvas(), data),
        HistoryContent::Habits(data) => habits::draw(page.canvas(), data),
        HistoryContent::Compare(data) => compare::draw(page.canvas(), data, visit.lookup),
        HistoryContent::Retrospective(data, result, titles) => retrospective::draw(page.canvas(), data, visit.lookup, result, titles),
        HistoryContent::ByBook(chart) => books::draw(page.canvas(), chart, visit.lookup),
        HistoryContent::Undated => match visit.view {
            HistoryView::Activity => activity::draw_undated(page.canvas(), b"7-day average"),
            HistoryView::Habits => activity::draw_undated(page.canvas(), b"Time of day"),
            _ => foot_line(page.canvas(), CONTENT_TOP + 24, b"No dated Newt reading is available."),
        },
        HistoryContent::Days(days) => render_days(page.canvas(), days),
        HistoryContent::TimeOfDay(periods) => render_periods(page.canvas(), periods),
        HistoryContent::None => {
            let insights = visit.tab() == HistoryTab::Insights;
            render_unavailable(page.canvas(), StatsAvailability::Unavailable, insights);
            if insights {
                activity::draw_credit(page.canvas());
            }
        }
    }
    if visit.can_request() { books::request(&mut page, visit); }
    draw_lower_nav(&mut page, visit);
}

#[inline(never)]
fn date_parts(day: u16) -> (u16, u8, u8) {
    let d = newt_core::stats_clock::stats_date(day);
    (d.year, d.month, d.day)
}

#[inline(never)]
fn month_name(month: u16) -> &'static str { FULL_MONTHS[usize::from(month % 12)] }

#[inline(never)]
fn import_error_msg(status: ArchiveStatus) -> Option<&'static [u8]> {
    match status {
        ArchiveStatus::Unsupported => Some(b"Imported history is from a newer Newt."),
        ArchiveStatus::Corrupt | ArchiveStatus::Unavailable => {
            Some(b"Imported history could not be read.")
        }
        _ => None,
    }
}

fn import_label(origin: ImportOrigin) -> &'static [u8] {
    match origin {
        ImportOrigin::CrossInk => b"CrossInk",
        ImportOrigin::CrossPoint => b"CrossPoint",
        ImportOrigin::Both => b"Imported",
    }
}

fn includes_line(origin: ImportOrigin) -> &'static [u8] {
    match origin {
        ImportOrigin::CrossInk => b"Includes your CrossInk history.",
        ImportOrigin::CrossPoint => b"Includes your CrossPoint history.",
        ImportOrigin::Both => b"Includes your CrossInk and CrossPoint history.",
    }
}

#[inline(never)]
fn note_line(c: &mut UiCanvas<'_>, top: &mut i32, limit: i32, s: &[u8]) {
    if *top + 22 <= limit {
        text(c, PAGE_LEFT, *top, s, 17, false, PAGE_WIDTH);
        *top += 22;
    }
}

#[inline(never)]
fn foot_line(c: &mut UiCanvas<'_>, y: i32, s: &[u8]) {
    text(c, PAGE_LEFT, y, s, 19, false, PAGE_WIDTH);
}

#[inline(never)]
fn render_unavailable(c: &mut UiCanvas<'_>, availability: StatsAvailability, reserve_credit: bool) {
    let (heading, body): (&[u8], &[u8]) = match availability {
        StatsAvailability::Counting => (
            b"Counting books\xe2\x80\xa6",
            b"Newt is adding up the reading saved for your books. Back cancels.",
        ),
        StatsAvailability::Newer => (
            b"From a newer Newt",
            b"A newer Newt saved these statistics. They are unchanged.",
        ),
        _ => (b"Statistics unavailable", b"Check the SD card, then open Stats again."),
    };
    let top = if reserve_credit { CONTENT_TOP + 16 } else { PAGE_BODY_TOP + 24 };
    let limit = if reserve_credit { NAV_RULE_Y - 42 } else { NAV_RULE_Y - 12 };
    text(c, PAGE_LEFT, top, heading, 24, true, PAGE_WIDTH);
    para(c, PAGE_LEFT, top + 46, body, 21, PAGE_WIDTH, limit);
}

#[inline(never)]
fn metric_row(c: &mut UiCanvas<'_>, top: i32, label: &[u8], value: &[u8]) {
    let vw = width(value, 24, true).min(264);
    text(c, PAGE_LEFT, top, label, 21, false, (PAGE_WIDTH - vw - 12).max(0));
    text(c, PAGE_LEFT + PAGE_WIDTH - vw, top - 2, value, 24, true, vw);
}

#[inline(never)]
fn metric_count(c: &mut UiCanvas<'_>, top: i32, label: &[u8], value: u32, one: &str, many: &str) {
    let mut buf = [0u8; 32];
    let mut l = Line::new(&mut buf);
    l.u32(value);
    l.bytes(b" ");
    l.str(if value == 1 { one } else { many });
    metric_row(c, top, label, &buf);
}

fn render_all_time(c: &mut UiCanvas<'_>, h: &HistorySummary, lookup: Lookup) {
    let s = &h.summary;
    text(c, PAGE_LEFT, CONTENT_TOP + if TOUCH { 4 } else { 6 }, b"All time", 32, true, PAGE_WIDTH);
    let empty_totals = s.total_seconds == 0 && s.books_finished == 0
        && s.sessions == 0 && s.pages == 0 && !s.cross_ink;
    let empty_limit = if TOUCH { 468 } else { NAV_RULE_Y - 16 };
    if empty_totals && !h.import_status.is_error() && h.coverage.is_complete() {
        para(c, PAGE_LEFT, CONTENT_TOP + 54, b"Your reading history begins with a library book.", 21, PAGE_WIDTH, CONTENT_TOP + 120);
        para(c, PAGE_LEFT, CONTENT_TOP + 122, b"A minute of reading counts as a day read.", 19, PAGE_WIDTH, empty_limit);
        return;
    }
    if empty_totals && h.import_status.is_error() {
        let heading: &[u8] = if h.import_status == ArchiveStatus::Unsupported {
            b"Imported history is from a newer Newt"
        } else {
            b"Imported history unavailable"
        };
        text(c, PAGE_LEFT, CONTENT_TOP + 54, heading, 21, true, PAGE_WIDTH);
        para(c, PAGE_LEFT, CONTENT_TOP + 90,
            b"Imported history could not be read. Check the SD card, then open Stats again.",
            19, PAGE_WIDTH, empty_limit);
        return;
    }
    let mut buf = [0u8; 40];
    #[cfg(feature = "hub")]
    let synced = h.synced;
    #[cfg(not(feature = "hub"))]
    let synced = false;
    let pitch = match (TOUCH, synced) {
        (true, true) => 24, (true, false) => 28,
        (false, true) => 34, (false, false) => 38,
    };
    let mut top = CONTENT_TOP + if TOUCH { 42 } else { 48 };
    Line::new(&mut buf).dur(s.total_seconds, false);
    if synced {
        metric_row(c, top, b"Time across readers", &buf);
        top += pitch;
        let mut turns = [0; 16];
        Line::new(&mut turns).u32(s.pages);
        metric_row(c, top, b"Forward page turns", &turns);
        top += pitch;
        #[cfg(feature = "hub")]
        if !h.all_readers {
            text(c, PAGE_LEFT, top, b"On this reader", 21, true, PAGE_WIDTH);
            top += pitch;
        }
    } else {
        metric_row(c, top, b"Time read", &buf);
        top += pitch;
    }
    if s.dated {
        if h.today_verified {
            Line::new(&mut buf).maybe_capped(s.today_seconds, h.today_capped);
            metric_row(c, top, b"Today", &buf);
            top += pitch;
        }
        if h.week_verified {
            Line::new(&mut buf).maybe_capped(s.week_seconds, h.week_capped);
            metric_row(c, top, b"Last 7 days", &buf);
            top += pitch;
        }
        if h.streaks_verified {
            metric_count(c, top, b"Current streak", s.current_streak.into(), "day", "days");
            top += pitch;
            metric_count(c, top, b"Longest streak", s.longest_streak.into(), "day", "days");
            top += pitch;
        }
    }
    metric_count(c, top, b"Books finished", s.books_finished.into(), "book", "books");
    top += pitch;
    metric_count(c, top, b"Sessions (1 min+)", s.sessions, "session", "sessions");
    top += pitch;
    if !synced { metric_count(c, top, b"Page turns", s.pages, "page", "pages"); }
    if lookup == Lookup::Ready {
        let mut l = Line::new(&mut buf);
        l.u32(h.unfinished.into());
        metric_row(c, 559, b"Books listed as started but unfinished", &buf);
    }
    top = if lookup != Lookup::Hidden { 611 } else if TOUCH { 546 } else { top + pitch + 10 };

    let limit = NAV_RULE_Y - 6;
    if h.future_activity_seen {
        note_line(c, &mut top, limit, b"The clock appears earlier than saved records.");
    }
    if let Some(msg) = import_error_msg(h.import_status) {
        note_line(c, &mut top, limit, msg);
    }
    if !synced && h.imports_only && top + 22 <= limit {
        para(c, PAGE_LEFT, top, b"Your imported totals are here. No dated Newt reading is available.", 17, PAGE_WIDTH, limit);
        top += 44;
    } else if !synced && h.mixed_sources {
        let mut line = [0u8; 64];
        {
            let mut l = Line::new(&mut line);
            l.bytes(b"Newt: ");
            l.dur(h.native_seconds, false);
            l.bytes(" · ".as_bytes());
            l.bytes(import_label(h.import_origin));
            l.bytes(b": ");
            l.dur(h.imported_seconds, false);
        }
        note_line(c, &mut top, limit, &line);
        note_line(c, &mut top, limit, if h.import_origin == ImportOrigin::CrossPoint {
            b"CrossPoint didn't record page turns."
        } else {
            b"Imported sessions and page turns may differ."
        });
    } else if !synced && s.cross_ink {
        note_line(c, &mut top, limit, includes_line(h.import_origin));
    }
    if !s.dated {
        note_line(c, &mut top, limit, b"Clock unset. Set it in Settings, Update.");
    } else if !h.week_verified && h.first_observed_day != DAY_UNSET && h.coverage.is_complete()
        && !h.future_activity_seen && !h.import_status.is_error()
    {
        let (_, month, day) = date_parts(h.first_observed_day);
        let mut line = [0u8; 48];
        {
            let mut l = Line::new(&mut line);
            l.bytes(b"Records start on ");
            l.u32(u32::from(day));
            l.bytes(b" ");
            l.str(MONTHS[usize::from(month - 1)]);
            l.bytes(b".");
        }
        note_line(c, &mut top, limit, &line);
    }
    if h.coverage.newer_months > 0 {
        note_line(c, &mut top, limit, b"Some months are from a newer Newt.");
    } else if h.coverage.has_errors() {
        note_line(c, &mut top, limit, b"Some monthly records could not be read.");
    } else if h.coverage.absent_months > 0 && h.coverage.first_missing_month != MONTH_NONE {
        let mut line = [0u8; 64];
        {
            let mut l = Line::new(&mut line);
            l.str(month_name(h.coverage.first_missing_month));
            l.bytes(b" unavailable (");
            l.u32(u32::from(h.coverage.loaded_months));
            l.str(if h.coverage.loaded_months == 1 { " month recorded)." } else { " months recorded)." });
        }
        note_line(c, &mut top, limit, &line);
    }
}

fn format_days_range(last_day: u16, count: u8, so_far: bool, out: &mut [u8]) {
    let Some(end) = CivilDate::from_day(last_day) else { return };
    let Some(start) = end.checked_sub_days(u16::from(count.saturating_sub(1))) else { return };
    let ((sy, sm, sd), (ey, em, ed)) = (start.ymd(), end.ymd());
    let sm_name = MONTHS[usize::from(sm.saturating_sub(1)) % 12];
    let em_name = MONTHS[usize::from(em.saturating_sub(1)) % 12];
    let mut l = Line::new(out);
    l.u32(u32::from(sd));
    if sy != ey || sm != em {
        l.bytes(b" ");
        l.str(sm_name);
    }
    if sy != ey {
        l.bytes(b" ");
        l.u32(u32::from(sy));
    }
    l.bytes(b" to ");
    l.u32(u32::from(ed));
    l.bytes(b" ");
    l.str(em_name);
    if so_far {
        l.bytes(" · so far".as_bytes());
    } else {
        l.bytes(b" ");
        l.u32(u32::from(ey));
    }
}

#[inline(never)]
fn render_days(c: &mut UiCanvas<'_>, d: &HistoryDays) {
    let heading_y = CONTENT_TOP + 8;
    text(c, PAGE_LEFT, heading_y, b"Days read", 32, true, 165);
    let g = &d.graph;
    if g.last_day == DAY_UNSET || g.count == 0 || usize::from(g.count) > STATS_GRAPH_MAX_DAYS {
        text(c, PAGE_LEFT, CONTENT_TOP + 64, b"The clock is unset", 21, true, PAGE_WIDTH);
        para(c, PAGE_LEFT, CONTENT_TOP + 98,
            b"Dates need a set clock. Newt sets the clock when it checks for updates in Settings, Update.",
            19, PAGE_WIDTH, NAV_RULE_Y - 16);
        return;
    }

    let mut range = [0u8; 64];
    format_days_range(g.last_day, g.count, d.window_includes_today && d.clock_trusted, &mut range);
    let rw = width(&range, 19, false).min(PAGE_WIDTH - 165);
    text(c, PAGE_LEFT + PAGE_WIDTH - rw, heading_y + 10, &range, 19, false, rw);

    let sub_y = CONTENT_TOP + 48;
    let (mut left_buf, mut right_buf) = ([0u8; 48], [0u8; 48]);
    if !d.inconsistent_totals && d.covered_days > 0 {
        let mut l = Line::new(&mut left_buf);
        let mut r = Line::new(&mut right_buf);
        let left_px: u32 = if d.native_covered_days == 0 && d.imported_days > 0 {
            l.bytes(b"Imported");
            r.u32(u32::from(d.imported_days));
            r.str(if d.imported_days == 1 { " imported day" } else { " imported days" });
            21
        } else if d.missing_days > 0 || d.imported_days > 0 {
            if d.total_capped {
                l.maybe_capped(d.total_native_seconds, true);
            } else if d.total_native_seconds > 0 {
                l.dur(d.total_native_seconds, true);
                l.bytes(b" recorded");
            } else {
                l.bytes(b"Partial records");
            }
            r.u32(u32::from(d.qualifying_days));
            if d.imported_days > 0 {
                r.bytes(b" days read");
            } else {
                r.bytes(b" of ");
                r.u32(u32::from(d.covered_days));
                r.bytes(b" recorded days");
            }
            21
        } else {
            let px = if d.total_capped { l.maybe_capped(d.total_native_seconds, true); 21 }
                else { l.dur(d.total_native_seconds, false); 24 };
            r.u32(u32::from(d.qualifying_days));
            if d.native_covered_days < g.count {
                r.bytes(b" of ");
                r.u32(u32::from(d.native_covered_days));
                r.bytes(b" recorded days");
            } else if d.all_positive_qualifying {
                r.bytes(b" of ");
                r.u32(u32::from(g.count));
                r.bytes(b" days");
            } else {
                r.bytes(b" days read");
            }
            px
        };
        let lw = width(&left_buf, left_px, true).min(PAGE_WIDTH - 120);
        text(c, PAGE_LEFT, sub_y, &left_buf, left_px, true, lw);
        let qw = width(&right_buf, 21, false).min((PAGE_WIDTH - lw - 12).max(0));
        text(c, PAGE_LEFT + PAGE_WIDTH - qw, sub_y + 2, &right_buf, 21, false, qw);
    }

    let summary_rule_y = NAV_RULE_Y - 68;
    let plot_y = CONTENT_TOP + 84;
    let box_ = StatsBox { x: PAGE_LEFT, y: plot_y, width: PAGE_WIDTH, height: (summary_rule_y - plot_y - 12).max(24) };
    let slice = &d.evidence[..usize::from(g.count)];
    let empty_msg: Option<(&[u8], &[u8])> = if d.inconsistent_totals {
        Some((b"Records could not be read", b"Saved source records do not match."))
    } else if !slice.iter().any(|e| matches!(e, DayEvidence::Measured | DayEvidence::Imported)) {
        Some(if d.missing_days == g.count {
            if d.coverage.newer_months > 0 {
                (b"From a newer Newt", b"A newer Newt saved the monthly records for these days.")
            } else if d.coverage.has_errors() {
                (b"Records could not be read", b"Check the SD card, then open Stats again.")
            } else if d.coverage.absent_months > 0 {
                (b"No archived records", b"No monthly archive was saved for these days.")
            } else {
                (b"No daily records", b"No dated Newt reading is available.")
            }
        } else if d.missing_days > 0 {
            (b"Partial records", b"No reading in recorded days. Some days have no archive.")
        } else if d.covered_days == g.count {
            (b"No reading on these days", b"Each day you read shows here as a bar, its height the time read.")
        } else if d.covered_days > 0 {
            (b"No reading in recorded days", b"Each day you read shows here as a bar, its height the time read.")
        } else {
            (b"No days recorded yet", b"Each day you read shows here as a bar, its height the time read.")
        })
    } else {
        None
    };
    if let Some((h, note)) = empty_msg {
        let top = box_.y + (box_.height / 3 - 30).max(0);
        text(c, box_.x, top, h, 21, true, box_.width);
        para(c, box_.x, top + 34, note, 17, box_.width, box_.y + box_.height);
    } else {
        draw_stats_days(c, box_, g, d.import_origin);
    }

    c.rect(PAGE_LEFT, summary_rule_y, PAGE_WIDTH, 1, true);
    let foot_y = summary_rule_y + 20;
    let mut note = [0u8; 64];
    if d.inconsistent_totals {
        foot_line(c, foot_y, b"Saved source records do not match.");
    } else if d.future_activity_seen {
        foot_line(c, foot_y, b"The clock appears earlier than saved records.");
    } else if d.coverage.newer_months > 0 {
        foot_line(c, foot_y, b"Some months are from a newer Newt.");
    } else if d.coverage.has_errors() && d.coverage.first_unreadable_month != MONTH_NONE {
        let mut l = Line::new(&mut note);
        l.str(month_name(d.coverage.first_unreadable_month));
        l.bytes(b" could not be read.");
        foot_line(c, foot_y, &note);
    } else if d.coverage.absent_months > 0 && d.coverage.first_missing_month != MONTH_NONE {
        let mut l = Line::new(&mut note);
        l.str(month_name(d.coverage.first_missing_month));
        l.bytes(b" unavailable. See All time for totals.");
        foot_line(c, foot_y, &note);
    } else if let Some(msg) = import_error_msg(d.import_status) {
        foot_line(c, foot_y, msg);
    } else if !d.clock_trusted {
        foot_line(c, foot_y, b"The clock is unset. Showing stored history.");
    } else if d.imported_days > 0 {
        foot_line(c, foot_y, b"Includes imported reading days.");
    } else if d.longest_slot < g.count {
        text(c, PAGE_LEFT, foot_y, b"Longest day", 21, false, 160);
        let mut val = [0u8; 40];
        let mut l = Line::new(&mut val);
        if d.longest_capped {
            l.bytes(b"At least 18 h 12 min");
        } else {
            l.dur(d.longest_seconds, false);
            if d.longest_tied {
                l.bytes(" · tied".as_bytes());
            } else {
                let (_, month, day) = date_parts(g.last_day - u16::from(g.count - 1 - d.longest_slot));
                l.bytes(" · ".as_bytes());
                l.u32(u32::from(day));
                l.bytes(b" ");
                l.str(MONTHS[usize::from(month - 1)]);
            }
        }
        let vw = width(&val, 21, true).min(PAGE_WIDTH - 170);
        text(c, PAGE_LEFT + PAGE_WIDTH - vw, foot_y, &val, 21, true, vw);
    }
}

fn render_periods(c: &mut UiCanvas<'_>, p: &HistoryPeriods) {
    let heading_y = CONTENT_TOP + 8;
    text(c, PAGE_LEFT, heading_y, b"Time of day", 32, true, 220);
    if p.authoritative_total != 0 {
        let mut cap = [0u8; 48];
        {
            let mut l = Line::new(&mut cap);
            l.bytes("All time · ".as_bytes());
            l.dur(p.authoritative_total, false);
        }
        let cw = width(&cap, 19, false).min(PAGE_WIDTH - 220);
        text(c, PAGE_LEFT + PAGE_WIDTH - cw, heading_y + 10, &cap, 19, false, cw);
    }
    text(c, PAGE_LEFT, CONTENT_TOP + 48, b"Approximate \xc2\xb7 grouped by time of save", 17, false, PAGE_WIDTH);
    let has_chart_rows = p.attributed_total != 0
        || (p.graph.unknown_seconds != 0 && p.exact_unknown_supported);
    let unavailable = !has_chart_rows
        && (p.authoritative_total > 0 || !p.coverage.is_complete() || p.import_status.is_error() || p.future_activity_seen);
    if unavailable {
        let body: &[u8] = if p.future_activity_seen {
            b"The clock appears earlier than saved records. See All time for totals."
        } else if p.coverage.newer_months > 0 {
            b"Some months are from a newer Newt. See All time for totals."
        } else if p.coverage.has_errors() {
            b"Monthly records could not be read. See All time for totals."
        } else if p.import_status == ArchiveStatus::Unsupported {
            b"Imported history is from a newer Newt. See All time for totals."
        } else if p.import_status.is_error() {
            b"Imported history could not be read. See All time for totals."
        } else {
            b"No time-of-day breakdown is available. See All time for totals."
        };
        text(c, PAGE_LEFT, CONTENT_TOP + 104, b"Time of day unavailable", 21, true, PAGE_WIDTH);
        para(c, PAGE_LEFT, CONTENT_TOP + 138, body, 19, PAGE_WIDTH, NAV_RULE_Y - 16);
        return;
    }
    let plot_h = if p.graph.unknown_seconds != 0 { 260 } else { 208 };
    let box_ = StatsBox { x: PAGE_LEFT, y: CONTENT_TOP + 82, width: PAGE_WIDTH, height: plot_h };
    draw_stats_periods_history(c, box_, &p.graph);

    let mut note_y = box_.y + box_.height + 20;
    let limit = NAV_RULE_Y - 12;
    if p.graph.unknown_seconds != 0 && p.exact_unknown_supported {
        para(c, PAGE_LEFT, note_y,
            b"Unknown is time read before Newt kept the time of day, or while the clock was not set.",
            19, PAGE_WIDTH, limit);
        note_y += 52;
    } else if !p.exact_unknown_supported {
        if p.future_activity_seen {
            foot_line(c, note_y, b"The clock appears earlier than saved records.");
            note_y += 28;
        } else if p.bucket_exceeds_total {
            foot_line(c, note_y, b"Saved source records do not match.");
            note_y += 28;
        } else if p.attributed_total != p.authoritative_total {
            let mut line = [0u8; 80];
            {
                let mut l = Line::new(&mut line);
                l.bytes(b"Recorded breakdown: ");
                l.dur(p.attributed_total, false);
                l.bytes(b". Some time has no available date.");
            }
            para(c, PAGE_LEFT, note_y, &line, 17, PAGE_WIDTH, limit);
            note_y += 46;
        } else {
            foot_line(c, note_y, b"Some time has no available date.");
            note_y += 28;
        }
        if p.coverage.newer_months > 0 {
            note_line(c, &mut note_y, limit, b"Some months are from a newer Newt.");
        } else if p.coverage.has_errors() {
            note_line(c, &mut note_y, limit, b"Some monthly records could not be read.");
        }
    }
    if let Some(msg) = import_error_msg(p.import_status) {
        note_line(c, &mut note_y, limit, msg);
    } else if p.has_cross_ink {
        note_line(c, &mut note_y, limit, includes_line(p.import_origin));
    }
}
