// SPDX-License-Identifier: MIT
//! Frozen resume-picture publication over the existing frame and reader owners.
#![forbid(unsafe_code)]
use super::{Runtime, picture_native::PictureIo, picture_slot::Slot};
use crate::{app_image::{Application, Events, Home, PressState}, app_runtime::display,
    home_startup::CardPort, reader_action::{ActionStage, Trace}, reader_pages::ReaderPages};
use newt_c3_board::{Error as BoardError, Refresh, wake_role};
use newt_core::{app::Screen, frame::{self, Frame}, resume_picture::{Binding, Footer,
    FooterView, Load, Record, Save, FILE_BYTES}, zip_container::Status};
use newt_native_storage::chapter_cache::ChapterCacheStorage;
use newt_phased_reader::CachePresence;

impl Runtime {
    pub(super) fn picture_binding_image(&self) -> Option<Binding> {
        let saved = self.recovery.as_ref().map_or(&self.saved, |pending| pending.progress());
        if !self.selection.active() || saved.book != self.selection.book_id() { return None; }
        let model = saved.counting_model;
        if model != newt_core::progress::COUNTING_MODEL && (model != 0 || saved.locator.character != 0) {
            return None;
        }
        let settings = self.recovery.as_ref().map_or(self.settings, |pending| pending.settings);
        Some(Binding { book: *self.selection.digest(), anchor: saved.locator, settings,
            font_digest: *newt_reader_atlas::picture_digest(settings.font) })
    }

    #[inline(never)]
    pub(super) fn show_picture_image(&mut self, home: &mut Home<'_>,
        ui: &mut Application<'_>, logical: &mut Frame, events: &Events<'_, '_>,
    ) -> Result<bool, BoardError> {
        if ui.press != PressState::Accepted || ui.app.screen != Screen::EpubReading
            || !home.bus.board.display_ready() { return Ok(false); }
        let Some(binding) = self.picture_binding_image() else { return Ok(false); };
        #[cfg(all(feature = "dev-usb", not(feature = "a4")))]
        let heap = crate::reader_heap::Stage::start("picture_header");
        let (control, trace) = (&*events.control, events.action);
        let mut record = Record::default();
        let matches = home.with_storage_io(|_, io| {
            let mut native = PictureIo::new(io);
            Slot::new(&mut native, newt_native_io::cover::rename_replaces_destination())
                .header(&mut record) == Load::Shown && record.binding == binding
        }).unwrap_or(false);
        if !matches { return Ok(false); }
        // Pages cannot certify picture pixels. A cache miss needs the full
        // digest before layout anyway. Large hashes keep the working card.
        #[cfg(all(feature = "dev-usb", not(feature = "a4")))]
        let heap = heap.next("picture_verify");
        if !self.verify_picture_source_image(home, logical, events) || control.cancelled() {
            trace_picture(home, trace, "unverified", false, 0);
            return Ok(false);
        }
        #[cfg(all(feature = "dev-usb", not(feature = "a4")))]
        let _picture = heap.next("picture_load");
        let started = display::refresh_start(&mut home.bus.board);
        // The slot overwrites the frame Home uses for partial paints and capture.
        ui.home_refresh.invalidate();
        let mut footer = Footer::default();
        let loaded = home.with_storage_io(|_, io| {
            let mut native = PictureIo::new(io);
            Slot::new(&mut native, newt_native_io::cover::rename_replaces_destination())
                .load(&binding, logical, &mut footer)
        }).unwrap_or(Load::Unreadable);
        if loaded != Load::Shown {
            trace_picture(home, trace, loaded.name(), false, 0);
            return Ok(false);
        }
        if control.cancelled() { return Ok(false); }
        newt_reader_ui::render_reader_chrome(&newt_reader_ui::ReaderFooter {
            spine: footer.spine, page: footer.page, pages: footer.pages,
            overall_known: footer.overall_known, overall_percent: footer.overall_percent,
            section_label: Some(&footer.label),
        }, &ui.info, binding.settings, true, Some(logical));
        ui.home_cover.release();
        let orientation = binding.settings.orientation;
        ui.displayed.invalidate_touch(control);
        let inverse = ui.displayed.valid && ui.displayed.overlay;
        let full = !ui.displayed.valid || ui.displayed.grayscale
            || orientation != ui.displayed.orientation()
            || self.reading_refresh.needs_full(u32::from(binding.settings.refresh_pages));
        #[cfg(feature = "a4")]
        ui.displayed.compose_reading_frontlight(logical, orientation);
        frame::to_native_frame(logical,
            home.bus.board.frame()?.try_into().map_err(|_| BoardError::Length)?, orientation);
        let kickoff = {
            let _action = trace.scope(ActionStage::BlockingDisplay);
            wake_role!(Picture);
            if inverse { display::drive_from_inverse(&mut home.bus.board)?; }
            #[cfg(feature = "dev-usb")]
            let panels = Some(&mut *ui.panels);
            #[cfg(not(feature = "dev-usb"))]
            let panels = None;
            let refresh = if full && !inverse { Refresh::Full } else { Refresh::Fast };
            #[cfg(feature = "a4")]
            let refresh = if self.exact_picture_wake(&binding) && !control.cancelled()
                && !ui.displayed.frontlight.as_ref().is_some_and(|drawer| drawer.is_open())
                && ui.displayed.matches_wake(Some(Record::crc(logical)))
            { Refresh::ReadingWake } else { refresh };
            ui.displayed.run_refresh(&mut home.bus.board, control, orientation, refresh, |b| b.millis(), |board| {
                display::blocking_binary(board, panels, refresh, "resume-picture")
            })?
        };
        ui.displayed.completed(&mut home.bus.board, false, false, started, control, kickoff);
        self.picture.shown(ui.displayed.generation, logical);
        ui.press = if full || inverse { PressState::AnsweredCleanup } else { PressState::AnsweredFast };
        self.note_idle_paint(ui.app.screen, ui.displayed.generation, false, home.bus.board.millis());
        #[cfg(feature = "dev-usb")]
        {
            ui.runtime_lows.painted(ui.app.screen);
            self.wake.completed_paint(ui.app.screen, ui.displayed.generation);
            trace_picture(home, trace, "shown", full || inverse, ui.displayed.refresh_ms);
        }
        Ok(true)
    }

