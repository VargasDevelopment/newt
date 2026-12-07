"""Authored synthetic wire receipts only; no device, media or optical evidence."""
import base64
import struct
import copy
import hashlib
import importlib.util
import json
import re
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'tools'))
import reading_acceptance as journey
import reading_latency as latency

spec = importlib.util.spec_from_file_location('authored_reading_fixtures', ROOT / 'tests/reading_acceptance_test.py')
fixtures = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fixtures)
CONTRACT = (ROOT / 'docs/reading-latency-contract.json').read_bytes()


def bundle(sampled=True, factor=1, *, install=fixtures.INSTALL, source_revision='b' * 40, image_bytes=1234567, cycles=20):
    client = fixtures.SamplingClient(cycles=cycles) if sampled else fixtures.FakeClient()
    receipt = journey.run_journey(client, install, fixtures.PLAN, fixtures.PROCEDURE,
                                  clock=lambda: 1100, monotonic=lambda: 100,
                                  sampling_cycles=cycles if sampled else 0)
    # Assign authored monotonic points to each already validated wire event.
    records = receipt['protocol']['records']
    for index, record in enumerate(records):
        record['monotonic'] = 100 + index * .002 * factor
    receipt['started_monotonic'] = 99
    receipt['finished_monotonic'] = records[-1]['monotonic'] + 1
    for action in receipt['latency']['actions']:
        matches = [r for r in records if r['request_id'] == action['request_id']]
        start, finish = matches[0]['monotonic'], matches[-1]['monotonic']
        action.update(started=start - .001 * factor, finished=finish + .001 * factor,
                      telemetry=[{'tag': '8279_ISLAND_POF', 'monotonic': (start + finish) / 2}])
    return {'journey': receipt, 'install': copy.deepcopy(install),
            'plan': copy.deepcopy(fixtures.PLAN), 'expected': {key: install[key] for key in fixtures.EXPECTED},
            'target': 'test-x3', 'procedure_sha256': fixtures.PROCEDURE,
            'source_revision': source_revision, 'image_bytes': image_bytes,
            'mode': 'physical-usb-serial',
            'conditions': {'power': 'authored synthetic fixture', 'environment': 'authored synthetic fixture'}}


def approved(candidate, baseline=None, noise=0):
    baseline = copy.deepcopy(candidate) if baseline is None else baseline
    raw = json.dumps(baseline, sort_keys=True).encode()
    groups = latency.summarize(latency.derive_samples(candidate['journey']), [500, 750, 1000])
    policy = {'schema': 1, 'contract_sha256': latency.CONTRACT_SHA256,
              'approved_baseline_sha256': hashlib.sha256(raw).hexdigest(),
              'review': {'reviewer': 'authored fixture', 'reason': 'Synthetic comparison control only',
                         'reviewed_at': 1200},
              'goals_ms': [500, 750, 1000], 'comparison_statistics': ['p50', 'p95', 'max'],
              'groups': [{**{k: g[k] for k in ('action_class', 'refresh_class', 'endpoint_name')},
                          'min_samples': 20, 'noise_bound_ms': noise} for g in groups if g['required']]}
    return policy, raw


def distinct_run(original, ordinal):
    result = copy.deepcopy(original)
    receipt = result['journey']
    receipt.update(started_at=1100 + ordinal * 10, finished_at=1101 + ordinal * 10)
    receipt['protocol']['boot'] = 5 + ordinal
    for record in receipt['protocol']['records']:
        if record['boot'] is not None:
            record['boot'] = 5 + ordinal
    return result


def collection(original, start=0):
    return {'schema': 1, 'runs': [distinct_run(original, start), distinct_run(original, start + 1)]}


