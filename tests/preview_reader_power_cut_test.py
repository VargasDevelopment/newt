#!/usr/bin/env python3
"""Restore a settled page turn after abrupt power loss in the real host firmware,
and keep a refused save of the reading place from retrying faster than every 30 s
or trying a new place sooner than 5 s after the last attempt. Home drawn from the
card never shows an older place, and sleep writes Home's metadata after the place
within the exit's budget. A replacement the budget cuts off brings the old record back.
Presses take priority over optional Home metadata during the first idle save
and after Back."""
from pathlib import Path
import shutil
import struct
import sys
import tempfile

from preview_reader_cancel_test import (
    BACK, CONFIRM, POWER, RIGHT, cold_boot, diag_of, preview_driver, reopened, run, rust_preview,
)
from preview_reader_exit_budget_test import NO_DURABLE_RESTORE
from gate_tier import negative_controls
from preview_driver import WAIT_MINUTE


THIRTY_SECOND_CHECKPOINT = (
    'reader_image.rs',
    'const POSITION_CHECKPOINT_MS: u32 = 5000;',
    'const POSITION_CHECKPOINT_MS: u32 = PERIODIC_CHECKPOINT_MS;',
)
NO_BACK_OFF = (
    'reader_image.rs',
    'let tried = self.recovery.as_ref().map_or(self.saved, |pending| *pending.progress());',
    'let tried = self.saved;',
)
STUCK_BACK_OFF = (
    'reader_image.rs',
    'if live != tried.locator {',
    'if live != tried.locator && self.recovery.is_none() {',
)
NO_FLOOR = (
    'reader_image.rs',
    'const POSITION_CHECKPOINT_MS: u32 = 5000;',
    'const POSITION_CHECKPOINT_MS: u32 = 0;',
)
# Page building recorded only a verified attempt, so a refusal there came due
# again 2 s later on the idle path.
PRODUCER_FORGETS_REFUSAL = (
    'reader_image_idle_save.rs',
    """        last_progress.set(at);
        if result.progress == reader_book::checkpoint::Outcome::Verified
            && result.destination != reader_book::checkpoint::Outcome::Unconfirmed {
            *duty.accepted_open = false;
            Stop::None""",
    """        if result.progress == reader_book::checkpoint::Outcome::Verified
            && result.destination != reader_book::checkpoint::Outcome::Unconfirmed {
            *duty.accepted_open = false;
            last_progress.set(at);
            Stop::None""",
)

# The first idle save after an accepted open wrote Home's metadata itself,
# so a press waited for those writes.
FIRST_SAVE_WRITES_METADATA = (
    'reader_book_run.rs',
    'let publish_metadata = !idle;',
    'let publish_metadata = true;',
)

# After Home paints, optional metadata made a queued press wait for every write.
HOME_METADATA_IGNORES_INPUT = (
    'reader_image_work.rs',
    'self.publish_exit_metadata(home, &idle);',
    'let _ = idle; self.publish_exit_metadata(home, &boot::NoCancel);',
)

# Home trusted a title record kept for another place in the same chapter.
STALE_TITLE = (
    'reader_metadata/identity.rs',
    ' && get32(record, 16) == at.character',
    '',
)
# Sleep captured Home's metadata but never wrote it.
SLEEP_SKIPS_METADATA = (
    'reader_image_exit.rs',
    'self.publish_exit_metadata(home, &budget);',
    '',
)
# The port checked only a producer before each native call, so an exit's
# budget stopped only at the checks between calls and records.
PORT_IGNORES_ROUTE = (
    'native-storage/src/port.rs',
    'if !self.boundary() || !self.port.route.allowed() {',
    'if !self.boundary() {',
)
# A cancel after a FAT replacement moved the old record to its backup left it
# there, so the record's name stayed missing.
NO_ROLLBACK = (
    'native-storage/src/port.rs',
    '        if !self.allowed() || self.receipt_invalid() {\n            return self.rollback_pair(canonical, canonical_c, backup_c);\n        }',
    '        if !self.allowed() || self.receipt_invalid() {\n            return false;\n        }',
)
# With neither the check after the backup move nor the one before each call,
# the replacement went on to publish its provisional after the budget.
NO_CALL_LIMIT = [PORT_IGNORES_ROUTE, (
    'native-storage/src/port.rs',
    '        if !self.allowed() || self.receipt_invalid() {\n            return self.rollback_pair(canonical, canonical_c, backup_c);\n        }\n',
    '',
)]
# Each native call the sleep's metadata route makes, stalled in turn past the
# exit's 20 s: (case, settings). FAT renames reach the unlink of an old
# backup, and a refused write reaches the cleanup of the port's temporary.
STALLS = [
    ('a .ntpe read', {'card.slow': '.NPE', 'card.slow.every': '1'}),
    *((kind, {'card.slow.operation': f'card-{kind}'}) for kind in
      ('mkdir', 'open', 'stat', 'fstat', 'read', 'seek', 'write', 'sync', 'rename')),
    ('seek before a write', {'card.slow': '.PTM', 'card.slow.operation': 'card-seek'}),
    ('unlink', {'card.slow': '.PBK', 'card.slow.operation': 'card-unlink', 'card.rename.fat': '1'}),
    ('refused write', {'card.slow.operation': 'card-write',
                       'store.refuse': 'card-write:/newt-sd/Newt/Cache/Meta/'}),
]
# Calls that another call follows with no check between them. The control
# that removes the route from the port's check must fail these.
PER_CALL = ('mkdir', 'open', 'fstat', 'seek', 'seek before a write', 'sync')
QUIET = {'power-cut.after-paint-ms': '', 'script.press-after-paint-ms': '', 'script.next-press-after': ''}


