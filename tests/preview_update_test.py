#!/usr/bin/env python3
"""The preview's update, Wi-Fi and firmware-switch flows run the firmware.

The preview is the real firmware built for the host over C fakes
(rust/host/preview/fakes). Each case drives it with presses from a fixture
world (rust/host/preview/update_fixtures.py) and checks what the firmware
did: its serial log, its frames and what it wrote. Safeguard cases have
negative controls: the same build with one firmware line changed in its
generated copy (never in rust/firmware). Each control must fail its case.

These are host facts only. They say nothing about the X3's radio, TLS,
flash or panel.
"""
import http.client
import json
import os
from pathlib import Path
import re
import socket
import subprocess
import sys
import tempfile
import time
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / 'tools'), str(ROOT / 'rust/host/preview')]
import rust_preview  # noqa: E402
from gate_tier import negative_controls  # noqa: E402
import preview_driver  # noqa: E402
import update_fixtures  # noqa: E402
from preview_reader_exit_budget_test import NO_DURABLE_RESTORE  # noqa: E402

BACK, CONFIRM, UP, DOWN = 0, 1, 4, 5
# A new card shows Quick Start: Start, keep Portrait, skip the time zone; the
# Wi-Fi step's Set up Wi-Fi restarts into update mode on its networks page.
TO_WIFI_STEP = [CONFIRM, CONFIRM, DOWN, CONFIRM]
SET_UP_WIFI = [*TO_WIFI_STEP, CONFIRM]
# The open "Tower 7" is the fifth listed network; Confirm joins and saves it.
PICK_OPEN = [*[DOWN] * 5, CONFIRM]
# From Home on a card that ran Newt: Settings, then a row of its list.
def settings_row(row):
    return [DOWN, DOWN, CONFIRM, *[DOWN] * row]
SWITCH_ROW, UPDATE_ROW, WIFI_ROW = 5, 6, 7
# Settings' Diagnostics row, About, five Selects on its Version (the first
# newt), then Previous, Next, Previous, Next: the hidden Developer page. Select
# there switches Test builds.
UNLOCK = [*settings_row(3), CONFIRM, CONFIRM, *[CONFIRM] * 5, UP, DOWN, UP, DOWN]
SWITCH_TEST_BUILDS = [*UNLOCK, CONFIRM]
# Settings' Update row restarts into update mode; Select checks GitHub.
CHECK = [*settings_row(UPDATE_ROW), CONFIRM, CONFIRM]
READY, LATEST, NO_RELEASE, WRONG_FILE, CARD_FAILED, WRONG_DEVICE = 3, 4, 8, 9, 11, 14  # newt_core::update_online::OnlineCheck


def world(directory, binary, update=None, other_firmware='crossink', new_card=False):
    update_fixtures.write(directory, update=update, other_firmware=other_firmware,
                          run=lambda keys: rust_preview.run(binary, directory, keys))
    if new_card:
        for path in sorted((directory / 'card/Newt').rglob('*'), reverse=True):
            path.rmdir() if path.is_dir() else path.unlink()
        (directory / 'card/Newt').rmdir()


def play(binary, keys, **fixture):
    """(frames, log) of one fresh fixture world driven by `keys`."""
    with tempfile.TemporaryDirectory() as scratch:
        directory = Path(scratch)
        world(directory, binary, **fixture)
        return rust_preview.run(binary, directory, keys)


# Each case returns None when the firmware behaved, else what went wrong.
def check_after_save(binary):
    """#1: Quick Start's Wi-Fi setup saves a network, then checks GitHub."""
    _, log = play(binary, [*SET_UP_WIFI, *PICK_OPEN], new_card=True)
    if 'Newt Wi-Fi network save: record 0' not in log:
        return 'the network was not saved'
    if 'Newt update online: result' not in log:
        return 'no online check after the save'


def resumes_quick_start(binary):
    """#2: leaving update mode restarts into the unfinished Quick Start."""
    step = play(binary, TO_WIFI_STEP, new_card=True)[0][-1]
    frames, _ = play(binary, [*SET_UP_WIFI, BACK], new_card=True)
    if frames[-1] != step:
        return 'the restart did not resume Quick Start at its Wi-Fi step'


def save_outcomes(binary):
    """A refused key write is "not saved"; a lost record sync "unconfirmed"."""
    keys = [*settings_row(WIFI_ROW), CONFIRM, *PICK_OPEN]
    pages = {name: play(binary, keys, update=name)[0][-1]
             for name in ('wifi-saved', 'wifi-not-saved', 'wifi-unconfirmed')}
    if len(set(pages.values())) != 3:
        return 'saved, not saved and unconfirmed draw the same page'


def cancel_or_finish(binary):
    """Back out of setup, or save a network: Quick Start says which."""
    cancelled = play(binary, [*SET_UP_WIFI, BACK], new_card=True)[0][-1]
    finished = play(binary, [*SET_UP_WIFI, *PICK_OPEN, BACK], new_card=True)[0][-1]
    if cancelled == finished:
        return 'a finished setup resumes like a cancelled one'


def switch_notice(binary):
    """The switch row restarts into firmware that is present, else says so."""
    keys = [*settings_row(SWITCH_ROW), CONFIRM, CONFIRM]
    # The run ends at a restart into the other slot: that boot is not Newt.
    present, restarted = play(binary, keys, other_firmware='crossink')
    missing, stayed = play(binary, keys, other_firmware='missing')
    if 'Newt restarting into the other firmware' not in restarted:
        return 'the switch to CrossInk did not restart'
    if 'restarting into the other firmware' in stayed or len(missing) != 1 or present[0] == missing[0]:
        return 'a missing slot draws the switch page'


