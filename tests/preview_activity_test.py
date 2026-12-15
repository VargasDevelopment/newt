#!/usr/bin/env python3
"""Report reading days runs the firmware: Quick Start's default-No answer,
Settings' switch, radio-on secret provisioning during Update checks,
read-day marks, and the Update check's POST to /activity/v1.

Each case drives the preview (the real firmware over host fakes) and reads
what it left behind: the newt_act NVS record, the POSTs the HTTPS fake saw
(http-posts) and the serial log. Every process run is a cold boot: RAM is
gone, so the answer can only come back from NVS. Safeguard cases have
negative controls that change one firmware line in a generated copy.

These are host facts only. They say nothing about the X3's radio or flash.
"""
from pathlib import Path
import shutil
import sys
import tempfile
import zlib

ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / 'tools'), str(ROOT / 'rust/host/preview'), str(ROOT / 'tests')]
import rust_preview  # noqa: E402
from gate_tier import negative_controls  # noqa: E402
import preview_driver  # noqa: E402
from preview_update_test import check_result  # noqa: E402
import update_fixtures  # noqa: E402

BACK, CONFIRM, RIGHT, UP, DOWN, QUEUED = 0, 1, 3, 4, 5, 8
UNSET, NO, YES = 0, 1, 2
LATEST = 4  # OnlineCheck::Latest::diagnostic_code()
# A new card's Quick Start: Start, keep Portrait, skip the time zone and
# Wi-Fi, Books' Next, then Report reading days (No is focused by default) and Done.
QUICK_START_NO = [CONFIRM, CONFIRM, DOWN, CONFIRM, DOWN, CONFIRM, CONFIRM, CONFIRM, CONFIRM]
QUICK_START_YES = [CONFIRM, CONFIRM, DOWN, CONFIRM, DOWN, CONFIRM, CONFIRM, UP, CONFIRM, CONFIRM]
# From Home: Settings, then a row of its list.
def settings_row(row):
    return [DOWN, DOWN, CONFIRM, *[DOWN] * row]
UPDATE_ROW, SHARE_ROW = 6, 10
SWITCH_SHARE = [*settings_row(SHARE_ROW), CONFIRM]
# Update restarts into update mode and Select checks. The next run is a
# power-on, so it starts at Home again.
CHECK = [*settings_row(UPDATE_ROW), CONFIRM, CONFIRM]
# Books, the first book, two page turns, Back: a saved reading position.
READ = [CONFIRM, CONFIRM, RIGHT, RIGHT, BACK]
# Books and the first book, left open: the next power-on resumes inside it.
OPEN = [CONFIRM, CONFIRM, RIGHT]
# The check-latest fixture's Date is Fri, 20 Nov 2026 12:00 GMT.
SERVER_DAY, LATER_DAY = (2026, 11, 20), (2026, 11, 25)
ACTIVITY = update_fixtures.http_name('https://readnewt.com/activity/v1')
# Deterministic first draw from fakes/radio.c::newt_wifi_radio_draw (drawn=0).
EXPECTED_RADIO_SECRET = bytes((0x5a + 7 * i) & 0xff for i in range(16))


def world(directory, binary, quick_start=None):
    """A card whose check finds the running build over a saved open network.
    With `quick_start` the card is new: those presses answer Quick Start
    before the network is saved (the card holds the network list)."""
    update_fixtures.write(directory, update='check-latest', run=lambda keys: None)
    if quick_start is not None:
        shutil.rmtree(directory / 'card/Newt')
        clock(directory)
        rust_preview.run(binary, directory, quick_start)
    rust_preview.run(binary, directory, update_fixtures.save_open_network())


def add_books(directory):
    preview_driver.library('healthy', directory / 'card')


def clock(directory, day=SERVER_DAY):
    preview_driver.set_clock(directory, False, (*day, 10, 0))


def conf(directory, **values):
    with (directory / 'fixture.conf').open('a') as file:
        file.writelines(f'{key}={value}\n' for key, value in values.items())


def answer(directory, status):
    (directory / 'http' / ACTIVITY).write_bytes(f'{status}\n\n'.encode())


def peers(directory):
    """Both newt_act peers that pass their CRC: [(sequence, consent, secret, pending)]."""
    found = []
    for key in 'ab':
        path = directory / 'nvs/newt_act' / key
        data = path.read_bytes() if path.exists() else b''
        if len(data) == 64 and data[:4] == b'NWAC' and int.from_bytes(data[60:], 'little') == zlib.crc32(data[:60]):
            found.append((int.from_bytes(data[8:12], 'little'), data[12], data[28:44],
                          int.from_bytes(data[16:20], 'little')))
    return sorted(found)


def current(directory):
    """(consent, secret, pending) of the newest peer, or None."""
    found = peers(directory)
    return found[-1][1:] if found else None


def posts(directory):
    path = directory / 'http-posts'
    return path.read_bytes().splitlines() if path.exists() else []


def checks(log):
    return log.count('Newt update online: result')


def pending_world(directory, binary):
    """Opted-in Yes device with a pending all-zero secret and one read day."""
    world(directory, binary, QUICK_START_YES)
    add_books(directory)
    clock(directory)
    rust_preview.run(binary, directory, READ)