def lantern_world(binary, world):
    preview_driver.world(binary, world, preview_driver.parse(['--library-fixture', 'empty']))
    books = world / 'card/Newt/Books'
    books.mkdir(parents=True, exist_ok=True)
    shutil.copy2(rust_preview.ROOT / 'tests/fixtures/the-small-lantern.epub',
                 books / 'The Small Lantern.epub')


def traced(world):
    """Each try at the place opens its nb record; the fake clock stands still
    through a try and its notice paint, so a paint without one is a turn."""
    rows = [row.split() for row in (world / 'card-trace.txt').read_text().splitlines()]
    tries = sorted({int(row[0]) for row in rows if row[1] == 'open' and '/State/nb' in row[2]})
    paints = [int(row[0]) for row in rows if row[1] == 'refresh' and int(row[0]) not in tries]
    stalls = [int(row[0]) for row in rows if row[1] == 'stall']
    return tries, paints, stalls


def too_soon(tries, gap):
    return [f'{at}->{later}' for at, later in zip(tries, tries[1:]) if later - at < gap]


def cold_home(binary, world):
    """Force a Meta lookup so the projection cannot mask missing or stale records."""
    for record in ('State/newt-resume.nrs', 'Cache/resume.pic', 'Cache/home.nhp'):
        (world / 'card/Newt' / record).unlink(missing_ok=True)
    cold_boot(world, QUIET)
    frames, log = rust_preview.run(binary, world, (), 'power-on')
    assert diag_of(log)['reader_open'] == '0', 'the book reopened instead of Home'
    return frames[-1]


def turns_survive_power_loss(binary, *, cold_binary=None):
    cold_binary = cold_binary or binary
    failures = []
    for case, turns in [('within a chapter', 1), ('across chapters', 3)]:
        with tempfile.TemporaryDirectory(prefix='newt-reader-power-cut-') as tmp:
            world = Path(tmp)
            lantern_world(binary, world)
            run(binary, world, (CONFIRM, CONFIRM) + (RIGHT,) * turns + (BACK,), from_seed=False)
            shutil.copytree(world / 'card', world / 'seed-card')
            saved = reopened(cold_binary, world)

            keys = (BACK, RIGHT)
            shown = diag_of(run(binary, world, keys))
            assert shown['reader_open'] == '1', shown
            page = (shown['current_book'], shown['actual_spine'], shown['actual_character'])
            assert page[0] == saved[0] and page != saved, (page, saved)
            assert (page[1] != saved[1]) == (turns == 3), (page, saved)
            panel = (world / 'panel.bin').read_bytes()

            # The open also saves. The fake's 4 s settle (SETTLE_MS) before the
            # turn plus the turn's 2 s of quiet put the turn more than 5 s after
            # it, so the turn's own save lands about 2 s after its paint and the
            # 3.1 s cut tests that save. A settle under 3 s would push it later.
            for delay, expected in [(1000, saved), (3100, page)]:
                shutil.rmtree(world / 'card')
                shutil.copytree(world / 'seed-card', world / 'card')
                trace = world / 'card-trace.txt'
                trace.unlink(missing_ok=True)
                cold_boot(world, {'power-cut.after-paint-ms': str(delay),
                                  'card.trace': '/newt-sd/Newt/Stats/st', 'card.trace.calls': '1'})
                frames, _ = rust_preview.run(binary, world, keys, 'power-on')
                assert not trace.exists(), 'the turned page waited for history title I/O'
                assert (world / 'exit.txt').read_text() == 'power-cut'
                assert frames[-1] == panel, 'the cut must happen on the turned page'
                assert not (world / 'retained.bin').exists(), 'the cut kept RTC words'
                (world / 'card/Newt/Cache/resume.pic').unlink(missing_ok=True)
                preview_driver.write_conf(world, {'power-cut.after-paint-ms': ''})
                restored = reopened(cold_binary, world)
                if restored != expected:
                    failures.append(f'{case}: a cut at {delay} ms restored {restored[1:]}, expected {expected[1:]}')
    return failures


