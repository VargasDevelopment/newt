// SPDX-License-Identifier: MIT
extern crate std;
use self::std::vec::Vec;
use crate::{
    app::Action,
    reading_history::*,
    reading_stats::*,
    stats_clock::{StatsClock, stats_clock_for_day},
    stats_graph_data::StatsDayKind,
};

fn query_history_summary(
    ledger: &StatsLedger, clock: StatsClock, load: impl FnMut(u16, &mut StatsMonth) -> ArchiveStatus,
    cross: Option<&CrossInkHistory>, import: ArchiveStatus,
) -> HistorySummary {
    let HistoryOverview::AllTime(summary) = query_history_overview(ledger, clock, load, cross, import, false)
        else { panic!("explicit All time must never choose Year") };
    summary
}

fn build_ledger(oldest: u16, newest: u16, active: StatsMonth, total_seconds: u32) -> StatsLedger {
    let mut bytes = [0u8; LEDGER_BYTES];
    bytes[..4].copy_from_slice(&LEDGER_MAGIC.to_le_bytes());
    bytes[4] = 1;
    bytes[12..14].copy_from_slice(&oldest.to_le_bytes());
    bytes[14..16].copy_from_slice(&newest.to_le_bytes());
    bytes[16..20].copy_from_slice(&total_seconds.to_le_bytes());
    bytes[20..24].copy_from_slice(&active.pages.to_le_bytes());
    let sessions = u32::from(total_seconds != 0);
    bytes[24..28].copy_from_slice(&sessions.to_le_bytes());
    bytes[30..32].copy_from_slice(&active.month.to_le_bytes());
    bytes[88..90].copy_from_slice(&PERMILLE_UNKNOWN.to_le_bytes());
    bytes[92..96].copy_from_slice(&active.pages.to_le_bytes());
    for (i, &b) in active.bucket_seconds.iter().enumerate() {
        bytes[96 + 4 * i..100 + 4 * i].copy_from_slice(&b.to_le_bytes());
    }
    for (i, &d) in active.day_seconds.iter().enumerate() {
        bytes[112 + 2 * i..114 + 2 * i].copy_from_slice(&d.to_le_bytes());
    }
    let crc = crate::wire::fnv1a(&bytes[..LEDGER_BYTES - 4]);
    bytes[LEDGER_BYTES - 4..].copy_from_slice(&crc.to_le_bytes());
    let mut state = StatsState::Unseeded;
    assert!(decode_ledger(&bytes, &mut state), "valid ledger fixture");
    *state.seeded().unwrap()
}

fn cross_ink_on(day: u16, seconds: u32) -> CrossInkHistory {
    let mut days = [0u8; 92];
    days[0] = 1;
    CrossInkHistory {
        seconds,
        sessions: 2,
        pages: 20,
        finished: 1,
        longest_streak: 1,
        newest_day: u32::from(day),
        days,
        ..CrossInkHistory::default()
    }
}

#[test]
fn explicit_window_widths_and_checked_civil_dates() {
    assert_eq!(system_history_days(false), 35);
    assert_eq!(system_history_days(true), 28);
    assert_eq!((X3_SYSTEM_DAYS, A4_SYSTEM_DAYS), (35, 28));

    for invalid in [DAY_UNSET, FIRST_DAY - 1, LAST_DAY + 1, DAY_UNDATED, DAY_UNKNOWN] {
        assert_eq!(CivilDate::from_day(invalid), None);
    }
    assert_eq!(CivilDate::from_ymd(2025, 12, 31), None);
    assert_eq!(CivilDate::from_ymd(2100, 1, 1), None);
    assert_eq!(CivilDate::from_ymd(2026, 2, 29), None);
    assert_eq!(CivilDate::from_ymd(2026, 4, 31), None);
    assert_eq!(CivilDate::from_ymd(2026, 0, 1), None);
    assert_eq!(CivilDate::from_ymd(2026, 13, 1), None);

    let leap = CivilDate::from_ymd(2028, 2, 29).unwrap();
    assert_eq!(leap.ymd(), (2028, 2, 29));
    assert_eq!(leap.shift_year(-1).unwrap().ymd(), (2027, 2, 28));
    assert_eq!(leap.shift_year(1).unwrap().ymd(), (2029, 2, 28));
    let jan31 = CivilDate::from_ymd(2026, 1, 31).unwrap();
    assert_eq!(jan31.shift_month(1).unwrap().ymd(), (2026, 2, 28));
    assert_eq!(jan31.shift_month(-1), None);
    assert_eq!(CivilDate::MIN.checked_sub_days(1), None);
    assert_eq!(CivilDate::MAX.checked_add_days(1), None);
}

