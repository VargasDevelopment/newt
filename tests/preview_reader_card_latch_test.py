#!/usr/bin/env python3
"""Real-firmware preview tests for #199's three cancel invariants, with
negative controls. Split from preview_reader_cancel_test.py, whose helpers it
shares, so each file keeps its own CPU budget.

A. Card access: after a cancel, the card latch refuses every card call until
   a budgeted reload reads the source again. A press reloads first, then acts.
   - Back after a strict-fallback Contents timeout whose reload stalls goes
     Home within its budget and writes nothing: no unbounded hash.
   - Power after a Contents timeout whose reload stalls sleeps, and the
     Sleeping paint reads no statistics ledger.
B. "Seen" is about content: Back to Menu publishes a frame without the list,
   so a Select queued behind Contents again opens no row.
C. After a timeout the screen matches the reader's state, and a due
   checkpoint's reload lays out and repaints nothing.
"""
from pathlib import Path
import shutil
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / 'tools'), str(ROOT / 'rust/host/preview'), str(ROOT / 'tests')]
import page_turn_fixtures  # noqa: E402
import preview_driver  # noqa: E402
import rust_preview  # noqa: E402
from gate_tier import negative_controls  # noqa: E402
from preview_reader_cancel_test import (  # noqa: E402
    ACTION_TOTAL, BACK, BUDGET_US, CONFIRM, GENERATION, HOME, POWER, QUEUED, RIGHT, SEAL_FAILS,
    TO_CHAPTER_END, CROSS_CHAPTER_TURN, WAIT_MINUTE, card_trace, cold_boot, contents_timeouts, diag_of,
    first_refresh_after, jump_setup, reopened, run, screen_of, seed, shows_loading,
)


def page_of(log):
    shown = diag_of(log)
    return [shown['actual_spine'], shown['actual_character']]


