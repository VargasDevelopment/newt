// SPDX-License-Identifier: MIT
//! Frozen exit, SleepSession preparation and deferred Home record publication.
use super::*;
use core::fmt::Write;
use crate::{app_image::{Application, Home}, home_startup::CardPort,
    reader_book::checkpoint::{CheckpointResult, Outcome},
    reader_pages::ReaderPages, reader_restore_policy::pending_recovery,
    retained_runtime::record::{self, Recovery, SleepRecord, Status}};
use newt_core::{app::Screen, durable::Backend, save_notice::SaveOutcome,
    sleep_intent::SleepResumeIntent};
use newt_native_io::UiIo;
use newt_native_storage::{chapter_cache::{ChapterCacheState, ChapterCacheStorage}, Authority, RouteState};

impl Runtime {
    /// Publish an operation's acknowledgement after its storage loan ends.
    /// Only verified progress can replace the saved page. A destination-only
    /// result leaves the page and its attempted sequence alone.
    #[inline(never)]
    pub(super) fn apply_checkpoint(&mut self, reading: bool, result: CheckpointResult) -> bool {
        if result.progress == Outcome::Verified {
            let saved = if self.memory.has_sample() {
                self.checkpoint.acknowledged_sample(self.unselected_book_id())
            } else {
                self.checkpoint.acknowledged_for(self.selection.digest())
            };
            if let Some(saved) = saved { self.saved = saved; }
        }
        if result.progress == Outcome::Unconfirmed || result.destination == Outcome::Unconfirmed {
            if let Some(session) = self.session.as_mut() { session.clear_verified(); }
        }
        self.saves.checkpoint_to(reading, result)
    }

    pub(crate) fn save_exit(&mut self, home: &mut Home<'_>, now: u32, trace: crate::reader_action::Trace<'_>) -> SaveOutcome {
        if self.has_progress() {
            trace.boundary(crate::reader_action::ActionStage::MarkClose as u8);
            let _exit = trace.scope(crate::reader_action::ActionStage::READER_EXIT);
            // The physical seam runs the existing checkpoint/lease/fold bodies
            // and records real IO/loan refusal in checkpoint and save notice.
            let _ = self.finish_exit_image(home, now, false, trace);
        }
        self.saves.set_fold_owed(self.statistics.fold_owed);
        // Firmware switch has no later Home paint to publish this capture.
        self.publish_exit_metadata(home, &boot::NoCancel);
        self.saves.exit_saved()
    }

