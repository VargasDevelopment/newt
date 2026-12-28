// SPDX-License-Identifier: MIT
//! The card's lineage (`Newt/Stats/newt-stats-sy.nrs`): the origin new reading
//! belongs to, the device that started it, and the fence packs that origin
//! and its hand-offs read. It lives in `Newt/Stats/` so a card
//! copy carries it with the history it describes. Older firmware never lists
//! the `sy` names, and `sb` stays NWTB v1, so a downgrade leaves Stats live.
//!
//! Two-slot Stats record, 228 bytes:
//! - 0..12: magic `NWTY`, version 1, generation;
//! - 12..28: creator;
//! - 28..52: fence (origin, entry count, checksum); its origin is the card's;
//! - 52..76: legacy, the fence of the card's first origin;
//! - 76: hand-off count, then 3 zero bytes;
//! - 80..224: up to [`HANDOFFS`] hand-off fences, oldest first, unused ones zero;
//! - 224..228: FNV-1a.
use super::fence::PackRef;
use super::{Creator, Origin};
use crate::reading_stats_store::{
    Namespace, StatsBackend, StatsEffects, StatsLoad, StatsSave, StatsStore, load_in,
    namespace_from_book_bytes, save_in,
};
use crate::wire::{get32, put32};

pub const NAMESPACE: &str = "newt_stats_sy";
const MAGIC: u32 = u32::from_le_bytes(*b"NWTY");
const VERSION: u32 = 1;
pub const BYTES: usize = 228;
/// Acknowledgement in one collection does not retire a hand-off. A further
/// fork drops the oldest once full. A collection that never saw that origin
/// can then under-count it, never double it.
pub const HANDOFFS: usize = 6;
const CREATOR: usize = 12;
const FENCE: usize = 28;
const LEGACY: usize = 52;
const COUNT: usize = 76;
const PENDING: usize = 80;
const REF_BYTES: usize = 24;

/// What mounting a card's lineage needs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mount {
    /// This device started the card's origin.
    Keep,
    /// Before any new reading folds: write a fence pack of the card as it is
    /// now under a temporary name, save [`Lineage::start`] (or
    /// [`Lineage::replace`] when the card read nothing above its fence), then
    /// rename the pack into place. Mount first finishes a rename that power
    /// loss interrupted (the lineage pins a missing pack whose temporary file
    /// exists; the reader checks the pin) and deletes any other temporary
    /// pack. A torn seed then never leaves a final-name pack without the
    /// lineage that pins it.
    Start,
    /// Final-name `sy` packs but no lineage: the lineage was lost after the
    /// card may have published, and seeding again would count that history
    /// twice. Sync stays off for this card; local Stats keep working.
    Blocked,
}

/// Runs at Stats seed on a sync-enabled device, before any new reading
/// folds; a later seed would hide that reading inside the fence. `packs`
/// says whether the card holds any final-name `sy` pack. A card with no
/// lineage, or one another device started (a clone, a moved card, or this
/// device re-enrolled), starts a new origin: two devices continuing one
/// origin from different cards would publish over each other, and cell-wise
/// max would drop one side.
pub fn mount(card: Option<&Lineage>, creator: &Creator, packs: bool) -> Mount {
    match card {
        Some(lineage) if lineage.creator == *creator => Mount::Keep,
        None if packs => Mount::Blocked,
        _ => Mount::Start,
    }
}

/// A previous origin's reading on this card: `to - from`, published under
/// `from`'s origin.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Handoff {
    pub from: PackRef,
    pub to: PackRef,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Lineage {
    creator: Creator,
    fence: PackRef,
    legacy: PackRef,
    /// Oldest first, packed to the front.
    pending: [Option<PackRef>; HANDOFFS],
}

impl Lineage {
    /// The lineage of a new origin whose fence is `fence`, a pack of the card
    /// as it is now. A card without lineage makes that pack its legacy too. A
    /// card with one keeps its legacy and queues its current origin's reading
    /// here as a hand-off. None when `fence`'s origin is already in use.
    pub fn start(card: Option<&Lineage>, creator: Creator, fence: PackRef) -> Option<Self> {
        let mut out = None;
        if Self::start_into(card, creator, fence, &mut out) { out } else { None }
    }

    /// In-place [`Lineage::start`] so callers using lent storage hold no copy on stack.
    #[inline(never)]
    pub fn start_into(card: Option<&Lineage>, creator: Creator, fence: PackRef, out: &mut Option<Self>) -> bool {
        let legacy = match card {
            None => fence,
            Some(previous) => {
                if previous.packs().any(|pack| pack.origin() == fence.origin()) {
                    *out = None;
                    return false;
                }
                previous.legacy
            }
        };
        *out = Some(Self { creator, fence, legacy, pending: [None; HANDOFFS] });
        if let (Some(previous), Some(target)) = (card, out.as_mut()) {
            let queued = previous.pending.iter().flatten().chain(core::iter::once(&previous.fence));
            let skip = queued.clone().count().saturating_sub(HANDOFFS);
            for (slot, pack) in target.pending.iter_mut().zip(queued.skip(skip)) {
                *slot = Some(*pack);
            }
        }
        true
    }

