// SPDX-License-Identifier: MIT
//! Read-only Reading history composition for `Screen::Stats`.
//! Observe the clock once and check the mounted snapshot on each composition.
use crate::{
    app_runtime::{history_cache::{BookDetails, HistoryCache}, home_refresh::HomeRefresh},
    home_startup::{FirmwareCard, HomeRuntime},
    nvs::{self, NvsBlobBackend},
    reading_state_medium::MountedStateMedium,
    stats_clock::read_stats_session_clock,
};
use newt_native_io::{OsNative, UiIo};
use newt_native_storage::reading_state::ReadingStateRouter;
#[cfg(feature = "hub")]
use newt_core::reading_stats::peer::Overlay;
use core::fmt::Write;
use newt_core::{
    crossink_stats::CrossInkGlobalCopy,
    reading_history::{
        AccountingCheck, ArchiveStatus, BookChart, BookResult, BookSummary, CivilDate, DaysQuery, DaysWindowAnchor, HistoryActivity,
        HistoryCalendar, HistoryCompare, HistoryHabits, HistoryOverview, HistoryView, HistoryVisit, Lookup,
        Retrospective, classify_ledger_load, query_history_activity_into,
        query_history_compare_into, query_history_days, query_history_habits_into,
        query_history_overview, query_history_periods, query_retrospective_into,
    },
    crosspoint_import::load_stats_imports,
    reading_stats::{CrossInkHistory, StatsState},
    reading_stats_service::StatsResult,
    reading_stats_store::{StatsBackend, StatsLoad, StatsStore},
    stats_clock::StatsClock,
};
#[cfg(not(feature = "hub"))]
use newt_core::stats_graph_data::{cross_ink_global_periods, cross_ink_global_weekdays};
use newt_device_ui::{
    reading_history::{HistoryContent, ReadingHistoryView},
    stats::StatsAvailability,
};

#[path = "statistics_books.rs"]
mod books;

impl<L: Write, N, P> HomeRuntime<'_, L, N, P> {
    #[inline(never)]
    pub(crate) fn observe_history_clock(
        &mut self, visit: &mut HistoryVisit,
    ) -> (newt_core::stats_clock::StatsClock, [u8; 5]) {
        let (zone, format) = (self.clock.zone(), self.clock.format());
        visit.observe_clock_with_bar(|text| {
            crate::board_clock::read_system_and_stats_clock(&mut self.bus, zone, format, text)
        })
    }
}

