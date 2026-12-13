// Included in reader: selected strings stay in the existing Selection owner.
use newt_core::book_index::{self, Identity as IndexIdentity, Reader as BookIndex};
use crate::phase_storage::ReadScope;

// Keep header opening workspace out of the query caller and its sibling phases.
pub(crate) fn query_book_index<C: ReadScope, R>(
    source: &mut dyn BookSource, store: &mut C, digest: &[u8; 32],
    scratch: &mut [u8], read: impl FnOnce(&BookIndex, &mut dyn newt_core::page_cache::CacheStorage) -> Result<R, Status>,
) -> Result<R, Status> {
    let mut read = Some(read);
    let mut out = None;
    query_book_index_dyn(source, store, digest, scratch, &mut |index, store| {
        let Some(f) = read.take() else { return Err(Status::Damaged); };
        out = Some(f(index, store)?);
        Ok(())
    })?;
    out.ok_or(Status::Damaged)
}

#[inline(never)]
fn query_book_index_dyn<C: ReadScope>(
    source: &mut dyn BookSource, store: &mut C, digest: &[u8; 32],
    scratch: &mut [u8],
    read: &mut dyn FnMut(&BookIndex, &mut dyn newt_core::page_cache::CacheStorage) -> Result<(), Status>,
) -> Result<(), Status> {
    query_index_store_dyn(source, store, digest, scratch, &mut |store| {
        let identity = IndexIdentity { digest: *digest, policy: admission::POLICY_VERSION };
        let index = BookIndex::open(store, &identity).ok_or(Status::Damaged)?;
        read(&index, store)
    })
}

// Reuse the pass's checked header while retaining each storage scope's checked exit.
pub(crate) fn query_index_store<C: ReadScope, R>(
    source: &mut dyn BookSource, store: &mut C, digest: &[u8; 32], scratch: &mut [u8],
    read: impl FnOnce(&mut dyn newt_core::page_cache::CacheStorage) -> Result<R, Status>,
) -> Result<R, Status> {
    let mut read = Some(read);
    let mut out = None;
    query_index_store_dyn(source, store, digest, scratch, &mut |store| {
        let Some(f) = read.take() else { return Err(Status::Damaged); };
        out = Some(f(store)?);
        Ok(())
    })?;
    out.ok_or(Status::Damaged)
}

#[inline(never)]
fn query_index_store_dyn<C: ReadScope>(
    source: &mut dyn BookSource, store: &mut C, digest: &[u8; 32], scratch: &mut [u8],
    read: &mut dyn FnMut(&mut dyn newt_core::page_cache::CacheStorage) -> Result<(), Status>,
) -> Result<(), Status> {
    let name = book_index::FileName::new(digest, book_index::FileKind::Index);
    let bytes = source.size();
    let scoped = store.query_index(name.as_bytes(), digest, false, scratch,
        &mut || validate(source, bytes) == Status::Ok, |store| read_index_store(store, read));
    let result = match scoped {
        Ok((result, true)) => result,
        Ok((_, false)) => Err(Status::Stale),
        Err(error) => Err(error),
    };
    let damaged = matches!(result, Err(Status::Damaged | Status::IoError))
        || matches!(result, Err(Status::Stale)) && validate(source, bytes) == Status::Ok;
    // The store decides whether this failure proves index damage. A live
    // reader may reopen after removal; the query itself never rebuilds.
    if damaged { store.invalidate_index(digest); }
    result
}

// The callback's header and result temporaries are needed only after attach,
// when the native descriptor is already open.
#[inline(never)]
fn read_index_store(store: &mut dyn newt_core::page_cache::CacheStorage,
    read: &mut dyn FnMut(&mut dyn newt_core::page_cache::CacheStorage) -> Result<(), Status>,
) -> Result<(), Status> {
    read(store)
}

