#!/usr/bin/env python3
"""Bound card work as the real firmware's SD library and its records grow."""
from collections import Counter
import os
from pathlib import Path
import re
import shutil
import sys
import tempfile
from typing import NamedTuple

from preview_reader_cancel_test import (
    BACK, CONFIRM, HOME, LIBRARY, READER, RIGHT, diag_of, page_turn_fixtures,
    preview_driver, rust_preview, screen_of,
)
from gate_tier import negative_controls

SIZES = (0, 1, 25, 100, 129)  # 1 is the first usable open; 129 exceeds the Library catalog.
BOOKS = 'card/Newt/Books'
IMPORTED = '/Newt/Cache/Imported/'
PROBE = '000.epub'
BOOK_MTIME = 1780315200  # 2026-06-01 12:00 UTC
WORK = re.compile(r'^Preview card: phase=(step|title) step=(\d+) reads=(\d+) opens=(\d+) lists=(\d+) entries=(\d+)$', re.M)
CENSUS = ('Cache/Imported/', 'Cache/Meta/', 'Covers/', 'State/nb', 'Stats/sb',
          'Stats/sd', 'Stats/se', 'Stats/sm', 'Stats/ci', 'Cache/Pages/', 'Cache/Index/')
CASE_NAMES = ('intact', 'renamed', 'deleted', 'emptied', 'emptied and one restored', 'strays', 'cut')

# One eighth permits three incidental operations over the shortest interval
# (24 books). Reads on boot and open get six: the largest upward step was
# four reads in 29 books, on opening the renamed book.
FLAT_MARGIN = 0.125
READ_MARGIN = 0.25
# rust/core/src/cache_names/namespace.rs and rust/library-current-ui/src/lib.rs
PAGE_ENTRY_GRANT = 120
SHELF_BOOKS = 4
COVER_CENSUS_ON_BOOT = {'renamed', 'deleted', 'emptied'}
# Library must visit each live book and each stray. Empty and one-restored
# cards have fixed listings. Reads settle once the list is populated.
LIBRARY_ENTRIES_PER_BOOK = {
    'intact': 1, 'deleted': 1, 'emptied': 0, 'emptied and one restored': 0,
    'strays': 2, 'cut': 1,
}


class CardWork(NamedTuple):
    reads: int
    opens: int
    lists: int
    entries: int


TITLE_LOOKUP = 'let inspected = ReaderSemanticMetadata::inspect_title_record(&mut pages, &digest, title);'
# Two unnecessary directory passes through independent native read paths,
# plus one file read and directory open per receipt, inside the lookup.
SCAN = '''{
                    use newt_native_io::cover::observer::Listing;
                    use newt_native_storage::{Directory, Native, Open};
                    if let Ok(mut dir) = Listing::open(scope.io, c"/newt-sd/Newt/Cache/Imported") {
                        while let Ok(Some(_)) = dir.next() {}
                        let _ = dir.close();
                    }
                    let mut native = scope.io.port();
                    if let Ok(mut dir) = native.open_dir("/newt-sd/Newt/Cache/Imported") {
                        let mut name = [0u8; 256];
                        while let Ok(Some(n)) = native.read_dir(&mut dir, &mut name) {
                            if n > name.len() { continue; }
                            if !name[..n].ends_with(b".receipt") { continue; }
                            if let Ok(reopened) = native.open_dir("/newt-sd/Newt/Cache/Imported") {
                                let _ = native.close_dir(reopened);
                            }
                            let mut path = [0u8; 300];
                            let prefix = b"/newt-sd/Newt/Cache/Imported/";
                            path[..prefix.len()].copy_from_slice(prefix);
                            path[prefix.len()..prefix.len() + n].copy_from_slice(&name[..n]);
                            let path = core::str::from_utf8(&path[..prefix.len() + n]).unwrap();
                            if let Ok(fd) = native.open(path, Open::SourceReadOnly) {
                                let _ = native.read(fd, &mut [0u8; 1]);
                                let _ = native.close(fd);
                            }
                        }
                        let _ = native.close_dir(dir);
                    }
                }'''


