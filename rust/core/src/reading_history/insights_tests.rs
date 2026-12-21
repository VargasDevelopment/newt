// SPDX-License-Identifier: MIT
//! Focused tests for the single-baseline Insights reducer, Activity rolling curve,
//! and Stats/Insights tab navigation (`FINAL-STATS-UX-SPEC` §2, §4, §5, §8).
use super::*;
use crate::{
    reading_history::insights,
    stats_clock::days_in_month,
    stats_graph_data::stats_weekday,
};

fn month_with_daily(month: u16, secs: &[u16], buckets: Option<[u32; 4]>) -> StatsMonth {
    let mut m = empty_stats_month(month);
    let len = days_in_month(month).min(secs.len());
    m.day_seconds[..len].copy_from_slice(&secs[..len]);
    let sum: u32 = m.day_seconds[..days_in_month(month)].iter().map(|&s| u32::from(s)).sum();
    m.bucket_seconds = buckets.unwrap_or([sum, 0, 0, 0]);
    m
}

fn run_reducer(
    scope: InsightScope,
    today: Option<CivilDate>,
    proof: CoverageProof,
    ledger: &StatsLedger,
    months: &[(u16, ArchiveStatus, StatsMonth)],
) -> InsightSelection {
    let mut r = InsightsReducer::new(scope, today, proof, ledger);
    for (k, st, blk) in months {
        r.feed_month(ledger, *k, *st, blk);
    }
    r.finish(TOPIC_ANY)
}

#[test]
fn worked_reading_1_steady_daily_reader_selects_k1_without_t1() {
    let sep_k = 2027 * 12 + 8;
    let oct_k = 2027 * 12 + 9;
    let sep = month_with_daily(sep_k, &[1800; 30], Some([27540, 0, 26460, 0]));
    let oct = month_with_daily(oct_k, &[1800; 31], Some([27342, 0, 28458, 0]));
    let ledger = build_ledger(sep_k, oct_k, oct, 109_800);
    let today = CivilDate::from_ymd(2027, 11, 1);
    let sel = run_reducer(
        InsightScope::Month { focal_month: oct_k },
        today,
        CoverageProof::LegacyLedger {
            lifetime_seconds: 109_800,
            reconciled_prior: false,
            all_ledger_months_in_stream: true,
        },
        &ledger,
        &[(sep_k, ArchiveStatus::Loaded, sep), (oct_k, ArchiveStatus::Loaded, oct)],
    );
    let lead = sel.lead.expect("K1 should qualify");
    assert_eq!(lead.code, InsightCode::K1);
    assert_eq!(lead.score, 60);
    assert_eq!((lead.flag, lead.val_a, lead.val_b), (0, 7, 7));
    assert!(sel.support.is_none());
}

#[test]
fn worked_reading_2_seasonal_weekend_reader_selects_t3_and_t4_suppressing_t1() {
    let jan = 2027 * 12;
    let mut list = Vec::new();
    let mut total = 0u32;
    for mi in 0..12u16 {
        let mk = jan + mi;
        let first = CivilDate::first_of_month(mk).unwrap();
        let len = days_in_month(mk);
        let mut days = [0u16; 31];
        let mut wd_cnt = 0;
        let mut wk_cnt = 0;
        let wk_sec = if (6..=8).contains(&mi) { 5400 } else { 1800 };
        for i in 0..len {
            let wd = stats_weekday(first.day() + i as u16);
            if wd >= 5 && wk_cnt < 6 {
                days[i] = wk_sec;
                wk_cnt += 1;
            } else if wd < 5 && wd_cnt < 2 {
                days[i] = 1800;
                wd_cnt += 1;
            }
        }
        let s: u32 = days[..len].iter().map(|&v| u32::from(v)).sum();
        total += s;
        let q = s / 4;
        list.push((mk, ArchiveStatus::Loaded, month_with_daily(mk, &days[..len], Some([q, q, q, q]))));
    }
    assert_eq!(total, 237_600);
    let ledger = build_ledger(jan, jan + 11, list[11].2, total);
    let sel = run_reducer(
        InsightScope::Year { focal_year: 2027 },
        CivilDate::from_ymd(2028, 1, 1),
        CoverageProof::LegacyLedger {
            lifetime_seconds: total,
            reconciled_prior: false,
            all_ledger_months_in_stream: true,
        },
        &ledger,
        &list,
    );
    let lead = sel.lead.expect("T3 should lead");
    let sup = sel.support.expect("T4 should support");
    assert_eq!((lead.code, lead.score, lead.flag, lead.aux), (InsightCode::T3, 80, 1, 2));
    assert_eq!((sup.code, sup.score), (InsightCode::T4, 70));
}

#[test]
fn worked_reading_3_shift_and_return_selects_s1_and_s4_over_tied_t3() {
    let jan = 2027 * 12;
    let mut list = Vec::new();
    let mut total = 0u32;
    for mi in 0..12u16 {
        let mk = jan + mi;
        let first = CivilDate::first_of_month(mk).unwrap();
        let len = days_in_month(mk);
        let mut days = [0u16; 31];
        let target = if (3..=5).contains(&mi) { 4 } else { 16 };
        let mut wd_cnt = 0;
        for i in 0..len {
            if stats_weekday(first.day() + i as u16) < 5 && wd_cnt < target {
                days[i] = 1800;
                wd_cnt += 1;
            }
        }
        let s: u32 = days[..len].iter().map(|&v| u32::from(v)).sum();
        total += s;
        let b = if mi < 6 {
            [s * 7 / 10, s / 10, s / 10, s / 10]
        } else {
            [s / 10, s / 10, s * 7 / 10, s / 10]
        };
        list.push((mk, ArchiveStatus::Loaded, month_with_daily(mk, &days[..len], Some(b))));
    }
    assert_eq!(total, 280_800);
    let ledger = build_ledger(jan, jan + 11, list[11].2, total);
    let sel = run_reducer(
        InsightScope::Year { focal_year: 2027 },
        CivilDate::from_ymd(2028, 1, 1),
        CoverageProof::LegacyLedger {
            lifetime_seconds: total,
            reconciled_prior: false,
            all_ledger_months_in_stream: true,
        },
        &ledger,
        &list,
    );
    let lead = sel.lead.expect("S1 should lead");
    let sup = sel.support.expect("S4 should support over tied T3");
    assert_eq!((lead.code, lead.score, lead.flag, lead.aux), (InsightCode::S1, 80, 0, 2));
    assert_eq!((sup.code, sup.score, sup.flag), (InsightCode::S4, 75, 1));
}

#[test]
fn worked_reading_5_unset_clock_and_missing_month_suppresses_all_insights() {
    let jan = 2027 * 12;
    let mut list = Vec::new();
    for mi in 0..12u16 {
        let mk = jan + mi;
        if mi == 5 {
            list.push((mk, ArchiveStatus::Absent, empty_stats_month(mk)));
        } else {
            let mut days = [0u16; 31];
            days[..8].fill(900);
            list.push((mk, ArchiveStatus::Loaded, month_with_daily(mk, &days, Some([1800; 4]))));
        }
    }
    let ledger = build_ledger(jan, jan + 11, list[11].2, 108_000);
    let sel = run_reducer(
        InsightScope::AllTime,
        None,
        CoverageProof::IntervalVerified,
        &ledger,
        &list,
    );
    assert!(sel.lead.is_none() && sel.support.is_none());
}

