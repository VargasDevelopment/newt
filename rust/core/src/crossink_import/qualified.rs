// SPDX-License-Identifier: MIT
//! CrossInk 2.0.0 (2cdd6117). Collapse aliases before the existing freeze
//! boundary. A card proves neither independent readers nor disjoint counters.
use super::io::{Files, Path, read_entry, visit_files};
use super::ImportResult::{self, Unavailable};
use crate::crossink_stats::{self as ci, CrossInkCandidate as Slot};
use crate::wire::{crc32, get32};
use core::ffi::CStr;

pub(super) type Reader = [u8; 21];

pub(super) enum Target<'a> {
    Global(&'a mut ci::CrossInkGlobalCopy),
    Book(&'a [u8], &'a mut ci::CrossInkCopy<{ ci::BOOK_BYTES }>),
}

impl Target<'_> {
    fn payload_size(&self, version: u8) -> Option<usize> {
        let sizes: &[usize] = match self {
            Self::Global(_) => &[13, 17, ci::GLOBAL_BYTES, 175],
            Self::Book(..) => &[11, 12, 16, 69, ci::BOOK_BYTES, 75, 91],
        };
        sizes.get(usize::from(version.checked_sub(1)?)).copied()
    }

    fn retain(&mut self, data: &[u8], slot: Slot) {
        fn set<const N: usize>(copy: &mut ci::CrossInkCopy<N>, data: &[u8], slot: Slot) {
            copy.bytes[..data.len()].copy_from_slice(data);
            copy.bytes[data.len()..].fill(0);
            copy.size = data.len() as u8;
            copy.status = ci::CrossInkStatus::Imported;
            // A recovered temp represents the primary CrossInk would promote.
            // Only legacy v5 book copies have a durable Temp representation.
            copy.candidate = if slot == Slot::Temp && data.len() != ci::BOOK_BYTES {
                Slot::Primary
            } else {
                slot
            };
        }
        match self {
            Self::Global(copy) => set(copy, data, slot),
            Self::Book(_, copy) => set(copy, data, slot),
        }
    }
}

fn reader(id: &[u8]) -> Option<Reader> {
    if id != b"crossink-simulator" {
        let mac = id.strip_prefix(b"crossink-")?;
        if mac.len() != 12 || !mac.iter().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            return None;
        }
    }
    let mut out = [0; 21];
    out[..id.len()].copy_from_slice(id);
    Some(out)
}

pub(super) fn newer(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) > 0
}

fn owner<F: Files>(files: &mut F, directory: &[u8]) -> Result<Option<Reader>, ImportResult> {
    for name in [b"stats_origin.bin".as_slice(), b"stats_origin.bin.tmp", b"stats_origin.bin.bak"] {
        let mut b = [0; 37];
        if read_entry(files, directory, name, &mut b)? == 37 && b[0] == 1 && get32(&b, 33) == crc32(&b[..33]) {
            let end = b[1..33].iter().position(|&x| x == 0).unwrap_or(32) + 1;
            if b[end..33].iter().all(|&x| x == 0) && let Some(id) = reader(&b[1..end]) {
                return Ok(Some(id));
            }
        }
    }
    Ok(None)
}

struct Candidate {
    reader: Reader,
    family: u8,
    slot: Slot,
    sequence: Option<u32>,
}

fn split_slot(name: &[u8]) -> (&[u8], Slot) {
    if let Some(stem) = name.strip_suffix(b".bak") {
        (stem, Slot::Backup)
    } else if let Some(stem) = name.strip_suffix(b".tmp") {
        (stem, Slot::Temp)
    } else {
        (name, Slot::Primary)
    }
}

fn parse_legacy(name: &[u8], target: &Target<'_>) -> Option<(u8, Slot)> {
    let (stem, slot) = split_slot(name);
    let stem = stem.strip_suffix(b".bin")?;
    let family = if matches!(target, Target::Global(_)) {
        (stem == b"global_stats").then_some(4)?
    } else if stem == b"stats" {
        0
    } else if let [b's', b't', b'a', b't', b's', b'_', b'v', v @ b'4'..=b'7'] = stem {
        v - b'0'
    } else {
        return None;
    };
    Some((family, slot))
}

