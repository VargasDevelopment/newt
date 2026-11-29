#!/usr/bin/env python3
"""Real-firmware preview tests for the #103 cancel contract, with negative controls.

- Back that cancels a live turn exits Home and saves the shown page to SD.
- A stalled turn over a strict source still lets Back and Power exit and save.
- A Contents load or jump that runs out of time goes Home as Back does, with
  the shown page saved. A page it couldn't save is dropped. Presses made before
  Home is on the panel do nothing, except Power, which sleeps (#199).
- A Reading settings Save that runs out of time goes Home too, with the page
  and the settings saved (#238).
- A turn into a short cached chapter shows no Loading screen.
- Back that cancels an initial open from Library goes Home and keeps the
  previous book's selection and position; a later tagged Back in the same
  queue leaves the screen the presses between them opened.

Each test reloads the position from a cold boot with RTC and RAM discarded.
"""
from pathlib import Path
import re
import shutil
import struct
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / 'tools'), str(ROOT / 'rust/host/preview')]
import page_turn_fixtures  # noqa: E402
import preview_driver  # noqa: E402
import rust_preview  # noqa: E402
from gate_tier import negative_controls  # noqa: E402

BACK, CONFIRM, LEFT, RIGHT, UP, DOWN, POWER = range(7)
HOME, DEVICE, READER, LIBRARY = 0, 2, 4, 6
STATUS = re.compile(r'STATUS screen=(\d+) ')
GENERATION = re.compile(r'STATUS screen=\d+ gen=(\d+)')
REFRESHES = re.compile(r'Preview work: .* refreshes=(\d+)')
ACTION_TOTAL = re.compile(r'Reader action: schema=\d+ total=(\d+) ')
# A live action's time budget (salamander/input OPEN_BUDGET_MS), in microseconds.
BUDGET_US = 20_000_000
# Script code: a press queued behind the last one.
QUEUED = 8
DIAG_FIELD = re.compile(r'(reader_status|reader_open|actual_spine|actual_character|current_book)=(\d+)')
# From Home: Read, then turn to the first chapter's last page, which only an
# exit saves.
TO_CHAPTER_END = (BACK, RIGHT, RIGHT, RIGHT)
# The next turn crosses into the second chapter, short and cached by then.
CROSS_CHAPTER_TURN = RIGHT
# From a page: the menu, then Contents; from there the second row, a chapter
# whose opening anchor needs the producer.
TO_CONTENTS = (CONFIRM, RIGHT, CONFIRM)
# From a page: the menu, then Reading settings on its Orientation row.
TO_SETTINGS = (CONFIRM, RIGHT, RIGHT, CONFIRM)
# From that row: change text size or orientation, up to the Save press.
CHANGES = {'text size': (RIGHT, CONFIRM, RIGHT, RIGHT, RIGHT),
           'orientation': (CONFIRM, RIGHT, RIGHT, RIGHT, RIGHT)}
# From Home: Books, then its second book.
TO_OTHER_BOOK = (CONFIRM, DOWN, CONFIRM)
# Without a session, live actions use the strict source, as when the session
# cannot be allocated.
NO_SESSION = (
    'reader_image_open.rs',
    'if context.is_none() { *context = session::Session::try_new(&mut native, key, &cancel, millis); }',
    'let _ = (&mut native, key, &cancel);',
)


def screen_of(log):
    rows = STATUS.findall(log)
    return int(rows[-1]) if rows else None


def diag_of(log):
    return dict(DIAG_FIELD.findall(log.split(' DIAG ')[-1]))


def cold_boot(directory, conf=None):
    """Forget run files and RTC retained words; set only this run's faults."""
    preview_driver.fresh(directory)
    (directory / 'retained.bin').unlink(missing_ok=True)
    preview_driver.write_conf(directory, {'telemetry': 'sample', 'card.back': '', 'card.slow': '',
                                          'card.after_refresh': '', 'card.after_press': '', 'card.button': '', 'card.back.close': '',
                                          'refresh.press': '', 'work.trace': '', 'store.refuse': '',
                                          'store.refuse.after': '', **(conf or {})})


def run(binary, directory, keys, conf=None, *, from_seed=True):
    """Run `keys` from a cold boot; by default over the seeded card, so each
    run starts from the same saved state."""
    if from_seed:
        shutil.rmtree(directory / 'card')
        shutil.copytree(directory / 'seed-card', directory / 'card')
    cold_boot(directory, conf)
    return rust_preview.run(binary, directory, keys, 'power-on')[1]