#[test]
fn bounded_reversible_window_steps_never_wrap_and_shorten_at_domain_start() {
    let oldest = CivilDate::from_ymd(2026, 1, 11).unwrap();
    let newest = CivilDate::from_ymd(2026, 4, 11).unwrap();

    let mut a4 = DaysWindowAnchor::new(Some(newest));
    let mut seen_a4 = Vec::new();
    seen_a4.push(a4.resolve(Some(oldest), A4_SYSTEM_DAYS).unwrap());
    for _ in 0..3 {
        assert!(a4.step_earlier(Some(oldest), A4_SYSTEM_DAYS));
        seen_a4.push(a4.resolve(Some(oldest), A4_SYSTEM_DAYS).unwrap());
    }
    assert!(!a4.step_earlier(Some(oldest), A4_SYSTEM_DAYS));
    assert!(!seen_a4[3].has_earlier);
    assert!(seen_a4[3].has_later);
    assert_eq!(seen_a4[3].end.ymd(), (2026, 1, 17));
    assert_eq!(seen_a4[3].count, 17);
    assert_eq!(seen_a4[3].end.checked_sub_days(u16::from(seen_a4[3].count) - 1), Some(CivilDate::MIN));

    for expected in seen_a4[..3].iter().rev() {
        assert!(a4.step_later(Some(oldest), A4_SYSTEM_DAYS));
        assert_eq!(a4.resolve(Some(oldest), A4_SYSTEM_DAYS).unwrap(), *expected);
    }
    assert!(!a4.step_later(Some(oldest), A4_SYSTEM_DAYS));

    let mut x3 = DaysWindowAnchor::new(Some(newest));
    assert_eq!(x3.resolve(Some(oldest), X3_SYSTEM_DAYS).unwrap().count, 35);
    assert!(x3.step_earlier(Some(oldest), X3_SYSTEM_DAYS));
    assert!(x3.step_earlier(Some(oldest), X3_SYSTEM_DAYS));
    assert!(!x3.step_earlier(Some(oldest), X3_SYSTEM_DAYS));
    let earliest_x3 = x3.resolve(Some(oldest), X3_SYSTEM_DAYS).unwrap();
    assert_eq!(earliest_x3.end.ymd(), (2026, 1, 31));
    assert_eq!(earliest_x3.count, 31);
    assert!(x3.step_later(Some(oldest), X3_SYSTEM_DAYS));
    assert!(x3.step_later(Some(oldest), X3_SYSTEM_DAYS));
    assert_eq!(x3.resolve(Some(oldest), X3_SYSTEM_DAYS).unwrap().end, newest);
}

#[test]
fn verified_zero_vs_absent_corrupt_unavailable_and_newer_archives() {
    let mut jan = empty_stats_month(24312);
    jan.day_seconds[10] = 600;
    jan.bucket_seconds[0] = 600;
    let mut apr = empty_stats_month(24315);
    apr.day_seconds[10] = 900;
    apr.bucket_seconds[2] = 900;
    let ledger = build_ledger(24312, 24315, apr, 1500);
    let today = CivilDate::from_ymd(2026, 4, 11).unwrap();
    let clock = stats_clock_for_day(today.day(), 20);

    for (mar_status, expected_mar) in [
        (ArchiveStatus::Absent, DayEvidence::AbsentArchive),
        (ArchiveStatus::Corrupt, DayEvidence::UnreadableArchive),
        (ArchiveStatus::Unavailable, DayEvidence::UnreadableArchive),
        (ArchiveStatus::Unsupported, DayEvidence::NewerArchive),
    ] {
        let mut opens = Vec::new();
        let query = DaysQuery {
            clock,
            cross_ink: &CrossInkHistory::default(),
            weekdays: &[0; 7],
            import_status: ArchiveStatus::Absent,
            anchor: DaysWindowAnchor::new(Some(today)),
            cached_oldest: None,
            count: X3_SYSTEM_DAYS,
        };
        let (days, oldest, _) = query_history_days(&ledger, &query, |m, out| {
            opens.push(m);
            match m {
                24312 => { *out = jan; ArchiveStatus::Loaded }
                24313 => ArchiveStatus::Absent,
                24314 => mar_status,
                _ => ArchiveStatus::Absent,
            }
        });
        assert_eq!(oldest, CivilDate::from_ymd(2026, 1, 11));
        assert_eq!(days.graph.count, 35);
        assert_eq!(opens, [24312, 24314]);
        assert_eq!(days.missing_days, 24);
        assert_eq!(days.covered_days, 11);
        for slot in 0..24 {
            assert_eq!(days.evidence[slot], expected_mar, "slot {slot}");
            assert_ne!(days.evidence[slot], DayEvidence::VerifiedZero);
            assert_eq!(days.graph.kinds[slot], StatsDayKind::Unrecorded);
        }
        for slot in 24..34 {
            assert_eq!(days.evidence[slot], DayEvidence::VerifiedZero, "slot {slot}");
            assert_eq!(days.graph.kinds[slot], StatsDayKind::Timed);
        }
        assert_eq!(days.evidence[34], DayEvidence::Measured);
        assert_eq!(days.graph.seconds[34], 900);
        assert_eq!(size_of::<DayEvidence>(), 1);
    }

    // Partial coverage window (Jan 18..Feb 14) on Jan-only ledger opened in April.
    let jan_only = build_ledger(24312, 24312, jan, 600);
    let feb_mar_q = DaysQuery {
        clock,
        cross_ink: &CrossInkHistory::default(),
        weekdays: &[0; 7],
        import_status: ArchiveStatus::Absent,
        anchor: DaysWindowAnchor::new(CivilDate::from_ymd(2026, 3, 14)),
        cached_oldest: CivilDate::from_ymd(2026, 1, 11),
        count: A4_SYSTEM_DAYS,
    };
    let (feb_mar, _, _) = query_history_days(&jan_only, &feb_mar_q, |_, _| ArchiveStatus::Absent);
    assert_eq!((feb_mar.covered_days, feb_mar.missing_days), (0, 28));
    assert_eq!(feb_mar.coverage.absent_months, 2);
    let jan_feb_q = DaysQuery {
        anchor: DaysWindowAnchor::new(CivilDate::from_ymd(2026, 2, 14)),
        ..feb_mar_q
    };
    let (jan_feb, _, _) = query_history_days(&jan_only, &jan_feb_q, |_, _| ArchiveStatus::Absent);
    assert_eq!((jan_feb.covered_days, jan_feb.missing_days), (14, 14));
    assert_eq!(jan_feb.coverage.absent_months, 1);
    assert_eq!(jan_feb.coverage.first_missing_month, 24313);
}