def check_result(log):
    results = [line for line in log.splitlines() if line.startswith('Newt update online: result ')]
    return int(results[-1].split()[4].rstrip(',')) if results else None


def blocked_update_folder(binary):
    with tempfile.TemporaryDirectory() as scratch:
        directory = Path(scratch)
        world(directory, binary, update='check-ready')
        folder = directory / 'card/Newt/Update'
        folder.rmdir()
        folder.write_bytes(b'keep')
        _, log = rust_preview.run(binary, directory, CHECK)
        if check_result(log) != CARD_FAILED or folder.read_bytes() != b'keep':
            return 'a file blocking Update must survive and fail the download'


def download_on_empty_card(binary):
    # Wi-Fi setup itself creates Newt/State. Switch cards once Check has read it.
    with tempfile.TemporaryDirectory() as scratch:
        directory = Path(scratch)
        world(directory, binary, update='check-ready')
        (directory / 'next-card').mkdir()
        preview_driver.write_conf(directory, {'card.swap-on-http': 1})
        _, log = rust_preview.run(binary, directory, CHECK)
        assert (directory / 'previous-card/Newt/State/newt-net.nrs').is_file()
        if check_result(log) != READY:
            return 'download on an empty card failed'
        folder = directory / 'card/Newt/Update'
        image = update_fixtures.newt_image(update_fixtures.NEWER)
        manifest = update_fixtures.manifest(update_fixtures.NEWER, image, tagged=True)
        if (folder / 'newt.bin').read_bytes() != image or (folder / 'newt.manifest').read_bytes() != manifest:
            return 'download did not publish the exact release pair'


def test_builds(binary):
    """Test builds On asks for the newest release, which is a test build. Each
    run below is a power-on, so RAM and RTC are gone and only the card holds
    the choice. An explicit Off, and a corrupt record, read as Off."""
    def check(*switches, corrupt=False):
        with tempfile.TemporaryDirectory() as scratch:
            directory = Path(scratch)
            world(directory, binary, update='test-builds')
            for _ in range(switches[0] if switches else 0):
                rust_preview.run(binary, directory, SWITCH_TEST_BUILDS)
            if corrupt:
                record = directory / 'card/Newt/State/newt-builds.nrs'
                record.write_bytes(bytes(b ^ 0x5a for b in record.read_bytes()))
            return check_result(rust_preview.run(binary, directory, CHECK)[1])
    if check() != LATEST:
        return 'Test builds Off offered more than the latest release'
    if check(1) != READY:
        return 'Test builds On did not offer the test build after a cold boot'
    if check(2) != LATEST:
        return 'an explicit Off did not survive a cold boot'
    if check(1, corrupt=True) != LATEST:
        return 'a corrupt Test builds record did not read as Off'


def test_builds_unconfirmed(binary):
    """A switch whose save cannot be confirmed says so, and keeps the old choice.
    Backing out and unlocking again in the same boot clears the notice, so the
    row alone shows the choice the firmware kept."""
    off = play(binary, UNLOCK, update='test-builds')[0][-1]
    saved = play(binary, SWITCH_TEST_BUILDS, update='test-builds')[0][-1]
    unconfirmed = play(binary, SWITCH_TEST_BUILDS, update='test-builds-unconfirmed')[0][-1]
    if len({off, saved, unconfirmed}) != 3:
        return 'an unconfirmed switch draws the Off or the saved page'
    reopen = [*SWITCH_TEST_BUILDS, BACK, UP, DOWN, UP, DOWN]
    if play(binary, reopen, update='test-builds')[0][-1] != saved:
        return 'a saved switch did not keep On in the same boot'
    if play(binary, reopen, update='test-builds-unconfirmed')[0][-1] != off:
        return 'an unconfirmed switch changed the choice in the same boot'


def official_return(binary):
    """Check survives a cold restart; the older offer still needs confirmation."""
    with tempfile.TemporaryDirectory() as scratch:
        directory = Path(scratch)
        world(directory, binary, update='official-return')
        _, log = rust_preview.run(binary, directory, CHECK)
        folder = directory / 'card/Newt/Update'
        receipt = folder / 'official.return'
        if check_result(log) != READY or not receipt.is_file() or len(receipt.read_bytes()) != 84:
            return 'Check did not confirm the return sidecar'
        before = {name: (directory / 'partitions' / name).read_bytes() for name in ('app1.bin', 'otadata.bin')}
        opening = [*settings_row(UPDATE_ROW), CONFIRM]
        listed = rust_preview.run(binary, directory, opening)[0][-1]
        question, log = rust_preview.run(binary, directory, [*opening, CONFIRM])
        if question[-1] == listed or 'Newt restarting into the new Newt' in log:
            return 'the cold return did not stop at the older-version confirmation'
        rust_preview.run(binary, directory, [*opening, CONFIRM, BACK])
        if any((directory / 'partitions' / name).read_bytes() != data for name, data in before.items()):
            return 'opening or backing out changed flash'
        _, log = rust_preview.run(binary, directory, [*opening, CONFIRM, CONFIRM])
        payload = update_fixtures.newt_image('0.5.0')
        if 'Newt restarting into the new Newt' not in log or receipt.exists():
            return 'the confirmed return did not finish and consume its sidecar'
        if (directory / 'partitions/app1.bin').read_bytes()[:len(payload)] != payload:
            return 'the return wrote a different image'


