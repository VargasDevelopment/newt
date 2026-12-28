// SPDX-License-Identifier: MIT
//! Source identity helpers for Book details (bounded delete fingerprint) and
//! Book stats (streaming full-file SHA-256 and best-effort `.SHN` hint refresh).
use super::super::{
    book_route_key, cover_producer::io::{CRC_BYTES, Control, Files, Source}, hints, millis,
};
use core::ffi::CStr;
use newt_core::{admission::EXTERNAL_MAX_BYTES, frame::{FRAME_BYTES, Frame}};
use newt_native_io::UiIo;
use newt_native_storage::{Authority, RouteState, SourceChangeHints};
use newt_phased_reader::imported_revision::RevisionHasher;

const FINGERPRINT_WINDOW: u64 = 4096;
const HASH_CHUNK_BYTES: usize = CRC_BYTES;
const _: () = assert!(FRAME_BYTES >= HASH_CHUNK_BYTES);

/// Bounded O(1) content fingerprint over up to three 4 KiB windows
/// (head, middle, tail) plus file size and modification time.
/// Files <= 12 KiB are hashed in full without overlapping reads.
/// Guards against accidental/card-swap same-size replacements without
/// streaming multi-megabyte EPUBs; unsampled interior-only same-size/same-mtime
/// edits are an accepted trade-off for bounded I/O.
#[inline(never)]
pub(super) fn fingerprint(source: &mut Source<'_>, scratch: &mut [u8], out: &mut [u8; 32]) -> Option<()> {
    use newt_core::zip_window::source::BookSource;
    let facts = source.binding();
    let size = source.size();
    if size == 0 || facts.size <= 0 || facts.seconds < 0 || size != facts.size as u64
        || scratch.len() < FINGERPRINT_WINDOW as usize
    {
        return None;
    }
    // SAFETY: the mounted UI operation owns the live SDK for this pass.
    let mut hash = unsafe { crate::reader_hash::MbedHasher::new(None) };
    if !hash.begin()
        || !hash.update(&facts.size.to_le_bytes())
        || !hash.update(&facts.seconds.to_le_bytes())
    {
        return None;
    }
    let w = FINGERPRINT_WINDOW;
    let windows = if size <= 3 * w {
        [
            (0, size.min(w)),
            (w, size.saturating_sub(w).min(w)),
            (2 * w, size.saturating_sub(2 * w).min(w)),
        ]
    } else {
        [
            (0, w),
            (size / 2 - w / 2, w),
            (size - w, w),
        ]
    };
    let buf = &mut scratch[..w as usize];
    for (offset, len) in windows {
        if len == 0 { continue; }
        if !hash.update(&offset.to_le_bytes()) || !hash.update(&len.to_le_bytes()) {
            return None;
        }
        let mut at = offset;
        let mut left = len as usize;
        while left > 0 {
            let got = source.read_at(at, &mut buf[..left]);
            if got <= 0 || got as usize > left { return None; }
            let got = got as usize;
            if !hash.update(&buf[..got]) { return None; }
            at += got as u64;
            left -= got;
        }
    }
    hash.finish(out).then_some(())
}

/// Stream-hash an EPUB read-only into `digest` using an 8 KiB slice of `logical`
/// (0 B stack buffer, 0 B heap). Verifies handle + pathname stability so a
/// concurrent replacement never yields a stale digest or hint.
#[inline(never)]
pub(super) fn hash_epub_digest(
    io: &UiIo,
    path: &CStr,
    logical: &mut Frame,
    stop: &impl Control,
    digest: &mut [u8; 32],
) -> Option<SourceChangeHints> {
    let files = Files::new(io, None);
    let mut source = Source::new(&files, stop);
    if !source.open(path, EXTERNAL_MAX_BYTES) {
        return None;
    }
    let binding = source.binding();
    // SAFETY: book_stats runs on the live UI task under Home's SDK loan.
    let mut hash = unsafe { crate::reader_hash::MbedHasher::new(None) };
    let buf = &mut logical[..HASH_CHUNK_BYTES];
    let ok = hash.begin()
        && source.blocks(buf, &mut |chunk| hash.update(chunk)).is_some()
        && source.still_bound(path)
        && source.close()
        && !stop.stopped()
        && hash.finish(digest);
    ok.then_some(SourceChangeHints {
        bytes: binding.size as u64,
        modified: binding.seconds,
    })
}

/// Best-effort cache refresh of `/Newt/Cache/Imported/<8>.SHN` after a verified
/// full-file SHA-256 hash. Never writes to State, Stats, Books, or NVS, and
/// re-checks size/mtime stability immediately before saving.
#[inline(never)]
pub(super) fn record_name_digest_hint(
    io: &UiIo,
    name: &[u8],
    path: &str,
    digest: &[u8; 32],
    change_hints: SourceChangeHints,
    stop: &impl Authority,
) {
    if !change_hints.valid() || stop.cancelled() { return; }
    let mut key = [0; 64];
    let Some(key) = book_route_key(name, &mut key) else { return; };
    let mut native = io.port();
    if hints::current(&mut native, path) != change_hints { return; }
    let route = RouteState::new(crate::reader_book::CACHE_ROOT, key);
    let route = route.lend(stop, millis);
    hints::record(&mut native, &route, digest, change_hints);
}
