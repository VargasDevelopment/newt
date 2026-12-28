// SPDX-License-Identifier: MIT
//! Per-book reading statistics visit: entry lookup, input dispatch, and lazy view painting.
use super::{
    Book,
    identity::{hash_epub_digest, record_name_digest_hint},
};
use super::super::{
    BOOK_PATH_BYTES, Runtime, YieldCadence, book_path, cover_producer::io::Control,
    lookup_name_digest, millis,
};
use crate::{app_image::{Application, Events, Home}, rest_app::VisitState};
use core::ffi::CStr;
use newt_core::{
    app::Action,
    book_days::BookDayBlock,
    book_days_store::load_day_block,
    frame::{Frame, INPUT_CAPS},
    reading_history::{
        BookStatsSnapshot, BookStop, BookTimeOfDay, CivilDate, HistoryCalendar, HistoryDays,
        HistoryDispatch, HistoryTab, HistoryTap, HistoryView, HistoryVisit,
        load_book_stats_with_cross_ink_into, query_book_days_into, query_book_time_of_day_into,
        system_history_days,
    },
    reading_stats_store::StatsStore,
};
use newt_device_ui::{reading_history::{BookStatsContent, render_book_stats_to}, stats::StatsAvailability};
use newt_input_policy::{UiControl, native::UiQueue, touch_dispatch::DeviceTouch};
use newt_native_storage::{Authority, SourceHintLookup};
use newt_system_ui::SystemBar;

pub struct BookStatsVisit {
    visit: HistoryVisit,
    state: Result<(), BookStop>,
    snap: BookStatsSnapshot,
    pub pending_paint: bool,
    /// True once this visit has painted at least one frame, so an Activation
    /// queued during the entry lookup cannot open the book from an unshown Empty page.
    painted: bool,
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

fn availability(stop: BookStop) -> StatsAvailability {
    match stop {
        BookStop::Newer => StatsAvailability::Newer,
        // Cancelled and MountChanged are never stored in `BookStatsVisit.state`;
        // map exhaustively to Unavailable so new variants require an explicit decision.
        BookStop::Unavailable | BookStop::Cancelled | BookStop::MountChanged => {
            StatsAvailability::Unavailable
        }
    }
}

impl BookStatsVisit {
    pub(crate) fn is_loaded(&self) -> bool {
        self.state.is_ok() && !self.snap.is_empty()
    }

    #[inline(never)]
    pub fn select_tap(&mut self, index: u8) -> bool {
        if !self.is_loaded() { return false; }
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
        if self.is_loaded() {
            let touch = INPUT_CAPS.touch_first();
            let days = system_history_days(touch);
            // No tabs in Book stats: X3 side keys act as Prev/Next (vertical = false).
            return match self.visit.dispatch_with_input(action, touch, false, days) {
                HistoryDispatch::Ignored => BookStatsIntent::Ignore,
                HistoryDispatch::Repaint => BookStatsIntent::Stay,
                HistoryDispatch::LeaveToHome => BookStatsIntent::Leave,
                HistoryDispatch::Sleep => BookStatsIntent::ExitToShelf,
            };
        }
        if self.state.is_ok() && action == Action::Activate {
            return if self.painted { BookStatsIntent::ExitToShelf } else { BookStatsIntent::Ignore };
        }
        if action == Action::Back { BookStatsIntent::Leave } else { BookStatsIntent::Ignore }
    }
}

struct StatsStop<'a, 'q> {
    queue: &'a UiQueue<'q>,
    control: &'a UiControl<'q>,
    cadence: YieldCadence,
}

impl StatsStop<'_, '_> {
    fn user_cancelled(&self) -> bool {
        let now = millis();
        let _ = self.control.cancelled_at(now);
        self.queue.panel_pending() || self.control.snapshot(now).reason & 1 != 0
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

impl Runtime {
    #[inline(never)]
    pub(in super::super) fn book_stats(
        &mut self,
        home: &mut Home<'_>,
        ui: &mut Application<'_>,
        logical: &mut Frame,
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
            state: Err(BookStop::Unavailable),
            snap: BookStatsSnapshot::default(),
            pending_paint: false,
            painted: false,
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
                let hint = lookup_name_digest(io, name, path, &stop, &mut digest);
                if stop.stopped() { return; }
                match hint {
                    SourceHintLookup::Matched => {}
                    SourceHintLookup::NoHint | SourceHintLookup::Mismatch => {
                        let Some(hints) = hash_epub_digest(io, path_cstr, logical, &stop, &mut digest) else {
                            return;
                        };
                        refresh_hints = Some(hints);
                    }
                    SourceHintLookup::Newer => {
                        stats.state = Err(BookStop::Newer);
                        return;
                    }
                    SourceHintLookup::Error => return,
                }
                let load = load_book_stats_with_cross_ink_into(
                    store,
                    &digest,
                    newt_native_storage::reading_state::ReadingStateRouter::absent,
                    &mut || stop.stopped(),
                    &crate::reader_hash::package_hash,
                    &mut stats.snap,
                );
                if stop.stopped() { return; }
                stats.state = load;
                if load.is_ok() {
                    stats.snap.bind_visit(&mut stats.visit, clock, system_history_days(INPUT_CAPS.touch_first()));
                    // Best-effort cache refresh after stats have already loaded within budget:
                    // a slow hint write must not retract valid loaded stats (and if promote
                    // completed, UI status stays consistent with the published .SHN).
                    if let Some(hints) = refresh_hints {
                        record_name_digest_hint(io, name, path, &digest, hints, &stop);
                    }
                }
            });
            // Capture Back/Power/touch that arrived during any read or hint write inside
            // with_open, because Details retires CancelBack with dispatch_back=false.
            user_cancelled = stop.user_cancelled();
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
    out: &mut BookDayBlock,
    queue: Option<&UiQueue<'_>>,
) -> Result<(), BookStop> {
    if queue.is_some_and(|q| q.pending()) {
        return Err(BookStop::Cancelled);
    }
    let mut result = Err(BookStop::Unavailable);
    home.with_history_store(&mut |store, _, mount| {
        if mount != expected_mount {
            result = Err(BookStop::MountChanged);
            return;
        }
        let mut st = StatsStore::new(store);
        result = BookStop::check_load(load_day_block(&mut st, digest, block, out));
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
        visit, state, snap, pending_paint, painted,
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
    let mut simple = match *state {
        Err(stop) => Some(BookStatsContent::Fault(availability(stop))),
        Ok(()) if snap.is_empty() => Some(BookStatsContent::Empty),
        Ok(()) if visit.view == HistoryView::AllTime => Some(BookStatsContent::AllTime(snap)),
        Ok(()) => None,
    };
    if simple.is_none() {
        let mut load = |block, buf: &mut BookDayBlock| {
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
                BookStop::Cancelled => {
                    *pending_paint = true;
                    return BookStatsPaint::Cancelled;
                }
                BookStop::MountChanged => return BookStatsPaint::MountChanged,
                BookStop::Newer | BookStop::Unavailable => {
                    *state = Err(stop);
                    BookStatsContent::Fault(availability(stop))
                }
            });
        }
    }
    if let Some(content) = simple {
        render_book_stats_frame(title, visit, &content, bar, logical, touch);
    }
    *painted = true;
    #[cfg(feature = "a4")]
    { *published_visit = Some(*visit); }
    BookStatsPaint::Painted
}
