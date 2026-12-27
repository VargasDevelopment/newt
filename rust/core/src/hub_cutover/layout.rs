// SPDX-License-Identifier: MIT

//! Frozen `.nhc` cutover slot geometry for v1 (`NHC1`, 10,752 B) and Suite 2
//! (`NHC2`, 57,856 B, `u32` payload length + dedicated flags byte) plus
//! sequential v1-to-v2 field mapping.
use crate::hub_roster_state::{MAX_SUCCESSOR, V1_MAX_WRAP};
use crate::hub_slots::migrate::V1Reader;
use crate::hub_slots::{Digest, Layout, SECTOR, Sector, SlotFile};

pub(crate) const LEGACY: u32 = 2;
pub(crate) const MERKLE: u32 = 3;

pub const SEALED_KEY_BYTES: usize = 181;

pub const V1_SECTORS: usize = 10;
pub const V1_FILE_BYTES: usize = (2 * V1_SECTORS + 1) * SECTOR;
pub const V1_MAX_PACKAGE: usize = MAX_SUCCESSOR + 8 * V1_MAX_WRAP + 48;
pub(crate) const V1_PREPARED: u16 = 1 << 15;
pub(crate) const V1_PROGRESS: u16 = 1 << 14;
pub(crate) const V1_TARGET: usize = 12;
pub(crate) const V1_LENGTH: usize = V1_TARGET + 16;
pub(crate) const V1_KEY: usize = V1_LENGTH + 2;
pub(crate) const V1_PACKAGE: usize = V1_KEY + SEALED_KEY_BYTES;
pub(crate) const V1_TAG: usize = V1_PACKAGE + V1_MAX_PACKAGE;
pub(crate) const V1_SUM: usize = V1_SECTORS * SECTOR - 32;
pub(crate) const V1_LAYOUT: Layout = Layout { magic: *b"NHC1", sectors: V1_SECTORS, latest: MERKLE };

pub const SECTORS: usize = 56;
pub const SLOT_BYTES: usize = SECTORS * SECTOR;
pub const FILE_BYTES: usize = (2 * SECTORS + 1) * SECTOR;
pub const MAX_PACKAGE: usize = 24_576;

pub(crate) const FLAG_NONE: u8 = 0;
pub(crate) const FLAG_PREPARED: u8 = 1;
pub(crate) const FLAG_PROGRESS: u8 = 2;

pub(crate) const TARGET: usize = 12;
pub(crate) const LENGTH: usize = TARGET + 16;
pub(crate) const FLAGS: usize = LENGTH + 4;
pub(crate) const RESERVED: usize = FLAGS + 1;
pub(crate) const KEY: usize = RESERVED + 3;
pub(crate) const PACKAGE: usize = KEY + SEALED_KEY_BYTES;
pub(crate) const TAG: usize = PACKAGE + MAX_PACKAGE;
pub(crate) const SUM: usize = SLOT_BYTES - 32;
pub(crate) const LAYOUT: Layout = Layout { magic: *b"NHC2", sectors: SECTORS, latest: MERKLE };

const _: () = assert!(V1_FILE_BYTES == 10_752 && V1_MAX_PACKAGE == 4_563 && V1_TAG + 32 <= V1_SUM);
const _: () = assert!(SLOT_BYTES == 28_672 && FILE_BYTES == 57_856);
const _: () = assert!(KEY == 36 && PACKAGE == 217 && TAG + 32 <= SUM);
const _: () = assert!(SLOT_BYTES >= V1_FILE_BYTES);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Format {
    V1,
    V2,
}

impl Format {
    pub(crate) const fn layout(self) -> Layout {
        match self {
            Self::V1 => V1_LAYOUT,
            Self::V2 => LAYOUT,
        }
    }

    pub(crate) const fn max_package(self) -> usize {
        match self {
            Self::V1 => V1_MAX_PACKAGE,
            Self::V2 => MAX_PACKAGE,
        }
    }

    pub(crate) const fn key_offset(self) -> usize {
        match self {
            Self::V1 => V1_KEY,
            Self::V2 => KEY,
        }
    }

    pub(crate) const fn package_offset(self) -> usize {
        match self {
            Self::V1 => V1_PACKAGE,
            Self::V2 => PACKAGE,
        }
    }

    pub(crate) const fn tag_offset(self) -> usize {
        match self {
            Self::V1 => V1_TAG,
            Self::V2 => TAG,
        }
    }

    pub(crate) const fn sum_offset(self) -> usize {
        match self {
            Self::V1 => V1_SUM,
            Self::V2 => SUM,
        }
    }
}

/// Stream-copy every logical field of an `NHC1` slot into its `NHC2` offset,
/// unpacking the v1 bit-packed `u16` length/flags into `u32` length + `u8` flags.
pub(crate) fn map_v1_to_v2<F: SlotFile + ?Sized, D: Digest>(
    v1: &mut V1Reader<'_, F, D>,
    index: usize,
    sector: &mut Sector,
) -> bool {
    if index == 0 {
        if !v1.copy_into(V1_TARGET, &mut sector[TARGET..LENGTH]) {
            return false;
        }
        let mut raw_len = [0u8; 2];
        if !v1.copy_into(V1_LENGTH, &mut raw_len) {
            return false;
        }
        let packed = u16::from_le_bytes(raw_len);
        let len = u32::from(packed & !(V1_PREPARED | V1_PROGRESS));
        let flag = match packed & (V1_PREPARED | V1_PROGRESS) {
            0 => FLAG_NONE,
            V1_PREPARED => FLAG_PREPARED,
            V1_PROGRESS => FLAG_PROGRESS,
            _ => return false,
        };
        sector[LENGTH..FLAGS].copy_from_slice(&len.to_le_bytes());
        sector[FLAGS] = flag;
        sector[RESERVED..KEY].fill(0);
        if !v1.copy_into(V1_KEY, &mut sector[KEY..PACKAGE]) {
            return false;
        }
        return v1.copy_into(V1_PACKAGE, &mut sector[PACKAGE..SECTOR]);
    }
    v1.map_field(index, sector, V1_PACKAGE, PACKAGE, V1_MAX_PACKAGE)
        && v1.map_field(index, sector, V1_TAG, TAG, 32)
}
