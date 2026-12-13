// SPDX-License-Identifier: MIT
use super::*;

fn block(month: u16, days: &[u16]) -> StatsMonth {
    let mut b = empty_stats_month(month);
    b.day_seconds[..days.len()].copy_from_slice(days);
    b.bucket_seconds[0] = days.iter().map(|&s| u32::from(s)).sum();
    b
}

fn query(
    month: u16, annual: bool, today: Option<CivilDate>, ledger: &StatsLedger,
    load: impl Fn(u16) -> Option<StatsMonth>,
) -> (Retrospective, Vec<u16>) {
    let mut r = Retrospective::default();
    let mut reads = Vec::new();
    query_retrospective_into(
        CivilDate::first_of_month(month).unwrap(), annual, today, ledger, None, false,
        &mut |m, b| {
            reads.push(m);
            let Some(value) = load(m) else { return ArchiveStatus::Absent };
            *b = value;
            ArchiveStatus::Loaded
        }, &mut r,
    );
    (r, reads)
}

#[test]
fn monthly_distinguishes_missing_zero_short_and_future_in_leap_february() {
    let feb = 2028 * 12 + 1;
    let ledger = build_ledger(feb, feb, block(feb, &[0, 59, 60, 0]), 119);
    let (r, reads) = query(feb, false, CivilDate::from_ymd(2028, 2, 4), &ledger, |_| None);
    assert!(reads.is_empty());
    assert_eq!((r.slots(), r.seconds, r.days_read), (29, 119, 1));
    assert!(r.in_progress && r.partial && r.lead.is_none());
    assert!(r.bars().eq([None, Some(59), Some(60), Some(0)]));
    let (unset, _) = query(feb, false, None, &ledger, |_| None);
    assert!(unset.clock_unset && unset.lead.is_none());
    let (rollback, _) = query(feb, false, CivilDate::from_ymd(2028, 2, 2), &ledger, |_| None);
    assert!(rollback.future_activity_seen && !rollback.available());
}

#[test]
fn monthly_scores_only_the_locked_pair_and_withholds_an_imprecise_comparison() {
    let jan = 2027 * 12;
    let today = CivilDate::from_ymd(2027, 3, 1);
    for cap in [false, true] {
        let mut days = [1800; 28];
        if cap { days[0] = u16::MAX; }
        let feb = block(jan + 1, &days);
        let total = 31 * 600 + feb.bucket_seconds[0];
        let ledger = build_ledger(jan, jan + 1, feb, total);
        let (r, reads) = query(jan + 1, false, today, &ledger, |m| Some(block(m, &[600; 31])));
        assert_eq!(reads, [jan]);
        assert_eq!(r.capped, cap);
        assert_eq!(r.lead.map(|c| c.code), (!cap).then_some(InsightCode::T1));
    }
}

#[test]
fn annual_requires_a_complete_verified_unique_peak_even_after_formatting() {
    let jan = 2027 * 12;
    let today = CivilDate::from_ymd(2028, 1, 1);
    for (extra, expected) in [(0, Some(9)), (600, None), (601, None)] {
        let make = |m| block(m, &[if m == jan + 9 { 1200 } else if m == jan + 1 { 600 + extra } else { 600 }, 600, 600, 600]);
        let total = 12 * 2400 + 600 + u32::from(extra);
        let ledger = build_ledger(jan, jan + 11, make(jan + 11), total);
        let (r, reads) = query(jan, true, today, &ledger, |m| Some(make(m)));
        assert!(reads.into_iter().eq(jan..jan + 11));
        assert_eq!(r.bars().len(), 12);
        assert_eq!((r.seconds, r.days_read, r.peak()), (total, 48, expected));
        let (gap, _) = query(jan, true, today, &ledger, |m| (m != jan + 4).then(|| make(m)));
        assert_eq!(gap.bars().nth(4), Some(None));
        assert!(gap.peak().is_none() && gap.lead.is_none() && gap.partial);
    }
}

#[test]
fn annual_keeps_elapsed_zero_spines_and_does_not_extend_a_partial_year() {
    let jan = 2028 * 12;
    let ledger = build_ledger(jan - 1, jan + 1, empty_stats_month(jan + 1), 900);
    let (r, reads) = query(jan, true, CivilDate::from_ymd(2028, 2, 29), &ledger, |m| Some(empty_stats_month(m)));
    assert_eq!(reads, [jan]);
    assert!(r.available() && r.in_progress);
    assert!(r.bars().eq([Some(0), Some(0)]));
    assert!(r.peak().is_none() && r.lead.is_none());
}

