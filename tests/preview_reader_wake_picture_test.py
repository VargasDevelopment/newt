#!/usr/bin/env python3
"""Resume picture validation, repaint, and clockwise input on wake."""
import binascii
import functools
from pathlib import Path
import re
import shutil
import struct
import tempfile
import zipfile

from preview_reader_wake_support import (
    BACK, BACK_AT_OPEN, CONFIRM, LEFT, PICTURE, POWER, RIGHT, SHOWN, SLEEP_IN_BOOK, WAKE_IN_BOOK,
    check_cases, check_controls, diag_fields, eligible, preview_binary, preview_driver,
    rust_preview, u32,
)
from gate_tier import negative_controls  # noqa: E402
from dev_usb_firmware_rows import decode_firmware_row  # noqa: E402
from preview_reader_reimport_test import mutate_epub_block1, pad_epub


MISS = 'Reader picture miss'
SAVES = re.compile(r'Reader picture save: result=(\d)')
WRITTEN = '0'


def drop_pages(directory):
    for path in (directory / 'card/Newt/Cache/Pages').glob('*.FBP'):
        path.unlink()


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
def picture_play(binary, keys, boot='deep-sleep', stale=True, **faults):
    """(final frame, serial log, picture file) of `keys` from a `boot` after a
    sleep in the book; stale redraws the saved picture first. A power-on has
    no retained words, as after an update."""
    with tempfile.TemporaryDirectory(prefix='newt-picture-') as scratch:
        directory = Path(scratch)
        preview_driver.world(binary, directory, preview_driver.parse(['--library-fixture', 'healthy']))
        rust_preview.run(binary, directory, SLEEP_IN_BOOK)
        drop_pages(directory)
        picture = directory / PICTURE
        if stale:
            redraw(picture)
        if boot == 'power-on':
            (directory / 'retained.bin').unlink(missing_ok=True)
        preview_driver.write_conf(directory, faults)
        frames, log = rust_preview.run(binary, directory, keys, boot)
        return frames[-1], log, picture.read_bytes()


def reader_heap_stages(binary):
    """The bench can separate first open, picture write and same-boot Home reopen."""
    with tempfile.TemporaryDirectory(prefix='newt-reader-heap-') as scratch:
        world = Path(scratch)
        preview_driver.world(binary, world, preview_driver.parse(['--library-fixture', 'healthy']))
        preview_driver.write_conf(world, {'telemetry': 'sample', 'usb.ring': '1'})
        _, log = rust_preview.run(binary, world, (CONFIRM, CONFIRM, RIGHT, BACK, BACK))
        if any(log.count(f'Reader index{suffix}:') != 2 for suffix in ('', ' io', ' source')):
            return 'heap telemetry crowded out index diagnostics'
        if SAVES.findall(log) != [WRITTEN] or diag_fields(log).get('reader_open') != '1':
            return 'fixture did not write a picture and reopen the book'

    def stages(text):
        rows = [decode_firmware_row(line.encode()) for line in text.splitlines() if line.startswith('Reader heap:')]
        for row in rows:
            if not row or row['row'] != 'reader_heap' or (
                row['before'], row['free_heap'], row['largest_free_block'], row['heap_min_free'],
                row['monitor_start'], row['monitor_stop']
            ) != (172032, 172032, 110592, 150000, 0, 0):
                return []
        return [row['stage'] for row in rows]

    source = ['source_owner', 'source_file', 'session', 'source', 'receipt']
    page = ['chapter', 'restore', 'render']
    expected = [
        'books', 'select', *source, 'books_progress', 'progress', 'admission', 'index_build', *page,
        'commit', 'steady', 'close', 'picture_save', 'release',
        'home', *source, 'progress', 'cache', 'admission', 'index_hit', 'verify_reuse', *page, 'steady',
    ]
    if stages(log) != expected:
        return f'unexpected reader heap stages or invalid monitor sample: {stages(log)}'
    # With Pages gone, the saved picture needs its own verification before admission.
    _, wake, _ = picture_play(binary, (), stale=False)
    if stages(wake)[:1] != ['resume'] or 'picture_header picture_verify picture_load admission' not in ' '.join(stages(wake)):
        return 'missing picture verification heap intervals'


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


