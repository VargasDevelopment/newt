// SPDX-License-Identifier: MIT
//! One byte per civil slot. All calendar representations use the same timed facts.
#![forbid(unsafe_code)]

use super::{ArchiveStatus, CivilDate, CoverageCounts, query::{
    detect_ledger_rollback, first_positive_day_in_month, last_positive_day_in_month, load_verified_month,
}};
use crate::{
    reading_stats::{CrossInkHistory, MONTH_NONE, STREAK_SECONDS, StatsLedger, StatsMonth},
    stats_clock::days_in_month,
};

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

pub struct HistoryCalendar {
    pub date: CivilDate,
    pub annual: bool,
    pub cells: [[CalendarDay; 31]; 12],
    pub coverage: CoverageCounts,
    pub seconds: u32,
    pub days_read: u16,
    pub turns: u32,
    pub capped: bool,
    pub partial: bool,
    pub future_activity_seen: bool,
    today: Option<CivilDate>,
}

impl HistoryCalendar {
    pub(super) fn new(date: CivilDate, annual: bool, today: Option<CivilDate>) -> Self {
        Self {
            date, annual, today,
            cells: [[CalendarDay::Blank; 31]; 12],
            coverage: CoverageCounts::default(),
            seconds: 0, days_read: 0, turns: 0, capped: false, partial: false,
            future_activity_seen: false,
        }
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
            && !self.partial && !self.future_activity_seen && self.coverage.loaded_months == 12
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
        let row = &mut self.cells[usize::from(month % 12)][..elapsed];
        if ledger.oldest_month() == MONTH_NONE || month < ledger.oldest_month() {
            row.fill(CalendarDay::PreStart);
            self.partial = true;
            return;
        }
        self.coverage.record(month, status);
        if status != ArchiveStatus::Loaded {
            row.fill(CalendarDay::Missing);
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
        self.turns = self.turns.saturating_add(block.pages);
        for (i, cell) in row.iter_mut().enumerate() {
            if i < start || i >= end {
                *cell = CalendarDay::PreStart;
                self.partial = true;
                continue;
            }
            let seconds = block.day_seconds[i];
            *cell = CalendarDay::measured(seconds);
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
        let end = today.map_or(start + count, |d| (start + count).min(d.month_key() + 1));
        let mut block = StatsMonth::default();
        for month in start..end {
            let status = if (ledger.oldest_month()..=ledger.newest_month()).contains(&month) {
                load_verified_month(ledger, month, &mut load, &mut block)
            } else { ArchiveStatus::Absent };
            calendar.record(ledger, month, status, &block);
        }
        calendar
    }
}

/// Keep the requested month across a short first or current year.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct CalendarCursor {
    first: u16,
    last: u16,
    selected: u16,
    preferred: u16,
}

impl CalendarCursor {
    pub fn new(first: u16, last: u16) -> Self {
        let first = if first == MONTH_NONE { last } else { first.min(last) };
        Self { first, last, selected: last, preferred: last % 12 }
    }

    pub fn date(self) -> Option<CivilDate> { CivilDate::first_of_month(self.selected) }

    pub fn select(&mut self, date: CivilDate) {
        self.selected = date.month_key().clamp(self.first, self.last);
        self.preferred = self.selected % 12;
    }

    pub fn bounds(self, annual: bool) -> (bool, bool) {
        let unit = if annual { 12 } else { 1 };
        (self.selected / unit > self.first / unit, self.selected / unit < self.last / unit)
    }

    pub fn step(&mut self, annual: bool, later: bool) -> bool {
        let (before, after) = self.bounds(annual);
        if (later && !after) || (!later && !before) { return false; }
        let Some(date) = self.date() else { return false; };
        let delta = if later { 1 } else { -1 };
        if annual {
            let Some(next) = date.shift_year(delta) else { return false; };
            self.selected = (next.ymd().0 * 12 + self.preferred).clamp(self.first, self.last);
        } else {
            let Some(next) = date.shift_month(delta) else { return false; };
            self.select(next);
        }
        true
    }
}
