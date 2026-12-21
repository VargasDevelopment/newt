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
import host_common
import page_turn_fixtures
import preview_driver
import rust_preview
from a4_touch_journey_test import SETTINGS_Y, panel_tap
from a4_touch_dead_period_support import (
    BOOKS, COVER, DRAWER, EARLIER, INERT, MENU, SETTINGS, STATS,
    case, check, expect_failure, lands, play, raw, rejected, stats_world,
)

BACK = (76, 112)
ROWS = SETTINGS_Y
# Rows on Sleep screen, Holiday outfits and Developer pages, top to bottom.
PAGE_ROWS = ((87, 180), (87, 236), (87, 292), (87, 348))
VERSION = (87, 276)
ZONE_NEXT, ZONE_ROW = (380, 623), (200, 531)
# The reading menu's and Reading settings' rows; Chapters' pager under five rows.
READER_ROWS = range(319, 600, 43)
MENU_HOME = (250, READER_ROWS[5])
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


def current_book_world(firmware, world):
    """Home with an opened current book so the book card sits under Back's corner."""
    book_world(0)(firmware, world)
    taps = [panel_tap(*p) for p in (BOOKS, COVER, MENU, MENU_HOME)]
    (world / "touch.txt").write_text("".join(f"{x} {y} {ms}\n" for x, y, ms in taps))
    rust_preview.run(firmware, world, list(range(10, 10 + len(taps))))


def journey_read_menu_home_after_v(firmware):
    """Read -> Center -> Home down at V+eps (Fast 160ms) lifting before BUSY end."""
    steps = [BOOKS, COVER, MENU, MENU_HOME]
    plain, refreshes = play(firmware, book_world(0), raw(steps))
    without, _ = play(firmware, book_world(0), raw(steps[:3]))
    assert plain != without, "Home tap did not leave reading menu"
    during = 1 + sum(refreshes[s] for s in range(3))
    armed, _ = play(firmware, book_world(0), raw(steps),
                    **{"refresh.touch": during, "refresh.touch-delay-ms": 160})
    assert armed == plain, "Read -> Center -> Home tap at V+eps was dropped"
    print("PASS A4 armed journey 1: Read -> Center -> Home down at V+eps reaches Home")


def journey_settings_back_during_gc_tail(firmware):
    """Home (gray) -> Settings (Full GC 450ms) -> Back during GC tail reaches Home."""
    steps = [SETTINGS, BACK]
    plain, refreshes = play(firmware, settings_world, raw(steps), **{"gray.direct": 1})
    without, _ = play(firmware, settings_world, raw(steps[:1]), **{"gray.direct": 1})
    assert plain != without, "Settings Back did not return Home"
    during = 1 + refreshes[0]
    armed, _ = play(firmware, settings_world, raw(steps),
                    **{"gray.direct": 1, "refresh.touch": during, "refresh.touch-delay-ms": 450})
    assert armed == plain, "Home -> Settings -> Back during GC tail was dropped"
    print("PASS A4 armed journey 2: Home -> Settings -> Back during GC tail reaches Home")


def journey_update_result_back_during_tail(firmware):
    """Update result -> Back during refresh tail exits update mode."""
    save_open = (SETTINGS, (87, ROWS["Wifi"]), (220, 461), (100, 125))
    steps = (SETTINGS, (87, ROWS["Update"]), (220, 180), (200, 296), (100, 125), INERT)
    with host_common.native_fixture_root() as world:
        def run_taps(taps):
            (world / "touch.txt").write_text("".join(f"{x} {y} {ms}\n" for x, y, ms in taps))
            return rust_preview.run(firmware, world, list(range(10, 10 + len(taps))))

        preview_driver.update_fixtures.write(
            world, update="fail-write", a4=True,
            run=lambda _keys: run_taps([panel_tap(*p) for p in save_open]))
        # Count Update mode's refreshes up to UpdatePage.Result (before Back).
        preview_driver.write_conf(world, {"work.trace": 1, "a4.frontlight": "present"})
        _, serial = run_taps([panel_tap(*p) for p in steps[:-2]])
        # Update mode starts a fresh process whose refreshes number from 1:
        # 1=List, 2=Confirm, 3=Installing, 4=Result.
        update_serial = serial.split("Newt restarting into update mode", 1)[1]
        update_refreshes = sum(int(c) for _, c in
                               __import__("re").findall(r"Preview work: step=(\d+) .* refreshes=(\d+)", update_serial))
        assert update_refreshes >= 4, f"unexpected Update refreshes: {update_refreshes}"

    with host_common.native_fixture_root() as world:
        def run_taps(taps):
            (world / "touch.txt").write_text("".join(f"{x} {y} {ms}\n" for x, y, ms in taps))
            return rust_preview.run(firmware, world, list(range(10, 10 + len(taps))))

        preview_driver.update_fixtures.write(
            world, update="fail-write", a4=True,
            run=lambda _keys: run_taps([panel_tap(*p) for p in save_open]))
        preview_driver.write_conf(world, {
            "work.trace": 1, "a4.frontlight": "present",
            "refresh.touch": update_refreshes, "refresh.touch-delay-ms": 450,
        })
        _, serial = run_taps([panel_tap(*p) for p in steps])
        lines = serial.splitlines()
        assert lines.count("Newt restarting into update mode") == 1, serial
        assert lines.count("Newt restarting into Newt") == 1, "Update result Back during refresh tail was dropped"
    print("PASS A4 armed journey 3: Update result -> Back during refresh tail exits")