def back_during_picture_read(binary):
    # Skip both header reads and press Back during the pixel read.
    _, log, _ = picture_play(binary, (), stale=False, **{
        'open.back': '/resume.pic', 'open.after_refresh': '0', 'open.skip': '2',
    })
    if SHOWN in log or 'STATUS screen=0 ' not in log:
        return 'the picture refreshed after Back interrupted its SD read'


def cold_picture_round_trip(binary, change, shown=False):
    """Sleep on page 2, wake from card only, sleep, then cold boot again."""
    with tempfile.TemporaryDirectory(prefix='newt-picture-cold-') as scratch:
        directory = Path(scratch)
        preview_driver.world(binary, directory, preview_driver.parse(['--library-fixture', 'healthy']))
        preview_driver.write_conf(directory, {'telemetry': 'sample'})
        rust_preview.run(binary, directory, (CONFIRM, CONFIRM, RIGHT, POWER))
        drop_pages(directory)
        preview_driver.write_conf(directory, {'telemetry': ''})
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
                     '= decode_digest(env!("NEWT_READER_ATLAS_SHA256").as_bytes());',
                     '= [0; 32];')


def switch_atlas(base, changed):
    """A real atlas change at the same font selection invalidates both ways."""
    with tempfile.TemporaryDirectory(prefix='newt-atlas-switch-') as scratch:
        directory = Path(scratch)
        preview_driver.world(base, directory, preview_driver.parse(['--library-fixture', 'healthy']))
        preview_driver.write_conf(directory, {'telemetry': 'sample'})
        rust_preview.run(base, directory, (CONFIRM, CONFIRM, RIGHT, POWER))
        drop_pages(directory)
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


def reopen_with_one_fast_path(binary):
    """A durable book can reopen directly with just a picture or just Pages."""
    with tempfile.TemporaryDirectory(prefix='newt-open-one-cache-') as scratch:
        root = Path(scratch)
        for route, exit_key, keys, refreshes in (
            ('home', BACK, (BACK,), 2), ('wake', POWER, (), 1),
        ):
            for keep in ('picture', 'pages', 'both', 'no-index'):
                world = root / f'{route}-{keep}'
                preview_driver.world(binary, world, preview_driver.parse(['--library-fixture', 'healthy']))
                preview_driver.write_conf(world, {'telemetry': 'sample'})
                rust_preview.run(binary, world, (CONFIRM, CONFIRM, RIGHT, exit_key), 'power-on')
                picture = world / PICTURE
                want = str(u32(picture.read_bytes(), 76))
                pages = list((world / 'card/Newt/Cache/Pages').glob('*.FBP'))
                assert pages and int(want) > 0
                if keep == 'picture':
                    drop_pages(world)
                elif keep == 'pages':
                    picture.unlink()
                elif keep == 'no-index':
                    index, = (world / 'card/Newt/Cache/Index').glob('*.IDX')
                    index.unlink()
                (world / 'retained.bin').unlink(missing_ok=True)
                preview_driver.fresh(world)
                preview_driver.write_conf(world, {'card.trace': '/newt-sd', 'card.trace.panel': '1'})
                _, log = rust_preview.run(binary, world, keys, 'power-on')
                got = diag_fields(log)
                if got.get('reader_open') != '1' or got.get('actual_character') != want:
                    return f'{route} via {keep} did not open at the saved place ({got})'
                if (SHOWN in log) != (keep in ('picture', 'no-index')):
                    return f'{route} via {keep} did not use its available fast path'
                trace = (world / 'card-trace.txt').read_text().splitlines()
                if trace.count('refresh /newt-sd/ panel') != refreshes:
                    return f'{route} via {keep} refreshed a working card'


