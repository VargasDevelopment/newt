#!/usr/bin/env python3
"""Generate the 30 px reader atlas's packed ink from its pinned coverage data."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import zlib

from reader_atlas_bits import tight_ink, update_identity

ROOT = Path(__file__).resolve().parents[1]
CRATE = ROOT / 'rust/reader-atlas'
SOURCE = CRATE / 'source/reader_font_data.inc.zlib'
ORIGINAL_SHA = 'd06c02a0d9fddb7c3ea78ef4e1fa15d03538c3e9c54185f87491567a9bd022bc'


def read_source_bytes():
    raw = zlib.decompress(SOURCE.read_bytes())
    if hashlib.sha256(raw).hexdigest() != ORIGINAL_SHA:
        raise ValueError('pinned original reader coverage changed')
    return raw


def rows(values, count=16):
    return '\n'.join('    ' + ', '.join(map(str, values[at:at + count])) + ','
                     for at in range(0, len(values), count))


def share_classes(text):
    # Equal frozen classes share a symbol, without changing a lookup or descriptor.
    canonical, alias = 'kAddedItalicClasses', 'kAddedBoldItalicClasses'
    source = read_source_bytes().decode()
    values = []
    for name in (canonical, alias):
        match = re.search(r'static constexpr AddedKernClasses ' + name + r'\[\] = \{(.*?)\};', source, re.S)
        if match is None:
            raise ValueError('frozen kerning classes missing: ' + name)
        values.append(re.findall(r'\{\s*(\d+),\s*(\d+)\s*\}', match[1]))
    if len(values[0]) != 2041 or values[0] != values[1]:
        raise ValueError('frozen kerning classes differ')
    pattern = r'pub\(super\) static (NAME): \[AddedKernClasses; 2041\] = \[(.*?)\];'
    first = re.search(pattern.replace('(NAME)', canonical), text, re.S)
    if first is None or re.findall(r'left: (\d+), right: (\d+)', first[1]) != values[0]:
        raise ValueError('Rust canonical classes differ from frozen values')
    declaration = 'pub(super) use self::' + canonical + ' as ' + alias + ';'
    duplicate = re.search(pattern.replace('(NAME)', alias), text, re.S)
    if duplicate is not None:
        if re.findall(r'left: (\d+), right: (\d+)', duplicate[1]) != values[0]:
            raise ValueError('Rust duplicate classes differ from frozen values')
        text = text[:duplicate.start()] + declaration + text[duplicate.end():]
    elif text.count(declaration) != 1:
        raise ValueError('one frozen class alias required')
    return text, dict(canonical=canonical, alias=alias, elements=2041, saved_bytes=8164)


def source_values(source, name):
    match = re.search(r'static constexpr [^\n]+ ' + name + r'\[\] = \{(.*?)\};', source, re.S)
    return match[1]


def integers(text):
    return [int(token, 0) for token in text.replace(',', ' ').split()]


def replace_array(text, name, kind, values, body):
    pattern = rf'pub\(super\) static {name}: \[{kind}; \d+\] = \[.*?\];'
    declaration = f'pub(super) static {name}: [{kind}; {len(values)}] = [\n{body}\n];'
    text, replaced = re.subn(pattern, lambda _: declaration, text, flags=re.S)
    if replaced != 1:
        raise ValueError('expected one atlas declaration: ' + name)
    return text


class Pool:
    def __init__(self, source, name):
        self.name = name
        self.source = bytes(integers(source_values(source, name)))
        self.pixels = bytearray()
        self.offsets = {}

    def add(self, w, h, offset):
        glyph = tight_ink(w, h, self.source[offset:offset + (w + 3) // 4 * h])
        if glyph not in self.offsets:
            self.offsets[glyph] = len(self.pixels)
            self.pixels.extend(glyph)
        return self.offsets[glyph]

    def render(self, text):
        return replace_array(text, self.name, 'u8', self.pixels, rows(self.pixels))


def update_glyphs(text, source, name, pool, offsets_name=None):
    original = [integers(glyph) for glyph in re.findall(r'\{([^{}]*)\}', source_values(source, name))]
    bases = integers(source_values(source, offsets_name)) if offsets_name else [0] * len(original)
    records, offsets = [], []
    for (w, h, advance, left, top, offset), base in zip(original, bases, strict=True):
        offset = pool.add(w, h, base + offset)
        if offsets_name:
            offsets.append(offset)
            offset = 0
        if offset > 0xffff:
            raise ValueError(f'{name}: glyph offset exceeds u16')
        records.append(f'    AtlasGlyph {{ width: {w}, height: {h}, advance16: {advance}, '
                       f'left: {left}, top: {top}, offset: {offset} }},')
    text = replace_array(text, name, 'AtlasGlyph', original, '\n'.join(records))
    if offsets_name:
        text = replace_array(text, offsets_name, 'u32', offsets, rows(offsets))
    return text


def generate(text):
    source = read_source_bytes().decode()
    added = Pool(source, 'kReaderAddedBitmap')
    pools = [added]
    for style in ('Regular', 'Bold', 'Italic', 'BoldItalic'):
        for suffix in ('', 'Extra'):
            stem = 'kReader' + (style if style != 'Regular' else '') + suffix
            pool = Pool(source, stem + 'Bitmap')
            text = update_glyphs(text, source, stem + 'Glyphs', pool)
            pools.append(pool)
        text = update_glyphs(text, source, f'kAdded{style}Glyphs', added, f'kAdded{style}Offsets')
    for pool in pools:
        text = pool.render(text)
    return text, {pool.name: len(pool.pixels) for pool in pools}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--check', action='store_true')
    args = parser.parse_args()
    path = CRATE / 'src/data.rs'
    identity = CRATE / 'src/identity.rs'
    provenance_path = CRATE / 'provenance.json'
    original = json.loads(provenance_path.read_text())
    provenance = dict(original)
    before = path.read_text()
    after, bitmaps = generate(before)
    after, sharing = share_classes(after)

    source_bytes = sum(table['flash_bytes'] for table in provenance['arrays'] if table['rust'] in bitmaps)
    packed_bytes = sum(bitmaps.values())
    provenance['bitmap_storage'] = dict(
        encoding='1-bit, trimmed borders, no row padding, MSB first; original sampling grid retained',
        tables=bitmaps)
    provenance['tables_note'] = 'arrays describes the pinned source tables before bitmap packing.'
    provenance['flash_table_bytes'] = (sum(table['flash_bytes'] for table in provenance['arrays'])
                                       - sharing['saved_bytes'] - source_bytes + packed_bytes)
    provenance['data_rs_sha256'] = hashlib.sha256(after.encode()).hexdigest()
    provenance['shared_classes'] = sharing
    identity_text = update_identity(provenance)
    if args.check:
        if after != before or provenance != original or identity.read_text() != identity_text:
            raise ValueError('atlas tables or identity differ from their deterministic generation')
    else:
        path.write_text(after)
        identity.write_text(identity_text)
        provenance_path.write_text(json.dumps(provenance, indent=2) + '\n')
    print(f'PASS: pinned 30 px reader coverage packed as {packed_bytes} bytes of 1-bit ink')


if __name__ == '__main__':
    main()
