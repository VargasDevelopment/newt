#!/usr/bin/env python3
"""Foreground index damage reopens the same book at its saved page."""
from pathlib import Path
import shutil
import struct
import sys
import tempfile

from preview_index_budget_test import (
    BACK, CONFIRM, INDEX_OUTCOME, INDEX_PATH, RIGHT, TO_CONTENTS, assert_open, control,
    diag_of, negative_controls, page_turn_fixtures, preview_driver, reopened, rust_preview, seed_styles, traced,
)
from preview_index_look_ahead_test import NEXT, PREPARED
from preview_reader_cancel_test import ACTION_TOTAL, BUDGET_US, DOWN, GENERATION, HOME, LEFT, NO_SESSION, POWER, screen_of, selected_book

OPEN = (BACK, 7)
# Let the open settle, then deliver Contents before the turned page can save.
BEFORE_IDLE_SAVE = {'script.next-press-ms': '1500', 'script.next-press-after': str(len(OPEN) + 1)}
CONTENTS = OPEN + (RIGHT,) + TO_CONTENTS
JUMP = CONTENTS + (RIGHT, CONFIRM)
NEXT_EDGE = (BACK,) + (RIGHT,) * 6
PREVIOUS_EDGE = NEXT_EDGE + (LEFT,)
NOT_REOPENED = 'foreground damage did not reopen the reader'
LOST_PLACE = 'failed reopen did not keep the durable reading position'
SELECTION_COMMIT = 'index recovery skipped committing the verified selection'
REOPENED_TWICE = 'second index damage reopened the reader again'
EXIT_SWALLOWED = 'index recovery swallowed Back or Power'
STRAY_REOPEN = 'a later press used a previous action’s removal'
COLD_CHECKPOINT = 'cold boot lost the acknowledged checkpoint'
SESSION_CREDIT = 'reopening lost credit from the same reading session'
WAKE_READING = 'Power during the reopen did not request reading on wake'
OPENING_FRAME = 'index recovery did not paint the Opening frame'
UNREAD_BLOCK = 'look-ahead read an index block it does not consume'

SLOW_TURN = '                    self.finish_slow_turn_image(home, ui, logical, events, action, before, cache_first, &mut exit);'
EXIT_GUARD = '                        && !matches!(exit.intent, Some(ReaderUiIntent::Home | ReaderUiIntent::Sleep))\n'
ACTION_FILE = 'reader_image_action.rs'
# Advance the preview clock after a real removal reaches the action. A
# second long action would prove that the next press saw the same removal.
TIME_AFTER_REMOVAL = (
    ACTION_FILE, SLOW_TURN,
    '                    if exit.index_removed {\n'
    '                        unsafe extern "C" { fn preview_advance(ms: u32); }\n'
    '                        unsafe { preview_advance(20_001); }\n'
    '                    }\n'
    + SLOW_TURN,
)
# Inject an already observed removal alongside each exit intent to exercise
# the dispatch guard independently of the storage transition.
REMOVAL_ON_EXIT = (
    ACTION_FILE, SLOW_TURN,
    '                    exit.index_removed |= matches!(exit.intent, Some(ReaderUiIntent::Home | ReaderUiIntent::Sleep));\n'
    + SLOW_TURN,
)


def position(log):
    diag = diag_of(log)
    return tuple(diag[key] for key in ('current_book', 'actual_spine', 'actual_character'))


def index_path(index, directory):
    return f'/newt-sd/{index.relative_to(directory / "card").as_posix()}'


def damage(index, directory, keys, block):
    return {'card.edit': index_path(index, directory), 'card.edit.on': index.name,
            'card.edit.after_press': str(len(keys)), 'card.edit.offset': str(block * 4096 + 64)}


def clear_faults(directory):
    preview_driver.write_conf(directory, dict.fromkeys((
        'card.edit', 'card.edit.again', 'card.truncate', 'card.index.error',
        'card.remove.write', 'card.remove.read', 'card.remove.after_press', 'card.full',
    ), ''))


