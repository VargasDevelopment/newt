#!/usr/bin/env python3
"""Wake opens interrupted by input, card faults, or a return to Home.

The host preview runs the real firmware over C fakes. Its injected presses
and read delays exercise the open logic. Timing on an X3 needs device proof."""
import binascii
import functools
from pathlib import Path
import shutil
import struct
import tempfile

from preview_reader_wake_support import (
    BACK, BACK_AT_OPEN, CONFIRM, LEFT, POWER, RIGHT, SLEEP_IN_BOOK, WAKE_IN_BOOK, WAIT_MINUTE,
    check_cases, check_controls, diag_fields, durable_slot, eligible,
    preview_binary, preview_driver, projection_seed, rust_preview, u32, write_slot,
)
from gate_tier import negative_controls  # noqa: E402
from preview_reader_wake_progress_test import reseal_sleep


@functools.cache
def play(binary, keys, no_hints=False, **conf):
    """(final frame, serial log of the wake) of one fresh SD-library world.
    no_hints deletes the book's source hints before the wake, so its open
    hashes the whole book."""
    with tempfile.TemporaryDirectory(prefix='newt-wake-') as scratch:
        directory = Path(scratch)
        options = preview_driver.parse(['--library-fixture', 'healthy'])
        preview_driver.world(binary, directory, options)
        preview_driver.write_conf(directory, conf)
        boot = 'power-on'
        if no_hints:
            rust_preview.run(binary, directory, SLEEP_IN_BOOK)
            hints = list(directory.glob('card/Newt/Cache/Imported/*.SHN'))
            assert hints, 'the first open recorded no source hints'
            for path in hints:
                path.unlink()
            keys, boot = keys[len(WAKE_IN_BOOK):], 'deep-sleep'
        frames, log = rust_preview.run(binary, directory, keys, boot)
        if conf.get('freeze') == 'open.back':
            assert (directory / 'exit.txt').read_text().strip() == 'freeze', 'wake did not freeze after Back'
        return frames[-1], log


def page(binary):
    return play(binary, WAKE_IN_BOOK)[0]


# Each case returns None when the firmware behaved, else what went wrong.
def back_goes_home(binary):
    """Back during the wake's open: the first frame painted after it is Home,
    and Home shows the book's cover."""
    # Interrupt the warm Pages route while full-book verification is pending.
    during_open = {'telemetry': 'sample', 'open.back': '/Pages/', 'open.after_refresh': '0'}
    home, log = play(binary, WAKE_IN_BOOK, **during_open)
    if eligible(log) is not True:
        return 'Home hides the cover after Back stops the wake open'
    flashed, _ = play(binary, WAKE_IN_BOOK, **during_open, freeze='open.back')
    if flashed != home:
        return 'the stopped open paints a frame before Home'


def confirm_then_back(binary):
    """Confirm then Back during the open, which leaves the reader shown with no
    input pending: it reopens the book, and a later press still turns the page."""
    turned, _ = play(binary, (*WAKE_IN_BOOK, RIGHT), **BACK_AT_OPEN, **{'open.confirm': '1'})
    if turned != play(binary, (*WAKE_IN_BOOK, RIGHT))[0]:
        return 'the reader does not reopen the book after Confirm and Back'


def back_while_hashing(binary):
    """Back while the open hashes a book with no source hints: Home shows the
    book's cover."""
    _, log = play(binary, WAKE_IN_BOOK, no_hints=True, **BACK_AT_OPEN)
    if eligible(log) is not True:
        return 'Home hides the cover after Back stops the hashing'


def read_failure(binary):
    """A failed read after the wake paints the read-failure frame."""
    failed, log = play(binary, WAKE_IN_BOOK, **{'open.eio': '/Books/', 'open.after_refresh': '0'})
    if failed in (page(binary), play(binary, WAKE_IN_BOOK, **BACK_AT_OPEN)[0]):
        return 'a failed read after the wake paints no read-failure frame'
    if 'reader_status=1 ' not in log.split(' DIAG ')[-1]:
        return 'a picture verification read error was not reported as an I/O failure'
    if 'STATUS screen=4 gen=1 ' not in log:
        return 'a terminal picture verification error refreshed a working card'


def timeout(binary):
    """An open past its budget is a failure, not a pause: it paints the
    read-failure frame too."""
    stalled, _ = play(binary, WAKE_IN_BOOK, **{'open.slow': '/Books/'})
    if stalled in (page(binary), play(binary, WAKE_IN_BOOK, **BACK_AT_OPEN)[0]):
        return 'a timed-out open paints no read-failure frame'


def read_after_cancel(binary):
    """Read after the cancel opens the book as a plain wake does. A successful
    open replaces the reader's backing anyway; the start-of-open reset guards
    only its early returns, so this case has no control."""
    reopened, _ = play(binary, (*WAKE_IN_BOOK, BACK), **BACK_AT_OPEN)
    if reopened != page(binary):
        return 'Read after the cancel does not show the book page'


def cold_resume_skips_home_records(binary):
    with tempfile.TemporaryDirectory(prefix='newt-home-cold-') as scratch:
        directory = Path(scratch)
        projection_seed(binary, directory)
        progress, = (directory / 'card/Newt/State').glob('nb*.nrs')
        durable, slot = durable_slot(progress, b'NWTR')
        saved = str(u32(durable, slot + 44))
        assert int(saved) > 0, 'fixture must save a position past the first page'
        (directory / 'retained.bin').unlink(missing_ok=True)
        preview_driver.write_conf(directory, {'card.trace': '/newt-sd/Newt', 'card.trace.reads': '1'})
        _, log = rust_preview.run(binary, directory, (), boot_kind='power-on')
        trace = (directory / 'card-trace.txt').read_text().splitlines()
    diag = diag_fields(log)
    if diag.get('restored') != '1' or diag.get('reader_open') != '1' or diag.get('actual_character') != saved:
        return f'cold boot did not open at the durable position ({diag})'
    first_book = next(i for i, line in enumerate(trace) if line.startswith('open /newt-sd/Newt/Books/'))
    # The host fake has file reads, so Virtual X3 measures the separate FAT block count.
    reads = sum(line.startswith(('read /newt-sd/Newt/Cache/Meta/', 'read /newt-sd/Newt/Cache/home.nhp'))
                for line in trace[:first_book])
    if reads != 0:
        return f'confirmed cold resume reads {reads} Home metadata chunks before opening the book'


