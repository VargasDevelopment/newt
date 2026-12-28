"""Focused case selection must fail closed before any Cargo test runs."""
import contextlib
import importlib.util
import io
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch


ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'tools'))
SPEC = importlib.util.spec_from_file_location('hub_record_controls', ROOT / 'tools/hub-record-controls.py')
CONTROLS = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(CONTROLS)
FACTORIES = ('rule_controls', 'desk_controls', 'reading_controls', 'one_book_controls',
             'stats_controls', 'history_controls', 'manifest_controls', 'stay_controls')
CASE = 'desk::a_turn_sends_only_the_envelope_it_saved'
OTHER = 'one_book::another_case'


class SelectionTests(unittest.TestCase):
    def invoke(self, cases, *, source='first second third', assertion='caught'):
        calls = []
        stdout, stderr = io.StringIO(), io.StringIO()
        with tempfile.TemporaryDirectory() as directory, contextlib.ExitStack() as stack:
            def entries(rust):
                return [(rust / 'sample.rs', old, 'broken', ('hub_rules', case), 'caught')
                        for old, case in [('first', CASE), ('second', CASE), ('third', OTHER)]]

            def copy_tree(src, dest, **kwargs):
                dest.mkdir(parents=True)
                if dest.name == 'rust':
                    (dest / 'sample.rs').write_text(source)

            def run(command, **kwargs):
                calls.append(command)
                output = '' if '--exact' not in command else f'test {command[-3]} ... FAILED\n{assertion}'
                return subprocess.CompletedProcess(command, 0 if not output else 101, output, '')

            stack.enter_context(patch.object(CONTROLS, 'controls', entries))
            for factory in FACTORIES:
                stack.enter_context(patch.object(CONTROLS, factory, return_value=[]))
            copies = stack.enter_context(patch.object(CONTROLS.shutil, 'copytree', side_effect=copy_tree))
            stack.enter_context(patch.object(CONTROLS.shutil, 'copyfile'))
            stack.enter_context(patch.object(CONTROLS.hub_workspace, 'configure'))
            stack.enter_context(patch.object(CONTROLS.subprocess, 'run', side_effect=run))
            stack.enter_context(patch.object(sys, 'argv', ['hub-record-controls.py', 'unused', directory, *cases]))
            stack.enter_context(contextlib.redirect_stdout(stdout))
            stack.enter_context(contextlib.redirect_stderr(stderr))
            error = None
            try:
                CONTROLS.main()
            except (SystemExit, RuntimeError) as caught:
                error = caught
            return error, stdout.getvalue(), stderr.getvalue(), calls, copies.call_count

    def test_unknown_only_and_mixed_rejected_before_copy_or_tests(self):
        for cases in [('typo',), (CASE, 'typo'), ('typo', CASE), ('a_turn_sends_only_the_envelope_it_saved',)]:
            with self.subTest(cases=cases):
                error, out, err, calls, copies = self.invoke(cases)
                self.assertIsInstance(error, SystemExit)
                self.assertEqual(error.code, 2)
                self.assertIn('unknown control cases:', err)
                self.assertIn(f'known cases: {CASE}, {OTHER}', err)
                self.assertNotIn('PASS', out)
                self.assertEqual(calls, [])
                self.assertEqual(copies, 0)

    def test_exact_case_runs_all_its_controls_once(self):
        for cases in [(CASE,), (CASE, CASE)]:
            with self.subTest(cases=cases):
                error, out, _, calls, _ = self.invoke(cases)
                self.assertIsNone(error)
                self.assertIn('PASS: 2 controls', out)
                self.assertEqual(calls[0][-3:], ['-p', 'newt-core', '--lib'])
                self.assertNotIn('--features', calls[0])
                self.assertEqual(len(calls), 10)  # Eight clean harnesses, two mutations.
                self.assertTrue(all(command[-3:] == [CASE, '--', '--exact'] for command in calls[8:]))

    def test_no_selectors_runs_full_catalog(self):
        error, out, _, calls, _ = self.invoke([])
        self.assertIsNone(error)
        self.assertIn('PASS: 3 controls', out)
        self.assertEqual(len(calls), 11)

    def test_focused_selection_still_checks_unselected_anchors(self):
        for source in ['first second', 'first second third third']:
            with self.subTest(source=source):
                error, out, _, calls, _ = self.invoke([CASE], source=source)
                self.assertIsInstance(error, RuntimeError)
                self.assertIn('expected exactly one mutation anchor', str(error))
                self.assertEqual(calls, [])
                self.assertNotIn('PASS', out)

    def test_failure_must_match_assertion(self):
        error, out, _, _, _ = self.invoke([CASE], assertion='unrelated failure')
        self.assertIsInstance(error, SystemExit)
        self.assertIn('2 of 2 controls missed', str(error))
        self.assertNotIn('PASS', out)

    def test_real_catalog_rejects_unknown_and_mixed_before_source_access(self):
        with tempfile.TemporaryDirectory() as directory:
            for cases in [('typo',), (CASE, 'typo')]:
                with self.subTest(cases=cases):
                    result = subprocess.run([sys.executable, str(ROOT / 'tools/hub-record-controls.py'),
                                             str(Path(directory) / 'missing-hub'), directory, *cases],
                                            capture_output=True, text=True)
                    self.assertEqual(result.returncode, 2)
                    self.assertIn('unknown control cases: typo;', result.stderr)
                    self.assertIn(CASE, result.stderr)
                    self.assertNotIn('PASS', result.stdout)


if __name__ == '__main__':
    unittest.main()
