// SPDX-License-Identifier: MIT

//! The main Newt's removal journal (`NHC2`, 57,856 B with `u32` payload length
//! and dedicated flags byte, plus transparent recovery and atomic migration
//! from `NHC1`, 10,752 B). A confirmed sealed key permits staging. A confirmed
//! signed package permits only retrying those exact bytes.
use crate::durable::Choice;
use crate::hub_slots::migrate::put_migrated;
use crate::hub_slots::{
    Begin, Digest, Hash, SECTOR, Saved, Sector, Seen, Session, SlotFile, Target, Wrote, choose,
    overlay, put_with_legacy, scan, unwritten, zero,
};

#[path = "hub_cutover/frontier.rs"]
mod frontier;
#[path = "hub_cutover/layout.rs"]
mod layout;
pub use frontier::{Frontier, Inventory, ProgressMac, STATE_BYTES, leaf_hash};
pub use layout::{
    FILE_BYTES, MAX_PACKAGE, SEALED_KEY_BYTES, SECTORS, SLOT_BYTES, V1_FILE_BYTES, V1_MAX_PACKAGE,
    V1_SECTORS,
};
use layout::{
    FLAG_NONE, FLAG_PREPARED, FLAG_PROGRESS, FLAGS, Format, KEY, LAYOUT, LEGACY, LENGTH, MERKLE,
    PACKAGE, RESERVED, TAG, TARGET, V1_LAYOUT, V1_LENGTH, V1_PREPARED, V1_PROGRESS, V1_TARGET,
    map_v1_to_v2,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Phase {
    Empty,
    Staging,
    Prepared(usize),
    Signed(usize),
}

pub struct Stored {
    seen: Seen,
    format: Format,
    phase: Phase,
    target: Option<[u8; 16]>,
    mirrored: bool,
    tag: Hash,
    progress_len: usize,
    frontier: bool,
}

impl Stored {
    pub fn tag(&self) -> &Hash { &self.tag }
    pub fn progress_len(&self) -> usize { self.progress_len }

    pub fn is_frontier(&self) -> bool { self.frontier }

    pub fn phase(&self) -> Phase {
        self.phase
    }

    /// Commit may only use signed bytes confirmed in both slots.
    pub fn can_publish(&self) -> bool {
        matches!(self.phase, Phase::Signed(_)) && self.mirrored
    }

    pub fn can_abort(&self) -> bool {
        self.phase == Phase::Staging
    }

    pub fn can_sign(&self) -> bool {
        matches!(self.phase, Phase::Prepared(_)) && self.mirrored
    }

    pub fn target(&self) -> Option<&[u8; 16]> {
        self.target.as_ref()
    }

    fn package_target(&self) -> Target {
        if self.frontier {
            Target { version: MERKLE, ..self.seen.target(true) }
        } else {
            write_target(&self.seen, true)
        }
    }

    pub fn holds(&self, wrote: Wrote) -> bool {
        self.seen.chose(wrote)
    }
}

pub struct Work<'a> {
    pub sector: &'a mut Sector,
    pub key: &'a mut [u8; SEALED_KEY_BYTES],
    pub package: &'a mut [u8],
}

struct CutoverScan {
    seen: Seen,
    metadata: [Option<Shape>; 2],
    empty: [bool; 2],
}

fn scan_cutover<F: SlotFile + ?Sized, D: Digest>(
    file: &mut F,
    format: Format,
    work: &mut Work<'_>,
    out: &mut CutoverScan,
) -> bool {
    let layout = format.layout();
    let target_off = if format == Format::V1 { V1_TARGET } else { TARGET };
    out.seen = Seen::EMPTY;
    out.metadata = [None; 2];
    out.empty = [false; 2];
    for slot in [1, 0] {
        let first = slot * layout.sectors;
        if !file.read(first, work.sector) {
            return false;
        }
        // A cut while writing the first empty envelope has never exposed a
        // staging key. Any target or payload requires an intact predecessor.
        out.empty[slot] = zero(work.sector)
            || (work.sector[..4] == layout.magic && zero(&work.sector[target_off..]));
        let Some((envelope, shape)) = read_slot::<F, D>(file, format, slot, work) else {
            return false;
        };
        out.seen.slots[slot] = envelope;
        // An intact slot whose shape we do not understand must never unlock
        // staging over a signed attempt.
        if envelope.is_some() {
            let Some(shape) = shape else {
                return false;
            };
            out.metadata[slot] = Some(shape);
        }
    }
    true
}

