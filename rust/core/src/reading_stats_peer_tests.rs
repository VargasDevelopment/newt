// SPDX-License-Identifier: MIT
use super::*;
extern crate std;
use std::{vec, vec::Vec};
use crate::{
    reading_history::{
        CivilDate, HistoryCompare, HistoryHabits, HistoryOverview, Retrospective,
        query_history_compare_into, query_history_habits_into, query_history_overview,
        query_history_periods, query_retrospective_into,
    },
    reading_stats::{RecoveredArchives, StatsSeed, seed_ledger, seed_ledger_with_archives},
    stats_clock::days_from_civil,
};

/// 25 December 2026, 21:00.
fn christmas() -> StatsClock {
    let day = (days_from_civil(2026, 12, 25) - days_from_civil(2000, 1, 1)) as u16;
    assert_eq!((stats_date(day).month, stats_date(day).day), (12, 25));
    StatsClock { day, month: DECEMBER, day_of_month: 25, hour: 21 }
}
const DECEMBER: u16 = 2026 * 12 + 11;

fn month(number: u16, days: &[(usize, u16)], buckets: [u32; 4]) -> StatsMonth {
    let mut month = empty_stats_month(number);
    month.pages = days.len() as u32 * 10;
    month.bucket_seconds = buckets;
    for &(day, seconds) in days { month.day_seconds[day - 1] = seconds; }
    assert_eq!(seconds(&month), days.iter().map(|d| u32::from(d.1)).sum());
    month
}

/// Three months ending on 24 December, mostly at night.
fn origin() -> [StatsMonth; 3] {
    [
        month(DECEMBER - 2, &[(3, 900), (20, 2700)], [900, 0, 0, 2700]),
        month(DECEMBER - 1, &[(9, 1200), (28, 3000)], [0, 1200, 0, 3000]),
        month(DECEMBER, &[(22, 1800), (23, 600), (24, 2400)], [600, 0, 0, 4200]),
    ]
}

fn ledger(months: &[StatsMonth], seed: StatsSeed) -> StatsLedger {
    let mut archives = RecoveredArchives::default();
    for &month in months { archives.observe(month); }
    seed_ledger_with_archives(&seed, &archives)
}

const HUB: [u8; 32] = [7; 32];

/// The card's copy of `months`.
fn copy(months: &[StatsMonth], sessions: u32, finished: i32) -> Vec<u8> {
    let chunks = months.iter().map(|m| chunk_of(m.month).unwrap() + 1).max().unwrap_or(0);
    let (mut pages, mut whole) = (vec![[0; PAGE]], 0);
    for number in 0..chunks {
        let mut chunk = Chunk::default();
        clear(&mut chunk, number);
        for month in months.iter().filter(|m| chunk_of(m.month) == Some(number)) {
            chunk[usize::from(month.month - first_month(number))] = *month;
        }
        let mut page = [0; PAGE];
        put_chunk(&mut page, &chunk);
        seal(&mut page, number.into());
        whole = chain(whole, number.into());
        pages.push(page);
    }
    let origin = Origin::new([1; 16]).unwrap();
    let signature = put_counts(&mut pages[0], &HUB, origin, chunks, whole, sessions, finished, &[0; IMPORT]);
    seal(&mut pages[0], signature);
    pages.concat()
}

fn overlay(bytes: &[u8], today: StatsClock) -> Overlay<'_> { Overlay::new(bytes, &HUB, today) }

fn find(months: &[StatsMonth]) -> impl FnMut(u16, &mut StatsMonth) -> bool {
    |number, out| months.iter().find(|m| m.month == number).is_some_and(|m| { *out = *m; true })
}

fn archive(months: &[StatsMonth]) -> impl FnMut(u16, &mut StatsMonth) -> ArchiveStatus {
    let mut find = find(months);
    move |number, out| if find(number, out) { ArchiveStatus::Loaded } else { ArchiveStatus::Absent }
}

