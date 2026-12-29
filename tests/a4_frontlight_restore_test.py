#!/usr/bin/env python3
"""Virtual A4: the frontlight follows its durable newt_light record at every boot."""
from pathlib import Path
import shutil
import struct
import sys

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
import host_common
import preview_driver
import rust_preview
from gate_tier import negative_controls
from a4_clock_update_test import BACK, CONFIRM, OPEN_UPDATE, retained_update, settings_row
from a4_touch_journey_test import panel_tap

NEXT, POWER = 3, 6
OPEN_BOOK = (panel_tap(110, 660), panel_tap(390, 250))
RESTORE = ("home_startup.rs",
           "        #[cfg(feature = \"a4\")]\n        self.light.restore(&mut NvsBlobBackend::new(&mut self.nvs), &mut self.bus.board);\n",
           "")
POLL = ("app_runtime/run_loop.rs",
        "        #[cfg(feature = \"a4\")]\n        if home.light.pending() {\n"
        "            home.light.poll(home.bus.board.millis(), &mut home.bus.board);\n        }\n",
        "")
DARKEN = ("app_runtime/run_loop.rs",
          "        home.light.darken(&mut home.bus.board);\n", "        let _ = home;\n")
DARKEN_LATE = ("app_runtime/run_loop.rs", "    task.with_suspended(|suspended, input| newt_c3_board",
               "    home.light.darken(&mut home.bus.board);\n"
               "    task.with_suspended(|suspended, input| newt_c3_board")
DARKEN_ALWAYS = ("app_runtime/run_loop.rs", "(action == Action::Sleep).then(|| SleepAttempt::begin(",
                 "true.then(|| SleepAttempt::begin(")
RELIGHT = ("app_runtime/run_loop.rs", "        self.abandon(home);\n", "        let _ = self;\n")
# No scripted card fault reaches the reader's failed exit from a settled page, so this build forces it.
FAILED_EXIT = ("reader_image_action.rs",
               "match self.operate_action_image(home, ui, logical, events, action, cache_first) {",
               "match if action == Action::Sleep { Err(crate::reader_book::BookFailure::Source) }\n"
               "                else { self.operate_action_image(home, ui, logical, events, action, cache_first) } {")
STAY_DARK = ("app_runtime/run_loop.rs", "{ attempt.abandon(home); }", "{ let _ = attempt; }")
SLEEP_TRACE = {"a4.frontlight.trace": 1, "card.trace": "/newt-sd", "card.trace.panel": 1, "card.trace.calls": 1,
               "card.trace.time": 1}
# The sample book's title record. Refusing its first save leaves the retry to the reader's exit.
TITLE = "/newt-sd/Newt/Cache/Meta/SNHJG5JI.STM"


def fnv32(data):
    checksum = 2166136261
    for byte in data:
        checksum = ((checksum ^ byte) * 16777619) & 0xffffffff
    return checksum


def nwtl(enabled, brightness, warmth, sequence=1, damaged=False):
    record = struct.pack("<4sIII", b"NWTL", 1, sequence, enabled | brightness << 8 | warmth << 16)
    return record + struct.pack("<I", fnv32(record) ^ damaged)


LIT = nwtl(1, 80, 70, sequence=3)


def light(world):
    """(warm, cool) codes the LM3630A drives, or None while it is dark, and its register writes."""
    hwen, registers, writes = 0, {}, 0
    log = world / "frontlight.log"
    for line in log.read_text().splitlines() if log.exists() else []:
        kind, *values = line.split()
        if kind == "hwen":
            hwen = int(values[0])
        else:
            registers[int(values[0], 16)] = int(values[1], 16)
            writes += 1
    control = registers.get(0, 0) if hwen else 0
    warm = registers[3] if control & 4 else 0
    cool = registers[4] if control & 2 else 0
    return ((warm, cool) if warm or cool else None), writes


def prepare(world, slots, conf=None):
    preview_driver.fresh(world)
    (world / "frontlight.log").unlink(missing_ok=True)
    folder = world / "nvs/newt_light"
    folder.mkdir(parents=True, exist_ok=True)
    for index in range(2):
        (folder / f"slot{index}").unlink(missing_ok=True)
    for index, record in enumerate(slots):
        if record:
            (folder / f"slot{index}").write_bytes(record)
    preview_driver.write_conf(world, {"a4.frontlight": conf or "present"})
    return folder


def boot(firmware, world, slots, keys=(), kind="power-on", conf=None):
    """One boot over exactly these newt_light slots; returns the light it left."""
    folder = prepare(world, slots, conf)
    rust_preview.run(firmware, world, keys, boot_kind=kind)
    assert [path.read_bytes() for path in sorted(folder.glob("slot*"))] == [r for r in slots if r], \
        "a boot changed the newt_light record"
    return light(world)


