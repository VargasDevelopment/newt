#!/usr/bin/env python3
"""Import a curated reading font into the reader atlas's own table format.

A profile (assets/fonts/profiles/<id>.json) pins four TrueType faces by
SHA-256. For each of today's atlas codepoints, a face's own glyph wins where
its cmap has one; every other codepoint keeps today's NewtReadingAtlas glyph,
advance, kerning and native shapes, so coverage never drops below today's.
Kerning between the font's glyphs comes from its GPOS 'kern' pairs; pairs
that cross between the font and today's glyphs are zero, as across today's
sources. Rendering uses the pinned rasterizer profile in sources.json: the
same FreeType path that reproduces today's 30 px and native-size shapes.

--font-source-dir DIR  hash-check the profile's TTFs in DIR, import, and write
                       rust/reader-atlas/fonts/<id>/ with its provenance.json.
--check                stdlib only: every generated font matches its provenance.
--reproduce DIR        rebuild today's atlas through the importer: pinned Lexend
                       faces found in DIR (by SHA-256) are re-rendered, the rest
                       round-trip through the generated tables; nothing is
                       written. assets/frosted-home/source/assets holds Regular.
"""
import argparse
from collections import defaultdict
from dataclasses import dataclass, replace
from fractions import Fraction
import hashlib
import importlib.util
import json
from pathlib import Path
import re
import struct
import unicodedata

from reader_atlas_bits import tight_ink

ROOT = Path(__file__).resolve().parents[1]
FONTS = ROOT / 'assets/fonts'
PROFILES = FONTS / 'profiles'
CRATE = ROOT / 'rust/reader-atlas'
GENERATED = CRATE / 'fonts'
STYLES = ('Regular', 'Bold', 'Italic', 'BoldItalic')
ASCII, LEGACY = 95, 341


def tool(name):
    spec = importlib.util.spec_from_file_location(name.replace('-', '_'), ROOT / 'tools' / name)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def sha256(data):
    return hashlib.sha256(data).hexdigest()


@dataclass(frozen=True)
class Glyph:
    """A 30 px glyph: box, advance in sixteenths, 2-bit rows of (width + 3) / 4 bytes."""
    width: int
    height: int
    advance16: int
    left: int
    top: int
    pixels: bytes


@dataclass(frozen=True)
class Shape:
    """A native-size Latin-core shape: 1-bit rows of (width + 7) / 8 bytes."""
    width: int
    height: int
    left: int
    top: int
    pixels: bytes


@dataclass
class Face:
    glyphs: list          # one Glyph per atlas codepoint
    kerning: dict         # (left index, right index) -> nonzero sixteenths
    native: dict          # px -> one Shape per Latin-core glyph


@dataclass
class Atlas:
    extra: list           # the 246 Latin-core codepoints after ASCII
    added: list           # the block-defined additions
    faces: list           # one Face per style

    @property
    def codepoints(self):
        return list(range(32, 127)) + self.extra + self.added


# ---- Reading the atlas tables the firmware compiles -------------------------------------------

STATIC = re.compile(r'(?:pub\(super\) )?static (\w+): \[(\w+); (\d+)\] = (\[.*?\]|\*include_bytes!\(.*?\));', re.S)
RECORDS = ('AtlasGlyph', 'AtlasKern', 'AtlasKernClasses', 'AddedKernClasses')
ALIAS = re.compile(r'pub\(super\) use self::(\w+) as (\w+);')


def statics(text, read_bin):
    """Every array the module declares, by name, as ints or int tuples."""
    arrays = {}
    for name, kind, count, body in STATIC.findall(text):
        if body.startswith('*include_bytes!'):
            values = list(read_bin(re.search(r'"([^"]+)"\)*$', body)[1]))
        elif kind in ('u8', 'u16', 'u32', 'i8'):
            values = [int(v) for v in re.findall(r'-?\d+', body[1:-1])]
        elif kind in RECORDS:
            # Struct literals name their fields; generated helper calls list them in order.
            values = [tuple(int(v) for v in re.findall(r':\s*(-?\d+)' if bracket == '{' else r'-?\d+', fields))
                      for bracket, fields in re.findall(r'\w+ ?([{(])([^})]*)[})]', body[1:-1])]
        else:
            continue
        if len(values) != int(count):
            raise ValueError(f'{name}: {len(values)} values for [{kind}; {count}]')
        arrays[name] = values
    for source, alias in ALIAS.findall(text):
        arrays[alias] = arrays[source]
    return arrays