def refused_saves_back_off(binary):
    """With every reading-place write refused, each new turn is tried within
    5 s, no try comes sooner than 5 s after the last, and the same place is
    retried no faster than every 30 s."""
    with tempfile.TemporaryDirectory(prefix='newt-reader-refused-place-') as tmp:
        world = Path(tmp)
        lantern_world(binary, world)
        run(binary, world, (CONFIRM, CONFIRM, BACK), from_seed=False)
        cold_boot(world, {
            'store.refuse': 'card-write:/newt-sd/Newt/State/nb', 'store.refuse.after': '1',
            'card.trace': '/newt-sd/', 'card.trace.time': '1', 'card.trace.panel': '1',
            # The second turn comes 3 s after the first turn's paint, 1 s after
            # its refused save, so its 2 s of quiet end 3 s after that try:
            # only the 5 s floor holds its own try back.
            'script.press-after-paint-ms': '3000', 'script.next-press-after': '2',
            'power-cut.after-paint-ms': '40000',
        })
        rust_preview.run(binary, world, (BACK, RIGHT, RIGHT), 'power-on')
        tries, paints, _ = traced(world)
    turns = paints[-2:]
    if len(turns) != 2:
        return [f'expected two turns, painted {turns}']
    failures = []
    for turn in turns:
        first = next((at for at in tries if at > turn), None)
        if first is None or first - turn > 5000:
            failures.append(f'the turn painted at {turn} ms was first tried at {first} ms')
    between = [at for at in tries if turns[0] < at < turns[1]]
    if not between or turns[1] + 2000 >= between[-1] + 5000:
        failures.append(f'the second turn must be quiet before the 5 s floor ({tries} ms, turns {turns})')
    elif soon := too_soon([at for at in tries if at > turns[0]], 5000):
        failures.append(f'tries came under 5 s apart: {soon} ms')
    retries = [at for at in tries if at > turns[-1]]
    if len(retries) < 2 or too_soon(retries, 30000):
        failures.append(f'the last place was tried at {retries} ms, painted at {turns[-1]} ms')
    return failures


def refused_during_page_building(binary):
    """A save refused while the producer builds pages waits 30 s like any
    other refused save, and page building does not hide the attempt."""
    with tempfile.TemporaryDirectory(prefix='newt-reader-refused-building-') as tmp:
        world = Path(tmp)
        lantern_world(binary, world)
        cold_boot(world, {
            'store.refuse': 'card-write:/newt-sd/Newt/State/nb', 'store.refuse.after': '3',
            'card.trace': '/newt-sd/', 'card.trace.time': '1', 'card.trace.panel': '1',
            'script.next-press-ms': '1000', 'script.next-press-after': '2',
            # Page building after the turn stalls on one read, so the turn's
            # refused save and its retry both run inside the producer.
            'card.slow': '/newt-sd/', 'card.slow.producer': '1', 'card.slow.ms': '35000',
            'card.slow.press': '3',
            'power-cut.after-paint-ms': '75000',
        })
        rust_preview.run(binary, world, (CONFIRM, CONFIRM, RIGHT), 'power-on')
        tries, paints, stalls = traced(world)
    turn = paints[-1]
    refused = [at for at in tries if at > turn]
    if len(stalls) != 1 or not refused or not refused[0] < stalls[0]:
        return [f'expected a refusal before one producer stall: tries {refused}, stalls {stalls}']
    if len(refused) < 3 or too_soon(refused, 30000):
        return [f'a refusal during page building was retried at {refused} ms']
    return []


