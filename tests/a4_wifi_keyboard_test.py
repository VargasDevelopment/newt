#!/usr/bin/env python3
"""Type and save an A4 Wi-Fi password with raw taps on the touch keyboard."""
from pathlib import Path
import argparse
import re
import sys

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / "tools"), str(ROOT / "tests")]
import host_common
import preview_driver
import rust_preview
from a4_clock_update_test import write_a4_world
from a4_touch_journey_test import SETTINGS_Y, panel_tap, usb_input, usb_replies


def key(x, row):
    # Keys start at y 470 and are 54 px apart; aim at the middle of the 50 px key.
    return x, 470 + 54 * row + 25


SHIFT, DEL, SYMBOLS, SPACE, SAVE = key(72, 3), key(480, 3), key(84, 4), key(276, 4), key(468, 4)
# The symbols layout has a row fewer: ABC sits where Shift does.
LETTERS = key(84, 3)
# Home's Settings tile, Settings' Wi-Fi row, then the fixture's first network.
TO_PASSWORD = ((440, 658), (220, SETTINGS_Y["Wifi"]), (220, 237))
# "Read" (Shift for the capital), an early Save, then "4!", " x", Del, "z", Save: "Read4! z".
TYPING = (SHIFT, key(204, 1), SHIFT, key(156, 1), key(84, 2), key(180, 2), SAVE,
          SYMBOLS, key(204, 0), key(240, 2), LETTERS, SPACE, key(180, 3), DEL, key(132, 3), SAVE)
# "12345678901" (> FAST_PAINTS_BEFORE_FULL = 9) on the number row, then Save.
DIGITS = (*(key(60 + 48 * (column % 10), 0) for column in range(11)), SAVE)
SAVE_LINE = "Newt Wi-Fi network save:"
BACK = (76, 112)


def typed(firmware, taps, **conf):
    """The saved network record, save lines, and serial after `taps` on the keyboard."""
    with host_common.native_fixture_root() as world:
        write_a4_world(world, binary=firmware, extra_conf=conf)
        taps = (*TO_PASSWORD, *taps)
        (world / "touch.txt").write_text("".join(f"{x} {y} {ms}\n" for x, y, ms in (panel_tap(*t) for t in taps)))
        _, serial = rust_preview.run(firmware, world, list(range(10, 10 + len(taps))))
        saves = [line for line in serial.splitlines() if line.startswith(SAVE_LINE)]
        assert saves, "no Save reached the network"
        # The host's cipher passes bytes through, so the saved key reads as typed.
        return (world / "card/Newt/State/newt-net.nrs").read_bytes(), saves, serial


def save_password(firmware):
    saved, saves, _ = typed(firmware, (*TYPING, (4, 430)))
    # An early Save would have saved "Read" and left the keyboard.
    assert b"Read4! z" in saved, "the typed password was not saved"
    assert saves == [f"{SAVE_LINE} record 0, key-written 1, key 0"], f"the password was not saved once: {saves}"
    print("PASS A4 Wi-Fi keyboard: Shift, ?123, Del, Space and Save by touch; Save waits for 8 characters")


def boot_wifi(firmware, world, taps, **conf):
    """Open Wi-Fi from Settings, then run the update-mode boot with `taps` and `conf`.
    Clears `card-trace.txt` before the update-mode boot so panel traces belong solely to it."""
    write_a4_world(world, binary=firmware)
    open_taps = TO_PASSWORD[:2]
    (world / "touch.txt").write_text("".join(f"{x} {y} {ms}\n" for x, y, ms in (panel_tap(*t) for t in open_taps)))
    reason, left = rust_preview.boot(firmware, world, [10, 11], "power-on")
    assert reason == "restart" and not left, "Wi-Fi row did not restart into update mode"
    trace = world / "card-trace.txt"
    if trace.exists():
        trace.unlink()
    preview_driver.write_conf(world, conf)
    (world / "touch.txt").write_text("".join(f"{x} {y} {ms}\n" for x, y, ms in (panel_tap(*t) for t in taps)))
    return rust_preview.boot(firmware, world, list(range(10, 10 + len(taps))), "software")


