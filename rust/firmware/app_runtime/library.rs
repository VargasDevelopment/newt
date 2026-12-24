// SPDX-License-Identifier: MIT
//! Actual Library traversal and painting over the mounted UI I/O capability.
use super::AppRuntime;
use crate::{
    app_image::{Application, Home, Reader},
    library_covers::PreparedCovers,
    reader_image::cover_idle::{ShelfCoverState, shelf_view},
    rest_app::RestApp,
};
use newt_c3_board::{Error, MonotonicClock, wake_role};
use newt_core::{app::Screen, frame::Frame};
use newt_input_policy::UiControl;
use newt_library_current::{Catalog, LibraryStatus, scan::{self, FirmwareProgress, PaceNative, Report}};
use newt_native_io::LibraryFiles;
use newt_sdk_heap::Fixed;
use crate::reader_action::Trace;

/// Dithered covers ghost sooner than menus do. The A4 panel driver also turns a
/// fifth Fast paint into a clear; asking for it here arms touch for a clear.
/// A visit that arrives past this count waits for the shared limit, because the
/// driver has already cleared once.
#[cfg(feature = "a4")]
const SHELF_FAST_PAINTS: u8 = 4;

#[derive(Default)]
pub struct LibraryPaint {
    pub includes_cover: bool,
    pub view: u32,
    pub any_making: bool,
    pub mount_changed: bool,
}

