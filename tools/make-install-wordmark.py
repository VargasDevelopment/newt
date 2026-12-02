#!/usr/bin/env python3
"""Cut Newt's wordmark images from the frozen approved brand PNG.

The source is assets/frosted-home/source/assets/newt-brand-reference.png,
identity-checked against its freeze manifest (tools/brand_source.py), and
the crop is Stage Home's approved wordmark crop (WORDMARK_CROP,
tools/make-stage-backdrop.py; assets/frosted-home/source/frozen-design.md).

- installer/src/newt-wordmark.png: the crop's RGB pixels, unchanged; the
  install page multiplies it over its background.
- docs/newt-wordmark-light.png and docs/newt-wordmark-dark.png: the README's
  light- and dark-theme images. Each pixel's ink, 255 minus its gray level,
  becomes alpha, so the crop's anti-aliasing survives on any background. The
  light image is black ink (over white it reproduces the crop); the dark image
  is white ink. Both are PAD wider on the right, for the full stop that hangs
  there, so the letters and the stop together centre: the master circle
  (STOP_CENTRE, STOP_DIAMETER in make-stage-backdrop.py), its alpha from
  exact coverage, Wild Iris on light and Wisteria on dark.

Standard library only.

  make-install-wordmark.py           write all three images
  make-install-wordmark.py --check   the committed files hold exactly these pixels
"""
import argparse
import importlib.util
from pathlib import Path
import struct
import sys
import zlib

from brand_source import brand_pixels

ROOT = Path(__file__).resolve().parents[1]
OUTPUT = ROOT / 'installer/src/newt-wordmark.png'
# README theme images: path -> (ink colour, full stop colour).
THEMED = {ROOT / 'docs/newt-wordmark-light.png': ((0, 0, 0), (0x80, 0x63, 0xa6)),        # Wild Iris
          ROOT / 'docs/newt-wordmark-dark.png': ((255, 255, 255), (0xb3, 0xa0, 0xcf))}  # Wisteria
# Columns added right of the crop for the full stop: with them the letters and
# the stop together centre in the image. README and docs/INSTALL.md show the
# images at half width, (628 + PAD) / 2, so the letters keep their size.
PAD = 66
SOURCE_W = 1024


def tool(name):
    spec = importlib.util.spec_from_file_location(name.replace('-', '_'), ROOT / 'tools' / f'{name}.py')
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def crop():
    """(width, height, filtered scanlines): each row a 0 filter byte and its RGB bytes."""
    x, y, width, height = tool('make-stage-backdrop').WORDMARK_CROP
    pixels = brand_pixels()
    rows = (b'\0' + bytes(pixels[((y + row) * SOURCE_W + x) * 3:((y + row) * SOURCE_W + x + width) * 3])
            for row in range(height))
    return width, height, b''.join(rows)


def stop_alpha():
    """{(x, y): alpha} of the full stop in the widened image: each pixel's exact
    coverage on a 16x16 sample grid, in integer units of 1/640 px."""
    backdrop = tool('make-stage-backdrop')
    n, unit = 16, 640
    def exact(value):
        if (value * unit).denominator != 1:
            raise ValueError('The full stop needs a finer unit')
        return int(value * unit)
    cx, cy = exact(backdrop.STOP_CENTRE[0]), exact(backdrop.STOP_CENTRE[1])
    r = exact(backdrop.STOP_DIAMETER / 2)
    alpha = {}
    for y in range((cy - r) // unit, (cy + r) // unit + 1):
        for x in range((cx - r) // unit, (cx + r) // unit + 1):
            covered = sum((unit * x + unit * (2 * i + 1) // (2 * n) - cx) ** 2
                          + (unit * y + unit * (2 * j + 1) // (2 * n) - cy) ** 2 <= r * r
                          for j in range(n) for i in range(n))
            if covered:
                alpha[x, y] = (510 * covered + n * n) // (2 * n * n)
    return alpha


def themed(width, scanlines, ink, stop):
    """RGBA scanlines PAD wider: `ink` with alpha from each RGB pixel's
    ink coverage, and the full stop in `stop`."""
    dot, blank = stop_alpha(), bytes(ink) + b'\0'
    rows = []
    for y, start in enumerate(range(0, len(scanlines), width * 3 + 1)):
        rgb = scanlines[start + 1:start + 1 + width * 3]
        row = bytearray(b'\0')
        for i in range(0, len(rgb), 3):
            row += bytes(ink) + bytes((255 - (rgb[i] + rgb[i + 1] + rgb[i + 2] + 1) // 3,))
        for x in range(width, width + PAD):
            row += bytes(stop) + bytes((dot[x, y],)) if (x, y) in dot else blank
        rows.append(bytes(row))
    return b''.join(rows)


def chunk(kind, body):
    return struct.pack('>I', len(body)) + kind + body + struct.pack('>I', zlib.crc32(kind + body))


def ihdr(width, height, colour_type):
    return struct.pack('>IIBBBBB', width, height, 8, colour_type, 0, 0, 0)


def png(header, scanlines):
    return (b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', header) + chunk(b'IDAT', zlib.compress(scanlines, 9))
            + chunk(b'IEND', b''))


def decoded(data):
    """(IHDR body, scanlines) of a PNG this tool wrote; compression may differ by zlib build."""
    position, header, stream = 8, None, bytearray()
    while position < len(data):
        size = struct.unpack('>I', data[position:position + 4])[0]
        kind, body = data[position + 4:position + 8], data[position + 8:position + 8 + size]
        if kind == b'IHDR':
            header = body
        elif kind == b'IDAT':
            stream.extend(body)
        position += size + 12
    return header, zlib.decompress(stream)


def main():
    parser = argparse.ArgumentParser(description=__doc__.split('\n\n')[0])
    parser.add_argument('--check', action='store_true')
    args = parser.parse_args()
    width, height, scanlines = crop()
    images = {OUTPUT: (ihdr(width, height, 2), scanlines)}
    images.update({path: (ihdr(width + PAD, height, 6), themed(width, scanlines, *colours))
                   for path, colours in THEMED.items()})
    failed = False
    for path, expected in images.items():
        name = path.relative_to(ROOT)
        size = '{}x{}'.format(*struct.unpack('>II', expected[0][:8]))
        if not args.check:
            path.write_bytes(png(*expected))
            print(f'Wrote {name} ({size})')
        elif not path.is_file() or decoded(path.read_bytes()) != expected:
            print(f'FAIL {name} is not cut from the approved wordmark crop; run tools/make-install-wordmark.py')
            failed = True
        else:
            print(f'PASS {name} is cut from the approved wordmark crop ({size})')
    return 1 if failed else 0


if __name__ == '__main__':
    sys.exit(main())
