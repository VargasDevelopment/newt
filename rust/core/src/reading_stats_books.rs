// SPDX-License-Identifier: MIT
//! Books started and finished on any Newt of the collection (NEWT-362). One
//! shared table in 512-byte parts, sealed end to end, says so once per book.
//!
//! A row is the start of the file's SHA-256, then the earliest day the book
//! was started, the day it was finished, and a mark for each origin that has
//! it finished now. An origin writes only what its own card says, so marking
//! a book unread takes back that finish and no other. A card that got a new
//! origin takes over the marks of the ones it had, once. Rows never move, and
//! the table has no titles. Each row stands alone: between two parts, one
//! book can be ahead of another, but no book says what no Newt said.
use super::{BookFacts, BookFinish, CROSS_INK_FINISHED, DAY_UNDATED, DAY_UNSET, MANUAL_FINISHED, StatsDigest,
    book_finish, counts_finished, peer::{PAGE, chain}};
use crate::{reading_history::CivilDate, wire::{crc32, get32, put32}};

pub const MAGIC: [u8; 8] = *b"NWB1\x01\x01\0\0";
/// How many parts one table can have.
pub const PARTS: usize = 16;
/// In the first part: the origins that have said all their books, one bit each.
/// Nothing reads it in the others.
const SPOKEN: usize = PAGE - 8;
const ROW: usize = 16;
const ROWS: usize = 31;
const _: () = assert!(MAGIC.len() + ROWS * ROW == SPOKEN && (ROWS + 1) * ROW == PAGE && PARTS < COUNT as usize);
/// The bits of a digest that hold how many parts the table has.
const COUNT: u32 = 31;
const ORIGINS: u32 = 19;
/// One bit for each directory row: that origin has the book finished.
const FINISHED: u32 = (1 << ORIGINS) - 1;
/// Finished before Newt, in an import that counts it. Never in progress.
const IMPORTED: u32 = 1 << 19;
/// Above this: the directory row that gave the finish its day.
const DATED_BY: u32 = 24;

pub type Part = [u8; PAGE];

/// The origin that speaks for a card.
#[derive(Clone, Copy)]
pub struct Speaker {
    /// Its directory row.
    pub me: u8,
    /// It has not said all its books yet. Until then the rows that this card
    /// had before spoke for it, one bit each: it takes their marks over.
    pub fresh: bool,
    pub before: u32,
}

/// `parts` in use, then room for more.
pub struct Books<'a> {
    pub parts: &'a mut [Part],
    pub used: usize,
}

/// The table beside the card's own books: `mine` is the mark of the card's
/// own origin, whose rows the card knows better.
pub struct PeerBooks<'a> {
    pub books: Books<'a>,
    pub mine: u32,
}

#[derive(Clone, Copy, Default, Eq, PartialEq)]
struct Row {
    /// The start of the file's SHA-256. Zeros: no book, and none after it.
    key: [u32; 2],
    started: u16,
    finished: u16,
    marks: u32,
}

fn key(digest: &StatsDigest) -> [u32; 2] { [get32(digest, 0), get32(digest, 4)] }

fn part_rows(part: &Part) -> &[[u8; ROW]] { part[MAGIC.len()..SPOKEN].as_chunks().0 }

fn part_rows_mut(part: &mut Part) -> &mut [[u8; ROW]] { part[MAGIC.len()..SPOKEN].as_chunks_mut().0 }

fn known(day: u16) -> bool { CivilDate::from_day(day).is_some() }

/// The earlier day. Any date beats none, and an unknown one beats no day.
#[inline(never)]
fn earlier(a: u16, b: u16) -> u16 {
    if known(b) && !(known(a) && a <= b) || a == DAY_UNSET && b == DAY_UNDATED { b } else { a }
}

#[inline(never)]
fn finish_day(facts: &BookFacts) -> u16 {
    let day = if facts.end_day == DAY_UNSET { facts.manual_finish_day } else { facts.end_day };
    if known(day) { day } else { DAY_UNDATED }
}

