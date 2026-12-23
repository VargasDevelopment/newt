// SPDX-License-Identifier: MIT
//! One bounded visit, with no live descriptor between the two decisions.
use super::{Runtime, ReaderBacking, ReaderCheckpoint, BOOK_PATH_BYTES, book_path, millis, YieldCadence,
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

enum Request { Inspect, Remove { clear_selection: bool } }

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

fn unlink_optional(files: &Files<'_>, path: &CStr) -> bool {
    matches!(files.unlink(path), Ok(()) | Err(newt_native_storage::Error::Missing))
}

const FINGERPRINT_WINDOW: u64 = 4096;

/// Bounded O(1) content fingerprint over up to three 4 KiB windows
/// (head, middle, tail) plus file size and modification time.
/// Files <= 12 KiB are hashed in full without overlapping reads.
/// Guards against accidental/card-swap same-size replacements without
/// streaming multi-megabyte EPUBs; unsampled interior-only same-size/same-mtime
/// edits are an accepted trade-off for bounded I/O.
#[inline(never)]
fn fingerprint(source: &mut Source<'_>, scratch: &mut [u8], digest: &mut [u8; 32]) -> Option<()> {
    use newt_core::zip_window::source::BookSource;
    use newt_phased_reader::imported_revision::RevisionHasher;
    let facts = source.binding();
    let size = source.size();
    if size == 0 || facts.size <= 0 || facts.seconds < 0 || size != facts.size as u64
        || scratch.len() < FINGERPRINT_WINDOW as usize
    {
        return None;
    }
    // SAFETY: the mounted UI operation owns the live SDK for this pass.
    let mut hash = unsafe { crate::reader_hash::MbedHasher::new(None) };
    if !hash.begin()
        || !hash.update(&facts.size.to_le_bytes())
        || !hash.update(&facts.seconds.to_le_bytes())
    {
        return None;
    }
    let w = FINGERPRINT_WINDOW;
    let windows = if size <= 3 * w {
        [
            (0, size.min(w)),
            (w, size.saturating_sub(w).min(w)),
            (2 * w, size.saturating_sub(2 * w).min(w)),
        ]
    } else {
        [
            (0, w),
            (size / 2 - w / 2, w),
            (size - w, w),
        ]
    };
    let buf = &mut scratch[..w as usize];
    for (offset, len) in windows {
        if len == 0 { continue; }
        if !hash.update(&offset.to_le_bytes()) || !hash.update(&len.to_le_bytes()) {
            return None;
        }
        let mut at = offset;
        let mut left = len as usize;
        while left > 0 {
            let got = source.read_at(at, &mut buf[..left]);
            if got <= 0 || got as usize > left { return None; }
            let got = got as usize;
            if !hash.update(&buf[..got]) { return None; }
            at += got as u64;
            left -= got;
        }
    }
    hash.finish(digest).then_some(())
}

impl Book {
    #[inline(never)]
    fn check(&mut self, io: &UiIo, ui: &mut Application<'_>, queue: &UiQueue<'_>,
        scratch: &mut Frame, request: Request,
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
            let mut digest = [0; 32];
            fingerprint(&mut source, scratch, &mut digest)?;
            if deleting && digest != self.digest { return None; }
            self.digest = digest;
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
        if let Request::Remove { clear_selection } = request {
            // Clear durable selection/resume records before unlinking the EPUB so
            // power loss after unlink cannot leave a selection naming a deleted file,
            // and a failed state unlink aborts before removing the EPUB.
            if clear_selection
                && (!unlink_optional(&files, c"/newt-sd/Newt/State/newt-selected.nrs")
                    || !unlink_optional(&files, c"/newt-sd/Newt/State/newt-resume.nrs"))
            {
                return None;
            }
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
                mount, facts: Facts::default(), digest: [0; 32] })?;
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
        let deleting_active = self.selection.active()
            && book.name.eq_ignore_ascii_case(&self.selection.identity().filename);
        let removed = home.with_storage_io(|home, io| {
            self.idle_for_details() && book.mount == home.bus.board.sd_mount_generation()
                && book.check(io, ui, events.queue, logical, Request::Remove { clear_selection: deleting_active }).is_some()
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
        if ui.scan_library(home, self, logical, events.control, events.action).is_err() { crate::app_power::stop(); }
        self.note_books_image(home, ui, events.action);
        if !removed { ui.library.message = Some(b"Delete unconfirmed. Check the SD card."); }
        true
    }
}