impl<L: Write, N: nvs::Native> HomeRuntime<'_, L, N, FirmwareCard> {
    #[cfg(feature = "hub")]
    pub(crate) fn with_sync_stats<T>(&mut self, use_card: impl FnOnce(
        &mut OsNative<'_>, &mut newt_native_storage::reading_state::StateFacts, &[u8; 32],
        newt_core::reading_stats_sync::Creator, &mut [u8],
    ) -> Option<T>) -> Option<T> {
        let mut use_card = Some(use_card);
        let mut out = None;
        self.with_sync_stats_dyn(&mut |port, facts, collection, creator, scratch| {
            if let Some(call) = use_card.take() {
                out = call(port, facts, collection, creator, scratch);
            }
        });
        out
    }

    #[cfg(feature = "hub")]
    #[inline(never)]
    fn with_sync_stats_dyn(&mut self, use_card: &mut dyn FnMut(
        &mut OsNative<'_>, &mut newt_native_storage::reading_state::StateFacts, &[u8; 32],
        newt_core::reading_stats_sync::Creator, &mut [u8],
    )) {
        use newt_native_storage::{hub_reading, hub_stats, reading_state::FIRMWARE_STATE};
        use newt_phased_reader::phase_storage::BuildLoan;
        let Some(identity) = crate::hub_keys::public_identity(&mut self.nvs) else { return; };
        let Some(creator) = hub_stats::creator(&identity.device) else { return; };
        let _ = self.with_reader_io(|scope| {
            let _ = scope.bus.panel.with_parse(|scratch| {
                let mut port = scope.io.port();
                if hub_reading::active_collection(&mut port, scope.facts, FIRMWARE_STATE, scratch).ok()
                    != Some(identity.collection)
                {
                    return;
                }
                use_card(&mut port, scope.facts, &identity.collection, creator, scratch);
            });
        });
    }

    /// Load the validated 24-byte synced All-time view before `paint_system_ready`
    /// places `ReadingHistoryView` on the loop-task stack.
    #[cfg(feature = "hub")]
    #[inline(never)]
    pub(crate) fn synced_all_time_view(&mut self) -> Option<newt_native_storage::hub_stats::View> {
        if !self.facts.barrier_owed() {
            self.with_sync_stats(|port, facts, collection, creator, scratch| {
                newt_native_storage::hub_stats::load_view(
                    port, facts, newt_native_storage::reading_state::FIRMWARE_STATE,
                    collection, scratch, creator,
                )
            })
        } else {
            None
        }
    }

    /// Read the other Newts' months into `frame`, before anything is drawn
    /// there and before `ReadingHistoryView` is on the loop-task stack.
    #[cfg(feature = "hub")]
    #[inline(never)]
    pub(crate) fn load_peer_months(&mut self, frame: &mut [u8]) {
        if !self.facts.barrier_owed() {
            let _ = self.with_storage_io(|home, io| {
                newt_native_storage::hub_stats::months::load(&mut io.port(), &mut home.facts, frame);
            });
        }
    }

    /// Read what the other Newts say of books into `out`: how many parts, and
    /// the mark of this card's own origin.
    #[cfg(feature = "hub")]
    #[inline(never)]
    fn load_peer_books(&mut self, out: &mut [u8]) -> Option<(usize, u32)> {
        let settled = !self.facts.barrier_owed();
        settled.then(|| self.with_sync_stats(|port, facts, collection, _, _| {
            newt_native_storage::hub_stats::books::load(port, facts, collection, out)
        })).flatten()
    }

    #[inline(never)]
    pub(crate) fn with_history_store(&mut self, read: &mut dyn for<'s, 'io> FnMut(
        &mut ReadingStateRouter<'s, NvsBlobBackend<'s, N>, OsNative<'io>,
            MountedStateMedium<'s, 's, 's, 'io, OsNative<'io>>>, &'io UiIo, u16,
    )) -> bool {
        // A pending durability barrier would turn even a read into an SD write.
        if self.facts.barrier_owed() { return false; }
        self.with_storage_io(|home, io| {
            let mut medium = MountedStateMedium::new(io, None);
            let mut port = io.port();
            let mut store = ReadingStateRouter::new(NvsBlobBackend::new(&mut home.nvs),
                &mut home.facts, &mut medium, &mut port);
            read(&mut store, io, home.bus.board.sd_mount_generation());
        }).is_ok()
    }

    fn history_store<R>(&mut self, read: impl for<'s, 'io> FnOnce(
        &mut ReadingStateRouter<'s, NvsBlobBackend<'s, N>, OsNative<'io>,
            MountedStateMedium<'s, 's, 's, 'io, OsNative<'io>>>, &'io UiIo, u16,
    ) -> R) -> Option<R> {
        let mut read = Some(read);
        let mut out = None;
        self.with_history_store(&mut |store, io, mount| {
            if let Some(f) = read.take() { out = Some(f(store, io, mount)); }
        }).then_some(())?;
        out
    }

    #[inline(never)]
    pub(crate) fn count_history(&mut self, cache: &mut HomeRefresh, queue: &newt_input_policy::native::UiQueue<'_>) -> bool {
        if !matches!(cache, HomeRefresh::Counting) { return false; }
        let mut counted = None;
        self.with_history_store(&mut |store, _, mount| {
            if let Ok(ledger) = newt_core::reading_stats_service::count_saved_stats(store, None, Some(&mut || queue.pending())) {
                counted = HistoryCache::counted(mount, ledger);
            }
        });
        if queue.pending() { return false; }
        *cache = counted.map_or(HomeRefresh::CountFailed, HomeRefresh::Stats);
        true
    }

    /// Uses the sole State router. The callback is invoked only without a
    /// Board pixel/parser loan; the logical application frame is independent.
    pub fn read_stats_screen(
        &mut self, visit: &mut HistoryVisit, count: u8, cache: &mut HomeRefresh,
        view: &mut ReadingHistoryView,
        #[cfg(feature = "hub")] synced: Option<&newt_native_storage::hub_stats::View>,
        #[cfg(feature = "hub")] peers: &[u8],
    ) {
        let clock = visit.observe_clock(|| {
            read_stats_session_clock(&mut self.bus.board, self.clock.zone(), None)
        });
        if visit.counting() {
            view.availability = StatsAvailability::Counting;
            return;
        }
        let mut result = StatsResult::Unavailable;
        #[cfg(feature = "hub")]
        let overlay = crate::hub_keys::public_identity(&mut self.nvs)
            .map_or_else(Overlay::default, |id| Overlay::new(peers, &id.collection, clock));
        self.with_history_store(&mut |store, _, mount| {
            #[cfg(not(feature = "hub"))]
            { result = read_history(store, clock, visit, count, view, cache, mount); }
            #[cfg(feature = "hub")]
            { result = read_history(store, clock, visit, count, view, cache, mount, &overlay, synced); }
        });
        view.availability = match result {
            StatsResult::Done => StatsAvailability::Ready,
            StatsResult::Unseeded => StatsAvailability::Counting,
            StatsResult::Unsupported => StatsAvailability::Newer,
            _ => StatsAvailability::Unavailable,
        };
        if view.availability != StatsAvailability::Ready {
            if result == StatsResult::Unseeded {
                *cache = HomeRefresh::Counting;
            } else {
                cache.invalidate();
            }
            visit.observe_snapshot(0, false, None, None, count);
            view.content = HistoryContent::None;
        }
    }
}

