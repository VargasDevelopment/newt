#!/usr/bin/env python3
"""Virtual A4 PCF8563 clock and ESP32-S3 Update mode qualification.

Runs the real A4 firmware compiled for the host over the deterministic PCF8563
register fake (tests/a4_i2c/owner_test.cpp) and host partition/radio/HTTPS
fakes. Covers PCF8563 CLKOUT disable, calendar read/write, VL/STOP/TEST/BCD
refusal, UTC/12h/24h/timezone/day-boundary display, A4 Update mode entry,
wrong-target X3 refusal (card and online format-1/format-2), valid A4 format-2
download/install, HTTP Date -> PCF8563 write/read-back/recovery, clean
cancel/return to Settings, and both verified tables' install limits: a Newt image
of exactly the usable bytes installs; one byte or one image block over, or any
other partition table, is refused before a write.

These are Virtual A4 host facts only; physical RF, TLS, and PCF8563 battery
retention remain hardware checks.
"""
import argparse
from datetime import datetime, timezone
import hashlib
from pathlib import Path
import re
import struct
import sys
import tempfile

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / "tools"), str(ROOT / "rust/host/preview")]
from a4_confirm_row_test import screen, taps_only
from a4_developer_unlock_test import UNLOCK, UNLOCK_TAPS, keys_and_taps
from a4_touch_journey_test import SETTINGS_Y, panel_tap
from device_profiles import A4, REGISTRY, X3, partition_table  # noqa: E402
from gate_tier import negative_controls  # noqa: E402
import host_common  # noqa: E402
import preview_driver  # noqa: E402
from preview_driver import pcf8563  # noqa: E402
import rust_preview  # noqa: E402
import update_fixtures  # noqa: E402

BACK, CONFIRM, LEFT, RIGHT, UP, DOWN = 0, 1, 2, 3, 4, 5
READY, UNREACHABLE, NO_RELEASE, WRONG_FILE, WRONG_DEVICE = 3, 7, 8, 9, 14  # OnlineCheck::diagnostic_code
# Settings rows: Time zone (0), Time format (1), ..., Update (5), Wi-Fi (6).
def settings_row(row):
    return [DOWN, DOWN, CONFIRM, *[DOWN] * row]
OPEN_UPDATE = update_fixtures.open_update(a4=True)
CHECK_ONLINE = [*OPEN_UPDATE, CONFIRM]
# In Wi-Fi networks: open "Tower 7" is the fifth listed network.
SAVE_OPEN_NETWORK = update_fixtures.save_open_network(a4=True)

CONTROLS = (
    ("404-date", "update_https.rs",
     "if opened && !self.answered {", "if opened && head.status != 404 && !self.answered {"),
    ("network-clock-write", "update_network_clock.rs",
     "    #[cfg(feature = \"a4\")]\n    if !board.write_clock_registers(0, &registers) { return report; }",
     "    #[cfg(feature = \"a4\")]\n    { let _ = &registers; return report; }"),
    ("network-clock-readback", "update_network_clock.rs",
     "    if !snapshot.complete || !clock_matches(&snapshot.raw, report.utc) { return report; }",
     "    if !snapshot.complete { return report; }"),
    ("network-clock-vl-recovery", "update_network_clock.rs",
     "    #[cfg(not(feature = \"a4\"))]\n    if !snapshot.complete { return report; }",
     "    if !snapshot.complete { return report; }"),
    ("update-entry-gate", "update_entry.rs",
     "            ports.schedule(page);", "            let _ = page;"),
    ("inserted-card-channel", "update_ui/visit.rs",
     "&& state.restore_clock(&mut home.bus.board, &mut home.clock)", ""),
)

# Each breaks one install limit, so only check_install_limits reruns:
# (name, firmware edits, dependency edits under rust/).
LIMIT_CONTROLS = (
    ("table-guard", [("update_install.rs", "        if !self.partitions.table_is_current(bytes) { return 0; }\n", "")], []),
    ("factory-only-scan", [], [("core/src/update_card.rs", "CURRENT.largest_slot_bytes()", "CURRENT.layouts[0].bytes")]),
    ("slot-geometry", [], [("salamander/board/image.rs", "layout.bytes == slot_bytes", "slot_bytes > 0")]),
    # Without the Newt cap only the physical slot limits a card offer.
    ("usable-cap", [], [("core/src/slot_installer.rs",
                         "if (newt && manifest.size > USABLE_SLOT_BYTES) || manifest.size > slot_bytes",
                         "if manifest.size > slot_bytes")]),
)


