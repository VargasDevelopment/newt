// SPDX-License-Identifier: MIT
//! Coverage-before-substitution Days window query for Reading history.
#![forbid(unsafe_code)]

use super::{
    AccountingCheck, ArchiveStatus, CivilDate, CoverageCounts, DayEvidence, DaysWindowAnchor,
    query::{
        cross_ink_newest_day, cross_ink_oldest_day, detect_ledger_rollback,
        first_positive_day_in_month, has_future_day_in_month, last_positive_day_in_month,
        load_verified_month, month_is_consistent,
    },
};
use crate::{
    reading_stats::{
        CROSS_INK_HISTORY_DAYS, CrossInkHistory, ImportOrigin, MONTH_NONE, STREAK_SECONDS,
        StatsLedger, StatsMonth,
    },
    stats_clock::StatsClock,
    stats_graph_data::{STATS_GRAPH_MAX_DAYS, StatsDayKind, StatsDaysGraph, stats_weekday},
};

/// Single-pass Days window result with per-day evidence evaluated before zero substitution.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HistoryDays {
    pub graph: StatsDaysGraph,
    pub evidence: [DayEvidence; STATS_GRAPH_MAX_DAYS],
    pub coverage: CoverageCounts,
    pub import_status: ArchiveStatus,
    /// Which firmware the imported days came from, for the chart legend.
    pub import_origin: ImportOrigin,
    pub window_includes_today: bool,
    pub clock_trusted: bool,
    pub future_activity_seen: bool,
    pub inconsistent_totals: bool,
    pub ledger_fault_seen: bool,
    pub accounting: AccountingCheck,
    pub has_earlier: bool,
    pub has_later: bool,
    pub longest_tied: bool,
    pub longest_capped: bool,
    pub total_capped: bool,
    pub longest_slot: u8,
    pub longest_seconds: u32,
    pub total_native_seconds: u32,
    pub qualifying_days: u8,
    pub covered_days: u8,
    pub native_covered_days: u8,
    pub imported_days: u8,
    pub missing_days: u8,
    pub all_positive_qualifying: bool,
}

impl Default for HistoryDays {
    #[inline(never)]
    fn default() -> Self {
        Self {
            graph: StatsDaysGraph::default(),
            evidence: [DayEvidence::PreStart; STATS_GRAPH_MAX_DAYS],
            coverage: CoverageCounts::default(),
            import_status: ArchiveStatus::Absent,
            import_origin: ImportOrigin::CrossInk,
            window_includes_today: false,
            clock_trusted: false,
            future_activity_seen: false,
            inconsistent_totals: false,
            ledger_fault_seen: false,
            accounting: AccountingCheck::Unknown,
            has_earlier: false,
            has_later: false,
            longest_tied: false,
            longest_capped: false,
            total_capped: false,
            longest_slot: u8::MAX,
            longest_seconds: 0,
            total_native_seconds: 0,
            qualifying_days: 0,
            covered_days: 0,
            native_covered_days: 0,
            imported_days: 0,
            missing_days: 0,
            all_positive_qualifying: true,
        }
    }
}

/// Borrowed inputs for `query_history_days`.
pub struct DaysQuery<'a> {
    pub clock: StatsClock,
    pub cross_ink: &'a CrossInkHistory,
    pub weekdays: &'a [u32; 7],
    pub import_status: ArchiveStatus,
    pub anchor: DaysWindowAnchor,
    pub cached_oldest: Option<CivilDate>,
    pub count: u8,
}

/// Three-slot month cache so any 28..=42-day window (at most 3 calendar months)
/// opens each intersecting archive at most once, even with unset-clock discovery.
struct CheckedMonthCache<'a, F> {
    ledger: &'a StatsLedger,
    load: F,
    slots: [(u16, ArchiveStatus, StatsMonth); 3],
    next_evict: usize,
    in_ledger_fault: bool,
    seen_months: [u16; 4],
    seen_len: usize,
    bucket_sum: u64,
}

