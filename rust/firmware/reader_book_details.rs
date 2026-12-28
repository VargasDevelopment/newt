// SPDX-License-Identifier: MIT
//! One bounded Book details visit (inspection and removal), with no live
//! descriptor between decisions. Source identity and Book stats live in
//! `reader_book_identity.rs` and `reader_book_stats.rs`.
#[path = "reader_book_identity.rs"]
mod identity;
#[path = "reader_book_stats.rs"]
mod stats;

pub use stats::{BookStatsIntent, BookStatsPaint, BookStatsVisit};
pub(crate) use stats::paint_book_stats;

use identity::fingerprint;
use super::{
    BOOK_PATH_BYTES, ReaderBacking, ReaderCheckpoint, Runtime, YieldCadence, book_path,
    cover_producer::io::{Control, Files, Source},
    millis,
};
use crate::{app_image::{Application, Events, Home}, rest_app::VisitState};
use core::ffi::CStr;
use newt_core::{admission::EXTERNAL_MAX_BYTES, frame::Frame, xml_session::SourcePolicy};
use newt_input_policy::native::UiQueue;
use newt_library_current::{Name, library_name_file};
use newt_library_current_ui::Details;
use newt_native_io::{LibraryFiles, UiIo, cover::Facts};
use newt_sdk_heap::Fixed;

pub struct Book {
    pub page: Details,
    name: Name,
    pub mount: u16,
    facts: Facts,
    fingerprint: [u8; 32],
    pub stats: Option<BookStatsVisit>,
    #[cfg(feature = "dev-usb")]
    pub stats_back_mark: bool,
}

/// `release` clears the card's records of the book just before its file goes;
/// false keeps the file.
enum Request<'a> { Inspect, Remove { release: &'a mut dyn FnMut() -> bool } }

struct Stop<'a, 'q> {
    queue: &'a UiQueue<'q>,
    cadence: YieldCadence,
    started: u32,
}
impl Control for Stop<'_, '_> {
    // The lift following an A4 hold can still be in the panel queue.
    fn stopped(&self) -> bool {
        self.queue.peek_button().is_some() || millis().wrapping_sub(self.started) >= newt_input_policy::OPEN_BUDGET_MS
    }
    fn yield_now(&self) { self.cadence.service(millis(), || crate::app_power::delay_ms(1), millis); }
}
impl SourcePolicy for Stop<'_, '_> {
    fn cancelled(&self) -> bool { self.stopped() }
    fn result(&self, ok: bool) -> bool { ok && !self.stopped() }
}

impl Book {
    #[inline(never)]
    fn check(&mut self, io: &UiIo, ui: &mut Application<'_>, queue: &UiQueue<'_>,
        scratch: &mut Frame, request: Request<'_>,
    ) -> Option<()> {
        let stop = &Stop { queue, cadence: YieldCadence::new(), started: millis() };
        let catalog = ui.catalog.as_mut()?;
        let name = catalog.filename(&mut LibraryFiles::new(io), ui.library.selected)?;
        let mut buf = [0; BOOK_PATH_BYTES];
        let path = book_path(name, &mut buf)?;
        // Encoded subfolders are allowed only beneath the canonical directory.
        const BOOKS: &[u8] = b"/newt-sd/Newt/Books/";
        let removable = path.as_bytes().get(..BOOKS.len()).is_some_and(|p| p.eq_ignore_ascii_case(BOOKS));
        let path = CStr::from_bytes_until_nul(&buf).ok()?;
        let files = Files::new(io, None);
        let mut source = Source::new(&files, stop);
        if !source.open(path, EXTERNAL_MAX_BYTES) { return None; }
        let facts = source.binding();
        let deleting = matches!(request, Request::Remove { .. });
        if deleting && (!removable || !self.page.deletion_selected()
            || CStr::from_bytes_until_nul(&self.name).ok()?.to_bytes_with_nul() != name
            || !facts.same(self.facts)) { return None; }
        if removable {
            let mut current = [0; 32];
            fingerprint(&mut source, scratch, &mut current)?;
            if deleting && current != self.fingerprint { return None; }
            self.fingerprint = current;
        }
        if !deleting {
            self.facts = facts;
            self.name[..name.len()].copy_from_slice(name);
            let page = &mut self.page;
            page.removable = removable;
            if newt_phased_reader::phase_storage::book_details(&mut source, &mut newt_target_expat::Expat::default(),
                stop, scratch, &mut page.description, |title, author| {
                    newt_ui_canvas::fold(Some(title), &mut page.title, true);
                    newt_ui_canvas::fold(Some(author), &mut page.author, true);
                }).is_none() { page.description.fill(0); }
            page.describe(name, facts.size as u32);
        }
        if !source.still_bound(path) || !source.close() || stop.stopped() { return None; }
        if let Request::Remove { release } = request {
            if !release() { return None; }
            files.unlink(path).ok()?;
            for suffix in [b".nlc\0".as_slice(), b".nlc.tmp\0", b".cover-stage.tmp\0"] {
                let mut cover = [0; 144];
                if library_name_file(Some(b"/newt-sd/Newt/Covers\0"), Some(name), Some(suffix), Some(&mut cover))
                    && let Ok(path) = CStr::from_bytes_until_nul(&cover)
                {
                    let _ = files.unlink(path);
                }
            }
        }
        Some(())
    }
}

