#!/usr/bin/env python3
"""Warm source admission checks the path with one open and two stats.
Optional reader records survive unreadable storage (#267). An unreadable
receipt is rebuilt from the book only by the reader's own open, after one
complete hash of the book, once per book per boot, and the save keeps its
old bytes as .bak (#274)."""
from pathlib import Path
import re
import shutil
import struct
import sys
import tempfile
import zlib

from preview_reader_cancel_test import (BACK, POWER, READER, RIGHT, cold_boot, diag_of, run, rust_preview,
                                        screen_of, seed)
from gate_tier import negative_controls


def seeded_record(directory, pattern):
    record, = (directory / 'seed-card/Newt/Cache').rglob(pattern)
    live = directory / 'card' / record.relative_to(directory / 'seed-card')
    return record, live


def trace(directory):
    return (directory / 'card-trace.txt').read_text().splitlines()


TEMP_EXT_FOR = {'.NSM': '.STM', '.NPE': '.PTM', '.NCI': '.CTM', '.RCP': '.RTM', '.SHN': '.HTM'}


def wrote_temporary(directory, suffix=None):
    exts = (TEMP_EXT_FOR[suffix],) if suffix else tuple(TEMP_EXT_FOR.values())
    return any(row.startswith('open ') and row.endswith(exts) for row in trace(directory))


def title_record(binary, offset=328, *, skip=0, baseline=None):
    with tempfile.TemporaryDirectory(prefix='newt-title-record-') as tmp:
        directory = Path(tmp)
        seed(baseline or binary, directory, 'healthy', 0)
        record, live = seeded_record(directory, '*.NSM')

        # Use the actual book binding and add a complete count table.
        payload = bytearray(record.read_bytes()[:328])
        assert payload[:8] == b'NTSM0001'
        struct.pack_into('<I', payload, 12, 2)
        payload.extend(struct.pack('<II', 3000, 4000))
        complete = payload + struct.pack('<II4s', zlib.crc32(payload), len(payload), b'NTCC')
        record.write_bytes(complete)

        faults = {
            'card.trace': record.stem, 'card.slow': record.name,
            'card.slow.offset': str(offset), 'card.slow.press': '1',
            'card.slow.ms': '0', 'card.slow.eio': '1',
        }
        if skip:
            faults['card.slow.skip'] = str(skip)
        log = run(binary, directory, (BACK,), faults)
        assert screen_of(log) == READER, log
        assert any(row.startswith('read-eio ') for row in trace(directory)), trace(directory)
        if live.read_bytes() != complete or wrote_temporary(directory, '.NSM'):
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
        log = run(binary, directory, (BACK, RIGHT, BACK), {
            'card.trace': record.stem, 'card.trace.reads': '1',
            'store.refuse': f'card-read:/newt-sd/{record.relative_to(directory / "seed-card")}$',
        })
        assert any(row.startswith('read ') for row in trace(directory)), trace(directory)
        if live.read_bytes() != before or wrote_temporary(directory, record.suffix):
            return f'unreadable {pattern} was replaced'
        log = run(binary, directory, (BACK,))
        assert screen_of(log) == READER, log


def receipt_writes(directory):
    """How many new receipts this boot began."""
    return sum(row.startswith('open ') and row.endswith('.RTM') for row in trace(directory))


def bad_card(*files):
    """Every read of these files fails as a bad sector does, and the fault
    follows their bytes through a rename. Renames refuse an existing name,
    as FAT's do, so a save keeps the old copy as .bak."""
    return {'card.trace': '/newt-sd/', 'card.rename.fat': '1',
            'card.bad.inode': ','.join(str(path.stat().st_ino) for path in files)}


def wake(binary, directory, conf):
    """Wake from the last run's sleep with only `conf`'s faults and a new trace."""
    retained = (directory / 'retained.bin').read_bytes()
    (directory / 'card-trace.txt').unlink(missing_ok=True)
    cold_boot(directory, conf)
    (directory / 'retained.bin').write_bytes(retained)
    return rust_preview.run(binary, directory, (), 'deep-sleep')[1]


