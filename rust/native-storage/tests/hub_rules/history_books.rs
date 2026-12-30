// SPDX-License-Identifier: MIT
//! Books started and finished between Newts: the shared table over the model
//! Hub, the card's copy, and the counts and retrospectives the screens show.
use super::*;
use newt_core::{
    reading_history::{BOOK_LOAN, BookResult, BookScan, HistoryView, HistoryVisit},
    reading_stats::{
        BookFacts, CROSS_INK_FINISHED, DAY_UNDATED, MANUAL_FINISHED, unknown_book_facts,
        books::{Books, PARTS, PeerBooks}, counts_finished, peer::ImportBuckets,
    },
    wire::{crc32, get32, put32},
};
use newt_native_storage::hub_stats::books;

/// 1 December and 1 November; 25 December is day 9855.
const DEC: u16 = 9831;
const NOV: u16 = DEC - 30;
const TAG: usize = 508;

fn started(day: u16) -> BookFacts { BookFacts { first_day: day, last_day: day, ..BookFacts::default() } }
fn finished(day: u16, end: u16) -> BookFacts { BookFacts { end_day: end, last_day: end, ..started(day) } }
fn marked(day: u16) -> BookFacts { BookFacts { flags: MANUAL_FINISHED, manual_finish_day: day, ..started(NOV) } }

/// The card's books from now on, and a ledger that agrees with them.
fn keep(reader: &mut Newt, sessions: u64, books: &[(u8, BookFacts)]) {
    let count = books.iter().filter(|(_, facts)| counts_finished(facts)).count();
    let mut medium = Mounted;
    let mut router = ReadingStateRouter::new(Mounted, &mut reader.card.facts, &mut medium, &mut reader.card.fat);
    let token = StatsStore::<ReadingStateRouter<'_, Mounted, card::Card, Mounted>>::begin_effects(None).unwrap();
    let mut stats = StatsStore::new(&mut router);
    for (id, facts) in books { assert_eq!(stats.save_book(&token, &[*id; 32], facts), StatsSave::Saved); }
    drop(router);
    read(reader, &months(SEASON, NIGHT), sessions, count as u32);
}

fn newt(hub: &Hub, n: u8, books: &[(u8, BookFacts)]) -> Newt {
    let mut reader = Newt::new(hub, n);
    read(&mut reader, &[], 0, 0);
    mount(&mut reader, n).unwrap();
    keep(&mut reader, 5, books);
    reader
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct Seen {
    /// Finished in All time, and started but unfinished.
    finished: u16,
    unfinished: u16,
    /// Finished in November, in December and in 2026, with the newest day.
    months: [(u16, u16); 3],
    /// Some finish has no day, or the counts do not agree.
    partial: bool,
}

/// What the screens show after a cold boot, without the network.
fn seen(reader: &Newt) -> Seen {
    let mut card = boot::Card::new();
    card.model.dirs = reader.card.model.dirs.clone();
    card.model.files = reader.card.model.files.clone();
    card.boot();
    let hub = reader.credentials.checkpoint.collection;
    let mut lookup = |view, month| {
        let mut loan = vec![0xff; BOOK_LOAN + PARTS * PAGE];
        let (cells, rest) = loan.split_first_chunk_mut::<BOOK_LOAN>().unwrap();
        let mut peers = books::load(&mut card.fat, &mut card.facts, &hub, rest)
            .map(|(used, mine)| PeerBooks { books: Books { parts: rest.as_chunks_mut().0, used }, mine });
        let mut medium = Mounted;
        let mut router = ReadingStateRouter::new(Mounted, &mut card.facts, &mut medium, &mut card.fat);
        let mut stats = StatsStore::new(&mut router);
        let mut state = StatsState::default();
        assert_eq!(stats.load_ledger(&mut state), StatsLoad::Loaded);
        let ledger = state.seeded().unwrap();
        let mut visit = HistoryVisit::default();
        visit.view = view;
        visit.bind_calendar(DECEMBER - 11, month);
        visit.clock = TODAY;
        let mut scan = BookScan::new(cells);
        scan.prepare(&visit, ledger, false, &mut |_, _| ArchiveStatus::Absent);
        for name in reader.card.model.files.keys() {
            let Some(stem) = name.strip_prefix(&format!("{FIRMWARE_STATS}/")).and_then(|name| name.strip_suffix(".nrs"))
                .filter(|stem| stem.starts_with("sb")) else { continue };
            let (mut digest, mut facts) = ([0; 32], BookFacts::default());
            assert_eq!(stats.load_named_book(stem, &mut digest, &mut facts), StatsLoad::Loaded);
            scan.shared_facts(&mut peers, &digest, &mut facts);
        }
        if let Some(peers) = &peers { scan.shared_rest(peers); }
        let BookResult::Summary(summary) = scan.finish(ledger) else { panic!("no summary") };
        summary
    };
    let all = lookup(HistoryView::AllTime, DECEMBER);
    let parts = [(HistoryView::Monthly, DECEMBER - 1), (HistoryView::Monthly, DECEMBER), (HistoryView::Annual, DECEMBER)]
        .map(|(view, month)| lookup(view, month));
    assert!(parts.iter().all(|part| part.partial == parts[0].partial));
    Seen {
        finished: shown(reader).ledger.books_finished(), unfinished: all.count,
        months: parts.map(|part| (part.count, part.latest[0])), partial: parts[0].partial,
    }
}

fn seeing(unfinished: u16, november: (u16, u16), december: (u16, u16), undated: u16) -> Seen {
    let all = november.0 + december.0;
    Seen {
        finished: all + undated, unfinished, months: [november, december, (all, november.1.max(december.1))],
        partial: undated != 0,
    }
}

fn part_id(part: u8) -> [u8; 16] {
    let collection = hub_of_two().collection();
    let input = [b"newt-stats-books-1".as_slice(), &collection, &[part]].concat();
    newt_hub_protocol::crypto::hmac_sha256(&ID_KEY, &input)[..16].try_into().unwrap()
}

/// A link that lets a test act on every request before the Hub does.
struct Meddled<'h, F: FnMut(&mut Hub, &str, &[u8]) -> Option<Lost>>(Connection<'h>, F);
impl<F: FnMut(&mut Hub, &str, &[u8]) -> Option<Lost>> Link for Meddled<'_, F> {
    type Failure = Lost;
    fn post(&mut self, path: &str, body: &[u8], reply: &mut [u8]) -> core::result::Result<usize, Lost> {
        if let Some(lost) = (self.1)(self.0.hub, path, body) { return Err(lost); }
        self.0.post(path, body, reply)
    }
    fn status(failure: &Lost) -> Option<u16> { Connection::status(failure) }
    fn contacted(&self) -> bool { self.0.contacted() }
}