def reopened(binary, directory):
    """(book, spine, character) the SD record restores on a cold boot, which
    resumes an open book or else waits on Home for Read."""
    got = diag_of(run(binary, directory, (), from_seed=False))
    if got.get('reader_open') != '1':
        got = diag_of(run(binary, directory, (BACK,), from_seed=False))
    assert got.get('reader_open') == '1', f'Read did not reopen the book ({got})'
    return got['current_book'], got['actual_spine'], got['actual_character']


def selected_book(directory):
    """The committed book id in newt-selected.nrs (its newest valid slot)."""
    data = (directory / 'card/Newt/State/newt-selected.nrs').read_bytes()
    slots = [at for at in range(512, len(data), 512)
             if data[at:at + 4] == b'NRSK' and data[at + 20:at + 24] == b'NWLS']
    assert slots, 'newt-selected.nrs has no valid slot'
    at = max(slots, key=lambda pos: struct.unpack_from('<I', data, pos + 28)[0])
    return str(struct.unpack_from('<Q', data, at + 32)[0])


def seed(binary, directory, fixture, turns):
    """Open the first Library book, turn `turns` pages and go Home, which
    saves; later runs start from this card."""
    preview_driver.world(binary, directory, preview_driver.parse(['--library-fixture', fixture]))
    run(binary, directory, (CONFIRM, CONFIRM) + (RIGHT,) * turns + (BACK,), from_seed=False)
    shutil.copytree(directory / 'card', directory / 'seed-card')
    return reopened(binary, directory)


def first_refresh_after(binary, directory, keys):
    """The card fault's refresh count that first fires after `keys`: the
    smallest one that leaves those keys' outcome alone, so it fires at the
    next action's Loading or Opening refresh."""
    clean = run(binary, directory, keys)
    want = (screen_of(clean), diag_of(clean))
    for after in range(1, 64):
        log = run(binary, directory, keys, {'card.back': '/Books/', 'card.after_refresh': str(after)})
        if (screen_of(log), diag_of(log)) == want:
            return str(after)
    raise AssertionError(f'no refresh count leaves {keys} alone')


def back_cancels_live_turn_and_saves(binary):
    """Back during a live turn exits Home through the cancelled-exit save."""
    with tempfile.TemporaryDirectory(prefix='newt-cancel-turn-') as td:
        d = Path(td)
        book, *saved = seed(binary, d, 'healthy', 0)
        shown = diag_of(run(binary, d, TO_CHAPTER_END))
        want = [shown['actual_spine'], shown['actual_character']]
        assert want != saved, (want, saved)
        after = first_refresh_after(binary, d, TO_CHAPTER_END)
        log = run(binary, d, TO_CHAPTER_END + (CROSS_CHAPTER_TURN,),
                  {'card.back': '/Books/', 'card.after_refresh': after})
        if screen_of(log) != HOME:
            return f'Back during a live turn did not go Home (screen={screen_of(log)})'
        got = reopened(binary, d)
        if list(got[1:]) != want:
            return f'cold reload after a cancelled turn restored {got[1:]} instead of the shown page {want}'


def stalled_turn_exits_and_saves(binary):
    """A turn that times out on a stalled card read still lets Back and Power
    exit and save the shown page, with or without a reader session."""
    for name, exit_key in (('Back', BACK), ('Power', POWER)):
        with tempfile.TemporaryDirectory(prefix=f'newt-stall-{name.lower()}-') as td:
            d = Path(td)
            book, *saved = seed(binary, d, 'healthy', 0)
            shown = diag_of(run(binary, d, TO_CHAPTER_END))
            want = [shown['actual_spine'], shown['actual_character']]
            assert want != saved, (want, saved)
            after = first_refresh_after(binary, d, TO_CHAPTER_END)
            log = run(binary, d, TO_CHAPTER_END + (CROSS_CHAPTER_TURN, exit_key),
                      {'card.slow': '/Books/', 'card.after_refresh': after})
            exit_kind = (d / 'exit.txt').read_text().strip() if (d / 'exit.txt').exists() else ''
            if exit_key == BACK and screen_of(log) != HOME:
                return f'Back after a stalled turn did not go Home (screen={screen_of(log)})'
            if exit_key == POWER and exit_kind != 'sleep':
                return f'Power after a stalled turn did not sleep (exit={exit_kind!r}, screen={screen_of(log)})'
            got = reopened(binary, d)
            if list(got[1:]) != want:
                return f'{name} after a stalled turn: cold reload restored {got[1:]} instead of {want}'


