// SPDX-License-Identifier: MIT
//! The card's copy of the books started and finished on every Newt, beside
//! the months and as disposable. The first page of the months names it: its
//! origin, collection and signature, so neither is used beside another.
use super::{Directory, FIRMWARE_STATS, Mounted, Native, ReadingStateRouter, StateFacts, StatsLoad, StatsStore,
    months::{self, Pages, local_origin, read_page}};
use newt_core::{
    reading_stats::{BookFacts, StatsDigest, StatsLedger, books::{Books, MAGIC, PARTS, Part}, peer},
    wire::{get32, put32},
};

pub const FILE: Pages = Pages { name: "newt-hub.nht", pages: PARTS + 1 };
/// Names the copy that the card had when it last began to change the Hub's
/// table. While that is still the copy, the change may have gone through.
pub(crate) const BEGUN: u8 = PARTS as u8;

/// Every part of the table of `tag`, or None: some page is damaged or from
/// another copy. Returns how many.
#[inline(never)]
pub(crate) fn read<N: Native>(native: &mut N, facts: &mut StateFacts, tag: u32, parts: &mut [Part]) -> Option<usize> {
    let used = Books::count(tag);
    for (part, page) in parts.get_mut(..used)?.iter_mut().zip(0..) {
        read_page(native, facts, &FILE, page, part)?;
        put32(part, 0, get32(&MAGIC, 0));
    }
    let books = Books { parts, used };
    (books.digest() == tag && books.valid()).then_some(used)
}

/// Read the copy into `out`. Returns how many parts it has, and the bit of
/// this card's own origin.
#[inline(never)]
pub fn load<N: Native>(
    native: &mut N, facts: &mut StateFacts, collection: &[u8; 32], out: &mut [u8],
) -> Option<(usize, u32)> {
    let Some(ref origin) = local_origin(native, facts, out) else { return None; };
    let parts = out.as_chunks_mut().0;
    let first = parts.first_mut()?;
    read_page(native, facts, &months::FILE, 0, first)?;
    let [tag, _, mine] = peer::books(first, collection, origin)?;
    Some((read(native, facts, tag, parts)?, mine))
}

#[inline(never)]
fn load_book<N: Native>(
    native: &mut N, facts: &mut StateFacts, stem: &str, digest: &mut StatsDigest, book: &mut BookFacts,
) -> StatsLoad {
    let mut mounted = Mounted;
    let mut router = ReadingStateRouter::new(Mounted, facts, &mut mounted, native);
    StatsStore::new(&mut router).load_named_book(stem, digest, book)
}

/// Visit the facts of every book on the card, the leased one first and from
/// the ledger. False: some could not be read.
#[inline(never)]
pub(crate) fn each<N: Native + Directory>(
    native: &mut N, facts: &mut StateFacts, ledger: &StatsLedger, visit: &mut dyn FnMut(&StatsDigest, &BookFacts),
) -> bool {
    if ledger.leased() { visit(ledger.lease_digest(), ledger.lease_facts()); }
    let Ok(mut dir) = native.open_dir(FIRMWARE_STATS) else { return false; };
    let mut whole = true;
    loop {
        let mut name = [0; 19];
        match native.read_dir(&mut dir, &mut name) {
            Ok(None) => break,
            Ok(Some(19)) if name.starts_with(b"sb") && name.ends_with(b".nrs") => {}
            Ok(_) => continue,
            Err(_) => { whole = false; break; }
        }
        let Ok(stem) = core::str::from_utf8(&name[..15]) else { whole = false; continue; };
        let (mut digest, mut book) = ([0; 32], BookFacts::default());
        match load_book(native, facts, stem, &mut digest, &mut book) {
            StatsLoad::Loaded => if !ledger.leases(&digest) { visit(&digest, &book); },
            _ => whole = false,
        }
    }
    native.close_dir(dir).is_ok() && whole
}
