// SPDX-License-Identifier: MIT
//! The Hub demo in the reading boot: Sync from the reader menu, and the offer
//! of another Newt's place after an open (Go, Stay, Back). Every sitting is
//! one `with_hub_room` between two draws; every fact is read again for it.
use super::*;
use super::exit::ExitOutcome;
use super::hub::Sat;
use crate::app_image::{Application, Events, Home};
use crate::app_runtime::display;
use crate::reader_book::{BookStep, checkpoint::Outcome};
use crate::reader_verification::Verification;
use core::fmt::Write;
use newt_c3_board::Refresh;
use newt_core::external_progress_store::ExternalProgressStore;
use newt_core::frame::{self, Frame};
use newt_core::hub_desk::{Answered, Asked, Prompted};
use newt_core::hub_rules::{Facts, Page, Settled};
use newt_core::hub_slots::Saved;
use newt_core::progress::Locator;
use newt_core::selection_authority::flag;
use newt_core::sleep_intent::SleepResumeStore;
use newt_core::update_mode_request::{HubSyncResult, UpdateModeRequest};
use newt_native_storage::hub_reading::{self, TEXT_MODEL};
use newt_native_storage::reading_state::FIRMWARE_STATE;
use newt_reader_ui::{ReaderPanel, ReaderUiNotice};

fn sync_feedback_ms(notice: ReaderUiNotice) -> u32 {
    let length = newt_reader_ui::hub_sync_notice_text(notice).map_or(0, <[u8]>::len);
    if length > 60 { 5_000 } else { 3_000 }
}

/// What the demo carries between draws. Nothing of it is durable: a restart
/// asks again.
#[derive(Default)]
pub(super) struct Demo {
    /// An open's offer is still to be read.
    owed: bool,
    /// The offer shown.
    asked: Option<Asked>,
    /// Go moved to the page that holds this place; save and answer after
    /// the draw.
    landing: Option<(Asked, Locator, Page)>,
    /// One-shot Sync result notice carried across HubReturn.
    return_notice: ReaderUiNotice,
    /// This Sync left an offer, so its result waits for the offer check:
    /// whether the offer is the Hub's newest place, and the history synced.
    offer_synced: Option<(bool, bool)>,
    /// Monotonic time (`millis`) when the currently shown Hub sync result notice
    /// was first drawn on the reading page.
    notice_shown_at: Option<u32>,
    /// Log the first drawn page after HubReturn.
    timing_return_page: bool,
    /// Log the offer check after HubReturn.
    timing_return_offer: bool,
    /// True only while boot's HubReturn reopen is in progress (single-paint path).
    returning_open: bool,
    /// True while a HubReturn offer check is owed without waiting for SETTLE_MS.
    return_offer_fast: bool,
}

impl Demo {
    pub(super) fn opened(&mut self) {
        self.owed = true;
        self.asked = None;
        self.landing = None;
    }

    #[cfg(feature = "a4")]
    pub(super) fn reset_for_visit_return(&mut self) {
        self.owed = false;
        self.asked = None;
        self.landing = None;
        self.clear_notice_timer();
        self.chosen();
    }

    /// The reader opens a book: this Sync's result is for none after it.
    pub(super) fn chosen(&mut self) {
        self.finish_return_open();
        self.offer_synced = None;
    }

    pub(super) fn returning(&mut self, result: HubSyncResult) {
        self.return_notice = newt_reader_ui::notice_for_hub_result(result);
        self.offer_synced = match result {
            HubSyncResult::OfferWaiting => Some((true, true)),
            HubSyncResult::OfferHistoryUnconfirmed => Some((true, false)),
            HubSyncResult::OldOfferWaiting => Some((false, true)),
            HubSyncResult::OldOfferHistoryUnconfirmed => Some((false, false)),
            _ => None,
        };
        self.timing_return_page = true;
        self.timing_return_offer = true;
        self.returning_open = true;
        self.return_offer_fast = true;
    }

    pub(super) fn is_returning_open(&self) -> bool {
        self.returning_open
    }