#[test]
fn all_time_requires_real_coverage_for_undated_post_newest_and_partial_first_month() {
    let clock_apr10 = stats_clock_for_day(CivilDate::from_ymd(2026, 4, 10).unwrap().day(), 14);

    // Undated ledger (total_seconds > 0, no dated months) must NOT certify Today/Week/Streaks.
    let undated = build_ledger(MONTH_NONE, MONTH_NONE, StatsMonth::default(), 900);
    let u = query_history_summary(&undated, clock_apr10, |_, _| ArchiveStatus::Absent, None, ArchiveStatus::Absent);
    assert!(!u.today_verified && !u.week_verified && !u.streaks_verified);

    // January-only ledger opened in April must NOT certify April Today/Week/Streaks as zero
    // (with clean reconciled January buckets so the post-newest coverage guard itself is isolated).
    let mut jan = empty_stats_month(24312);
    jan.day_seconds[10] = 600;
    jan.bucket_seconds = [600, 0, 0, 0];
    let jan_only = build_ledger(24312, 24312, jan, 600);
    let j = query_history_summary(&jan_only, clock_apr10, |_, _| ArchiveStatus::Absent, None, ArchiveStatus::Absent);
    assert!(j.coverage.is_complete() && j.coverage.loaded_months == 1);
    assert!(!j.today_verified && !j.week_verified && !j.streaks_verified);

    // Partial first month: started reading Apr 5 -> on Apr 10 (6 days), Today verified, Last 7 NOT.
    let mut apr = empty_stats_month(24315);
    apr.day_seconds[4] = 600; // 5 Apr
    apr.bucket_seconds = [600, 0, 0, 0];
    let partial = build_ledger(24315, 24315, apr, 600);
    let p6 = query_history_summary(&partial, clock_apr10, |_, _| ArchiveStatus::Absent, None, ArchiveStatus::Absent);
    assert!(p6.today_verified);
    assert!(!p6.week_verified, "only 6 days since first record");
    assert_eq!(p6.first_observed_day, CivilDate::from_ymd(2026, 4, 5).unwrap().day());

    // On Apr 11 (7 days Apr 5..=Apr 11) with reconciled buckets, Last 7 days and streaks ARE verified.
    let clock_apr11 = stats_clock_for_day(CivilDate::from_ymd(2026, 4, 11).unwrap().day(), 14);
    let p7 = query_history_summary(&partial, clock_apr11, |_, _| ArchiveStatus::Absent, None, ArchiveStatus::Absent);
    assert!(p7.today_verified && p7.week_verified && p7.streaks_verified);

    // Imported time under a minute marks no day, but none falls after the
    // import's newest day: a newest day in the week withholds its total.
    let sub_minute = |day: u16| CrossInkHistory {
        seconds: 30, newest_day: u32::from(day), origin: ImportOrigin::CrossPoint, ..CrossInkHistory::default()
    };
    for (newest, week) in [((2026, 4, 9), false), ((2026, 4, 4), true)] {
        let cross = sub_minute(CivilDate::from_ymd(newest.0, newest.1, newest.2).unwrap().day());
        let s = query_history_summary(&partial, clock_apr11, |_, _| ArchiveStatus::Absent, Some(&cross), ArchiveStatus::Loaded);
        assert_eq!((s.today_verified, s.week_verified), (true, week), "imported time ending {newest:?}");
    }

    // CrossPoint keeps no lifetime streak: once its window starts after Stats
    // begin, an older streak may have left it, so no streak is certified.
    let feb10 = CivilDate::from_ymd(2028, 2, 10).unwrap().day();
    let mut feb = empty_stats_month(24337);
    feb.day_seconds[9] = 600;
    feb.bucket_seconds = [600, 0, 0, 0];
    let late = build_ledger(24337, 24337, feb, 600);
    for (newest, origin, streaks) in [
        (feb10, ImportOrigin::CrossPoint, false),
        (feb10, ImportOrigin::Both, false),
        (feb10, ImportOrigin::CrossInk, true),
        (FIRST_DAY + 729, ImportOrigin::CrossPoint, true),
        (FIRST_DAY + 730, ImportOrigin::CrossPoint, false),
    ] {
        let mut cross = CrossInkHistory { seconds: 120, sessions: 2, newest_day: u32::from(newest), origin, ..CrossInkHistory::default() };
        cross.days[0] = 1;
        let s = query_history_summary(&late, stats_clock_for_day(feb10, 14), |_, _| ArchiveStatus::Absent, Some(&cross), ArchiveStatus::Loaded);
        assert_eq!(s.streaks_verified, streaks, "{origin:?} import ending {newest}");
    }

    // Unexplained 59-second lifetime residual (total=659 vs buckets=600) blocks streaks_verified!
    let residual = build_ledger(24315, 24315, apr, 659);
    let r = query_history_summary(&residual, clock_apr11, |_, _| ArchiveStatus::Absent, None, ArchiveStatus::Absent);
    assert!(!r.streaks_verified, "unexplained lifetime residual must withhold verified streaks");

    // Buckets exceeding lifetime total is an accounting contradiction -> withholds all verified rows.
    let over = build_ledger(24315, 24315, apr, 500);
    let o = query_history_summary(&over, clock_apr11, |_, _| ArchiveStatus::Absent, None, ArchiveStatus::Absent);
    assert!(!o.today_verified && !o.week_verified && !o.streaks_verified);

    // First 3 days of month (Apr 1..Apr 3, visited == 3 < 7): Last 7 days must NOT be verified!
    let mut apr1 = empty_stats_month(24315);
    apr1.day_seconds[0] = 600;
    apr1.bucket_seconds = [600, 0, 0, 0];
    let early = build_ledger(24315, 24315, apr1, 600);
    let clock_apr3 = stats_clock_for_day(CivilDate::from_ymd(2026, 4, 3).unwrap().day(), 14);
    let p3 = query_history_summary(&early, clock_apr3, |_, _| ArchiveStatus::Absent, None, ArchiveStatus::Absent);
    assert!(p3.today_verified);
    assert!(!p3.week_verified, "visited < 7 must not verify Last 7 days");

    // Uncapped daily vs monthly bucket contradiction (600 lifetime & bucket vs 900 daily) must NOT certify
    // on All time OR produce 15-minute totals / longest day on Days!
    let mut bad_daily = empty_stats_month(24315);
    bad_daily.day_seconds[9] = 900;
    bad_daily.bucket_seconds = [600, 0, 0, 0];
    let bad_daily_ledger = build_ledger(24315, 24315, bad_daily, 600);
    let bd = query_history_summary(&bad_daily_ledger, clock_apr10, |_, _| ArchiveStatus::Absent, None, ArchiveStatus::Absent);
    assert!(!bd.today_verified && !bd.week_verified && !bd.streaks_verified && bd.coverage.has_errors());
    let (bd_days, _, _) = query_history_days(&bad_daily_ledger, &DaysQuery {
        clock: clock_apr10, cross_ink: &CrossInkHistory::default(), weekdays: &[0; 7],
        import_status: ArchiveStatus::Absent, anchor: DaysWindowAnchor::default(),
        cached_oldest: None, count: A4_SYSTEM_DAYS,
    }, |_, _| ArchiveStatus::Absent);
    assert!(bd_days.coverage.has_errors());
    assert_eq!((bd_days.total_native_seconds, bd_days.longest_seconds), (0, 0));

    // Unset-clock All time STILL collects archive coverage (surfaces missing February/March).
    let mut jan_c = empty_stats_month(24312);
    jan_c.day_seconds[10] = 600;
    jan_c.bucket_seconds = [600, 0, 0, 0];
    let mut apr_c = empty_stats_month(24315);
    apr_c.day_seconds[10] = 600;
    apr_c.bucket_seconds = [600, 0, 0, 0];
    let gap_ledger = build_ledger(24312, 24315, apr_c, 1200);
    let unset_cov = query_history_summary(
        &gap_ledger, StatsClock::default(),
        |m, out| if m == 24312 { *out = jan_c; ArchiveStatus::Loaded } else { ArchiveStatus::Absent },
        None, ArchiveStatus::Absent,
    );
    assert_eq!((unset_cov.coverage.loaded_months, unset_cov.coverage.absent_months, unset_cov.coverage.first_missing_month), (2, 2, 24313));
}

