#!/usr/bin/env python3
"""Validate an A4 wake-to-read trace dump and attribute the wake.

Reads a serial capture from a `tools/firmware-build-a4.py --wake-trace` image,
takes the last complete `wt begin` .. `wt end` dump and prints a JSON summary
of setup, panel readiness, card mount, routing, loan, Stats, paint, drive,
touch readiness and first input. steps_ms orders these by timestamp because
panel startup and touch upload run beside the UI. Any overflowed, foreign, out-of-order,
partial or unexplained trace is rejected rather than summarized.

Capture with USB detached: the SDK's and firmware's existing logs then never
wait for a host during the wake. Attach USB after the first action's paint and
before the sleep timeout; the device repeats the whole dump about every 5 s
while it stays awake, so a copy cut by a late attach is followed by a whole one.
"""
import argparse
from dataclasses import dataclass
import json
from pathlib import Path
import re
import sys

ROOT = Path(__file__).resolve().parents[1]
HEADER = ROOT / 'rust/salamander/board/native/a4_wake_trace.h'
RINGS = ('ui', 'loader', 'input')
MILESTONES = ('setup', 'mount', 'panel_ready', 'route', 'loan', 'stats_rtc', 'paint_start',
              'drf1', 'drf2', 'gsl_ready', 'first_input')
READING_WAKE_PAINT = 3
GRAY_PAINT = 0x10
POWER_BUTTON = 4  # salamander::a4::Buttons::Power
NB_OK = 0  # board.h
CACHE_HIT_BIT, CACHE_MISS_BIT = 15, 16  # ReaderOpenRoute::CacheHit, CacheMiss
ROLES = {1: 'working', 2: 'page', 3: 'picture'}
DESTINATIONS = {0: 'home', 1: 'reader', 2: 'books', 3: 'quick_start'}
PICTURE_COVERED = 1  # resume_picture::Check::Covered; anything else repaints the page
# Each end must close its open begin. Work still running at the freeze may
# stay open.
# Exact wire widths: a byte lost in transit must not parse as a smaller value.
RING_LINE = re.compile(r'wt ring (\w+) ([0-9a-f]{4}) ([0-9a-f]{4}) ([01]) ([01])')
RECORD_LINE = re.compile(r'wt rec (\w+) ([0-9a-f]{8}) ([0-9a-f]{4}) ([0-9a-f]{4})')
# Exclusive upper bounds for args the attribution depends on.
ARG_LIMITS = {'PaintEnd': 2, 'PictureCheck': 3, 'Composed': 2, 'Destination': 4, 'TouchDown': 2,
              'GslLoadBegin': 2, 'GslLoadEnd': 2, 'ClockEnd': 2, 'ActionSettled': 1}
BRACKETS = {'PanelReady': 'PanelBegin', 'MountEnd': 'MountBegin', 'ClockEnd': 'ClockBegin',
            'StatsClockEnd': 'StatsClockBegin', 'GslLoadEnd': 'GslLoadBegin'}


class TraceError(ValueError):
    pass


def event_ids(header=HEADER):
    """The wire IDs, from the header's X-macro list."""
    pairs = re.findall(r'X\((\w+), (0x[0-9a-f]+)\)', header.read_text())
    return {int(value, 16): name for name, value in pairs}


@dataclass(frozen=True)
class Record:
    at: int
    event: str
    arg: int


@dataclass
class Paint:
    kind: int
    begin: int
    role: str | None
    cold: bool
    waits: list
    end: int | None = None
    committed: bool = False


def ring_of(event):
    """As a4_wake_trace.cpp's mark(): the ID's high nibble picks the ring."""
    return {2: 'loader', 3: 'input'}.get(event >> 4, 'ui')


def last_dump(text):
    """The ring lines of the last complete dump; an earlier partial one is ignored."""
    lines = [line.strip() for line in text.splitlines()]
    # Pair each end with the latest begin since the last end: a replay whose
    # begin was lost must not swallow the whole copy before it.
    begin, last = None, None
    for i, line in enumerate(lines):
        if line == 'wt begin 1':
            begin = i
        elif line == 'wt end' and begin is not None:
            begin, last = None, (begin, i)
    if last is None:
        raise TraceError('no complete wake-trace dump')
    # Other tasks' log lines may interleave; the ring counts prove completeness.
    return [line for line in lines[last[0] + 1:last[1]] if line.startswith('wt ')]