def instrumented_preview(extra_work=''):
    # The regular preview must compile the exact firmware sources. Add only
    # counter markers to this test's private copy, using the control relinker.
    observed = '''
                unsafe extern "C" { fn preview_title_lookup(begin: u32); }
                // SAFETY: only snapshots the card counters in the host fake.
                unsafe { preview_title_lookup(1); }
                ''' + extra_work + '''
                ''' + TITLE_LOOKUP + '''
                unsafe { preview_title_lookup(0); }'''
    return rust_preview.control([('reader_image_metadata.rs', TITLE_LOOKUP, observed)],
                                optimize=False)


def book_bytes(number):
    title = f'Generated book {number:03d}'
    chapter = page_turn_fixtures._chapter_xhtml(title, 0, 8, seed=number)
    epub = page_turn_fixtures._build_epub(str(number), title, [('chapter.xhtml', title, chapter)])
    # Pad with a valid ZIP comment so the catalog never compares equal sizes.
    assert epub[-22:-18] == b'PK\x05\x06' and epub[-2:] == b'\0\0'
    padding = 2048 + number - len(epub)
    assert padding >= 0
    return epub[:-2] + padding.to_bytes(2, 'little') + b' ' * padding


def write_book(path, number):
    path.write_bytes(book_bytes(number))
    os.utime(path, (BOOK_MTIME, BOOK_MTIME))


def prepare_cold_boot(directory):
    # power-on starts a new process and ignores the RTC fixture. Give each
    # boot a fixed date so seeding reads contributes to the same Stats day.
    preview_driver.fresh(directory)
    (directory / 'retained.bin').unlink(missing_ok=True)
    (directory / 'clock.bin').write_bytes(preview_driver.clock_registers(2026, 6, 1, 12, 0))


def cold_run(binary, directory, keys):
    prepare_cold_boot(directory)
    _, log = rust_preview.run(binary, directory, keys)
    assert (directory / 'exit.txt').read_text() == 'idle', log[-3000:]
    return log


def read_book(binary, directory, *, next_book=False, wait=False):
    keys = (CONFIRM, RIGHT, CONFIRM) if next_book else (CONFIRM, CONFIRM)
    if wait:
        keys += (preview_driver.WAIT_MINUTE,)
    log = cold_run(binary, directory, (*keys, BACK))
    assert screen_of(log) == HOME and 'Reader index: outcome=' in log, log[-3000:]


def census(directory):
    totals = Counter()
    newt = directory / 'card/Newt'
    for path in newt.rglob('*'):
        if path.is_file():
            relative = path.relative_to(newt).as_posix()
            for store in CENSUS:
                if relative.startswith(store):
                    totals[store, 'files'] += 1
                    totals[store, 'bytes'] += path.stat().st_size
    return totals


def read_work(log):
    rows = {}
    for phase, step, *counts in WORK.findall(log):
        key = (phase, int(step))
        assert key not in rows, f'duplicate card counter: {key}'
        rows[key] = CardWork(*map(int, counts))
    return rows


def measure(binary, directory, live, previous_book=None):
    preview_driver.write_conf(directory, {'card.work': '1', 'card.cut.write': ''})
    home = cold_run(binary, directory, ())
    assert screen_of(home) == HOME, home[-3000:]
    boot = read_work(home)
    assert set(boot) == {('step', 0)}, boot
    work = {'boot': boot['step', 0]}
    keys = (CONFIRM, CONFIRM) if live else (CONFIRM,)
    log = cold_run(binary, directory, keys)
    rows = read_work(log)
    assert rows['step', 1].lists > 0, 'Library navigation did not list the card'
    work['library'] = rows['step', 1]
    if live:
        diag = diag_of(log)
        assert screen_of(log) == READER and diag.get('reader_open') == '1', log[-3000:]
        if previous_book is not None:
            assert diag['current_book'] == previous_book, diag
        work['title'] = rows['title', 2]
        work['open'] = rows['step', 2]  # Includes the title lookup and any publication.
    else:
        assert screen_of(log) == LIBRARY and 'library_count=0 ' in log, log[-3000:]
    return work, diag_of(log).get('current_book')


