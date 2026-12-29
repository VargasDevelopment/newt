// SPDX-License-Identifier: MIT
//! Months of reading between Newts: the signed pass over the model Hub, the
//! real SD router over crashable FAT, and the overlay the screens read.
use super::*;
use super::stats::{display, import_record, local, mount};
use newt_core::{
    crossink_stats::{CrossInkGlobalCopy, CrossInkStatus, encode_cross_ink_global},
    reading_history::ArchiveStatus,
    reading_stats::{
        CrossInkHistory, RecoveredArchives, StatsLedger, StatsMonth, StatsSeed, StatsState, empty_stats_month,
        peer::{Overlay, PAGE, first_month}, seed_ledger_with_archives,
    },
    reading_stats_service::{SleepExtras, SleepScreenChoices, read_sleep_stats},
    reading_stats_store::{CROSS_INK_NAMESPACE, StatsLoad, StatsSave, StatsStore},
    sleep_stats::ReadingHabit,
    stats_clock::StatsClock,
};
use newt_native_storage::{hub_one_book::PassReport, hub_stats::{Mounted, months}, reading_state::{FIRMWARE_STATE, FIRMWARE_STATS, ReadingStateRouter}};

const DECEMBER: u16 = 2026 * 12 + 11;
/// 25 December 2026, 21:00.
const TODAY: StatsClock = StatsClock { day: 9855, month: DECEMBER, day_of_month: 25, hour: 21 };
const NIGHT: usize = 3;

/// Reading as (month, day, seconds), all in one part of the day.
fn months(reading: &[(u16, usize, u16)], bucket: usize) -> Vec<StatsMonth> {
    let mut months: BTreeMap<u16, StatsMonth> = BTreeMap::new();
    for &(number, day, seconds) in reading {
        let month = months.entry(number).or_insert_with(|| empty_stats_month(number));
        month.day_seconds[day - 1] += seconds;
        month.bucket_seconds[bucket] += u32::from(seconds);
        month.pages += u32::from(seconds) / 60;
    }
    months.into_values().collect()
}

fn ledger(months: &[StatsMonth], sessions: u64, finished: u32) -> StatsLedger {
    let mut archives = RecoveredArchives::default();
    for &month in months { archives.observe(month); }
    seed_ledger_with_archives(&StatsSeed { sessions, finished_books: finished, ..StatsSeed::default() }, &archives)
}

/// The card calls that come before a pass, which finds the roster and the book.
fn before_the_pass(reader: &mut Newt) {
    let collection = reader.credentials.checkpoint.collection;
    let mut card = hub_one_book::Card {
        native: &mut reader.card.fat, facts: &mut reader.card.facts, state: STATE, lost: || false,
        #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
    };
    let mut frame = vec![0xff; newt_core::frame::FRAME_BYTES];
    assert!(hub_loan::network(&mut frame, |room| hub_one_book::ready(&mut card, &collection, &DIGEST, room).is_some()).unwrap());
}

/// What the card's own ledger and archives hold from now on.
fn read(reader: &mut Newt, months: &[StatsMonth], sessions: u64, finished: u32) {
    save(reader, months, &ledger(months, sessions, finished));
}

fn save(reader: &mut Newt, months: &[StatsMonth], ledger: &StatsLedger) {
    let mut medium = Mounted;
    let mut router = ReadingStateRouter::new(Mounted, &mut reader.card.facts, &mut medium, &mut reader.card.fat);
    let token = StatsStore::<ReadingStateRouter<'_, Mounted, card::Card, Mounted>>::begin_effects(None).unwrap();
    let mut stats = StatsStore::new(&mut router);
    for month in months { assert_eq!(stats.save_month(&token, month), StatsSave::Saved); }
    assert_eq!(stats.save_ledger(&token, ledger), StatsSave::Saved);
}

fn copy_card(from: &Newt, to: &mut Newt) {
    to.card.model.dirs = from.card.model.dirs.clone();
    to.card.model.files = from.card.model.files.clone();
    to.boot();
}

fn durable(reader: &Newt, under: &str) -> Vec<(String, Vec<u8>)> {
    reader.card.model.files.iter().filter(|(name, _)| name.starts_with(under))
        .map(|(name, file)| (name.clone(), file.durable.clone())).collect()
}

#[derive(Debug, PartialEq)]
struct Shown {
    ledger: StatsLedger,
    months: Vec<StatsMonth>,
    habit: ReadingHabit,
}

const EXTRAS: SleepScreenChoices = SleepScreenChoices { week: true, habit: true };

/// What the card's copy of the peers' months leaves in a display frame.
fn peers(card: &mut boot::Card) -> Vec<u8> {
    let mut frame = vec![0xff; newt_core::frame::FRAME_BYTES];
    months::load(&mut card.fat, &mut card.facts, &mut frame);
    frame
}

/// The history the screens show after a cold boot.
fn shown(reader: &Newt) -> Shown {
    let hub = reader.credentials.checkpoint.collection;
    let mut card = boot::Card::new();
    card.model.dirs = reader.card.model.dirs.clone();
    card.model.files = reader.card.model.files.clone();
    card.boot();
    let frame = peers(&mut card);
    let mut medium = Mounted;
    let mut router = ReadingStateRouter::new(Mounted, &mut card.facts, &mut medium, &mut card.fat);
    let mut state = StatsState::default();
    assert_eq!(StatsStore::new(&mut router).load_ledger(&mut state), StatsLoad::Loaded);
    let mine = *state.seeded().unwrap();
    let overlay = Overlay::new(&frame, &hub, TODAY);
    let mut sleep = SleepExtras::default();
    read_sleep_stats(&mut router, TODAY, EXTRAS, |_| 0, &mut sleep);
    overlay.sleep_extras(&mut router, EXTRAS, 0, &mut sleep);
    let ledger = overlay.ledger(&mine);
    let mut stats = StatsStore::new(&mut router);
    let mut months = Vec::new();
    if ledger.oldest_month() != 0 {
        for number in ledger.oldest_month()..=ledger.newest_month() {
            let mut month = StatsMonth::default();
            let status = overlay.load(&mine, number, &mut month, &mut |n, out| stats.load_month(n, out).into());
            if status == ArchiveStatus::Loaded { months.push(month); } else { assert_eq!(status, ArchiveStatus::Absent); }
        }
    }
    Shown { ledger, months, habit: sleep.habit }
}

/// Without peers or a date this card's own picture stands, and Sleep reads no
/// ledger again: a read can first settle a barrier that the card still owes.
#[test]
fn sleep_asks_for_shared_reading_only_when_peers_can_change_it() {
    let mut hub = hub_of_two();
    let (mut main, mut other) = (Newt::new(&hub, 1), Newt::new(&hub, 2));
    read(&mut main, &months(SEASON, NIGHT), 12, 3);
    mount(&mut main, 1).unwrap();
    read(&mut other, &[], 0, 0);
    mount(&mut other, 2).unwrap();
    sync(&mut main, &mut hub);
    sync(&mut other, &mut hub);
    let collection = main.credentials.checkpoint.collection;
    let frame = peers(&mut other.card);
    let mut sleep = |frame: &[u8], today| {
        let mut medium = Mounted;
        let mut router = ReadingStateRouter::new(Mounted, &mut other.card.facts, &mut medium, &mut other.card.fat);
        // What no read of this card returns.
        let mut extras = SleepExtras { habit: ReadingHabit::Morning, days: 0x40, streak: 9, ..SleepExtras::default() };
        Overlay::new(frame, &collection, today).sleep_extras(&mut router, EXTRAS, 0, &mut extras);
        (extras.habit, extras.days, extras.streak)
    };
    let own = (ReadingHabit::Morning, 0x40, 9);
    // 22 to 24 December, and the day this card alone had.
    assert_eq!(sleep(&frame, TODAY), (ReadingHabit::Night, 0x4e, 0));
    assert_eq!(sleep(&[], TODAY), own, "no peers");
    assert_eq!(sleep(&frame, StatsClock::default()), own, "no date");
}