    /// The return ends: its result is on the page, or for no later open.
    pub(super) fn finish_return_open(&mut self) {
        self.returning_open = false;
        self.return_notice = ReaderUiNotice::None;
    }

    pub(super) fn clear_return_offer_fast(&mut self) {
        self.return_offer_fast = false;
    }

    pub(super) fn return_notice(&self) -> ReaderUiNotice {
        self.return_notice
    }

    pub(super) fn note_page_painted(&mut self, showing_notice: bool, now: u32) {
        if showing_notice {
            self.notice_shown_at.get_or_insert(now);
        } else {
            self.notice_shown_at = None;
        }
    }

    pub(super) fn clear_notice_timer(&mut self) {
        self.notice_shown_at = None;
    }

    pub(super) fn notice_expired(&self, notice: ReaderUiNotice, now: u32) -> bool {
        self.notice_shown_at
            .is_some_and(|shown| now.wrapping_sub(shown) >= sync_feedback_ms(notice))
    }

    pub(super) fn take_return_page_timing(&mut self) -> bool {
        core::mem::replace(&mut self.timing_return_page, false)
    }
}

/// The offered place is the shown one, and the offer's end is on the card.
fn retired(prompted: &Sat<Option<Prompted>>) -> bool {
    matches!(prompted, Sat::Done(Some(Prompted::Retired(Saved::Saved(())))))
}

/// Drain physical presses queued during Sync acknowledgment and save so they
/// cannot trigger a second Sync or dismiss a not-started notice.
fn drain_hub_input(events: &mut Events<'_, '_>) {
    while let Some(item) = events.queue.try_receive() {
        if let newt_input_policy::native::QueueItem::Physical(event) = item {
            let _ = events.control.consume_physical(event, newt_input_policy::Screen::EpubReading);
        }
    }
}

impl Runtime {
    /// Clear an expired Hub sync result notice on the reading page. True to repaint.
    pub(super) fn hub_dismiss_notice(&mut self, now: u32) -> bool {
        if self.reader_ui.panel != ReaderPanel::Page
            || !newt_reader_ui::is_hub_sync_notice(self.reader_ui.notice)
        {
            self.hub.clear_notice_timer();
            return false;
        }
        if !self.hub.notice_expired(self.reader_ui.notice, now) {
            return false;
        }
        self.reader_ui.notice = ReaderUiNotice::None;
        self.hub.clear_notice_timer();
        true
    }

    /// On HubReturn, run pending source verification (20 ms cancellable chunks)
    /// and the owed offer check without waiting for SETTLE_MS. Caller already
    /// gated on `!events.queue.pending()` and dev-usb readiness.
    pub(super) fn hub_return_idle_image(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>,
        logical: &mut Frame, events: &mut Events<'_, '_>, delay: &mut u32,
    ) -> Option<bool> {
        if !self.hub.owed || !self.hub.return_offer_fast
            || self.reader_ui.panel != ReaderPanel::Page
            || !ui.displayed.valid || self.idle.resume.is_some()
        {
            return None;
        }
        if self.session.as_ref().is_some_and(|session| session.verification.state()
            == Verification::Pending)
        {
            let now = millis();
            // A Sync result that waits for the offer is due at any charge.
            let due = self.hub.offer_synced.is_some()
                || now.wrapping_sub(self.last_progress.get()) >= self.checkpoint_interval(now);
            let optional = (ui.info.charging_known && ui.info.charging)
                || (ui.info.battery_known && ui.info.battery_percent >= 20);
            if !due && !optional {
                return None;
            }
            return Some(self.verify_idle_image(home, ui, logical, events, delay, due));
        }
        if !self.verified() {
            self.hub.return_offer_fast = false;
            return None;
        }
        self.hub_idle_image(home, ui, logical, events)
    }

