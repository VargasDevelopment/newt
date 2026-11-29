#!/usr/bin/env python3
"""Run Contents and chapter jumps over a generated book with stalled index reads."""
from pathlib import Path
import re
import shutil
import struct
import sys
import tempfile

from preview_reader_cancel_test import (
    BACK, CONFIRM, READER, RIGHT, TO_CHAPTER_END, TO_CONTENTS,
    diag_of, jump_setup, page_turn_fixtures, preview_driver, run, rust_preview, screen_of, seed,
)
from gate_tier import negative_controls

INDEX_PATH = '/Cache/Index/'
INDEX_OUTCOME = re.compile(r'Reader index: outcome=(\d+) ')
CACHED_UNFINISHED = 'stylesheet expiry published a target page cache'
WAIT_MINUTE = 7
CACHE_READ_EXPIRED = 14  # Status in the producer trace
STYLE_FALLBACK = (
    'phased-reader/src/styles.rs',
    '                Err(error) if crate::reader::optional_read_failed(error) => {\n'
    '                    handler.out.clear();\n'
    '                    handler.arena.release(mark);\n'
    '                    return error;\n'
    '                }\n',
    '',
)
REMOVED = 'persistent index read failure left the bad index in place'
PRESERVED = 'index bytes changed or disappeared'
EXPIRED_AS_DAMAGE = (
    'reader_pages.rs',
    'self.0.access().query_index(name,digest,opening,scratch,source_live,read)',
    'self.0.access().query_index(name,digest,opening,scratch,source_live,read)\n'
    '            .map_err(|status| if status == Status::CacheReadExpired { Status::Damaged } else { status })',
)

KEEP_UNREADABLE = (
    'reader_pages.rs',
    'self.0.invalidate_index(digest) }',
    '{ let _ = digest; false } }',
)


def traced(binary, directory, keys, *, from_seed=True, **faults):
    trace = directory / 'card-trace.txt'
    trace.unlink(missing_ok=True)
    log = run(binary, directory, keys, {'card.trace': INDEX_PATH, **faults}, from_seed=from_seed)
    return log, trace.read_text().splitlines() if trace.exists() else []


def assert_open(log):
    assert screen_of(log) == READER and diag_of(log).get('reader_open') == '1', diag_of(log)


def stalled_reads(binary, *, control=False):
    with tempfile.TemporaryDirectory(prefix='newt-index-budget-') as tmp:
        directory = Path(tmp)
        _, _, page, load, jump, _ = jump_setup(binary, directory)
        seed_index, = (directory / 'seed-card/Newt/Cache/Index').glob('*.IDX')
        expected = seed_index.read_bytes()
        index = directory / 'card' / seed_index.relative_to(directory / 'seed-card')
        for action, keys in [('Contents', load), ('chapter jump', jump)]:
            trace_reads = {'card.trace.reads': '1'}
            _, before = traced(binary, directory, keys[:-1], **trace_reads)
            clean, after = traced(binary, directory, keys, **trace_reads)
            clean_frame = (directory / 'frame.pbm').read_bytes()
            reads = sum(line.startswith('read ') for line in after[len(before):])
            assert reads > 0, f'{action} did not read the index'
            for skip in range(reads):
                label = f'{action}, index read {skip + 1}/{reads}'
                stall = {'card.slow': INDEX_PATH, 'card.after_press': str(len(keys)),
                         'card.slow.ms': '3500', 'card.slow.skip': str(skip)}
                log, trace = traced(binary, directory, keys, **stall)
                faults = [i for i, row in enumerate(trace) if row.startswith('stall ')]
                assert len(faults) == 1, f'{label}: expected one stall'
                assert index.exists() and index.read_bytes() == expected, f'{label}: {PRESERVED}'
                if control:
                    return
                at, = faults
                assert trace[at + 1] == trace[at].replace('stall ', 'close ', 1), (
                    f'{label}: descriptor remained open after expiry')
                assert_open(log)
                assert [diag_of(log)[field] for field in ('actual_spine', 'actual_character')] == page
                if keys == load:
                    # The existing bounded paint retry fills Contents on the same press.
                    assert (directory / 'frame.pbm').read_bytes() == clean_frame, label
                else:
                    retry, _ = traced(binary, directory, keys + (CONFIRM,), **stall)
                    assert_open(retry)
                    assert diag_of(retry) == diag_of(clean), f'{label}: the next Select did not jump'
                cold, _ = traced(binary, directory, (), from_seed=False)
                if diag_of(cold).get('reader_open') != '1':
                    cold, _ = traced(binary, directory, (BACK,), from_seed=False)
                assert_open(cold)
                assert INDEX_OUTCOME.findall(cold) == ['0'], f'{label}: next open rebuilt the index'
                assert index.read_bytes() == expected, f'{label}: {PRESERVED} after reopen'
            print(f'PASS {action}: {reads} stalled reads keep the index and leave reading available')

        traced(binary, directory, load, **{
            'card.after_press': str(len(load)), 'card.back': INDEX_PATH,
        })
        assert index.exists() and index.read_bytes() == expected, f'cancelled read: {PRESERVED}'
        print('PASS cancelled read: index preserved')


