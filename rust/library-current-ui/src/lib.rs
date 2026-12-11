//! Books shelf UI over `newt-library-current`. MIT; Inter OFL-1.1.
#![no_std]
#![forbid(unsafe_code)]
use core::fmt::{self, Write};
use newt_core::{frame::SCREEN, hit_target::HitTargets};
pub use newt_core::{app::Action, cover::NoCoverReason, frame::Frame};
pub use newt_library_current::{Catalog, LibraryStatus};
use newt_library_current::{library_base_name, library_name::FILENAME_BYTES, list::Files};
pub use newt_system_ui::SystemBar;
use newt_system_ui::{
    Card, HitTargetSink, SYSTEM_CARD, SystemButtons, SystemPage, clamped_list_buttons, draw_frosted_system_header, draw_system_footer,
};
use newt_ui_canvas::{HomePlane, UiCanvas, text_width};
pub const SHELF_BOOKS: usize = 4;
pub const COVER_WIDTH: i32 = 144;
pub const COVER_HEIGHT: i32 = 188;
pub const COVER_ROW_BYTES: usize = 18;
/// What a cover slot without ready artwork shows on Books.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum CoverSlotStatus {
    #[default]
    NoCover,
    Making,
    Reason(NoCoverReason),
    Deferred,
}
impl CoverSlotStatus {
    pub const fn note(self) -> Option<&'static [u8]> {
        match self {
            Self::Reason(reason) => Some(reason.note()),
            Self::Deferred => Some(b"Cover will be made later"),
            Self::NoCover | Self::Making => None,
        }
    }
}
/// A scanline and file view are borrowed only for one synchronous call.
/// Sources retain handles, never Files/frame/scratch loans. No callback may
/// reenter this UI. End runs even when begin fails (including a null name).
pub trait LibraryCoverSource {
    fn begin(&mut self, files: &mut dyn Files, filename: Option<&[u8]>) -> bool;
    fn read_row(&mut self, files: &mut dyn Files, row: &mut [u8; COVER_ROW_BYTES]) -> bool;
    fn end(&mut self, files: &mut dyn Files);
    fn slot_status(&self, _slot: usize) -> CoverSlotStatus {
        CoverSlotStatus::NoCover
    }
    fn inspect(&mut self, _files: &mut dyn Files, _filename: Option<&[u8]>, _slot: usize) -> CoverSlotStatus {
        CoverSlotStatus::NoCover
    }
    fn shelf_painted(&mut self, _any_making: bool) {}
}
#[derive(Default, Debug, PartialEq, Eq)]
pub struct LibraryUiState<'a> {
    pub selected: usize,
    pub add_books_available: bool,
    pub add_books_focused: bool,
    pub add_books_page: Option<AddBooksPage>,
    pub message: Option<&'a [u8]>,
    pub loading: bool,
    pub no_card: bool,
    pub painted_focus: u8,
    pub focus_pending: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum LibraryIntent {
    None,
    Repaint,
    Open,
    Home,
    Sleep,
    OpenSample,
    AddBooks,
}
pub fn shelf_first(selected: usize) -> usize {
    selected / SHELF_BOOKS * SHELF_BOOKS
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AddBooksPage {
    Ready,
    Paused,
    Charge,
    SaveUnconfirmed,
}

impl LibraryUiState<'_> {
    fn tile_offset(&self) -> usize { usize::from(self.add_books_available) }

    fn visual_selection(&self) -> usize {
        if self.add_books_focused { 0 } else { self.selected + self.tile_offset() }
    }

    /// Select a drawn slot on the current shelf before dispatching Activate.
    pub fn select_slot(&mut self, count: usize, slot: u8) -> bool {
        if self.loading || self.no_card || self.add_books_page.is_some() || usize::from(slot) >= SHELF_BOOKS {
            return false;
        }
        let visual = shelf_first(self.visual_selection()) + usize::from(slot);
        if visual >= count + self.tile_offset() {
            return false;
        }
        self.add_books_focused = self.add_books_available && visual == 0;
        if !self.add_books_focused {
            self.selected = visual - self.tile_offset();
        }
        true
    }

    pub fn shelf_span(&self) -> (usize, usize) {
        let first = shelf_first(self.visual_selection());
        let tile = usize::from(self.add_books_available && first == 0);
        (first.saturating_sub(self.tile_offset()), SHELF_BOOKS - tile)
    }
}