def parse(text, names=None):
    """Per-ring records, after every structural check."""
    names = names or event_ids()
    body = last_dump(text)
    rings, i = {}, 0
    for ring in RINGS:
        if i >= len(body):
            raise TraceError(f'missing ring {ring}')
        head = RING_LINE.fullmatch(body[i])
        if not head or head[1] != ring:
            raise TraceError(f'expected ring {ring}, got {body[i]!r}')
        count, capacity, overflow, foreign = (int(field, 16) for field in head.groups()[1:])
        if overflow:
            raise TraceError(f'{ring} ring overflowed; discard this run')
        if foreign:
            raise TraceError(f'{ring} ring was written by a second task')
        if count > capacity:
            raise TraceError(f'{ring} ring count exceeds its capacity')
        records = []
        for line in body[i + 1:i + 1 + count]:
            fields = RECORD_LINE.fullmatch(line)
            if not fields or fields[1] != ring:
                raise TraceError(f'{ring} ring has {len(records)} of {count} records')
            at, event, arg = (int(field, 16) for field in fields.groups()[1:])
            if event not in names:
                raise TraceError(f'unknown event 0x{event:04x} in {ring}')
            if ring_of(event) != ring:
                raise TraceError(f'{names[event]} recorded on the {ring} ring')
            if arg >= ARG_LIMITS.get(names[event], 0x10000):
                raise TraceError(f'{names[event]} has out-of-range arg {arg}')
            if records and at < records[-1].at:
                raise TraceError(f'{ring} ring timestamps go backwards at {names[event]}')
            records.append(Record(at, names[event], arg))
        if len(records) != count:
            raise TraceError(f'{ring} ring has {len(records)} of {count} records')
        check_brackets(records)
        rings[ring] = records
        i += 1 + count
    if i != len(body):
        raise TraceError('unexpected lines after the input ring')
    return rings


def check_brackets(records):
    open_begins = set()
    for record in records:
        if record.event in BRACKETS.values():
            if record.event in open_begins:
                raise TraceError(f'{record.event} at {record.at} while one is open')
            open_begins.add(record.event)
        elif record.event in BRACKETS:
            if BRACKETS[record.event] not in open_begins:
                raise TraceError(f'{record.event} at {record.at} without {BRACKETS[record.event]}')
            open_begins.remove(BRACKETS[record.event])


def label_waits(paint):
    """Name each BUSY wait. Waits under 20 ms never reach the hook, so only a
    long PON or POF can appear before the refresh waits."""
    waits = paint.waits
    if paint.kind == GRAY_PAINT:
        return [('gray', *wait) for wait in waits]
    drives = ('drf1', 'drf2') if paint.cold else ('drf',)
    if len(waits) < len(drives):
        raise TraceError(f'B/W paint at {paint.begin} has {len(waits)} BUSY waits; '
                         f'a {"cold" if paint.cold else "warm"} paint needs {len(drives)}')
    if len(waits) > len(drives) + 2:
        raise TraceError(f'B/W paint at {paint.begin} has unexplained BUSY waits')
    labels = ['power'] * (len(waits) - len(drives)) + list(drives)
    return [(label, *wait) for label, wait in zip(labels, waits)]


def paints(ui):
    """Every bracketed paint with its role, cold state and labelled waits."""
    result, paint, role, busy, cold, ready = [], None, None, None, False, False
    for record in ui:
        event = record.event
        if event in ('PanelReady', 'VcomSample'):
            cold = True  # The first ordinary B/W paint needs a conditioning drive.
            ready = True
        elif event == 'RoleBegin':
            if role is not None:
                raise TraceError('nested paint roles')
            role = ROLES.get(record.arg & 0xff)
            if role is None:
                raise TraceError(f'unknown paint role {record.arg}')
        elif event == 'RoleEnd':
            if role is None:
                raise TraceError('role end without a begin')
            role = None
        elif event == 'PaintBegin':
            if paint is not None:
                raise TraceError('nested paints')
            if not ready:
                raise TraceError(f'paint at {record.at} before the panel was ready')
            conditioning = cold and record.arg not in (READING_WAKE_PAINT, GRAY_PAINT)
            paint = Paint(record.arg, record.at, role, conditioning, [])
        elif event == 'BusyBegin':
            if paint is None or busy is not None:
                raise TraceError(f'BUSY wait outside a paint at {record.at}')
            busy = record.at
        elif event == 'BusyEnd':
            if busy is None:
                raise TraceError(f'BUSY end without a begin at {record.at}')
            paint.waits.append((busy, record.at))
            busy = None
        elif event == 'PaintEnd':
            if paint is None or busy is not None:
                raise TraceError(f'unbalanced paint end at {record.at}')
            paint.end, paint.committed = record.at, bool(record.arg)
            # A failed refresh is never attributed and leaves the cold state as it was.
            if paint.committed:
                paint.waits = label_waits(paint)
                cold = False
            result.append(paint)
            paint = None
    if paint is not None or role is not None:
        raise TraceError('trace ends inside a paint or role')
    return result


