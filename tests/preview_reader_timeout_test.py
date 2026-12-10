#!/usr/bin/env python3
"""Real-firmware preview tests of an action that runs out of time (#199), with
negative controls. A Contents load or jump goes Home as Back does, with the
shown page saved; a page it couldn't save is dropped; Power still sleeps. A
turn into another chapter keeps its page open (#228).

It uses the card, stall and Home helpers of preview_reader_cancel_test.py.
"""
import sys
import tempfile
from pathlib import Path

from preview_reader_cancel_test import (
    BACK, CONFIRM, CROSS_CHAPTER_TURN, HOME, LEFT, LIBRARY, NO_SESSION, POWER, READER, RIGHT,
    TO_CHAPTER_END, TO_OTHER_BOOK,
    check, check_controls, diag_of, jump_setup, other_book_problem, preview_driver, read_problem, reopened, run,
    rust_preview, screen_of, seed, timeout_stall,
)
from preview_reader_stale_press_test import IDLE_BEFORE_DRAIN
from gate_tier import negative_controls


def timed_out_action_goes_home(binary):
    """A Contents load or jump that runs out of time shows the Home that Back
    shows, with the page saved and the book closed; Read and Books work."""
    with tempfile.TemporaryDirectory(prefix='newt-timeout-home-') as td:
        d = Path(td)
        book, saved, page, *actions, record = jump_setup(binary, d)
        # The timed-out action's close, rather than idle, must save the turn.
        preview_driver.write_conf(d, {'script.next-press-ms': '1500', 'script.next-press-after': '2'})
        run(binary, d, actions[0][:2] + (BACK,))
        home = (d / 'frame.pbm').read_bytes()
        for what, keys in zip(('load', 'jump'), actions):
            stall = timeout_stall(binary, d, keys)
            log = run(binary, d, keys, stall)
            if screen_of(log) != HOME or diag_of(log).get('reader_open') == '1':
                return f'a timed-out {what} ended on screen {screen_of(log)} with {diag_of(log)}'
            if (d / 'frame.pbm').read_bytes() != home:
                return f'a timed-out {what} shows another Home than Back does'
            if list(reopened(binary, d)) != [book, *page]:
                return f'a timed-out {what} did not save the shown page {page}'
            if problem := read_problem(run(binary, d, keys + (BACK,), stall), book, page):
                return f'Read after a timed-out {what}: {problem}'
            if problem := other_book_problem(run(binary, d, keys + TO_OTHER_BOOK, stall), book):
                return f'Books after a timed-out {what}: {problem}'


def timed_out_turn_keeps_page(binary):
    """A Next or Previous into another chapter that runs out of time keeps the
    book open on the same frame, also into a long chapter. The next press turns, and Back saves the page for a cold boot.
    The same read failing outright still closes the book."""
    with tempfile.TemporaryDirectory(prefix='newt-timeout-turn-') as td:
        d = Path(td)
        book, *_ = seed(binary, d, 'healthy', 0)
        for what, keys in (('Next', TO_CHAPTER_END + (CROSS_CHAPTER_TURN,)),
                           ('Previous', TO_CHAPTER_END + (CROSS_CHAPTER_TURN, LEFT))):
            if problem := turn_keeps_page(binary, d, book, what, keys):
                return problem
    with tempfile.TemporaryDirectory(prefix='newt-timeout-long-turn-') as td:
        d = Path(td)
        book, _, _, load, _, _ = jump_setup(binary, d)
        # The fourth Contents row opens the second chapter; Previous from
        # there lays out the long first chapter's last page.
        keys = load + (RIGHT,) * 4 + (CONFIRM, LEFT)
        return turn_keeps_page(binary, d, book, 'long Previous', keys)


