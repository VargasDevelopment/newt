#!/usr/bin/env python3
"""An unfindable saved place opens without changing either progress slot."""
import hashlib
import struct
import tempfile
import zlib
from pathlib import Path

from preview_reader_cancel_test import BACK, CONFIRM, LEFT, POWER, RIGHT, TO_CONTENTS, cold_boot
from preview_reader_power_cut_test import lantern_world
from preview_reader_wake_support import (
    PICTURE, WAIT_MINUTE, diag_fields, durable_slot, preview_binary,
    preview_driver, rust_preview, u32, write_slot,
)
from gate_tier import negative_controls
from page_turn_fixtures import _build_epub, _chapter_xhtml
from preview_reader_reflow_test import SIZE_30_TO_22

LIBRARY = (CONFIRM, CONFIRM)
STATE = Path('card/Newt/State')
RESUME = STATE / 'newt-resume.nrs'
# Portrait notice band, cropped to the existing reader text margins.
NOTICE = {
    'chapter': 'bbc1e3a49c9371d938adb11f5e9d292419a033ef3d3e9a26987159d60d6bb599',
    'book': 'dff09d2651d99657cd02c118e9d5a30a6b1b95023bf4ccac15a2a78a903ed408',
}

NO_FALLBACK = (
    'reader-ui/src/external_owner.rs',
    'self.restore_saved(reader, source, locator, policy, pages)',
    'Status::NotFound',
)
SAVE_ON_OPEN = (
    'reader_book_run.rs',
    'let save = owner.saved_place_fallback.is_none() && (!idle || (requested && ready));',
    'let save = !idle || (requested && ready);',
)
NO_ANCHOR = ((
    'reader_checkpoint.rs',
    'Self::reading_intent(&saved, settings, anchor)',
    'Self::reading_intent(&saved, settings, false)',
), (
    'reader_image_checkpoint.rs',
    'if record.recovery_kind() == Some(Recovery::PendingAnchor) { 8 } else { 0 }',
    '0',
))

EMPTY = b'<html xmlns="http://www.w3.org/1999/xhtml"><body></body></html>'
# Middle and trailing runs exceed the ordinary page-turn skip limit.
CONTENTS = [('Lantern', 1, 2**32 - 1, 1, 'chapter'),
            ('Lantern', 2**32 - 1, 0, 0, 'book'),
            ('Empty chapters', 0, 0, 1, 'chapter'),
            ('Empty chapters', 2, 0, 13, 'chapter'),
            ('Empty chapters', 14, 0, 13, 'chapter')]


def notice(frame):
    header = b'P4\n528 792\n'
    assert frame.startswith(header)
    pixels = frame[len(header):]
    return hashlib.sha256(b''.join(pixels[y * 66 + 2:y * 66 + 64]
                                   for y in range(680, 744))).hexdigest()


def fnv(data):
    result = 2166136261
    for byte in data:
        result = ((result ^ byte) * 16777619) & 0xffffffff
    return result


def link(path, checkpoint, book=None):
    raw, at = durable_slot(path, b'NWBR')
    if book is not None:
        raw[at + 32:at + 40] = book
    struct.pack_into('<I', raw, at + 40, checkpoint)
    struct.pack_into('<I', raw, at + 48, fnv(raw[at + 20:at + 48]))
    write_slot(path, raw, at)


def saved_place(path, spine, character):
    raw, at = durable_slot(path, b'NWTR')
    struct.pack_into('<II', raw, at + 40, spine, character)
    checkpoint = zlib.crc32(raw[at + 20:at + 68])
    struct.pack_into('<I', raw, at + 68, checkpoint)
    write_slot(path, raw, at)
    return checkpoint


def epub_with_empty_chapters(displayable):
    sections = []
    for i in range(24):
        label = f'Chapter {i + 1}'
        sections.append((f'c{i}.xhtml', label,
                         _chapter_xhtml(label, i, 8, seed=292) if i in displayable else EMPTY))
    return _build_epub('empty-chapters', 'Empty Chapters', sections)


