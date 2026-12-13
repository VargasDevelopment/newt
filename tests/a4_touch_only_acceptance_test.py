#!/usr/bin/env python3
"""A4 touch-only acceptance: every ordinary screen, from a fresh card, by raw
GSLX680 touches and the capacitive Home key alone. No physical navigation key
is ever pressed; an inventory parsed from the Rust sources names the journey
that reaches each screen, page, row and panel, so a new one needs a path."""
from pathlib import Path
import argparse
import json
import re
import shutil
import sys

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / "tools"), str(ROOT / "tests")]
import host_common
import newt_package
import page_turn_fixtures
import preview_driver
import rust_preview
from a4_touch_journey_test import native_ink, panel_tap
from a4_wifi_keyboard_test import TYPING

LIFT = (65535, 0, 0)
HOME_KEY = (0x03a0, 0x0020, 16)
INERT = (4, 430)
BACK = (76, 112)
# Home's tiles.
BOOKS, STATS, SETTINGS = (112, 658), (276, 658), (440, 658)
# Settings' rows, top to bottom.
ROWS = dict(zip(("TimeZone", "TimeFormat", "SleepScreen", "Diagnostics", "Apps", "FirmwareSwitch", "Update",
                 "Wifi", "About", "QuickStart", "Frontlight"), range(175, 700, 47)))
# The time zone card's pager: its band under nine rows, and each side's half.
ZONE_NEXT, ZONE_PREVIOUS = (380, 623), (150, 623)
ZONE_NEXT_SIDE, ZONE_PREVIOUS_SIDE = (254, 603, 444, 643), (62, 603, 252, 643)
# The reading menu's and Reading settings' rows; the Chapters pager under five rows.
READER_ROWS = range(319, 600, 43)
CHAPTERS_NEXT, CHAPTERS_PREVIOUS = (440, 541), (110, 541)
CHAPTERS_NEXT_SIDE, CHAPTERS_PREVIOUS_SIDE = (276, 523, 500, 559), (52, 523, 274, 559)


def tap(x, y):
    return (panel_tap(x, y),)


def swipe(start, end):
    return (LIFT, (*panel_tap(start, 400)[:2], 0), (*panel_tap(end, 400)[:2], 0), LIFT)


def landscape(orientation):
    """Taps given in the turned page's own coordinates."""
    if orientation == "ccw":
        return lambda x, y: tap(551 - y, x)
    return lambda x, y: tap(y, 767 - x)


def play(firmware, world, gestures):
    """Run `gestures` (each a tuple of raw samples) in one boot; return the
    frame each gesture met (None once a restart renumbers the shots) and the
    serial log. Every script step is a touch sample: none is a physical key."""
    preview_driver.fresh(world)
    for stale in world.glob("before-touch-*.bin"):
        stale.unlink()
    samples = [sample for gesture in gestures for sample in gesture]
    script = [10 + index for index in range(len(samples))]
    assert min(script) >= 10, "a physical key reached the touch-only script"
    (world / "touch.txt").write_text("".join(f"{x} {y} {ms}\n" for x, y, ms in samples))
    _, serial = rust_preview.run(firmware, world, script)
    starts = [1 + sum(map(len, gestures[:index])) for index in range(len(gestures))]
    shots = [world / f"before-touch-{step}.bin" for step in starts]
    return [shot.read_bytes() if shot.exists() else None for shot in shots], serial


def screen(world):
    return re.search(r"^STATUS screen=(\d+) ", (world / "receipt.txt").read_text(), re.MULTILINE).group(1)


def boot_clock(world, firmware):
    """A cold boot's clock line: what Settings saved."""
    preview_driver.fresh(world)
    _, serial = rust_preview.run(firmware, world, [])
    return next(line for line in serial.splitlines() if line.startswith("CLOCK reason=boot "))


def moved(shots, names, *, still=()):
    """Each named gesture changed the screen, except those in `still`."""
    assert None not in shots, "a restart renumbered the shots this journey compares"
    for index, name in enumerate(names[:-1]):
        if name in still:
            assert shots[index] == shots[index + 1], f"{name} changed the screen"
        else:
            assert shots[index] != shots[index + 1], f"{name} did nothing"


