"""Curated reading-font importer: pinned sources, exact rebuild, deterministic output, kept coverage."""
import importlib.util
import json
from pathlib import Path
import shutil
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'tools'))
SPEC = importlib.util.spec_from_file_location('import_reader_font', ROOT / 'tools/import-reader-font.py')
IMPORTER = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(IMPORTER)
# OFL fonts already in the repository: pinned Lexend Deca Regular and Inter.
ASSETS = ROOT / 'assets/frosted-home/source/assets'


def pinned_freetype():
    """Rendering needs system FreeType at the version sources.json pins."""
    try:
        IMPORTER.tool('make-native-reader-sizes.py').FreeType(
            json.loads((IMPORTER.FONTS / 'sources.json').read_text())['rasterizer'])
    except (OSError, ValueError):
        return False
    return True


class Sources(unittest.TestCase):
    def test_changed_source_is_refused(self):
        lexend = (ASSETS / 'LexendDeca.ttf').read_bytes()
        profile = {'faces': {style: {'file': 'Face.ttf', 'sha256': IMPORTER.sha256(lexend)} for style in IMPORTER.STYLES}}
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'Face.ttf'
            path.write_bytes(lexend)
            self.assertEqual(set(IMPORTER.sources(profile, directory).values()), {path})
            path.write_bytes(lexend[:-1] + bytes([lexend[-1] ^ 1]))
            with self.assertRaisesRegex(ValueError, 'pinned source mismatch: Face.ttf'):
                IMPORTER.sources(profile, directory)

    def test_check_refuses_an_edited_generated_font(self):
        fonts = IMPORTER.fonts()
        self.assertEqual(IMPORTER.check(), fonts)
        with tempfile.TemporaryDirectory() as directory:
            copy = Path(directory) / 'fonts'
            shutil.copytree(IMPORTER.GENERATED, copy)
            original, IMPORTER.GENERATED = IMPORTER.GENERATED, copy
            try:
                native = copy / fonts[0] / 'native.rs'
                native.write_text(native.read_text().replace('g(', 'g( ', 1))
                with self.assertRaisesRegex(ValueError, 'native.rs differs from provenance'):
                    IMPORTER.check()
            finally:
                IMPORTER.GENERATED = original


@unittest.skipUnless(pinned_freetype(), 'needs system FreeType at the pinned version')
class Import(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.base = IMPORTER.today()

    def test_today_rebuilds_exactly(self):
        paths = IMPORTER.today_sources(ASSETS)
        self.assertEqual(list(paths), ['Regular'])
        rows, owned = IMPORTER.reproduce(paths, self.base)
        self.assertEqual(len(owned['Regular']), 606)
        self.assertEqual(rows, [(style, 0, 0, 0, 0) for style in IMPORTER.STYLES])

    def test_import_is_deterministic_and_keeps_every_fallback_glyph(self):
        paths = {'Regular': ASSETS / 'Inter.ttf'}
        atlas, owned = IMPORTER.import_font(paths, self.base)
        again, again_owned = IMPORTER.import_font(paths, self.base)
        self.assertEqual(IMPORTER.encode(atlas, owned, 'test', [])[0],
                         IMPORTER.encode(again, again_owned, 'test', [])[0])
        self.assertEqual(atlas.codepoints, self.base.codepoints)
        mine = set(owned['Regular'])
        self.assertTrue(100 < len(mine) < len(self.base.codepoints))
        regular, today = atlas.faces[0], self.base.faces[0]
        kept = [i for i in range(len(today.glyphs)) if i not in mine]
        self.assertEqual([regular.glyphs[i] for i in kept], [today.glyphs[i] for i in kept])
        for px, shapes in today.native.items():
            self.assertEqual([regular.native[px][i] for i in kept if i < IMPORTER.LEGACY],
                             [shapes[i] for i in kept if i < IMPORTER.LEGACY])
        self.assertEqual(atlas.faces[1:], self.base.faces[1:])


if __name__ == '__main__':
    unittest.main()