def body_inked(directory):
    """Whether the frame's middle band, where a page's text and every panel's
    rows sit, holds any ink: never a page body left blank."""
    _, size, bits = (directory / 'frame.pbm').read_bytes().split(b'\n', 2)
    width, height = map(int, size.split())
    row = width // 8
    return any(bits[height // 4 * row:height * 3 // 4 * row])


def strict_back_after_timeout_writes_nothing(binary):
    """Over the strict fallback, Back after a timed-out Contents load reloads
    by hashing the book again, under the press budget. When every read
    stalls, Back still goes Home and writes nothing, so a cold boot restores
    the last saved page; an unbounded hash would read past the stalls and
    save (#199)."""
    with tempfile.TemporaryDirectory(prefix='newt-latch-strict-back-') as td:
        d = Path(td)
        book, saved, page, to_row = jump_setup(binary, d, strict=True)
        name, keys, stall = next(contents_timeouts(binary, d, to_row, '/Books/'))
        # A due checkpoint's idle reload may take a stall before the press
        # does, so every reload stalls, not just the next one.
        log = run(binary, d, keys + (BACK,), {**stall, 'card.slow.count': '9'})
        if screen_of(log) != HOME:
            return f'Back after a strict Contents timeout did not go Home (screen={screen_of(log)})'
        got = reopened(binary, d)
        if list(got) != [book, *saved]:
            return (f'Back after a strict Contents timeout whose reload stalled restored {got}, '
                    f'not the saved page {[book, *saved]}: its reload read past the press budget')


def stats_setup(binary, d):
    """A one-book card with counted reading and the Week sleep extra on, then
    Read and one turn. Returns (run, keys to that page, to_row)."""
    preview_driver.world(binary, d, preview_driver.parse(['--library-fixture', 'empty']))
    books = d / 'card/Newt/Books'
    books.mkdir(parents=True, exist_ok=True)
    (books / 'book-l.epub').write_bytes(page_turn_fixtures.build_book('l'))
    preview_driver.seed_statistics(binary, d, 'ready')
    week = preview_driver.SCREENS['device'] + preview_driver.action_codes('next,next,activate,next,activate,back,back')
    preview_driver.play(binary, d, week)
    shutil.copytree(d / 'card', d / 'seed-card')
    clock = preview_driver.clock_registers(*preview_driver.TODAY, 21, 30)

    # cold_boot forgets the clock, so each run sets it again.
    def at_night(binary, d, keys, conf=None):
        shutil.rmtree(d / 'card')
        shutil.copytree(d / 'seed-card', d / 'card')
        cold_boot(d, conf)
        (d / 'clock.bin').write_bytes(clock)
        return rust_preview.run(binary, d, keys, 'power-on')[1]
    to_page = (BACK, RIGHT)
    return at_night, to_page, to_page + (CONFIRM, RIGHT, CONFIRM)


def sleep_after_timeout_reads_no_ledger(binary):
    """Power after a timed-out Contents load whose reloads stall too still
    sleeps, and the latch refuses the Sleeping paint's statistics read, so
    it draws its form without them (#199)."""
    with tempfile.TemporaryDirectory(prefix='newt-latch-sleep-') as td:
        d = Path(td)
        at_night, to_page, to_load = stats_setup(binary, d)
        trace = {'card.trace': '/Newt/'}
        at_night(binary, d, to_page + (POWER,), trace)
        assert any('/Stats/' in path for _, path, _ in card_trace(d)), 'the Sleeping paint reads no ledger'
        for after in range(1, 64):
            stall = {'card.slow': '/Imported/', 'card.after_refresh': str(after)}
            if int(ACTION_TOTAL.findall(at_night(binary, d, to_load, stall))[-1]) >= BUDGET_US:
                break
        else:
            raise AssertionError('no stall runs the Contents load out of time')
        at_night(binary, d, to_load + (POWER,), {**stall, **trace, 'card.slow.count': '9'})
        exit_kind = (d / 'exit.txt').read_text().strip() if (d / 'exit.txt').exists() else ''
        if exit_kind != 'sleep':
            return f'Power after a Contents timeout did not sleep (exit={exit_kind!r})'
        rows = card_trace(d)
        stalled = min(at for op, _, at in rows if op == 'stall')
        ledger = [(op, path) for op, path, at in rows if '/Stats/' in path and at > stalled]
        if ledger:
            return f'the Sleeping paint after a failed reload reached the ledger ({ledger[0][0]} {ledger[0][1]})'


def menu_frame_leaves_list_unseen(binary):
    """After a timed-out Contents load, the Select that loads the list with a
    Select and Back queued behind it, so the list never paints; then Menu,
    whose frame publishes, and Contents again with a Select queued behind
    it. No frame ever showed the list, so that Select opens no row (#199)."""
    with tempfile.TemporaryDirectory(prefix='newt-latch-seen-') as td:
        d = Path(td)
        book, saved, page, to_row = jump_setup(binary, d)
        name, keys, stall = next(contents_timeouts(binary, d, to_row, '/Index/'))
        shown = page_of(run(binary, d, keys + (CONFIRM, QUEUED, CONFIRM, QUEUED, BACK, RIGHT, CONFIRM, QUEUED, CONFIRM), stall))
        if shown != page:
            return f'a Select after a published Menu frame opened a row the reader never saw ({shown}, not {page})'


def timeouts_keep_screen_and_reload_repaints_nothing(binary):
    """A timed-out turn and a timed-out Contents load each publish one frame
    with a body, never Loading or a blank page. Idle work's due checkpoint
    then reloads the source and publishes no frame (#199)."""
    with tempfile.TemporaryDirectory(prefix='newt-latch-turn-screen-') as td:
        d = Path(td)
        seed(binary, d, 'healthy', 0)
        stall = {'card.slow': '/Books/', 'card.after_refresh': first_refresh_after(binary, d, TO_CHAPTER_END)}
        cases = [('turn', TO_CHAPTER_END + (CROSS_CHAPTER_TURN,), stall)]
        problem = screen_and_idle(binary, d, cases)
        if problem:
            return problem
    with tempfile.TemporaryDirectory(prefix='newt-latch-contents-screen-') as td:
        d = Path(td)
        book, saved, page, to_row = jump_setup(binary, d)
        return screen_and_idle(binary, d, [next(contents_timeouts(binary, d, to_row, '/Index/'))])


def screen_and_idle(binary, d, cases):
    for name, keys, stall in cases:
        what = f'a timed-out {name}'
        before = int(GENERATION.findall(run(binary, d, keys[:-1]))[-1])
        log = run(binary, d, keys + (WAIT_MINUTE,), {**stall, 'card.trace': '/Cache/'})
        if not any(op == 'open' and path.endswith('.receipt') for op, path, _ in card_trace(d)):
            raise AssertionError(f'idle work never reloaded the receipt after {what}')
        # The press publishes its one frame. A checkpoint reload's repaint
        # would add one even when its pixels match.
        if int(GENERATION.findall(log)[-1]) != before + 1:
            return f'idle work repainted after {what} once its checkpoint reloaded the source'
        if shows_loading(d) or not body_inked(d):
            return f'{what} left {"Loading" if shows_loading(d) else "a blank page body"} on screen'


# A reload with no deadline, as `NoCancel` once gave the exit.
UNBOUNDED_RELOAD = (
    'reader_image_verification.rs',
    'Deadline::start(millis, newt_input_policy::OPEN_BUDGET_MS, &stop)',
    'Deadline::start(millis, u32::MAX, &stop)',
)
# The latch never closes, so card work after a failed reload reaches the card.
NO_LATCH = (
    'reader_image_source_loan.rs',
    'newt_native_storage::card_latch::set_closed(state.closed_by_cancel());',
    '',
)
# Every published frame counts as showing the list, as round 7 did.
ANY_FRAME_SHOWS_LIST = (
    'reader_image_paint.rs',
    '        self.reader_ui.shown();\n',
    '        self.reader_ui.frame_lists = true;\n        self.reader_ui.shown();\n',
)
# A due checkpoint's reload repaints from the book, as round 7 did.
RELOAD_REPAINTS = (
    'reader_image_work.rs',
    'CheckpointGate::Reloaded => self.reader_ui.memory_until_press = true,',
    'CheckpointGate::Reloaded => return true,',
)


def check(case, binary):
    problem = case(binary)
    if problem:
        raise SystemExit(f'FAIL {case.__name__}: {problem}')
    print(f'PASS {case.__name__}')


def main():
    binary = rust_preview.FIRMWARE if len(sys.argv) == 2 else rust_preview.build()
    strict = rust_preview.control([SEAL_FAILS], optimize=False)
    check(strict_back_after_timeout_writes_nothing, strict)
    check(sleep_after_timeout_reads_no_ledger, binary)
    check(menu_frame_leaves_list_unseen, binary)
    check(timeouts_keep_screen_and_reload_repaints_nothing, binary)
    if not negative_controls(__file__):
        return
    for case, edits, label in (
        (strict_back_after_timeout_writes_nothing, [SEAL_FAILS, UNBOUNDED_RELOAD], 'unbounded-reload'),
        (sleep_after_timeout_reads_no_ledger, [NO_LATCH], 'no-latch-sleep'),
        (menu_frame_leaves_list_unseen, [ANY_FRAME_SHOWS_LIST], 'any-frame-shows-list'),
        (timeouts_keep_screen_and_reload_repaints_nothing, [RELOAD_REPAINTS], 'reload-repaints'),
    ):
        problem = case(rust_preview.control(edits, optimize=False))
        if not problem:
            raise SystemExit(f'FAIL control {label}: {case.__name__} did not notice')
        print(f'PASS control {label}: {problem}')


if __name__ == '__main__':
    main()
