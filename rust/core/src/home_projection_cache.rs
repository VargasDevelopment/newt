//! Keyed, CRC-protected in-place A/B Home projection cache (`/newt-sd/Newt/Cache/home.nhp`). MIT.
//!
//! Two fixed 512-byte sectors (1,024 B total) updated in place via monotonic
//! generation + CRC32 — no temp file, unlink, or FAT rename, avoiding FAT
//! rename cross-linking on power loss. Any mismatch, corruption, or read error
//! is a miss and never authorizes showing stale or wrong book data.
use crate::book_semantic_index::POLICY_VERSION;
use crate::wire::{crc32, fnv1a, get32, put32};

pub const TITLE_BYTES: usize = 256;
pub const CHAPTER_BYTES: usize = 96;
pub const SLOT_BYTES: usize = 512;
pub const FILE_BYTES: usize = 2 * SLOT_BYTES;

const HEADER_AT: usize = 0;
const GEN_AT: usize = 12;
const SDK_AT: usize = 16;
const DIGEST_AT: usize = 36;
const NAME_CRC_AT: usize = 68;
const NAME_FNV_AT: usize = 72;
const SPINE_AT: usize = 76;
const CHAR_AT: usize = 80;
const PRESENT_AT: usize = 84;
const PERCENT_AT: usize = 85;
const RESERVED_AT: usize = 86;
const TITLE_AT: usize = 88;
const CHAPTER_AT: usize = TITLE_AT + TITLE_BYTES;
const PAD_AT: usize = CHAPTER_AT + CHAPTER_BYTES;
const CRC_AT: usize = SLOT_BYTES - 4;
const KEY_BYTES: usize = PERCENT_AT - SDK_AT;
const UNKNOWN_PERCENT: u8 = 0xff;
// Bump version when Home projection derivation changes.
const HEADER: [u8; 12] = {
    let p = POLICY_VERSION.to_le_bytes();
    [b'N', b'T', b'H', b'P', b'0', b'0', b'0', b'1', p[0], p[1], p[2], p[3]]
};
const _: () = assert!(PAD_AT == 440 && CRC_AT == 508 && FILE_BYTES == 1024);

/// Durable identity and position that the cached Home projection describes.
/// Pairs CRC32 and FNV-1a of the filename (64 bits total) so even identical-
/// digest renamed EPUBs cannot collide.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Key {
    pub digest: [u8; 32],
    pub filename_crc: u32,
    pub filename_fnv: u32,
    pub spine: u32,
    pub character: u32,
    pub present: bool,
}

impl Key {
    pub fn new(digest: [u8; 32], filename: &[u8], spine: u32, character: u32, present: bool) -> Self {
        Self {
            digest,
            filename_crc: crc32(filename),
            filename_fnv: fnv1a(filename),
            spine,
            character,
            present,
        }
    }
}

/// Decoded or encodable derived Home text and progress.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Value<'a> {
    pub title: &'a [u8],
    pub chapter: &'a [u8],
    pub percent: i32,
}

#[inline(never)]
fn valid_cstr(field: &[u8], non_empty: bool) -> bool {
    let Some(len) = field.iter().position(|&byte| byte == 0) else {
        return false;
    };
    let (head, tail) = field.split_at(len);
    (!non_empty || len != 0)
        && tail.iter().all(|&byte| byte == 0)
        && core::str::from_utf8(head).is_ok()
}

#[inline(never)]
fn copy_valid_cstr(src: &[u8], dst: &mut [u8], non_empty: bool) -> bool {
    let len = src.iter().position(|&byte| byte == 0).unwrap_or(src.len());
    if (non_empty && len == 0) || len >= dst.len() {
        return false;
    }
    let (Some(head), Some(target)) = (src.get(..len), dst.get_mut(..len)) else {
        return false;
    };
    if core::str::from_utf8(head).is_err() {
        return false;
    }
    target.copy_from_slice(head);
    true
}

