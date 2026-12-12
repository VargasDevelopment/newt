#!/usr/bin/env python3
"""Real-firmware preview tests of a Reading settings Save that runs out of
time (#238), with negative controls. It goes Home with the book closed and the
settings saved, and Read opens the page under them.

- A page the Save wrote first is on the card, and Books opens another book.
- A page it didn't surely write stays pending, so Books waits for Read: the
  time ran out before the write, the card refused the write, or both.

A Save begun on an already closed reader stays there, as after a failed open.
Back during a reopen after a verified save publishes Home (#251). Power
during the same reopen keeps the reading destination.
"""
from pathlib import Path
import argparse
import shutil
import sys
import tempfile

from preview_reader_cancel_test import (
    ACTION_TOTAL, BACK, BUDGET_US, CONFIRM, DOWN, HOME, LIBRARY, POWER, QUEUED, READER, RIGHT, TO_OTHER_BOOK,
    check, diag_of, jump_setup, other_book_problem, preview_driver, read_problem, run, rust_preview, screen_of,
)
from gate_tier import negative_controls
from preview_driver import WAIT_MINUTE

# From a page: the menu, then Reading settings on its Orientation row.
TO_SETTINGS = (CONFIRM, RIGHT, RIGHT, CONFIRM)
# From that row: change text size or orientation, then Save.
CHANGES = {'text size': (RIGHT, CONFIRM, RIGHT, RIGHT, RIGHT, RIGHT, CONFIRM),
           'orientation': (CONFIRM, RIGHT, RIGHT, RIGHT, RIGHT, RIGHT, CONFIRM)}


class Saves:
    """A card and preferences to play Saves of one change on, from a page only
    the Save writes. `verified` ends on the Save of a book idle work verified;
    `unverified` queues a press ahead of that work, so the Save verifies it."""

    def __init__(self, binary, directory, what):
        self.binary, self.directory, self.what = binary, directory, what
        self.book, saved, page, load, _, record = jump_setup(binary, directory)
        self.record = directory / 'card/Newt/State' / record
        self.refuse_page = f'card-write:/newt-sd/Newt/State/{record}'
        shutil.copytree(directory / 'nvs', directory / 'seed-nvs')
        presses = load[:2] + TO_SETTINGS + CHANGES[what]
        self.verified = presses
        self.unverified = presses[:1] + tuple(key for press in presses[1:-1] for key in (QUEUED, press)) + presses[-1:]
        log = self.play(self.verified)
        clean = diag_of(log)
        assert (screen_of(log), clean.get('reader_open'), clean.get('current_book')) == (READER, '1', self.book), clean
        self.want = [clean['actual_spine'], clean['actual_character']]
        # Otherwise lost settings or a lost page would pass.
        assert self.want[1] not in (saved[1], page[1]), (saved, page, self.want)

    def play(self, keys, faults=None):
        shutil.rmtree(self.directory / 'nvs')
        shutil.copytree(self.directory / 'seed-nvs', self.directory / 'nvs')
        return run(self.binary, self.directory, keys, faults)

    def stall(self, keys, skip='0', refuse=''):
        """The faults that stall the Save's book read number `skip` past its
        budget and, from the Save on, fail the card writes `refuse` names."""
        return {'card.slow': '/Books/', 'card.slow.skip': skip, 'card.after_press': str(len(keys)), 'telemetry': 'none',
                'store.refuse': refuse, 'store.refuse.after': str(len(keys))}

    def wrote_page(self):
        seed = self.directory / 'seed-card/Newt/State' / self.record.name
        return self.record.read_bytes() != seed.read_bytes()

    def cold_home_problem(self):
        cold = run(self.binary, self.directory, (), from_seed=False)
        if screen_of(cold) != HOME or diag_of(cold).get('reader_open') == '1':
            return f'cold boot did not start on Home (screen {screen_of(cold)})'
        read = run(self.binary, self.directory, (BACK,), from_seed=False)
        if problem := read_problem(read, self.book, self.want):
            return f'cold Read lost the saved page or settings: {problem}'

    def home_problem(self, keys, faults):
        log = self.play(keys, faults)
        assert max(map(int, ACTION_TOTAL.findall(log))) >= BUDGET_US, f'a Save of {self.what} did not run out of time'
        if screen_of(log) != HOME or diag_of(log).get('reader_open') == '1':
            return f'a Save of {self.what} ended on screen {screen_of(log)} with {diag_of(log)}'

    def pending_problem(self, keys, faults, *, sleep=False):
        """What is wrong with the pending position after a timed-out Save."""
        for after, then in (('', ()), ('a sleep and ', (POWER, rust_preview.WAKE)))[:1 + sleep]:
            if problem := read_problem(self.play(keys + then + (BACK,), faults), self.book, self.want):
                return f'after a Save of {self.what}, {after}Read opened {problem}'
        log = self.play(keys + TO_OTHER_BOOK, faults)
        if screen_of(log) != LIBRARY or diag_of(log).get('reader_open') == '1':
            return f'after a Save of {self.what}, Books opened over a pending position ({screen_of(log)}, {diag_of(log)})'


