#!/usr/bin/env python3
"""Restore a settled page turn after abrupt power loss in the real host firmware,
and keep a refused save of the reading place from retrying faster than every 30 s
or trying a new place sooner than 5 s after the last attempt. Home drawn from the
card never shows an older place, and sleep writes Home's metadata after the place
within the exit's budget."""
from pathlib import Path
import shutil
import sys
import tempfile

from preview_reader_cancel_test import (
    BACK, CONFIRM, POWER, RIGHT, cold_boot, diag_of, preview_driver, reopened, run, rust_preview,
)
from preview_reader_exit_budget_test import NO_DURABLE_RESTORE
from gate_tier import negative_controls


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

# Home trusted a title record kept for another place in the same chapter.
STALE_TITLE = (
    'reader_metadata/identity.rs',
    ' || get32(record, 16) != at.character',
    '',
)
# Sleep left Home's metadata to the next idle pass, as before this change.
SLEEP_SKIPS_METADATA = (
    'reader_image_exit.rs',
    'self.finish_paused_exit_image(home, millis(), true, events.action, false, true)',
    'self.finish_paused_exit_image(home, millis(), true, events.action, false, false)',
)
# The metadata's route ignored the exit budget, so only the gaps between
# records checked it.
METADATA_NO_BUDGET = (
    'reader_image_checkpoint.rs',
    'let route = route_state.lend(cancel, millis);',
    'let route = route_state.lend(&boot::NoCancel, millis);',
)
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
    """Home drawn from the card's records: no resume record, picture or RTC words."""
    for record in ('State/newt-resume.nrs', 'Cache/resume.pic'):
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
                cold_boot(world, {'power-cut.after-paint-ms': str(delay)})
                frames, _ = rust_preview.run(binary, world, keys, 'power-on')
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
        for record in (world / 'card/Newt/Cache/Meta').glob('*.ntci'):
            record.unlink()
        homes['untitled'] = cold_home(binary, world)
        assert len(set(homes.values())) == 3, 'the reference Homes must differ'
        # The first save after the open writes Home's metadata at once; the
        # 30 s interval holds back the second turn's, and the cut keeps that.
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
    that turn's own save, so the exit saves the place. The first turn's save
    wrote Home's metadata, so the 30 s interval holds back the second's."""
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


def sleep_metadata_in_budget(binary):
    """Sleep's Home metadata stays inside the exit's 20 s. With each read of
    the progress estimate stalled past it, the read in progress may finish,
    but no card call starts after the budget, and the device still sleeps.
    One estimate save makes several reads, with no check between records."""
    with tempfile.TemporaryDirectory(prefix='newt-reader-sleep-stall-') as tmp:
        world = Path(tmp)
        paced, turns = sleep_world(binary, world)
        keys = turns + (POWER,)
        run(binary, world, keys, {**paced, 'card.trace': '/newt-sd/', 'card.trace.time': '1',
                                  'card.slow': '.ntpe', 'card.slow.every': '1',
                                  'card.slow.press': str(len(keys)), 'card.slow.ms': '20001'})
        if (world / 'exit.txt').read_text() != 'sleep':
            return ['a sleep with stalled metadata reads did not sleep']
        rows = [row.split() for row in (world / 'card-trace.txt').read_text().splitlines()]
    meta = [(int(row[0]), row[1]) for row in rows if len(row) > 2 and '/Cache/Meta/' in row[2]]
    stalls = [at for at, op in meta if op == 'stall']
    if not stalls:
        return ['no metadata read stalled during the sleep']
    # Stalls happen only in the sleep step, after its budget starts, so the
    # budget has run out 20 s after the first one. Only a close may follow.
    deadline = stalls[0] + 20000
    if late := [f'{op} at {at} ms' for at, op in meta if at >= deadline and op != 'close']:
        return [f'sleep started metadata card work after its budget ({deadline} ms): {", ".join(late)}']
    return []


def main():
    binary = rust_preview.FIRMWARE if len(sys.argv) == 2 else rust_preview.build()
    failures = (turns_survive_power_loss(binary) + refused_saves_back_off(binary)
                + refused_during_page_building(binary) + stale_metadata_home(binary)
                + sleep_writes_home_metadata(binary) + sleep_metadata_in_budget(binary))
    if failures:
        raise SystemExit('FAIL ' + '\n'.join(failures))
    if negative_controls(__file__):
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
            ('Home trusts a stale title', STALE_TITLE, stale_metadata_home, "older place's title"),
            ('sleep skips Home metadata', SLEEP_SKIPS_METADATA, sleep_writes_home_metadata,
             'Home after a sleep in chapter 2'),
            ('no durable restore', NO_DURABLE_RESTORE,
             lambda broken: sleep_writes_home_metadata(binary, cold_binary=broken),
             'after a sleep in chapter 2 did not reopen'),
            ('metadata ignores the exit budget', METADATA_NO_BUDGET, sleep_metadata_in_budget,
             'after its budget'),
        ]:
            failures = check(rust_preview.control([mutation], optimize=False))
            if not any(symptom in failure for failure in failures):
                raise SystemExit(f'FAIL {name} control must fail with "{symptom}" ({failures})')
            print(f'PASS {name} control: ' + '; '.join(failures))
    print('PASS cold boot restores settled turns within and across chapters')
    print('PASS a refused save retries the same place every 30 s and a new turn within 5 s')
    print('PASS tries stay 5 s apart, and a refusal during page building waits 30 s')
    print('PASS Home from the card never shows an older place, and sleep writes its metadata')
    print('PASS a cold boot after sleep reopens the place, and the metadata keeps the 20 s budget')


if __name__ == '__main__':
    main()
