// SPDX-License-Identifier: MIT
//! Insights · Habits: one month's time-of-save groups and weekday totals (`FINAL-STATS-UX-SPEC` §4).
//!
//! Reads the focal month and its predecessor for the single-baseline reducer, nothing else.
//! The ring and the weekday bars are two separate distributions; they are never joined.
#![forbid(unsafe_code)]

use super::{
    AccountingCheck, ArchiveStatus, CivilDate, InsightSelection,
    insights::{BaselinePlan, TOPIC_CLOCK, TOPIC_WEEKEND},
    stream::{MonthStream, legacy_proof},
};
use crate::{
    reading_stats::{CrossInkHistory, FIRST_MONTH, MONTH_NONE, STREAK_SECONDS, StatsLedger, StatsMonth},
    stats_clock::days_in_month,
    stats_graph_data::stats_weekday,
};

/// One full ring turn in the same 1/65,536 units `ui-canvas` wedges use.
pub const RING_TURN: u32 = 65_536;

/// Read-only Habits payload for one focal month.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HistoryHabits {
    pub month: u16,
    pub status: ArchiveStatus,
    /// The month lies between the first and last saved months, so an absent archive is a gap.
    pub in_records: bool,
    /// Morning, Afternoon, Evening and Night seconds by local hour of save.
    pub buckets: [u32; 4],
    /// Monday..Sunday sums of trusted daily seconds in the month.
    pub weekday_seconds: [u32; 7],
    /// Trusted days per weekday; a weekday with none has no value, not a zero.
    pub weekday_days: [u8; 7],
    pub covered_days: u8,
    /// Trusted days with at least `STREAK_SECONDS` read.
    pub qual_days: u8,
    /// First trusted date when records begin inside this month, else `None`.
    pub records_start: Option<CivilDate>,
    /// Bit `i` set when a trusted day on weekday `i` hit the recording limit, so that
    /// weekday's total is only a lower bound.
    pub capped_weekdays: u8,
    pub in_progress: bool,
    pub clock_trusted: bool,
    pub future_activity_seen: bool,
    pub inconsistent_totals: bool,
    pub accounting: AccountingCheck,
    pub insights: InsightSelection,
}

impl Default for HistoryHabits {
    fn default() -> Self {
        Self {
            month: MONTH_NONE,
            status: ArchiveStatus::Absent,
            in_records: false,
            buckets: [0; 4],
            weekday_seconds: [0; 7],
            weekday_days: [0; 7],
            covered_days: 0,
            qual_days: 0,
            records_start: None,
            capped_weekdays: 0,
            in_progress: false,
            clock_trusted: false,
            future_activity_seen: false,
            inconsistent_totals: false,
            accounting: AccountingCheck::Unknown,
            insights: InsightSelection::default(),
        }
    }
}

impl HistoryHabits {
    /// Cumulative ring boundaries, or `None` when there is no attributed time to divide.
    /// A rollback withholds the ring (month buckets cannot separate time saved after today),
    /// and so do conflicting totals.
    pub fn ring(&self) -> Option<[u32; 5]> {
        let usable = self.status == ArchiveStatus::Loaded && !self.future_activity_seen && !self.inconsistent_totals;
        if usable { ring_turns(&self.buckets) } else { None }
    }

    /// Whether the month may name a leading group or weekday: never on sparse dates or
    /// unclear coverage (`FINAL-STATS-UX-SPEC` §3). Only a closed month under a trusted clock
    /// with every day observed, consistent totals, and the scoring rules' 16-qualifying-date bar.
    pub fn leader_supported(&self) -> bool {
        self.clock_trusted
            && !self.in_progress
            && !self.future_activity_seen
            && !self.inconsistent_totals
            && usize::from(self.covered_days) == days_in_month(self.month)
            && self.qual_days >= 16
    }
}

/// Quantize cumulative bucket boundaries to 1/65,536 turn so slices share exact edges and
/// tiny groups keep their numbers without a minimum angle. Unknown time is never an input.
pub fn ring_turns(buckets: &[u32; 4]) -> Option<[u32; 5]> {
    let total: u64 = buckets.iter().map(|&b| u64::from(b)).sum();
    if total == 0 {
        return None;
    }
    let mut turns = [0; 5];
    let mut running = 0u64;
    for (i, &b) in buckets.iter().enumerate() {
        running += u64::from(b);
        // Round half up: (2 * running * FULL + total) / (2 * total), at most 2^51.
        turns[i + 1] = ((2 * running * u64::from(RING_TURN) + total) / (2 * total)) as u32;
    }
    Some(turns)
}

/// Query Habits for `focal_month` directly into `out`. At most two archive opens.
#[inline(never)]
pub fn query_history_habits_into(
    focal_month: u16,
    today: Option<CivilDate>,
    ledger: &StatsLedger,
    cross: Option<&CrossInkHistory>,
    reconciled_prior: bool,
    load: &mut dyn FnMut(u16, &mut StatsMonth) -> ArchiveStatus,
    out: &mut HistoryHabits,
) {
    *out = HistoryHabits::default();
    out.month = focal_month;
    out.clock_trusted = today.is_some();
    out.in_progress = today.is_some_and(|t| t.month_key() == focal_month);
    let prior = focal_month.checked_sub(1).filter(|&m| m >= FIRST_MONTH);
    let (proof, all_in_stream) = legacy_proof(ledger, prior.unwrap_or(focal_month), focal_month, reconciled_prior);
    let plan = BaselinePlan::lock_month(focal_month, today);
    let mut stream = MonthStream::new(ledger, today, cross, proof, plan);
    let mut block = StatsMonth::default();
    if let Some(month) = prior {
        let _ = stream.visit(month, false, load, &mut block);
    }
    if let Some(focal) = stream.visit(focal_month, true, load, &mut block) {
        out.status = focal.status;
        out.in_records = !focal.pre_start && focal_month <= ledger.newest_month();
        if focal.status == ArchiveStatus::Loaded {
            out.buckets = block.bucket_seconds;
        }
        if focal.trusted.start > 0 && !focal.trusted.is_empty() {
            out.records_start = CivilDate::from_day(focal.first_day + focal.trusted.start as u16);
        }
        for idx in focal.trusted {
            let sec = block.day_seconds[idx];
            let weekday = usize::from(stats_weekday(focal.first_day + idx as u16));
            out.weekday_seconds[weekday] = out.weekday_seconds[weekday].saturating_add(u32::from(sec));
            out.weekday_days[weekday] += 1;
            out.covered_days += 1;
            out.qual_days += u8::from(sec >= STREAK_SECONDS);
            if sec == u16::MAX {
                out.capped_weekdays |= 1 << weekday;
            }
        }
    }
    out.future_activity_seen = stream.future_activity_seen;
    let end = stream.finish(all_in_stream, TOPIC_CLOCK | TOPIC_WEEKEND);
    out.inconsistent_totals = end.inconsistent_totals;
    out.accounting = end.accounting;
    out.insights = end.insights;
}
