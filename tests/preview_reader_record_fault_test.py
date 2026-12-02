#!/usr/bin/env python3
"""Optional reader records survive unreadable storage (#267)."""
from pathlib import Path
import struct
import sys
import tempfile
import zlib

from preview_reader_cancel_test import BACK, READER, RIGHT, run, rust_preview, screen_of, seed
from gate_tier import negative_controls


def seeded_record(directory, pattern):
    record, = (directory / 'seed-card/Newt/Cache').rglob(pattern)
    live = directory / 'card' / record.relative_to(directory / 'seed-card')
    return record, live


def trace(directory):
    return (directory / 'card-trace.txt').read_text().splitlines()


def wrote_temporary(directory):
    return any(row.startswith('open ') and row.endswith('.tmp') for row in trace(directory))


def title_record(binary, offset=72, *, baseline=None):
    with tempfile.TemporaryDirectory(prefix='newt-title-record-') as tmp:
        directory = Path(tmp)
        seed(baseline or binary, directory, 'healthy', 0)
        record, live = seeded_record(directory, '*.ntsm')

        # Use the actual book binding and add a complete count table.
        payload = bytearray(record.read_bytes()[:328])
        assert payload[:8] == b'NTSM0001'
        struct.pack_into('<I', payload, 12, 2)
        payload.extend(struct.pack('<II', 3000, 4000))
        complete = payload + struct.pack('<II4s', zlib.crc32(payload), len(payload), b'NTCC')
        record.write_bytes(complete)

        log = run(binary, directory, (BACK,), {
            'card.trace': record.name, 'card.slow': record.name,
            'card.slow.offset': str(offset), 'card.slow.press': '1',
            'card.slow.ms': '0', 'card.slow.eio': '1',
        })
        assert screen_of(log) == READER, log
        assert any(row.startswith('read-eio ') for row in trace(directory)), trace(directory)
        if live.read_bytes() != complete or wrote_temporary(directory):
            return 'unreadable title record was replaced'

        # The same publisher repairs an invalid payload and fills a missing one.
        for data in (b'bad record', None):
            if data is None:
                record.unlink()
            else:
                record.write_bytes(data)
            log = run(binary, directory, (BACK,), {'card.trace': ''})
            assert screen_of(log) == READER, log
            restored = live.read_bytes()
            assert restored[:8] == b'NTSM0001' and len(restored) == 340, restored


def neighbouring_record(binary, pattern, *, baseline=None):
    with tempfile.TemporaryDirectory(prefix='newt-reader-record-') as tmp:
        directory = Path(tmp)
        seed(baseline or binary, directory, 'healthy', 1)
        record, live = seeded_record(directory, pattern)
        before = record.read_bytes()
        reader_can_open = pattern != '*.receipt'
        log = run(binary, directory, (BACK, RIGHT, BACK) if reader_can_open else (BACK,), {
            'card.trace': record.name, 'card.trace.reads': '1',
            'store.refuse': f'card-read:/newt-sd/{record.relative_to(directory / "seed-card")}$',
        })
        assert any(row.startswith('read ') for row in trace(directory)), trace(directory)
        if live.read_bytes() != before or wrote_temporary(directory):
            return f'unreadable {pattern} was replaced'
        log = run(binary, directory, (BACK,))
        assert screen_of(log) == READER, log


def main():
    binary = rust_preview.FIRMWARE if len(sys.argv) == 2 else rust_preview.build()
    for offset in (0, 16, 72, 328):
        if problem := title_record(binary, offset):
            raise SystemExit(f'FAIL offset {offset}: {problem}')
    for pattern in ('*.ntpe', '*.source-hints', '*.receipt'):
        if problem := neighbouring_record(binary, pattern):
            raise SystemExit(f'FAIL: {problem}')
    print('PASS unreadable titles, estimates, source hints and receipts are preserved')
    if not negative_controls(__file__):
        return

    controls = (
        ('reader_image_metadata.rs', 'Err(MissingOrInvalid) => ReaderSemanticMetadata::save',
         'Err(MissingOrInvalid | Unreadable) => ReaderSemanticMetadata::save',
         lambda broken: title_record(broken, baseline=binary)),
        ('reader_metadata/estimate.rs', 'Err(Unreadable) => return false,\n        Ok(_) | Err(MissingOrInvalid)',
         'Ok(_) | Err(MissingOrInvalid | Unreadable)',
         lambda broken: neighbouring_record(broken, '*.ntpe', baseline=binary)),
        ('reader_image_hints.rs', 'Err(Unreadable) => {}\n            Ok(_) | Err(MissingOrInvalid)',
         'Ok(_) | Err(MissingOrInvalid | Unreadable)',
         lambda broken: neighbouring_record(broken, '*.source-hints', baseline=binary)),
    )
    for file, original, changed, case in controls:
        edits = [(file, original, changed)]
        if file == 'reader_image_metadata.rs':
            edits.append((file, '''                Err(Unreadable) => {
                    pages.0.access().release_for_admission();
                    return Some(false);
                }
''', ''))
        result = case(rust_preview.control(edits, optimize=False))
        assert result and 'was replaced' in result, (file, result)
        print(f'PASS control {file}: {result}')

    broken = rust_preview.control([], optimize=False, dependencies=[(
        'phased-reader/src/imported_revision/select.rs',
        'Err(MissingOrInvalid) => false,\n                Err(Unreadable) => return None,',
        'Err(MissingOrInvalid | Unreadable) => false,',
    )])
    result = neighbouring_record(broken, '*.receipt', baseline=binary)
    assert result and 'was replaced' in result, result
    print(f'PASS receipt selection control: {result}')


if __name__ == '__main__':
    main()
