#!/usr/bin/env python3
"""Count reader work in the real host firmware across S and L, in four settings.

Use --write with a new scratch path to sample counters. A baseline change
copies reviewed values from that sample and updates the adoption record.
"""
import argparse
from collections import defaultdict
from copy import deepcopy
from dataclasses import dataclass
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / 'tools'), str(ROOT / 'rust/host/preview')]
from code_health import exact_keys, unique_keys  # noqa: E402
from gate_tier import negative_controls  # noqa: E402
import page_turn_fixtures  # noqa: E402
import preview_driver  # noqa: E402
import rust_preview  # noqa: E402
from preview_driver import BACK, CONFIRM, LEFT, POWER, RIGHT, WAIT_MINUTE  # noqa: E402
from preview_reader_cache_identity_test import SLOTS, loaded  # noqa: E402
from preview_reader_reflow_test import settings_keys  # noqa: E402
from preview_reader_wake_support import durable_slot, u32  # noqa: E402
from preview_reader_work_test import ACTION, FINISH, START  # noqa: E402
from release_tools import destination_bases  # noqa: E402

BASELINE = 'reader-work-baseline.json'
DURING_PRODUCER = 9
SEGMENT_PAGES = 128
# Card work after an early turn's paint, the most measured across the four
# early-turn samples: one save of the turned page. Home's metadata waits for
# its 30 s interval, so rewriting it here, a second save or a retry loop
# overruns it.
EARLY_TURN_AFTER_PAINT = {'opens': 5, 'reads': 42, 'writes': 2, 'syncs': 2}
# ViewSettings::default, then slim bar off, then portrait at Px34 with and without the bar.
SETTINGS = {'A': (1, 1, 5, 0), 'B': (1, 0, 5, 0), 'C': (0, 1, 5, 34), 'D': (0, 0, 5, 34)}

# ReaderActionProfile::route and ReaderOpenRoute, respectively.
ACTION_HIT, ACTION_LAYOUT = 2, 4
WARM_HIT, CACHE_HIT, CACHE_MISS, CACHE_BUILD, ORDINARY_PAGE, PAGE_READY = (
    1 << b for b in (1, 15, 16, 17, 18, 19)
)
ABSENT_ENTRY = 2
WORK = re.compile(r'^Preview (?:work|first paint): step=(\d+) opens=(\d+) reads=(\d+) writes=(\d+) syncs=(\d+) refreshes=(\d+)$')
LAYOUT = re.compile(r'^Reader layout: pages=(\d+)$')
PAGE = re.compile(r'^Reader page: spine=(\d+) page=(\d+) count=(\d+) character=(\d+)$')
ROUTE = re.compile(r'^Reader route: flags=(\d+) terminal=(\d+) status=(\d+) cause=\d+ '
                   r'ready=(\d+) elapsed=\d+ cancel=\d+ active=\d+$')
ROWS = {'actions': ACTION, 'layouts': LAYOUT, 'pages': PAGE, 'routes': ROUTE, 'starts': START, 'finishes': FINISH}
METRICS = ('opens', 'reads', 'writes', 'syncs', 'refreshes', 'layout_pages', 'producer_starts')
PREFIXES = dict(zip(ROWS, ('Reader action:', 'Reader layout:', 'Reader page:', 'Reader route:', 'PC start:', 'PC finish:')))


