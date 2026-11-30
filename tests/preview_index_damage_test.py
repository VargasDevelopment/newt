#!/usr/bin/env python3
"""Foreground index damage reopens the same book at its saved page."""
from pathlib import Path
import sys
import tempfile

from preview_index_budget_test import (
    BACK, CONFIRM, INDEX_OUTCOME, INDEX_PATH, RIGHT, TO_CONTENTS, assert_open, control,
    diag_of, negative_controls, preview_driver, reopened, rust_preview, seed_styles, traced,
)
from preview_reader_cancel_test import LEFT, NO_SESSION

OPEN = (BACK, 7)
CONTENTS = OPEN + (RIGHT,) + TO_CONTENTS
JUMP = CONTENTS + (RIGHT, CONFIRM)
NEXT_EDGE = (BACK,) + (RIGHT,) * 6
PREVIOUS_EDGE = NEXT_EDGE + (LEFT,)
NOT_REOPENED = 'foreground damage did not reopen the reader'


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


def read_error(binary):
    with tempfile.TemporaryDirectory(prefix='newt-index-eio-') as tmp:
        directory = Path(tmp)
        index, expected = seed_styles(binary, directory, 12, extra_members=550)
        fault = {'card.index.error': index.name, 'card.index.error.offset': '8192',
                 'card.index.error.kind': 'read-eio'}
        before, _ = traced(binary, directory, JUMP[:-1], **fault)
        log, trace = traced(binary, directory, JUMP, **fault)
        assert trace.count(f'read-eio {index_path(index, directory)}') >= 2
        assert INDEX_OUTCOME.findall(log) == ['0']
        assert index.read_bytes() == expected and position(log) == position(before)
        print('PASS read errors during look-ahead and navigation preserve the index without a reopen')


def failed_reopen(binary, *, unplugged):
    with tempfile.TemporaryDirectory(prefix='newt-index-unavailable-') as tmp:
        directory = Path(tmp)
        index, expected = seed_styles(binary, directory, 12, extra_members=550)
        before, _ = traced(binary, directory, CONTENTS[:-1])
        fault = damage(index, directory, CONTENTS, 0)
        fault['card.remove.write' if unplugged else 'card.full'] = INDEX_PATH
        log, trace = traced(binary, directory, CONTENTS, **fault)
        assert diag_of(log)['reader_open'] == '0'
        assert INDEX_OUTCOME.findall(log) == ['0', '3']
        assert any(line.startswith('removed ' if unplugged else 'full ') for line in trace)
        if unplugged:
            (directory / 'removed-card').rename(directory / 'card')
        clear_faults(directory)
        assert position(reopened(binary, directory)) == position(before)
        assert index.read_bytes() == expected
        print(f"PASS {'card removal' if unplugged else 'full card'} stops the attempted reopen and keeps the saved place")


def unplugged_before_proof(binary):
    with tempfile.TemporaryDirectory(prefix='newt-index-card-removed-') as tmp:
        directory = Path(tmp)
        index, expected = seed_styles(binary, directory, 12, extra_members=550)
        saved, _ = traced(binary, directory, OPEN)
        log, trace = traced(binary, directory, CONTENTS, **{
            'card.remove.read': index.name, 'card.remove.after_press': str(len(CONTENTS)),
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
        assert INDEX_OUTCOME.findall(log) == ['0', '1']
        assert diag_of(log)['reader_open'] == '0'
        assert not index.exists()
        print('PASS a second discovery in the same reading session leaves the usual notice')


def main():
    binary = rust_preview.FIRMWARE if len(sys.argv) == 2 else rust_preview.build()
    foreground_damage(binary)
    truncated_index(binary)
    read_error(binary)
    failed_reopen(binary, unplugged=False)
    failed_reopen(binary, unplugged=True)
    unplugged_before_proof(binary)
    one_reopen(binary)
    if negative_controls(__file__):
        strict = rust_preview.control([NO_SESSION])
        foreground_damage(strict, (('Contents', CONTENTS, 0, TO_CONTENTS),))
        control([('reader_image_action.rs', 'if exit.index_removed && had_progress',
                  'if !exit.index_removed && had_progress')],
                lambda broken: foreground_damage(broken, (('Contents', CONTENTS, 0, TO_CONTENTS),)),
                NOT_REOPENED)


if __name__ == '__main__':
    main()
