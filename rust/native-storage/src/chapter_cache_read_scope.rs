//! One verified read authority for foreground and producer cache loans.
use super::{ChapterCacheAccess, IndexRead, Native, Query};
use newt_core::{page_cache::{CacheStorage, ReadScope}, page_cache_access::VerifiedAccess,
    page_envelope::VerifiedStore, zip_container::Status};

impl<N: Native> ReadScope for ChapterCacheAccess<'_, '_, N> {
    fn invalidate_index(&mut self, digest: &[u8; 32]) -> bool {
        match self.file.port.state.index_read {
            IndexRead::Spare | IndexRead::Unavailable => self.remove_index(digest, true),
            IndexRead::Reading | IndexRead::Damaged => {
                if !self.remove_index(digest, false) { return false; }
                self.file.port.state.index_read = IndexRead::Removed;
                true
            }
            _ => false,
        }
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
    #[inline(never)]
    pub(super) fn remove_index(&mut self, digest: &[u8; 32], spare: bool) -> bool {
        let released = self.release_for_admission();
        self.file.port.state.index_read = IndexRead::Idle;
        if !released { return false; }
        if spare {
            // Treat the spared index like a miss for this reader's fallback
            // lookups. The opening probe clears this for the next open.
            if self.file.port.route.allowed() {
                self.file.port.state.index_read = IndexRead::Unavailable;
            }
            return false;
        }
        let name = newt_core::book_index::FileName::new(digest, newt_core::book_index::FileKind::Index);
        self.file.port.route.remove_record(self.file.port.native, "Index", name.as_str(), false)
    }

    #[inline(never)]
    fn begin_index_read(&mut self, opening: bool, query: &mut Query<'_>) -> bool {
        if !opening && matches!(self.file.port.state.index_read, IndexRead::Unavailable | IndexRead::Removed) {
            return false;
        }
        self.file.port.state.index_read = if opening { IndexRead::Idle } else { IndexRead::Reading };
        let held = self.begin_page_read(opening, Some(query));
        if !held { self.file.port.state.index_read.fault(); }
        held
    }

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
        let held = if digest.is_some() {
            self.begin_index_read(opening, &mut verified.query)
        } else {
            self.begin_page_read(opening, Some(&mut verified.query))
        };
        let entered = held && live();
        if !entered || !verified.attach(self) {
            verified.query.finish();
            let fresh = live();
            if held { self.finish_index_cache_read(entered && fresh); }
            return Err(Status::Stale);
        }
        let value = read(&mut VerifiedAccess { store: &mut verified, source: self });
        verified.query.finish();
        let source_fresh = live();
        let finished = self.finish_index_cache_read(source_fresh);
        Ok((value, source_fresh && finished))
    }
}