def official_return_refusals(binary):
    """Missing, corrupt, foreign-source and replaced-target receipts cannot erase."""
    for failure in ('missing', 'corrupt', 'source', 'target', 'unconfirmed', 'test-builds-on'):
        with tempfile.TemporaryDirectory() as scratch:
            directory = Path(scratch)
            world(directory, binary, update='official-return')
            if failure == 'unconfirmed':
                with (directory / 'fixture.conf').open('a') as conf:
                    conf.write('store.drop=card-sync:/newt-sd/Newt/Update/official.return.tmp\n')
            _, checked = rust_preview.run(binary, directory, CHECK)
            folder = directory / 'card/Newt/Update'
            receipt = folder / 'official.return'
            if failure == 'missing': receipt.unlink()
            if failure == 'corrupt': receipt.write_bytes(bytes(84))
            if failure == 'source':
                path = directory / 'partitions/app0.bin'
                path.write_bytes(path.read_bytes().replace(b'0123456789ab', b'abcdef012345'))
            if failure == 'target':
                payload = update_fixtures.newt_image('0.5.0+changed')
                (folder / 'newt.bin').write_bytes(payload)
                (folder / 'newt.manifest').write_bytes(update_fixtures.manifest('0.5.0+changed', payload))
            if failure == 'test-builds-on':
                rust_preview.run(binary, directory, SWITCH_TEST_BUILDS)
            before = {name: (directory / 'partitions' / name).read_bytes() for name in ('app1.bin', 'otadata.bin')}
            _, log = rust_preview.run(binary, directory, [*settings_row(UPDATE_ROW), CONFIRM, CONFIRM, CONFIRM])
            if failure == 'unconfirmed' and check_result(checked) == READY:
                return 'an unconfirmed sidecar was offered as Ready'
            if 'Newt restarting into the new Newt' in log or receipt.exists():
                return f'{failure} receipt still granted a return'
            if any((directory / 'partitions' / name).read_bytes() != data for name, data in before.items()):
                return f'{failure} receipt changed flash'


def x3_pointer_refusals(binary):
    """X3 online Check refuses 404 (NoRelease), format-1 pointers (WrongFile),
    and A4 pointers (WrongDevice) with zero download."""
    pointer = update_fixtures.pointer_url('xteink-x3', 'stable')
    x3_payload = update_fixtures.newt_image(update_fixtures.NEWER)
    a4_payload = update_fixtures.newt_image(update_fixtures.NEWER, a4=True)
    cases = (
        ('404', b'404\n\n', NO_RELEASE),
        ('format-1', b'200\n\n' + update_fixtures.manifest(update_fixtures.NEWER, x3_payload, a4=False, tagged=False), WRONG_FILE),
        ('a4-target', b'200\n\n' + update_fixtures.manifest(update_fixtures.NEWER, a4_payload, a4=True), WRONG_DEVICE),
    )
    for label, reply, expected in cases:
        with tempfile.TemporaryDirectory() as scratch:
            directory = Path(scratch)
            world(directory, binary, update='check-no-release')
            (directory / 'http' / update_fixtures.http_name(pointer)).write_bytes(reply)
            _, log = rust_preview.run(binary, directory, CHECK)
            got = check_result(log)
            if got != expected:
                return f'{label}: expected OnlineCheck {expected}, got {got}'
            if (directory / 'card/Newt/Update/newt.bin').exists():
                return f'{label}: downloaded an image despite refusal'


def other_firmware_labels(binary):
    """A lower-version Other file has the same Install footer and explanatory
    note as a higher-version Other file. Only its first row names a version."""
    opening = [*settings_row(UPDATE_ROW), CONFIRM]
    frames = []
    for fixture in ('firmware-lower', 'firmware-higher'):
        with tempfile.TemporaryDirectory() as scratch:
            directory = Path(scratch)
            world(directory, binary, update=fixture)
            rust_preview.run(binary, directory, opening)
            header, size, pixels = (directory / 'frame.pbm').read_bytes().split(b'\n', 2)
            if header != b'P4' or size != b'528 792' or len(pixels) != 528 * 792 // 8:
                return 'the logical update frame is missing'
            frames.append(pixels)
    lower, higher = frames
    if lower[200 * 66:] != higher[200 * 66:]:
        return 'a lower-version Other file changed the Install note or footer'


def add_books_battery_floor(binary):
    with tempfile.TemporaryDirectory() as scratch:
        directory = Path(scratch)
        options = preview_driver.parse(['--screen', 'library', '--library-fixture', 'empty'])
        preview_driver.world(binary, directory, options)
        start = [*options['keys'], CONFIRM, CONFIRM]
        for percentage, charging in ((14, 'off'), (14, 'on'), (-1, 'on')):
            preview_driver.write_conf(directory, {'add-books.battery': percentage, 'add-books.charging': charging})
            reason, _ = rust_preview.boot(binary, directory, start, 'power-on')
            if reason == 'restart':
                return 'Start accepted a low or unreadable battery'
        charge = (directory / 'frame.pbm').read_bytes().split(b'\n', 2)[2]
        preview_driver.write_conf(directory, {'add-books.battery': 15, 'add-books.charging': 'off'})
        reason, keys = rust_preview.boot(binary, directory, start, 'power-on')
        if reason != 'restart' or keys:
            return 'Start refused battery-only operation at the floor'
        preview_driver.write_conf(directory, {'add-books.battery': 14, 'add-books.charging': 'on'})
        reason, keys = rust_preview.boot(binary, directory, [], 'software')
        if (directory / 'add-books-radio.txt').exists():
            return 'the radio started below the battery floor'
        if reason != 'restart' or keys:
            return 'the Add books boot did not return to Books'
        actual = (directory / 'frame.pbm').read_bytes().split(b'\n', 2)[2]
        if actual[120 * 66:690 * 66] != charge[120 * 66:690 * 66]:
            return 'the Add books boot did not show the Charge page'
        rust_preview.boot(binary, directory, [], 'software')
        shelf = (directory / 'receipt.txt').read_text()
        if 'screen=6' not in shelf.split():
            return 'the return boot did not open Books'


