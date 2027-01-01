// SPDX-License-Identifier: MIT
//! Hub's library totals. Local counters are read through the normal SD router.
//! Only the lineage and its packs belong to Stats. The disposable display
//! cache lives beside the Hub journal and never enters a fold.
use crate::{Directory, Native, reading_state::{FIRMWARE_STATE, FIRMWARE_STATS, ReadingStateRouter, StateFacts, StateMedium}};
use newt_core::{
    durable::{Backend, BlobRead, DurableWrite, Load, StorageOpen},
    external_progress_store::ExternalProgressStore,
    progress::Progress,
    reading_stats::{CrossInkHistory, StatsFold, StatsMonth, StatsState, fold_ledger, stats_counters},
    reading_stats_store::{StatsLoad, StatsSave, StatsStore},
    reading_stats_sync::{Creator, Origin, lineage::{self, Lineage, Mount}},
};
use newt_core::wire::crc32;
use newt_hub_protocol::crypto::sha256;

pub(crate) mod pack;
pub mod books;
pub mod months;
mod view;
pub use view::{View, display, load_view};
pub(crate) use view::cache;

/// The network boot is inside an already mounted UI loan. There is no NVS
/// fallback, and the reader's optional Pages lease is not held here.
pub struct Mounted;
impl<N: Native> StateMedium<N> for Mounted {
    const STATE: &'static str = FIRMWARE_STATE;
    const STATS: &'static str = FIRMWARE_STATS;
    fn mount(&mut self, _: Option<&mut N>) -> bool { true }
    fn release_pages_for_state(&mut self) {}
}
impl Backend for Mounted {
    fn begin(&mut self, _: &str, _: bool) -> StorageOpen { StorageOpen::Failed }
    fn end(&mut self) {}
    fn read_blob(&mut self, _: &str, _: &mut [u8]) -> BlobRead { BlobRead::Failed }
    fn put_bytes(&mut self, _: DurableWrite, _: &str, _: &[u8]) -> usize { 0 }
    fn readback_durable(&self) -> bool { false }
}

pub fn creator(device: &[u8; 16]) -> Option<Creator> {
    Creator::of_device(device, |input, digest| {
        *digest = sha256(input);
        true
    })
}

/// RF can be off on a reading boot. Equal random words on two readers or
/// across successive forks must still produce distinct origins.
pub fn origin(creator: Creator, prior: Option<Origin>, random: [u8; 16]) -> Option<Origin> {
    let mut input = [0; 65];
    input[..17].copy_from_slice(b"newt-stats-origin");
    input[17..33].copy_from_slice(creator.bytes());
    if let Some(id) = prior { input[33..49].copy_from_slice(id.bytes()); }
    input[49..].copy_from_slice(&random);
    Origin::new(sha256(&input)[..16].try_into().ok()?)
}

// Reading already shared with a clone. A verified hand-off bounds the
// overlap even when the original kept reading. For an evicted origin the
// file name survives, but its interval is unknown. Treat unknown as wholly
// shared, including a missing pinned pack or failed lookup. `whole` turns
// false when the card could not say.
#[inline(never)]
pub(crate) fn overlap(native: &mut impl Native, lineage: &Lineage, id: Origin, fence: pack::Fence, whole: &mut bool) -> Option<Counts> {
    let mut known = |answer: Option<bool>| {
        *whole &= answer.is_some();
        answer
    };
    if let Some(pair) = lineage.handoffs().find(|pair| pair.from.origin() == id) {
        let start = pack::read(native, &pair.from);
        let end = pack::read(native, &pair.to);
        known(start.and(end).map(|_| true));
        return Some(interval(start?, end?));
    }
    if id != lineage.legacy().origin() && !known(pack::exists(native, id))? {
        return Some([0; 2]);
    }
    // An idle replacement shares a fence with its successor, which can
    // itself become a hand-off. Legacy alone would match its own eviction.
    if known(pack::matches(native, id, fence)) == Some(true) {
        return Some([0; 2]);
    }
    for pair in lineage.handoffs() {
        let start = pack::read_fence(native, &pair.from);
        known(start.map(|_| true));
        if let Some(start) = start
            && known(pack::matches(native, id, start)) == Some(true)
        {
            return Some([0; 2]);
        }
    }
    None
}

