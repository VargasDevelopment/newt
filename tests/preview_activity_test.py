#!/usr/bin/env python3
"""Share activity runs the firmware: Quick Start's answer, Settings' switch,
read-day marks and the Update check's POST to /activity/v1.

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
sys.path[:0] = [str(ROOT / 'tools'), str(ROOT / 'rust/host/preview')]
import rust_preview  # noqa: E402
from gate_tier import negative_controls  # noqa: E402
import preview_driver  # noqa: E402
import update_fixtures  # noqa: E402

BACK, CONFIRM, RIGHT, DOWN, QUEUED = 0, 1, 3, 5, 8
UNSET, NO, YES = 0, 1, 2
# A new card's Quick Start: Start, keep Portrait, skip the time zone and
# Wi-Fi, Books' Next, then Share activity (Yes is focused) and Done.
QUICK_START_YES = [CONFIRM, CONFIRM, DOWN, CONFIRM, DOWN, CONFIRM, CONFIRM, CONFIRM, CONFIRM]
QUICK_START_NO = [CONFIRM, CONFIRM, DOWN, CONFIRM, DOWN, CONFIRM, CONFIRM, DOWN, CONFIRM, CONFIRM]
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


# Each case returns None when the firmware behaved, else what went wrong.
def yes_by_default_reports_once(binary):
    """Quick Start's focused Yes is consent; a read day is sent once, only on 204."""
    with tempfile.TemporaryDirectory() as scratch:
        d = Path(scratch)
        world(d, binary, QUICK_START_YES)
        saved = current(d)
        if not saved or saved[0] != YES or saved[1] == bytes(16):
            return f'Quick Start Select on the focused Yes did not save consent: {saved}'
        add_books(d)
        clock(d)
        rust_preview.run(binary, d, READ)
        if not (current(d) or (0, 0, 0))[2]:
            return 'reading a page did not mark the day'
        # The RTC is gone too: only NVS can bring Yes back, and the Date dates the day.
        (d / 'clock.bin').unlink(missing_ok=True)
        answer(d, 500)
        _, log = rust_preview.run(binary, d, CHECK)
        if checks(log) != 1 or len(posts(d)) != 1:
            return f'a Yes device did not report on its check: {len(posts(d))} POSTs'
        if b'"2026-11-20"' not in posts(d)[0] or 'Newt activity: saved' in log:
            return f'a 500 was taken as received: {posts(d)[0]!r}'
        answer(d, 204)
        _, log = rust_preview.run(binary, d, CHECK)
        if len(posts(d)) != 2 or 'Newt activity: saved 1' not in log:
            return f'the day was not sent again after a 500: {len(posts(d))} POSTs'
        _, log = rust_preview.run(binary, d, CHECK)
        if checks(log) != 1 or len(posts(d)) != 2:
            return f'a second check the same day sent again: {len(posts(d))} POSTs'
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


def quick_start_no_is_kept(binary):
    """No saves No with no secret; reading and checking then send nothing."""
    with tempfile.TemporaryDirectory() as scratch:
        d = Path(scratch)
        world(d, binary, QUICK_START_NO)
        if any(consent != NO or secret != bytes(16) for _, consent, secret, _ in peers(d)) or not peers(d):
            return f'Quick Start No did not save No: {peers(d)}'
        add_books(d)
        clock(d)
        answer(d, 204)
        _, log = rust_preview.run(binary, d, [*READ, *CHECK])
        if checks(log) != 1 or posts(d):
            return f'a device that said No reported: {posts(d)}'
    return None


def settings_revokes(binary):
    """Settings' switch to No scrubs both peers before it reports saved."""
    with tempfile.TemporaryDirectory() as scratch:
        d = Path(scratch)
        world(d, binary, QUICK_START_YES)
        add_books(d)
        clock(d)
        rust_preview.run(binary, d, READ)
        if not (current(d) or (0, 0, 0))[2]:
            return 'no pending day to revoke'
        clock(d)
        rust_preview.run(binary, d, SWITCH_SHARE)
        found = peers(d)
        if len(found) != 2 or any(consent != NO or secret != bytes(16) or pending
                                  for _, consent, secret, pending in found):
            return f'Settings No left a secret or a pending day: {found}'
        answer(d, 204)
        _, log = rust_preview.run(binary, d, CHECK)
        if checks(log) != 1 or posts(d):
            return f'a revoked device reported: {posts(d)}'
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
        if not saved or saved[0] != YES:
            return f'Select after an unconfirmed Yes did not keep Yes: {saved}'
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
    """A Confirm queued on Books must not commit Share activity Yes before the
    reader sees the Share activity screen."""
    with tempfile.TemporaryDirectory() as scratch:
        d = Path(scratch)
        clock(d)
        rust_preview.run(binary, d, [CONFIRM, CONFIRM, DOWN, CONFIRM, DOWN, CONFIRM, CONFIRM, QUEUED, CONFIRM])
        if current(d) is not None:
            return f'queued Confirm on Books saved consent sight unseen: {current(d)}'
        receipt = (d / 'receipt.txt').read_text()
        if 'STATUS screen=7 ' not in receipt:
            return f'queued Confirm left Quick Start before Share activity was shown: {receipt}'
        # Now that Share activity was painted, a fresh Confirm + Done finishes with Yes.
        rust_preview.run(binary, d, [CONFIRM, CONFIRM])
        saved = current(d)
        if not saved or saved[0] != YES:
            return f'fresh Confirm after seeing Share activity did not save Yes: {saved}'
    return None


def resumed_activity_waits_for_first_paint(binary):
    """A Confirm pressed during the first refresh of a cold-boot resumed
    Share activity step must not commit Yes sight unseen."""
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
        rust_preview.run(binary, d, [CONFIRM, CONFIRM])
        saved = current(d)
        if not saved or saved[0] != YES:
            return f'fresh Confirm after resumed Activity paint did not save Yes: {saved}'
    return None


