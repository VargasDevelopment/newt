#!/usr/bin/env python3
"""Reading exits update Home from the verified page on both device profiles."""
from pathlib import Path
import shutil
import tempfile

from preview_reader_wake_support import (
    BACK, CONFIRM, POWER, RIGHT, ROOT, diag_fields, durable_slot,
    preview_binary, preview_driver, rust_preview, u32,
)
from preview_reader_wake_test import _repack_slot
from preview_reader_wake_progress_test import _chapter_boundary_seed
from a4_touch_journey_test import panel_tap
from gate_tier import negative_controls
from page_turn_fixtures import _build_epub, _chapter_xhtml
from preview_reader_exit_budget_test import NO_DURABLE_RESTORE

CACHE = 'card/Newt/Cache/home.nhp'
RESUME = 'card/Newt/State/newt-resume.nrs'
TRACE = {'card.trace': '/newt-sd/Newt', 'card.trace.calls': '1', 'script.next-press-ms': '1500'}


def cold(binary, world, keys=(), **faults):
    preview_driver.fresh(world)
    (world / 'retained.bin').unlink(missing_ok=True)
    (world / 'card-trace.txt').unlink(missing_ok=True)
    preview_driver.write_conf(world, TRACE | faults)
    frames, log = rust_preview.run(binary, world, keys, boot_kind='power-on')
    return frames[-1], log, (world / 'card-trace.txt').read_text().splitlines()


def seed(binary, world, a4=False):
    preview_driver.world(binary, world, preview_driver.parse(['--library-fixture', 'empty']), a4=a4)
    books = world / 'card/Newt/Books'
    books.mkdir(exist_ok=True, parents=True)
    shutil.copyfile(preview_driver.SAMPLE, books / 'Test.epub')
    cold(binary, world, (CONFIRM, CONFIRM, BACK, POWER))
    cold(binary, world, (POWER,))
    assert (world / CACHE).stat().st_size == 1024


def exit_keys(world, a4, direct):
    if not a4:
        return (BACK, RIGHT, POWER) if direct else (BACK, RIGHT, BACK, POWER)
    taps = [panel_tap(112, 660), panel_tap(390, 250), panel_tap(440, 400)]
    if not direct:
        taps.append((0x03a0, 0x0020, 16))
    (world / 'touch.txt').write_text(''.join(f'{x} {y} {ms}\n' for x, y, ms in taps))
    return (*range(10, 10 + len(taps)), POWER)


def projection(binary, world, a4, direct):
    path = world / CACHE
    before = path.read_bytes()
    _, log, trace = cold(binary, world, exit_keys(world, a4, direct))
    assert f'Newt sleep request: resume={4 if direct else 0}, record=valid' in log
    calls = [row.split()[0] for row in trace if row.endswith('/home.nhp')]
    assert calls.count('card-write') == 1 and 'card-unlink' not in calls and 'card-rename' not in calls, calls
    assert not any('home.nhp.' in row for row in trace)
    after = path.read_bytes()
    assert len(after) == 1024
    changed, = [i for i in (0, 512) if after[i:i + 512] != before[i:i + 512]]
    slot = after[changed:changed + 512]
    record, = (world / 'card/Newt/State').glob('nb*.nrs')
    progress, at = durable_slot(record, b'NWTR')
    assert slot[76:84] == progress[at + 40:at + 48] and u32(slot, 80) > 0
    if direct:
        copy = world.with_name(world.name + '-resume')
        shutil.copytree(world, copy)
        _, log, _ = cold(binary, copy)
        diag = diag_fields(log)
        assert diag['reader_open'] == '1' and int(diag['actual_character']) == u32(slot, 80), 'durable page'
        # Route a separate cold boot to Home without changing the reading position.
        (world / RESUME).unlink()
    slow_world = shutil.copytree(world, world.with_name(world.name + '-miss'))
    hit, _, fast = cold(binary, world)
    assert not any('/Cache/Meta/' in row for row in fast), 'Home missed'
    assert path.read_bytes() == after
    path = slow_world / CACHE
    path.unlink()
    reference, _, slow = cold(binary, slow_world)
    assert hit == reference
    for op in ('card-open ', 'card-read '):
        assert sum(row.startswith(op) for row in fast) < sum(row.startswith(op) for row in slow)
    # Home's own publisher derives the exact title, chapter and percent from Meta.
    cold(binary, slow_world, (POWER,))
    assert slot[16:440] == path.read_bytes()[16:440], 'projection differs from Meta'
    if direct:
        damaged = [slot[:230] + bytes(282), slot[:508] + bytes(4)]
        for field in ('policy_xor', 'sdk_xor', 'digest_xor', 'name_xor', 'char_delta'):
            damaged.append(_repack_slot(slot, title=b'Wrong book', **{field: 1}))
        for bad in damaged:
            pair = after[:changed] + bad + after[changed + 512:]
            (world / CACHE).write_bytes(pair)
            frame, _, fallback = cold(binary, world)
            assert frame == reference and any('/Cache/Meta/' in row for row in fallback)
            assert (world / CACHE).read_bytes() == pair


