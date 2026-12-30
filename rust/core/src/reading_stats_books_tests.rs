// SPDX-License-Identifier: MIT
use super::*;
extern crate std;

const DAY: u16 = 9700;
const A: Speaker = Speaker { me: 0, before: 0, fresh: false };
const B: Speaker = Speaker { me: 3, before: 0, fresh: false };

fn id(n: u8) -> StatsDigest { [n; 32] }
fn started(day: u16) -> BookFacts { BookFacts { first_day: day, last_day: day, ..BookFacts::default() } }
fn finished(day: u16) -> BookFacts { BookFacts { end_day: day, ..started(DAY) } }

struct Table([Part; PARTS], usize);
impl Table {
    fn new() -> Self { Self([[0; PAGE]; PARTS], 0) }
    fn books(&mut self) -> Books<'_> { Books { parts: &mut self.0, used: self.1 } }
    fn say(&mut self, speaker: Speaker, digest: StatsDigest, facts: BookFacts) -> Option<u32> {
        let mut books = self.books();
        let changed = books.say(speaker, &digest, &facts);
        let used = books.used;
        self.1 = used;
        changed
    }
    /// What a card of `reader` that never had the book shows of it.
    fn seen(&mut self, reader: Speaker, digest: StatsDigest) -> (u16, Option<u16>) {
        let mut facts = BookFacts::default();
        self.books().join(1 << reader.me, &digest, &mut facts);
        (facts.first_day, counts_finished(&facts).then(|| finish_day(&facts)))
    }
    fn peek(&self, reader: Speaker, digest: StatsDigest) -> (u16, Option<u16>) {
        Self(self.0, self.1).seen(reader, digest)
    }
}

#[test]
fn a_start_and_a_finish_reach_a_card_without_the_book() {
    let mut table = Table::new();
    assert_eq!(table.say(A, id(1), started(DAY)), Some(1));
    assert_eq!(table.peek(B, id(1)), (DAY, None));
    assert_eq!(table.say(A, id(1), finished(DAY + 4)), Some(1));
    assert_eq!(table.peek(B, id(1)), (DAY, Some(DAY + 4)));
    assert_eq!(table.say(A, id(1), finished(DAY + 4)), Some(0), "the same facts changed the table");
    // The reader whose finish it is reads that from its own card.
    assert_eq!(table.peek(A, id(1)), (DAY, None));
}

#[test]
fn no_date_is_ever_made_up() {
    let mut table = Table::new();
    table.say(A, id(1), BookFacts { end_day: DAY_UNDATED, ..started(DAY_UNDATED) });
    assert_eq!(table.peek(B, id(1)), (DAY_UNDATED, Some(DAY_UNDATED)));
    // Marked finished without reading: finished, never started.
    let marked = BookFacts { flags: MANUAL_FINISHED, manual_finish_day: DAY + 1, ..BookFacts::default() };
    table.say(A, id(2), marked);
    assert_eq!(table.peek(B, id(2)), (DAY_UNSET, Some(DAY + 1)));
    table.say(A, id(2), BookFacts::default());
    assert_eq!(table.peek(B, id(2)), (DAY_UNSET, None), "a mark taken back became a start");
    // Neither an opened book nor lost facts say anything.
    let used = table.0;
    assert_eq!(table.say(A, id(3), BookFacts::default()), Some(0));
    assert_eq!(table.say(A, id(1), super::super::unknown_book_facts()), Some(0));
    assert!(used == table.0);
}

#[test]
fn unread_takes_back_only_its_own_finish() {
    let mut table = Table::new();
    table.say(A, id(1), finished(DAY + 2));
    table.say(B, id(1), finished(DAY + 9));
    let reader = Speaker { me: 7, ..A };
    assert_eq!(table.peek(reader, id(1)), (DAY, Some(DAY + 2)), "the first finish dates the book");
    table.say(A, id(1), started(DAY));
    // A's day went with its finish, and B has not said its own again yet.
    assert_eq!(table.peek(reader, id(1)), (DAY, Some(DAY_UNDATED)));
    table.say(B, id(1), finished(DAY + 9));
    assert_eq!(table.peek(reader, id(1)), (DAY, Some(DAY + 9)));
    table.say(B, id(1), started(DAY));
    assert_eq!(table.peek(reader, id(1)), (DAY, None), "a stale finish came back");
    table.say(A, id(1), finished(DAY + 20));
    assert_eq!(table.peek(reader, id(1)), (DAY, Some(DAY + 20)));
    // An origin can move its own day later, also beside another finish.
    table.say(B, id(1), finished(DAY + 30));
    table.say(A, id(1), finished(DAY + 25));
    assert_eq!(table.peek(reader, id(1)), (DAY, Some(DAY + 25)));
}

