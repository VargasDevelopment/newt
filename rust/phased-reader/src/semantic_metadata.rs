//! MIT; faithful pinned ReaderSemanticMetadata source port.
//! No retained storage reference, index, title, count table or allocation.
#![forbid(unsafe_code)]
use crate::SemanticProjection;
use newt_core::{
    book_semantic_index::{Digest, Index, MAX_SPINE_ITEMS, POLICY_VERSION},
    durable::RecordReadError::{self, MissingOrInvalid, Unreadable},
    page_cache::CacheStorage,
    utf8,
};
pub type Title = [u8; 256];
pub type Key = [u8; 123];
pub const HEADER_BYTES: u32 = 328;
pub const READ_ATTEMPTS: u32 = 32 + (MAX_SPINE_ITEMS as u32 + 7) / 8;
pub const SDK_COMMIT: &[u8; 40] = b"cd6f5b831c8fad899723b6d406586f00c575f021";
pub const SDK: [u8; 20] = [
    0xcd, 0x6f, 0x5b, 0x83, 0x1c, 0x8f, 0xad, 0x89, 0x97, 0x23, 0xb6, 0xd4, 0x06, 0x58, 0x6f, 0x00,
    0xc5, 0x75, 0xf0, 0x21,
];
pub struct ReaderSemanticMetadata;
/// Count-only closed-Home projection; it cannot be applied as reader authority.
#[derive(Default)]
pub struct PositionProjection {
    pub canonical_spines: u32,
    pub chapter_chars: u32,
    pub prefix: u64,
    pub total: u64,
}
#[derive(Default)]
struct Header {
    spines: u32,
    title_length: u32,
}
fn unknown() -> SemanticProjection {
    SemanticProjection {
        digest: [0; 32],
        canonical_spines: 0,
        selected_spine: 0,
        chapter_chars: 0,
        prefix: 0,
        total: 0,
    }
}
fn make_key(digest: &Digest, key: &mut Key, policy: u32) {
    let hex = b"0123456789abcdef";
    key[..3].copy_from_slice(b"sm-");
    for (i, b) in digest.iter().enumerate() {
        key[3 + 2 * i] = hex[(b >> 4) as usize];
        key[4 + 2 * i] = hex[(b & 15) as usize];
    }
    key[67] = b'-';
    key[68..108].copy_from_slice(SDK_COMMIT);
    key[108] = b'-';
    for i in 0..8 {
        key[109 + i] = hex[((policy >> (28 - 4 * i)) & 15) as usize];
    }
    key[117..].copy_from_slice(b".ntsm\0");
}
pub fn invalidate(title: &mut Title, index: &mut Index) {
    title.fill(0);
    index.invalidate();
}
fn valid_title(title: &[u8]) -> bool {
    let mut at = 0;
    let mut scalar = 0;
    while at < title.len() {
        if !utf8::next(Some(title), &mut at, &mut scalar) || scalar == 0 {
            return false;
        }
    }
    true
}
fn get32(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}
fn read(s: &mut impl CacheStorage, key: &Key, offset: u32, out: &mut [u8]) -> Result<(), RecordReadError> {
    (s.read_at(&key[..122], offset, out) == out.len() as i32)
        .then_some(()).ok_or(Unreadable)
}
fn parse_binding(raw: &[u8; 72], d: &Digest, policy: u32) -> Option<Header> {
    if &raw[..8] != b"NTSM0001"
        || u32::from_le_bytes([raw[8], raw[9], raw[10], raw[11]]) != policy
        || &raw[16..48] != d
        || &raw[48..68] != &SDK
        || raw[70] != 0
        || raw[71] != 0
    {
        return None;
    }
    Some(Header {
        spines: u32::from_le_bytes([raw[12], raw[13], raw[14], raw[15]]),
        title_length: u32::from(raw[68]) | (u32::from(raw[69]) << 8),
    })
}
#[inline(never)]
fn begin(
    s: &mut impl CacheStorage,
    d: &Digest,
    canonical: u32,
    t: &mut Title,
    k: &mut Key,
    h: &mut Header,
    preserve: bool,
    policy: u32,
) -> Result<(), RecordReadError> {
    make_key(d, k, policy);
    let bytes = s.record_size(&k[..122])?;
    if bytes < HEADER_BYTES || bytes > HEADER_BYTES + 4 * MAX_SPINE_ITEMS as u32 {
        return Err(MissingOrInvalid);
    }
    let mut raw = [0u8; HEADER_BYTES as usize];
    read(s, k, 0, &mut raw)?;
    let prefix = raw.first_chunk::<72>().ok_or(MissingOrInvalid)?;
    *h = parse_binding(prefix, d, policy).ok_or(MissingOrInvalid)?;
    if h.spines > MAX_SPINE_ITEMS as u32
        || (h.spines != 0 && canonical != 0 && h.spines != canonical)
        || bytes != HEADER_BYTES + 4 * h.spines
        || h.title_length >= 256
    {
        return Err(MissingOrInvalid);
    }
    if preserve {
        if raw[72..] != t[..] {
            return Err(MissingOrInvalid);
        }
    } else {
        t.copy_from_slice(&raw[72..]);
    }
    (valid_title(&t[..h.title_length as usize])
        && t[h.title_length as usize..].iter().all(|v| *v == 0))
        .then_some(()).ok_or(MissingOrInvalid)
}
fn count(
    s: &mut impl CacheStorage,
    k: &Key,
    spine: u32,
    spines: u32,
    b: &mut [u8; 32],
) -> Result<u32, RecordReadError> {
    if spine % 8 == 0 {
        let take = 8.min(spines - spine) as usize * 4;
        read(s, k, HEADER_BYTES + 4 * spine, &mut b[..take])?;
    }
    Ok(get32(&b[(spine % 8) as usize * 4..]))
}
#[inline(never)]
fn finish(s: &mut impl CacheStorage, d: &Digest, k: &Key, h: &Header, policy: u32) -> Result<(), RecordReadError> {
    if h.spines == 0 {
        return Ok(());
    }
    let mut prefix = [0u8; 72];
    read(s, k, 0, &mut prefix)?;
    let Some(checked) = parse_binding(&prefix, d, policy) else {
        // A binding that changed during inspection is no longer a checked record.
        return Err(Unreadable);
    };
    if checked.spines != h.spines || checked.title_length != h.title_length {
        return Err(Unreadable);
    }
    Ok(())
}
impl ReaderSemanticMetadata {
    /// `title` models a readable nullable C string, including its NUL. Rust
    /// requires a terminator inside the supplied slice and first 256 bytes.
    pub fn save(
        s: &mut impl CacheStorage,
        d: &Digest,
        canonical: u32,
        title: Option<&[u8]>,
        index: Option<&Index>,
    ) -> bool {
        let Some(title) = title else {
            return false;
        };
        let Some(length) = title.iter().take(256).position(|v| *v == 0) else {
            return false;
        };
        if !valid_title(&title[..length]) {
            return false;
        }
        let mut spines = 0;
        if let Some(index) = index.filter(|i| i.complete(d, POLICY_VERSION)) {
            if canonical == 0
                || canonical > MAX_SPINE_ITEMS as u32
                || index.chapter_count(d, POLICY_VERSION, canonical).is_some()
            {
                return false;
            }
            for i in 0..canonical {
                if index.chapter_count(d, POLICY_VERSION, i).is_none() {
                    return false;
                }
            }
            spines = canonical;
        }
        let mut key = [0; 123];
        make_key(d, &mut key, POLICY_VERSION);
        let mut prefix = [0; 72];
        prefix[..8].copy_from_slice(b"NTSM0001");
        prefix[8..12].copy_from_slice(&POLICY_VERSION.to_le_bytes());
        prefix[12..16].copy_from_slice(&spines.to_le_bytes());
        prefix[16..48].copy_from_slice(d);
        prefix[48..68].copy_from_slice(&SDK);
        prefix[68..70].copy_from_slice(&(length as u16).to_le_bytes());
        if !s.begin_write(&key[..122]) {
            s.remove(&key[..122]);
            return false;
        }
        let mut good = s.write(&prefix) && s.write(&title[..length]);
        prefix.fill(0);
        let mut remaining = 256 - length;
        while good && remaining != 0 {
            let take = remaining.min(72);
            good = s.write(&prefix[..take]);
            remaining -= take;
        }
        let mut word = [0; 4];
        for spine in 0..spines {
            if !good {
                break;
            }
            let chars = index.and_then(|i| i.chapter_count(d, POLICY_VERSION, spine));
            good = chars.is_some();
            word.copy_from_slice(&chars.unwrap_or(0).to_le_bytes());
            if good {
                good = s.write(&word);
            }
        }
        if good {
            good = s.end_write();
        }
        if !good {
            s.remove(&key[..122]);
        }
        good
    }
    /// Callers reading zero-spine records must run inside a checked cache read
    /// scope (`begin_cache_read`/`finish_cache_read`) for post-read identity verification.
    pub fn load(
        s: &mut impl CacheStorage,
        d: &Digest,
        canonical: u32,
        t: &mut Title,
        index: &mut Index,
    ) -> bool {
        invalidate(t, index);
        let mut key = [0; 123];
        let mut h = Header::default();
        let mut b = [0; 32];
        let mut good = begin(s, d, canonical, t, &mut key, &mut h, false, POLICY_VERSION).is_ok();
        if good && h.spines != 0 {
            good = index.bind(d, POLICY_VERSION, h.spines);
        }
        for spine in 0..h.spines {
            if !good {
                break;
            }
            good = count(s, &key, spine, h.spines, &mut b)
                .is_ok_and(|chars| index.record(d, POLICY_VERSION, spine, chars));
        }
        good = good
            && (h.spines == 0 || index.complete(d, POLICY_VERSION))
            && finish(s, d, &key, &h, POLICY_VERSION).is_ok();
        if !good {
            invalidate(t, index);
        }
        good
    }
    /// Callers reading zero-spine records must run inside a checked cache read
    /// scope (`begin_cache_read`/`finish_cache_read`) for post-read identity verification.
    #[inline(never)]
    pub fn load_projection(
        s: &mut impl CacheStorage,
        d: &Digest,
        canonical: u32,
        selected: u32,
        t: &mut Title,
        p: &mut SemanticProjection,
    ) -> bool {
        t.fill(0);
        *p = unknown();
        let mut position = PositionProjection::default();
        if Self::projection_record(s, d, canonical, selected, t, &mut position, false, POLICY_VERSION).is_err() {
            t.fill(0);
            return false;
        }
        p.canonical_spines = position.canonical_spines;
        p.chapter_chars = position.chapter_chars;
        p.prefix = position.prefix;
        p.total = position.total;
        if p.canonical_spines != 0 {
            p.digest = *d;
            p.selected_spine = selected;
        }
        true
    }
    /// Only a confirmed miss or invalid record permits title-only publication.
    /// A readable record is current when it is complete or holds `title`.
    pub fn inspect_title_record(s: &mut impl CacheStorage, d: &Digest, title: &Title) -> Result<bool, RecordReadError> {
        let mut stored = [0; 256];
        let mut position = PositionProjection::default();
        Self::projection_record(s, d, 0, 0, &mut stored, &mut position, false, POLICY_VERSION)?;
        // One digest has one spine count, so any complete record is this
        // book's; a title-only record must hold the same title.
        Ok(position.canonical_spines != 0 || stored == *title)
    }

