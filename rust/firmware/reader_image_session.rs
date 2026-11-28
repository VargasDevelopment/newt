// SPDX-License-Identifier: MIT
//! The frozen optional revision session's physical owners, without self loans.
use crate::{reader_hash::MbedHasher, reader_verification::ReaderVerification,
    sd_revision::SdRevisionState};
use newt_native_storage::{Native, RouteState, Route, Authority, LoanError,
    card_latch::{self, Deadline}, chapter_cache::{ChapterCacheState, ChapterCacheStorage}};
use newt_reader_ui::ReaderSourceState;
use newt_phased_reader::imported_revision::RevisionPorts;
use newt_sdk_heap::Fixed;
use super::ReaderBacking;

/// The session's way to the card. A cancel closes the reader's source, and
/// until a press or a due checkpoint reloads it the card latch refuses every
/// card call. Optional work (the title, metadata, the resume picture) then
/// gets no route at all, so it doesn't retry against the latch (#199).
pub(super) struct CardRoute(RouteState);
impl CardRoute {
    /// Owner work: open, a press's operation or exit, the one reload, and
    /// close, under `cancel`. While the latch is closed the route reports
    /// cancelled, so a refused read is never taken for a changed book.
    pub(super) fn owner<'op>(&'op self, cancel: &'op dyn Authority, now: fn() -> u32) -> Route<'op> {
        self.0.lend(cancel, now)
    }
    /// Optional work, refused while a cancel holds `source` closed.
    pub(super) fn optional(&self, source: &Option<ReaderSourceState>) -> Option<Route<'_>> {
        (!source.as_ref().is_some_and(ReaderSourceState::closed_by_cancel))
            .then(|| self.0.lend(&super::boot::NoCancel, super::millis))
    }
}

pub(super) struct Session {
    pub(super) route: CardRoute,
    pub(super) receipt: SdRevisionState,
    pub(super) pages: ChapterCacheState,
    pub(super) whole: MbedHasher,
    pub(super) block: MbedHasher,
    pub(super) scratch: [u8; 256],
    pub(super) source: Option<ReaderSourceState>,
    pub(super) verification: ReaderVerification<MbedHasher>,
    /// A failed `release_for_cover` close, which `close` still reports.
    release_failed: bool,
}
impl Session {
    pub(super) fn prepared_change<N: Native>(&mut self,
        selected: &mut super::selected::SelectedSource, source_native: &mut N,
        receipt_native: &mut N, cancel: &dyn Authority, yielded: &dyn Fn(), now: fn() -> u32,
    ) -> Option<[u8; 32]> {
        if !self.verification.control().flags.prepared()
            || self.verification.state() != crate::reader_verification::Verification::Changed { return None; }
        let route = self.route.owner(cancel, now);
        let mut receipt = crate::sd_revision::SdRevisionStorage::lend(&mut self.receipt,
            receipt_native, &route).ok()?;
        let mut whole = self.whole.borrow_with_yield(yielded);
        let mut block = self.block.borrow_with_yield(yielded);
        let digest = selected.with_source(source_native, Some(cancel), |raw|
            with_source(&mut self.source, RevisionPorts { source: Some(raw), store: &mut receipt,
                whole: &mut whole, block: Some(&mut block), scratch: &mut self.scratch },
                |revision| revision.digest())).ok()?.ok()??;
        self.verification.adopt_changed().then_some(digest)
    }

    /// A verification pass's descriptor, borrowed through the reader source's
    /// reload gate rather than raw: it reloads what a cancel closed and lends
    /// nothing while the source is closed (#199). A cancel stays a cancel.
    pub(super) fn with_checked_source<N: Native, R>(&mut self,
        selected: &mut super::selected::SelectedSource, source_native: &mut N,
        receipt_native: &mut N, cancel: &dyn Authority, yielded: &dyn Fn(), now: fn() -> u32,
        expected: &[u8; 32],
        work: impl FnOnce(&mut dyn newt_core::zip_window::source::BookSource,
            &mut ReaderVerification<MbedHasher>) -> R,
    ) -> Result<R, newt_reader_ui::Interrupted> {
        let checked = self.with_reader_source(selected, source_native, receipt_native, cancel, yielded, now,
            |revision, verification| revision.with_checked_source(|raw, digest|
                (digest == expected).then(|| work(raw, verification))));
        match checked {
            Some(Ok(Some(done))) => Ok(done),
            Some(Err(gate)) => Err(gate),
            _ if cancel.cancelled() => Err(newt_reader_ui::Interrupted::Cancelled),
            _ => Err(newt_reader_ui::Interrupted::Changed),
        }
    }