// Selection workspace must return before navigation and style parsing begin.
#[inline(never)]
fn select_indexed_entry<C: ReadScope>(
    source: &mut dyn BookSource, store: &mut C, digest: &[u8; 32], spine: u32,
    scratch: &mut [u8], scan: &mut [u8; 4099], selected: &mut Selection,
    opened: &mut Option<BookIndex>,
) -> Result<newt_reader_navigation::ProgressInputs, Status> {
    let (member, before, end) = query_book_index(source, store, digest, scratch, |index, store| {
        if spine >= index.header().spine { return Err(Status::NotFound); }
        let item = index.spine(store, spine).ok_or(Status::Damaged)?;
        if item.member == book_index::NONE { return Err(Status::NotFound); }
        let member = index.member(store, item.member).ok_or(Status::Damaged)?;
        let end = if spine + 1 < index.header().spine {
            index.spine(store, spine + 1).ok_or(Status::Damaged)?.before
        } else { index.header().spine_bytes };
        if end < item.before { return Err(Status::Damaged); }
        *opened = Some(*index);
        Ok((member, item.before, end))
    })?;
    let mut directory = crate::zip_container::Directory::default();
    let status = crate::zip_container::locate(source, scan, &mut directory);
    if status != Status::Ok { return Err(status); }
    selected.entry = newt_core::member_check::check_indexed(source, &member, None,
        &mut selected.href, directory.offset)?;
    if !newt_core::phased_metadata::admissible_href(selected.href(), selected.href.len()) {
        return Err(Status::Unsupported);
    }
    let index = opened.as_ref().ok_or(Status::Damaged)?;
    selected.title.copy_from_slice(&index.header().title);
    selected.language = index.header().language;
    selected.spines = index.header().spine;
    let progress = newt_reader_navigation::ProgressInputs { before, current: end - before,
        total: index.header().spine_bytes, index: spine, count: index.header().spine,
        valid: index.header().spine_bytes != 0 };
    Ok(progress)
}

impl PhasedReader<'_, '_> {
    /// Select from the durable index; no OPF/catalog parse owns this path.
    pub fn select_indexed<C: ReadScope, B: ParserBackend + ?Sized>(
        &mut self, source: &mut dyn BookSource, store: &mut C, digest: &[u8; 32],
        spine: u32, phase: &mut Phase<'_>, backend: &mut B, plain: bool,
    ) -> Result<bool, Status> {
        let _work = WorkScope::new_scoped(self.on_yield, self.work, WorkPhase::Metadata);
        let selected = &mut self.selections[self.active ^ 1];
        let mut opened = None;
        let progress = phase.with_index_open(|query, scan| {
            select_indexed_entry(source, store, digest, spine, query, scan, selected, &mut opened)
        })?;
        let index = opened.as_ref().ok_or(Status::Damaged)?;
        phase.navigation_indexed(source, backend, store, digest, index,
            progress, &mut selected.navigation, None, self.on_yield)?;
        let undeclared = !index.header().stylesheets;
        if plain { return Ok(false); }
        if undeclared { phase.defer(spine)?; }
        else {
            let status = phase.styles_indexed(source, backend, store, digest, index, selected, self.on_yield)?;
            if status == Status::OutOfMemory { return Ok(false); }
            if status != Status::Ok { return Err(status); }
            let status = phase.build_styles(source, backend, &selected.entry, selected.href(), spine, self.on_yield)?;
            if !matches!(status, Status::Ok | Status::OutOfMemory) { return Err(status); }
        }
        Ok(undeclared)
    }
}

impl PhasedReader<'_, '_> {
    pub fn open_indexed<C: ReadScope, B: ParserBackend + ?Sized>(
        &mut self, source: &mut dyn BookSource, store: &mut C, digest: &[u8; 32],
        storage: &mut PhaseStorage<'_>, lender: &mut impl BuildLoan, backend: &mut B,
    ) -> Status {
        self.close();
        storage.discard_styles();
        let bytes = source.size();
        if bytes == 0 { return Status::NotZip; }
        if bytes > admission::EXTERNAL_MAX_BYTES { return Status::Unsupported; }
        let result = storage.with_loan(lender, |phase| {
            self.select_indexed(source, store, digest, 0, phase, backend, false)
        });
        let undeclared = match result { Ok(undeclared) => undeclared, Err(error) => return error };
        let status = validate(source, bytes);
        if status != Status::Ok { return status; }
        self.active ^= 1;
        self.source_bytes = bytes;
        self.opened = true;
        self.styles_ready = storage.styles_ready(0);
        self.undeclared_styles = undeclared;
        self.proofs.selection = true;
        Status::Ok
    }

