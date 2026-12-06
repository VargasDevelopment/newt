"""Synthetic readiness CLI controls; no software build, USB or private evidence."""
from contextlib import ExitStack, contextmanager, redirect_stderr, redirect_stdout
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

ROOT = Path(__file__).resolve().parents[1]
REAL_SUBPROCESS_RUN = subprocess.run
sys.path.insert(0, str(ROOT / 'tools'))
import reading_latency
from update_publish_test import newt_image


def imported(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


ready = imported('authored_reading_ready', ROOT / 'tools/reading-ready.py')
fixtures = imported('authored_latency_ready_fixtures', ROOT / 'tests/reading_latency_test.py')
VARIANT = 'regional-dev-usb'
RESOURCE = f'artifacts/code-health-{VARIANT}.json'
NATIVE = f'artifacts/firmware-identity-{VARIANT}.json'
BINARY = f'.pio/{VARIANT}/build/newt_x3/firmware.bin'
CONFIG = f'.build/{VARIANT}/platformio.ini'


class ReadingLatencyReadyTest(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix='newt-authored-ready-')
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.stack = ExitStack()
        self.addCleanup(self.stack.close)
        self.sources = {}
        self.current = self.native_fixture(self.root, 'b' * 40)
        self.stack.enter_context(patch.object(ready, 'ROOT', self.root))
        self.procedure = self.stack.enter_context(patch.object(ready, 'procedure_identity',
                                                               return_value=self.current['procedure_sha256']))
        self.stack.enter_context(patch.object(ready, 'source_identity', side_effect=self.sources.__getitem__))
        self.stack.enter_context(patch.object(ready, 'git_output', side_effect=lambda root, *_: str(root)))
        self.stack.enter_context(patch.object(ready.time, 'time', return_value=1200))
        self.software = self.stack.enter_context(patch.object(ready.subprocess, 'run'))
        self.resources = self.stack.enter_context(patch.object(ready, 'check_resources', return_value=[]))
        self.stack.enter_context(patch.object(ready, 'read_baseline', return_value={}))
        preview = self.stack.enter_context(patch.object(ready, 'rust_preview'))
        preview.cli.return_value = self.root / 'authored-ui'
        self.compile = preview.build
        self.stack.enter_context(patch.object(ready, 'render_frames', return_value=['authored-frame']))
        self.ui = self.stack.enter_context(patch.object(ready, 'verify_reviewed'))
        self.write('docs/reading-latency-policy.json', json.loads((ROOT / 'docs/reading-latency-policy.json').read_text()))
        (self.root / 'docs/reading-latency-contract.json').write_bytes(fixtures.CONTRACT)
        self.install_candidate(self.current)
        self.write('.build/ui.json', {'authored': True})

    def write(self, relative, value):
        path = self.root / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps(value, sort_keys=True))
        return path

    def native_fixture(self, root, revision):
        version, build_id = '0.1.0', revision[:12]
        image = newt_image(version, build_id)
        sha = hashlib.sha256(image).hexdigest()
        config = f'build_flags = -DNEWT_DEV_BUILD_ID="{build_id}"\n'.encode()
        identity = {'inputs_sha256': revision + '0' * 24, 'config_sha256': hashlib.sha256(config).hexdigest()}
        source = {'firmware_version': version, 'git_revision': revision, 'dirty': False}
        self.sources[root] = source
        for name, data in (
                (CONFIG, config), (BINARY, image),
                (RESOURCE, json.dumps({'identity': identity, 'flash_bytes': len(image), 'artifacts': {BINARY: sha}}).encode()),
                (NATIVE, json.dumps({**source, 'variant': VARIANT, 'build_id': build_id, 'image': ready.IMAGE,
                                    'features': list(ready.FEATURES), 'binary_sha256': sha,
                                    'resource_identity': identity}).encode())):
            path = root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data)
        return fixtures.bundle(install={**fixtures.fixtures.INSTALL, 'build': build_id,
                                        'binary_sha256': sha, 'readback_sha256': sha,
                                        'inputs_sha256': identity['inputs_sha256']},
                               source_revision=revision, image_bytes=len(image))

    def bundle(self, **kwargs):
        return fixtures.bundle(install=self.current['install'], source_revision=self.current['source_revision'],
                               image_bytes=self.current['image_bytes'], **kwargs)

    def install_candidate(self, candidate):
        self.current = candidate
        for key in ('journey', 'install', 'plan', 'conditions'):
            self.write('.build/' + key + '.json', candidate[key])
        self.write('.build/owner.json', {'journey_sha256': hashlib.sha256((self.root / '.build/journey.json').read_bytes()).hexdigest(),
                                       'battery_wake': 'accepted', 'optical_buttons': 'accepted', 'owner': 'accepted'})

    def approve(self, candidate, baseline=None):
        policy, raw = fixtures.approved(candidate, baseline)
        self.write('docs/reading-latency-policy.json', policy)
        path = self.root / '.build/baseline.json'
        path.write_bytes(raw)
        return ['--latency-baseline', str(path)]

    def arguments(self, state):
        args = ['reading-ready.py', state]
        if state != 'software-verified':
            args.extend(['--variant', 'regional-dev-usb'])
        if state in ('hardware-validated', 'owner-accepted', 'journey'):
            for flag, name in (('install', 'install'), ('plan', 'plan')):
                args.extend(['--' + flag, str(self.root / '.build' / (name + '.json'))])
            args.extend(['--target', self.current['target']])
        if state in ('hardware-validated', 'owner-accepted'):
            for flag, name in (('journey', 'journey'), ('ui-review', 'ui'), ('latency-conditions', 'conditions')):
                args.extend(['--' + flag, str(self.root / '.build' / (name + '.json'))])
        if state == 'owner-accepted':
            args.extend(['--owner-review', str(self.root / '.build/owner.json')])
        return args

    def invoke(self, state, extra=()):
        output = io.StringIO()
        with patch.object(sys, 'argv', self.arguments(state) + list(extra)), redirect_stdout(output):
            code = ready.main()
        self.software.assert_called_with([sys.executable, '-B', str(self.root / 'tools/check.py')],
                                         check=True, cwd=self.root)
        return code, json.loads(output.getvalue())

    def test_swapped_or_dirty_native_evidence_blocks_before_serial_or_admission(self):
        native_root = self.root / 'archived-native'
        self.install_candidate(self.native_fixture(native_root, 'a' * 40))
        options = ['--native-build-root', str(native_root)]
        for name, message in ((NATIVE, 'matching native source/image/resource'),
                              (RESOURCE, 'configuration differs'), (BINARY, 'image differs from its identity receipt')):
            original = (native_root / name).read_bytes()
            (native_root / name).write_bytes((self.root / name).read_bytes())
            with self.subTest(swapped=name):
                self.assert_blocked_before_serial_or_admission(options, message)
            (native_root / name).write_bytes(original)
        for field, value, message in (('dirty', True, 'clean native source'),
                                      ('git_revision', 'a' * 39 + 'b', 'matching native source/image/resource')):
            with self.subTest(source=field), patch.dict(self.sources[native_root], {field: value}):
                self.assert_blocked_before_serial_or_admission(options, message)

    def assert_blocked_before_serial_or_admission(self, options, message):
        with patch.object(ready.importlib.util, 'spec_from_file_location') as usb, \
                patch.object(reading_latency, 'evaluate_latency') as evaluate:
            for state in ('journey', 'hardware-validated', 'owner-accepted'):
                extra = self.journey_options() if state == 'journey' else []
                with self.subTest(state=state), self.assertRaisesRegex(ValueError, message):
                    self.invoke(state, options + extra)
            usb.assert_not_called()
            evaluate.assert_not_called()
        self.compile.assert_not_called()

    def test_swapped_install_and_procedure_are_rejected(self):
        native_root = self.root / 'archived-native'
        archived = self.native_fixture(native_root, 'a' * 40)
        options = ['--native-build-root', str(native_root)]
        self.assert_blocked_before_serial_or_admission(options, 'Wrong installed build/source identity')
        archived['journey']['procedure_sha256'] = '1' * 64
        self.install_candidate(archived)
        with patch.object(reading_latency, 'evaluate_latency') as evaluate:
            for state in ('hardware-validated', 'owner-accepted'):
                with self.subTest(state=state), self.assertRaisesRegex(ValueError, 'Stale journey build/procedure'):
                    self.invoke(state, options)
            evaluate.assert_not_called()
        self.compile.assert_not_called()

    def test_two_verified_images_share_the_runner_procedure(self):
        native_root = self.root / 'archived-native'
        candidate = self.current
        archived = self.native_fixture(native_root, 'a' * 40)
        archived_bundle = self.root / '.build/private/archived.json'
        self.install_candidate(archived)
        code, result = self.invoke('hardware-validated', ['--native-build-root', str(native_root),
                                   '--latency-bundle', str(archived_bundle)])
        self.assertEqual((code, result['latency']['state']), (1, 'blocked'))
        self.assertEqual(json.loads(archived_bundle.read_text()), archived)
        self.resources.assert_called_once_with(native_root, {}, VARIANT)
        self.procedure.assert_called_once_with(self.root)
        policy, _ = fixtures.approved(candidate, archived)
        policy['approved_baseline_sha256'] = hashlib.sha256(archived_bundle.read_bytes()).hexdigest()
        self.write('docs/reading-latency-policy.json', policy)
        self.install_candidate(candidate)
        code, result = self.invoke('owner-accepted', ['--latency-baseline', str(archived_bundle)])
        self.assertEqual((code, result['latency']['state'], result['ready_to_use']), (0, 'pass', True))
        self.resources.assert_called_with(self.root, {}, VARIANT)
        self.assertEqual(self.procedure.call_count, 2)
        self.procedure.assert_called_with(self.root)
        self.assertEqual(self.software.call_count, 2)
        self.ui.assert_called_once()

    def test_native_resource_rejection_stops_cli_before_latency_or_ui(self):
        with patch.object(ready, 'check_resources', return_value=['authored resource mismatch']), \
                patch.object(reading_latency, 'evaluate_latency') as evaluate:
            with self.assertRaisesRegex(ValueError, 'authored resource mismatch'):
                self.invoke('owner-accepted')
            evaluate.assert_not_called()
        self.compile.assert_not_called()

    def test_hardware_and_owner_cannot_promote_blocked_regression_or_missing_samples(self):
        for state in ('hardware-validated', 'owner-accepted'):
            for condition in ('no-baseline', 'regression', 'missing-samples'):
                with self.subTest(state=state, condition=condition):
                    self.compile.reset_mock(); self.ui.reset_mock()
                    candidate = self.bundle(sampled=condition != 'missing-samples', factor=2 if condition == 'regression' else 1)
                    self.install_candidate(candidate)
                    extras = self.approve(candidate, self.bundle()) if condition == 'regression' else self.approve(candidate)
                    if condition == 'no-baseline':
                        policy = json.loads((self.root / 'docs/reading-latency-policy.json').read_text())
                        policy['approved_baseline_sha256'] = None
                        self.write('docs/reading-latency-policy.json', policy)
                        extras = []
                    code, result = self.invoke(state, extras)
                    self.assertEqual(code, 1)
                    self.assertEqual(result['state'], 'correctness-validated')
                    self.assertFalse(result['ready_to_use'])
                    self.assertEqual(result['latency']['state'], 'regression' if condition == 'regression' else 'blocked')
                    self.assertFalse(result['latency']['physical_optical_measurement'])
                    self.compile.assert_not_called(); self.ui.assert_not_called()

    def test_stable_above_goal_pass_preserves_ui_and_manual_owner_checks(self):
        self.install_candidate(self.bundle(factor=200))
        extras = self.approve(self.current)
        report = reading_latency.evaluate_latency(self.current,
                    json.loads((self.root / 'docs/reading-latency-policy.json').read_text()),
                    fixtures.CONTRACT, 1200, (self.root / '.build/baseline.json').read_bytes())
        self.assertEqual(report['state'], 'pass')
        self.assertTrue(all(not group['goals'][-1]['within_goal']
                            for group in report['groups'] if group['required']))
        for state in ('hardware-validated', 'owner-accepted'):
            with self.subTest(state=state):
                code, result = self.invoke(state, extras)
                self.assertEqual(code, 0)
                self.assertEqual(result['state'], state)
                self.assertEqual(result['ready_to_use'], state == 'owner-accepted')
                self.assertEqual(result['latency']['state'], 'pass')
        self.assertEqual(self.ui.call_count, 2)
        self.write('.build/owner.json', {'journey_sha256': 'f' * 64, 'battery_wake': 'accepted',
                                       'optical_buttons': 'accepted', 'owner': 'accepted'})
        with self.assertRaisesRegex(ValueError, 'Manual physical/owner acceptance'):
            self.invoke('owner-accepted', extras)

    def test_installable_and_journey_need_no_approved_latency_baseline(self):
        with patch.object(reading_latency, 'evaluate_latency') as evaluate:
            code, result = self.invoke('installable')
            self.assertEqual((code, result['state'], result['ready_to_use']), (0, 'installable', False))
            serial = Mock(name='authored serial module')
            held = False
            @contextmanager
            def lease(port):
                nonlocal held
                held = True
                try:
                    yield
                finally:
                    held = False
            usb = SimpleNamespace(approved_serial=Mock(return_value=serial), SerialClient=Mock(return_value=object()),
                                  lease_port=Mock(side_effect=lease))
            spec = SimpleNamespace(loader=SimpleNamespace(exec_module=Mock()))
            def recorded(destination, factory, install, plan, procedure, **kwargs):
                self.assertTrue(held)
                self.assertEqual(procedure, self.current['procedure_sha256'])
                factory()  # Exercise only the explicitly mocked connection boundary.
                self.assertTrue(held)
                return {'terminal': 'complete'}
            with patch.object(ready.importlib.util, 'spec_from_file_location', return_value=spec), \
                    patch.object(ready.importlib.util, 'module_from_spec', return_value=usb), \
                    patch.object(ready, 'write_journey', side_effect=recorded):
                native_root = self.root / 'archived-native'
                self.install_candidate(self.native_fixture(native_root, 'a' * 40))
                code, result = self.invoke('journey', self.journey_options() +
                                           ['--native-build-root', str(native_root)])
                self.resources.assert_called_with(native_root, {}, VARIANT)
                self.procedure.assert_called_once_with(self.root)
            self.assertEqual((code, result['state'], result['readiness']), (0, 'journey-recorded', 'not-evaluated'))
            self.assertFalse(result['ready_to_use'])
            usb.SerialClient.assert_called_once_with(serial, '/dev/authored-only', 30)
            usb.lease_port.assert_called_once_with('/dev/authored-only')
            self.assertFalse(held)
            evaluate.assert_not_called()

    def journey_options(self):
        return ['--port', '/dev/authored-only', '--output', str(self.root / '.build/authored-journey.json')]

    def test_private_latency_outputs_are_exclusive_0600_and_cannot_escape_build(self):
        bundle = self.root / '.build/private/candidate.json'
        report = self.root / '.build/private/report.json'
        code, result = self.invoke('hardware-validated', self.approve(self.current) +
                                  ['--latency-bundle', str(bundle), '--latency-report', str(report)])
        self.assertEqual(code, 0)
        self.assertEqual(json.loads(report.read_text())['state'], 'pass')
        self.assertEqual(json.loads(bundle.read_text())['source_revision'], self.current['source_revision'])
        for path in (bundle, report):
            self.assertEqual(stat.S_IMODE(path.stat().st_mode), 0o600)
            before = path.read_bytes()
            with self.assertRaises(FileExistsError):
                ready.private_json(path, {'overwritten': True})
            self.assertEqual(path.read_bytes(), before)
        outside = self.root / 'authored-outside'
        outside.mkdir()
        (self.root / '.build/escape').symlink_to(outside, target_is_directory=True)
        for path in (outside / 'report.json', self.root / '.build/../escaped.json',
                     self.root / '.build/escape/report.json'):
            with self.subTest(path=path), self.assertRaisesRegex(ValueError, 'stay below ignored .build'):
                ready.private_json(path, {'authored': True})
            self.assertFalse(path.exists())
        for private in (self.current['conditions']['power'], self.current['install']['device'],
                        self.current['plan']['media_sha256']):
            self.assertNotIn(private, json.dumps(result))

    def test_collection_cli_exports_two_independently_validated_journeys(self):
        self.install_candidate(fixtures.distinct_run(self.current, 2))
        second = self.write('.build/second.json', fixtures.distinct_run(self.current, 3)['journey'])
        baseline = fixtures.collection(self.current)
        raw = reading_latency.encode_evidence(baseline)
        policy, _ = fixtures.approved(self.current)
        policy['approved_baseline_sha256'] = hashlib.sha256(raw).hexdigest()
        self.write('docs/reading-latency-policy.json', policy)
        baseline_path = self.root / '.build/baseline.json'
        baseline_path.write_bytes(raw)
        exported = self.root / '.build/private/collection.json'
        code, result = self.invoke('owner-accepted', ['--latency-additional-journey', str(second),
                '--latency-baseline', str(baseline_path), '--latency-bundle', str(exported)])
        self.assertEqual((code, result['latency']['state'], result['ready_to_use']), (0, 'pass', True))
        self.assertEqual(len(reading_latency.decode_evidence(exported.read_bytes())['runs']), 2)
        invalid = fixtures.distinct_run(self.current, 3)['journey']
        invalid['terminal'] = 'failed'
        self.write('.build/second.json', invalid)
        with self.assertRaises(ValueError):
            self.invoke('hardware-validated', ['--latency-additional-journey', str(second)])

    def test_near_audit_limit_export_is_a_loadable_baseline(self):
        candidate = fixtures.bundle(cycles=73)
        self.assertLessEqual(fixtures.journey.journey_audit_bound(candidate['plan'], 73),
                             fixtures.journey.MAX_AUDIT_RECORDS)
        path = self.root / '.build/private/large-baseline.json'
        ready.private_json(path, candidate)
        raw = path.read_bytes()
        self.assertEqual(raw, reading_latency.encode_bundle(candidate))
        self.assertLessEqual(len(raw), 1024 * 1024)
        baseline = reading_latency.decode_bundle(raw)
        reading_latency.validate_bundle(baseline, 1200)
        policy, _ = fixtures.approved(candidate)
        policy['approved_baseline_sha256'] = hashlib.sha256(raw).hexdigest()
        result = reading_latency.evaluate_latency(candidate, policy, fixtures.CONTRACT, 1200, raw)
        self.assertEqual(result['state'], 'pass')

    def test_oversized_generated_bundle_stops_before_creating_output(self):
        self.current['conditions']['oversized'] = 'x' * (1024 * 1024 - 10000)
        self.write('.build/conditions.json', self.current['conditions'])
        path = self.root / '.build/private/oversized-export.json'
        with self.assertRaisesRegex(ValueError, 'Invalid bounded latency baseline'):
            self.invoke('hardware-validated', ['--latency-bundle', str(path)])
        self.assertFalse(path.exists())

    def test_oversized_baseline_is_bounded_before_evaluator(self):
        baseline = self.root / '.build/oversized.json'
        reads = []
        class BoundedFixture(io.BytesIO):
            def read(self, size=-1):
                reads.append(size)
                return super().read(size)
        original_open = Path.open
        def opened(path, *args, **kwargs):
            if path == baseline:
                return BoundedFixture(b' ' * (reading_latency.COLLECTION_LIMIT + 1))
            return original_open(path, *args, **kwargs)
        with patch.object(Path, 'open', opened), patch.object(reading_latency, 'evaluate_latency') as evaluate:
            with self.assertRaisesRegex(ValueError, 'baseline exceeds evidence limit'):
                self.invoke('hardware-validated', ['--latency-baseline', str(baseline)])
            evaluate.assert_not_called()
        self.assertEqual(reads, [reading_latency.COLLECTION_LIMIT + 1])
        self.compile.assert_not_called()

    def test_latency_arguments_are_rejected_for_non_admission_states_before_operations(self):
        for state in ('software-verified', 'installable', 'journey'):
            with self.subTest(state=state), patch.object(sys, 'argv', self.arguments(state) +
                                                       ['--latency-report', str(self.root / '.build/report.json')]), \
                    redirect_stderr(io.StringIO()):
                with self.assertRaises(SystemExit) as rejected:
                    ready.main()
                self.assertEqual(rejected.exception.code, 2)
        self.software.assert_not_called()
        self.resources.assert_not_called()

    def run_cli_with_failing_gate(self, reading_ready_source):
        with tempfile.TemporaryDirectory(prefix='newt-ready-gate-fail-') as workspace:
            scratch = Path(workspace)
            tools_dir = scratch / 'tools'
            tools_dir.mkdir()
            shutil.copy2(ROOT / 'tools/host_common.py', tools_dir / 'host_common.py')
            script = tools_dir / 'reading-ready.py'
            script.write_text(reading_ready_source)
            (tools_dir / 'check.py').write_text('import sys\nprint("authored fresh gate failure")\nsys.exit(11)\n')
            env = {**os.environ, 'PYTHONPATH': str(ROOT / 'tools')}
            return REAL_SUBPROCESS_RUN([sys.executable, '-B', str(script), 'software-verified'],
                                       cwd=scratch, env=env, capture_output=True, text=True, timeout=60)

    def assert_failing_gate_blocks(self, result):
        self.assertEqual(result.returncode, 1)
        self.assertIn('Reading readiness blocked:', result.stderr)
        self.assertIn('exit status 11', result.stderr)
        self.assertEqual(result.stdout.strip(), 'authored fresh gate failure')

    def test_software_verified_runs_fresh_gate_once(self):
        code, result = self.invoke('software-verified')
        self.assertEqual(code, 0)
        self.assertEqual(result, {'state': 'software-verified', 'hardware': 'not-tested',
                                  'owner': 'pending', 'ready_to_use': False})
        self.software.assert_called_once()
        self.resources.assert_not_called()

    def test_gate_failure_stops_before_later_checks(self):
        gate = self.root / 'tools/check.py'
        gate.parent.mkdir(parents=True, exist_ok=True)
        gate.write_text('import sys\nsys.exit(11)\n')
        self.software.side_effect = REAL_SUBPROCESS_RUN
        for state in ('software-verified', 'owner-accepted'):
            with self.subTest(state=state):
                output = io.StringIO()
                with patch.object(sys, 'argv', self.arguments(state)), redirect_stdout(output):
                    with self.assertRaises(subprocess.CalledProcessError) as failed:
                        ready.main()
                self.assertEqual(failed.exception.returncode, 11)
                self.assertEqual(failed.exception.cmd, [sys.executable, '-B', str(gate)])
                self.assertEqual(output.getvalue(), '')
        self.resources.assert_not_called()
        self.compile.assert_not_called()
        self.ui.assert_not_called()

    def test_cli_maps_gate_failure_to_blocked_exit(self):
        result = self.run_cli_with_failing_gate((ROOT / 'tools/reading-ready.py').read_text())
        self.assert_failing_gate_blocks(result)

    def test_fresh_gate_failure_negative_control(self):
        source = (ROOT / 'tools/reading-ready.py').read_text()
        anchor = 'subprocess.run(command, check=True, cwd=ROOT)'
        self.assertEqual(source.count(anchor), 1)
        broken = source.replace(anchor, 'subprocess.run(command, check=False, cwd=ROOT)', 1)
        result = self.run_cli_with_failing_gate(broken)
        with self.assertRaises(AssertionError):
            self.assert_failing_gate_blocks(result)
        self.assertEqual(result.returncode, 0)
        self.assertEqual(json.loads(result.stdout.splitlines()[-1])['state'], 'software-verified')


if __name__ == '__main__':
    unittest.main()
