#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""ESP32-S3 (A4) in-process 0-reboot manual Hub Sync tests and negative controls.

Verifies over the real host-compiled firmware and disposable loopback Hub:
1. 0-reboot in-process manual Hub Sync for Synced, Go/Stay offers (OfferWaiting
   and OldOfferWaiting, plus quiet same-page retirement), Unreachable/timeout,
   WifiNeeded, SetupNeeded, and back-to-back repeat Sync visits.
2. Fail-closed transient failure handling leaving local book position, durable
   settings, credentials, and SD state intact, with in-process retry succeeding;
   plus fail-closed restart on every dirty Wi-Fi teardown fault.
3. Explicit secret zeroization (DeviceCredentials, Wi-Fi password, and logical
   frame scratch) and Wi-Fi/FlashFence teardown on both success and error paths,
   enforced by negative controls.
4. X3 continues to route UpdateModeRequest::HubSync through the separate-boot
   fallback.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import re
import shutil
import sys
import time

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))

import host_common
import hub_preview
import page_turn_fixtures
import preview_driver
import rust_preview
import update_fixtures
from a4_clock_update_test import write_a4_world
from a4_frontlight_drawer_test import OPEN_BOOK
from a4_hub_touch_test import (
    COMPARE_SAME,
    DONE,
    KEY_TAP,
    SET_UP,
    SETTINGS,
    SYNC_SETTINGS,
    landscape_tap,
)
from a4_wifi_keyboard_test import DIGITS
from a4_touch_journey_test import panel_tap
from hub_loopback_fixture import JOIN, SETUP, SYNC, local_hub, pending, request_boot, stats_id
REMOVE = 0x4d44_574e
from hub_return_faults import CAS, CHALLENGE, CREDENTIALS, NOTICE, PAGE, READ, clear_position, record_ids, relay, snapshot

# Local copy of hub_return_faults.OBSERVE_NOTICE so rust_preview_control_test.py
# can statically verify every dependency anchor in this file.
OBSERVE_NOTICE = (
    "reader-ui/src/notice.rs",
    "    if let Some(line) = line {\n        let card_x",
    """    if let Some(line) = line {
        #[cfg(feature = "hub-demo")]
        if hub_line == Some(line) {
            extern crate std;
            let world = std::env::var_os("NEWT_PREVIEW_DIR").unwrap();
            std::fs::write(std::path::Path::new(&world).join("hub-notice.txt"), line).unwrap();
        }
        let card_x""",
)

# Reading screen taps in Landscape (768x552 -> raw portrait 552x768).
NEXT_PAGE = landscape_tap(660, 276)
OPEN_MENU = landscape_tap(384, 276)
SYNC_ROW = landscape_tap(230, 436)
# Offer modal buttons in Landscape (Stay = left button, Go = right button).
# Confirm buttons via physical Left/Right + Confirm as well as raw taps.
BACK, CONFIRM, LEFT, RIGHT, UP, DOWN = 0, 1, 2, 3, 4, 5
TAP_BASE = 10

# Observer instrumentation for secret zeroization and flash-fence invariants.
# Checks credentials in `connect` and password/frame/fence/teardown in `finish_visit`.
OBSERVE_SECRETS = (
    "hub_sync.rs",
    """    if let Some(password) = password {
        password.clear(&Wipe);
    }
    let can_return = clean
        && logical.is_some()
        && !newt_native_io::close_lost()
        && sdk.exit_action() == newt_c3_board::wifi_session::ExitAction::ReturnInPlace;
    if let Some(frame) = logical {
        Wipe.wipe(frame);
        if !can_return {
            back_visit(ui, Some(frame), sdk, events, result);
        }
    } else if !can_return {
        back_visit(ui, None, sdk, events, result);
    }""",
    """    let pw_zero = match password {
        Some(password) => {
            password.clear(&Wipe);
            password.size() == 0 && password.bytes().iter().all(|&b| b == 0)
        }
        None => true,
    };
    let can_return = clean
        && logical.is_some()
        && !newt_native_io::close_lost()
        && sdk.exit_action() == newt_c3_board::wifi_session::ExitAction::ReturnInPlace;
    let unfenced = !sdk.flash_fenced_for_wifi();
    if let Some(frame) = logical {
        Wipe.wipe(frame);
        let frame_zero = frame.iter().all(|&b| b == 0);
        let _ = writeln!(ui.bus.log, "Fixture zeroize visit: pw_zero={pw_zero} frame_zero={frame_zero} unfenced={unfenced} can_return={can_return}");
        if !can_return {
            back_visit(ui, Some(frame), sdk, events, result);
        }
    } else {
        let _ = writeln!(ui.bus.log, "Fixture zeroize visit: pw_zero={pw_zero} frame_zero=false unfenced={unfenced} can_return={can_return}");
        if !can_return {
            back_visit(ui, None, sdk, events, result);
        }
    }""",
)
OBSERVE_SECRETS_MAIN = (
    "hub_sync.rs",
    """            #[cfg(feature = "a4")]
            ExitMode::Visit(password, ..) => {
                let clean = clean && !http.kept();
                http.with_frame(|frame| finish_visit(ui, Some(password), frame, sdk, events, clean, result))
            }""",
    """            #[cfg(feature = "a4")]
            ExitMode::Visit(password, ..) => {
                let creds_dropped = credentials.is_err();
                let _ = writeln!(ui.bus.log, "Fixture zeroize creds: creds_dropped={creds_dropped}");
                let clean = clean && !http.kept();
                http.with_frame(|frame| finish_visit(ui, Some(password), frame, sdk, events, clean, result))
            }""",
)
OBSERVE_SCRUB_BODY = (
    "hub_sync.rs",
    """#[cfg(feature = "a4")]
#[inline(never)]
fn scrub_visit_stack() {
    const SCRUB_BYTES: usize = 12 * 1024;
    let mut stack = [0u8; SCRUB_BYTES];
    Wipe.wipe(&mut stack);
    core::hint::black_box(&mut stack);
}""",
    """#[cfg(feature = "a4")]
static FIXTURE_SCRUB_WIPED: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

#[cfg(feature = "a4")]
#[inline(never)]
fn scrub_visit_stack() {
    const SCRUB_BYTES: usize = 12 * 1024;
    let mut stack = [0xA5u8; SCRUB_BYTES];
    Wipe.wipe(&mut stack);
    core::hint::black_box(&mut stack);
    let wiped = if stack.iter().all(|&b| b == 0) { stack.len() } else { 0 };
    FIXTURE_SCRUB_WIPED.store(wiped, core::sync::atomic::Ordering::Relaxed);
}""",
)
OBSERVE_SCRUB_CALL = (
    "hub_sync.rs",
    """    let result = if let Err(result) = check_status(ui, state) {
        finish_visit(ui, None, Some(logical), sdk, events, true, result)
    } else {
        let mut password = SecretBytes::<64>::empty();
        let result = connect(ui, state, ExitMode::Visit(&mut password, #[cfg(feature = "multi-wifi")] trigger), logical, sdk, events);
        password.clear(&Wipe);
        result
    };
    scrub_visit_stack();
    result""",
    """    FIXTURE_SCRUB_WIPED.store(0, core::sync::atomic::Ordering::Relaxed);
    let result = if let Err(result) = check_status(ui, state) {
        finish_visit(ui, None, Some(logical), sdk, events, true, result)
    } else {
        let mut password = SecretBytes::<64>::empty();
        let result = connect(ui, state, ExitMode::Visit(&mut password, #[cfg(feature = "multi-wifi")] trigger), logical, sdk, events);
        password.clear(&Wipe);
        result
    };
    scrub_visit_stack();
    let wiped = FIXTURE_SCRUB_WIPED.load(core::sync::atomic::Ordering::Relaxed);
    let _ = writeln!(ui.bus.log, "Fixture stack scrub: wiped={wiped}");
    result""",
)
OBSERVERS = [OBSERVE_SECRETS, OBSERVE_SECRETS_MAIN, OBSERVE_SCRUB_BODY, OBSERVE_SCRUB_CALL]
SCRUB_LINE = "Fixture stack scrub: wiped=12288"