def receipt_case(binary, baseline, prefix, case):
    """Run `case` over a fresh copy of the seeded card, so it can name the
    copy's inodes before the run."""
    with tempfile.TemporaryDirectory(prefix=prefix) as tmp:
        directory = Path(tmp)
        saved = seed(baseline or binary, directory, 'healthy', 1)
        record, live = seeded_record(directory, '*.RCP')
        copy_seed_card(directory)
        return case(directory, saved, record.read_bytes(), live)


def copy_seed_card(directory):
    shutil.rmtree(directory / 'card')
    shutil.copytree(directory / 'seed-card', directory / 'card')


def receipt_rebuilt(binary, *, baseline=None):
    """Read rebuilds a receipt that never reads again from the book itself,
    keeps its old bytes as .bak and keeps the reading position."""
    def case(directory, saved, before, live):
        faults = bad_card(live)
        log = run(binary, directory, (BACK,), faults, from_seed=False)
        assert any(row.startswith('read-bad ') and row.endswith('.RCP') for row in trace(directory))
        got = diag_of(log)
        if got.get('reader_open') != '1':
            return f'unreadable receipt was not rebuilt (screen={screen_of(log)}, diag={got})'
        backup = live.with_suffix('.RBK')
        if not backup.exists() or backup.read_bytes() != before:
            return 'unreadable receipt was not kept as .bak'
        if receipt_writes(directory) != 1 or live.read_bytes()[:8] != b'NTRV0002':
            return 'no new receipt was written'
        if (got['current_book'], got['actual_spine'], got['actual_character']) != saved:
            return f'the rebuild moved the reading position {saved} ({got})'
        # The bad sector stays with .bak: a wake opens the book from the new receipt.
        run(binary, directory, (BACK, POWER), faults, from_seed=False)
        got = diag_of(wake(binary, directory, faults))
        if got.get('reader_open') != '1' or receipt_writes(directory):
            return f'the rebuilt receipt did not open the book after a wake ({got})'
    return receipt_case(binary, baseline, 'newt-receipt-rebuilt-', case)


def receipt_needs_whole_book(binary, *, baseline=None):
    """With the book unreadable too, the rebuild writes nothing and the book
    shows that it cannot open."""
    def case(directory, saved, before, live):
        books = sorted((directory / 'card/Newt/Books').glob('*.epub'))
        log = run(binary, directory, (BACK,), bad_card(live, *books), from_seed=False)
        rows = trace(directory)
        assert any(row.startswith('read-bad ') and '/Books/' in row for row in rows), rows
        if receipt_writes(directory) or live.read_bytes() != before or live.with_suffix('.RBK').exists():
            return 'receipt was written before a complete hash of the book'
        assert screen_of(log) == READER and diag_of(log).get('reader_open') == '0', log
    return receipt_case(binary, baseline, 'newt-receipt-book-', case)


def receipt_rebuilt_once(binary, *, baseline=None):
    """A receipt that stays unreadable after its rebuild costs one rebuild
    per boot however often the reader asks: Read, Home, Read, Home, Read."""
    def case(directory, saved, before, live):
        log = run(binary, directory, (BACK,) * 5, {
            'card.trace': '/newt-sd/', 'card.rename.fat': '1',
            'store.refuse': f'card-read:/newt-sd/{live.relative_to(directory / "card")}$'}, from_seed=False)
        rows = trace(directory)
        assert sum(row.startswith('open ') and row.endswith('.RCP') for row in rows) >= 3, rows
        if receipt_writes(directory) != 1:
            return f'a failing receipt was rebuilt {receipt_writes(directory)} times in one boot'
        assert diag_of(log).get('reader_open') == '0', log
    return receipt_case(binary, baseline, 'newt-receipt-once-', case)


def wake_keeps_receipt(binary, *, baseline=None):
    """A wake into the open book is not the reader asking: it leaves an
    unreadable receipt alone and shows that the book cannot open."""
    def case(directory, saved, before, live):
        run(binary, directory, (BACK, POWER), from_seed=False)
        log = wake(binary, directory, bad_card(live))
        assert any(row.startswith('read-bad ') and row.endswith('.RCP') for row in trace(directory))
        if receipt_writes(directory) or live.read_bytes() != before:
            return 'a wake rebuilt an unreadable receipt'
        assert diag_of(log).get('reader_open') == '0', log
    return receipt_case(binary, baseline, 'newt-receipt-wake-', case)


