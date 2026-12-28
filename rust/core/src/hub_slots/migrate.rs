// SPDX-License-Identifier: MIT

//! Atomic, crash-safe streaming migration from a smaller v1 two-slot layout to
//! a larger v2 layout whose slot 1 is completely disjoint from the v1 file.
use super::{
    Begin, Digest, Hash, Intact, Layout, Paint, SECTOR, SUM, Saved, Sector, Seen, Session,
    SlotFile, Source, Target, Wrote, scan, scan_both, unwritten, write_slot,
};
use crate::wire::put32;

/// Sequential reader over one v1 slot that proves its SHA-256 across all
/// sectors before the final v2 sector is written.
pub(crate) struct V1Reader<'f, F: SlotFile + ?Sized, D: Digest> {
    file: &'f mut F,
    legacy: Layout,
    slot: usize,
    next_sector: usize,
    cached: Option<usize>,
    buf: Sector,
    sha: D,
    expected: Hash,
    failed: bool,
}

impl<'f, F: SlotFile + ?Sized, D: Digest> V1Reader<'f, F, D> {
    fn load_sector(&mut self, index: usize) -> bool {
        if self.failed || index >= self.legacy.sectors {
            self.failed = true;
            return false;
        }
        if self.cached == Some(index) {
            return true;
        }
        if index < self.next_sector {
            self.failed = true;
            return false;
        }
        while self.next_sector <= index {
            let cur = self.next_sector;
            if !self.file.read(self.slot * self.legacy.sectors + cur, &mut self.buf) {
                self.failed = true;
                return false;
            }
            let held = if cur + 1 == self.legacy.sectors { SUM } else { SECTOR };
            self.sha.update(&self.buf[..held]);
            self.cached = Some(cur);
            self.next_sector += 1;
        }
        true
    }

    /// Copy `dst.len()` bytes starting at `v1_offset` inside the v1 slot.
    /// Offsets must be non-decreasing across calls within one migration pass.
    pub(crate) fn copy_into(&mut self, mut v1_offset: usize, mut dst: &mut [u8]) -> bool {
        while !dst.is_empty() {
            let index = v1_offset / SECTOR;
            let in_sector = v1_offset % SECTOR;
            if !self.load_sector(index) {
                return false;
            }
            let take = (SECTOR - in_sector).min(dst.len());
            dst[..take].copy_from_slice(&self.buf[in_sector..in_sector + take]);
            v1_offset += take;
            dst = &mut dst[take..];
        }
        true
    }

    /// Copy the slice of a v1 field `[v1_at .. v1_at + len)` mapped to
    /// `[v2_at .. v2_at + len)` that overlaps v2 sector `v2_index`.
    pub(crate) fn map_field(
        &mut self,
        v2_index: usize,
        v2_sector: &mut Sector,
        v1_at: usize,
        v2_at: usize,
        len: usize,
    ) -> bool {
        let start = v2_index * SECTOR;
        let from = v2_at.max(start);
        let to = (v2_at + len).min(start + SECTOR);
        if from >= to {
            return true;
        }
        self.copy_into(v1_at + (from - v2_at), &mut v2_sector[from - start..to - start])
    }

    fn verify_all(&mut self) -> bool {
        if self.failed {
            return false;
        }
        if self.next_sector < self.legacy.sectors && !self.load_sector(self.legacy.sectors - 1) {
            return false;
        }
        let sum = self.sha.finish();
        sum == self.expected && self.buf[SUM..] == self.expected
    }
}

