// SPDX-License-Identifier: MIT

//! The v3 staging payload lives in a frame loan in its on-card form.
use super::{FLAG_PREPARED, FLAG_PROGRESS, Format, MAX_PACKAGE, MERKLE, Stored, write_payload};
use crate::hub_observations::Book;
use crate::wire::get32;
use crate::hub_slots::{Digest, Hash, Saved, Sector, SlotFile, Target, Wrote, unwritten, zero};

const ROOT: usize = 32;
const SOURCE_COUNT: usize = ROOT + 32;
const STAGED_COUNT: usize = SOURCE_COUNT + 4;
const LAST_BOOK: usize = STAGED_COUNT + 4;
const PEAKS: usize = LAST_BOOK + 16;
const LEVELS: usize = 16;
const MAX_ROWS: u32 = (1 << LEVELS) - 1;
pub const STATE_BYTES: usize = PEAKS + LEVELS * 32;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Inventory {
    pub fence: Hash,
    pub root: Hash,
    pub count: u32,
}

impl Inventory {
    fn valid(&self) -> bool {
        self.count <= MAX_ROWS && (self.count != 0 || zero(&self.root))
    }
}

/// HMAC with the cutover progress key derived from the epoch key and fence.
/// Verification uses the crypto port's constant-time comparison.
pub trait ProgressMac {
    fn tag(&self, fence: &Hash, state: &[u8; STATE_BYTES]) -> Hash;
    fn verify(&self, fence: &Hash, state: &[u8; STATE_BYTES], tag: &Hash) -> bool;
}

pub struct Frontier<'a> {
    bytes: &'a mut [u8; STATE_BYTES],
    stored: &'a mut Stored,
    mac: &'a dyn ProgressMac,
}

impl<'a> Frontier<'a> {
    /// Start over a sealed key with no earlier staging rows (either zero-progress
    /// or a 32-byte pre-begin challenge fence persisted before `begin_merkle`).
    pub fn start(
        stored: &'a mut Stored, bytes: &'a mut [u8; STATE_BYTES], inventory: &Inventory, mac: &'a dyn ProgressMac,
    ) -> Option<Self> {
        let can_start = stored.progress_len == 0 || (!stored.frontier && stored.progress_len == 32);
        if !stored.can_abort() || !can_start || !inventory.valid() {
            return None;
        }
        bytes.fill(0);
        bytes[..ROOT].copy_from_slice(&inventory.fence);
        bytes[ROOT..SOURCE_COUNT].copy_from_slice(&inventory.root);
        bytes[SOURCE_COUNT..STAGED_COUNT].copy_from_slice(&inventory.count.to_le_bytes());
        Some(Self { bytes, stored, mac })
    }

    /// Use only the chosen slot's payload, against the authenticated inventory
    /// identity returned by begin. An invalid v3 checkpoint cannot restart at zero.
    #[inline(never)]
    pub fn resume(
        stored: &'a mut Stored, bytes: &'a mut [u8; STATE_BYTES], inventory: &Inventory, mac: &'a dyn ProgressMac,
    ) -> Option<Self> {
        if !stored.can_abort() || !stored.frontier || stored.progress_len != STATE_BYTES {
            return None;
        }
        let state = Self { bytes, stored, mac };
        if !inventory.valid() || state.fence() != &inventory.fence || state.bytes[ROOT..SOURCE_COUNT] != inventory.root
            || state.source_count() != inventory.count || !state.valid_shape()
            || !state.authentic()
        {
            return None;
        }
        Some(state)
    }

    fn fence(&self) -> &Hash {
        &self.bytes.as_chunks::<32>().0[0]
    }

    fn source_count(&self) -> u32 {
        get32(self.bytes, SOURCE_COUNT)
    }

    pub fn staged_count(&self) -> u32 {
        get32(self.bytes, STAGED_COUNT)
    }

    pub fn last_book(&self) -> Option<&Book> {
        (self.staged_count() != 0).then(|| &self.bytes[LAST_BOOK..].as_chunks::<16>().0[0])
    }