def press_during_first_save(binary):
    """The first save after an open leaves Home's metadata to a later pass that
    a press stops. With a metadata write stalled 3 s, a turn due 3 s after the
    first turn's paint, during that turn's save, still paints on time."""
    with tempfile.TemporaryDirectory(prefix='newt-reader-first-save-press-') as tmp:
        world = Path(tmp)
        lantern_world(binary, world)
        run(binary, world, (CONFIRM, CONFIRM, BACK), from_seed=False)
        cold_boot(world, {
            'card.trace': '/newt-sd/', 'card.trace.time': '1', 'card.trace.panel': '1',
            'card.slow': '/Cache/Meta/', 'card.slow.operation': 'card-write',
            'card.slow.ms': '3000', 'card.slow.press': '2',
            'script.press-after-paint-ms': '3000', 'script.next-press-after': '2',
            'power-cut.after-paint-ms': '1000',
        })
        rust_preview.run(binary, world, (BACK, RIGHT, RIGHT), 'power-on')
        tries, paints, _ = traced(world)
    turns = paints[-2:]
    if len(turns) != 2 or not any(turns[0] < at < turns[1] for at in tries):
        return [f'the first turn must save before the second (turns {turns}, tries {tries})']
    if (late := turns[1] - turns[0] - 3000) >= 1000:
        return [f'a turn during the first save after an open painted {late} ms late']
    return []


def press_during_exit_metadata(binary):
    """After Back paints Home, a press can interrupt optional metadata work,
    and a stack of slow syncs cannot keep it busy long after the exit."""
    failures = []
    keys = (CONFIRM, CONFIRM, RIGHT, BACK)
    for offset in (None, 401):
        with tempfile.TemporaryDirectory(prefix='newt-reader-exit-metadata-press-') as tmp:
            world = Path(tmp)
            lantern_world(binary, world)
            if offset is None:
                press = {'card.back': '.NCI', 'card.button': str(RIGHT), 'card.after_press': str(len(keys))}
            else:
                press = {'script.press-after-paint-ms': str(offset), 'script.next-press-after': str(len(keys))}
            run(binary, world, keys if offset is None else keys + (RIGHT,), {
                'card.trace': '/newt-sd/', 'card.trace.time': '1', 'card.trace.panel': '1',
                'card.slow': '/Cache/Meta/', 'card.slow.operation': 'card-sync',
                'card.slow.ms': '200', 'card.slow.every': '1', 'card.slow.press': str(len(keys)),
                **press,
            }, from_seed=False)
            rows = [(int(at), op) for at, op, _ in (
                line.split(' ', 2) for line in (world / 'card-trace.txt').read_text().splitlines())]
        physical = [i for i, (_, op) in enumerate(rows) if op == 'physical']
        assert len(physical) == len(keys) + 1, 'the reader must receive the press after Back'
        back, received = physical[-2:]
        home = next(at for at, op in rows[back + 1:received] if op == 'refresh')
        if offset is None:
            arrival, = (at for at, op in rows[back + 1:received] if op == 'inject')
        else:
            # The scripted press comes due just after two slow syncs. If
            # optional work starts a third, the input poll itself will be late.
            arrival = home + offset
        painted = next((at for at, op in rows[received + 1:] if op == 'refresh'), None)
        if painted is None:
            failures.append('Home did not paint the press during metadata publication')
        elif (late := painted - arrival) > 100:
            failures.append(f'Home painted the press {late} ms after it arrived during metadata publication')
    return failures


def stale_metadata_home(binary):
    """A cut can leave Home's metadata a turn behind the saved place. Home drawn
    from the card then shows the saved place without a title, never the older
    place's title."""
    with tempfile.TemporaryDirectory(prefix='newt-reader-stale-home-') as tmp:
        world = Path(tmp)
        lantern_world(binary, world)
        run(binary, world, (CONFIRM, CONFIRM, RIGHT, BACK), from_seed=False)
        shutil.copytree(world / 'card', world / 'seed-card')
        homes = {}
        for name, keys in [('previous', (BACK, RIGHT, BACK)), ('titled', (BACK, RIGHT, RIGHT, BACK))]:
            run(binary, world, keys, QUIET)
            homes[name] = cold_home(binary, world)
        for record in (world / 'card/Newt/Cache/Meta').glob('*.NCI'):
            record.unlink()
        homes['untitled'] = cold_home(binary, world)
        assert len(set(homes.values())) == 3, 'the reference Homes must differ'
        # Idle saves leave Home's metadata to a pass 30 s after the open, so
        # the cut keeps the second turn's place without its title.
        run(binary, world, (BACK, RIGHT, RIGHT), {'power-cut.after-paint-ms': '3100'})
        assert (world / 'exit.txt').read_text() == 'power-cut'
        stale = cold_home(binary, world)
    if stale == homes['titled']:
        return ["Home after a cut showed the older place's title"]
    if stale == homes['previous']:
        return ['Home after a cut showed the previous page']
    if stale != homes['untitled']:
        return ['Home after a cut differs from the saved page without its title']
    return []