    /// After a draw: read the open's offer, or end a Go. True to repaint.
    pub(super) fn hub_idle_image(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>,
        logical: &mut Frame, events: &mut Events<'_, '_>,
    ) -> Option<bool> {
        if let Some((asked, target, page)) = self.hub.landing.take() {
            let notice_before = (ui.info.storage(), ui.info.page_save_unconfirmed());
            self.hub_land_image(home, ui, logical, events, asked, target, page);
            self.publish_notice_image(ui);
            let notice_changed = notice_before != (ui.info.storage(), ui.info.page_save_unconfirmed());
            return Some(notice_changed || !self.opened());
        }
        if !self.hub.owed || self.reader_ui.panel != ReaderPanel::Page { return None; }
        // An open's verification runs after its first draw; ask only once it
        // ends, so the card is read once per open.
        if !self.verified() { return None; }
        self.hub.owed = false;
        self.hub.return_offer_fast = false;
        // A hint-admitted reopen (e.g. Home -> Read) defers its accepted-open
        // checkpoint until verification finishes. Settle it once here before
        // checking the offer, without weakening Settled.
        if self.selection.flags() & (flag::COMMIT_OWED | flag::UNCONFIRMED) != 0 {
            self.commit_verified_image(home, events.action);
        }
        let notice_before = (ui.info.storage(), ui.info.page_save_unconfirmed());
        self.hub_settle_open_image(home, ui, logical, events);
        let settled = self.hub_settled(home, ui, logical, events);
        self.publish_notice_image(ui);
        let notice_changed = notice_before != (ui.info.storage(), ui.info.page_save_unconfirmed());
        let repaint = match settled {
            Some(settled) => self.hub_prompt_with(home, ui, logical, events, &settled),
            None => self.hub_tell_offer(false),
        };
        if core::mem::replace(&mut self.hub.timing_return_offer, false) {
            #[cfg(feature = "hub-demo")]
            let _ = writeln!(home.bus.log, "Newt Hub timing: return_offer_checked {}", home.bus.board.millis());
        }
        // A failed page proof may have closed the book; redraw what is left.
        Some(repaint || notice_changed || !self.opened())
    }

    /// A Sync is never silent: without a question, its result shows here. A
    /// notice this open already shows about the book stays, as for every
    /// result. True to repaint.
    #[inline(never)]
    fn hub_tell_offer(&mut self, place: bool) -> bool {
        let Some((newest, history)) = self.hub.offer_synced.take() else { return false };
        if !self.opened() || self.reader_ui.notice != ReaderUiNotice::None { return false; }
        self.reader_ui.notice = newt_reader_ui::notice_for_quiet_offer(place && newest, history);
        true
    }

    /// Settle a verified reopen before checking for an offer, without weakening
    /// `Settled` or rewriting an exact saved place record.
    fn hub_settle_open_image(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>,
        logical: &mut Frame, events: &mut Events<'_, '_>,
    ) {
        if self.selection.flags() & flag::ACCEPTED_OPEN_OWED != 0 {
            if let Ok(exit) = self.operate_image(home, ui, logical, events, None,
                Some(BookStep::Save), false, None, None)
            {
                self.observe_operation(&exit);
            }
            return;
        }
        if !self.book().is_some_and(|book|
            book.owner.saved_place_fallback == Some(newt_reader_ui::SavedPlaceFallback::Exact)
        ) {
            return;
        }
        // An exact reopen keeps the SD progress record and leaves the wake
        // destination unchanged. Publish only the destination when it does not
        // yet name this page (e.g. Home -> Read).
        let digest = *self.selection.digest();
        let settings = self.settings;
        if let Ok(Some(result)) = self.with_store(home, |this, store| {
            let saved = this.checkpoint.acknowledged_for(&digest)?;
            let target = newt_core::sleep_intent::SleepResumeIntent::reading(
                &saved, settings.packed(), false,
            );
            if SleepResumeStore::new(store).load() == Load::Loaded(target) {
                return None;
            }
            this.checkpoint.keep_loaded_place(&digest);
            Some(this.checkpoint.publish_destination(store, &digest, settings, true, false, true))
        }) {
            self.apply_checkpoint(true, result);
        }
    }