#[inline(never)]
fn consistent(present: bool, percent: i32, has_chapter: bool) -> bool {
    if !present {
        percent < 0
    } else {
        percent >= 0 && has_chapter
    }
}

#[inline(never)]
fn write_key(key: &Key, sdk: &[u8; 20], out: &mut [u8]) {
    out[0..20].copy_from_slice(sdk);
    out[DIGEST_AT - SDK_AT..NAME_CRC_AT - SDK_AT].copy_from_slice(&key.digest);
    put32(out, NAME_CRC_AT - SDK_AT, key.filename_crc);
    put32(out, NAME_FNV_AT - SDK_AT, key.filename_fnv);
    put32(out, SPINE_AT - SDK_AT, key.spine);
    put32(out, CHAR_AT - SDK_AT, key.character);
    out[PRESENT_AT - SDK_AT] = u8::from(key.present);
}

#[inline(never)]
fn slot_generation(slot: &[u8]) -> Option<u32> {
    if slot.len() != SLOT_BYTES
        || slot[HEADER_AT..GEN_AT] != HEADER
        || crc32(&slot[..CRC_AT]) != get32(slot, CRC_AT)
    {
        return None;
    }
    let generation = get32(slot, GEN_AT);
    (generation != 0).then_some(generation)
}

fn next_generation(generation: u32) -> u32 {
    let next = generation.wrapping_add(1);
    if next == 0 { 1 } else { next }
}

/// Active (highest-generation CRC-valid) slot index and generation in an A/B pair.
/// Refuses equal non-zero generations as corrupt.
fn active_slot(pair: &[u8; FILE_BYTES]) -> Option<(usize, u32)> {
    let (s0, s1) = pair.split_at(SLOT_BYTES);
    match (slot_generation(s0), slot_generation(s1)) {
        (Some(g0), Some(g1)) if g0 != g1 => {
            if g1.wrapping_sub(g0) < 0x8000_0000 { Some((1, g1)) } else { Some((0, g0)) }
        }
        (Some(g0), None) => Some((0, g0)),
        (None, Some(g1)) => Some((1, g1)),
        _ => None,
    }
}

/// Active slot index in an A/B pair when exactly one slot is the current valid authority.
pub fn active_slot_index(pair: &[u8; FILE_BYTES]) -> Option<usize> {
    active_slot(pair).map(|(index, _)| index)
}

/// True when two encoded slots carry the exact same key, title, chapter and progress.
pub fn same_projection(a: &[u8], b: &[u8]) -> bool {
    a.len() == SLOT_BYTES
        && b.len() == SLOT_BYTES
        && a[SDK_AT..CRC_AT] == b[SDK_AT..CRC_AT]
}

/// Inactive target slot index and next monotonic non-zero generation for an in-place update.
pub fn next_slot(pair: &[u8; FILE_BYTES]) -> (usize, u32) {
    let (s0, s1) = pair.split_at(SLOT_BYTES);
    match (slot_generation(s0), slot_generation(s1)) {
        (Some(g0), Some(g1)) if g0 == g1 => (0, next_generation(g0)),
        (Some(g0), Some(g1)) => {
            if g1.wrapping_sub(g0) < 0x8000_0000 { (0, next_generation(g1)) }
            else { (1, next_generation(g0)) }
        }
        (Some(g0), None) => (1, next_generation(g0)),
        (None, Some(g1)) => (0, next_generation(g1)),
        (None, None) => (0, 1),
    }
}

