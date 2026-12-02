#!/usr/bin/env python3
"""Restore a settled page turn after abrupt power loss in the real host firmware,
and keep a refused save of the reading place from retrying faster than every 30 s."""
from pathlib import Path
import shutil
import sys
import tempfile

from preview_reader_cancel_test import (
    BACK, CONFIRM, RIGHT, cold_boot, diag_of, preview_driver, reopened, run, rust_preview,
)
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


def turns_survive_power_loss(binary, *, cold_binary=None):
    cold_binary = cold_binary or binary
    failures = []
    for case, turns in [('within a chapter', 1), ('across chapters', 3)]:
        with tempfile.TemporaryDirectory(prefix='newt-reader-power-cut-') as tmp:
            world = Path(tmp)
            preview_driver.world(binary, world, preview_driver.parse(['--library-fixture', 'empty']))
            books = world / 'card/Newt/Books'
            books.mkdir(parents=True, exist_ok=True)
            shutil.copy2(rust_preview.ROOT / 'tests/fixtures/the-small-lantern.epub',
                         books / 'The Small Lantern.epub')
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
    5 s and the same place is retried no faster than every 30 s."""
    with tempfile.TemporaryDirectory(prefix='newt-reader-refused-place-') as tmp:
        world = Path(tmp)
        preview_driver.world(binary, world, preview_driver.parse(['--library-fixture', 'empty']))
        books = world / 'card/Newt/Books'
        books.mkdir(parents=True, exist_ok=True)
        shutil.copy2(rust_preview.ROOT / 'tests/fixtures/the-small-lantern.epub',
                     books / 'The Small Lantern.epub')
        run(binary, world, (CONFIRM, CONFIRM, BACK), from_seed=False)
        cold_boot(world, {
            'store.refuse': 'card-write:/newt-sd/Newt/State/nb', 'store.refuse.after': '1',
            'card.trace': '/newt-sd/', 'card.trace.time': '1', 'card.trace.panel': '1',
            # The fake presses after this much quiet, so the second turn comes
            # 4 s after the first turn's refused save, before any 5 s retry.
            'script.next-press-ms': '4000', 'script.next-press-after': '2',
            'power-cut.after-paint-ms': '40000',
        })
        rust_preview.run(binary, world, (BACK, RIGHT, RIGHT), 'power-on')
        rows = [row.split() for row in (world / 'card-trace.txt').read_text().splitlines()]
    # Each try at the place opens its nb record; the fake clock stands still
    # through a try and its notice paint, so a paint without one is a turn.
    tries = sorted({int(row[0]) for row in rows if row[1] == 'open' and '/State/nb' in row[2]})
    turns = [int(row[0]) for row in rows if row[1] == 'refresh' and int(row[0]) not in tries][-2:]
    if len(turns) != 2:
        return [f'expected two turns, painted {turns}']
    failures = []
    for turn in turns:
        first = next((at for at in tries if at > turn), None)
        if first is None or first - turn > 5000:
            failures.append(f'the turn painted at {turn} ms was first tried at {first} ms')
    retries = [at for at in tries if at > turns[-1]]
    if len(retries) < 2 or any(later - at < 30000 for at, later in zip(retries, retries[1:])):
        failures.append(f'the last place was tried at {retries} ms, painted at {turns[-1]} ms')
    return failures


def main():
    binary = rust_preview.FIRMWARE if len(sys.argv) == 2 else rust_preview.build()
    if failures := turns_survive_power_loss(binary) + refused_saves_back_off(binary):
        raise SystemExit('FAIL ' + '\n'.join(failures))
    if negative_controls(__file__):
        control = rust_preview.control([THIRTY_SECOND_CHECKPOINT], optimize=False)
        failures = turns_survive_power_loss(control, cold_binary=binary)
        if len(failures) != 2 or any('at 3100 ms' not in failure for failure in failures):
            raise SystemExit(f'FAIL 30 s control must lose both settled turns ({failures})')
        for failure in failures:
            print(f'PASS 30 s control: {failure}')
        for name, mutation, symptom in [('no back-off', NO_BACK_OFF, 'the last place was tried'),
                                        ('stuck back-off', STUCK_BACK_OFF, 'first tried')]:
            failures = refused_saves_back_off(rust_preview.control([mutation], optimize=False))
            if not any(symptom in failure for failure in failures):
                raise SystemExit(f'FAIL {name} control must fail with "{symptom}" ({failures})')
            print(f'PASS {name} control: ' + '; '.join(failures))
    print('PASS cold boot restores settled turns within and across chapters')
    print('PASS a refused save retries the same place every 30 s and a new turn within 5 s')


if __name__ == '__main__':
    main()