#[test]
fn open_month_baseline_uses_days_1_to_n_excludes_today_and_requires_n_ge_14() {
    let apr = 2028 * 12 + 3;
    let may = 2028 * 12 + 4;
    let mut apr_days = [0u16; 31];
    let mut may_days = [0u16; 31];
    // Days 1..=15: April 1200 s/day (20 min), May 2400 s/day (40 min) -> 2.0x.
    // Day 16 (unfinished today): huge spike in May that MUST be excluded from B.
    apr_days[..30].fill(1200);
    may_days[..15].fill(2400);
    may_days[15] = 36_000;
    let apr_m = month_with_daily(apr, &apr_days[..30], Some([36_000, 0, 0, 0]));
    let may_m = month_with_daily(may, &may_days[..31], Some([0, 0, 72_000, 0]));
    let ledger = build_ledger(apr, may, may_m, 36_000 + 72_000);

    // On May 14 -> completed N = 13 < 14 -> ineligible!
    let too_early = run_reducer(
        InsightScope::Month { focal_month: may },
        CivilDate::from_ymd(2028, 5, 14),
        CoverageProof::IntervalVerified,
        &ledger,
        &[(apr, ArchiveStatus::Loaded, apr_m), (may, ArchiveStatus::Loaded, may_m)],
    );
    assert!(too_early.lead.is_none());

    // On May 15 -> N = 14, but May 1, 2028 is Monday so days 1..=14 span only 2 Mon–Sun weeks (< 3)!
    let two_weeks = run_reducer(
        InsightScope::Month { focal_month: may },
        CivilDate::from_ymd(2028, 5, 15),
        CoverageProof::IntervalVerified,
        &ledger,
        &[(apr, ArchiveStatus::Loaded, apr_m), (may, ArchiveStatus::Loaded, may_m)],
    );
    assert!(two_weeks.lead.is_none());

    // On May 16 -> N = 15 (3 distinct Mon–Sun weeks) -> T1 qualifies using 1..=15 ONLY
    // (excluding unfinished day 16's 36,000 s), and whole-month bucket rule S1 is withheld!
    let ready = run_reducer(
        InsightScope::Month { focal_month: may },
        CivilDate::from_ymd(2028, 5, 16),
        CoverageProof::IntervalVerified,
        &ledger,
        &[(apr, ArchiveStatus::Loaded, apr_m), (may, ArchiveStatus::Loaded, may_m)],
    );
    let lead = ready.lead.expect("T1 should fire at N=15 (3 Mon-Sun weeks)");
    assert_eq!(lead.code, InsightCode::T1);
    assert_eq!((lead.val_a, lead.val_b), (1200, 2400));
    assert_eq!(lead.label_a, PeriodLabel::OpenMonth(apr, 15));
    assert_eq!(lead.label_b, PeriodLabel::OpenMonth(may, 15));

    // In April 2028 (Apr 1 is Saturday), days 1..=14 ALREADY span 3 distinct Mon–Sun weeks,
    // so N = 14 qualifies immediately on April 15!
    let mar = apr - 1;
    let mar_m = month_with_daily(mar, &[1200; 31], None);
    let apr_fast = month_with_daily(apr, &[2400; 14], None);
    let l_apr = build_ledger(mar, apr, apr_fast, mar_m.bucket_seconds[0] + apr_fast.bucket_seconds[0]);
    let apr_n14 = run_reducer(
        InsightScope::Month { focal_month: apr },
        CivilDate::from_ymd(2028, 4, 15),
        CoverageProof::IntervalVerified,
        &l_apr,
        &[(mar, ArchiveStatus::Loaded, mar_m), (apr, ArchiveStatus::Loaded, apr_fast)],
    );
    let lead14 = apr_n14.lead.expect("T1 should fire at N=14 when 3 Mon-Sun weeks are covered");
    assert_eq!((lead14.code, lead14.label_a, lead14.label_b), (InsightCode::T1, PeriodLabel::OpenMonth(mar, 14), PeriodLabel::OpenMonth(apr, 14)));
}

#[test]
fn integer_cross_product_boundaries_and_post_format_suppression() {
    // 14.99 pp vs 15.00 pp exact boundary.
    assert_eq!(insights::math::share_band_u64(1499, 10_000), 0);
    assert_eq!(insights::math::share_band_u64(1500, 10_000), 15);
    assert_eq!(insights::math::share_band_u64(2499, 10_000), 15);
    assert_eq!(insights::math::share_band_u64(2500, 10_000), 25);
    assert_eq!(insights::math::share_band_u64(3999, 10_000), 25);
    assert_eq!(insights::math::share_band_u64(4000, 10_000), 35);

    // 1.399x vs 1.400x exact ratio boundary.
    assert_eq!(insights::math::ratio_band(1399, 1, 1000, 1), 0);
    assert_eq!(insights::math::ratio_band(1400, 1, 1000, 1), 15);
    assert_eq!(insights::math::ratio_band(1749, 1, 1000, 1), 15);
    assert_eq!(insights::math::ratio_band(1750, 1, 1000, 1), 25);
    assert_eq!(insights::math::ratio_band(2499, 1, 1000, 1), 25);
    assert_eq!(insights::math::ratio_band(2500, 1, 1000, 1), 35);

    // Half-up percentage rounding + exactness flag.
    assert_eq!(insights::math::round_pct_half_up(1, 2), Some((50, true)));
    assert_eq!(insights::math::round_pct_half_up(1, 3), Some((33, false)));
    assert_eq!(insights::math::round_pct_half_up(2, 3), Some((67, false)));
    assert_eq!(insights::math::round_pct_half_up(1, 200), Some((1, false)));
    assert_eq!(insights::math::round_pct_half_up(0, 10), Some((0, true)));
    assert_eq!(insights::math::round_pct_half_up(1, 0), None);
    assert_eq!(insights::math::round_pct_half_up(u32::MAX, u32::MAX), Some((100, true)));
    assert_eq!(insights::math::round_pct_half_up(u32::MAX - 1, u32::MAX), Some((100, false)));
}

#[test]
fn activity_rolling_zeros_missing_month_break_warmup_and_archive_budget() {
    // Reproduces FINAL-STATS-UX-SPEC §8 proof 03 (Jan–May 2028, March absent).
    let jan = 2028 * 12;
    let feb = jan + 1;
    let mar = jan + 2;
    let apr = jan + 3;
    let may = jan + 4;

    let jan_m = month_with_daily(jan, &[1800; 31], None);
    let mut feb_days = [0u16; 29];
    // Feb 1..=7 each 42 min (2520 s); Feb 8..=16 are measured zeros (9 consecutive zeros!).
    feb_days[0..7].fill(2520);
    feb_days[16..29].fill(1800);
    let feb_m = month_with_daily(feb, &feb_days, None);

    let mut apr_days = [1800u16; 30];
    // Apr 1..=7: 57, 35, 49, 46, 44, 47, 62 min -> sum = 340 min = 20,400 s (48.57 min/day).
    for (i, mins) in [57u16, 35, 49, 46, 44, 47, 62].into_iter().enumerate() {
        apr_days[i] = mins * 60;
    }
    let apr_sum: u32 = apr_days.iter().map(|&v| u32::from(v)).sum();
    // Adjust remaining April days so April total = 900 min = 54,000 s (30 min/day) for T1 test.
    let mut apr_days_t1 = [1800u16; 30];
    for (i, mins) in [57u16, 35, 49, 46, 44, 47, 62].into_iter().enumerate() {
        apr_days_t1[i] = mins * 60;
    }
    // 340 min in first 7 days -> 560 min remaining across 23 days: 22*24 + 1*32 = 560 min.
    apr_days_t1[7..29].fill(24 * 60);
    apr_days_t1[29] = 32 * 60;
    let apr_m = month_with_daily(apr, &apr_days_t1, None);
    assert_eq!(apr_m.bucket_seconds[0], 54_000);
    let _ = apr_sum;

    // May: 465 min = 27,900 s (15 min/day across 31 days).
    let may_m = month_with_daily(may, &[900; 31], None);
    let total = jan_m.bucket_seconds[0] + feb_m.bucket_seconds[0] + apr_m.bucket_seconds[0] + may_m.bucket_seconds[0];
    let ledger = build_ledger(jan, may, may_m, total);
    let today = CivilDate::from_ymd(2028, 6, 1);

    let mut opened = Vec::new();
    let act_legacy = query_history_activity(may, today, &ledger, None, None, false, |m, out| {
        opened.push(m);
        match m {
            k if k == jan => { *out = jan_m; ArchiveStatus::Loaded }
            k if k == feb => { *out = feb_m; ArchiveStatus::Loaded }
            k if k == mar => ArchiveStatus::Absent,
            k if k == apr => { *out = apr_m; ArchiveStatus::Loaded }
            _ => ArchiveStatus::Absent,
        }
    });
    // Zero extra reads: active month May is NOT opened, Jan..=Apr opened once each.
    assert_eq!(opened, [jan, feb, mar, apr]);
    assert_eq!(act_legacy.day_count, 31 + 29 + 31 + 30 + 31); // 152 days in leap 2028

    // Check Feb 7, 8, 9, 10 exact rolling means: 42, 36, 30, 24 min!
    let feb_start = 31;
    assert_eq!(act_legacy.kinds[feb_start + 6], ActivityDayKind::Plotted);
    assert_eq!(act_legacy.mean_num_sec[feb_start + 6], 42 * 60 * 7);
    assert_eq!(act_legacy.kinds[feb_start + 7], ActivityDayKind::Plotted);
    assert_eq!(act_legacy.mean_num_sec[feb_start + 7], 36 * 60 * 7);
    assert_eq!(act_legacy.kinds[feb_start + 8], ActivityDayKind::Plotted);
    assert_eq!(act_legacy.mean_num_sec[feb_start + 8], 30 * 60 * 7);
    assert_eq!(act_legacy.kinds[feb_start + 9], ActivityDayKind::Plotted);
    assert_eq!(act_legacy.mean_num_sec[feb_start + 9], 24 * 60 * 7);
    // Feb 14 (7 consecutive zeros Feb 8..=14): STILL Plotted with exact 0 mean!
    assert_eq!(act_legacy.kinds[feb_start + 13], ActivityDayKind::Plotted);
    assert_eq!(act_legacy.mean_num_sec[feb_start + 13], 0);

    // March is Absent -> every day is Missing, resets ring, breaks curve.
    let mar_start = 31 + 29;
    assert!((mar_start..mar_start + 31).all(|i| act_legacy.kinds[i] == ActivityDayKind::Missing));

    // April 1..=6 are Warmup (raw bars kept, no rolling mean); April 7 recovers exact 340 min sum.
    let apr_start = mar_start + 31;
    assert!((apr_start..apr_start + 6).all(|i| act_legacy.kinds[i] == ActivityDayKind::Warmup));
    assert_eq!(act_legacy.kinds[apr_start + 6], ActivityDayKind::Plotted);
    assert_eq!(act_legacy.mean_num_sec[apr_start + 6], 340 * 60);
    assert_eq!(act_legacy.plotted_means, (60 - 6) + (61 - 6)); // 109 plotted means

    // Legacy ledger with absent March -> unresolved global accounting -> T1 withheld!
    assert!(act_legacy.insights.lead.is_none());

    // With IntervalVerified proof -> April (30m/d) vs May (15m/d) triggers T1 (score 70)!
    let act_verified = query_history_activity(
        may,
        today,
        &ledger,
        None,
        Some(CoverageProof::IntervalVerified),
        false,
        |m, out| match m {
            k if k == jan => { *out = jan_m; ArchiveStatus::Loaded }
            k if k == feb => { *out = feb_m; ArchiveStatus::Loaded }
            k if k == mar => ArchiveStatus::Absent,
            k if k == apr => { *out = apr_m; ArchiveStatus::Loaded }
            _ => ArchiveStatus::Absent,
        },
    );
    let lead = act_verified.insights.lead.expect("T1 should fire with interval verification");
    assert_eq!((lead.code, lead.score, lead.val_a, lead.val_b), (InsightCode::T1, 70, 1800, 900));
}