impl<'a, F: FnMut(u16, &mut StatsMonth) -> ArchiveStatus> CheckedMonthCache<'a, F> {
    fn new(ledger: &'a StatsLedger, load: F) -> Self {
        Self {
            ledger,
            load,
            slots: [
                (MONTH_NONE, ArchiveStatus::Absent, StatsMonth::default()),
                (MONTH_NONE, ArchiveStatus::Absent, StatsMonth::default()),
                (MONTH_NONE, ArchiveStatus::Absent, StatsMonth::default()),
            ],
            next_evict: 0,
            in_ledger_fault: false,
            seen_months: [MONTH_NONE; 4],
            seen_len: 0,
            bucket_sum: 0,
        }
    }

    fn note_in_ledger_block(&mut self, month: u16, block: &StatsMonth) {
        if self.ledger.oldest_month() == MONTH_NONE
            || month < self.ledger.oldest_month()
            || month > self.ledger.newest_month()
            || self.seen_months[..self.seen_len].contains(&month)
        {
            return;
        }
        if self.seen_len < self.seen_months.len() {
            self.seen_months[self.seen_len] = month;
            self.seen_len += 1;
        }
        for &bs in &block.bucket_seconds {
            self.bucket_sum += u64::from(bs);
        }
    }

    fn get(&mut self, month: u16) -> (ArchiveStatus, Option<&StatsMonth>) {
        if month == self.ledger.month().month && month != MONTH_NONE {
            return if month_is_consistent(self.ledger.month()) {
                let active = *self.ledger.month();
                self.note_in_ledger_block(month, &active);
                (ArchiveStatus::Loaded, Some(self.ledger.month()))
            } else {
                self.in_ledger_fault = true;
                (ArchiveStatus::Corrupt, None)
            };
        }
        if let Some(pos) = self.slots.iter().position(|(m, _, _)| *m == month) {
            let status = self.slots[pos].1;
            return (status, (status == ArchiveStatus::Loaded).then_some(&self.slots[pos].2));
        }
        let mut block = StatsMonth::default();
        let status = load_verified_month(self.ledger, month, &mut self.load, &mut block);
        if self.ledger.oldest_month() != MONTH_NONE
            && month >= self.ledger.oldest_month()
            && month <= self.ledger.newest_month()
        {
            if status == ArchiveStatus::Loaded {
                self.note_in_ledger_block(month, &block);
            } else {
                self.in_ledger_fault = true;
            }
        }
        let pos = self.next_evict;
        self.next_evict = (self.next_evict + 1) % self.slots.len();
        self.slots[pos] = (month, status, block);
        (status, (status == ArchiveStatus::Loaded).then_some(&self.slots[pos].2))
    }
}

