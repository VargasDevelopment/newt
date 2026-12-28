// SPDX-License-Identifier: MIT
//! The frozen optional revision session's physical owners, without self loans.
use crate::{reader_hash::MbedHasher, reader_verification::ReaderVerification,
    sd_revision::SdRevisionState};
use newt_native_storage::{Native, RouteState, Authority, LoanError, SourceChangeHints,
    chapter_cache::{ChapterCacheState, ChapterCacheStorage}};
use newt_phased_reader::BookLanguage;
use newt_reader_ui::ReaderSourceState;
use newt_phased_reader::imported_revision::RevisionPorts;
use newt_sdk_heap::Fixed;
use super::ReaderBacking;

const VERIFIED_REUSED: u8 = 0x80;
const RELEASE_FAILED: u8 = 0x40;
const KNOWN_SEGMENTED: u8 = 0x20;
const VERIFIED_LANG_MASK: u8 = 0x0f;
const _: () = assert!(BookLanguage::ALL.len() < VERIFIED_LANG_MASK as usize);

#[inline(never)]
fn verified_source_tag(mount: u16, key: &str, digest: &[u8; 32], hints: SourceChangeHints) -> u32 {
    let mut h = 0x811c_9dc5u32;
    for chunk in [
        &mount.to_le_bytes()[..],
        key.as_bytes(),
        digest.as_slice(),
        &hints.bytes.to_le_bytes(),
        &hints.modified.to_le_bytes(),
    ] {
        for &byte in chunk {
            h = (h ^ u32::from(byte)).wrapping_mul(0x0100_0193);
        }
    }
    h ^= h >> 16;
    h = h.wrapping_mul(0x85eb_ca6b);
    h ^= h >> 13;
    h = h.wrapping_mul(0xc2b2_ae35);
    (h ^ (h >> 16)) | 1
}

pub(super) struct Session {
    pub(super) route: RouteState,
    pub(super) receipt: SdRevisionState,
    pub(super) pages: ChapterCacheState,
    pub(super) whole: MbedHasher,
    pub(super) block: MbedHasher,
    pub(super) scratch: [u8; 256],
    pub(super) source: Option<ReaderSourceState>,
    pub(super) verification: ReaderVerification<MbedHasher>,
    /// Compact 4-byte identity hash (nonzero when active) over `(mount, key,
    /// digest, hints)` for Home->Reopen verification reuse; fits inside
    /// `Session`'s existing tail padding with `meta` (0 B heap delta vs T0).
    /// `mount` tracks `sd_mount_generation` (boot/Add-books remounts);
    /// same-boot card swaps are guarded by card-missing/unconfirmed clears plus
    /// mandatory cryptographic chapter verification whenever `VERIFIED_REUSED` is set.
    verified_tag: u32,
    /// Packs `VERIFIED_REUSED` (bit 7), `RELEASE_FAILED` (bit 6, replacing the
    /// standalone bool), `KNOWN_SEGMENTED` (bit 5, map-first probe hint), and
    /// `Option<BookLanguage>` (low 4 bits).
    meta: u8,
}
impl Session {
    pub(super) fn matches_verified(&mut self, mount: u16, key: &str, digest: &[u8; 32], hints: SourceChangeHints) -> bool {
        mount & 1 != 0
            && self.verified_tag != 0
            && hints.valid()
            && self.verification.state() == crate::reader_verification::Verification::Verified
            && !self.verification.control().flags.prepared()
            && self.verified_tag == verified_source_tag(mount, key, digest, hints)
    }

    pub(super) fn note_source_identity(&mut self, mount: u16, key: &str, digest: &[u8; 32],
        hints: SourceChangeHints, reused: bool,
    ) {
        if mount & 1 != 0 && hints.valid() {
            let tag = verified_source_tag(mount, key, digest, hints);
            // Only clear language/segmented hints when switching from a prior
            // verified source identity; initial tag assignment preserves hints
            // recorded during the current open's picture probe.
            if self.verified_tag != 0 && self.verified_tag != tag {
                self.meta &= RELEASE_FAILED;
            }
            self.verified_tag = tag;
            if reused {
                self.meta |= VERIFIED_REUSED;
            } else {
                self.meta &= !VERIFIED_REUSED;
            }
        } else {
            self.clear_verified();
        }
    }

    pub(super) fn verified_bytes(&self) -> u32 {
        self.source.as_ref().and_then(|s| u32::try_from(s.bytes()).ok()).unwrap_or(0)
    }

    pub(super) fn clear_verified(&mut self) {
        self.verified_tag = 0;
        self.meta &= RELEASE_FAILED;
    }

