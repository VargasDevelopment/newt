#!/usr/bin/env python3
"""Model 2 counts from the firmware's real EPUB parser and layout engine."""
import json
from pathlib import Path
import re
import tempfile
import zipfile
import io

from preview_reader_saved_place_test import (
    BACK, CONFIRM, DOWN, LIBRARY, NOTICE, POWER, RESUME, RIGHT, STATE, TO_CONTENTS,
    boot, cold_boot, fnv, link, notice, saved_place, shown,
)
from preview_reader_position_binding_test import envelope
from preview_reader_reflow_test import SIZE_30_TO_22
from preview_reader_wake_support import ROOT, durable_slot, preview_binary, preview_driver, rust_preview, u32
from gate_tier import negative_controls
from page_turn_fixtures import _build_epub, _chapter_xhtml, _write_deterministic_zip

GOLDEN = ROOT / 'tests/fixtures/reading-position-counts.json'
ENGINE = 'core/src/chapter_layout/engine.rs'
TRACE = r'''
extern crate std;
fn position_witness(row: std::fmt::Arguments<'_>) {
    use std::io::Write;
    let path = std::path::PathBuf::from(std::env::var_os("NEWT_PREVIEW_DIR").unwrap());
    writeln!(std::fs::OpenOptions::new().create(true).append(true)
        .open(path.join("position-counts.txt")).unwrap(), "{row}").unwrap();
}
'''
ENTITY_NAMES = ('aelig agrave auml bull ccedil cent copy dagger Dagger deg divide eacute egrave '
    'euro frac12 frac14 ldquo lsquo mdash middot minus nbsp ndash ntilde oelig ouml para permil '
    'plusmn pound hellip laquo prime Prime raquo rdquo reg rsquo sect shy sup2 sup3 szlig times '
    'trade uuml yen').split()
HEAD_STYLE = '<link rel="stylesheet" href="layout.css"/>'
XMLNS = 'xmlns:xlink="http://www.w3.org/1999/xlink"'


def mark(name):
    return f'<span id="{name}"/>'


def marked(name, content):
    return mark(name + '-before') + content + mark(name + '-after')


def chapter(body, head='', attrs=''):
    return f'<html {XMLNS}><head>{head}</head>outside<body {attrs}>{body}</body>outside</html>'.encode()


def synthetic():
    whitespace = ''.join(marked(name, content) for name, content in (
        ('space', '<p>  A\t\r\n <b> </b>  B   </p>'),
        ('br-alone', '<p><br/></p>'),
        ('br-around', '<p>A <br/> B</p>'),
        ('hidden-br', '<p>A<span style="display:none">ignored<br/></span>B</p>'),
        ('whitespace-entity', '<p>A&#10; B&nbsp;C&#x2003;D</p>'),
        ('scalars', '<p>é e\u0301 &#x1f44b; 中文 אבג 👩\u200d🔧 soft&shy;hyphen</p>'),
        ('entities', '<p>' + ' '.join(f'&{e};' for e in ENTITY_NAMES) + '</p>'),
        ('entity-recovery', '<p>&unknown; &in-complete; &unclosed</p>'),
        ('cdata', '<p><![CDATA[one  two]]><!-- ignored --><?newt test?>three</p>'),
        ('block', '<p>one <div style="display:none">hidden</div> two</p>'),
        ('suppressed', '<p>A<style>ignore</style><script>ignore</script><title>ignore</title>'
                       '<head>ignore</head><svg><title>ignore</title></svg>B</p>'),
        ('sheet', '<p class="quiet">Counts</p>'),
    ))
    pictures = ''.join(marked(name, content) for name, content in (
        ('no-alt', '<img src="lost"/>'), ('empty-alt', '<img src="lost" alt=""/>'),
        ('blank-alt', '<img src="lost" alt=" &#10;"/>'),
        ('long-alt', '<img src="lost" alt="' + 'x' * 170 + '"/>'),
        ('entity-alt', '<img src="lost" alt="&amp;"/>'),
        ('empty-src', '<img src=""/>'), ('no-source', '<img/>'),
        ('hidden', '<img src="lost" style="display:none"/>'),
        ('svg', '<svg><image xlink:href="lost" alt=""/></svg>'),
    ))
    def depth(value):
        return '<span>' * (value - 1) + '<span style="display:none">hidden</span>' + '</span>' * (value - 1)

    depth_edges = ''.join(marked(f'depth-{n}', f'<p>A</p>{depth(n)}<p>B</p>') for n in range(14, 18))
    # Full 3,071-byte buffer before the br; the pending space would be
    # emitted after the br in an ordinary buffer.
    long_line = marked('full-text', '<p>' + 'abcdefghij ' * 279 + 'ab <br/>C</p>')
    entries = (
        ('text', chapter(whitespace, HEAD_STYLE, 'style="display:none"')),
        ('pictures', chapter(pictures)),
        ('empty', chapter('')),
        ('E1-full-buffer', chapter(long_line)),
        ('E2-un-styled', chapter(depth_edges)),
        ('E2-stylesheet', chapter(depth_edges, HEAD_STYLE)),
    )
    package = _build_epub('position-counts', 'Position Counts',
        [(label + '.xhtml', label, xml) for label, xml in entries],
        [('layout.css', 'text/css', b'.quiet { display: none } .unused { font-weight: bold }')])
    with zipfile.ZipFile(io.BytesIO(package)) as epub:
        replacements = []
        for item in epub.infolist():
            data = epub.read(item)
            if item.filename.endswith('.opf'):
                data = data.replace(b'<itemref idref="c01"/>', b'<itemref idref="c01" linear="no"/>')
            replacements.append((item.filename, data, item.compress_type != zipfile.ZIP_STORED))
    return _write_deterministic_zip(replacements), [label for label, _ in entries]