/// Encode a validated 512-byte Home projection slot for `key` and `generation`.
pub fn encode_slot(
    key: &Key,
    value: &Value<'_>,
    sdk: &[u8; 20],
    generation: u32,
    out: &mut [u8],
) -> bool {
    if out.len() != SLOT_BYTES {
        return false;
    }
    let percent = if value.percent == -1 {
        UNKNOWN_PERCENT
    } else if (0..=100).contains(&value.percent) {
        value.percent as u8
    } else {
        return false;
    };
    out.fill(0);
    if generation == 0
        || key.digest == [0; 32]
        || !copy_valid_cstr(value.title, &mut out[TITLE_AT..CHAPTER_AT], true)
        || !copy_valid_cstr(value.chapter, &mut out[CHAPTER_AT..PAD_AT], false)
        || !consistent(key.present, value.percent, out[CHAPTER_AT] != 0)
    {
        return false;
    }
    out[HEADER_AT..GEN_AT].copy_from_slice(&HEADER);
    put32(out, GEN_AT, generation);
    write_key(key, sdk, &mut out[SDK_AT..PERCENT_AT]);
    out[PERCENT_AT] = percent;
    let crc = crc32(&out[..CRC_AT]);
    put32(out, CRC_AT, crc);
    true
}

/// Decode the single highest-generation valid slot in `pair` against `expected` and `sdk`.
/// Never falls back to an older slot when a newer valid slot mismatches.
/// Leaves `title_out` and `chapter_out` untouched on any mismatch or corruption.
pub fn decode_pair(
    pair: &[u8; FILE_BYTES],
    expected: &Key,
    sdk: &[u8; 20],
    title_out: &mut [u8; TITLE_BYTES],
    chapter_out: &mut [u8; CHAPTER_BYTES],
) -> Option<i32> {
    if expected.digest == [0; 32] {
        return None;
    }
    let (active, _) = active_slot(pair)?;
    let start = active * SLOT_BYTES;
    let slot = &pair[start..start + SLOT_BYTES];
    let mut expected_key = [0u8; KEY_BYTES];
    write_key(expected, sdk, &mut expected_key);
    if slot[SDK_AT..PERCENT_AT] != expected_key { return None; }
    let percent = checked_percent(slot)?;
    title_out.copy_from_slice(&slot[TITLE_AT..CHAPTER_AT]);
    chapter_out.copy_from_slice(&slot[CHAPTER_AT..PAD_AT]);
    Some(percent)
}

/// A title belongs to the exact EPUB revision even after a move. Never use
/// this projection for a chapter, position or a Home cache hit.
pub fn history_title<'a>(pair: &'a [u8; FILE_BYTES], sdk: &[u8; 20]) -> Option<(&'a [u8; 32], &'a [u8])> {
    let start = active_slot_index(pair)? * SLOT_BYTES;
    let slot = &pair[start..start + SLOT_BYTES];
    if slot[SDK_AT..DIGEST_AT] != *sdk { return None; }
    let digest: &[u8; 32] = slot[DIGEST_AT..NAME_CRC_AT].try_into().ok()?;
    if *digest == [0; 32] { return None; }
    checked_percent(slot)?;
    Some((digest, &slot[TITLE_AT..CHAPTER_AT]))
}