RECEIPT_CASES = (receipt_rebuilt, receipt_needs_whole_book, receipt_rebuilt_once, wake_keeps_receipt)
TRACE_CALLS = {'card.trace': '/newt-sd/', 'card.trace.calls': '1'}
PREPARE_BYTES = re.compile(r'^Reader io: bucket=0 .* bytes=(\d+)$', re.M)


def card_path(directory, live):
    return f'/newt-sd/{live.relative_to(directory / "card")}'


def preparation(directory):
    """From the receipt open through source admission, before the index probe."""
    rows = trace(directory)
    start = next(i for i, row in enumerate(rows)
                 if row.startswith('card-open ') and row.endswith('.RCP'))
    end = next((i for i, row in enumerate(rows[start:], start)
                if row.startswith('card-stat /newt-sd/Newt/Cache/Index/')), len(rows))
    return rows[start:end]


def hashed_source(directory, log):
    read = 'card-read /newt-sd/'
    books = {row.removeprefix(read) for row in preparation(directory) if row.startswith(read + 'Newt/Books/')}
    observed = PREPARE_BYTES.findall(log)
    if not books:
        assert observed == ['0'], observed
        return False
    book, = books
    assert observed == [str((directory / 'card' / book).stat().st_size)], observed
    return True


def restored(log, saved):
    got = diag_of(log)
    return got.get('reader_open') == '1' and tuple(
        got[key] for key in ('current_book', 'actual_spine', 'actual_character')
    ) == tuple(saved)


def traced_read(binary, directory, *, from_seed=True, **faults):
    (directory / 'card-trace.txt').unlink(missing_ok=True)
    return run(binary, directory, (BACK,), {
        **TRACE_CALLS, 'card.unlink.on_read': '', 'card.remove.read': '', 'card.rename.fat': '', **faults,
    }, from_seed=from_seed)


def warm_lookup(binary, directory, saved, live):
    log = traced_read(binary, directory)
    assert restored(log, saved) and not hashed_source(directory, log), log
    rows = preparation(directory)
    assert not any(row.endswith(('.RBK', '.HBK')) or row.startswith('list ') for row in rows), rows
    for record in (live, live.with_suffix('.SHN')):
        path = card_path(directory, record)
        stat = f'card-stat {path}'
        read = f'card-read {path}'
        assert rows.count(f'card-open {path}') == 1 and rows.count(stat) == 2, rows
        assert rows.index(stat) < rows.index(read) < rows.index(stat, rows.index(read)), rows
    return (directory / 'panel.bin').read_bytes()


def missing_receipt(binary, directory, saved, live, *, use_backup):
    copy_seed_card(directory)
    backup = live.with_suffix('.RBK')
    original = live.read_bytes()
    if use_backup:
        live.rename(backup)
    else:
        live.unlink()
    log = traced_read(binary, directory, from_seed=False)
    assert restored(log, saved), log
    if use_backup:
        assert not hashed_source(directory, log) and not receipt_writes(directory), log
        assert f'card-read {card_path(directory, backup)}' in preparation(directory)
    else:
        assert hashed_source(directory, log) and receipt_writes(directory) == 1
        assert live.read_bytes() == original


def corrupt_receipt(binary, directory, saved, live):
    copy_seed_card(directory)
    original = live.read_bytes()
    # A corrupt canonical follows reimport even when a valid backup exists.
    shutil.copy2(live, live.with_suffix('.RBK'))
    live.write_bytes(original[:-1] + bytes([original[-1] ^ 1]))
    log = traced_read(binary, directory, from_seed=False, **{'card.rename.fat': '1'})
    if not restored(log, saved) or not receipt_writes(directory) or not hashed_source(directory, log):
        return 'a corrupt canonical receipt bypassed reimport'
    assert not any(row.startswith('card-read ') and row.endswith('.RBK') for row in preparation(directory))
    assert live.read_bytes() == original