#[test]
fn activity_six_day_warmup_capped_day_and_sparse_fallback() {
    let dec = 2027 * 12 + 11;
    let jan = 2028 * 12;
    let dec_m = month_with_daily(dec, &[1200; 31], None);
    let mut jan_days = [0u16; 31];
    jan_days[0] = 1200;
    jan_days[1] = u16::MAX; // capped day keeps raw bar, breaks rolling mean
    let jan_m = month_with_daily(jan, &jan_days, Some([1200 + u32::from(u16::MAX), 0, 0, 0]));
    let total = dec_m.bucket_seconds[0] + jan_m.bucket_seconds[0];
    let ledger = build_ledger(dec, jan, jan_m, total);
    let today = CivilDate::from_ymd(2028, 2, 1);

    // Focal = May 2028 -> visible = Jan..=May, warmup = Dec 2027 (last 6 days!).
    let may = jan + 4;
    let act = query_history_activity(may, today, &ledger, None, None, false, |m, out| {
        if m == dec {
            *out = dec_m;
            ArchiveStatus::Loaded
        } else {
            ArchiveStatus::Absent
        }
    });
    // Day 0 (Jan 1) warmed up by Dec 26..=31 -> immediately Plotted!
    assert_eq!(act.kinds[0], ActivityDayKind::Plotted);
    assert_eq!(act.mean_num_sec[0], 1200 * 7);
    // Day 1 (Jan 2) is Capped -> raw bar preserved, rolling window reset!
    assert_eq!(act.kinds[1], ActivityDayKind::Capped);
    assert_eq!(act.raw_seconds[1], u16::MAX);
    // Day 2..=7 warm up again (6 days) before Day 8 plots -> verify zero adjacent mean at Jan 1-2.
    assert_eq!(act.kinds[2], ActivityDayKind::Warmup);
    assert_eq!(act.kinds[8], ActivityDayKind::Plotted);
    assert_eq!(act.mean_num_sec[8], 0); // 7 consecutive zeros Jan 3..=9!

    // Sparse history: only 5 days read in one month -> no two adjacent means.
    let sparse_m = month_with_daily(jan, &[600, 600, 600, 600, 600], None);
    let sparse_ledger = build_ledger(jan, jan, sparse_m, 3000);
    let sparse = query_history_activity(
        jan,
        CivilDate::from_ymd(2028, 1, 6),
        &sparse_ledger,
        None,
        None,
        false,
        |_, _| panic!("active month must not open archive"),
    );
    assert_eq!(sparse.adjacent_mean_pairs, 0);
    assert!(sparse.has_any_raw);
    let jan_slot = usize::from(sparse.months[usize::from(sparse.month_count - 1)].start_idx);
    assert_eq!(sparse.raw_seconds[jan_slot], 600);
}

#[test]
fn all_time_pair_requires_two_consecutive_closed_years_and_supports_t6_and_k2() {
    let y26 = 2026 * 12;
    let y27 = 2027 * 12;
    let mut list = Vec::new();
    let mut total = 0u32;
    for y in [y26, y27] {
        for mi in 0..12u16 {
            let mk = y + mi;
            let mut days = [0u16; 31];
            // Q3 (Jul-Sep) is 3x other quarters in BOTH years -> T6!
            let s = if (6..=8).contains(&mi) { 5400 } else { 1800 };
            days[..8].fill(s);
            let m = month_with_daily(mk, &days, None);
            total += m.bucket_seconds[0];
            list.push((mk, ArchiveStatus::Loaded, m));
        }
    }
    let ledger = build_ledger(y26, y27 + 11, list[23].2, total);
    let sel = run_reducer(
        InsightScope::AllTime,
        CivilDate::from_ymd(2028, 1, 1),
        CoverageProof::LegacyLedger {
            lifetime_seconds: total,
            reconciled_prior: false,
            all_ledger_months_in_stream: true,
        },
        &ledger,
        &list,
    );
    let lead = sel.lead.expect("T6 should lead for recurring Q3 peak");
    assert_eq!((lead.code, lead.flag), (InsightCode::T6, 2));

    // In 2027 (only 1 closed year before 2027), AllTime pair does NOT substitute an older pair.
    let early = run_reducer(
        InsightScope::AllTime,
        CivilDate::from_ymd(2027, 6, 1),
        CoverageProof::IntervalVerified,
        &ledger,
        &list[..12],
    );
    assert_ne!(early.lead.map(|c| c.code), Some(InsightCode::T6));
}

#[test]
fn history_visit_switches_stats_and_insights_via_side_keys_and_touch_preserving_month() {
    let mut visit = HistoryVisit::default();
    let today = CivilDate::from_ymd(2028, 5, 20).unwrap();
    visit.observe_clock(|| stats_clock_for_day(today.day(), 10));
    visit.bind_calendar(2027 * 12, 2028 * 12 + 4);
    visit.observe_snapshot(7, true, Some(today), None, X3_SYSTEM_DAYS);
    visit.note_year_landed();
    visit.view = HistoryView::Year;

    // X3 side Down switches Stats -> Insights (Activity) in 1 press.
    assert_eq!(visit.dispatch_with_input(Action::Next, false, true, X3_SYSTEM_DAYS), HistoryDispatch::Repaint);
    assert_eq!((visit.tab(), visit.view), (HistoryTab::Insights, HistoryView::Activity));
    // Front Left/Right move within Habits ↔ Activity ↔ Compare and clamp at both ends.
    assert_eq!(visit.dispatch_with_input(Action::Previous, false, false, X3_SYSTEM_DAYS), HistoryDispatch::Repaint);
    assert_eq!(visit.view, HistoryView::Habits);
    assert_eq!(visit.dispatch_with_input(Action::Previous, false, false, X3_SYSTEM_DAYS), HistoryDispatch::Ignored);
    assert_eq!(visit.dispatch_with_input(Action::Next, false, false, X3_SYSTEM_DAYS), HistoryDispatch::Repaint);
    assert_eq!(visit.dispatch_with_input(Action::Next, false, false, X3_SYSTEM_DAYS), HistoryDispatch::Repaint);
    assert_eq!(visit.view, HistoryView::Compare);
    assert_eq!(visit.dispatch_with_input(Action::Next, false, false, X3_SYSTEM_DAYS), HistoryDispatch::Ignored);
    // Compare names a fixed pair: no Dates mode and no date step.
    assert!(!visit.can_enter_dates());
    assert_eq!(visit.dispatch_with_input(Action::Activate, false, false, X3_SYSTEM_DAYS), HistoryDispatch::Ignored);
    assert_eq!(visit.dispatch_with_input(Action::Previous, false, false, X3_SYSTEM_DAYS), HistoryDispatch::Repaint);
    assert_eq!(visit.view, HistoryView::Activity);
    // Enter Dates mode on Activity and step Earlier 1 month (May -> Apr 2028).
    assert_eq!(visit.dispatch_with_input(Action::Activate, false, false, X3_SYSTEM_DAYS), HistoryDispatch::Repaint);
    assert_eq!(visit.mode, HistoryMode::Dates);
    assert_eq!(visit.dispatch_with_input(Action::Previous, false, false, X3_SYSTEM_DAYS), HistoryDispatch::Repaint);
    assert_eq!(visit.calendar_date().unwrap().month_key(), 2028 * 12 + 3);
    // Side Up leaves Dates mode and returns to Stats -> Year retaining chosen month!
    assert_eq!(visit.dispatch_with_input(Action::Previous, false, true, X3_SYSTEM_DAYS), HistoryDispatch::Repaint);
    assert_eq!((visit.tab(), visit.view, visit.mode), (HistoryTab::Stats, HistoryView::Year, HistoryMode::Views));
    assert_eq!(visit.calendar_date().unwrap().month_key(), 2028 * 12 + 3);

    // A4 touch tabs: active tab is inert; inactive tab switches cleanly.
    assert!(!visit.select_tap(HistoryTap::Tab(HistoryTab::Stats).index(), A4_SYSTEM_DAYS));
    assert!(visit.select_tap(HistoryTap::Tab(HistoryTab::Insights).index(), A4_SYSTEM_DAYS));
    assert_eq!(visit.view, HistoryView::Activity);
    assert!(!visit.select_tap(HistoryTap::Tab(HistoryTab::Insights).index(), A4_SYSTEM_DAYS));
    assert!(visit.select_tap(HistoryTap::Earlier.index(), A4_SYSTEM_DAYS));
    assert_eq!(visit.calendar_date().unwrap().month_key(), 2028 * 12 + 2);
    // Habits steps by month on the shared anchor; Compare keeps the anchor and offers no step.
    assert!(visit.select_tap(HistoryTap::View(HistoryView::Habits).index(), A4_SYSTEM_DAYS));
    assert!((visit.can_step_earlier(), visit.can_step_later()) == (true, true));
    assert!(visit.select_tap(HistoryTap::Later.index(), A4_SYSTEM_DAYS));
    assert_eq!(visit.calendar_date().map(CivilDate::month_key), Some(2028 * 12 + 3));
    assert!(visit.select_tap(HistoryTap::View(HistoryView::Compare).index(), A4_SYSTEM_DAYS));
    assert!(!visit.can_step_earlier() && !visit.can_step_later());
    assert!(!visit.select_tap(HistoryTap::Earlier.index(), A4_SYSTEM_DAYS));
    assert!(visit.select_tap(HistoryTap::View(HistoryView::Activity).index(), A4_SYSTEM_DAYS));
    assert_eq!(visit.calendar_date().map(CivilDate::month_key), Some(2028 * 12 + 3));
    for view in HistoryView::INSIGHTS {
        let tap = HistoryTap::View(view);
        assert_eq!(HistoryTap::from_index(tap.index()), Some(tap));
    }
}