@dataclass
class Step:
    work: dict
    rows: dict
    first_paint: dict | None = None

    def one(self, key):
        matches = self.rows[key]
        assert len(matches) == 1, f'expected one {key} row, got {matches}'
        return matches[0]

    def card_read(self, *, require_open):
        assert self.work['reads'] > 0, 'card read counter was zero'
        if require_open:
            assert self.work['opens'] > 0, 'card open counter was zero'

    def missed_page(self):
        actions, route, miss = self.one('actions')
        assert actions == 1 and route & ACTION_LAYOUT and not route & ACTION_HIT and miss != 0, (
            f'expected an uncached page, got actions={actions} route={route} miss={miss}')
        assert self.one('layouts')[0] > 0, 'cache miss did not lay out pages'
        self.card_read(require_open=True)

    def cached_turn(self, *, allowed_miss=(0,), require_open=False):
        actions, route, miss = self.one('actions')
        assert actions == 1 and route & ACTION_HIT and not route & ACTION_LAYOUT and miss in allowed_miss, (
            f'expected a cache hit, got actions={actions} route={route} miss={miss}')
        assert self.one('layouts') == (0,), 'cached turn laid out pages'
        self.card_read(require_open=require_open)
        assert self.work['refreshes'] > 0, 'cached turn did not refresh'
        return self.one('pages')

    def warm_open(self, *, segmented=False):
        flags, terminal, status, ready = self.one('routes')
        assert (terminal, status, ready) == (4, 0, 1), 'warm open did not reach the reader'
        assert flags & (WARM_HIT | CACHE_HIT | PAGE_READY) == WARM_HIT | CACHE_HIT | PAGE_READY, (
            f'warm open lacked a cache hit (flags={flags})')
        assert not flags & (CACHE_BUILD | ORDINARY_PAGE), f'warm open rebuilt or laid out (flags={flags})'
        actions, route, miss = self.one('actions')
        assert actions == 1 and route & ACTION_HIT and not route & ACTION_LAYOUT, f'warm action route={route}'
        self.card_read(require_open=True)
        # A segmented resume tries the absent base entry before finding its
        # sealed segment through the map (issue #235).
        probe = (bool(flags & CACHE_MISS), miss)
        allowed = ((False, 0), (True, ABSENT_ENTRY)) if segmented else ((False, 0),)
        assert probe in allowed, f'unexpected warm cache miss: flags={flags} miss={miss}'
        assert self.one('layouts') == (0,), 'warm open laid out pages'
        assert not self.rows['starts'], 'warm open restarted the producer'
        return self.one('pages')

    def after_paint(self):
        assert self.first_paint is not None, 'the preview did not record first-paint work'
        return {metric: self.work[metric] - self.first_paint[metric] for metric in EARLY_TURN_AFTER_PAINT}

    def measures(self, *, through_first_paint=False):
        """With through_first_paint, card work counts up to the first paint,
        since after_paint bounds the rest. Refreshes count the whole step."""
        assert len(self.rows['layouts']) == len(self.rows['actions']), 'missing layout or action row'
        work = dict(self.work)
        if through_first_paint:
            assert self.first_paint is not None, 'the preview did not record first-paint work'
            work.update({metric: self.first_paint[metric] for metric in EARLY_TURN_AFTER_PAINT})
        return dict(work, layout_pages=sum(pages for pages, in self.rows['layouts']),
                    producer_starts=len(self.rows['starts']))


def parse_log(log, indices):
    steps = {}
    first_paints = {}
    rows = defaultdict(list)
    for line in log.splitlines():
        if line.startswith(('Preview work:', 'Preview first paint:')):
            work = WORK.fullmatch(line)
            assert work, f'malformed work row: {line}'
            index, *values = map(int, work.groups())
            counters = dict(zip(METRICS, values))
            if line.startswith('Preview first paint:'):
                assert index not in first_paints, f'duplicate first-paint row for step {index}'
                first_paints[index] = counters
                continue
            assert index not in steps, f'duplicate work row for step {index}'
            steps[index] = Step(counters, rows, first_paints.pop(index, None))
            rows = defaultdict(list)
        else:
            for kind, prefix in PREFIXES.items():
                if line.startswith(prefix):
                    match = ROWS[kind].fullmatch(line)
                    assert match, f'malformed {kind} row: {line}'
                    rows[kind].append(tuple(map(int, match.groups())))
                    break
    assert list(steps) == indices and not rows and not first_paints, f'missing or misplaced work rows: expected {indices}, got {list(steps)}'
    return steps


