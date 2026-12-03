#!/usr/bin/env python3
"""Drive cold boot, warm wake and Font saves through the real firmware."""
from pathlib import Path
import struct
import sys
import tempfile

from preview_reader_cache_identity_test import SLOTS, loaded
from preview_reader_reflow_test import settings_keys
from preview_reader_wake_support import (
    BACK, CONFIRM, PICTURE, POWER, RIGHT, SHOWN, WAIT_MINUTE, diag_fields, durable_slot,
    preview_driver, rust_preview, u32,
)
from gate_tier import negative_controls  # noqa: E402

FONTS = 'nvs/newt_font'
LEXEND = 0
SERIF = 1
SKIP_RESTORE = ('reader_preferences.rs', '        self.restore_font(native);', '')
CORRUPT_IS_UNREADABLE = (
    'reader_preferences.rs',
    '            Load::Empty | Load::Corrupt => {}',
    '            Load::Empty => {}\n'
    '            Load::Corrupt => self.font_state = FontState::UnreadableAtBoot,',
)
IGNORE_BOOT_FAILURE = (
    'reader_preferences.rs',
    'Load::Failed | Load::Ambiguous => self.font_state = FontState::UnreadableAtBoot,',
    'Load::Failed | Load::Ambiguous => {},',
)
SAVE_BOOT_FALLBACK = (
    'reader_preferences.rs',
    '        if self.font_state == FontState::UnreadableAtBoot && !font_changed {\n'
    '            self.unavailable = true;\n'
    '            return false;\n'
    '        }\n',
    '',
)
SKIP_FONT_RETRY = (
    'reader_preferences.rs',
    'self.font_state != FontState::Confirmed',
    'self.font_state == FontState::UnreadableAtBoot',
)
QUICK_START_BYPASS = [
    ('reader_preferences.rs',
     'settings.orientation = orientation;\n        let saved = self.save(native, settings);',
     'settings.orientation = orientation;\n        let saved = self.save_view_settings(native, settings);'),
    ('reader_preferences.rs',
     '        let mut proposed = Preferences {',
     '        self.save_view_settings(native, settings)\n'
     '    }\n\n'
     '    fn save_view_settings<N: nvs::Native>(&mut self, native: &mut N, settings: ViewSettings) -> bool {\n'
     '        let mut proposed = Preferences {'),
]
SKIP_LEXEND_WRITE = (
    'reader_preferences.rs',
    '        let mut backend = NvsBlobBackend::new(native);\n'
    '        RecordStore::<_, ReadingFontCodec, 20>::new(&mut backend).save',
    '        if font == ReadingFont::Lexend { return true; }\n'
    '        let mut backend = NvsBlobBackend::new(native);\n'
    '        RecordStore::<_, ReadingFontCodec, 20>::new(&mut backend).save',
)
COMMIT_VIEW_FIRST = (
    'reader_preferences.rs',
    '        if !self.writable || (verify_font && !self.save_font',
    '        if verify_font {\n'
    '            let mut draft = Preferences { settings: ViewSettings { font: ReadingFont::Lexend, ..settings }, ..self.value };\n'
    '            let mut backend = PreferencesBackend::new(native);\n'
    '            let _ = PreferencesStore::new(&mut backend).save(&mut draft);\n'
    '        }\n'
    '        if !self.writable || (verify_font && !self.save_font',
)
APPLY_EARLY = (
    'reader_image_preferences.rs',
    '        let proposed = self.reader_ui.draft;',
    '        let proposed = self.reader_ui.draft;\n        self.settings.font = proposed.font;',
)
WRITE_RTC_FONT = (
    'reader_image_checkpoint.rs',
    '        SleepResumeIntent::reading(&progress, record.reader_settings,\n'
    '            record.recovery_kind() == Some(Recovery::PendingAnchor))',
    '        let mut intent = SleepResumeIntent::reading(&progress, record.reader_settings, false);\n'
    '        intent.settings = record.reader_settings;\n'
    '        intent',
)


def fnv32(data):
    checksum = 2166136261
    for byte in data:
        checksum = ((checksum ^ byte) * 16777619) & 0xffffffff
    return checksum


