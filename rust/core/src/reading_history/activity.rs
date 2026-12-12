// SPDX-License-Identifier: MIT
//! Single-pass 5-month + 6-day warm-up Activity query for Insights (`FINAL-STATS-UX-SPEC` §4).
//!
//! Reuses `RollingWindow` (`n = 7`) and `InsightsReducer` on the same month stream:
//! at most 6 months visited (at most 5 archive opens when the active month is included),
//! zero extra reads for insights, zero writes, zero heap allocations.
#![forbid(unsafe_code)]

use super::{
    AccountingCheck, ArchiveStatus, CivilDate, CoverageCounts,
    insights::{CoverageProof, InsightSelection, MonthInsights},
    query::{
        detect_ledger_rollback, first_positive_day_in_month, last_positive_day_in_month,
        load_verified_month_dyn,
    },
};
use crate::{
    reading_stats::{
        CrossInkHistory, FIRST_MONTH, MONTH_NONE, STREAK_SECONDS, StatsLedger, StatsMonth,
    },
    rolling_window::{RollingSpan, RollingWindow},
    stats_clock::days_in_month,
};

/// Maximum calendar days in any 5 consecutive months (`31+30+31+31+30 = 153`, padded to 155).
pub const ACTIVITY_MAX_DAYS: usize = 155;
/// Maximum visible months on the Activity chart (focal month + 4 preceding calendar months).
pub const ACTIVITY_MAX_MONTHS: usize = 5;

/// Per-day state on the Activity chart, preserving strict mathematical honesty between
/// measured zeros, warm-up days, capped days, missing archives, pre-start, and future slots.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ActivityDayKind {
    #[default]
    Future,
    PreStart,
    Missing,
    /// Trusted observation (including measured zero) while the 7-day rolling window is warming up.
    Warmup,
    /// Trusted observation with a full 7-day rolling mean (`mean_num_sec[i]` is valid, including 0).
    Plotted,
    /// Valid day capped at `u16::MAX` (65,535 s): keeps raw bar, breaks precise rolling mean.
    Capped,
    /// Unfinished current calendar day: keeps provisional raw bar, excluded from closed rolling mean.
    TodayProvisional,
}

impl ActivityDayKind {
    #[inline]
    pub const fn has_raw_observation(self) -> bool {
        matches!(self, Self::Warmup | Self::Plotted | Self::Capped | Self::TodayProvisional)
    }

    #[inline]
    pub const fn has_plotted_mean(self) -> bool {
        matches!(self, Self::Plotted)
    }
}

/// Metadata for one visible calendar month on the Activity x-axis.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ActivityMonthSpan {
    pub month: u16,
    pub start_idx: u8,
    pub day_count: u8,
    pub status: ArchiveStatus,
    pub pre_start: bool,
    pub missing_days: u8,
}

/// Complete read-only Activity payload returned by a single query pass.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HistoryActivity {
    pub focal_month: u16,
    pub month_count: u8,
    pub months: [ActivityMonthSpan; ACTIVITY_MAX_MONTHS],
    pub day_count: u8,
    pub kinds: [ActivityDayKind; ACTIVITY_MAX_DAYS],
    pub raw_seconds: [u16; ACTIVITY_MAX_DAYS],
    /// Exact 7-day sum in seconds (`0..=458_738`) whenever `kinds[i] == ActivityDayKind::Plotted`.
    pub mean_num_sec: [u32; ACTIVITY_MAX_DAYS],
    pub max_raw_seconds: u32,
    pub max_mean_num_sec: u32,
    pub plotted_means: u16,
    pub adjacent_mean_pairs: u16,
    pub focal_seconds: u32,
    pub focal_qual_days: u8,
    pub focal_covered_days: u8,
    pub focal_capped: bool,
    pub focal_in_progress: bool,
    pub has_any_raw: bool,
    pub clock_trusted: bool,
    pub future_activity_seen: bool,
    pub inconsistent_totals: bool,
    /// True if any in-ledger month in the stream (including warm-up) failed to load cleanly.
    pub ledger_fault_seen: bool,
    pub accounting: AccountingCheck,
    pub coverage: CoverageCounts,
    pub insights: InsightSelection,
}