# Force HubSync to return OldOfferWaiting when testing OldOfferWaiting delivery.
FORCE_OLD_OFFER = (
    "hub_sync.rs",
    "            (None, Some(Synced::Pass(Ok(ended)))) => {\n"
    "                hub_one_book::classify_outcome(Some(ended), &pass_report)\n"
    "            }",
    "            (None, Some(Synced::Pass(Ok(ended)))) => {\n"
    "                let r = hub_one_book::classify_outcome(Some(ended), &pass_report);\n"
    "                if r == HubSyncResult::OfferWaiting { HubSyncResult::OldOfferWaiting } else { r }\n"
    "            }",
)


def log_text(world: Path) -> str:
    return (world / "serial.log").read_text(errors="replace")


def notice_text(world: Path) -> str:
    path = world / NOTICE
    return path.read_text() if path.exists() else ""


FRAME_CRC = re.compile(r"\bFRAME\b[^\n]*\bcrc=([0-9a-f]+)")


def last_frame_crc(serial: str) -> str:
    matches = FRAME_CRC.findall(serial)
    assert matches, f"no FRAME crc logged\n{serial[-3000:]}"
    return matches[-1]


def last_page(serial: str) -> str:
    pages = PAGE.findall(serial)
    assert pages, f"no reader page logged\n{serial[-3000:]}"
    return pages[-1]


def run_taps_boot(binary: Path, world: Path, actions, *, boot_kind="power-on", conf=None):
    """Run one single boot with mixed physical button codes (int) and raw taps (tuple)."""
    if conf:
        preview_driver.write_conf(world, conf)
    preview_driver.fresh(world)
    (world / NOTICE).unlink(missing_ok=True)
    touches, keys = [], []
    for action in actions:
        if isinstance(action, tuple):
            keys.append(TAP_BASE + len(touches))
            touches.append(action)
        else:
            keys.append(action)
    if touches:
        (world / "touch.txt").write_text("".join(f"{x} {y} {ms}\n" for x, y, ms in touches))
    else:
        (world / "touch.txt").unlink(missing_ok=True)
    reason, rest = rust_preview.boot(binary, world, keys, boot_kind)
    return reason, rest, log_text(world)


def save_secured_wifi(binary: Path, world: Path):
    """Save secured BenchNet (password '12345678901') via the real A4 Wi-Fi keyboard UI."""
    # Settings -> Wi-Fi (row 6 in A4 Hub Settings before Sync) -> BenchNet (row 0) -> DIGITS + SAVE.
    reason, rest, serial = run_taps_boot(
        binary,
        world,
        [
            DOWN, DOWN, CONFIRM, *[DOWN] * 6, CONFIRM,
            panel_tap(220, 237),
            *(panel_tap(*pos) for pos in DIGITS),
            BACK, BACK,
        ],
        conf={"idle.settle_ms": 1500},
    )
    assert reason == "idle" and not rest, (reason, rest, serial[-2000:])
    assert "Newt Wi-Fi network save: record 0," in serial, f"failed to save secured Wi-Fi\n{serial[-2000:]}"
    assert b"12345678901" in (world / "card/Newt/State/newt-net.nrs").read_bytes(), "secured password not saved"


def prepare_enrolled_world(binary: Path, world: Path, port: int, invite, *, secured_wifi: bool = False):
    """Create an enrolled A4 world with a generated multi-page book open at page 1."""
    write_a4_world(world, binary=binary, with_network=not secured_wifi)
    if secured_wifi:
        save_secured_wifi(binary, world)
    setup = world / "card/Newt/Sync/newt-sync.txt"
    setup.parent.mkdir(exist_ok=True)
    invite(setup)
    conf = {"hub.reply": "accepted", "hub.port": port, "hub.radio_seed": 90, "idle.settle_ms": 1500}
    preview_driver.write_conf(world, conf)
    request_boot(world, SETUP, a4=True)
    reason, rest = rust_preview.boot(binary, world, [CONFIRM], "software")
    assert reason == "restart" and not rest, (reason, rest, log_text(world)[-2000:])
    assert all(snapshot(world, CREDENTIALS).values()), log_text(world)[-2000:]

    books = world / "card/Newt/Books"
    books.mkdir(exist_ok=True)
    book_bytes = page_turn_fixtures.build_book("s")
    (books / "lantern-sync.epub").write_bytes(book_bytes)
    (world / "retained.bin").unlink(missing_ok=True)

    # Open the book via Books shelf and turn one page, then settle so checkpoint is durable.
    reason, rest, serial = run_taps_boot(
        binary, world, [*OPEN_BOOK, NEXT_PAGE, preview_driver.WAIT_MINUTE], conf=conf,
    )
    assert reason == "idle" and not rest, (reason, rest, serial[-2000:])
    return book_bytes, last_page(serial), conf


def check_synced_and_repeat(binary: Path, base: Path, scratch: Path, port: int, routes: list):
    """1) Single Synced pass in-process (0 reboots) + 2) Back-to-back repeat Syncs in one boot."""
    world = scratch / "synced-repeat"
    shutil.copytree(base, world)
    before_creds = snapshot(world, CREDENTIALS)
    routes.clear()
    conf = {"hub.reply": "accepted", "hub.port": port, "hub.radio_seed": 90, "idle.settle_ms": 1500}
    # Book reopens directly on power-on from durable wake destination.
    # In ONE boot (0 reboots): Sync #1 -> turn page -> Sync #2 -> turn page -> Sync #3.
    actions = [
        OPEN_MENU, SYNC_ROW,
        NEXT_PAGE, OPEN_MENU, SYNC_ROW,
        NEXT_PAGE, OPEN_MENU, SYNC_ROW,
    ]
    reason, rest, serial = run_taps_boot(binary, world, actions, conf=conf)
    assert reason == "idle" and not rest, f"A4 manual Sync did not stay in-process: {reason}, {rest}\n{serial[-3000:]}"
    assert "Newt restarting into Hub sync" not in serial, f"unexpected HubSync restart\n{serial}"
    assert "Newt restarting into Newt" not in serial, f"unexpected HubReturn restart\n{serial}"
    assert serial.count("Newt Hub boot: status active") == 3, f"expected 3 in-process Syncs\n{serial}"
    assert serial.count("Newt Hub sync: Ok(Synced)") == 3 or serial.count("Newt Hub sync: Ok(") == 3, serial
    assert notice_text(world) == "Your reading is synced.", f"unexpected notice: {notice_text(world)!r}"
    assert routes.count((CAS, 200)) >= 3, f"expected >= 3 CAS commits: {routes}"
    assert snapshot(world, CREDENTIALS) == before_creds, "Sync altered enrolled credentials"

    # Cold boot afterwards must reopen the exact last page from the 3rd visit.
    final_page = last_page(serial)
    (world / "retained.bin").unlink(missing_ok=True)
    reason, rest, cold = run_taps_boot(binary, world, [], conf=conf)
    assert reason == "idle" and not rest, (reason, rest, cold[-2000:])
    assert last_page(cold) == final_page, f"cold boot lost page after 3 in-process Syncs: {last_page(cold)} != {final_page}"
    assert "Newt Hub boot:" not in cold, cold

    # Verify zeroize + stack-scrub observers emitted all-true on all 3 passes.
    creds_lines = [line for line in serial.splitlines() if line.startswith("Fixture zeroize creds:")]
    visit_lines = [line for line in serial.splitlines() if line.startswith("Fixture zeroize visit:")]
    scrub_lines = [line for line in serial.splitlines() if line == SCRUB_LINE]
    assert len(creds_lines) == 3 and all("creds_dropped=true" in line for line in creds_lines), creds_lines
    assert len(visit_lines) == 3 and all(
        "pw_zero=true frame_zero=true unfenced=true can_return=true" in line for line in visit_lines
    ), visit_lines
    assert len(scrub_lines) == 3, scrub_lines
    print("PASS A4 0-reboot Synced + 3 back-to-back repeat Sync visits + cold restore + zeroize", flush=True)