def peer_writes(binary, world):
    _, _, rows = cold(binary, world, (BACK, RIGHT, BACK, BACK, RIGHT, POWER))
    writes = [line for line in rows if line.startswith('card-write ') and '/Cache/Meta/' in line]
    # One changed locator per turn. Each sealed identity has a payload and a footer.
    assert sum(line.endswith('.CTM') for line in writes) == 4, 'duplicate chapter write'
    assert not any(line.endswith('.PTM') for line in writes), 'unchanged estimate'


def card_return(binary, world):
    # Remove the card before the first exit can publish. After reinsertion
    # in this process both the missed peer and the new place need identities.
    _, _, rows = cold(binary, world, (BACK, RIGHT, BACK, BACK, RIGHT, POWER), **{
        'card.remove.read': 'home.nhp', 'card.remove.after_press': '3', 'card.return.press': '3',
    })
    cut = rows.index('removed /newt-sd/Newt/Cache/home.nhp')
    writes = [i for i, row in enumerate(rows) if row.startswith('card-write ') and row.endswith('.CTM')]
    assert len(writes) == 4 and min(writes) > cut, 'missing peer after card return'
    assert sum(row.startswith('card-write ') and row.endswith('/home.nhp') for row in rows) == 1


def neighbor(binary, world):
    turns, expected, _, _ = _chapter_boundary_seed(binary, world)
    for refuse in (False, True):
        card = shutil.copytree(world, world.with_name(f'neighbor-{refuse}'))
        faults = {'store.refuse': 'card-write:/newt-sd/Newt/Cache/home.nhp'} if refuse else {}
        _, _, rows = cold(binary, card, (BACK, *(RIGHT,) * turns, POWER), **faults)
        writes = [line for line in rows if line.startswith('card-write ') and '/Cache/Meta/' in line]
        assert sum(line.endswith('.CTM') for line in writes) == 2, writes
        assert sum(line.endswith('.PTM') for line in writes) == 2, writes
        (card / RESUME).unlink()
        frame, _, rows = cold(binary, card)
        assert frame == expected and any('/Cache/Meta/' in row for row in rows) == refuse


def wake_during_exit(binary, world):
    before = (world / CACHE).read_bytes()
    _, log, rows = cold(binary, world, (BACK, RIGHT, POWER), **{
        'sleep.wake_on_path': 'home.nhp', 'sleep.wake_on_operation': 'card-open',
    })
    assert 'Newt sleep request: resume=4, record=valid' in log
    tap = rows.index('wake-tap /newt-sd/Newt/Cache/home.nhp')
    assert not any(row.startswith(('card-write ', 'card-unlink ', 'card-rename '))
                   and '/Cache/' in row for row in rows[tap + 1:])
    assert (world / CACHE).read_bytes() == before


def no_chapter(binary, world):
    preview_driver.world(binary, world, preview_driver.parse(['--library-fixture', 'empty']))
    books = world / 'card/Newt/Books'
    books.mkdir(exist_ok=True, parents=True)
    (books / 'Untitled.epub').write_bytes(_build_epub(
        'no-chapter', 'Without a TOC', [('one.xhtml', 'One', _chapter_xhtml('One', 0, 4, seed=274))],
        toc_entries=[]))
    _, log, _ = cold(binary, world, (CONFIRM, CONFIRM, RIGHT, BACK, POWER))
    assert 'Newt sleep request: resume=0, record=valid' in log
    assert list((world / 'card/Newt/State').glob('nb*.nrs'))
    assert not (world / CACHE).exists(), 'cached a generated section on exit'
    cold(binary, world, (POWER,))
    assert not (world / CACHE).exists(), 'cached a generated section on Home sleep'