def deferred_home_records_on_fallback(binary):
    with tempfile.TemporaryDirectory(prefix='newt-home-fallback-') as scratch:
        root = Path(scratch)
        seed = root / 'seed'
        seed.mkdir()
        projection_seed(binary, seed)
        (seed / 'card/Newt/Cache/home.nhp').unlink(missing_ok=True)
        expected = {}
        for records in ('valid', 'missing', 'corrupt'):
            for route in ('home', 'failed-open', 'back-home', 'sleep', 'back-then-power', 'power-during-open'):
                directory = root / f'{records}-{route}'
                shutil.copytree(seed, directory)
                meta = directory / 'card/Newt/Cache/Meta'
                semantic = list(meta.glob('*.NSM')) + list(meta.glob('*.NPE'))
                assert semantic
                for path in semantic:
                    if records == 'missing':
                        path.unlink()
                    elif records == 'corrupt':
                        path.write_bytes(b'broken')
                if route in ('home', 'sleep'):
                    # Keep the same selected book and progress and ask startup
                    # to show Home with no saved destination or retained words.
                    (directory / 'retained.bin').unlink(missing_ok=True)
                    (directory / 'card/Newt/State/newt-resume.nrs').unlink()
                    keys = () if route == 'home' else (POWER,)
                    frames, _ = rust_preview.run(binary, directory, keys)
                    expected[records, route] = frames[-1]
                    continue
                if route == 'failed-open':
                    preview_driver.write_conf(directory, {'open.eio': '/Books/', 'open.after_refresh': '0'})
                    frames, log = rust_preview.run(binary, directory, (BACK,), boot_kind='deep-sleep')
                    diag = diag_fields(log)
                    if diag.get('restored') != '1' or diag.get('reader_open') != '0':
                        return f'fixture did not fail a restored open ({diag})'
                    reference = expected[records, 'home']
                elif route == 'back-home':
                    preview_driver.write_conf(directory, BACK_AT_OPEN)
                    frames, _ = rust_preview.run(binary, directory, (), boot_kind='deep-sleep')
                    reference = expected[records, 'home']
                elif route == 'back-then-power':
                    preview_driver.write_conf(directory, {'card.back': '/Books/', 'card.button': f'{BACK},{POWER}'})
                    frames, log = rust_preview.run(binary, directory, (), boot_kind='deep-sleep')
                    if 'Newt sleep request: resume=0, record=valid' not in log:
                        return 'Back followed by Power during open did not sleep at Home'
                    reference = expected[records, 'sleep']
                else:
                    preview_driver.write_conf(directory, {'open.back': '/Books/', 'open.button': str(POWER)})
                    frames, log = rust_preview.run(binary, directory, (), boot_kind='deep-sleep')
                    if (directory / 'exit.txt').read_text().strip() != 'sleep':
                        return 'Power did not reach sleep during the restored open'
                    if 'Newt sleep request: resume=4, record=valid' not in log:
                        return 'Power during a restored open did not keep the reading wake destination'
                    if frames[-1] == expected[records, 'sleep']:
                        return 'Power during a restored open painted the Home backdrop'
                    continue
                if frames[-1] != reference:
                    return f'{route} lost the saved Home projection with {records} metadata'
        if expected['valid', 'home'] == expected['missing', 'home']:
            return 'fixture Home frame does not show its cached projection'
        if expected['valid', 'sleep'] == expected['missing', 'sleep']:
            return 'fixture sleep frame does not show its cached projection'
        if any(expected['missing', route] != expected['corrupt', route] for route in ('home', 'sleep')):
            return 'corrupt Home metadata did not use the missing-record fallback'


def turned_page_home_matches_unslept(binary):
    """A wake that turns a page shows the Home and sleep screens of the same
    pages read without the sleep: the lookup it skipped never comes back."""
    with tempfile.TemporaryDirectory(prefix='newt-home-turned-') as scratch:
        root = Path(scratch)
        seed, plain = root / 'seed', root / 'plain'
        seed.mkdir()
        projection_seed(binary, seed)
        for exit_key in (BACK, POWER):
            shutil.rmtree(plain, ignore_errors=True)
            plain.mkdir()
            preview_driver.world(binary, plain, preview_driver.parse(['--library-fixture', 'healthy']))
            unslept, _ = rust_preview.run(binary, plain, (CONFIRM, CONFIRM, RIGHT, RIGHT, exit_key))
            woken = root / f'woken-{exit_key}'
            shutil.copytree(seed, woken)
            frames, _ = rust_preview.run(binary, woken, (RIGHT, exit_key), boot_kind='deep-sleep')
            if frames[-1] != unslept[-1]:
                return f'a wake and a turned page change the screen after key {exit_key}'


def no_progress_wake_matches_home(binary):
    """With no saved progress, a wake whose open fails shows the Home that a
    start on Home shows: no chapter or percent."""
    with tempfile.TemporaryDirectory(prefix='newt-home-unread-') as scratch:
        root = Path(scratch)
        wake, home = root / 'wake', root / 'home'
        wake.mkdir()
        projection_seed(binary, wake)
        progress, = (wake / 'card/Newt/State').glob('nb*.nrs')
        progress.unlink()
        shutil.copytree(wake, home)
        (home / 'retained.bin').unlink(missing_ok=True)
        (home / 'card/Newt/State/newt-resume.nrs').unlink()
        started, _ = rust_preview.run(binary, home, ())
        preview_driver.write_conf(wake, {'open.eio': '/Books/'})
        woken, _ = rust_preview.run(binary, wake, (BACK,), boot_kind='deep-sleep')
        if woken[-1] != started[-1]:
            return 'a wake with no saved progress changes Home'


