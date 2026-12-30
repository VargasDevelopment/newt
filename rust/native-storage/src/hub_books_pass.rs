// SPDX-License-Identifier: MIT
//! `NWB1`: the books of every Newt, one shared table beside `NWS2`, which
//! carries its digest. While neither the digest nor this card's ledger
//! changes, a Sync reads no part of it. It is optional: without it, or when
//! the Hub has one that cannot be used, the months go on and the card keeps
//! the copy it has.
use super::{Absence, Link, Native, Outcome, P256Port, Pass, TryCryptoRng, get32, put32};
use crate::{Directory, hub_one_book::live::PROOF, hub_stats::{books as copy, months, pack}};
use newt_core::{hub_roster_state, reading_stats::{DAY_UNKNOWN, counts_finished, books::{Books, PARTS, Part, Speaker}, peer}, reading_stats_sync::Origin};

/// After the last row of `NWS2`. Older firmware keeps it as it was.
const TAG: usize = 508;

const PARTS_END: usize = PROOF + size_of::<[Part; PARTS]>();
const _: () = assert!(PARTS_END <= hub_roster_state::PART);

/// The roster is saved by now. Only a proof still goes into its buffer, and
/// keeps to the start, so the rest holds the table through the whole pass.
fn parts(roster: &mut hub_roster_state::Part) -> &mut [Part] {
    roster[PROOF..PARTS_END].as_chunks_mut().0
}

impl<L: Link, N: Native + Directory, P: P256Port, R: TryCryptoRng> Pass<'_, '_, '_, '_, L, N, P, R> {
    /// Before the months, whose record carries the digest. `stamp` changes
    /// with every save of the ledger, and so with the facts of any book.
    #[inline(never)]
    pub(super) fn publish_books(&mut self, stamp: u32) -> Result<(), Outcome<L::Failure>> {
        let tag = get32(&self.work.summary, TAG);
        let page = &mut *self.room.roster.sector;
        let held = months::read_page(self.card.native, self.card.facts, &months::FILE, 0, page)
            .and_then(|_| peer::books(page, &self.head.collection, &self.origin)).unwrap_or_default();
        self.work.books = held;
        let me = self.place.me.filter(|_| self.work.ledger.is_some());
        // After a cut, the Hub can have a finish that this card has taken back
        // since. Only this page says that there was none.
        let mut live = held[0] != tag
            || months::read_page(self.card.native, self.card.facts, &copy::FILE, copy::BEGUN, page) != Some(!tag)
            || !self.read_copy();
        let mut said = true;
        // The card's copy, the books, that they are there, and one race. A Hub
        // that never shows what it took must not hold up the months.
        let mut looks = 4;
        loop {
            if looks == 0 || live && !self.fetch_books(tag)? { return Ok(self.keep_books()); }
            looks -= 1;
            let mut changed = 0;
            if let Some(me) = me && (live || held[1] != stamp) { (said, changed) = self.say_books(me); }
            if changed == 0 { break; }
            // The copy has no versions to write over.
            if !core::mem::replace(&mut live, true) { continue; }
            if self.store(&copy::FILE, copy::BEGUN, tag).is_err() { return Ok(self.keep_books()); }
            for part in 0..self.work.used.min(PARTS) {
                if changed & 1 << part == 0 { continue; }
                let id = self.books_id(part).ok_or(Outcome::Keyless)?;
                *self.room.turn.bucket = parts(self.room.roster.part)[part];
                let base = self.work.versions[part].take();
                match self.send(&id, base.as_ref()) {
                    Ok(()) => {}
                    Err(error) if Self::optional_refused(&error) => return Ok(self.keep_books()),
                    Err(error) => return Err(error),
                }
            }
            // An origin that says its books for the first time looks again,
            // and only then says that all of them are there.
            if me.is_some_and(|me| self.table().spoken() & 1 << me != 0) { break; }
        }
        self.work.whole &= said;
        self.work.fetched = live;
        let digest = self.table().digest();
        put32(&mut self.work.summary, TAG, digest);
        let said = said && me.is_some();
        self.work.books = [digest, if said { stamp } else { 0 }, self.place.me.map_or(0, |me| 1 << me)];
        Ok(())
    }

    /// The Hub's table is of no use now. The card's copy stays, and the next
    /// Sync tries again.
    #[inline(never)]
    fn keep_books(&mut self) {
        self.work.whole = false;
        self.read_copy();
    }

