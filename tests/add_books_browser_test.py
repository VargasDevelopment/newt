#!/usr/bin/env python3
"""Exercise the Add books page over the actual host firmware with Chromium.

Run v22+ Node and a local Chromium binary:
    python3 tests/add_books_browser_test.py --chrome /path/to/chromium
"""
import argparse
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import time
import zipfile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'tools'))
import preview_driver
import rust_preview

FIXTURE = ROOT / 'tests/fixtures/the-small-lantern.epub'
PLACE_FIELDS = r'(current_book|actual_spine|actual_character|reader_open)=(\d+)'


def reading_place(directory):
    receipt = (directory / 'receipt.txt').read_text()
    fields = dict(re.findall(PLACE_FIELDS, receipt))
    assert fields.get('reader_open') == '1'
    return tuple(int(fields[key]) for key in ('current_book', 'actual_spine', 'actual_character'))


def make_files(directory):
    for folder, names in [('one', ('1', 'invalid', 'large')),
                          ('two', ('2', '3', '4', '5', '6', 'drop', 'retry', 'receipt', 'reload', 'after', 'battery'))]:
        target = directory / 'samples' / folder
        target.mkdir(parents=True)
        for name in names:
            file = target / f'sample-{name}.epub'
            if name == 'invalid':
                file.write_bytes(b'Malformed synthetic EPUB')
            else:
                shutil.copyfile(FIXTURE, file)
                if name in ('large', 'retry', 'reload', 'battery'):
                    # Newt accepts these 21 MiB files within its per-member limit.
                    with zipfile.ZipFile(file, 'a') as archive:
                        for index in range(7 if name in ('large', 'reload') else 1):
                            archive.writestr(f'padding-{index}.bin', bytes(3 * 1024 * 1024))


def journey(binary, directory, chrome, mode):
    options = preview_driver.parse(['--screen', 'library', '--library-fixture', 'empty'])
    preview_driver.world(binary, directory, options)
    shutil.copyfile(FIXTURE, directory / 'card/Newt/Books/reading-place.epub')
    rust_preview.boot(binary, directory, [1, 1, 3, 3], 'power-on')
    original = reading_place(directory)
    assert original[1:] != (0, 0)
    preview_driver.write_conf(directory, {'add-books.battery': 15, 'add-books.destination-read-ms': 20000,
                                         'script.final-settle-ms': 300000})
    reason, keys = rust_preview.boot(binary, directory, [0, *options['keys'], 2, 1, 1], 'power-on')
    assert reason == 'restart' and not keys
    (directory / 'script.txt').write_text('')
    (directory / 'boot.txt').write_text('software\n')
    # Seed both empty and nonempty stages. The preview exposes no FAT clusters.
    incoming = directory / 'card/Newt/Incoming'
    incoming.mkdir(parents=True, exist_ok=True)
    (incoming / 'NEWT4OF8.NXS').write_bytes(b'')
    (incoming / 'NEWTXF9S.NXS').write_bytes(b'')
    (incoming / 'NEWTKEEP.NXS').write_bytes(b'uncertain stage')
    (incoming / 'keep-me.txt').write_bytes(b'foreign')
    make_files(directory)
    env = {**os.environ, 'NEWT_PREVIEW_DIR': str(directory), 'NEWT_PREVIEW_ADD_BOOKS': 'http'}
    with subprocess.Popen([binary], cwd=ROOT, env=env) as firmware:
        try:
            port_file = directory / 'add-books-port.txt'
            for _ in range(300):
                if port_file.exists() and port_file.stat().st_size:
                    break
                assert firmware.poll() is None, 'Add books preview exited before opening HTTP'
                time.sleep(.02)
            port = port_file.read_text().strip()
            subprocess.run(['node', ROOT / 'tests/add_books_browser.mjs',
                            chrome, directory, port, mode], cwd=ROOT, check=True, timeout=120)
            (directory / 'add-books-done').touch()
            assert firmware.wait(timeout=10) == 75
        finally:
            if firmware.poll() is None:
                firmware.terminate()
                firmware.wait(timeout=5)
    rust_preview.boot(binary, directory, [], 'software')
    assert 'screen=6' in (directory / 'receipt.txt').read_text().split()
    rust_preview.boot(binary, directory, [0], 'power-on')
    assert reading_place(directory) == original
    print(f'PASS {mode}: Done returned to Books and cold Read reopened the saved place')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--chrome', required=True, type=Path)
    parser.add_argument('--existing-preview', action='store_true')
    args = parser.parse_args()
    os.chdir(ROOT)
    binary = rust_preview.FIRMWARE if args.existing_preview else rust_preview.build()
    for mode in ('desktop', 'mobile'):
        with tempfile.TemporaryDirectory(prefix='add-books-', dir=rust_preview.WORK) as work:
            journey(binary, Path(work).resolve(), args.chrome.resolve(), mode)