def foreground_damage(binary, cases=None):
    if cases is None:
        cases = (
            ('Contents', CONTENTS, 0, TO_CONTENTS),
            ('chapter jump', JUMP, 2, TO_CONTENTS + (RIGHT, CONFIRM)),
            ('next chapter', NEXT_EDGE, 1, (RIGHT,)),
            ('previous chapter', PREVIOUS_EDGE, 0, (LEFT,)),
        )
    with tempfile.TemporaryDirectory(prefix='newt-index-foreground-') as tmp:
        directory = Path(tmp)
        index, expected = seed_styles(binary, directory, 12, extra_members=550)
        for label, keys, block, retry in cases:
            clear_faults(directory)
            clean, _ = traced(binary, directory, keys)
            panel = (directory / 'panel.bin').read_bytes()
            before, _ = traced(binary, directory, keys[:-1])
            fault = damage(index, directory, keys, block)
            log, trace = traced(binary, directory, keys, **fault)
            assert trace.count(f'edit {index_path(index, directory)}') == 1
            assert INDEX_OUTCOME.findall(log) == ['0', '1'], NOT_REOPENED
            assert_open(log)
            assert index.read_bytes() == expected and position(log) == position(before)
            clear_faults(directory)
            assert position(reopened(binary, directory)) == position(before), label
            log, _ = traced(binary, directory, keys + retry, **fault)
            assert_open(log)
            assert position(log) == position(clean) and (directory / 'panel.bin').read_bytes() == panel, label
            print(f'PASS {label}: reopen saves the shown page and the next attempt works')


def truncated_index(binary):
    with tempfile.TemporaryDirectory(prefix='newt-index-truncated-') as tmp:
        directory = Path(tmp)
        index, expected = seed_styles(binary, directory, 12, extra_members=550)
        before, _ = traced(binary, directory, CONTENTS[:-1])
        log, trace = traced(binary, directory, CONTENTS, **{
            'card.truncate': index.name, 'card.truncate.after_press': str(len(CONTENTS)),
        })
        assert f'truncate {index_path(index, directory)}' in trace
        assert_open(log)
        assert position(log) == position(before) and index.read_bytes() == expected
        assert INDEX_OUTCOME.findall(log) == ['0', '1']
        print('PASS a truncated index reopens at the saved page')


def prepared_next(log):
    """Statuses of the look-ahead runs from the first next=1 start on."""
    start = NEXT.search(log)
    return [status for status, _ in PREPARED.findall(log[start.end():])] if start else []


def read_error(binary):
    with tempfile.TemporaryDirectory(prefix='newt-index-eio-') as tmp:
        directory = Path(tmp)
        index, expected = seed_styles(binary, directory, 12, extra_members=550)
        eio = f'read-eio {index_path(index, directory)}'
        clean, _ = traced(binary, directory, JUMP, **{'card.index.error': ''})
        assert diag_of(clean)['actual_spine'] != '0'
        # Look-ahead's first index query reads block 0; producer=1 spares the
        # foreground, so the same boot's jump must still use the index.
        fault = {'card.index.error': index.name, 'card.index.error.offset': '0',
                 'card.index.error.kind': 'read-eio', 'card.index.error.producer': '1'}
        log, trace = traced(binary, directory, JUMP, **fault)
        statuses = prepared_next(log)
        assert statuses and statuses[0] != '0' and eio in trace
        assert INDEX_OUTCOME.findall(log) == ['0']
        assert_open(log)
        assert index.read_bytes() == expected and position(log) == position(clean)
        # Look-ahead reads only the blocks it consumes, so it prepares past an
        # unread bad block (#249), and the jump that needs that block fails.
        fault = {'card.index.error': index.name, 'card.index.error.offset': '8192',
                 'card.index.error.kind': 'read-eio', 'card.index.error.producer': ''}
        before, prefix = traced(binary, directory, JUMP[:-1], **fault)
        log, trace = traced(binary, directory, JUMP, **fault)
        statuses = prepared_next(log)
        assert statuses and all(status == '0' for status in statuses), UNREAD_BLOCK
        # Only the final Confirm's jump reads the bad block.
        assert eio not in prefix and eio in trace
        assert INDEX_OUTCOME.findall(log) == ['0']
        assert index.read_bytes() == expected and position(log) == position(before)
        print('PASS read errors during look-ahead and navigation preserve the index without a reopen')


