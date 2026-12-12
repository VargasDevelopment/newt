// SPDX-License-Identifier: MIT
use super::*;

#[test]
fn calendar_valid_dates_intensity_and_closed_year_archive_budget() {
    use CalendarDay::*;
    for year in [2027, 2028] {
        let jan = year * 12;
        let mut active = empty_stats_month(jan + 11);
        active.day_seconds[..7].copy_from_slice(&[59, 60, 1199, 1200, 2699, 2700, u16::MAX]);
        active.bucket_seconds[0] = active.day_seconds.iter().map(|&s| u32::from(s)).sum();
        active.pages = 3;
        let ledger = build_ledger(jan - 1, jan + 11, active, active.bucket_seconds[0]);
        let mut opened = Vec::new();
        let start = CivilDate::first_of_month(jan).unwrap();
        let today = CivilDate::from_ymd(year + 1, 1, 1);
        let calendar = HistoryCalendar::query(start, true, today, &ledger, None, |key, out| {
            opened.push(key);
            *out = empty_stats_month(key);
            ArchiveStatus::Loaded
        });
        assert_eq!(opened, (jan..jan + 11).collect::<Vec<_>>());
        assert!(calendar.allows_rings() && calendar.capped);
        assert_eq!(calendar.rows.iter().flat_map(|r| r.days()).filter(|&d| d != Blank).count(),
                   if year == 2028 { 366 } else { 365 });
        assert_eq!(calendar.rows[1].days().collect::<Vec<_>>()[28], if year == 2028 { VerifiedZero } else { Blank });
        assert_eq!(calendar.rows[1].days().collect::<Vec<_>>()[29..], [Blank; 2]);
        assert_eq!(calendar.rows[3].days().collect::<Vec<_>>()[30], Blank);
        assert_eq!(calendar.rows[11].days().collect::<Vec<_>>()[..8], [UnderMinute, Light, Light, Medium, Medium, Heavy, Heavy, VerifiedZero]);
        assert_eq!((calendar.days_read, calendar.seconds, calendar.turns), (6, active.bucket_seconds[0], 3));
    }
}

#[test]
fn calendar_keeps_partial_coverage_and_does_not_read_future_or_active_months() {
    use CalendarDay::*;
    let jan = 2028 * 12;
    let mut active = empty_stats_month(jan + 4);
    active.day_seconds[0] = 60;
    active.bucket_seconds[0] = 60;
    let ledger = build_ledger(jan, jan + 4, active, 120);
    let today = CivilDate::from_ymd(2028, 5, 2);
    let start = CivilDate::first_of_month(jan).unwrap();
    let mut opened = Vec::new();
    let calendar = HistoryCalendar::query(start, true, today, &ledger, None, |key, out| {
        opened.push(key);
        *out = empty_stats_month(key);
        match key - jan {
            0 => { out.day_seconds[2] = 60; out.bucket_seconds[0] = 60; ArchiveStatus::Loaded }
            1 => ArchiveStatus::Absent,
            2 => ArchiveStatus::Corrupt,
            _ => { out.day_seconds[30] = 1; ArchiveStatus::Loaded } // Impossible April 31.
        }
    });
    assert_eq!(opened, [jan, jan + 1, jan + 2, jan + 3]);
    assert_eq!(calendar.rows[0].days().collect::<Vec<_>>()[..4], [PreStart, PreStart, Light, VerifiedZero]);
    assert_eq!(calendar.rows[1].days().collect::<Vec<_>>()[28..], [Missing, Blank, Blank]);
    assert_eq!(calendar.rows[2].days().collect::<Vec<_>>()[0], Missing);
    assert_eq!(calendar.rows[3].days().collect::<Vec<_>>()[29..], [Missing, Blank]);
    assert_eq!(calendar.rows[4].days().collect::<Vec<_>>()[..3], [Light, VerifiedZero, Blank]);
    assert_eq!(calendar.rows[5].days().collect::<Vec<_>>(), [Blank; 31]);
    assert_eq!((calendar.coverage.absent_months, calendar.coverage.corrupt_months), (1, 2));
    assert!(calendar.partial && calendar.in_progress() && !calendar.allows_rings());
    let may = CivilDate::first_of_month(jan + 4).unwrap();
    let month = HistoryCalendar::query(may, false, today, &ledger, None, |_, _| panic!("active month read"));
    assert_eq!(month.rows[4].days().collect::<Vec<_>>(), calendar.rows[4].days().collect::<Vec<_>>());
    assert_eq!((month.seconds, month.days_read), (60, 1));
}

#[test]
fn landing_uses_current_year_once_and_only_continues_for_sparse_history() {
    let jan = 2028 * 12;
    let today = CivilDate::from_ymd(2028, 3, 10).unwrap();
    for days in [3, 4] {
        let mut active = empty_stats_month(jan + 2);
        active.day_seconds[..days].fill(60);
        active.bucket_seconds[0] = days as u32 * 60;
        let ledger = build_ledger(jan - 1, jan + 2, active, active.bucket_seconds[0]);
        let mut opened = Vec::new();
        let overview = query_history_overview(&ledger, stats_clock_for_day(today.day(), 10),
            |key, out| {
                opened.push(key);
                *out = empty_stats_month(key);
                ArchiveStatus::Loaded
            }, None, ArchiveStatus::Absent, true);
        if days == 4 {
            assert_eq!(opened, [jan + 1, jan]);
            let HistoryOverview::Year(year) = overview else { panic!("expected Year") };
            let explicit = HistoryCalendar::query(today, true, Some(today), &ledger, None, |key, out| {
                *out = empty_stats_month(key);
                ArchiveStatus::Loaded
            });
            assert_eq!(year, explicit);
            assert_eq!(year.days_read, 4);
            assert!(!year.allows_rings());
        } else {
            assert!(matches!(overview, HistoryOverview::AllTime(_)));
            assert_eq!(opened, [jan + 1, jan, jan - 1]);
        }
    }
}