def card_returns_after_wake_open(binary):
    """A card pulled during the wake's open, then put back: Home shows the
    book's saved details again without a restart."""
    with tempfile.TemporaryDirectory(prefix='newt-home-card-') as scratch:
        root = Path(scratch)
        kept, pulled = root / 'kept', root / 'pulled'
        kept.mkdir()
        projection_seed(binary, kept)
        shutil.copytree(kept, pulled)
        resume = Path('card/Newt/State/newt-resume.nrs')
        reading = (kept / resume).read_bytes()
        keys = (BACK, RIGHT, LEFT)
        preview_driver.write_conf(kept, {'open.eio': '/Books/', 'open.after_refresh': '0'})
        expected, _ = rust_preview.run(binary, kept, keys, boot_kind='deep-sleep')
        preview_driver.write_conf(pulled, {'card.remove.read': '/Books/', 'card.return.press': '1',
                                           'card.trace': '/newt-sd'})
        frames, _ = rust_preview.run(binary, pulled, keys, boot_kind='deep-sleep')
        assert 'removed /newt-sd/Newt/Books/' in (pulled / 'card-trace.txt').read_text()
        if frames[-1] != expected[-1]:
            return 'a card pulled during the wake and put back leaves Home without its book details'
        if any((world / resume).read_bytes() != reading for world in (kept, pulled)):
            return 'Back after a failed wake rewrote the reading destination'


def card_returns_after_home_lookup(binary):
    """A card pulled during Home's lookup, then put back: Home and the sleep
    screen show the book's saved details again."""
    with tempfile.TemporaryDirectory(prefix='newt-home-lookup-') as scratch:
        seed = Path(scratch) / 'seed'
        seed.mkdir()
        projection_seed(binary, seed)
        (seed / 'card/Newt/Cache/home.nhp').unlink(missing_ok=True)
        for name, keys in (('Home', (RIGHT, LEFT)), ('sleep', (RIGHT, LEFT, POWER))):
            kept, pulled = Path(scratch) / f'kept-{name}', Path(scratch) / f'pulled-{name}'
            shutil.copytree(seed, kept)
            shutil.copytree(seed, pulled)
            preview_driver.write_conf(kept, {'open.back': '/Books/'})
            expected, _ = rust_preview.run(binary, kept, keys, boot_kind='deep-sleep')
            preview_driver.write_conf(pulled, {'open.back': '/Books/', 'card.remove.read': '.NSM',
                                               'card.return.press': '0', 'card.trace': '/newt-sd'})
            frames, _ = rust_preview.run(binary, pulled, keys, boot_kind='deep-sleep')
            assert 'removed ' in (pulled / 'card-trace.txt').read_text()
            if frames[-1] != expected[-1]:
                return f"a card pulled during Home's lookup and put back leaves {name} without its book details"


def card_out_home_rests(binary):
    """With the card out, the idle Home does not keep asking for it."""
    with tempfile.TemporaryDirectory(prefix='newt-home-out-') as scratch:
        directory = Path(scratch)
        projection_seed(binary, directory)
        preview_driver.write_conf(directory, {
            'card.remove.read': '/Books/', 'card.return.press': '9',
            'card.trace': '/newt-sd', 'card.trace.stats': '1'})
        rust_preview.run(binary, directory, (BACK,), boot_kind='deep-sleep')
        _, _, out = (directory / 'card-trace.txt').read_text().partition('removed /newt-sd/Newt/Books/')
        assert 'stat /newt-sd/Newt\n' in out
        if (stats := out.count('stat /newt-sd/Newt\n')) > 8:
            return f'the idle Home asked for a missing card {stats} times'


def late_failed_open_keeps_home(binary):
    """An open that fails after its records are open leaves all the card's open
    files taken; Home still shows what a start on Home shows. It looks it up
    before any press."""
    with tempfile.TemporaryDirectory(prefix='newt-home-late-') as scratch:
        root = Path(scratch)
        wake, home = root / 'wake', root / 'home'
        wake.mkdir()
        # Sealed Pages keeps the third descriptor open on the exact-page refusal.
        options = preview_driver.parse(['--library-fixture', 'healthy', '--telemetry', 'sample'])
        preview_driver.world(binary, wake, options)
        rust_preview.run(binary, wake, (CONFIRM, CONFIRM, WAIT_MINUTE, RIGHT, WAIT_MINUTE, POWER))
        preview_driver.fresh(wake)
        progress, = (wake / 'card/Newt/State').glob('nb*.nrs')
        data, slot = durable_slot(progress, b'NWTR')
        # A warm exact-page wake still refuses a position inside a page.
        character = u32(data, slot + 44) + 1
        struct.pack_into('<I', data, slot + 44, character)
        struct.pack_into('<I', data, slot + 68, binascii.crc32(data[slot + 20:slot + 68]))
        write_slot(progress, data, slot)
        retained = wake / 'retained.bin'
        rtc = reseal_sleep(retained.read_bytes(), character=character)
        retained.write_bytes(rtc)
        shutil.copytree(wake, home)
        (home / 'retained.bin').unlink()
        (home / 'card/Newt/State/newt-resume.nrs').unlink()
        started, _ = rust_preview.run(binary, home, (RIGHT, LEFT))
        preview_driver.write_conf(wake, {'card.trace': '/newt-sd/Newt'})
        _, log = rust_preview.run(binary, wake, (), boot_kind='deep-sleep')
        diag = diag_fields(log)
        if diag.get('restored') != '1' or diag.get('reader_open') != '0':
            return f'fixture did not fail the restored open ({diag})'
        trace = (wake / 'card-trace.txt').read_text()
        if 'open /newt-sd/Newt/Cache/Meta/' not in trace:
            return 'a failed wake leaves the lookup for the next press'
        retained.write_bytes(rtc)
        woken, _ = rust_preview.run(binary, wake, (BACK, RIGHT, LEFT), boot_kind='deep-sleep')
        if woken[-1] != started[-1]:
            return 'a late failed open changes Home'