pub fn invalidate_frame(state: &mut LibraryUiState<'_>) {
    state.painted_focus = 0;
    state.focus_pending = false;
}
pub fn dispatch(state: &mut LibraryUiState<'_>, count: usize, action: Action) -> LibraryIntent {
    if action != Action::Next && action != Action::Previous {
        invalidate_frame(state);
    }
    if action == Action::Back {
        return LibraryIntent::Home;
    }
    if action == Action::Sleep {
        return LibraryIntent::Sleep;
    }
    if state.loading {
        return LibraryIntent::None;
    }
    if state.no_card {
        return if action == Action::Activate {
            LibraryIntent::OpenSample
        } else {
            LibraryIntent::None
        };
    }
    if count == 0 && !state.add_books_available { return LibraryIntent::None; }
    if state.selected >= count {
        invalidate_frame(state);
        state.selected = count.saturating_sub(1);
    }
    if count == 0 { state.add_books_focused = true; }
    if action == Action::Activate {
        return if state.add_books_focused { LibraryIntent::AddBooks } else { LibraryIntent::Open };
    }
    let previous = state.visual_selection();
    let last = count + state.tile_offset() - 1;
    let selected = match action {
        Action::Previous => previous.saturating_sub(1),
        Action::Next => (previous + 1).min(last),
        _ => previous,
    };
    if previous != selected {
        state.add_books_focused = state.add_books_available && selected == 0;
        state.selected = selected.saturating_sub(state.tile_offset());
        if state.message.is_some() || shelf_first(previous) != shelf_first(selected) {
            invalidate_frame(state);
        }
        state.focus_pending = state.painted_focus > 0 && state.painted_focus <= SHELF_BOOKS as u8;
        state.message = None;
        return LibraryIntent::Repaint;
    }
    LibraryIntent::None
}
fn display_name(filename: Option<&[u8]>) -> [u8; FILENAME_BYTES] {
    let raw = library_base_name(filename).unwrap_or(b"Book unavailable");
    let mut title = [0; FILENAME_BYTES];
    let n = raw.iter().position(|&b| b == 0).unwrap_or(raw.len()).min(FILENAME_BYTES - 1);
    title[..n].copy_from_slice(&raw[..n]);
    if n >= 5 {
        title[n - 5] = 0;
    }
    title
}
fn draw_cover(
    frame: &mut Frame,
    files: &mut dyn Files,
    x: i32,
    y: i32,
    filename: Option<&[u8]>,
    source: Option<&mut dyn LibraryCoverSource>,
) -> bool {
    let Some(source) = source else {
        return false;
    };
    let mut row = [0; COVER_ROW_BYTES];
    let complete = source.begin(files, filename) && (0..COVER_HEIGHT).all(|yy| {
        if !source.read_row(files, &mut row) {
            return false;
        }
        let mut c = shelf_canvas(frame);
        for xx in 0..COVER_WIDTH {
            c.pixel(
                x + xx,
                y + yy,
                row[xx as usize / 8] & (0x80 >> (xx % 8)) != 0,
            );
        }
        true
    });
    source.end(files);
    complete
}
fn cover_focus(c: &mut UiCanvas<'_>, title: &[u8], slot: usize, focused: bool) {
    let (x, y) = SHELF.origin(slot);
    if focused {
        for inset in 0..3 {
            c.outline(
                x - 5 + inset,
                y - 5 + inset,
                COVER_WIDTH + 10 - 2 * inset,
                COVER_HEIGHT + 10 - 2 * inset,
            );
        }
        for dy in -7i32..=7 {
            c.rect(
                x - 24,
                y + COVER_HEIGHT / 2 + dy,
                8 - 7.min(dy.abs()),
                1,
                true,
            );
        }
    }
    c.text(x - 24, y + TITLE_BAND_TOP, Some(title), 21, focused, 192, true);
}
fn cover_slot(
    frame: &mut Frame,
    files: &mut dyn Files,
    filename: Option<&[u8]>,
    title: &[u8],
    slot: usize,
    tile: Card,
    source_slot: usize,
    focused: bool,
    mut source: Option<&mut dyn LibraryCoverSource>,
) -> CoverSlotStatus {
    let Card { x, y, .. } = tile;
    let complete = draw_cover(
        frame,
        files,
        x,
        y,
        filename,
        match source {
            Some(ref mut s) => Some(&mut **s as &mut dyn LibraryCoverSource),
            None => None,
        },
    );
    let status = if complete {
        CoverSlotStatus::NoCover
    } else {
        source.map_or(CoverSlotStatus::NoCover, |s| s.slot_status(source_slot))
    };
    let c = &mut shelf_canvas(frame);
    if !complete {
        draw_cover_panel(c, tile);
        c.text(x + 16, y + 32, Some(title), 21, false, 112, true);
        if status == CoverSlotStatus::Making {
            c.text(x + 12, y + 139, Some(b"Making cover"), 18, false, 120, true);
        } else {
            c.text(x + 16, y + 139, Some(b"No cover"), 21, false, 112, true);
        }
    }
    cover_focus(c, title, slot, focused);
    status
}

