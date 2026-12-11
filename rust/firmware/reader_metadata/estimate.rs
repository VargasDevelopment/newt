// SPDX-License-Identifier: MIT
//! firmware/progress_estimate_record.h: exact NTPE0001 fields and publication.
use super::IdentityStorage;
use newt_core::{book_semantic_index::POLICY_VERSION, page_cache::CacheStorage,
    durable::RecordReadError::{self, MissingOrInvalid, Unreadable}, wire::{get32, put32}};
use newt_native_storage::chapter_cache::CACHE_READ_ATTEMPTS;
use newt_reader_navigation::Estimate;
pub const BYTES: usize = 80;
pub type Key = [u8; 73];

pub fn make_key(digest: &[u8; 32], key: &mut Key) {
    key[..3].copy_from_slice(b"pe-");
    for (index, byte) in digest.iter().copied().enumerate() {
        key[3 + 2 * index] = b"0123456789abcdef"[usize::from(byte >> 4)];
        key[4 + 2 * index] = b"0123456789abcdef"[usize::from(byte & 15)];
    }
    key[67..].copy_from_slice(b".ntpe\0");
}
fn load<S: CacheStorage>(store: &mut S, digest: &[u8; 32], policy: u32) -> Result<Estimate, RecordReadError> {
    let mut key = [0; 73];
    let mut record = [0; BYTES];
    make_key(digest, &mut key);
    if store.record_size(&key)? != BYTES as u32 { return Err(MissingOrInvalid); }
    if store.read_at(&key, 0, &mut record) != BYTES as i32 { return Err(Unreadable); }
    if &record[..8] != b"NTPE0001" || get32(&record, 8) != policy
        || get32(&record, 20) != 0 || &record[24..56] != digest { return Err(MissingOrInvalid); }
    let decoded = Estimate { before: get64(&record, 56), current: get64(&record, 64),
        total: get64(&record, 72), spine: get32(&record, 12), chapter_chars: get32(&record, 16) };
    decoded.valid().then_some(decoded).ok_or(MissingOrInvalid)
}
pub fn load_for_home<S: CacheStorage>(store: &mut S, digest: &[u8; 32], spine: u32,
    character: u32, policy: u32,
) -> Result<Estimate, RecordReadError> {
    load(store, digest, policy).and_then(|estimate| {
        (estimate.spine == spine && character <= estimate.chapter_chars)
            .then_some(estimate)
            .ok_or(MissingOrInvalid)
    })
}
pub fn save<S: IdentityStorage>(store: &mut S, digest: &[u8; 32], estimate: Estimate,
    stop: &dyn Fn() -> bool,
) -> bool {
    if !estimate.valid() { return false; }
    // Check the existing record in one immutable scope. Recheck its name
    // before using the comparison, then return to the ordinary write path.
    if !store.begin_metadata_read(CACHE_READ_ATTEMPTS) { return false; }
    let previous = load(store, digest, POLICY_VERSION);
    let fresh = store.finish_metadata_read();
    if !fresh { return false; }
    match previous {
        Ok(previous) if previous == estimate => return true,
        Err(Unreadable) => return false,
        Ok(_) | Err(MissingOrInvalid) => {}
    }
    let mut key = [0; 73];
    let mut record = [0; BYTES];
    make_key(digest, &mut key);
    record[..8].copy_from_slice(b"NTPE0001");
    put32(&mut record, 8, POLICY_VERSION); put32(&mut record, 12, estimate.spine);
    put32(&mut record, 16, estimate.chapter_chars);
    record[24..56].copy_from_slice(digest);
    record[56..64].copy_from_slice(&estimate.before.to_le_bytes());
    record[64..72].copy_from_slice(&estimate.current.to_le_bytes());
    record[72..80].copy_from_slice(&estimate.total.to_le_bytes());
    if stop() { return false; }
    if !store.begin_write(&key) { store.remove(&key); return false; }
    let good = store.write(&record) && store.end_write();
    if !good { store.remove(&key); }
    good
}
fn get64(record: &[u8], at: usize) -> u64 {
    u64::from(get32(record, at)) | (u64::from(get32(record, at + 4)) << 32)
}
