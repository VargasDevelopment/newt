//! Source-only expectations. No compiler/test execution accompanied this packet.
use newt_core::{
    frame::FRAME_BYTES,
    preferences::{Orientation, ViewSettings, geometry},
};
use newt_device_ui::stats::*;
use newt_device_ui::*;
fn portrait() -> Geometry {
    geometry(ViewSettings {
        orientation: Orientation::Portrait,
        ..Default::default()
    })
}
fn bytes(b: &[u8]) -> &[u8] {
    &b[..b.iter().position(|v| *v == 0).unwrap_or(b.len())]
}
#[test]
fn build_identity_vectors_preserve_tail() {
    for (id, date, expected) in [
        (
            Some(b"c83f64b673ec".as_slice()),
            Some(b"2026-10-27".as_slice()),
            Some("Build c83f64b673ec · Oct 27, 2026"),
        ),
        (
            Some(b"c83f64b673ec-dirty".as_slice()),
            Some(b"2026-10-27".as_slice()),
            Some("Build c83f64b673ec-dirty"),
        ),
        // The reference checks day 1..31, not calendar validity.
        (
            Some(b"012345abcdef".as_slice()),
            Some(b"0000-02-31".as_slice()),
            Some("Build 012345abcdef · Feb 31, 0"),
        ),
        (None, Some(b"2026-10-27".as_slice()), None),
        (
            Some(b"C83f64b673ec".as_slice()),
            Some(b"2026-10-27".as_slice()),
            None,
        ),
        (
            Some(b"c83f64b673ec-dirty".as_slice()),
            Some(b"2026-13-27".as_slice()),
            None,
        ),
        (Some(b"c83f64b673ec".as_slice()), None, None),
    ] {
        let mut out = [0xa5; 48];
        assert_eq!(
            format_build_line(BuildIdentity { id, date, ..Default::default() }, &mut out),
            expected.is_some()
        );
        if let Some(e) = expected {
            assert_eq!(bytes(&out), e.as_bytes());
            assert!(out[e.len() + 1..].iter().all(|v| *v == 0xa5));
        } else {
            assert_eq!(out[0], 0);
            assert!(out[1..].iter().all(|v| *v == 0xa5));
        }
    }
}
#[test]
fn formatting_is_bounded_and_null_capable() {
    let mut out = [0xa5; 32];
    format_stats_duration(4359, &mut out);
    assert_eq!(bytes(&out), b"1 h 12 min");
    assert_eq!(out[11], 0xa5);
    format_stats_duration(59, &mut out);
    assert_eq!(bytes(&out), b"0 min");
    let mut tiny = [0xa5; 4];
    format_stats_duration(3600, &mut tiny);
    assert_eq!(&tiny, b"1 h\0");
    format_stats_duration(0, &mut []);
    for (d, s) in [
        (0, b"Not recorded".as_slice()),
        (0xfffe, b"No date"),
        (0xffff, b"Unknown"),
    ] {
        format_stats_day(d, &mut out);
        assert_eq!(bytes(&out), s);
    }
}
#[test]
fn off_extras_leave_every_byte_untouched_and_invalid_geometry_is_rejected() {
    let mut frame = [0xa5; FRAME_BYTES];
    let home = HomeData::default();
    let e = SleepExtras::default();
    render_sleep_extras(&DeviceInfo::default(), &e, &home, Some(&mut frame), portrait(), false);
    assert!(frame.iter().all(|v| *v == 0xa5));
    assert!(!sleep_inverted(&e));
    render_sleep_extras(&DeviceInfo::default(), &e, &home, None, portrait(), true);
    let mut bad = portrait();
    bad.width = 0;
    render_sleep_ui(&DeviceInfo::default(), Some(&mut frame), bad, false);
    assert!(frame.iter().all(|v| *v == 0xa5));
}
#[test]
fn dots_have_independent_pixel_expectations_and_selector_complements() {
    let e = SleepExtras {
        week: true,
        days: 1,
        ..Default::default()
    };
    let mut dark = [0; FRAME_BYTES];
    let mut light = [255; FRAME_BYTES];
    render_sleep_extras(&DeviceInfo::default(), &e, &HomeData::default(), Some(&mut dark), portrait(), false);
    render_sleep_extras(&DeviceInfo::default(), &e, &HomeData::default(), Some(&mut light), portrait(), true);
    for (a, b) in dark.iter().zip(light) {
        assert_eq!(*a, !b);
    }
    // Portrait: top=(792-416)/2+420=608. No title: dot cy=608+11+8=627.
    let pixel = |x: usize, y: usize| dark[y * 66 + x / 8] & (0x80 >> (x % 8)) != 0;
    assert!(!pixel(186, 627)); // six days ago: hollow centre
    assert!(pixel(342, 627)); // today: filled centre
    assert!(pixel(342, 641)); // today's underline
    assert_eq!(&dark[..16 * 66], &[0; 16 * 66]);
}
#[test]
fn statistics_source_runs_once_for_the_shown_view_even_without_frame() {
    use newt_core::reading_history::{HistoryView, HistoryVisit, X3_SYSTEM_DAYS};
    use newt_device_ui::reading_history::ReadingHistoryView;
    let mut calls = 0;
    let mut source = |visit: &mut HistoryVisit, days: u8, data: &mut ReadingHistoryView| {
        calls += 1;
        assert_eq!(days, X3_SYSTEM_DAYS);
        assert_eq!(visit.view, HistoryView::Days);
        assert!(data.availability == StatsAvailability::Unavailable);
    };
    let mut visit = HistoryVisit::default();
    visit.view = HistoryView::Days;
    render_stats_to(&mut visit, &SystemBar::default(), None, &mut source, &mut ());
    assert_eq!(calls, 1);
}
#[test]
fn stats_header_and_history_share_one_rtc_snapshot_across_midnight_and_faults() {
    use newt_core::{
        reading_history::{CivilDate, HistoryVisit},
        stats_clock::stats_session_clock,
        time_zone::TimeZone,
    };
    use newt_device_ui::home_clock::read_home_clock;

    let bcd = |v: u8| ((v / 10) << 4) | (v % 10);
    let snap = |year: u16, month: u8, day: u8, hour: u8, minute: u8| {
        let mut raw = [0u8; 16];
        raw[1] = bcd(minute);
        raw[2] = bcd(hour);
        raw[3] = 6;
        raw[4] = bcd(day);
        raw[5] = bcd(month);
        raw[6] = bcd((year - 2000) as u8);
        raw
    };
    let decode = |raw: Option<&[u8; 16]>, text: &mut [u8; 5]| {
        let _ = read_home_clock(raw, TimeZone::Utc, text);
        stats_session_clock(raw, TimeZone::Utc, None)
    };
    let before_midnight = snap(2026, 4, 11, 23, 59);
    let after_midnight = snap(2026, 4, 12, 0, 1);
    let mut reads = 0usize;
    let mut visit = HistoryVisit::default();

    let (c1, b1) = visit.observe_clock_with_bar(|t| { reads += 1; decode(Some(&before_midnight), t) });
    let (c2, b2) = visit.observe_clock_with_bar(|t| { reads += 1; decode(Some(&after_midnight), t) });
    let (c3, b3) = visit.observe_clock_with_bar(|t| { reads += 1; decode(None, t) });
    assert_eq!(reads, 1);
    assert_eq!(&b1, b"23:59");
    assert_eq!(CivilDate::from_clock(c1), CivilDate::from_ymd(2026, 4, 11));
    assert_eq!((c2, b2), (c1, b1));
    assert_eq!((c3, b3), (c1, b1));

    let mut failed = HistoryVisit::default();
    let (bad_c, bad_b) = failed.observe_clock_with_bar(|t| decode(None, t));
    assert_eq!(&bad_b, b"--:--");
    assert!(!bad_c.trusted());
}
#[test]
fn reading_history_renders_distinct_frames_for_coverage_and_import_states() {
    use newt_core::reading_history::{
        ActivityDayKind, ActivityMonthSpan, ArchiveStatus, CivilDate, CompareState, CompareStop,
        CompareYear, DayEvidence, HistoryActivity, HistoryCompare, HistoryDays, HistoryHabits,
        HistoryPeriods, HistorySummary, HistoryView, HistoryVisit,
    };
    use newt_device_ui::reading_history::{HistoryContent, INSIGHTS_CREDIT};

    let render_avail = |view: HistoryView, availability: StatsAvailability, content: HistoryContent| {
        let mut frame = [0u8; FRAME_BYTES];
        let mut visit = HistoryVisit::default();
        visit.view = view;
        let mut content = content;
        render_stats_to(&mut visit, &SystemBar::default(), Some(&mut frame), &mut |_, _, data| {
            data.availability = availability;
            data.content = core::mem::take(&mut content);
        }, &mut ());
        frame
    };
    let render = |view, content| render_avail(view, StatsAvailability::Ready, content);

    // Unreadable CrossInk import must NOT render like empty-history onboarding.
    let empty_all = render(HistoryView::AllTime, HistoryContent::AllTime(HistorySummary::default()));
    let corrupt_imp = render(HistoryView::AllTime, HistoryContent::AllTime(HistorySummary {
        import_status: ArchiveStatus::Corrupt, ..HistorySummary::default()
    }));
    assert_ne!(empty_all, corrupt_imp);

    // Days: verified zero vs all-absent vs partial-coverage vs imports-only vs current ("so far")
    // windows must all render distinctly.
    let last_day = CivilDate::from_ymd(2026, 3, 14).unwrap().day();
    let mut verified_zero = HistoryDays::default();
    verified_zero.graph.last_day = last_day;
    verified_zero.graph.count = 28;
    verified_zero.covered_days = 28;
    verified_zero.native_covered_days = 28;
    verified_zero.clock_trusted = true;
    verified_zero.evidence[..28].fill(DayEvidence::VerifiedZero);
    let mut current_so_far = verified_zero;
    current_so_far.window_includes_today = true;
    let mut absent = verified_zero;
    absent.covered_days = 0;
    absent.native_covered_days = 0;
    absent.missing_days = 28;
    absent.evidence[..28].fill(DayEvidence::AbsentArchive);
    let mut partial = verified_zero;
    partial.covered_days = 14;
    partial.native_covered_days = 14;
    partial.missing_days = 14;
    partial.evidence[14..28].fill(DayEvidence::AbsentArchive);
    let mut imported_only = HistoryDays::default();
    imported_only.graph.last_day = last_day;
    imported_only.graph.count = 28;
    imported_only.covered_days = 1;
    imported_only.imported_days = 1;
    imported_only.qualifying_days = 1;
    imported_only.evidence[27] = DayEvidence::Imported;
    let f_zero = render(HistoryView::Days, HistoryContent::Days(verified_zero));
    let f_so_far = render(HistoryView::Days, HistoryContent::Days(current_so_far));
    let f_absent = render(HistoryView::Days, HistoryContent::Days(absent));
    let f_partial = render(HistoryView::Days, HistoryContent::Days(partial));
    let f_imported = render(HistoryView::Days, HistoryContent::Days(imported_only));
    assert_ne!(f_zero, f_so_far);
    assert_ne!(f_zero, f_absent);
    assert_ne!(f_zero, f_partial);
    assert_ne!(f_absent, f_partial);
    assert_ne!(f_zero, f_imported);

    // Time of day: unavailable buckets vs trustworthy Unknown-only chart vs empty onboarding,
    // and positive 59s Morning bucket vs 0s Morning bucket (< 1 min vs 0 min).
    let empty_per = render(HistoryView::TimeOfDay, HistoryContent::TimeOfDay(HistoryPeriods::default()));
    let unavail_per = render(HistoryView::TimeOfDay, HistoryContent::TimeOfDay(HistoryPeriods {
        authoritative_total: 2400, attributed_total: 0, exact_unknown_supported: false,
        ..HistoryPeriods::default()
    }));
    let mut unknown_only = HistoryPeriods {
        authoritative_total: 900, attributed_total: 0, exact_unknown_supported: true,
        ..HistoryPeriods::default()
    };
    unknown_only.graph.unknown_seconds = 900;
    let f_unknown_only = render(HistoryView::TimeOfDay, HistoryContent::TimeOfDay(unknown_only));
    assert_ne!(empty_per, unavail_per);
    assert_ne!(unavail_per, f_unknown_only);
    assert_ne!(empty_per, f_unknown_only);
    let mut sub_min_per = HistoryPeriods {
        authoritative_total: 659, attributed_total: 659, exact_unknown_supported: true,
        ..HistoryPeriods::default()
    };
    sub_min_per.graph.seconds = [59, 600, 0, 0];
    let mut zero_morning = sub_min_per;
    zero_morning.graph.seconds = [0, 600, 0, 0];
    zero_morning.authoritative_total = 600;
    zero_morning.attributed_total = 600;
    assert_ne!(
        render(HistoryView::TimeOfDay, HistoryContent::TimeOfDay(sub_min_per)),
        render(HistoryView::TimeOfDay, HistoryContent::TimeOfDay(zero_morning)),
    );

    // Insights Activity: renders curve, sparse fallback, undated state, and verbatim credit band
    // (present on Insights views only, never on Stats views).
    assert_eq!(INSIGHTS_CREDIT, b"Powered by Amphibious Intelligence.");
    let mut act = HistoryActivity::default();
    act.focal_month = 2028 * 12 + 4;
    act.month_count = 1;
    act.months[0] = ActivityMonthSpan {
        month: act.focal_month, start_idx: 0, day_count: 14, status: ArchiveStatus::Loaded,
        pre_start: false, missing_days: 0,
    };
    act.day_count = 14;
    act.clock_trusted = true;
    act.has_any_raw = true;
    act.max_raw_seconds = 1800;
    act.max_mean_num_sec = 1800 * 7;
    act.plotted_means = 8;
    act.adjacent_mean_pairs = 7;
    for i in 0..14 {
        act.raw_seconds[i] = 1800;
        act.kinds[i] = if i < 6 { ActivityDayKind::Warmup } else { ActivityDayKind::Plotted };
        if i >= 6 { act.mean_num_sec[i] = 1800 * 7; }
    }
    let f_act_curve = render(HistoryView::Activity, HistoryContent::Activity(act));
    let mut act_sparse = act;
    act_sparse.adjacent_mean_pairs = 0;
    let f_act_sparse = render(HistoryView::Activity, HistoryContent::Activity(act_sparse));
    let f_act_undated = render(HistoryView::Activity, HistoryContent::Undated);
    let f_stats_undated = render(HistoryView::Month, HistoryContent::Undated);
    assert_ne!(f_act_curve, f_act_sparse);
    assert_ne!(f_act_curve, f_act_undated);
    assert_ne!(f_act_undated, f_stats_undated);
    // Verbatim credit band y = 640..656 has ink on every Insights state (including Undated,
    // None, and non-Ready availability states) and NEVER on Stats views or Stats error states.
    let credit_ink = |f: &[u8; FRAME_BYTES]| {
        let row = newt_core::frame::WIDTH / 8;
        (640..656usize).any(|y| f[y * row..(y + 1) * row].iter().any(|&b| b != 0))
    };
    assert!(credit_ink(&f_act_curve) && credit_ink(&f_act_undated));
    assert!(credit_ink(&render_avail(HistoryView::Activity, StatsAvailability::Ready, HistoryContent::None)));
    for avail in [StatsAvailability::Counting, StatsAvailability::Newer, StatsAvailability::Unavailable] {
        assert!(credit_ink(&render_avail(HistoryView::Activity, avail, HistoryContent::None)), "missing credit on Insights {}", avail as u8);
        assert!(!credit_ink(&render_avail(HistoryView::AllTime, avail, HistoryContent::None)), "unexpected credit on Stats {}", avail as u8);
    }
    assert!(!credit_ink(&f_stats_undated));

    // Habits: a ring with weekday bars, a loaded month with no attributed time (no ring) and an
    // absent archive all differ, and each keeps the credit.
    let mut habits = HistoryHabits {
        month: 2027 * 12 + 10, status: ArchiveStatus::Loaded, clock_trusted: true, covered_days: 30,
        buckets: [135 * 60, 105 * 60, 390 * 60, 90 * 60], weekday_days: [5, 5, 4, 4, 4, 4, 4],
        ..HistoryHabits::default()
    };
    for (i, min) in [25u32, 0, 90, 70, 55, 170, 310].into_iter().enumerate() { habits.weekday_seconds[i] = min * 60; }
    let f_ring = render(HistoryView::Habits, HistoryContent::Habits(habits));
    let f_no_ring = render(HistoryView::Habits, HistoryContent::Habits(HistoryHabits { buckets: [0; 4], ..habits }));
    let f_absent = render(HistoryView::Habits, HistoryContent::Habits(HistoryHabits { status: ArchiveStatus::Absent, ..habits }));
    assert_ne!(f_ring, f_no_ring);
    assert_ne!(f_no_ring, f_absent);
    assert!(credit_ink(&f_ring) && credit_ink(&f_no_ring) && credit_ink(&f_absent));

    // Compare: equal-length years plot daily, a leap pairing plots monthly, a stopped series
    // differs from a complete one, and the no-pair fallback keeps the credit.
    let year = |year: u16, sec: u16| {
        let mut y = CompareYear { year, ..CompareYear::default() };
        y.valid_days = y.length();
        y.days[..usize::from(y.valid_days)].fill(sec);
        y
    };
    let daily = HistoryCompare { earlier: year(2026, 1800), later: year(2027, 2400), ..HistoryCompare::default() };
    let leap = HistoryCompare { earlier: year(2027, 1800), later: year(2028, 2400), ..HistoryCompare::default() };
    let mut gap = daily;
    (gap.later.valid_days, gap.later.stop) = (120, CompareStop::Missing);
    let f_daily = render(HistoryView::Compare, HistoryContent::Compare(daily));
    let f_gap = render(HistoryView::Compare, HistoryContent::Compare(gap));
    let f_early = render(HistoryView::Compare, HistoryContent::Compare(HistoryCompare { state: CompareState::TooEarly, ..daily }));
    assert!(!daily.monthly() && leap.monthly());
    assert_ne!(f_daily, render(HistoryView::Compare, HistoryContent::Compare(leap)));
    assert_ne!(f_daily, f_gap);
    assert!(credit_ink(&f_daily) && credit_ink(&f_early));
}
#[test]
fn graph_selection_and_axis_vectors() {
    assert_eq!(stats_day_axis(0, 6), (1, 5));
    assert_eq!(stats_day_axis(3600, 6), (10, 6));
    assert_eq!(stats_graph_days(-1), 7);
    assert_eq!(stats_graph_days(428), 28);
    assert_eq!(stats_graph_days(10000), 42);
    let mut g = newt_core::stats_graph_data::StatsDaysGraph::default();
    g.last_day = 100;
    g.count = 7;
    assert_eq!(stats_graph_slot(&g, 94), 0);
    assert_eq!(stats_graph_slot(&g, 100), 6);
    assert_eq!(stats_graph_slot(&g, 93), -1);
    assert_eq!(stats_graph_slot(&g, 101), -1);
    assert_eq!(stats_graph_position(255).view, StatsGraphView::Summary);
}
#[test]
fn the_newt_dresses_for_each_holiday_on_its_dates_only() {
    use newt_core::{stats_clock::stats_clock, time_zone::ClockTime};
    let on = |year, month, day| {
        HolidayHat::on(stats_clock(ClockTime {
            year,
            month,
            day,
            hour: 9,
            ..ClockTime::default()
        }))
    };
    assert_eq!(on(2026, 10, 31), HolidayHat::Witch);
    assert_eq!(on(2026, 11, 26), HolidayHat::Thanksgiving);
    assert_eq!(on(2030, 11, 28), HolidayHat::Thanksgiving);
    assert_eq!(on(2026, 12, 25), HolidayHat::Christmas);
    for (year, month, day) in [(2026, 11, 25), (2026, 11, 27), (2026, 11, 19), (2030, 11, 21)] {
        assert_eq!(on(year, month, day), HolidayHat::None, "{year}-{month}-{day}");
    }
    // The outfit draws in both planes: the gray planes get its exact complement.
    let draw = |hat, selector| {
        let mut frame = [if selector { 255 } else { 0 }; FRAME_BYTES];
        let mut info = DeviceInfo::default();
        info.hat = hat;
        render_sleep_ui(&info, Some(&mut frame), portrait(), selector);
        frame
    };
    let dressed = draw(HolidayHat::Thanksgiving, false);
    for (a, b) in dressed.iter().zip(draw(HolidayHat::Thanksgiving, true)) {
        assert_eq!(*a, !b);
    }
    // Golden for the owner-approved outfit (#117): pixels it changes and the
    // whole frame, with the wordmark's full stop. Night is the firmware's full
    // inversion of this same frame.
    let plain = draw(HolidayHat::None, false);
    let changed: u32 = dressed
        .iter()
        .zip(plain)
        .map(|(a, b)| (a ^ b).count_ones())
        .sum();
    let fnv = dressed.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
    });
    assert_eq!(
        (changed, fnv),
        (6049, 0xc40e_8c5a_1871_d497),
        "the Thanksgiving outfit differs from the reviewed art"
    );
}