    /// Immediate visual acknowledgment over the frosted book page before the
    /// exit save and restart. Out of line so its locals stay off reader_action.
    #[inline(never)]
    fn hub_acknowledge_image(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>,
        logical: &mut Frame, events: &mut Events<'_, '_>,
    ) {
        let started = display::refresh_start(&mut home.bus.board);
        self.reader_ui.panel = ReaderPanel::Page;
        self.reader_ui.selected = 0;
        self.reader_ui.notice = ReaderUiNotice::None;
        // Direct panel paint bypasses paint_image/note_page_painted; clear any
        // prior notice timestamp so a not-started failure gets its full display time.
        self.hub.clear_notice_timer();
        if self.memory.external().is_some()
            && let Ok(exit) = self.operate_image(home, ui, logical, events, None, None, true, None, None)
        {
            self.observe_operation(&exit);
            if let Ok(native) = home.bus.board.frame() {
                for (out, byte) in logical.iter_mut().zip(native) {
                    *out = !*byte;
                }
            }
        }
        self.reader_ui.panel = ReaderPanel::Syncing;
        let g = newt_core::preferences::geometry(self.settings);
        let frosted = match &mut self.memory {
            ReaderBacking::External(memory) => memory
                .lend(|memory| {
                    memory.storage.with_frame_scratch(|scratch| {
                        newt_device_ui::frost_sleep_backdrop_in_place(
                            logical,
                            scratch,
                            g,
                            newt_device_ui::HomePlane::Monochrome,
                        )
                    })
                })
                .ok()
                .and_then(Result::ok)
                .is_some(),
            _ => false,
        };
        if !frosted {
            if let Ok(frame) = home.bus.board.frame()
                && let Ok(target) = frame.try_into()
            {
                newt_system_ui::frost_sleep_backdrop(
                    Some(logical),
                    Some(target),
                    g,
                    newt_device_ui::HomePlane::Monochrome,
                );
                if let Ok(frame) = home.bus.board.frame() {
                    logical.copy_from_slice(frame);
                }
            }
        }
        newt_reader_ui::render_hub_sync_card(i32::from(g.width), i32::from(g.height), None, Some(logical));
        let orientation = self.settings.orientation;
        let Ok(native) = home.bus.board.frame().and_then(|f| f.try_into().map_err(|_| newt_c3_board::Error::Length)) else {
            return;
        };
        frame::to_native_frame(logical, native, orientation);
        let inverse = ui.displayed.valid && ui.displayed.overlay;
        let fast = !inverse
            && ui.displayed.valid
            && !ui.displayed.grayscale
            && ui.displayed.orientation() == orientation;
        if inverse {
            let _ = display::drive_from_inverse(&mut home.bus.board);
        }
        #[cfg(feature = "dev-usb")]
        let panels = Some(&mut *ui.panels);
        #[cfg(not(feature = "dev-usb"))]
        let panels = None;
        let refresh = if inverse || fast { Refresh::Fast } else { Refresh::Full };
        if let Ok(kickoff) = ui.displayed.run_refresh(&mut home.bus.board, events.control, orientation, refresh,
            |b| b.millis(), |board| display::blocking_binary(board, panels, refresh, "hub-sync"))
        {
            ui.displayed.completed(&mut home.bus.board, false, false, started, events.control, kickoff);
            self.reading_refresh.painted(!fast);
        }
    }

