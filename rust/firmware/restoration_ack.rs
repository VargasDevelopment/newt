// SPDX-License-Identifier: MIT
//! Durable acknowledgement of an approximate open, separate from progress.
use newt_core::{durable::{Backend, BlobRead, StorageOpen, commit_bytes}, progress::{BYTES, Progress},
    reading_stats_once::Sha256};

// Keep the identity buffer off ordinary statistics checkpoints.
#[inline(never)]
pub(crate) fn key(digest: &[u8; 32], progress: &Progress, sha256: Sha256<'_>) -> Option<[u8; 32]> {
    let mut identity = [0; 32 + BYTES];
    identity[..32].copy_from_slice(digest);
    // A valid NWTR v1 payload round-trips byte-for-byte. Only unbound positions use this key.
    identity[32..].copy_from_slice(&progress.encode()?);
    let mut key = [0; 32];
    sha256(&identity, &mut key).then_some(key)
}

#[inline(never)]
fn access(store: &mut impl Backend, key: &[u8; 32], write: bool) -> bool {
    let mut name = [b'a'; 30];
    name[0] = b'n';
    for (byte, pair) in key.iter().zip(name[2..].chunks_exact_mut(2)) {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        pair[0] = HEX[usize::from(byte >> 4)];
        pair[1] = HEX[usize::from(byte & 15)];
    }
    let Ok(name) = core::str::from_utf8(&name) else { return false };
    if store.begin(name, !write) != StorageOpen::Opened { return false; }
    let mut observed = [0; 32];
    // The full key is checked even though the file name uses a prefix.
    let result = if write {
        commit_bytes(store, "slot0", key, &mut observed) == newt_core::durable::Commit::Saved
    } else {
        store.read_blob("slot0", &mut observed) == BlobRead::Present(key.len()) && observed == *key
    };
    store.end();
    result
}

pub(crate) fn seen(store: &mut impl Backend, key: &[u8; 32]) -> bool {
    access(store, key, false)
}

pub fn remember(store: &mut impl Backend, key: &[u8; 32]) {
    let _ = access(store, key, true);
}
