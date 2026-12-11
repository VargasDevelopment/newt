#!/usr/bin/env python3
"""Host witnesses for the A4 sleep-tail Power capture, over fake IDF calls."""
import argparse
from pathlib import Path
import subprocess
import sys

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))

import host_common
from host_objects import compiler_environment

FIXTURE = ROOT / "tests/a4_power"
NATIVE = ROOT / "rust/salamander/board/native"
PORT = NATIVE / "a4_power.cpp"
CONTROLS = (
    ("isr-lock", "    portENTER_CRITICAL_ISR(&power_lock);\n    sample();\n    portEXIT_CRITICAL_ISR(&power_lock);\n",
     "    sample();\n", "sampled without the lock"),
    ("reconcile", "    sample_captured();\n    return 1;\n", "    return 1;\n", "missed a release before the handler"),
    ("held-tap", "uint32_t nb_power_press_requested(uint32_t *) { return sample_captured(); }",
     "uint32_t nb_power_press_requested(uint32_t *) { return power_state[0] == NB_POWER_CAPTURED; }",
     "held tap never captured"),
    ("arm-routes", "    return esp_sleep_enable_ext1_wakeup(", "    salamander::a4::route_power_wake();\n    return esp_sleep_enable_ext1_wakeup(",
     "arm moved the pin under the capture"),
    ("reset", "    power_state[0] = NB_POWER_HELD;\n    power_state[1] = 0;\n", "", "stale capture woke the next tail"),
    ("service", "service != ESP_OK && service != ESP_ERR_INVALID_STATE", "service != ESP_OK",
     "shared ISR service refused"),
)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--negative-controls", action="store_true")
    args = parser.parse_args()
    environment = compiler_environment(ROOT)
    compiler = [host_common.COMPILER, "--no-default-config", "-std=c++17",
                "-Wall", "-Wextra", "-Werror", "-pedantic", *host_common.SANITIZERS,
                "-I", FIXTURE / "fakes", "-I", NATIVE]

    with host_common.fixture_build_root("a4-power") as scratch:
        wrong_target = subprocess.run([*compiler, "-DFREEINK_DEVICE_X3=1", "-c", PORT, "-o", scratch / "x3.o"],
                                      cwd=ROOT, env=environment, capture_output=True, text=True)
        assert wrong_target.returncode and "A4 power port requires an A4 build" in wrong_target.stderr
        print("PASS A4 power port rejected outside an A4 build", flush=True)

        def run(source, name):
            program = scratch / name
            subprocess.run([*compiler, "-DFREEINK_DEVICE_EEGO_A4=1", source, FIXTURE / "power_test.cpp",
                            "-o", program], cwd=ROOT, env=environment, check=True)
            return subprocess.run([program], cwd=scratch, env=environment, capture_output=True, text=True)

        positive = run(PORT, "power")
        assert positive.returncode == 0, positive.stderr
        print(positive.stdout.strip(), flush=True)
        if args.negative_controls:
            source = PORT.read_text()
            for name, before, after, witness in CONTROLS:
                assert source.count(before) == 1, name
                mutant = scratch / f"{name}.cpp"
                mutant.write_text(source.replace(before, after, 1))
                result = run(mutant, name)
                assert result.returncode != 0 and witness in result.stderr, (name, result.stderr)
                print(f"PASS {name} negative control", flush=True)


if __name__ == "__main__":
    main()