def persistent_read_failure(binary):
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
        log, trace = traced(binary, directory, (BACK,), from_seed=False, **{
            'card.read.eio': index.name, 'card.read.eio.offset': str(block * 4096),
        })
        assert INDEX_OUTCOME.findall(log) == ['0'], 'the index header did not hit'
        assert any(row.startswith('read-eio ') for row in trace), 'the later block did not fail'
        assert diag_of(log).get('reader_open') == '0'
        assert not index.exists(), REMOVED

        # The fault belongs to the old file. A fresh index can be read.
        log, _ = traced(binary, directory, (BACK,), from_seed=False, **{'card.read.eio': ''})
        assert_open(log)
        assert INDEX_OUTCOME.findall(log) == ['1'], 'the next open did not rebuild'
        assert index.read_bytes() == expected
        print('PASS persistent index read failure: the next open rebuilt the index')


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
        trace_reads = {'card.trace.reads': '1'}
        _, before = traced(binary, directory, jump[:-1], **trace_reads)
        earlier = page_caches(directory)
        clean, after = traced(binary, directory, jump, **trace_reads)
        assert_open(clean)
        assert diag_of(clean)['actual_spine'] == '11', 'the styled chapter was not selected'
        target, = page_caches(directory) - earlier
        styled = (directory / 'frame.pbm').read_bytes()
        reads = sum(line.startswith('read ') for line in after[len(before):])
        # Three selection/TOC scopes precede the stylesheet envelope and block.
        assert reads == 8, 'the stylesheet read sequence changed'
        for skip in range(6, reads):
            stall = stall_read(jump, skip)
            log, trace = traced(binary, directory, jump + (WAIT_MINUTE,), **stall)
            assert sum(line.startswith('stall ') for line in trace) == 1
            assert target not in page_caches(directory), CACHED_UNFINISHED
            assert index.read_bytes() == expected, PRESERVED
            assert_open(log)
            assert diag_of(log)['actual_spine'] == '0', 'the unfinished jump moved the reader'
            retry, _ = traced(binary, directory, jump + (WAIT_MINUTE, CONFIRM), **stall)
            assert_open(retry)
            assert diag_of(retry)['actual_spine'] == '11', 'Select did not retry the jump'
            assert (directory / 'frame.pbm').read_bytes() == styled, 'retry did not restore the styled frame'
        print('PASS stylesheet reads: no target cache after idle, and Select retries with CSS')


def producer_read(binary):
    with tempfile.TemporaryDirectory(prefix='newt-index-prefetch-') as tmp:
        directory = Path(tmp)
        index, expected = seed_styles(binary, directory, 2)
        keys = (BACK, WAIT_MINUTE)
        traced(binary, directory, keys)
        complete = page_caches(directory)
        assert len(complete) == 2, 'prefetch did not cache both chapters without a fault'
        log, trace = traced(binary, directory, keys, **{
            **stall_read((BACK,), 0), 'card.slow.producer': '1',
        })
        assert sum(line.startswith('stall ') for line in trace) == 1
        attempts = re.findall(r'PC start: [^\n]* next=(\d+)\nPC finish: [^\n]* status=(\d+) ', log)
        assert ('1', str(CACHE_READ_EXPIRED)) in attempts, attempts
        published = page_caches(directory)
        assert len(published) == 1 and published < complete, 'the expired producer published a page'
        assert_open(log)
        assert index.read_bytes() == expected, PRESERVED
        print('PASS look-ahead: expired producer leaves no target page cache')


def turn_read(binary):
    with tempfile.TemporaryDirectory(prefix='newt-index-turn-') as tmp:
        directory = Path(tmp)
        seed(binary, directory, 'healthy', 0)
        log = run(binary, directory, TO_CHAPTER_END)
        previous = diag_of(log)
        keys = TO_CHAPTER_END + (RIGHT,)
        refuse_cache = {'store.refuse': 'card-read:/newt-sd/Newt/Cache/Pages/',
                        'store.refuse.after': str(len(keys))}
        log, trace = traced(binary, directory, keys, **{**stall_read(keys, 0), **refuse_cache})
        assert sum(line.startswith('stall ') for line in trace) == 1
        assert_open(log)
        assert diag_of(log) == previous, 'the unfinished turn did not keep the shown page'
        retry, _ = traced(binary, directory, keys + (RIGHT,), **{**stall_read(keys, 0), **refuse_cache})
        assert_open(retry)
        assert diag_of(retry)['actual_spine'] == '1', 'Next did not retry the chapter turn'
        print('PASS uncached chapter turn: the shown page stays open and Next retries')


def main():
    binary = rust_preview.FIRMWARE if len(sys.argv) == 2 else rust_preview.build()
    stalled_reads(binary)
    persistent_read_failure(binary)
    stylesheet_reads(binary)
    producer_read(binary)
    turn_read(binary)
    if negative_controls(__file__):
        mutant = rust_preview.control([EXPIRED_AS_DAMAGE], optimize=False)
        try:
            stalled_reads(mutant, control=True)
        except AssertionError as error:
            if PRESERVED not in str(error):
                raise
            print(f'PASS control expiry-as-damage: {error}')
        else:
            raise AssertionError('expiry-as-damage control did not fail')
        mutant = rust_preview.control([KEEP_UNREADABLE], optimize=False)
        try:
            persistent_read_failure(mutant)
        except AssertionError as error:
            if str(error) != REMOVED:
                raise
            print(f'PASS control keep-unreadable-index: {error}')
        else:
            raise AssertionError('keep-unreadable-index control did not fail')
        mutant = rust_preview.control((), optimize=False, dependency_edit=STYLE_FALLBACK)
        try:
            stylesheet_reads(mutant)
        except AssertionError as error:
            if str(error) != CACHED_UNFINISHED:
                raise
            print(f'PASS control stylesheet-fallback: {error}')
        else:
            raise AssertionError('stylesheet fallback control did not fail')


if __name__ == '__main__':
    main()
