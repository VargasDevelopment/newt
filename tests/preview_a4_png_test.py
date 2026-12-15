#!/usr/bin/env python3
"""tools/preview.py writes the A4 frame as a lossless 552 x 768 PNG from A4 fixtures; X3 exports
still refuse it."""
from contextlib import redirect_stderr
import io
import os
from pathlib import Path
import re
import struct
import subprocess
import sys
import tempfile
from unittest.mock import patch
import zlib

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
from host_common import FRAME_GEOMETRIES, png_from_pbm
import preview
import preview_driver
import rust_preview
from preview_driver import update_fixtures
from system_ui_contract import FIRST_NEWT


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
    """The preview's PBM and PNG bytes."""
    with tempfile.TemporaryDirectory() as directory:
        subprocess.run([sys.executable, "-B", str(ROOT / "tools/preview.py"), "--output", directory,
                        *arguments], cwd=ROOT, check=True, capture_output=True)
        return (Path(directory) / "preview.pbm").read_bytes(), (Path(directory) / "preview.png").read_bytes()


def check_selectors():
    # This phase owns the A4 build directory only. Leave the parallel X3 build alone.
    for flags in ([], ["--profile", "xteink-x3"], ["--device", "xteink-x3"]):
        with (patch.object(preview, "build") as build, patch.object(preview, "cli") as cli,
              patch.object(preview, "export_preview") as write):
            preview.main(flags)
            build.assert_called_once_with(a4=False)
            cli.assert_called_once_with(build.return_value, a4=False)
            assert write.call_args.kwargs["geometries"] == FRAME_GEOMETRIES

    for flags in (["--profile", "unknown"], ["--device", "unknown"], ["--profile", "xteink-x3", "--a4"],
                  ["--device", "eego-a4", "--a4"], ["--profile", "xteink-x3", "--device", "eego-a4"],
                  ["--device", "eego-a4", "--profile", "xteink-x3"]):
        with patch.object(preview, "build", side_effect=AssertionError(flags)), redirect_stderr(io.StringIO()):
            try:
                preview.main(flags)
            except SystemExit as error:
                assert error.code == 2, flags
            else:
                raise AssertionError(flags)
    print("PASS preview defaults to X3 and rejects invalid or conflicting selectors before building")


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
# OnlineCheck::diagnostic_code for Ready and NoRelease.
READY, NO_RELEASE = 3, 8


def online_result(firmware, update):
    """The firmware's own GitHub check result in an A4 preview of `update`."""
    with tempfile.TemporaryDirectory() as kept:
        os.environ["NEWT_PREVIEW_KEEP"] = kept
        try:
            preview_driver.preview(firmware, CHECK + [update], a4=True)
        finally:
            del os.environ["NEWT_PREVIEW_KEEP"]
        return int(re.search(r"Newt update online: result (\d+)", (Path(kept) / "serial.log").read_text())[1])


def main():
    check_selectors()
    # ESP32-C3 images fail the A4's own chip check, so A4 installs would fail.
    assert chips(a4=False) == {5} and chips(a4=True) == {9}, "an A4 world held another chip's image"
    header = b"P4\n552 768\n"
    pbm, png = export("--profile", "eego-a4", "--clock", "01:23")
    assert pbm.startswith(header), pbm[:16]
    assert decoded(png) == (552, 768, pbm[len(header):]), "the A4 PNG lost PBM pixels"
    # Only the A4's own clock chip fixture can carry the invented time to Home.
    later, _ = export("--a4", "--clock", "14:59")
    assert later.startswith(header) and later != pbm, "the A4 preview ignored its clock fixture"
    # An X3 release answers no A4 check, which then reads as unreachable.
    firmware = rust_preview.build(a4=True)
    assert [online_result(firmware, name) for name in ("check-ready", "check-no-release")] == [READY, NO_RELEASE], \
        "the A4 GitHub check met X3 releases"
    try:
        png_from_pbm(pbm)
    except ValueError as error:
        assert "528 x 792 or 792 x 528" in str(error), error
    else:
        raise AssertionError("an X3 export accepted an A4 frame")
    print("PASS preview exports a lossless 552 x 768 PNG over A4 fixtures and releases; X3 exports refuse A4 frames")

    _, first = export("--device", "eego-a4", "--screen", "device", "--actions", FIRST_NEWT)
    width, height, pixels = decoded(first)
    assert (width, height) == (552, 768)
    # Only the mascot has ink between the title and caption.
    columns = [x for x in range(width)
               if any(pixels[(y * width + x) // 8] & (0x80 >> (x % 8)) for y in range(300, 520))]
    assert columns and (columns[0], columns[-1] + 1) == (162, 390), "expected 162 px margins around the first Newt"
    print("PASS preview --device eego-a4 centres the first Newt")


if __name__ == "__main__":
    main()