#[test]
fn a_clean_newt_shows_the_same_history_as_the_newt_that_read() {
    let (months, clock) = (origin(), christmas());
    let today = CivilDate::from_clock(clock);
    let seed = StatsSeed { sessions: 7, finished_books: 2, ..StatsSeed::default() };
    let there = ledger(&months, seed);
    let clean = seed_ledger(&StatsSeed::default());
    let bytes = copy(&months, 7, 2);
    let overlay = overlay(&bytes, clock);
    let here = overlay.ledger(&clean);
    assert_eq!(here, there, "merged ledger");
    let mut far = archive(&months);
    let mut near = |number, out: &mut _| overlay.load(&clean, number, out, &mut |_, _| panic!("no local archive"));

    let all = |ledger, load: &mut dyn FnMut(u16, &mut StatsMonth) -> ArchiveStatus| {
        match query_history_overview(ledger, clock, load, None, ArchiveStatus::Absent, false) {
            HistoryOverview::AllTime(summary) => summary,
            HistoryOverview::Year(_) => panic!("All time"),
        }
    };
    let summary = all(&there, &mut far);
    assert_eq!((summary.summary.current_streak, summary.summary.longest_streak, summary.summary.week_seconds),
        (3, 3, 4800));
    assert_eq!(all(&here, &mut near), summary, "All time");
    assert_eq!(
        query_history_periods(&here, clock, &mut near, &[0; 4], 0, None, ArchiveStatus::Absent, here.total_seconds()),
        query_history_periods(&there, clock, &mut far, &[0; 4], 0, None, ArchiveStatus::Absent, there.total_seconds()),
        "Time of day");

    let (mut a, mut b) = (HistoryHabits::default(), HistoryHabits::default());
    query_history_habits_into(DECEMBER, today, &here, None, true, &mut near, &mut a);
    query_history_habits_into(DECEMBER, today, &there, None, true, &mut far, &mut b);
    assert_eq!(a, b, "Habits");
    let (mut a, mut b) = (HistoryCompare::default(), HistoryCompare::default());
    query_history_compare_into(today, &here, None, true, &mut near, &mut a);
    query_history_compare_into(today, &there, None, true, &mut far, &mut b);
    assert!(a == b, "Compare");
    for annual in [false, true] {
        let (mut a, mut b) = (Retrospective::default(), Retrospective::default());
        query_retrospective_into(today.unwrap(), annual, today, &here, None, true, &mut near, &mut a);
        query_retrospective_into(today.unwrap(), annual, today, &there, None, true, &mut far, &mut b);
        assert!(b.available(), "the origin has a review");
        assert!(a == b, "Retrospective");
    }
}

#[test]
fn sleep_habit_counts_every_newt() {
    let months = origin();
    let clean = seed_ledger(&StatsSeed::default());
    let mut none = archive(&[]);
    let bytes = copy(&months, 0, 0);
    let peers = overlay(&bytes, christmas());
    assert_eq!(peers.habit(&clean, 0, &mut none), Some(ReadingHabit::Night));
    assert_eq!(overlay(&[], christmas()).habit(&clean, 0, &mut none), Some(ReadingHabit::None));
    // Local mornings outweigh the peer's nights.
    let local = [month(DECEMBER, &[(1, 9000)], [9000, 0, 0, 0])];
    assert_eq!(peers.habit(&ledger(&local, StatsSeed::default()), 0, &mut none), Some(ReadingHabit::Morning));
    // A local month that cannot be read leaves the local habit in place.
    let both = ledger(&[month(DECEMBER - 1, &[(28, 9000)], [9000, 0, 0, 0]), local[0]], StatsSeed::default());
    assert_eq!(peers.habit(&both, 0, &mut |_, _| ArchiveStatus::Unavailable), None);
}

/// `count` days in a row to `last`, as months.
fn run(last: StatsClock, count: u16, seconds: u16) -> Vec<StatsMonth> {
    let mut months: Vec<StatsMonth> = vec![];
    for day in last.day + 1 - count..=last.day {
        let date = stats_date(day);
        let number = date.year * 12 + u16::from(date.month) - 1;
        if months.last().is_none_or(|m| m.month != number) { months.push(empty_stats_month(number)); }
        let month = months.last_mut().unwrap();
        month.day_seconds[usize::from(date.day) - 1] = seconds;
        month.bucket_seconds[3] += u32::from(seconds);
    }
    months
}

/// The Sleep week over `mine` and `theirs`, with nothing imported.
fn week(mine: &[StatsMonth], theirs: &[StatsMonth], today: StatsClock, unsaved: u32) -> (u8, u16) {
    let bytes = copy(theirs, 0, 0);
    let week = overlay(&bytes, today).week(&ledger(mine, StatsSeed::default()), &CrossInkHistory::default(), true, 0,
        unsaved, &mut archive(mine));
    (week.days, week.streak)
}

