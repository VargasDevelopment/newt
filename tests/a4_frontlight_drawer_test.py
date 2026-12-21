#!/usr/bin/env python3
"""Virtual A4 frontlight journeys through the production input, drawer and NVS."""
import argparse
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
import host_common
import preview_driver
import rust_preview
from a4_frontlight_dead_tap_support import run_suite as run_dead_tap_suite
from a4_frontlight_restore_test import WARM_80, light, nwtl
from a4_touch_journey_test import SETTINGS_Y, panel_tap
from gate_tier import negative_controls
from preview_reader_wake_picture_test import drop_pages
from preview_reader_wake_support import PICTURE, SHOWN

GRABBER = panel_tap(276, 11)
TOGGLE = panel_tap(192, 58)
CROSS = panel_tap(492, 56)
HOME_HOLD = (0x03a0, 0x1020, 712)
SETTINGS = panel_tap(449, 660)
# Frontlight ends at y 662. Without a light, Quick start ends at y 656.
FRONTLIGHT_ROW = panel_tap(246, 659)
RETRY = panel_tap(442, 257)
NEXT, POWER = 5, 6
LIFT = (65535, 0, 0)
CANCEL = (65534, 0, 0)
DRAG = (LIFT, (*panel_tap(221, 120)[:2], 0), (*panel_tap(353, 120)[:2], 0))
SWIPE_DOWN = (LIFT, (*panel_tap(72, 8)[:2], 0), (*panel_tap(72, 99)[:2], 0), LIFT)
SWIPE_UP = (LIFT, (*panel_tap(279, 225)[:2], 0), (*panel_tap(279, 128)[:2], 0), LIFT)
OPEN_BOOK = (panel_tap(110, 660), panel_tap(390, 250))
DEFAULT_ON = (1, 60, 40)


def start(firmware, world, *, on=None, orientation=None):
    books = world / "card/Newt/Books"
    books.mkdir(parents=True)
    shutil.copyfile(preview_driver.SAMPLE, books / "Lantern.epub")
    preview_driver.write_conf(world, {"a4.frontlight": "present"})
    setup = preview_driver.QUICK_START[orientation] if orientation else preview_driver.SKIP_QUICK_START
    rust_preview.run(firmware, world, setup)
    if on:
        folder = world / "nvs/newt_light"
        folder.mkdir(parents=True)
        (folder / "slot0").write_bytes(nwtl(*on))


def play(firmware, world, *actions, present=True, keep=None, **faults):
    preview_driver.fresh(world)
    (world / "frontlight.log").unlink(missing_ok=True)
    (world / "fixture.conf").unlink(missing_ok=True)
    preview_driver.write_conf(world, {
        "a4.frontlight": "present" if present else "absent", "work.trace": 1, **faults,
    })
    touch, keys = [], []
    for action in actions:
        if isinstance(action, tuple):
            keys.append(10 + len(touch))
            touch.append(action)
        else:
            keys.append(action)
    (world / "touch.txt").write_text("".join(f"{x} {y} {ms}\n" for x, y, ms in touch))
    _, serial = rust_preview.run(firmware, world, keys)
    pbm = (world / "frame.pbm").read_bytes()
    if keep:
        keep.write_bytes(pbm)
    return pbm, serial


