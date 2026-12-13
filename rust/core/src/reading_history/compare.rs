// SPDX-License-Identifier: MIT
//! Insights · Compare: cumulative daily time for the latest two closed years (`FINAL-STATS-UX-SPEC` §4).
//!
//! One pass over at most 24 monthly archives. Each series runs from 1 January and stops at
//! its first date without a trusted value, so no total is ever resumed or invented.
#![forbid(unsafe_code)]

use super::{
    days_in_month,
    AccountingCheck, ArchiveStatus, CivilDate, InsightCandidate,
    insights::{BaselinePlan, InsightScope, TOPIC_VOLUME},
    stream::{MonthStream, StreamedMonth, legacy_proof},
};
use crate::{
    reading_stats::{CrossInkHistory, FIRST_MONTH, MONTH_NONE, StatsLedger, StatsMonth},
};

/// Days in the longest civil year.
pub const COMPARE_DAYS: usize = 366;

/// Why a cumulative series ends before 31 December.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CompareStop {
    #[default]
    Complete,
    /// Records begin after this date.
    PreStart,
    /// No archive exists for the month.
    Missing,
    Unreadable,
    Newer,
    /// The day reached the 65,535 s recording limit, so its value is only a lower bound.
    Capped,
}

/// One year's trusted daily seconds from 1 January through `valid_days`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CompareYear {
    pub year: u16,
    pub valid_days: u16,
    pub stop: CompareStop,
    pub days: [u16; COMPARE_DAYS],
}

impl Default for CompareYear {
    fn default() -> Self {
        Self { year: 0, valid_days: 0, stop: CompareStop::Complete, days: [0; COMPARE_DAYS] }
    }
}

impl CompareYear {
    #[inline(never)]
    pub fn length(&self) -> u16 {
        if days_in_month(self.year * 12 + 1) == 29 { 366 } else { 365 }
    }

    pub fn complete(&self) -> bool { self.valid_days == self.length() }

    /// Seconds read in the first `days` days (clamped to the trusted prefix).
    #[inline(never)]
    pub fn through(&self, days: u16) -> u32 {
        let n = usize::from(days.min(self.valid_days));
        self.days[..n].iter().map(|&s| u32::from(s)).sum()
    }

    /// Days the chart draws: the trusted prefix, cut back to whole months when paired by month.
    #[inline(never)]
    pub fn plotted_days(&self, monthly: bool) -> u16 {
        if !monthly {
            return self.valid_days;
        }
        let mut days = 0;
        for month in self.year * 12..self.year * 12 + 12 {
            let end = days + days_in_month(month) as u16;
            if end > self.valid_days { break; }
            days = end;
        }
        days
    }

    /// Day count from 1 January through the end of month `index` (0 = January).
    #[inline(never)]
    pub fn month_end(&self, index: u8) -> u16 {
        (0..=u16::from(index.min(11))).map(|m| days_in_month(self.year * 12 + m) as u16).sum()
    }

    #[inline(never)]
    fn extend(&mut self, month: &StreamedMonth, block: &StatsMonth, len: usize) {
        if self.stop != CompareStop::Complete || usize::from(self.valid_days) + len > COMPARE_DAYS {
            return;
        }
        // A series only grows from 1 January, so a month whose records start late ends it.
        if month.trusted.start == 0 {
            for idx in month.trusted.clone() {
                let sec = block.day_seconds[idx];
                if sec == u16::MAX {
                    self.stop = CompareStop::Capped;
                    return;
                }
                self.days[usize::from(self.valid_days)] = sec;
                self.valid_days += 1;
            }
            if month.trusted.end == len {
                return;
            }
        }
        self.stop = match month.status {
            _ if month.pre_start || month.trusted.start > 0 => CompareStop::PreStart,
            ArchiveStatus::Corrupt | ArchiveStatus::Unavailable => CompareStop::Unreadable,
            ArchiveStatus::Unsupported => CompareStop::Newer,
            _ => CompareStop::Missing,
        };
    }
}

/// Why Compare cannot name a pair at all.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum CompareState {
    #[default]
    Ready,
    ClockUnset,
    /// Fewer than two closed years have passed since the first recordable month.
    TooEarly,
}

/// Read-only Compare payload: the fixed All-time pair, never a searched one.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HistoryCompare {
    pub state: CompareState,
    pub earlier: CompareYear,
    pub later: CompareYear,
    pub future_activity_seen: bool,
    pub inconsistent_totals: bool,
    pub accounting: AccountingCheck,
    pub lead: Option<InsightCandidate>,
    pub books: super::BookSummary,
}

impl Default for HistoryCompare {
    fn default() -> Self {
        Self {
            state: CompareState::Ready,
            earlier: CompareYear::default(),
            later: CompareYear::default(),
            future_activity_seen: false,
            inconsistent_totals: false,
            accounting: AccountingCheck::Unknown,
            lead: None,
            books: super::BookSummary::default(),
        }
    }
}

impl HistoryCompare {
    /// Years of different length pair twelve monthly totals instead of inventing 29 February.
    pub fn monthly(&self) -> bool { self.earlier.length() != self.later.length() }
}

/// Query the latest two closed years directly into `out`: at most 24 archive opens.
#[inline(never)]
pub fn query_history_compare_into(
    today: Option<CivilDate>,
    ledger: &StatsLedger,
    cross: Option<&CrossInkHistory>,
    reconciled_prior: bool,
    load: &mut dyn FnMut(u16, &mut StatsMonth) -> ArchiveStatus,
    out: &mut HistoryCompare,
) {
    *out = HistoryCompare::default();
    let Some(t) = today else {
        out.state = CompareState::ClockUnset;
        return;
    };
    let later = t.ymd().0 - 1;
    if later <= FIRST_MONTH / 12 {
        out.state = CompareState::TooEarly;
        return;
    }
    out.earlier.year = later - 1;
    out.later.year = later;
    let (first, last) = ((later - 1) * 12, later * 12 + 11);
    let (proof, all_in_stream) = legacy_proof(ledger, first, last, reconciled_prior);
    // All-time A/B for the pair with no history-wide P, so only the paired rules run.
    let plan = BaselinePlan::lock_full(InsightScope::AllTime, today, MONTH_NONE);
    let mut stream = MonthStream::new(ledger, today, cross, proof, plan);
    let mut block = StatsMonth::default();
    for month in first..=last {
        let Some(visited) = stream.visit(month, true, load, &mut block) else { break };
        let series = if month < later * 12 { &mut out.earlier } else { &mut out.later };
        series.extend(&visited, &block, days_in_month(month));
    }
    out.future_activity_seen = stream.future_activity_seen;
    let end = stream.finish(all_in_stream, TOPIC_VOLUME);
    out.inconsistent_totals = end.inconsistent_totals;
    out.accounting = end.accounting;
    out.lead = end.insights.lead;
}
