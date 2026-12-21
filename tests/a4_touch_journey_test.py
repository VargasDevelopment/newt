#!/usr/bin/env python3
"""Drive the A4 app through raw GSLX680 registers and its real input task."""
from pathlib import Path
import argparse
import re
import shutil
import sys

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
import host_common
import preview_driver
import rust_preview


# Centres of the visible Settings rows on a reader with a frontlight.
SETTINGS_Y = dict(zip(("TimeZone", "TimeFormat", "SleepScreen", "Diagnostics", "Apps",
                       "Update", "Wifi", "About", "QuickStart", "Frontlight"), range(177, 687, 51), strict=True))


def panel_tap(x, y):
    # Invert the board fit, then the GSL raster. Some pixels fall between
    # controller steps. Choose the nearest reachable coordinate.
    screen_x = max(0, 523 - round((551 - x) * 525 / 551))
    screen_y = min(767, y + 12)
    return 920 - (screen_y * 920 + 766) // 767, (screen_x * 680 + 550) // 551, 16


def reading_journey(firmware):
    with host_common.native_fixture_root() as world:
        books = world / "card/Newt/Books"
        books.mkdir(parents=True)
        shutil.copyfile(preview_driver.SAMPLE, books / "Lantern.epub")
        taps = (
            panel_tap(112, 660),    # Home: Books
            panel_tap(390, 250),    # Books: first cover (after Add books)
            panel_tap(440, 400),    # Reading: Next
            panel_tap(100, 400),    # Reading: Previous
            panel_tap(280, 400),    # Reading: menu
            panel_tap(250, 403),    # Menu: Reading settings
            (0x03a0, 0x0020, 16),   # Short Home press leaves the whole stack
        )
        (world / "touch.txt").write_text("".join(f"{x} {y} {ms}\n" for x, y, ms in taps))
        setup = preview_driver.SKIP_QUICK_START
        frames, serial = rust_preview.run(firmware, world, [*setup, *range(10, 10 + len(taps))])
        snapshots = [(world / f"before-touch-{i}.bin").read_bytes()
                     for i in range(len(setup) + 1, len(setup) + len(taps) + 1)]
        home, shelf, first, second, previous, menu, settings = snapshots
        assert "LIBRARY result=ok books=1" in serial
        assert re.findall(r"Reader page: spine=0 page=(\d+)", serial)[:3] == ["0", "1", "0"]
        assert len({home, shelf, first, second, menu, settings}) == 6
        assert previous == first, "Previous did not restore the first page"
        receipt = (world / "receipt.txt").read_text()
        assert re.search(r"^STATUS screen=0 ", receipt, re.MULTILINE), receipt
        assert re.search(r"^DIAG .*reader_open=0 ", receipt, re.MULTILINE), receipt
        assert len(frames[-1]) == 552 * 768 // 8
        assert (world / "frame.pbm").read_bytes().startswith(b"P4\n552 768\n")
    print("PASS A4 raw touch through Home, Books, EPUB pages, menu, Reading settings and Home")


def frame_after(firmware, actions, taps=(), *, degraded=False, books=0, installed_app=False, update=None):
    with host_common.native_fixture_root() as world:
        # Skip Quick Start in a separate boot so its physical fixture never
        # determines the modality of the screen under test.
        rust_preview.run(firmware, world, preview_driver.SKIP_QUICK_START)
        shelf = world / "card/Newt/Books"
        shelf.mkdir(parents=True, exist_ok=True)
        for index in range(books):
            shutil.copyfile(preview_driver.SAMPLE, shelf / f"Book {index + 1}.epub")
        if installed_app:
            preview_driver.app_world(firmware, world, "installed")
        if update:
            preview_driver.update_fixtures.write(world, update=update, other_firmware="missing",
                a4=True, run=lambda keys: rust_preview.run(firmware, world, keys))
        preview_driver.write_conf(world, {"work.trace": 1, "a4.touch.degraded": int(degraded)})
        (world / "touch.txt").write_text("".join(
            f"{raw_x} {raw_y} {ms}\n" for raw_x, raw_y, ms in (panel_tap(x, y) for x, y in taps)
        ))
        # The trailing inert contact causes the fake to log refreshes from the
        # last real input before the receipt is read.
        _, serial = rust_preview.run(firmware, world, [*actions, 9 + len(taps)] if taps else actions)
        refreshes = {int(step): int(count) for step, count in re.findall(
            r"Preview work: step=(\d+) .* refreshes=(\d+)", serial)}
        return (world / "frame.pbm").read_bytes(), refreshes