    /// [`Lineage::start`] for a card that read nothing above its fence: the
    /// current origin holds no reading here, so the new origin takes its place
    /// instead of queuing an empty hand-off. Moving a card between devices
    /// then never evicts an older hand-off. None when `fence`'s origin is
    /// already in use.
    pub fn replace(&self, creator: Creator, fence: PackRef) -> Option<Self> {
        let mut out = None;
        if self.replace_into(creator, fence, &mut out) { out } else { None }
    }

    /// In-place [`Lineage::replace`] so callers using lent storage hold no copy on stack.
    #[inline(never)]
    pub fn replace_into(&self, creator: Creator, fence: PackRef, out: &mut Option<Self>) -> bool {
        if self.packs().any(|pack| pack.origin() == fence.origin()) {
            *out = None;
            return false;
        }
        *out = Some(Self { creator, fence, ..*self });
        true
    }

    pub fn origin(&self) -> Origin {
        self.fence.origin()
    }
    pub fn creator(&self) -> &Creator {
        &self.creator
    }
    pub fn fence(&self) -> &PackRef {
        &self.fence
    }
    pub fn legacy(&self) -> &PackRef {
        &self.legacy
    }

    /// Retained hand-offs, oldest first. Each previous origin's reading
    /// ends where the next fence begins.
    pub fn handoffs(&self) -> impl Iterator<Item = Handoff> + '_ {
        let fences = self.pending.iter().flatten();
        let next = fences.clone().skip(1).chain(core::iter::once(&self.fence));
        fences.zip(next).map(|(from, to)| Handoff { from: *from, to: *to })
    }

    /// Every pack whose values this lineage trusts. Keep unpinned files too:
    /// their names identify evicted origins on a clone. Legacy may appear
    /// twice (it is also the first fence).
    pub fn packs(&self) -> impl Iterator<Item = &PackRef> + '_ {
        [&self.fence, &self.legacy].into_iter().chain(self.pending.iter().flatten())
    }

    fn encode_into(&self, bytes: &mut [u8; BYTES]) {
        bytes.fill(0);
        put32(bytes, 0, MAGIC);
        put32(bytes, 4, VERSION);
        bytes[CREATOR..FENCE].copy_from_slice(self.creator.bytes());
        put_ref(&mut bytes[FENCE..LEGACY], &self.fence);
        put_ref(&mut bytes[LEGACY..COUNT], &self.legacy);
        let pending = self.pending.iter().flatten();
        bytes[COUNT] = pending.clone().count() as u8;
        for (at, pack) in pending.enumerate() {
            let start = PENDING + at * REF_BYTES;
            put_ref(&mut bytes[start..start + REF_BYTES], pack);
        }
    }

    /// The slot reader already checked size, magic, version and FNV.
    /// Decode directly into `out` so callers keep no duplicate `Lineage` on stack.
    #[inline(never)]
    fn decode_into(bytes: &[u8], out: &mut Option<Self>) -> bool {
        *out = None;
        if !valid(bytes) {
            return false;
        }
        let Some(creator) = bytes[CREATOR..FENCE].try_into().ok().and_then(Creator::new) else {
            return false;
        };
        let Some(fence) = get_ref(&bytes[FENCE..LEGACY]) else {
            return false;
        };
        let Some(legacy) = get_ref(&bytes[LEGACY..COUNT]) else {
            return false;
        };
        let count = usize::from(bytes[COUNT]);
        *out = Some(Self { creator, fence, legacy, pending: [None; HANDOFFS] });
        if let Some(target) = out.as_mut() {
            for (at, slot) in target.pending[..count].iter_mut().enumerate() {
                let raw = &bytes[PENDING + at * REF_BYTES..PENDING + (at + 1) * REF_BYTES];
                let Some(pack) = get_ref(raw) else {
                    *out = None;
                    return false;
                };
                *slot = Some(pack);
            }
        }
        true
    }
}

fn put_ref(bytes: &mut [u8], pack: &PackRef) {
    bytes[..16].copy_from_slice(pack.origin().bytes());
    put32(bytes, 16, pack.count());
    put32(bytes, 20, pack.checksum());
}

fn get_ref(bytes: &[u8]) -> Option<PackRef> {
    let origin = Origin::new(bytes[..16].try_into().ok()?)?;
    Some(PackRef::from_parts(origin, get32(bytes, 16), get32(bytes, 20)))
}

const HEX: &[u8; 16] = b"0123456789abcdef";

/// The fence pack's file stem on the card: `sy` and the origin's first 13 hex
/// digits, like the other per-key Stats names. A pack is raw bytes, not an
/// NRS record, so its file is `Newt/Stats/<stem>.bin`. The hex loop mirrors
/// reading_stats_store's private digest naming.
pub fn pack_namespace(origin: &Origin) -> Namespace {
    let mut name = [0; 16];
    name[..2].copy_from_slice(b"sy");
    for i in 0..13 {
        let byte = origin.bytes()[i / 2];
        name[i + 2] = HEX[usize::from(if i % 2 == 0 { byte >> 4 } else { byte & 15 })];
    }
    namespace_from_book_bytes(name)
}