def receipts(directory):
    imported = directory / 'card' / IMPORTED.strip('/')
    return {path.name: path.read_bytes() for path in imported.glob('*.receipt')}


def cut_import(binary, directory):
    write_book(directory / BOOKS / PROBE, 900)
    prepare_cold_boot(directory)
    (directory / 'cut-path.txt').unlink(missing_ok=True)
    imported = directory / 'card' / IMPORTED.strip('/')
    before = receipts(directory)
    preview_driver.write_conf(directory, {'card.cut.write': IMPORTED})
    reason, _ = rust_preview.boot(binary, directory, (CONFIRM, CONFIRM), 'power-on')
    assert reason == 'power-cut', 'the import did not reach its receipt writes'
    leaf = Path((directory / 'cut-path.txt').read_text()).name
    assert '.receipt.' in leaf and leaf.endswith('.tmp'), leaf
    assert any((imported / leaf).read_bytes()), 'the cut preceded the first receipt bytes'
    assert receipts(directory) == before, 'the interrupted receipt was published'
    return before


def cases(binary, seed, scratch, size, control, control_data, *, seed_binary):
    book = None
    for name in CASE_NAMES:
        if size == 0 and name != 'intact':
            continue
        directory = scratch / 'case'
        shutil.copytree(seed, directory)
        books = directory / BOOKS
        live = size
        expected = book
        if name == 'renamed':
            (books / PROBE).rename(books / '000-renamed.epub')
        elif name == 'deleted':
            (books / PROBE).unlink()
            live -= 1
            expected = None
        elif name in ('emptied', 'emptied and one restored'):
            before = census(directory)
            for path in books.glob('*.epub'):
                path.unlink()
            live = 0
            if name == 'emptied and one restored':
                shutil.copy2(seed / BOOKS / PROBE, books / PROBE)
                live = 1
        elif name == 'strays':
            (books / '.DS_Store').write_bytes(b'generated')
            for number in range(size):
                (books / f'{number:03d}.txt').write_bytes(b'generated')
        elif name == 'cut':
            before = cut_import(seed_binary, directory)
            expected = None
        if control and name == 'emptied and one restored' and size in (1, SIZES[-1]):
            entries = sum(1 for _ in (directory / 'card' / IMPORTED.strip('/')).iterdir())
            broken = scratch / 'control'
            shutil.copytree(directory, broken)
            control_data[name, size], _ = measure(control, broken, live, expected)
            shutil.rmtree(broken)
        work, chosen = measure(binary, directory, live, expected)
        if (name, size) in control_data:
            extra = control_data[name, size]['title'].entries - work['title'].entries
            assert extra == 2 * entries, f'N={size}: expected both scans to count {entries} entries each, got {extra}'
        if name == 'intact':
            book = chosen
        if name == 'emptied' and size > 0:
            after = census(directory)
            for store in CENSUS:
                print(f'  retain N={size:3} {store:<16} {after[store, "files"]}/{before[store, "files"]} files',
                      flush=True)
        if name == 'cut':
            assert chosen != book and receipts(directory) != before, 'the cut revision was not imported on retry'
        shutil.rmtree(directory)
        yield name, work