pub(crate) fn interval(start: Counts, end: Counts) -> Counts {
    core::array::from_fn(|i| end[i].saturating_sub(start[i]))
}

/// Library seconds and forward turns, in that order.
pub(crate) type Counts = [u32; 2];

#[inline(never)]
pub(crate) fn load_in<N: Native>(
    native: &mut N, facts: &mut StateFacts, scratch: &mut [u8], out: &mut Option<Lineage>,
) -> Result<(), StatsLoad> {
    let Some((raw, _)) = scratch.split_first_chunk_mut::<{ 2 * lineage::BYTES }>() else {
        return Err(StatsLoad::Unavailable);
    };
    let Ok(buffers): Result<&mut [[u8; lineage::BYTES]; 2], _> = raw.as_chunks_mut::<{ lineage::BYTES }>().0.try_into() else {
        return Err(StatsLoad::Unavailable);
    };
    let mut mounted = Mounted;
    let mut router = ReadingStateRouter::new(Mounted, facts, &mut mounted, native);
    StatsStore::new(&mut router).load_lineage_in(buffers, out)
}

#[inline(never)]
pub(crate) fn save_in<N: Native>(
    native: &mut N, facts: &mut StateFacts, lineage: &Lineage, scratch: &mut [u8],
) -> Option<()> {
    let (encoded, rest) = scratch.split_first_chunk_mut::<{ lineage::BYTES }>()?;
    let (raw, _) = rest.split_first_chunk_mut::<{ 2 * lineage::BYTES }>()?;
    let buffers: &mut [[u8; lineage::BYTES]; 2] = raw.as_chunks_mut::<{ lineage::BYTES }>().0.try_into().ok()?;
    let mut mounted = Mounted;
    let mut router = ReadingStateRouter::new(Mounted, facts, &mut mounted, native);
    let effects = StatsStore::<ReadingStateRouter<'_, Mounted, N, Mounted>>::begin_effects(None)?;
    (StatsStore::new(&mut router).save_lineage_in(&effects, lineage, encoded, buffers) == StatsSave::Saved).then_some(())
}

#[inline(never)]
fn fold_leased<N: Native>(
    native: &mut N, facts: &mut StateFacts, ledger: &mut newt_core::reading_stats::StatsLedger,
) -> Option<()> {
    let mut mounted = Mounted;
    let mut router = ReadingStateRouter::new(Mounted, facts, &mut mounted, native);
    let mut progress = Progress::default();
    match ExternalProgressStore::new(&mut router, Some(ledger.lease_digest())).load(&mut progress) {
        Load::Loaded(()) => {
            let fold = StatsFold { counters: stats_counters(&progress), ..StatsFold::default() };
            *ledger = fold_ledger(ledger, &fold, None);
            Some(())
        }
        Load::Empty => Some(()),
        _ => None,
    }
}

const LEDGER_BYTES: usize = newt_core::reading_stats::LEDGER_BYTES;
pub(crate) const LEDGER_SCRATCH: usize = newt_sdk_heap::lent_size::<StatsState>() + 2 * LEDGER_BYTES;
const _: () = assert!(LEDGER_SCRATCH <= 3 * lineage::BYTES);

/// The saved ledger. Reading still in a lease has no month yet. Returns a
/// value that changes with every save of it.
#[inline(never)]
pub(crate) fn load_seeded_ledger<N: Native>(
    native: &mut N, facts: &mut StateFacts, scratch: &mut [u8],
    out: &mut Option<newt_core::reading_stats::StatsLedger>,
) -> u32 {
    *out = None;
    let Some((state_bytes, rest)) = scratch.split_first_chunk_mut::<{ newt_sdk_heap::lent_size::<StatsState>() }>() else {
        return 0;
    };
    let Some((raw, _)) = rest.split_first_chunk_mut::<{ 2 * LEDGER_BYTES }>() else {
        return 0;
    };
    // A slot that is not there must not leave what the buffer held.
    raw.fill(0);
    let Ok(buffers): Result<&mut [[u8; LEDGER_BYTES]; 2], _> = raw.as_chunks_mut::<LEDGER_BYTES>().0.try_into() else {
        return 0;
    };
    let _ = newt_sdk_heap::with_lent::<StatsState, _>(state_bytes, |slot| {
        *slot = Some(StatsState::default());
        let Some(state) = slot.as_mut() else { return; };
        let mut mounted = Mounted;
        let mut router = ReadingStateRouter::new(Mounted, facts, &mut mounted, native);
        let mut stats = StatsStore::new(&mut router);
        if stats.load_ledger_in(buffers, state) == StatsLoad::Loaded {
            *out = state.seeded().copied();
        }
    });
    crc32(raw)
}

