#!/usr/bin/env python3
"""Page an A4 Books shelf with raw taps on its Previous and Next bar."""
from pathlib import Path
import argparse
import re
import shutil
import sys

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / "tools"), str(ROOT / "tests")]
import host_common
import preview_driver
import rust_preview
from a4_frontlight_drawer_test import play
from a4_touch_journey_test import SETTINGS_Y, native_ink, panel_tap
from library_preview_test import centered_add_books

LIFT = (65535, 0, 0)


def tap(x, y):
    return (panel_tap(x, y),)


def swipe(start, end):
    # Raw samples with no hold: a lift, two moves of one contact, a lift.
    return (LIFT, (*panel_tap(start, 400)[:2], 0), (*panel_tap(end, 400)[:2], 0), LIFT)


PREVIOUS, NEXT, LEFT = tap(80, 674), tap(470, 674), swipe(450, 150)
# Each side's whole target; an end of the shelf leaves its side blank.
PREVIOUS_AREA, NEXT_AREA = (36, 646, 216, 702), (336, 646, 516, 702)
COUNTER = (216, 646, 336, 702)


def two_shelves(firmware, world):
    # Six books and Add books make two shelves of four.
    rust_preview.run(firmware, world, preview_driver.SKIP_QUICK_START)
    shelf = world / "card/Newt/Books"
    shelf.mkdir(parents=True, exist_ok=True)
    for index in range(6):
        shutil.copyfile(preview_driver.SAMPLE, shelf / f"Book {index + 1}.epub")


def pages(firmware):
    with host_common.native_fixture_root() as world:
        two_shelves(firmware, world)
        # Books, Next, then at the end Next and a leftward swipe, Previous, a
        # swipe back to the second shelf, and its first cover.
        gestures = (tap(112, 658), NEXT, NEXT, LEFT, PREVIOUS, LEFT, tap(158, 260), tap(4, 20))
        steps = [sample for gesture in gestures for sample in gesture]
        (world / "touch.txt").write_text("".join(f"{x} {y} {ms}\n" for x, y, ms in steps))
        _, serial = rust_preview.run(firmware, world, list(range(10, 10 + len(steps))))
        # The frame each gesture met: the shot before its first sample.
        starts = [sum(map(len, gestures[:index])) + 1 for index in range(len(gestures))]
        _, first, second, end, swiped, back, again, _ = [
            (world / f"before-touch-{step}.bin").read_bytes() for step in starts]
        crop = lambda panel, area: [native_ink(panel, x, area[1], x + 1, area[3]) for x in range(area[0], area[2])]
        assert second != first and crop(second, COUNTER) != crop(first, COUNTER), "Next did not turn the shelf"
        assert end == second, "Next at the last shelf did something"
        assert swiped == second, "a swipe past the last shelf did something"
        assert back == first, "Previous did not return to the first shelf"
        assert again == second, "a swipe did not turn the shelf"
        for panel, blank, shown in ((first, PREVIOUS_AREA, NEXT_AREA), (second, NEXT_AREA, PREVIOUS_AREA)):
            assert native_ink(panel, *blank) == 0 and native_ink(panel, *shown) > 0, "a shelf end shows the wrong side"
        receipt = (world / "receipt.txt").read_text()
        assert re.search(r"^STATUS screen=4 ", receipt, re.MULTILINE), "the second shelf's cover did not open a book"
        selected = (world / "card/Newt/State/newt-selected.nrs").read_bytes()
        assert b"Book 4.epub" in selected and b"Book 1.epub" not in selected, "the second shelf opened the wrong book"
        assert "Reader page: spine=0" in serial
    print("PASS A4 Books paging: Next and Previous turn whole shelves, stop at the ends, and open the second shelf's book")


def details(firmware):
    for duration, actions, expected in (
        (640, [], "add"), (160, [], "open"), (640, [], "details"), (640, [530], "open"),
        (640, [680, 590], "cancel"), (640, [680, 680], "remove"),
    ):
        with host_common.native_fixture_root() as world:
            rust_preview.run(firmware, world, preview_driver.SKIP_QUICK_START)
            book = world / "card/Newt/Books/sample.epub"
            book.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(preview_driver.SAMPLE, book)
            x = 158 if expected == "add" else 350
            steps = [panel_tap(112, 658), (*panel_tap(x, 250)[:2], duration)]
            steps.extend(panel_tap(270, y) for y in actions)
            (world / "touch.txt").write_text("".join(f"{x} {y} {ms}\n" for x, y, ms in steps))
            rust_preview.run(firmware, world, list(range(10, 10 + len(steps))))
            reading = "STATUS screen=4 " in (world / "receipt.txt").read_text()
            assert reading == (expected == "open"), f"unexpected reader after {expected}"
            assert book.exists() == (expected != "remove"), f"wrong file state after {expected}"
            if expected == "add":
                add = (world / "frame.pbm").read_bytes()
            if expected == "details":
                page = (world / "frame.pbm").read_bytes()
                assert page != add, "Add books opened details"
            if expected == "cancel":
                assert page == (world / "frame.pbm").read_bytes(), "Cancel did not restore details"
    print("PASS A4 Books tap, hold, open, Cancel and confirmed removal")