/// Forty-four days to 25 December, the last also read on the second Newt.
#[test]
fn a_synced_newt_sleeps_with_the_streak_stats_shows() {
    let mut run: Vec<_> = (12..=30).map(|day| (DECEMBER - 1, day, 900)).collect();
    run.extend((1..=24).map(|day| (DECEMBER, day, 900)));
    run.push((DECEMBER, 25, 30));
    let mut hub = hub_of_two();
    let (mut main, mut other) = (Newt::new(&hub, 1), Newt::new(&hub, 2));
    read(&mut main, &months(&run, NIGHT), 44, 3);
    mount(&mut main, 1).unwrap();
    read(&mut other, &[], 0, 0);
    mount(&mut other, 2).unwrap();
    sync(&mut main, &mut hub);
    sync(&mut other, &mut hub);
    let collection = other.credentials.checkpoint.collection;
    let frame = peers(&mut other.card);
    // What a card's own picture becomes. None: the one read here first.
    let sleep = |other: &mut Newt, choices, unsaved, shown: Option<(bool, u8, u16)>| {
        let mut medium = Mounted;
        let mut router = ReadingStateRouter::new(Mounted, &mut other.card.facts, &mut medium, &mut other.card.fat);
        let mut extras = SleepExtras::default();
        match shown {
            Some((week, days, streak)) => (extras.week, extras.days, extras.streak) = (week, days, streak),
            None => read_sleep_stats(&mut router, TODAY, choices, |_| unsaved, &mut extras),
        }
        Overlay::new(&frame, &collection, TODAY).sleep_extras(&mut router, choices, unsaved, &mut extras);
        (extras.habit, extras.week, extras.days, extras.streak)
    };
    let (week, habit) = (SleepScreenChoices { week: true, habit: false }, SleepScreenChoices { week: false, habit: true });
    let (none, night) = (ReadingHabit::None, ReadingHabit::Night);
    assert_eq!(sleep(&mut other, week, 30, None), (none, true, 0x7f, 44), "the week alone");
    assert_eq!(sleep(&mut other, week, 29, None), (none, true, 0x7e, 0), "a second short today");
    assert_eq!(sleep(&mut other, EXTRAS, 30, None), (night, true, 0x7f, 44), "with the habit");
    assert_eq!(sleep(&mut other, habit, 30, None), (night, false, 0, 0), "the habit alone");
    assert_eq!(sleep(&mut other, week, 30, Some((false, 0, 0))), (none, true, 0x7f, 44), "unreadable only at first");
    // This card's own count is short of the peers' days.
    let ledger = format!("{FIRMWARE_STATS}/newt-stats.nrs");
    let kept = other.card.model.files.remove(&ledger).unwrap();
    assert_eq!(sleep(&mut other, week, 30, Some((true, 0x7f, 7))), (none, true, 0x7f, 0), "a ledger lost since");
    other.card.model.files.insert(ledger, kept);
    // Stats hides its streaks beside a CrossInk file it could not use.
    let newer = CrossInkGlobalCopy { status: CrossInkStatus::Newer, ..CrossInkGlobalCopy::default() };
    import_record(&mut other, CROSS_INK_NAMESPACE, &encode_cross_ink_global(&newer).unwrap());
    assert_eq!(sleep(&mut other, week, 30, None), (none, true, 0x7f, 0), "an unusable import");
}

#[test]
fn sleep_counts_no_streak_beside_an_older_month_it_cannot_read() {
    let mut hub = hub_of_two();
    let (mut main, mut other) = (Newt::new(&hub, 1), Newt::new(&hub, 2));
    let mut run: Vec<_> = (10..=30).map(|day| (DECEMBER - 1, day, 900)).collect();
    run.extend((1..=25).map(|day| (DECEMBER, day, 900)));
    read(&mut main, &months(&run, NIGHT), 46, 0);
    mount(&mut main, 1).unwrap();
    read(&mut other, &months(&[(DECEMBER - 2, 5, 900), (DECEMBER - 1, 5, 900)], NIGHT), 2, 0);
    mount(&mut other, 2).unwrap();
    sync(&mut main, &mut hub);
    sync(&mut other, &mut hub);
    let collection = other.credentials.checkpoint.collection;
    let frame = peers(&mut other.card);
    let sleep = |other: &mut Newt| {
        let mut medium = Mounted;
        let mut router = ReadingStateRouter::new(Mounted, &mut other.card.facts, &mut medium, &mut other.card.fat);
        let mut extras = SleepExtras::default();
        Overlay::new(&frame, &collection, TODAY).sleep_extras(&mut router, EXTRAS, 0, &mut extras);
        (extras.days, extras.streak)
    };
    assert_eq!(sleep(&mut other), (0x7f, 46));
    other.card.model.files.remove(&format!("{FIRMWARE_STATS}/sm202610.nrs")).unwrap();
    assert_eq!(sleep(&mut other), (0x7f, 0), "October is gone");
}

/// A clock set back leaves reading after today, and Stats then shows no streak.
#[test]
fn sleep_counts_no_streak_beside_reading_after_today() {
    let mut hub = hub_of_two();
    let (mut main, mut other) = (Newt::new(&hub, 1), Newt::new(&hub, 2));
    read(&mut main, &months(&(19..=25).map(|day| (DECEMBER, day, 900)).collect::<Vec<_>>(), NIGHT), 7, 0);
    mount(&mut main, 1).unwrap();
    read(&mut other, &months(&[(DECEMBER, 27, 900)], NIGHT), 1, 0);
    mount(&mut other, 2).unwrap();
    sync(&mut main, &mut hub);
    sync(&mut other, &mut hub);
    let collection = other.credentials.checkpoint.collection;
    let frame = peers(&mut other.card);
    let mut medium = Mounted;
    let mut router = ReadingStateRouter::new(Mounted, &mut other.card.facts, &mut medium, &mut other.card.fat);
    let mut extras = SleepExtras::default();
    Overlay::new(&frame, &collection, TODAY).sleep_extras(&mut router, EXTRAS, 0, &mut extras);
    assert_eq!((extras.days, extras.streak), (0x7f, 0), "reading after today");
}

fn expected(months: &[StatsMonth], sessions: u64, finished: u32, habit: ReadingHabit) -> Shown {
    Shown { ledger: ledger(months, sessions, finished), months: months.to_vec(), habit }
}

fn union(parts: &[&[(u16, usize, u16)]]) -> Vec<StatsMonth> { months(&parts.concat(), NIGHT) }

fn hub_of_two() -> Hub {
    let (mut hub, add) = suite2::stats_roster();
    hub.successors.push(add);
    hub
}

fn sync(reader: &mut Newt, hub: &mut Hub) {
    assert!(sync_reported(reader, hub), "the history was not confirmed");
}

/// A Sync that settles the place; whether the reading history finished too.
fn sync_reported(reader: &mut Newt, hub: &mut Hub) -> bool {
    reader.boot();
    let mut report = PassReport::default();
    assert_eq!(reader.pass_reported(hub, None, &mut || 0, &mut report), UNSENT);
    report.history
}

