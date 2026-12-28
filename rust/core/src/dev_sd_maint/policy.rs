// SPDX-License-Identifier: MIT
//! Strict path hygiene, secret denylists and allowlists for bench-only USB SD maintenance.
//! Pure functions with zero allocation or I/O.
use core::ffi::CStr;

use crate::dev_put::PATH_BYTES;

pub const ROOT: &CStr = c"/newt-sd";
pub const MAX_GET_BYTES: u64 = 65_536;
pub const MAX_LS_ENTRIES: usize = 512;
pub const MAX_LS_SCAN: usize = 2048;
pub const MAX_LS_NAME_BYTES: usize = 200;
pub const GET_CHUNK_BYTES: usize = 200;
pub const MAX_REL_PATH_BYTES: usize = PATH_BYTES - 10; // "/newt-sd/" (9) + NUL (1)

const _: () = assert!(ROOT.to_bytes().len() == 8);

/// Why a candidate path was refused before any card call.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PathError {
    /// Malformed hex, traversal, control/non-ASCII bytes, FAT alias/reserved name or bound overflow.
    Invalid,
    /// Well-formed path outside the operation's allowlist or on its hard secret denylist.
    Forbidden,
}

/// The only four directories `SDLS` may list.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LsDir {
    RootEpub,
    State,
    Stats,
    Sync,
}

impl LsDir {
    pub const fn card_path(self) -> &'static CStr {
        match self {
            Self::RootEpub => c"/newt-sd",
            Self::State => c"/newt-sd/Newt/State",
            Self::Stats => c"/newt-sd/Newt/Stats",
            Self::Sync => c"/newt-sd/Newt/Sync",
        }
    }

    /// Whether a directory entry name in this directory may be listed.
    /// Card root lists `.epub` regular files only; other allowlisted directories
    /// list regular files (caller checks `Stat::File`).
    pub fn entry_included(self, name: &[u8]) -> bool {
        if name.is_empty() || name == b"." || name == b".." {
            return false;
        }
        match self {
            Self::RootEpub => is_epub_name(name),
            Self::State | Self::Stats | Self::Sync => true,
        }
    }
}

/// Decodes a hex-encoded relative path into `out`, accepting printable ASCII only.
pub fn decode_rel_hex<'a>(hex: &str, out: &'a mut [u8]) -> Option<&'a str> {
    let bytes = hex.as_bytes();
    if bytes.is_empty() || bytes.len() % 2 != 0 {
        return None;
    }
    let size = bytes.len() / 2;
    if size > MAX_REL_PATH_BYTES || size > out.len() {
        return None;
    }
    for (dest, pair) in out[..size].iter_mut().zip(bytes.chunks_exact(2)) {
        let byte = (hex_nibble(pair[0])? << 4) | hex_nibble(pair[1])?;
        if !(0x20..=0x7e).contains(&byte) {
            return None;
        }
        *dest = byte;
    }
    core::str::from_utf8(&out[..size]).ok()
}