def check_unreachable_timeout_and_retry(binary: Path, base: Path, scratch: Path, port: int, choose, events: list, db: Path, directory: str):
    """Unreachable (dns-fail, wifi not-found), timeout, and fail-closed transient failure + in-process retry."""
    before_creds = snapshot(base, CREDENTIALS)
    progress = [p.relative_to(base) for p in (base / "card/Newt/State").glob("nb*.nrs")]
    assert len(progress) == 1, progress
    prefs = [p.relative_to(base) for p in sorted((base / "nvs/newt_prefs").glob("*"))]
    durable = (*progress, "card/Newt/State/newt-resume.nrs", *prefs)
    before_durable = snapshot(base, durable)

    # 1. DNS fail -> Unreachable, 0 reboots, page & durable state intact, zeroized.
    w_dns = scratch / "unreachable-dns"
    shutil.copytree(base, w_dns)
    reason, rest, serial = run_taps_boot(
        binary, w_dns, [OPEN_MENU, SYNC_ROW],
        conf={"hub.reply": "dns-fail", "hub.port": port, "hub.radio_seed": 90, "idle.settle_ms": 1500},
    )
    assert reason == "idle" and not rest, (reason, rest, serial[-2000:])
    assert "Newt restarting into" not in serial, serial
    assert notice_text(w_dns) == "Sync didn't finish. Couldn't reach Newt Hub.", repr(notice_text(w_dns))
    assert snapshot(w_dns, CREDENTIALS) == before_creds
    assert snapshot(w_dns, durable) == before_durable
    assert "Fixture zeroize creds: creds_dropped=true" in serial and "pw_zero=true frame_zero=true unfenced=true can_return=true" in serial and SCRUB_LINE in serial, serial

    # 2. Wi-Fi join failure (not-found) -> Unreachable, 0 reboots, zeroized.
    w_wifi = scratch / "wifi-not-found"
    shutil.copytree(base, w_wifi)
    reason, rest, serial = run_taps_boot(
        binary, w_wifi, [OPEN_MENU, SYNC_ROW],
        conf={"wifi.join": "not-found", "hub.reply": "accepted", "hub.port": port, "idle.settle_ms": 1500},
    )
    assert reason == "idle" and not rest, (reason, rest, serial[-2000:])
    assert "Newt restarting into" not in serial, serial
    assert notice_text(w_wifi) == "Sync didn't finish. Couldn't reach Newt Hub.", repr(notice_text(w_wifi))
    assert snapshot(w_wifi, CREDENTIALS) == before_creds
    assert snapshot(w_wifi, durable) == before_durable
    assert "Fixture zeroize creds: creds_dropped=true" in serial and "pw_zero=true frame_zero=true unfenced=true can_return=true" in serial and SCRUB_LINE in serial, serial

    # 3. Stall timeout on /v1/challenge -> SyncUnconfirmed, 0 reboots, zeroized.
    w_to = scratch / "timeout-stall"
    shutil.copytree(base, w_to)
    reason, rest, serial = run_taps_boot(
        binary, w_to, [OPEN_MENU, SYNC_ROW],
        conf={"hub.reply": "accepted", "hub.port": port, "hub.stall": CHALLENGE, "idle.settle_ms": 1500},
    )
    assert reason == "idle" and not rest, (reason, rest, serial[-2000:])
    assert "Newt restarting into" not in serial, serial
    assert "Deadline" in serial, serial
    assert notice_text(w_to) == "Sync couldn't be confirmed. Try again.", repr(notice_text(w_to))
    assert snapshot(w_to, CREDENTIALS) == before_creds
    assert snapshot(w_to, durable) == before_durable
    assert "Fixture zeroize creds: creds_dropped=true" in serial and "pw_zero=true frame_zero=true unfenced=true can_return=true" in serial and SCRUB_LINE in serial, serial

    # 4. Mid-pass HTTP 503 on CAS leaves local position, settings, and credentials intact (0 reboots).
    for book_rec in record_ids(db) - {directory}:
        clear_position(db, book_rec)
    w_503 = scratch / "transient-503"
    shutil.copytree(base, w_503)
    choose(CAS, 503, nth=1)
    reason, rest, serial = run_taps_boot(
        binary, w_503, [OPEN_MENU, SYNC_ROW],
        conf={"hub.reply": "accepted", "hub.port": port, "hub.radio_seed": 90, "idle.settle_ms": 1500},
    )
    seen = list(events)
    choose(None, None)
    assert reason == "idle" and not rest, (reason, rest, serial[-2000:])
    assert "Newt restarting into" not in serial, serial
    assert (CAS, 503) in seen, seen
    assert notice_text(w_503) == "Sync couldn't be confirmed. Try again.", repr(notice_text(w_503))
    assert snapshot(w_503, CREDENTIALS) == before_creds
    assert snapshot(w_503, durable) == before_durable
    assert "Fixture zeroize creds: creds_dropped=true" in serial and "pw_zero=true frame_zero=true unfenced=true can_return=true" in serial and SCRUB_LINE in serial, serial

    # 5. Transient connection failure on Sync #1, then immediate in-process retry in SAME boot succeeds!
    w_retry = scratch / "transient-retry"
    shutil.copytree(base, w_retry)
    events.clear()
    reason, rest, serial = run_taps_boot(
        binary, w_retry, [OPEN_MENU, SYNC_ROW, OPEN_MENU, SYNC_ROW],
        conf={
            "hub.reply": "accepted", "hub.port": port, "hub.radio_seed": 90,
            "hub.connect.fail_from": 1, "hub.connect.fail_count": 1,
            "idle.settle_ms": 1500,
        },
    )
    assert reason == "idle" and not rest, (reason, rest, serial[-2000:])
    assert "Newt restarting into" not in serial, serial
    assert serial.count("Newt Hub boot: status active") == 2, serial
    assert "Link(Connect)" in serial, serial
    assert (CAS, 200) in events, events
    assert notice_text(w_retry) == "Your reading is synced.", repr(notice_text(w_retry))
    assert snapshot(w_retry, CREDENTIALS) == before_creds
    assert snapshot(w_retry, durable) == before_durable
    print("PASS A4 0-reboot Unreachable, Wi-Fi fail, Timeout, 503 fail-closed, and in-process retry", flush=True)


