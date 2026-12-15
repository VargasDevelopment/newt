#!/usr/bin/env python3
"""Exercise installer setup through the real firmware's serial and input ports."""
import argparse
import json
from pathlib import Path
import shutil
import sys
import tempfile
from unittest import TestCase

from preview_reader_wake_support import PICTURE, diag_fields, preview_driver, rust_preview, u32
from gate_tier import negative_controls

CHECK = TestCase()
BACK, CONFIRM, LEFT, RIGHT, UP, DOWN, POWER, WAIT, QUEUED = range(9)
SETTINGS = (RIGHT, RIGHT, CONFIRM)
QUICK = (*SETTINGS, *([RIGHT] * 9), CONFIRM)
SLEEP = (*SETTINGS, RIGHT, RIGHT, CONFIRM)
HOLIDAYS = (*SLEEP, RIGHT, RIGHT, RIGHT, CONFIRM)
OPEN_BOOK = (CONFIRM, CONFIRM)
SAVE_PLACE = (*OPEN_BOOK, RIGHT, WAIT, POWER)
# Allow, the summary's Next, Books' Next, Report reading days No (focused by default), then Done.
FINISH = (CONFIRM, CONFIRM, CONFIRM, CONFIRM, CONFIRM)
CARD = 'card/Newt/State'
ASKING = {'kind': 'asking'}
ALL = {
    'orientation': 'landscape-cw', 'text-size': '34', 'font': 'serif',
    'slim-progress-bar': 'off', 'full-refresh': '10', 'time-zone': 'australia-eastern',
    'time-format': '12h', 'sleep-screen': ['book-progress', 'last-7-days', 'when-you-read'],
    'holiday-outfits': ['halloween', 'thanksgiving', 'christmas'],
}
REMOVE_VIEW_RESTORE = (
    'home_startup.rs', '        self.restore_reader_preferences();', '',
)
REMOVE_CARD_RESTORE = (
    'home_startup.rs', '            self.clock.restore_preferences(&mut store);',
    '            let _ = &mut store;',
)
REMOVE_SAVE = (
    'computer_setup.rs', 'let result = save(home, reader, SETTINGS[index].target, value);',
    'let result = ResultWord::Saved;',
)
WRONG_DEFAULT = (
    'reader_preferences.rs', '        *self = Self::default();',
    '        *self = Self::default();\n        self.settings.slim_progress_bar = false;',
)
PUBLISH_FAILED = (
    'computer_setup.rs',
    '    reader.preferences_result(result == ResultWord::Saved, home.preferences.settings());',
    '    reader.preferences_result(true, settings);',
)
NO_SIZE_BOUND = (
    'computer_setup/wire.rs', 'pub const LIMIT: usize = 512;', 'pub const LIMIT: usize = 1024;',
)
LOCK_AFTER_FAILED_STEP = (
    'quick_start_owner.rs',
    '    if shown.notice == Notice::None {',
    '    if true {',
)
KEEP_SETUP_AFTER_SUMMARY = (
    'computer_setup.rs',
    'quick_start::enter_step(&mut ui.quick_start, &facts, Step::Books);\n                *setup = Setup::default();',
    'quick_start::enter_step(&mut ui.quick_start, &facts, Step::Books);',
)
DROP_OVERLAY_ACTIVITY_GUARD = (
    'app_runtime/run_loop.rs',
    '                        changed |= computer_setup::press(home, ui, reader, action, physical);\n'
    '                        if !was_activity && activity_visible(ui) { ui.activity_unseen = true; }',
    '                        changed |= computer_setup::press(home, ui, reader, action, physical);',
)
STOP_ON_LINK_LOSS = (
    'computer_setup.rs',
    '        Phase::Saving if elapsed >= ITEM_INTERVAL_MS => {',
    '        Phase::Saving if !usb::link_present() => { *setup = Setup::default(); true }\n'
    '        Phase::Saving if elapsed >= ITEM_INTERVAL_MS => {',
)
NO_TIMEOUT_REFUSAL = (
    'computer_setup.rs',
    '        if self.framing.expire(now) { self.tx = ReplyTx::Reply(now); }',
    '        self.framing.expire(now);',
)
NO_SETUP_LINE_EXPIRY = (
    'computer_setup.rs',
    '        if self.len != 0 && line_expired(now, self.last_byte) { self.len = 0; }',
    '        if self.len == 0 && line_expired(now, self.last_byte) { self.len = 0; }',
)
NO_REFUSAL_RETRY = (
    'computer_setup.rs',
    '                let _ = usb::flush_tx_tail();\n                self',
    '                Self::Idle',
)
NO_REPLY_TAIL = (
    'computer_setup.rs',
    '                if send_row(row) { return Self::Tail(now); }',
    '                if send_row(row) { return Self::Idle; }',
)
NO_ASKING = (
    'computer_setup.rs',
    '            prompt_tx: ReplyTx::Reply(now), ..Self::default() };',
    '            ..Self::default() };',
)
SHORT_ASKING_WINDOW = (
    'computer_setup.rs',
    'setup.prompt_tx.poll(now, ASKING, CONSENT_MS)',
    'setup.prompt_tx.poll(now, ASKING, REPLY_TX_MS)',
)
SLOW_CONSENT_PAINT = {'refresh.delay-at': 2, 'refresh.delay-ms': 1_200}
NO_SCOPE_RESTORE = (
    'app_runtime/run_loop.rs',
    '        loop_body(home, ui, reader, logical, events, &mut listener, true, initial,\n'
    '            #[cfg(feature = "dev-usb")] wifi_report)',
    '        let result = loop_body(home, ui, reader, logical, events, &mut listener, true, initial,\n'
    '            #[cfg(feature = "dev-usb")] wifi_report);\n'
    '        core::mem::forget(listener);\n'
    '        result',
)
NO_RECOVERY_SETTINGS_SYNC = (
    'reader_image_app.rs',
    '            pending.settings = settings;',
    '',
)
NO_RECOVERY_VALIDATED_POLICY = (
    'reader_image_app.rs',
    '                pending.policy = newt_reader_ui::RestorePolicy::Validated;',
    '',
)