    /// Called after the reader action's actual exit/save/fold and Sleeping
    /// paint, once Root armed the physical wake source. Do not checkpoint twice.
    pub(crate) fn prepare_sleep(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>,
        logical: &mut newt_core::frame::Frame, events: &mut crate::app_image::Events<'_, '_>, wake_requested: &dyn Fn() -> bool,
    ) -> crate::app_power::PreparedSleep {
        let shown = ui.info.storage();
        let has_progress = self.has_progress();
        let opened = self.opened();
        let pending = self.recovery.as_ref().filter(|pending| pending.progress().book != 0);
        let checkpoint_saved = has_progress && self.saves.checkpoint_saved();
        let book_open = ui.app.resume_screen == Screen::EpubReading
            && (opened || pending.is_some() || (checkpoint_saved && has_progress));
        ui.app.resume_screen = if book_open { Screen::EpubReading } else { Screen::Home };
        if !book_open { ui.app.selected = 0; }
        let (progress, settings, saved, recovery, pending_attempted) = if let Some(pending) = pending {
            let progress = if pending.reflow_fallback.is_some() { &self.saved } else { pending.progress() };
            (Some(progress), pending.settings(), self.saves.checkpoint_saved(),
                pending_recovery(pending.policy()), Some(pending.attempted_sequence()))
        } else {
            let anchored = self.keeps_saved_place()
                && (self.book().is_some_and(|book| book.owner.saved_place_is_inexact())
                    || self.reading().is_some_and(|reading| reading.tracker.snapshot(0).locator != self.saved.locator));
            let recovery = if book_open && anchored { Recovery::PendingAnchor }
                else { Recovery::Ordinary };
            (book_open.then_some(&self.saved), self.settings, checkpoint_saved, recovery, None)
        };
        let mut retained = record::make_record(&ui.app, progress, settings, saved, recovery,
            self.selection.active());
        if !saved && let Some(progress) = progress {
            let mut attempted = self.checkpoint.attempted_sequence_for(progress);
            if let Some(pending_attempted) = pending_attempted
                && pending_attempted.wrapping_sub(attempted) < 0x8000_0000
            {
                attempted = pending_attempted;
            }
            retained.stamp_attempted(attempted);
        }
        // Like selection.retain: an inactive source clears ONLY its old magic.
        let sd = if self.selection.active() {
            home.write_retained_sd_identity(self.selection.identity())
        } else {
            home.bus.board.with_retained(|mut words| words.clear_sd_resume_magic())
        };
        #[cfg(feature = "a4")]
        let sd_retained = sd.is_ok();
        if let Err(error) = sd { let _ = writeln!(home.bus.log, "Newt SD resume record error: {:?}", error); }

        if self.selection.active() || self.selection.selection_blocked() {
            let verified = self.selection.selection_verified(&mut || self.session.as_ref()
                .is_none_or(|session| session.verification.state()
                    == crate::reader_verification::Verification::Verified));
            let destination = if authorized_record(&retained, verified) {
                self.with_store(home, |_, store| checkpoint_destination(store, &retained))
                    .unwrap_or(SaveOutcome::Unconfirmed)
            } else { SaveOutcome::Unchanged };
            self.observe_destination(retained.resume_screen == Screen::EpubReading as u32, destination);
        }
        retained.recovery |= self.saves.retained();
        if self.selection.commit_pending() { retained.recovery |= SleepRecord::SELECTION_PENDING; }
        retained.checksum = retained.checksum();
        self.saves.set_fold_owed(self.statistics.fold_owed);
        let notice = self.saves.publish();
        ui.info = core::mem::take(&mut ui.info).with_storage_notice(
            notice.storage.map(|text| text.to_bytes()), notice.page_save_unconfirmed);
        // Frozen enterSleep: a warning the destination commit raised repaints
        // the sleep image while the reader is still open, before close.
        if shown != ui.info.storage() {
            let _ = self.paint_image(home, ui, logical, events, true);
        }
        let expected = if self.selection.active() { self.selection.book_id() } else { self.unselected_book_id() };
        let status = record::validate(&retained, expected, self.selection.active());
        #[cfg(feature = "dev-usb")]
        let request_us = home.bus.board.micros();
        let _ = writeln!(home.bus.log,
            "Newt sleep request: resume={}, record={}, progress-ready={}, storage-warning={}",
            retained.resume_screen, status.name(), u8::from(self.progress_ready),
            u8::from(ui.info.storage().is_some()));
        // Snapshot, retain and diagnostic precede actual reader/session/source
        // closure. Root owns the later record write, panel, rails and sleep.
        if let Err(error) = self.close_runtime(home) {
            let _ = writeln!(home.bus.log, "Newt reader close error: {:?}", error);
            crate::app_power::stop();
        }
        if !book_open && self.exit_metadata.is_some() {
            let budget = super::exit::SleepHousekeeping::new(wake_requested);
            self.publish_exit_metadata(home, &budget);
            self.clear_exit_metadata();
        }
        if !book_open {
            self.save_home_cache(home, wake_requested);
        }
        crate::app_power::PreparedSleep {
            record: retained,
            #[cfg(feature = "a4")]
            page_crc: match ui.displayed.reading_frame {
                crate::app_runtime::display::ReadingFrame::Sleep(crc) if opened && book_open && sd_retained => crc,
                _ => 0,
            },
            #[cfg(feature = "dev-usb")]
            request_us,
        }
    }