# 80% is level 204: 70% of its current is 204 - 35.8 ln(10/7) and 30% is 204 - 35.8 ln(10/3).
WARM_80 = (191, 161)


def check_update(firmware, world):
    on = LIT
    off = nwtl(0, 80, 70, sequence=4)
    wifi = [*settings_row(6), CONFIRM]
    for entry, slots, fault, expected in (
        (OPEN_UPDATE, [on], None, WARM_80),
        (wifi, [on], "flaky", WARM_80),
        (wifi, [on, off], None, None),
        (OPEN_UPDATE, [], None, None),
        (wifi, [nwtl(1, 80, 70, damaged=True)], None, None),
        (OPEN_UPDATE, [on], "absent", None),
    ):
        # Legacy separate boots still need their own cold restore.
        retained_update(world, wifi=entry == wifi)
        folder = prepare(world, slots, fault)
        assert rust_preview.boot(firmware, world, [], "software") == ("idle", [])
        log = (world / "serial.log").read_text()
        assert "Newt update mode start:" in log
        if entry == wifi:
            assert "Newt Wi-Fi scan:" in log
        if light(world)[0] != expected:
            return "retry" if fault == "flaky" else "restore"
        assert [p.read_bytes() for p in sorted(folder.glob("slot*"))] == slots

    for entry in (OPEN_UPDATE, wifi):
        prepare(world, [on])
        assert rust_preview.boot(firmware, world, [*entry, BACK], "power-on") == ("idle", [])
        assert "Newt update mode start:" in (world / "serial.log").read_text()
        assert light(world)[0] == WARM_80, "in-process visit lost the saved light"
    retained_update(world)
    prepare(world, [on])
    assert rust_preview.boot(firmware, world, [BACK], "software") == ("restart", [])
    state, writes = light(world)
    if state is not None or not writes:
        return "shutdown"
    assert (world / "nvs/newt_light/slot0").read_bytes() == on


def press(firmware, world, keys, fault):
    """Open a book from Home, then press `keys`; returns the trace from the first press on."""
    folder = prepare(world, [LIT])
    preview_driver.write_conf(world, {"a4.frontlight": "present", **SLEEP_TRACE,
                                      "store.refuse": f"card-write:{TITLE}", **fault})
    (world / "touch.txt").write_text("".join("%d %d %d\n" % tap for tap in OPEN_BOOK))
    (world / "card-trace.txt").unlink(missing_ok=True)
    rust_preview.run(firmware, world, (10, 11, *keys))
    assert [p.read_bytes() for p in sorted(folder.glob("slot*"))] == [LIT], "a press changed the newt_light record"
    rows = [line.split()[1:] for line in (world / "card-trace.txt").read_text().splitlines()]
    return rows[next(at for at, row in enumerate(rows) if row[0] == "physical") + 1:]


def add_sample_book(firmware, world):
    rust_preview.run(firmware, world, preview_driver.SKIP_QUICK_START)
    books = world / "card/Newt/Books"
    books.mkdir(parents=True)
    shutil.copyfile(preview_driver.SAMPLE, books / "Lantern.epub")


def check_sleep(firmware, world):
    """Power puts the light out before any card write or paint, and it comes back if sleep is refused."""
    add_sample_book(firmware, world)
    for fault in ({}, {"sleep.refuse_wake": "1"}):
        rows = press(firmware, world, (POWER,), fault)
        steps = [row[0] for row in rows]
        painted = next(at for at, step in enumerate(steps) if step.startswith(("binary-", "gray-")))
        off = steps.index("light-off") if "light-off" in steps else len(steps)
        if painted < off:
            return "the sleep picture painted under a running light"
        if "card-write" in steps[:off]:
            return "Power wrote to the card under a running light"
        if not fault:
            assert ["card-write", TITLE] in rows, "the reader's exit had no title to save"
            assert "sleep" in steps and "light-on" not in steps, "the light came back on for sleep"
            assert light(world)[0] is None, "sleep left the light on"
        elif light(world)[0] != WARM_80:
            return "a refused sleep left the light off"
        else:
            assert steps.count("light-on") == 1, "a refused sleep relit the light more than once"
    rows = press(firmware, world, (NEXT, BACK), {})
    assert sum(row[0].startswith("binary-") for row in rows) > 1, "the page turn and Back never painted"
    if any(row[0].startswith("light-") for row in rows):
        return "a press other than Power switched the light"
    return None