fn sync_meddled(reader: &mut Newt, hub: &mut Hub, act: impl FnMut(&mut Hub, &str, &[u8]) -> Option<Lost>) -> bool {
    reader.boot();
    let mut report = PassReport::default();
    let mut link = Meddled(Connection::new(hub), act);
    assert_eq!(reader.pass_with_link(&mut link, None, &mut || 0, &mut report), UNSENT, "the place was not settled");
    report.history
}

fn names(body: &[u8], id: &[u8; 16]) -> bool { body.windows(16).any(|bytes| bytes == id) }

#[test]
fn a_newt_without_the_books_counts_what_another_started_and_finished() {
    let mut hub = hub_of_two();
    let mut library = vec![
        (1, started(NOV)), (2, finished(NOV, NOV + 4)), (3, finished(NOV, DEC + 3)), (4, marked(DEC + 9)),
        // Only opened: it was never begun.
        (5, BookFacts::default()),
    ];
    let (mut a, mut b) = (newt(&hub, 1, &library), newt(&hub, 2, &[(9, started(DEC))]));
    assert_eq!(seen(&b), seeing(1, (0, 0), (0, 0), 0));
    sync(&mut a, &mut hub);
    sync(&mut b, &mut hub);
    let peers = seeing(2, (1, NOV + 4), (2, DEC + 9), 0);
    assert_eq!(seen(&b), peers, "another Newt's books");
    assert_eq!(seen(&a), seeing(1, (1, NOV + 4), (2, DEC + 9), 0), "this Newt's own books");
    sync(&mut a, &mut hub);
    assert_eq!(seen(&a), peers, "both show the same");
    assert!(!durable(&b, FIRMWARE_STATS).iter().any(|(name, _)| name.contains("sb0202")), "a peer's book became local");

    // Read before the clock was set: begun and finished, on no day at all.
    library.extend([(6, started(DAY_UNDATED)), (7, finished(DAY_UNDATED, DAY_UNDATED))]);
    keep(&mut a, 6, &library);
    sync(&mut a, &mut hub);
    sync(&mut b, &mut hub);
    let undated = seeing(3, (1, NOV + 4), (2, DEC + 9), 1);
    assert_eq!(seen(&b), undated, "books without a day");
    assert_eq!(seen(&a), undated);
}

#[test]
fn a_book_marked_unread_leaves_every_newt_and_can_be_finished_again() {
    let mut hub = hub_of_two();
    let (mut a, mut b) = (newt(&hub, 1, &[(1, finished(NOV, DEC + 1))]), newt(&hub, 2, &[]));
    let mut late = newt(&hub, 3, &[]);
    for (sessions, facts, expected) in [
        (6, finished(NOV, DEC + 1), seeing(0, (0, 0), (1, DEC + 1), 0)),
        (7, started(NOV), seeing(1, (0, 0), (0, 0), 0)),
        (8, finished(NOV, DEC + 20), seeing(0, (0, 0), (1, DEC + 20), 0)),
        (9, started(NOV), seeing(1, (0, 0), (0, 0), 0)),
    ] {
        keep(&mut a, sessions, &[(1, facts)]);
        for _ in 0..2 {
            sync(&mut a, &mut hub);
            sync(&mut b, &mut hub);
            assert_eq!([seen(&a), seen(&b)], [expected.clone(), expected.clone()], "after session {sessions}");
        }
    }
    // A Newt that last heard nothing at all does not bring the finish back.
    sync(&mut late, &mut hub);
    sync(&mut b, &mut hub);
    assert_eq!([seen(&late), seen(&b)], [seeing(1, (0, 0), (0, 0), 0), seeing(1, (0, 0), (0, 0), 0)]);
}

#[test]
fn a_book_on_two_newts_counts_once() {
    let mut hub = hub_of_two();
    let mut a = newt(&hub, 1, &[(1, started(NOV)), (2, finished(NOV, DEC + 2)), (3, finished(NOV, NOV + 9))]);
    let mut b = newt(&hub, 2, &[(1, started(DEC)), (2, finished(NOV, DEC + 6)), (3, started(DEC))]);
    for _ in 0..2 { sync(&mut a, &mut hub); sync(&mut b, &mut hub); }
    // The first finish dates the book. One Newt is through with the third.
    let both = seeing(1, (1, NOV + 9), (1, DEC + 2), 0);
    assert_eq!([seen(&a), seen(&b)], [both.clone(), both], "a book on two Newts");
    // Unread on one Newt takes back its own finish, and the other's stays.
    keep(&mut a, 6, &[(2, started(NOV))]);
    read(&mut a, &months(SEASON, NIGHT), 6, 1);
    for _ in 0..2 { sync(&mut a, &mut hub); sync(&mut b, &mut hub); }
    let one = seeing(1, (1, NOV + 9), (1, DEC + 6), 0);
    assert_eq!([seen(&a), seen(&b)], [one.clone(), one], "unread on one of two Newts");
}

