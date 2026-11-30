#!/usr/bin/env python3
"""Preserve the stored book index when a checked reader query runs out of time."""
from pathlib import Path
import re
import shutil
import struct
import sys
import tempfile
import zlib

from preview_reader_cancel_test import (
    BACK, CONFIRM, HOME, READER, RIGHT, TO_CONTENTS, diag_of, jump_setup,
    page_turn_fixtures, preview_driver, run, rust_preview, screen_of,
)
from gate_tier import negative_controls

INDEX_PATH = '/Cache/Index/'
INDEX_OUTCOME = re.compile(r'Reader index: outcome=(\d+) ')
PRESERVED = 'index bytes changed or disappeared'
REMOVED = 'failed index read left the bad index in place'
LOOK_AHEAD_CLOSED = 'look-ahead expiry closed the reader'
LOOK_AHEAD_DAMAGE = 'look-ahead left the damaged index in place'
INVALIDATE = 'self.0.access().invalidate_index(digest)'


def traced(binary, directory, keys, *, from_seed=True, **faults):
    trace = directory / 'card-trace.txt'
    trace.unlink(missing_ok=True)
    log = run(binary, directory, keys, {'card.trace': INDEX_PATH, **faults}, from_seed=from_seed)
    return log, trace.read_text().splitlines() if trace.exists() else []


def assert_open(log):
    assert screen_of(log) == READER and diag_of(log).get('reader_open') == '1', diag_of(log)


def reopened(binary, directory):
    log, _ = traced(binary, directory, (), from_seed=False)
    if diag_of(log).get('reader_open') != '1':
        log, _ = traced(binary, directory, (BACK,), from_seed=False)
    assert_open(log)
    return log


def stalled_reads(binary):
    with tempfile.TemporaryDirectory(prefix='newt-index-expiry-') as tmp:
        directory = Path(tmp)
        _, saved, shown, load, jump, _ = jump_setup(binary, directory)
        seed_index, = (directory / 'seed-card/Newt/Cache/Index').glob('*.IDX')
        expected = seed_index.read_bytes()
        index = directory / 'card' / seed_index.relative_to(directory / 'seed-card')
        for label, keys, place in [('Contents', load, saved), ('chapter jump', jump, shown)]:
            reads = reads_on_press(binary, directory, keys)
            for skip in range(reads):
                log, trace = traced(binary, directory, keys, **stall_read(keys, skip))
                at, = [i for i, line in enumerate(trace) if line.startswith('stall ')]
                assert index.exists() and index.read_bytes() == expected, PRESERVED
                assert trace[at + 1] == trace[at].replace('stall ', 'close ', 1)
                assert_stale_notice(log)
                # Contents keeps the old checkpoint. A failed jump saves the shown page.
                cold = reopened(binary, directory)
                assert INDEX_OUTCOME.findall(cold) == ['0'], 'the next open rebuilt the index'
                pos = diag_of(cold)
                assert [pos['actual_spine'], pos['actual_character']] == place
                assert index.read_bytes() == expected, PRESERVED
            print(f'PASS {label}: {reads} stalls leave the notice and a reusable index')

        log, _ = traced(binary, directory, load, **{
            'card.after_press': str(len(load)), 'card.back': INDEX_PATH,
        })
        assert screen_of(log) == HOME, 'Back did not cancel the read'
        assert index.exists() and index.read_bytes() == expected, PRESERVED
        assert INDEX_OUTCOME.findall(reopened(binary, directory)) == ['0']
        print('PASS cancelled read: index preserved')


def reads_on_press(binary, directory, keys):
    trace_reads = {'card.trace.reads': '1'}
    _, before = traced(binary, directory, keys[:-1], **trace_reads)
    _, after = traced(binary, directory, keys, **trace_reads)
    reads = sum(line.startswith('read ') for line in after[len(before):])
    assert reads > 0, 'the press did not read the index'
    return reads


def assert_stale_notice(log):
    assert screen_of(log) == READER and diag_of(log).get('reader_open') == '0', diag_of(log)
    assert diag_of(log).get('reader_status') == '10', diag_of(log)  # Status::Stale