def journey_menu_touch_bands(firmware):
    """Reading menu taps in former 7px gap and 30px below Home row both land."""
    home_plain, _ = play(firmware, book_world(0), raw([BOOKS, COVER, MENU, MENU_HOME]))
    settings_plain, _ = play(firmware, book_world(0), raw([BOOKS, COVER, MENU, (250, READER_ROWS[2])]))
    menu_only, _ = play(firmware, book_world(0), raw([BOOKS, COVER, MENU]))
    assert home_plain != menu_only and settings_plain != menu_only
    # 30 px below Home's drawn bottom (slot 5 drawn 519..555 -> y=585, inside card bottom 606).
    below_home, _ = play(firmware, book_world(0), raw([BOOKS, COVER, MENU, (250, 585)]))
    assert below_home == home_plain, "tap 30px below Home row was dropped"
    # Former 7 px inert gap below Reading settings (slot 2 drawn 390..426 -> y=429).
    in_gap, _ = play(firmware, book_world(0), raw([BOOKS, COVER, MENU, (250, 429)]))
    assert in_gap == settings_plain, "tap in former 7px menu row gap was dropped"
    print("PASS A4 geometry journey 4: reading menu 7px gap and 30px below Home both land")


def journey_back_corner(firmware):
    """Settings < Back tapped at top-left corner (10, 60) returns Home."""
    plain, _ = play(firmware, settings_world, raw([SETTINGS, BACK]))
    stayed, _ = play(firmware, settings_world, raw([SETTINGS]))
    corner, _ = play(firmware, settings_world, raw([SETTINGS, (10, 60)]))
    assert corner == plain and corner != stayed, "Back tap at top-left corner (10, 60) was dropped"
    print("PASS A4 geometry journey 5: Back at (10, 60) returns Home")


def journey_long_stationary_press_is_tap(firmware):
    """A 900 ms stationary press on Settings < Back registers as Back."""
    plain, _ = play(firmware, settings_world, raw([SETTINGS, BACK]))
    stayed, _ = play(firmware, settings_world, raw([SETTINGS]))
    bx, by, _ = panel_tap(*BACK)
    held_900 = [panel_tap(*SETTINGS), (bx, by, 900)]
    actual, _ = play(firmware, settings_world, held_900)
    assert actual == plain and actual != stayed, "900 ms press on Back was dropped"
    print("PASS A4 gesture journey 6: 900 ms stationary press on Back returns Home")


def journey_menu_during_page_turn(firmware):
    """Center (menu) tap during a page-turn refresh opens the Reading menu after the turn."""
    steps = [BOOKS, COVER, PAGE_NEXT, MENU]
    plain, refreshes = play(firmware, book_world(0), raw(steps))
    turn_only, _ = play(firmware, book_world(0), raw(steps[:3]))
    assert plain != turn_only
    during = 1 + sum(refreshes[s] for s in range(3))
    actual, _ = play(firmware, book_world(0), raw(steps), **{"refresh.touch": during})
    assert actual == plain, "Center (menu) tap during page-turn refresh was dropped"
    print("PASS A4 F4 journey: Center (menu) tap during page-turn refresh opens menu")


def journey_drawer_switch_on_after_v(firmware):
    """Open drawer toggle Off->On -> brightness tap at V+eps (160ms) lands."""
    steps = [DRAWER, DRAWER_SWITCH, BRIGHTER]
    plain, refreshes = play(firmware, settings_world, raw(steps))
    without, _ = play(firmware, settings_world, raw(steps[:2]))
    assert plain != without, "brightness tap did not change drawer"
    during = 1 + sum(refreshes[s] for s in range(2))
    armed, _ = play(firmware, settings_world, raw(steps),
                    **{"refresh.touch": during, "refresh.touch-delay-ms": 160})
    assert armed == plain, "drawer brightness tap at V+eps after switch-on was dropped"
    print("PASS A4 armed drawer journey: switch-on -> brightness at V+eps lands")