def library_cancel_goes_home_and_keeps_book(binary):
    """Back during an initial open from Library goes Home with the previous book kept."""
    with tempfile.TemporaryDirectory(prefix='newt-cancel-library-') as td:
        d = Path(td)
        saved = seed(binary, d, 'four', 2)
        assert int(saved[2]) > 0, saved
        to_second_book = (CONFIRM, DOWN)
        after = first_refresh_after(binary, d, to_second_book)
        log = run(binary, d, to_second_book + (CONFIRM,), {'card.back': '/Books/', 'card.after_refresh': after})
        if screen_of(log) != HOME:
            return f'Back during an open from Library stayed on screen {screen_of(log)} instead of Home'
        if selected_book(d) != saved[0]:
            return f'Back during an open from Library replaced the selected book ({selected_book(d)} != {saved[0]})'
        got = reopened(binary, d)
        if got != saved:
            return f'Read after a Library cancel restored {got} instead of {saved}'


def library_cancel_queue_keeps_later_screen(binary):
    """Back, Next, Confirm, Back queued during an open from Library: the first
    Back goes Home, Next and Confirm open a Home card, and the second tagged
    Back leaves that screen open."""
    with tempfile.TemporaryDirectory(prefix='newt-cancel-queue-') as td:
        d = Path(td)
        seed(binary, d, 'four', 2)
        to_second_book = (CONFIRM, DOWN)
        opened = screen_of(run(binary, d, to_second_book + (BACK, RIGHT, CONFIRM)))
        assert opened not in (HOME, LIBRARY, None), opened
        after = first_refresh_after(binary, d, to_second_book)
        queue = ','.join(map(str, (BACK, RIGHT, CONFIRM, BACK)))
        log = run(binary, d, to_second_book + (CONFIRM,),
                  {'card.back': '/Books/', 'card.after_refresh': after, 'card.button': queue})
        if screen_of(log) != opened:
            return f'a queued Back after a Library cancel left screen {screen_of(log)} instead of {opened}'


def jump_setup(binary, d):
    """A card with two books, the first saved two pages in, then Read and one
    turn: a page only an exit saves. Returns (book, saved, page, load, jump,
    record): `load` ends on the press that loads Contents and `jump` on a
    Contents row, and record is that book's progress record on the card."""
    preview_driver.world(binary, d, preview_driver.parse(['--library-fixture', 'empty']))
    books = d / 'card/Newt/Books'
    books.mkdir(parents=True, exist_ok=True)
    (books / 'book-l.epub').write_bytes(page_turn_fixtures.build_book('l'))
    run(binary, d, (CONFIRM, CONFIRM, RIGHT, RIGHT, BACK), from_seed=False)
    record, = (d / 'card/Newt/State').glob('nb*.nrs')
    (books / 'book-s.epub').write_bytes(page_turn_fixtures.build_book('s'))
    shutil.copytree(d / 'card', d / 'seed-card')
    book, *saved = reopened(binary, d)
    load = (BACK, RIGHT) + TO_CONTENTS
    jump = load + (RIGHT, CONFIRM)
    shown = diag_of(run(binary, d, load[:2]))
    page = [shown['actual_spine'], shown['actual_character']]
    log = run(binary, d, jump)
    clean = diag_of(log)
    assert (screen_of(log), clean.get('reader_open'), clean.get('current_book')) == (READER, '1', book), (screen_of(log), clean)
    target = [clean['actual_spine'], clean['actual_character']]
    # Otherwise a jump that saved its target, or a lost turn, would pass.
    assert len({tuple(saved), tuple(page), tuple(target)}) == 3, (saved, page, target)
    return book, saved, page, load, jump, record.name


def timeout_stall(binary, d, keys):
    """The stall on the first book read the last of `keys` does, which runs
    that action out of time."""
    stall = {'card.slow': '/Books/', 'card.after_press': str(len(keys))}
    totals = ACTION_TOTAL.findall(run(binary, d, keys, stall))
    assert max(map(int, totals)) >= BUDGET_US, f'{keys} did not run out of time'
    return stall


def read_problem(log, book, page):
    """What is wrong with the book the reader shows, if anything."""
    got = diag_of(log)
    want = {'reader_status': '0', 'reader_open': '1', 'current_book': book,
            'actual_spine': page[0], 'actual_character': page[1]}
    if screen_of(log) != READER or got != want:
        return f'screen {screen_of(log)} with {got}, not {want}'


