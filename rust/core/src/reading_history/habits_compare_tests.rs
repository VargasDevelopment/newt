// SPDX-License-Identifier: MIT
//! Focused tests for Insights · Habits and Compare (`FINAL-STATS-UX-SPEC` §4).
use super::*;
use crate::stats_clock::days_in_month;

fn month_of(month: u16, days: &[u16], buckets: [u32; 4]) -> StatsMonth {
    let mut m = empty_stats_month(month);
    m.day_seconds[..days.len()].copy_from_slice(days);
    m.bucket_seconds = buckets;
    m
}

fn constant(month: u16, sec: u16) -> StatsMonth {
    let len = days_in_month(month);
    let mut m = empty_stats_month(month);
    m.day_seconds[..len].fill(sec);
    m.bucket_seconds = [u32::from(sec) * len as u32, 0, 0, 0];
    m
}

fn habits(focal: u16, today: Option<CivilDate>, ledger: &StatsLedger, months: &[(u16, StatsMonth)]) -> (HistoryHabits, Vec<u16>) {
    let mut opened = Vec::new();
    let mut out = HistoryHabits::default();
    query_history_habits_into(focal, today, ledger, None, false, &mut |m, block| {
        opened.push(m);
        months.iter().find(|(k, _)| *k == m).map_or(ArchiveStatus::Absent, |(_, b)| { *block = *b; ArchiveStatus::Loaded })
    }, &mut out);
    (out, opened)
}

fn compare(today: Option<CivilDate>, ledger: &StatsLedger, load: impl Fn(u16) -> Option<(ArchiveStatus, StatsMonth)>) -> (HistoryCompare, usize) {
    compare_reconciled(today, ledger, false, load)
}

fn compare_reconciled(
    today: Option<CivilDate>, ledger: &StatsLedger, reconciled: bool,
    load: impl Fn(u16) -> Option<(ArchiveStatus, StatsMonth)>,
) -> (HistoryCompare, usize) {
    let mut opens = 0;
    let mut out = HistoryCompare::default();
    query_history_compare_into(today, ledger, None, reconciled, &mut |m, block| {
        opens += 1;
        match load(m) {
            Some((ArchiveStatus::Loaded, b)) => { *block = b; ArchiveStatus::Loaded }
            Some((status, _)) => status,
            None => ArchiveStatus::Absent,
        }
    }, &mut out);
    (out, opens)
}

#[test]
fn ring_quantizes_cumulative_boundaries_not_slices() {
    // Spec example: 135 / 105 / 390 / 90 minutes of 720.
    assert_eq!(ring_turns(&[135 * 60, 105 * 60, 390 * 60, 90 * 60]), Some([0, 12_288, 21_845, 57_344, 65_536]));
    assert_eq!(ring_turns(&[0; 4]), None);
    // Thirds: per-slice rounding would leave a gap; cumulative rounding always closes the turn.
    assert_eq!(ring_turns(&[1, 1, 1, 0]), Some([0, 21_845, 43_691, 65_536, 65_536]));
    // A tiny group gets no minimum angle (its sweep can be zero) but keeps its seconds.
    assert_eq!(ring_turns(&[1, 0, 0, 1_000_000]).map(|t| (t[1], t[4])), Some((0, 65_536)));
}

#[test]
fn habits_weekdays_split_by_coverage_and_ring_reads_only_saved_buckets() {
    // November 2027 starts on a Monday; the first week carries the spec's weekday minutes.
    let nov = 2027 * 12 + 10;
    let mut days = [0u16; 30];
    for (i, min) in [25u16, 0, 90, 70, 55, 170, 310].into_iter().enumerate() {
        days[i] = min * 60;
    }
    let read: u32 = days.iter().map(|&s| u32::from(s)).sum();
    // The ring divides only the archive's time-of-save buckets; imported time has none.
    let block = month_of(nov, &days, [135 * 60, 105 * 60, 390 * 60, 90 * 60]);
    let jan = 2028 * 12;
    let ledger = build_ledger(nov, jan, empty_stats_month(jan), read);
    let today = CivilDate::from_ymd(2028, 1, 20);
    let (h, opened) = habits(nov, today, &ledger, &[(nov, block)]);
    assert_eq!(opened, [nov], "October is before records and never opened");
    assert_eq!(h.status, ArchiveStatus::Loaded);
    assert_eq!(h.weekday_seconds.map(|s| s / 60), [25, 0, 90, 70, 55, 170, 310]);
    assert_eq!(h.weekday_days, [5, 5, 4, 4, 4, 4, 4]);
    assert_eq!((h.covered_days, h.records_start, h.in_progress), (30, None, false));
    assert!(!h.leader_supported(), "six reading days are too sparse to name a leader");
    assert_eq!(h.ring(), ring_turns(&[135 * 60, 105 * 60, 390 * 60, 90 * 60]));

    // Records starting on 3 November: earlier weekdays are uncovered, not zero.
    let mut late = days;
    late[..2].fill(0);
    let block = month_of(nov, &late, [0, 0, read - 25 * 60, 0]);
    let ledger = build_ledger(nov, jan, empty_stats_month(jan), read - 25 * 60);
    let (h, _) = habits(nov, today, &ledger, &[(nov, block)]);
    assert_eq!(h.records_start, CivilDate::from_ymd(2027, 11, 3));
    assert_eq!(h.weekday_days, [4, 4, 4, 4, 4, 4, 4]);
    assert_eq!(h.ring(), Some([0, 0, 0, RING_TURN, RING_TURN]));

    // An absent focal archive draws no ring; an empty month has no denominator. Zeros before
    // the first saved reading in the oldest month are not observations, so no weekday is covered.
    let (h, _) = habits(nov, today, &ledger, &[]);
    assert_eq!((h.status, h.in_records, h.ring()), (ArchiveStatus::Absent, true, None));
    let (h, _) = habits(nov - 1, today, &ledger, &[]);
    assert_eq!((h.status, h.in_records), (ArchiveStatus::Absent, false));
    let block = month_of(nov, &[0; 30], [0; 4]);
    let (h, _) = habits(nov, today, &build_ledger(nov, jan, empty_stats_month(jan), 0), &[(nov, block)]);
    assert_eq!((h.status, h.ring(), h.covered_days, h.weekday_days), (ArchiveStatus::Loaded, None, 0, [0; 7]));
    let dec = nov + 1;
    let (h, _) = habits(dec, today, &build_ledger(nov, jan, empty_stats_month(jan), read), &[(nov, month_of(nov, &days, [read, 0, 0, 0])), (dec, month_of(dec, &[0; 31], [0; 4]))]);
    assert_eq!((h.ring(), h.covered_days, h.weekday_seconds), (None, 31, [0; 7]));
    assert!(!h.leader_supported(), "a month of measured zeros names no leader");
}