/// What Stats calls the current streak over the same reading.
fn stats_streak(mine: &[StatsMonth], theirs: &[StatsMonth], today: StatsClock) -> u16 {
    let bytes = copy(theirs, 0, 0);
    let (overlay, local) = (overlay(&bytes, today), ledger(mine, StatsSeed::default()));
    let load = |number, out: &mut _| overlay.load(&local, number, out, &mut archive(mine));
    match query_history_overview(&overlay.ledger(&local), today, load, None, ArchiveStatus::Absent, false) {
        HistoryOverview::AllTime(summary) => summary.summary.current_streak,
        HistoryOverview::Year(_) => panic!("All time"),
    }
}

#[test]
fn sleep_week_shows_a_peers_streak_as_stats_does() {
    let today = christmas();
    let yesterday = StatsClock { day: today.day - 1, ..today };
    let theirs = run(today, 44, 900);
    assert_eq!(week(&[], &theirs, today, 0), (0x7f, 44));
    assert_eq!(stats_streak(&[], &theirs, today), 44);
    // Today is not yet read: its ring is empty and no count shows.
    let theirs = run(yesterday, 43, 900);
    assert_eq!(week(&[], &theirs, today, 59), (0x7e, 0));
    assert_eq!(week(&[], &theirs, today, 60), (0x7f, 44));
    // The two Newts took turns.
    let mine = [month(DECEMBER, &[(20, 600), (25, 600)], [1200, 0, 0, 0])];
    let mut theirs = run(yesterday, 20, 900);
    theirs.last_mut().unwrap().day_seconds[19] = 0;
    balance(theirs.last_mut().unwrap());
    assert_eq!(week(&mine, &theirs, today, 0), (0x7f, 21));
    assert_eq!(stats_streak(&mine, &theirs, today), 21);
    assert_eq!(week(&[], &theirs, today, 0), (0x5e, 0), "a gap where only this Newt was read");
}

#[test]
fn sleep_week_adds_up_a_day_split_between_newts() {
    let today = christmas();
    for (here, unsaved, there, days) in [(30, 0, 30, 1), (29, 0, 30, 0), (0, 30, 30, 1), (10, 19, 30, 0), (10, 20, 30, 1)] {
        let split = week(&run(today, 1, here), &run(today, 1, there), today, unsaved);
        assert_eq!(split, (days, 0), "{here} + {unsaved} + {there} seconds");
    }
}

#[test]
fn sleep_week_crosses_a_new_year() {
    let day = (days_from_civil(2027, 1, 2) - days_from_civil(2000, 1, 1)) as u16;
    let today = StatsClock { day, month: DECEMBER + 1, day_of_month: 2, hour: 21 };
    assert_eq!(week(&[], &run(today, 7, 60), today, 0), (0x7f, 7));
    // 30 December is short of a minute there, and read here.
    let mut theirs = run(today, 9, 60);
    theirs[0].day_seconds[29] = 59;
    balance(&mut theirs[0]);
    assert_eq!(week(&[], &theirs, today, 0), (0x77, 0));
    let mine = [month(DECEMBER, &[(30, 1)], [1, 0, 0, 0])];
    assert_eq!(week(&mine, &theirs, today, 0), (0x7f, 9));
}

#[test]
fn sleep_week_leaves_out_days_after_today() {
    let today = christmas();
    let tomorrow = StatsClock { day: today.day + 1, ..today };
    assert_eq!(week(&[], &run(tomorrow, 45, 900), today, 0), (0x7f, 44));
    assert_eq!(week(&[], &run(tomorrow, 1, 900), today, 0), (0, 0));
}

