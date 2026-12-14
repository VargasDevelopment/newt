#!/usr/bin/env python3
"""A4 taps made while a press repaints. On a page that redraws the same targets
they land: made during the refresh, queued behind the press, or pressed during
it and lifted after. A tap aimed at a page or layout the press replaced never
reaches the new one."""
from pathlib import Path
import argparse
import re
import shutil
import sys

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / "tools"), str(ROOT / "tests")]
import host_common
import page_turn_fixtures
import preview_driver
import rust_preview
from a4_stats_touch_test import seed
from a4_touch_journey_test import panel_tap

LIFT = (65535, 0, 0)
INERT = (4, 430)
BACK = (76, 112)
BOOKS, STATS, SETTINGS = (112, 658), (276, 658), (440, 658)
ROWS = dict(zip(("TimeZone", "TimeFormat", "SleepScreen", "Diagnostics", "Apps", "FirmwareSwitch", "Update",
                 "Wifi", "About", "QuickStart", "Frontlight"), range(175, 700, 47)))
# Rows on Sleep screen, Holiday outfits and Developer pages, top to bottom.
PAGE_ROWS = ((87, 180), (87, 236), (87, 292), (87, 348))
VERSION = (87, 276)
ZONE_NEXT, ZONE_ROW = (380, 623), (200, 531)
# The reading menu's and Reading settings' rows; Chapters' pager under five rows.
READER_ROWS = range(319, 600, 43)
COVER, PAGE_NEXT, MENU = (390, 250), (440, 400), (280, 400)
CHAPTERS_NEXT = (440, 541)
# Stats: tabs, views, and body controls on the dedicated Reading history screen.
TIME_OF_DAY, DAYS, EARLIER = (276, 508), (150, 706), (70, 706)
STATS_BACK, STATS_TAB, INSIGHTS_TAB, RETRO_TAB = (76, 120), (88, 180), (226, 180), (412, 180)
ALL_TO_DAYS, ALL_TO_MONTH = (100, 706), (276, 706)
ANNUAL, BY_BOOK, BOOKS_ROW = (196, 706), (356, 706), (280, 582)
# Book statistics overlay: tabs sit at y=318.
BOOK_STATS = [BOOKS, COVER, MENU, (250, 450)]
BOOK_STATS_DAYS, BOOK_STATS_PERIODS = (276, 318), (396, 318)
DRAWER, DRAWER_SWITCH, DRAWER_CROSS = (276, 11), (192, 58), (492, 56)
# Two levels on the brightness slider of the drawer, which opens with the light
# off, and the Try again row a refused save adds.
DIMMER, BRIGHTER, RETRY = (240, 120), (330, 120), (442, 257)
# Books' Next bar, and the first cover on a shelf.
SHELF_NEXT, SHELF_COVER = (470, 674), (158, 260)
# Apps opens Pocket pause; its Edit row opens Your pauses, whose rows toggle
# the pauses above Save pauses.
APPS = [SETTINGS, (87, ROWS["Apps"])]
PAUSE_EDIT, PAUSE_ROWS, PAUSE_SAVE = (200, 326), ((200, 230), (200, 287)), (200, 399)
# The side keys that unlock Developer on the first Newt.
UNLOCK_KEYS = (4, 5, 4, 5)


def settings_world(firmware, world):
    rust_preview.run(firmware, world, preview_driver.SKIP_QUICK_START)


def book_world(chapters):
    def prepare(firmware, world):
        settings_world(firmware, world)
        shelf = world / "card/Newt/Books"
        shelf.mkdir(parents=True)
        if not chapters:
            shutil.copyfile(preview_driver.SAMPLE, shelf / "Lantern.epub")
            return
        # Enough chapters for two full Chapters pages whose rows and pager match.
        book = [(f"c{index:02d}.xhtml", f"Chapter {index + 1}",
                 page_turn_fixtures._chapter_xhtml(f"Chapter {index + 1}", index, 3, seed=5))
                for index in range(chapters)]
        (shelf / "Many.epub").write_bytes(page_turn_fixtures._build_epub("many-chapters", "Many Chapters", book))
    return prepare


