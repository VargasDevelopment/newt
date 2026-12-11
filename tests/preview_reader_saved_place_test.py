#!/usr/bin/env python3
"""An unfindable saved place opens without changing either progress slot."""
import hashlib
import struct
import tempfile
import zlib
from pathlib import Path

from preview_reader_cancel_test import BACK, CONFIRM, DOWN, LEFT, POWER, RIGHT, TO_CONTENTS, cold_boot
from preview_reader_power_cut_test import lantern_world
from preview_reader_wake_support import (
    PICTURE, WAIT_MINUTE, diag_fields, durable_slot, preview_binary,
    preview_driver, rust_preview, u32, write_slot,
)
from gate_tier import negative_controls
from page_turn_fixtures import _build_epub, _chapter_xhtml
from preview_reader_reflow_test import SIZE_30_TO_22, settings_keys
from preview_reader_wake_progress_test import reseal_sleep

LIBRARY = (CONFIRM, CONFIRM)
STATE = Path('card/Newt/State')
RESUME = STATE / 'newt-resume.nrs'
# Portrait notice card, cropped to the reader text margins.
NOTICE = {
    'chapter': 'bf327f0337edffc50ec93abf6b5d1d99d12c74489bce3e171446f5bbce53050c',
    'book': 'e04166a79bb5c87d940aa061dee237d797869cb32d217ad3c21cf1ae35ad4676',
}

NO_FALLBACK = (
    'reader-ui/src/external_owner.rs',
    'self.restore_saved(reader, source, locator, initial.counting_model, policy, pages)',
    'Status::NotFound',
)
SAVE_ON_OPEN = (
    'reader_book_run.rs',
    'let save = owner.saved_place_fallback.is_none() && (!idle || (requested && ready));',
    'let save = !idle || (requested && ready);',
)
NO_ANCHOR = ((
    'reader_checkpoint.rs',
    'SleepResumeIntent::reading(&saved, settings.packed(), anchor)',
    'SleepResumeIntent::reading(&saved, settings.packed(), false)',
), (
    'reader_image_checkpoint.rs',
    'record.recovery_kind() == Some(Recovery::PendingAnchor))',
    'false)',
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
                                   for y in range(696, 740))).hexdigest()


def fnv(data):
    result = 2166136261
    for byte in data:
        result = ((result ^ byte) * 16777619) & 0xffffffff
    return result


def link(path, checkpoint, book=None, *, anchor=False):
    raw, at = durable_slot(path, b'NWBR')
    if book is not None:
        raw[at + 32:at + 40] = book
    struct.pack_into('<I', raw, at + 40, checkpoint)
    if anchor:
        raw[at + 44] |= 8
    struct.pack_into('<I', raw, at + 48, fnv(raw[at + 20:at + 48]))
    write_slot(path, raw, at)


def saved_place(path, spine, character, slot=None):
    raw, newest = durable_slot(path, b'NWTR')
    at = newest if slot is None else slot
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


def boot(binary, world, keys=(), kind='power-on', *, settle_ms=500):
    # Inspect the first settled page before timed notices dismiss by default.
    preview_driver.write_conf(world, {'script.final-settle-ms': settle_ms})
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
        keys = (BACK,) if route == 'Read' else LIBRARY
        if route == 'Read':
            # A Pages miss verifies the source during the accepted Read open.
            for entry in (world / 'card/Newt/Cache/Pages').glob('*.fibp'):
                entry.unlink()
    before = record.read_bytes()
    cold_boot(world)
    diag, frame = boot(binary, world, keys)
    assert record.read_bytes() == before, 'opening rewrote the kept place'
    fallback(diag, frame, expected, kind)
    cold_boot(world)
    boundary = (LEFT,) if kind == 'book' else ()
    diag, frame = boot(binary, world, (*keys, *boundary, WAIT_MINUTE), settle_ms=4000)
    assert record.read_bytes() == before, 'idling rewrote the kept place'
    assert shown(diag) == ('1', str(expected), '0'), diag
    assert notice(frame) != NOTICE[kind], 'notice stayed after idling'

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
    diag, frame = boot(binary, world, kind='deep-sleep')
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
    restores_move(binary, world, new_place)