def seed(binary, world, title):
    if title == 'Lantern':
        lantern_world(binary, world)
    else:
        preview_driver.world(binary, world, preview_driver.parse(['--library-fixture', 'empty']))
        book = world / 'card/Newt/Books/Empty Chapters.epub'
        book.parent.mkdir(parents=True, exist_ok=True)
        book.write_bytes(epub_with_empty_chapters({1, 13}))
    cold_boot(world)
    rust_preview.run(binary, world, (*LIBRARY, RIGHT, POWER))
    (world / PICTURE).unlink(missing_ok=True)
    record, = (world / STATE).glob('nb*.nrs')
    return record


def boot(binary, world, keys=(), kind='power-on'):
    _, log = rust_preview.run(binary, world, keys, kind)
    return diag_fields(log), (world / 'frame.pbm').read_bytes()


def shown(diag):
    return tuple(diag.get(key) for key in ('reader_open', 'actual_spine', 'actual_character'))


def fallback(diag, frame, spine, kind):
    assert shown(diag) == ('1', str(spine), '0'), diag
    actual = notice(frame)
    assert actual == NOTICE[kind], f'{kind} notice pixels: {actual}'


def exercise(binary, base, scratch, case, route):
    title, spine, character, expected, kind = case
    world = Path(scratch)
    record = seed(base, world, title)
    checkpoint = saved_place(record, spine, character)
    if route == 'cold resume':
        link(world / RESUME, checkpoint)
        keys = ()
    else:
        (world / RESUME).unlink()
        keys = LIBRARY
    before = record.read_bytes()
    cold_boot(world)
    diag, frame = boot(binary, world, keys)
    assert record.read_bytes() == before, 'opening rewrote the kept place'
    fallback(diag, frame, expected, kind)
    cold_boot(world)
    boundary = (LEFT,) if kind == 'book' else ()
    diag, frame = boot(binary, world, (*keys, *boundary, WAIT_MINUTE))
    assert record.read_bytes() == before, 'idling rewrote the kept place'
    fallback(diag, frame, expected, kind)

    # Back publishes Home, and Library can open the same kept place again.
    # Sleep publishes an anchor to the unchanged checkpoint. Wake uses RTC in
    # a fresh firmware process and cold resume then uses that same card link.
    cold_boot(world)
    (world / RESUME).unlink(missing_ok=True)
    boot(binary, world, (*LIBRARY, BACK))
    assert record.read_bytes() == before, 'leaving for Home rewrote the kept place'
    boot(binary, world, (*LIBRARY, POWER))
    assert record.read_bytes() == before, 'sleep rewrote the kept place'
    intent, at = durable_slot(world / RESUME, b'NWBR')
    assert u32(intent, at + 40) == checkpoint and u32(intent, at + 44) & 8, 'sleep lost its kept anchor'
    diag, frame = boot(binary, world, (WAIT_MINUTE,), 'deep-sleep')
    fallback(diag, frame, expected, kind)
    assert record.read_bytes() == before, 'wake rewrote the kept place'
    cold_boot(world)
    assert not (world / 'retained.bin').exists()
    diag, frame = boot(binary, world, (RIGHT, WAIT_MINUTE))
    after, at = durable_slot(record, b'NWTR')
    new_place = struct.unpack_from('<II', after, at + 40)
    assert after != before and new_place != (expected, 0), 'turn did not save a new place'
    assert shown(diag) == ('1', *map(str, new_place)), (diag, new_place)
    assert notice(frame) not in NOTICE.values(), 'notice stayed after a turn'


def run_case(binary, base, case, route):
    with tempfile.TemporaryDirectory(prefix='newt-kept-place-') as scratch:
        exercise(binary, base, scratch, case, route)


def reflow_and_contents(binary):
    with tempfile.TemporaryDirectory(prefix='newt-kept-reflow-') as scratch:
        world = Path(scratch)
        record = seed(binary, world, 'Lantern')
        saved_place(record, 1, 2**32 - 1)
        (world / RESUME).unlink()
        before = record.read_bytes()
        cold_boot(world)
        diag, frame = boot(binary, world, (*LIBRARY, *SIZE_30_TO_22, WAIT_MINUTE))
        fallback(diag, frame, 1, 'chapter')
        assert record.read_bytes() == before, 'reflow rewrote the kept place'
        cold_boot(world)
        diag, frame = boot(binary, world, (*LIBRARY, *TO_CONTENTS, CONFIRM, WAIT_MINUTE))
        assert diag['reader_open'] == '1', diag
        assert notice(frame) not in NOTICE.values(), 'notice stayed after a Contents jump'
        assert record.read_bytes() != before, 'Contents jump did not save its target'