impl Default for HistoryActivity {
    fn default() -> Self {
        Self {
            focal_month: MONTH_NONE,
            month_count: 0,
            months: [ActivityMonthSpan::default(); ACTIVITY_MAX_MONTHS],
            day_count: 0,
            kinds: [ActivityDayKind::Future; ACTIVITY_MAX_DAYS],
            raw_seconds: [0; ACTIVITY_MAX_DAYS],
            mean_num_sec: [0; ACTIVITY_MAX_DAYS],
            max_raw_seconds: 0,
            max_mean_num_sec: 0,
            plotted_means: 0,
            adjacent_mean_pairs: 0,
            focal_seconds: 0,
            focal_qual_days: 0,
            focal_covered_days: 0,
            focal_capped: false,
            focal_in_progress: false,
            has_any_raw: false,
            clock_trusted: false,
            future_activity_seen: false,
            inconsistent_totals: false,
            ledger_fault_seen: false,
            accounting: AccountingCheck::Unknown,
            coverage: CoverageCounts::default(),
            insights: InsightSelection::default(),
        }
    }
}

/// Query up to 5 visible calendar months ending at `focal_month` directly into `out`,
/// warming up `RollingWindow` with up to 6 preceding trusted calendar days and running
/// `MonthInsights` in the same pass without duplicating `HistoryActivity` on the stack.
pub fn query_history_activity_into(
    focal_month: u16,
    today: Option<CivilDate>,
    ledger: &StatsLedger,
    cross: Option<&CrossInkHistory>,
    proof_override: Option<CoverageProof>,
    reconciled_prior: bool,
    mut load: impl FnMut(u16, &mut StatsMonth) -> ArchiveStatus,
    out: &mut HistoryActivity,
) {
    query_history_activity_dyn(
        focal_month, today, ledger, cross, proof_override, reconciled_prior, &mut load, out,
    );
}

/// Convenience wrapper returning `HistoryActivity` by value (used by tests).
pub fn query_history_activity(
    focal_month: u16,
    today: Option<CivilDate>,
    ledger: &StatsLedger,
    cross: Option<&CrossInkHistory>,
    proof_override: Option<CoverageProof>,
    reconciled_prior: bool,
    mut load: impl FnMut(u16, &mut StatsMonth) -> ArchiveStatus,
) -> HistoryActivity {
    let mut out = HistoryActivity::default();
    query_history_activity_dyn(
        focal_month, today, ledger, cross, proof_override, reconciled_prior, &mut load, &mut out,
    );
    out
}

#[inline(never)]
fn first_pos_in_month(
    loaded: bool, month: u16, oldest: u16, interval_verified: bool,
    block: &StatsMonth, first_day: u16, len: usize,
) -> usize {
    if loaded && month == oldest && !interval_verified {
        first_positive_day_in_month(block).map_or(len, |d| usize::from(d.day() - first_day))
    } else {
        0
    }
}