def each_change(case):
    def both(binary):
        for what in CHANGES:
            with tempfile.TemporaryDirectory(prefix='newt-save-timeout-') as td:
                if problem := case(Saves(binary, Path(td), what)):
                    return problem
    both.__name__ = case.__name__
    return both


@each_change
def saved_page_frees_books(saves):
    """The reflow ran out of time after the page was written."""
    keys = saves.verified
    stall = saves.stall(keys)
    if problem := saves.home_problem(keys, stall):
        return problem
    assert saves.wrote_page(), 'the page was not on the card'
    if problem := saves.cold_home_problem():
        return f'after a timed-out Save of {saves.what}, {problem}'
    if problem := read_problem(saves.play(keys + (BACK,), stall), saves.book, saves.want):
        return f'after a Save of {saves.what}, Read opened {problem}'
    if problem := other_book_problem(saves.play(keys + TO_OTHER_BOOK, stall), saves.book):
        return f'after a Save of {saves.what}, Books opened {problem}'


@each_change
def back_during_saved_reopen(saves):
    keys = saves.verified
    back = {'card.back': '/Books/', 'card.after_press': str(len(keys))}
    log = saves.play(keys, back)
    if screen_of(log) != HOME or diag_of(log).get('reader_open') == '1':
        return f'Back during {saves.what} reopen did not reach Home'
    assert saves.wrote_page(), 'Back arrived before the page checkpoint'

    problems = []
    if problem := saves.cold_home_problem():
        problems.append(problem)

    if problem := other_book_problem(saves.play(keys + TO_OTHER_BOOK, back), saves.book):
        problems.append(f'Books could not switch: {problem}')
    if problems:
        return f'after Back during {saves.what} reopen, ' + '; '.join(problems)


@each_change
def power_during_saved_reopen(saves):
    keys = saves.verified
    power = {'card.back': '/Books/', 'card.after_press': str(len(keys)), 'card.button': str(POWER)}
    log = saves.play(keys + (rust_preview.WAKE,), power)
    assert saves.wrote_page(), 'Power arrived before the page checkpoint'
    if problem := read_problem(log, saves.book, saves.want):
        return f'Power during {saves.what} reopen did not wake at the saved page: {problem}'
    saves.play(keys, power)
    assert (saves.directory / 'exit.txt').read_text().strip() == 'sleep'
    cold = run(saves.binary, saves.directory, (), from_seed=False)
    if problem := read_problem(cold, saves.book, saves.want):
        return f'cold boot after Power during {saves.what} reopen lost the reading destination: {problem}'


@each_change
def back_during_reopen_with_refused_writes(saves):
    keys = saves.verified
    # Refuse page writes from the first press so idle cannot first save the turn.
    for refuse, after, page_written in (
        (saves.refuse_page, '1', False),
        ('card-write:/newt-sd/Newt/State/newt-resume.nrs', str(len(keys)), True),
    ):
        back = {'card.back': '/Books/', 'card.after_press': str(len(keys)),
                'store.refuse': refuse, 'store.refuse.after': after}
        if screen_of(saves.play(keys, back)) != HOME:
            return f'Back during {saves.what} reopen with {refuse} did not reach Home'
        assert saves.wrote_page() == page_written, refuse
        if problem := saves.pending_problem(keys, back):
            return f'{refuse}: {problem}'


def early_timeout(saves, refuse='', *, sleep=False):
    keys = saves.unverified
    saves.play(keys)
    assert saves.wrote_page(), 'a Save that is in time writes the page'
    stall = saves.stall(keys, refuse=refuse)
    if problem := saves.home_problem(keys, stall):
        return problem
    assert not saves.wrote_page(), 'the time ran out after the page write'
    return saves.pending_problem(keys, stall, sleep=sleep)