/// A copy takes the books and their finishes with it, so both cards have one
/// history until they part.
#[test]
fn a_copied_card_counts_its_books_once_and_takes_back_its_own() {
    let mut hub = hub_of_two();
    let mut a = newt(&hub, 1, &[(1, finished(NOV, DEC + 1)), (2, finished(NOV, DEC + 2))]);
    sync(&mut a, &mut hub);
    let (mut copy, mut b) = (Newt::new(&hub, 2), newt(&hub, 3, &[]));
    copy_card(&a, &mut copy);
    mount(&mut copy, 2).unwrap();
    for reader in [&mut copy, &mut b, &mut a] { sync(reader, &mut hub); }
    for reader in [&a, &copy, &b] { assert_eq!(seen(reader), seeing(0, (0, 0), (2, DEC + 2), 0)); }
    // The card moved on: what it takes back, its former origin had said.
    let mut moved = Newt::new(&hub, 4);
    copy_card(&a, &mut moved);
    mount(&mut moved, 4).unwrap();
    keep(&mut moved, 7, &[(1, finished(NOV, DEC + 1)), (2, started(NOV))]);
    keep(&mut copy, 7, &[(1, finished(NOV, DEC + 1)), (2, started(NOV))]);
    for reader in [&mut moved, &mut copy, &mut b] { sync(reader, &mut hub); }
    assert_eq!(seen(&b), seeing(1, (0, 0), (1, DEC + 1), 0), "a former origin's finish stayed");
}

/// The first Sync of a moved card can publish its months and not its books.
#[test]
fn a_moved_card_takes_back_its_own_when_the_first_table_was_refused() {
    let mut hub = hub_of_two();
    let mut a = newt(&hub, 1, &[(1, finished(NOV, DEC + 1))]);
    sync(&mut a, &mut hub);
    let (mut moved, mut b) = (Newt::new(&hub, 2), newt(&hub, 3, &[]));
    copy_card(&a, &mut moved);
    mount(&mut moved, 2).unwrap();
    keep(&mut moved, 7, &[(1, started(NOV))]);
    let id = part_id(0);
    assert!(!sync_meddled(&mut moved, &mut hub, |_, _, body| names(body, &id).then_some(Lost::Status(403))));
    for reader in [&mut moved, &mut b] { sync(reader, &mut hub); }
    assert_eq!(seen(&b), seeing(1, (0, 0), (0, 0), 0), "the retry left the former origin's finish");
}

/// Older firmware on the card before it moved left its finishes as a count.
#[test]
fn a_card_that_moved_from_older_firmware_counts_its_finish_once() {
    let mut hub = hub_of_two();
    let mut old = newt(&hub, 1, &[(1, finished(NOV, DEC + 1))]);
    let id = part_id(0);
    sync_meddled(&mut old, &mut hub, |_, _, body| names(body, &id).then_some(Lost::Status(403)));
    let (mut moved, mut b) = (Newt::new(&hub, 2), newt(&hub, 3, &[]));
    copy_card(&old, &mut moved);
    mount(&mut moved, 2).unwrap();
    for (sessions, facts, expected) in [
        (6, finished(NOV, DEC + 1), seeing(0, (0, 0), (1, DEC + 1), 0)),
        (7, finished(NOV, DEC + 9), seeing(0, (0, 0), (1, DEC + 9), 0)),
        (8, started(NOV), seeing(1, (0, 0), (0, 0), 0)),
    ] {
        keep(&mut moved, sessions, &[(1, facts)]);
        for reader in [&mut moved, &mut b] { sync(reader, &mut hub); }
        assert_eq!([seen(&moved), seen(&b)], [expected.clone(), expected], "moved, after session {sessions}");
    }
}

/// Two cards with one history, and one of them on older firmware: what its
/// row holds of the other's finishes is in the table already.
#[test]
fn a_copy_on_older_firmware_adds_no_finish_twice() {
    let id = part_id(0);
    let library = [(1, finished(NOV, DEC + 1)), (2, finished(NOV, DEC + 2))];
    for early in [false, true] {
        let mut hub = hub_of_two();
        let (mut a, mut old) = (newt(&hub, 1, &library), Newt::new(&hub, 2));
        if early {
            // Copied before either had a place in the collection.
            a = Newt::new(&hub, 1);
            read(&mut a, &[], 0, 0);
            keep(&mut a, 5, &library);
            copy_card(&a, &mut old);
            mount(&mut a, 1).unwrap();
        }
        sync(&mut a, &mut hub);
        if !early { copy_card(&a, &mut old); }
        mount(&mut old, 2).unwrap();
        let mut c = newt(&hub, 3, &[]);
        for sessions in [8, 9] {
            sync_meddled(&mut old, &mut hub, |_, _, body| names(body, &id).then_some(Lost::Status(403)));
            for reader in [&mut a, &mut c] { sync(reader, &mut hub); }
            // The copy goes on alone, and only its count says so.
            let all = 2 + u16::from(sessions == 9);
            assert_eq!([seen(&a), seen(&c)].map(|seen| (seen.finished, seen.months[1])), [(all, (2, DEC + 2)); 2],
                "a copy on older firmware, early {early}, {sessions}");
            keep(&mut old, sessions, &[&library[..], &[(3, finished(DEC, DEC + 5))]].concat());
        }
    }
}

/// A Hub that takes every record and goes on to show the old one.
#[test]
fn a_hub_that_shows_an_old_table_ends_the_sync() {
    let mut hub = hub_of_two();
    let (mut a, mut b) = (newt(&hub, 1, &[(1, started(NOV))]), newt(&hub, 2, &[(2, started(NOV))]));
    sync(&mut a, &mut hub);
    let (id, old) = (part_id(0), hub.history[&part_id(0)].clone());
    let mut writes = 0;
    let synced = sync_meddled(&mut b, &mut hub, |hub, path, body| {
        if names(body, &id) {
            hub.history.insert(id, old.clone());
            writes += usize::from(path == RECORD_CAS);
            assert!(writes < 9, "the Sync does not end");
        }
        None
    });
    assert!(!synced, "a table that never came was reported synced");
    assert_eq!(shown(&b).ledger.total_sessions(), 10, "the months stopped with the books");
    hub.history.insert(id, old.clone());
    for _ in 0..2 { sync(&mut b, &mut hub); sync(&mut a, &mut hub); }
    for reader in [&a, &b] { assert_eq!(seen(reader), seeing(2, (0, 0), (0, 0), 0)); }
}

