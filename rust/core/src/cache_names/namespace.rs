use super::{
    cstr,
    short_name::{ShortKind, ShortName},
};
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Kind {
    #[default]
    Unknown,
    Page,
    /// A book index (`.IDX`): block envelope like a page, in its own folder.
    Index,
    Semantic,
    Progress,
    Identity,
    Receipt,
    SourceHints,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Form {
    #[default]
    Canonical,
    Backup,
    Temporary,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PageName {
    pub kind: Kind,
    pub form: Form,
    /// True for pre-P2b long-named cache files (retained for upgrade census/sweep).
    pub legacy: bool,
}
fn is_hex(b: u8) -> bool {
    b.is_ascii_digit() || (b'a'..=b'f').contains(&b)
}

#[inline(never)]
pub fn hex(text: &[u8]) -> bool {
    text.iter().all(|&b| is_hex(b))
}

#[inline(never)]
fn hex_ci(text: &[u8]) -> bool {
    text.iter().all(u8::is_ascii_hexdigit)
}

#[inline(never)]
fn base32hex_ci(text: &[u8]) -> bool {
    text.iter().all(|b| b.is_ascii_digit() || matches!(b.to_ascii_lowercase(), b'a'..=b'v'))
}

#[inline(never)]
fn eq_ci(a: &[u8], b: &[u8]) -> bool {
    a.eq_ignore_ascii_case(b)
}

#[inline(never)]
fn legacy_kind(tail: &[u8]) -> Kind {
    match tail.len() {
        8 if eq_ci(tail, b".receipt") => Kind::Receipt,
        13 if eq_ci(tail, b".source-hints") => Kind::SourceHints,
        61 if eq_ci(&tail[..2], b"-c")
            && matches!(tail[2], b'0'..=b'2')
            && tail[3] == b'-'
            && base32hex_ci(&tail[4..56])
            && matches!(tail[55].to_ascii_lowercase(), b'0' | b'g')
            && eq_ci(&tail[56..], b".ntci") =>
        {
            Kind::Identity
        }
        70 if tail[0] == b'-' && hex_ci(&tail[1..65]) => {
            if eq_ci(&tail[65..], b".fibp") {
                Kind::Page
            } else if eq_ci(&tail[65..], b".fibx") {
                Kind::Index
            } else {
                Kind::Unknown
            }
        }
        73 if eq_ci(&tail[..4], b"-pe-")
            && hex_ci(&tail[4..68])
            && eq_ci(&tail[68..], b".ntpe") =>
        {
            Kind::Progress
        }
        123 if eq_ci(&tail[..4], b"-sm-")
            && hex_ci(&tail[4..68])
            && tail[68] == b'-'
            && hex_ci(&tail[69..109])
            && tail[109] == b'-'
            && hex_ci(&tail[110..118])
            && eq_ci(&tail[118..], b".ntsm") =>
        {
            Kind::Semantic
        }
        _ => Kind::Unknown,
    }
}

impl PageName {
    #[inline(never)]
    pub fn parse(text: Option<&[u8]>) -> Self {
        let Some(text) = text else {
            return Self::default();
        };
        let text = cstr(text);
        if let Some(short) = ShortName::parse(text) {
            let (kind, form) = short.kind_form();
            return Self {
                kind: kind.to_kind(),
                form,
                legacy: false,
            };
        }
        let (stem, form) = if text.len() > 4 && eq_ci(&text[text.len() - 4..], b".bak") {
            (&text[..text.len() - 4], Form::Backup)
        } else if text.len() > 13
            && eq_ci(&text[text.len() - 4..], b".tmp")
            && text[text.len() - 13] == b'.'
            && hex_ci(&text[text.len() - 12..text.len() - 4])
        {
            (&text[..text.len() - 13], Form::Temporary)
        } else {
            (text, Form::Canonical)
        };
        if stem.len() <= 64 || !hex_ci(&stem[..64]) {
            return Self::default();
        }
        let kind = legacy_kind(&stem[64..]);
        Self { kind, form, legacy: kind != Kind::Unknown }
    }
}
pub fn add(total: &mut u64, bytes: u64) -> bool {
    let Some(next) = total.checked_add(bytes) else {
        return false;
    };
    *total = next;
    true
}
/// Typed 8.3 envelope names (`.FBP`/`.IDX` and their backup/temp forms).
pub fn envelope_kind(suffix: &[u8]) -> Option<Kind> {
    match ShortName::parse(suffix)?.kind() {
        ShortKind::Page => Some(Kind::Page),
        ShortKind::Index => Some(Kind::Index),
        _ => None,
    }
}
/// None is the writer's default folder (Pages).
pub fn cache_folder(suffix: Option<&[u8]>) -> Option<&'static str> {
    let short = ShortName::parse(suffix.map(cstr)?)?;
    match short.kind() {
        ShortKind::Page => None,
        kind => Some(kind.folder()),
    }
}
pub const PAGE_QUOTA: u64 = 32 * 1024 * 1024;
pub const PAGE_CANDIDATE: u32 = crate::page_envelope::MAX_EXTENT;
pub const PAGE_CREDIT_UNIT: u32 = 65536;
pub const PAGE_REQUIRED_UNITS: u8 = (PAGE_CANDIDATE / PAGE_CREDIT_UNIT + 1) as u8;
pub const PAGE_ENTRY_CAP: u32 = 128;
pub const PAGE_ENTRY_RESERVE: u32 = 8;
pub const PAGE_ENTRY_GRANT: u8 = (PAGE_ENTRY_CAP - PAGE_ENTRY_RESERVE) as u8;
pub const PAGE_SEGMENT_BATCH: u8 = 4;
/// Book indexes have their own quota, outside Pages, evicted oldest-written
/// first: losing one costs a rebuild, so orphans of deleted books age out
/// under pressure.
pub const INDEX_QUOTA: u64 = 16 * 1024 * 1024;
/// Every FAT lookup scans the folder. Bound that per-file cost while keeping
/// the full census; it runs before a new index, never on a repeat open.
/// The grant (24) is the idle trim's target; an index-building open keeps the
/// folder at 32 or fewer, a spilled build included, unless a delete fails.
/// 32 also bounds deletions per census.
pub const INDEX_ENTRY_CAP: u32 = 32;
pub const INDEX_ENTRY_RESERVE: u32 = 8;
pub const INDEX_ENTRY_GRANT: u8 = (INDEX_ENTRY_CAP - INDEX_ENTRY_RESERVE) as u8;
/// Free credit for one largest index envelope, rounded up like pages.
pub const INDEX_CANDIDATE: u32 = {
    let largest = crate::book_index::payload_bytes(crate::book_index::MAX_MEMBERS, crate::book_index::MAX_SPINE);
    // Checked at compile time: the format's own limits always have a layout.
    assert!(largest.is_some(), "largest index layout");
    let payload = match largest { Some(payload) => payload, None => 0 };
    payload + 4 * crate::page_envelope::blocks(payload) + crate::page_envelope::MANIFEST_BYTES
};
pub const INDEX_REQUIRED_UNITS: u8 = (INDEX_CANDIDATE / PAGE_CREDIT_UNIT + 1) as u8;
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PageNameSet {
    words: [u32; 8],
}
impl PageNameSet {
    fn bits(name: &[u8]) -> [usize; 2] {
        let value = name.iter().fold(2166136261u32, |v, b| {
            (v ^ u32::from(*b)).wrapping_mul(16777619)
        });
        [(value & 255) as usize, ((value >> 16) & 255) as usize]
    }
    pub fn add(&mut self, name: &[u8]) {
        for bit in Self::bits(name) {
            self.words[bit / 32] |= 1u32 << (bit % 32);
        }
    }
    pub fn may_contain(&self, name: &[u8]) -> bool {
        Self::bits(name)
            .iter()
            .all(|&bit| self.words[bit / 32] & (1u32 << (bit % 32)) != 0)
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageCacheNeed {
    pub files: u8,
    pub short_chapter: bool,
    pub keep: PageNameSet,
}
impl Default for PageCacheNeed {
    fn default() -> Self {
        Self {
            files: 1,
            short_chapter: false,
            keep: PageNameSet::default(),
        }
    }
}