def off_check_frame(binary):
    """Final Update screen for a clean Latest check with reporting disabled."""
    with tempfile.TemporaryDirectory() as scratch:
        d = Path(scratch)
        world(d, binary, QUICK_START_NO)
        clock(d)
        _, log = rust_preview.run(binary, d, CHECK)
        assert check_result(log) == LATEST, f'baseline Off check was not Latest: {log}'
        return (d / 'frame.pbm').read_bytes()


# Each case returns None when the firmware behaved, else what went wrong.
def quick_start_no_by_default_is_kept(binary):
    """Unanswered Quick Start focuses No by default; confirming saves No with
    no secret, and reading/checking send nothing."""
    with tempfile.TemporaryDirectory() as scratch:
        d = Path(scratch)
        world(d, binary, QUICK_START_NO)
        if any(consent != NO or secret != bytes(16) for _, consent, secret, _ in peers(d)) or not peers(d):
            return f'Quick Start default focus did not save No: {peers(d)}'
        add_books(d)
        clock(d)
        answer(d, 204)
        _, log = rust_preview.run(binary, d, [*READ, *CHECK])
        if checks(log) != 1 or posts(d) or 'Newt activity' in log:
            return f'a device that accepted default No reported: {posts(d)}'
    return None


def yes_opt_in_provisions_on_check_and_reports_once(binary):
    """Explicit Yes saves pending all-zero secret radio-off; pending days
    survive cold boots, first Wi-Fi update check commits a hardware-entropy
    secret before POSTing, and retries reuse that exact secret."""
    with tempfile.TemporaryDirectory() as scratch:
        d = Path(scratch)
        world(d, binary, QUICK_START_YES)
        saved = current(d)
        if not saved or saved[0] != YES or saved[1] != bytes(16):
            return f'Quick Start Yes did not save Yes with pending secret: {saved}'
        add_books(d)
        clock(d)
        rust_preview.run(binary, d, READ)
        pending_state = current(d)
        if not pending_state or pending_state[1] != bytes(16) or not pending_state[2]:
            return f'reading while secret is pending did not preserve day/pending secret: {pending_state}'
        # The RTC is gone too: only NVS brings Yes + pending days back, and Date dates the day.
        (d / 'clock.bin').unlink(missing_ok=True)
        answer(d, 500)
        _, log = rust_preview.run(binary, d, CHECK)
        entropy_lines = [line for line in log.splitlines() if line.startswith('Newt activity entropy:')]
        online_lines = [line for line in log.splitlines() if line.startswith('Newt update online:')]
        if check_result(log) != LATEST or not online_lines or 'fenced-opens 0, fenced-writes 0' not in online_lines[-1]:
            return f'first update check failed or violated flash fence: {log}'
        if len(entropy_lines) != 1 or 'error 0, off 1,' not in entropy_lines[0] or 'fenced-opens 0, fenced-writes 0' not in entropy_lines[0]:
            return f'first check entropy draw failed or violated flash fence: {entropy_lines}'
        if 'Newt activity: secret 1' not in log or len(posts(d)) != 1:
            return f'first check did not commit secret then POST: {len(posts(d))} POSTs {log}'
        after_500 = current(d)
        if not after_500 or after_500[1] != EXPECTED_RADIO_SECRET or not after_500[2]:
            return f'secret did not come from radio_draw or pending day lost: {after_500}'
        if b'"2026-11-20"' not in posts(d)[0] or 'Newt activity: saved' in log:
            return f'a 500 was taken as received: {posts(d)[0]!r}'
        answer(d, 204)
        _, log = rust_preview.run(binary, d, CHECK)
        if 'Newt activity: secret' in log:
            return 'second check re-provisioned an already-committed secret'
        if len(posts(d)) != 2 or posts(d)[1] != posts(d)[0] or 'Newt activity: saved 1' not in log:
            return f'retry after 500 did not reuse exact durable secret/tokens: {posts(d)}'
        if (current(d) or (0, b'', 0))[1] != after_500[1]:
            return 'secret changed across retry'
        _, log = rust_preview.run(binary, d, CHECK)
        if checks(log) != 1 or len(posts(d)) != 2:
            return f'a second check the same day sent again: {len(posts(d))} POSTs'
    return None