def shelves_world(firmware, world):
    # Fourteen books and Add books make four shelves of four: the middle two
    # draw the same targets. Without covers, no cover pass follows a turn.
    settings_world(firmware, world)
    shelf = world / "card/Newt/Books"
    shelf.mkdir(parents=True)
    chapter = [("c.xhtml", "One", page_turn_fixtures._chapter_xhtml("One", 0, 3, seed=5))]
    for index in range(14):
        (shelf / f"Book {index + 1}.epub").write_bytes(
            page_turn_fixtures._build_epub(f"book-{index}", f"Book {index + 1}", chapter))


def refusing_world(firmware, world):
    """The drawer's first save is refused, so it shows Try again."""
    settings_world(firmware, world)
    return {"store.refuse": "nvs-set:newt_light$", "store.refuse.once": 1}


def stats_world(firmware, world):
    seed(firmware, world, "portrait")


def play(firmware, prepare, steps, **conf):
    """Play `steps` (physical keys, or raw panel samples) in one boot of a
    fresh world. Returns the frame they leave and each step's refresh count."""
    with host_common.native_fixture_root() as world:
        faults = prepare(firmware, world) or {}
        preview_driver.fresh(world)
        (world / "fixture.conf").unlink(missing_ok=True)
        preview_driver.write_conf(world, {"work.trace": 1, "a4.frontlight": "present", **faults, **conf})
        # A trailing inert contact logs the last real step's refreshes and
        # shoots the frame the steps left; it may itself dismiss an overlay.
        samples = [step for step in steps if isinstance(step, tuple)] + [panel_tap(*INERT)]
        keys, index = [], 10
        for step in steps:
            keys.append(index if isinstance(step, tuple) else step)
            index += isinstance(step, tuple)
        (world / "touch.txt").write_text("".join(f"{x} {y} {ms}\n" for x, y, ms in samples))
        _, serial = rust_preview.run(firmware, world, [*keys, index])
        refreshes = {int(step): int(count) for step, count in
                     re.findall(r"Preview work: step=(\d+) .* refreshes=(\d+)", serial)}
        return (world / f"before-touch-{len(keys) + 1}.bin").read_bytes(), refreshes


def raw(steps):
    return [panel_tap(*step) if isinstance(step, tuple) else step for step in steps]


def variants(firmware, prepare, steps, press, repaints):
    """The run with step `press + 1` queued behind a tap at step `press` and,
    if that press repaints, made during its refresh, or pressed then and lifted
    after. Also the last frames with that tap made after the refresh, and
    without it."""
    plain, refreshes = play(firmware, prepare, raw(steps))
    without, _ = play(firmware, prepare, raw([*steps[:press], *steps[press + 1:]]))
    assert plain != without, f"step {press + 1} does nothing even after the refresh"
    assert bool(refreshes[press]) == repaints, f"step {press} {'did not repaint' if repaints else 'repainted'}"
    tapped = raw(steps)
    # Only a touch step can have another queued behind it.
    runs = {"queued": play(firmware, prepare, tapped, **{"touch.queue": press})} \
        if isinstance(steps[press - 1], tuple) else {}
    if repaints:
        # Step 0 is boot; the panel numbers refreshes from 1.
        during = 1 + sum(refreshes[step] for step in range(press))
        held = [*tapped[:press], (*tapped[press][:2], 0), LIFT, *tapped[press + 1:]]
        runs["during"] = play(firmware, prepare, tapped, **{"refresh.touch": during})
        # A lift after the usual 4 s settle would be a long press, not a tap.
        runs["straddling"] = play(firmware, prepare, held, **{"refresh.touch": during,
                                  "script.next-press-after": press + 1, "script.next-press-ms": 40})
    return plain, without, {name: frame for name, (frame, _) in runs.items()}