fn summary_id(reader: &Newt) -> [u8; 16] {
    let input = [b"newt-stats-sum-1".as_slice(), &reader.credentials.checkpoint.collection].concat();
    newt_hub_protocol::crypto::hmac_sha256(&ID_KEY, &input)[..16].try_into().unwrap()
}

const SEASON: &[(u16, usize, u16)] = &[
    (DECEMBER - 11, 3, 1500), (DECEMBER - 5, 30, 2400), (DECEMBER - 1, 28, 3000),
    (DECEMBER, 22, 1800), (DECEMBER, 23, 600), (DECEMBER, 24, 2400),
];

#[test]
fn a_clean_newt_shows_the_whole_history_after_one_sync() {
    let mut hub = hub_of_two();
    let (mut main, mut clean) = (Newt::new(&hub, 1), Newt::new(&hub, 2));
    let before = months(SEASON, NIGHT);
    read(&mut main, &before, 12, 3);
    mount(&mut main, 1).unwrap();
    read(&mut clean, &[], 0, 0);
    mount(&mut clean, 2).unwrap();
    assert_eq!(shown(&clean).habit, ReadingHabit::None);
    let empty = durable(&clean, FIRMWARE_STATS);
    sync(&mut main, &mut hub);
    sync(&mut clean, &mut hub);
    assert_eq!(shown(&clean), expected(&before, 12, 3, ReadingHabit::Night), "clean Newt after one Sync");
    assert_eq!(shown(&main), expected(&before, 12, 3, ReadingHabit::Night), "origin counted itself");

    // More reading arrives exactly once, in either order, and comes back.
    let today = [(DECEMBER, 25, 900)];
    let after = union(&[SEASON, &today]);
    read(&mut main, &after, 13, 4);
    for _ in 0..2 {
        sync(&mut main, &mut hub);
        sync(&mut clean, &mut hub);
        for reader in [&main, &clean] {
            assert_eq!(shown(reader), expected(&after, 13, 4, ReadingHabit::Night), "read-return delta");
        }
    }
    assert_eq!(durable(&clean, FIRMWARE_STATS), empty, "peer reading entered the local ledger");
    let theirs = [(DECEMBER, 25, 120), (DECEMBER - 3, 9, 660)];
    read(&mut clean, &months(&theirs, NIGHT), 2, 1);
    sync(&mut clean, &mut hub);
    sync(&mut main, &mut hub);
    let both = expected(&union(&[SEASON, &today, &theirs]), 15, 5, ReadingHabit::Night);
    assert_eq!(shown(&main), both, "return delta");
    assert_eq!(shown(&clean), both);
}

#[test]
fn repeat_syncs_fetch_no_month_and_write_nothing() {
    let mut hub = hub_of_two();
    let (mut main, mut clean) = (Newt::new(&hub, 1), Newt::new(&hub, 2));
    read(&mut main, &months(SEASON, NIGHT), 12, 3);
    mount(&mut main, 1).unwrap();
    read(&mut clean, &[], 0, 0);
    mount(&mut clean, 2).unwrap();
    sync(&mut main, &mut hub);
    sync(&mut clean, &mut hub);
    for reader in [&mut main, &mut clean] {
        let (reads, writes) = (hub.sent(HISTORY_READ), hub.sent(HISTORY_CAS));
        let (card, records) = (durable(reader, ""), hub.history.clone());
        sync(reader, &mut hub);
        assert_eq!(hub.sent(HISTORY_READ) - reads, 1, "only the shared counts are read");
        assert_eq!(hub.sent(HISTORY_CAS), writes);
        assert!(records == hub.history && card == durable(reader, ""), "idle Sync wrote");
    }
    // One more page turn: the open five months move, and none of the others.
    read(&mut main, &union(&[SEASON, &[(DECEMBER, 25, 60)]]), 12, 3);
    let writes = hub.sent(HISTORY_CAS);
    sync(&mut main, &mut hub);
    assert_eq!(hub.sent(HISTORY_CAS) - writes, 2, "one chunk and the counts");
    let reads = hub.sent(HISTORY_READ);
    sync(&mut clean, &mut hub);
    // The counts, then the open chunk's own and earlier halves.
    assert_eq!(hub.sent(HISTORY_READ) - reads, 3, "unchanged months were fetched");
}

#[test]
fn a_copied_card_counts_shared_reading_once() {
    // The copy was made before the first Sync, or after the original synced.
    for synced in [false, true] {
        let mut hub = hub_of_two();
        let (mut main, mut copy, mut clean) = (Newt::new(&hub, 1), Newt::new(&hub, 2), Newt::new(&hub, 3));
        read(&mut main, &months(SEASON, NIGHT), 10, 2);
        mount(&mut main, 1).unwrap();
        let shared = [(DECEMBER, 25, 300)];
        read(&mut main, &union(&[SEASON, &shared]), 11, 2);
        if synced { sync(&mut main, &mut hub); }
        copy_card(&main, &mut copy);
        mount(&mut copy, 2).unwrap();
        read(&mut clean, &[], 0, 0);
        mount(&mut clean, 3).unwrap();
        let (a, b) = ([(DECEMBER, 25, 700)], [(DECEMBER, 25, 40)]);
        read(&mut main, &union(&[SEASON, &shared, &a]), 14, 3);
        read(&mut copy, &union(&[SEASON, &shared, &b]), 12, 2);
        let all = union(&[SEASON, &shared, &a, &b]);
        sync(&mut copy, &mut hub);
        sync(&mut clean, &mut hub);
        for _ in 0..2 {
            for reader in [&mut main, &mut copy, &mut clean] { sync(reader, &mut hub); }
        }
        for reader in [&main, &copy, &clean] {
            let got = shown(reader);
            assert_eq!(got.months, all, "copied reading, synced first: {synced}");
            // Sessions from before a history's first Sync carry no date, so
            // their split between card and copy is a rounded estimate.
            let sessions = got.ledger.total_sessions();
            assert!(sessions.abs_diff(15) <= 1, "copied sessions, synced first: {synced}");
            assert_eq!(got, expected(&all, sessions.into(), 3, ReadingHabit::Night), "copied totals, synced first: {synced}");
        }
    }
}

#[test]
fn a_card_moved_to_another_newt_keeps_one_history() {
    let mut hub = hub_of_two();
    let (mut main, mut clean) = (Newt::new(&hub, 1), Newt::new(&hub, 2));
    read(&mut main, &months(SEASON, NIGHT), 10, 2);
    mount(&mut main, 1).unwrap();
    let first = [(DECEMBER, 25, 300)];
    read(&mut main, &union(&[SEASON, &first]), 10, 2);
    sync(&mut main, &mut hub);
    main.credentials.device = [3; 16];
    mount(&mut main, 3).unwrap();
    let second = [(DECEMBER, 25, 200)];
    read(&mut main, &union(&[SEASON, &first, &second]), 10, 2);
    read(&mut clean, &[], 0, 0);
    mount(&mut clean, 2).unwrap();
    sync(&mut main, &mut hub);
    sync(&mut clean, &mut hub);
    let all = expected(&union(&[SEASON, &first, &second]), 10, 2, ReadingHabit::Night);
    assert_eq!(shown(&main), all);
    assert_eq!(shown(&clean), all);
}

