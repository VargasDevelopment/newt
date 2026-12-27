// SPDX-License-Identifier: MIT

//! Frozen `.nhr` slot geometry for v1 (`NHR1`, 16,896 B) and Suite 2 (`NHR2`,
//! 68,096 B) plus sequential v1-to-v2 field mapping.
use crate::hub_slots::migrate::V1Reader;
use crate::hub_slots::{Digest, Layout, SECTOR, Sector, SlotFile};

/// Versions after genesis that one record holds, as the protocol's limit.
pub const VERSIONS: u8 = 64;

/// Legacy v1 (`NHR1`) wire bounds kept for v1-protocol firmware callers.
pub const MAX_BODY: usize = 2327;
pub const MAX_GENESIS: usize = 191;
pub const MAX_SUCCESSOR: usize = 2395;
pub const MAX_TRANSCRIPT: usize = 1214;

/// Suite 2 (`NHR2`) wire bounds accepted inside `NHR2` slots.
pub const MAX_GENESIS_V2: usize = 1377;
pub const MAX_BODY_V2: usize = 12993;
pub const MAX_SUCCESSOR_V2: usize = 13061;
pub const MAX_TRANSCRIPT_V2: usize = 3596;

/// Suite 2 wrap capacity (`1,354 B` hashed `WrapHeader`, `1,408 B` budget).
pub const MAX_WRAP: usize = 1408;

/// The largest part in `NHR2`, with its 2-byte length prefix (`14 KiB`).
pub const PART: usize = 14336;
pub type Part = [u8; PART];

pub const V1_PART: usize = 2560;
pub const V1_MAX_WRAP: usize = 265;
pub const V1_SLOT_BYTES: usize = 16 * SECTOR;
pub const V1_FILE_BYTES: usize = 2 * V1_SLOT_BYTES + SECTOR;

pub const SLOT_BYTES: usize = 66 * SECTOR;
pub const FILE_BYTES: usize = 2 * SLOT_BYTES + SECTOR;

pub(crate) const COLLECTION: usize = 16;
pub(crate) const HEAD: usize = 48;
pub(crate) const ROLE: usize = 49;
pub(crate) const FROZEN: usize = 50;
/// Version of the removal that introduced this epoch. Zero in v1.
pub(crate) const EPOCH_START: usize = 51;
pub(crate) const COUNT: usize = 88;
pub(crate) const TABLE: usize = 96;
pub(crate) const NEWEST: usize = TABLE + VERSIONS as usize * 32;

const V1_STAGED: usize = NEWEST + V1_PART;
const V1_WRAPS: usize = V1_STAGED + V1_PART;
const V1_WRAP_BYTES: usize = 2 + V1_MAX_WRAP + 1;
const V1_FIELDS_END: usize = V1_WRAPS + 2 + 2 * V1_WRAP_BYTES;
const V1_SUM: usize = V1_SLOT_BYTES - 32;

pub(crate) const STAGED: usize = NEWEST + PART;
pub(crate) const WRAPS: usize = STAGED + PART;
/// A length, the wrap and a zero.
pub(crate) const WRAP_BYTES: usize = 2 + MAX_WRAP + 1;
pub(crate) const FIELDS_END: usize = WRAPS + 2 + 2 * WRAP_BYTES;
pub(crate) const SUM: usize = SLOT_BYTES - 32;

const _: () = assert!(V1_FILE_BYTES == 16896 && V1_FIELDS_END == 7802);
const _: () = assert!(SLOT_BYTES == 33792 && FILE_BYTES == 68096);
const _: () = assert!(FIELDS_END == 33640 && FIELDS_END <= SUM && TABLE % 32 == SECTOR % 32);
const _: () = assert!(MAX_SUCCESSOR_V2 + 2 <= PART && MAX_BODY_V2 + 2 <= PART);
const _: () = assert!(MAX_GENESIS_V2 + 2 <= PART && 17 + MAX_TRANSCRIPT_V2 + 2 <= PART);
const _: () = assert!(FIELDS_END - WRAPS <= PART);
const _: () = assert!(SLOT_BYTES >= V1_FILE_BYTES);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Format {
    V1,
    V2,
}

