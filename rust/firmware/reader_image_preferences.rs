// SPDX-License-Identifier: MIT
//! Reading settings save and reflow after releasing the reader loan.
use super::*;
use crate::{app_image::{Application, Events, Home}, reader_book::{self, BookStep, PendingRecovery}};
use newt_core::{frame::Frame, zip_container::Status};
use newt_reader_ui::{ReaderPanel, ReaderUiNotice, SlowWork};

impl Runtime {
    /// Keep reflow settings locals out of ordinary reader actions.
    #[inline(never)]
    pub(super) fn save_reader_settings_image(&mut self, home: &mut Home<'_>,
        ui: &mut Application<'_>, logical: &mut Frame, events: &mut Events<'_, '_>, at: u32,
    ) {
        self.acknowledge_and_restart_image(home, ui, logical, SlowWork::Applying, events.control, events.action);
        if self.recovery.is_some() && !self.opened() {
            self.open_selected_image(home, ui, logical, events, false, OpenOrigin::Background);
            if self.opened() && self.saves.unconfirmed() {
                self.checkpoint_settings_image(home, ui, logical, events, BookStep::Save);
            }
            if self.recovery.is_some() || !self.opened() {
                self.reader_ui.notice = ReaderUiNotice::SaveFailed;
                return;
            }
            #[cfg(feature = "embedded-sample")]
            if let Some(memory) = self.memory.sample_mut() {
                memory.with_tracker(|tracker| tracker.pause(at));
            }
            self.pause_external_reader(at);
        }
        let draft = self.reader_ui.draft;
        let confirmed = home.preferences.save(&mut home.nvs, draft).confirmed();
        self.saves.set_reader_preference_unavailable(!confirmed);
        let applied = home.preferences.settings();
        if !confirmed && applied == self.settings {
            self.reader_ui.notice = ReaderUiNotice::SaveFailed;
            return;
        }
        let session_checkpoint = self.has_progress();
        if session_checkpoint {
            let saved = !self.keeps_saved_place()
                && self.checkpoint_reflow_image(home, ui, logical, events, applied, at);
            self.arm_reader_reopen(applied, at, saved, true);
        }
        // setSettings closes the reader and its session before another
        // allocation can start. The selected physical FD remains selected.
        if self.close_for_reflow_image(home).is_err() { crate::app_power::stop(); }
        self.settings = applied;
        if confirmed {
            self.reader_ui.panel = ReaderPanel::Page;
            self.reader_ui.selected = 0;
        }
        self.open_selected_image(home, ui, logical, events, session_checkpoint, OpenOrigin::Background);
        if self.reader_ui.notice == ReaderUiNotice::BookChanged {
            self.reader_ui.panel = ReaderPanel::Page;
            self.reader_ui.selected = 0;
        } else if !confirmed {
            self.reader_ui.draft = draft;
            self.reader_ui.notice = ReaderUiNotice::PartialSave;
        }
    }

    pub(super) fn pause_external_reader(&mut self, at: u32) {
        if let Some(memory) = self.memory.external_mut() {
            memory.owner_mut().pause(at);
        }
    }

    #[inline(never)]
    pub(super) fn arm_reader_reopen(&mut self, proposed: newt_reader_ui::ViewSettings,
        at: u32, saved: bool, reflow: bool,
    ) {
        let fallback = self.book().and_then(|book| book.owner.saved_place_fallback);
        // Reflow keeps the displayed anchor in RAM while sleep can link the SD place.
        self.saves.set_checkpoint_saved(saved || self.keeps_saved_place()
            && (self.selection.saved_progress_present() || !self.selection.active()));
        // Keep the live candidate for an interrupted reopen or unconfirmed save.
        if let Some(reading) = self.reading() {
            let mut candidate = *reading.tracker.snapshot(at);
            if reflow { candidate.locator = self.reflow_anchor_for(candidate.book, candidate.locator); }
            let fallback = if fallback == Some(newt_reader_ui::SavedPlaceFallback::Approximate) {
                // Repagination can split the previously proved interval.
                candidate = self.saved;
                None
            } else {
                if fallback.is_some() {
                    candidate.counting_model = newt_core::progress::COUNTING_MODEL;
                }
                fallback
            };
            let attempted = self.checkpoint.attempted_sequence_for(&candidate);
            let mut pending = PendingRecovery::for_reflow(candidate, self.saved, proposed, saved, attempted);
            pending.reflow_fallback = fallback;
            self.recovery = Some(pending);
        }
    }

