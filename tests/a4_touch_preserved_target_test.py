#!/usr/bin/env python3
"""A4 taps survive a partial repaint only on semantically unchanged targets."""
from pathlib import Path
import argparse
import sys

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / "tools"), str(ROOT / "tests")]
import rust_preview
from a4_touch_dead_period_support import (
    BOOKS, COVER, DRAWER, EARLIER, MENU, SETTINGS, STATS,
    case, check, expect_failure, lands, rejected, stats_world,
)

STATS_BACK, STATS_TAB, INSIGHTS_TAB, RETRO_TAB = (76, 120), (88, 180), (226, 180), (412, 180)
ALL_TO_DAYS, ALL_TO_MONTH = (100, 706), (276, 706)
ANNUAL, BY_BOOK, BOOKS_ROW = (196, 706), (356, 706), (280, 582)
# Book statistics overlay: tabs sit at y=318.
BOOK_STATS = [BOOKS, COVER, MENU, (250, 450)]
BOOK_STATS_DAYS, BOOK_STATS_PERIODS = (276, 318), (396, 318)

# Partial-layout repaints where unchanged chrome keeps its exact rect, action,
# index and semantic scope while body targets change.
CROSS_LAYOUT_PRESERVED = (
    ("Stats Calendar to Insights to Retrospectives", stats_world,
     [STATS, ALL_TO_MONTH, INSIGHTS_TAB, RETRO_TAB], 3),
    ("Stats Insights to Retrospectives to Stats", stats_world,
     [STATS, ALL_TO_MONTH, INSIGHTS_TAB, RETRO_TAB, STATS_TAB], 4),
    ("Stats Retrospectives to By Book to Insights", stats_world,
     [STATS, RETRO_TAB, BY_BOOK, INSIGHTS_TAB], 3),
    ("Stats Retrospectives Annual to By Book", stats_world,
     [STATS, RETRO_TAB, ANNUAL, BY_BOOK], 3),
    ("Stats Calendar to Insights Back", stats_world,
     [STATS, ALL_TO_MONTH, INSIGHTS_TAB, STATS_BACK], 3),
    ("Stats Calendar to Insights grabber opens drawer", stats_world,
     [STATS, ALL_TO_MONTH, INSIGHTS_TAB, DRAWER], 3),
    # First Earlier step on Days adds Later while Earlier stays unchanged.
    ("Stats Days first Earlier adds Later", stats_world,
     [STATS, ALL_TO_DAYS, EARLIER, EARLIER], 3),
    ("Book statistics Days to Time of day", stats_world,
     [*BOOK_STATS, BOOK_STATS_DAYS, BOOK_STATS_PERIODS], 5),
)
CROSS_PAGE = (
    # Cross-layout safety: changed lower-nav button, view-scoped controls with the
    # same rect/index across views, and leaving Stats for Home must all reject.
    ("Stats Calendar to Insights changed lower nav", stats_world,
     [STATS, ALL_TO_MONTH, INSIGHTS_TAB, (200, 706)], 3),
    ("Stats Calendar to Insights scoped Earlier", stats_world,
     [STATS, ALL_TO_MONTH, INSIGHTS_TAB, EARLIER], 3),
    ("Stats Monthly to By Book scoped Books row", stats_world,
     [STATS, RETRO_TAB, BY_BOOK, BOOKS_ROW], 3),
    ("Stats to Home", stats_world, [STATS, STATS_BACK, SETTINGS], 2),
)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--negative-controls", action="store_true")
    args = parser.parse_args()
    firmware = rust_preview.build(a4=True)
    check(firmware, CROSS_LAYOUT_PRESERVED, lands)
    check(firmware, CROSS_PAGE, rejected)
    if not args.negative_controls:
        return
    # Share dependency builds, but relink each mutation alone. Panel time is scripted.
    with rust_preview.dependency_control_batch(a4=True) as build:
        # Without partial semantic preservation, rapid cross-tab Stats taps drop.
        no_preserve = build([], optimize=False, dependencies=[("salamander/input/touch_dispatch.rs",
            "if partial && has_shared_target(&self.prior, &self.targets)", "if false")])
        expect_failure("without semantic target preservation",
                       lambda: check(no_preserve, case(CROSS_LAYOUT_PRESERVED,
                           "Stats Calendar to Insights to Retrospectives"), lands),
                       "was dropped")
        # Without the preserved-target guard, a changed lower-nav target accidentally dispatches.
        no_guard = build([], optimize=False, dependencies=[("salamander/input/touch_dispatch.rs",
            "resolve_preserved(point, &self.prior, &self.targets, sample.generation)",
            "resolve(point, &self.targets, self.generation, 0)")])
        expect_failure("without changed-target rejection guard",
                       lambda: check(no_guard, case(CROSS_PAGE,
                           "Stats Calendar to Insights changed lower nav"), rejected),
                       "reached the new page")
        # Without view scoping on Stats controls, Earlier and Books leak across views.
        unscoped = build([], optimize=False, dependencies=[
            ("device-ui/src/reading_history/nav.rs",
             "Some(HistoryTap::Earlier.index()), visit.view as u8 + 1",
             "Some(HistoryTap::Earlier.index()), 0"),
            ("device-ui/src/reading_history/books.rs",
             "Some(HistoryTap::Books.index()), visit.view as u8 + 1",
             "Some(HistoryTap::Books.index()), 0"),
        ])
        for name in ("Stats Calendar to Insights scoped Earlier",
                     "Stats Monthly to By Book scoped Books row"):
            expect_failure(f"unscoped {name}", lambda name=name: check(unscoped, case(CROSS_PAGE, name), rejected),
                           "reached the new page")
        # Without publishing preserved_generation to the panel transport, straddling taps cancel.
        no_straddle = build([], optimize=False, dependencies=[("salamander/input/touch_dispatch.rs",
            "preserved_generation: self.preserved_generation", "preserved_generation: None")])
        expect_failure("without straddling panel continuity",
                       lambda: check(no_straddle, case(CROSS_LAYOUT_PRESERVED,
                           "Stats Calendar to Insights to Retrospectives"), lands),
                       "a tap straddling the refresh was dropped")
        # Without accepting preserved_generation in accepts(), frontlight drawer misses preserved contacts.
        no_drawer_accept = build([], optimize=False, dependencies=[("salamander/input/touch_dispatch.rs",
            "(generation == self.generation || self.preserved_generation == Some(generation))",
            "generation == self.generation")])
        expect_failure("without drawer acceptance of preserved generation",
                       lambda: check(no_drawer_accept, case(CROSS_LAYOUT_PRESERVED,
                           "Stats Calendar to Insights grabber opens drawer"), lands),
                       "was dropped")


if __name__ == "__main__":
    main()
