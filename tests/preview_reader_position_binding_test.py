#!/usr/bin/env python3
"""Counted positions are bound to the SD copy that the reader restores."""
import shutil
import struct
import tempfile
from pathlib import Path

from preview_reader_saved_place_test import (
    BACK, LIBRARY, NOTICE, POWER, RESUME, RIGHT, STATE, TO_CONTENTS, WAIT_MINUTE, boot,
    cold_boot, fallback, link, notice, saved_place, shown,
)
from preview_reader_reflow_test import SIZE_30_TO_22
from preview_reader_wake_progress_test import reseal_sleep
from preview_reader_wake_support import durable_slot, preview_binary, preview_driver, rust_preview, u32, write_slot
from gate_tier import negative_controls
from page_turn_fixtures import _build_epub

PARAGRAPH = '<p>One quiet afternoon, they walked down to the garden and watched the clouds.</p>'
TEXT = PARAGRAPH * 40
# Missing picture files still exercise the counted picture elements.
PICTURES = '<p><img src="lost.png" alt=""/><image href="lost.svg"/></p>'
INLINE = '<p>A <b>bird</b><br/> was seen.</p>'


def book(body, root, *, title="Counted Place"):
    return _build_epub('counted-place', title, [
        ('chapter.xhtml', 'Chapter', (f'<{root}><body>{body}</body></{root}>').encode()),
    ])


def envelope(path, place, model, at=None):
    if at is None:
        _, at = durable_slot(path, b'NWTR')
    checkpoint = saved_place(path, 0, place, at)
    raw = bytearray(path.read_bytes())
    struct.pack_into('<I', raw, at + 72, model)
    write_slot(path, raw, at)
    return checkpoint


def seed(binary, world, body, *, root="html"):
    preview_driver.world(binary, world, preview_driver.parse(['--library-fixture', 'empty']))
    source = world / 'card/Newt/Books/Counted Place.epub'
    source.parent.mkdir(parents=True, exist_ok=True)
    source.write_bytes(book(body, root))
    cold_boot(world)
    _, log = rust_preview.run(binary, world, (*LIBRARY, RIGHT, POWER))
    record, = (world / STATE).glob('nb*.nrs')
    raw, at = durable_slot(record, b'NWTR')
    place = u32(raw, at + 44)
    assert place > 0 and u32(raw, at + 72) == 2, log
    (world / 'card/Newt/Cache/resume.pic').unlink(missing_ok=True)
    return record, place


def open_from_library(binary, world, keys=()):
    (world / RESUME).unlink(missing_ok=True)
    cold_boot(world)
    return boot(binary, world, (*LIBRARY, *keys))


def compare_open(binary, base, body, model, expected, *, cache, root="html", offset=0):
    with tempfile.TemporaryDirectory(prefix='newt-position-') as scratch:
        world = Path(scratch)
        record, place = seed(base, world, body, root=root)
        envelope(record, place + offset, model)
        before = record.read_bytes()
        if not cache:
            shutil.rmtree(world / 'card/Newt/Cache/Pages', ignore_errors=True)
        diag, frame = open_from_library(binary, world)
        if expected == 'chapter':
            fallback(diag, frame, 0, 'chapter')
        else:
            assert shown(diag) == ('1', '0', str(place)), diag
            assert notice(frame) == expected, notice(frame)
        assert record.read_bytes() == before, 'open wrote a saved place'
        return frame