fn draw_cover_panel(canvas: &mut UiCanvas<'_>, tile: Card) {
    canvas.panel(tile.x, tile.y, tile.width, tile.height);
}

struct Counter {
    bytes: [u8; 48],
    used: usize,
}
impl Write for Counter {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        if self.used + s.len() >= self.bytes.len() {
            return Err(fmt::Error);
        }
        self.bytes[self.used..self.used + s.len()].copy_from_slice(s.as_bytes());
        self.used += s.len();
        Ok(())
    }
}
fn shelf_counter(c: &mut UiCanvas<'_>, selected: usize, count: usize) {
    c.rect(SHELF.right() - COUNTER_WIDTH, SHELF.counter_top, COUNTER_WIDTH, COUNTER_HEIGHT, false);
    let mut label = Counter {
        bytes: [0; 48],
        used: 0,
    };
    let _ = write!(label, "{} of {}", selected + 1, count);
    c.text(
        SHELF.right() - text_width(Some(&label.bytes), 21, false),
        SHELF.counter_top + 5,
        Some(&label.bytes),
        21,
        false,
        COUNTER_WIDTH,
        true,
    );
}
fn buttons(catalog: Option<&Catalog>, state: &LibraryUiState<'_>) -> SystemButtons<'static> {
    let count = catalog
        .filter(|c| !state.loading && !state.no_card && c.status() == LibraryStatus::Ok)
        .map_or(0, Catalog::size);
    let total = count + state.tile_offset();
    clamped_list_buttons(
        Some(b"Back"),
        if !state.loading && (state.no_card || total > 0) { Some(b"Open") } else { None },
        state.visual_selection().min(total.saturating_sub(1)) as u32,
        total as u32,
    )
}
fn note<'a>(catalog: Option<&Catalog>, state: &LibraryUiState<'a>) -> Option<&'a [u8]> {
    if state.message.is_some() || state.loading || state.no_card {
        state.message
    } else {
        catalog.and_then(Catalog::notice).map(str::as_bytes)
    }
}
fn selected_title(c: &mut UiCanvas<'_>, filename: Option<&[u8]>, bottom: i32) {
    let mut title = display_name(filename);
    if c.fixed_complete_paragraph(SHELF.left, SHELF.title_top, Some(&title), 24, SHELF.width, bottom) >= 0 {
        return;
    }
    if c.fixed_complete_paragraph(SHELF.left, SHELF.title_top, Some(&title), 21, SHELF.width, bottom) >= 0 {
        return;
    }
    let mut length = title.iter().position(|&b| b == 0).unwrap_or(title.len());
    while length > 0 {
        length -= 1;
        while length > 0 && title[length] & 0xc0 == 0x80 {
            length -= 1;
        }
        title[length] = 0;
        if length + 4 > title.len() {
            continue;
        }
        title[length..length + 4].copy_from_slice(b"\xe2\x80\xa6\0");
        if c.fixed_complete_paragraph(SHELF.left, SHELF.title_top, Some(&title), 21, SHELF.width, bottom) >= 0 {
            return;
        }
    }
}
fn add_books_tile(frame: &mut Frame, slot: usize, focused: bool) -> Card {
    let tile = SHELF.tile(slot);
    let Card { x, y, .. } = tile;
    let c = &mut shelf_canvas(frame);
    draw_cover_panel(c, tile);
    c.rect(x + 48, y + 91, 48, 6, true);
    c.rect(x + 69, y + 70, 6, 48, true);
    cover_focus(c, b"Add books", slot, focused);
    tile
}