#[test]
fn habits_open_month_stops_at_today_and_flags_capped_days() {
    let jan = 2028 * 12;
    let mut active = constant(jan, 600);
    active.day_seconds[3] = u16::MAX;
    active.day_seconds[20..].fill(0);
    let sum: u32 = active.day_seconds.iter().map(|&s| u32::from(s)).sum();
    active.bucket_seconds = [sum, 0, 0, 0];
    let ledger = build_ledger(jan, jan, active, sum);
    let (h, _) = habits(jan, CivilDate::from_ymd(2028, 1, 25), &ledger, &[]);
    // 4 January 2028 is a Tuesday: only that weekday's total becomes a lower bound.
    assert_eq!((h.in_progress, h.capped_weekdays), (true, 1 << 1));
    assert_eq!(h.covered_days, 25);
    assert_eq!(h.accounting, AccountingCheck::Verified);
    assert!(!h.leader_supported(), "25 days cannot cover four of every weekday");
    let (closed, _) = habits(jan, CivilDate::from_ymd(2028, 2, 2), &ledger, &[]);
    assert_eq!((closed.covered_days, closed.qual_days), (31, 20));
    assert!(closed.leader_supported());
    // Unclear coverage names no leader even with enough reading days: an unset clock,
    // records that begin inside the month, or totals the lifetime ledger contradicts.
    let (unset, _) = habits(jan, None, &ledger, &[]);
    assert!(!unset.leader_supported());
    let mut late = active;
    late.day_seconds[..3].fill(0);
    let late_sum = sum - 3 * 600;
    late.bucket_seconds = [late_sum, 0, 0, 0];
    let (partial, _) = habits(jan, CivilDate::from_ymd(2028, 2, 2), &build_ledger(jan, jan, late, late_sum), &[]);
    assert_eq!((partial.covered_days, partial.qual_days >= 16), (28, true));
    assert!(!partial.leader_supported());
    let (conflict, _) = habits(jan, CivilDate::from_ymd(2028, 2, 2), &build_ledger(jan, jan, active, sum / 2), &[]);
    assert!(conflict.inconsistent_totals && !conflict.leader_supported() && conflict.ring().is_none());
    assert!(h.ring().is_some());

    // Time saved after today shares the month's buckets, so the ring is withheld.
    let (h, _) = habits(jan, CivilDate::from_ymd(2028, 1, 10), &ledger, &[]);
    assert!(h.future_activity_seen);
    assert_eq!((h.ring(), h.covered_days), (None, 10));
}