    #[inline(never)]
    pub(super) fn saved_chapter_cached_image<'name>(&mut self, home: &mut Home<'_>, present: &'name mut [u8; 69],
    ) -> Option<&'name [u8; 69]> {
        #[cfg(all(feature = "dev-usb", not(feature = "a4")))]
        let _heap = crate::reader_heap::Stage::start("cache");
        let binding = self.picture_binding_image()?;
        let session = self.session.as_deref_mut()?;
        let known = session.known_language();
        let prefer_map = binding.anchor.character >= newt_phased_reader::SEGMENT_HINT_CHARS
            || session.known_segmented();
        let mut found = None;
        let mut found_map = false;
        let hit = home.with_storage_io(|home, io| {
            let route = session.route.lend(&super::boot::NoCancel, super::millis);
            let mut native = home.card.port(io);
            if !route.index_present(&mut native, &binding.book) { return false; }
            let Ok(storage) = ChapterCacheStorage::lend(&mut session.pages, &mut native, &route)
                else { return false; };
            let mut pages = ReaderPages(storage);
            let mut hash = crate::reader_hash::PackageHasher::from_live_sdk();
            let mut probe = |language| {
                let matched = newt_phased_reader::cached_for_language_ordered(
                    binding.settings, &binding.book, binding.anchor.spine, &mut hash, language, prefer_map, &mut |name| {
                        if !pages.present(name, true) { return false; }
                        present.copy_from_slice(name);
                        true
                    });
                if let Some(is_map) = matched {
                    found_map = is_map;
                    true
                } else {
                    false
                }
            };
            found = if let Some(language) = known {
                probe(language).then_some(language)
            } else {
                newt_phased_reader::BookLanguage::ALL.into_iter().find(|&language| probe(language))
            };
            found.is_some()
        }).unwrap_or(false);
        if let Some(language) = found {
            session.note_language(language);
            session.note_segmented(found_map);
        }
        hit.then_some(present)
    }

    #[inline(never)]
    pub(super) fn save_picture_image(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>,
        logical: &mut Frame, events: &mut Events<'_, '_>,
    ) {
        if !self.saves.checkpoint_saved() || !self.opened() { return; }
        let Some(binding) = self.picture_binding_image() else { return; };
        let mut record = Record { binding, ..Record::default() };
        let Some(book) = self.book() else { return; };
        let info = book.reader.info();
        if book.owner.saved_place_is_inexact()
            || info.spine != record.binding.anchor.spine || info.char_start != record.binding.anchor.character {
            return;
        }
        let page = book.owner.state.position_info(book.reader.info(), book.reader.selection().spines).page;
        let section = book.reader.current_section();
        if !record.footer.assign(FooterView { spine: section.spine, page: page.page,
            pages: page.page_count, overall_known: page.overall_known,
            overall_percent: page.overall_percent, section_label: Some(section.label) }) { return; }
        #[cfg(all(feature = "dev-usb", not(feature = "a4")))]
        let heap = crate::reader_heap::Stage::start("picture_save");
        let started = home.bus.board.millis();
        // A stale picture's binding and footer still match; only its pixels changed.
        let holds = !self.picture.stale() && home.with_storage_io(|_, io| {
            let mut native = PictureIo::new(io);
            Slot::new(&mut native, newt_native_io::cover::rename_replaces_destination())
                .holds(&record.binding, &record.footer)
        }).unwrap_or(false);
        let result = if holds { Save::Same }
        else if self.compose_picture_image(home, ui, logical, events) {
            home.with_storage_io(|_, io| {
                let mut native = PictureIo::new(io);
                Slot::new(&mut native, newt_native_io::cover::rename_replaces_destination())
                    .write(&mut record, logical)
            }).unwrap_or(Save::Failed)
        } else { Save::Failed };
        #[cfg(all(feature = "dev-usb", not(feature = "a4")))]
        heap.finish_as(match result {
            Save::Written => "picture_save",
            Save::Same => "picture_same",
            Save::Failed => "picture_failed",
        });
        if result == Save::Written { self.picture.written(); }
        #[cfg(feature = "dev-usb")]
        let _ = crate::app_runtime::trace::row(&home.bus.log, 96, format_args!(
            "Reader picture save: result={} ms={} bytes={}\n", result as u8,
            home.bus.board.millis().wrapping_sub(started),
            if result == Save::Written { FILE_BYTES } else { 0 }));
        #[cfg(not(feature = "dev-usb"))]
        let _ = (started, result, FILE_BYTES);
    }

    // A changed ready frame is only a miss on the cached picture's own page.
    #[cfg(feature = "dev-usb")]
    #[inline(never)]
    pub(super) fn trace_picture_miss_image(&self, home: &mut Home<'_>) {
        let Some(book) = self.book().filter(|book| book.owner.state.opened()) else { return; };
        let page = book.owner.state.position_info(book.reader.info(), book.reader.selection().spines).page;
        let mut record = Record::default();
        let matches = home.with_storage_io(|_, io| {
            let mut native = PictureIo::new(io);
            Slot::new(&mut native, newt_native_io::cover::rename_replaces_destination())
                .header(&mut record) == Load::Shown
                && record.footer.spine == page.spine && record.footer.page == page.page
        }).unwrap_or(false);
        if matches {
            let _ = crate::app_runtime::trace::row(&home.bus.log, 96, format_args!(
                "Reader picture miss: spine={} page={}\n", page.spine, page.page));
        }
    }

    #[inline(never)]
    fn compose_picture_image(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>,
        logical: &mut Frame, events: &mut Events<'_, '_>,
    ) -> bool {
        let previous = core::mem::take(&mut self.reader_ui);
        let previous_result = self.checkpoint.result();
        let bare = BareReaderUi { runtime: self, previous, previous_result };
        if bare.runtime.operate_image(home, ui, logical, events, None, None, true, None, None).is_err()
            || bare.runtime.status() != Status::Ok { return false; }
        let Ok(staged) = home.bus.board.frame() else { return false; };
        if staged.len() != logical.len() { return false; }
        for (out, byte) in logical.iter_mut().zip(staged) {
            *out = *byte;
        }
        true
    }
}

/// The normal compositor temporarily sees the next open's bare page state.
/// Restore the live menu/notice state on every exit, including host unwind.
struct BareReaderUi<'a> {
    runtime: &'a mut Runtime,
    previous: newt_reader_ui::ReaderUiState,
    previous_result: crate::reader_book::checkpoint::CheckpointResult,
}
impl Drop for BareReaderUi<'_> {
    fn drop(&mut self) {
        self.runtime.reader_ui = self.previous;
        self.runtime.checkpoint.observe(self.previous_result);
    }
}

#[inline(never)]
fn trace_picture(home: &mut Home<'_>, trace: Trace<'_>, result: &str, cleanup: bool, refresh_ms: u32) {
    #[cfg(feature = "dev-usb")]
    if let Some(elapsed) = trace.since(home.bus.board.micros()) {
        let _ = crate::app_runtime::trace::row(&home.bus.log, 96, format_args!(
            "Reader picture: result={} us={} refresh_ms={} cleanup={}\n",
            result, elapsed, refresh_ms, u8::from(cleanup)));
    }
    #[cfg(not(feature = "dev-usb"))]
    let _ = (home, trace, result, cleanup, refresh_ms);
}