#[test]
fn calendar_dates_clamp_without_losing_month_and_toggle_only_when_complete() {
    let mut visit = HistoryVisit::default();
    let end = CivilDate::from_ymd(2029, 2, 10).unwrap();
    visit.observe_clock(|| stats_clock_for_day(end.day(), 10));
    visit.bind_calendar(2027 * 12 + 5, 2029 * 12 + 1);
    visit.observe_snapshot(1, true, Some(end), None, 35);
    let press = |v: &mut HistoryVisit, a| v.dispatch(a, false, 35);
    use Action::{Activate, Back, Next, Previous};
    use HistoryDispatch::{Ignored, Repaint};
    assert_eq!(press(&mut visit, Previous), Repaint);
    assert_eq!(visit.view, HistoryView::Year);
    assert_eq!(press(&mut visit, Activate), Repaint);
    assert_eq!(press(&mut visit, Activate), Ignored);
    assert_eq!(press(&mut visit, Next), Ignored);
    assert_eq!(press(&mut visit, Previous), Repaint);
    let mut calendar = HistoryCalendar::new(visit.calendar_date().unwrap(), true, Some(end));
    calendar.coverage.loaded_months = 12;
    visit.show_calendar(&calendar, 35);
    for expected in [true, false, true] {
        assert_eq!(press(&mut visit, Activate), Repaint);
        assert_eq!(visit.rings(), expected);
    }
    calendar.partial = true;
    visit.show_calendar(&calendar, 35);
    assert!(!visit.rings() && !visit.can_toggle());
    assert_eq!(press(&mut visit, Previous), Repaint);
    assert_eq!(visit.calendar_date().unwrap().ymd(), (2027, 6, 1));
    assert_eq!(press(&mut visit, Previous), Ignored);
    assert_eq!(press(&mut visit, Next), Repaint);
    assert_eq!(visit.calendar_date().unwrap().ymd(), (2028, 2, 1));
    for key in [Back, Previous, Activate, Previous, Previous] {
        assert_eq!(press(&mut visit, key), Repaint);
    }
    assert_eq!(visit.calendar_date().unwrap().ymd(), (2027, 12, 1));
    assert_eq!(press(&mut visit, Next), Repaint);
    assert_eq!(visit.anchor.anchor_end().unwrap().ymd(), (2028, 1, 31));
    for key in [Back, Previous, Activate] { assert_eq!(press(&mut visit, key), Repaint); }
    assert_eq!(visit.view, HistoryView::Days);
    assert!(visit.can_step_later());
    let mut steps = 0;
    while visit.can_step_later() {
        assert_eq!(press(&mut visit, Next), Repaint);
        steps += 1;
        assert!(steps <= 11);
    }
    assert_eq!(visit.anchor.resolve(None, 35).unwrap().end, end);
    for _ in 0..steps { assert_eq!(press(&mut visit, Previous), Repaint); }
    assert_eq!(visit.anchor.resolve(None, 35).unwrap().end.ymd(), (2028, 1, 31));
}

#[test]
fn calendar_rejects_conflicting_time_or_turns_even_for_a_closed_year() {
    let jan = 2027 * 12;
    let active = empty_stats_month(jan + 11);
    let ledger = build_ledger(jan - 1, jan + 11, active, 60);
    let start = CivilDate::first_of_month(jan).unwrap();
    for (seconds, pages) in [(61, 0), (60, 1)] {
        let calendar = HistoryCalendar::query(start, true, start.shift_year(1), &ledger, None, |key, out| {
            *out = empty_stats_month(key);
            if key == jan {
                out.day_seconds[0] = seconds;
                out.bucket_seconds[0] = u32::from(seconds);
                out.pages = pages;
            }
            ArchiveStatus::Loaded
        });
        assert!(calendar.inconsistent_totals && !calendar.allows_rings());
    }
}

#[test]
fn unset_calendar_ends_at_last_observed_activity() {
    let march = 2027 * 12 + 2;
    let mut active = empty_stats_month(march);
    active.day_seconds[5] = 60;
    active.bucket_seconds[0] = 60;
    let ledger = build_ledger(march - 2, march, active, 60);
    let date = CivilDate::first_of_month(march).unwrap();
    for annual in [false, true] {
        let calendar = HistoryCalendar::query(date, annual, None, &ledger, None, |_, _| ArchiveStatus::Absent);
        assert_eq!(calendar.rows[2].days().nth(4), Some(CalendarDay::VerifiedZero));
        assert_eq!(calendar.rows[2].days().nth(5), Some(CalendarDay::Light));
        assert!(calendar.rows[2].days().skip(6).all(|d| d == CalendarDay::Blank));
        assert!(calendar.rows[3..].iter().flat_map(|r| r.days()).all(|d| d == CalendarDay::Blank));
        assert!(!calendar.allows_rings());
    }
}
