#!/usr/bin/env python3
"""Host tests and negative controls for A4's stabilized, RTC-shared battery estimator."""
import argparse
import os
from pathlib import Path
import struct
import subprocess
import sys

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))

import host_common
import preview_driver
import rust_preview
from host_objects import compiler_environment

FIXTURE = ROOT / "tests/a4_battery"
NATIVE = ROOT / "rust/salamander/board/native"
RUSTC = ROOT / ".toolchain/rust/toolchain/bin/rustc"
CORE_BATTERY = ROOT / "rust/core/src/a4_battery.rs"
CORE_WIRE = ROOT / "rust/core/src/wire.rs"
BOARD_FFI = ROOT / "rust/salamander/board/a4_battery.rs"
BOARD_HARDWARE = ROOT / "rust/salamander/board/hardware.rs"
HARDWARE_CPP = NATIVE / "hardware.cpp"
RAW_BATTERY_TEST = FIXTURE / "raw_battery.rs"
FAKE_HEADERS = (
    "BoardConfig.h",
    "sdkconfig.h",
    "Esp.h",
    "esp_attr.h",
    "esp_system.h",
    "esp_mac.h",
    "esp_random.h",
    "freertos/FreeRTOS.h",
    "freertos/task.h",
)

# Raw ADC mV values before EEGO_A4's 1.559x divider (e.g. 2655 * 1.559 = 4139.1 -> 4139 mV).
ADC_4139 = 2655  # 4139 mV -> raw 100%
ADC_4113 = 2638  # 4113 mV -> raw 90% (within 25 mV of 4130 -> holds 100%!)
ADC_4103 = 2632  # 4103 mV -> raw 90% (below 4130 - 25 = 4105 -> drops to 90%)
ADC_4147 = 2660  # 4147 mV -> raw 100% (within 25 mV of 4130 -> holds 90%!)
ADC_4156 = 2666  # 4156 mV -> raw 100% (above 4130 + 25 = 4155 -> rises to 100%)
ADC_3804 = 2440  # 3804 mV -> raw 40% (large drop from 100% -> jumps to 50%)
ADC_3720 = 2386  # 3720 mV -> raw 20%
ADC_3710 = 2380  # 3710 mV -> raw 20% (exact 10%/20% boundary)
ADC_3709 = 2379  # 3709 mV -> raw 10% (1 mV below 10%/20% boundary)
ADC_3685 = 2364  # 3685 mV -> raw 10% (holds retained 20% at 3710 - 25)
ADC_3684 = 2363  # 3684 mV -> raw 10% (drops retained 20% to 10%)

CORE_CONTROLS = (
    (
        "hysteresis-removed",
        "pub const HYSTERESIS_MV: u16 = 25;",
        "pub const HYSTERESIS_MV: u16 = 0;",
        "hysteresis failed to hold 100% inside deadband",
    ),
    (
        "median-removed",
        "    samples[SAMPLE_COUNT / 2]",
        "    samples[0]",
        "median failed to reject",
    ),
    (
        "rtc-restore-removed",
        "        decode_rtc(rtc_words)",
        "        None",
        "retained RTC anchor did not prevent 100% -> 90% bounce",
    ),
    (
        "rtc-checksum-removed",
        "    if words[3] != rtc_checksum([words[0], words[1], words[2]]) {\n        return None;\n    }",
        "    let _ = rtc_checksum([words[0], words[1], words[2]]);",
        "corrupt RTC accepted after bit flip",
    ),
    (
        "reserved-bits-guard-removed",
        "    if (words[2] >> 26) != 0 {\n        return None;\n    }",
        "",
        "forged reserved bits accepted",
    ),
    (
        "stat-glitch-qualification-removed",
        "    } else if let Some(prev) = previous {\n        prev.charging\n    } else {",
        "    } else {\n        let _ = previous;",
        "mixed STAT burst",
    ),
    (
        "zero-mv-stat-transition-lost",
        "        if let Some(prev) = previous\n"
        "            && charging != prev.charging\n"
        "            && let Some(encoded) = encode_rtc(SettledEstimate {\n"
        "                percentage: prev.percentage,\n"
        "                millivolts: prev.millivolts,\n"
        "                charging,\n"
        "                reanchor: true,\n"
        "            })\n"
        "        {\n"
        "            *rtc_words = encoded;\n"
        "        }",
        "",
        "failed ADC burst undid qualified unplug",
    ),
)

