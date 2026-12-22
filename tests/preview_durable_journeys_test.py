#!/usr/bin/env python3
"""X3 chapter-start resume, Insights after Reading, and replaced-book recovery."""
import argparse
import os
from pathlib import Path
import shutil
import tempfile
import zipfile

from preview_reader_wake_support import (
    BACK, CONFIRM, LEFT, PICTURE, POWER, RIGHT, SHOWN, SLEEP_IN_BOOK, preview_driver, rust_preview,
)
from gate_tier import negative_controls
from preview_driver import DOWN
from preview_perf_p6_regression_test import QUICK_BYTES, STATS_SNAPSHOT_OPENS, bound, epub_bytes, run, seed_history
from preview_reader_exit_budget_test import NO_DURABLE_RESTORE
from preview_reader_perf_p1_test import drop_pages, make_large_lantern_world, make_large_synthetic_world
from preview_reader_reimport_test import diag_of, screen_of, selected_book_id
from preview_reader_work_full_test import expect_failure


def chapter_start(binary, world):
    book = make_large_synthetic_world(binary, world, pad_bytes=480_000)
    assert book.stat().st_size > QUICK_BYTES
    # Stop on the crossing itself, before a turn gives the locator a nonzero character.
    steps, _, _ = run(binary, world, (CONFIRM, CONFIRM, *[RIGHT] * 14, POWER), config={
        'script.press-after-paint-ms': '1000', 'script.next-press-after': '2'})
    page = steps[16].one('pages')
    assert page[:2] == (1, 0) and page[3] == 0 and (world / PICTURE).is_file()
    preview_driver.write_conf(world, {'script.press-after-paint-ms': '', 'script.next-press-after': '0',
                                      'script.next-press-ms': '1000', 'card.trace.bytes': '1'})
    return page


def resume(binary, world, page, kind='power-on', picture=False):
    # Include exit so a deferred full hash cannot hide behind the reopen paint.
    steps, calls, log = run(binary, world, (BACK, BACK, RIGHT, BACK, POWER), kind=kind)
    if picture:
        wake = (71, 109, 28) if kind == 'power-on' else (72, 118, 28)
        reopen = (30, 73, 30)
    else:
        wake = (16, 64, 24) if kind == 'power-on' else (17, 73, 24)
        reopen = (10, 61, 34)
    for index, label, (opens, reads, stats) in ((0, 'wake', wake), (2, 'reopen', reopen)):
        step = steps[index]
        assert step.rows['pages'] == [page], f'{kind} {label} lost chapter start'
        assert step.work['refreshes'] == 1, f'{label} unexpected paints: {step.work}'
        assert 0 < step.work['opens'] <= opens and 0 < step.work['reads'] <= reads, f'{label} I/O: {step.work}'
        count = sum(row.startswith('card-stat ') for row in calls[index])
        if index == 0 and kind == 'power-on':
            # Check for a deleted selection before restoring progress. Account
            # for that single probe separately from the reader's I/O budget.
            book = '/newt-sd/Newt/Books/book.epub'
            before_open = calls[index][:calls[index].index('card-open ' + book)]
            assert before_open.count('card-stat ' + book) == 1, 'missing or repeated selection probe'
            count -= 1
        assert count <= stats, f'{label} used {count} stats, expected at most {stats}'
        if not picture:
            step.warm_open()
    assert log.count(SHOWN) == (2 if picture else 0), 'wrong chapter-start resume route'
    source_bytes = sum(epub_bytes(rows) for rows in calls[2:])
    assert source_bytes > 0, 'missing source reads after reopen'
    assert source_bytes <= QUICK_BYTES, f'rehashed after reopen: {source_bytes} bytes'


def insights(binary, world):
    # Re-enter Stats after closing it. Archive validity ends at Back, so require
    # one load per month on each entry, none while paging Dates, Habits or Compare.
    visit = (CONFIRM, DOWN, CONFIRM, LEFT, RIGHT, BACK, LEFT, RIGHT, RIGHT, BACK)
    steps, calls, log = run(binary, world, (BACK, BACK, RIGHT, *visit, *visit),
                            config={'nvs.trace': '1'}, clock=(2028, 1, 15, 14, 0))
    assert steps[1].one('pages')[3] > 0 and screen_of(log) == 0, 'expected Reading and a final Home'
    bound('Reading to Home', steps[2], 8, 32)
    bound('focus Stats', steps[3], 0, 0)
    mutations = ('card-write ', 'card-truncate ', 'card-sync ', 'card-mkdir ', 'card-unlink ', 'card-rename ', 'nvs-')
    assert not any(row.startswith(mutations) for rows in calls[3:] for row in rows), 'Stats wrote to SD or NVS'
    months = sorted(p.name for p in (world / 'card/Newt/Stats').glob('sm*.nrs'))
    for start in (4, 4 + len(visit)):
        end = start + len(visit) - 1
        opened = sorted((index, row.rsplit('/', 1)[1]) for index in range(start, end + 1)
                        for row in calls[index] if row.startswith('card-open /newt-sd/Newt/Stats/sm'))
        assert opened == [(start, month) for month in months], f'archive reads by step: {opened}'
        assert not any(row.startswith('card-stat ') for rows in calls[start:end + 1] for row in rows), (
            'unexpected card stat while browsing Insights')
        bound('enter Stats', steps[start], len(months) + STATS_SNAPSHOT_OPENS, 150)
        for index in range(start + 1, end):
            bound(f'Insights step {index}', steps[index], STATS_SNAPSHOT_OPENS, 6)
        bound('leave Stats', steps[end], 0, 0)