def check_wifi_needed_setup_needed_and_early_zeroize(binary: Path, base: Path, scratch: Path, port: int):
    """WifiNeeded, SetupNeeded, and early-error CouldNotStart with secured Wi-Fi password zeroization."""
    # 1. WifiNeeded: remove saved Wi-Fi card record, keep Hub enrollment -> 0 reboots + WifiNeeded notice.
    w_nowifi = scratch / "wifi-needed"
    shutil.copytree(base, w_nowifi)
    for p in (w_nowifi / "card/Newt/State").glob("newt-net*"):
        p.unlink()
    reason, rest, serial = run_taps_boot(
        binary, w_nowifi, [OPEN_MENU, SYNC_ROW],
        conf={"hub.reply": "accepted", "hub.port": port, "idle.settle_ms": 1500},
    )
    assert reason == "idle" and not rest, (reason, rest, serial[-2000:])
    assert "Newt restarting into" not in serial, serial
    assert "Newt Hub boot: no saved Wi-Fi network" in serial, serial
    assert "Fixture zeroize visit: pw_zero=true frame_zero=true unfenced=true can_return=true" in serial and SCRUB_LINE in serial, serial
    assert "Wi-Fi" in notice_text(w_nowifi), repr(notice_text(w_nowifi))

    # 2. SetupNeeded: remove Hub journal -> hub_press refuses before network -> 0 reboots + SetupNeeded notice.
    w_setup = scratch / "setup-needed"
    shutil.copytree(base, w_setup)
    (w_setup / "card/Newt/State/newt-hub.nhj").unlink()
    reason, rest, serial = run_taps_boot(
        binary, w_setup, [OPEN_MENU, SYNC_ROW],
        conf={"hub.reply": "accepted", "hub.port": port, "idle.settle_ms": 1500},
    )
    assert reason == "idle" and not rest, (reason, rest, serial[-2000:])
    assert "Newt restarting into" not in serial, serial
    assert "Newt Hub sync not started: SetupNeeded" in serial, serial
    assert notice_text(w_setup), "expected SetupNeeded notice"

    # 3. Early error AFTER secured Wi-Fi password restore: remove NVS Hub sealing key while keeping
    #    Active journal so status==Active, Wi-Fi password decrypts into SecretBytes<64>, then
    #    hub_credentials_with_suite fails -> finish_early MUST wipe password & logical frame!
    w_early = scratch / "early-creds-fail"
    shutil.copytree(base, w_early)
    (w_early / "nvs/newt_hub/key").unlink()
    reason, rest, serial = run_taps_boot(
        binary, w_early, [OPEN_MENU, SYNC_ROW],
        conf={"hub.reply": "accepted", "hub.port": port, "idle.settle_ms": 1500},
    )
    assert reason == "idle" and not rest, (reason, rest, serial[-2000:])
    assert "Newt restarting into" not in serial, serial
    assert "Newt Hub boot: no credentials" in serial, serial
    assert "Fixture zeroize visit: pw_zero=true frame_zero=true unfenced=true can_return=true" in serial and SCRUB_LINE in serial, serial
    print("PASS A4 0-reboot WifiNeeded, SetupNeeded, and early-error secured-password zeroization", flush=True)