def ink(frame, left, top, right, bottom):
    header = b"P4\n552 768\n"
    assert frame.startswith(header)
    body = frame[len(header):]
    return sum(bool(body[y * 69 + x // 8] & (0x80 >> (x % 8)))
               for y in range(top, bottom) for x in range(left, right))


def home_focus(firmware):
    healthy, _ = frame_after(firmware, [])
    degraded, _ = frame_after(firmware, [], degraded=True)
    region = (99, 576, 123, 584)
    assert ink(healthy, *region) == 0, "healthy Home shows a Books focus bar"
    assert ink(degraded, *region) > 0, "degraded Home is missing the Books focus bar"


def settings_modality(firmware):
    # At row zero, Up is clamped. It should show focus once.
    taps = ((440, 658), (87, SETTINGS_Y["About"]), (87, 276), (87, 276), (4, 430))
    touch, _ = frame_after(firmware, [10], taps)
    buttons, counted = frame_after(firmware, [10, 4, 4], taps)
    # Button focus fills the first row black; its left edge is clear of the label.
    assert ink(touch, 38, 160, 45, 190) == 0, "touch Settings shows a row cursor"
    assert ink(buttons, 38, 160, 45, 190) > 0, "physical navigation did not restore the Settings cursor"
    assert counted[2] == 1 and counted[3] == 0, counted
    # About counts Version taps without changing the page, isolating the focus repaint.
    about, _ = frame_after(firmware, [10, 11], taps)
    resumed, counted_return = frame_after(firmware, [10, 11, 4, 12, 13], taps)
    assert resumed == about, "touch return left focus chrome in About"
    assert counted_return[4] == 1 and counted_return[5] == 0, f"touch transition repaint counts: {counted_return}"


def books_modality(firmware):
    taps = ((112, 658), (90, 127), (112, 658), (4, 430))
    initial, _ = frame_after(firmware, [10], taps, books=2)
    buttons, _ = frame_after(firmware, [10, 5], taps, books=2)
    returned, _ = frame_after(firmware, [10, 5, 11, 12], taps, books=2)
    assert initial != buttons, "physical navigation did not restore Books focus"
    assert returned == initial, "Books retained focus chrome on return to touch"


def reader_page_turn(firmware):
    taps = ((112, 658), (390, 250), (440, 400), (280, 400), (4, 20))
    touched, _ = frame_after(firmware, [10, 11, 12, 13], taps, books=1)
    physical, counted = frame_after(firmware, [10, 11, 5, 13], taps, books=1)
    assert counted[3] == 1, f"physical page turn refreshed {counted[3]} times"
    assert physical == touched, "a side-button page turn changed the reading menu"


def update_back_tap(firmware):
    taps = ((440, 658), (120, SETTINGS_Y["Update"]), (100, 125), (4, 430))
    touch, _ = frame_after(firmware, [10, 11], taps, update="same")
    # Show button focus, open the confirm screen, then tap Back on that page.
    returned, _ = frame_after(firmware, [10, 11, 4, 1, 12], taps, update="same")
    assert returned == touch, "Back from Update confirmation restored stale focus"


def saved_state(firmware):
    zone, _ = frame_after(firmware, [10, 11], ((440, 658), (160, 182), (300, 165)))
    assert ink(zone, 351, 218, 423, 245) > 0, "saved zone has no current badge"


def modal_boundary(firmware):
    # Right of the time zone modal, over Settings' Update row: the tap only
    # dismisses the modal and never reaches the page under it. The row's rect is
    # smaller than the modal's outside one there, so a leaked row would win.
    settings, _ = frame_after(firmware, [10], ((440, 658), (500, 120)))
    dismissed, _ = frame_after(firmware, [10, 11, 12], ((440, 658), (160, 182), (505, SETTINGS_Y["Update"]), (500, 120)))
    assert dismissed == settings, "a tap beside the modal reached the Settings page under it"


# Home's Settings tile, then Settings' fifth row, Apps.
APPS = ((440, 658), (87, SETTINGS_Y["Apps"]))


def pause_layout(firmware):
    pauses, _ = frame_after(firmware, [10, 11, 1], (*APPS, (4, 430)))
    # The title band and the Back target end at y 152; the subtitle's one line sits under them.
    assert ink(pauses, 36, 132, 516, 152) == 0, "pause subtitle collides with the header"
    assert ink(pauses, 36, 150, 516, 176) > 0, "pause subtitle is missing under the title"


def card_app_layout(firmware):
    app, _ = frame_after(firmware, [10, 11], (*APPS, (4, 430)), installed_app=True)
    settings, _ = frame_after(firmware, [10], ((440, 658), (4, 430)))
    back = (74, 108, 154, 146)
    assert ink(app, *back) == ink(settings, *back), "card app title collides with Back"
    assert ink(app, 74, 170, 350, 200) > 0, "card app missing body title"


def native_ink(panel, left, top, right, bottom):
    # panel.bin / before-touch-*.bin are native 768x552 (0=black); portrait (x, y) -> native (y, 551 - x).
    assert len(panel) == 552 * 768 // 8
    return sum(not (panel[(551 - x) * 96 + y // 8] & (0x80 >> (y % 8)))
               for y in range(top, bottom) for x in range(left, right))


def a4_header_and_quick_start(firmware):
    settings, _ = frame_after(firmware, [10], ((440, 658), (4, 430)))
    # No X3 frost stipple strip at the top of A4 monochrome system headers (y 24..36).
    assert ink(settings, 24, 24, 528, 36) == 0, "A4 header still draws top frost stipple"
    # Canonical wordmark remains crisp in y 36..64, x 40..134.
    assert ink(settings, 40, 36, 134, 64) > 0, "A4 header is missing canonical wordmark"
    # Walk the entire Quick Start journey via pure touch (no physical keys).
    with host_common.native_fixture_root() as world:
        taps = (
            panel_tap(200, 619),   # Welcome: Start
            panel_tap(200, 282),   # Reading: Portrait card
            panel_tap(200, 258),   # Time zone: open list overlay
            panel_tap(200, 232),   # Time zone list: pick UTC (advances to Wi-Fi)
            panel_tap(200, 344),   # Wi-Fi: Skip
            panel_tap(200, 406),   # Books: Next
            panel_tap(200, 526),   # Done: Go to Home
        )
        (world / "touch.txt").write_text("".join(f"{x} {y} {ms}\n" for x, y, ms in taps))
        rust_preview.run(firmware, world, list(range(10, 10 + len(taps))))
        shots = [(world / f"before-touch-{i}.bin").read_bytes() for i in range(1, len(taps) + 1)]
        welcome, reading, timezone, zone_list, wifi, books, done = shots
        assert len({welcome, reading, timezone, zone_list, wifi, books, done}) == 7, \
            "Quick start touch journey did not visit every distinct step"
        for name, frame in (("welcome", welcome), ("reading", reading), ("timezone", timezone),
                            ("zone_list", zone_list), ("wifi", wifi), ("books", books), ("done", done)):
            assert native_ink(frame, 24, 24, 528, 36) == 0, f"Quick start {name} drew top frost stipple"
            assert native_ink(frame, 40, 36, 134, 64) > 0, f"Quick start {name} is missing canonical wordmark"
            if name != "zone_list":
                # Zero legacy peeking card borders in the outer left/right gutters.
                assert native_ink(frame, 0, 152, 36, 760) == 0 and native_ink(frame, 516, 152, 552, 760) == 0, \
                    f"Quick start {name} drew legacy peeking card chrome in outer gutters"
        # Every titled step renders Back and its title clear of Back; numbered steps render their
        # counter below the title band with a blank vertical separation band.
        for name, frame in (("reading", reading), ("timezone", timezone),
                            ("wifi", wifi), ("books", books), ("done", done)):
            assert native_ink(frame, 24, 88, 128, 152) > 0, f"Quick start {name} missing Back"
            assert native_ink(frame, 136, 93, 516, 133) > 0, f"Quick start {name} missing rendered title"
        for name, frame in (("reading", reading), ("timezone", timezone), ("wifi", wifi), ("books", books)):
            assert native_ink(frame, 136, 135, 516, 152) == 0, \
                f"Quick start {name} title collided vertically with counter band"
            assert native_ink(frame, 36, 152, 160, 174) > 0, \
                f"Quick start {name} missing step counter below title band"
        # In pure touch modality, Reading's Portrait card has a 1px border (no 4px button focus border).
        assert native_ink(reading, 37, 226, 39, 338) == 0, "Quick start Reading showed button focus border in touch mode"
        # Done renders every line of the A4 reading-controls guidance and frontlight hint cleanly above Go to Home.
        for label, y0 in (
            ("turn line 0", 270), ("turn line 1", 300),
            ("menu line 0", 344), ("menu line 1", 374), ("menu line 2", 404),
            ("frontlight hint", 448),
        ):
            assert native_ink(done, 36, y0, 516, y0 + 26) > 0, f"Quick start Done missing A4 {label}"
        assert native_ink(done, 36, 498, 516, 554) > 0, "Quick start Done missing Go to Home button"
        assert native_ink(done, 36, 556, 516, 736) == 0, "Quick start Done drew unexpected ink below Go to Home"
        receipt = (world / "receipt.txt").read_text()
        assert re.search(r"^STATUS screen=0 ", receipt, re.MULTILINE), receipt


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--negative-controls", action="store_true")
    args = parser.parse_args()
    firmware = rust_preview.build(a4=True)
    reading_journey(firmware)
    home_focus(firmware)
    settings_modality(firmware)
    books_modality(firmware)
    reader_page_turn(firmware)
    update_back_tap(firmware)
    modal_boundary(firmware)
    saved_state(firmware)
    pause_layout(firmware)
    card_app_layout(firmware)
    a4_header_and_quick_start(firmware)
    print("PASS A4 modality, one repaint per change, and preserved state")
    if args.negative_controls:
        controls = [
            ("healthy focus", home_focus, "healthy Home", [
                ("salamander/device/input_caps.rs", "Some(InteractionModality::TouchDirect) => false,",
                 "Some(InteractionModality::TouchDirect) => true,")]),
            ("degraded focus", home_focus, "degraded Home", [
                ("salamander/input/touch_dispatch.rs", "RuntimeModality::from_touch_ready(ready);",
                 "RuntimeModality::from_touch_ready(true);")]),
            ("touch return", settings_modality, "focus chrome", [
                ("salamander/input/touch_dispatch.rs", "let next = RuntimeModality::new(source);",
                 "if self.current.shows_navigation_focus() && source == InteractionModality::TouchDirect { return false; } let next = RuntimeModality::new(source);")]),
            ("saved state", saved_state, "saved zone", [
                ("system-ui/src/lib.rs", 'Some(b"/ current"), 17, true, 95, true',
                 'Some(b""), 17, true, 95, true')]),
            ("modal boundary", modal_boundary, "page under it", [
                ("device-ui/src/screens.rs", "settings(Some(back), bar, state, zone, info, &mut ());",
                 "settings(Some(back), bar, state, zone, info, targets);"),
                ("device-ui/src/screens.rs", "settings(frame.as_deref_mut(), bar, state, zone, info, &mut ());",
                 "settings(frame.as_deref_mut(), bar, state, zone, info, targets);")]),
            ("pause layout", pause_layout, "pause subtitle", [
                ("tiny-app/src/pause.rs", "LEFT, SUBTITLE_TOP, subtitle, 24, WIDTH, settings_top - 6",
                 "LEFT, SUBTITLE_TOP - 24, subtitle, 24, WIDTH, 190")]),
            ("card app layout", card_app_layout, "card app title", [
                ("tiny-app/src/lib.rs", "let mut top = CARD_APP_TOP;", "let mut top = TOP;")]),
        ]
        update_control = rust_preview.control([
            ("update_mode.rs", "(source == InteractionModality::TouchDirect || navigable) && ui.observe(source, action)",
             "navigable && ui.observe(source, action)")
        ], a4=True)
        try:
            update_back_tap(update_control)
        except AssertionError as error:
            assert "restored stale focus" in str(error), error
        else:
            raise AssertionError("Update confirmation negative control survived")
        print("PASS A4 negative control: Update confirmation Back")
        with rust_preview.dependency_control_batch(a4=True) as build:
            for name, check, expected, edits in controls:
                control = build([], dependencies=edits)
                try:
                    check(control)
                except AssertionError as error:
                    assert expected in str(error), (name, error)
                else:
                    raise AssertionError(f"{name} negative control survived")
                print(f"PASS A4 negative control: {name}")


if __name__ == "__main__":
    main()