def home_sleep_seed(binary, directory):
    preview_driver.world(binary, directory, preview_driver.parse(['--library-fixture', 'healthy']))
    rust_preview.run(binary, directory, (CONFIRM, CONFIRM, RIGHT, BACK, POWER))
    preview_driver.fresh(directory)
    (directory / 'retained.bin').unlink(missing_ok=True)
    # Exercise Home's own cold publisher independently of the Reading exit.
    (directory / 'card/Newt/Cache/home.nhp').unlink(missing_ok=True)
    rust_preview.run(binary, directory, (POWER,), boot_kind='power-on')
    preview_driver.fresh(directory)


def home_wake_uses_cache_and_bounds_meta_reads(binary):
    """Cold power-on and USB deep-sleep wakes into Home hit the 1,024-byte in-place
    A/B home.nhp with zero Meta/ walks and paint the exact same frame as a cache-miss
    lookup (within 12 Meta/ stats). Covers unread books even with a stale (0, 0) .ntci."""
    with tempfile.TemporaryDirectory(prefix='newt-home-cache-') as scratch:
        root = Path(scratch)
        seed = root / 'seed'
        seed.mkdir()
        home_sleep_seed(binary, seed)
        cache_file = seed / 'card/Newt/Cache/home.nhp'
        if not cache_file.is_file() or cache_file.stat().st_size != 1024:
            return 'sleep from Home did not write a 1,024-byte A/B home.nhp cache'
        for name, delete_progress in (('progress', False), ('unread', True)):
            base = root / f'base-{name}'
            if delete_progress:
                # Open at (0, 0) and go Back to leave a (0, 0) .ntci record, then remove progress.
                base.mkdir()
                preview_driver.world(binary, base, preview_driver.parse(['--library-fixture', 'healthy']))
                rust_preview.run(binary, base, (CONFIRM, CONFIRM, BACK, POWER))
                preview_driver.fresh(base)
                (base / 'card/Newt/Cache/home.nhp').unlink(missing_ok=True)
                next((base / 'card/Newt/State').glob('nb*.nrs')).unlink()
                (base / 'retained.bin').unlink(missing_ok=True)
                rust_preview.run(binary, base, (POWER,), boot_kind='power-on')
                preview_driver.fresh(base)
                if not (base / 'card/Newt/Cache/home.nhp').is_file():
                    return 'sleep from unread Home (with stale (0,0) .ntci) did not write home.nhp'
            else:
                shutil.copytree(seed, base)
            hit_dir, miss_dir = root / f'hit-{name}', root / f'miss-{name}'
            shutil.copytree(base, hit_dir)
            shutil.copytree(base, miss_dir)
            for directory in (hit_dir, miss_dir):
                (directory / 'retained.bin').unlink(missing_ok=True)
                preview_driver.write_conf(directory, {'card.trace': '/newt-sd/Newt', 'card.trace.stats': '1'})
            (miss_dir / 'card/Newt/Cache/home.nhp').unlink()
            hit_frames, _ = rust_preview.run(binary, hit_dir, (), boot_kind='power-on')
            miss_frames, _ = rust_preview.run(binary, miss_dir, (), boot_kind='power-on')
            if hit_frames[-1] != miss_frames[-1]:
                return f'{name} cold Home wake from home.nhp differs from Meta/ fallback'
            hit_trace = (hit_dir / 'card-trace.txt').read_text().splitlines()
            if 'open /newt-sd/Newt/Cache/home.nhp' not in hit_trace or sum('/newt-sd/Newt/Cache/Meta/' in l for l in hit_trace) != 0:
                return f'{name} home.nhp hit did not avoid Meta/'
            if not delete_progress:
                miss_trace = (miss_dir / 'card-trace.txt').read_text().splitlines()
                meta_stats = sum(l.startswith('stat /newt-sd/Newt/Cache/Meta/') for l in miss_trace)
                if meta_stats > 12:
                    return f'cache-miss Home lookup ran {meta_stats} Meta/ stats (expected <= 12)'
                warm_dir, warm_miss = root / 'hit-warm', root / 'miss-warm'
                shutil.copytree(base, warm_dir)
                shutil.copytree(base, warm_miss)
                (warm_miss / 'card/Newt/Cache/home.nhp').unlink()
                preview_driver.write_conf(warm_dir, {'card.trace': '/newt-sd/Newt', 'card.trace.stats': '1'})
                warm_frames, _ = rust_preview.run(binary, warm_dir, (), boot_kind='deep-sleep')
                warm_ref, _ = rust_preview.run(binary, warm_miss, (), boot_kind='deep-sleep')
                if warm_frames[-1] != warm_ref[-1]:
                    return 'USB deep-sleep Home wake from home.nhp differs from Meta/ fallback'
                warm_trace = (warm_dir / 'card-trace.txt').read_text().splitlines()
                if 'open /newt-sd/Newt/Cache/home.nhp' not in warm_trace or sum('/newt-sd/Newt/Cache/Meta/' in l for l in warm_trace) != 0:
                    return 'USB deep-sleep home.nhp hit still touched Meta/'


def _repack_slot(slot_raw, *, generation=None, policy_xor=0, sdk_xor=0, digest_xor=0, name_xor=0,
                 char_delta=0, zero_locator=False, title=None, percent=None):
    data = bytearray(slot_raw)
    if policy_xor:
        data[8] ^= policy_xor
    if generation is not None:
        struct.pack_into('<I', data, 12, generation)
    if sdk_xor:
        data[16] ^= sdk_xor
    if digest_xor:
        data[36] ^= digest_xor
    if name_xor:
        data[68] ^= name_xor
    if zero_locator:
        struct.pack_into('<II', data, 76, 0, 0)
    elif char_delta:
        struct.pack_into('<I', data, 80, u32(data, 80) + char_delta)
    if title is not None:
        data[88:344] = title.ljust(256, b'\x00')
    if percent is not None:
        data[85] = percent
    struct.pack_into('<I', data, 508, binascii.crc32(data[:508]) & 0xffffffff)
    return bytes(data)


def _repack_home_cache(raw, **kwargs):
    return _repack_slot(raw[:512], **kwargs) + bytes(512)