#[test]
fn holiday_outfits_are_off_by_default_and_gate_each_holiday_independently() {
    use newt_core::{stats_clock::{StatsClock, stats_clock}, time_zone::ClockTime};
    let day = |year, month, day| {
        stats_clock(ClockTime { year, month, day, hour: 9, ..ClockTime::default() })
    };
    let dates = [
        (day(2026, 10, 31), HolidayHat::Witch),
        (day(2026, 11, 26), HolidayHat::Thanksgiving),
        (day(2026, 12, 24), HolidayHat::Christmas),
        (day(2026, 12, 25), HolidayHat::Christmas),
    ];
    for (today, _) in dates {
        assert_eq!(HolidayHat::chosen(today, HolidayOutfits::default()), HolidayHat::None);
    }
    let only = [
        HolidayOutfits { halloween: true, ..Default::default() },
        HolidayOutfits { thanksgiving: true, ..Default::default() },
        HolidayOutfits { christmas: true, ..Default::default() },
    ];
    let expected = [HolidayHat::Witch, HolidayHat::Thanksgiving, HolidayHat::Christmas];
    for (outfits, want) in only.into_iter().zip(expected) {
        assert_eq!(HolidayHat::chosen(StatsClock::default(), outfits), HolidayHat::None);
        for (today, natural) in dates {
            assert_eq!(HolidayHat::chosen(today, outfits), if natural == want { want } else { HolidayHat::None });
        }
    }
}