/// What a card says of its former origins, it says once, and not again when
/// its cache is gone.
#[test]
fn a_card_speaks_once_for_the_origins_it_had() {
    let mut hub = hub_of_two();
    let mut a = newt(&hub, 1, &[(1, finished(NOV, DEC + 1))]);
    sync(&mut a, &mut hub);
    let (mut copy, mut b) = (Newt::new(&hub, 2), newt(&hub, 3, &[]));
    copy_card(&a, &mut copy);
    mount(&mut copy, 2).unwrap();
    keep(&mut copy, 6, &[(1, started(NOV))]);
    for reader in [&mut copy, &mut b] { sync(reader, &mut hub); }
    assert_eq!(seen(&b), seeing(1, (0, 0), (0, 0), 0), "a former origin's finish stayed");
    // The other card finishes the book on its own.
    keep(&mut a, 7, &[(1, finished(NOV, DEC + 5))]);
    sync(&mut a, &mut hub);
    copy.card.model.files.retain(|name, _| !name.ends_with("newt-hub.nhh"));
    for reader in [&mut copy, &mut b] { sync(reader, &mut hub); }
    let one = seeing(0, (0, 0), (1, DEC + 5), 0);
    assert_eq!([seen(&copy), seen(&b)], [one.clone(), one], "a lost cache took back another Newt's finish");
}

/// A card that cannot tell which origins it had says so with the next Sync.
#[test]
fn a_lookup_that_fails_once_leaves_no_former_finish() {
    let mut before = hub_of_two();
    let mut a = newt(&before, 1, &[(1, finished(NOV, DEC + 1))]);
    sync(&mut a, &mut before);
    for call in 1..=30 {
        let mut hub = hub_of_two();
        hub.history = before.history.clone();
        let (mut moved, mut b) = (Newt::new(&hub, 2), newt(&hub, 3, &[]));
        copy_card(&a, &mut moved);
        mount(&mut moved, 2).unwrap();
        keep(&mut moved, 6, &[(1, started(NOV))]);
        moved.boot();
        moved.card.model.faults.push(Fault::new(Op::Stat, call, 1, Effect::Errno("EIO"), 0));
        let _ = moved.pass_with_link(&mut Connection::new(&mut hub), None, &mut || 0, &mut Default::default());
        moved.card.model.faults.clear();
        for reader in [&mut moved, &mut b] { sync(reader, &mut hub); }
        assert_eq!(seen(&b), seeing(1, (0, 0), (0, 0), 0), "lookup {call} failed and the finish stayed");
    }
}

/// The ledger counts two and the card has one, or one that was repaired and
/// says nothing: the count goes on to speak.
#[test]
fn a_finish_whose_book_is_lost_stays_in_the_count() {
    let library = [(1, finished(NOV, DEC)), (2, finished(NOV, DEC + 1))];
    for repaired in [false, true] {
        let mut hub = hub_of_two();
        let (mut a, mut b) = (newt(&hub, 1, &library), newt(&hub, 2, &[]));
        if repaired { keep(&mut a, 6, &[(1, unknown_book_facts()), library[1]]); }
        else { a.card.model.files.retain(|name, _| !name.contains("/sb0101")); }
        for _ in 0..2 { sync(&mut a, &mut hub); sync(&mut b, &mut hub); }
        let got = seen(&b);
        assert_eq!((got.finished, got.months[1]), (2, (1, DEC + 1)), "a finish without its book, repaired {repaired}");
    }
}

/// The card moved after its origin had said all, and lost a book since.
#[test]
fn a_moved_card_that_lost_a_book_hides_no_finish() {
    let mut hub = hub_of_two();
    let library = [(1, finished(NOV, DEC)), (2, finished(NOV, DEC + 1))];
    let mut a = newt(&hub, 1, &library);
    sync(&mut a, &mut hub);
    let (mut moved, mut b) = (Newt::new(&hub, 2), newt(&hub, 3, &[]));
    copy_card(&a, &mut moved);
    mount(&mut moved, 2).unwrap();
    moved.card.model.files.retain(|name, _| !name.contains("/sb0101"));
    for _ in 0..2 {
        for reader in [&mut moved, &mut b] { sync(reader, &mut hub); }
        assert_eq!(seen(&b), seeing(0, (0, 0), (2, DEC + 1), 0), "a moved card without all its books");
    }
    keep(&mut moved, 7, &[library[0], (2, started(NOV))]);
    for reader in [&mut moved, &mut b] { sync(reader, &mut hub); }
    assert_eq!(seen(&b), seeing(1, (0, 0), (1, DEC), 0), "the book came back");
}

/// What the rows of the other Newts say now goes before an older copy.
#[test]
fn an_older_copy_hides_no_newer_finish_without_the_table() {
    let id = part_id(0);
    for (facts, count) in [(finished(NOV, DEC + 1), 2), (started(NOV), 1)] {
        let mut hub = hub_of_two();
        let (mut a, mut b) = (newt(&hub, 1, &[(1, finished(NOV, DEC))]), newt(&hub, 2, &[]));
        for _ in 0..2 { sync(&mut a, &mut hub); sync(&mut b, &mut hub); }
        keep(&mut a, 6, &[(1, finished(NOV, DEC)), (2, facts)]);
        sync(&mut a, &mut hub);
        assert!(!sync_meddled(&mut b, &mut hub, |_, _, body| names(body, &id).then_some(Lost::Status(403))));
        assert_eq!((seen(&b).finished, seen(&b).months[1]), (count, (1, DEC)), "an older copy beside newer rows");
        sync(&mut b, &mut hub);
        assert_eq!(seen(&b).finished, count);
    }
}

/// The Hub took the table and not the record with its digest. The finish in
/// it is taken back before the next Sync, also when the card lost its note.
#[test]
fn a_finish_from_a_cut_sync_is_taken_back() {
    for damaged in [false, true] { cut_then_unread(damaged); }
}