#[test]
fn reading_dated_before_the_history_began_still_arrives() {
    let mut hub = hub_of_two();
    let (mut main, mut clean) = (Newt::new(&hub, 1), Newt::new(&hub, 2));
    read(&mut main, &months(&SEASON[1..], NIGHT), 12, 3);
    mount(&mut main, 1).unwrap();
    read(&mut clean, &[], 0, 0);
    mount(&mut clean, 2).unwrap();
    let mut so_far = SEASON[1..].to_vec();
    // The clock was wrong for a while: an older chunk, then a new oldest one.
    for late in [None, Some((DECEMBER - 5, 1, 300)), Some((DECEMBER - 11, 3, 1500))] {
        so_far.extend(late);
        read(&mut main, &months(&so_far, NIGHT), 12, 3);
        sync(&mut main, &mut hub);
        sync(&mut clean, &mut hub);
        for reader in [&main, &clean] {
            assert_eq!(shown(reader), expected(&months(&so_far, NIGHT), 12, 3, ReadingHabit::Night), "{late:?}");
        }
    }
}

#[test]
fn separate_histories_from_before_pairing_both_show() {
    let mut hub = hub_of_two();
    let (mut main, mut other) = (Newt::new(&hub, 1), Newt::new(&hub, 2));
    let (a, b) = ([(DECEMBER - 6, 4, 2000), (DECEMBER, 1, 900)], [(DECEMBER - 6, 5, 1000), (DECEMBER, 20, 3000)]);
    read(&mut main, &months(&a, NIGHT), 4, 1);
    mount(&mut main, 1).unwrap();
    sync(&mut main, &mut hub);
    // The second Newt read on while the first was already paired.
    let later = [(DECEMBER, 19, 1200)];
    read(&mut main, &union(&[&a, &later]), 5, 1);
    sync(&mut main, &mut hub);
    read(&mut other, &months(&b, NIGHT), 3, 1);
    mount(&mut other, 2).unwrap();
    for _ in 0..2 {
        sync(&mut other, &mut hub);
        sync(&mut main, &mut hub);
    }
    for reader in [&main, &other] {
        let got = shown(reader);
        for (number, day, seconds) in [&a[..], &b, &later].concat() {
            let month = got.months.iter().find(|m| m.month == number).unwrap();
            assert_eq!(month.day_seconds[day - 1], seconds, "month {number} day {day}");
        }
    }
}

#[test]
fn shared_imports_count_once_and_reach_a_clean_newt() {
    use newt_core::wire::{fnv1a, put32};
    // `days` read in a row, up to today.
    let point = |seconds, days: u32| {
        let mut point = [0; 156];
        point[..4].copy_from_slice(b"NWTP");
        put32(&mut point, 4, 1);
        put32(&mut point, 48, seconds);
        put32(&mut point, 56, if days == 0 { 0 } else { TODAY.day.into() });
        put32(&mut point, 60, (1 << days) - 1);
        let sum = fnv1a(&point[..152]);
        put32(&mut point, 152, sum);
        point
    };
    let mut hub = hub_of_two();
    let (mut main, mut other, mut clean) = (Newt::new(&hub, 1), Newt::new(&hub, 2), Newt::new(&hub, 3));
    for (index, reader) in [&mut main, &mut other, &mut clean].into_iter().enumerate() {
        read(reader, &[], 0, 0);
        mount(reader, index as u8 + 1).unwrap();
    }
    import_record(&mut main, newt_core::crosspoint_import::NAMESPACE, &point(7200, 13));
    import_record(&mut other, newt_core::crosspoint_import::NAMESPACE, &point(3600, 0));
    for _ in 0..2 {
        for reader in [&mut main, &mut other, &mut clean] { sync(reader, &mut hub); }
    }
    for (reader, mine) in [(&mut main, 7200), (&mut other, 3600), (&mut clean, 0)] {
        reader.boot();
        let hub = reader.credentials.checkpoint.collection;
        let frame = peers(&mut reader.card);
        let overlay = Overlay::new(&frame, &hub, TODAY);
        // An import of the same size that is not the same.
        let mut history = CrossInkHistory { seconds: mine, sessions: 99, ..CrossInkHistory::default() };
        assert!(overlay.larger_import(&mut history));
        assert_eq!(history.seconds, 7200, "imports added up");
        assert_ne!(history.sessions, 99, "each Newt shows its own import");
        let mut medium = Mounted;
        let mut router = ReadingStateRouter::new(Mounted, &mut reader.card.facts, &mut medium, &mut reader.card.fat);
        let mut sleep = SleepExtras::default();
        overlay.sleep_extras(&mut router, EXTRAS, 0, &mut sleep);
        assert_eq!((sleep.days, sleep.streak), (0x7f, 13), "days imported on one Newt");
    }
}

#[test]
fn a_damaged_missing_or_foreign_copy_leaves_local_history() {
    let mut hub = hub_of_two();
    let (mut main, mut other) = (Newt::new(&hub, 1), Newt::new(&hub, 2));
    read(&mut main, &months(SEASON, NIGHT), 12, 3);
    mount(&mut main, 1).unwrap();
    let mine = months(&[(DECEMBER, 25, 2000)], 0);
    read(&mut other, &mine, 1, 0);
    mount(&mut other, 2).unwrap();
    sync(&mut main, &mut hub);
    sync(&mut other, &mut hub);
    let alone = expected(&mine, 1, 0, ReadingHabit::Morning);
    let path = format!("{FIRMWARE_STATE}/newt-hub.nhh");
    let whole = other.card.model.files[&path].durable.clone();
    assert_ne!(shown(&other), alone);
    // Any byte of the first page, or of a chunk's page.
    for at in (0..PAGE).step_by(7).chain([PAGE, PAGE + 95, 2 * PAGE + 30, 4 * PAGE - 1]) {
        other.card.model.files.get_mut(&path).unwrap().durable[at] ^= 0x10;
        assert_eq!(shown(&other), alone, "damage at {at}");
        other.card.model.files.get_mut(&path).unwrap().durable = whole.clone();
    }
    other.credentials.checkpoint.collection[0] ^= 1;
    assert_eq!(shown(&other), alone, "another collection's reading");
    other.credentials.checkpoint.collection[0] ^= 1;
    other.card.model.files.remove(&path);
    assert_eq!(shown(&other), alone, "missing copy");
    sync(&mut other, &mut hub);
    assert_eq!(other.card.model.files[&path].durable, whole, "the next Sync rebuilds it");
}

#[test]
fn every_card_cut_shows_whole_history_or_local_and_recovers() {
    let mut hub = hub_of_two();
    let mut main = Newt::new(&hub, 1);
    read(&mut main, &months(SEASON, NIGHT), 12, 3);
    mount(&mut main, 1).unwrap();
    sync(&mut main, &mut hub);
    let mut seen = Newt::new(&hub, 2);
    read(&mut seen, &[], 0, 0);
    mount(&mut seen, 2).unwrap();
    let mine = months(&[(DECEMBER, 25, 60)], NIGHT);
    read(&mut seen, &mine, 1, 0);
    sync(&mut seen, &mut hub);
    let old = shown(&seen);
    let after = [(DECEMBER, 25, 900), (DECEMBER - 5, 29, 60)];
    read(&mut main, &union(&[SEASON, &after]), 13, 3);
    sync(&mut main, &mut hub);
    let new = expected(&union(&[SEASON, &after, &[(DECEMBER, 25, 60)]]), 14, 3, ReadingHabit::Night);
    let alone = expected(&mine, 1, 0, ReadingHabit::None);
    let before = hub.history.clone();
    // Cuts before the pass has the roster and the book are not its own.
    let mut probe = Newt::new(&hub, 2);
    copy_card(&seen, &mut probe);
    let start = probe.card.model.steps;
    before_the_pass(&mut probe);
    let ready = probe.card.model.steps - start;
    assert_eq!(probe.pass(&mut hub, None), UNSENT);
    assert_eq!(shown(&probe), new);
    let steps = probe.card.model.steps - start - ready;
    let mut partial = 0;
    for step in ready + 1..=steps {
        hub.history = before.clone();
        let mut reader = Newt::new(&hub, 2);
        copy_card(&seen, &mut reader);
        reader.card.cut_in(step);
        let _ = reader.pass(&mut hub, None);
        reader.boot();
        let got = shown(&reader);
        assert!(got == old || got == alone || got == new, "torn history after cut {step}");
        partial += usize::from(got == alone);
        sync(&mut reader, &mut hub);
        assert_eq!(shown(&reader), new, "after cut {step}");
    }
    assert!(partial > 0, "no cut fell between the first month and the header");
}