def secret_commit_failure_blocks_post_and_keeps_pending_days(binary):
    """If committing the newly drawn secret fails during the first Update check
    (either refused write or unconfirmed commit), 0 POSTs leave the device,
    pending days stay intact, the Update check still succeeds with Latest and
    an identical Update screen, and the next Update check sends the day."""
    baseline_frame = off_check_frame(binary)
    # Case 1: write refused before landing — secret stays pending and recovers on next check.
    with tempfile.TemporaryDirectory() as scratch:
        d = Path(scratch)
        pending_world(d, binary)
        answer(d, 204)
        conf(d, **{'store.refuse': 'nvs-set:newt_act$', 'store.refuse.once': 1})
        _, log = rust_preview.run(binary, d, CHECK)
        if check_result(log) != LATEST or 'Newt activity: secret 0' not in log:
            return f'refused secret write broke check or did not log failure: {log}'
        if (d / 'frame.pbm').read_bytes() != baseline_frame:
            return 'refused secret write altered the final Update screen'
        if posts(d):
            return f'POST left the device after refused secret write: {posts(d)}'
        still_pending = current(d)
        if not still_pending or still_pending[0] != YES or still_pending[1] != bytes(16) or not still_pending[2]:
            return f'refused secret write lost pending state: {still_pending}'
        (d / 'fixture.conf').unlink(missing_ok=True)
        _, log = rust_preview.run(binary, d, CHECK)
        if check_result(log) != LATEST or 'Newt activity: secret 1' not in log or 'Newt activity: saved 1' not in log:
            return f'next check after refused write did not recover: {log}'
        if len(posts(d)) != 1 or b'"2026-11-20"' not in posts(d)[0]:
            return f'preserved pending day was not sent on recovery check: {posts(d)}'
    # Case 2: bytes landed on disk, commit unconfirmed — must NOT POST on that check.
    with tempfile.TemporaryDirectory() as scratch:
        d = Path(scratch)
        pending_world(d, binary)
        answer(d, 204)
        conf(d, **{'store.drop': 'nvs-commit:newt_act$', 'store.drop.once': 1})
        _, log = rust_preview.run(binary, d, CHECK)
        if check_result(log) != LATEST or 'Newt activity: secret 0' not in log:
            return f'unconfirmed secret commit broke check or did not log failure: {log}'
        if (d / 'frame.pbm').read_bytes() != baseline_frame:
            return 'unconfirmed secret commit altered the final Update screen'
        if posts(d):
            return f'POST left the device after unconfirmed secret commit: {posts(d)}'
        (d / 'fixture.conf').unlink(missing_ok=True)
        _, log = rust_preview.run(binary, d, CHECK)
        if check_result(log) != LATEST or 'Newt activity: saved 1' not in log or len(posts(d)) != 1:
            return f'next check after unconfirmed commit did not send preserved day: {log}'
    return None


def zero_radio_draw_blocks_post_and_keeps_pending_days(binary):
    """An all-zero RNG draw must never commit or POST; pending days stay intact
    and the Update check still finishes cleanly as Latest."""
    baseline_frame = off_check_frame(binary)
    with tempfile.TemporaryDirectory() as scratch:
        d = Path(scratch)
        pending_world(d, binary)
        answer(d, 204)
        conf(d, **{'wifi.radio-draw-zero': 1})
        _, log = rust_preview.run(binary, d, CHECK)
        if check_result(log) != LATEST or posts(d) or 'Newt activity: secret' in log:
            return f'all-zero radio draw provisioned, POSTed, or broke check: {posts(d)} {log}'
        if (d / 'frame.pbm').read_bytes() != baseline_frame:
            return 'all-zero radio draw altered the final Update screen'
        still_pending = current(d)
        if not still_pending or still_pending[1] != bytes(16) or not still_pending[2]:
            return f'all-zero radio draw lost pending state: {still_pending}'
    return None


def radio_start_failure_keeps_update_working(binary):
    """If the entropy radio start fails once, 0 POSTs leave, pending days stay
    intact, and the normal Update check still joins and finishes as Latest."""
    baseline_frame = off_check_frame(binary)
    with tempfile.TemporaryDirectory() as scratch:
        d = Path(scratch)
        pending_world(d, binary)
        answer(d, 204)
        conf(d, **{'wifi.start-fail-once': 1})
        try:
            _, log = rust_preview.run(binary, d, CHECK)
        except RuntimeError as error:
            return f'failed entropy radio start aborted (e.g. radio_draw while radio off): {error}'
        if check_result(log) != LATEST or posts(d) or 'Newt activity: secret' in log:
            return f'failed entropy radio start broke check or POSTed: {posts(d)} {log}'
        if (d / 'frame.pbm').read_bytes() != baseline_frame:
            return 'failed entropy radio start altered the final Update screen'
        still_pending = current(d)
        if not still_pending or still_pending[1] != bytes(16) or not still_pending[2]:
            return f'failed entropy radio start lost pending state: {still_pending}'
    return None


def entropy_deinit_failure_restarts_without_writing(binary):
    """If the entropy draw's deinit fails, the flash fence stays up and update
    mode restarts cleanly without writing NVS or POSTing."""
    with tempfile.TemporaryDirectory() as scratch:
        d = Path(scratch)
        pending_world(d, binary)
        answer(d, 204)
        conf(d, **{'wifi.deinit-fail-once': 1})
        _, log = rust_preview.run(binary, d, CHECK)
        entropy_lines = [line for line in log.splitlines() if line.startswith('Newt activity entropy:')]
        if len(entropy_lines) != 1 or 'error -1, off 0,' not in entropy_lines[0] or 'fenced-opens 0, fenced-writes 0' not in entropy_lines[0]:
            return f'failed entropy deinit did not log off=0 with clean fence: {entropy_lines} {log}'
        if 'Newt restarting into Newt' not in log or 'Newt activity: secret' in log or posts(d):
            return f'failed entropy deinit did not restart or touched NVS/POST while fenced: {posts(d)} {log}'
        still_pending = current(d)
        if not still_pending or still_pending[1] != bytes(16) or not still_pending[2]:
            return f'failed entropy deinit lost pending state: {still_pending}'
    return None


