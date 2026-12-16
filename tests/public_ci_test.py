"""The public workflow (.github/workflows/public-ci.yml): GitHub-hosted runners
only, jobs only in a public repository, first-party actions pinned to commits,
read-only but for the tag job and the nightly job; its host shards, which
together run exactly the tier's plan; the docs lane, which stands in for them
only on a docs pull request; and the hosted toolchain cache, never trusted over
its check."""
import hashlib
import json
import os
from pathlib import Path
import random
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'tools'))
sys.path.insert(0, str(ROOT / 'tests'))
import check as host_check
import ci_a4_toolchain
import ci_environment as setup
import ci_gate
import ci_hosted
import ci_persist
import docs_lane
from ci_toolchain import read_lock
from workflow_expression import PRIVATE, PUBLIC, trust_expression, where
import gate_plan
import gate_runner
import gate_tier
import release_tag
from release_tools import release_python

WORKFLOWS = ROOT / '.github/workflows'
# The standalone required check: the title becomes the merge subject.
TITLE_STEP = {'name': "The pull request's title, its merge subject",
              'env': {'PR_TITLE': '${{ github.event.pull_request.title }}'},
              'run': 'python3 -B tools/release_tools.py --pr-title "$PR_TITLE"'}
# Each tier's controls(script) for gate_plan.plan: a pull request's local tier
# adds the controls of the tests it changes.
TIERS = {'push': lambda script: False, 'full': None,
         'local': lambda script: script in ('installer_test.py', 'reader_turn_cost_test.py')}


def workflow(name):
    # The already required pinned release parser, not a new dependency.
    probe = 'import json,yaml,sys; print(json.dumps(yaml.load(open(sys.argv[1]),Loader=yaml.BaseLoader)))'
    return json.loads(subprocess.run([str(release_python()), '-I', '-B', '-c', probe, str(WORKFLOWS / name)],
                                     check=True, capture_output=True, text=True).stdout)