def password_refresh_modes(firmware, digits, **conf):
    """Run Wi-Fi password entry with `digits` and return `(saved_bytes, update_boot_modes)`.
    Update-mode boot refreshes are: [Networks scanning (full), Networks done (fast),
    Password open (fast), N typed keystrokes, Saving (full), Saved (fast)]."""
    with host_common.native_fixture_root() as world:
        taps = (TO_PASSWORD[2], *digits)
        boot_wifi(firmware, world, taps, **{"card.trace": "panel", "card.trace.panel": 1, **conf})
        serial = (world / "serial.log").read_text()
        saves = [line for line in serial.splitlines() if line.startswith(SAVE_LINE)]
        assert saves, "no Save reached the network"
        saved = (world / "card/Newt/State/newt-net.nrs").read_bytes()
        trace = (world / "card-trace.txt").read_text()
        modes = [op for line in trace.splitlines()
                 if line and (op := line.split()[0]).startswith("binary-")]
        return saved, modes


def fast_typing(firmware):
    # In the update-mode boot: tap 1 opens Password (refresh 3), tap 2 is "1" (refresh 4),
    # and tap 3 is "2", which either lands before the loop takes "1" (`touch.queue=2`) or
    # during refresh 4 (`refresh.touch=4`). Both repaint the same keys so neither is dropped.
    # Typing 11 characters crosses FAST_PAINTS_BEFORE_FULL (9) without stalling
    # on a full refresh while typing; Save still runs binary-full on exit.
    expected = ["binary-full", "binary-fast", "binary-fast", *(["binary-fast"] * 11), "binary-full", "binary-fast"]
    for conf in ({"touch.queue": 2}, {"refresh.touch": 4}):
        saved, update_modes = password_refresh_modes(firmware, DIGITS, **conf)
        assert b"12345678901" in saved, f"a fast tap was dropped with {conf}"
        assert update_modes == expected, f"unexpected password refresh sequence ({conf}): {update_modes}"
    print("PASS A4 Wi-Fi keyboard: 11 rapid taps stay fast and Save clears full on exit")


def leave_password_clears_full(firmware):
    # Leaving Password via Back after 1 typed digit (3 fast paints < FAST_PAINTS_BEFORE_FULL = 9)
    # must still run binary-full solely to erase the password screen.
    expected = ["binary-full", "binary-fast", "binary-fast", "binary-fast", "binary-full"]
    with host_common.native_fixture_root() as world:
        taps = (TO_PASSWORD[2], key(60, 0), BACK)
        boot_wifi(firmware, world, taps, **{"card.trace": "panel", "card.trace.panel": 1})
        trace = (world / "card-trace.txt").read_text()
        modes = [op for line in trace.splitlines()
                 if line and (op := line.split()[0]).startswith("binary-")]
        assert modes == expected, f"leaving password did not clear full: {modes}"
    print("PASS A4 Wi-Fi keyboard: leaving Password clears full before refresh budget")


def layout_flip_retires(firmware):
    # Tapping a key during ?123's layout-flip refresh must NOT land on the new layout.
    # Step 4 is SYMBOLS; refresh.touch=4 delivers key(204, 0) ("4") during SYMBOLS' refresh.
    # Then LETTERS returns to letters and types "12345678" + Save. If the stale tap
    # landed, the saved password would be "412345678" instead of "12345678".
    taps = (SYMBOLS, key(204, 0), LETTERS, *(key(60 + 48 * c, 0) for c in range(8)), SAVE)
    saved, _, _ = typed(firmware, taps, **{"refresh.touch": 4})
    assert b"12345678" in saved and b"412345678" not in saved, \
        "stale tap during ?123 layout flip reached the new keyboard layout"
    print("PASS A4 Wi-Fi keyboard: layout flip (?123) retires stale taps during refresh")