def fresh_card(binary):
    """From an empty card, save a choice, transfer one book and cold-boot its saved page."""
    with tempfile.TemporaryDirectory() as scratch:
        directory = Path(scratch)
        (directory / 'card').mkdir()
        root = directory / 'card/Newt'
        rust_preview.run(binary, directory, preview_driver.SKIP_QUICK_START)
        rust_preview.run(binary, directory, [DOWN, DOWN, CONFIRM, DOWN, CONFIRM])
        (directory / 'retained.bin').unlink(missing_ok=True)
        preview_driver.write_conf(directory, {'add-books.battery': 15})
        preview_driver.set_clock(directory, False, (2026, 10, 10, 21, 35))
        # Home -> empty Books -> Add books -> Start.
        reason, keys = rust_preview.boot(binary, directory, [CONFIRM] * 3, 'power-on')
        if reason != 'restart' or keys:
            return 'Start did not enter Add books with the saved clock format'
        (directory / 'fixture.conf').write_text('telemetry=sample\n')
        log = directory / 'serial.log'
        log.unlink()
        with patch.dict(os.environ, NEWT_PREVIEW_ADD_BOOKS='between'):
            rust_preview.boot(binary, directory, [], 'software')
        if not any(line.startswith('CLOCK reason=boot ') and 'valid=1' in line and 'format=12h' in line
                   for line in log.read_text().splitlines()):
            return 'Add books did not start the clock with the saved format'
        if not (root / 'Books/The Small Lantern.epub').is_file() or not (root / 'Incoming').is_dir():
            return 'Add books did not publish the transfer on the new card'

        rust_preview.run(binary, directory, [CONFIRM])
        if not (root / 'Covers/The Small Lantern.epub.nlc').is_file():
            return 'Books did not prepare the cover'
        reading = [CONFIRM, CONFIRM, preview_driver.WAIT_MINUTE, preview_driver.RIGHT,
                   preview_driver.WAIT_MINUTE, preview_driver.POWER]
        _, sleep = rust_preview.run(binary, directory, reading)
        pages = [line for line in sleep.splitlines() if line.startswith('Reader page:')]
        if len(pages) < 2 or pages[-1] == pages[0] or 'progress-ready=1, storage-warning=0' not in sleep:
            return 'Reading did not save the turned page'
        if not any((root / 'Stats').glob('sd*.nrs')) or not any((root / 'Cache/Pages').glob('*.FBP')):
            return 'Reading did not save statistics and page cache'
        (directory / 'retained.bin').unlink(missing_ok=True)
        _, cold = rust_preview.run(binary, directory, [])
        if pages[-1] not in cold.splitlines() or 'format=12h' not in cold:
            return 'cold Reading lost the page or clock choice'
        if (root / 'Update').exists():
            return 'setup or Reading created Update'


def add_books_panel_off_before_restart(binary):
    # B/W pages leave the booster on, so each Add books restart deep-sleeps the
    # panel first, even when the sleep fails or the radio will not stop.
    visits = (('charge', None, {'add-books.battery': 14, 'add-books.charging': 'on'}),
              ('sleep fails', None, {'add-books.battery': 14, 'add-books.charging': 'on', 'panel.sleep': 'io'}),
              ('radio stuck on close', 'idle', {'add-books.radio': 'stuck'}),
              ('radio stuck on open', 'failed', {'add-books.radio': 'stuck'}))
    for name, scenario, conf in visits:
        with tempfile.TemporaryDirectory() as scratch:
            directory = Path(scratch)
            options = preview_driver.parse(['--screen', 'library', '--library-fixture', 'empty'])
            preview_driver.world(binary, directory, options)
            preview_driver.write_conf(directory, {'add-books.battery': 15})
            reason, keys = rust_preview.boot(binary, directory, [*options['keys'], CONFIRM, CONFIRM], 'power-on')
            if reason != 'restart' or keys:
                return f'{name}: Start did not enter Add books'
            # A powered visit reads the default battery; `next` freezes while one is set.
            conf_path = directory / 'fixture.conf'
            conf_path.write_text(''.join(f'{line}\n' for line in conf_path.read_text().splitlines()
                                         if not line.startswith('add-books.battery=')))
            preview_driver.write_conf(directory, {**conf, 'card.trace': 'panel', 'card.trace.panel': '1'})
            previous_env = os.environ.pop('NEWT_PREVIEW_ADD_BOOKS', None)
            if scenario:
                os.environ['NEWT_PREVIEW_ADD_BOOKS'] = scenario
            try:
                reason, _ = rust_preview.boot(binary, directory, [], 'software')
            except RuntimeError as error:
                return f'{name}: Add books did not restart: {error}'
            finally:
                os.environ.pop('NEWT_PREVIEW_ADD_BOOKS', None)
                if previous_env is not None:
                    os.environ['NEWT_PREVIEW_ADD_BOOKS'] = previous_env
            trace = directory / 'card-trace.txt'
            panel = [line.split()[0] for line in trace.read_text().splitlines()] if trace.exists() else []
            if reason != 'restart' or panel[-1:] != ['sleep']:
                return f'{name}: Add books ended {reason} with panel work {panel[-3:]}, not a panel sleep then restart'
            rust_preview.boot(binary, directory, [], 'software')
            if 'screen=6' not in (directory / 'receipt.txt').read_text().split():
                return f'{name}: the restart did not return to Books'