#[inline(never)]
pub(crate) fn local_fence_in<N: Native>(native: &mut N, facts: &mut StateFacts, scratch: &mut [u8]) -> Option<pack::Fence> {
    let mut ledger = None;
    load_seeded_ledger(native, facts, scratch, &mut ledger);
    let ledger = ledger.as_mut()?;
    // A cloned card can include a checkpoint newer than the five-minute
    // fold. Project that lease with the same rollback and rounding rules.
    if ledger.leased() {
        fold_leased(native, facts, ledger)?;
    }
    Some(pack::Fence {
        counts: [ledger.total_seconds(), ledger.total_pages()],
        month: ledger.month().month,
        buckets: ledger.month().bucket_seconds,
    })
}

#[inline(never)]
pub(crate) fn local_in<N: Native>(native: &mut N, facts: &mut StateFacts, scratch: &mut [u8]) -> Option<Counts> {
    local_fence_in(native, facts, scratch).map(|fence| fence.counts)
}

#[inline(never)]
pub(crate) fn local<N: Native>(native: &mut N, facts: &mut StateFacts) -> Option<Counts> {
    let mut scratch = [0; LEDGER_SCRATCH];
    local_in(native, facts, &mut scratch)
}

/// The imported counts, and whether every import on the card could be read.
pub(crate) fn imports<N: Native>(native: &mut N, facts: &mut StateFacts) -> (Counts, bool) {
    let mut history = CrossInkHistory::default();
    let whole = load_imports(native, facts, &mut history, None);
    ([history.seconds, history.pages], whole)
}

/// False: an import on the card could not be read, and is not in `history`.
#[inline(never)]
#[must_use]
pub(crate) fn load_imports<N: Native>(
    native: &mut N, facts: &mut StateFacts, history: &mut CrossInkHistory,
    buckets: Option<&mut Option<newt_core::reading_stats::peer::ImportBuckets>>,
) -> bool {
    let mut mounted = Mounted;
    let mut router = ReadingStateRouter::new(Mounted, facts, &mut mounted, native);
    // Match All time even when only one of the two imports is readable.
    let mut copy = newt_core::crossink_stats::CrossInkGlobalCopy::default();
    let (ink_seconds, whole, _) =
        newt_core::crosspoint_import::load_imported_copy(&mut router, &mut copy, history);
    if let Some(out) = buckets {
        *out = (copy.status == newt_core::crossink_stats::CrossInkStatus::Imported)
            .then(|| newt_core::reading_stats::peer::ImportBuckets::from_global(
                &copy.bytes[..usize::from(copy.size)],
                ink_seconds,
            ))
            .flatten();
    }
    whole
}

#[inline(never)]
pub(crate) fn load_month<N: Native>(
    native: &mut N, facts: &mut StateFacts, month: u16, scratch: &mut [u8], out: &mut StatsMonth,
) -> StatsLoad {
    let Some(buffers) = scratch.as_chunks_mut().0.first_chunk_mut() else { return StatsLoad::Unavailable; };
    let mut mounted = Mounted;
    let mut router = ReadingStateRouter::new(Mounted, facts, &mut mounted, native);
    StatsStore::new(&mut router).load_month_in(month, buffers, out)
}