    /// The table of the shared record, from the card. False: it is not there.
    /// An older one would hide finishes that the record's rows count.
    #[inline(never)]
    fn read_copy(&mut self) -> bool {
        let used = copy::read(self.card.native, self.card.facts, get32(&self.work.summary, TAG), parts(self.room.roster.part));
        self.work.used = used.unwrap_or(0);
        used.is_some()
    }

    fn table(&mut self) -> Books<'_> {
        Books { parts: parts(self.room.roster.part), used: self.work.used }
    }

    #[inline(never)]
    fn books_id(&self, part: usize) -> Option<[u8; 16]> {
        self.id(&[b"newt-stats-books-1", &self.head.collection, &[part as u8]])
    }

    /// False: the Hub has a table this Newt must neither use nor replace.
    #[inline(never)]
    fn fetch_books(&mut self, tag: u32) -> Result<bool, Outcome<L::Failure>> {
        self.work.used = 0;
        for part in 0..PARTS {
            let id = self.books_id(part).ok_or(Outcome::Keyless)?;
            match self.fetch(&id, Absence::ReadOnly) {
                Ok(version) => self.work.versions[part] = version,
                Err(error) if Self::optional_refused(&error) => return Ok(false),
                Err(error) => return Err(error),
            }
            if self.work.versions[part].is_none() { break; }
            parts(self.room.roster.part)[part] = *self.room.turn.bucket;
            self.work.used = part + 1;
            if !self.table().full(part) { break; }
        }
        // The shared record vouches for so many parts, and none ever goes.
        Ok(self.work.used >= Books::count(tag) && self.table().valid())
    }

    /// Whether the card could say all it has and the table had room for it,
    /// and the parts that changed, one bit each.
    #[inline(never)]
    fn say_books(&mut self, me: usize) -> (bool, u32) {
        let mut speaker = Speaker { me: me as u8, before: 0, fresh: self.table().spoken() & 1 << me == 0 };
        let work = &mut *self.work;
        // A card keeps the pack of each origin it had, also of one without
        // any reading, which no overlap would show.
        for index in 0..if speaker.fresh { super::ORIGINS } else { 0 } {
            let Some(origin) = work.origin(index).first_chunk().copied().and_then(Origin::new) else { break; };
            let Some(had) = pack::exists(self.card.native, origin) else { return (false, 0); };
            speaker.before |= u32::from(had) << index;
        }
        let Some(ledger) = &work.ledger else { return (false, 0); };
        let (mut room, mut changed, mut finished) = (true, 0, 0);
        let mut table = Books { parts: parts(self.room.roster.part), used: work.used };
        let whole = copy::each(self.card.native, self.card.facts, ledger, &mut |digest, facts| {
            // A damaged record that was made new does not know its finish.
            finished += u32::from(facts.end_day != DAY_UNKNOWN && counts_finished(facts));
            match table.say(speaker, digest, facts) {
                Some(part) => changed |= part,
                None => room = false,
            }
        });
        let said = whole && room;
        // A finish whose book is lost is only in the ledger's count. That one
        // then goes on to speak, also for the origins whose marks went. An
        // origin that had said them all stays with its rows: it misses that
        // one finish, but its count would add again all that others share.
        let all = said && finished >= ledger.books_finished().into();
        let mut spoken = table.spoken();
        if !all { spoken &= !speaker.before; } else if changed == 0 { spoken |= 1 << me; }
        changed |= table.set_spoken(spoken);
        work.used = table.used;
        (said, changed)
    }

    /// Bring the card's copy up to the table, before the page that names it.
    /// Without room for one, everything else still goes on.
    #[inline(never)]
    pub(super) fn store_books(&mut self) {
        if !core::mem::take(&mut self.work.fetched) { return; }
        let tag = self.work.books[0];
        let used = self.work.used.min(PARTS);
        let stored = (0..used).all(|part| {
            *self.room.turn.bucket = parts(self.room.roster.part)[part];
            self.store(&copy::FILE, part as u8, tag).is_ok()
        }) && self.store(&copy::FILE, copy::BEGUN, !tag).is_ok();
        if !stored {
            self.work.books = [0; 3];
            self.work.whole = false;
        }
    }

    /// Books finished on other Newts and not here, each once, from the
    /// origins that said them all. The rest only have the counts in `NWS2`.
    pub(super) fn finished_elsewhere(&mut self) -> i32 {
        let me = self.place.me;
        let (spoken, finished) = self.table().finished_elsewhere(me);
        self.work.spoken = spoken;
        finished
    }
}