@each_change
def early_timeout_stays_pending(saves):
    """The Save ran out of time verifying the book, before its page write."""
    return early_timeout(saves, sleep=True)


@each_change
def early_timeout_with_refused_writes_stays_pending(saves):
    """The same, and the card refuses the page from the Save on."""
    return early_timeout(saves, saves.refuse_page)


@each_change
def early_timeout_with_back_keeps_settings(saves):
    """Back as the time runs out, or on a file close after it, leaves the
    settings whole: Home, then Read under the new ones."""
    keys = saves.unverified
    for when in ('card.back', 'card.back.close'):
        back = {**saves.stall(keys), when: '/Books/'}
        if problem := saves.home_problem(keys, back):
            return f'{when}: {problem}'
        assert not saves.wrote_page(), 'the time ran out after the page write'
        if problem := read_problem(saves.play(keys + (BACK,), back), saves.book, saves.want):
            return f'{when}: after a Save of {saves.what}, Read opened {problem}'


@each_change
def refused_page_stays_pending(saves):
    """The card refused the page write, then the reflow ran out of time."""
    keys = saves.unverified
    # The book's first read verifies it; without a refusal the write is next.
    saves.play(keys, saves.stall(keys, '1'))
    assert saves.wrote_page(), 'the time ran out before the page write'
    stall = saves.stall(keys, '1', saves.refuse_page)
    if problem := saves.home_problem(keys, stall):
        return problem
    assert not saves.wrote_page(), 'the card took the page'
    return saves.pending_problem(keys, stall)


@each_change
def unconfirmed_save_stays_pending(saves):
    """The card has the page and refuses the writes after it, so only the
    pending position lets Read open the book."""
    keys = saves.verified
    stall = saves.stall(keys, refuse='card-write:/newt-sd/Newt/State/')
    if problem := saves.home_problem(keys, stall):
        return problem
    assert saves.wrote_page(), 'the page was not on the card'
    return saves.pending_problem(keys, stall)


def closed_sample_stays_in_reader(binary):
    """A Sample turn closed the reader over a page the idle save couldn't
    write. A Save whose reopen of it runs out of time stays, and Read opens
    that page."""
    with tempfile.TemporaryDirectory(prefix='newt-save-timeout-sample-') as td:
        d = Path(td)
        turned = (BACK, RIGHT)

        def play(keys, faults=None):
            preview_driver.world(binary, d, preview_driver.parse(['--library-fixture', 'empty']))
            return run(binary, d, keys, faults, from_seed=False)

        # The probe can checkpoint, so give it a separate NVS and card.
        probe = d / 'probe'
        preview_driver.world(binary, probe, preview_driver.parse(['--library-fixture', 'empty']))
        page = diag_of(run(binary, probe, turned, from_seed=False))
        assert page['reader_open'] == '1' and page['actual_character'] != '0', page
        want = [page['actual_spine'], page['actual_character']]
        closed = turned + (WAIT_MINUTE, RIGHT)
        keys = closed + (CONFIRM, CONFIRM, DOWN, DOWN, DOWN, DOWN, DOWN, CONFIRM)
        faults = {'store.refuse': 'nvs-set:newt_reader', 'xml.fail.after': str(len(closed)),
                  'xml.slow.after': str(len(keys))}
        before = diag_of(play(closed, faults))
        assert before['reader_open'] == '0', before
        log = play(keys, faults)
        assert max(map(int, ACTION_TOTAL.findall(log))) >= BUDGET_US, 'the Save did not run out of time'
        if screen_of(log) != READER or diag_of(log)['reader_open'] != '0':
            return f'a Save on a closed Sample ended on screen {screen_of(log)} with {diag_of(log)}'
        if problem := read_problem(play(keys + (BACK, BACK, BACK), faults), page['current_book'], want):
            return f'after a Save on a closed Sample, Read opened {problem}'


