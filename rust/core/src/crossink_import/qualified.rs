// SPDX-License-Identifier: MIT
//! CrossInk 2.0.0 (2cdd6117). Collapse aliases before the existing freeze
//! boundary. A card proves neither independent readers nor disjoint counters.
use super::io::{Files, Path, read_entry, read_entry_parts, visit_files};
use super::ImportResult::{self, Unavailable};
use crate::crossink_stats::{self as ci, CrossInkCandidate as Slot};
use crate::wire::{crc32, get32};
use core::ffi::CStr;

pub(super) type Reader = [u8; 21];

const ORIGIN_STEM: &[u8] = b"stats_origin";
const WRAPPER_BYTES: usize = 8;

// Priority order: Primary > Temp > Backup (matches owner claim precedence).
const SLOTS: [(Slot, &[u8]); 3] = [
    (Slot::Primary, b".bin"),
    (Slot::Temp, b".bin.tmp"),
    (Slot::Backup, b".bin.bak"),
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TargetKind {
    Global,
    Book,
}

struct TargetSpec {
    payload_sizes: &'static [u8],
    projected_version: u8,
    projected_bytes: usize,
}

const GLOBAL_SPEC: TargetSpec = TargetSpec {
    payload_sizes: &[13, 17, ci::GLOBAL_BYTES as u8, 175],
    projected_version: 3,
    projected_bytes: ci::GLOBAL_BYTES,
};

const BOOK_SPEC: TargetSpec = TargetSpec {
    payload_sizes: &[11, 12, 16, 69, ci::BOOK_BYTES as u8, 75, 91],
    projected_version: 5,
    projected_bytes: ci::BOOK_BYTES,
};

const fn max_u8(slice: &[u8]) -> usize {
    let mut max = 0;
    let mut i = 0;
    while i < slice.len() {
        if (slice[i] as usize) > max {
            max = slice[i] as usize;
        }
        i += 1;
    }
    max
}

const MAX_SLOT_BYTES: usize = {
    let g = max_u8(GLOBAL_SPEC.payload_sizes);
    let b = max_u8(BOOK_SPEC.payload_sizes);
    (if g > b { g } else { b }) + WRAPPER_BYTES
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
enum Family {
    BookLegacy = 0,
    BookV4 = 1,
    BookV5 = 2,
    BookV6 = 3,
    BookV7 = 4,
    Global = 5,
}

struct FamilySpec {
    family: Family,
    target: TargetKind,
    version: u8,
    stem: &'static [u8],
}

// Single source of truth for CrossInk filename families.
const FAMILIES: [FamilySpec; 6] = [
    FamilySpec { family: Family::BookLegacy, target: TargetKind::Book, version: 0, stem: b"stats" },
    FamilySpec { family: Family::BookV4, target: TargetKind::Book, version: 4, stem: b"stats_v4" },
    FamilySpec { family: Family::BookV5, target: TargetKind::Book, version: 5, stem: b"stats_v5" },
    FamilySpec { family: Family::BookV6, target: TargetKind::Book, version: 6, stem: b"stats_v6" },
    FamilySpec { family: Family::BookV7, target: TargetKind::Book, version: 7, stem: b"stats_v7" },
    FamilySpec { family: Family::Global, target: TargetKind::Global, version: 4, stem: b"global_stats" },
];

const _: () = {
    assert!(ci::GLOBAL_BYTES <= u8::MAX as usize && ci::BOOK_BYTES <= u8::MAX as usize);
    let mut i = 0;
    while i < FAMILIES.len() {
        assert!(FAMILIES[i].family as usize == i);
        i += 1;
    }
};

impl TargetKind {
    const fn spec(self) -> &'static TargetSpec {
        match self {
            Self::Global => &GLOBAL_SPEC,
            Self::Book => &BOOK_SPEC,
        }
    }

    fn payload_size(self, version: u8) -> Option<usize> {
        self.spec()
            .payload_sizes
            .get(usize::from(version.checked_sub(1)?))
            .map(|&n| usize::from(n))
    }
}

impl Family {
    const fn spec(self) -> &'static FamilySpec {
        &FAMILIES[self as usize]
    }

    const fn version(self) -> u8 {
        self.spec().version
    }

    const fn stem(self) -> &'static [u8] {
        self.spec().stem
    }
}

