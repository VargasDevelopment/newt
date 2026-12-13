#!/usr/bin/env python3
"""tools/preview.py --a4 writes the A4 frame as a lossless 552 x 768 PNG; X3 exports still refuse it."""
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


def main():
    with tempfile.TemporaryDirectory() as directory:
        subprocess.run([sys.executable, "-B", str(ROOT / "tools/preview.py"), "--a4", "--output", directory],
                       cwd=ROOT, check=True, capture_output=True)
        pbm = (Path(directory) / "preview.pbm").read_bytes()
        png = (Path(directory) / "preview.png").read_bytes()
    header = b"P4\n552 768\n"
    assert pbm.startswith(header), pbm[:16]
    assert decoded(png) == (552, 768, pbm[len(header):]), "the A4 PNG lost PBM pixels"
    try:
        png_from_pbm(pbm)
    except ValueError as error:
        assert "528 x 792 or 792 x 528" in str(error), error
    else:
        raise AssertionError("an X3 export accepted an A4 frame")
    print("PASS preview --a4 exports a lossless 552 x 768 PNG; X3 exports refuse A4 frames")


if __name__ == "__main__":
    main()
