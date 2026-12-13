// SPDX-License-Identifier: MIT
//! Year and All-time single-baseline Insights reducer (`FINAL-STATS-UX-SPEC` §5).
//!
//! Extends `MonthInsights` with quarterly and monthly accumulators for Year and
//! All-time scopes (reused by Phase 2B Compare and Phase 3A Retrospectives).
#![forbid(unsafe_code)]

use super::{
    ArchiveStatus, BaselinePlan, CandList, CivilDate, CoverageProof, DayRange, InsightCandidate,
    InsightScope, InsightSelection, MonthInsights, PeriodLabel, QuarterStats, math::add_checked,
    month_range, rules,
};
use crate::{
    reading_stats::{MONTH_NONE, StatsLedger, StatsMonth},
    stats_clock::days_in_month,
};

impl BaselinePlan {
    // Firmware callers know the scope, so unused history-wide work can drop out.
    #[inline(always)]
    pub(in crate::reading_history) fn lock_full(
        scope: InsightScope,
        today: Option<CivilDate>,
        oldest_month: u16,
    ) -> Self {
        if let InsightScope::Month { focal_month } = scope {
            return Self::lock_month(focal_month, today);
        }
        let mut plan = Self::empty(scope);
        let Some(today) = today else { return plan; };
        let (ty, tm, _) = today.ymd();
        match scope {
            InsightScope::Month { .. } => {}
            InsightScope::Year { focal_year } => {
                if focal_year > ty || !(2026..=2099).contains(&focal_year) {
                    return plan;
                }
                plan.focal_year = focal_year;
                let jan = focal_year * 12;
                if focal_year < ty {
                    if let (Some(a), Some(b)) = (
                        span_months(jan, jan + 5),
                        span_months(jan + 6, jan + 11),
                    ) {
                        plan.a_range = Some(a);
                        plan.b_range = Some(b);
                        plan.p_range = Some(DayRange { start: a.start, end: b.end });
                        plan.label_a = PeriodLabel::Half(focal_year, 0);
                        plan.label_b = PeriodLabel::Half(focal_year, 1);
                        plan.label_p = PeriodLabel::Year(focal_year);
                        plan.whole_months = true;
                        plan.closed_p = true;
                        plan.full_year = true;
                        plan.multi_month_ab = true;
                    }
                } else if tm >= 3 {
                    return Self::lock_month(jan + u16::from(tm - 2), Some(today));
                }
            }
            InsightScope::AllTime => {
                if ty >= 2027 {
                    plan.b_year = ty - 1;
                }
                if ty >= 2028 {
                    let (ya, yb) = (ty - 2, ty - 1);
                    plan.a_year = ya;
                    if let (Some(a), Some(b)) =
                        (span_months(ya * 12, ya * 12 + 11), span_months(yb * 12, yb * 12 + 11))
                    {
                        plan.a_range = Some(a);
                        plan.b_range = Some(b);
                        plan.label_a = PeriodLabel::Year(ya);
                        plan.label_b = PeriodLabel::Year(yb);
                        plan.whole_months = true;
                        plan.multi_month_ab = true;
                    }
                }
                let tm_key = today.month_key();
                if oldest_month != MONTH_NONE
                    && oldest_month < tm_key
                    && let Some(p) = span_months(oldest_month, tm_key - 1)
                {
                    plan.p_range = Some(p);
                    plan.label_p = PeriodLabel::AllTime;
                    plan.closed_p = true;
                }
            }
        }
        plan.attach_k1();
        plan
    }
}

pub(super) fn span_months(first: u16, last: u16) -> Option<DayRange> {
    let s = month_range(first, None)?;
    let e = month_range(last, None)?;
    Some(DayRange { start: s.start, end: e.end })
}

impl QuarterStats {
    fn push_month(&mut self, days: u16, mq: u16, mtot: u32, mbuck: u32, dcap: bool, bcap: bool) {
        self.covered_days = self.covered_days.saturating_add(days);
        self.qual_days = self.qual_days.saturating_add(mq);
        self.min_month_qual = self.min_month_qual.min(mq);
        self.months_seen = self.months_seen.saturating_add(1);
        add_checked(&mut self.total_seconds, mtot, &mut self.has_day_cap);
        add_checked(&mut self.bucket_seconds, mbuck, &mut self.has_bucket_cap);
        self.has_day_cap |= dcap;
        self.has_bucket_cap |= bcap;
    }
}