# A Save's reopen clears the exit that would let it go Home.
STAYS_IN_READER = (
    'reader_image_action.rs',
    '(self.opened() && self.closed_exit != ClosedExit::TimedOut)',
    'self.closed_exit != ClosedExit::TimedOut',
)
# A closed reader that still has progress counts as open.
CLOSED_LEAVES = (
    'reader_image_action.rs',
    'self.reader_ui.panel != ReaderPanel::Page && self.opened();',
    'self.reader_ui.panel != ReaderPanel::Page && self.has_progress();',
)
# A page the Save didn't write is dropped with its closed book.
UNSAVED_DROPPED = (
    'reader_image_checkpoint.rs',
    'if !home_exit_owed || !self.saves.checkpoint_saved() || self.saves.page_unconfirmed() {\n'
    '            return;',
    'if !home_exit_owed || !self.saves.checkpoint_saved() || self.saves.page_unconfirmed() {\n'
    '            self.recovery = None;\n'
    '            return;',
)
# A written page whose save is unconfirmed is dropped.
UNCONFIRMED_DROPPED = (
    'reader_image_checkpoint.rs',
    '            self.observe_destination(false, destination);',
    '            self.observe_destination(false, destination);\n'
    '            self.recovery = None;',
)
# A Save out of time before its page write skips the reflow.
REFLOW_SKIPPED = (
    'reader_image_preferences.rs',
    '            self.arm_reader_reopen(applied, at, saved, true);\n',
    '            if !saved && events.control.timed_out() { return; }\n'
    '            self.arm_reader_reopen(applied, at, saved, true);\n',
)
# Back used to leave the recovery and the reading destination in place.
SKIP_SAVED_HOME = (
    'reader_image_action.rs',
    '                    self.finish_saved_home_image(home, home_exit_owed);\n',
    '                    let _ = home_exit_owed;\n',
)


CASES = (
    back_during_saved_reopen, power_during_saved_reopen, back_during_reopen_with_refused_writes,
    saved_page_frees_books,
    early_timeout_stays_pending, early_timeout_with_refused_writes_stays_pending,
    early_timeout_with_back_keeps_settings, refused_page_stays_pending, unconfirmed_save_stays_pending,
    closed_sample_stays_in_reader,
)
# Partitioned by unique edit (3 compiled controls per part) so each gate phase
# stays well inside the single-phase CPU budget without rebuilding shared edits.
CONTROL_PARTS = {
    '1/2': (
        (saved_page_frees_books, STAYS_IN_READER, 'stays-in-reader', ()),
        (saved_page_frees_books, SKIP_SAVED_HOME, 'timeout-keeps-reading-destination', ()),
        (back_during_saved_reopen, SKIP_SAVED_HOME, 'skip-saved-home',
         ('cold boot did not start on Home', 'Books could not switch')),
        (closed_sample_stays_in_reader, CLOSED_LEAVES, 'closed-leaves', ()),
    ),
    '2/2': (
        (early_timeout_stays_pending, UNSAVED_DROPPED, 'early-page-dropped', ()),
        (early_timeout_with_refused_writes_stays_pending, UNSAVED_DROPPED, 'refused-early-page-dropped', ()),
        (refused_page_stays_pending, UNSAVED_DROPPED, 'refused-page-dropped', ()),
        (early_timeout_with_back_keeps_settings, REFLOW_SKIPPED, 'reflow-skipped', ()),
        (unconfirmed_save_stays_pending, UNCONFIRMED_DROPPED, 'unconfirmed-save-dropped', ()),
    ),
}


def parse_args(argv):
    parser = argparse.ArgumentParser(description='Preview tests for Reading settings Save timeouts.')
    parser.add_argument('binary', nargs='?', help='optional prebuilt newt-preview binary')
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument('--cases-only', action='store_true', help='run only the positive cases')
    mode.add_argument('--controls-only', action='store_true', help='run only the compiled negative controls')
    parser.add_argument('--part', choices=tuple(CONTROL_PARTS), help='run one partition of the negative controls')
    args = parser.parse_args(argv)
    if args.part and args.cases_only:
        parser.error('--part cannot be combined with --cases-only')
    return args


def run_controls(part=None):
    rows = CONTROL_PARTS[part] if part else tuple(row for group in CONTROL_PARTS.values() for row in group)
    built = {}
    for case, edit, label, required in rows:
        if edit not in built:
            built[edit] = rust_preview.control([edit], optimize=False)
        problem = case(built[edit])
        if not problem or any(needle not in problem for needle in required):
            detail = problem or f'{case.__name__} did not notice'
            raise SystemExit(f'FAIL control {label}: {detail}')
        print(f'PASS control {label}: {problem}')


def main(argv=None):
    args = parse_args(sys.argv[1:] if argv is None else argv)
    binary = rust_preview.FIRMWARE if args.binary else rust_preview.build()
    if not args.controls_only:
        for case in CASES:
            check(case, binary)
    if not args.cases_only and (args.controls_only or args.part or negative_controls(__file__)):
        run_controls(args.part)


if __name__ == '__main__':
    main()
