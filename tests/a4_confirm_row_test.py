#!/usr/bin/env python3
"""Verify A4 page Confirm rows (summary Next, Update Install, Apps, Pocket pause)."""
from pathlib import Path
import argparse
import json
import re
import shutil
import sys

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
sys.path.insert(0, str(ROOT / "tests"))
import host_common
import newt_package
import preview_driver
import rust_preview
from a4_touch_journey_test import SETTINGS_Y, ink, panel_tap


def taps_only(firmware, world, taps):
    """Run raw touches alone; return the frame each tap met (before-touch; None
    after a restart renumbers them) and the serial."""
    return keys_and_taps(firmware, world, list(range(10, 10 + len(taps))), taps)


def keys_and_taps(firmware, world, actions, taps):
    """Like taps_only, with physical keys among the touch steps (10 + tap index);
    a shot per action, None for keys."""
    preview_driver.fresh(world)
    # An earlier run's shots would stand in for steps this run never reached.
    for stale in world.glob("before-touch-*.bin"):
        stale.unlink()
    (world / "touch.txt").write_text("".join(f"{x} {y} {ms}\n" for x, y, ms in (panel_tap(*tap) for tap in taps)))
    _, serial = rust_preview.run(firmware, world, actions)
    shots = (world / f"before-touch-{step}.bin" for step in range(1, len(actions) + 1))
    return [shot.read_bytes() if shot.exists() else None for shot in shots], serial


def screen(world):
    return re.search(r"^STATUS screen=(\d+) ", (world / "receipt.txt").read_text(), re.MULTILINE).group(1)


# Page Confirm rows. Where no footer labels Confirm, each page whose Confirm is
# its own action draws it as a row; these taps land on those rows.
INERT = (4, 430)
# Home's Settings tile, then Settings' fifth row, Apps.
APPS = ((440, 658), (87, SETTINGS_Y["Apps"]))


def setup_summary(firmware):
    # Allow, then the summary's Next. Each step's save is checked by a cold boot.
    with host_common.native_fixture_root() as world:
        # The installer's message waits on the new card's Quick start; Allow is a tap here.
        preview_driver.installer_setup_world(world, "saved")
        frames, serial = taps_only(firmware, world, ((120, 273), (200, 445), INERT))
        assert '"setting":"holiday-outfits","result":"saved"' in serial, serial
        _, summary, books = frames
        assert summary != books, "the Quick start summary did not move on with a tap on Next"
        # The summary's Next saved Quick start at Books: a cold boot resumes there.
        (world / "usb-input.txt").unlink()
        resumed, _ = taps_only(firmware, world, (INERT,))
        assert screen(world) == "7" and resumed[0] == books, "a cold boot after the summary did not resume at Books"
        # Resumed, Books leads to You're all set; Go to Home finishes, and stays finished.
        taps_only(firmware, world, ((120, 406), (160, 526), INERT))
        assert screen(world) == "0", "the resumed Quick start did not finish at Home"
        preview_driver.fresh(world)
        rust_preview.run(firmware, world, [])
        assert screen(world) == "0", "a cold boot after Quick start reopened it"


def update_confirm_install(firmware):
    # Another firmware in the spare slot makes Update ask before Install.
    with host_common.native_fixture_root() as world:
        rust_preview.run(firmware, world, preview_driver.SKIP_QUICK_START)
        preview_driver.update_fixtures.write(world, update="newer", a4=True)
        payload = (world / "card/Newt/Update/newt.bin").read_bytes()
        _, serial = taps_only(firmware, world, ((440, 658), (220, SETTINGS_Y["Update"]), (220, 180), (200, 296)))
        assert "Newt restarting into the new Newt" in serial, "Update's Install row did not install"
        app1 = (world / "partitions/app1.bin").read_bytes()
        assert app1[:len(payload)] == payload and rust_preview.other_slot_selected(world), \
            "Update's Install row did not write and select app1"


def card_app_install(firmware):
    with host_common.native_fixture_root() as world:
        rust_preview.run(firmware, world, preview_driver.SKIP_QUICK_START)
        preview_driver.app_world(firmware, world, "offer")
        taps_only(firmware, world, (*APPS, (200, 495), INERT))
        assert (world / "nvs/newt_apps/slot0").exists(), "the card app offer's Install row did not install"


