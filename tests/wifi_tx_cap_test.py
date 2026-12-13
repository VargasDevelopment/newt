#!/usr/bin/env python3
"""Every Wi-Fi start applies the board's transmit-power cap (A4: 15 dBm).

Builds the real start helper against the pinned BoardConfig.h over a recording
IDF fake, once per board, and checks that no Newt source starts the radio
around it.
"""
import argparse
from pathlib import Path
import re
import subprocess
import sys

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))

import host_common
from host_objects import compiler_environment

FIXTURE = ROOT / "tests/wifi_tx_cap"
HELPER = ROOT / "rust/salamander/board/native/wifi_start.h"
UPDATE = ROOT / "rust/firmware/native/wifi.cpp"
ADD_BOOKS = ROOT / "rust/salamander/add-books/native/network.cpp"
RAW_START = re.compile(r"\besp_wifi_start\s*\(")
SOURCE_SUFFIXES = {".c", ".cc", ".cpp", ".h", ".hpp", ".rs"}
# Each Wi-Fi start path: the routed start with its failure handling, and a
# variant that drops the failure. A refused cap is a failed start, so the caller
# must treat it as a radio that is not running.
STARTS = (
    ("update-station", UPDATE, "newt_wifi_start() { return salamander::start_wifi(); }",
     "newt_wifi_start() { salamander::start_wifi(); return ESP_OK; }"),
    ("add-books-entropy", ADD_BOOKS,
     "esp_wifi_set_mode(WIFI_MODE_STA) != ESP_OK || salamander::start_wifi() != ESP_OK) return false;\n    net.running = true;",
     "esp_wifi_set_mode(WIFI_MODE_STA) != ESP_OK || salamander::start_wifi() == ESP_OK) return false;\n    net.running = true;"),
    ("add-books-access-point", ADD_BOOKS,
     "!configured || salamander::start_wifi() != ESP_OK) return false;\n    net.running = true;",
     "!configured || salamander::start_wifi() == ESP_OK) return false;\n    net.running = true;"),
    ("add-books-dev-station", ADD_BOOKS,
     "ok = salamander::start_wifi() == ESP_OK;\n        net.running = ok;",
     "ok = salamander::start_wifi() == ESP_OK || true;\n        net.running = ok;"),
)
# (name, board, before, after, witness): helper mutations the build must catch.
CONTROLS = (
    ("uncapped", "a4", "esp_wifi_set_max_tx_power(kWifiMaxTxPower);", "ESP_OK;", "A4 radio started uncapped"),
    ("ignored-refusal", "a4", "if (capped != ESP_OK) {", "if (false && capped != ESP_OK) {",
     "refused cap reported as a started radio"),
    ("kept-running", "a4", "            esp_wifi_stop();\n", "", "refused cap left the radio running"),
    ("capped-early", "a4", "    const esp_err_t started = esp_wifi_start();\n",
     "    esp_wifi_set_max_tx_power(kWifiMaxTxPower);\n    const esp_err_t started = esp_wifi_start();\n",
     "Wi-Fi capped before it started"),
    ("touch-overlap", "a4", "    a4::finish_touch();\n", "", "Wi-Fi started beside the touch upload"),
    ("x3-cap", "x3", "if constexpr (kWifiMaxTxPower != 0) {", "{", "esp_wifi_set_max_tx_power"),
)
BOARDS = {"a4": "-DFREEINK_DEVICE_EEGO_A4=1", "x3": "-DFREEINK_DEVICE_X3=1"}


def unrouted(overrides=None):
    """Start paths whose routed start and failure handling are not in place."""
    return [name for name, path, routed, _ in STARTS
            if (overrides or {}).get(path, path.read_text()).count(routed) != 1]


def raw_starts(overrides=None):
    """Newt sources that start the radio without the capped helper."""
    listed = subprocess.run(["git", "ls-files", "--cached", "--others", "--exclude-standard", "rust"],
                            cwd=ROOT, check=True, capture_output=True, text=True).stdout.split()
    found = []
    for name in listed:
        path = ROOT / name
        if path.suffix not in SOURCE_SUFFIXES or path == HELPER or not path.is_file():
            continue
        text = (overrides or {}).get(path) or path.read_text(errors="ignore")
        if RAW_START.search(text):
            found.append(name)
    return found


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--negative-controls", action="store_true")
    args = parser.parse_args()
    environment = compiler_environment(ROOT)
    compiler = [host_common.COMPILER, "--no-default-config", "-std=c++17",
                "-Wall", "-Wextra", "-Werror", "-pedantic", *host_common.SANITIZERS]

    assert unrouted() == [], f"start not routed through salamander::start_wifi: {unrouted()}"
    assert raw_starts() == [], raw_starts()
    print("PASS every Wi-Fi start path goes through the capped helper and treats its failure as a stopped radio", flush=True)

    with host_common.fixture_build_root("wifi-tx-cap") as scratch:
        def run(board, name, helper_dir=HELPER.parent):
            program = scratch / name
            build = subprocess.run([*compiler, BOARDS[board], "-I", helper_dir, "-I", FIXTURE / "fakes",
                                    "-I", ROOT / "vendor/freeink-sdk/libs/hardware/BoardConfig/include",
                                    FIXTURE / "start_test.cpp", "-o", program],
                                   cwd=ROOT, env=environment, capture_output=True, text=True)
            if build.returncode:
                return build
            return subprocess.run([program], cwd=scratch, env=environment, capture_output=True, text=True)

        for board in BOARDS:
            result = run(board, board)
            assert result.returncode == 0, result.stderr
            print(result.stdout.strip(), flush=True)

        if args.negative_controls:
            helper = HELPER.read_text()
            for name, board, before, after, witness in CONTROLS:
                assert helper.count(before) == 1, name
                directory = scratch / name
                directory.mkdir()
                (directory / HELPER.name).write_text(helper.replace(before, after))
                result = run(board, f"{name}-test", directory)
                assert result.returncode != 0 and witness in result.stderr, (name, result.stderr)
                print(f"PASS {name} negative control", flush=True)
            for name, path, routed, dropped in STARTS:
                raw = routed.replace("salamander::start_wifi()", "esp_wifi_start()")
                found = raw_starts({path: path.read_text().replace(routed, raw)})
                assert found == [path.relative_to(ROOT).as_posix()], (name, found)
                print(f"PASS {name} raw-start negative control", flush=True)
                found = unrouted({path: path.read_text().replace(routed, dropped)})
                assert found == [name], (name, found)
                print(f"PASS {name} dropped-failure negative control", flush=True)


if __name__ == "__main__":
    main()
