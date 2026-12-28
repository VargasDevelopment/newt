// SPDX-License-Identifier: MIT
//! Coverage-before-substitution All time and Time of day queries for Reading history.
#![forbid(unsafe_code)]

use super::{
    days_in_month,ArchiveStatus, CivilDate, CoverageCounts, HistoryCalendar};
use crate::{
    reading_stats::{
        CROSS_INK_HISTORY_DAYS, CrossInkHistory, DAY_UNSET, FIRST_DAY, ImportOrigin, MONTH_NONE, STREAK_SECONDS,
        StatsLedger, StatsMonth, StatsSummary,
    },
    stats_clock::StatsClock,
    stats_graph_data::{StatsPeriodsGraph, stats_unknown_seconds},
};

pub enum HistoryOverview {
    AllTime(HistorySummary),
    Year(HistoryCalendar),
}

/// Single-pass All time summary with explicit coverage and source verification.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct HistorySummary {
    #[cfg(feature = "hub")]
    pub synced: bool,
    /// Every count includes the other Newts, not only time and page turns.
    #[cfg(feature = "hub")]
    pub all_readers: bool,
    #[cfg(feature = "hub")]
    pub imported_pages: u32,
    pub summary: StatsSummary,
    pub unfinished: u16,
    pub coverage: CoverageCounts,
    pub import_status: ArchiveStatus,
    pub native_seconds: u32,
    pub imported_seconds: u32,
    /// Names the imported history in copy.
    pub import_origin: ImportOrigin,
    pub first_observed_day: u16,
    pub today_verified: bool,
    pub week_verified: bool,
    pub streaks_verified: bool,
    pub today_capped: bool,
    pub week_capped: bool,
    pub future_activity_seen: bool,
    pub native_dated: bool,
    pub mixed_sources: bool,
    pub imports_only: bool,
    pub accounting_verified: bool,
}

/// Single-pass Time of day summary with explicit authoritative total and coverage verification.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct HistoryPeriods {
    pub graph: StatsPeriodsGraph,
    pub coverage: CoverageCounts,
    pub import_status: ArchiveStatus,
    pub authoritative_total: u32,
    pub attributed_total: u32,
    pub has_cross_ink: bool,
    pub import_origin: ImportOrigin,
    pub bucket_exceeds_total: bool,
    pub future_activity_seen: bool,
    pub exact_unknown_supported: bool,
    pub accounting_verified: bool,
}

/// Reconcile a loaded month block's daily seconds against its monthly time-of-day
/// buckets: uncapped months must match exactly; capped months may not exceed buckets.
#[inline(never)]
pub(super) fn month_is_consistent(month: &StatsMonth) -> bool {
    if month.day_seconds[days_in_month(month.month)..].iter().any(|&s| s != 0) {
        return false;
    }
    let mut buckets = 0u64;
    for &b in &month.bucket_seconds {
        buckets += u64::from(b);
    }
    let mut days = 0u64;
    let mut capped = false;
    for &d in &month.day_seconds[..days_in_month(month.month)] {
        days += u64::from(d);
        if d == u16::MAX { capped = true; }
    }
    if capped { days <= buckets } else { days == buckets }
}

#[inline]
pub(super) fn load_verified_month(
    ledger: &StatsLedger,
    month: u16,
    load: &mut impl FnMut(u16, &mut StatsMonth) -> ArchiveStatus,
    out: &mut StatsMonth,
) -> ArchiveStatus {
    load_verified_month_dyn(ledger, month, load, out)
}

#[inline(never)]
pub(super) fn load_verified_month_dyn(
    ledger: &StatsLedger,
    month: u16,
    load: &mut dyn FnMut(u16, &mut StatsMonth) -> ArchiveStatus,
    out: &mut StatsMonth,
) -> ArchiveStatus {
    if month == ledger.month().month && month != MONTH_NONE {
        if month_is_consistent(ledger.month()) {
            *out = *ledger.month();
            return ArchiveStatus::Loaded;
        }
        *out = StatsMonth::default();
        return ArchiveStatus::Corrupt;
    }
    *out = StatsMonth::default();
    let status = load(month, out);
    if status == ArchiveStatus::Loaded && out.month == month && month_is_consistent(out) {
        ArchiveStatus::Loaded
    } else if status == ArchiveStatus::Loaded {
        *out = StatsMonth::default();
        ArchiveStatus::Corrupt
    } else {
        *out = StatsMonth::default();
        status
    }
}