def run_case(binary, base, case, route):
    with tempfile.TemporaryDirectory(prefix='newt-kept-place-') as scratch:
        exercise(binary, base, scratch, case, route)


def restores_move(binary, world, place):
    cold_boot(world)
    diag, frame = boot(binary, world)
    assert shown(diag) == ('1', *map(str, place)), (diag, place)
    assert notice(frame) not in NOTICE.values(), 'cold boot restored a fallback notice'


def reflow_and_contents(binary):
    with tempfile.TemporaryDirectory(prefix='newt-kept-reflow-') as scratch:
        world = Path(scratch)
        record = seed(binary, world, 'Lantern')
        saved_place(record, 1, 2**32 - 1)
        (world / RESUME).unlink()
        before = record.read_bytes()
        cold_boot(world)
        diag, frame = boot(binary, world, (*LIBRARY, *SIZE_30_TO_22))
        fallback(diag, frame, 1, 'chapter')
        assert record.read_bytes() == before, 'reflow rewrote the kept place'
        cold_boot(world)
        diag, frame = boot(binary, world, (*LIBRARY, *TO_CONTENTS, CONFIRM, WAIT_MINUTE))
        assert diag['reader_open'] == '1', diag
        assert notice(frame) not in NOTICE.values(), 'notice stayed after a Contents jump'
        after, at = durable_slot(record, b'NWTR')
        assert after != before, 'Contents jump did not save its target'
        restores_move(binary, world, struct.unpack_from('<II', after, at + 40))


def font_reflow(binary):
    with tempfile.TemporaryDirectory(prefix='newt-kept-font-') as scratch:
        world = Path(scratch)
        record = seed(binary, world, 'Lantern')
        checkpoint = saved_place(record, 1, 0xffffffff)
        link(world / RESUME, checkpoint)
        before = record.read_bytes()
        cold_boot(world)
        diag, lexend = boot(binary, world)
        fallback(diag, lexend, 1, 'chapter')

        cold_boot(world)
        diag, serif = boot(binary, world, settings_keys(font_presses=1))
        fallback(diag, serif, 1, 'chapter')
        body_end = len(b'P4\n528 792\n') + 66 * 680
        assert serif[:body_end] != lexend[:body_end], 'font change left the Lexend page on screen'
        assert record.read_bytes() == before, 'font reflow rewrote the kept place'

        cold_boot(world)
        boot(binary, world, (POWER,))
        intent, at = durable_slot(world / RESUME, b'NWBR')
        assert u32(intent, at + 40) == checkpoint and u32(intent, at + 44) & 8
        cold_boot(world)
        diag, reopened = boot(binary, world)
        fallback(diag, reopened, 1, 'chapter')
        assert reopened[:body_end] == serif[:body_end], 'cold boot lost Serif during fallback'
        assert record.read_bytes() == before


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


def home_title(binary, base):
    with tempfile.TemporaryDirectory(prefix='newt-fallback-title-') as scratch:
        world = Path(scratch)
        record = seed(base, world, 'Lantern')
        (world / RESUME).unlink()
        meta, = (world / 'card/Newt/Cache/Meta').glob('*.ntsm')
        expected = meta.read_bytes()[72:328].rstrip(b'\0')
        assert expected
        cold_boot(world)
        _, expected_home = boot(base, world)
        source = world / 'card/Newt/Books/A Previous Book.epub'
        source.write_bytes(_build_epub('previous', 'A Previous Book', [
            ('one.xhtml', 'Chapter One', _chapter_xhtml('Chapter One', 0, 8, seed=81)),
        ]))
        saved_place(record, 1, 2**32 - 1)
        meta.unlink()
        cold_boot(world)
        _, home = boot(binary, world, (*LIBRARY, BACK, CONFIRM, DOWN, CONFIRM, BACK, WAIT_MINUTE))
        assert meta.exists() and meta.read_bytes()[72:328].rstrip(b'\0') == expected, 'published the wrong book title'
        # Compare the title separately from the progress and clock.
        assert title_panel(home) == title_panel(expected_home), 'Home rendered the wrong title'


def title_panel(frame):
    return frame.split(b'\n', 2)[2][66 * 340:66 * 388]


