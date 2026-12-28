#!/usr/bin/env python3
"""Host witnesses for the real A4 bus port, with a deterministic driver fake."""
import argparse
import configparser
import fnmatch
from pathlib import Path
import subprocess
import sys

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))

import host_common
from host_objects import compiler_environment

FIXTURE = ROOT / "tests/a4_i2c"
PORT = ROOT / "rust/salamander/board/native/a4_i2c.cpp"
CLIENTS = tuple(PORT.with_name(f"a4_{name}.cpp") for name in ("touch", "clock", "frontlight", "panel", "gauge"))
GSL_INCLUDE = ROOT / "vendor/freeink-sdk/libs/hardware/InputManager/src"
C3 = ROOT / ".toolchain/platformio/packages/toolchain-riscv32-esp/bin"
# The upload ends before a Wi-Fi session raises its fence and before an image
# is confirmed. These callers are SDK-bound, so the host checks their text.
BARRIERS = (
    (ROOT / "rust/firmware/native/wifi.cpp",
     "  if (raised) salamander::a4::finish_touch();\n#endif\n  newt::firmware::fenceFlashForWifi(raised != 0);"),
    (ROOT / "rust/salamander/board/native/image.cpp",
     "    salamander::a4::finish_touch();\n#endif\n    return esp_ota_mark_app_valid_cancel_rollback();"),
)
CONTROLS = (
    ("serialize", "    if (xSemaphoreTake(mutex, LockTicks) != pdTRUE) return ESP_ERR_TIMEOUT;",
     "    xSemaphoreTake(mutex, LockTicks);", "two transactions overlapped"),
    ("lease-wait", "owner && owner != self;", "owner && owner != self && false;",
     "a light change failed against the touch upload"),
    ("suspend-bus", "    xSemaphoreTake(mutex, portMAX_DELAY);", "",
     "panel suspended without bus exclusion"),
    ("sleep-teardown", "ready_bus.exchange(nullptr, std::memory_order_acq_rel)",
     "ready_bus.load(std::memory_order_acquire)", "sleep kept the bus published"),
    ("timeout", "constexpr int TransferMs = 4;", "constexpr int TransferMs = 5;",
     "driver wait budget changed"),
    ("recovery", "            reset(bus);", "            needs_reset = false;", "resets == 1 && damaged"),
    ("cooldown", "ResetCooldown = pdMS_TO_TICKS(250);", "ResetCooldown = pdMS_TO_TICKS(1);",
     "reset ran within cooldown"),
    ("failed-read", "        std::memset(bytes, 0, count);",
     "        if (result != ESP_ERR_INVALID_STATE) std::memset(bytes, 0, count);",
     "failed read retained stale bytes"),
)