def nwtf(font, sequence=7, *, damaged=False, magic=b'NWTF', version=1):
    record = struct.pack('<4sIII', magic, version, sequence, font)
    return record + struct.pack('<I', fnv32(record) ^ damaged)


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


def explicit_lexend(binary, editor, directory):
    serif = seed_serif(binary, directory)
    rtc = (directory / 'retained.bin').read_bytes()
    old_picture = (directory / PICTURE).read_bytes()
    assert struct.unpack_from('<I', rtc, 32)[0] & (1 << 24), 'fixture lacks a stale Serif RTC choice'

    font, lexend = picture(editor, directory, (*settings_keys(font_presses=1), POWER))
    assert font == LEXEND and lexend != serif, 'verified Save did not apply and draw Lexend'
    assert (directory / FONTS / 'slot0').read_bytes() == nwtf(SERIF)
    slot = directory / FONTS / 'slot1'
    if not slot.exists() or slot.read_bytes() != nwtf(LEXEND, sequence=8):
        return 'Lexend Save did not write a newer explicit record'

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


def legacy_resume(binary, writer, directory, lexend_only=None):
    options = preview_driver.parse(['--library-fixture', 'healthy', '--reader-orientation', 'portrait',
                                    '--telemetry', 'sample'])
    preview_driver.world(binary, directory, options)
    slot_path = first_font_slot(directory)
    slot_path.write_bytes(nwtf(SERIF))
    rust_preview.run(writer, directory, (CONFIRM, CONFIRM, RIGHT, WAIT_MINUTE, POWER))
    picture_path = directory / PICTURE
    saved_picture = picture_path.read_bytes()
    assert saved_picture[360] == SERIF
    character = u32((directory / 'retained.bin').read_bytes(), 24)
    assert character > 0, 'fixture did not leave the first page'

    data, slot = durable_slot(directory / 'card/Newt/State/newt-resume.nrs', b'NWBR')
    intent = data[slot + 20:slot + 52]
    packed = u32(intent, 24)
    # The Lexend-only v1 decoder rejects any bit outside these masks.
    if (u32(intent, 4) != 1 or u32(intent, 28) != fnv32(intent[:28])
            or packed & ~0xff_ff1f or not packed & 4):
        return 'older NWBR decoder rejected the Serif sleep intent'
    assert packed & 8, 'older firmware must interpret the Serif page start as a text anchor'

    (directory / 'retained.bin').unlink()
    # Model firmware that only has Lexend. The Serif picture and page cache
    # are still present and must not supply the open under a different font.
    pages = directory / 'card/Newt/Cache/Pages'
    serif_pages = set(pages.glob('*.fibp'))
    assert serif_pages, 'fixture did not build the Serif page cache'
    slot_path.unlink()
    preview_driver.fresh(directory)
    _, log = rust_preview.run(lexend_only or binary, directory, ())
    got = diag_fields(log)
    assert got.get('reader_open') == got.get('restored') == '1', got
    assert got.get('character') == got.get('actual_character') == str(character), got
    assert SHOWN not in log, 'Lexend open flashed the Serif picture'
    assert set(pages.glob('*.fibp')) - serif_pages, 'Lexend open reused the Serif page cache'
    slot_path.write_bytes(nwtf(SERIF))
    # Force the normal cold open and verify that it draws the same Serif page
    # with no globals, retained state or cached picture to provide the font.
    font, pixels = picture(binary, directory)
    assert font == SERIF and pixels == saved_picture[512:512 + len(pixels)]
    assert u32((directory / 'retained.bin').read_bytes(), 24) == character
    print('PASS: Serif sleep writes a legacy NWBR anchor and cold boot redraws the saved Serif page')