fn checked_percent(slot: &[u8]) -> Option<i32> {
    if slot[PRESENT_AT] > 1 || slot[RESERVED_AT..TITLE_AT] != [0, 0]
        || slot[PAD_AT..CRC_AT].iter().any(|&byte| byte != 0)
    {
        return None;
    }
    let percent = match slot[PERCENT_AT] {
        UNKNOWN_PERCENT => -1,
        p @ 0..=100 => i32::from(p),
        _ => return None,
    };
    let title = &slot[TITLE_AT..CHAPTER_AT];
    let chapter = &slot[CHAPTER_AT..PAD_AT];
    if !valid_cstr(title, true)
        || !valid_cstr(chapter, false)
        || !consistent(slot[PRESENT_AT] != 0, percent, chapter[0] != 0)
    {
        return None;
    }
    Some(percent)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_SDK: [u8; 20] = [0x11; 20];

    fn cstr(bytes: &[u8]) -> &[u8] {
        &bytes[..bytes.iter().position(|&byte| byte == 0).unwrap_or(bytes.len())]
    }

    fn sample_key() -> Key {
        Key::new([0x42; 32], b"the-small-lantern.epub", 3, 615, true)
    }

    fn put_slot(pair: &mut [u8; FILE_BYTES], index: usize, key: &Key, value: &Value<'_>, generation: u32) -> bool {
        let start = index * SLOT_BYTES;
        encode_slot(key, value, &TEST_SDK, generation, &mut pair[start..start + SLOT_BYTES])
    }

    #[test]
    fn round_trip_ab_slots_and_torn_write_recovery() {
        let mut pair = [0u8; FILE_BYTES];
        let key1 = sample_key();
        let val1 = Value {
            title: b"The Small Lantern\0",
            chapter: b"Chapter Two\0",
            percent: 37,
        };
        assert_eq!(next_slot(&pair), (0, 1));
        assert!(put_slot(&mut pair, 0, &key1, &val1, 1));
        let mut title = [0u8; TITLE_BYTES];
        let mut chapter = [0u8; CHAPTER_BYTES];
        assert_eq!(decode_pair(&pair, &key1, &TEST_SDK, &mut title, &mut chapter), Some(37));
        assert_eq!(cstr(&title), b"The Small Lantern");
        assert_eq!(cstr(&chapter), b"Chapter Two");

        // Update into inactive slot 1 with gen=2 for a newer page.
        let key2 = Key { character: 1200, ..key1 };
        let val2 = Value { title: b"The Small Lantern", chapter: b"Chapter Three", percent: 52 };
        assert_eq!(next_slot(&pair), (1, 2));
        assert!(put_slot(&mut pair, 1, &key2, &val2, 2));
        // Newest slot (key2) hits; older slot (key1) MUST miss even though slot 0 is still CRC-valid.
        assert_eq!(decode_pair(&pair, &key2, &TEST_SDK, &mut title, &mut chapter), Some(52));
        assert_eq!(cstr(&chapter), b"Chapter Three");
        assert_eq!(decode_pair(&pair, &key1, &TEST_SDK, &mut title, &mut chapter), None);

        // Simulate a torn write corrupting slot 1: slot 0 (key1) becomes the active valid slot.
        let mut torn = pair;
        torn[SLOT_BYTES + 100] ^= 0xff;
        assert_eq!(decode_pair(&torn, &key2, &TEST_SDK, &mut title, &mut chapter), None);
        assert_eq!(decode_pair(&torn, &key1, &TEST_SDK, &mut title, &mut chapter), Some(37));

        // Unread book: present=false, no chapter, percent=-1.
        let unread = Key { present: false, spine: 0, character: 0, ..key1 };
        let unread_val = Value { title: b"The Small Lantern", chapter: b"", percent: -1 };
        let (slot, generation) = next_slot(&pair);
        assert_eq!((slot, generation), (0, 3));
        assert!(put_slot(&mut pair, slot, &unread, &unread_val, generation));
        assert_eq!(decode_pair(&pair, &unread, &TEST_SDK, &mut title, &mut chapter), Some(-1));
        assert!(cstr(&chapter).is_empty());
    }

    #[test]
    fn history_requires_one_current_valid_slot_and_a_real_digest() {
        let mut pair = [0; FILE_BYTES];
        let key = sample_key();
        let value = Value { title: b"Book", chapter: b"Part", percent: 50 };
        assert!(put_slot(&mut pair, 0, &key, &value, 1));
        assert!(history_title(&pair, &[0; 20]).is_none());
        for at in [DIGEST_AT, PRESENT_AT, PERCENT_AT] {
            let mut bad = pair;
            match at {
                DIGEST_AT => bad[DIGEST_AT..NAME_CRC_AT].fill(0),
                PRESENT_AT => bad[PRESENT_AT] = 2,
                _ => bad[PERCENT_AT] = UNKNOWN_PERCENT,
            }
            let crc = crc32(&bad[..CRC_AT]);
            put32(&mut bad, CRC_AT, crc);
            assert!(history_title(&bad, &TEST_SDK).is_none());
        }
        assert!(put_slot(&mut pair, 1, &key, &value, 1));
        assert!(history_title(&pair, &TEST_SDK).is_none());
        assert!(put_slot(&mut pair, 1, &key, &value, 2));
        pair[SLOT_BYTES + TITLE_AT] ^= 1;
        let (digest, title) = history_title(&pair, &TEST_SDK).unwrap();
        assert_eq!(*digest, key.digest);
        assert_eq!(cstr(title), value.title);
    }

    #[test]
    fn mismatch_or_corruption_refuses_without_mutating_outputs() {
        let mut pair = [0u8; FILE_BYTES];
        let key = sample_key();
        let value = Value { title: b"Book A", chapter: b"Ch 1", percent: 50 };
        assert!(put_slot(&mut pair, 0, &key, &value, 1));

        let mut title = [b'x'; TITLE_BYTES];
        let mut chapter = [b'y'; CHAPTER_BYTES];
        let mut other = key;
        other.digest[31] ^= 1;
        assert_eq!(decode_pair(&pair, &other, &TEST_SDK, &mut title, &mut chapter), None);
        let other = Key::new(key.digest, b"renamed.epub", key.spine, key.character, key.present);
        assert_eq!(decode_pair(&pair, &other, &TEST_SDK, &mut title, &mut chapter), None);
        let mut other = key;
        other.spine += 1;
        assert_eq!(decode_pair(&pair, &other, &TEST_SDK, &mut title, &mut chapter), None);
        let mut other = key;
        other.character += 1;
        assert_eq!(decode_pair(&pair, &other, &TEST_SDK, &mut title, &mut chapter), None);
        let mut other = key;
        other.present = false;
        assert_eq!(decode_pair(&pair, &other, &TEST_SDK, &mut title, &mut chapter), None);
        let mut other_sdk = TEST_SDK;
        other_sdk[0] ^= 1;
        assert_eq!(decode_pair(&pair, &key, &other_sdk, &mut title, &mut chapter), None);
        for at in [0, 8, GEN_AT, DIGEST_AT, NAME_CRC_AT, TITLE_AT, CHAPTER_AT, CRC_AT] {
            let mut damaged = pair;
            damaged[at] ^= 1;
            assert_eq!(decode_pair(&damaged, &key, &TEST_SDK, &mut title, &mut chapter), None);
        }
        // Equal generations in both slots are refused as corrupt, and next_slot advances past them.
        let mut equal_gen = pair;
        assert!(put_slot(&mut equal_gen, 1, &key, &value, 1));
        assert_eq!(decode_pair(&equal_gen, &key, &TEST_SDK, &mut title, &mut chapter), None);
        assert_eq!(next_slot(&equal_gen), (0, 2));
        // Trailing garbage after NUL or in padding with recomputed CRC fails.
        for at in [TITLE_AT + 10, PAD_AT + 4] {
            let mut padded = pair;
            padded[at] = b'!';
            let crc = crc32(&padded[..CRC_AT]);
            put32(&mut padded, CRC_AT, crc);
            assert_eq!(decode_pair(&padded, &key, &TEST_SDK, &mut title, &mut chapter), None);
        }
        assert_eq!(title, [b'x'; TITLE_BYTES]);
        assert_eq!(chapter, [b'y'; CHAPTER_BYTES]);
    }

    #[test]
    fn legacy_started_slot_with_unknown_percent_misses() {
        let mut pair = [0; FILE_BYTES];
        let key = sample_key();
        let value = Value { title: b"Book", chapter: b"Chapter One", percent: 0 };
        assert!(put_slot(&mut pair, 0, &key, &value, 1));
        pair[PERCENT_AT] = UNKNOWN_PERCENT;
        let crc = crc32(&pair[..CRC_AT]);
        put32(&mut pair, CRC_AT, crc);

        let mut title = [b'x'; TITLE_BYTES];
        let mut chapter = [b'y'; CHAPTER_BYTES];
        assert_eq!(decode_pair(&pair, &key, &TEST_SDK, &mut title, &mut chapter), None);
        assert_eq!(title, [b'x'; TITLE_BYTES]);
        assert_eq!(chapter, [b'y'; CHAPTER_BYTES]);

        pair.copy_within(..SLOT_BYTES, SLOT_BYTES);
        let legacy = &mut pair[SLOT_BYTES..];
        put32(legacy, GEN_AT, 2);
        let crc = crc32(&legacy[..CRC_AT]);
        put32(legacy, CRC_AT, crc);
        assert!(put_slot(&mut pair, 0, &key, &value, 1));
        assert_eq!(decode_pair(&pair, &key, &TEST_SDK, &mut title, &mut chapter), None);
        assert_eq!(next_slot(&pair), (0, 3));
    }

    #[test]
    fn refuses_empty_title_zero_generation_or_inconsistent_progress() {
        let mut slot = [0u8; SLOT_BYTES];
        let key = sample_key();
        assert!(!encode_slot(&key, &Value { title: b"Book", chapter: b"Ch 1", percent: 10 }, &TEST_SDK, 0, &mut slot));
        assert!(!encode_slot(&key, &Value { title: b"", chapter: b"Ch 1", percent: 10 }, &TEST_SDK, 1, &mut slot));
        assert!(!encode_slot(&key, &Value { title: b"Book", chapter: b"", percent: 10 }, &TEST_SDK, 1, &mut slot));
        assert!(!encode_slot(&key, &Value { title: b"Book", chapter: b"Ch 1", percent: 101 }, &TEST_SDK, 1, &mut slot));
        assert!(!encode_slot(&key, &Value { title: b"Book", chapter: b"Ch 1", percent: -1 }, &TEST_SDK, 1, &mut slot));
        assert!(!encode_slot(&Key { present: false, ..key }, &Value { title: b"Book", chapter: b"Ch 1", percent: 10 }, &TEST_SDK, 1, &mut slot));
        assert!(encode_slot(&Key { present: false, ..key }, &Value { title: b"Book", chapter: b"Ch 1", percent: -1 }, &TEST_SDK, 1, &mut slot));
        assert!(!encode_slot(&Key { digest: [0; 32], ..key }, &Value { title: b"Book", chapter: b"Ch 1", percent: 10 }, &TEST_SDK, 1, &mut slot));
    }

    #[test]
    fn active_slot_index_and_same_projection_detect_unchanged_and_changed_slots() {
        let mut pair = [0u8; FILE_BYTES];
        assert_eq!(active_slot_index(&pair), None);
        let key = sample_key();
        let val = Value { title: b"The Small Lantern", chapter: b"Chapter Two", percent: 37 };
        assert!(put_slot(&mut pair, 0, &key, &val, 1));
        assert_eq!(active_slot_index(&pair), Some(0));

        let mut same_next = [0u8; SLOT_BYTES];
        assert!(encode_slot(&key, &val, &TEST_SDK, 2, &mut same_next));
        assert!(same_projection(&pair[..SLOT_BYTES], &same_next));

        let mut diff_pct = [0u8; SLOT_BYTES];
        assert!(encode_slot(&key, &Value { percent: 38, ..val }, &TEST_SDK, 2, &mut diff_pct));
        assert!(!same_projection(&pair[..SLOT_BYTES], &diff_pct));

        // Equal non-zero generations must never be treated as an active matching authority.
        let mut equal_gen = pair;
        assert!(put_slot(&mut equal_gen, 1, &key, &val, 1));
        assert_eq!(active_slot_index(&equal_gen), None);
    }
}