def _add_books_confirm_visit(binary, conf):
    """Boot Add books' Stop-prompt script under `conf`. Returns how the visit
    ended, the keys left, its world directory and the scratch that owns it."""
    scratch = tempfile.TemporaryDirectory()
    directory = Path(scratch.name)
    options = preview_driver.parse(['--screen', 'library', '--library-fixture', 'empty'])
    preview_driver.world(binary, directory, options)
    preview_driver.write_conf(directory, {'add-books.battery': 15, 'card.trace': 'panel',
                                          'card.trace.panel': 1, 'card.trace.time': 1, **conf})
    previous_env = os.environ.get('NEWT_PREVIEW_ADD_BOOKS')
    os.environ['NEWT_PREVIEW_ADD_BOOKS'] = 'confirm'
    try:
        reason, keys = rust_preview.boot(binary, directory, [*options['keys'], CONFIRM, CONFIRM], 'power-on')
        if reason != 'restart' or keys:
            raise RuntimeError(f'Start did not enter Add books for {conf}')
        reason, keys = rust_preview.boot(binary, directory, [], 'software')
    finally:
        if previous_env is None:
            os.environ.pop('NEWT_PREVIEW_ADD_BOOKS', None)
        else:
            os.environ['NEWT_PREVIEW_ADD_BOOKS'] = previous_env
    return reason, keys, directory, scratch


def add_books_queued_confirm(binary):
    # A Stop-confirmation press queued during sync/read-back/admission must be
    # honored immediately before rename rather than dropped into the idle wait.
    # Pressed twice, the second press is left for Results, which restarts at once.
    # A book that fails never meets the save gate: Back cancels the prompt, the
    # next Back leaves, and Confirm is left for Results.
    for name, conf, expect_added, expect_reply in (
            ('Stop', {'add-books.confirm-key': 1}, False, '"interrupted"'),
            ('Stop, Stop', {'add-books.confirm-key': 1, 'add-books.sync-keys': '11'}, False, '"interrupted"'),
            ('a failing book, Back, Back, Stop',
             {'add-books.confirm-key': 1, 'add-books.sync-keys': '001', 'add-books.invalid': 1}, False, '"why"'),
            ('Back', {'add-books.confirm-key': 0}, True, '"added"')):
        reason, keys, directory, scratch = _add_books_confirm_visit(binary, conf)
        with scratch:
            if reason != 'restart' or keys:
                return f'{name}: Add books did not exit cleanly: {reason}'
            book = directory / 'card/Newt/Books/The Small Lantern.epub'
            if book.exists() != expect_added:
                return f'{name}: book exists={book.exists()}, expected {expect_added}'
            http_log = (directory / 'http.txt').read_text() if (directory / 'http.txt').exists() else ''
            if expect_reply not in http_log:
                return f'{name}: expected {expect_reply} in http.txt, got {http_log!r}'
            ms_file = directory / 'add-books-confirm-ms.txt'
            elapsed = int(ms_file.read_text().strip()) if ms_file.exists() else 999999
            if elapsed >= 60000:
                return f'{name}: stalled until idle ({elapsed} ms)'
            slept = [int(line.split()[0]) for line in (directory / 'card-trace.txt').read_text().splitlines()
                     if line.split()[1:2] == ['sleep']]
            if 'add-books.sync-keys' in conf and (not slept or slept[-1] - elapsed >= 5000):
                return f'{name}: left Results no press ({slept[-1:]} after {elapsed} ms)'


def add_books_back_cancels_stop_after_book(binary):
    # With the prompt up as a book fails, Back alone only cancels Stop: the
    # visit stays open on Join, waiting, and never closes.
    reason, _, directory, scratch = _add_books_confirm_visit(
        binary, {'add-books.confirm-key': 1, 'add-books.sync-keys': '0', 'add-books.invalid': 1})
    with scratch:
        if reason != 'idle' or (directory / 'add-books-confirm-ms.txt').exists():
            return f'Back on the prompt as a book failed ended the visit ({reason}); it should only cancel Stop'
        if 'why' not in (directory / 'http.txt').read_text():
            return 'the failing book was not refused'


