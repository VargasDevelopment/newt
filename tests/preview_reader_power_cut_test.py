#!/usr/bin/env python3
"""Restore a settled page turn after abrupt power loss in the real host firmware."""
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


def main():
    binary = rust_preview.FIRMWARE if len(sys.argv) == 2 else rust_preview.build()
    if failures := turns_survive_power_loss(binary):
        raise SystemExit('FAIL ' + '\n'.join(failures))
    if negative_controls(__file__):
        control = rust_preview.control([THIRTY_SECOND_CHECKPOINT], optimize=False)
        failures = turns_survive_power_loss(control, cold_binary=binary)
        if len(failures) != 2 or any('at 3100 ms' not in failure for failure in failures):
            raise SystemExit(f'FAIL 30 s control must lose both settled turns ({failures})')
        for failure in failures:
            print(f'PASS 30 s control: {failure}')
    print('PASS cold boot restores settled turns within and across chapters')


if __name__ == '__main__':
    main()