/// The stamp's rows below the mascot hold the word, drawn this far left of the
/// bitmap's columns: the letters and the full stop centre together.
const WORD_LEFT: i32 = 16;
const WORD_TOP: i32 = 308;

/// The centring is of what is seen, the full stop included, not of the bitmap.
#[test]
fn the_mascot_and_the_whole_word_centre_on_the_screen() {
    let landscape = geometry(ViewSettings { orientation: Orientation::LandscapeCw, ..Default::default() });
    for g in [portrait(), landscape] {
        let (w, h) = (i32::from(g.width), i32::from(g.height));
        let top = (h - 416) / 2;
        let mut frame = [0; FRAME_BYTES];
        render_sleep_ui(&DeviceInfo::default(), Some(&mut frame), g, false);
        let ink = |x: i32, y: i32| frame[((y * w + x) / 8) as usize] & (0x80 >> ((y * w + x) % 8)) != 0;
        for (name, rows) in [("mascot", 0..WORD_TOP), ("word", WORD_TOP..416)] {
            let seen: Vec<i32> = (0..w).filter(|&x| rows.clone().any(|y| ink(x, top + y))).collect();
            // Both are an odd number of columns wide: half a pixel off at most.
            assert!((seen[0] + seen[seen.len() - 1] - (w - 1)).abs() <= 1, "{name} in {w}x{h}: {seen:?}");
        }
    }
}