def persistent_read_failure(binary, fault):
    with tempfile.TemporaryDirectory(prefix='newt-index-read-error-') as tmp:
        directory = Path(tmp)
        preview_driver.world(binary, directory, preview_driver.parse(['--library-fixture', 'empty']))
        books = directory / 'card/Newt/Books'
        books.mkdir(parents=True, exist_ok=True)
        fixture = page_turn_fixtures
        chapter = fixture._chapter_xhtml('Chapter One', 0, 10, seed=7)
        extras = [(f'extra-{i}.txt', 'text/plain', b'Generated member') for i in range(550)]
        (books / 'generated.epub').write_bytes(fixture._build_epub(
            'index-io', 'Generated EPUB', [('first.xhtml', 'Chapter One', chapter)], extras))
        run(binary, directory, (CONFIRM, CONFIRM, BACK), from_seed=False)
        index, = (directory / 'card/Newt/Cache/Index').glob('*.IDX')

        # Read the header and spine normally. A block holding the nav member
        # fails every read, even though the open probe can attest to the header.
        expected = index.read_bytes()
        members = struct.unpack_from('<I', expected, 44)[0]
        nav = struct.unpack_from('<I', expected, 60)[0]
        block = (384 + 32 * nav) // 4096
        selected_member = struct.unpack_from('<I', expected, 384 + 32 * members)[0]
        assert block != 0 and block != (384 + 32 * members) // 4096
        assert block != (384 + 32 * selected_member) // 4096
        offset = str(block * 4096)
        marker = 'stall '
        if fault == 'late short read':
            marker = 'read-short '
            options = {**stall_read((BACK,), 0), 'card.slow.offset': offset, 'card.slow.short': '1'}
        elif fault == 'late corrupt block':
            damaged = bytearray(expected)
            damaged[block * 4096 + 64] ^= 1
            index.write_bytes(damaged)
            options = {**stall_read((BACK,), 0), 'card.slow.offset': offset}
        elif fault == 'invalid member':
            damaged = bytearray(expected)
            damaged[384 + 32 * nav + 28] = 1  # Reserved byte in the navigation member.
            reseal_index(damaged, block)
            index.write_bytes(damaged)
            marker = None
            options = {}
        else:
            kind = {'slow seek error': 'seek-eio', 'native cancelled': 'read-cancelled'}.get(fault, 'read-eio')
            marker = kind + ' '
            options = {'card.index.error': index.name, 'card.index.error.offset': offset,
                       'card.index.error.kind': kind,
                       'card.index.error.ms': '3500' if fault in ('late native error', 'slow seek error') else ''}
        log, trace = traced(binary, directory, (BACK,), from_seed=False, **options)
        assert INDEX_OUTCOME.findall(log) == ['0'], 'the index header did not hit'
        if marker:
            assert any(row.startswith(marker) for row in trace), 'the later block did not fail'
        assert diag_of(log).get('reader_open') == '0'
        assert not index.exists(), REMOVED

        # The persistent failure was on the old file. Let its replacement be read.
        clear = {'card.index.error': ''}
        log, _ = traced(binary, directory, (), from_seed=False, **clear)
        if diag_of(log).get('reader_open') != '1':
            log, _ = traced(binary, directory, (BACK,), from_seed=False, **clear)
        assert_open(log)
        assert INDEX_OUTCOME.findall(log) == ['1']
        assert index.read_bytes() == expected
        print(f'PASS {fault}: the next open rebuilt the index')


def reseal_index(data, block):
    footer = len(data) - 64
    payload, blocks = struct.unpack_from('<I4xI', data, footer + 8)
    route = data[footer + 28:footer + 60]
    chunk = data[4096 * block:min(payload, 4096 * (block + 1))]
    entry = zlib.crc32(route + struct.pack('<II', block, len(chunk)) + chunk)
    struct.pack_into('<I', data, payload + 4 * block, entry)
    directory_crc = zlib.crc32(data[payload:payload + 4 * blocks])
    struct.pack_into('<II', data, footer + 20, directory_crc, zlib.crc32(data[:payload]))
    struct.pack_into('<I', data, footer + 60, zlib.crc32(data[footer:footer + 60]))