def refused_save(binary, editor, directory):
    serif = seed_serif(binary, directory)
    preview_driver.write_conf(directory, {'store.refuse': 'nvs-set:newt_font$'})
    font, pixels = picture(editor, directory, (*settings_keys(size_presses=1, font_presses=1), BACK, BACK, POWER))
    assert not (directory / FONTS / 'slot1').exists(), 'fixture did not refuse the NVS write'
    if (font, pixels) != (SERIF, serif):
        return 'a refused Save changed the active font or page'
    _, _, _, size = saved_view(directory)
    if size != 0:
        return 'a refused font Save committed the draft text size'
    print('PASS: refused font Save leaves the old Serif page and both durable choices')


def saved_view(directory):
    prefs = directory / 'nvs/newt_prefs'
    return loaded([p.read_bytes() if p.exists() else None for p in (prefs / slot for slot in SLOTS)])


def record_slots(directory, namespace):
    slots = directory / 'nvs' / namespace
    return {slot: (slots / slot).read_bytes() for slot in SLOTS if (slots / slot).is_file()}


def recover_damaged_font(binary, editor, directory):
    seed(binary, directory)
    slot = first_font_slot(directory)
    slot.write_bytes(nwtf(2))
    keys = (*settings_keys(font_presses=1), BACK, BACK, POWER)
    font, _ = picture(editor, directory, keys)
    if font != SERIF or slot.read_bytes() != nwtf(SERIF, sequence=1):
        return 'Save did not replace a known damaged font record'
    assert picture(binary, directory)[0] == SERIF
    print('PASS: Save replaces a known damaged font record and survives cold boot')


def size_after_font_failure(binary, editor, failure, directory):
    if failure == 'font commit':
        seed_serif(binary, directory)
        live_font = SERIF
        first_edit = settings_keys(font_presses=1)
        fault = {'store.drop': 'nvs-commit:newt_font$', 'store.drop.once': '1'}
    else:
        seed(binary, directory)
        live_font = LEXEND
        first_edit = settings_keys(font_presses=1, size_presses=1)
        fault = {'store.refuse': 'nvs-set:newt_prefs$', 'store.refuse.once': '1'}
    preview_driver.write_conf(directory, fault)
    keys = (*first_edit, BACK, BACK,
            *settings_keys(size_presses=1), BACK, BACK, POWER)
    font, _ = picture(editor, directory, keys)
    assert (font, (directory / PICTURE).read_bytes()[83], saved_view(directory)[3]) == (live_font, 34, 34)
    # Both faults allow the first font bytes to land. The second Save must
    # supersede them with the font it actually applied.
    landed = directory / FONTS / ('slot1' if live_font == SERIF else 'slot0')
    assert landed.read_bytes() == nwtf(1 - live_font, sequence=8 if live_font == SERIF else 1)
    preview_driver.write_conf(directory, {'store.drop': '', 'store.refuse': ''})
    font, _ = picture(binary, directory)
    if (font, (directory / PICTURE).read_bytes()[83]) != (live_font, 34):
        return 'cold boot disagreed with the verified size-only Save'
    print(f'PASS: size-only Save reaffirms the live font after an unconfirmed {failure}')


def quick_start_after_font_failure(binary, editor, directory):
    seed(binary, directory, orientation='portrait')
    preview_driver.write_conf(directory, {'store.drop': 'nvs-commit:newt_font$', 'store.drop.once': '1'})
    # Back out of Reading settings and the reader, open Settings > Quick
    # start, then select Portrait and return to the book.
    to_quick_start = (BACK, RIGHT, RIGHT, CONFIRM, *[RIGHT] * 9, CONFIRM)
    keys = (*settings_keys(font_presses=1), BACK, BACK, *to_quick_start,
            CONFIRM, CONFIRM, *[BACK] * 5, POWER)
    font, _ = picture(editor, directory, keys)
    assert font == LEXEND and saved_view(directory)[0] == 0
    assert (directory / FONTS / 'slot0').read_bytes() == nwtf(SERIF, sequence=1)
    preview_driver.write_conf(directory, {'store.drop': ''})
    if picture(binary, directory)[0] != LEXEND:
        return 'cold boot disagreed with the font kept by Quick Start'
    assert (directory / FONTS / 'slot1').read_bytes() == nwtf(LEXEND, sequence=2)
    print('PASS: Quick Start verifies the live font and cold boot restores it')