def other_book_problem(log, book):
    got = diag_of(log)
    if (screen_of(log), got.get('reader_status'), got.get('reader_open')) != (READER, '0', '1') \
            or got.get('current_book') in (None, '0', book):
        return f'screen {screen_of(log)} with {got}'


def timed_out_action_goes_home(binary):
    """A Contents load or jump that runs out of time shows the Home that Back
    shows, with the page saved and the book closed; Read and Books work."""
    with tempfile.TemporaryDirectory(prefix='newt-timeout-home-') as td:
        d = Path(td)
        book, saved, page, *actions, record = jump_setup(binary, d)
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


def timed_out_save_goes_home(binary):
    """A Save that runs out of time shows Home with the page and the settings
    saved and the book closed; Read and Books work. The stall is in the reflow,
    or before the page is saved while a press ahead of idle work kept the book
    unverified. A page the Save couldn't write stays pending for Read."""
    with tempfile.TemporaryDirectory(prefix='newt-timeout-save-') as td:
        d = Path(td)
        book, saved, page, load, _, record = jump_setup(binary, d)
        shutil.copytree(d / 'nvs', d / 'seed-nvs')

        def play(keys, faults=None):
            shutil.rmtree(d / 'nvs')
            shutil.copytree(d / 'seed-nvs', d / 'nvs')
            return run(binary, d, keys, faults)

        for what, change in CHANGES.items():
            to_save = load[:2] + TO_SETTINGS + change
            queued = load[:1] + tuple(key for press in to_save[1:] for key in (QUEUED, press))
            for when, keys in (('reflow', to_save + (CONFIRM,)), ('unverified book', queued + (CONFIRM,))):
                name = f'a Save of {what} timed out in its {when}'
                log = play(keys)
                clean = diag_of(log)
                assert (screen_of(log), clean.get('reader_open'), clean.get('current_book')) == (READER, '1', book), clean
                want = [clean['actual_spine'], clean['actual_character']]
                # Otherwise lost settings or a lost page would pass.
                assert want[1] not in (saved[1], page[1]), (saved, page, want)
                stall = {'card.slow': '/Books/', 'card.after_press': str(len(keys)), 'telemetry': 'none'}
                log = play(keys, stall)
                assert max(map(int, ACTION_TOTAL.findall(log))) >= BUDGET_US, f'{name}: it did not run out of time'
                if screen_of(log) != HOME or diag_of(log).get('reader_open') == '1':
                    return f'{name}: ended on screen {screen_of(log)} with {diag_of(log)}'
                if list(reopened(binary, d)) != [book, *want]:
                    return f'{name}: a cold boot did not reopen {want}'
                if problem := read_problem(play(keys + (BACK,), stall), book, want):
                    return f'{name}: Read opened {problem}'
                if problem := other_book_problem(play(keys + TO_OTHER_BOOK, stall), book):
                    return f'{name}: Books opened {problem}'
            # The book's first read verifies it, so the stall is in the reflow.
            refuse = {**stall, 'card.slow.skip': '1', 'store.refuse': f'card-write:/newt-sd/Newt/State/{record}',
                      'store.refuse.after': str(len(keys))}
            log = play(keys, refuse)
            if screen_of(log) != HOME or diag_of(log).get('reader_open') == '1':
                return f'an unsaved Save of {what} ended on screen {screen_of(log)} with {diag_of(log)}'
            assert list(reopened(binary, d))[:2] == [book, saved[0]], 'the Save saved the page'
            if problem := read_problem(play(keys + (BACK,), refuse), book, want):
                return f'Read after an unsaved Save of {what}: {problem}'