#[inline(never)]
pub(super) fn positive_day_bounds(month: &StatsMonth) -> (Option<CivilDate>, Option<CivilDate>) {
    let Some(first_of_m) = CivilDate::first_of_month(month.month) else { return (None, None); };
    let mut first = None;
    let mut last = None;
    for (i, &s) in month.day_seconds[..days_in_month(month.month)].iter().enumerate() {
        if s != 0 {
            let d = first_of_m.checked_add_days(i as i32);
            if first.is_none() { first = d; }
            last = d;
        }
    }
    (first, last)
}

pub(super) fn first_positive_day_in_month(month: &StatsMonth) -> Option<CivilDate> {
    positive_day_bounds(month).0
}

pub(super) fn last_positive_day_in_month(month: &StatsMonth) -> Option<CivilDate> {
    positive_day_bounds(month).1
}

pub(super) fn has_future_day_in_month(month: &StatsMonth, today: CivilDate) -> bool {
    positive_day_bounds(month).1.is_some_and(|last| last > today)
}

/// Shared ledger-bound rollback guard used identically across All time, Days,
/// and Time of day so absent future archives never disagree between views.
pub(super) fn detect_ledger_rollback(
    ledger: &StatsLedger,
    today: Option<CivilDate>,
    cross_ink: Option<&CrossInkHistory>,
) -> bool {
    let Some(t) = today else { return false; };
    let month_beyond = ledger.newest_month() != MONTH_NONE && ledger.newest_month() > t.month_key();
    let active_future = ledger.month().month == t.month_key()
        && has_future_day_in_month(ledger.month(), t);
    let cross_future = cross_ink.is_some_and(|c| !c.empty() && c.newest_day > u32::from(t.day()));
    month_beyond || active_future || cross_future
}

pub(super) fn cross_ink_oldest_day(cross_ink: &CrossInkHistory) -> Option<CivilDate> {
    if cross_ink.empty() || cross_ink.newest_day < u32::from(FIRST_DAY) { return None; }
    let raw = cross_ink.newest_day.saturating_sub((CROSS_INK_HISTORY_DAYS - 1) as u32)
        .max(u32::from(FIRST_DAY));
    u16::try_from(raw).ok().and_then(CivilDate::from_day)
}

pub(super) fn cross_ink_newest_day(cross_ink: &CrossInkHistory) -> Option<CivilDate> {
    if cross_ink.empty() { return None; }
    u16::try_from(cross_ink.newest_day).ok().and_then(CivilDate::from_day)
}