    pub(crate) fn cancel_sleep(&mut self, home: &mut Home<'_>, now: u32) {
        // Frozen cancel clears only the two magics. Warning/retry state stays
        // live; W1 wakes the app route before resuming this same tracker.
        if let Err(error) = home.consume_retained_boot() {
            let _ = writeln!(home.bus.log, "Newt sleep cancel record error: {:?}", error);
        }
        #[cfg(feature = "embedded-sample")]
        if let Some(memory) = self.memory.sample_mut() {
            let view = memory.view();
            let owner = newt_reader_ui::ReaderOwnerState::from_open(true, self.standalone_status, view.spines);
            if owner.opened() {
                let shown = owner.position_info(view.reader.info(), view.spines).shown;
                memory.with_tracker(|tracker| tracker.enter(now, shown));
                if !self.saves.unconfirmed() { self.recovery = None; }
            }
        }
        if let Some(memory) = self.memory.external_mut() {
            memory.lend(|memory| {
                let book = &mut *memory.runtime;
                book.owner.resume(&book.reader, now);
                if book.owner.state.opened() && !self.saves.unconfirmed() { self.recovery = None; }
            });
        }
    }

    /// The Home exit can outlive the reader backing that saved the page.
    #[inline(never)]
    pub(super) fn finish_saved_home_image(&mut self, home: &mut Home<'_>, home_exit_owed: bool) {
        if !home_exit_owed || !self.saves.checkpoint_saved() || self.saves.page_unconfirmed() {
            return;
        }
        if self.selection.active() || self.selection.selection_blocked() {
            let destination = self.with_store(home, |_, store|
                ReaderCheckpoint::save_destination(store, SleepResumeIntent::default()))
                .unwrap_or(SaveOutcome::Unconfirmed);
            self.observe_destination(false, destination);
        } else {
            self.recovery = None;
        }
    }

    fn observe_destination(&mut self, reading: bool, destination: SaveOutcome) {
        let result = CheckpointResult { progress: Outcome::Unchanged, destination };
        self.checkpoint.observe(result);
        self.apply_checkpoint(reading, result);
        if destination == SaveOutcome::Verified && self.saves.checkpoint_saved()
            && !self.saves.unconfirmed() { self.recovery = None; }
    }

    /// Publish any pending optional Home metadata (`pe-*.ntpe` first, then
    /// `ci-*.ntci`). Discards stale captures whose book or saved locator moved.
    /// Retains unwritten fields only when `cancel` trips; a non-cancelled
    /// storage refusal drops that step so Home does not spin.
    #[inline(never)]
    pub(crate) fn publish_exit_metadata(&mut self, home: &mut Home<'_>, cancel: &dyn Authority) {
        let Some(mut capture) = self.exit_metadata.take() else { return; };
        if !capture.matches_saved(self.selection.active(), self.selection.digest(), self.saved.locator,
            self.saved.sequence) || capture.mount != home.bus.board.sd_mount_generation()
        {
            self.exit_metadata_idle_timeouts = 0;
            return;
        }
        let stop = || cancel.cancelled();
        // Preserve pending capture while a prior SD sync-failure barrier is
        // owed (e.g. Back's destination sync failed); a normal durable commit
        // such as Power's destination save clears it before the sleep flush.
        if home.facts.barrier_owed() || stop() {
            self.exit_metadata = Some(capture);
            return;
        }
        let Some(filename) = newt_core::library_name::name_bytes(&self.selection.identity().filename)
            .and_then(|name| core::str::from_utf8(name).ok()) else {
            self.exit_metadata_idle_timeouts = 0;
            return;
        };
        let ready = self.cache_ready() && self.saves.checkpoint_saved();
        let meta_owed = capture.estimated || capture.identified;
        let before = (capture.projected, capture.estimated, capture.identified);
        let keep = home.with_storage_io(|home, io| {
            // A failed open can leave the card's three open files taken.
            if let Some(session) = self.session.as_mut()
                && session.release_pages(&mut home.card.port(io), &boot::NoCancel, millis).is_err()
            {
                return stop();
            }
            if stop() { return true; }
            // Retrying a slow Meta step must not write another Home sector.
            if !capture.projected {
                if !self.projection.prepare_exit_cache(ready, &mut io.port(), filename, &capture, &stop, meta_owed) {
                    return stop();
                }
                capture.projected = true;
            }
            if !meta_owed { return false; }
            with_ownerless_pages(io, filename, cancel, |pages| {
                capture.publish_steps(
                    &mut pages.0.access(),
                    &stop,
                    |pages, digest, estimate, stop| {
                        let saved = crate::reader_metadata::estimate::save(pages, digest, estimate, stop);
                        pages.close();
                        saved
                    },
                    |pages, capture, stop| {
                        crate::reader_metadata::save_checkpoint(pages, &capture.digest, capture.locator,
                            capture.section_at(capture.locator), &capture.peers,
                            |at| capture.section_at(at), stop)
                    },
                )
            }).unwrap_or_else(&stop)
        }).unwrap_or_else(|_| stop());
        if !keep || (capture.projected, capture.estimated, capture.identified) != before {
            self.exit_metadata_idle_timeouts = 0;
        }
        if keep {
            self.exit_metadata = Some(capture);
        }
    }
}