    fn peaks(&self) -> &[Hash] {
        self.bytes[PEAKS..].as_chunks::<32>().0
    }

    fn authentic(&self) -> bool {
        self.mac.verify(self.fence(), self.bytes, self.stored.tag())
    }

    fn valid_shape(&self) -> bool {
        let count = self.staged_count();
        count <= self.source_count()
            && (count != 0 || zero(&self.bytes[LAST_BOOK..PEAKS]))
            && self.peaks().iter().enumerate().all(|(level, hash)| count & (1 << level) != 0 || zero(hash))
    }

    /// Fold one acknowledged manifest leaf. Occupancy is encoded by the
    /// binary leaf count, leaving unused peaks in their canonical zero form.
    #[inline(never)]
    pub fn push<D: Digest>(&mut self, book: &Book, mut leaf: Hash) -> Option<()> {
        let count = self.staged_count();
        if count == self.source_count() || self.last_book().is_some_and(|last| last >= book) {
            return None;
        }
        let peaks = self.bytes[PEAKS..].as_chunks_mut::<32>().0;
        let level = count.trailing_ones() as usize;
        for peak in &mut peaks[..level] {
            leaf = node::<D>(peak, &leaf);
            peak.fill(0);
        }
        peaks[level] = leaf;
        self.bytes[STAGED_COUNT..LAST_BOOK].copy_from_slice(&(count + 1).to_le_bytes());
        self.bytes[LAST_BOOK..PEAKS].copy_from_slice(book);
        Some(())
    }

    /// RFC 6962 odd-tail folding, with the wire protocol's zero empty root.
    #[inline(never)]
    pub fn root<D: Digest>(&self) -> Option<Hash> {
        let count = self.staged_count();
        if count != self.source_count() {
            return None;
        }
        let mut right = None;
        for (level, left) in self.peaks().iter().enumerate() {
            if count & (1 << level) != 0 {
                right = Some(right.map_or(*left, |right| node::<D>(left, &right)));
            }
        }
        Some(right.unwrap_or([0; 32]))
    }

    /// Advance this handle only after the new prefix is durable and read back.
    /// An unconfirmed write needs a journal read before the next attempt.
    #[inline(never)]
    pub fn save<F: SlotFile + ?Sized, D: Digest>(&mut self, file: &mut F, sector: &mut Sector) -> Saved<()> {
        let tag = self.mac.tag(self.fence(), self.bytes);
        let target = Target { version: MERKLE, ..self.stored.seen.target(false) };
        write_payload::<F, D>(file, self.stored, self.bytes, &tag, FLAG_PROGRESS, target, sector)
            .map(|(seen, _)| {
                self.stored.seen = seen;
                self.stored.format = Format::V2;
                self.stored.mirrored = false;
                self.stored.tag = tag;
                self.stored.progress_len = STATE_BYTES;
                self.stored.frontier = true;
            })
    }

    /// Freeze the package assembled from the complete, confirmed root. Once
    /// drafted, the package goes through the same mirror and signer as v2.
    #[inline(never)]
    pub fn freeze<F: SlotFile + ?Sized, D: Digest>(
        &self, file: &mut F, package: &[u8], tag: &Hash, sector: &mut Sector,
    ) -> Saved<Wrote> {
        if self.staged_count() != self.source_count() || !self.stored.frontier || !self.authentic()
            || package.is_empty() || package.len() > MAX_PACKAGE
        {
            return unwritten(file);
        }
        write_payload::<F, D>(file, self.stored, package, tag, FLAG_PREPARED, self.stored.package_target(), sector)
            .map(|(_, wrote)| wrote)
    }
}

pub fn leaf_hash<D: Digest>(canonical_manifest_row: &[u8]) -> Hash {
    let mut hash = D::default();
    hash.update(&[0]);
    hash.update(canonical_manifest_row);
    hash.finish()
}

#[inline(never)]
fn node<D: Digest>(left: &Hash, right: &Hash) -> Hash {
    let mut hash = D::default();
    hash.update(&[1]);
    hash.update(left);
    hash.update(right);
    hash.finish()
}
