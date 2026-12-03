// SPDX-License-Identifier: MIT
//! The derived title and position used by Home and the sleep screen.
use super::{Runtime, session::Session};
use crate::app_image::Home;
use newt_core::{progress::Locator, save_notice::ReadingSaveNotice,
    selection_authority::{SelectionAuthority, flag}};
use newt_device_ui::HomeData;
use newt_native_storage::Native;
use crate::home_startup::CardPort;

pub(super) struct Projection {
    title: &'static mut [u8; 256],
    data: &'static mut HomeData<'static>,
    // Keep the book and the locator from the progress load, before resume
    // arbitration can give the reader a different locator. A book change that
    // rolls back finds its own lookup still owed. Home's display is advisory.
    pending: Option<(u64, Locator, bool)>,
}

impl Projection {
    pub(super) fn new(title: &'static mut [u8; 256], data: &'static mut HomeData<'static>) -> Self {
        Self { title, data, pending: None }
    }

    pub(super) fn defer(&mut self, book: u64, at: Locator, present: bool) {
        self.pending = Some((book, at, present));
    }

    #[inline(never)]
    pub(super) fn resolve(&mut self, home: &mut Home<'_>, selection: &SelectionAuthority,
        session: Option<&mut Session>,
    ) {
        let Some((book, at, present)) = self.pending else { return; };
        if !selection.active() || selection.book_id() != book
            || selection.flags() & flag::TITLE_DEFERRED != 0 { return; }
        let Some(filename) = newt_core::library_name::name_bytes(&selection.identity().filename)
            .and_then(|name| core::str::from_utf8(name).ok()) else { return; };
        let Self { title, data, pending } = self;
        let _ = home.with_storage_io(|home, io| {
            // A card that is out answers nothing: the lookup stays owed.
            if io.port().stat("/newt-sd/Newt", false).is_err() { return; }
            // A failed open can leave the card's three open files taken.
            if let Some(session) = session
                && session.release_pages(&mut home.card.port(io), &super::boot::NoCancel, super::millis) != Ok(true) { return; }
            let _ = super::checkpoint::with_ownerless_pages(io, filename, &super::boot::NoCancel,
                |pages| super::boot::load_sd_home(pages, selection.digest(), at, present, title, data));
            // A card pulled meanwhile may have cut the lookup short.
            if io.port().stat("/newt-sd/Newt", false).is_ok() { *pending = None; }
        });
    }

    pub(super) fn keep_place(&mut self) {
        if let Some((_, _, present)) = self.pending.as_mut() { *present = false; }
    }

    pub(super) fn status(&mut self, selection: &SelectionAuthority, saves: &ReadingSaveNotice, ready: bool) {
        let flags = selection.flags();
        self.data.set_card(newt_stage_home::card_flags(flags & flag::CARD_MISSING != 0,
            flags & flag::SAMPLE_CHOSEN != 0, selection.active()));
        self.data.flags = saves.project(self.data.flags).flags;
        self.set_reading_available(ready);
    }

    #[inline(never)]
    pub(super) fn view(&mut self, selection: &SelectionAuthority, sleep: bool) -> HomeData<'_> {
        let book_title = if sleep { self.title.as_slice() }
            else if !selection.active() { newt_stage_home::SAMPLE_TITLE }
            else if self.title[0] == 0 { b"Your SD book" }
            else { self.title.as_slice() };
        HomeData {
            clock: None, book_title: Some(book_title), chapter_title: self.data.chapter_title,
            percent: self.data.percent, reading_available: self.data.reading_available,
            progress_unavailable: self.data.progress_unavailable, fixture_cover: self.data.fixture_cover,
            flags: self.data.flags, device_description: self.data.device_description,
        }
    }

    pub(super) fn clear_title(&mut self) {
        self.pending = None;
        self.title.fill(0);
    }

    pub(super) fn clear_position(&mut self) {
        self.data.progress_unavailable = true;
        self.data.percent = -1;
        self.data.clear_chapter();
    }

    pub(super) fn set_reading_available(&mut self, value: bool) { self.data.reading_available = value; }
    pub(super) fn set_finished(&mut self, value: bool) { self.data.set_finished(value); }

    pub(super) fn take(&mut self) -> HomeData<'static> { core::mem::take(self.data) }

    pub(super) fn restore(&mut self, data: HomeData<'static>) { *self.data = data; }

    pub(super) fn replace(&mut self) -> (&mut [u8; 256], &mut HomeData<'static>) {
        self.pending = None;
        (self.title, self.data)
    }

    pub(super) fn live_page(&mut self, home: &mut Home<'_>, selection: &SelectionAuthority,
        session: Option<&mut Session>, label: &[u8],
    ) -> (&mut [u8; 256], &mut HomeData<'static>) {
        // A page with no usable label keeps the saved Home chapter as before.
        if !self.data.set_chapter(Some(label)) { self.resolve(home, selection, session); }
        self.replace()
    }

    pub(super) fn set_title(&mut self, title: &[u8]) {
        self.title.fill(0);
        let n = title.len().min(self.title.len() - 1);
        self.title[..n].copy_from_slice(&title[..n]);
    }

    pub(super) fn title_to_publish(&self) -> Option<&[u8; 256]> {
        (self.title[0] != 0).then_some(self.title)
    }
}

impl Runtime {
    pub(super) fn resolve_home(&mut self, home: &mut Home<'_>) {
        self.projection.resolve(home, &self.selection, self.session.as_deref_mut());
    }
}