/// The wordmark's full stop on Sleep and Quick Start's stamp. The master
/// circle is centred at (661.6, 159.45), 47.1 across, in the wordmark crop;
/// the stamp's letters fit the crop's at scale 0.4746, offset (2.85, 312.04),
/// drawn WORD_LEFT.
fn stamp_stop() -> (f64, f64, f64) {
    let (scale, left, top) = (0.4746, 2.85 - f64::from(WORD_LEFT), 312.04);
    (left + 661.6 * scale, top + 159.45 * scale, 47.1 * scale)
}

#[test]
fn the_stamp_wordmark_ends_in_a_full_stop_with_the_letters_halo() {
    let (cx, cy, diameter) = stamp_stop();
    let landscape = geometry(ViewSettings { orientation: Orientation::LandscapeCw, ..Default::default() });
    for g in [portrait(), landscape] {
        let (w, h) = (i32::from(g.width), i32::from(g.height));
        let (left, top) = ((w - 304) / 2, (h - 416) / 2);
        for selector in [false, true] {
            // On paper the stop is the only ink right of the letters and their
            // halo; on ink its halo shows as paper. The selector inverts both.
            let draw = |background_ink: bool| {
                let mut frame = [if background_ink != selector { 255 } else { 0 }; FRAME_BYTES];
                draw_brand_stamp(&mut UiCanvas::new(Some(&mut frame), w, h), left, top, selector);
                move |x: i32, y: i32| (frame[((y * w + x) / 8) as usize] & (0x80 >> ((y * w + x) % 8)) != 0) != selector
            };
            let (ink, on_ink) = (draw(false), draw(true));
            let dot: Vec<(i32, i32)> = (top..top + 416)
                .flat_map(|y| (left + 300 - WORD_LEFT..w).map(move |x| (x, y)))
                .filter(|&(x, y)| y >= top + WORD_TOP && ink(x, y))
                .collect();
            assert!(dot.iter().all(|&(x, y)| on_ink(x, y)));
            let n = dot.len() as f64;
            let mean = |f: fn(&(i32, i32)) -> i32| dot.iter().map(|p| f64::from(f(p)) + 0.5).sum::<f64>() / n;
            let span = |f: fn(&(i32, i32)) -> i32| dot.iter().map(f).max().unwrap() - dot.iter().map(f).min().unwrap() + 1;
            assert!((mean(|p| p.0) - f64::from(left) - cx).abs() <= 0.5, "centre x");
            assert!((mean(|p| p.1) - f64::from(top) - cy).abs() <= 0.5, "centre y");
            assert_eq!((span(|p| p.0), span(|p| p.1)), (22, 22), "{diameter:.2} snapped to whole pixels");
            assert!((n - core::f64::consts::PI * 121.0).abs() < 22.0, "a disc, not a box: {n}");
            // Halo: paper everywhere within 3 px of the stop's ink, and inside the clip.
            for &(x, y) in &dot {
                for (dx, dy) in (-3..=3).flat_map(|dx| (-3..=3).map(move |dy| (dx, dy))) {
                    let (hx, hy) = (x + dx, y + dy);
                    if dx * dx + dy * dy <= 9 && !dot.contains(&(hx, hy)) {
                        assert!(!on_ink(hx, hy), "halo at {hx},{hy}");
                        assert!((16..w - 16).contains(&hx) && (16..h - 16).contains(&hy), "inside the clip");
                    }
                }
            }
        }
    }
    // Quick Start draws the same stamp portrait at (112, 84): the halo ends
    // above its paragraph at 84 + 416 + 12.
    assert!(84.0 + cy + diameter / 2.0 + 3.0 < f64::from(84 + 416 + 12));
}

#[test]
fn the_full_stop_leaves_the_letters_and_mascot_and_clears_hats_and_text() {
    let (cx, cy, _) = stamp_stop();
    let landscape = geometry(ViewSettings { orientation: Orientation::LandscapeCw, ..Default::default() });
    let hats = [HolidayHat::None, HolidayHat::Witch, HolidayHat::Thanksgiving, HolidayHat::Christmas];
    for g in [portrait(), landscape] {
        let (w, h) = (i32::from(g.width), i32::from(g.height));
        let (sx, sy) = ((w - 304) / 2 + cx.round() as i32, (h - 416) / 2 + cy.round() as i32);
        // The stop and its halo: the disc of 28 px around its pixel-corner centre.
        let stop = |x: i32, y: i32| (2 * (x - sx) + 1).pow(2) + (2 * (y - sy) + 1).pow(2) <= 28 * 28;
        let render = |hat| {
            let mut frame = [0; FRAME_BYTES];
            let mut info = DeviceInfo::default();
            info.hat = hat;
            render_sleep_ui(&info, Some(&mut frame), g, false);
            frame
        };
        let plain = render(HolidayHat::None);
        let area = |frame: &[u8; FRAME_BYTES]| -> Vec<u8> {
            (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).filter(|&(x, y)| stop(x, y))
                .map(|(x, y)| frame[((y * w + x) / 8) as usize] & (0x80 >> ((y * w + x) % 8))).collect()
        };
        // Nothing drawn after the stamp (hats, "Power to wake") touches the stop.
        for hat in hats {
            assert_eq!(area(&render(hat)), area(&plain), "{hat:?} in {w}x{h}");
        }
        if w < h {
            // Everything outside the stop is the reviewed frame from before it,
            // once the word moves back to the bitmap's columns.
            let mut rest = plain;
            let row = (w / 8) as usize;
            let top = (h - 416) / 2;
            for y in (top + WORD_TOP..top + 416).map(|y| y as usize * row) {
                rest.copy_within(y..y + row - 2, y + (WORD_LEFT / 8) as usize);
                rest[y..y + 2].fill(0);
            }
            for (x, y) in (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).filter(|&(x, y)| stop(x - WORD_LEFT, y)) {
                rest[((y * w + x) / 8) as usize] &= !(0x80 >> ((y * w + x) % 8));
            }
            let fnv = rest.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, &b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3));
            // The frame before the stop, with the stop's disc cleared.
            assert_eq!(fnv, 0x3352_8eca_ee65_c284, "letters, mascot and text are unchanged");
        }
    }
}

/// The pixels `draw` paints: those that come out the same over paper and over ink.
fn painted(draw: impl Fn(&mut [u8; FRAME_BYTES])) -> Vec<bool> {
    let (mut paper, mut ink) = ([0; FRAME_BYTES], [255; FRAME_BYTES]);
    draw(&mut paper);
    draw(&mut ink);
    (0..FRAME_BYTES * 8).map(|i| (paper[i / 8] ^ ink[i / 8]) & (0x80 >> (i % 8)) == 0).collect()
}

/// A title that folds to two rows, a one-row title, and a chapter.
fn sleep_titles() -> (&'static [u8], &'static [u8], [u8; 96]) {
    let mut chapter = [0u8; 96];
    chapter[..18].copy_from_slice(b"Chapter 3: Orchard");
    (b"A very long title about the quiet orchard and the letters we carried home from the shore\0",
     b"The Lantern\0", chapter)
}

