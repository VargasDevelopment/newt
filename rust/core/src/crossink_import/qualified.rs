// SPDX-License-Identifier: MIT
//! CrossInk 2.0.0 (2cdd6117). Collapse aliases before the existing freeze
//! boundary. A card proves neither independent readers nor disjoint counters.
use super::io::{Files, Found, IoError, Path, read_file};
use super::ImportResult::{self, Cancelled, Unavailable};
use crate::crossink_stats::{self as ci, CrossInkCandidate as Slot};
use crate::wire::{crc32, get32};
use core::ffi::CStr;

type Reader = [u8; 21];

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

pub(super) fn read<F: Files>(
    files: &mut F, directory: &CStr, name: &[u8], bytes: &mut [u8],
) -> Result<usize, ImportResult> {
    let path = Path::new(&[directory.to_bytes(), b"/", name]);
    if path.len != directory.to_bytes().len() + 1 + name.len() {
        return Err(Unavailable);
    }
    let mut n = 0;
    match read_file(files, path.c_str().map_err(|_| Unavailable)?, bytes, &mut n) {
        Found::Failed => Err(Unavailable),
        Found::Missing => Ok(0),
        Found::Read => Ok(n),
    }
}

pub(super) fn visit<F: Files>(
    files: &mut F, directory: &CStr, cancelled: &mut dyn FnMut() -> bool,
    mut inspect: impl FnMut(&mut F, &[u8]) -> Result<(), ImportResult>,
) -> Result<(), ImportResult> {
    let mut dir = match files.open_directory(directory) {
        Ok(dir) => dir,
        Err(IoError::Missing) => return Ok(()),
        Err(_) => return Err(Unavailable),
    };
    let result = loop {
        if cancelled() {
            break Err(Cancelled);
        }
        match files.next(&mut dir) {
            Ok(Some(entry)) => {
                if let Err(error) = inspect(files, entry.name.to_bytes()) {
                    break Err(error);
                }
            }
            Ok(None) => break Ok(()),
            Err(_) => break Err(Unavailable),
        }
    };
    let _ = files.close_directory(dir);
    result
}

fn owner<F: Files>(files: &mut F, directory: &CStr) -> Result<Option<Reader>, ImportResult> {
    for name in [b"stats_origin.bin".as_slice(), b"stats_origin.bin.tmp", b"stats_origin.bin.bak"] {
        let mut b = [0; 37];
        if read(files, directory, name, &mut b)? == 37 && b[0] == 1 && get32(&b, 33) == crc32(&b[..33]) {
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

impl Candidate {
    fn parse(name: &[u8], global: bool) -> Option<Self> {
        let (stem, slot) = if let Some(stem) = name.strip_suffix(b".bak") {
            (stem, Slot::Backup)
        } else if let Some(stem) = name.strip_suffix(b".tmp") {
            (stem, Slot::Temp)
        } else {
            (name, Slot::Primary)
        };
        let stem = stem.strip_suffix(b".bin")?;
        let (family, id) = if global {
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
    fn project(&mut self, b: &mut [u8], global: bool) -> Option<usize> {
        let version = *b.first()?;
        let size = if global {
            match version { 1 => 13, 2 => 17, 3 => 159, 4 => 175, _ => return None }
        } else {
            match version { 1 => 11, 2 => 12, 3 => 16, 4 => 69, 5 => 73, 6 => 75, 7 => 91, _ => return None }
        };
        if self.slot == Slot::Temp && (version != self.family || b.len() != size) {
            return None;
        }
        if b.len() == size + 8 && version >= 3 {
            if crc32(&b[..size + 4]) != get32(b, size + 4) {
                return None;
            }
            self.sequence = Some(get32(b, size));
        } else if b.len() != size {
            return None;
        }
        if global {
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
    files: &mut F, root: &CStr, name: Option<&[u8]>, out: &mut [u8],
    cancelled: &mut dyn FnMut() -> bool,
) -> Result<Option<(Slot, u8)>, ImportResult> {
    let mut path = Path::new(&[root.to_bytes(), b"/.crosspoint"]);
    let base = path.len;
    if let Some(name) = name {
        path.append(b"/");
        path.append(name);
    }
    let dir = path.c_str().map_err(|_| Unavailable)?;
    let mut best: Option<Candidate> = None;
    let mut size = 0;
    let mut claim = None;
    visit(files, dir, cancelled, |files, file| {
        let Some(mut next) = Candidate::parse(file, name.is_none()) else { return Ok(()) };
        let mut bytes = [0; 183];
        let len = read(files, dir, file, &mut bytes)?;
        let Some(data) = bytes.get_mut(..len) else { return Ok(()) };
        let Some(n) = next.project(data, name.is_none()) else { return Ok(()) };
        if let Some(old) = &best {
            if old.reader != next.reader && claim.is_none() {
                let mut id = owner(files, dir)?;
                if id.is_none() && name.is_some() {
                    let root_dir = Path::new(&[root.to_bytes(), b"/.crosspoint"]);
                    id = owner(files, root_dir.c_str().map_err(|_| Unavailable)?)?;
                }
                claim = Some(id);
            }
            if !next.preferred(old, claim.flatten()) {
                return Ok(());
            }
        }
        out[..n].copy_from_slice(&data[..n]);
        size = n;
        best = Some(next);
        Ok(())
    })?;
    let Some(best) = best else { return Ok(None) };
    out[size..].fill(0);
    if name.is_none() && size == ci::GLOBAL_BYTES {
        path.truncate(base);
        path.append(b"/daily_reading_");
        path.append(best.reader.split(|&b| b == 0).next().unwrap_or_default());
        super::daily::enrich(files, path.c_str().map_err(|_| Unavailable)?, out, cancelled)?;
    }
    // The durable global format has no temporary slot. A recovered temp is
    // the primary snapshot CrossInk would have promoted.
    let slot = if name.is_none() && best.slot == Slot::Temp { Slot::Primary } else { best.slot };
    Ok(Some((slot, size as u8)))
}