/// Single-pass All time summary over `oldest_month..=newest_month`, certifying
/// relative metrics only when actual coverage holds and rejecting future activity.
// Keep overview scratch off the stack while painting other history views.
#[inline(never)]
pub fn query_history_overview(
    ledger: &StatsLedger,
    clock: StatsClock,
    mut load: impl FnMut(u16, &mut StatsMonth) -> ArchiveStatus,
    cross_ink: Option<&CrossInkHistory>,
    import_status: ArchiveStatus,
    opening: bool,
) -> HistoryOverview {
    let native_any = ledger.total_seconds() != 0 || ledger.total_pages() != 0
        || ledger.total_sessions() != 0 || ledger.books_finished() != 0;
    let has_cross = cross_ink.is_some();
    let mut out = HistorySummary {
        summary: StatsSummary {
            total_seconds: ledger.total_seconds(),
            sessions: ledger.total_sessions(),
            pages: ledger.total_pages(),
            books_finished: ledger.books_finished(),
            cross_ink: has_cross,
            ..StatsSummary::default()
        },
        import_status,
        native_seconds: ledger.total_seconds(),
        imported_seconds: cross_ink.map_or(0, |c| c.seconds),
        import_origin: cross_ink.map_or(ImportOrigin::CrossInk, |c| c.origin),
        #[cfg(feature = "hub")]
        imported_pages: cross_ink.map_or(0, |c| c.pages),
        first_observed_day: DAY_UNSET,
        native_dated: ledger.oldest_month() != MONTH_NONE,
        mixed_sources: has_cross && native_any,
        imports_only: has_cross && !native_any,
        ..HistorySummary::default()
    };
    if let Some(cross) = cross_ink {
        out.summary.total_seconds = out.summary.total_seconds.saturating_add(cross.seconds);
        out.summary.sessions = out.summary.sessions.saturating_add(cross.sessions);
        out.summary.pages = out.summary.pages.saturating_add(cross.pages);
        let books = u64::from(out.summary.books_finished) + u64::from(cross.finished);
        out.summary.books_finished = books.min(u64::from(u16::MAX)) as u16;
        out.summary.longest_streak = cross.longest_streak;
    }
    let Some(today) = CivilDate::from_clock(clock) else {
        if ledger.oldest_month() != MONTH_NONE {
            let mut block = StatsMonth::default();
            for month in ledger.oldest_month()..=ledger.newest_month() {
                let s = load_verified_month(ledger, month, &mut load, &mut block);
                out.coverage.record(month, s);
            }
        }
        return HistoryOverview::AllTime(out);
    };
    out.summary.dated = true;
    let today_month = today.month_key();
    let (mut oldest, mut newest) = (ledger.oldest_month(), ledger.newest_month());
    let cross_days = cross_ink.filter(|c| !c.empty());
    out.future_activity_seen = detect_ledger_rollback(ledger, Some(today), cross_days);
    if let Some(cross) = cross_days {
        if let Some(first) = cross_ink_oldest_day(cross) {
            let m = first.month_key();
            if oldest == MONTH_NONE || m < oldest { oldest = m; }
        }
        if let Some(last) = cross_ink_newest_day(cross) {
            let m = last.month_key();
            if newest == MONTH_NONE || m > newest { newest = m; }
        }
    }
    // Undated history (no native dated months and no CrossInk days): never certify zero recent dates.
    if oldest == MONTH_NONE { return HistoryOverview::AllTime(out); }

    let (mut visited, mut run) = (0u32, 0u32);
    let (mut current_open, mut today_verified, mut week_verified) = (true, true, true);
    let (mut any_streak_covered, mut today_streak_covered) = (false, false);
    // At most 888 months of four u32 buckets and fewer than 27,100 days.
    let mut native_bucket_total = 0u64;
    let mut block = StatsMonth::default();
    let mut first_native_day: Option<CivilDate> = None;

    // The summary already walks backwards. Stop at January for a qualifying
    // landing, or continue the same pass for sparse histories without a reread.
    let january = today_month - today_month % 12;
    let mut year = (opening && !out.future_activity_seen && ledger.newest_month() >= january)
        .then(|| HistoryCalendar::new(today, true, Some(today)));
    for month in (oldest..=newest.max(today_month)).rev() {
        let in_ledger = ledger.oldest_month() != MONTH_NONE
            && month >= ledger.oldest_month() && month <= ledger.newest_month();
        let (status, has_block) = if in_ledger {
            let s = load_verified_month(ledger, month, &mut load, &mut block);
            out.coverage.record(month, s);
            if s == ArchiveStatus::Loaded {
                for &b in &block.bucket_seconds {
                    native_bucket_total += u64::from(b);
                }
                if month == ledger.oldest_month() {
                    first_native_day = first_positive_day_in_month(&block);
                    if let Some(first) = first_native_day { out.first_observed_day = first.day(); }
                }
            }
            (s, s == ArchiveStatus::Loaded)
        } else {
            // Months past newest_month or before oldest_month have no native archive.
            (ArchiveStatus::Absent, false)
        };
        if let Some(calendar) = year.as_mut() {
            calendar.record(ledger, month, status, &block);
        }
        if month == january.max(oldest)
            && let Some(mut calendar) = year.take()
            && calendar.days_read >= 4 && !calendar.future_activity_seen && !calendar.inconsistent_totals
        {
            for key in january..month {
                calendar.record(ledger, key, ArchiveStatus::Absent, &block);
            }
            calendar.finalize_accounting(ledger, january, today_month + 1);
            return HistoryOverview::Year(calendar);
        }
        let Some(first_of_m) = CivilDate::first_of_month(month) else { continue; };
        for day_idx in (0..days_in_month(month)).rev() {
            let day_num = first_of_m.day().wrapping_add(day_idx as u16);
            if day_num > today.day() {
                if status == ArchiveStatus::Loaded && has_block && block.day_seconds[day_idx] != 0 {
                    out.future_activity_seen = true;
                }
                continue;
            }
            let cross_covered = cross_days.is_some_and(|cross| {
                u32::from(day_num) <= cross.newest_day
                    && cross.newest_day - u32::from(day_num) < CROSS_INK_HISTORY_DAYS as u32
            });
            let cross_read = cross_days.is_some_and(|cross| cross.read(u32::from(day_num)));
            let pre_start = status == ArchiveStatus::Loaded
                && month == ledger.oldest_month()
                && first_native_day.is_none_or(|first| day_num < first.day());
            let native_covered = status == ArchiveStatus::Loaded && !pre_start;
            let streak_covered = native_covered || cross_covered;

            // Timed recent metrics require native coverage and no untimed imported
            // day in range. Imported time under a minute marks no day, but it never
            // falls after the newest day, which is the last import session's.
            let cross_newest = cross_days.is_some_and(|cross| u32::from(day_num) == cross.newest_day);
            if !native_covered || cross_read || cross_newest {
                if visited == 0 { today_verified = false; }
                if visited < 7 { week_verified = false; }
            }
            if !streak_covered {
                run = 0;
                current_open = false;
                visited += 1;
                continue;
            }
            any_streak_covered = true;
            if visited == 0 { today_streak_covered = true; }
            let seconds = if native_covered && has_block { block.day_seconds[day_idx] } else { 0 };
            let streak_day = seconds >= STREAK_SECONDS || cross_read;
            run = if streak_day { run + 1 } else { 0 };
            if run > u32::from(out.summary.longest_streak) { out.summary.longest_streak = run as u16; }
            if visited == 0 {
                out.summary.today_seconds = u32::from(seconds);
                if seconds == u16::MAX { out.today_capped = true; }
            }
            if visited < 7 {
                out.summary.week_seconds += u32::from(seconds);
                if seconds == u16::MAX { out.week_capped = true; }
            }
            if streak_day && current_open {
                out.summary.current_streak += 1;
            }
            if !streak_day && visited > 0 { current_open = false; }
            visited += 1;
        }
    }
    let native_total = u64::from(ledger.total_seconds());
    let buckets_exceed_total = native_bucket_total > native_total;
    let buckets_reconciled = native_bucket_total == native_total;
    let no_faults = !out.future_activity_seen
        && !import_status.is_error()
        && !buckets_exceed_total
        && !out.coverage.has_errors();
    let newest_reaches_today = (ledger.newest_month() != MONTH_NONE && ledger.newest_month() >= today_month)
        || cross_days.is_some_and(|c| c.newest_day >= u32::from(today.day()));
    out.today_verified = today_verified && visited >= 1 && no_faults;
    out.week_verified = week_verified && visited >= 7 && no_faults;
    out.accounting_verified = out.coverage.is_complete() && no_faults && buckets_reconciled;
    // CrossPoint keeps no lifetime streak, so once its two-year window starts
    // after Stats begin, days read before it may be gone from every streak.
    let point_window_rolled = cross_days.is_some_and(|c| {
        c.origin != ImportOrigin::CrossInk && c.newest_day >= u32::from(FIRST_DAY) + CROSS_INK_HISTORY_DAYS as u32
    });
    out.streaks_verified = out.accounting_verified
        && !point_window_rolled
        && newest_reaches_today
        && any_streak_covered
        && today_streak_covered;
    HistoryOverview::AllTime(out)
}

