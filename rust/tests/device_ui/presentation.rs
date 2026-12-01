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
fn statistics_source_runs_once_only_when_its_page_is_selected_even_without_frame() {
    let mut calls = 0;
    let mut source = |shown: StatsGraphPosition, days: u32| {
        calls += 1;
        assert_eq!(days, 28);
        assert_eq!(shown.view, StatsGraphView::Days);
        assert_eq!(shown.back, 63);
        StatsScreenView::default()
    };
    let mut state = AppState {
        screen: Screen::Device,
        settings_row: SettingsRow::ReadingStats,
        row_open: true,
        list_focus: 253,
        ..Default::default()
    };
    render_device_ui(
        &state,
        &DeviceInfo::default(),
        &SystemBar::default(),
        None,
        newt_core::time_zone::TimeZone::Utc,
        None,
        Some(&mut source),
        FIRMWARE_BUILD,
        SleepScreenChoices::default(),
        Default::default(),
        Default::default(),
    );
    state.row_open = false;
    render_device_ui(
        &state,
        &DeviceInfo::default(),
        &SystemBar::default(),
        None,
        newt_core::time_zone::TimeZone::Utc,
        None,
        Some(&mut source),
        FIRMWARE_BUILD,
        SleepScreenChoices::default(),
        Default::default(),
        Default::default(),
    );
    assert_eq!(calls, 1);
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