def safety_double_tap_before_v(firmware):
    """Safety 1: Settings Back double-tap before V at (76, 112) sits over Home's book card.
    Direct grayscale Home runs two black pre-clears before drawing Home, so V = 450 ms.
    Prove (76, 112) opens the book after Home settles, then prove second downs at both
    100 ms and 400 ms (< 450 ms) keep Home showing without opening the book."""
    book_opened, refreshes = play(firmware, current_book_world, raw([SETTINGS, BACK, BACK]), **{"gray.direct": 1})
    home_shown, _ = play(firmware, current_book_world, raw([SETTINGS, BACK]), **{"gray.direct": 1})
    assert book_opened != home_shown, "Back coordinate (76, 112) did not hit Home's book card"
    during_home = 1 + refreshes[0] + refreshes[1]
    for delay_ms in (100, 400):
        double_before_v, _ = play(firmware, current_book_world, raw([SETTINGS, BACK, BACK]),
                                  **{"gray.direct": 1, "refresh.touch": during_home, "refresh.touch-delay-ms": delay_ms})
        assert double_before_v == home_shown, f"Settings Back double-tap at {delay_ms} ms (< V) opened book on Home"
    print("PASS A4 safety control 1: Settings Back double-tap before V (100/400 ms) does not open book on Home")


def safety_pre_kickoff_composition(firmware):
    """Safety 2: tap on page's Next zone during menu composition (before kickoff) -> no turn, no menu action."""
    # Calibrate frame loans through MENU ONLY (without trailing INERT, which would dismiss the menu!).
    page_plain, _ = play(firmware, book_world(0), raw([BOOKS, COVER]))
    menu_plain, _ = play(firmware, book_world(0), raw([BOOKS, COVER, MENU]))
    assert menu_plain != page_plain
    with host_common.native_fixture_root() as world:
        book_world(0)(firmware, world)
        preview_driver.fresh(world)
        preview_driver.write_conf(world, {
            "work.trace": 1, "a4.frontlight": "present",
            "card.trace": "panel", "card.trace.panel": 1,
        })
        taps = [panel_tap(*p) for p in (BOOKS, COVER, MENU)]
        (world / "touch.txt").write_text("".join(f"{x} {y} {ms}\n" for x, y, ms in taps))
        rust_preview.run(firmware, world, [10, 11, 12])
        trace_lines = (world / "card-trace.txt").read_text().splitlines()
        menu_frame_loan = sum(1 for line in trace_lines if line.startswith("frame "))
    # Inject PAGE_NEXT on MENU's final frame loan (after stage_reader_targets, strictly before kickoff).
    # Verify before-touch-4.bin is still the reading page (MENU not refreshed yet) and the final frame is menu_plain.
    with host_common.native_fixture_root() as world:
        book_world(0)(firmware, world)
        preview_driver.fresh(world)
        preview_driver.write_conf(world, {
            "work.trace": 1, "a4.frontlight": "present", "frame.touch": menu_frame_loan,
        })
        steps = [BOOKS, COVER, MENU, PAGE_NEXT, INERT]
        taps = [panel_tap(*p) for p in steps]
        (world / "touch.txt").write_text("".join(f"{x} {y} {ms}\n" for x, y, ms in taps))
        rust_preview.run(firmware, world, list(range(10, 10 + len(taps))))
        at_injection = (world / "before-touch-4.bin").read_bytes()
        after_menu = (world / "before-touch-5.bin").read_bytes()
        assert at_injection == page_plain, "frame.touch did not fire during menu composition before refresh"
        assert after_menu == menu_plain, "pre-kickoff tap during menu composition turned page or triggered menu"
    print("PASS A4 safety control 2: tap during menu composition before kickoff does nothing")