    /// Home can display counts produced by an earlier policy as an estimate.
    pub fn load_display_position(
        s: &mut impl CacheStorage,
        d: &Digest,
        canonical: u32,
        selected: u32,
        t: &mut Title,
        p: &mut PositionProjection,
        policy: u32,
    ) -> Result<(), RecordReadError> {
        let had_title = t[0] != 0;
        *p = PositionProjection::default();
        let res = Self::projection_record(s, d, canonical, selected, t, p, had_title, policy);
        if res.is_err() {
            if !had_title {
                t.fill(0);
            }
            *p = PositionProjection::default();
        }
        res
    }
    fn projection_record(
        s: &mut impl CacheStorage,
        d: &Digest,
        canonical: u32,
        selected: u32,
        t: &mut Title,
        p: &mut PositionProjection,
        preserve: bool,
        policy: u32,
    ) -> Result<(), RecordReadError> {
        let mut key = [0; 123];
        let mut h = Header::default();
        let mut b = [0; 32];
        begin(s, d, canonical, t, &mut key, &mut h, preserve, policy)?;
        if h.spines != 0 && selected >= h.spines {
            return Err(MissingOrInvalid);
        }
        p.canonical_spines = h.spines;
        for spine in 0..h.spines {
            let chars = count(s, &key, spine, h.spines, &mut b)?;
            if spine < selected {
                p.prefix += u64::from(chars);
            }
            if spine == selected {
                p.chapter_chars = chars;
            }
            p.total += u64::from(chars);
        }
        finish(s, d, &key, &h, policy)
    }
}