def home_cache_retries_unavailable_progress(binary):
    with tempfile.TemporaryDirectory(prefix='newt-home-unavailable-') as scratch:
        world = Path(scratch)
        home_sleep_seed(binary, world)
        cache = world / 'card/Newt/Cache/home.nhp'
        raw = cache.read_bytes()
        assert raw[84] == 1 and raw[85] <= 100, 'fixture needs cached progress'
        cache.unlink()

        def cold_home(actions=()):
            preview_driver.fresh(world)
            (world / 'retained.bin').unlink(missing_ok=True)
            frames, _ = rust_preview.run(binary, world, actions, boot_kind='power-on')
            return frames[0]

        available = cold_home()
        meta = cache.parent / 'Meta'
        estimates = {path: path.read_bytes() for path in meta.glob('*.NPE')}
        assert estimates, 'fixture needs a progress estimate'
        for path in estimates:
            path.unlink()
        # An existing empty pair makes attempted write opens visible in the trace.
        empty_pair = bytes(len(raw))
        cache.write_bytes(empty_pair)
        unavailable = cold_home()
        if unavailable == available:
            return 'fixture still resolved progress without estimates'
        preview_driver.write_conf(world, {'card.trace': '/newt-sd/Newt/Cache'})
        cold_home((POWER,))
        trace = (world / 'card-trace.txt').read_text().splitlines()
        if cache.read_bytes() != empty_pair or trace.count('open /newt-sd/Newt/Cache/home.nhp') != 1:
            return 'Home sleep attempted to cache unavailable progress'

        # Restore metadata at the same locator and plant the old writer's slot.
        for path, record in estimates.items():
            path.write_bytes(record)
        cache.write_bytes(_repack_home_cache(raw, percent=0xff))
        if cold_home() != available:
            return 'legacy unknown percentage masked recovered progress'


