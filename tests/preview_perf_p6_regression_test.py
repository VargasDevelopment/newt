#!/usr/bin/env python3
"""Bound X3 card work and paints across the eleven Reading and eight system journeys."""
from functools import partial
from pathlib import Path
import shutil
import subprocess
import tempfile

from preview_reader_wake_support import (
    BACK, CONFIRM, LEFT, POWER, RIGHT, SHOWN, WAIT_MINUTE, preview_binary, preview_driver, rust_preview,
)
from gate_tier import negative_controls
import host_common
from preview_driver import DOWN
from preview_perf_p2b_test import SHORT_83
from preview_reader_exit_budget_test import NO_DURABLE_RESTORE
from preview_reader_perf_p1_test import make_large_synthetic_world
from preview_reader_inline_ascent_test import make_synthetic_epub as inline_ascent
from preview_reader_picture_notes_test import PICTURES, make_epub
from preview_reader_reflow_test import make_synthetic_epub as reflow, settings_keys
from preview_reader_reimport_test import screen_of
from preview_reader_small_caps_test import make_synthetic_epub as small_caps
from preview_reader_work_full_test import ACTION_HIT, boot, expect_failure, parse_log, same_chapter

QUICK_BYTES = 128 * 1024
# Each Stats snapshot opens the ledger and both import records.
STATS_SNAPSHOT_OPENS = 3
EPUB = '/newt-sd/Newt/Books/book.epub'
CACHE = '/newt-sd/Newt/Cache/'
TRACE = {'card.trace': '/', 'card.trace.calls': '1', 'card.trace.time': '1',
         'card.trace.paint': '1', 'work.trace': '1', 'telemetry': 'sample'}


def check_mount():
    # The preview fakes the board and sd_shared_bus_test.cpp covers only X3 SPI.
    # Exercise the actual mount entry points on both targets.
    board = (host_common.ROOT / 'rust/salamander/board/native/board.cpp').read_text()
    source = board[board.index('static int32_t mount_sd('):board.index('int32_t nb_frame(')]
    with host_common.fixture_build_root('sd-mount') as scratch:
        program = scratch / 'mount'

        def mount(code, a4):
            (scratch / 'mount.inc').write_text(code)
            subprocess.run([host_common.COMPILER, '--no-default-config', '-std=c++17', '-Wall', '-Werror',
                            f'-DFREEINK_DEVICE_EEGO_A4={a4}', '-I', scratch,
                            Path(__file__).with_name('sd_mount.cpp'), '-o', program], check=True)
            return subprocess.run([program], cwd=scratch, capture_output=True, text=True)

        for a4 in (0, 1):
            result = mount(source, a4)
            assert result.returncode == 0, result.stderr
            if negative_controls(__file__):
                result = mount(source.replace('return status;', '::mkdir("/newt-sd/Newt", 0700); return status;'), a4)
                assert result.returncode != 0 and 'mount attempted mkdir' in result.stderr, result.stderr


def run(binary, world, keys, *, kind='power-on', config=None, clock=None):
    preview_driver.fresh(world)
    if kind == 'power-on':
        (world / 'retained.bin').unlink(missing_ok=True)
    if clock:
        preview_driver.set_clock(world, False, clock)
    path = world / 'card-trace.txt'
    path.unlink(missing_ok=True)
    preview_driver.write_conf(world, TRACE | (config or {}))
    log = boot(binary, world, keys, kind=kind, reason='sleep' if keys and keys[-1] == POWER else 'idle')
    steps = parse_log(log, list(range(len(keys) + 1)))
    calls = [[]]
    for line in path.read_text().splitlines():
        _, row = line.split(' ', 1)
        if row == 'physical /':
            calls.append([])
        else:
            calls[-1].append(row)
    assert len(calls) == len(steps), 'missing card trace press boundary'
    check_cache(world, calls)
    return steps, calls, log


def bound(label, step, opens, reads, refreshes=1):
    work = step.work
    assert work['opens'] <= opens and work['reads'] <= reads, f'{label} exceeded {opens} opens or {reads} reads: {work}'
    assert 0 < work['refreshes'] <= refreshes, f'{label} unexpected paints: {work}'


def uncached_chapter(label, step, opens, reads, writes):
    bound(label, step, opens, reads, 2)
    assert step.one('layouts')[0] > 0, f'{label} did not lay out a chapter'
    assert 0 < step.work['writes'] <= writes, f'{label} write budget: {step.work}'


