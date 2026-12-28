// SPDX-License-Identifier: MIT
//! App work dispatch over the one persistent selected source and reader.
use super::*;
use crate::{app_image::{Application, Events, Home}, reader_book::{self, BookExit, BookStep},
    rest_app::Work};
use newt_core::{app::Screen, frame::Frame, selection_authority::flag,
    save_notice::{ReaderIssue, ResumeIssue}};
use newt_input_policy::native::UiQueue;
use newt_native_storage::Authority;
use newt_reader_ui::{PageNoticeAction, ReaderPanel};

type IdleSnapshot = (Option<newt_reader_ui::ReaderUiState>, Option<&'static [u8]>, bool, bool, u16);

struct ExitMetadataIdle<'a, 'queue> {
    queue: &'a UiQueue<'queue>,
    started: u32,
}
impl ExitMetadataIdle<'_, '_> {
    fn input_pending(&self) -> bool {
        if self.queue.pending() { return true; }
        #[cfg(feature = "dev-usb")]
        if newt_c3_board::dev_usb::available() > 0 { return true; }
        false
    }
}
impl Authority for ExitMetadataIdle<'_, '_> {
    fn cancelled(&self) -> bool {
        // A slow card call can finish, but it must not start a chain of slow
        // calls that can still be running when the next press arrives.
        millis().wrapping_sub(self.started) >= 100 || self.input_pending()
    }
}

/// A replacement must not consume the original pending checkpoint.
const RECOVERY_PENDING: &[u8] = b"Position kept. Use Read on Home to resume.";
const CANDIDATE_UNREADABLE: &[u8] = b"This book could not be read.";

impl Runtime {
    pub(super) fn work_image(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>,
        work: Work, logical: &mut Frame, events: &mut Events<'_, '_>,
    ) -> bool {
        if matches!(work, Work::OpenSelection(_) | Work::OpenSample) && self.recovery.is_some() {
            ui.library.message = Some(RECOVERY_PENDING);
            return true;
        }
        match work {
            Work::None => false,
            Work::BookDetails => self.details(home, ui, logical, events),
            Work::BookStats => self.book_stats(home, ui, logical, events),
            Work::DeleteBook => self.delete_book(home, ui, logical, events),
            Work::EnterLibrary => {
                // Frozen openLibrary: browse, scan, then note the card.
                if self.close_runtime(home).is_err() { crate::app_power::stop(); }
                if ui.scan_library(home, self, logical, events.control, events.action).is_err() { crate::app_power::stop(); }
                self.note_books_image(home, ui, events.action);
                if self.recovery.is_some() { ui.library.message = Some(RECOVERY_PENDING); }
                true
            }
            Work::OpenSelection(index) => {
                let Events { queue, control, task, action: trace } = events;
                let result = control.with_book_open(millis(), |control, _owned| {
                    let mut events = Events { queue, control, action: *trace, task: task.reborrow() };
                    self.open_candidate_image(home, ui, logical, &mut events, index)
                });
                if let Err(reason) = result { ui.library.message = Some(reason); }
                // Publish either the reader page or the restored Books shelf with its notice.
                true
            }
            Work::OpenReader => self.open_selected_image(home, ui, logical, events, false, OpenOrigin::Reader),
            Work::ReaderAction(action) => self.reader_action_image(home, ui, logical, events, action),
            Work::PrepareSleep => {
                // W1 quiesces input and paints the live scene before the
                // required finish_sleep callback performs exit effects.
                true
            }
            Work::OpenSample => {
                if self.close_runtime(home).is_err() { crate::app_power::stop(); }
                self.clear_exit_metadata();
                self.index_trim_owed = false;
                self.selection.reset(&mut || {}, &mut || self.projection.clear_title());
                *self.selection.flags_mut() |= flag::SAMPLE_CHOSEN;
                ui.catalog = None;
                ui.app.screen = Screen::EpubReading;
                self.open_selected_image(home, ui, logical, events, false, OpenOrigin::Reader)
            }
            Work::QuickStartHome | Work::QuickStartSettings | Work::QuickStartOpeningUnconfirmed => false,
            Work::EnterApps => ui.enter_apps(home),
            Work::InstallApp => ui.install_app(home),
        }
    }

    pub(super) fn observe_operation(&mut self, exit: &BookExit) {
        self.saves.set_reader_preference_unavailable(exit.preferences_unavailable);
        self.saves.set_fold_owed(exit.statistics.lifecycle.fold_owed);
    }

    /// Keep book-switch rollback locals out of the shared work dispatch frame.
    #[inline(never)]
    fn open_candidate_image(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>,
        logical: &mut Frame, events: &mut Events<'_, '_>, index: usize,
    ) -> Result<(), &'static [u8]> {
        #[cfg(all(feature = "dev-usb", not(feature = "a4")))]
        let heap = crate::reader_heap::Stage::start("books");
        let _action = events.action.scope(crate::reader_action::ActionStage::SourceSelect);
        if self.selection.flags() & flag::TITLE_DEFERRED != 0 { return Err(CANDIDATE_UNREADABLE); }
        let mut name = [0; newt_core::library_name::FILENAME_BYTES];
        let found = home.with_storage_io(|_, io| {
            let Some(catalog) = ui.catalog.as_mut() else { return false; };
            let mut files = newt_native_io::LibraryFiles::new(io);
            let Some(filename) = catalog.filename(&mut files, index) else { return false; };
            if filename.len() >= name.len() { return false; }
            name[..filename.len()].copy_from_slice(filename);
            true
        }).unwrap_or(false);
        if !found { return Err(CANDIDATE_UNREADABLE); }
        let filename = CStr::from_bytes_until_nul(&name).map_err(|_| CANDIDATE_UNREADABLE)?;
        // Frozen openSdSelection: a damaged wake destination refuses the
        // switch before anything closes.
        let authority = self.with_store(home, |_, store|
            newt_core::sleep_intent::SleepResumeStore::new(store).load()).unwrap_or(Load::Failed);
        let ready = matches!(authority, Load::Loaded(_) | Load::Empty);
        self.saves.set_resume(if ready { ResumeIssue::None } else { ResumeIssue::Unavailable });
        self.publish_notice_image(ui);
        if !ready {
            return Err(ResumeIssue::Unavailable.text().map_or(CANDIDATE_UNREADABLE, CStr::to_bytes));
        }
        // The frozen openBook transaction protects the accepted selection and
        // its Home projection until a real replacement reader publishes a page.
        let previous_identity = *self.selection.identity();
        let previous_flags = self.selection.flags();
        let previous_saved = self.saved;
        let previous_checkpoint = self.checkpoint;
        let previous_home = self.projection.take();
        let previous_notice = self.saves;
        let previous_ready = self.progress_ready;
        let previous_settings = self.settings;
        let previous_ui = self.reader_ui;
        let previous_trim = self.index_trim_owed;
        let previous_recovery = self.recovery;
        // Only this attempt's reader issue may name why it failed.
        self.saves.set_reader(ReaderIssue::None);
        *self.selection.flags_mut() |= flag::TITLE_DEFERRED;
        if self.close_runtime(home).is_err() { crate::app_power::stop(); }
        self.selection.begin_selection();
        let work = if self.receipt_present_image(home, filename) { newt_reader_ui::SlowWork::Opening }
            else { newt_reader_ui::SlowWork::FirstOpen };
        self.acknowledge_and_restart_image(home, ui, logical, work, events.control, events.action);
        #[cfg(all(feature = "dev-usb", not(feature = "a4")))]
        drop(heap);
        super::profile::with_profile(|profile| {
            let selected = self.prepare_image(home, ui, logical, events,
                    #[cfg(not(feature = "hub"))] filename,
                    #[cfg(not(feature = "hub"))] None,
                    #[cfg(feature = "hub")] Some(filename),
                    profile,
                OpenOrigin::Reader).is_ok_and(|digest| {
                self.selection.publish_candidate(filename, digest, &mut || {}, &mut || {})
            });
            if selected { ui.catalog = None; self.index_trim_owed = false; }
            #[cfg(all(feature = "dev-usb", not(feature = "a4")))]
            let progress = selected.then(|| crate::reader_heap::Stage::start("books_progress"));
            let loaded = selected && self.with_store(home, |this, store| {
                let loaded = this.load_progress(store, events.action, None);
                matches!(loaded, Load::Loaded(()) | Load::Empty)
            }).unwrap_or(false);
            #[cfg(all(feature = "dev-usb", not(feature = "a4")))]
            drop(progress);
            self.recovery = None;
            self.reader_ui.panel = ReaderPanel::Page;
            self.reader_ui.selected = 0;
            let prepared = selected.then(|| *self.selection.digest());
            let opened = loaded && self.open_selected_profile(home, ui, logical, events, profile, prepared, false,
                OpenOrigin::Reader)
                && self.book().is_some_and(|book| book.owner.state.opened());
            if !opened {
                // Frozen openBook's message, taken before the rollback restores
                // the previous notice; a cancel or timeout names itself.
                let reason: &'static [u8] = if events.control.cancelled() {
                    if events.control.timed_out() { b"Opening timed out. Position kept." }
                    else { b"Opening canceled." }
                } else if !selected { CANDIDATE_UNREADABLE }
                else if !loaded { b"Saved position needs attention. It is kept." }
                else { ReaderIssue::text_raw(self.saves.reader())
                    .map_or(b"This book could not be opened.", CStr::to_bytes) };
                if self.close_runtime(home).is_err() { crate::app_power::stop(); }
                self.index_trim_owed = false;
                self.selection.reset(&mut || {}, &mut || {});
                // select released the catalog before reader admission. A
                // rejected transaction restores browsing through its real scan.
                if ui.scan_library(home, self, logical, events.control, events.action).is_err() { crate::app_power::stop(); }
                if previous_flags & flag::ACTIVE != 0 {
                    self.selection.restore_identity(&previous_identity, &mut || {}, &mut || {});
                }
                let rollback = flag::ACTIVE | flag::SAVED_PRESENT | flag::UNAVAILABLE
                    | flag::SAVE_FAILED | flag::UNCONFIRMED | flag::COMMIT_OWED
                    | flag::ACCEPTED_OPEN_OWED | flag::CHANGED_OPEN;
                *self.selection.flags_mut() = (self.selection.flags() & !(rollback | flag::TITLE_DEFERRED))
                    | (previous_flags & rollback);
                self.saved = previous_saved;
                self.checkpoint = previous_checkpoint;
                self.projection.restore(previous_home);
                self.saves = previous_notice;
                self.publish_notice_image(ui);
                self.progress_ready = previous_ready;
                self.settings = previous_settings;
                self.recovery = previous_recovery;
                self.reader_ui = previous_ui;
                self.index_trim_owed = previous_trim;
                if let Some(memory) = self.memory.external_mut() {
                    memory.lend(|memory| {
                        let book = &mut *memory.runtime;
                        book.owner.settings_committed(&mut book.reader, previous_settings);
                    });
                }
                return Err(reason);
            }
            #[cfg(all(feature = "dev-usb", not(feature = "a4")))]
            let _heap = crate::reader_heap::Stage::start("commit");
            *self.selection.flags_mut() &= !flag::TITLE_DEFERRED;
            *self.selection.flags_mut() |= flag::COMMIT_OWED | flag::ACCEPTED_OPEN_OWED;
            self.update_home_image(home, events.action);
            self.publish_title_image(home, events.queue, false);
            if self.session.as_ref().is_some_and(|session| session.verification.state()
                == crate::reader_verification::Verification::Pending) {
                *self.selection.flags_mut() |= flag::UNCONFIRMED;
            }
            let committed = self.commit_verified_image(home, events.action);
            if committed {
                match self.operate_image(home, ui, logical, events, None, Some(BookStep::Save), false, None, None) {
                    Ok(exit) => self.observe_operation(&exit),
                    Err(error) => self.open_failed(error),
                }
            }
            self.selection.publish_selection_notice(&mut self.saves);
            ui.catalog = None;
            ui.app.screen = Screen::EpubReading;
            // Action parsing may borrow the published logical frame; its next
            // use is a full composition in paint_image.
            let _ = logical;
            Ok(())
        })
    }

    #[inline(never)]
    pub(super) fn save_restoration_ack(&mut self, home: &mut Home<'_>, key: Option<[u8; 32]>) {
        if let Some(key) = key {
            let _ = self.with_store(home, |_, store| reader_book::restoration_ack::remember(store, &key));
        }
    }

    // The restoration key is only needed when a notice expires.
    #[cfg_attr(feature = "hub", inline(never))]
    #[cfg_attr(not(feature = "hub"), inline(always))]
    fn idle_page_notice(&mut self, home: &mut Home<'_>, now: u32) -> Option<bool> {
        match self.reader_ui.page_notice_action(now) {
            PageNoticeAction::Repaint(acknowledgement) => {
                self.save_restoration_ack(home, acknowledgement);
                Some(true)
            }
            PageNoticeAction::Waiting => Some(false),
            PageNoticeAction::Inactive => None,
        }
    }

    // Keep the book view and second UI snapshot off the idle operation's stack.
    #[cfg_attr(feature = "hub", inline(never))]
    #[cfg_attr(not(feature = "hub"), inline(always))]
    fn idle_snapshot(&self, ui: &Application<'_>) -> IdleSnapshot {
        (self.book().map(|book| book.ui), ui.info.storage(), ui.info.page_save_unconfirmed(),
            ui.info.battery_known, ui.info.battery_percent)
    }

    #[cfg_attr(feature = "hub", inline(never))]
    #[cfg_attr(not(feature = "hub"), inline(always))]
    fn idle_changed(&self, ui: &Application<'_>, before: &IdleSnapshot) -> bool {
        *before != self.idle_snapshot(ui)
    }

    pub(super) fn idle_image(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>,
        logical: &mut Frame, events: &mut Events<'_, '_>,
        delay: &mut u32,
    ) -> bool {
        if ui.visit.in_details() { return false; }
        // Leave idle writes (metadata, seeding, import and streaks) for Home.
        if ui.app.screen == Screen::Stats {
            let crate::rest_app::VisitState::History(visit) = &mut ui.visit else { return false; };
            if visit.counting() {
                return home.lookup_books(visit, ui.home_refresh, logical, events.queue);
            }
            return home.count_history(ui.home_refresh, events.queue);
        }
        if self.exit_metadata.is_some()
            && self.exit_metadata_idle_timeouts < 2
            && !home.facts.barrier_owed()
        {
            let idle = ExitMetadataIdle { queue: events.queue, started: millis() };
            let before = self.exit_metadata_bits();
            self.publish_exit_metadata(home, &idle);
            // Allow one transient 100 ms idle stall to retry on Home; if two
            // consecutive slices expire with no input and no completed step,
            // pause Home idle retries and let prepare_sleep flush under the
            // sleep exit budget.
            if self.exit_metadata_bits() == before && !idle.input_pending() {
                self.exit_metadata_idle_timeouts = self.exit_metadata_idle_timeouts.saturating_add(1);
            }
        }
        if ui.app.screen != Screen::EpubReading {
            #[cfg(feature = "hub")]
            self.hub.clear_return_offer_fast();
            if ui.app.screen == Screen::Home {
                self.retry_home_title_image(home, events.queue);
                if events.queue.pending() { return false; }
            }
            if self.service_home_reading_stats_image(home, ui, events) { return false; }
            return self.service_covers_image(home, ui, logical, events);
        }
        if ui.app.screen == Screen::EpubReading && !events.queue.pending()
            && {
                #[cfg(feature = "dev-usb")]
                { home.bus.log.available() == 0 }
                #[cfg(not(feature = "dev-usb"))]
                { true }
            }
            && self.reopen_owed() {
            events.action.begin();
            events.action.boundary(crate::reader_action::ActionStage::MarkOpen as u8);
            return self.open_selected_image(home, ui, logical, events, false, OpenOrigin::Background);
        }
        if ui.app.screen != Screen::EpubReading || !self.opened() {
            #[cfg(feature = "hub")]
            self.hub.clear_return_offer_fast();
            return false;
        }
        let now = millis();
        #[cfg(feature = "hub")]
        if !events.queue.pending() && {
            #[cfg(feature = "dev-usb")]
            { home.bus.log.available() == 0 && ui.bridge.background_work_ready() }
            #[cfg(not(feature = "dev-usb"))]
            { true }
        } {
            if self.hub_dismiss_notice(now) {
                return true;
            }
            if let Some(repaint) = self.hub_return_idle_image(home, ui, logical, events, delay) {
                return repaint;
            }
        }
        if events.queue.pending() { return false; }
        #[cfg(feature = "dev-usb")]
        if home.bus.log.available() > 0 || !ui.bridge.background_work_ready() { return false; }
        // Give the notice its full display interval before starting slow idle work.
        if let Some(repaint) = self.idle_page_notice(home, now) { return repaint; }
        if !self.idle.reading_ready(ui.app.screen, ui.displayed.generation, now) { return false; }
        #[cfg(feature = "hub")]
        if let Some(repaint) = self.hub_idle_image(home, ui, logical, events) { return repaint; }
        let checkpoint_at = self.last_progress.get();
        let due = now.wrapping_sub(checkpoint_at) >= self.checkpoint_interval(now);
        #[cfg(feature = "embedded-sample")]
        if self.memory.has_sample() {
            if !due { return false; }
            let before = (ui.info.storage(), ui.info.page_save_unconfirmed());
            self.save_sample_image(home, now);
            self.publish_notice_image(ui);
            return before != (ui.info.storage(), ui.info.page_save_unconfirmed());
        }
        if self.session.as_ref().is_some_and(|session| session.verification.state()
            == crate::reader_verification::Verification::Pending) {
            return self.verify_idle_image(home, ui, logical, events, delay, due);
        }
        let mut admitted = false;
        if due {
            let mut deferred = false;
            let pending = || events.queue.pending() || {
                #[cfg(feature = "dev-usb")]
                { !ui.bridge.background_work_ready() }
                #[cfg(not(feature = "dev-usb"))]
                { false }
            };
            if !self.commit_verified_admitted_image(home, events.action, Some(&pending), &mut deferred, &mut admitted) {
                // Failed preparation gets the normal retry period; input did
                // not attempt storage and leaves that deadline unchanged.
                if deferred { return false; }
                let at = millis();
                let before = (ui.info.storage(), ui.info.page_save_unconfirmed());
                self.refuse_checkpoint_image(at, self.selection.flags() & flag::ACCEPTED_OPEN_OWED != 0);
                self.last_progress.set(at);
                self.rearm_title_image();
                self.publish_notice_image(ui);
                return before != (ui.info.storage(), ui.info.page_save_unconfirmed());
            }
        }
        if due && self.keeps_saved_place() {
            // The producer uses this deadline even when the save was skipped.
            self.last_progress.set(now);
        }
        if !due && self.service_metadata_image(home, ui, events) { return false; }
        let before = self.idle_snapshot(ui);
        match self.operate_image(home, ui, logical, events, None,
            Some(BookStep::Idle { checkpoint: due, admitted }), false, None, None) {
            Ok(exit) => {
                if let Some(at) = exit.idle_quiet_from { self.idle.note_input(at); }
                self.observe_operation(&exit);
                self.publish_notice_image(ui);
                self.update_home_image(home, events.action);
                if due && self.last_progress.get() != checkpoint_at {
                    self.rearm_title_image();
                } else if !events.queue.pending() {
                    self.publish_title_image(home, events.queue, true);
                }
                exit.intent == Some(newt_reader_ui::ReaderUiIntent::Repaint) || self.idle_changed(ui, &before)
            }
            Err(error) => { self.open_failed(error); self.publish_notice_image(ui); true }
        }
    }

    /// Frozen noteBooks, after each Books scan. A card the scan could not list
    /// and the probe finds gone gets the no-card page, whose Open reads the
    /// sample, and Home calls it missing. A card back, with no recovery
    /// pending, restores its selection and Home reloads (loadReaderProgress).
    pub(super) fn note_books_image(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>,
        trace: crate::reader_action::Trace<'_>,
    ) {
        use newt_core::selection_authority::CardObservation;
        use newt_native_storage::Native;
        let listed = ui.catalog.as_ref().is_some_and(|catalog|
            catalog.status() == newt_library_current::LibraryStatus::Ok);
        // scan_library's own failed mount already reads as no card (present()).
        let unmounted = ui.library.no_card;
        let generation = &mut self.cover_generation;
        let mut card = CardObservation {
            reading_state_unavailable: &mut |_| false,
            card_absent: &mut |_| unmounted || home.bus.board.with_optional_sd_io(|_, io| matches!(
                io.port().stat("/newt-sd/Newt/Books", false), Err(newt_native_storage::Error::Unavailable))),
            count_denied_if_session: &mut |_| {},
            home_cover_changed: &mut |_| *generation = generation.wrapping_add(1),
        };
        ui.library.no_card = !listed && self.selection.card_absent(&mut (), &mut card);
        if ui.library.no_card {
            if let Some(session) = self.session.as_mut() { session.clear_verified(); }
            self.legacy_sweep.reset();
            self.clear_exit_metadata();
            *self.selection.flags_mut() |= flag::CARD_MISSING;
            if self.selection.active() { *self.selection.flags_mut() |= flag::UNCONFIRMED; }
            return;
        }
        if self.selection.flags() & flag::CARD_MISSING == 0 || self.recovery.is_some()
            || !self.resume_card_image(home) { return; }
        self.clear_exit_metadata();
        if self.selection.active() || self.selection.selection_blocked() {
            let loaded = self.with_store(home, |this, store| this.load_progress(store, trace, None))
                .unwrap_or(Load::Failed);
            self.saves.set_progress_unavailable(!self.progress_ready);
            self.projection.defer(self.selection.book_id(), self.saved.locator, loaded == Load::Loaded(()));
            self.resolve_home(home);
        } else {
            #[cfg(feature = "embedded-sample")]
            self.load_sample_home(home);
        }
    }
}