def band(frame, y, x0, x1):
    """A portrait row band's bytes in a native frame, `y` its middle."""
    return [frame[(551 - x) * 96 + row // 8] for x in range(x0, x1) for row in range(y - 14, y + 15, 8)]


def toggled(shots, names, rows, x0, x1):
    """Each gesture in `rows` ({name: y}) changed its own row between x0 and
    x1, and no other: a tap that hit a neighbour fails."""
    for name, y in rows.items():
        before, after = shots[names.index(name)], shots[names.index(name) + 1]
        for other in rows.values():
            changed = band(before, other, x0, x1) != band(after, other, x0, x1)
            assert changed == (other == y), \
                f"{name} did not change its row" if other == y else f"{name} changed the row at y {other}"


VISITED = set()


def reached(*keys):
    VISITED.update(keys)


def quick_start(firmware):
    """A fresh card: every step, both kinds of orientation, and a time zone on
    the list's second card, which survives a cold boot."""
    steps = (
        ("Start", (200, 619)), ("Landscape left", (200, 534)), ("Back", BACK), ("Portrait", (200, 282)),
        ("Time zone", (200, 258)), ("zone Next", ZONE_NEXT), ("Australia Eastern", (200, 573)),
        ("Wi-Fi Skip", (200, 344)), ("Books Next", (200, 406)), ("Go to Home", (200, 348)), ("inert", INERT),
    )
    with host_common.native_fixture_root() as world:
        shots, serial = play(firmware, world, [tap(*point) for _, point in steps])
        moved(shots, [name for name, _ in steps])
        first, second = shots[5], shots[6]
        assert native_ink(first, *ZONE_NEXT_SIDE) > 0 and native_ink(first, *ZONE_PREVIOUS_SIDE) == 0, \
            "the time zone card's first rows show no Time zone pager Next"
        assert native_ink(second, *ZONE_PREVIOUS_SIDE) > 0 and native_ink(second, *ZONE_NEXT_SIDE) == 0, \
            "the time zone card's last rows show no Time zone pager Previous"
        assert screen(world) == "0", "Quick start did not finish at Home"
        assert "zone=australia-eastern" in boot_clock(world, firmware), "Quick start's time zone was not kept"
        assert screen(world) == "0", "a cold boot reopened Quick start"
    reached("Screen.QuickStart", "Screen.Home", *(f"Step.{step}" for step in
            ("Welcome", "Reading", "TimeZone", "Wifi", "Books", "Done")))
    print("PASS A4 touch only: Quick start, a time zone past the first card, kept across a cold boot")


def settings(firmware):
    """Every Settings row and page by touch; saved choices survive a cold boot."""
    steps = (
        ("Skip quick start", (200, 663)), ("Settings", SETTINGS),
        ("Time zone", (87, ROWS["TimeZone"])), ("zone Next", ZONE_NEXT), ("zone Previous", ZONE_PREVIOUS),
        ("zone Next again", ZONE_NEXT), ("Japan/Korea", (200, 531)),
        ("Time format", (87, ROWS["TimeFormat"])),
        ("Sleep screen", (87, ROWS["SleepScreen"])), ("progress", (87, 180)), ("week", (87, 236)),
        ("habit", (87, 292)), ("Holiday outfits", (87, 348)), ("Halloween", (87, 180)),
        ("Thanksgiving", (87, 236)), ("Christmas", (87, 292)), ("Back to Sleep screen", BACK),
        ("Back to Settings", BACK),
        ("Diagnostics", (87, ROWS["Diagnostics"])), ("Back from Diagnostics", BACK),
        ("About", (87, ROWS["About"])), ("What's new", (120, 332)), ("Back from What's new", BACK),
        *((f"Version {count}", (87, 276)) for count in range(1, 6)),
        ("Back from the first Newt", BACK), ("Back from About", BACK),
        ("Quick start", (87, ROWS["QuickStart"])), ("Back from Quick start", BACK),
        ("Frontlight", (87, ROWS["Frontlight"])), ("drawer cross", (492, 56)),
        ("Apps", (87, ROWS["Apps"])), ("Edit", (200, 326)), ("first pause", (200, 230)),
        ("Save pauses", (200, 399)), ("Back from Pocket pause", BACK),
        ("Home key", None), ("inert", INERT),
    )
    with host_common.native_fixture_root() as world:
        preview_driver.write_conf(world, {"a4.frontlight": "present"})
        gestures = [(HOME_KEY,) if point is None else tap(*point) for _, point in steps]
        shots, serial = play(firmware, world, gestures)
        # The first four Version taps only count toward the first Newt.
        names = [name for name, _ in steps]
        moved(shots, names, still={f"Version {count}" for count in range(1, 5)})
        # Their values sit at the right of each row.
        toggled(shots, names, {"progress": 180, "week": 236, "habit": 292}, 400, 552)
        toggled(shots, names, {"Halloween": 180, "Thanksgiving": 236, "Christmas": 292}, 400, 552)
        # Each opened its own page: a row that opened a sibling's would repeat its title.
        opened = ("Settings", "Sleep screen", "Holiday outfits", "Diagnostics", "About", "What's new", "Version 5",
                  "Quick start", "Apps")
        titles = [bytes(band(shots[names.index(name) + 1], 112, 130, 540)) for name in opened]
        assert len(set(titles)) == len(opened), \
            f"two of these opened the same page: {[name for name, title in zip(opened, titles) if titles.count(title) > 1]}"
        assert screen(world) == "0", "the Home key did not leave Settings"
        clock = boot_clock(world, firmware)
        assert "zone=japan-korea" in clock and "format=12h" in clock, f"Settings' choices were not kept: {clock}"
    reached("Screen.Device", "Screen.TinyApp", "View.Experience", "View.Settings",
            *(f"DevicePage.{page}" for page in ("Settings", "SleepScreen", "HolidayOutfits", "Diagnostics",
                                                "About", "WhatsNew", "FirstNewt")),
            *(f"SettingsRow.{row}" for row in ("TimeZone", "TimeFormat", "SleepScreen", "Diagnostics", "Apps",
                                                "About", "QuickStart", "Frontlight")))
    print("PASS A4 touch only: every Settings row and page, choices kept across a cold boot")


def wifi_and_update(firmware):
    """Wi-Fi: type and save a password, test and forget the network; then Update's
    offer, its confirmation and back. Each visit is update mode, left by touch."""
    steps = (
        ("Settings", SETTINGS), ("Wi-Fi", (87, ROWS["Wifi"])), ("network", (220, 237)),
        *((f"key {index}", key) for index, key in enumerate(TYPING)),
        ("Back from Network saved", BACK), ("Test", (220, 516)), ("Back from Join", (100, 125)),
        ("Forget", (220, 573)), ("Back from Network forgotten", BACK),
        ("Back from Wi-Fi networks", (100, 125)),
        ("Settings again", SETTINGS), ("Update", (87, ROWS["Update"])), ("offer", (220, 180)),
        ("Back from Install", (100, 125)), ("Back from Update", (100, 125)),
    )
    with host_common.native_fixture_root() as world:
        # Another firmware in the spare slot makes the offer ask before it installs.
        preview_driver.update_fixtures.write(world, update="newer", a4=True)
        _, serial = play(firmware, world, [tap(*point) for _, point in steps])
        lines = serial.splitlines()
        saves = [line for line in lines if line.startswith("Newt Wi-Fi network save:")]
        forgets = [line for line in lines if line.startswith("Newt Wi-Fi network forget:")]
        written = "record 0, key-written 1, key 0"
        assert saves == [f"Newt Wi-Fi network save: {written}"] and forgets == [f"Newt Wi-Fi network forget: {written}"], \
            f"Wi-Fi save and forget by touch: {saves} {forgets}"
        # Result 1 is Connected.
        assert any(line.startswith("Newt Wi-Fi join: result 1, ") for line in lines), "Test did not join the saved network"
        visits = (lines.count("Newt restarting into update mode"), lines.count("Newt restarting into Newt"))
        assert visits == (2, 2), f"Wi-Fi and Update did not each open update mode and leave it: {visits}"
        assert "Newt restarting into the new Newt" not in serial, "the offer installed without asking"
        assert screen(world) == "0", "leaving update mode did not land on Home"
    reached("SettingsRow.Update", "SettingsRow.Wifi",
            *(f"UpdatePage.{page}" for page in ("List", "Confirm", "Networks", "Password", "Network", "Join")))
    print("PASS A4 touch only: Wi-Fi password, save, test and forget; Update's offer asks first; both back to Newt")


def update_outcomes(firmware):
    """Update's other endings, each left by touch: an install that failed to
    write, and a GitHub check that found nothing newer."""
    outcomes = (
        ("fail-write", (("Settings", SETTINGS), ("Update", (87, ROWS["Update"])), ("offer", (220, 180)),
                        ("Install", (200, 296)), ("Back from the failure", (100, 125)), ("inert", INERT))),
        ("check-latest", (("Settings", SETTINGS), ("Update", (87, ROWS["Update"])), ("Check GitHub", (220, 180)),
                          ("Back from up to date", (100, 125)), ("Back from Update", (100, 125)), ("inert", INERT))),
    )
    # The check needs a saved network: join the open Tower 7, fifth listed, by touch.
    save_open = (SETTINGS, (87, ROWS["Wifi"]), (220, 461), (100, 125))
    for fixture, steps in outcomes:
        with host_common.native_fixture_root() as world:
            preview_driver.update_fixtures.write(
                world, update=fixture, a4=True,
                run=lambda _keys: play(firmware, world, [tap(*point) for point in save_open]))
            spare = (world / "partitions/app1.bin").read_bytes()[:4096]
            _, serial = play(firmware, world, [tap(*point) for _, point in steps])
            lines = serial.splitlines()
            visits = (lines.count("Newt restarting into update mode"), lines.count("Newt restarting into Newt"))
            assert visits == (1, 1), f"{fixture}: Update was not opened and left by touch: {visits}"
            assert screen(world) == "0", f"{fixture}: leaving update mode did not land on Home"
            # Update mode numbers its shots from 1 and the Newt boot after it
            # overwrites only its first, so shots 2 and 3 met the fourth and fifth
            # taps: a lone message page has no ink under its text, a list does.
            met = [(world / f"before-touch-{step}.bin").read_bytes() for step in (2, 3)]
            below = [native_ink(frame, 0, 240, 552, 740) > 0 for frame in met]
            if fixture == "fail-write":
                assert below == [True, False], f"Install did not lead from the confirmation to the failure: {below}"
                # The install began, erasing the spare slot, before the injected write failed.
                erased = (world / "partitions/app1.bin").read_bytes()[:4096]
                assert set(spare) != {0xFF} and set(erased) == {0xFF}, "Install failed before it wrote anything"
                assert not rust_preview.other_slot_selected(world), "a failed install selected the new image"
            else:
                assert below == [False, True], f"Back from up to date did not return to Update's list: {below}"
                # Result 4 is the running release: nothing newer.
                assert any(line.startswith("Newt update online: result 4, ") for line in lines), \
                    "Check GitHub did not reach up to date"
    reached("UpdatePage.Installing", "UpdatePage.Result", "UpdatePage.Online")
    print("PASS A4 touch only: a failed install and an up-to-date check, each left by touch")


def shelves(firmware):
    """An empty shelf's Add books, and a missing card's Books and its Open row."""
    empty = (("Skip quick start", (200, 663)), ("Books", BOOKS), ("Add books", (120, 250)),
             ("Back from Add books", (45, 100)), ("Back from Books", (45, 100)), ("inert", INERT))
    missing = (("Books", BOOKS), ("Back from Books", (45, 100)), ("Books again", BOOKS), ("Open", (200, 610)))
    with host_common.native_fixture_root() as world:
        shots, _ = play(firmware, world, [tap(*point) for _, point in empty])
        moved(shots, [name for name, _ in empty])
        assert screen(world) == "0", "an empty shelf's Back did not return Home"
    with host_common.native_fixture_root() as world:
        preview_driver.write_conf(world, {"card.absent": 1})
        shots, _ = play(firmware, world, [tap(*point) for _, point in missing])
        moved(shots, [name for name, _ in missing])
        assert screen(world) == "4", "a missing card's Open row did not open the sample"
    print("PASS A4 touch only: an empty shelf's Add books; a missing card's Books, Back and Open")


# An installed card app's choice pager, on its "Choice N of 3" line, and its Select row.
CHOICE_NEXT, CHOICE_PREVIOUS = (450, 322), (100, 322)
# Select sits under each choice's text: the first's is one line shorter.
FIRST_SELECT, CHOICE_SELECT = (100, 472), (100, 505)


def card_app(firmware):
    """A card app installed and opened by touch, each of its choices reached by
    the pager, which wraps both ways, a note opened and closed, and Select
    leaving the app for the book: Back would land in Settings instead."""
    steps = (
        ("Skip quick start", (200, 663)), ("Settings", SETTINGS), ("Apps", (87, ROWS["Apps"])),
        ("Install", (200, 495)), ("Open", (200, 266)), ("choice Previous", CHOICE_PREVIOUS),
        ("choice Next", CHOICE_NEXT), ("choice Next again", CHOICE_NEXT), ("Select the note", CHOICE_SELECT),
        ("Back from the note", BACK), ("choice Next to the last", CHOICE_NEXT),
        ("choice Next past the last", CHOICE_NEXT), ("Select the first choice", FIRST_SELECT), ("inert", INERT),
    )
    names = [name for name, _ in steps]
    with host_common.native_fixture_root() as world:
        preview_driver.app_world(firmware, world, "offer")
        shots, _ = play(firmware, world, [tap(*point) for _, point in steps])
        moved(shots, names)
        assert (world / "nvs/newt_apps/slot0").exists(), "the card app offer's Install row did not install"
        # Previous from the first choice wrapped to the last, which Next reached
        # the long way, and Next from the last wrapped to the first.
        met = lambda name: shots[names.index(name)]
        assert met("choice Next") == met("choice Next past the last"), "choice Previous did not wrap to the last"
        assert met("choice Previous") == met("Select the first choice"), "choice Next did not wrap to the first"
        assert screen(world) == "4", "the first choice's Select did not open the book"
    # A choice too long to show gets the "does not fit" page, whose pager still
    # leads past it. This app's long title and subtitle move every row down.
    source = json.loads((preview_driver.APP_FIXTURES / "quiet-hour.json").read_text())
    source.update(title=" ".join(["M" * 10] * 3), subtitle=" ".join(["W" * 12] * 3))
    source["cards"][0]["title"] = "W" * 32
    overflow = (
        ("Skip quick start", (200, 663)), ("Settings", SETTINGS), ("Apps", (87, ROWS["Apps"])),
        ("Install", (200, 602)), ("Open", (200, 298)), ("overflow Next", (450, 574)),
        ("choice Previous to the overflow", (100, 429)), ("inert", INERT),
    )
    names = [name for name, _ in overflow]
    with host_common.native_fixture_root() as world:
        apps = world / "card/Newt/Apps"
        apps.mkdir(parents=True)
        (apps / "quiet-hour.newt").write_bytes(newt_package.encode_app(newt_package.validate_source(json.dumps(source).encode())))
        shots, _ = play(firmware, world, [tap(*point) for _, point in overflow])
        moved(shots, names)
        assert shots[names.index("overflow Next")] == shots[names.index("inert")], \
            "choice Previous did not return to the choice too long to show"
    reached("CardAppPage.Offer", "CardAppPage.Installed")
    print("PASS A4 touch only: a card app installed, opened and every choice reached and selected by touch, "
          "past one too long to show")


def chapters_book(shelf):
    chapters = [(f"c{index:02d}.xhtml", f"Chapter {index + 1}",
                 page_turn_fixtures._chapter_xhtml(f"Chapter {index + 1}", index, 3, seed=5)) for index in range(12)]
    (shelf / "Many.epub").write_bytes(page_turn_fixtures._build_epub("many-chapters", "Many Chapters", chapters))


def books_and_reader(firmware):
    """Books' shelves, Add books, a book's pages, menu, Chapters past its first
    rows, Reading settings, Reading statistics, Mark as finished, the drawer in
    every orientation, Stats, the sample and Home."""
    ccw, cw = landscape("ccw"), landscape("cw")
    # The turned pages' menu, its Reading settings row, Orientation and Save.
    turned = lambda turn: (("menu", turn(384, 276)), ("Reading settings", turn(250, 264)),
                           ("Orientation", turn(250, 178)), ("Save", turn(250, 393)))
    steps = (
        ("Skip quick start", tap(200, 663)), ("sample", tap(276, 483)), ("Home key from the sample", (HOME_KEY,)),
        ("Home drawer", tap(276, 11)), ("drawer switch", tap(192, 58)), ("drawer switch back", tap(192, 58)),
        ("drawer cross", tap(492, 56)),
        ("Stats", tap(*STATS)), ("Stats Back", tap(76, 120)),
        ("Books", tap(*BOOKS)), ("shelf Next", tap(470, 674)), ("swipe back", swipe(150, 450)),
        ("Add books", tap(120, 250)), ("Back from Add books", tap(45, 100)),
        ("swipe on", swipe(450, 150)), ("Many Chapters", tap(390, 490)),
        ("page Next", tap(440, 400)), ("page Next again", tap(440, 400)), ("page Previous", tap(100, 400)),
        ("menu", tap(280, 400)), ("Chapters", tap(250, READER_ROWS[1])), ("chapters Next", tap(*CHAPTERS_NEXT)),
        ("chapters Previous", tap(*CHAPTERS_PREVIOUS)), ("chapters Next again", tap(*CHAPTERS_NEXT)),
        ("chapters to the end", tap(*CHAPTERS_NEXT)), ("Chapter 12", tap(250, READER_ROWS[4])),
        ("drawer", tap(276, 11)), ("drawer cross on the page", tap(492, 56)),
        ("menu again", tap(280, 400)), ("Mark as finished", tap(250, READER_ROWS[4])),
        ("Mark as not finished", tap(250, READER_ROWS[4])), ("Mark as finished again", tap(250, READER_ROWS[4])),
        ("Reading statistics", tap(250, READER_ROWS[3])),
        ("statistics Back", tap(110, 235)), ("Reading settings", tap(250, READER_ROWS[2])),
        *((f"setting {row}", tap(250, READER_ROWS[row])) for row in range(5)),
        ("Cancel", tap(250, READER_ROWS[6])), ("Return to reading", tap(250, READER_ROWS[0])),
        ("menu to turn", tap(280, 400)), ("Reading settings to turn", tap(250, READER_ROWS[2])),
        ("Orientation", tap(250, READER_ROWS[0])), ("Save", tap(250, READER_ROWS[5])),
        ("ccw drawer", ccw(384, 11)), ("ccw cross", ccw(692, 56)), *((f"ccw {name}", turn) for name, turn in turned(ccw)),
        ("cw drawer", cw(384, 11)), ("cw cross", cw(692, 56)), *((f"cw {name}", turn) for name, turn in turned(cw)),
        ("menu for Home", tap(280, 400)), ("Home", tap(250, READER_ROWS[5])), ("inert", tap(*INERT)),
    )
    with host_common.native_fixture_root() as world:
        shelf = world / "card/Newt/Books"
        shelf.mkdir(parents=True)
        for index in range(6):
            shutil.copyfile(preview_driver.SAMPLE, shelf / f"Book {index + 1}.epub")
        chapters_book(shelf)
        preview_driver.write_conf(world, {"a4.frontlight": "present"})
        shots, serial = play(firmware, world, [gesture for _, gesture in steps])
        names = [name for name, _ in steps]
        moved(shots, names)
        # Each setting's value follows its label; Font's sample sits right of x 400.
        toggled(shots, names, {f"setting {row}": READER_ROWS[row] for row in range(5)}, 60, 400)
        listed = shots[names.index("chapters Next")]
        assert native_ink(listed, *CHAPTERS_NEXT_SIDE) > 0, "Chapters' first rows show no Chapters pager Next"
        ending = shots[names.index("Chapter 12")]
        assert native_ink(ending, *CHAPTERS_PREVIOUS_SIDE) > 0 and native_ink(ending, *CHAPTERS_NEXT_SIDE) == 0, \
            "Chapters' last rows show no Chapters pager Previous, or a Next"
        assert "Reader page: spine=11 page=0" in serial, "Chapters pager: Chapter 12 did not open"
        assert screen(world) == "0", "the menu's Home row did not return Home"
    reached("Screen.Stats", "Screen.Library", "Screen.EpubReading", "AddBooksPage.Charge",
            *(f"ReaderPanel.{panel}" for panel in ("Page", "Menu", "Chapters", "Settings", "Statistics")),
            *(f"ReadingSettingsRow.{row}" for row in ("Orientation", "TextSize", "Font", "SlimProgressBar",
                                                       "Refresh", "Save", "Cancel")),
            *(f"ReaderMenu.{row}" for row in ("Return to reading", "Chapters", "Reading settings",
                                              "Reading statistics", "Mark as finished", "Mark as not finished",
                                              "Home")))
    print("PASS A4 touch only: Books, a book's menu, Chapters past five, settings, statistics, drawer in three orientations, Home")


class Exempt(str):
    """No touch path is owed: why."""


class Elsewhere(tuple):
    """Reached by touch in another gated test: (file, function)."""


# Every interactive variant and the journey that reaches it here, a deeper
# touch test that does, or why none is owed. Parsed from the sources below.
SOURCES = {
    "Screen": ("rust/core/src/app.rs", "Screen"),
    "DevicePage": ("rust/core/src/app.rs", "DevicePage"),
    "SettingsRow": ("rust/core/src/app.rs", "SettingsRow"),
    "StatsGraphView": ("rust/core/src/app.rs", "StatsGraphView"),
    "Step": ("rust/core/src/quick_start.rs", "Step"),
    "View": ("rust/core/src/pause.rs", "View"),
    "ReaderPanel": ("rust/reader-ui/src/dispatch.rs", "ReaderPanel"),
    "ReadingSettingsRow": ("rust/reader-ui/src/dispatch.rs", "SettingsRow"),
    "UpdatePage": ("rust/device-ui/src/update.rs", "UpdatePage"),
    "AddBooksPage": ("rust/library-current-ui/src/lib.rs", "AddBooksPage"),
    "TransferScreen": ("rust/firmware/add_books/screens.rs", "Screen"),
    "CardAppPage": ("rust/tiny-app/src/install.rs", "Page"),
    "SetupPhase": ("rust/firmware/computer_setup.rs", "Phase"),
    "HistoryTab": ("rust/core/src/reading_history.rs", "HistoryTab"),
    "HistoryView": ("rust/core/src/reading_history.rs", "HistoryView"),
}
STATS_TEST = Elsewhere(("a4_stats_touch_test.py", "browse_book"))
INVENTORY = {
    "Screen.Home": quick_start, "Screen.Device": settings,
    "Screen.Reading": Exempt("no route enters it: Home's sample opens EpubReading (app.rs)"),
    "Screen.Sleeping": Exempt("the power key sleeps and wakes; it is not navigation"),
    "Screen.EpubReading": books_and_reader, "Screen.TinyApp": settings, "Screen.Library": books_and_reader,
    "Screen.QuickStart": quick_start, "Screen.Stats": books_and_reader,
    **{f"DevicePage.{page}": settings for page in ("Settings", "Diagnostics", "About", "FirstNewt",
                                                    "WhatsNew", "SleepScreen", "HolidayOutfits")},
    **dict.fromkeys(("DevicePage.FirmwareSwitch", "SettingsRow.FirmwareSwitch"),
                    Exempt("firmware switching is not qualified on A4: the row reads None and does nothing "
                           "(firmware_switch::locate)")),
    "DevicePage.Developer": Exempt("a hidden developer page, unlocked by the side keys on the first Newt "
                                   "(tests/a4_developer_unlock_test.py)"),
    **{f"SettingsRow.{row}": settings for row in ("TimeZone", "TimeFormat", "SleepScreen", "Diagnostics", "Apps",
                                                   "About", "QuickStart", "Frontlight")},
    "SettingsRow.Update": wifi_and_update, "SettingsRow.Wifi": wifi_and_update,
    **{f"StatsGraphView.{view}": STATS_TEST for view in ("Summary", "Days", "Periods")},
    **{f"Step.{step}": quick_start for step in ("Welcome", "Reading", "TimeZone", "Wifi", "Books", "Done")},
    "View.Experience": settings, "View.Settings": settings,
    **{f"ReaderPanel.{panel}": books_and_reader for panel in ("Page", "Menu", "Chapters", "Settings", "Statistics")},
    **{f"ReadingSettingsRow.{row}": books_and_reader for row in ("Orientation", "TextSize", "Font",
                                                                  "SlimProgressBar", "Refresh", "Save", "Cancel")},
    **{f"UpdatePage.{page}": wifi_and_update for page in ("List", "Confirm", "Networks", "Password", "Network",
                                                          "Join")},
    "UpdatePage.Installing": update_outcomes, "UpdatePage.Result": update_outcomes,
    "UpdatePage.Online": update_outcomes,
    **{f"ReaderMenu.{row}": books_and_reader for row in ("Return to reading", "Chapters", "Reading settings",
                                                          "Reading statistics", "Mark as finished",
                                                          "Mark as not finished", "Home")},
    # Every Add books page draws one row and Back (library-current-ui add_books.rs).
    "AddBooksPage.Charge": books_and_reader,
    "AddBooksPage.Ready": Elsewhere(("a4_confirm_row_test.py", "add_books_start")),
    **dict.fromkeys(("AddBooksPage.Paused", "AddBooksPage.SaveUnconfirmed"),
                    Exempt("Charge's and Ready's row and Back, after a failed Wi-Fi or a failed save")),
    "TransferScreen.Join": Elsewhere(("a4_add_books_touch_test.py", "done_then_books")),
    "TransferScreen.Results": Elsewhere(("a4_add_books_touch_test.py", "done_then_books")),
    "TransferScreen.Receiving": Elsewhere(("a4_add_books_touch_test.py", "stop")),
    "TransferScreen.Finishing": Elsewhere(("a4_add_books_touch_test.py", "finishing")),
    **dict.fromkeys(("TransferScreen.NoNetwork", "TransferScreen.Unstarted"),
                    Exempt("no targets: the transfer boot restarts on its own")),
    "CardAppPage.Offer": card_app, "CardAppPage.Installed": card_app,
    **dict.fromkeys(("CardAppPage.Refused", "CardAppPage.Unconfirmed"),
                    Exempt("Back only, the same target as Offer's, after a refused or unconfirmed install")),
    **dict.fromkeys(("SetupPhase.Consent", "SetupPhase.Summary", "SetupPhase.Books"),
                    Elsewhere(("a4_confirm_row_test.py", "setup_summary"))),
    "SetupPhase.Idle": Exempt("no page: the installer has not asked"),
    # Home's Stats: Reading history's tabs and views.
    **dict.fromkeys(("HistoryTab.Stats", "HistoryTab.Insights", "HistoryView.Activity"),
                    Elsewhere(("a4_stats_touch_test.py", "insights_activity"))),
    **dict.fromkeys(("HistoryView.Habits", "HistoryView.Compare"),
                    Elsewhere(("a4_stats_touch_test.py", "insights_habits_compare"))),
    **dict.fromkeys(("HistoryView.Days", "HistoryView.TimeOfDay", "HistoryView.AllTime"),
                    Elsewhere(("a4_stats_touch_test.py", "browse_system"))),
    **dict.fromkeys(("HistoryView.Month", "HistoryView.Year"), Elsewhere(("a4_stats_touch_test.py", "calendar_views"))),
    **dict.fromkeys(("HistoryTab.Retrospectives", "HistoryView.Monthly", "HistoryView.Annual"),
                    Elsewhere(("a4_stats_touch_test.py", "retrospectives"))),
    "HistoryView.ByBook": Elsewhere(("a4_stats_touch_test.py", "book_context")),
    "SetupPhase.Saving": Exempt("a moment's progress while the installer's settings save"),
}
JOURNEYS = (quick_start, settings, wifi_and_update, update_outcomes, shelves, card_app, books_and_reader)


def variants(text, name):
    """An enum's variants: their fields, attributes, discriminants and comments aside."""
    start = re.search(rf"pub enum {name}\b[^{{]*\{{", text).end()
    body = re.sub(r"//[^\n]*|#\[[^\]]*\]", "", text[start:])
    depth, top = 0, []
    for char in body:
        if char in "({":
            depth += 1
        elif char in ")}":
            if depth == 0:
                break
            depth -= 1
        elif depth == 0:
            top.append(char)
    return [re.match(r"\s*(\w+)", item).group(1) for item in "".join(top).split(",") if item.strip()]


def menu_rows(text):
    """The reading menu's row labels, as `render_reader_overlay` lists them."""
    labels = re.search(r"let labels: \[&\[u8\]; \d+\] = \[(.*?)\];", text, re.DOTALL).group(1)
    return re.findall(r'b"([^"]+)"', labels)


def interactive(read=lambda path: (ROOT / path).read_text()):
    keys = {f"{group}.{variant}" for group, (path, name) in SOURCES.items() for variant in variants(read(path), name)}
    return keys | {f"ReaderMenu.{row}" for row in menu_rows(read("rust/reader-ui/src/overlay.rs"))}


def inventory(keys):
    """Every interactive variant has an entry, and every entry still exists."""
    missing, stale = sorted(keys - INVENTORY.keys()), sorted(INVENTORY.keys() - keys)
    assert not missing, f"no touch coverage for {missing}: add a journey step or an exemption"
    assert not stale, f"touch coverage names variants that no longer exist: {stale}"
    gated = (ROOT / "tools/gate_plan.py").read_text()
    for key, owner in INVENTORY.items():
        if isinstance(owner, Elsewhere):
            test, function = owner
            assert f"def {function}(" in (ROOT / "tests" / test).read_text() and f'"{test}"' in gated, (key, owner)
        elif isinstance(owner, Exempt):
            assert owner.strip(), key
        else:
            assert owner in JOURNEYS, key


def visited():
    owed = {key for key, owner in INVENTORY.items() if owner in JOURNEYS}
    assert owed <= VISITED, f"journeys never reached {sorted(owed - VISITED)}"


def expect_failure(name, check, expected):
    try:
        check()
    except AssertionError as error:
        assert expected in str(error), (name, error)
    else:
        raise AssertionError(f"{name} negative control survived")
    print(f"PASS A4 touch-only negative control: {name}")


def negative_controls():
    # The inventory refuses a new Settings row, a new page carrying fields, and
    # a row that left the source.
    source = lambda path: (ROOT / path).read_text()
    added = lambda path: source(path).replace("pub enum SettingsRow { #[default] TimeZone,",
                                              "pub enum SettingsRow { #[default] TimeZone, Brightness,")
    expect_failure("new Settings row", lambda: inventory(interactive(added)), "no touch coverage for")
    fielded = lambda path: source(path).replace("    NoNetwork,\n", "    Waiting { join: &'a Join, tries: u8 },\n    NoNetwork,\n")
    expect_failure("new transfer page", lambda: inventory(interactive(fielded)), "TransferScreen.Waiting")
    expect_failure("removed Settings row", lambda: inventory(interactive(source) - {"SettingsRow.Apps"}),
                   "no longer exist")
    controls = (
        ("time zone pager targets", quick_start, "zone Next did nothing", [
            ("system-ui/src/pager.rs", "targets.record(clip, side, action, None);", "let _ = (clip, side);")]),
        # Each list's dispatcher steps as if buttons led, so Next moves an unseen focus.
        ("time zone paging in Settings", settings, "zone Next did nothing", [
            ("system-ui/src/lib.rs", "action == Action::Next, modality)", "action == Action::Next, Default::default())")]),
        ("time zone paging in Quick start", quick_start, "zone Next did nothing", [
            ("core/src/quick_start_policy.rs", "action == Action::Next, facts.modality)",
             "action == Action::Next, Default::default())")]),
        ("Chapters pager targets", books_and_reader, "chapters Next did nothing", [
            ("reader-ui/src/overlay.rs", "push(rect_in(screen, side.x, side.y, side.x + side.width, side.y + side.height), action, None);",
             "let _ = (side, action);")]),
        # Paging works, but a cold boot forgets the zone Quick start saved.
        ("time zone restore", quick_start, "Quick start's time zone was not kept", [
            ("device-ui/src/home_clock.rs", "self.restore_time_zone(store);",
             "if false { self.restore_time_zone(store); }")]),
        ("card app choice pager", card_app, "choice Previous did nothing", [
            ("tiny-app/src/lib.rs", "page.pager(band, true, true);", "let _ = band;")]),
        ("card app overflow pager", card_app, "overflow Next did nothing", [
            ("tiny-app/src/lib.rs", "page.pager(below, true, true);", "let _ = below;")]),
        ("Chapters paging", books_and_reader, "chapters Next did nothing", [
            ("reader-ui/src/dispatch.rs", "action == Action::Next, ui.modality)",
             "action == Action::Next, Default::default())")]),
    )
    with rust_preview.dependency_control_batch(a4=True) as build:
        for name, check, expected, edits in controls:
            control = build([], dependencies=edits)
            expect_failure(name, lambda: check(control), expected)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--negative-controls", action="store_true")
    args = parser.parse_args()
    inventory(interactive())
    firmware = rust_preview.build(a4=True)
    for journey in JOURNEYS:
        journey(firmware)
    visited()
    print("PASS A4 touch only: every inventoried screen, page, row and panel by touch")
    if args.negative_controls:
        negative_controls()


if __name__ == "__main__":
    main()