#[test]
fn every_lost_request_is_repaired_by_the_next_sync() {
    let limit = {
        let mut hub = hub_of_two();
        let mut main = Newt::new(&hub, 1);
        read(&mut main, &months(SEASON, NIGHT), 12, 3);
        mount(&mut main, 1).unwrap();
        sync(&mut main, &mut hub);
        hub.sent.len()
    };
    for calls in 1..limit {
        let mut hub = hub_of_two();
        let (mut main, mut clean) = (Newt::new(&hub, 1), Newt::new(&hub, 2));
        read(&mut main, &months(SEASON, NIGHT), 12, 3);
        mount(&mut main, 1).unwrap();
        read(&mut clean, &[], 0, 0);
        mount(&mut clean, 2).unwrap();
        let mut link = Connection::new(&mut hub);
        link.cut_after_calls = Some(calls);
        let _ = main.pass_with_link(&mut link, None, &mut || 0, &mut Default::default());
        sync(&mut clean, &mut hub);
        // Reading goes on before the retry.
        let after = union(&[SEASON, &[(DECEMBER, 25, 600)]]);
        read(&mut main, &after, 12, 3);
        sync(&mut main, &mut hub);
        sync(&mut clean, &mut hub);
        assert_eq!(shown(&clean), expected(&after, 12, 3, ReadingHabit::Night), "cut after {calls} requests");
    }
}

/// Sync tells the reader that all their reading is synced from this report.
#[test]
fn history_is_reported_synced_only_when_every_part_finished() {
    let newt = |hub: &Hub, id: u8, mounted: bool| {
        let mut newt = Newt::new(hub, id);
        read(&mut newt, &months(SEASON, NIGHT), 12, 3);
        if mounted { mount(&mut newt, id).unwrap(); }
        newt
    };
    // The place settles before the Stats requests, so a cut there loses only
    // the history.
    let mut place_only = 0;
    for calls in 1.. {
        let mut hub = hub_of_two();
        let mut main = newt(&hub, 1, true);
        let mut report = PassReport::default();
        let mut link = Connection::new(&mut hub);
        link.cut_after_calls = Some(calls);
        let outcome = main.pass_with_link(&mut link, None, &mut || 0, &mut report);
        let whole = link.calls <= calls;
        assert_eq!(report.history, whole, "cut after {calls} requests");
        if whole { break; }
        place_only += usize::from(outcome == UNSENT);
    }
    assert!(place_only > 3, "no cut fell inside the history");

    // A card with no history of its own yet, then one whose ledger cannot
    // speak for reading that the Hub already has.
    let mut hub = hub_of_two();
    let mut main = newt(&hub, 1, false);
    assert!(!sync_reported(&mut main, &mut hub), "no shared history on this card");
    mount(&mut main, 1).unwrap();
    sync(&mut main, &mut hub);
    read(&mut main, &[], 0, 0);
    assert!(!sync_reported(&mut main, &mut hub), "the ledger went back");
    read(&mut main, &months(SEASON, NIGHT), 12, 3);
    sync(&mut main, &mut hub);

    // An offer says the same of the history as a settled place does.
    main.press(at(10));
    assert_eq!(main.pass(&mut hub, newest(at(10))), CURRENT);
    for mounted in [true, false] {
        let mut other = newt(&hub, 2, mounted);
        let mut report = PassReport::default();
        assert_eq!(other.pass_reported(&mut hub, newest(at(30)), &mut || 0, &mut report), WAITING);
        assert_eq!(report.history, mounted, "beside an offer");
    }
}

