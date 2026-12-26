#!/usr/bin/env python3
"""A card swapped while asleep: its own book selection wins on wake (#414).

RTC holds only a checked warm copy of the selected book. The host preview runs
the real startup code over C fakes: one device sleeps on card A, then wakes on
card B, on a card with no current book, with no card, or with a damaged or
corrupt selection record. A wake after a genuinely failed selection save keeps
the reader's choice and its owed commit, across a wake without the card too,
but never commits it to a card that lacks the book. Device sleep and wake need
an X3."""
import argparse
import itertools
from pathlib import Path
import shutil
import struct
import tempfile

from preview_reader_wake_support import (
    BACK, CONFIRM, POWER, WAIT_MINUTE, durable_slot, preview_driver, rust_preview, write_slot,
)
from gate_tier import negative_controls
from preview_driver import DOWN
from preview_reader_reimport_test import diag_of, screen_of, selected_book_id

HOME = 0
REPLACED = "Newt wake: the card's selection replaced the warm copy"
# From Home: Books, open its first (or second) book, back to Home, sleep.
SLEEP_AFTER_FIRST = (CONFIRM, CONFIRM, BACK, POWER)
SLEEP_AFTER_SECOND = (CONFIRM, DOWN, CONFIRM, BACK, POWER)
# From Home: Settings, then its fourth row.
DIAGNOSTICS = (DOWN, DOWN, CONFIRM, DOWN, DOWN, DOWN, CONFIRM)
SELECTED = 'card/Newt/State/newt-selected.nrs'
SELECTION_WRITE = 'card-write:/newt-sd/Newt/State/newt-selected'
# Every stat of a book's file fails: the card gives no answer about it.
BOOK_STAT = {'store.refuse': 'card-stat:/newt-sd/Newt/Books/'}
CARD = 'core/src/selection_authority/card.rs'
HELD = 'let held = super::boot::book_on_card(store, &this.selection.identity().filename) == Some(true);'
# Each control is (name, firmware edits, core edits).
CONTROLS = (
    ('durable fallback', [], [(CARD, 'let replaced = !pending && match &result {',
                               'let replaced = false && match &result {')]),
    ('pending bit', [('reader_image_checkpoint.rs', 'if self.selection.commit_pending() {', 'if false {')], []),
    ('file check', [], [(CARD, 'Load::Empty => no_file(backend),', 'Load::Empty => true,')]),
    ('owed carry', [('reader_image_boot.rs', 'flag::UNCONFIRMED | if pending { flag::COMMIT_OWED } else { 0 };',
                     'flag::UNCONFIRMED;')], []),
    ('diagnostic split', [], [('core/src/selection_authority.rs', 'self.active() && self.has(flag::COMMIT_OWED) }',
                               'self.active() && self.has(flag::COMMIT_OWED | flag::SAVE_FAILED) }')]),
    ('book check at wake', [('reader_image_boot.rs', 'let pending = pending && book_on_card(',
                             'let pending = pending || book_on_card(')], []),
    ('unanswered book at wake', [('reader_image_boot.rs', 'filename) != Some(false);',
                                  'filename) == Some(true);')], []),
    ('boot reason', [('reader_image_boot.rs', 'snapshot.reason()', 'boot.reason()')], []),
    ('record discard', [('reader_image_boot.rs', 'boot.record = SleepRecord::default();', '();')], []),
    ('book check at commit', [('reader_image_verification.rs', HELD, 'let held = true;')], []),
    ('confirmed book at commit', [('reader_image_verification.rs', HELD,
                                   'let held = super::boot::book_on_card(store, '
                                   '&this.selection.identity().filename) != Some(false);')], []),
)
_names = itertools.count()


def warm_book(world):
    """The book id of RTC's warm SD selection: its digest's first 8 bytes."""
    return str(struct.unpack_from('<Q', (world / 'retained.bin').read_bytes(), (17 + 2) * 4)[0])


def selection_pending(world):
    return bool(struct.unpack_from('<I', (world / 'retained.bin').read_bytes(), 15 * 4)[0] & 16)


def copy(world, card=None):
    """A fresh copy of `world`'s device (NVS, RTC, clock), holding `card`'s SD card."""
    into = world.parent / f'run-{next(_names)}'
    shutil.copytree(world, into)
    if card is not None:
        shutil.rmtree(into / 'card')
        shutil.copytree(card / 'card', into / 'card')
    return into


