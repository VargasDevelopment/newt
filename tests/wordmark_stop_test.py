#!/usr/bin/env python3
"""The wordmark's full stop (docs/provenance.md): the header stop's pixels
against the master circle, the Stage and system header rasters changed only
there, and the README images' stop with their letters as cut. The sleep and
Quick Start stamp's stop is tested with the stamp (rust/tests/device_ui)."""
from fractions import Fraction
from pathlib import Path
import importlib.util
import re
import sys
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'tools'))


def tool(name):
    spec = importlib.util.spec_from_file_location(name.replace('-', '_'), ROOT / 'tools' / f'{name}.py')
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


backdrop = tool('make-stage-backdrop')
install = tool('make-install-wordmark')
W, H = backdrop.W, backdrop.H


def tones(packed):
    plane = backdrop.PLANE
    return [(packed[i // 8] >> (7 - i % 8) & 1) | (packed[plane + i // 8] >> (7 - i % 8) & 1) << 1
            for i in range(W * H)]


def system_raster():
    text = backdrop.SYSTEM_DATA.read_text()
    tiles, entries = backdrop.rust_array(text, 'BASE_TILES')[1], backdrop.rust_array(text, 'BASE_MAP')[1]
    return [tiles[entries[y // 8 * (W // 8) + x // 8] * 16 + y % 8 * 2 + x % 8 // 4] >> (6 - 2 * (x % 4)) & 3
            for y in range(H) for x in range(W)]


def changes(before, after):
    return {(i % W, i // W) for i, (a, b) in enumerate(zip(before, after)) if a != b}


class HeaderStop(unittest.TestCase):
    stop = backdrop.header_stop()

    def test_the_stop_is_the_master_circle_at_the_wordmark_scale(self):
        x0, y0, w, h = backdrop.WORDMARK_BOX
        cx = x0 + backdrop.STOP_CENTRE[0] * w / backdrop.WORDMARK_CROP[2]
        cy = y0 + backdrop.STOP_CENTRE[1] * h / backdrop.WORDMARK_CROP[3]
        xs, ys = {x for x, _ in self.stop}, {y for _, y in self.stop}
        self.assertEqual((min(xs), max(xs), min(ys), max(ys)), (115, 121, 30, 36))
        self.assertLessEqual(abs(Fraction(min(xs) + max(xs) + 1, 2) - cx), Fraction(1, 2))
        self.assertLessEqual(abs(Fraction(min(ys) + max(ys) + 1, 2) - cy), Fraction(1, 2))
        # 47.1 crop px is 6.45 header px: whole pixels, rounded up so one bit reads round.
        self.assertEqual(backdrop.STOP_DIAMETER * w / backdrop.WORDMARK_CROP[2] // 1 + 1, len(xs))

    def test_one_bit_reads_round_not_square(self):
        widths = [sum(1 for (_, y), tone in self.stop.items() if y == row and tone < 2) for row in range(30, 37)]
        self.assertEqual(widths, [3, 5, 7, 7, 7, 5, 3])

    def test_the_rasters_change_only_under_the_stop_and_keep_a_gap_to_the_t(self):
        stage = (ROOT / 'rust/stage-home/assets/frosted-home/stage-backdrop.bin').read_bytes()
        self.assertEqual(stage, backdrop.OUTPUTS[0].read_bytes())
        real = backdrop.stamp_stop
        backdrop.stamp_stop = lambda tones: None
        try:
            stage_without, system_without = tones(backdrop.backdrop()), backdrop.system_base()
        finally:
            backdrop.stamp_stop = real
        for name, before, after in (('Stage', stage_without, tones(stage)),
                                    ('system header', system_without, system_raster())):
            with self.subTest(name):
                self.assertLessEqual(changes(before, after), set(self.stop))
                for (x, y), tone in self.stop.items():
                    self.assertEqual(after[y * W + x], min(before[y * W + x], tone))
                # The t's ink (tones 0-1, both planes' one-bit ink) ends two
                # or more columns before the stop's leftmost pixel.
                t_ink = max(x for y in range(30, 37) for x in range(28, 115) if before[y * W + x] < 2)
                self.assertGreaterEqual(min(x for x, _ in self.stop) - t_ink - 1, 2)


class ReadmeStop(unittest.TestCase):
    def test_the_readme_images_add_the_stop_beside_the_letters_as_cut(self):
        header, rgb = install.decoded(install.OUTPUT.read_bytes())
        cut_w, cut_h = int.from_bytes(header[:4], 'big'), int.from_bytes(header[4:8], 'big')
        pad = install.PAD
        for path, (ink, colour) in install.THEMED.items():
            with self.subTest(path.name):
                header, rgba = install.decoded(path.read_bytes())
                width = int.from_bytes(header[:4], 'big')
                self.assertEqual((width, int.from_bytes(header[4:8], 'big')), (cut_w + pad, cut_h))
                weight = cx = cy = 0
                shown = set()
                for y in range(cut_h):
                    row = rgba[y * (4 * width + 1) + 1:(y + 1) * (4 * width + 1)]
                    cut = rgb[y * (3 * cut_w + 1) + 1:(y + 1) * (3 * cut_w + 1)]
                    for x in range(width):
                        pixel, alpha = tuple(row[4 * x:4 * x + 3]), row[4 * x + 3]
                        if alpha >= 64:
                            shown.add(x)
                        if x < cut_w:
                            r, g, b = cut[3 * x:3 * x + 3]
                            self.assertEqual((pixel, alpha), (ink, 255 - (r + g + b + 1) // 3))
                        elif alpha:
                            self.assertEqual(pixel, colour)
                            weight, cx, cy = weight + alpha, cx + alpha * (x + 0.5), cy + alpha * (y + 0.5)
                # What is seen, letters and stop, centres in the image.
                self.assertLessEqual(abs(min(shown) + max(shown) - (width - 1)), 1)
                self.assertAlmostEqual(cx / weight, float(backdrop.STOP_CENTRE[0]), delta=0.01)
                self.assertAlmostEqual(cy / weight, float(backdrop.STOP_CENTRE[1]), delta=0.01)
                self.assertAlmostEqual(2 * (weight / 255 / 3.141592653589793) ** 0.5,
                                       float(backdrop.STOP_DIAMETER), delta=0.05)

    def test_the_docs_show_the_letters_at_their_old_size(self):
        width = 628 + install.PAD
        for doc in ('README.md', 'docs/INSTALL.md'):
            with self.subTest(doc):
                shown = re.search(r'<img src="[^"]*newt-wordmark-light\.png"[^>]*width="(\d+)"',
                                  (ROOT / doc).read_text())
                self.assertEqual(2 * int(shown[1]), width)


if __name__ == '__main__':
    unittest.main()
