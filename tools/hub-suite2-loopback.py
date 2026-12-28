#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Run the Suite 2 end-to-end loopback against the real pinned hub-server, offline."""
import argparse
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

import hub_inputs
import hub_workspace
import optional_dependencies

ROOT = Path(__file__).resolve().parents[1]
TOOLCHAIN = ROOT / ".toolchain/rust/toolchain/bin"
DEPENDENCIES = """
axum = { version = "=0.8.9", default-features = false }
getrandom = "=0.4.3"
http = "=1.5.0"
http-body-util = "=0.1.5"
hyper = { version = "=1.13.0", features = ["client"] }
hyper-util = { version = "=0.1.21", features = ["tokio"] }
p256 = { version = "=0.14.0", default-features = false, features = ["ecdsa"] }
tokio = { version = "=1.54.1", default-features = false, features = ["net", "rt-multi-thread", "sync", "time"] }
tokio-rustls = { version = "=0.26.6", default-features = false, features = ["ring", "tls12"] }
zeroize = "=1.9.1"
"""


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("scratch_root", type=Path)
    parser.add_argument("--cargo-home", type=Path, required=True, help="local cache of the pinned Hub archives")
    args = parser.parse_args()
    hub, _ = hub_inputs.require_hub(ROOT, hub_inputs.read_pins(ROOT))
    with tempfile.TemporaryDirectory(prefix="hub-suite2-loopback-", dir=args.scratch_root) as directory:
        scratch = Path(directory).resolve()
        (scratch / "tools").symlink_to(hub / "tools", target_is_directory=True)
        pkg = scratch / "crates/loopback"
        src = pkg / "src"
        src.mkdir(parents=True)
        target = args.scratch_root.resolve() / "hub-suite2-target"
        target.mkdir(parents=True, exist_ok=True)
        env = {**os.environ, "RUSTC": str(TOOLCHAIN / "rustc"),
               "CARGO_HOME": str(args.cargo_home.resolve()), "CARGO_TARGET_DIR": str(target),
               "CARGO_NET_OFFLINE": "true", "TMPDIR": str(scratch),
               "NEWT_HUB_BIN": str(target / "release" / "newt-hub")}
        rust = scratch / "rust"
        optional_dependencies.copy_rust(ROOT / "rust", rust)
        hub_workspace.configure(ROOT, rust, env)
        cargo = str(TOOLCHAIN / "cargo")
        subprocess.run(
            [cargo, "build", "--release", "--offline", "--locked", "--manifest-path", str(hub / "Cargo.toml"),
             "-p", "newt-hub-server", "--bin", "newt-hub"],
            cwd=scratch, env=env, check=True,
        )
        manifest = pkg / "Cargo.toml"
        manifest.write_text(f"""
[package]
name = "newt-suite2-loopback"
version = "0.0.0"
edition = "2024"

[dependencies]
newt-native-storage = {{ path = "{rust}/native-storage", features = ["hub"] }}
newt-core = {{ path = "{rust}/core", features = ["hub"] }}
newt-hub-protocol = {{ path = "{hub}/crates/hub-protocol", features = ["client-crypto", "host-verify"] }}
newt-hub-server = {{ path = "{hub}/crates/hub-server" }}
{DEPENDENCIES}
""")
        shutil.copyfile(hub / "Cargo.lock", pkg / "Cargo.lock")
        harness = Path(__file__).with_suffix(".rs").read_text()
        (src / "main.rs").write_text(harness.replace("@FIRMWARE@", str(ROOT)).replace("@HUB@", str(hub)))
        subprocess.run(
            [cargo, "run", "--release", "--offline", "--manifest-path", str(manifest)],
            cwd=pkg, env=env, check=True,
        )


if __name__ == "__main__":
    main()
