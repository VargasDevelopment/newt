// SPDX-License-Identifier: MIT
//! One accepted reader action, its bounded source barrier and checked exit.
use super::*;
use crate::{app_image::{Application, Events, Home}, reader_book::{BookExit, BookStep}};
use newt_core::{app::{Action, Screen}, frame::Frame};
use newt_reader_ui::{ReaderPanel, ReaderUiIntent, ReaderUiNotice};

enum ActionOutcome {
    Repaint(bool),
    SaveSettings(u32),
}

enum ArmedAction {
    Intent(Option<ReaderUiIntent>, u32),
    Reopen,
    Done(bool),
}

impl Runtime {
    /// Keep reader-action locals out of the shared work dispatch frame.
    #[inline(never)]
    pub(super) fn reader_action_image(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>,
        logical: &mut Frame, events: &mut Events<'_, '_>, action: Action,
    ) -> bool {
        let mut acknowledgement = self.reader_ui.take_restoration_ack();
        let mut pending = self.recovery.is_some();
        let mut action = action;
        let mut left = false;
        loop {
            // An already closed reader stays, as after a failed open.
            let from_panel = self.reader_ui.panel != ReaderPanel::Page && self.opened();
            let Events { queue, control, task, action: trace } = &mut *events;
            let (repaint, timed_out) = control.with_open(millis(), |control, _owned| {
                let mut events = Events { queue, control, action: *trace, task: task.reborrow() };
                let repaint = match self.reader_action_armed(home, ui, logical, &mut events, action, left, &mut pending) {
                    ActionOutcome::Repaint(repaint) => repaint,
                    ActionOutcome::SaveSettings(at) => {
                        self.save_reader_settings_image(home, ui, logical, &mut events, at);
                        self.publish_notice_image(ui);
                        true
                    }
                };
                // A waiting Back or Power (snapshot reason bit 0) exits by itself.
                (repaint, events.control.timed_out() && events.control.snapshot(millis()).reason & 1 == 0)
            });
            self.save_restoration_ack(home, acknowledgement.take());
            #[cfg(all(feature = "a4", feature = "hub"))]
            if home.network != Default::default() {
                return false;
            }
            if left {
                // Keep a pending page from before the exit or from its own timeout.
                if !pending {
                    self.recovery = None;
                }
                ui.home_unseen = true;
                return true;
            }
            if !from_panel || !timed_out || (self.opened() && self.closed_exit != ClosedExit::TimedOut)
                || ui.app.screen != Screen::EpubReading {
                // Finish the press first. The next quiet pass may retry optional title work.
                self.rearm_title_image();
                return repaint;
            }
            // A panel action that ran out of time leaves as Back does, under
            // its own budget (#199). A Save's reopen cleared the exit (#238).
            self.closed_exit = ClosedExit::TimedOut;
            self.reader_ui.panel = ReaderPanel::Page;
            action = Action::Back;
            left = true;
        }
    }

    /// Actions that never consult the page cache (Contents jumps and failed-chapter
    /// recovery turns) show "Loading page…" before entering layout (#103).
    fn needs_pre_loading_image(&self, action: Action) -> bool {
        let Some(book) = self.book() else { return false; };
        if action == Action::Activate && book.ui.panel == ReaderPanel::Chapters {
            return book.reader.chapter_menu().info().count > 0;
        }
        if matches!(action, Action::Previous | Action::Next)
            && book.ui.panel == ReaderPanel::Page
            && let Some(failed) = book.owner.chapter_failure()
        {
            let spines = book.reader.selection().spines;
            return if action == Action::Next {
                failed.spine.saturating_add(1) < spines
            } else {
                failed.spine > 0
            };
        }
        false
    }