    #[inline(never)]
    pub fn prepare_chapter_menu_indexed<C: ReadScope, B: ParserBackend + ?Sized>(
        &mut self, source: &mut dyn BookSource, store: &mut C, digest: &[u8; 32], focus: u32,
        storage: &mut PhaseStorage<'_>, lender: &mut impl BuildLoan, backend: &mut B,
    ) -> Status {
        if !self.opened || !self.has_page || self.plan.is_none() || self.pending.is_some() {
            return Status::Unsupported;
        }
        let (left, right) = self.selections.split_at_mut(1);
        let (selected, staged) = if self.active == 0 { (&left[0], &mut right[0]) } else { (&right[0], &mut left[0]) };
        let current = selected.navigation.section(self.info.char_start);
        if staged.navigation.reuse_menu(current, focus) { return Status::Ok; }
        staged.navigation.invalidate_menu();
        self.styles_ready = false;
        let result = storage.with_loan(lender, |phase| {
            let index = phase.with_index_open(|query, _| query_book_index(source, store, digest, query,
                |index, _| Ok(*index)))?;
            if index.header().spine != selected.spines { return Err(Status::Stale); }
            phase.navigation_indexed(source, backend, store, digest, &index, Default::default(),
                &mut staged.navigation, Some((current, focus)), self.on_yield)
        });
        let status = result.map_or_else(|error| error, |_| validate(source, self.source_bytes));
        if status != Status::Ok { staged.navigation.invalidate_menu(); }
        status
    }
}

/// Charge the exact 4 KiB-aligned block bytes that verifying `[at, at + count)`
/// authenticates against the receipt, refusing before I/O if it exceeds budget.
fn charge_blocks(budget: &mut u64, file_size: u64, at: u64, count: u64) -> Result<(), Status> {
    if count == 0 { return Ok(()); }
    let block = crate::imported_revision::BLOCK_BYTES as u64;
    let end = at.checked_add(count).ok_or(Status::Damaged)?.min(file_size);
    if at >= end { return Ok(()); }
    let aligned_start = at & !(block - 1);
    let aligned_end = end.checked_add(block - 1).ok_or(Status::Damaged)? & !(block - 1);
    let bytes = aligned_end.saturating_sub(aligned_start);
    if bytes > *budget { return Err(Status::Unsupported); }
    *budget = budget.saturating_sub(bytes);
    Ok(())
}

struct Budgeted<'a> {
    source: &'a mut dyn BookSource,
    budget: &'a mut u64,
    allowed: &'a dyn Fn() -> bool,
    over: bool,
}
impl BookSource for Budgeted<'_> {
    fn size(&self) -> u64 { self.source.size() }
    fn read_at(&mut self, offset: u64, output: &mut [u8]) -> i32 {
        if !(self.allowed)() { return -1; }
        if charge_blocks(self.budget, self.source.size(), offset, output.len() as u64).is_err() {
            self.over = true;
            return -1;
        }
        self.source.read_at(offset, output)
    }
}

