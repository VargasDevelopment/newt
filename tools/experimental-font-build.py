#!/usr/bin/env python3
"""TEMPORARY owner-evaluation build: the daily image, booting on a curated reading font.

The daily image excludes curated data. This build links the curated catalog
and sets NEWT_EXPERIMENTAL_READER_FONT as its initial selection. The extra
feature makes publication checks reject the image. Remove this tool once a
reader-facing font choice exists.
"""
import argparse
import importlib.util
from pathlib import Path
import sys
import subprocess

sys.dont_write_bytecode = True
sys.pycache_prefix = None

from daily_firmware import FEATURES

ROOT = Path(__file__).resolve().parents[1]
FONTS = ROOT / "rust/reader-atlas/fonts"


def main() -> None:
    spec = importlib.util.spec_from_file_location("diagnostic_build", Path(__file__).with_name("page-turn-trace-build.py"))
    diagnostic = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(diagnostic)
    curated = sorted(path.name for path in FONTS.iterdir() if path.is_dir())
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--font", required=True, choices=curated, help="the curated font the image boots on")
    font = parser.parse_known_args()[0].font
    subprocess.run([sys.executable, "-B", str(ROOT / "tools/import-reader-font.py"), "--check"],
                   cwd=ROOT, check=True)
    diagnostic.main(FEATURES + ("experimental-reader-font",), {"NEWT_EXPERIMENTAL_READER_FONT": font}, parser)


if __name__ == "__main__":
    main()