def lands(firmware, name, prepare, steps, press, repaints):
    """On a page that redraws its own targets, the second tap still lands."""
    plain, _, runs = variants(firmware, prepare, steps, press, repaints)
    for kind, frame in runs.items():
        assert frame == plain, f"{name}: a tap {kind} the refresh was dropped"
    print(f"PASS A4 {name}: a tap {', '.join(runs)} lands")


def rejected(firmware, name, prepare, steps, press, repaints):
    """A tap aimed at the page a press replaced does nothing on the new one."""
    _, without, runs = variants(firmware, prepare, steps, press, repaints)
    for kind, frame in runs.items():
        assert frame == without, f"{name}: a stale tap {kind} the refresh reached the new page"
    print(f"PASS A4 {name}: a tap {', '.join(runs)} aimed at the replaced page is rejected")


SLEEP_SCREEN = [SETTINGS, (87, ROWS["SleepScreen"])]
HOLIDAYS = [*SLEEP_SCREEN, PAGE_ROWS[3]]
ABOUT = [SETTINGS, (87, ROWS["About"])]
DEVELOPER = [*ABOUT, *(VERSION,) * 5, *UNLOCK_KEYS]
READING_SETTINGS = [BOOKS, COVER, MENU, (250, READER_ROWS[2])]
CHAPTERS = [BOOKS, COVER, MENU, (250, READER_ROWS[1]), CHAPTERS_NEXT]
DAYS_VIEW = [STATS, TIME_OF_DAY, DAYS, EARLIER]
SAME_LAYOUT = (
    ("Sleep screen", settings_world, [*SLEEP_SCREEN, *PAGE_ROWS[:3]], 3),
    ("Sleep screen third toggle", settings_world, [*SLEEP_SCREEN, *PAGE_ROWS[:3]], 4),
    ("Settings 24-hour clock", settings_world, [SETTINGS, *((87, ROWS["TimeFormat"]),) * 3], 2),
    ("Holiday outfits", settings_world, [*HOLIDAYS, *PAGE_ROWS[:3]], 4),
    ("Developer Test builds", settings_world, [*DEVELOPER, PAGE_ROWS[0], PAGE_ROWS[0]], 12),
    # A side key first moves About's focus to What's new.
    ("About Version after a side key", settings_world, [*ABOUT, 5, *(VERSION,) * 5], 4),
    # Text size, Slim progress bar, Refresh: the preview has one font to choose.
    ("Reading settings", book_world(0), [*READING_SETTINGS, *((250, READER_ROWS[row]) for row in (1, 3, 4))], 5),
    ("Stats Days", stats_world, [*DAYS_VIEW, EARLIER, EARLIER], 5),
    ("reading page turns", book_world(0), [BOOKS, COVER, PAGE_NEXT, PAGE_NEXT], 3),
    ("drawer brightness", settings_world, [DRAWER, DRAWER_SWITCH, DIMMER, BRIGHTER], 3),
    ("drawer brightness over Books", shelves_world, [BOOKS, DRAWER, DRAWER_SWITCH, DIMMER, BRIGHTER], 4),
    ("Pocket pause rows", settings_world, [*APPS, PAUSE_EDIT, *PAUSE_ROWS], 4),
    # A minute's clock repaint holds like a press.
    ("Settings clock minute", settings_world, [SETTINGS, preview_driver.WAIT_MINUTE, (87, ROWS["TimeFormat"])], 2),
)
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
# The fifth Version tap opens the first Newt; the four before it only count and
# repaint nothing, so a dropped one leaves About showing.
COUNTED = tuple((f"About Version tap {count}", settings_world, [*ABOUT, *(VERSION,) * 5], 2 + count)
                for count in range(1, 5))