#[test]
fn month_rules_r4_m1_s2_s3_t5_and_k2_respect_thresholds_and_ties() {
    // R4: closed month with 12 qualifying days, median 20 min (1200s), two days at 90 & 100 min -> R4!
    let oct = 2027 * 12 + 9;
    let mut days = [0u16; 31];
    days[..10].fill(1200);
    days[10] = 5400; // 90 min >= 2.5*20=50 min and >= 20+60=80 min
    days[11] = 6000; // 100 min
    // Spread across 3 distinct weeks so common support passes.
    let mut spread = [0u16; 31];
    for (k, slot) in [0usize, 1, 2, 3, 7, 8, 9, 10, 14, 15, 21, 22].into_iter().enumerate() {
        spread[slot] = days[k];
    }
    let m = month_with_daily(oct, &spread, None);
    let ledger = build_ledger(oct, oct, m, m.bucket_seconds[0]);
    let sel = run_reducer(
        InsightScope::Month { focal_month: oct },
        CivilDate::from_ymd(2027, 11, 1),
        CoverageProof::IntervalVerified,
        &ledger,
        &[(oct, ArchiveStatus::Loaded, m)],
    );
    let lead = sel.lead.expect("R4 should fire");
    assert_eq!((lead.code, lead.flag, lead.val_a, lead.val_b), (InsightCode::R4, 2, 1200, 5400));

    // M1: unique longest day >= 1.4x runner-up and >= 30 min above, but tied max fails!
    let mut m1_days = [0u16; 31];
    for slot in [0usize, 1, 2, 3, 7, 8, 9, 10, 14, 15, 21] {
        m1_days[slot] = 1800;
    }
    m1_days[22] = 3600; // 60 min vs 30 min runner-up -> 2.0x, +30 min (not >= 2.5x so R4 fails, M1 wins!)
    let m1 = month_with_daily(oct, &m1_days, None);
    let l_m1 = build_ledger(oct, oct, m1, m1.bucket_seconds[0]);
    let sel_m1 = run_reducer(
        InsightScope::Month { focal_month: oct },
        CivilDate::from_ymd(2027, 11, 1),
        CoverageProof::IntervalVerified,
        &l_m1,
        &[(oct, ArchiveStatus::Loaded, m1)],
    );
    assert_eq!(sel_m1.lead.map(|c| c.code), Some(InsightCode::M1));
    // Tie the max -> M1 fails!
    m1_days[23] = 3600;
    let m1_tied = month_with_daily(oct, &m1_days, None);
    let l_tied = build_ledger(oct, oct, m1_tied, m1_tied.bucket_seconds[0]);
    let sel_tied = run_reducer(
        InsightScope::Month { focal_month: oct },
        CivilDate::from_ymd(2027, 11, 1),
        CoverageProof::IntervalVerified,
        &l_tied,
        &[(oct, ArchiveStatus::Loaded, m1_tied)],
    );
    assert_ne!(sel_tied.lead.map(|c| c.code), Some(InsightCode::M1));

    // S3: fewer longer days (frequency drops >= 15 pp while mean qualifying duration rises >= 1.4x & >= 10m).
    let sep = oct - 1;
    let mut sep_days = [0u16; 30];
    sep_days[..20].fill(1200); // f = 20/30 = 66.7%, m = 20 min
    let mut oct_s3 = [0u16; 31];
    for slot in [0usize, 1, 7, 8, 14, 15, 21, 22] {
        oct_s3[slot] = 2700; // f = 8/31 = 25.8% (-40.9 pp), m = 45 min (2.25x, +25 min)
    }
    let ms = month_with_daily(sep, &sep_days, None);
    let mo = month_with_daily(oct, &oct_s3, None);
    let l2 = build_ledger(sep, oct, mo, ms.bucket_seconds[0] + mo.bucket_seconds[0]);
    let sel_s3 = run_reducer(
        InsightScope::Month { focal_month: oct },
        CivilDate::from_ymd(2027, 11, 1),
        CoverageProof::IntervalVerified,
        &l2,
        &[(sep, ArchiveStatus::Loaded, ms), (oct, ArchiveStatus::Loaded, mo)],
    );
    assert_eq!(sel_s3.lead.map(|c| (c.code, c.flag)), Some((InsightCode::S3, 0)));

    // K2: 12 equal months in a closed year -> K2 (score 60) with range 0.
    let jan = 2027 * 12;
    let mut year_list = Vec::new();
    let mut ytot = 0u32;
    for mi in 0..12u16 {
        let mk = jan + mi;
        let mut yd = [0u16; 31];
        for s in [0usize, 1, 7, 14] { yd[s] = 1800; }
        let mm = month_with_daily(mk, &yd, Some([1800; 4]));
        ytot += mm.bucket_seconds[0];
        year_list.push((mk, ArchiveStatus::Loaded, mm));
    }
    let yl = build_ledger(jan, jan + 11, year_list[11].2, ytot);
    let sel_k2 = run_reducer(
        InsightScope::Year { focal_year: 2027 },
        CivilDate::from_ymd(2028, 1, 1),
        CoverageProof::IntervalVerified,
        &yl,
        &year_list,
    );
    assert_eq!(sel_k2.lead.map(|c| (c.code, c.score)), Some((InsightCode::K2, 60)));
}