/// Single-pass Days query with explicit `DayEvidence` evaluated before any zero substitution.
/// Returns `(days, discovered_oldest_bound, resolved_anchor_end)`.
pub fn query_history_days(
    ledger: &StatsLedger,
    query: &DaysQuery<'_>,
    load: impl FnMut(u16, &mut StatsMonth) -> ArchiveStatus,
) -> (HistoryDays, Option<CivilDate>, Option<CivilDate>) {
    let mut out = HistoryDays {
        clock_trusted: query.clock.trusted(),
        import_status: query.import_status,
        import_origin: query.cross_ink.origin,
        ..HistoryDays::default()
    };
    let mut cache = CheckedMonthCache::new(ledger, load);

    let oldest_step_bound = if let Some(cached) = query.cached_oldest {
        Some(cached)
    } else if ledger.oldest_month() != MONTH_NONE {
        let om = ledger.oldest_month();
        let (status, block) = cache.get(om);
        if status == ArchiveStatus::Loaded {
            block.and_then(first_positive_day_in_month).or_else(|| CivilDate::first_of_month(om))
        } else {
            out.ledger_fault_seen = true;
            CivilDate::first_of_month(om)
        }
    } else {
        None
    };

    let cross_oldest = cross_ink_oldest_day(query.cross_ink);
    let oldest_bound = match (oldest_step_bound, cross_oldest) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    };

    let today = CivilDate::from_clock(query.clock);
    out.future_activity_seen = detect_ledger_rollback(ledger, today, Some(query.cross_ink));
    // Reuse already-discovered anchor when paging under an unset clock; on open,
    // pick the latest supported boundary across BOTH native and CrossInk sources.
    let latest_stored = if today.is_some() {
        today
    } else if let Some(limit) = CivilDate::from_day(query.anchor.limit) {
        Some(limit)
    } else {
        let native_latest = if ledger.newest_month() != MONTH_NONE {
            let nm = ledger.newest_month();
            let (_, block) = cache.get(nm);
            block.and_then(last_positive_day_in_month).or_else(|| CivilDate::last_of_month(nm))
        } else {
            None
        };
        let cross_latest = cross_ink_newest_day(query.cross_ink);
        match (native_latest, cross_latest) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        }
    };
    let mut effective_anchor = query.anchor;
    if effective_anchor.anchor_end().is_none() || effective_anchor.anchor_end() > latest_stored {
        effective_anchor = DaysWindowAnchor::new(latest_stored);
    }
    let resolved_anchor_end = latest_stored;
    effective_anchor.limit = latest_stored.map_or(0, CivilDate::day);

    let Some(window) = effective_anchor.resolve(oldest_bound, query.count) else {
        return (out, oldest_bound, resolved_anchor_end);
    };

    out.graph.last_day = window.end.day();
    out.graph.count = window.count;
    out.has_earlier = window.has_earlier;
    out.has_later = window.has_later;
    out.window_includes_today = today.is_some_and(|t| {
        let start_day = window.end.day().saturating_sub(u16::from(window.count) - 1);
        t.day() >= start_day && t.day() <= window.end.day()
    });

    // Estimates spread CrossInk's weekday totals over CrossInk's own days.
    // Merged CrossPoint days can't be told apart from them, so with any,
    // imported days show without an estimate.
    let estimates = query.cross_ink.origin == ImportOrigin::CrossInk;
    let mut read_on = [0u16; 7];
    if estimates && !query.cross_ink.empty() {
        for back in 0..CROSS_INK_HISTORY_DAYS as u32 {
            if back > query.cross_ink.newest_day { break; }
            let day = query.cross_ink.newest_day - back;
            if query.cross_ink.read(day) { read_on[stats_weekday(day as u16)] += 1; }
        }
    }

    let mut recorded_months = [MONTH_NONE; 3];
    let mut recorded_len = 0usize;
    // At most STATS_GRAPH_MAX_DAYS u16 native values and four u32 buckets per month.
    let mut window_buckets = 0u64;
    let mut record_month = |coverage: &mut CoverageCounts, month: u16, status: ArchiveStatus| {
        if !recorded_months[..recorded_len].contains(&month) && recorded_len < recorded_months.len() {
            recorded_months[recorded_len] = month;
            recorded_len += 1;
            coverage.record(month, status);
            true
        } else {
            false
        }
    };

    for slot in 0..usize::from(window.count) {
        let offset = u16::from(window.count) - 1 - slot as u16;
        let Some(date) = window.end.checked_sub_days(offset) else {
            out.evidence[slot] = DayEvidence::OutsideDomain;
            out.graph.kinds[slot] = StatsDayKind::Unrecorded;
            continue;
        };
        let day = date.day();
        if latest_stored.is_some_and(|limit| date > limit) {
            out.evidence[slot] = DayEvidence::OutsideDomain;
            out.graph.kinds[slot] = StatsDayKind::Unrecorded;
            continue;
        }
        let (year, m, day_of_month) = date.ymd();
        let month = year * 12 + u16::from(m) - 1;

        let (native, native_secs) = if ledger.oldest_month() == MONTH_NONE || month < ledger.oldest_month() {
            (DayEvidence::PreStart, 0u16)
        } else if month > ledger.newest_month() {
            record_month(&mut out.coverage, month, ArchiveStatus::Absent);
            (DayEvidence::AbsentArchive, 0)
        } else {
            let (status, block) = cache.get(month);
            if record_month(&mut out.coverage, month, status) {
                if let Some(b) = block {
                    for &bs in &b.bucket_seconds {
                        window_buckets += u64::from(bs);
                    }
                    if let Some(t) = today {
                        if month == t.month_key() && has_future_day_in_month(b, t) {
                            out.future_activity_seen = true;
                        }
                    }
                }
            }
            match status {
                ArchiveStatus::Loaded => {
                    let secs = block.map_or(0, |b| b.day_seconds[usize::from(day_of_month) - 1]);
                    if secs != 0 {
                        (DayEvidence::Measured, secs)
                    } else if month == ledger.oldest_month()
                        && block.and_then(first_positive_day_in_month).is_none_or(|first| date < first)
                    {
                        (DayEvidence::PreStart, 0)
                    } else {
                        (DayEvidence::VerifiedZero, 0)
                    }
                }
                ArchiveStatus::Absent => (DayEvidence::AbsentArchive, 0),
                ArchiveStatus::Corrupt | ArchiveStatus::Unavailable => (DayEvidence::UnreadableArchive, 0),
                ArchiveStatus::Unsupported => (DayEvidence::NewerArchive, 0),
            }
        };

    let cross_read = query.cross_ink.read(u32::from(day));
        let (evidence, display_secs) = if native == DayEvidence::Measured {
            (DayEvidence::Measured, u32::from(native_secs))
        } else if cross_read {
            let wd = stats_weekday(day);
            let est = if estimates && read_on[wd] != 0 {
                (query.weekdays[wd] / u32::from(read_on[wd])).min(86400)
            } else {
                0
            };
            (DayEvidence::Imported, est)
        } else {
            (native, 0)
        };

        out.evidence[slot] = evidence;
        if evidence.is_covered() { out.covered_days += 1; }
        if evidence.is_native_covered() { out.native_covered_days += 1; }
        if evidence == DayEvidence::Imported || (evidence == DayEvidence::Measured && cross_read) {
            out.imported_days += 1;
        }
        if evidence.is_missing_or_damaged() { out.missing_days += 1; }
        match evidence {
            DayEvidence::Measured => {
                out.graph.kinds[slot] = StatsDayKind::Timed;
                out.graph.seconds[slot] = display_secs;
                out.total_native_seconds += display_secs;
                if native_secs >= STREAK_SECONDS || cross_read {
                    out.qualifying_days += 1;
                } else {
                    out.all_positive_qualifying = false;
                }
                if native_secs == u16::MAX {
                    out.longest_capped = true;
                    out.total_capped = true;
                }
                if display_secs > out.longest_seconds {
                    out.longest_seconds = display_secs;
                    out.longest_slot = slot as u8;
                    out.longest_tied = false;
                } else if display_secs == out.longest_seconds {
                    out.longest_tied = true;
                }
            }
            DayEvidence::VerifiedZero => {
                out.graph.kinds[slot] = StatsDayKind::Timed;
                out.graph.seconds[slot] = 0;
            }
            DayEvidence::Imported => {
                out.graph.kinds[slot] = StatsDayKind::Untimed;
                out.graph.seconds[slot] = display_secs;
                out.qualifying_days += 1;
            }
            DayEvidence::PreStart
            | DayEvidence::AbsentArchive
            | DayEvidence::UnreadableArchive
            | DayEvidence::NewerArchive
            | DayEvidence::OutsideDomain => {
                out.graph.kinds[slot] = StatsDayKind::Unrecorded;
                out.graph.seconds[slot] = 0;
            }
        }
    }

    if u64::from(out.total_native_seconds) > u64::from(ledger.total_seconds())
        || window_buckets > u64::from(ledger.total_seconds())
        || cache.bucket_sum > u64::from(ledger.total_seconds())
    {
        out.inconsistent_totals = true;
        out.total_native_seconds = 0;
        out.longest_seconds = 0;
        out.longest_slot = u8::MAX;
        out.longest_tied = false;
        out.longest_capped = false;
        out.total_capped = false;
        out.qualifying_days = 0;
        out.covered_days = 0;
        out.native_covered_days = 0;
    }

    out.ledger_fault_seen |= cache.in_ledger_fault;
    let expected = if ledger.oldest_month() != MONTH_NONE
        && ledger.newest_month() >= ledger.oldest_month()
    {
        ledger.newest_month() - ledger.oldest_month() + 1
    } else {
        0
    };
    out.accounting = if out.future_activity_seen
        || out.inconsistent_totals
        || out.ledger_fault_seen
        || out.coverage.has_errors()
    {
        AccountingCheck::Disproved
    } else if expected > 0 && cache.seen_len == usize::from(expected) {
        if cache.bucket_sum == u64::from(ledger.total_seconds()) {
            AccountingCheck::Verified
        } else {
            AccountingCheck::Disproved
        }
    } else {
        AccountingCheck::Unknown
    };
    (out, oldest_bound, resolved_anchor_end)
}