#[test]
fn single_pass_summary_and_periods_preserve_authoritative_total_and_raw_residuals() {
    let mut jan = empty_stats_month(24312);
    jan.day_seconds[10] = 600;
    jan.bucket_seconds = [600, 0, 0, 0];
    let mut apr = empty_stats_month(24315);
    apr.day_seconds[10] = 900;
    apr.bucket_seconds = [0, 0, 900, 0];
    let ledger = build_ledger(24312, 24315, apr, 2400);
    let clock = stats_clock_for_day(CivilDate::from_ymd(2026, 4, 11).unwrap().day(), 20);

    let mut summary_opens = Vec::new();
    let summary = query_history_summary(
        &ledger, clock,
        |m, out| {
            summary_opens.push(m);
            if m == 24312 { *out = jan; ArchiveStatus::Loaded } else { ArchiveStatus::Absent }
        },
        None, ArchiveStatus::Absent,
    );
    assert_eq!(summary_opens, [24314, 24313, 24312]);
    assert!(summary.today_verified && summary.week_verified && !summary.streaks_verified);

    // Partial coverage (2400s lifetime vs 1500s attributed): keeps authoritative_total separate!
    let mut period_opens = Vec::new();
    let periods = query_history_periods(
        &ledger, clock,
        |m, out| {
            period_opens.push(m);
            if m == 24312 { *out = jan; ArchiveStatus::Loaded } else { ArchiveStatus::Absent }
        },
        &[0; 4], 0, None, ArchiveStatus::Absent, ledger.total_seconds(),
    );
    assert_eq!(period_opens, [24312, 24313, 24314]);
    assert_eq!((periods.authoritative_total, periods.attributed_total), (2400, 1500));
    assert!(!periods.exact_unknown_supported && periods.graph.unknown_seconds == 0);

    // 1..59s residual under incomplete coverage must ALSO mark exact_unknown_supported = false!
    let tiny_gap = build_ledger(24312, 24315, apr, 1530);
    let sub_min = query_history_periods(
        &tiny_gap, clock,
        |m, out| if m == 24312 { *out = jan; ArchiveStatus::Loaded } else { ArchiveStatus::Absent },
        &[0; 4], 0, None, ArchiveStatus::Absent, tiny_gap.total_seconds(),
    );
    assert!(!sub_min.exact_unknown_supported);

    // Bucket sum exceeding authoritative total must be flagged!
    let overflow = query_history_periods(
        &ledger, clock,
        |m, out| if m == 24312 { *out = jan; ArchiveStatus::Loaded } else { ArchiveStatus::Absent },
        &[0; 4], 0, None, ArchiveStatus::Absent, 1200,
    );
    assert!(overflow.bucket_exceeds_total && !overflow.exact_unknown_supported);

    // Unbucketed CrossInk seconds must NOT conceal a native bucket > native lifetime contradiction!
    let mut over_native = empty_stats_month(24315);
    over_native.day_seconds[10] = 900;
    over_native.bucket_seconds = [900, 0, 0, 0];
    let bad_nat = build_ledger(24315, 24315, over_native, 600);
    let ci_unbucketed = cross_ink_on(CivilDate::from_ymd(2026, 4, 11).unwrap().day(), 600);
    let masked = query_history_periods(
        &bad_nat, clock, |_, _| ArchiveStatus::Absent, &[0; 4], 600,
        Some(&ci_unbucketed), ArchiveStatus::Loaded, 1200,
    );
    assert!(masked.bucket_exceeds_total && !masked.exact_unknown_supported && masked.graph.unknown_seconds == 0);
    // Merged CrossPoint time must NOT conceal CrossInk buckets past CrossInk's own lifetime (900 > 600).
    let clean_nat = build_ledger(MONTH_NONE, MONTH_NONE, StatsMonth::default(), 0);
    let merged = CrossInkHistory { origin: ImportOrigin::Both, ..cross_ink_on(CivilDate::from_ymd(2026, 4, 11).unwrap().day(), 1200) };
    let over_ink = query_history_periods(
        &clean_nat, clock, |_, _| ArchiveStatus::Absent, &[900, 0, 0, 0], 600,
        Some(&merged), ArchiveStatus::Loaded, 1200,
    );
    assert!(over_ink.bucket_exceeds_total && over_ink.graph.unknown_seconds == 0);
    // Days also rejects months whose daily/bucket total exceeds ledger lifetime seconds (900 > 600).
    let (bad_days, _, _) = query_history_days(&bad_nat, &DaysQuery {
        clock, cross_ink: &CrossInkHistory::default(), weekdays: &[0; 7],
        import_status: ArchiveStatus::Absent, anchor: DaysWindowAnchor::default(),
        cached_oldest: None, count: A4_SYSTEM_DAYS,
    }, |_, _| ArchiveStatus::Absent);
    assert!(bad_days.inconsistent_totals);
    assert_eq!((bad_days.total_native_seconds, bad_days.longest_seconds, bad_days.longest_slot), (0, 0, u8::MAX));

    // Trustworthy Unknown-only (900s undated native, no dated months) sets unknown_seconds = 900 & exact_unknown_supported.
    let undated = build_ledger(MONTH_NONE, MONTH_NONE, StatsMonth::default(), 900);
    let unk_only = query_history_periods(
        &undated, clock, |_, _| ArchiveStatus::Absent, &[0; 4], 0, None, ArchiveStatus::Absent, 900,
    );
    assert!(unk_only.exact_unknown_supported && unk_only.graph.unknown_seconds == 900);

    // Complete coverage makes undated residual trustworthy in Unknown.
    let complete = query_history_periods(
        &ledger, clock,
        |m, out| { *out = if m == 24312 { jan } else { empty_stats_month(m) }; ArchiveStatus::Loaded },
        &[0; 4], 0, None, ArchiveStatus::Absent, ledger.total_seconds(),
    );
    assert!(complete.exact_unknown_supported && complete.graph.unknown_seconds == 900);
}

