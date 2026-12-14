#!/usr/bin/env python3
"""rust_preview.control() under gate phases that run at once.

Two phases may ask for the same control (the same edits) at the same time.
Each call gets a folder of its own that no other call touches, removed when
its process exits; a killed phase's folders go once its pid is gone. A fake
linker stands in for rustc, so this takes about a second.
"""
import argparse
import importlib.util
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import threading
import unittest
from unittest import mock

ROOT = Path(__file__).resolve().parents[1]
parser = argparse.ArgumentParser()
parser.add_argument('--tool', type=Path, default=ROOT / 'tools/rust_preview.py')
parser.add_argument('--single', help='run one test (a negative control)')
parser.add_argument('--negative-controls', action='store_true')
args, _ = parser.parse_known_args()
sys.path[:0] = [str(ROOT / 'tools'), str(ROOT / 'tests')]
spec = importlib.util.spec_from_file_location('rust_preview_under_test', args.tool)
rust_preview = importlib.util.module_from_spec(spec)
spec.loader.exec_module(rust_preview)
from preview_control_anchors import check_preview_control_anchors

EDIT = [('reader.rs', 'fn timed_out() -> bool { true }', 'fn timed_out() -> bool { false }')]
# Links an executable that prints this link's own token. With FAKE_MEET set,
# each link waits until that many links have started, so callers really are
# inside the link together.
LINKER = '''import os, sys, time, uuid
program = sys.argv[sys.argv.index('-o') + 1]
log = os.environ['FAKE_LINKS']
with open(log, 'a') as stream:
    stream.write(program + '\\n')
meet = int(os.environ.get('FAKE_MEET', '0'))
deadline = time.monotonic() + 5
while meet and len(open(log).read().splitlines()) < meet:
    if time.monotonic() > deadline:
        sys.exit('the other link never started')
    time.sleep(0.01)
with open(program, 'w') as out:
    out.write('#!/bin/sh\\necho %s\\n' % uuid.uuid4().hex)
os.chmod(program, 0o755)
'''


def run(program):
    return subprocess.run([str(program)], capture_output=True, text=True, check=True, timeout=10).stdout