def home_cache_refuses_stale_or_corrupt_records(binary):
    """Corrupt, truncated, unreadable, wrong-key, wrong-presence, or degraded-lookup
    home.nhp records are never trusted; in-place A/B slots recover from a torn
    second slot and never fall back to an older slot when a newer slot mismatches."""
    with tempfile.TemporaryDirectory(prefix='newt-home-refuse-') as scratch:
        root = Path(scratch)
        seed = root / 'seed'
        seed.mkdir()
        home_sleep_seed(binary, seed)
        raw = (seed / 'card/Newt/Cache/home.nhp').read_bytes()
        if len(raw) != 1024:
            return f'expected 1,024-byte home.nhp, got {len(raw)}'

        # Reference authoritative cold Home frames (with progress and unread).
        ref_dir, unread_ref_dir = root / 'ref', root / 'ref-unread'
        shutil.copytree(seed, ref_dir)
        (ref_dir / 'retained.bin').unlink(missing_ok=True)
        (ref_dir / 'card/Newt/Cache/home.nhp').unlink()
        ref_frame, _ = rust_preview.run(binary, ref_dir, (), boot_kind='power-on')

        shutil.copytree(ref_dir, unread_ref_dir)
        progress, = (unread_ref_dir / 'card/Newt/State').glob('nb*.nrs')
        progress.unlink()
        unread_frame, _ = rust_preview.run(binary, unread_ref_dir, (), boot_kind='power-on')
        if ref_frame[-1] == unread_frame[-1]:
            return 'fixture progress and unread frames did not differ'

        cases = [
            ('corrupt-crc', lambda d: (d / 'card/Newt/Cache/home.nhp').write_bytes(
                raw[:92] + bytes([raw[92] ^ 1]) + raw[93:]), lambda d: {}, ref_frame[-1]),
            ('truncated', lambda d: (d / 'card/Newt/Cache/home.nhp').write_bytes(raw[:128]),
             lambda d: {}, ref_frame[-1]),
            ('read-eio', lambda d: None,
             lambda d: {'card.bad.inode': str((d / 'card/Newt/Cache/home.nhp').stat().st_ino)}, ref_frame[-1]),
            ('wrong-policy', lambda d: (d / 'card/Newt/Cache/home.nhp').write_bytes(
                _repack_home_cache(raw, policy_xor=1, title=b'Old Policy')), lambda d: {}, ref_frame[-1]),
            ('wrong-sdk', lambda d: (d / 'card/Newt/Cache/home.nhp').write_bytes(
                _repack_home_cache(raw, sdk_xor=1, title=b'Old SDK')), lambda d: {}, ref_frame[-1]),
            ('wrong-digest', lambda d: (d / 'card/Newt/Cache/home.nhp').write_bytes(
                _repack_home_cache(raw, digest_xor=1, title=b'Wrong Book')), lambda d: {}, ref_frame[-1]),
            ('wrong-filename', lambda d: (d / 'card/Newt/Cache/home.nhp').write_bytes(
                _repack_home_cache(raw, name_xor=1, title=b'Renamed Book')), lambda d: {}, ref_frame[-1]),
            ('wrong-locator', lambda d: (d / 'card/Newt/Cache/home.nhp').write_bytes(
                _repack_home_cache(raw, char_delta=1, title=b'Stale Page')), lambda d: {}, ref_frame[-1]),
            ('newer-slot-overrides-older', lambda d: (d / 'card/Newt/Cache/home.nhp').write_bytes(
                raw[:512] + _repack_slot(raw[:512], generation=2, digest_xor=1, title=b'Newer Book')),
             lambda d: {}, ref_frame[-1]),
            ('presence-mismatch', lambda d: (
                next((d / 'card/Newt/State').glob('nb*.nrs')).unlink(),
                (d / 'card/Newt/Cache/home.nhp').write_bytes(_repack_home_cache(raw, zero_locator=True)),
            ), lambda d: {}, unread_frame[-1]),
        ]
        for label, mutate, extra_conf, expected in cases:
            directory = root / label
            shutil.copytree(seed, directory)
            (directory / 'retained.bin').unlink(missing_ok=True)
            mutate(directory)
            preview_driver.write_conf(directory, {'card.trace': '/newt-sd/Newt', **extra_conf(directory)})
            frames, _ = rust_preview.run(binary, directory, (), boot_kind='power-on')
            if frames[-1] != expected:
                return f'{label}: cold Home wake showed wrong/stale projection'
            trace = (directory / 'card-trace.txt').read_text()
            if 'open /newt-sd/Newt/Cache/Meta/' not in trace:
                return f'{label}: refused home.nhp did not fall back to Meta/'

        # Torn second A/B slot: valid slot 0 still hits with zero Meta/ walks.
        torn_dir = root / 'ab-torn-slot'
        shutil.copytree(seed, torn_dir)
        (torn_dir / 'retained.bin').unlink(missing_ok=True)
        (torn_dir / 'card/Newt/Cache/home.nhp').write_bytes(raw[:512] + b'\xa5' * 512)
        preview_driver.write_conf(torn_dir, {'card.trace': '/newt-sd/Newt'})
        torn_frames, _ = rust_preview.run(binary, torn_dir, (), boot_kind='power-on')
        if torn_frames[-1] != ref_frame[-1] or '/newt-sd/Newt/Cache/Meta/' in (torn_dir / 'card-trace.txt').read_text():
            return 'ab-torn-slot: torn inactive slot did not recover active slot 0'

        # In-place A/B update (no home.tmp, no rename) repairs a truncated file and alternates slots.
        repair_dir = root / 'ab-repair'
        shutil.copytree(seed, repair_dir)
        (repair_dir / 'retained.bin').unlink(missing_ok=True)
        (repair_dir / 'card/Newt/Cache/home.nhp').write_bytes(raw[:128])
        preview_driver.write_conf(repair_dir, {'card.rename.fat': '1'})
        rust_preview.run(binary, repair_dir, (POWER,), boot_kind='power-on')
        if (repair_dir / 'card/Newt/Cache/home.nhp').read_bytes() != raw:
            return 'ab-repair: in-place A/B write did not repair truncated home.nhp'

        # A transient read error on an intact 1,024-byte home.nhp during Home sleep
        # must leave both slots untouched instead of truncating the file.
        eio_sleep = root / 'ab-eio-no-truncate'
        shutil.copytree(seed, eio_sleep)
        (eio_sleep / 'retained.bin').unlink(missing_ok=True)
        preserved = _repack_home_cache(raw, generation=7)
        (eio_sleep / 'card/Newt/Cache/home.nhp').write_bytes(preserved)
        eio_ino = str((eio_sleep / 'card/Newt/Cache/home.nhp').stat().st_ino)
        preview_driver.write_conf(eio_sleep, {'card.bad.inode': eio_ino})
        rust_preview.run(binary, eio_sleep, (POWER,), boot_kind='power-on')
        if (eio_sleep / 'card/Newt/Cache/home.nhp').read_bytes() != preserved:
            return 'ab-eio-no-truncate: read failure mutated or truncated intact 1,024-byte home.nhp'

        # Degraded lookup (failed chapter identity or progress estimate read) must NEVER be cached.
        for label, pattern in (('degraded-identity', '*.NCI'), ('degraded-estimate', '*.NPE')):
            degraded_dir = root / label
            shutil.copytree(seed, degraded_dir)
            (degraded_dir / 'retained.bin').unlink(missing_ok=True)
            (degraded_dir / 'card/Newt/Cache/home.nhp').unlink()
            meta = degraded_dir / 'card/Newt/Cache/Meta'
            bad_inodes = ','.join(str(p.stat().st_ino) for p in meta.glob(pattern))
            assert bad_inodes, f'fixture missing {pattern}'
            if label == 'degraded-estimate':
                # Valid policy-1 counts let the lookup finish after a policy-2 read error.
                (current,) = meta.glob('*.NSM')
                alpha = 'ABCDEFGHIJKLMNOPQRSTUVWXYZ234567'
                bits = 0
                for ch in current.name[:8]:
                    bits = (bits << 5) | alpha.index(ch)
                b = bytearray(bits.to_bytes(5, 'big'))
                b[1] ^= 3  # policy 2 -> policy 1 (ShortName::for_semantic)
                bits1 = int.from_bytes(b, 'big')
                legacy_stem = ''.join(alpha[(bits1 >> (35 - 5 * i)) & 31] for i in range(8))
                legacy = current.with_name(f'{legacy_stem}.NSM')
                record = bytearray(current.read_bytes()[:328])
                spines = u32(raw, 76) + 1
                struct.pack_into('<II', record, 8, 1, spines)
                record.extend(struct.pack('<I', u32(raw, 80) + 1000) * spines)
                legacy.write_bytes(record + struct.pack('<II4s', binascii.crc32(record), len(record), b'NTCC'))
            preview_driver.write_conf(degraded_dir, {'card.bad.inode': bad_inodes})
            degraded_frames, _ = rust_preview.run(binary, degraded_dir, (POWER,), boot_kind='power-on')
            if degraded_frames[0] == ref_frame[-1]:
                return f'{label}: fixture fault on {pattern} did not degrade Home'
            if (degraded_dir / 'card/Newt/Cache/home.nhp').exists():
                return f'{label}: transient {pattern} failure wrote home.nhp'
            if label == 'degraded-estimate':
                legacy.unlink()
            preview_driver.fresh(degraded_dir)
            (degraded_dir / 'retained.bin').unlink(missing_ok=True)
            preview_driver.write_conf(degraded_dir, {'card.bad.inode': ''})
            recovered_frames, _ = rust_preview.run(binary, degraded_dir, (), boot_kind='power-on')
            if recovered_frames[-1] != ref_frame[-1]:
                return f'{label}: transient {pattern} failure was persisted into home.nhp'

        # Read on, sleep from the book (no cache write), then wake back to Home:
        # stale home.nhp from the earlier page misses and falls back to Meta/.
        book_sleep = root / 'book-sleep'
        shutil.copytree(seed, book_sleep)
        (book_sleep / 'retained.bin').unlink(missing_ok=True)
        def saved_char(directory):
            data, slot = durable_slot(next((directory / 'card/Newt/State').glob('nb*.nrs')), b'NWTR')
            return u32(data, slot + 44)
        before_char = saved_char(book_sleep)
        rust_preview.run(binary, book_sleep, (CONFIRM, CONFIRM, RIGHT, POWER), boot_kind='power-on')
        preview_driver.fresh(book_sleep)
        if saved_char(book_sleep) == before_char:
            return 'fixture did not advance durable progress'
        cache = book_sleep / 'card/Newt/Cache/home.nhp'
        if not cache.exists() or cache.read_bytes() == raw:
            return 'read-on-book-sleep: exit did not replace the old Home projection'
        cache.unlink()
        (book_sleep / 'retained.bin').unlink(missing_ok=True)
        (book_sleep / 'card/Newt/State/newt-resume.nrs').unlink(missing_ok=True)
        book_sleep_nocache = root / 'book-sleep-nocache'
        shutil.copytree(book_sleep, book_sleep_nocache)
        # Re-plant page-1 home.nhp to also prove key mismatch if power cut before invalidation.
        (book_sleep / 'card/Newt/Cache/home.nhp').write_bytes(raw)
        preview_driver.write_conf(book_sleep, {'card.trace': '/newt-sd/Newt'})
        f_with, _ = rust_preview.run(binary, book_sleep, (), boot_kind='power-on')
        f_ref, _ = rust_preview.run(binary, book_sleep_nocache, (), boot_kind='power-on')
        if f_with[-1] != f_ref[-1]:
            return 'read-on-book-sleep: stale page-1 home.nhp changed page-2 Home'
        if 'open /newt-sd/Newt/Cache/Meta/' not in (book_sleep / 'card-trace.txt').read_text():
            return 'read-on-book-sleep: stale page-1 home.nhp did not miss to Meta/'


