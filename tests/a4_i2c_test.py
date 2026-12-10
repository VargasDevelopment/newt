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
C3 = ROOT / ".toolchain/platformio/packages/toolchain-riscv32-esp/bin"
CONTROLS = (
    ("serialize", "    if (xSemaphoreTake(mutex, LockTicks) != pdTRUE) return ESP_ERR_TIMEOUT;",
     "    xSemaphoreTake(mutex, LockTicks);", "two transactions overlapped"),
    ("timeout", "constexpr int TransferMs = 4;", "constexpr int TransferMs = 5;",
     "driver wait budget changed"),
    ("recovery", "            reset(bus);", "            needs_reset = false;", "resets == 1 && damaged"),
    ("cooldown", "ResetCooldown = pdMS_TO_TICKS(250);", "ResetCooldown = pdMS_TO_TICKS(1);",
     "reset ran within cooldown"),
    ("failed-read", "        std::memset(bytes, 0, count);",
     "        if (result != ESP_ERR_INVALID_STATE) std::memset(bytes, 0, count);",
     "failed read retained stale bytes"),
)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--negative-controls", action="store_true")
    args = parser.parse_args()
    environment = compiler_environment(ROOT)
    compiler = [host_common.COMPILER, "--no-default-config", "-std=c++17",
                "-Wall", "-Wextra", "-Werror", "-pedantic", *host_common.SANITIZERS]

    with host_common.fixture_build_root("a4-i2c") as scratch:
        # The shipped build enumerates its native objects. An accidental
        # addition of the port must also fail at the compiler boundary.
        config = configparser.ConfigParser()
        config.read(ROOT / "platformio-rust-app.ini")
        filters = config["env:newt_x3"]["build_src_filter"].split()
        path = PORT.relative_to(ROOT).as_posix()
        assert not any(fnmatch.fnmatchcase(path, rule[2:-1]) for rule in filters if rule.startswith("+<"))
        wrong_target = subprocess.run([C3 / "riscv32-esp-elf-g++", "-std=c++17", "-DFREEINK_DEVICE_X3=1",
                                       "-c", PORT, "-o", scratch / "x3.o"],
                                      cwd=ROOT, env=environment, capture_output=True, text=True)
        assert wrong_target.returncode and "A4 I2C port requires an A4 build" in wrong_target.stderr
        print("PASS A4 I2C source excluded from X3 and rejected if compiled there", flush=True)

        def run(source, name):
            program = scratch / name
            subprocess.run([*compiler, "-DFREEINK_DEVICE_EEGO_A4=1",
                            "-I", FIXTURE / "fakes", "-I", PORT.parent,
                            source, FIXTURE / "owner_test.cpp", "-o", program],
                           cwd=ROOT, env=environment, check=True)
            return subprocess.run([program], cwd=scratch, env=environment,
                                  capture_output=True, text=True)

        positive = run(PORT, "owner")
        assert positive.returncode == 0, positive.stderr
        print(positive.stdout.strip(), flush=True)
        if args.negative_controls:
            source = PORT.read_text()
            for name, before, after, witness in CONTROLS:
                assert source.count(before) == 1, name
                mutant = scratch / f"{name}.cpp"
                mutant.write_text(source.replace(before, after, 1))
                result = run(mutant, name)
                assert result.returncode != 0 and witness in result.stderr, result.stderr
                print(f"PASS {name} negative control", flush=True)


if __name__ == "__main__":
    main()