// A cut can leave an empty NRS container, and a second cut can remove
// its temp. Both slots must be missing and no final pack may exist.
#[inline(never)]
fn interrupted_create<N: Native>(native: &mut N, facts: &mut StateFacts) -> bool {
    use newt_core::durable::SLOT_KEYS;
    let mut mounted = Mounted;
    let mut router = ReadingStateRouter::new(Mounted, facts, &mut mounted, native);
    router.begin(lineage::NAMESPACE, true) == StorageOpen::Opened
        && SLOT_KEYS.iter().all(|key| router.read_blob(key, &mut [0; 232]) == BlobRead::Missing)
}

/// Minimum lent scratch size required by [`mount_in`] before touching the card.
pub const MOUNT_SCRATCH: usize = 2 * newt_sdk_heap::lent_size::<Lineage>() + 3 * lineage::BYTES;

#[inline(never)]
fn mount_with<N: Native + Directory>(
    native: &mut N, facts: &mut StateFacts, creator: Creator, scratch: &mut [u8],
    prior: &mut Option<Lineage>, next: &mut Option<Lineage>,
    fresh: &mut dyn FnMut(Option<Origin>) -> Option<Origin>,
) -> Option<()> {
    if scratch.len() < 3 * lineage::BYTES { return None; }
    match load_in(native, facts, scratch, prior) {
        Ok(()) => {}
        Err(StatsLoad::Corrupt) if interrupted_create(native, facts) => *prior = None,
        Err(_) => return None,
    }
    if facts.barrier_owed() { return None; }
    if let Some(lineage) = prior.as_ref() {
        let pin = lineage.fence();
        if !pack::exists(native, pin.origin())? {
            pack::read_temp(native, pin)?;
            // The first slot may have been the last write before power loss.
            save_in(native, facts, lineage, scratch)?;
            pack::publish(native, pin)?;
        }
        if lineage::mount(Some(lineage), &creator, true) == Mount::Keep {
            pack::discard_temp(native)?;
            return Some(());
        }
    }
    let origin = fresh(prior.as_ref().map(Lineage::origin))?;
    let now = local_fence_in(native, facts, scratch)?;
    if prior.is_none() && pack::any(native)? { return None; }
    let pin = pack::stage(native, facts, origin, now)?;
    let built = match prior.as_ref() {
        Some(old) if pack::read(native, old.fence())? == now.counts => old.replace_into(creator, pin, next),
        _ => Lineage::start_into(prior.as_ref(), creator, pin, next),
    };
    if !built { return None; }
    let saved = next.as_ref()?;
    save_in(native, facts, saved, scratch)?;
    pack::publish(native, &pin)?;
    Some(())
}

/// Reading boot, before any fold, keeping `Lineage` and slot buffers in lent `scratch`.
#[inline(never)]
pub fn mount_in<N: Native + Directory>(
    native: &mut N, facts: &mut StateFacts, creator: Creator, scratch: &mut [u8],
    fresh: impl FnOnce(Option<Origin>) -> Option<Origin>,
) -> Option<()> {
    if scratch.len() < MOUNT_SCRATCH { return None; }
    let mut fresh = Some(fresh);
    let (prior_bytes, rest) = scratch.split_first_chunk_mut::<{ newt_sdk_heap::lent_size::<Lineage>() }>()?;
    let (next_bytes, work) = rest.split_first_chunk_mut::<{ newt_sdk_heap::lent_size::<Lineage>() }>()?;
    newt_sdk_heap::with_lent::<Lineage, _>(prior_bytes, |prior| {
        newt_sdk_heap::with_lent::<Lineage, _>(next_bytes, |next| {
            mount_with(native, facts, creator, work, prior, next, &mut |old| fresh.take()?(old))
        })?
    })?
}

/// Reading boot, before any fold. A missing or damaged pack blocks sync alone.
/// A cold boot can see either mirror after a cut between the lineage writes.
#[inline(never)]
pub fn mount<N: Native + Directory>(
    native: &mut N, facts: &mut StateFacts, creator: Creator, fresh: impl FnOnce(Option<Origin>) -> Option<Origin>,
) -> Option<Lineage> {
    let mut scratch = [0; 3 * lineage::BYTES];
    let mut prior = None;
    let mut next = None;
    let mut fresh = Some(fresh);
    mount_with(native, facts, creator, &mut scratch, &mut prior, &mut next, &mut |old| fresh.take()?(old))?;
    next.or(prior)
}