def failed_reopen(binary, *, unplugged):
    with tempfile.TemporaryDirectory(prefix='newt-index-unavailable-') as tmp:
        directory = Path(tmp)
        index, expected = seed_styles(binary, directory, 12, extra_members=550)
        before, _ = traced(binary, directory, CONTENTS[:-1])
        fault = {**damage(index, directory, CONTENTS, 0), **BEFORE_IDLE_SAVE}
        fault['card.remove.write' if unplugged else 'card.full'] = INDEX_PATH
        log, trace = traced(binary, directory, CONTENTS, **fault)
        assert diag_of(log)['reader_open'] == '0'
        assert INDEX_OUTCOME.findall(log) == ['0', '3']
        assert any(line.startswith('removed ' if unplugged else 'full ') for line in trace)
        if unplugged:
            (directory / 'removed-card').rename(directory / 'card')
        clear_faults(directory)
        cold, _ = traced(binary, directory, (), from_seed=False)
        assert diag_of(cold).get('reader_open') == '1' and position(cold) == position(before), LOST_PLACE
        assert index.read_bytes() == expected
        print(f"PASS {'card removal' if unplugged else 'full card'} stops the attempted reopen and keeps the saved place")


def unplugged_before_proof(binary):
    with tempfile.TemporaryDirectory(prefix='newt-index-card-removed-') as tmp:
        directory = Path(tmp)
        index, expected = seed_styles(binary, directory, 12, extra_members=550)
        saved, _ = traced(binary, directory, OPEN)
        log, trace = traced(binary, directory, CONTENTS, **{
            # Pull the card before the turned page has quiet time to checkpoint.
            **BEFORE_IDLE_SAVE, 'card.remove.read': index.name, 'card.remove.after_press': str(len(CONTENTS)),
        })
        assert f'removed {index_path(index, directory)}' in trace
        assert INDEX_OUTCOME.findall(log) == ['0']
        (directory / 'removed-card').rename(directory / 'card')
        assert index.read_bytes() == expected
        clear_faults(directory)
        assert position(reopened(binary, directory)) == position(saved)
        print('PASS a card pulled before proof leaves the index and saved checkpoint intact')


def one_reopen(binary):
    with tempfile.TemporaryDirectory(prefix='newt-index-reopen-once-') as tmp:
        directory = Path(tmp)
        index, _ = seed_styles(binary, directory, 12, extra_members=550)
        again = CONTENTS + TO_CONTENTS
        fault = {**damage(index, directory, CONTENTS, 0), 'card.edit.again': str(len(again))}
        log, trace = traced(binary, directory, again, **fault)
        assert trace.count(f'edit {index_path(index, directory)}') == 2
        assert INDEX_OUTCOME.findall(log) == ['0', '1'], REOPENED_TWICE
        assert diag_of(log)['reader_open'] == '0'
        assert not index.exists()
        print('PASS a second discovery in the same reading session leaves the usual notice')


def pending_selection_seed(binary, directory):
    index, _ = seed_styles(binary, directory, 12, extra_members=550)
    traced(binary, directory, (BACK, 7, BACK), from_seed=False)
    # Start with another selected book, leaving the original Pages and receipt warm.
    (directory / 'card/Newt/Books/0.epub').write_bytes(page_turn_fixtures.build_book('s'))
    traced(binary, directory, (CONFIRM, CONFIRM, 7, BACK), from_seed=False)
    shutil.rmtree(directory / 'seed-card')
    shutil.copytree(directory / 'card', directory / 'seed-card')
    return index, (CONFIRM, DOWN, CONFIRM, RIGHT) + TO_CONTENTS