    /// Multi-segment chapters and pending-verification turns probe the actual
    /// page cache first so cache hits never flash Loading, while real cache
    /// misses show Loading before full layout (#103). A cross-chapter probe
    /// verifies a short cached target chapter at once and defers a longer one
    /// to Loading before that verification runs.
    fn turn_tries_cache_first(&self, action: Action) -> bool {
        if !matches!(action, Action::Previous | Action::Next) { return false; }
        let Some(book) = self.book() else { return false; };
        if book.ui.panel != ReaderPanel::Page || book.owner.chapter_failure().is_some()
            || !book.owner.state.opened() { return false; }
        let old = book.reader.info();
        let same_chapter = if action == Action::Next {
            old.page + 1 < old.page_count
        } else {
            old.page > 0
        };
        !same_chapter
            || old.page_count >= newt_core::cache_names::segment::PAGES
            || self.session.as_ref().is_some_and(|session| session.verification.state()
                == crate::reader_verification::Verification::Pending)
    }

    fn cancel_live_action_image(&mut self, ui: &mut Application<'_>, action_at: u32) {
        // End the reading interval at action_at (excluding layout time) while
        // keeping memory/session/tracker alive so the queued Back or Power
        // press runs the normal verified Home/Sleep exit path (#103).
        self.leave_for_exit_image(action_at);
        if let Some(memory) = self.memory.external_mut() {
            memory.lend(|memory| {
                let owner = &mut memory.runtime.owner;
                owner.state = newt_reader_ui::ReaderOwnerState::from_open(
                    owner.state.has_progress(),
                    newt_core::zip_container::Status::IoError,
                    owner.state.readable_spines(),
                );
            });
        }
        self.closed_exit = ClosedExit::Cancelled;
        self.saves.set_reader(newt_core::save_notice::ReaderIssue::None);
        self.reader_ui.panel = ReaderPanel::Page;
        self.reader_ui.selected = 0;
        self.reader_ui.notice = ReaderUiNotice::None;
        self.publish_notice_image(ui);
    }

    fn finish_cancelled_action_image(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>,
        events: &Events<'_, '_>, had_progress: bool, action_at: u32,
    ) {
        if had_progress {
            self.cancel_live_action_image(ui, action_at);
        } else {
            self.interrupted_open(home, events);
        }
    }

    /// A timeout that stopped an owner which still holds progress keeps that
    /// progress savable on exit, whether the owner closed (a timed-out
    /// Contents load) or stayed open (a timed-out jump or turn, #228). A later
    /// action without a timeout that ends with the book live, or that closed
    /// it, clears this, as a failure does (open_failed). A timeout that kept
    /// the book live also owes the next operation one receipt reload (#228).
    fn note_closed_exit_image(&mut self, events: &Events<'_, '_>, had_progress: bool, was_live: bool) {
        let timed_out = had_progress && events.control.timed_out() && self.has_progress();
        let live = self.book_live();
        self.receipt_reload_owed = timed_out && live;
        if timed_out {
            self.closed_exit = ClosedExit::TimedOut;
        } else if live || was_live {
            self.closed_exit = ClosedExit::None;
        }
    }

    /// The owner shows a page or a chapter notice: what a stopped turn keeps.
    fn book_live(&self) -> bool {
        self.book().is_some_and(|book| book.owner.state.opened() || book.owner.chapter_failure().is_some())
    }

    #[inline(never)]
    fn reopen_after_index_damage(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>,
        logical: &mut Frame, events: &mut Events<'_, '_>,
    ) -> bool {
        self.acknowledge_and_restart_image(home, ui, logical, newt_reader_ui::SlowWork::Opening,
            events.control, events.action);
        let book = self.selection.book_id();
        if !self.finish_verification_image(home, ui, logical, events, false)
            || self.selection.book_id() != book {
            self.publish_notice_image(ui);
            return true;
        }
        let at = millis();
        self.pause_external_reader(at);
        // Lend the failed owner for the same checked save as a sleep checkpoint.
        self.closed_exit = ClosedExit::Cancelled;
        let outcome = self.finish_paused_exit_image(home, at, true, events.action, false, super::exit::Keep::Nothing);
        use crate::reader_book::checkpoint::{CheckpointResult, Outcome};
        let result = self.checkpoint.result();
        if matches!(outcome, super::exit::ExitOutcome::Complete { .. })
            && result.progress == Outcome::Unconfirmed && result.destination == Outcome::Unchanged
        {
            if let Ok(result) = self.with_store(home, |this, store| {
                this.checkpoint.publish_index_reopen_destination(store, this.selection.digest(), this.settings)
            }) {
                self.apply_checkpoint(true, CheckpointResult {
                    progress: Outcome::Unchanged, destination: result.destination,
                });
            }
        }
        let saved = result.progress == Outcome::Verified;
        self.arm_reader_reopen(self.settings, at, saved, false);
        let repaint = self.reopen_reader_image(home, ui, logical, events, true);
        // Navigation queued over Opening belongs to the old panel. Leave
        // cancellation at the front of the queue for the normal dispatch.
        events.queue.discard_navigation(events.control.back_button());
        if let Some(memory) = self.memory.external_mut() {
            memory.owner_mut().state.note_index_reopen();
        }
        repaint
    }