def descriptors(text, kind):
    """The `kind { field: &table, ... }` Face or AddedFace descriptors, in style order."""
    found = [dict(re.findall(r'(\w+): &?(\w+|\[\])', body))
             for body in re.findall(r'\b' + kind + r' \{ _sealed: \(\), (.*?) \}', text)]
    if len(found) != len(STYLES):
        raise ValueError(f'expected four {kind} descriptors')
    return found


def decode(data_text, faces_text, native_text, read_bin):
    """The default atlas as the firmware's lookups answer it."""
    arrays = statics(data_text, read_bin)
    table = lambda name: [] if name == '[]' else arrays[name]
    extra, added = arrays['kReaderExtraCodepoints'], arrays['kReaderAddedCodepoints']
    pool = bytes(arrays['kReaderAddedBitmap'])
    if len(extra) != LEGACY - ASCII:
        raise ValueError('Latin-core extent changed')
    count = LEGACY + len(added)
    native = native_shapes(native_text, read_bin)
    faces = []
    for style, (f, a) in enumerate(zip(descriptors(faces_text, 'Face'), descriptors(faces_text, 'AddedFace'))):
        glyphs = []
        for index in range(count):
            if index < ASCII:
                (w, h, adv, left, top, at), source = table(f['glyphs'])[index], bytes(table(f['bitmap']))
            elif index < LEGACY:
                (w, h, adv, left, top, at), source = table(f['extra'])[index - ASCII], bytes(table(f['extra_bitmap']))
            else:
                (w, h, adv, left, top, at), source = table(a['glyphs'])[index - LEGACY], pool
                at += table(a['offsets'])[index - LEGACY]
            glyphs.append(Glyph(w, h, adv, left, top, unpack(w, h, source, at, 2)))
        faces.append(Face(glyphs, decode_kerning(f, a, table, count), {px: shapes[style] for px, shapes in native.items()}))
    return Atlas(extra, added, faces)


def decode_kerning(f, a, table, count):
    """Every nonzero pair exactly as `kern` in rust/reader-atlas/src/lib.rs resolves it."""
    pairs = {}
    ascii_pairs = table(f['ascii'])
    for key, value in ascii_pairs:
        pairs[divmod(key, ASCII)] = value
    classes, rows, cols, values = table(f['classes']), table(f['rows']), table(f['cols']), table(f['values'])
    by_right = defaultdict(list)
    for glyph, (_, right) in enumerate(classes):
        by_right[right].append(glyph)
    for left, (row, _) in enumerate(classes):
        if row == 0:
            continue
        seen = set()
        for at in range(rows[row - 1], rows[row]):
            if cols[at] in seen:
                continue
            seen.add(cols[at])
            for right in by_right[cols[at] + 1]:
                if not (ascii_pairs and left < ASCII and right < ASCII):
                    pairs[(left, right)] = values[at]
    classes, rows, cols, values = table(a['classes']), table(a['rows']), table(a['cols']), table(a['values'])
    by_right = defaultdict(list)
    for glyph, (_, right) in enumerate(classes):
        by_right[right].append(glyph)
    for left, (row, _) in enumerate(classes):
        for at in range(rows[row], rows[row + 1]):
            for right in by_right[cols[at]]:
                if left >= LEGACY or right >= LEGACY:
                    pairs[(left, right)] = values[at]
    if any(max(pair) >= count for pair in pairs):
        raise ValueError('kerning names a glyph outside the atlas')
    return {pair: value for pair, value in pairs.items() if value}