def presses_before_home_do_nothing(binary):
    """Presses queued before a timed-out jump, made during it or its close, or
    while the panel draws Home leave that Home as it is. Power sleeps: made
    before the close it wakes to the page, as on main, and later to Home."""
    with tempfile.TemporaryDirectory(prefix='newt-stale-press-') as td:
        d = Path(td)
        book, saved, page, load, keys, record = jump_setup(binary, d)
        stall = timeout_stall(binary, d, keys)
        log = run(binary, d, keys, {**stall, 'work.trace': '1'})
        home = (d / 'frame.pbm').read_bytes()
        # Home's paint is the run's last refresh.
        last = str(sum(map(int, REFRESHES.findall(log))))
        for when, conf in (('before the jump', None),
                           ('during the jump', {'card.back': '/Books/'}),
                           ('as the jump ran out of time', {'card.slow': '/Cache/Index/', 'card.back.close': '/Index/'}),
                           ('during its close', {'card.back': '/Stats/'}),
                           ("during Home's refresh", {'refresh.press': last})):
            for name, buttons in (('Select', (CONFIRM,)), ('Next', (RIGHT,)), ('Back', (BACK,)),
                                  ('Next and Select', (RIGHT, CONFIRM)), ('Power', (POWER,))):
                if conf is None:
                    script, faults = keys + tuple(key for press in buttons for key in (QUEUED, press)), stall
                else:
                    script, faults = keys, {**stall, **conf, 'card.button': ','.join(map(str, buttons))}
                log = run(binary, d, script, faults)
                exit_kind = (d / 'exit.txt').read_text().strip()
                if name != 'Power':
                    if exit_kind != 'idle' or screen_of(log) != HOME or (d / 'frame.pbm').read_bytes() != home:
                        return f'{name} {when} ended on screen {screen_of(log)} (exit={exit_kind!r}), not the same Home'
                    continue
                if exit_kind != 'sleep':
                    return f'Power {when} ended {exit_kind!r} on screen {screen_of(log)}'
                if list(reopened(binary, d)) != [book, *page]:
                    return f'Power {when} did not save the shown page {page}'
                log = run(binary, d, script + (rust_preview.WAKE,), faults)
                if when in ('before the jump', 'during the jump', 'as the jump ran out of time'):
                    if problem := read_problem(log, book, page):
                        return f'Power {when} woke to {problem}'
                elif screen_of(log) != HOME:
                    return f'Power {when} woke to screen {screen_of(log)}, not Home'


def presses_after_home_act(binary):
    """A press made once Home is on the panel acts as after an ordinary Back,
    while Home's first card work still reads. A stale press does none of it."""
    with tempfile.TemporaryDirectory(prefix='newt-fresh-press-') as td:
        d = Path(td)
        book, saved, page, load, keys, record = jump_setup(binary, d)
        stall = timeout_stall(binary, d, keys)
        back = load[:2] + (BACK,)
        # The first metadata read comes after Home's paint.
        later = {'card.back': '/Cache/Meta/'}
        for name, buttons in (('Select', (CONFIRM,)), ('Back', (BACK,)), ('Next and Select', (RIGHT, CONFIRM))):
            press = {'card.button': ','.join(map(str, buttons))}
            log = run(binary, d, back, {**later, **press, 'card.after_press': str(len(back))})
            want = (screen_of(log), diag_of(log).get('reader_open'), diag_of(log).get('current_book'))
            assert want[0] not in (HOME, None), f'{name} after an ordinary Back stayed Home'
            for what, queued in (('', ()), (' with Select queued before it', (QUEUED, CONFIRM))):
                log = run(binary, d, keys + queued, {**stall, **later, **press})
                got = (screen_of(log), diag_of(log).get('reader_open'), diag_of(log).get('current_book'))
                if got != want:
                    return f'{name} on the Home a timed-out jump shows{what} gave {got}, not {want}'
        # The first Home since a wake also reads the build record.
        wake = load[:2] + (POWER, rust_preview.WAKE)
        ends = []
        for after_wake, faults in (((BACK,), {}), (keys[2:], {'card.slow': '/Books/'})):
            log = run(binary, d, wake + after_wake, {
                **faults, 'card.after_press': str(len(after_wake)),
                'card.back': '/State/newt-seen', 'card.button': str(CONFIRM)})
            ends.append((screen_of(log), diag_of(log).get('reader_open')))
        assert max(map(int, ACTION_TOTAL.findall(log))) >= BUDGET_US, 'the jump after a wake did not run out of time'
        assert ends[0][0] not in (HOME, None), 'Select after an ordinary Back since a wake stayed Home'
        if ends[1] != ends[0]:
            return f'Select on the first Home since a wake gave {ends[1]}, not {ends[0]}'