def sample(binary, scratch, control, *, seed_binary):
    data = {}
    control_data = {}
    seed = scratch / 'seed'
    seed.mkdir()
    preview_driver.world(seed_binary, seed, preview_driver.parse(['--library-fixture', 'empty', '--telemetry', 'sample']))
    books = seed / BOOKS
    books.mkdir(parents=True, exist_ok=True)
    zero = census(seed)
    size_before = 0
    for size in SIZES:
        if size:
            if size_before == 0:
                write_book(books / PROBE, 0)
            # Give each new filler the second slot, after the fixed probe.
            # It remains reachable even after the catalog reaches capacity.
            for number in range(SIZES[-1] - max(size_before, 1), SIZES[-1] - size, -1):
                write_book(books / f'{number:03d}.epub', number)
                read_book(seed_binary, seed, next_book=True, wait=True)
            read_book(seed_binary, seed, wait=size == 1)
        book_sizes = [path.stat().st_size for path in books.glob('*.epub')]
        assert len(book_sizes) == size and len(set(book_sizes)) == size, book_sizes
        totals = census(seed) - zero
        assert len(receipts(seed)) == size, 'seeding missed a book'
        for store in CENSUS:
            print(f'  store N={size:3} {store:<16} {totals[store, "files"]:4} files '
                  f'{totals[store, "bytes"]:7} bytes', flush=True)
        for name, work in cases(binary, seed, scratch, size, control, control_data, seed_binary=seed_binary):
            data[name, size] = work
            counts = ' '.join(f'{phase}={tuple(counts)}' for phase, counts in work.items())
            print(f'N={size:3} {name:<24} {counts}', flush=True)
        size_before = size
    return data, control_data


def regressions(data):
    sizes = SIZES[1:]
    for name in CASE_NAMES:
        for phase in ('boot', 'title', 'open'):
            for metric in CardWork._fields:
                if phase == 'open' and name == 'cut' and metric == 'entries':
                    # Opening the new revision after a cut runs the Index and
                    # Pages censuses and lists Stats/, which grow with the
                    # library. Reported for follow-up, not gated here.
                    continue
                limit = READ_MARGIN if metric == 'reads' and phase != 'title' else FLAT_MARGIN
                if metric == 'entries':
                    if phase == 'boot' and name in COVER_CENSUS_ON_BOOT:
                        # The DEV cover census visits one cached cover per book.
                        limit += 1
                    if phase == 'open' and name == 'renamed':
                        # page_entry_census.rs does two passes for names and
                        # sizes. An eviction can add two more passes. The
                        # margin covers seeing one file over the grant before
                        # eviction.
                        before, after = sizes[-2:]
                        assert before < PAGE_ENTRY_GRANT < after
                        yield from over_budget(data, name, phase, metric, sizes[:-1], 2 + limit)
                        eviction_limit = 4 * PAGE_ENTRY_GRANT + int((after - before) * limit)
                        work = data.get((name, after), {}).get(phase)
                        if work and work.entries > eviction_limit:
                            yield phase, metric, (
                                f'{name} {phase}, N={after}: {work.entries} entries exceeds {eviction_limit}'
                            )
                        continue
                yield from over_budget(data, name, phase, metric, sizes, limit)
        if name in LIBRARY_ENTRIES_PER_BOOK:
            entries = LIBRARY_ENTRIES_PER_BOOK[name]
            yield from over_budget(data, name, 'library', 'entries', sizes, entries + FLAT_MARGIN)
        yield from over_budget(data, name, 'library', 'lists', sizes, FLAT_MARGIN)
        for metric in ('reads', 'opens'):
            if name == 'renamed' and metric == 'reads':
                continue  # The external merge still scales with the list.
            steady = sizes
            if name not in ('emptied', 'emptied and one restored'):
                # The first comparison fills the shelf from at most one
                # visible book. Each new slot reads its window record
                # (library-current catalog.rs), opens its cover to paint
                # (library_covers.rs) and checks it when idle
                # (cover_idle_step.rs); a created cover repaints the shelf,
                # one more open. So up to four reads or three opens per slot,
                # then the ordinary growth margin.
                assert sizes[0] < SHELF_BOOKS <= sizes[1]
                per_slot = 4 if metric == 'reads' else 3
                yield from over_budget(data, name, 'library', metric, sizes[:2], FLAT_MARGIN,
                                       extra=(SHELF_BOOKS - sizes[0]) * per_slot)
                steady = sizes[1:]
            if name == 'renamed':
                # Beyond the in-memory catalog (TABLE, catalog.rs), the
                # rebuild writes and reads spill and merge files: books.s0
                # written then sorted, books.s1 written then merged
                # (scan.rs). That is four open attempts.
                yield from over_budget(data, name, 'library', metric, steady[-2:], FLAT_MARGIN, extra=4)
                steady = steady[:-1]
            yield from over_budget(data, name, 'library', metric, steady, FLAT_MARGIN)


