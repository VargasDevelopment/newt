#!/usr/bin/env python3
"""Run Contents and chapter jumps over a generated book with stalled index reads."""
from pathlib import Path
import re
import sys
import tempfile

from preview_reader_cancel_test import (
    BACK, CONFIRM, READER, diag_of, jump_setup, run, rust_preview, screen_of,
)
from gate_tier import negative_controls

INDEX_PATH = '/Cache/Index/'
INDEX_OUTCOME = re.compile(r'Reader index: outcome=(\d+) ')
PRESERVED = 'index bytes changed or disappeared'
EXPIRED_AS_DAMAGE = (
    'reader_pages.rs',
    'self.0.access().query_index(name,digest,opening,scratch,source_live,read)',
    'self.0.access().query_index(name,digest,opening,scratch,source_live,read)\n'
    '            .map_err(|status| if status == Status::CacheReadExpired { Status::Damaged } else { status })',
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

        for error, fault in [
            ('cancelled read', {'card.back': INDEX_PATH}),
            ('read error', {'store.refuse': f'card-read:/newt-sd/Newt{INDEX_PATH}'}),
        ]:
            after_press = str(len(load))
            traced(binary, directory, load, **{
                'card.after_press': after_press, 'store.refuse.after': after_press, **fault,
            })
            assert index.exists() and index.read_bytes() == expected, f'{error}: {PRESERVED}'
            print(f'PASS {error}: index preserved')


def main():
    binary = rust_preview.FIRMWARE if len(sys.argv) == 2 else rust_preview.build()
    stalled_reads(binary)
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


if __name__ == '__main__':
    main()