def boot(binary, directory, script, *, kind='power-on', reason='idle'):
    log = directory / 'serial.log'
    log.unlink(missing_ok=True)
    ended, remaining = rust_preview.boot(binary, directory, script, kind)
    assert ended == reason and not remaining, f'preview ended {ended}, unplayed keys {remaining}'
    return log.read_text()


def world(binary, directory, name, setting):
    orientation, bar, _, size = SETTINGS[setting]
    options = ['--telemetry', 'sample', '--library-fixture', 'empty', '--reader-orientation',
               'landscape-ccw' if orientation else 'portrait']
    if not bar:
        options += ['--reader-progress-bar', 'off']
    preview_driver.world(binary, directory, preview_driver.parse(options))
    if size:
        # Use the real Save path on the embedded sample before adding the test book.
        rust_preview.run(binary, directory, (BACK, *settings_keys(size_presses=1), BACK))
        preview_driver.fresh(directory)
    slots = [directory / 'nvs/newt_prefs' / key for key in SLOTS]
    saved = loaded([slot.read_bytes() if slot.exists() else None for slot in slots])
    assert saved == SETTINGS[setting], f'{name}/{setting}: loaded {saved}, expected {SETTINGS[setting]}'
    books = directory / 'card/Newt/Books'
    books.mkdir(parents=True, exist_ok=True)
    (books / f'book-{name.lower()}.epub').write_bytes(page_turn_fixtures.build_book(name.lower()))
    # Keep turn counters scoped to the press. WAIT_MINUTE steps give idle
    # checkpoints and page production their own measurement windows.
    preview_driver.write_conf(directory, {'work.trace': '1', 'script.next-press-ms': '1500',
                                          'script.next-press-after': '3'})


def contents(row, label):
    # Contents starts near the current position. Move to the first row before choosing.
    return [('', key) for key in (CONFIRM, RIGHT, CONFIRM, *[LEFT] * 5, *[RIGHT] * row)] + [(label, CONFIRM)]


def script(book, setting):
    opening = [('books', CONFIRM), ('open', CONFIRM), ('idle', WAIT_MINUTE)]
    keys = [('turn', RIGHT)] * 6
    if book == 'S':
        last = 13 if setting in 'AB' else 14
        keys += [('advance', RIGHT)] * (last - 6)
        keys += [('boundary-next', RIGHT), ('boundary-back', LEFT)]
        keys += contents(1, 'contents-first') + contents(0, 'contents-second')
        keys += [('advance', RIGHT)] * 6
    else:
        for page in range(7, SEGMENT_PAGES * 2 + 1):
            if page % SEGMENT_PAGES == 0:
                keys += [('segment-next', RIGHT), ('segment-back', LEFT), ('segment-next', RIGHT)]
            else:
                keys.append(('advance', RIGHT))
        keys += contents(3, 'boundary-setup')
        keys += [('boundary-back', LEFT), ('boundary-next', RIGHT)]
        keys += contents(1, 'contents-first') + contents(2, 'contents-second')
    # Measure idle checkpoints between groups. A deep Contents move can
    # also read the next segment, so leave its follow-up outside that sample.
    reading = [step for index, key in enumerate(keys)
               for step in ([('checkpoint', WAIT_MINUTE), key]
                            if index and index % 4 == 0 and keys[index - 1][0] != 'contents-first'
                            else [key])]
    # Leave a new page for each exit to save, after the last periodic checkpoint.
    return opening + reading + [('exit-turn', RIGHT), ('exit', BACK), ('reopen', BACK),
                                ('sleep-turn', RIGHT), ('sleep', POWER)]


def check_seals(step, sealed):
    starts, ends = step.rows['starts'], step.rows['finishes']
    assert len(starts) == len(ends) and all(end == (0, 0) for end in ends), (
        f'producer did not seal every attempt: {starts}, {ends}')
    for spine, ahead in starts:
        target = spine + ahead
        assert target not in sealed, f'producer restarted sealed spine {target}'
        sealed.add(target)