fn hex_nibble(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

/// Strict ASCII filename component check. Rejects traversal, separators,
/// control/non-ASCII bytes, trailing dot/space, DOS device names, `dev_put`
/// scratch/marker names and FatFs short-alias `~` names.
fn component_ok(name: &[u8]) -> bool {
    if name.is_empty() || name.len() > 255 || name == b"." || name == b".." {
        return false;
    }
    if name.windows(2).any(|pair| pair == b"..") {
        return false;
    }
    if matches!(name.last(), Some(b'.' | b' ')) {
        return false;
    }
    if !name.iter().all(|&b| {
        (0x20..=0x7e).contains(&b)
            && !matches!(b, b'<' | b'>' | b':' | b'"' | b'/' | b'\\' | b'|' | b'?' | b'*' | b'~')
    }) {
        return false;
    }
    let reserved = [
        b"NEWT.PUT".as_slice(),
        b"NEWT.OLD",
        b"NEWT.MRK",
        b".newt-put",
        b".newt-old",
        b".newt-old-name",
    ];
    if reserved.iter().any(|word| name.eq_ignore_ascii_case(word)) {
        return false;
    }
    let stem = name.split(|&b| b == b'.').next().unwrap_or_default();
    let device = [b"CON".as_slice(), b"PRN", b"AUX", b"NUL"]
        .iter()
        .any(|word| stem.eq_ignore_ascii_case(word))
        || (stem.len() == 4
            && (stem[..3].eq_ignore_ascii_case(b"COM") || stem[..3].eq_ignore_ascii_case(b"LPT"))
            && matches!(stem[3], b'1'..=b'9'));
    !device
}

/// Universal path hygiene for all relative paths (`SDGET`, `SDRM`, non-`.` `SDLS`).
pub fn hygiene_ok(rel: &[u8]) -> bool {
    if rel.is_empty() || rel.len() > MAX_REL_PATH_BYTES {
        return false;
    }
    if rel[0] == b'/' || rel[rel.len() - 1] == b'/' {
        return false;
    }
    if rel.contains(&b'\\') {
        return false;
    }
    if !rel.iter().all(|&b| (0x20..=0x7e).contains(&b)) {
        return false;
    }
    rel.split(|&b| b == b'/').all(component_ok)
}

/// Case-insensitive `.epub` suffix with a non-empty stem.
pub fn is_epub_name(name: &[u8]) -> bool {
    name.len() > 5 && name[name.len() - 5..].eq_ignore_ascii_case(b".epub")
}

/// Hard secret denylist: Wi-Fi credentials (`newt-net.nrs` and any set-aside/temp
/// sibling `newt-net.nrs.*`) are NEVER read or deleted.
fn is_wifi_creds_path(rel: &str) -> bool {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    name.eq_ignore_ascii_case("newt-net.nrs")
        || (name.len() > 13 && name.as_bytes()[..13].eq_ignore_ascii_case(b"newt-net.nrs."))
}

/// Hard secret denylist for `SDGET`: Wi-Fi credentials, `Newt/Sync/*` invite tokens, and any `.epub`.
fn is_secret_denied_read(rel: &str) -> bool {
    if is_wifi_creds_path(rel) {
        return true;
    }
    if rel.eq_ignore_ascii_case("Newt/Sync")
        || (rel.len() >= 10 && rel.as_bytes()[..10].eq_ignore_ascii_case(b"Newt/Sync/"))
    {
        return true;
    }
    rel.len() >= 5 && rel.as_bytes()[rel.len() - 5..].eq_ignore_ascii_case(b".epub")
}

/// Hard secret denylist for `SDRM`: Wi-Fi credentials are NEVER deleted.
fn is_secret_denied_remove(rel: &str) -> bool {
    is_wifi_creds_path(rel)
}

/// Validates an `SDLS` directory argument.
pub fn validate_ls_dir(rel: &str) -> Result<LsDir, PathError> {
    if rel == "." {
        return Ok(LsDir::RootEpub);
    }
    if !hygiene_ok(rel.as_bytes()) {
        return Err(PathError::Invalid);
    }
    match rel {
        "Newt/State" => Ok(LsDir::State),
        "Newt/Stats" => Ok(LsDir::Stats),
        "Newt/Sync" => Ok(LsDir::Sync),
        _ => Err(PathError::Forbidden),
    }
}

/// Validates an `SDGET` file path and writes its NUL-terminated `/newt-sd/<rel>` card path into `out`.
pub fn validate_get_path_into(rel: &str, out: &mut [u8]) -> Result<(), PathError> {
    if !hygiene_ok(rel.as_bytes()) {
        return Err(PathError::Invalid);
    }
    if is_secret_denied_read(rel) {
        return Err(PathError::Forbidden);
    }
    let Some(name) = rel
        .strip_prefix("Newt/State/")
        .or_else(|| rel.strip_prefix("Newt/Stats/"))
    else {
        return Err(PathError::Forbidden);
    };
    if name.contains('/') {
        return Err(PathError::Forbidden);
    }
    write_card_path(rel, out)
}

#[cfg(test)]
pub fn validate_get_path(rel: &str) -> Result<[u8; PATH_BYTES], PathError> {
    let mut out = [0u8; PATH_BYTES];
    validate_get_path_into(rel, &mut out)?;
    Ok(out)
}

fn is_lower_hex(b: u8) -> bool {
    b.is_ascii_digit() || (b'a'..=b'f').contains(&b)
}

fn is_state_book_nrs(name: &str) -> bool {
    let bytes = name.as_bytes();
    bytes.len() == 19
        && &bytes[..2] == b"nb"
        && bytes[2..15].iter().all(|&b| is_lower_hex(b))
        && &bytes[15..] == b".nrs"
}

fn is_state_hub_file(name: &str) -> bool {
    let bytes = name.as_bytes();
    bytes.starts_with(b"newt-hub")
        && !is_epub_name(bytes)
        && bytes[8..]
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

fn is_stats_rm_file(name: &str) -> bool {
    use crate::reading_state_namespace::numbered_namespace;

    if let Some(stem) = name.strip_suffix(".nrs") {
        return matches!(
            stem,
            "newt-stats"
                | "newt-stats-sk"
                | "newt-stats-ci"
                | "newt-stats-cp"
                | "newt-stats-sy"
                | "newt-import"
        ) || numbered_namespace(stem, *b"sm", 6, false)
            || numbered_namespace(stem, *b"sb", 13, true)
            || numbered_namespace(stem, *b"st", 13, true)
            || numbered_namespace(stem, *b"sd", 13, true)
            || numbered_namespace(stem, *b"se", 13, true)
            || numbered_namespace(stem, *b"ci", 13, true);
    }
    if let Some(stem) = name.strip_suffix(".bin") {
        return numbered_namespace(stem, *b"sy", 13, true);
    }
    false
}

/// Validates an `SDRM` file path and writes its NUL-terminated `/newt-sd/<rel>` card path into `out`.
pub fn validate_rm_path_into(rel: &str, out: &mut [u8]) -> Result<(), PathError> {
    if !hygiene_ok(rel.as_bytes()) {
        return Err(PathError::Invalid);
    }
    if is_secret_denied_remove(rel) {
        return Err(PathError::Forbidden);
    }
    let allowed = if let Some(name) = rel.strip_prefix("Newt/State/") {
        !name.contains('/') && (is_state_book_nrs(name) || is_state_hub_file(name))
    } else if let Some(name) = rel.strip_prefix("Newt/Stats/") {
        !name.contains('/') && is_stats_rm_file(name)
    } else if let Some(name) = rel.strip_prefix("Newt/Sync/") {
        !name.contains('/')
    } else if !rel.contains('/') {
        is_epub_name(rel.as_bytes())
    } else {
        false
    };
    if !allowed {
        return Err(PathError::Forbidden);
    }
    write_card_path(rel, out)
}

#[cfg(test)]
pub fn validate_rm_path(rel: &str) -> Result<[u8; PATH_BYTES], PathError> {
    let mut out = [0u8; PATH_BYTES];
    validate_rm_path_into(rel, &mut out)?;
    Ok(out)
}

fn write_card_path(rel: &str, out: &mut [u8]) -> Result<(), PathError> {
    let prefix = ROOT.to_bytes();
    let rel_bytes = rel.as_bytes();
    let total = prefix.len() + 1 + rel_bytes.len();
    if total >= PATH_BYTES || total >= out.len() {
        return Err(PathError::Invalid);
    }
    out[..prefix.len()].copy_from_slice(prefix);
    out[prefix.len()] = b'/';
    out[prefix.len() + 1..total].copy_from_slice(rel_bytes);
    out[total] = 0;
    Ok(())
}