def pending_selection(binary):
    with tempfile.TemporaryDirectory(prefix='newt-index-pending-selection-') as tmp:
        directory = Path(tmp)
        index, keys = pending_selection_seed(binary, directory)
        # Observe the last menu frame before the idle checkpoint can publish
        # the pending selection. The damage run uses the same timing.
        pace = {'script.next-press-ms': '1500', 'script.final-settle-ms': '1500'}
        before, _ = traced(binary, directory, keys[:-1], **pace)
        assert_open(before)
        assert selected_book(directory) != position(before)[0], 'selection was already committed'
        log, _ = traced(binary, directory, keys, **damage(index, directory, keys, 0),
                        **pace, **{'card.full': INDEX_PATH})
        assert INDEX_OUTCOME.findall(log) == ['0', '3'], 'rebuild did not fail'
        assert selected_book(directory) == position(before)[0], SELECTION_COMMIT
        clear_faults(directory)
        cold, _ = traced(binary, directory, (), from_seed=False)
        assert diag_of(cold).get('reader_open') == '1' and position(cold) == position(before), LOST_PLACE
        print('PASS a failed rebuild keeps the verified selection and the page turned before commit')


def refused_selection_exits(binary, *, seed_binary=None):
    with tempfile.TemporaryDirectory(prefix='newt-index-selection-refused-') as tmp:
        directory = Path(tmp)
        index, keys = pending_selection_seed(seed_binary or binary, directory)
        fault = {**damage(index, directory, keys, 0), 'script.next-press-ms': '1500',
                 'store.refuse': 'card-write:/newt-sd/Newt/State/',
                 'store.refuse.after': str(len(keys))}
        failed, _ = traced(binary, directory, keys, **fault)
        assert diag_of(failed)['reader_open'] == '0' and not index.exists()
        assert selected_book(directory) != position(failed)[0], 'selection unexpectedly committed'
        later, _ = traced(binary, directory, keys + (CONFIRM,), **fault)
        # The ordinary response paints once. A retry paints Opening first.
        assert int(GENERATION.findall(later)[-1]) == int(GENERATION.findall(failed)[-1]) + 1, STRAY_REOPEN
        for following in ((BACK,), (BACK, BACK), (POWER,)):
            log, _ = traced(binary, directory, keys + following, **fault)
            if following == (POWER,):
                assert 'Newt sleep request:' in log, EXIT_SWALLOWED
            elif following == (BACK,):
                assert screen_of(log) == HOME, EXIT_SWALLOWED
            else:
                # From Home, Read can resume the pending page.
                assert diag_of(log)['reader_open'] == '1' and position(log) == position(failed), EXIT_SWALLOWED
        print('PASS Back, Back twice and Power work after the selection commit is refused')


def timed_out_action(binary, *, seed_binary):
    with tempfile.TemporaryDirectory(prefix='newt-index-timeout-removal-') as tmp:
        directory = Path(tmp)
        index, _ = seed_styles(seed_binary, directory, 12, extra_members=550)
        fault = damage(index, directory, NEXT_EDGE, 1)
        log, _ = traced(binary, directory, NEXT_EDGE, **fault)
        assert max(map(int, ACTION_TOTAL.findall(log))) >= BUDGET_US and not index.exists()
        assert INDEX_OUTCOME.findall(log) == ['0']
        log, _ = traced(binary, directory, NEXT_EDGE + (CONFIRM,), **fault)
        assert sum(int(total) >= BUDGET_US for total in ACTION_TOTAL.findall(log)) == 1, STRAY_REOPEN
        assert INDEX_OUTCOME.findall(log) == ['0'] and not index.exists(), STRAY_REOPEN
        print('PASS a timed-out removal is consumed before the next action')


