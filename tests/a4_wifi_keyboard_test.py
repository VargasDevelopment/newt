#!/usr/bin/env python3
"""Type and save an A4 Wi-Fi password with raw taps on the touch keyboard."""
from pathlib import Path
import argparse
import sys

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / "tools"), str(ROOT / "tests")]
import host_common
import rust_preview
from a4_clock_update_test import write_a4_world
from a4_touch_journey_test import SETTINGS_Y, panel_tap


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
# "123456789" on the number row, then Save.
DIGITS = (*(key(60 + 48 * column, 0) for column in range(9)), SAVE)
SAVE_LINE = "Newt Wi-Fi network save:"


def typed(firmware, taps, **conf):
    """The saved network record and its save lines after `taps` on the keyboard."""
    with host_common.native_fixture_root() as world:
        write_a4_world(world, binary=firmware, extra_conf=conf)
        taps = (*TO_PASSWORD, *taps)
        (world / "touch.txt").write_text("".join(f"{x} {y} {ms}\n" for x, y, ms in (panel_tap(*t) for t in taps)))
        _, serial = rust_preview.run(firmware, world, list(range(10, 10 + len(taps))))
        saves = [line for line in serial.splitlines() if line.startswith(SAVE_LINE)]
        assert saves, "no Save reached the network"
        # The host's cipher passes bytes through, so the saved key reads as typed.
        return (world / "card/Newt/State/newt-net.nrs").read_bytes(), saves


def save_password(firmware):
    saved, saves = typed(firmware, (*TYPING, (4, 430)))
    # An early Save would have saved "Read" and left the keyboard.
    assert b"Read4! z" in saved, "the typed password was not saved"
    assert saves == [f"{SAVE_LINE} record 0, key-written 1, key 0"], f"the password was not saved once: {saves}"
    print("PASS A4 Wi-Fi keyboard: Shift, ?123, Del, Space and Save by touch; Save waits for 8 characters")


def fast_typing(firmware):
    # Step 4 is "1". "2" either lands before the loop takes "1", or during the
    # refresh that shows "1"; both repaint the same keys, so neither is dropped.
    for conf in ({"touch.queue": 4}, {"refresh.touch": 4}):
        saved, _ = typed(firmware, DIGITS, **conf)
        assert b"123456789" in saved, f"a fast tap was dropped with {conf}"
    print("PASS A4 Wi-Fi keyboard: taps queued behind a typed key, or made while it repaints, still type")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--negative-controls", action="store_true")
    args = parser.parse_args()
    firmware = rust_preview.build(a4=True)
    save_password(firmware)
    fast_typing(firmware)
    if not args.negative_controls:
        return
    # Without the hold, every typed key expires the taps queued behind it.
    expire = rust_preview.control([("update_mode.rs",
        "if keyboard.is_some() { ui.hold_touch(events.control); } else { ui.suspend_touch(events.control); }",
        "ui.suspend_touch(events.control);")], a4=True)
    expect_failure("held keys", lambda: fast_typing(expire), "a fast tap was dropped")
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
