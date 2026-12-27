"""The fake Cargo of the build harnesses."""
from pathlib import Path


def cargo_build(project: Path) -> str:
    """Makes the archive a Cargo build of newt-app-image makes in `project`;
    returns Cargo's (empty) output."""
    release = project / '.build/rust-app/target/riscv32imc-unknown-none-elf/release'
    release.mkdir(parents=True, exist_ok=True)
    (release / 'libnewt_app_image.a').write_bytes(b'archive')
    return ''