/// The class behind the half-covered stop: no sleep panel (title, week,
/// streak line) may paint over the stamp's letters and mascot, the full stop
/// and its halo, a holiday hat, a habit mark or "Power to wake", or come
/// within CLEAR px of them, in either orientation and with every option.
/// Night only inverts the finished frame and the selector only the tones,
/// so neither moves a pixel; both selectors are still checked.
#[test]
fn sleep_panels_keep_clear_of_the_stamp_its_stop_and_the_marks() {
    const CLEAR: i32 = 6;
    let (long, short, chapter) = sleep_titles();
    let habits = [ReadingHabit::Morning, ReadingHabit::Afternoon, ReadingHabit::Evening, ReadingHabit::Night];
    let hats = [HolidayHat::None, HolidayHat::Witch, HolidayHat::Thanksgiving, HolidayHat::Christmas];
    for orientation in [Orientation::Portrait, Orientation::LandscapeCw, Orientation::LandscapeCcw] {
        let g = geometry(ViewSettings { orientation, ..Default::default() });
        let (w, h) = (i32::from(g.width), i32::from(g.height));
        for selector in [false, true] {
            let mut kept = vec![false; FRAME_BYTES * 8];
            let mut keep = |set: Vec<bool>| kept.iter_mut().zip(set).for_each(|(k, p)| *k |= p);
            for hat in hats {
                let mut info = DeviceInfo::default();
                info.hat = hat;
                keep(painted(|f| render_sleep_ui(&info, Some(f), g, selector)));
            }
            for habit in habits {
                let e = SleepExtras { habit, ..Default::default() };
                keep(painted(|f| render_sleep_extras(&DeviceInfo::default(), &e, &HomeData::default(), Some(f), g, selector)));
            }
            // Grow what is kept by CLEAR px in every direction.
            let at = |x: i32, y: i32| (y * w + x) as usize;
            let (left, top) = ((w - 304) / 2, (h - 416) / 2);
            assert!(kept[at(left + 317 - WORD_LEFT, top + 388)] && !kept[at(w / 2, 20)], "the stop is kept, the backdrop is not");
            let mut rows = kept.clone();
            for y in 0..h {
                for x in 0..w {
                    rows[at(x, y)] = (x - CLEAR..=x + CLEAR).any(|nx| (0..w).contains(&nx) && kept[at(nx, y)]);
                }
            }
            let mut near = rows.clone();
            for y in 0..h {
                for x in 0..w {
                    near[at(x, y)] = (y - CLEAR..=y + CLEAR).any(|ny| (0..h).contains(&ny) && rows[at(x, ny)]);
                }
            }
            for title in [Some(long), Some(short), None] {
                for (week, days, streak) in [(false, 0, 0), (true, 0b101_1011, 0), (true, 127, 12)] {
                    let e = SleepExtras { progress: title.is_some(), week, days, streak, habit: ReadingHabit::None };
                    let home = HomeData { book_title: title, chapter_title: chapter, percent: 42, reading_available: true, ..HomeData::default() };
                    let panels = painted(|f| render_sleep_extras(&DeviceInfo::default(), &e, &home, Some(f), g, selector));
                    let hit = (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).find(|&(x, y)| panels[at(x, y)] && near[at(x, y)]);
                    assert_eq!(hit, None, "{orientation:?} selector {selector} title {} week {week} streak {streak}", title.is_some());
                }
            }
        }
    }
}

/// The save warning survives every option: the firmware's order, the screen
/// then its extras, leaves the warning's band as it is without extras.
#[test]
fn sleep_extras_never_cover_the_save_warning() {
    let (long, short, chapter) = sleep_titles();
    let info = DeviceInfo::default().with_storage_notice(Some(newt_core::save_notice::READING_SAVE_UNCONFIRMED.to_bytes_with_nul()), true);
    for orientation in [Orientation::Portrait, Orientation::LandscapeCw, Orientation::LandscapeCcw] {
        let g = geometry(ViewSettings { orientation, ..Default::default() });
        let (stride, h) = (usize::from(g.width) / 8, usize::from(g.height));
        let band = (h - 150) * stride..(h - 55) * stride;
        for selector in [false, true] {
            let mut plain = [0; FRAME_BYTES];
            render_sleep_ui(&info, Some(&mut plain), g, selector);
            let mut bare = [0; FRAME_BYTES];
            render_sleep_ui(&DeviceInfo::default(), Some(&mut bare), g, selector);
            assert_ne!(plain[band.clone()], bare[band.clone()], "the warning is drawn");
            for title in [long, short] {
                for (days, streak) in [(0b101_1011, 0), (127, 12)] {
                    let e = SleepExtras { progress: true, week: true, days, streak, habit: ReadingHabit::Night };
                    let home = HomeData { book_title: Some(title), chapter_title: chapter, percent: 42, reading_available: true, ..HomeData::default() };
                    let mut frame = plain;
                    render_sleep_extras(&info, &e, &home, Some(&mut frame), g, selector);
                    assert_eq!(frame[band.clone()], plain[band.clone()], "{orientation:?} selector {selector} streak {streak}");
                }
            }
        }
    }
}

/// Landscape's title and week slips stand on one line 8 px above the stop's
/// halo (y 422 at 792x528), and their tops are level or whole 28 px lines
/// apart, so they never sit nearly level. Every title length, with and
/// without its progress line, against the week with and without the streak.
#[test]
fn landscape_slips_stand_level_on_one_line() {
    let (long, short, chapter) = sleep_titles();
    for orientation in [Orientation::LandscapeCw, Orientation::LandscapeCcw] {
        let g = geometry(ViewSettings { orientation, ..Default::default() });
        let w = i32::from(g.width);
        for title in [long, short] {
            for percent in [42, -1] {
                for (days, streak) in [(0b101_1011, 0), (127, 12)] {
                    let e = SleepExtras { progress: true, week: true, days, streak, habit: ReadingHabit::None };
                    // No chapter and no percent leaves the title without its progress line.
                    let chapter = if percent < 0 { [0; 96] } else { chapter };
                    let home = HomeData { book_title: Some(title), chapter_title: chapter, percent, reading_available: true, ..HomeData::default() };
                    let panels = painted(|f| render_sleep_extras(&DeviceInfo::default(), &e, &home, Some(f), g, false));
                    // Rows each side of the stamp's 304 columns: (top, bottom).
                    let rows = |columns: core::ops::Range<i32>| {
                        let ys: Vec<i32> = (0..i32::from(g.height))
                            .filter(|&y| columns.clone().any(|x| panels[(y * w + x) as usize]))
                            .collect();
                        (ys[0], ys[ys.len() - 1])
                    };
                    let ((lt, lb), (rt, rb)) = (rows(0..(w - 304) / 2), rows((w + 304) / 2..w));
                    let case = format!("{orientation:?} {} rows {percent}% streak {streak}", if title == long { 2 } else { 1 });
                    assert_eq!((lb, rb), (421, 421), "{case}");
                    assert_eq!((lt - rt) % 28, 0, "{case}: tops {lt} and {rt}");
                }
            }
        }
    }
}

