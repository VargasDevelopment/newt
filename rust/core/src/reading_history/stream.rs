// SPDX-License-Identifier: MIT
//! One month of an Insights query stream, classified before any arithmetic.
//!
//! Insights and Retrospectives share this loop so both classify archives, trusted
//! days, future activity and accounting the same way, with one copy in flash.
#![forbid(unsafe_code)]

use super::{
    AccountingCheck, ArchiveStatus, CivilDate, CoverageCounts, InsightSelection,
    insights::{BaselinePlan, CoverageProof, MonthInsights},
    query::{
        detect_ledger_rollback, first_pos_in_month, last_positive_day_in_month, load_verified_month_dyn,
        month_is_consistent,
    },
};
use crate::{
    reading_stats::{CrossInkHistory, MONTH_NONE, StatsLedger, StatsMonth},
    stats_clock::days_in_month,
};
use core::ops::Range;

/// Read-only archive loader shared by the Insights queries.
pub(super) type MonthLoad<'a> = &'a mut dyn FnMut(u16, &mut StatsMonth) -> ArchiveStatus;

/// One visited month, classified by day index: `..trusted.start` precedes records,
/// `trusted` holds observations, `trusted.end..elapsed` lacks a trusted value and
/// `elapsed..` lies after today.
pub(super) struct StreamedMonth {
    pub(super) first_day: u16,
    pub(super) status: ArchiveStatus,
    pub(super) pre_start: bool,
    pub(super) trusted: Range<usize>,
    pub(super) elapsed: usize,
}

/// Accounting outcome of one stream.
pub(super) struct StreamEnd {
    pub(super) accounting: AccountingCheck,
    pub(super) insights: InsightSelection,
    pub(super) inconsistent_totals: bool,
    pub(super) ledger_fault: bool,
}

pub(super) struct MonthStream<'a> {
    ledger: &'a StatsLedger,
    today: Option<CivilDate>,
    interval_verified: bool,
    reducer: MonthInsights,
    pub(super) coverage: CoverageCounts,
    pub(super) future_activity_seen: bool,
    ledger_fault: bool,
    bucket_sum: u64,
    active_counted: bool,
}

impl<'a> MonthStream<'a> {
    /// Out of line so the reducer's construction temporaries never sit in the caller's frame,
    /// which stays live under every archive read.
    #[inline(never)]
    pub(super) fn new(
        ledger: &'a StatsLedger,
        today: Option<CivilDate>,
        cross: Option<&CrossInkHistory>,
        proof: CoverageProof,
        plan: BaselinePlan,
    ) -> Self {
        let mut stream = Self {
            ledger,
            today,
            interval_verified: matches!(proof, CoverageProof::IntervalVerified),
            // Built in place: a reducer moved in by value costs a second copy on the stack.
            reducer: MonthInsights::with_plan(plan, today, proof, ledger),
            coverage: CoverageCounts::default(),
            future_activity_seen: detect_ledger_rollback(ledger, today, cross),
            ledger_fault: false,
            bucket_sum: 0,
            active_counted: false,
        };
        stream.reducer.note_future_activity(stream.future_activity_seen);
        stream
    }

