#!/usr/bin/env python3
"""Bound card work as the real firmware's SD library and its records grow."""
from collections import Counter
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
WORK = re.compile(r'^Preview card: phase=(step|title) step=(\d+) reads=(\d+) opens=(\d+) lists=(\d+) entries=(\d+)$', re.M)
CENSUS = ('Cache/Imported/', 'Cache/Meta/', 'Covers/', 'State/nb', 'Stats/sb',
          'Stats/sd', 'Stats/se', 'Stats/sm', 'Stats/ci', 'Cache/Pages/', 'Cache/Index/')
CASE_NAMES = ('intact', 'renamed', 'deleted', 'emptied', 'emptied and one restored', 'strays', 'cut')

# Calibration on a41e28fb. From N=1 through N=129, settled Home took
# 67–73 reads. The lookup took 11 reads on a hit and zero on a miss.
# The largest upward step in open was 4 reads across 29 books (rename).
# Allow a few extra reads even over the shortest interval (24 books), and
# more leeway for open, which includes cache and Stats work. Each allowance
# stays below the cost of one new read per book. N=0 measures an empty card;
# the first current book adds a fixed boot path. After deletion, title/open
# first have a comparable book at N=25.
READS_PER_BOOK = {'boot': 0.25, 'title': 0.125, 'open': 0.5}

# Boot and title visited zero directory entries at every comparable size.
# Use the corresponding read margins: a few incidental entries are fine,
# but an extra pass that visits one entry per book must fail.
ENTRIES_PER_BOOK = {'boot': READS_PER_BOOK['boot'], 'title': READS_PER_BOOK['title']}

# Intact Library reads are 4, 57, 269, 269 at N=1, 25, 100, 129. Gate the
# observed plateau (100 to 129) with the boot margin; the earlier rungs
# already grow and cannot pass that limit. Rename at the catalog cap grows
# from 319 to 701 reads, so leave that path report-only. Library entries
# also grow (intact 8 to 136), and open entries after a cut grow from 11 to
# 885, so neither phase has a directory-entry limit.
INTACT_LIBRARY_SIZES = (100, 129)


class CardWork(NamedTuple):
    reads: int
    opens: int
    lists: int
    entries: int


TITLE_LOOKUP = 'let inspected = ReaderSemanticMetadata::inspect_title_record(&mut pages, &digest, title);'
# One unnecessary file read per receipt, from inside the measured lookup.
SCAN = '''{
                    use newt_native_storage::{Directory, Native, Open};
                    let mut native = scope.io.port();
                    if let Ok(mut dir) = native.open_dir("/newt-sd/Newt/Cache/Imported") {
                        let mut name = [0u8; 256];
                        while let Ok(Some(n)) = native.read_dir(&mut dir, &mut name) {
                            if n > name.len() { continue; }
                            if !name[..n].ends_with(b".receipt") { continue; }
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
    return rust_preview.control([('reader_image_metadata.rs', TITLE_LOOKUP, observed)], optimize=False)


def book_bytes(number):
    title = f'Generated book {number:03d}'
    chapter = page_turn_fixtures._chapter_xhtml(title, 0, 8, seed=number)
    return page_turn_fixtures._build_epub(str(number), title, [('chapter.xhtml', title, chapter)])


def cold_run(binary, directory, keys):
    # power-on starts a new process and ignores the RTC fixture. Give each
    # boot a fixed date so seeding reads contributes to the same Stats day.
    preview_driver.fresh(directory)
    (directory / 'retained.bin').unlink(missing_ok=True)
    (directory / 'clock.bin').write_bytes(preview_driver.clock_registers(2026, 6, 1, 12, 0))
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
    (directory / BOOKS / PROBE).write_bytes(book_bytes(900))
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


def cases(binary, seed, scratch, size, control, control_data):
    book = None
    for name in CASE_NAMES:
        if size == 0 and name not in ('intact', 'emptied', 'strays'):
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
            before = cut_import(binary, directory)
            expected = None
        if control and name == 'emptied and one restored' and size in (1, SIZES[-1]):
            broken = scratch / 'control'
            shutil.copytree(directory, broken)
            control_data[name, size], _ = measure(control, broken, live, expected)
            shutil.rmtree(broken)
        work, chosen = measure(binary, directory, live, expected)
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


def sample(binary, scratch, control):
    data = {}
    control_data = {}
    seed = scratch / 'seed'
    seed.mkdir()
    preview_driver.world(binary, seed, preview_driver.parse(['--library-fixture', 'empty', '--telemetry', 'sample']))
    books = seed / BOOKS
    books.mkdir(parents=True, exist_ok=True)
    zero = census(seed)
    size_before = 0
    for size in SIZES:
        if size:
            if size_before == 0:
                (books / PROBE).write_bytes(book_bytes(0))
            # Give each new filler the second slot, after the fixed probe.
            # It remains reachable even after the catalog reaches capacity.
            for number in range(SIZES[-1] - max(size_before, 1), SIZES[-1] - size, -1):
                (books / f'{number:03d}.epub').write_bytes(book_bytes(number))
                read_book(binary, seed, next_book=True, wait=True)
            read_book(binary, seed, wait=size == 1)
        assert len(list(books.glob('*.epub'))) == size
        totals = census(seed) - zero
        assert len(receipts(seed)) == size, 'seeding missed a book'
        for store in CENSUS:
            print(f'  store N={size:3} {store:<16} {totals[store, "files"]:4} files '
                  f'{totals[store, "bytes"]:7} bytes', flush=True)
        for name, work in cases(binary, seed, scratch, size, control, control_data):
            data[name, size] = work
            counts = ' '.join(f'{phase}={tuple(counts)}' for phase, counts in work.items())
            print(f'N={size:3} {name:<24} {counts}', flush=True)
        size_before = size
    return data, control_data


def regressions(data):
    for name in CASE_NAMES:
        for metric, limits in (('reads', READS_PER_BOOK), ('entries', ENTRIES_PER_BOOK)):
            for phase, limit in limits.items():
                yield from over_budget(data, name, phase, metric, SIZES[1:], limit)
    yield from over_budget(data, 'intact', 'library', 'reads', INTACT_LIBRARY_SIZES, READS_PER_BOOK['boot'])


def over_budget(data, name, phase, metric, sizes, limit):
    # Compare every comparable pair so a late jump cannot hide behind flat rungs.
    earlier = []
    for size in sizes:
        if phase not in (work := data.get((name, size), {})):
            continue
        count = getattr(work[phase], metric)
        for small, before in earlier:
            rate = (count - before) / (size - small)
            if rate > limit:
                yield (phase, metric, f'{name} {phase}, N={small}→{size}: {before}→{count} {metric}, '
                       f'{rate:.3f} per added book exceeds {limit}')
        earlier.append((size, count))


def main():
    if len(sys.argv) == 1:
        rust_preview.build()
    binary = instrumented_preview()
    control = instrumented_preview(SCAN) if negative_controls(__file__) else None
    print('Card work (reads, opens, lists, directory entries)')
    with tempfile.TemporaryDirectory(prefix='newt-library-growth-') as tmp:
        data, control_data = sample(binary, Path(tmp), control)
    problems = [problem for _, _, problem in regressions(data)]
    assert not problems, '\n'.join(problems)
    print('PASS library growth read and directory-entry budgets')
    if control:
        title_failures = {metric: problem for phase, metric, problem in regressions(control_data) if phase == 'title'}
        assert set(title_failures) == {'reads', 'entries'}, 'the extra scan passed a title lookup budget'
        for problem in title_failures.values():
            print('PASS extra receipt scan rejected: ' + problem)


if __name__ == '__main__':
    main()