def journey_timeout_home_after_v(firmware):
    """After a timed-out reader chapter jump forces Home (`home_unseen`), pre-V
    Settings/drawer taps reject while post-V taps act on Home's first drain."""
    jump = [BOOKS, COVER, MENU, (250, READER_ROWS[1]), (250, READER_ROWS[2])]
    stall = {"card.slow": "/Books/", "card.after_press": len(jump)}
    home_plain, refreshes = play(firmware, book_world(20), raw(jump), **stall)
    home_refresh = sum(refreshes.values())
    for label, target in (("Settings", SETTINGS), ("drawer", DRAWER)):
        after_plain, _ = play(firmware, book_world(20), raw([*jump, target]), **stall)
        assert after_plain != home_plain, f"timeout Home {label} tap did nothing even after settle"
        before_v, _ = play(firmware, book_world(20), raw([*jump, target]),
                           **{**stall, "refresh.touch": home_refresh, "refresh.touch-delay-ms": 100})
        assert before_v == home_plain, f"timeout Home pre-V {label} tap leaked through"
        after_v, _ = play(firmware, book_world(20), raw([*jump, target]),
                          **{**stall, "refresh.touch": home_refresh, "refresh.touch-delay-ms": 450})
        assert after_v == after_plain, f"timeout Home post-V {label} tap was dropped by home_unseen"
    print("PASS A4 timeout Home journey: pre-V rejected, post-V Settings and drawer land")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--negative-controls", action="store_true")
    args = parser.parse_args()
    firmware = rust_preview.build(a4=True)
    check(firmware, SAME_LAYOUT, lands)
    check(firmware, COUNTED, lands, repaints=False)
    check(firmware, CROSS_PAGE, rejected)
    journey_read_menu_home_after_v(firmware)
    journey_settings_back_during_gc_tail(firmware)
    journey_update_result_back_during_tail(firmware)
    journey_menu_touch_bands(firmware)
    journey_back_corner(firmware)
    journey_long_stationary_press_is_tap(firmware)
    journey_menu_during_page_turn(firmware)
    journey_drawer_switch_on_after_v(firmware)
    journey_timeout_home_after_v(firmware)
    safety_double_tap_before_v(firmware)
    safety_pre_kickoff_composition(firmware)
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

    # Slot 623 structural-fix negative controls: prove all 5 mutations fail their matching journeys.
    no_arm = rust_preview.control([("app_runtime/display.rs",
        "if touch.arm(orientation, from_ms)",
        "if false && touch.arm(orientation, from_ms)")], a4=True, optimize=False)
    expect_failure("skip arm (journey 1)", lambda: journey_read_menu_home_after_v(no_arm), "was dropped")
    expect_failure("skip arm (journey 2)", lambda: journey_settings_back_during_gc_tail(no_arm), "was dropped")
    expect_failure("skip arm (journey 3)", lambda: journey_update_result_back_during_tail(no_arm), "was dropped")

    with rust_preview.dependency_control_batch(a4=True) as build:
        no_row_band = build([], optimize=False, dependencies=[("reader-ui/src/lib.rs",
            "let top = self.y + ROW_TOP + slot * ROW_PITCH;\n        let card_bottom = self.y + self.height;\n        let bottom = if last { card_bottom } else { (top + ROW_PITCH).min(card_bottom) };\n        rect_in(screen, self.x, top, self.x + self.width, bottom)",
            "let _ = last; let r = self.row(slot); rect_in(screen, r.x, r.y, r.x + r.width, r.y + ROW_HEIGHT)")])
        expect_failure("revert row band (journey 4)", lambda: journey_menu_touch_bands(no_row_band), "was dropped")

        no_back_corner = build([], optimize=False, dependencies=[("system-ui/src/page.rs",
            "targets.record(back_hit, back_hit, Action::Back, None);",
            "let _ = back_hit; targets.record(page.clip, back, Action::Back, None);")])
        expect_failure("revert Back corner (journey 5)", lambda: journey_back_corner(no_back_corner), "was dropped")

        long_press_drop = build([], optimize=False, dependencies=[("salamander/input/touch.rs",
            "start: Point,\n    generation: u32,", "start: Point,\n    started_at_ms: u32,\n    generation: u32,"),
            ("salamander/input/touch.rs",
             "start: point,\n                    generation: sample.generation,",
             "start: point,\n                    started_at_ms: sample.at_ms,\n                    generation: sample.generation,"),
            ("salamander/input/touch.rs",
             "return TouchOutcome::Tap(contact.start);",
             "return if sample.at_ms.wrapping_sub(contact.started_at_ms) >= 650 { TouchOutcome::None } else { TouchOutcome::Tap(contact.start) };")])
        expect_failure("restore LongPress drop (journey 6)",
                       lambda: journey_long_stationary_press_is_tap(long_press_drop), "was dropped")

        no_turn_menu = build([], optimize=False, dependencies=[("salamander/input/touch_dispatch.rs",
            "Action::Next | Action::Previous | Action::Activate",
            "Action::Next | Action::Previous")])
        expect_failure("restore collect_turn drop (F4)",
                       lambda: journey_menu_during_page_turn(no_turn_menu), "was dropped")

    # Prematurely arming targets at stage (before kickoff, with 0 delay) must fail safety control 2.
    premature_arm = rust_preview.control([
        ("reader_image_paint.rs",
         "self.stage_reader_targets(&mut ui.displayed);\n        ui.displayed.publish_touch(events.control);",
         "self.stage_reader_targets(&mut ui.displayed);\n        let now = home.bus.board.millis();\n        if let Some(t) = ui.displayed.touch.get() { t.arm(orientation, now); }\n        ui.displayed.publish_touch(events.control);"),
        ("app_runtime/display.rs",
         "if touch.arm(orientation, from_ms)",
         "if false && touch.arm(orientation, from_ms)"),
    ], a4=True, optimize=False)
    expect_failure("premature arm before kickoff (safety control 2)",
                   lambda: safety_pre_kickoff_composition(premature_arm), "pre-kickoff tap")


if __name__ == "__main__":
    main()
