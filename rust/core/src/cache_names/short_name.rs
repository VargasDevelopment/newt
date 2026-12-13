//! One FAT 8.3 directory entry (12 uppercase ASCII bytes) for every cache file
//! across `Index/`, `Pages/`, `Meta/`, and `Imported/`.
//!
//! The lossy 40-bit filename NEVER grants identity: every reader verifies the
//! full cryptographic identity key (digest, route, layout, SDK, policy, CRC/SHA)
//! inside the file payload/header before accepting a hit.
use super::namespace::{Form, Kind};
use super::{Digest, cstr, identity};

const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

/// Every cache file family using uppercase 8.3 short names.
/// Each `(ShortKind, Form)` maps to a globally unique 3-byte uppercase extension
/// so canonical, backup, and temporary files never collide across kinds or
/// require directory context to classify.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ShortKind {
    Page,
    Index,
    Progress,
    Semantic,
    Identity,
    Receipt,
    SourceHints,
}

const EXT_TABLE: &[([u8; 3], ShortKind, Form)] = &[
    (*b"FBP", ShortKind::Page, Form::Canonical),
    (*b"FBK", ShortKind::Page, Form::Backup),
    (*b"FTM", ShortKind::Page, Form::Temporary),
    (*b"IDX", ShortKind::Index, Form::Canonical),
    (*b"BAK", ShortKind::Index, Form::Backup),
    (*b"TMP", ShortKind::Index, Form::Temporary),
    (*b"WRK", ShortKind::Index, Form::Temporary),
    (*b"NPE", ShortKind::Progress, Form::Canonical),
    (*b"PBK", ShortKind::Progress, Form::Backup),
    (*b"PTM", ShortKind::Progress, Form::Temporary),
    (*b"NSM", ShortKind::Semantic, Form::Canonical),
    (*b"SBK", ShortKind::Semantic, Form::Backup),
    (*b"STM", ShortKind::Semantic, Form::Temporary),
    (*b"NCI", ShortKind::Identity, Form::Canonical),
    (*b"CBK", ShortKind::Identity, Form::Backup),
    (*b"CTM", ShortKind::Identity, Form::Temporary),
    (*b"RCP", ShortKind::Receipt, Form::Canonical),
    (*b"RBK", ShortKind::Receipt, Form::Backup),
    (*b"RTM", ShortKind::Receipt, Form::Temporary),
    (*b"SHN", ShortKind::SourceHints, Form::Canonical),
    (*b"HBK", ShortKind::SourceHints, Form::Backup),
    (*b"HTM", ShortKind::SourceHints, Form::Temporary),
];

impl ShortKind {
    #[inline(never)]
    pub fn extension(self, form: Form) -> &'static [u8; 3] {
        for (ext, kind, f) in EXT_TABLE {
            if *kind == self && *f == form {
                return ext;
            }
        }
        b"TMP"
    }

    pub const fn folder(self) -> &'static str {
        match self {
            Self::Page => "Pages",
            Self::Index => "Index",
            Self::Progress | Self::Semantic | Self::Identity => "Meta",
            Self::Receipt | Self::SourceHints => "Imported",
        }
    }

    pub const fn to_kind(self) -> Kind {
        match self {
            Self::Page => Kind::Page,
            Self::Index => Kind::Index,
            Self::Progress => Kind::Progress,
            Self::Semantic => Kind::Semantic,
            Self::Identity => Kind::Identity,
            Self::Receipt => Kind::Receipt,
            Self::SourceHints => Kind::SourceHints,
        }
    }
}

/// Twelve-byte uppercase FAT 8.3 cache filename (`XXXXXXXX.EEE`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ShortName([u8; 12]);

#[inline(never)]
fn encode_stem(bits40: [u8; 5], kind: ShortKind, form: Form) -> ShortName {
    let mut prefix = 0u64;
    let mut i = 0;
    while i < 5 {
        prefix = (prefix << 8) | u64::from(bits40[i]);
        i += 1;
    }
    let mut bytes = [0u8; 12];
    let mut shift = 35u32;
    let mut j = 0;
    while j < 8 {
        bytes[j] = ALPHABET[((prefix >> shift) & 31) as usize];
        shift = shift.wrapping_sub(5);
        j += 1;
    }
    let ext = kind.extension(form);
    bytes[8] = b'.';
    bytes[9] = ext[0];
    bytes[10] = ext[1];
    bytes[11] = ext[2];
    ShortName(bytes)
}

#[inline(never)]
fn classify_ext(ext: &[u8]) -> Option<(ShortKind, Form)> {
    for (candidate, kind, form) in EXT_TABLE {
        if ext == candidate.as_slice() {
            return Some((*kind, *form));
        }
    }
    None
}

fn is_stem_byte(b: u8) -> bool {
    b.is_ascii_uppercase() || (b'2'..=b'7').contains(&b)
}

impl ShortName {
    /// Page / segment / map file in `Cache/Pages/` from its 32-byte route key.
    pub fn for_page(route: &Digest, form: Form) -> Self {
        encode_stem([route[0], route[1], route[2], route[3], route[4]], ShortKind::Page, form)
    }