    /// Sync: show immediate acknowledgment, save the place as Sleep does, then
    /// the press, then the network boot. Any other end reports why it did not
    /// start instead of silently returning to the page.
    pub(super) fn hub_press_image(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>,
        logical: &mut Frame, events: &mut Events<'_, '_>,
    ) {
        #[cfg(feature = "hub-demo")]
        let _ = writeln!(home.bus.log, "Newt Hub timing: press_accepted {}", home.bus.board.millis());
        self.hub_acknowledge_image(home, ui, logical, events);
        #[cfg(feature = "hub-demo")]
        let _ = writeln!(home.bus.log, "Newt Hub timing: ack_drawn {}", home.bus.board.millis());
        drain_hub_input(events);
        let start = self.hub_save_for_press(home, ui, logical, events)
            .and_then(|()| self.hub_press(home, ui, logical, events));
        self.publish_notice_image(ui);
        #[cfg(feature = "hub-demo")]
        let _ = writeln!(home.bus.log, "Newt Hub timing: save_done {}", home.bus.board.millis());
        drain_hub_input(events);
        let failure = match start {
            Ok(()) => {
                #[cfg(feature = "a4")]
                if crate::update_entry::hub_sync_in_process() {
                    home.network = UpdateModeRequest::HubSync;
                    return;
                }
                self.hub_restart(home);
                HubSyncResult::CouldNotStart
            }
            Err(failure) => failure,
        };
        #[cfg(feature = "hub-demo")]
        let _ = writeln!(home.bus.log, "Newt Hub sync not started: {failure:?}");
        self.reader_ui.panel = ReaderPanel::Page;
        self.reader_ui.selected = 0;
        self.reader_ui.notice = newt_reader_ui::notice_for_hub_result(failure);
        if let Some(memory) = self.memory.external_mut() {
            memory.lend(|memory| {
                let book = &mut *memory.runtime;
                book.owner.resume(&book.reader, millis());
            });
        }
    }

    #[inline(never)]
    fn hub_save_for_press(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>,
        logical: &mut Frame, events: &mut Events<'_, '_>,
    ) -> Result<(), HubSyncResult> {
        let digest = *self.selection.digest();
        self.leave_for_exit_image(millis());
        // Foreground verification also commits an owed selection before the
        // exit save can write the page and its wake destination.
        let committed = self.finish_verification_image(home, ui, logical, events, false);
        if !self.verified() || !self.opened() || *self.selection.digest() != digest {
            return Err(HubSyncResult::BookNotReady);
        }
        if !committed {
            self.selection.publish_selection_notice(&mut self.saves);
            return Err(HubSyncResult::LocalSaveUnconfirmed);
        }
        let exit = self.finish_paused_exit_image(home, millis(), true, events.action, false, super::exit::Keep::Nothing);
        self.saves.set_fold_owed(self.statistics.fold_owed);
        if !matches!(exit, ExitOutcome::Complete { .. })
            || self.saves.exit_saved() != newt_core::save_notice::SaveOutcome::Verified
        {
            return Err(HubSyncResult::LocalSaveUnconfirmed);
        }
        Ok(())
    }

    fn hub_press(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>, logical: &mut Frame,
        events: &mut Events<'_, '_>,
    ) -> Result<(), HubSyncResult> {
        let settled = self.hub_settled(home, ui, logical, events).ok_or(HubSyncResult::CouldNotStart)?;
        let digest = *self.selection.digest();
        let answered = self.with_hub_room(home, &ui.displayed, logical, |native, facts, room| {
            let mut out = [0; hub_reading::LOCATOR];
            let captured = hub_reading::locator(&settled, &mut out);
            hub_reading::try_sit(native, facts, FIRMWARE_STATE, &digest, room,
                |desk, room| desk.press(&settled, captured, room))
        });
        #[cfg(feature = "hub-demo")]
        let _ = writeln!(home.bus.log, "Newt Hub press: {answered:?}");
        match answered {
            Sat::Done(Ok(Answered::Ready | Answered::Saved(Saved::Saved(())))) => Ok(()),
            Sat::Done(Ok(Answered::Saved(Saved::Unconfirmed))) | Sat::Lost =>
                Err(HubSyncResult::LocalSaveUnconfirmed),
            Sat::Done(Err(failure)) => Err(failure),
            _ => Err(HubSyncResult::CouldNotStart),
        }
    }