def turn_keeps_page(binary, d, book, what, keys):
    """One cross-chapter turn of timed_out_turn_keeps_page."""
    shown = diag_of(run(binary, d, keys[:-1]))
    page = [shown['actual_spine'], shown['actual_character']]
    frame = (d / 'frame.pbm').read_bytes()
    turned = diag_of(run(binary, d, keys))
    assert turned['actual_spine'] != page[0], (what, turned)
    stall = timeout_stall(binary, d, keys)
    if problem := read_problem(run(binary, d, keys, stall), book, page):
        return f'a timed-out {what} showed {problem}'
    if (d / 'frame.pbm').read_bytes() != frame:
        return f'a timed-out {what} changed the shown frame'
    target = [turned['actual_spine'], turned['actual_character']]
    if problem := read_problem(run(binary, d, keys + keys[-1:], stall), book, target):
        return f'{what} again after a timeout showed {problem}'
    # Idle may already have saved the page; the exit itself must write too.
    trace = {'card.trace': '/newt-sd/Newt/State/nb', 'card.trace.time': '1', 'card.trace.calls': '1'}
    log = run(binary, d, keys + (BACK,), {**stall, **trace})
    _, press, after_back = (d / 'card-trace.txt').read_text().rpartition(' physical ')
    if screen_of(log) != HOME or not press or ' card-write ' not in after_back:
        return f'Back after a timed-out {what} did not save on its way Home (screen={screen_of(log)})'
    if list(reopened(binary, d)) != [book, *page]:
        return f'Back after a timed-out {what} did not save the shown page {page}'
    failed = run(binary, d, keys, {**stall, 'card.slow.ms': '0', 'card.slow.eio': '1'})
    if screen_of(failed) != READER or diag_of(failed).get('reader_open') == '1':
        return f'a failed {what} read left the book open ({screen_of(failed)}, {diag_of(failed)})'


def power_timeout_sleeps(binary):
    """Power whose own work ran out of time in the menu still sleeps."""
    with tempfile.TemporaryDirectory(prefix='newt-power-timeout-') as td:
        d = Path(td)
        book, saved, page, load, *_ = jump_setup(binary, d)
        log = run(binary, d, load[:3] + (POWER,))
        exit_kind = (d / 'exit.txt').read_text().strip()
        if exit_kind != 'sleep':
            return f'a timed-out Power press in the menu ended {exit_kind!r} on screen {screen_of(log)}'


def unsaved_page_is_dropped(binary):
    """When the close can't save the page, Read opens the saved one and Books
    opens another book, also after a sleep. A position that was already pending
    before the load stays pending, and Books refuses another book."""
    with tempfile.TemporaryDirectory(prefix='newt-timeout-unsaved-') as td:
        d = Path(td)
        book, saved, page, load, jump, record = jump_setup(binary, d)
        # Enter Contents before the page has the quiet time needed to save.
        preview_driver.write_conf(d, {'script.next-press-ms': '1500', 'script.next-press-after': '2'})
        refuse = {'store.refuse': f'card-write:/newt-sd/Newt/State/{record}'}
        # Only this book's progress writes from the Contents load on fail.
        once = {**timeout_stall(binary, d, load), **refuse, 'store.refuse.after': str(len(load))}
        log = run(binary, d, load, once)
        if screen_of(log) != HOME:
            return f'a timed-out load with its save refused ended on screen {screen_of(log)}'
        assert list(reopened(binary, d)) == [book, *saved], 'the close saved the page'
        for what, then in (('', ()), ('a sleep and ', (POWER, rust_preview.WAKE))):
            if problem := read_problem(run(binary, d, load + then + (BACK,), once), book, saved):
                return f'after an unsaved timeout, {what}Read opened {problem}'
            if problem := other_book_problem(run(binary, d, load + then + TO_OTHER_BOOK, once), book):
                return f'after an unsaved timeout, {what}Books opened {problem}'
        # The exit before the load already left the page pending.
        pending = load[:2] + (BACK, BACK) + load[2:]
        twice = {**timeout_stall(binary, d, pending), **refuse, 'store.refuse.after': '3'}
        log = run(binary, d, pending + TO_OTHER_BOOK, twice)
        if screen_of(log) != LIBRARY or diag_of(log).get('reader_open') == '1':
            return f'Books opened over a pending position (screen={screen_of(log)}, {diag_of(log)})'
        if problem := read_problem(run(binary, d, pending + (BACK,), twice), book, page):
            return f'Read over a pending position opened {problem}'


