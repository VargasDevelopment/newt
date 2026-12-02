#!/usr/bin/env python3
"""A wake into a book, then a press or a fault while that open still runs.

The preview is the real firmware built for the host over C fakes
(rust/host/preview/fakes). Each case reads an SD book, sleeps, wakes, and lets
the card fake act at the open's first book read after the wake's first
refresh: press Back (open.back, Confirm first with open.confirm), fail the read
(open.eio), or stall past the open's budget (open.slow). A press that stops the
open is a pause for input, not a result. The resume picture cases change the
saved picture's pixels, as a build that draws the page differently leaves it,
and check that the real page replaces it once (#105). Each control is the same
build with one firmware line changed in its generated copy (never in
rust/firmware).

These are host facts only. They say nothing about the X3's timing: on a
device the press must land while the open still runs.
"""
import binascii
import functools
from pathlib import Path
import re
import shutil
import struct
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / 'tools'), str(ROOT / 'rust/host/preview')]
import preview_driver  # noqa: E402
import rust_preview  # noqa: E402
from gate_tier import negative_controls  # noqa: E402
from page_turn_fixtures import _build_epub, _chapter_xhtml  # noqa: E402

BACK, CONFIRM, LEFT, RIGHT, POWER, WAIT_MINUTE = 0, 1, 2, 3, 6, 7
# From Home: Library, open its first SD book, sleep.
SLEEP_IN_BOOK = (CONFIRM, CONFIRM, POWER)
WAKE_IN_BOOK = (*SLEEP_IN_BOOK, rust_preview.WAKE)
COVER = re.compile(r'HOME_COVER eligible=(\d)')
BACK_AT_OPEN = {'open.back': '/Books/'}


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
            hints = list(directory.glob('card/Newt/Cache/Imported/*.source-hints'))
            assert hints, 'the first open recorded no source hints'
            for path in hints:
                path.unlink()
            keys, boot = keys[len(WAKE_IN_BOOK):], 'deep-sleep'
        frames, log = rust_preview.run(binary, directory, keys, boot)
        return frames[-1], log


def eligible(log):
    """Whether the last Home composition could show the book's cover."""
    rows = COVER.findall(log)
    return rows[-1] == '1' if rows else None


def page(binary):
    return play(binary, WAKE_IN_BOOK)[0]


# Each case returns None when the firmware behaved, else what went wrong.
def back_goes_home(binary):
    """Back during the wake's open: the first frame painted after it is Home,
    and Home shows the book's cover."""
    home, log = play(binary, WAKE_IN_BOOK, **BACK_AT_OPEN)
    if eligible(log) is not True:
        return 'Home hides the cover after Back stops the wake open'
    flashed, _ = play(binary, WAKE_IN_BOOK, **BACK_AT_OPEN, freeze='open.back')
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
    failed, _ = play(binary, WAKE_IN_BOOK, **{'open.eio': '/Books/'})
    if failed in (page(binary), play(binary, WAKE_IN_BOOK, **BACK_AT_OPEN)[0]):
        return 'a failed read after the wake paints no read-failure frame'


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


def projection_seed(binary, directory):
    preview_driver.world(binary, directory, preview_driver.parse(['--library-fixture', 'healthy']))
    rust_preview.run(binary, directory, (CONFIRM, CONFIRM, RIGHT, POWER))
    preview_driver.fresh(directory)


def counted_picture_seed(binary, directory, chapters):
    options = preview_driver.parse(['--library-fixture', 'healthy', '--telemetry', 'sample'])
    preview_driver.world(binary, directory, options)
    books = directory / 'card/Newt/Books'
    for path in books.glob('*.epub'):
        path.unlink()
    sections = [(f'c{i}.xhtml', f'Chapter {i + 1}',
                 _chapter_xhtml(f'Chapter {i + 1}', i, 8, seed=106)) for i in range(chapters)]
    (books / 'Probe.epub').write_bytes(_build_epub('wake-probe', 'Generated wake probe', sections))
    rust_preview.run(binary, directory, (CONFIRM, CONFIRM, RIGHT, WAIT_MINUTE, POWER))
    preview_driver.fresh(directory)
    # Seed bound complete counts so an eager Home lookup actually walks them.
    semantic, = (directory / 'card/Newt/Cache/Meta').glob('*-00000002.ntsm')
    payload = bytearray(semantic.read_bytes()[:328])
    assert payload[:8] == b'NTSM0001'
    struct.pack_into('<I', payload, 12, chapters)
    payload.extend(struct.pack('<I', 3000) * chapters)
    semantic.write_bytes(payload + struct.pack('<II4s', binascii.crc32(payload), len(payload), b'NTCC'))


def cold_resume_has_one_progress_scan(binary):
    observed = []
    for chapters in (2, 64):
        with tempfile.TemporaryDirectory(prefix='newt-wake-count-', dir=ROOT / '.build') as scratch:
            directory = Path(scratch)
            counted_picture_seed(binary, directory, chapters)
            (directory / 'retained.bin').unlink(missing_ok=True)
            preview_driver.write_conf(directory, {'card.trace': '/newt-sd/Newt',
                                                   'card.trace.reads': '1', 'card.trace.paint': '1'})
            _, log = rust_preview.run(binary, directory, (), boot_kind='power-on')
            trace = (directory / 'card-trace.txt').read_text().splitlines()
        if SHOWN not in log or diag_fields(log).get('reader_open') != '1':
            return f'{chapters}-chapter fixture did not resume a picture and open the reader'
        reads = [line for line in trace[:trace.index('paint /newt-sd/Newt')] if line.startswith('read ')]
        progress = [line for line in reads if line.startswith('read /newt-sd/Newt/State/nb')]
        # The boot peer snapshot and the existing live progress recheck
        # each read nine chunks. The other 45 are shared by both fixtures.
        if len(progress) > 18 or len(reads) > 63:
            return f'{chapters}-chapter wake read {len(progress)} progress chunks and {len(reads)} total before its picture'
        observed.append(len(reads))
    if observed[1] > observed[0]:
        return f'before-picture host reads grew with chapter count ({observed})'


def cold_resume_refuses_unknown_peer_schema(binary):
    with tempfile.TemporaryDirectory(prefix='newt-wake-peer-', dir=ROOT / '.build') as scratch:
        directory = Path(scratch)
        projection_seed(binary, directory)
        (directory / 'retained.bin').unlink(missing_ok=True)
        progress, = (directory / 'card/Newt/State').glob('nb*.nrs')
        raw, newest = durable_slot(progress, b'NWTR')
        older = next(at for at in range(512, len(raw), 512)
                     if at != newest and raw[at:at + 4] == b'NRSK'
                     and raw[at + 20:at + 24] == b'NWTR'
                     and raw[at + 4:at + 12] != raw[newest + 4:newest + 12])
        struct.pack_into('<I', raw, older + 24, 2)
        write_slot(progress, raw, older)
        _, log = rust_preview.run(binary, directory, (), boot_kind='power-on')
    diag = diag_fields(log)
    if diag.get('restored') != '0' or diag.get('reader_open') != '0' or diag.get('progress_ready') != '1':
        return f'cold boot accepted an unknown checkpoint peer or discarded valid progress ({diag})'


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
    reads = sum(line.startswith('read /newt-sd/Newt/Cache/Meta/') for line in trace[:first_book])
    if reads != 0:
        return f'confirmed cold resume reads {reads} Home metadata chunks before opening the book'


