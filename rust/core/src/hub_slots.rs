// SPDX-License-Identifier: MIT

//! Two-slot record files with a frozen outer envelope: what the Hub's
//! per-book and roster records share. A slot is whole sectors, streamed
//! through one sector buffer. Every version, this one and any later one,
//! keeps the magic at 0, a u32 version at 4, a u32 save sequence at 8 and
//! the SHA-256 of everything before it in the last 32 bytes. An intact
//! envelope of another version is Newer: its bytes belong to a later firmware.
//!
//! A write compares both slots with what was read before, so it never lands
//! on a record it has not judged.
use crate::durable::{Choice, choose_slot};
use crate::wire::{get32, put32};

#[path = "hub_slots/migrate.rs"]
pub(crate) mod migrate;

pub const SECTOR: usize = 512;
const SUM: usize = SECTOR - 32;
const VERSION: u32 = 1;

pub type Sector = [u8; SECTOR];
pub type Hash = [u8; 32];

/// Streaming SHA-256.
pub trait Digest: Default {
    fn update(&mut self, bytes: &[u8]);
    /// The hash of what came since the last, and start again. In place: a
    /// copy to give away would sit in the frame above the card's own calls.
    fn finish(&mut self) -> Hash;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Begin {
    Ready,
    /// Nothing there, or this store's own unfinished creation.
    Missing,
    /// A larger file, or not a file: never written.
    Kept,
    Failed,
}

/// One file of two slots and a barrier sector. Sectors count from the start
/// of the file. Until a failed sync is settled, only a write session begins.
pub trait SlotFile {
    /// Changes nothing. A missing file is Ready to write, and reads as zeros.
    fn begin(&mut self, write: bool) -> Begin;
    fn end(&mut self);
    fn read(&mut self, sector: usize, output: &mut Sector) -> bool;
    /// Make a file that is missing or smaller, from this sector of zeros. Only
    /// after it was judged; `write` does not.
    fn make(&mut self, zeros: &Sector) -> bool;
    /// Settles an earlier failed sync first. Undrained until `commit`.
    fn write(&mut self, sector: usize, bytes: &Sector) -> bool;
    /// Sync, and make the next read come from the card.
    fn commit(&mut self) -> bool;
    /// The card holds every byte written to it, by this owner or an earlier
    /// one. There is deliberately no optimistic default.
    fn durable(&self) -> bool;
    /// Whole sectors currently present in the opened file, when bounded.
    fn sectors(&self) -> usize {
        usize::MAX
    }
}

pub(crate) struct Session<'f, F: SlotFile + ?Sized>(pub(crate) &'f mut F);
impl<F: SlotFile + ?Sized> Drop for Session<'_, F> {
    fn drop(&mut self) {
        self.0.end();
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Layout {
    pub magic: [u8; 4],
    /// Per slot.
    pub sectors: usize,
    pub latest: u32,
}

/// A slot whose magic and checksum stand.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Intact {
    pub version: u32,
    pub newer: bool,
    pub sequence: u32,
    pub sum: Hash,
}

/// What both slots held when they were read. A write requires the same.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Seen {
    pub slots: [Option<Intact>; 2],
    pub chosen: Option<usize>,
    /// The chosen slot is another collection's: replace both.
    pub replace: bool,
}

/// The slot a save ended on and the checksum it computed there. A read that
/// chooses that slot with that checksum holds exactly those bytes: the
/// checksum covers the header and its sequence.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Wrote {
    slot: usize,
    sum: Hash,
}

/// How a write ended. `T` is the right to write again without reading.
#[derive(Debug, Eq, PartialEq)]
#[must_use]
pub enum Saved<T> {
    /// Durable and read back from the card.
    Saved(T),
    /// Nothing was written: the old record stands.
    NotSaved,
    /// The card no longer holds what was read: nothing was written.
    Changed,
    /// Either record may stand. Read again before using or writing one.
    Unconfirmed,
}