impl Runtime {
    // Reader and cover work are synchronous on this task. Paused cover work
    // has no open file and must never resume against the rebuilt catalog.
    fn idle_for_details(&self) -> bool {
        matches!(self.memory, ReaderBacking::Closed) && self.session.is_none()
            && !self.source.as_ref().is_some_and(|s| s.bound()) && self.recovery.is_none()
    }

    #[inline(never)]
    pub(super) fn details(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>, logical: &mut Frame,
        events: &Events<'_, '_>,
    ) -> bool {
        let VisitState::Shelf(mount) = ui.visit else { return false; };
        self.idle.restart();
        let book = home.with_storage_io(|home, io| {
            if !self.idle_for_details() || mount != home.bus.board.sd_mount_generation() { return None; }
            let mut book = Fixed::try_new_with(|| Book { page: Details::new(), name: [0; 96],
                mount, facts: Facts::default(), fingerprint: [0; 32], stats: None,
                #[cfg(feature = "dev-usb")] stats_back_mark: false })?;
            book.check(io, ui, events.queue, logical, Request::Inspect)?;
            Some(book)
        });
        if let Ok(Some(book)) = book {
            ui.visit = VisitState::Details(book);
            // Fast leaves the shelf's covers faintly visible on this white page.
            #[cfg(feature = "a4")]
            ui.ui_refresh.owe_full();
        } else if events.queue.peek_button().is_none() {
            ui.library.message = Some(b"Check the SD card and try again.");
        }
        true
    }

    #[inline(never)]
    pub(super) fn delete_book(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>, logical: &mut Frame,
        events: &Events<'_, '_>,
    ) -> bool {
        let VisitState::Details(mut book) = core::mem::take(&mut ui.visit) else { return false; };
        let name = book.name;
        let deleting_active = self.selection.selects(&name);
        let removed = self.with_store_io(home, |this, store, io, _log, board| {
            this.idle_for_details() && book.mount == board.sd_mount_generation()
                && book.check(io, ui, events.queue, logical, Request::Remove { release: &mut ||
                    this.selection.release_book(store, &name, &mut |store, record| store.remove(record)) }).is_some()
        }).unwrap_or(false);
        if removed && deleting_active {
            use newt_core::save_notice::{ReaderIssue, ResumeIssue, SelectionIssue, SourceIssue};
            self.clear_exit_metadata();
            self.saves.clear_recovery();
            self.saves.set_source(SourceIssue::None);
            self.saves.set_reader(ReaderIssue::None);
            self.saves.set_selection(SelectionIssue::None);
            self.saves.set_resume(ResumeIssue::None);
            self.selection.reset(&mut || {}, &mut || self.projection.clear_title());
            self.checkpoint = ReaderCheckpoint::new();
            self.saved = Default::default();
            *self.projection.replace().1 = Default::default();
            self.note_home_cover_changed();
            #[cfg(feature = "embedded-sample")]
            self.load_sample_home(home);
            self.publish_notice_image(ui);
        }
        drop(book);
        // The removal, or an earlier refused save, left the current book off
        // the card. Save it now; if the card refuses, sleep retries.
        if self.selection.commit_pending() {
            self.commit_verified_image(home, events.action);
            self.selection.publish_selection_notice(&mut self.saves);
            self.publish_notice_image(ui);
        }
        self.drop_to_books(home, ui, logical, events);
        if !removed { ui.library.message = Some(b"Delete unconfirmed. Check the SD card."); }
        true
    }

    #[inline(never)]
    fn drop_to_books(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>, logical: &mut Frame,
        events: &Events<'_, '_>,
    ) {
        ui.visit = VisitState::Shelf(home.bus.board.sd_mount_generation());
        if ui.scan_library(home, self, logical, events.control, events.action).is_err() {
            crate::app_power::stop();
        }
        self.note_books_image(home, ui, events.action);
    }
}
