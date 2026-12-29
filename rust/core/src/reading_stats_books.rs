// SPDX-License-Identifier: MIT
//! Books started and finished on any Newt of the collection (NEWT-362). One
//! shared table in 512-byte parts, sealed end to end, says so once per book.
//!
//! A row is the start of the file's SHA-256, then the earliest day the book
//! was started, the day it was finished, and a mark for each origin that has
//! it finished now. An origin writes only what its own card says, so marking
//! a book unread takes back that finish and no other. Rows never move, and
//! the table has no titles. Each row stands alone: between two parts, one
//! book can be ahead of another, but no book says what no Newt said.
use super::{BookFacts, BookFinish, CROSS_INK_FINISHED, DAY_UNDATED, DAY_UNSET, MANUAL_FINISHED, StatsDigest,
    book_finish, counts_finished, get16, peer::{PAGE, chain}, put16};
use crate::{reading_history::CivilDate, wire::{crc32, get32, put32}};

pub const MAGIC: [u8; 8] = *b"NWB1\x01\x01\0\0";
/// How many parts one table can have.
pub const PARTS: usize = 16;
/// In the first part: the origins that have said all their books, one bit each.
const SPOKEN: usize = PAGE - 8;
const ROW: usize = 16;
const ROWS: usize = 31;
const KEY: usize = 8;
const _: () = assert!(MAGIC.len() + ROWS * ROW <= SPOKEN && PARTS < COUNT as usize);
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
    /// The rows this card had before, one bit each. What the card takes back
    /// was theirs too.
    pub before: u32,
    /// It has not said all its books yet, so no mark of its own can show what
    /// the card took back since.
    pub fresh: bool,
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

struct Row {
    started: u16,
    finished: u16,
    marks: u32,
}

impl Row {
    #[inline(never)]
    fn of(bytes: &[u8]) -> Self {
        Self { started: get16(bytes, KEY), finished: get16(bytes, KEY + 2), marks: get32(bytes, KEY + 4) }
    }
}

fn known(day: u16) -> bool { CivilDate::from_day(day).is_some() }

/// The earlier start. Any date beats none, and an undated start beats no start.
fn earlier(a: u16, b: u16) -> u16 {
    if known(b) && !(known(a) && a <= b) || a == DAY_UNSET && b == DAY_UNDATED { b } else { a }
}

fn finish_day(facts: &BookFacts) -> u16 {
    let day = if facts.end_day == DAY_UNSET { facts.manual_finish_day } else { facts.end_day };
    if known(day) { day } else { DAY_UNDATED }
}