def refreshes(firmware):
    """The refresh each paint asks the panel for. The driver's own Fast limit is
    tested in a4_display_ledger.cpp."""
    books, back = panel_tap(112, 658), panel_tap(76, 112)
    hold = (*panel_tap(350, 250)[:2], 640)
    delete, cancel = panel_tap(270, 680), panel_tap(270, 590)
    next_button = 5  # Moves the focus.
    settings, apps = panel_tap(440, 658), panel_tap(87, SETTINGS_Y["Apps"])
    turns = (*NEXT, *PREVIOUS) * 5
    full, fast = ["binary-full"], ["binary-fast"]
    with host_common.native_fixture_root() as world:
        two_shelves(firmware, world)
        play(firmware, world, books, *NEXT)  # Finish idle cover work before tracing.
        # Each journey starts with Home's Full paint.
        for name, gestures, expected in (
            ("Books paging", (books, *turns), full + fast * 4 + full + fast * 4 + full + fast),
            ("Book details", (books, hold, delete, cancel, back, *turns[:3]),
             full + fast + full + fast * 4 + full + fast),
            # The driver clears on the fifth Fast paint, so Back must not flash again.
            ("Long visit to Book details", (books, hold, *(delete, cancel) * 2, next_button, back, *turns[:4]),
             full + fast + full + fast * 9 + full),
            ("Back to Books", (books, *turns[:2], hold, back, *turns[:4]), full + fast * 3 + full + fast * 4 + full),
            ("menus", (settings, apps, *(back, apps) * 5), full + fast * 9 + full + fast * 2),
        ):
            play(firmware, world, *gestures, **{"card.trace": "panel", "card.trace.panel": 1})
            trace = world / "card-trace.txt"
            modes = [op for line in trace.read_text().splitlines() if (op := line.split()[0]).startswith("binary-")]
            trace.unlink()
            assert modes == expected, f"{name} refreshes: {modes}"
    print("PASS A4 refreshes: Book details opens on a clear, Books clears after four Fast paints, menus after nine")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--negative-controls", action="store_true")
    args = parser.parse_args()
    firmware = rust_preview.build(a4=True)
    pages(firmware)
    details(firmware)
    refreshes(firmware)
    centered_add_books(firmware, a4=True)
    if not args.negative_controls:
        return
    # The press must carry the screen's modality; a cursor's step would not turn the shelf.
    expect_failure("modality", rust_preview.control([("app_image.rs", "modality: self.displayed.modality.current() }",
                                                      "modality: Default::default() }")], a4=True), "did not turn")
    for name, file, old, new, expected in (
        ("details clear", "reader_book_details.rs", "ui.ui_refresh.owe_full();", "let _ = ();", "Book details refreshes"),
        ("Books limit", "app_runtime/library.rs", "SHELF_FAST_PAINTS: u8 = 4;", "SHELF_FAST_PAINTS: u8 = 9;", "Books paging refreshes"),
        ("second clear on Back", "app_runtime/library.rs", "self.ui_refresh.clear_at(SHELF_FAST_PAINTS);",
         "for count in SHELF_FAST_PAINTS..9 { self.ui_refresh.clear_at(count); }", "Long visit to Book details refreshes"),
    ):
        expect_failure(name, rust_preview.control([(file, old, new)], a4=True), expected, refreshes)
    shelf = "library-current-ui/src/lib.rs"
    with rust_preview.dependency_control_batch(a4=True) as build:
        hold = build([], dependencies=[("salamander/input/touch.rs",
            "if holds && !contact.moved", "if false && holds && !contact.moved")])
        try:
            details(hold)
        except AssertionError as error:
            assert "unexpected reader after details" in str(error), error
        else:
            raise AssertionError("disabled hold survived")
        for name, old, new, expected in (
            ("shelf turn", "Action::Previous | Action::Next if !modality.shows_navigation_focus() => {",
             "Action::Previous | Action::Next if false => {", "did not turn"),
            ("shelf wrap", "Action::Next if first + SHELF_BOOKS <= last => first + SHELF_BOOKS,",
             "Action::Next => (first + SHELF_BOOKS) % (last + 1),", "a swipe past the last shelf"),
        ):
            expect_failure(name, build([], dependencies=[(shelf, old, new)]), expected)


def expect_failure(name, firmware, expected, journey=pages):
    try:
        journey(firmware)
    except AssertionError as error:
        assert expected in str(error), (name, error)
    else:
        raise AssertionError(f"{name} negative control survived")
    print(f"PASS A4 negative control: {name}")


if __name__ == "__main__":
    main()