#[test]
fn unset_clock_days_opens_each_archive_at_most_once_on_open_and_paging() {
    // Active month is Jan 2026; Feb and Mar are archived (Mar 11 latest stored day).
    let mut jan = empty_stats_month(24312);
    jan.day_seconds[10] = 600;
    jan.bucket_seconds = [600, 0, 0, 0];
    let mut feb = empty_stats_month(24313);
    feb.day_seconds[15] = 600;
    feb.bucket_seconds = [600, 0, 0, 0];
    let mut mar = empty_stats_month(24314);
    mar.day_seconds[10] = 900;
    mar.bucket_seconds = [900, 0, 0, 0];
    let ledger = build_ledger(24312, 24314, jan, 2100);

    let mut opens = Vec::new();
    let q1 = DaysQuery {
        clock: StatsClock::default(),
        cross_ink: &CrossInkHistory::default(),
        weekdays: &[0; 7],
        import_status: ArchiveStatus::Absent,
        anchor: DaysWindowAnchor::default(),
        cached_oldest: None,
        count: A4_SYSTEM_DAYS,
    };
    let (d1, oldest, anchor_end) = query_history_days(&ledger, &q1, |m, out| {
        opens.push(m);
        *out = if m == 24313 { feb } else { mar };
        ArchiveStatus::Loaded
    });
    assert_eq!(anchor_end, CivilDate::from_ymd(2026, 3, 11));
    assert_eq!(d1.graph.last_day, CivilDate::from_ymd(2026, 3, 11).unwrap().day());
    // Mar opened ONCE (discovery + window reuse from 3-slot cache), Feb opened ONCE, Jan active (0).
    assert_eq!(opens, [24314, 24313]);

    // Stepping Earlier reuses the discovered anchor and does NOT reopen March!
    let mut anchor = DaysWindowAnchor::new(anchor_end);
    assert!(anchor.step_earlier(oldest, A4_SYSTEM_DAYS));
    let mut page_opens = Vec::new();
    let q2 = DaysQuery { anchor, cached_oldest: oldest, ..q1 };
    let _ = query_history_days(&ledger, &q2, |m, out| {
        page_opens.push(m);
        *out = if m == 24313 { feb } else { mar };
        ArchiveStatus::Loaded
    });
    assert_eq!(page_opens, [24313], "paging earlier must not reopen newest_month");
}