def target_image(profile, version, project="Newt", total=None):
    """Valid ESP app image with the target chip and, for Newt, its mark: small,
    or exactly `total` bytes (whole images end on 16-byte boundaries)."""
    data = bytearray(512 if total is None else total - 72)
    data[0:4] = struct.pack("<I", 0xabcd5432)
    data[16:16 + len(version)] = version.encode()
    data[48:48 + len(project)] = project.encode()
    if project == "Newt":
        data[256:272] = profile.mark
        data[272:272 + len(version)] = version.encode()
        data[296:308] = update_fixtures.BUILD.encode()
    header = (bytes([0xe9, 1, 2, 0x20]) + struct.pack("<I", 0x42000000) + bytes(4)
              + struct.pack("<H", profile.chip_id) + bytes(9) + b"\x01")
    body = header + struct.pack("<II", 0x3c000020, len(data)) + bytes(data)
    checksum = 0xef
    for byte in data:
        checksum ^= byte
    tail = bytearray((len(body) // 16 + 1) * 16 - len(body))
    tail[-1] = checksum
    body += bytes(tail)
    return body + hashlib.sha256(body).digest()


def target_manifest(profile, version, payload, *, fmt=2):
    tag = "" if fmt == 1 else f"target={profile.id}\n"
    return (f"format=newt-update-{fmt}\nkind=newt\n{tag}version={version}\n"
            f"build={update_fixtures.BUILD}\nsize={len(payload)}\n"
            f"sha256={hashlib.sha256(payload).hexdigest()}\n").encode()


def write_http_release(world, profile, version, *, fmt=2, channel="stable", request_profile=A4,
                       date_header="Mon, 15 Feb 2027 12:34:56 GMT"):
    payload = target_image(profile, version)
    manifest = target_manifest(profile, version, payload, fmt=fmt)
    responses = world / "http"
    responses.mkdir(exist_ok=True)
    header = f"200\nDate: {date_header}\n\n".encode()
    pointer = update_fixtures.pointer_url(request_profile.id, channel)
    asset = update_fixtures.image_url(version, request_profile.id)
    for url, body in ((pointer, manifest), (asset, payload)):
        (responses / update_fixtures.http_name(url)).write_bytes(header + body)
    return payload, manifest


def retained_update(world, *, wifi=False):
    """An existing one-shot request in the 35-word SD resume region after 17 sleep words."""
    words = [0] * 54
    words[18] = 0x5744574E if wifi else 0x5544574E
    words[51] = words[18] ^ 0xFFFFFFFF
    (world / "retained.bin").write_bytes(struct.pack("<54I", *words))


def write_a4_world(world, *, with_network=False, binary=None, extra_conf=None):
    """Initialize a Virtual A4 world with A4 partitions and a finished Quick Start."""
    partitions = world / "partitions"
    partitions.mkdir(parents=True, exist_ok=True)
    (partitions / "app0.bin").write_bytes(target_image(A4, update_fixtures.RUNNING))
    (partitions / "app1.bin").unlink(missing_ok=True)
    (partitions / "otadata.bin").write_bytes(update_fixtures.otadata((1, update_fixtures.STATE_VALID)))
    (world / "card/Newt/State").mkdir(parents=True, exist_ok=True)
    (world / "card/Newt/Update").mkdir(parents=True, exist_ok=True)
    conf = {
        "wifi.networks": ";".join(f"{r},{o},{n}" for r, o, n in update_fixtures.NETWORKS),
        "wifi.first": "7",
    }
    if extra_conf:
        conf.update(extra_conf)
    (world / "fixture.conf").write_text("".join(f"{k}={v}\n" for k, v in conf.items()))
    if binary is not None:
        rust_preview.run(binary, world, preview_driver.SKIP_QUICK_START)
        if with_network:
            rust_preview.run(binary, world, SAVE_OPEN_NETWORK)


def boot_clock_line(log):
    lines = [line for line in log.splitlines() if line.startswith("CLOCK reason=boot ")]
    return lines[-1] if lines else ""


def system_clock_line(log):
    return next((line for line in reversed(log.splitlines()) if line.startswith("CLOCK reason=system ")), "")


def network_clock_line(log):
    lines = [line for line in log.splitlines() if line.startswith("CLOCK reason=network ")]
    return lines[-1] if lines else ""


def online_result(log):
    lines = [line for line in log.splitlines() if line.startswith("Newt update online: result ")]
    return int(lines[-1].split()[4].rstrip(",")) if lines else None


def check_clock_display_and_refusals(binary):
    """PCF8563 CLKOUT disable, UTC/12h/24h/timezone/day-boundary, and invalid refusals."""
    with tempfile.TemporaryDirectory(prefix="a4-clock-") as scratch:
        world = Path(scratch)
        write_a4_world(world, binary=binary)

        # 1. Valid PCF8563 time with POR CLKOUT=0x80: boot disables CLKOUT and shows 23:30 UTC.
        (world / "pcf8563.bin").write_bytes(pcf8563(2026, 11, 20, 23, 30, 15, clkout=0x80))
        frames_24h, log = rust_preview.run(binary, world, [])
        regs = (world / "pcf8563.bin").read_bytes()
        if regs[0x0d] != 0x00:
            return f"boot did not disable PCF8563 CLKOUT (0x0d={regs[0x0d]:#x})"
        line = boot_clock_line(log)
        if "read=1 osf=0 valid=1" not in line or "zone=utc format=24h local=23:30" not in line:
            return f"UTC 24h clock read failed: {line!r}"

        # 2. Switch clock format to 12h (Settings row 1) and verify distinct Home render + cold restore.
        rust_preview.run(binary, world, [*settings_row(1), CONFIRM, BACK])
        frames_12h, log = rust_preview.run(binary, world, [])
        line = boot_clock_line(log)
        if "valid=1" not in line or "zone=utc format=12h local=23:30" not in line:
            return f"UTC 12h clock read failed: {line!r}"
        if frames_12h[-1] == frames_24h[-1]:
            return "12h and 24h Home frames rendered identically for 23:30"

        # 3. Select US Pacific (UTC-8 in Nov -> 15:30) and Japan/Korea (UTC+9 -> next day 08:30).
        # TimeZone enum order: 0 Utc, 3 UsPacific, 13 JapanKorea.
        rust_preview.run(binary, world, [*settings_row(0), CONFIRM, *[DOWN] * 3, CONFIRM, BACK])
        frames_pacific, log = rust_preview.run(binary, world, [])
        line = boot_clock_line(log)
        if "zone=us-pacific format=12h local=15:30" not in line:
            return f"US Pacific timezone conversion failed: {line!r}"
        # Day boundary backward: 2026-11-20 02:30 UTC -> 2026-11-19 18:30 US Pacific.
        (world / "pcf8563.bin").write_bytes(pcf8563(2026, 11, 20, 2, 30, 0, clkout=0x00))
        _, log = rust_preview.run(binary, world, [])
        line = boot_clock_line(log)
        if "zone=us-pacific format=12h local=18:30" not in line:
            return f"backward day-boundary timezone conversion failed: {line!r}"

        # Day boundary forward: 2026-11-20 23:30 UTC -> 2026-11-21 08:30 Japan/Korea.
        (world / "pcf8563.bin").write_bytes(pcf8563(2026, 11, 20, 23, 30, 0, clkout=0x00))
        rust_preview.run(binary, world, [*settings_row(0), CONFIRM, *[DOWN] * 10, CONFIRM, BACK])
        frames_japan, log = rust_preview.run(binary, world, [])
        line = boot_clock_line(log)
        if "zone=japan-korea format=12h local=08:30" not in line:
            return f"forward day-boundary timezone conversion failed: {line!r}"
        if frames_japan[-1] == frames_pacific[-1]:
            return "Japan/Korea and Pacific Home frames rendered identically"

        # 4. Invalid clock refusals: VL=1, STOP=1, TEST1=1, bad BCD, 1996 century, absent chip.
        invalid_cases = [
            ("vl", pcf8563(2026, 11, 20, 12, 0, 0, vl=True), None),
            ("stop", pcf8563(2026, 11, 20, 12, 0, 0, control1=0x20), None),
            ("test1", pcf8563(2026, 11, 20, 12, 0, 0, control1=0x80), None),
            ("bad-bcd", bytes([0, 0, 0x0a, 0x30, 0x12, 0x20, 4, 0x11, 0x26, 0, 0, 0, 0, 0, 0, 0]), None),
            ("century-1900", pcf8563(1996, 2, 29, 12, 0, 0), None),
            ("absent", pcf8563(2026, 11, 20, 12, 0, 0), "absent"),
        ]
        for label, raw, clock_fault in invalid_cases:
            (world / "pcf8563.bin").write_bytes(raw)
            conf = {"a4.clock": clock_fault} if clock_fault else {}
            (world / "fixture.conf").write_text("".join(f"{k}={v}\n" for k, v in conf.items()))
            frames_bad, log = rust_preview.run(binary, world, [])
            line = boot_clock_line(log)
            if "read=0 osf=-1 valid=0" not in line or "local=--:--" not in line:
                return f"invalid PCF8563 case {label!r} was not refused: {line!r}"
            if frames_bad[-1] == frames_japan[-1]:
                return f"invalid PCF8563 case {label!r} rendered like a valid clock"


def check_update_mode_and_network_clock(binary):
    """A4 Update mode entry, X3 refusal, A4 accept/install, HTTP Date -> PCF8563, cancel."""
    # 1. Enter Update mode and cleanly cancel back to Settings with zero flash writes.
    with tempfile.TemporaryDirectory(prefix="a4-update-cancel-") as scratch:
        world = Path(scratch)
        write_a4_world(world, binary=binary)
        before_ota = (world / "partitions/otadata.bin").read_bytes()
        _, log = rust_preview.run(binary, world, [*OPEN_UPDATE, BACK])
        if "Newt update mode start:" not in log:
            return "Settings -> Update did not enter Update mode on A4"
        if "Newt restarting" in log:
            return "Back from Update restarted instead of resuming Settings"
        receipt = (world / "receipt.txt").read_text()
        if not re.search(r"^STATUS screen=2 ", receipt, re.MULTILINE):
            return f"return from Update mode did not land on Settings: {receipt!r}"
        if (world / "partitions/otadata.bin").read_bytes() != before_ota or (world / "partitions/app1.bin").exists():
            return "cancelled Update visit modified flash"

    # 2. Card offer: wrong-target X3 manifests (format-1 legacy and format-2 target=xteink-x3) refused.
    for fmt in (1, 2):
        with tempfile.TemporaryDirectory(prefix=f"a4-card-x3-f{fmt}-") as scratch:
            world = Path(scratch)
            write_a4_world(world, binary=binary)
            x3_bin = target_image(X3, update_fixtures.NEWER)
            (world / "card/Newt/Update/newt.bin").write_bytes(x3_bin)
            (world / "card/Newt/Update/newt.manifest").write_bytes(
                target_manifest(X3, update_fixtures.NEWER, x3_bin, fmt=fmt)
            )
            before_ota = (world / "partitions/otadata.bin").read_bytes()
            _, log = rust_preview.run(binary, world, [*OPEN_UPDATE, CONFIRM, CONFIRM, BACK])
            if "Newt restarting into the new Newt" in log:
                return f"A4 accepted X3 card offer (format {fmt})"
            if (world / "partitions/app1.bin").exists() or (world / "partitions/otadata.bin").read_bytes() != before_ota:
                return f"refused X3 card offer (format {fmt}) modified flash"

    # Insert the card after "No card found". Only its chosen channel has a release.
    with host_common.native_fixture_root() as world:
        write_a4_world(world, binary=binary, with_network=True)
        keys_and_taps(binary, world, [*UNLOCK, CONFIRM], UNLOCK_TAPS)
        write_http_release(world, A4, update_fixtures.TEST_BUILD, channel="test")
        preview_driver.write_conf(world, {"card.insert-at": len(OPEN_UPDATE) + 1})
        frames, log = rust_preview.run(binary, world, [*OPEN_UPDATE, BACK, CONFIRM, CONFIRM])
        if len(frames) != 1 or online_result(log) != READY or "join 1," not in log:
            return "A4 did not use the inserted card's Test builds channel on reopening Update"

    # An unpublished channel still has an authenticated Date. These are
    # whole SDK events, including a field larger than one HTTP receive buffer.
    with tempfile.TemporaryDirectory(prefix="a4-clock-no-release-") as scratch:
        world = Path(scratch)
        write_a4_world(world, with_network=True, binary=binary)
        initial = pcf8563(2020, 1, 1, 0, 0, 0, control1=0x20, vl=True, clkout=0)
        (world / "pcf8563.bin").write_bytes(initial)
        _, log = rust_preview.run(binary, world, [*CHECK_ONLINE, BACK, BACK])
        if online_result(log) != UNREACHABLE or "result=no-date" not in network_clock_line(log):
            return "no HTTPS response should leave the clock unset"
        if (world / "pcf8563.bin").read_bytes() != initial:
            return "an unreachable server changed the clock"
        responses = world / "http"
        responses.mkdir(exist_ok=True)
        pointer = update_fixtures.pointer_url(A4.id, "stable")
        (responses / update_fixtures.http_name(pointer)).write_bytes(
            b"404\nContent-Security-Policy: " + b"x" * 1100 +
            b"\ndate: Mon, 15 Feb 2027 12:34:56 GMT\n\n" + b"y" * 1118)
        _, log = rust_preview.run(binary, world, [*CHECK_ONLINE, BACK, BACK])
        if online_result(log) != NO_RELEASE or "result=written" not in network_clock_line(log):
            return "404 with Date did not set the clock and report NoRelease"
        if "Newt restarting" in log or "local=12:34" not in system_clock_line(log) or (world / "card/Newt/Update/newt.bin").exists():
            return "404 did not return to Settings with a synced clock and no download"

    # 3. Online Check: X3 format-2 manifest -> WrongDevice (code 14), PLUS HTTP Date syncs PCF8563
    #    from VL=1 & STOP=1 -> clears VL/STOP, disables CLKOUT, persists, and Home displays 12:34!
    with tempfile.TemporaryDirectory(prefix="a4-online-x3-and-clock-") as scratch:
        world = Path(scratch)
        write_a4_world(world, with_network=True, binary=binary)
        (world / "pcf8563.bin").write_bytes(pcf8563(2020, 1, 1, 0, 0, 0, control1=0x20, vl=True, clkout=0x80))
        write_http_release(world, X3, update_fixtures.NEWER, fmt=2,
                           date_header="Mon, 15 Feb 2027 12:34:56 GMT")
        _, log = rust_preview.run(binary, world, [*CHECK_ONLINE, BACK, BACK])
        if online_result(log) != WRONG_DEVICE:
            return f"A4 online check did not report WrongDevice for X3 format-2 release (got {online_result(log)})"
        if (world / "card/Newt/Update/newt.bin").exists():
            return "A4 downloaded a wrong-device X3 image"
        expected_utc = int(datetime(2027, 2, 15, 12, 34, 56, tzinfo=timezone.utc).timestamp())
        net_line = network_clock_line(log)
        if f"result=written utc={expected_utc}" not in net_line:
            return f"HTTP Date did not recover and write PCF8563: {net_line!r}"
        regs = (world / "pcf8563.bin").read_bytes()
        if regs[0x00] != 0x00 or (regs[0x02] & 0x80) != 0 or regs[0x0d] != 0x00:
            return f"PCF8563 control/VL/CLKOUT not clean after write: {regs.hex()}"
        if (regs[0x03], regs[0x04], regs[0x05], regs[0x07], regs[0x08]) != (0x34, 0x12, 0x15, 0x02, 0x27):
            return f"PCF8563 calendar bytes wrong after HTTP Date sync: {regs.hex()}"
        # Settings reads the updated PCF8563 on its first repaint.
        boot_line = system_clock_line(log)
        if "read=1 osf=0 valid=1" not in boot_line or "local=12:34" not in boot_line:
            return f"Settings did not display newly synced PCF8563 time: {boot_line!r}"

    # 3b. Online Check: format-1 pointer on online path is refused as WrongFile (code 9) with zero download.
    with tempfile.TemporaryDirectory(prefix="a4-online-fmt1-") as scratch:
        world = Path(scratch)
        write_a4_world(world, with_network=True, binary=binary)
        write_http_release(world, X3, update_fixtures.NEWER, fmt=1)
        _, log = rust_preview.run(binary, world, [*CHECK_ONLINE, BACK, BACK])
        if online_result(log) != WRONG_FILE:
            return f"A4 online check did not refuse format-1 pointer as WrongFile (got {online_result(log)})"
        if (world / "card/Newt/Update/newt.bin").exists():
            return "A4 downloaded an image from a format-1 online pointer"

    # 4. Network clock failure modes: write-fail, readback mismatch (from a valid
    #    stale calendar so clock_matches compares two valid times), and untrusted Date.
    for fault, initial, date_hdr, want in (
        ("write-fail", pcf8563(2020, 1, 1, 0, 0, 0, vl=True, clkout=0x00),
         "Mon, 15 Feb 2027 12:34:56 GMT", "result=not-written"),
        ("mismatch", pcf8563(2026, 11, 20, 10, 0, 0, clkout=0x00),
         "Mon, 15 Feb 2027 12:34:56 GMT", "result=mismatch"),
        (None, pcf8563(2020, 1, 1, 0, 0, 0, vl=True, clkout=0x00),
         "Wed, 31 Dec 2025 23:59:59 GMT", "result=untrusted"),
    ):
        with tempfile.TemporaryDirectory(prefix=f"a4-clock-fault-{want}-") as scratch:
            world = Path(scratch)
            write_a4_world(world, with_network=True, binary=binary)
            (world / "pcf8563.bin").write_bytes(initial)
            if fault:
                preview_driver.write_conf(world, {"a4.clock": fault})
            write_http_release(world, X3, update_fixtures.NEWER, fmt=2, date_header=date_hdr)
            _, log = rust_preview.run(binary, world, [*CHECK_ONLINE, BACK, BACK])
            net_line = network_clock_line(log)
            if want not in net_line:
                return f"expected {want!r} for fault={fault!r} date={date_hdr!r}, got {net_line!r}"
            if want == "result=untrusted" and (world / "pcf8563.bin").read_bytes() != initial:
                return "untrusted pre-floor HTTP Date modified PCF8563 registers"

    # 5. Online Check: valid A4 format-2 target manifest -> Ready (code 3), then Install writes app1.
    with tempfile.TemporaryDirectory(prefix="a4-online-accept-") as scratch:
        world = Path(scratch)
        write_a4_world(world, with_network=True, binary=binary)
        payload, _ = write_http_release(world, A4, update_fixtures.NEWER, fmt=2)
        _, log = rust_preview.run(binary, world, [*CHECK_ONLINE, CONFIRM])
        if online_result(log) != READY:
            return f"A4 online check did not accept valid A4 format-2 release (got {online_result(log)})"
        if log.count("Newt restarting") != 1 or "Newt restarting into the new Newt" not in log:
            return "A4 did not install accepted A4 format-2 release"
        app1 = (world / "partitions/app1.bin").read_bytes()
        if app1[:len(payload)] != payload:
            return "A4 installed payload differs from verified A4 release"
        if not rust_preview.other_slot_selected(world):
            return "A4 install did not select app1 in otadata"

    # 6. Raw-touch Update journey on A4 (zero button codes): Home -> Settings -> Update ->
    #    on-screen Back -> Settings, then Home -> Settings -> Update -> Check -> Install.
    with tempfile.TemporaryDirectory(prefix="a4-touch-update-") as scratch:
        world = Path(scratch)
        write_a4_world(world, with_network=True, binary=binary)
        # The A4 page's title band holds Back at x=24..128, y=88..152.
        cancel_taps = (
            panel_tap(440, 660),  # Home: Settings dock tile
            panel_tap(220, SETTINGS_Y["Update"]),
            panel_tap(110, 126),  # Update: on-screen Back button
        )
        (world / "touch.txt").write_text("".join(f"{x} {y} {ms}\n" for x, y, ms in cancel_taps))
        _, log = rust_preview.run(binary, world, list(range(10, 10 + len(cancel_taps))))
        if "Newt update mode start:" not in log:
            return "raw touch Settings -> Update did not enter Update mode"
        if "Newt restarting" in log:
            return "raw touch on-screen Back restarted the device"
        receipt = (world / "receipt.txt").read_text()
        if not re.search(r"^STATUS screen=2 ", receipt, re.MULTILINE):
            return f"raw touch return from Update did not land on Settings: {receipt!r}"

        payload, _ = write_http_release(world, A4, update_fixtures.NEWER, fmt=2)
        install_taps = (
            panel_tap(440, 660),  # Home: Settings dock tile
            panel_tap(220, SETTINGS_Y["Update"]),
            panel_tap(220, 188),  # Update: Check for updates (row 0)
            panel_tap(220, 188),  # Update: Newt <newer> (row 0) -> Install
        )
        (world / "touch.txt").write_text("".join(f"{x} {y} {ms}\n" for x, y, ms in install_taps))
        _, log = rust_preview.run(binary, world, list(range(10, 10 + len(install_taps))))
        if online_result(log) != READY:
            return f"raw touch Update Check did not reach Ready (got {online_result(log)})"
        if log.count("Newt restarting") != 1 or "Newt restarting into the new Newt" not in log:
            return "raw touch Update Install did not install accepted A4 release"
        app1 = (world / "partitions/app1.bin").read_bytes()
        if app1[:len(payload)] != payload or not rust_preview.other_slot_selected(world):
            return "raw touch Update Install did not write and select app1"

    # Home must take the ordinary exit without installing a ready update.
    with tempfile.TemporaryDirectory(prefix="a4-update-home-") as scratch:
        world = Path(scratch)
        write_a4_world(world, with_network=True, binary=binary)
        write_http_release(world, A4, update_fixtures.NEWER, fmt=2)
        home_taps = (*install_taps[:-1], (0x03a0, 0x0020, 16))
        (world / "touch.txt").write_text("".join(f"{x} {y} {ms}\n" for x, y, ms in home_taps))
        _, log = rust_preview.run(binary, world, list(range(10, 10 + len(home_taps))))
        if online_result(log) != READY or "screen=0" not in (world / "receipt.txt").read_text().split():
            return "Home did not leave the ready Update page"
        if rust_preview.other_slot_selected(world):
            return "Home installed an update"


def foreign_tables():
    """Unverified tables. The first three keep the factory app0,
    app1 and otadata, so only the whole-table rule refuses them."""
    factory = next(device["partitions"] for device in REGISTRY["devices"] if device["id"] == A4.id)
    nvs, otadata, *_, coredump = factory

    def entry(label, kind, subtype, offset, size):
        return {"type": kind, "subtype": subtype, "offset": offset, "size": size, "label": label, "flags": 0}
    return {
        "a third OTA app after a gap": partition_table([*factory, entry("app3", 0, 0x13, 0xa10000, 0x10000)]),
        "a second otadata": partition_table([*factory, entry("otadata2", 1, 0, 0xa10000, 0x2000)]),
        "a stray byte past the table's end": A4.partition_table[:-1] + b"\0",
        "the planned native table": partition_table([nvs, otadata, entry("app0", 0, 0x10, 0x10000, 0x7f0000),
                                                     entry("app1", 0, 0x11, 0x800000, 0x7f0000), coredump]),
    }


def card_install(binary, payload, manifest, table=None, slot_bytes=None):
    """Offer `payload` on the card and press Install, with `table` at 0x8000
    (default: the profile's); None when it installed whole into app1,
    otherwise why not. A refusal must leave flash as it was."""
    with tempfile.TemporaryDirectory(prefix="a4-card-limit-") as scratch:
        world = Path(scratch)
        write_a4_world(world, binary=binary, extra_conf={"slot.bytes": slot_bytes or A4.slot_bytes})
        if table is not None:
            (world / "partitions/table.bin").write_bytes(table)
        card = world / "card/Newt/Update"
        if manifest is None:
            (card / "other.bin").write_bytes(payload)
            actions = [CONFIRM, CONFIRM]
            destination = "the other firmware"
        else:
            (card / "newt.bin").write_bytes(payload)
            (card / "newt.manifest").write_bytes(manifest)
            actions = [CONFIRM]
            destination = "the new Newt"
        before = partition_bytes(world)
        _, log = rust_preview.run(binary, world, [*OPEN_UPDATE, *actions])
        app1 = world / "partitions/app1.bin"
        if f"Newt restarting into {destination}" in log:
            installed = app1.read_bytes()[:len(payload)] == payload and rust_preview.other_slot_selected(world)
            return None if installed else "installed something other than the offer"
        if partition_bytes(world) != before:
            return "a refused install modified flash"
        return "refused"


def check_install_limits(binary):
    """Both A4 layouts share one Newt ceiling through the real install adapter."""
    profile = next(device for device in REGISTRY["devices"] if device["id"] == A4.id)
    crosspoint, = profile["alternateLayouts"]
    alternate = partition_table(crosspoint["partitions"])
    usable = A4.usable_bytes
    exact = target_image(A4, update_fixtures.NEWER, total=usable)
    over = target_image(A4, update_fixtures.NEWER, total=usable + 16)
    for table, size in ((A4.partition_table, A4.slot_bytes), (alternate, 0x640000)):
        if card_install(binary, exact, target_manifest(A4, update_fixtures.NEWER, exact), table, size) is not None:
            return f"A4 did not install at the usable limit in {size}-byte slots"
        if card_install(binary, over, target_manifest(A4, update_fixtures.NEWER, over), table, size) != "refused":
            return f"A4 used the Newt reserve in {size}-byte slots"
    other = target_image(A4, "ee57070", project="arduino-lib-builder", total=5_350_400)
    if card_install(binary, other, None, alternate, 0x640000) is not None:
        return "A4 refused a fitting third-party app on the larger layout"
    if card_install(binary, other, None, A4.partition_table, A4.slot_bytes) != "refused":
        return "A4 installed a third-party app larger than its factory slot"
    odd = exact + b"\xff"
    if card_install(binary, odd, target_manifest(A4, update_fixtures.NEWER, odd)) != "refused":
        return f"A4 installed a {usable + 1}-byte Newt offer"
    small = target_image(A4, update_fixtures.NEWER)
    manifest = target_manifest(A4, update_fixtures.NEWER, small)
    for table in (alternate[:-1] + b"\0", alternate[:200], X3.partition_table):
        if card_install(binary, small, manifest, table, 0x640000) != "refused":
            return "A4 installed under a damaged, unreadable or foreign table"
    if card_install(binary, small, manifest, alternate, A4.slot_bytes) != "refused":
        return "A4 installed with SDK slots that disagree with the table"
    for name, table in foreign_tables().items():
        if card_install(binary, small, manifest, table) != "refused":
            return f"A4 installed under {name}"


def partition_bytes(world):
    return {p.name: p.read_bytes() for p in (world / "partitions").glob("*.bin")}


def touch_frame(binary, world, *taps):
    _, log = taps_only(binary, world, taps)
    return (world / "frame.pbm").read_bytes(), log


SETTINGS = (440, 658)
UPDATE = (SETTINGS, (220, SETTINGS_Y["Update"]))
FIRST = (220, 180)


def check_update_consent(binary):
    """Only a different app requires consent for a newer Newt, from either source."""
    warnings = {}
    for online in (False, True):
        for spare in ("stock", "unknown", "empty", "newt"):
            with host_common.native_fixture_root() as world:
                write_a4_world(world, binary=binary, with_network=online)
                slot = world / "partitions/app1.bin"
                if spare == "stock":
                    slot.write_bytes(update_fixtures.others(a4=True)["stock"])
                elif spare == "unknown":
                    slot.write_bytes(update_fixtures.image("eegoread_firmware_extra", "1.0", a4=True))
                elif spare == "newt":
                    slot.write_bytes(target_image(A4, update_fixtures.OLDER))
                before = partition_bytes(world)
                payload = target_image(A4, update_fixtures.NEWER)
                if online:
                    write_http_release(world, A4, update_fixtures.NEWER)
                else:
                    card = world / "card/Newt/Update"
                    (card / "newt.bin").write_bytes(payload)
                    (card / "newt.manifest").write_bytes(target_manifest(A4, update_fixtures.NEWER, payload))
                actions = (*UPDATE, FIRST, FIRST) if online else (*UPDATE, FIRST)
                frame, log = touch_frame(binary, world, *actions)
                if online:
                    assert online_result(log) == READY
                if spare in ("empty", "newt"):
                    assert slot.read_bytes().startswith(payload) and rust_preview.other_slot_selected(world)
                else:
                    assert partition_bytes(world) == before, (online, spare)
                    # The HTTP Date can change the header clock.
                    warnings[online, spare] = frame[-69 * (768 - 152):]
                    assert warnings[online, spare] == warnings[False, spare]
        assert warnings[online, "stock"] != warnings[online, "unknown"]


def check_touch_refusals(binary):
    """Each tap adds a distinct explanation below the rows, without a write."""
    notes = set()
    for bad in ("wrong", "older", "unreadable", "backup"):
        with host_common.native_fixture_root() as world:
            write_a4_world(world, binary=binary)
            card = world / "card/Newt/Update"
            if bad == "backup":
                with (card / "backup.bin").open("wb") as backup:
                    backup.truncate(16 * 1024 * 1024)
            elif bad == "unreadable":
                (card / "newt.manifest").write_bytes(b"damaged")
            else:
                profile, version = (X3, update_fixtures.NEWER) if bad == "wrong" else (A4, update_fixtures.OLDER)
                payload = target_image(profile, version)
                (card / "newt.bin").write_bytes(payload)
                (card / "newt.manifest").write_bytes(target_manifest(profile, version, payload))
            before = partition_bytes(world)
            listing, _ = touch_frame(binary, world, *UPDATE)
            tapped, _ = touch_frame(binary, world, *UPDATE, FIRST)
            note = tapped[-69 * (768 - 264):]
            assert any(note) and tapped[:-len(note)] == listing[:-len(note)] and tapped != listing, bad
            assert partition_bytes(world) == before, bad
            notes.add(note)
    assert len(notes) == 4


def check_save_feedback(binary):
    """An absent mount, a refused key and a lost sync are different outcomes."""
    results = set()
    for fixture, record in (("no-card", 1), ("wifi-not-saved", 1), ("wifi-unconfirmed", 2)):
        with host_common.native_fixture_root() as world:
            rust_preview.run(binary, world, preview_driver.SKIP_QUICK_START)
            update_fixtures.write(world, update=fixture, a4=True, run=lambda keys: rust_preview.run(binary, world, keys))
            frame, log = touch_frame(binary, world, SETTINGS, (220, SETTINGS_Y["Wifi"]), (220, 461))
            assert f"Newt Wi-Fi network save: record {record}," in log, fixture
            results.add(frame)
    assert len(results) == 3
    quick = []
    for fault in ({"card.absent": 1}, {"store.drop": "card-sync:/newt-sd/Newt/State/newt-quick"}):
        with host_common.native_fixture_root() as world:
            write_a4_world(world, binary=binary, extra_conf=fault)
            frame, _ = touch_frame(binary, world, SETTINGS, (220, SETTINGS_Y["QuickStart"]))
            assert screen(world) == "2"
            quick.append(frame)
    assert quick[0] != quick[1]

    with host_common.native_fixture_root() as world:
        preview_driver.write_conf(world, {"wifi.networks": "-50,1,Tower 7"})
        # Quick start, keep Portrait, skip time zone, set up Wi-Fi, save Tower 7.
        frames, log = rust_preview.run(binary, world, [CONFIRM, CONFIRM, DOWN, CONFIRM, CONFIRM, DOWN, CONFIRM])
        assert len(frames) == 1
        assert "Newt Wi-Fi network save: record 0," in log and online_result(log) == UNREACHABLE
        saved = (world / "frame.pbm").read_bytes()
    with host_common.native_fixture_root() as world:
        preview_driver.write_conf(world, {"wifi.networks": "-50,1,Tower 7"})
        frames, log = rust_preview.run(binary, world, [CONFIRM, CONFIRM, DOWN, CONFIRM, CONFIRM, DOWN, CONFIRM, BACK])
        assert len(frames) == 1 and screen(world) == "7" and online_result(log) == UNREACHABLE
    with host_common.native_fixture_root() as world:
        write_a4_world(world, binary=binary, with_network=True)
        failed, log = touch_frame(binary, world, *UPDATE, FIRST)
        assert online_result(log) == UNREACHABLE and failed != saved
        preview_driver.write_conf(world, {"wifi.join": "wrong-password"})
        join, log = touch_frame(binary, world, *UPDATE, FIRST)
        assert online_result(log) == 6 and join != failed


def check_session_teardown(binary):
    for fault in ("", "wipe", "stop", "deinit", "fence", "netif", "loop", "init", "disconnect"):
        with host_common.native_fixture_root() as world:
            write_a4_world(world, binary=binary, with_network=True)
            # A timeout with an uncertain disconnect must not admit the next action.
            join = "timeout" if fault == "disconnect" else "connected"
            preview_driver.write_conf(world, {"wifi.fail": fault, "wifi.join": join, "update.trace": 1})
            preview_driver.fresh(world)
            wait = [preview_driver.WAIT_MINUTE] if join == "timeout" else []
            result = rust_preview.boot(binary, world, [*CHECK_ONLINE, *wait, BACK, BACK], "power-on")
            trace = (world / "update-trace.txt").read_text().splitlines()
            if [line for line in trace if line.startswith("console ")] != ["console withhold"]:
                return "A4 Wi-Fi boot did not keep the console closed"
            steps = [line for line in trace if line.startswith("wifi ")]
            if fault != "init" and steps[:6] != ["wifi configure", "wifi wipe", "wifi stop", "wifi deinit", "wifi destroy", "wifi delete"]:
                return f"station teardown out of order: {steps}"
            if fault:
                if result != ("restart", [BACK, BACK]):
                    return f"continued after dirty {fault}: {result}"
            elif result != ("idle", []) or screen(world) != "2":
                return f"clean return missed Settings: {result}"


def check_in_process(binary):
    # First-run Home must leave the Wi-Fi step as it was, even across power loss.
    records = []
    for tail in ([], [CONFIRM, BACK], [CONFIRM, 10]):
        with host_common.native_fixture_root() as world:
            preview_driver.write_conf(world, {"wifi.networks": "-50,1,Tower 7"})
            (world / "touch.txt").write_text("928 32 16\n")  # Home key
            frames, _ = rust_preview.run(binary, world, [CONFIRM, CONFIRM, DOWN, CONFIRM, *tail])
            assert len(frames) == 1 and screen(world) == "7"
            records.append((world / "card/Newt/State/newt-quick.nrs").read_bytes())
    assert len(set(records)) == 1, "leaving Wi-Fi rewound Quick Start"

    with host_common.native_fixture_root() as world:
        write_a4_world(world, binary=binary, with_network=True)
        preview_driver.write_conf(world, {"wifi.networks": "-50,1,Tower 7"})
        # Test, Forget, Back to Settings, re-open the still focused row and scan again.
        frames, log = rust_preview.run(binary, world, [*settings_row(6), CONFIRM, DOWN, DOWN, CONFIRM,
            BACK, DOWN, CONFIRM, BACK, BACK, CONFIRM, BACK])
        assert len(frames) == 1 and screen(world) == "2"
        assert log.count("Newt Wi-Fi scan: error 0") == 2 and "Newt Wi-Fi join: result 1," in log
        assert "Newt Wi-Fi network forget: record 0," in log
        assert "network restore: record 0, network 0," in log

    with host_common.native_fixture_root() as world:
        write_a4_world(world, binary=binary, with_network=True)
        books = world / "card/Newt/Books"
        books.mkdir(exist_ok=True)
        (books / "Lantern.epub").write_bytes((ROOT / "tests/fixtures/the-small-lantern.epub").read_bytes())
        rust_preview.run(binary, world, [CONFIRM, CONFIRM, DOWN, BACK])
        progress, = (world / "card/Newt/State").glob("nb*.nrs")
        resume = world / "card/Newt/State/newt-resume.nrs"
        before = (partition_bytes(world), progress.read_bytes(), resume.read_bytes())
        payload, _ = write_http_release(world, A4, update_fixtures.NEWER)
        preview_driver.write_conf(world, {"http.drop-once": 1, "update.trace": 1})
        frames, log = rust_preview.run(binary, world, [*CHECK_ONLINE, BACK, CONFIRM, BACK])
        assert len(frames) == 1 and screen(world) == "2"
        assert re.findall(r"Newt update online: result (\d+)", log) == ["10", str(READY)]
        assert "HTTP interrupted" in (world / "update-trace.txt").read_text()
        assert (world / "card/Newt/Update/newt.bin").read_bytes() == payload
        assert (partition_bytes(world), progress.read_bytes(), resume.read_bytes()) == before


CONTROL_PARTS = ("1/2", "2/2")

TEARDOWN_CONTROLS = (
    ("app_startup.rs", "            newt_c3_board::withhold_console();",
     "            newt_c3_board::allow_reading_crash_output();"),
    ("update_radio/join.rs", "report.run.ok(ports.clear_driver_config())", "true"),
    ("update_radio.rs", "self.exit_action() == newt_c3_board::wifi_session::ExitAction::ReturnInPlace", "true"),
)


def check(binary):
    return (check_clock_display_and_refusals(binary) or check_update_mode_and_network_clock(binary)
            or check_install_limits(binary))


def run_cases():
    binary = rust_preview.build(a4=True)
    check_in_process(binary)
    failure = check_session_teardown(binary)
    assert failure is None, failure
    print("PASS A4 repeated Wi-Fi, interrupted download retry and fail-closed teardown", flush=True)
    check_update_consent(binary)
    check_touch_refusals(binary)
    check_save_feedback(binary)
    print("PASS A4 card and Wi-Fi consent, touch refusals and save feedback", flush=True)
    failure = check(binary)
    assert failure is None, failure
    print("PASS Virtual A4 PCF8563 clock and Update mode cases", flush=True)


def run_controls(part=None):
    ran = 0
    if part in (None, "1/2"):
        for source, old, new in TEARDOWN_CONTROLS:
            control = rust_preview.build([(source, old, new)], a4=True)
            assert check_session_teardown(control), f"teardown control survived in {source}"
            print(f"PASS A4 teardown negative control: {source}", flush=True)
            ran += 1
        with rust_preview.dependency_control_batch(a4=True) as build:
            for name, edits, dependencies in LIMIT_CONTROLS:
                control = build(edits, dependencies=dependencies)
                assert check_install_limits(control) is not None, f"negative control {name} unexpectedly passed"
                print(f"PASS Virtual A4 install limit negative control: {name}", flush=True)
                ran += 1
    if part in (None, "2/2"):
        for name, source, old, new in CONTROLS:
            control = rust_preview.build([(source, old, new)], a4=True)
            assert check(control) is not None, f"negative control {name} unexpectedly passed"
            print(f"PASS Virtual A4 clock/update negative control: {name}", flush=True)
            ran += 1
    label = f"part {part}" if part else "all"
    print(f"PASS Virtual A4 PCF8563 clock and Update mode controls ({label}); each of {ran} controls fails",
          flush=True)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--negative-controls", action="store_true")
    mode.add_argument("--cases-only", action="store_true")
    mode.add_argument("--controls-only", action="store_true")
    parser.add_argument("--part", choices=CONTROL_PARTS, action="append")
    args = parser.parse_args(argv)
    if args.part and (not args.controls_only or len(args.part) != 1):
        parser.error("--part requires --controls-only and may appear only once")
    if not args.controls_only:
        run_cases()
    if args.controls_only or args.negative_controls or (not args.cases_only and negative_controls(__file__)):
        run_controls(args.part[0] if args.part else None)


if __name__ == "__main__":
    main()
