#!/usr/bin/env python3
"""Refused optional records wait until another press or checkpoint (#231)."""
from pathlib import Path
import sys
from subprocess import TimeoutExpired
import tempfile

from preview_reader_cancel_test import (
    BACK, CONFIRM, HOME, QUEUED, READER, RIGHT, diag_of, run, rust_preview, screen_of, seed,
)
from preview_reader_record_fault_test import seeded_record, trace
from gate_tier import negative_controls

WAIT_MINUTE = 7


def attempts(directory):
    path = directory / 'card-trace.txt'
    if not path.exists():
        return 0
    return sum(row.startswith('open ') and row.endswith('.tmp') for row in trace(directory))


def title_retry(binary, operation, *, baseline=None, full=True):
    with tempfile.TemporaryDirectory(prefix='newt-title-retry-') as tmp:
        directory = Path(tmp)
        seed(baseline or binary, directory, 'healthy', 0)
        record, live = seeded_record(directory, '*.ntsm')
        record.unlink()
        target = f'/newt-sd/{record.relative_to(directory / "seed-card")}.'
        faults = {'card.trace': record.name, 'store.refuse': f'{operation}:{target}'}

        cases = [((BACK,), READER, 1)]
        if full:
            cases += [
                ((BACK, CONFIRM), READER, 2),
                ((BACK, WAIT_MINUTE), READER, 2),
                # A cache hit keeps the new displayed page pinned.
                ((BACK, RIGHT), READER, 1),
                # Leaving a pinned page skips the title, as a quiet pass does.
                ((BACK, RIGHT, BACK), HOME, 1),
                ((BACK, CONFIRM, QUEUED, BACK, QUEUED, BACK), HOME, 2),
            ]
        else:
            # Reach the preview's simulated settle limit quickly if the control spins.
            faults.update({'card.slow': record.name + '.', 'card.slow.operation': 'card-fstat',
                           'card.slow.every': '1', 'card.slow.ms': '3000'})
        for keys, screen, expected in cases:
            (directory / 'card-trace.txt').unlink(missing_ok=True)
            try:
                log = run(binary, directory, keys, faults)
            except (RuntimeError, TimeoutExpired) as error:
                if (isinstance(error, TimeoutExpired) or 'unsettled' in str(error)) and attempts(directory) > expected:
                    return 'title publication retried continuously between input events'
                raise
            assert screen_of(log) == screen, log
            if RIGHT in keys and screen == READER:
                assert int(diag_of(log)['actual_character']) > 0, log
            actual = attempts(directory)
            if actual != expected:
                return f'{operation} after keys {keys} attempted {actual} title writes (expected {expected})'
            assert not live.exists(), live

        log = run(binary, directory, (BACK,), {'card.trace': ''})
        assert screen_of(log) == READER and live.read_bytes()[:8] == b'NTSM0001', log


def unreadable_title(binary):
    with tempfile.TemporaryDirectory(prefix='newt-title-read-retry-') as tmp:
        directory = Path(tmp)
        seed(binary, directory, 'healthy', 0)
        record, live = seeded_record(directory, '*.ntsm')
        target = f'/newt-sd/{record.relative_to(directory / "seed-card")}$'
        log = run(binary, directory, (BACK, RIGHT, BACK), {
            'card.trace': record.name, 'store.refuse': f'card-read:{target}',
        })
        assert screen_of(log) == HOME, log
        assert live.read_bytes() == record.read_bytes() and attempts(directory) == 0, trace(directory)


def metadata_refusal(binary):
    with tempfile.TemporaryDirectory(prefix='newt-metadata-retry-') as tmp:
        directory = Path(tmp)
        seed(binary, directory, 'healthy', 0)
        record, _ = seeded_record(directory, '*.ntpe')
        record.unlink()
        target = f'/newt-sd/{record.relative_to(directory / "seed-card")}.'
        log = run(binary, directory, (BACK, RIGHT, WAIT_MINUTE, BACK), {
            'card.trace': record.name, 'store.refuse': f'card-write:{target}',
        })
        assert screen_of(log) == HOME, log
        assert 1 <= attempts(directory) <= 3, trace(directory)


def main():
    binary = rust_preview.FIRMWARE if len(sys.argv) == 2 else rust_preview.build()
    for operation in ('card-write', 'card-read'):
        if problem := title_retry(binary, operation):
            raise SystemExit(f'FAIL: {problem}')
    unreadable_title(binary)
    metadata_refusal(binary)
    print('PASS refused title writes and read-backs settle and retry at natural points')

    if negative_controls(__file__):
        broken = rust_preview.control([(
            'reader_verification_control.rs',
            'self.set(if published { Self::TITLE_PUBLISHED } else { Self::TITLE_WAITING }, true);',
            'self.set(Self::TITLE_PUBLISHED, published);',
        )], optimize=False)
        problem = title_retry(broken, 'card-write', baseline=binary, full=False)
        assert problem and 'retried continuously' in problem, problem
        print(f'PASS retry control: {problem}')


if __name__ == '__main__':
    main()