def check(firmware, world):
    on = LIT
    if boot(firmware, world, [on])[0] != WARM_80:
        return "cold boot did not restore On at 80% brightness and 70% warmth"
    assert boot(firmware, world, [on, nwtl(0, 80, 70, sequence=4)])[0] is None, "explicit Off lit the light"
    assert boot(firmware, world, [])[0] is None, "a missing record lit the light"
    assert boot(firmware, world, [nwtl(1, 80, 70, damaged=True)])[0] is None, "a damaged record lit the light"
    assert boot(firmware, world, [nwtl(1, 0, 70)])[0] is None, "a zero-level record lit the light"
    if boot(firmware, world, [on], conf="flaky")[0] != WARM_80:
        return "a refused restore write was never retried"
    for fault in ("absent", "fault"):
        assert boot(firmware, world, [on], conf=fault) == (None, 0), f"{fault} probe wrote the light"

    # Sleep powers the light down; the wake boot follows NVS, not anything retained.
    assert boot(firmware, world, [on], keys=(POWER,))[0] is None, "sleep left the light on"
    assert (world / "retained.bin").is_file()
    off = nwtl(0, 80, 70, sequence=4)
    assert boot(firmware, world, [on, off], kind="deep-sleep")[0] is None, "wake ignored a durable Off"
    boot(firmware, world, [off], keys=(POWER,))
    assert boot(firmware, world, [on, nwtl(1, 80, 70, sequence=5)], kind="deep-sleep")[0] == WARM_80, \
        "wake did not restore a durable On"
    print("PASS Virtual A4 frontlight: cold boot and wake follow newt_light; a refused write is "
          "retried; Off, missing, damaged and failed probes stay dark")


def main():
    firmware = rust_preview.build(a4=True)
    with host_common.native_fixture_root() as world:
        rust_preview.run(firmware, world, preview_driver.SKIP_QUICK_START)
        failure = check(firmware, world)
        assert failure is None, failure
        failure = check_update(firmware, world)
        assert failure is None, failure
        print("PASS Virtual A4 Update and Wi-Fi restore newt_light and power down before restart")
        if negative_controls(__file__):
            control = rust_preview.build([RESTORE], a4=True)
            assert check(control, world) is not None, "removing the durable restore still lit the light"
            print("PASS restore negative control")
            control = rust_preview.build([POLL], a4=True)
            assert check(control, world) == "a refused restore write was never retried", \
                "removing the run-loop retry still relit the light"
            print("PASS retry negative control")
            for name, source, statement in (
                ("restore", "update_state.rs",
                 "light.restore(&mut crate::nvs::NvsBlobBackend::new(&mut self.nvs), board);"),
                ("retry", "update_ui.rs", "self.light.poll(self.bus.board.millis(), &mut self.bus.board);"),
                ("shutdown", "update_mode.rs", "ui.bus.board.apply(Frontlight::DEFAULT);"),
            ):
                control = rust_preview.build([(source, statement, f"if false {{ {statement} }}")], a4=True)
                assert check_update(control, world) == name, f"removing Update {name} was not detected"
                print(f"PASS Update frontlight {name} negative control")
    # Each sleep starts from its own first boot, so its taps and card writes repeat.
    with host_common.native_fixture_root() as world:
        failure = check_sleep(firmware, world)
        assert failure is None, failure
    print("PASS Virtual A4 sleep darkens the light before its paint and card writes; a refused sleep relights it once; other presses leave it alone")
    if negative_controls(__file__):
        for edits, expected in (([DARKEN], "the sleep picture painted under a running light"),
                                ([DARKEN, DARKEN_LATE], "Power wrote to the card under a running light"),
                                ([RELIGHT], "a refused sleep left the light off"),
                                ([DARKEN_ALWAYS], "a press other than Power switched the light")):
            control = rust_preview.build(edits, a4=True)
            with host_common.native_fixture_root() as world:
                assert check_sleep(control, world) == expected, expected
            print(f"PASS sleep negative control: {expected}")
        for edits, left in (([FAILED_EXIT], WARM_80), ([FAILED_EXIT, STAY_DARK], None)):
            control = rust_preview.build(edits, a4=True)
            with host_common.native_fixture_root() as world:
                add_sample_book(control, world)
                steps = [row[0] for row in press(control, world, (POWER,), {})]
                assert "light-off" in steps and "sleep" not in steps, "the failed exit still slept"
                assert light(world)[0] == left, "a failed exit's light"
                assert steps.count("light-on") == (left is not None), "a failed exit's relights"
        print("PASS a reader exit that fails instead of sleeping relights the frontlight, with its negative control")


if __name__ == "__main__":
    main()