fn selected_details(
    frame: &mut Frame, files: &mut dyn Files, catalog: &mut Catalog, state: &LibraryUiState<'_>,
    selected_cover_note: Option<&[u8]>,
    modality: newt_core::frame::RuntimeModality,
) {
    let c = &mut shelf_canvas(frame);
    let s = SHELF;
    if !modality.shows_navigation_focus() {
        let count = catalog.size();
        if count > 0 {
            let mut label = Counter { bytes: [0; 48], used: 0 };
            let pages = (count + state.tile_offset()).div_ceil(SHELF_BOOKS);
            let _ = if pages > 1 {
                write!(label, "Page {} of {pages}", shelf_first(state.visual_selection()) / SHELF_BOOKS + 1)
            } else if count == 1 {
                label.write_str("1 book")
            } else {
                write!(label, "{count} books")
            };
            let width = text_width(Some(&label.bytes), 18, false);
            c.text(s.right() - width, s.counter_top + 5, Some(&label.bytes), 18, false, width, true);
        }
        let notice = note(Some(catalog), state);
        if count == 0 || notice.is_some() {
            c.rect(s.left, s.rule_top, s.width, 1, true);
        }
        if count == 0 {
            c.text(s.left, s.title_top, Some(b"Your shelf is empty"), 24, true, s.width, true);
            c.paragraph(s.left, s.body_top, Some(b"Copy EPUB books anywhere on your card, or use Add books."), 21, s.width, s.text_bottom);
        }
        if let Some(line) = notice {
            let (left, top, bottom) = if count == 0 {
                let tile = s.tile(1);
                (tile.x, tile.y, tile.y + tile.height)
            } else {
                (s.left, s.title_top, s.text_bottom)
            };
            c.paragraph(left, top, Some(line), 18, s.right() - left, bottom);
        }
        return;
    }
    c.rect(s.left, s.rule_top, s.width, 1, true);
    if state.add_books_focused {
        if catalog.size() == 0 {
            c.text(s.left, s.title_top, Some(b"Your shelf is empty"), 24, true, s.width, true);
            c.paragraph(s.left, s.body_top, Some(b"Copy EPUB books anywhere on your card, or use Add books."), 21, s.width, s.text_bottom);
        } else {
            c.paragraph(s.left, s.title_top, Some(b"Send books from a phone or computer."), 21, s.width, s.title_bottom);
        }
    } else {
        shelf_counter(c, state.selected, catalog.size());
        let line = note(Some(catalog), state).or(selected_cover_note);
        let filename = catalog.filename(files, state.selected);
        selected_title(c, filename, if line.is_some() { s.noted_title_bottom } else { s.title_bottom });
        if let Some(line) = line { c.text(s.left, s.note_top, Some(line), 18, false, s.width, true); }
    }
}

pub fn render(
    catalog: Option<&mut Catalog>,
    files: &mut dyn Files,
    state: &LibraryUiState<'_>,
    frame: Option<&mut Frame>,
    bar: &SystemBar,
    covers: Option<&mut dyn LibraryCoverSource>,
) {
    render_shelf(catalog, files, state, frame, bar, covers, &mut ());
}

/// Paint a complete Books screen and replace the targets from the previous frame.
/// Tile indices are visual slots on the current shelf, including Add books when present.
/// Use this full paint to publish a new target generation. The focus-only paint
/// path redraws the selection decoration and does not publish targets.
pub fn render_with_targets<const N: usize>(
    catalog: Option<&mut Catalog>,
    files: &mut dyn Files,
    state: &LibraryUiState<'_>,
    frame: Option<&mut Frame>,
    bar: &SystemBar,
    covers: Option<&mut dyn LibraryCoverSource>,
    targets: &mut HitTargets<N>,
    generation: u32,
) {
    targets.clear(SCREEN, generation);
    render_shelf(catalog, files, state, frame, bar, covers, targets);
}