def failed_font_retry(binary, editor, directory):
    seed_serif(binary, directory)
    preview_driver.write_conf(directory, {'store.drop': 'nvs-commit:newt_font$'})
    keys = (*settings_keys(font_presses=1), BACK, BACK,
            *settings_keys(size_presses=1), BACK, BACK, POWER)
    font, _ = picture(editor, directory, keys)
    session = font, (directory / PICTURE).read_bytes()[83]
    preview_driver.write_conf(directory, {'store.drop': ''})
    font, _ = picture(binary, directory)
    size = (directory / PICTURE).read_bytes()[83]
    if (session, saved_view(directory)[3], size) != ((SERIF, 0), 0, 0):
        return 'size draft survived an unconfirmed font retry'
    assert font == SERIF
    print('PASS: an unconfirmed font retry leaves the size draft unapplied, including after cold boot')


def unknown_font(binary, editor, record, directory):
    seed(binary, directory)
    slot = first_font_slot(directory)
    slot.write_bytes(record)
    font, _ = picture(editor, directory, (*settings_keys(size_presses=1), BACK, BACK, POWER))
    if (font, (directory / PICTURE).read_bytes()[83], saved_view(directory)[3]) != (LEXEND, 34, 34):
        return 'an unrecognised font record blocked a size-only Save'
    assert slot.read_bytes() == record
    font, _ = picture(editor, directory)
    assert (font, (directory / PICTURE).read_bytes()[83]) == (LEXEND, 34)
    assert slot.read_bytes() == record
    font, _ = picture(editor, directory, (*settings_keys(font_presses=1), POWER))
    assert font == SERIF and slot.read_bytes() == nwtf(SERIF, sequence=1)
    assert picture(binary, directory)[0] == SERIF
    print('PASS: an unrecognised font record preserves unrelated saves and permits a font change')


def unreadable_font(binary, editor, directory):
    seed_serif(binary, directory)
    keys = (*settings_keys(size_presses=1), BACK, BACK, POWER)
    prefs = record_slots(directory, 'newt_prefs')
    for once in ('0', '1'):
        preview_driver.write_conf(directory, {'store.refuse': 'nvs-get:newt_font$', 'store.refuse.once': once})
        font, _ = picture(editor, directory, keys)
        if font != LEXEND or record_slots(directory, 'newt_prefs') != prefs:
            return 'Save accepted boot fallback Lexend without a verified font record'
        assert record_slots(directory, 'newt_font') == {'slot0': nwtf(SERIF)}
        preview_driver.write_conf(directory, {'store.refuse': ''})
        assert picture(binary, directory)[0] == SERIF
    print('PASS: a size-only Save defers after a persistent or boot-only font read fault')


def quick_start_with_unreadable_font(binary, editor, directory):
    seed(binary, directory, orientation='portrait')
    first_font_slot(directory).write_bytes(nwtf(SERIF))
    prefs = record_slots(directory, 'newt_prefs')
    preview_driver.write_conf(directory, {'store.refuse': 'nvs-get:newt_font$', 'store.refuse.once': '1'})
    (directory / 'retained.bin').unlink()
    preview_driver.fresh(directory)
    # Open Quick Start and attempt to save a different orientation.
    to_quick_start = (BACK, RIGHT, RIGHT, CONFIRM, *[RIGHT] * 9, CONFIRM)
    rust_preview.run(editor, directory, (*to_quick_start, CONFIRM, preview_driver.DOWN, CONFIRM))
    if record_slots(directory, 'newt_font') != {'slot0': nwtf(SERIF)}:
        return 'Quick Start replaced unreadable Serif with Lexend'
    assert record_slots(directory, 'newt_prefs') == prefs
    print('PASS: Quick Start defers an orientation Save when the boot font is unreadable')


