// SPDX-License-Identifier: MIT
//! One bounded visit, with no live descriptor between the two decisions.
use super::{Runtime, ReaderBacking, ReaderCheckpoint, BOOK_PATH_BYTES, book_path, standalone_open,
    cover_producer::io::{Control, Files, Source}};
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
    digest: [u8; 32],
}

enum Request<'a> { Inspect(&'a mut Frame), Remove }

struct Stop<'a, 'q>(&'a UiQueue<'q>);
impl Control for Stop<'_, '_> {
    // The lift following an A4 hold can still be in the panel queue.
    fn stopped(&self) -> bool { self.0.peek_button().is_some() }
    fn yield_now(&self) {}
}
impl SourcePolicy for Stop<'_, '_> {
    fn cancelled(&self) -> bool { self.stopped() }
    fn result(&self, ok: bool) -> bool { ok && !self.stopped() }
}

impl Book {
    #[inline(never)]
    fn check(&mut self, io: &UiIo, ui: &mut Application<'_>, stop: &Stop<'_, '_>,
        request: Request<'_>,
    ) -> Option<()> {
        let catalog = ui.catalog.as_mut()?;
        let name = catalog.filename(&mut LibraryFiles::new(io), ui.library.selected)?;
        let mut buf = [0; BOOK_PATH_BYTES];
        let path = book_path(name, &mut buf)?;
        let removable = path.get(.."/newt-sd/Newt/Books/".len()).is_some_and(|prefix| prefix.eq_ignore_ascii_case("/newt-sd/Newt/Books/"))
            && !path.contains(':');
        let path = CStr::from_bytes_until_nul(&buf).ok()?;
        let files = Files::new(io, None);
        let mut source = Source::new(&files, stop);
        if !source.open(path, EXTERNAL_MAX_BYTES) { return None; }
        let facts = source.binding();
        let deleting = matches!(request, Request::Remove);
        if deleting && (!removable || !self.page.deletion_selected()
            || CStr::from_bytes_until_nul(&self.name).ok()?.to_bytes_with_nul() != name
            || !facts.same(self.facts)) { return None; }
        let digest = standalone_open::verify(&mut source, deleting.then_some(self.digest),
            &|| crate::app_power::delay_ms(1), &|| !stop.stopped(), None).ok()?;
        if let Request::Inspect(scratch) = request {
            self.facts = facts;
            self.digest = digest;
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
        if deleting {
            files.unlink(path).ok()?;
            for suffix in [b".nlc\0".as_slice(), b".nlc.tmp\0"] {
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
                mount, facts: Facts::default(), digest: [0; 32] })?;
            book.check(io, ui, &Stop(events.queue), Request::Inspect(logical))?;
            Some(book)
        });
        if let Ok(Some(book)) = book {
            ui.visit = VisitState::Details(book);
        } else {
            ui.library.message = Some(b"Check the SD card and try again.");
        }
        true
    }

    #[inline(never)]
    pub(super) fn delete_book(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>, logical: &mut Frame,
        events: &Events<'_, '_>,
    ) -> bool {
        let VisitState::Details(mut book) = core::mem::take(&mut ui.visit) else { return false; };
        let removed = home.with_storage_io(|home, io| {
            self.idle_for_details() && book.mount == home.bus.board.sd_mount_generation()
                && book.check(io, ui, &Stop(events.queue), Request::Remove).is_some()
        }).unwrap_or(false);
        if removed && self.selection.active() && book.name.eq_ignore_ascii_case(&self.selection.identity().filename) {
            self.clear_exit_metadata();
            self.selection.reset(&mut || {}, &mut || self.projection.clear_title());
            self.checkpoint = ReaderCheckpoint::new();
            self.saved = Default::default();
            *self.projection.replace().1 = Default::default();
            self.note_home_cover_changed();
            #[cfg(feature = "embedded-sample")]
            self.load_sample_home(home);
        }
        drop(book);
        if ui.scan_library(home, self, logical, events.control, events.action).is_err() { crate::app_power::stop(); }
        if !removed { ui.library.message = Some(b"Delete unconfirmed. Check the SD card."); }
        true
    }
}