    // Release the action's page and exit workspace before a Settings Save reopens.
    #[inline(never)]
    fn reader_action_armed(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>,
        logical: &mut Frame, events: &mut Events<'_, '_>, action: Action,
        retry_exit: bool, pending: &mut bool,
    ) -> ActionOutcome {
        let (intent, at) = match self.decide_reader_action(home, ui, logical, events, action) {
            ArmedAction::Intent(intent, at) => (intent, at),
            ArmedAction::Reopen => return ActionOutcome::Repaint(self.reopen_after_index_damage(home, ui, logical, events)),
            ArmedAction::Done(repaint) => return ActionOutcome::Repaint(repaint),
        };
        match intent {
            Some(ReaderUiIntent::SaveSettings) => return ActionOutcome::SaveSettings(at),
            Some(ReaderUiIntent::Home) => {
                self.leave_for_home_image(home, ui, logical, events, at, retry_exit, pending);
            }
            #[cfg(feature = "hub")]
            Some(ReaderUiIntent::HubSync) => self.hub_press_image(home, ui, logical, events),
            #[cfg(feature = "hub")]
            Some(ReaderUiIntent::HubStay) => self.hub_stay_image(home, ui, logical, events),
            #[cfg(feature = "hub")]
            Some(ReaderUiIntent::HubGo) => self.hub_go(),
            Some(ReaderUiIntent::Sleep) => {
                #[cfg(feature = "hub")]
                self.hub.clear_notice_timer();
                if self.memory.has_sample() { self.update_home_image(home, events.action); }
                ui.app.resume_screen = Screen::EpubReading;
                ui.app.screen = Screen::Sleeping;
            }
            _ => {}
        }
        self.publish_notice_image(ui);
        ActionOutcome::Repaint(true)
    }