def check_offers(binary: Path, old_offer_binary: Path, hub_server: Path, scratch: Path):
    """Two-peer loopback test: OfferWaiting (Stay + Go + quiet same-page) and OldOfferWaiting, all 0-reboot."""
    pair_dir = scratch / "offers"
    pair_dir.mkdir(parents=True, exist_ok=True)
    book_bytes = page_turn_fixtures.build_book("s")

    with local_hub(hub_server, pair_dir) as (upstream, invite, db):
        with relay(upstream, pair_dir / "ca.pem", db) as (port, _, _, _):
            peer_a = pair_dir / "peer-a"
            peer_b = pair_dir / "peer-b"
            for peer, seed in ((peer_a, 0x5a), (peer_b, 0xcd)):
                peer.mkdir()
                write_a4_world(peer, binary=binary, with_network=True)
                preview_driver.write_conf(peer, {
                    "hub.reply": "accepted", "hub.port": port, "hub.radio_seed": seed,
                    "idle.settle_ms": 610_001, "press.settle_ms": 120_000,
                    "script.next-press-after": 1, "script.next-press-ms": 4_000,
                })
            # Enroll Peer A as main first; then mint Peer B's invite and pair via file-based Join.
            setup_a = peer_a / "card/Newt/Sync/newt-sync.txt"
            setup_a.parent.mkdir(exist_ok=True)
            invite(setup_a)
            request_boot(peer_a, SETUP, a4=True)
            reason, _ = rust_preview.boot(binary, peer_a, [], "software")
            assert reason == "restart" and all(snapshot(peer_a, CREDENTIALS).values()), log_text(peer_a)

            setup_b = peer_b / "card/Newt/Sync/newt-sync.txt"
            setup_b.parent.mkdir(exist_ok=True)
            invite(setup_b)

            same_tap = panel_tap(*COMPARE_SAME)

            def run_peer_setup(world):
                for name in ("serial.log", "hub-requests.txt"):
                    (world / name).unlink(missing_ok=True)
                (world / "touch.txt").write_text(f"{same_tap[0]} {same_tap[1]} {same_tap[2]}\n")
                request_boot(world, SETUP, a4=True)
                r, left = rust_preview.boot(binary, world, [TAP_BASE], "software")
                assert r == "restart" and not left, (r, left, log_text(world))

            with ThreadPoolExecutor(max_workers=2) as pool:
                join_f = pool.submit(run_peer_setup, peer_b)
                deadline = time.monotonic() + 15
                while not (peer_b / "hub-requests.txt").exists() or "/v1/pairing/relay" not in (peer_b / "hub-requests.txt").read_text():
                    assert time.monotonic() < deadline and not join_f.done(), log_text(peer_b)
                    time.sleep(0.01)
                run_peer_setup(peer_a)
                join_f.result()

            # Stage the same book on both peers.
            for peer in (peer_a, peer_b):
                books = peer / "card/Newt/Books"
                books.mkdir(exist_ok=True)
                (books / "lantern-sync.epub").write_bytes(book_bytes)
                (peer / "retained.bin").unlink(missing_ok=True)

            # Peer B reads forward 4 pages and syncs in-process (0 reboots).
            conf_b = {"hub.reply": "accepted", "hub.port": port, "hub.radio_seed": 0xcd, "idle.settle_ms": 1500}
            reason, rest, serial_b = run_taps_boot(
                binary, peer_b, [*OPEN_BOOK, NEXT_PAGE, NEXT_PAGE, NEXT_PAGE, NEXT_PAGE, OPEN_MENU, SYNC_ROW],
                conf=conf_b,
            )
            assert reason == "idle" and not rest and "Newt restarting into" not in serial_b, serial_b[-2000:]
            peer_b_page = last_page(serial_b)

            # Peer A opens at page 0 (different page). Snapshot Peer A before testing Stay, Go, and OldOfferWaiting.
            conf_a = {"hub.reply": "accepted", "hub.port": port, "hub.radio_seed": 0x5a, "idle.settle_ms": 1500}
            reason, rest, serial_a0 = run_taps_boot(
                binary, peer_a, [*OPEN_BOOK, preview_driver.WAIT_MINUTE], conf=conf_a,
            )
            assert reason == "idle" and not rest, serial_a0[-2000:]
            peer_a_page = last_page(serial_a0)
            assert peer_a_page != peer_b_page, (peer_a_page, peer_b_page)

            # Case A: OfferWaiting -> Stay (0 reboots, stays on Peer A's page).
            # Offer modal defaults focus to Stay (row 1); Go (row 0) requires UP + CONFIRM.
            w_stay = pair_dir / "offer-stay"
            shutil.copytree(peer_a, w_stay)
            reason, rest, serial = run_taps_boot(
                binary, w_stay, [OPEN_MENU, SYNC_ROW, preview_driver.WAIT_MINUTE, CONFIRM],
                conf=conf_a,
            )
            assert reason == "idle" and not rest and "Newt restarting into" not in serial, serial[-3000:]
            assert "Newt Hub sync: Ok(OfferWaiting)" in serial or "Newt Hub prompt: Done(Some(Ask(" in serial, serial[-3000:]
            assert "Newt Hub stay: Some(" in serial, serial[-3000:]
            assert last_page(serial) == peer_a_page, f"Stay moved page: {last_page(serial)} != {peer_a_page}"

            # Case B: OfferWaiting -> Go (0 reboots, moves to Peer B's page and persists on cold boot).
            w_go = pair_dir / "offer-go"
            shutil.copytree(peer_a, w_go)
            reason, rest, serial = run_taps_boot(
                binary, w_go, [OPEN_MENU, SYNC_ROW, preview_driver.WAIT_MINUTE, UP, CONFIRM, preview_driver.WAIT_MINUTE],
                conf=conf_a,
            )
            assert reason == "idle" and not rest and "Newt restarting into" not in serial, serial[-3000:]
            assert "Newt Hub prompt: Done(Some(Ask(" in serial, serial[-3000:]
            assert "Newt Hub landed: Done(Some(" in serial, serial[-3000:]
            assert last_page(serial) == peer_b_page, f"Go did not land on Peer B page: {last_page(serial)} != {peer_b_page}"
            (w_go / "retained.bin").unlink(missing_ok=True)
            reason, rest, cold = run_taps_boot(binary, w_go, [], conf=conf_a)
            assert reason == "idle" and last_page(cold) == peer_b_page, (reason, last_page(cold), peer_b_page)

            # Case C: OldOfferWaiting -> 0 reboots, still opens Go/Stay modal cleanly!
            w_old = pair_dir / "old-offer"
            shutil.copytree(peer_a, w_old)
            reason, rest, serial = run_taps_boot(
                old_offer_binary, w_old, [OPEN_MENU, SYNC_ROW, preview_driver.WAIT_MINUTE, UP, CONFIRM, preview_driver.WAIT_MINUTE],
                conf=conf_a,
            )
            assert reason == "idle" and not rest and "Newt restarting into" not in serial, serial[-3000:]
            assert "Newt Hub prompt: Done(Some(Ask(" in serial, serial[-3000:]
            assert last_page(serial) == peer_b_page, f"OldOfferWaiting Go failed: {last_page(serial)} != {peer_b_page}"

            # Case D: In-process EpochUpdated (collection key rotation) -> 0 reboots + stack scrubbed,
            # followed by a second in-process Sync in the same boot succeeding with the rotated keys!
            peer_c = pair_dir / "peer-c"
            peer_c.mkdir()
            write_a4_world(peer_c, binary=binary, with_network=True)
            preview_driver.write_conf(peer_c, {
                "hub.reply": "accepted", "hub.port": port, "hub.radio_seed": 0x77,
                "idle.settle_ms": 610_001, "press.settle_ms": 120_000,
                "script.next-press-after": 1, "script.next-press-ms": 4_000,
            })
            setup_c = peer_c / "card/Newt/Sync/newt-sync.txt"
            setup_c.parent.mkdir(exist_ok=True)
            invite(setup_c)
            preview_driver.write_conf(peer_a, {
                "hub.reply": "accepted", "hub.port": port, "hub.radio_seed": 0x5a,
                "idle.settle_ms": 610_001, "press.settle_ms": 120_000,
                "script.next-press-after": 1, "script.next-press-ms": 4_000,
            })
            with ThreadPoolExecutor(max_workers=2) as pool:
                join_c = pool.submit(run_peer_setup, peer_c)
                deadline = time.monotonic() + 15
                while not (peer_c / "hub-requests.txt").exists() or "/v1/pairing/relay" not in (peer_c / "hub-requests.txt").read_text():
                    assert time.monotonic() < deadline and not join_c.done(), log_text(peer_c)
                    time.sleep(0.01)
                run_peer_setup(peer_a)
                join_c.result()

            # Peer A removes row 0 (Peer C, newest-first in Remove list), rotating the collection epoch on the Hub.
            (peer_a / "serial.log").unlink(missing_ok=True)
            (peer_a / "touch.txt").write_text("")
            preview_driver.write_conf(peer_a, {
                "hub.reply": "accepted", "hub.port": port, "hub.radio_seed": 0x5a,
                "idle.settle_ms": 610_001, "press.settle_ms": 1500,
            })
            request_boot(peer_a, REMOVE, a4=True)
            rem_reason, rem_left = rust_preview.boot(binary, peer_a, [CONFIRM, CONFIRM, BACK], "software")
            assert rem_reason == "restart" and not rem_left, (rem_reason, rem_left, log_text(peer_a))

            # Surviving Peer B runs BOTH Sync #1 (adopts rotated epoch -> EpochUpdated) AND Sync #2
            # (succeeds with the newly rotated keys) in ONE single 0-reboot boot!
            reason, rest, serial_e = run_taps_boot(
                binary, peer_b, [OPEN_MENU, SYNC_ROW, OPEN_MENU, SYNC_ROW], conf=conf_b,
            )
            assert reason == "idle" and not rest and "Newt restarting into" not in serial_e, serial_e[-3000:]
            assert serial_e.count("Newt Hub boot: status active") == 2, serial_e[-3000:]
            assert serial_e.count("Newt Hub epoch saved") == 1, serial_e[-3000:]
            assert serial_e.count(SCRUB_LINE) == 2, serial_e[-3000:]
            assert notice_text(peer_b) == "Your reading is synced.", repr(notice_text(peer_b))
    print("PASS A4 0-reboot OfferWaiting (Stay + Go + cold persist), OldOfferWaiting, and same-boot EpochUpdated key rotation", flush=True)