def card_app_open(firmware):
    # Install with the Confirm key so only Open's row is under test; a later
    # visit to Apps shows the same app.
    with host_common.native_fixture_root() as world:
        rust_preview.run(firmware, world, preview_driver.SKIP_QUICK_START)
        preview_driver.app_world(firmware, world, "offer")
        frames, _ = keys_and_taps(firmware, world, [10, 11, preview_driver.CONFIRM, 12, 13],
                                  (*APPS, (200, 266), INERT))
        assert (world / "nvs/newt_apps/slot0").exists(), "the Confirm key did not install the card app"
        _, _, _, installed, opened = frames
        assert opened != installed, "Installed's Open row did not open the app"
        again, _ = taps_only(firmware, world, (*APPS, INERT))
        assert again[2] == opened, "Installed's Open row did not open the installed app"


# The A4 page's safe bottom: a row whose label ends below it is off the page.
PAGE_BOTTOM = 736


def assert_rounded_outline(pbm, left, top, right, bottom, name):
    """Verify an A4 TouchDirect rounded outline button (r=4 corners white,
    1 px border inked, interior padding white, centered label inked)."""
    assert ink(pbm, left, top, left + 1, top + 1) == 0, f"{name}: top-left corner inked"
    assert ink(pbm, right - 1, top, right, top + 1) == 0, f"{name}: top-right corner inked"
    assert ink(pbm, left + 4, top, right - 4, top + 1) == (right - left - 8), f"{name}: top border broken"
    assert ink(pbm, left + 4, bottom - 1, right - 4, bottom) == (right - left - 8), f"{name}: bottom border broken"
    assert ink(pbm, left, top + 4, left + 1, bottom - 4) == (bottom - top - 8), f"{name}: left border broken"
    assert ink(pbm, right - 1, top + 4, right, bottom - 4) == (bottom - top - 8), f"{name}: right border broken"
    assert ink(pbm, left + 6, top + 6, left + 18, bottom - 6) == 0, f"{name}: outline interior not white"
    cx = (left + right) // 2
    assert ink(pbm, cx - 40, top + 8, cx + 40, bottom - 8) > 0, f"{name}: label missing inside outline"


def row_label_bottom(pbm, name):
    """The bottom of the lowest inked band under the header, checked to be a
    lone rounded touch button (52 px tall, white interior) inside the page with a blank gap above."""
    rows = [y for y in range(160, 768) if ink(pbm, 36, y, 516, y + 1)]
    assert rows[-1] < PAGE_BOTTOM, f"the {name} row ends at y {rows[-1]}, below the page"
    top = rows[-1]
    while top - 1 in rows:
        top -= 1
    above = top - max((y for y in rows if y < top), default=160) - 1
    height = rows[-1] - top + 1
    # Text running into the button would merge with its border into a taller band.
    assert height == 52 and above >= 8, \
        f"the {name} row is not clear of the page's text ({height} px tall, {above} px apart)"
    assert_rounded_outline(pbm, 36, top, 516, rows[-1] + 1, name)
    return rows[-1]


def standalone_action_button_visual(firmware):
    # Verify a real A4 TouchDirect standalone RowEnd::Action list row renders as
    # a rounded outline button with white interior (Quick Start Welcome's Start).
    with host_common.native_fixture_root() as world:
        taps_only(firmware, world, (INERT,))
        pbm = (world / "frame.pbm").read_bytes()
        # Quick Start Welcome Start button sits in pitch=44 slot y=597..641 (inset_y=2 -> 599..639).
        assert_rounded_outline(pbm, 36, 599, 516, 639, "Quick Start Welcome Start")


def wide_app(version):
    source = json.loads((preview_driver.APP_FIXTURES / "quiet-hour.json").read_text())
    # Each word is wider than half a line, so the longest valid title and
    # subtitle take a line per word: the tallest offer an app can ask for.
    source.update(title=" ".join(["M" * 10] * 3), subtitle=" ".join(["W" * 12] * 5), version=version)
    return newt_package.encode_app(newt_package.validate_source(json.dumps(source).encode()))