/// Sync shares what it can read, and never calls the rest synced.
#[test]
fn history_the_card_cannot_read_is_not_reported_synced() {
    use newt_core::{crosspoint_import, reading_stats_store::{CROSS_INK_NAMESPACE, stats_month_namespace}};
    let month = stats_month_namespace(DECEMBER - 5);
    let import = |reader: &mut Newt, namespace: &str| import_record(reader, namespace, b"bad");
    let flip = |reader: &mut Newt, name: String| reader.card.model.files.get_mut(&name).expect(&name).durable[20] ^= 1;
    type Damage<'a> = &'a dyn Fn(&mut Newt);
    let cases: [(&str, Damage<'_>); 5] = [
        ("CrossPoint import", &|reader| import(reader, crosspoint_import::NAMESPACE)),
        ("CrossInk import", &|reader| import(reader, CROSS_INK_NAMESPACE)),
        ("hand-off", &|reader| flip(reader, format!("{FIRMWARE_STATS}/sy0202020202020.bin"))),
        ("month", &|reader| flip(reader, format!("{FIRMWARE_STATS}/{}.nrs", month.as_str()))),
        // Its reading is in the totals, so it is no month without reading.
        ("missing first month", &|reader| {
            let first = format!("{FIRMWARE_STATS}/{}.nrs", stats_month_namespace(DECEMBER - 11).as_str());
            reader.card.model.files.remove(&first).expect(&first);
        }),
    ];
    for (name, damage) in cases {
        let mut hub = hub_of_two();
        let mut main = Newt::new(&hub, 1);
        // Two earlier histories of this card, so that a hand-off has a middle.
        for (device, origin, known) in [(1, 1, 2), (3, 2, 4), (1, 3, SEASON.len())] {
            read(&mut main, &months(&SEASON[..known], NIGHT), 12, 3);
            main.credentials.device = [device; 16];
            mount(&mut main, origin).unwrap();
        }
        sync(&mut main, &mut hub);
        damage(&mut main);
        assert!(!sync_reported(&mut main, &mut hub), "an unreadable {name} was reported as synced");
    }
}

/// One failed card call can cost a Sync its history, never its honesty. Cuts
/// cover the writes.
#[test]
fn one_card_fault_never_reports_wrong_history_synced() {
    const LANES: usize = 8;
    std::thread::scope(|scope| for lane in 0..LANES {
        // With the original on the Hub too, or alone: then nothing else there
        // makes up for shared reading that this card gets wrong.
        scope.spawn(move || for beside in [true, false] { fail_each_read(beside, lane, LANES); });
    });
}

fn fail_each_read(beside: bool, lane: usize, lanes: usize) {
    use model::{Effect, Fault, Op};
    let mut hub = hub_of_two();
    let (mut main, mut clone) = (Newt::new(&hub, 1), Newt::new(&hub, 2));
    read(&mut main, &months(&SEASON[..2], NIGHT), 4, 1);
    mount(&mut main, 1).unwrap();
    read(&mut main, &months(&SEASON[..3], NIGHT), 5, 1);
    copy_card(&main, &mut clone);
    mount(&mut clone, 2).unwrap();
    read(&mut main, &months(SEASON, NIGHT), 12, 3);
    if beside { sync(&mut main, &mut hub); }
    // An unrelated Newt read on a day that the clone holds from before its
    // history began: taking that as shared would lose it here.
    let mut other = Newt::new(&hub, 3);
    let unrelated = [(DECEMBER - 5, 30, 600)];
    read(&mut other, &[], 0, 0);
    mount(&mut other, 3).unwrap();
    read(&mut other, &months(&unrelated, NIGHT), 1, 0);
    sync(&mut other, &mut hub);
    let own = [(DECEMBER, 25, 900)];
    read(&mut clone, &union(&[&SEASON[..3], &own]), 6, 1);
    let (stats, history) = (hub.stats.clone(), hub.history.clone());
    let copy = |hub: &Hub| {
        let mut reader = Newt::new(hub, 2);
        copy_card(&clone, &mut reader);
        reader
    };

    let (mut ready, mut clean) = (copy(&hub), copy(&hub));
    before_the_pass(&mut ready);
    sync(&mut clean, &mut hub);
    let whole = (shown(&clean), display(&mut clean));
    assert_eq!(whole.0.months, union(&[if beside { SEASON } else { &SEASON[..3] }, &unrelated, &own]));
    for (op, name) in [(Op::Open, "open "), (Op::Read, "read "), (Op::Fstat, "fstat "), (Op::Stat, "stat "), (Op::Close, "close ")] {
        let calls = |reader: &Newt| reader.card.model.trace.iter().filter(|line| line.starts_with(name)).count() as u32;
        for at in (calls(&ready) + 1..=calls(&clean)).skip(lane).step_by(lanes) {
            (hub.stats, hub.history) = (stats.clone(), history.clone());
            let mut reader = copy(&hub);
            reader.card.model.faults.push(Fault::new(op, at, 1, Effect::Errno("EIO"), 0));
            let mut report = PassReport::default();
            let outcome = reader.pass_reported(&mut hub, None, &mut || 0, &mut report);
            reader.card.model.faults.clear();
            if outcome == UNSENT && report.history {
                assert_eq!((shown(&reader), display(&mut reader)), whole, "failed {name}{at}, beside the original: {beside}");
            }
        }
    }
}

/// The place is settled before the reading history starts.
#[test]
fn a_card_lost_during_history_keeps_the_place_confirmed() {
    use model::{Effect, Fault, Op};
    let mut hub = hub_of_two();
    let mut main = Newt::new(&hub, 1);
    read(&mut main, &months(SEASON, NIGHT), 12, 3);
    mount(&mut main, 1).unwrap();
    let (mut last, mut lost) = (Newt::new(&hub, 1), Newt::new(&hub, 1));
    for reader in [&mut last, &mut lost] {
        copy_card(&main, reader);
        reader.boot();
        reader.press(at(10));
    }
    let before = (hub.live.clone(), hub.stats.clone(), hub.history.clone());
    last.card.model.trace.clear();
    let mut report = PassReport::default();
    assert_eq!(last.pass_reported(&mut hub, newest(at(10)), &mut || 0, &mut report), CURRENT);
    assert!(report.history, "the history was not confirmed");
    (hub.live, hub.stats, hub.history) = before;
    let closes = last.card.model.trace.iter().filter(|line| line.starts_with("close ")).count() as u32;
    lost.card.model.faults.push(Fault::new(Op::Close, closes, 1, Effect::Errno("EIO"), 0));
    let mut report = PassReport::default();
    let outcome = lost.pass_reported(&mut hub, newest(at(10)), &mut || 0, &mut report);
    assert_eq!(outcome, CURRENT, "the settled place was dropped");
    assert!(card::close_lost(), "the lost close came after the pass");
    assert!(!report.history);
}

/// A book marked finished before any reading is counted has no row yet.
#[test]
fn a_finished_book_without_reading_waits_for_the_first_reading() {
    let mut hub = hub_of_two();
    let (mut main, mut clean) = (Newt::new(&hub, 1), Newt::new(&hub, 2));
    read(&mut main, &[], 0, 1);
    mount(&mut main, 1).unwrap();
    read(&mut clean, &[], 0, 0);
    mount(&mut clean, 2).unwrap();
    assert!(!sync_reported(&mut main, &mut hub), "an unsent finished book was reported as synced");
    read(&mut main, &months(SEASON, NIGHT), 1, 1);
    sync(&mut main, &mut hub);
    sync(&mut clean, &mut hub);
    assert_eq!(shown(&clean).ledger.books_finished(), 1);
}

#[test]
fn a_new_five_months_follows_the_last() {
    let mut hub = hub_of_two();
    let (mut main, mut clean) = (Newt::new(&hub, 1), Newt::new(&hub, 2));
    read(&mut main, &[], 0, 0);
    mount(&mut main, 1).unwrap();
    read(&mut clean, &[], 0, 0);
    mount(&mut clean, 2).unwrap();
    let edge = first_month(2);
    let mut so_far = Vec::new();
    for reading in [(edge - 6, 1, 700), (edge - 1, 30, 800), (edge, 1, 900), (edge + 1, 2, 1000)] {
        so_far.push(reading);
        read(&mut main, &months(&so_far, NIGHT), so_far.len() as u64, 0);
        sync(&mut main, &mut hub);
        sync(&mut clean, &mut hub);
        assert_eq!(shown(&clean).months, months(&so_far, NIGHT));
        assert_eq!(shown(&clean).ledger, ledger(&months(&so_far, NIGHT), so_far.len() as u64, 0));
    }
}

#[test]
fn undated_and_empty_ledgers_sync_without_months() {
    let mut hub = hub_of_two();
    let (mut main, mut clean) = (Newt::new(&hub, 1), Newt::new(&hub, 2));
    local(&mut main, 5000, 90);
    mount(&mut main, 1).unwrap();
    read(&mut clean, &[], 0, 0);
    mount(&mut clean, 2).unwrap();
    sync(&mut main, &mut hub);
    sync(&mut clean, &mut hub);
    assert!(shown(&clean).months.is_empty());
    assert!(hub.history.keys().eq([&summary_id(&main)]), "a month with nothing to say");
}

#[test]
fn first_dated_reading_of_a_paired_newt_is_its_own() {
    let mut hub = hub_of_two();
    let (mut main, mut copy, mut clean) = (Newt::new(&hub, 1), Newt::new(&hub, 2), Newt::new(&hub, 3));
    let read_so_far = |reader: &mut Newt, months: &[StatsMonth]| {
        let mut archives = RecoveredArchives::default();
        for &month in months { archives.observe(month); }
        let total = 5000 + months.iter().map(newt_core::reading_stats::peer::seconds).sum::<u32>();
        let seed = StatsSeed { milliseconds: u64::from(total) * 1000, ..StatsSeed::default() };
        save(reader, months, &seed_ledger_with_archives(&seed, &archives));
    };
    // The clock was never set, so nothing read before pairing has a date.
    read_so_far(&mut main, &[]);
    copy_card(&main, &mut copy);
    read(&mut clean, &[], 0, 0);
    for (index, reader) in [&mut main, &mut copy, &mut clean].into_iter().enumerate() {
        mount(reader, index as u8 + 1).unwrap();
        sync(reader, &mut hub);
    }
    let (a, b) = ([(DECEMBER, 25, 900)], [(DECEMBER, 25, 700)]);
    read_so_far(&mut main, &months(&a, NIGHT));
    read_so_far(&mut copy, &months(&b, NIGHT));
    for _ in 0..2 {
        for reader in [&mut main, &mut copy, &mut clean] { sync(reader, &mut hub); }
    }
    for reader in [&main, &copy, &clean] { assert_eq!(shown(reader).months, union(&[&a, &b]), "dated reading"); }
}

#[test]
fn a_row_newer_than_the_directory_waits_for_its_origin() {
    let mut hub = hub_of_two();
    let (mut main, mut clean) = (Newt::new(&hub, 1), Newt::new(&hub, 2));
    read(&mut clean, &[], 0, 0);
    mount(&mut clean, 2).unwrap();
    sync(&mut clean, &mut hub);
    let directory = hub.stats.clone();
    read(&mut main, &months(SEASON, NIGHT), 12, 3);
    mount(&mut main, 1).unwrap();
    sync(&mut main, &mut hub);
    // The clean Newt reads the directory just before the other Newt joins it,
    // and the counts just after.
    let joined = core::mem::replace(&mut hub.stats, directory);
    sync(&mut clean, &mut hub);
    assert!(shown(&clean).months.is_empty());
    hub.stats = joined;
    sync(&mut clean, &mut hub);
    assert_eq!(shown(&clean), expected(&months(SEASON, NIGHT), 12, 3, ReadingHabit::Night), "origin known later");
}

#[test]
fn a_first_sync_cut_short_keeps_where_the_history_began() {
    let mut cases = 0;
    for calls in 1.. {
        let mut hub = hub_of_two();
        let (mut main, mut copy, mut clean) = (Newt::new(&hub, 1), Newt::new(&hub, 2), Newt::new(&hub, 3));
        read(&mut main, &months(SEASON, NIGHT), 10, 2);
        mount(&mut main, 1).unwrap();
        copy_card(&main, &mut copy);
        mount(&mut copy, 2).unwrap();
        read(&mut clean, &[], 0, 0);
        mount(&mut clean, 3).unwrap();
        let today = [(DECEMBER, 25, 300)];
        read(&mut main, &union(&[SEASON, &today]), 11, 2);
        let mut link = Connection::new(&mut hub);
        link.cut_after_calls = Some(calls);
        let _ = main.pass_with_link(&mut link, None, &mut || 0, &mut Default::default());
        let whole = link.calls <= calls;
        if hub.sent(HISTORY_CAS) == 0 { continue; }
        // The clock is wrong before the retry, for more than December holds.
        let late = [(DECEMBER - 11, 4, 20_000)];
        let all = union(&[SEASON, &today, &late]);
        read(&mut main, &all, 12, 2);
        for _ in 0..2 {
            for reader in [&mut main, &mut copy, &mut clean] { sync(reader, &mut hub); }
        }
        for reader in [&main, &copy, &clean] { assert_eq!(shown(reader).months, all, "cut after {calls} requests"); }
        cases += 1;
        if whole { break; }
    }
    assert!(cases > 3, "no cut fell inside the first Sync");
}

#[test]
fn reading_on_a_restored_older_card_still_arrives() {
    let mut hub = hub_of_two();
    let (mut main, mut older, mut clean) = (Newt::new(&hub, 1), Newt::new(&hub, 1), Newt::new(&hub, 2));
    read(&mut main, &[], 0, 0);
    mount(&mut main, 1).unwrap();
    read(&mut clean, &[], 0, 0);
    mount(&mut clean, 2).unwrap();
    let edge = first_month(2);
    let mut so_far = vec![(edge - 1, 20, 800)];
    read(&mut main, &months(&so_far, NIGHT), 1, 0);
    copy_card(&main, &mut older);
    let lost = (edge, 3, 900);
    read(&mut main, &union(&[&so_far, &[lost]]), 2, 0);
    sync(&mut main, &mut hub);
    copy_card(&older, &mut main);
    for day in [21, 22, 23] {
        so_far.push((edge - 1, day, 600));
        read(&mut main, &months(&so_far, NIGHT), 2, 0);
        sync(&mut main, &mut hub);
        sync(&mut clean, &mut hub);
        assert_eq!(shown(&clean).months, union(&[&so_far, &[lost]]), "restored card, day {day}");
    }
}

#[test]
fn a_book_marked_unread_again_leaves_the_count() {
    let mut hub = hub_of_two();
    let (mut main, mut clean) = (Newt::new(&hub, 1), Newt::new(&hub, 2));
    read(&mut main, &months(SEASON, NIGHT), 12, 3);
    mount(&mut main, 1).unwrap();
    read(&mut clean, &[], 0, 0);
    mount(&mut clean, 2).unwrap();
    for finished in [3, 1, 4] {
        read(&mut main, &months(SEASON, NIGHT), 12, finished);
        sync(&mut main, &mut hub);
        sync(&mut clean, &mut hub);
        assert_eq!(shown(&clean).ledger.books_finished(), finished as u16);
    }
    // A copy of the card held the same three books.
    let mut copy = Newt::new(&hub, 3);
    read(&mut main, &months(SEASON, NIGHT), 12, 3);
    copy_card(&main, &mut copy);
    mount(&mut copy, 3).unwrap();
    sync(&mut copy, &mut hub);
    read(&mut main, &months(SEASON, NIGHT), 12, 1);
    for _ in 0..2 {
        for reader in [&mut main, &mut clean, &mut copy] { sync(reader, &mut hub); }
    }
    for reader in [&main, &clean, &copy] { assert_eq!(shown(reader).ledger.books_finished(), 1, "copied books"); }
}

#[test]
fn a_card_moved_many_times_is_read_once_for_each_newt() {
    let mut hub = hub_of_two();
    let (mut main, mut clean) = (Newt::new(&hub, 1), Newt::new(&hub, 2));
    read(&mut clean, &[], 0, 0);
    mount(&mut clean, 2).unwrap();
    let mut so_far = SEASON.to_vec();
    let origins = [1, 3, 4, 5, 6, 7];
    for (index, origin) in origins.into_iter().enumerate() {
        main.credentials.device = [if index % 2 == 0 { 1 } else { 3 }; 16];
        read(&mut main, &months(&so_far, NIGHT), 10, 2);
        mount(&mut main, origin).unwrap();
        so_far.push((DECEMBER, 25, 100 + u16::from(origin)));
        read(&mut main, &months(&so_far, NIGHT), 10, 2);
        sync(&mut main, &mut hub);
    }
    let reads = hub.sent(HISTORY_READ);
    sync(&mut clean, &mut hub);
    let chunks = usize::from(newt_core::reading_stats::peer::chunk_of(DECEMBER).unwrap()) + 1;
    let reads = hub.sent(HISTORY_READ) - reads;
    assert!(reads <= 1 + 2 * chunks * origins.len(), "{reads} reads");
    assert_eq!(shown(&clean).months, months(&so_far, NIGHT));
    assert_eq!(shown(&main).months, months(&so_far, NIGHT));
}

#[test]
fn a_missing_record_never_turns_earlier_reading_into_own() {
    let mut hub = hub_of_two();
    let (mut main, mut clean) = (Newt::new(&hub, 1), Newt::new(&hub, 2));
    read(&mut main, &months(SEASON, NIGHT), 12, 3);
    mount(&mut main, 1).unwrap();
    read(&mut clean, &[], 0, 0);
    mount(&mut clean, 2).unwrap();
    sync(&mut main, &mut hub);
    let all = union(&[SEASON, &[(DECEMBER, 25, 300)]]);
    read(&mut main, &all, 12, 3);
    // The Hub answers one Sync as if it held the counts alone.
    let summary = summary_id(&main);
    let records = hub.history.clone();
    hub.history.retain(|id, _| *id == summary);
    assert!(!sync_reported(&mut main, &mut hub), "months the Hub withheld were reported as synced");
    for (id, record) in records { hub.history.entry(id).or_insert(record); }
    for reader in [&mut main, &mut clean] { sync(reader, &mut hub); }
    assert_eq!(shown(&clean).months, all, "earlier reading counted as own");
}

#[test]
fn a_copy_made_beside_another_history_stays_out() {
    let mut hub = hub_of_two();
    let (mut main, mut clean) = (Newt::new(&hub, 1), Newt::new(&hub, 2));
    let all = expected(&months(SEASON, NIGHT), 12, 3, ReadingHabit::Night);
    read(&mut main, &all.months, 12, 3);
    mount(&mut main, 1).unwrap();
    read(&mut clean, &[], 0, 0);
    mount(&mut clean, 2).unwrap();
    sync(&mut main, &mut hub);
    sync(&mut clean, &mut hub);
    // The other Newt's statistics replace this card's. Its peer months stay.
    clean.card.model.files.retain(|name, _| !name.starts_with(FIRMWARE_STATS));
    for (name, file) in &main.card.model.files {
        if name.starts_with(FIRMWARE_STATS) { clean.card.model.files.insert(name.clone(), file.clone()); }
    }
    clean.boot();
    assert_eq!(shown(&clean), all, "replaced statistics");
    mount(&mut clean, 3).unwrap();
    assert_eq!(shown(&clean), all, "replaced statistics");
    for _ in 0..2 {
        sync(&mut clean, &mut hub);
        assert_eq!(shown(&clean), all, "replaced statistics");
    }
}

#[test]
fn a_date_past_the_last_chunk_hides_no_other_month() {
    let mut hub = hub_of_two();
    let (mut main, mut clean) = (Newt::new(&hub, 1), Newt::new(&hub, 2));
    let wrong = (2050 * 12, 1, 60);
    read(&mut main, &union(&[SEASON, &[wrong]]), 12, 3);
    mount(&mut main, 1).unwrap();
    read(&mut clean, &[], 0, 0);
    mount(&mut clean, 2).unwrap();
    let today = [(DECEMBER, 25, 300)];
    for so_far in [union(&[SEASON]), union(&[SEASON, &today])] {
        read(&mut main, &[&so_far[..], &months(&[wrong], NIGHT)].concat(), 12, 3);
        assert!(!sync_reported(&mut main, &mut hub), "a month the Hub has no place for was reported as synced");
        sync(&mut clean, &mut hub);
        assert_eq!(shown(&clean).months, so_far, "months before a wrong date");
    }
}

#[test]
fn a_card_restored_from_before_it_was_copied_counts_each_day_once() {
    let mut hub = hub_of_two();
    let (mut main, mut older, mut copy) = (Newt::new(&hub, 1), Newt::new(&hub, 1), Newt::new(&hub, 2));
    read(&mut main, &[], 0, 0);
    mount(&mut main, 1).unwrap();
    let first = (DECEMBER, 24, 300);
    read(&mut main, &months(&[first], NIGHT), 1, 0);
    copy_card(&main, &mut older);
    let all = months(&[first, (DECEMBER, 25, 600)], NIGHT);
    read(&mut main, &all, 2, 0);
    copy_card(&main, &mut copy);
    mount(&mut copy, 2).unwrap();
    sync(&mut copy, &mut hub);
    copy_card(&older, &mut main);
    // The same pages are read again. The most read on one day counts.
    for again in [0, 400, 600] {
        read(&mut main, &months(&[first, (DECEMBER, 25, again)], NIGHT), 2, 0);
        for _ in 0..2 {
            for reader in [&mut main, &mut copy] { sync(reader, &mut hub); }
        }
        for reader in [&main, &copy] { assert_eq!(shown(reader).months, all, "restored card read {again} s again"); }
    }
}

#[test]
fn undated_pages_before_the_first_sync_stay_out_of_the_months() {
    let mut hub = hub_of_two();
    let (mut main, mut copy) = (Newt::new(&hub, 1), Newt::new(&hub, 2));
    let before = months(&[(DECEMBER - 1, 20, 1200)], NIGHT);
    read(&mut main, &before, 2, 0);
    mount(&mut main, 1).unwrap();
    copy_card(&main, &mut copy);
    mount(&mut copy, 2).unwrap();
    // The clock lost its time for a while.
    let mut archives = RecoveredArchives::default();
    archives.observe(before[0]);
    let seed = StatsSeed { milliseconds: 1700 * 1000, pages: 70, sessions: 3, ..StatsSeed::default() };
    save(&mut main, &before, &seed_ledger_with_archives(&seed, &archives));
    for _ in 0..2 {
        for reader in [&mut main, &mut copy] { sync(reader, &mut hub); }
    }
    for reader in [&main, &copy] { assert_eq!(shown(reader).months, before, "undated pages"); }
    assert_eq!(shown(&main).ledger.total_pages(), 70, "undated pages");
}

#[test]
fn copied_cards_reading_in_another_bucket_before_first_sync_keep_exact_buckets_and_habit() {
    let mut hub = hub_of_two();
    let (mut a, mut b) = (Newt::new(&hub, 1), Newt::new(&hub, 2));
    // Shared morning history before the card is copied and fenced on each reader.
    let shared = months(&[(DECEMBER, 10, 3000)], 0);
    read(&mut a, &shared, 3, 0);
    copy_card(&a, &mut b);
    mount(&mut a, 1).unwrap();
    mount(&mut b, 2).unwrap();
    // Both copies read independently at night before their first Sync.
    let mut a_local = shared[0];
    a_local.day_seconds[19] = 2000;
    a_local.pages += 20;
    a_local.bucket_seconds[3] = 2000;
    read(&mut a, &[a_local], 4, 0);
    let mut b_local = shared[0];
    b_local.day_seconds[20] = 1500;
    b_local.pages += 15;
    b_local.bucket_seconds[3] = 1500;
    read(&mut b, &[b_local], 4, 0);
    for _ in 0..2 {
        for reader in [&mut a, &mut b] { sync(reader, &mut hub); }
    }
    for reader in [&a, &b] {
        let m = &shown(reader).months[0];
        assert_eq!(m.bucket_seconds, [3000, 0, 0, 3500], "baseline morning and both night sessions preserved");
        assert_eq!(shown(reader).habit, ReadingHabit::Night, "merged habit must stay Night");
    }
}

#[test]
fn heavy_shared_day_does_not_lose_peer_seconds_to_intermediate_u16_saturation() {
    let mut hub = hub_of_two();
    let (mut a, mut b, mut c) = (Newt::new(&hub, 1), Newt::new(&hub, 2), Newt::new(&hub, 2));
    let shared = months(&[(DECEMBER, 10, 40_000)], NIGHT);
    read(&mut a, &shared, 4, 0);
    copy_card(&a, &mut b);
    copy_card(&a, &mut c);
    for (i, reader) in [&mut a, &mut b, &mut c].into_iter().enumerate() {
        mount(reader, (i + 1) as u8).unwrap();
    }
    // Two copies independently add 20,000 s on the same day while `c` is unchanged.
    for reader in [&mut a, &mut b] {
        let mut local = shared[0];
        local.day_seconds[9] = 60_000;
        local.bucket_seconds[NIGHT] = 60_000;
        read(reader, &[local], 5, 0);
    }
    for _ in 0..2 {
        for reader in [&mut a, &mut b, &mut c] { sync(reader, &mut hub); }
    }
    // Unchanged copy `c` must see 40,000 (local) + 40,000 (peers) = 80,000 s.
    assert_eq!(shown(&c).months[0].bucket_seconds[NIGHT], 80_000, "no seconds lost to intermediate saturation");
}