/// Full library-record reducer supporting Month, Year, and All-time scopes (all 15 rules).
pub struct InsightsReducer {
    pub(super) base: MonthInsights,
    pub(super) quarters_b: [QuarterStats; 4],
    pub(super) quarters_a: [QuarterStats; 4],
    pub(super) year_months: [u32; 12],
    pub(super) year_month_qual: [u8; 12],
    pub(super) year_month_ok: u16,
    pub(super) year_month_bucket_cap: bool,
}

impl InsightsReducer {
    pub fn new(
        scope: InsightScope,
        today: Option<CivilDate>,
        proof: CoverageProof,
        ledger: &StatsLedger,
    ) -> Self {
        let mut quarters_a = [QuarterStats::default(); 4];
        let mut quarters_b = [QuarterStats::default(); 4];
        for q in 0..4 {
            quarters_a[q].min_month_qual = u16::MAX;
            quarters_b[q].min_month_qual = u16::MAX;
        }
        Self {
            base: MonthInsights::with_plan(
                BaselinePlan::lock_full(scope, today, ledger.oldest_month()),
                today,
                proof,
                ledger,
            ),
            quarters_b,
            quarters_a,
            year_months: [0; 12],
            year_month_qual: [0; 12],
            year_month_ok: 0,
            year_month_bucket_cap: false,
        }
    }

    pub fn feed_month(
        &mut self,
        ledger: &StatsLedger,
        month: u16,
        status: ArchiveStatus,
        block: &StatsMonth,
    ) {
        let year = month / 12;
        let m_idx = usize::from(month % 12);
        let q_idx = m_idx / 3;
        let plan = self.base.plan;
        let track_qb = (plan.full_year && year == plan.focal_year)
            || (plan.scope == InsightScope::AllTime && plan.b_year != 0 && year == plan.b_year);
        let track_qa =
            plan.scope == InsightScope::AllTime && plan.a_year != 0 && year == plan.a_year;
        let valid = self.base.feed_month(ledger, month, status, block);
        if !valid {
            if track_qb {
                self.quarters_b[q_idx].incomplete = true;
            }
            if track_qa {
                self.quarters_a[q_idx].incomplete = true;
            }
            return;
        }
        let len = days_in_month(month);
        let (mut mtot, mut mbuck, mut dcap, mut bcap) = (0u32, 0u32, false, false);
        for &s in &block.day_seconds[..len] {
            if s == u16::MAX {
                dcap = true;
            }
            add_checked(&mut mtot, u32::from(s), &mut dcap);
        }
        for &b in &block.bucket_seconds {
            if b == u32::MAX {
                bcap = true;
            }
            add_checked(&mut mbuck, b, &mut bcap);
        }
        if track_qb {
            let mq = if plan.scope == InsightScope::AllTime && plan.b_range.is_some() {
                self.base.cur_bq
            } else {
                self.base.cur_pq
            };
            self.quarters_b[q_idx].push_month(len as u16, mq, mtot, mbuck, dcap, bcap);
            self.year_months[m_idx] = mbuck;
            self.year_month_qual[m_idx] = mq.min(255) as u8;
            self.year_month_ok |= 1u16 << m_idx;
            self.year_month_bucket_cap |= bcap;
        }
        if track_qa {
            self.quarters_a[q_idx].push_month(
                len as u16,
                self.base.cur_aq,
                mtot,
                mbuck,
                dcap,
                bcap,
            );
        }
    }

    pub fn finish(&mut self, lead_topics: u8) -> InsightSelection {
        if !self.base.accounting_ok() {
            return InsightSelection::default();
        }
        self.base.close_expected_days();
        let mut buf = [InsightCandidate::EMPTY; 15];
        let mut list = CandList::new(&mut buf);
        rules::evaluate_month(&mut self.base, &mut list);
        rules::evaluate_year(self, &mut list);
        list.select(lead_topics)
    }
}
