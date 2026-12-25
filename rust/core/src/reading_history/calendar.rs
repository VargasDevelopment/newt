// SPDX-License-Identifier: MIT
//! Calendar views share the same dated facts and minute thresholds.
#![forbid(unsafe_code)]

use super::{
    days_in_month, AccountingCheck, ArchiveStatus, BookBlockLoader, BookDayReader, BookQueryStop,
    BookStatsSnapshot, CivilDate, CoverageCounts,
    query::{
        detect_ledger_rollback, first_positive_day_in_month, last_positive_day_in_month,
        load_verified_month,
    },
};
use crate::reading_stats::{CrossInkHistory, DAY_UNSET, MONTH_NONE, STREAK_SECONDS, StatsLedger, StatsMonth};

/// Whether a calendar describes the whole library or one book.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CalendarScope {
    #[default]
    Library,
    /// Per-book calendars omit daily page turns and show `start` when the daily record saw it.
    Book { start: Option<CivilDate> },
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CalendarDay {
    Blank,
    PreStart,
    Missing,
    VerifiedZero,
    UnderMinute,
    Light,
    Medium,
    Heavy,
}

impl CalendarDay {
    fn measured(seconds: u16) -> Self {
        match seconds {
            0 => Self::VerifiedZero,
            s if s < STREAK_SECONDS => Self::UnderMinute,
            1..=1199 => Self::Light,
            1200..=2699 => Self::Medium,
            _ => Self::Heavy,
        }
    }

    pub const fn qualifies(self) -> bool {
        matches!(self, Self::Light | Self::Medium | Self::Heavy)
    }
}

/// Three bit planes per month keep the year within the displaced Home refresh key.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CalendarRow([u32; 3]);

impl CalendarRow {
    #[inline(never)]
    fn set(&mut self, slot: usize, value: CalendarDay) {
        for (bit, plane) in self.0.iter_mut().enumerate() {
            *plane |= ((value as u32 >> bit) & 1) << slot;
        }
    }