#[test]
fn repeated_finishes_settle_without_going_back_and_forth() {
    for (a, b) in [(DAY + 1, DAY + 5), (DAY + 5, DAY + 1), (DAY_UNDATED, DAY + 1), (DAY + 1, DAY_UNDATED),
        (DAY_UNDATED, DAY_UNDATED), (DAY + 1, DAY + 1)] {
        let mut table = Table::new();
        for _ in 0..2 { table.say(A, id(1), finished(a)); table.say(B, id(1), finished(b)); }
        let settled = table.0;
        table.say(A, id(1), finished(a));
        table.say(B, id(1), finished(b));
        assert!(settled == table.0, "{a} and {b} took turns");
    }
}

#[test]
fn a_card_takes_back_what_an_origin_it_had_before_finished() {
    let next = Speaker { me: 1, before: 1, fresh: true };
    let mut table = Table::new();
    table.say(A, id(1), finished(DAY + 2));
    table.say(next, id(1), started(DAY));
    assert_eq!(table.peek(B, id(1)), (DAY, None), "a finish of the card's former origin stayed");
    // Once it has published, it has the marks it had to take over.
    table.say(A, id(1), finished(DAY + 2));
    table.say(Speaker { fresh: false, ..next }, id(1), started(DAY));
    assert_eq!(table.peek(B, id(1)), (DAY, Some(DAY + 2)), "another card's finish was taken back");
}

/// Its own later day counts, not the one its former origin gave.
#[test]
fn a_card_that_finishes_again_after_a_move_moves_the_day() {
    let next = Speaker { me: 1, before: 1, fresh: true };
    let mut table = Table::new();
    table.say(A, id(1), finished(DAY + 2));
    for _ in 0..2 { table.say(next, id(1), finished(DAY + 2)); }
    let settled = table.0;
    table.say(Speaker { fresh: false, ..next }, id(1), finished(DAY + 2));
    assert!(settled == table.0);
    table.say(Speaker { fresh: false, ..next }, id(1), finished(DAY + 30));
    assert_eq!(table.peek(B, id(1)), (DAY, Some(DAY + 30)));
}

#[test]
fn a_book_counts_once_wherever_it_was_finished() {
    let mut table = Table::new();
    table.say(A, id(1), finished(DAY + 2));
    table.say(B, id(1), finished(DAY + 1));
    table.say(B, id(2), finished(DAY + 3));
    // An origin that has not said all its books counts by its row.
    assert_eq!([None, Some(3)].map(|me| table.books().finished_elsewhere(me)), [(0, 0); 2]);
    assert_eq!([3, 3].map(|me| table.books().spoke(me)), [1, 0]);
    assert_eq!([None, Some(3), Some(0)].map(|me| table.books().finished_elsewhere(me)), [(8, 2), (8, 0), (0, 0)]);
    table.books().spoke(0);
    assert_eq!([None, Some(3), Some(0)].map(|me| table.books().finished_elsewhere(me)), [(9, 2), (9, 0), (9, 1)]);
    // Beside the card's own finish the peer's adds none, only the first day.
    let mut mine = finished(DAY + 2);
    assert!(!table.books().join(1, &id(1), &mut mine));
    assert_eq!(finish_day(&mine), DAY + 1);
    // Joined books are not visited again.
    let mut rest = std::vec::Vec::new();
    table.books().rest(1, &mut |facts, finished| rest.push((finish_day(facts), finished)));
    rest.retain(|(_, finished)| *finished);
    assert_eq!(rest, [(DAY + 3, true)]);
}