CPP_CONTROLS = (
    (
        "cold-boot-discard-removed",
        "    const bool discard_retained = !a4BatteryBootChecked && !a4_reset_preserves_battery();",
        "    const bool discard_retained = false; (void)a4_reset_preserves_battery;",
        "cold power-on kept stale RTC estimate",
    ),
    (
        "boot-checked-latch-removed",
        "    a4BatteryBootChecked = true;",
        "    // latch removed",
        "same-boot read lost hysteresis on cold boot",
    ),
)

BRIDGE_LIB_SRC = """
#[path = "raw_battery.rs"]
pub mod hardware;
#[path = "a4_battery_ffi.rs"]
mod a4_battery;
"""

CORE_CRATE_SRC = """
#![no_std]
pub mod wire;
#[cfg(feature = "a4")]
pub mod a4_battery;
"""


def verify_fixture_contracts():
    for rel in FAKE_HEADERS:
        assert (FIXTURE / "fakes" / rel).is_file(), f"missing fake header: {rel}"
    prod_hw = BOARD_HARDWARE.read_text()
    test_raw = RAW_BATTERY_TEST.read_text()
    struct_block = """#[repr(C)]
pub(crate) struct RawBattery {
    pub(crate) percentage: u16,
    pub(crate) millivolts: u16,
    pub(crate) percentage_known: u8,
    pub(crate) millivolts_known: u8,
    pub(crate) charging_known: u8,
    pub(crate) charging: u8,
}"""
    assert struct_block in prod_hw, "production RawBattery layout changed; update raw_battery.rs"
    assert struct_block.splitlines()[1:] == [
        line for line in test_raw.splitlines() if "RawBattery {" in line or "pub(crate)" in line or line == "}"
    ][:8], "raw_battery.rs diverged from hardware.rs"


def csv7(value, *, override=None):
    values = [value] * 7
    if override:
        for index, sample in override.items():
            values[index] = sample
    return ",".join(str(v) for v in values)


def parse_lines(stdout):
    rows = []
    for line in stdout.strip().splitlines():
        row = {}
        for part in line.split():
            key, value = part.split("=", 1)
            row[key] = int(value)
        rows.append(row)
    return rows


def build_core_and_bridge(scratch, core_source, *, env, label):
    stage = scratch / f"rust-{label}"
    stage.mkdir()
    (stage / "lib.rs").write_text(CORE_CRATE_SRC)
    (stage / "wire.rs").write_text(CORE_WIRE.read_text())
    (stage / "a4_battery.rs").write_text(core_source)
    (stage / "bridge.rs").write_text(BRIDGE_LIB_SRC)
    (stage / "raw_battery.rs").write_text(RAW_BATTERY_TEST.read_text())
    (stage / "a4_battery_ffi.rs").write_text(BOARD_FFI.read_text())

    core_rlib = stage / "libnewt_core.rlib"
    subprocess.run(
        [RUSTC, "--edition=2024", "--crate-type=rlib", "--crate-name=newt_core",
         "--cfg", 'feature="a4"', "-Dwarnings", stage / "lib.rs", "-o", core_rlib],
        cwd=stage, env=env, check=True,
    )
    bridge_lib = stage / "liba4_battery_bridge.a"
    subprocess.run(
        [RUSTC, "--edition=2024", "--crate-type=staticlib", "--crate-name=a4_battery_bridge",
         "-Dwarnings", "--extern", f"newt_core={core_rlib}",
         stage / "bridge.rs", "-o", bridge_lib],
        cwd=stage, env=env, check=True,
    )
    core_bin = stage / "core_test"
    (stage / "core_test.rs").write_text((FIXTURE / "core_test.rs").read_text())
    subprocess.run(
        [RUSTC, "--edition=2024", "-Cpanic=abort", "-Dwarnings", "-Adead_code",
         "--extern", f"newt_core={core_rlib}",
         stage / "core_test.rs", "-o", core_bin],
        cwd=stage, env=env, check=True,
    )
    return core_bin, bridge_lib