def rapid_open_sleep_cold_restore(binary):
    """A pending open or a freshly painted page can sleep before idle runs."""
    with tempfile.TemporaryDirectory(prefix='newt-rapid-sleep-') as scratch:
        root = Path(scratch)
        first = root / 'first'
        preview_driver.world(binary, first, preview_driver.parse(['--library-fixture', 'healthy']))
        preview_driver.write_conf(first, {'telemetry': 'sample', 'card.back': '/Books/',
                                          'card.after_refresh': '3', 'card.button': str(POWER)})
        _, log = rust_preview.run(binary, first, (CONFIRM, CONFIRM), 'power-on')
        if 'Newt sleep request: resume=4, record=valid' not in log:
            return 'Power during the first Library open did not sleep in the book'
        (first / 'retained.bin').unlink()
        preview_driver.fresh(first)
        preview_driver.write_conf(first, {'card.back': ''})
        _, log = rust_preview.run(binary, first, (), 'power-on')
        if diag_fields(log).get('restored') != '1' or diag_fields(log).get('reader_open') != '1':
            return 'rapid first open did not cold-restore the book'

        seed = root / 'seed'
        preview_driver.world(binary, seed, preview_driver.parse(['--library-fixture', 'healthy']))
        preview_driver.write_conf(seed, {'telemetry': 'sample'})
        rust_preview.run(binary, seed, (CONFIRM, CONFIRM, RIGHT, BACK))
        _, log = rust_preview.run(binary, seed, (BACK,), 'power-on')
        want = diag_fields(log)['actual_character']
        assert int(want) > 0

        # Home is refresh 1. The cold reopen reads Pages before its second
        # refresh; inject Power there or as the reader frame lands.
        for injection in ({'card.back': '/Pages/', 'card.after_refresh': '1'}, {'refresh.press': '2'}):
            world = root / next(iter(injection))
            shutil.copytree(seed, world)
            preview_driver.fresh(world)
            preview_driver.write_conf(world, {'telemetry': 'sample', 'card.button': str(POWER), **injection})
            _, log = rust_preview.run(binary, world, (BACK,), 'power-on')
            if 'Newt sleep request: resume=4, record=valid' not in log:
                return 'rapid Power did not sleep at the reading destination'
            (world / 'retained.bin').unlink()
            preview_driver.fresh(world)
            preview_driver.write_conf(world, {'card.back': '', 'refresh.press': ''})
            _, log = rust_preview.run(binary, world, (), 'power-on')
            got = diag_fields(log)
            if (got.get('restored'), got.get('reader_open'), got.get('actual_character')) != ('1', '1', want):
                return f'rapid sleep did not cold-restore the saved page ({got})'


RELEASE = ('reader_image_session.rs',
           '        if self.close_runtime(home).is_err() { crate::app_power::stop(); }\n'
           '        self.memory = ReaderBacking::Interrupted;',
           '        self.memory = ReaderBacking::Interrupted;')
