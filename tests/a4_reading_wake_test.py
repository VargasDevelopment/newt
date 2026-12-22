#!/usr/bin/env python3
"""Exercise A4 Reading wake over real process restarts."""
from pathlib import Path
import shutil
import struct
import sys

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
import preview_driver
import rust_preview
from a4_frontlight_drawer_test import OPEN_BOOK, POWER, panel_tap, play, start
from gate_tier import negative_controls
from host_common import fixture_build_root
from preview_reader_font_test import SERIF, nwtf
from preview_reader_wake_picture_test import PICTURE, SHOWN, drop_pages, redraw

CONFIG = {"a4.vcom": 58, "gray.direct": 1, "telemetry": "sample", "a4.frontlight": "present",
          "card.trace": "panel", "card.trace.panel": 1}


def setup(firmware, world):
    start(firmware, world)
    for _ in range(3):
        play(firmware, world, **CONFIG)


def alter_record(world, index, value):
    path = world / "retained.bin"
    data = bytearray(path.read_bytes())
    words = list(struct.unpack_from("<17I", data))
    words[index] = value
    checksum = 2166136261
    for word in words[1:16]:
        checksum = (checksum ^ word) * 16777619 & 0xffffffff
    words[16] = checksum
    struct.pack_into("<17I", data, 0, *words)
    # Reseal the panel evidence too, so only the boot guard can refuse it.
    page, = struct.unpack_from("<I", data, 52 * 4)
    struct.pack_into("<I", data, 53 * 4, checksum ^ page)
    path.write_bytes(data)


