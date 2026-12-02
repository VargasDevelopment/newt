#!/usr/bin/env python3
"""Real-firmware preview tests of presses around the Home a timed-out action
shows (#199), with negative controls. Presses made before Home is on the panel
do nothing, except Power, which sleeps; later presses act as after Back.

It uses the card, stall and Home helpers of preview_reader_cancel_test.py.
"""
import shutil
import sys
import tempfile
from pathlib import Path

from preview_reader_cancel_test import (
    ACTION_TOTAL, BACK, BUDGET_US, CONFIRM, DEVICE, HOME, POWER, QUEUED, REFRESHES, RIGHT,
    check, check_controls, diag_of, jump_setup, preview_driver, read_problem, reopened, run, rust_preview,
    screen_of, timeout_stall,
)
from gate_tier import negative_controls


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
                           # The stall advances the clock past the deadline before injecting.
                           ('as the jump ran out of time', {'card.slow': '/Cache/Index/', 'card.back': '/Cache/Index/'}),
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
                if when == 'as the jump ran out of time':
                    assert max(map(int, ACTION_TOTAL.findall(log))) >= BUDGET_US, 'the index read did not time out'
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


# #199: an expired deadline forces Home even with a waiting Back or Power.
WAITING_PRESS_IGNORED = (
    'reader_image_action.rs',
    'events.control.timed_out() && events.control.snapshot(millis()).reason & 1 == 0',
    'events.control.snapshot(millis()).reason & 2 != 0',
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


def main():
    binary = rust_preview.FIRMWARE if len(sys.argv) == 2 else rust_preview.build()
    check(presses_before_home_do_nothing, binary)
    check(presses_after_home_act, binary)
    check(stale_press_keeps_whats_new, binary)
    if not negative_controls(__file__):
        return
    check_controls(
        (presses_before_home_do_nothing, [WAITING_PRESS_IGNORED], 'waiting-press-ignored'),
        (presses_before_home_do_nothing, [STALE_PRESS_ACTS], 'stale-press-acts'),
        (presses_before_home_do_nothing, [STALE_POWER_IGNORED], 'stale-power-ignored'),
        (presses_before_home_do_nothing, [CLEARED_BEFORE_PAINT], 'cleared-before-paint'),
        (presses_after_home_act, [IDLE_BEFORE_DRAIN], 'idle-before-drain'),
        (presses_after_home_act, [STALE_PRESS_WORKS], 'stale-press-works'),
        (presses_after_home_act, [FIRST_HOME_READS], 'first-home-reads'),
        (stale_press_keeps_whats_new, [STALE_PRESS_BEGINS], 'stale-press-begins'),
    )


if __name__ == '__main__':
    main()