def _add_books_visit(binary, plan):
    epub = (ROOT / 'tests/fixtures/the-small-lantern.epub').read_bytes()
    with tempfile.TemporaryDirectory() as scratch:
        directory = Path(scratch)
        options = preview_driver.parse(['--screen', 'library', '--library-fixture', 'empty'])
        preview_driver.world(binary, directory, options)
        preview_driver.write_conf(directory, {'add-books.battery': 15})
        reason, keys = rust_preview.boot(binary, directory, [*options['keys'], CONFIRM, CONFIRM], 'power-on')
        if reason != 'restart' or keys:
            raise RuntimeError('Start did not enter Add books')
        (directory / 'script.txt').write_text('')
        (directory / 'boot.txt').write_text('software\n')
        env = {**os.environ, 'NEWT_PREVIEW_DIR': str(directory), 'NEWT_PREVIEW_ADD_BOOKS': 'http'}
        with subprocess.Popen([binary], cwd=ROOT, env=env) as firmware:
            try:
                port_file = directory / 'add-books-port.txt'
                for _ in range(300):
                    if port_file.exists() and port_file.stat().st_size:
                        break
                    if firmware.poll() is not None:
                        raise RuntimeError('Add books preview exited before opening HTTP')
                    time.sleep(.02)
                port = int(port_file.read_text().strip())

                def post(path, body, extra=None):
                    conn = http.client.HTTPConnection('127.0.0.1', port, timeout=10)
                    headers = {
                        'Host': '192.168.4.1',
                        'Origin': 'http://192.168.4.1',
                        'X-Newt-Session': token,
                        **(extra or {}),
                    }
                    conn.request('POST', path, body=body, headers=headers)
                    resp = conn.getresponse()
                    data = resp.read()
                    conn.close()
                    return resp.status, json.loads(data)

                conn = http.client.HTTPConnection('127.0.0.1', port, timeout=10)
                conn.request('GET', '/', headers={'Host': '192.168.4.1'})
                page = conn.getresponse().read().decode('utf-8')
                conn.close()
                match = re.search(r'name="newt-session" content="([0-9a-f]{32})"', page)
                if not match:
                    raise RuntimeError('missing session token in Add books page')
                token = match.group(1)

                for kind, name in plan:
                    body = b'not-a-valid-epub' if kind == 'invalid' else epub
                    _, pre = post('/books/names', name.encode('utf-8'), {'X-Newt-Size': str(len(body))})
                    attempt_id = pre.get('id')
                    if not attempt_id:
                        continue
                    if kind == 'interrupt':
                        raw = (
                            f'POST /books/{attempt_id} HTTP/1.1\r\n'
                            f'Host: 192.168.4.1\r\n'
                            f'Origin: http://192.168.4.1\r\n'
                            f'X-Newt-Session: {token}\r\n'
                            f'Content-Length: {len(body)}\r\n\r\n'
                        ).encode('ascii') + body[:64]
                        with socket.create_connection(('127.0.0.1', port), timeout=10) as sock:
                            sock.sendall(raw)
                    else:
                        post(f'/books/{attempt_id}', body)
                (directory / 'add-books-done').touch()
                if firmware.wait(timeout=10) != 75:
                    raise RuntimeError('Add books preview did not restart after Done')
            finally:
                if firmware.poll() is None:
                    firmware.terminate()
                    firmware.wait(timeout=5)
        return (directory / 'frame.pbm').read_bytes().split(b'\n', 2)[2]


def add_books_results_summary(binary):
    seven = [('ok', f'book-{i}.epub') for i in range(1, 8)]
    frame_added = _add_books_visit(binary, seven)
    frame_mixed = _add_books_visit(binary, [*seven, ('invalid', 'broken.epub')])
    frame_retries = _add_books_visit(binary, [
        *seven[:3],
        ('interrupt', 'book-4.epub'),
        ('ok', 'book-4.epub'),
        ('ok', 'book-1.epub'),  # same-visit duplicate -> AlreadyOnNewt
        *seven[4:],
        ('invalid', 'broken.epub'),
    ])
    # Retried interrupted sends and same-visit duplicates must not inflate the
    # Done screen counts or overflow line.
    if frame_retries != frame_mixed:
        return 'retried or duplicate attempts changed the Done screen summary'
    # The Added 7 list and its "and 1 more" line must stay identical whether or
    # not a later Not added group exists (never counting other groups in "and N more").
    if frame_mixed[128 * 66:372 * 66] != frame_added[128 * 66:372 * 66]:
        return 'other groups changed the Added section or its overflow count'
    # A later Not added group must still be drawn below Added 7 + "and 1 more".
    def interior(frame, top, bottom):
        return b''.join(frame[row * 66 + 4:row * 66 + 62] for row in range(top, bottom))
    if not any(interior(frame_mixed, 380, 520)) or any(interior(frame_added, 380, 520)):
        return 'Not added group was not drawn below an overflowing Added list'