impl Application<'_> {
    /// browse has already ended the reader's physical use before entering.
    /// The catalog is its sole fallible owner, retained only until book open.
    pub fn scan_library(&mut self, home: &mut Home<'_>, reader: &mut impl Reader, logical: &mut Frame,
        control: &UiControl<'_>, trace: Trace<'_>,
    ) -> Result<(), Error> {
        self.displayed.invalidate_touch(control);
        self.library.message = None;
        self.library.no_card = false;
        self.library.add_books_available = false;
        self.library.add_books_focused = false;
        self.library.add_books_page = None;
        newt_library_current_ui::invalidate_frame(&mut self.library);
        self.shelf_covers.invalidate();
        if home.bus.board.ensure_sd_mounted().is_err() {
            self.catalog = None;
            self.library.no_card = true;
            return Ok(());
        }
        let Some(mut catalog) = self.catalog.take().or_else(|| Fixed::try_new_with(Catalog::default)) else {
            self.library.message = Some(b"Library unavailable");
            return Ok(());
        };
        let clock = home.bus.board.monotonic_clock();
        #[cfg(feature = "dev-usb")]
        let started = clock.millis();
        let mut report = Report::default();
        let result = home.with_storage_io(|home, io| {
            io.with_library_folders(|folders| {
                let mut files = LibraryFiles::new(io);
                let mut native = ScanPace { clock, home, ui: self, reader, logical, control, trace, error: None };
                let mut pace = FirmwareProgress { native: &mut native, yielded: 0, loading_pending: true };
                let status = scan::scan(b"/newt-sd\0", &mut catalog, &mut report, folders, &mut files,
                    Some(&mut |kept, copy| crate::reader_image::same_books(io, kept, copy)), &mut pace, false);
                match native.error.take() { Some(error) => Err(error), None => Ok(status) }
            })
        });
        let result = match result {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(Error::Io),
            Err(error) => Err(error),
        };
        self.library.loading = false;
        if !matches!(result, Ok(LibraryStatus::Ok)) { catalog.reset(LibraryStatus::Unavailable); }
        self.library.add_books_available = cfg!(feature = "wifi-update") && catalog.status() == LibraryStatus::Ok;
        self.library.add_books_focused = self.library.add_books_available && catalog.size() == 0;
        self.library.message = catalog.notice().map(str::as_bytes);
        if catalog.size() == 0 { self.library.selected = 0; }
        else { self.library.selected = self.library.selected.min(catalog.size() - 1); }
        #[cfg(feature = "dev-usb")]
        {
            let omitted = catalog.omissions();
            let list = match report.list { scan::ListState::None => "none", scan::ListState::Kept => "kept",
                scan::ListState::Built => "built", scan::ListState::Ram => "ram" };
            let _ = super::trace::row(&mut home.bus.log, 159, format_args!(
                "LIBRARY result={} books={} outside={} same={} full={} names={} skipped={} stopped={} entries={} dirs={} cmp={} list={} walks={} runs={} ms={}\n",
                if catalog.status() == LibraryStatus::Ok { "ok" } else { "unavailable" }, catalog.size(),
                catalog.outside(), catalog.copies(), omitted.full, omitted.names, omitted.folders, u8::from(omitted.stopped),
                report.entries, report.folders, report.compared, list, report.walks, report.runs, clock.millis().wrapping_sub(started)));
        }
        self.visit = crate::rest_app::VisitState::Shelf(home.bus.board.sd_mount_generation());
        self.catalog = Some(catalog);
        result.map(|_| ())
    }

    /// Some preserves the renderer's full-shelf versus focus-only result and shelf cover status.
    pub fn paint_library(
        &mut self,
        home: &mut Home<'_>,
        logical: &mut Frame,
        force: bool,
        composition: super::display::Composition<'_>,
        shelf_state: ShelfCoverState,
        control: &UiControl<'_>,
        queue: Option<&newt_input_policy::native::UiQueue<'_>>,
        trace: Trace<'_>,
    ) -> Result<Option<LibraryPaint>, Error> {
        if self.app.screen != Screen::Library { return Ok(None); }
        let started = super::display::refresh_start(&mut home.bus.board);
        self.home_refresh.invalidate();
        self.home_cover.release();
        let mut bar = home.clock.read_system_bar(&mut home.bus, &self.info, false);
        bar.modality = self.displayed.modality.current();
        let painted = if let crate::rest_app::VisitState::Details(book) = &mut self.visit {
            self.shelf_covers.invalidate();
            if book.stats.is_some() {
                use crate::reader_image::book_details::{BookStatsPaint, paint_book_stats};
                #[cfg(feature = "dev-usb")]
                let _stage = trace.scope(crate::reader_action::ActionStage::BOOK_STATS_VIEW);
                #[cfg(not(feature = "dev-usb"))]
                let _ = trace;
                let result = paint_book_stats(home, book, &mut bar, logical, &mut self.displayed.touch, queue);
                match result {
                    BookStatsPaint::Painted => LibraryPaint::default(),
                    BookStatsPaint::Cancelled => return Ok(None),
                    BookStatsPaint::MountChanged => {
                        self.visit = crate::rest_app::VisitState::Shelf(home.bus.board.sd_mount_generation());
                        return Ok(Some(LibraryPaint { mount_changed: true, ..LibraryPaint::default() }));
                    }
                }
            } else {
                #[cfg(feature = "dev-usb")]
                let _back_stage = core::mem::take(&mut book.stats_back_mark)
                    .then(|| trace.scope(crate::reader_action::ActionStage::BOOK_STATS_BACK));
                if let Some(touch) = self.displayed.touch.get() {
                    book.page.render(logical, &bar, touch.stage(newt_core::frame::SCREEN));
                } else {
                    book.page.render(logical, &bar, &mut ());
                }
                LibraryPaint::default()
            }
        } else if let Some(page) = self.library.add_books_page {
            self.shelf_covers.invalidate();
            if let Some(touch) = self.displayed.touch.get() {
                newt_library_current_ui::render_add_books_to(page, logical, &bar, touch.stage(newt_core::frame::SCREEN));
            } else {
                newt_library_current_ui::render_add_books(page, logical, &bar);
            }
            LibraryPaint { includes_cover: false, view: 0, any_making: false, mount_changed: false }
        } else if self.library.loading || self.library.no_card || self.catalog.is_none() {
            self.shelf_covers.invalidate();
            let full = if let Some(touch) = self.displayed.touch.get().filter(|_| !self.library.loading) {
                let targets = touch.stage(newt_core::frame::SCREEN);
                let epoch = targets.generation();
                newt_library_current_ui::paint_without_files_with_targets(&mut self.library, Some(logical), &bar, targets, epoch)
            } else {
                newt_library_current_ui::paint_without_files(&mut self.library, Some(logical), &bar)
            };
            if !full {
                return Ok(None);
            }
            LibraryPaint { includes_cover: true, view: 0, any_making: false, mount_changed: false }
        } else {
            let mount_gen = home.bus.board.sd_mount_generation();
            if self.shelf_covers.check_fresh(mount_gen, shelf_state.cover_generation) {
                newt_library_current_ui::invalidate_frame(&mut self.library);
            }
            let Self { app, library, shelf_covers, tiny, pause, visit, installed, prompt, quick_start, catalog, displayed, .. } = self;
            let mut runtime = AppRuntime { rest: RestApp { app, library, tiny, pause, visit, definition: installed.running(), prompt }, quick_start };
            let Some(painted) = home.with_storage_io(|_, io| {
                let mut files = LibraryFiles::new(io);
                let view = catalog.as_deref_mut()
                    .filter(|c| c.status() == LibraryStatus::Ok && c.size() > 0)
                    .map_or(0, |c| {
                        let (first, count) = runtime.rest.library.shelf_span();
                        c.with_shelf_names(&mut files, first, count, |names| {
                            let view = shelf_view(names, false);
                            // A changed or unreadable window cannot reuse the old pixels.
                            if names.is_empty() || !shelf_state.active || shelf_state.view != view {
                                newt_library_current_ui::invalidate_frame(runtime.rest.library);
                            }
                            view
                        })
                    });
                let snapshot = newt_library_current_ui::ShelfCoverSnapshot {
                    view: shelf_state.view,
                    cover_generation: shelf_state.cover_generation,
                    settled_slots: shelf_state.settled_slots,
                    active: shelf_state.active,
                    all_stopped: shelf_state.all_stopped,
                    paused_retryable: shelf_state.paused_retryable,
                };
                let cached_slots = shelf_covers.slots_for(view, mount_gen, &snapshot);
                let had_cached = cached_slots.is_some();
                let mut native = io.port();
                let mut covers = PreparedCovers::for_library(&mut native, shelf_state, view, cached_slots);
                let includes_cover = if let Some(touch) = displayed.touch.get() {
                    let targets = touch.stage_shelf();
                    let epoch = targets.generation();
                    newt_library_current_ui::paint_with_targets(catalog.as_deref_mut(), &mut files,
                        runtime.rest.library, Some(logical), &bar, Some(&mut covers), targets, epoch)
                } else {
                    runtime.paint_library(&bar, catalog.as_deref_mut(), &mut files, Some(logical), Some(&mut covers))?
                };
                let painted_slots = *covers.painted_slots();
                let any_making = covers.any_making();
                drop(covers);
                if includes_cover {
                    shelf_covers.record(view, mount_gen, &snapshot, &painted_slots);
                } else if !had_cached {
                    shelf_covers.clear_slots();
                }
                Some(LibraryPaint { includes_cover, view, any_making, mount_changed: false })
            })? else { return Ok(None); };
            #[cfg(feature = "a4")]
            self.ui_refresh.clear_at(SHELF_FAST_PAINTS);
            painted
        };
        #[cfg(feature = "a4")]
        if self.frontlight_allowed() && let Some(drawer) = &self.displayed.frontlight {
            drawer.compose(logical, newt_core::preferences::Orientation::Portrait);
        }
        #[cfg(feature = "dev-usb")]
        let panels = Some(&mut *self.panels);
        #[cfg(not(feature = "dev-usb"))]
        let panels = None;
        self.displayed.publish_touch(control);
        self.displayed.binary(&mut home.bus.board, logical, &mut self.ui_refresh, panels, force, started, composition, control)?;
        #[cfg(feature = "dev-usb")]
        self.runtime_lows.painted(self.app.screen);
        Ok(Some(painted))
    }
}