def picture_needs_digest_without_pages(binary):
    """Size, mtime and ZIP CRC still match after bytes in another chapter change."""
    with tempfile.TemporaryDirectory(prefix='newt-picture-changed-') as scratch:
        world = Path(scratch)
        preview_driver.world(binary, world, preview_driver.parse(['--library-fixture', 'healthy']))
        book = sorted((world / 'card/Newt/Books').glob('*.epub'))[0]
        pad_epub(book)
        preview_driver.write_conf(world, {'telemetry': 'sample'})
        rust_preview.run(binary, world, (CONFIRM, CONFIRM, RIGHT, POWER), 'power-on')
        picture = world / PICTURE
        assert picture.is_file()
        drop_pages(world)
        mutate_epub_block1(book)
        (world / 'retained.bin').unlink()
        preview_driver.fresh(world)
        _, log = rust_preview.run(binary, world, (), 'power-on')
        if SHOWN in log:
            return 'reopen published the old picture after a same-stat EPUB edit'


def large_picture_reopen_acknowledges_hash(binary):
    """A >128 KiB EPUB whose displayed chapter fits QUICK_VERIFY_BYTES shows
    resume.pic in one refresh; an oversized displayed chapter (>128 KiB) still
    refuses resume.pic and acknowledges with Opening…."""
    with tempfile.TemporaryDirectory(prefix='newt-picture-large-') as scratch:
        world = Path(scratch)
        preview_driver.world(binary, world, preview_driver.parse(['--library-fixture', 'healthy']))
        book = sorted((world / 'card/Newt/Books').glob('*.epub'))[0]
        with zipfile.ZipFile(book, 'a') as archive:
            archive.writestr('padding.txt', b'a' * (256 * 1024), compress_type=zipfile.ZIP_STORED)
        rust_preview.run(binary, world, SLEEP_IN_BOOK, 'power-on')
        assert (world / PICTURE).is_file()
        drop_pages(world)
        (world / 'retained.bin').unlink()
        preview_driver.fresh(world)
        preview_driver.write_conf(world, {'card.trace': '/newt-sd', 'card.trace.panel': '1'})
        _, log = rust_preview.run(binary, world, (), 'power-on')
        trace = (world / 'card-trace.txt').read_text().splitlines()
        if SHOWN not in log or diag_fields(log).get('reader_open') != '1' or trace.count('refresh /newt-sd/ panel') != 1:
            return 'a >128 KiB book with a small displayed chapter did not show its verified resume picture'
    with tempfile.TemporaryDirectory(prefix='newt-picture-huge-chapter-') as scratch:
        world = Path(scratch)
        preview_driver.world(binary, world, preview_driver.parse(['--library-fixture', 'healthy']))
        book = sorted((world / 'card/Newt/Books').glob('*.epub'))[0]
        with zipfile.ZipFile(book, 'r') as src:
            entries = [(info, src.read(info)) for info in src.infolist()]
        pad = b'<!-- ' + b'a' * (160 * 1024) + b' -->'
        with zipfile.ZipFile(book, 'w', zipfile.ZIP_STORED) as dst:
            for info, data in entries:
                if info.filename.endswith('one.xhtml'):
                    data = data.replace(b'</body>', pad + b'</body>')
                dst.writestr(info, data, compress_type=zipfile.ZIP_STORED)
        rust_preview.run(binary, world, SLEEP_IN_BOOK, 'power-on')
        assert (world / PICTURE).is_file()
        drop_pages(world)
        (world / 'retained.bin').unlink()
        preview_driver.fresh(world)
        preview_driver.write_conf(world, {'card.trace': '/newt-sd', 'card.trace.panel': '1'})
        _, log = rust_preview.run(binary, world, (), 'power-on')
        trace = (world / 'card-trace.txt').read_text().splitlines()
        if SHOWN in log or diag_fields(log).get('reader_open') != '1' or trace.count('refresh /newt-sd/ panel') != 2:
            return 'an oversized (>128 KiB) displayed chapter did not acknowledge its deferred verification'


