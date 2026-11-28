#!/usr/bin/env python3
"""Real-firmware preview tests for the #103 cancel contract, with negative controls.

- Back that cancels a live turn exits Home and saves the shown page to SD.
- A stalled turn, with or without a session, still lets Back and Power exit and save.
- A Contents jump or load that runs out of time closes the book and reopens
  it once at the shown page with a notice, over a sealed receipt or the
  strict fallback; Selects queued behind it land on the reopened page. A
  reopen that runs out of time too goes Home with no second try, and the
  unsaved page waits in memory for Read without locking Books. A book that
  changed meanwhile takes the normal open's Stale route (#199).
- Back or Power during a slow Contents jump exits and saves the shown page,
  with no reopen (#199).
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
HOME, READER, LIBRARY = 0, 4, 6
STATUS = re.compile(r'STATUS screen=(\d+) ')
GENERATION = re.compile(r'STATUS screen=\d+ gen=(\d+)')
ACTION_TOTAL = re.compile(r'Reader action: schema=\d+ total=(\d+) ')
# One row per reader open.
ROUTE_FLAGS = re.compile(r'Reader route: flags=(\d+) ')
STRICT_FALLBACK = 1 << 10  # ReaderOpenRoute::StrictFallback
# A live action's time budget (salamander/input OPEN_BUDGET_MS), in microseconds.
BUDGET_US = 20_000_000
STALE = 10  # newt_core::zip_container::Status::Stale
# Script code: a press queued behind the last one.
QUEUED = 8
DIAG_FIELD = re.compile(r'(reader_status|reader_open|actual_spine|actual_character|current_book)=(\d+)')
# From Home: Read, then turn to the first chapter's last page, which only an
# exit saves.
TO_CHAPTER_END = (BACK, RIGHT, RIGHT, RIGHT)
# The next turn crosses into the second chapter, short and cached by then.
CROSS_CHAPTER_TURN = RIGHT
# From a page: the menu, Contents, then the second row, a chapter whose
# opening anchor needs the producer.
TO_CONTENTS_ROW = (CONFIRM, RIGHT, CONFIRM, RIGHT)
# A receipt that can't seal: the reader opens over the strict fallback (#199).
SEAL_FAILS = (
    'sd_revision.rs',
    'file.sync() && file.commit(MAX_RECEIPT_BYTES, true)',
    '{ let _ = &mut file; false }',
)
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
    (directory / 'card-trace.txt').unlink(missing_ok=True)
    preview_driver.write_conf(directory, {'telemetry': 'sample', 'card.back': '', 'card.slow': '',
                                          'card.after_refresh': '', 'card.after_press': '', 'card.button': '', 'card.slow.count': '',
                                          'card.slow.edit': '', 'card.trace': '', 'store.refuse': '',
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


def jump_setup(binary, d, *, strict=False):
    """A card with two books, the first saved two pages in, then Read and one
    turn: a page only an exit or a due checkpoint saves. Returns (book, saved,
    page, to_row, record): to_row ends on the Contents row of a clean jump
    target that differs from both pages, and record is the first book's
    progress record on the card."""
    preview_driver.world(binary, d, preview_driver.parse(['--library-fixture', 'empty']))
    books = d / 'card/Newt/Books'
    books.mkdir(parents=True, exist_ok=True)
    (books / 'book-l.epub').write_bytes(page_turn_fixtures.build_book('l'))
    run(binary, d, (CONFIRM, CONFIRM, RIGHT, RIGHT, BACK), from_seed=False)
    record, = (d / 'card/Newt/State').glob('nb*.nrs')
    (books / 'book-s.epub').write_bytes(page_turn_fixtures.build_book('s'))
    shutil.copytree(d / 'card', d / 'seed-card')
    book, *saved = reopened(binary, d)
    to_page = (BACK, RIGHT)
    log = run(binary, d, to_page)
    fallback = any(int(flags) & STRICT_FALLBACK for flags in ROUTE_FLAGS.findall(log))
    assert fallback == strict, f'the open took the strict fallback: {fallback}'
    shown = diag_of(log)
    page = [shown['actual_spine'], shown['actual_character']]
    to_row = to_page + TO_CONTENTS_ROW
    clean = diag_of(run(binary, d, to_row + (CONFIRM,)))
    target = [clean['actual_spine'], clean['actual_character']]
    # Otherwise a jump that saved its target, or a lost turn, would pass.
    assert len({tuple(saved), tuple(page), tuple(target)}) == 3, (saved, page, target)
    return book, saved, page, to_row, record.name


def timeout_stall(binary, d, keys):
    """The card.slow stall on the first book read the last of `keys` does,
    which runs that action out of time."""
    stall = {'card.slow': '/Books/', 'card.after_press': str(len(keys))}
    assert int(ACTION_TOTAL.findall(run(binary, d, keys, stall))[-1]) >= BUDGET_US, f'{keys} did not run out of time'
    return stall


def stalls(directory):
    path = directory / 'card-trace.txt'
    return sum(line.startswith('stall ') for line in (path.read_text().splitlines() if path.exists() else ()))


def notice_only(page, frame):
    """Whether `frame` is the PBM `page` with only its bottom band changed:
    the timeout notice drawn over the page (render_verification_notice)."""
    _, size, page_bits = page.split(b'\n', 2)
    frame_bits = frame.split(b'\n', 2)[2]
    width, height = map(int, size.split())
    row = width // 8
    changed = [y for y in range(height) if page_bits[y * row:(y + 1) * row] != frame_bits[y * row:(y + 1) * row]]
    return bool(changed) and min(changed) >= height * 4 // 5


def timed_out_jump_reopens_page(binary, *, strict=False):
    """The #199 repro: a Contents jump that a stalled card runs out of time
    closes the book and opens it again on the shown page, with the timeout
    notice over it, and the reader stays open. Back then saves that page."""
    with tempfile.TemporaryDirectory(prefix='newt-jump-timeout-') as td:
        d = Path(td)
        book, saved, page, to_row, _ = jump_setup(binary, d, strict=strict)
        run(binary, d, to_row[:2])
        plain = (d / 'frame.pbm').read_bytes()
        opens = len(ROUTE_FLAGS.findall(run(binary, d, to_row)))
        keys = to_row + (CONFIRM,)
        stall = timeout_stall(binary, d, keys)
        log = run(binary, d, keys, stall)
        shown = diag_of(log)
        if screen_of(log) != READER or shown.get('reader_open') != '1':
            return f'a timed-out jump left the reader (screen={screen_of(log)}, {shown})'
        if [shown['actual_spine'], shown['actual_character']] != page:
            return f'a timed-out jump showed {shown} instead of the page {page}'
        if len(ROUTE_FLAGS.findall(log)) != opens + 1:
            return f'a timed-out jump opened the book {len(ROUTE_FLAGS.findall(log)) - opens} more times, not once'
        if not notice_only(plain, (d / 'frame.pbm').read_bytes()):
            return 'the reopened page after a timed-out jump has no timeout notice over it'
        log = run(binary, d, keys + (BACK,), stall)
        if screen_of(log) != HOME:
            return f'Back after a timed-out jump did not go Home (screen={screen_of(log)})'
        got = reopened(binary, d)
        if list(got) != [book, *page]:
            return f'Back after a timed-out jump: a cold boot restored {got} instead of the shown page {[book, *page]}'


def strict_timed_out_jump_reopens_page(binary):
    """The same over the strict fallback."""
    return timed_out_jump_reopens_page(binary, strict=True)


def queued_selects_land_on_reopened_page(binary):
    """Selects queued behind a timed-out jump act on the reopened page: they
    open no Contents row, so the reader keeps the shown page (#199)."""
    with tempfile.TemporaryDirectory(prefix='newt-jump-queued-') as td:
        d = Path(td)
        book, saved, page, to_row, _ = jump_setup(binary, d)
        keys = to_row + (CONFIRM,)
        stall = timeout_stall(binary, d, keys)
        for queued in ((QUEUED, CONFIRM), (QUEUED, CONFIRM, QUEUED, CONFIRM)):
            shown = diag_of(run(binary, d, keys + queued, stall))
            if shown.get('reader_open') != '1' or [shown['actual_spine'], shown['actual_character']] != page:
                return f'{len(queued) // 2} Select(s) queued behind a timed-out jump left {shown}, not the page {page}'


def exit_during_slow_jump_saves_page(binary):
    """Back or Power during a slow Contents jump, before or just after its
    time runs out, exits with no reopen, and one during the timeout's own
    close stops its reopen. Each leaves the shown page saved (#199)."""
    with tempfile.TemporaryDirectory(prefix='newt-jump-exit-') as td:
        d = Path(td)
        book, saved, page, to_row, _ = jump_setup(binary, d)
        opens = len(ROUTE_FLAGS.findall(run(binary, d, to_row)))
        keys = to_row + (CONFIRM,)
        stall = timeout_stall(binary, d, keys)
        for what, reopens, conf in (('during a jump', 0, {**stall, 'card.slow': '', 'card.back': '/Books/'}),
                                    ('as a jump ran out of time', 0, {**stall, 'card.back': '/Books/'}),
                                    ("during a timed-out jump's close", 1, {**stall, 'card.back': '/Stats/'})):
            for name, button in (('Back', BACK), ('Power', POWER)):
                log = run(binary, d, keys, {**conf, 'card.button': str(button)})
                exit_kind = (d / 'exit.txt').read_text().strip()
                if (exit_kind != 'sleep') if button == POWER else (screen_of(log) != HOME):
                    return f'{name} {what} left screen {screen_of(log)} (exit={exit_kind!r})'
                if len(ROUTE_FLAGS.findall(log)) != opens + reopens:
                    return f'{name} {what} opened the book {len(ROUTE_FLAGS.findall(log)) - opens} more times, not {reopens}'
                got = reopened(binary, d)
                if list(got) != [book, *page]:
                    return f'{name} {what}: a cold boot restored {got} instead of the shown page {[book, *page]}'


def power_timeout_sleeps(binary):
    """A Power press whose own work runs out of time still sleeps with the
    shown page saved: it doesn't reopen the book (#199)."""
    with tempfile.TemporaryDirectory(prefix='newt-power-timeout-') as td:
        d = Path(td)
        book, saved, page, to_row, _ = jump_setup(binary, d)
        keys = to_row[:2]
        opens = len(ROUTE_FLAGS.findall(run(binary, d, keys)))
        log = run(binary, d, keys + (POWER,))
        exit_kind = (d / 'exit.txt').read_text().strip()
        if exit_kind != 'sleep' or len(ROUTE_FLAGS.findall(log)) != opens:
            return (f'a timed-out Power press ended {exit_kind!r} and opened the book '
                    f'{len(ROUTE_FLAGS.findall(log)) - opens} more times')
        got = reopened(binary, d)
        if list(got) != [book, *page]:
            return f'a timed-out Power press: a cold boot restored {got} instead of the shown page {[book, *page]}'


def double_timeout_goes_home(binary):
    """A Contents load runs out of time and its close can't save the shown page.
    The reopen still lands on that page. When the reopen runs out of time too,
    the reader goes Home with no second try and doesn't lock Books: Read
    restores the page once the open confirms the book, and opening the other
    book drops it, so the first later opens on its saved page. A failed open of
    the other book keeps it (#199)."""
    with tempfile.TemporaryDirectory(prefix='newt-double-timeout-') as td:
        d = Path(td)
        book, saved, page, to_row, record = jump_setup(binary, d)
        keys = to_row[:-2] + (CONFIRM,)
        # Only this book's progress writes from the Contents load on fail, so
        # its close keeps the page in memory and the other book saves as usual.
        once = {**timeout_stall(binary, d, keys), 'store.refuse.after': str(len(keys)),
                'store.refuse': f'card-write:/newt-sd/Newt/State/{record}'}
        shown = diag_of(run(binary, d, keys, once))
        if shown.get('reader_open') != '1' or [shown['actual_spine'], shown['actual_character']] != page:
            return f'a timed-out load with its save refused reopened on {shown}, not the shown page {page}'
        assert list(reopened(binary, d)) == [book, *saved], 'the close saved the page'
        # A third stall waits for a second try.
        log = run(binary, d, keys, {**once, 'card.slow.count': '3', 'card.trace': '/Books/'})
        if screen_of(log) != HOME:
            return f'a timed-out reopen did not go Home (screen={screen_of(log)})'
        if stalls(d) != 2:
            return f'a double timeout stalled {stalls(d)} times, so the book reopened {stalls(d) - 1} times, not once'
        refused = {**once, 'card.slow.count': '2'}
        shown = diag_of(run(binary, d, keys + (BACK,), refused))
        if shown.get('current_book') != book or [shown['actual_spine'], shown['actual_character']] != page:
            return f'Read after a double timeout opened {shown}, not the shown page {page}'
        to_other = (CONFIRM, DOWN, CONFIRM)
        other = diag_of(run(binary, d, keys + to_other, refused))
        if other.get('reader_open') != '1' or other.get('current_book') in (None, '0', book):
            return f'Books refused the other book after a double timeout ({other})'
        back = diag_of(run(binary, d, keys + to_other + (BACK, CONFIRM, UP, CONFIRM), refused))
        if back.get('current_book') != book or [back['actual_spine'], back['actual_character']] != saved:
            return f'after the other book, the first opened on {back}, not its saved page {saved}'
        # The other book can't be read: its failed open keeps the page.
        (d / 'seed-card/Newt/Books/book-s.epub').write_bytes(b'not a book')
        failed = run(binary, d, keys + to_other, refused)
        assert screen_of(failed) == LIBRARY, 'the unreadable book opened'
        shown = diag_of(run(binary, d, keys + to_other + (BACK, BACK), refused))
        if shown.get('current_book') != book or [shown['actual_spine'], shown['actual_character']] != page:
            return f'Read after the other book failed to open shows {shown}, not the shown page {page}'


def changed_book_after_timeout_is_stale(binary):
    """A book that changes while a Contents jump times out: the reopen takes
    the normal open's Stale route and goes Home, and Read then shows what it
    shows for any changed book (#199)."""
    with tempfile.TemporaryDirectory(prefix='newt-jump-changed-') as td:
        d = Path(td)
        book, saved, page, to_row, _ = jump_setup(binary, d)
        path = '/newt-sd/Newt/Books/book-l.epub'
        # A Stale open leaves NVS state behind, so the reference runs on a copy.
        ref = Path(td) / 'ref'
        shutil.copytree(d, ref, ignore=shutil.ignore_patterns('ref'))
        run(binary, ref, (BACK,), {'card.edit': path, 'card.edit.on': '/Newt/State/'})
        changed = (ref / 'frame.pbm').read_bytes()
        keys = to_row + (CONFIRM,)
        stall = {**timeout_stall(binary, d, keys), 'card.slow.edit': path}
        log = run(binary, d, keys, stall)
        status = diag_of(log).get('reader_status')
        if screen_of(log) != HOME or status != str(STALE):
            return f'a book changed during a timed-out jump left screen {screen_of(log)}, status {status}, not Home and Stale'
        run(binary, d, keys + (BACK,), stall)
        if (d / 'frame.pbm').read_bytes() != changed:
            return 'Read after a changed book timed out shows something else than Read of a changed book'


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
    '    ) {\n        self.reflow_anchor = None;',
    '    ) {\n        self.reflow_anchor = None;\n        self.closed_exit = ClosedExit::None;',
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


# #199: a timed-out action leaves the book open, as before the reopen.
NO_REOPEN = (
    'reader_image_action.rs',
    'if reopen { return self.reopen_after_timeout_image(home, ui, logical, &mut events); }',
    '',
)
# A press that lands once the time has run out exits with no reopen, as main's
# did; the preview can't press there, so these skip the reopen instead.
CLOSED_EXIT = (NO_SESSION, NO_REOPEN)
# #199: Back or Power during a slow action reopens the book too.
BACK_REOPENS = (
    'reader_image_action.rs',
    'let reopen = events.control.timed_out() && self.closed_exit == ClosedExit::TimedOut\n'
    '                && ui.app.screen == Screen::EpubReading && events.control.snapshot(millis()).reason & 1 == 0;',
    'let reopen = self.closed_exit != ClosedExit::None;',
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
# #199: an action that left the reader's screen reopens the book too.
SLEEP_REOPENS = (
    'reader_image_action.rs',
    '                && ui.app.screen == Screen::EpubReading && events',
    '                && events',
)
# #199: a reopen that fails leaves the reader's screen open.
FAILED_REOPEN_STAYS = (
    'reader_image_action.rs',
    '        } else {\n            ui.app.screen = Screen::Home;\n            ui.app.selected = 0;\n        }\n        self.publish_notice_image(ui);\n        true',
    '        }\n        self.publish_notice_image(ui);\n        true',
)
# #199: pressing another book drops the kept page even when that book fails to open.
PRESS_DROPS = (
    'reader_image_work.rs',
    '        match work {\n            Work::None =>',
    '        if matches!(work, Work::OpenSelection(_)) { self.recovery = None; }\n'
    '        match work {\n            Work::None =>',
)
# #199: opening another book keeps the kept page.
OTHER_BOOK_KEEPS = (
    'reader_image_work.rs',
    '            self.recovery = None;\n            let prepared',
    '            let prepared',
)
# #199: a reopen that fails tries once more.
REOPEN_RETRIES = (
    'reader_image_action.rs',
    '        self.open_selected_image(home, ui, logical, events, false);\n',
    '        self.open_selected_image(home, ui, logical, events, false);\n'
    '        if !self.opened() { self.open_selected_image(home, ui, logical, events, false); }\n',
)
# #199: the page the timeout's close kept locks Books, as other kept pages do.
TIMEOUT_LOCKS_BOOKS = (
    'reader_image_action.rs',
    'if !kept && let Some(pending) = self.recovery.as_mut() { pending.locks_books = false; }',
    'let _ = kept;',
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
    check(stalled_turn_exits_and_saves, rust_preview.control([NO_SESSION], optimize=False))
    check(stalled_turn_exits_and_saves, rust_preview.control(CLOSED_EXIT, optimize=False))
    check(timed_out_jump_reopens_page, binary)
    check(strict_timed_out_jump_reopens_page, rust_preview.control([SEAL_FAILS], optimize=False))
    check(queued_selects_land_on_reopened_page, binary)
    check(exit_during_slow_jump_saves_page, binary)
    check(power_timeout_sleeps, rust_preview.control([POWER_TIMES_OUT], optimize=False))
    check(double_timeout_goes_home, binary)
    check(changed_book_after_timeout_is_stale, binary)
    if not negative_controls(__file__):
        return
    for case, edits, label in (
        (back_cancels_live_turn_and_saves, [EARLY_CLEARED_CANCEL], 'early-cleared-cancel'),
        (stalled_turn_exits_and_saves, [*CLOSED_EXIT, TIMED_OUT_EXIT_TAKES_LOAN], 'timed-out-exit-takes-loan'),
        (stalled_turn_exits_and_saves, [*CLOSED_EXIT, TIMED_OUT_EXIT_REFUSED], 'timed-out-exit-refused'),
        (stalled_turn_exits_and_saves, [STOPPED_EXIT_SKIPS_CHECKPOINT], 'session-exit-skips-checkpoint'),
        (stalled_turn_exits_and_saves, [NO_SESSION, STOPPED_EXIT_SKIPS_CHECKPOINT], 'strict-exit-skips-checkpoint'),
        (timed_out_jump_reopens_page, [TIMED_OUT_CLEARED_WHILE_OPEN], 'timed-out-cleared-while-open'),
        (library_cancel_goes_home_and_keeps_book, [LIBRARY_KEEPS_CANCEL_BACK], 'library-keeps-cancel-back'),
        (library_cancel_queue_keeps_later_screen, [CANCEL_BACK_EVERYWHERE], 'cancel-back-everywhere'),
        (short_cached_chapter_turns_without_loading, [LOADING_EVERY_CROSS_CHAPTER_TURN],
         'loading-every-cross-chapter-turn'),
        (timed_out_jump_reopens_page, [NO_REOPEN], 'no-reopen'),
        (queued_selects_land_on_reopened_page, [NO_REOPEN], 'queued-selects-no-reopen'),
        (exit_during_slow_jump_saves_page, [BACK_REOPENS], 'back-reopens'),
        (double_timeout_goes_home, [REOPEN_RETRIES], 'reopen-retries'),
        (power_timeout_sleeps, [POWER_TIMES_OUT, SLEEP_REOPENS], 'sleep-reopens'),
        (double_timeout_goes_home, [PRESS_DROPS], 'press-drops'),
        (double_timeout_goes_home, [OTHER_BOOK_KEEPS], 'other-book-keeps'),
        (double_timeout_goes_home, [TIMEOUT_LOCKS_BOOKS], 'timeout-locks-books'),
        (changed_book_after_timeout_is_stale, [FAILED_REOPEN_STAYS], 'failed-reopen-stays'),
    ):
        problem = case(rust_preview.control(edits, optimize=False))
        if not problem:
            raise SystemExit(f'FAIL control {label}: {case.__name__} did not notice')
        print(f'PASS control {label}: {problem}')


if __name__ == '__main__':
    main()