    /// Returns only if the request word could not be written: nothing started.
    fn hub_restart(&mut self, home: &mut Home<'_>) {
        if crate::update_boot::request(&mut home.bus.board, UpdateModeRequest::HubSync).is_err() { return; }
        if home.bus.board.with_retained(|mut words| {
            words.clear_sleep_magic(); words.clear_sd_resume_magic();
        }).is_err() { crate::app_power::stop(); }
        if self.close_runtime(home).is_err() { crate::app_power::stop(); }
        if home.bus.board.panel_sleep().is_err() { crate::app_power::stop(); }
        #[cfg(feature = "hub-demo")]
        let _ = writeln!(home.bus.log, "Newt Hub timing: press_restart {}", home.bus.board.millis());
        let _ = writeln!(home.bus.log, "Newt restarting into Hub sync");
        home.bus.log.flush();
        home.bus.board.restart();
        crate::app_power::stop()
    }

    /// Reopen the saved reading page after an in-process S3 Hub Sync visit,
    /// delivering `result` through the same notice and fast offer-check flow
    /// as a separate-boot `HubReturn`.
    #[cfg(feature = "a4")]
    #[inline(never)]
    pub(super) fn finish_hub_sync_image(
        &mut self,
        home: &mut Home<'_>,
        ui: &mut Application<'_>,
        logical: &mut Frame,
        events: &mut Events<'_, '_>,
        result: HubSyncResult,
    ) {
        self.reader_ui.panel = ReaderPanel::Page;
        self.reader_ui.selected = 0;
        self.reader_ui.notice = ReaderUiNotice::None;
        self.hub.reset_for_visit_return();
        if ui.app.screen == newt_core::app::Screen::EpubReading && self.selection.active() {
            self.hub.returning(result);
        }
        events.action.begin();
        self.open_boot_image(home, ui, logical, events);
    }

    /// Check whether the currently shown page holds `place` using `holding()`,
    /// restoring the native display framebuffer from `logical` afterwards so
    /// the shown frame stays intact.
    fn hub_holding_image(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>,
        logical: &mut Frame, events: &mut Events<'_, '_>, place: Locator,
    ) -> Option<Page> {
        self.reader_ui.landed = None;
        // A press that arrived during the save cancels this work; turning the
        // page then could fail and close the book. Prove nothing instead.
        if events.control.cancelled() { return None; }
        let result = self.operate_image(home, ui, logical, events, None,
            Some(BookStep::HubHolding(place)), false, None, None);
        let Ok(native) = home.bus.board.frame()
            .and_then(|f| f.try_into().map_err(|_| newt_c3_board::Error::Length))
        else {
            crate::app_power::stop();
        };
        frame::to_native_frame(logical, native, ui.displayed.orientation());
        match result {
            Ok(exit) => {
                self.observe_operation(&exit);
                self.reader_ui.landed.take()
            }
            Err(error) => {
                self.open_failed(error);
                self.publish_notice_image(ui);
                None
            }
        }
    }

    /// The card's offer for the shown page, ended there if `page` holds it.
    #[inline(never)]
    fn hub_offer(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>, logical: &mut Frame,
        settled: &Settled, page: Option<&Page>,
    ) -> Sat<Option<Prompted>> {
        let digest = *self.selection.digest();
        self.with_hub_room(home, &ui.displayed, logical, |native, facts, room|
            hub_reading::sit(native, facts, FIRMWARE_STATE, &digest, room,
                |desk, room| desk.prompt(settled, TEXT_MODEL, page, room)))
    }