def first(records, event, after=-1, arg=None):
    return next((r for r in records if r.event == event and r.at > after
                 and (arg is None or r.arg == arg)), None)


def require(record, what):
    if record is None:
        raise TraceError(f'missing {what}')
    return record


def find_target(ui, where, painted, destination, first_action):
    """The first committed paint of the destination before any action. It is
    never a Working card (Opening, Loading). A reader wake's is its page or
    resume picture, unless its check found it stale or unmarked and the page
    replaced it."""
    shown = [p for p in painted if destination.at < p.begin < first_action.at and p.role != 'working']
    if where != 'reader':
        return require(next(iter(shown), None), f'{where} target paint before the first action'), False
    target = require(next((p for p in shown if p.role in ('page', 'picture')), None),
                     'reader target paint before the first action')
    check = first(ui, 'PictureCheck', target.end) if target.role == 'picture' else None
    if target.role == 'picture' and (check is None or check.at > first_action.at):
        raise TraceError('the resume picture was never checked against its page')
    replaced = check is not None and check.arg != PICTURE_COVERED
    if replaced:
        target = require(next((p for p in shown if p.role == 'page' and p.begin > check.at), None),
                         'the page that replaced the resume picture')
    # The page shown must be the one composed last. The boot open may compose
    # before Destination, so look back to Setup.
    evidence = target.begin if target.role == 'page' else check.at
    composed = [r for r in ui if r.event == 'Composed' and r.at <= evidence]
    if not composed:
        raise TraceError('no reader composition before the target')
    if not composed[-1].arg:
        raise TraceError('the reader composed its unavailable or error screen; no page to attribute')
    return target, replaced


def route_of(ui, where, destination, target):
    """home, books, picture, or the reader page's last cache outcome. An
    anchor probe can miss before a mapped segment hits: that is cached, with
    after_miss set."""
    if where != 'reader' or target.role == 'picture':
        return {'route': where if where != 'reader' else 'picture', 'after_miss': False}
    outcomes = ['miss' if r.event == 'CacheMiss' or r.arg == CACHE_MISS_BIT else 'cached'
                for r in ui if destination.at < r.at < target.begin and (
                    r.event == 'CacheMiss' or r.event == 'OpenRoute' and r.arg in (CACHE_HIT_BIT, CACHE_MISS_BIT))]
    final = outcomes[-1] if outcomes else 'uncached'
    return {'route': final, 'after_miss': final == 'cached' and 'miss' in outcomes}


def stats_clock(ui):
    """Reading Stats' RTC read, including any wait behind the touch upload."""
    begin = first(ui, 'StatsClockBegin')
    if begin is None:
        return None
    end = require(first(ui, 'StatsClockEnd', begin.at - 1), 'StatsClockEnd')
    waits = (r.arg for r in ui if begin.at <= r.at <= end.at and r.event == 'ClockLeaseWait')
    return {'begin_us': begin.at, 'end_us': end.at, 'lease_wait_ticks': sum(waits)}


