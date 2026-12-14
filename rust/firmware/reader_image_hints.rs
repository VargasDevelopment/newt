// SPDX-License-Identifier: MIT
//! The existing source-hints record; stat equality never grants full-D authority.
use newt_core::durable::RecordReadError::{MissingOrInvalid, Unreadable};
use newt_native_storage::{Kind, Native, Route, ReaderSourceHints, ReaderSourceHintsState,
    SourceChangeHints};
pub(super) fn current(native: &mut impl Native, path: &str) -> SourceChangeHints {
    match native.stat(path, false) {
        Ok(info) if info.kind == Kind::Regular && info.size > 0 =>
            SourceChangeHints { bytes: info.size as u64, modified: info.seconds },
        _ => SourceChangeHints::default(),
    }
}
pub(super) fn matching(native: &mut impl Native, route: &Route<'_>, digest: &[u8; 32],
    current: SourceChangeHints,
) -> bool {
    if !current.valid() { return false; }
    let mut state = ReaderSourceHintsState::new(native, route);
    let matched = match ReaderSourceHints::lend(&mut state, native, route) {
        Ok(mut record) => record.inspect(digest) == Ok(current),
        Err(_) => false,
    };
    let closed = state.close(native, route);
    matched && closed.is_ok_and(|outcome| outcome.clean)
}
pub(super) fn record(native: &mut impl Native, route: &Route<'_>, digest: &[u8; 32],
    current: SourceChangeHints,
) {
    if !current.valid() { return; }
    let mut state = ReaderSourceHintsState::new(native, route);
    if let Ok(mut record) = ReaderSourceHints::lend(&mut state, native, route) {
        match record.inspect(digest) {
            Ok(previous) if previous == current => {}
            Err(Unreadable) => {}
            Ok(_) | Err(MissingOrInvalid) => { record.save(digest, current); }
        }
    }
    let _ = state.close(native, route);
}

impl super::Runtime {
    pub(super) fn receipt_present_image(&mut self, home: &mut crate::app_image::Home<'_>, filename: &core::ffi::CStr) -> bool {
        let Ok(filename) = filename.to_str() else { return false; };
        let mut key = [0; 64];
        let mut hash = crate::reader_hash::PackageHasher::from_live_sdk();
        let Some(key) = crate::reader_book::route_key(filename, &mut hash, &mut key) else { return false; };
        home.with_storage_io(|_, io| receipt_present_on(io, key)).unwrap_or(false)
    }
}

// Same receipt probe for the short panel/source scope; no remount or extra load.
// Verifies the NTRV0002 magic and full 32-byte route key so a colliding 8.3
// `.RCP` filename cannot misclassify a first open as an existing receipt.
pub(super) fn receipt_present_on(io: &newt_native_io::UiIo, key: &str) -> bool {
    use newt_phased_reader::imported_revision::{HEADER_BYTES, RevisionStorage, header_binds};
    let route = newt_native_storage::RouteState::new(crate::reader_book::CACHE_ROOT, key);
    let route = route.lend(&super::boot::NoCancel, super::millis);
    let mut native = io.port();
    let mut state = crate::sd_revision::SdRevisionState::new(&mut native, &route);
    let found = match crate::sd_revision::SdRevisionStorage::lend(&mut state, &mut native, &route) {
        Ok(mut storage) => {
            let mut header = [0u8; HEADER_BYTES];
            storage.load_record().is_ok_and(|bytes| bytes >= HEADER_BYTES as u32 + 64)
                && storage.read(0, &mut header)
                && header_binds(&header, route.key_bytes())
        }
        Err(_) => false,
    };
    let closed = state.close(&mut native, &route);
    found && closed.is_ok_and(|outcome| outcome.clean)
}