def add_books_one_device_note(binary):
    # Verify "One device at a time." renders cleanly inside the Join screen's
    # QR-sideband region (x=241..502, y=378..435) in both initial (join) and
    # between-transfers (between) states, with clean white margins above and below.
    def rect_has_ink(frame, left_byte, right_byte, top, bottom):
        return any(
            frame[row * 66 + col]
            for row in range(top, bottom)
            for col in range(left_byte, right_byte)
        )
    frames = {}
    for scenario in ('join', 'between'):
        with tempfile.TemporaryDirectory() as scratch:
            directory = Path(scratch)
            options = preview_driver.parse(['--screen', 'library', '--library-fixture', 'empty'])
            preview_driver.world(binary, directory, options)
            preview_driver.write_conf(directory, {'add-books.battery': 15})
            reason, keys = rust_preview.boot(binary, directory, [*options['keys'], CONFIRM, CONFIRM], 'power-on')
            if reason != 'restart' or keys:
                return f'Start did not enter Add books for {scenario}'
            # Remove add-books.battery so `between` receives one book before freezing on Added so far: 1.
            conf_path = directory / 'fixture.conf'
            conf_path.write_text(''.join(
                f'{line}\n' for line in conf_path.read_text().splitlines()
                if not line.startswith('add-books.battery=')
            ))
            previous_env = os.environ.get('NEWT_PREVIEW_ADD_BOOKS')
            os.environ['NEWT_PREVIEW_ADD_BOOKS'] = scenario
            try:
                rust_preview.boot(binary, directory, [], 'software')
            finally:
                if previous_env is None:
                    os.environ.pop('NEWT_PREVIEW_ADD_BOOKS', None)
                else:
                    os.environ['NEWT_PREVIEW_ADD_BOOKS'] = previous_env
            frame = (directory / 'frame.pbm').read_bytes().split(b'\n', 2)[2]
            frames[scenario] = frame
            # x=241..502 -> byte columns 31..62 (248..496 px, strictly right of QR)
            if not rect_has_ink(frame, 31, 62, 378, 435):
                return f'{scenario}: one-device note missing in QR-sideband region'
            if rect_has_ink(frame, 31, 62, 362, 376):
                return f'{scenario}: one-device note collided with Scan caption above'
            if rect_has_ink(frame, 31, 62, 436, 445):
                return f'{scenario}: one-device note collided with Password heading below'
    # Confirm join (added == 0) and between (added == 1) actually rendered distinct states.
    if frames['join'][650 * 66:720 * 66] == frames['between'][650 * 66:720 * 66]:
        return 'between state did not render the Added-so-far footer'


def add_books_failed_results_has_no_buttons(binary):
    # When Add books fails to open its Wi-Fi network, firmware delays and
    # auto-restarts without polling buttons; the bottom 44px rail stays blank.
    with tempfile.TemporaryDirectory() as scratch:
        directory = Path(scratch)
        options = preview_driver.parse(['--screen', 'library', '--library-fixture', 'empty'])
        preview_driver.world(binary, directory, options)
        preview_driver.write_conf(directory, {'add-books.battery': 15})
        reason, keys = rust_preview.boot(binary, directory, [*options['keys'], CONFIRM, CONFIRM], 'power-on')
        if reason != 'restart' or keys:
            return 'Start did not enter Add books for failed results'
        conf_path = directory / 'fixture.conf'
        conf_path.write_text(''.join(
            f'{line}\n' for line in conf_path.read_text().splitlines()
            if not line.startswith('add-books.battery=')
        ))
        previous_env = os.environ.get('NEWT_PREVIEW_ADD_BOOKS')
        os.environ['NEWT_PREVIEW_ADD_BOOKS'] = 'failed'
        try:
            rust_preview.boot(binary, directory, [], 'software')
        finally:
            if previous_env is None:
                os.environ.pop('NEWT_PREVIEW_ADD_BOOKS', None)
            else:
                os.environ['NEWT_PREVIEW_ADD_BOOKS'] = previous_env
        frame = (directory / 'frame.pbm').read_bytes().split(b'\n', 2)[2]
        if any(frame[748 * 66:]):
            return 'failed Add books result screen drew a button on the auto-restarting rail'


