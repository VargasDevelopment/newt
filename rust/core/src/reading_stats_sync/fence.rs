// SPDX-License-Identifier: MIT
//! Fence packs: a write-once snapshot of a card's cells when an origin
//! started. Native reading is the card minus this fence, so the fold path and
//! every local Stats format stay unchanged.
//!
//! A pack is not an NRS file (232-byte pages would cost a cluster each).
//! Its writer and reader both stream, so no device holds a whole pack in RAM:
//! - header, 24 bytes: magic `NWTF`, version 1, origin;
//! - entries, 24 bytes each, strictly ascending by key: subject (16), kind
//!   (never an import), a zero byte, day or month (u16), value (u32, never
//!   zero);
//! - trailer, 8 bytes: entry count, then FNV-1a of every byte before it.
//!
//! The lineage pins each pack by origin, count and checksum, and the reader
//! checks that pin, so a stale, swapped or damaged pack is refused, never
//! read as a fence.
use super::{CellKey, Kind, Origin};
use crate::wire::{get32, put32};

const MAGIC: u32 = u32::from_le_bytes(*b"NWTF");
const VERSION: u32 = 1;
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

/// Streams a pack: write the header from [`PackWriter::new`], then each
/// [`PackWriter::push`] result, then the [`PackWriter::finish`] trailer. After
/// any error from `push` the pack is unusable: discard it and start again.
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
        put32(&mut header, 4, VERSION);
        header[8..].copy_from_slice(origin.bytes());
        (Self { origin, checksum: fnv(FNV_BASIS, &header), count: 0, last: None }, header)
    }

    /// The entry to append, or None for a zero cell (a fence of zero is the
    /// same as no fence) or an import cell (imports are never fenced). Keys
    /// must ascend strictly.
    pub fn push(&mut self, key: CellKey, value: u32) -> Result<Option<[u8; ENTRY_BYTES]>, PackError> {
        if self.last.is_some_and(|last| last >= key) {
            return Err(PackError::Unordered);
        }
        self.last = Some(key);
        if value == 0 || key.kind().is_import() {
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

/// Reads a pack as it streams in: [`PackReader::new`] with the header and the
/// file's length, [`PackReader::entry`] for each entry in order, then
/// [`PackReader::finish`] with the trailer and the lineage's pin. Cells are
/// only trusted once `finish` succeeds: a caller merges them provisionally
/// and commits nothing before then. After any error the reader stays failed.
pub struct PackReader {
    origin: Origin,
    checksum: u32,
    count: u32,
    /// Entries the file's length holds.
    entries: u32,
    last: Option<CellKey>,
    failed: Option<PackError>,
}

fn entry(raw: &[u8; ENTRY_BYTES]) -> Option<(CellKey, u32)> {
    let (subject, rest) = raw.split_first_chunk::<16>()?;
    let kind = Kind::from_wire(rest[0])?;
    let value = get32(rest, 4);
    if kind.is_import() || rest[1] != 0 || value == 0 {
        return None;
    }
    Some((CellKey::new(*subject, kind, u16::from_le_bytes([rest[2], rest[3]]))?, value))
}

impl PackReader {
    pub fn new(header: &[u8; HEADER_BYTES], length: usize) -> Result<Self, PackError> {
        let body = length.checked_sub(HEADER_BYTES + TRAILER_BYTES).ok_or(PackError::Corrupt)?;
        if get32(header, 0) != MAGIC {
            return Err(PackError::Corrupt);
        }
        match get32(header, 4) {
            VERSION => {}
            0 => return Err(PackError::Corrupt),
            _ => return Err(PackError::Unsupported),
        }
        let entries = u32::try_from(body / ENTRY_BYTES).map_err(|_| PackError::Corrupt)?;
        let mut origin = [0; 16];
        origin.copy_from_slice(&header[8..]);
        let origin = Origin::new(origin).ok_or(PackError::Corrupt)?;
        if body % ENTRY_BYTES != 0 {
            return Err(PackError::Corrupt);
        }
        Ok(Self { origin, checksum: fnv(FNV_BASIS, header), count: 0, entries, last: None, failed: None })
    }

    /// The next cell: valid, and strictly above the one before.
    pub fn entry(&mut self, raw: &[u8; ENTRY_BYTES]) -> Result<(CellKey, u32), PackError> {
        let read = self.check(raw);
        match read {
            Ok((key, _)) => {
                self.checksum = fnv(self.checksum, raw);
                self.count += 1;
                self.last = Some(key);
            }
            Err(error) => self.failed = Some(error),
        }
        read
    }

    fn check(&self, raw: &[u8; ENTRY_BYTES]) -> Result<(CellKey, u32), PackError> {
        if let Some(error) = self.failed {
            return Err(error);
        }
        if self.count == self.entries {
            return Err(PackError::Corrupt);
        }
        let cell = entry(raw).ok_or(PackError::Corrupt)?;
        if self.last.is_some_and(|last| last >= cell.0) {
            return Err(PackError::Unordered);
        }
        Ok(cell)
    }

    /// Checks the trailer seals exactly the entries read (so none was skipped)
    /// and the pack is the one `expected` pins.
    pub fn finish(self, trailer: &[u8; TRAILER_BYTES], expected: &PackRef) -> Result<(), PackError> {
        if let Some(error) = self.failed {
            return Err(error);
        }
        let checksum = fnv(self.checksum, &trailer[..4]);
        if self.count != self.entries || get32(trailer, 0) != self.count || get32(trailer, 4) != checksum {
            return Err(PackError::Corrupt);
        }
        if PackRef::from_parts(self.origin, self.count, checksum) != *expected {
            return Err(PackError::Mismatch);
        }
        Ok(())
    }
}