def seed(binary, world, fixture, keys=(), conf=None):
    preview_driver.world(binary, world, preview_driver.parse(['--library-fixture', fixture]))
    preview_driver.write_conf(world, conf or {})
    rust_preview.run(binary, world, keys)
    preview_driver.write_conf(world, {key: '' for key in conf or {}})
    preview_driver.fresh(world)
    return world


def wake(binary, world, keys=(), conf=None):
    """(last frame, log, world) of a deep-sleep wake of a copy of `world`, then `keys`."""
    into = copy(world)
    if conf:
        preview_driver.write_conf(into, conf)
    frames, log = rust_preview.run(binary, into, keys, 'deep-sleep')
    return frames[-1], log, into




def read_after_wake(binary, world, conf=None):
    """The book Read on Home opens after the wake, or None when it opens none."""
    book = diag_of(wake(binary, world, (BACK,), conf)[1]).get('current_book')
    return None if book in (None, '0') else book


def keeps_warm(binary, world, name, conf=None):
    """The wake keeps the warm book: Read opens it and nothing was replaced."""
    if read_after_wake(binary, world, conf) != warm_book(world):
        return f'{name}: Read after the wake lost the warm book'
    if REPLACED in wake(binary, world, (), conf)[1]:
        return f'{name}: the warm selection was replaced'
    return None


def swap_wins(binary, device, card, name):
    """The swap wake equals the card's own cold boot, and sleeps without a warning."""
    world = copy(device, card)
    cold = copy(world)
    (cold / 'retained.bin').unlink()
    expected = rust_preview.run(binary, cold, ())[0][-1]
    home, log, _ = wake(binary, world)
    if screen_of(log) != HOME or home != expected:
        return f"{name}: Home after the swap differs from the card's own cold boot"
    log = wake(binary, world, (POWER,))[1]
    if 'storage-warning=0' not in log:
        return f'{name}: the sleep screen after the swap shows a storage warning'
    if REPLACED not in log:
        return f'{name}: the swap did not take the replacement path'
    return None


def other_book(binary, worlds):
    """Card B holds its own current book."""
    return swap_wins(binary, worlds['a'], worlds['b'], 'other-book')


def no_book(binary, worlds):
    """A valid card with no current book."""
    return swap_wins(binary, worlds['a'], worlds['empty'], 'no-book')


def missing_card(binary, worlds):
    """No card at the wake: nothing to compare, so the warm copy stays, and
    the next wake, with the card back, still restores it."""
    _, log, after = wake(binary, worlds['a'], (POWER,), {'card.absent': '1'})
    if REPLACED in log:
        return 'a missing card replaced the warm selection'
    preview_driver.write_conf(after, {'card.absent': ''})
    preview_driver.fresh(after)
    # Only a valid warm copy can restore the choice: the card's record can't.
    damage(after, 'corrupt')
    return keeps_warm(binary, after, 'missing card')


def damage(world, how):
    path = world / SELECTED
    if how == 'truncated':
        path.write_bytes(b'bad')
        return
    data, at = durable_slot(path, b'NWLS')
    data[at + 40] ^= 1  # A digest byte, under the record's own checksum.
    write_slot(path, data, at)


def damaged_record(binary, worlds):
    """Card A's selection file is truncated: Empty to a read, but not absent."""
    world = copy(worlds['a'])
    damage(world, 'truncated')
    return keeps_warm(binary, world, 'damaged record')


def corrupt_record(binary, worlds):
    """Card A's selection record fails its own checksum: the warm copy stays."""
    world = copy(worlds['a'])
    damage(world, 'corrupt')
    return keeps_warm(binary, world, 'corrupt record')


def corrupt_then_swap(binary, worlds):
    """A corrupt record's warning is a read diagnostic, not an owed commit: a
    later sleep is not pending, so a card swapped in then still wins."""
    world = copy(worlds['a'])
    damage(world, 'corrupt')
    _, _, slept = wake(binary, world, (POWER,))
    if selection_pending(slept):
        return 'a corrupt read left the selection pending at the next sleep'
    return swap_wins(binary, slept, worlds['b'], 'corrupt-then-swap')


