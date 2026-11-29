#!/usr/bin/env python3
"""Real-firmware preview tests of a Reading settings Save that runs out of
time (#238), with negative controls. It goes Home with the book closed and the
settings saved, and Read opens the page under them.

- A page the Save wrote first is on the card, and Books opens another book.
- A page it didn't surely write stays pending, so Books waits for Read: the
  time ran out before the write, the card refused the write, or both.
"""
from pathlib import Path
import shutil
import sys
import tempfile

from preview_reader_cancel_test import (
    ACTION_TOTAL, BACK, BUDGET_US, CONFIRM, HOME, LIBRARY, POWER, QUEUED, READER, RIGHT, TO_OTHER_BOOK,
    check, diag_of, jump_setup, other_book_problem, read_problem, reopened, run, rust_preview, screen_of,
)
from gate_tier import negative_controls

# From a page: the menu, then Reading settings on its Orientation row.
TO_SETTINGS = (CONFIRM, RIGHT, RIGHT, CONFIRM)
# From that row: change text size or orientation, then Save.
CHANGES = {'text size': (RIGHT, CONFIRM, RIGHT, RIGHT, RIGHT, CONFIRM),
           'orientation': (CONFIRM, RIGHT, RIGHT, RIGHT, RIGHT, CONFIRM)}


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
    if reopened(saves.binary, saves.directory) != (saves.book, *saves.want):
        return f'after a Save of {saves.what}, a cold boot did not reopen {saves.want}'
    if problem := read_problem(saves.play(keys + (BACK,), stall), saves.book, saves.want):
        return f'after a Save of {saves.what}, Read opened {problem}'
    if problem := other_book_problem(saves.play(keys + TO_OTHER_BOOK, stall), saves.book):
        return f'after a Save of {saves.what}, Books opened {problem}'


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


# A Save's reopen clears the exit that would let it go Home.
STAYS_IN_READER = (
    'reader_image_action.rs',
    '(self.opened() && self.closed_exit != ClosedExit::TimedOut)',
    'self.closed_exit != ClosedExit::TimedOut',
)
# A page that is surely saved stays pending too.
ALWAYS_PENDING = (
    'reader_image_action.rs',
    'pending |= !self.has_progress()\n',
    'pending |= true || !self.has_progress()\n',
)
# A page the Save didn't write is dropped with its closed book.
UNSAVED_DROPPED = (
    'reader_image_action.rs',
    '(!self.saves.checkpoint_saved() || self.saves.unconfirmed())',
    'false',
)
# A written page whose save is unconfirmed is dropped.
UNCONFIRMED_DROPPED = (
    'reader_image_action.rs',
    ' || self.saves.unconfirmed())',
    ')',
)
# A Save out of time before its page write skips the reflow.
REFLOW_SKIPPED = (
    'reader_image_preferences.rs',
    '            self.saves.set_checkpoint_saved(saved);\n',
    '            if !saved && events.control.timed_out() { return; }\n'
    '            self.saves.set_checkpoint_saved(saved);\n',
)


def main():
    binary = rust_preview.FIRMWARE if len(sys.argv) == 2 else rust_preview.build()
    for case in (saved_page_frees_books, early_timeout_stays_pending, early_timeout_with_refused_writes_stays_pending,
                 early_timeout_with_back_keeps_settings, refused_page_stays_pending, unconfirmed_save_stays_pending):
        check(case, binary)
    if not negative_controls(__file__):
        return
    for case, edit, label in (
        (saved_page_frees_books, STAYS_IN_READER, 'stays-in-reader'),
        (saved_page_frees_books, ALWAYS_PENDING, 'always-pending'),
        (early_timeout_stays_pending, UNSAVED_DROPPED, 'early-page-dropped'),
        (early_timeout_with_refused_writes_stays_pending, UNSAVED_DROPPED, 'refused-early-page-dropped'),
        (early_timeout_with_back_keeps_settings, REFLOW_SKIPPED, 'reflow-skipped'),
        (refused_page_stays_pending, UNSAVED_DROPPED, 'refused-page-dropped'),
        (unconfirmed_save_stays_pending, UNCONFIRMED_DROPPED, 'unconfirmed-save-dropped'),
    ):
        problem = case(rust_preview.control([edit], optimize=False))
        if not problem:
            raise SystemExit(f'FAIL control {label}: {case.__name__} did not notice')
        print(f'PASS control {label}: {problem}')


if __name__ == '__main__':
    main()
