//! One verified read authority for foreground and producer cache loans.
use super::{ChapterCacheAccess, Lookup, Native};
use newt_core::{page_cache::{CacheStorage, ReadScope}, page_cache_access::VerifiedAccess,
    page_envelope::VerifiedStore, zip_container::Status};

impl<N: Native> ReadScope for ChapterCacheAccess<'_, '_, N> {
    fn invalidate_index(&mut self, digest: &[u8; 32]) -> bool {
        if !self.release_for_admission() { return false; }
        let name = newt_core::book_index::FileName::new(digest, newt_core::book_index::FileKind::Index);
        self.file.port.route.remove_record(self.file.port.native, "Index", name.as_str(), false)
    }
    #[inline(always)]
    fn query<R>(&mut self, name: &[u8], opening: bool, scratch: &mut [u8],
        live: &mut dyn FnMut() -> bool, read: impl FnOnce(&mut dyn CacheStorage) -> R,
    ) -> Result<(R, bool), Status> {
        self.query_bound(name, None, opening, scratch, live, read)
    }
    #[inline(always)]
    fn query_index<R>(&mut self, name: &[u8], digest: &[u8; 32], opening: bool, scratch: &mut [u8],
        live: &mut dyn FnMut() -> bool, read: impl FnOnce(&mut dyn CacheStorage) -> R,
    ) -> Result<(R, bool), Status> {
        self.query_bound(name, Some(digest), opening, scratch, live, read)
    }
}
impl<N: Native> ChapterCacheAccess<'_, '_, N> {
    fn query_bound<R>(&mut self, name: &[u8], digest: Option<&[u8; 32]>, opening: bool,
        scratch: &mut [u8], live: &mut dyn FnMut() -> bool,
        read: impl FnOnce(&mut dyn CacheStorage) -> R,
    ) -> Result<(R, bool), Status> {
        let (directory, rest) = scratch.split_first_chunk_mut::<4160>().ok_or(Status::OutOfMemory)?;
        let window = rest.first_chunk_mut::<4096>().ok_or(Status::OutOfMemory)?;
        let mut verified = match digest {
            Some(digest) => VerifiedStore::for_index(Some(name), digest, directory, window),
            None => VerifiedStore::new(Some(name), directory, window),
        };
        let index = digest.is_some();
        if !self.begin_cache_read(opening, super::CACHE_READ_ATTEMPTS) {
            live();
            return Err(if index { Status::IoError } else { Status::Stale });
        }
        let bound = self.bind_page_read(&mut verified.query);
        let entered = bound && live();
        let value = if entered && verified.attach(self) {
            Some(read(&mut VerifiedAccess { store: &mut verified, source: self }))
        } else { None };
        verified.query.finish();
        let source_fresh = live();
        let exit = self.cache_read_exit();
        if !index {
            return value.map(|value| (value, source_fresh && exit.is_ok())).ok_or(Status::Stale);
        }
        let checked = source_fresh.then_some(()).ok_or(Status::Stale)
            .and(exit)
            .and_then(|()| if verified.unreadable() { Err(Status::IoError) } else { Ok(()) });
        if let Err(status) = checked {
            self.reset();
            return Err(status);
        }
        match value {
            Some(value) => Ok((value, true)),
            None if entered || (!bound && self.state.lookup == Lookup::Invalid) => Err(Status::Damaged),
            None if self.state.lookup == Lookup::Missing => Err(Status::NotFound),
            None => Err(Status::IoError),
        }
    }
}
