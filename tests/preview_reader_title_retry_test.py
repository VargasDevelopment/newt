#!/usr/bin/env python3
"""Refused optional records and interrupted title lookups retry at idle."""
from pathlib import Path
import struct
import sys
from subprocess import TimeoutExpired
import tempfile
import zlib

from preview_reader_cancel_test import (
    BACK, CONFIRM, HOME, LEFT, QUEUED, READER, RIGHT, diag_of, run, rust_preview, screen_of, seed,
)
from preview_reader_record_fault_test import seeded_record, trace
from gate_tier import negative_controls

WAIT_MINUTE = 7


def attempts(directory):
    path = directory / 'card-trace.txt'
    if not path.exists():
        return 0
    return sum(row.startswith('open ') and row.endswith(('.STM', '.PTM')) for row in trace(directory))


def title_retry(binary, operation, *, baseline=None, full=True):
    with tempfile.TemporaryDirectory(prefix='newt-title-retry-') as tmp:
        directory = Path(tmp)
        seed(baseline or binary, directory, 'healthy', 0)
        record, live = seeded_record(directory, '*.NSM')
        record.unlink()
        temp_record = record.with_suffix('.STM')
        target = f'/newt-sd/{temp_record.relative_to(directory / "seed-card")}'
        faults = {'card.trace': record.stem, 'store.refuse': f'{operation}:{target}'}

        cases = [((BACK,), READER, 1)]
        if full:
            cases += [
                ((BACK, CONFIRM), READER, 2),
                ((BACK, WAIT_MINUTE), READER, 2),
                # A cache hit pins the title until the turned page's checkpoint.
                ((BACK, RIGHT), READER, 2),
                # Back after the checkpoint gets its own bounded retry.
                ((BACK, RIGHT, BACK), HOME, 3),
                ((BACK, CONFIRM, QUEUED, BACK, QUEUED, BACK), HOME, 2),
            ]
        else:
            # Reach the preview's simulated settle limit quickly if the control spins.
            faults.update({'card.slow': temp_record.name, 'card.slow.operation': 'card-fstat',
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
        record, live = seeded_record(directory, '*.NSM')
        target = f'/newt-sd/{record.relative_to(directory / "seed-card")}$'
        log = run(binary, directory, (BACK, RIGHT, BACK), {
            'card.trace': record.stem, 'store.refuse': f'card-read:{target}',
        })
        assert screen_of(log) == HOME, log
        assert live.read_bytes() == record.read_bytes() and attempts(directory) == 0, trace(directory)


def metadata_refusal(binary):
    with tempfile.TemporaryDirectory(prefix='newt-metadata-retry-') as tmp:
        directory = Path(tmp)
        seed(binary, directory, 'healthy', 0)
        record, _ = seeded_record(directory, '*.NPE')
        record.unlink()
        temp_record = record.with_suffix('.PTM')
        target = f'/newt-sd/{temp_record.relative_to(directory / "seed-card")}'
        log = run(binary, directory, (BACK, RIGHT, WAIT_MINUTE, BACK), {
            'card.trace': record.stem, 'store.refuse': f'card-write:{target}',
        })
        assert screen_of(log) == HOME, log
        assert 1 <= attempts(directory) <= 3, trace(directory)


def interrupted_lookup(binary, *, baseline=None, leave=False):
    with tempfile.TemporaryDirectory(prefix='newt-title-press-') as tmp:
        directory = Path(tmp)
        seed(baseline or binary, directory, 'healthy', 0)
        record, live = seeded_record(directory, '*.NSM')
        original = record.read_bytes()
        log = run(baseline or binary, directory, ())
        assert screen_of(log) == HOME, log
        expected_home = (directory / 'panel.bin').read_bytes()

        # A readable older title needs publication after a completed lookup.
        payload = bytearray(original[:-12])
        payload[72] = ord('X') if payload[72] != ord('X') else ord('Y')
        record.write_bytes(payload + struct.pack('<II4s', zlib.crc32(payload), len(payload), b'NTCC'))
        # Force Home to load the edited Meta title instead of hitting home.nhp.
        (directory / 'seed-card/Newt/Cache/home.nhp').unlink(missing_ok=True)
        log = run(baseline or binary, directory, ())
        assert screen_of(log) == HOME and (directory / 'panel.bin').read_bytes() != expected_home, log

        presses = (BACK,) if leave else (CONFIRM, RIGHT, LEFT)
        stops = 1 if leave or baseline else 2
        faults = {
            'card.trace': record.stem, 'card.trace.time': '1',
            'card.back': record.name, 'card.after_press': '1', 'card.back.count': str(stops),
            'card.button': ','.join(map(str, presses)),
            'card.slow': record.name, 'card.slow.every': '1', 'card.slow.ms': '100',
        }
        log = run(binary, directory, (BACK,), faults)
        rows = [(int(at), operation, path) for at, operation, path
                in (row.split(' ', 2) for row in trace(directory))]
        first = next(i for i, (_, op, _) in enumerate(rows) if op == 'inject')
        rows = rows[first:]
        injected = [at for at, op, _ in rows if op == 'inject']
        received = [at for at, op, _ in rows if op == 'physical']
        latency = received[0] - injected[0]
        if latency >= 100:
            return latency, f'press waited {latency} ms behind the title lookup'
        assert screen_of(log) == (HOME if leave else READER), log
        assert len(injected) == stops and len(received) == stops * len(presses), rows
        reads = [at for at, op, path in rows if op == 'open' and path.endswith('.NSM')]
        writes = [at for at, op, path in rows if op == 'open' and path.endswith('.STM')]
        assert len(reads) == stops and len(writes) == 1 and writes[0] >= reads[-1], rows
        for retry, last_press in zip(reads, received[len(presses) - 1::len(presses)]):
            assert retry - last_press >= 2000, rows
        assert live.read_bytes() == original, live

        # Boot with the new record and the same SD state as the original Home.
        record.write_bytes(live.read_bytes())
        log = run(binary, directory, (), {'card.trace': ''})
        assert screen_of(log) == HOME and (directory / 'panel.bin').read_bytes() == expected_home, log
        return latency, None


def main():
    binary = rust_preview.FIRMWARE if len(sys.argv) == 2 else rust_preview.build()
    for operation in ('card-write', 'card-read'):
        if problem := title_retry(binary, operation):
            raise SystemExit(f'FAIL: {problem}')
    unreadable_title(binary)
    metadata_refusal(binary)
    print('PASS refused title writes and read-backs settle and retry at natural points')

    for leave in (False, True):
        latency, problem = interrupted_lookup(binary, leave=leave)
        assert problem is None, problem
        screen = 'Home' if leave else 'reader'
        print(f'PASS title lookup yielded in {latency} simulated ms, retried on {screen}, and restored after cold boot')

    if negative_controls(__file__):
        broken = rust_preview.control([(
            'reader_verification_control.rs',
            'self.set(if published { Self::TITLE_PUBLISHED } else { Self::TITLE_WAITING }, true);',
            'self.set(Self::TITLE_PUBLISHED, published);',
        )], optimize=False)
        problem = title_retry(broken, 'card-write', baseline=binary, full=False)
        assert problem and 'retried continuously' in problem, problem
        print(f'PASS retry control: {problem}')
        broken = rust_preview.control([(
            'reader_image_metadata.rs', 'route.lend(&lookup, millis)', 'route.lend(&boot::NoCancel, millis)',
        )])
        _, problem = interrupted_lookup(broken, baseline=binary)
        assert problem and 'waited' in problem, problem
        print(f'PASS lookup control: {problem}')


if __name__ == '__main__':
    main()
