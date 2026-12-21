#!/usr/bin/env python3
"""Virtual A4: First Breath plays once, over a first install's welcome.

Drives the real A4 startup over the LM3630A fake. The breath plays only when
newt_prefs held no record at boot, that boot confirmed its first record, and
first-run Quick Start opens at its welcome. Any press, contact or repaint of
another page ends it at once and the published (Off) light returns. Every
later boot stays dark: cold or from sleep, after power is cut mid-breath, with
an existing device's preferences and a new card, from Settings > Quick Start
(also carried on its card to a new device), with a first-run journey resumed
past its welcome, and when the first save is refused.
These are host facts; how the breath looks is a check on a real A4.
"""
import json
from pathlib import Path
import shutil
import sys

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
import host_common
import preview_driver
import rust_preview
from gate_tier import negative_controls
from a4_touch_journey_test import panel_tap

BACK, CONFIRM, LEFT, RIGHT, UP, DOWN, POWER = range(7)
CONTACT, TAP = 10, 11  # touch.txt lines: a held contact on nothing, then Start
HOME, QUICK_START = "0", "7"
# Home > Settings, then down to Quick Start (A4 rows end Quick Start, Frontlight).
SETTINGS_QUICK_START = [DOWN, DOWN, CONFIRM, *[DOWN] * 8, CONFIRM]
PEAKS = (104, 152)
DURATION_MS = 3700
FRAME_MS = 30
PRESS_MS = 1000
SETUP_MS = 2000  # the press lands at about this time from boot
SETUP = json.dumps({"newt": "setup", "version": 1, "choices": {"orientation": "portrait"}},
                   separators=(",", ":")) + "\n"

GUARD = ("app_runtime/run_loop.rs",
         "if home.preferences.first_install && super::frontlight::welcome_showing(ui) {",
         "if super::frontlight::welcome_showing(ui) {")
CONTACT_CANCEL = ("app_runtime/frontlight.rs",
                  "            // Any contact ends First Breath before it is handled.\n"
                  "            home.light.end_breath(&mut home.bus.board);\n",
                  "")
PRESS = ("app_runtime/run_loop.rs",
         "                // Any press ends First Breath before it is handled.\n"
         "                #[cfg(feature = \"a4\")]\n"
         "                home.light.end_breath(&mut home.bus.board);\n",
         "")
PAINT = ("app_runtime/run_loop.rs",
         "    if !super::frontlight::welcome_showing(ui) { home.light.end_breath(&mut home.bus.board); }\n",
         "")
LANDING = ("core/src/frontlight.rs",
           "        if self.breath.take().is_some() {\n            self.write(self.saved, None, light);\n        }",
           "        self.breath = None;")


def timeline(world):
    """[(ms, warm code shown, or 0 while dark)] after each enable or register change."""
    log = world / "frontlight.log"
    hwen, registers, shown = 0, {}, []
    for line in log.read_text().splitlines() if log.exists() else []:
        kind, *values = line.split()
        if kind == "hwen":
            hwen = int(values[0])
        else:
            registers[int(values[0], 16)] = int(values[1], 16)
        warm = registers.get(3, 0) if hwen and registers.get(0, 0) & 4 else 0
        cool = registers.get(4, 0) if hwen and registers.get(0, 0) & 2 else 0
        assert not cool, f"First Breath lit the cool bank: {line}"
        at = int(values[-1])
        # One frame's register writes share a millisecond; keep its result.
        if shown and shown[-1][0] == at:
            shown.pop()
        shown.append((at, warm))
    return shown


def lit(world):
    return [(ms, warm) for ms, warm in timeline(world) if warm]


def screen(world):
    for line in (world / "receipt.txt").read_text().splitlines():
        if line.startswith("STATUS "):
            return dict(field.split("=", 1) for field in line.split()[1:] if "=" in field)["screen"]
    raise AssertionError("no STATUS receipt")


def reset(world):
    """A new device: no card, NVS, retained words or fixture."""
    keep = host_common.NATIVE_CACHE_ROOT.split("/")[0]
    for path in world.iterdir():
        if path.name != keep:
            shutil.rmtree(path) if path.is_dir() else path.unlink()