def boot_update(firmware, world, update, taps, **conf):
    """Open Update from Settings, then run the update-mode boot with `taps` and `conf`."""
    rust_preview.run(firmware, world, preview_driver.SKIP_QUICK_START)
    preview_driver.update_fixtures.write(world, update=update, a4=True)
    open_taps = ((440, 658), (220, SETTINGS_Y["Update"]))
    (world / "touch.txt").write_text("".join(f"{x} {y} {ms}\n" for x, y, ms in (panel_tap(*t) for t in open_taps)))
    reason, left = rust_preview.boot(firmware, world, [10, 11], "power-on")
    assert reason == "restart" and not left, "Update row did not restart into update mode"
    preview_driver.write_conf(world, conf)
    (world / "touch.txt").write_text("".join(f"{x} {y} {ms}\n" for x, y, ms in (panel_tap(*t) for t in taps)))
    return rust_preview.boot(firmware, world, list(range(10, 10 + len(taps))), "software")


def update_list_continuity(firmware):
    # In the update-mode boot, refresh 1 paints UpdatePage::List, and refresh 2
    # is the repaint caused by tapping the offer at (220, 180).
    # On UpdatePage::List, tapping an unselectable (older) offer repaints the
    # refusal note in place: a follow-up tap on Back made during refresh 2 must
    # still land and return to Newt.
    with host_common.native_fixture_root() as world:
        reason, left = boot_update(firmware, world, "older", ((220, 180), BACK), **{"refresh.touch": 2})
        serial = (world / "serial.log").read_text()
        assert reason == "restart" and not left and "Newt restarting into Newt" in serial, \
            "Update List refusal repaint dropped follow-up Back tap during refresh"

    # Cross-page transition: UpdatePage::List -> Confirm (newer offer with another
    # firmware in the spare slot). Both pages draw Back in the same rectangle, so
    # only TouchContinuity::Retire rejects a Back tap during refresh 2; if retired,
    # Confirm stays shown and the next tap on Install starts the install.
    with host_common.native_fixture_root() as world:
        reason, left = boot_update(firmware, world, "newer", ((220, 180), BACK, (200, 296)), **{"refresh.touch": 2})
        serial = (world / "serial.log").read_text()
        assert reason == "restart" and not left and "Newt restarting into the new Newt" in serial, \
            "stale tap during List -> Confirm transition dismissed Confirm unseen"
    print("PASS A4 Update List: in-place refusal preserves follow-up tap; List -> Confirm retires stale tap")


def networks_focus_continuity(firmware):
    # On UpdatePage::Networks, a physical Down press (action 5) repaints focus
    # in place (refresh 3, after Scanning=1 and Done=2). A Back tap made during
    # refresh 3 must still land and return to Newt.
    with host_common.native_fixture_root() as world:
        write_a4_world(world, binary=firmware)
        open_taps = ((440, 658), (220, SETTINGS_Y["Wifi"]))
        (world / "touch.txt").write_text("".join(f"{x} {y} {ms}\n" for x, y, ms in (panel_tap(*t) for t in open_taps)))
        reason, left = rust_preview.boot(firmware, world, [10, 11], "power-on")
        assert reason == "restart" and not left, "Wi-Fi row did not restart into update mode"
        preview_driver.write_conf(world, {"refresh.touch": 3})
        (world / "touch.txt").write_text(f"{panel_tap(*BACK)[0]} {panel_tap(*BACK)[1]} {panel_tap(*BACK)[2]}\n")
        reason, left = rust_preview.boot(firmware, world, [5, 10], "software")
        serial = (world / "serial.log").read_text()
        assert reason == "restart" and not left and "Newt restarting into Newt" in serial, \
            "Networks in-place focus repaint dropped follow-up Back tap during refresh"
    print("PASS A4 Wi-Fi Networks: in-place focus repaint preserves follow-up tap during refresh")


