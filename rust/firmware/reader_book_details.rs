// SPDX-License-Identifier: MIT
//! One bounded visit, with no live descriptor between the two decisions.
use super::{Runtime, ReaderBacking, ReaderCheckpoint, BOOK_PATH_BYTES, book_path, book_route_key,
    lookup_name_digest, millis, YieldCadence, cover_producer::io::{Control, Files, Source}};
use crate::{app_image::{Application, Events, Home}, rest_app::VisitState};
use core::ffi::CStr;
use newt_core::{
    admission::EXTERNAL_MAX_BYTES,
    app::Action,
    book_days_store::load_day_block,
    frame::{Frame, INPUT_CAPS},
    reading_history::{
        BookArchiveLoad, BookQueryStop, BookStatsLoad, BookStatsSnapshot,
        BookTimeOfDay, CivilDate, HistoryCalendar, HistoryDays, HistoryDispatch, HistoryTab,
        HistoryTap, HistoryView, HistoryVisit, load_book_stats_with_cross_ink_into,
        query_book_days_into, query_book_time_of_day_into, system_history_days,
    },
    reading_stats_store::{StatsLoad, StatsStore},
    xml_session::SourcePolicy,
};
use newt_device_ui::{reading_history::{BookStatsContent, render_book_stats_to}, stats::StatsAvailability};
use newt_input_policy::{UiControl, native::UiQueue, touch_dispatch::DeviceTouch};
use newt_library_current::{Name, library_name_file};
use newt_library_current_ui::Details;
use newt_native_io::{LibraryFiles, UiIo, cover::Facts};
use newt_native_storage::{Authority, SourceHintLookup};
use newt_sdk_heap::Fixed;
use newt_system_ui::SystemBar;

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum BookStatsStatus {
    Loaded,
    Empty,
    Fault(StatsAvailability),
}