def opening_frame(binary):
    with tempfile.TemporaryDirectory(prefix='newt-index-opening-frame-') as tmp:
        directory = Path(tmp)
        index, _ = seed_styles(binary, directory, 12, extra_members=550)
        # Capture a genuine slow open. A bound picture can answer first.
        (directory / 'seed-card/Newt/Cache/resume.pic').unlink(missing_ok=True)
        snapshot = {'card.freeze': '.epub', 'freeze': 'card.read'}
        traced(binary, directory, (BACK,), **snapshot, **{'card.after_press': '1'})
        opening = (directory / 'panel.bin').read_bytes()
        traced(binary, directory, CONTENTS, **damage(index, directory, CONTENTS, 0),
               **snapshot, **{'card.after_press': str(len(CONTENTS))})
        assert (directory / 'exit.txt').read_text() == 'freeze'
        assert (directory / 'panel.bin').read_bytes() == opening, OPENING_FRAME
        print('PASS damage recovery shows the normal Opening frame')


def failed_progress_save(binary):
    with tempfile.TemporaryDirectory(prefix='newt-index-progress-refused-') as tmp:
        directory = Path(tmp)
        index, _ = seed_styles(binary, directory, 12, extra_members=550)
        saved, _ = traced(binary, directory, OPEN)
        record, = (directory / 'card/Newt/State').glob('nb*.nrs')
        acknowledged = record.read_bytes()
        log, _ = traced(binary, directory, CONTENTS, **damage(index, directory, CONTENTS, 0),
                        **BEFORE_IDLE_SAVE, **{'store.refuse': 'card-write:/newt-sd/Newt/State/nb',
                           'store.refuse.after': str(len(CONTENTS))})
        assert_open(log)
        assert position(log) != position(saved)
        assert record.read_bytes() == acknowledged, 'refused save changed the acknowledged progress'
        clear_faults(directory)
        cold, _ = traced(binary, directory, (), from_seed=False)
        assert diag_of(cold).get('reader_open') == '1' and position(cold) == position(saved), COLD_CHECKPOINT
        print('PASS refused progress save retains the live page and cold reading destination')


def input_during_reopen(binary, button):
    with tempfile.TemporaryDirectory(prefix='newt-index-reopen-input-') as tmp:
        directory = Path(tmp)
        index, _ = seed_styles(binary, directory, 12, extra_members=550)
        before, _ = traced(binary, directory, CONTENTS[:-1])
        log, _ = traced(binary, directory, CONTENTS, **damage(index, directory, CONTENTS, 0),
                        **{'card.back': '.epub', 'card.button': str(button),
                           'card.after_press': str(len(CONTENTS))})
        if button == POWER:
            assert 'Newt sleep request: resume=4,' in log, WAKE_READING
            assert INDEX_OUTCOME.findall(log) == ['0', '3'], 'Power did not interrupt rebuilding'
            clear_faults(directory)
            preview_driver.write_conf(directory, {'card.back': ''})
            preview_driver.fresh(directory)
            _, log = rust_preview.run(binary, directory, (), 'deep-sleep')
        else:
            assert INDEX_OUTCOME.findall(log) == ['0', '1']
        assert_open(log)
        assert position(log) == position(before)
        print(f"PASS {'Power wakes to the saved page' if button == POWER else 'queued Right keeps the saved page'}")


def one_sitting(binary):
    with tempfile.TemporaryDirectory(prefix='newt-index-sitting-') as tmp:
        directory = Path(tmp)
        index, _ = seed_styles(binary, directory, 12, extra_members=550)
        traced(binary, directory, CONTENTS + (7, BACK), **damage(index, directory, CONTENTS, 0))
        record, = (directory / 'card/Newt/State').glob('nb*.nrs')
        data = record.read_bytes()
        slots = [at for at in range(512, len(data), 512) if data[at + 20:at + 24] == b'NWTR']
        latest = max(slots, key=lambda at: struct.unpack_from('<I', data, at + 28)[0])
        milliseconds, _, sessions = struct.unpack_from('<QII', data, latest + 48)
        assert milliseconds >= 120_000 and sessions == 1, SESSION_CREDIT
        print('PASS reopening preserves one qualified reading session')