#[test]
fn device_page_button_contracts_match_dispatch_and_catch_drift() {
    use newt_core::time_zone::TIME_ZONE_LABELS;
    use newt_system_ui::{ContractViolation, ListOverlay, ListOverlayResult, dispatch_list_overlay};

    let handles = |state: &AppState, info: &DeviceInfo<'_>, action: Action| -> bool {
        let page = device_page(state);
        if page == DevicePage::FirmwareSwitch && info.firmware_switch == FirmwareSwitch::Switching {
            return false;
        }
        if action == Action::Sleep {
            return true;
        }
        if page == DevicePage::Settings && state.zone_list_open {
            let labels = TIME_ZONE_LABELS.map(|v| Some(v.as_bytes()));
            let list = ListOverlay::new(Some(b"Time zone"), &labels).unwrap();
            let mut focus = state.list_focus;
            return !matches!(
                dispatch_list_overlay(&list, &mut focus, action, Default::default()),
                ListOverlayResult::Unhandled | ListOverlayResult::Clamped
            );
        }
        // Firmware-owned row/page Activate handlers (device_lifecycle.rs / firmware_switch.rs).
        let firmware_activate = action == Action::Activate
            && match page {
                DevicePage::Settings => match state.settings_row {
                    SettingsRow::TimeZone
                    | SettingsRow::TimeFormat
                    | SettingsRow::Update
                    | SettingsRow::Wifi
                    | SettingsRow::QuickStart => true,
                    SettingsRow::FirmwareSwitch => info.firmware_switch != FirmwareSwitch::Missing,
                    _ => false,
                },
                DevicePage::SleepScreen => state.list_focus < 3,
                DevicePage::HolidayOutfits | DevicePage::Developer => true,
                DevicePage::FirmwareSwitch => info.firmware_switch != FirmwareSwitch::Missing,
                // update_entry.rs: Forget, the Forget row, and selectable setup rows act.
                #[cfg(feature = "hub")]
                DevicePage::Sync => {
                    use newt_core::app::SyncSetup;
                    let forget = if state.sync_setup == SyncSetup::Available { 2 } else { 1 };
                    state.sync_forget || state.list_focus == forget
                        || matches!(state.sync_setup, SyncSetup::Available | SyncSetup::Main | SyncSetup::MainUpgrade | SyncSetup::Details)
                }
                _ => false,
            };
        if firmware_activate {
            return true;
        }
        // Hidden Easter eggs: About's Version opens FirstNewt on the 5th Activate;
        // FirstNewt unlocks Developer on Previous/Next sequence.
        if page == DevicePage::About && state.about == AboutView::Version && action == Action::Activate {
            return true;
        }
        if page == DevicePage::FirstNewt && matches!(action, Action::Previous | Action::Next) {
            return true;
        }
        let mut next = *state;
        dispatch(&mut next, action)
    };

    let info_with = |slot| {
        let mut info = DeviceInfo::default();
        info.firmware_switch = slot;
        info
    };
    let base_info = info_with(FirmwareSwitch::Available);
    let rows = [
        SettingsRow::TimeZone,
        SettingsRow::TimeFormat,
        SettingsRow::SleepScreen,
        SettingsRow::Diagnostics,
        SettingsRow::Apps,
        SettingsRow::FirmwareSwitch,
        SettingsRow::Update,
        SettingsRow::Wifi,
        SettingsRow::About,
        SettingsRow::QuickStart,
        #[cfg(feature = "hub")]
        SettingsRow::Sync,
    ];
    for row in rows {
        for slot in [FirmwareSwitch::Available, FirmwareSwitch::Missing] {
            let state = AppState { screen: Screen::Device, settings_row: row, ..AppState::default() };
            let info = info_with(slot);
            let c = device_page_contract(&state, &info);
            assert_eq!(c.verify_dispatch(|a| handles(&state, &info, a)), Ok(()), "{row:?} slot={}", slot as u8);
            assert_eq!(c.verify_physical_dispatch(|i| handles(&state, &info, i.system_action())), Ok(()));
        }
    }
    for focus in [0u8, 7, 14] {
        let state = AppState { screen: Screen::Device, zone_list_open: true, list_focus: focus, ..AppState::default() };
        assert_eq!(device_page_contract(&state, &base_info).verify_dispatch(|a| handles(&state, &base_info, a)), Ok(()));
    }
    for focus in 0..4u8 {
        let state = AppState { screen: Screen::Device, row_open: true, settings_row: SettingsRow::SleepScreen, list_focus: focus, ..AppState::default() };
        assert_eq!(device_page_contract(&state, &base_info).verify_dispatch(|a| handles(&state, &base_info, a)), Ok(()));
    }
    for focus in 0..3u8 {
        let state = AppState { screen: Screen::Device, row_open: true, settings_row: SettingsRow::SleepScreen, holiday_outfits: true, list_focus: focus, ..AppState::default() };
        assert_eq!(device_page_contract(&state, &base_info).verify_dispatch(|a| handles(&state, &base_info, a)), Ok(()));
    }
    {
        use newt_core::reading_history::{
            CivilDate, HistoryDispatch, HistoryMode, HistoryView, HistoryVisit, X3_SYSTEM_DAYS,
        };
        use newt_device_ui::reading_history::history_contract;
        // Unavailable / Counting / Newer states expose Back only.
        for avail in [StatsAvailability::Counting, StatsAvailability::Unavailable, StatsAvailability::Newer] {
            let visit = HistoryVisit::default();
            let contract = history_contract(&visit, avail);
            assert_eq!(
                contract.verify_dispatch(|a| {
                    let mut v = visit;
                    v.dispatch(a, false, X3_SYSTEM_DAYS) != HistoryDispatch::Ignored
                }),
                Ok(()),
                "unavailable state"
            );
        }
        // Ready states across Views mode (single-window and multi-window) and Dates mode.
        let today = CivilDate::from_ymd(2027, 4, 11).unwrap();
        let oldest = CivilDate::from_ymd(2026, 1, 11).unwrap();
        for (view, span_oldest, step_back, mode) in [
            (HistoryView::AllTime, None, false, HistoryMode::Views),
            (HistoryView::Days, None, false, HistoryMode::Views),
            (HistoryView::Days, Some(oldest), false, HistoryMode::Views),
            (HistoryView::Days, Some(oldest), false, HistoryMode::Dates),
            (HistoryView::Days, Some(oldest), true, HistoryMode::Dates),
            (HistoryView::Month, None, false, HistoryMode::Views),
            (HistoryView::Month, Some(oldest), false, HistoryMode::Dates),
            (HistoryView::Month, Some(oldest), true, HistoryMode::Dates),
            (HistoryView::Year, None, false, HistoryMode::Views),
            (HistoryView::Year, Some(oldest), false, HistoryMode::Dates),
            (HistoryView::Year, Some(oldest), true, HistoryMode::Dates),
            (HistoryView::TimeOfDay, None, false, HistoryMode::Views),
            (HistoryView::Annual, Some(oldest), false, HistoryMode::Views),
            (HistoryView::Annual, Some(oldest), true, HistoryMode::Dates),
            (HistoryView::Monthly, Some(oldest), false, HistoryMode::Views),
            (HistoryView::Monthly, Some(oldest), false, HistoryMode::Dates),
            (HistoryView::Activity, None, false, HistoryMode::Views),
            (HistoryView::Activity, Some(oldest), false, HistoryMode::Views),
            (HistoryView::Activity, Some(oldest), false, HistoryMode::Dates),
            (HistoryView::Activity, Some(oldest), true, HistoryMode::Dates),
            (HistoryView::Activity, CivilDate::from_ymd(2027, 3, 1), true, HistoryMode::Dates),
        ] {
            let mut visit = HistoryVisit::default();
            visit.view = view;
            visit.bind_calendar(
                span_oldest.map_or(today.month_key(), CivilDate::month_key),
                today.month_key(),
            );
            visit.observe_snapshot(1, true, Some(today), span_oldest, X3_SYSTEM_DAYS);
            if mode == HistoryMode::Dates {
                assert_eq!(visit.dispatch(Action::Activate, false, X3_SYSTEM_DAYS), HistoryDispatch::Repaint);
            }
            if step_back {
                assert_eq!(visit.dispatch(Action::Previous, false, X3_SYSTEM_DAYS), HistoryDispatch::Repaint);
            }
            let contract = history_contract(&visit, StatsAvailability::Ready);
            assert_eq!(
                contract.verify_dispatch(|a| {
                    let mut h = visit;
                    let horiz = h.dispatch_with_input(a, false, false, X3_SYSTEM_DAYS) != HistoryDispatch::Ignored;
                    let mut v = visit;
                    let vert = matches!(a, Action::Previous | Action::Next)
                        && v.dispatch_with_input(a, false, true, X3_SYSTEM_DAYS) != HistoryDispatch::Ignored;
                    horiz || vert
                }),
                Ok(()),
                "view={view:?} mode={mode:?} step_back={step_back}"
            );
            // Explicitly verify front arrows (vertical=false) against the exact bottom-rail slots
            // on EVERY view and mode (including Dates endpoints), separately from side rocker (vertical=true).
            for (action, slot) in [
                (Action::Previous, newt_system_ui::ButtonSlot::Previous),
                (Action::Next, newt_system_ui::ButtonSlot::Next),
            ] {
                let mut front = visit;
                let handled_front = front.dispatch_with_input(action, false, false, X3_SYSTEM_DAYS) != HistoryDispatch::Ignored;
                assert_eq!(
                    handled_front,
                    contract.buttons.shows(slot),
                    "front {action:?} mismatch for view={view:?} mode={mode:?} step_back={step_back}"
                );
            }
            for rocker in [Action::Previous, Action::Next] {
                let mut s = visit;
                assert_eq!(s.dispatch_with_input(rocker, false, true, X3_SYSTEM_DAYS), HistoryDispatch::Repaint);
                assert_ne!(s.tab(), visit.tab(), "side key must switch tabs");
                assert_eq!(s.mode, HistoryMode::Views, "side key tab switch must leave Dates mode");
            }
        }
    }
    for about in [AboutView::Version, AboutView::WhatsNewRow, AboutView::WhatsNew, AboutView::Updated] {
        let state = AppState { screen: Screen::Device, about, ..AppState::default() };
        assert_eq!(device_page_contract(&state, &base_info).verify_dispatch(|a| handles(&state, &base_info, a)), Ok(()), "{about:?}");
    }
    for (developer, name) in [(false, "FirstNewt"), (true, "Developer")] {
        let state = AppState { screen: Screen::Device, first_newt: true, developer, ..AppState::default() };
        assert_eq!(device_page_contract(&state, &base_info).verify_dispatch(|a| handles(&state, &base_info, a)), Ok(()), "{name}");
    }
    #[cfg(feature = "hub")]
    {
        use newt_core::app::SyncSetup;
        for sync_setup in [SyncSetup::Available, SyncSetup::Main, SyncSetup::MainUpgrade, SyncSetup::On, SyncSetup::Off,
            SyncSetup::Unavailable, SyncSetup::Details] {
            let last = match sync_setup {
                SyncSetup::MainUpgrade => 3,
                SyncSetup::Available | SyncSetup::Main => 2,
                _ => 1,
            };
            for (list_focus, sync_forget) in (0..=last).map(|f| (f, false)).chain([(0, true)]) {
                let state = AppState { screen: Screen::Device, row_open: true, settings_row: SettingsRow::Sync,
                    sync_setup, sync_forget, list_focus, ..AppState::default() };
                let c = device_page_contract(&state, &base_info);
                let label = format!("{sync_setup:?} focus={list_focus} forget={sync_forget}");
                assert_eq!(c.verify_dispatch(|a| handles(&state, &base_info, a)), Ok(()), "{label}");
                assert_eq!(c.verify_physical_dispatch(|i| handles(&state, &base_info, i.system_action())), Ok(()), "{label}");
            }
        }
    }
    let diag = AppState { screen: Screen::Device, row_open: true, settings_row: SettingsRow::Diagnostics, ..AppState::default() };
    assert_eq!(device_page_contract(&diag, &base_info).verify_dispatch(|a| handles(&diag, &base_info, a)), Ok(()));

    for slot in [
        FirmwareSwitch::Available,
        FirmwareSwitch::Missing,
        FirmwareSwitch::Switching,
        FirmwareSwitch::Failed,
        FirmwareSwitch::SaveUnconfirmed,
        FirmwareSwitch::SwitchUnconfirmed,
    ] {
        let state = AppState { screen: Screen::Device, row_open: true, settings_row: SettingsRow::FirmwareSwitch, ..AppState::default() };
        let info = info_with(slot);
        let c = device_page_contract(&state, &info);
        if slot == FirmwareSwitch::Switching {
            assert_eq!(c.buttons, SystemButtons::none());
        }
        assert_eq!(c.verify_dispatch(|a| handles(&state, &info, a)), Ok(()), "slot={}", slot as u8);
    }

    // Negative controls:
    // 1. Showing Back/Restart on FirmwareSwitch::Switching (non-interactive).
    let sw_state = AppState { screen: Screen::Device, row_open: true, settings_row: SettingsRow::FirmwareSwitch, ..AppState::default() };
    let sw_info = info_with(FirmwareSwitch::Switching);
    let mut bad_switching = device_page_contract(&sw_state, &sw_info);
    bad_switching.buttons = SystemButtons::back_confirm(b"Back", Some(b"Restart"));
    assert_eq!(
        bad_switching.verify_dispatch(|a| handles(&sw_state, &sw_info, a)),
        Err(ContractViolation::LabeledUnhandled(Action::Back))
    );
    // 2. Omitting Edit on Settings row 0.
    let settings0 = AppState { screen: Screen::Device, settings_row: SettingsRow::TimeZone, ..AppState::default() };
    let mut missing_edit = device_page_contract(&settings0, &base_info);
    missing_edit.buttons.confirm = None;
    assert_eq!(
        missing_edit.verify_dispatch(|a| handles(&settings0, &base_info, a)),
        Err(ContractViolation::UnlabeledHandled(Action::Activate))
    );
    // 3. Failing to declare FirstNewt's hidden unlock actions as intentionally unlabeled.
    let first = AppState { screen: Screen::Device, first_newt: true, ..AppState::default() };
    let mut undeclared_unlock = device_page_contract(&first, &base_info);
    undeclared_unlock.unlabeled = newt_system_ui::ActionSet::SYSTEM_SLEEP;
    assert_eq!(
        undeclared_unlock.verify_dispatch(|a| handles(&first, &base_info, a)),
        Err(ContractViolation::UnlabeledHandled(Action::Previous))
    );
}