    // Offer lookup runs after the open settles. Keep its buffers out of that save.
    #[inline(never)]
    fn hub_prompt_with(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>, logical: &mut Frame,
        events: &mut Events<'_, '_>, settled: &Settled,
    ) -> bool {
        let prompted = self.hub_offer(home, ui, logical, settled, None);
        let Sat::Done(Some(Prompted::Ask(asked))) = &prompted else {
            #[cfg(feature = "hub-demo")]
            let _ = writeln!(home.bus.log, "Newt Hub prompt: {prompted:?}");
            return self.hub_tell_offer(retired(&prompted));
        };
        let spines = self.book().map_or(0, |book| book.reader.selection().spines);
        // Exact only: the same text model, in a chapter this book has.
        let place = asked.place.filter(|place| place.text_model == TEXT_MODEL).and_then(|place| Some(Locator {
            spine: u32::try_from(place.spine).ok().filter(|spine| *spine < spines)?,
            character: u32::try_from(place.offset).ok()?,
        }));
        // Retire silently when the shown page already holds the offered place
        // (e.g. sent from another orientation or text size), calling holding()
        // only when an offer is waiting on this chapter at or after char_start.
        if let Some(place) = place
            && place.spine == settled.start().spine
            && place.character >= settled.start().character
            && let Some(page) = self.hub_holding_image(home, ui, logical, events, place)
        {
            let held = self.hub_offer(home, ui, logical, settled, Some(&page));
            // Whatever its end came to, a place on the shown page is no question.
            if !matches!(held, Sat::Done(Some(Prompted::Ask(_)))) {
                #[cfg(feature = "hub-demo")]
                let _ = writeln!(home.bus.log, "Newt Hub prompt: {held:?}");
                return self.hub_tell_offer(retired(&held));
            }
        }
        if !self.opened() { return true; }
        #[cfg(feature = "hub-demo")]
        let _ = writeln!(home.bus.log, "Newt Hub prompt: {prompted:?}");
        self.hub.asked = Some(*asked);
        // The question is this Sync's result.
        self.hub.offer_synced = None;
        newt_reader_ui::open_offer(&mut self.reader_ui, place);
        // The offer is not reading time.
        self.pause_external_reader(millis());
        true
    }

    /// Stay: the offer closes only once the answer is on the card. An
    /// unconfirmed save says so, and is not tried again: either record may
    /// stand, and the next open reads the card. A close lost after the answer
    /// was written is such a save.
    pub(super) fn hub_stay_image(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>, logical: &mut Frame,
        events: &mut Events<'_, '_>,
    ) {
        let Some(asked) = self.hub.asked.take() else { return };
        let digest = *self.selection.digest();
        let answered = self.hub_settled(home, ui, logical, events).and_then(|settled| match self.with_hub_room(home, &ui.displayed, logical,
            |native, facts, room| hub_reading::sit(native, facts, FIRMWARE_STATE, &digest, room,
                |desk, room| desk.stay(&settled, TEXT_MODEL, &asked, room))) {
            Sat::Done(answered) => answered,
            Sat::Lost => Some(Answered::Saved(Saved::Unconfirmed)),
            Sat::Refused => None,
        });
        #[cfg(feature = "hub-demo")]
        let _ = writeln!(home.bus.log, "Newt Hub stay: {answered:?}");
        // A failed page proof may have closed the book: drop the offer with it.
        if !self.opened() {
            self.reader_ui.panel = ReaderPanel::Page;
            return;
        }
        let unconfirmed = matches!(answered, Some(Answered::Saved(Saved::Unconfirmed)));
        if newt_reader_ui::settle_stay(&mut self.reader_ui, answered.as_ref()) {
            if let Some(memory) = self.memory.external_mut() {
                memory.lend(|memory| {
                    let book = &mut *memory.runtime;
                    book.owner.resume(&book.reader, millis());
                });
            }
        } else if !unconfirmed {
            self.hub.asked = Some(asked);
        }
    }

    /// The owner moved to the page that holds the offered place; the page is
    /// drawn after this.
    pub(super) fn hub_go(&mut self) {
        let landed = self.reader_ui.landed.take();
        self.hub.landing = self.hub.asked.take().zip(landed).map(|(asked, page)| (asked, self.reader_ui.offered, page));
    }