fn cut_then_unread(damaged: bool) {
    let mut hub = hub_of_two();
    let mut a = newt(&hub, 1, &[(1, started(NOV))]);
    sync(&mut a, &mut hub);
    let (summary, table) = (summary_id(&a), hub.history[&part_id(0)].0);
    keep(&mut a, 6, &[(1, finished(NOV, DEC))]);
    sync_meddled(&mut a, &mut hub, |_, path, body| (path == RECORD_CAS && names(body, &summary)).then_some(Lost::Cut));
    assert_ne!(hub.history[&part_id(0)].0, table, "the cut came before the table");
    keep(&mut a, 7, &[(1, started(NOV))]);
    if damaged {
        let copy = a.card.model.files.iter_mut().find(|(name, _)| name.ends_with(books::FILE.name)).unwrap().1;
        for bytes in [&mut copy.durable, &mut copy.readable] { bytes[PARTS * PAGE..].fill(0x5a); }
    }
    sync(&mut a, &mut hub);
    let mut c = newt(&hub, 3, &[]);
    sync(&mut c, &mut hub);
    assert_eq!(seen(&c), seeing(1, (0, 0), (0, 0), 0), "the finish of a cut Sync came back");
    sync(&mut a, &mut hub);
    let reads = hub.sent(HISTORY_READ);
    sync(&mut a, &mut hub);
    assert_eq!(hub.sent(HISTORY_READ) - reads, 1, "the cut is still not settled");
}

#[test]
fn a_table_that_lost_a_later_part_is_left_alone() {
    let mut hub = hub_of_two();
    let library: Vec<_> = (1..=32).map(|n| (n, started(NOV))).collect();
    let (mut a, mut b) = (newt(&hub, 1, &library), newt(&hub, 2, &[(90, started(DEC))]));
    for _ in 0..2 { sync(&mut a, &mut hub); sync(&mut b, &mut hub); }
    let lost = hub.history.remove(&part_id(1)).unwrap();
    keep(&mut b, 6, &[(91, started(DEC))]);
    assert!(!sync_reported(&mut b, &mut hub), "a table without its end was reported synced");
    assert!(!hub.history.contains_key(&part_id(1)), "the end was made anew");
    assert_eq!(seen(&b), seeing(34, (0, 0), (0, 0), 0), "the card's own copy went");
    hub.history.insert(part_id(1), lost);
    for reader in [&mut b, &mut a] { sync(reader, &mut hub); }
    assert_eq!(seen(&a), seeing(34, (0, 0), (0, 0), 0));
}

/// Neither another file of the Hub nor one the cache cannot take is touched,
/// and both leave the months alone.
#[test]
fn files_beside_the_copy_stay_as_they_are() {
    let mut hub = hub_of_two();
    let (mut a, mut b) = (newt(&hub, 1, &[(1, finished(NOV, DEC))]), newt(&hub, 2, &[(9, started(DEC))]));
    let enrollment = format!("{FIRMWARE_STATE}/newt-hub.nhe");
    let put = |reader: &mut Newt, path: &str, size: usize| {
        let bytes = vec![0x4e; size];
        reader.card.model.files.insert(path.into(), crate::model::File { durable: bytes.clone(), readable: bytes });
    };
    put(&mut b, &enrollment, newt_native_storage::hub_enrollment::FILE_BYTES);
    sync(&mut a, &mut hub);
    sync(&mut b, &mut hub);
    assert_eq!(seen(&b), seeing(1, (0, 0), (1, DEC), 0));
    assert_eq!(b.card.model.files[&enrollment].durable, vec![0x4e; newt_native_storage::hub_enrollment::FILE_BYTES],
        "the enrollment was written over");
    let larger = format!("{FIRMWARE_STATE}/{}", books::FILE.name);
    put(&mut b, &larger, (books::FILE.pages + 2) * PAGE);
    keep(&mut a, 9, &[(1, finished(NOV, DEC)), (2, finished(NOV, DEC))]);
    sync(&mut a, &mut hub);
    assert!(!sync_reported(&mut b, &mut hub), "books without a place were reported synced");
    let all = shown(&b).ledger;
    assert_eq!((all.total_sessions(), all.books_finished()), (14, 2), "the months stopped with the books");
    assert!(b.card.model.files[&larger].durable.iter().all(|&byte| byte == 0x4e), "a file of another firmware changed");
}

#[test]
fn repeat_syncs_of_books_read_one_record_and_write_nothing() {
    let mut hub = hub_of_two();
    // More than one part.
    let library: Vec<_> = (1..=40).map(|n| (n, started(NOV))).collect();
    let (mut a, mut b) = (newt(&hub, 1, &library), newt(&hub, 2, &[(90, finished(NOV, DEC))]));
    for _ in 0..2 { sync(&mut a, &mut hub); sync(&mut b, &mut hub); }
    assert!(hub.history.contains_key(&part_id(1)) && !hub.history.contains_key(&part_id(2)));
    assert_eq!(seen(&b), seeing(40, (0, 0), (1, DEC), 0));
    for reader in [&mut a, &mut b] {
        let (reads, writes) = (hub.sent(HISTORY_READ), hub.sent(HISTORY_CAS));
        let (card, records) = (durable(reader, ""), hub.history.clone());
        sync(reader, &mut hub);
        assert_eq!(hub.sent(HISTORY_READ) - reads, 1, "an idle Sync read the table");
        assert_eq!(hub.sent(HISTORY_CAS), writes);
        assert!(records == hub.history && card == durable(reader, ""), "an idle Sync wrote");
    }
    // Another session of the same books says nothing new of them.
    let tables = [0, 1].map(|part| hub.history[&part_id(part)].0);
    keep(&mut a, 6, &library);
    let reads = hub.sent(HISTORY_READ);
    sync(&mut a, &mut hub);
    assert_eq!(hub.sent(HISTORY_READ) - reads, 1, "nothing new still read the table");
    // One finish moves one part.
    keep(&mut a, 7, &[&library[..39], &[(40, finished(NOV, DEC))]].concat());
    read(&mut a, &months(SEASON, NIGHT), 7, 1);
    sync(&mut a, &mut hub);
    let now = [0, 1].map(|part| hub.history[&part_id(part)].0);
    assert_eq!(now.iter().zip(&tables).filter(|(now, then)| now != then).count(), 1, "{tables:?} to {now:?}");
}