    pub(super) fn reused_verified(&self) -> bool {
        self.meta & VERIFIED_REUSED != 0
    }

    pub(super) fn clear_reused_verified(&mut self) {
        self.meta &= !VERIFIED_REUSED;
    }

    pub(super) fn note_release_failed(&mut self) {
        self.meta |= RELEASE_FAILED;
    }

    pub(super) fn known_language(&self) -> Option<BookLanguage> {
        match self.meta & VERIFIED_LANG_MASK {
            1 => Some(BookLanguage::Default),
            2 => Some(BookLanguage::Chinese),
            3 => Some(BookLanguage::Japanese),
            4 => Some(BookLanguage::Korean),
            _ => None,
        }
    }

    pub(super) fn note_language(&mut self, language: BookLanguage) {
        let code = match language {
            BookLanguage::Default => 1,
            BookLanguage::Chinese => 2,
            BookLanguage::Japanese => 3,
            BookLanguage::Korean => 4,
        };
        self.meta = (self.meta & !VERIFIED_LANG_MASK) | code;
    }

    pub(super) fn known_segmented(&self) -> bool {
        self.meta & KNOWN_SEGMENTED != 0
    }

    pub(super) fn note_segmented(&mut self, segmented: bool) {
        if segmented {
            self.meta |= KNOWN_SEGMENTED;
        } else {
            self.meta &= !KNOWN_SEGMENTED;
        }
    }

    pub(super) fn prepared_change<N: Native>(&mut self,
        selected: &mut super::selected::SelectedSource, source_native: &mut N,
        receipt_native: &mut N, cancel: &dyn Authority, yielded: &dyn Fn(), now: fn() -> u32,
    ) -> Option<[u8; 32]> {
        if !self.verification.control().flags.prepared()
            || self.verification.state() != crate::reader_verification::Verification::Changed { return None; }
        let route = self.route.lend(cancel, now);
        let mut receipt = crate::sd_revision::SdRevisionStorage::lend(&mut self.receipt,
            receipt_native, &route).ok()?;
        let mut whole = self.whole.borrow_with_yield(yielded);
        let mut block = self.block.borrow_with_yield(yielded);
        let digest = selected.with_source(source_native, Some(cancel), |raw|
            with_source(&mut self.source, RevisionPorts { source: Some(raw), store: &mut receipt,
                whole: &mut whole, block: Some(&mut block), scratch: &mut self.scratch },
                |revision| revision.digest())).ok()?.ok()?;
        self.clear_verified();
        self.verification.adopt_changed().then_some(digest)
    }

    /// Allocate at frozen new(nothrow) ReaderRevisionSession, before either
    /// hasher constructor. The caller holds the initialized SDK/SD domain.
    // End construction moves before the caller begins import.
    #[inline(never)]
    pub(super) fn try_new<N: Native>(native: &mut N, key: &str,
        cancel: &dyn Authority, now: fn() -> u32,
    ) -> Option<Fixed<Self>> {
        Fixed::try_new_with(|| {
            let route = RouteState::new(crate::reader_book::CACHE_ROOT, key);
            let receipt = SdRevisionState::new(native, &route.lend(cancel, now));
            Self {
                route, receipt, pages: ChapterCacheState::new(),
                // SAFETY: the enclosing image's Home owns the initialized SDK.
                // Actual streaming always uses borrow_with_yield's UI hook;
                // no borrowed callback enters these persistent owners.
                whole: unsafe { MbedHasher::new(None) },
                // SAFETY: same SDK lease, with a distinct exclusive context.
                block: unsafe { MbedHasher::new(None) },
                scratch: [0; 256], source: None,
                verification: ReaderVerification::new(),
                verified_tag: 0,
                meta: 0,
            }
        })
    }

    pub(super) fn close<N: Native>(&mut self, native: &mut N,
        cancel: &dyn Authority, now: fn() -> u32,
    ) -> Result<bool, LoanError> {
        self.prepare_reopen(native, cancel, now, false)
    }

    pub(super) fn prepare_reopen<N: Native>(&mut self, native: &mut N,
        cancel: &dyn Authority, now: fn() -> u32, keep_verification: bool,
    ) -> Result<bool, LoanError> {
        if !keep_verification {
            self.verification.reset();
            self.clear_verified();
        }
        self.source = None;
        let route = self.route.lend(cancel, now);
        // Both real descriptors are closed, even if the first close fails.
        let receipt = self.receipt.close(native, &route);
        let pages = self.pages.close(native, &route);
        let released = self.meta & RELEASE_FAILED == 0;
        self.meta &= !RELEASE_FAILED;
        let clean = match (receipt, pages) {
            (Ok(receipt), Ok(pages)) => Ok(receipt.clean && pages.clean && released),
            (Err(error), _) | (_, Err(error)) => Err(error),
        };
        if !matches!(clean, Ok(true)) {
            self.verification.reset();
            self.clear_verified();
        }
        clean
    }