def deferred_home_records_on_fallback(binary):
    with tempfile.TemporaryDirectory(prefix='newt-home-fallback-') as scratch:
        root = Path(scratch)
        seed = root / 'seed'
        seed.mkdir()
        projection_seed(binary, seed)
        expected = {}
        for records in ('valid', 'missing', 'corrupt'):
            for route in ('home', 'failed-open', 'back-home', 'sleep', 'interrupted-by-power'):
                directory = root / f'{records}-{route}'
                shutil.copytree(seed, directory)
                meta = directory / 'card/Newt/Cache/Meta'
                semantic = list(meta.glob('*.ntsm')) + list(meta.glob('*.ntpe'))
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
                    preview_driver.write_conf(directory, {'open.eio': '/Books/'})
                    frames, log = rust_preview.run(binary, directory, (BACK,), boot_kind='deep-sleep')
                    diag = diag_fields(log)
                    if diag.get('restored') != '1' or diag.get('reader_open') != '0':
                        return f'fixture did not fail a restored open ({diag})'
                    reference = expected[records, 'home']
                elif route == 'back-home':
                    preview_driver.write_conf(directory, BACK_AT_OPEN)
                    frames, _ = rust_preview.run(binary, directory, (), boot_kind='deep-sleep')
                    reference = expected[records, 'home']
                else:
                    preview_driver.write_conf(directory, {'open.back': '/Books/', 'open.button': str(POWER)})
                    frames, _ = rust_preview.run(binary, directory, (), boot_kind='deep-sleep')
                    reference = expected[records, 'sleep']
                    if (directory / 'exit.txt').read_text().strip() != 'sleep':
                        return 'Power did not reach sleep during the restored open'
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
        keys = (BACK, RIGHT, LEFT)
        preview_driver.write_conf(kept, {'open.eio': '/Books/'})
        expected, _ = rust_preview.run(binary, kept, keys, boot_kind='deep-sleep')
        preview_driver.write_conf(pulled, {'card.remove.read': '/Books/', 'card.return.press': '1',
                                           'card.trace': '/newt-sd'})
        frames, _ = rust_preview.run(binary, pulled, keys, boot_kind='deep-sleep')
        assert 'removed /newt-sd/Newt/Books/' in (pulled / 'card-trace.txt').read_text()
        if frames[-1] != expected[-1]:
            return 'a card pulled during the wake and put back leaves Home without its book details'


