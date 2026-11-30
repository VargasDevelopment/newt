#!/usr/bin/env python3
"""Keep interrupted look-ahead from invalidating an index or closing the reader."""
from pathlib import Path
import struct
import sys
import tempfile

from preview_index_budget_test import (
    BACK, CONFIRM, INDEX_OUTCOME, INDEX_PATH, PRESERVED, RIGHT, TO_CONTENTS,
    assert_open, control, diag_of, negative_controls, reopened, rust_preview,
    seed_styles, stall_read, traced,
)

LOOK_AHEAD_CLOSED = 'look-ahead expiry disrupted the reader'
LOOK_AHEAD_DAMAGE = 'look-ahead removed the index'
READ_LIMIT = 'look-ahead exceeded the index read limit'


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


def look_ahead_read_limit(binary, *, seed_binary=None):
    with tempfile.TemporaryDirectory(prefix='newt-index-look-ahead-limit-') as tmp:
        directory = Path(tmp)
        index, expected = seed_styles(seed_binary or binary, directory, 12, extra_members=7750)
        blocks, = struct.unpack_from('<I', expected, len(expected) - 64 + 16)
        assert blocks >= 61
        log, trace = traced(binary, directory, (BACK, 7), **{'card.trace.reads': '1'})
        # Look-ahead's last index descriptor reaches the read limit with no stall.
        path = f'/newt-sd/{index.relative_to(directory / "card").as_posix()}'
        assert trace[-130:] == [f'open {path}'] + [f'read {path}'] * 128 + [f'close {path}'], READ_LIMIT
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
        log, _ = traced(binary, directory, (BACK, 7, RIGHT))
        assert_open(log)
        assert index.exists() and index.read_bytes() == damaged, LOOK_AHEAD_DAMAGE
        assert INDEX_OUTCOME.findall(log) == ['0'], 'plain turn ran the index builder'
        assert INDEX_OUTCOME.findall(reopened(binary, directory)) == ['0']
        assert index.read_bytes() == damaged
        jump = (BACK, 7) + TO_CONTENTS + (RIGHT, CONFIRM)
        log, _ = traced(binary, directory, jump)
        assert_open(log)
        assert diag_of(log)['actual_spine'] == '0'
        assert INDEX_OUTCOME.findall(log) == ['0', '1']
        assert index.read_bytes() == expected
        print('PASS look-ahead preserves the index until a foreground jump proves damage')


def look_ahead_finish_stall(binary):
    # The preview advances a fake clock. This read returns in time, but the
    # next polls pass the deadline before the scope exits.
    look_ahead_stall(binary, skips=(5,), delay=2998)


def main():
    binary = rust_preview.FIRMWARE if len(sys.argv) == 2 else rust_preview.build()
    look_ahead_stall(binary)
    look_ahead_finish_stall(binary)
    look_ahead_close_press(binary)
    look_ahead_read_limit(binary)
    look_ahead_damage(binary)
    if negative_controls(__file__):
        cache = 'native-storage/src/chapter_cache.rs'
        producer = ('phased-reader/src/producer_store.rs',
                    'fn invalidate_index(&mut self, _: &[u8; 32]) -> bool { false }',
                    'fn invalidate_index(&mut self, digest: &[u8; 32]) -> bool { '
                    'self.state.used == 0 && self.cancellation.checkpoint() && self.base.invalidate_index(digest) }')
        finish = (cache, 'self.file.settle(timely && fresh)', 'timely && fresh')
        control([], lambda b: look_ahead_stall(b, skips=(0,)), LOOK_AHEAD_CLOSED,
                dependencies=[producer, (cache, 'if !self.envelope_route(&mut route, true) {\n            return false;',
                                         'if !self.envelope_route(&mut route, true) {\n            return self.invalid_payload();'),
                              finish])
        control([], look_ahead_finish_stall, LOOK_AHEAD_CLOSED, dependencies=[producer, finish])
        control([], lambda b: look_ahead_read_limit(b, seed_binary=binary), PRESERVED,
                dependencies=[producer, (cache, 'self.file.settle(read)', 'read'),
                              ('native-storage/src/port.rs',
                               'self.port.state.index_read = IndexRead::Spare;',
                               'self.port.state.index_read = IndexRead::Reading;')])
        control([], lambda b: look_ahead_read_limit(b, seed_binary=binary), READ_LIMIT,
                dependencies=[('native-storage/src/chapter_cache.rs',
                               'pub const CACHE_READ_ATTEMPTS: u32 = 128;',
                               'pub const CACHE_READ_ATTEMPTS: u32 = 129;')])
        control([], look_ahead_damage, LOOK_AHEAD_DAMAGE, dependencies=[producer])


if __name__ == '__main__':
    main()