def check_reopen_stale_input_ignored(binary: Path, base: Path, scratch: Path, port: int):
    """Buttons pressed during post-visit book reopen must be ignored (matching HubReturn)."""
    base_conf = {"hub.reply": "accepted", "hub.port": port, "hub.radio_seed": 90, "idle.settle_ms": 1500}
    w_ref = scratch / "reopen-ref"
    if w_ref.exists():
        shutil.rmtree(w_ref)
    shutil.copytree(base, w_ref)
    reason, rest, ref_serial = run_taps_boot(binary, w_ref, [OPEN_MENU, SYNC_ROW], conf=base_conf)
    assert reason == "idle" and not rest and "Newt restarting into" not in ref_serial, ref_serial[-2000:]
    ref_page = last_page(ref_serial)
    ref_crc = last_frame_crc(ref_serial)
    ref_notice = notice_text(w_ref)
    assert ref_notice == "Your reading is synced.", repr(ref_notice)

    for label, button in (("back", BACK), ("confirm", CONFIRM), ("right", RIGHT)):
        world = scratch / f"reopen-press-{label}"
        if world.exists():
            shutil.rmtree(world)
        shutil.copytree(base, world)
        conf = {
            **base_conf,
            "card.back": "/Cache/Index/",
            "card.after_press": 2,
            "card.button": button,
        }
        reason, rest, serial = run_taps_boot(binary, world, [OPEN_MENU, SYNC_ROW], conf=conf)
        if reason != "idle" or rest or "Newt restarting into" in serial:
            return f"reopen press {label}: bad exit reason={reason} rest={rest}"
        if last_page(serial) != ref_page:
            return f"reopen press {label}: page changed {last_page(serial)!r} != {ref_page!r}"
        if notice_text(world) != ref_notice:
            return f"reopen press {label}: notice lost {notice_text(world)!r} != {ref_notice!r}"
        if last_frame_crc(serial) != ref_crc:
            return f"reopen press {label}: final frame CRC diverged {last_frame_crc(serial)} != {ref_crc}"
    return None


def check_close_lost_fail_closed(binary: Path, base: Path, scratch: Path, port: int):
    """A failed SD close during Sync sets the boot-lifetime close_lost latch and must fail closed to HubReturn restart."""
    world = scratch / "close-lost"
    if world.exists():
        shutil.rmtree(world)
    shutil.copytree(base, world)
    conf = {
        "store.refuse": "card-close:/newt-sd/Newt/State/newt-hub.nhs",
        "store.refuse.after": 2,
        "hub.reply": "accepted",
        "hub.port": port,
        "hub.radio_seed": 90,
        "idle.settle_ms": 1500,
    }
    reason, rest, serial = run_taps_boot(binary, world, [OPEN_MENU, SYNC_ROW], conf=conf)
    if reason != "restart":
        return f"close_lost did not fail closed to restart: reason={reason}, rest={rest}\n{serial[-2000:]}"
    if "Fixture zeroize creds: creds_dropped=true" not in serial:
        return f"close_lost missed creds drop receipt\n{serial[-2000:]}"
    if "Fixture zeroize visit: pw_zero=true frame_zero=true unfenced=true can_return=false" not in serial:
        return f"close_lost missed fail-closed zeroize receipt\n{serial[-2000:]}"
    if pending(world) == 0:
        return "close_lost restarted without HubReturn magic"
    # Follow-up boot clears the boot-lifetime latch, reopens the page, and allows a clean 0-reboot Sync.
    (world / "fixture.conf").unlink(missing_ok=True)
    after_reason, after_rest, after_serial = run_taps_boot(
        binary, world, [OPEN_MENU, SYNC_ROW], boot_kind="software",
        conf={"hub.reply": "accepted", "hub.port": port, "hub.radio_seed": 90, "idle.settle_ms": 1500},
    )
    if after_reason != "idle" or after_rest or "Newt restarting into" in after_serial:
        return f"close_lost follow-up Sync failed: {after_reason}, {after_rest}\n{after_serial[-2000:]}"
    if notice_text(world) != "Your reading is synced.":
        return f"close_lost follow-up Sync wrong notice: {notice_text(world)!r}"
    return None


def check_teardown_matrix(binary: Path, base: Path, scratch: Path, port: int):
    """Verify exact Wi-Fi teardown sequence on clean return and fail-closed restart on every dirty fault."""
    before_creds = snapshot(base, CREDENTIALS)
    progress = [p.relative_to(base) for p in (base / "card/Newt/State").glob("nb*.nrs")]
    before_prog = snapshot(base, progress)
    expected_page = None

    for fault in ("", "wipe", "stop", "deinit", "fence", "netif", "loop", "init", "disconnect"):
        world = scratch / f"teardown-{fault or 'clean'}"
        if world.exists():
            shutil.rmtree(world)
        shutil.copytree(base, world)
        join = "timeout" if fault == "disconnect" else "connected"
        conf = {
            "wifi.fail": fault,
            "wifi.join": join,
            "update.trace": 1,
            "hub.reply": "accepted",
            "hub.port": port,
            "hub.radio_seed": 90,
            "idle.settle_ms": 1500,
        }
        tail = [preview_driver.WAIT_MINUTE] if join == "timeout" else []
        reason, rest, serial = run_taps_boot(binary, world, [OPEN_MENU, SYNC_ROW, *tail], conf=conf)
        trace = (world / "update-trace.txt").read_text().splitlines()
        if [line for line in trace if line.startswith("console ")] != ["console withhold"]:
            return f"{fault}: A4 Hub boot did not keep console closed: {trace}"
        steps = [line for line in trace if line.startswith("wifi ")]
        if fault != "init" and steps[:6] != [
            "wifi configure", "wifi wipe", "wifi stop", "wifi deinit", "wifi destroy", "wifi delete",
        ]:
            return f"{fault}: station teardown out of order: {steps}"
        if snapshot(world, CREDENTIALS) != before_creds:
            return f"{fault}: credentials changed"
        if snapshot(world, progress) != before_prog:
            return f"{fault}: progress changed"
        if fault:
            if reason != "restart":
                return f"continued in-process after dirty {fault}: reason={reason}\n{serial[-2000:]}"
            if "Fixture zeroize creds: creds_dropped=true" not in serial:
                return f"dirty {fault} missed creds zeroize receipt\n{serial[-2000:]}"
            if "Fixture zeroize visit: pw_zero=true frame_zero=true " not in serial or " can_return=false" not in serial:
                return f"dirty {fault} missed visit zeroize/fail-closed receipt\n{serial[-2000:]}"
            if fault in ("deinit", "fence") and "unfenced=false" not in serial:
                return f"dirty {fault} unexpectedly lifted flash fence\n{serial[-2000:]}"
            if pending(world) == 0:
                return f"dirty {fault} restarted without HubReturn magic"
            # Verify the follow-up HubReturn boot reopens the saved page with the expected notice.
            after_reason, after_rest, after_serial = run_taps_boot(
                binary, world, [], boot_kind="software",
                conf={"hub.reply": "accepted", "hub.port": port, "hub.radio_seed": 90, "idle.settle_ms": 1500},
            )
            if after_reason != "idle" or after_rest:
                return f"dirty {fault} HubReturn follow-up did not settle: {after_reason}, {after_rest}\n{after_serial[-2000:]}"
            if expected_page is not None and last_page(after_serial) != expected_page:
                return f"dirty {fault} HubReturn lost page: {last_page(after_serial)} != {expected_page}"
            expected_notice = (
                "Sync didn't finish. Couldn't reach Newt Hub."
                if fault in ("init", "disconnect")
                else "Your reading is synced."
            )
            if notice_text(world) != expected_notice:
                return f"dirty {fault} HubReturn notice mismatch: {notice_text(world)!r} != {expected_notice!r}"
        else:
            if reason != "idle" or rest or "Newt restarting into" in serial:
                return f"clean teardown did not return in-process: reason={reason}, rest={rest}\n{serial[-2000:]}"
            if "Fixture zeroize creds: creds_dropped=true" not in serial or "pw_zero=true frame_zero=true unfenced=true can_return=true" not in serial or SCRUB_LINE not in serial:
                return f"clean teardown missed zeroize/unfenced/scrub receipt\n{serial[-2000:]}"
            expected_page = last_page(serial)
    return None