def first_run_orientation(binary, editor, case, directory):
    seed(binary, directory)
    for slot in SLOTS:
        (directory / 'nvs/newt_prefs' / slot).unlink(missing_ok=True)
    assert not record_slots(directory, 'newt_prefs')
    expected_records = {}
    expected_font = LEXEND
    keys = (POWER,)
    if case == 'corrupt':
        expected_records = {'slot0': nwtf(2)}
        first_font_slot(directory).write_bytes(expected_records['slot0'])
    elif case == 'unreadable':
        expected_font = SERIF
        expected_records = {'slot0': nwtf(SERIF)}
        first_font_slot(directory).write_bytes(expected_records['slot0'])
        preview_driver.write_conf(directory, {'store.refuse': 'nvs-get:newt_font$', 'store.refuse.once': '1'})
    elif case == 'failed font save':
        # Leave NWTP missing on first-run orientation, then lose the
        # acknowledgement of an explicit Serif Save after the bytes land.
        expected_font = SERIF
        expected_records = {'slot0': nwtf(SERIF, sequence=1)}
        preview_driver.write_conf(directory, {
            'store.refuse': 'nvs-set:newt_prefs$', 'store.drop': 'nvs-commit:newt_font$',
        })
        keys = (*settings_keys(font_presses=1), BACK, BACK, POWER)
    font, pixels = picture(editor, directory, keys)
    first_records = record_slots(directory, 'newt_font')
    first_view_saved = bool(record_slots(directory, 'newt_prefs'))
    preview_driver.write_conf(directory, {'store.refuse': '', 'store.drop': ''})
    cold_font, cold_pixels = picture(binary, directory)
    if case == 'unreadable' and cold_font != SERIF:
        return 'first-run orientation replaced unreadable Serif with Lexend'
    assert (font, cold_font) == (LEXEND, expected_font), case
    assert (pixels != cold_pixels) == (expected_font == SERIF), case
    assert first_view_saved == (case in ('missing', 'corrupt')), case
    assert record_slots(directory, 'newt_prefs'), case
    assert first_records == record_slots(directory, 'newt_font') == expected_records, case
    print(f'PASS: first-run orientation preserves the font and record through cold boot ({case})')


def size_with_corrupt_font(binary, editor, directory):
    seed(binary, directory)
    slot = first_font_slot(directory)
    slot.write_bytes(nwtf(SERIF, damaged=True))
    records = record_slots(directory, 'newt_font')
    font, _ = picture(editor, directory, (*settings_keys(size_presses=1), BACK, BACK, POWER))
    if (font, (directory / PICTURE).read_bytes()[83], saved_view(directory)[3]) != (LEXEND, 34, 34):
        return 'corrupt font records blocked a size-only Save'
    font, _ = picture(binary, directory)
    assert (font, (directory / PICTURE).read_bytes()[83]) == (LEXEND, 34)
    assert record_slots(directory, 'newt_font') == records
    print('PASS: size Save survives cold boot with a corrupt font record')


def in_world(case, *args):
    with tempfile.TemporaryDirectory(prefix='newt-reading-font-') as scratch:
        return case(*args, Path(scratch))