# (case, generated firmware file, exact text, replacement)
CASES = [
    (download_on_empty_card, 'update_download.rs',
     '!ensure(c"/newt-sd/Newt") || !ensure(DIRECTORY)', '!ensure(DIRECTORY)'),
    (add_books_failed_results_has_no_buttons, 'add_books/screens.rs',
     'Self::Finishing(_) | Self::NoNetwork => SystemButtons::none(),',
     'Self::Finishing(_) | Self::NoNetwork => SystemButtons::confirm_only(b"Books"),'),
    (add_books_one_device_note, 'add_books/screens.rs',
     'c.paragraph(LEFT + 215, PAGE_BODY_TOP + 252, Some(b"One device at a time."), 18, WIDTH - 215, PAGE_BODY_TOP + 309);', ''),
    (add_books_results_summary, 'add_books/screens.rs',
     'let more = summary_overflow(count, group_shown);',
     'let more = attempts.iter().filter(|attempt| attempt.result.is_some()).count().saturating_sub(group_shown);'),
    (add_books_queued_confirm, 'add_books.rs',
     'if self.idle() { self.exit = true; return false; }\n'
     '                if self.drain_confirm_buttons(attempt, position, total, added) { return false; }',
     'if self.idle() { self.exit = true; return false; }\n'
     '                match self.next_action() {\n'
     '                    Some(newt_core::app::Action::Back | newt_core::app::Action::Sleep) => self.confirming = true,\n'
     '                    _ => {}\n'
     '                }\n'
     '                if self.confirming { self.show_receiving(attempt, position, total, added); }'),
    (add_books_queued_confirm, 'add_books.rs',
     'let stopped = panel.exit || panel.idle() || panel.reader_leaves(false);',
     'let stopped = panel.idle() || panel.reader_leaves(false);'),
    (add_books_queued_confirm, 'add_books.rs',
     '(false, Action::Back | Action::Sleep) if !stoppable => { self.exit = true; return true; }', ''),
    (add_books_back_cancels_stop_after_book, 'add_books.rs',
     '(false, Action::Back | Action::Sleep) if !stoppable =>', '(_, Action::Back | Action::Sleep) if !stoppable =>'),
    (add_books_panel_off_before_restart, 'add_books/visit.rs', '    let _ = board.panel_sleep();\n', ''),
    (add_books_panel_off_before_restart, 'add_books/visit.rs',
     '    let _ = board.panel_sleep();\n', '    if board.panel_sleep().is_err() { crate::app_power::stop(); }\n'),
    (add_books_panel_off_before_restart, 'add_books/visit.rs',
     'if network.close().is_err() { restart(panel.home_requested(), &mut panel.ui.bus.board) }', 'let _ = network.close();'),
    (add_books_panel_off_before_restart, 'add_books/visit.rs',
     'let Ok(session) = session else { restart(false, &mut ui.bus.board) };', 'let session = session.unwrap_or(None);'),
    (fresh_card, *NO_DURABLE_RESTORE),
    (fresh_card, 'add_books/visit.rs',
     'state.restore_clock(&mut ui.bus.board, &mut ui.clock);', 'let _ = state;'),
    (add_books_battery_floor, 'add_books/visit.rs',
     'let powered = healthy && power_ready(&mut ui.bus.board.hardware_reader());',
     'let powered = healthy;'),
    (official_return_refusals, 'update_mode.rs',
     'let channel = ui.clock.test_builds();',
     'let channel = newt_core::update_online::TestBuilds::Off;'),
    (official_return, 'update_mode.rs',
     '.map(update::ReturnOffer::Offered).unwrap_or_default();',
     '.map(|_| update::ReturnOffer::None).unwrap_or_default();'),
    (official_return, 'update_mode.rs',
     'let mut intent = update::dispatch_update(view, action, side, &Wipe);',
     'let mut intent = update::dispatch_update(view, action, side, &Wipe); '
     'if view.page == update::UpdatePage::Confirm { '
     'intent = update::dispatch_update(view, action, side, &Wipe); }'),
    (official_return_refusals, 'update_download/official_return.rs',
     'self.0.sync_raw(fd).ok()', 'Some(())'),
    (check_after_save, 'update_mode.rs',
     'if changed.is_ok() { intent = update::check_after_save(view); }', ''),
    (resumes_quick_start, 'home_startup.rs', 'if !resume.show { return false; }', 'return false;'),
    (save_outcomes, 'update_runtime.rs', '    view.commit = report.record;\n', ''),
    (cancel_or_finish, 'home_startup.rs',
     'Load::Loaded(sealed) if sealed.network)', 'Load::Loaded(sealed) if sealed.network && false)'),
    (switch_notice, 'firmware_switch.rs',
     'board.with_image_partitions(false, |parts| locate(parts, name).is_some())', '{ let _ = (board, name); false }'),
    # Update mode no longer restores the card's choices at its boot.
    (test_builds, 'update_state.rs',
     '|store| { clock.restore_preferences(store); !store.reading_state_unavailable() })',
     '|store| { let _ = &clock; !store.reading_state_unavailable() })'),
    (test_builds_unconfirmed, 'device_lifecycle.rs',
     '{SettingsNotice::None}else{SettingsNotice::TestBuildsSaveFailed}', '{SettingsNotice::None}else{SettingsNotice::None}'),
    # A failed card save still publishes the attempted choice, while the page
    # keeps its unconfirmed notice: the clock also commits it to a store that
    # always saves, which publishes it.
    (test_builds_unconfirmed, 'home_startup.rs',
     'Self::TestBuilds(choice) => clock.commit_test_builds(store, choice),',
     'Self::TestBuilds(choice) => { use newt_core::durable::{BlobRead, DurableWrite, StorageOpen}; '
     'struct Saves([u8; 128], usize); impl Backend for Saves { '
     'fn begin(&mut self, _: &str, _: bool) -> StorageOpen { StorageOpen::Opened } '
     'fn end(&mut self) {} fn readback_durable(&self) -> bool { true } '
     'fn read_blob(&mut self, _: &str, out: &mut [u8]) -> BlobRead { if self.1 == 0 { return BlobRead::Missing; } '
     'out[..self.1].copy_from_slice(&self.0[..self.1]); BlobRead::Present(self.1) } '
     'fn put_bytes(&mut self, _: DurableWrite, _: &str, bytes: &[u8]) -> usize { '
     'self.0[..bytes.len()].copy_from_slice(bytes); self.1 = bytes.len(); bytes.len() } } '
     'let c = clock.commit_test_builds(store, choice); '
     'if c != Commit::Saved { let _ = clock.commit_test_builds(&mut Saves([0; 128], 0), choice); } c }'),
]


def main():
    # The gate passes its one preview build; controls relink from it.
    binary = rust_preview.FIRMWARE if len(sys.argv) == 2 else rust_preview.build()
    flows = [*dict.fromkeys(case for case, *_ in CASES), x3_pointer_refusals, other_firmware_labels, blocked_update_folder]
    for case in flows:
        problem = case(binary)
        assert problem is None, f'{case.__name__}: {problem}'
    if not negative_controls(__file__):
        print(f'PASS: {len(flows)} update, Wi-Fi, switch and test-build flows run the firmware (controls not in this tier)')
        return
    built = {}
    for case, name, old, new in CASES:
        key = (name, old, new)
        control = built.get(key)
        if control is None:
            control = built[key] = rust_preview.control([key], optimize=False)
        assert case(control) is not None, f'{case.__name__}: passes with {name} changed'
    print(f'PASS: {len(flows)} update, Wi-Fi, switch and test-build flows run the firmware; each of {len(CASES)} controls fails')


if __name__ == '__main__':
    main()