def wire(choices):
    return json.dumps({'newt': 'setup', 'version': 1, 'choices': choices},
                      separators=(',', ':')) + '\n'


def seed(directory):
    card = directory / 'card'
    card.mkdir(parents=True)
    books = card / 'My books'
    books.mkdir()
    shutil.copyfile(preview_driver.SAMPLE, books / 'The Small Lantern.epub')


def boot(binary, directory, keys=(), *, choices=None, later=None, conf=None, kind='power-on'):
    preview_driver.fresh(directory)
    (directory / 'fixture.conf').unlink(missing_ok=True)
    preview_driver.write_conf(directory, conf or {})
    for filename, request in [('usb-input.txt', choices), ('usb-later.txt', later)]:
        path = directory / filename
        if request is None:
            path.unlink(missing_ok=True)
        else:
            path.write_text(wire(request) if isinstance(request, dict) else request)
    frames, log = rust_preview.run(binary, directory, keys, kind)
    events = [json.loads(row) for row in log.splitlines() if row.startswith('{"kind":')]
    return frames[-1], events


def result(case, events, expected, *, books=True, place=False):
    CHECK.assertEqual(events, [ASKING, {'kind': 'allowed'}, *[
        {'kind': 'result', 'setting': setting, 'result': status}
        for setting, status in expected.items()
    ], {'kind': 'done', 'books': books, 'place': place}], case)


def setup_line_gaps(binary, root):
    request = wire({'time-format': '12h'})
    for case, first, later, gap in (
        ('fragmented', request[:12], request[12:], 500),
        ('retry', request[:12], request, 1_000),
        ('retry-after-overflow', '{' + 'x' * 512, request, 1_000),
    ):
        directory = root / case
        seed(directory)
        _, events = boot(binary, directory, FINISH, choices=first, later=later,
                         conf={'usb.later-gap-ms': gap})
        result(case, events, {'time-format': 'saved'})


def scalar(directory, name):
    file = directory / CARD / f'newt-{name}.nrs'
    CHECK.assertTrue(file.exists(), f'{name} record missing')
    data = file.read_bytes()
    slots = [data[i:i+512] for i in range(512, len(data), 512)
             if data[i:i+4] == b'NRSK' and data[i+16:i+20] != bytes(4)]
    record = max(slots, key=lambda value: int.from_bytes(value[28:32], 'little'))
    return int.from_bytes(record[32:36], 'little')


def rx_restored(directory):
    CHECK.assertEqual((directory / 'usb-mask.txt').read_text(), 'masked\nrestored\n')


def home_visible(directory):
    CHECK.assertIn('STATUS screen=0 ', (directory / 'receipt.txt').read_text())


def failed_step(binary, directory, books):
    keys = (CONFIRM, CONFIRM, CONFIRM) if books else (CONFIRM, CONFIRM)
    fault = {'store.refuse': 'card-write:/newt-sd/Newt/State/newt-quick',
             'store.refuse.after': len(keys)}
    seed(directory)
    notice, _ = boot(binary, directory, keys, choices={}, conf=fault)
    CHECK.assertIn('STATUS screen=7 ', (directory / 'receipt.txt').read_text())
    reference = directory.with_name(directory.name + '-reference')
    seed(reference)
    before, _ = boot(binary, reference, keys[:-1], choices={})
    CHECK.assertNotEqual(before, notice, 'the first failure must show the save notice')
    retry = directory.with_name(directory.name + '-retry')
    seed(retry)
    boot(binary, retry, (*keys, CONFIRM), choices={}, conf=fault)
    home_visible(retry)
    rx_restored(retry)


def power_exits(binary, directory, keys):
    seed(directory)
    boot(binary, directory, (*keys, POWER), choices={})
    CHECK.assertEqual((directory / 'exit.txt').read_text(), 'sleep')
    rx_restored(directory)


def power_during_save(binary, directory):
    seed(directory)
    _, events = boot(binary, directory, (CONFIRM, POWER), choices=ALL,
                     conf={'script.press-after-paint-ms': 240})
    result('Power during Saving leaves the approved saves running',
           events, dict.fromkeys(ALL, 'saved'))


def books_back(binary, directory):
    seed(directory)
    boot(binary, directory, (CONFIRM, CONFIRM, BACK, POWER), choices={})
    CHECK.assertEqual(scalar(directory, 'quick'), 3, 'Back from Your books must return to Wi-Fi')
    rx_restored(directory)