def check_x3_separate_boot_fallback(x3_binary: Path, scratch: Path):
    """Verify X3 continues to route UpdateModeRequest::HubSync through separate-boot restart."""
    world = scratch / "x3-fallback"
    world.mkdir(parents=True, exist_ok=True)
    preview_driver.world(x3_binary, world, preview_driver.parse([
        "--update", "check-latest", "--library-fixture", "empty", "--telemetry", "sample",
    ]))
    book_bytes = page_turn_fixtures.build_book("s")
    books = world / "card/Newt/Books"
    books.mkdir(exist_ok=True)
    (books / "lantern-sync.epub").write_bytes(book_bytes)
    hub_preview.seed(world, book_bytes)
    preview_driver.write_conf(world, {"idle.settle_ms": 1500})
    # Open book on X3 (Confirm on Home -> Books -> Confirm on book), turn page, open menu, select Sync (row 6).
    reason, rest = rust_preview.boot(
        x3_binary, world, [CONFIRM, CONFIRM, RIGHT, preview_driver.WAIT_MINUTE, CONFIRM, *([RIGHT] * 6), CONFIRM], "power-on",
    )
    serial = log_text(world)
    assert reason == "restart" and not rest, f"X3 HubSync did not restart: {reason}, {rest}\n{serial[-2000:]}"
    assert "Newt restarting into Hub sync" in serial, serial[-2000:]
    assert pending(world) == SYNC, f"X3 did not write HUB_SYNC_MAGIC: {pending(world):#x}"
    print("PASS X3 routes UpdateModeRequest::HubSync through separate-boot fallback", flush=True)


