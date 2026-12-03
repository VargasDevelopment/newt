#!/usr/bin/env python3
"""Model 2 counts from the firmware's real EPUB parser and layout engine."""
import json
from pathlib import Path
import re
import tempfile
import zipfile
import io

from preview_reader_saved_place_test import BACK, LIBRARY, POWER, RESUME, STATE, cold_boot, saved_place
from preview_reader_position_binding_test import envelope
from preview_reader_reflow_test import SIZE_30_TO_22
from preview_reader_wake_support import ROOT, preview_binary, preview_driver, rust_preview
from gate_tier import negative_controls
from page_turn_fixtures import _build_epub, _write_deterministic_zip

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


if __name__ == '__main__':
    preview_binary()
    expected = json.loads(GOLDEN.read_text())
    assert collect(instrument()) == expected, 'model 2 counts changed'
    print('PASS: model 2 chapter lengths and marker positions at 30 px and 22 px')
    if negative_controls(__file__):
        fixture, labels = synthetic()
        for edit in (
            ('phased-reader/src/reader.rs', '        picture_notes: true,', '        picture_notes: false,'),
            ('core/src/xml_input.rs', '(b"mdash", "—"),', '(b"mdash", ""),'),
        ):
            result = counts(instrument([edit]), fixture, labels)
            assert result != expected['synthetic'], f'control passed: {edit}'
            print(f'PASS: control caught {edit[0]}')
