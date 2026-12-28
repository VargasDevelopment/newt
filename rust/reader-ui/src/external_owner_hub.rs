// SPDX-License-Identifier: MIT
//! The private Hub demo's Go: the page that holds another Newt's place. Its
//! own file, so Hub-off code keeps every line (and panic location) it had.
use super::*;
use newt_core::{hub_rules::Page, progress::Locator};

impl ExternalOwner {
    /// Go's work: HubGo with `ui.landed` once the page holds the place. A
    /// miss keeps the page shown before and offers Stay only; that panel keeps
    /// the tracker paused until it closes.
    pub(crate) fn go_ui<S: BookSource, P: OwnerPages<S>>(
        &mut self,
        reader: &mut PhasedReader<'_, '_>,
        source: &mut S,
        ui: &mut ReaderUiState,
        place: Locator,
        now: u32,
        pages: &mut P,
    ) -> ReaderUiIntent {
        ui.landed = self.go_with(reader, source, place, now, pages);
        if ui.landed.is_some() {
            self.resume(reader, now);
            return ReaderUiIntent::HubGo;
        }
        if self.state.opened() {
            ui.panel = ReaderPanel::OfferMissing;
            ui.selected = 0;
        }
        ReaderUiIntent::Repaint
    }

    /// The page that holds `place`, as a jump: the tracker moves with it.
    /// Otherwise the reader goes back to the page it showed, so no save after
    /// Go names a page without the place. If it cannot, the failure stays
    /// latched with the tracker paused where it was: the reader needs an open
    /// from the saved place, and no Stay is offered over an unknown page.
    fn go_with<S: BookSource, P: OwnerPages<S>>(
        &mut self,
        reader: &mut PhasedReader<'_, '_>,
        source: &mut S,
        place: Locator,
        now: u32,
        pages: &mut P,
    ) -> Option<Page> {
        if !self.state.opened() || place.spine >= reader.selection().spines {
            return None;
        }
        let previous = self.state.status();
        let before = reader.info();
        let status = match self.known(place.spine) {
            Some(failure) => failure.status,
            None => perform(reader, source, PageRequest::Anchor(place.spine, place.character), pages),
        };
        self.status(status);
        let held = if status == Status::Ok { holding(reader, source, place, pages) } else { None };
        let Some(page) = held else {
            if status != Status::Ok && status != Status::NotFound {
                self.note(reader, source, place.spine);
            } else {
                // No chapter failed: an older card must not return if the
                // restore below fails.
                self.failure_shown = false;
            }
            if reader.opened() {
                match restore(reader, source, &before, pages) {
                    Status::Ok => self.status(previous),
                    failure => {
                        self.status(failure);
                        self.tracker.pause(now);
                    }
                }
            } else if status == Status::Ok {
                // The anchor held but the page check's turn closed the reader.
                self.status(Status::Stale);
                self.tracker.pause(now);
            }
            return None;
        };
        self.failure_shown = false;
        self.tracker.pause(now);
        self.tracker.relocate(self.state.position(reader).shown);
        self.tracker.bind_navigation();
        self.tracker.note_hub_move();
        self.saved_place_fallback = None;
        Some(page)
    }

    /// Whether this open moved the reader. A Go lands on the Hub's place,
    /// which is not the reader's own move.
    pub fn navigated(&self) -> bool {
        self.tracker.reader_moved()
    }