def main():
    binary = rust_preview.FIRMWARE if len(sys.argv) == 2 else rust_preview.build()
    foreground_damage(binary)
    truncated_index(binary)
    read_error(binary)
    failed_reopen(binary, unplugged=False)
    failed_reopen(binary, unplugged=True)
    unplugged_before_proof(binary)
    one_reopen(binary)
    pending_selection(binary)
    failed_progress_save(binary)
    input_during_reopen(binary, POWER)
    input_during_reopen(binary, RIGHT)
    one_sitting(binary)
    refused_selection_exits(binary)
    opening_frame(binary)
    strict = rust_preview.control([NO_SESSION])
    foreground_damage(strict, (('Contents', CONTENTS, 0, TO_CONTENTS),))
    timed_out_action(rust_preview.control([TIME_AFTER_REMOVAL], optimize=False), seed_binary=binary)
    if negative_controls(__file__):
        control([], lambda b: refused_selection_exits(b, seed_binary=binary), STRAY_REOPEN,
                dependencies=[('native-storage/src/chapter_cache.rs',
                               '        self.file.state.index_read = IndexRead::Unavailable;\n        true',
                               '        true')])
        control([REMOVAL_ON_EXIT, (ACTION_FILE, EXIT_GUARD, '')],
                lambda b: refused_selection_exits(b, seed_binary=binary), EXIT_SWALLOWED)
        control([(ACTION_FILE, 'if !self.finish_verification_image(home, ui, logical, events, false)',
                  'if false && !self.finish_verification_image(home, ui, logical, events, false)')],
                pending_selection, SELECTION_COMMIT)
        control([(ACTION_FILE, 'self.finish_paused_exit_image(home, at, true,',
                  'self.finish_paused_exit_image(home, at, false,')],
                failed_progress_save, COLD_CHECKPOINT)
        control([(ACTION_FILE,
                  '&& result.progress == Outcome::Unconfirmed && result.destination == Outcome::Unchanged',
                  '&& false && result.progress == Outcome::Unconfirmed && result.destination == Outcome::Unchanged')],
                failed_progress_save, COLD_CHECKPOINT)
        control([('reader_book_run.rs',
                  'else if !request.session_checkpoint && owner.saved_place_fallback.is_none()',
                  'else if owner.saved_place_fallback.is_none()')],
                one_sitting, SESSION_CREDIT)
        control([(ACTION_FILE, 'self.arm_reader_reopen(self.settings, at, saved, false);',
                  'let _ = saved;')], lambda b: input_during_reopen(b, POWER), WAKE_READING)
        control([(ACTION_FILE,
                  '        self.acknowledge_and_restart_image(home, ui, logical, newt_reader_ui::SlowWork::Opening,\n'
                  '            events.control, events.action);\n', '')], opening_frame, OPENING_FRAME)
        control([('reader_image_action.rs', 'if (index_removed || exit.index_removed) && had_progress',
                  'if false && (index_removed || exit.index_removed) && had_progress')],
                lambda broken: foreground_damage(broken, (('Contents', CONTENTS, 0, TO_CONTENTS),)),
                NOT_REOPENED)
        control([('reader_image_action.rs',
                  'self.finish_paused_exit_image(home, at, true, events.action, false,'
                  ' super::exit::Keep::Nothing);',
                  '{ self.checkpoint.begin_operation(); super::exit::ExitOutcome::Complete { picture: false } };')],
                lambda broken: failed_reopen(broken, unplugged=False), LOST_PLACE)
        control([('reader_image_action.rs',
                  'memory.owner_mut().state.note_index_reopen();',
                  'let _ = memory;')], one_reopen, REOPENED_TWICE)
        control([], read_error, UNREAD_BLOCK,
                dependencies=[('native-storage/src/chapter_cache.rs',
                               'if complete || (page && self.file.producing()) {',
                               'if complete || self.file.producing() {')])


if __name__ == '__main__':
    main()
