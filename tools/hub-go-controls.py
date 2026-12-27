#!/usr/bin/env python3
"""Private Hub test of the demo's Go: rust/tests/reader_short_turn/hub_go.rs
over the real driver, parser and canvas, built with newt-reader-ui/hub-demo in
a scratch copy. Then each control breaks one guard in that copy, which must
fail the lane with the named text.

These are host facts only. They say nothing about a device's card or panel.
"""
import argparse
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

import hub_workspace

ROOT = Path(__file__).resolve().parents[1]
HOST = "x86_64-unknown-linux-gnu"
GO = "rust/reader-ui/src/external_owner_hub.rs"
RULES = "rust/core/src/hub_rules.rs"
OWNER = "rust/reader-ui/src/external_owner.rs"
CONTROLS = [
    (OWNER, "self.tracker.note_reader_move();\n            self.tracker.bind_navigation();",
     "{ }\n            self.tracker.bind_navigation();",
     "a turn was not a move"),
    (GO, "        self.tracker.note_hub_move();\n", "", "Go was the reader's own move"),
    (GO, " || place.character >= info.total_chars", "",
     "a place past the chapter's text is not on any page"),
    (GO, "match step(reader, PageRequest::Page(before.spine, before.page)) {",
     "match Status::Ok {", "a miss keeps the page shown before"),
    (GO, "match restore(reader, source, &before, pages) {",
     "match { let _ = restore(reader, source, &before, pages); Status::Ok } {",
     "Stay is offered over a page that could not be read back"),
    (GO, ".map_or(0, |shown| shown.char_start)", ".map_or(0, |_| 0)", "Go lands inside a chapter"),
    (GO, "ui.panel = ReaderPanel::OfferMissing;", "", "reading time goes on after a miss"),
    (RULES, "        if let Some(place) = wire.locator(offer.locator.bytes())\n",
     "        if !rival && let Some(place) = wire.locator(offer.locator.bytes())\n",
     "inside-page rival must retire silently"),
]


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("hub_source", type=Path, help="the pinned checkout selected by NEWT_HUB_CHECKOUT")
    parser.add_argument("scratch_root", type=Path)
    args = parser.parse_args()
    sys.path.insert(0, str(ROOT / "tools"))
    from host_common import crypto_flags
    toolchain = ROOT / ".toolchain/rust"
    with tempfile.TemporaryDirectory(prefix="hub-go-controls-", dir=args.scratch_root) as directory:
        tree = Path(directory)
        copy = tree / "worktrees/firmware"
        shutil.copytree(ROOT / "rust", copy / "rust", ignore=shutil.ignore_patterns("target"))
        hub = tree / "protocol"
        hub.mkdir()
        for name in ("Cargo.toml", "Cargo.lock"):
            shutil.copyfile(args.hub_source / name, hub / name)
        shutil.copytree(args.hub_source / "crates", hub / "crates")
        workspace = copy / "rust"
        lane = workspace / "tests/reader_short_turn"
        env = {**os.environ, "RUSTC": str(toolchain / "toolchain/bin/rustc"),
               "CARGO_NET_OFFLINE": "true", "CARGO_HOME": str(toolchain / "cargo-home")}
        hub_workspace.configure(ROOT, workspace, env, protocol_copy=hub)

        def run(command, **kw):
            return subprocess.run(list(map(str, command)), cwd=workspace, env=env, capture_output=True,
                                  text=True, timeout=900, **kw)

        def must(command):
            result = run(command)
            if result.returncode:
                raise RuntimeError(f"{command[0]} failed\n{result.stdout[-3000:]}\n{result.stderr[-5000:]}")
            return result

        # The short-turn lane's C objects never change between controls.
        pins = load("reader_native_pins", workspace / "tests/phased_reader/native.py")
        support = pins.load("short_turn_support", workspace / "tests/inflate/run_support.py")
        pins.verify_native_inputs(support, ROOT / "vendor/freeink-sdk")
        sdk = ROOT / "vendor/freeink-sdk/libs/book/FreeInkBook"
        include = [v for p in (sdk / "include", sdk / "third_party/expat", sdk / "third_party/miniz",
                               sdk / "third_party/libunibreak") for v in ("-I", p)]
        objects = []
        for name in ("expat_xmlparse", "expat_xmltok", "expat_xmlrole", "unibreak_impl", "bridge", "board"):
            source = (workspace / "target-expat/native/expat_bridge.c" if name == "bridge"
                      else workspace / "tests/reader_checkpoint/board_fake.c" if name == "board"
                      else sdk / "src/vendor" / (name + ".c"))
            obj = tree / (name + ".o")
            must([ROOT / ".toolchain/llvm/bin/clang++", "--no-default-config", "-x", "c", "-std=c99", "-O1", "-g",
                  "-fsanitize=address,undefined", "-fno-sanitize-recover=all", *include,
                  "-I", workspace / "salamander/board/native", "-c", source, "-o", obj])
            objects.append(obj)
        dense = tree / "dense.epub"
        load("short_turn_layout_fixtures", workspace / "phased-reader/host/fixtures.py").write_run_budget(dense)
        paths = load("short_turn_check", lane / "check.py").paths

        def program(name):
            """The short-turn host with the Go lane, over this copy's sources."""
            built = must([toolchain / "toolchain/bin/cargo", "build", "--lib", "-p", "newt-c3-board",
                          "-p", "newt-device-ui", "-p", "newt-target-expat",
                          "--features", "newt-reader-ui/native-host,newt-reader-ui/hub-demo",
                          "--target", HOST, "--manifest-path", workspace / "Cargo.toml", "--offline", "--locked",
                          "--jobs", "2", "--target-dir", tree / "target", "--message-format=json"])
            libraries = {}
            for line in built.stdout.splitlines():
                item = json.loads(line)
                if item.get("reason") == "compiler-artifact":
                    for file in item["filenames"]:
                        if file.endswith(".rlib"):
                            libraries[item["target"]["name"]] = file
            host = paths((lane / "host.rs").read_text(), lane)
            host = host.replace("fn main() {", "#[path = " + json.dumps(str(lane / "hub_go.rs")) + "] mod hub_go;\n"
                                "fn main() {\n    if std::env::args().any(|arg| arg == \"--hub-go\") {\n"
                                "        hub_go::check(\n"
                                "            std::fs::read(std::env::args().nth(1).unwrap()).unwrap(),\n"
                                "            std::fs::read(std::env::args().nth(2).unwrap()).unwrap(),\n"
                                "        );\n"
                                "        return;\n    }", 1)
            source = tree / f"{name}.rs"
            source.write_text(host)
            out = tree / name
            must([toolchain / "toolchain/bin/rustc", "--edition=2024", "--target", HOST, "-Copt-level=1",
                  "--cfg", 'feature="hub"', "--cfg", 'feature="hub-demo"', "-Clinker=" + str(ROOT / ".toolchain/llvm/bin/clang++"),
                  "-Clink-arg=--no-default-config", "-Clink-arg=--ld-path=/usr/bin/x86_64-linux-gnu-ld.bfd",
                  "-Ldependency=" + str(tree / "target" / HOST / "debug/deps"),
                  *[v for name, library in libraries.items() for v in ("--extern", f"{name}={library}")],
                  *["-Clink-arg=" + str(obj) for obj in objects],
                  "-Clink-arg=-fsanitize=address,undefined", "-Clink-arg=-fno-sanitize-recover=all",
                  *["-Clink-arg=" + arg for arg in crypto_flags()[2:]], source, "-o", out])
            return run([out, dense, ROOT / "tests/fixtures/the-small-lantern.epub", "--hub-go"])

        result = program("positive")
        assert result.returncode == 0, result.stdout + result.stderr[-5000:]
        print(result.stdout, end="")
        for path, old, new, witness in CONTROLS:
            file = copy / path
            original = file.read_text()
            assert original.count(old) == 1, f"control text moved: {old}"
            try:
                file.write_text(original.replace(old, new))
                result = program("control")
            finally:
                file.write_text(original)
            assert result.returncode == 101 and witness in result.stderr, (old, result.stdout, result.stderr[-3000:])
            print(f"PASS control without {old.strip()[:60]!r}: {witness}")


if __name__ == "__main__":
    main()