def card_app_long_offer(firmware):
    # The tallest title and subtitle still leave the Install row its own
    # place, also when the update's longer text no longer fits.
    with host_common.native_fixture_root() as world:
        rust_preview.run(firmware, world, preview_driver.SKIP_QUICK_START)
        (world / "card/Newt/Apps").mkdir(parents=True)
        slots = world / "nvs/newt_apps"
        saved = lambda: {slot.name: slot.read_bytes() for slot in slots.glob("slot*")}
        for version in ("1.2.0", "1.2.1"):
            (world / "card/Newt/Apps/wide.newt").write_bytes(wide_app(version))
            before = saved() if slots.exists() else {}
            taps_only(firmware, world, APPS)
            bottom = row_label_bottom((world / "frame.pbm").read_bytes(), f"{version} Install")
            taps_only(firmware, world, (*APPS, (200, bottom - 12)))
            assert slots.exists() and saved() != before, f"the long {version} offer's Install row did not install"


def card_app_select(firmware):
    # An installed card app's choice is the page's own Select; the first one opens the book.
    with host_common.native_fixture_root() as world:
        rust_preview.run(firmware, world, preview_driver.SKIP_QUICK_START)
        books = world / "card/Newt/Books"
        books.mkdir(parents=True)
        shutil.copyfile(preview_driver.SAMPLE, books / "Lantern.epub")
        preview_driver.app_world(firmware, world, "installed")
        taps_only(firmware, world, (*APPS, INERT))
        bottom = row_label_bottom((world / "frame.pbm").read_bytes(), "Select")
        taps_only(firmware, world, (*APPS, (200, bottom - 12), INERT))
        assert screen(world) == "4", "the card app's Select row did not open the book"


def pause_edit(firmware):
    with host_common.native_fixture_root() as world:
        rust_preview.run(firmware, world, preview_driver.SKIP_QUICK_START)
        frames, _ = taps_only(firmware, world, (*APPS, (200, 326), (112, 127), INERT))
        _, _, prompt, edit, back = frames
        assert edit != prompt, "Pocket pause's Edit row did not open Your pauses"
        assert back == prompt, "Back from Your pauses did not return to the pause"


def pause_edit_when_off(firmware):
    # Every pause saved off: the prompt's note asks for Edit, and its row reopens Your pauses.
    with host_common.native_fixture_root() as world:
        rust_preview.run(firmware, world, preview_driver.SKIP_QUICK_START)
        # Apps, Edit, the three pauses' rows to Off, then Save pauses.
        saved, _ = taps_only(firmware, world, (*APPS, (200, 326), (200, 230), (200, 287), (200, 343), (200, 399), INERT))
        off = saved[-1]
        bottom = row_label_bottom((world / "frame.pbm").read_bytes(), "pauses-off Edit")
        # A cold boot keeps the saved choice.
        frames, _ = taps_only(firmware, world, (*APPS, (200, bottom - 12), INERT))
        _, _, prompt, edit = frames
        assert prompt == off, "the saved pauses-off prompt did not return after a cold boot"
        assert edit != prompt, "the pauses-off Edit row did not open Your pauses"


def add_books_start(firmware):
    with host_common.native_fixture_root() as world:
        rust_preview.run(firmware, world, preview_driver.SKIP_QUICK_START)
        preview_driver.write_conf(world, {"add-books.battery": 73})
        taps = ((112, 658), (120, 250), (200, 680))
        (world / "touch.txt").write_text("".join(f"{x} {y} {ms}\n" for x, y, ms in (panel_tap(*tap) for tap in taps)))
        reason, remaining = rust_preview.boot(firmware, world, [10, 11, 12], "power-on")
        opened = (world / "add-books-radio.txt").read_text() if (world / "add-books-radio.txt").exists() else ""
        assert reason == "freeze" and not remaining and opened == "open\n", "Add books Start row did not start"


def no_card_open(firmware):
    with host_common.native_fixture_root() as world:
        rust_preview.run(firmware, world, preview_driver.SKIP_QUICK_START)
        preview_driver.write_conf(world, {"card.absent": 1})
        (home, missing, back), _ = taps_only(firmware, world, ((112, 658), (45, 100), INERT))
        assert home == back and home != missing, "no-card Back did not return Home"
        taps_only(firmware, world, ((112, 658), (200, 610)))
        assert screen(world) == "4", "no-card Open row did not open the sample"


