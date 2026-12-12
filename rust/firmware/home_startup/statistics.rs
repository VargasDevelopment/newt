// SPDX-License-Identifier: MIT
//! Read-only Stats screen composition from reading_stats_runtime.h:255–263,
//! 335–341 and stats_graphs_service.h:53–77. Nothing survives this paint.
use super::{CardPort, HomeRuntime};
use crate::{nvs, stats_clock::read_stats_session_clock};
use core::fmt::Write;
use newt_core::{
    app::{StatsGraphPosition, StatsGraphView},
    crossink_stats::{CrossInkGlobalCopy, CrossInkStatus, cross_ink_history},
    reading_stats::{CrossInkHistory, StatsState},
    reading_stats_service::{StatsResult, read_result, summarize_stored_stats},
    reading_stats_store::{StatsBackend, StatsLoad, StatsStore},
    stats_clock::StatsClock,
    stats_graph_data::{
        GraphMonthRead, cross_ink_global_periods, cross_ink_global_weekdays,
        library_days_graph, library_oldest_day, library_periods_graph, stats_window_end,
    },
};
use newt_device_ui::stats::{StatsAvailability, StatsScreenView};

impl<L: Write, N: nvs::Native, P: CardPort> HomeRuntime<'_, L, N, P> {
    /// Uses the sole State router. The callback is invoked only without a
    /// Board pixel/parser loan; the logical application frame is independent.
    pub fn read_stats_screen(&mut self, shown: StatsGraphPosition, count: u32) -> StatsScreenView {
        let mut view = StatsScreenView::default();
        let today = read_stats_session_clock(&mut self.bus.board, self.clock.zone(), None);
        let result = self.with_state_store(|_, store| {
            if shown.view == StatsGraphView::Summary {
                summarize_stored_stats(store, today, &mut view.page.summary)
            } else {
                read_graphs(store, today, shown, count, &mut view)
            }
        });
        view.page.availability = match result {
            StatsResult::Done => StatsAvailability::Ready,
            StatsResult::Unseeded => StatsAvailability::Counting,
            StatsResult::Unsupported => StatsAvailability::Newer,
            _ => StatsAvailability::Unavailable,
        };
        view
    }
}

fn read_graphs<B: StatsBackend>(
    store: &mut B, today: StatsClock, shown: StatsGraphPosition, count: u32,
    view: &mut StatsScreenView,
) -> StatsResult {
    let mut stats = StatsStore::new(store);
    let mut state = StatsState::default();
    let loaded = stats.load_ledger(&mut state);
    if loaded != StatsLoad::Loaded { return read_result(loaded); }
    let Some(ledger) = state.seeded() else { return StatsResult::Unseeded; };
    let mut copy = CrossInkGlobalCopy::default();
    let imported = stats.load_cross_ink_copy(&mut copy) == StatsLoad::Loaded
        && copy.status == CrossInkStatus::Imported;
    let history = if imported { cross_ink_history(&copy) } else { CrossInkHistory::default() };
    let load = |month, out: &mut _| {
        if stats.load_month(month, out) == StatsLoad::Loaded { GraphMonthRead::Loaded }
        else { GraphMonthRead::Unreadable }
    };
    if shown.view == StatsGraphView::Periods {
        let mut periods = [0; 4];
        if imported { cross_ink_global_periods(&copy.bytes[..usize::from(copy.size)], &mut periods); }
        // The all-time denominator needs no day or streak scan.
        let total = ledger.total_seconds().saturating_add(history.seconds);
        view.graphs.periods = library_periods_graph(ledger, load, &periods, total);
    } else if today.trusted() {
        let mut weekdays = [0; 7];
        if imported { cross_ink_global_weekdays(&copy.bytes[..usize::from(copy.size)], &mut weekdays); }
        let oldest = library_oldest_day(ledger, &history);
        let last = stats_window_end(today.day, oldest, count, u32::from(shown.back));
        view.graphs.days = library_days_graph(ledger, load, &history, &weekdays, last, count);
        view.earlier = view.graphs.days.has_earlier(oldest);
    }
    StatsResult::Done
}