def instrument(binary_edits=()):
    edits = (
        (ENGINE, 'pub struct Engine<', TRACE + '\npub struct Engine<'),
        (ENGINE, '        Ok(Self { state: EngineState::new',
         '        position_witness(format_args!("begin {}", params.base_size));\n'
         '        Ok(Self { state: EngineState::new'),
        (ENGINE, '        if let Some(id) = id {\n            backend.anchor(',
         '        if let Some(id) = id {\n'
         '            position_witness(format_args!("anchor {} {}", self::std::string::String::from_utf8_lossy(id),\n'
         '                self.chars + count(&self.storage.text[..self.len])));\n            backend.anchor('),
        (ENGINE, '        !self.failed\n    }\n    fn line_height',
         '        if !self.failed { position_witness(format_args!("end {}", self.chars)); }\n'
         '        !self.failed\n    }\n    fn line_height'),
    )
    return rust_preview.control([], dependencies=[*edits, *binary_edits])


def trace(path, size):
    for line in path.read_text().splitlines():
        if line.startswith('begin '):
            current = int(line.split()[1])
            anchors = {}
        elif line.startswith('anchor '):
            name, index = line.removeprefix('anchor ').rsplit(' ', 1)
            anchors[name] = int(index)
        elif line.startswith('end ') and current == size:
            return {'length': int(line.split()[1]), 'markers': anchors}
    raise AssertionError(f'no completed {size}px chapter in {path}')


def counts(binary, data, labels):
    with tempfile.TemporaryDirectory(prefix='newt-counting-contract-') as scratch:
        world = Path(scratch)
        preview_driver.world(binary, world, preview_driver.parse(['--library-fixture', 'empty']))
        book = world / 'card/Newt/Books/Position Counts.epub'
        book.parent.mkdir(parents=True, exist_ok=True)
        book.write_bytes(data)
        cold_boot(world)
        rust_preview.run(binary, world, (*LIBRARY, POWER))
        record, = (world / STATE).glob('nb*.nrs')
        result = {}
        for size in (30, 22):
            if size == 22:
                cold_boot(world)
                rust_preview.run(binary, world, (*LIBRARY, *SIZE_30_TO_22, BACK))
            for spine, label in enumerate(labels):
                envelope(record, 0, 2)
                saved_place(record, spine, 0)
                (world / RESUME).unlink(missing_ok=True)
                (world / 'position-counts.txt').unlink(missing_ok=True)
                # A new parse at both settings, including when the other
                # layout has produced a complete Pages file.
                for cache in (world / 'card/Newt/Cache/Pages').glob('*.fibp'):
                    cache.unlink()
                cold_boot(world)
                rust_preview.run(binary, world, LIBRARY)
                observed = trace(world / 'position-counts.txt', size)
                if size == 30:
                    result[label] = observed
                else:
                    assert observed == result[label], (label, result[label], observed)
        return result