def same_chapter(before, after, delta):
    assert after[:2] == (before[0], before[1] + delta), f'turn {before} -> {after} moved by the wrong amount'


def sealed_journey(binary, directory, book, setting):
    plan = script(book, setting)
    reopen = next(i for i, (label, _) in enumerate(plan, 1) if label == 'reopen')
    # Give the reopened page time to verify and settle before the next turn.
    preview_driver.write_conf(directory, {'script.next-press-default-at': str(reopen)})
    log = boot(binary, directory, [key for _, key in plan], reason='sleep')
    steps = parse_log(log, list(range(len(plan) + 1)))
    stored = saved_position(directory)
    # Let wake settle at its usual pace but stop counting after the turn,
    # before an idle checkpoint can enter its work counters.
    preview_driver.write_conf(directory, {'script.final-settle-ms': '1500'})
    wake = parse_log(boot(binary, directory, [RIGHT], kind='deep-sleep'), [0, 1])
    preview_driver.write_conf(directory, {'script.final-settle-ms': ''})
    measured = check_sealed(book, plan, steps, wake, stored)
    if setting == 'A':
        journey_controls(book, plan, log, steps, wake, stored)
    return measured


def saved_position(directory):
    progress, = (directory / 'card/Newt/State').glob('nb*.nrs')
    data, at = durable_slot(progress, b'NWTR')
    return u32(data, at + 40), u32(data, at + 44)


def check_saved_position(stored, page, label):
    expected = (page[0], page[3])
    assert stored == expected, f'{label} did not save the new position: {stored}, expected {expected}'


def check_sealed(book, plan, steps, wake, stored):
    measured = defaultdict(list)
    sealed = set()
    previous = None
    for index, (label, _) in enumerate(plan, 1):
        step = steps[index]
        prior_seals = set(sealed)
        check_seals(step, sealed)
        if label:
            measured[label].append(step.measures())
        if label == 'open':
            previous = step.one('pages')
            assert previous[:2] == (0, 0), 'fresh open did not show page 0'
            step.missed_page()
            assert step.one('routes')[0] & ORDINARY_PAGE, 'fresh open did not report ordinary layout'
            assert {0, 1} <= sealed, 'the first two chapters did not seal'
        elif label in ('turn', 'advance', 'segment-next', 'segment-back', 'exit-turn', 'sleep-turn'):
            # The first turn opens the cache. Later turns can reuse its file handle.
            requires_open = label.startswith('segment') or label == 'sleep-turn' or (
                label == 'turn' and len(measured['turn']) == 1)
            page = step.cached_turn(require_open=requires_open)
            assert page[0] in prior_seals and page[0] == 0, 'turn left the sealed first chapter'
            if label.startswith('segment'):
                assert page[1] % SEGMENT_PAGES == (SEGMENT_PAGES - 1 if label == 'segment-back' else 0), (
                    f'{label} stayed inside one segment: {page}')
            same_chapter(previous, page, -1 if label == 'segment-back' else 1)
            previous = page
        elif label in ('boundary-next', 'boundary-back'):
            # Opening the long chapter at its tail can first probe an absent
            # entry, then find the sealed segment. Accept a hit with no layout.
            misses = (0, ABSENT_ENTRY) if book == 'L' and label == 'boundary-back' else (0,)
            page = step.cached_turn(allowed_miss=misses)
            assert page[0] in prior_seals, 'cross-chapter turn entered an unsealed chapter'
            assert (previous[0], previous[1], page[0], page[1]) == (
                (0, previous[2] - 1, 1, 0) if label == 'boundary-next' else (1, 0, 0, page[2] - 1)
            ), f'{label} did not cross the chapter edge: {previous} -> {page}'
            previous = page
        elif label in ('boundary-setup', 'contents-first', 'contents-second'):
            previous = step.one('pages')
            # The painted page proves the chosen Contents row took effect.
            step.one('layouts')
            if book == 'L' and label == 'contents-first':
                assert previous[0] == 0 and SEGMENT_PAGES <= previous[1] < 2 * SEGMENT_PAGES, (
                    f'Contents did not reach the first deep section: {previous}')
            elif book == 'L' and label == 'contents-second':
                assert previous[0] == 0 and 2 * SEGMENT_PAGES <= previous[1] < previous[2] - 1, (
                    f'Contents did not reach the second deep section: {previous}')
            else:
                spine = 0 if label == 'contents-second' else 1
                assert previous[:2] == (spine, 0), f'{label} did not reach the intended chapter: {previous}'
        elif label == 'exit':
            assert previous[0] == 0 and 0 < previous[1] < previous[2] - 1, (
                f'exit needs an interior page of chapter 0: {previous}')
        elif label == 'reopen':
            assert step.warm_open(segmented=book == 'L') == previous, 'reopen lost the reading position'
    check_saved_position(stored, previous, 'sleep')
    assert wake[0].warm_open(segmented=book == 'L') == previous, 'wake lost the reading position'
    same_chapter(previous, wake[1].cached_turn(require_open=True), 1)
    assert not wake[1].rows['starts'], 'first turn after warm wake restarted the producer'
    measured['wake'].append(wake[0].measures())
    measured['wake-turn'].append(wake[1].measures())
    return measured