    // Release the layout workspace before a Hub effect opens or saves a page.
    #[cfg_attr(feature = "hub", inline(never))]
    #[cfg_attr(not(feature = "hub"), inline(always))]
    fn decide_reader_action(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>,
        logical: &mut Frame, events: &mut Events<'_, '_>, action: Action,
    ) -> ArmedAction {
        #[cfg(feature = "hub")]
        self.hub.clear_return_offer_fast();
        let action_at = millis();
        let before = self.book().map(|book| book.reader.info());
        let had_progress = self.has_progress();
        let was_live = self.book_live();
        #[cfg(feature = "embedded-sample")]
        let sample_result = self.memory.has_sample().then(|| self.sample_action_image(home, ui, logical, action));
        #[cfg(not(feature = "embedded-sample"))]
        let sample_result: Option<(Option<ReaderUiIntent>, u32)> = None;
        let (intent, at) = if let Some(result) = sample_result {
            if result.0 == Some(ReaderUiIntent::None) { return ArmedAction::Done(false); }
            result
        } else if self.closed_exit == ClosedExit::Cancelled {
            // A live turn/jump was cancelled by Back or Power. Ignore any older
            // queued presses until that Back or Power triggers the normal exit.
            let intent = match action {
                Action::Back => ReaderUiIntent::Home,
                Action::Sleep => ReaderUiIntent::Sleep,
                _ => ReaderUiIntent::None,
            };
            (Some(intent), action_at)
        } else if self.memory.is_closed()
            || (self.closed_exit == ClosedExit::TimedOut && matches!(action, Action::Back | Action::Sleep)) {
            // SampleReader has no storage after failed admission, but main's
            // real menu/draft and Back/Sleep intents still exist. A timed-out
            // live action may have left a closed owner that a strict source
            // refuses to relend, so its exits must not take the live-reader loan.
            (Some(newt_reader_ui::dispatch_unavailable_reader_ui(&mut self.reader_ui,
                self.settings, action)), action_at)
        } else {
            if self.needs_pre_loading_image(action) {
                self.acknowledge_and_restart_image(home, ui, logical, newt_reader_ui::SlowWork::Loading,
                    events.control, events.action);
            }
            let cache_first = self.turn_tries_cache_first(action);
            match self.operate_action_image(home, ui, logical, events, action, cache_first) {
                Ok(mut exit) => {
                    // A slow turn can replace the first operation’s exit.
                    let index_removed = exit.index_removed;
                    self.finish_slow_turn_image(home, ui, logical, events, action, before, cache_first, &mut exit);
                    let after = self.book().map(|book| book.reader.info());
                    if events.control.cancelled() && !events.control.timed_out()
                        && (!self.opened() || before == after) {
                        self.finish_cancelled_action_image(home, ui, events, had_progress, action_at);
                        return ArmedAction::Done(true);
                    }
                    self.note_closed_exit_image(events, had_progress, was_live);
                    if (index_removed || exit.index_removed) && had_progress && !events.control.cancelled()
                        && !matches!(exit.intent, Some(ReaderUiIntent::Home | ReaderUiIntent::Sleep))
                        && self.book().is_some_and(|book| !book.owner.state.index_reopened()) {
                        return ArmedAction::Reopen;
                    }
                    self.finish_pending_mark_image(home, ui, logical, events, &mut exit);
                    self.observe_operation(&exit);
                    self.update_home_image(home, events.action);
                    // Leaving closes the book before any quiet pass, so give
                    // the title one bounded try now (#231).
                    if matches!(exit.intent, Some(ReaderUiIntent::Home | ReaderUiIntent::Sleep)) {
                        self.rearm_title_image();
                        self.publish_title_image(home, events.queue, false);
                    }
                    let after = self.book().map(|book| book.reader.info());
                    if before.map(|p| (p.spine, p.page)) != after.map(|p| (p.spine, p.page)) {
                        self.reflow_anchor = None;
                    }
                    if before != after {
                        self.reading_refresh.page_changed();
                    }
                    (exit.intent, exit.action_at)
                }
                Err(error) => {
                    if events.control.cancelled() && !events.control.timed_out() {
                        self.finish_cancelled_action_image(home, ui, events, had_progress, action_at);
                        return ArmedAction::Done(true);
                    }
                    self.open_failed(error);
                    self.note_closed_exit_image(events, had_progress, was_live);
                    self.publish_notice_image(ui);
                    return ArmedAction::Done(true);
                }
            }
        };
        ArmedAction::Intent(intent, at)
    }