#[inline(never)]
fn query_history_activity_dyn(
    focal_month: u16,
    today: Option<CivilDate>,
    ledger: &StatsLedger,
    cross: Option<&CrossInkHistory>,
    proof_override: Option<CoverageProof>,
    reconciled_prior: bool,
    load: &mut dyn FnMut(u16, &mut StatsMonth) -> ArchiveStatus,
    out: &mut HistoryActivity,
) {
    *out = HistoryActivity::default();
    out.focal_month = focal_month;
    out.clock_trusted = today.is_some();
    out.focal_in_progress = today.is_some_and(|t| t.month_key() == focal_month);
    out.future_activity_seen = detect_ledger_rollback(ledger, today, cross);
    let vis_start = focal_month.saturating_sub((ACTIVITY_MAX_MONTHS - 1) as u16).max(FIRST_MONTH);
    let warmup_month = (vis_start > FIRST_MONTH
        && ledger.oldest_month() != MONTH_NONE
        && vis_start - 1 >= ledger.oldest_month()
        && vis_start - 1 <= ledger.newest_month())
    .then_some(vis_start - 1);

    let first_visited = warmup_month.unwrap_or(vis_start);
    let all_ledger_months_in_stream = ledger.oldest_month() != MONTH_NONE
        && ledger.oldest_month() >= first_visited
        && ledger.newest_month() <= focal_month;
    let proof = proof_override.unwrap_or(CoverageProof::LegacyLedger {
        lifetime_seconds: ledger.total_seconds(),
        reconciled_prior,
        all_ledger_months_in_stream,
    });
    let interval_verified = matches!(proof, CoverageProof::IntervalVerified);

    let mut reducer = MonthInsights::new(focal_month, today, proof, ledger);
    reducer.note_future_activity(out.future_activity_seen);

    let mut window = RollingWindow::new(RollingSpan::Days7);
    let mut block = StatsMonth::default();
    let mut bucket_sum = 0u64;

    // 1. Optional warm-up: up to 6 preceding trusted calendar days before vis_start.
    if let Some(wm) = warmup_month {
        let status = load_verified_month_dyn(ledger, wm, load, &mut block);
        if let Some(first) = CivilDate::first_of_month(wm) {
            let len = days_in_month(wm);
            let loaded = status == ArchiveStatus::Loaded;
            if !loaded { out.ledger_fault_seen = true; }
            let first_pos = first_pos_in_month(
                loaded, wm, ledger.oldest_month(), interval_verified, &block, first.day(), len,
            );
            let _ = reducer.begin_month(wm, first.day(), len, true, false, loaded, first_pos > 0, &block.bucket_seconds);
            if loaded {
                for &b in &block.bucket_seconds {
                    bucket_sum = bucket_sum.saturating_add(u64::from(b));
                }
                let warm_from = len.saturating_sub(6);
                for day_idx in warm_from..len {
                    let day = first.day() + day_idx as u16;
                    if today.is_some_and(|t| day >= t.day()) {
                        if today.is_some_and(|t| day > t.day()) && block.day_seconds[day_idx] != 0 {
                            out.future_activity_seen = true;
                        }
                        break;
                    }
                    let sec = block.day_seconds[day_idx];
                    if day_idx < first_pos || sec == u16::MAX { window.push(None); }
                    else { window.push(Some(sec)); }
                }
            } else {
                window.reset();
            }
        }
    }

    // 2. Five (or fewer near 2026-01) visible calendar months ending at focal_month.
    let mut prev_plotted = false;
    for month in vis_start..=focal_month {
        let Some(first) = CivilDate::first_of_month(month) else { break; };
        let len = days_in_month(month);
        let m_slot = usize::from(out.month_count);
        if m_slot >= ACTIVITY_MAX_MONTHS { break; }
        let pre_start_month = ledger.oldest_month() == MONTH_NONE || month < ledger.oldest_month();
        let in_ledger = !pre_start_month && month <= ledger.newest_month();
        let status = if in_ledger {
            load_verified_month_dyn(ledger, month, load, &mut block)
        } else {
            block = StatsMonth::default();
            ArchiveStatus::Absent
        };
        let loaded = status == ArchiveStatus::Loaded;
        if in_ledger && !loaded { out.ledger_fault_seen = true; }
        if !pre_start_month && today.is_none_or(|t| first <= t) {
            out.coverage.record(month, status);
        }
        if loaded {
            for &b in &block.bucket_seconds {
                bucket_sum = bucket_sum.saturating_add(u64::from(b));
            }
        }
        let first_pos = first_pos_in_month(
            loaded, month, ledger.oldest_month(), interval_verified, &block, first.day(), len,
        );
        let feed_days = reducer.begin_month(
            month, first.day(), len, in_ledger, pre_start_month, loaded, first_pos > 0, &block.bucket_seconds,
        );
        // With no trusted clock, stop after the last observed activity in the newest month.
        let untrusted_end = if today.is_none() && loaded && month == ledger.newest_month() {
            last_positive_day_in_month(&block).map_or(0, |d| usize::from(d.day() - first.day()) + 1)
        } else { len };

        let start_idx = out.day_count;
        let mut missing_days = 0u8;
        for day_idx in 0..len {
            let idx = usize::from(out.day_count);
            if idx >= ACTIVITY_MAX_DAYS { break; }
            out.day_count += 1;
            let day = first.day() + day_idx as u16;
            if today.is_some_and(|t| day > t.day()) {
                if loaded && block.day_seconds[day_idx] != 0 { out.future_activity_seen = true; }
                out.kinds[idx] = ActivityDayKind::Future;
                prev_plotted = false;
                continue;
            }
            if pre_start_month || (loaded && day_idx < first_pos) {
                window.push(None);
                out.kinds[idx] = ActivityDayKind::PreStart;
                prev_plotted = false;
                continue;
            }
            if !loaded || day_idx >= untrusted_end {
                window.push(None);
                out.kinds[idx] = ActivityDayKind::Missing;
                missing_days = missing_days.saturating_add(1);
                prev_plotted = false;
                continue;
            }
            let sec = block.day_seconds[day_idx];
            if feed_days { reducer.record_day(day, sec); }
            out.raw_seconds[idx] = sec;
            out.max_raw_seconds = out.max_raw_seconds.max(u32::from(sec));
            if sec > 0 { out.has_any_raw = true; }
            if month == focal_month {
                out.focal_seconds = out.focal_seconds.saturating_add(u32::from(sec));
                out.focal_covered_days = out.focal_covered_days.saturating_add(1);
                if sec >= STREAK_SECONDS { out.focal_qual_days = out.focal_qual_days.saturating_add(1); }
                if sec == u16::MAX { out.focal_capped = true; }
            }
            if today.is_some_and(|t| day == t.day()) {
                window.push(None);
                out.kinds[idx] = ActivityDayKind::TodayProvisional;
                prev_plotted = false;
            } else if sec == u16::MAX {
                window.push(None);
                out.kinds[idx] = ActivityDayKind::Capped;
                prev_plotted = false;
            } else if let Some(avg) = window.push(Some(sec)) {
                let num = avg.numerator_seconds();
                out.kinds[idx] = ActivityDayKind::Plotted;
                out.mean_num_sec[idx] = num;
                out.max_mean_num_sec = out.max_mean_num_sec.max(num);
                out.plotted_means = out.plotted_means.saturating_add(1);
                if prev_plotted { out.adjacent_mean_pairs = out.adjacent_mean_pairs.saturating_add(1); }
                prev_plotted = true;
            } else {
                out.kinds[idx] = ActivityDayKind::Warmup;
                prev_plotted = false;
            }
        }
        if feed_days { reducer.end_month(first.day(), len, &block.bucket_seconds); }
        out.months[m_slot] = ActivityMonthSpan {
            month,
            start_idx,
            day_count: len as u8,
            status,
            pre_start: pre_start_month,
            missing_days,
        };
        out.month_count += 1;
    }

    out.inconsistent_totals = bucket_sum > u64::from(ledger.total_seconds());
    if out.future_activity_seen || out.inconsistent_totals {
        reducer.note_future_activity(true);
        // Conflicting records or clock rollback invalidate derived rolling averages.
        out.plotted_means = 0;
        out.adjacent_mean_pairs = 0;
        out.max_mean_num_sec = 0;
        for kind in &mut out.kinds[..usize::from(out.day_count)] {
            if *kind == ActivityDayKind::Plotted {
                *kind = ActivityDayKind::Warmup;
            }
        }
    }
    let mismatch = reducer.ledger_mismatch();
    out.accounting = if out.future_activity_seen
        || out.inconsistent_totals
        || out.ledger_fault_seen
        || out.coverage.has_errors()
        || mismatch
    {
        AccountingCheck::Disproved
    } else if all_ledger_months_in_stream && reducer.accounting_ok() {
        AccountingCheck::Verified
    } else {
        AccountingCheck::Unknown
    };
    out.insights = reducer.finish();
}