#[test]
fn a_book_finished_before_newt_is_never_in_progress() {
    let mut table = Table::new();
    let imported = BookFacts { flags: CROSS_INK_FINISHED, ..started(DAY) };
    table.say(A, id(1), imported);
    let mut facts = BookFacts::default();
    assert!(!table.books().join(1 << B.me, &id(1), &mut facts));
    assert_eq!(facts.flags, CROSS_INK_FINISHED);
    // Also when nobody has opened it since.
    table.say(A, id(2), BookFacts { flags: CROSS_INK_FINISHED, ..BookFacts::default() });
    table.say(B, id(2), started(DAY));
    let mut unread = BookFacts::default();
    table.books().join(1 << 7, &id(2), &mut unread);
    assert_eq!((unread.first_day, unread.flags), (DAY, CROSS_INK_FINISHED));
    // Finished again on a Newt: it has a day everywhere, and the import still
    // counts it.
    table.say(B, id(1), finished(DAY + 3));
    let mut own = imported;
    assert!(table.books().join(1, &id(1), &mut own));
    assert_eq!((counts_finished(&own), finish_day(&own)), (true, DAY + 3));
    for (speaker, facts) in [(A, imported), (B, finished(DAY + 3))] { table.say(speaker, id(1), facts); }
    for me in [0, 3] { table.books().spoke(me); }
    assert_eq!([None, Some(0), Some(3)].map(|me| table.books().finished_elsewhere(me).1), [0, 0, -1]);
}

#[test]
fn a_part_with_marks_no_origin_can_make_is_not_used() {
    let mut table = Table::new();
    assert_eq!((table.books().spoke(0), table.books().digest()), (0, 0));
    table.say(A, id(1), finished(DAY));
    let good = table.0[0];
    assert!(table.books().valid(0) && Books::count(table.books().digest()) == 1);
    for bit in (20..24).chain(29..32) {
        table.0[0][MAGIC.len() + 12 + bit / 8] ^= 1 << (bit % 8);
        assert!(!table.books().valid(0), "bit {bit}");
        table.0[0] = good;
    }
}

#[test]
fn a_table_with_a_gap_or_a_book_twice_is_not_used() {
    let mut table = Table::new();
    let book = |n: usize| { let mut id = [9; 32]; id[0] = n as u8 + 1; id };
    for n in 0..=ROWS { table.say(A, book(n), finished(DAY)); }
    let good = table.0;
    assert!((0..2).all(|part| table.books().valid(part)));
    let row = |n: usize| MAGIC.len() + n * ROW..MAGIC.len() + (n + 1) * ROW;
    let mut bad = |name: &str, part: usize, change: &dyn Fn(&mut [Part; PARTS])| {
        table.0 = good;
        change(&mut table.0);
        assert!(!table.books().valid(part), "{name}");
    };
    bad("an origin that cannot be", 0, &|parts| parts[0][SPOKEN + 2] = 8);
    bad("a finish without a book", 1, &|parts| parts[1][row(1)][ROW - 4] = 1);
    bad("a gap", 0, &|parts| parts[0][row(3)].fill(0));
    bad("a gap in the part before", 1, &|parts| parts[0][row(ROWS - 1)].fill(0));
    bad("a book twice", 0, &|parts| parts[0].copy_within(row(1), row(2).start));
    bad("a book in two parts", 1, &|parts| { let first = parts[0]; parts[1][row(0)].copy_from_slice(&first[row(5)]); });
}

#[test]
fn a_full_table_says_so_and_keeps_its_rows() {
    let mut table = Table::new();
    let book = |n: usize| { let mut id = [9; 32]; id[..2].copy_from_slice(&(n as u16 + 1).to_le_bytes()); id };
    for n in 0..PARTS * ROWS {
        assert_eq!(table.say(A, book(n), started(DAY)), Some(1 << (n / ROWS)));
        assert_eq!(table.1, n / ROWS + 1);
        assert_eq!(table.books().full(n / ROWS), n % ROWS == ROWS - 1);
    }
    let full = table.books().digest();
    assert_eq!(table.say(A, book(PARTS * ROWS), started(DAY)), None);
    assert_eq!(table.say(A, book(PARTS * ROWS), BookFacts::default()), Some(0));
    assert_eq!(table.books().digest(), full);
    assert_eq!(table.say(A, book(0), finished(DAY)), Some(1));
    assert_ne!(table.books().digest(), full);
}