def build_native_driver(scratch, hardware_source, bridge_lib, *, env, label):
    compiler = [
        host_common.COMPILER, "--no-default-config", "-std=c++17",
        "-Wall", "-Wextra", "-Werror", "-pedantic", *host_common.SANITIZERS,
        "-DFREEINK_DEVICE_EEGO_A4=1",
        "-I", FIXTURE / "fakes",
        "-I", NATIVE,
    ]
    if hardware_source == HARDWARE_CPP.read_text():
        hw_path = HARDWARE_CPP
    else:
        mirror = scratch / f"mirror-{label}" / "rust/salamander/board/native"
        mirror.mkdir(parents=True)
        (mirror / "hardware.cpp").write_text(hardware_source)
        (mirror / "hardware.h").symlink_to(NATIVE / "hardware.h")
        input_dir = scratch / f"mirror-{label}" / "rust/salamander/input/native"
        input_dir.mkdir(parents=True)
        (input_dir / "a4_input_compile_contract.h").symlink_to(
            ROOT / "rust/salamander/input/native/a4_input_compile_contract.h"
        )
        device_dir = scratch / f"mirror-{label}" / "rust/salamander/device/native"
        device_dir.mkdir(parents=True)
        (device_dir / "target_contract.h").symlink_to(
            ROOT / "rust/salamander/device/native/target_contract.h"
        )
        hw_path = mirror / "hardware.cpp"

    program = scratch / f"battery-{label}"
    subprocess.run(
        [*compiler, hw_path, FIXTURE / "battery_test.cpp", bridge_lib, "-o", program],
        cwd=ROOT, env=env, check=True,
    )
    return program


