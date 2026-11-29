#!/usr/bin/env python3
"""Preserve the stored book index when a checked reader query runs out of time."""
from pathlib import Path
import re
import shutil
import struct
import sys
import tempfile

from preview_reader_cancel_test import (
    BACK, CONFIRM, HOME, READER, RIGHT, TO_CONTENTS, diag_of, jump_setup,
    page_turn_fixtures, preview_driver, run, rust_preview, screen_of,
)
from gate_tier import negative_controls

INDEX_PATH = '/Cache/Index/'
INDEX_OUTCOME = re.compile(r'Reader index: outcome=(\d+) ')
PRESERVED = 'index bytes changed or disappeared'
REMOVED = 'failed index read left the bad index in place'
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
        else:
            marker = 'read-eio '
            options = {'card.read.eio': index.name, 'card.read.eio.offset': offset,
                       'card.read.eio.ms': '3500' if fault == 'late native error' else ''}
        log, trace = traced(binary, directory, (BACK,), from_seed=False, **options)
        assert INDEX_OUTCOME.findall(log) == ['0'], 'the index header did not hit'
        assert any(row.startswith(marker) for row in trace), 'the later block did not fail'
        assert diag_of(log).get('reader_open') == '0'
        assert not index.exists(), REMOVED

        # The persistent failure was on the old file. Let its replacement be read.
        clear = {'card.read.eio': ''}
        log, _ = traced(binary, directory, (), from_seed=False, **clear)
        if diag_of(log).get('reader_open') != '1':
            log, _ = traced(binary, directory, (BACK,), from_seed=False, **clear)
        assert_open(log)
        assert INDEX_OUTCOME.findall(log) == ['1']
        assert index.read_bytes() == expected
        print(f'PASS {fault}: the next open rebuilt the index')


def seed_styles(binary, directory, count):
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
    (books / 'generated.epub').write_bytes(fixture._build_epub(
        'index-css', 'Generated EPUB', chapters, [('style.css', 'text/css', fixture.STYLE_CSS)],
        toc_entries=[chapters[0][:2], chapters[-1][:2]]))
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


def control(edit, run_case, witness):
    mutant = rust_preview.control([('reader_pages.rs', INVALIDATE, edit)], optimize=False)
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
    for fault in ('fast native error', 'late native error', 'late corrupt block', 'late short read'):
        persistent_read_failure(binary, fault)
    stylesheet_reads(binary)
    opening_reads(binary)
    if negative_controls(__file__):
        control('self.0.invalidate_index(digest)', stalled_reads, PRESERVED)
        control('{ let _ = digest; false }',
                lambda binary: persistent_read_failure(binary, 'late native error'), REMOVED)


if __name__ == '__main__':
    main()