/// Cryptographically verify block 0, ZIP EOCD, the displayed chapter's local
/// header and compressed range, and all declared stylesheets against the loaded
/// `.receipt` strictly within `QUICK_VERIFY_BYTES`, using `.IDX` to locate members.
#[inline(never)]
pub fn verify_chapter_for_picture<C: ReadScope>(
    revision: &mut crate::imported_revision::ImportedRevision<'_>,
    store: &mut C, digest: &[u8; 32], spine: u32, scratch: &mut [u8],
    allowed: &dyn Fn() -> bool,
) -> Result<BookLanguage, Status> {
    if !allowed() {
        return Err(Status::IoError);
    }
    if revision.provisional() || revision.digest() != digest {
        return Err(Status::Stale);
    }
    if !revision.good() {
        return Err(if revision.block_mismatch() { Status::Stale } else { Status::IoError });
    }
    let (query, rest) = scratch.split_at_mut_checked(8256).ok_or(Status::OutOfMemory)?;
    let (scan_slice, rest) = rest.split_at_mut_checked(4099).ok_or(Status::OutOfMemory)?;
    let scan: &mut [u8; 4099] = scan_slice.try_into().map_err(|_| Status::OutOfMemory)?;
    let (href_slice, action_buf) = rest.split_at_mut_checked(512).ok_or(Status::OutOfMemory)?;
    let href: &mut [u8; 512] = href_slice.try_into().map_err(|_| Status::OutOfMemory)?;
    let mut members = [book_index::Member::default(); 9];
    let mut member_count = 1usize;
    let language = query_book_index(revision, store, digest, query, |index, store| {
        let header = index.header();
        if spine >= header.spine { return Err(Status::NotFound); }
        let item = index.spine(store, spine).ok_or(Status::Damaged)?;
        if item.member == book_index::NONE { return Err(Status::NotFound); }
        members[0] = index.member(store, item.member).ok_or(Status::Damaged)?;
        if header.stylesheets {
            if header.members > 512 { return Err(Status::Unsupported); }
            for i in 0..header.members {
                if !allowed() { return Err(Status::IoError); }
                let member = index.member(store, i).ok_or(Status::Damaged)?;
                if member.stylesheet() {
                    if member_count >= members.len() { return Err(Status::Unsupported); }
                    members[member_count] = member;
                    member_count += 1;
                }
            }
        }
        Ok(header.language)
    }).map_err(|status| {
        if revision.block_mismatch() {
            Status::Stale
        } else if status == Status::Stale {
            Status::NotFound
        } else {
            status
        }
    })?;
    if !allowed() { return Err(Status::IoError); }
    let file_size = revision.size();
    // Lend the remaining ~36 KiB parse scratch so block authentication performs
    // 4 KiB reads and retains authenticated blocks instead of 256 B reads.
    let mut action = revision.lend_action_storage(action_buf).ok_or(Status::OutOfMemory)?;
    let mut budget = crate::phase_session::QUICK_VERIFY_BYTES;
    let block_err = |rev: &crate::imported_revision::Action<'_, '_>, fallback: Status| {
        if rev.block_mismatch() {
            Status::Stale
        } else if fallback == Status::Stale {
            Status::IoError
        } else {
            fallback
        }
    };
    let verify_slice = |action: &mut crate::imported_revision::Action<'_, '_>,
                        budget: &mut u64, at: u64, count: u64| -> Result<(), Status> {
        charge_blocks(budget, file_size, at, count)?;
        if !allowed() { return Err(Status::IoError); }
        if !action.verify_range(at, count) { return Err(block_err(action, Status::IoError)); }
        Ok(())
    };
    let mut directory = crate::zip_container::Directory::default();
    let (status, over) = {
        let mut budgeted = Budgeted { source: &mut action, budget: &mut budget, allowed, over: false };
        let status = crate::zip_container::locate(&mut budgeted as &mut dyn BookSource, scan, &mut directory);
        (status, budgeted.over)
    };
    if over { return Err(Status::Unsupported); }
    if status != Status::Ok { return Err(block_err(&action, status)); }
    // Charge and authenticate block 0.
    verify_slice(&mut action, &mut budget, 0, file_size.min(crate::imported_revision::BLOCK_BYTES as u64))?;
    for member in &members[..member_count] {
        if !allowed() { return Err(Status::IoError); }
        let (checked, over) = {
            let mut budgeted = Budgeted { source: &mut action, budget: &mut budget, allowed, over: false };
            let res = newt_core::member_check::check_indexed(&mut budgeted, member, None, href, directory.offset);
            (res, budgeted.over)
        };
        if over { return Err(Status::Unsupported); }
        let checked = checked.map_err(|status| block_err(&action, status))?;
        let (at, count) = crate::imported_revision::session::chapter_range(&mut action, &checked)
            .map_err(|s| if action.block_mismatch() { Status::Stale } else if s == Status::Stale { Status::IoError } else { s })?;
        verify_slice(&mut action, &mut budget, at, count)?;
    }
    if !allowed() { return Err(Status::IoError); }
    if !action.good() { return Err(block_err(&action, Status::IoError)); }
    Ok(language)
}

