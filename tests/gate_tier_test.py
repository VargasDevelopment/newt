"""Gate tier and control ownership selection, against synthetic and real inputs."""
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / 'tools'))
import gate_plan
import gate_tier


class ControlSelectionTests(unittest.TestCase):
    """The local tier runs the controls of each test whose sources name a changed tests/ file."""
    A4_REPAINT = ('a4_touch_dead_period_test.py', 'a4_touch_preserved_target_test.py')
    A4_TOUCH_ONLY = ('a4_touch_only_acceptance_test.py', 'a4_touch_only_reader_app_test.py')

    def test_shared_inputs_select_the_tests_that_use_them(self):
        for changed, user in (('tests/heap_clear_idf/heap_memory_layout.h', 'heap_clear_test.py'),  # by its folder
                              ('tests/heap_clear_model.cpp', 'heap_clear_test.py')):  # by path
            with self.subTest(changed=changed):
                self.assertIn(user, gate_tier.changed_tests(gate_plan.ROOT, [changed]))

    def test_a_changed_file_no_test_names_selects_every_control(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / 'tests').mkdir()
            for name, text in (('a_test.py', 'import helper\n'), ('helper.py', "SOURCE = 'tests/shared.h'\n"),
                               ('shared.h', ''), ('orphan.h', '')):
                (root / 'tests' / name).write_text(text)
            self.assertEqual(gate_tier.changed_tests(root, ['tests/shared.h']), ('a_test.py',))  # through a module
            self.assertEqual(gate_tier.changed_tests(root, ['tests/a.cpp']), ('a_test.py',))  # named after its test
            for changed in (['tests/orphan.h'], ['tests/shared.h', 'tests/orphan.h']):
                with self.subTest(changed=changed):
                    self.assertIsNone(gate_tier.changed_tests(root, changed))

    def test_rust_roots_shared_helpers_and_unowned_inputs(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for name, text in {
                'rust/xml_input_gate.py': 'import common_helper\n',
                'rust/css_gate.py': 'import common_helper\n',
                'rust/common_helper.py': 'SHARED = ROOT / "rust/tests/shared.json"\n',
                'rust/tests/shared.json': '{}',
                'rust/tests/xml_input/mutations.json': '{}',
                'rust/tests/css/mutations.json': '{}',
                'rust/tests/unregistered/mutations.json': '{}',
                'rust-health/rust_health.py': '',
            }.items():
                path = root / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_text(text)
            self.assertEqual(gate_tier.changed_tests(root, ['rust/tests/xml_input/mutations.json']),
                             ('rust:xml_input',))
            self.assertEqual(gate_tier.changed_tests(root, ['rust/tests/css/mutations.json']), ('rust:css',))
            self.assertEqual(gate_tier.changed_tests(root, ['rust/tests/shared.json']), ('rust:css', 'rust:xml_input'))
            self.assertIsNone(gate_tier.changed_tests(root, ['rust/tests/unregistered/mutations.json']))
            self.assertEqual(gate_tier.changed_tests(root, ['rust-health/rust_health.py']), ('rust_health_test.py',))
            shared = gate_tier.changed_tests(root, ['rust/tests/inflate/run_support.py'])
            self.assertEqual({name for name in shared if name.startswith('rust:')},
                             {'rust:foundation', *('rust:' + name for name in gate_plan.ADAPTER_FAMILIES)})

    def test_each_full_only_suite_runs_for_its_product_source_but_not_unrelated_source(self):
        for family, sources in gate_plan.FULL_POSITIVE_SOURCES.items():
            source = sources[0] + ('/src/lib.rs' if family == 'reader_atlas' else '')
            with self.subTest(family=family):
                keys = set(gate_tier.changed_tests(gate_plan.ROOT, [source]))
                self.assertIn('rust-positive:' + family, keys)
                self.assertNotIn('rust:' + family, keys)
                phases = gate_plan.plan('linux', False, keys.__contains__)
                phase, = [p for p in phases if '--family=' + family in p.command]
                self.assertIn('--control-family=none', phase.command)
                unrelated = set(gate_tier.changed_tests(gate_plan.ROOT, ['rust/core/src/time_zone.rs']))
                self.assertFalse(any('--family=' + family in p.command
                    for p in gate_plan.plan('linux', False, unrelated.__contains__)))

    def test_a4_touch_control_owners(self):
        root = gate_plan.ROOT
        dead, preserved = self.A4_REPAINT
        acceptance, reader_app = self.A4_TOUCH_ONLY
        repaint = {dead, preserved}
        all_touch = repaint | {acceptance, reader_app}
        listed = subprocess.check_output(['git', 'ls-files', '--', *gate_tier.TEST_PATHS],
                                         cwd=root, text=True).splitlines()
        for path, expected in (
            (f'tests/{dead}', {dead}),
            (f'tests/{preserved}', {preserved}),
            ('tests/a4_touch_dead_period_support.py', repaint),
            ('rust/salamander/input/touch_dispatch.rs', repaint),
            ('rust/device-ui/src/reading_history/nav.rs', repaint),
            ('rust/device-ui/src/reading_history/books.rs', repaint),
            # The reader/app controls import the acceptance journeys and batch runner.
            (f'tests/{acceptance}', {acceptance, reader_app}),
            (f'tests/{reader_app}', {reader_app}),
            ('rust/system-ui/src/pager.rs', {acceptance}),
            ('rust/system-ui/src/lib.rs', {acceptance}),
            ('rust/core/src/quick_start_policy.rs', {acceptance}),
            ('rust/device-ui/src/home_clock.rs', {acceptance}),
            ('rust/reader-ui/src/overlay.rs', {reader_app}),
            ('rust/reader-ui/src/dispatch.rs', {reader_app}),
            ('rust/tiny-app/src/lib.rs', {reader_app}),
            ('rust/landing.py', all_touch),
            ('rust/portable-tests.txt', all_touch),
            ('rust/core/src/reading_history/books.rs', set()),
        ):
            with self.subTest(path=path):
                if expected and path.startswith('rust/'):
                    self.assertIn(path, listed)
                owners = gate_tier.changed_tests(root, [path])
                self.assertEqual(all_touch.intersection(owners), expected)
                if path in ('rust/landing.py', 'rust/portable-tests.txt'):
                    self.assertIn('rust:foundation', owners)

    def test_a4_battery_control_owners(self):
        root = gate_plan.ROOT
        script = 'a4_battery_test.py'
        production_paths = (
            'rust/core/src/a4_battery.rs',
            'rust/salamander/board/a4_battery.rs',
            'rust/salamander/board/native/hardware.cpp',
            'rust/salamander/board/native/hardware.h',
            'rust/salamander/board/native/a4_gauge.cpp',
            'rust/salamander/board/native/a4_peripherals.h',
            'rust/firmware/app_runtime/add_books_entry.rs',
        )
        fixture_paths = tuple(
            p.relative_to(root).as_posix()
            for p in sorted((root / 'tests/a4_battery').rglob('*'))
            if p.is_file()
        )
        self.assertTrue(fixture_paths)
        for path in (*production_paths, f'tests/{script}', *fixture_paths):
            with self.subTest(path=path):
                owners = gate_tier.changed_tests(root, [path])
                self.assertIsNotNone(owners, f'unowned input: {path}')
                self.assertIn(script, owners)
        # The battery's own files name no other suite, so they select no other's controls.
        for path in ('tests/a4_battery/a4_battery_controls.py', 'tests/a4_battery/core_test.rs'):
            with self.subTest(path=path):
                self.assertEqual(set(gate_tier.changed_tests(root, [path])) - {'gate_tier_test.py'}, {script})
        self.assertIn('a4_i2c_test.py', gate_tier.changed_tests(root, ['rust/salamander/board/native/a4_startup.h']))

    def test_a4_touch_shards_keep_each_selected_phase_once(self):
        root = gate_plan.ROOT
        scripts = self.A4_REPAINT + self.A4_TOUCH_ONLY
        _, reader_app = self.A4_TOUCH_ONLY
        for included in ('all', '', *scripts, ','.join(self.A4_REPAINT), ','.join(self.A4_TOUCH_ONLY)):
            with self.subTest(included=included):
                phases = [phase for index in range(7)
                          for phase in gate_plan.host_phases(root, 'linux', False, included, (index, 7))[0]
                          if phase.name.split()[0] in scripts]
                selected = scripts if included == 'all' else included.split(',')
                expected = [script + (' --negative-controls' if script in selected else '')
                            for script in scripts if script != reader_app or script in selected]
                self.assertCountEqual([phase.name for phase in phases], expected)
                for phase in phases:
                    self.assertIn(root / '.build/rust-preview/a4', phase.uses)
                if included == 'all':
                    quick = gate_plan.quick('linux', False)
                    self.assertCountEqual([phase for phase in quick if phase.name.split()[0] in scripts], phases)

    def test_large_epub_corpus_shards_keep_selected_controls(self):
        script = 'large_epub_corpus_test.py'
        owned_paths = (
            f'tests/{script}',
            'rust/tests/large_epub_corpus/corpus.rs',
            'tools/large_epub_corpus.py',
        )
        selections = ['all', '', *(
            ','.join(gate_tier.changed_tests(gate_plan.ROOT, [path])) for path in owned_paths
        )]
        for included in selections:
            with self.subTest(included=included):
                phases = [
                    phase for index in range(7)
                    for phase in gate_plan.host_phases(gate_plan.ROOT, 'linux', False, included, (index, 7))[0]
                    if any(Path(arg).name == script for arg in phase.command)
                ]
                cases = [phase for phase in phases if '--negative-controls' not in phase.command]
                self.assertEqual(len(cases), 1)
                self.assertEqual('--full' in cases[0].command, included == 'all')
                parts = [arg for phase in phases for arg in phase.command if arg.startswith('--part=')]
                self.assertCountEqual(parts, ['--part=1/2', '--part=2/2'] if included else [])
                self.assertEqual(len(phases), 1 + len(parts))

    def test_reading_state_fat_shards_keep_selected_controls(self):
        root = gate_plan.ROOT
        script = 'reading_state_fat_test.py'
        owners = gate_tier.changed_tests(root, ['rust/tests/fat_harness/reading_state_main.c'])
        self.assertEqual(owners, ('fat_sector_harness_test.py', script))
        for included in ('all', '', ','.join(owners)):
            with self.subTest(included=included):
                phases = [
                    phase.name for index in range(7)
                    for phase in gate_plan.host_phases(root, 'linux', False, included, (index, 7))[0]
                    if any(Path(arg).name == script for arg in phase.command)
                ]
                expected = [f'{script} --matrix-only']
                if included:
                    expected.append(f'{script} --controls-only')
                self.assertCountEqual(phases, expected)

    def test_installer_shards_cover_both_control_families_once(self):
        import installer_test as installer

        root = gate_plan.ROOT
        script = 'installer_test.py'
        owners = gate_tier.changed_tests(root, [f'tests/{script}'])
        self.assertIn(script, owners)
        cases = f'{script} --cases-only'
        controls = [f'{script} --controls-only --part={part}' for part in ('1/2', '2/2')]
        for included, expected in (('all', [cases, *controls]), (','.join(owners), [cases, *controls]),
                                   ('', [cases]), ('other_test.py', [cases])):
            with self.subTest(included=included):
                phases = [(index, phase) for index in range(7)
                          for phase in gate_plan.host_phases(root, 'linux', False, included, (index, 7))[0]
                          if phase.name.split()[0] == script]
                self.assertCountEqual([phase.name for _, phase in phases], expected)
                self.assertEqual(len({index for index, _ in phases}), len(expected))

        quick = [p for p in gate_plan.quick('linux', False) if p.name.split()[0] == script]
        self.assertCountEqual([p.name for p in quick], [cases, *controls])
        with patch.object(installer, 'BIN', root), patch.object(installer, 'run_controls') as run:
            for phase in quick:
                if '--controls-only' in phase.command:
                    installer.main(phase.command[3:])
            for index, family in enumerate((installer.CONTROLS, installer.BUNDLE_CONTROLS)):
                parts = [call.args[index] for call in run.call_args_list]
                self.assertCountEqual([row for part in parts for row in part], family.items())
                self.assertLessEqual(abs(len(parts[0]) - len(parts[1])), 1)

    def test_installer_rejects_ambiguous_or_unknown_parts(self):
        import installer_test as installer

        for flags in (['--part=1/2'], ['--cases-only', '--part=1/2'], ['--negative-controls', '--part=1/2'],
                      ['--controls-only', '--part=1/3'], ['--controls-only', '--part=1/2', '--part=2/2'],
                      ['--cases-only', '--controls-only']):
            with self.subTest(flags=flags), patch('sys.stderr'), self.assertRaises(SystemExit) as error:
                installer.main(flags)
            self.assertEqual(error.exception.code, 2)

    def test_a4_stats_shards_cover_all_controls_once(self):
        import a4_stats_touch_test as a4_stats

        root = gate_plan.ROOT
        script = 'a4_stats_touch_test.py'
        owners = gate_tier.changed_tests(root, ['tests/stats_content_id.py'])
        self.assertIn(script, owners)
        cases = f'{script} --cases-only'
        controls = [f'{script} --controls-only --part={part}' for part in ('1/2', '2/2')]
        for included, expected in (('all', [cases, *controls]), (','.join(owners), [cases, *controls]),
                                   ('', [cases]), ('other_test.py', [cases])):
            with self.subTest(included=included):
                phases = [(index, phase) for index in range(7)
                          for phase in gate_plan.host_phases(root, 'linux', False, included, (index, 7))[0]
                          if phase.name.split()[0] == script]
                self.assertCountEqual([phase.name for _, phase in phases], expected)

        quick = [p for p in gate_plan.quick('linux', False) if p.name.split()[0] == script]
        self.assertCountEqual([p.name for p in quick], [cases, *controls])
        with patch.object(a4_stats, 'run_controls') as run:
            for phase in quick:
                if '--controls-only' in phase.command:
                    a4_stats.main(phase.command[3:])
            prefixes = [call.args[0] for call in run.call_args_list]
            self.assertEqual(prefixes.count(True), 1)
            selected = [name for call in run.call_args_list for name in call.args[1]]
            expected_names = [name for name, *_ in a4_stats.STATS_CONTROLS]
            self.assertEqual(len(set(expected_names)), len(expected_names))
            self.assertCountEqual(selected, expected_names)

        for flags in (['--part=1/2'], ['--cases-only', '--part=1/2'], ['--negative-controls', '--part=1/2'],
                      ['--controls-only', '--part=1/3'], ['--controls-only', '--part=1/2', '--part=2/2'],
                      ['--cases-only', '--controls-only']):
            with self.subTest(flags=flags), patch('sys.stderr'), self.assertRaises(SystemExit) as error:
                a4_stats.main(flags)
            self.assertEqual(error.exception.code, 2)

    def test_a4_wifi_keyboard_shards_cover_all_controls_once(self):
        import a4_wifi_keyboard_test as wifi_kbd

        root = gate_plan.ROOT
        script = 'a4_wifi_keyboard_test.py'
        owners = gate_tier.changed_tests(root, ['tests/a4_wifi_keyboard_test.py'])
        self.assertIn(script, owners)
        cases = f'{script} --cases-only'
        controls = [f'{script} --controls-only --part={part}' for part in ('1/2', '2/2')]
        for included, expected in (('all', [cases, *controls]), (','.join(owners), [cases, *controls]),
                                   ('', [cases]), ('other_test.py', [cases])):
            with self.subTest(included=included):
                phases = [(index, phase) for index in range(7)
                          for phase in gate_plan.host_phases(root, 'linux', False, included, (index, 7))[0]
                          if phase.name.split()[0] == script]
                self.assertCountEqual([phase.name for _, phase in phases], expected)

        quick = [p for p in gate_plan.quick('linux', False) if p.name.split()[0] == script]
        self.assertCountEqual([p.name for p in quick], [cases, *controls])
        with patch.object(wifi_kbd, 'run_controls') as run:
            for phase in quick:
                if '--controls-only' in phase.command:
                    wifi_kbd.main(phase.command[3:])
            parts = [call.args[0] for call in run.call_args_list]
            self.assertEqual(parts, ['1/2', '2/2'])

        for flags in (['--part=1/2'], ['--cases-only', '--part=1/2'], ['--negative-controls', '--part=1/2'],
                      ['--controls-only', '--part=1/3'], ['--controls-only', '--part=1/2', '--part=2/2'],
                      ['--cases-only', '--controls-only']):
            with self.subTest(flags=flags), patch('sys.stderr'), self.assertRaises(SystemExit) as error:
                wifi_kbd.main(flags)
            self.assertEqual(error.exception.code, 2)

    def test_a4_add_books_shards_cover_all_controls_once(self):
        import a4_add_books_touch_test as add_books

        root = gate_plan.ROOT
        script = 'a4_add_books_touch_test.py'
        owners = gate_tier.changed_tests(root, ['tests/a4_add_books_touch_test.py'])
        self.assertIn(script, owners)
        cases = f'{script} --cases-only'
        controls = [f'{script} --controls-only --part={part}' for part in ('1/2', '2/2')]
        for included, expected in (('all', [cases, *controls]), (','.join(owners), [cases, *controls]),
                                   ('', [cases]), ('other_test.py', [cases])):
            with self.subTest(included=included):
                phases = [(index, phase) for index in range(7)
                          for phase in gate_plan.host_phases(root, 'linux', False, included, (index, 7))[0]
                          if phase.name.split()[0] == script]
                self.assertCountEqual([phase.name for _, phase in phases], expected)

        quick = [p for p in gate_plan.quick('linux', False) if p.name.split()[0] == script]
        self.assertCountEqual([p.name for p in quick], [cases, *controls])
        with patch.object(add_books, 'run_controls') as run:
            for phase in quick:
                if '--controls-only' in phase.command:
                    add_books.main(phase.command[3:])
            parts = [call.args[0] for call in run.call_args_list]
            self.assertEqual(parts, ['1/2', '2/2'])

        for flags in (['--part=1/2'], ['--cases-only', '--part=1/2'], ['--negative-controls', '--part=1/2'],
                      ['--controls-only', '--part=1/3'], ['--controls-only', '--part=1/2', '--part=2/2'],
                      ['--cases-only', '--controls-only']):
            with self.subTest(flags=flags), patch('sys.stderr'), self.assertRaises(SystemExit) as error:
                add_books.main(flags)
            self.assertEqual(error.exception.code, 2)

    def test_a4_clock_update_shards_cover_all_controls_once(self):
        import a4_clock_update_test as clock_update

        root = gate_plan.ROOT
        script = 'a4_clock_update_test.py'
        owners = gate_tier.changed_tests(root, ['tests/a4_clock_update_test.py'])
        self.assertIn(script, owners)
        cases = f'{script} --cases-only'
        controls = [f'{script} --controls-only --part={part}' for part in ('1/2', '2/2')]
        for included, expected in (('all', [cases, *controls]), (','.join(owners), [cases, *controls]),
                                   ('', [cases]), ('other_test.py', [cases])):
            with self.subTest(included=included):
                phases = [(index, phase) for index in range(7)
                          for phase in gate_plan.host_phases(root, 'linux', False, included, (index, 7))[0]
                          if phase.name.split()[0] == script]
                self.assertCountEqual([phase.name for _, phase in phases], expected)

        quick = [p for p in gate_plan.quick('linux', False) if p.name.split()[0] == script]
        self.assertCountEqual([p.name for p in quick], [cases, *controls])
        with patch.object(clock_update, 'run_controls') as run:
            for phase in quick:
                if '--controls-only' in phase.command:
                    clock_update.main(phase.command[3:])
            parts = [call.args[0] for call in run.call_args_list]
            self.assertEqual(parts, ['1/2', '2/2'])

        for flags in (['--part=1/2'], ['--cases-only', '--part=1/2'], ['--negative-controls', '--part=1/2'],
                      ['--controls-only', '--part=1/3'], ['--controls-only', '--part=1/2', '--part=2/2'],
                      ['--cases-only', '--controls-only']):
            with self.subTest(flags=flags), patch('sys.stderr'), self.assertRaises(SystemExit) as error:
                clock_update.main(flags)
            self.assertEqual(error.exception.code, 2)

    def test_slot_vector_shards_match_standalone_selection(self):
        import slot_vectors_test as slots

        script = 'slot_vectors_test.py'
        self.assertEqual(len(set(slots.CONTROLS)), 32)
        for included in ('all', '', script, 'other_test.py'):
            with self.subTest(included=included), patch.dict(os.environ, {gate_tier.CONTROLS: included}):
                selected = included in ('all', script)
                expected = slots.CONTROLS if selected else ()
                self.assertEqual(slots.selection([]), (True, expected))
                self.assertEqual(slots.selection(['--controls-only']), (False, slots.CONTROLS))
                phases = [phase for index in range(7)
                          for phase in gate_plan.host_phases(gate_plan.ROOT, 'linux', False, included, (index, 7))[0]
                          if phase.name.split()[0] == script]
                runs = [slots.selection(phase.command[3:]) for phase in phases]
                self.assertEqual(runs.count((True, ())), 1)
                parts = [rows for cases, rows in runs if not cases]
                self.assertCountEqual([len(rows) for rows in parts], [11, 11, 10] if selected else [])
                self.assertCountEqual([row for rows in parts for row in rows], expected)

    def test_slot_vector_flags_reject_ambiguous_or_unknown_parts(self):
        import slot_vectors_test as slots

        for flags in (['--cases-only', '--controls-only'], ['--part=1/3'], ['--cases-only', '--part=1/3'],
                      ['--controls-only', '--part=0/3'], ['--controls-only', '--part=1/2'],
                      ['--controls-only', '--part=1/3', '--part=2/3'], ['--controls-only', '--controls-only'],
                      ['--cases-only', '--cases-only'], ['--controls']):
            with self.subTest(flags=flags), patch('sys.stderr'), self.assertRaises(SystemExit):
                slots.selection(flags)

    def test_preview_reader_save_timeout_shards_keep_selected_controls(self):
        root = gate_plan.ROOT
        script = 'preview_reader_save_timeout_test.py'
        for included in ('all', '', script):
            with self.subTest(included=included):
                phases = [
                    phase.name for index in range(7)
                    for phase in gate_plan.host_phases(root, 'linux', False, included, (index, 7))[0]
                    if any(Path(arg).name == script for arg in phase.command)
                ]
                expected = [f'{script} --cases-only']
                if included:
                    expected.extend(f'{script} --controls-only --part={part}' for part in ('1/2', '2/2'))
                self.assertCountEqual(phases, expected)

        sys.path.insert(0, str(root / 'tests'))
        import preview_reader_save_timeout_test as save_timeout
        parts = save_timeout.CONTROL_PARTS
        self.assertEqual(tuple(parts), ('1/2', '2/2'))
        part_edits = {name: {row[1] for row in rows} for name, rows in parts.items()}
        self.assertFalse(part_edits['1/2'] & part_edits['2/2'])
        labels = [row[2] for rows in parts.values() for row in rows]
        self.assertEqual(len(labels), 9)
        self.assertEqual(len(set(labels)), 9)
        for part, want_builds, want_cases in ((None, 6, 9), ('1/2', 3, 4), ('2/2', 3, 5)):
            built, ran = [], []
            def fake_control(edits, optimize=True):
                self.assertFalse(optimize)
                built.append(tuple(edits))
                return Path(f'/fake/{len(built)}')
            def fake_case(binary):
                ran.append(binary)
                return 'cold boot did not start on Home; Books could not switch'
            patched_parts = {
                name: tuple((fake_case, edit, label, req) for _, edit, label, req in rows)
                for name, rows in parts.items()
            }
            with (
                patch.object(save_timeout, 'CONTROL_PARTS', patched_parts),
                patch.object(save_timeout.rust_preview, 'control', side_effect=fake_control),
            ):
                save_timeout.run_controls(part)
            self.assertEqual(len(built), want_builds)
            self.assertEqual(len(ran), want_cases)

    def test_preview_reader_finish_shards_keep_selected_controls(self):
        root = gate_plan.ROOT
        script = 'preview_reader_finish_test.py'
        for included in ('all', '', script):
            with self.subTest(included=included):
                phases = [
                    phase.name for index in range(7)
                    for phase in gate_plan.host_phases(root, 'linux', False, included, (index, 7))[0]
                    if any(Path(arg).name == script for arg in phase.command)
                ]
                expected = [f'{script} --cases-only']
                if included:
                    expected.extend(f'{script} --controls-only --part={part}' for part in ('1/2', '2/2'))
                self.assertCountEqual(phases, expected)

        sys.path.insert(0, str(root / 'tests'))
        import preview_reader_finish_test as finish_test
        parts = finish_test.CONTROL_PARTS
        self.assertEqual(tuple(parts), ('1/2', '2/2'))
        part_edits = {name: {(row[1], row[2], row[3]) for row in rows} for name, rows in parts.items()}
        self.assertFalse(part_edits['1/2'] & part_edits['2/2'])
        self.assertEqual(len(finish_test.CONTROLS), 14)
        for part, want_builds, want_cases in ((None, 14, 15), ('1/2', 7, 7), ('2/2', 7, 8)):
            built, ran = [], []
            def fake_control(edits):
                built.append(tuple(edits))
                return Path(f'/fake/{len(built)}')
            def fake_case(binary):
                ran.append(binary)
                return 'mutation noticed'
            def fake_witness(binary):
                ran.append(binary)
                # Witness build precedes the mutated build for this case.
                return None if built[-1][0][2].endswith('let finish = mark == StatsMark::Finished;') else 'mutation noticed'
            patched_parts = {
                name: tuple(
                    (fake_witness
                     if case is finish_test.last_page_fast_open_preserves_requested_mark else fake_case,
                     src, old, new)
                    for case, src, old, new in rows
                )
                for name, rows in parts.items()
            }
            with (
                patch.object(finish_test, 'CONTROL_PARTS', patched_parts),
                patch.object(finish_test, 'CONTROLS', tuple(row for rows in patched_parts.values() for row in rows)),
                patch.object(finish_test, 'last_page_fast_open_preserves_requested_mark', fake_witness),
                patch.object(finish_test.rust_preview, 'control', side_effect=fake_control),
            ):
                finish_test.run_controls(part)
            self.assertEqual(len(built), want_builds)
            self.assertEqual(len(ran), want_cases)

    def test_foundation_shards_keep_each_selected_campaign_once(self):
        root = gate_plan.ROOT
        owners = gate_tier.changed_tests(root, ['rust/tests/stats_controls.py'])
        self.assertIn('rust:foundation', owners)
        for included in ('all', '', ','.join(owners)):
            with self.subTest(included=included):
                campaigns = [
                    arg.removeprefix('--foundation-controls=')
                    for index in range(7)
                    for phase in gate_plan.host_phases(root, 'linux', False, included, (index, 7))[0]
                    for arg in phase.command if arg.startswith('--foundation-controls=')
                ]
                self.assertCountEqual(campaigns, gate_plan.FOUNDATION_CAMPAIGNS.keys() if included else ())

    def test_real_rust_packets_are_path_owned(self):
        root = gate_plan.ROOT
        for path, owners in (
            ('rust/tests/xml_input/mutations.json', ('rust:xml_input',)),
            ('rust/tests/reader_atlas/gate.py', ('rust:reader_atlas',)),
            ('rust/phased-reader/host/fixtures.py', ()),
            ('rust/tests/slot_vectors/vectors.rs', ('slot_vectors_test.py',)),
            ('rust/tests/app_store/record.rs', ('app_store_test.py',)),
            ('rust/tests/dev_put/lease.rs', ('dev_put_test.py',)),
            ('rust/tests/dev_sd_maint/maint.rs', ('dev_sd_maint_test.py',)),
            ('rust/core/src/dev_sd_maint.rs', ('dev_sd_maint_test.py',)),
            ('rust/core/src/dev_sd_maint/policy.rs', ('dev_sd_maint_test.py',)),
            ('rust/tests/stats_sync/world.rs', ('stats_sync_test.py',)),
            ('rust/tests/crosspoint-2.1/genuine-1.jsonl', ('crosspoint_import_test.py',)),
            ('rust/tests/large_epub_corpus/corpus.rs', ('large_epub_corpus_test.py',)),
            ('rust/tests/producer_fill_policy/host.rs', ('producer_fill_policy_test.py',)),
            ('rust/tests/reader_short_turn/host.rs', ('reader_recovery_test.py',)),
            ('rust/tests/reader_startup/startup.rs', ('reader_startup_test.py',)),
            ('rust/tests/reader_startup/flash.rs', ('reader_recovery_test.py', 'reader_startup_test.py')),
            ('rust/tests/reader_action_storage/host.rs', ('reader_recovery_test.py',)),
            ('rust/tests/salamander_board_leaves/board_leaves.rs', ('salamander_board_leaves_test.py',)),
            ('rust/tests/salamander_board_leaves/sha256_leaves.rs', ('salamander_board_leaves_test.py',)),
            ('rust/tests/salamander_board_leaves/wifi_memory_leaves.rs', ('salamander_board_leaves_test.py',)),
            ('rust/tests/salamander_board_leaves/wifi_station_leaves.rs', ('salamander_board_leaves_test.py',)),
            ('rust/tests/salamander_board_leaves/wifi_station_fixture.rs', ('salamander_board_leaves_test.py',)),
            ('rust/tests/salamander_update_https/update_https_leaves.rs', ('salamander_update_https_test.py',)),
            ('rust/tests/reader_checkpoint/board_fake.c', (
                'producer_fill_policy_test.py', 'reader_recovery_test.py',
                'reader_startup_test.py', 'salamander_board_leaves_test.py', 'salamander_update_https_test.py')),
            ('rust/tests/reader_statistics/board_fake.c', (
                'reader_recovery_test.py', 'reader_startup_test.py',
                'salamander_board_leaves_test.py', 'salamander_update_https_test.py')),
            ('tools/large_epub_corpus.py', ('large_epub_corpus_test.py',)),
            ('reader-work-baseline.json', ('preview_reader_work_full_test.py',)),
            ('rust/tests/sd_reading_state/fixtures.rs', ('rust:foundation',)),
            ('rust/tests/family_dispatch_test.py', tuple(sorted({
                'family_dispatch_test.py', 'rust:foundation',
                *('rust:' + family for family in gate_plan.ADAPTER_FAMILIES)}))),
        ):
            with self.subTest(path=path):
                self.assertTrue((root / path).is_file())
                self.assertEqual(gate_tier.changed_tests(root, [path]), owners)
        # Equal basenames in other packets must not connect their owners.
        for packet in ('css', 'xml_session', 'package_parsers'):
            path = 'rust/tests/' + packet + '/mutations.json'
            self.assertTrue((root / path).is_file())
            self.assertNotIn('rust:xml_input', gate_tier.changed_tests(root, [path]))
        self.assertEqual(gate_tier.changed_tests(root, ['rust/tests/xml_input/deleted.json']),
                         ('rust:xml_input',))
        self.assertEqual(gate_tier.changed_tests(root, ['rust/tests/slot_vectors/deleted.rs']),
                         ('slot_vectors_test.py',))
        listed = subprocess.check_output(['git', 'ls-files', '--', *gate_tier.TEST_PATHS],
                                         cwd=root, text=True).splitlines()
        self.assertNotIn('rust/phased-reader/host/fixtures.py', listed)
        self.assertIn('rust/check.py', listed)
        self.assertIn('tools/large_epub_corpus.py', listed)
        self.assertIn('reader-work-baseline.json', listed)

    def test_real_shared_validator_dependencies_plan_every_foundation_campaign(self):
        def require_shared_walk():
            for name in ('prefix_validation.py', 'persistence_protocol_validation.py',
                         'external_progress_validation.py'):
                selected = set(gate_tier.changed_tests(gate_plan.ROOT, ['rust/tests/' + name]))
                self.assertIn('rust:foundation', selected)
                self.assertTrue({'rust:' + family for family in
                    ('foundation', *gate_plan.ADAPTER_FAMILIES)} <= selected)
                planned = [arg.removeprefix('--foundation-controls=') for phase in
                           gate_plan.plan('linux', False, selected.__contains__)
                           for arg in phase.command if arg.startswith('--foundation-controls=')]
                self.assertCountEqual(planned, gate_plan.FOUNDATION_CAMPAIGNS.keys())
        require_shared_walk()
        # Without shared walk roots, incidental owners still match, hiding the
        # missing foundation campaigns from the unowned-input fallback.
        with patch.object(gate_tier, 'SHARED_INPUTS', ()), \
                self.assertRaisesRegex(AssertionError, 'rust:foundation'):
            require_shared_walk()

    def test_full_only_source_owners_cover_real_module_and_include_children(self):
        import importlib.util
        import rust_gate_families as families
        spec = importlib.util.spec_from_file_location('owner_rust_source',
                                                     gate_plan.ROOT / 'rust-health/rust_source.py')
        source = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(source)
        def assert_children_owned():
            root = gate_plan.ROOT
            for family, roots in families.FULL_POSITIVE_SOURCES.items():
                pending = [p for name in roots for p in
                    ((root / name).rglob('*.rs') if (root / name).is_dir() else [root / name])]
                reached = set()
                while pending:
                    path = pending.pop()
                    if path in reached:
                        continue
                    reached.add(path)
                    self.assertIn('rust-positive:' + family,
                                  families.positive_owners(path.relative_to(root).as_posix()),
                                  path.relative_to(root).as_posix())
                    text = path.read_text();code, _ = source.lex(text)
                    pending.extend(child for child, _ in source.module_declarations(path, text, code, []))
                    for match in re.finditer(r'\binclude!\s*\(', code):
                        literal = re.match(r'\s*"([^"]+)"', text[match.end():])
                        if literal:
                            pending.append(path.parent / literal[1])
        assert_children_owned()
        original = families.FULL_POSITIVE_SOURCES['epub_admission']
        with patch.dict(families.FULL_POSITIVE_SOURCES, epub_admission=tuple(
                p for p in original if not p.endswith('canonical_semantic.rs'))), \
                self.assertRaisesRegex(AssertionError, 'canonical_semantic'):
            assert_children_owned()

    def test_rust_control_discovery_avoids_broad_product_globs(self):
        calls = []
        def git(command, **kwargs):
            calls.append(command)
            return type('Result', (), {'returncode': 0, 'stdout': 'base\n' if command[1] == 'merge-base' else ''})()
        with patch.object(gate_tier.subprocess, 'run', side_effect=git):
            self.assertEqual(gate_tier.controls('local', gate_plan.ROOT), '')
        for command in calls[1:]:
            paths = command[command.index('--') + 1:]
            self.assertIn('rust/tests', paths)
            self.assertIn(':(glob)rust/*.py', paths)
            self.assertNotIn('rust/*.py', paths)
            self.assertIn('rust-health', paths)
            self.assertIn('tools/large_epub_corpus.py', paths)
            self.assertNotIn('rust', paths)
            self.assertFalse(any('*.rs' in path for path in paths))



if __name__ == '__main__':
    unittest.main()