def stale_press_keeps_whats_new(binary):
    """A wake into a book after an update: the Home a timed-out jump shows is
    the first since, so What's new follows it, also after a stale Select."""
    with tempfile.TemporaryDirectory(prefix='newt-stale-whats-new-') as td:
        d = Path(td)
        _, _, _, load, jump, _ = jump_setup(binary, d)
        run(binary, d, load[:2] + (POWER,))
        seen = 'Newt/State/newt-seen.nrs'
        preview_driver.older_seen_build(d / 'card' / seen)
        older = (d / 'card' / seen).read_bytes()
        shutil.rmtree(d / 'seed-card')
        shutil.copytree(d / 'card', d / 'seed-card')
        keys = jump[2:]
        stall = timeout_stall(binary, d, keys)

        def shown(faults):
            log = run(binary, d, keys, {**stall, 'work.trace': '1', **faults})
            return screen_of(log), (d / 'frame.pbm').read_bytes(), (d / 'card' / seen).read_bytes(), log

        *want, log = shown({})
        assert want[0] == DEVICE and want[2] != older, f"no What's new on screen {want[0]}"
        # What's new is the run's last refresh, and Home's final one is before it.
        home = str(sum(map(int, REFRESHES.findall(log))) - 1)
        *got, _ = shown({'refresh.press': home, 'card.button': str(CONFIRM)})
        if got != want:
            return f"Select during Home's refresh left screen {got[0]}, the record {'old' if got[2] == older else 'new'}"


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


def short_cached_chapter_turns_without_loading(binary):
    """A turn into a short cached chapter draws its page as the only new frame."""
    with tempfile.TemporaryDirectory(prefix='newt-no-loading-') as td:
        d = Path(td)
        seed(binary, d, 'healthy', 0)
        shown = run(binary, d, TO_CHAPTER_END)
        turned = run(binary, d, TO_CHAPTER_END + (CROSS_CHAPTER_TURN,))
        spines = int(diag_of(shown)['actual_spine']), int(diag_of(turned)['actual_spine'])
        assert spines[1] == spines[0] + 1, spines
        frames = int(GENERATION.findall(turned)[-1]) - int(GENERATION.findall(shown)[-1])
        if frames != 1:
            return f'a turn into a short cached chapter drew {frames} frames, so Loading showed first'


