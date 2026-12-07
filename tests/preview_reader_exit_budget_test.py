#!/usr/bin/env python3
"""Back may skip Saving, but still verifies and saves the shown page before Home."""
from pathlib import Path
import re
import shutil
import sys
import tempfile
import zipfile

from preview_reader_cancel_test import (
    ACTION_TOTAL, BACK, BUDGET_US, CONFIRM, HOME, NO_SESSION, POWER, REFRESHES, RIGHT,
    TO_CHAPTER_END, TO_OTHER_BOOK, check, diag_of, jump_setup, read_problem, reopened, run,
    preview_driver, rust_preview, screen_of, seed, selected_book,
)
from gate_tier import negative_controls


def pending_back(binary, case, *, seed_binary=None):
    """A cached Read and turns leave a whole-source hash pending until Back."""
    with tempfile.TemporaryDirectory(prefix='newt-back-verify-') as td:
        d = Path(td)
        seed_binary = seed_binary or binary
        preview_driver.world(seed_binary, d, preview_driver.parse(['--library-fixture', 'healthy']))
        source = sorted((d / 'card/Newt/Books').glob('*.epub'))[0]
        # Keep unread bytes beyond the first verification read. Flipping a
        # padding byte changes the source digest without changing its layout.
        with zipfile.ZipFile(source, 'a') as archive:
            archive.writestr('padding.bin', bytes(96 * 1024))
        run(seed_binary, d, (CONFIRM, CONFIRM, BACK), from_seed=False)
        shutil.copytree(d / 'card', d / 'seed-card')
        book, *saved = reopened(seed_binary, d)
        pace = {'telemetry': 'none', 'script.next-press-ms': '1500'}
        shown = diag_of(run(seed_binary, d, TO_CHAPTER_END, pace))
        page = [shown['actual_spine'], shown['actual_character']]
        assert page != saved, (page, saved)

        trace = d / 'card-trace.txt'
        trace.unlink(missing_ok=True)
        keys = TO_CHAPTER_END + (BACK,)
        press = str(len(keys))
        source_path = f'/newt-sd/Newt/Books/{source.name}'
        record, = (d / 'seed-card/Newt/State').glob('nb*.nrs')
        progress = f'/newt-sd/Newt/State/{record.name}'
        stall = {'card.slow': source_path, 'card.slow.press': press}
        faults = {
            'fast': {},
            # Stall each read at offset zero. Only a restarted hash would
            # return to that offset during Back.
            'slow': {**stall, 'card.slow.ms': '180', 'card.slow.offset': '0', 'card.slow.every': '1'},
            'changed': {'card.edit': source_path, 'card.edit.on': source_path,
                        'card.edit.after_press': press},
            'corrupt': {**stall, 'card.slow.ms': '0', 'card.slow.eio': '1'},
            'deadline': {**stall, 'card.slow.ms': '20001'},
            'cancel': {'card.back': source_path, 'card.after_press': press, 'card.button': str(POWER)},
            'failed_save': {'store.refuse': f'card-write:{progress}', 'store.refuse.after': press},
            'power_cut': {'power-cut.after-paint-ms': '0'},
        }[case]
        conf = {**pace, 'card.trace': '/newt-sd/', 'card.trace.calls': '1',
                'card.trace.panel': '1', 'card.trace.time': '1', **faults}
        log = run(binary, d, keys, conf)
        # The fifth physical edge is Back. A later edge belongs to the
        # injected Power, whose separate sleep save may retry verification.
        _, _, _, _, _, back = trace.read_text().split(' physical /newt-sd/\n', maxsplit=5)
        back = back.split(' physical /newt-sd/\n', maxsplit=1)[0]
        events = [row.split(' ', 1)[1] for row in back.splitlines() if ' ' in row]
        reads = [i for i, row in enumerate(events) if row == f'card-read {source_path}']
        paints = [i for i, row in enumerate(events) if row == 'refresh /newt-sd/ panel']
        writes = [i for i, row in enumerate(events) if row == f'card-write {progress}']

        if case == 'cancel':
            assert f'inject {source_path}' in events, events
            if (d / 'exit.txt').read_text().strip() != 'sleep' or writes:
                return 'queued Power did not cancel Back verification before the checkpoint'
            return
        if case == 'power_cut':
            assert (d / 'exit.txt').read_text().strip() == 'power-cut', log
            preview_driver.write_conf(d, {'power-cut.after-paint-ms': ''})
        elif screen_of(log) != HOME:
            return f'{case} Back did not reach Home'
        if not reads:
            return 'Back did not verify the pending source'

        if case == 'changed':
            assert f'edit {source_path}' in events, events
            selected = selected_book(d)
            if writes or selected == book or reopened(seed_binary, d) != (selected, '0', '0'):
                return 'changed source reused the old selection or page'
        elif case in ('corrupt', 'deadline', 'failed_save'):
            if case == 'corrupt':
                assert f'read-eio {source_path}' in events, events
            if case == 'deadline':
                assert int(ACTION_TOTAL.findall(log)[-1]) >= BUDGET_US, log
            if case != 'failed_save' and writes:
                return f'{case} Back attempted an unverified checkpoint'
            if reopened(seed_binary, d) != (book, *saved):
                return f'{case} Back did not preserve the old durable page'
        else:
            expected_paints = 2 if case == 'slow' else 1
            if len(paints) != expected_paints:
                return f'{case} Back emitted {len(paints)} frames instead of {expected_paints}'
            if case == 'slow':
                elapsed = int(ACTION_TOTAL.findall(log)[-1])
                assert 180_000 <= elapsed < BUDGET_US, log
                if not reads[0] < paints[0] < reads[-1]:
                    return 'Saving did not split the slow source verification'
                if events.count(f'stall {source_path}') != 1:
                    return 'slow Back did not resume the hash at the next unread offset'
            if reopened(seed_binary, d) != (book, *page):
                return 'cold Read lost the page shown before Back'
            if not writes or not reads[-1] < writes[0] < paints[-1]:
                return 'Back did not verify before writing the checkpoint and painting Home'
            if f'card-sync {progress}' not in events[writes[-1]:paints[-1]]:
                return 'Back did not sync the checkpoint before Home'
            synced = events.index(f'card-sync {progress}', writes[-1])
            if f'card-read {progress}' not in events[synced:paints[-1]]:
                return 'Back did not read back the synced checkpoint before Home'