CONFIRM_ROWS = (
    ("Add books Start", add_books_start, "Start row did not start"),
    ("no-card Open", no_card_open, "Open row did not open"),
    ("summary Next", setup_summary, "summary did not move on"),
    ("Update Install", update_confirm_install, "Install row did not install"),
    ("card app Install", card_app_install, "Install row did not install"),
    ("card app Open", card_app_open, "Open row did not open"),
    ("long card app offer", card_app_long_offer, "Install row"),
    ("card app Select", card_app_select, "Select row"),
    ("Pocket pause Edit", pause_edit, "Edit row did not open"),
    ("Pocket pause Edit with every pause off", pause_edit_when_off, "Edit row"),
)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--negative-controls", action="store_true")
    args = parser.parse_args()
    firmware = rust_preview.build(a4=True)
    for _, check, _ in CONFIRM_ROWS:
        check(firmware)
    standalone_action_button_visual(firmware)
    print("PASS A4 page Confirm rows:", ", ".join(name for name, _, _ in CONFIRM_ROWS))
    if args.negative_controls:
        summary_control = rust_preview.control([
            ("app_runtime/run_loop.rs", "ui.visit.setup_phase() == Phase::Saving { continue; }",
             "!matches!(ui.visit.setup_phase(), Phase::Idle | Phase::Books | Phase::Consent) { continue; }")
        ], a4=True)
        try:
            setup_summary(summary_control)
        except AssertionError as error:
            assert "summary did not move on" in str(error), error
        else:
            raise AssertionError("summary touch negative control survived")
        print("PASS A4 negative control: summary touch")
        # The summary moves on without saving: only the cold boot can tell.
        unsaved_control = rust_preview.control([
            ("computer_setup.rs", "if home.commit_quick_start(record) == Commit::Saved {",
             "if !finished || home.commit_quick_start(record) == Commit::Saved {")
        ], a4=True)
        try:
            setup_summary(unsaved_control)
        except AssertionError as error:
            assert "did not resume at Books" in str(error), error
        else:
            raise AssertionError("summary save negative control survived")
        print("PASS A4 negative control: summary save")
        with rust_preview.dependency_control_batch(a4=True) as build:
            # The prompt draws Edit in two places; this removes only the pauses-off one.
            pauses_off = build([], dependencies=[
                ("tiny-app/src/pause.rs", "page.confirm_row(EDIT, || BODY_TOP + 70", "let _ = (EDIT, || BODY_TOP + 70")])
            try:
                pause_edit_when_off(pauses_off)
            except AssertionError as error:
                assert "Edit row" in str(error), error
            else:
                raise AssertionError("pauses-off Edit negative control survived")
            print("PASS A4 negative control: pauses-off Edit")
            # Without the shared row, each page's Confirm is out of reach again.
            no_rows = build([], dependencies=[
                ("system-ui/src/lib.rs", "self.action_row(label, Action::Activate, top);",
                 "let _ = (top, label);")])
            for name, check, expected in CONFIRM_ROWS:
                try:
                    check(no_rows)
                except AssertionError as error:
                    assert expected in str(error), (name, error)
                else:
                    raise AssertionError(f"{name} row negative control survived")
                print(f"PASS A4 negative control: {name} row")
            # An offer whose last paragraph does not fit would hand the
            # canvas's -1 "did not fit" on as its bottom, and put the row over the header.
            overflow = build([], dependencies=[
                ("tiny-app/src/install.rs", "(below >= 0).then_some(below)", "Some(below)")])
            try:
                card_app_long_offer(overflow)
            except AssertionError as error:
                assert "1.2.1" in str(error), error
            else:
                raise AssertionError("offer overflow negative control survived")
            print("PASS A4 negative control: offer overflow")
            # Without the reserved space, long card text leaves the row no place on the card.
            no_room = build([], dependencies=[
                ("system-ui/src/lib.rs", "if layout::SHELL.touch_actions { TOUCH_BUTTON_HEIGHT + 16 + 4 } else { 0 }", "0")])
            try:
                card_app_long_offer(no_room)
            except AssertionError as error:
                assert "Install row" in str(error), error
            else:
                raise AssertionError("Confirm row space negative control survived")
            print("PASS A4 negative control: Confirm row space")


if __name__ == "__main__":
    main()