def answers_share_activity(binary, directory):
    """A computer cannot answer Report reading days, so setup leaves it to the reader;
    queued Confirms from Summary/Books or overlay dismissal still wait for the step to paint."""
    seed(directory)
    boot(binary, directory, FINISH, choices={'time-format': '12h'})
    consent = [path.read_bytes()[12] for path in (directory / 'nvs/newt_act').glob('[ab]')]
    CHECK.assertIn(1, consent, 'setup from a computer skipped Report reading days')
    home_visible(directory)

    queued = directory / 'queued-activity'
    queued.mkdir()
    seed(queued)
    boot(binary, queued, (CONFIRM, CONFIRM, QUEUED, CONFIRM, QUEUED, CONFIRM), choices={'time-format': '12h'})
    CHECK.assertFalse((queued / 'nvs/newt_act').exists(), 'queued Confirm saved Report reading days sight unseen')
    CHECK.assertIn('STATUS screen=7 ', (queued / 'receipt.txt').read_text())
    # Dismissing an installer consent overlay over Report reading days also retires a queued Confirm.
    boot(binary, queued, (RIGHT, CONFIRM, QUEUED, CONFIRM), choices={'time-format': '24h'})
    CHECK.assertFalse((queued / 'nvs/newt_act').exists(), 'overlay-dismissal queued Confirm saved Report reading days')
    CHECK.assertIn('STATUS screen=7 ', (queued / 'receipt.txt').read_text())
    boot(binary, queued, (CONFIRM, CONFIRM))
    consent = [path.read_bytes()[12] for path in (queued / 'nvs/newt_act').glob('[ab]')]
    CHECK.assertIn(1, consent, 'Report reading days after overlay dismissal did not save No')
    home_visible(queued)


def recover_dev_after_refusal(binary, directory):
    seed(directory)
    boot(binary, directory, (RIGHT, CONFIRM))
    _, events = boot(binary, directory, choices=wire(ALL)[:256])
    CHECK.assertEqual(events, [{'kind': 'not-now'}])
    home_visible(directory)


def refuse_at_home(binary, directory, *, truncated=False, cdc_miss=False, hold_tail=False):
    seed(directory)
    boot(binary, directory, (RIGHT, CONFIRM))
    request = wire(ALL)
    CHECK.assertGreater(len(request), 256)
    _, events = boot(binary, directory, choices=request[:256] if truncated else request,
                     conf={'usb.cdc-miss-after-request': int(cdc_miss),
                           'usb.hold-refusal-tail': int(hold_tail),
                           'usb.trace-refusal': 1})
    CHECK.assertEqual(events, [{'kind': 'not-now'}])
    elapsed = int((directory / 'usb-refusal-ms.txt').read_text())
    expected = 1_000 if truncated else 0
    CHECK.assertGreaterEqual(elapsed, expected)
    CHECK.assertLessEqual(elapsed, expected + 20)
    CHECK.assertFalse((directory / CARD / 'newt-clock.nrs').exists())


def ordinary_dev_at_home(binary, directory):
    seed(directory)
    boot(binary, directory, (RIGHT, CONFIRM))
    _, events = boot(binary, directory, choices='N1 {\n')
    CHECK.assertEqual(events, [])
    CHECK.assertIn('ERROR syntax', (directory / 'serial.log').read_text())
    home_visible(directory)


def check_full(binary, directory):
    seed(directory)
    longest = {**ALL, 'orientation': 'landscape-ccw'}
    CHECK.assertEqual(len(wire(longest)), 323)
    _, events = boot(binary, directory, FINISH, choices=longest)
    result('full-size USB request', events, dict.fromkeys(ALL, 'saved'))
    rx_restored(directory)
    CHECK.assertIn('STATUS ', (directory / 'receipt.txt').read_text(), 'normal DEV RX after Quick start')
    CHECK.assertEqual(scalar(directory, 'sleep'), 7)


def check_installer_wire(binary, root):
    fixture = json.loads((rust_preview.ROOT / 'installer/test/setup-wire.json').read_text())
    for name, keys, expected in (
        ('allowed', (CONFIRM,), fixture['allowed']),
        ('declined', (RIGHT, CONFIRM), [fixture['declined']]),
    ):
        directory = root / name
        seed(directory)
        boot(binary, directory, keys, choices=fixture['request'])
        rows = (directory / 'serial.log').read_text().splitlines()
        CHECK.assertEqual([row for row in rows if row.startswith('{"kind":')], [fixture['asking'], *expected])


def awaiting_consent(binary, directory, **fault):
    seed(directory)
    _, events = boot(binary, directory, choices={'time-format': '12h'}, conf=fault)
    CHECK.assertEqual(events, [ASKING])
    CHECK.assertFalse((directory / CARD / 'newt-clock.nrs').exists())


def refused(binary, directory, message, keys=(), *, reached_consent=False):
    seed(directory)
    _, events = boot(binary, directory, keys, choices=message)
    CHECK.assertEqual(events, [ASKING, {'kind': 'not-now'}] if reached_consent else [{'kind': 'not-now'}])
    CHECK.assertFalse((directory / CARD / 'newt-clock.nrs').exists())


def timeout(binary, directory):
    seed(directory)
    _, events = boot(binary, directory, (WAIT, WAIT, RIGHT, CONFIRM),
                     choices={'time-format': '12h'})
    CHECK.assertEqual(events, [ASKING])
    CHECK.assertFalse((directory / CARD / 'newt-clock.nrs').exists())
    rx_restored(directory)