def no_network_pending_skips_radio_draw(binary):
    """When Online::check has no saved network, a PendingSecret device must not
    start the radio for an entropy draw or commit a secret."""
    with tempfile.TemporaryDirectory() as scratch:
        d = Path(scratch)
        pending_world(d, binary)
        answer(d, 204)
        # First restore (update_mode startup) reads key (size + bytes); fail the
        # next key read inside Online::check so network.saved is false there.
        conf(d, **{'store.refuse': 'nvs-get:newt_wifi$', 'store.refuse.once': 1, 'store.refuse.skip': 2})
        _, log = rust_preview.run(binary, d, CHECK)
        if check_result(log) != 5:  # OnlineCheck::NoNetwork
            return f'expected OnlineCheck::NoNetwork (5): {log}'
        if 'Newt activity' in log or posts(d):
            return f'no-network check started radio draw or reported: {log}'
        still_pending = current(d)
        if not still_pending or still_pending[1] != bytes(16) or not still_pending[2]:
            return f'no-network check mutated pending state: {still_pending}'
    return None


def torn_204_is_not_received(binary):
    """A 204 whose header read failed keeps the day to send again."""
    with tempfile.TemporaryDirectory() as scratch:
        d = Path(scratch)
        world(d, binary, QUICK_START_YES)
        add_books(d)
        clock(d)
        rust_preview.run(binary, d, READ)
        answer(d, 204)
        conf(d, **{'http.post-headers-fail': 1})
        _, log = rust_preview.run(binary, d, CHECK)
        if len(posts(d)) != 1 or 'Newt activity: saved' in log or not (current(d) or (0, 0, 0))[2]:
            return f'a torn 204 was taken as received: {len(posts(d))} POSTs, {current(d)}'
    return None


def settings_revokes_while_pending(binary):
    """Settings' switch Yes -> No while the secret is still pending scrubs
    all pending days and persists explicit No across both A/B peers."""
    with tempfile.TemporaryDirectory() as scratch:
        d = Path(scratch)
        world(d, binary, QUICK_START_YES)
        add_books(d)
        clock(d)
        rust_preview.run(binary, d, READ)
        before = current(d)
        if not before or before[1] != bytes(16) or not before[2]:
            return f'expected pending secret and pending day before revoke: {before}'
        clock(d)
        rust_preview.run(binary, d, SWITCH_SHARE)
        found = peers(d)
        if len(found) != 2 or any(consent != NO or secret != bytes(16) or pending
                                  for _, consent, secret, pending in found):
            return f'Settings No while pending left state behind: {found}'
        answer(d, 204)
        _, log = rust_preview.run(binary, d, CHECK)
        if checks(log) != 1 or posts(d) or 'Newt activity' in log:
            return f'a pending-revoked device reported: {posts(d)}'
    return None


def settings_revokes_after_provision(binary):
    """Settings' switch Yes -> No after a secret was provisioned scrubs the
    secret and pending days from both A/B peers before reporting saved."""
    with tempfile.TemporaryDirectory() as scratch:
        d = Path(scratch)
        world(d, binary, QUICK_START_YES)
        add_books(d)
        clock(d)
        answer(d, 204)
        rust_preview.run(binary, d, [*READ, *CHECK])
        if (current(d) or (0, bytes(16), 0))[1] == bytes(16):
            return 'secret was not provisioned before revoke test'
        clock(d, (2026, 11, 21))
        rust_preview.run(binary, d, READ)
        rust_preview.run(binary, d, SWITCH_SHARE)
        found = peers(d)
        if len(found) != 2 or any(consent != NO or secret != bytes(16) or pending
                                  for _, consent, secret, pending in found):
            return f'Settings No left a secret or a pending day: {found}'
        _, log = rust_preview.run(binary, d, CHECK)
        if checks(log) != 1 or len(posts(d)) != 1:
            return f'a revoked device reported again: {posts(d)}'
    return None


def failed_revoke_retries_no(binary):
    """When No lands in one peer but not the other, Select retries No: it
    must not turn reporting back on because the row already reads No."""
    with tempfile.TemporaryDirectory() as scratch:
        d = Path(scratch)
        world(d, binary, QUICK_START_YES)
        # The first write (the newer peer's No) lands; the scrub of the old peer fails once.
        conf(d, **{'store.refuse': 'nvs-set:newt_act', 'store.refuse.once': 1, 'store.refuse.skip': 1})
        rust_preview.run(binary, d, [*SWITCH_SHARE, CONFIRM])
        found = peers(d)
        if len(found) != 2 or any(consent != NO or secret != bytes(16) for _, consent, secret, _ in found):
            return f'Select after a failed No did not finish the No: {found}'
    return None


def failed_enable_retries_yes(binary):
    """When Yes lands in NVS but commit fails (Unconfirmed), Select retries Yes:
    it must not read the landed Yes and toggle reporting back Off."""
    with tempfile.TemporaryDirectory() as scratch:
        d = Path(scratch)
        world(d, binary, QUICK_START_NO)
        conf(d, **{'store.drop': 'nvs-commit:newt_act$', 'store.drop.once': 1})
        rust_preview.run(binary, d, [*SWITCH_SHARE, CONFIRM])
        saved = current(d)
        if not saved or saved[0] != YES or saved[1] != bytes(16):
            return f'Select after an unconfirmed Yes did not keep pending Yes: {saved}'
    return None


