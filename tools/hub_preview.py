"""The Hub preview: the real firmware with the private Hub demo, built for the
host over the preview's fakes (rust/host/preview), in a folder of its own
beside the product's preview, which never has the Hub. `use()` points
rust_preview at it; call it before any build.

The preview has no Hub, so `seed` writes what a network pass would have left
on the card: the dev seed's journal and roster (hub-seed-journal), and an
offer of another reader's place in one book's record."""
import hashlib
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

import rust_preview
import hub_workspace
from host_common import ROOT

# A lost close inside the loan must never count as success, even across a restart.
IGNORE_LOST_CLOSE = ("reader_image_hub.rs", "if newt_native_io::close_lost() => Sat::Lost,", "if false => Sat::Lost,")
FEATURES = ("hub-demo", "hub", *rust_preview.FEATURES)
SEED = ROOT / "rust/native-storage/examples/hub-seed.txt"
SEED_TARGET = ROOT / ".build/hub-preview/seed-target"
SEEDER = SEED_TARGET / "debug/examples/hub-seed-journal"


def use():
    rust_preview.FEATURES = FEATURES
    # hub-demo names no optional crate, so its reader-ui feature is asked here.
    rust_preview.DEPENDENCY_FEATURES = (*rust_preview.DEPENDENCY_FEATURES, "newt-reader-ui/hub-demo")
    rust_preview.WORK = ROOT / ".build/hub-preview"
    rust_preview.BINARY = rust_preview.WORK / "newt-preview"
    rust_preview.FIRMWARE = rust_preview.WORK / "firmware"
    rust_preview.LINK = rust_preview.WORK / "link.json"


def build(*, build_date="host", a4=False, multi_wifi=False) -> Path:
    """The Hub preview's firmware, and the seed's writer beside it."""
    use()
    firmware = rust_preview.build(build_date=build_date, a4=a4, multi_wifi=multi_wifi)
    toolchain = ROOT / ".toolchain/rust"
    env = {**os.environ, "RUSTC": str(toolchain / "toolchain/bin/rustc"),
           "CARGO_NET_OFFLINE": "true", "CARGO_HOME": str(toolchain / "cargo-home")}
    env["RUSTFLAGS"] = ""
    manifest = hub_workspace.prepare(ROOT, SEED_TARGET, env)
    subprocess.run([str(toolchain / "toolchain/bin/cargo"), "build", "--offline", "--locked", "--manifest-path",
                    str(manifest), "--target-dir", str(SEED_TARGET), "-p", "newt-native-storage",
                    "--features", "hub", "--example", "hub-seed-journal"],
                   cwd=ROOT, env=env, check=True, capture_output=True, text=True, timeout=900)
    return firmware


def seed(directory: Path, book: bytes | None, spine: int = 0, character: int = 0,
         model: int | None = None) -> Path | None:
    """Reader 1's Hub files on the world's card. When `book` is given, also
    write its record offering `spine` and `character` (optionally in `model`).
    Returns the book record's path when written."""
    state = directory / "card/Newt/State"
    with tempfile.TemporaryDirectory(prefix="newt-hub-seed-") as scratch:
        out = Path(scratch)
        cmd = [str(SEEDER), str(SEED), "1", "ca", str(out)]
        if book is not None:
            cmd += [hashlib.sha256(book).hexdigest(), str(spine), str(character)]
            if model is not None:
                cmd.append(f"model={model}")
        subprocess.run(cmd, check=True, capture_output=True, text=True)
        # The sealing key is for the sim-hub-provision boot, which this build is not.
        for name in ("newt-hub.nhj", "newt-hub.nhr"):
            shutil.copyfile(out / name, state / name)
        if book is None:
            return None
        (record,) = out.glob("nh*.nhb")
        shutil.copyfile(record, state / record.name)
        return state / record.name