def seed_failed_save(binary, worlds):
    """The world the failed-save cases share: the reader picks another book
    on the same card, its selection save is refused, then the device sleeps."""
    world = copy(worlds['a'])
    preview_driver.write_conf(world, {'store.refuse': SELECTION_WRITE})
    rust_preview.run(binary, world, SLEEP_AFTER_SECOND, 'deep-sleep')
    preview_driver.write_conf(world, {'store.refuse': ''})
    preview_driver.fresh(world)
    assert warm_book(world) not in (warm_book(worlds['a']), selected_book_id(world)), 'the save did not fail'
    return world


def failed_save(binary, worlds):
    """The wake keeps the failed save's choice and its owed commit: still
    owed while the card refuses it, then committed once the card takes it."""
    world = worlds['failed']
    if not selection_pending(world):
        return 'the failed save slept without its pending bit'
    if problem := keeps_warm(binary, world, 'failed save'):
        return problem
    _, _, refused = wake(binary, world, (POWER,), {'store.refuse': SELECTION_WRITE})
    if not selection_pending(refused):
        return 'a wake dropped the owed selection commit while the card still refused it'
    _, _, accepted = wake(binary, world, (POWER,))
    if selected_book_id(accepted) != warm_book(world) or selection_pending(accepted):
        return "the wake did not commit the reader's owed choice once the card took it"
    return None


def failed_save_then_swap(binary, worlds):
    """Card A owes the failed save's commit; card B, which lacks that book,
    does not, so B wins the wake, with or without a Books folder."""
    if problem := swap_wins(binary, worlds['failed'], worlds['b'], 'failed-save-then-swap'):
        return problem
    bare = copy(worlds['b'])
    shutil.rmtree(bare / 'card/Newt/Books')
    return swap_wins(binary, worlds['failed'], bare, 'failed-save-then-swap to a card with no Books folder')


def failed_save_then_insert(binary, worlds):
    """Card A leaves at the wake's read of its selection and card B goes in;
    the owed commit then retries while awake. B lacks the book, so the retry
    leaves B's own selection alone."""
    world = copy(worlds['failed'])
    shutil.copytree(worlds['b'] / 'card', world / 'other-card')
    conf = {'card.remove.read': 'newt-selected', 'card.return.press': '0', 'card.return.from': 'other-card'}
    # A failed read of the book's file is no answer: no commit either.
    for name, fault in (('', {}), (' after a failed book read', BOOK_STAT)):
        _, _, after = wake(binary, world, (BACK, WAIT_MINUTE, WAIT_MINUTE, POWER), conf | fault)
        if (after / 'other-card').exists():
            return f'card B never went in{name}'
        if (after / SELECTED).read_bytes() != (worlds['b'] / SELECTED).read_bytes():
            return f"the owed commit wrote card A's book onto card B{name}"
    return None


def failed_save_unanswered(binary, worlds):
    """Card A answers its selection but not whether the chosen book is there:
    no answer is not a swap, so the choice and its owed commit stay."""
    _, log, slept = wake(binary, worlds['failed'], (POWER,), BOOK_STAT)
    if REPLACED in log or not selection_pending(slept):
        return 'a failed read of the book at the wake dropped the owed choice'
    return None


def same_book_renamed(binary, worlds):
    """Asleep while reading on card A; card B holds the same EPUB under another
    name, and selects it. The digest matches, but B's selection names another
    file, so B wins and none of A's reading route survives."""
    root = worlds['a'].parent
    reading = seed(binary, root / 'reading', 'four', (CONFIRM, CONFIRM, POWER))
    renamed = seed(binary, root / 'renamed', 'four')
    books = renamed / 'card/Newt/Books'
    (books / 'A Map of Morning.epub').rename(books / 'A Map of Morning - kept.epub')
    rust_preview.run(binary, renamed, SLEEP_AFTER_FIRST)
    preview_driver.fresh(renamed)
    assert selected_book_id(renamed) == warm_book(reading), 'card B did not select the same EPUB'
    return swap_wins(binary, reading, renamed, 'same book renamed')