def paint_read_failure_does_not_show_off(binary):
    """When NVS cannot be read while painting Settings, Share activity must not
    falsely display Off/No while durable consent is Yes, and pressing Select on
    an unreadable '--' row must refresh to the real value without enabling Yes."""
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
        if (current(no_dir) or (0,))[0] != YES:
            return f'explicit Select after refresh did not enable Yes: {current(no_dir)}'
    return None


def quick_start_read_failure_focuses_no(binary):
    """A transient NVS read failure when entering or resuming Share activity
    must keep conservative No focus rather than replacing a saved No with Yes."""
    with tempfile.TemporaryDirectory() as scratch:
        ref_dir, d = Path(scratch) / 'ref', Path(scratch) / 'fault'
        ref_dir.mkdir()
        d.mkdir()
        # Reference frame: Step::Activity with No focused (durable No, readable NVS).
        clock(ref_dir)
        rust_preview.run(binary, ref_dir, QUICK_START_NO)
        jump_to_books = [DOWN, DOWN, CONFIRM, *[k for _ in range(9) for k in (QUEUED, DOWN)],
                         CONFIRM, CONFIRM, CONFIRM, DOWN, CONFIRM, DOWN, CONFIRM]
        rust_preview.run(binary, ref_dir, [*jump_to_books, CONFIRM])
        no_focused = (ref_dir / 'frame.pbm').read_bytes()

        # Enter Step::Activity from Books while NVS reads fail (quick_start_ports.rs).
        clock(d)
        rust_preview.run(binary, d, QUICK_START_NO)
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
        if not saved or saved[2] != 0b11:
            return f"the resumed book's Back did not mark its day: {saved}"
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
        if not saved or saved[0] != YES or saved[2]:
            return f'Settings Yes did not start with no pending days: {saved}'
        clock(d)
        answer(d, 204)
        _, log = rust_preview.run(binary, d, CHECK)
        if checks(log) != 1 or posts(d):
            return f'a day read before Yes was sent: {posts(d)}'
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
    (settings_revokes, 'activity.rs',
     'pub fn read_consent<N: nvs::Native>(nvs: &mut N) -> Option<Consent> { act::read_consent(&mut NvsBlobBackend::new(nvs)) }',
     'pub fn read_consent<N: nvs::Native>(_: &mut N) -> Option<Consent> { Some(Consent::Unset) }'),
    (yes_by_default_reports_once, 'update_online_runtime.rs',
     'let reporting = state.activity(|store| act::consent(store)) == Consent::Yes;',
     'let reporting = false;'),
    # Revocation zeroize.
    (settings_revokes, 'activity.rs',
     'if !yes { return act::decline(&mut NvsBlobBackend::new(&mut self.nvs)); }',
     'if !yes { return Commit::Saved; }'),
    # Quick Start's No is the reader's answer.
    (quick_start_no_is_kept, 'quick_start_owner.rs',
     'ports.save_activity(next.focus == quick::ACTIVITY_YES)', 'ports.save_activity(true)'),
    # Unset silence: an upgrader that never answered is treated as Yes.
    (unset_upgrader_is_silent, 'activity.rs',
     'pub fn read_consent<N: nvs::Native>(nvs: &mut N) -> Option<Consent> { act::read_consent(&mut NvsBlobBackend::new(nvs)) }',
     'pub fn read_consent<N: nvs::Native>(nvs: &mut N) -> Option<Consent> { '
     'let found = act::read_consent(&mut NvsBlobBackend::new(&mut *nvs)); '
     'if found == Some(Consent::Unset) { let _ = act::enable(&mut NvsBlobBackend::new(nvs), None, [1; 16]); } found }'),
    # Enabled days only: the day Yes was chosen counts without a read.
    (counts_only_enabled_days, 'activity.rs',
     'act::enable(&mut NvsBlobBackend::new(&mut self.nvs), utc_day(utc), secret)',
     '{ let _ = act::enable(&mut NvsBlobBackend::new(&mut self.nvs), utc_day(utc), secret); '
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
    # A queued Confirm on Books cannot enable reporting before Share activity is shown.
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
    # Quick Start entry and cold-boot resume never collapse an unreadable NVS record to Unset (Yes focus).
    (quick_start_read_failure_focuses_no, 'quick_start_ports.rs',
     '            .unwrap_or(newt_core::activity_reporting::Consent::No),',
     '            .unwrap_or(newt_core::activity_reporting::Consent::Unset),'),
    (quick_start_read_failure_focuses_no, 'home_startup.rs',
     '                .unwrap_or(newt_core::activity_reporting::Consent::No),',
     '                .unwrap_or(newt_core::activity_reporting::Consent::Unset),'),
    # Leaving a book saves its place: that is a read day too.
    (exit_marks_the_day, 'reader_book_exit.rs',
     'if !kept { self.mark_read_day(resources.panel, request.zone()); }', ''),
    # Only a cleanly read 204 acknowledges.
    (torn_204_is_not_received, 'update_https.rs', ' && (body.is_none() || length >= 0)', ''),
    # Only a 204 acknowledges.
    (yes_by_default_reports_once, 'update_online_runtime.rs',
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
        print(f'PASS: {len(flows)} Share activity flows run the firmware (controls not in this tier)')
        return
    for case, name, old, new in CASES:
        control = rust_preview.control([(name, old, new)], optimize=False)
        assert case(control) is not None, f'{case.__name__}: passes with {name} changed'
    print(f'PASS: {len(flows)} Share activity flows run the firmware; each of {len(CASES)} controls fails')


if __name__ == '__main__':
    main()