    #[cfg_attr(feature = "hub", inline(never))]
    #[cfg_attr(not(feature = "hub"), inline(always))]
    fn leave_for_home_image(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>,
        logical: &mut Frame, events: &mut Events<'_, '_>, at: u32, retry_exit: bool, pending: &mut bool,
    ) {
        self.reflow_anchor = None;
        let home_exit_owed = self.recovery.as_mut()
            .is_some_and(|pending| core::mem::take(&mut pending.home_exit_owed));
        events.action.boundary(crate::reader_action::ActionStage::MarkClose as u8);
        let _exit = events.action.scope(crate::reader_action::ActionStage::READER_EXIT);
        if self.has_progress() {
            if self.memory.has_sample() { self.update_home_image(home, events.action); }
            self.leave_for_exit_image(at);
            self.acknowledge_exit_verification_image(home, ui, logical, events);
            self.finish_verification_image(home, ui, logical, events, false);
            // Verification can itself reopen a changed source.
            #[cfg(all(feature = "dev-usb", not(feature = "a4")))]
            let close = crate::reader_heap::Stage::start("close");
            match self.finish_paused_exit_image(home, millis(), false, events.action, retry_exit, super::exit::Keep::Capture) {
                super::exit::ExitOutcome::Refused(
                    crate::reader_book::ExitRefusal::Deadline | crate::reader_book::ExitRefusal::Unavailable,
                ) => *pending = true,
                super::exit::ExitOutcome::Complete { picture: true } => {
                    #[cfg(all(feature = "dev-usb", not(feature = "a4")))]
                    drop(close);
                    self.save_picture_image(home, ui, logical, events);
                }
                super::exit::ExitOutcome::Complete { picture: false } => {}
            }
        } else {
            self.finish_saved_home_image(home, home_exit_owed);
            // The closed exit already settled recovery, including on timeout.
            *pending = true;
        }
        self.publish_notice_image(ui);
        #[cfg(all(feature = "dev-usb", not(feature = "a4")))]
        let _heap = crate::reader_heap::Stage::start("release");
        let _release = events.action.scope(crate::reader_action::ActionStage::READER_RELEASE);
        if let Some(memory) = self.memory.external_mut() {
            memory.lend(|memory| {
                let book = &mut *memory.runtime;
                book.owner.close(&mut book.reader);
            });
        }
        self.reader_ui.panel = ReaderPanel::Page;
        self.reader_ui.selected = 0;
        self.reader_ui.notice = ReaderUiNotice::None;
        #[cfg(feature = "hub")]
        self.hub.clear_notice_timer();
        self.memory = ReaderBacking::Closed;
        self.standalone_status = newt_core::zip_container::Status::NotFound;
        self.restore_failure = newt_reader_ui::RestoreFailure::None;
        drop(_release);
        ui.app.screen = Screen::Home; ui.app.selected = 0;
    }

    // Keep slow-turn retry locals out of decide_reader_action on Hub builds;
    // tools/rust_open_stack.py caps both frames on X3 Hub images.
    #[cfg_attr(feature = "hub", inline(never))]
    fn finish_slow_turn_image(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>,
        logical: &mut Frame, events: &mut Events<'_, '_>, action: Action,
        before: Option<newt_phased_reader::PageInfo>, cache_first: bool, exit: &mut BookExit,
    ) {
        let pending = self.session.as_ref().is_some_and(|session| session.verification.state()
            == crate::reader_verification::Verification::Pending);
        if exit.intent.is_some() || !matches!(action, Action::Previous | Action::Next)
            || (!cache_first && !pending) || events.control.cancelled() { return; }
        let Some(book) = self.book() else { return; };
        if !book.owner.state.opened() || book.ui.panel != ReaderPanel::Page { return; }
        if before != Some(book.reader.info()) { return; }
        let page = book.owner.state.position_info(book.reader.info(), book.reader.selection().spines).page;
        let spines = book.reader.selection().spines.min(book.owner.state.readable_spines());
        let boundary = if action == Action::Next {
            page.page.wrapping_add(1) >= page.page_count
                && page.spine.wrapping_add(1) >= spines
        } else { page.page == 0 && page.spine == 0 };
        if boundary { return; }
        self.acknowledge_and_restart_image(home, ui, logical, newt_reader_ui::SlowWork::Loading, events.control, events.action);
        if pending {
            let _verification = events.action.scope(crate::reader_action::ActionStage::SourceSelect);
            if !self.finish_verification_image(home, ui, logical, events, true) {
                self.publish_notice_image(ui);
                return;
            }
        }
        match self.operate_action_image(home, ui, logical, events, action, false) {
            Ok(retried) => *exit = retried,
            Err(error) => if !events.control.cancelled() || events.control.timed_out() {
                self.open_failed(error);
            },
        }
    }