def wake_composes_its_page_once(binary):
    """The boot's open composes the page that its picture is checked against.
    Nothing composes it again unless the open also changed the save notice
    drawn on it."""
    with tempfile.TemporaryDirectory(prefix='newt-composed-') as scratch:
        directory = Path(scratch)
        preview_driver.world(binary, directory, preview_driver.parse(['--library-fixture', 'healthy']))
        preview_driver.write_conf(directory, {'telemetry': 'sample'})
        rust_preview.run(binary, directory, SLEEP_IN_BOOK)
        drop_pages(directory)
        refused = directory / 'refused'
        shutil.copytree(directory, refused)
        preview_driver.write_conf(directory, {'telemetry': 'sample', 'card.trace': '/newt-sd',
                                              'card.trace.panel': '1'})
        frames, log = rust_preview.run(binary, directory, (), 'deep-sleep')
        assert SHOWN in log and MISS not in log, log
        trace = (directory / 'card-trace.txt').read_text().splitlines()
        opened = trace[trace.index('refresh /newt-sd/ panel'):]
        stats_close = 'close /newt-sd/Newt/Stats/newt-stats.nrs'
        after_open = opened[opened.index(stats_close) + 1:]
        loans = after_open[:after_open.index(stats_close)].count('frame /newt-sd/ panel')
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
    """Open a clockwise book once to save resume.pic, leave
    to portrait Home via front 4 (Right), then boot onto Home and run `keys`."""
    with tempfile.TemporaryDirectory(prefix='newt-home-cw-') as scratch:
        directory = Path(scratch)
        options = preview_driver.parse(['--library-fixture', 'healthy', '--reader-orientation', 'landscape-cw'])
        preview_driver.world(binary, directory, options)
        preview_driver.write_conf(directory, {'telemetry': 'sample'})
        rust_preview.run(binary, directory, (CONFIRM, CONFIRM, RIGHT), 'power-on')
        assert (directory / PICTURE).is_file(), 'clockwise exit to Home did not save resume.pic'
        drop_pages(directory)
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
        binary, (BACK,), **{'card.back': '/Books/', 'card.after_refresh': '2', 'card.button': str(BACK)})
    if SHOWN not in log or after_front1 != page2:
        return 'clockwise front 1 after resume picture publish during Home reopen did not advance to page 2'
    cancelled_home, log = reopen_cw_from_home(
        binary, (BACK,), **{'card.back': '/Books/', 'card.after_refresh': '2', 'card.button': str(RIGHT)})
    if SHOWN not in log or cancelled_home != home or eligible(log) is not True:
        return 'clockwise front 4 after resume picture publish did not cancel cleanly to Home'
    if not re.search(r'Reader route: [^\n]*ready=0 [^\n]*cancel=1 active=1', log):
        return 'clockwise front 4 did not cancel the in-flight open'


# The reader trusts any shown picture without comparing it with the real page.
UNCHECKED = ('reader_image_paint.rs',
             '        let covered = check == newt_core::resume_picture::Check::Covered;',
             '        let covered = check != newt_core::resume_picture::Check::None;')
PUBLISH_BACK_SYNC = ('app_runtime/display.rs',
                     '        control.set_clockwise_back(orientation == Orientation::LandscapeCw);',
                     '        let _ = control;')
