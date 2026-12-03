#!/usr/bin/env python3
"""A stalled reader exit leaves the shown page pending for Read (#236)."""
from pathlib import Path
import re
import shutil
import sys
import tempfile

from preview_reader_cancel_test import (
    ACTION_TOTAL, BACK, BUDGET_US, CONFIRM, HOME, NO_SESSION, POWER, REFRESHES, RIGHT,
    TO_CHAPTER_END, TO_OTHER_BOOK, check, diag_of, jump_setup, read_problem, reopened, run,
    rust_preview, screen_of, seed, selected_book,
)
from gate_tier import negative_controls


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
    '                    self.finish_verification_image(home, ui, logical, events, false);',
    '                    if !retry_exit { self.finish_verification_image(home, ui, logical, events, false); }',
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


def main():
    binary = rust_preview.FIRMWARE if len(sys.argv) == 2 else rust_preview.build()
    for case in (stalled_receipt, retry_verifies, retry_commits_selection, stalled_admission):
        check(case, binary)
    check(stalled_strict_power, rust_preview.control([NO_SESSION], optimize=False))

    if not negative_controls(__file__):
        return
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