    pub(super) fn reopen_reader_image(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>,
        logical: &mut Frame, events: &mut Events<'_, '_>, session_checkpoint: bool,
    ) -> bool {
        self.reader_ui.panel = ReaderPanel::Page;
        self.reader_ui.selected = 0;
        self.reader_ui.notice = ReaderUiNotice::None;
        self.open_selected_image(home, ui, logical, events, session_checkpoint, OpenOrigin::Background)
    }

    fn checkpoint_reflow_image(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>,
        logical: &mut Frame, events: &mut Events<'_, '_>, proposed: newt_reader_ui::ViewSettings, at: u32,
    ) -> bool {
        #[cfg(feature = "embedded-sample")]
        if self.memory.has_sample() {
            let anchor = self.reading().map(|reading| {
                let snapshot = reading.tracker.snapshot(at);
                (snapshot.book, snapshot.locator)
            }).map(|(book, locator)| self.reflow_anchor_for(book, locator));
            return self.save_sample_at(home, millis(), anchor);
        }
        if !self.prepare_settings_checkpoint_image(home, ui, logical, events) {
            return false;
        }
        let Some((book, locator)) = self.reading().map(|reading| {
            let snapshot = reading.tracker.snapshot(at);
            (snapshot.book, snapshot.locator)
        }) else {
            return false;
        };
        let anchor = self.reflow_anchor_for(book, locator);
        self.run_settings_checkpoint_image(home, ui, logical, events,
            BookStep::ReflowCheckpoint { anchor, settings: proposed })
            && self.checkpoint.result().progress == reader_book::checkpoint::Outcome::Verified
    }

    fn checkpoint_settings_image(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>,
        logical: &mut Frame, events: &mut Events<'_, '_>, step: BookStep,
    ) -> bool {
        #[cfg(feature = "embedded-sample")]
        if self.memory.has_sample() { return self.save_sample_image(home, millis()); }
        if !self.prepare_settings_checkpoint_image(home, ui, logical, events) {
            return false;
        }
        self.run_settings_checkpoint_image(home, ui, logical, events, step)
            && self.checkpoint.result().progress == reader_book::checkpoint::Outcome::Verified
            && self.checkpoint.result().destination != reader_book::checkpoint::Outcome::Unconfirmed
    }

    fn prepare_settings_checkpoint_image(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>,
        logical: &mut Frame, events: &mut Events<'_, '_>,
    ) -> bool {
        // saveReaderProgress finishes actual deferred verification before
        // lending Pages/State. A failed barrier cannot acknowledge a checkpoint.
        if !self.finish_verification_image(home, ui, logical, events, false) {
            self.refuse_checkpoint_image(millis(), false);
            return false;
        }
        true
    }

    fn run_settings_checkpoint_image(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>,
        logical: &mut Frame, events: &mut Events<'_, '_>, step: BookStep,
    ) -> bool {
        match self.operate_image(home, ui, logical, events, None, Some(step), false, None, None) {
            Ok(exit) => { self.observe_operation(&exit); true }
            Err(error) => { self.open_failed(error); false }
        }
    }

    // Drop teardown scratch before borrowing the opened book.
    #[inline(never)]
    fn close_for_reflow_image(&mut self, home: &mut Home<'_>) -> Result<(), newt_c3_board::Error> {
        use crate::home_startup::CardPort;
        if let Some(memory) = self.memory.external_mut() {
            memory.lend(|loan| {
                let book = &mut *loan.runtime;
                book.owner.close(&mut book.reader);
            });
        }
        self.memory = ReaderBacking::Closed;
        self.standalone_status = Status::NotFound;
        self.restore_failure = newt_reader_ui::RestoreFailure::None;
        if let Some(session) = self.session.as_mut() {
            home.with_storage_io(|home, io| {
                let mut native = home.card.port(io);
                if matches!(session.close(&mut native, &boot::NoCancel, millis), Ok(true)) {
                    Ok(())
                } else { Err(newt_c3_board::Error::Io) }
            })?
        } else { Ok(()) }
    }
}