fn authorized_record(record: &SleepRecord, selection_verified: bool) -> bool {
    if record.resume_screen != Screen::EpubReading as u32 { return true; }
    record.checkpoint_saved != 0 && selection_verified && record.rejected_sleep == 0
        && record::validate(record, record::join_words(record.book_low, record.book_high), true) == Status::Valid
}
fn checkpoint_destination<B: Backend>(store: &mut B, record: &SleepRecord) -> SaveOutcome {
    let intent = if record.resume_screen == Screen::EpubReading as u32 {
        let progress = record.progress();
        SleepResumeIntent::reading(&progress, record.reader_settings,
            record.recovery_kind() == Some(Recovery::PendingAnchor))
    } else { SleepResumeIntent::default() };
    ReaderCheckpoint::save_destination(store, intent)
}

pub(super) fn with_ownerless_pages<R>(io: &UiIo, filename: &str, cancel: &dyn Authority,
    work: impl FnOnce(&mut ReaderPages<'_, newt_native_io::OsNative<'_>>) -> R,
) -> Option<R> {
    let mut work = Some(work);
    let mut result = None;
    ownerless_pages(io, filename, cancel, &mut |pages| result = work.take().map(|work| work(pages)));
    result
}

// One copy of the route and loan for every caller (#317 flash budget).
#[inline(never)]
fn ownerless_pages(io: &UiIo, filename: &str, cancel: &dyn Authority,
    work: &mut dyn FnMut(&mut ReaderPages<'_, newt_native_io::OsNative<'_>>),
) {
    let mut key = [0; 64];
    let mut hash = crate::reader_hash::PackageHasher::from_live_sdk();
    let Some(key) = crate::reader_book::route_key(filename, &mut hash, &mut key) else { return; };
    let route_state = RouteState::new(crate::reader_book::CACHE_ROOT, key);
    with_cache_route(io, &route_state, cancel, work);
}

#[inline(never)]
pub(super) fn with_cache_route(io: &UiIo, route_state: &RouteState, cancel: &dyn Authority,
    work: &mut dyn FnMut(&mut ReaderPages<'_, newt_native_io::OsNative<'_>>),
) {
    // The port checks `cancel` before each card call it makes. After it fires,
    // the port runs only its cleanup and a cancelled replacement's restore
    // (native-storage's CONTRACT.md). Calls made outside the port, such as
    // `Route::remove_record`, are not bounded the same way.
    let route = route_state.lend(cancel, millis);
    if !route.allowed() { return; }
    let mut state = ChapterCacheState::new();
    let mut native = io.port();
    if let Ok(storage) = ChapterCacheStorage::lend(&mut state, &mut native, &route) {
        work(&mut ReaderPages(storage));
    }
    // The actual outer destructor boundary, also attempted after a failed loan.
    // Identity closes before freeing scratch; scratch refusal owes only this.
    let _ = state.close(&mut native, &route);
}