def sleep_world(binary, world):
    """A card read into chapter 1, and the pace and turns that cross into
    chapter 2. The exit comes 1 s after the turn into chapter 2 paints, before
    that turn's own save, so the exit saves the place. Idle saves leave Home's
    metadata to a pass 30 s after the open, so the exit writes it."""
    lantern_world(binary, world)
    run(binary, world, (CONFIRM, CONFIRM, RIGHT, RIGHT, BACK), from_seed=False)
    shutil.copytree(world / 'card', world / 'seed-card')
    return {**QUIET, 'script.press-after-paint-ms': '1000', 'script.next-press-after': '3'}, (BACK, RIGHT, RIGHT)


def sleep_writes_home_metadata(binary, *, cold_binary=None):
    """Sleep writes Home's metadata after the reading place, best effort. After
    a sleep in a new chapter, a cold boot reopens the saved place by itself.
    Home drawn from the card matches Home after Back there: that chapter's
    title and percent, or with the metadata write refused, the same fallback."""
    cold_binary = cold_binary or binary
    refused = 'card-write:/newt-sd/Newt/Cache/Meta/'
    with tempfile.TemporaryDirectory(prefix='newt-reader-sleep-home-') as tmp:
        world = Path(tmp)
        paced, turns = sleep_world(binary, world)
        backed = {}
        for refuse in ('', refused):
            run(binary, world, turns + (BACK,), {**paced, 'store.refuse': refuse})
            backed[refuse] = cold_home(binary, world)
            if not refuse:
                place = reopened(binary, world)
        assert place[1] == '1', f'the turns must end in chapter 2 ({place})'
        assert backed[''] != backed[refused], 'the refusal must reach Home metadata'
        failures = []
        for refuse in ('', refused):
            case = 'with Home metadata refused' if refuse else 'in chapter 2'
            run(binary, world, turns + (POWER,), {**paced, 'store.refuse': refuse})
            if (world / 'exit.txt').read_text() != 'sleep':
                failures.append(f'a sleep {case} did not sleep')
                continue
            slept = world / 'slept-card'
            shutil.rmtree(slept, ignore_errors=True)
            shutil.copytree(world / 'card', slept)
            # On battery, sleep is a full power-off: the card's resume record
            # alone must reopen the place, with no press.
            shown = diag_of(run(cold_binary, world, (), QUIET, from_seed=False))
            if shown.get('reader_open') != '1':
                failures.append(f'a cold boot after a sleep {case} did not reopen the book')
            elif (reopen := (shown['current_book'], shown['actual_spine'], shown['actual_character'])) != place:
                failures.append(f'a cold boot after a sleep {case} reopened {reopen[1:]}, expected {place[1:]}')
            shutil.rmtree(world / 'card')
            shutil.copytree(slept, world / 'card')
            if cold_home(binary, world) != backed[refuse]:
                failures.append(f'Home after a sleep {case} differs from Home after Back there')
    return failures


def stalled_sleep(binary, world, keys, paced, settings):
    """Sleep with one metadata card call stalled past the exit's 20 s, and the
    (ms, operation, path) rows of each card call as it starts, or None when
    the device did not sleep."""
    (world / 'card-trace.txt').unlink(missing_ok=True)
    run(binary, world, keys, {
        **paced, 'card.trace': '/newt-sd/', 'card.trace.time': '1', 'card.trace.calls': '1',
        'card.slow': '/Cache/Meta', 'card.slow.operation': '', 'card.slow.every': '',
        'card.slow.skip': '', 'card.slow.press': str(len(keys)), 'card.slow.ms': '20001',
        'card.rename.fat': '', 'store.refuse': '', **settings})
    if (world / 'exit.txt').read_text() != 'sleep':
        return None
    return [(int(at), op, path) for at, op, path in (
        row.split(' ', 2) for row in (world / 'card-trace.txt').read_text().splitlines())]


META_BACKUP = {'.NCI': '.CBK', '.NPE': '.PBK', '.NSM': '.SBK'}
META_TEMP = {'.NCI': '.CTM', '.NPE': '.PTM', '.NSM': '.STM'}
META_TEMP_EXTS = tuple(META_TEMP.values())


def meta_backup_path(path: str) -> str:
    return path[:-4] + META_BACKUP[path[-4:]]


def meta_temp_path(path: str) -> str:
    return path[:-4] + META_TEMP[path[-4:]]