def stalled_receipt(binary):
    """A timed-out fragment jump closes its receipt. Only one more slow read
    may return on the way Home, rather than the whole multi-read reload."""
    with tempfile.TemporaryDirectory(prefix='newt-exit-receipt-') as td:
        d = Path(td)
        book, saved, page, load, _, record = jump_setup(binary, d)
        keys = load + (RIGHT, RIGHT, CONFIRM)
        faults = {'card.slow': '.receipt', 'card.slow.every': '1',
                  'card.slow.press': str(len(keys)), 'card.trace': '.receipt',
                  # Enter the menu before the turned page's idle checkpoint.
                  'script.next-press-ms': '1500',
                  # Keep a checkpoint from publishing this page once in the menu.
                  'store.refuse': f'card-write:/newt-sd/Newt/State/{record}',
                  'store.refuse.after': str(len(load))}
        log = run(binary, d, keys, faults)
        if screen_of(log) != HOME:
            return f'timed-out jump left screen {screen_of(log)}'
        trace = (d / 'card-trace.txt').read_text().splitlines()
        stalls = sum(row.startswith('stall ') for row in trace)
        assert stalls >= 2, trace
        if stalls != 2:
            return f'the jump and its exit made {stalls} stalled receipt reads'
        # A cold boot only has the older acknowledged checkpoint.
        if reopened(binary, d) != (book, *saved):
            return 'the exit wrote a page after its receipt reload ran out of time'
        if problem := read_problem(run(binary, d, keys + (POWER, rust_preview.WAKE, BACK), faults), book, page):
            return f'Read lost the pending page after warm wake and opened {problem}'


