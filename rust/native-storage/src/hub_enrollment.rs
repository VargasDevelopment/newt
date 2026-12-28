// SPDX-License-Identifier: MIT

//! Exact public enrollment bytes (`NHE2`, 9 sectors = 4,608 B dual-slot A/B,
//! with transparent read and atomic migration from `NHE1`, 1,024 B), confirmed
//! on the card before any send. Credentials and genesis remain authoritative in
//! their existing stores.
use crate::hub_file::{CardFile, FileOpen, SECTOR};
use crate::hub_wire::Sha256;
use crate::reading_state::StateFacts;
use crate::Native;
use newt_core::durable::{Choice, choose_slot};
use newt_core::hub_slots::{Digest, Hash};
use newt_core::wire::{get32, put32};
use newt_hub_protocol::crypto::sha256;

pub const V1_MAX_REQUEST: usize = newt_core::hub_roster_state::MAX_GENESIS + 88;
pub const V1_FILE_BYTES: usize = 2 * SECTOR;
const V1_HEADER: usize = 6;

pub const MAX_REQUEST: usize = 1536;
pub const SLOT_SECTORS: usize = 4;
pub const SLOT_BYTES: usize = SLOT_SECTORS * SECTOR;
pub const FILE_BYTES: usize = (2 * SLOT_SECTORS + 1) * SECTOR;

const MAGIC_V1: [u8; 4] = *b"NHE1";
const MAGIC_V2: [u8; 4] = *b"NHE2";
const VERSION_V2: u32 = 1;
const HEADER_V2: usize = 16;
const SUM: usize = SECTOR - 32;

const _: () = assert!(V1_FILE_BYTES == 1024 && V1_HEADER + V1_MAX_REQUEST <= SUM);
const _: () = assert!(SLOT_BYTES == 2048 && FILE_BYTES == 4608);
const _: () = assert!(HEADER_V2 + MAX_REQUEST + 32 <= SLOT_BYTES);
const _: () = assert!(SLOT_BYTES >= V1_FILE_BYTES);

#[derive(Clone, Copy, Eq, PartialEq)]
enum SlotKind {
    EmptyOrCorrupt,
    Newer,
    Valid { sequence: u32, len: usize, sum: Hash },
}

fn scan_v2_slot<N: Native>(
    file: &mut CardFile<'_, N>,
    slot: usize,
    sector: &mut [u8; SECTOR],
    mut output: Option<&mut [u8]>,
) -> Option<SlotKind> {
    let mut sha = Sha256::default();
    let mut version = 0u32;
    let mut sequence = 0u32;
    let mut len = 0usize;
    let mut reserved_ok = true;
    let mut padding_ok = true;
    for i in 0..SLOT_SECTORS {
        let offset = ((slot * SLOT_SECTORS + i) * SECTOR) as u32;
        if !file.read(offset, sector) {
            return None;
        }
        if i == 0 {
            if sector[..4] != MAGIC_V2 {
                return Some(SlotKind::EmptyOrCorrupt);
            }
            version = get32(sector, 4);
            sequence = get32(sector, 8);
            len = usize::from(u16::from_le_bytes([sector[12], sector[13]]));
            reserved_ok = sector[14] == 0 && sector[15] == 0;
        }
        let last = i + 1 == SLOT_SECTORS;
        let held = if last { SUM } else { SECTOR };
        sha.update(&sector[..held]);
        if version == VERSION_V2 && reserved_ok && (1..=MAX_REQUEST).contains(&len) {
            let start = i * SECTOR;
            let end = start + held;
            let payload_end = HEADER_V2 + len;
            let from = HEADER_V2.max(start);
            let to = payload_end.min(end);
            if from < to {
                if let Some(out) = output.as_deref_mut() {
                    let Some(dst) = out.get_mut(from - HEADER_V2..to - HEADER_V2) else {
                        return Some(SlotKind::EmptyOrCorrupt);
                    };
                    dst.copy_from_slice(&sector[from - start..to - start]);
                }
            }
            let pad_from = payload_end.max(start);
            if pad_from < end {
                padding_ok &= sector[pad_from - start..held].iter().all(|&b| b == 0);
            }
        }
    }
    let sum = sha.finish();
    if sector[SUM..] != sum {
        return Some(SlotKind::EmptyOrCorrupt);
    }
    if version != VERSION_V2 {
        return Some(SlotKind::Newer);
    }
    if !reserved_ok || !(1..=MAX_REQUEST).contains(&len) || !padding_ok {
        return Some(SlotKind::EmptyOrCorrupt);
    }
    Some(SlotKind::Valid { sequence, len, sum })
}

/// Outcome of a cold read of `.nhe`, separating an absent or empty/damaged
/// record from an I/O or newer-format refusal.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EnrollmentLoad {
    Loaded(usize),
    Empty,
    Failed,
}