pub(super) enum Target<'a> {
    Global(&'a mut ci::CrossInkGlobalCopy),
    Book(&'a [u8], &'a mut ci::CrossInkCopy<{ ci::BOOK_BYTES }>),
}

impl Target<'_> {
    const fn kind(&self) -> TargetKind {
        match self {
            Self::Global(_) => TargetKind::Global,
            Self::Book(..) => TargetKind::Book,
        }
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

fn split_slot(name: &[u8]) -> Option<(&[u8], Slot)> {
    SLOTS.iter().find_map(|&(slot, suffix)| Some((name.strip_suffix(suffix)?, slot)))
}

fn owner<F: Files>(files: &mut F, directory: &[u8]) -> Result<Option<Reader>, ImportResult> {
    for &(_, suffix) in &SLOTS {
        let mut b = [0; 37];
        if read_entry_parts(files, directory, &[ORIGIN_STEM, suffix], &mut b)? == 37
            && b[0] == 1
            && get32(&b, 33) == crc32(&b[..33])
        {
            let end = b[1..33].iter().position(|&x| x == 0).unwrap_or(32) + 1;
            if b[end..33].iter().all(|&x| x == 0) && let Some(id) = reader(&b[1..end]) {
                return Ok(Some(id));
            }
        }
    }
    Ok(None)
}

#[derive(Debug, Eq, PartialEq)]
struct Candidate {
    reader: Reader,
    family: Family,
    slot: Slot,
    sequence: Option<u32>,
}

fn parse_legacy(name: &[u8], target: TargetKind) -> Option<(Family, Slot)> {
    let (stem, slot) = split_slot(name)?;
    let spec = FAMILIES.iter().find(|s| s.target == target && s.stem == stem)?;
    Some((spec.family, slot))
}

fn qualified_family_exists<F: Files>(
    files: &mut F, dir: &[u8], owner_id: Reader, family: Family,
) -> Result<bool, ImportResult> {
    let id = owner_id.split(|&b| b == 0).next().unwrap_or_default();
    for &(_, suffix) in &SLOTS {
        let mut probe = [0u8; 1];
        if read_entry_parts(files, dir, &[family.stem(), b"_", id, suffix], &mut probe)? > 0 {
            return Ok(true);
        }
    }
    Ok(false)
}

impl Candidate {
    fn parse(name: &[u8], target: TargetKind) -> Option<Self> {
        let (stem, slot) = split_slot(name)?;
        FAMILIES.iter().filter(|s| s.target == target).find_map(|spec| {
            let id = stem.strip_prefix(spec.stem)?.strip_prefix(b"_")?;
            Some(Self { reader: reader(id)?, family: spec.family, slot, sequence: None })
        })
    }

    // Sequence numbers are local to a file pair. Never compare them across
    // devices, or add a second snapshot even if its counter ID has changed.
    fn preferred(&self, old: &Self, owner: Option<Reader>) -> bool {
        if self.reader != old.reader {
            return owner == Some(self.reader) || (owner != Some(old.reader) && self.reader < old.reader);
        }
        if self.family != old.family {
            return self.family.version() > old.family.version();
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
        let kind = target.kind();
        let spec = kind.spec();
        let version = *b.first()?;
        let size = kind.payload_size(version)?;
        let family_version = self.family.version();
        if self.slot == Slot::Temp && (version != family_version || b.len() != size) {
            return None;
        }
        let wrappable = match kind {
            TargetKind::Global => version >= 3,
            TargetKind::Book => version == family_version,
        };
        if b.len() == size + WRAPPER_BYTES && wrappable {
            if crc32(&b[..size + 4]) != get32(b, size + 4) {
                return None;
            }
            self.sequence = Some(get32(b, size));
        } else if b.len() != size {
            return None;
        }
        if kind == TargetKind::Book && version >= 6 {
            let fraction = u16::from_le_bytes([b[73], b[74]]);
            if fraction >= 1000 || (fraction != 0 && b[12..14] == [255; 2]) {
                return None;
            }
        }
        b[0] = version.min(spec.projected_version);
        let n = size.min(spec.projected_bytes);
        let valid = match kind {
            TargetKind::Global => ci::classify_cross_ink_global(&b[..n]) == ci::CrossInkFile::Valid,
            TargetKind::Book => ci::valid_cross_ink_book(&b[..n]),
        };
        valid.then_some(n)
    }
}

const SEEN_QUALIFIED: u8 = 1 << 0;
const SEEN_LEGACY_PRIMARY: u8 = 1 << 1;
const SEEN_LEGACY_BACKUP: u8 = 1 << 2;
const SEEN_LEGACY_TEMP: u8 = 1 << 3;

fn legacy_flag(slot: Slot) -> u8 {
    match slot {
        Slot::Primary => SEEN_LEGACY_PRIMARY,
        Slot::Backup => SEEN_LEGACY_BACKUP,
        Slot::Temp => SEEN_LEGACY_TEMP,
        _ => 0,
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
    let kind = target.kind();
    let mut seen = [0u8; FAMILIES.len()];
    let load_claim = |files: &mut F, claim: &mut Option<Option<Reader>>| -> Result<Option<Reader>, ImportResult> {
        if claim.is_none() {
            let mut id = owner(files, dir.to_bytes())?;
            if id.is_none() && kind == TargetKind::Book {
                id = owner(files, &dir.to_bytes()[..root_len])?;
            }
            *claim = Some(id);
        }
        Ok(claim.flatten())
    };
    visit_files(files, dir, cancelled, |files, file| {
        if let Some((family, slot)) = parse_legacy(file, kind) {
            seen[family as usize] |= legacy_flag(slot);
            return Ok(());
        }
        let Some(mut next) = Candidate::parse(file, kind) else { return Ok(()) };
        seen[next.family as usize] |= SEEN_QUALIFIED;
        let mut bytes = [0; MAX_SLOT_BYTES];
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
    for (spec, &flags) in FAMILIES.iter().zip(&seen) {
        let recovery = flags & (SEEN_LEGACY_BACKUP | SEEN_LEGACY_TEMP);
        if recovery == 0 || (flags & SEEN_LEGACY_PRIMARY) != 0 || (flags & SEEN_QUALIFIED) == 0 {
            continue;
        }
        let Some(owner_id) = load_claim(files, &mut claim)? else { break };
        let owner_local = best.as_ref().is_some_and(|b| b.reader == owner_id && b.family == spec.family)
            || qualified_family_exists(files, dir.to_bytes(), owner_id, spec.family)?;
        if !owner_local {
            continue;
        }
        for &(slot, suffix) in &SLOTS {
            let flag = match slot {
                Slot::Backup => SEEN_LEGACY_BACKUP,
                Slot::Temp => SEEN_LEGACY_TEMP,
                _ => continue,
            };
            if (recovery & flag) == 0 {
                continue;
            }
            let mut bytes = [0; MAX_SLOT_BYTES];
            let len = read_entry_parts(files, dir.to_bytes(), &[spec.stem, suffix], &mut bytes)?;
            let Some(data) = bytes.get_mut(..len) else { continue };
            let mut next = Candidate { reader: owner_id, family: spec.family, slot, sequence: None };
            let Some(n) = next.project(data, &target) else { continue };
            if let Some(old) = &best && !next.preferred(old, Some(owner_id)) {
                continue;
            }
            target.retain(&data[..n], next.slot);
            best = Some(next);
        }
    }
    Ok(best.map(|winner| winner.reader))
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;

    fn other(target: TargetKind) -> TargetKind {
        match target {
            TargetKind::Global => TargetKind::Book,
            TargetKind::Book => TargetKind::Global,
        }
    }

    #[test]
    fn filename_grammar_round_trips_every_family_and_slot() {
        assert_eq!(MAX_SLOT_BYTES, 183);
        for (version, expected) in [(1, 13), (2, 17), (3, ci::GLOBAL_BYTES), (4, 175)] {
            assert_eq!(TargetKind::Global.payload_size(version), Some(expected));
        }
        for version in [0, 5, u8::MAX] {
            assert_eq!(TargetKind::Global.payload_size(version), None);
        }
        for (version, expected) in [
            (1, 11), (2, 12), (3, 16), (4, 69), (5, ci::BOOK_BYTES), (6, 75), (7, 91),
        ] {
            assert_eq!(TargetKind::Book.payload_size(version), Some(expected));
        }
        for version in [0, 8, u8::MAX] {
            assert_eq!(TargetKind::Book.payload_size(version), None);
        }

        // Literal grammar expectations independent of FAMILIES and SLOTS so
        // table regressions fail this test.
        let expected_families: [(TargetKind, Family, u8, &[u8]); 6] = [
            (TargetKind::Book, Family::BookLegacy, 0, b"stats"),
            (TargetKind::Book, Family::BookV4, 4, b"stats_v4"),
            (TargetKind::Book, Family::BookV5, 5, b"stats_v5"),
            (TargetKind::Book, Family::BookV6, 6, b"stats_v6"),
            (TargetKind::Book, Family::BookV7, 7, b"stats_v7"),
            (TargetKind::Global, Family::Global, 4, b"global_stats"),
        ];
        let expected_slots: [(Slot, &[u8]); 3] = [
            (Slot::Primary, b".bin"),
            (Slot::Temp, b".bin.tmp"),
            (Slot::Backup, b".bin.bak"),
        ];
        assert_eq!(FAMILIES.len(), expected_families.len());
        assert_eq!(SLOTS, expected_slots);

        let readers: [&[u8]; 2] = [b"crossink-simulator", b"crossink-0123456789ab"];
        for (spec, &(target, family, version, stem)) in FAMILIES.iter().zip(&expected_families) {
            assert_eq!((spec.target, spec.family, spec.version, spec.stem), (target, family, version, stem));
            assert_eq!(family.stem(), stem);
            assert_eq!(family.version(), version);
            let wrong_target = other(target);
            for &(slot, suffix) in &expected_slots {
                let mut legacy = Vec::from(stem);
                legacy.extend_from_slice(suffix);
                assert_eq!(parse_legacy(&legacy, target), Some((family, slot)));
                assert_eq!(parse_legacy(&legacy, wrong_target), None);
                assert_eq!(Candidate::parse(&legacy, target), None);
                assert_eq!(Candidate::parse(&legacy, wrong_target), None);

                for id in readers {
                    let mut qualified = Vec::from(stem);
                    qualified.push(b'_');
                    qualified.extend_from_slice(id);
                    qualified.extend_from_slice(suffix);
                    assert_eq!(
                        Candidate::parse(&qualified, target),
                        Some(Candidate {
                            reader: reader(id).unwrap(),
                            family,
                            slot,
                            sequence: None,
                        })
                    );
                    assert_eq!(Candidate::parse(&qualified, wrong_target), None);
                    assert_eq!(parse_legacy(&qualified, target), None);
                }
            }
        }
    }

    #[test]
    fn filename_grammar_rejects_malformed_and_mismatched_names() {
        let invalid: &[&[u8]] = &[
            b"",
            b".bin",
            b"global_stats",
            b"global_stats.bak",
            b"global_stats.tmp",
            b"global_stats.bin.bak.tmp",
            b"global_stats.bin.tmp.bak",
            b"global_stats.bin.bak.bak",
            b"global_stats.bin.tmp.tmp",
            b"global_stats.bin.bin",
            b"GLOBAL_STATS.bin",
            b"Global_Stats.bin",
            b"global_stats.BIN",
            b"global_stats.bin.BAK",
            b"global_stats.bin.TMP",
            b"STATS.bin",
            b"stats_V7.bin",
            b"stats_v0.bin",
            b"stats_v1.bin",
            b"stats_v3.bin",
            b"stats_v8.bin",
            b"stats_v9.bin",
            b"stats_v3_crossink-simulator.bin",
            b"stats_v8_crossink-simulator.bin",
            b"stats_v7_crossink-simulator.bin.bak.tmp",
            b"stats_v7_CROSSINK-simulator.bin",
            b"stats_v7_crossink-0123456789AB.bin",
            b"global_statscrossink-simulator.bin",
            b"global_stats__crossink-simulator.bin",
            b"stats_v7crossink-simulator.bin",
            b"stats_v7__crossink-simulator.bin",
            b"stats__crossink-simulator.bin",
            b"global_stats_.bin",
            b"global_stats_crossink-.bin",
            b"global_stats_crossink-0123456789a.bin",
            b"global_stats_crossink-0123456789abc.bin",
            b"global_stats_crossink-0123456789ag.bin",
            b"global_stats_not-a-reader.bin",
            b"stats_v7_crossink-simulator-extra.bin",
        ];
        for &name in invalid {
            for target in [TargetKind::Global, TargetKind::Book] {
                assert_eq!(parse_legacy(name, target), None, "legacy accepted {:?}", name);
                assert_eq!(Candidate::parse(name, target), None, "qualified accepted {:?}", name);
            }
        }
    }
}