def missing_or_corrupt(binary):
    with tempfile.TemporaryDirectory(prefix='newt-kept-absent-') as scratch:
        world = Path(scratch)
        record = seed(binary, world, 'Lantern')
        (world / RESUME).unlink()
        raw = bytearray(record.read_bytes())
        for at in range(512, len(raw), 512):
            if raw[at + 20:at + 24] == b'NWTR':
                raw[at + 68] ^= 1
                write_slot(record, raw, at)
        cold_boot(world)
        diag, _ = boot(binary, world, LIBRARY)
        assert diag['reader_open'] == '0', diag
        assert record.read_bytes() == raw
        record.unlink()
        cold_boot(world)
        diag, frame = boot(binary, world, LIBRARY)
        assert shown(diag) == ('1', '0', '0'), diag
        assert notice(frame) not in NOTICE.values()


def all_empty(binary):
    with tempfile.TemporaryDirectory(prefix='newt-kept-empty-') as scratch:
        world = Path(scratch)
        old_record = seed(binary, world, 'Empty chapters')
        content = epub_with_empty_chapters(set())
        (world / 'card/Newt/Books/Empty Chapters.epub').write_bytes(content)
        # Plant a valid saved record for the new identity. This book can't
        # produce one itself because it has no displayable chapter.
        digest = hashlib.sha256(content).digest()
        namespace = f'nb{digest.hex()[:13]}'
        record = old_record.with_name(f'{namespace}.nrs')
        raw = bytearray(old_record.read_bytes())
        raw[20:35] = namespace.encode()
        write_slot(record, raw, 0)
        for at in range(512, len(raw), 512):
            if raw[at:at + 4] != b'NRSK':
                continue
            if raw[at + 4:at + 10] == b'digest':
                raw[at + 20:at + 52] = digest
            elif raw[at + 20:at + 24] == b'NWTR':
                raw[at + 32:at + 40] = digest[:8]
                struct.pack_into('<I', raw, at + 68, zlib.crc32(raw[at + 20:at + 68]))
            write_slot(record, raw, at)
        checkpoint = saved_place(record, 5, 0)
        before = record.read_bytes()
        resume = (world / RESUME).read_bytes()
        (world / RESUME).unlink()
        cold_boot(world)
        diag, _ = boot(binary, world, LIBRARY)
        assert diag['reader_open'] == '0', diag
        assert record.read_bytes() == before
        # Bind the committed selection and its sleep link to the empty book.
        selected = world / STATE / 'newt-selected.nrs'
        raw, at = durable_slot(selected, b'NWLS')
        raw[at + 32:at + 64] = digest
        struct.pack_into('<I', raw, at + 160, fnv(raw[at + 20:at + 160]))
        write_slot(selected, raw, at)
        (world / RESUME).write_bytes(resume)
        link(world / RESUME, checkpoint, digest[:8])
        cold_boot(world)
        diag, _ = boot(binary, world)
        assert (diag['reader_open'], diag['progress_ready'], diag['spine']) == ('0', '1', '5'), diag
        assert record.read_bytes() == before


if __name__ == '__main__':
    binary = preview_binary()
    for case in CONTENTS:
        for route in ('Library', 'cold resume'):
            run_case(binary, binary, case, route)
    reflow_and_contents(binary)
    missing_or_corrupt(binary)
    all_empty(binary)
    print('PASS: Library, cold resume and warm wake keep the saved place until navigation')

    if negative_controls(__file__):
        for edits, dependencies, route, failure in (
            ((), (NO_FALLBACK,), 'cold resume', 'reader_open'),
            ((SAVE_ON_OPEN,), (), 'Library', 'rewrote the kept place'),
            (NO_ANCHOR, (), 'Library', 'sleep lost its kept anchor'),
        ):
            control = rust_preview.control(edits, optimize=False, dependencies=dependencies)
            try:
                run_case(control, binary, CONTENTS[0], route)
            except AssertionError as error:
                assert failure in str(error), error
            else:
                raise AssertionError(f'{failure} control passed')
            print(f'PASS: control caught {failure}')