def transient_read_failure_preserves_revocation(binary):
    """A one-shot NVS read failure on Switch must show a retry notice rather
    than treating unreadable storage as Unset and reporting Saved while Yes."""
    jump_to_share = [DOWN, DOWN, CONFIRM, *[k for _ in range(SHARE_ROW) for k in (QUEUED, DOWN)]]
    with tempfile.TemporaryDirectory() as scratch:
        plain_dir, fault_dir = Path(scratch) / 'plain', Path(scratch) / 'fault'
        plain_dir.mkdir()
        fault_dir.mkdir()
        world(plain_dir, binary, QUICK_START_YES)
        world(fault_dir, binary, QUICK_START_YES)
        rust_preview.run(binary, plain_dir, jump_to_share)
        plain_frame = (plain_dir / 'frame.pbm').read_bytes()
        conf(fault_dir, **{'store.refuse': 'nvs-get:newt_act$', 'store.refuse.once': 1})
        rust_preview.run(binary, fault_dir, [*jump_to_share, QUEUED, CONFIRM])
        fault_frame = (fault_dir / 'frame.pbm').read_bytes()
        if fault_frame == plain_frame:
            return 'a transient read failure on revoke showed no retry notice'
        if (current(fault_dir) or (0,))[0] != YES:
            return f'a refused read changed the stored consent: {current(fault_dir)}'
        # Retry after the read error refreshes to Yes; a second Switch revokes to No.
        conf(fault_dir, **{'store.refuse': 'nvs-get:newt_act$', 'store.refuse.once': 1})
        rust_preview.run(binary, fault_dir, [*jump_to_share, QUEUED, CONFIRM, CONFIRM, CONFIRM])
        found = peers(fault_dir)
        if len(found) != 2 or any(consent != NO or secret != bytes(16) for _, consent, secret, _ in found):
            return f'retry after a transient read failure did not revoke: {found}'
    return None


def queued_confirm_waits_for_activity_screen(binary):
    """A Confirm queued on Books must not commit Report reading days before the
    reader sees the step."""
    with tempfile.TemporaryDirectory() as scratch:
        d = Path(scratch)
        clock(d)
        rust_preview.run(binary, d, [CONFIRM, CONFIRM, DOWN, CONFIRM, DOWN, CONFIRM, CONFIRM, QUEUED, CONFIRM])
        if current(d) is not None:
            return f'queued Confirm on Books saved consent sight unseen: {current(d)}'
        receipt = (d / 'receipt.txt').read_text()
        if 'STATUS screen=7 ' not in receipt:
            return f'queued Confirm left Quick Start before Report reading days was shown: {receipt}'
        # Now that Report reading days was painted, UP + Confirm + Done finishes with Yes (pending secret).
        rust_preview.run(binary, d, [UP, CONFIRM, CONFIRM])
        saved = current(d)
        if not saved or saved[0] != YES or saved[1] != bytes(16):
            return f'fresh UP + Confirm after seeing step did not save pending Yes: {saved}'
    return None


def resumed_activity_waits_for_first_paint(binary):
    """A Confirm pressed during the first refresh of a cold-boot resumed
    Report reading days step must not commit sight unseen."""
    with tempfile.TemporaryDirectory() as scratch:
        d = Path(scratch)
        clock(d)
        rust_preview.run(binary, d, [CONFIRM, CONFIRM, DOWN, CONFIRM, DOWN, CONFIRM, CONFIRM])
        conf(d, **{'refresh.press': 1, 'card.button': CONFIRM})
        rust_preview.run(binary, d, [])
        if current(d) is not None:
            return f'first-refresh Confirm on resumed Activity saved consent sight unseen: {current(d)}'
        receipt = (d / 'receipt.txt').read_text()
        if 'STATUS screen=7 ' not in receipt:
            return f'first-refresh Confirm left Quick Start: {receipt}'
        (d / 'fixture.conf').unlink(missing_ok=True)
        rust_preview.run(binary, d, [UP, CONFIRM, CONFIRM])
        saved = current(d)
        if not saved or saved[0] != YES or saved[1] != bytes(16):
            return f'fresh UP + Confirm after resumed Activity paint did not save pending Yes: {saved}'
    return None


def paint_read_failure_does_not_show_off(binary):
    """When NVS cannot be read while painting Settings, Report reading days
    must not falsely display Off/No while durable consent is Yes, and pressing
    Select on an unreadable '--' row must refresh without enabling Yes."""
    jump_to_share = [DOWN, DOWN, CONFIRM, *[k for _ in range(SHARE_ROW) for k in (QUEUED, DOWN)]]
    with tempfile.TemporaryDirectory() as scratch:
        off_dir, fault_dir, no_dir = Path(scratch) / 'off', Path(scratch) / 'fault', Path(scratch) / 'no'
        for path in (off_dir, fault_dir, no_dir):
            path.mkdir()
        world(off_dir, binary, QUICK_START_NO)
        world(fault_dir, binary, QUICK_START_YES)
        world(no_dir, binary, QUICK_START_NO)
        rust_preview.run(binary, off_dir, jump_to_share)
        off_frame = (off_dir / 'frame.pbm').read_bytes()
        conf(fault_dir, **{'store.refuse': 'nvs-get:newt_act$'})
        rust_preview.run(binary, fault_dir, jump_to_share)
        fault_frame = (fault_dir / 'frame.pbm').read_bytes()
        if fault_frame == off_frame:
            return 'a failed NVS read during Settings paint falsely showed Off/No'
        # Durable No with a one-shot paint read failure shows '--'; first Select
        # refreshes to No without enabling reporting, second Select enables Yes.
        conf(no_dir, **{'store.refuse': 'nvs-get:newt_act$', 'store.refuse.once': 1})
        rust_preview.run(binary, no_dir, [*jump_to_share, CONFIRM])
        if (current(no_dir) or (0,))[0] != NO:
            return f'first Select on unreadable -- row enabled reporting: {current(no_dir)}'
        if (no_dir / 'frame.pbm').read_bytes() != off_frame:
            return 'first Select on unreadable -- row did not refresh to No'
        (no_dir / 'fixture.conf').unlink(missing_ok=True)
        rust_preview.run(binary, no_dir, [*jump_to_share, CONFIRM])
        saved = current(no_dir)
        if not saved or saved[0] != YES or saved[1] != bytes(16):
            return f'explicit Select after refresh did not enable pending Yes: {saved}'
    return None