/// Stream one slot. `each` sees every sector before its checksum is known.
/// None: the card could not be read.
pub(crate) fn scan<F: SlotFile + ?Sized, D: Digest>(
    file: &mut F,
    layout: Layout,
    slot: usize,
    sector: &mut Sector,
    each: &mut dyn FnMut(usize, &Sector),
) -> Option<Option<Intact>> {
    let mut sha = D::default();
    let mut head = [0; 12];
    for i in 0..layout.sectors {
        if !file.read(slot * layout.sectors + i, sector) {
            return None;
        }
        if i == 0 {
            head.copy_from_slice(&sector[..12]);
            if head[..4] != layout.magic {
                return Some(None);
            }
        }
        sha.update(if i == layout.sectors - 1 { &sector[..SUM] } else { &sector[..] });
        each(i, sector);
    }
    let sum = sha.finish();
    Some((sum == sector[SUM..]).then(|| Intact {
        version: get32(&head, 4),
        newer: !(VERSION..=layout.latest).contains(&get32(&head, 4)),
        sequence: get32(&head, 8),
        sum,
    }))
}

// Compare one slot at a time so the write frame holds no second slot pair.
#[inline(never)]
pub(crate) fn scan_both<F: SlotFile + ?Sized, D: Digest>(
    file: &mut F,
    layout: Layout,
    sector: &mut Sector,
    expected: &[Option<Intact>; 2],
) -> Option<bool> {
    let mut same = true;
    for (slot, intact) in expected.iter().enumerate() {
        // A later read failure takes precedence over a mismatch.
        same &= &scan::<F, D>(file, layout, slot, sector, &mut |_, _| {})? == intact;
    }
    Some(same)
}

/// Choose the newest of the slots whose content is valid. A tie needs the
/// same bytes, which the same checksum proves.
pub(crate) fn choose(slots: &[Option<Intact>; 2], valid: [bool; 2]) -> Choice {
    let sequence = |i: usize| slots[i].filter(|_| valid[i]).map(|s| s.sequence);
    choose_slot([sequence(0), sequence(1)], || {
        slots[0].map(|s| s.sum) == slots[1].map(|s| s.sum)
    })
}

/// Where a write goes. The slot that is `kept` still stands until the other
/// one is verified, so the first write's sequence only has to pass that one.
#[derive(Clone, Copy)]
pub(crate) struct Target {
    pub slot: usize,
    pub sequence: u32,
    pub version: u32,
    /// Copy the written record over the other slot too.
    pub mirror: bool,
    /// Paint over the kept slot's bytes, not over zeros.
    pub base: bool,
}

/// An intact slot that a write is built from, and the checksum its bytes
/// must hash to as they are read.
#[derive(Clone, Copy)]
pub(crate) struct Source<'s> {
    pub(crate) slot: usize,
    pub(crate) sum: &'s Hash,
}

/// How a write that did not hold ended: it cannot say `Saved`.
pub type Unsaved = Saved<core::convert::Infallible>;

impl<T> Saved<T> {
    /// What was saved, or exactly why not. An unconfirmed write stays one.
    pub fn held(self) -> Result<T, Unsaved> {
        match self {
            Self::Saved(value) => Ok(value),
            Self::NotSaved => Err(Saved::NotSaved),
            Self::Changed => Err(Saved::Changed),
            Self::Unconfirmed => Err(Saved::Unconfirmed),
        }
    }

    pub fn map<U>(self, map: impl FnOnce(T) -> U) -> Saved<U> {
        match self {
            Self::Saved(value) => Saved::Saved(map(value)),
            Self::NotSaved => Saved::NotSaved,
            Self::Changed => Saved::Changed,
            Self::Unconfirmed => Saved::Unconfirmed,
        }
    }
}

impl Seen {
    pub const EMPTY: Self = Self { slots: [None; 2], chosen: None, replace: false };

    /// Whether this read chose what `wrote` names.
    pub(crate) fn chose(&self, wrote: Wrote) -> bool {
        self.chosen == Some(wrote.slot) && self.slots[wrote.slot].is_some_and(|intact| intact.sum == wrote.sum)
    }