def interrupt_reflow(binary, base, route):
    with tempfile.TemporaryDirectory(prefix='newt-fallback-reflow-sleep-') as scratch:
        world = Path(scratch)
        record = seed(base, world, 'Lantern')
        checkpoint = saved_place(record, 1, 2**32 - 1)
        (world / RESUME).unlink()
        before = record.read_bytes()
        keys = (*(LIBRARY if route == 'Library' else (BACK,)), *SIZE_30_TO_22)
        cold_boot(world, {'card.slow': '/Books/', 'card.after_press': str(len(keys)),
                          'card.slow.ms': '1', 'card.back': '/Books/', 'card.button': str(POWER)})
        _, log = rust_preview.run(binary, world, keys)
        assert (world / 'exit.txt').read_text() == 'sleep', log
        assert (world / RESUME).exists(), 'reflow lost the kept sleep link'
        intent, at = durable_slot(world / RESUME, b'NWBR')
        assert u32(intent, at + 40) == checkpoint and u32(intent, at + 44) & 8, 'reflow lost the kept sleep link'
        assert record.read_bytes() == before
        assert 'storage-warning=0' in log.split('Newt sleep request:')[-1], log
        diag, frame = boot(binary, world, kind='deep-sleep')
        fallback(diag, frame, 1, 'chapter')
        assert diag['checkpoint_saved'] == '1', diag
        assert record.read_bytes() == before
        cold_boot(world)
        diag, frame = boot(binary, world)
        fallback(diag, frame, 1, 'chapter')


def old_copy(binary, base):
    for rtc_invalid in (False, True):
        with tempfile.TemporaryDirectory(prefix='newt-fallback-stale-rtc-') as scratch:
            world = Path(scratch)
            record = seed(base, world, 'Lantern')
            rtc = (world / 'retained.bin').read_bytes()
            raw, at = durable_slot(record, b'NWTR')
            place = struct.unpack_from('<II', raw, at + 40)
            if not rtc_invalid:
                place = (1, 2**32 - 1)
                saved_place(record, *place)
            older = reseal_sleep(rtc, sequence=(u32(raw, at + 28) - 1) & 0xffffffff,
                                 character=2**32 - 1 if rtc_invalid else 0)
            before = record.read_bytes()
            cold_boot(world)
            (world / 'retained.bin').write_bytes(older)
            diag, frame = boot(binary, world, kind='deep-sleep')
            if rtc_invalid:
                assert shown(diag) == ('1', *map(str, place)), diag
                assert notice(frame) not in NOTICE.values()
            else:
                fallback(diag, frame, 1, 'chapter')
                assert record.read_bytes() == before


def newer_peer(binary, base):
    with tempfile.TemporaryDirectory(prefix='newt-fallback-newer-peer-') as scratch:
        world = Path(scratch)
        record = seed(base, world, 'Lantern')
        raw, at = durable_slot(record, b'NWTR')
        older = max((pos for pos in range(512, len(raw), 512)
                     if raw[pos + 20:pos + 24] == b'NWTR' and raw[pos + 4:pos + 12] != raw[at + 4:at + 12]),
                    key=lambda pos: u32(raw, pos + 28))
        old = saved_place(record, 0xffffffff, 0, older)
        saved_place(record, 1, 0xffffffff)
        link(world / RESUME, old, anchor=True)
        before = record.read_bytes()
        cold_boot(world)
        diag, frame = boot(binary, world)
        assert shown(diag) == ('1', '0', '0'), 'cold boot ignored the linked checkpoint'
        fallback(diag, frame, 0, 'book')
        cold_boot(world)
        boot(binary, world, (POWER,))
        raw, at = durable_slot(world / RESUME, b'NWBR')
        assert u32(raw, at + 40) == old, 'sleep replaced the linked checkpoint'
        assert record.read_bytes() == before