struct IndexedAccess<'a, C: ReadScope> {
    store: &'a mut C,
    digest: &'a [u8; 32],
    admit: fn(&mut C, &[u8; 69]) -> bool,
}
impl<C: ReadScope, B: ParserBackend + ?Sized> LayoutAccess<B> for IndexedAccess<'_, C> {
    fn select(
        &mut self,
        reader: &mut PhasedReader<'_, '_>,
        source: &mut dyn BookSource,
        spine: u32,
        phase: &mut Phase<'_>,
        backend: &mut B,
    ) -> Result<bool, Status> {
        reader.select_indexed(source, self.store, self.digest, spine, phase, backend, false)
    }
    fn admit_write_through(&mut self, name: &[u8; 69]) -> Option<&mut dyn newt_core::page_cache::CacheStorage> {
        (self.admit)(self.store, name)
            .then(|| &mut *self.store as &mut dyn newt_core::page_cache::CacheStorage)
    }
}

fn admit_never<C: ReadScope>(_: &mut C, _: &[u8; 69]) -> bool {
    false
}

fn admit_foreground_write_through<C: ReadScope + crate::CachePresence>(store: &mut C, name: &[u8; 69]) -> bool {
    !store.present(name, false) && store.admit_foreground_page()
}

impl PhasedReader<'_, '_> {
    pub fn capture_indexed<C: ReadScope, B: ParserBackend + ?Sized>(
        &mut self, source: &mut dyn BookSource, store: &mut C, digest: &[u8; 32],
        spine: u32, target: u32, mode: Target, storage: &mut PhaseStorage<'_>,
        lender: &mut impl BuildLoan, backend: &mut B,
        breaker: &mut dyn newt_core::chapter_layout::types::LineBreak,
    ) -> Status {
        self.reset_last_layout_pages();
        if self.plan.is_none() { return Status::Unsupported; }
        if matches!(mode, Target::TocResolve | Target::TocPage) { return self.failed(Status::Unsupported); }
        let mut plain = PlainSource(source);
        let mut access = IndexedAccess { store, digest, admit: admit_never };
        self.layout_phased_selected(
            &mut plain, spine, target, mode, storage, lender, backend, breaker,
            None, &mut access,
        )
    }

    pub(crate) fn capture_indexed_with_cache<C: ReadScope + crate::CachePresence, B: ParserBackend + ?Sized>(
        &mut self, source: &mut dyn ReceiptCheck, store: &mut C, digest: &[u8; 32],
        spine: u32, target: u32, mode: Target, storage: &mut PhaseStorage<'_>,
        lender: &mut impl BuildLoan, backend: &mut B,
        breaker: &mut dyn newt_core::chapter_layout::types::LineBreak,
        write_through: Option<&([u8; 69], u32)>,
    ) -> Status {
        self.reset_last_layout_pages();
        if self.plan.is_none() { return Status::Unsupported; }
        if matches!(mode, Target::TocResolve | Target::TocPage) { return self.failed(Status::Unsupported); }
        let mut access = IndexedAccess { store, digest, admit: admit_foreground_write_through };
        self.layout_phased_selected(
            source, spine, target, mode, storage, lender, backend, breaker,
            write_through, &mut access,
        )
    }
}

impl PhasedReader<'_, '_> {
    pub fn capture_chapter_indexed<C: ReadScope, B: ParserBackend + ?Sized>(
        &mut self, source: &mut dyn BookSource, store: &mut C, digest: &[u8; 32],
        spine: u32, toc: u16, storage: &mut PhaseStorage<'_>, lender: &mut impl BuildLoan,
        backend: &mut B, breaker: &mut dyn newt_core::chapter_layout::types::LineBreak,
    ) -> Status {
        let mut plain = PlainSource(source);
        let mut access = IndexedAccess { store, digest, admit: admit_never };
        self.capture_chapter_selected(
            &mut plain, spine, toc, storage, lender, backend, breaker,
            None, &mut access,
        )
    }