def seed_styles(binary, directory, count, *, extra_members=0):
    preview_driver.world(binary, directory, preview_driver.parse(['--library-fixture', 'empty']))
    books = directory / 'card/Newt/Books'
    books.mkdir(parents=True, exist_ok=True)
    fixture = page_turn_fixtures
    chapters = []
    for i in range(count):
        title = f'Chapter {i + 1}'
        stylesheet = 'style.css' if i == count - 1 else None
        chapter = fixture._chapter_xhtml(title, i, 20, seed=11, stylesheet=stylesheet)
        chapters.append((f'c{i}.xhtml', title, chapter))
    extras = [('style.css', 'text/css', fixture.STYLE_CSS)]
    extras.extend((f'extra-{i}.txt', 'text/plain', b'Generated member') for i in range(extra_members))
    (books / 'generated.epub').write_bytes(fixture._build_epub(
        'index-css', 'Generated EPUB', chapters, extras, toc_entries=[chapters[0][:2], chapters[-1][:2]]))
    run(binary, directory, (CONFIRM, CONFIRM, RIGHT, RIGHT, BACK), from_seed=False)
    shutil.copytree(directory / 'card', directory / 'seed-card')
    shutil.rmtree(directory / 'seed-card/Newt/Cache/Pages', ignore_errors=True)
    seed_index, = (directory / 'seed-card/Newt/Cache/Index').glob('*.IDX')
    return directory / 'card' / seed_index.relative_to(directory / 'seed-card'), seed_index.read_bytes()


def page_caches(directory):
    return {p.name for p in (directory / 'card/Newt/Cache/Pages').glob('*.fibp')}


def stall_read(keys, skip):
    return {'card.slow': INDEX_PATH, 'card.slow.ms': '3500', 'card.slow.skip': str(skip),
            'card.after_press': str(len(keys))}


def stylesheet_reads(binary):
    with tempfile.TemporaryDirectory(prefix='newt-index-styles-') as tmp:
        directory = Path(tmp)
        index, expected = seed_styles(binary, directory, 12)
        jump = (BACK,) + TO_CONTENTS + (RIGHT, CONFIRM)
        traced(binary, directory, jump[:-1])
        earlier = page_caches(directory)
        clean, _ = traced(binary, directory, jump)
        assert_open(clean)
        assert diag_of(clean)['actual_spine'] == '11'
        target, = page_caches(directory) - earlier
        reads = reads_on_press(binary, directory, jump)
        # Selection and TOC take six reads before the stylesheet envelope and block.
        assert reads == 8
        for skip in range(6, reads):
            log, trace = traced(binary, directory, jump + (7,), **stall_read(jump, skip))
            assert sum(line.startswith('stall ') for line in trace) == 1
            assert_stale_notice(log)
            assert target not in page_caches(directory), 'style expiry published a page cache'
            assert index.read_bytes() == expected, PRESERVED
        print('PASS stylesheet: both stalls leave no target page cache after idle')


def opening_reads(binary):
    with tempfile.TemporaryDirectory(prefix='newt-index-open-') as tmp:
        directory = Path(tmp)
        jump_setup(binary, directory)
        keys = (BACK,)
        reads = reads_on_press(binary, directory, keys)
        for skip in range(reads):
            log, trace = traced(binary, directory, keys, **stall_read(keys, skip))
            assert sum(line.startswith('stall ') for line in trace) == 1
            # The first four reads belong to the probe. An expiry there is a
            # miss. A later expiry interrupts the subsequent first-page work.
            if skip < 4:
                assert_open(log)
                assert INDEX_OUTCOME.findall(log) == (['0'] if skip < 2 else ['2'])
            else:
                assert_stale_notice(log)
                assert INDEX_OUTCOME.findall(reopened(binary, directory)) == ['0']
        print(f'PASS opening: four probe stalls open, {reads - 4} first-page stalls leave the notice')