def mismatched_hints(binary, directory, saved):
    seed_hint, hint = seeded_record(directory, '*.SHN')
    original = seed_hint.read_bytes()
    for offset in (16, 24, 32, 64, 96):
        copy_seed_card(directory)
        # Keep the CRC valid for size, mtime, digest and route_key mismatches.
        # Offset 96 instead corrupts the CRC while the other fields would match.
        bad = bytearray(original)
        bad[offset] ^= 1
        if offset < 96:
            struct.pack_into('<I', bad, 96, zlib.crc32(bad[:96]))
        hint.write_bytes(bad)
        log = traced_read(binary, directory, from_seed=False)
        assert restored(log, saved), log
        if not hashed_source(directory, log):
            return f'hint mismatch at byte {offset} skipped the whole-source hash'


def unlinked_record(binary, directory, saved, live, suffix):
    path = card_path(directory, live.with_suffix(suffix))
    log = traced_read(binary, directory, **{'card.unlink.on_read': path})
    assert f'unlinked {path}' in trace(directory)
    if suffix == '.SHN':
        if not restored(log, saved) or not hashed_source(directory, log):
            return 'unlinked hint bypassed whole-source verification'
    elif diag_of(log).get('reader_open') != '0' or receipt_writes(directory):
        return 'unlinked receipt was admitted'


def removed_card(binary, directory, saved):
    _, hint = seeded_record(directory, '*.SHN')
    log = traced_read(binary, directory, **{'card.remove.read': hint.name, 'card.return.press': '9'})
    assert f'removed {card_path(directory, hint)}' in trace(directory)
    assert diag_of(log).get('reader_open') == '0' and not receipt_writes(directory), log
    # Restore that card and cold boot without its in-memory authority.
    (directory / 'card').unlink()
    (directory / 'removed-card').rename(directory / 'card')
    assert restored(traced_read(binary, directory, from_seed=False), saved)
    assert 'card-mount /newt-sd/' in trace(directory)
    return (directory / 'panel.bin').read_bytes()


def receipt_admission(binary):
    with tempfile.TemporaryDirectory(prefix='newt-receipt-admission-') as tmp:
        directory = Path(tmp)
        saved = seed(binary, directory, 'healthy', 1)
        _, live = seeded_record(directory, '*.RCP')
        frame = warm_lookup(binary, directory, saved, live)
        for use_backup in (True, False):
            missing_receipt(binary, directory, saved, live, use_backup=use_backup)
        assert (problem := corrupt_receipt(binary, directory, saved, live)) is None, problem
        assert (problem := mismatched_hints(binary, directory, saved)) is None, problem
        for suffix in ('.SHN', '.RCP'):
            assert (problem := unlinked_record(binary, directory, saved, live, suffix)) is None, problem
        assert removed_card(binary, directory, saved) == frame
        print('PASS warm source admission used one open and two path stats per record; '
              'receipt recovery, stale hints, record removal and card loss kept the saved page')


def admission_controls(build, binary):
    with tempfile.TemporaryDirectory(prefix='newt-receipt-controls-') as tmp:
        directory = Path(tmp)
        saved = seed(binary, directory, 'healthy', 1)
        _, live = seeded_record(directory, '*.RCP')
        no_recheck = build([], optimize=False, dependencies=[
            ('native-storage/src/port.rs', 'self.finish_path_check() && fresh', 'fresh'),
        ])
        assert unlinked_record(no_recheck, directory, saved, live, '.SHN') == (
            'unlinked hint bypassed whole-source verification')
        assert unlinked_record(no_recheck, directory, saved, live, '.RCP') == 'unlinked receipt was admitted'
        no_receipt_hash = build([], optimize=False, dependencies=[
            ('phased-reader/src/imported_revision.rs',
             'if actual != expected { return Err(MissingOrInvalid); }',
             'if false && actual != expected { return Err(MissingOrInvalid); }'),
        ])
        assert corrupt_receipt(no_receipt_hash, directory, saved, live) == 'a corrupt canonical receipt bypassed reimport'
        no_hint_match = rust_preview.control([('reader_image_hints.rs',
                                              'record.inspect(digest) == Ok(current)',
                                              'record.inspect(digest).is_ok()')], optimize=False)
        assert mismatched_hints(no_hint_match, directory, saved) == (
            'hint mismatch at byte 16 skipped the whole-source hash')
        print('PASS source admission controls caught skipped path recheck, receipt hash and hint match')