/// A collection from before the table works as it did, and gets one from the
/// first Newt that has it.
#[test]
fn an_older_collection_gets_its_books_with_the_next_sync() {
    let mut hub = hub_of_two();
    let (mut a, mut b) = (newt(&hub, 1, &[(1, finished(NOV, DEC)), (2, started(NOV))]), newt(&hub, 2, &[]));
    sync(&mut a, &mut hub);
    let mut summary = open_history(&hub, summary_id(&a));
    assert_ne!(get32(&summary, TAG), 0);
    put32(&mut summary, TAG, 0);
    seal_history(&mut hub, summary_id(&a), &summary, 90);
    hub.history.remove(&part_id(0));
    let reads = hub.sent(HISTORY_READ);
    // Without books of its own, a Newt neither needs nor makes a table.
    sync(&mut b, &mut hub);
    assert!(!hub.history.contains_key(&part_id(0)));
    assert!(hub.sent(HISTORY_READ) > reads);
    let old = seen(&b);
    assert_eq!((old.finished, old.unfinished, old.months[1]), (1, 0, (0, 0)), "the counts alone");
    assert_eq!(seen(&a), seeing(1, (0, 0), (1, DEC), 0));
    sync(&mut a, &mut hub);
    sync(&mut b, &mut hub);
    assert_eq!(seen(&b), seeing(1, (0, 0), (1, DEC), 0));
}

/// Older firmware counts its finishes and writes no table.
#[test]
fn finishes_from_older_firmware_still_count() {
    let mut hub = hub_of_two();
    let mut old = newt(&hub, 1, &[(1, finished(NOV, DEC))]);
    let [mut a, mut b] = [2, 3].map(|n| newt(&hub, n, &[(2, finished(NOV, DEC))]));
    let mut c = newt(&hub, 4, &[]);
    let id = part_id(0);
    sync_meddled(&mut old, &mut hub, |_, _, body| names(body, &id).then_some(Lost::Status(403)));
    for reader in [&mut a, &mut b, &mut c] { sync(reader, &mut hub); }
    assert_eq!((seen(&c).finished, seen(&c).months[1]), (2, (1, DEC)), "a count without its book");
}

#[test]
fn a_table_that_cannot_be_used_hides_nothing_else() {
    use newt_core::crossink_stats::{CrossInkCandidate, GLOBAL_BYTES};
    let (periods, weekdays) = ([3_600, 3_600, 0, 0], [7_200, 0, 0, 0, 0, 0, 0]);
    let mut raw = [0; GLOBAL_BYTES];
    raw[0] = 3;
    for (at, value) in [(1, 10), (5, 7_200), (9, 40)] { put32(&mut raw, at, value); }
    for (i, value) in periods.into_iter().chain(weekdays).enumerate() { put32(&mut raw, 17 + 4 * i, value); }
    let import = encode_cross_ink_global(&CrossInkGlobalCopy {
        status: CrossInkStatus::Imported, candidate: CrossInkCandidate::Primary, size: GLOBAL_BYTES as u8, bytes: raw,
    }).unwrap();
    let whole = seeing(2, (0, 0), (2, DEC + 1), 0);
    for damage in ["magic", "newer format", "bad row", "sealed bytes", "short", "dropped", "missing", "refused",
        "refused write", "finish without a book", "book twice", "unknown origin"] {
        let mut hub = hub_of_two();
        let mut a = newt(&hub, 1, &[(1, finished(NOV, DEC)), (2, started(NOV))]);
        let mut b = newt(&hub, 2, &[(8, finished(NOV, DEC + 1)), (9, started(DEC))]);
        import_record(&mut a, CROSS_INK_NAMESPACE, &import);
        for _ in 0..2 { sync(&mut a, &mut hub); sync(&mut b, &mut hub); }
        assert_eq!(seen(&b), whole);
        let (id, good) = (part_id(0), hub.history.clone());
        match damage {
            "magic" | "newer format" => {
                let mut table = open_history(&hub, id);
                table[if damage == "magic" { 0 } else { 4 }] ^= 3;
                seal_history(&mut hub, id, &table, 91);
            }
            "bad row" => {
                let mut table = open_history(&hub, id);
                table[8 + 15] = 0x20;
                seal_history(&mut hub, id, &table, 91);
            }
            "finish without a book" | "book twice" => {
                let mut table = open_history(&hub, id);
                table.copy_within(24..40, 8 + 4 * 16);
                if damage != "book twice" { table[8 + 4 * 16..][..8].fill(0); }
                seal_history(&mut hub, id, &table, 91);
            }
            "unknown origin" => {
                let mut table = open_history(&hub, id);
                table[504 + 3] = 1;
                seal_history(&mut hub, id, &table, 91);
            }
            "sealed bytes" => *hub.history.get_mut(&id).unwrap().1.last_mut().unwrap() ^= 1,
            "short" => { hub.history.get_mut(&id).unwrap().1.truncate(300); }
            "dropped" => {
                let dropped = array(&[hub.successors[0].clone(), [&[0x50][..], &id].concat()]);
                hub.history.insert(id, (1, dropped));
            }
            "missing" => { hub.history.remove(&id); }
            _ => {}
        }
        let broken = hub.history.get(&id).cloned();
        let refuse = |_: &mut Hub, path: &str, body: &[u8]| {
            ((damage == "refused" || damage == "refused write" && path == RECORD_CAS) && names(body, &id))
                .then_some(Lost::Status(403))
        };
        // More reading still arrives, and the card's copy still serves.
        keep(&mut a, 6, &[(1, finished(NOV, DEC)), (3, started(DEC))]);
        assert!(!sync_meddled(&mut a, &mut hub, refuse), "{damage}: reported as synced");
        assert_eq!(hub.history.get(&id).cloned(), broken, "{damage}: written over");
        assert_eq!(seen(&a).months, whole.months, "{damage}: the card's own copy went");
        // Where there is no copy, everything else shows.
        let mut c = newt(&hub, 3, &[(7, started(DEC))]);
        assert!(!sync_meddled(&mut c, &mut hub, refuse), "{damage}: reported as synced");
        let got = seen(&c);
        assert_eq!((got.finished, got.unfinished, got.months[1]), (2, 1, (0, 0)), "{damage}: the counts alone");
        assert_eq!(shown(&c).ledger.total_sessions(), 16, "{damage}: peer reading");
        let frame = peers(&mut c.card);
        assert_eq!(Overlay::new(&frame, &hub.collection(), TODAY).import_buckets(),
            Some(ImportBuckets::from_parts(7_200, periods, weekdays)), "{damage}: imported hours");
        // The Hub has it again: nothing was lost.
        hub.history.insert(id, good[&id].clone());
        for reader in [&mut a, &mut c, &mut b] { sync(reader, &mut hub); }
        sync(&mut a, &mut hub);
        for reader in [&a, &b, &c] { assert_eq!(seen(reader), seeing(4, (0, 0), (2, DEC + 1), 0), "{damage}: repaired"); }
    }
}