class PublicWorkflow(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.workflow, cls.private = workflow('public-ci.yml'), workflow('fresh-gates.yml')
        cls.text = (WORKFLOWS / 'public-ci.yml').read_text()
        cls.check = cls.workflow['jobs']['check']

    def step(self, name):
        return next(step for step in self.check['steps'] if step.get('name') == name)

    def test_triggers_permissions_and_github_hosted_runners_only(self):
        self.assertEqual(set(self.workflow['on']), {'pull_request', 'push', 'schedule', 'workflow_dispatch'})
        self.assertEqual(self.workflow['on']['workflow_dispatch'], '')  # no inputs
        self.assertEqual(self.workflow['on']['push'], {'branches': ['main']})
        # The gate compares a candidate with origin/main, so only pull requests into main.
        self.assertEqual(self.workflow['on']['pull_request']['branches'], ['main'])
        self.assertEqual(len(self.workflow['on']['schedule']), 1)  # The nightly full tier.
        self.assertNotIn('pull_request_target', self.text)
        self.assertEqual(self.workflow['permissions'], {'contents': 'read'})
        self.assertEqual(list(self.workflow['jobs']),
                         ['classify', 'check', 'a4-build', 'docs', 'gate', 'release-tag', 'nightly'])
        tokens = ('Tag the release if this run checked it', "Stamp main's tip with the nightly version",
                  'Push the nightly tag and publish its pre-release', "Start the site's build")
        for name, job in self.workflow['jobs'].items():
            self.assertEqual(job['runs-on'], 'ubuntu-24.04', name)
            self.assertEqual('permissions' in job, name in ('release-tag', 'nightly'), name)
            self.assertNotIn('continue-on-error', job, name)  # A required job that may fail would pass the gate.
            for step in job['steps']:
                self.assertNotIn('continue-on-error', step)
                text = json.dumps(step)
                self.assertEqual('github.token' in text or 'secrets.' in text, step.get('name') in tokens,
                                 step.get('name'))
        self.assertEqual(self.workflow['jobs']['release-tag']['permissions'], {'actions': 'read', 'contents': 'write'})
        self.assertEqual(self.workflow['jobs']['nightly']['permissions'], {'contents': 'write'})

    def test_every_action_is_first_party_and_pinned_to_its_locked_commit(self):
        tools, _ = setup.settings(ROOT, 'linux-x86_64')
        uses = [step['uses'] for job in self.workflow['jobs'].values() for step in job['steps'] if 'uses' in step]
        self.assertTrue(uses)
        for each in uses:
            name, revision = each.split('@')
            self.assertTrue(name.startswith('actions/'), each)
            self.assertEqual(revision, tools['actions'][name], each)
            self.assertRegex(revision, '^[0-9a-f]{40}$')

    def test_jobs_run_only_in_a_public_repository(self):
        base = {'success': True, 'cancelled': False, 'needs.gate.result': 'success',
                'repository': 'VargasDevelopment/newt', 'ref': 'refs/heads/main', 'actor': 'VargasDevelopment'}
        for name, job in self.workflow['jobs'].items():
            allowed = trust_expression(job['if'])
            # Each job in the lane that runs it (test_each_lane_runs_only_its_own_jobs).
            base['needs.classify.outputs.lane'] = 'docs' if name == 'docs' else 'full'
            with self.subTest(job=name):
                for event_name in ('push', 'pull_request', 'schedule', 'workflow_dispatch'):
                    self.assertFalse(allowed(where({**base, **PRIVATE}, event_name)), event_name)
                # A missing visibility never passes, on any event.
                self.assertFalse(allowed({**base, **PUBLIC, 'event_name': 'push', 'event.repository.private': None}))
                self.assertTrue(allowed(where({**base, **PUBLIC}, 'push')))
                writes = name in ('release-tag', 'nightly')
                for event_name in ('pull_request', 'schedule'):
                    self.assertEqual(allowed(where({**base, **PUBLIC}, event_name)), not writes, event_name)
                # A manual run gates main and publishes a nightly, but never tags.
                self.assertEqual(allowed(where({**base, **PUBLIC}, 'workflow_dispatch')), name != 'release-tag')
                if writes:  # only the owner's runs on main, in this repository
                    for other in ({'ref': 'refs/heads/feature'}, {'actor': 'someone'}, {'repository': 'someone/newt'}):
                        self.assertFalse(allowed(where({**base, **PUBLIC, **other}, 'push')), other)
        # Why the guards compare JSON text: GitHub's == coerces null to false.
        self.assertTrue(trust_expression('github.event.repository.private == false')(where(PRIVATE, 'schedule')))
        # fresh-gates.yml is the mirror image; tests/ci_workflow_test.py checks its jobs in full.
        for name, job in self.private['jobs'].items():
            accepted = {**base, 'event_name': 'push', **PRIVATE}
            self.assertTrue(trust_expression(job['if'])(accepted), name)
            self.assertFalse(trust_expression(job['if'])({**accepted, **PUBLIC}), name)

    def test_parts_are_every_host_shard_and_the_firmware_build(self):
        parts = self.check['strategy']['matrix']['part']
        count = len(parts) - 1
        self.assertEqual(parts, [f'{index}/{count}' for index in range(count)] + ['native'])
        self.assertEqual(self.check['name'], '${{ matrix.display_name }}')
        self.assertEqual(self.check['strategy']['matrix']['include'], [
            *({'part': f'{index}/7', 'display_name': f'Host tests (part {index+1} of 7)'} for index in range(7)),
            {'part': 'native', 'display_name': 'Firmware build'}])
        self.assertEqual(self.check['strategy']['fail-fast'], 'false')
        self.assertEqual(self.check['env']['PART'], '${{ matrix.part }}')
        gate = self.step('This part of the gate')
        self.assertEqual(gate['run'], 'python3 -B tools/ci_gate.py --expected-commit "$EXPECTED_COMMIT" --part "$PART"')
        python = Path(sys.executable)
        complete = ci_gate.commands(ROOT, python, 'push')
        host, *native = complete
        self.assertEqual(ci_gate.commands(ROOT, python, 'push', 'native'), native)
        for part in parts[:-1]:
            self.assertEqual(ci_gate.commands(ROOT, python, 'push', part), [(host[0], [*host[1], '--shard', part])])

    def test_required_check_names_stay_exact(self):
        jobs = {'gate': self.workflow['jobs']['gate'],
                'pr-title': workflow('pr-title.yml')['jobs']['pr-title']}
        def require_names(candidate):
            self.assertEqual({key: job.get('name', key) for key, job in candidate.items()},
                             {'gate': 'gate', 'pr-title': 'pr-title'})
        require_names(jobs)
        # Run the same check with each required context renamed: it must fail.
        for key in jobs:
            renamed = {**jobs, key: {**jobs[key], 'name': 'All checks passed'}}
            with self.subTest(context=key), self.assertRaises(AssertionError):
                require_names(renamed)

    def test_shards_run_every_phase_of_the_tier_exactly_once(self):
        count = len(self.check['strategy']['matrix']['part']) - 1
        measured = gate_tier.phase_seconds(ROOT, gate_tier.SHARD_SECONDS)
        self.assertTrue(measured)
        shuffled = dict(zip(measured, random.Random(74).sample(list(measured.values()), len(measured))))
        for tier, controls in TIERS.items():
            plan = gate_plan.plan('linux', tier == 'full', controls)
            for name, seconds in (('measured', measured), ('none', {}), ('shuffled', shuffled)):
                with self.subTest(tier=tier, seconds=name):
                    shards = [gate_tier.shard(plan, index, count, seconds) for index in range(count)]
                    ran = [phase.name for shard in shards for phase in shard]
                    self.assertCountEqual(ran, [phase.name for phase in plan])
                    for shard in shards:
                        self.assertTrue(shard)
                        gate_runner.prerequisites(shard)  # each phase's `after` phases are in its shard
                        self.assertEqual(shard, [phase for phase in plan if phase in shard])  # in plan order
        with self.assertRaises(ValueError):
            gate_tier.shard(plan, count, count, measured)

    def test_phases_sharing_a_uses_path_go_to_separate_shards(self):
        """`uses` serializes phases on one machine; separate jobs run them in parallel."""
        Phase, lock = gate_runner.Phase, ('.build/shared',)
        plan = [Phase('a', uses=lock), Phase('b', uses=lock), Phase('c'), Phase('d')]
        seconds = {'a': 50, 'b': 30, 'c': 100, 'd': 10}
        shards = [[phase.name for phase in gate_tier.shard(plan, index, 2, seconds)] for index in range(2)]
        self.assertEqual(shards, [['b', 'c'], ['a', 'd']])  # load alone would put b beside a
        # With no free shard left, the lightest takes the group.
        self.assertEqual([phase.name for phase in gate_tier.shard(plan, 0, 1, seconds)], ['a', 'b', 'c', 'd'])

    def test_check_runs_exactly_its_shard(self):
        """The real tools/check.py entry hands the runner its shard of the push plan."""
        ran = []
        def run(plan, *args, **kwargs):
            ran.append([phase.name for phase in plan])
            return {}
        arguments = ['check.py', '--tier', 'push', '--shard', '3/7', '--no-time-budget', '--profile', 'linux']
        with patch.object(sys, 'argv', arguments), patch.object(host_check, 'verify_source_pin'), \
                patch.object(host_check, 'phase_run'), patch.object(host_check.gate_runner, 'run', side_effect=run), \
                patch.object(host_check.gate_tier, 'save_phase_seconds'):
            host_check.main()
        expected = gate_tier.shard(gate_plan.plan('linux', False, TIERS['push']), 3, 7,
                                   gate_tier.phase_seconds(ROOT, gate_tier.SHARD_SECONDS))
        self.assertEqual(ran, [[phase.name for phase in expected]])

    def test_a_pull_request_takes_the_local_tier(self):
        with patch.dict(os.environ, {'GITHUB_EVENT_NAME': 'pull_request'}):
            self.assertEqual(gate_tier.ci_tier(ROOT, 'HEAD'), 'local')
        tier = self.step('Which tier this run takes (tools/gate_tier.py)')
        self.assertEqual(tier['id'], 'tier')
        self.assertIn('tier="$(python3 -B tools/gate_tier.py --ci-tier "$EXPECTED_COMMIT")"', tier['run'])

    def test_python_comes_from_the_locked_uv_wheel_and_the_private_runtime_check(self):
        record = next(item for item in read_lock(ROOT, 'linux-x86_64')['artifacts'] if item['filename'].startswith('uv-'))
        uv = self.step('Locked uv for workspace-local Python')['run']
        self.assertIn(record['url'], uv)
        self.assertIn(f'echo "{record["sha256"]}  $wheel" | sha256sum --check --strict', uv)
        runtime = next(step for step in self.private['jobs']['fresh-gates']['steps']
                       if step.get('name') == 'Exact managed Python and real runtime checks')
        self.assertEqual(self.step('Exact managed Python and real runtime checks'), runtime)

    def test_installer_packages_come_from_the_lockfile(self):
        install = self.step('Installer packages exactly as installer/pnpm-lock.yaml pins them')
        self.assertEqual(install['working-directory'], 'installer')
        self.assertIn('test "$(pnpm --version)" = 11.10.0', install['run'])
        self.assertEqual(install['run'].splitlines()[-1], 'pnpm install --frozen-lockfile')

    def test_caches_are_keyed_on_the_locks_and_only_trusted_runs_save(self):
        steps = self.check['steps']
        names = [step.get('name') for step in steps]
        restores = [step for step in steps if step.get('uses', '').startswith('actions/cache/restore@')]
        saves = [step for step in steps if step.get('uses', '').startswith('actions/cache/save@')]
        self.assertEqual(len(restores), 3)
        self.assertEqual(len(saves), 3)
        for restore in restores:  # each restore has its save, with the same paths and key
            save = next(save for save in saves if save['with']['key'] == restore['with']['key'])
            self.assertEqual(save['with']['path'], restore['with']['path'])
        self.assertEqual(self.step('Restore the raw locked archives')['with']['path'].splitlines(), list(ci_persist.RAW))
        for save in saves:
            self.assertTrue("github.event_name != 'pull_request'" in save['if']
                            or "github.event_name == 'push'" in save['if'], save['name'])
        for lock in ci_persist.LOCKS:
            for step in restores[:2]:
                self.assertIn(f"'{lock}'", step['with']['key'])
        trees = self.step('Restore the toolchains a fresh run made from these locks')
        # The release venv holds Newt's Commitizen plugin, so its source keys the trees too.
        for source in ci_persist.PLUGIN:
            self.assertIn(f"'{source}'", trees['with']['key'])
        self.assertEqual(trees['with']['path'].splitlines(), ['.toolchain', '!.toolchain/downloads', '.release-venv',
                                                         ci_hosted.RECORD])
        self.assertEqual(trees['if'], "steps.tier.outputs.tier != 'full'")
        # The fresh toolchains are saved before any gate can change them.
        self.assertLess(names.index('Save the fresh toolchains'), names.index('This part of the gate'))
        self.assertEqual(self.step('Locked native, release, LLVM and static OpenSSL toolchains')['run'],
                         'python3 -B tools/ci_hosted.py --expected-commit "$EXPECTED_COMMIT"')
        objects = self.step("Restore this part's host objects from main's latest run")['with']['path'].splitlines()
        store = '${{ github.workspace }}/../' + ci_persist.STORE.name
        self.assertEqual(objects, [f'{store}/host-objects', f'{store}/gate-phase-seconds.json'])

    def test_the_gate_job_runs_and_fails_unless_its_lanes_jobs_succeeded(self):
        """The real `if` and step, for each lane and each result GitHub gives a needed job."""
        jobs = self.workflow['jobs']
        self.assertEqual(release_tag.GATES['public-ci.yml'], 'gate')
        gate, tag = jobs['gate'], jobs['release-tag']
        self.assertEqual(gate['needs'], ['classify', 'check', 'a4-build', 'docs'])
        [step] = gate['steps']
        self.assertEqual(step['env'], {'NEEDS': '${{ toJSON(needs) }}'})
        base = {'repository': 'VargasDevelopment/newt', 'ref': 'refs/heads/main', 'actor': 'VargasDevelopment',
                **where(PUBLIC, 'push')}

        def passes(needs):
            return subprocess.run(['bash', '-c', step['run']], env={**os.environ, 'NEEDS': json.dumps(needs)},
                                  capture_output=True).returncode == 0

        def needs(lane, check, a4_build, docs, classify='success'):
            return {'classify': {'result': classify, 'outputs': {'lane': lane} if lane else {}},
                    'check': {'result': check, 'outputs': {}},
                    'a4-build': {'result': a4_build, 'outputs': {}},
                    'docs': {'result': docs, 'outputs': {}}}
        for result in ('success', 'failure', 'cancelled', 'skipped'):
            with self.subTest(check=result):
                # One lane's jobs are always skipped, so success() is false in every real run;
                # cancelled() holds when the run itself was cancelled.
                state = {**base, 'success': False, 'cancelled': result == 'cancelled'}
                # Cancelled runs stop at gate (concluding cancelled, not failure); every
                # non-cancelled outcome (success, failure, unexpected skip) runs gate so it can fail.
                self.assertEqual(trust_expression(gate['if'])(state), result != 'cancelled')
                passed = passes(needs('full', result, result, 'skipped'))
                self.assertEqual(passed, result == 'success')
                self.assertEqual(passes(needs('full', 'success', result, 'skipped')), result == 'success')
                self.assertEqual(passes(needs('full', result, 'success', 'skipped')), result == 'success')
                self.assertEqual(passes(needs('docs', 'skipped', 'skipped', result)), result == 'success')
                # The tag job runs only after the gate job itself succeeded. success() is false in
                # every real run, since one lane's jobs are always skipped, so it cannot decide.
                gate_result = 'success' if passed else ('cancelled' if result == 'cancelled' else 'failure')
                self.assertEqual(trust_expression(tag['if'])(
                    {**base, 'success': False, 'cancelled': result == 'cancelled',
                     'needs.gate.result': gate_result}), passed)
        # Non-cancelled classify/check/a4-build/docs failures or unexpected skips still run and fail gate.
        non_cancelled = {**base, 'success': False, 'cancelled': False}
        self.assertTrue(trust_expression(gate['if'])(non_cancelled))
        for lane, check, a4_build, docs, classify in (
            ('full', 'failure', 'success', 'skipped', 'success'),
            ('full', 'success', 'failure', 'skipped', 'success'),
            ('full', 'skipped', 'success', 'skipped', 'success'),
            ('full', 'success', 'skipped', 'skipped', 'success'),
            ('full', 'skipped', 'skipped', 'skipped', 'success'),
            ('docs', 'skipped', 'skipped', 'failure', 'success'),
            ('docs', 'skipped', 'skipped', 'skipped', 'success'),
            ('docs', 'skipped', 'success', 'success', 'success'),
            ('docs', 'skipped', 'failure', 'success', 'success'),
            ('full', 'skipped', 'skipped', 'skipped', 'failure'),
            (None, 'skipped', 'skipped', 'skipped', 'failure'),
            (None, 'skipped', 'skipped', 'skipped', 'skipped'),
        ):
            with self.subTest(lane=lane, check=check, a4_build=a4_build, docs=docs, classify=classify):
                self.assertFalse(passes(needs(lane, check, a4_build, docs, classify)))
        # Controls: always() would run gate on a cancelled run (reporting a false failure),
        # while dropping the status function would apply implicit success() and skip gate on failures.
        self.assertIn('!cancelled()', gate['if'])
        self.assertTrue(trust_expression(gate['if'].replace('!cancelled()', 'always()'))(
            {**base, 'success': False, 'cancelled': True}))
        self.assertFalse(trust_expression(gate['if'].replace('!cancelled() && ', ''))(non_cancelled))
        # Only the lane's own jobs stand for the gate: the other lane's jobs never pass it.
        self.assertFalse(passes(needs('docs', 'success', 'success', 'skipped')))
        self.assertFalse(passes(needs('full', 'skipped', 'skipped', 'success')))
        self.assertFalse(passes(needs('docs', 'success', 'success', 'success')))
        # No lane, an unknown lane or a failed classification passes nothing.
        for lane, classify in ((None, 'success'), ('other', 'success'), ('full', 'failure'), (None, 'failure')):
            self.assertFalse(passes(needs(lane, 'success', 'success', 'skipped', classify)), (lane, classify))
        # A gate with nothing to judge does not pass either.
        self.assertFalse(passes({}))

    def test_each_lane_runs_only_its_own_jobs(self):
        """check and a4-build run only in the full lane, docs only in the docs lane."""
        jobs = self.workflow['jobs']
        self.assertEqual(jobs['check']['needs'], 'classify')
        self.assertEqual(jobs['a4-build']['needs'], 'classify')
        self.assertEqual(jobs['docs']['needs'], 'classify')
        self.assertEqual(jobs['classify']['outputs'], {'lane': '${{ steps.lane.outputs.lane }}'})
        state = {'success': True, 'cancelled': False, **where(PUBLIC, 'pull_request')}
        for lane in ('full', 'docs', None, ''):
            for name in ('check', 'a4-build', 'docs'):
                runs = trust_expression(jobs[name]['if'])({**state, 'needs.classify.outputs.lane': lane})
                self.assertEqual(runs, lane == {'check': 'full', 'a4-build': 'full', 'docs': 'docs'}[name],
                                 (name, lane))
        classify = {step.get('name'): step for step in jobs['classify']['steps']}['Docs lane or full gate']
        self.assertEqual(classify['id'], 'lane')
        self.assertEqual(classify['env'], {'BASE': '${{ github.event.pull_request.base.sha }}',
                                           'HEAD': '${{ github.event.pull_request.head.sha }}'})
        self.assertIn('git show "$BASE:tools/docs_lane.py"', classify['run'])
        # Every event but a pull request takes the full gate, so release-tag and nightly never see a docs lane.
        for event in ('push', 'schedule', 'workflow_dispatch'):
            self.assertEqual(docs_lane.lane(ROOT, event, 'a' * 40, 'b' * 40)[0], 'full')

    def test_a_pull_request_runs_its_bases_classifier_never_its_own(self):
        """The real classify step in a scratch repository: a pull request that rewrites the
        classifier to choose the docs lane still takes the full gate."""
        [step] = [step for step in self.workflow['jobs']['classify']['steps'] if step.get('id') == 'lane']
        with tempfile.TemporaryDirectory() as directory:
            root, temp = Path(directory) / 'repo', Path(directory) / 'temp'
            temp.mkdir()
            (root / 'tools').mkdir(parents=True)
            (root / 'docs').mkdir()

            def commit(files, start=None):
                if start:
                    git('checkout', '-q', '--detach', start)
                for name, text in files.items():
                    (root / name).write_text(text)
                git('add', '-A')
                git('commit', '-q', '-m', 'change')
                return git('rev-parse', 'HEAD')

            def git(*arguments):
                return subprocess.run(['git', '-c', 'user.name=t', '-c', 'user.email=t' + chr(64) + 't.invalid',
                                       '-c', 'commit.gpgsign=false', *arguments], cwd=root, check=True,
                                      capture_output=True, text=True).stdout.strip()

            def lane(event, base, head):
                output = temp / 'output'
                output.write_text('')
                subprocess.run(['bash', '-e', '-c', step['run']], cwd=root, check=True, capture_output=True,
                               env={**os.environ, 'GITHUB_EVENT_NAME': event, 'BASE': base, 'HEAD': head,
                                    'GITHUB_OUTPUT': str(output), 'RUNNER_TEMP': str(temp)})
                return output.read_text().strip()

            git('init', '-q')
            bare = commit({'README.md': 'Newt.\n', 'tools/run.py': 'print()\n'})
            base = commit({'tools/docs_lane.py': (ROOT / 'tools/docs_lane.py').read_text()})
            docs = commit({'docs/CI.md': 'Words.\n'}, base)
            forged = commit({'tools/run.py': 'print(1)\n',
                             'tools/docs_lane.py': "print('lane=docs')\n"}, base)
            self.assertEqual(lane('pull_request', base, docs), 'lane=docs')  # control: the base's copy decides
            self.assertEqual(lane('pull_request', base, forged), 'lane=full')
            self.assertEqual(lane('pull_request', bare, docs), 'lane=full')  # no classifier at the base
            self.assertEqual(lane('push', '', forged), 'lane=full')  # checked out: the forged copy
            self.assertEqual(lane('workflow_dispatch', base, docs), 'lane=full')

    def test_the_docs_job_sets_up_as_the_check_job_and_runs_the_docs_lane(self):
        job = self.workflow['jobs']['docs']
        names = [step['name'] for step in job['steps']]
        steps = {step['name']: step for step in job['steps']}
        prepare = names.index('Pinned release tools alone (tools/ci_environment.py)')
        for name in names[:prepare]:
            self.assertEqual(steps[name], self.step(name), name)
        self.assertEqual(names[:prepare], ['Check out the exact commit, complete release history and release tags',
                                           'Locked uv for workspace-local Python',
                                           'Exact managed Python and real runtime checks'])
        shared = set(self.check['env']) - {'EXPECTED_COMMIT', 'PART', 'NEWT_RUST_ACQUISITION_APPROVED'}
        self.assertEqual(set(job['env']), shared | {'EXPECTED_COMMIT', 'BASE'})
        self.assertEqual({key: job['env'][key] for key in shared}, {key: self.check['env'][key] for key in shared})
        self.assertEqual(job['env']['EXPECTED_COMMIT'], '${{ github.event.pull_request.head.sha }}')
        self.assertEqual(job['env']['BASE'], '${{ github.event.pull_request.base.sha }}')
        self.assertEqual([steps[name]['run'] for name in names[prepare:]],
                         ['python3 -B tools/ci_environment.py --prepare-release',
                          'python3 -B tools/docs_lane.py check --base "$BASE"'])

    def test_standalone_title_check_runs_on_every_edit_without_skips_or_cancellation(self):
        title = workflow('pr-title.yml')
        docs = self.workflow['jobs']['docs']
        # Reuse only the already-pinned Python and release-tools bootstrap.
        environment = {key: value for key, value in docs['env'].items() if key != 'BASE'}
        checkout = {'name': "Check out the pull request's head", 'uses': docs['steps'][0]['uses'],
                    'with': {'ref': '${{ env.EXPECTED_COMMIT }}', 'fetch-depth': '1',
                             'persist-credentials': 'false', 'set-safe-directory': 'false'}}
        expected = {'name': 'Pull request title',
                    'on': {'pull_request': {'branches': ['main'],
                           'types': ['opened', 'synchronize', 'reopened', 'edited']}},
                    'permissions': {'contents': 'read'},
                    'jobs': {'pr-title': {'name': 'pr-title', 'runs-on': 'ubuntu-24.04',
                             'timeout-minutes': '10', 'env': environment,
                             'steps': [checkout, *docs['steps'][1:4], TITLE_STEP]}}}
        def checked(candidate):
            return candidate == expected
        self.assertTrue(checked(title))
        # An absent trigger, skipped step/job, or cancelled run must not satisfy it.
        for event in ('opened', 'synchronize', 'reopened', 'edited'):
            changed = json.loads(json.dumps(title))
            changed['on']['pull_request']['types'].remove(event)
            self.assertFalse(checked(changed), event)
        for change in ('job-if', 'step-if', 'paths', 'concurrency', 'continue-on-error', 'missing-title'):
            changed = json.loads(json.dumps(title))
            job = changed['jobs']['pr-title']
            if change == 'job-if': job['if'] = 'false'
            elif change == 'step-if': job['steps'][-1]['if'] = 'false'
            elif change == 'paths': changed['on']['pull_request']['paths'] = ['docs/**']
            elif change == 'concurrency': changed['concurrency'] = {'group': 'title', 'cancel-in-progress': 'true'}
            elif change == 'continue-on-error': job['continue-on-error'] = 'true'
            else: job['steps'].pop()
            self.assertFalse(checked(changed), change)
        self.assertEqual(self.workflow['on']['pull_request']['types'], ['opened', 'synchronize', 'reopened'])
        self.assertNotIn('--pr-title', self.text)
        self.assertEqual(self.workflow['concurrency'], {
            'group': '${{ github.workflow }}-${{ github.event.pull_request.number || github.run_id }}',
            'cancel-in-progress': 'true'})

    def test_the_nightly_job_builds_and_publishes_after_the_gate_as_releases_are_built(self):
        jobs = self.workflow['jobs']
        job = jobs['nightly']
        self.assertEqual(job['needs'], 'gate')
        # Every queued run waits its turn: a later-queued stale run never replaces the current one.
        self.assertEqual(job['concurrency'], {'group': 'nightly', 'cancel-in-progress': 'false', 'queue': 'max'})
        base = {'repository': 'VargasDevelopment/newt', 'ref': 'refs/heads/main', 'actor': 'VargasDevelopment',
                'cancelled': False, **where(PUBLIC, 'push')}
        # It runs after a passed gate although the skipped docs job makes success() false, never without one.
        for gate, cancelled in (('success', False), ('failure', False), ('skipped', False), ('success', True)):
            state = {**base, 'success': False, 'cancelled': cancelled, 'needs.gate.result': gate}
            self.assertEqual(trust_expression(job['if'])(state), gate == 'success' and not cancelled, (gate, cancelled))
        # Its setup is the check job's own, step for step, and it saves no cache.
        steps = {step['name']: step for step in job['steps']}
        names = [step['name'] for step in job['steps']]
        stamp = names.index("Stamp main's tip with the nightly version")
        for name in names[:stamp - 1]:
            self.assertEqual(steps[name], self.step(name), name)
        a4_build = {step['name']: step for step in jobs['a4-build']['steps']}
        self.assertEqual(names[stamp - 1], 'Reject unavailable A4 runtime or changed source before acquisition')
        self.assertEqual(steps[names[stamp - 1]], a4_build[names[stamp - 1]])
        shared = set(self.check['env']) - {'EXPECTED_COMMIT', 'PART'}
        self.assertEqual(set(job['env']), shared | {'EXPECTED_COMMIT', 'NIGHTLY_TARGETS'})
        self.assertEqual(job['env']['NIGHTLY_TARGETS'], 'xteink-x3,eego-a4')
        self.assertEqual({key: job['env'][key] for key in shared}, {key: self.check['env'][key] for key in shared})
        self.assertEqual(job['env']['EXPECTED_COMMIT'], '${{ github.sha }}')
        self.assertFalse(any(step.get('uses', '').startswith('actions/cache/save@') for step in job['steps']))
        self.assertEqual(names[stamp:], ["Stamp main's tip with the nightly version",
                                         'Restore the raw locked A4 and PlatformIO archives',
                                         'Prepare the locked EEGO A4 ESP32-S3 toolchain',
                                         'Compare unstamped and stamped firmware image sizes',
                                         'Push the nightly tag and publish its pre-release',
                                         "Start the site's build",
                                         'Verify the live test pointers against the published manifests'])
        raw, prepare, sizes = job['steps'][stamp + 1:stamp + 4]
        self.assertEqual(raw, {**a4_build[raw['name']], 'if': "steps.stamp.outputs.version != ''"})
        self.assertEqual(prepare['run'], 'python3 -B tools/ci_a4_toolchain.py --prepare --expected-commit "$EXPECTED_COMMIT"')
        self.assertEqual(sizes['env'], {'A4_COMPILER_STORE': '${{ github.workspace }}/' + ci_a4_toolchain.STORE_DIR})
        # Only a manual run forces a nightly with no image change.
        run = steps["Stamp main's tip with the nightly version"]['run']
        self.assertIn('if [[ "$GITHUB_EVENT_NAME" == workflow_dispatch ]]; then force=(--force); fi', run)
        self.assertIn('python3 -B tools/nightly.py stamp --repository "$GITHUB_REPOSITORY" --targets "$NIGHTLY_TARGETS" "${force[@]}" >> '
                      '"$GITHUB_OUTPUT"', run)
        # Each build uses the gate's command for that target.
        compare = steps['Compare unstamped and stamped firmware image sizes']['run']
        build = [line for line in compare.splitlines() if line.startswith('python3 -B tools/firmware-build.py ')]
        self.assertEqual([line for line in compare.splitlines() if 'firmware-build-a4.py' in line],
                         ['.toolchain/platformio/penv/bin/python -B tools/firmware-build-a4.py --wifi-update'] * 2)
        python = Path(sys.executable)
        self.assertEqual([command for _, command in ci_gate.commands(ROOT, python, 'push', 'native')],
                         [[str(python), flag, str(ROOT / script), *rest] for _, flag, script, *rest in map(str.split, build)])
        # The stamp reads releases; the publish pushes the tag itself, after every check.
        self.assertEqual(steps["Stamp main's tip with the nightly version"]['env']['GH_TOKEN'], '${{ github.token }}')
        publish = steps['Push the nightly tag and publish its pre-release']
        self.assertEqual(publish['env'], {'GH_TOKEN': '${{ github.token }}'})
        self.assertEqual(publish['id'], 'publish')
        self.assertEqual(publish['run'].splitlines()[-1],
                         'python3 -B tools/release_publish.py --prerelease --targets "$NIGHTLY_TARGETS" --publish')
        self.assertNotIn('git push', publish['run'])
        for name in names[stamp + 1:-2]:
            self.assertEqual(steps[name]['if'], "steps.stamp.outputs.version != ''", name)
        hook, verify = job['steps'][-2:]
        for step in (hook, verify):
            self.assertEqual(step['if'], "steps.publish.outputs.version != ''")
        self.assertEqual(json.dumps(self.workflow).count('secrets.'), 1)
        self.assertEqual(hook, {**workflow('readnewt.yml')['jobs']['rebuild']['steps'][-2], 'if': hook['if']})
        self.assertEqual(verify['env'], {'VERSION': '${{ steps.publish.outputs.version }}',
                                         'X3_SHA': '${{ steps.publish.outputs.xteink-x3 }}',
                                         'A4_SHA': '${{ steps.publish.outputs.eego-a4 }}'})

    def test_nightly_compare_detects_a_variable_length_version_copy(self):
        build = next(step['run'] for step in self.workflow['jobs']['nightly']['steps']
                     if step['name'] == 'Compare unstamped and stamped firmware image sizes')
        build = build.replace('.toolchain/platformio/penv/bin/python -B', 'python3 -B')
        # The native job builds real images. Here exercise its comparison
        # with two descriptors and, in the control, one extra unpadded label.
        fake_build = '''
git() {
    case "$1" in
        rev-parse) echo stamped ;;
        switch) revision="$3" ;;
        *) exit 2 ;;
    esac
}
python3() {
    local version=0.2.0 image
    case "$2" in
        tools/firmware-build.py) image=.pio/regional-dev-usb/build/newt_x3/firmware.bin ;;
        tools/firmware-build-a4.py) image=.build/a4-wifi-update/build/newt_a4/firmware.bin ;;
        *) exit 2 ;;
    esac
    if [[ "$revision" == stamped ]]; then version=10.10.11-dev.2611222359; fi
    mkdir -p "$(dirname "$image")"
    printf '%-32s%-24s' "$version" "$version" > "$image"
    if [[ "$EXTRA_COPY" == "$2" ]]; then printf 'Version: %s' "$version" >> "$image"; fi
}
'''
        with tempfile.TemporaryDirectory() as directory:
            for extra_copy, status in [('no', 0), ('tools/firmware-build.py', 1), ('tools/firmware-build-a4.py', 1)]:
                with self.subTest(extra_copy=extra_copy):
                    result = subprocess.run(['bash', '-c', fake_build + build], cwd=directory,
                                            env={**os.environ, 'EXPECTED_COMMIT': 'main',
                                                 'EXTRA_COPY': extra_copy},
                                            capture_output=True, text=True)
                    self.assertEqual(result.returncode, status, result.stderr)
                    self.assertIn('before stamp:', result.stdout)

    def test_only_fixed_fields_hold_the_firmware_version(self):
        # The nightly's size compare catches a variable-length version copy only after merge; this
        # catches it in the PR. The image reads the version from the fixed descriptor fields alone.
        def holders(root, paths):
            return {path for path in paths if path.endswith(('.rs', '.c', '.cc', '.cpp', '.h', '.hpp', '.ino'))
                    and any(name in (root / path).read_text(errors='replace')
                            for name in ('NEWT_FIRMWARE_VERSION', 'CARGO_PKG_VERSION'))}
        fixed = {'rust/firmware/native/app_descriptor.h', 'rust/firmware/native/firmware_version.h',
                 'rust/host/preview/fakes/partitions.c'}
        tracked = subprocess.run(['git', 'ls-files', '-z', '--', 'rust'], cwd=ROOT, check=True,
                                 capture_output=True, text=True).stdout.split('\0')
        self.assertEqual(holders(ROOT, [path for path in tracked if path]), fixed)
        with tempfile.TemporaryDirectory() as directory:  # control: a new label copy is caught
            label = Path(directory) / 'rust/device-ui/src/about.rs'
            label.parent.mkdir(parents=True)
            label.write_text('const LABEL: &str = concat!("Version: ", env!("NEWT_FIRMWARE_VERSION"));\n')
            self.assertEqual(holders(Path(directory), ['rust/device-ui/src/about.rs']),
                             {'rust/device-ui/src/about.rs'})

    def test_only_fixed_opaque_fields_hold_build_metadata(self):
        # Compile-time env!("NEWT_DEV_BUILD_ID"/"NEWT_DEV_BUILD_DATE") in arbitrary firmware code
        # lets LLVM fold dates/IDs into value-dependent instructions or mergeable .rodata strings,
        # breaking unstamped-vs-stamped image size invariance.
        def holders(root, paths):
            return {path for path in paths if path.endswith(('.rs', '.c', '.cc', '.cpp', '.h', '.hpp', '.ino'))
                    and any(name in (root / path).read_text(errors='replace')
                            for name in ('NEWT_DEV_BUILD_ID', 'NEWT_DEV_BUILD_DATE'))}

        def opaque_metadata_violations(source):
            violations = []
            text_static = re.search(r'(?ms)^static\s+BUILD_TEXT:\s*BuildText\s*=\s*BuildText\s*\{.*?^\};', source)
            meta_static = re.search(r'(?ms)^static\s+BUILD_METADATA:\s*BuildMetadata\s*=\s*\{.*?^\};', source)
            if not text_static:
                violations.append('missing static BUILD_TEXT')
            if not meta_static:
                violations.append('missing static BUILD_METADATA')
            outside = source
            for match in (text_static, meta_static):
                if match:
                    outside = outside.replace(match.group(0), '', 1)
            if re.search(r'\bNEWT_DEV_BUILD_(?:ID|DATE)\b', outside):
                violations.append('build metadata macro used outside fixed statics')
            if re.search(r'\bBUILD_TEXT\b', outside):
                violations.append('direct read of BUILD_TEXT outside BUILD_METADATA')
            if 'core::hint::black_box(&BUILD_METADATA)' not in outside:
                violations.append('missing black_box opaque read of BUILD_METADATA')
            elif re.search(r'\bBUILD_METADATA\b', outside.replace('core::hint::black_box(&BUILD_METADATA)', '')):
                violations.append('direct read of BUILD_METADATA without black_box')
            return violations

        fixed = {'rust/firmware/app_dev.rs', 'rust/firmware/native/app_descriptor.h'}
        tracked = subprocess.run(['git', 'ls-files', '-z', '--', 'rust'], cwd=ROOT, check=True,
                                 capture_output=True, text=True).stdout.split('\0')
        self.assertEqual(holders(ROOT, [path for path in tracked if path]), fixed)
        app_dev = (ROOT / 'rust/firmware/app_dev.rs').read_text()
        self.assertEqual(opaque_metadata_violations(app_dev), [])
        with tempfile.TemporaryDirectory() as directory:  # controls: leaks and removed barriers are caught
            online = Path(directory) / 'rust/firmware/update_online_runtime.rs'
            online.parent.mkdir(parents=True)
            online.write_text('let d = concat!(env!("NEWT_DEV_BUILD_DATE"), "\\0");\n')
            self.assertEqual(holders(Path(directory), ['rust/firmware/update_online_runtime.rs']),
                             {'rust/firmware/update_online_runtime.rs'})
            self.assertIn('build metadata macro used outside fixed statics', opaque_metadata_violations(
                app_dev + '\npub const BUILD_ID: &str = env!("NEWT_DEV_BUILD_ID");\n'))
            self.assertIn('build metadata macro used outside fixed statics', opaque_metadata_violations(
                app_dev + '\npub fn leak() -> &\'static str { env!("NEWT_DEV_BUILD_ID") }\n'))
            self.assertIn('missing black_box opaque read of BUILD_METADATA', opaque_metadata_violations(
                app_dev.replace('core::hint::black_box(&BUILD_METADATA)', '&BUILD_METADATA')))
            self.assertIn('direct read of BUILD_TEXT outside BUILD_METADATA', opaque_metadata_violations(
                app_dev + '\nfn bypass() -> &\'static [u8] { &BUILD_TEXT.id }\n'))

    def test_a4_build_job_is_blocking_locked_and_required_by_gate(self):
        """Firmware build (eego-a4) runs in parallel with X3 and is required by gate in the full lane."""
        jobs = self.workflow['jobs']
        job = jobs['a4-build']
        self.assertEqual(job['name'], 'Firmware build (eego-a4)')
        self.assertEqual(job['needs'], 'classify')
        self.assertEqual(job['if'], self.check['if'])
        self.assertNotIn('continue-on-error', job)
        self.assertNotIn('permissions', job)
        self.assertIn('a4-build', jobs['gate']['needs'])
        self.assertEqual(jobs['gate']['needs'], ['classify', 'check', 'a4-build', 'docs'])

        # Decoupled from unrelated X3 host prerequisites (LLVM, OpenSSL, C3 Rust, release venv/locks).
        self.assertEqual(job['timeout-minutes'], '70')
        self.assertNotIn('NEWT_RUST_ACQUISITION_APPROVED', job['env'])
        self.assertNotIn('ci_hosted.py', json.dumps(job))
        self.assertNotIn('ci_environment.py', json.dumps(job))
        shared_env = {k: v for k, v in self.check['env'].items()
                      if k not in ('PART', 'NEWT_RUST_ACQUISITION_APPROVED')}
        self.assertEqual(job['env'], shared_env)
        steps = {step['name']: step for step in job['steps']}
        names = [step['name'] for step in job['steps']]
        preflight_idx = names.index('Reject unavailable A4 runtime or changed source before acquisition')
        for name in names[:preflight_idx]:
            self.assertEqual(steps[name], self.step(name), name)
        self.assertEqual(steps['Reject unavailable A4 runtime or changed source before acquisition']['run'],
                         'python3 -B tools/ci_a4_toolchain.py --check-host')
        self.assertEqual(steps['Which tier this run takes (tools/gate_tier.py)'],
                         self.step('Which tier this run takes (tools/gate_tier.py)'))

        # Dedicated A4 + PlatformIO caches are keyed on their locks and saved only on non-PR runs before build.
        saves = [step for step in job['steps'] if step.get('uses', '').startswith('actions/cache/save@')]
        self.assertEqual([step['name'] for step in saves], [
            'Save the raw locked A4 and PlatformIO archives',
            'Save the fresh A4 PlatformIO and S3 toolchains',
        ])
        for save in saves:
            self.assertIn("github.event_name != 'pull_request'", save['if'], save['name'])
        store_restore = steps['Restore the A4 PlatformIO and S3 toolchains a fresh run made from these locks']
        self.assertEqual(store_restore['if'], "steps.tier.outputs.tier != 'full'")
        self.assertEqual(store_restore['with']['path'].splitlines(),
                         [ci_a4_toolchain.PIO_DIR, ci_a4_toolchain.STORE_DIR, ci_a4_toolchain.RECORD_PATH])
        for locked in (*ci_a4_toolchain.STAMPED, *ci_a4_toolchain.PIO_LOCKS):
            self.assertIn(f"'{locked}'", store_restore['with']['key'])
        raw_restore = steps['Restore the raw locked A4 and PlatformIO archives']
        self.assertEqual(raw_restore['with']['path'].splitlines(),
                         [ci_a4_toolchain.PIO_RAW_CACHE, ci_a4_toolchain.RAW_CACHE])
        for locked in (ci_a4_toolchain.LOCK_PATH, 'docs/toolchain-linux-lock.json'):
            self.assertIn(f"'{locked}'", raw_restore['with']['key'])
        self.assertLess(names.index('Save the fresh A4 PlatformIO and S3 toolchains'),
                        names.index('EEGO A4 firmware builds (offline and Wi-Fi/Update)'))

        prepare = steps['Locked PlatformIO and EEGO A4 ESP32-S3 toolchains']
        self.assertEqual(prepare['timeout-minutes'], '45')
        self.assertEqual(prepare['run'],
                         'python3 -B tools/ci_a4_toolchain.py --prepare --with-platformio --expected-commit "$EXPECTED_COMMIT"')
        build = steps['EEGO A4 firmware builds (offline and Wi-Fi/Update)']
        self.assertEqual(build['env'], {'A4_COMPILER_STORE': '${{ github.workspace }}/' + ci_a4_toolchain.STORE_DIR})
        self.assertEqual(build['run'], 'python3 -B tools/ci_gate.py --expected-commit "$EXPECTED_COMMIT" --part eego-a4')

    def test_the_release_tag_job_tags_like_fresh_gates(self):
        jobs, private = self.workflow['jobs'], self.private['jobs']
        tag, expected = jobs['release-tag'], private['release-tag']
        self.assertEqual(tag['needs'], 'gate')
        self.assertEqual(tag['env'], {'EXPECTED_COMMIT': '${{ github.sha }}'})
        self.assertEqual(tag['steps'], expected['steps'])


class HostedToolchains(unittest.TestCase):
    """tools/ci_hosted.py with a stand-in materialization."""
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        for lock in ci_persist.STAMPED:
            (self.root / lock).parent.mkdir(parents=True, exist_ok=True)
            (self.root / lock).write_text('{}\n')
        (self.root / '.build').mkdir()
        self.made = 0

    def materialize(self, command, **kwargs):
        if command[2:] == list(ci_persist.PREPARE[0]):
            self.made += 1
            for name in ('.toolchain/llvm/bin/clang', '.release-venv/bin/python'):
                (self.root / name).parent.mkdir(parents=True, exist_ok=True)
                (self.root / name).write_text(f'made {self.made}\n')

    def prepare(self, tier):
        with patch.dict(os.environ, {'NEWT_RUST_ACQUISITION_APPROVED': 'sha256:' + ci_persist.sha256(self.root / 'rust/toolchain.json')}), \
                patch.object(ci_hosted.subprocess, 'run', side_effect=self.materialize):
            ci_hosted.prepare(self.root, tier)

    def test_reuse_only_what_matches_its_record_and_never_in_the_full_tier(self):
        downloads = self.root / '.toolchain/downloads/archive.tar.xz'
        downloads.parent.mkdir(parents=True)
        downloads.write_text('raw')
        self.prepare('push')
        self.assertEqual(self.made, 1)
        self.prepare('local')
        self.assertEqual(self.made, 1)  # reused
        self.prepare('full')
        self.assertEqual(self.made, 2)  # never reused
        (self.root / '.toolchain/llvm/bin/clang').write_text('changed\n')
        self.prepare('push')
        self.assertEqual(self.made, 3)  # rejected and made fresh
        self.assertEqual((self.root / '.toolchain/llvm/bin/clang').read_text(), 'made 3\n')
        (self.root / ci_persist.LOCKS[0]).write_text('{"other": 1}\n')
        self.prepare('push')
        self.assertEqual(self.made, 4)  # made from other locks
        self.assertEqual(downloads.read_text(), 'raw')  # raw archives stay for the fresh materialization
        record = json.loads((self.root / ci_hosted.RECORD).read_text())
        self.assertEqual(record['manifest'], ci_persist.manifest(self.root))
        shutil.rmtree(self.root / '.release-venv')
        self.prepare('push')
        self.assertEqual(self.made, 5)  # a missing tree fails the manifest


class InstallPageWorkflow(unittest.TestCase):
    """install-page.yml: the redirect at the install page's old address, the public repository's Pages."""

    @classmethod
    def setUpClass(cls):
        cls.workflow = workflow('install-page.yml')
        cls.job = cls.workflow['jobs']['deploy']

    def test_one_pages_deploy_job_for_the_redirect_on_main(self):
        self.assertEqual(self.workflow['on'], {
            'push': {'branches': ['main'], 'paths': ['installer/redirect/**', '.github/workflows/install-page.yml']},
            'workflow_dispatch': ''})
        self.assertEqual(self.workflow['permissions'], {})
        self.assertEqual(list(self.workflow['jobs']), ['deploy'])
        self.assertEqual(self.job['permissions'], {'contents': 'read', 'pages': 'write', 'id-token': 'write'})
        self.assertEqual(self.job['environment']['name'], 'github-pages')
        self.assertEqual(self.job['runs-on'], 'ubuntu-24.04')
        self.assertNotIn('continue-on-error', self.job)

    def test_every_path_redirects_to_the_one_install_page(self):
        page = (ROOT / 'installer/redirect/index.html').read_text()
        self.assertEqual(set(re.findall(r'https?://[^"\']+', page)), {'https://readnewt.com/install/'})
        self.assertIn("location.replace('https://readnewt.com/install/' + location.search + location.hash)", page)
        self.assertIn('http-equiv="refresh" content="0; url=https://readnewt.com/install/"', page)
        steps = {step.get('name'): step for step in self.job['steps']}
        self.assertEqual(steps['The same page for every path']['run'],
                         'cp installer/redirect/index.html installer/redirect/404.html')
        self.assertEqual(steps['Upload the site']['with'], {'path': 'installer/redirect'})

    def test_every_action_is_first_party_and_pinned(self):
        tools, _ = setup.settings(ROOT, 'linux-x86_64')
        uses = [step['uses'] for step in self.job['steps'] if 'uses' in step]
        self.assertEqual([each.split('@')[0] for each in uses],
                         ['actions/checkout', 'actions/upload-pages-artifact', 'actions/deploy-pages'])
        for each in uses:
            name, revision = each.split('@')
            self.assertRegex(revision, '^[0-9a-f]{40}$')
            if name in tools['actions']:
                self.assertEqual(revision, tools['actions'][name], each)

    def test_it_runs_only_in_the_public_repository(self):
        base, allowed = {'success': True, 'repository': 'VargasDevelopment/newt'}, trust_expression(self.job['if'])
        for event_name in ('push', 'workflow_dispatch'):
            self.assertTrue(allowed(where({**base, **PUBLIC}, event_name)), event_name)
            self.assertFalse(allowed(where({**base, **PRIVATE}, event_name)), event_name)
            self.assertFalse(allowed(where({**base, **PUBLIC, 'repository': 'someone/newt'}, event_name)))
        self.assertFalse(allowed({**base, **PUBLIC, 'event.repository.private': None}))


class ReadnewtWorkflow(unittest.TestCase):
    """readnewt.yml: the site's rebuild after a published release, confirmed on the live site."""

    @classmethod
    def setUpClass(cls):
        cls.workflow = workflow('readnewt.yml')
        cls.job = cls.workflow['jobs']['rebuild']

    def test_only_published_releases_or_a_manual_run_and_only_in_the_public_repository(self):
        self.assertEqual(self.workflow['on'], {'release': {'types': ['released']}, 'workflow_dispatch': ''})
        self.assertEqual(list(self.workflow['jobs']), ['rebuild'])
        base, allowed = {'success': True, 'repository': 'VargasDevelopment/newt'}, trust_expression(self.job['if'])
        for event_name in ('release', 'workflow_dispatch'):
            self.assertTrue(allowed(where({**base, **PUBLIC}, event_name)), event_name)
            self.assertFalse(allowed(where({**base, **PRIVATE}, event_name)), event_name)
            self.assertFalse(allowed(where({**base, **PUBLIC, 'repository': 'someone/newt'}, event_name)))

    def test_no_permissions_no_actions_and_one_step_holds_the_secret(self):
        self.assertEqual(self.workflow['permissions'], {})
        self.assertNotIn('permissions', self.job)
        self.assertFalse([step for step in self.job['steps'] if 'uses' in step])
        # The only reference anywhere in the workflow, job and workflow env included.
        self.assertEqual(json.dumps(self.workflow).count('secrets.'), 1)
        start = next(step for step in self.job['steps'] if step['name'] == "Start the site's build")
        self.assertEqual(start['env'], {'HOOK': '${{ secrets.READNEWT_DEPLOY_HOOK }}'})

    def run_site(self, script, responses, **env):
        """Run the workflow's actual polling scripts against HTTP status and body fixtures."""
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for url, (status, body) in responses.items():
                path = root / url.removeprefix('https://')
                path.parent.mkdir(exist_ok=True, parents=True)
                path.write_text(body)
                Path(str(path) + '.status').write_text(str(status))
            fake = """
sleep() { :; }
curl() {
    local url="${!#}" output status options="$*"
    local path="${url#https://}"
    while [[ "$1" != --output ]]; do shift; done
    output=$2
    status=$(cat "$path.status") || return 1
    if [[ "$options" == *--write-out* ]]; then echo "$status"; fi
    if [[ "$options" == *--fail* && "$status" -ge 400 ]]; then return 22; fi
    if [[ "$options" == *'--max-filesize 512'* && $(wc -c < "$path") -gt 512 ]]; then return 63; fi
    cp "$path" "$output"
}
"""
            return subprocess.run(['bash', '-c', fake + script], cwd=root, capture_output=True, text=True,
                                  env={**os.environ, 'RUNNER_TEMP': directory,
                                       'GITHUB_REPOSITORY': 'VargasDevelopment/newt', **env})

    def test_stable_requires_the_installer_and_any_named_x3_pointer(self):
        for each in (self.job, *self.job['steps']):
            self.assertNotIn('continue-on-error', each)
        self.assertNotIn('api.github.com', json.dumps(self.workflow))
        self.assertIn('https://github.com/$GITHUB_REPOSITORY/releases/latest', self.job['steps'][0]['run'])
        verify = self.job['steps'][-1]
        for name in ('newt-xteink-x3.bin', 'newt-xteink-x3.manifest'):
            self.assertIn(name, verify['env']['NAMED_X3'])
        base = 'github.com/VargasDevelopment/newt/releases/download/v1.2.3/newt'
        x3_f1 = 'format=newt-update-1\nkind=newt\nversion=1.2.3\nbuild=0123456789ab\nsize=100\nsha256=' + 'a' * 64 + '\n'
        x3_f1_bad = x3_f1.replace('a' * 64, 'c' * 64)
        x3_f2 = 'format=newt-update-2\nkind=newt\ntarget=xteink-x3\nversion=1.2.3\nbuild=0123456789ab\nsize=100\nsha256=' + 'a' * 64 + '\n'
        a4_f2 = 'format=newt-update-2\nkind=newt\ntarget=eego-a4\nversion=1.2.3\nbuild=0123456789ab\nsize=100\nsha256=' + 'b' * 64 + '\n'
        for image, manifest, named, legacy_bin, legacy_install, x3_install, live, passes in (
                (404, 404, False, 200, x3_f1, (404, ''), '', True),
                (404, 404, False, 404, x3_f1, (404, ''), '', False),
                (404, 404, False, 200, x3_f1_bad, (404, ''), '', False),
                (404, 404, False, 200, a4_f2, (404, ''), '', False),
                (404, 404, True, 200, x3_f1, (404, ''), '', False),
                (200, 200, True, 200, x3_f1, (200, x3_f1), x3_f2, True),
                (200, 200, True, 200, x3_f2, (200, x3_f2), x3_f2, True),
                (200, 200, False, 200, x3_f1, (200, x3_f1), x3_f2, True),
                (200, 200, True, 200, x3_f1, (404, ''), x3_f2, False),
                (200, 200, True, 200, x3_f1, (200, a4_f2), x3_f2, False),
                (200, 200, True, 200, a4_f2, (200, x3_f1), x3_f2, False),
                (200, 200, True, 200, x3_f1.replace('1.2.3', '1.2.30'), (200, x3_f1), x3_f2, False),
                (200, 200, True, 200, x3_f1, (200, x3_f1), a4_f2, False),
                (200, 200, True, 200, x3_f1, (200, x3_f1), x3_f1, False),
                (200, 404, False, 200, x3_f1, (200, x3_f1), '', False),
                (404, 200, False, 200, x3_f1, (200, x3_f1), x3_f2, False),
                (503, 503, False, 200, x3_f1, (200, x3_f1), '', False)):
            with self.subTest(image=image, manifest=manifest, named=named, legacy_bin=legacy_bin,
                              legacy_install=legacy_install[:24], x3_install=x3_install[0], live=live[:24]):
                result = self.run_site(verify['run'], {
                    base + '.bin': (legacy_bin, ''),
                    base + '.manifest': (200, x3_f1),
                    base + '-xteink-x3.bin': (image, ''),
                    base + '-xteink-x3.manifest': (manifest, x3_f2 if manifest == 200 else 'x' * 640),
                    base + '-eego-a4.bin': (404, ''),
                    base + '-eego-a4.manifest': (404, ''),
                    'readnewt.com/install/firmware/newt.manifest': (200, legacy_install),
                    'readnewt.com/install/firmware/xteink-x3/newt.manifest': x3_install,
                    'readnewt.com/updates/1/xteink-x3/stable.manifest': (200, live),
                }, VERSION='1.2.3', NAMED_X3=str(named).lower(), NAMED_A4='false', GITHUB_EVENT_NAME='release')
                self.assertEqual(result.returncode == 0, passes, result.stderr)

    def test_stable_checks_a4_pair_symmetrically_for_release_and_manual_runs(self):
        verify = self.job['steps'][-1]
        for name in ('newt-eego-a4.bin', 'newt-eego-a4.manifest'):
            self.assertIn(name, verify['env']['NAMED_A4'])
        base = 'github.com/VargasDevelopment/newt/releases/download/v1.2.3/newt-'
        x3_f1 = 'format=newt-update-1\nkind=newt\nversion=1.2.3\nbuild=0123456789ab\nsize=100\nsha256=' + 'a' * 64 + '\n'
        x3_f2 = 'format=newt-update-2\nkind=newt\ntarget=xteink-x3\nversion=1.2.3\nbuild=0123456789ab\nsize=100\nsha256=' + 'a' * 64 + '\n'
        a4_f2 = 'format=newt-update-2\nkind=newt\ntarget=eego-a4\nversion=1.2.3\nbuild=0123456789ab\nsize=200\nsha256=' + 'b' * 64 + '\n'
        for event, named_a4, manifest, image, install, live, passes in (
                ('release', True, 200, 200, a4_f2, a4_f2, True),
                ('release', True, 200, 200, x3_f2, a4_f2, False),
                ('release', True, 200, 200, x3_f1, a4_f2, False),
                ('release', True, 200, 200, a4_f2.replace('1.2.3', '1.2.30'), a4_f2, False),
                ('release', True, 200, 200, a4_f2, a4_f2 + 'extra\n', False),
                ('release', True, 200, 404, a4_f2, a4_f2, False),
                ('release', True, 404, 200, a4_f2, a4_f2, False),
                ('release', False, 404, 200, a4_f2, a4_f2, False),
                ('release', True, 404, 404, a4_f2, a4_f2, False),
                ('workflow_dispatch', False, 200, 200, a4_f2, 'stale', False),
                ('workflow_dispatch', False, 404, 200, a4_f2, a4_f2, False),
                ('workflow_dispatch', False, 200, 404, a4_f2, a4_f2, False),
                ('workflow_dispatch', False, 404, 404, '', '', True)):
            with self.subTest(event=event, named_a4=named_a4, manifest=manifest, image=image, install=install[:24], live=live[:24]):
                result = self.run_site(verify['run'], {
                    base + 'xteink-x3.bin': (200, ''), base + 'xteink-x3.manifest': (200, x3_f2),
                    'readnewt.com/install/firmware/newt.manifest': (200, x3_f1),
                    'readnewt.com/install/firmware/xteink-x3/newt.manifest': (200, x3_f1),
                    'readnewt.com/updates/1/xteink-x3/stable.manifest': (200, x3_f2),
                    base + 'eego-a4.manifest': (manifest, a4_f2), base + 'eego-a4.bin': (image, ''),
                    'readnewt.com/install/firmware/eego-a4/newt.manifest': (200, install),
                    'readnewt.com/updates/1/eego-a4/stable.manifest': (200, live),
                }, VERSION='1.2.3', NAMED_X3='true', NAMED_A4=str(named_a4).lower(), GITHUB_EVENT_NAME=event)
                self.assertEqual(result.returncode == 0, passes, result.stderr)
                if (manifest, image) in ((200, 404), (404, 200)):
                    self.assertIn('::error::Cannot verify eego-a4 assets', result.stderr)

    def test_stable_verifies_a4_only_release_without_requiring_x3_to_bump(self):
        verify = self.job['steps'][-1]
        base = 'github.com/VargasDevelopment/newt/releases/download/v1.2.3/newt-'
        x3_old = 'format=newt-update-1\nkind=newt\nversion=1.2.2\nbuild=0123456789ab\nsize=100\nsha256=' + 'a' * 64 + '\n'
        a4_new = 'format=newt-update-2\nkind=newt\ntarget=eego-a4\nversion=1.2.3\nbuild=0123456789ab\nsize=200\nsha256=' + 'b' * 64 + '\n'
        for event, a4_install, a4_live, passes in (
                ('release', a4_new, a4_new, True),
                ('workflow_dispatch', a4_new, a4_new, True),
                ('release', x3_old.replace('1.2.2', '1.2.3'), a4_new, False),
                ('release', x3_old, a4_new, False),
                ('release', a4_new, a4_new.replace('1.2.3', '1.2.2'), False),
                ('workflow_dispatch', x3_old, a4_new, False)):
            with self.subTest(event=event, a4_install=a4_install[:24], a4_live=a4_live[:24]):
                result = self.run_site(verify['run'], {
                    base + 'xteink-x3.bin': (404, ''), base + 'xteink-x3.manifest': (404, ''),
                    'readnewt.com/install/firmware/newt.manifest': (200, x3_old),
                    'readnewt.com/install/firmware/xteink-x3/newt.manifest': (200, x3_old),
                    'readnewt.com/updates/1/xteink-x3/stable.manifest': (200, x3_old),
                    base + 'eego-a4.manifest': (200, a4_new), base + 'eego-a4.bin': (200, ''),
                    'readnewt.com/install/firmware/eego-a4/newt.manifest': (200, a4_install),
                    'readnewt.com/updates/1/eego-a4/stable.manifest': (200, a4_live),
                }, VERSION='1.2.3', NAMED_X3='false', NAMED_A4=str(event == 'release').lower(), GITHUB_EVENT_NAME=event)
                self.assertEqual(result.returncode == 0, passes, result.stderr)

    def test_nightly_checks_exact_live_manifests_allowing_only_a4_not_found(self):
        verify = workflow('public-ci.yml')['jobs']['nightly']['steps'][-1]['run']
        version = '1.2.4-dev.2612100000'
        x3, a4 = (f'target={target}\nversion={version}\n' for target in ('xteink-x3', 'eego-a4'))
        missing = (404, 'x' * 640)
        for primary, secondary, passes in (((200, x3), (200, a4), True), ((200, x3), (404, ''), True),
                                            ((200, x3), missing, True),
                                            (missing, (200, a4), False), ((200, x3), (500, ''), False),
                                            ((200, x3), (200, a4 + 'x' * 512), False),
                                            ((200, a4), (200, a4), False), ((200, x3), (200, x3), False),
                                            ((200, x3), (200, a4.replace(version, '1.2.3')), False)):
            with self.subTest(primary=primary, secondary=secondary):
                result = self.run_site(verify, {
                    'readnewt.com/updates/1/xteink-x3/test.manifest': primary,
                    'readnewt.com/updates/1/eego-a4/test.manifest': secondary,
                }, VERSION=version, X3_SHA=hashlib.sha256(x3.encode()).hexdigest(), A4_SHA=hashlib.sha256(a4.encode()).hexdigest())
                self.assertEqual(result.returncode == 0, passes, result.stderr)


if __name__ == '__main__':
    unittest.main()
