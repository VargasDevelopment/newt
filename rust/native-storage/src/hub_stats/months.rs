// SPDX-License-Identifier: MIT
//! The card's copy of the months read on the other Newts, beside the Hub
//! journal. This file is disposable. It never enters `/Newt/Stats/`, and
//! `peer::Overlay` shows none of a copy that does not check out.
use super::{FIRMWARE_STATE, Native, StateFacts, load_in};
use crate::hub_file::{CardFile, FileOpen, SECTOR};
use newt_core::{
    reading_stats::peer::{CHUNKS, PAGE, beside, chunks, seal, signature},
    reading_stats_sync::{Origin, lineage::Lineage},
};
use newt_sdk_heap::{lent_size, with_lent};

/// A file of pages and its barrier sector.
pub struct Pages {
    pub name: &'static str,
    pub pages: usize,
}

pub const FILE: Pages = Pages { name: "newt-hub.nhh", pages: CHUNKS as usize + 1 };
const _: () = assert!(PAGE == SECTOR);

#[inline(never)]
fn file<'a, N: Native>(native: &'a mut N, facts: &'a mut StateFacts, which: &Pages) -> Option<CardFile<'a, N>> {
    CardFile::new(native, facts, FIRMWARE_STATE, format_args!("{}", which.name), (which.pages + 1) * SECTOR)
}

/// Read `page` of `which` into `buffer` and return its signature when undamaged.
#[inline(never)]
pub(crate) fn read_page<N: Native>(
    native: &mut N, facts: &mut StateFacts, which: &Pages, page: u8, buffer: &mut [u8; PAGE],
) -> Option<u32> {
    let mut file = file(native, facts, which)?;
    (file.begin(true) == FileOpen::Ready && file.read(u32::from(page) * PAGE as u32, buffer))
        .then(|| signature(buffer))
        .flatten()
}

/// Whether the card holds `page` whole, made from the same published rows.
pub(crate) fn holds<N: Native>(
    native: &mut N, facts: &mut StateFacts, page: u8, made_from: u32, buffer: &mut [u8; PAGE],
) -> bool {
    read_page(native, facts, &FILE, page, buffer) == Some(made_from)
}

/// Replace one page. The first goes last: until then its signature does not
/// match the others, and a cut leaves this card's own reading alone on screen.
#[inline(never)]
pub(crate) fn store<N: Native>(
    native: &mut N, facts: &mut StateFacts, which: &Pages, page: u8, made_from: u32,
    bytes: &mut [u8; PAGE], zeros: &mut [u8; PAGE],
) -> Option<()> {
    seal(bytes, made_from);
    zeros.fill(0);
    let mut file = file(native, facts, which)?;
    (file.begin(false) == FileOpen::Ready && file.make(zeros)
        && file.write(u32::from(page) * PAGE as u32, bytes) && file.commit()).then_some(())
}

/// This card's own origin. Out of line, and in lent memory, so the lineage is
/// never on the stack beside a `CardFile`.
#[inline(never)]
pub(super) fn local_origin<N: Native>(native: &mut N, facts: &mut StateFacts, scratch: &mut [u8]) -> Option<Origin> {
    let (slot, work) = scratch.split_first_chunk_mut::<{ lent_size::<Lineage>() }>()?;
    with_lent::<Lineage, _>(slot, |lineage| {
        load_in(native, facts, work, lineage).ok()?;
        lineage.as_ref().map(Lineage::origin)
    })?
}

/// Read the copy into `out` for `peer::Overlay`, which checks it. A copy made
/// beside another local history stays out: the two could hold the same reading.
#[inline(never)]
pub fn load<N: Native>(native: &mut N, facts: &mut StateFacts, out: &mut [u8]) {
    let Some(ref origin) = local_origin(native, facts, out) else { return; };
    let Some(mut file) = file(native, facts, &FILE) else { return; };
    if file.begin(true) != FileOpen::Ready { return; }
    let Some((first, rest)) = out.split_first_chunk_mut() else { return; };
    if !file.read(0, first) || !beside(first, origin) {
        first.fill(0);
        return;
    }
    if let Some(pages) = rest.get_mut(..usize::from(chunks(first)) * PAGE) { file.read(PAGE as u32, pages); }
}
