// SPDX-License-Identifier: MIT
//! Fence packs: a write-once snapshot of a card's cells when an origin
//! started. Native reading is the card minus this fence, so the fold path and
//! every local Stats format stay unchanged.
//!
//! A pack is not an NRS file (232-byte pages would cost a cluster each), and
//! its writer streams, so no device holds a whole pack in RAM:
//! - header, 24 bytes: magic `NWTF`, version 1, origin;
//! - entries, 24 bytes each, strictly ascending by key: subject (16), kind,
//!   a zero byte, day (u16), value (u32, never zero);
//! - trailer, 8 bytes: entry count, then FNV-1a of every byte before it.
//!
//! The lineage pins each pack by origin, count and checksum, so a stale,
//! swapped or damaged pack is refused, never read as a fence.
use super::{CellKey, Kind, Origin};
use crate::wire::{get32, put32};

pub const MAGIC: u32 = u32::from_le_bytes(*b"NWTF");
pub const HEADER_BYTES: usize = 24;
pub const ENTRY_BYTES: usize = 24;
pub const TRAILER_BYTES: usize = 8;

/// The identity a writer returns and a lineage pins.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct PackRef {
    origin: Origin,
    count: u32,
    checksum: u32,
}

impl PackRef {
    pub(super) fn from_parts(origin: Origin, count: u32, checksum: u32) -> Self {
        Self { origin, count, checksum }
    }
    pub fn origin(&self) -> Origin {
        self.origin
    }
    pub(super) fn count(&self) -> u32 {
        self.count
    }
    pub(super) fn checksum(&self) -> u32 {
        self.checksum
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PackError {
    /// Damaged, truncated, mis-sized or with an invalid entry.
    Corrupt,
    /// Written by a newer format this firmware cannot read.
    Unsupported,
    /// Cells not strictly ascending.
    Unordered,
    /// A valid pack that is not the one the lineage pins.
    Mismatch,
}

// Continues FNV-1a from `state`; from the offset basis it equals wire::fnv1a.
fn fnv(state: u32, bytes: &[u8]) -> u32 {
    bytes.iter().fold(state, |hash, &byte| (hash ^ u32::from(byte)).wrapping_mul(16_777_619))
}
const FNV_BASIS: u32 = 2_166_136_261;

/// Streams a pack: write [`PackWriter::header`], then each [`PackWriter::push`]
/// result, then the [`PackWriter::finish`] trailer.
pub struct PackWriter {
    origin: Origin,
    checksum: u32,
    count: u32,
    last: Option<CellKey>,
}

impl PackWriter {
    pub fn new(origin: Origin) -> (Self, [u8; HEADER_BYTES]) {
        let mut header = [0; HEADER_BYTES];
        put32(&mut header, 0, MAGIC);
        put32(&mut header, 4, 1);
        header[8..].copy_from_slice(origin.bytes());
        (Self { origin, checksum: fnv(FNV_BASIS, &header), count: 0, last: None }, header)
    }

    /// The entry to append, or None for a zero cell (a fence of zero is the
    /// same as no fence). Keys must ascend strictly.
    pub fn push(&mut self, key: CellKey, value: u32) -> Result<Option<[u8; ENTRY_BYTES]>, PackError> {
        if self.last.is_some_and(|last| last >= key) {
            return Err(PackError::Unordered);
        }
        self.last = Some(key);
        if value == 0 {
            return Ok(None);
        }
        let count = self.count.checked_add(1).ok_or(PackError::Corrupt)?;
        let mut entry = [0; ENTRY_BYTES];
        entry[..16].copy_from_slice(key.subject());
        entry[16] = key.kind() as u8;
        entry[18..20].copy_from_slice(&key.day().to_le_bytes());
        put32(&mut entry, 20, value);
        self.checksum = fnv(self.checksum, &entry);
        self.count = count;
        Ok(Some(entry))
    }

    pub fn finish(self) -> ([u8; TRAILER_BYTES], PackRef) {
        let mut trailer = [0; TRAILER_BYTES];
        put32(&mut trailer, 0, self.count);
        let checksum = fnv(self.checksum, &trailer[..4]);
        put32(&mut trailer, 4, checksum);
        (trailer, PackRef::from_parts(self.origin, self.count, checksum))
    }
}

/// A verified pack borrowed from its bytes.
#[derive(Clone, Copy, Debug)]
pub struct FencePack<'a> {
    pack: PackRef,
    entries: &'a [u8],
}

fn entry((subject, rest): (&[u8], &[u8])) -> Option<(CellKey, u32)> {
    let kind = Kind::from_wire(rest[0])?;
    let value = get32(rest, 4);
    if rest[1] != 0 || value == 0 {
        return None;
    }
    let mut digest = [0; 16];
    digest.copy_from_slice(subject);
    Some((CellKey::new(digest, kind, u16::from_le_bytes([rest[2], rest[3]]))?, value))
}

impl<'a> FencePack<'a> {
    /// Verifies the whole pack before any cell is read.
    pub fn parse(bytes: &'a [u8]) -> Result<Self, PackError> {
        let body = bytes.len().checked_sub(HEADER_BYTES + TRAILER_BYTES).ok_or(PackError::Corrupt)?;
        if get32(bytes, 0) != MAGIC {
            return Err(PackError::Corrupt);
        }
        match get32(bytes, 4) {
            1 => {}
            0 => return Err(PackError::Corrupt),
            _ => return Err(PackError::Unsupported),
        }
        let end = bytes.len() - TRAILER_BYTES;
        let count = get32(bytes, end);
        let checksum = get32(bytes, end + 4);
        if body % ENTRY_BYTES != 0 || body / ENTRY_BYTES != count as usize || fnv(FNV_BASIS, &bytes[..end + 4]) != checksum {
            return Err(PackError::Corrupt);
        }
        let mut origin = [0; 16];
        origin.copy_from_slice(&bytes[8..HEADER_BYTES]);
        let origin = Origin::new(origin).ok_or(PackError::Corrupt)?;
        let pack = Self { pack: PackRef::from_parts(origin, count, checksum), entries: &bytes[HEADER_BYTES..end] };
        let mut last: Option<CellKey> = None;
        for raw in pack.entries.chunks_exact(ENTRY_BYTES) {
            let (key, _) = entry(raw.split_at(16)).ok_or(PackError::Corrupt)?;
            if last.is_some_and(|previous| previous >= key) {
                return Err(PackError::Unordered);
            }
            last = Some(key);
        }
        Ok(pack)
    }

    /// Parses and checks the pack is exactly the one `expected` pins.
    pub fn pinned(bytes: &'a [u8], expected: &PackRef) -> Result<Self, PackError> {
        let pack = Self::parse(bytes)?;
        if pack.pack != *expected {
            return Err(PackError::Mismatch);
        }
        Ok(pack)
    }

    pub fn pack(&self) -> PackRef {
        self.pack
    }

    /// Every cell, ascending by key.
    pub fn cells(&self) -> impl Iterator<Item = (CellKey, u32)> + 'a {
        // parse verified every entry, so none is skipped here.
        self.entries.chunks_exact(ENTRY_BYTES).filter_map(|raw| entry(raw.split_at(16)))
    }
}