#[derive(Clone, Copy)]
pub(crate) struct Spec {
    pub layout: Layout,
    pub part: usize,
    pub newest: usize,
    pub staged: usize,
    pub wraps: usize,
    pub wrap_bytes: usize,
    pub fields_end: usize,
    pub sum: usize,
    pub max_genesis: usize,
    pub max_body: usize,
    pub max_successor: usize,
    pub max_transcript: usize,
    pub max_wrap: usize,
}

pub(crate) const V1_SPEC: Spec = Spec {
    layout: Layout { magic: *b"NHR1", sectors: V1_SLOT_BYTES / SECTOR, latest: 4 },
    part: V1_PART,
    newest: NEWEST,
    staged: V1_STAGED,
    wraps: V1_WRAPS,
    wrap_bytes: V1_WRAP_BYTES,
    fields_end: V1_FIELDS_END,
    sum: V1_SUM,
    max_genesis: MAX_GENESIS,
    max_body: MAX_BODY,
    max_successor: MAX_SUCCESSOR,
    max_transcript: MAX_TRANSCRIPT,
    max_wrap: V1_MAX_WRAP,
};

pub(crate) const V2_SPEC: Spec = Spec {
    layout: Layout { magic: *b"NHR2", sectors: SLOT_BYTES / SECTOR, latest: 4 },
    part: PART,
    newest: NEWEST,
    staged: STAGED,
    wraps: WRAPS,
    wrap_bytes: WRAP_BYTES,
    fields_end: FIELDS_END,
    sum: SUM,
    max_genesis: MAX_GENESIS_V2,
    max_body: MAX_BODY_V2,
    max_successor: MAX_SUCCESSOR_V2,
    max_transcript: MAX_TRANSCRIPT_V2,
    max_wrap: MAX_WRAP,
};

impl Format {
    pub(crate) const fn spec(self) -> &'static Spec {
        match self {
            Self::V1 => &V1_SPEC,
            Self::V2 => &V2_SPEC,
        }
    }
}

/// Stream-copy every logical field of an `NHR1` slot into its `NHR2` offset.
pub(crate) fn map_v1_to_v2<F: SlotFile + ?Sized, D: Digest>(
    v1: &mut V1Reader<'_, F, D>,
    index: usize,
    sector: &mut Sector,
) -> bool {
    v1.map_field(index, sector, 0, 0, V1_SPEC.newest + V1_SPEC.part)
        && v1.map_field(index, sector, V1_SPEC.staged, V2_SPEC.staged, V1_SPEC.part)
        && v1.map_field(index, sector, V1_SPEC.wraps, V2_SPEC.wraps, 2)
        && v1.map_field(index, sector, V1_SPEC.wraps + 2, V2_SPEC.wraps + 2, V1_SPEC.wrap_bytes)
        && v1.map_field(
            index,
            sector,
            V1_SPEC.wraps + 2 + V1_SPEC.wrap_bytes,
            V2_SPEC.wraps + 2 + V2_SPEC.wrap_bytes,
            V1_SPEC.wrap_bytes,
        )
}

/// A length, the bytes, and zeros to the field's end.
pub(crate) fn draw_sized(draw: &mut dyn FnMut(usize, &[u8]), at: usize, width: usize, bytes: &[u8]) {
    draw(at, &(bytes.len() as u16).to_le_bytes());
    draw(at + 2, bytes);
    draw_zero(draw, at + 2 + bytes.len(), at + width);
}

pub(crate) fn draw_zero(draw: &mut dyn FnMut(usize, &[u8]), mut at: usize, end: usize) {
    const ZERO: [u8; 64] = [0; 64];
    while at < end {
        let bytes = &ZERO[..(end - at).min(ZERO.len())];
        draw(at, bytes);
        at += bytes.len();
    }
}

pub(crate) fn clear_step(draw: &mut dyn FnMut(usize, &[u8])) {
    draw(ROLE, &[0]);
    draw_zero(draw, STAGED, FIELDS_END);
}