def stalled_strict_power(binary):
    """Without a session, Power's exit probes the selected book descriptor."""
    with tempfile.TemporaryDirectory(prefix='newt-exit-strict-') as td:
        d = Path(td)
        book, *saved = seed(binary, d, 'healthy', 0)
        pace = {'script.next-press-ms': '1500'}
        reading = run(binary, d, TO_CHAPTER_END, {**pace, 'work.trace': '1'})
        shown = diag_of(reading)
        page = [shown['actual_spine'], shown['actual_character']]
        keys = TO_CHAPTER_END + (POWER,)
        sleep_paint = sum(map(int, REFRESHES.findall(reading))) + 1
        faults = {**pace, 'card.slow': '/Books/', 'card.slow.operation': 'card-fstat',
                  'card.after_refresh': str(sleep_paint), 'card.slow.press': str(len(keys))}
        log = run(binary, d, keys, faults)
        # Only the first descriptor probe after the sleep paint can stall.
        # With no session, verification does not probe the book.
        exit_times = re.findall(r'Reader close us: .* exit=(\d+)', log)
        assert max(map(int, exit_times), default=0) >= BUDGET_US, log
        assert (d / 'exit.txt').read_text().strip() == 'sleep'
        if 'storage-warning=1' not in log:
            return 'Power slept without reporting the unconfirmed page'
        if reopened(binary, d) != (book, *saved):
            return 'Power wrote the page after the descriptor probe ran out of time'
        if problem := read_problem(run(binary, d, keys + (rust_preview.WAKE,), faults), book, page):
            return f'Power lost the pending page on warm wake and opened {problem}'


def retry_verifies(binary, *, new_selection=False):
    """Resume a Pending hash, or commit the new selection after a stalled jump."""
    with tempfile.TemporaryDirectory(prefix='newt-exit-verify-') as td:
        d = Path(td)
        book, _, page, load, jump, _ = jump_setup(binary, d)
        keys = load
        if new_selection:
            run(binary, d, TO_OTHER_BOOK + (BACK,))
            assert selected_book(d) != book
            shutil.rmtree(d / 'seed-card')
            shutil.copytree(d / 'card', d / 'seed-card')
            keys = (CONFIRM, CONFIRM) + jump[1:]
        faults = {'telemetry': 'none', 'script.next-press-ms': '1500',
                  'card.slow': '.receipt' if new_selection else '/Books/', 'card.slow.press': str(len(keys))}
        log = run(binary, d, keys, faults)
        assert max(map(int, ACTION_TOTAL.findall(log)), default=0) >= BUDGET_US, log
        if screen_of(log) != HOME:
            return f'timed-out Contents action left screen {screen_of(log)}'
        if new_selection and selected_book(d) != book:
            return 'the retry left the previous book selected'
        if reopened(binary, d) != (book, *page):
            return 'cold Read did not open the page saved by the retry'


def retry_commits_selection(binary):
    return retry_verifies(binary, new_selection=True)


def stalled_admission(binary, *, cold_binary=None):
    """Only progress admission, after the stalled read, can prevent a late save."""
    with tempfile.TemporaryDirectory(prefix='newt-exit-admission-') as td:
        d = Path(td)
        book, *saved = seed(binary, d, 'healthy', 0)
        run(binary, d, (BACK, POWER))
        state = d / 'card/Newt/State'
        resume = state / 'newt-resume.nrs'
        intent = resume.read_bytes()
        progress, = state.glob('nb*.nrs')
        checkpoint = progress.read_bytes()
        shutil.rmtree(d / 'seed-card')
        shutil.copytree(d / 'card', d / 'seed-card')
        keys = (RIGHT, RIGHT, RIGHT, BACK)
        # Exercise admission during Back, before any of the turns settle.
        faults = {'script.next-press-ms': '1500', 'card.slow': 'newt-resume.nrs',
                  'card.slow.press': str(len(keys))}
        log = run(binary, d, keys, faults)
        save_times = re.findall(r'Reader action us: v=(?:\d+,){5}(\d+),', log)
        assert max(map(int, save_times), default=0) >= BUDGET_US, log
        if screen_of(log) != HOME:
            return f'timed-out save left screen {screen_of(log)}'
        if progress.read_bytes() != checkpoint:
            return 'progress admission allowed a late write'
        if resume.read_bytes() != intent:
            return 'the deferred exit published a Home destination'
        if problem := read_problem(run(cold_binary or binary, d, (), from_seed=False), book, saved):
            return f'cold boot did not restore the acknowledged reading destination: {problem}'