def check_interruption(prior, step):
    assert prior.rows['starts'] == [(0, 0)], 'the active producer was not building chapter 0'
    assert all(finish == (1, 1) for finish in prior.rows['finishes']), 'chapter 0 sealed before the press'
    assert step.rows['finishes'] == [(1, 1)], 'press did not interrupt the chapter 0 producer'


def check_early(steps, indices, initial_page):
    previous = steps[indices[0]].one('pages')
    assert previous[:2] == (0, initial_page), f'wrong starting page: {previous}'
    for prior_index, index in zip(indices, indices[1:]):
        prior, step = steps[prior_index], steps[index]
        check_interruption(prior, step)
        step.missed_page()
        page = step.one('pages')
        same_chapter(previous, page, 1)
        previous = page
    return previous


# With the chapter 0 Start row withheld, the host waits for the prefetch
# before injecting Right. The real firmware still seals chapter 0 normally.
PREFETCH_CONTROL = ('reader_image_producer.rs', 'ProducerEvent::Start { spine, ahead } => {',
                    'ProducerEvent::Start { ahead: 0, .. } => {},\n'
                    '            ProducerEvent::Start { spine, ahead } => {')


def prefetch_control():
    binary = rust_preview.control([PREFETCH_CONTROL], optimize=False)
    with tempfile.TemporaryDirectory(prefix='newt-reader-prefetch-control-') as scratch:
        directory = Path(scratch)
        world(binary, directory, 'S', 'A')
        keys = [CONFIRM, CONFIRM, DURING_PRODUCER, RIGHT, POWER]
        steps = parse_log(boot(binary, directory, keys, reason='sleep'), [0, 1, 2, 4, 5])
        assert steps[2].rows['finishes'] == [(0, 0)] and steps[2].rows['starts'] == [(0, 1)]
        assert steps[4].rows['finishes'][0][1] == 1
        assert steps[4].cached_turn()[:2] == (0, 1)
        expect_failure('not building chapter 0', check_early, steps, [2, 4], 0)
    print('PASS control: sealing chapter 0 and interrupting only prefetch fails')