#[test]
fn clock_rollback_and_import_errors_propagate_across_all_three_views() {
    let mut apr = empty_stats_month(24315);
    apr.day_seconds[4] = 300; // 5 Apr (today)
    apr.day_seconds[7] = 600; // 8 Apr (future!)
    apr.bucket_seconds = [900, 0, 0, 0];
    let ledger = build_ledger(24315, 24315, apr, 900);
    let clock = stats_clock_for_day(CivilDate::from_ymd(2026, 4, 5).unwrap().day(), 12);

    let summary = query_history_summary(&ledger, clock, |_, _| ArchiveStatus::Absent, None, ArchiveStatus::Absent);
    assert!(summary.future_activity_seen && !summary.today_verified && !summary.streaks_verified);
    assert_eq!(summary.summary.longest_streak, 1);

    // Days detects future activity even when paging earlier to March!
    let days_q = DaysQuery {
        clock,
        cross_ink: &CrossInkHistory::default(),
        weekdays: &[0; 7],
        import_status: ArchiveStatus::Absent,
        anchor: DaysWindowAnchor::new(CivilDate::from_ymd(2026, 3, 20)),
        cached_oldest: CivilDate::from_ymd(2026, 3, 1),
        count: A4_SYSTEM_DAYS,
    };
    let (days, _, _) = query_history_days(&ledger, &days_q, |_, _| ArchiveStatus::Absent);
    assert!(days.future_activity_seen);

    // Time of day excludes future-contaminated month while retaining lifetime authoritative_total!
    let periods = query_history_periods(
        &ledger, clock, |_, _| ArchiveStatus::Absent, &[0; 4], 0, None, ArchiveStatus::Absent, 900,
    );
    assert!(periods.future_activity_seen);
    assert_eq!((periods.authoritative_total, periods.attributed_total), (900, 0));
    assert!(!periods.exact_unknown_supported);

    // Future CrossInk mark triggers rollback across all three views!
    let clean = build_ledger(24315, 24315, empty_stats_month(24315), 0);
    let future_ci = cross_ink_on(CivilDate::from_ymd(2026, 4, 8).unwrap().day(), 600);
    let ci_sum = query_history_summary(&clean, clock, |_, _| ArchiveStatus::Absent, Some(&future_ci), ArchiveStatus::Loaded);
    assert!(ci_sum.future_activity_seen && !ci_sum.streaks_verified);
    let ci_per = query_history_periods(&clean, clock, |_, _| ArchiveStatus::Absent, &[600, 0, 0, 0], 600, Some(&future_ci), ArchiveStatus::Loaded, 600);
    assert!(ci_per.future_activity_seen && ci_per.attributed_total == 0);

    // Unreadable CrossInk import status is preserved, withholds verification, and changes revision!
    let rev_absent = snapshot_revision(&clean, None, ArchiveStatus::Absent);
    let rev_corrupt = snapshot_revision(&clean, None, ArchiveStatus::Corrupt);
    assert_ne!(rev_absent, rev_corrupt);
    let err_sum = query_history_summary(&clean, clock, |_, _| ArchiveStatus::Absent, None, ArchiveStatus::Corrupt);
    assert_eq!(err_sum.import_status, ArchiveStatus::Corrupt);
    assert!(!err_sum.today_verified && !err_sum.streaks_verified);
    let err_per = query_history_periods(&clean, clock, |_, _| ArchiveStatus::Absent, &[0; 4], 0, None, ArchiveStatus::Corrupt, 0);
    assert_eq!(err_per.import_status, ArchiveStatus::Corrupt);
    assert!(!err_per.exact_unknown_supported);

    // Rollback agreement across ALL 3 views even when the future archive is ABSENT!
    let mut jan_active = empty_stats_month(24312);
    jan_active.day_seconds[10] = 600;
    jan_active.bucket_seconds = [600, 0, 0, 0];
    let jan_to_apr = build_ledger(24312, 24315, jan_active, 600);
    let jan_clock = stats_clock_for_day(CivilDate::from_ymd(2026, 1, 15).unwrap().day(), 12);
    let r_sum = query_history_summary(&jan_to_apr, jan_clock, |_, _| ArchiveStatus::Absent, None, ArchiveStatus::Absent);
    let r_days_q = DaysQuery {
        clock: jan_clock, cross_ink: &CrossInkHistory::default(), weekdays: &[0; 7],
        import_status: ArchiveStatus::Absent, anchor: DaysWindowAnchor::default(),
        cached_oldest: None, count: A4_SYSTEM_DAYS,
    };
    let (r_days, _, _) = query_history_days(&jan_to_apr, &r_days_q, |_, _| ArchiveStatus::Absent);
    let r_per = query_history_periods(&jan_to_apr, jan_clock, |_, _| ArchiveStatus::Absent, &[0; 4], 0, None, ArchiveStatus::Absent, 600);
    assert!(r_sum.future_activity_seen && !r_sum.today_verified && !r_sum.week_verified);
    assert!(r_days.future_activity_seen);
    assert!(r_per.future_activity_seen && !r_per.exact_unknown_supported);

    // Ledger and CrossInk status classification never conflate Corrupt/Newer with Counting/Absent.
    use crate::{crossink_stats::CrossInkStatus, reading_stats_service::StatsResult, reading_stats_store::StatsLoad};
    assert_eq!(classify_ledger_load(StatsLoad::Corrupt), StatsResult::Unavailable);
    assert_eq!(classify_ledger_load(StatsLoad::Unavailable), StatsResult::Unavailable);
    assert_eq!(classify_ledger_load(StatsLoad::Absent), StatsResult::Unseeded);
    assert_eq!(classify_ledger_load(StatsLoad::Unsupported), StatsResult::Unsupported);
    assert_eq!(classify_cross_ink_load(StatsLoad::Loaded, CrossInkStatus::Imported), ArchiveStatus::Loaded);
    assert_eq!(classify_cross_ink_load(StatsLoad::Loaded, CrossInkStatus::Unrecoverable), ArchiveStatus::Corrupt);
    assert_eq!(classify_cross_ink_load(StatsLoad::Loaded, CrossInkStatus::Newer), ArchiveStatus::Unsupported);
    assert_eq!(classify_cross_ink_load(StatsLoad::Absent, CrossInkStatus::Unrecoverable), ArchiveStatus::Absent);

    // Imports-only reader with today covered by CrossInk must NOT verify Today/Week timed seconds,
    // and Days keeps imported_days separate from native_covered_days.
    let today_ci = cross_ink_on(CivilDate::from_ymd(2026, 4, 5).unwrap().day(), 1200);
    let imp_sum = query_history_summary(&clean, clock, |_, _| ArchiveStatus::Absent, Some(&today_ci), ArchiveStatus::Loaded);
    assert!(imp_sum.imports_only && !imp_sum.today_verified && !imp_sum.week_verified);
    let imp_days_q = DaysQuery {
        clock, cross_ink: &today_ci, weekdays: &[1200; 7], import_status: ArchiveStatus::Loaded,
        anchor: DaysWindowAnchor::default(), cached_oldest: None, count: A4_SYSTEM_DAYS,
    };
    let (imp_days, _, _) = query_history_days(&clean, &imp_days_q, |_, _| ArchiveStatus::Absent);
    assert_eq!((imp_days.native_covered_days, imp_days.imported_days), (0, 1));
    assert_eq!(imp_days.total_native_seconds, 0);
    // CrossInk's weekday time is spread over its own days only; once
    // CrossPoint days are merged in, imported days show untimed.
    // The chart legend names where the untimed days came from.
    let estimated = |history: &CrossInkHistory| {
        let (days, _, _) = query_history_days(&clean, &DaysQuery { cross_ink: history, ..imp_days_q }, |_, _| ArchiveStatus::Absent);
        (days.graph.seconds.iter().sum::<u32>(), days.import_origin)
    };
    assert_eq!(estimated(&today_ci), (1200, ImportOrigin::CrossInk));
    let merged = CrossInkHistory { origin: ImportOrigin::Both, ..today_ci };
    assert_eq!(estimated(&merged), (0, ImportOrigin::Both));

    // Overlapping 30s native reading + CrossInk bit on the same day qualifies and preserves import evidence.
    let mut sub_native = empty_stats_month(24315);
    sub_native.day_seconds[4] = 30;
    sub_native.bucket_seconds = [30, 0, 0, 0];
    let overlap_ledger = build_ledger(24315, 24315, sub_native, 30);
    let (ov_days, _, _) = query_history_days(&overlap_ledger, &imp_days_q, |_, _| ArchiveStatus::Absent);
    assert_eq!((ov_days.qualifying_days, ov_days.imported_days, ov_days.total_native_seconds), (1, 1, 30));

    // Current first month with page turns only (0 dated seconds) must NOT verify streaks.
    let mut pages_only = empty_stats_month(24315);
    pages_only.pages = 15;
    let pages_ledger = build_ledger(24315, 24315, pages_only, 0);
    let p_sum = query_history_summary(&pages_ledger, clock, |_, _| ArchiveStatus::Absent, None, ArchiveStatus::Absent);
    assert!(!p_sum.today_verified && !p_sum.week_verified && !p_sum.streaks_verified);

    // Capped day (u16::MAX) propagates lower-bound precision to Today, Last 7 days, and Days total.
    let mut cap_month = empty_stats_month(24315);
    cap_month.day_seconds[4] = u16::MAX;
    cap_month.bucket_seconds = [70_000, 0, 0, 0];
    let cap_ledger = build_ledger(24315, 24315, cap_month, 70_000);
    let cap_sum = query_history_summary(&cap_ledger, clock, |_, _| ArchiveStatus::Absent, None, ArchiveStatus::Absent);
    assert!(cap_sum.today_capped && cap_sum.week_capped);
    let (cap_days, _, _) = query_history_days(&cap_ledger, &DaysQuery {
        clock, cross_ink: &CrossInkHistory::default(), weekdays: &[0; 7],
        import_status: ArchiveStatus::Absent, anchor: DaysWindowAnchor::default(),
        cached_oldest: None, count: A4_SYSTEM_DAYS,
    }, |_, _| ArchiveStatus::Absent);
    assert!(cap_days.total_capped && cap_days.longest_capped);

    // Unset-clock mixed history (Jan native + Mar CrossInk) anchors at Mar (not Jan)!
    let mar_ci = cross_ink_on(CivilDate::from_ymd(2026, 3, 20).unwrap().day(), 600);
    let jan_only = build_ledger(24312, 24312, jan_active, 600);
    let (_, _, mixed_end) = query_history_days(&jan_only, &DaysQuery {
        clock: StatsClock::default(), cross_ink: &mar_ci, weekdays: &[600; 7],
        import_status: ArchiveStatus::Loaded, anchor: DaysWindowAnchor::default(),
        cached_oldest: None, count: A4_SYSTEM_DAYS,
    }, |_, _| ArchiveStatus::Absent);
    assert_eq!(mixed_end, CivilDate::from_ymd(2026, 3, 20));
}