    /// Book index file in `Cache/Index/` from its 32-byte book digest.
    pub fn for_index(digest: &Digest, form: Form) -> Self {
        encode_stem([digest[0], digest[1], digest[2], digest[3], digest[4]], ShortKind::Index, form)
    }

    /// Book index work file (`XXXXXXXX.WRK`) in `Cache/Index/`.
    pub fn for_index_work(digest: &Digest) -> Self {
        Self::for_index(digest, Form::Temporary).with_index_work()
    }

    /// Replace an Index short name's extension with `WRK` (work file).
    pub(crate) fn with_index_work(mut self) -> Self {
        self.0[9..].copy_from_slice(b"WRK");
        self
    }

    /// Copy into a NUL-terminated 13-byte key buffer (`[u8; 13]`).
    pub fn into_key(self) -> [u8; 13] {
        let mut key = [0u8; 13];
        key[..12].copy_from_slice(&self.0);
        key
    }

    /// Progress estimate record in `Cache/Meta/` from its 32-byte book digest.
    pub fn for_progress(digest: &Digest, form: Form) -> Self {
        encode_stem([digest[0], digest[1], digest[2], digest[3], digest[4]], ShortKind::Progress, form)
    }

    /// Semantic metadata record in `Cache/Meta/`. Mixing `sdk[0]` and all four
    /// policy bytes guarantees distinct stems across policy versions of the same book.
    pub fn for_semantic(digest: &Digest, sdk: &[u8; 20], policy: u32, form: Form) -> Self {
        let p = policy.to_le_bytes();
        encode_stem(
            [
                digest[0] ^ sdk[0],
                digest[1] ^ p[0],
                digest[2] ^ p[1],
                digest[3] ^ p[2],
                digest[4] ^ p[3],
            ],
            ShortKind::Semantic,
            form,
        )
    }

    /// Chapter identity slot (`0..identity::SLOTS`) in `Cache/Meta/`.
    /// XORing `slot` into byte 4 guarantees all three slots for the same book
    /// always have distinct 8.3 stems.
    pub fn for_identity(digest: &Digest, slot: u32, form: Form) -> Option<Self> {
        if slot >= identity::SLOTS {
            return None;
        }
        Some(encode_stem(
            [digest[0], digest[1], digest[2], digest[3], digest[4] ^ (slot as u8)],
            ShortKind::Identity,
            form,
        ))
    }

    /// Imported receipt or source-hints file in `Cache/Imported/` from the
    /// 32-byte catalog-filename route key.
    pub fn for_imported(route_key: &Digest, kind: ShortKind, form: Form) -> Option<Self> {
        if !matches!(kind, ShortKind::Receipt | ShortKind::SourceHints) {
            return None;
        }
        Some(encode_stem(
            [route_key[0], route_key[1], route_key[2], route_key[3], route_key[4]],
            kind,
            form,
        ))
    }

    /// Strict 12-byte uppercase 8.3 parse; consumes bytes before any NUL.
    #[inline(never)]
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let bytes = cstr(bytes);
        if bytes.len() != 12 || bytes[8] != b'.' {
            return None;
        }
        for &b in &bytes[..8] {
            if !is_stem_byte(b) {
                return None;
            }
        }
        classify_ext(&bytes[9..])?;
        let mut arr = [0u8; 12];
        arr.copy_from_slice(bytes);
        Some(Self(arr))
    }

    pub fn kind_form(&self) -> (ShortKind, Form) {
        classify_ext(&self.0[9..]).unwrap_or((ShortKind::Index, Form::Temporary))
    }

    pub fn kind(&self) -> ShortKind {
        self.kind_form().0
    }

    pub fn form(&self) -> Form {
        self.kind_form().1
    }

    pub fn is_canonical(&self) -> bool {
        self.form() == Form::Canonical
    }

    pub fn folder(&self) -> &'static str {
        self.kind().folder()
    }

    #[inline(never)]
    pub fn with_form(mut self, form: Form) -> Self {
        let ext = self.kind().extension(form);
        self.0[9..].copy_from_slice(ext);
        self
    }

    pub fn as_bytes(&self) -> &[u8; 12] {
        &self.0
    }

    pub fn as_str(&self) -> &str {
        // Both constructors admit only uppercase ASCII bytes from ALPHABET,
        // '.', and the static 3-byte ASCII extensions.
        core::str::from_utf8(&self.0).unwrap_or_default()
    }
}

/// Decode 64 lowercase ASCII hex digits into a 32-byte digest.
#[inline(never)]
pub fn parse_hex_digest(hex: &[u8], out: &mut Digest) -> bool {
    if hex.len() != 64 {
        return false;
    }
    fn nibble(c: u8) -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            _ => None,
        }
    }
    for (dst, pair) in out.iter_mut().zip(hex.chunks_exact(2)) {
        let (Some(hi), Some(lo)) = (nibble(pair[0]), nibble(pair[1])) else {
            return false;
        };
        *dst = (hi << 4) | lo;
    }
    true
}