def late_metadata_calls(rows):
    """(deadline, the metadata card calls that started after the exit's budget
    as (operation, path), the record a replacement had just issued the move
    of to its backup or None), or (None, why the case is void, None)."""
    # Stalls happen only in the sleep step, after its budget starts, so the
    # budget has run out 20 s after the first one.
    stalls = [at for at, op, path in rows if op == 'stall' and '/Cache/Meta' in path]
    if not stalls:
        return None, 'stalled no metadata call', None
    if mounts := [at for at, op, _ in rows if op == 'card-mount' and at >= stalls[0]]:
        return None, f'mounted the card at {mounts} ms', None
    deadline = stalls[0] + 20000
    # On FAT a replacement renames the record to its backup, then its
    # provisional to the record; a rename row names what it moves.
    renames = [path for at, op, path in rows if at < deadline and op == 'card-rename' and '/Cache/Meta' in path]
    moved = renames[-1] if renames and renames[-1].endswith(('.NCI', '.NPE')) else None
    # A call starts with its "card-" row; a close has only its "close" row.
    # Every mkdir is the route making Meta/ and its parents.
    return deadline, [(op, path) for at, op, path in rows if at >= deadline
                      and (op.startswith('card-') or op == 'close')
                      and ('/Cache/Meta' in path or op == 'card-mkdir')], moved


def beyond_cleanup(started, moved):
    """The calls in `started` that a stopped port may not make (native-storage's
    CONTRACT.md): it may close its descriptor and unlink its provisional, and
    once a replacement has issued the move of the record (`moved`) to its
    backup, stat the record, then rename the backup back. Each at most once."""
    extra, seen = [], set()
    for op, path in started:
        name = path.rsplit('/', 1)[1]
        allowed = (op, path) not in seen and (
            op == 'close' or (op == 'card-unlink' and name.endswith(META_TEMP_EXTS))
            or (op == 'card-stat' and path == moved)
            or (op == 'card-rename' and moved is not None and path == meta_backup_path(moved)
                and ('card-stat', moved) in seen))
        seen.add((op, path))
        if not allowed:
            extra.append(f'{op} {name[-24:]}')
    return extra


def sleep_metadata_in_budget(binary):
    """Sleep's Home metadata stays inside the exit's 20 s. With each kind of
    native call the metadata route makes stalled past it in turn, the call in
    progress may finish, but after the budget the port makes only the calls
    a stopped port may (beyond_cleanup). The card is not mounted again, and
    the device still sleeps."""
    failures = []
    with tempfile.TemporaryDirectory(prefix='newt-reader-sleep-stall-') as tmp:
        world = Path(tmp)
        paced, turns = sleep_world(binary, world)
        keys = turns + (POWER,)
        for case, settings in STALLS:
            # A FAT card keeps each replaced record's backup, and the next
            # replacement unlinks it first. Idle saves leave Home's metadata
            # to later, so copies of the seed's records stand in for those.
            meta_seed = world / 'seed-card/Newt/Cache/Meta'
            backups = [(record, record.with_suffix(META_BACKUP[record.suffix]))
                       for record in meta_seed.iterdir()
                       if record.suffix in META_BACKUP] if case == 'unlink' else []
            for record, backup in backups:
                shutil.copy2(record, backup)
            rows = stalled_sleep(binary, world, keys, paced, settings)
            for _, backup in backups:
                backup.unlink()
            if rows is None:
                failures.append(f'a sleep with a stalled metadata {case} did not sleep')
                continue
            if case == 'unlink':
                stalled_paths = [path for _, op, path in rows if op == 'stall']
                if not stalled_paths or not any(Path(p).suffix in META_BACKUP.values() for p in stalled_paths):
                    failures.append(f'unlink stall did not hit a backup deletion: {stalled_paths}')
            if left := sorted(path.name for path in (world / 'card/Newt/Cache/Meta').iterdir()
                              if path.suffix in META_TEMP_EXTS):
                failures.append(f'a sleep with a stalled metadata {case} left {left}')
            deadline, started, moved = late_metadata_calls(rows)
            if deadline is None:
                failures.append(f'a sleep with a stalled metadata {case} {started}')
            elif late := beyond_cleanup(started, moved):
                failures.append(f'with a stalled metadata {case}, sleep started metadata card work '
                                f'after its budget ({deadline} ms): {", ".join(late)}')
    return failures