def unpack(width, height, source, at, depth):
    """Expand tight 1-bit ink to padded rows for comparisons or reimport."""
    stride = (width * depth + 7) // 8
    out = bytearray(stride * height)
    if width and height and source[at] != 0xff:
        trim = source[at]
        left, top = trim & 3, (trim >> 4) & 7
        w = width - left - ((trim >> 2) & 3)
        h = height - top - (trim >> 7)
        for y in range(h):
            for x in range(w):
                bit = y * w + x
                if source[at + 1 + bit // 8] & (0x80 >> (bit % 8)):
                    col = (left + x) * depth
                    out[(top + y) * stride + col // 8] |= (3 if depth == 2 else 1) << (8 - depth - col % 8)
    return bytes(out)


def native_shapes(text, read_bin):
    """px -> per style, the 341 native Latin-core shapes."""
    bitmaps = {name: bytes(values) for name, values in statics(text, read_bin).items()}
    sizes = {}
    for px, bitmap, body in re.findall(r'NativeSize \{ px: (\d+), bitmap: &(\w+), faces: \[(.*?)\n    \] \}', text, re.S):
        styles = []
        for base, records in re.findall(r'NativeFace \{ base: (\d+), glyphs: \[(.*?)\] \}', body, re.S):
            shapes = []
            for w, h, left, top, at in (map(int, g) for g in re.findall(r'g\((\d+),(\d+),(-?\d+),(-?\d+),(\d+)\)', records)):
                start = int(base) + at
                shapes.append(Shape(w, h, left, top, unpack(w, h, bitmaps[bitmap], start, 1)))
            if len(shapes) != LEGACY:
                raise ValueError(f'{px} px: expected {LEGACY} native shapes per face')
            styles.append(shapes)
        if len(styles) != len(STYLES):
            raise ValueError(f'{px} px: expected four native faces')
        sizes[int(px)] = styles
    return sizes


def today():
    """Today's atlas, after its pinned sources are checked."""
    provenance = json.loads((CRATE / 'provenance.json').read_text())
    data = (CRATE / 'src/data.rs').read_text()
    if sha256(data.encode()) != provenance['data_rs_sha256']:
        raise ValueError('src/data.rs differs from provenance')
    tool('make-native-reader-sizes.py').check()
    return decode(data, (CRATE / 'src/faces.rs').read_text(), (CRATE / 'src/native.rs').read_text(),
                  lambda path: (CRATE / 'src' / path).read_bytes())


# ---- The font's own glyphs -------------------------------------------------------------------

def default_lookups(raw):
    """GPOS lookups of the 'kern' feature in the default Latin (else DFLT) language system."""
    read = lambda at, fmt: struct.unpack_from('>' + fmt, raw, at)
    tables = {read(12 + 16 * i, '4s')[0]: read(12 + 16 * i + 8, 'I')[0] for i in range(read(4, 'H')[0])}
    if b'GPOS' not in tables:
        if b'kern' in tables:
            raise ValueError('a legacy kern table without GPOS is not supported')
        return read, None, []
    gpos = tables[b'GPOS']
    scripts, features, lookups = (gpos + v for v in read(gpos + 4, 'HHH'))
    found = {read(scripts + 2 + 6 * i, '4s')[0]: scripts + read(scripts + 6 + 6 * i, 'H')[0]
             for i in range(read(scripts, 'H')[0])}
    script = found.get(b'latn', found.get(b'DFLT'))
    if script is None or not read(script, 'H')[0]:
        return read, lookups, []
    langsys = script + read(script, 'H')[0]
    selected = set()
    for feature in read(langsys + 6, 'H' * read(langsys + 4, 'H')[0]):
        tag, at = read(features + 2 + 6 * feature, '4sH')
        if tag == b'kern':
            start = features + at
            selected.update(read(start + 4, 'H' * read(start + 2, 'H')[0]))
    return read, lookups, sorted(selected)


def coverage(read, at):
    kind, count = read(at, 'HH')
    if kind == 1:
        return {glyph: i for i, glyph in enumerate(read(at + 4, 'H' * count))}
    if kind == 2:
        result = {}
        for i in range(count):
            first, last, start = read(at + 4 + 6 * i, 'HHH')
            result.update((glyph, start + glyph - first) for glyph in range(first, last + 1))
        return result
    raise ValueError('unsupported coverage format')


def class_def(read, at):
    kind = read(at, 'H')[0]
    if kind == 1:
        first, count = read(at + 2, 'HH')
        return dict(zip(range(first, first + count), read(at + 6, 'H' * count)))
    if kind == 2:
        result = {}
        for i in range(read(at + 2, 'H')[0]):
            first, last, value = read(at + 4 + 6 * i, 'HHH')
            result.update(dict.fromkeys(range(first, last + 1), value))
        return result
    raise ValueError('unsupported class definition format')


def gpos_kerning(raw, glyphs, first_wins=True):
    """(first, second) glyph index -> summed XAdvance in design units, for glyphs in `glyphs`.

    As a shaper applies them, lookups add and within one lookup the first
    applying subtable wins (a format 1 pair set must name the second glyph;
    format 2 applies once the first glyph is covered). `first_wins=False` adds
    every subtable instead: the rule today's Lexend tables were built with."""
    read, lookups, selected = default_lookups(raw)
    total = defaultdict(int)
    for index in selected:
        start = lookups + read(lookups + 2 + 2 * index, 'H')[0]
        kind, _flags, count = read(start, 'HHH')
        done = set()  # pairs an earlier subtable of this lookup already placed
        for relative in read(start + 6, 'H' * count):
            at = start + relative
            if kind == 9:
                _, kind_here, extension = read(at, 'HHI')
                at += extension
            else:
                kind_here = kind
            if kind_here != 2:
                raise ValueError(f'kern lookup type {kind_here} is not pair positioning')
            fmt, cover, first_format, second_format = read(at, 'HHHH')
            if second_format or first_format & ~0xF4 or not first_format & 4 or first_format & 3:
                raise ValueError('only first-glyph XAdvance kerning is supported')
            size = 2 * bin(first_format).count('1')
            covered = {g: i for g, i in coverage(read, at + cover).items() if g in glyphs}
            if fmt == 1:
                for first, i in covered.items():
                    pairs = at + read(at + 10 + 2 * i, 'H')[0]
                    for j in range(read(pairs, 'H')[0]):
                        record = pairs + 2 + j * (2 + size)
                        second = read(record, 'H')[0]
                        if second in glyphs and (first, second) not in done:
                            if first_wins:
                                done.add((first, second))
                            total[(first, second)] += read(record + 2, 'h')[0]
            elif fmt == 2:
                first_classes, second_classes = class_def(read, at + read(at + 8, 'H')[0]), class_def(read, at + read(at + 10, 'H')[0])
                class1_count, class2_count = read(at + 12, 'HH')
                for first in covered:
                    row = at + 16 + first_classes.get(first, 0) * class2_count * size
                    for second in glyphs:
                        klass = second_classes.get(second, 0)
                        if (first, second) not in done and klass < class2_count:
                            if first_wins:
                                done.add((first, second))
                            total[(first, second)] += read(row + klass * size, 'h')[0]
            else:
                raise ValueError('unsupported pair positioning format')
    return {pair: value for pair, value in total.items() if value}


def sixteenths(units, upem, rasterizer):
    """Design units to sixteenths of a profile pixel, ties to even, clamped to i8."""
    value = round(Fraction(units * 16 * rasterizer['point_size'] * rasterizer['dpi'], 72 * upem))
    return max(-128, min(127, value))


def overlay(face, path, freetype, rasterizer, codepoints, first_wins):
    """`face` with every codepoint the TTF covers replaced by the TTF's own glyph."""
    raw = Path(path).read_bytes()
    upem = struct.unpack_from('>H', raw, table_offset(raw, b'head') + 18)[0]
    rendered = freetype.rasterize(path, 30, codepoints)
    own = {i: found for i, found in enumerate(rendered) if found is not None}
    glyphs = list(face.glyphs)
    for i, ((w, h, left, top), pixels, linear, _) in own.items():
        if not (-128 <= left < 128 and -128 <= top < 128):
            raise ValueError(f'U+{codepoints[i]:04X}: bearing outside i8')
        glyphs[i] = Glyph(w, h, (linear * 16 + 0x8000) >> 16, left, top, pixels)
    by_index = defaultdict(list)
    for i, found in own.items():
        by_index[found[3]].append(i)
    kerning = {pair: value for pair, value in face.kerning.items() if pair[0] not in own and pair[1] not in own}
    # The layout engine kerns across a space when it measures a line but places
    # the words on either side apart, so a pair with U+0020 would push justified
    # lines past the margin. Shapers apply such pairs; the reader never does.
    space = codepoints.index(0x20)
    for (first, second), units in gpos_kerning(raw, set(by_index), first_wins).items():
        value = sixteenths(units, upem, rasterizer)
        if value:
            for left in by_index[first]:
                for right in by_index[second]:
                    if space not in (left, right):
                        kerning[(left, right)] = value
    native = {}
    for px, shapes in face.native.items():
        shapes = list(shapes)
        for i, found in enumerate(freetype.rasterize(path, px, codepoints[:LEGACY])):
            if found is not None:
                (w, h, left, top), pixels = found[:2]
                shapes[i] = Shape(w, h, left, top, unpack(w, h, tight_ink(w, h, pixels, allow_padding=True), 0, 1))
        native[px] = shapes
    return Face(glyphs, kerning, native), sorted(own)


def table_offset(raw, tag):
    for i in range(struct.unpack_from('>H', raw, 4)[0]):
        if raw[12 + 16 * i:16 + 16 * i] == tag:
            return struct.unpack_from('>I', raw, 12 + 16 * i + 8)[0]
    raise ValueError('missing table ' + tag.decode())


# ---- Writing the same tables ------------------------------------------------------------------

def partition(pairs, glyphs):
    """Exact kerning classes: right classes share a column, left classes a row
    over right classes. Class 0 kerns nothing; others count from 1 in glyph order."""
    columns = defaultdict(list)
    for (left, right), value in sorted(pairs.items()):
        columns[right].append((left, value))
    right_class, signatures = {}, {}
    for glyph in glyphs:
        if columns.get(glyph):
            right_class[glyph] = signatures.setdefault(tuple(columns[glyph]), len(signatures) + 1)
    rows = defaultdict(dict)
    for (left, right), value in pairs.items():
        rows[left][right_class[right]] = value
    left_class, row_signatures = {}, {}
    for glyph in glyphs:
        if rows.get(glyph):
            left_class[glyph] = row_signatures.setdefault(tuple(sorted(rows[glyph].items())), len(row_signatures) + 1)
    return left_class, right_class, list(row_signatures)


def bounded(values, low, high, what):
    if any(not low <= v <= high for v in values):
        raise ValueError(what + ' exceeds its table field')
    return values


class Module:
    """data.rs, with large byte tables as sibling .bin files and equal tables aliased."""

    def __init__(self, directory):
        self.directory, self.lines, self.files, self.seen = directory, [], {}, {}

    def array(self, name, kind, values, helper=None):
        key = (kind, tuple(values))
        if key in self.seen:
            self.lines.append(f'pub(super) use self::{self.seen[key]} as {name};')
            return
        self.seen[key] = name
        if kind == 'u8' and len(values) > 64:
            self.files[name + '.bin'] = bytes(values)
            path = f'/fonts/{self.directory}/{name}.bin'
            self.lines.append(f'pub(super) static {name}: [u8; {len(values)}] = '
                              f'*include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "{path}"));')
            return
        items = [f'{helper}({",".join(map(str, v))})' if helper else str(v) for v in values]
        self.lines.append(f'pub(super) static {name}: [{kind}; {len(values)}] = [')
        self.lines += ['    ' + ', '.join(items[at:at + 12]) + ',' for at in range(0, len(items), 12)]
        self.lines.append('];')


def ink_rows(shape, depth):
    width, height = shape.width, shape.height
    stride = (width * depth + 7) // 8
    return [
        tuple(bool(shape.pixels[y * stride + (x * depth) // 8] & (0x80 >> ((x * depth) % 8)))
              for x in range(width))
        for y in range(height)
    ]


def packed_rows(rows):
    width = len(rows[0]) if rows else 0
    out = bytearray((width * len(rows) + 7) // 8)
    for y, row in enumerate(rows):
        for x, ink in enumerate(row):
            if ink:
                bit = y * width + x
                out[bit // 8] |= 0x80 >> (bit % 8)
    return bytes(out)


def trimmed_rows(shape, depth, encoded):
    if not encoded or encoded[0] == 0xff:
        return []
    trim = encoded[0]
    left, top = trim & 3, (trim >> 4) & 7
    right, bottom = shape.width - ((trim >> 2) & 3), shape.height - (trim >> 7)
    return [r[left:right] for r in ink_rows(shape, depth)[top:bottom]]


def band_pixels(rows, base, slot):
    """Reuse a complete run of rows only when all the ink matches the base."""
    if not rows or not base:
        return None
    # The decoder reads a band reference only when the slot's high byte is 0..=7.
    assert slot < 2048, f'band base slot {slot} does not fit the reference'
    height, width = len(base), len(base[0])
    for x in range(len(rows[0]) - width + 1):
        padded = [(False,) * x + r + (False,) * (len(rows[0]) - width - x) for r in base]
        for y in range(len(rows) - height + 1):
            if rows[y:y + height] == padded:
                return struct.pack('>HBB', slot, x, y) + packed_rows(rows[:y] + rows[y + height:])
    return None


def encode_shapes(indices, codepoints, shapes, depth):
    """Use the default atlas's tight ink. The blank marker escapes to a
    base-band reference or to another blank marker for an empty bitmap."""
    def tight(g):
        return tight_ink(g.width, g.height, g.pixels, depth=depth, allow_padding=True)

    slots = {codepoints[i]: slot for slot, i in enumerate(indices)}
    encodings = [tight(shapes[i]) for i in indices]
    rows = [trimmed_rows(shapes[i], depth, encoded) for i, encoded in zip(indices, encodings)]
    bitmap, offsets, seen = bytearray(), [], {}
    for slot, i in enumerate(indices):
        encoded = encodings[slot]
        decomp = unicodedata.normalize('NFD', chr(codepoints[i]))
        base = slots.get(ord(decomp[0])) if len(decomp) > 1 else None
        if encoded == b'\xff':
            encoded = b'\xff\xff'
        elif base is not None:
            band = band_pixels(rows[slot], rows[base], base)
            if band is not None and len(band) + 2 < len(encoded):
                encoded = b'\xff' + band[:4] + encoded[:1] + band[4:]
        offset = seen.get(encoded)
        if offset is None:
            offset = len(bitmap)
            seen[encoded] = offset
            bitmap += encoded
        bounded([offset], 0, 0xffff, 'curated bitmap offset')
        offsets.append(offset)
    return offsets, bitmap


def encode(atlas, owned, directory, header):
    """Write only the owned glyphs and one exact class matrix per style."""
    data = Module(directory)
    data.lines += header + [
        'const fn g(width: u8, height: u8, advance16: u16, left: i8, top: i8, offset: u16) -> AtlasGlyph {',
        '    AtlasGlyph { width, height, advance16, left, top, offset }', '}',
        'const fn c(left: u8, right: u8) -> AtlasKernClasses { AtlasKernClasses { left, right } }',
    ]
    faces = []
    cps = atlas.codepoints
    for style, face in zip(STYLES, atlas.faces):
        indices = owned.get(style, ())
        masks = [0] * ((len(cps) + 31) // 32)
        for index in indices:
            masks[index // 32] |= 1 << (index % 32)
        ranks = [0]
        for mask in masks[:-1]:
            ranks.append(ranks[-1] + mask.bit_count())
        data.array(style + 'Masks', 'u32', masks)
        data.array(style + 'Ranks', 'u16', ranks)
        offsets, bitmap = encode_shapes(indices, cps, face.glyphs, 2)
        records = [(g.width, g.height, g.advance16, g.left, g.top, offset)
                   for g, offset in zip((face.glyphs[i] for i in indices), offsets)]
        data.array(style + 'Glyphs', 'AtlasGlyph', records, 'g')
        data.array(style + 'Bitmap', 'u8', bitmap)

        mine = set(indices)
        pairs = {p: v for p, v in face.kerning.items() if p[0] in mine and p[1] in mine}
        left, right, rows = partition(pairs, indices)
        bounded([len(rows), max(right.values(), default=0)], 0, 255, f'{style} kerning classes')
        data.array(style + 'Classes', 'AtlasKernClasses', [(left.get(i, 0), right.get(i, 0)) for i in indices], 'c')
        starts = [0, 0]
        for row in rows:
            starts.append(starts[-1] + len(row))
        data.array(style + 'Rows', 'u16', bounded(starts, 0, 0xffff, 'kerning row offsets'))
        data.array(style + 'Cols', 'u8', [col for row in rows for col, _ in row])
        data.array(style + 'Values', 'i8', [v for row in rows for _, v in row])
        fields = ('masks', 'ranks', 'glyphs', 'bitmap', 'classes', 'rows', 'cols', 'values')
        faces.append('        Face { ' + ', '.join(f'{f}: &{style}{f.title()}' for f in fields) + ' },')

    files = dict(data.files)
    files['data.rs'] = ('\n'.join(data.lines) + '\n').encode()
    files.update(encode_native(atlas, owned, directory, header))
    return files, faces


def font_rs(directory, header, faces, digest):
    """The generated tables and their runtime descriptor."""
    include = lambda name: f'include!(concat!(env!("CARGO_MANIFEST_DIR"), "/fonts/{directory}/{name}"));'
    return ('\n'.join(header + [
        'use super::{Face, Typeface};',
        'mod data { use crate::{AtlasGlyph, AtlasKernClasses}; ' + include('data.rs') + ' }',
        'mod native { ' + include('native.rs') + ' }',
        'use data::*;',
        'pub(super) static FONT: Typeface = Typeface {',
        f'    id: "{directory}", layout_digest: {list(bytes.fromhex(digest))},',
        '    faces: [', *faces, '    ],',
        '    native: &native::NATIVE,',
        '};']) + '\n').encode()


def catalog_rs(ids):
    """Each generated font's module, and CURATED in id order."""
    bounded([len(ids)], 0, 255, 'catalog size')
    module = lambda id: id.replace('-', '_')
    return ('\n'.join(['// Generated by tools/import-reader-font.py; do not edit.'] + [
        f'mod {module(id)} {{ include!(concat!(env!("CARGO_MANIFEST_DIR"), "/fonts/{id}/font.rs")); }}' for id in ids] + [
        f'static CURATED: [&Typeface; {len(ids)}] = [' + ', '.join(f'&{module(id)}::FONT' for id in ids) + '];']) + '\n').encode()


def encode_native(atlas, owned, directory, header):
    data = Module(directory)
    data.lines += header + [
        'use super::super::{NativeFace, NativeGlyph, NativeSize};',
        'const fn g(width: u8, height: u8, left: i8, top: i8, offset: u16) -> NativeGlyph {',
        '    NativeGlyph { width, height, left, top, offset }', '}',
    ]
    sizes = sorted(atlas.faces[0].native)
    entries = []
    for px in sizes:
        entries.append(f'    NativeSize {{ px: {px}, faces: [')
        for style, face in zip(STYLES, atlas.faces):
            prefix = style + str(px)
            indices = [i for i in owned.get(style, ()) if i < LEGACY]
            shapes = face.native[px]
            offsets, bitmap = encode_shapes(indices, atlas.codepoints, shapes, 1)
            records = [(g.width, g.height, g.left, g.top, offset)
                       for g, offset in zip((shapes[i] for i in indices), offsets)]
            data.array(prefix + 'Bitmap', 'u8', bitmap)
            data.array(prefix + 'Glyphs', 'NativeGlyph', records, 'g')
            entries.append(f'        NativeFace {{ glyphs: &{prefix}Glyphs, bitmap: &{prefix}Bitmap }},')
        entries.append('    ] },')
    data.lines += [f'pub(super) static NATIVE: [NativeSize; {len(sizes)}] = [', *entries, '];']
    return {**data.files, 'native.rs': ('\n'.join(data.lines) + '\n').encode()}


def identity(files):
    """SHA-256 of every generated table file; its first 32 bits are the layout cache identity."""
    digest = hashlib.sha256(bytes.fromhex(fallback()['identity_sha256']))
    for name in sorted(files):
        digest.update(f'{name}\0{len(files[name])}\0'.encode() + files[name])
    return digest.hexdigest()


# ---- Profiles ---------------------------------------------------------------------------------

def load_profile(path):
    profile = json.loads(Path(path).read_text())
    if not re.fullmatch(r'[a-z][a-z0-9-]*', profile['id']) or set(profile['faces']) != set(STYLES):
        raise ValueError('a profile needs a lowercase id and all four faces')
    return profile


def sources(profile, font_dir):
    """Each style's TTF in font_dir, refused unless its bytes match the pin."""
    paths = {}
    for style in STYLES:
        entry = profile['faces'][style]
        path = Path(font_dir) / entry['file']
        if sha256(path.read_bytes()) != entry['sha256']:
            raise ValueError(f'pinned source mismatch: {entry["file"]}')
        paths[style] = path
    return paths


def import_font(paths, base=None, first_wins=True):
    """(atlas, per-style codepoint indices the font supplies)."""
    base = base or today()
    rasterizer = json.loads((FONTS / 'sources.json').read_text())['rasterizer']
    freetype = tool('make-native-reader-sizes.py').FreeType(rasterizer)
    faces, owned = [], {}
    for style, face in zip(STYLES, base.faces):
        if style in paths:
            face, owned[style] = overlay(face, paths[style], freetype, rasterizer, base.codepoints, first_wins)
        faces.append(face)
    return Atlas(base.extra, base.added, faces), owned


def fallback():
    """The hashes of today's tables that a generated font's missing glyphs come from."""
    return dict(atlas='rust/reader-atlas/src/data.rs',
                identity_sha256=json.loads((CRATE / 'provenance.json').read_text())['identity_sha256'],
                native_rs_sha256=sha256((CRATE / 'src/native.rs').read_bytes()))


def write(profile, paths, atlas, owned):
    directory = GENERATED / profile['id']
    header = [f'// Generated by tools/import-reader-font.py from assets/fonts/profiles/{profile["id"]}.json; do not edit.',
              f'// {profile["name"]}: font data OFL-1.1, see assets/fonts/profiles/{profile["id"]}.json.']
    files, faces = encode(atlas, owned, profile['id'], header)
    digest = identity(files)
    files['font.rs'] = font_rs(profile['id'], header, faces, digest)
    directory.mkdir(parents=True, exist_ok=True)
    for stale in directory.iterdir():
        if stale.name not in files and stale.name != 'provenance.json':
            stale.unlink()
    for name, content in files.items():
        (directory / name).write_bytes(content)
    count = len(atlas.codepoints)
    record = dict(
        generator='tools/import-reader-font.py', profile=f'assets/fonts/profiles/{profile["id"]}.json',
        profile_sha256=sha256((PROFILES / f'{profile["id"]}.json').read_bytes()),
        sources={style: dict(file=profile['faces'][style]['file'], sha256=sha256(paths[style].read_bytes()))
                 for style in STYLES},
        fallback=fallback(),
        coverage={style: dict(codepoints=count, from_font=len(owned[style]), from_fallback=count - len(owned[style]),
                              latin_core_from_fallback=[f'U+{atlas.codepoints[i]:04X}' for i in range(LEGACY) if i not in set(owned[style])])
                  for style in STYLES},
        font_sha256=digest, identity=f'0x{digest[:8]}',
        outputs={name: dict(bytes=len(content), sha256=sha256(content)) for name, content in sorted(files.items())})
    (directory / 'provenance.json').write_text(json.dumps(record, indent=2) + '\n')
    (GENERATED / 'catalog.rs').write_bytes(catalog_rs(fonts()))
    return record


def fonts():
    return sorted(path.name for path in GENERATED.iterdir() if path.is_dir())


def check():
    """Every generated font matches its provenance, profile and today's fallback
    tables, and the catalog lists exactly the generated fonts."""
    for id in fonts():
        directory = GENERATED / id
        record = json.loads((directory / 'provenance.json').read_text())
        if sha256((ROOT / record['profile']).read_bytes()) != record['profile_sha256']:
            raise ValueError(f'{id}: profile differs from provenance')
        if record['fallback'] != fallback():
            raise ValueError(f'{id}: today\'s atlas changed since the import; import the font again')
        present = {path.name for path in directory.iterdir()} - {'provenance.json'}
        if present != set(record['outputs']):
            raise ValueError(f'{id}: generated files differ from provenance')
        files = {name: (directory / name).read_bytes() for name in present}
        for name, entry in record['outputs'].items():
            if sha256(files[name]) != entry['sha256']:
                raise ValueError(f'{id}/{name} differs from provenance')
        if identity({name: data for name, data in files.items() if name != 'font.rs'}) != record['font_sha256']:
            raise ValueError(f'{id}: font identity differs from its tables')
    if (GENERATED / 'catalog.rs').read_bytes() != catalog_rs(fonts()):
        raise ValueError('rust/reader-atlas/fonts/catalog.rs does not list exactly the generated fonts')
    return fonts()


# ---- Reproducing today's atlas ----------------------------------------------------------------

def compare(expected, actual):
    """Per style: differing glyph records, bitmaps, kerning pairs and native shapes."""
    rows = []
    for style, want, got in zip(STYLES, expected.faces, actual.faces):
        metrics = sum(replace(a, pixels=b'') != replace(b, pixels=b'') for a, b in zip(want.glyphs, got.glyphs))
        bitmaps = sum(ink_rows(a, 2) != ink_rows(b, 2) for a, b in zip(want.glyphs, got.glyphs))
        kerning = sum(want.kerning.get(p, 0) != got.kerning.get(p, 0) for p in set(want.kerning) | set(got.kerning))
        native = sum(a != b for px in want.native for a, b in zip(want.native[px], got.native[px]))
        rows.append((style, metrics, bitmaps, kerning, native))
    return rows


def today_sources(font_dir):
    """Today's pinned Lexend face files found in font_dir, matched by SHA-256."""
    sources_json = json.loads((FONTS / 'sources.json').read_text())
    by_hash = {entry['sha256']: entry['id'] for entry in sources_json['sources']}
    found = {by_hash.get(sha256(path.read_bytes())): path for path in sorted(Path(font_dir).glob('*.ttf'))}
    faces = sources_json['fallback_order'][0]['faces']
    return {style: found[faces[style]] for style in STYLES if faces[style] in found}


def reproduce(paths, base):
    """Rebuild today's atlas through the importer and its generated files;
    returns (per-style differences, owned). Today's Lexend kerning adds every
    PairPos subtable of a lookup, so the rebuild uses that rule, not the
    shaper's first-subtable-wins rule a new import uses."""
    atlas, owned = import_font(paths, base, first_wins=False)
    return compare(base, atlas), owned


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--profile', type=Path, help='with --font-source-dir: the profile to import')
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument('--font-source-dir', type=Path)
    mode.add_argument('--check', action='store_true')
    mode.add_argument('--reproduce', type=Path, metavar='DIR')
    args = parser.parse_args()
    if args.check:
        print('PASS: curated reader fonts', ', '.join(check()) or 'none')
    elif args.reproduce:
        paths, base = today_sources(args.reproduce), today()
        rows, owned = reproduce(paths, base)
        shaper = [row[3] for row in compare(base, import_font(paths, base)[0])]
        print('Style       Source       From TTF  Metrics  Bitmaps  Kerning  Native  Kerning if first subtable wins')
        for (style, *counts), kerning in zip(rows, shaper):
            source = 'pinned TTF' if style in paths else 'tables only'
            print(f'{style:<11} {source:<12} {len(owned.get(style, ())):>8}  {counts[0]:>7}  {counts[1]:>7}  {counts[2]:>7}  {counts[3]:>6}  {kerning:>30}')
        if any(sum(counts) for _, *counts in rows):
            raise SystemExit('FAIL: the importer does not rebuild today\'s atlas')
        print('PASS: today\'s atlas rebuilt through the importer with no differences')
    else:
        if args.profile is None:
            parser.error('--font-source-dir needs --profile')
        profile = load_profile(args.profile)
        paths = sources(profile, args.font_source_dir)
        atlas, owned = import_font(paths)
        record = write(profile, paths, atlas, owned)
        print(f'PASS: {profile["name"]} {record["identity"]};',
              ', '.join(f'{s} {c["from_font"]} from font' for s, c in record['coverage'].items()))


if __name__ == '__main__':
    main()