def early_journey(binary, directory):
    preview_driver.write_conf(directory, {'work.trace.first-paint': '1'})
    rapid = [DURING_PRODUCER, RIGHT] * 2
    interrupt_sleep = [DURING_PRODUCER, POWER]
    first = [CONFIRM, CONFIRM, *rapid, *interrupt_sleep]
    steps = parse_log(boot(binary, directory, first, reason='sleep'), [0, 1, 2, 4, 6, 8])
    steps[2].missed_page()
    page = check_early(steps, [2, 4, 6], 0)
    check_interruption(steps[6], steps[8])

    # Power arrives at the next retry yield, ending the last turn's window
    # before either chapter seals or the preview sends its DEV USB queries.
    wake = parse_log(boot(binary, directory, [*rapid, *interrupt_sleep],
                          kind='deep-sleep', reason='sleep'), [0, 2, 4, 6])
    assert wake[0].one('pages') == page, 'early wake lost the reading position'
    assert wake[0].one('routes')[0] & CACHE_MISS, 'early wake did not report a cache miss'
    wake[0].missed_page()
    check_early(wake, [0, 2, 4], page[1])
    check_interruption(wake[4], wake[6])
    failed = deepcopy(wake)
    failed[2].rows['finishes'][0] = (0, 0)
    expect_failure('did not interrupt', check_early, failed, [0, 2, 4], page[1])
    failed = deepcopy(wake)
    failed[2].rows['actions'] = [(1, 3, 0)]
    expect_failure('expected an uncached page', check_early, failed, [0, 2, 4], page[1])
    print('Turns during caching: two misses after open and two after wake, '
          'with three interrupted chapter 0 fills per boot (including Power)')
    # A turn's save can come due before the producer yields to the next
    # press: 2 s after the paint the turned page saves, unless the last save
    # was under 5 s ago. Turns meet the baseline through their first paint;
    # the work after it has its own ceiling.
    after_paint = [step.after_paint() for step in (steps[4], steps[6], wake[2], wake[4])]
    window = 'S/A/early-turn after paint'
    check_counters({window: {metric: max(work[metric] for work in after_paint) for metric in EARLY_TURN_AFTER_PAINT}},
                   {window: EARLY_TURN_AFTER_PAINT})
    return {label: [step.measures(through_first_paint=label.endswith('-turn')) for step in samples]
            for label, samples in {
        'early-open': [steps[2]], 'early-open-turn': [steps[4], steps[6]],
        'early-wake': [wake[0]], 'early-wake-turn': [wake[2], wake[4]],
    }.items()}


def expect_failure(message, check, *args):
    try:
        check(*args)
    except AssertionError as error:
        assert message in str(error), f'control expected {message!r}, got {error}'
    else:
        raise AssertionError(f'control failed to detect {message}')


