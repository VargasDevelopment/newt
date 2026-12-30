#!/usr/bin/env python3
"""Raw A4 touch through the firmware's Hub screens and disposable loopback."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import re
import shutil
import sys
import time

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))

import host_common
import hub_preview
import preview_driver
import rust_preview
from a4_clock_update_test import write_a4_world
from a4_frontlight_restore_test import WARM_80, light, nwtl, prepare
from a4_frontlight_drawer_test import GRABBER, OPEN_BOOK, SWIPE_DOWN, open_drawer, play
from a4_touch_journey_test import panel_tap
from hub_loopback_fixture import JOIN, SETUP, SYNC, local_hub, request_boot
from hub_return_faults import CAS, CREDENTIALS, relay, snapshot

SETTINGS = panel_tap(449, 660)
SYNC_SETTINGS = panel_tap(230, 612)
SET_UP = panel_tap(230, 182)
ADD_THIS = panel_tap(230, 225)
BACK = panel_tap(77, 108)
DONE = panel_tap(230, 528)
KEY_POS = {
    1: (112, 342), 2: (276, 342), 3: (440, 342),
    4: (112, 426), 5: (276, 426), 6: (440, 426),
    7: (112, 510), 8: (276, 510), 9: (440, 510),
    "clear": (112, 594), 0: (276, 594), "delete": (440, 594),
    "done": (276, 690),
}
KEY_TAP = {key: panel_tap(*pos) for key, pos in KEY_POS.items()}
COMPARE_SAME = (152, 388)
COMPARE_DIFFERENT = (400, 388)
PAPER_MINUS = panel_tap(152, 460)
PAPER_PLUS = panel_tap(400, 460)
PAPER_NEXT = panel_tap(276, 532)


def landscape_tap(x, y):
    return panel_tap(551 - y, x)


def join_light(firmware, world, *, negative_controls):
    # Start at the actual software reset. The reading boot cannot supply the pin trace.
    write_a4_world(world, binary=firmware)
    on = nwtl(1, 80, 70, sequence=3)
    off = nwtl(0, 80, 70, sequence=4)

    def boot(binary, slots, fault=None):
        folder = prepare(world, slots, fault)
        request_boot(world, JOIN, a4=True)
        assert rust_preview.boot(binary, world, [], "software") == ("idle", [])
        assert [p.read_bytes() for p in sorted(folder.glob("slot*"))] == slots
        return light(world)[0]

    assert boot(firmware, [on]) == WARM_80
    assert boot(firmware, [on], "flaky") == WARM_80
    assert boot(firmware, [on, off]) is None
    assert boot(firmware, []) is None
    print("PASS A4 Join restores the saved light and retries a refused write", flush=True)
    if negative_controls:
        dark = rust_preview.control([("app_startup.rs", "state.restore_light(&mut ui.bus.board, &mut ui.light);", "")], a4=True)
        assert boot(dark, [on]) is None
        print("PASS A4 omitted Join light restore negative control", flush=True)


def local_journey(firmware, world):
    write_a4_world(world, binary=firmware)
    sync, _ = play(firmware, world, SETTINGS, SYNC_SETTINGS)
    after, _ = play(firmware, world, SETTINGS, SYNC_SETTINGS, GRABBER, *SWIPE_DOWN)
    assert sync == after and not open_drawer(after), "the drawer intercepted input on Sync"

    # Exercise the A4 0-9 keypad (digits, Delete, Clear, Back cancel, and Sync
    # Done). Check each input explicitly so a timeout cannot masquerade as Done.
    observed = rust_preview.control([
        ("hub_pair_code.rs", "        match (action, key) {", """        {
            use core::fmt::Write;
            let _ = writeln!(ui.bus.log, "Fixture keypad {len} {action:?} {key:?}");
        }
        match (action, key) {"""),
        ("hub_bootstrap.rs", "            Ok(Some((Action::Activate, _))) => {\n",
         """            Ok(Some((Action::Activate, _))) => {
                {
                    use core::fmt::Write;
                    let _ = writeln!(ui.bus.log, "Fixture result Done");
                }
"""),
    ], a4=True)
    landed, serial = play(
        observed, world, SETTINGS, SYNC_SETTINGS, ADD_THIS,
        KEY_TAP[3], KEY_TAP[1], KEY_TAP["delete"], KEY_TAP["clear"], BACK, DONE,
    )
    assert [line for line in serial.splitlines() if line.startswith("Fixture ")] == [
        "Fixture keypad 0 Activate Some(3)",
        "Fixture keypad 1 Activate Some(1)",
        "Fixture keypad 2 Activate Some(11)",
        "Fixture keypad 1 Activate Some(10)",
        "Fixture keypad 0 Back None",
        "Fixture result Done",
    ], serial
    assert "Newt restarting into Add this Newt" in serial, serial
    assert "Newt restarting into Newt" in serial, serial
    settings, _ = play(firmware, world, SETTINGS)
    assert landed == settings, "Done did not return to Settings"
    assert not any(snapshot(world, CREDENTIALS).values()), "cancelling code entry wrote credentials"
    assert not (world / "hub-requests.txt").exists(), "cancelling code entry sent a Hub request"
    print("PASS A4 raw touch Sync, keypad editor, cancel and return with frontlight present", flush=True)


def loopback_journey(firmware, world, port, invite, routes):
    write_a4_world(world, binary=firmware, with_network=True)
    setup = world / "card/Newt/Sync/newt-sync.txt"
    setup.parent.mkdir(exist_ok=True)
    invite(setup)
    options = {"hub.reply": "accepted", "hub.port": port, "hub.radio_seed": 90}
    landed, serial = play(firmware, world, SETTINGS, SYNC_SETTINGS, SET_UP, DONE, **options)
    assert "Newt restarting into Sync setup" in serial, serial
    credentials = snapshot(world, CREDENTIALS)
    assert all(credentials.values()), (routes, serial)
    assert ("/v1/setup/first", 200) in routes, routes
    settings, _ = play(firmware, world, SETTINGS)
    assert landed == settings, "Done after enrollment did not return to Settings"

    books = world / "card/Newt/Books"
    books.mkdir(exist_ok=True)
    shutil.copyfile(preview_driver.SAMPLE, books / "Lantern.epub")
    (world / "retained.bin").unlink(missing_ok=True)
    routes.clear()
    sync_touch(firmware, world, options, routes)
    assert snapshot(world, CREDENTIALS) == credentials, "Sync changed the enrolled identity"
    print("PASS A4 raw touch enrollment and cold-restored Sync against pinned loopback Hub", flush=True)
    return options


def sync_touch(firmware, world, options, routes):
    # A cold reading launch opens the shelf. Raw contacts then turn a page and
    # choose the last row of the landscape Reading menu.
    _, serial = play(firmware, world, *OPEN_BOOK, landscape_tap(660, 276),
                     landscape_tap(384, 276), landscape_tap(230, 436), **options)
    assert "Newt Hub boot: status active" in serial, "cold Hub restore failed\n" + serial
    assert "Newt restarting into Hub sync" not in serial, "A4 Sync unexpectedly rebooted\n" + serial
    assert (CAS, 200) in routes, (routes, serial)


def guarded_cold_boot(firmware, world, options, routes):
    # Break the card journal in a disposable copy. The saved Wi-Fi and the
    # credential key still exist but can't authorize a network pass.
    journal = world / CREDENTIALS[-1]
    journal.write_bytes(bytes(journal.stat().st_size))
    preview_driver.write_conf(world, options)
    routes.clear()
    request_boot(world, SYNC, a4=True)
    _, serial = rust_preview.run(firmware, world, [], "software")
    assert "Newt Hub boot: status off" in serial, serial
    assert not routes, routes
    print("PASS A4 corrupt Hub journal isolated from the network after boot", flush=True)


COMPARE_ENTRY = (
    "hub_bootstrap.rs",
    "    let status = state.hub_status(&mut ui.bus.board);\n    let main",
    '''    if ui.generation() < u32::MAX {
        let began = ui.bus.board.millis();
        let result = choose_same(ui, view, frame, events, [3816, 4275, 9142], began);
        let _ = core::fmt::Write::write_fmt(&mut ui.bus.log, format_args!("Fixture comparison: {}\\n",
            match result {
                Ok(()) => "same",
                Err(reason) if reason == DIFFERENT => "different",
                _ => "other",
            }));
        update_mode::leave(ui, view, Some(frame), sdk, events, "Newt");
    }
    let status = state.hub_status(&mut ui.bus.board);
    let main''',
)


def compare_rows(world, *, negative_controls):
    firmware = rust_preview.control([COMPARE_ENTRY], a4=True)
    write_a4_world(world, binary=firmware)

    def tap_button(binary, pos):
        raw_x, raw_y, ms = panel_tap(*pos)
        (world / "touch.txt").write_text(f"{raw_x} {raw_y} {ms}\n")
        request_boot(world, JOIN, a4=True)
        _, serial = rust_preview.run(binary, world, [10], "software")
        return serial

    assert "Fixture comparison: same" in tap_button(firmware, COMPARE_SAME)
    assert "Fixture comparison: different" in tap_button(firmware, COMPARE_DIFFERENT)
    print("PASS A4 raw touch comparison selects the displayed Same or Different button", flush=True)
    if negative_controls:
        flipped = rust_preview.control([COMPARE_ENTRY, (
            "hub_bootstrap.rs", "            same = index == 0;", "            same = index == 1;",
        )], a4=True)
        assert "Fixture comparison: different" in tap_button(flipped, COMPARE_SAME)
        assert "Fixture comparison: same" in tap_button(flipped, COMPARE_DIFFERENT)
        print("PASS A4 comparison index swap negative control", flush=True)


KEYPAD_ENTRY = (
    COMPARE_ENTRY[0], COMPARE_ENTRY[1],
    '''    if ui.generation() < u32::MAX {
        let began = ui.bus.board.millis();
        let result = pair_code::enter(ui, view, frame, events, began);
        match result {
            Ok(code) => {
                let _ = core::fmt::Write::write_fmt(&mut ui.bus.log, format_args!("Fixture keypad: ok {:06}\\n", code));
            }
            Err(reason) => {
                let kind = if reason == POWER_CANCEL { "power" }
                    else if reason == CANCELLED { "cancel" }
                    else if reason == EXPIRED { "expired" }
                    else { "other" };
                let _ = core::fmt::Write::write_fmt(&mut ui.bus.log, format_args!("Fixture keypad: err {kind}\\n"));
            }
        }
        update_mode::leave(ui, view, Some(frame), sdk, events, "Newt");
    }
    let status = state.hub_status(&mut ui.bus.board);
    let main''',
)


def keypad_entry_and_continuity(world, *, negative_controls):
    firmware = rust_preview.control([KEYPAD_ENTRY], a4=True)
    write_a4_world(world, binary=firmware)

    def run_taps(binary, taps, **conf):
        trace = world / "card-trace.txt"
        trace.unlink(missing_ok=True)
        (world / "fixture.conf").unlink(missing_ok=True)
        preview_driver.write_conf(world, {"card.trace": "panel", "card.trace.panel": 1, **conf})
        (world / "touch.txt").write_text("".join(f"{x} {y} {ms}\n" for x, y, ms in taps))
        request_boot(world, JOIN, a4=True)
        _, serial = rust_preview.run(binary, world, list(range(10, 10 + len(taps))), "software")
        modes = []
        if trace.exists():
            modes = [op for line in trace.read_text().splitlines()
                     if line and (op := line.split()[0]).startswith("binary-")]
        return serial, modes

    # 1. Full keypad semantics: 0-9, Delete, Clear, no-ops at len=0/len=6, early Done blocked at len<6.
    taps = [
        KEY_TAP[9], KEY_TAP["delete"], KEY_TAP["delete"], KEY_TAP["clear"],
        KEY_TAP[1], KEY_TAP[2], KEY_TAP["clear"],
        KEY_TAP[3], KEY_TAP[1], KEY_TAP[8], KEY_TAP["done"],
        KEY_TAP[4], KEY_TAP[9], KEY_TAP[2], KEY_TAP[7], KEY_TAP["done"],
    ]
    serial, _ = run_taps(firmware, taps)
    assert "Fixture keypad: ok 318492" in serial, serial

    # 2. Rapid 12-edit burst under touch.queue=2 and refresh.touch=8: zero dropped taps,
    # and defer_cleanup keeps all edits (> FAST_PAINTS_BEFORE_FULL=9) binary-fast.
    burst = [
        KEY_TAP[1], KEY_TAP[2], KEY_TAP[3], KEY_TAP[4], KEY_TAP[5], KEY_TAP["clear"],
        KEY_TAP[3], KEY_TAP[1], KEY_TAP[8], KEY_TAP[4], KEY_TAP[9], KEY_TAP[2], KEY_TAP["done"],
    ]
    expected_modes = ["binary-full", *(["binary-fast"] * 12)]
    serial, modes = run_taps(firmware, burst, **{"touch.queue": 2})
    assert "Fixture keypad: ok 318492" in serial, f"rapid keypad tap dropped (touch.queue=2)\n{serial}"
    assert modes[0] == "binary-full" and all(m == "binary-fast" for m in modes[1:11]), \
        f"unexpected keypad refresh modes (touch.queue=2): {modes}"

    serial, modes = run_taps(firmware, burst, **{"refresh.touch": 8})
    assert "Fixture keypad: ok 318492" in serial, f"rapid keypad tap dropped (refresh.touch=8)\n{serial}"
    assert modes[:len(expected_modes)] == expected_modes, f"unexpected keypad refresh modes (refresh.touch=8): {modes}"

    # 3. After 6 digits, Clear/Delete removes Done (advancing generation with preserved_generation).
    # Two rapid digits captured during that refresh (refresh.touch=8 + touch.queue=8) must BOTH
    # land (and exercise leading zero 0, 6, 7 so every digit 0-9 is submitted).
    clear_reentry = [
        KEY_TAP[1], KEY_TAP[2], KEY_TAP[3], KEY_TAP[4], KEY_TAP[5], KEY_TAP[6],
        KEY_TAP["clear"], KEY_TAP[0], KEY_TAP[6], KEY_TAP[7], KEY_TAP[4], KEY_TAP[8], KEY_TAP[9],
        KEY_TAP["done"],
    ]
    serial, _ = run_taps(firmware, clear_reentry, **{"refresh.touch": 8, "touch.queue": 8})
    assert "Fixture keypad: ok 067489" in serial, f"rapid 2-digit re-entry after Clear dropped a digit\n{serial}"

    delete_reentry = [
        KEY_TAP[3], KEY_TAP[1], KEY_TAP[8], KEY_TAP[4], KEY_TAP[9], KEY_TAP[2],
        KEY_TAP["delete"], KEY_TAP["delete"], KEY_TAP[5], KEY_TAP[2], KEY_TAP["done"],
    ]
    serial, _ = run_taps(firmware, delete_reentry, **{"refresh.touch": 8, "touch.queue": 8})
    assert "Fixture keypad: ok 318452" in serial, f"rapid burst after Delete from len=6 dropped a tap\n{serial}"

    # 4. Early Done tap arriving DURING digit 6's refresh (refresh 7) is rejected via
    # preserved_generation (Done had no target in prior), so Delete + 5 + Done submits 318495.
    early_done = [
        KEY_TAP[3], KEY_TAP[1], KEY_TAP[8], KEY_TAP[4], KEY_TAP[9], KEY_TAP[2],
        KEY_TAP["done"], KEY_TAP["delete"], KEY_TAP[5], KEY_TAP["done"],
    ]
    serial, _ = run_taps(firmware, early_done, **{"refresh.touch": 7})
    assert "Fixture keypad: ok 318495" in serial, f"early Done during digit-6 refresh auto-submitted\n{serial}"

    # 5. Cancellation & timeout: HomeKey queued right behind a digit in the drain loop
    # cancels immediately; physical Power (6) returns POWER_CANCEL; expired began returns EXPIRED.
    home_key = (0x03a0, 0x1020, 16)
    serial, _ = run_taps(firmware, [KEY_TAP[3], home_key], **{"touch.queue": 1})
    assert "Fixture keypad: err cancel" in serial, f"HomeKey in drain loop did not cancel\n{serial}"

    (world / "fixture.conf").unlink(missing_ok=True)
    (world / "touch.txt").write_text("")
    request_boot(world, JOIN, a4=True)
    _, serial = rust_preview.run(firmware, world, [6], "software")
    assert "Fixture keypad: err power" in serial, f"Power button did not power-cancel keypad\n{serial}"

    expired_fw = rust_preview.control([
        (KEYPAD_ENTRY[0], KEYPAD_ENTRY[1], KEYPAD_ENTRY[2].replace(
            "let began = ui.bus.board.millis();",
            "let began = ui.bus.board.millis().wrapping_sub(11 * 60 * 1000);",
        )),
    ], a4=True)
    (world / "fixture.conf").unlink(missing_ok=True)
    (world / "touch.txt").write_text("")
    request_boot(world, JOIN, a4=True)
    _, serial = rust_preview.run(expired_fw, world, [], "software")
    assert "Fixture keypad: err expired" in serial, f"Expired pairing timer did not exit keypad\n{serial}"

    print("PASS A4 pairing keypad: 0-9/Clear/Delete, rapid burst continuity, Clear/Delete dual-tap drain, defer_cleanup, early-Done guard, and cancel/power/expiry", flush=True)

    if negative_controls:
        retire = rust_preview.control([KEYPAD_ENTRY, (
            "hub_pair_code.rs",
            "ui.paint_hub_keypad(frame, events.control, EditorPaint::Edit, &digits, len)",
            "ui.paint_hub_keypad(frame, events.control, EditorPaint::Enter, &digits, len)",
        )], a4=True)
        serial, _ = run_taps(retire, burst, **{"refresh.touch": 8})
        assert "Fixture keypad: ok 318492" not in serial, "Retire negative control unexpectedly kept rapid tap"
        print("PASS A4 keypad negative control: TouchContinuity::Retire drops rapid tap", flush=True)

        no_defer = rust_preview.control([KEYPAD_ENTRY, (
            "update_ui_hub.rs",
            "    const fn defer_cleanup(self) -> bool {\n        matches!(self, Self::Edit)\n    }",
            "    const fn defer_cleanup(self) -> bool {\n        false\n    }",
        )], a4=True)
        _, modes = run_taps(no_defer, burst, **{"refresh.touch": 8})
        assert modes[:len(expected_modes)] != expected_modes, f"defer_cleanup negative control stayed fast: {modes}"
        print("PASS A4 keypad negative control: disabling defer_cleanup triggers mid-entry full refresh", flush=True)

        no_drain = rust_preview.control([KEYPAD_ENTRY, (
            "hub_pair_code.rs",
            "            while let Some((next_action, next_key)) = next_keypad_event(ui, view, frame, events, &mut synthetic)? {",
            "            while false { let (next_action, next_key) = (Action::Back, None);",
        )], a4=True)
        serial, _ = run_taps(no_drain, clear_reentry, **{"refresh.touch": 8, "touch.queue": 8})
        assert "Fixture keypad: ok 067489" not in serial, "no-drain negative control unexpectedly kept 2nd post-Clear digit"
        print("PASS A4 keypad negative control: skipping edit drain drops 2nd digit after Clear", flush=True)

        eager_done = rust_preview.control([KEYPAD_ENTRY, (
            "update_ui_hub.rs",
            "if len == digits.len() {\n                page.touch_button(DONE_RECT, b\"Done\", ButtonStyle::Filled, Action::Activate, Some(KEYPAD_DONE));",
            "if true {\n                page.touch_button(DONE_RECT, b\"Done\", ButtonStyle::Filled, Action::Activate, Some(KEYPAD_DONE));",
        )], a4=True)
        serial, _ = run_taps(eager_done, early_done, **{"refresh.touch": 7})
        assert "Fixture keypad: ok 318492" in serial, f"always-active Done negative control did not auto-submit\n{serial}"
        print("PASS A4 keypad negative control: always-active Done auto-submits during digit-6 refresh", flush=True)


PAPER_ENTRY = (
    COMPARE_ENTRY[0], COMPARE_ENTRY[1],
    '''    if ui.generation() < u32::MAX {
        let res = upgrade::enter_paper_code(ui, view, frame, events, CANCELLED);
        let _ = core::fmt::Write::write_fmt(&mut ui.bus.log, format_args!("Fixture paper-result: {}\\n", if res.is_ok() { "ok" } else { "err" }));
        update_mode::leave(ui, view, Some(frame), sdk, events, "Newt");
    }
    let status = state.hub_status(&mut ui.bus.board);
    let main''',
)
PAPER_PUBLIC = (
    "hub_upgrade.rs",
    "#[inline(never)]\nfn enter_paper_code(",
    "#[inline(never)]\npub(crate) fn enter_paper_code(",
)
PAPER_TRACE = (
    "hub_upgrade.rs",
    "                    Action::Back | Action::Sleep => { ui.render_returned(synthetic, before); return Err(cancel_msg); }",
    """                    Action::Back | Action::Sleep => {
                        let _ = core::fmt::Write::write_fmt(&mut ui.bus.log, format_args!("Fixture paper: c0={} c1={}\\n",
                            ALPHABET[usize::from(indices[0])] as char, ALPHABET[usize::from(indices[1])] as char));
                        ui.render_returned(synthetic, before);
                        return Err(cancel_msg);
                    }""",
)
PAPER_LAST_SETUP = (
    "hub_upgrade.rs",
    "    let mut indices = Zeroizing::new([0u8; 95]);\n    let mut group = 0usize;\n    let mut pos = 0usize;",
    "    let mut indices = Zeroizing::new([0u8; 95]);\n    indices[94] = 16;\n    let mut group = 15usize;\n    let mut pos = 3usize;",
)
PAPER_LAST_PLUS_TRACE = (
    "hub_upgrade.rs",
    "                    Action::Next => { indices[offset + pos] = (indices[offset + pos] + 1) % 32; changed = true; }",
    """                    Action::Next => {
                        if group == 15 && pos == 4 {
                            let _ = core::fmt::Write::write_fmt(&mut ui.bus.log, format_args!("Fixture paper-last-plus\\n"));
                        }
                        indices[offset + pos] = (indices[offset + pos] + 1) % 32;
                        changed = true;
                    }""",
)


def paper_code_continuity(world, *, negative_controls):
    firmware = rust_preview.control([PAPER_ENTRY, PAPER_PUBLIC, PAPER_TRACE], a4=True)
    write_a4_world(world, binary=firmware)

    def run_paper(binary, taps, **conf):
        (world / "fixture.conf").unlink(missing_ok=True)
        preview_driver.write_conf(world, conf)
        (world / "touch.txt").write_text("".join(f"{x} {y} {ms}\n" for x, y, ms in taps))
        request_boot(world, JOIN, a4=True)
        _, serial = rust_preview.run(binary, world, list(range(10, 10 + len(taps))), "software")
        return serial

    # Two rapid + taps on pos 0 (A -> B -> C), Next (pos 0 -> 1), + then + then - on pos 1 (A -> B -> C -> B),
    # Back (pos 1 -> 0), Back (cancel) -> verifies both c0=C and c1=B as well as minus and Next cursor advance.
    taps = [PAPER_PLUS, PAPER_PLUS, PAPER_NEXT, PAPER_PLUS, PAPER_PLUS, PAPER_MINUS, BACK, BACK]
    serial = run_paper(firmware, taps, **{"refresh.touch": 2})
    assert "Fixture paper: c0=C c1=B" in serial, serial
    print("PASS A4 paper code: rapid + tap, -, Next advance, and 2nd-char edit preserved in enter_paper_code", flush=True)

    # Penultimate char of a valid final group: two rapid Next taps (2nd during refresh 2 where
    # Next becomes Done) must NOT auto-submit; + then - on the final char then fresh Done submits.
    last_fw = rust_preview.control([PAPER_ENTRY, PAPER_PUBLIC, PAPER_LAST_SETUP, PAPER_LAST_PLUS_TRACE], a4=True)
    last_taps = [PAPER_NEXT, PAPER_NEXT, PAPER_PLUS, PAPER_MINUS, PAPER_NEXT]
    serial = run_paper(last_fw, last_taps, **{"refresh.touch": 2})
    assert "Fixture paper-last-plus" in serial and "Fixture paper-result: ok" in serial, \
        f"queued Next auto-submitted as Done or fresh Done failed\n{serial}"
    print("PASS A4 paper code: queued Next during penultimate->final repaint does not auto-submit as Done", flush=True)

    if negative_controls:
        retire = rust_preview.control([PAPER_ENTRY, PAPER_PUBLIC, PAPER_TRACE, (
            "hub_upgrade.rs",
            "            crate::update_ui::EditorPaint::Edit",
            "            crate::update_ui::EditorPaint::Enter",
        )], a4=True)
        serial = run_paper(retire, taps, **{"refresh.touch": 2})
        assert "Fixture paper: c0=C c1=B" not in serial, "paper code Retire control unexpectedly kept tap"
        print("PASS A4 paper code negative control: TouchContinuity::Retire drops rapid + tap", flush=True)

        same_scope = rust_preview.control([PAPER_ENTRY, PAPER_PUBLIC, PAPER_LAST_SETUP, PAPER_LAST_PLUS_TRACE, (
            "update_ui_hub.rs",
            "page.record_scoped_target(confirm, Action::Activate, None, u8::from(last));",
            "page.record_scoped_target(confirm, Action::Activate, None, 0);",
        )], a4=True)
        serial = run_paper(same_scope, last_taps, **{"refresh.touch": 2})
        assert "Fixture paper-result: ok" in serial and "Fixture paper-last-plus" not in serial, \
            f"shared Next/Done scope negative control did not auto-submit early\n{serial}"
        print("PASS A4 paper code negative control: shared Next/Done scope lets queued Next auto-submit", flush=True)


WAIT_ENTRY = (
    COMPARE_ENTRY[0], COMPARE_ENTRY[1],
    '''    if ui.generation() < u32::MAX {
        let message = if file_free_join { CONNECTING_MAIN } else { WAITING_FOR_MAIN };
        let began = ui.bus.board.millis();
        let mut ended = EXPIRED;
        let report = network(ui, state, view, frame, sdk, events,
            NetworkScreen::Cancellable(message), &mut |_, _, _, cancelled, _, _| {
                for _ in 0..300 {
                    if let Some(input) = cancelled() {
                        ended = input.notice();
                        break;
                    }
                    app_power::delay_ms(10);
                }
            });
        if let Err(error) = report { ended = error; }
        let _ = core::fmt::Write::write_fmt(&mut ui.bus.log, format_args!("Fixture wait: {}\\n",
            core::str::from_utf8(ended.text()).unwrap()));
        assert!(ui.bus.board.millis().wrapping_sub(began) < 20_000);
        update_mode::leave(ui, view, Some(frame), sdk, events, "Newt");
    }
    let status = state.hub_status(&mut ui.bus.board);
    let main''',
)


def cancel_waits(world, *, negative_controls):
    firmware = rust_preview.control([WAIT_ENTRY], a4=True)
    write_a4_world(world, binary=firmware, with_network=True)
    preview_driver.write_conf(world, {"press.settle_ms": 50, "idle.settle_ms": 5500})

    def tap_wait(binary, request, touch):
        (world / "touch.txt").write_text(" ".join(map(str, touch)) + "\n")
        request_boot(world, request, a4=True)
        _, serial = rust_preview.run(binary, world, [10], "software")
        return serial

    home_key = (0x03a0, 0x1020, 16)
    for request in (SETUP, JOIN):
        for touch in (BACK, home_key):
            serial = tap_wait(firmware, request, touch)
            assert "Fixture wait: Pairing cancelled." in serial, serial
    print("PASS A4 Back and Home cancel both joiner relay wait and connecting to the main Newt", flush=True)

    # Exercise both progress paints without a server. Only FinishJoin offers Back.
    setup_entry = (*WAIT_ENTRY[:2], WAIT_ENTRY[2].replace(
        "        let message = if file_free_join { CONNECTING_MAIN } else { WAITING_FOR_MAIN };",
        '''        use newt_hub_protocol::device::{activation::BEFORE_JOIN, credentials::Trust};
        let address = "https://private.example.com:8443";
        let secrets = DeviceSecrets { signing: [1; 32].into(), service: [2; 32].into(), wrap: [3; 32].into() };
        let credentials = DeviceCredentials::new(address, Trust::Pin([4; 32]), [5; 16], [6; 16],
            secrets, BEFORE_JOIN).unwrap();
        let screen = if file_free_join { NetworkScreen::Contact(&credentials.origin) }
            else { NetworkScreen::FinishJoin(&credentials.origin) };''',
    ).replace("NetworkScreen::Cancellable(message)", "screen").replace(
        "        if let Err(error) = report { ended = error; }",
        '''        report.unwrap();
        let mut expected = [0; newt_core::frame::FRAME_BYTES];
        let mut canvas = newt_ui_canvas::UiCanvas::portrait(Some(&mut expected));
        assert!(newt_device_ui::draw_sync_origin(&mut canvas, address));
        let start = (newt_system_ui::PAGE_BODY_TOP + 44) as usize * newt_core::frame::WIDTH / 8;
        assert!(frame[start..] == expected[start..]);''',
    ))
    setup = rust_preview.control([setup_entry], a4=True)
    assert "Fixture wait: Pairing timed out." in tap_wait(setup, JOIN, BACK)
    for touch in (BACK, home_key):
        serial = tap_wait(setup, SETUP, touch)
        assert "Fixture wait: Pairing cancelled." in serial, serial
    print("PASS A4 Hub address on contact and enrollment, with Back and Home during enrollment", flush=True)

    # Main's non-cancellable commit screen publishes no Back target.
    main_finish = rust_preview.control([(
        COMPARE_ENTRY[0], COMPARE_ENTRY[1],
        '''    if ui.generation() < u32::MAX {
        use core::fmt::Write;
        paint(ui, frame, FINISHING, false);
        let back = ui.publishes_hub_back();
        let _ = writeln!(ui.bus.log, "Fixture parity: main back={back}");
        update_mode::leave(ui, view, Some(frame), sdk, events, "Newt");
    }
    let status = state.hub_status(&mut ui.bus.board);
    let main''',
    )], a4=True)
    assert "Fixture parity: main back=false" in tap_wait(main_finish, JOIN, BACK)
    print("PASS A4 Main Finishing setup publishes no Back target", flush=True)

    if negative_controls:
        inert = rust_preview.control([WAIT_ENTRY, (
            "update_ui_hub.rs", '        let buttons = SystemButtons::back_only(b"Back");',
            "        let buttons = SystemButtons::none();",
        )], a4=True)
        serial = tap_wait(inert, SETUP, BACK)
        assert "Fixture wait: Pairing timed out." in serial, serial
        print("PASS A4 missing network-wait Back target negative control", flush=True)

    # Setup-file Open may succeed without returning a code. Its last frame
    # stays visible, but the following comparison has to renew its targets.
    main_entry = (*WAIT_ENTRY[:2], WAIT_ENTRY[2].replace(
        "        let began = ui.bus.board.millis();",
        '''        assert!(network(ui, state, view, frame, sdk, events,
            NetworkScreen::Cancellable(CONTACTING_HUB), &mut |_, _, _, _, _, _| {}).is_ok());
        let began = ui.bus.board.millis();''',
    ).replace("NetworkScreen::Cancellable(message)", "NetworkScreen::KeepCancellable(message)"))
    main_firmware = rust_preview.control([main_entry], a4=True)
    for touch in (BACK, home_key):
        serial = tap_wait(main_firmware, SETUP, touch)
        assert "Fixture wait: Pairing cancelled." in serial, serial
    print("PASS A4 main Newt renews Back between pairing passes without a code", flush=True)
    if negative_controls:
        stale = rust_preview.control([main_entry, (
            "hub_bootstrap.rs", "touch_first && !ui.publishes_hub_back()", "touch_first && ui.publishes_hub_back()",
        )], a4=True)
        serial = tap_wait(stale, SETUP, BACK)
        assert "Fixture wait: Pairing timed out." in serial, serial
        print("PASS A4 stale pairing-wait generation negative control", flush=True)


PAIRING_OBSERVERS = [
    ("update_ui_hub.rs",
     "    pub(crate) fn paint_hub_setup(&mut self, board: &mut Board<'_>, logical: &mut Frame, message: &[u8], done: bool) -> Result<(), Error> {\n",
     """    pub(crate) fn paint_hub_setup(&mut self, board: &mut Board<'_>, logical: &mut Frame, message: &[u8], done: bool) -> Result<(), Error> {
        {
            use core::fmt::Write;
            let _ = writeln!(self.log, "Fixture screen: setup back={} msg={}", done, core::str::from_utf8(message).unwrap_or("invalid"));
        }
"""),
    ("update_ui_hub.rs",
     "    pub(crate) fn paint_hub_wait(&mut self, board: &mut Board<'_>, logical: &mut Frame,\n        message: &[u8], origin: Option<&Origin>,\n    ) -> Result<(), Error> {\n",
     """    pub(crate) fn paint_hub_wait(&mut self, board: &mut Board<'_>, logical: &mut Frame,
        message: &[u8], origin: Option<&Origin>,
    ) -> Result<(), Error> {
        {
            use core::fmt::Write;
            let _ = writeln!(self.log, "Fixture screen: wait back=true origin={} msg={}",
                origin.is_some(), core::str::from_utf8(message).unwrap_or("invalid"));
        }
"""),
    ("hub_pair_code.rs",
     "pub(super) fn show(ui: &mut ModeUi<'_>, frame: &mut Frame, control: &newt_input_policy::UiControl<'_>, code: u32) -> SetupResult<()> {\n",
     """pub(super) fn show(ui: &mut ModeUi<'_>, frame: &mut Frame, control: &newt_input_policy::UiControl<'_>, code: u32) -> SetupResult<()> {
    {
        use core::fmt::Write;
        let _ = writeln!(ui.bus.log, "Fixture code: {code:06}");
    }
"""),
]


def pairing_role_reversal_parity(hub_server, scratch, *, negative_controls):
    """Verify A4 touch-first pairing copy and < Back parity across both roles
    (Peer A main + Peer B joiner, and reversed Peer B main + Peer A joiner)
    for file-based Join and code-pairing over a disposable loopback Hub."""

    def pair_once(binary, pair_dir, *, use_code, seeds=(0x5a, 0xcd)):
        pair_dir.mkdir(parents=True, exist_ok=True)
        with local_hub(hub_server, pair_dir) as (upstream, invite, db):
            with relay(upstream, pair_dir / "ca.pem", db) as (port, _, _, _):
                peer_main = pair_dir / "main"
                peer_join = pair_dir / "joiner"
                for peer, seed in ((peer_main, seeds[0]), (peer_join, seeds[1])):
                    peer.mkdir()
                    write_a4_world(peer, binary=binary, with_network=True)
                    preview_driver.write_conf(peer, {
                        "hub.reply": "accepted", "hub.port": port, "hub.radio_seed": seed,
                        "idle.settle_ms": 610_001, "press.settle_ms": 120_000,
                        "script.next-press-after": 1, "script.next-press-ms": 4_000,
                    })
                setup_main = peer_main / "card/Newt/Sync/newt-sync.txt"
                setup_main.parent.mkdir(exist_ok=True)
                invite(setup_main)
                request_boot(peer_main, SETUP, a4=True)
                reason, _ = rust_preview.boot(binary, peer_main, [], "software")
                init_log = (peer_main / "serial.log").read_text()
                assert reason == "restart" and "Sync is on." in init_log, (reason, init_log)

                same_tap = panel_tap(*COMPARE_SAME)
                if not use_code:
                    setup_join = peer_join / "card/Newt/Sync/newt-sync.txt"
                    setup_join.parent.mkdir(exist_ok=True)
                    invite(setup_join)

                def run_peer(world, request, touches):
                    for name in ("serial.log", "hub-requests.txt"):
                        (world / name).unlink(missing_ok=True)
                    (world / "touch.txt").write_text("".join(f"{x} {y} {ms}\n" for x, y, ms in touches))
                    request_boot(world, request, a4=True)
                    reason, rest = rust_preview.boot(binary, world, list(range(10, 10 + len(touches))), "software")
                    assert reason == "restart" and not rest, (reason, rest, (world / "serial.log").read_text())
                    return (world / "serial.log").read_text()

                with ThreadPoolExecutor(max_workers=2) as pool:
                    if use_code:
                        main_future = pool.submit(run_peer, peer_main, SETUP, [same_tap])
                        limit = time.monotonic() + 15
                        code = None
                        while time.monotonic() < limit:
                            log_path = peer_main / "serial.log"
                            if log_path.exists():
                                m = re.search(r"Fixture code: (\d{6})", log_path.read_text())
                                if m:
                                    code = m.group(1)
                                    break
                            assert not main_future.done(), (peer_main / "serial.log").read_text()
                            time.sleep(0.01)
                        assert code is not None, "main did not emit pairing code"
                        preview_driver.write_conf(peer_join, {
                            "press.settle_ms": 50, "script.next-press-after": 7, "script.next-press-ms": 120_000,
                        })
                        join_taps = [*(KEY_TAP[int(d)] for d in code), KEY_TAP["done"], same_tap]
                        join_log = run_peer(peer_join, JOIN, join_taps)
                        main_log = main_future.result()
                    else:
                        join_future = pool.submit(run_peer, peer_join, SETUP, [same_tap])
                        limit = time.monotonic() + 15
                        while not (peer_join / "hub-requests.txt").exists() or "/v1/pairing/relay" not in (peer_join / "hub-requests.txt").read_text():
                            assert time.monotonic() < limit and not join_future.done(), (peer_join / "serial.log").read_text()
                            time.sleep(0.01)
                        main_log = run_peer(peer_main, SETUP, [same_tap])
                        join_log = join_future.result()

                assert "Your Newts are connected." in main_log and "Your Newts are connected." in join_log, (main_log, join_log)
                assert "Fixture screen: setup back=false msg=Finishing setup..." in main_log, (
                    "missing main Finishing setup without Back", main_log)
                assert not any("back=true" in line and "Finishing setup..." in line for line in main_log.splitlines()), (
                    "unexpected Back on main Finishing setup", main_log)
                expected_origin = "false" if use_code else "true"
                assert f"Fixture screen: wait back=true origin={expected_origin} msg=Waiting for your main Newt..." in join_log, (
                    "missing joiner Waiting for your main Newt copy", join_log)
                assert "msg=Finishing setup..." not in join_log, (
                    "unexpected Finishing setup copy on joiner", join_log)

    observed = rust_preview.control(PAIRING_OBSERVERS, a4=True)
    # Verify both file-based Join and code-pairing across role-reversed A4 peers.
    for label, use_code, seeds in (
        ("file-a-main-b-join", False, (0x5a, 0xcd)),
        ("file-b-main-a-join", False, (0xcd, 0x5a)),
        ("code-a-main-b-join", True, (0x5a, 0xcd)),
        ("code-b-main-a-join", True, (0xcd, 0x5a)),
    ):
        pair_once(observed, scratch / label, use_code=use_code, seeds=seeds)
    print("PASS A4 role-reversed file and code pairing keep Finishing (no Back) on main and Waiting (with Back) on joiner", flush=True)

    if negative_controls:
        for label, use_code, edit in (
            ("FinishJoin", False, (
                "hub_bootstrap.rs",
                "NetworkScreen::FinishJoin(origin) if touch_first => (Some(WAITING_MAIN_FINISH), None, Some(origin)),",
                "NetworkScreen::FinishJoin(origin) if touch_first => (Some(FINISHING), None, Some(origin)),",
            )),
            ("code-join", True, (
                "hub_join_setup.rs",
                "finish(ui, state, view, frame, sdk, events, &ready, None, NetworkScreen::Cancellable(WAITING_MAIN_FINISH))",
                "finish(ui, state, view, frame, sdk, events, &ready, None, NetworkScreen::Cancellable(FINISHING))",
            )),
        ):
            reverted = rust_preview.control([*PAIRING_OBSERVERS, edit], a4=True)
            try:
                pair_once(reverted, scratch / f"control-{label}", use_code=use_code)
            except AssertionError as error:
                assert "missing joiner Waiting for your main Newt copy" in str(error), (
                    f"negative control {label} failed for unexpected reason: {error}")
                print(f"PASS A4 pairing parity negative control: reverting {label} copy to Finishing setup is caught", flush=True)
            else:
                raise AssertionError(f"negative control reverting {label} copy was not caught")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--hub-server", type=Path, help="pinned local server binary for enrollment and Sync")
    parser.add_argument("--negative-controls", action="store_true")
    args = parser.parse_args()
    if args.negative_controls and not args.hub_server:
        parser.error("--negative-controls requires --hub-server")
    firmware = hub_preview.build(a4=True, build_date="2026-12-01")
    with host_common.native_fixture_root() as scratch:
        join_light(firmware, scratch / "join-light", negative_controls=args.negative_controls)
        local = scratch / "local"
        local.mkdir()
        local_journey(firmware, local)
        compare = scratch / "compare"
        compare.mkdir()
        compare_rows(compare, negative_controls=args.negative_controls)
        keypad = scratch / "keypad"
        keypad.mkdir()
        keypad_entry_and_continuity(keypad, negative_controls=args.negative_controls)
        paper = scratch / "paper"
        paper.mkdir()
        paper_code_continuity(paper, negative_controls=args.negative_controls)
        waits = scratch / "wait"
        waits.mkdir()
        cancel_waits(waits, negative_controls=args.negative_controls)
        if args.hub_server:
            server_world = scratch / "server"
            with local_hub(args.hub_server.resolve(strict=True), server_world) as (upstream, invite, db):
                with relay(upstream, server_world / "ca.pem", db) as (port, _, routes, _):
                    loopback = scratch / "loopback"
                    loopback.mkdir()
                    options = loopback_journey(firmware, loopback, port, invite, routes)
                    if args.negative_controls:
                        control = rust_preview.control([(
                            "hub_sync.rs",
                            "    let status = state.hub_status(&mut ui.bus.board);",
                            "    let status = Status::Off;",
                        )], a4=True)
                        routes.clear()
                        request_boot(loopback, SYNC, a4=True)
                        _, serial = rust_preview.run(control, loopback, [], "software")
                        assert "Newt Hub boot: status off" in serial and not routes, (routes, serial)
                        assert "Newt Hub boot: status active" not in serial, "restore control missed"
                        print("PASS A4 cold restore removal control", flush=True)
                    guarded_cold_boot(firmware, loopback, options, routes)
            pairing_role_reversal_parity(args.hub_server.resolve(strict=True), scratch / "role-parity",
                                         negative_controls=args.negative_controls)


if __name__ == "__main__":
    main()