def disconnect(binary, directory):
    seed(directory)
    _, events = boot(binary, directory, (WAIT, WAIT, RIGHT, CONFIRM),
                     choices={'time-format': '12h'}, conf={'usb.disconnect-ms': 250})
    CHECK.assertEqual(events, [])
    CHECK.assertFalse((directory / CARD / 'newt-clock.nrs').exists())
    rx_restored(directory)


def finish_after_disconnect(binary, directory):
    choices = {'time-zone': 'us-pacific', 'time-format': '12h', 'sleep-screen': ['last-7-days']}
    seed(directory)
    summary, events = boot(binary, directory, (CONFIRM,), choices=choices,
                           conf={'usb.disconnect-on-result': 1})
    CHECK.assertEqual(events, [ASKING, {'kind': 'allowed'},
                                   {'kind': 'result', 'setting': 'time-zone', 'result': 'saved'}])
    CHECK.assertEqual(scalar(directory, 'clock'), 1)
    CHECK.assertEqual(scalar(directory, 'sleep'), 2)
    connected = directory.with_name(directory.name + '-connected')
    seed(connected)
    expected, _ = boot(binary, connected, (CONFIRM,), choices=choices)
    CHECK.assertEqual(summary, expected, 'the disconnected run must still show X11')
    finish = directory.with_name(directory.name + '-finish')
    seed(finish)
    boot(binary, finish, FINISH, choices=choices,
         conf={'usb.disconnect-on-result': 1})
    rx_restored(finish)


def commit_unconfirmed(binary, directory):
    (directory / 'card').mkdir(parents=True)
    _, events = boot(binary, directory, FINISH, choices={'font': 'serif'},
                     conf={'store.drop': 'nvs-commit:newt_font$'})
    # The NVS set can already have written flash when commit reports a fault.
    result('failed commit after bytes landed', events, {'font': 'not-confirmed'}, books=False)


def sleep_rows(binary, directory):
    boot(binary, directory, SLEEP)
    pbm = (directory / 'frame.pbm').read_bytes().split(b'\n', 2)[2]
    return pbm[146 * 66:275 * 66]


def ignored_and_off(binary, directory):
    seed(directory)
    boot(binary, directory, FINISH, choices={'sleep-screen': ['book-progress', 'last-7-days']})
    on = sleep_rows(binary, directory)
    choices = {'text-size': 'Extra large', 'sleep-screen': [], 'future-setting': {'x': [1, False]},
               'holiday-outfits': ['future-day'], 'wifi': 'set-up'}
    _, events = boot(binary, directory, (*QUICK, *FINISH), later=choices,
                     conf={'usb.later-after': len(QUICK)})
    result('unknown ids and explicit all off', events, {'sleep-screen': 'saved'})
    CHECK.assertEqual(scalar(directory, 'sleep'), 0)
    home_visible(directory)
    (directory / 'retained.bin').unlink(missing_ok=True)
    off = sleep_rows(binary, directory)
    CHECK.assertNotEqual(on, off)
    reference = directory.with_name(directory.name + '-default')
    seed(reference)
    boot(binary, reference, (RIGHT, CONFIRM))
    default = sleep_rows(binary, reference)
    CHECK.assertEqual(off, default, 'explicit Off must render like the default after cold boot')
    CHECK.assertFalse((directory / CARD / 'newt-holiday.nrs').exists())


def commit_fault(binary, directory):
    seed(directory)
    choices = {'font': 'serif', 'time-zone': 'us-pacific', 'time-format': '12h'}
    _, events = boot(binary, directory, (*FINISH, *SAVE_PLACE), choices=choices,
                     conf={'store.refuse': 'nvs-set:newt_font$',
                           'store.drop': 'card-sync:/newt-sd/Newt/State/newt-clock.nrs'})
    result('rejected NVS write and unconfirmed SD sync', events,
           {'font': 'not-saved', 'time-zone': 'saved', 'time-format': 'not-confirmed'})
    CHECK.assertFalse(list((directory / 'nvs/newt_font').glob('slot*')))
    CHECK.assertEqual(scalar(directory, 'zone'), 3)
    CHECK.assertEqual(u32((directory / 'retained.bin').read_bytes(), 32) >> 24, 0,
                      'a rejected Serif choice leaked to the live reader')
    (directory / 'retained.bin').unlink()
    boot(binary, directory, (POWER,))
    CHECK.assertEqual(u32((directory / 'retained.bin').read_bytes(), 32) >> 24, 0,
                      'a rejected Serif choice survived power loss')


def cancel(binary, directory):
    seed(directory)
    _, events = boot(binary, directory, (CONFIRM, BACK, *FINISH[1:]), choices=ALL,
                     conf={'script.press-after-paint-ms': 240})
    CHECK.assertEqual(events[:2], [ASKING, {'kind': 'allowed'}])
    CHECK.assertEqual(events[-1], {'kind': 'done', 'books': True, 'place': False})
    saved = events[2:-1]
    CHECK.assertGreater(len(saved), 0)
    CHECK.assertLess(len(saved), len(ALL))
    CHECK.assertEqual([item['setting'] for item in saved], list(ALL)[:len(saved)])
    CHECK.assertTrue(all(item['result'] == 'saved' for item in saved))
    CHECK.assertFalse((directory / CARD / 'newt-holiday.nrs').exists())
    rx_restored(directory)