def populate(cache):
    # Put the target records behind the same 350 entries as the FAT32 benchmark.
    for folder, extensions, count in (('Pages', ('FBP',), 100), ('Meta', ('NPE', 'NSM', 'NCI'), 50),
                                      ('Imported', ('SHN', 'RCP'), 50)):
        directory = cache / folder
        directory.mkdir(parents=True, exist_ok=True)
        for i in range(count):
            stem = 'ZZZZZZ' + chr(ord('A') + i // 26) + chr(ord('A') + i % 26)
            for extension in extensions:
                (directory / f'{stem}.{extension}').touch()
    (cache / 'SHORT83.OK').touch()


def check_name(relative):
    # The single resume picture uses a fixed .tmp file outside the indexed caches.
    if relative in ('home.nhp', 'resume.pic', 'resume.pic.tmp', 'SHORT83.OK', 'Library/books.nlb'):
        return
    folder, _, name = relative.partition('/')
    assert folder in SHORT_83 and SHORT_83[folder].fullmatch(name), f'unexpected cache name: {relative}'


def check_cache(world, calls):
    for step in calls:
        for row in step:
            op, _, path = row.partition(' ')
            if op not in ('card-write', 'card-rename') or not path.startswith(CACHE):
                continue
            check_name(path.removeprefix(CACHE))
    # The trace names a rename's source. Check its published destination too.
    cache = world / 'card/Newt/Cache'
    for path in cache.rglob('*'):
        if path.is_file():
            check_name(path.relative_to(cache).as_posix())


def cross_and_sleep(binary, world):
    book = make_large_synthetic_world(binary, world, pad_bytes=480_000)
    assert book.stat().st_size > QUICK_BYTES
    populate(world / 'card/Newt/Cache')
    # R5, R7, S7. Outrun prefetch, cross into chapter two and sleep on its next page.
    keys = (CONFIRM, CONFIRM, *[RIGHT] * 15, POWER)
    steps, calls, log = run(binary, world, keys, config={
        'script.press-after-paint-ms': '1000', 'script.next-press-after': '2'})
    assert 'Newt sleep request: resume=4, record=valid' in log
    assert steps[2].one('pages')[:2] == (0, 0)
    bound('new book', steps[2], 55, 138, 2)
    assert steps[16].one('pages')[:2] == (1, 0)
    uncached_chapter('chapter cross', steps[16], 6, 60, 24)
    page = steps[17].cached_turn()
    assert page[:2] == (1, 1) and page[3] > 0
    bound('sleep', steps[18], 23, 87)
    for folder in SHORT_83:
        assert any(row.startswith(f'card-write {CACHE}{folder}/') for step in calls for row in step), folder
    preview_driver.write_conf(world, {'script.press-after-paint-ms': '', 'script.next-press-after': '0',
                                      'script.next-press-ms': '1000', 'card.trace.bytes': '1'})
    return page


def epub_bytes(rows):
    sizes = [int(row.split()[1]) for row in rows
             if row.startswith('read-bytes ') and row.endswith(' ' + EPUB)]
    assert len(sizes) == rows.count('card-read ' + EPUB), 'incomplete EPUB byte trace'
    return sum(sizes)


def reading(binary, world, kind, page, picture=False):
    # R1, R3, R6, R9, S8. Back twice must restore exactly the same page without Opening.
    keys = (BACK, BACK, RIGHT, BACK, POWER)
    steps, calls, log = run(binary, world, keys, kind=kind)
    assert 'card-mount /newt-sd/' in calls[0]
    assert not any(row.startswith('card-mkdir ') for row in calls[0]), 'Reading wake attempted mkdir'
    assert steps[0].rows['pages'] == [page], 'did not restore the saved page'
    assert steps[2].one('pages') == page, 'reopen lost the saved page'
    for index, label, opens, reads in ((0, 'wake', 17, 73), (2, 'reopen', 10, 61)):
        rows = calls[index]
        foreground = epub_bytes(rows[:rows.index('paint /newt-sd/Newt')])
        assert 0 < foreground <= QUICK_BYTES, f'{label} foreground EPUB bytes: {foreground}'
        assert sum(row.startswith('card-stat ') for row in rows) <= 34, f'{label} stat storm'
        if picture:
            bound(label, steps[index], 72, 118)
        else:
            steps[index].warm_open()
            bound(label, steps[index], opens, reads)
    assert log.count(SHOWN) == (2 if picture else 0), 'wrong resume route'
    # Wake may finish the digest after paint. Home must retain it through reopen and exit.
    assert sum(epub_bytes(rows) for rows in calls[2:]) <= QUICK_BYTES, 'rehashed after reopen'
    same_chapter(page, steps[3].one('pages'), 1)
    if not picture:
        steps[3].cached_turn()
        bound('turn', steps[3], 1, 5)
        bound('exit', steps[4], 18, 96)
    assert 'Newt sleep request: resume=0, record=valid' in log
    # R2, S8. Verify a hit, so a skipped Home projection cannot satisfy the zero-Meta budget.
    home, trace, log = run(binary, world, (), kind=kind)
    assert screen_of(log) == 0 and 'card-read ' + CACHE + 'home.nhp' in trace[0]
    assert not any('/Cache/Meta/' in row for row in trace[0]), 'Home walked Meta'
    # The only extra open on idle Home is the absent CrossPoint log.
    probes = trace[0].count('card-open /newt-sd/.crosspoint/reading_sessions.jsonl')
    assert probes == 1, f'expected one CrossPoint check per mount, got {probes}'
    bound('Home', home[0], 19 + probes, 49)


def reader_menu(binary, world):
    # R10, R11, R8. Return from Menu, toggle Slim bar, then jump two chapters.
    preview_driver.write_conf(world, {'script.next-press-ms': ''})
    menu = (CONFIRM, BACK)
    settings = settings_keys(slim_presses=1)
    jump = (CONFIRM, RIGHT, CONFIRM, RIGHT, RIGHT, CONFIRM)
    keys = (*menu, *settings, *jump, BACK)
    steps, _, log = run(binary, world, keys, kind='deep-sleep')
    assert screen_of(log) == 0
    bound('Menu return', steps[len(menu)], 0, 0)
    bound('layout change', steps[len(menu) + len(settings)], 16, 215, 2)
    target = steps[len(keys) - 1]
    assert target.one('pages')[:2] == (3, 0)
    # This step also includes idle prefetch of the next chapter.
    uncached_chapter('chapter jump', target, 18, 681, 65)
    # S1, S6, S2, S4. Books → Add books → Books → Home, then commit Time format.
    keys = (CONFIRM, LEFT, CONFIRM, BACK, BACK, RIGHT, RIGHT, CONFIRM, DOWN, CONFIRM, BACK)
    steps, _, log = run(binary, world, keys)
    assert 'LIBRARY result=ok books=1 ' in log and screen_of(log) == 0
    for index in range(1, len(keys) + 1):
        bound(f'shell press {index}', steps[index], 4, 7)
    assert steps[10].work['syncs'] == 2, 'missing Settings commit'
    # R4. Opening the same book from Books must find the chapter just visited.
    steps, _, _ = run(binary, world, (CONFIRM, CONFIRM))
    assert steps[2].warm_open() == target.one('pages')
    bound('existing book', steps[2], 19, 234, 2)


def cached_frames(binary):
    # Use the same source and battery state on both sides. Only the second open has sealed pages.
    for make_book in (inline_ascent, small_caps, reflow, partial(make_epub, body=PICTURES)):
        with tempfile.TemporaryDirectory(prefix='newt-cached-frame-') as scratch:
            world = Path(scratch)
            preview_driver.first_boots(binary, world, [preview_driver.SKIP_QUICK_START])
            books = world / 'card/Newt/Books'
            books.mkdir(parents=True, exist_ok=True)
            make_book(books / 'book.epub')
            first, _, _ = run(binary, world, (CONFIRM, CONFIRM))
            first[2].missed_page()
            frame = (world / 'frame.pbm').read_bytes()
            restored, _, log = run(binary, world, ())
            hit = restored[0]
            assert screen_of(log) == 4 and hit.one('actions')[1] & ACTION_HIT, make_book
            assert hit.one('layouts') == (0,) and set(hit.rows['pages']) == {first[2].one('pages')}, make_book
            assert (world / 'frame.pbm').read_bytes() == frame, f'cached frame differs for {make_book}'


def seed_history(binary, world):
    preview_driver.world(binary, world, preview_driver.parse(['--library-fixture', 'healthy']))
    for i in range(25):
        preview_driver.fresh(world)
        preview_driver.set_clock(world, False, (2026 + i // 12, i % 12 + 1, 10, 12, 30))
        turn = RIGHT if i % 2 == 0 else LEFT
        rust_preview.run(binary, world, (CONFIRM, CONFIRM, WAIT_MINUTE, turn, WAIT_MINUTE, BACK))
    assert len(list((world / 'card/Newt/Stats').glob('sm*.nrs'))) == 24


def stats(binary, world):
    # S3, S5. Calendar → closed year → Rings, then Activity → Habits → Activity → Compare.
    visit = (CONFIRM, CONFIRM, LEFT, CONFIRM, BACK, DOWN, LEFT, LEFT, RIGHT, RIGHT, RIGHT, CONFIRM, BACK)
    steps, calls, log = run(binary, world, (RIGHT, *visit, *visit), config={'nvs.trace': '1'},
                            clock=(2028, 1, 15, 14, 0))
    assert screen_of(log) == 0
    mutations = ('card-write ', 'card-truncate ', 'card-sync ', 'card-mkdir ', 'card-unlink ', 'card-rename ', 'nvs-')
    assert not any(row.startswith(mutations) for rows in calls for row in rows), 'Stats wrote to SD or NVS'
    expected = [f'card-open /newt-sd/Newt/Stats/sm{y}{m:02}.nrs' for y in (2026, 2027) for m in range(1, 13)]
    for start in (2, 2 + len(visit)):
        opens = [row for rows in calls[start:start + len(visit)] for row in rows
                 if row.startswith('card-open /newt-sd/Newt/Stats/sm')]
        assert sorted(opens) == expected, f'expected one archive open per month per visit: {opens}'
        bound('Stats entry', steps[start], len(expected) + STATS_SNAPSHOT_OPENS, 150)
        bound('Calendar', steps[start + 1], 2 * STATS_SNAPSHOT_OPENS, 12, 2)
        for i in (2, 3, 4, 5, 6, 8, 9):
            bound(f'Stats press {i}', steps[start + i], STATS_SNAPSHOT_OPENS, 6)
        # Insights clamps at Habits and Compare. Only Compare also ignores Confirm (no Dates).
        for i in (7, 10, 11):
            work = steps[start + i].work
            assert work['opens'] == work['reads'] == work['refreshes'] == 0, f'wrong Insights route: {i} {work}'
        bound('leave Stats', steps[start + len(visit) - 1], 0, 0)


def main():
    check_mount()
    binary = preview_binary()
    cached_frames(binary)
    with tempfile.TemporaryDirectory(prefix='newt-perf-') as scratch:
        root = Path(scratch)
        seed = root / 'seed'
        seed.mkdir()
        page = cross_and_sleep(binary, seed)
        for kind in ('power-on', 'deep-sleep'):
            reading(binary, shutil.copytree(seed, root / kind), kind, page)
        reader_menu(binary, shutil.copytree(seed, root / 'menu'))
        picture = shutil.copytree(seed, root / 'picture')
        active, = [p for p in (picture / 'card/Newt/Cache/Pages').glob('*.FBP') if p.stat().st_size]
        active.unlink()
        reading(binary, shutil.copytree(picture, root / 'fallback'), 'power-on', page, picture=True)
        history = root / 'history'
        history.mkdir()
        seed_history(binary, history)
        stats(binary, history)
        print('PASS: large-book wake, reopen, turns, populated cache, Home and Stats')
        if negative_controls(__file__):
            direct = rust_preview.control([], optimize=False, dependencies=[(
                'phased-reader/src/reader_phased.rs',
                'while !bytes.is_empty() {',
                'if self.used == 0 { return self.store.write(bytes); } while !bytes.is_empty() {',
            )])
            crossing = root / 'direct-cross'
            crossing.mkdir()
            expect_failure('chapter cross write budget', cross_and_sleep, direct, crossing)
            expect_failure('chapter jump write budget', reader_menu, direct, shutil.copytree(seed, root / 'direct-jump'))
            broken = rust_preview.control([NO_DURABLE_RESTORE], optimize=False)
            expect_failure('did not restore', reading, broken, shutil.copytree(seed, root / 'lost'), 'power-on', page)
            eager = rust_preview.control([('reader_verification.rs',
                'u64::from(pending.bytes - pending.offset) <= newt_phased_reader::QUICK_VERIFY_BYTES',
                'pending.bytes >= pending.offset')], optimize=False)
            expect_failure('foreground EPUB bytes', reading, eager, picture, 'power-on', page, True)
            # Cached pages skip the picture digest. Force a full range read on verified reuse.
            full_range = rust_preview.control([], optimize=False, dependencies=[(
                'phased-reader/src/reader_indexed.rs',
                'verify_slice(&mut action, &mut budget, at, count)?;',
                'verify_slice(&mut action, &mut budget, at, count)?; let _ = action.verify_range(0, file_size);',
            )])
            expect_failure('reopen foreground EPUB bytes', reading, full_range, seed, 'power-on', page)
            uncached = rust_preview.control([('app_runtime/history_cache.rs',
                'slots[index].read(month, out)', 'None::<ArchiveStatus>')], optimize=False)
            expect_failure('one archive open', stats, uncached, history)
            print('PASS controls: unbuffered cross and jump, lost cold restore, eager hash and repeated archive reads detected')


if __name__ == '__main__':
    main()