#[test]
fn sleep_week_keeps_imported_days_and_counts_only_what_can_be_read() {
    let today = christmas();
    let bytes = copy(&run(today, 3, 900), 0, 0);
    let peers = overlay(&bytes, today);
    let clean = seed_ledger(&StatsSeed::default());
    let mut none = archive(&[]);
    // Ten imported days end where the peer's reading starts.
    let mut import = CrossInkHistory { newest_day: u32::from(today.day) - 3, seconds: 1, ..CrossInkHistory::default() };
    import.days[..2].copy_from_slice(&[0xff, 0x03]);
    let shown = SleepWeek { days: 0x7f, streak: 13 };
    assert_eq!(peers.week(&clean, &import, true, 0, 0, &mut none), shown);
    // An import can supply the entire streak after the last recorded month.
    let october = copy(&[month(DECEMBER - 2, &[(5, 900)], [900, 0, 0, 0])], 0, 0);
    let mut recent = CrossInkHistory { newest_day: today.day.into(), ..import };
    recent.days[1] = 0;
    assert_eq!(overlay(&october, today).week(&clean, &recent, true, 0, 0, &mut none), SleepWeek { streak: 8, ..shown });
    let uncounted = SleepWeek { streak: 0, ..shown };
    // With December on the card too, a missing November invalidates the count.
    let gap = ledger(&[month(DECEMBER, &[(1, 60)], [60, 0, 0, 0])], StatsSeed::default());
    assert_eq!(overlay(&october, today).week(&gap, &recent, true, 0, 0, &mut none), uncounted);
    assert_eq!(peers.week(&clean, &import, false, 0, 0, &mut none), uncounted, "half of the import cannot be read");
    // This card's saved days stay, but Stats would not count them.
    let import = CrossInkHistory::default();
    assert_eq!(peers.week(&clean, &import, true, 0x78, 0, &mut none), uncounted, "days only this card's picture has");
    // Months of this card that are damaged or gone hide the count, not the peers' days.
    let december = ledger(&[month(DECEMBER, &[(1, 60)], [60, 0, 0, 0]), month(DECEMBER + 1, &[(1, 60)], [60, 0, 0, 0])],
        StatsSeed::default());
    for day_of_month in [2, 7] {
        let day = (days_from_civil(2027, 1, day_of_month) - days_from_civil(2000, 1, 1)) as u16;
        let today = StatsClock { day, month: DECEMBER + 1, day_of_month, hour: 21 };
        let bytes = copy(&run(today, 7, 900), 0, 0);
        for status in [ArchiveStatus::Corrupt, ArchiveStatus::Absent, ArchiveStatus::Unavailable] {
            let week = overlay(&bytes, today).week(&december, &import, true, 0, 0, &mut |_, _| status);
            assert_eq!(week, uncounted, "{status:?} December on {day_of_month} January");
        }
    }
    // Stats begins in 2026, so its streaks do too.
    let day = FIRST_DAY + 6;
    let today = StatsClock { day, month: FIRST_MONTH, day_of_month: 7, hour: 21 };
    let mut import = CrossInkHistory { newest_day: u32::from(FIRST_DAY) - 1, seconds: 1, ..CrossInkHistory::default() };
    import.days[0] = 1;
    let bytes = copy(&run(today, 7, 900), 0, 0);
    let week = overlay(&bytes, today).week(&clean, &import, true, 0, 0, &mut none);
    assert_eq!(week, SleepWeek { days: 0x7f, streak: 7 });
}

/// The two screens count apart: Stats adds up every month, and Sleep only as far
/// as the streak goes. Any count on the Sleep screen is still Stats' own.
#[test]
fn a_sleep_count_is_always_the_current_streak_in_stats() {
    let mut state = 0x2545_f491u32;
    let mut chance = |one_in: u32| {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        state % one_in == 0
    };
    let (mut counted, mut hidden) = (0, 0);
    for case in 0..2000u16 {
        let day = FIRST_DAY + case % 500;
        let date = stats_date(day);
        let number = date.year * 12 + u16::from(date.month) - 1;
        let today = StatsClock { day, month: number, day_of_month: date.day, hour: 21 };
        let (mut mine, mut theirs) = (run(today, 1, 0), run(today, 1, 0));
        let mut import = CrossInkHistory { newest_day: u32::from(day) - u32::from(case % 40), ..CrossInkHistory::default() };
        for back in 0..(day - FIRST_DAY + 1).min(120) {
            // Split between the Newts, on one of them, or short of a minute.
            let (here, there) = match () {
                () if chance(40) => (30, 29),
                () if chance(3) => (30, 30),
                () if chance(3) => (90, 0),
                () => (0, 60),
            };
            for (months, seconds) in [(&mut mine, here), (&mut theirs, there)] {
                let date = stats_date(day - back);
                let number = date.year * 12 + u16::from(date.month) - 1;
                if months[0].month != number { months.insert(0, empty_stats_month(number)); }
                months[0].day_seconds[usize::from(date.day) - 1] = seconds;
                months[0].bucket_seconds[3] += u32::from(seconds);
            }
        }
        if chance(2) { import.days.iter_mut().for_each(|byte| *byte = if chance(2) { 0xff } else { 0 }); }
        let local = ledger(&mine, StatsSeed::default());
        // Now and then an archive is lost or damaged.
        let lost = chance(4).then(|| number - u16::from(chance(2)) - 1);
        let gone = if chance(2) { ArchiveStatus::Absent } else { ArchiveStatus::Corrupt };
        let bytes = copy(&theirs, 0, 0);
        let peers = overlay(&bytes, today);
        let mut find = find(&mine);
        let mut archive = |number, out: &mut _| {
            if Some(number) == lost { gone } else if find(number, out) { ArchiveStatus::Loaded } else { ArchiveStatus::Absent }
        };
        let sleep = peers.week(&local, &import, true, 0, 0, &mut archive);
        let load = |number, out: &mut _| peers.load(&local, number, out, &mut archive);
        let HistoryOverview::AllTime(stats) = query_history_overview(&peers.ledger(&local), today, load, Some(&import),
            ArchiveStatus::Loaded, false) else { panic!("All time") };
        let streak = stats.summary.current_streak;
        if sleep.streak != 0 {
            assert!(stats.streaks_verified, "case {case}: Stats hides its streak");
            assert_eq!((sleep.days, sleep.streak), (0x7f, streak), "case {case}");
            counted += 1;
        } else if stats.streaks_verified {
            assert!(streak < 7 || sleep.days & 1 == 0, "case {case}: Stats shows {streak}");
            hidden += 1;
        }
    }
    assert!(counted > 500 && hidden > 100, "{counted} counted, {hidden} hidden");
}