#[test]
fn visit_single_clock_revision_discard_dates_mode_and_ties() {
    let mut visit = HistoryVisit::default();
    let mut clock_reads = 0;
    let d1 = CivilDate::from_ymd(2026, 4, 11).unwrap();
    let d2 = CivilDate::from_ymd(2026, 4, 12).unwrap();
    let (c1, b1) = visit.observe_clock_with_bar(|t| { clock_reads += 1; *t = *b"23:59"; stats_clock_for_day(d1.day(), 23) });
    let (c2, b2) = visit.observe_clock_with_bar(|t| { clock_reads += 1; *t = *b"00:01"; stats_clock_for_day(d2.day(), 0) });
    assert_eq!(clock_reads, 1);
    assert_eq!((c1, b1), (c2, b2));

    let oldest = CivilDate::from_ymd(2026, 1, 11).unwrap();
    visit.observe_snapshot(101, true, Some(d1), Some(oldest), X3_SYSTEM_DAYS);
    // Sparse histories open on All time.
    assert_eq!(visit.view, HistoryView::AllTime);
    assert_eq!(visit.dispatch(Action::Next, false, X3_SYSTEM_DAYS), HistoryDispatch::Repaint);
    assert_eq!(visit.view, HistoryView::TimeOfDay);
    assert_eq!(visit.dispatch(Action::Next, false, X3_SYSTEM_DAYS), HistoryDispatch::Ignored);
    assert_eq!(visit.dispatch(Action::Previous, false, X3_SYSTEM_DAYS), HistoryDispatch::Repaint);
    assert_eq!(visit.view, HistoryView::AllTime);
    assert_eq!(visit.dispatch(Action::Previous, false, X3_SYSTEM_DAYS), HistoryDispatch::Repaint);
    assert_eq!(visit.view, HistoryView::Year);
    assert_eq!(visit.dispatch(Action::Previous, false, X3_SYSTEM_DAYS), HistoryDispatch::Repaint);
    assert_eq!(visit.view, HistoryView::Month);
    assert_eq!(visit.dispatch(Action::Previous, false, X3_SYSTEM_DAYS), HistoryDispatch::Repaint);
    assert_eq!(visit.view, HistoryView::Days);
    assert_eq!(visit.dispatch(Action::Previous, false, X3_SYSTEM_DAYS), HistoryDispatch::Ignored);
    assert_eq!(visit.dispatch(Action::Activate, false, X3_SYSTEM_DAYS), HistoryDispatch::Repaint);
    assert_eq!(visit.mode, HistoryMode::Dates);
    assert_eq!(visit.dispatch(Action::Previous, false, X3_SYSTEM_DAYS), HistoryDispatch::Repaint);
    assert_eq!(visit.anchor.window_index(), -1);
    assert_eq!(visit.dispatch(Action::Back, false, X3_SYSTEM_DAYS), HistoryDispatch::Repaint);
    assert_eq!((visit.mode, visit.anchor.window_index()), (HistoryMode::Views, -1));
    // Undated views preserve the Days anchor within the visit (Section 2).
    for _ in 0..3 { assert_eq!(visit.dispatch(Action::Next, false, X3_SYSTEM_DAYS), HistoryDispatch::Repaint); }
    assert_eq!((visit.view, visit.anchor.window_index()), (HistoryView::AllTime, -1));
    for _ in 0..3 { assert_eq!(visit.dispatch(Action::Previous, false, X3_SYSTEM_DAYS), HistoryDispatch::Repaint); }
    assert_eq!((visit.view, visit.anchor.window_index()), (HistoryView::Days, -1));

    // Rollback fact latches across the visit for the same snapshot revision and clears on rev change.
    visit.note_future_activity(true);
    assert!(visit.future_activity_seen());
    visit.observe_snapshot(101, true, Some(d1), Some(oldest), X3_SYSTEM_DAYS);
    assert!(visit.future_activity_seen());
    visit.observe_snapshot(202, true, Some(d2), Some(oldest), X3_SYSTEM_DAYS);
    assert!(!visit.future_activity_seen());
    assert_eq!((visit.anchor.window_index(), visit.anchor.anchor_end()), (0, Some(d2)));
    assert_eq!(visit.dispatch(Action::Back, false, X3_SYSTEM_DAYS), HistoryDispatch::LeaveToHome);
    assert!(!visit.clock_observed() && visit.snapshot_rev() == 0);

    let mut apr = empty_stats_month(24315);
    apr.day_seconds[1] = 600;
    apr.day_seconds[4] = 600;
    apr.bucket_seconds = [1200, 0, 0, 0];
    let tied = build_ledger(24315, 24315, apr, 1200);
    let q = DaysQuery {
        clock: stats_clock_for_day(CivilDate::from_ymd(2026, 4, 10).unwrap().day(), 12),
        cross_ink: &CrossInkHistory::default(),
        weekdays: &[0; 7],
        import_status: ArchiveStatus::Absent,
        anchor: DaysWindowAnchor::default(),
        cached_oldest: None,
        count: A4_SYSTEM_DAYS,
    };
    let (days, _, _) = query_history_days(&tied, &q, |_, _| ArchiveStatus::Absent);
    assert!(days.longest_tied && days.longest_seconds == 600);
}

#[path = "reading_history/calendar_tests.rs"]
mod calendars;

#[path = "reading_history/insights_tests.rs"]
mod insights_tests;

#[path = "reading_history/habits_compare_tests.rs"]
mod habits_compare_tests;

#[path = "reading_history/retrospective_tests.rs"]
mod retrospective_tests;