    /// Frees the third of the card's three open files, for one record at a time.
    #[inline(never)]
    pub(super) fn release_pages<N: Native>(&mut self, native: &mut N,
        cancel: &dyn Authority, now: fn() -> u32,
    ) -> Result<bool, LoanError> {
        let route = self.route.lend(cancel, now);
        Ok(ChapterCacheStorage::lend(&mut self.pages, native, &route)?.access().release_for_state())
    }

    /// Home's cover job needs two of the card's three open files while the
    /// selected source stays open (#182), so close Pages and the receipt.
    /// The next open or reader operation reloads both. Ok(false) is a failed
    /// close, which the next `close` still reports. A changed book's prepared
    /// import can only reach Home if Back lands between its Stale open and
    /// the next idle reopen; it then costs one more full hash on the next Read.
    pub(super) fn release_for_cover<N: Native>(&mut self, native: &mut N,
        cancel: &dyn Authority, now: fn() -> u32,
    ) -> Result<bool, LoanError> {
        let pages = self.release_pages(native, cancel, now)?;
        let route = self.route.lend(cancel, now);
        let receipt = self.receipt.close(native, &route)?.clean;
        if !(pages && receipt) {
            self.note_release_failed();
        }
        Ok(pages && receipt)
    }

    /// The Hub's record is the third of the card's three open files, beside
    /// the source and the receipt, so close Pages. Ok(false): it failed, which
    /// `close` still reports. A close lost before, whoever dropped it, is the
    /// boot's (`newt_native_io::close_lost`), which the room asks first.
    #[cfg(feature = "hub")]
    pub(super) fn release_for_hub<N: Native>(&mut self, native: &mut N,
        cancel: &dyn Authority, now: fn() -> u32,
    ) -> Result<bool, LoanError> {
        let pages = self.release_pages(native, cancel, now)?;
        if !pages { self.note_release_failed(); }
        Ok(pages)
    }
}

#[path = "reader_image_source_loan.rs"]
mod source_loan;
pub(super) use source_loan::{with_source, with_source_lent};

impl super::Runtime {
    /// A changed source or an interrupted open reopens once no input is pending.
    pub(super) fn reopen_owed(&self) -> bool {
        matches!(self.memory, ReaderBacking::Interrupted) || self.session.as_ref()
            .is_some_and(|s| s.verification.state() == crate::reader_verification::Verification::Changed)
    }

    /// Whether a Back or Power press (not a timeout) stopped this open. That is a
    /// pause, not a result: no issue or verification result is kept, the session
    /// is released as if the open never started, and a reopen is owed.
    pub(super) fn interrupted_open(&mut self, home: &mut crate::app_image::Home<'_>,
        events: &crate::app_image::Events<'_, '_>) -> bool {
        if !events.control.cancelled() || events.control.timed_out() { return false; }
        if self.close_runtime(home).is_err() { crate::app_power::stop(); }
        self.memory = ReaderBacking::Interrupted;
        true
    }

    /// Frozen reader.close then selection.closeSource: optional session first,
    /// then its selected file. No field or policy borrow survives this call.
    pub(super) fn close_runtime(&mut self, home: &mut crate::app_image::Home<'_>)
        -> Result<(), newt_c3_board::Error> {
        use crate::home_startup::CardPort;
        self.accept_open = false;
        self.reflow_anchor = None;
        self.closed_exit = super::ClosedExit::None;
        self.receipt_reload_owed = false;
        if let Some(memory) = self.memory.external_mut() {
            memory.lend(|memory| {
                let book = &mut *memory.runtime;
                book.owner.close(&mut book.reader);
            });
        }
        self.memory = ReaderBacking::Closed;
        self.standalone_status = newt_core::zip_container::Status::NotFound;
        self.restore_failure = newt_reader_ui::RestoreFailure::None;
        if self.session.is_none() && self.source.is_none() {
            self.selection.close_source(&mut || {});
            return Ok(());
        }
        home.with_storage_io(|home, io| {
            let mut native = home.card.port(io);
            let mut result = Ok(());
            self.selection.close_source(&mut || {
                if let Some(mut session) = self.session.take() {
                    if !matches!(session.close(&mut native, &super::boot::NoCancel,
                        super::millis), Ok(true)) {
                        result = Err(newt_c3_board::Error::Io);
                    }
                }
                if let Some(source) = self.source.as_mut() { source.close(&mut native); }
            });
            result
        })?
    }
}