impl Books<'_> {
    /// The table's whole content and how many parts it has. Zero: none.
    #[inline(never)]
    pub fn digest(&self) -> u32 {
        let all = self.parts.iter().take(self.used).fold(0, |all, part| chain(all, crc32(&part[MAGIC.len()..PAGE - 4])));
        all & !COUNT | self.used as u32
    }

    /// How many parts the table of this digest has.
    pub fn count(digest: u32) -> usize { (digest & COUNT) as usize }

    #[inline(never)]
    fn row(&self, n: usize) -> Row {
        let Some(bytes) = self.parts.get(n / ROWS).and_then(|part| part_rows(part).get(n % ROWS)) else {
            return Row::default();
        };
        let [a, b, days, marks] = core::array::from_fn(|i| get32(bytes, 4 * i));
        Row { key: [a, b], started: days as u16, finished: (days >> 16) as u16, marks }
    }

    #[inline(never)]
    fn put(&mut self, n: usize, row: &Row) {
        let Some(bytes) = self.parts.get_mut(n / ROWS).and_then(|part| part_rows_mut(part).get_mut(n % ROWS)) else {
            return;
        };
        let days = u32::from(row.finished) << 16 | u32::from(row.started);
        let words = [row.key[0], row.key[1], days, row.marks];
        for i in 0..4 { put32(bytes, 4 * i, words[i]); }
    }

    /// Rows fill in order, so only the last part can have room.
    pub fn full(&self, part: usize) -> bool { self.row(part * ROWS + ROWS - 1).key != [0; 2] }

    /// Whether this firmware can read the table and add to it. Each book must
    /// be where [`Self::find`] finds it, so there are no gaps and no book twice.
    #[inline(never)]
    pub fn valid(&self) -> bool {
        let Some(used) = self.parts.get(..self.used) else { return false; };
        if !used.iter().all(|part| part[..MAGIC.len()] == MAGIC) { return false; }
        for n in 0..self.used * ROWS {
            let row = self.row(n);
            let good = if row.key == [0; 2] { row == Row::default() } else {
                row.marks & !(FINISHED | IMPORTED | u32::MAX << DATED_BY) == 0 && row.marks >> DATED_BY < ORIGINS
                    && self.find(row.key) == Some((n, true))
            };
            if !good { return false; }
        }
        self.spoken() & !FINISHED == 0
    }

    /// The origins that have said all their books, one bit each.
    #[inline(never)]
    pub fn spoken(&self) -> u32 {
        self.parts.first().filter(|_| self.used != 0).map_or(0, |first| get32(first, SPOKEN))
    }

    /// Returns the part that changed, as [`Self::say`]. Without a table there
    /// is nothing to say.
    #[inline(never)]
    pub fn set_spoken(&mut self, spoken: u32) -> u32 {
        let was = self.spoken();
        let Some(first) = self.parts.first_mut().filter(|_| self.used != 0) else { return 0; };
        put32(first, SPOKEN, spoken);
        u32::from(spoken != was)
    }

    /// Where a book's row is, or where it would go, and whether it is there.
    /// None: there is no room.
    #[inline(never)]
    fn find(&self, key: [u32; 2]) -> Option<(usize, bool)> {
        let end = self.used * ROWS;
        for n in 0..end {
            let row = self.row(n);
            if row.key == key || row.key == [0; 2] { return Some((n, row.key == key)); }
        }
        (self.used < self.parts.len()).then_some((end, false))
    }

    /// Put in what `speaker`'s card says of one book. Returns the part that
    /// changed, one bit each, or None when the table has no room.
    #[inline(never)]
    pub fn say(&mut self, speaker: Speaker, digest: &StatsDigest, facts: &BookFacts) -> Option<u32> {
        // A card that lost a book's facts neither gives nor takes back.
        if book_finish(facts) == BookFinish::Unknown { return Some(0); }
        let ends = counts_finished(facts);
        let key = key(digest);
        let found = self.find(key);
        // A book only opened, or only marked unread, needs no row.
        if !ends && facts.first_day == DAY_UNSET && facts.flags & CROSS_INK_FINISHED == 0 && !found.is_some_and(|(_, there)| there) { return Some(0); }
        let (n, _) = found?;
        if n == self.used * ROWS && let Some(part) = self.parts.get_mut(self.used) {
            part.fill(0);
            if let Some(head) = part.first_chunk_mut::<8>() { *head = MAGIC; }
            self.used += 1;
        }
        let was = self.row(n);
        let mut row = Row { key, started: earlier(was.started, facts.first_day), ..was };
        let mine = 1 << speaker.me;
        let own = if speaker.fresh { mine | speaker.before } else { mine };
        let dated_by = row.marks >> DATED_BY;
        if facts.flags & CROSS_INK_FINISHED != 0 { row.marks |= IMPORTED; }
        if speaker.fresh || !ends {
            row.marks &= !own;
            if row.marks & FINISHED == 0 { row.finished = DAY_UNSET; }
            // Until another origin that finished it says its own day.
            else if own & 1 << dated_by != 0 { row.finished = DAY_UNDATED; }
        }
        if ends {
            let day = finish_day(facts);
            // The first finish dates the book. Its own origin can correct it.
            if row.marks & FINISHED & !mine == 0 || dated_by == speaker.me.into()
                || earlier(row.finished, day) != row.finished
            {
                row.finished = day;
                row.marks = row.marks & !(u32::MAX << DATED_BY) | u32::from(speaker.me) << DATED_BY;
            }
            row.marks |= mine;
        }
        self.put(n, &row);
        Some(u32::from(row != was) << (n / ROWS))
    }

    /// The origins whose finishes are all here, one bit each, and what those
    /// add to the ones `me` and the imports count. None of them when `me` has
    /// not said its own: some of theirs could be its own too.
    #[inline(never)]
    pub fn finished_elsewhere(&self, me: Option<usize>) -> (u32, i32) {
        let mine = me.map_or(0, |me| 1 << me);
        let spoken = self.spoken();
        if spoken & mine != mine { return (0, 0); }
        (spoken, self.rows().map(|row| {
            let all = i32::from(row.marks & spoken != 0 && row.marks & IMPORTED == 0);
            all - i32::from(row.marks & mine != 0)
        }).sum())
    }

    fn rows(&self) -> impl Iterator<Item = Row> { (0..self.used * ROWS).map(|n| self.row(n)) }

    /// Add to a card's own `facts` what other origins than `mine` say of the
    /// book, and take its row out of [`Self::rest`]. True: only they have it
    /// finished.
    #[inline(never)]
    pub fn join(&mut self, mine: u32, digest: &StatsDigest, facts: &mut BookFacts) -> bool {
        let Some((n, true)) = self.find(key(digest)) else { return false; };
        let row = self.row(n);
        self.put(n, &Row { key: row.key, ..Row::default() });
        row.join(mine, facts)
    }

    /// The books no [`Self::join`] took, as facts, and whether each is finished.
    #[inline(never)]
    pub fn rest(&self, mine: u32, visit: &mut dyn FnMut(&BookFacts, bool)) {
        for row in self.rows() {
            let mut facts = BookFacts::default();
            let finished = row.join(mine, &mut facts);
            visit(&facts, finished);
        }
    }
}

impl Row {
    #[inline(never)]
    fn join(&self, mine: u32, facts: &mut BookFacts) -> bool {
        facts.first_day = earlier(facts.first_day, self.started);
        let own = counts_finished(facts);
        if self.marks & FINISHED & !mine == 0 {
            if !own && self.marks & IMPORTED != 0 { facts.flags |= CROSS_INK_FINISHED; }
            return false;
        }
        // Every Newt dates a book finished on several alike.
        let day = finish_day(facts);
        if !own || earlier(day, self.finished) != day {
            // Finished again since the import, now on some Newt.
            facts.flags = MANUAL_FINISHED;
            facts.manual_finish_day = self.finished;
            facts.end_day = DAY_UNSET;
        }
        !own
    }
}

#[cfg(test)]
#[path = "reading_stats_books_tests.rs"]
mod tests;