# (case, its controls: (generated firmware file, exact text, replacement))
CASES = [
    (reader_heap_stages, [
        ('reader_heap.rs', '(sdk::monitor_minimum(), sdk::monitor_stop())',
         '{ let stop = sdk::monitor_stop(); (sdk::monitor_minimum(), stop) }'),
        ('reader_heap.rs', 'dev_usb::wait_for_room(dev_usb::TX_RING_BYTES, 5_000);', ''),
    ]),
    (reopen_with_one_fast_path, [
        ('reader_image_picture_work.rs',
         'if let Some(name) = self.saved_chapter_cached_image(home, present) { return Some(name); }',
         'let _ = present;'),
        ('reader_image_picture_work.rs',
         'match self.show_picture_image(home, ui, logical, events) {',
         'match Ok::<bool, newt_c3_board::Error>(false) {'),
        ('reader_image_picture.rs',
         'if !route.index_present(&mut native, &binding.book) { return false; }',
         'if false { return false; }'),
    ]),
    (back_during_picture_read, [
        ('reader_image_picture.rs', '        if control.cancelled() { return Ok(false); }\n', ''),
    ]),
    (picture_needs_digest_without_pages, [
        ('reader_image_picture.rs',
         '!self.verify_picture_source_image(home, logical, events) || control.cancelled()',
         'control.cancelled()'),
    ]),
    (large_picture_reopen_acknowledges_hash, [
        ('reader_verification.rs',
         'u64::from(pending.bytes - pending.offset) <= newt_phased_reader::QUICK_VERIFY_BYTES',
         'pending.bytes >= pending.offset'),
        ('reader_image_verification.rs',
         'self.verify_picture_chapter_image(home, logical, events).is_ok()',
         'false'),
    ]),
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
]


def main():
    binary = preview_binary()
    check_cases(binary, CASES)
    atlas_changes = (ATLAS_CHANGE, BITMAP_CHANGE)
    for change in atlas_changes:
        changed_atlas = rust_preview.control([], optimize=False, dependencies=[change])
        problem = switch_atlas(binary, changed_atlas)
        assert problem is None, f'switch_atlas ({change[0]}): {problem}'
    total = len(CASES) + len(atlas_changes)
    if not negative_controls(__file__):
        print(f'PASS: {total} wake and cold-start flows run the firmware (controls not in this tier)')
        return
    check_controls(CASES)
    # Remove each font component from the picture binding comparison.
    for case, settings, digest in [
        (font_selection_change, 'ViewSettings { font: other.settings.font, ..self.settings }', 'self.font_digest == other.font_digest'),
        (font_data_change, 'self.settings', 'true'),
    ]:
        missing_field = rust_preview.control([], optimize=False, dependencies=[
            ('core/src/resume_picture.rs',
             '#[derive(Clone, Debug, Default, Eq, PartialEq)]\npub struct Binding',
             f'impl PartialEq for Binding {{\n'
             f'    fn eq(&self, other: &Self) -> bool {{\n'
             f'        self.book == other.book && self.anchor == other.anchor\n'
             f'            && {settings} == other.settings && {digest}\n'
             f'    }}\n'
             f'}}\n#[derive(Clone, Debug, Default, Eq)]\npub struct Binding')])
        assert case(missing_field) == 'first wake did not handle the saved picture as expected'
    zero_base = rust_preview.control([], optimize=False, dependencies=[ZERO_ATLAS_DIGEST])
    zero_changed = rust_preview.control([], optimize=False, dependencies=[ZERO_ATLAS_DIGEST, ATLAS_CHANGE])
    assert switch_atlas(zero_base, zero_changed) == 'wake showed a picture from the other atlas'
    uncapped_chapter = rust_preview.control([], optimize=False, dependencies=[
        ('phased-reader/src/reader_indexed.rs',
         'if bytes > *budget { return Err(Status::Unsupported); }',
         'if false && bytes > *budget { return Err(Status::Unsupported); }'),
    ])
    assert large_picture_reopen_acknowledges_hash(uncapped_chapter) == (
        'an oversized (>128 KiB) displayed chapter did not acknowledge its deferred verification'
    )
    print(f'PASS: {total} wake and cold-start flows run the firmware; each control fails')


if __name__ == '__main__':
    main()