#[inline(always)]
fn render_shelf(
    mut catalog: Option<&mut Catalog>,
    files: &mut dyn Files,
    state: &LibraryUiState<'_>,
    frame: Option<&mut Frame>,
    bar: &SystemBar,
    mut covers: Option<&mut dyn LibraryCoverSource>,
    targets: &mut impl HitTargetSink,
) {
    let Some(frame) = frame else {
        return;
    };
    if status::render_status(catalog.as_deref(), state, frame, bar, targets) { return; }
    // Release the page's canvas before the first filesystem or cover callback.
    drop(SystemPage::new_with_targets(frame, bar, buttons(catalog.as_deref(), state), Some(b"Books"), targets));
    let mut selected_cover_note = None;
    let mut any_making = false;
    if let Some(catalog) = catalog.as_deref_mut() {
        let selected = state.visual_selection();
        let first = shelf_first(selected);
        let total = catalog.size() + state.tile_offset();
        for slot in 0..SHELF_BOOKS.min(total.saturating_sub(first)) {
            let visual = first + slot;
            if visual < state.tile_offset() {
                let tile = add_books_tile(frame, slot, visual == selected && bar.modality.shows_navigation_focus());
                targets.record(SYSTEM_CARD, tile, Action::Activate, Some(slot as u8));
                continue;
            }
            let index = visual - state.tile_offset();
            // Ask twice, including after a failed refill; do not coalesce.
            let title = display_name(catalog.filename(files, index));
            let filename = catalog.filename(files, index);
            let source = match covers {
                Some(ref mut source) => Some(&mut **source as &mut dyn LibraryCoverSource),
                None => None,
            };
            let tile = SHELF.tile(slot);
            let status = cover_slot(frame, files, filename, &title, slot, tile,
                slot - usize::from(first == 0) * state.tile_offset(), visual == selected && bar.modality.shows_navigation_focus(), source);
            targets.record(SYSTEM_CARD, tile, Action::Activate, Some(slot as u8));
            if status == CoverSlotStatus::Making {
                any_making = true;
            }
            if first + slot == selected {
                selected_cover_note = status.note();
            }
        }
        if let Some(ref mut source) = covers {
            source.shelf_painted(any_making);
        }
        selected_details(frame, files, catalog, state, selected_cover_note, bar.modality);
    }
}

fn clear_focus(c: &mut UiCanvas<'_>, slot: usize) {
    let (x, y) = SHELF.origin(slot);
    c.rect(x - 5, y - 5, COVER_WIDTH + 10, 5, false);
    c.rect(x - 5, y + COVER_HEIGHT, COVER_WIDTH + 10, 5, false);
    c.rect(x - 5, y, 5, COVER_HEIGHT, false);
    c.rect(x + COVER_WIDTH, y, 5, COVER_HEIGHT, false);
    c.rect(x - 24, y + COVER_HEIGHT / 2 - 7, 8, 15, false);
    c.rect(x - 24, y + TITLE_BAND_TOP, 192, TITLE_BAND_BOTTOM - TITLE_BAND_TOP, false);
}
#[inline(never)]
fn paint_focus(
    catalog: &mut Catalog,
    files: &mut dyn Files,
    state: &LibraryUiState<'_>,
    frame: &mut Frame,
    bar: &SystemBar,
    covers: Option<&mut dyn LibraryCoverSource>,
) {
    draw_frosted_system_header(bar, HomePlane::Monochrome, Some(frame));
    let selected = state.visual_selection();
    let slot = selected % SHELF_BOOKS;
    let first = shelf_first(selected);
    for focus in [usize::from(state.painted_focus - 1), slot] {
        let visual = first + focus;
        let canvas = &mut UiCanvas::portrait(Some(frame));
        clear_focus(canvas, focus);
        if visual < state.tile_offset() {
            cover_focus(canvas, b"Add books", focus, focus == slot);
        } else {
            let title = display_name(catalog.filename(files, visual - state.tile_offset()));
            cover_focus(canvas, &title, focus, focus == slot);
        }
    }
    let canvas = &mut UiCanvas::portrait(Some(frame));
    let s = SHELF;
    canvas.rect(s.right() - COUNTER_WIDTH, s.counter_top, COUNTER_WIDTH, COUNTER_HEIGHT, false);
    canvas.rect(s.left, s.title_top, s.width, s.details_clear(), false);
    let cover_note = if state.add_books_focused || note(Some(catalog), state).is_some() { None } else {
        let filename = catalog.filename(files, state.selected);
        covers.and_then(|c| c.inspect(files, filename,
            slot - usize::from(first == 0) * state.tile_offset()).note())
    };
    selected_details(frame, files, catalog, state, cover_note, bar.modality);
    draw_system_footer(Some(frame), buttons(Some(catalog), state), HomePlane::Monochrome);
}
/// Returns true when the full paint path ran, including blank/error shelves.
pub fn paint(
    catalog: Option<&mut Catalog>,
    files: &mut dyn Files,
    state: &mut LibraryUiState<'_>,
    frame: Option<&mut Frame>,
    bar: &SystemBar,
    covers: Option<&mut dyn LibraryCoverSource>,
) -> bool {
    paint_with(catalog, files, state, frame, bar, covers, render)
}