#[test]
fn a_damaged_copy_on_the_card_is_not_shown_and_comes_back() {
    let mut hub = hub_of_two();
    let (mut a, mut b) = (newt(&hub, 1, &[(1, finished(NOV, DEC))]), newt(&hub, 2, &[(9, started(DEC))]));
    sync(&mut a, &mut hub);
    sync(&mut b, &mut hub);
    let whole = seeing(1, (0, 0), (1, DEC), 0);
    assert_eq!(seen(&b), whole);
    let path = b.card.model.files.keys().find(|name| name.ends_with(books::FILE.name)).unwrap().clone();
    let good = b.card.model.files[&path].clone();
    let first = good.durable.windows(4).position(|bytes| bytes == [1; 4]).expect("the first row");
    b.card.model.files.get_mut(&path).unwrap().durable[first + 9] ^= 1;
    assert_eq!(seen(&b).months[1], (0, 0), "a damaged copy was shown");
    sync(&mut b, &mut hub);
    assert_eq!(seen(&b), whole, "the next Sync did not rebuild it");
    // One that newer firmware left in its own format.
    let page = &mut b.card.model.files.get_mut(&path).unwrap().durable[..PAGE];
    page[4] = 2;
    let seal = crc32(&page[..PAGE - 4]);
    put32(page, PAGE - 4, seal);
    assert_eq!(seen(&b).months[1], (0, 0), "a newer copy was shown");
    b.card.model.files.insert(path.clone(), good.clone());
    // Undamaged pages, and one of them from the copy before.
    let mut library: Vec<_> = (1..=32).map(|n| (n, started(NOV))).collect();
    keep(&mut a, 6, &library);
    sync(&mut a, &mut hub);
    sync(&mut b, &mut hub);
    assert_eq!(seen(&b).unfinished, 32);
    let older = b.card.model.files[&path].durable[..PAGE].to_vec();
    library[2].1 = finished(NOV, DEC);
    keep(&mut a, 7, &library);
    sync(&mut a, &mut hub);
    sync(&mut b, &mut hub);
    assert_eq!(seen(&b).unfinished, 31);
    b.card.model.files.get_mut(&path).unwrap().durable[..PAGE].copy_from_slice(&older);
    assert_eq!(seen(&b).unfinished, 1, "an older page was shown");
    sync(&mut b, &mut hub);
    assert_eq!(seen(&b).unfinished, 31);
    // One from beside other months is as bad.
    keep(&mut a, 8, &[(1, started(NOV))]);
    sync(&mut a, &mut hub);
    sync(&mut b, &mut hub);
    b.card.model.files.insert(path, good);
    assert_eq!(seen(&b).months[1], (0, 0), "an older copy was shown");
}

#[test]
fn a_card_that_cannot_read_its_books_says_so_and_takes_nothing_back() {
    let mut hub = hub_of_two();
    let (mut a, mut b) = (newt(&hub, 1, &[(1, finished(NOV, DEC)), (2, finished(NOV, DEC + 1))]), newt(&hub, 2, &[]));
    sync(&mut a, &mut hub);
    // The ledger still holds the second book, so its file is not needed.
    let path = a.card.model.files.keys().find(|name| name.contains("/sb0101")).unwrap().clone();
    let good = a.card.model.files[&path].clone();
    let file = a.card.model.files.get_mut(&path).unwrap();
    file.durable.fill(0x5a);
    file.readable.fill(0x5a);
    read(&mut a, &months(SEASON, NIGHT), 6, 2);
    for _ in 0..2 { assert!(!sync_reported(&mut a, &mut hub), "books it could not read were reported synced"); }
    sync(&mut b, &mut hub);
    assert_eq!(seen(&b), seeing(0, (0, 0), (2, DEC + 1), 0), "a book it could not read was taken back");
    a.card.model.files.insert(path, good);
    sync(&mut a, &mut hub);
}

/// Two Newts sync at once. The one that comes second loses nothing.
#[test]
fn a_table_that_changed_underneath_is_not_written_over() {
    let mut hub = hub_of_two();
    let (mut a, mut b) = (newt(&hub, 1, &[(1, started(NOV))]), newt(&hub, 2, &[(2, started(NOV))]));
    sync(&mut a, &mut hub);
    let base = hub.history.clone();
    keep(&mut a, 6, &[(3, finished(NOV, DEC))]);
    sync(&mut a, &mut hub);
    let (id, newer) = (part_id(0), hub.history[&part_id(0)].clone());
    hub.history = base;
    let mut raced = false;
    let race = |hub: &mut Hub, path: &str, body: &[u8]| {
        if path == RECORD_CAS && names(body, &id) && !raced { raced = true; hub.history.insert(id, newer.clone()); }
        None
    };
    assert!(!sync_meddled(&mut b, &mut hub, race), "a lost race was reported synced");
    assert!(raced);
    assert_eq!(hub.history[&id], newer, "the other Newt's books were written over");
    for _ in 0..2 { sync(&mut b, &mut hub); sync(&mut a, &mut hub); }
    for reader in [&a, &b] { assert_eq!(seen(reader), seeing(2, (0, 0), (1, DEC), 0)); }
}