// Validate directly on wire bytes so `load_slots`/`save_slots` never put a `Lineage` on stack.
#[inline(never)]
fn valid(bytes: &[u8]) -> bool {
    if bytes.len() < BYTES {
        return false;
    }
    let non_zero = |slice: &[u8]| slice.iter().any(|&b| b != 0);
    if !non_zero(&bytes[CREATOR..FENCE])
        || !non_zero(&bytes[FENCE..FENCE + 16])
        || !non_zero(&bytes[LEGACY..LEGACY + 16])
    {
        return false;
    }
    let count = usize::from(bytes[COUNT]);
    if count > HANDOFFS || bytes[COUNT + 1..PENDING].iter().any(|&b| b != 0) {
        return false;
    }
    for at in 0..HANDOFFS {
        let raw = &bytes[PENDING + at * REF_BYTES..PENDING + (at + 1) * REF_BYTES];
        if at < count {
            if !non_zero(&raw[..16]) {
                return false;
            }
        } else if raw.iter().any(|&b| b != 0) {
            return false;
        }
    }
    // Every origin appears once: a repeated one would publish the same
    // reading twice. Legacy is the first origin's fence, so it may only
    // open the chain, as exactly that pack; anywhere else its reading
    // would count as legacy and as native.
    let chain_ref = |at: usize| -> &[u8] {
        if at < count {
            &bytes[PENDING + at * REF_BYTES..PENDING + (at + 1) * REF_BYTES]
        } else {
            &bytes[FENCE..LEGACY]
        }
    };
    let (mut distinct, mut legacy_first) = (true, true);
    let legacy = &bytes[LEGACY..COUNT];
    for at in 0..=count {
        let pack = chain_ref(at);
        if pack[..16] == legacy[..16] && (at != 0 || pack != legacy) {
            legacy_first = false;
        }
        for other in (at + 1)..=count {
            if chain_ref(other)[..16] == pack[..16] {
                distinct = false;
            }
        }
    }
    (distinct && legacy_first).then_some(()).is_some()
}

/// The firmware's reading-state router must send [`NAMESPACE`] to the card
/// (reading_state_namespace::stats_namespace) before these run; elsewhere the
/// lineage would part from the card it describes.
impl<B: StatsBackend> StatsStore<'_, B> {
    /// Only an absent lineage may seed a new one. A damaged, newer or
    /// unreadable lineage blocks sync instead: reseeding would fence history
    /// an origin already published as new legacy and count it twice. Local
    /// Stats keep working either way.
    pub fn load_lineage(&mut self) -> Result<Option<Lineage>, StatsLoad> {
        let mut buffers = [[0; BYTES]; 2];
        let mut lineage = None;
        self.load_lineage_in(&mut buffers, &mut lineage)?;
        Ok(lineage)
    }

    /// Load into caller-owned slot and lineage buffers (zero `Lineage` or slot
    /// buffers on this frame's stack). Shared single implementation with [`Self::load_lineage`].
    pub fn load_lineage_in(
        &mut self,
        buffers: &mut [[u8; BYTES]; 2],
        out: &mut Option<Lineage>,
    ) -> Result<(), StatsLoad> {
        *out = None;
        match load_in::<BYTES>(self.store(), NAMESPACE, MAGIC, valid, buffers, |bytes| {
            let _ = Lineage::decode_into(bytes, out);
        }) {
            StatsLoad::Loaded if out.is_some() => Ok(()),
            StatsLoad::Loaded => Err(StatsLoad::Corrupt),
            StatsLoad::Absent => Ok(()),
            other => Err(other),
        }
    }

    /// Writes both slots, so damage to either one leaves this lineage, never
    /// an older one: rolling back across a fork would publish the new origin's
    /// reading again under the old. Saved only once both slots hold it. Power
    /// lost between the two writes leaves one slot a save behind until the
    /// next save; rolling back then needs damage to the newer slot as well.
    pub fn save_lineage(&mut self, effects: &StatsEffects, lineage: &Lineage) -> StatsSave {
        let mut encoded = [0; BYTES];
        let mut buffers = [[0; BYTES]; 2];
        self.save_lineage_in(effects, lineage, &mut encoded, &mut buffers)
    }

    /// Save both slots using caller-owned scratch (`encoded` and two slot buffers).
    /// Shared single implementation with [`Self::save_lineage`].
    pub fn save_lineage_in(
        &mut self,
        effects: &StatsEffects,
        lineage: &Lineage,
        encoded: &mut [u8; BYTES],
        buffers: &mut [[u8; BYTES]; 2],
    ) -> StatsSave {
        lineage.encode_into(encoded);
        match save_in(effects, self.store(), NAMESPACE, MAGIC, valid, encoded, buffers) {
            StatsSave::Saved => save_in(effects, self.store(), NAMESPACE, MAGIC, valid, encoded, buffers),
            other => other,
        }
    }
}

// The layout above ends exactly at the checksum.
const _: () = assert!(LEGACY + REF_BYTES == COUNT && PENDING + HANDOFFS * REF_BYTES + 4 == BYTES);
