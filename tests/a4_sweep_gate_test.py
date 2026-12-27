#!/usr/bin/env python3
"""Host tests for A4's HTTPS trust, cleanup, diagnostics and deadline sweep gate."""
import argparse
from pathlib import Path
import subprocess
import sys

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))

import crt_bundle  # noqa: E402
import host_common  # noqa: E402
from host_objects import compiler_environment  # noqa: E402

HEADER = ROOT / "rust/salamander/board/native/a4_sweep_gate.h"
HUB_ATTACH = HEADER.with_name("a4_hub_attach.h")
BRIDGE = ROOT / "rust/firmware/native/update_https.cpp"
FAKES = ROOT / "tests/a4_sweep_gate/fakes"
TEST_SOURCE = ROOT / "tests/a4_sweep_gate_test.cpp"

HEADER_CONTROLS = (
    ("in-flight-drain",
     "  void cancel_and_drain() {\n    lock_.acquire();\n    active_generation_ = 0;\n    callback_ = nullptr;\n    deadline_ = nullptr;\n    lock_.release();\n  }",
     "  void cancel_and_drain() {\n    active_generation_ = 0;\n    callback_ = nullptr;\n    deadline_ = nullptr;\n  }",
     "cancel_and_drain returned while sweep was in flight"),
    ("stale-generation",
     "    if (active_generation_ == generation && callback_) {",
     "    if (callback_) {",
     "stale generation swept the next request's socket"),
)

BRIDGE_CONTROLS = (
    ("cross-signed-root", "config.crt_bundle_attach=attachRoots;",
     "config.crt_bundle_attach=esp_crt_bundle_attach; (void)attachRoots;",
     "trusted R4 parent missing"),
    ("root-release", "    mbedtls_free(s_root);", "", "!allocated"),
    ("tls-diagnostic", 'checkResult("open", esp_http_client_open(http, 0), http)',
     'checkResult("open", esp_http_client_open(http, 0))', "TLS error codes missing"),
    ("stop-drain",
     "extern \"C\" void nh_timer_stop(void* timer) {\n  esp_timer_stop(static_cast<esp_timer_handle_t>(timer));\n  s_sweep_gate.cancel_and_drain();\n}",
     "extern \"C\" void nh_timer_stop(void* timer) {\n  esp_timer_stop(static_cast<esp_timer_handle_t>(timer));\n}",
     "nh_timer_stop returned while sweep was in flight"),
    ("delete-drain",
     "extern \"C\" void nh_timer_delete(void* timer) {\n  auto* handle = static_cast<esp_timer_handle_t>(timer);\n  esp_timer_stop(handle);\n  s_sweep_gate.cancel_and_drain();\n  esp_timer_delete(handle);\n}",
     "extern \"C\" void nh_timer_delete(void* timer) {\n  auto* handle = static_cast<esp_timer_handle_t>(timer);\n  esp_timer_stop(handle);\n  esp_timer_delete(handle);\n}",
     "nh_timer_delete returned while sweep was in flight"),
)

ATTACH_CONTROLS = (
    ("foreign-attach-read", "owner_ == task ? session_ : nullptr",
     "owner_ == task ? session_ : session_", "foreign task saw Hub attach context"),
    ("foreign-attach-replace", "if (!slot_.session_) {",
     "if (session) {", "foreign task replaced the live Hub attach context"),
    ("attach-release", "slot_.session_ = nullptr;\n      slot_.owner_ = nullptr;", "",
     "released Hub attach context remained visible"),
)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--negative-controls", action="store_true")
    args = parser.parse_args()
    environment = compiler_environment(ROOT)
    compiler = [host_common.COMPILER, "--no-default-config", "-std=c++17", "-pthread",
                "-Wall", "-Wextra", "-Werror", "-pedantic", *host_common.SANITIZERS]

    with host_common.fixture_build_root("a4-sweep-gate") as scratch:
        crt_stub = scratch / "crt.bin"
        pem = crt_bundle.pinned_pem()
        crt_stub.write_bytes(crt_bundle.bundle(pem))
        Path(f"{crt_stub}.r4").write_bytes(crt_bundle.gts_root_r4(pem))

        def run(name, header_dir, bridge_source):
            program = scratch / name
            subprocess.run([*compiler, "-DFREEINK_DEVICE_EEGO_A4=1",
                            f'-DNEWT_CRT_BUNDLE_PATH="{crt_stub}"',
                            "-I", header_dir, "-I", HEADER.parent, "-I", FAKES,
                            bridge_source, TEST_SOURCE, "-o", program],
                           cwd=ROOT, env=environment, check=True)
            return subprocess.run([program], cwd=scratch, env=environment,
                                  capture_output=True, text=True)

        positive = run("positive", HEADER.parent, BRIDGE)
        assert positive.returncode == 0, positive.stderr
        print(positive.stdout.strip(), flush=True)

        if args.negative_controls:
            for header, controls in ((HEADER, HEADER_CONTROLS), (HUB_ATTACH, ATTACH_CONTROLS)):
                header_source = header.read_text()
                for name, before, after, witness in controls:
                    assert header_source.count(before) == 1, name
                    override = scratch / name
                    override.mkdir()
                    (override / header.name).write_text(header_source.replace(before, after, 1))
                    result = run(f"control-{name}", override, BRIDGE)
                    assert result.returncode != 0 and witness in result.stderr, result.stderr
                    print(f"PASS {name} negative control", flush=True)

            bridge_source = BRIDGE.read_text()
            for name, before, after, witness in BRIDGE_CONTROLS:
                assert bridge_source.count(before) == 1, name
                mutant = scratch / f"{name}.cpp"
                mutant.write_text(bridge_source.replace(before, after, 1))
                result = run(f"control-{name}", HEADER.parent, mutant)
                assert result.returncode != 0 and witness in result.stderr, result.stderr
                print(f"PASS {name} negative control", flush=True)


if __name__ == "__main__":
    main()