def quick_start_focuses_saved_choice_and_read_failure_focuses_no(binary):
    """Re-running Quick Start from Settings focuses a saved Yes when readable,
    and falls back conservatively to No when NVS reads fail on entry or resume."""
    jump_to_books = [DOWN, DOWN, CONFIRM, *[k for _ in range(9) for k in (QUEUED, DOWN)],
                     CONFIRM, CONFIRM, CONFIRM, DOWN, CONFIRM, DOWN, CONFIRM]
    with tempfile.TemporaryDirectory() as scratch:
        no_ref, yes_ref, d = Path(scratch) / 'no', Path(scratch) / 'yes', Path(scratch) / 'fault'
        for path in (no_ref, yes_ref, d):
            path.mkdir()
        # Reference frame: Step::Activity with No focused (durable No, readable NVS).
        clock(no_ref)
        rust_preview.run(binary, no_ref, QUICK_START_NO)
        rust_preview.run(binary, no_ref, [*jump_to_books, CONFIRM])
        no_focused = (no_ref / 'frame.pbm').read_bytes()

        # Reference frame: Step::Activity with Yes focused (durable Yes, readable NVS).
        clock(yes_ref)
        rust_preview.run(binary, yes_ref, QUICK_START_YES)
        rust_preview.run(binary, yes_ref, [*jump_to_books, CONFIRM])
        yes_focused = (yes_ref / 'frame.pbm').read_bytes()
        if yes_focused == no_focused:
            return 're-running Quick Start after Yes did not focus Yes'

        # Enter Step::Activity from Books while NVS reads fail (quick_start_ports.rs).
        clock(d)
        rust_preview.run(binary, d, QUICK_START_YES)
        rust_preview.run(binary, d, jump_to_books)
        conf(d, **{'store.refuse': 'nvs-get:newt_act$'})
        rust_preview.run(binary, d, [CONFIRM])
        if (d / 'frame.pbm').read_bytes() != no_focused:
            return 'transient read failure on Books -> Activity focused Yes instead of No'
        # Cold-boot resume directly onto Step::Activity while NVS reads fail (home_startup.rs).
        rust_preview.run(binary, d, [])
        if (d / 'frame.pbm').read_bytes() != no_focused:
            return 'transient read failure on Activity resume focused Yes instead of No'
    return None


def exit_marks_the_day(binary):
    """A book resumed at power-on and left with Back marks that day."""
    with tempfile.TemporaryDirectory() as scratch:
        d = Path(scratch)
        world(d, binary, QUICK_START_YES)
        add_books(d)
        clock(d)
        rust_preview.run(binary, d, OPEN)
        clock(d, (2026, 11, 21))
        # Back before the turned page's idle checkpoint, so only the exit saves.
        conf(d, **{'script.next-press-ms': 1500})
        rust_preview.run(binary, d, [RIGHT, BACK])
        saved = current(d)
        if not saved or saved[1] != bytes(16) or saved[2] != 0b11:
            return f"the resumed book's Back did not mark its day while secret pending: {saved}"
    return None


def unset_upgrader_is_silent(binary):
    """A card that never saw the step stays Unset: no record, no POST."""
    with tempfile.TemporaryDirectory() as scratch:
        d = Path(scratch)
        world(d, binary)
        add_books(d)
        clock(d)
        answer(d, 204)
        _, log = rust_preview.run(binary, d, [*READ, *CHECK])
        if checks(log) != 1 or posts(d) or (d / 'nvs/newt_act').exists() or 'Newt activity' in log:
            return f'an Unset device reported or wrote: {posts(d)} {peers(d)}'
    return None


def counts_only_enabled_days(binary):
    """A day read only before Settings' Yes is not sent; a read after it is."""
    with tempfile.TemporaryDirectory() as scratch:
        d = Path(scratch)
        world(d, binary)
        add_books(d)
        clock(d)
        rust_preview.run(binary, d, [*READ, *SWITCH_SHARE])
        saved = current(d)
        if not saved or saved[0] != YES or saved[1] != bytes(16) or saved[2]:
            return f'Settings Yes did not start with pending secret and no pending days: {saved}'
        clock(d)
        answer(d, 204)
        _, log = rust_preview.run(binary, d, CHECK)
        if checks(log) != 1 or posts(d) or 'Newt activity: secret 1' not in log:
            return f'check with no post-Yes reading sent a POST or failed to provision: {posts(d)}'
        clock(d)
        _, log = rust_preview.run(binary, d, [*READ, *CHECK])
        if checks(log) != 1 or len(posts(d)) != 1:
            return f'a day read after Yes was not sent: {posts(d)}'
    return None