SKIP_RETRY_VERIFICATION = (
    'reader_image_action.rs',
    '                    self.acknowledge_exit_verification_image(home, ui, logical, events);\n'
    '                    self.finish_verification_image(home, ui, logical, events, false);',
    '                    if !retry_exit {\n'
    '                        self.acknowledge_exit_verification_image(home, ui, logical, events);\n'
    '                        self.finish_verification_image(home, ui, logical, events, false);\n'
    '                    }',
)
NO_ADMISSION_CHECK = (
    'reader_book.rs',
    '        let mut quiet = || !request.cancelled();',
    '        let mut quiet = || true;',
)
NO_DEFERRED_RETURN = (
    'reader_book_exit.rs',
    '        ) { return Err(ExitRefusal::Deadline); }',
    '        ) {}',
)


NO_DURABLE_RESTORE = (
    'reader_image_boot.rs',
    '        if durable && !report.restored {',
    '        if false && durable && !report.restored {',
)
NO_DEADLINE = (
    'reader_image_exit.rs',
    'millis().wrapping_sub(self.started) >= self.limit',
    'false',
)
DROP_TIMED_OUT_PAGE = (
    'reader_image_action.rs',
    'if !pending {\n                    self.recovery = None;\n                }',
    'if true { self.recovery = None; }',
)
EAGER_SAVING = (
    'reader_image_verification.rs',
    '        self.verify_source_pass(home, logical, events, VerifyPass::ExitSlice, false, false);',
    '',
)
UNBOUNDED_SLICE = (
    'reader_image_verification.rs',
    '            VerifyPass::ExitSlice => 100_000,',
    '            VerifyPass::ExitSlice => 0,',
)
TRUST_CHANGED_SOURCE = (
    'reader_verification.rs',
    'else if actual == *expected {',
    'else if true {',
)
SKIP_EXIT_CHECKPOINT = (
    'reader_image_action.rs',
    'match self.finish_paused_exit_image(home, millis(), false, events.action, retry_exit, super::exit::Keep::Capture) {',
    'match (super::exit::ExitOutcome::Complete { picture: false }) {',
)


def main():
    binary = rust_preview.FIRMWARE if len(sys.argv) == 2 else rust_preview.build()
    for case in (stalled_receipt, retry_verifies, retry_commits_selection, stalled_admission):
        check(case, binary)
    check(stalled_strict_power, rust_preview.control([NO_SESSION], optimize=False))
    for label in ('fast', 'slow', 'changed', 'corrupt', 'deadline', 'cancel', 'failed_save', 'power_cut'):
        if problem := pending_back(binary, label):
            raise SystemExit(f'FAIL pending Back ({label}): {problem}')
        print(f'PASS pending Back ({label})')

    if not negative_controls(__file__):
        return
    for label, edit, expected in (
        ('fast', EAGER_SAVING, 'emitted 2 frames instead of 1'),
        ('slow', UNBOUNDED_SLICE, 'emitted 1 frames instead of 2'),
        ('changed', TRUST_CHANGED_SOURCE, 'reused the old selection or page'),
        ('power_cut', SKIP_EXIT_CHECKPOINT, 'cold Read lost the page shown before Back'),
    ):
        problem = pending_back(rust_preview.control([edit], optimize=False), label, seed_binary=binary)
        if not problem or expected not in problem:
            raise SystemExit(f'FAIL pending Back control ({label}): expected {expected!r}, got {problem!r}')
        print(f'PASS pending Back control ({label}): {problem}')

    def cold_restore_control(broken):
        return stalled_admission(binary, cold_binary=broken)

    for case, edits, expected in (
        (stalled_receipt, [NO_DEADLINE], 'stalled receipt reads'),
        (stalled_strict_power, [NO_SESSION, NO_DEADLINE], 'without reporting the unconfirmed page'),
        (retry_verifies, [SKIP_RETRY_VERIFICATION], 'cold Read'),
        (retry_commits_selection, [SKIP_RETRY_VERIFICATION], 'previous book selected'),
        (stalled_admission, [NO_ADMISSION_CHECK], 'late write'),
        (stalled_admission, [NO_DEFERRED_RETURN], 'published a Home destination'),
        (cold_restore_control, [NO_DURABLE_RESTORE], 'cold boot did not restore'),
        (stalled_receipt, [DROP_TIMED_OUT_PAGE], 'lost the pending page'),
    ):
        problem = case(rust_preview.control(edits, optimize=False))
        if not problem or expected not in problem:
            raise SystemExit(f'FAIL control {case.__name__}: expected {expected!r}, got {problem!r}')
        print(f'PASS control {case.__name__}: {problem}')


if __name__ == '__main__':
    main()
