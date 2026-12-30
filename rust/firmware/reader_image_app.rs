// SPDX-License-Identifier: MIT
//! Application view of the actual persistent reader; physical operations stay
//! in the sibling helpers and every observation borrows the existing owners.
#![forbid(unsafe_code)]
use super::{ReaderBacking, Runtime};
use crate::{
    app_image::{Application, Events, Home, HomeView, Reader, ReaderFacts},
    dev_usb::Diagnostics,
    reader_book::BookStep,
    reader_verification::Verification,
    rest_app::Work,
    retained_runtime::record::BootSnapshot,
};
use newt_c3_board::{Error, wake_role};
use newt_core::{
    app::Screen,
    frame::Frame,
    selection_authority::flag,
    preferences::ViewSettings,
    save_notice::SaveOutcome,
    zip_container::Status,
};
#[cfg(feature = "dev-usb")]
use newt_core::app::Action;

impl Reader for Runtime {
    fn boot(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>, boot: &BootSnapshot,
        _logical: &mut Frame, trace: crate::reader_action::Trace<'_>,
    ) -> bool {
        self.boot_restore(home, ui, boot, trace)
    }

    fn open_boot(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>, logical: &mut Frame,
        events: &mut Events<'_, '_>,
    ) {
        self.open_boot_image(home, ui, logical, events);
    }

    fn work(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>, work: Work,
        logical: &mut Frame, events: &mut Events<'_, '_>,
    ) -> bool {
        self.work_image(home, ui, work, logical, events)
    }

    #[inline(never)]
    fn publish_accepted_open(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>, logical: &mut Frame,
        events: &mut Events<'_, '_>,
    ) {
        if !core::mem::take(&mut self.accept_open)
            || !self.opened() || self.selection.flags() & flag::ACCEPTED_OPEN_OWED == 0
        {
            return;
        }
        let Events { queue, control, task, action: trace } = events;
        control.with_book_open(super::millis(), |control, _| {
            if control.cancelled() { return; }
            let mut events = Events { queue, control, action: *trace, task: task.reborrow() };
            if let Ok(exit) = self.operate_image(home, ui, logical, &mut events, None,
                Some(BookStep::Save), false, None, None)
            {
                self.observe_operation(&exit);
            }
        });
        self.publish_notice_image(ui);
        self.update_home_image(home, events.action);
    }

    fn paint(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>, logical: &mut Frame,
        events: &mut Events<'_, '_>, force: bool,
    ) -> Result<bool, Error> {
        let painted = self.paint_image(home, ui, logical, events, force);
        #[cfg(all(feature = "dev-usb", not(target_os = "none")))]
        if matches!(painted, Ok(true)) && ui.app.screen == Screen::EpubReading
            && let Some(book) = self.book()
        {
            let page = book.reader.info();
            let _ = crate::app_runtime::trace::row(&mut home.bus.log, 96, format_args!(
                "Reader page: spine={} page={} count={} character={}\n",
                page.spine, page.page, page.page_count, page.char_start,
            ));
        }
        painted
    }

