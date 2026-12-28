"""Optional Cargo dependencies, for host checks that build the default firmware."""
from pathlib import Path
import shutil
import tomllib


def required(manifest: Path) -> list[str]:
    """The dependencies a build without extra features needs."""
    declared = tomllib.loads(manifest.read_text())['dependencies']
    return [name for name, spec in declared.items() if not (isinstance(spec, dict) and spec.get('optional'))]


def copy_rust(source: Path, destination: Path, *skip: str) -> None:
    """Copy a Rust source tree to build in. Every copy of rust/ is made here
    (tests/rust_copy_test.py), without rewriting sealed manifests."""
    shutil.copytree(source, destination, ignore=shutil.ignore_patterns('target', '__pycache__', *skip))