def pixel(pbm, x, y):
    _, size, pixels = pbm.split(b"\n", 2)
    width, height = map(int, size.split())
    assert 0 <= x < width and 0 <= y < height
    return bool(pixels[y * (width // 8) + x // 8] & (0x80 >> x % 8))


def settings_labels(pbm):
    # Row labels in Settings' text column; rules are 1 px and fall below the 5 px floor.
    inked = [any(pixel(pbm, x, y) for x in range(47, 200)) for y in range(152, 736)]
    return sum(len(band) > 5 for band in "".join("1" if row else "0" for row in inked).split("0"))


def open_drawer(pbm, bottom=236):
    width = int(pbm.split(b"\n", 2)[1].split()[0])
    inset = 40 if width == 768 else 24
    return all(pixel(pbm, x, y) for x in (inset, width - inset - 1) for y in range(30, bottom - 4)) \
        and pixel(pbm, inset + 26, bottom - 2)


def saved(world):
    records = [path.read_bytes() for path in (world / "nvs/newt_light").glob("slot[01]")]
    record = max(records, key=lambda data: struct.unpack_from("<I", data, 8)[0])
    sequence, value = struct.unpack_from("<II", record, 8)
    choice = (value & 1, (value >> 8) & 255, value >> 16)
    assert nwtl(*choice, sequence=sequence) == record
    return choice, sequence


def frames(log):
    return {int(step): int(count) for step, count in
            re.findall(r"Preview work: step=(\d+).*refreshes=(\d+)", log)}


def opening(firmware, world):
    start(firmware, world)
    tapped, _ = play(firmware, world, GRABBER)
    assert open_drawer(tapped), "grabber tap did not open the drawer"
    swiped, _ = play(firmware, world, *SWIPE_DOWN)
    assert swiped == tapped, "top-edge swipe did not open the same drawer"
    from_screen = (LIFT, (*panel_tap(276, 100)[:2], 0), (*GRABBER[:2], 0), LIFT)
    pacing = {"script.next-press-ms": 18, "script.next-press-after": 2}
    assert not open_drawer(play(firmware, world, *from_screen, **pacing)[0]), \
        "a screen contact became a grabber tap"
    assert not open_drawer(play(firmware, world, GRABBER, CROSS)[0]), "cross left the drawer open"
    assert not open_drawer(play(firmware, world, GRABBER, *SWIPE_UP)[0]), "upward swipe left the drawer open"
    home_key = (0x03a0, 0x1020, 16)
    assert not open_drawer(play(firmware, world, GRABBER, home_key)[0]), "Home left the drawer open"


def drag(firmware, world):
    start(firmware, world, on=(1, 60, 70))
    play(firmware, world)
    old_light, _ = light(world)
    _, log = play(firmware, world, *OPEN_BOOK, GRABBER, *DRAG)
    assert all(frames(log)[step] == 0 for step in (4, 5, 6)), "drag refreshed E Ink"
    assert (world / "panel.bin").read_bytes() == (world / "before-touch-4.bin").read_bytes()
    assert light(world)[0] == WARM_80, "drag did not drive the LEDs before lift"
    assert saved(world) == ((1, 60, 70), 1), "drag saved before lift"

    play(firmware, world, *OPEN_BOOK, GRABBER, *DRAG, CANCEL)
    assert light(world)[0] == old_light, "cancel did not restore the confirmed output"
    assert (world / "panel.bin").read_bytes() == (world / "before-touch-4.bin").read_bytes()
    assert saved(world) == ((1, 60, 70), 1), "cancel saved a draft"

    _, log = play(firmware, world, *OPEN_BOOK, GRABBER, *DRAG, LIFT)
    assert frames(log)[7] == 1, "release did not paint once"
    assert (world / "panel.bin").read_bytes() != (world / "before-touch-4.bin").read_bytes(), "release did not publish the new level"
    assert saved(world) == ((1, 80, 70), 2), "release did not commit exactly once"
    (world / "retained.bin").unlink(missing_ok=True)
    play(firmware, world)
    assert light(world)[0] == WARM_80, "cold boot did not restore the released choice"


def toggle(firmware, world):
    start(firmware, world, on=(1, 80, 70))
    off, _ = play(firmware, world, GRABBER, TOGGLE)
    assert open_drawer(off) and not open_drawer(off, 320), "Off changed the sheet height"
    assert saved(world) == ((0, 80, 70), 2) and light(world)[0] is None, "Off did not save and go dark"
    (world / "retained.bin").unlink(missing_ok=True)
    play(firmware, world, GRABBER, panel_tap(187, 121), panel_tap(240, 182))
    assert saved(world) == ((0, 80, 70), 2) and light(world)[0] is None, "Off sliders changed the cold-booted light"
    play(firmware, world, GRABBER, TOGGLE)
    assert saved(world) == ((1, 80, 70), 3) and light(world)[0] == WARM_80, "On lost the last level or warmth"


def retry(firmware, world, output=None):
    start(firmware, world, on=(1, 80, 70))
    fault = {"store.refuse": "nvs-set:newt_light$", "store.refuse.once": 1}
    failed, _ = play(firmware, world, GRABBER, TOGGLE, **fault,
                     keep=output / "unconfirmed.pbm" if output else None)
    assert open_drawer(failed, 320) and pixel(failed, 384, 240), "unconfirmed save did not offer Try again"
    assert light(world)[0] == WARM_80, "unconfirmed save changed the confirmed LED output"
    assert saved(world) == ((1, 80, 70), 1), "a refused write changed the durable choice"
    recovered, _ = play(firmware, world, GRABBER, TOGGLE, RETRY, **fault)
    assert open_drawer(recovered) and not open_drawer(recovered, 320), "Try again did not clear the banner"
    assert saved(world)[0] == (0, 80, 70) and light(world)[0] is None, "Try again did not persist Off"


def dismiss(firmware, world, action=NEXT):
    start(firmware, world, on=DEFAULT_ON)
    _, serial = play(firmware, world, *OPEN_BOOK, GRABBER, action)
    assert (world / "panel.bin").read_bytes() == (world / "before-touch-3.bin").read_bytes(), \
        "dismissal did not restore the same reading page"
    assert set(re.findall(r"Reader page: spine=\d+ page=(\d+)", serial)) == {"0"}, "dismissal turned the page"


def settings(firmware, world, *, present):
    start(firmware, world)
    before, _ = play(firmware, world, SETTINGS, present=present)
    after, _ = play(firmware, world, SETTINGS, FRONTLIGHT_ROW, present=present)
    if present:
        assert settings_labels(before) == 10, "unexpected Settings rows with a light"
        assert open_drawer(after), "Settings Frontlight row did not open the drawer"
    else:
        assert settings_labels(before) == 9, "an absent light exposed a Settings target"
        assert before == after and not open_drawer(after), "an absent light exposed a Settings target"
        assert light(world) == (None, 0), "an absent light received a driver write"


def absent(firmware, world):
    start(firmware, world)
    before, _ = play(firmware, world, present=False)
    after, _ = play(firmware, world, GRABBER, *SWIPE_DOWN, present=False)
    assert before == after and not open_drawer(after), "an absent light exposed the grabber"
    assert all(not pixel(after, x, 11) for x in range(260, 292)), "an absent light drew the grabber"


def sleep(firmware, world):
    start(firmware, world, on=DEFAULT_ON)
    screen, _ = play(firmware, world, *OPEN_BOOK, GRABBER, POWER, rust_preview.WAKE)
    assert not open_drawer(screen), "the drawer survived Sleep and wake"
    assert saved(world) == (DEFAULT_ON, 1) and light(world)[0] is not None, "wake lost the confirmed On choice"
    reopened, _ = play(firmware, world, GRABBER, POWER, rust_preview.WAKE, GRABBER)
    assert open_drawer(reopened), "wake lost the frontlight controls"


def home_refresh(firmware, world):
    start(firmware, world)
    warmth = (LIFT, (*panel_tap(221, 184)[:2], 0), (*panel_tap(258, 184)[:2], 0), LIFT)
    trace = {"gray.direct": 1, "card.trace": "panel", "card.trace.panel": 1}
    _, log = play(firmware, world, GRABBER, TOGGLE, *DRAG, LIFT, *warmth, CROSS, **trace)
    counts = frames(log)
    assert [counts[i] for i in range(1, 12)] == [1, 1, 0, 0, 0, 1, 0, 0, 0, 1, 1], counts
    assert saved(world) == ((1, 80, 50), 3)
    assert (world / "panel.bin").read_bytes() == (world / "before-touch-1.bin").read_bytes(), \
        "closing the drawer did not restore Home"
    panel = world / "card-trace.txt"

    def modes():
        return [op for line in panel.read_text().splitlines()
                if (op := line.split()[0]).startswith(("binary-", "gray-"))]

    home = ["gray-base", "gray-copy-lsb", "gray-copy-msb", "gray-display"]
    assert modes() == home + ["binary-fast"] * 4 + home, "Home drawer must use one fast refresh per paint"
    # A failed save, retry and repeated taps cross the normal nine-paint cleanup limit.
    panel.unlink()
    play(firmware, world, GRABBER, TOGGLE, RETRY, *([TOGGLE] * 8), CROSS,
         **trace, **{"store.refuse": "nvs-set:newt_light$", "store.refuse.once": 1})
    assert modes() == home + ["binary-fast"] * 11 + home, "Home drawer cleared during retry or repeated taps"


def gray_home(firmware, world):
    start(firmware, world, on=DEFAULT_ON)
    # Capture both actual firmware planes before the fake refuses the display
    # and the production owner recovers through its ordinary binary path.
    faults = {"gray.direct.fail": "display", "a4.gray.capture": 1}
    play(firmware, world, **faults)
    binary = (world / "panel.bin").read_bytes()
    for name in ("gray-lsb.bin", "gray-msb.bin"):
        gray = (world / name).read_bytes()
        for column in range(252, 300):
            row = (551 - column) * (768 // 8)
            for line in range(4, 20):
                index, mask = row + line // 8, 0x80 >> line % 8
                assert not ((binary[index] ^ gray[index]) & mask), "gray Home inverted the frontlight"


def one_pass_gray_home(firmware, world):
    """Without a drawer Home paints both gray planes in one pass. The planes it
    uploads must equal the per-plane paints a present drawer keeps, outside the
    grabber pill only the drawer draws."""
    start(firmware, world, on=DEFAULT_ON)
    faults = {"gray.direct.fail": "display", "a4.gray.capture": 1, "card.trace": "panel", "card.trace.panel": 1}
    names = ("gray-lsb.bin", "gray-msb.bin")
    planes = {}
    for present in (True, False):
        # Each run must upload its own planes, once each and Lsb first.
        for name in (*names, "card-trace.txt"):
            (world / name).unlink(missing_ok=True)
        play(firmware, world, present=present, **faults)
        copies = [op for line in (world / "card-trace.txt").read_text().splitlines()
                  if (op := line.split()[0]).startswith("gray-copy-")]
        assert copies == ["gray-copy-lsb", "gray-copy-msb"], ("one-pass gray Home planes differ", copies)
        planes[present] = [bytearray((world / name).read_bytes()) for name in names]
        for plane in planes[present]:
            for x in range(260, 292):
                row = (551 - x) * (768 // 8)
                for y in range(10, 13):
                    plane[row + y // 8] &= ~(0x80 >> y % 8)
    assert planes[True] == planes[False], "one-pass gray Home planes differ from per-plane paints"


def resume_picture(firmware, world):
    start(firmware, world, on=DEFAULT_ON)
    play(firmware, world, *OPEN_BOOK, NEXT, HOME_HOLD)
    assert (world / PICTURE).is_file(), "leaving Reading did not save a resume picture"
    drop_pages(world)
    _, log = play(firmware, world, panel_tap(276, 485), HOME_HOLD)
    assert SHOWN in log, "the cached picture was not displayed"
    assert "Reader picture miss" not in log and frames(log)[1] == 1, "the resume picture caused a second refresh"
    assert "Reader picture save: result=1" in log, "leaving Reading rewrote the matching picture"


def landscape(firmware, output):
    for orientation in ("landscape-ccw", "landscape-cw"):
        def tap(x, y):
            return panel_tap(551 - y, x) if orientation == "landscape-ccw" else panel_tap(y, 767 - x)

        with host_common.native_fixture_root() as world:
            start(firmware, world, on=DEFAULT_ON, orientation=orientation)
            opened = (*OPEN_BOOK, NEXT, NEXT, tap(384, 11))
            frame, _ = play(firmware, world, *opened)
            assert frame.startswith(b"P4\n768 552\n") and open_drawer(frame), orientation
            if output:
                (output / f"reading-{orientation}.pbm").write_bytes(frame)
            # Each packed row must have 40 white pixels at both ends.
            pixels = frame.split(b"\n", 2)[2]
            for y in range(24, 236):
                row = pixels[y * 96:(y + 1) * 96]
                assert not any(row[:5] + row[-5:]), orientation
            # Both rail ends, the switch, Try again and the cross use the same rotated fit.
            actions = (*opened, tap(224, 56), tap(644, 258), tap(224, 56),
                       tap(616, 120), tap(116, 184), tap(692, 56))
            play(firmware, world, *actions, **{"store.refuse": "nvs-set:newt_light$", "store.refuse.once": 1})
            assert saved(world) == ((1, 100, 0), 5), orientation
            assert (world / "panel.bin").read_bytes() == (world / "before-touch-5.bin").read_bytes(), orientation


def render(firmware, output):
    output.mkdir(parents=True, exist_ok=True)
    with host_common.native_fixture_root() as world:
        start(firmware, world)
        # Put the book on Home through Books, then leave Reading via Home hold.
        play(firmware, world, *OPEN_BOOK, HOME_HOLD)
        play(firmware, world, keep=output / "home-closed.pbm")
        play(firmware, world, GRABBER, keep=output / "home-off.pbm")
        play(firmware, world, GRABBER, TOGGLE, keep=output / "home-on.pbm")
        play(firmware, world, SETTINGS, keep=output / "settings.pbm")
        play(firmware, world, present=False, keep=output / "absent-home.pbm")
        play(firmware, world, SETTINGS, present=False, keep=output / "absent-settings.pbm")
    with host_common.native_fixture_root() as world:
        start(firmware, world, on=DEFAULT_ON)
        portrait, _ = play(firmware, world, *OPEN_BOOK, NEXT, NEXT, GRABBER, keep=output / "reading-portrait.pbm")
        assert portrait.startswith(b"P4\n552 768\n") and open_drawer(portrait)
    with host_common.native_fixture_root() as world:
        retry(firmware, world, output)


DRAWER = "app_runtime/frontlight.rs"


def controls(cases):
    """Each mutation must reach the assertion about the behavior it removes."""
    mutations = (
        ("grabber tap", 0, "(tap && layout.grabber().contains(start))", "false",
         "grabber tap did not open"),
        ("top-edge swipe", 0, "(dy >= PULL_DISTANCE && dy > dx.abs())", "false",
         "top-edge swipe did not open"),
        ("contact ownership", 0, "self.contact = Some(Contact::Inert);", "",
         "a screen contact became a grabber tap"),
        ("live LED", 1, "home.light.preview(draft, sample.at_ms, &mut home.bus.board);", "",
         "drag did not drive the LEDs"),
        ("no E Ink refresh", 1, "self.contact = Some(Contact::Slider { start, level, draft });",
         "self.contact = Some(Contact::Slider { start, level, draft }); return Input::Repaint;",
         "drag refreshed E Ink"),
        ("cancel", 1, "home.light.cancel(&mut home.bus.board);", "let _ = home;",
         "cancel did not restore"),
        ("release commit", 1, "Some(Contact::Slider { draft, .. }) => self.save(home, draft),",
         "Some(Contact::Slider { .. }) => (),", "release did not publish"),
        ("explicit Off", 2, "Frontlight::new(!self.saved.enabled(),", "Frontlight::new(self.saved.enabled(),",
         "Off did not save"),
        ("unconfirmed banner", 3, "(result == Commit::Unconfirmed).then_some(choice)",
         "(result == Commit::Unconfirmed).then_some(choice).filter(|_| false)", "unconfirmed save did not offer"),
        ("retry action", 3, "                    self.save(home, choice);", "                    let _ = choice;",
         "Try again did not clear"),
        ("physical button consumption", 4, "if action != Action::Sleep { return Input::Repaint; }",
         "if action != Action::Sleep { return Input::Pass; }", "dismissal did not restore"),
        ("outside tap consumption", 5, " || !layout.sheet(self.retry.is_some()).contains(start)", "",
         "dismissal did not restore"),
        ("Settings fallback", 6, "action == Action::Activate && self.frontlight_allowed()",
         "action == Action::Read && self.frontlight_allowed()", "Settings Frontlight row did not open"),
        ("absent capability", 7, "(capability != Capability::None).then(|| Self {", "Some(Self {",
         "an absent light exposed the grabber"),
        ("absent Settings row", 8, "ui.app.frontlight = ui.displayed.frontlight.is_some();",
         "ui.app.frontlight = true;", "an absent light exposed a Settings target"),
        ("wake controls", 9, "ui.app.frontlight = ui.displayed.frontlight.is_some();",
         "ui.app.frontlight = ui.displayed.frontlight.is_some() && !restored;", "wake lost the frontlight controls"),
        ("gray Home polarity", 10, "drawer.compose_home(logical, plane);",
         "drawer.compose_home(logical, HomePlane::Monochrome);", "gray Home inverted the frontlight"),
        ("resume picture pixels", 11, "ui.displayed.compose_reading_frontlight(logical, orientation);",
         "let _ = orientation;", "the resume picture caused a second refresh"),
        ("fast Home drawer", 12, 'Refresh::Fast, "home-frontlight"', 'Refresh::Full, "home-frontlight"',
         "Home drawer must use one fast refresh"),
        ("one-pass plane order", 13,
         "    if !allow_gray_io(board.gray_copy_frame(GrayPlane::Lsb))? { return Ok(false); }\n"
         "    native(board, logical, true)?;\n",
         "    native(board, logical, true)?;\n"
         "    if !allow_gray_io(board.gray_copy_frame(GrayPlane::Lsb))? { return Ok(false); }\n",
         "one-pass gray Home planes differ"),
    )
    for name, case, old, new, expected in mutations:
        file = {
            8: "app_runtime/run_loop.rs", 9: "app_runtime/run_loop.rs",
            10: "app_runtime/display.rs", 11: "reader_image_picture.rs",
            12: "app_runtime/display.rs", 13: "app_runtime/display.rs",
        }.get(case, DRAWER)
        try:
            firmware = rust_preview.control([(file, old, new)], optimize=False, a4=True)
        except subprocess.CalledProcessError as error:
            raise AssertionError(f"{name} mutation could not build:\n{error.stderr}") from None
        with host_common.native_fixture_root() as world:
            try:
                cases[case][1](firmware, world)
            except AssertionError as error:
                assert expected in str(error), (name, str(error))
            else:
                raise AssertionError(f"{name} mutation survived")
        print(f"PASS Frontlight negative control {name}", flush=True)


HOME_TAP = (0x03a0, 0x0020, 16)
PAGE_NEXT = panel_tap(420, 400)
MENU = panel_tap(276, 400)


def at_home(world):
    receipt = (world / "receipt.txt").read_text()
    assert "screen=0" in receipt.split() and "reader_open=0" in receipt.split(), receipt


def page_numbers(log):
    return re.findall(r"Reader page: spine=0 page=(\d+)", log)


def home_returns(firmware):
    for path in [
        OPEN_BOOK[:1], (SETTINGS,), (SETTINGS, panel_tap(110, SETTINGS_Y["TimeZone"])),
        (SETTINGS, panel_tap(100, SETTINGS_Y["SleepScreen"])), (SETTINGS, panel_tap(130, SETTINGS_Y["About"])),
        (SETTINGS, panel_tap(120, SETTINGS_Y["QuickStart"]), 1),
        (SETTINGS, panel_tap(100, SETTINGS_Y["Apps"]), 1),  # Pocket Pause
        (panel_tap(276, 660), panel_tap(276, 508)),  # Stats, Time of day
    ]:
        with host_common.native_fixture_root() as world:
            start(firmware, world)
            play(firmware, world, *path, HOME_TAP)
            assert (world / f"before-touch-{len(path)+1}.bin").read_bytes() != (world / "panel.bin").read_bytes(), path
            at_home(world)

    for overlay in [(), (MENU,), (MENU, panel_tap(250, 350)), (MENU, panel_tap(250, 403)), (GRABBER,)]:
        with host_common.native_fixture_root() as world:
            start(firmware, world)
            frame, _ = play(firmware, world, *OPEN_BOOK, PAGE_NEXT, *overlay, HOME_TAP)
            at_home(world)
            assert not open_drawer(frame)
            (world / "retained.bin").unlink(missing_ok=True)
            _, log = play(firmware, world, panel_tap(276, 485))
            assert page_numbers(log) == ["1"], f"Home lost reading position from {overlay}"


def reading_refresh(firmware):
    # Home, Books and opening use five refreshes. Inject into the first turn.
    for during, pages in [
        ((PAGE_NEXT,), ["0", "1", "2"]),
        ((PAGE_NEXT, PAGE_NEXT), ["0", "1", "2"]),
        ((panel_tap(95, 400),), ["0", "1", "0"]),
        ((PAGE_NEXT, HOME_TAP), ["0", "1"]),
        # A Center (menu) tap during a page-turn refresh opens the menu over page 1.
        ((MENU,), ["0", "1", "1"]),
        ((panel_tap(330, 40),), ["0", "1"]),  # grabber above the Next zone
    ]:
        with host_common.native_fixture_root() as world:
            start(firmware, world)
            _, log = play(firmware, world, *OPEN_BOOK, PAGE_NEXT, *during,
                          **{"refresh.touch": 6, "touch.queue": 4})
            assert 3 not in frames(log), "contact missed the blocking refresh"
            assert page_numbers(log) == pages, (during, page_numbers(log))
            if HOME_TAP in during:
                at_home(world)

    for x in (276, 330):
        with host_common.native_fixture_root() as world:
            start(firmware, world)
            down = (*panel_tap(x, 40)[:2], 0)
            frame, log = play(firmware, world, *OPEN_BOOK, PAGE_NEXT, down, LIFT, **{"refresh.touch": 6})
            assert 3 not in frames(log) and page_numbers(log) == ["0", "1"], "grabber lift turned the page"
            unchanged = (world / "panel.bin").read_bytes() == (world / "before-touch-5.bin").read_bytes()
            assert unchanged or open_drawer(frame), "grabber opened Menu"

    with host_common.native_fixture_root() as world:
        start(firmware, world)
        menu, _ = play(firmware, world, *OPEN_BOOK, MENU)
    with host_common.native_fixture_root() as world:
        start(firmware, world)
        actual, log = play(firmware, world, *OPEN_BOOK, MENU, panel_tap(250, 403), **{"refresh.touch": 6})
        assert 3 not in frames(log), "contact missed the menu refresh"
        assert actual == menu, "tap during menu opening activated a row"


def reading_swipes(firmware):
    for orientation, left, right in [
        ("portrait", (100, 320), (450, 320)),
        ("landscape-ccw", (220, 100), (220, 640)),
        ("landscape-cw", (320, 667), (320, 127)),
    ]:
        with host_common.native_fixture_root() as world:
            start(firmware, world, orientation=orientation)
            a, b = [(*panel_tap(*p)[:2], 0) for p in (left, right)]
            _, log = play(firmware, world, *OPEN_BOOK, b, a, LIFT, a, b, LIFT)
            assert page_numbers(log) == ["0", "1", "0"], (orientation, page_numbers(log))


def header(firmware):
    with host_common.native_fixture_root() as world:
        start(firmware, world)
        assert open_drawer(play(firmware, world, panel_tap(201, 46))[0])
        for x, y, dx, dy, opens in [(72, 63, 0, 44, True), (72, 64, 0, 100, False),
                                     (72, 48, 0, 43, False), (72, 48, 70, 50, False)]:
            pull = [(*panel_tap(*p)[:2], 0) for p in [(x, y), (x + dx, y + dy)]]
            assert open_drawer(play(firmware, world, LIFT, *pull, LIFT)[0]) == opens, (x, y, dx, dy)
        _, log = play(firmware, world, *OPEN_BOOK, panel_tap(420, 44))
        assert page_numbers(log) == ["0", "1"], "header swallowed a reading tap"
    for path in [(panel_tap(276, 658),), (panel_tap(276, 658), panel_tap(276, 508)),
                 (SETTINGS, panel_tap(110, SETTINGS_Y["SleepScreen"])), (SETTINGS, panel_tap(110, SETTINGS_Y["About"]))]:
        with host_common.native_fixture_root() as world:
            start(firmware, world)
            assert open_drawer(play(firmware, world, *path, GRABBER)[0]), path
    with host_common.native_fixture_root() as world:
        start(firmware, world)
        assert not open_drawer(play(firmware, world, SETTINGS, panel_tap(110, 172), GRABBER)[0])


def book_target(firmware):
    for y in (180, 380, 426, 505):
        with host_common.native_fixture_root() as world:
            start(firmware, world)
            frame, _ = play(firmware, world)
            assert pixel(frame, 276, 463) and pixel(frame, 276, 508), "missing prompt outline"
            play(firmware, world, panel_tap(276, y))
            assert "screen=4" in (world / "receipt.txt").read_text().split(), y


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--renders", type=Path)
    args = parser.parse_args()
    firmware = rust_preview.build(a4=True)
    for check in (home_returns, reading_refresh, reading_swipes, header, book_target):
        check(firmware)
        print(f"PASS Virtual A4 {check.__name__}", flush=True)
    cases = (
        ("grabber, swipe, cross and Back", opening),
        ("live drag, cancel, release and cold boot", drag),
        ("durable Off, inert rows and restored levels", toggle),
        ("unconfirmed save and retry", retry),
        ("physical page-turn dismissal", dismiss),
        ("outside tap dismissal", lambda bin, world: dismiss(bin, world, panel_tap(487, 390))),
        ("Settings fallback", lambda bin, world: settings(bin, world, present=True)),
        ("absent light hides the grabber", absent),
        ("absent light hides the Settings row", lambda bin, world: settings(bin, world, present=False)),
        ("Sleep and wake", sleep),
        ("gray Home polarity", gray_home),
        ("resume picture", resume_picture),
        ("fast Home paints and one restore", home_refresh),
        ("one-pass gray Home planes", one_pass_gray_home),
    )
    for name, check in cases:
        with host_common.native_fixture_root() as world:
            check(firmware, world)
        print(f"PASS Virtual A4 Frontlight {name}", flush=True)
    if args.renders:
        render(firmware, args.renders)
    landscape(firmware, args.renders)
    print("PASS Virtual A4 landscape drawer clearance and touch targets", flush=True)
    with_controls = negative_controls(__file__)
    run_dead_tap_suite(firmware, with_controls=with_controls)
    if with_controls:
        controls(cases)


if __name__ == "__main__":
    main()