def rejected_then_swap(binary, worlds):
    """A sleep the chip rejected restarts onto card B. B's selection wins, and
    Diagnostics still says why the boot happened, not just that it restarted."""
    rejected = copy(worlds['a'])
    preview_driver.write_conf(rejected, {'sleep.power_edge': 'tap'})
    ended = rust_preview.boot(binary, rejected, (POWER,), 'deep-sleep')
    assert ended == ('restart', []), 'the Power tap must restart from the sleep tail'
    preview_driver.write_conf(rejected, {'sleep.power_edge': ''})
    preview_driver.fresh(rejected)
    swapped = copy(rejected, worlds['b'])
    plain = copy(swapped)
    (plain / 'retained.bin').unlink()

    def shown(world, keys):
        frames, log = rust_preview.run(binary, copy(world), keys, 'software')
        return frames[-1], log

    settings, log = shown(swapped, DIAGNOSTICS[:-1])
    assert REPLACED in log, 'the swap did not take the replacement path'
    assert settings == shown(plain, DIAGNOSTICS[:-1])[0], 'the two boots differ before Diagnostics opens'
    if shown(swapped, DIAGNOSTICS)[0] == shown(plain, DIAGNOSTICS)[0]:
        return 'Diagnostics lost the rejected sleep after a card swap'
    return None


def failed_save_without_card(binary, worlds):
    """After the failed save, one wake without the card and one more sleep:
    the commit is still owed, so the card's older selection does not win."""
    _, _, slept = wake(binary, worlds['failed'], (POWER,), {'card.absent': '1'})
    preview_driver.write_conf(slept, {'card.absent': ''})
    preview_driver.fresh(slept)
    if not selection_pending(slept):
        return 'a wake without the card dropped the owed selection commit'
    return keeps_warm(binary, slept, 'failed save, then no card')


# Each case and the controls it guards.
CASES = ((other_book, ('durable fallback',)), (no_book, ('durable fallback',)), (missing_card, ()),
         (damaged_record, ('file check',)), (corrupt_record, ()), (corrupt_then_swap, ('diagnostic split',)),
         (failed_save, ('pending bit',)), (failed_save_then_swap, ('book check at wake',)),
         (failed_save_then_insert, ('book check at commit', 'confirmed book at commit')),
         (failed_save_unanswered, ('unanswered book at wake',)), (same_book_renamed, ('record discard',)),
         (rejected_then_swap, ('boot reason',)),
         (failed_save_without_card, ('owed carry',)))
# These continue the failed save's world.
AFTER_FAILED_SAVE = (failed_save, failed_save_then_swap, failed_save_then_insert, failed_save_unanswered,
                     failed_save_without_card)


def worlds(binary, root):
    root.mkdir(parents=True)
    a = seed(binary, root / 'a', 'four', SLEEP_AFTER_FIRST)
    b = seed(binary, root / 'b', 'sparse', SLEEP_AFTER_FIRST)
    empty = seed(binary, root / 'empty', 'four')
    assert warm_book(a) == selected_book_id(a) != selected_book_id(b), 'the fixtures share a selection'
    assert not selection_pending(a), 'a confirmed selection slept as pending'
    assert not (empty / SELECTED).exists(), 'the empty card has a selection'
    return {'a': a, 'b': b, 'empty': empty}


def run(binary, root, cases):
    """The first problem of each case, sharing one set of seeded worlds."""
    seeded = worlds(binary, root)
    problems = {}
    for case in cases:
        if case in AFTER_FAILED_SAVE and 'failed' not in seeded:
            seeded['failed'] = seed_failed_save(binary, seeded)
        problems[case] = case(binary, seeded)
    return problems


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument('preview', nargs='?')
    parser.add_argument('--negative-controls', action='store_true')
    args = parser.parse_args()
    binary = rust_preview.FIRMWARE if args.preview else rust_preview.build()
    with tempfile.TemporaryDirectory(prefix='newt-card-swap-') as scratch:
        root = Path(scratch)
        for case, problem in run(binary, root / 'cases', [case for case, _ in CASES]).items():
            assert problem is None, f'{case.__name__}: {problem}'
        print('PASS a swapped card, or one with no book, wins a wake; no card, a damaged or corrupt record '
              'or a failed save keeps the warm choice', flush=True)
        if args.negative_controls or negative_controls(__file__):
            for name, firmware, core in CONTROLS:
                control = rust_preview.control(firmware, optimize=False, dependencies=core)
                # The sleeps that write RTC run on the control too.
                cases = [case for case, owners in CASES if name in owners]
                for case, problem in run(control, root / f"control-{name.replace(' ', '-')}", cases).items():
                    assert problem is not None, f'{case.__name__}: passes without its {name}'
            print(f'PASS controls: each case fails without the {len(CONTROLS)} checks it guards')


if __name__ == '__main__':
    main()
