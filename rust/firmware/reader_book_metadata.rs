// SPDX-License-Identifier: MIT
//! Frozen library_source_verification.h and library_reader_save.h live metadata.
//! Both session and strict ownerless identity use the existing Pages owner.
use core::cell::Cell;
use newt_core::{progress::{Locator, Progress}, progress_store::PeerLocators};
use newt_phased_reader::{PhasedReader, imported_revision::Digest};
use crate::{reader_exit_metadata::ExitMetadata, reader_metadata::{self, IdentityStorage}};
use newt_sdk_heap::Fixed;
use newt_reader_navigation::{Estimate, Section};

/// Metadata may borrow the live reader only after parser ownership returns.
pub(crate) trait MetadataReader {
    fn chapter_at(&self, at: Locator) -> Section<'_>;
    fn progress_estimate(&self) -> Estimate;
    fn overall_estimated(&self) -> bool;
}
impl MetadataReader for PhasedReader<'_, '_> {
    fn chapter_at(&self, at: Locator) -> Section<'_> {
        let mut section = self.section_at(at);
        // A generated section number is a display fallback, not a saved identity.
        if section.generic { section.label = b""; }
        section
    }
    fn progress_estimate(&self) -> Estimate { self.progress_estimate() }
    fn overall_estimated(&self) -> bool { self.info().overall_estimated }
}

/// Caller binds the saved book/source and defers pinned pages before loading
/// durable peers. True means an observed stop owes a retry, not a failed write.
// Keep cold metadata locals out of the persistent reader loop's frame.
#[inline(never)]
pub(crate) fn publish<S: IdentityStorage>(
    pages: &mut S, reader: &dyn MetadataReader,
    digest: &Digest, saved: &Progress, peers: &PeerLocators,
    source_verified: bool, title_deferred: bool, session_present: bool,
    delayed: bool, producing: bool, stop: &dyn Fn() -> bool,
) -> bool {
    let eligible = !title_deferred && source_verified;
    if eligible && !producing {
        let _ = reader_metadata::save_checkpoint(
            pages, digest, saved.locator, reader.chapter_at(saved.locator), peers,
            |at| reader.chapter_at(at), stop,
        );
    }
    if stop() { return true; }

    // The strict ownerless route publishes identity only; estimates require
    // the session, as in saveCheckpointEstimate/saveEstimate.
    if !eligible || !session_present || !reader.overall_estimated() || producing { return false; }
    let estimate = reader.progress_estimate();
    // A chapter turn cannot replace durable weights for an unacknowledged spine.
    if delayed && (estimate.spine != saved.locator.spine
        || saved.locator.character > estimate.chapter_chars) { return false; }

    let interrupted = Cell::new(false);
    let _ = reader_metadata::estimate::save(pages, digest, estimate, &|| {
        let stopped = interrupted.get() || stop();
        interrupted.set(stopped);
        stopped
    });
    pages.close_checkpoint_storage();
    // An already-equal record never calls the pre-publication stop callback.
    interrupted.get()
}

/// What an exit keeps for Home's metadata.
pub(crate) enum ExitCapture<'a> {
    /// The capture itself, taken while the exit still lends the reader.
    Now(&'a mut Option<Fixed<ExitMetadata>>, u16),
    /// Only the peer places the save collected. Sleep takes the capture after
    /// its picture, so the capture cannot cost the picture its heap or time.
    Peers(&'a mut Option<PeerLocators>),
}

fn estimate_at(reader: &dyn MetadataReader, saved: Locator) -> Option<Estimate> {
    if !reader.overall_estimated() { return None; }
    let estimate = reader.progress_estimate();
    (estimate.spine == saved.spine && saved.character <= estimate.chapter_chars).then_some(estimate)
}

/// Repair Home's estimate record without publishing a new place.
#[inline(never)]
pub(crate) fn repair_estimate<S: IdentityStorage>(pages: &mut S, reader: &dyn MetadataReader,
    digest: &Digest, saved: Locator, stop: &dyn Fn() -> bool, invalidate: impl FnOnce() -> bool,
) {
    use newt_core::{book_semantic_index::{POLICY_VERSION, PRE_PICTURE_POLICY_VERSION},
        durable::RecordReadError::MissingOrInvalid};
    if stop() { return; }
    let Some(estimate) = estimate_at(reader, saved) else { return; };
    if [POLICY_VERSION, PRE_PICTURE_POLICY_VERSION].into_iter().all(|policy| {
        matches!(reader_metadata::estimate::load_for_home(
            pages, digest, saved.spine, saved.character, policy), Err(MissingOrInvalid))
    }) && !stop() && invalidate() {
        let _ = reader_metadata::estimate::save(pages, digest, estimate, stop);
    }
    pages.close_checkpoint_storage();
}

fn fill_home_fields(capture: &mut ExitMetadata, mount: u16, reader: &PhasedReader<'_, '_>, saved: Locator) {
    capture.mount = mount;
    // Home uses the saved character, before the reader's last-page 100% override.
    let page = reader.info();
    capture.percent = if page.overall_known && page.spine == saved.spine && page.char_start == saved.character {
        page.overall_percent
    } else { u8::MAX };
}

/// Take Home's optional capture at the saved place from the live reader. Its
/// heap is taken only after the place and destination are saved, so on a
/// tight heap it cannot cost either.
pub(crate) fn capture_exit(slot: &mut Option<Fixed<ExitMetadata>>, mount: u16, reader: &PhasedReader<'_, '_>,
    digest: &Digest, saved: Locator, sequence: u32, peers: &PeerLocators,
) {
    if slot.is_none() { *slot = Fixed::try_new_with(ExitMetadata::new); }
    let Some(capture) = slot.as_deref_mut() else { return; };
    capture.keep_identity(digest, saved, sequence, Some(reader.chapter_at(saved).label), peers,
        |at| reader.chapter_at(at));
    fill_home_fields(capture, mount, reader, saved);
    if let Some(estimate) = estimate_at(reader, saved) {
        capture.keep_estimate(estimate);
    }
}

/// Refresh only `home.nhp` on an unchanged exit back to Home (e.g., after switching books).
pub(crate) fn capture_home_projection(slot: &mut Option<Fixed<ExitMetadata>>, mount: u16,
    reader: &PhasedReader<'_, '_>, digest: &Digest, saved: Locator, sequence: u32,
) {
    if slot.is_none() { *slot = Fixed::try_new_with(ExitMetadata::new); }
    let Some(capture) = slot.as_deref_mut() else { return; };
    capture.keep_projection(digest, saved, sequence, Some(reader.chapter_at(saved).label));
    fill_home_fields(capture, mount, reader, saved);
}
