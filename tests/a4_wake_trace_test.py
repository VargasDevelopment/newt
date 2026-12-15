#!/usr/bin/env python3
"""The A4 wake trace: real rings on the host, the parser, and its rejections."""
from pathlib import Path
import re
import subprocess
import sys
import unittest

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'tools'))

import host_common
from a4_wake_trace import TraceError, event_ids, parse, summarize
from host_objects import compiler_environment

NATIVE = ROOT / 'rust/salamander/board/native'
SOURCE = NATIVE / 'a4_wake_trace.cpp'
DRIVER = ROOT / 'tests/a4_wake_trace/driver.cpp'
RUST = ROOT / 'rust/salamander/board/wake_trace.rs'
FAKES = {
    'esp_timer.h': '#pragma once\n#include <cstdint>\nint64_t esp_timer_get_time();\n',
    'esp_system.h': '#pragma once\ninline int esp_reset_reason() { return 8; }\n',
    'esp_sleep.h': '#pragma once\ninline int esp_sleep_get_wakeup_cause() { return 3; }\n',
    'freertos/FreeRTOS.h': '#pragma once\n',
    'freertos/task.h': '#pragma once\nusing TaskHandle_t = void*;\nTaskHandle_t xTaskGetCurrentTaskHandle();\n',
}
# Every trace call in the default build must vanish; this TU makes each one.
OFF_CALLER = '''#include "a4_wake_trace.h"
using namespace salamander::a4::wake_trace;
bool out(const char*, size_t) { return true; }
void wake() {
    begin(); mark(Event::Setup, 1); first_loan(); buttons(0, 1); gsl_load_begin();
    Paint paint{GrayPaint};
    if (!paint.done(true)) return;
    dump_settled(out);
}
'''
TRACE_SYMBOL = re.compile(r'10wake_trace|nb_a4_wake_mark')
COMPILER = [host_common.COMPILER, '--no-default-config', '-std=c++17', '-Wall', '-Wextra', '-Werror', '-pedantic']


def naive(rings):
    """Stops at the first paint and first BUSY after the destination."""
    destination = next(r.at for r in rings['ui'] if r.event == 'Destination')
    after = [r for r in rings['ui'] if r.at > destination]
    return (next(r.at for r in after if r.event == 'PaintBegin'),
            next(r.at for r in after if r.event == 'BusyEnd'))


def retag(dump, ring, index, event=None, at=None, arg=None):
    """Rewrite one record in place, keeping every count consistent."""
    lines, seen = dump.splitlines(), -1
    for i, line in enumerate(lines):
        fields = line.split()
        if fields[:3] == ['wt', 'rec', ring]:
            seen += 1
            if seen == index:
                fields[3] = at or fields[3]
                fields[4] = event or fields[4]
                fields[5] = arg or fields[5]
                lines[i] = ' '.join(fields)
                return '\n'.join(lines) + '\n'
    raise AssertionError(f'no record {index} in {ring}')


def truncate(dump, ring, keep):
    """Keep a ring's first records, with a count that agrees."""
    lines, kept = [], 0
    for line in dump.splitlines():
        fields = line.split()
        if fields[:3] == ['wt', 'ring', ring]:
            fields[3] = f'{keep:04x}'
        elif fields[:3] == ['wt', 'rec', ring]:
            kept += 1
            if kept > keep:
                continue
        lines.append(' '.join(fields))
    return '\n'.join(lines) + '\n'


def index_of(dump, ring, event_name, ids):
    code = f'{next(k for k, v in ids.items() if v == event_name):04x}'
    records = [line.split() for line in dump.splitlines() if line.startswith(f'wt rec {ring} ')]
    return next(i for i, fields in enumerate(records) if fields[4] == code)


class WakeTraceTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.environment = compiler_environment(ROOT)
        cls.scratch_context = host_common.fixture_build_root('a4-wake-trace')
        scratch = cls.scratch_context.__enter__()
        for name, text in FAKES.items():
            (scratch / name).parent.mkdir(parents=True, exist_ok=True)
            (scratch / name).write_text(text)
        cls.scratch = scratch
        cls.driver = scratch / 'driver'
        subprocess.run([*COMPILER, *host_common.SANITIZERS, *host_common.THREAD_FLAGS,
                        '-DNEWT_A4_WAKE_TRACE=1', '-I', scratch, '-I', NATIVE, DRIVER, SOURCE,
                        '-o', cls.driver], cwd=ROOT, env=cls.environment, check=True)
        cls.ids = event_ids()
        cls.dumps = {name: cls.run_driver(name) for name in
                     ('opening', 'cold-page', 'home-gray', 'books-loading', 'gray-fallback', 'picture-stale', 'picture-unmarked',
                      'picture-kept', 'unavailable', 'overflow', 'foreign', 'unsettled', 'retry')}

    @classmethod
    def tearDownClass(cls):
        cls.scratch_context.__exit__(None, None, None)

    @classmethod
    def run_driver(cls, scenario):
        return subprocess.run([cls.driver, scenario], cwd=cls.scratch, env=cls.environment,
                              check=True, capture_output=True, text=True).stdout

    def rejects(self, dump, message):
        with self.assertRaisesRegex(TraceError, message):
            summarize(parse(dump, self.ids))

    def test_opening_card_is_not_the_page(self):
        dump = self.dumps['opening']
        rings = parse(dump, self.ids)
        summary = summarize(rings)
        self.assertEqual(summary['milestones_us'], {
            'setup': 100_000, 'mount': 240_000, 'panel_ready': 180_000, 'route': 250_000, 'loan': 1_950_000,
            'stats_rtc': 2_050_000, 'paint_start': 2_100_000, 'drf1': None, 'drf2': 2_600_000,
            'gsl_ready': 900_000, 'first_input': 3_000_000})
        # The anchor probe's miss does not hide the mapped segment's hit.
        self.assertEqual((summary['destination'], summary['route'], summary['after_miss']),
                         ('reader', 'cached', True))
        self.assertEqual(summary['target']['role'], 'page')
        self.assertFalse(summary['target']['cold'])
        self.assertEqual([wait['label'] for wait in summary['target']['waits']], ['drf'])
        self.assertEqual(summary['opening_paints'], [{'begin_us': 262_000, 'end_us': 1_310_000, 'cold': True}])
        self.assertEqual(summary['stats_rtc']['lease_wait_ticks'], 42)
        self.assertEqual(summary['gsl'], {'start_us': 260_000, 'own_task': True, 'end_us': 900_000, 'ready': True})
        self.assertEqual(summary['first_input'], {'event': 'TouchDown', 'at_us': 3_000_000})
        self.assertTrue(summary['action']['touch'])
        # Negative control: this fixture defeats a first-paint, first-BUSY parser.
        self.assertNotEqual(naive(rings), (summary['milestones_us']['paint_start'], summary['milestones_us']['drf2']))
        self.assertEqual(naive(rings), (262_000, 330_000))
        ui = rings['ui']
        self.assertEqual(ui[0].arg, 8 << 8 | 3)  # Deep-sleep reset, EXT1 wake.
        self.assertEqual(sum(r.event == 'Loan' for r in ui), 1)
        # Frozen once the action's page role ends; UI waits outside a paint are not recorded.
        self.assertEqual([(r.event, r.arg) for r in ui[-2:]], [('TargetPublish', 6), ('RoleEnd', 0)])
        self.assertEqual(sum(r.event == 'BusyBegin' for r in ui), 3 + 1 + 1)
        steps = [step['ms'] for step in summary['steps_ms']]
        self.assertTrue(all(ms >= 0 for ms in steps), steps)

    def test_worker_timestamps_merge_inside_mount(self):
        ui = parse(self.dumps['opening'], self.ids)['ui']
        self.assertEqual([(r.event, r.at) for r in ui[2:6]], [
            ('MountBegin', 115_000), ('PanelBegin', 120_000),
            ('PanelReady', 180_000), ('MountEnd', 240_000)])

    def test_mount_finishes_before_panel(self):
        rings = parse(self.dumps['cold-page'], self.ids)
        self.assertEqual(summarize(rings)['steps_ms'][1:3], [
            {'from': 'mount', 'to': 'panel_ready', 'ms': 30.0},
            {'from': 'panel_ready', 'to': 'route', 'ms': 70.0}])
        retry = parse(self.dumps['home-gray'], self.ids)
        self.assertEqual([(r.event, r.at, r.arg) for r in retry['ui'][2:8]], [
            ('MountBegin', 115_000, 0), ('PanelBegin', 120_000, 0),
            ('MountEnd', 150_000, 4), ('PanelReady', 180_000, 0),
            ('MountBegin', 190_000, 0), ('MountEnd', 240_000, 0)])
        self.assertEqual(summarize(retry)['steps_ms'][1], {'from': 'panel_ready', 'to': 'mount', 'ms': 60.0})

    def test_reading_wake_names_one_drive_with_or_without_a_visible_power_wait(self):
        dump = self.dumps['cold-page']
        begin = index_of(dump, 'ui', 'PaintBegin', self.ids)
        visible = retag(dump, 'ui', begin, arg='0003')
        busy = index_of(visible, 'ui', 'BusyBegin', self.ids)
        short = retag(retag(visible, 'ui', busy, event='0010'), 'ui', busy + 1, event='0010')
        for trace, labels in ((visible, ['power', 'drf']), (short, ['drf'])):
            summary = summarize(parse(trace, self.ids))
            self.assertFalse(summary['target']['cold'])
            self.assertEqual([wait['label'] for wait in summary['target']['waits']], labels)
            self.assertIsNone(summary['milestones_us']['drf1'])
            self.assertEqual(summary['milestones_us']['drf2'], 1_400_000)

    def test_cold_page_names_both_drives(self):
        summary = summarize(parse(self.dumps['cold-page'], self.ids))
        self.assertTrue(summary['target']['cold'])
        self.assertEqual([wait['label'] for wait in summary['target']['waits']], ['drf1', 'drf2'])
        self.assertEqual((summary['milestones_us']['drf1'], summary['milestones_us']['drf2']), (800_000, 1_400_000))
        self.assertEqual((summary['route'], summary['stats_rtc'], summary['opening_paints']), ('uncached', None, []))
        # 300 idle settles with no action pending leave no record.
        self.assertEqual(sum(r.event == 'ActionSettled' for r in parse(self.dumps['cold-page'], self.ids)['ui']), 0)

    def test_gray_home_and_books_loading_targets(self):
        home = summarize(parse(self.dumps['home-gray'], self.ids))
        self.assertEqual((home['destination'], home['route'], home['target']['gray']), ('home', 'home', True))
        self.assertEqual((home['milestones_us']['drf1'], home['milestones_us']['drf2']), (None, None))
        # The retried mount's success counts; the action's book open (loan, Stats read) does not.
        self.assertEqual([home['milestones_us'][key] for key in ('mount', 'loan', 'stats_rtc')], [240_000, None, None])
        self.assertEqual(home['first_input'], {'event': 'ButtonDown', 'at_us': 1_500_000})
        # A press queued while routing reads the card, before Destination, still counts.
        dump = self.dumps['home-gray']
        early = retag(dump, 'input', index_of(dump, 'input', 'ButtonDown', self.ids), at=f'{245_000:08x}')
        self.assertEqual(summarize(parse(early, self.ids))['first_input'], {'event': 'ButtonDown', 'at_us': 245_000})
        books = summarize(parse(self.dumps['books-loading'], self.ids))
        self.assertEqual((books['destination'], books['target']['begin_us']), ('books', 1_500_000))
        self.assertEqual(books['milestones_us']['drf2'], 1_900_000)
        self.assertEqual(books['action'], {'at_us': 2_410_000, 'touch': False, 'batched': 2, 'unanswered_before': 0})

    def test_failed_paint_and_unanswered_action(self):
        summary = summarize(parse(self.dumps['gray-fallback'], self.ids))
        self.assertEqual((summary['target']['gray'], summary['target']['cold']), (False, True))
        self.assertEqual((summary['milestones_us']['drf1'], summary['milestones_us']['drf2']), (700_000, 1_200_000))
        # The Home key is the first input; the answered action is the second.
        self.assertEqual(summary['first_input'], {'event': 'TouchDown', 'at_us': 1_500_000})
        self.assertEqual(summary['action'], {'at_us': 2_010_000, 'touch': False, 'batched': 1, 'unanswered_before': 1})
        ui = parse(self.dumps['gray-fallback'], self.ids)['ui']
        self.assertEqual([r.arg for r in ui if r.event == 'PaintEnd'], [0, 1, 1, 0, 1])
        # A trace that froze on the battery repaint would answer no action.
        battery = next(i for i, r in enumerate(ui) if r.event == 'PaintBegin' and r.at == 1_600_000)
        self.rejects(truncate(self.dumps['gray-fallback'], 'ui', battery + 4), 'answers no action')

    def test_resume_picture_and_unavailable_screen(self):
        stale = summarize(parse(self.dumps['picture-stale'], self.ids))
        # Firmware repaints unless the check says Covered; an unmarked picture is replaced too.
        for name in ('picture-stale', 'picture-unmarked'):
            stale = summarize(parse(self.dumps[name], self.ids))
            self.assertEqual((stale['target']['role'], stale['picture_replaced'], stale['milestones_us']['drf2']),
                             ('page', True, 1_800_000), name)
        kept = summarize(parse(self.dumps['picture-kept'], self.ids))
        self.assertEqual((kept['route'], kept['picture_replaced'], kept['milestones_us']['drf2']),
                         ('picture', False, 1_200_000))
        self.rejects(self.dumps['unavailable'], 'unavailable or error screen')
        # Composition evidence is required, not merely the absence of a failure.
        dump = self.dumps['unavailable']
        self.rejects(retag(dump, 'ui', index_of(dump, 'ui', 'Composed', self.ids), event='0042'), 'no reader composition')
        kept = self.dumps['picture-kept']
        self.rejects(retag(kept, 'ui', index_of(kept, 'ui', 'PictureCheck', self.ids), event='0042'), 'never checked')

    def test_rejects_untrustworthy_traces(self):
        self.rejects(self.run_driver('panel-overflow'), 'ui ring overflowed')
        self.rejects(self.run_driver('panel-foreign'), 'second task')
        self.rejects(self.dumps['overflow'], 'ui ring overflowed')
        self.rejects(self.dumps['foreign'], 'second task')
        self.assertEqual(self.dumps['unsettled'], '')
        dump, ids = self.dumps['cold-page'], self.ids
        self.rejects(dump.replace('wt end\n', ''), 'no complete')
        self.rejects(retag(dump, 'ui', 3, at='00000001'), 'backwards')
        self.rejects(retag(dump, 'ui', 3, event='ffff'), 'unknown event')
        self.rejects(retag(dump, 'ui', 3, event='0030'), 'TouchDown recorded on the ui ring')
        self.rejects('\n'.join(line for i, line in enumerate(dump.splitlines()) if i != 4), 'records')
        self.rejects(retag(dump, 'ui', index_of(dump, 'ui', 'Destination', ids), event='0010'), 'missing Destination')
        self.rejects(retag(dump, 'ui', 0, event='0010'), 'start at Setup')
        mount = index_of(dump, 'ui', 'MountBegin', ids)
        self.rejects(retag(dump, 'ui', mount, event='0010'), 'MountEnd .* without MountBegin')
        self.rejects(retag(dump, 'ui', mount + 1, event='0005'), 'MountBegin .* while one is open')
        self.rejects(retag(dump, 'ui', index_of(dump, 'ui', 'ClockBegin', ids), event='0010'), 'without ClockBegin')
        # A lost digit is a malformed record, never a smaller value.
        self.rejects(dump.replace(' 0040 0001\n', ' 0040 001\n', 1), 'records')
        self.rejects(dump.replace(' 000f 0001\n', ' 000f 0002\n', 1), 'PaintEnd has out-of-range')
        self.rejects(retag(dump, 'ui', index_of(dump, 'ui', 'PanelReady', ids), event='0010'), 'before the panel')
        # A dump that ends before the action's paint is not a settled wake.
        self.rejects(truncate(dump, 'ui', index_of(dump, 'ui', 'ActionAccepted', ids) + 1), "first action's paint")
        # A cold paint that shows one drive cannot be attributed.
        busy = index_of(dump, 'ui', 'BusyBegin', ids)
        one_drive = retag(retag(dump, 'ui', busy, event='0010'), 'ui', busy + 1, event='0010')
        self.rejects(one_drive, 'cold paint needs 2')

    def test_partial_dump_is_repeated_whole_once(self):
        dump = self.dumps['retry']
        lines = dump.splitlines()
        # The retry starts on its own line, after the cut one; the next whole
        # copy waits for the tenth pass after it.
        self.assertEqual((lines.count('wt begin 1'), lines.count('wt end')), (3, 2))
        nine = lines.index('wt pass 9')
        self.assertNotIn('wt begin 1', lines[lines.index('wt pass 0'):nine])
        self.assertEqual((lines[nine:].count('wt begin 1'), lines[-1]), (1, 'wt pass 10'))
        self.assertEqual(summarize(parse(dump, self.ids)), summarize(parse(self.dumps['cold-page'], self.ids)))
        # The parser takes the last whole copy, and a later copy whose begin was lost cannot swallow it.
        whole = self.dumps['cold-page']
        stale = retag(whole, 'ui', index_of(whole, 'ui', 'Destination', self.ids), event='0010')
        self.assertEqual(summarize(parse(stale + whole, self.ids)), summarize(parse(whole, self.ids)))
        orphan = whole + whole.split('wt begin 1', 1)[1]
        self.assertEqual(summarize(parse(orphan, self.ids)), summarize(parse(whole, self.ids)))

    def test_rust_ids_match_the_header(self):
        rust = {int(value, 16): name for name, value in re.findall(r'(\w+) = (0x[0-9a-f]+),', RUST.read_text())}
        self.assertEqual(rust, {key: name for key, name in self.ids.items() if key >= 0x40})

    def symbols(self, source, *flags):
        assembly = subprocess.run([*COMPILER, '-Os', '-S', *flags, '-I', self.scratch, '-I', NATIVE, source, '-o', '-'],
                                  cwd=ROOT, env=self.environment, check=True, capture_output=True, text=True).stdout
        return TRACE_SYMBOL.findall(assembly)

    def test_default_build_emits_no_trace_symbols(self):
        caller = self.scratch / 'off_caller.cpp'
        caller.write_text(OFF_CALLER)
        for source in (SOURCE, caller):
            with self.subTest(source=source.name):
                self.assertEqual(self.symbols(source), [])
        # Positive control: the same scan sees the trace build's symbols.
        self.assertTrue(self.symbols(SOURCE, '-DNEWT_A4_WAKE_TRACE=1'))


if __name__ == '__main__':
    unittest.main()