    /// Load `month` into `block`, feed its trusted days to the reducer and report them.
    /// `visible` months count toward coverage; context months only affect accounting.
    #[inline(never)]
    pub(super) fn visit(
        &mut self,
        month: u16,
        visible: bool,
        load: MonthLoad<'_>,
        block: &mut StatsMonth,
    ) -> Option<StreamedMonth> {
        let first = CivilDate::first_of_month(month)?;
        let len = days_in_month(month);
        let oldest = self.ledger.oldest_month();
        let pre_start = oldest == MONTH_NONE || month < oldest;
        let in_ledger = !pre_start && month <= self.ledger.newest_month();
        let status = if in_ledger {
            load_verified_month_dyn(self.ledger, month, load, block)
        } else {
            *block = StatsMonth::default();
            ArchiveStatus::Absent
        };
        let loaded = status == ArchiveStatus::Loaded;
        if in_ledger && !loaded {
            self.ledger_fault = true;
        }
        if visible && !pre_start && self.today.is_none_or(|t| first <= t) {
            self.coverage.record(month, status);
        }
        let elapsed = self.today.map_or(len, |t| usize::from(t.day().saturating_add(1).saturating_sub(first.day())).min(len));
        let mut end = 0;
        if loaded {
            self.add_buckets(&block.bucket_seconds);
            self.active_counted |= month == self.ledger.month().month;
            // Days after today are outside the domain; saved time there is a rollback.
            if block.day_seconds[elapsed..len].iter().any(|&s| s != 0) {
                self.future_activity_seen = true;
            }
            end = if self.today.is_none() && month == self.ledger.newest_month() {
                // An unset clock cannot place zeros after the last saved activity.
                last_positive_day_in_month(block).map_or(0, |d| usize::from(d.day() - first.day()) + 1)
            } else {
                elapsed
            };
        }
        let first_pos = first_pos_in_month(loaded, month, oldest, self.interval_verified, block, first.day(), len);
        let feed = self.reducer.begin_month(
            month, first.day(), len, in_ledger, pre_start, loaded, first_pos > 0, &block.bucket_seconds,
        );
        let trusted = first_pos..end.max(first_pos);
        if feed {
            for idx in trusted.clone() {
                self.reducer.record_day(first.day() + idx as u16, block.day_seconds[idx]);
            }
            self.reducer.end_month(first.day(), len, &block.bucket_seconds);
        }
        Some(StreamedMonth { first_day: first.day(), status, pre_start, trusted, elapsed })
    }

    /// Annual highlights need the same whole-year support and proof as year rules.
    pub(super) fn year_supported(&self) -> bool {
        self.reducer.plan.full_year && self.reducer.accounting_ok() && self.reducer.p.base_supported(true)
    }

    /// Close the stream: conflicts withdraw insights; only a whole-ledger stream verifies.
    #[inline(never)]
    pub(super) fn finish(&mut self, all_ledger_months_in_stream: bool, lead_topics: u8) -> StreamEnd {
        // The resident active month bounds the same lifetime total at no read cost.
        let active = self.ledger.month();
        if !self.active_counted && active.month != MONTH_NONE && month_is_consistent(active) {
            self.add_buckets(&active.bucket_seconds);
        }
        let inconsistent_totals = self.bucket_sum > u64::from(self.ledger.total_seconds());
        if self.future_activity_seen || inconsistent_totals {
            self.reducer.note_future_activity(true);
        }
        let accounting = if self.future_activity_seen
            || inconsistent_totals
            || self.ledger_fault
            || self.coverage.has_errors()
            || self.reducer.ledger_mismatch()
        {
            AccountingCheck::Disproved
        } else if all_ledger_months_in_stream && self.reducer.accounting_ok() {
            AccountingCheck::Verified
        } else {
            AccountingCheck::Unknown
        };
        StreamEnd {
            accounting,
            insights: self.reducer.finish(lead_topics),
            inconsistent_totals,
            ledger_fault: self.ledger_fault,
        }
    }

    /// Saved months are disjoint, so their buckets together never exceed the lifetime total.
    fn add_buckets(&mut self, buckets: &[u32; 4]) {
        for &b in buckets {
            self.bucket_sum = self.bucket_sum.saturating_add(u64::from(b));
        }
    }
}

/// Default legacy proof for a stream visiting `first..=last`.
pub(super) fn legacy_proof(ledger: &StatsLedger, first: u16, last: u16, reconciled_prior: bool) -> (CoverageProof, bool) {
    let all = ledger.oldest_month() != MONTH_NONE && ledger.oldest_month() >= first && ledger.newest_month() <= last;
    let proof = CoverageProof::LegacyLedger {
        lifetime_seconds: ledger.total_seconds(),
        reconciled_prior,
        all_ledger_months_in_stream: all,
    };
    (proof, all)
}