def locked_message(binary, directory, *, late=False, stalled=False):
    seed(directory)
    other = wire({'time-format': '24h', 'sleep-screen': ['book-progress']})
    # A DEV synthetic press also arrives while the firmware holds consent.
    extra = 'N1 1 1 7 PRESS 1\n' + other
    message = wire({'time-format': '12h'}) + ('' if late else extra)
    _, events = boot(binary, directory, FINISH, choices=message,
                     later=extra if late else None,
                     conf={'usb.stall': int(stalled), 'usb.later-after': 1, 'refresh.synthetic': 2})
    if stalled:
        CHECK.assertEqual(events, [])
    else:
        result('one decoded request', events, {'time-format': 'saved'})
    CHECK.assertEqual(scalar(directory, 'clock'), 1)
    CHECK.assertFalse((directory / CARD / 'newt-sleep.nrs').exists())


def reset(binary, directory):
    seed(directory)
    first, events = boot(binary, directory, choices={'time-format': '12h'}, conf={'refresh.freeze': 2})
    CHECK.assertEqual(events, [ASKING])
    second, events = boot(binary, directory, (CONFIRM,))
    CHECK.assertNotEqual(first, second)
    CHECK.assertEqual(events, [])
    CHECK.assertFalse((directory / CARD / 'newt-clock.nrs').exists())


def copy_world(source, target):
    shutil.copytree(source, target)
    (target / 'retained.bin').unlink(missing_ok=True)
    return target


def snapshot(binary, source, target):
    frames = []
    reading = copy_world(source, target / 'reading')
    boot(binary, reading, (*OPEN_BOOK, POWER))
    frames.append(u32((reading / 'retained.bin').read_bytes(), 32))
    for i, keys in enumerate((SETTINGS, SLEEP, HOLIDAYS)):
        directory = copy_world(source, target / str(i))
        frames.append(boot(binary, directory, keys)[0])
    return frames


def discard_settings(directory, corrupt):
    for record in [*(directory / 'nvs/newt_prefs').glob('slot*'),
                   *(directory / 'nvs/newt_font').glob('slot*'),
                   *((directory / CARD / f'newt-{name}.nrs') for name in ('zone', 'clock', 'sleep', 'holiday'))]:
        if corrupt:
            record.write_bytes(b'corrupt fixture')
        else:
            record.unlink(missing_ok=True)


def durable(binary, root):
    world = root / 'saved'
    seed(world)
    _, events = boot(binary, world, FINISH, choices=ALL)
    result('all settings saved', events, dict.fromkeys(ALL, 'saved'))
    expected = snapshot(binary, world, root / 'cold')
    clean = root / 'missing'
    corrupt = root / 'corrupt'
    for directory, damaged in ((clean, False), (corrupt, True)):
        copy_world(world, directory)
        discard_settings(directory, damaged)
    missing_defaults = snapshot(binary, clean, root / 'default')
    corrupt_defaults = snapshot(binary, corrupt, root / 'corrupt-default')
    CHECK.assertTrue(all(saved != default for saved, default in zip(expected, missing_defaults)))
    CHECK.assertTrue(all(saved != default for saved, default in zip(expected, corrupt_defaults)))
    # Corrupt newt_prefs falls back to Portrait (bit 0 = 0); missing newt_prefs on a
    # card that already has Newt/State keeps the pre-newt_prefs Landscape right (bit 0 = 1).
    CHECK.assertEqual(corrupt_defaults[0] & 0x11, 0)
    CHECK.assertEqual(missing_defaults[0], corrupt_defaults[0] | 1)
    CHECK.assertEqual(corrupt_defaults[1:], missing_defaults[1:])
    return world, clean, corrupt, expected, missing_defaults, corrupt_defaults