    /// The one reload of the source a cancel closed: only it opens the card
    /// latch, and only under a deadline. True once the source reads again (#199).
    pub(super) fn reload_after_cancel<N: Native>(&mut self,
        selected: &mut super::selected::SelectedSource, source_native: &mut N,
        receipt_native: &mut N, deadline: &Deadline<'_>, yielded: &dyn Fn(), now: fn() -> u32,
    ) -> bool {
        deadline.reload(|deadline| self.with_reader_source(selected, source_native, receipt_native,
            deadline, yielded, now, |revision, _| revision.reload_after_cancel(&|| !deadline.cancelled())) == Some(true))
    }

    /// The reader source over its receipt and the selected descriptor, for
    /// one short operation under `cancel`. None when the loan failed.
    fn with_reader_source<N: Native, R>(&mut self,
        selected: &mut super::selected::SelectedSource, source_native: &mut N,
        receipt_native: &mut N, cancel: &dyn Authority, yielded: &dyn Fn(), now: fn() -> u32,
        work: impl FnOnce(&mut newt_reader_ui::ReaderSource<'_>, &mut ReaderVerification<MbedHasher>) -> R,
    ) -> Option<R> {
        let Self { route, receipt, whole, block, scratch, source, verification, .. } = self;
        let route = route.owner(cancel, now);
        let mut receipt = crate::sd_revision::SdRevisionStorage::lend(receipt, receipt_native, &route).ok()?;
        let mut whole = whole.borrow_with_yield(yielded);
        let mut block = block.borrow_with_yield(yielded);
        selected.with_source(source_native, Some(cancel), |raw|
            with_source(source, RevisionPorts { source: Some(raw), store: &mut receipt,
                whole: &mut whole, block: Some(&mut block), scratch },
                |revision| work(revision, verification))).ok()?.ok()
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
                route: CardRoute(route), receipt, pages: ChapterCacheState::new(),
                // SAFETY: the enclosing image's Home owns the initialized SDK.
                // Actual streaming always uses borrow_with_yield's UI hook;
                // no borrowed callback enters these persistent owners.
                whole: unsafe { MbedHasher::new(None) },
                // SAFETY: same SDK lease, with a distinct exclusive context.
                block: unsafe { MbedHasher::new(None) },
                scratch: [0; 256], source: None,
                verification: ReaderVerification::new(),
                release_failed: false,
            }
        })
    }

    pub(super) fn close<N: Native>(&mut self, native: &mut N,
        cancel: &dyn Authority, now: fn() -> u32,
    ) -> Result<bool, LoanError> {
        self.verification.reset();
        self.source = None;
        card_latch::set_closed(false);
        let route = self.route.owner(cancel, now);
        // Both real descriptors are closed, even if the first close fails.
        let receipt = self.receipt.close(native, &route);
        let pages = self.pages.close(native, &route);
        let released = !core::mem::take(&mut self.release_failed);
        match (receipt, pages) {
            (Ok(receipt), Ok(pages)) => Ok(receipt.clean && pages.clean && released),
            (Err(error), _) | (_, Err(error)) => Err(error),
        }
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
        let route = self.route.owner(cancel, now);
        let pages = ChapterCacheStorage::lend(&mut self.pages, native, &route)?.access().release_for_state();
        let receipt = self.receipt.close(native, &route)?.clean;
        self.release_failed |= !(pages && receipt);
        Ok(pages && receipt)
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
        self.reflow_anchor = None;
        self.closed_exit = super::ClosedExit::None;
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