def boot(firmware, world, keys=(), kind="power-on", conf=None):
    """One boot from a cold start: nothing retained, a fresh frontlight log."""
    preview_driver.fresh(world)
    if kind == "power-on":
        (world / "retained.bin").unlink(missing_ok=True)
    (world / "frontlight.log").unlink(missing_ok=True)
    preview_driver.write_conf(world, {"a4.frontlight": "present", "script.final-settle-ms": "6000",
                                      "script.next-press-ms": "4000", **(conf or {})})
    rust_preview.run(firmware, world, list(keys), boot_kind=kind)
    return lit(world)


def check_breath(world):
    """The whole breath: two peaks, its cadence and length, and a dark landing."""
    frames = lit(world)
    if not frames:
        return "a first install's welcome stayed dark"
    start = frames[0][0]
    first = max(warm for ms, warm in frames if ms - start < 1600)
    second = max(warm for ms, warm in frames if ms - start >= 1600)
    assert (first, second) == PEAKS, (first, second)
    gaps = [b[0] - a[0] for a, b in zip(frames, frames[1:])]
    assert min(gaps) >= FRAME_MS and sorted(gaps)[len(gaps) // 2] <= FRAME_MS + 5, gaps
    assert DURATION_MS - 200 <= frames[-1][0] - start < DURATION_MS, frames[-1][0] - start
    assert timeline(world)[-1][1] == 0, "the breath left the light on"
    return None


def check_cancel(world):
    """An input mid-breath darkens the light at once, before anything repaints."""
    shown = timeline(world)
    start = next((ms for ms, warm in shown if warm), None)
    assert start is not None, "no breath before the input"
    if shown[-1][1] != 0:
        return "the input left the breath's light on"
    dark = next(ms for ms, warm in shown if ms > start and not warm)
    if dark - start > PRESS_MS + FRAME_MS:
        return "the breath played on after the input"
    return None


def check(firmware, world):
    """None, or the first First Breath failure."""
    reset(world)
    # A first install: the welcome breathes once, after committing newt_prefs.
    boot(firmware, world)
    if failure := check_breath(world):
        return failure
    assert screen(world) == QUICK_START
    assert any((world / "nvs/newt_prefs").glob("*")), "the first boot left newt_prefs empty"

    # A reset on the welcome, all RAM and retained words gone: the welcome
    # returns, quietly.
    if boot(firmware, world):
        return "a cold boot replayed First Breath"
    assert screen(world) == QUICK_START

    # Power lost mid-breath, the light still on: the next boot is quiet.
    reset(world)
    boot(firmware, world, conf={"script.final-settle-ms": str(PRESS_MS)})
    assert timeline(world)[-1][1], "the cut came after the breath"
    if boot(firmware, world):
        return "a boot after a cut mid-breath replayed First Breath"

    # Setup finished, then ordinary, sleep and Settings boots.
    boot(firmware, world, preview_driver.SKIP_QUICK_START)
    assert screen(world) == HOME
    assert not boot(firmware, world), "an ordinary boot breathed"
    assert not boot(firmware, world, [POWER]), "sleep breathed"
    assert not boot(firmware, world, kind="deep-sleep"), "a wake breathed"
    assert not boot(firmware, world, SETTINGS_QUICK_START), "Settings > Quick Start breathed"
    assert screen(world) == QUICK_START
    # That unfinished Settings journey, carried on its card to a new device,
    # resumes at the welcome: not first-run setup, so no breath.
    shutil.rmtree(world / "nvs")
    if boot(firmware, world):
        return "a Settings journey resumed on a new device breathed"
    assert screen(world) == QUICK_START

    # An existing device (or an update over one) with a new card: Quick Start
    # opens at its welcome, quietly.
    shutil.rmtree(world / "card/Newt")
    if boot(firmware, world):
        return "a device with newt_prefs breathed"
    assert screen(world) == QUICK_START
    # A damaged newt_prefs means the device ran Newt: no breath.
    for slot in (world / "nvs/newt_prefs").glob("*"):
        slot.write_bytes(b"\xff" * slot.stat().st_size)
    shutil.rmtree(world / "card/Newt", ignore_errors=True)
    if boot(firmware, world):
        return "a device with a damaged newt_prefs breathed"

    # A first-run journey saved past the welcome, carried on its card to a new
    # device, resumes at that later step, quietly.
    reset(world)
    boot(firmware, world, [CONFIRM])  # Welcome: Start
    shutil.rmtree(world / "nvs")
    if boot(firmware, world):
        return "a first-run journey resumed past the welcome breathed"
    assert screen(world) == QUICK_START
    return None


def check_inputs(firmware, world):
    """Presses, contacts and sleep mid-breath; failed saves; no frontlight."""
    def first_install(keys, conf=None, later=None):
        reset(world)
        inert, start = panel_tap(4, 430), panel_tap(200, 619)
        (world / "touch.txt").write_text("%d %d 0\n%d %d %d\n" % (*inert[:2], *start))
        if later:
            (world / "usb-later.txt").write_text(later)
        return boot(firmware, world, keys, conf={"script.next-press-ms": str(PRESS_MS), **(conf or {})})

    first_install([])
    welcome = (world / "frame.pbm").read_bytes()

    # A press ends the breath before it is handled: Right then Confirm skips to Home.
    first_install([RIGHT, CONFIRM])
    if failure := check_cancel(world):
        return failure
    assert screen(world) == HOME, "the press that ended the breath was lost"
    # Contact alone, on nothing, ends it while the welcome stays.
    first_install([CONTACT])
    if failure := check_cancel(world):
        return "contact: " + failure
    assert (world / "frame.pbm").read_bytes() == welcome, "an inert contact left the welcome"
    first_install([TAP])
    if failure := check_cancel(world):
        return "touch: " + failure
    assert (world / "frame.pbm").read_bytes() != welcome, "the tap that ended the breath was lost"
    first_install([POWER])
    if failure := check_cancel(world):
        return "sleep: " + failure
    assert (world / "exit.txt").read_text() == "sleep", "the press that ended the breath never slept"
    if boot(firmware, world, kind="deep-sleep"):
        return "the wake after a mid-breath sleep breathed"
    # A computer's setup request mid-breath: the light is dark by the time its
    # consent paints (the run stops at that refresh, the welcome's being the first).
    first_install([], {"usb.later-ms": str(SETUP_MS), "refresh.freeze": "2"}, SETUP)
    if failure := check_cancel(world):
        return "setup: " + failure
    assert '{"kind":"asking"}' in (world / "serial.log").read_text(), "setup never asked"

    # A refused newt_prefs commit leaves nothing to guard a replay: stay dark.
    if first_install([], {"store.refuse": "nvs-set:newt_prefs"}):
        return "an unsaved first boot breathed"
    for fault in ("absent", "fault"):
        assert not first_install([], {"a4.frontlight": fault}), f"{fault} probe breathed"
    return None


def main():
    firmware = rust_preview.build(a4=True)
    with host_common.native_fixture_root() as world:
        failure = check(firmware, world)
        assert failure is None, failure
        failure = check_inputs(firmware, world)
        assert failure is None, failure
        print("PASS Virtual A4 First Breath: a first install's welcome breathes twice and lands dark; "
              "contact, input, setup and sleep end it at once; cold, cut, reset, wake, Settings, existing-device, "
              "damaged-record and unsaved boots stay dark")
        if negative_controls(__file__):
            control = rust_preview.build([GUARD], a4=True)
            assert check(control, world) == "a cold boot replayed First Breath", \
                "removing the newt_prefs guard was not detected"
            print("PASS durable guard negative control")
            control = rust_preview.build([PRESS], a4=True)
            assert check_inputs(control, world) == "the breath played on after the input", \
                "removing the press cancel was not detected"
            print("PASS press negative control")
            control = rust_preview.build([CONTACT_CANCEL], a4=True)
            assert check_inputs(control, world) == "contact: the breath played on after the input", \
                "removing the contact cancel was not detected"
            print("PASS contact negative control")
            control = rust_preview.build([PAINT], a4=True)
            assert check_inputs(control, world) == "setup: the input left the breath's light on", \
                "removing the repaint guard was not detected"
            print("PASS repaint negative control")
            with rust_preview.dependency_control_batch(a4=True) as build:
                control = build([], dependencies=[LANDING])
                assert check_inputs(control, world) == "the input left the breath's light on", \
                    "removing the landing was not detected"
            print("PASS landing negative control")


if __name__ == "__main__":
    main()