def usb_keyboard(firmware):
    with host_common.native_fixture_root() as world:
        write_a4_world(world, binary=firmware)
        preview_driver.fresh(world)
        usb_input(world, ["TAP 440 658", f"TAP 220 {SETTINGS_Y['Wifi']}"])
        assert rust_preview.boot(firmware, world, [], "power-on") == ("restart", [])
        preview_driver.fresh(world)
        usb_input(world, ["TAP 220 237", "FRAME", "TAP 60 495", "TAP 76 112"])
        assert rust_preview.boot(firmware, world, [], "software") == ("idle", [])
        replies = usb_replies((world / "serial.log").read_text())
        assert replies[2] == ["ERROR no-frame"], "USB exposed a private frame"
        for i in (1, 3, 4):
            assert replies[i][:2] == ["ACCEPTED", "CONSUMED"] and replies[i][2].startswith("RENDER_RETURN ")
    print("PASS USB A4 separate Wi-Fi boot accepts keyboard taps and keeps FRAME private")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--negative-controls", action="store_true")
    args = parser.parse_args()
    firmware = rust_preview.build(a4=True)
    save_password(firmware)
    usb_keyboard(firmware)
    fast_typing(firmware)
    leave_password_clears_full(firmware)
    layout_flip_retires(firmware)
    update_list_continuity(firmware)
    networks_focus_continuity(firmware)
    if not args.negative_controls:
        return
    # Without Preserve, every in-place repaint expires the taps made during its refresh.
    expire = rust_preview.control([("update_mode.rs",
        "let continuity = if same_page { TouchContinuity::Preserve } else { TouchContinuity::Retire };",
        "let continuity = TouchContinuity::Retire;")], a4=True)
    expect_failure("held keys", lambda: fast_typing(expire), "a fast tap was dropped")
    expect_failure("Update List refusal continuity", lambda: update_list_continuity(expire),
                   "dropped follow-up Back tap")
    expect_failure("Networks focus continuity", lambda: networks_focus_continuity(expire),
                   "dropped follow-up Back tap")
    # Without defer_cleanup, 11 typed characters trigger a mid-typing full refresh.
    no_defer = rust_preview.control([("update_mode.rs",
        "let defer_cleanup = same_page && view.page == update::UpdatePage::Password;",
        "let defer_cleanup = false;")], a4=True)
    expect_failure("password defer_cleanup", lambda: fast_typing(no_defer),
                   "unexpected password refresh sequence")
    # Without password erasure on exit, leaving Password after 1 digit stays binary-fast.
    no_erase = rust_preview.control([("update_ui.rs",
        "let erase = view.password_on_panel && !password;",
        "let erase = false;")], a4=True)
    expect_failure("leave password full clear", lambda: leave_password_clears_full(no_erase),
                   "did not clear full")
    # Without Retire on page/layout transitions, a stale tap during ?123 or List->Confirm lands.
    no_retire = rust_preview.control([("update_mode.rs",
        "let continuity = if same_page { TouchContinuity::Preserve } else { TouchContinuity::Retire };",
        "let continuity = TouchContinuity::Preserve;")], a4=True)
    expect_failure("layout flip retire", lambda: layout_flip_retires(no_retire), "reached the new keyboard layout")
    expect_failure("List -> Confirm retire", lambda: update_list_continuity(no_retire), "dismissed Confirm unseen")
    controls = (
        ("key targets", "device-ui/src/update/paint.rs",
         "page.record_target(Card { x, y: top - 2, width, height: 54 }, Action::Activate, Some(keyboard::target(r, k)));",
         "let _ = keyboard::target(r, k);", "no Save reached"),
        ("8-character Save", "device-ui/src/update/dispatch.rs",
         "if view.password.size() >= PASSWORD_MINIMUM {", "if true {", "the typed password was not saved"),
    )
    with rust_preview.dependency_control_batch(a4=True) as build:
        for name, path, old, new, expected in controls:
            firmware = build([], dependencies=[(path, old, new)])
            expect_failure(name, lambda: save_password(firmware), expected)


def expect_failure(name, check, expected):
    try:
        check()
    except AssertionError as error:
        assert expected in str(error), (name, error)
    else:
        raise AssertionError(f"{name} negative control survived")
    print(f"PASS A4 negative control: {name}")


if __name__ == "__main__":
    main()