def keep_saved_orientation_when_omitted(binary, directory):
    seed(directory)
    _, events = boot(binary, directory, FINISH, choices={'orientation': 'landscape-ccw'})
    result('save landscape-ccw before omitted setup', events, {'orientation': 'saved'})
    prefs_dir = directory / 'nvs/newt_prefs'
    before = {path.name: path.read_bytes() for path in prefs_dir.glob('slot*')}
    CHECK.assertTrue(before)
    # Sending an SD-only choice from Quick start in Settings leaves newt_prefs byte-identical.
    opening = QUICK
    _, events = boot(binary, directory, (*opening, *FINISH), later={'time-format': '12h'},
                     conf={'usb.later-after': len(opening)})
    result('omitted orientation keeps newt_prefs byte-identical', events, {'time-format': 'saved'})
    after = {path.name: path.read_bytes() for path in prefs_dir.glob('slot*')}
    CHECK.assertEqual(after, before, 'omitting orientation must not rewrite newt_prefs')
    # Sending another view setting without orientation preserves the saved landscape-ccw byte.
    _, events = boot(binary, directory, (*opening, *FINISH), later={'text-size': '24'},
                     conf={'usb.later-after': len(opening)})
    result('updating text-size without orientation preserves landscape-ccw', events, {'text-size': 'saved'})
    reading = copy_world(directory, directory.with_name(directory.name + '-read'))
    boot(binary, reading, (*OPEN_BOOK, POWER))
    packed = u32((reading / 'retained.bin').read_bytes(), 32)
    CHECK.assertEqual(packed & 0x11, 1, 'saved landscape-ccw must survive text-size setup')
    CHECK.assertEqual((packed >> 16) & 0xff, 24)
    # Existing card (/Newt/State) with missing newt_prefs and a failed first NVS write:
    # USB setup sending only text-size must still save Landscape right, never Portrait.
    failed_first = copy_world(directory, directory.with_name(directory.name + '-failed-first'))
    for path in (failed_first / 'nvs/newt_prefs').glob('slot*'):
        path.unlink()
    _, events = boot(binary, failed_first, (*opening, *FINISH), later={'text-size': '27'},
                     conf={'usb.later-after': len(opening),
                           'store.refuse': 'nvs-set:newt_prefs$', 'store.refuse.once': '1'})
    result('failed first write + omitted orientation preserves landscape-ccw', events, {'text-size': 'saved'})
    after_cold = copy_world(failed_first, failed_first.with_name(failed_first.name + '-read'))
    boot(binary, after_cold, (*OPEN_BOOK, POWER))
    packed = u32((after_cold / 'retained.bin').read_bytes(), 32)
    CHECK.assertEqual(packed & 0x11, 1, 'failed first NVS write must not flip existing card to Portrait')
    CHECK.assertEqual((packed >> 16) & 0xff, 27)
    # Reading settings with unresolved Newt/State stat must not persist Portrait when only text size changes.
    # Open book -> Menu -> Settings (2) -> Text size (down, confirm) -> Save (down*4, confirm).
    size_save = (CONFIRM, RIGHT, RIGHT, CONFIRM, RIGHT, CONFIRM, *[RIGHT] * 4, CONFIRM)
    unresolved = copy_world(directory, directory.with_name(directory.name + '-unresolved-state'))
    for path in (unresolved / 'nvs/newt_prefs').glob('slot*'):
        path.unlink()
    boot(binary, unresolved, (*OPEN_BOOK, *size_save, POWER),
         conf={'store.refuse': 'card-stat:/newt-sd/Newt/State$'})
    CHECK.assertFalse(list((unresolved / 'nvs/newt_prefs').glob('slot*')),
                      'reading settings must not persist Portrait while Newt/State history is unresolved')
    # Fault-free cold boot on the same card resolves Landscape right.
    resolved = copy_world(unresolved, unresolved.with_name(unresolved.name + '-cold'))
    boot(binary, resolved, (*OPEN_BOOK, POWER))
    CHECK.assertEqual(u32((resolved / 'retained.bin').read_bytes(), 32) & 0x11, 1)
    # One-shot Newt/State stat failure at boot: Home paint retries and updates the reader to Landscape right,
    # so opening the book and saving only text size keeps Landscape right.
    retry_state = copy_world(directory, directory.with_name(directory.name + '-retry-state'))
    for path in (retry_state / 'nvs/newt_prefs').glob('slot*'):
        path.unlink()
    boot(binary, retry_state, (*OPEN_BOOK, *size_save, POWER),
         conf={'store.refuse': 'card-stat:/newt-sd/Newt/State$', 'store.refuse.once': '1'})
    packed = u32((retry_state / 'retained.bin').read_bytes(), 32)
    CHECK.assertEqual(packed & 0x11, 1, 'history retry on Home paint must sync Landscape right to reader')
    CHECK.assertEqual((packed >> 16) & 0xff, 34)
    pending_recovery_retry(binary, directory, directory.with_name(directory.name + '-pending-state'))


def pending_recovery_retry(binary, source, target):
    # One-shot Newt/State stat failure with a saved book and an unconfirmed exit checkpoint
    # (arms PendingRecovery before Home paint retries Landscape right): reopening and changing only
    # text size must keep Landscape right across cold boot.
    size_save = (CONFIRM, RIGHT, RIGHT, CONFIRM, RIGHT, CONFIRM, *[RIGHT] * 4, CONFIRM)
    pending_state = copy_world(source, target)
    boot(binary, pending_state, SAVE_PLACE)
    for path in (pending_state / 'nvs/newt_prefs').glob('slot*'):
        path.unlink()
    boot(binary, pending_state, (RIGHT, BACK, BACK, *size_save, POWER),
         conf={'store.refuse': 'card-stat:/newt-sd/Newt/State$', 'store.refuse.once': '1',
               'store.drop': 'card-sync:/newt-sd/Newt/State/nb'})
    packed = u32((pending_state / 'retained.bin').read_bytes(), 32)
    CHECK.assertEqual(packed & 0x11, 1, 'PendingRecovery must adopt retried Landscape right orientation')
    CHECK.assertEqual((packed >> 16) & 0xff, 34)
    pending_cold = copy_world(pending_state, pending_state.with_name(pending_state.name + '-cold'))
    boot(binary, pending_cold, (POWER,))
    packed_cold = u32((pending_cold / 'retained.bin').read_bytes(), 32)
    CHECK.assertEqual(packed_cold & 0x11, 1, 'cold boot after PendingRecovery save must stay Landscape right')
    CHECK.assertEqual((packed_cold >> 16) & 0xff, 34)


def cold_assert(binary, world, expected, directory):
    CHECK.assertEqual(snapshot(binary, world, directory), expected)