def production(binary, base):
    with tempfile.TemporaryDirectory(prefix='newt-fallback-producer-') as scratch:
        world = Path(scratch)
        record = seed(base, world, 'Lantern')
        checkpoint = saved_place(record, 0xffffffff, 0)
        link(world / RESUME, checkpoint, anchor=True)
        for entry in (world / 'card/Newt/Cache/Pages').glob('*.fibp'):
            entry.unlink()
        before = record.read_bytes()
        # The open crosses the first checkpoint deadline before idle work starts.
        cold_boot(world, {'card.slow': '/Books/', 'card.slow.ms': '7000'})
        _, log = rust_preview.run(binary, world, (WAIT_MINUTE,))
        assert any('status=0 interrupted=0' in row for row in log.splitlines()
                   if row.startswith('PC finish:')), 'idle producer never finished a chapter'
        assert record.read_bytes() == before


def notice_priority(binary, base):
    with tempfile.TemporaryDirectory(prefix='newt-fallback-notice-priority-') as scratch:
        world = Path(scratch)
        record = seed(base, world, 'Lantern')
        saved_place(record, 1, 0xffffffff)
        (world / RESUME).unlink()
        cold_boot(world, {'store.refuse': 'nvs-set:newt_prefs'})
        _, frame = boot(binary, world, (*LIBRARY, *SIZE_30_TO_22))
        # Use the same visible page with a valid place to render the error.
        saved_place(record, 1, 0)
        cold_boot(world, {'store.refuse': 'nvs-set:newt_prefs'})
        _, reference = boot(base, world, (*LIBRARY, *SIZE_30_TO_22))
        assert frame == reference, 'fallback hid the settings save error'


if __name__ == '__main__':
    binary = preview_binary()
    for case in CONTENTS:
        for route in ('Library', 'cold resume'):
            run_case(binary, binary, case, route)
    reflow_and_contents(binary)
    font_reflow(binary)
    missing_or_corrupt(binary)
    all_empty(binary)
    for case in (home_title, production, newer_peer, old_copy, notice_priority):
        case(binary, binary)
        print(f'PASS: {case.__name__}')
    for route in ('Library', 'Read'):
        interrupt_reflow(binary, binary, route)
    run_case(binary, binary, CONTENTS[0], 'Read')
    print('PASS: Library, cold resume and warm wake keep the saved place until navigation')

    if negative_controls(__file__):
        extra = (
            (home_title, (), 'published the wrong book title', [('reader_image_open.rs',
                'self.projection.set_title(book.reader.selection().title());',
                'if book.owner.saved_place_fallback.is_none() { self.projection.set_title(book.reader.selection().title()); }')], ()),
            (production, (), 'idle producer never finished a chapter', [('reader_image_work.rs',
                'if due && self.keeps_saved_place() {\n            // The producer',
                'if false {\n            // The producer')], ()),
            (interrupt_reflow, ('Library',), 'sleep link', [('reader_image_preferences.rs',
                'self.saves.set_checkpoint_saved(saved || self.keeps_saved_place()\n            && (self.selection.saved_progress_present() || !self.selection.active()));',
                'self.saves.set_checkpoint_saved(saved);')], ()),
            (newer_peer, (), 'cold boot ignored the linked checkpoint', [('reader_image_boot.rs',
                'if durable {\n                            self.checkpoint.remember_loaded',
                'if durable && !target.anchor {\n                            self.checkpoint.remember_loaded')], ()),
            (notice_priority, (), 'fallback hid the settings save error', (), [('reader-ui/src/overlay.rs',
                '(true, ReaderUiNotice::SaveFailed, _) =>',
                '(true, ReaderUiNotice::SavedPlaceChapter, _) =>')]),
        )
        for case, args, failure, edits, dependencies in extra:
            control = rust_preview.control(edits, optimize=False, dependencies=dependencies)
            try:
                case(control, binary, *args)
            except AssertionError as error:
                assert failure in str(error), (case.__name__, error)
            else:
                raise AssertionError(f'{case.__name__} control passed')
            print(f'PASS: control caught {case.__name__}', flush=True)
        for edits, dependencies, route, failure in (
            ((), (NO_FALLBACK,), 'cold resume', 'reader_open'),
            ((SAVE_ON_OPEN,), (), 'Library', 'rewrote the kept place'),
            ((('reader_book.rs',
                'if owner.saved_place_fallback.is_some() {\n            resources.recovery = None;',
                'owner.saved_place_fallback = None;\n        if owner.saved_place_fallback.is_some() {\n'
                '            resources.recovery = None;'),), (),
                'Read', 'opening rewrote the kept place'),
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