def journey_controls(book, plan, log, steps, wake, stored):
    indices = {label: index for index, (label, _) in enumerate(plan, 1)}
    if book == 'L':
        for label, field, replacement, failure in (
            ('contents-first', 'pages', [(0, 1, 1012, 1)], 'did not reach the first deep section'),
            ('boundary-back', 'actions', [(1, 3, 3)], 'expected a cache hit'),
        ):
            failed = deepcopy(steps)
            failed[indices[label]].rows[field] = replacement
            expect_failure(failure, check_sealed, book, plan, failed, wake, stored)
        for has_miss, miss in ((True, 0), (False, ABSENT_ENTRY)):
            failed = deepcopy(steps)
            reopen = failed[indices['reopen']]
            flags, terminal, status, ready = reopen.one('routes')
            flags = (flags | CACHE_MISS) if has_miss else (flags & ~CACHE_MISS)
            reopen.rows['routes'] = [(flags, terminal, status, ready)]
            reopen.rows['actions'] = [(1, 3, miss)]
            expect_failure('unexpected warm cache miss', check_sealed, book, plan, failed, wake, stored)
        failed = deepcopy(steps)
        index = indices['segment-back']
        spine, page, count, character = failed[index].one('pages')
        failed[index].rows['pages'] = [(spine, page + 1, count, character)]
        expect_failure('stayed inside one segment', check_sealed, book, plan, failed, wake, stored)
        return
    for label, field, replacement, failure in (
        ('turn', 'actions', [(1, 5, 2)], 'expected a cache hit'),
        ('turn', 'layouts', [(1,)], 'cached turn laid out pages'),
        ('boundary-next', 'pages', [(1, 1, 15, 1)], 'did not cross the chapter edge'),
        ('contents-first', 'pages', [(0, 0, 14, 0)], 'did not reach the intended chapter'),
        ('reopen', 'routes', [(PAGE_READY, 4, 0, 1)], 'warm open lacked a cache hit'),
        ('reopen', 'routes', [(WARM_HIT | CACHE_HIT | CACHE_MISS | PAGE_READY, 4, 0, 1)], 'unexpected warm cache miss'),
        ('reopen', 'actions', [(1, 3, ABSENT_ENTRY)], 'unexpected warm cache miss'),
    ):
        failed = deepcopy(steps)
        failed[indices[label]].rows[field] = replacement
        expect_failure(failure, check_sealed, book, plan, failed, wake, stored)
    failed = deepcopy(steps)
    reopen = failed[indices['reopen']]
    reopen.rows['starts'] = [(0, 0)]
    reopen.rows['finishes'] = [(0, 0)]
    expect_failure('restarted sealed spine', check_sealed, book, plan, failed, wake, stored)
    failed_wake = deepcopy(wake)
    failed_wake[0].rows['pages'] = [(0, 0, 14, 0)]
    expect_failure('wake lost the reading position', check_sealed, book, plan, steps, failed_wake, stored)
    first_turn = next(index for index, (label, _) in enumerate(plan, 1) if label == 'turn')
    for index, metric in ((indices['open'], 'opens'), (first_turn, 'reads'), (first_turn, 'opens')):
        failed = deepcopy(steps)
        failed[index].work[metric] = 0
        kind = 'open' if metric == 'opens' else 'read'
        expect_failure(f'card {kind} counter was zero', check_sealed, book, plan, failed, wake, stored)
    expect_failure('malformed work row', parse_log, log.replace('reads=', 'reads=garbage', 1), list(steps))


def save_controls(binary):
    # Refuse the durable reading-position write only after the chosen press.
    # A warm wake alone could still restore the page from retained memory.
    plan = script('S', 'A')
    for label, refuse in (('exit', False), ('exit', True), ('sleep', True)):
        end = next(index for index, (name, _) in enumerate(plan, 1) if name == label)
        with tempfile.TemporaryDirectory(prefix='newt-reader-save-control-') as scratch:
            directory = Path(scratch)
            world(binary, directory, 'S', 'A')
            if refuse:
                preview_driver.write_conf(directory, {
                    'store.refuse': 'card-write:/newt-sd/Newt/State/nb',
                    'store.refuse.after': str(end),
                })
            log = boot(binary, directory, [key for _, key in plan[:end]],
                       reason='sleep' if label == 'sleep' else 'idle')
            steps = parse_log(log, list(range(end + 1)))
            page = steps[end - 1].one('pages')
            stored = saved_position(directory)
            if refuse:
                assert stored[0] == page[0] and stored[1] < page[3], (stored, page)
                expect_failure(f'{label} did not save the new position', check_saved_position, stored, page, label)
            else:
                check_saved_position(stored, page, label)
    print('PASS controls: refusing the exit or sleep progress write leaves the prior position on card')


def read_baseline(path):
    baseline = json.loads(path.read_text(), object_pairs_hook=unique_keys)
    exact_keys(baseline, ('version', 'ceilings', 'record'), 'reader work baseline')
    assert type(baseline['version']) is int and baseline['version'] == 1
    record = baseline['record']
    exact_keys(record, ('source_revision', 'reason', 'reviewer'), 'reader work record')
    assert all(isinstance(text, str) and text.strip() for text in record.values()), 'empty reader work record'
    assert re.fullmatch(r'[0-9a-f]{40}', record['source_revision']), 'record must give a full source revision'
    assert isinstance(baseline['ceilings'], dict), 'ceilings must be a step map'
    for label, values in baseline['ceilings'].items():
        exact_keys(values, METRICS, label)
        assert all(type(value) is int and value >= 0 for value in values.values()), f'{label}: invalid counter'
    return baseline