def stale_world(binary, directory):
    seed(directory)
    boot(binary, directory, FINISH, choices={'orientation': 'portrait'})
    boot(binary, directory, SAVE_PLACE)
    stale = (directory / 'retained.bin').read_bytes()
    picture = (directory / PICTURE).read_bytes()
    progress, = (directory / CARD).glob('nb*.nrs')
    CHECK.assertEqual(u32(stale, 32) >> 24, 0)
    opening = (BACK, *QUICK)
    choices = {'font': 'serif'}
    conf = {'usb.later-after': len(opening)}
    # Back out of the resumed reader in both boots. Its normal exit can save
    # progress before Quick start begins, so compare from the consent screen.
    pending = directory.with_name(directory.name + '-pending')
    shutil.copytree(directory, pending)
    _, events = boot(binary, pending, opening, later=choices, conf=conf)
    CHECK.assertEqual(events, [ASKING])
    kept_place = (pending / progress.relative_to(directory)).read_bytes()
    _, events = boot(binary, directory, (*opening, *FINISH), later=choices, conf=conf)
    result('setup from Quick start in Settings, with a saved place',
           events, {'font': 'saved'}, place=True)
    CHECK.assertEqual(progress.read_bytes(), kept_place, 'setup must preserve both progress slots')
    return stale, picture


def stale_assert(binary, source, target, stale, picture):
    copy_world(source, target)
    for keys in ((), (POWER,)):
        (target / 'retained.bin').write_bytes(stale)
        (target / PICTURE).write_bytes(picture)
        preview_driver.fresh(target)
        frames, log = rust_preview.run(binary, target, keys, 'deep-sleep')
        CHECK.assertTrue(frames[-1])
        if not keys:
            CHECK.assertEqual(diag_fields(log).get('restored'), '1', 'the stale RTC must participate in wake')
    CHECK.assertEqual(u32((target / 'retained.bin').read_bytes(), 32) >> 24, 1,
                      'durable Serif must win over stale Lexend')