fn legacy_recovery_name(target: &Target<'_>, family: u8, slot: Slot) -> Option<&'static [u8]> {
    match (target, family, slot) {
        (Target::Global(_), 4, Slot::Backup) => Some(b"global_stats.bin.bak"),
        (Target::Global(_), 4, Slot::Temp) => Some(b"global_stats.bin.tmp"),
        (Target::Book(..), 7, Slot::Backup) => Some(b"stats_v7.bin.bak"),
        (Target::Book(..), 7, Slot::Temp) => Some(b"stats_v7.bin.tmp"),
        (Target::Book(..), 6, Slot::Backup) => Some(b"stats_v6.bin.bak"),
        (Target::Book(..), 6, Slot::Temp) => Some(b"stats_v6.bin.tmp"),
        (Target::Book(..), 5, Slot::Backup) => Some(b"stats_v5.bin.bak"),
        (Target::Book(..), 5, Slot::Temp) => Some(b"stats_v5.bin.tmp"),
        (Target::Book(..), 4, Slot::Backup) => Some(b"stats_v4.bin.bak"),
        (Target::Book(..), 4, Slot::Temp) => Some(b"stats_v4.bin.tmp"),
        (Target::Book(..), 0, Slot::Backup) => Some(b"stats.bin.bak"),
        (Target::Book(..), 0, Slot::Temp) => Some(b"stats.bin.tmp"),
        _ => None,
    }
}

fn qualified_family_exists<F: Files>(
    files: &mut F, dir: &[u8], owner_id: Reader, target: &Target<'_>, family: u8,
) -> Result<bool, ImportResult> {
    let prefix: &[u8] = match (target, family) {
        (Target::Global(_), 4) => b"global_stats_",
        (Target::Book(..), 7) => b"stats_v7_",
        (Target::Book(..), 6) => b"stats_v6_",
        (Target::Book(..), 5) => b"stats_v5_",
        (Target::Book(..), 4) => b"stats_v4_",
        (Target::Book(..), 0) => b"stats_",
        _ => return Ok(false),
    };
    let id = owner_id.split(|&b| b == 0).next().unwrap_or_default();
    for suffix in [b".bin".as_slice(), b".bin.bak", b".bin.tmp"] {
        let mut name = [0u8; 48];
        let total = prefix.len() + id.len() + suffix.len();
        if total > name.len() {
            return Ok(false);
        }
        name[..prefix.len()].copy_from_slice(prefix);
        name[prefix.len()..prefix.len() + id.len()].copy_from_slice(id);
        name[prefix.len() + id.len()..total].copy_from_slice(suffix);
        let mut probe = [0u8; 1];
        if read_entry(files, dir, &name[..total], &mut probe)? > 0 {
            return Ok(true);
        }
    }
    Ok(false)
}

impl Candidate {
    fn parse(name: &[u8], target: &Target<'_>) -> Option<Self> {
        let (stem, slot) = split_slot(name);
        let stem = stem.strip_suffix(b".bin")?;
        let (family, id) = if matches!(target, Target::Global(_)) {
            (4, stem.strip_prefix(b"global_stats_")?)
        } else if let Some([v @ b'4'..=b'7', b'_', id @ ..]) = stem.strip_prefix(b"stats_v") {
            (v - b'0', id)
        } else {
            (0, stem.strip_prefix(b"stats_")?)
        };
        Some(Self { reader: reader(id)?, family, slot, sequence: None })
    }

    // Sequence numbers are local to a file pair. Never compare them across
    // devices, or add a second snapshot even if its counter ID has changed.
    fn preferred(&self, old: &Self, owner: Option<Reader>) -> bool {
        if self.reader != old.reader {
            return owner == Some(self.reader) || (owner != Some(old.reader) && self.reader < old.reader);
        }
        if self.family != old.family {
            return self.family > old.family;
        }
        match (self.sequence, old.sequence) {
            (Some(a), Some(b)) if newer(a, b) || newer(b, a) => newer(a, b),
            (Some(_), None) => true,
            (None, Some(_)) => false,
            _ => (self.slot as u8) < old.slot as u8,
        }
    }

    // Newt stores the v3/v5 projection. Pace fractions and counter IDs are
    // outside that projection. Validate the entire slot before dropping them.
    fn project(&mut self, b: &mut [u8], target: &Target<'_>) -> Option<usize> {
        let version = *b.first()?;
        let size = target.payload_size(version)?;
        if self.slot == Slot::Temp && (version != self.family || b.len() != size) {
            return None;
        }
        let wrappable = match target {
            Target::Global(_) => version >= 3,
            Target::Book(..) => version == self.family,
        };
        if b.len() == size + 8 && wrappable {
            if crc32(&b[..size + 4]) != get32(b, size + 4) {
                return None;
            }
            self.sequence = Some(get32(b, size));
        } else if b.len() != size {
            return None;
        }
        if matches!(target, Target::Global(_)) {
            b[0] = version.min(3);
            let n = size.min(ci::GLOBAL_BYTES);
            (ci::classify_cross_ink_global(&b[..n]) == ci::CrossInkFile::Valid).then_some(n)
        } else {
            if version >= 6 {
                let fraction = u16::from_le_bytes([b[73], b[74]]);
                if fraction >= 1000 || (fraction != 0 && b[12..14] == [255; 2]) {
                    return None;
                }
            }
            b[0] = version.min(5);
            let n = size.min(ci::BOOK_BYTES);
            ci::valid_cross_ink_book(&b[..n]).then_some(n)
        }
    }
}

#[inline(never)]
pub(super) fn select<F: Files>(
    files: &mut F, root: &CStr, mut target: Target<'_>,
    cancelled: &mut dyn FnMut() -> bool,
) -> Result<Option<Reader>, ImportResult> {
    let mut path = Path::new(&[root.to_bytes(), b"/.crosspoint"]);

    let root_len = path.len;
    if let Target::Book(name, _) = &target {
        path.append(b"/");
        path.append(name);
    }
    let dir = path.c_str().map_err(|_| Unavailable)?;
    let mut best: Option<Candidate> = None;
    // Most cards have one reader. Only consult the migration claim if
    // different readers have valid snapshots, or if an interrupted migration
    // left legacy recovery slots behind without a legacy primary.
    let mut claim = None;
    let mut qualified_families = 0u8;
    let mut legacy_primary = 0u8;
    let mut legacy_backup = 0u8;
    let mut legacy_temp = 0u8;
    let is_book = matches!(target, Target::Book(..));
    let load_claim = |files: &mut F, claim: &mut Option<Option<Reader>>| -> Result<Option<Reader>, ImportResult> {
        if claim.is_none() {
            let mut id = owner(files, dir.to_bytes())?;
            if id.is_none() && is_book {
                id = owner(files, &dir.to_bytes()[..root_len])?;
            }
            *claim = Some(id);
        }
        Ok(claim.flatten())
    };
    visit_files(files, dir, cancelled, |files, file| {
        if let Some((family, slot)) = parse_legacy(file, &target) {
            let bit = 1u8 << family;
            match slot {
                Slot::Primary => legacy_primary |= bit,
                Slot::Backup => legacy_backup |= bit,
                Slot::Temp => legacy_temp |= bit,
                _ => {}
            }
            return Ok(());
        }
        let Some(mut next) = Candidate::parse(file, &target) else { return Ok(()) };
        qualified_families |= 1u8 << next.family;
        let mut bytes = [0; 183];
        let len = read_entry(files, dir.to_bytes(), file, &mut bytes)?;
        let Some(data) = bytes.get_mut(..len) else { return Ok(()) };
        let Some(n) = next.project(data, &target) else { return Ok(()) };
        if let Some(old) = &best {
            let owner_id = if old.reader != next.reader {
                load_claim(files, &mut claim)?
            } else {
                claim.flatten()
            };
            if !next.preferred(old, owner_id) {
                return Ok(());
            }
        }
        target.retain(&data[..n], next.slot);
        best = Some(next);
        Ok(())
    })?;
    // CrossInk moves the primary before .bak/.tmp. If migration was interrupted
    // mid-rename, evaluate the owner's remaining legacy recovery slots in the
    // same sequence selection (never when a legacy primary is present).
    let split = (legacy_backup | legacy_temp) & !legacy_primary & qualified_families;
    if split != 0 && let Some(owner_id) = load_claim(files, &mut claim)? {
        for family in 0..8u8 {
            let bit = 1u8 << family;
            if (split & bit) == 0 {
                continue;
            }
            let owner_local = best.as_ref().is_some_and(|b| b.reader == owner_id && b.family == family)
                || qualified_family_exists(files, dir.to_bytes(), owner_id, &target, family)?;
            if !owner_local {
                continue;
            }
            for (slot, mask) in [(Slot::Backup, legacy_backup), (Slot::Temp, legacy_temp)] {
                if (mask & bit) == 0 {
                    continue;
                }
                let Some(file) = legacy_recovery_name(&target, family, slot) else { continue };
                let mut bytes = [0; 183];
                let len = read_entry(files, dir.to_bytes(), file, &mut bytes)?;
                let Some(data) = bytes.get_mut(..len) else { continue };
                let mut next = Candidate { reader: owner_id, family, slot, sequence: None };
                let Some(n) = next.project(data, &target) else { continue };
                if let Some(old) = &best && !next.preferred(old, Some(owner_id)) {
                    continue;
                }
                target.retain(&data[..n], next.slot);
                best = Some(next);
            }
        }
    }
    Ok(best.map(|winner| winner.reader))
}
