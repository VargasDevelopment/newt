// SPDX-License-Identifier: MIT
//! Publish physical reader and sleep composition through W1's display receipt.
use super::*;
use crate::{app_image::{Application, Events, Home, PressState},
    reader_book::{self, BookStep}, app_runtime::display};
use newt_core::{app::Screen, frame::{self, Frame}, preferences::Orientation};
use newt_c3_board::{Error, Refresh, grayscale::{GrayEncoding, GrayMode, GrayPlane}, wake_mark, wake_role};
use newt_device_ui::{HomePlane, HomeStyle, SleepExtras};

impl Runtime {
    pub(super) fn with_touch_chapters<T>(&self, read: impl FnOnce(newt_phased_reader::ChapterMenuView<'_>) -> T) -> Option<T> {
        if let Some(book) = self.book() {
            return Some(read(book.reader.chapter_menu()));
        }
        #[cfg(feature = "embedded-sample")]
        if let Some(sample) = self.memory.sample() {
            return Some(read(sample.view().reader.chapter_menu()));
        }
        None
    }

    #[cfg(feature = "a4")]
    fn ordinary_page(&self, shown: &display::DisplayReceipt) -> bool {
        self.opened() && self.reader_ui.panel == newt_reader_ui::ReaderPanel::Page
            && !shown.frontlight.as_ref().is_some_and(|drawer| drawer.is_open())
    }

    #[cfg(feature = "a4")]
    fn stage_reader_targets(&self, shown: &mut display::DisplayReceipt) {
        let ordinary = self.ordinary_page(shown);
        let Some(touch) = shown.touch.get() else { return; };
        let screen = newt_reader_ui::reader_screen(self.settings);
        let ready = self.opened();
        if ordinary {
            newt_reader_ui::page_tap_targets(touch.stage_page(screen));
            return;
        }
        let targets = touch.stage(screen);
        if self.reader_ui.panel != newt_reader_ui::ReaderPanel::Chapters
            || self.with_touch_chapters(|menu| {
                newt_reader_ui::reader_hit_targets(&self.reader_ui, ready, Some(&menu), targets);
            }).is_none()
        {
            newt_reader_ui::reader_hit_targets(&self.reader_ui, ready, None, targets);
        }
    }

    pub(super) fn paint_image(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>,
        logical: &mut Frame, events: &mut Events<'_, '_>, force: bool,
    ) -> Result<bool, Error> {
        self.reader_ui.modality = ui.modality();
        if !ui.displayed.touch.get().is_some_and(|touch| touch.held()) {
            ui.displayed.invalidate_touch(events.control);
        }
        let composed = core::mem::take(&mut ui.displayed.composed);
        if ui.app.screen == Screen::Sleeping { return self.paint_sleep_image(home, ui, logical, events); }
        if !matches!(ui.app.screen, Screen::EpubReading | Screen::Reading) { return Ok(false); }
        // A queued Back can release the book before its first paint.
        #[cfg(all(feature = "dev-usb", not(feature = "a4")))]
        let _steady = (core::mem::take(&mut self.first_paint) && self.memory.external().is_some() && self.opened())
            .then(|| crate::reader_heap::Stage::start("steady"));
        let started = display::refresh_start(&mut home.bus.board);
        let composition = display::Composition::new(events.action);
        if self.memory.has_sample() {
            #[cfg(feature = "embedded-sample")]
            if let Err(status) = self.compose_sample_image(ui, logical, millis()) {
                self.open_failed(reader_book::BookFailure::Open(status));
                self.paint_unavailable(ui, logical);
            }
        } else if self.memory.is_closed() {
            self.paint_unavailable(ui, logical);
        } else {
            // The boot's open already composed this page (#106).
            let operated = if composed { self.checkpoint.begin_operation(); Ok(()) }
            else {
                self.operate_image(home, ui, logical, events, None, None, true, None, None)
                    .map(|exit| self.observe_operation(&exit))
            };
            match operated {
                // Copy out the logical pixels before encoding into the same SDK buffer.
                Ok(()) => {
                    for (out, byte) in logical.iter_mut().zip(home.bus.board.frame()?) {
                        *out = *byte;
                    }
                }
                Err(error) => {
                    self.open_failed(error);
                    self.publish_notice_image(ui);
                    self.paint_unavailable(ui, logical);
                }
            }
        }
        let orientation = self.settings.orientation;
        #[cfg(all(feature = "a4", feature = "hub"))]
        ui.set_hub_prompt(home, matches!(self.reader_ui.panel,
            newt_reader_ui::ReaderPanel::Offer | newt_reader_ui::ReaderPanel::OfferMissing
            | newt_reader_ui::ReaderPanel::StayUnconfirmed | newt_reader_ui::ReaderPanel::Syncing));
        let full = force || !ui.displayed.valid || ui.displayed.grayscale
            || ui.displayed.orientation() != orientation
            || self.reading_refresh.needs_full(u32::from(self.settings.refresh_pages));
        #[cfg(feature = "a4")]
        self.stage_reader_targets(&mut ui.displayed);
        ui.displayed.publish_touch(events.control);
        let native = home.bus.board.frame()?.try_into().map_err(|_| Error::Length)?;
        #[cfg(all(feature = "a4", feature = "hub"))]
        let show_light = !ui.displayed.hub_prompt;
        #[cfg(all(feature = "a4", not(feature = "hub")))]
        let show_light = true;
        #[cfg(feature = "a4")]
        if show_light {
            ui.displayed.compose_reading_frontlight(logical, orientation);
        }
        frame::to_native_frame(logical, native, orientation);
        drop(composition);
        let inverse = ui.displayed.valid && ui.displayed.overlay;
        let check = self.picture.check(ui.displayed.generation, logical);
        wake_mark!(PictureCheck, check as u16);
        #[cfg(feature = "dev-usb")]
        if check == newt_core::resume_picture::Check::Differs { self.trace_picture_miss_image(home); }
        #[cfg(feature = "a4")]
        let page = (ui.app.screen == Screen::EpubReading && self.ordinary_page(&ui.displayed))
            .then(|| newt_core::resume_picture::Record::crc(logical));
        let covered = check == newt_core::resume_picture::Check::Covered;
        if !covered {
            let kickoff = {
                let _display = events.action.scope(crate::reader_action::ActionStage::BlockingDisplay);
                wake_role!(Page);
                if inverse { display::drive_from_inverse(&mut home.bus.board)?; }
                let refresh = if full && !inverse { Refresh::Full } else { Refresh::Fast };
                #[cfg(feature = "a4")]
                let refresh = if ui.displayed.matches_wake(page)
                    && check == newt_core::resume_picture::Check::None && self.exact_reading_wake()
                { Refresh::ReadingWake } else { refresh };
                #[cfg(feature = "dev-usb")]
                let panels = Some(&mut *ui.panels);
                #[cfg(not(feature = "dev-usb"))]
                let panels = None;
                ui.displayed.run_refresh(&mut home.bus.board, events.control, orientation, refresh, |b| b.millis(), |board| {
                    display::blocking_binary(board, panels, refresh, "reader")
                })?
            };
            #[cfg(feature = "a4")]
            ui.collect_page_turn(events);
            ui.displayed.completed(&mut home.bus.board, false, false, started, events.control, kickoff);
        } else {
            #[cfg(feature = "a4")]
            ui.collect_page_turn(events);
            ui.displayed.completed_covered(&mut home.bus.board, orientation, started, events.control);
        }
        #[cfg(feature = "a4")]
        if let Some(crc) = page { ui.displayed.reading_frame = display::ReadingFrame::Page(crc); }
        self.reader_ui.note_page_painted(self.opened(), millis());
        #[cfg(feature = "hub")]
        {
            let now = home.bus.board.millis();
            self.hub.note_page_painted(
                ui.app.screen == Screen::EpubReading
                    && self.opened()
                    && self.reader_ui.panel == newt_reader_ui::ReaderPanel::Page
                    && newt_reader_ui::is_hub_sync_notice(self.reader_ui.notice),
                now,
            );
            if self.hub.take_return_page_timing() {
                let _ = core::fmt::Write::write_fmt(
                    &mut home.bus.log,
                    format_args!("Newt Hub timing: return_page_drawn {}\n", now),
                );
            }
        }
        if ui.press == PressState::Accepted {
            ui.press = if full || inverse { PressState::AnsweredCleanup } else { PressState::AnsweredFast };
        } else if !covered { self.reading_refresh.painted(full || inverse); }
        ui.home_refresh.invalidate();
        ui.home_cover.release();
        #[cfg(feature = "dev-usb")]
        ui.runtime_lows.painted(ui.app.screen);
        Ok(true)
    }

    fn paint_unavailable(&mut self, ui: &Application<'_>, logical: &mut Frame) {
        wake_mark!(Composed, 0);
        #[cfg(feature = "embedded-sample")]
        if self.memory.has_sample() {
            self.compose_sample_unavailable(ui, logical);
            return;
        }
        if let Some(memory) = self.memory.external_mut() {
            memory.lend(|loan|{
                let book = &*loan.runtime;
                newt_reader_ui::compose_reader_ui(&book.reader, &book.owner.state, &self.reader_ui,
                    self.settings, &ui.info, &self.saved, false, logical,
                    book.owner.chapter_failure(), book.owner.last_chapter_failure(), None);
            });
        } else {
            newt_reader_ui::compose_unavailable_reader_ui(&self.reader_ui, self.settings,
                &ui.info, &self.saved, logical, None);
        }
    }

    fn paint_sleep_image(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>,
        logical: &mut Frame, events: &mut Events<'_, '_>,
    ) -> Result<bool, Error> {
        #[cfg(feature = "a4")]
        let previous = core::mem::take(&mut ui.displayed.reading_frame);
        #[cfg(not(feature = "hub"))]
        let extras = self.sleep_extras_image(home, ui);
        #[cfg(feature = "hub")]
        let extras = self.sleep_extras_image(home, ui, logical);
        // Before the panel starts: the lookup reads the card.
        self.resolve_home(home);
        let started = display::refresh_start(&mut home.bus.board);
        let mut kickoff = None;
        if home.bus.board.gray_encoding(GrayMode::Direct)? == GrayEncoding::AbsolutePlanes
            && home.bus.board.gray_base(GrayMode::Direct, false, Refresh::Full, false)? {
            let book_painted = self.opened()
                && ui.app.resume_screen == Screen::EpubReading;
            self.sleep_plane(home, ui, logical, events, &extras, HomePlane::Lsb)?;
            let orientation = self.sleep_orientation(ui);
            frame::to_native_selectors(logical, home.bus.board.frame()?.try_into().map_err(|_| Error::Length)?, orientation);
            if display::allow_gray_io(home.bus.board.gray_copy_frame(GrayPlane::Lsb))? {
                self.sleep_plane(home, ui, logical, events, &extras, HomePlane::Msb)?;
                if !book_painted || self.opened() {
                    frame::to_native_selectors(logical, home.bus.board.frame()?.try_into().map_err(|_| Error::Length)?, orientation);
                    if display::allow_gray_io(home.bus.board.gray_copy_frame(GrayPlane::Msb))? {
                        kickoff = ui.displayed.try_refresh(
                            &mut home.bus.board, events.control, orientation, Refresh::Full, |b| b.millis(),
                            |_, board| display::allow_gray_io(board.gray_display()),
                        )?;
                    }
                }
            }
        }
        let gray = kickoff.is_some();
        let kickoff = match kickoff {
            Some(k) => k,
            None => {
                self.sleep_plane(home, ui, logical, events, &extras, HomePlane::Monochrome)?;
                let orientation = self.sleep_orientation(ui);
                frame::to_native_frame(logical, home.bus.board.frame()?.try_into().map_err(|_| Error::Length)?, orientation);
                #[cfg(feature = "dev-usb")]
                let panels = Some(&mut *ui.panels);
                #[cfg(not(feature = "dev-usb"))]
                let panels = None;
                ui.displayed.run_refresh(&mut home.bus.board, events.control, orientation, Refresh::Full, |b| b.millis(), |board| {
                    display::blocking_binary(board, panels, Refresh::Full, "sleep-fallback")
                })?
            }
        };
        ui.displayed.completed(&mut home.bus.board, gray, false, started, events.control, kickoff);
        #[cfg(feature = "a4")]
        if gray && self.opened() && ui.app.resume_screen == Screen::EpubReading
            && let display::ReadingFrame::Page(crc) = previous
        {
            ui.displayed.reading_frame = display::ReadingFrame::Sleep(crc);
        }
        ui.ui_refresh.painted(true);
        ui.home_refresh.invalidate();
        Ok(true)
    }

    fn sleep_orientation(&self, ui: &Application<'_>) -> Orientation {
        if ui.app.resume_screen == Screen::EpubReading && self.opened() {
            self.settings.orientation
        } else { Orientation::Portrait }
    }

    fn sleep_plane(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>, logical: &mut Frame,
        events: &mut Events<'_, '_>, extras: &SleepExtras, plane: HomePlane,
    ) -> Result<(), Error> {
        #[cfg(feature = "embedded-sample")]
        if ui.app.resume_screen == Screen::EpubReading && self.opened() && self.memory.has_sample() {
            match self.compose_sample_backdrop(ui, logical, millis()) {
                Ok(true) => {
                    let g = newt_core::preferences::geometry(self.settings);
                    if let Some(memory) = self.memory.sample_mut() {
                        memory.with_layout_scratch(|scratch|
                            newt_device_ui::frost_sleep_backdrop_in_place(logical, scratch, g, plane))
                            .map_err(|_| Error::Length)?;
                    }
                    let data = self.projection.view(&self.selection, true);
                    let selector = plane != HomePlane::Monochrome;
                    newt_device_ui::render_sleep_ui(&ui.info, Some(logical), g, selector);
                    newt_device_ui::render_sleep_extras(&ui.info, extras, &data, Some(logical), g, selector);
                    if newt_device_ui::sleep_inverted(extras) { for byte in logical { *byte = !*byte; } }
                    return Ok(());
                }
                Ok(false) => {}
                Err(status) => self.open_failed(reader_book::BookFailure::Open(status)),
            }
        }
        if ui.app.resume_screen == Screen::EpubReading
            && self.opened() && !self.memory.has_sample() {
            match self.operate_image(home, ui, logical, events, None, Some(BookStep::Sleep(plane)), false, None, Some(extras)) {
                Ok(exit) => {
                    self.observe_operation(&exit);
                    for (out, byte) in logical.iter_mut().zip(home.bus.board.frame()?) { *out = !*byte; }
                    return Ok(());
                }
                Err(error) => self.open_failed(error),
            }
        }
        let mut data = self.projection.view(&self.selection, true);
        let marker = home.clock.begin_paint();
        data.clock = home.clock.shown(marker);
        let mut state = ui.app;
        state.screen = Screen::Home;
        let g = newt_core::preferences::geometry(newt_core::preferences::ViewSettings {
            orientation: Orientation::Portrait, ..self.settings });
        newt_device_ui::render_home(&state, &newt_device_ui::HeaderInfo {
            battery_known: ui.info.battery_known, battery_percent: ui.info.battery_percent },
            &data, HomePlane::Monochrome, Some(logical), &HomeStyle::for_modality(ui.modality()), None);
        match &mut self.memory {
            #[cfg(feature = "embedded-sample")]
            ReaderBacking::Sample(memory) => memory.with_layout_scratch(|scratch|
                newt_device_ui::frost_sleep_backdrop_in_place(logical, scratch, g, plane))
                .map_err(|_| Error::Length)?,
            ReaderBacking::External(memory) => memory.lend(|memory| memory.storage.with_frame_scratch(|scratch|
                newt_device_ui::frost_sleep_backdrop_in_place(logical, scratch, g, plane)))
                .map_err(|_| Error::Length)?.map_err(|_| Error::Length)?,
            ReaderBacking::Closed | ReaderBacking::Interrupted => {
                let target = home.bus.board.frame()?.try_into().map_err(|_| Error::Length)?;
                newt_system_ui::frost_sleep_backdrop(Some(logical), Some(target), g, plane);
                logical.copy_from_slice(home.bus.board.frame()?);
            }
        }
        let selector = plane != HomePlane::Monochrome;
        newt_device_ui::render_sleep_ui(&ui.info, Some(logical), g, selector);
        newt_device_ui::render_sleep_extras(&ui.info, extras, &data, Some(logical), g, selector);
        if newt_device_ui::sleep_inverted(extras) { for byte in logical { *byte = !*byte; } }
        Ok(())
    }

    /// `frame` holds the other Newts' months until the picture is drawn.
    fn sleep_extras_image(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>,
        #[cfg(feature = "hub")] frame: &mut Frame,
    ) -> SleepExtras {
        let choices = home.clock.sleep_screen();
        let zone = home.clock.zone();
        let mut utc = 0;
        let today = crate::stats_clock::read_stats_session_clock(&mut home.bus.board, zone, Some(&mut utc));
        ui.info.hat = newt_device_ui::HolidayHat::chosen(today, home.clock.holiday_outfits());
        let mut extras = SleepExtras { progress: choices.progress, ..SleepExtras::default() };
        if choices.week || choices.habit {
            let now = millis();
            #[cfg(feature = "hub")]
            let mut unsaved = 0;
            let _ = self.with_store(home, |this, store| {
                newt_core::reading_stats_service::read_sleep_stats(store, today,
                    newt_core::reading_stats_service::SleepScreenChoices { week: choices.week, habit: choices.habit },
                    |ledger| {
                        let Some(memory) = this.memory.external_mut() else { return 0; };
                        let verified = this.selection.active() && this.session.as_ref().is_none_or(|session|
                            session.verification.state() == crate::reader_verification::Verification::Verified);
                        memory.lend(|loan| {
                        let book = &*loan.runtime;
                        let stats = reader_book::stats_book(&this.checkpoint, this.selection.digest(), verified,
                            &book.owner, &book.reader);
                        let seconds = newt_core::reading_stats_live::unsaved_stats_seconds(ledger, today, utc, now,
                            false, zone, stats.as_ref(), &book.owner.tracker, this.statistics.fold_owed);
                        #[cfg(feature = "hub")]
                        { unsaved = seconds; }
                        seconds
                        })
                    }, &mut extras);
            });
            #[cfg(feature = "hub")]
            if choices.habit && let Some(identity) = crate::hub_keys::public_identity(&mut home.nvs) {
                let _ = self.with_store_io(home, |_, store, io, _, _| {
                    use newt_native_storage::{hub_stats::months, reading_state::StateFacts};
                    months::load(&mut io.port(), &mut StateFacts::new(), frame);
                    // The reading habit over every Newt. The week stays this reader's own.
                    let peers = newt_core::reading_stats::peer::Overlay::new(frame, &identity.collection, today);
                    if let Some(habit) = peers.sleep_habit(store, unsaved) { extras.habit = habit; }
                });
            }
        }
        extras
    }
}