#[cfg_attr(feature = "hub", allow(clippy::too_many_arguments))]
fn read_history<B: StatsBackend>(
    store: &mut B,
    clock: StatsClock,
    visit: &mut HistoryVisit,
    count: u8,
    view: &mut ReadingHistoryView,
    cache: &mut HomeRefresh,
    mount: u16,
    #[cfg(feature = "hub")] overlay: &Overlay<'_>,
    #[cfg(feature = "hub")] synced: Option<&newt_native_storage::hub_stats::View>,
) -> StatsResult {
    let mut stats = StatsStore::new(store);
    let mut state = StatsState::default();
    let loaded = stats.load_ledger(&mut state);
    let counted = matches!(cache, HomeRefresh::Stats(saved)
        if saved.mount == mount && saved.use_count(loaded, &mut state));
    if !counted && loaded != StatsLoad::Loaded {
        if matches!(cache, HomeRefresh::CountFailed) { return StatsResult::Unavailable; }
        return classify_ledger_load(loaded);
    }
    let Some(ledger) = state.seeded() else {
        return StatsResult::Unseeded;
    };
    let mut copy = CrossInkGlobalCopy::default();
    let mut history = CrossInkHistory::default();
    let imported = load_stats_imports(stats.store(), &mut copy, &mut history);
    let (import_status, ink_status) = (imported.status, imported.cross_ink);
    let ink_seconds = imported.cross_ink_seconds;
    // Book lookups bind to this card's own snapshot.
    let rev = imported.revision(ledger, &history);
    let present = imported.present;
    #[cfg(feature = "hub")]
    let peer_import = !import_status.is_error() && overlay.larger_import(&mut history);
    #[cfg(feature = "hub")]
    let (present, import_status) = if peer_import {
        (true, ArchiveStatus::Loaded)
    } else {
        (present, import_status)
    };
    let cross_ref = present.then_some(&history);
    #[cfg(feature = "hub")]
    let (local, merged) = (ledger, overlay.ledger(ledger));
    #[cfg(feature = "hub")]
    let ledger = &merged;
    // A replacement card can have the same revision, even with different archives.
    if matches!(cache, HomeRefresh::Stats(saved) if saved.mount != mount) {
        visit.observe_snapshot(0, false, None, None, count);
    }
    let same_rev = visit.snapshot_rev() == rev;
    if !same_rev || !matches!(cache, HomeRefresh::Stats(_)) {
        visit.bind_calendar(ledger.oldest_month(), ledger.newest_month());
        if !counted {
            cache.invalidate();
            *cache = HomeRefresh::Stats(HistoryCache::start(mount));
        }
    }
    let HomeRefresh::Stats(saved) = cache else { return StatsResult::Unavailable; };
    if import_status == ArchiveStatus::Unavailable { saved.months.clear_months(); }
    if !same_rev || visit.lookup != Lookup::Ready { saved.books = None; }
    let details = saved.books.as_deref();
    let books = details.map(|b| &b.result);
    let summary = match books {
        Some(BookResult::Summary(s)) => *s,
        _ => BookSummary::default(),
    };
    #[cfg_attr(not(feature = "hub"), allow(unused_mut))]
    let mut archive = |month, out: &mut _| saved.months.load(&mut stats, month, out);
    #[cfg(not(feature = "hub"))]
    let mut load = archive;
    #[cfg(feature = "hub")]
    let mut load = |month, out: &mut _| overlay.load(local, month, out, &mut archive);

    let prior_future = same_rev && visit.future_activity_seen();
    let today = CivilDate::from_clock(clock);
    let opening = !visit.ready();
    // Days binds its own observed window after the query.
    if visit.view != HistoryView::Days {
        visit.observe_snapshot(rev, true, today, None, count);
    }
    match visit.view {
        HistoryView::AllTime => {
            let overview = query_history_overview(ledger, clock, load, cross_ref, import_status, opening);
            match overview {
                HistoryOverview::Year(calendar) => {
                    apply_accounting(visit, calendar.accounting, calendar.future_activity_seen || prior_future);
                    visit.note_year_landed();
                    visit.show_calendar(&calendar, count);
                    view.content = HistoryContent::Calendar(calendar);
                }
                HistoryOverview::AllTime(mut summary) => {
                    summary.future_activity_seen |= prior_future;
                    if summary.future_activity_seen {
                        summary.today_verified = false;
                        summary.week_verified = false;
                        summary.streaks_verified = false;
                        summary.accounting_verified = false;
                    }
                    visit.note_future_activity(summary.future_activity_seen);
                    visit.set_accounting_verified(summary.accounting_verified);
                    let read = ledger.leased() || ledger.total_seconds() != 0;
                    // Reading without a day has sessions alone.
                    #[cfg(feature = "hub")]
                    let read = read || ledger.total_sessions() != 0;
                    visit.offer_books(read);
                    if let Some(BookResult::Summary(s)) = books {
                        summary.unfinished = s.count;
                    }
                    #[cfg(feature = "hub")]
                    {
                        summary.all_readers = overlay.present();
                        summary.synced = synced.is_some() || summary.all_readers;
                        if let Some(synced) = synced {
                            // Undated reading and a peer that syncs totals
                            // alone reach only this view.
                            let [seconds, turns] = synced.apply([local.total_seconds(), local.total_pages()],
                                [summary.imported_seconds, summary.imported_pages]);
                            summary.summary.total_seconds = summary.summary.total_seconds.max(seconds);
                            summary.summary.pages = summary.summary.pages.max(turns);
                        }
                    }
                    view.content = HistoryContent::AllTime(summary);
                }
            }
        }
        HistoryView::Month | HistoryView::Year => {
            if let Some(date) = visit.calendar_date() {
                let mut calendar = HistoryCalendar::query(date, visit.view == HistoryView::Year, today, ledger, cross_ref, load);
                calendar.future_activity_seen |= prior_future;
                apply_accounting(visit, calendar.accounting, calendar.future_activity_seen);
                visit.show_calendar(&calendar, count);
                view.content = HistoryContent::Calendar(calendar);
            } else {
                view.content = HistoryContent::Undated;
            }
        }
        HistoryView::Days => {
            #[cfg(feature = "hub")]
            let weekdays = overlay.weekdays(
                peer_import, ink_status == ArchiveStatus::Loaded,
                &copy.bytes[..usize::from(copy.size)], &history,
            );
            #[cfg(not(feature = "hub"))]
            let mut weekdays = [0; 7];
            #[cfg(not(feature = "hub"))]
            if ink_status == ArchiveStatus::Loaded {
                cross_ink_global_weekdays(&copy.bytes[..usize::from(copy.size)], &mut weekdays);
            }
            let query = DaysQuery {
                clock,
                cross_ink: &history,
                weekdays: &weekdays,
                import_status,
                anchor: if same_rev { visit.anchor } else { DaysWindowAnchor::default() },
                cached_oldest: if same_rev { visit.oldest() } else { None },
                count,
            };
            let (mut days, oldest, anchor_end) = query_history_days(ledger, &query, load);
            days.future_activity_seen |= prior_future;
            visit.observe_snapshot(rev, true, anchor_end, oldest, count);
            apply_accounting(visit, days.accounting, days.future_activity_seen);
            visit.note_future_activity(days.future_activity_seen);
            view.content = HistoryContent::Days(days);
        }
        HistoryView::Activity => {
            if let Some(date) = visit.calendar_date() {
                view.content = HistoryContent::Activity(HistoryActivity::default());
                if let HistoryContent::Activity(ref mut activity) = view.content {
                    query_history_activity_into(
                        date.month_key(),
                        today,
                        ledger,
                        cross_ref,
                        None,
                        same_rev && visit.accounting_verified(),
                        load,
                        activity,
                    );
                    let future = &mut activity.future_activity_seen;
                    if settle_insights(visit, prior_future, activity.accounting, future, &mut activity.insights) {
                        activity.plotted_means = 0;
                        activity.adjacent_mean_pairs = 0;
                        activity.max_mean_num_sec = 0;
                    }
                }
            } else {
                view.content = HistoryContent::Undated;
            }
        }
        HistoryView::Habits => {
            if let Some(date) = visit.calendar_date() {
                // Built in place: the payload never crosses a stack frame by value.
                view.content = HistoryContent::Habits(HistoryHabits::default());
                if let HistoryContent::Habits(ref mut habits) = view.content {
                    let reconciled = same_rev && visit.accounting_verified();
                    query_history_habits_into(date.month_key(), today, ledger, cross_ref, reconciled, &mut load, habits);
                    let future = &mut habits.future_activity_seen;
                    settle_insights(visit, prior_future, habits.accounting, future, &mut habits.insights);
                }
            } else {
                view.content = HistoryContent::Undated;
            }
        }
        HistoryView::Compare => {
            view.content = HistoryContent::Compare(HistoryCompare::default());
            if let HistoryContent::Compare(ref mut compare) = view.content {
                let reconciled = same_rev && visit.accounting_verified();
                query_history_compare_into(today, ledger, cross_ref, reconciled, &mut load, compare);
                let future = &mut compare.future_activity_seen;
                settle_insights(visit, prior_future, compare.accounting, future, &mut compare.lead);
                visit.offer_books(!*future && !compare.inconsistent_totals
                    && compare.earlier.complete() && compare.later.complete());
                compare.books = summary;
            }
        }
        HistoryView::ByBook => {
            // Books stay on the card that holds their history.
            #[cfg(feature = "hub")]
            let (ledger, mut load) = (local, archive);
            if let Some(date) = visit.calendar_date() {
                view.content = HistoryContent::ByBook(BookChart::default());
                if let HistoryContent::ByBook(chart) = &mut view.content {
                    if let Some(BookDetails { result: BookResult::Examples(rows, partial), titles }) = details {
                        chart.rows = *rows;
                        chart.titles = *titles;
                        chart.partial = *partial;
                    }
                    chart.query(date.month_key(), today, ledger, &mut load);
                    visit.offer_books(!prior_future && chart.elapsed > 0 && ledger.oldest_month() != 0);
                }
            } else {
                view.content = HistoryContent::Undated;
            }
        }
        HistoryView::Monthly | HistoryView::Annual => {
            if let Some(date) = visit.calendar_date() {
                let titles = details.map_or_else(Default::default, |b| [b.titles[0], b.titles[1]]);
                view.content = HistoryContent::Retrospective(Retrospective::default(), summary, titles);
                if let HistoryContent::Retrospective(ref mut review, _, _) = view.content {
                    query_retrospective_into(
                        date, visit.view == HistoryView::Annual, today, ledger, cross_ref,
                        visit.accounting_verified(), &mut load, review,
                    );
                    review.future_activity_seen |= prior_future;
                    apply_accounting(visit, review.accounting, review.future_activity_seen);
                    visit.note_future_activity(review.future_activity_seen);
                    visit.offer_books(review.available());
                }
            } else {
                view.content = HistoryContent::Undated;
            }
        }
        HistoryView::TimeOfDay => {
            #[cfg(feature = "hub")]
            let (periods, ink_seconds, hide_note) = overlay.periods(
                peer_import, ink_status == ArchiveStatus::Loaded,
                &copy.bytes[..usize::from(copy.size)], ink_seconds, &history,
            );
            #[cfg(not(feature = "hub"))]
            let mut periods = [0; 4];
            #[cfg(not(feature = "hub"))]
            if ink_status == ArchiveStatus::Loaded {
                cross_ink_global_periods(&copy.bytes[..usize::from(copy.size)], &mut periods);
            }
            let total = ledger.total_seconds().saturating_add(history.seconds);
            let mut graph = query_history_periods(
                ledger, clock, load, &periods, ink_seconds, cross_ref, import_status, total,
            );
            #[cfg(feature = "hub")]
            if hide_note {
                graph.has_cross_ink = false;
            }
            graph.future_activity_seen |= prior_future;
            if graph.future_activity_seen {
                graph.exact_unknown_supported = false;
                graph.graph.unknown_seconds = 0;
            }
            visit.set_accounting_verified(graph.accounting_verified && !graph.future_activity_seen);
            visit.note_future_activity(graph.future_activity_seen);
            view.content = HistoryContent::TimeOfDay(graph);
        }
    }
    StatsResult::Done
}

/// Fold a rollback seen earlier in this revision into an Insights payload, settle accounting and
/// withdraw the statement. Returns whether a rollback was seen, so callers drop derived values.
fn settle_insights(
    visit: &mut HistoryVisit,
    prior_future: bool,
    check: AccountingCheck,
    future: &mut bool,
    insights: &mut impl Default,
) -> bool {
    *future |= prior_future;
    apply_accounting(visit, check, *future);
    if *future {
        *insights = Default::default();
    }
    visit.note_future_activity(*future);
    *future
}

fn apply_accounting(visit: &mut HistoryVisit, check: AccountingCheck, rollback: bool) {
    if rollback || check == AccountingCheck::Disproved {
        visit.set_accounting_verified(false);
    } else if check == AccountingCheck::Verified {
        visit.set_accounting_verified(true);
    }
}