/// A full paint replaces the target list. A focus-only paint retains it.
pub fn paint_with_targets<const N: usize>(
    catalog: Option<&mut Catalog>,
    files: &mut dyn Files,
    state: &mut LibraryUiState<'_>,
    frame: Option<&mut Frame>,
    bar: &SystemBar,
    covers: Option<&mut dyn LibraryCoverSource>,
    targets: &mut HitTargets<N>,
    generation: u32,
) -> bool {
    paint_with(catalog, files, state, frame, bar, covers, |catalog, files, state, frame, bar, covers| {
        render_with_targets(catalog, files, state, frame, bar, covers, targets, generation);
    })
}

#[inline(always)]
fn paint_with(
    mut catalog: Option<&mut Catalog>,
    files: &mut dyn Files,
    state: &mut LibraryUiState<'_>,
    frame: Option<&mut Frame>,
    bar: &SystemBar,
    covers: Option<&mut dyn LibraryCoverSource>,
    render: impl FnOnce(Option<&mut Catalog>, &mut dyn Files, &LibraryUiState<'_>,
        Option<&mut Frame>, &SystemBar, Option<&mut dyn LibraryCoverSource>),
) -> bool {
    let Some(frame) = frame else {
        invalidate_frame(state);
        return false;
    };
    let shelf = catalog.as_deref().is_some_and(|c| {
        c.status() == LibraryStatus::Ok && c.size() > 0 && state.selected < c.size()
    }) && !state.loading
        && !state.no_card
        && state.message.is_none();
    let focus = shelf
        && bar.modality.shows_navigation_focus()
        && state.focus_pending
        && state.painted_focus > 0
        && state.painted_focus <= SHELF_BOOKS as u8;
    if focus {
        if let Some(catalog) = catalog.as_deref_mut() {
            paint_focus(catalog, files, state, frame, bar, covers);
        }
    } else {
        render(catalog, files, state, Some(frame), bar, covers);
    }
    state.painted_focus = if shelf {
        (state.visual_selection() % SHELF_BOOKS + 1) as u8
    } else {
        0
    };
    state.focus_pending = false;
    !focus
}

// Recreate only the lightweight view; no framebuffer or title cache is owned.
fn shelf_canvas(frame: &mut Frame) -> UiCanvas<'_> {
    let mut c = UiCanvas::portrait(Some(frame));
    let card = newt_system_ui::SYSTEM_CARD;
    c.clip(card.x, card.y, card.width, card.height);
    c
}

mod shelf_layout;
#[cfg(test)]
mod shelf_layout_tests;
use shelf_layout::{COUNTER_HEIGHT, COUNTER_WIDTH, SHELF, TITLE_BAND_BOTTOM, TITLE_BAND_TOP};
mod borrowed;
pub use borrowed::alpha15_library_ui_borrowed;

mod status;
mod add_books;
pub use add_books::{render_add_books, render_add_books_to};
/// Compose the actual no-card/loading/unavailable shelf without manufacturing
/// a filesystem capability before the card has mounted.
pub fn paint_without_files(state: &mut LibraryUiState<'_>, frame: Option<&mut Frame>, bar: &SystemBar) -> bool {
    paint_unmounted(state, frame, bar, &mut ())
}

/// Repaint an unmounted shelf and replace its targets without a filesystem borrow.
pub fn paint_without_files_with_targets<const N: usize>(
    state: &mut LibraryUiState<'_>,
    frame: Option<&mut Frame>,
    bar: &SystemBar,
    targets: &mut HitTargets<N>,
    generation: u32,
) -> bool {
    targets.clear(SCREEN, generation);
    paint_unmounted(state, frame, bar, targets)
}

fn paint_unmounted(
    state: &mut LibraryUiState<'_>,
    frame: Option<&mut Frame>,
    bar: &SystemBar,
    targets: &mut impl HitTargetSink,
) -> bool {
    let Some(frame) = frame else { invalidate_frame(state); return false; };
    let full = status::render_status(None, state, frame, bar, targets);
    invalidate_frame(state);
    full
}