def check_record(prior, current):
    if prior['ceilings'] != current['ceilings']:
        assert prior['record'] != current['record'], 'reader work ceilings changed without a new record'
    else:
        assert prior['record'] == current['record'], 'reader work record changed without moved ceilings'


def compare_with_base(current):
    for base in destination_bases(ROOT, 'HEAD'):
        entries = subprocess.check_output(['git', 'ls-tree', base, '--', BASELINE], cwd=ROOT, text=True)
        if entries:
            prior = subprocess.check_output(['git', 'show', f'{base}:{BASELINE}'], cwd=ROOT, text=True)
            check_record(json.loads(prior, object_pairs_hook=unique_keys), current)


def check_counters(actual, ceilings):
    exact_keys(ceilings, actual, 'reader work steps')
    for label, values in actual.items():
        for metric, count in values.items():
            ceiling = ceilings[label][metric]
            if count * 10 > max(ceiling * 11, (ceiling + 2) * 10):
                raise AssertionError(f'{label} {metric}: observed {count}, ceiling {ceiling}')
            if count * 10 < ceiling * 9:
                print(f'{label} {metric}: {count} below {ceiling}, consider ratcheting down')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('preview', type=Path, nargs='?')
    parser.add_argument('--write', type=Path, help='create a new scratch JSON with measured ceilings')
    args = parser.parse_args()
    binary = rust_preview.build() if args.preview is None else rust_preview.FIRMWARE
    all_work = {}
    for book in ('S', 'L'):
        for setting in SETTINGS:
            with tempfile.TemporaryDirectory(prefix='newt-reader-work-full-') as scratch:
                directory = Path(scratch)
                world(binary, directory, book, setting)
                try:
                    work = sealed_journey(binary, directory, book, setting)
                except AssertionError as error:
                    raise AssertionError(f'{book}/{setting}: {error}') from error
                all_work.update({f'{book}/{setting}/{label}': samples for label, samples in work.items()})
    with tempfile.TemporaryDirectory(prefix='newt-reader-work-early-') as scratch:
        directory = Path(scratch)
        world(binary, directory, 'S', 'A')
        all_work.update({f'S/A/{label}': samples for label, samples in early_journey(binary, directory).items()})
    measured = {label: {metric: max(step[metric] for step in samples) for metric in METRICS}
                for label, samples in all_work.items()}
    if args.write:
        if args.write.resolve() == ROOT / BASELINE:
            parser.error('--write needs a scratch path')
        with args.write.open('x') as scratch:
            json.dump(measured, scratch, indent=2)
    else:
        baseline = read_baseline(ROOT / BASELINE)
        compare_with_base(baseline)
        check_counters(measured, baseline['ceilings'])
        changed = deepcopy(baseline)
        changed['ceilings']['S/A/open']['reads'] += 1
        expect_failure('without a new record', check_record, baseline, changed)
        changed = deepcopy(baseline)
        changed['record']['reason'] += ' (control)'
        expect_failure('without moved ceilings', check_record, baseline, changed)
        for label, last_allowed in (('S/A/turn', lambda ceiling: ceiling + 2),
                                    ('S/A/open', lambda ceiling: ceiling * 11 // 10)):
            exact = {label: baseline['ceilings'][label].copy()}
            edge = last_allowed(exact[label]['reads'])
            accepted = {label: dict(exact[label], reads=edge)}
            check_counters(accepted, exact)
            accepted[label]['reads'] += 1
            expect_failure(f'{label} reads: observed', check_counters, accepted, exact)
        if negative_controls(__file__):
            prefetch_control()
            save_controls(binary)
    print('PASS: reader work journeys for S and L in all four settings, plus turns during caching')


if __name__ == '__main__':
    main()
