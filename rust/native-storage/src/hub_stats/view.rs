// SPDX-License-Identifier: MIT
//! Only a confirmed Hub read supplies the cache. It is disposable and
//! scoped to this roster head, device and card history.
use super::{Counts, Creator, FIRMWARE_STATE, Lineage, Native, Origin, StateFacts, load_in};
use crate::hub_file::{CardFile, FileOpen, SECTOR};
use newt_core::wire::{crc32, get32, put32};

const SIZE: usize = 96;
const ID_BYTES: usize = 68;

fn file<'a, N: Native>(native: &'a mut N, facts: &'a mut StateFacts) -> Option<CardFile<'a, N>> {
    CardFile::new(native, facts, FIRMWARE_STATE, format_args!("newt-hub.nhs"), 2 * SECTOR)
}

fn identity(head: &[u8; 32], creator: &Creator, origin: Origin) -> [u8; ID_BYTES] {
    let mut bytes = [0; ID_BYTES];
    bytes[..4].copy_from_slice(b"NSV1");
    bytes[4..36].copy_from_slice(head);
    bytes[36..52].copy_from_slice(creator.bytes());
    bytes[52..68].copy_from_slice(origin.bytes());
    bytes
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct View {
    pub native: Counts,
    pub through: Counts,
    pub imports: Counts,
}

impl View {
    /// A pre-retention lineage or an evicted hand-off can leave gaps in a
    /// new collection. Never label less than this card's reading as synced.
    pub(crate) fn complete(&self) -> bool {
        self.native.iter().zip(self.through).all(|(native, through)| *native >= through)
    }

    /// Add only reading beyond the origin's published high water, even on a
    /// stale clone. No merged value can be used as input to the next upload.
    pub fn apply(&self, now: Counts, imports: Counts) -> Counts {
        core::array::from_fn(|i| {
            self.native[i]
                .saturating_add(now[i].saturating_sub(self.through[i]))
                .saturating_add(imports[i].max(self.imports[i]))
        })
    }
}

#[inline(never)]
pub(crate) fn cache<N: Native>(native: &mut N, facts: &mut StateFacts, head: &[u8; 32],
    lineage: &Lineage, view: View, zeros: &mut [u8; SECTOR],
) -> Option<()> {
    let mut bytes = [0; SIZE];
    bytes[..ID_BYTES].copy_from_slice(&identity(head, lineage.creator(), lineage.origin()));
    let mut values = bytes[68..92].chunks_exact_mut(4);
    for pair in [view.native, view.through, view.imports] {
        for value in pair { put32(values.next()?, 0, value); }
    }
    let check = crc32(&bytes[..92]);
    put32(&mut bytes, 92, check);
    let mut file = file(native, facts)?;
    let mut read = [0; SIZE];
    zeros.fill(0);
    if file.begin(false) != FileOpen::Ready || !file.make(zeros) { return None; }
    if file.read(0, &mut read) && read == bytes && file.durable() { return Some(()); }
    (file.write(0, &bytes) && file.commit() && file.read(0, &mut read) && read == bytes).then_some(())
}

// Keep Lineage, CardFile and roster::Read in separate non-overlapping frames so
// none of them sit on the stack together during Stats -> All time.
#[inline(never)]
fn verified_origin<N: Native>(
    native: &mut N, facts: &mut StateFacts, creator: Creator, scratch: &mut [u8],
) -> Option<Origin> {
    let (slot, work) = scratch.split_first_chunk_mut::<{ newt_sdk_heap::lent_size::<Lineage>() }>()?;
    newt_sdk_heap::with_lent::<Lineage, _>(slot, |lineage| {
        load_in(native, facts, work, lineage).ok()?;
        let lineage = lineage.as_ref()?;
        (lineage.creator() == &creator).then(|| lineage.origin())
    })?
}

#[inline(never)]
fn read_cached_bytes<N: Native>(
    native: &mut N, facts: &mut StateFacts, out: &mut [u8; SIZE],
) -> Option<()> {
    let mut file = file(native, facts)?;
    (file.begin(true) == FileOpen::Ready && file.read(0, out)).then_some(())
}

#[inline(never)]
fn open_roster_head<N: Native>(
    native: &mut N, facts: &mut StateFacts, state: &'static str,
    collection: &[u8; 32], scratch: &mut [u8],
) -> Option<[u8; 32]> {
    // Derive validity from the durable roster itself. A cut after adoption
    // cannot leave an older cache valid, even if no network retry ran.
    use newt_core::{hub_roster_state as roster, hub_rules::Gate};
    let (part, rest) = scratch.split_first_chunk_mut()?;
    let mut work = roster::Work { part, sector: rest.first_chunk_mut()? };
    let mut file = crate::hub_records::RecordFile::roster(native, facts, state)?;
    let read = roster::read(&mut file, &crate::hub_wire::HubWire, collection, &mut work);
    Gate::open(Some(collection), &read)?;
    let roster::Read::Roster(stored) = read else { return None };
    let roster::Roster::Known(chain) = stored.roster() else { return None };
    Some(*chain.head())
}

/// Validate and load the disposable synced Stats view into 24 bytes so callers
/// can run this before allocating large UI views on the stack.
#[inline(never)]
pub fn load_view<N: Native>(
    native: &mut N, facts: &mut StateFacts, state: &'static str,
    collection: &[u8; 32], scratch: &mut [u8], creator: Creator,
) -> Option<View> {
    let origin = verified_origin(native, facts, creator, scratch)?;
    let mut bytes = [0; SIZE];
    read_cached_bytes(native, facts, &mut bytes)?;
    if bytes[..4] != *b"NSV1"
        || bytes[36..52] != *creator.bytes()
        || bytes[52..68] != *origin.bytes()
        || crc32(&bytes[..92]) != get32(&bytes, 92)
    {
        return None;
    }
    let view = View {
        native: [get32(&bytes, 68), get32(&bytes, 72)],
        through: [get32(&bytes, 76), get32(&bytes, 80)],
        imports: [get32(&bytes, 84), get32(&bytes, 88)],
    };
    if !view.complete() { return None; }
    let head = open_roster_head(native, facts, state, collection, scratch)?;
    if bytes[..ID_BYTES] != identity(&head, &creator, origin) {
        return None;
    }
    Some(view)
}

/// Add only reading beyond the origin's published high water, even on a
/// stale clone. No merged value can be used as input to the next upload.
#[inline(never)]
pub fn display<N: Native>(native: &mut N, facts: &mut StateFacts, state: &'static str,
    collection: &[u8; 32], scratch: &mut [u8],
    creator: Creator, now: Counts, imports: Counts,
) -> Option<Counts> {
    load_view(native, facts, state, collection, scratch, creator).map(|view| view.apply(now, imports))
}