def wake(firmware, root):
    seed = root / "seed"
    setup(firmware, seed)
    play(firmware, seed, *OPEN_BOOK, panel_tap(440, 400), POWER, **CONFIG)
    assert (seed / PICTURE).is_file()
    assert list((seed / "card/Newt/Cache/Pages").glob("*.FBP"))

    def check(name, expected=False, *, kind="deep-sleep", binary=firmware, **options):
        world = root / name
        if name in ("gray-refused", "panel-refused", "home"):
            setup(firmware, world)
            fault = {"gray-refused": {"gray.direct.fail": "display"},
                     "panel-refused": {"panel.sleep": "io"}, "home": {}}[name]
            keys = () if name == "home" else (*OPEN_BOOK, panel_tap(440, 400))
            play(firmware, world, *keys, POWER, **CONFIG, **fault)
        elif name == "refused-resume":
            setup(firmware, world)
            _, log = play(firmware, world, *OPEN_BOOK, panel_tap(440, 400), POWER, **CONFIG,
                          **{"store.refuse": "card-write:/newt-sd/Newt/State/newt-resume.nrs"})
            assert "storage-warning=1" in log
        else:
            shutil.copytree(seed, world)
        if name in ("picture", "opening", "different", "corrupt-picture", "picture-footer", "picture-back"):
            drop_pages(world)
        if name == "book-missing":
            (world / "card/Newt/Books/Lantern.epub").unlink()
        if name == "opening":
            (world / PICTURE).unlink()
        if name == "different":
            redraw(world / PICTURE)
        if name == "corrupt-picture":
            (world / PICTURE).write_bytes(b"bad")
        if name in ("selected-missing", "selected-corrupt"):
            selected = world / "card/Newt/State/newt-selected.nrs"
            if name == "selected-missing":
                selected.unlink()
            else:
                selected.write_bytes(b"bad")
        if name == "font-corrupt":
            face = world / "nvs/newt_font"
            face.mkdir(exist_ok=True)
            (face / "slot0").write_bytes(nwtf(SERIF, damaged=True))
        if name in ("prefs-missing", "prefs-corrupt"):
            for file in (world / "nvs/newt_prefs").glob("slot*"):
                if name == "prefs-missing":
                    file.unlink()
                else:
                    file.write_bytes(b"bad")
        if name in ("cold", "missing"):
            (world / "retained.bin").unlink()
        if name in ("no-frame", "wrong-page", "broken-seal"):
            path = world / "retained.bin"
            data = bytearray(path.read_bytes())
            data[-8 if name == "wrong-page" else -4] ^= 1
            if name == "no-frame":
                data[-8:] = bytes(8)
            path.write_bytes(data)
        if name == "corrupt":
            path = world / "retained.bin"
            data = bytearray(path.read_bytes())
            data[64] ^= 1
            path.write_bytes(data)
        if name in ("amv", "save-failure", "broken-calibration"):
            for file in (world / "nvs/newt_vcom").glob("slot*"):
                if name == "broken-calibration":
                    file.write_bytes(b"bad")
                else:
                    file.unlink()
        for case, index, value in (("rejected", 7, 1), ("stale", 6, 0), ("wrong-book", 3, 0),
                                   ("sequence", 9, 101), ("wrong-route", 2, 0), ("recovery", 15, 1),
                                   ("unconfirmed", 14, 0), ("settings", 8, 0x505)):
            if name == case:
                alter_record(world, index, value)
        trace = world / "card-trace.txt"
        trace.unlink()
        preview_driver.write_conf(world, {**CONFIG, **options})
        _, log = rust_preview.run(binary, world, [], kind)
        paints = [line.split()[0] for line in trace.read_text().splitlines()
                  if line.startswith(("reading-wake ", "binary-", "gray-display "))]
        actual = paints.count("reading-wake")
        assert paints, name
        if expected:
            assert paints[:2] == ["reading-wake", "binary-full"], (name, paints)
        else:
            assert paints[0] in ("binary-full", "gray-display"), (name, paints)
        assert actual == int(expected), (name, actual)
        if name in ("page", "picture", "stale", "different"):
            assert "actual_character=470 " in log and "reader_open=1" in log, name
        if name in ("picture", "different", "picture-footer"):
            assert SHOWN in log
        if name in ("page-back", "picture-back"):
            assert SHOWN not in log and "STATUS screen=0 " in log, name
        if name == "different":
            assert "Reader picture miss" in log and trace.read_text().count("binary-") == 2
        print(f"PASS {name} reading-wake={actual}", flush=True)

    check("page", True)
    check("picture", True)
    check("page-back", **{"open.back": "/Pages/", "open.after_refresh": 0})
    check("picture-back", **{"open.back": "/resume.pic", "open.after_refresh": 0, "open.skip": 2})
    for name in ("book-missing", "opening", "different", "corrupt-picture", "missing", "corrupt", "rejected", "recovery",
                 "stale", "unconfirmed", "settings", "no-frame", "amv", "broken-calibration"):
        check(name)
    for name in ("refused-resume", "sequence", "wrong-book", "wrong-route"):
        check(name)
    for name in ("selected-missing", "selected-corrupt", "prefs-missing", "prefs-corrupt", "font-corrupt"):
        check(name)
    check("prefs-refused", **{"store.refuse": "nvs-get:newt_prefs"})
    for name in ("battery-changed", "picture-footer"):
        check(name, **{"add-books.battery": 25})
    for name in ("wrong-page", "broken-seal", "gray-refused", "panel-refused", "home"):
        check(name)
    check("cold", kind="power-on")
    check("restart", kind="software")
    check("timer", **{"wake.cause": 4})
    check("usb", **{"wake.cause": 13})
    check("save-failure", **{"store.refuse": "nvs-set:newt_vcom"})
    if negative_controls(__file__):
        # Keep the live pixels identical while varying only the observed restore.
        observe = "self.wake.initial_reader_attempt(outcome, &observation, policy as u8);"
        mismatch = ("reader_image_wake.rs", observe, observe + " self.wake.actual_character += 1;")
        check("inexact", binary=rust_preview.control([mismatch], optimize=False, a4=True))
        pending = ("reader_image_wake.rs", observe, observe + " self.wake.attempt = Attempt::Pending;")
        check("pending", binary=rust_preview.control([pending], optimize=False, a4=True))
        bypass = ("reader_image_wake.rs", "wake.attempt == Attempt::Succeeded", "true")
        check("pending-bypass", True, binary=rust_preview.control([pending, bypass], optimize=False, a4=True))
        print("PASS negative control removed live attempt guard")
        for name, source, old, new in (
            ("selected-corrupt", "boot", "self.selection.selection_verified(&mut || self.session.is_none())", "true"),
            ("font-corrupt", "boot", "home.preferences.view_restored", "true"),
            ("stale", "boot", "self.saved.same_checkpoint(&record.progress())", "true"),
            ("timer", "boot", "boot.gpio_wake", "true"),
            ("recovery", "boot", "record.recovery & !SleepRecord::SELECTION_PENDING == 0", "true"),
            ("unconfirmed", "boot", "record.checkpoint_saved == 1", "true"),
            ("different", "picture", "ui.displayed.matches_wake(Some(Record::crc(logical)))", "!ui.displayed.valid"),
            ("battery-changed", "paint", "ui.displayed.matches_wake(page)", "!ui.displayed.valid"),
        ):
            mutant = rust_preview.control([(f"reader_image_{source}.rs", old, new)], optimize=False, a4=True)
            shutil.rmtree(root / name)
            options = {"timer": {"wake.cause": 4}, "battery-changed": {"add-books.battery": 25}}
            check(name, True, binary=mutant, **options.get(name, {}))
            print(f"PASS negative control removed {old}")


if __name__ == "__main__":
    with fixture_build_root("a4-reading-wake") as root:
        wake(rust_preview.build(a4=True), root)