#[test]
fn s2_t5_t2_m2_and_post_format_suppression_behave_deterministically() {
    // S2: weekend share jumps from ~20% in Sep to ~75% in Oct (with >=3 wknd & >=3 wkday each).
    let sep = 2027 * 12 + 8;
    let oct = sep + 1;
    let build_month_wknd = |mk: u16, wd_sec: u16, wk_sec: u16| {
        let first = CivilDate::first_of_month(mk).unwrap();
        let len = days_in_month(mk);
        let mut days = [0u16; 31];
        let (mut wd_c, mut wk_c) = (0, 0);
        for i in 0..len {
            let wd = stats_weekday(first.day() + i as u16);
            if wd >= 5 && wk_c < 6 {
                days[i] = wk_sec;
                wk_c += 1;
            } else if wd < 5 && wd_c < 12 {
                days[i] = wd_sec;
                wd_c += 1;
            }
        }
        month_with_daily(mk, &days[..len], None)
    };
    let ms = build_month_wknd(sep, 1800, 900); // wknd = 5400 / 27000 = 20%
    let mo = build_month_wknd(oct, 600, 3600); // wknd = 21600 / 28800 = 75%
    let l = build_ledger(sep, oct, mo, ms.bucket_seconds[0] + mo.bucket_seconds[0]);
    let sel = run_reducer(
        InsightScope::Month { focal_month: oct },
        CivilDate::from_ymd(2027, 11, 1),
        CoverageProof::IntervalVerified,
        &l,
        &[(sep, ArchiveStatus::Loaded, ms), (oct, ArchiveStatus::Loaded, mo)],
    );
    assert_eq!(sel.lead.map(|c| (c.code, c.flag, c.val_a, c.val_b)), Some((InsightCode::S2, 1, 20, 75)));

    // T5: 1 substantial bucket (>=20%) -> 3 substantial buckets, crossing buckets move from <=10% to >=20%.
    let t5_a = month_with_daily(sep, &[1800; 30], Some([48_600, 1800, 1800, 1800])); // 90/3.3/3.3/3.3%
    let t5_b = month_with_daily(oct, &[1800; 31], Some([22_320, 16_740, 16_740, 0])); // 40/30/30/0%
    let lt5 = build_ledger(sep, oct, t5_b, t5_a.bucket_seconds.iter().sum::<u32>() + t5_b.bucket_seconds.iter().sum::<u32>());
    let sel_t5 = run_reducer(
        InsightScope::Month { focal_month: oct },
        CivilDate::from_ymd(2027, 11, 1),
        CoverageProof::IntervalVerified,
        &lt5,
        &[(sep, ArchiveStatus::Loaded, t5_a), (oct, ArchiveStatus::Loaded, t5_b)],
    );
    assert_eq!(sel_t5.lead.map(|c| (c.code, c.flag, c.val_a, c.val_b)), Some((InsightCode::T5, 1, 1, 3)));

    // T2: four monotonically rising quarters (each >= 5% rise, Q4/Q1 >= 1.4x) + M2 unique month extreme.
    let jan = 2027 * 12;
    let mut y_t2 = Vec::new();
    let mut tot = 0u32;
    let q_secs = [600u16, 900, 1200, 1800];
    for mi in 0..12u16 {
        let mk = jan + mi;
        let s = q_secs[usize::from(mi / 3)];
        let m = month_with_daily(mk, &[s; 31][..days_in_month(mk)], Some([0; 4]));
        let mut mm = month_with_daily(mk, &[s; 31][..days_in_month(mk)], None);
        let q = mm.bucket_seconds[0] / 4;
        mm.bucket_seconds = [q, q, q, mm.bucket_seconds[0] - 3 * q];
        tot += mm.bucket_seconds.iter().sum::<u32>();
        let _ = m;
        y_t2.push((mk, ArchiveStatus::Loaded, mm));
    }
    let l_t2 = build_ledger(jan, jan + 11, y_t2[11].2, tot);
    let sel_t2 = run_reducer(
        InsightScope::Year { focal_year: 2027 },
        CivilDate::from_ymd(2028, 1, 1),
        CoverageProof::IntervalVerified,
        &l_t2,
        &y_t2,
    );
    assert_eq!(sel_t2.lead.map(|c| (c.code, c.flag)), Some((InsightCode::T2, 1)));

    // M2: unique high month (October 2x every other month) in closed year where quarters don't trigger T3/T2.
    let mut y_m2 = Vec::new();
    let mut tot_m2 = 0u32;
    for mi in 0..12u16 {
        let mk = jan + mi;
        let mut d = [0u16; 31];
        let s = if mi == 9 { 3600 } else { 1800 };
        for slot in [0usize, 1, 7, 14] { d[slot] = s; }
        let mm = month_with_daily(mk, &d[..days_in_month(mk)], None);
        tot_m2 += mm.bucket_seconds[0];
        y_m2.push((mk, ArchiveStatus::Loaded, mm));
    }
    let l_m2 = build_ledger(jan, jan + 11, y_m2[11].2, tot_m2);
    let sel_m2 = run_reducer(
        InsightScope::Year { focal_year: 2027 },
        CivilDate::from_ymd(2028, 1, 1),
        CoverageProof::IntervalVerified,
        &l_m2,
        &y_m2,
    );
    assert_eq!(sel_m2.lead.map(|c| (c.code, c.flag, c.aux)), Some((InsightCode::M2, 1, 9)));
}

#[test]
fn round1_adversarial_regressions_accounting_validation_alltime_today_openyear_k2() {
    let apr = 2028 * 12 + 3;
    let may = 2028 * 12 + 4;

    // H2: Cached reconciled_prior MUST NOT override a fresh 1-second shortfall when all ledger months are in stream.
    let ma = month_with_daily(apr, &[1800; 30], None);
    let mb = month_with_daily(may, &[900; 31], None);
    let sum_sec = ma.bucket_seconds[0] + mb.bucket_seconds[0];
    let ledger_short = build_ledger(apr, may, mb, sum_sec + 1);
    let act_short = query_history_activity(
        may,
        CivilDate::from_ymd(2028, 6, 1),
        &ledger_short,
        None,
        None,
        true, // cached accounting_verified from an earlier view
        |m, out| {
            if m == apr { *out = ma; ArchiveStatus::Loaded }
            else if m == may { *out = mb; ArchiveStatus::Loaded }
            else { ArchiveStatus::Absent }
        },
    );
    assert_eq!(act_short.accounting, AccountingCheck::Disproved, "1s full-stream shortfall must disprove accounting even with reconciled_prior");
    assert!(!act_short.inconsistent_totals, "shortfall/undated residual must not mark contradictory excess");
    assert_eq!(act_short.insights.lead, None, "full-stream shortfall must withhold insights");

    // H3: Standalone feed_month rejects invalid month blocks (wrong month key, non-zero tail day, bucket mismatch).
    let ledger_ok = build_ledger(apr, may, mb, sum_sec);
    let mut bad_key = mb;
    bad_key.month = apr;
    let sel_key = run_reducer(
        InsightScope::Month { focal_month: may },
        CivilDate::from_ymd(2028, 6, 1),
        CoverageProof::IntervalVerified,
        &ledger_ok,
        &[(apr, ArchiveStatus::Loaded, ma), (may, ArchiveStatus::Loaded, bad_key)],
    );
    assert_eq!(sel_key.lead, None, "mismatched block.month must be rejected");

    let mut bad_tail = ma;
    bad_tail.day_seconds[30] = 60; // April only has 30 days (index 30 is day 31)
    let sel_tail_ab = run_reducer(
        InsightScope::Month { focal_month: may },
        CivilDate::from_ymd(2028, 6, 1),
        CoverageProof::IntervalVerified,
        &ledger_ok,
        &[(apr, ArchiveStatus::Loaded, bad_tail), (may, ArchiveStatus::Loaded, mb)],
    );
    assert_ne!(sel_tail_ab.lead.map(|c| c.code), Some(InsightCode::T1), "corrupt baseline April must block A/B T1");
    let sel_tail_focal = run_reducer(
        InsightScope::Month { focal_month: apr },
        CivilDate::from_ymd(2028, 6, 1),
        CoverageProof::IntervalVerified,
        &ledger_ok,
        &[(apr, ArchiveStatus::Loaded, bad_tail)],
    );
    assert_eq!(sel_tail_focal.lead, None, "non-zero impossible tail day on focal month must withhold all claims");

    let mut bad_bucket = mb;
    bad_bucket.bucket_seconds[0] -= 59; // 59 unexplained seconds on uncapped month
    let sel_buck = run_reducer(
        InsightScope::Month { focal_month: may },
        CivilDate::from_ymd(2028, 6, 1),
        CoverageProof::IntervalVerified,
        &ledger_ok,
        &[(apr, ArchiveStatus::Loaded, ma), (may, ArchiveStatus::Loaded, bad_bucket)],
    );
    assert_eq!(sel_buck.lead, None, "daily/bucket mismatch must be rejected");

    // H4: All-time M1 must reject an omitted middle month even under IntervalVerified.
    let jan27 = 2027 * 12;
    let mar27 = 2027 * 12 + 2;
    let mut m_jan = month_with_daily(jan27, &[600; 31], None);
    m_jan.day_seconds[10] = 7200; // peak day
    m_jan.bucket_seconds[0] = m_jan.day_seconds[..31].iter().map(|&s| u32::from(s)).sum();
    let m_mar = month_with_daily(mar27, &[600; 31], None);
    let l_gap = build_ledger(jan27, mar27, m_mar, m_jan.bucket_seconds[0] + m_mar.bucket_seconds[0]);
    let sel_gap = run_reducer(
        InsightScope::AllTime,
        CivilDate::from_ymd(2027, 4, 1),
        CoverageProof::IntervalVerified,
        &l_gap,
        &[(jan27, ArchiveStatus::Loaded, m_jan), (mar27, ArchiveStatus::Loaded, m_mar)], // Feb omitted!
    );
    assert_eq!(sel_gap.lead, None, "omitting February must block All-time M1");

    // H5: Unfinished today (midnight 0s) must stay TodayProvisional and never enter the rolling mean.
    let mut d_may = [0u16; 31];
    for d in 0..6 { d_may[d] = 1800; } // May 1..=6 completed; May 7 is unfinished today (0s)
    let m_open = month_with_daily(may, &d_may, None);
    let l_open = build_ledger(may, may, m_open, m_open.bucket_seconds[0]);
    let act_today = query_history_activity(
        may,
        CivilDate::from_ymd(2028, 5, 7),
        &l_open,
        None,
        None,
        false,
        |_, _| ArchiveStatus::Absent,
    );
    let may_start = usize::from(act_today.months[usize::from(act_today.month_count) - 1].start_idx);
    assert_eq!(act_today.kinds[may_start + 6], ActivityDayKind::TodayProvisional, "unfinished today must not plot a rolling mean");
    assert_eq!(act_today.plotted_means, 0, "6 prior days + unfinished today must not create a plotted mean");
    assert!(act_today.kinds[may_start + 6].has_raw_observation(), "provisional today keeps raw observation visibility");

    // M6: Open-Year in February must NOT cross into December of the previous year; March DOES compare Jan vs Feb.
    let dec27 = 2027 * 12 + 11;
    let jan28 = 2028 * 12;
    let feb28 = 2028 * 12 + 1;
    let m_dec = month_with_daily(dec27, &[1800; 31], None);
    let m_j28 = month_with_daily(jan28, &[600; 31], None);
    let m_f28 = month_with_daily(feb28, &[1800; 29], None);
    let l_feb = build_ledger(dec27, feb28, m_f28, m_dec.bucket_seconds[0] + m_j28.bucket_seconds[0] + m_f28.bucket_seconds[0]);
    let sel_open_feb = run_reducer(
        InsightScope::Year { focal_year: 2028 },
        CivilDate::from_ymd(2028, 2, 20),
        CoverageProof::IntervalVerified,
        &l_feb,
        &[(dec27, ArchiveStatus::Loaded, m_dec), (jan28, ArchiveStatus::Loaded, m_j28)],
    );
    assert_eq!(sel_open_feb.lead, None, "February open-Year must not cross into December of previous year");
    let sel_open_mar = run_reducer(
        InsightScope::Year { focal_year: 2028 },
        CivilDate::from_ymd(2028, 3, 5),
        CoverageProof::IntervalVerified,
        &l_feb,
        &[(jan28, ArchiveStatus::Loaded, m_j28), (feb28, ArchiveStatus::Loaded, m_f28)],
    );
    assert_eq!(sel_open_mar.lead.map(|c| c.code), Some(InsightCode::T1), "March open-Year compares closed Jan vs Feb");

    // M9: K2 suppresses unequal monthly totals whose endpoints collapse to the same displayed minute (7200..7259s).
    let mut k2_same_min = Vec::new();
    let mut k2_tot = 0u32;
    for mi in 0..12u16 {
        let mk = jan27 + mi;
        let mut d = [0u16; 31];
        d[0] = 1800; d[7] = 1800; d[14] = 1800; d[21] = 1800 + if mi == 11 { 59 } else { 0 };
        let mm = month_with_daily(mk, &d[..days_in_month(mk)], None);
        k2_tot += mm.bucket_seconds[0];
        k2_same_min.push((mk, ArchiveStatus::Loaded, mm));
    }
    let l_k2 = build_ledger(jan27, jan27 + 11, k2_same_min[11].2, k2_tot);
    let sel_k2 = run_reducer(
        InsightScope::Year { focal_year: 2027 },
        CivilDate::from_ymd(2028, 1, 1),
        CoverageProof::IntervalVerified,
        &l_k2,
        &k2_same_min,
    );
    assert_ne!(sel_k2.lead.map(|c| c.code), Some(InsightCode::K2), "K2 must suppress unequal range collapsing to same displayed minute");
}