    fn home_view(&mut self, home: &mut Home<'_>) -> HomeView<'_> {
        self.resolve_home(home);
        self.home_facts()
    }

    fn select_touch_row(&mut self, index: u8) -> bool {
        let ready = self.opened();
        if self.reader_ui.panel != newt_reader_ui::ReaderPanel::Chapters {
            return newt_reader_ui::select_overlay_row(&mut self.reader_ui, ready, None, index);
        }
        let mut selected = self.reader_ui;
        if self.with_touch_chapters(|menu| newt_reader_ui::select_overlay_row(&mut selected, ready, Some(&menu), index))
            != Some(true)
        {
            return false;
        }
        self.reader_ui.selected = selected.selected;
        true
    }

    fn panel(&self) -> newt_reader_ui::ReaderPanel { self.reader_ui.panel }

    fn has_saved_place(&self) -> bool { self.saved.book != 0 }

    fn facts(&self) -> ReaderFacts {
        let (opened, spine, character, book) = match self.reading() {
            Some(reading) => {
                let page = reading.page;
                // DEV uses the active selection's identity, as UsbDevice;
                // an unselected owner retains its own actual progress identity.
                let identity = if !reading.has_progress { 0 }
                    else if self.selection.active() { self.selection.book_id() }
                    else { reading.tracker.snapshot(0).book };
                (reading.opened, page.spine, page.char_start, identity)
            }
            // Frozen pageInfo() without either storage owner is the empty
            // page, while the distinct actual status scalar remains intact.
            None => (false, 0, 0, 0),
        };
        ReaderFacts { status: self.status() as u32, opened, progress_ready: self.progress_ready(),
            spine, character, book, reopen_owed: self.reopen_owed() }
    }

    fn diagnostics(&self, out: &mut Diagnostics) {
        out.available = self.wake.available;
        out.reset = self.wake.reset;
        out.cause = self.wake.cause;
        out.record = u32::from(self.wake.record);
        out.requested = u32::from(self.wake.requested);
        out.restored = self.wake.restored;
        out.checkpoint_saved = self.wake.checkpoint_saved;
        out.book = self.wake.book;
        out.spine = self.wake.spine;
        out.character = self.wake.character;
        out.first_input = u32::from(self.wake.first_physical.action);
        let facts = self.facts();
        out.reader_status = facts.status;
        out.reader_open = facts.opened;
        out.progress_ready = facts.progress_ready;
        out.actual_spine = facts.spine;
        out.actual_character = facts.character;
    }

    // The loop's foreground work does not hold the idle reader's workspace.
    #[cfg_attr(feature = "hub", inline(never))]
    fn idle(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>, logical: &mut Frame,
        events: &mut Events<'_, '_>,
    ) -> (bool, u32) {
        let mut delay = if ui.app.screen == Screen::EpubReading { 10 } else { 1 };
        let repaint = self.idle_image(home, ui, logical, events, &mut delay);
        (repaint, delay)
    }

    fn save_exit(&mut self, home: &mut Home<'_>, now: u32, trace: crate::reader_action::Trace<'_>) -> SaveOutcome {
        Runtime::save_exit(self, home, now, trace)
    }

    fn close_source(&mut self, home: &mut Home<'_>) -> Result<(), Error> {
        self.close_runtime(home)
    }

    #[cfg(all(feature = "a4", feature = "hub"))]
    fn finish_hub_sync(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>, logical: &mut Frame,
        events: &mut Events<'_, '_>, result: newt_core::update_mode_request::HubSyncResult,
    ) {
        self.finish_hub_sync_image(home, ui, logical, events, result);
    }

    fn preferences_result(&mut self, saved: bool, settings: ViewSettings) {
        self.saves.set_reader_preference_unavailable(!saved);
        if !saved && settings == self.settings { return; }
        self.settings = settings;
        self.reader_ui.draft = settings;
        if let Some(pending) = self.recovery.as_mut() {
            if pending.settings.page_layout() != settings.page_layout() {
                pending.policy = newt_reader_ui::RestorePolicy::Validated;
            }
            pending.settings = settings;
        }
        self.standalone_status = Status::NotFound;
        self.restore_failure = newt_reader_ui::RestoreFailure::None;
        if let Some(memory) = self.memory.external_mut() {
            memory.lend(|memory| {
                let runtime = &mut *memory.runtime;
                runtime.owner.settings_committed(&mut runtime.reader, settings);
            });
        }
        self.memory = ReaderBacking::Closed;
    }

    fn same_books(&mut self, io: &newt_native_io::UiIo, kept: &[u8], copy: &[u8]) -> bool {
        super::same_books(io, kept, copy)
    }

    fn purge_cache(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>) -> bool {
        self.purge_cache_image(home, ui)
    }

    fn settle_press(&mut self, cleanup: bool) { self.reading_refresh.painted(cleanup); }

    fn finish_sleep(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>, logical: &mut Frame,
        events: &mut Events<'_, '_>, now: u32, wake_requested: &dyn Fn() -> bool,
    ) -> bool {
        self.finish_sleep_image(home, ui, logical, events, now, wake_requested)
    }

    fn prepare_sleep(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>, logical: &mut Frame,
        events: &mut Events<'_, '_>, wake_requested: &dyn Fn() -> bool,
    ) -> crate::app_power::PreparedSleep {
        Runtime::prepare_sleep(self, home, ui, logical, events, wake_requested)
    }

    fn cancel_sleep(&mut self, home: &mut Home<'_>, now: u32) { Runtime::cancel_sleep(self, home, now); }

    fn note_input(&mut self, now: u32) {
        self.note_idle_input(now);
    }

    fn note_paint(&mut self, screen: Screen, generation: u32, includes_cover: bool, now: u32) {
        self.note_idle_paint(screen, generation, includes_cover, now);
    }

    fn library_cover_state(&self) -> crate::reader_image::cover_idle::ShelfCoverState {
        let mut state = self.idle.library_state();
        state.cover_generation = self.cover_generation;
        state
    }

    fn note_library_paint(&mut self, view: u32, any_making: bool, now: u32) {
        self.idle.painted_library(view, any_making, now);
    }

    #[cfg(feature = "dev-usb")]
    fn consumed_input(&mut self, physical: bool, button: u8, action: Action, now: u32,
        before: Screen, after: Screen, reader_was_open: bool,
    ) {
        use crate::retained_runtime::wake::InputSource;
        self.wake.consumed_input(if physical { InputSource::Physical } else { InputSource::Usb },
            button, action, now, before, after, reader_was_open);
    }

    #[cfg(feature = "dev-usb")]
    fn completed_paint(&mut self, screen: Screen, generation: u32) {
        self.wake.completed_paint(screen, generation);
    }
}

impl Runtime {
    /// Home's view without its owed lookup: the idle cover job asks on every pass.
    pub(super) fn home_facts(&mut self) -> HomeView<'_> {
        self.projection.status(&self.selection, &self.saves, self.progress_ready());
        let verified = self.selection.selection_verified(&mut || match self.session.as_ref() {
            // Frozen sourceVerified() explicitly accepts the absent session;
            // an existing session must attest its actual bound source.
            None => true,
            Some(session) => session.verification.state() == Verification::Verified
                && self.source.as_ref().is_some_and(|source| source.bound()),
        });
        let cover_generation = self.cover_generation();
        let data = self.projection.view(&self.selection, false);
        HomeView {
            cover_eligible: self.selection.active() && verified
                && data.flags & newt_stage_home::CARD_FLAGS == 0,
            data,
            identity: self.selection.active().then(|| self.selection.identity()),
            cover_generation,
        }
    }

    /// All actual working-frame call sites share one notification boundary.
    pub(super) fn acknowledge_work_image(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>,
        logical: &mut Frame, work: newt_reader_ui::SlowWork,
        control: &newt_input_policy::UiControl<'_>, trace: crate::reader_action::Trace<'_>,
    ) -> bool {
        let painted = {
            wake_role!(Working(work));
            match ui.acknowledge_reader_work(home, work, self.settings, logical, control, trace) {
                Ok(painted) => painted,
                Err(_) => crate::app_power::stop(),
            }
        };
        if painted {
            self.note_idle_paint(ui.app.screen, ui.displayed.generation, false, home.bus.board.millis());
            #[cfg(feature = "dev-usb")]
            self.wake.completed_paint(ui.app.screen, ui.displayed.generation);
        }
        painted
    }

    /// Acknowledge foreground work and, once its frame is up, give the work a
    /// fresh open budget.
    #[inline(never)]
    pub(super) fn acknowledge_and_restart_image(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>,
        logical: &mut Frame, work: newt_reader_ui::SlowWork,
        control: &newt_input_policy::UiControl<'_>, trace: crate::reader_action::Trace<'_>,
    ) {
        if self.acknowledge_work_image(home, ui, logical, work, control, trace) {
            control.restart(super::millis());
        }
    }
}