EARLY_CLEARED_CANCEL = (
    'reader_image_action.rs',
    '            Some(ReaderUiIntent::Home) => {\n'
    '                self.reflow_anchor = None;',
    '            Some(ReaderUiIntent::Home) => {\n'
    '                self.reflow_anchor = None;\n'
    '                self.closed_exit = ClosedExit::None;',
)
TIMED_OUT_EXIT_TAKES_LOAN = (
    'reader_image_action.rs',
    '|| (self.closed_exit == ClosedExit::TimedOut && matches!(action, Action::Back | Action::Sleep)) {',
    '|| false {',
)
# An open owner's timeout clears the exit state, as before the fix.
TIMED_OUT_CLEARED_WHILE_OPEN = (
    'reader_image_action.rs',
    'if had_progress && events.control.timed_out() && self.has_progress() {',
    'if !self.opened() && had_progress && events.control.timed_out() && self.has_progress() {',
)
# The exit after a stopped action skips its checkpoint.
STOPPED_EXIT_SKIPS_CHECKPOINT = (
    'reader_image_exit.rs',
    'core::mem::replace(&mut self.closed_exit, ClosedExit::None) != ClosedExit::None;',
    'core::mem::replace(&mut self.closed_exit, ClosedExit::None) != ClosedExit::None;\n'
    '        if allow_cancelled { return Ok(()); }',
)
TIMED_OUT_EXIT_REFUSED = (
    'reader_image_exit.rs',
    'core::mem::replace(&mut self.closed_exit, ClosedExit::None) != ClosedExit::None;',
    'core::mem::replace(&mut self.closed_exit, ClosedExit::None) == ClosedExit::Cancelled;',
)
# Every screen but Home dispatches a cancel Back, as before the fix.
CANCEL_BACK_EVERYWHERE = (
    'app_runtime/run_loop.rs',
    '        _ => input::Screen::Other,',
    '        _ => input::Screen::Library,',
)
# Loading before every cross-chapter Next, as the first #103 fix did.
LOADING_EVERY_CROSS_CHAPTER_TURN = (
    'reader_image_action.rs',
    '                failed.spine > 0\n            };\n        }\n        false\n',
    '                failed.spine > 0\n            };\n        }\n'
    '        action == Action::Next && book.ui.panel == ReaderPanel::Page\n'
    '            && book.reader.info().page + 1 >= book.reader.info().page_count\n',
)
LIBRARY_KEEPS_CANCEL_BACK = (
    'app_runtime/run_loop.rs',
    'dispatch_back.then_some(input::Action::Back)',
    '(dispatch_back && ui.app.screen == Screen::EpubReading).then_some(input::Action::Back)',
)
# #199: a timed-out action leaves its closed reader on screen.
STAYS_IN_READER = (
    'reader_image_action.rs',
    'if !from_panel || !timed_out',
    'if true || !from_panel || !timed_out',
)
# #199: a timed-out page turn goes Home too.
TURN_GOES_HOME = (
    'reader_image_action.rs',
    'if !from_panel || !timed_out',
    'let _ = from_panel;\n            if !timed_out',
)
# #238: a Save's reopen clears the exit that would let it go Home.
SAVE_STAYS_IN_READER = (
    'reader_image_action.rs',
    '(self.opened() && self.closed_exit != ClosedExit::TimedOut)',
    'self.closed_exit != ClosedExit::TimedOut',
)
# #238: a Save out of time closes the book before its page is saved.
UNSAVED_BOOK_CLOSES = (
    'reader_image_preferences.rs',
    'if !saved && !pending && super::action::ran_out(events) {',
    'if false && !saved && !pending && super::action::ran_out(events) {',
)
# #238: Read opens the book under the settings before the Save.
OLD_SETTINGS_STAY = (
    'reader_image_action.rs',
    '                self.settings = home.preferences.settings();\n',
    '',
)
# #238: the page a Save couldn't write is dropped with its closed book.
UNSAVED_SAVE_DROPPED = (
    'reader_image_action.rs',
    'pending |= !self.has_progress() && !self.saves.checkpoint_saved();',
    'pending |= false;',
)
# #199: a waiting Back or Power doesn't exit by itself.
WAITING_PRESS_IGNORED = (
    'reader_image_action.rs',
    'events.control.timed_out() && events.control.snapshot(millis()).reason & 1 == 0',
    'events.control.timed_out()',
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
    '\n                || ui.app.screen != Screen::EpubReading { return repaint; }',
    ' { return repaint; }',
)
# #199: a page the close couldn't save stays pending.
UNSAVED_STAYS = (
    'reader_image_action.rs',
    'if !pending { self.recovery = None; }',
    'let _ = pending;',
)
# #199: the timeout drops a position that was already pending.
PENDING_DROPPED = (
    'reader_image_action.rs',
    'if !pending { self.recovery = None; }',
    'let _ = pending; self.recovery = None;',
)
# #199: a press made before Home shows acts on it.
STALE_PRESS_ACTS = (
    'app_runtime/run_loop.rs',
    'let stale = ui.home_unseen && button != input::Button::Power as u8;',
    'let stale = false;',
)
# #199: Power made before Home shows does nothing.
STALE_POWER_IGNORED = (
    'app_runtime/run_loop.rs',
    'let stale = ui.home_unseen && button != input::Button::Power as u8;',
    'let stale = ui.home_unseen;',
)
# #199: presses made during Home's refresh act.
CLEARED_BEFORE_PAINT = (
    'app_runtime/run_loop.rs',
    'if home_painted { ui.home_unseen = false; }',
    'let _ = home_painted; ui.home_unseen = false;',
)
# #199: presses after Home showed still do nothing.
NEVER_CLEARED = (
    'app_runtime/run_loop.rs',
    'if home_painted { ui.home_unseen = false; }',
    'let _ = home_painted;',
)
# #199: Home's idle card work runs before the stale presses are dropped.
IDLE_BEFORE_DRAIN = (
    'app_runtime/run_loop.rs',
    '        if ui.home_unseen { continue; }\n',
    '',
)
# #199: the first Home's build record is read before the stale presses are dropped.
FIRST_HOME_READS = (
    'app_runtime/run_loop.rs',
    'if !ui.home_unseen { finish_first_paint(home, ui, reader, logical, &events)?; }',
    'finish_first_paint(home, ui, reader, logical, &events)?;',
)
# #199: a stale press does the card work a press on Home waits for.
STALE_PRESS_WORKS = (
    'app_runtime/run_loop.rs',
    'if stale {\n',
    'if stale {\n'
    '                reader.work(home, ui, Work::None, logical, events);\n',
)
# #199: a stale press starts an answer that nothing paints.
STALE_PRESS_BEGINS = (
    'app_runtime/run_loop.rs',
    'if stale {\n',
    'if stale {\n'
    '                ui.begin_press(reader);\n',
)


def check(case, binary):
    problem = case(binary)
    if problem:
        raise SystemExit(f'FAIL {case.__name__}: {problem}')
    print(f'PASS {case.__name__}')