#[test]
fn round2_adversarial_regressions_out_of_ledger_conflict_curve_t2_decline_and_2027_k2() {
    let apr = 2028 * 12 + 3;
    let may = 2028 * 12 + 4;

    // R2-H1: Standalone feed_month rejects months beyond ledger.newest_month().
    let ma = month_with_daily(apr, &[1800; 30], None);
    let mb = month_with_daily(may, &[900; 31], None);
    let ledger_apr_only = build_ledger(apr, apr, ma, ma.bucket_seconds[0]);
    let sel_oob = run_reducer(
        InsightScope::Month { focal_month: may },
        CivilDate::from_ymd(2028, 6, 1),
        CoverageProof::LegacyLedger {
            lifetime_seconds: ma.bucket_seconds[0],
            reconciled_prior: false,
            all_ledger_months_in_stream: true,
        },
        &ledger_apr_only,
        &[(apr, ArchiveStatus::Loaded, ma), (may, ArchiveStatus::Loaded, mb)],
    );
    assert_eq!(sel_oob.lead, None, "month beyond ledger.newest_month must be rejected");

    // R2-M3: Conflicting totals withhold plotted rolling means (not just insights).
    let ledger_conflict = build_ledger(apr, may, mb, 100); // far below actual bucket sum
    let act_conflict = query_history_activity(
        may,
        CivilDate::from_ymd(2028, 6, 1),
        &ledger_conflict,
        None,
        None,
        false,
        |m, out| {
            if m == apr { *out = ma; ArchiveStatus::Loaded }
            else if m == may { *out = mb; ArchiveStatus::Loaded }
            else { ArchiveStatus::Absent }
        },
    );
    assert!(act_conflict.inconsistent_totals);
    assert_eq!(act_conflict.plotted_means, 0, "conflicting records must withhold rolling curve points");
    assert_eq!(act_conflict.adjacent_mean_pairs, 0);
    assert_eq!(act_conflict.insights.lead, None);

    // R2-M7: Falling T2 rejects a 4.83% step decline (1200 -> 1142) and accepts >= 5% steps.
    let jan27 = 2027 * 12;
    let make_year = |q_rates: [u16; 4]| {
        let mut months = Vec::new();
        let mut tot = 0u32;
        for mi in 0..12u16 {
            let mk = jan27 + mi;
            let s = q_rates[usize::from(mi / 3)];
            let mut mm = month_with_daily(mk, &[s; 31][..days_in_month(mk)], None);
            let q = mm.bucket_seconds[0] / 4;
            mm.bucket_seconds = [q, q, q, mm.bucket_seconds[0] - 3 * q];
            tot += mm.bucket_seconds.iter().sum::<u32>();
            months.push((mk, ArchiveStatus::Loaded, mm));
        }
        let l = build_ledger(jan27, jan27 + 11, months[11].2, tot);
        (l, months)
    };
    let (l_483, y_483) = make_year([1200, 1142, 950, 750]); // Q1->Q2 is 4.83% (< 5%)
    let sel_483 = run_reducer(InsightScope::Year { focal_year: 2027 }, CivilDate::from_ymd(2028, 1, 1), CoverageProof::IntervalVerified, &l_483, &y_483);
    assert_ne!(sel_483.lead.map(|c| c.code), Some(InsightCode::T2), "4.83% quarterly drop must fail T2");
    let (l_500, y_500) = make_year([1200, 1140, 1020, 800]); // >=5% each step and 1200/800 = 1.50 >= 1.40
    let sel_500 = run_reducer(InsightScope::Year { focal_year: 2027 }, CivilDate::from_ymd(2028, 1, 1), CoverageProof::IntervalVerified, &l_500, &y_500);
    assert_eq!(sel_500.lead.map(|c| (c.code, c.flag)), Some((InsightCode::T2, 0)), ">=5% declining quarters must pass T2");

    // R2-M8: All-time K2 works in 2027 when 2026 is a complete consistent closed year (no 2-year pair yet).
    let jan26 = 2026 * 12;
    let mut y26 = Vec::new();
    let mut tot26 = 0u32;
    for mi in 0..12u16 {
        let mk = jan26 + mi;
        let mut d = [0u16; 31];
        for slot in [0usize, 7, 14, 21] { d[slot] = 1800 + if mi == 11 { 120 } else { 0 }; }
        let mm = month_with_daily(mk, &d[..days_in_month(mk)], None);
        tot26 += mm.bucket_seconds[0];
        y26.push((mk, ArchiveStatus::Loaded, mm));
    }
    let l26 = build_ledger(jan26, jan26 + 11, y26[11].2, tot26);
    let sel_k2_2027 = run_reducer(
        InsightScope::AllTime,
        CivilDate::from_ymd(2027, 2, 1),
        CoverageProof::IntervalVerified,
        &l26,
        &y26,
    );
    assert_eq!(sel_k2_2027.lead.map(|c| (c.code, c.label_a)), Some((InsightCode::K2, PeriodLabel::Year(2026))));
}