def look_ahead_stall(binary, *, skips=(0, *range(5, 11)), delay=3500):
    with tempfile.TemporaryDirectory(prefix='newt-index-look-ahead-') as tmp:
        directory = Path(tmp)
        index, expected = seed_styles(binary, directory, 12)
        contents = (BACK, 7) + TO_CONTENTS
        jump = contents + (RIGHT, CONFIRM)
        for keys, spine in [(contents, '0'), (jump, '11')]:
            clean, _ = traced(binary, directory, keys)
            panel = (directory / 'panel.bin').read_bytes()
            assert diag_of(clean)['actual_spine'] == spine
            for skip in skips:
                fault = {**stall_read((BACK,), skip), 'card.slow.ms': str(delay),
                         'card.slow.producer': '1'}
                log, trace = traced(binary, directory, keys, **fault)
                assert sum(line.startswith('stall ') for line in trace) == 1
                assert diag_of(log).get('reader_open') == '1', LOOK_AHEAD_CLOSED
                assert diag_of(log) == diag_of(clean)
                assert (directory / 'panel.bin').read_bytes() == panel
                assert index.exists() and index.read_bytes() == expected, PRESERVED
        print(f'PASS {delay} ms look-ahead stall leaves Contents and chapter jump usable')


def look_ahead_close_press(binary):
    with tempfile.TemporaryDirectory(prefix='newt-index-look-ahead-press-') as tmp:
        directory = Path(tmp)
        index, expected = seed_styles(binary, directory, 12)
        traced(binary, directory, (BACK, 7) + TO_CONTENTS)
        contents = (directory / 'panel.bin').read_bytes()
        # The stalled descriptor closes inside look-ahead. Press Confirm on
        # that close to open the reader menu, then select Contents normally.
        log, trace = traced(binary, directory, (BACK, 7, RIGHT, CONFIRM),
                            **stall_read((BACK,), 0), **{
                                'card.slow.producer': '1', 'card.back': INDEX_PATH,
                                'card.back.close': INDEX_PATH, 'card.button': str(CONFIRM),
                            })
        at, = [i for i, line in enumerate(trace) if line.startswith('stall ')]
        assert trace[at + 1] == trace[at].replace('stall ', 'close ', 1)
        assert_open(log)
        assert (directory / 'panel.bin').read_bytes() == contents
        assert index.exists() and index.read_bytes() == expected, PRESERVED
        print('PASS Confirm during look-ahead leaves Contents usable')


def look_ahead_read_limit(binary, *, seed_binary=None):
    with tempfile.TemporaryDirectory(prefix='newt-index-look-ahead-limit-') as tmp:
        directory = Path(tmp)
        index, expected = seed_styles(seed_binary or binary, directory, 12, extra_members=7750)
        blocks, = struct.unpack_from('<I', expected, len(expected) - 64 + 16)
        assert blocks >= 61
        log, trace = traced(binary, directory, (BACK, 7), **{'card.trace.reads': '1'})
        # Look-ahead's last index descriptor reaches the read limit with no stall.
        path = f'/newt-sd/{index.relative_to(directory / "card").as_posix()}'
        assert trace[-130:] == [f'open {path}'] + [f'read {path}'] * 128 + [f'close {path}']
        assert_open(log)
        assert index.exists() and index.read_bytes() == expected, PRESERVED
        print(f'PASS look-ahead preserves a {blocks}-block index after exhausting its read limit')


def look_ahead_damage(binary):
    with tempfile.TemporaryDirectory(prefix='newt-index-look-ahead-damage-') as tmp:
        directory = Path(tmp)
        index, expected = seed_styles(binary, directory, 12, extra_members=550)
        seed = directory / 'seed-card' / index.relative_to(directory / 'card')
        damaged = bytearray(expected)
        # The first page uses the header, spine and selected members. Only
        # look-ahead's full envelope check reads this unused member block.
        damaged[2 * 4096 + 64] ^= 1
        seed.write_bytes(damaged)
        log, _ = traced(binary, directory, (BACK, 7))
        assert_open(log)
        assert INDEX_OUTCOME.findall(log) == ['0'], 'the index header did not hit'
        assert not index.exists(), LOOK_AHEAD_DAMAGE
        assert INDEX_OUTCOME.findall(reopened(binary, directory)) == ['1']
        assert index.read_bytes() == expected
        print('PASS look-ahead detects a damaged block and the next open rebuilds')


def same_boot_reopen(binary):
    with tempfile.TemporaryDirectory(prefix='newt-index-reopen-') as tmp:
        directory = Path(tmp)
        _, _, _, load, jump, _ = jump_setup(binary, directory)
        expected, _ = traced(binary, directory, jump)
        fault = stall_read(load, 0)
        home, _ = traced(binary, directory, load + (BACK,), **fault)
        assert screen_of(home) == HOME, 'Back did not leave the notice'
        log, _ = traced(binary, directory, load + (BACK, BACK) + jump[2:], **fault)
        assert INDEX_OUTCOME.findall(log) == ['0', '0'], 'same-boot open did not reuse the index'
        assert diag_of(log) == diag_of(expected), 'same-boot Contents and jump failed'
        print('PASS same-boot reopen reuses the index and Contents works')