    pub(crate) fn capture_chapter_indexed_with_cache<C: ReadScope + crate::CachePresence, B: ParserBackend + ?Sized>(
        &mut self, source: &mut dyn ReceiptCheck, store: &mut C, digest: &[u8; 32],
        spine: u32, toc: u16, storage: &mut PhaseStorage<'_>, lender: &mut impl BuildLoan,
        backend: &mut B, breaker: &mut dyn newt_core::chapter_layout::types::LineBreak,
        write_through: Option<&([u8; 69], u32)>,
    ) -> Status {
        let mut access = IndexedAccess { store, digest, admit: admit_foreground_write_through };
        self.capture_chapter_selected(
            source, spine, toc, storage, lender, backend, breaker,
            write_through, &mut access,
        )
    }
}

#[cfg(test)]
mod picture_budget_tests {
    use super::*;

    #[test]
    fn charge_blocks_rounds_unaligned_ranges_and_enforces_cap() {
        let mut budget = crate::phase_session::QUICK_VERIFY_BYTES;
        let file_size = 512 * 1024;
        // 2-byte range straddling a 4 KiB boundary charges 2 full blocks (8 KiB).
        assert_eq!(charge_blocks(&mut budget, file_size, 4095, 2), Ok(()));
        assert_eq!(budget, crate::phase_session::QUICK_VERIFY_BYTES - 8192);
        // Zero-length range charges nothing.
        assert_eq!(charge_blocks(&mut budget, file_size, 4095, 0), Ok(()));
        assert_eq!(budget, crate::phase_session::QUICK_VERIFY_BYTES - 8192);
        // Exact remaining budget succeeds, one extra block fails with Unsupported.
        let mut exact = 8192;
        assert_eq!(charge_blocks(&mut exact, file_size, 4096, 8192), Ok(()));
        assert_eq!(exact, 0);
        assert_eq!(charge_blocks(&mut exact, file_size, 12288, 1), Err(Status::Unsupported));
        // Overflowing range fails with Damaged.
        let mut overflow = 8192;
        assert_eq!(charge_blocks(&mut overflow, file_size, u64::MAX - 10, 20), Err(Status::Damaged));
    }

    #[test]
    fn budgeted_zip_locate_stops_before_exceeding_cap_on_long_comment() {
        struct CountingSource { size: u64, bytes_read: u64 }
        impl BookSource for CountingSource {
            fn size(&self) -> u64 { self.size }
            fn read_at(&mut self, offset: u64, output: &mut [u8]) -> i32 {
                if offset >= self.size { return 0; }
                let n = output.len().min((self.size - offset) as usize);
                output[..n].fill(0);
                self.bytes_read += n as u64;
                n as i32
            }
        }
        // A 200 KiB file with no EOCD signature forces locate() to scan backwards
        // up to 65,557 bytes. With a 16 KiB budget, Budgeted must stop before reading
        // past the cap instead of reading all 65 KiB.
        let mut raw = CountingSource { size: 200 * 1024, bytes_read: 0 };
        let mut budget = 16 * 1024;
        let allowed = || true;
        let mut scan = [0u8; 4099];
        let mut dir = crate::zip_container::Directory::default();
        let mut budgeted = Budgeted { source: &mut raw, budget: &mut budget, allowed: &allowed, over: false };
        let status = crate::zip_container::locate(&mut budgeted as &mut dyn BookSource, &mut scan, &mut dir);
        assert_eq!(status, Status::IoError);
        assert!(budgeted.over, "locate must trip over-budget before reading 64 KiB tail");
        assert!(raw.bytes_read <= 16 * 1024, "read {} bytes past 16 KiB budget", raw.bytes_read);
    }
}
