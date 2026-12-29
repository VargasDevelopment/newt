// SPDX-License-Identifier: MIT
//! `NWB1`: the books of every Newt, one shared table beside `NWS2`, which
//! carries its digest. While neither the digest nor this card's ledger
//! changes, a Sync reads no part of it. It is optional: without it, or when
//! the Hub has one that cannot be used, the months go on and the card keeps
//! the copy it has.
use super::{Absence, Link, Native, Outcome, P256Port, Pass, TryCryptoRng, get32, put32};
use crate::{Directory, hub_one_book::live::PROOF, hub_stats::{books as copy, months, pack}};
use newt_core::{hub_roster_state, reading_stats::{books::{Books, MAGIC, PARTS, Part, Speaker}, peer}, reading_stats_sync::Origin};

/// After the last row of `NWS2`. Older firmware keeps it as it was.
const TAG: usize = 508;

const _: () = assert!(PROOF + size_of::<[Part; PARTS]>() <= hub_roster_state::PART);

/// The roster is saved by now. Only a proof still goes into its buffer, and
/// keeps to the start, so the rest holds the table through the whole pass.
fn parts(roster: &mut hub_roster_state::Part) -> &mut [Part] {
    &mut roster[PROOF..].as_chunks_mut().0[..PARTS]
}

impl<L: Link, N: Native + Directory, P: P256Port, R: TryCryptoRng> Pass<'_, '_, '_, '_, L, N, P, R> {
    /// Before the months, so that `fresh` is still true on the first Sync.
    /// `stamp` changes with every save of the ledger, and so with the facts
    /// of any book.
    #[inline(never)]
    pub(super) fn publish_books(&mut self, stamp: u32) -> Result<(), Outcome<L::Failure>> {
        let tag = get32(&self.work.summary, TAG);
        let page = &mut *self.room.roster.sector;
        let held = months::read_page(self.card.native, self.card.facts, &months::FILE, 0, page)
            .and_then(|_| peer::books(page, &self.head.collection, self.origin)).unwrap_or_default();
        self.work.books = held;
        let me = self.place.me.filter(|_| self.work.ledger.is_some());
        self.work.used = held[3] as usize;
        let mut live = held[0] != tag || !parts(self.room.roster.part).get_mut(..held[3] as usize)
            .is_some_and(|parts| copy::read(self.card.native, self.card.facts, tag, parts));
        let mut said = true;
        loop {
            if live && !self.fetch_books(tag)? { return Ok(self.keep_books()); }
            let mut changed = 0;
            if let Some(me) = me && (live || held[1] != stamp) {
                (said, changed) = self.say_books(me);
            }
            if changed != 0 && !live {
                // The copy has no versions to write over.
                live = true;
                continue;
            }
            for part in (0..self.work.used).filter(|part| changed & 1 << part != 0) {
                let id = self.books_id(part)?;
                *self.room.turn.bucket = parts(self.room.roster.part)[part];
                let base = self.work.versions[part].take();
                match self.send(&id, base.as_ref()) {
                    Ok(()) => {}
                    Err(error) if Self::optional_refused(&error) => return Ok(self.keep_books()),
                    Err(error) => return Err(error),
                }
            }
            break;
        }
        self.work.whole &= said;
        self.work.fetched = live;
        let digest = self.table().digest();
        put32(&mut self.work.summary, TAG, digest);
        self.work.books = [digest, if said && me.is_some() { stamp } else { 0 },
            self.place.me.map_or(0, |me| 1 << me), self.work.used as u32];
        Ok(())
    }

    /// The Hub's table is of no use now. The card's copy stays, and the next
    /// Sync tries again.
    fn keep_books(&mut self) {
        self.work.used = 0;
        self.work.whole = false;
    }

    fn table(&mut self) -> Books<'_> {
        Books { parts: parts(self.room.roster.part), used: self.work.used }
    }

    fn books_id(&self, part: usize) -> Result<[u8; 16], Outcome<L::Failure>> {
        self.id(&[b"newt-stats-books-1", &self.head.collection, &[part as u8]])
    }

    /// False: the Hub has a table this Newt must neither use nor replace.
    #[inline(never)]
    fn fetch_books(&mut self, tag: u32) -> Result<bool, Outcome<L::Failure>> {
        self.work.used = 0;
        self.work.versions = Default::default();
        for part in 0..PARTS {
            let id = self.books_id(part)?;
            match self.fetch(&id, Absence::ReadOnly) {
                // The shared record vouches for the first part.
                Ok(None) => return Ok(part != 0 || tag == 0),
                Ok(version) => self.work.versions[part] = version,
                Err(error) if Self::optional_refused(&error) => return Ok(false),
                Err(error) => return Err(error),
            }
            let bytes = &*self.room.turn.bucket;
            if bytes[..MAGIC.len()] != MAGIC { return Ok(false); }
            parts(self.room.roster.part)[part] = *bytes;
            self.work.used = part + 1;
            if !Books::full(bytes) { break; }
        }
        Ok(true)
    }

    /// Whether the card could say all it has and the table had room for it,
    /// and the parts that changed, one bit each.
    #[inline(never)]
    fn say_books(&mut self, me: usize) -> (bool, u32) {
        let work = &mut *self.work;
        let mut speaker = Speaker { me: me as u8, before: 0, fresh: work.row(me).is_none() };
        // A card keeps the pack of each origin it had, also of one without
        // any reading, which no overlap would show.
        for index in (0..super::ORIGINS).filter(|index| *index != me) {
            let Some(origin) = work.origin(index).first_chunk().copied().and_then(Origin::new) else { break; };
            speaker.before |= u32::from(pack::exists(self.card.native, origin) == Some(true)) << index;
        }
        let Some(ledger) = &work.ledger else { return (false, 0); };
        let (mut room, mut changed) = (true, 0);
        let mut table = Books { parts: parts(self.room.roster.part), used: work.used };
        let whole = copy::each(self.card.native, self.card.facts, ledger, &mut |digest, facts| {
            match table.say(speaker, digest, facts) {
                Some(part) => changed |= part,
                None => room = false,
            }
        });
        work.used = table.used;
        (whole && room, changed)
    }

    /// Bring the card's copy up to the table, before the page that names it.
    #[inline(never)]
    pub(super) fn store_books(&mut self) -> Result<(), Outcome<L::Failure>> {
        if !core::mem::take(&mut self.work.fetched) { return Ok(()); }
        for part in 0..self.work.used {
            *self.room.turn.bucket = parts(self.room.roster.part)[part];
            self.store(&copy::FILE, part as u8, self.work.books[0])?;
        }
        Ok(())
    }

    /// Books finished on other Newts and not here, each once. None: the table
    /// does not have all that `NWS2` counts.
    pub(super) fn finished_elsewhere(&mut self) -> Option<i32> {
        let me = self.place.me;
        let work = &*self.work;
        let count = |index| work.row(index).map(|row| i32::from(row.finished) + i32::from(row.before_finished));
        Books { parts: parts(self.room.roster.part), used: work.used }.finished_elsewhere(me, &count)
    }
}