#[test]
fn retrospective_navigation_clamps_at_the_ends_and_preserves_the_selected_month() {
    let mut visit = HistoryVisit::default();
    let today = CivilDate::from_ymd(2028, 1, 1).unwrap();
    visit.observe_clock(|| stats_clock_for_day(today.day(), 10));
    visit.bind_calendar(2027 * 12, today.month_key());
    visit.observe_snapshot(7, true, Some(today), None, X3_SYSTEM_DAYS);
    let side = |v: &mut HistoryVisit, a| v.dispatch_with_input(a, false, true, X3_SYSTEM_DAYS);
    let front = |v: &mut HistoryVisit, a| v.dispatch(a, false, X3_SYSTEM_DAYS);
    assert_eq!(side(&mut visit, Action::Previous), HistoryDispatch::Repaint);
    assert_eq!(visit.view, HistoryView::Monthly);
    assert_eq!(front(&mut visit, Action::Next), HistoryDispatch::Repaint);
    assert_eq!(visit.view, HistoryView::ByBook);
    assert_eq!(front(&mut visit, Action::Next), HistoryDispatch::Ignored);
    assert_eq!(front(&mut visit, Action::Previous), HistoryDispatch::Repaint);
    assert_eq!(front(&mut visit, Action::Previous), HistoryDispatch::Repaint);
    assert_eq!(visit.view, HistoryView::Annual);
    assert_eq!(front(&mut visit, Action::Previous), HistoryDispatch::Ignored);
    assert_eq!(front(&mut visit, Action::Activate), HistoryDispatch::Repaint);
    assert_eq!(front(&mut visit, Action::Activate), HistoryDispatch::Ignored);
    assert_eq!(front(&mut visit, Action::Previous), HistoryDispatch::Repaint);
    assert_eq!(front(&mut visit, Action::Previous), HistoryDispatch::Ignored);
    assert_eq!(visit.calendar_date(), CivilDate::from_ymd(2027, 1, 1));
    assert_eq!(front(&mut visit, Action::Back), HistoryDispatch::Repaint);
    assert_eq!(front(&mut visit, Action::Next), HistoryDispatch::Repaint);
    assert_eq!(front(&mut visit, Action::Activate), HistoryDispatch::Repaint);
    assert_eq!(front(&mut visit, Action::Next), HistoryDispatch::Repaint);
    assert_eq!(side(&mut visit, Action::Previous), HistoryDispatch::Repaint);
    assert_eq!((visit.view, visit.mode), (HistoryView::Activity, HistoryMode::Views));
    assert_eq!(side(&mut visit, Action::Next), HistoryDispatch::Repaint);
    assert_eq!(visit.view, HistoryView::Monthly);
    assert_eq!(visit.calendar_date(), CivilDate::from_ymd(2027, 2, 1));
    assert_eq!(side(&mut visit, Action::Next), HistoryDispatch::Repaint);
    assert_eq!(visit.view, HistoryView::Year);
    assert_eq!(front(&mut visit, Action::Back), HistoryDispatch::LeaveToHome);
}

#[test]
fn annual_scores_calendar_halves_only_after_reconciliation() {
    let jan = 2027 * 12;
    let today = CivilDate::from_ymd(2028, 1, 1);
    let make = |m| block(m, &[if m < jan + 6 { 600 } else { 1800 }; 8]);
    for residual in [0, 1] {
        let ledger = build_ledger(jan, jan + 11, make(jan + 11), 6 * 8 * 2400 + residual);
        let (r, _) = query(jan, true, today, &ledger, |m| Some(make(m)));
        let lead = r.lead.map(|c| (c.code, c.label_a, c.label_b));
        assert_eq!(lead, (residual == 0).then_some((
            InsightCode::T1, PeriodLabel::Half(2027, 0), PeriodLabel::Half(2027, 1),
        )));
        assert!(r.peak().is_none());
    }
}

#[test]
fn unset_clock_stops_both_charts_at_the_last_known_reading() {
    let jan = 2027 * 12;
    let ledger = build_ledger(jan, jan, block(jan, &[60; 10]), 600);
    for annual in [false, true] {
        let (r, _) = query(jan, annual, None, &ledger, |_| None);
        assert_eq!(r.bars().len(), if annual { 1 } else { 10 });
        assert!(!r.partial && r.clock_unset && r.peak().is_none() && r.lead.is_none());
    }
}
