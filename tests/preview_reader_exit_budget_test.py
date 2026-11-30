#!/usr/bin/env python3
"""A stalled reader exit leaves the shown page pending for Read (#236)."""
from io import BytesIO
from pathlib import Path
import shutil
import sys
import tempfile
import zipfile

from preview_reader_cancel_test import (
    ACTION_TOTAL, BACK, BUDGET_US, CONFIRM, HOME, NO_SESSION, POWER, RIGHT,
    TO_CHAPTER_END, check, diag_of, jump_setup, page_turn_fixtures, preview_driver, read_problem,
    reopened, run, rust_preview, screen_of, seed,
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


def replaced_strict_back(binary):
    """A same-size replacement must not get progress from the still-open descriptor."""
    with tempfile.TemporaryDirectory(prefix='newt-exit-replacement-') as td:
        d = Path(td)
        preview_driver.world(binary, d, preview_driver.parse(['--library-fixture', 'empty']))
        path = 'Newt/Books/book.epub'
        book = d / 'card' / path
        book.parent.mkdir(parents=True, exist_ok=True)
        contents = BytesIO(page_turn_fixtures.build_book('l'))
        with zipfile.ZipFile(contents, 'a') as archive:
            archive.comment = b'first'
        original = contents.getvalue()
        replacement = original[:-5] + b'other'
        book.write_bytes(original)
        run(binary, d, (CONFIRM, CONFIRM, BACK), from_seed=False)
        shutil.copytree(d / 'card', d / 'seed-card')
        record, = (d / 'card/Newt/State').glob('nb*.nrs')
        saved = record.read_bytes()
        keys = TO_CHAPTER_END + (BACK,)
        clean = run(binary, d, keys)
        assert screen_of(clean) == HOME and record.read_bytes() != saved, clean

        source = d / 'replacement.epub'
        source.write_bytes(replacement)
        log = run(binary, d, keys, {'card.replace': f'/newt-sd/{path}', 'card.replace.press': str(len(keys))})
        assert book.read_bytes() == replacement
        if screen_of(log) != HOME:
            return f'replacing the book left screen {screen_of(log)}'
        if record.read_bytes() != saved:
            return 'Back wrote the original book’s page after the book was replaced'


BYPASS_IDENTITY = (
    'reader_image_exit.rs',
    'if !strict_exit_matches(&mut source_native, selection, cancel, &yield_now) {',
    'if false && !strict_exit_matches(&mut source_native, selection, cancel, &yield_now) {',
)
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
    strict = rust_preview.control([NO_SESSION], optimize=False)
    check(stalled_strict_power, strict)
    check(replaced_strict_back, strict)

    if not negative_controls(__file__):
        return
    for case, edits, expected in (
        (stalled_receipt, [NO_DEADLINE], 'stalled receipt reads'),
        (stalled_strict_power, [NO_SESSION, NO_DEADLINE], 'without reporting the unconfirmed page'),
        (stalled_receipt, [DROP_TIMED_OUT_PAGE], 'lost the pending page'),
        (replaced_strict_back, [NO_SESSION, BYPASS_IDENTITY], 'after the book was replaced'),
    ):
        problem = case(rust_preview.control(edits, optimize=False))
        if not problem or expected not in problem:
            raise SystemExit(f'FAIL control {case.__name__}: expected {expected!r}, got {problem!r}')
        print(f'PASS control {case.__name__}: {problem}')


if __name__ == '__main__':
    main()