#[test]
fn round3_adversarial_regressions_warmup_fault_rollback_active_precedence_and_annual_k2() {
    let dec27 = 2027 * 12 + 11;
    let jan28 = 2028 * 12;
    let feb28 = 2028 * 12 + 1;
    let mar28 = 2028 * 12 + 2;
    let apr28 = 2028 * 12 + 3;
    let may28 = 2028 * 12 + 4;

    // R3-2: Failed warm-up archive read sets ledger_fault_seen even when visible months are loaded.
    let m_may = month_with_daily(may28, &[1800; 31], None);
    let m_vis = month_with_daily(apr28, &[900; 30], None);
    let l_warm = build_ledger(dec27, may28, m_may, 500_000);
    let act_warm_fault = query_history_activity(
        may28,
        CivilDate::from_ymd(2028, 6, 1),
        &l_warm,
        None,
        None,
        true,
        |m, out| {
            if m == dec27 { ArchiveStatus::Corrupt } // warm-up month fails!
            else if m == may28 { *out = m_may; ArchiveStatus::Loaded }
            else { *out = month_with_daily(m, &[900; 31][..days_in_month(m)], None); ArchiveStatus::Loaded }
        },
    );
    assert!(act_warm_fault.ledger_fault_seen, "failed in-ledger warm-up archive must flag ledger_fault_seen");
    let _ = (jan28, feb28, mar28, m_vis);

    // R3-1: TimeOfDay query detects a 1-second native shortfall in accounting_verified.
    let ma = month_with_daily(apr28, &[1800; 30], None);
    let mb = month_with_daily(may28, &[900; 31], None);
    let exact_sum = ma.bucket_seconds[0] + mb.bucket_seconds[0];
    let l_short1 = build_ledger(apr28, may28, mb, exact_sum + 1);
    let june1 = CivilDate::from_ymd(2028, 6, 1).unwrap();
    let per_short = query_history_periods(
        &l_short1,
        crate::stats_clock::StatsClock { day: june1.day(), month: june1.month_key(), day_of_month: 1, hour: 12 },
        |m, out| {
            if m == apr28 { *out = ma; ArchiveStatus::Loaded }
            else if m == may28 { *out = mb; ArchiveStatus::Loaded }
            else { ArchiveStatus::Absent }
        },
        &[0; 4],
        0,
        None,
        ArchiveStatus::Absent,
        exact_sum + 1,
    );
    assert!(!per_short.accounting_verified, "1s native shortfall must clear TimeOfDay accounting_verified");

    // R3-3: Standalone reducer catches rollback already present in ledger and rejects contradictory active-month block.
    let l_exact = build_ledger(apr28, may28, mb, exact_sum);
    let mut fake_active = mb;
    fake_active.bucket_seconds = [0, 0, mb.bucket_seconds[0], 0]; // same total, different bucket distribution!
    let sel_contra = run_reducer(
        InsightScope::Month { focal_month: may28 },
        CivilDate::from_ymd(2028, 6, 1),
        CoverageProof::IntervalVerified,
        &l_exact,
        &[(apr28, ArchiveStatus::Loaded, ma), (may28, ArchiveStatus::Loaded, fake_active)],
    );
    assert_eq!(sel_contra.lead, None, "contradictory active-month block must be rejected");
    // Rollback: ledger has active month May 2028, but today is April 15, 2028 -> bounded Apr feed must still fail closed!
    let sel_rb = run_reducer(
        InsightScope::Month { focal_month: apr28 },
        CivilDate::from_ymd(2028, 4, 20),
        CoverageProof::IntervalVerified,
        &l_exact,
        &[(apr28, ArchiveStatus::Loaded, ma)],
    );
    assert_eq!(sel_rb.lead, None, "standalone reducer must detect rollback already present in ledger");

    // R3-4: All-time K2 uses annual eligibility (4x100s/month = 1200s/quarter < 3600s, 4800s/year >= 3600s).
    let jan26 = 2026 * 12;
    let mut y26_low_q = Vec::new();
    let mut tot = 0u32;
    for mi in 0..12u16 {
        let mk = jan26 + mi;
        let mut d = [0u16; 31];
        for slot in [0usize, 7, 14, 21] { d[slot] = 100; } // 400s/month, 1200s/quarter, 4800s/year
        let mm = month_with_daily(mk, &d[..days_in_month(mk)], None);
        tot += mm.bucket_seconds[0];
        y26_low_q.push((mk, ArchiveStatus::Loaded, mm));
    }
    let l26 = build_ledger(jan26, jan26 + 11, y26_low_q[11].2, tot);
    let sel_year = run_reducer(InsightScope::Year { focal_year: 2026 }, CivilDate::from_ymd(2027, 2, 1), CoverageProof::IntervalVerified, &l26, &y26_low_q);
    let sel_all = run_reducer(InsightScope::AllTime, CivilDate::from_ymd(2027, 2, 1), CoverageProof::IntervalVerified, &l26, &y26_low_q);
    assert_eq!(sel_year.lead.map(|c| c.code), Some(InsightCode::K2));
    assert_eq!(sel_all.lead.map(|c| c.code), Some(InsightCode::K2), "All-time K2 must match Year K2 annual eligibility");
}

#[test]
fn round4_adversarial_regressions_days_boundary_post_newest_k2_capped_day_and_t4_tie() {
    // R4-1: Days boundary read failure on oldest_month flags ledger_fault_seen even outside visible window.
    let jan27 = 2027 * 12;
    let dec27 = 2027 * 12 + 11;
    let m_dec = month_with_daily(dec27, &[1800; 31], None);
    let l_long = build_ledger(jan27, dec27, m_dec, 600_000);
    let dec15 = CivilDate::from_ymd(2027, 12, 15).unwrap();
    let clock = crate::stats_clock::StatsClock {
        day: dec15.day(), month: dec15.month_key(), day_of_month: 15, hour: 12,
    };
    let q = DaysQuery {
        clock,
        cross_ink: &CrossInkHistory::default(),
        weekdays: &[0; 7],
        import_status: ArchiveStatus::Absent,
        anchor: DaysWindowAnchor::default(),
        cached_oldest: None,
        count: 28,
    };
    let (days, _, _) = query_history_days(&l_long, &q, |m, out| {
        if m == jan27 { ArchiveStatus::Corrupt } // oldest month outside 28-day window!
        else if m == dec27 - 1 { *out = month_with_daily(m, &[1800; 30], None); ArchiveStatus::Loaded }
        else { ArchiveStatus::Absent }
    });
    assert!(days.ledger_fault_seen, "corrupt oldest-month boundary read must set Days ledger_fault_seen");

    // R4-2: Opening Activity on post-newest month (Jan 2028) when ledger ends Dec 2027 does NOT set ledger_fault_seen.
    let jan28 = 2028 * 12;
    let act_post = query_history_activity(
        jan28,
        CivilDate::from_ymd(2028, 1, 10),
        &l_long,
        None,
        None,
        true,
        |m, out| {
            if m <= dec27 && m >= jan27 {
                *out = month_with_daily(m, &[1800; 31][..days_in_month(m)], None);
                ArchiveStatus::Loaded
            } else {
                ArchiveStatus::Absent
            }
        },
    );
    assert!(!act_post.ledger_fault_seen, "post-newest month outside ledger bounds must not flag ledger_fault_seen");
    assert!(!act_post.coverage.has_errors());

    // R4-3: Year K2 and All-time K2 agree when one day is capped at u16::MAX with intact uncapped buckets.
    let jan26 = 2026 * 12;
    let mut y26_cap = Vec::new();
    let mut tot_cap = 0u32;
    for mi in 0..12u16 {
        let mk = jan26 + mi;
        let mut d = [0u16; 31];
        d[0] = if mi == 0 { u16::MAX } else { 65_535 }; // capped day, exact bucket sum = 65535 + 3*600 = 67335
        d[7] = 600; d[14] = 600; d[21] = 600;
        let mm = month_with_daily(mk, &d[..days_in_month(mk)], None);
        tot_cap += mm.bucket_seconds[0];
        y26_cap.push((mk, ArchiveStatus::Loaded, mm));
    }
    let l_cap = build_ledger(jan26, jan26 + 11, y26_cap[11].2, tot_cap);
    let sel_yr_cap = run_reducer(InsightScope::Year { focal_year: 2026 }, CivilDate::from_ymd(2027, 2, 1), CoverageProof::IntervalVerified, &l_cap, &y26_cap);
    let sel_at_cap = run_reducer(InsightScope::AllTime, CivilDate::from_ymd(2027, 2, 1), CoverageProof::IntervalVerified, &l_cap, &y26_cap);
    assert_eq!(sel_yr_cap.lead.map(|c| c.code), Some(InsightCode::K2));
    assert_eq!(sel_at_cap.lead.map(|c| c.code), Some(InsightCode::K2), "All-time K2 must agree with Year K2 on capped day with intact buckets");

    // R4-5: T4 suppresses 4800s weekend of 4801s total (both format as 1 h 20 min, false tie).
    let oct27 = 2027 * 12 + 9; // Oct 2027 has 10 weekend days (Sat/Sun)
    let mut d_t4 = [0u16; 31];
    let oct1 = CivilDate::first_of_month(oct27).unwrap();
    let mut wknd_cnt = 0;
    let mut wkday_set = false;
    for i in 0..31 {
        let wd = crate::stats_graph_data::stats_weekday(oct1.day() + i as u16);
        if wd >= 5 && wknd_cnt < 8 {
            d_t4[i] = 600;
            wknd_cnt += 1;
        } else if wd < 5 && !wkday_set {
            d_t4[i] = 1; // 1 weekday second -> total 4801s (both format as "1 h 20 min"!)
            wkday_set = true;
        }
    }
    let m_t4 = month_with_daily(oct27, &d_t4, None);
    let l_t4 = build_ledger(oct27, oct27, m_t4, m_t4.bucket_seconds[0]);
    let sel_t4 = run_reducer(
        InsightScope::Month { focal_month: oct27 },
        CivilDate::from_ymd(2027, 11, 1),
        CoverageProof::IntervalVerified,
        &l_t4,
        &[(oct27, ArchiveStatus::Loaded, m_t4)],
    );
    assert_ne!(sel_t4.lead.map(|c| c.code), Some(InsightCode::T4), "T4 must suppress unequal seconds collapsing to same formatted duration");
}