#[test]
fn local_and_peer_months_add_up_and_span_both() {
    let mine = [
        month(DECEMBER - 4, &[(1, 500)], [500, 0, 0, 0]),
        month(DECEMBER - 1, &[(9, 100)], [0, 100, 0, 0]),
    ];
    let local = ledger(&mine, StatsSeed::default());
    let theirs = origin();
    let bytes = copy(&theirs, 0, 0);
    let overlay = overlay(&bytes, christmas());
    let all = overlay.ledger(&local);
    assert_eq!((all.oldest_month(), all.newest_month()), (DECEMBER - 4, DECEMBER));
    assert_eq!(all.month(), &theirs[2]);
    assert_eq!(all.total_seconds(), 600 + 3600 + 4200 + 4800);
    let mut out = StatsMonth::default();
    let mut card = archive(&mine);
    assert_eq!(overlay.load(&local, DECEMBER - 1, &mut out, &mut card), ArchiveStatus::Loaded);
    assert_eq!((out.day_seconds[8], out.day_seconds[27], out.pages), (1300, 3000, 30));
    assert_eq!(overlay.load(&local, DECEMBER - 4, &mut out, &mut card), ArchiveStatus::Loaded);
    assert_eq!(out, mine[0]);
    assert_eq!(overlay.load(&local, DECEMBER - 3, &mut out, &mut card), ArchiveStatus::Absent);
    let older = ledger(&[mine[0], theirs[0], theirs[2]], StatsSeed::default());
    assert_eq!(overlay.load(&older, DECEMBER - 1, &mut out, &mut |_, _| ArchiveStatus::Corrupt),
        ArchiveStatus::Corrupt, "peers must not hide a damaged local archive");
}

#[test]
fn days_after_today_stay_out() {
    let mut months = origin().to_vec();
    months[2] = month(DECEMBER, &[(24, 2400), (26, 700)], [700, 0, 0, 2400]);
    months.push(month(DECEMBER + 1, &[(1, 50)], [50, 0, 0, 0]));
    let clean = seed_ledger(&StatsSeed::default());
    let all = overlay(&copy(&months, 0, 0), christmas()).ledger(&clean);
    assert_eq!((all.newest_month(), all.total_seconds()), (DECEMBER, 3600 + 4200 + 2400));
    assert_eq!(seconds(all.month()), 2400);
    assert_eq!(all.month().day_seconds[25], 0);
    // Only tomorrow: nothing of the peer is left to show.
    let all = overlay(&copy(&months[3..], 0, 0), christmas()).ledger(&clean);
    assert_eq!(all, clean);
    // An unset clock cannot place today, so nothing is left out.
    let all = overlay(&copy(&months, 0, 0), StatsClock::default()).ledger(&clean);
    assert_eq!(all.newest_month(), DECEMBER + 1);
}

#[test]
fn a_history_takes_its_newest_reading_first() {
    let mut months = origin();
    let mut since = Since { seconds: 4800 + 3500, pages: 35, month: MONTH_NONE, buckets: [0; 4] };
    for month in months.iter_mut().rev() { since.take_from(month); }
    assert_eq!((since.seconds, since.pages), (0, 0));
    assert_eq!((seconds(&months[2]), months[2].pages), (0, 0));
    // 28 November is taken whole and 9 November in part.
    assert_eq!((months[1].day_seconds[8], months[1].day_seconds[27]), (700, 0));
    assert_eq!(seconds(&months[1]), 700);
    assert_eq!(months[1].pages, 15);
    assert_eq!(months[0], origin()[0]);
}