    /// The slot that stands while the other is written.
    pub(crate) fn kept(&self) -> Option<(usize, &Intact)> {
        self.chosen.and_then(|i| Some((i, self.slots[i].as_ref()?)))
    }

    pub fn target(&self, mirror: bool) -> Target {
        self.kept().map_or(Target { slot: 0, sequence: 1, version: VERSION, mirror, base: false }, |(i, intact)| Target {
            slot: 1 - i,
            sequence: intact.sequence.wrapping_add(1),
            version: VERSION,
            mirror,
            base: false,
        })
    }
}

/// Fills one sector of a record from memory, over what `fill` hands it:
/// zeros, or a source slot's bytes, which it proves. A paint never sees the
/// card, so no write is built from card bytes that were not proven. Not
/// generic: each kind of write would otherwise take its own copy of the
/// write and its read-back.
pub(crate) type Paint<'p> = dyn FnMut(usize, &mut Sector) -> bool + 'p;

/// How a write that wrote nothing ended: an earlier write may still land.
pub(crate) fn unwritten<F: SlotFile + ?Sized, T>(file: &F) -> Saved<T> {
    if file.durable() { Saved::NotSaved } else { Saved::Unconfirmed }
}

/// Write one slot, or both, and read each back. `paint` fills a sector of
/// the record, header and checksum aside, over zeros or, for a `base`
/// target, over the kept slot's bytes. A mirror is the first slot's bytes,
/// painted over by nothing. Saved: what both slots now hold, and the one
/// that is chosen.
pub(crate) fn put<F: SlotFile + ?Sized, D: Digest>(
    file: &mut F,
    layout: Layout,
    seen: Seen,
    target: Target,
    sector: &mut Sector,
    paint: &mut Paint<'_>,
) -> Saved<(Seen, Wrote)> {
    // Mirror closure stays in `put` so `hub-desk-stack.py` sees `put::{{closure}}`.
    put_inner::<F, D>(file, (layout, None), seen, target, sector, paint, &mut |_, _| true)
}

/// Like `put`, for upgraded v2 formats that coexist with a legacy v1 layout:
/// refuses a swapped-in legacy-sized file or an unjudged intact v1 record when
/// `seen.slots == [None, None]`.
pub(crate) fn put_with_legacy<F: SlotFile + ?Sized, D: Digest>(
    file: &mut F,
    legacy: Layout,
    layout: Layout,
    seen: Seen,
    target: Target,
    sector: &mut Sector,
    paint: &mut Paint<'_>,
) -> Saved<(Seen, Wrote)> {
    put_inner::<F, D>(file, (layout, Some(legacy)), seen, target, sector, paint, &mut |_, _| true)
}

fn put_inner<F: SlotFile + ?Sized, D: Digest>(
    file: &mut F,
    (layout, legacy): (Layout, Option<Layout>),
    mut seen: Seen,
    target: Target,
    sector: &mut Sector,
    paint: &mut Paint<'_>,
    mirror: &mut Paint<'_>,
) -> Saved<(Seen, Wrote)> {
    let session = Session(file);
    let begun = session.0.begin(true) == Begin::Ready;
    if begun && legacy.is_some() && session.0.sectors() < 2 * layout.sectors + 1 {
        return Saved::Changed;
    }
    match begun.then(|| scan_both::<F, D>(session.0, layout, sector, &seen.slots)).flatten() {
        None => return unwritten(session.0),
        Some(false) => return Saved::Changed,
        Some(_) => {}
    }
    if let Some(v1) = legacy && seen.slots == [None, None] {
        let Some(same) = scan_both::<F, D>(session.0, v1, sector, &[None, None]) else {
            return unwritten(session.0);
        };
        if !same {
            return Saved::Changed;
        }
    }
    // Here, not under a write: that is the deepest path to the card.
    sector.fill(0);
    if !session.0.make(sector) {
        return Saved::Unconfirmed;
    }
    let base = seen.kept().filter(|_| target.base).map(|(slot, intact)| Source { slot, sum: &intact.sum });
    let Some(first) =
        write_slot::<F, D>(session.0, layout, target, base, sector, paint)
    else {
        return Saved::Unconfirmed;
    };
    seen.slots[target.slot] = Some(first);
    let mut wrote = Wrote { slot: target.slot, sum: first.sum };
    if target.mirror {
        let first = Source { slot: target.slot, sum: &first.sum };
        let copy = write_slot::<F, D>(
            session.0,
            layout,
            Target { slot: 1 - target.slot, sequence: target.sequence.wrapping_add(1), ..target },
            Some(first),
            sector,
            mirror,
        );
        let Some(copy) = copy else {
            return Saved::Unconfirmed;
        };
        seen.slots[1 - target.slot] = Some(copy);
        wrote = Wrote { slot: 1 - target.slot, sum: copy.sum };
    }
    seen.chosen = Some(wrote.slot);
    seen.replace = false;
    Saved::Saved((seen, wrote))
}