#[test]
fn round5_full_year_calendar_reread_catches_one_second_shortfall() {
    let jan27 = 2027 * 12;
    let mut months = Vec::new();
    let mut tot = 0u32;
    for mi in 0..12u16 {
        let mk = jan27 + mi;
        let mm = month_with_daily(mk, &[1800; 31][..days_in_month(mk)], None);
        tot += mm.bucket_seconds[0];
        months.push(mm);
    }
    // Ledger expects tot + 1 (e.g., one archive fell back to a 1s-older valid A/B record).
    let ledger = build_ledger(jan27, jan27 + 11, months[11], tot + 1);
    let cal = HistoryCalendar::query(
        CivilDate::from_ymd(2027, 1, 1).unwrap(),
        true,
        CivilDate::from_ymd(2028, 1, 10),
        &ledger,
        None,
        |m, out| {
            if m >= jan27 && m <= jan27 + 11 {
                *out = months[usize::from(m - jan27)];
                ArchiveStatus::Loaded
            } else {
                ArchiveStatus::Absent
            }
        },
    );
    assert!(!cal.ledger_fault_seen);
    assert!(!cal.inconsistent_totals, "legitimate undated residual/shortfall must preserve dated calendar facts");
    assert_eq!(cal.accounting, AccountingCheck::Disproved, "full-ledger Year reread shortfall must disprove accounting");
    assert_eq!(cal.seconds, tot, "dated calendar seconds remain intact despite undated residual");
}

#[test]
fn round6_days_shortfall_and_year_activity_accounting_verification() {
    let jan27 = 2027 * 12;
    let feb27 = jan27 + 1;
    let m_jan = month_with_daily(jan27, &[1800; 31], None);
    let mut feb_days = [0u16; 28];
    for d in &mut feb_days[..10] { *d = 900; } // activity only through Feb 10 (clock date)
    let m_feb = month_with_daily(feb27, &feb_days, None);
    let sum2 = m_jan.bucket_seconds[0] + m_feb.bucket_seconds[0];

    // R6-1: Days covering full 2-month ledger catches 1s shortfall as AccountingCheck::Disproved.
    let l_short = build_ledger(jan27, feb27, m_feb, sum2 + 1);
    let feb10 = CivilDate::from_ymd(2027, 2, 10).unwrap();
    let q = DaysQuery {
        clock: crate::stats_clock::StatsClock {
            day: feb10.day(), month: feb10.month_key(), day_of_month: 10, hour: 12,
        },
        cross_ink: &CrossInkHistory::default(),
        weekdays: &[0; 7],
        import_status: ArchiveStatus::Absent,
        anchor: DaysWindowAnchor::default(),
        cached_oldest: None,
        count: 35,
    };
    let (days_short, _, _) = query_history_days(&l_short, &q, |m, out| {
        if m == jan27 { *out = m_jan; ArchiveStatus::Loaded } else { ArchiveStatus::Absent }
    });
    assert_eq!(days_short.accounting, AccountingCheck::Disproved, "full-ledger Days 1s shortfall must disprove accounting");
    let l_exact = build_ledger(jan27, feb27, m_feb, sum2);
    let (days_ok, _, _) = query_history_days(&l_exact, &q, |m, out| {
        if m == jan27 { *out = m_jan; ArchiveStatus::Loaded } else { ArchiveStatus::Absent }
    });
    assert_eq!(days_ok.accounting, AccountingCheck::Verified, "full-ledger Days exact sum establishes Verified");

    // R6-2: Year covering complete Jan..Jul establishes AccountingCheck::Verified without visiting All time;
    // Activity on a <=6-month full ledger also establishes AccountingCheck::Verified.
    let mut months7 = Vec::new();
    let mut tot7 = 0u32;
    for mi in 0..7u16 {
        let mk = jan27 + mi;
        let mm = month_with_daily(mk, &[1800; 31][..days_in_month(mk)], None);
        tot7 += mm.bucket_seconds[0];
        months7.push(mm);
    }
    let l7 = build_ledger(jan27, jan27 + 6, months7[6], tot7);
    let cal_ok = HistoryCalendar::query(
        CivilDate::from_ymd(2027, 1, 1).unwrap(),
        true,
        CivilDate::from_ymd(2027, 8, 1),
        &l7,
        None,
        |m, out| {
            if m >= jan27 && m <= jan27 + 6 {
                *out = months7[usize::from(m - jan27)];
                ArchiveStatus::Loaded
            } else {
                ArchiveStatus::Absent
            }
        },
    );
    assert_eq!(cal_ok.accounting, AccountingCheck::Verified, "full-ledger Year reread must establish Verified");

    let act_ok = query_history_activity(
        feb27,
        CivilDate::from_ymd(2027, 3, 1),
        &l_exact,
        None,
        None,
        false,
        |m, out| {
            if m == jan27 { *out = m_jan; ArchiveStatus::Loaded } else { ArchiveStatus::Absent }
        },
    );
    assert_eq!(act_ok.accounting, AccountingCheck::Verified, "full-ledger Activity exact sum must establish Verified");
}

#[test]
fn round7_days_boundary_full_ledger_and_opening_year_accounting() {
    let jan27 = 2027 * 12;
    let feb27 = jan27 + 1;
    let mar27 = jan27 + 2;
    let m_jan = month_with_daily(jan27, &[1800; 31], None);
    let m_feb = month_with_daily(feb27, &[1200; 28], None);
    let mut mar_days = [0u16; 31];
    for d in &mut mar_days[..20] { *d = 900; }
    let m_mar = month_with_daily(mar27, &mar_days, None);
    let sum3 = m_jan.bucket_seconds[0] + m_feb.bucket_seconds[0] + m_mar.bucket_seconds[0];

    // R7-1: 35-day X3 window ending Mar 20 reads Feb+Mar visually plus Jan for oldest-month bound;
    // all 3 months are read, so a 1s Jan shortfall must return Disproved (not Unknown).
    let l_short = build_ledger(jan27, mar27, m_mar, sum3 + 1);
    let mar20 = CivilDate::from_ymd(2027, 3, 20).unwrap();
    let clock = crate::stats_clock::StatsClock {
        day: mar20.day(), month: mar20.month_key(), day_of_month: 20, hour: 12,
    };
    let q = DaysQuery {
        clock,
        cross_ink: &CrossInkHistory::default(),
        weekdays: &[0; 7],
        import_status: ArchiveStatus::Absent,
        anchor: DaysWindowAnchor::default(),
        cached_oldest: None,
        count: 35,
    };
    let (days_short, _, _) = query_history_days(&l_short, &q, |m, out| {
        if m == jan27 { *out = m_jan; ArchiveStatus::Loaded }
        else if m == feb27 { *out = m_feb; ArchiveStatus::Loaded }
        else { ArchiveStatus::Absent }
    });
    assert_eq!(days_short.accounting, AccountingCheck::Disproved, "Days reading Jan(bound)+Feb+Mar with 1s shortfall must disprove accounting");

    // R7-2: Opening query_history_overview landing directly on Year establishes Verified accounting.
    let l_exact = build_ledger(jan27, mar27, m_mar, sum3);
    let overview = query_history_overview(
        &l_exact,
        clock,
        |m, out| {
            if m == jan27 { *out = m_jan; ArchiveStatus::Loaded }
            else if m == feb27 { *out = m_feb; ArchiveStatus::Loaded }
            else { ArchiveStatus::Absent }
        },
        None,
        ArchiveStatus::Absent,
        true,
    );
    match overview {
        HistoryOverview::Year(cal) => {
            assert_eq!(cal.accounting, AccountingCheck::Verified, "opening Year covering full ledger must set Verified");
        }
        HistoryOverview::AllTime(_) => panic!("expected opening Year view"),
    }
}
