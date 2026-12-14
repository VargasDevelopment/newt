#!/usr/bin/env python3
"""Cold Home and Read from the SD records written by v0.14.1."""
from pathlib import Path
import shutil
import struct
import tempfile
from zipfile import ZipFile
import zlib

from preview_reader_home_projection_test import CACHE, cold
from preview_reader_wake_support import (
    BACK, CONFIRM, POWER, RIGHT, ROOT, WAIT_MINUTE, diag_fields, preview_binary,
    preview_driver, rust_preview,
)
from preview_perf_p2a_test import make_nlc_art
from gate_tier import negative_controls

META = Path('card/Newt/Cache/Meta')
CARD = ROOT / 'tests/fixtures/v0.14.1-home.zip'


def seed(binary, world):
    preview_driver.world(binary, world, preview_driver.parse(['--library-fixture', 'empty']))
    book = world / 'card/Newt/Books/Test.epub'
    book.parent.mkdir(exist_ok=True)
    shutil.copyfile(preview_driver.SAMPLE, book)
    cover = world / 'card/Newt/Covers/Test.epub.nlc'
    cover.parent.mkdir(exist_ok=True)
    cover.write_bytes(make_nlc_art(book, 0x31))


def reference(binary, world):
    # Reach the same page by turning forward on a fresh card.
    seed(binary, world)
    cold(binary, world, (CONFIRM, CONFIRM, RIGHT, RIGHT, RIGHT, BACK, POWER))
    slot = (world / CACHE).read_bytes()
    assert slot[88:344].rstrip(b'\0') == b'The Small Lantern'
    assert slot[344:440].rstrip(b'\0') == b'Morning at the Pond'
    assert slot[85] == 37
    home, _, trace = cold(binary, world)
    assert not any('/Meta/' in row for row in trace)
    (world / CACHE).unlink()
    slow, _, trace = cold(binary, world)
    assert slow == home and not any('.nt' in row for row in trace if '/Meta/' in row)
    page, _, _ = cold(binary, world, (BACK, WAIT_MINUTE, WAIT_MINUTE))
    return home, page


def upgrade(binary, world, home, page):
    assert not (world / CACHE).exists()
    files = {p: p.read_bytes() for p in (world / META).iterdir()}
    assert {p.suffix for p in files} == {'.ntpe', '.ntsm', '.ntci'}
    frame, log, _ = cold(binary, world)
    assert frame == home, 'first Home differs from the saved book'
    assert 'HOME_COVER eligible=1 attempted=1 step=7 ready=1 painted=1' in log
    cold(binary, world, (POWER,))
    assert (world / CACHE).exists()
    again, _, trace = cold(binary, world)
    assert again == home and not any('/Meta/' in row for row in trace)
    frame, log, _ = cold(binary, world, (BACK, WAIT_MINUTE, WAIT_MINUTE))
    diag = diag_fields(log)
    assert (diag['reader_open'], diag['actual_spine'], diag['actual_character']) == ('1', '0', '1686')
    assert frame == page
    assert (world / 'card/Newt/Cache/SHORT83.OK').exists()
    assert all(p.read_bytes() == data for p, data in files.items()), 'rollback lost Meta'


def mixed(binary, source, current, home):
    # After a rollback the old firmware can save a new spine while leaving
    # short records for the previous one in place.
    world = shutil.copytree(source, source.with_name('mixed'))
    for path in (current / META).iterdir():
        shutil.copyfile(path, world / META / path.name)
    frame, _, trace = cold(binary, world)
    assert frame == home and not any('.nt' in row for row in trace if '/Meta/' in row)
    for path in (world / META).iterdir():
        if path.suffix in ('.NCI', '.NPE'):
            data = bytearray(path.read_bytes())
            struct.pack_into('<I', data, 12, 1)
            struct.pack_into('<I', data, len(data) - 12, zlib.crc32(data[:-12]))
            path.write_bytes(data)
    frame, _, trace = cold(binary, world)
    assert frame == home, 'stale short record hid the saved spine'
    assert not any('.ntsm' in row for row in trace)


def rejected(binary, source, suffix):
    missing = shutil.copytree(source, source.with_name('missing-' + suffix))
    for path in (missing / META).glob('*' + suffix):
        path.unlink()
    expected, _, _ = cold(binary, missing)
    faults = ['crc', 'digest', 'version']
    if suffix != '.ntsm':
        faults.append('spine')
    for fault in faults:
        world = shutil.copytree(source, source.with_name(fault + suffix))
        for path in (world / META).glob('*' + suffix):
            data = bytearray(path.read_bytes())
            if fault == 'crc':
                data[-12] ^= 1
            else:
                offset = 16 if suffix == '.ntsm' else 24
                data[{'version': 7, 'spine': 12, 'digest': offset}[fault]] ^= 1
                struct.pack_into('<I', data, len(data) - 12, zlib.crc32(data[:-12]))
            path.write_bytes(data)
        frame, _, _ = cold(binary, world)
        assert frame == expected, (suffix, fault)


def main():
    binary = preview_binary()
    with tempfile.TemporaryDirectory(prefix='newt-home-upgrade-') as scratch:
        root = Path(scratch)
        home, page = reference(binary, root / 'current')
        source = root / 'previous'
        seed(binary, source)
        with ZipFile(CARD) as saved:
            saved.extractall(source / 'card')
        upgrade(binary, shutil.copytree(source, root / 'upgrade'), home, page)
        mixed(binary, source, root / 'current', home)
        backup = shutil.copytree(source, root / 'backup')
        for path in (backup / META).iterdir():
            path.rename(path.with_name(path.name + '.bak'))
        assert cold(binary, backup)[0] == home
        for suffix in ('.ntpe', '.ntsm', '.ntci'):
            rejected(binary, source, suffix)
        print('PASS v0.14.1 cold Home, cover, exact Read page, rollback records and invalid Meta')
        if negative_controls(__file__):
            broken = rust_preview.control([(
                'reader_image_boot.rs', 'IdentityLoad::Missing => lookup.with_legacy(read),', '',
            )], optimize=False)
            try:
                upgrade(broken, source, home, page)
            except AssertionError as error:
                assert str(error) == 'first Home differs from the saved book', error
            else:
                raise AssertionError('lost legacy lookup went undetected')
            print('PASS removing legacy lookup breaks the first Home')


if __name__ == '__main__':
    main()
