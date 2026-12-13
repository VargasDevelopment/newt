// SPDX-License-Identifier: MIT
//! Deterministic, zero-allocation single-baseline Insights reducer (`FINAL-STATS-UX-SPEC` §5).
//!
//! `MonthInsights` runs lean Month-scope reduction on `Activity` (linking zero unused
//! Year/All-time rule code in Phase 2A). `InsightsReducer` extends it with Quarter/Year
//! accumulators for Year and All-time scopes (shared by Phase 2B/3A and unit tests).
#![forbid(unsafe_code)]

#[path = "insights_math.rs"]
pub(super) mod math;
#[path = "insights_rules.rs"]
mod rules;
#[path = "insights_year.rs"]
mod year;

pub use year::InsightsReducer;

use super::{
    ArchiveStatus, CivilDate,
    query::{
        detect_ledger_rollback, first_positive_day_in_month, has_future_day_in_month,
        month_is_consistent,
    },
};
use crate::{
    reading_stats::{FIRST_MONTH, MONTH_NONE, STREAK_SECONDS, StatsLedger, StatsMonth},
    stats_clock::days_in_month,
    stats_graph_data::stats_weekday,
};
use math::add_checked;

pub const TOPIC_VOLUME: u8 = 1 << 0;
pub const TOPIC_WEEKEND: u8 = 1 << 1;
pub const TOPIC_CLOCK: u8 = 1 << 2;
pub const TOPIC_FREQUENCY: u8 = 1 << 3;
pub const TOPIC_DURATION: u8 = 1 << 4;
pub const TOPIC_DAY_RECORD: u8 = 1 << 5;
/// Lead filter accepting every topic.
pub const TOPIC_ANY: u8 = u8::MAX;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InsightScope {
    Month { focal_month: u16 },
    Year { focal_year: u16 },
    AllTime,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CoverageProof {
    IntervalVerified,
    LegacyLedger {
        lifetime_seconds: u32,
        reconciled_prior: bool,
        all_ledger_months_in_stream: bool,
    },
}

/// Internal library-record observation codes in canonical tie-break priority order
/// (subsequence of `R1 R2 R3 S1 S4 S3 S2 T6 T2 T3 T5 T4 R4 M3 M4 M1 M2 T1 K1 K2`).
#[repr(u8)]
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum InsightCode {
    S1 = 0, S4 = 1, S3 = 2, S2 = 3, T6 = 4, T2 = 5, T3 = 6, T5 = 7,
    T4 = 8, R4 = 9, M1 = 10, M2 = 11, T1 = 12, K1 = 13, K2 = 14,
}

impl InsightCode {
    #[inline]
    pub const fn requires_save_time_caption(self) -> bool {
        matches!(self, Self::S1 | Self::T5)
    }

    /// `(topics, base_score = 20 + 10*S + 10*C)`.
    /// Every pair sharing a canonical metric already shares a topic bit, so topic disjointness
    /// enforces both topic and metric independence without a separate metric-key table.
    pub(super) const fn meta(self) -> (u8, u8) {
        const TABLE: [(u8, u8); 15] = [
            (TOPIC_CLOCK, 40),                       // S1
            (TOPIC_VOLUME, 40),                      // S4
            (TOPIC_FREQUENCY | TOPIC_DURATION, 40),  // S3
            (TOPIC_WEEKEND, 40),                     // S2
            (TOPIC_VOLUME, 40),                      // T6
            (TOPIC_VOLUME, 40),                      // T2
            (TOPIC_VOLUME, 40),                      // T3
            (TOPIC_CLOCK, 40),                       // T5
            (TOPIC_WEEKEND, 30),                     // T4 (C only)
            (TOPIC_DURATION | TOPIC_DAY_RECORD, 40), // R4
            (TOPIC_DAY_RECORD, 40),                  // M1
            (TOPIC_VOLUME, 40),                      // M2
            (TOPIC_VOLUME, 40),                      // T1
            (TOPIC_FREQUENCY, 30),                   // K1 (S only)
            (TOPIC_VOLUME, 30),                      // K2 (S only)
        ];
        TABLE[self as usize]
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum PeriodLabel {
    #[default]
    None,
    Month(u16),
    OpenMonth(u16, u8),
    Half(u16, u8),
    Year(u16),
    Quarter(u16, u8),
    AllTime,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct InsightCandidate {
    pub code: InsightCode,
    pub(crate) score: u8,
    pub start_day: u16,
    pub end_day: u16,
    pub flag: u8,
    pub aux: u8,
    pub val_a: u32,
    pub val_b: u32,
    pub label_a: PeriodLabel,
    pub label_b: PeriodLabel,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct InsightSelection {
    pub lead: Option<InsightCandidate>,
    pub support: Option<InsightCandidate>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct DayRange {
    pub(super) start: u16,
    pub(super) end: u16,
}

impl DayRange {
    #[inline]
    pub(super) const fn contains(self, day: u16) -> bool { day >= self.start && day <= self.end }
    #[inline]
    pub(super) const fn len(self) -> u16 { self.end - self.start + 1 }
    #[inline]
    pub(super) const fn overlaps(self, first: u16, last: u16) -> bool {
        self.start <= last && self.end >= first
    }
}

#[inline(never)]
fn month_range(month: u16, clamp_days: Option<u8>) -> Option<DayRange> {
    let first = CivilDate::first_of_month(month)?;
    let days = match clamp_days {
        Some(n) if n > 0 => u16::from(n),
        Some(_) => return None,
        None => days_in_month(month) as u16,
    };
    Some(DayRange { start: first.day(), end: first.day() + days - 1 })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct WindowStats {
    pub(super) covered_days: u16,
    pub(super) total_seconds: u32,
    pub(super) qual_days: u16,
    pub(super) qual_seconds: u32,
    pub(super) weekend_days: u16,
    pub(super) weekend_seconds: u32,
    pub(super) weekend_qual_days: u16,
    pub(super) weekday_qual_days: u16,
    pub(super) distinct_qual_weeks: u16,
    last_qual_week: i32,
    pub(super) distinct_wknd_weeks: u16,
    last_wknd_week: i32,
    pub(super) buckets: [u32; 4],
    pub(super) bucket_months: u8,
    pub(super) month_leader_votes: [u8; 4],
    pub(super) min_month_qual_days: u16,
    pub(super) months_seen: u8,
    pub(super) has_day_cap: bool,
    pub(super) has_bucket_cap: bool,
    pub(super) incomplete: bool,
}

impl Default for WindowStats {
    fn default() -> Self {
        Self {
            covered_days: 0, total_seconds: 0, qual_days: 0, qual_seconds: 0,
            weekend_days: 0, weekend_seconds: 0, weekend_qual_days: 0, weekday_qual_days: 0,
            distinct_qual_weeks: 0, last_qual_week: i32::MIN,
            distinct_wknd_weeks: 0, last_wknd_week: i32::MIN,
            buckets: [0; 4], bucket_months: 0, month_leader_votes: [0; 4],
            min_month_qual_days: u16::MAX, months_seen: 0,
            has_day_cap: false, has_bucket_cap: false, incomplete: false,
        }
    }
}

impl WindowStats {
    #[inline(never)]
    fn push_day(&mut self, day: u16, seconds: u16) {
        self.covered_days = self.covered_days.saturating_add(1);
        let sec = u32::from(seconds);
        add_checked(&mut self.total_seconds, sec, &mut self.has_day_cap);
        if seconds == u16::MAX { self.has_day_cap = true; }
        let wd = stats_weekday(day);
        let is_wknd = wd >= 5;
        if is_wknd {
            self.weekend_days = self.weekend_days.saturating_add(1);
            add_checked(&mut self.weekend_seconds, sec, &mut self.has_day_cap);
        }
        if seconds >= STREAK_SECONDS {
            self.qual_days = self.qual_days.saturating_add(1);
            add_checked(&mut self.qual_seconds, sec, &mut self.has_day_cap);
            let wk = i32::from(day) - i32::from(wd as u16);
            if wk != self.last_qual_week {
                self.distinct_qual_weeks = self.distinct_qual_weeks.saturating_add(1);
                self.last_qual_week = wk;
            }
            if is_wknd {
                self.weekend_qual_days = self.weekend_qual_days.saturating_add(1);
                if wk != self.last_wknd_week {
                    self.distinct_wknd_weeks = self.distinct_wknd_weeks.saturating_add(1);
                    self.last_wknd_week = wk;
                }
            } else {
                self.weekday_qual_days = self.weekday_qual_days.saturating_add(1);
            }
        }
    }

    #[inline(never)]
    fn push_whole_month(&mut self, buckets: &[u32; 4], month_qual: u16) {
        self.months_seen = self.months_seen.saturating_add(1);
        self.min_month_qual_days = self.min_month_qual_days.min(month_qual);
        self.bucket_months = self.bucket_months.saturating_add(1);
        let (mut max_v, mut max_i, mut tied) = (0u32, 0usize, false);
        for (i, &b) in buckets.iter().enumerate() {
            if b == u32::MAX { self.has_bucket_cap = true; }
            add_checked(&mut self.buckets[i], b, &mut self.has_bucket_cap);
            if b > max_v { max_v = b; max_i = i; tied = false; }
            else if b == max_v && b > 0 { tied = true; }
        }
        if max_v > 0 && !tied {
            self.month_leader_votes[max_i] = self.month_leader_votes[max_i].saturating_add(1);
        }
    }

    #[inline(never)]
    pub(super) fn base_supported(&self, multi_month: bool) -> bool {
        !self.incomplete && self.covered_days >= 14 && self.qual_days >= 8
            && self.distinct_qual_weeks >= 3 && self.total_seconds >= 3600
            && (!multi_month || (self.months_seen > 0 && self.min_month_qual_days >= 4))
    }

    #[inline]
    pub(super) fn bucket_sum(&self) -> Option<u32> {
        self.buckets[0].checked_add(self.buckets[1])?.checked_add(self.buckets[2])?.checked_add(self.buckets[3])
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct QuarterStats {
    pub(super) covered_days: u16,
    pub(super) qual_days: u16,
    pub(super) min_month_qual: u16,
    pub(super) months_seen: u8,
    pub(super) total_seconds: u32,
    pub(super) bucket_seconds: u32,
    pub(super) incomplete: bool,
    pub(super) has_day_cap: bool,
    pub(super) has_bucket_cap: bool,
}

impl QuarterStats {
    pub(super) fn supported(&self) -> bool {
        !self.incomplete && self.months_seen == 3 && self.covered_days >= 14
            && self.qual_days >= 12 && self.min_month_qual >= 4 && self.total_seconds >= 3600
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct BaselinePlan {
    pub(super) scope: InsightScope,
    pub(super) a_range: Option<DayRange>,
    pub(super) b_range: Option<DayRange>,
    pub(super) p_range: Option<DayRange>,
    pub(super) label_a: PeriodLabel,
    pub(super) label_b: PeriodLabel,
    pub(super) label_p: PeriodLabel,
    pub(super) whole_months: bool,
    pub(super) closed_p: bool,
    pub(super) full_year: bool,
    pub(super) single_month_p: bool,
    pub(super) multi_month_ab: bool,
    pub(super) focal_year: u16,
    pub(super) a_year: u16,
    pub(super) b_year: u16,
    pub(super) k1_start: u16,
    pub(super) k1_end: u16,
    pub(super) k1_possible: bool,
}

impl BaselinePlan {
    fn empty(scope: InsightScope) -> Self {
        Self {
            scope, a_range: None, b_range: None, p_range: None,
            label_a: PeriodLabel::None, label_b: PeriodLabel::None, label_p: PeriodLabel::None,
            whole_months: false, closed_p: false, full_year: false, single_month_p: false,
            multi_month_ab: false, focal_year: 0, a_year: 0, b_year: 0,
            k1_start: 0, k1_end: 0, k1_possible: false,
        }
    }

    fn attach_k1(&mut self) {
        if let Some(p) = self.p_range {
            let wd = stats_weekday(p.end) as u16;
            let delta = if wd == 6 { 0 } else { wd + 1 };
            if p.end >= p.start + delta + 27 {
                self.k1_end = p.end - delta;
                self.k1_start = self.k1_end - 27;
                self.k1_possible = true;
            }
        }
    }

    #[inline(never)]
    pub(super) fn lock_month(focal_month: u16, today: Option<CivilDate>) -> Self {
        let mut plan = Self::empty(InsightScope::Month { focal_month });
        let Some(today) = today else { return plan; };
        let today_month = today.month_key();
        if focal_month > today_month { return plan; }
        let open = focal_month == today_month;
        let clamp = if open {
            let completed = today.ymd().2.saturating_sub(1);
            let n = if focal_month > FIRST_MONTH {
                completed.min(days_in_month(focal_month - 1) as u8)
            } else { completed };
            if n < 14 { return plan; }
            Some(n)
        } else { None };
        let Some(br) = month_range(focal_month, clamp) else { return plan; };
        plan.b_range = Some(br);
        plan.p_range = Some(br);
        plan.label_b = clamp.map_or(PeriodLabel::Month(focal_month), |n| PeriodLabel::OpenMonth(focal_month, n));
        plan.label_p = plan.label_b;
        plan.closed_p = !open;
        plan.single_month_p = !open;
        if focal_month > FIRST_MONTH && let Some(ar) = month_range(focal_month - 1, clamp) {
            plan.a_range = Some(ar);
            plan.label_a = clamp.map_or(PeriodLabel::Month(focal_month - 1), |n| PeriodLabel::OpenMonth(focal_month - 1, n));
            plan.whole_months = !open;
        }
        plan.attach_k1();
        plan
    }
}

/// Core single-pass reducer state for Month scope (zero Year/All-time overhead in Phase 2A).
pub struct MonthInsights {
    pub(super) plan: BaselinePlan,
    today: Option<CivilDate>,
    proof: CoverageProof,
    pub(super) a: WindowStats,
    pub(super) b: WindowStats,
    pub(super) p: WindowStats,
    pub(super) month_qual_secs: [u16; 31],
    pub(super) month_qual_len: u8,
    pub(super) max1_sec: u32,
    pub(super) max1_day: u16,
    pub(super) max1_tied: bool,
    pub(super) max2_sec: u32,
    pub(super) k1_week_qual: [u8; 4],
    pub(super) k1_covered_days: u8,
    pub(super) p_partial_initial: bool,
    pub(super) p_gap_seen: bool,
    stream_bucket_total: u64,
    stream_ledger_fault: bool,
    stream_ledger_months_seen: u16,
    expected_ledger_months: u16,
    future_activity_seen: bool,
    last_fed_month: u16,
    cur_aq: u16,
    cur_bq: u16,
    cur_pq: u16,
}

impl MonthInsights {
    #[inline(never)]
    pub(super) fn with_plan(plan: BaselinePlan, today: Option<CivilDate>, proof: CoverageProof, ledger: &StatsLedger) -> Self {
        let expected_ledger_months = if ledger.oldest_month() != MONTH_NONE
            && ledger.newest_month() >= ledger.oldest_month()
        {
            ledger.newest_month() - ledger.oldest_month() + 1
        } else { 0 };
        let future_activity_seen = detect_ledger_rollback(ledger, today, None);
        Self {
            plan, today, proof,
            a: WindowStats::default(), b: WindowStats::default(), p: WindowStats::default(),
            month_qual_secs: [0; 31], month_qual_len: 0,
            max1_sec: 0, max1_day: 0, max1_tied: false, max2_sec: 0,
            k1_week_qual: [0; 4], k1_covered_days: 0,
            p_partial_initial: false, p_gap_seen: false,
            stream_bucket_total: 0, stream_ledger_fault: false,
            stream_ledger_months_seen: 0, expected_ledger_months,
            future_activity_seen, last_fed_month: MONTH_NONE,
            cur_aq: 0, cur_bq: 0, cur_pq: 0,
        }
    }

    pub fn note_future_activity(&mut self, seen: bool) { self.future_activity_seen |= seen; }

    /// Begin one month from an already-looping caller (`query_history_activity`): avoids duplicate loops.
    /// Returns `true` if days of this month should be fed via `record_day`, followed by `end_month`.
    #[inline(never)]
    pub(super) fn begin_month(
        &mut self, month: u16, first_day: u16, len: usize, in_ledger: bool,
        pre_start: bool, loaded: bool, partial_initial: bool, buckets: &[u32; 4],
    ) -> bool {
        if self.last_fed_month != MONTH_NONE && month <= self.last_fed_month { return false; }
        self.last_fed_month = month;
        if in_ledger {
            self.stream_ledger_months_seen = self.stream_ledger_months_seen.saturating_add(1);
            if loaded {
                for &b in buckets { self.stream_bucket_total = self.stream_bucket_total.saturating_add(u64::from(b)); }
            } else {
                self.stream_ledger_fault = true;
            }
        }
        if partial_initial { self.p_partial_initial = true; }
        let last_day = first_day + (len as u16) - 1;
        let in_a = self.plan.a_range.is_some_and(|r| r.overlaps(first_day, last_day));
        let in_b = self.plan.b_range.is_some_and(|r| r.overlaps(first_day, last_day));
        let in_p = self.plan.p_range.is_some_and(|r| r.overlaps(first_day, last_day));
        if pre_start || !loaded || partial_initial {
            if in_a { self.a.incomplete = true; }
            if in_b { self.b.incomplete = true; }
            if in_p && (!pre_start || self.plan.scope != InsightScope::AllTime) {
                self.p.incomplete = true;
                if !pre_start { self.p_gap_seen = true; }
            }
            return false;
        }
        self.cur_aq = 0; self.cur_bq = 0; self.cur_pq = 0;
        in_a || in_b || in_p
    }

    #[inline(never)]
    pub(super) fn record_day(&mut self, day: u16, sec: u16) {
        let qual = sec >= STREAK_SECONDS;
        if self.plan.a_range.is_some_and(|r| r.contains(day)) {
            self.a.push_day(day, sec);
            self.cur_aq += u16::from(qual);
        }
        if self.plan.b_range.is_some_and(|r| r.contains(day)) {
            self.b.push_day(day, sec);
            self.cur_bq += u16::from(qual);
        }
        if self.plan.p_range.is_some_and(|r| r.contains(day)) {
            self.p.push_day(day, sec);
            self.cur_pq += u16::from(qual);
            if qual {
                if self.plan.single_month_p && usize::from(self.month_qual_len) < 31 {
                    self.month_qual_secs[usize::from(self.month_qual_len)] = sec;
                    self.month_qual_len += 1;
                }
                let s32 = u32::from(sec);
                if s32 > self.max1_sec {
                    self.max2_sec = self.max1_sec; self.max1_sec = s32;
                    self.max1_day = day; self.max1_tied = false;
                } else if s32 == self.max1_sec {
                    self.max1_tied = true;
                } else if s32 > self.max2_sec {
                    self.max2_sec = s32;
                }
            }
            if self.plan.k1_possible && day >= self.plan.k1_start && day <= self.plan.k1_end {
                let wi = usize::from((day - self.plan.k1_start) / 7);
                self.k1_covered_days = self.k1_covered_days.saturating_add(1);
                if qual && wi < 4 { self.k1_week_qual[wi] = self.k1_week_qual[wi].saturating_add(1); }
            }
        }
    }

    #[inline(never)]
    pub(super) fn end_month(&mut self, first_day: u16, len: usize, buckets: &[u32; 4]) {
        let last_day = first_day + (len as u16) - 1;
        if self.plan.whole_months {
            if self.plan.a_range.is_some_and(|r| r.overlaps(first_day, last_day)) {
                self.a.push_whole_month(buckets, self.cur_aq);
            }
            if self.plan.b_range.is_some_and(|r| r.overlaps(first_day, last_day)) {
                self.b.push_whole_month(buckets, self.cur_bq);
            }
        }
        if self.plan.closed_p && self.plan.p_range.is_some_and(|r| r.overlaps(first_day, last_day)) {
            self.p.push_whole_month(buckets, self.cur_pq);
        }
    }

    /// Standalone month feed wrapper used by `InsightsReducer` (not linked by `Activity`).
    pub fn feed_month(&mut self, ledger: &StatsLedger, month: u16, status: ArchiveStatus, block: &StatsMonth) -> bool {
        let Some(first) = CivilDate::first_of_month(month) else { return false; };
        let len = days_in_month(month);
        if status == ArchiveStatus::Loaded && self.today.is_some_and(|t| {
            (month > t.month_key() && block.day_seconds[..len].iter().any(|&s| s != 0))
                || (month == t.month_key() && has_future_day_in_month(block, t))
        }) {
            self.future_activity_seen = true;
        }
        let pre_start = ledger.oldest_month() == MONTH_NONE || month < ledger.oldest_month();
        let in_ledger = !pre_start && month <= ledger.newest_month();
        let active_matches =
            month != ledger.month().month || block == ledger.month();
        let loaded = status == ArchiveStatus::Loaded
            && in_ledger
            && active_matches
            && block.month == month
            && month_is_consistent(block);
        let partial_initial = loaded && month == ledger.oldest_month()
            && !matches!(self.proof, CoverageProof::IntervalVerified)
            && first_positive_day_in_month(block).is_none_or(|d| d.day() > first.day());
        if !self.begin_month(month, first.day(), len, in_ledger, pre_start, loaded, partial_initial, &block.bucket_seconds) {
            return false;
        }
        for i in 0..len {
            let day = first.day() + i as u16;
            if self.today.is_some_and(|t| day > t.day()) { break; }
            self.record_day(day, block.day_seconds[i]);
        }
        self.end_month(first.day(), len, &block.bucket_seconds);
        true
    }

    pub fn ledger_mismatch(&self) -> bool {
        match self.proof {
            CoverageProof::IntervalVerified => false,
            CoverageProof::LegacyLedger { lifetime_seconds, all_ledger_months_in_stream, .. } => {
                if self.stream_bucket_total > u64::from(lifetime_seconds) {
                    return true;
                }
                all_ledger_months_in_stream
                    && !self.stream_ledger_fault
                    && self.stream_ledger_months_seen == self.expected_ledger_months
                    && self.stream_bucket_total != u64::from(lifetime_seconds)
            }
        }
    }

    pub fn accounting_ok(&self) -> bool {
        if self.today.is_none() || self.future_activity_seen { return false; }
        match self.proof {
            CoverageProof::IntervalVerified => true,
            CoverageProof::LegacyLedger { lifetime_seconds, reconciled_prior, all_ledger_months_in_stream } => {
                if self.stream_bucket_total > u64::from(lifetime_seconds) || self.stream_ledger_fault {
                    return false;
                }
                if all_ledger_months_in_stream {
                    self.stream_ledger_months_seen == self.expected_ledger_months
                        && self.stream_bucket_total == u64::from(lifetime_seconds)
                } else {
                    reconciled_prior
                }
            }
        }
    }

    fn close_expected_days(&mut self) {
        if let Some(r) = self.plan.a_range && self.a.covered_days != r.len() { self.a.incomplete = true; }
        if let Some(r) = self.plan.b_range && self.b.covered_days != r.len() { self.b.incomplete = true; }
        if let Some(r) = self.plan.p_range && self.p.covered_days != r.len() { self.p.incomplete = true; }
    }

    /// Select the lead only from `lead_topics` so each view's statement stays on its chart.
    #[inline(never)]
    pub fn finish(&mut self, lead_topics: u8) -> InsightSelection {
        if !self.accounting_ok() { return InsightSelection::default(); }
        self.close_expected_days();
        let mut buf = [InsightCandidate::EMPTY; 9];
        let mut list = CandList::new(&mut buf);
        rules::evaluate_month(self, &mut list);
        list.select(lead_topics)
    }
}

impl InsightCandidate {
    pub(super) const EMPTY: Self = Self {
        code: InsightCode::K2, score: 0, start_day: 0, end_day: 0,
        flag: 0, aux: 0, val_a: 0, val_b: 0,
        label_a: PeriodLabel::None, label_b: PeriodLabel::None,
    };
}

/// Borrowed fixed-capacity candidate buffer (`9` for Month, `15` for full Year/All-time).
pub(super) struct CandList<'a> {
    items: &'a mut [InsightCandidate],
    len: usize,
}

impl<'a> CandList<'a> {
    pub(super) fn new(items: &'a mut [InsightCandidate]) -> Self {
        Self { items, len: 0 }
    }

    #[inline(never)]
    pub(super) fn push(&mut self, cand: InsightCandidate) {
        if let Some(slot) = self.items.get_mut(self.len) {
            *slot = cand;
            self.len += 1;
        }
    }

    /// Push a paired A/B candidate deriving base score, labels, and bounds from `r.plan`.
    #[inline(never)]
    pub(super) fn push_ab(
        &mut self, r: &MonthInsights, code: InsightCode, band: u8,
        flag: u8, aux: u8, val_a: u32, val_b: u32,
    ) {
        let (Some(a), Some(b)) = (r.plan.a_range, r.plan.b_range) else { return; };
        let (_, base) = code.meta();
        let p5 = if r.a.qual_days >= 16 && r.b.qual_days >= 16 { 5 } else { 0 };
        self.push(InsightCandidate {
            code, score: base + band + p5, start_day: a.start, end_day: b.end,
            flag, aux, val_a, val_b, label_a: r.plan.label_a, label_b: r.plan.label_b,
        });
    }

    /// Push a focal P candidate deriving base score, label, and bounds from `r.plan`.
    #[inline(never)]
    pub(super) fn push_p(
        &mut self, r: &MonthInsights, code: InsightCode, band: u8, p5_ok: bool,
        flag: u8, aux: u8, val_a: u32, val_b: u32,
    ) {
        let Some(p) = r.plan.p_range else { return; };
        let (_, base) = code.meta();
        self.push(InsightCandidate {
            code, score: base + band + if p5_ok { 5 } else { 0 }, start_day: p.start, end_day: p.end,
            flag, aux, val_a, val_b, label_a: r.plan.label_p, label_b: PeriodLabel::None,
        });
    }

    #[inline(never)]
    pub(super) fn select(&self, lead_topics: u8) -> InsightSelection {
        select_from(&self.items[..self.len], lead_topics)
    }
}

#[inline(never)]
fn best_idx(slice: &[InsightCandidate], include_topics: u8, exclude_topics: u8, min_score: u8) -> Option<usize> {
    let mut best: Option<(usize, &InsightCandidate)> = None;
    for (i, c) in slice.iter().enumerate() {
        let (ct, _) = c.code.meta();
        if c.score >= min_score
            && (ct & include_topics) != 0
            && (ct & exclude_topics) == 0
            && best.is_none_or(|(_, cur)| candidate_before(c, cur))
        {
            best = Some((i, c));
        }
    }
    best.map(|(i, _)| i)
}

#[inline(never)]
fn select_from(slice: &[InsightCandidate], lead_filter: u8) -> InsightSelection {
    let Some(li) = best_idx(slice, lead_filter, 0, 0) else { return InsightSelection::default(); };
    let lead = slice[li];
    let (lead_topics, _) = lead.code.meta();
    let support = best_idx(slice, TOPIC_ANY, lead_topics, 55).map(|i| slice[i]);
    InsightSelection { lead: Some(lead), support }
}

fn candidate_before(a: &InsightCandidate, b: &InsightCandidate) -> bool {
    if a.score != b.score { return a.score > b.score; }
    if a.code != b.code { return a.code < b.code; }
    if a.end_day != b.end_day { return a.end_day > b.end_day; }
    a.start_day < b.start_day
}