def run_negative_controls(base: Path, scratch: Path, port: int):
    """Prove every security, zeroization, teardown, and in-process invariant fails closed when broken."""
    with rust_preview.dependency_control_batch(a4=True) as build:
        # 1. Omitting credentials wipe after join must be caught.
        no_creds_wipe = build([
            *OBSERVERS,
            ("hub_sync.rs", "        wipe(&mut credentials);\n        mode.wipe_password();", "        mode.wipe_password();"),
        ], dependencies=[OBSERVE_NOTICE])
        w = scratch / "ctrl-no-creds-wipe"
        shutil.copytree(base, w)
        _, _, serial = run_taps_boot(
            no_creds_wipe, w, [OPEN_MENU, SYNC_ROW],
            conf={"hub.reply": "accepted", "hub.port": port, "hub.radio_seed": 90, "idle.settle_ms": 1500},
        )
        assert "creds_dropped=false" in serial, f"no-creds-wipe control not caught\n{serial[-2000:]}"
        print("PASS negative control: missing credentials wipe is caught", flush=True)

        # 2. Omitting password wipe on early pre-join error path must be caught (with secured Wi-Fi password).
        no_early_pw_wipe = build([
            *OBSERVERS,
            ("hub_sync.rs", "            password.clear(&Wipe);", "            let _ = &password;"),
        ], dependencies=[OBSERVE_NOTICE])
        w = scratch / "ctrl-no-early-pw-wipe"
        shutil.copytree(base, w)
        (w / "nvs/newt_hub/key").unlink()
        _, _, serial = run_taps_boot(
            no_early_pw_wipe, w, [OPEN_MENU, SYNC_ROW],
            conf={"hub.reply": "accepted", "hub.port": port, "idle.settle_ms": 1500},
        )
        assert "pw_zero=false" in serial, f"no-early-pw-wipe control not caught\n{serial[-2000:]}"
        print("PASS negative control: missing early-error Wi-Fi password wipe is caught", flush=True)

        # 3. Omitting logical frame wipe on Visit exit must be caught.
        no_frame_wipe = build([
            *OBSERVERS,
            ("hub_sync.rs", "        Wipe.wipe(frame);", "        let _ = &frame;"),
        ], dependencies=[OBSERVE_NOTICE])
        w = scratch / "ctrl-no-frame-wipe"
        shutil.copytree(base, w)
        _, _, serial = run_taps_boot(
            no_frame_wipe, w, [OPEN_MENU, SYNC_ROW],
            conf={"hub.reply": "accepted", "hub.port": port, "hub.radio_seed": 90, "idle.settle_ms": 1500},
        )
        assert "frame_zero=false" in serial, f"no-frame-wipe control not caught\n{serial[-2000:]}"
        print("PASS negative control: missing logical frame wipe is caught", flush=True)

        # 4. Skipping teardown audit check in hub_sync.rs must be caught by dirty teardown matrix.
        skip_audit = build([
            *OBSERVERS,
            ("hub_sync.rs",
             "    let can_return = clean\n"
             "        && logical.is_some()\n"
             "        && !newt_native_io::close_lost()\n"
             "        && sdk.exit_action() == newt_c3_board::wifi_session::ExitAction::ReturnInPlace;",
             "    let _ = clean;\n    let can_return = true;"),
        ], dependencies=[OBSERVE_NOTICE])
        failure = check_teardown_matrix(skip_audit, base, scratch / "ctrl-skip-audit", port)
        assert failure and "continued in-process after dirty" in failure, f"skip-audit control survived: {failure}"
        print("PASS negative control: bypassing teardown audit is caught", flush=True)

        # 5. Skipping Wi-Fi driver config wipe in update_radio/join.rs must be caught by wifi.fail=wipe.
        skip_driver_wipe = build([
            *OBSERVERS,
            ("update_radio/join.rs", "report.run.ok(ports.clear_driver_config())", "true"),
        ], dependencies=[OBSERVE_NOTICE])
        failure = check_teardown_matrix(skip_driver_wipe, base, scratch / "ctrl-skip-driver-wipe", port)
        assert failure and ("station teardown out of order" in failure or "wipe" in failure), (
            f"skip-driver-wipe control survived: {failure}"
        )
        print("PASS negative control: missing driver config wipe is caught", flush=True)

        # 6. Disabling hub_sync_in_process() must be caught (causes restart instead of 0-reboot).
        no_inproc = build([
            *OBSERVERS,
            ("update_entry.rs",
             "    newt_c3_board::wifi_session::IN_PROCESS && !cfg!(feature = \"sim-hub-provision\")",
             "    false"),
        ], dependencies=[OBSERVE_NOTICE])
        w = scratch / "ctrl-no-inproc"
        shutil.copytree(base, w)
        reason, _, serial = run_taps_boot(
            no_inproc, w, [OPEN_MENU, SYNC_ROW],
            conf={"hub.reply": "accepted", "hub.port": port, "hub.radio_seed": 90, "idle.settle_ms": 1500},
        )
        assert reason == "restart" and "Newt restarting into Hub sync" in serial, (reason, serial[-1500:])
        print("PASS negative control: disabling in-process gate falls back to reboot and is caught", flush=True)

        # 7. Omitting ui.home_unseen = true before finish_hub_sync lets reopen-window presses dismiss the result.
        no_home_unseen = build([
            *OBSERVERS,
            ("app_runtime/run_loop.rs",
             "                    // Match separate-boot HubReturn: ignore non-Power presses queued while\n"
             "                    // the Syncing card stays on glass during SD remount and book reopen.\n"
             "                    ui.home_unseen = true;",
             "                    let _ = &ui.home_unseen;"),
        ], dependencies=[OBSERVE_NOTICE])
        failure = check_reopen_stale_input_ignored(no_home_unseen, base, scratch / "ctrl-no-home-unseen", port)
        assert failure and "reopen press" in failure, f"no-home-unseen control survived: {failure}"
        print("PASS negative control: omitting home_unseen during reopen lets stale presses dismiss result and is caught", flush=True)

        # 8a. Omitting scrub_visit_stack() call (with observer active!) reports wiped=0 and is caught.
        no_scrub_call = build([
            *OBSERVERS,
            ("hub_sync.rs", "    scrub_visit_stack();", "    let _ = ();"),
        ], dependencies=[OBSERVE_NOTICE])
        w = scratch / "ctrl-no-scrub-call"
        shutil.copytree(base, w)
        _, _, serial = run_taps_boot(
            no_scrub_call, w, [OPEN_MENU, SYNC_ROW],
            conf={"hub.reply": "accepted", "hub.port": port, "hub.radio_seed": 90, "idle.settle_ms": 1500},
        )
        assert "Fixture stack scrub: wiped=0" in serial and SCRUB_LINE not in serial, f"no-scrub-call control not caught\n{serial[-2000:]}"
        print("PASS negative control: omitting post-visit stack scrub call reports wiped=0 and is caught", flush=True)

        # 8b. Shrinking SCRUB_BYTES below 12 KiB (with observer active!) reports wiped=4096 and is caught.
        shrunk_scrub = build([
            *OBSERVERS,
            ("hub_sync.rs", "    const SCRUB_BYTES: usize = 12 * 1024;", "    const SCRUB_BYTES: usize = 4 * 1024;"),
        ], dependencies=[OBSERVE_NOTICE])
        w = scratch / "ctrl-shrunk-scrub"
        shutil.copytree(base, w)
        _, _, serial = run_taps_boot(
            shrunk_scrub, w, [OPEN_MENU, SYNC_ROW],
            conf={"hub.reply": "accepted", "hub.port": port, "hub.radio_seed": 90, "idle.settle_ms": 1500},
        )
        assert "Fixture stack scrub: wiped=4096" in serial and SCRUB_LINE not in serial, f"shrunk-scrub control not caught\n{serial[-2000:]}"
        print("PASS negative control: shrinking SCRUB_BYTES to 4 KiB reports wiped=4096 and is caught", flush=True)

        # 8c. Omitting Wipe.wipe(&mut stack) leaves 0xA5 sentinel intact -> reports wiped=0 and is caught.
        no_scrub_wipe = build([
            *OBSERVERS,
            ("hub_sync.rs", "    Wipe.wipe(&mut stack);", "    let _ = &mut stack;"),
        ], dependencies=[OBSERVE_NOTICE])
        w = scratch / "ctrl-no-scrub-wipe"
        shutil.copytree(base, w)
        _, _, serial = run_taps_boot(
            no_scrub_wipe, w, [OPEN_MENU, SYNC_ROW],
            conf={"hub.reply": "accepted", "hub.port": port, "hub.radio_seed": 90, "idle.settle_ms": 1500},
        )
        assert "Fixture stack scrub: wiped=0" in serial and SCRUB_LINE not in serial, f"no-scrub-wipe control not caught\n{serial[-2000:]}"
        print("PASS negative control: omitting volatile wipe inside scrub_visit_stack leaves 0xA5 sentinel and is caught", flush=True)

        # 8d. Omitting !newt_native_io::close_lost() lets a latched SD close failure return in-process and is caught.
        no_close_lost = build([
            *OBSERVERS,
            ("hub_sync.rs", "        && !newt_native_io::close_lost()\n", ""),
        ], dependencies=[OBSERVE_NOTICE])
        failure = check_close_lost_fail_closed(no_close_lost, base, scratch / "ctrl-no-close-lost", port)
        assert failure and "did not fail closed to restart" in failure, f"no-close-lost control survived: {failure}"
        print("PASS negative control: omitting close_lost check returns in-process with stuck latch and is caught", flush=True)

        # 9. In-process status-gate refusal inside hub_sync::run_visit (Status::Off -> SetupNeeded, 0 reboots, frame wiped + stack scrubbed).
        status_off = build([
            *OBSERVERS,
            ("hub_sync.rs",
             "    let status = state.hub_status(&mut ui.bus.board);",
             "    let status = Status::Off;"),
        ], dependencies=[OBSERVE_NOTICE])
        w = scratch / "ctrl-visit-status-off"
        shutil.copytree(base, w)
        reason, rest, serial = run_taps_boot(
            status_off, w, [OPEN_MENU, SYNC_ROW],
            conf={"hub.reply": "accepted", "hub.port": port, "idle.settle_ms": 1500},
        )
        assert reason == "idle" and not rest and "Newt restarting into" not in serial, (reason, rest, serial[-2000:])
        assert "Newt Hub boot: status off" in serial, serial[-2000:]
        assert "Fixture zeroize visit: pw_zero=true frame_zero=true unfenced=true can_return=true" in serial, serial[-2000:]
        assert SCRUB_LINE in serial, serial[-2000:]
        assert notice_text(w), "expected SetupNeeded notice from run_visit status gate"
        print("PASS in-process run_visit status-gate refusal (Status::Off -> SetupNeeded, 0 reboots, frame wiped + 12 KiB stack scrubbed)", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--hub-server", type=Path, required=True, help="pinned SQLite newt-hub server binary")
    parser.add_argument("--negative-controls", action="store_true")
    args = parser.parse_args()
    server = args.hub_server.resolve(strict=True)

    # Build A4 Hub preview first so control batches inherit the exact current firmware sources.
    hub_preview.build(a4=True, build_date="2026-12-01")
    with rust_preview.dependency_control_batch(a4=True) as build:
        observed = build(OBSERVERS, dependencies=[OBSERVE_NOTICE])
        old_offer = build([*OBSERVERS, FORCE_OLD_OFFER], dependencies=[OBSERVE_NOTICE])
        with host_common.native_fixture_root() as scratch:
            server_dir = scratch / "server"
            with local_hub(server, server_dir) as (upstream, invite, db):
                with relay(upstream, server_dir / "ca.pem", db) as (port, choose, events, _):
                    base = scratch / "enrolled-secured"
                    prepare_enrolled_world(observed, base, port, invite, secured_wifi=True)
                    directory = stats_id(db)
                    check_synced_and_repeat(observed, base, scratch, port, events)
                    check_unreachable_timeout_and_retry(observed, base, scratch, port, choose, events, db, directory)
                    check_wifi_needed_setup_needed_and_early_zeroize(observed, base, scratch, port)
                    reopen_failure = check_reopen_stale_input_ignored(observed, base, scratch, port)
                    assert reopen_failure is None, reopen_failure
                    print("PASS A4 0-reboot reopen ignores stale Back/Confirm/Right presses (matches HubReturn)", flush=True)
                    close_failure = check_close_lost_fail_closed(observed, base, scratch, port)
                    assert close_failure is None, close_failure
                    print("PASS A4 SD close_lost during Sync fails closed to HubReturn restart and recovers", flush=True)
                    failure = check_teardown_matrix(observed, base, scratch, port)
                    assert failure is None, failure
                    print("PASS A4 teardown matrix: clean in-process return + fail-closed restart, zeroize, and HubReturn recovery on all 8 dirty faults", flush=True)
                    if args.negative_controls:
                        run_negative_controls(base, scratch, port)
            check_offers(observed, old_offer, server, scratch)

    x3_binary = hub_preview.build(a4=False, build_date="2026-12-01")
    with host_common.native_fixture_root() as scratch:
        check_x3_separate_boot_fallback(x3_binary, scratch)


if __name__ == "__main__":
    main()