def unbarriered(overrides=None):
    """Callers that no longer finish the touch upload first."""
    return [path.name for path, barrier in BARRIERS
            if (overrides or {}).get(path, path.read_text()).count(barrier) != 1]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--negative-controls", action="store_true")
    args = parser.parse_args()
    environment = compiler_environment(ROOT)
    assert unbarriered() == [], unbarriered()
    if args.negative_controls:
        for path, barrier in BARRIERS:
            dropped = path.read_text().replace(barrier, barrier.replace("salamander::a4::finish_touch();", ""))
            assert unbarriered({path: dropped}) == [path.name], path.name
        print("PASS unbarriered Wi-Fi and image confirmation negative controls", flush=True)
    print("PASS Wi-Fi sessions and image confirmation finish the touch upload first", flush=True)
    compiler = [host_common.COMPILER, "--no-default-config", "-std=c++17",
                "-Wall", "-Wextra", "-Werror", "-pedantic", *host_common.SANITIZERS, *host_common.THREAD_FLAGS]

    with host_common.fixture_build_root("a4-i2c") as scratch:
        # The shipped build enumerates its native objects. An accidental
        # addition of the port must also fail at the compiler boundary.
        config = configparser.ConfigParser()
        config.read(ROOT / "platformio-rust-app.ini")
        filters = config["env:newt_x3"]["build_src_filter"].split()
        for source in (PORT, *CLIENTS):
            path = source.relative_to(ROOT).as_posix()
            assert not any(fnmatch.fnmatchcase(path, rule[2:-1]) for rule in filters if rule.startswith("+<"))
            wrong_target = subprocess.run([C3 / "riscv32-esp-elf-g++", "-std=c++17", "-DFREEINK_DEVICE_X3=1",
                                           "-c", source, "-o", scratch / "x3.o"],
                                          cwd=ROOT, env=environment, capture_output=True, text=True)
            assert wrong_target.returncode and "A4 I2C port requires an A4 build" in wrong_target.stderr
        print("PASS A4 sources excluded from X3 and rejected if compiled there", flush=True)

        # Compile the same board ABI functions that own the display lock, with
        # GPIO, RTOS and SDK fakes in place of the device-only headers.
        inputs = PORT.parents[2] / "input/native"
        board = PORT.with_name("board.cpp").read_text()
        buttons = (inputs / "input_bridge.cpp").read_text()
        gray = PORT.with_name("grayscale.cpp").read_text()
        button_start = buttons.index("using salamander::a4::Buttons;")
        wake = "\n".join((
            buttons[button_start:buttons.index("#else", button_start)],
            board[board.index("static int32_t mount_sd("):board.index("uint32_t nb_millis(")],
            board[board.index("void nb_restart("):board.index("void nb_delay_ms(")],
            gray,
        ))
        (scratch / "sdkconfig.h").write_text(
            "#define CONFIG_IDF_TARGET_ESP32S3 1\n#define FREEINK_DRIVER_UC8279C 1\n#define FREEINK_CAP_TOUCH 1\n")

        worker = PORT.with_name("a4_display.cpp").read_text()

        def compile_wake(code, display=worker):
            (scratch / "a4_display.cpp").write_text(display)
            (scratch / "wake.inc").write_text(code)
            for path in (FIXTURE / "wake_test.cpp", scratch / "a4_display.cpp"):
                subprocess.run([*compiler, "-DFREEINK_DEVICE_EEGO_A4=1", "-I", scratch,
                                "-I", FIXTURE / "fakes", "-I", PORT.parent, "-I", inputs,
                                "-I", ROOT / "vendor/freeink-sdk/libs/display/FreeInkDisplay/include",
                                "-c", path, "-o", scratch / (path.stem + ".o")],
                               cwd=ROOT, env=environment, check=True)

        def run(source, name, clients=CLIENTS, overrides=()):
            program = scratch / name
            subprocess.run([*compiler, "-DFREEINK_DEVICE_EEGO_A4=1",
                            *("-I" + str(path) for path in overrides), "-I", FIXTURE / "fakes", "-I", PORT.parent,
                            "-I", FIXTURE, "-I", GSL_INCLUDE,
                            "-I", ROOT / "vendor/freeink-sdk/libs/hardware/BoardConfig/include",
                            "-I", ROOT / "vendor/freeink-sdk/libs/hardware/FrontlightManager/src", source, *clients, FIXTURE / "owner_test.cpp",
                            FIXTURE / "panel_fakes.cpp", FIXTURE / "task_fakes.cpp",
                            scratch / "wake_test.o", scratch / "a4_display.o", "-o", program],
                           cwd=ROOT, env=environment, check=True)
            return subprocess.run([program], cwd=scratch, env=environment,
                                  capture_output=True, text=True, timeout=15)

        compile_wake(wake)
        positive = run(PORT, "owner")
        assert positive.returncode == 0, positive.stderr
        print(positive.stdout.strip(), flush=True)
        if args.negative_controls:
            gate = "if (lock) xSemaphoreTake(lock, portMAX_DELAY);"
            assert worker.count(gate) == 1
            compile_wake(wake, worker.replace(gate, "").replace("if (lock) xSemaphoreGive(lock);", ""))
            result = run(PORT, "no-barrier")
            assert result.returncode and "display barrier" in result.stderr, result.stderr
            print("PASS display barrier negative control", flush=True)
            for name, removed, witness in (
                ("sleep-cache", "    discard_boot_clock();", "stale boot clock"),
                ("uncommitted", " && display.displayCommitted()", "failed panel published"),
            ):
                assert worker.count(removed) == 1
                compile_wake(wake, worker.replace(removed, ""))
                result = run(PORT, name)
                assert result.returncode and witness in result.stderr, (name, result.stderr)
                print(f"PASS {name} negative control", flush=True)
            start = "    salamander::a4::start_touch();\n"
            discard = "    salamander::a4::discard_boot_clock();\n"
            loan = "    auto* data = d.lendBuildStorage(&bytes);"
            for name, before, after, witness in (
                ("early-vcom", "    salamander::a4::DisplayLock lock;\n    if (!lock.owns(display)) return 0;",
                 "", "early VCOM"),
                ("serial-mount", "    salamander::a4::start_display();", "", "mount missed panel overlap"),
                ("bw-cache", discard + start + "    panel.displayBuffer", start + "    panel.displayBuffer", "stale boot clock"),
                ("gray-cache", discard + start + "    return paint.done", start + "    return paint.done", "stale boot clock"),
                ("loan-start", loan, start + loan, "build storage started touch"),
                ("bw-start", start + "    panel.displayBuffer", "    panel.displayBuffer", "B/W paint missed touch start"),
                ("gray-start", start + "    return paint.done", "    return paint.done", "gray paint missed touch start"),
            ):
                assert wake.count(before) == 1, name
                compile_wake(wake.replace(before, after))
                result = run(PORT, name)
                assert result.returncode != 0 and witness in result.stderr, (name, result.stderr)
                print(f"PASS {name} negative control", flush=True)
            compile_wake(wake)
            source = PORT.read_text()
            for name, before, after, witness in CONTROLS:
                assert source.count(before) == 1, name
                mutant = scratch / f"{name}.cpp"
                mutant.write_text(source.replace(before, after, 1))
                result = run(mutant, name)
                assert result.returncode != 0 and witness in result.stderr, result.stderr
                print(f"PASS {name} negative control", flush=True)
            for name, header, before, after, witness in (
                ("latch", "a4_startup.h", "    gpio_set_direction(latch, GPIO_MODE_OUTPUT);\n    gpio_hold_dis(latch);",
                 "    gpio_hold_dis(latch);\n    gpio_set_direction(latch, GPIO_MODE_OUTPUT);", "wake released the battery latch too early"),
                ("latch-hold", "a4_startup.h", "    gpio_hold_dis(latch);\n    gpio_hold_en(latch);",
                 "    gpio_hold_dis(latch);", "left unheld the battery latch"),
                ("latch-handoff", "a4_startup.h", "    gpio_hold_dis(latch);\n    gpio_hold_en(latch);",
                 "    gpio_hold_en(latch);", "wake failed to take over and hold the battery latch"),
                ("board-bus", "a4_startup.h", "if (begun != ESP_OK) return;",
                 "a4_i2c::begin();", "started a client before bus"),
                ("prepare-cache", "a4_startup.h", "    discard_boot_clock();", "", "clock cached"),
                ("gauge-begin", "a4_startup.h", "    begin_gauge(gauge);\n", "", "board bus kept a stale gauge answer"),
                ("begin-error-as-probe", "a4_startup.h", " : ESP_ERR_INVALID_STATE;", " : begun;",
                 "board bus kept a stale gauge answer"),
                ("probe-nack-as-fault", "a4_startup.h",
                 "a4_i2c::probe(a4_i2c::Peripheral::BatteryGauge) :",
                 "(a4_i2c::probe(a4_i2c::Peripheral::BatteryGauge) == ESP_OK ? ESP_OK : ESP_ERR_INVALID_STATE) :",
                 "probe NACK did not select the ADC rail"),
                ("sleep-light", "a4_startup.h", "digitalWrite(profile.i2cFrontlight.enable, LOW);",
                 "digitalWrite(profile.i2cFrontlight.enable, HIGH);", "sleep left the light on"),
                ("sleep-light-order", "a4_startup.h", "    set_frontlight(false, 0, 0);\n", "",
                 "sleep cut a running light"),
                ("sleep-touch", "a4_startup.h", "{0xe0, 0x88}", "{0xe0, 0x00}", "sleep left touch awake"),
                ("sleep-join", "a4_startup.h", "    join_touch();\n", "", "sleep left the touch loader running"),
                ("wake-route", "a4_startup.h", "    route_power_wake();\n", "",
                 "sleep routed the wake pad out of order"),
                ("gpio6-polarity", "a4_startup.h", "board.sd.powerActiveHigh = false;",
                 "board.sd.powerActiveHigh = true;", "CW2015 SD rail must be active-low"),
                ("board-panel", "frame_check.h", "(size_t)96 * 552",
                 "(size_t)99 * 528", "rejected A4 panel"),
            ):
                directory = scratch / name
                directory.mkdir()
                original = (PORT.parent / header).read_text()
                assert original.count(before) == 1, name
                (directory / header).write_text(original.replace(before, after))
                result = run(PORT, f"{name}-test", overrides=(directory,))
                assert result.returncode != 0 and witness in result.stderr, result.stderr
                print(f"PASS {name} negative control", flush=True)
            for index, name, before, after, witness in (
                (0, "reset-unverified", "    if (result != ESP_OK) digitalWrite(ResetPin, LOW);", "",
                 "touch left out of reset"),
                (0, "poll-unverified", "    if (state.load(std::memory_order_acquire) != Load::Ready) return Contact::Invalid;",
                 "", "unverified touch used bus"),
                (0, "begin-loads", "    if (result == ESP_OK) state.store(Load::Armed);",
                 "    if (result == ESP_OK) { state.store(Load::Armed); start_touch(); }",
                 "begin loaded touch on the boot task"),
                (0, "single-start", "    if (!state.compare_exchange_strong(armed, Load::Loading)) return;",
                 "    (void)armed;\n    if (state.exchange(Load::Loading) == Load::Off) return;", "two touch loaders"),
                (0, "other-core", "xPortGetCoreID() == 0 ? 1 : 0", "xPortGetCoreID()", "loader shares the UI core"),
                (0, "fallback", "LoaderStackBytes, nullptr, 1, nullptr, other_core) != pdPASS) {\n        load();",
                 "LoaderStackBytes, nullptr, 1, nullptr, other_core) != pdPASS) {\n", "failed task creation left touch dead"),
                (0, "self-delete", "    load();\n    vTaskDelete(nullptr);", "    load();",
                 "loader returned without deleting itself"),
                (0, "lease-start", "    a4_i2c::lease(Touch);\n", "",
                 "a light change failed against the touch upload"),
                (0, "end-lease", "    a4_i2c::end_lease();\n", "", "waited for a task that cannot run"),
                (0, "join-armed", "    if (state.compare_exchange_strong(armed, Load::Off)) return;\n", "    (void)armed;\n",
                 "sleep left the touch loader running"),
                (0, "sample", "!= ESP_OK) return Contact::ReadError;", "!= ESP_OK) return Contact::Lift;", "phantom panel event"),
                (0, "multitouch", "frame[0] < 5 ? frame[0] : 5", "frame[0] < 5 ? frame[0] : 4", "glass must win"),
                (0, "two-fingers", "if (glass) return Contact::Invalid;", "if (glass) break;", "expected a panel event"),
                (0, "calibration", "fit.rawMinY, fit.rawMaxY", "0, Board.displayHeight - 1", "wrong board fit"),
                (1, "late-sample", "sampled_ms = now;", "sampled_ms = nb_millis();", "stale boot clock"),
                (1, "stale", "now - sampled_ms < 900", "now - sampled_ms <= 901", "stale boot clock"),
                (1, "minute", " && out[0] != 0x59", "", "stale boot clock"),
                (1, "cache-failure", "first && result == NB_OK", "first", "stale boot clock"),
                (1, "write-cache", "    salamander::a4::discard_boot_clock();\n    return salamander::a4::write_clock_snapshot",
                 "    return salamander::a4::write_clock_snapshot", "stale boot clock"),
                (1, "clkout-disable", "const uint8_t disable_clkout[] = {ClkoutRegister, ClkoutDisabled};\n    return a4_i2c::write(Clock, disable_clkout, sizeof(disable_clkout));",
                 "return ESP_OK;", "CLKOUT stayed enabled"),
                (1, "control-stop", "if (raw[0] & ControlInvalidMask) return ESP_ERR_INVALID_RESPONSE;",
                 "if (false && (raw[0] & ControlInvalidMask)) return ESP_ERR_INVALID_RESPONSE;", "accepted STOP"),
                (1, "write-stop-bracket",
                 "    const a4_i2c::WriteStep steps[] = {\n        {stop, sizeof(stop)},\n        {packet, sizeof(packet)},\n        {run, sizeof(run)},\n    };\n    return a4_i2c::write_sequence(Clock, steps, sizeof(steps) / sizeof(steps[0]));",
                 "    (void)stop; (void)run;\n    const a4_i2c::WriteStep steps[] = {\n        {packet, sizeof(packet)},\n    };\n    return a4_i2c::write_sequence(Clock, steps, 1);",
                 "calendar written while clock running"),
                (1, "write-single-lease",
                 "    return a4_i2c::write_sequence(Clock, steps, sizeof(steps) / sizeof(steps[0]));",
                 "    for (const auto& step : steps) {\n        const auto r = a4_i2c::write(Clock, step.bytes, step.count);\n        if (r != ESP_OK) return r;\n    }\n    return ESP_OK;",
                 "clock write released bus lock while STOP was set"),
                (1, "voltage-low", "(cal[0] & VoltageLow)", "(false && VoltageLow)", "accepted VL"),
                (1, "bcd", "if ((bcd >> 4) > 9 || (bcd & 15) > 9) return false;", "", "accepted invalid BCD"),
                (2, "absence", "result == ESP_ERR_NOT_FOUND ? ESP_OK : result", "result", "optional absence was an error"),
                (2, "uid", "!(freeink::readEegoA4Uid(uid) && freeink::eegoA4UidHasNoFrontlight(uid));",
                 "(static_cast<void>(uid), true);", "unlit UID enabled frontlight"),
                (2, "brightness", "if (brightness > 100 || warmth > 100) return ESP_ERR_INVALID_ARG;", "",
                 "brightness outside bounds"),
                (2, "dark-bank", "uint8_t((warm ? WarmEnable : 0) | (cool ? CoolEnable : 0))",
                 "uint8_t(WarmEnable | CoolEnable)", "dark bank enabled"),
                (2, "code-split", "float(level) - CodesPerE * logf(100.0f / float(share))",
                 "float(level) * float(share) / 100.0f + 0 * CodesPerE", "warmth dimmed the light"),
                (2, "floor", "scaled < MinimumCode ? MinimumCode : scaled", "scaled < MinimumCode ? scaled : scaled",
                 "1% stayed dark"),
                (2, "light-lease", "    a4_i2c::await_lease(Frontlight);\n", "",
                 "the frontlight switched power under the touch upload"),
                (2, "absent-write", "    if (!available) return ESP_ERR_NOT_FOUND;\n", "",
                 "absent light was written"),
                (2, "unknown-control", "control_known = result == ESP_OK;", "control_known = true;",
                 "a missed Control write left a bank enabled"),
                (2, "control-reconfigure", "control_known = result == ESP_OK;",
                 "control_known = true;\n        if (result != ESP_OK) configured = false;",
                 "a landed failed write left a bank disabled"),
                (2, "missed-update", "    auto result = write_banks(warm, cool);\n",
                 "    auto result = write_banks(warm, cool);\n    if (result != ESP_OK) power_off();\n",
                 "a missed update changed the light"),
                (2, "clean-off", "    if (!configured) return power_off();", "    return power_off();",
                 "off cut a running light"),
                (2, "off-best-effort", "for (const auto& step : steps) write_register(step[0], step[1]);",
                 "for (const auto& step : steps) if (write_register(step[0], step[1]) != ESP_OK) break;",
                 "off cut a running light"),
                (2, "soft-ramp", "        {0x07, 0xff, 0x09}, {0x08, 0xff, 0x09}, {Control, 0x9f, 0},",
                 "        {Control, 0x9f, 0},", "the light came on without its soft ramp"),
                (2, "sleep-exit", "        control_known = !(control & SleepStatus);", "        control_known = !(control & SleepStatus & 0);",
                 "banks written to a sleeping light"),
                (2, "wake-bound", "tries < 10; ++tries", "tries < 20; ++tries", "a stuck light was polled past its bound"),
                (2, "sleep-stuck", "    return ESP_ERR_TIMEOUT;\n}", "    return ESP_OK;\n}",
                 "a sleeping light was called lit"),
                (2, "lower-first", "    if (cool < cool_code) {", "    if (false) {", "a missed write doubled the light"),
                (2, "landed-bank", "result == ESP_OK || value > cached ? value : cached",
                 "result == ESP_OK ? value : cached", "a missed write doubled the light"),
                (2, "unknown-bank", "result == ESP_OK || value > cached ? value : cached", "value",
                 "a missed write doubled the light"),
                (3, "stale-contact", "same_epoch(before, after) && same_epoch(captured, before)",
                 "same_epoch(before, after)", "phantom panel event"),
                (3, "stale-panel", "? panel_continues(captured, before) && panel_continues(captured, after)",
                 "? panel_continues(captured, captured)", "wrong panel event"),
                (3, "bezel", "if (stable && current == Contact::Filtered) return;",
                 "if (current == Contact::Filtered) { previous = Contact::Invalid; return; }", "A4PanelKind::Down"),
                (3, "overflow", "    xQueueReset(queue);", "", "wrong panel event"),
                (3, "excursion", "if (coalescing && different(farthest, point)) send(Kind::Down, now, farthest);",
                 "", "lost swipe under load"),
                (3, "burst", "Capacity - (3 + 5 * 4 + 1)", "Capacity / 2", "burst displaced Home"),
                (3, "hold", "HomeHoldMs = 700", "HomeHoldMs = 690", "phantom panel event"),
                (3, "armed-wrap", "return (now - from_ms) < 0x80000000u;", "return now >= from_ms;",
                 "wrong armed panel event"),
                (3, "armed-orient", "published.armed_orientation,", "published.orientation,",
                 "wrong armed panel event"),
                (3, "armed-gate", "if (published.has_armed && reached(now, published.armed_from_ms))",
                 "if (published.has_armed && (reached(now, published.armed_from_ms) || true))", "wrong armed panel event"),
            ):
                candidate = CLIENTS[index].read_text()
                assert candidate.count(before) == 1, name
                mutant = scratch / f"{name}.cpp"
                mutant.write_text(candidate.replace(before, after, 1))
                result = run(PORT, name, CLIENTS[:index] + (mutant,) + CLIENTS[index + 1:])
                assert result.returncode != 0 and witness in result.stderr, result.stderr
                print(f"PASS {name} negative control", flush=True)


if __name__ == "__main__":
    main()
