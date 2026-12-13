#!/usr/bin/env python3
"""tools/preview.py --a4 writes the A4 frame as a lossless 552 x 768 PNG from A4 fixtures; X3 exports
still refuse it."""
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import zlib

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
from host_common import png_from_pbm
import preview_driver
import rust_preview
from preview_driver import update_fixtures


def decoded(png):
    """(width, height, PBM-polarity rows) of png_from_pbm's one-bit, unfiltered PNG."""
    assert png.startswith(b"\x89PNG\r\n\x1a\n")
    width, height, depth, kind = struct.unpack(">IIBB", png[16:26])
    assert png[12:16] == b"IHDR" and (depth, kind) == (1, 0)
    length = struct.unpack(">I", png[33:37])[0]
    assert png[37:41] == b"IDAT"
    raw = zlib.decompress(png[41:41 + length])
    stride = width // 8 + 1
    assert len(raw) == stride * height and all(raw[y * stride] == 0 for y in range(height))
    return width, height, b"".join(bytes(byte ^ 255 for byte in raw[y * stride + 1:(y + 1) * stride])
                                   for y in range(height))


def export(*arguments):
    """The A4 Home preview's PBM and PNG bytes."""
    with tempfile.TemporaryDirectory() as directory:
        subprocess.run([sys.executable, "-B", str(ROOT / "tools/preview.py"), "--a4", "--output", directory,
                        *arguments], cwd=ROOT, check=True, capture_output=True)
        return (Path(directory) / "preview.pbm").read_bytes(), (Path(directory) / "preview.png").read_bytes()


# The update worlds that hold firmware images.
IMAGE_WORLDS = ("newer", "firmware-lower", "firmware-higher", "firmware", "firmware-other-slot", "firmware-more",
                "firmware-unconfirmed", "official-return", "check-ready", "test-builds")


def chips(a4):
    """The chip ID in every app image a world for that target can hold."""
    images = list(update_fixtures.others(a4).values())
    for name in IMAGE_WORLDS:
        world = update_fixtures.update_world(name, a4)
        images += [*world["files"].values(), world["app1"], *world["http"].values()]
    return {struct.unpack_from("<H", image, 12)[0] for image in images
            if isinstance(image, bytes) and image.startswith(b"\xe9")}


# Settings, then Update and its GitHub check.
CHECK = ["--screen", "device", "--actions", "next,next,next,next,next,next,activate,activate", "--update"]


def main():
    # ESP32-C3 images fail the A4's own chip check, so A4 installs would fail.
    assert chips(a4=False) == {5} and chips(a4=True) == {9}, "an A4 world held another chip's image"
    pbm, png = export("--clock", "01:23")
    # Only the A4's own clock chip fixture can carry the invented time to Home.
    assert export("--clock", "14:59")[0] != pbm, "the A4 preview ignored its clock fixture"
    # An X3 release answers neither A4 check, so both would read as unreachable.
    firmware = rust_preview.build(a4=True)
    ready, missing = (preview_driver.preview(firmware, CHECK + [name], a4=True)[0]
                      for name in ("check-ready", "check-no-release"))
    assert ready != missing, "the A4 GitHub check met X3 releases"
    header = b"P4\n552 768\n"
    assert pbm.startswith(header), pbm[:16]
    assert decoded(png) == (552, 768, pbm[len(header):]), "the A4 PNG lost PBM pixels"
    try:
        png_from_pbm(pbm)
    except ValueError as error:
        assert "528 x 792 or 792 x 528" in str(error), error
    else:
        raise AssertionError("an X3 export accepted an A4 frame")
    print("PASS preview --a4 exports a lossless 552 x 768 PNG over A4 fixtures and releases; X3 exports refuse A4 frames")


if __name__ == "__main__":
    main()