SELECT = 'phased-reader/src/imported_revision/select.rs'
REBUILD = 'Err(Unreadable) if rebuild.as_deref_mut().is_some_and(|rebuild| rebuild()) =>'
# (name, firmware edits, dependency edits, case, its expected problem)
RECEIPT_CONTROLS = (
    ('no rebuild', [], [(SELECT, f'{REBUILD} (false, true),', f'{REBUILD} return None,')],
     receipt_rebuilt, 'was not rebuilt'),
    ('rebuild before the whole hash', [], [(SELECT, 'if (loaded || unreadable)\n', 'if loaded\n')],
     receipt_needs_whole_book, 'before a complete hash'),
    ('rebuild every time', [('reader_image_open.rs', 'let mut rebuild = || rebuilds.claim(key);',
                             'let mut rebuild = || rebuilds.claim(key) || true;')], [],
     receipt_rebuilt_once, 'times in one boot'),
    ('wake rebuilds', [('reader_image_open.rs',
                        'self.open_selected_image(home, ui, logical, events, false, OpenOrigin::Background);',
                        'self.open_selected_image(home, ui, logical, events, false, OpenOrigin::Reader);')], [],
     wake_keeps_receipt, 'a wake rebuilt'),
)


def main():
    binary = rust_preview.FIRMWARE if len(sys.argv) == 2 else rust_preview.build()
    for offset, skip in ((336, 0), (0, 0), (0, 1), (328, 0), (0, 2)):
        if problem := title_record(binary, offset, skip=skip):
            raise SystemExit(f'FAIL offset {offset} skip {skip}: {problem}')
    for pattern in ('*.NPE', '*.SHN'):
        if problem := neighbouring_record(binary, pattern):
            raise SystemExit(f'FAIL: {problem}')
    print('PASS unreadable titles, estimates and source hints are preserved')
    for case in RECEIPT_CASES:
        if problem := case(binary):
            raise SystemExit(f'FAIL {case.__name__}: {problem}')
    print('PASS an unreadable receipt is never replaced without a complete fresh hash, '
          'only by Read, once per boot, and its old copy is kept')
    receipt_admission(binary)
    if not negative_controls(__file__):
        return

    controls = (
        # Allow the title publisher to treat a failed read as permission to replace the record.
        ('reader_image_metadata.rs', 'let published = match inspected {',
         'let published = match inspected.or(Ok(false)) {',
         lambda broken: title_record(broken, baseline=binary)),
        ('reader_metadata/estimate.rs', 'Err(Unreadable) => return false,\n        Ok(_) | Err(MissingOrInvalid)',
         'Ok(_) | Err(MissingOrInvalid | Unreadable)',
         lambda broken: neighbouring_record(broken, '*.NPE', baseline=binary)),
        ('reader_image_hints.rs', 'Err(Unreadable) => {}\n            Ok(_) | Err(MissingOrInvalid)',
         'Ok(_) | Err(MissingOrInvalid | Unreadable)',
         lambda broken: neighbouring_record(broken, '*.SHN', baseline=binary)),
    )
    for file, original, changed, case in controls:
        result = case(rust_preview.control([(file, original, changed)], optimize=False))
        assert result and 'was replaced' in result, (file, result)
        print(f'PASS control {file}: {result}')

    with rust_preview.dependency_control_batch() as build:
        admission_controls(build, binary)
        for name, edits, dependencies, case, expected in RECEIPT_CONTROLS:
            result = case(build(edits, optimize=False, dependencies=dependencies), baseline=binary)
            assert result and expected in result, (name, result)
            print(f'PASS receipt control {name}: {result}')


if __name__ == '__main__':
    main()
