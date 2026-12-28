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
# The symbols layout has a row fewer: ABC sits where Shift does; #+= sits beside it.
LETTERS, SYMBOLS_SHIFT = key(84, 3), key(180, 3)
HOME_KEY = (0x03a0, 0x0020, 16)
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


def boot_wifi_samples(firmware, world, samples, **conf):
    """Open Wi-Fi from Settings, then run the update-mode boot with raw `samples` and `conf`.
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
    (world / "touch.txt").write_text("".join(f"{x} {y} {ms}\n" for x, y, ms in samples))
    return rust_preview.boot(firmware, world, list(range(10, 10 + len(samples))), "software")


def boot_wifi(firmware, world, taps, **conf):
    """Open Wi-Fi from Settings, then run the update-mode boot with `taps` and `conf`."""
    return boot_wifi_samples(firmware, world, [panel_tap(*t) for t in taps], **conf)


def trace_modes(world):
    trace = (world / "card-trace.txt").read_text()
    return [op for line in trace.splitlines() if line and (op := line.split()[0]).startswith("binary-")]


def typing_modes(repaints):
    """Expected update-mode refresh sequence for Password entry ending in Save:
    Networks scanning (full), Networks done (fast), Password open (fast),
    `repaints` fast typing repaints, Saving (full), Saved (fast)."""
    return ["binary-full", "binary-fast", "binary-fast", *(["binary-fast"] * repaints), "binary-full", "binary-fast"]


def password_refresh_modes(firmware, digits, **conf):
    """Run Wi-Fi password entry with `digits` and return `(saved_bytes, update_boot_modes)`."""
    with host_common.native_fixture_root() as world:
        taps = (TO_PASSWORD[2], *digits)
        boot_wifi(firmware, world, taps, **{"card.trace": "panel", "card.trace.panel": 1, **conf})
        serial = (world / "serial.log").read_text()
        saves = [line for line in serial.splitlines() if line.startswith(SAVE_LINE)]
        assert saves, "no Save reached the network"
        saved = (world / "card/Newt/State/newt-net.nrs").read_bytes()
        return saved, trace_modes(world)


def fast_typing(firmware):
    # In the update-mode boot: tap 1 opens Password (refresh 3), tap 2 is "1" (refresh 4),
    # and tap 3 is "2". When "2" is already queued behind "1" (`touch.queue=2`), both
    # coalesce into one fast repaint (10 fast typing repaints for 11 digits). When "2"
    # arrives during refresh 4 (`refresh.touch=4`), it paints next (11 fast typing repaints).
    # Both cross FAST_PAINTS_BEFORE_FULL (9) without stalling on a mid-typing full refresh;
    # Save still runs binary-full on exit.
    for conf, repaints in (({"touch.queue": 2}, 10), ({"refresh.touch": 4}, 11)):
        saved, update_modes = password_refresh_modes(firmware, DIGITS, **conf)
        assert b"12345678901" in saved, f"a fast tap was dropped with {conf}"
        assert update_modes == typing_modes(repaints), f"unexpected password refresh sequence ({conf}): {update_modes}"
    print("PASS A4 Wi-Fi keyboard: 11 rapid taps coalesce queued bursts, stay fast and Save clears full on exit")


def burst_coalescing(firmware):
    # A 5-tap queued burst ("12345") coalesces into a single fast repaint (7 fast repaints for 11 digits).
    saved, update_modes = password_refresh_modes(firmware, DIGITS, **{"touch.queue": 2, "touch.queue.count": 4})
    assert b"12345678901" in saved, "5-tap burst dropped a character"
    assert update_modes == typing_modes(7), f"5-tap burst did not coalesce into one repaint: {update_modes}"
    print("PASS A4 Wi-Fi keyboard: 5-tap queued burst coalesces into a single fast repaint")


def burst_flushes_owed_repaint_on_noop_tail(firmware):
    # A queued burst ending in a blank-area tap (take_panel returns None with coalesced != 0)
    # must still paint the owed repaint rather than leaving the typed characters unpainted.
    blank_tail = (*DIGITS[:2], (276, 300), *DIGITS[2:8], SAVE)
    saved, update_modes = password_refresh_modes(firmware, blank_tail, **{"touch.queue": 2, "touch.queue.count": 2})
    assert b"12345678" in saved, "burst ending in blank tap dropped a character"
    assert update_modes == typing_modes(7), f"owed repaint lost after blank tap: {update_modes}"

    # A queued burst ending in a too-short Save (UpdateIntent::None with owed != 0)
    # must promote to Repaint so the earlier coalesced taps still paint.
    early_save_tail = (*DIGITS[:2], SAVE, *DIGITS[2:8], SAVE)
    saved, update_modes = password_refresh_modes(firmware, early_save_tail, **{"touch.queue": 2, "touch.queue.count": 2})
    assert b"12345678" in saved, "burst ending in early Save dropped a character"
    assert update_modes == typing_modes(7), f"owed repaint lost after early Save: {update_modes}"
    print("PASS A4 Wi-Fi keyboard: owed coalesced repaint still paints after blank tap or early Save")


def burst_stops_on_save_and_layout_flip(firmware):
    # A queued burst ending in Save ("5678" + Save) stops coalescing cleanly and saves all 8 characters.
    eight = (*DIGITS[:8], SAVE)
    saved, update_modes = password_refresh_modes(firmware, eight, **{"touch.queue": 6, "touch.queue.count": 4})
    assert b"12345678" in saved, "burst ending in Save lost queued characters"
    assert update_modes == typing_modes(4), f"burst ending in Save painted unexpectedly: {update_modes}"

    # A queued burst ending in ?123 followed by a pre-flip tap ('a', 'd', ?123, '4') keeps 'a' and 'd',
    # stops coalescing at ?123, and retires the stale '4' queued under the pre-flip generation.
    flip_taps = (key(84, 2), key(180, 2), SYMBOLS, key(204, 0), LETTERS, *(key(60 + 48 * c, 0) for c in range(6)), SAVE)
    saved, _ = password_refresh_modes(firmware, flip_taps, **{"touch.queue": 2, "touch.queue.count": 3})
    assert b"ad123456" in saved and b"ad4123456" not in saved, \
        "burst ending in ?123 either lost prefix characters or leaked a stale post-flip tap"
    print("PASS A4 Wi-Fi keyboard: queued burst stops cleanly on Save and ?123 layout flip")


def burst_stops_on_exit_and_power(firmware):
    # A queued burst ending in Back stops coalescing and clears Password with binary-full.
    with host_common.native_fixture_root() as world:
        taps = (TO_PASSWORD[2], key(60, 0), key(108, 0), BACK)
        boot_wifi(firmware, world, taps, **{"card.trace": "panel", "card.trace.panel": 1,
                                            "touch.queue": 2, "touch.queue.count": 2})
        modes = trace_modes(world)
        assert modes == ["binary-full", "binary-fast", "binary-fast", "binary-full"], \
            f"burst ending in Back did not clear full directly: {modes}"

    # A queued burst ending in Home stops coalescing and leaves update mode cleanly.
    with host_common.native_fixture_root() as world:
        samples = [panel_tap(*TO_PASSWORD[2]), panel_tap(*key(60, 0)), panel_tap(*key(108, 0)), HOME_KEY]
        reason, left = boot_wifi_samples(firmware, world, samples, **{"touch.queue": 2, "touch.queue.count": 2})
        serial = (world / "serial.log").read_text()
        assert reason == "restart" and not left and "Newt restarting into Newt" in serial, \
            "burst ending in Home did not leave update mode cleanly"
        assert SAVE_LINE not in serial, "burst ending in Home unexpectedly saved a network"

    # Physical Power queued alongside a burst ending in Save keeps button priority before panel drain.
    with host_common.native_fixture_root() as world:
        taps = (TO_PASSWORD[2], *DIGITS[:8], SAVE)
        reason, left = boot_wifi(firmware, world, taps, **{
            "refresh.press": 9, "card.button": 6,
            "refresh.touch": 9, "touch.queue": 8, "touch.queue.count": 2,
        })
        serial = (world / "serial.log").read_text()
        assert reason == "restart" and "Newt restarting into Newt" in serial, \
            "Power queued alongside a burst did not leave update mode"
        assert SAVE_LINE not in serial, "queued burst bypassed Power priority and saved the network"
    print("PASS A4 Wi-Fi keyboard: queued burst stops on Back and Home; physical Power keeps priority")


def letters_shift_preserves_and_symbols_shift_retires(firmware):
    # 1. Letters Shift keeps TouchContinuity::Preserve (same 41-key geometry) and defers full cleanup:
    # a letter tap landing during Shift's refresh resolves as uppercase ("Q12345678").
    # Using 8 trailing digits keeps Save valid even if a mutant drops "Q", so the assertion sees the drop directly.
    shift_during = (SHIFT, key(60, 1), SHIFT, *(key(60 + 48 * c, 0) for c in range(8)), SAVE)
    saved, modes = password_refresh_modes(firmware, shift_during, **{"refresh.touch": 4})
    assert b"Q12345678" in saved, "tap during letters Shift refresh was dropped or stayed lowercase"
    assert modes == typing_modes(11), f"letters Shift triggered unexpected refresh mode: {modes}"

    # 2. A queued [Shift, 'q', Shift, 'w'] burst coalesces into a single fast repaint ("Qw123456").
    shift_burst = (SHIFT, key(60, 1), SHIFT, key(108, 1), *(key(60 + 48 * c, 0) for c in range(6)), SAVE)
    saved, modes = password_refresh_modes(firmware, shift_burst, **{"touch.queue": 2, "touch.queue.count": 3})
    assert b"Qw123456" in saved, "queued letters Shift + letter burst did not resolve as uppercase"
    assert modes == typing_modes(7), f"queued letters Shift burst did not coalesce: {modes}"

    # 3. Symbols #+= / 123 flips row 0 meanings (1234567890 <-> []{}<>^*+=) at the same rects
    # and changes row 1 geometry (9 <-> 6 keys), so it MUST still retire stale taps.
    # Step 1 opens Password (refresh 3), step 2 is SYMBOLS (refresh 4), step 3 is SYMBOLS_SHIFT (refresh 5);
    # refresh.touch=5 delivers row 0 col 3 ("4" -> "}") during SYMBOLS_SHIFT's refresh and must be dropped.
    sym_shift_taps = (SYMBOLS, SYMBOLS_SHIFT, key(204, 0), LETTERS, *(key(60 + 48 * c, 0) for c in range(8)), SAVE)
    saved, _ = password_refresh_modes(firmware, sym_shift_taps, **{"refresh.touch": 5})
    assert b"12345678" in saved and b"}12345678" not in saved and b"412345678" not in saved, \
        "stale tap during symbols #+= layout change reached the new layout"
    print("PASS A4 Wi-Fi keyboard: letters Shift preserves touch; symbols #+= still retires")


def outer_edge_taps(firmware):
    # Outer side strips inside PAGE_CLIP (x = 24..35 on left, x = 516..527 on right;
    # row 2 extends further to x = 24..59 and x = 492..527) resolve to the outer keys
    # without overlapping Back. Prefixing 8 normal digits ensures Save still succeeds
    # under a negative control so the assertion directly witnesses missed outer keys.
    edge_taps = (
        *DIGITS[:8],
        key(28, 0),   # left strip of '1'
        key(28, 1),   # left strip of 'q'
        key(28, 2),   # left strip of 'a'
        key(28, 3),   # left strip of Shift (on)
        key(522, 1),  # right strip of 'P'
        key(28, 3),   # left strip of Shift (off)
        key(522, 2),  # right strip of 'l'
        key(522, 0),  # right strip of '0'
        key(48, 2),   # inner-left strip of 'a' (still outside visual key x=60)
        key(504, 2),  # inner-right strip of 'l' (still outside visual key x=492)
        key(522, 3),  # right strip of Del (erases 'l')
        key(522, 0),  # right strip of '0'
        SAVE,
    )
    saved, saves, _ = typed(firmware, edge_taps)
    assert b"123456781qaPl0a0" in saved, "outer horizontal strip taps did not resolve to the outer keys"
    assert saves == [f"{SAVE_LINE} record 0, key-written 1, key 0"], f"Save did not save once: {saves}"
    # Also verify row 4's right outer strip triggers Save directly.
    saved_edge, saves_edge, _ = typed(firmware, (*DIGITS[:8], key(522, 4)))
    assert b"12345678" in saved_edge and saves_edge == [f"{SAVE_LINE} record 0, key-written 1, key 0"], \
        "right outer strip of Save did not trigger Save"
    print("PASS A4 Wi-Fi keyboard: outer horizontal side strips resolve to outer keys on every row")


def leave_password_clears_full(firmware):
    # Leaving Password via Back after 1 typed digit (3 fast paints < FAST_PAINTS_BEFORE_FULL = 9)
    # must still run binary-full solely to erase the password screen.
    expected = ["binary-full", "binary-fast", "binary-fast", "binary-fast", "binary-full"]
    with host_common.native_fixture_root() as world:
        taps = (TO_PASSWORD[2], key(60, 0), BACK)
        boot_wifi(firmware, world, taps, **{"card.trace": "panel", "card.trace.panel": 1})
        modes = trace_modes(world)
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


CONTROL_PARTS = ("1/2", "2/2")


def run_controls(part=None):
    rust_preview.build(a4=True)
    if part in (None, "1/2"):
        # Without coalescing, a 5-tap queued burst paints every tap separately instead of once.
        no_coalesce = rust_preview.control([("update_mode.rs",
            "&& intent == UpdateIntent::Repaint && owed < 16 && events.queue.panel_pending()",
            "&& intent == UpdateIntent::Repaint && owed < 16 && false && events.queue.panel_pending()")], a4=True)
        expect_failure("password tap coalescing", lambda: burst_coalescing(no_coalesce),
                       "5-tap burst did not coalesce into one repaint")
        # Without the None-arm flush, a trailing blank tap drops the owed coalesced repaint.
        no_blank_flush = rust_preview.control([("update_mode.rs",
            "None if coalesced != 0 => {",
            "None if false && coalesced != 0 => {")], a4=True)
        expect_failure("coalesced blank-tail flush", lambda: burst_flushes_owed_repaint_on_noop_tail(no_blank_flush),
                       "owed repaint lost after blank tap")
        # Without promoting UpdateIntent::None when owed != 0, an early Save drops the owed repaint.
        no_noop_flush = rust_preview.control([("update_mode.rs",
            "if intent == UpdateIntent::None && (modality_changed || owed != 0) { intent = UpdateIntent::Repaint; }",
            "if intent == UpdateIntent::None && modality_changed { intent = UpdateIntent::Repaint; }")], a4=True)
        expect_failure("coalesced noop-tail flush", lambda: burst_flushes_owed_repaint_on_noop_tail(no_noop_flush),
                       "owed repaint lost after early Save")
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
    if part in (None, "2/2"):
        # Without password erasure on exit, leaving Password after 1 digit stays binary-fast.
        no_erase = rust_preview.control([("update_ui.rs",
            "let erase = view.password_on_panel && !password;",
            "let erase = false;")], a4=True)
        expect_failure("leave password full clear", lambda: leave_password_clears_full(no_erase),
                       "did not clear full")
        # Without Retire on page/layout transitions, a stale tap during ?123, #+= or List->Confirm lands.
        no_retire = rust_preview.control([("update_mode.rs",
            "let continuity = if same_page { TouchContinuity::Preserve } else { TouchContinuity::Retire };",
            "let continuity = TouchContinuity::Preserve;")], a4=True)
        expect_failure("layout flip retire", lambda: layout_flip_retires(no_retire), "reached the new keyboard layout")
        expect_failure("symbols shift retire", lambda: letters_shift_preserves_and_symbols_shift_retires(no_retire),
                       "reached the new layout")
        expect_failure("List -> Confirm retire", lambda: update_list_continuity(no_retire), "dismissed Confirm unseen")
        controls = (
            ("key targets", "device-ui/src/update/paint.rs",
             "page.record_target(Card { x: hit_left, y: top - 2, width: hit_right - hit_left, height: 54 }, Action::Activate, Some(keyboard::target(r, k)));",
             "let _ = (hit_left, hit_right, keyboard::target(r, k));", "no Save reached"),
            ("8-character Save", "device-ui/src/update/dispatch.rs",
             "if view.password.size() >= PASSWORD_MINIMUM {", "if true {", "the typed password was not saved"),
        )
        with rust_preview.dependency_control_batch(a4=True) as build:
            for name, path, old, new, expected in controls:
                firmware = build([], dependencies=[(path, old, new)])
                expect_failure(name, lambda: save_password(firmware), expected)
            no_shift_preserve = build([], dependencies=[("device-ui/src/update/dispatch.rs",
                "UpdatePage::Password if !view.symbols => Some(UpdatePageKey::PasswordLetters),",
                "UpdatePage::Password if false => Some(UpdatePageKey::PasswordLetters),")])
            expect_failure("letters shift preserve", lambda: letters_shift_preserves_and_symbols_shift_retires(no_shift_preserve),
                           "was dropped or stayed lowercase")
            no_edge_extend = build([], dependencies=[("device-ui/src/update/paint.rs",
                "let hit_left = if k == 0 { PAGE_CLIP.x } else { x };\n            let hit_right = if k + 1 == count { PAGE_CLIP.x + PAGE_CLIP.width } else { x + width };",
                "let hit_left = x;\n            let hit_right = x + width;")])
            expect_failure("outer edge targets", lambda: outer_edge_taps(no_edge_extend),
                           "outer horizontal strip taps did not resolve to the outer keys")


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--negative-controls", action="store_true")
    mode.add_argument("--cases-only", action="store_true")
    mode.add_argument("--controls-only", action="store_true")
    parser.add_argument("--part", choices=CONTROL_PARTS, action="append")
    args = parser.parse_args(argv)
    if args.part and (not args.controls_only or len(args.part) != 1):
        parser.error("--part requires a single value with --controls-only")
    part = args.part[0] if args.part else None
    if not args.controls_only:
        firmware = rust_preview.build(a4=True)
        save_password(firmware)
        usb_keyboard(firmware)
        fast_typing(firmware)
        burst_coalescing(firmware)
        burst_flushes_owed_repaint_on_noop_tail(firmware)
        burst_stops_on_save_and_layout_flip(firmware)
        burst_stops_on_exit_and_power(firmware)
        letters_shift_preserves_and_symbols_shift_retires(firmware)
        outer_edge_taps(firmware)
        leave_password_clears_full(firmware)
        layout_flip_retires(firmware)
        update_list_continuity(firmware)
        networks_focus_continuity(firmware)
    if args.negative_controls or args.controls_only:
        run_controls(part)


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