def kept(binary, base, model, expected):
    with tempfile.TemporaryDirectory(prefix='newt-bound-kept-') as scratch:
        world = Path(scratch)
        record, position = seed(base, world, INLINE + TEXT + PICTURES)
        checkpoint = envelope(record, position, model)
        before = record.read_bytes()
        open_from_library(binary, world, (BACK,))
        assert record.read_bytes() == before, 'exit wrote the restored place'
        diag, frame = open_from_library(binary, world, (WAIT_MINUTE, POWER, rust_preview.WAKE))
        assert shown(diag) == ('1', '0', str(0 if model == 3 else position)), diag
        assert notice(frame) == expected, notice(frame)
        assert record.read_bytes() == before, 'sleep or wake wrote a saved place'
        raw, at = durable_slot(world / RESUME, b'NWBR')
        assert u32(raw, at + 40) == checkpoint, 'sleep changed the checkpoint'
        assert bool(u32(raw, at + 44) & 8) == (model != 2), 'wrong sleep anchor'
        cold_boot(world)
        diag, frame = boot(binary, world)
        assert shown(diag) == ('1', '0', str(0 if model == 3 else position)), diag
        assert notice(frame) == expected, notice(frame)
        assert record.read_bytes() == before, 'cold boot wrote a saved place'
        cold_boot(world)
        boot(binary, world, (RIGHT, BACK))
        raw, at = durable_slot(record, b'NWTR')
        assert record.read_bytes() != before and u32(raw, at + 72) == 2, 'navigation did not bind the new place'


def linked(binary, base, older_model, newer_model, expected):
    with tempfile.TemporaryDirectory(prefix='newt-bound-link-') as scratch:
        world = Path(scratch)
        record, place = seed(base, world, INLINE + TEXT + PICTURES)
        raw, newest = durable_slot(record, b'NWTR')
        older = max((at for at in range(512, len(raw), 512)
                     if raw[at + 20:at + 24] == b'NWTR' and raw[at + 4:at + 12] != raw[newest + 4:newest + 12]),
                    key=lambda at: u32(raw, at + 28))
        checkpoint = envelope(record, place, older_model, older)
        envelope(record, 0, newer_model, newest)
        link(world / RESUME, checkpoint, anchor=True)
        before = record.read_bytes()
        cold_boot(world)
        diag, frame = boot(binary, world)
        assert shown(diag) == ('1', '0', str(place)), diag
        assert notice(frame) == expected, 'wrong model on linked slot'
        assert record.read_bytes() == before, 'linked restore wrote a saved place'