def over_budget(data, name, phase, metric, sizes, limit, *, extra=0):
    # Compare every comparable pair so a late jump cannot hide behind flat rungs.
    earlier = []
    for size in sizes:
        if phase not in (work := data.get((name, size), {})):
            continue
        count = getattr(work[phase], metric)
        for small, before in earlier:
            rate = (count - before - extra) / (size - small)
            if rate > limit:
                credit = f' after {extra} expected operations' if extra else ''
                yield (phase, metric, f'{name} {phase}, N={small}→{size}: {before}→{count} {metric}{credit}, '
                       f'{rate:.3f} per added book exceeds {limit}')
        earlier.append((size, count))


def check_budget_controls():
    for metric in ('reads', 'opens', 'lists'):
        baseline = CardWork(13, 10, 3, 0)
        jump = baseline._replace(**{metric: getattr(baseline, metric) + 4})
        data = {('intact', size): {'library': jump if size == 129 else baseline}
                for size in SIZES[1:]}
        failures = list(regressions(data))
        assert len(failures) == 1 and failures[0][:2] == ('library', metric), failures
        assert 'N=100→129' in failures[0][2], failures
    print('PASS late 100→129 Library read, open and list jumps rejected')

    rename = {('renamed', size): {'open': CardWork(0, 0, 0, entries)}
              for size, entries in ((100, 200), (129, 483))}
    assert not list(regressions(rename)), rename
    rename['renamed', 129]['open'] = CardWork(0, 0, 0, 483 + 29)
    failures = list(regressions(rename))
    assert len(failures) == 1 and failures[0][:2] == ('open', 'entries'), failures
    print('PASS renamed open allows eviction census and rejects an extra entry per book')


def main():
    # The gate passes the CLI launcher; raw boots use its firmware executable.
    seed_binary = rust_preview.FIRMWARE if len(sys.argv) > 1 else rust_preview.build()
    binary = instrumented_preview()
    control = instrumented_preview(SCAN) if negative_controls(__file__) else None
    print('Card work (reads, opens, lists, directory entries)')
    with tempfile.TemporaryDirectory(prefix='newt-library-growth-') as tmp:
        data, control_data = sample(binary, Path(tmp), control, seed_binary=seed_binary)
    empty = data['intact', 0]['library']
    for size in SIZES[1:]:
        emptied = data['emptied', size]['library']
        assert emptied.reads <= empty.reads + 1 and emptied.entries <= empty.entries + 2, (size, empty, emptied)
    problems = [problem for _, _, problem in regressions(data)]
    assert not problems, '\n'.join(problems)
    print('PASS library growth card-work budgets')
    if control:
        failures = {(phase, metric): problem for phase, metric, problem in regressions(control_data)}
        assert set(failures) == {(phase, metric) for phase in ('title', 'open') for metric in CardWork._fields}, failures
        print('PASS both native directory APIs counted every entry in the extra scans')
        check_budget_controls()
        for problem in failures.values():
            print('PASS extra receipt scan rejected: ' + problem)



if __name__ == '__main__':
    main()
