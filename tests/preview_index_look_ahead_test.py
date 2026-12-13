#!/usr/bin/env python3
"""Keep interrupted look-ahead from invalidating an index or closing the reader."""
from pathlib import Path
import re
import shutil
import struct
import sys
import tempfile
import zipfile

from preview_index_budget_test import (
    BACK, CONFIRM, INDEX_OUTCOME, INDEX_PATH, PRESERVED, RIGHT, TO_CONTENTS,
    assert_open, control, diag_of, negative_controls, rust_preview,
    seed_styles, stall_read, traced,
)
from preview_reader_cancel_test import LEFT

LOOK_AHEAD_CLOSED = 'look-ahead expiry disrupted the reader'
LOOK_AHEAD_DAMAGE = 'look-ahead removed the index'
LARGE_INDEX = 'look-ahead did not prepare the next chapter from a large index'
PREPARED = re.compile(r'PC finish: at=\d+ status=(\d+) interrupted=(\d+)')
NEXT = re.compile(r'PC start: at=\d+ from=\d+ next=1\b')


# Look-ahead's index queries make eight reads across three scopes: a stall at each one.
def look_ahead_stall(binary, *, skips=range(8), delay=3500):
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
                assert diag_of(log).get('reader_open') == '1' and INDEX_OUTCOME.findall(log) == ['0'], LOOK_AHEAD_CLOSED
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


def look_ahead_large_index(binary, *, blocks=(61, 62, 110)):
    # The seed index payload is 1,120 bytes; each extra member adds a 32-byte record.
    for want in blocks:
        with tempfile.TemporaryDirectory(prefix='newt-index-look-ahead-large-') as tmp:
            directory = Path(tmp)
            extra = -(-((want - 1) * 4096 + 1 - 1120) // 32)
            index, expected = seed_styles(binary, directory, 12, extra_members=extra)
            got, = struct.unpack_from('<I', expected, len(expected) - 64 + 16)
            assert got == want, f'{got} blocks, not {want}'
            log, _ = traced(binary, directory, (BACK, 7))
            prepared = PREPARED.findall(log)
            assert NEXT.search(log) and prepared and all(status == '0' for status, _ in prepared), LARGE_INDEX
            assert_open(log)
            assert index.exists() and index.read_bytes() == expected, PRESERVED
            print(f'PASS look-ahead prepares the next chapter from a {want}-block index')


def look_ahead_damage(binary):
    with tempfile.TemporaryDirectory(prefix='newt-index-look-ahead-damage-') as tmp:
        directory = Path(tmp)
        index, expected = seed_styles(binary, directory, 12, extra_members=550)
        # Park on chapter 11's last page with no page caches, so look-ahead
        # prepares chapter 12, the only chapter with a stylesheet.
        traced(binary, directory, (BACK,) + TO_CONTENTS + (RIGHT, CONFIRM, LEFT, 7, BACK))
        shutil.rmtree(directory / 'card/Newt/Cache/Pages')
        # Opening chapter 11 does not read the block holding the stylesheet's
        # record. Only look-ahead's style lookup for chapter 12 reads it.
        with zipfile.ZipFile(directory / 'card/Newt/Books/generated.epub') as book:
            local = {i.filename.rsplit('/', 1)[-1]: i.header_offset for i in book.infolist()}
        members, = struct.unpack_from('<I', expected, 44)
        records = {struct.unpack_from('<I', expected, at + 8)[0]: at
                   for at in range(384, 384 + 32 * members, 32)}
        at = records[local['style.css']]
        assert at // 4096 not in (0, *(records[local[name]] // 4096 for name in ('c10.xhtml', 'c11.xhtml', 'nav.xhtml')))
        damaged = bytearray(expected)
        damaged[at + 8] ^= 1
        index.write_bytes(damaged)
        log, _ = traced(binary, directory, (BACK, 7), from_seed=False)
        assert_open(log)
        assert diag_of(log)['actual_spine'] == '10'
        assert index.exists() and index.read_bytes() == damaged, LOOK_AHEAD_DAMAGE
        assert NEXT.search(log) and PREPARED.findall(log)[-1][0] != '0', 'look-ahead did not read the damaged block'
        assert INDEX_OUTCOME.findall(log) == ['0'], 'plain open ran the index builder'
        # Turning into chapter 12 reads the stylesheet in the foreground.
        log, _ = traced(binary, directory, (BACK, RIGHT), from_seed=False)
        assert_open(log)
        assert INDEX_OUTCOME.findall(log) == ['0', '1']
        assert index.read_bytes() == expected
        print('PASS look-ahead preserves the index until a foreground turn proves damage')


def look_ahead_finish_stall(binary):
    # The preview advances a fake clock. This read (the envelope directory)
    # returns in time, but the next polls pass the deadline before the scope exits.
    look_ahead_stall(binary, skips=(2,), delay=2998)


def main():
    binary = rust_preview.FIRMWARE if len(sys.argv) == 2 else rust_preview.build()
    look_ahead_stall(binary)
    look_ahead_finish_stall(binary)
    look_ahead_close_press(binary)
    look_ahead_large_index(binary)
    look_ahead_damage(binary)
    if negative_controls(__file__):
        cache = 'native-storage/src/chapter_cache.rs'
        producer = ('phased-reader/src/producer_store.rs',
                    'fn invalidate_index(&mut self, _: &[u8; 32]) -> bool { false }',
                    'fn invalidate_index(&mut self, digest: &[u8; 32]) -> bool { '
                    'self.state.used == 0 && self.cancellation.checkpoint() && self.base.invalidate_index(digest) }')
        finish = (cache, 'self.file.settle(timely && fresh)', 'timely && fresh')
        control([], lambda b: look_ahead_stall(b, skips=(0,)), LOOK_AHEAD_CLOSED,
                dependencies=[producer, (cache, '        if !self.envelope_route(&mut route) {\n            return false;\n        }\n        let mut manifest',
                                         '        if !self.envelope_route(&mut route) {\n            return self.invalid_payload();\n        }\n        let mut manifest'),
                              finish])
        control([], look_ahead_finish_stall, LOOK_AHEAD_CLOSED, dependencies=[producer, finish])
        control([], lambda b: look_ahead_large_index(b, blocks=(61,)), LARGE_INDEX,
                dependencies=[(cache, 'if complete || (page && self.file.producing()) {',
                               'if complete || self.file.producing() {')])
        control([], look_ahead_damage, LOOK_AHEAD_DAMAGE, dependencies=[producer])


if __name__ == '__main__':
    main()