def card_returns_after_home_lookup(binary):
    """A card pulled during Home's lookup, then put back: Home and the sleep
    screen show the book's saved details again."""
    with tempfile.TemporaryDirectory(prefix='newt-home-lookup-') as scratch:
        seed = Path(scratch) / 'seed'
        seed.mkdir()
        projection_seed(binary, seed)
        for name, keys in (('Home', (RIGHT, LEFT)), ('sleep', (RIGHT, LEFT, POWER))):
            kept, pulled = Path(scratch) / f'kept-{name}', Path(scratch) / f'pulled-{name}'
            shutil.copytree(seed, kept)
            shutil.copytree(seed, pulled)
            preview_driver.write_conf(kept, {'open.back': '/Books/'})
            expected, _ = rust_preview.run(binary, kept, keys, boot_kind='deep-sleep')
            preview_driver.write_conf(pulled, {'open.back': '/Books/', 'card.remove.read': '.ntsm',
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
        projection_seed(binary, wake)
        progress, = (wake / 'card/Newt/State').glob('nb*.nrs')
        data, slot = durable_slot(progress, b'NWTR')
        struct.pack_into('<I', data, slot + 40, 99)  # no such chapter
        struct.pack_into('<I', data, slot + 68, binascii.crc32(data[slot + 20:slot + 68]))
        write_slot(progress, data, slot)
        intent_path = wake / 'card/Newt/State/newt-resume.nrs'
        intent, destination = durable_slot(intent_path, b'NWBR')
        struct.pack_into('<I', intent, destination + 40, u32(data, slot + 68))
        fnv = 2166136261
        for byte in intent[destination + 20:destination + 48]:
            fnv = ((fnv ^ byte) * 16777619) & 0xffffffff
        struct.pack_into('<I', intent, destination + 48, fnv)
        write_slot(intent_path, intent, destination)
        (wake / 'retained.bin').unlink(missing_ok=True)
        shutil.copytree(wake, home)
        (home / 'card/Newt/State/newt-resume.nrs').unlink()
        started, _ = rust_preview.run(binary, home, (RIGHT, LEFT))
        preview_driver.write_conf(wake, {'card.trace': '/newt-sd/Newt'})
        _, log = rust_preview.run(binary, wake, (), boot_kind='power-on')
        diag = diag_fields(log)
        if diag.get('restored') != '1' or diag.get('reader_open') != '0':
            return f'fixture did not fail the restored open ({diag})'
        trace = (wake / 'card-trace.txt').read_text()
        if 'open /newt-sd/Newt/Cache/Meta/' not in trace:
            return 'a failed wake leaves the lookup for the next press'
        (wake / 'retained.bin').unlink(missing_ok=True)
        woken, _ = rust_preview.run(binary, wake, (BACK, RIGHT, LEFT), boot_kind='power-on')
        if woken[-1] != started[-1]:
            return 'a late failed open changes Home'


def u32(data, offset):
    return struct.unpack_from('<I', data, offset)[0]


def durable_slot(path, magic):
    data = bytearray(path.read_bytes())
    assert len(data) == 4096 and data[:4] == b'NRS2'
    slots = [at for at in range(512, len(data), 512)
             if data[at:at + 4] == b'NRSK' and data[at + 20:at + 24] == magic]
    # This fixture starts with fresh slots and writes only a few generations.
    return data, max(slots, key=lambda at: u32(data, at + 28))


def write_slot(path, data, at):
    struct.pack_into('<I', data, at + 252, preview_driver.crc32c(data[at:at + 252]))
    path.write_bytes(data)


def save_stale_boundary(state):
    progress_path, = state.glob('nb*.nrs')
    intent_path = state / 'newt-resume.nrs'
    progress, page = durable_slot(progress_path, b'NWTR')
    intent, destination = durable_slot(intent_path, b'NWBR')
    assert progress[page + 32:page + 40] == intent[destination + 32:destination + 40]
    assert u32(progress, page + 68) == u32(intent, destination + 40)
    assert not u32(intent, destination + 44) & 8, 'fixture needs an exact checkpoint'
    # Model an older layout's boundary one character into the same page.
    character = u32(progress, page + 44)
    assert character > 0
    struct.pack_into('<I', progress, page + 44, character + 1)
    checksum = binascii.crc32(progress[page + 20:page + 68])
    struct.pack_into('<I', progress, page + 68, checksum)
    write_slot(progress_path, progress, page)
    struct.pack_into('<I', intent, destination + 40, checksum)
    fnv = 2166136261
    for byte in intent[destination + 20:destination + 48]:
        fnv = ((fnv ^ byte) * 16777619) & 0xffffffff
    struct.pack_into('<I', intent, destination + 48, fnv)
    write_slot(intent_path, intent, destination)
    return character


def cold_power_on_at_old_boundary(binary):
    with tempfile.TemporaryDirectory(prefix='newt-cold-wake-') as scratch:
        directory = Path(scratch)
        preview_driver.world(binary, directory, preview_driver.parse([]))
        rust_preview.run(binary, directory, (CONFIRM, CONFIRM, RIGHT, POWER))
        character = save_stale_boundary(directory / 'card/Newt/State')
        # An upgrade boots without retained words or a matching resume picture.
        (directory / 'retained.bin').unlink(missing_ok=True)
        (directory / 'card/Newt/Cache/resume.pic').unlink(missing_ok=True)
        _, log = rust_preview.run(binary, directory, [], boot_kind='power-on')
    diag = dict(re.findall(r'(checkpoint_saved|character|reader_open|actual_character)=(\d+)',
                           log.split(' DIAG ')[-1]))
    if diag != {'checkpoint_saved': '1', 'character': str(character + 1),
                'reader_open': '1', 'actual_character': str(character)}:
        return f'cold power-on did not restore the page containing the saved checkpoint ({diag})'


PICTURE = 'card/Newt/Cache/resume.pic'
SHOWN = 'Reader picture: result=shown'
MISS = 'Reader picture miss'
SAVES = re.compile(r'Reader picture save: result=(\d)')
WRITTEN = '0'


def redraw(path):
    """Invert a band of the picture's page text and reseal it: a valid picture
    of other pixels, under the same book, position and settings."""
    data = bytearray(path.read_bytes())
    at = 512 + (len(data) - 512) // 2
    data[at:at + 600] = bytes(byte ^ 0xff for byte in data[at:at + 600])
    struct.pack_into('<I', data, 356, binascii.crc32(data[512:]))
    struct.pack_into('<I', data, 508, binascii.crc32(data[:508]))
    path.write_bytes(data)


@functools.cache
def picture_play(binary, keys, boot='deep-sleep', stale=True):
    """(final frame, serial log, picture file) of `keys` from a `boot` after a
    sleep in the book; stale redraws the saved picture first. A power-on has
    no retained words, as after an update."""
    with tempfile.TemporaryDirectory(prefix='newt-picture-') as scratch:
        directory = Path(scratch)
        preview_driver.world(binary, directory, preview_driver.parse(['--library-fixture', 'healthy']))
        # A known battery lets the reader store its pages; a picture shows only over them.
        preview_driver.write_conf(directory, {'telemetry': 'sample'})
        rust_preview.run(binary, directory, SLEEP_IN_BOOK)
        picture = directory / PICTURE
        if stale:
            redraw(picture)
        if boot == 'power-on':
            (directory / 'retained.bin').unlink(missing_ok=True)
        frames, log = rust_preview.run(binary, directory, keys, boot)
        return frames[-1], log, picture.read_bytes()


def stale_picture_repaints_once(binary):
    """The stale picture shows at the wake, then the real page replaces it at
    the same position. The next sleep writes a fresh picture, so the wake after
    it needs no repaint."""
    page, log, fresh = picture_play(binary, (), stale=False)
    if SHOWN not in log or MISS in log:
        return 'an unchanged picture is not shown and covered at the wake'
    repainted, log, _ = picture_play(binary, ())
    if SHOWN not in log or MISS not in log or repainted != page:
        return 'the wake does not replace a stale picture with the real page'
    final, log, rewritten = picture_play(binary, (POWER, rust_preview.WAKE))
    wakes = log.split(SHOWN)
    if len(wakes) != 3:
        return 'a wake does not show the picture'
    if SAVES.findall(wakes[1]) != [WRITTEN] or rewritten != fresh:
        return 'the sleep after the repaint keeps the stale picture'
    if MISS in wakes[2] or final != page:
        return 'the wake after the fresh picture repaints again'


def cold_picture_is_checked(binary):
    """A power-on has no mark from an earlier boot, so its picture is checked
    against the real page in the same boot that shows it."""
    page, log, _ = picture_play(binary, (), 'power-on', stale=False)
    if SHOWN not in log or MISS in log:
        return 'an unchanged picture is not shown and covered at power-on'
    repainted, log, _ = picture_play(binary, (), 'power-on')
    if SHOWN not in log or MISS not in log or repainted != page:
        return 'power-on does not replace a stale picture with the real page'


def cold_picture_round_trip(binary, change, shown=False):
    """Sleep on page 2, wake from card only, sleep, then cold boot again."""
    with tempfile.TemporaryDirectory(prefix='newt-picture-cold-') as scratch:
        directory = Path(scratch)
        preview_driver.world(binary, directory, preview_driver.parse(['--library-fixture', 'healthy']))
        preview_driver.write_conf(directory, {'telemetry': 'sample'})
        rust_preview.run(binary, directory, (CONFIRM, CONFIRM, RIGHT, POWER))
        picture = directory / PICTURE
        data = bytearray(picture.read_bytes())
        saved = str(u32(data, 76))
        assert int(saved) > 0, 'fixture must save a position past the first page'
        change(data)
        struct.pack_into('<I', data, 508, binascii.crc32(data[:508]))
        picture.write_bytes(data)
        redraw(picture)

        (directory / 'retained.bin').unlink()
        _, log = rust_preview.run(binary, directory, (POWER,), boot_kind='power-on')
        if (SHOWN in log) != shown or (MISS in log) != shown:
            return 'first wake did not handle the saved picture as expected'
        if diag_fields(log).get('character') != saved or SAVES.findall(log) != [WRITTEN]:
            return 'sleep after the first wake did not save the resumed page and replace the picture'

        (directory / 'retained.bin').unlink()
        _, log = rust_preview.run(binary, directory, (), boot_kind='power-on')
        diag = diag_fields(log)
        if diag.get('actual_character') != saved or diag.get('reader_open') != '1':
            return f'next cold boot did not read at the saved position ({diag})'
        if SHOWN not in log or MISS in log:
            return 'next cold boot did not reuse the replacement picture'


def font_selection_change(binary):
    def change(data):
        data[360] ^= 1
    return cold_picture_round_trip(binary, change)


def font_data_change(binary):
    def change(data):
        data[8] ^= 1
    return cold_picture_round_trip(binary, change)


ATLAS_CHANGE = ('reader-atlas/src/native.rs', 'g(4,16,0,15,0)', 'g(4,16,0,14,0)')
# Flip one ink bit after the trim byte, leaving the shape and offsets intact.
BITMAP_CHANGE = ('reader-atlas/native/22px.bin',
                 bytes.fromhex('81fffffb480ff805e79f3e6cd100010c'),
                 bytes.fromhex('817ffffb480ff805e79f3e6cd100010c'))
ZERO_ATLAS_DIGEST = ('reader-atlas/src/lib.rs',
                     'digest: decode_digest(env!("NEWT_READER_ATLAS_SHA256").as_bytes()),',
                     'digest: [0; 32],')


def switch_atlas(base, changed):
    """A real atlas change at the same font selection invalidates both ways."""
    with tempfile.TemporaryDirectory(prefix='newt-atlas-switch-') as scratch:
        directory = Path(scratch)
        preview_driver.world(base, directory, preview_driver.parse(['--library-fixture', 'healthy']))
        preview_driver.write_conf(directory, {'telemetry': 'sample'})
        rust_preview.run(base, directory, (CONFIRM, CONFIRM, RIGHT, POWER))
        saved = str(u32((directory / PICTURE).read_bytes(), 76))
        assert int(saved) > 0, 'fixture must save a position past the first page'

        for binary, keys in ((changed, (POWER,)), (base, ())):
            (directory / 'retained.bin').unlink()
            _, log = rust_preview.run(binary, directory, keys, boot_kind='power-on')
            if SHOWN in log:
                return 'wake showed a picture from the other atlas'
            diag = diag_fields(log)
            if keys:
                if diag.get('character') != saved or SAVES.findall(log) != [WRITTEN]:
                    return f'changed atlas did not save a replacement at the saved position ({diag})'
            elif diag.get('actual_character') != saved or diag.get('reader_open') != '1':
                return f'return to base did not open at the saved position ({diag})'


def legacy_picture_upgrade(binary):
    def legacy_v2(data):
        # v0.8.1's encoder writes version 2, zero at 8..40 and 360..508.
        # The path, saved page and other header fields are identical.
        struct.pack_into('<I', data, 4, 2)
        data[8:40] = bytes(32)
        data[360:508] = bytes(148)
    return cold_picture_round_trip(binary, legacy_v2)


def mismatch_keeps_wake_destination(binary):
    return cold_picture_round_trip(binary, lambda data: None, shown=True)


def wake_composes_its_page_once(binary):
    """The boot's open composes the page that its picture is checked against.
    Nothing composes it again unless the open also changed the save notice
    drawn on it."""
    with tempfile.TemporaryDirectory(prefix='newt-composed-') as scratch:
        directory = Path(scratch)
        preview_driver.world(binary, directory, preview_driver.parse(['--library-fixture', 'healthy']))
        preview_driver.write_conf(directory, {'telemetry': 'sample'})
        rust_preview.run(binary, directory, SLEEP_IN_BOOK)
        refused = directory / 'refused'
        shutil.copytree(directory, refused)
        preview_driver.write_conf(directory, {'telemetry': 'sample', 'card.trace': '/newt-sd',
                                              'card.trace.panel': '1'})
        frames, log = rust_preview.run(binary, directory, (), 'deep-sleep')
        assert SHOWN in log and MISS not in log, log
        trace = (directory / 'card-trace.txt').read_text().splitlines()
        loans = 0
        opened = trace[trace.index('refresh /newt-sd/ panel'):]
        for line in opened[opened.index('close /newt-sd/Newt/Stats/newt-stats.nrs') + 1:]:
            if line != 'frame /newt-sd/ panel':
                break
            loans += 1
        # Compose, read it back, rotate it. A second compose adds two.
        if loans > 4:
            return f'the wake composes its page again ({loans} frame loans after the open)'
        # A refused NVS save changes the notice after the open's compose.
        preview_driver.write_conf(refused, {'telemetry': 'sample', 'store.refuse': 'nvs'})
        redrawn = directory / 'redrawn'
        shutil.copytree(refused, redrawn)
        noticed = rust_preview.run(binary, refused, (), 'deep-sleep')[0][-1]
        if noticed != rust_preview.run(binary, redrawn, (RIGHT, LEFT), 'deep-sleep')[0][-1]:
            return 'the wake does not draw the notice its open raised'


@functools.cache
def play_cw(binary, keys, **conf):
    """Same fresh SD-library world as play(), configured for clockwise landscape."""
    with tempfile.TemporaryDirectory(prefix='newt-wake-cw-') as scratch:
        directory = Path(scratch)
        options = preview_driver.parse(['--library-fixture', 'healthy', '--reader-orientation', 'landscape-cw'])
        preview_driver.world(binary, directory, options)
        preview_driver.write_conf(directory, conf)
        frames, log = rust_preview.run(binary, directory, keys, 'power-on')
        return frames[-1], log


def clockwise_wake_open_buttons(binary):
    """In clockwise landscape, once a wake publishes its clockwise working frame,
    front 1 (Back) is Page forward and must not cancel the open, while front 4
    (Right) cancels the open and goes cleanly Home."""
    page1, _ = play_cw(binary, WAKE_IN_BOOK)
    page2, _ = play_cw(binary, (*WAKE_IN_BOOK, BACK))
    if page2 == page1:
        return 'clockwise front 1 does not advance after wake'
    after_front1, log = play_cw(binary, WAKE_IN_BOOK, **BACK_AT_OPEN)
    if after_front1 != page2:
        return 'clockwise front 1 during wake open does not advance to page 2'
    tail = log.split(' DIAG ')[-1]
    if 'STATUS screen=4 ' not in tail or 'orientation=landscape-cw ' not in tail:
        return 'clockwise front 1 during wake open did not stay on clockwise reading screen'
    home, log = play_cw(binary, WAKE_IN_BOOK, **BACK_AT_OPEN, **{'open.button': str(RIGHT)})
    if eligible(log) is not True or 'STATUS screen=0 ' not in log.split(' DIAG ')[-1]:
        return 'Home hides the cover or did not open after clockwise front 4 cancels the wake open'
    flashed, _ = play_cw(binary, WAKE_IN_BOOK, **BACK_AT_OPEN,
                         **{'open.button': str(RIGHT), 'freeze': 'open.back'})
    if flashed != home:
        return 'clockwise front 4 cancel paints a frame before Home'


@functools.cache
def reopen_cw_from_home(binary, keys, **conf):
    """Open a clockwise book once to populate warm pages and resume.pic, leave
    to portrait Home via front 4 (Right), then boot onto Home and run `keys`."""
    with tempfile.TemporaryDirectory(prefix='newt-home-cw-') as scratch:
        directory = Path(scratch)
        options = preview_driver.parse(['--library-fixture', 'healthy', '--reader-orientation', 'landscape-cw'])
        preview_driver.world(binary, directory, options)
        preview_driver.write_conf(directory, {'telemetry': 'sample'})
        rust_preview.run(binary, directory, (CONFIRM, CONFIRM, RIGHT), 'power-on')
        assert (directory / PICTURE).is_file(), 'clockwise exit to Home did not save resume.pic'
        preview_driver.write_conf(directory, {'telemetry': 'sample', **conf})
        frames, log = rust_preview.run(binary, directory, keys, 'power-on')
        return frames[-1], log


def clockwise_reopen_from_home_picture_buttons(binary):
    """Reopening a clockwise book from portrait Home publishes its clockwise
    resume picture inside with_open before the reader finishes loading. Front 1
    pressed in that window must advance to page 2 (not cancel), while front 4
    must cancel the open and return Home."""
    home, _ = reopen_cw_from_home(binary, ())
    page1, log = reopen_cw_from_home(binary, (BACK,))
    if SHOWN not in log:
        return 'reopen from Home did not publish the clockwise resume picture'
    page2, _ = reopen_cw_from_home(binary, (BACK, BACK))
    if page2 == page1:
        return 'clockwise front 1 does not advance after reopen from Home'
    after_front1, log = reopen_cw_from_home(
        binary, (BACK,), **{'card.back': '/Pages/', 'card.after_refresh': '2', 'card.button': str(BACK)})
    if SHOWN not in log or after_front1 != page2:
        return 'clockwise front 1 after resume picture publish during Home reopen did not advance to page 2'
    cancelled_home, log = reopen_cw_from_home(
        binary, (BACK,), **{'card.back': '/Pages/', 'card.after_refresh': '2', 'card.button': str(RIGHT)})
    if SHOWN not in log or cancelled_home != home or eligible(log) is not True:
        return 'clockwise front 4 after resume picture publish did not cancel cleanly to Home'
    if not re.search(r'Reader route: [^\n]*ready=0 [^\n]*cancel=1 active=1', log):
        return 'clockwise front 4 did not cancel the in-flight open'


def diag_fields(log):
    return dict(re.findall(
        r'(restored|checkpoint_saved|spine|character|reader_open|progress_ready|actual_spine|actual_character)=(\d+)',
        log.split(' DIAG ')[-1]))


def reseal_sleep(retained, **changes):
    """Update fields in retained.bin's 17-word SleepRecord and recompute word-FNV."""
    words = list(struct.unpack_from('<17I', retained, 0))
    offsets = {'screen': 2, 'character': 6, 'rejected': 7, 'sequence': 9, 'saved': 14, 'recovery': 15}
    for key, value in changes.items():
        words[offsets[key]] = value
    h = 2166136261
    for word in words[1:16]:
        h = ((h ^ word) * 16777619) & 0xffffffff
    words[16] = h
    out = bytearray(retained)
    struct.pack_into('<17I', out, 0, *words)
    return bytes(out)


def stale_world(binary, directory):
    """Advance an SD book to page 2 (captured as stale RTC + resume.pic), then
    two more pages so durable SD holds a newer sequence and character."""
    preview_driver.world(binary, directory, preview_driver.parse(['--library-fixture', 'healthy']))
    preview_driver.write_conf(directory, {'telemetry': 'sample'})
    rust_preview.run(binary, directory, (CONFIRM, CONFIRM, RIGHT, POWER))
    stale_rtc = (directory / 'retained.bin').read_bytes()
    stale_pic = (directory / PICTURE).read_bytes()
    rust_preview.run(binary, directory, (RIGHT, RIGHT, POWER), boot_kind='deep-sleep')
    newer_rtc = (directory / 'retained.bin').read_bytes()
    stale_char = u32(stale_rtc, 24)
    newer_char = u32(newer_rtc, 24)
    assert newer_char > stale_char > 0
    return stale_rtc, stale_pic, stale_char, newer_char


def durable_beats_stale_rtc(binary):
    """#111: newer durable progress wins over a stale RTC sleep record across
    cold boot, warm deep-sleep wake, aborted-sleep restart, stale unconfirmed
    flags, stale Home PendingExact, and shifted durable layout boundaries."""
    with tempfile.TemporaryDirectory(prefix='newt-stale-rtc-') as scratch:
        d = Path(scratch)
        stale_rtc, stale_pic, _, newer = stale_world(binary, d)
        # 1. Cold power-on discards stale RTC and restores durable progress.
        (d / 'retained.bin').write_bytes(stale_rtc)
        _, log = rust_preview.run(binary, d, (), boot_kind='power-on')
        if diag_fields(log).get('actual_character') != str(newer):
            return f'cold power-on did not open newer durable progress ({diag_fields(log)})'
        # 2. Warm deep-sleep wake: durable beats stale RTC; stale picture is skipped.
        (d / 'retained.bin').write_bytes(stale_rtc)
        (d / PICTURE).write_bytes(stale_pic)
        _, log = rust_preview.run(binary, d, (), boot_kind='deep-sleep')
        got = diag_fields(log)
        if (got.get('restored'), got.get('checkpoint_saved'), got.get('character'),
                got.get('actual_character')) != ('1', '1', str(newer), str(newer)):
            return f'warm wake let stale RTC replace newer durable progress ({got})'
        if SHOWN in log:
            return 'warm wake flashed the stale RTC page picture instead of newer durable progress'
        # 3. Aborted-sleep software restart: durable beats stale RTC too.
        (d / 'retained.bin').write_bytes(reseal_sleep(stale_rtc, rejected=1))
        _, log = rust_preview.run(binary, d, (), boot_kind='software')
        if diag_fields(log).get('actual_character') != str(newer):
            return f'aborted-sleep restart let stale RTC replace durable progress ({diag_fields(log)})'
        # 4. Stale unconfirmed RTC (saved=0, PendingExact|PAGE): durable wins & clears notice.
        (d / 'retained.bin').write_bytes(reseal_sleep(stale_rtc, saved=0, recovery=5))
        _, log = rust_preview.run(binary, d, (), boot_kind='deep-sleep')
        got = diag_fields(log)
        if (got.get('checkpoint_saved'), got.get('actual_character')) != ('1', str(newer)):
            return f'stale unconfirmed RTC beat newer durable progress ({got})'
        # 5. Stale Home PendingExact RTC: stays Home, Read opens newer durable, Books not blocked.
        (d / 'retained.bin').write_bytes(reseal_sleep(stale_rtc, screen=0, saved=0, recovery=5))
        _, log = rust_preview.run(binary, d, (BACK,), boot_kind='deep-sleep')
        if diag_fields(log).get('actual_character') != str(newer):
            return f'stale Home PendingExact RTC replaced durable progress ({diag_fields(log)})'
        # 6. Shifted durable boundary (e.g. saved under another layout) while stale RTC matches
        #    current settings: must open via anchor policy (not stale RTC's ExactPage).
        shifted = save_stale_boundary(d / 'card/Newt/State')
        assert shifted == newer
        (d / 'retained.bin').write_bytes(stale_rtc)
        _, log = rust_preview.run(binary, d, (), boot_kind='deep-sleep')
        got = diag_fields(log)
        if (got.get('reader_open'), got.get('character'), got.get('actual_character')) != (
                '1', str(newer + 1), str(newer)):
            return f'warm wake failed to open shifted durable boundary ({got})'


def warm_fallback_failed_commit_and_storage_faults(binary):
    """Unconfirmed live progress at equal sequence survives a failed commit,
    lost-ack commits promote to durable on wake, and missing/corrupt durable
    storage still admits valid warm RTC while cold boot stays fail-closed."""
    with tempfile.TemporaryDirectory(prefix='newt-rtc-faults-') as scratch:
        d = Path(scratch)
        preview_driver.world(binary, d, preview_driver.parse(['--library-fixture', 'healthy']))
        rust_preview.run(binary, d, (CONFIRM, CONFIRM, RIGHT, POWER))
        base_rtc = (d / 'retained.bin').read_bytes()
        base_char = u32(base_rtc, 24)
        # 1. Refused write: durable stays at base_char (same seq), RTC carries unsaved page 3.
        preview_driver.write_conf(d, {'store.refuse': 'card-write:/newt-sd/Newt/State/nb'})
        rust_preview.run(binary, d, (RIGHT, POWER), boot_kind='deep-sleep')
        unconfirmed_rtc = (d / 'retained.bin').read_bytes()
        unsaved_char = u32(unconfirmed_rtc, 24)
        assert unsaved_char > base_char and u32(unconfirmed_rtc, 56) == 0
        preview_driver.write_conf(d, {'store.refuse': ''})
        _, log = rust_preview.run(binary, d, (), boot_kind='deep-sleep')
        got = diag_fields(log)
        if (got.get('checkpoint_saved'), got.get('actual_character')) != ('0', str(unsaved_char)):
            return f'unconfirmed warm wake lost unsaved live page ({got}, want {unsaved_char})'
        # 2. Lost-ack sync drop: bytes land on SD with seq+1 while RTC has old seq & saved=0.
        (d / 'retained.bin').write_bytes(base_rtc)
        preview_driver.write_conf(d, {'store.drop': 'card-sync:/newt-sd/Newt/State/nb'})
        rust_preview.run(binary, d, (RIGHT, POWER), boot_kind='deep-sleep')
        assert u32((d / 'retained.bin').read_bytes(), 56) == 0
        preview_driver.write_conf(d, {'store.drop': ''})
        _, log = rust_preview.run(binary, d, (), boot_kind='deep-sleep')
        got = diag_fields(log)
        if (got.get('checkpoint_saved'), got.get('actual_character')) != ('1', str(unsaved_char)):
            return f'lost-ack warm wake did not promote to committed durable progress ({got})'
        # 3. Corrupt durable progress payload inside intact NRSK slots: warm wake
        #    uses valid RTC; cold power-on refuses open (progress_ready=0).
        progress_path, = (d / 'card/Newt/State').glob('nb*.nrs')
        raw = bytearray(progress_path.read_bytes())
        corrupted = 0
        for at in range(512, len(raw), 512):
            if raw[at:at + 4] == b'NRSK' and raw[at + 20:at + 24] == b'NWTR':
                raw[at + 68] ^= 1  # corrupt NWTR CRC32 inside an intact NRSK envelope
                struct.pack_into('<I', raw, at + 252, preview_driver.crc32c(raw[at:at + 252]))
                corrupted += 1
        assert corrupted >= 1
        progress_path.write_bytes(raw)
        (d / 'retained.bin').write_bytes(base_rtc)
        _, log = rust_preview.run(binary, d, (), boot_kind='deep-sleep')
        if diag_fields(log).get('actual_character') != str(base_char):
            return f'warm wake with corrupt durable did not use valid RTC fallback ({diag_fields(log)})'
        (d / 'card/Newt/State/newt-resume.nrs').unlink(missing_ok=True)
        _, log = rust_preview.run(binary, d, (BACK,), boot_kind='power-on')
        got = diag_fields(log)
        if got.get('reader_open') != '0' or got.get('progress_ready') != '0':
            return f'cold power-on opened despite corrupt durable progress ({got})'
        # 4. Missing durable storage: warm wake uses valid RTC; cold power-on starts cleanly at 0.
        progress_path.unlink()
        (d / 'retained.bin').write_bytes(base_rtc)
        _, log = rust_preview.run(binary, d, (), boot_kind='deep-sleep')
        if diag_fields(log).get('actual_character') != str(base_char):
            return f'warm wake with missing durable did not use valid RTC fallback ({diag_fields(log)})'
        _, log = rust_preview.run(binary, d, (BACK,), boot_kind='power-on')
        got = diag_fields(log)
        if (got.get('reader_open'), got.get('actual_character')) != ('1', '0'):
            return f'cold power-on with missing durable did not start cleanly at 0 ({got})'


def late_reload_reconciles_stale_pending_recovery(binary):
    """When boot sees only the older durable slot and admits RTC PendingAnchor
    (RestorePolicy::Validated), and open's reload later reads a newer durable
    progress record, open must promote PendingRecovery instead of letting
    PendingRecovery shadow this.saved (rust/firmware/reader_image_operation.rs:84, #111)."""
    with tempfile.TemporaryDirectory(prefix='newt-late-reload-') as scratch:
        d = Path(scratch)
        stale_rtc, _, _, newer = stale_world(binary, d)
        progress_path, = (d / 'card/Newt/State').glob('nb*.nrs')
        raw = bytearray(progress_path.read_bytes())
        # Slot0 copy 1 starts at byte 2048 (the file's middle byte) and holds seq 3.
        # Flip it before boot so boot_restore sees only seq 2; card.edit flips it
        # back when prepare_image opens the EPUB, before Validated reloads progress.
        assert raw[2048:2052] == b'NRSK' and raw[2068:2072] == b'NWTR'
        assert u32(raw, 2092) == newer
        raw[2048] ^= 1
        progress_path.write_bytes(raw)
        (d / 'retained.bin').write_bytes(reseal_sleep(stale_rtc, recovery=2))
        preview_driver.write_conf(d, {
            'card.edit': f'/newt-sd/Newt/State/{progress_path.name}',
            'card.edit.on': '/Newt/Books/',
        })
        _, log = rust_preview.run(binary, d, (), boot_kind='deep-sleep')
        got = diag_fields(log)
        if (got.get('reader_open'), got.get('actual_character')) != ('1', str(newer)):
            return f'open did not reconcile stale PendingRecovery with newer durable progress ({got})'


def lost_ack_then_refused_write_keeps_later_position(binary):
    """A lost sync ack followed by a later forward or backward page turn whose
    write is refused must keep the later retained page on wake and on late
    PendingRecovery reload, never rolling back to the older durable page."""
    faults = {
        'store.drop': 'card-sync:/newt-sd/Newt/State/nb',
        'store.refuse': 'card-write:/newt-sd/Newt/State/nb',
        'store.refuse.after': '3',
    }
    for label, script, check in (
        ('forward', (RIGHT, WAIT_MINUTE, RIGHT, POWER), lambda live, dur: live > dur),
        ('backward', (RIGHT, WAIT_MINUTE, LEFT, LEFT, POWER), lambda live, dur: live == 0 < dur),
    ):
        with tempfile.TemporaryDirectory(prefix=f'newt-two-fault-{label}-') as scratch:
            d = Path(scratch)
            preview_driver.world(binary, d, preview_driver.parse(['--library-fixture', 'healthy']))
            rust_preview.run(binary, d, (CONFIRM, CONFIRM, RIGHT, POWER))
            base_char = u32((d / 'retained.bin').read_bytes(), 24)
            preview_driver.write_conf(d, faults)
            rust_preview.run(binary, d, script, boot_kind='deep-sleep')
            rtc = (d / 'retained.bin').read_bytes()
            live_char = u32(rtc, 24)
            progress_path, = (d / 'card/Newt/State').glob('nb*.nrs')
            raw, latest = durable_slot(progress_path, b'NWTR')
            durable_seq, durable_char = u32(raw, latest + 28), u32(raw, latest + 44)
            assert durable_seq == 3 and durable_char > base_char and u32(rtc, 56) == 0
            assert check(live_char, durable_char), (label, live_char, durable_char)
            preview_driver.write_conf(d, {})
            _, log = rust_preview.run(binary, d, (), boot_kind='deep-sleep')
            got = diag_fields(log)
            if (got.get('checkpoint_saved'), got.get('actual_character')) != ('0', str(live_char)):
                return f'{label} wake rolled back to older durable page ({got}, want {live_char})'
            if label == 'forward':
                # Home PendingAnchor (RestorePolicy::Validated) reloads durable progress on Read.
                anchor = reseal_sleep(rtc, screen=0, recovery=(u32(rtc, 60) & ~3) | 2)
                (d / 'retained.bin').write_bytes(anchor)
                _, log = rust_preview.run(binary, d, (BACK,), boot_kind='deep-sleep')
                got = diag_fields(log)
                if (got.get('checkpoint_saved'), got.get('actual_character')) != ('0', str(live_char)):
                    return f'late reload rolled back PendingRecovery ({got}, want {live_char})'


def sample_durable_beats_stale_rtc(binary):
    """Embedded sample (NVS newt_reader) obeys the same freshness rule on warm wake."""
    with tempfile.TemporaryDirectory(prefix='newt-sample-rtc-') as scratch:
        d = Path(scratch)
        preview_driver.world(binary, d, preview_driver.parse([]))
        rust_preview.run(binary, d, (BACK, RIGHT, POWER))
        stale_rtc = (d / 'retained.bin').read_bytes()
        rust_preview.run(binary, d, (RIGHT, RIGHT, POWER), boot_kind='deep-sleep')
        newer = u32((d / 'retained.bin').read_bytes(), 24)
        assert newer > u32(stale_rtc, 24) > 0
        (d / 'retained.bin').write_bytes(stale_rtc)
        _, log = rust_preview.run(binary, d, (), boot_kind='deep-sleep')
        got = diag_fields(log)
        if (got.get('reader_open'), got.get('actual_character')) != ('1', str(newer)):
            return f'sample warm wake let stale RTC replace newer NVS progress ({got})'
        (d / 'retained.bin').write_bytes(stale_rtc)
        _, log = rust_preview.run(binary, d, (BACK,), boot_kind='power-on')
        if diag_fields(log).get('actual_character') != str(newer):
            return f'sample cold power-on did not restore newer NVS progress ({diag_fields(log)})'


def home_from_pre_picture_metadata(binary):
    """Cold boot with released policy-1 Home records and a real SD checkpoint."""
    with tempfile.TemporaryDirectory(prefix='newt-home-metadata-') as scratch:
        d = Path(scratch)
        preview_driver.world(binary, d, preview_driver.parse(['--library-fixture', 'healthy']))
        rust_preview.run(binary, d, (CONFIRM, CONFIRM, RIGHT, RIGHT, BACK))
        card = d / 'card/Newt'
        meta = card / 'Cache/Meta'
        (current,) = meta.glob('*-00000002.ntsm')
        (estimate,) = meta.glob('*.ntpe')
        legacy = current.with_name(current.name.replace('-00000002.ntsm', '-00000001.ntsm'))
        current_title = bytearray(current.read_bytes()[:328])
        current_estimate = bytearray(estimate.read_bytes()[:-12])
        assert current_title[:12] == b'NTSM0001\x02\0\0\0'
        assert current_estimate[:12] == b'NTPE0001\x02\0\0\0'

        def cache(path, payload, policy):
            content = bytearray(payload)
            struct.pack_into('<I', content, 8, policy)
            path.write_bytes(content + struct.pack('<II4s', binascii.crc32(content), len(content), b'NTCC'))

        def home():
            preview_driver.fresh(d)
            (d / 'retained.bin').unlink(missing_ok=True)
            return rust_preview.run(binary, d, ())[0][-1]

        # Make exact counts and weights describe the same percent. A title-only
        # current record plus weights is the reference estimated Home frame.
        struct.pack_into('<I', current_title, 12, 0)
        chapter_chars = u32(current_estimate, 16)
        assert chapter_chars > 0 and u32(current_estimate, 12) == 0
        struct.pack_into('<QQQ', current_estimate, 56, 0, chapter_chars, 2 * chapter_chars)
        cache(current, current_title, 2)
        cache(estimate, current_estimate, 2)
        expected = home()
        state = {p: p.read_bytes() for p in (card / 'State').glob('*.nrs')
                 if p.name.startswith(('nb', 'newt-selected.', 'newt-resume.'))}
        assert len(state) == 3, list(state)

        cache(legacy, current_title, 1)
        current.unlink()
        cache(estimate, current_estimate, 1)
        if home() != expected:
            return 'Home lost its title or estimate when only policy-1 records exist'

        counts = bytearray(current_title) + struct.pack('<II', chapter_chars, chapter_chars)
        struct.pack_into('<I', counts, 12, 2)
        cache(legacy, counts, 1)
        estimate.unlink()
        if home() != expected:
            return 'Home lost its estimated progress from complete policy-1 counts'
        old_counts = bytearray(current_title) + struct.pack('<I', chapter_chars)
        struct.pack_into('<I', old_counts, 12, 1)
        cache(legacy, old_counts, 1)
        old_frame = home()
        if old_frame == expected:
            return 'Different policy-1 counts did not change Home progress'
        cache(current, counts, 2)
        current_frame = home()
        legacy.unlink()
        if current_frame != expected or home() != current_frame:
            return 'Home let policy-1 metadata override complete current metadata'

        current.unlink()
        missing = home()
        if missing == expected:
            return 'Home failed to distinguish missing progress from a valid estimate'
        counts[16] ^= 1
        current_estimate[24] ^= 1
        cache(legacy, counts, 1)
        cache(estimate, current_estimate, 1)
        if home() != missing:
            return 'Home used cached metadata bound to another book'
        if any(path.read_bytes() != data for path, data in state.items()):
            return 'Home rewrote a durable reading record while loading display metadata'


# The reader trusts any shown picture without comparing it with the real page.
UNCHECKED = ('reader_image_paint.rs',
             '        let covered = check == newt_core::resume_picture::Check::Covered;',
             '        let covered = check != newt_core::resume_picture::Check::None;')
PUBLISH_BACK_SYNC = ('app_runtime/display.rs',
                     '        control.set_clockwise_back(orientation == Orientation::LandscapeCw);',
                     '        let _ = control;')
RELEASE = ('reader_image_session.rs',
           '        if self.close_runtime(home).is_err() { crate::app_power::stop(); }\n'
           '        self.memory = ReaderBacking::Interrupted;',
           '        self.memory = ReaderBacking::Interrupted;')
# (case, its controls: (generated firmware file, exact text, replacement))
CASES = [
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
    (read_failure, []),
    (timeout, [
        # A timeout counts as a press.
        ('reader_image_session.rs',
         '        if !events.control.cancelled() || events.control.timed_out() { return false; }',
         '        if !events.control.cancelled() { return false; }')]),
    (read_after_cancel, []),
    (cold_resume_has_one_progress_scan, [
        ('reader_image_boot.rs',
         '                            |_, saved, _| {\n'
         '                                let Some(peer) = peer else { return Load::Empty; };\n'
         '                                *saved = peer;\n'
         '                                Load::Loaded(())\n'
         '                            }',
         '                            |store, saved, at| selection.load_checkpoint(store, saved, at)')]),
    (cold_resume_refuses_unknown_peer_schema, []),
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
    (home_from_pre_picture_metadata, [
        ('reader_image_boot.rs',
         '    for policy in [POLICY_VERSION, PRE_PICTURE_POLICY_VERSION] {',
         '    let _ = PRE_PICTURE_POLICY_VERSION;\n    for policy in [POLICY_VERSION] {'),
        ('reader_image_boot.rs',
         '    for policy in [POLICY_VERSION, PRE_PICTURE_POLICY_VERSION] {',
         '    for policy in [PRE_PICTURE_POLICY_VERSION, POLICY_VERSION] {')]),
    (cold_power_on_at_old_boundary, [
        # Boot asks a durable reopen for its exact page.
        ('reader_image_boot.rs',
         '                policy: boot_restore_policy(durable_checkpoint,\n'
         '                    report.restored.then_some(&boot.record), self.settings),',
         '                policy: if durable { newt_reader_ui::RestorePolicy::ExactPage } '
         'else { boot_restore_policy(durable_checkpoint,\n'
         '                    report.restored.then_some(&boot.record), self.settings) },')]),
    (stale_picture_repaints_once, [
        UNCHECKED,
        # A save skips the picture whose binding and footer match.
        ('reader_image_picture.rs',
         '        let holds = !self.picture.stale() && home.with_storage_io(|_, io| {',
         '        let holds = home.with_storage_io(|_, io| {')]),
    (cold_picture_is_checked, [UNCHECKED]),
    (font_selection_change, []),
    (font_data_change, []),
    (legacy_picture_upgrade, []),
    (mismatch_keeps_wake_destination, [
        ('reader_image_boot.rs', '        if durable && !report.restored {',
         '        if false && durable && !report.restored {')]),
    (wake_composes_its_page_once, [
        # The first paint always composes again.
        ('reader_image_paint.rs',
         '        let composed = core::mem::take(&mut ui.displayed.composed);',
         '        let composed = core::mem::take(&mut ui.displayed.composed) && false;'),
        # A changed notice keeps the page composed without it.
        ('reader_image_open.rs',
         '            && notice == (ui.info.storage(), ui.info.page_save_unconfirmed());',
         '            && notice.1 == notice.1;')]),
    (clockwise_wake_open_buttons, [PUBLISH_BACK_SYNC]),
    (clockwise_reopen_from_home_picture_buttons, [PUBLISH_BACK_SYNC]),
    (durable_beats_stale_rtc, [
        # Admitted sleep record overwrites newer durable progress without comparing sequence (#111).
        ('retained_runtime/record.rs',
         '        if expected.durable_present\n'
         '            && progress.supersedes(&retained, record.checkpoint_saved != 0, record.attempted_sequence())\n'
         '        {',
         '        if false && expected.durable_present\n'
         '            && progress.supersedes(&retained, record.checkpoint_saved != 0, record.attempted_sequence())\n'
         '        {'),
        # Superseded warm wake keeps stale RTC's ExactPage policy instead of ColdCheckpoint (#111).
        ('reader_image_boot.rs',
         '            } else if report.durable_progress {\n'
         '                Some(DurableCheckpoint::PageStart)\n',
         '            } else if false && report.durable_progress {\n'
         '                Some(DurableCheckpoint::PageStart)\n')]),
    (warm_fallback_failed_commit_and_storage_faults, []),
    (late_reload_reconciles_stale_pending_recovery, [
        # Reloaded durable progress does not reconcile PendingRecovery before open (#111).
        ('reader_image_open.rs',
         '                self.reconcile_recovery_progress();\n',
         '                let _ = Self::reconcile_recovery_progress;\n')]),
    (lost_ack_then_refused_write_keeps_later_position, [
        # Boot restore drops attempted-sequence provenance and rolls back after lost ack + refusal.
        ('retained_runtime/record.rs',
         '            && progress.supersedes(&retained, record.checkpoint_saved != 0, record.attempted_sequence())',
         '            && progress.supersedes(&retained, record.checkpoint_saved != 0, retained.sequence)'),
        # PendingRecovery late reload drops attempted-sequence provenance and rolls back.
        ('reader_pending_recovery.rs',
         '        if !durable.supersedes(&self.progress, checkpoint_saved, self.attempted_sequence) {',
         '        if !durable.supersedes(&self.progress, checkpoint_saved, self.progress.sequence) {')]),
    (sample_durable_beats_stale_rtc, []),
]


def main():
    # The gate passes its one preview build; controls relink from it.
    binary = rust_preview.FIRMWARE if len(sys.argv) == 2 else rust_preview.build()
    for case, _ in CASES:
        problem = case(binary)
        assert problem is None, f'{case.__name__}: {problem}'
    atlas_changes = (ATLAS_CHANGE, BITMAP_CHANGE)
    for change in atlas_changes:
        changed_atlas = rust_preview.control([], optimize=False, dependencies=[change])
        problem = switch_atlas(binary, changed_atlas)
        assert problem is None, f'switch_atlas ({change[0]}): {problem}'
    total = len(CASES) + len(atlas_changes)
    if not negative_controls(__file__):
        print(f'PASS: {total} wake and cold-start flows run the firmware (controls not in this tier)')
        return
    # Cases that share a control share its build. The preview's clock is fake,
    # so these assertions don't depend on CPU speed and controls skip optimization.
    built = {}
    for case, controls in CASES:
        for edit in controls:
            if edit not in built:
                built[edit] = rust_preview.control([edit], optimize=False)
            assert case(built[edit]) is not None, f'{case.__name__}: passes with {edit[0]} changed'
    unchecked_peer = rust_preview.control([], optimize=False, dependencies=[
        ('core/src/progress_store.rs',
         'let acknowledged = if self.slots.unknown_schema { Load::Failed } else {',
         'let acknowledged = if false { Load::Failed } else {')])
    assert cold_resume_refuses_unknown_peer_schema(unchecked_peer) is not None
    # Remove each font field from equality in a generated dependency copy.
    # Every other binding component stays the same across the two boots.
    for case, kept in [(font_selection_change, 'digest'), (font_data_change, 'selection')]:
        missing_field = rust_preview.control([], optimize=False, dependencies=[
            ('core/src/resume_picture.rs',
             '#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]\npub struct FontKey',
             f'impl PartialEq for FontKey {{\n'
             f'    fn eq(&self, other: &Self) -> bool {{ self.{kept} == other.{kept} }}\n'
             f'}}\n#[derive(Clone, Copy, Debug, Default, Eq)]\npub struct FontKey')])
        assert case(missing_field) == 'first wake did not handle the saved picture as expected'
    zero_base = rust_preview.control([], optimize=False, dependencies=[ZERO_ATLAS_DIGEST])
    zero_changed = rust_preview.control([], optimize=False, dependencies=[ZERO_ATLAS_DIGEST, ATLAS_CHANGE])
    assert switch_atlas(zero_base, zero_changed) == 'wake showed a picture from the other atlas'
    print(f'PASS: {total} wake and cold-start flows run the firmware; each control fails')


if __name__ == '__main__':
    main()