class ReadingProcedureIdentityTest(unittest.TestCase):
    def test_identity_binds_sources_and_ignores_bytecode(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            # Copy the named source inputs into a checkout without caches.
            with patch.object(journey, 'tree_hash', side_effect=lambda _, paths: paths):
                sources = journey.procedure_identity(ROOT)
            for source in sources:
                path = root / source.relative_to(ROOT)
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(source.read_bytes())

            expected = journey.procedure_identity(root)
            for name in ('tools/__pycache__/reading_acceptance.cpython-312.pyc',
                         'tests/__pycache__/reading_latency_test.cpython-312.opt-1.pyc',
                         'tools/reading_sampling.pyc', 'tools/reading_sampling.pyo'):
                with self.subTest(cache=name):
                    cache = root / name
                    cache.parent.mkdir(exist_ok=True)
                    cache.write_bytes(b'cache')
                    self.assertEqual(journey.procedure_identity(root), expected)
                    cache.write_bytes(b'changed cache')
                    self.assertEqual(journey.procedure_identity(root), expected)

            for source in sources:
                with self.subTest(source=source.relative_to(ROOT)):
                    path = root / source.relative_to(ROOT)
                    original = source.read_bytes()
                    path.write_bytes(original + b'\n')
                    self.assertNotEqual(journey.procedure_identity(root), expected)
                    path.write_bytes(original)


class ReadingLatencyTest(unittest.TestCase):
    def setUp(self):
        self.current = bundle()
        self.policy, self.raw = approved(self.current)

    def evaluate(self, current=None, policy=None, raw=None):
        return latency.evaluate_latency(current or self.current, policy or self.policy,
                                        CONTRACT, 1200, self.raw if raw is None else raw)

    def collection_evaluate(self, current=None, baseline=None, *, reviewed_at=1200):
        current = collection(self.current, 2) if current is None else current
        baseline = collection(self.current) if baseline is None else baseline
        policy, _ = approved(self.current)
        policy['review']['reviewed_at'] = reviewed_at
        raw = latency.encode_evidence(baseline)
        policy['approved_baseline_sha256'] = hashlib.sha256(raw).hexdigest()
        return latency.evaluate_latency(current, policy, CONTRACT, 1200, raw)

    def test_two_full_runs_pool_every_sample_and_pin_all_baseline_bytes(self):
        result = self.collection_evaluate()
        self.assertEqual(result['state'], 'pass')
        self.assertTrue(all(g['n'] == 40 for g in result['groups'] if g['required']))
        self.assertEqual({a['run_index'] for a in result['actions']}, {0, 1})
        baseline = collection(self.current)
        raw = latency.encode_evidence(baseline)
        self.assertEqual(latency.decode_evidence(raw), baseline)
        policy, _ = approved(self.current)
        policy['approved_baseline_sha256'] = hashlib.sha256(raw).hexdigest()
        for run in (0, 1):
            changed = copy.deepcopy(baseline)
            changed['runs'][run]['conditions']['power'] = 'different'
            with self.subTest(run=run), self.assertRaisesRegex(ValueError, 'Unapproved'):
                latency.evaluate_latency(collection(self.current, 2), policy, CONTRACT, 1200,
                                         latency.encode_evidence(changed))

    def test_two_runs_supply_rare_modes_without_changing_group_floor(self):
        mixed = copy.deepcopy(self.current)
        receipt = mixed['journey']
        for op in receipt['operations']:
            if op['command'] != 'PANEL': continue
            prefix, encoded = op['responses'][0].split(' data=')
            raw = bytearray(base64.b64decode(encoded))
            for offset in range(0, len(raw), 8):
                sequence = struct.unpack_from('<I', raw, offset)[0]
                raw[offset + 6] = 1 if sequence % 4 >= 2 else 0
            body = prefix + ' data=' + base64.b64encode(raw).decode()
            op['responses'] = [body]
            next(r for r in receipt['protocol']['records'] if r['request_id'] == op['request_id']
                 and r['direction'] == 'response')['body'] = body
        policy, raw = approved(mixed)
        single = latency.evaluate_latency(mixed, policy, CONTRACT, 1200, raw)
        self.assertEqual(single['state'], 'blocked')
        self.assertTrue(all(g['n'] == 10 for g in single['groups'] if g['required']))
        current, baseline = collection(mixed, 2), collection(mixed)
        raw = latency.encode_evidence(baseline)
        policy['approved_baseline_sha256'] = hashlib.sha256(raw).hexdigest()
        result = latency.evaluate_latency(current, policy, CONTRACT, 1200, raw)
        self.assertEqual(result['state'], 'pass')
        self.assertEqual(len([g for g in result['groups'] if g['required']]), 8)
        self.assertTrue(all(g['n'] == 20 for g in result['groups'] if g['required']))

    def test_collection_reuse_guard_removal_is_detected(self):
        control = ReadingLatencyTest('test_collection_count_duplicates_overlap_reuse_and_malformed_runs_fail')
        result = unittest.TestResult()
        with patch.object(latency, 'validate_disjoint', return_value=None):
            control.run(result)
        self.assertTrue(result.failures, 'Run reuse guard removal escaped focused controls')
        self.assertFalse(result.errors)

    def test_collection_count_duplicates_overlap_reuse_and_malformed_runs_fail(self):
        for kind in ('empty', 'one', 'three', 'duplicate', 'overlap', 'session',
                     'cycles', 'incomplete', 'wire', 'procedure', 'conditions', 'build', 'stale', 'oversized', 'audit'):
            current = collection(self.current, 2)
            runs = current['runs']
            second = runs[1]
            if kind == 'empty': current['runs'] = []
            elif kind == 'one': current['runs'] = runs[:1]
            elif kind == 'three': runs.append(distinct_run(self.current, 4))
            elif kind == 'duplicate': runs[1] = copy.deepcopy(runs[0])
            elif kind == 'overlap': second['journey'].update(started_at=1120, finished_at=1121)
            elif kind == 'session':
                second['journey']['protocol']['boot'] = runs[0]['journey']['protocol']['boot']
                for r in second['journey']['protocol']['records']:
                    if r['boot'] is not None: r['boot'] = runs[0]['journey']['protocol']['boot']
            elif kind == 'cycles': runs[1] = distinct_run(bundle(cycles=21), 3)
            elif kind == 'incomplete': second['journey']['terminal'] = 'failed'
            elif kind == 'wire': second['journey']['protocol']['records'].pop()
            elif kind == 'procedure': second['procedure_sha256'] = 'f' * 64
            elif kind == 'conditions': second['conditions']['power'] = 'different'
            elif kind == 'build': second['expected']['binary_sha256'] = 'f' * 64
            elif kind == 'stale': second['journey']['finished_at'] = 1201
            elif kind == 'oversized': second['conditions']['huge'] = 'x' * 1048576
            elif kind == 'audit': second['journey']['protocol']['records'] *= 3
            with self.subTest(kind=kind), self.assertRaises(ValueError):
                self.collection_evaluate(current)
        with self.assertRaisesRegex(ValueError, 'count mismatch'):
            self.collection_evaluate(baseline=self.current)
        with self.assertRaisesRegex(ValueError, 'Overlapping/reused'):
            self.collection_evaluate(current=collection(self.current))

    def test_collection_never_hides_a_group_or_its_sample_floor(self):
        current = collection(self.current, 2)
        # Removing one direction from a full run invalidates its sampling proof.
        current['runs'][1]['journey']['sampling']['observations'].pop()
        with self.assertRaises(ValueError):
            self.collection_evaluate(current)
        original = latency.derive_samples
        def underfloor(receipt):
            samples = original(receipt)
            for sample in samples:
                if sample['required'] and sample['action'] == 'previous':
                    sample['refresh_class'] = 'mono_full_api_mode'
                    break
            return samples
        with patch.object(latency, 'derive_samples', side_effect=underfloor):
            result = self.collection_evaluate()
        self.assertEqual(result['state'], 'blocked')
        self.assertTrue(any('Insufficient individual samples' in reason for reason in result['reasons']))

    def test_nearest_rank_retains_individual_samples(self):
        result = latency.statistics(list(range(1, 21)))
        self.assertEqual((result['n'], result['p50'], result['p95'], result['max']), (20, 10, 19, 20))
        self.assertEqual(result['samples'], list(range(1, 21)))
        self.assertEqual(latency.statistics([2, 1])['p95'], 2)
        for samples in ([], [True], [float('nan')], [-1]):
            with self.subTest(samples=samples), self.assertRaises(ValueError):
                latency.statistics(samples)

    def test_real_ordered_wire_endpoints_and_required_groups(self):
        result = self.evaluate()
        self.assertEqual(result['state'], 'pass')
        self.assertEqual(len(result['comparisons']), 12)
        groups = [g for g in result['groups'] if g['required']]
        self.assertEqual(len(groups), 4)
        self.assertTrue(all(g['n'] == 20 and g['distribution'] == 'empirical' for g in groups))
        action = result['actions'][0]
        self.assertAlmostEqual(action['wrapper_completion_ms'], 8)
        self.assertAlmostEqual(action['protocol_request_to_terminal_ms'], 6)
        self.assertAlmostEqual(action['acknowledgement_ms']['ACCEPTED'], 2)
        self.assertAlmostEqual(action['acknowledgement_ms']['CONSUMED'], 4)
        self.assertEqual(result['physical_optical'], 'unmeasured')
        self.assertFalse(result['physical_optical_measurement'])
        public = json.dumps(result)
        for value in (fixtures.INSTALL['device'], fixtures.PLAN['media_sha256'], 'authored synthetic fixture'):
            self.assertNotIn(value, public)

    def test_null_reviewed_baseline_blocks_but_retains_measurements(self):
        # Exercise a missing approval even after the live policy pins a baseline.
        policy = copy.deepcopy(self.policy)
        policy['approved_baseline_sha256'] = None
        result = latency.evaluate_latency(self.current, policy, CONTRACT, 1200)
        self.assertEqual(result['state'], 'blocked')
        self.assertTrue(result['groups'])
        self.assertIn('No approved raw baseline SHA-256', result['reasons'])
        self.assertTrue(all(g['goals'][0]['within_goal'] is None
                            for g in result['groups'] if not g['required']))

    def test_original_journey_is_measurement_only_without_sampler(self):
        current = bundle(sampled=False)
        policy, raw = approved(current)
        result = self.evaluate(current, policy, raw)
        self.assertEqual(result['state'], 'blocked')
        self.assertIn('No validated ordinary-navigation sampling run', result['reasons'])
        self.assertTrue(all(g['distribution'] == 'provisional' for g in result['groups']))

    def test_regression_and_explicit_noise_bound(self):
        slower = bundle(factor=2)
        result = self.evaluate(slower)
        self.assertEqual(result['state'], 'regression')
        self.assertTrue(any(not c['within_limit'] for c in result['comparisons']))
        policy = copy.deepcopy(self.policy)
        for rule in policy['groups']:
            rule['noise_bound_ms'] = 9
        self.assertEqual(self.evaluate(slower, policy)['state'], 'pass')

    def test_goals_do_not_replace_stable_correctness_regression_policy(self):
        slower = bundle(factor=200)
        policy, raw = approved(slower)
        result = self.evaluate(slower, policy, raw)
        self.assertEqual(result['state'], 'pass')
        self.assertTrue(all(not g['goals'][-1]['within_goal']
                            for g in result['groups'] if g['required']))

    def test_goal_statistic_mapping_and_inclusive_thresholds(self):
        def goals_for(values, required=True):
            samples = [{'action_class': 'ordinary_navigation/next',
                        'refresh_class': 'gray_island_driver_tag', 'required': required,
                        **{endpoint: value for endpoint in latency.ENDPOINTS}} for value in values]
            return latency.summarize(samples, [500, 750, 1000])[0]['goals']
        goals = goals_for([450] * 10 + [700] * 9 + [900])
        self.assertEqual([(g['statistic'], g['measured_ms'], g['threshold_ms']) for g in goals],
                         [('p50', 450, 500), ('p95', 700, 750), ('max', 900, 1000)])
        self.assertTrue(all(g['within_goal'] and g['distribution_sufficient'] for g in goals))
        boundary = goals_for([500] * 10 + [750] * 9 + [1000])
        self.assertTrue(all(g['within_goal'] for g in boundary))
        exceeded = goals_for([501] * 10 + [751] * 9 + [1001])
        self.assertTrue(all(g['within_goal'] is False for g in exceeded))
        provisional = goals_for([900], required=False)
        self.assertTrue(all(g['within_goal'] is None and not g['distribution_sufficient'] for g in provisional))
        self.assertTrue(all(g['measured_ms'] == 900 for g in provisional))

    def test_changed_contract_is_never_promoted(self):
        with self.assertRaises(ValueError):
            latency.evaluate_latency(self.current, self.policy, CONTRACT + b' ', 1200, self.raw)
        policy = copy.deepcopy(self.policy)
        policy['contract_sha256'] = 'f' * 64
        with self.assertRaises(ValueError):
            self.evaluate(policy=policy)

    def test_wrong_baseline_hash_or_ambiguous_json_fails(self):
        with self.assertRaises(ValueError):
            self.evaluate(raw=self.raw + b' ')
        for raw in (b'{"journey":1,"journey":2}', b'{"journey":NaN}'):
            with self.subTest(raw=raw), self.assertRaises(ValueError):
                latency.decode_bundle(raw)
        with self.assertRaises(ValueError):
            latency.decode_bundle(b' ' * (1024 * 1024 + 1))

    def test_pinned_baseline_must_still_match_device_conditions_plan_and_procedure(self):
        for name in ('conditions', 'plan', 'procedure_sha256'):
            baseline = copy.deepcopy(self.current)
            if name == 'conditions':
                baseline['conditions']['power'] = 'Different authored condition'
            elif name == 'plan':
                baseline['plan']['media_sha256'] = 'f' * 64
                baseline['journey']['plan_sha256'] = journey.plan_digest(baseline['plan'])
            elif name == 'procedure_sha256':
                baseline[name] = 'f' * 64
                baseline['journey'][name] = 'f' * 64
            latency.validate_bundle(baseline, 1200)
            policy, raw = approved(self.current, baseline)
            with self.subTest(name=name), self.assertRaisesRegex(ValueError, 'device/media/plan/procedure'):
                self.evaluate(policy=policy, raw=raw)

    def test_pinned_baseline_from_a_different_device_is_rejected(self):
        install = {**fixtures.INSTALL, 'device': '000000000000002b'}
        responses = fixtures.responses

        def other_device(name):
            status, diagnostics = responses(name)
            return status, fixtures.changed_fields(diagnostics, {'device': install['device']})

        with patch.object(fixtures, 'responses', side_effect=other_device):
            baseline = bundle(install=install)
        latency.validate_bundle(baseline, 1200)
        policy, raw = approved(self.current, baseline)
        with self.assertRaisesRegex(ValueError, 'device/media/plan/procedure'):
            self.evaluate(policy=policy, raw=raw)

    def test_prior_image_requires_exact_approved_bundle_but_can_differ(self):
        baseline = copy.deepcopy(self.current)
        baseline['source_revision'] = 'a' * 40
        baseline['image_bytes'] -= 16
        baseline['expected'].update(build='a' * 12, binary_sha256='9' * 64, inputs_sha256='8' * 64)
        baseline['install'].update(**baseline['expected'], readback_sha256='9' * 64)
        baseline['journey']['identity'] = copy.deepcopy(baseline['install'])
        baseline['journey']['hello'] = baseline['journey']['hello'].replace('b' * 12, 'a' * 12)
        for record in baseline['journey']['protocol']['records']:
            if record['kind'] == 'HELLO' and record['direction'] == 'response':
                record['body'] = baseline['journey']['hello']
        policy, raw = approved(self.current, baseline)
        self.assertEqual(self.evaluate(policy=policy, raw=raw)['state'], 'pass')

    def test_archived_baseline_uses_recorded_review_time(self):
        current = copy.deepcopy(self.current)
        now = self.current['journey']['finished_at'] + journey.MAX_AGE + 500
        current['install']['installed_at'] = now - 100
        current['journey']['identity'] = copy.deepcopy(current['install'])
        current['journey'].update(started_at=now - 99, finished_at=now - 98)
        policy, raw = approved(current, self.current)
        self.assertEqual(latency.evaluate_latency(current, policy, CONTRACT, now, raw)['state'], 'pass')

        policy['review']['reviewed_at'] = self.current['install']['installed_at'] + journey.MAX_AGE
        self.assertEqual(latency.evaluate_latency(current, policy, CONTRACT, now, raw)['state'], 'pass')
        policy['review']['reviewed_at'] += 1
        with self.assertRaisesRegex(ValueError, 'Installation evidence is stale'):
            latency.evaluate_latency(current, policy, CONTRACT, now, raw)
        # A late review must also fail once the capture itself is over 24 hours old.
        policy['review']['reviewed_at'] = self.current['journey']['finished_at'] + journey.MAX_AGE + 1
        with self.assertRaisesRegex(ValueError, 'Installation evidence is stale'):
            latency.evaluate_latency(current, policy, CONTRACT, now, raw)

    def test_baseline_review_must_follow_both_runs(self):
        baseline = collection(self.current)
        first, second = (run['journey']['finished_at'] for run in baseline['runs'])
        with self.assertRaisesRegex(ValueError, 'Journey predates installation or is stale/unbounded'):
            self.collection_evaluate(baseline=baseline, reviewed_at=first)
        self.assertEqual(self.collection_evaluate(baseline=baseline, reviewed_at=second)['state'], 'pass')

    def test_candidate_remains_stale_even_if_fresh_at_baseline_review(self):
        now = self.current['install']['installed_at'] + journey.MAX_AGE + 1
        with self.assertRaisesRegex(ValueError, 'Installation evidence is stale'):
            latency.evaluate_latency(self.current, self.policy, CONTRACT, now, self.raw)

    def test_latency_clock_negative_controls(self):
        validate = latency.validate_evidence
        # Substituting capture time masks both late baseline review and stale candidates.
        def clock_at_capture(evidence, _):
            return validate(evidence, evidence['journey']['finished_at'])

        with patch.object(latency, 'validate_evidence', side_effect=clock_at_capture):
            for test in ('test_archived_baseline_uses_recorded_review_time',
                         'test_candidate_remains_stale_even_if_fresh_at_baseline_review'):
                result = unittest.TestResult()
                ReadingLatencyTest(test).run(result)
                self.assertTrue(result.failures, f'Freshness clock mutation escaped {test}')
                self.assertFalse(result.errors)

    def test_missing_invalid_or_future_review_time_rejects_pinned_baseline(self):
        for value in (None, '', '1200', True, -1, float('nan'), float('inf'), 1201, 10**400):
            policy = copy.deepcopy(self.policy)
            policy['review']['reviewed_at'] = value
            with self.subTest(value=value), self.assertRaisesRegex(ValueError, 'baseline review time'):
                self.evaluate(policy=policy)
        policy = copy.deepcopy(self.policy)
        del policy['review']['reviewed_at']
        with self.assertRaisesRegex(ValueError, 'Missing or unexpected reading evidence fields'):
            self.evaluate(policy=policy)

    def test_historical_aggregate_contract_is_not_a_comparison_baseline(self):
        policy = copy.deepcopy(self.policy)
        policy['approved_baseline_sha256'] = hashlib.sha256(CONTRACT).hexdigest()
        with self.assertRaises(ValueError):
            self.evaluate(policy=policy, raw=CONTRACT)
        self.assertEqual(latency.evaluate_latency(self.current, self.policy, CONTRACT, 1200)['state'], 'blocked')

    def test_changed_actual_sample_pair_cannot_mix_workloads(self):
        baseline = copy.deepcopy(self.current)
        receipt = baseline['journey']
        def shifted(body):
            if body.startswith('DIAG '):
                value = next(int(token.split('=')[1]) for token in body.split() if token.startswith('actual_character='))
                return fixtures.changed_fields(body, {'actual_character': value + 10})
            return body
        for record in receipt['protocol']['records']:
            record['body'] = shifted(record['body'])
        for operation in receipt['operations']:
            operation['responses'] = [shifted(body) for body in operation['responses']]
        for stage in receipt['stages']:
            stage['diagnostics'] = shifted(stage['diagnostics'])
        receipt['sampling']['initial']['diagnostics'] = shifted(receipt['sampling']['initial']['diagnostics'])
        for sample in receipt['sampling']['observations']:
            sample['diagnostics'] = shifted(sample['diagnostics'])
        # Both complete correctness journeys are valid; only pair equality fails.
        latency.validate_bundle(baseline, 1200)
        policy, raw = approved(self.current, baseline)
        with self.assertRaisesRegex(ValueError, 'anchors differ'):
            self.evaluate(policy=policy, raw=raw)

    def test_failed_correctness_never_produces_latency_pass(self):
        for field, value in (('terminal', 'failed'), ('simulation', True)):
            candidate = copy.deepcopy(self.current)
            candidate['journey'][field] = value
            with self.subTest(field=field), self.assertRaises(ValueError):
                self.evaluate(candidate)
        candidate = copy.deepcopy(self.current)
        candidate['journey']['sampling']['observations'][0]['diagnostics'] = 'DIAG available=0'
        with self.assertRaises(ValueError):
            self.evaluate(candidate)

    def test_capture_fields_order_identity_and_wrapper_bounds_fail_closed(self):
        mutations = ('missing', 'order', 'id', 'stage', 'action', 'start', 'finish', 'null', 'boot', 'session', 'ack')
        for mutation in mutations:
            candidate = copy.deepcopy(self.current)
            receipt = candidate['journey']
            action = receipt['latency']['actions'][0]
            records = [r for r in receipt['protocol']['records'] if r['request_id'] == action['request_id']]
            if mutation == 'missing': receipt['latency']['actions'].pop()
            elif mutation == 'order': receipt['latency']['actions'].reverse()
            elif mutation == 'id': action['request_id'] += 1
            elif mutation == 'stage': action['stage'] = 'home_finish'
            elif mutation == 'action': action['action'] = 'back'
            elif mutation == 'start': action['started'] = records[0]['monotonic'] + .001
            elif mutation == 'finish': action['finished'] = records[-1]['monotonic'] - .001
            elif mutation == 'null': action['finished'] = None
            elif mutation == 'boot': records[2]['boot'] += 1
            elif mutation == 'session': records[2]['session'] += 1
            else: records[1]['kind'] = 'CONSUMED'
            with self.subTest(mutation=mutation), self.assertRaises(ValueError):
                self.evaluate(candidate)

    def test_wrapper_excludes_followup_observations_and_prior_wire_work(self):
        for side in ('start', 'finish'):
            candidate = copy.deepcopy(self.current)
            action = candidate['journey']['latency']['actions'][0]
            records = candidate['journey']['protocol']['records']
            index = next(i for i, r in enumerate(records) if r['request_id'] == action['request_id'])
            if side == 'start':
                action['started'] = records[index - 1]['monotonic'] - .001
            else:
                action['finished'] = records[index + 4]['monotonic'] + .001
            with self.subTest(side=side), self.assertRaisesRegex(ValueError, 'overlaps'):
                self.evaluate(candidate)

    def test_literal_classification_no_visual_and_mixed_unknown(self):
        cases = [('8279_DIRECT_GRAY_DRF', 'gray_full_direct_driver_tag'),
                 ('8279_ISLAND_POF', 'gray_island_driver_tag'),
                 ('[EPD] displayBuffer mode=0 off=0', 'mono_full_api_mode'),
                 ('[EPD] displayBuffer mode=1 off=1', 'mono_half_api_mode'),
                 ('[EPD] displayBuffer mode=2 off=0', 'mono_fast_api_mode'),
                 ('prefix 8279_ISLAND_POF', 'unknown'), ('[EPD] displayBuffer mode=2 off=2', 'unknown')]
        for tag, expected in cases:
            with self.subTest(tag=tag):
                self.assertEqual(latency.classify_refresh([{'tag': tag}], 'RENDER_RETURN'), expected)
                self.assertEqual(latency.classify_refresh([{'tag': tag}], 'NO_VISUAL_CHANGE'), 'no_visual_change')
        self.assertEqual(latency.classify_refresh([], 'RENDER_RETURN'), 'unknown')
        self.assertEqual(latency.classify_refresh([{'tag': '8279_ISLAND_POF'}] * 2, 'RENDER_RETURN'), 'gray_island_driver_tag')
        self.assertEqual(latency.classify_refresh([{'tag': '8279_ISLAND_POF'}, {'tag': '8279_DIRECT_GRAY_DRF'}], 'RENDER_RETURN'), 'unknown')

    def test_sampled_panel_modes_do_not_depend_on_legacy_logs(self):
        for action in self.current['journey']['latency']['actions']:
            action['telemetry'] = []
        self.assertEqual(self.evaluate()['state'], 'pass')

    def mutate_panel(self, candidate, transform):
        receipt = candidate['journey']
        op = [op for op in receipt['operations'] if op['command'] == 'PANEL'][-1]
        body = transform(op['responses'][0])
        op['responses'] = [body]
        next(r for r in receipt['protocol']['records'] if r['request_id'] == op['request_id']
             and r['direction'] == 'response')['body'] = body

    def test_panel_fail_closed_controls(self):
        def entry_change(body, mode=0, reason=12, duration=10):
            prefix, encoded = body.split(' data=')
            raw = bytearray(base64.b64decode(encoded))
            struct.pack_into('<HBB', raw, len(raw) - 4, duration, mode, reason)
            return prefix + ' data=' + base64.b64encode(raw).decode()
        for transform in (
                lambda b: b.replace('version=1', 'version=2'),
                lambda b: b + ' trailing',
                lambda b: b.replace('data=', 'data=!'),
                lambda b: re.sub(r'next=([0-9]+)', lambda m: 'next=' + str(int(m[1]) + 1), b),
                lambda b: re.sub(r'next=([0-9]+)', lambda m: 'next=' + str(int(m[1]) - 1), b),
                lambda b: entry_change(b, mode=2),
                lambda b: entry_change(b, mode=128, duration=65535),
                lambda b: entry_change(b, reason=13),
                lambda b: entry_change(b, reason=12 + 64),
                lambda b: entry_change(b, reason=12 + 128),
                lambda b: entry_change(b, reason=12 + 192)):
            candidate = copy.deepcopy(self.current)
            self.mutate_panel(candidate, transform)
            with self.subTest(transform=transform), self.assertRaises(ValueError):
                self.evaluate(candidate)
        for mutation in ('session', 'boot', 'removed', 'order', 'schema'):
            candidate = copy.deepcopy(self.current)
            receipt = candidate['journey']
            if mutation == 'schema': receipt['sampling']['schema'] = 1
            elif mutation == 'removed':
                receipt['operations'] = [o for o in receipt['operations'] if o['command'] != 'PANEL']
                receipt['protocol']['records'] = [r for r in receipt['protocol']['records'] if r['kind'] != 'PANEL']
            elif mutation == 'order': receipt['operations'].reverse()
            else:
                next(r for r in receipt['protocol']['records'] if r['kind'] == 'PANEL')[mutation] += 1
            with self.subTest(mutation=mutation), self.assertRaises(ValueError):
                self.evaluate(candidate)

    def test_missing_refresh_plus_extra_later_cannot_preserve_attribution(self):
        receipt = self.current['journey']
        snapshots = [op for op in receipt['operations'] if op['command'] == 'PANEL']
        # First turn has zero refreshes, second has two: unchanged pair total.
        for op in snapshots[1:3]:
            body = snapshots[0]['responses'][0]
            op['responses'] = [body]
            next(r for r in receipt['protocol']['records'] if r['request_id'] == op['request_id']
                 and r['direction'] == 'response')['body'] = body
        with self.assertRaisesRegex(ValueError, 'Dropped or added PANEL refreshes'):
            self.evaluate()

    def test_contiguous_panel_sequences_wrap_at_u32(self):
        receipt = self.current['journey']
        for op in receipt['operations']:
            if op['command'] != 'PANEL': continue
            body = re.sub(r'next=([0-9]+)',
                          lambda m: 'next=' + str((int(m[1]) + 0xfffffff0) & 0xffffffff),
                          op['responses'][0])
            op['responses'] = [body]
            next(r for r in receipt['protocol']['records'] if r['request_id'] == op['request_id']
                 and r['direction'] == 'response')['body'] = body
        self.assertEqual(self.evaluate()['state'], 'pass')

    def test_rejected_panel_reader_refresh_cannot_admit(self):
        candidate = copy.deepcopy(self.current)
        def rejected(body):
            prefix, encoded = body.split(' data=')
            raw = bytearray(base64.b64decode(encoded))
            raw[-1] = 12 + 64
            return prefix + ' data=' + base64.b64encode(raw).decode()
        self.mutate_panel(candidate, rejected)
        with self.assertRaisesRegex(ValueError, 'Unsupported PANEL reader refresh'):
            self.evaluate(candidate)

    def test_panel_guard_removal_is_detected(self):
        original = journey.sampling.panel_bindings
        def unchecked(sampling, operations, require):
            def removed_guard(condition, message):
                if message != 'Unsupported PANEL reader refresh':
                    require(condition, message)
            return original(sampling, operations, removed_guard)
        control = ReadingLatencyTest('test_rejected_panel_reader_refresh_cannot_admit')
        result = unittest.TestResult()
        with patch.object(journey.sampling, 'panel_bindings', unchecked), \
                patch.object(latency, 'panel_bindings', unchecked):
            control.run(result)
        self.assertTrue(result.failures, 'PANEL guard removal escaped its focused controls')
        self.assertFalse(result.errors)

    def test_driver_telemetry_outside_press_or_unbounded_fails(self):
        for mutation in ('before', 'after', 'order', 'bound'):
            candidate = copy.deepcopy(self.current)
            action = candidate['journey']['latency']['actions'][0]
            if mutation == 'before': action['telemetry'][0]['monotonic'] = action['started']
            elif mutation == 'after': action['telemetry'][0]['monotonic'] = action['finished']
            elif mutation == 'order':
                action['telemetry'] += copy.deepcopy(action['telemetry'])
                action['telemetry'][1]['monotonic'] -= .001
            else: action['telemetry'] *= 2049
            with self.subTest(mutation=mutation), self.assertRaises(ValueError):
                self.evaluate(candidate)

    def test_complete_review_policy_and_minimum_for_every_observed_mode(self):
        for mutation in ('incomplete', 'duplicate', 'floor', 'noise', 'review', 'reason'):
            policy = copy.deepcopy(self.policy)
            if mutation == 'incomplete': policy['groups'].pop()
            elif mutation == 'duplicate': policy['groups'].append(copy.deepcopy(policy['groups'][0]))
            elif mutation == 'floor': policy['groups'][0]['min_samples'] = 19
            elif mutation == 'noise': policy['groups'][0]['noise_bound_ms'] = -1
            elif mutation == 'review': policy['review'] = None
            else: policy['review']['reason'] = ''
            if mutation == 'review':
                with self.assertRaisesRegex(ValueError, 'baseline review time'):
                    self.evaluate(policy=policy)
            elif mutation == 'incomplete':
                self.assertEqual(self.evaluate(policy=policy)['state'], 'blocked')
            else:
                with self.subTest(mutation=mutation), self.assertRaises(ValueError):
                    self.evaluate(policy=policy)
        policy = copy.deepcopy(self.policy)
        policy['groups'][0]['min_samples'] = 21
        self.assertEqual(self.evaluate(policy=policy)['state'], 'blocked')

    def test_one_new_mode_sample_cannot_be_promoted_to_p95(self):
        candidate = copy.deepcopy(self.current)
        receipt = candidate['journey']
        first = next(o for o in receipt['operations'] if o['command'] == 'PANEL')
        from dev_usb_panel_telemetry import decode_panel_ring
        sequence = decode_panel_ring(first['responses'][0])['next_sequence']
        for op in receipt['operations']:
            if op['command'] != 'PANEL': continue
            prefix, encoded = op['responses'][0].split(' data=')
            raw = bytearray(base64.b64decode(encoded))
            entries = decode_panel_ring(op['responses'][0])['entries']
            for i, entry in enumerate(entries):
                if entry['sequence'] == sequence: raw[i * 8 + 6] = 1
            body = prefix + ' data=' + base64.b64encode(raw).decode()
            op['responses'] = [body]
            next(r for r in receipt['protocol']['records'] if r['request_id'] == op['request_id']
                 and r['direction'] == 'response')['body'] = body
        policy, raw = approved(candidate)
        result = self.evaluate(candidate, policy, raw)
        self.assertEqual(result['state'], 'blocked')
        single = [g for g in result['groups'] if g['required'] and g['n'] == 1]
        self.assertEqual(len(single), 2)
        self.assertTrue(all(g['distribution'] == 'provisional' for g in single))
        self.assertTrue(any('Insufficient' in reason for reason in result['reasons']))


if __name__ == '__main__':
    unittest.main()