fn load_v1<N: Native>(
    file: &mut CardFile<'_, N>,
    output: &mut [u8],
    sector: &mut [u8; SECTOR],
) -> EnrollmentLoad {
    if !file.read(0, sector) || !file.durable() {
        return EnrollmentLoad::Failed;
    }
    let len = usize::from(u16::from_le_bytes([sector[4], sector[5]]));
    if sector[..4] != MAGIC_V1
        || !(1..=V1_MAX_REQUEST).contains(&len)
        || sector[V1_HEADER + len..SUM].iter().any(|&b| b != 0)
        || sector[SUM..] != sha256(&sector[..SUM])
    {
        return EnrollmentLoad::Empty;
    }
    let Some(dst) = output.get_mut(..len) else {
        return EnrollmentLoad::Failed;
    };
    dst.copy_from_slice(&sector[V1_HEADER..V1_HEADER + len]);
    EnrollmentLoad::Loaded(len)
}

fn write_v2_slot<N: Native>(
    file: &mut CardFile<'_, N>,
    slot: usize,
    sequence: u32,
    request: &[u8],
    sector: &mut [u8; SECTOR],
) -> bool {
    for _ in 0..2 {
        if write_v2_slot_once(file, slot, sequence, request, sector) {
            return true;
        }
    }
    false
}

fn write_v2_slot_once<N: Native>(
    file: &mut CardFile<'_, N>,
    slot: usize,
    sequence: u32,
    request: &[u8],
    sector: &mut [u8; SECTOR],
) -> bool {
    let mut sha = Sha256::default();
    let payload_end = HEADER_V2 + request.len();
    for i in 0..SLOT_SECTORS {
        sector.fill(0);
        let start = i * SECTOR;
        let last = i + 1 == SLOT_SECTORS;
        let held = if last { SUM } else { SECTOR };
        if i == 0 {
            sector[..4].copy_from_slice(&MAGIC_V2);
            put32(sector, 4, VERSION_V2);
            put32(sector, 8, sequence);
            sector[12..14].copy_from_slice(&(request.len() as u16).to_le_bytes());
        }
        let from = HEADER_V2.max(start);
        let to = payload_end.min(start + held);
        if from < to {
            sector[from - start..to - start]
                .copy_from_slice(&request[from - HEADER_V2..to - HEADER_V2]);
        }
        sha.update(&sector[..held]);
        if last {
            let sum = sha.finish();
            sector[SUM..].copy_from_slice(&sum);
        }
        let offset = ((slot * SLOT_SECTORS + i) * SECTOR) as u32;
        if !file.write(offset, sector) {
            return false;
        }
    }
    if !file.commit() {
        return false;
    }
    verify_v2_slot(file, slot, sequence, request, sector)
}

fn verify_v2_slot<N: Native>(
    file: &mut CardFile<'_, N>,
    slot: usize,
    sequence: u32,
    request: &[u8],
    sector: &mut [u8; SECTOR],
) -> bool {
    let mut sha = Sha256::default();
    let payload_end = HEADER_V2 + request.len();
    for i in 0..SLOT_SECTORS {
        sector.fill(0);
        let offset = ((slot * SLOT_SECTORS + i) * SECTOR) as u32;
        if !file.read(offset, sector) {
            return false;
        }
        let start = i * SECTOR;
        let last = i + 1 == SLOT_SECTORS;
        let held = if last { SUM } else { SECTOR };
        if i == 0
            && (sector[..4] != MAGIC_V2
                || get32(sector, 4) != VERSION_V2
                || get32(sector, 8) != sequence
                || sector[12..14] != (request.len() as u16).to_le_bytes()
                || sector[14] != 0
                || sector[15] != 0)
        {
            return false;
        }
        let from = HEADER_V2.max(start);
        let to = payload_end.min(start + held);
        if from < to
            && sector[from - start..to - start] != request[from - HEADER_V2..to - HEADER_V2]
        {
            return false;
        }
        let pad_from = payload_end.max(start);
        if pad_from < start + held && sector[pad_from - start..held].iter().any(|&b| b != 0) {
            return false;
        }
        sha.update(&sector[..held]);
        if last && sector[SUM..] != sha.finish() {
            return false;
        }
    }
    file.durable()
}

fn choose_v2(kinds: [SlotKind; 2]) -> Option<Option<usize>> {
    if kinds.iter().any(|k| *k == SlotKind::Newer) {
        return None;
    }
    let seqs = kinds.map(|k| match k {
        SlotKind::Valid { sequence, .. } => Some(sequence),
        _ => None,
    });
    match choose_slot(seqs, || match kinds {
        [SlotKind::Valid { sum: a, .. }, SlotKind::Valid { sum: b, .. }] => a == b,
        _ => false,
    }) {
        Choice::Ambiguous => None,
        Choice::Empty => Some(None),
        Choice::Slot(slot) => Some(Some(slot)),
    }
}