class ControlTests(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory(prefix='rust-preview-control-')
        self.addCleanup(scratch.cleanup)
        self.scratch = Path(scratch.name)
        work = self.scratch / 'rust-preview'
        (work / 'source').mkdir(parents=True)
        (work / 'source/reader.rs').write_text('fn timed_out() -> bool { true }\n')
        (work / 'host.rs').write_text(f'include!("{work / "source/reader.rs"}");\n')
        linker = self.scratch / 'linker.py'
        linker.write_text(LINKER)
        self.links = self.scratch / 'links.txt'
        self.links.touch()
        self.link = work / 'link.json'
        self.link.write_text(json.dumps({
            'command': [sys.executable, '-B', str(linker), '-Copt-level=1'],
            'environment': {'FAKE_LINKS': str(self.links)}}))
        patcher = mock.patch.object(rust_preview, 'WORK', work)
        patcher.start()
        self.addCleanup(patcher.stop)
        patcher = mock.patch.object(rust_preview, 'LINK', self.link)
        patcher.start()
        self.addCleanup(patcher.stop)
        self.controls = work / 'controls'

    def meet(self, count):
        link = json.loads(self.link.read_text())
        link['environment']['FAKE_MEET'] = str(count)
        self.link.write_text(json.dumps(link))

    def test_two_callers_inside_the_same_link_both_keep_their_binary(self):
        self.meet(2)
        programs, errors = [], []

        def call():
            try:
                programs.append(rust_preview.control(EDIT, optimize=False))
            except Exception as error:  # surfaced below, not lost in the thread
                errors.append(error)

        threads = [threading.Thread(target=call) for _ in range(2)]
        for thread in threads:
            thread.start()
        for thread in threads:
            thread.join(20)
        self.assertEqual(errors, [])
        self.assertEqual(len(set(programs)), 2, 'two callers shared one control folder')
        self.assertEqual(len({run(program) for program in programs}), 2)

    def test_a_kept_path_still_runs_its_own_control_while_another_builds(self):
        first = rust_preview.control(EDIT, optimize=False)
        token = run(first)
        second = rust_preview.control(EDIT, optimize=False)
        self.assertEqual(run(first), token, "another call replaced or removed this caller's control")
        self.assertNotEqual(run(second), token)

    def test_dependency_batch_reuses_a_target_and_restores_sources(self):
        source = self.scratch / 'rust/probe.rs'
        source.parent.mkdir()
        source.write_text('first second')
        observed = []

        def inspect_build(*_, manifest):
            text = (manifest.parent / source.name).read_text()
            observed.append((manifest.parent.parent, text))
            if 'fail' in text:
                raise RuntimeError('compiler failed')

        with (
            mock.patch.object(rust_preview, 'ROOT', self.scratch),
            mock.patch.object(rust_preview.host_build, 'Build') as builder,
        ):
            compiler = builder.return_value
            compiler.environment.return_value = {}
            compiler.dependencies.side_effect = inspect_build
            with self.assertRaisesRegex(RuntimeError, 'end the batch'):
                with rust_preview.dependency_control_batch() as build:
                    first = build([], dependencies=[('probe.rs', 'first', 'changed')])
                    workspace = observed[0][0]
                    probe = workspace / 'rust/probe.rs'
                    self.assertEqual(probe.read_text(), 'first second')
                    with self.assertRaisesRegex(RuntimeError, 'compiler failed'):
                        build([], dependencies=[('probe.rs', 'first', 'fail')])
                    with self.assertRaisesRegex(ValueError, 'exactly once'):
                        build([], dependencies=[('probe.rs', 'first', 'changed'),
                                                ('probe.rs', 'missing', 'changed')])
                    self.assertEqual(probe.read_text(), 'first second')
                    second = build([], dependencies=[('probe.rs', 'second', 'changed')])
                    independent = rust_preview.control(
                        [], dependencies=[('probe.rs', 'first', 'ordinary')])
                    self.assertEqual(observed, [(workspace, 'changed second'),
                                                (workspace, 'fail second'),
                                                (workspace, 'first changed'),
                                                (independent.parent, 'ordinary second')])
                    self.assertEqual([call.args[0] for call in builder.call_args_list],
                                     [workspace] * 4 + [independent.parent])
                    self.assertNotEqual(first, second)
                    self.assertNotEqual(workspace, independent.parent)
                    self.assertEqual(source.read_text(), 'first second')
                    raise RuntimeError('end the batch')
            self.assertFalse(workspace.exists())
            self.assertTrue(first.is_file())

    def test_the_sweep_removes_a_dead_owners_folder_and_keeps_a_live_one(self):
        self.controls.mkdir()
        child = subprocess.Popen([sys.executable, '-c', 'pass'])
        child.wait()
        dead = self.controls / f'0123abcd-{child.pid}-x'
        live = self.controls / f'0123abcd-{os.getpid()}-y'
        for folder in (dead, live):
            (folder / 'source').mkdir(parents=True)
        rust_preview.sweep_controls(self.controls)
        self.assertFalse(dead.exists())
        self.assertTrue(live.exists(), "the sweep removed a live owner's control")

    def test_a_finished_process_leaves_no_control_behind(self):
        script = (f'import sys; sys.path.insert(0, {str(ROOT / "tools")!r})\n'
                  'import importlib.util\nfrom pathlib import Path\n'
                  f'spec = importlib.util.spec_from_file_location("tool", {str(args.tool)!r})\n'
                  'tool = importlib.util.module_from_spec(spec); spec.loader.exec_module(tool)\n'
                  f'tool.WORK, tool.LINK = Path({str(rust_preview.WORK)!r}), Path({str(self.link)!r})\n'
                  f'assert tool.control({EDIT!r}, optimize=False).is_file()\n')
        subprocess.run([sys.executable, '-B', '-c', script], check=True, timeout=30)
        self.assertEqual(list(self.controls.iterdir()), [])

    def _anchor_repo(self, name):
        repo = self.scratch / name
        (repo / 'rust/firmware').mkdir(parents=True)
        (repo / 'rust/core/src').mkdir(parents=True)
        (repo / 'tests').mkdir(parents=True)
        (repo / 'rust/firmware/session.rs').write_text('let a = 1;\nlet dup = 2;\nlet dup = 2;\n')
        (repo / 'rust/core/src/dep.rs').write_text('fn keep() -> bool { true }\n')
        return repo

    def test_all_preview_control_anchors_match_once(self):
        checked, failures = check_preview_control_anchors(ROOT)
        self.assertGreater(checked, 500, 'expected all preview control anchors under tests/')
        self.assertEqual(failures, [], 'stale preview control anchors:\n' + '\n'.join(failures))

    def test_anchor_checker_catches_drift(self):
        repo = self._anchor_repo('anchor-drift')
        (repo / 'tests/preview_sample_test.py').write_text(
            'import rust_preview\n'
            'def fn_a(): pass\n'
            'def fn_b(): pass\n'
            'ROWS = ((fn_a, "session.rs", "let a = 1;", "let a = 0;"),\n'
            '        (fn_b, "other.rs", "unused", "unused"))\n'
            'def run(flag):\n'
            '    rust_preview.control([("session.rs", "let a = 1;", "let a = 0;")])\n'
            '    rust_preview.control([("session.rs", "let a = 1;", "let a = 0;")] if flag\n'
            '                         else [("session.rs", "let a = 1;", "let a = 2;")])\n'
            '    rust_preview.control([], dependencies=[("core/src/dep.rs", "fn keep() -> bool { true }", "fn keep() -> bool { false }")])\n'
            '    for fn, src, old, new in ROWS:\n'
            '        if fn is fn_a:\n'
            '            rust_preview.control([(src, old, new)])\n'
        )
        checked, failures = check_preview_control_anchors(repo)
        self.assertEqual(checked, 3)
        self.assertEqual(failures, [])

        # Missing anchor, duplicate anchor, missing file, stale dependency, and sequential conflict.
        (repo / 'tests/preview_broken_test.py').write_text(
            'import rust_preview\n'
            'def run():\n'
            '    rust_preview.control([("session.rs", "self.release_failed |= !(pages && receipt);", "")])\n'
            '    rust_preview.control([("session.rs", "let dup = 2;", "")])\n'
            '    rust_preview.control([("gone.rs", "anything", "")])\n'
            '    rust_preview.control([], dependencies=[("core/src/dep.rs", "missing_dep_anchor", "")])\n'
            '    rust_preview.control([("session.rs", "let a = 1;", "let b = 1;"),\n'
            '                          ("session.rs", "let a = 1;", "let c = 1;")])\n'
        )
        _, failures = check_preview_control_anchors(repo)
        joined = '\n'.join(failures)
        self.assertEqual(len(failures), 5, joined)
        self.assertIn('expected 1 match, found 0', joined)
        self.assertIn('expected 1 match, found 2', joined)
        self.assertIn('gone.rs: missing target file', joined)
        self.assertIn('missing_dep_anchor', joined)

    def test_anchor_checker_resolves_cross_file_wrappers_partials_and_varargs(self):
        repo = self._anchor_repo('anchor-wrappers')
        (repo / 'tests/preview_base_test.py').write_text(
            'import rust_preview\n'
            'def control(edits, *, dependencies=()):\n'
            '    return rust_preview.control(edits, dependencies=dependencies)\n'
            'def bound_control(binary, *, edits=(), dependencies=(), build_control=rust_preview.control):\n'
            '    return build_control(edits, dependencies=dependencies)\n'
            'def check_controls(*controls):\n'
            '    for edits in controls:\n'
            '        rust_preview.control(edits)\n'
            'if __name__ == "__main__":\n'
            '    bound_control(None, edits=[("session.rs", "let a = 1;", "let a = 0;")])\n'
            '    bound_control(None, edits=[("session.rs", "stale_bound_default", "")])\n'
        )
        (repo / 'tests/preview_caller_test.py').write_text(
            'from functools import partial\n'
            'import rust_preview\n'
            'from preview_base_test import bound_control, check_controls, control\n'
            'def run_via_partial(binary, check, build_control):\n'
            '    check(edits=[("session.rs", "stale_partial_anchor", "")])\n'
            '    build_control([], dependencies=[("core/src/dep.rs", "stale_batch_helper", "")])\n'
            'def main():\n'
            '    control([("session.rs", "stale_imported_wrapper", "")])\n'
            '    check_controls([("session.rs", "let a = 1;", "let a = 0;")],\n'
            '                   [("session.rs", "stale_vararg_anchor", "")])\n'
            '    with rust_preview.dependency_control_batch() as build:\n'
            '        check = partial(bound_control, None, build_control=build)\n'
            '        run_via_partial(None, check, build)\n'
            'if __name__ == "__main__":\n'
            '    main()\n'
        )
        checked, failures = check_preview_control_anchors(repo)
        joined = '\n'.join(failures)
        self.assertEqual(checked, 7, joined)
        self.assertEqual(len(failures), 5, joined)
        self.assertIn('preview_base_test.py:11 [firmware] session.rs: expected 1 match, found 0 for \'stale_bound_default\'', joined)
        self.assertIn('preview_caller_test.py:8 [firmware] session.rs: expected 1 match, found 0 for \'stale_imported_wrapper\'', joined)
        self.assertIn('preview_caller_test.py:9 [firmware] session.rs: expected 1 match, found 0 for \'stale_vararg_anchor\'', joined)
        self.assertIn('preview_caller_test.py:5 [firmware] session.rs: expected 1 match, found 0 for \'stale_partial_anchor\'', joined)
        self.assertIn('preview_caller_test.py:6 [dependency] core/src/dep.rs: expected 1 match, found 0 for \'stale_batch_helper\'', joined)

    def test_anchor_checker_fails_closed_on_unresolved_controls(self):
        repo = self._anchor_repo('anchor-fail-closed')
        (repo / 'tests/preview_dynamic_test.py').write_text(
            'import rust_preview\n'
            'def run(dyn_anchor, dyn_kw):\n'
            '    rust_preview.control([("session.rs", dyn_anchor, "")])\n'
            '    rust_preview.control([("session.rs", f"{1:04x}", "")])\n'
            '    rust_preview.control([], dependencies=[("core/src/dep.rs", bytes.fromhex("zz"), b"")])\n'
            '    rust_preview.control([], **dyn_kw)\n'
            '    rust_preview.control([("session.rs", "let a = 1;", dyn_anchor),\n'
            '                          ("session.rs", "let a = 1;", "let b = 1;")])\n'
        )
        _, failures = check_preview_control_anchors(repo)
        joined = '\n'.join(failures)
        self.assertEqual(len(failures), 5, joined)
        self.assertIn('preview_dynamic_test.py:3 [firmware] unresolved control call', joined)
        self.assertIn('preview_dynamic_test.py:4 [firmware] unresolved control call', joined)
        self.assertIn('preview_dynamic_test.py:5 [dependency] unresolved control call', joined)
        self.assertIn('preview_dynamic_test.py:6 [firmware] unresolved control call', joined)
        self.assertIn('preview_dynamic_test.py:7 [firmware] session.rs: cannot verify edit after dynamic replacement', joined)

        # Explicit allowlist entry exempts only the named line; other lines stay fail-closed.
        _, remaining = check_preview_control_anchors(repo, allowlist=frozenset({('preview_dynamic_test.py', 3)}))
        self.assertEqual(len(remaining), 4, '\n'.join(remaining))
        self.assertNotIn('preview_dynamic_test.py:3 ', '\n'.join(remaining))

    def test_anchor_checker_covers_nested_closures_lambdas_and_rebinds(self):
        repo = self._anchor_repo('anchor-closures-rebinds')
        (repo / 'tests/preview_nested_test.py').write_text(
            'import threading\n'
            'import rust_preview\n'
            'def runner(callbacks): return callbacks\n'
            'def a():\n'
            '    ctl = rust_preview.control\n'
            '    def one(): ctl([("session.rs", "STALE_A", "")])\n'
            '    one()\n'
            'def b():\n'
            '    with rust_preview.dependency_control_batch() as build:\n'
            '        def one(): build([], dependencies=[("core/src/dep.rs", "STALE_B", "")])\n'
            '        one()\n'
            'def c(build_control):\n'
            '    def one(): build_control([("session.rs", "STALE_C", "")])\n'
            '    one()\n'
            'def d():\n'
            '    def one(): rust_preview.control([("session.rs", "STALE_D", "")])\n'
            '    threading.Thread(target=one).start()\n'
            'def e():\n'
            '    runner([(lambda: rust_preview.control([("session.rs", "STALE_E", "")]))])\n'
            'def chosen(flag):\n'
            '    edit = ("session.rs", "let a = 1;", "let a = 0;") if flag else ("session.rs", "STALE_CHOSEN", "")\n'
            '    rust_preview.control([edit])\n'
            'if __name__ == "__main__":\n'
            '    a(); b(); c(rust_preview.control); d(); e(); chosen(unknown_flag)\n'
        )
        _, failures = check_preview_control_anchors(repo)
        joined = '\n'.join(failures)
        for token in ('STALE_A', 'STALE_B', 'STALE_C', 'STALE_D', 'STALE_E', 'STALE_CHOSEN'):
            self.assertIn(token, joined)
        self.assertEqual(len(failures), 6, joined)

        # Mutations/rebinds inside for/while/try/with must never silently leave an empty list.
        (repo / 'tests/preview_nested_test.py').write_text(
            'import rust_preview\n'
            'def loop_append():\n'
            '    controls = []\n'
            '    for _ in ("a",): controls.append([("session.rs", "STALE_LOOP", "")])\n'
            '    for edits in controls: rust_preview.control(edits)\n'
            'def loop_aug():\n'
            '    edits = []\n'
            '    for _ in ("a",): edits += [("session.rs", "STALE_AUG", "")]\n'
            '    rust_preview.control(edits)\n'
            'def with_rebind():\n'
            '    edits = []\n'
            '    with open(__file__): edits = [("session.rs", "STALE_WITH", "")]\n'
            '    rust_preview.control(edits)\n'
            'def try_rebind():\n'
            '    edits = []\n'
            '    try: edits = [("session.rs", "STALE_TRY", "")]\n'
            '    except OSError: pass\n'
            '    rust_preview.control(edits)\n'
            'def while_rebind(cond):\n'
            '    edits = []\n'
            '    while cond: edits = [("session.rs", "STALE_WHILE", "")]\n'
            '    rust_preview.control(edits)\n'
        )
        _, rebind_failures = check_preview_control_anchors(repo)
        rjoined = '\n'.join(rebind_failures)
        self.assertEqual(len(rebind_failures), 5, rjoined)
        self.assertIn('preview_nested_test.py:5 [firmware] unresolved control call', rjoined)
        self.assertIn('preview_nested_test.py:9 [firmware] unresolved control call', rjoined)
        self.assertIn("expected 1 match, found 0 for 'STALE_WITH'", rjoined)
        self.assertIn('preview_nested_test.py:18 [firmware] unresolved control call', rjoined)
        self.assertIn('preview_nested_test.py:22 [firmware] unresolved control call', rjoined)

    def test_anchor_checker_closes_callee_rebinds_and_unmodeled_mutations(self):
        cases = {
            'loop_ctl': 'import rust_preview\ndef t():\n    c = rust_preview.control\n    for _ in (1,): c = rust_preview.control\n    c([("session.rs", "STALE", "")])\n',
            'try_ctl': 'import rust_preview\ndef t():\n    c = rust_preview.control\n    try: c = rust_preview.control\n    except OSError: pass\n    c([("session.rs", "STALE", "")])\n',
            'ifexp_ctl': 'import rust_preview\ndef other(x): pass\ndef t(flag):\n    c = rust_preview.control if flag else other\n    c([("session.rs", "STALE", "")])\n',
            'dict_ctl': 'import rust_preview\ndef t(k):\n    {"a": rust_preview.control}[k]([("session.rs", "STALE", "")])\n',
            'mod_loop': 'import rust_preview\ndef t():\n    rp = rust_preview\n    for _ in (1,): rp = rust_preview\n    rp.control([("session.rs", "STALE", "")])\n',
            'getattr_ctl': 'import rust_preview\ndef t(name):\n    getattr(rust_preview, name)([("session.rs", "STALE", "")])\n',
            'sub_item': 'import rust_preview\ndef t():\n    e = [("session.rs", "GOOD", "")]\n    e[0] = ("session.rs", "STALE", "")\n    rust_preview.control(e)\n',
            'sub_slice': 'import rust_preview\ndef t():\n    e = [("session.rs", "GOOD", "")]\n    e[:] = [("session.rs", "STALE", "")]\n    rust_preview.control(e)\n',
            'dict_sub': 'import rust_preview\ndef t():\n    d = {"e": [("session.rs", "GOOD", "")]}\n    d["e"] = [("session.rs", "STALE", "")]\n    rust_preview.control(d["e"])\n',
            'alias_sub': 'import rust_preview\ndef t():\n    e = [("session.rs", "GOOD", "")]\n    a = e\n    a[0] = ("session.rs", "STALE", "")\n    rust_preview.control(e)\n',
            'insert_mut': 'import rust_preview\ndef t():\n    e = [("session.rs", "GOOD", "")]\n    e.insert(0, ("session.rs", "STALE", ""))\n    rust_preview.control(e)\n',
            'walrus_if': 'import rust_preview\ndef t():\n    e = [("session.rs", "GOOD", "")]\n    if (e := [("session.rs", "STALE", "")]):\n        rust_preview.control(e)\n',
            'match_mut': 'import rust_preview\ndef t(x):\n    e = [("session.rs", "GOOD", "")]\n    match x:\n        case _: e = [("session.rs", "STALE", "")]\n    rust_preview.control(e)\n',
            'nonlocal_mut': 'import rust_preview\ndef t():\n    e = [("session.rs", "GOOD", "")]\n    def m():\n        nonlocal e\n        e = [("session.rs", "STALE", "")]\n    m()\n    rust_preview.control(e)\n',
            'closure_mut': 'import rust_preview\ndef t():\n    e = [("session.rs", "GOOD", "")]\n    def m(): e[0] = ("session.rs", "STALE", "")\n    m()\n    rust_preview.control(e)\n',
            'global_mut': 'import rust_preview\ne = [("session.rs", "GOOD", "")]\ndef m():\n    global e\n    e = [("session.rs", "STALE", "")]\ndef t():\n    m()\n    rust_preview.control(e)\n',
            'late_closure': 'import rust_preview\ndef t():\n    e = [("session.rs", "GOOD", "")]\n    def run(): rust_preview.control(e)\n    e = [("session.rs", "STALE", "")]\n    run()\n',
        }
        for name, code in cases.items():
            with self.subTest(case=name), tempfile.TemporaryDirectory(prefix='anchor-close-') as scratch:
                repo = Path(scratch)
                (repo / 'rust/firmware').mkdir(parents=True)
                (repo / 'rust/firmware/session.rs').write_text('GOOD\n')
                (repo / 'tests').mkdir()
                (repo / 'tests/probe_test.py').write_text(code)
                _, failures = check_preview_control_anchors(repo)
                self.assertTrue(failures, f'{name}: stale anchor silently passed')


# Each puts one removed guard back into rust_preview.py; every named test must then fail.
CONTROLS = (
    # The old shared folder, deleted then rebuilt by every call.
    ("    out = Path(tempfile.mkdtemp(prefix=f'{key}-{os.getpid()}-', dir=controls))\n",
     "    out = controls / key\n    shutil.rmtree(out, ignore_errors=True)\n    out.mkdir()\n",
     ('test_two_callers_inside_the_same_link_both_keep_their_binary',
      'test_a_kept_path_still_runs_its_own_control_while_another_builds')),
    # A sweep that treats every owner as gone removes live folders.
    ('    return True\n\n\ndef sweep_controls(',
     '    return False\n\n\ndef sweep_controls(',
     ('test_the_sweep_removes_a_dead_owners_folder_and_keeps_a_live_one',
      'test_a_kept_path_still_runs_its_own_control_while_another_builds')),
    ('            path.write_bytes(source)\n',
     '            pass\n',
     ('test_dependency_batch_reuses_a_target_and_restores_sources',)),
)


def negative_controls():
    source = args.tool.read_text()
    for old, new, tests in CONTROLS:
        if source.count(old) != 1:
            raise RuntimeError('Negative control anchor drift: ' + ', '.join(tests))
        with tempfile.TemporaryDirectory(prefix='rust-preview-control-') as scratch:
            tool = Path(scratch) / 'tools/rust_preview.py'
            tool.parent.mkdir()
            tool.write_text(source.replace(old, new))
            for test in tests:
                result = subprocess.run([sys.executable, '-B', __file__, '--tool', str(tool), '--single', test],
                                        capture_output=True, text=True, timeout=60)
                if result.returncode == 0 or ('FAIL:' not in result.stderr and 'ERROR:' not in result.stderr):
                    raise RuntimeError('Guard removal was not caught: ' + test + '\n' + result.stderr)
                print('PASS guard-removal control: ' + test, flush=True)


if __name__ == '__main__':
    loader = unittest.defaultTestLoader
    suite = (loader.loadTestsFromName(args.single, ControlTests) if args.single
             else loader.loadTestsFromTestCase(ControlTests))
    if not unittest.TextTestRunner(verbosity=2).run(suite).wasSuccessful():
        sys.exit(1)
    if args.negative_controls:
        negative_controls()