    /// Go's end, after the draw: the page is an ordinary saved place first.
    /// An unconfirmed save stops here, and the offer asks again.
    fn hub_land_image(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>, logical: &mut Frame,
        events: &mut Events<'_, '_>, asked: Asked, target: Locator, page: Page,
    ) {
        match self.operate_image(home, ui, logical, events, None, Some(BookStep::Save), false, None, None) {
            Ok(exit) => self.observe_operation(&exit),
            Err(_) => return,
        }
        self.publish_notice_image(ui);
        if self.checkpoint.result().progress != Outcome::Verified { return; }
        let Some(settled) = self.hub_settled(home, ui, logical, events) else { return };
        let digest = *self.selection.digest();
        let _answered = self.with_hub_room(home, &ui.displayed, logical, |native, facts, room|
            hub_reading::sit(native, facts, FIRMWARE_STATE, &digest, room,
                |desk, room| desk.landed(&settled, TEXT_MODEL, &asked, target, &page, room)));
        #[cfg(feature = "hub-demo")]
        let _ = writeln!(home.bus.log, "Newt Hub landed: {_answered:?}");
    }

    /// The facts of the page shown, read now from the card and the live owners.
    fn hub_settled(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>, logical: &mut Frame,
        events: &mut Events<'_, '_>,
    ) -> Option<Settled> {
        // Verification can clear selection debt on a retry. Use the current
        // selection warning, just as we reread the saved page and destination.
        self.selection.publish_selection_notice(&mut self.saves);
        let digest = *self.selection.digest();
        let settled = self.with_store(home, |_, store| {
            let mut record = newt_core::progress::Progress::default();
            let newest = (ExternalProgressStore::new(store, Some(&digest)).load(&mut record) == Load::Loaded(()))
                .then_some(record);
            let resume = match SleepResumeStore::new(store).load() { Load::Loaded(intent) => Some(intent), _ => None };
            (newest, resume)
        });
        let Ok((newest, resume)) = settled else {
            #[cfg(feature = "hub-demo")]
            let _ = writeln!(home.bus.log, "Newt Hub: could not open reading state");
            return None;
        };
        // A kept exact place in this counting model can lie inside the page
        // the tracker names by its start. Only the reader's own page check, from the layout shown now,
        // says that page holds it.
        let page = match &newest {
            Some(newest) if self.book().is_some_and(|book|
                book.owner.saved_place_fallback == Some(newt_reader_ui::SavedPlaceFallback::Exact)
                    && book.owner.tracker.snapshot(0).locator != newest.locator
                    && newest.counting_model == newt_core::progress::COUNTING_MODEL) =>
                self.hub_holding_image(home, ui, logical, events, newest.locator),
            _ => None,
        };
        let verified = self.verified();
        let Some(book) = self.book() else {
            #[cfg(feature = "hub-demo")]
            let _ = writeln!(home.bus.log, "Newt Hub: no card book is open");
            return None;
        };
        let shown = *book.owner.tracker.snapshot(millis());
        let settled = Settled::new(&Facts {
            digest: &digest,
            verified: verified && book.owner.state.opened(),
            recovering: self.recovery.is_some(),
            notice: self.saves,
            selection: self.selection.flags(),
            newest,
            acknowledged: self.checkpoint.acknowledged_for(&digest),
            resume,
            shown: &shown,
            page: page.as_ref(),
            navigated: book.owner.navigated(),
        });
        #[cfg(feature = "hub-demo")]
        if settled.is_none() {
            let place = |p: &newt_core::progress::Progress| (p.book, p.locator.spine, p.locator.character, p.forward_pages);
            let _ = writeln!(home.bus.log, "Newt Hub: the page is not settled: verified {verified} opened {} recovering {} \
                place clear {} selection {:#x} newest {:?} acknowledged {:?} resume {} shown {:?}",
                book.owner.state.opened(), self.recovery.is_some(), self.saves.place_clear(), self.selection.flags(),
                newest.as_ref().map(place), self.checkpoint.acknowledged_for(&digest).as_ref().map(place),
                resume.is_some(), place(&shown));
        }
        settled
    }

    /// A book opened without a session was read whole and checked first.
    fn verified(&self) -> bool {
        self.session.as_ref().is_none_or(|session| session.verification.state() == Verification::Verified)
    }
}