def refused_destination(binary, world):
    # Start with a durable Reading destination so Back must replace it.
    cold(binary, world, (BACK, POWER))
    _, _, rows = cold(binary, world, (RIGHT, BACK), **{
        'store.refuse': 'card-write:/newt-sd/Newt/State/newt-resume.nrs',
    })
    assert any(row.startswith('card-write ') and row.endswith('/newt-resume.nrs') for row in rows)
    assert any(row.startswith('card-write ') and row.endswith('.CTM') for row in rows), 'no capture'
    assert 'card-unlink /newt-sd/Newt/Cache/home.nhp' in rows and not (world / CACHE).exists(), 'destination'


def refused(binary, world):
    before = (world / CACHE).read_bytes()
    _, log, trace = cold(binary, world, (BACK, RIGHT, POWER),
                         **{'store.refuse': 'card-write:/newt-sd/Newt/State/nb'})
    assert 'storage-warning=1' in log
    assert not any(row.startswith('card-write ') and row.endswith('/home.nhp') for row in trace)
    assert not (world / CACHE).exists() or (world / CACHE).read_bytes() == before


def main():
    binary = preview_binary()
    with tempfile.TemporaryDirectory(prefix='home-projection-', dir=ROOT / '.build') as scratch:
        root = Path(scratch)
        for a4, firmware in ((False, binary), (True, rust_preview.build(a4=True))):
            source = root / ('a4' if a4 else 'x3')
            seed(firmware, source, a4)
            for direct in (True, False):
                world = shutil.copytree(source, source.with_name(f'{source.name}-{direct}'))
                projection(firmware, world, a4, direct)
            print(f'PASS {"A4" if a4 else "X3"} Reading sleep and Back update one Home sector')
        peer_writes(binary, shutil.copytree(root / 'x3', root / 'peers'))
        card_return(binary, shutil.copytree(root / 'x3', root / 'pull'))
        wake_during_exit(binary, shutil.copytree(root / 'x3', root / 'wake'))
        neighbor(binary, root / 'neighbor')
        no_chapter(binary, root / 'no-chapter')
        refused(binary, shutil.copytree(root / 'x3', root / 'refused'))
        refused_destination(binary, shutil.copytree(root / 'x3', root / 'destination'))
        print('PASS same and neighboring chapters, card return, wake, refused projection and failed checkpoint')
        if negative_controls(__file__):
            broken = rust_preview.control([NO_DURABLE_RESTORE], optimize=False)
            try:
                projection(broken, shutil.copytree(root / 'x3', root / 'no-restore'), False, True)
            except AssertionError as error:
                assert str(error) == 'durable page', error
            else:
                raise AssertionError('lost durable restore went undetected')
            unchecked = ('reader_image_home.rs', 'if ready && capture.percent <= 100',
                         'if { let _ = ready; true } && capture.percent <= 100')
            broken = rust_preview.control([unchecked], optimize=False)
            try:
                refused_destination(broken, shutil.copytree(root / 'x3', root / 'no-gate'))
            except AssertionError as error:
                assert str(error) == 'destination', error
            else:
                raise AssertionError('unconfirmed destination was not checked')
            stale = ('reader_image_exit.rs', 'self.capture_exit_metadata(&peers, mount);',
                     'self.capture_exit_metadata(&peers, mount.wrapping_sub(2));')
            unchecked = ('reader_image_checkpoint.rs', ' || capture.mount != home.bus.board.sd_mount_generation()', '')
            for bypass in (False, True):
                firmware = rust_preview.control([stale, unchecked] if bypass else [stale], optimize=False)
                world = shutil.copytree(root / 'x3', root / f'mount-{bypass}')
                _, _, rows = cold(firmware, world, (BACK, RIGHT, POWER))
                published = any(row.startswith('card-write ') and row.endswith('/home.nhp') for row in rows)
                assert published == bypass, 'card swap guard'
            print('PASS negative controls for durable restore, unconfirmed destination and obsolete card mount')


if __name__ == '__main__':
    main()