def run_boot_scenarios(program, scratch, env):
    rtc = scratch / "rtc.bin"
    rtc.unlink(missing_ok=True)

    def boot(reset, *reads):
        args = [program, rtc, reset]
        for charging_bits, samples in reads:
            args.extend([str(charging_bits), samples])
        res = subprocess.run(args, cwd=scratch, env=env, capture_output=True, text=True)
        assert res.returncode == 0, res.stderr
        return parse_lines(res.stdout)

    # 1. Cold power-on with random/corrupt pre-boot RTC initializes cleanly from median,
    #    rejecting outliers in the 7-sample burst, then holds 100% on a same-boot sag.
    rtc.write_bytes(b"\xde\xad\xbe\xef" * 4)
    rows = boot(
        "poweron",
        ("0000000", csv7(ADC_4139, override={0: 1000, 6: 3300})),
        ("0000000", csv7(ADC_4113)),
    )
    assert rows[0]["pct"] == 100 and rows[0]["mv"] == 4139 and rows[0]["pk"] == 1
    assert rows[1]["pct"] == 100 and rows[1]["mv"] == 4113, (
        f"same-boot read lost hysteresis on cold boot: {rows}"
    )

    # 2. Soft restart (Home -> Update / Add books) carries the settled 100% RTC anchor,
    #    preventing 100% -> 90% bounce on transient sag, then steps down past deadband.
    rows = boot(
        "sw",
        ("0000000", csv7(ADC_4113)),  # Update entry sag -> stays 100%
        ("0000000", csv7(ADC_4103)),  # Genuine drain past deadband -> 90%
        ("0000000", csv7(ADC_4147)),  # Rebound inside deadband -> stays 90%
        ("0010000", csv7(ADC_4147)),  # Isolated 1/7 STAT glitch -> stays 90%, ch=0!
        ("1111000", csv7(ADC_4147)),  # Mixed 4/7 STAT glitch -> stays 90%, ch=0!
    )
    assert [r["pct"] for r in rows] == [100, 90, 90, 90, 90], f"soft restart hysteresis failed: {rows}"
    assert [r["ch"] for r in rows] == [0, 0, 0, 0, 0], f"STAT glitch flipped charging: {rows}"

    # 3. Deep-sleep wake carries the retained 90% anchor across sleep, then rises past deadband.
    rows = boot(
        "deepsleep",
        ("0000000", csv7(ADC_4147)),  # Rebound inside deadband -> stays 90%
        ("0000000", csv7(ADC_4156)),  # Genuine rise past deadband -> 100%
    )
    assert [r["pct"] for r in rows] == [90, 100], f"deep-sleep wake retention failed: {rows}"

    # 4. Cold power-on with a VALID stale RTC slot (100% in rtc.bin) MUST discard it.
    rows = boot("poweron", ("0000000", csv7(ADC_4113)))
    assert rows[0]["pct"] == 90, f"cold power-on kept stale RTC estimate: {rows}"

    # 5. Brownout and panic resets also discard stale RTC.
    for abnormal in ("brownout", "panic"):
        boot("sw", ("0000000", csv7(ADC_4156)))  # valid 100% in rtc.bin
        rows = boot(abnormal, ("0000000", csv7(ADC_4113)))
        assert rows[0]["pct"] == 90, f"{abnormal} reset kept stale RTC estimate: {rows}"

    # 6. Cold boot with failed first ADC (0 mV) clears stale 100% RTC so Call 2 seeds fresh 90%.
    boot("sw", ("0000000", csv7(ADC_4156)))  # valid 100% in rtc.bin
    rows = boot(
        "poweron",
        ("0000000", csv7(0)),
        ("0000000", csv7(ADC_4113)),
    )
    assert rows[0]["pk"] == 0 and rows[0]["mk"] == 0
    assert rows[1]["pct"] == 90, f"stale RTC survived failed cold-boot read: {rows}"

    # 7. Corrupt RTC on soft restart falls back cleanly to fresh median sample.
    boot("sw", ("0000000", csv7(ADC_4156)))
    raw = bytearray(rtc.read_bytes())
    raw[12] ^= 0x01
    rtc.write_bytes(raw)
    rows = boot("sw", ("0000000", csv7(ADC_4113)))
    assert rows[0]["pct"] == 90, f"corrupt RTC was not discarded on sw reset: {rows}"

    # 8. Genuine unanimous plug/unplug transitions re-anchor immediately; transient 0 mV
    #    on warm boot preserves RTC; unplug/plug during 0 mV persists across a subsequent STAT glitch.
    rows = boot(
        "sw",
        ("1111111", csv7(ADC_4147)),  # plugged in (7/7 HIGH) -> re-anchors immediately to 100%
        ("1111111", csv7(0)),         # transient 0 mV, still charging -> unknown, RTC preserved
        ("1111111", csv7(ADC_4113)),  # still charging, inside deadband -> holds 100%
        ("0000000", csv7(0)),         # unanimous unplug during 0 mV ADC fault -> persists ch=0 + reanchor
        ("0010000", csv7(ADC_4113)),  # 1/7 STAT glitch after unplug -> stays ch=0, re-anchors 90%
        ("1111111", csv7(0)),         # unanimous plug-in during 0 mV ADC fault -> persists ch=1 + reanchor
        ("1111110", csv7(ADC_4147)),  # 6/7 STAT glitch after plug-in -> stays ch=1, re-anchors 100%
        ("0000000", csv7(ADC_3804)),  # unplug + large drop -> jumps directly to 40%
    )
    assert rows[0]["pct"] == 100 and rows[0]["ch"] == 1
    assert rows[1]["pk"] == 0 and rows[1]["mk"] == 0 and rows[1]["ck"] == 1 and rows[1]["ch"] == 1
    assert rows[2]["pct"] == 100 and rows[2]["ch"] == 1
    assert rows[3]["pk"] == 0 and rows[3]["ch"] == 0
    assert rows[4]["pct"] == 90 and rows[4]["ch"] == 0
    assert rows[5]["pk"] == 0 and rows[5]["ch"] == 1
    assert rows[6]["pct"] == 100 and rows[6]["ch"] == 1
    assert rows[7]["pct"] == 40 and rows[7]["ch"] == 0

    # 9. Low-battery operational gate boundary (10%/20% notch at 3710 mV):
    #    retained 20% holds at 3685 mV and drops to 10% at 3684 mV; fresh cold boot uses 3710 mV.
    rows = boot(
        "poweron",
        ("0000000", csv7(ADC_3720)),  # fresh 20%
        ("0000000", csv7(ADC_3709)),  # holds 20%
        ("0000000", csv7(ADC_3685)),  # exact lower hysteresis floor -> holds 20%
        ("0000000", csv7(ADC_3684)),  # past floor -> drops to 10%
    )
    assert [r["pct"] for r in rows] == [20, 20, 20, 10], f"low-battery retained gate failed: {rows}"
    assert boot("poweron", ("0000000", csv7(ADC_3709)))[0]["pct"] == 10
    assert boot("poweron", ("0000000", csv7(ADC_3710)))[0]["pct"] == 20

    # Verify RTC file is exactly 16 bytes (4 x u32) and valid magic after run.
    magic, version = struct.unpack_from("<II", rtc.read_bytes(), 0)
    assert magic == int.from_bytes(b"NBAT", "little") and version == 1