def main():
    binary = rust_preview.FIRMWARE if len(sys.argv) == 2 else rust_preview.build()
    check(back_cancels_live_turn_and_saves, binary)
    check(library_cancel_goes_home_and_keeps_book, binary)
    check(library_cancel_queue_keeps_later_screen, binary)
    check(short_cached_chapter_turns_without_loading, binary)
    check(stalled_turn_exits_and_saves, binary)
    strict = rust_preview.control([NO_SESSION], optimize=False)
    check(stalled_turn_exits_and_saves, strict)
    check(timed_out_action_goes_home, binary)
    check(timed_out_action_goes_home, strict)
    check(timed_out_save_goes_home, binary)
    check(presses_before_home_do_nothing, binary)
    check(presses_after_home_act, binary)
    check(stale_press_keeps_whats_new, binary)
    check(unsaved_page_is_dropped, binary)
    check(power_timeout_sleeps, rust_preview.control([POWER_TIMES_OUT], optimize=False))
    if not negative_controls(__file__):
        return
    for case, edits, label in (
        (back_cancels_live_turn_and_saves, [EARLY_CLEARED_CANCEL], 'early-cleared-cancel'),
        (stalled_turn_exits_and_saves, [NO_SESSION, TIMED_OUT_EXIT_TAKES_LOAN], 'timed-out-exit-takes-loan'),
        (stalled_turn_exits_and_saves, [NO_SESSION, TIMED_OUT_EXIT_REFUSED], 'timed-out-exit-refused'),
        (stalled_turn_exits_and_saves, [STOPPED_EXIT_SKIPS_CHECKPOINT], 'session-exit-skips-checkpoint'),
        (stalled_turn_exits_and_saves, [NO_SESSION, STOPPED_EXIT_SKIPS_CHECKPOINT], 'strict-exit-skips-checkpoint'),
        (stalled_turn_exits_and_saves, [TIMED_OUT_CLEARED_WHILE_OPEN], 'timed-out-cleared-while-open'),
        (library_cancel_goes_home_and_keeps_book, [LIBRARY_KEEPS_CANCEL_BACK], 'library-keeps-cancel-back'),
        (library_cancel_queue_keeps_later_screen, [CANCEL_BACK_EVERYWHERE], 'cancel-back-everywhere'),
        (short_cached_chapter_turns_without_loading, [LOADING_EVERY_CROSS_CHAPTER_TURN],
         'loading-every-cross-chapter-turn'),
        (timed_out_action_goes_home, [STAYS_IN_READER], 'stays-in-reader'),
        (timed_out_save_goes_home, [SAVE_STAYS_IN_READER], 'save-stays-in-reader'),
        (timed_out_save_goes_home, [UNSAVED_BOOK_CLOSES], 'unsaved-book-closes'),
        (timed_out_save_goes_home, [OLD_SETTINGS_STAY], 'old-settings-stay'),
        (timed_out_save_goes_home, [UNSAVED_SAVE_DROPPED], 'unsaved-save-dropped'),
        (stalled_turn_exits_and_saves, [TURN_GOES_HOME], 'turn-goes-home'),
        (presses_before_home_do_nothing, [WAITING_PRESS_IGNORED], 'waiting-press-ignored'),
        (presses_before_home_do_nothing, [STALE_PRESS_ACTS], 'stale-press-acts'),
        (presses_before_home_do_nothing, [STALE_POWER_IGNORED], 'stale-power-ignored'),
        (presses_before_home_do_nothing, [CLEARED_BEFORE_PAINT], 'cleared-before-paint'),
        (presses_after_home_act, [IDLE_BEFORE_DRAIN], 'idle-before-drain'),
        (presses_after_home_act, [STALE_PRESS_WORKS], 'stale-press-works'),
        (presses_after_home_act, [FIRST_HOME_READS], 'first-home-reads'),
        (stale_press_keeps_whats_new, [STALE_PRESS_BEGINS], 'stale-press-begins'),
        # Without its clear, skipping idle would loop instead of failing the test.
        (timed_out_action_goes_home, [NEVER_CLEARED, IDLE_BEFORE_DRAIN], 'never-cleared'),
        (power_timeout_sleeps, [POWER_TIMES_OUT, SLEEP_GOES_HOME], 'sleep-goes-home'),
        (unsaved_page_is_dropped, [UNSAVED_STAYS], 'unsaved-stays'),
        (unsaved_page_is_dropped, [PENDING_DROPPED], 'pending-dropped'),
    ):
        problem = case(rust_preview.control(edits, optimize=False))
        if not problem:
            raise SystemExit(f'FAIL control {label}: {case.__name__} did not notice')
        print(f'PASS control {label}: {problem}')


if __name__ == '__main__':
    main()