def spine_labels(data):
    with zipfile.ZipFile(io.BytesIO(data)) as epub:
        opf, = [name for name in epub.namelist() if name.endswith('.opf')]
        return [str(i) for i, _ in enumerate(re.findall(rb'<itemref\s', epub.read(opf)))]


def collect(binary):
    fixture, labels = synthetic()
    result = {'synthetic': counts(binary, fixture, labels)}
    for label, path in (
        ('lantern', ROOT / 'tests/fixtures/the-small-lantern.epub'),
        ('sample', ROOT / 'rust/firmware/sample.epub'),
    ):
        data = path.read_bytes()
        result[label] = counts(binary, data, spine_labels(data))
    return result


COLLIDE_A = 'ica4fef2f4f5e837e'
COLLIDE_B = 'iebf558cad0143146'


def rewrite_opf(package, transform):
    with zipfile.ZipFile(io.BytesIO(package)) as epub:
        entries = []
        for item in epub.infolist():
            data = epub.read(item)
            if item.filename.endswith('.opf'):
                data = transform(data)
            entries.append((item.filename, data, item.compress_type != zipfile.ZIP_STORED))
    return _write_deterministic_zip(entries)


def chapter_mapping_books():
    assert COLLIDE_A != COLLIDE_B and fnv(COLLIDE_A.encode()) == fnv(COLLIDE_B.encode())
    base = _build_epub('chapter-mapping', 'Chapter Mapping', [
        ('c0.xhtml', 'Alpha Chapter', _chapter_xhtml('Alpha Chapter', 0, 14, seed=311)),
        ('c1.xhtml', 'Beta Chapter', _chapter_xhtml('Beta Chapter', 1, 18, seed=312)),
    ])
    return (
        ('missing-idref', rewrite_opf(base, lambda opf: opf
            .replace(b'<item id="c0"', b'<item href="no-id.xhtml"/><item id="c0"')
            .replace(b'<itemref idref="c0"/>', b'<itemref/><itemref idref="c0"/><itemref/>'))),
        ('unresolved-ref', rewrite_opf(base, lambda opf: opf
            .replace(b'<itemref idref="c0"/>',
                     b'<itemref idref="missing-first"/><itemref idref="c0"/><itemref idref="missing-mid"/>'))),
        ('colliding-hash', rewrite_opf(base, lambda opf: opf
            .replace(b'id="c0"', f'id="{COLLIDE_A}"'.encode())
            .replace(b'id="c1"', f'id="{COLLIDE_B}"'.encode())
            .replace(b'idref="c0"', f'idref="{COLLIDE_A}"'.encode())
            .replace(b'idref="c1"', f'idref="{COLLIDE_B}"'.encode()))),
    )


def verify_chapter_mapping_book(binary, name, data):
    with tempfile.TemporaryDirectory(prefix=f'newt-chapter-map-{name}-') as scratch:
        world = Path(scratch)
        preview_driver.world(binary, world, preview_driver.parse(['--library-fixture', 'empty']))
        book = world / 'card/Newt/Books/Chapter Mapping.epub'
        book.parent.mkdir(parents=True, exist_ok=True)
        book.write_bytes(data)

        # Open lands on chapter 0 (Alpha Chapter), not a missing/unresolved prefix.
        cold_boot(world)
        diag0, frame0 = boot(binary, world, LIBRARY)
        assert shown(diag0) == ('1', '0', '0'), (name, diag0)

        # Contents jump to Beta Chapter lands on chapter 1 with distinct rendered text.
        cold_boot(world)
        (world / RESUME).unlink(missing_ok=True)
        diag1, frame1 = boot(binary, world, (*LIBRARY, *TO_CONTENTS, DOWN, CONFIRM))
        assert shown(diag1) == ('1', '1', '0'), (name, diag1)
        assert frame1 != frame0, f'{name}: chapter 1 rendered the same page as chapter 0'

        # Advance inside chapter 1, sleep to save a model-2 record, then cold-boot restore.
        cold_boot(world)
        (world / RESUME).unlink(missing_ok=True)
        _, log = rust_preview.run(binary, world, (*LIBRARY, *TO_CONTENTS, DOWN, CONFIRM, RIGHT, POWER))
        record, = (world / STATE).glob('nb*.nrs')
        raw, at = durable_slot(record, b'NWTR')
        saved_spine, saved_char = u32(raw, at + 40), u32(raw, at + 44)
        saved_model = u32(raw, at + 72)
        assert saved_spine == 1 and saved_char > 0 and saved_model == 2, (name, saved_spine, saved_char, saved_model, log)
        (world / 'card/Newt/Cache/resume.pic').unlink(missing_ok=True)
        before = record.read_bytes()

        cold_boot(world)
        restored, frame_restored = boot(binary, world)
        assert shown(restored) == ('1', '1', str(saved_char)), (name, restored, saved_char)
        assert notice(frame_restored) not in NOTICE.values(), f'{name}: unexpected fallback notice on restore'
        assert record.read_bytes() == before, f'{name}: cold restore rewrote the saved place'