pub(crate) fn write_slot<F: SlotFile + ?Sized, D: Digest>(
    file: &mut F,
    layout: Layout,
    target: Target,
    source: Option<Source<'_>>,
    sector: &mut Sector,
    paint: &mut Paint<'_>,
) -> Option<Intact> {
    // One retry, as commit_bytes: the card may take the second.
    for _ in 0..2 {
        let Some(sum) = fill::<F, D>(file, layout, target, source, sector, paint) else { continue };
        let wrote = Intact { version: target.version, newer: false, sequence: target.sequence, sum };
        // An equal checksum over the read-back bytes is equal bytes.
        if file.commit() && scan::<F, D>(file, layout, target.slot, sector, &mut |_, _| {}) == Some(Some(wrote)) {
            return Some(wrote);
        }
    }
    None
}

/// Paint and write every sector of `slot`, over zeros or over `source` as it
/// is read: the one place a write takes bytes from the card. They must hash
/// to the source's confirmed checksum before the last sector, which holds
/// this slot's own, is written. Out of line, so that its two digests are not
/// in the frame the read-back runs under.
#[inline(never)]
fn fill<F: SlotFile + ?Sized, D: Digest>(
    file: &mut F,
    layout: Layout,
    target: Target,
    source: Option<Source<'_>>,
    sector: &mut Sector,
    paint: &mut Paint<'_>,
) -> Option<Hash> {
    let (mut sha, mut read) = (D::default(), D::default());
    for i in 0..layout.sectors {
        let last = i + 1 == layout.sectors;
        let held = if last { SUM } else { SECTOR };
        match source {
            None => sector.fill(0),
            Some(from) if !file.read(from.slot * layout.sectors + i, sector) => return None,
            Some(_) => read.update(&sector[..held]),
        }
        if last && source.is_some_and(|from| read.finish() != *from.sum) {
            return None;
        }
        if !paint(i, sector) {
            return None;
        }
        if i == 0 {
            sector[..4].copy_from_slice(&layout.magic);
            put32(sector, 4, target.version);
            put32(sector, 8, target.sequence);
        }
        sha.update(&sector[..held]);
        if last {
            let sum = sha.finish();
            sector[SUM..].copy_from_slice(&sum);
        }
        if !file.write(target.slot * layout.sectors + i, sector) {
            return None;
        }
    }
    Some(*sector[SUM..].first_chunk()?)
}

/// Copy the part of a field at `at` that falls in sector `index`.
pub(crate) fn overlay(sector: &mut Sector, index: usize, at: usize, bytes: &[u8]) {
    let start = index * SECTOR;
    let from = at.max(start);
    let to = (at + bytes.len()).min(start + SECTOR);
    if from < to {
        sector[from - start..to - start].copy_from_slice(&bytes[from - at..to - at]);
    }
}

pub(crate) fn zero(bytes: &[u8]) -> bool {
    bytes.iter().all(|&byte| byte == 0)
}

/// A length and its bytes, with zeros after them.
pub(crate) fn sized(bytes: &[u8]) -> Option<&[u8]> {
    let (length, rest) = bytes.split_first_chunk()?;
    let (bytes, spare) = rest.split_at_checked(usize::from(u16::from_le_bytes(*length)))?;
    zero(spare).then_some(bytes)
}