#[test]
fn compare_full_years_cross_and_open_at_most_24_archives() {
    // 2026 leads early and 2027 overtakes late: one crossing, both years 365 days.
    let (y26, y27) = (2026 * 12, 2027 * 12);
    let jan28 = 2028 * 12;
    let early = |m: u16| constant(m, if m < y26 + 6 { 3600 } else { 600 });
    let late = |m: u16| constant(m, if m < y27 + 6 { 900 } else { 7200 });
    let total: u32 = (y26..y27).map(|m| early(m).bucket_seconds[0]).sum::<u32>()
        + (y27..jan28).map(|m| late(m).bucket_seconds[0]).sum::<u32>();
    let ledger = build_ledger(y26, jan28, empty_stats_month(jan28), total);
    let (c, opens) = compare_reconciled(CivilDate::from_ymd(2028, 1, 15), &ledger, true, |m| {
        Some((ArchiveStatus::Loaded, if m < y27 { early(m) } else { late(m) }))
    });
    assert_eq!(opens, 24);
    assert_eq!((c.state, c.earlier.year, c.later.year, c.monthly()), (CompareState::Ready, 2026, 2027, false));
    assert!(c.earlier.complete() && c.later.complete());
    assert!(c.earlier.through(181) > c.later.through(181));
    assert!(c.earlier.through(365) < c.later.through(365));
    assert_eq!(c.later.through(365), total - c.earlier.through(365));
    assert_eq!(c.insights.lead.map(|l| l.code), Some(InsightCode::T1));

    // The resident active month bounds the lifetime total too, without another read.
    let mut days = [0u16; 31];
    days[0] = 3600;
    let active = month_of(jan28, &days, [3600, 0, 0, 0]);
    for (lifetime, conflict) in [(total + 3600, false), (total + 3599, true)] {
        let ledger = build_ledger(y26, jan28, active, lifetime);
        let (c, opens) = compare_reconciled(CivilDate::from_ymd(2028, 1, 15), &ledger, true, |m| {
            Some((ArchiveStatus::Loaded, if m < y27 { early(m) } else { late(m) }))
        });
        assert_eq!((opens, c.inconsistent_totals, c.insights.lead.is_none()), (24, conflict, conflict));
    }
}

#[test]
fn compare_leap_mismatch_pairs_months_without_a_synthetic_29_february() {
    let (y27, y29) = (2027 * 12, 2029 * 12);
    let ledger = build_ledger(y27, y29, empty_stats_month(y29), 600 * (365 + 366));
    let (c, _) = compare(CivilDate::from_ymd(2029, 3, 1), &ledger, |m| Some((ArchiveStatus::Loaded, constant(m, 600))));
    assert!(c.monthly());
    assert_eq!((c.earlier.length(), c.later.length()), (365, 366));
    assert_eq!((c.earlier.month_end(1), c.later.month_end(1)), (59, 60));
    assert_eq!(c.later.through(c.later.month_end(1)), 60 * 600);
    assert_eq!(c.earlier.valid_days, 365);
}

#[test]
fn compare_curves_stop_at_the_first_untrusted_date() {
    let (y26, y27, jan28) = (2026 * 12, 2027 * 12, 2028 * 12);
    let ledger = build_ledger(y26, jan28, empty_stats_month(jan28), 600 * 730);
    let today = CivilDate::from_ymd(2028, 1, 15);
    let may27 = y27 + 4;
    let (c, _) = compare(today, &ledger, |m| match m {
        m if m == may27 => Some((ArchiveStatus::Corrupt, StatsMonth::default())),
        m if m == y26 + 7 => None,
        m => Some((ArchiveStatus::Loaded, constant(m, 600))),
    });
    // 2026 stops on 1 August (missing); 2027 stops on 1 May (unreadable). Nothing resumes after.
    assert_eq!((c.earlier.valid_days, c.earlier.stop), (212, CompareStop::Missing));
    assert_eq!((c.later.valid_days, c.later.stop), (120, CompareStop::Unreadable));
    assert_eq!(c.later.through(366), 120 * 600);
    assert_eq!(c.accounting, AccountingCheck::Disproved);

    // A capped day is only a lower bound: the series ends before it.
    let (c, _) = compare(today, &ledger, |m| {
        let mut b = constant(m, 600);
        if m == y27 + 1 {
            b.day_seconds[9] = u16::MAX;
            b.bucket_seconds[0] = b.day_seconds.iter().map(|&s| u32::from(s)).sum();
        }
        Some((ArchiveStatus::Loaded, b))
    });
    assert_eq!((c.later.valid_days, c.later.stop), (31 + 9, CompareStop::Capped));
    assert!(c.earlier.complete());
}

#[test]
fn compare_partial_records_and_honest_fallbacks() {
    // Records begin in March 2026: the earlier year cannot start on 1 January.
    let (mar26, y27, jan28) = (2026 * 12 + 2, 2027 * 12, 2028 * 12);
    let ledger = build_ledger(mar26, jan28, empty_stats_month(jan28), 600 * 365);
    let today = CivilDate::from_ymd(2028, 6, 1);
    let (c, opens) = compare(today, &ledger, |m| (m >= y27).then(|| (ArchiveStatus::Loaded, constant(m, 600))));
    assert_eq!((c.earlier.valid_days, c.earlier.stop), (0, CompareStop::PreStart));
    assert!(c.later.complete());
    assert_eq!(opens, 22, "pre-start months are never opened");

    // No clock and a year without two closed predecessors never search for another pair.
    let (c, opens) = compare(None, &ledger, |_| None);
    assert_eq!((c.state, opens), (CompareState::ClockUnset, 0));
    let (c, opens) = compare(CivilDate::from_ymd(2027, 12, 31), &ledger, |_| None);
    assert_eq!((c.state, opens), (CompareState::TooEarly, 0));
}
