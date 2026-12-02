#!/usr/bin/env python3
"""Drive cold boot, warm wake and font saves through the real firmware."""
from pathlib import Path
import struct
import sys
import tempfile
import zlib

from preview_reader_reflow_test import settings_keys
from preview_reader_wake_support import (
    BACK, CONFIRM, PICTURE, POWER, SHOWN, WAIT_MINUTE, diag_fields,
    preview_driver, rust_preview,
)
from gate_tier import negative_controls  # noqa: E402

PREFS = 'nvs/newt_prefs'
DEFAULT = 0
SERIF = 1
SAVE = ('reader_image_preferences.rs', '        let proposed = self.reader_ui.draft;', '''        let mut proposed = self.reader_ui.draft;
        proposed.font = match self.settings.font {
            newt_core::preferences::ReadingFont::Lexend => newt_core::preferences::ReadingFont::Serif,
            newt_core::preferences::ReadingFont::Serif => newt_core::preferences::ReadingFont::Lexend,
        };''')
SKIP_RESTORE = (
    'home_startup.rs', '        self.restore_reader_preferences();', '',
)
APPLY_EARLY = (
    'reader_image_preferences.rs',
    '        if !self.reader_ui.preferences_writable || !home.preferences.save(&mut home.nvs, proposed) {',
    '''        self.settings = proposed;
        if !self.reader_ui.preferences_writable || !home.preferences.save(&mut home.nvs, proposed) {''',
)


def nwtp(font, *, damaged=False):
    record = struct.pack('<4sIIBBBBB3x', b'NWTP', 5 if font else 2, 7, 1, 1, 5, 0, font)
    return record + struct.pack('<I', zlib.crc32(record) ^ damaged)


def seed(binary, directory):
    options = preview_driver.parse(['--library-fixture', 'healthy', '--reader-orientation', 'landscape-ccw'])
    preview_driver.world(binary, directory, options)
    preview_driver.write_conf(directory, {'telemetry': 'sample'})
    rust_preview.run(binary, directory, (CONFIRM, CONFIRM, WAIT_MINUTE, POWER))
    assert (directory / PICTURE).is_file()
    assert (directory / 'retained.bin').is_file()


def picture(binary, directory, keys=(POWER,)):
    (directory / 'retained.bin').unlink(missing_ok=True)
    (directory / PICTURE).unlink()
    preview_driver.fresh(directory)
    rust_preview.run(binary, directory, keys)
    data = (directory / PICTURE).read_bytes()
    # The bare image still has save-status chrome below the content area.
    content_bytes = (528 - 48) * 792 // 8
    return data[360], data[512:512 + content_bytes]


def cold_restore(binary, restore_binary, directory):
    seed(binary, directory)
    prefs = directory / PREFS
    for slot in prefs.glob('slot?'):
        slot.unlink()
    font, _ = picture(binary, directory)
    assert font == DEFAULT, 'missing preferences did not select Lexend'
    # A missing record can be initialized by first-card orientation handling.
    for slot in prefs.glob('slot?'):
        slot.unlink()
    slot = prefs / 'slot0'
    for record in [nwtp(SERIF, damaged=True), nwtp(2)]:
        slot.write_bytes(record)
        font, _ = picture(binary, directory)
        assert font == DEFAULT, 'corrupt preferences did not select Lexend'
    slot.write_bytes(nwtp(DEFAULT))
    _, lexend = picture(binary, directory)
    slot.write_bytes(nwtp(SERIF))
    font, serif = picture(restore_binary, directory)
    if font != SERIF or serif == lexend:
        return 'cold boot did not restore and draw Serif from NVS'
    print('PASS: cold boot restores and draws Serif from NVS; missing and corrupt records draw Lexend')


def seed_serif(binary, directory):
    seed(binary, directory)
    prefs = directory / PREFS
    for slot in prefs.glob('slot?'):
        slot.unlink()
    (prefs / 'slot0').write_bytes(nwtp(SERIF))
    font, pixels = picture(binary, directory)
    assert font == SERIF
    return pixels


def explicit_lexend(binary, editor, directory):
    serif = seed_serif(binary, directory)
    rtc = (directory / 'retained.bin').read_bytes()
    old_picture = (directory / PICTURE).read_bytes()
    assert struct.unpack_from('<I', rtc, 32)[0] & (1 << 24), 'fixture lacks a stale Serif RTC choice'

    font, lexend = picture(editor, directory, (*settings_keys(), POWER))
    assert font == DEFAULT and lexend != serif, 'verified Save did not apply and draw Lexend'
    old = (directory / PREFS / 'slot0').read_bytes()
    new = (directory / PREFS / 'slot1').read_bytes()
    assert old == nwtp(SERIF)
    assert struct.unpack_from('<II', new, 4) == (2, 8)
    assert new[16] == DEFAULT and zlib.crc32(new[:20]) == struct.unpack_from('<I', new, 20)[0]

    font, pixels = picture(binary, directory)
    assert (font, pixels) == (DEFAULT, lexend), 'explicit Lexend did not survive cold boot'

    (directory / 'retained.bin').unlink()
    (directory / PICTURE).unlink()
    preview_driver.fresh(directory)
    expected, _ = rust_preview.run(binary, directory, ())

    (directory / 'retained.bin').write_bytes(rtc)
    (directory / PICTURE).write_bytes(old_picture)
    preview_driver.fresh(directory)
    frames, log = rust_preview.run(binary, directory, (), boot_kind='deep-sleep')
    assert diag_fields(log).get('restored') == '1', 'the stale RTC fixture did not participate in wake'
    assert SHOWN not in log, 'wake showed the old Serif resume picture'
    assert frames[-1] == expected[-1], 'stale RTC Serif overrode durable Lexend'
    print('PASS: confirmed Lexend saves as a newer record, survives cold boot and wins over stale Serif RTC')


def refused_save(binary, editor, directory):
    serif = seed_serif(binary, directory)
    preview_driver.write_conf(directory, {'store.refuse': 'nvs-set:newt_prefs'})
    font, pixels = picture(editor, directory, (*settings_keys(), BACK, BACK, POWER))
    assert not (directory / PREFS / 'slot1').exists(), 'fixture did not refuse the NVS write'
    if (font, pixels) != (SERIF, serif):
        return 'a refused Save changed the active font or page'
    print('PASS: refused font Save leaves the old Serif page and NVS record')


def in_world(case, *args):
    with tempfile.TemporaryDirectory(prefix='newt-reading-font-') as scratch:
        return case(*args, Path(scratch))


def main():
    binary = rust_preview.FIRMWARE if len(sys.argv) == 2 else rust_preview.build()
    problem = in_world(cold_restore, binary, binary)
    assert problem is None, problem
    # Submit a font draft via the existing Save entry point until the Settings
    # row is designed. This test build changes only the input to the transaction.
    editor = rust_preview.control([SAVE], optimize=False)
    in_world(explicit_lexend, binary, editor)
    problem = in_world(refused_save, binary, editor)
    assert problem is None, problem
    if negative_controls(__file__):
        unrestored = rust_preview.control([SKIP_RESTORE], optimize=False)
        assert in_world(cold_restore, binary, unrestored) == 'cold boot did not restore and draw Serif from NVS'
        early = rust_preview.control([SAVE, APPLY_EARLY], optimize=False)
        assert in_world(refused_save, binary, early) == 'a refused Save changed the active font or page'
        print('PASS: controls catch removal of durable boot restore and applying the font before verification')


if __name__ == '__main__':
    main()