def replace_book(book, original, grow):
    # Only the extra ZIP member changes the size. Preserve the timestamp
    # so the same-size case has to detect the changed chapter itself.
    before = book.stat()
    with zipfile.ZipFile(original) as source, zipfile.ZipFile(book, 'w') as target:
        for info in source.infolist():
            data = source.read(info)
            if info.filename.endswith('one.xhtml'):
                at = data.index(b'<h1>') + 4
                data = data[:at] + b'NEWT' + data[at + 4:]
            target.writestr(info, data)
        if grow:
            target.writestr('more.bin', bytes(4096))
    os.utime(book, ns=(before.st_atime_ns, before.st_mtime_ns))
    assert before.st_size > QUICK_BYTES and (book.stat().st_size != before.st_size) == grow


def replacement(binary, seed, grow):
    with tempfile.TemporaryDirectory() as scratch:
        root = Path(scratch)
        world = root / 'original'
        world.mkdir()
        book = make_large_lantern_world(seed, world)
        preview_driver.write_conf(world, {'telemetry': 'sample'})
        clean = shutil.copytree(world, root / 'clean')
        rust_preview.run(seed, world, SLEEP_IN_BOOK)
        assert (world / PICTURE).is_file()
        drop_pages(world)  # Force the picture probe even if a page cache was written.
        unchanged = shutil.copytree(world, root / 'unchanged')
        (unchanged / 'retained.bin').unlink(missing_ok=True)
        old, log = rust_preview.run(seed, unchanged, ())
        assert SHOWN in log, 'original picture was not usable'
        reference = clean / book.relative_to(world)
        replace_book(book, reference, grow)
        shutil.copy2(book, reference)
        expected, log = rust_preview.run(seed, clean, (CONFIRM, CONFIRM))
        identity = selected_book_id(clean)
        assert screen_of(log) == 4 and expected[-1] != old[-1] and identity != selected_book_id(world)
        for keys in ((), (BACK, BACK)):
            preview_driver.fresh(world)
            (world / 'retained.bin').unlink(missing_ok=True)
            frames, log = rust_preview.run(binary, world, keys)
            if not keys:
                assert SHOWN not in log, 'served stale resume picture'
            assert selected_book_id(world) == identity, 'replacement identity was not committed'
            diag = diag_of(log)
            assert screen_of(log) == 4 and diag['reader_open'] == '1' and diag['current_book'] == identity, diag
            assert frames[-1] == expected[-1], 'replacement differs from clean first page'


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('preview', nargs='?')
    parser.add_argument('--negative-controls', action='store_true')
    args = parser.parse_args()
    binary = rust_preview.FIRMWARE if args.preview else rust_preview.build()
    with tempfile.TemporaryDirectory(prefix='newt-journeys-') as scratch:
        root = Path(scratch)
        seed = root / 'chapter'
        seed.mkdir()
        page = chapter_start(binary, seed)
        for kind in ('power-on', 'deep-sleep'):
            resume(binary, shutil.copytree(seed, root / f'cached-{kind}'), page, kind)
            picture = shutil.copytree(seed, root / f'picture-{kind}')
            drop_pages(picture)
            resume(binary, picture, page, kind, picture=True)
        history = root / 'history'
        history.mkdir()
        seed_history(binary, history)
        insights(binary, shutil.copytree(history, root / 'visits'))
        for grow in (False, True):
            replacement(binary, binary, grow)
        print('PASS chapter start, repeat Insights visits and both large-book replacements', flush=True)
        if args.negative_controls or negative_controls(__file__):
            lost = rust_preview.control([NO_DURABLE_RESTORE], optimize=False)
            expect_failure('power-on wake lost chapter start', resume, lost, shutil.copytree(seed, root / 'lost'), page)
            eager = rust_preview.control([('reader_image_open.rs',
                'if was_active && !session_checkpoint {', 'if false && was_active && !session_checkpoint {',
            )], optimize=False)
            expect_failure('unexpected paints', resume, eager, shutil.copytree(seed, root / 'eager'), page)
            rehash = rust_preview.control([('reader_image_open.rs',
                'let reuse_verified = same_bound_source', 'let reuse_verified = false && same_bound_source',
            )], optimize=False)
            expect_failure('rehashed after reopen', resume, rehash, shutil.copytree(seed, root / 'rehash'), page)
            unbatched = rust_preview.control([
                ('sd_revision.rs', 'self.file.operation().begin_deferred_path_checks();', ''),
                ('sd_revision.rs', 'self.file.operation().finish_deferred_path_checks()', 'true'),
            ], optimize=False)
            expect_failure('stats, expected', resume, unbatched, shutil.copytree(seed, root / 'unbatched'), page)
            uncached = rust_preview.control([('app_runtime/history_cache.rs',
                'slots[index].read(month, out)', 'None::<ArchiveStatus>')], optimize=False)
            expect_failure('archive reads', insights, uncached, history)
            unchecked = rust_preview.control([('reader_image_picture.rs',
                '!self.verify_picture_source_image(home, logical, events) || control.cancelled()',
                'control.cancelled()')], optimize=False)
            expect_failure('served stale resume picture', replacement, unchecked, binary, False)
            stale = rust_preview.control([('reader_image_open.rs',
                'if expected.is_some_and(|expected| expected != digest) {', 'if false {')], optimize=False)
            expect_failure('replacement identity', replacement, stale, binary, True)
            print('PASS controls: lost cold restore, extra paint, rehash, repeated stats, archive rescan, '
                  'stale picture and identity')


if __name__ == '__main__':
    main()