def summarize(rings):
    ui, loader, inputs = rings['ui'], rings['loader'], rings['input']
    if not ui or ui[0].event != 'Setup':
        raise TraceError('the UI ring does not start at Setup')
    setup = ui[0]
    destination = require(first(ui, 'Destination'), 'Destination')
    first_action = require(first(ui, 'ActionAccepted'), 'ActionAccepted')
    where = DESTINATIONS.get(destination.arg)
    if where is None:
        raise TraceError(f'unknown destination {destination.arg}')
    painted = [p for p in paints(ui) if p.committed]
    # The freeze follows the first committed paint that answers an action. An
    # action settled with no visible effect (a swipe past the first shelf)
    # leaves the window open for the next one.
    closing = require(next((p for p in reversed(painted) if p.begin > first_action.at), None),
                      "the first action's paint")
    # The loop drains every queued press before it paints, so the closing
    # paint answers the batch since the last settle; its first press is the
    # one waiting longest.
    decisions = [r for r in ui if r.at < closing.begin and r.event in ('ActionAccepted', 'ActionSettled')]
    if decisions[-1].event != 'ActionAccepted':
        raise TraceError('the closing paint answers no action')
    settles = [i for i, r in enumerate(decisions) if r.event == 'ActionSettled']
    batch = decisions[settles[-1] + 1 if settles else 0:]
    target, picture_replaced = find_target(ui, where, painted, destination, first_action)
    # A gray target (Home) has no B/W drive: drf1 and drf2 stay null.
    drive = {label: end for label, _, end in target.waits}
    # The action's own work (a Home wake's book open: its loan and Stats read)
    # is not the wake's.
    wake = [r for r in ui if r.at < first_action.at]
    stats = stats_clock(wake)
    gsl_load, gsl_end = first(loader, 'GslLoadBegin'), first(loader, 'GslLoadEnd')
    # A failed mount may be retried; the wake is mounted at the first success.
    gsl_start, mount, loan = first(wake, 'GslStart'), first(wake, 'MountEnd', arg=NB_OK), first(wake, 'Loan')
    # Power (the wake press, or sleep) is never a reading interaction. A press
    # can queue during routing's SD reads, before Destination, so look back to Setup.
    fresh = next((r for r in inputs if setup.at < r.at <= first_action.at and (
        r.event == 'TouchDown' or r.event == 'ButtonDown' and r.arg & ~POWER_BUTTON)), None)

    milestones = {
        'setup': setup.at,
        'mount': mount and mount.at,
        'panel_ready': require(first(wake, 'PanelReady'), 'PanelReady').at,
        'route': destination.at,
        'loan': loan and loan.at,
        'stats_rtc': stats and stats['end_us'],
        'paint_start': target.begin,
        'drf1': drive.get('drf1'),
        # The target's own drive: a cold paint's second DRF, or a warm paint's only one.
        'drf2': drive.get('drf2', drive.get('drf')),
        'gsl_ready': gsl_end.at if gsl_end and gsl_end.arg else None,
        'first_input': fresh and fresh.at,
    }
    known = sorted(((name, at) for name, at in milestones.items() if at is not None),
                   key=lambda item: item[1])
    return {
        'destination': where,
        **route_of(ui, where, destination, target),
        'picture_replaced': picture_replaced,
        'milestones_us': milestones,
        'steps_ms': [{'from': a, 'to': b, 'ms': round((tb - ta) / 1000, 1)}
                     for (a, ta), (b, tb) in zip(known, known[1:])],
        'target': {'role': target.role, 'gray': target.kind == GRAY_PAINT, 'cold': target.cold,
                   'begin_us': target.begin,
                   'end_us': target.end,
                   'waits': [{'label': label, 'begin_us': begin, 'end_us': end}
                             for label, begin, end in target.waits]},
        'opening_paints': [{'begin_us': p.begin, 'end_us': p.end, 'cold': p.cold} for p in painted
                           if p.role == 'working' and destination.at < p.begin < target.begin],
        'stats_rtc': stats,
        'gsl': {'start_us': gsl_start and gsl_start.at, 'own_task': bool(gsl_load and gsl_load.arg),
                'end_us': gsl_end and gsl_end.at, 'ready': bool(gsl_end and gsl_end.arg)},
        'first_input': fresh and {'event': fresh.event, 'at_us': fresh.at},
        'action': {'at_us': batch[0].at, 'touch': batch[0].arg == 0x100, 'batched': len(batch),
                   'unanswered_before': len(decisions) - len(settles) - len(batch)},
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('capture', type=Path, help='serial capture containing a wt dump')
    args = parser.parse_args()
    try:
        summary = summarize(parse(args.capture.read_text(errors='replace')))
    except TraceError as error:
        sys.exit(f'REJECTED: {error}')
    print(json.dumps(summary, indent=2))


if __name__ == '__main__':
    main()
