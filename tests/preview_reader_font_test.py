#!/usr/bin/env python3
"""Drive cold boot, warm wake and Font saves through the real firmware."""
from pathlib import Path
import struct
import sys
import tempfile

from preview_reader_cache_identity_test import SLOTS, loaded
from preview_reader_reflow_test import settings_keys
from preview_reader_wake_support import (
    BACK, CONFIRM, PICTURE, POWER, SHOWN, WAIT_MINUTE, diag_fields,
    preview_driver, rust_preview,
)
from gate_tier import negative_controls  # noqa: E402

FONTS = 'nvs/newt_font'
LEXEND = 0
SERIF = 1
SKIP_RESTORE = ('reader_preferences.rs', '        self.restore_font(native);', '')
APPLY_EARLY = (
    'reader_image_preferences.rs',
    '        let proposed = self.reader_ui.draft;',
    '        let proposed = self.reader_ui.draft;\n        self.settings.font = proposed.font;',
)


def nwtf(font, sequence=7, *, damaged=False):
    record = struct.pack('<4sIII', b'NWTF', 1, sequence, font)
    checksum = 2166136261
    for byte in record:
        checksum = ((checksum ^ byte) * 16777619) & 0xffffffff
    return record + struct.pack('<I', checksum ^ damaged)


def seed(binary, directory, orientation='landscape-ccw'):
    options = preview_driver.parse(['--library-fixture', 'healthy', '--reader-orientation', orientation])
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
    # Save-status chrome below the content area can differ after a failure.
    content_bytes = (528 - 48) * 792 // 8
    return data[360], data[512:512 + content_bytes]


def first_font_slot(directory):
    slots = directory / FONTS
    slots.mkdir(exist_ok=True)
    return slots / 'slot0'


def cold_restore(binary, restore_binary, directory):
    seed(binary, directory)
    font, lexend = picture(binary, directory)
    assert font == LEXEND, 'missing font record did not select Lexend'
    slot = first_font_slot(directory)
    for record in [nwtf(SERIF, damaged=True), nwtf(2)]:
        slot.write_bytes(record)
        font, pixels = picture(binary, directory)
        assert (font, pixels) == (LEXEND, lexend), 'corrupt font record did not select Lexend'
    slot.write_bytes(nwtf(SERIF))
    font, serif = picture(restore_binary, directory)
    if font != SERIF or serif == lexend:
        return 'cold boot did not restore and draw Serif from newt_font'
    print('PASS: cold boot restores Serif from newt_font; missing and corrupt font records draw Lexend')


def seed_serif(binary, directory):
    seed(binary, directory)
    first_font_slot(directory).write_bytes(nwtf(SERIF))
    font, pixels = picture(binary, directory)
    assert font == SERIF
    return pixels


def explicit_lexend(binary, directory):
    serif = seed_serif(binary, directory)
    rtc = (directory / 'retained.bin').read_bytes()
    old_picture = (directory / PICTURE).read_bytes()
    assert struct.unpack_from('<I', rtc, 32)[0] & (1 << 24), 'fixture lacks a stale Serif RTC choice'

    font, lexend = picture(binary, directory, (*settings_keys(font_presses=1), POWER))
    assert font == LEXEND and lexend != serif, 'verified Save did not apply and draw Lexend'
    assert (directory / FONTS / 'slot0').read_bytes() == nwtf(SERIF)
    assert (directory / FONTS / 'slot1').read_bytes() == nwtf(LEXEND, sequence=8)

    font, pixels = picture(binary, directory)
    assert (font, pixels) == (LEXEND, lexend), 'explicit Lexend did not survive cold boot'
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


def legacy_preferences(binary, directory):
    seed(binary, directory, orientation='portrait')
    (directory / 'retained.bin').unlink()
    preview_driver.fresh(directory)
    keys = settings_keys(size_presses=1, font_presses=1, slim_presses=1, refresh_presses=1)
    rust_preview.run(binary, directory, (*keys, POWER))
    assert (directory / PICTURE).read_bytes()[360] == SERIF
    assert (directory / FONTS / 'slot0').read_bytes() == nwtf(SERIF, sequence=1)
    # The v4 decoder refuses either slot if it has a newer schema. This is a
    # mixed Save with an actual v4 write, so all four legacy fields must survive.
    prefs = directory / "nvs/newt_prefs"
    assert loaded([p.read_bytes() if p.exists() else None for p in (prefs / slot for slot in SLOTS)]) == (0, 0, 10, 34)
    print('PASS: older NWTP decoder reads all four preferences after saving them with Serif')


def refused_save(binary, editor, directory):
    serif = seed_serif(binary, directory)
    preview_driver.write_conf(directory, {'store.refuse': 'nvs-set:newt_font'})
    font, pixels = picture(editor, directory, (*settings_keys(font_presses=1), BACK, BACK, POWER))
    assert not (directory / FONTS / 'slot1').exists(), 'fixture did not refuse the NVS write'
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
    in_world(explicit_lexend, binary)
    in_world(legacy_preferences, binary)
    problem = in_world(refused_save, binary, binary)
    assert problem is None, problem
    if negative_controls(__file__):
        unrestored = rust_preview.control([SKIP_RESTORE], optimize=False)
        assert in_world(cold_restore, binary, unrestored) == 'cold boot did not restore and draw Serif from newt_font'
        early = rust_preview.control([APPLY_EARLY], optimize=False)
        assert in_world(refused_save, binary, early) == 'a refused Save changed the active font or page'
        print('PASS: controls catch removal of durable font restore and applying the font before verification')


if __name__ == '__main__':
    main()