pub struct BookStatsVisit {
    pub visit: HistoryVisit,
    pub status: BookStatsStatus,
    pub snap: BookStatsSnapshot,
    pub pending_paint: bool,
    /// Last visit actually painted on the touch panel, so a queued tap on a cancelled
    /// view change resolves against the controls still visible on screen.
    #[cfg(feature = "a4")]
    published_visit: Option<HistoryVisit>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BookStatsIntent {
    Ignore,
    Stay,
    Leave,
    ExitToShelf,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BookStatsPaint {
    Painted,
    Cancelled,
    MountChanged,
}

impl BookStatsVisit {
    #[cfg(feature = "a4")]
    pub(crate) fn is_loaded(&self) -> bool {
        self.status == BookStatsStatus::Loaded
    }

    #[inline(never)]
    pub fn select_tap(&mut self, index: u8) -> bool {
        if self.status != BookStatsStatus::Loaded { return false; }
        let allowed = match HistoryTap::from_index(index) {
            Some(HistoryTap::Earlier | HistoryTap::Later | HistoryTap::ToggleYear) => true,
            Some(HistoryTap::View(v)) => v.tab() == HistoryTab::Stats,
            _ => false,
        };
        if !allowed { return false; }
        #[cfg(feature = "a4")]
        if self.pending_paint && let Some(shown) = self.published_visit {
            self.visit = shown;
        }
        self.visit.select_tap(index, system_history_days(INPUT_CAPS.touch_first()))
    }

    #[inline(never)]
    pub fn dispatch(&mut self, action: Action) -> BookStatsIntent {
        if action == Action::Sleep { return BookStatsIntent::ExitToShelf; }
        match self.status {
            BookStatsStatus::Loaded => {
                let touch = INPUT_CAPS.touch_first();
                let days = system_history_days(touch);
                // No tabs in Book stats: X3 side keys act as Prev/Next (vertical = false).
                match self.visit.dispatch_with_input(action, touch, false, days) {
                    HistoryDispatch::Ignored => BookStatsIntent::Ignore,
                    HistoryDispatch::Repaint => BookStatsIntent::Stay,
                    HistoryDispatch::LeaveToHome => BookStatsIntent::Leave,
                    HistoryDispatch::Sleep => BookStatsIntent::ExitToShelf,
                }
            }
            BookStatsStatus::Empty if action == Action::Activate => BookStatsIntent::ExitToShelf,
            _ if action == Action::Back => BookStatsIntent::Leave,
            _ => BookStatsIntent::Ignore,
        }
    }
}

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
fn fingerprint(source: &mut Source<'_>, scratch: &mut [u8], out: &mut [u8; 32]) -> Option<()> {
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
    hash.finish(out).then_some(())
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

const HASH_CHUNK_BYTES: usize = super::cover_producer::io::CRC_BYTES;
const _: () = assert!(newt_core::frame::FRAME_BYTES >= HASH_CHUNK_BYTES);

struct StatsStop<'a, 'q> {
    queue: &'a UiQueue<'q>,
    control: &'a UiControl<'q>,
    cadence: YieldCadence,
}

impl StatsStop<'_, '_> {
    fn cancelled_by_user(&self) -> bool {
        self.queue.panel_pending()
            || (self.control.cancelled_at(millis()) && !self.control.timed_out())
    }
}

impl Control for StatsStop<'_, '_> {
    fn stopped(&self) -> bool {
        self.queue.panel_pending() || self.control.cancelled_at(millis())
    }
    fn yield_now(&self) {
        self.cadence.service(millis(), || crate::app_power::delay_ms(1), millis);
    }
}

impl Authority for StatsStop<'_, '_> {
    fn cancelled(&self) -> bool {
        self.stopped()
    }
}

enum HashDigest {
    Ok(newt_native_storage::SourceChangeHints),
    Cancelled,
    Unavailable,
}

/// Stream-hash an EPUB read-only into `digest` using an 8 KiB slice of `logical`
/// (0 B stack buffer, 0 B heap). Verifies handle + pathname stability so a
/// concurrent replacement never yields a stale digest or hint.
#[inline(never)]
fn hash_epub_digest(
    io: &UiIo,
    path: &CStr,
    logical: &mut Frame,
    stop: &StatsStop<'_, '_>,
    digest: &mut [u8; 32],
) -> HashDigest {
    use newt_phased_reader::imported_revision::RevisionHasher;
    let files = Files::new(io, None);
    let mut source = Source::new(&files, stop);
    if !source.open(path, EXTERNAL_MAX_BYTES) {
        return if stop.cancelled_by_user() { HashDigest::Cancelled } else { HashDigest::Unavailable };
    }
    let binding = source.binding();
    // SAFETY: book_stats runs on the live UI task under Home's SDK loan.
    let mut hash = unsafe { crate::reader_hash::MbedHasher::new(None) };
    let buf = &mut logical[..HASH_CHUNK_BYTES];
    let ok = hash.begin()
        && source.blocks(buf, &mut |chunk| hash.update(chunk)).is_some()
        && source.still_bound(path)
        && source.close()
        && !stop.stopped()
        && hash.finish(digest);
    if ok {
        HashDigest::Ok(newt_native_storage::SourceChangeHints {
            bytes: binding.size as u64,
            modified: binding.seconds,
        })
    } else if stop.cancelled_by_user() {
        HashDigest::Cancelled
    } else {
        HashDigest::Unavailable
    }
}

/// Best-effort cache refresh of `/Newt/Cache/Imported/<8>.SHN` after a verified
/// full-file SHA-256 hash. Never writes to State, Stats, Books, or NVS, and
/// re-checks size/mtime stability immediately before saving.
#[inline(never)]
fn record_name_digest_hint(
    io: &UiIo,
    name: &[u8],
    path: &str,
    digest: &[u8; 32],
    hints: newt_native_storage::SourceChangeHints,
    stop: &StatsStop<'_, '_>,
) {
    if !hints.valid() || stop.stopped() { return; }
    let mut key = [0; 64];
    let Some(key) = book_route_key(name, &mut key) else { return; };
    let mut native = io.port();
    if super::hints::current(&mut native, path) != hints { return; }
    let route = newt_native_storage::RouteState::new(crate::reader_book::CACHE_ROOT, key);
    let route = route.lend(stop, millis);
    super::hints::record(&mut native, &route, digest, hints);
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

    #[inline(never)]
    pub(super) fn book_stats(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>, logical: &mut Frame,
        events: &mut Events<'_, '_>,
    ) -> bool {
        #[cfg(feature = "dev-usb")]
        let _stage = events.action.scope(crate::reader_action::ActionStage::BOOK_STATS_ENTRY);
        let VisitState::Details(book) = &mut ui.visit else { return false; };
        self.idle.restart();
        let expected_mount = book.mount;
        if !self.idle_for_details() || expected_mount != home.bus.board.sd_mount_generation() {
            self.drop_to_books(home, ui, logical, events);
            return true;
        }
        let Book { name, stats: stats_slot, .. } = &mut **book;
        let stats = stats_slot.insert(BookStatsVisit {
            visit: HistoryVisit::default(),
            status: BookStatsStatus::Fault(StatsAvailability::Unavailable),
            snap: BookStatsSnapshot::default(),
            pending_paint: false,
            #[cfg(feature = "a4")]
            published_visit: None,
        });
        let (clock, _) = home.observe_history_clock(&mut stats.visit);
        let back = events.control.back_button();
        let mut mount_ok = true;
        let mut user_cancelled = false;
        events.control.with_open(millis(), |control, _| {
            let stop = StatsStop {
                queue: events.queue,
                control,
                cadence: YieldCadence::new(),
            };
            home.with_history_store(&mut |store, io, mount| {
                if mount != expected_mount { mount_ok = false; return; }
                let mut buf = [0; BOOK_PATH_BYTES];
                if book_path(name, &mut buf).is_none() { return; }
                let Ok(path_cstr) = CStr::from_bytes_until_nul(&buf) else { return; };
                let Ok(path) = path_cstr.to_str() else { return; };
                let mut digest = [0u8; 32];
                let mut refresh_hints = None;
                match lookup_name_digest(io, name, path, &stop, &mut digest) {
                    SourceHintLookup::Matched => {}
                    SourceHintLookup::NoHint | SourceHintLookup::Mismatch => {
                        match hash_epub_digest(io, path_cstr, logical, &stop, &mut digest) {
                            HashDigest::Ok(hints) => { refresh_hints = Some(hints); }
                            HashDigest::Cancelled => {
                                user_cancelled = true;
                                stats.status = BookStatsStatus::Fault(StatsAvailability::Unavailable);
                                return;
                            }
                            HashDigest::Unavailable => {
                                stats.status = BookStatsStatus::Fault(StatsAvailability::Unavailable);
                                return;
                            }
                        }
                    }
                    SourceHintLookup::Newer => {
                        stats.status = BookStatsStatus::Fault(StatsAvailability::Newer);
                        return;
                    }
                    SourceHintLookup::Error => {
                        stats.status = BookStatsStatus::Fault(StatsAvailability::Unavailable);
                        return;
                    }
                }
                let load = load_book_stats_with_cross_ink_into(
                    store,
                    &digest,
                    newt_native_storage::reading_state::ReadingStateRouter::absent,
                    &mut || stop.stopped(),
                    &crate::reader_hash::package_hash,
                    &mut stats.snap,
                );
                stats.status = match load {
                    BookStatsLoad::Ready => {
                        stats.snap.bind_visit(&mut stats.visit, clock, system_history_days(INPUT_CAPS.touch_first()));
                        BookStatsStatus::Loaded
                    }
                    BookStatsLoad::Empty => BookStatsStatus::Empty,
                    BookStatsLoad::Newer => BookStatsStatus::Fault(StatsAvailability::Newer),
                    BookStatsLoad::Cancelled => {
                        user_cancelled = stop.cancelled_by_user();
                        BookStatsStatus::Fault(StatsAvailability::Unavailable)
                    }
                    BookStatsLoad::Unavailable => BookStatsStatus::Fault(StatsAvailability::Unavailable),
                };
                if let Some(hints) = refresh_hints
                    && matches!(load, BookStatsLoad::Ready | BookStatsLoad::Empty)
                {
                    record_name_digest_hint(io, name, path, &digest, hints, &stop);
                }
            });
            // Capture Back/Power/touch that arrived during any read inside with_open
            // (including fast-path sd* reads), because Details retires CancelBack with
            // dispatch_back=false once with_open ends.
            user_cancelled |= stop.cancelled_by_user();
        });
        if home.bus.board.sd_mount_generation() != expected_mount || !mount_ok {
            self.drop_to_books(home, ui, logical, events);
        } else if user_cancelled {
            // Back (retired by Details' Screen::Other CancelBack), Power (dispatched
            // next as Sleep), and A4 touch (retired across the Details epoch) all
            // cancel Book stats entry cleanly; drop leading nav so Right+Back keeps
            // Book stats focused on Details and Right+Power sleeps immediately.
            events.queue.discard_navigation(back);
            *stats_slot = None;
        }
        true
    }
}

#[inline(never)]
fn load_book_archive_block(
    home: &mut Home<'_>,
    expected_mount: u16,
    digest: &[u8; 32],
    block: u16,
    out: &mut newt_core::book_days::BookDayBlock,
    queue: Option<&UiQueue<'_>>,
) -> BookArchiveLoad {
    if queue.is_some_and(|q| q.pending()) {
        return BookArchiveLoad::Cancelled;
    }
    let mut result = BookArchiveLoad::Unavailable;
    home.with_history_store(&mut |store, _, mount| {
        if mount != expected_mount {
            result = BookArchiveLoad::MountChanged;
            return;
        }
        let mut st = StatsStore::new(store);
        result = match load_day_block(&mut st, digest, block, out) {
            StatsLoad::Loaded => BookArchiveLoad::Loaded,
            StatsLoad::Absent => BookArchiveLoad::Absent,
            StatsLoad::Unsupported => BookArchiveLoad::Newer,
            StatsLoad::Corrupt | StatsLoad::Unavailable => BookArchiveLoad::Unavailable,
        };
    });
    result
}

/// Stage touch targets only once the view query has succeeded and is ready to draw,
/// so cancelling between archive blocks leaves previously published targets intact.
#[inline(never)]
fn render_book_stats_frame(
    title: &[u8],
    visit: &HistoryVisit,
    content: &BookStatsContent<'_>,
    bar: &SystemBar,
    logical: &mut Frame,
    touch: &mut DeviceTouch,
) {
    if let Some(touch) = touch.get() {
        render_book_stats_to(title, visit, content, bar, Some(logical), touch.stage(newt_core::frame::SCREEN));
    } else {
        render_book_stats_to(title, visit, content, bar, Some(logical), &mut ());
    }
}

/// Paint the active Book stats view into `logical`, reading archive blocks lazily only
/// when the active view requires them. Checks mount generation before every archive block
/// and aborts between blocks if input is queued.
#[inline(never)]
pub(crate) fn paint_book_stats(
    home: &mut Home<'_>,
    book: &mut Book,
    bar: &mut SystemBar,
    logical: &mut Frame,
    touch: &mut DeviceTouch,
    queue: Option<&UiQueue<'_>>,
) -> BookStatsPaint {
    let expected_mount = book.mount;
    if home.bus.board.sd_mount_generation() != expected_mount {
        return BookStatsPaint::MountChanged;
    }
    let Some(stats) = &mut book.stats else { return BookStatsPaint::Painted; };
    let BookStatsVisit {
        visit, status, snap, pending_paint,
        #[cfg(feature = "a4")]
        published_visit,
    } = stats;
    if queue.is_some_and(|q| q.pending()) {
        *pending_paint = true;
        return BookStatsPaint::Cancelled;
    }
    *pending_paint = false;
    if visit.clock_observed() && let Some(dst) = bar.clock.first_chunk_mut::<5>() {
        *dst = visit.clock_bar();
    }
    let title = &book.page.title;
    let count = system_history_days(INPUT_CAPS.touch_first());
    let mut simple = match *status {
        BookStatsStatus::Empty => Some(BookStatsContent::Empty),
        BookStatsStatus::Fault(avail) => Some(BookStatsContent::Fault(avail)),
        BookStatsStatus::Loaded if visit.view == HistoryView::AllTime => Some(BookStatsContent::AllTime(snap)),
        BookStatsStatus::Loaded => None,
    };
    if simple.is_none() {
        let mut load = |block, buf: &mut newt_core::book_days::BookDayBlock| {
            load_book_archive_block(home, expected_mount, &snap.digest, block, buf, queue)
        };
        let err = match visit.view {
            HistoryView::Days => {
                let mut days = HistoryDays::default();
                let r = if let Some(window) = visit.anchor.resolve(visit.oldest(), count) {
                    query_book_days_into(snap, visit.clock, window, &mut load, &mut days)
                } else { Ok(()) };
                if r.is_ok() { render_book_stats_frame(title, visit, &BookStatsContent::Days(&days), bar, logical, touch); }
                r.err()
            }
            HistoryView::Month | HistoryView::Year => {
                if let Some(date) = visit.calendar_date() {
                    let mut cal = HistoryCalendar::empty_book(
                        date, visit.view == HistoryView::Year, CivilDate::from_clock(visit.clock),
                    );
                    let r = HistoryCalendar::book_into(snap, &mut load, &mut cal);
                    if r.is_ok() {
                        visit.show_calendar(&cal, count);
                        render_book_stats_frame(title, visit, &BookStatsContent::Calendar(&cal), bar, logical, touch);
                    }
                    r.err()
                } else {
                    simple = Some(BookStatsContent::Undated);
                    None
                }
            }
            _ => {
                let mut tod = BookTimeOfDay::default();
                let r = query_book_time_of_day_into(snap, visit.clock, &mut load, &mut tod);
                if r.is_ok() { render_book_stats_frame(title, visit, &BookStatsContent::TimeOfDay(&tod), bar, logical, touch); }
                r.err()
            }
        };
        if let Some(stop) = err {
            simple = Some(match stop {
                BookQueryStop::Cancelled => {
                    *pending_paint = true;
                    return BookStatsPaint::Cancelled;
                }
                BookQueryStop::MountChanged => return BookStatsPaint::MountChanged,
                BookQueryStop::Newer | BookQueryStop::Unavailable => {
                    let avail = if stop == BookQueryStop::Newer {
                        StatsAvailability::Newer
                    } else {
                        StatsAvailability::Unavailable
                    };
                    *status = BookStatsStatus::Fault(avail);
                    BookStatsContent::Fault(avail)
                }
            });
        }
    }
    if let Some(content) = simple {
        render_book_stats_frame(title, visit, &content, bar, logical, touch);
    }
    #[cfg(feature = "a4")]
    { *published_visit = Some(*visit); }
    BookStatsPaint::Painted
}