impl Books<'_> {
    /// The table's whole content and how many parts it has. Zero: none.
    #[inline(never)]
    pub fn digest(&self) -> u32 {
        let all = self.parts[..self.used].iter().fold(0, |all, part| chain(all, crc32(&part[MAGIC.len()..PAGE - 4])));
        all & !COUNT | self.used as u32
    }

    /// How many parts the table of this digest has.
    pub fn count(digest: u32) -> usize { (digest & COUNT) as usize }

    /// Rows fill in order, so only the last part can have room.
    pub fn full(part: &Part) -> bool {
        part[MAGIC.len() + (ROWS - 1) * ROW..][..KEY] != [0; KEY]
    }

    /// Whether this is a part that this firmware can read and add to.
    pub fn valid(part: &Part) -> bool {
        part[..MAGIC.len()] == MAGIC && part[MAGIC.len()..SPOKEN].chunks_exact(ROW).all(|bytes| {
            let marks = Row::of(bytes).marks;
            marks & !(FINISHED | IMPORTED | u32::MAX << DATED_BY) == 0 && marks >> DATED_BY < ORIGINS
        })
    }

    /// `me` has said all its books. Returns the part that changed, as
    /// [`Self::say`]. Without a table there is nothing to say.
    pub fn spoke(&mut self, me: usize) -> u32 {
        let Some(first) = self.parts.first_mut().filter(|_| self.used != 0) else { return 0; };
        let was = get32(first, SPOKEN);
        put32(first, SPOKEN, was | 1 << me);
        u32::from(was & 1 << me == 0)
    }

    /// Where a book's row is, or where it would go, and whether it is there.
    /// None: there is no room.
    #[inline(never)]
    fn find(&self, digest: &StatsDigest) -> Option<(usize, usize, bool)> {
        for (i, part) in self.parts.iter().enumerate() {
            if i == self.used { return Some((i, MAGIC.len(), false)); }
            for at in (MAGIC.len()..).step_by(ROW).take(ROWS) {
                let key = &part[at..][..KEY];
                let there = *key == digest[..KEY];
                if there || *key == [0; KEY] { return Some((i, at, there)); }
            }
        }
        None
    }

    /// Put in what `speaker`'s card says of one book. Returns the part that
    /// changed, one bit each, or None when the table has no room.
    #[inline(never)]
    pub fn say(&mut self, speaker: Speaker, digest: &StatsDigest, facts: &BookFacts) -> Option<u32> {
        // A card that lost a book's facts neither gives nor takes back.
        if book_finish(facts) == BookFinish::Unknown { return Some(0); }
        let ends = counts_finished(facts);
        let place = self.find(digest);
        // A book only opened, or only marked unread, needs no row.
        if !ends && facts.first_day == DAY_UNSET && !place.is_some_and(|(_, _, there)| there) { return Some(0); }
        let (i, at, _) = place?;
        if i == self.used {
            self.parts[i].fill(0);
            self.parts[i][..MAGIC.len()].copy_from_slice(&MAGIC);
            self.used += 1;
        }
        let bytes = &mut self.parts[i][at..][..ROW];
        let was = crc32(bytes);
        bytes[..KEY].copy_from_slice(&digest[..KEY]);
        let Row { started, mut finished, mut marks } = Row::of(bytes);
        let mine = 1 << speaker.me;
        let dated_by = marks >> DATED_BY;
        if facts.flags & CROSS_INK_FINISHED != 0 { marks |= IMPORTED; }
        if ends {
            let day = finish_day(facts);
            // The first finish dates the book. Its own origin can correct it.
            if marks & FINISHED & !mine == 0 || dated_by == speaker.me.into()
                || known(day) && !(known(finished) && finished <= day)
            {
                finished = day;
                marks = marks & !(u32::MAX << DATED_BY) | u32::from(speaker.me) << DATED_BY;
            }
            marks |= mine;
        } else if speaker.fresh || marks & mine != 0 {
            let gone = mine | speaker.before;
            marks &= !(gone & FINISHED);
            if marks & FINISHED == 0 { finished = DAY_UNSET; }
            // Until another origin that finished it says its own day.
            else if gone & 1 << dated_by != 0 { finished = DAY_UNDATED; }
        }
        put16(bytes, KEY, earlier(started, facts.first_day));
        put16(bytes, KEY + 2, finished);
        put32(bytes, KEY + 4, marks);
        Some(u32::from(crc32(bytes) != was) << i)
    }

    /// The origins whose finishes are all here, one bit each, and how many
    /// books they have finished that `me` has not. None of them when `me` has
    /// not said its own: some of theirs could be its own too.
    #[inline(never)]
    pub fn finished_elsewhere(&self, me: Option<usize>) -> (u32, i32) {
        let mine = me.map_or(0, |me| 1 << me);
        let spoken = self.parts[..self.used].first().map_or(0, |first| get32(first, SPOKEN));
        if spoken & mine != mine { return (0, 0); }
        let rows = self.parts[..self.used].iter().flat_map(|part| part[MAGIC.len()..SPOKEN].chunks_exact(ROW));
        (spoken, rows.filter(|row| { let marks = Row::of(row).marks; marks & spoken != 0 && marks & mine == 0 }).count() as i32)
    }

    /// Add to a card's own `facts` what other origins than `mine` say of the
    /// book, and take its row out of [`Self::rest`]. True: only they have it
    /// finished.
    #[inline(never)]
    pub fn join(&mut self, mine: u32, digest: &StatsDigest, facts: &mut BookFacts) -> bool {
        let Some((i, at, true)) = self.find(digest) else { return false; };
        let bytes = &mut self.parts[i][at..][..ROW];
        let row = Row::of(bytes);
        bytes[KEY..].fill(0);
        row.join(mine, facts)
    }

    /// The books no [`Self::join`] took, as facts, and whether each is finished.
    #[inline(never)]
    pub fn rest(&self, mine: u32, visit: &mut dyn FnMut(&BookFacts, bool)) {
        for bytes in self.parts[..self.used].iter().flat_map(|part| part[MAGIC.len()..SPOKEN].chunks_exact(ROW)) {
            let mut facts = BookFacts::default();
            let finished = Row::of(bytes).join(mine, &mut facts);
            visit(&facts, finished);
        }
    }
}

impl Row {
    fn join(&self, mine: u32, facts: &mut BookFacts) -> bool {
        facts.first_day = earlier(facts.first_day, self.started);
        if facts.flags & CROSS_INK_FINISHED != 0 { return false; }
        let own = counts_finished(facts);
        if self.marks & FINISHED & !mine == 0 {
            if !own && self.marks & IMPORTED != 0 { facts.flags |= CROSS_INK_FINISHED; }
            return false;
        }
        // Every Newt dates a book finished on several alike.
        if !own || known(self.finished) && !(known(finish_day(facts)) && finish_day(facts) <= self.finished) {
            facts.flags |= MANUAL_FINISHED;
            facts.manual_finish_day = self.finished;
            facts.end_day = DAY_UNSET;
        }
        !own
    }
}

#[cfg(test)]
#[path = "reading_stats_books_tests.rs"]
mod tests;
