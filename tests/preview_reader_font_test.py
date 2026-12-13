#!/usr/bin/env python3
"""Drive cold boot, warm wake and Font saves through the real firmware."""
from hashlib import sha256
from pathlib import Path
from shutil import copytree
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
# Portrait Reading settings hint, “Some changes saved. Try again.”
PARTIAL_HINT = '790ae56e58a94166db1104772e0384cee9c6a18f21544a9393387db9bc90bab7'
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
    '        if !self.writable || (self.font_state == FontState::UnreadableAtBoot && !font_changed) {',
    '        if !self.writable {',
)
SAVE_VIEW_WITH_UNREADABLE_FONT = (
    'reader_preferences.rs',
    '        let view = if self.font_state == FontState::UnreadableAtBoot {',
    '        let view = if false {',
)
SKIP_FONT_RETRY = (
    'reader_preferences.rs',
    'self.font_state != FontState::Confirmed',
    'self.font_state == FontState::UnreadableAtBoot',
)
QUICK_START_WRITES_FONT = (
    'reader_preferences.rs',
    'self.save_choice(native, settings, true, false) == SaveResult::Saved',
    '{ self.save_font(native, settings.font); self.save_choice(native, settings, true, false) == SaveResult::Saved }',
)
SKIP_LEXEND_WRITE = (
    'reader_preferences.rs',
    'if RecordStore::<_, ReadingFontCodec, 20>::new(&mut backend).save(font as u32) == Commit::Saved {',
    'if font == ReadingFont::Lexend || RecordStore::<_, ReadingFontCodec, 20>::new(&mut backend).save(font as u32) == Commit::Saved {',
)
APPLY_EARLY = (
    'reader_preferences.rs',
    '        proposed.settings.font = self.settings.font;',
    '        proposed.settings.font = settings.font;',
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
    # Compare the page through its ink box (last-line descenders included); the
    # save-status chrome below it can differ after a failure.
    width, height = (528, 792) if data[80] == 0 else (792, 528)
    content_bytes = (height - 45) * width // 8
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


def mixed_save(binary, editor, restore_binary, namespace, fault, root):
    directory = root / 'retry'
    directory.mkdir()
    seed(binary, directory, orientation='portrait')
    draft = settings_keys(size_presses=1, font_presses=1)
    view_failed = namespace == 'newt_prefs'
    applied = (SERIF, 0) if view_failed else (LEXEND, 34)
    cold = (SERIF, 34) if fault == 'drop' else applied
    operation = 'nvs-commit' if fault == 'drop' else 'nvs-set'
    fault_key = 'store.' + fault
    preview_driver.write_conf(directory, {fault_key: f'{operation}:{namespace}$', fault_key + '.once': '1'})
    report = copytree(directory, root / 'report')
    live = copytree(directory, root / 'live')

    # A partial Save keeps Settings open on Save and shows its result in the hint.
    preview_driver.fresh(report)
    _, log = rust_preview.run(editor, report, draft)
    _, _, pixels = (report / 'frame.pbm').read_bytes().split(b'\n', 2)
    hint = b''.join(pixels[y * 66 + 6:y * 66 + 60] for y in range(590, 616))
    if sha256(hint).hexdigest() != PARTIAL_HINT:
        return 'Reading settings did not report the partial Save'
    assert log.count('Reader admission:') == 2, 'expected the initial open and one reflow'

    # Repeat the same first attempt and dismiss Settings to inspect the live page.
    live_font, live_pixels = picture(editor, live, (*draft, BACK, BACK, POWER))
    if (live_font, (live / PICTURE).read_bytes()[83]) != applied:
        return 'the live page did not use just the confirmed settings'
    first = record_slots(live, namespace)
    confirmed = 'newt_font' if view_failed else 'newt_prefs'
    confirmed_records = record_slots(live, confirmed)
    preview_driver.write_conf(live, {fault_key: ''})
    cold_font, cold_pixels = picture(restore_binary, live)
    if (cold_font, (live / PICTURE).read_bytes()[83]) != cold:
        return 'cold boot did not restore the durable mixed Save'
    assert (cold_pixels == live_pixels) == (fault == 'refuse')

    # Retry the original draft in the same session without touching the choices.
    font, pixels = picture(editor, directory, (*draft, CONFIRM, POWER))
    assert (font, (directory / PICTURE).read_bytes()[83], saved_view(directory)[3]) == (SERIF, 34, 34)
    assert record_slots(directory, confirmed) == confirmed_records, 'retry rewrote a confirmed record'
    if fault == 'drop':
        assert record_slots(directory, namespace) == first, 'retry rewrote the already durable record'
    preview_driver.write_conf(directory, {fault_key: ''})
    assert picture(binary, directory) == (SERIF, pixels)
    print(f'PASS: mixed Save, live page, cold boot and retry ({namespace}, {fault})')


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


def size_after_font_failure(binary, editor, directory):
    seed_serif(binary, directory)
    preview_driver.write_conf(directory, {'store.drop': 'nvs-commit:newt_font$', 'store.drop.once': '1'})
    keys = (*settings_keys(font_presses=1), BACK, BACK,
            *settings_keys(size_presses=1), POWER)
    font, _ = picture(editor, directory, keys)
    assert (font, (directory / PICTURE).read_bytes()[83], saved_view(directory)[3]) == (SERIF, 34, 34)
    assert (directory / FONTS / 'slot1').read_bytes() == nwtf(LEXEND, sequence=8)
    preview_driver.write_conf(directory, {'store.drop': ''})
    font, _ = picture(binary, directory)
    if (font, (directory / PICTURE).read_bytes()[83]) != (SERIF, 34):
        return 'cold boot disagreed with the verified size-only Save'
    print('PASS: size-only Save reaffirms the live font after an unconfirmed font Save')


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
    if record_slots(directory, 'newt_font') != {'slot0': nwtf(SERIF, sequence=1)}:
        return 'Quick Start retried the earlier unconfirmed font write'
    preview_driver.write_conf(directory, {'store.drop': ''})
    assert picture(binary, directory)[0] == SERIF
    print('PASS: Quick Start saves only orientation after an unconfirmed font Save')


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
    # A boot read fault still blocks the view save when an explicit new face
    # cannot be verified. A directory at the fake's staging path refuses set.
    first_font_slot(directory).write_bytes(nwtf(LEXEND))
    (directory / FONTS / 'slot1.tmp').mkdir()
    preview_driver.write_conf(directory, {'store.refuse': 'nvs-get:newt_font$', 'store.refuse.once': '1'})
    keys = (*settings_keys(size_presses=1, font_presses=1), BACK, BACK, POWER)
    font, _ = picture(editor, directory, keys)
    assert record_slots(directory, 'newt_font') == {'slot0': nwtf(LEXEND)}
    if (font, (directory / PICTURE).read_bytes()[83], record_slots(directory, 'newt_prefs')) != (LEXEND, 0, prefs):
        return 'a refused font change let the view save under the boot fallback'
    print('PASS: a boot font read fault blocks size-only Save and mixed Save with a refused font write')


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
    assert record_slots(directory, 'newt_prefs') != prefs
    assert saved_view(directory)[0] == 1
    print('PASS: Quick Start saves orientation without writing the unreadable font')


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
    assert first_view_saved == (case != 'failed font save'), case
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
    for namespace in ('newt_prefs', 'newt_font'):
        for fault in ('refuse', 'drop'):
            problem = in_world(mixed_save, binary, binary, binary, namespace, fault)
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
    for case in (size_after_font_failure, quick_start_after_font_failure):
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
        assert in_world(mixed_save, binary, early, binary, 'newt_font', 'refuse') == 'the live page did not use just the confirmed settings'
        assert in_world(mixed_save, binary, binary, unrestored, 'newt_prefs', 'refuse') == 'cold boot did not restore the durable mixed Save'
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
        assert in_world(size_after_font_failure, binary, skip_retry) == 'cold boot disagreed with the verified size-only Save'
        quick_start_writes_font = rust_preview.control([QUICK_START_WRITES_FONT], optimize=False)
        assert in_world(quick_start_after_font_failure, binary, quick_start_writes_font) == 'Quick Start retried the earlier unconfirmed font write'
        assert in_world(quick_start_with_unreadable_font, binary, quick_start_writes_font) == 'Quick Start replaced unreadable Serif with Lexend'
        assert in_world(first_run_orientation, binary, quick_start_writes_font, 'unreadable') == 'first-run orientation replaced unreadable Serif with Lexend'
        boot_fallback = rust_preview.control([SAVE_BOOT_FALLBACK], optimize=False)
        assert in_world(unreadable_font, binary, boot_fallback) == 'Save accepted boot fallback Lexend without a verified font record'
        view_without_font = rust_preview.control([SAVE_VIEW_WITH_UNREADABLE_FONT], optimize=False)
        assert in_world(unreadable_font, binary, view_without_font) == 'a refused font change let the view save under the boot fallback'
        corrupt_is_unreadable = rust_preview.control([CORRUPT_IS_UNREADABLE], optimize=False)
        assert in_world(size_with_corrupt_font, binary, corrupt_is_unreadable) == 'corrupt font records blocked a size-only Save'
        for case, edit, witness in (
            (explicit_lexend, SKIP_LEXEND_WRITE, 'Lexend Save did not write a newer explicit record'),
            (unreadable_font, IGNORE_BOOT_FAILURE, 'Save accepted boot fallback Lexend without a verified font record'),
        ):
            problem = in_world(case, binary, rust_preview.control([edit], optimize=False))
            assert problem == witness, (case.__name__, problem, witness)
        print('PASS: controls catch stale fonts after Save, blocked future-format saves, and incorrect save gates')


if __name__ == '__main__':
    main()