/// A read that cannot establish the exact phase refuses to authorize a write.
/// This includes intact newer envelopes and conflicting equal sequences.
#[inline(never)]
pub fn read<F: SlotFile + ?Sized, D: Digest>(file: &mut F, work: &mut Work<'_>) -> Option<Stored> {
    let session = Session(file);
    let empty_stored = |seen, format| Stored {
        seen, format, phase: Phase::Empty, target: None, mirrored: false,
        tag: [0; 32], progress_len: 0, frontier: false,
    };
    match session.0.begin(false) {
        Begin::Missing => return Some(empty_stored(Seen::EMPTY, Format::V2)),
        Begin::Ready => {}
        _ => return None,
    }
    let mut scan_out = CutoverScan { seen: Seen::EMPTY, metadata: [None; 2], empty: [false; 2] };
    // Require the full v2 file (two slots plus trailing barrier sector) before
    // treating the file as v2, matching CardFile's Session::Legacy boundary.
    let (format, empty) = if session.0.sectors() >= 2 * SECTORS + 1 {
        if !scan_cutover::<F, D>(session.0, Format::V2, work, &mut scan_out) {
            return None;
        }
        if scan_out.seen.slots != [None; 2] {
            (Format::V2, scan_out.empty[0] && scan_out.empty[1])
        } else {
            let v2_empty = scan_out.empty;
            if !scan_cutover::<F, D>(session.0, Format::V1, work, &mut scan_out) {
                return None;
            }
            if scan_out.seen.slots != [None; 2] {
                (Format::V1, scan_out.empty[0] && scan_out.empty[1])
            } else if scan_out.empty[0] && scan_out.empty[1] && v2_empty[1] {
                // A cut during NHC1 -> NHC2 migration of a torn-empty NHC1 file
                // leaves NHC1 in [0..20) and zero/torn-empty NHC2 in slot 1.
                // Never treat a torn non-empty NHC2 slot 1 as empty.
                (Format::V1, true)
            } else {
                (Format::V2, v2_empty[0] && v2_empty[1] && scan_out.empty[1])
            }
        }
    } else {
        if !scan_cutover::<F, D>(session.0, Format::V1, work, &mut scan_out) {
            return None;
        }
        (Format::V1, scan_out.empty[0] && scan_out.empty[1])
    };
    let CutoverScan { mut seen, metadata, .. } = scan_out;
    if let [Some(a), Some(b)] = metadata
        && matches!(a.phase, Phase::Signed(_))
        && matches!(b.phase, Phase::Signed(_))
        && a != b
    {
        return None;
    }
    let slot = match choose(&seen.slots, metadata.map(|shape| shape.is_some())) {
        Choice::Empty if empty => return Some(empty_stored(seen, format)),
        Choice::Slot(slot) => slot,
        _ => return None,
    };
    let shape = metadata[slot]?;
    let length = match shape.phase {
        Phase::Prepared(length) | Phase::Signed(length) => length,
        Phase::Staging => shape.progress_len,
        Phase::Empty => 0,
    };
    if length > work.package.len() { return None; }
    if slot == 1 {
        let (envelope, again) = read_slot::<F, D>(session.0, format, slot, work)?;
        if envelope != seen.slots[slot] || again != Some(shape) {
            return None;
        }
    }
    seen.chosen = Some(slot);
    Some(Stored {
        seen,
        format,
        phase: shape.phase,
        target: (shape.phase != Phase::Empty).then_some(shape.target),
        mirrored: metadata[0] == metadata[1],
        tag: shape.tag,
        progress_len: shape.progress_len,
        frontier: shape.frontier,
    })
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct Shape {
    phase: Phase,
    target: [u8; 16],
    payload: [u8; 32],
    tag: Hash,
    progress_len: usize,
    frontier: bool,
}

fn decode_header(format: Format, sector: &Sector) -> Option<(Phase, [u8; 16], usize)> {
    let key_off = format.key_offset();
    let pkg_off = format.package_offset();
    let max_pkg = format.max_package();
    let (target, length, flag) = match format {
        Format::V1 => {
            let target = *sector[V1_TARGET..].first_chunk::<16>()?;
            let packed = u16::from_le_bytes(*sector[V1_LENGTH..].first_chunk::<2>()?);
            let len = usize::from(packed & !(V1_PREPARED | V1_PROGRESS));
            let flag = match packed & (V1_PREPARED | V1_PROGRESS) {
                0 => FLAG_NONE,
                V1_PREPARED => FLAG_PREPARED,
                V1_PROGRESS => FLAG_PROGRESS,
                _ => return None,
            };
            (target, len, flag)
        }
        Format::V2 => {
            if !zero(&sector[RESERVED..KEY]) {
                return None;
            }
            let target = *sector[TARGET..].first_chunk::<16>()?;
            let len = u32::from_le_bytes(*sector[LENGTH..].first_chunk::<4>()?) as usize;
            let flag = sector[FLAGS];
            (target, len, flag)
        }
    };
    match (length, flag) {
        (0, FLAG_NONE) if target == [0; 16] && zero(&sector[key_off..pkg_off]) => Some((Phase::Empty, target, 0)),
        (0, FLAG_NONE) if target != [0; 16] => Some((Phase::Staging, target, 0)),
        (1.., FLAG_PREPARED) if length <= max_pkg && target != [0; 16] => Some((Phase::Prepared(length), target, 0)),
        (1.., FLAG_PROGRESS) if length <= max_pkg && target != [0; 16] => Some((Phase::Staging, target, length)),
        (1.., FLAG_NONE) if length <= max_pkg && target != [0; 16] => Some((Phase::Signed(length), target, 0)),
        _ => None,
    }
}

fn read_slot<F: SlotFile + ?Sized, D: Digest>(
    file: &mut F, format: Format, slot: usize, work: &mut Work<'_>,
) -> Option<(Option<crate::hub_slots::Intact>, Option<Shape>)> {
    let layout = format.layout();
    let key_off = format.key_offset();
    let pkg_off = format.package_offset();
    let tag_off = format.tag_offset();
    let sum_off = format.sum_offset();
    let target_off = if format == Format::V1 { V1_TARGET } else { TARGET };
    let mut shape = None;
    let mut tag = [0; 32];
    let mut progress_len = 0;
    let mut extra = true;
    let mut hash = D::default();
    let envelope = scan::<F, D>(file, layout, slot, work.sector, &mut |index, sector| {
        let at = index * SECTOR;
        if index == 0 {
            if let Some((phase, target, progress)) = decode_header(format, sector) {
                progress_len = progress;
                shape = Some((phase, target));
            }
            work.key.copy_from_slice(&sector[key_off..pkg_off]);
            hash.update(&sector[target_off..pkg_off]);
        }
        let Some((phase, _)) = shape else { return };
        let length = match phase {
            Phase::Prepared(length) | Phase::Signed(length) => length,
            Phase::Staging => progress_len,
            Phase::Empty => 0,
        };
        let end = at + SECTOR;
        let from = at.max(pkg_off);
        let to = end.min(pkg_off + length);
        if from < to {
            let bytes = &sector[from - at..to - at];
            if let Some(target) = work.package.get_mut(from - pkg_off..to - pkg_off) {
                target.copy_from_slice(bytes);
            }
            hash.update(bytes);
        }
        let tag_start = tag_off.max(at);
        let tag_end = (tag_off + 32).min(end);
        if tag_start < tag_end {
            let bytes = &sector[tag_start - at..tag_end - at];
            tag[tag_start - tag_off..tag_end - tag_off].copy_from_slice(bytes);
        }
        let spare = (pkg_off + length).max(at);
        let limit = end.min(tag_off);
        extra &= spare >= limit || zero(&sector[spare - at..limit - at]);
        let spare = (tag_off + 32).max(at);
        let limit = end.min(sum_off);
        extra &= spare >= limit || zero(&sector[spare - at..limit - at]);
    })?;
    let tagged = match shape {
        Some((Phase::Prepared(_) | Phase::Signed(_), _)) => true,
        Some((Phase::Staging, _)) if progress_len != 0 => true,
        _ => tag == [0; 32],
    };
    let frontier = envelope.is_some_and(|record| record.version == MERKLE);
    let valid_frontier = match shape {
        Some((Phase::Staging, _)) => progress_len == STATE_BYTES,
        Some((Phase::Prepared(_) | Phase::Signed(_), _)) => true,
        _ => false,
    };
    let known = envelope.is_some_and(|record| !record.newer) && extra && tagged
        && (!frontier || valid_frontier);
    Some((envelope, shape.filter(|_| known).map(|(phase, target)| Shape {
        phase, target, payload: hash.finish(), tag, progress_len, frontier,
    })))
}

fn write_target(seen: &Seen, mirror: bool) -> Target {
    Target { version: LEGACY, ..seen.target(mirror) }
}

fn commit_slot<F: SlotFile + ?Sized, D: Digest>(
    file: &mut F,
    format: Format,
    seen: Seen,
    target: Target,
    sector: &mut Sector,
    paint: &mut dyn FnMut(usize, &mut Sector) -> bool,
) -> Saved<(Seen, Wrote)> {
    match format {
        Format::V2 => put_with_legacy::<F, D>(file, V1_LAYOUT, LAYOUT, seen, target, sector, paint),
        Format::V1 => put_migrated::<F, D>(
            file,
            V1_LAYOUT,
            LAYOUT,
            seen,
            target,
            sector,
            &mut map_v1_to_v2::<F, D>,
            paint,
        ),
    }
}

/// Save the sealed key and chosen target before sending a begin request.
#[inline(never)]
pub fn prepare<F: SlotFile + ?Sized, D: Digest>(
    file: &mut F, stored: &Stored, target: &[u8; 16], key: &[u8; SEALED_KEY_BYTES],
    sector: &mut Sector,
) -> Saved<Wrote> {
    if stored.phase != Phase::Empty || *target == [0; 16] {
        return unwritten(file);
    }
    let (format, seen) = if stored.seen.chosen.is_none() {
        // Confirm an empty predecessor first. A power cut during key
        // preparation can then retry without judging torn bytes as a key.
        let base = commit_slot::<F, D>(
            file, stored.format, stored.seen, write_target(&stored.seen, false), sector, &mut |_, _| true,
        );
        match base {
            Saved::Saved((seen, _)) => (Format::V2, seen),
            other => return other.map(|(_, wrote)| wrote),
        }
    } else {
        (stored.format, stored.seen)
    };
    commit_slot::<F, D>(file, format, seen, write_target(&seen, false), sector,
        &mut |index, bytes| {
            overlay(bytes, index, TARGET, target);
            overlay(bytes, index, KEY, key);
            true
        })
        .map(|(_, wrote)| wrote)
}

/// Freeze the exact rotation body and wraps before enabling the signer.
#[inline(never)]
pub fn save_draft<F: SlotFile + ?Sized, D: Digest>(
    file: &mut F, stored: &Stored, package: &[u8], draft_tag: &Hash, sector: &mut Sector,
) -> Saved<Wrote> {
    if stored.frontier || stored.phase != Phase::Staging || package.is_empty() || package.len() > MAX_PACKAGE {
        return unwritten(file);
    }
    write_payload::<F, D>(file, stored, package, draft_tag, FLAG_PREPARED, write_target(&stored.seen, true), sector)
        .map(|(_, wrote)| wrote)
}

/// Confirm the prefix of the intended manifest before moving to another row.
#[inline(never)]
pub fn save_progress<F: SlotFile + ?Sized, D: Digest>(
    file: &mut F, stored: &Stored, bytes: &[u8], tag: &Hash, sector: &mut Sector,
) -> Saved<Stored> {
    if stored.frontier || !stored.can_abort() || bytes.is_empty() || bytes.len() > MAX_PACKAGE {
        return unwritten(file);
    }
    write_payload::<F, D>(file, stored, bytes, tag, FLAG_PROGRESS, write_target(&stored.seen, false), sector)
        .map(|(seen, _)| Stored {
            seen, format: Format::V2, phase: Phase::Staging, target: stored.target, mirrored: false,
            tag: *tag, progress_len: bytes.len(), frontier: false,
        })
}

#[inline(never)]
fn write_payload<F: SlotFile + ?Sized, D: Digest>(
    file: &mut F, stored: &Stored, bytes: &[u8], tag: &Hash, flag: u8, mut target: Target, sector: &mut Sector,
) -> Saved<(Seen, Wrote)> {
    let length = (bytes.len() as u32).to_le_bytes();
    target.base = true;
    commit_slot::<F, D>(file, stored.format, stored.seen, target, sector, &mut |index, sector| {
        let start = index * SECTOR;
        let from = (PACKAGE + bytes.len()).max(start);
        let to = (PACKAGE + stored.progress_len).min(start + SECTOR);
        if from < to {
            sector[from - start..to - start].fill(0);
        }
        overlay(sector, index, LENGTH, &length);
        overlay(sector, index, FLAGS, &[flag]);
        overlay(sector, index, RESERVED, &[0; 3]);
        overlay(sector, index, PACKAGE, bytes);
        overlay(sector, index, TAG, tag);
        true
    })
}

/// Turn the frozen draft into a commit by filling only its signature field.
#[inline(never)]
pub fn sign<F: SlotFile + ?Sized, D: Digest>(
    file: &mut F, stored: &Stored, offset: usize, signature: &[u8; 64], sector: &mut Sector,
) -> Saved<Wrote> {
    let Phase::Prepared(len) = stored.phase else { return unwritten(file); };
    if !stored.can_sign() || offset.checked_add(signature.len()).is_none_or(|end| end > len) {
        return unwritten(file);
    }
    let mut target = stored.package_target();
    target.base = true;
    commit_slot::<F, D>(file, stored.format, stored.seen, target, sector, &mut |index, bytes| {
        overlay(bytes, index, LENGTH, &(len as u32).to_le_bytes());
        overlay(bytes, index, FLAGS, &[FLAG_NONE]);
        overlay(bytes, index, RESERVED, &[0; 3]);
        overlay(bytes, index, PACKAGE + offset, signature);
        true
    }).map(|(_, wrote)| wrote)
}

/// Finish copying the chosen draft or signed package after a torn mirror.
#[inline(never)]
pub fn mirror_package<F: SlotFile + ?Sized, D: Digest>(
    file: &mut F, stored: &Stored, sector: &mut Sector,
) -> Saved<Wrote> {
    if !matches!(stored.phase, Phase::Prepared(_) | Phase::Signed(_)) || stored.mirrored {
        return unwritten(file);
    }
    let mut target = stored.package_target();
    target.base = true;
    commit_slot::<F, D>(file, stored.format, stored.seen, target, sector, &mut |_, _| true)
        .map(|(_, wrote)| wrote)
}