    pub fn days(self) -> impl Iterator<Item = CalendarDay> {
        use CalendarDay::*;
        const DAYS: [CalendarDay; 8] = [Blank, PreStart, Missing, VerifiedZero, UnderMinute, Light, Medium, Heavy];
        (0..31).map(move |i| {
            let [a, b, c] = self.0;
            let code = ((a >> i) & 1) | (((b >> i) & 1) << 1) | (((c >> i) & 1) << 2);
            DAYS[code as usize]
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HistoryCalendar {
    pub date: CivilDate,
    pub annual: bool,
    pub rows: [CalendarRow; 12],
    pub coverage: CoverageCounts,
    pub seconds: u32,
    pub days_read: u16,
    pub turns: u32,
    pub capped: bool,
    pub partial: bool,
    pub future_activity_seen: bool,
    pub inconsistent_totals: bool,
    pub ledger_fault_seen: bool,
    pub accounting: AccountingCheck,
    bucket_seconds: u32,
    today: Option<CivilDate>,
    pub scope: CalendarScope,
}

impl HistoryCalendar {
    #[inline(never)]
    pub(super) fn new(date: CivilDate, annual: bool, today: Option<CivilDate>) -> Self {
        Self {
            date, annual, today,
            rows: [CalendarRow::default(); 12],
            coverage: CoverageCounts::default(),
            seconds: 0, days_read: 0, turns: 0, capped: false, partial: false,
            future_activity_seen: false, inconsistent_totals: false, ledger_fault_seen: false,
            accounting: AccountingCheck::Unknown, bucket_seconds: 0,
            scope: CalendarScope::Library,
        }
    }

    pub fn empty_book(date: CivilDate, annual: bool, today: Option<CivilDate>) -> Self {
        Self::new(date, annual, today)
    }

    /// One book's Month or Year calendar written in place from its own 62-day blocks.
    /// Caller initializes `out` with `Self::empty_book(date, annual, today)`.
    /// Days before a known start this record itself saw stay blank; days before `since_day`
    /// without a known start show `PreStart` (`×` No data).
    #[inline(never)]
    pub fn book_into(
        snap: &BookStatsSnapshot,
        load: &mut BookBlockLoader<'_>,
        out: &mut Self,
    ) -> Result<(), BookQueryStop> {
        let days = &snap.days;
        let start = snap.known_start();
        out.scope = CalendarScope::Book { start };
        let key = out.date.month_key();
        let (from, count) = if out.annual { (key - key % 12, 12) } else { (key, 1) };
        let mut reader = BookDayReader::new(days, load, 0);
        let today_day = out.today.map_or(0, CivilDate::day);
        let last_day = snap.newest_day().map_or(0, CivilDate::day);
        if today_day != 0 && last_day > today_day {
            out.future_activity_seen = true;
        }
        let limit_day = if today_day != 0 { today_day } else if last_day != 0 { last_day } else { crate::reading_stats::LAST_DAY };
        for month in from..from + count {
            let Some(first) = CivilDate::first_of_month(month) else { continue };
            if today_day != 0 && first.day() > today_day { continue; }
            let len = days_in_month(month);
            let eff_end = (first.day() + len as u16 - 1).min(limit_day);
            if days.since_day != DAY_UNSET && eff_end >= first.day() && days.since_day <= eff_end {
                out.coverage.loaded_months += 1;
            }
            let row = &mut out.rows[usize::from(month % 12)];
            for i in 0..len {
                let at = first.day() + i as u16;
                if at > limit_day { continue; }
                let cell = if days.since_day == DAY_UNSET || at < days.since_day {
                    if start.is_some() { continue; }
                    out.partial = true;
                    CalendarDay::PreStart
                } else {
                    let seconds = reader.seconds(at)?.unwrap_or(0);
                    let cell = CalendarDay::measured(seconds);
                    // At most 366 days * 65,535 s < 24M s << u32::MAX.
                    out.seconds += u32::from(seconds);
                    out.days_read += u16::from(cell.qualifies());
                    out.capped |= seconds == u16::MAX;
                    cell
                };
                row.set(i, cell);
            }
        }
        Ok(())
    }

    pub fn month_length(&self) -> usize { days_in_month(self.date.month_key()) }

    pub fn clock_trusted(&self) -> bool { self.today.is_some() }

    pub fn in_progress(&self) -> bool {
        self.today.is_some_and(|today| {
            if self.annual { today.ymd().0 == self.date.ymd().0 }
            else { today.month_key() == self.date.month_key() }
        })
    }

    pub fn allows_rings(&self) -> bool {
        self.annual && self.clock_trusted() && !self.in_progress()
            && !self.partial && !self.future_activity_seen && !self.inconsistent_totals
            && self.coverage.loaded_months == 12
    }

    pub(super) fn record(
        &mut self, ledger: &StatsLedger, month: u16, status: ArchiveStatus, block: &StatsMonth,
    ) {
        let Some(first) = CivilDate::first_of_month(month) else { return; };
        let mut elapsed = days_in_month(month);
        if let Some(today) = self.today {
            if first > today { return; }
            elapsed = elapsed.min(usize::from(today.day() - first.day()) + 1);
        }
        let row = &mut self.rows[usize::from(month % 12)];
        let pre_start = ledger.oldest_month() == MONTH_NONE || month < ledger.oldest_month();
        if !pre_start { self.coverage.record(month, status); }
        if pre_start || status != ArchiveStatus::Loaded {
            if !pre_start && month <= ledger.newest_month() {
                self.ledger_fault_seen = true;
            }
            let missing = if pre_start { CalendarDay::PreStart } else { CalendarDay::Missing };
            for i in 0..elapsed { row.set(i, missing); }
            self.partial = true;
            return;
        }
        if block.day_seconds[elapsed..].iter().any(|&s| s != 0) {
            self.future_activity_seen = true;
        }
        let start = if month == ledger.oldest_month() {
            first_positive_day_in_month(block).map_or(elapsed, |d| usize::from(d.day() - first.day()))
        } else { 0 };
        // With no clock, the last observed activity is the only defensible endpoint.
        let end = if self.today.is_none() && month == ledger.newest_month() {
            last_positive_day_in_month(block).map_or(0, |d| usize::from(d.day() - first.day()) + 1)
        } else { elapsed };
        // A bounded slice can disprove a lifetime total without a lifetime scan.
        for &seconds in &block.bucket_seconds {
            self.bucket_seconds = self.bucket_seconds.saturating_add(seconds);
        }
        self.turns = self.turns.saturating_add(block.pages);
        self.inconsistent_totals = self.bucket_seconds > ledger.total_seconds()
            || self.turns > ledger.total_pages();
        for i in 0..end {
            if i < start {
                row.set(i, CalendarDay::PreStart);
                self.partial = true;
                continue;
            }
            let seconds = block.day_seconds[i];
            let cell = CalendarDay::measured(seconds);
            row.set(i, cell);
            self.seconds += u32::from(seconds);
            self.days_read += u16::from(cell.qualifies());
            self.capped |= seconds == u16::MAX;
        }
    }

    /// Visit at most twelve keys, including the active month held by the ledger.
    pub fn query(
        date: CivilDate, annual: bool, today: Option<CivilDate>,
        ledger: &StatsLedger, cross: Option<&CrossInkHistory>,
        mut load: impl FnMut(u16, &mut StatsMonth) -> ArchiveStatus,
    ) -> Self {
        let mut calendar = Self::new(date, annual, today);
        calendar.future_activity_seen = detect_ledger_rollback(ledger, today, cross);
        let key = date.month_key();
        let (start, count) = if annual { (key - key % 12, 12) } else { (key, 1) };
        let last = today.map_or(ledger.newest_month(), CivilDate::month_key);
        let end = (start + count).min(last + 1);
        let mut block = StatsMonth::default();
        for month in start..end {
            let status = if (ledger.oldest_month()..=ledger.newest_month()).contains(&month) {
                load_verified_month(ledger, month, &mut load, &mut block)
            } else { ArchiveStatus::Absent };
            calendar.record(ledger, month, status, &block);
        }
        calendar.finalize_accounting(ledger, start, end);
        calendar
    }

    pub(super) fn finalize_accounting(&mut self, ledger: &StatsLedger, start: u16, end: u16) {
        self.accounting = if self.future_activity_seen
            || self.inconsistent_totals
            || self.ledger_fault_seen
            || self.coverage.has_errors()
        {
            AccountingCheck::Disproved
        } else if ledger.oldest_month() != MONTH_NONE
            && start <= ledger.oldest_month()
            && end > ledger.newest_month()
        {
            if self.bucket_seconds == ledger.total_seconds() {
                AccountingCheck::Verified
            } else {
                AccountingCheck::Disproved
            }
        } else {
            AccountingCheck::Unknown
        };
    }
}

/// Keep the requested month across a short first or current year.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct CalendarCursor {
    first: u16,
    last: u16,
    requested: u16,
}

impl CalendarCursor {
    #[inline(never)]
    pub fn new(first: u16, last: u16) -> Self {
        let first = if first == MONTH_NONE { last } else { first.min(last) };
        Self { first, last, requested: last }
    }

    fn selected(self) -> u16 { self.requested.clamp(self.first, self.last) }

    pub fn date(self) -> Option<CivilDate> { CivilDate::first_of_month(self.selected()) }

    pub fn select(&mut self, date: CivilDate) {
        self.requested = date.month_key().clamp(self.first, self.last);
    }

    pub fn bounds(self, annual: bool) -> (bool, bool) {
        let unit = if annual { 12 } else { 1 };
        (self.selected() / unit > self.first / unit, self.selected() / unit < self.last / unit)
    }

    pub fn step(&mut self, annual: bool, later: bool) -> bool {
        let (before, after) = self.bounds(annual);
        if (later && !after) || (!later && !before) { return false; }
        let Some(date) = self.date() else { return false; };
        let delta = if later { 1 } else { -1 };
        if annual {
            let Some(next) = date.shift_year(delta) else { return false; };
            self.requested = next.ymd().0 * 12 + self.requested % 12;
        } else {
            let Some(next) = date.shift_month(delta) else { return false; };
            self.select(next);
        }
        true
    }
}