def torn(binary, base, tear):
    with tempfile.TemporaryDirectory(prefix='newt-bound-torn-') as scratch:
        world = Path(scratch)
        record, place = seed(base, world, INLINE + TEXT)
        raw, newest = durable_slot(record, b'NWTR')
        peer = newest + (512 if (newest // 512) % 2 else -512)
        raw[peer:peer + 256] = raw[newest:newest + 256]
        struct.pack_into('<I', raw, peer + 16, u32(raw, newest + 16) - 1)
        write_slot(record, raw, peer)
        envelope(record, place, 0, peer)
        envelope(record, place, 2, newest)
        raw = bytearray(record.read_bytes())
        if tear is not None:
            raw[newest + tear] ^= 1
            record.write_bytes(raw)
        before = record.read_bytes()
        diag, frame = open_from_library(binary, world)
        assert shown(diag) == ('1', '0', str(place)), diag
        assert notice(frame) == (EXACT if tear is None else APPROXIMATE), 'place and model came from different copies'
        assert record.read_bytes() == before


def page_edge(binary, base, *, chapter_end):
    with tempfile.TemporaryDirectory(prefix='newt-bound-edge-') as scratch:
        world = Path(scratch)
        record, place = seed(base, world, INLINE + TEXT + PICTURES)
        if chapter_end:
            # A decorative img and a placed SVG image contribute two
            # possible units, but only the SVG contributes a counted unit.
            end = len("A bird\n was seen.") + 40 * (len(PARAGRAPH) - 7) + 1
        else:
            diag, _ = open_from_library(base, world, (RIGHT,))
            end = int(diag['actual_character'])
            assert end > place, diag
        envelope(record, end - 2, 0)
        before = record.read_bytes()
        diag, frame = open_from_library(binary, world)
        fallback(diag, frame, 0, 'chapter')
        assert record.read_bytes() == before


def zero(binary, base):
    with tempfile.TemporaryDirectory(prefix='newt-bound-zero-') as scratch:
        world = Path(scratch)
        record, _ = seed(base, world, INLINE + TEXT)
        envelope(record, 0, 0)
        _, exact = open_from_library(base, world)
        before = record.read_bytes()
        diag, frame = open_from_library(binary, world)
        assert shown(diag) == ('1', '0', '0'), diag
        assert notice(frame) == notice(exact), 'unbound chapter start must be silent'
        assert record.read_bytes() == before


def no_op(binary, base):
    from preview_reader_wake_support import LEFT, CONFIRM
    with tempfile.TemporaryDirectory(prefix='newt-bound-no-turn-') as scratch:
        world = Path(scratch)
        record, position = seed(base, world, INLINE + TEXT)
        envelope(record, position, 3)
        before = record.read_bytes()
        diag, frame = open_from_library(binary, world, (LEFT,))
        fallback(diag, frame, 0, 'chapter')
        assert record.read_bytes() == before, 'no-op page turn wrote a saved place'
        open_from_library(binary, world, (*TO_CONTENTS, CONFIRM, BACK))
        raw, at = durable_slot(record, b'NWTR')
        assert record.read_bytes() != before and u32(raw, at + 72) == 2, 'Contents did not bind the new place'


def digest_failure(binary, base, missing):
    with tempfile.TemporaryDirectory(prefix='newt-bound-digest-') as scratch:
        world = Path(scratch)
        record, position = seed(base, world, INLINE + TEXT)
        envelope(record, position, 0)
        raw = bytearray(record.read_bytes())
        if missing:
            raw[512:1536] = bytes(1024)
            record.write_bytes(raw)
        else:
            raw[532] ^= 1
            write_slot(record, raw, 512)
        before = record.read_bytes()
        diag, _ = open_from_library(binary, world)
        assert diag['reader_open'] == '0', 'unrelated progress reached the reader'
        assert record.read_bytes() == before


def refuse_sync(binary, base):
    with tempfile.TemporaryDirectory(prefix='newt-bound-refused-sync-') as scratch:
        world = Path(scratch)
        record, position = seed(base, world, INLINE + TEXT)
        checkpoint = envelope(record, position, 0)
        link(world / RESUME, checkpoint, anchor=True)
        cold_boot(world, {'store.drop': 'card-sync:/newt-sd/Newt/State/nb'})
        _, log = rust_preview.run(binary, world, (RIGHT, POWER))
        assert 'storage-warning=1' in log.split('Newt sleep request:')[-1], 'failed sync was acknowledged'
        raw, at = durable_slot(world / RESUME, b'NWBR')
        assert u32(raw, at + 40) == checkpoint, 'failed sync replaced the linked place'
        cold_boot(world)
        diag, frame = boot(binary, world)
        assert shown(diag) == ('1', '0', str(position)), diag
        assert notice(frame) == APPROXIMATE, 'cold boot used the failed save model'


def saves_binding(binary, base):
    with tempfile.TemporaryDirectory(prefix='newt-bound-write-') as scratch:
        world = Path(scratch)
        record, place = seed(base, world, INLINE + TEXT)
        envelope(record, place, 0)
        diag, _ = open_from_library(binary, world, (RIGHT, WAIT_MINUTE))
        moved = int(diag['actual_character'])
        assert moved > place, diag
        raw, at = durable_slot(record, b'NWTR')
        assert u32(raw, at + 44) == moved and u32(raw, at + 72) == 2, 'new place was not bound'
        assert u32(raw, at + 252) == preview_driver.crc32c(raw[at:at + 252]), 'CRC excludes the binding'
        diag, frame = open_from_library(binary, world)
        assert shown(diag) == ('1', '0', str(moved)), diag
        assert notice(frame) != APPROXIMATE, 'cold boot did not use the model binding'


def sample(binary, base):
    with tempfile.TemporaryDirectory(prefix='newt-sample-counting-') as scratch:
        world = Path(scratch)
        preview_driver.world(base, world, preview_driver.parse(['--library-fixture', 'empty']))
        cold_boot(world)
        diag, exact = boot(base, world, (BACK, RIGHT, BACK, BACK))
        assert diag['reader_open'] == '1' and int(diag['actual_character']) > 0, diag
        slots = world / 'nvs/newt_reader'
        before = {path: path.read_bytes() for path in slots.glob('slot*')}
        assert before
        cold_boot(world)
        restored, frame = boot(binary, world, (BACK,))
        assert shown(restored) == shown(diag), 'sample did not restore its unbound NVS place'
        assert notice(frame) == notice(exact), 'sample open was not silent'
        cold_boot(world)
        boot(binary, world, (BACK, WAIT_MINUTE, BACK))
        assert {path: path.read_bytes() for path in slots.glob('slot*')} == before, 'sample open rewrote NVS'


def seed_warm_model(binary, world, model, *, stale):
    record, place = seed(binary, world, INLINE + TEXT)
    envelope(record, place, model)
    raw, at = durable_slot(record, b'NWTR')
    rtc = (world / 'retained.bin').read_bytes()
    rtc = reseal_sleep(rtc, sequence=u32(raw, at + 28) - stale,
                       character=0 if stale else place)
    fault = {} if stale else {'store.refuse': 'card-read:/newt-sd/Newt/State/nb',
                              'store.refuse.once': '1'}
    cold_boot(world, fault)
    (world / 'retained.bin').write_bytes(rtc)
    return record, place


def warm_model(binary, base, *, stale):
    for model, expected in ((0, APPROXIMATE), (2, EXACT), (3, NOTICE['chapter'])):
        with tempfile.TemporaryDirectory(prefix='newt-warm-model-') as scratch:
            world = Path(scratch)
            record, place = seed_warm_model(base, world, model, stale=stale)
            before = record.read_bytes()
            diag, frame = boot(binary, world, kind='deep-sleep')
            assert shown(diag) == ('1', '0', str(0 if model == 3 else place)), diag
            assert notice(frame) == expected, f'warm restore lost model {model}'
            assert record.read_bytes() == before


def boot_miss_home(binary, base):
    with tempfile.TemporaryDirectory(prefix='newt-boot-miss-home-') as scratch:
        world = Path(scratch) / 'miss'
        world.mkdir()
        record, _ = seed_warm_model(base, world, 0, stale=False)
        before = record.read_bytes()
        healthy = Path(scratch) / 'healthy'
        shutil.copytree(world, healthy)
        preview_driver.write_conf(healthy, {'store.refuse': ''})
        ready, home = boot(base, healthy, (BACK,), kind='deep-sleep')
        assert ready['restored'] == '1' and ready['progress_ready'] == '1', ready

        recovered, frame = boot(binary, world, (BACK,), kind='deep-sleep')
        assert recovered['restored'] == '1', recovered
        assert frame == home, f'Home stayed unavailable after the progress read recovered ({recovered})'
        assert recovered['progress_ready'] == '1', recovered
        assert record.read_bytes() == before


def navigate_then_reflow(binary, base):
    with tempfile.TemporaryDirectory(prefix='newt-navigation-reflow-') as scratch:
        root = Path(scratch)
        want = None
        for program, name in ((base, 'reference'), (binary, 'candidate')):
            world = root / name
            world.mkdir()
            record, place = seed(base, world, INLINE + TEXT)
            envelope(record, place, 3)
            (world / RESUME).unlink()
            cold_boot(world, {'store.refuse': 'card-write:/newt-sd/Newt/State/nb'})
            before = record.read_bytes()
            diag, _ = boot(program, world, (*LIBRARY, RIGHT, RIGHT, *SIZE_30_TO_22))
            assert diag['reader_open'] == '1' and int(diag['actual_character']) > 0, diag
            assert record.read_bytes() == before, 'fault did not block progress writes'
            if want is None:
                want = shown(diag)
            else:
                assert shown(diag) == want, 'unconfirmed reflow lost the live page'


def conflicting_models(binary, base):
    with tempfile.TemporaryDirectory(prefix='newt-model-conflict-') as scratch:
        world = Path(scratch)
        record, place = seed(base, world, INLINE + TEXT)
        raw, at = durable_slot(record, b'NWTR')
        peer = 2560 if at < 2560 else 1536
        name = b'slot1' if peer == 2560 else b'slot0'
        raw[peer:peer + 256] = raw[at:at + 256]
        raw[peer + 4:peer + 9] = name
        write_slot(record, raw, peer)
        envelope(record, place, 3, peer)
        before = record.read_bytes()
        diag, _ = open_from_library(binary, world)
        assert diag['reader_open'] == '0', 'conflicting snapshots reached the reader'
        assert record.read_bytes() == before


def rejected_book_keeps_checkpoint(binary, base):
    from preview_reader_cancel_test import TO_OTHER_BOOK

    with tempfile.TemporaryDirectory(prefix='newt-bound-open-rollback-') as scratch:
        world = Path(scratch)
        a, _ = seed(base, world, INLINE + TEXT)
        other = world / 'card/Newt/Books/Second Place.epub'
        other.write_bytes(book(INLINE + TEXT, 'html', title='Second Place'))
        open_from_library(base, world, (BACK, *TO_OTHER_BOOK, RIGHT, BACK))
        records = list((world / STATE).glob('nb*.nrs'))
        assert len(records) == 2, records
        open_from_library(base, world, (BACK,))
        before = a.read_bytes()
        cold_boot(world, {'heap.largest': '47000', 'heap.largest.after': '5'})
        _, log = rust_preview.run(binary, world, (BACK, BACK, *TO_OTHER_BOOK))
        assert 'checkpoint rollback witness: changed=true' in log, log
        assert 'checkpoint rollback witness: kept=true' in log, 'failed Books open replaced the checkpoint'
        assert a.read_bytes() == before


def control(binary, case, *, edits=(), dependencies=()):
    broken = rust_preview.control(edits, optimize=False, dependencies=dependencies)
    try:
        case(broken, binary)
    except AssertionError:
        print(f'PASS: control caught {(dependencies or edits)[0][0]}: {case.__name__}', flush=True)
    else:
        raise AssertionError(f'control passed: {case.__name__} {(dependencies or edits)[0]}')


# Hashes cover the existing notice band on the synthetic middle page.
EXACT = '1b5794cb3f8ec95997ab4d57b2351c21db2b897e28562b0583a0a2a19db57ca2'
APPROXIMATE = 'c1083d4cafdf7ef9c2e4bcfc804dbe6898de98c296792cb0ca85017a87030236'
BOUNDS = 'phased-reader/src/legacy_position.rs'
OWNER = 'reader-ui/src/external_owner.rs'
REFUSALS = {
    'depth': (TEXT + '<div>' * 15 + '<span style="display:none">hidden</span>' + '</div>' * 15,
              'html', 'self.refused |= self.depth > 16;', ''),
    'text': (TEXT + '<p>' + 'abcdefghij ' * 279 + 'ab <br/>C</p>',
             'html', 'self.refused |= self.text_bytes > 2048;', ''),
    'events': (TEXT + '<span/>' * 13,
               'html', 'self.refused |= self.events > 24;', ''),
    'body': (TEXT, 'section', 'self.depth == 1 && name != b"html"', 'false'),
    'size': (TEXT + PARAGRAPH * 440,
             'html', 'const CHAPTER_BYTES: u64 = 32 * 1024;', 'const CHAPTER_BYTES: u64 = 64 * 1024;'),
}


def unproved_bounds(binary):
    def rejected(candidate, base):
        compare_open(candidate, base, INLINE + TEXT, 0, 'chapter', cache=False)

    end = 'let end = if page.page_index + 1 == pages { chars } else { page.char_end };'
    checks = (
        ([(BOUNDS, end, 'let end = 0;')],
         [(BOUNDS, end, 'let end = chars;')]),
        ([(BOUNDS, end, end + '\n        let malformed_start = position.saturating_add(1);'),
          (BOUNDS, 'if position < page.char_start || position >= end',
           'if position < malformed_start || position >= end')],
         [(BOUNDS, end, end + '\n        let _malformed_start = position.saturating_add(1);'),
          (BOUNDS, 'if position < page.char_start || position >= end',
           'if position >= end')]),
        ([('phased-reader/src/reader.rs', 'while status == Status::Ok && !eof && !handler.stop_parse() {',
           'while status == Status::Ok && !eof && !handler.stop_parse() && stream.bytes_consumed() == 0 {')],
         [('phased-reader/src/reader.rs', 'while status == Status::Ok && !eof && !handler.stop_parse() {',
           'while status == Status::Ok && !eof && !handler.stop_parse() && stream.bytes_consumed() == 0 {'),
          (BOUNDS, 'status == Ok(Status::Ok) && bounds.seen_body', 'bounds.seen_body')]),
    )
    for fault, bypass in checks:
        with_fault = rust_preview.control([], optimize=False, dependencies=fault)
        rejected(with_fault, binary)
        control(binary, rejected, dependencies=bypass)


def refusal(binary, base, case):
    body, root, _, _ = REFUSALS[case]
    compare_open(binary, base, body, 0, 'chapter', cache=False, root=root)


def rollback_controls(binary):
    rollback = '                self.saved = previous_saved;'
    witness = (
        rollback + '\n                {\n'
        '                    use core::fmt::Write as _;\n'
        '                    let changed = previous_checkpoint.acknowledged().is_some()\n'
        '                        && self.checkpoint.acknowledged_for(self.selection.digest()).is_none()\n'
        '                        && self.checkpoint.acknowledged() != previous_checkpoint.acknowledged();\n'
        '                    let _ = writeln!(home.bus.log, "checkpoint rollback witness: changed={changed}");\n'
        '                }'
    )
    rollback_step = '                self.checkpoint = previous_checkpoint;'
    observe = (
        '                {\n'
        '                    use core::fmt::Write as _;\n'
        '                    let kept = self.checkpoint.acknowledged() == previous_checkpoint.acknowledged();\n'
        '                    let _ = writeln!(home.bus.log, "checkpoint rollback witness: kept={kept}");\n'
        '                }'
    )
    path = 'reader_image_work.rs'
    observed = rust_preview.control([(path, rollback, witness), (path, rollback_step, rollback_step + '\n' + observe)],
                                    optimize=False)
    rejected_book_keeps_checkpoint(observed, binary)
    control(binary, rejected_book_keeps_checkpoint,
            edits=[(path, rollback, witness), (path, rollback_step, observe)])

if __name__ == '__main__':
    binary = preview_binary()
    for cache in (False, True):
        compare_open(binary, binary, INLINE + TEXT, 0, APPROXIMATE, cache=cache)
        compare_open(binary, binary, INLINE + TEXT + PICTURES, 0, APPROXIMATE, cache=cache)
    for model, expected in ((0, APPROXIMATE), (2, EXACT), (3, NOTICE['chapter'])):
        kept(binary, binary, model, expected)
    linked(binary, binary, 2, 0, EXACT)
    linked(binary, binary, 0, 2, APPROXIMATE)
    for tear in (None, 44, 72, 252):
        torn(binary, binary, tear)
    for case in REFUSALS:
        refusal(binary, binary, case)
    for chapter_end in (False, True):
        page_edge(binary, binary, chapter_end=chapter_end)
    for missing in (False, True):
        digest_failure(binary, binary, missing)
    zero(binary, binary)
    no_op(binary, binary)
    refuse_sync(binary, binary)
    saves_binding(binary, binary)
    sample(binary, binary)
    warm_model(binary, binary, stale=True)
    warm_model(binary, binary, stale=False)
    boot_miss_home(binary, binary)
    navigate_then_reflow(binary, binary)
    conflicting_models(binary, binary)
    print('PASS: position models, page bounds, kept places, linked slots, torn writes and failed sync', flush=True)

    if negative_controls(__file__):
        def approximate(binary, base):
            compare_open(binary, base, INLINE + TEXT, 0, APPROXIMATE, cache=True)

        control(binary, approximate, dependencies=[('reader-ui/src/physical_owner.rs',
            'Some(SavedPlaceFallback::Approximate) => ReaderUiNotice::SavedPlaceApproximate,',
            'Some(SavedPlaceFallback::Approximate) => ReaderUiNotice::None,')])
        control(binary, zero, dependencies=[(OWNER,
            'model == COUNTING_MODEL || model == 0 && character == 0', 'model == COUNTING_MODEL')])
        for case, (_, _, old, new) in REFUSALS.items():
            def refuses(binary, base):
                refusal(binary, base, case)
            control(binary, refuses, dependencies=[(BOUNDS, old, new)])
        def next_boundary(binary, base):
            page_edge(binary, base, chapter_end=False)
        control(binary, next_boundary, dependencies=[(BOUNDS, '|last| last < end', '|last| last <= end')])
        control(binary, next_boundary, dependencies=[(BOUNDS, 'bounds.pictures', '0')])
        def older_slot(binary, base):
            linked(binary, base, 2, 0, EXACT)
        control(binary, older_slot, dependencies=[('core/src/progress_store.rs',
            'counting_model: self.slots.models[index],', 'counting_model: value.counting_model,')])
        def unsupported(binary, base):
            kept(binary, base, 3, NOTICE['chapter'])
        control(binary, unsupported, dependencies=[(OWNER, 'model == COUNTING_MODEL ||',
            'model >= COUNTING_MODEL ||')])
        control(binary, no_op, dependencies=[(OWNER,
            '} {\n                return false;\n            }\n            spine = if next',
            '} {\n                self.saved_place_fallback = None;\n                return false;\n            }\n            spine = if next')])
        for missing, guard in ((False, 'if observed_digest != self.owner.digest {'),
                               (True, 'if digest_read == BlobRead::Missing {')):
            def unrelated(binary, base):
                digest_failure(binary, base, missing)
            control(binary, unrelated, dependencies=[('core/src/external_progress_store.rs',
                guard, 'if false {')])
        control(binary, refuse_sync, dependencies=[('native-storage/src/reading_state.rs',
            'copy_offset(index, target), &record)\n            || io.call(|n| n.sync(fd)).is_err()',
            'copy_offset(index, target), &record)\n            || io.call(|n| n.sync(fd)).is_err() && false')])
        control(binary, sample, edits=[('reader_image_sample.rs',
            'if !session_checkpoint {\n                    self.sample_kept = sample_epub::valid_progress(&self.saved)',
            'if !session_checkpoint {\n                    self.sample_kept = false && sample_epub::valid_progress(&self.saved)')])
        control(binary, navigate_then_reflow, dependencies=[('core/src/tracker.rs',
            'self.value.counting_model = crate::progress::COUNTING_MODEL;', '')])
        def boot_miss(binary, base):
            warm_model(binary, base, stale=False)
        control(binary, boot_miss, edits=[('reader_pending_recovery.rs',
            'self.progress.counting_model = durable.counting_model;', '')])
        control(binary, boot_miss_home, edits=[('reader_image_open.rs',
            'let linked = self.progress_ready && self.recovery.as_ref().is_some_and',
            'let linked = self.recovery.as_ref().is_some_and')])
        def stale_rtc(binary, base):
            warm_model(binary, base, stale=True)
        control(binary, stale_rtc, edits=[('retained_runtime/record.rs',
            '            durable_progress = true;',
            '            progress.counting_model = 0;\n            durable_progress = true;')])
        def torn_model(binary, base):
            torn(binary, base, 72)
        control(binary, torn_model, dependencies=[('native-storage/src/reading_state.rs',
            'if !intact(record, b"NRSK") {',
            'if &record[..4] != b"NRSK" {')])
        def ordinary_model(binary, base):
            torn(binary, base, None)
        control(binary, ordinary_model, dependencies=[('core/src/progress_store.rs',
            'progress::select_with_models(self.slot(0), self.slot(1), self.models)',
            'progress::select(self.slot(0), self.slot(1))')])
        rollback_controls(binary)
        unproved_bounds(binary)
        control(binary, saves_binding, dependencies=[('core/src/sd_record.rs',
            '    if model != 0 { put32(record, HEADER_BYTES + size, model); }\n    let checksum = crc32c(&record[..RECORD_BYTES - 4]);',
            '    let checksum = crc32c(&record[..RECORD_BYTES - 4]);\n    if model != 0 { put32(record, HEADER_BYTES + size, model); }')])