    // Keep Mark finished locals out of decide_reader_action on Hub builds;
    // tools/rust_open_stack.py caps both frames on X3 Hub images.
    #[cfg_attr(feature = "hub", inline(never))]
    fn finish_pending_mark_image(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>,
        logical: &mut Frame, events: &mut Events<'_, '_>, exit: &mut BookExit,
    ) {
        use newt_core::selection_authority::flag;
        if exit.intent != Some(ReaderUiIntent::MarkFinished) { return; }
        let before_digest = *self.selection.digest();
        // Capture the requested finish direction before prerequisite saves run:
        // a BookStep::Save lease on the last page can auto-finish and flip ui.finish.
        let requested_mark = if self.reader_ui.finish == newt_reader_ui::ReaderFinishRow::Undo {
            newt_core::reading_stats::StatsMark::NotFinished
        } else {
            newt_core::reading_stats::StatsMark::Finished
        };
        let pending = self.session.as_ref().is_some_and(|session|
            session.verification.state() == crate::reader_verification::Verification::Pending);
        // Capture explicit commit debt before verification runs: committing a
        // selection restores an empty store as a synthetic zero acknowledgement
        // (or loads an older checkpoint) without saving live progress or NWBR.
        let selection_commit_owed = self.selection.flags() & flag::COMMIT_OWED != 0;
        let accepted_open_owed = self.selection.flags() & flag::ACCEPTED_OPEN_OWED != 0;
        let needs_verify = pending
            || selection_commit_owed
            || self.session.as_ref().is_some_and(|session|
                session.verification.state() != crate::reader_verification::Verification::Verified);
        if pending {
            self.acknowledge_work_image(home, ui, logical, newt_reader_ui::SlowWork::Saving,
                events.control, events.action);
        }
        if needs_verify && !self.finish_verification_core(home, ui, logical, events, false, false) {
            let still_pending = self.session.as_ref().is_some_and(|session|
                session.verification.state() == crate::reader_verification::Verification::Pending);
            if self.reader_ui.notice == ReaderUiNotice::BookChanged {
                self.reader_ui.panel = ReaderPanel::Page;
                self.reader_ui.selected = 0;
            } else {
                self.selection.publish_selection_notice(&mut self.saves);
                self.reader_ui.notice = if still_pending {
                    ReaderUiNotice::FinishOpening
                } else if self.selection.flags() & flag::SAVE_FAILED != 0 {
                    ReaderUiNotice::FinishUnconfirmed
                } else {
                    ReaderUiNotice::FinishSaveFailed
                };
            }
            exit.intent = Some(ReaderUiIntent::Repaint);
            return;
        }
        if *self.selection.digest() != before_digest
            || self.reader_ui.notice == ReaderUiNotice::BookChanged
            || !self.opened() {
            if self.reader_ui.notice == ReaderUiNotice::BookChanged {
                self.reader_ui.panel = ReaderPanel::Page;
                self.reader_ui.selected = 0;
            }
            exit.intent = Some(ReaderUiIntent::Repaint);
            return;
        }
        let progress_owed = selection_commit_owed
            || accepted_open_owed
            || self.selection.flags() & flag::ACCEPTED_OPEN_OWED != 0
            || self.checkpoint.acknowledged_for(&before_digest).is_none()
            || self.checkpoint.page_unconfirmed()
            || self.saves.page_unconfirmed();
        if progress_owed && !self.keeps_saved_place() {
            match self.operate_image(home, ui, logical, events, None,
                Some(BookStep::Save), false, None, None) {
                Ok(saved) => {
                    self.observe_operation(&saved);
                    let settled = saved.statistics.checkpoint.progress
                        == crate::reader_book::checkpoint::Outcome::Verified
                        && saved.statistics.checkpoint.destination
                            != crate::reader_book::checkpoint::Outcome::Unconfirmed;
                    if !settled {
                        *exit = saved;
                        self.reader_ui.notice = ReaderUiNotice::FinishUnconfirmed;
                        exit.intent = Some(ReaderUiIntent::Repaint);
                        return;
                    }
                }
                Err(error) => {
                    self.open_failed(error);
                    exit.intent = Some(ReaderUiIntent::Repaint);
                    return;
                }
            }
        }
        match self.operate_image(home, ui, logical, events, None,
            Some(BookStep::MarkFinished(requested_mark)), false, None, None) {
            Ok(marked) => {
                // A cancelled block read during optional title work can revoke
                // the receipt after the action's normal exit check (#228).
                self.receipt_reload_owed |= events.control.cancelled();
                *exit = marked;
            }
            Err(error) => {
                self.open_failed(error);
                exit.intent = Some(ReaderUiIntent::Repaint);
            }
        }
    }
}