def date_header_dates_the_day(binary):
    """An RTC days ahead of the Date header reports only the Date's day."""
    with tempfile.TemporaryDirectory() as scratch:
        d = Path(scratch)
        world(d, binary)
        add_books(d)
        clock(d, LATER_DAY)
        rust_preview.run(binary, d, SWITCH_SHARE)
        rust_preview.run(binary, d, READ)
        clock(d, LATER_DAY)
        answer(d, 204)
        _, log = rust_preview.run(binary, d, CHECK)
        sent = posts(d)
        if checks(log) != 1 or len(sent) != 1 or b'"2026-11-20"' not in sent[0] or b'2026-11-25' in sent[0]:
            return f'the report was not dated by the Date header: {sent}'
    return None


# Controls: the same build with one firmware line changed in its generated copy.
CASES = [
    # Durable restore: Settings reads the answer from NVS, not RAM.
    (settings_revokes_while_pending, 'activity.rs',
     'pub fn read_consent<N: nvs::Native>(nvs: &mut N) -> Option<Consent> { act::read_consent(&mut NvsBlobBackend::new(nvs)) }',
     'pub fn read_consent<N: nvs::Native>(_: &mut N) -> Option<Consent> { Some(Consent::Unset) }'),
    (yes_opt_in_provisions_on_check_and_reports_once, 'update_online_runtime.rs',
     'let mut reporting = state.activity(|store| act::status(store));',
     'let mut reporting = ReportingStatus::Off;'),
    # Radio-off opt-in must never provision a secret before Wi-Fi is up.
    (yes_opt_in_provisions_on_check_and_reports_once, 'activity.rs',
     'act::enable(&mut NvsBlobBackend::new(&mut self.nvs), utc_day(utc))',
     '{ let mut store = NvsBlobBackend::new(&mut self.nvs); let r = act::enable(&mut store, utc_day(utc)); let _ = act::provision_secret(&mut store, &[7; 16]); r }'),
    # Secret must come from the radio-on draw, never a constant or radio-off value.
    (yes_opt_in_provisions_on_check_and_reports_once, 'update_online_runtime.rs',
     'let draw = update_radio::draw_radio_entropy(sdk, &mut secret);',
     'let draw = update_radio::draw_radio_entropy(sdk, &mut secret); let _ = secret.fill(16, &Wipe, &mut |dst| { dst.fill(0x42); true });'),
    # Failed secret commit must never allow a POST to leave the device.
    (secret_commit_failure_blocks_post_and_keeps_pending_days, 'update_online_runtime.rs',
     'if provisioned == Commit::Saved {',
     'if true {'),
    # Pending secret must not start the radio when Online::check has no saved network.
    (no_network_pending_skips_radio_draw, 'update_online_runtime.rs',
     'if network.saved && reporting == ReportingStatus::PendingSecret {',
     'if reporting == ReportingStatus::PendingSecret {'),
    # Failed entropy deinit must restart update mode without touching NVS while fenced.
    (entropy_deinit_failure_restarts_without_writing, 'update_online_runtime.rs',
     '            if !draw.off {\n                secret.clear(&Wipe);\n                update_mode::leave(ui, view, Some(logical), sdk, events, "Newt");\n            }',
     '            if false { let _ = &draw; }'),
    # All-zero radio draw must never provision a secret.
    (zero_radio_draw_blocks_post_and_keeps_pending_days, 'update_radio.rs',
     '        if fresh[..16] != [0; 16] {',
     '        if true {'),
    # Entropy draw must only call radio_draw when the radio actually started.
    (radio_start_failure_keeps_update_working, 'update_radio.rs',
     '    if run.started {\n        let mut fresh = [0; 32];',
     '    if true {\n        let mut fresh = [0; 32];'),
    # Revocation zeroize (both while secret is pending and after secret is provisioned).
    (settings_revokes_while_pending, 'activity.rs',
     'if !yes { return act::decline(&mut NvsBlobBackend::new(&mut self.nvs)); }',
     'if !yes { return Commit::Saved; }'),
    (settings_revokes_after_provision, 'activity.rs',
     'if !yes { return act::decline(&mut NvsBlobBackend::new(&mut self.nvs)); }',
     'if !yes { return Commit::Saved; }'),
    # Quick Start's default-No focus is preserved and saved as No.
    (quick_start_no_by_default_is_kept, 'quick_start_owner.rs',
     'ports.save_activity(next.focus == quick::ACTIVITY_YES)', 'ports.save_activity(true)'),
    # Unset silence: an upgrader that never answered is treated as Yes.
    (unset_upgrader_is_silent, 'activity.rs',
     'pub fn read_consent<N: nvs::Native>(nvs: &mut N) -> Option<Consent> { act::read_consent(&mut NvsBlobBackend::new(nvs)) }',
     'pub fn read_consent<N: nvs::Native>(nvs: &mut N) -> Option<Consent> { '
     'let found = act::read_consent(&mut NvsBlobBackend::new(&mut *nvs)); '
     'if found == Some(Consent::Unset) { let _ = act::enable(&mut NvsBlobBackend::new(nvs), None); } found }'),
    # Enabled days only: the day Yes was chosen counts without a read.
    (counts_only_enabled_days, 'activity.rs',
     'act::enable(&mut NvsBlobBackend::new(&mut self.nvs), utc_day(utc))',
     '{ let _ = act::enable(&mut NvsBlobBackend::new(&mut self.nvs), utc_day(utc)); '
     'act::mark(&mut NvsBlobBackend::new(&mut self.nvs), utc_day(utc)) }'),
    # A failed No is retried as No, never toggled back to Yes.
    (failed_revoke_retries_no, 'device_lifecycle.rs',
     '        SettingsNotice::ShareActivityOffFailed => false,\n', ''),
    # A failed Yes is retried as Yes, never toggled back to No.
    (failed_enable_retries_yes, 'device_lifecycle.rs',
     '        SettingsNotice::ShareActivityOnFailed => true,\n', ''),
    # A transient NVS read failure never masquerades as Unset -> Yes.
    (transient_read_failure_preserves_revocation, 'device_lifecycle.rs',
     '            None => { app.settings_notice = SettingsNotice::ShareActivityReadFailed; return true; }',
     '            None => true,'),
    # A queued Confirm on Books cannot save Report reading days before it is shown.
    (queued_confirm_waits_for_activity_screen, 'app_runtime/run_loop.rs',
     '            let dispatched = ui.dispatch(home, reader, logical, action, vertical, physical, events)?;\n'
     '            if !was_activity && activity_visible(ui) { ui.activity_unseen = true; }',
     '            let dispatched = ui.dispatch(home, reader, logical, action, vertical, physical, events)?;'),
    # Cold-boot resume onto Step::Activity retires a Confirm pressed during refresh #1.
    (resumed_activity_waits_for_first_paint, 'app_runtime/run_loop.rs',
     '            if activity_visible(ui) { ui.activity_unseen = true; }\n'
     '            paint(home, ui, reader, logical, events, force, false)?;',
     '            paint(home, ui, reader, logical, events, force, false)?;'),
    # Settings paint never collapses an unreadable NVS record to Off/No, and
    # pressing Select on '--' refreshes without toggling consent.
    (paint_read_failure_does_not_show_off, 'app_runtime/paint.rs',
     'crate::activity::read_consent(&mut home.nvs)',
     'Some(crate::activity::read_consent(&mut home.nvs).unwrap_or(Consent::Unset))'),
    (paint_read_failure_does_not_show_off, 'device_lifecycle.rs',
     '        SettingsNotice::ShareActivityReadFailed => {\n'
     '            if crate::activity::read_consent(&mut home.nvs).is_some() {\n'
     '                app.settings_notice = SettingsNotice::None;\n'
     '            }\n'
     '            return true;\n'
     '        }\n',
     ''),
    # Quick Start entry and cold-boot resume never collapse an unreadable NVS record to Yes focus.
    (quick_start_focuses_saved_choice_and_read_failure_focuses_no, 'quick_start_ports.rs',
     '            .unwrap_or(newt_core::activity_reporting::Consent::No),',
     '            .unwrap_or(newt_core::activity_reporting::Consent::Yes),'),
    (quick_start_focuses_saved_choice_and_read_failure_focuses_no, 'home_startup.rs',
     '                .unwrap_or(newt_core::activity_reporting::Consent::No),',
     '                .unwrap_or(newt_core::activity_reporting::Consent::Yes),'),
    # Leaving a book saves its place: that is a read day too.
    (exit_marks_the_day, 'reader_book_exit.rs',
     'if !kept { self.mark_read_day(resources.panel, request.zone()); }', ''),
    # Only a cleanly read 204 acknowledges.
    (torn_204_is_not_received, 'update_https.rs', ' && (body.is_none() || length >= 0)', ''),
    # Only a 204 acknowledges.
    (yes_opt_in_provisions_on_check_and_reports_once, 'update_online_runtime.rs',
     '(status == 204).then_some(after_204)', '(status != 0).then_some(after_204)'),
    # The Date header, not the RTC, dates the report.
    (date_header_dates_the_day, 'update_online_runtime.rs',
     'SyncTime::new(answered.seconds.saturating_add(elapsed),',
     'SyncTime::new(answered.seconds.saturating_add(elapsed).max(utc + 946_684_800),'),
]


def main():
    binary = rust_preview.FIRMWARE if len(sys.argv) == 2 else rust_preview.build()
    flows = list(dict.fromkeys(case for case, *_ in CASES))
    for case in flows:
        problem = case(binary)
        assert problem is None, f'{case.__name__}: {problem}'
    if not negative_controls(__file__):
        print(f'PASS: {len(flows)} Report reading days flows run the firmware (controls not in this tier)')
        return
    for case, name, old, new in CASES:
        control = rust_preview.control([(name, old, new)], optimize=False)
        assert case(control) is not None, f'{case.__name__}: passes with {name} changed'
    print(f'PASS: {len(flows)} Report reading days flows run the firmware; each of {len(CASES)} controls fails')


if __name__ == '__main__':
    main()