def verify_colliding_out_of_range_fallback(binary):
    """Saved chapter index 1 from legacy 32-bit hash aliasing falls back safely when now out of range."""
    base = _build_epub('colliding-fallback', 'Colliding Fallback', [
        ('c0.xhtml', 'Alpha Chapter', _chapter_xhtml('Alpha Chapter', 0, 14, seed=313)),
    ])
    # Manifest defines only COLLIDE_A; spine lists unresolved COLLIDE_B before COLLIDE_A.
    # Legacy 32-bit hash matching saw 2 chapters (indices 0 and 1); exact-ID sees 1 chapter.
    book_bytes = rewrite_opf(base, lambda opf: opf
        .replace(b'id="c0"', f'id="{COLLIDE_A}"'.encode())
        .replace(b'<itemref idref="c0"/>',
                 f'<itemref idref="{COLLIDE_B}"/><itemref idref="{COLLIDE_A}"/>'.encode()))
    with tempfile.TemporaryDirectory(prefix='newt-chapter-map-fallback-') as scratch:
        world = Path(scratch)
        preview_driver.world(binary, world, preview_driver.parse(['--library-fixture', 'empty']))
        book = world / 'card/Newt/Books/Colliding Fallback.epub'
        book.parent.mkdir(parents=True, exist_ok=True)
        book.write_bytes(book_bytes)

        # Create a durable SD record and sleep-resume link, then seed a pre-fix saved place at
        # chapter index 1 (valid under legacy 32-bit hash aliasing, now out of range for 1 chapter).
        cold_boot(world)
        rust_preview.run(binary, world, (*LIBRARY, RIGHT, POWER))
        record, = (world / STATE).glob('nb*.nrs')
        checkpoint = saved_place(record, 1, 200)
        link(world / RESUME, checkpoint)
        (world / 'card/Newt/Cache/resume.pic').unlink(missing_ok=True)
        before = record.read_bytes()

        # Cold-boot wake falls back safely to chapter 0 with the normal book-level notice.
        cold_boot(world)
        diag_wake, frame_wake = boot(binary, world)
        assert shown(diag_wake) == ('1', '0', '0'), diag_wake
        assert notice(frame_wake) == NOTICE['book'], notice(frame_wake)
        assert record.read_bytes() == before, 'out-of-range cold wake rewrote the saved place'

        # Opening from Library without sleep-resume also falls back safely with the same notice.
        (world / RESUME).unlink(missing_ok=True)
        cold_boot(world)
        diag_lib, frame_lib = boot(binary, world, LIBRARY)
        assert shown(diag_lib) == ('1', '0', '0'), diag_lib
        assert notice(frame_lib) == NOTICE['book'], notice(frame_lib)
        assert record.read_bytes() == before, 'out-of-range library open rewrote the saved place'


if __name__ == '__main__':
    binary = preview_binary()
    expected = json.loads(GOLDEN.read_text())
    assert collect(instrument()) == expected, 'model 2 counts changed'
    print('PASS: model 2 chapter lengths and marker positions at 30 px and 22 px')
    for name, data in chapter_mapping_books():
        verify_chapter_mapping_book(binary, name, data)
    verify_colliding_out_of_range_fallback(binary)
    print('PASS: chapter mapping open, Contents, cold restore and out-of-range fallback')
    if negative_controls(__file__):
        fixture, labels = synthetic()
        for edit in (
            ('phased-reader/src/reader.rs', '        picture_notes: true,', '        picture_notes: false,'),
            ('core/src/xml_input.rs', '(b"mdash", "—"),', '(b"mdash", ""),'),
        ):
            result = counts(instrument([edit]), fixture, labels)
            assert result != expected['synthetic'], f'control passed: {edit}'
            print(f'PASS: control caught {edit[0]}')