# (case, its controls: (generated firmware file, exact text, replacement))
CASES = [
    (rapid_open_sleep_cold_restore, [
        ('reader_image_work.rs', 'control.with_book_open(millis(),', 'control.with_open(millis(),'),
        ('reader_image_open.rs', 'control.with_book_open(at,', 'control.with_open(at,'),
        ('reader_image_boot.rs', '        if durable && !report.restored {',
         '        if false && durable && !report.restored {')]),
    (back_goes_home, [
        # The stopped open keeps its session, so Home keeps the cover hidden.
        RELEASE,
        # The interrupted reader paints its closed frame.
        ('reader_image_session.rs',
         '        matches!(self.memory, ReaderBacking::Interrupted) || self.session.as_ref()',
         '        self.session.as_ref()'),
        # The press is recorded as a failure.
        ('reader_image_session.rs',
         '        if !events.control.cancelled() || events.control.timed_out() { return false; }',
         '        if true { return false; }')]),
    (confirm_then_back, [
        # Idle never reopens an interrupted open.
        ('reader_image_work.rs', '            && self.reopen_owed() {',
         '            && self.session.as_ref().is_some_and(|session| session.verification.state()\n'
         '                == crate::reader_verification::Verification::Changed) {')]),
    (back_while_hashing, [RELEASE]),
    (read_failure, [
        ('reader_image_index.rs',
         'SourceVerification::Failed => return Err(BookFailure::Open(Status::IoError)),',
         'SourceVerification::Failed => return Err(BookFailure::Open(Status::Stale)),'),
        ('reader_image_picture_work.rs', 'if !events.control.cancelled() && !failed {',
         'if !events.control.cancelled() {')]),
    (timeout, [
        # A timeout counts as a press.
        ('reader_image_session.rs',
         '        if !events.control.cancelled() || events.control.timed_out() { return false; }',
         '        if !events.control.cancelled() { return false; }')]),
    (read_after_cancel, []),
    (cold_resume_skips_home_records, [
        ('reader_image_boot.rs',
         '        if reopen { self.wake.attempt = Attempt::Pending; }\n'
         '        else { self.resolve_home(home); }',
         '        if reopen { self.wake.attempt = Attempt::Pending; }\n'
         '        self.resolve_home(home);')]),
    (deferred_home_records_on_fallback, [
        ('reader_image_app.rs', '        self.resolve_home(home);\n', '        let _ = home;\n'),
        ('reader_image_paint.rs', '        self.resolve_home(home);\n', '')]),
    (turned_page_home_matches_unslept, [
        ('reader_image_home.rs',
         '        self.pending = None;\n        (self.title, self.data)',
         '        (self.title, self.data)')]),
    (no_progress_wake_matches_home, [
        ('reader_image_boot.rs',
         'Ok(loaded) => self.projection.defer(self.selection.book_id(), self.saved.locator, '
         'loaded == Load::Loaded(())),',
         'Ok(_) => self.projection.defer(self.selection.book_id(), self.saved.locator, true),')]),
    (card_returns_after_wake_open, [
        ('reader_image_action.rs',
         'self.recovery.as_mut()\n'
         '                    .is_some_and(|pending| core::mem::take(&mut pending.home_exit_owed))',
         'self.recovery.is_some()'),
        ('reader_image_home.rs',
         '            if io.port().stat("/newt-sd/Newt", false).is_err() { return; }\n',
         '            if io.port().stat("/newt-sd/Newt", false).is_err() { *pending = None; return; }\n')]),
    (card_returns_after_home_lookup, [
        ('reader_image_home.rs',
         '            if io.port().stat("/newt-sd/Newt", false).is_ok() { *pending = None; }',
         '            *pending = None;')]),
    (card_out_home_rests, [
        ('reader_cover_producer.rs', '            let view = self.home_facts();',
         '            let view = crate::app_image::Reader::home_view(self, home);')]),
    (late_failed_open_keeps_home, [
        ('reader_image_home.rs',
         '            if let Some(session) = session\n'
         '                && session.release_pages(&mut home.card.port(io), &super::boot::NoCancel, super::millis) '
         '!= Ok(true) { return; }\n',
         '            let _ = (session, home);\n'),
        ('reader_image_open.rs',
         '        if !self.opened() && !self.reopen_owed() { self.resolve_home(home); }\n', '')]),
    (home_wake_uses_cache_and_bounds_meta_reads, [
        ('reader_image_home.rs',
         '            let hit = load_cache(&mut io.port(), &key, title, data);',
         '            let hit = false;'),
        ('reader_image_checkpoint.rs',
         '        if !book_open {\n            self.save_home_cache(home, wake_requested);\n        }',
         '        let _ = book_open;'),
        ('reader_metadata.rs',
         '    fn begin_metadata_read(&mut self, attempts: u32) -> bool {\n'
         '        self.0.access().begin_cache_read(false, attempts)\n'
         '    }\n'
         '    fn finish_metadata_read(&mut self) -> bool {\n'
         '        self.0.access().finish_cache_read()\n'
         '    }',
         '    fn begin_metadata_read(&mut self, _attempts: u32) -> bool { true }\n'
         '    fn finish_metadata_read(&mut self) -> bool { true }')]),
    (home_cache_retries_unavailable_progress, [
        ('reader_image_boot.rs',
         '    title[0] != 0 && !needs_percent && !degraded',
         '    title[0] != 0 && !degraded')]),
    (home_cache_refuses_stale_or_corrupt_records, [
        ('reader_image_home.rs',
         '            let key = Key::new(*selection.digest(), filename.as_bytes(), at.spine, at.character, present);',
         '            let key = Key::new(*selection.digest(), filename.as_bytes(), at.spine, at.character, true);'),
        ('reader_image_home.rs',
         '    let Some(percent) = cache::decode_pair(\n'
         '        &pair, key, &newt_phased_reader::semantic_metadata::SDK, title, &mut data.chapter_title,\n'
         '    ) else { return false; };',
         '    title.copy_from_slice(&pair[88..344]);\n'
         '    let percent = pair[85] as i32;'),
        ('reader_image_home.rs',
         '                if wake_requested() || !read_exact(native, fd, &mut pair) {\n'
         '                    let _ = native.close(fd);\n'
         '                    return false;\n'
         '                }\n'
         '                Mode::Update(fd)',
         '                if read_exact(native, fd, &mut pair) { Mode::Update(fd) } else { pair.fill(0); Mode::Repair(fd) }'),
        ('reader_image_boot.rs',
         '                    if !fresh || matches!(loaded, Err(RecordReadError::Unreadable)) {\n'
         '                        degraded = true;\n'
         '                        None',
         '                    if !fresh {\n'
         '                        degraded = true;\n'
         '                        None'),
        ('reader_image_boot.rs',
         '    title[0] != 0 && !needs_percent && !degraded',
         '    true')]),
]


def main():
    binary = preview_binary()
    check_cases(binary, CASES)
    if negative_controls(__file__):
        check_controls(CASES)
        permissive = rust_preview.control([], optimize=False, dependencies=[
            ('core/src/home_projection_cache.rs', '        percent >= 0 && has_chapter',
             '        percent < 0 || has_chapter')])
        assert home_cache_retries_unavailable_progress(permissive) == 'legacy unknown percentage masked recovered progress'
    print(f'PASS: {len(CASES)} wake open and Home fallback flows run the firmware')


if __name__ == '__main__':
    main()
