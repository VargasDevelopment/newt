"""The pinned offline archive build shared by daily and bench entry points."""
import os
from pathlib import Path
import subprocess
import sys

TARGET = 'riscv32imc-unknown-none-elf'


def verify_toolchain(root: Path) -> Path:
    subprocess.run([sys.executable, '-B', str(root / 'tools/rust-toolchain.py'), '--verify'],
                   cwd=root, check=True)
    return root / '.toolchain/rust/toolchain/bin'


def build_environment(root: Path, toolchain: Path, metadata: dict[str, str]) -> dict[str, str]:
    environment = os.environ.copy()
    for name in tuple(environment):
        if name.startswith(('CARGO_', 'RUST', 'CCC_')) or name in (
                'PYTHONOPTIMIZE', 'LD_PRELOAD', 'LD_LIBRARY_PATH'):
            environment.pop(name)
    environment.update(metadata)
    environment.update(CARGO_HOME=str(root / '.toolchain/rust/cargo-home'),
                       CARGO_NET_OFFLINE='true', CARGO_BUILD_JOBS='2',
                       CARGO_INCREMENTAL='0', RUSTC=str(toolchain / 'rustc'),
                       # Empty overrides a wrapper a parent .cargo/config.toml names. Not
                       # RUSTC_WORKSPACE_WRAPPER: even empty, it changes the crates' hashes.
                       RUSTC_WRAPPER='',
                       RUSTDOC=str(toolchain / 'rustdoc'),
                       RUSTFLAGS=('-Dwarnings -Ctarget-feature=+zicsr,+zifencei '
                                  '-Cllvm-args=--force-dwarf-frame-section '
                                  f'--remap-path-prefix={root}=.'))
    return environment


def clean_archive(root: Path, toolchain: Path, environment: dict[str, str], *,
                  target_dir: Path | None = None) -> None:
    # No profile flag: Cargo 1.93.1 with `--release --target` removes only
    # <target-dir>/release, never <target-dir>/<triple>/release (#281). This
    # target dir holds only the archive build, so removing all of it is the
    # true clean that --clean and fresh health reports promise.
    target = target_dir or root / '.build/rust-app/target'
    subprocess.run([str(toolchain / 'cargo'), 'clean', '--offline',
                    '--manifest-path', str(root / 'rust/Cargo.toml'), '--target', TARGET,
                    '--target-dir', str(target)],
                   cwd=root, env=environment, check=True)


def build_archive(root: Path, toolchain: Path, environment: dict[str, str], *,
                  clean: bool, package: str, features: str, cargo_config: tuple[str, ...] = (),
                  default_features: bool = True, manifest: Path | None = None,
                  target_dir: Path | None = None) -> None:
    target = target_dir or root / '.build/rust-app/target'
    manifest = manifest or root / 'rust/Cargo.toml'
    if clean:
        clean_archive(root, toolchain, environment, target_dir=target)
    subprocess.run([str(toolchain / 'cargo'), 'build', '--offline', '--locked', '--release',
                    '--manifest-path', str(manifest), '--target', TARGET,
                    '--target-dir', str(target), '-p', package, '--lib', '--jobs', '2',
                    *([] if default_features else ['--no-default-features']),
                    *(['--features', features] if features else []),
                    *(arg for value in cargo_config for arg in ('--config', value))],
                   cwd=root, env=environment, check=True)