struct ScanPace<'a, 'home, 'app, 'task, R> {
    clock: MonotonicClock,
    home: &'a mut Home<'home>,
    ui: &'a mut Application<'app>,
    reader: &'a mut R,
    logical: &'a mut Frame,
    control: &'a UiControl<'task>,
    trace: Trace<'a>,
    error: Option<Error>,
}
impl<R: Reader> PaceNative for ScanPace<'_, '_, '_, '_, R> {
    fn milliseconds(&mut self) -> u32 { self.clock.millis() }
    fn delay_one_millisecond(&mut self) { crate::app_power::delay_ms(1); }
    fn loading(&mut self) {
        if let Some(touch) = self.ui.displayed.touch.get() { touch.invalidate(); }
        self.ui.app.screen = Screen::Library;
        self.ui.library.loading = true;
        self.ui.press = crate::app_image::PressState::Idle;
        // A wake trace's Books target is the finished shelf, never this card.
        wake_role!(Working(newt_reader_ui::SlowWork::Loading));
        match self.ui.paint_library(self.home, self.logical, false, super::display::Composition::scoped(self.trace), ShelfCoverState::default(), self.control, None, self.trace) {
            Ok(Some(painted)) => self.reader.note_library_paint(painted.view, painted.any_making, self.clock.millis()),
            Ok(None) => {}
            Err(error) => self.error = Some(error),
        }
        self.ui.library.loading = false;
    }
}