    /// The shown page if it holds `place`, without moving the tracker. Calls
    /// `holding()`, which turns to the next page and back; restores if turning
    /// back fails so no stale page stays active, and closes the book when
    /// the turn closed the reader.
    pub fn holding_physical<
        B: newt_core::xml_session::ParserBackend + ?Sized,
        L: ReaderPanelLoan,
        C: newt_phased_reader::phase_storage::ReadScope + newt_phased_reader::CachePresence,
        S: PhysicalSource,
    >(
        &mut self,
        reader: &mut PhasedReader<'_, '_>,
        revision: &mut S,
        place: Locator,
        now: u32,
        resources: &mut PhysicalOwner<'_, '_, '_, B, L, C>,
    ) -> Option<Page> {
        if !self.state.opened() || place.spine >= reader.selection().spines {
            return None;
        }
        let previous = self.state.status();
        let before = reader.info();
        let page = holding(reader, revision, place, resources);
        if page.is_none() {
            // No chapter failed: an older card must not return over a failed
            // restore. A turn whose receipt changed closes the reader: nothing
            // is left to restore, and the owner must say the book is closed.
            self.failure_shown = false;
            let restored = if reader.opened() { restore(reader, revision, &before, resources) } else { Status::Stale };
            match restored {
                Status::Ok => self.status(previous),
                failure => {
                    self.status(failure);
                    self.tracker.pause(now);
                }
            }
        }
        page
    }
}

/// Back on the page shown before Go: Ok only once that same page is shown.
fn restore<S: BookSource, P: OwnerPages<S>>(
    reader: &mut PhasedReader<'_, '_>,
    source: &mut S,
    before: &newt_phased_reader::PageInfo,
    pages: &mut P,
) -> Status {
    restore_dyn(reader, before, &mut |reader, request| perform(reader, source, request, pages))
}

#[inline(never)]
fn restore_dyn(
    reader: &mut PhasedReader<'_, '_>,
    before: &newt_phased_reader::PageInfo,
    step: &mut dyn FnMut(&mut PhasedReader<'_, '_>, PageRequest) -> Status,
) -> Status {
    // A closed reader's info reads as page 0 of chapter 0: never "shown".
    let shown = |reader: &PhasedReader<'_, '_>| {
        let info = reader.info();
        reader.opened() && (info.spine, info.page, info.char_start) == (before.spine, before.page, before.char_start)
    };
    if shown(reader) {
        return Status::Ok;
    }
    match step(reader, PageRequest::Page(before.spine, before.page)) {
        Status::Ok if shown(reader) => Status::Ok,
        // Another page came back: the page shown is not the one saved.
        Status::Ok => Status::IoError,
        failure => failure,
    }
}

/// The shown page, if it holds `place`. An anchor past the chapter's text
/// shows its last page, so the chapter's size is checked too. The end is the
/// next page's start, read by turning there and back.
fn holding<S: BookSource, P: OwnerPages<S>>(
    reader: &mut PhasedReader<'_, '_>,
    source: &mut S,
    place: Locator,
    pages: &mut P,
) -> Option<Page> {
    holding_dyn(reader, place, &mut |reader, request| perform(reader, source, request, pages))
}

#[inline(never)]
fn holding_dyn(
    reader: &mut PhasedReader<'_, '_>,
    place: Locator,
    step: &mut dyn FnMut(&mut PhasedReader<'_, '_>, PageRequest) -> Status,
) -> Option<Page> {
    let info = reader.info();
    if info.spine != place.spine || place.character < info.char_start || place.character >= info.total_chars {
        return None;
    }
    let start = Locator { spine: info.spine, character: info.char_start };
    let next_spine = info.spine.checked_add(1).filter(|next| *next < reader.selection().spines);
    let page = Page::shown(start, info.page, info.page_count, next_spine, |next| {
        let ahead = step(reader, PageRequest::Page(info.spine, next)) == Status::Ok;
        let next_start = Some(reader.info())
            .filter(|shown| ahead && shown.spine == info.spine && shown.page == next)
            .map_or(0, |shown| shown.char_start);
        let _ = step(reader, PageRequest::Page(info.spine, info.page));
        next_start
    })?;
    let shown = reader.info();
    // A closed reader's info reads as page 0 of chapter 0: never "back".
    let back = reader.opened()
        && (shown.spine, shown.page, shown.char_start) == (info.spine, info.page, info.char_start);
    let before_end = page.end.is_none_or(|end| end.spine != place.spine || place.character < end.character);
    (back && before_end).then_some(page)
}
