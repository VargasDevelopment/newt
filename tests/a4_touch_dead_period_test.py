#!/usr/bin/env python3
"""A4 taps made while a press repaints. On a page that redraws the same targets
they land: made during the refresh, queued behind the press, or pressed during
it and lifted after. A tap aimed at a page or layout the press replaced never
reaches the new one."""
from pathlib import Path
import argparse
import shutil
import sys

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / "tools"), str(ROOT / "tests")]
import page_turn_fixtures
import preview_driver
import rust_preview
from a4_touch_dead_period_support import (
    BOOKS, COVER, DRAWER, EARLIER, MENU, SETTINGS, STATS,
    case, check, expect_failure, lands, rejected, stats_world,
)

BACK = (76, 112)
ROWS = dict(zip(("TimeZone", "TimeFormat", "SleepScreen", "Diagnostics", "Apps", "FirmwareSwitch", "Update",
                 "Wifi", "About", "QuickStart", "Frontlight"), range(175, 700, 47)))
# Rows on Sleep screen, Holiday outfits and Developer pages, top to bottom.
PAGE_ROWS = ((87, 180), (87, 236), (87, 292), (87, 348))
VERSION = (87, 276)
ZONE_NEXT, ZONE_ROW = (380, 623), (200, 531)
# The reading menu's and Reading settings' rows; Chapters' pager under five rows.
READER_ROWS = range(319, 600, 43)
PAGE_NEXT = (440, 400)
CHAPTERS_NEXT = (440, 541)
TIME_OF_DAY, DAYS = (276, 508), (150, 706)
DRAWER_SWITCH, DRAWER_CROSS = (192, 58), (492, 56)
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
)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--negative-controls", action="store_true")
    args = parser.parse_args()
    firmware = rust_preview.build(a4=True)
    check(firmware, SAME_LAYOUT, lands)
    check(firmware, COUNTED, lands, repaints=False)
    check(firmware, CROSS_PAGE, rejected)
    if not args.negative_controls:
        return
    # The panel runs on scripted time, so control relinks can skip root optimization.
    # Without the hold, every press retires the page it repainted.
    unheld = rust_preview.control([("app_runtime/run_loop.rs",
        "ui.displayed.hold_touch(events.control);\n                if let Some(index)",
        "ui.displayed.suspend_touch(events.control);\n                if let Some(index)")], a4=True, optimize=False)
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
        a4=True, optimize=False)
    for name in ("drawer brightness", "Settings clock minute"):
        expect_failure(f"unheld {name}", lambda: check(undrawn, case(SAME_LAYOUT, name), lands), "was dropped")
    # Page key parts, each proven by the case it alone decides. Pages without
    # a key, Books among them, never keep a press's epoch.
    unkeyed = rust_preview.control([
        ("app_runtime/touch_selection.rs", "about: if ui.app.about == app::AboutView::WhatsNewRow "
         "{ app::AboutView::Version } else { ui.app.about },\n", ""),
        ("app_runtime/frontlight.rs", "sliders: self.saved.enabled(), retry: self.retry.is_some()",
         "sliders: true, retry: false"),
        ("app_runtime/run_loop.rs", "(shown_page.is_none() || ", "(")], a4=True, optimize=False)
    expect_failure("About focus in its page key",
                   lambda: check(unkeyed, case(SAME_LAYOUT, "About Version after a side key"), lands), "was dropped")
    for name in ("drawer switch on", "drawer retry row", "Books shelf turn"):
        expect_failure(f"{name} without its page key", lambda: check(unkeyed, case(CROSS_PAGE, name), rejected),
                       "reached the new page")
    # Chapters rows are numbered from the page shown, so only its page key retires them.
    keyless = rust_preview.control([("app_runtime/touch_selection.rs",
        "Screen::EpubReading if reader.panel() != ReaderPanel::Chapters =>", "Screen::EpubReading =>")], a4=True, optimize=False)
    expect_failure("Chapters without a page key", lambda: check(keyless, case(CROSS_PAGE, "Chapters pager"), rejected),
                   "reached the new page")
    # The time zone pager keeps the page but not its rows: only the comparison retires them.
    counted = rust_preview.control([], a4=True, optimize=False, dependencies=[("core/src/hit_target.rs",
        "self.len >= kept || *entry != target", "self.len >= kept")])
    expect_failure("target count without comparison",
                   lambda: check(counted, case(CROSS_PAGE, "time zone pager"), rejected),
                   "reached the new page")


if __name__ == "__main__":
    main()