def control(edits, run_case, witness, *, dependencies=()):
    mutant = rust_preview.control(edits, optimize=bool(dependencies), dependencies=dependencies)
    try:
        run_case(mutant)
    except AssertionError as error:
        if str(error) != witness:
            raise
        print(f'PASS control: {error}')
    else:
        raise AssertionError(f'control did not fail: {witness}')


def main():
    binary = rust_preview.FIRMWARE if len(sys.argv) == 2 else rust_preview.build()
    stalled_reads(binary)
    for fault in ('fast native error', 'late native error', 'late corrupt block', 'late short read',
                  'slow seek error', 'native cancelled', 'invalid member'):
        persistent_read_failure(binary, fault)
    stylesheet_reads(binary)
    opening_reads(binary)
    look_ahead_stall(binary)
    # This read returns in time, but the clock passes the deadline before
    # the checked scope exits. A 3500 ms stall already fails inside the read.
    finish_stall = lambda b: look_ahead_stall(b, skips=(5,), delay=2998)
    finish_stall(binary)
    look_ahead_close_press(binary)
    look_ahead_read_limit(binary)
    look_ahead_damage(binary)
    same_boot_reopen(binary)
    if negative_controls(__file__):
        control([('reader_pages.rs', INVALIDATE, 'self.0.invalidate_index(digest)')], stalled_reads, PRESERVED)
        control([('reader_pages.rs', INVALIDATE, '{ let _ = digest; false }')],
                lambda binary: persistent_read_failure(binary, 'late native error'), REMOVED)

        port = 'native-storage/src/port.rs'
        scope = 'native-storage/src/chapter_cache_read_scope.rs'
        cache = 'native-storage/src/chapter_cache.rs'
        finish = (cache, 'self.file.settle(timely && fresh)', 'timely && fresh')
        control([], lambda b: look_ahead_stall(b, skips=(0,)), LOOK_AHEAD_CLOSED,
                dependencies=[(cache, 'if !self.envelope_route(&mut route, true) {\n            return false;',
                               'if !self.envelope_route(&mut route, true) {\n            return self.invalid_payload();'),
                              finish])
        control([], finish_stall, LOOK_AHEAD_CLOSED, dependencies=[finish])
        control([], lambda b: look_ahead_read_limit(b, seed_binary=binary), PRESERVED,
                dependencies=[(cache, 'self.file.settle(read)', 'read')])
        control([], look_ahead_damage, LOOK_AHEAD_DAMAGE,
                dependencies=[(cache, 'if u32::from_le_bytes(entry) != checked_block {\n                return self.invalid_payload();',
                               'if u32::from_le_bytes(entry) != checked_block {\n                return false;')])
        control([], same_boot_reopen, 'same-boot open did not reuse the index',
                dependencies=[(scope, 'if !opening && self.file.port.state.index_read == IndexRead::Unavailable',
                               'if self.file.port.state.index_read == IndexRead::Unavailable')])
        control([], same_boot_reopen, 'same-boot Contents and jump failed',
                dependencies=[(scope, 'self.file.port.state.index_read = if opening { IndexRead::Idle } else { IndexRead::Reading };',
                               'if !opening { self.file.port.state.index_read = IndexRead::Reading; }')])
        control([], lambda b: persistent_read_failure(b, 'slow seek error'), REMOVED,
                dependencies=[(port, 'if !self.settle(seek == Ok(u64::from(offset))) {\n                self.port.state.index_read.fault();',
                               'if !self.settle(seek == Ok(u64::from(offset))) {')])
        control([], lambda b: persistent_read_failure(b, 'invalid member'), REMOVED,
                dependencies=[('native-storage/src/chapter_cache.rs',
                               '*state = if timely { IndexRead::Idle } else { IndexRead::Spare };',
                               '*state = IndexRead::Spare;')])


if __name__ == '__main__':
    main()
