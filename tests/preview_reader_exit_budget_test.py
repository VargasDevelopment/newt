#!/usr/bin/env python3
"""A stalled reader exit leaves the shown page pending for Read (#236)."""
from pathlib import Path
import sys
import tempfile

from preview_reader_cancel_test import (
    ACTION_TOTAL, BACK, BUDGET_US, CONFIRM, HOME, NO_SESSION, POWER, RIGHT,
    TO_CHAPTER_END, check, diag_of, jump_setup, read_problem, reopened, run, rust_preview, screen_of, seed,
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
                  # Keep the menu's idle checkpoint from writing this page.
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
        if reopened(binary, d) != (book, *saved):
            return 'the exit wrote a page after its receipt reload ran out of time'
        if problem := read_problem(run(binary, d, keys + (BACK,), faults), book, page):
            return f'Read lost the pending page and opened {problem}'


def stalled_strict_power(binary):
    """Without a session, Power's exit probes the selected book descriptor."""
    with tempfile.TemporaryDirectory(prefix='newt-exit-strict-') as td:
        d = Path(td)
        book, *saved = seed(binary, d, 'healthy', 0)
        shown = diag_of(run(binary, d, TO_CHAPTER_END))
        page = [shown['actual_spine'], shown['actual_character']]
        keys = TO_CHAPTER_END + (POWER,)
        faults = {'card.slow': '/Books/', 'card.slow.operation': 'card-fstat',
                  'card.slow.skip': '1', 'card.after_press': str(len(keys)), 'card.trace': '/Books/'}
        log = run(binary, d, keys, faults)
        assert max(map(int, ACTION_TOTAL.findall(log))) >= BUDGET_US, log
        assert (d / 'exit.txt').read_text().strip() == 'sleep'
        if 'storage-warning=1' not in log:
            return 'Power slept without reporting the unconfirmed page'
        if reopened(binary, d) != (book, *saved):
            return 'Power wrote the page after the descriptor probe ran out of time'
        if problem := read_problem(run(binary, d, keys + (rust_preview.WAKE,), faults), book, page):
            return f'Power lost the pending page on warm wake and opened {problem}'


NO_DEADLINE = (
    'reader_image_exit.rs',
    'millis().wrapping_sub(self.started) >= self.limit',
    'false',
)
DROP_TIMED_OUT_PAGE = (
    'reader_image_action.rs',
    'if !pending && !retry_exit.is_some_and(|budget| budget.expired()) {',
    'if retry_exit.is_some_and(|budget| budget.expired()) || !pending {',
)


def main():
    binary = rust_preview.FIRMWARE if len(sys.argv) == 2 else rust_preview.build()
    check(stalled_receipt, binary)
    check(stalled_strict_power, rust_preview.control([NO_SESSION], optimize=False))

    if not negative_controls(__file__):
        return
    for case, edits, expected in (
        (stalled_receipt, [NO_DEADLINE], 'stalled receipt reads'),
        (stalled_strict_power, [NO_SESSION, NO_DEADLINE], 'without reporting the unconfirmed page'),
        (stalled_receipt, [DROP_TIMED_OUT_PAGE], 'lost the pending page'),
    ):
        problem = case(rust_preview.control(edits, optimize=False))
        if not problem or expected not in problem:
            raise SystemExit(f'FAIL control {case.__name__}: expected {expected!r}, got {problem!r}')
        print(f'PASS control {case.__name__}: {problem}')


if __name__ == '__main__':
    main()