# #199: a timed-out action leaves its closed reader on screen.
STAYS_IN_READER = (
    'reader_image_action.rs',
    'if !from_panel || !timed_out',
    'if true || !from_panel || !timed_out',
)
# #228: the receipt a timed-out read invalidated stays invalid.
RECEIPT_KEPT_INVALID = (
    'reader_image_operation.rs',
    'if reload_owed {',
    'if false {',
)
# #228: a turn its own timeout failed latches a book failure, which closes
# the reader over a strict source.
STOP_LATCHES_TURN = (
    'reader-ui/src/external_owner.rs',
    'if result != Status::Ok && reader.opened() && stopped() {',
    'if false {',
)
# #199: a timed-out exit takes the live-reader loan.
TIMED_OUT_EXIT_TAKES_LOAN = (
    'reader_image_action.rs',
    '|| (self.closed_exit == ClosedExit::TimedOut && matches!(action, Action::Back | Action::Sleep)) {',
    '|| false {',
)
# #199: a timed-out exit loses the save a cancelled exit keeps.
TIMED_OUT_EXIT_REFUSED = (
    'reader_image_exit.rs',
    'core::mem::replace(&mut self.closed_exit, ClosedExit::None) != ClosedExit::None;',
    'core::mem::replace(&mut self.closed_exit, ClosedExit::None) == ClosedExit::Cancelled;',
)
# An open owner's timeout clears the exit state, as before #199.
TIMED_OUT_CLEARED_WHILE_OPEN = (
    'reader_image_action.rs',
    '        if timed_out {\n            self.closed_exit = ClosedExit::TimedOut;',
    '        if timed_out && !live {\n            self.closed_exit = ClosedExit::TimedOut;',
)
# Power's own work reads no card in the preview, so this stands in for a stall
# there: it runs the action out of time.
POWER_TIMES_OUT = (
    'reader_image_action.rs',
    'match self.operate_action_image(home, ui, logical, events, action, cache_first) {',
    'let result = self.operate_action_image(home, ui, logical, events, action, cache_first);\n'
    '            if action == Action::Sleep { events.control.cancelled_at(millis().wrapping_add(20_001)); }\n'
    '            match result {',
)
# #199: an action that left the reader's screen goes Home too.
SLEEP_GOES_HOME = (
    'reader_image_action.rs',
    '\n                || ui.app.screen != Screen::EpubReading {',
    ' {',
)
RECOVERY_CLEAR = 'if !pending {\n                    self.recovery = None;\n                }'
# #199: a page the close couldn't save stays pending.
UNSAVED_STAYS = (
    'reader_image_action.rs',
    RECOVERY_CLEAR,
    'let _ = pending;',
)
# #199: the timeout drops a position that was already pending.
PENDING_DROPPED = (
    'reader_image_action.rs',
    RECOVERY_CLEAR,
    'let _ = pending; self.recovery = None;',
)
# #199: presses after Home showed still do nothing.
NEVER_CLEARED = (
    'app_runtime/run_loop.rs',
    'if home_painted { ui.home_unseen = false; }',
    'let _ = home_painted;',
)


def main():
    binary = rust_preview.FIRMWARE if len(sys.argv) == 2 else rust_preview.build()
    strict = rust_preview.control([NO_SESSION], optimize=False)
    check(timed_out_action_goes_home, binary)
    check(timed_out_action_goes_home, strict)
    check(unsaved_page_is_dropped, binary)
    check(timed_out_turn_keeps_page, binary)
    check(timed_out_turn_keeps_page, strict)
    check(power_timeout_sleeps, rust_preview.control([POWER_TIMES_OUT], optimize=False))
    if not negative_controls(__file__):
        return
    check_controls(
        (timed_out_action_goes_home, [STAYS_IN_READER], 'stays-in-reader'),
        # Without its clear, skipping idle would loop instead of failing the test.
        (timed_out_action_goes_home, [NEVER_CLEARED, IDLE_BEFORE_DRAIN], 'never-cleared'),
        # A timed-out turn keeps a strict owner open (#228); a timed-out load
        # still closes it, so its exit must refuse the live loan yet save.
        (timed_out_action_goes_home, [NO_SESSION, TIMED_OUT_EXIT_TAKES_LOAN], 'timed-out-exit-takes-loan'),
        (timed_out_action_goes_home, [NO_SESSION, TIMED_OUT_EXIT_REFUSED], 'timed-out-exit-refused'),
        # A timed-out turn's reload lets its live exit save (#228), but a
        # Contents jump that times out over an open owner still leaves.
        (timed_out_action_goes_home, [TIMED_OUT_CLEARED_WHILE_OPEN], 'timed-out-cleared-while-open'),
        (power_timeout_sleeps, [POWER_TIMES_OUT, SLEEP_GOES_HOME], 'sleep-goes-home'),
        (unsaved_page_is_dropped, [UNSAVED_STAYS], 'unsaved-stays'),
        (unsaved_page_is_dropped, [PENDING_DROPPED], 'pending-dropped'),
        (timed_out_turn_keeps_page, [RECEIPT_KEPT_INVALID], 'receipt-kept-invalid'),
    )
    latched = rust_preview.control([NO_SESSION], optimize=False, dependencies=[STOP_LATCHES_TURN])
    if not (problem := timed_out_turn_keeps_page(latched)):
        raise SystemExit('FAIL control stop-latches-turn: timed_out_turn_keeps_page did not notice')
    print(f'PASS control stop-latches-turn: {problem}')


if __name__ == '__main__':
    main()