/// A false result means unconfirmed, including failures after a write.
/// Only a caller holding the durable bootstrap identity may replace this
/// public request. Every retry must pass the same signed bytes.
pub fn save(
    native: &mut impl Native,
    facts: &mut StateFacts,
    state: &'static str,
    request: &[u8],
    sector: &mut [u8; SECTOR],
) -> bool {
    if request.is_empty() || request.len() > MAX_REQUEST {
        return false;
    }
    let Some(mut file) = CardFile::with_legacy(
        native,
        facts,
        state,
        format_args!("newt-hub.nhe"),
        FILE_BYTES,
        V1_FILE_BYTES,
    ) else {
        return false;
    };
    if file.begin(false) != FileOpen::Ready {
        return false;
    }
    // Require the full v2 file (two slots plus trailing barrier sector) before
    // treating the file as v2, matching CardFile's Session::Legacy boundary.
    let (migrating, target_slot, sequence) = if !file.absent() && file.sectors() >= 2 * SLOT_SECTORS + 1
    {
        let Some(k0) = scan_v2_slot(&mut file, 0, sector, None) else { return false };
        let Some(k1) = scan_v2_slot(&mut file, 1, sector, None) else { return false };
        let Some(chosen) = choose_v2([k0, k1]) else { return false };
        match chosen {
            Some(slot) => {
                let SlotKind::Valid { sequence, .. } = [k0, k1][slot] else { return false };
                (false, 1 - slot, sequence.wrapping_add(1))
            }
            None => (true, 1, 1),
        }
    } else if !file.absent() {
        // Legacy NHE1 file in [1,024 .. 4,608): extend without touching NHE1,
        // write disjoint NHE2 slot 1 first, then mirror into slot 0.
        (true, 1, 1)
    } else {
        (false, 0, 1)
    };
    sector.fill(0);
    if !file.make(sector) {
        return false;
    }
    if !write_v2_slot(&mut file, target_slot, sequence, request, sector) {
        return false;
    }
    if migrating && !write_v2_slot(&mut file, 1 - target_slot, sequence.wrapping_add(1), request, sector) {
        return false;
    }
    true
}

/// A cold read of the exact envelope into `output`, reporting whether the
/// record was absent/corrupt or failed to read.
pub fn load_status(
    native: &mut impl Native,
    facts: &mut StateFacts,
    state: &'static str,
    output: &mut [u8],
    sector: &mut [u8; SECTOR],
) -> EnrollmentLoad {
    let Some(mut file) = CardFile::with_legacy(
        native,
        facts,
        state,
        format_args!("newt-hub.nhe"),
        FILE_BYTES,
        V1_FILE_BYTES,
    ) else {
        output.fill(0);
        return EnrollmentLoad::Failed;
    };
    let result = match file.begin(true) {
        FileOpen::Missing | FileOpen::WrongSize => EnrollmentLoad::Empty,
        FileOpen::Failed | FileOpen::Kept => EnrollmentLoad::Failed,
        FileOpen::Ready if file.sectors() >= 2 * SLOT_SECTORS + 1 => {
            match (scan_v2_slot(&mut file, 0, sector, None), scan_v2_slot(&mut file, 1, sector, None)) {
                (Some(k0), Some(k1)) => match choose_v2([k0, k1]) {
                    None => EnrollmentLoad::Failed,
                    Some(None) => load_v1(&mut file, output, sector),
                    Some(Some(slot)) => {
                        let expected = [k0, k1][slot];
                        match scan_v2_slot(&mut file, slot, sector, Some(output)) {
                            Some(copied @ SlotKind::Valid { len, .. })
                                if copied == expected && file.durable() =>
                            {
                                EnrollmentLoad::Loaded(len)
                            }
                            _ => EnrollmentLoad::Failed,
                        }
                    }
                },
                _ => EnrollmentLoad::Failed,
            }
        }
        FileOpen::Ready => load_v1(&mut file, output, sector),
    };
    if !matches!(result, EnrollmentLoad::Loaded(_)) {
        output.fill(0);
    }
    result
}

/// A cold read of the exact envelope into `output`. A corrupt, newer,
/// ambiguous, or unsynced record cannot select public enrollment; the caller
/// also matches its saved payload.
pub fn load(
    native: &mut impl Native,
    facts: &mut StateFacts,
    state: &'static str,
    output: &mut [u8],
    sector: &mut [u8; SECTOR],
) -> Option<usize> {
    match load_status(native, facts, state, output, sector) {
        EnrollmentLoad::Loaded(len) => Some(len),
        EnrollmentLoad::Empty | EnrollmentLoad::Failed => None,
    }
}