def cancelled_replacement_restored(binary):
    """On FAT a replacement moves the old record to its backup before it
    publishes the new one. With that move stalled past the exit's budget, the
    old record is back under its name, and after the budget the port makes
    exactly the restore and its cleanup: a stat of the name, a rename of the
    backup back and the unlink of its provisional. No later metadata work
    starts."""
    with tempfile.TemporaryDirectory(prefix='newt-reader-sleep-rollback-') as tmp:
        world = Path(tmp)
        paced, turns = sleep_world(binary, world)
        # The save's first rename, of its provisional, finds the name taken.
        rows = stalled_sleep(binary, world, turns + (POWER,), paced, {
            'card.rename.fat': '1', 'card.slow.operation': 'card-rename', 'card.slow.skip': '1'})
        if rows is None:
            return ['a sleep with a stalled backup move did not sleep']
        deadline, started, canonical = late_metadata_calls(rows)
        if deadline is None:
            return [f'a sleep with a stalled backup move {started}']
        expected_tmp = meta_temp_path(canonical) if canonical else None
        provisional = next((path for _, op, path in rows if op == 'card-rename'
                            and expected_tmp and path == expected_tmp), None)
        if provisional is None or [path for _, op, path in rows if op == 'stall'] != [canonical]:
            return ['the stall did not hold a backup move']
        record = Path(canonical).relative_to('/newt-sd')
        failures = []
        old, now = world / 'seed-card' / record, world / 'card' / record
        if not now.exists() or now.read_bytes() != old.read_bytes():
            failures.append('a cancelled replacement did not bring the old record back')
        if now.with_suffix(META_BACKUP[now.suffix]).exists():
            failures.append('a cancelled replacement left its backup')
        expected = [('card-stat', canonical), ('card-rename', meta_backup_path(canonical)), ('card-unlink', provisional)]
        if started != expected:
            failures.append(f'after a stalled backup move, sleep started '
                            f'{[f"{op} {path[-24:]}" for op, path in started]} after its budget '
                            f'({deadline} ms), not just the restore and the cleanup')
    return failures


def checkpoint_apply_controls(binary):
    # Read the notice given to the compositor at publication and on entry to
    # the sleep paint. The latter sees the idle result before the exit retries.
    def probe(file, anchor, phase):
        return (file, anchor, anchor + f'''
        {{
            unsafe extern "C" {{ fn nsc_write(bytes: *const u8, len: usize) -> usize; }}
            let notice = ui.info.storage().unwrap_or_default();
            for part in [b"{phase} notice: ".as_slice(), notice, b"\\n"] {{
                unsafe {{ nsc_write(part.as_ptr(), part.len()); }}
            }}
        }}''')

    probes = [
        probe('reader_image_exit.rs', '            notice.storage.map(|text| text.to_bytes()), notice.page_save_unconfirmed);',
              'Published'),
        probe('reader_image_paint.rs', '        let extras = self.sleep_extras_image(home, ui);', 'Sleep paint'),
    ]
    skip_exit = ('reader_image_exit.rs', '            self.apply_checkpoint(sleeping, self.checkpoint.result());', '')
    skip_operation = ('reader_image_operation.rs', '            self.apply_checkpoint(true, checkpoint);', '')
    observed = rust_preview.control(probes, optimize=False)
    no_exit = rust_preview.control([*probes, skip_exit], optimize=False)
    no_operation = rust_preview.control([*probes, skip_operation], optimize=False)

    def play(firmware, keys, after):
        with tempfile.TemporaryDirectory(prefix='newt-checkpoint-apply-') as tmp:
            world = Path(tmp)
            lantern_world(binary, world)
            run(binary, world, (CONFIRM, CONFIRM, BACK), from_seed=False)
            log = run(firmware, world, (BACK, RIGHT, *keys), {
                'store.refuse': 'card-write:/newt-sd/Newt/State/nb',
                'store.refuse.after': str(after),
            }, from_seed=False)
            recovery = 0
            if keys[-1] == POWER:
                assert (world / 'exit.txt').read_text() == 'sleep', 'the replay did not enter sleep'
                recovery = struct.unpack_from('<I', (world / 'retained.bin').read_bytes(), 60)[0]
            return log, recovery & 0xc

    home_notice = 'Published notice: Page save unconfirmed. Restart returns Home.'
    log, bits = play(observed, (BACK, POWER), 3)
    assert home_notice in log, 'Back did not publish the confirmed Home warning'
    assert bits == 4, f'sleep from Home retained the wrong save uncertainty ({bits})'
    log, bits = play(no_exit, (BACK, POWER), 3)
    assert home_notice not in log and bits == 0, 'skipping Back application did not lose the notice and RTC bits'

    reading_notice = 'Save unconfirmed. Restart may use old or new page.'
    def has_warning(log, display):
        prefix = f'{display} notice: '
        notices = [line.removeprefix(prefix) for line in log.splitlines() if line.startswith(prefix)]
        if display == 'Sleep paint':
            notices = notices[:1]
        return reading_notice in notices

    for keys, display in (((WAIT_MINUTE,), 'Published'), ((WAIT_MINUTE, POWER), 'Sleep paint')):
        log, _ = play(observed, keys, 2)
        assert has_warning(log, display), f'{display} did not show the unconfirmed idle checkpoint'
        log, _ = play(no_operation, keys, 2)
        assert not has_warning(log, display), f'{display} still showed the idle result without applying it'
    print('PASS checkpoint apply controls: Back warning and RTC bits, idle warning and first Sleep paint')