#[test]
fn fenced_buckets_keep_copied_history_time_of_day_exact() {
    let mut m = month(DECEMBER, &[(10, 3000), (20, 2000)], [3000, 0, 0, 2000]);
    let mut since = Since { seconds: 2000, pages: 20, month: DECEMBER, buckets: [3000, 0, 0, 0] };
    since.take_from(&mut m);
    assert_eq!(m.day_seconds[9], 3000);
    assert_eq!(m.day_seconds[19], 0);
    assert_eq!(m.bucket_seconds, [3000, 0, 0, 0], "baseline morning bucket preserved, night stripped");
}

#[test]
fn balance_follows_the_days() {
    let mut above = month(DECEMBER, &[(1, 100)], [0, 100, 0, 0]);
    above.bucket_seconds = [90, 0, 0, 80];
    balance(&mut above);
    assert_eq!(above.bucket_seconds, [20, 0, 0, 80]);
    let mut below = month(DECEMBER, &[(1, 100)], [0, 100, 0, 0]);
    below.bucket_seconds = [0, 0, 60, 0];
    balance(&mut below);
    assert_eq!(below.bucket_seconds, [0, 0, 100, 0]);
    // A saturated day (u16::MAX) retains its uncapped bucket total.
    let mut saturated = month(DECEMBER, &[(1, u16::MAX)], [0, 0, 0, u16::MAX.into()]);
    saturated.bucket_seconds = [0, 0, 0, 72_000];
    balance(&mut saturated);
    assert_eq!(saturated.bucket_seconds, [0, 0, 0, 72_000]);
}

#[test]
fn current_month_page_turns_without_timed_seconds_survive_when_no_future_days_removed() {
    let mut turns_only = empty_stats_month(DECEMBER);
    turns_only.pages = 7;
    let clean = seed_ledger(&StatsSeed::default());
    let all = overlay(&copy(&[turns_only], 0, 0), christmas()).ledger(&clean);
    assert_eq!((all.newest_month(), all.total_pages(), all.total_seconds()), (DECEMBER, 7, 0));
    // When future reading IS stripped and leaves zero kept seconds, turns are dropped.
    let mut future_only = month(DECEMBER, &[(26, 60)], [60, 0, 0, 0]);
    future_only.pages = 5;
    let stripped = overlay(&copy(&[future_only], 0, 0), christmas()).ledger(&clean);
    assert_eq!((stripped.total_pages(), stripped.total_seconds()), (0, 0));
}

#[test]
fn chunks_cover_twenty_years_and_months_survive_the_wire() {
    assert_eq!((chunk_of(FIRST_MONTH), chunk_of(FIRST_MONTH + 4), chunk_of(FIRST_MONTH + 5)), (Some(0), Some(0), Some(1)));
    assert_eq!((chunk_of(MONTH_NONE), chunk_of(FIRST_MONTH + 239), chunk_of(FIRST_MONTH + 240)), (None, Some(47), None));
    let mut chunk = Chunk::default();
    clear(&mut chunk, chunk_of(DECEMBER).unwrap());
    assert_eq!(chunk[0].month, first_month(chunk_of(DECEMBER).unwrap()));
    let slot = usize::from(DECEMBER - chunk[0].month);
    chunk[slot] = origin()[2];
    let mut bytes = [0; CHUNK_MONTHS * MONTH_WIRE];
    put_months(&mut bytes, &chunk);
    let mut out = StatsMonth::default();
    assert!(get_month(&bytes, DECEMBER, &mut out) && out == origin()[2]);
    bytes[slot * MONTH_WIRE] ^= 1;
    assert!(!get_month(&bytes, DECEMBER, &mut out), "another month's number");
}

#[test]
fn a_page_from_another_copy_counts_as_none() {
    let months = origin();
    let whole = copy(&months, 7, 2);
    assert!(overlay(&whole, christmas()).present());
    assert!(!Overlay::new(&whole, &[8; 32], christmas()).present(), "another collection");
    assert!(!overlay(&whole[..whole.len() - PAGE], christmas()).present(), "a page is missing");
    for page in 0..whole.len() / PAGE {
        let mut torn = whole.clone();
        let bytes = torn[page * PAGE..].first_chunk_mut().unwrap();
        seal(bytes, signature(bytes).unwrap() ^ 1);
        assert!(!overlay(&torn, christmas()).present(), "page {page} is from another Sync");
    }
}