def check_add_books_admission_paint_consistency(scratch):
    """Prove A4 Add Books pre-restart admission reuses its exact reading for the painted Charge page."""
    from a4_touch_journey_test import panel_tap

    firmware = rust_preview.build(a4=True)
    # Home's Books tile -> Add books tile.
    taps = [panel_tap(112, 658), panel_tap(120, 250)]

    def render_add_books_page(name, sequence, *, add_books_env=None):
        world = scratch / f"preview-{name}"
        world.mkdir()
        options = preview_driver.parse(["--library-fixture", "empty", "--telemetry", "unknown"])
        preview_driver.world(firmware, world, options, a4=True)
        rust_preview.run(firmware, world, preview_driver.SKIP_QUICK_START)
        preview_driver.write_conf(world, {"a4.battery.sequence": sequence})
        (world / "touch.txt").write_text("".join(f"{x} {y} {ms}\n" for x, y, ms in taps))
        prev = os.environ.get("NEWT_PREVIEW_ADD_BOOKS")
        if add_books_env is None:
            os.environ.pop("NEWT_PREVIEW_ADD_BOOKS", None)
        else:
            os.environ["NEWT_PREVIEW_ADD_BOOKS"] = add_books_env
        try:
            frames, _ = rust_preview.run(firmware, world, [10, 11], boot_kind="power-on")
        finally:
            if prev is None:
                os.environ.pop("NEWT_PREVIEW_ADD_BOOKS", None)
            else:
                os.environ["NEWT_PREVIEW_ADD_BOOKS"] = prev
        assert frames, f"{name} produced no frames"
        return frames[-1]

    def body_only(frame):
        # Native A4 framebuffer is 768x552 (96 bytes/row), with portrait (x, y) mapped to
        # native (y, 551 - x); drop the top 96 portrait rows (first 12 bytes of each row)
        # so page-body comparisons are independent of the rendered battery percentage.
        assert len(frame) == 552 * 96
        return b"".join(frame[row * 96 + 12 : (row + 1) * 96] for row in range(552))

    # Independent page witnesses: Paused (card fault), Charge (-1 and 10%), and Ready (20%).
    paused_page = render_add_books_page("paused", "10", add_books_env="paused")
    unknown_charge = render_add_books_page("unknown", "-1")
    ten_charge = render_add_books_page("ten", "10")
    ready_twenty = render_add_books_page("ready", "20")
    assert body_only(unknown_charge) == body_only(ten_charge), (
        "unknown and 10% Charge baselines should share the same Charge page body"
    )
    assert len({body_only(paused_page), body_only(ten_charge), body_only(ready_twenty)}) == 3, (
        "Paused, Charge, and Ready must render three distinct page bodies"
    )
    assert unknown_charge != ten_charge, "status bar must distinguish unknown vs 10%"
    # Differing sequences: Home=73%, Books=73%, Add books admission=-1 / 10% / 20%,
    # followed by an opposite percentage if a second read were erroneously taken before paint.
    differing_unknown = render_add_books_page("differing-unknown", "73,73,-1,20")
    differing_ten = render_add_books_page("differing-ten", "73,73,10,20")
    differing_ready = render_add_books_page("differing-ready", "73,73,20,10")
    assert differing_unknown == unknown_charge, (
        "Add Books admission took a second battery read before painting Charge page (unknown -> 20%)"
    )
    assert differing_ten == ten_charge, (
        "Add Books admission took a second battery read before painting Charge page (10% -> 20%)"
    )
    assert differing_ready == ready_twenty, (
        "Add Books admission took a second battery read before painting Ready page (20% -> 10%)"
    )
    print("PASS A4 Add Books pre-restart admission reuses its battery reading for Charge and Ready paint", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--negative-controls", action="store_true")
    args = parser.parse_args()
    verify_fixture_contracts()
    env = compiler_environment(ROOT)
    core_source = CORE_BATTERY.read_text()
    hw_source = HARDWARE_CPP.read_text()

    with host_common.fixture_build_root("a4-battery") as scratch:
        core_bin, bridge_lib = build_core_and_bridge(scratch, core_source, env=env, label="positive")
        res = subprocess.run([core_bin], cwd=scratch, env=env, capture_output=True, text=True)
        assert res.returncode == 0, res.stdout + res.stderr
        print(res.stdout.strip(), flush=True)

        native_bin = build_native_driver(scratch, hw_source, bridge_lib, env=env, label="positive")
        run_boot_scenarios(native_bin, scratch, env)
        print("PASS A4 hardware.cpp cold-boot, soft-restart, deep-sleep, STAT glitch, low-battery and corruption scenarios", flush=True)

        check_add_books_admission_paint_consistency(scratch)

        if args.negative_controls:
            for name, before, after, witness in CORE_CONTROLS:
                assert core_source.count(before) == 1, f"missing unique anchor for {name}"
                mutated = core_source.replace(before, after, 1)
                mutant_bin, _ = build_core_and_bridge(scratch, mutated, env=env, label=name)
                result = subprocess.run([mutant_bin], cwd=scratch, env=env, capture_output=True, text=True)
                assert result.returncode != 0 and witness in result.stderr, (
                    f"negative control {name} did not catch mutation: {result.stderr}"
                )
                print(f"PASS {name} negative control", flush=True)

            for name, before, after, witness in CPP_CONTROLS:
                assert hw_source.count(before) == 1, f"missing unique anchor for {name}"
                mutated = hw_source.replace(before, after, 1)
                mutant_bin = build_native_driver(scratch, mutated, bridge_lib, env=env, label=name)
                caught = None
                try:
                    run_boot_scenarios(mutant_bin, scratch, env)
                except AssertionError as error:
                    caught = str(error)
                assert caught is not None and witness in caught, (
                    f"negative control {name} did not catch mutation: {caught!r}"
                )
                print(f"PASS {name} negative control", flush=True)


if __name__ == "__main__":
    main()