#[test]
fn a_cut_at_any_request_loses_and_doubles_no_book() {
    let (old, new) = (seeing(1, (0, 0), (1, DEC), 0), seeing(1, (0, 0), (1, DEC + 1), 0));
    let mut cuts = 0;
    for calls in 1.. {
        let mut hub = hub_of_two();
        let (mut a, mut b) = (newt(&hub, 1, &[(1, finished(NOV, DEC)), (2, started(NOV))]), newt(&hub, 2, &[]));
        sync(&mut a, &mut hub);
        sync(&mut b, &mut hub);
        keep(&mut a, 6, &[(1, started(NOV)), (2, finished(NOV, DEC + 1))]);
        let mut link = Connection::new(&mut hub);
        link.cut_after_calls = Some(calls);
        a.boot();
        let _ = a.pass_with_link(&mut link, None, &mut || 0, &mut Default::default());
        let cut = link.calls > calls;
        sync(&mut b, &mut hub);
        let got = seen(&b);
        assert!(got == old || got == new, "cut after {calls}: {got:?}");
        sync(&mut a, &mut hub);
        // The reply can get lost as well.
        hub.cut_after_write = true;
        let _ = sync_reported(&mut b, &mut hub);
        hub.cut_after_write = false;
        sync(&mut b, &mut hub);
        assert_eq!([seen(&a), seen(&b)], [new.clone(), new.clone()], "after a cut at {calls}");
        if !cut { break; }
        cuts += 1;
    }
    assert!(cuts > 8, "no cut fell in the table: {cuts}");
}

#[test]
fn a_card_cut_anywhere_shows_whole_books_or_its_own() {
    let mut hub = hub_of_two();
    let (mut a, mut b) = (newt(&hub, 1, &[(1, finished(NOV, DEC)), (2, started(NOV))]), newt(&hub, 2, &[(9, started(DEC))]));
    sync(&mut a, &mut hub);
    sync(&mut b, &mut hub);
    keep(&mut a, 6, &[(1, started(NOV)), (2, finished(NOV, DEC + 1))]);
    sync(&mut a, &mut hub);
    let (old, new) = (seeing(2, (0, 0), (1, DEC), 0), seeing(2, (0, 0), (1, DEC + 1), 0));
    assert_eq!(seen(&b), old);
    let records = hub.history.clone();
    let mut probe = Newt::new(&hub, 2);
    copy_card(&b, &mut probe);
    let start = probe.card.model.steps;
    sync(&mut probe, &mut hub);
    let steps = probe.card.model.steps - start;
    let mut own = 0;
    for step in 1..=steps {
        hub.history = records.clone();
        let mut reader = Newt::new(&hub, 2);
        copy_card(&b, &mut reader);
        reader.card.cut_in(step);
        reader.boot();
        reader.card.cut_in(step);
        let mut link = Connection::new(&mut hub);
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = reader.pass_with_link(&mut link, None, &mut || 0, &mut Default::default());
        }));
        reader.boot();
        let got = seen(&reader);
        // Without the copy, only the count of finished books is known.
        let alone = (got.unfinished, got.months) == (1, [(0, 0); 3]);
        assert!(got == old || got == new || alone, "torn books after cut {step}: {got:?}");
        own += usize::from(alone);
        sync(&mut reader, &mut hub);
        assert_eq!(seen(&reader), new, "after cut {step}");
    }
    assert!(own > 0, "no cut fell between the table and the page that names it");
}

#[test]
fn a_book_finished_before_newt_stays_out_of_every_count() {
    let mut hub = hub_of_two();
    let imported = BookFacts { flags: CROSS_INK_FINISHED, ..started(NOV) };
    let (mut a, mut b) = (newt(&hub, 1, &[(1, imported)]), newt(&hub, 2, &[(1, started(DEC))]));
    for _ in 0..2 { sync(&mut a, &mut hub); sync(&mut b, &mut hub); }
    for reader in [&a, &b] { assert_eq!(seen(reader), seeing(0, (0, 0), (0, 0), 0), "finished before Newt"); }
    // Finished again on one Newt: it has a day on every Newt, and the count of
    // the import stays the only one.
    let mut c = newt(&hub, 3, &[]);
    keep(&mut b, 6, &[(1, finished(DEC, DEC + 3))]);
    for _ in 0..2 { for reader in [&mut a, &mut b, &mut c] { sync(reader, &mut hub); } }
    for reader in [&a, &c] {
        let day = (1, DEC + 3);
        assert_eq!(seen(reader), Seen { finished: 0, unfinished: 0, months: [(0, 0), day, day], partial: false },
            "finished before Newt and again");
    }
    assert_eq!((seen(&b).finished, seen(&b).months[1]), (0, (1, DEC + 3)), "finished before Newt and here");
}

/// The Hub sees only sealed records of one size under opaque names.
#[test]
fn the_hub_learns_no_book() {
    let mut hub = hub_of_two();
    let mut a = newt(&hub, 1, &[(0x77, finished(NOV, DEC))]);
    sync(&mut a, &mut hub);
    let table = open_history(&hub, part_id(0));
    assert_eq!((&table[..4], &table[8..16]), (&b"NWB1"[..], &[0x77; 8][..]));
    for (_, record) in hub.history.values() {
        assert!(!record.windows(4).any(|bytes| bytes == b"NWB1" || bytes == [0x77; 4]), "plain bytes on the Hub");
    }
}
