// SPDX-License-Identifier: MIT
//! Live optional checkpoint records, before statistics or page-cache work.
use super::*;
use crate::{app_image::{Application, Events, Home}, home_startup::CardPort,
    reader_pages::ReaderPages, reading_state_medium::MountedStateMedium};
use newt_core::{durable::Load, external_progress_store::ExternalProgressStore,
    progress_store::PeerLocators, selection_authority::flag};
use newt_input_policy::native::UiQueue;
use newt_native_storage::{Authority, chapter_cache::ChapterCacheStorage, reading_state::ReadingStateRouter};

// A lookup stopped part way can read a present record as missing, and a
// missing record authorizes a save. The latch keeps any stop seen during the
// lookup visible to the check after it, whatever the queue does meanwhile.
struct TitleLookup<'a, 'queue> { queue: &'a UiQueue<'queue>, stopped: core::cell::Cell<bool> }
impl Authority for TitleLookup<'_, '_> {
    fn cancelled(&self) -> bool {
        let stopped = self.stopped.get() || self.queue.physical_at_head();
        self.stopped.set(stopped);
        stopped
    }
}

impl Runtime {
    // Metadata's temporary reader/store views must end before the driver runs.
    #[inline(never)]
    pub(super) fn service_metadata_image(&mut self, home: &mut Home<'_>,
        ui: &Application<'_>, events: &Events<'_, '_>,
    ) -> bool {
        if self.selection.flags() & flag::DERIVED_OWED == 0
            || millis().wrapping_sub(self.metadata_at) < super::HOME_METADATA_MS { return false; }
        let verified = self.session.as_ref().is_none_or(|session|
            session.verification.state() == crate::reader_verification::Verification::Verified);
        if !self.selection.active() || !self.selection.selection_verified(&mut || verified) { return false; }
        let Some(saved) = self.checkpoint.acknowledged_for(self.selection.digest())
            .filter(|saved| saved.book == self.selection.book_id()) else { return false; };
        let Some(memory) = self.memory.external_mut() else { return false; };
        let Self { selection, session, idle, metadata_at, .. } = self;
        let title_deferred = selection.flags() & flag::TITLE_DEFERRED != 0;
        let filename = selection.identity().filename;
        let Some(filename) = newt_core::library_name::name_bytes(&filename)
            .and_then(|name| core::str::from_utf8(name).ok()) else { return false; };
        let digest = *selection.digest();
        let result = memory.lend(|memory| home.with_reader_io(|scope| {
            let stopped = || events.queue.pending() || {
                #[cfg(feature = "dev-usb")]
                { scope.bus.log.available() > 0 || !ui.bridge.background_work_ready() }
                #[cfg(not(feature = "dev-usb"))]
                { let _ = ui; false }
            };
            if stopped() { return false; }
            let mut work = |pages: &mut ReaderPages<'_, newt_native_io::OsNative<'_>>, has_session| {
                // A cached displayed page remains pinned until a normal State
                // duty releases it. Optional metadata cannot make it cold.
                if pages.0.access().pinned_page().is_some() { return false; }
                selection.retire_checkpoint_metadata();
                let mut peers = PeerLocators::default();
                let loaded = {
                    let mut access = pages.0.access();
                    let mut medium = MountedStateMedium::new(scope.io, Some(&mut access));
                    let mut native = scope.card.port(scope.io);
                    let mut store = ReadingStateRouter::new(crate::nvs::NvsBlobBackend::new(scope.nvs),
                        scope.facts, &mut medium, &mut native);
                    ExternalProgressStore::new(&mut store, Some(&digest)).load_peer_locators(&mut peers)
                };
                let retry = if loaded != Load::Loaded(()) { stopped() }
                else if !crate::reader_metadata::invalidate_home_cache(&mut scope.io.port()) { false }
                else {
                    crate::reader_book::metadata::publish(pages, &memory.runtime.reader, &digest,
                        &saved, &peers, verified, title_deferred, has_session, true, false, &stopped)
                };
                // Only a stopped write stays owed. A refused one waits for the
                // next verified reading save. Until then Home shows the older
                // title only at its exact place, and the older estimate only
                // in the same chapter.
                if retry { selection.defer_checkpoint_metadata(); }
                true
            };
            if let Some(session) = session.as_mut() {
                let session::Session { route, pages, .. } = &mut **session;
                let route = route.lend(&boot::NoCancel, millis);
                let mut native = scope.io.port();
                let Ok(pages) = ChapterCacheStorage::lend(pages, &mut native, &route) else { return false; };
                work(&mut ReaderPages(pages), true)
            } else {
                super::checkpoint::with_ownerless_pages(scope.io, filename, &boot::NoCancel,
                    |pages| work(pages, false))
                    .unwrap_or(false)
            }
        })).unwrap_or(false);
        if result {
            *metadata_at = millis();
            idle.note_input(millis());
        }
        result
    }