def main():
    binary = rust_preview.FIRMWARE if len(sys.argv) == 2 else rust_preview.build()
    failures = (turns_survive_power_loss(binary) + refused_saves_back_off(binary)
                + refused_during_page_building(binary) + press_during_first_save(binary)
                + press_during_exit_metadata(binary) + stale_metadata_home(binary)
                + sleep_writes_home_metadata(binary) + sleep_metadata_in_budget(binary)
                + cancelled_replacement_restored(binary))
    if failures:
        raise SystemExit('FAIL ' + '\n'.join(failures))
    if negative_controls(__file__):
        checkpoint_apply_controls(binary)
        control = rust_preview.control([THIRTY_SECOND_CHECKPOINT], optimize=False)
        failures = turns_survive_power_loss(control, cold_binary=binary)
        if len(failures) != 2 or any('at 3100 ms' not in failure for failure in failures):
            raise SystemExit(f'FAIL 30 s control must lose both settled turns ({failures})')
        for failure in failures:
            print(f'PASS 30 s control: {failure}')
        for name, mutation, check, symptom in [
            ('no back-off', NO_BACK_OFF, refused_saves_back_off, 'the last place was tried'),
            ('stuck back-off', STUCK_BACK_OFF, refused_saves_back_off, 'first tried'),
            ('no 5 s floor', NO_FLOOR, refused_saves_back_off, 'under 5 s apart'),
            ('producer forgets a refusal', PRODUCER_FORGETS_REFUSAL, refused_during_page_building,
             'during page building was retried'),
            ('first save writes metadata', FIRST_SAVE_WRITES_METADATA, press_during_first_save,
             'ms late'),
            ('Home metadata ignores input', HOME_METADATA_IGNORES_INPUT, press_during_exit_metadata,
             'ms after it arrived'),
            ('Home trusts a stale title', STALE_TITLE, stale_metadata_home, "older place's title"),
            ('sleep skips Home metadata', SLEEP_SKIPS_METADATA, sleep_writes_home_metadata,
             'Home after a sleep in chapter 2'),
            ('no durable restore', NO_DURABLE_RESTORE,
             lambda broken: sleep_writes_home_metadata(binary, cold_binary=broken),
             'after a sleep in chapter 2 did not reopen'),
        ]:
            failures = check(rust_preview.control([mutation], optimize=False))
            if not any(symptom in failure for failure in failures):
                raise SystemExit(f'FAIL {name} control must fail with "{symptom}" ({failures})')
            print(f'PASS {name} control: ' + '; '.join(failures))
        failures = sleep_metadata_in_budget(rust_preview.control(
            [], optimize=False, dependencies=[PORT_IGNORES_ROUTE]))
        if missed := [case for case in PER_CALL
                      if not any(f'stalled metadata {case}, sleep started' in failure for failure in failures)]:
            raise SystemExit(f'FAIL port-ignores-route control must fail for {missed} ({failures})')
        for failure in failures:
            print(f'PASS port-ignores-route control: {failure}')
        for name, mutations, symptom in [
            ('no rollback', [NO_ROLLBACK], 'did not bring the old record back'),
            ('no call limit', NO_CALL_LIMIT, 'after a stalled backup move, sleep started'),
        ]:
            failures = cancelled_replacement_restored(rust_preview.control(
                [], optimize=False, dependencies=mutations))
            if not any(symptom in failure for failure in failures):
                raise SystemExit(f'FAIL {name} control must fail with "{symptom}" ({failures})')
            print(f'PASS {name} control: ' + '; '.join(failures))
    print('PASS cold boot restores settled turns within and across chapters')
    print('PASS a refused save retries the same place every 30 s and a new turn within 5 s')
    print('PASS tries stay 5 s apart, and a refusal during page building waits 30 s')
    print('PASS a press during the first save after an open does not wait for Home metadata')
    print('PASS Home metadata gives way to a press after Back')
    print('PASS Home from the card never shows an older place, and sleep writes its metadata')
    print('PASS a cold boot after sleep reopens the place, and the metadata keeps the 20 s budget')
    print('PASS a replacement cancelled after its backup move brings the old record back')


if __name__ == '__main__':
    main()