#[test]
fn update_page_button_contracts_match_dispatch_and_catch_drift() {
    use newt_core::{
        update_card::{SlotImage, UpdateOffer, slot_installer::InstallIssue},
        update_manifest::UpdateKind,
        update_online::OnlineCheck,
        wifi_network_store::{PASSWORD_BYTES, workflow::{NativeWipe, Secret, WifiChoice}},
    };
    use newt_device_ui::update::{
        PASSWORD_MINIMUM, Password, UpdateIntent, UpdatePage, UpdateView, WifiJoin, WifiScan,
        add_wifi_network, dispatch_update, update_contract,
    };
    use newt_system_ui::{ContractViolation, PhysicalInput};

    struct NoopWipe;
    impl NativeWipe for NoopWipe {
        fn wipe(&self, bytes: &mut [u8]) {
            bytes.fill(0);
        }
    }
    #[derive(Clone)]
    struct TestSecret<const N: usize> {
        bytes: [u8; N],
        len: usize,
    }
    impl<const N: usize> TestSecret<N> {
        fn empty() -> Self {
            Self { bytes: [0; N], len: 0 }
        }
        fn with_len(len: usize) -> Self {
            let mut s = Self::empty();
            s.len = len.min(N);
            s.bytes[..s.len].fill(b'a');
            s
        }
    }
    impl<const N: usize> Secret<N> for TestSecret<N> {
        fn size(&self) -> usize { self.len }
        fn bytes(&self) -> &[u8; N] { &self.bytes }
        fn clear(&mut self, wipe: &dyn NativeWipe) {
            wipe.wipe(&mut self.bytes);
            self.len = 0;
        }
        fn fill(&mut self, len: usize, _: &dyn NativeWipe, f: &mut dyn FnMut(&mut [u8]) -> bool) -> bool {
            if len > N { return false; }
            if f(&mut self.bytes[..len]) { self.len = len; true } else { false }
        }
    }
    impl Password for TestSecret<PASSWORD_BYTES> {
        fn append(&mut self, text: &[u8]) -> bool {
            if self.len + text.len() > PASSWORD_BYTES { return false; }
            self.bytes[self.len..self.len + text.len()].copy_from_slice(text);
            self.len += text.len();
            true
        }
        fn erase(&mut self) -> bool {
            if self.len == 0 { return false; }
            self.len -= 1;
            self.bytes[self.len] = 0;
            true
        }
    }

    let make_view = || -> UpdateView<'static, TestSecret<PASSWORD_BYTES>, TestSecret<32>> {
        let mut view = UpdateView::new(c"0.13.1", TestSecret::empty(), TestSecret::empty());
        view.card_ready = true;
        view
    };
    let clone_view = |v: &UpdateView<'static, TestSecret<PASSWORD_BYTES>, TestSecret<32>>| {
        let mut copy = UpdateView::new(v.running, v.password.clone(), v.entropy.seed.clone());
        copy.page = v.page;
        copy.offers = v.offers;
        copy.more_files = v.more_files;
        copy.focus = v.focus;
        copy.target = v.target;
        copy.official_return = v.official_return;
        copy.target_name = v.target_name;
        copy.card_ready = v.card_ready;
        copy.rolled_back = v.rolled_back;
        copy.checking = v.checking;
        copy.percent = v.percent;
        copy.issue = v.issue;
        copy.scan = v.scan;
        copy.network_count = v.network_count;
        copy.networks = v.networks;
        copy.network_focus = v.network_focus;
        copy.saved = v.saved;
        copy.joining = v.joining;
        copy.key_row = v.key_row;
        copy.key_column = v.key_column;
        copy.shifted = v.shifted;
        copy.symbols = v.symbols;
        copy.forgetting = v.forgetting;
        copy.committing = v.committing;
        copy.commit = v.commit;
        copy.join = v.join;
        copy.online = v.online;
        copy.quick_start = v.quick_start;
        copy
    };
    let check_view = |v: &UpdateView<'static, TestSecret<PASSWORD_BYTES>, TestSecret<32>>, label: &str| {
        let wipe = NoopWipe;
        let c = update_contract(v);
        let handles_physical = |input: PhysicalInput| {
            let mut copy = clone_view(v);
            dispatch_update(&mut copy, input.system_action(), input.is_vertical(), &wipe) != UpdateIntent::None
        };
        assert_eq!(c.verify_physical_dispatch(handles_physical), Ok(()), "{label}");
    };

    // List page: newer offer, older offer, check row with/without Wi-Fi, no card.
    let mut offer = UpdateOffer { present: true, readable: true, ..UpdateOffer::default() };
    offer.manifest.kind = UpdateKind::Newt;
    offer.manifest.version[..6].copy_from_slice(b"0.14.0");
    let mut list_newer = make_view();
    list_newer.offers[0] = offer;
    for focus in [0u8, 1] {
        list_newer.focus = focus;
        check_view(&list_newer, "list newer no-wifi");
        list_newer.saved = WifiChoice { saved: true, ..WifiChoice::default() };
        check_view(&list_newer, "list newer saved-wifi");
        list_newer.saved = WifiChoice::default();
    }
    let mut list_older = make_view();
    list_older.offers[0] = offer;
    list_older.offers[0].manifest.version[..6].copy_from_slice(b"0.12.0");
    check_view(&list_older, "list older");

    let mut list_no_card = make_view();
    list_no_card.card_ready = false;
    check_view(&list_no_card, "list no-card");

    // Confirm, Installing, Result (error), Online, Network, Join.
    let mut confirm = make_view();
    confirm.offers[0] = offer;
    confirm.target = SlotImage::Other;
    confirm.page = UpdatePage::Confirm;
    check_view(&confirm, "confirm");

    let mut installing = make_view();
    installing.page = UpdatePage::Installing;
    check_view(&installing, "installing");

    let mut result_err = make_view();
    result_err.page = UpdatePage::Result;
    result_err.issue = InstallIssue::Write;
    check_view(&result_err, "result error");

    for online in [OnlineCheck::Joining, OnlineCheck::Downloading, OnlineCheck::Latest, OnlineCheck::Unreachable] {
        let mut v = make_view();
        v.page = UpdatePage::Online;
        v.online = online;
        check_view(&v, "online");
    }
    for committing in [true, false] {
        let mut v = make_view();
        v.page = UpdatePage::Network;
        v.committing = committing;
        check_view(&v, "network commit");
    }
    for join in [WifiJoin::Joining, WifiJoin::Connected, WifiJoin::WrongPassword] {
        let mut v = make_view();
        v.page = UpdatePage::Join;
        v.join = join;
        check_view(&v, "wifi join");
    }

    // Networks list (done): scan row, network row, saved Test/Forget rows.
    let mut networks = make_view();
    networks.page = UpdatePage::Networks;
    networks.scan = WifiScan::Done;
    add_wifi_network(&mut networks, Some(b"HomeNet"), -55, false);
    networks.saved = WifiChoice { saved: true, ..WifiChoice::default() };
    for focus in 0..4u8 {
        networks.network_focus = focus;
        check_view(&networks, "networks");
    }

    // Password keyboard: empty, short, minimum-ready, and full across text, Shift, Delete, Mode, Space, Submit.
    // Row 0 col 0 = '1' (Text), Row 3 col 0 = Shift, Row 3 col 8 = Del, Row 4 col 0 = Mode, Row 4 col 1 = Space, Row 4 col 2 = Save.
    for len in [0usize, PASSWORD_MINIMUM - 1, PASSWORD_MINIMUM, PASSWORD_BYTES] {
        for (row, col) in [(0u8, 0u8), (3, 0), (3, 8), (4, 0), (4, 1), (4, 2)] {
            let mut pw = make_view();
            pw.page = UpdatePage::Password;
            pw.password = TestSecret::with_len(len);
            pw.key_row = row;
            pw.key_column = col;
            check_view(&pw, "password keyboard");
        }
    }

    // Negative controls:
    // 1. Showing Delete on an empty password fails because erase() is a no-op.
    let mut empty_del = make_view();
    empty_del.page = UpdatePage::Password;
    empty_del.key_row = 3;
    empty_del.key_column = 8;
    let mut bad_del = update_contract(&empty_del);
    bad_del.buttons.confirm = Some(b"Delete");
    let wipe = NoopWipe;
    assert_eq!(
        bad_del.verify_dispatch(|a| {
            let mut copy = clone_view(&empty_del);
            dispatch_update(&mut copy, a, false, &wipe) != UpdateIntent::None
        }),
        Err(ContractViolation::LabeledUnhandled(Action::Activate))
    );
    // 2. Showing Type when password is already at PASSWORD_BYTES fails because append() is a no-op.
    let mut full_text = make_view();
    full_text.page = UpdatePage::Password;
    full_text.password = TestSecret::with_len(PASSWORD_BYTES);
    let mut bad_type = update_contract(&full_text);
    bad_type.buttons.confirm = Some(b"Type");
    assert_eq!(
        bad_type.verify_dispatch(|a| {
            let mut copy = clone_view(&full_text);
            dispatch_update(&mut copy, a, false, &wipe) != UpdateIntent::None
        }),
        Err(ContractViolation::LabeledUnhandled(Action::Activate))
    );
    // 3. Dropping Back on Confirm fails because Back is handled.
    let mut missing_back = update_contract(&confirm);
    missing_back.buttons.back = None;
    assert_eq!(
        missing_back.verify_dispatch(|a| {
            let mut copy = clone_view(&confirm);
            dispatch_update(&mut copy, a, false, &wipe) != UpdateIntent::None
        }),
        Err(ContractViolation::UnlabeledHandled(Action::Back))
    );
}