def reject_mutation(label, edits, exercise, built):
    key = tuple(edits)
    mutant = built.get(key)
    if mutant is None:
        # Setup controls test durable state, wire and UI transitions under the
        # simulated clock, so unoptimized control builds match the other suites.
        mutant = built[key] = rust_preview.control(edits, optimize=False)
    try:
        exercise(mutant)
    except AssertionError:
        print(f'PASS negative control: {label}')
    else:
        raise AssertionError(f'negative control survived: {label}')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--negative-controls', action='store_true')
    # The gate passes the preview it already compiled.
    parser.add_argument('preview', nargs='?')
    args = parser.parse_args()
    binary = rust_preview.FIRMWARE if args.preview else rust_preview.build()
    with tempfile.TemporaryDirectory(prefix='newt-installer-setup-') as scratch:
        root = Path(scratch)
        oversized = wire({'time-format': '12h', 'unknown': 'x' * 540})
        check_full(binary, root / 'full')
        setup_line_gaps(binary, root)
        check_installer_wire(binary, root / 'installer-wire')
        refused(binary, root / 'not-now', {'time-format': '12h'}, (RIGHT, CONFIRM, RIGHT, CONFIRM),
                reached_consent=True)
        rx_restored(root / 'not-now')
        for books in (False, True):
            failed_step(binary, root / f'failed-step-{books}', books)
        for count in range(3):
            power_exits(binary, root / f'power-{count}', (CONFIRM,) * count)
        power_during_save(binary, root / 'power-saving')
        books_back(binary, root / 'books-back')
        answers_share_activity(binary, root / 'share-activity')
        recover_dev_after_refusal(binary, root / 'refusal-recovery')
        ordinary_dev_at_home(binary, root / 'ordinary-dev')
        without_dev = rust_preview.build(dev_usb=False)
        for name, image in [('dev-usb', binary), ('without-dev-usb', without_dev)]:
            refuse_at_home(image, root / f'{name}-complete')
            refuse_at_home(image, root / f'{name}-truncated', truncated=True)
            refuse_at_home(image, root / f'{name}-cdc-miss', cdc_miss=True)
            refuse_at_home(image, root / f'{name}-full-packet', hold_tail=True)
            awaiting_consent(image, root / f'{name}-asking')
            awaiting_consent(image, root / f'{name}-asking-cdc-miss', **{
                **SLOW_CONSENT_PAINT, 'usb.cdc-miss-after-request': 1})
            awaiting_consent(image, root / f'{name}-asking-full-packet', **{
                **SLOW_CONSENT_PAINT, 'usb.hold-asking-tail': 1})
        refused(binary, root / 'invalid', '{"newt":"setup","version":1,"choices":{"time-format":"12h",}}\n')
        refused(binary, root / 'oversize', oversized)
        timeout(binary, root / 'timeout')
        disconnect(binary, root / 'disconnect')
        finish_after_disconnect(binary, root / 'disconnect-saving')
        synthetic = root / 'synthetic'
        seed(synthetic)
        _, events = boot(binary, synthetic, choices={'time-format': '12h'},
                         conf={'refresh.synthetic': 2})
        CHECK.assertEqual(events, [ASKING])
        CHECK.assertFalse((synthetic / CARD / 'newt-clock.nrs').exists())
        ignored_and_off(binary, root / 'ignored')
        commit_fault(binary, root / 'faults')
        commit_unconfirmed(binary, root / 'unconfirmed')
        cancel(binary, root / 'cancel')
        locked_message(binary, root / 'locked')
        locked_message(binary, root / 'late', late=True)
        locked_message(binary, root / 'stalled', stalled=True)
        reset(binary, root / 'reset')
        world, missing, corrupt, saved, missing_defaults, corrupt_defaults = durable(binary, root)
        keep_saved_orientation_when_omitted(binary, root / 'keep-orientation')
        stale_dir = root / 'stale'
        rtc, picture = stale_world(binary, stale_dir)
        stale_assert(binary, stale_dir, root / 'stale-wake', rtc, picture)
        print('PASS: setup wire, consent, serial receive ownership, per-item results, Cancel and cold restore')
        if args.negative_controls or negative_controls(__file__):
            built = {}
            reject_mutation('Quick start retains a stale setup prefix', [NO_SETUP_LINE_EXPIRY],
                            lambda mutant: setup_line_gaps(mutant, root / 'stale-prefix'), built)
            for books in (False, True):
                reject_mutation(f'step failure trap ({books=})', [LOCK_AFTER_FAILED_STEP],
                                lambda mutant: failed_step(mutant, root / f'trapped-{books}', books), built)
            reject_mutation('saving stops on link loss', [STOP_ON_LINK_LOSS],
                            lambda mutant: finish_after_disconnect(mutant, root / 'stops-saving'), built)
            reject_mutation('missing newline still receives a refusal', [NO_TIMEOUT_REFUSAL],
                            lambda mutant: refuse_at_home(mutant, root / 'missing-timeout-reply',
                                                         truncated=True), built)
            reject_mutation('refusal survives one missed CDC sample', [NO_REFUSAL_RETRY],
                            lambda mutant: refuse_at_home(mutant, root / 'missing-tx-retry',
                                                         cdc_miss=True), built)
            reject_mutation('refusal flushes a full USB packet', [NO_REPLY_TAIL],
                            lambda mutant: refuse_at_home(mutant, root / 'missing-tx-tail',
                                                         hold_tail=True), built)
            reject_mutation('entering consent announces the prompt', [NO_ASKING],
                            lambda mutant: awaiting_consent(mutant, root / 'missing-asking'), built)
            reject_mutation('asking flushes a full USB packet', [NO_REPLY_TAIL],
                            lambda mutant: awaiting_consent(mutant, root / 'missing-asking-tail',
                                                            **{'usb.hold-asking-tail': 1}), built)
            reject_mutation('asking survives a slow panel refresh', [SHORT_ASKING_WINDOW],
                            lambda mutant: awaiting_consent(mutant, root / 'expired-asking',
                                                            **{**SLOW_CONSENT_PAINT,
                                                               'usb.cdc-miss-after-request': 1}), built)
            reject_mutation('setup skips Report reading days', [KEEP_SETUP_AFTER_SUMMARY],
                            lambda mutant: answers_share_activity(mutant, root / 'skips-activity'), built)
            reject_mutation('overlay dismissal skips Report reading days guard', [DROP_OVERLAY_ACTIVITY_GUARD],
                            lambda mutant: answers_share_activity(mutant, root / 'skips-overlay-guard'), built)
            reject_mutation('no durable writes', [REMOVE_SAVE], lambda mutant: check_full(mutant, root / 'no-save'), built)
            reject_mutation('no startup view restore', [REMOVE_VIEW_RESTORE],
                            lambda mutant: cold_assert(mutant, world, saved, root / 'no-view'), built)
            reject_mutation('no durable restore on stale RTC wake', [REMOVE_VIEW_RESTORE],
                            lambda mutant: stale_assert(mutant, stale_dir, root / 'wrong-rtc', rtc, picture), built)
            reject_mutation('published a rejected write', [PUBLISH_FAILED],
                            lambda mutant: commit_fault(mutant, root / 'publish-failed'), built)
            reject_mutation('no startup card restore', [REMOVE_CARD_RESTORE],
                            lambda mutant: cold_assert(mutant, world, saved, root / 'no-card'), built)
            for directory, expected_defaults in ((missing, missing_defaults), (corrupt, corrupt_defaults)):
                reject_mutation(f'wrong {directory.name} fallback', [WRONG_DEFAULT],
                                lambda mutant, d=directory, exp=expected_defaults: cold_assert(mutant, d, exp, root / f'wrong-{d.name}'), built)
            reject_mutation('RX mask left active', [NO_SCOPE_RESTORE],
                            lambda mutant: check_full(mutant, root / 'no-rx-restore'), built)
            reject_mutation('oversize accepted', [NO_SIZE_BOUND],
                            lambda mutant: refused(mutant, root / 'no-bound', oversized), built)
            reject_mutation('stale PendingRecovery settings after retry', [NO_RECOVERY_SETTINGS_SYNC],
                            lambda mutant: pending_recovery_retry(mutant, root / 'keep-orientation', root / 'stale-recovery-settings'), built)
            reject_mutation('stale PendingRecovery policy after retry', [NO_RECOVERY_VALIDATED_POLICY],
                            lambda mutant: pending_recovery_retry(mutant, root / 'keep-orientation', root / 'stale-recovery-policy'), built)


if __name__ == '__main__':
    main()