/// Migrate a v1 record (`legacy`) into a disjoint v2 record (`layout`):
/// extend in place without touching v1 bytes, write and confirm v2 slot 1,
/// then mirror v2 slot 1 into v2 slot 0 so no stale v1 bytes survive.
#[inline(never)]
#[expect(clippy::too_many_arguments, reason = "explicit file, layouts, seen state, target and callbacks")]
pub(crate) fn put_migrated<F: SlotFile + ?Sized, D: Digest>(
    file: &mut F,
    legacy: Layout,
    layout: Layout,
    seen: Seen,
    target: Target,
    sector: &mut Sector,
    map_v1: &mut dyn FnMut(&mut V1Reader<'_, F, D>, usize, &mut Sector) -> bool,
    paint: &mut Paint<'_>,
) -> Saved<(Seen, Wrote)> {
    // Disjointness precondition: v2 slot 1 must lie completely past v1's file.
    if layout.sectors < 2 * legacy.sectors + 1 {
        return unwritten(file);
    }
    let session = Session(file);
    if session.0.begin(true) != Begin::Ready {
        return unwritten(session.0);
    }
    if session.0.sectors() >= 2 * layout.sectors + 1 {
        match scan_both::<F, D>(session.0, layout, sector, &[None, None]) {
            None => return unwritten(session.0),
            Some(false) => return Saved::Changed,
            Some(true) => {}
        }
    }
    match scan_both::<F, D>(session.0, legacy, sector, &seen.slots) {
        None => return unwritten(session.0),
        Some(false) => return Saved::Changed,
        Some(true) => {}
    }
    sector.fill(0);
    if !session.0.make(sector) {
        return Saved::Unconfirmed;
    }
    let base = seen.kept().filter(|_| target.base).map(|(slot, intact)| (slot, intact.sum));
    let slot1 = Target { slot: 1, mirror: true, ..target };
    let Some(first) = write_migrated_slot::<F, D>(session.0, legacy, layout, slot1, base, sector, map_v1, paint) else {
        return Saved::Unconfirmed;
    };
    let copy = write_slot::<F, D>(
        session.0,
        layout,
        Target { slot: 0, sequence: slot1.sequence.wrapping_add(1), ..slot1 },
        Some(Source { slot: 1, sum: &first.sum }),
        sector,
        &mut |_, _| true,
    );
    let Some(copy) = copy else {
        return Saved::Unconfirmed;
    };
    let mut next = Seen::EMPTY;
    next.slots = [Some(copy), Some(first)];
    next.chosen = Some(0);
    let wrote = Wrote { slot: 0, sum: copy.sum };
    Saved::Saved((next, wrote))
}

#[inline(never)]
#[expect(clippy::too_many_arguments, reason = "out-of-line migration slot write")]
fn write_migrated_slot<F: SlotFile + ?Sized, D: Digest>(
    file: &mut F,
    legacy: Layout,
    layout: Layout,
    target: Target,
    base: Option<(usize, Hash)>,
    sector: &mut Sector,
    map_v1: &mut dyn FnMut(&mut V1Reader<'_, F, D>, usize, &mut Sector) -> bool,
    paint: &mut Paint<'_>,
) -> Option<Intact> {
    let Some((slot, expected)) = base else {
        return write_slot::<F, D>(file, layout, target, None, sector, paint);
    };
    for _ in 0..2 {
        let Some(sum) = fill_migrated::<F, D>(file, legacy, layout, target, slot, expected, sector, map_v1, paint) else {
            continue;
        };
        let wrote = Intact { version: target.version, newer: false, sequence: target.sequence, sum };
        if file.commit() && scan::<F, D>(file, layout, target.slot, sector, &mut |_, _| {}) == Some(Some(wrote)) {
            return Some(wrote);
        }
    }
    None
}

#[inline(never)]
#[expect(clippy::too_many_arguments, reason = "out-of-line sector migration frame")]
fn fill_migrated<F: SlotFile + ?Sized, D: Digest>(
    file: &mut F,
    legacy: Layout,
    layout: Layout,
    target: Target,
    base_slot: usize,
    expected: Hash,
    sector: &mut Sector,
    map_v1: &mut dyn FnMut(&mut V1Reader<'_, F, D>, usize, &mut Sector) -> bool,
    paint: &mut Paint<'_>,
) -> Option<Hash> {
    let mut sha = D::default();
    let mut v1 = V1Reader::<F, D> {
        file,
        legacy,
        slot: base_slot,
        next_sector: 0,
        cached: None,
        buf: [0; SECTOR],
        sha: D::default(),
        expected,
        failed: false,
    };
    for i in 0..layout.sectors {
        let last = i + 1 == layout.sectors;
        let held = if last { SUM } else { SECTOR };
        sector.fill(0);
        if !map_v1(&mut v1, i, sector) {
            return None;
        }
        if last && !v1.verify_all() {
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
        if !v1.file.write(target.slot * layout.sectors + i, sector) {
            return None;
        }
    }
    Some(*sector[SUM..].first_chunk()?)
}