    pub(super) fn rearm_title_image(&mut self) {
        if let Some(session) = self.session.as_mut() {
            session.verification.control().flags.rearm_title();
        }
    }

    pub(super) fn retry_home_title_image(&mut self, home: &mut Home<'_>, queue: &UiQueue<'_>) {
        if self.session.as_mut().is_some_and(|session| session.verification.control().flags.title_interrupted())
            && millis().wrapping_sub(self.idle.quiet_from) >= super::cover_idle::SETTLE_MS
            && !queue.pending() {
            self.publish_title_image(home, queue, true);
        }
    }

    /// Frozen publishMetadata (#317): after a verified page, the card keeps
    /// this book's title for the next boot's Home. A complete record or one
    /// with the same title is kept, and an unreadable one is never rewritten.
    /// A refusal waits for input or a checkpoint. A queued physical press
    /// stops the read and leaves it owed for the next quiet idle pass.
    /// A displayed cached page stays pinned.
    #[inline(never)]
    pub(super) fn publish_title_image(&mut self, home: &mut Home<'_>, queue: &UiQueue<'_>, quiet: bool) {
        use newt_core::durable::RecordReadError::{MissingOrInvalid, Unreadable};
        use newt_phased_reader::semantic_metadata::{READ_ATTEMPTS, ReaderSemanticMetadata};
        if self.selection.flags() & flag::TITLE_DEFERRED != 0 { return; }
        let Self { selection, session, projection, .. } = self;
        let Some(title) = projection.title_to_publish() else { return; };
        let Some(session) = session.as_mut() else { return; };
        let session::Session { route, pages, verification, .. } = &mut **session;
        if verification.state() != crate::reader_verification::Verification::Verified { return; }
        let flags = &mut verification.control().flags;
        if !flags.title_due(quiet) { return; }
        let digest = *selection.digest();
        let lookup = TitleLookup { queue, stopped: core::cell::Cell::new(false) };
        let mut wrote = false;
        let attempt = home.with_reader_io(|scope| {
            let mut native = scope.io.port();
            let inspected = {
                let read_route = route.lend(&lookup, millis);
                let Ok(storage) = ChapterCacheStorage::lend(pages, &mut native, &read_route) else { return Some(false); };
                let mut pages = ReaderPages(storage);
                if pages.0.access().pinned_page().is_some() { return None; }
                let inspected = if pages.0.access().begin_cache_read(false, READ_ATTEMPTS) {
                    let inspected = ReaderSemanticMetadata::inspect_title_record(&mut pages, &digest, title);
                    if pages.0.access().finish_cache_read() { inspected } else { Err(Unreadable) }
                } else {
                    Err(Unreadable)
                };
                if lookup.cancelled() {
                    // A stopped lookup's result can't authorize a save, and close()
                    // could adopt a legacy record, so it only releases.
                    pages.0.access().release_for_admission();
                    flags.note_title_interrupted();
                    return None;
                }
                inspected
            };
            // Saving and close's legacy adoption both use an uncancellable route.
            let route = route.lend(&boot::NoCancel, millis);
            let Ok(pages) = ChapterCacheStorage::lend(pages, &mut native, &route) else { return Some(false); };
            let mut pages = ReaderPages(pages);
            let published = match inspected {
                Ok(true) => true,
                Ok(false) | Err(MissingOrInvalid) => {
                    wrote = true;
                    crate::reader_metadata::invalidate_home_cache(&mut scope.io.port())
                        && ReaderSemanticMetadata::save(&mut pages, &digest, 0, Some(&title[..]), None)
                }
                Err(Unreadable) => {
                    pages.0.access().release_for_admission();
                    return Some(false);
                }
            };
            pages.0.access().close();
            Some(published)
        }).unwrap_or(Some(false));
        if wrote { projection.clear_save_key(); }
        if let Some(published) = attempt { flags.note_title_attempt(published); }
    }
}