CROSS_PAGE = (
    ("Home to Settings", settings_world, [SETTINGS, (87, ROWS["SleepScreen"])], 1),
    ("Settings to Sleep screen", settings_world, [*SLEEP_SCREEN, PAGE_ROWS[0]], 2),
    ("Sleep screen Back", settings_world, [*SLEEP_SCREEN, BACK, PAGE_ROWS[0]], 3),
    # Both pages' first rows share a rectangle and an index.
    ("Sleep screen to Holiday outfits", settings_world, [*HOLIDAYS, PAGE_ROWS[0]], 3),
    ("time zone list", settings_world, [SETTINGS, (87, ROWS["TimeZone"]), ZONE_ROW], 2),
    ("time zone pager", settings_world, [SETTINGS, (87, ROWS["TimeZone"]), ZONE_NEXT, ZONE_ROW], 3),
    ("drawer open", settings_world, [DRAWER, DRAWER_SWITCH], 1),
    ("drawer close", settings_world, [DRAWER, DRAWER_CROSS, SETTINGS], 2),
    # The light starts off: switching it on brings the sliders to life.
    ("drawer switch on", settings_world, [DRAWER, DRAWER_SWITCH, BRIGHTER], 2),
    # Before the refused save, that spot lay outside the drawer.
    ("drawer retry row", refusing_world, [DRAWER, DRAWER_SWITCH, RETRY], 2),
    # The third shelf draws the second's targets for other books. A contact
    # during the turn defers its second refresh; a minute lets it finish.
    ("Books shelf turn", shelves_world, [BOOKS, SHELF_NEXT, SHELF_NEXT, SHELF_COVER, preview_driver.WAIT_MINUTE], 3),
    # Edit on the pause prompt lies where Your pauses' third row was.
    ("Pocket pause Save", settings_world, [*APPS, PAUSE_EDIT, PAUSE_SAVE, PAUSE_EDIT], 4),
    ("book opening", book_world(0), [BOOKS, COVER, PAGE_NEXT], 2),
    ("reading menu", book_world(0), [BOOKS, COVER, MENU, (250, READER_ROWS[2])], 3),
    ("Chapters pager", book_world(20), [*CHAPTERS, CHAPTERS_NEXT, (250, READER_ROWS[1])], 6),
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


def check(firmware, cases, outcome, repaints=True):
    for name, prepare, steps, press in cases:
        outcome(firmware, name, prepare, steps, press, repaints)


def expect_failure(name, run, expected):
    try:
        run()
    except AssertionError as error:
        assert expected in str(error), (name, error)
    else:
        raise AssertionError(f"{name} negative control survived")
    print(f"PASS A4 negative control: {name}")


def case(cases, name):
    return tuple(entry for entry in cases if entry[0] == name)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--negative-controls", action="store_true")
    args = parser.parse_args()
    firmware = rust_preview.build(a4=True)
    check(firmware, SAME_LAYOUT, lands)
    check(firmware, CROSS_LAYOUT_PRESERVED, lands)
    check(firmware, COUNTED, lands, repaints=False)
    check(firmware, CROSS_PAGE, rejected)
    if not args.negative_controls:
        return
    # Without the hold, every press retires the page it repainted.
    unheld = rust_preview.control([("app_runtime/run_loop.rs",
        "ui.displayed.hold_touch(events.control);\n                if let Some(index)",
        "ui.displayed.suspend_touch(events.control);\n                if let Some(index)")], a4=True)
    expect_failure("unheld Sleep screen", lambda: check(unheld, case(SAME_LAYOUT, "Sleep screen"), lands),
                   "was dropped")
    expect_failure("unheld About Version tap 1",
                   lambda: check(unheld, case(COUNTED, "About Version tap 1"), lands, repaints=False), "was dropped")
    # The drawer takes its own presses, and a clock minute is no press: each
    # holds for itself.
    undrawn = rust_preview.control([
        ("app_runtime/frontlight.rs", "touch.resolve(event);\n                            touch.hold();",
         "touch.resolve(event);"),
        ("app_runtime/run_loop.rs", "is_some() { ui.displayed.hold_touch(events.control); }", "is_some() {}")],
        a4=True)
    for name in ("drawer brightness", "Settings clock minute"):
        expect_failure(f"unheld {name}", lambda: check(undrawn, case(SAME_LAYOUT, name), lands), "was dropped")
    # Page key parts, each proven by the case it alone decides. Pages without
    # a key, Books among them, never keep a press's epoch.
    unkeyed = rust_preview.control([
        ("app_runtime/touch_selection.rs", "about: if ui.app.about == app::AboutView::WhatsNewRow "
         "{ app::AboutView::Version } else { ui.app.about },\n", ""),
        ("app_runtime/frontlight.rs", "sliders: self.saved.enabled(), retry: self.retry.is_some()",
         "sliders: true, retry: false"),
        ("app_runtime/run_loop.rs", "(shown_page.is_none() || ", "(")], a4=True)
    expect_failure("About focus in its page key",
                   lambda: check(unkeyed, case(SAME_LAYOUT, "About Version after a side key"), lands), "was dropped")
    for name in ("drawer switch on", "drawer retry row", "Books shelf turn"):
        expect_failure(f"{name} without its page key", lambda: check(unkeyed, case(CROSS_PAGE, name), rejected),
                       "reached the new page")
    # Chapters rows are numbered from the page shown, so only its page key retires them.
    keyless = rust_preview.control([("app_runtime/touch_selection.rs",
        "Screen::EpubReading if reader.panel() != ReaderPanel::Chapters =>", "Screen::EpubReading =>")], a4=True)
    expect_failure("Chapters without a page key", lambda: check(keyless, case(CROSS_PAGE, "Chapters pager"), rejected),
                   "reached the new page")
    with rust_preview.dependency_control_batch(a4=True) as build:
        # The time zone pager keeps the page but not its rows: only the comparison retires them.
        counted = build([], dependencies=[("core/src/hit_target.rs",
            "self.len >= kept || *entry != target", "self.len >= kept")])
        expect_failure("target count without comparison",
                       lambda: check(counted, case(CROSS_PAGE, "time zone pager"), rejected),
                       "reached the new page")
        # Without partial semantic preservation, rapid cross-tab Stats taps drop.
        no_preserve = build([], dependencies=[("salamander/input/touch_dispatch.rs",
            "if partial && has_shared_target(&self.prior, &self.targets)", "if false")])
        expect_failure("without semantic target preservation",
                       lambda: check(no_preserve, case(CROSS_LAYOUT_PRESERVED,
                           "Stats Calendar to Insights to Retrospectives"), lands),
                       "was dropped")
        # Without the preserved-target guard, a changed lower-nav target accidentally dispatches.
        no_guard = build([], dependencies=[("salamander/input/touch_dispatch.rs",
            "resolve_preserved(point, &self.prior, &self.targets, sample.generation)",
            "resolve(point, &self.targets, self.generation, 0)")])
        expect_failure("without changed-target rejection guard",
                       lambda: check(no_guard, case(CROSS_PAGE,
                           "Stats Calendar to Insights changed lower nav"), rejected),
                       "reached the new page")
        # Without view scoping on Stats controls, Earlier and Books leak across views.
        unscoped = build([], dependencies=[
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
        no_straddle = build([], dependencies=[("salamander/input/touch_dispatch.rs",
            "preserved_generation: self.preserved_generation", "preserved_generation: None")])
        expect_failure("without straddling panel continuity",
                       lambda: check(no_straddle, case(CROSS_LAYOUT_PRESERVED,
                           "Stats Calendar to Insights to Retrospectives"), lands),
                       "a tap straddling the refresh was dropped")
        # Without accepting preserved_generation in accepts(), frontlight drawer misses preserved contacts.
        no_drawer_accept = build([], dependencies=[("salamander/input/touch_dispatch.rs",
            "(generation == self.generation || self.preserved_generation == Some(generation))",
            "generation == self.generation")])
        expect_failure("without drawer acceptance of preserved generation",
                       lambda: check(no_drawer_accept, case(CROSS_LAYOUT_PRESERVED,
                           "Stats Calendar to Insights grabber opens drawer"), lands),
                       "was dropped")


if __name__ == "__main__":
    main()
