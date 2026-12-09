// SPDX-License-Identifier: MIT
//! Frozen derived Home records over the actual Pages transaction owner.
#![forbid(unsafe_code)]
use newt_core::{page_cache::CacheStorage, progress::Locator, progress_store::PeerLocators};
use newt_native_storage::Native;
use newt_reader_navigation::Section;
use crate::reader_pages::ReaderPages;

#[path = "reader_metadata/identity.rs"]
pub mod identity;
#[path = "reader_metadata/estimate.rs"]
pub mod estimate;

/// Identity publication must distinguish a confirmed miss from uncertain IO.
pub trait IdentityStorage: CacheStorage {
    fn inspect_identity(&mut self, name: &[u8], out: &mut [u8], uncertain: &mut bool) -> bool;
    fn begin_metadata_read(&mut self, attempts: u32) -> bool;
    fn finish_metadata_read(&mut self) -> bool;
    fn close_checkpoint_storage(&mut self);
}
impl<N: Native> IdentityStorage for ReaderPages<'_, N> {
    fn inspect_identity(&mut self, name: &[u8], out: &mut [u8], uncertain: &mut bool) -> bool {
        self.0.access().inspect_identity(name, out, uncertain)
    }
    fn begin_metadata_read(&mut self, attempts: u32) -> bool {
        self.0.access().begin_cache_read(false, attempts)
    }
    fn finish_metadata_read(&mut self) -> bool {
        self.0.access().finish_cache_read()
    }
    fn close_checkpoint_storage(&mut self) { self.0.access().close(); }
}
impl<N: Native> IdentityStorage for newt_native_storage::chapter_cache::ChapterCacheAccess<'_, '_, N> {
    fn inspect_identity(&mut self, name: &[u8], out: &mut [u8], uncertain: &mut bool) -> bool {
        self.inspect_identity(name, out, uncertain)
    }
    fn begin_metadata_read(&mut self, attempts: u32) -> bool {
        self.begin_cache_read(false, attempts)
    }
    fn finish_metadata_read(&mut self) -> bool {
        self.finish_cache_read()
    }
    fn close_checkpoint_storage(&mut self) { self.close(); }
}

/// Same transient nothrow byte owner as saveChapterIdentityCheckpoint. The
/// enclosing owner closes Pages on allocation failure. Once scratch exists,
/// the descriptor closes before that scratch is freed, as in the frozen helper.
pub fn save_checkpoint<'label, S: IdentityStorage>(store: &mut S, digest: &[u8; 32],
    at: Locator, section: Section<'_>, peers: &PeerLocators,
    mut section_at: impl FnMut(Locator) -> Section<'label>, stop: &dyn Fn() -> bool,
) -> bool {
    save_checkpoint_dyn(store, digest, at, section, peers, &mut section_at, stop)
}

#[inline(never)]
fn save_checkpoint_dyn<'label>(store: &mut dyn IdentityStorage, digest: &[u8; 32],
    at: Locator, section: Section<'_>, peers: &PeerLocators,
    section_at: &mut dyn FnMut(Locator) -> Section<'label>, stop: &dyn Fn() -> bool,
) -> bool {
    let Some(mut scratch) = newt_sdk_heap::Bytes::try_new(identity::CHECKPOINT_SCRATCH_BYTES) else { return false; };
    let saved = identity::Record::new(store, scratch.as_mut())
        .is_some_and(|mut record| record.prepare_checkpoint(digest, at, section, peers, section_at, stop));
    store.close_checkpoint_storage();
    saved
}

pub const HOME_CACHE_PATH: &str = "/newt-sd/Newt/Cache/home.nhp";

/// Remove `home.nhp` before writing derived `Meta/` records so a same-locator
/// update (such as v1 -> v2) cannot leave stale cached Home data. Returns true
/// only once the file is gone; callers skip the optional write on I/O failure.
#[inline(never)]
pub fn invalidate_home_cache<N: Native>(native: &mut N) -> bool {
    matches!(native.unlink(HOME_CACHE_PATH), Ok(()) | Err(newt_native_storage::Error::Missing))
}

pub fn load_identity<S: IdentityStorage>(store: &mut S, digest: &[u8; 32], at: Locator,
    label: &mut [u8; newt_reader_navigation::TITLE_BYTES],
) -> identity::IdentityLoad {
    let mut scratch = [0; identity::LOAD_SCRATCH_BYTES];
    // Each inspect_identity slot already runs its own checked cache-read scope
    // and marks LOAD_STATUS on any non-fresh or uncertain I/O; do not nest a
    // second scope around it.
    let result = identity::Record::new(store, &mut scratch)
        .map_or(identity::IdentityLoad::Degraded, |mut record| record.load_for(digest, at, label));
    store.close_checkpoint_storage();
    result
}