def main():
    binary = rust_preview.FIRMWARE if len(sys.argv) == 2 else rust_preview.build()
    problem = in_world(cold_restore, binary, binary)
    assert problem is None, problem
    problem = in_world(explicit_lexend, binary, binary)
    assert problem is None, problem
    in_world(legacy_preferences, binary)
    problem = in_world(legacy_resume, binary, binary)
    assert problem is None, problem
    problem = in_world(refused_save, binary, binary)
    assert problem is None, problem
    for case in (recover_damaged_font, unreadable_font):
        problem = in_world(case, binary, binary)
        assert problem is None, problem
    problem = in_world(quick_start_with_unreadable_font, binary, binary)
    assert problem is None, problem
    for case in ('missing', 'corrupt', 'unreadable', 'failed font save'):
        problem = in_world(first_run_orientation, binary, binary, case)
        assert problem is None, problem
    problem = in_world(size_with_corrupt_font, binary, binary)
    assert problem is None, problem
    failures = ('font commit', 'NWTP write')
    for failure in failures:
        problem = in_world(size_after_font_failure, binary, binary, failure)
        assert problem is None, problem
    for case in (quick_start_after_font_failure, failed_font_retry):
        problem = in_world(case, binary, binary)
        assert problem is None, problem
    unknown_records = (nwtf(SERIF, version=2), nwtf(SERIF, magic=b'XWTF'),
                       nwtf(SERIF, version=2) + b'longer')
    for record in unknown_records:
        problem = in_world(unknown_font, binary, binary, record)
        assert problem is None, problem
    if negative_controls(__file__):
        unrestored = rust_preview.control([SKIP_RESTORE], optimize=False)
        assert in_world(cold_restore, binary, unrestored) == 'cold boot did not restore and draw Serif from newt_font'
        early = rust_preview.control([APPLY_EARLY], optimize=False)
        assert in_world(refused_save, binary, early) == 'a refused Save changed the active font or page'
        # The NWBR codec also refuses the font bit, so lift that guard too.
        incompatible = rust_preview.control([WRITE_RTC_FONT], optimize=False, dependencies=[(
            'core/src/sleep_intent.rs', '!((PACKED_SETTINGS & !PACKED_FONT) | 0xc)', '!(PACKED_SETTINGS | 0xc)')])
        assert in_world(legacy_resume, binary, incompatible) == 'older NWBR decoder rejected the Serif sleep intent'
        print('PASS: controls catch missing restore, premature font application and an incompatible NWBR intent')
        no_repair = rust_preview.control([], optimize=False, dependencies=[(
            'core/src/durable.rs',
            '1, REPLACE_DAMAGED, IGNORE_UNKNOWN);',
            '1, IGNORE_UNKNOWN);',
        )])
        assert in_world(recover_damaged_font, binary, no_repair) == 'Save did not replace a known damaged font record'
        no_ignore_unknown = rust_preview.control([], optimize=False, dependencies=[(
            'core/src/durable.rs', '1, REPLACE_DAMAGED, IGNORE_UNKNOWN);', '1, REPLACE_DAMAGED);',
        )])
        for record in unknown_records:
            assert in_world(unknown_font, binary, no_ignore_unknown, record) == 'an unrecognised font record blocked a size-only Save'
        skip_retry = rust_preview.control([SKIP_FONT_RETRY], optimize=False)
        for failure in failures:
            assert in_world(size_after_font_failure, binary, skip_retry, failure) == 'cold boot disagreed with the verified size-only Save'
        assert in_world(failed_font_retry, binary, skip_retry) == 'size draft survived an unconfirmed font retry'
        quick_start_bypass = rust_preview.control(QUICK_START_BYPASS, optimize=False)
        assert in_world(quick_start_after_font_failure, binary, quick_start_bypass) == 'cold boot disagreed with the font kept by Quick Start'
        boot_fallback = rust_preview.control([SAVE_BOOT_FALLBACK], optimize=False)
        assert in_world(first_run_orientation, binary, boot_fallback, 'unreadable') == 'first-run orientation replaced unreadable Serif with Lexend'
        assert in_world(quick_start_with_unreadable_font, binary, boot_fallback) == 'Quick Start replaced unreadable Serif with Lexend'
        assert in_world(unreadable_font, binary, boot_fallback) == 'Save accepted boot fallback Lexend without a verified font record'
        corrupt_is_unreadable = rust_preview.control([CORRUPT_IS_UNREADABLE], optimize=False)
        assert in_world(size_with_corrupt_font, binary, corrupt_is_unreadable) == 'corrupt font records blocked a size-only Save'
        for case, edit, witness in (
            (explicit_lexend, SKIP_LEXEND_WRITE, 'Lexend Save did not write a newer explicit record'),
            (unreadable_font, IGNORE_BOOT_FAILURE, 'Save accepted boot fallback Lexend without a verified font record'),
            (refused_save, COMMIT_VIEW_FIRST, 'a refused font Save committed the draft text size'),
        ):
            problem = in_world(case, binary, rust_preview.control([edit], optimize=False))
            assert problem == witness, (case.__name__, problem, witness)
        print('PASS: controls catch stale fonts after Save, blocked future-format saves, and incorrect save gates')


if __name__ == '__main__':
    main()