/// Single-pass Time of day query over `oldest_month..=newest_month`.
/// Carries the authoritative lifetime total separately, detects bucket/total
/// mismatch (even 1–59 s under incomplete coverage) and excludes future rollback records.
pub fn query_history_periods(
    ledger: &StatsLedger,
    clock: StatsClock,
    mut load: impl FnMut(u16, &mut StatsMonth) -> ArchiveStatus,
    cross_ink_buckets: &[u32; 4],
    // The CrossInk lifetime those buckets split; merged CrossPoint time adds none.
    cross_ink_seconds: u32,
    cross_ink: Option<&CrossInkHistory>,
    import_status: ArchiveStatus,
    total_seconds: u32,
) -> HistoryPeriods {
    let today = CivilDate::from_clock(clock);
    let cross_future = cross_ink.is_some_and(|c| {
        !c.empty() && today.is_some_and(|t| c.newest_day > u32::from(t.day()))
    });
    let mut out = HistoryPeriods {
        graph: StatsPeriodsGraph {
            seconds: if cross_future { [0; 4] } else { *cross_ink_buckets },
            unknown_seconds: 0,
        },
        coverage: CoverageCounts::default(),
        import_status,
        authoritative_total: total_seconds,
        attributed_total: 0,
        has_cross_ink: cross_ink.is_some(),
        import_origin: cross_ink.map_or(ImportOrigin::CrossInk, |c| c.origin),
        bucket_exceeds_total: false,
        future_activity_seen: detect_ledger_rollback(ledger, today, cross_ink),
        exact_unknown_supported: true,
        accounting_verified: false,
    };
    let cross_split: u64 = out.graph.seconds.iter().map(|&v| u64::from(v)).sum();
    let mut native_split = 0u64;
    if ledger.oldest_month() != MONTH_NONE {
        let mut block = StatsMonth::default();
        for month in ledger.oldest_month()..=ledger.newest_month() {
            let status = load_verified_month(ledger, month, &mut load, &mut block);
            out.coverage.record(month, status);
            if status == ArchiveStatus::Loaded {
                let future_month = today.is_some_and(|t| month > t.month_key());
                let future_days = today.is_some_and(|t| {
                    month == t.month_key() && has_future_day_in_month(&block, t)
                });
                let has_activity = block.bucket_seconds.iter().any(|&s| s != 0)
                    || block.day_seconds.iter().any(|&s| s != 0);
                if (future_month && has_activity) || future_days {
                    out.future_activity_seen = true;
                    continue;
                }
                for (dst, &s) in out.graph.seconds.iter_mut().zip(&block.bucket_seconds) {
                    *dst = dst.saturating_add(s);
                    native_split += u64::from(s);
                }
            }
        }
    }
    let split: u64 = out.graph.seconds.iter().map(|&v| u64::from(v)).sum();
    let auth = u64::from(total_seconds);
    let native_exceeds = native_split > u64::from(ledger.total_seconds());
    let cross_exceeds = cross_ink.is_some() && cross_split > u64::from(cross_ink_seconds);
    out.attributed_total = split.min(u64::from(u32::MAX)) as u32;
    out.bucket_exceeds_total = split > auth || native_exceeds || cross_exceeds;
    let raw_residual = auth.saturating_sub(split);
    let incomplete_residual = !out.coverage.is_complete() && raw_residual != 0;
    if out.coverage.has_errors()
        || out.bucket_exceeds_total
        || out.future_activity_seen
        || import_status.is_error()
        || incomplete_residual
    {
        out.exact_unknown_supported = false;
        out.graph.unknown_seconds = 0;
    } else {
        out.graph.unknown_seconds = stats_unknown_seconds(&out.graph.seconds, auth);
    }
    out.accounting_verified = out.coverage.is_complete()
        && !out.future_activity_seen
        && !out.bucket_exceeds_total
        && native_split == u64::from(ledger.total_seconds());
    out
}

/// Index of the first trusted day: the oldest legacy month starts at its first activity.
#[inline(never)]
pub(super) fn first_pos_in_month(
    loaded: bool, month: u16, oldest: u16, interval_verified: bool,
    block: &StatsMonth, first_day: u16, len: usize,
) -> usize {
    if loaded && month == oldest && !interval_verified {
        first_positive_day_in_month(block).map_or(len, |d| usize::from(d.day() - first_day))
    } else {
        0
    }
}
