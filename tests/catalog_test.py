#!/usr/bin/env python3
"""tools/catalog.py on generated release objects: which release each target's stable and test
channel names, the pointer bytes, the X3 legacy pair, the history cap, refusals of corrupt
releases, determinism and drift. --negative-controls removes each guard in a copy of the tool and
requires its test to fail. Offline: no network."""
import argparse
from contextlib import redirect_stderr, redirect_stdout
import io
import json
from pathlib import Path
import random
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
parser = argparse.ArgumentParser()
parser.add_argument('--tool-root', type=Path, default=ROOT / 'tools')
parser.add_argument('--single', help='run one test (a negative control)')
parser.add_argument('--negative-controls', action='store_true')
args, _ = parser.parse_known_args()
sys.path.insert(0, str(ROOT / 'tools'))
sys.path.insert(0, str(args.tool_root))
import catalog
from bench_candidate import sha
from device_profiles import A4, X3
from update_manifest import UpdateManifest, write_manifest

BOTH = (X3.id, A4.id)


def asset(name, data):
    return {'name': name, 'size': len(data), 'digest': 'sha256:' + sha(data)}


class Releases:
    """Release objects as GitHub lists them, and the manifest files they carry."""

    def __init__(self):
        self.releases, self.files = [], {}

    def add(self, version, targets=(), legacy=False, prerelease=None, draft=False, day=1):
        tag = 'v' + version
        assets = []

        def pair(target, image_name, manifest_name, tagged):
            image = f'{target} {version}{"" if tagged else " legacy"}'.encode()  # its size is the asset's
            text = write_manifest(UpdateManifest(version, sha(image)[:12], 4_000_000 + len(image), sha(image),
                                                 target if tagged else None))
            assets.extend(({'name': image_name, 'size': 4_000_000 + len(image), 'digest': 'sha256:' + sha(image)},
                           asset(manifest_name, text)))
            self.files[tag, manifest_name] = text

        for target in targets:
            pair(target, *catalog.target_asset_names(target), True)
        if legacy:
            pair(X3.id, *catalog.LEGACY_ASSETS, False)
        assets.append(asset('NOTICES.txt', b'notices'))
        release = {'tag_name': tag, 'draft': draft, 'prerelease': '-' in version if prerelease is None else prerelease,
                   'published_at': f'2026-12-{day:02}T12:00:00Z', 'assets': assets}
        self.releases.append(release)
        return release

    def read(self, release, found):
        return self.files[release['tag_name'], found['name']]

    def replace(self, tag, name, text):
        """Corrupt one manifest, keeping its asset's digest and size true to the new bytes."""
        release = next(release for release in self.releases if release['tag_name'] == tag)
        found = next(found for found in release['assets'] if found['name'] == name)
        found.update(asset(name, text))
        self.files[tag, name] = text

    def drop(self, tag, name):
        release = next(release for release in self.releases if release['tag_name'] == tag)
        release['assets'] = [found for found in release['assets'] if found['name'] != name]

    def snapshot(self, folder):
        """Writes the releases as a --snapshot folder."""
        (folder / 'assets').mkdir(parents=True)
        (folder / 'releases.json').write_text(json.dumps(self.releases))
        for (tag, name), text in self.files.items():
            (folder / 'assets' / tag).mkdir(exist_ok=True)
            (folder / 'assets' / tag / name).write_bytes(text)
        return folder

    def files_out(self):
        return catalog.catalog_files(self.releases, self.read)

    def catalog(self):
        return json.loads(self.files_out()[catalog.CATALOG])

    def channel(self, target, channel):
        entry = self.catalog()['targets'][target][channel]
        return entry and entry['version']


def run(*argv):
    """catalog.py's exit status, its output kept out of the test log."""
    with redirect_stdout(io.StringIO()), redirect_stderr(io.StringIO()):
        return catalog.main(list(map(str, argv)))


def pointer(files, target, channel):
    return files.get(f'updates/1/{target}/{channel}.manifest')


class CatalogTests(unittest.TestCase):
    def assertRefused(self, releases, message):
        with self.assertRaisesRegex(ValueError, message):
            releases.files_out()

    def accepted(self, releases):
        """The output; a refusal fails the test rather than erroring it."""
        try:
            return releases.files_out()
        except ValueError as error:
            self.fail(f'Catalog refused: {error}')

    def test_a_legacy_x3_release_appears_in_catalog_without_a_pointer(self):
        releases = Releases()
        releases.add('0.14.1', legacy=True)
        files = releases.files_out()
        legacy = releases.files['v0.14.1', 'newt.manifest']
        self.assertNotIn(f'updates/1/{X3.id}/stable.manifest', files)
        self.assertNotIn(f'updates/1/{X3.id}/test.manifest', files)
        self.assertEqual(list(files), [catalog.CATALOG])
        entry = releases.catalog()['targets'][X3.id]['stable']
        self.assertEqual((entry['image']['name'], entry['manifest']['name']), catalog.LEGACY_ASSETS)
        self.assertEqual(entry['manifest']['sha256'], sha(legacy))
        self.assertEqual(releases.catalog()['targets'][X3.id]['test'], entry)

    def test_a_target_named_nightly_emits_test_pointer_while_legacy_stable_omits_stable_pointer(self):
        releases = Releases()
        releases.add('0.14.1', legacy=True)
        releases.add('0.14.2-dev.2612120000', [X3.id], legacy=True)
        files = releases.files_out()
        self.assertNotIn(f'updates/1/{X3.id}/stable.manifest', files)
        self.assertEqual(pointer(files, X3.id, 'test'),
                         releases.files['v0.14.2-dev.2612120000', 'newt-xteink-x3.manifest'])
        self.assertEqual(releases.catalog()['targets'][X3.id]['stable']['image']['name'], 'newt.bin')
        self.assertEqual(releases.catalog()['targets'][X3.id]['test']['image']['name'], 'newt-xteink-x3.bin')

    def test_a_newer_legacy_release_never_falls_back_pointer_to_older_target_named_release(self):
        releases = Releases()
        releases.add('0.15.0', [X3.id], legacy=True)
        releases.add('0.15.1-dev.2612120000', legacy=True)
        files = releases.files_out()
        self.assertEqual(releases.channel(X3.id, 'stable'), '0.15.0')
        self.assertEqual(releases.channel(X3.id, 'test'), '0.15.1-dev.2612120000')
        self.assertEqual(pointer(files, X3.id, 'stable'), releases.files['v0.15.0', 'newt-xteink-x3.manifest'])
        self.assertNotIn(f'updates/1/{X3.id}/test.manifest', files)
        releases.add('0.15.1', legacy=True)
        files = releases.files_out()
        self.assertEqual(releases.channel(X3.id, 'stable'), '0.15.1')
        self.assertNotIn(f'updates/1/{X3.id}/stable.manifest', files)
        self.assertNotIn(f'updates/1/{X3.id}/test.manifest', files)

    def test_a_target_named_release_points_at_a_byte_copy_of_its_manifest(self):
        releases = Releases()
        releases.add('0.14.1', legacy=True)
        releases.add('0.15.0', [X3.id], legacy=True)
        files = releases.files_out()
        self.assertEqual(pointer(files, X3.id, 'stable'), releases.files['v0.15.0', 'newt-xteink-x3.manifest'])
        self.assertEqual(pointer(files, X3.id, 'test'), releases.files['v0.15.0', 'newt-xteink-x3.manifest'])
        entry = releases.catalog()['targets'][X3.id]['stable']
        self.assertEqual((entry['image']['name'], entry['manifest']['name']), catalog.target_asset_names(X3.id))

    def test_the_catalog_schema(self):
        releases = Releases()
        releases.add('0.16.0', BOTH, legacy=True, day=20)
        text = releases.files['v0.16.0', 'newt-eego-a4.manifest']
        image = sha(b'eego-a4 0.16.0')
        self.assertEqual(releases.catalog(), {
            'schema': 'newt-catalog-1',
            'repository': 'VargasDevelopment/newt',
            'targets': {
                X3.id: releases.catalog()['targets'][X3.id],
                A4.id: {channel: {
                    'version': '0.16.0', 'tag': 'v0.16.0', 'build': image[:12], 'published': '2026-12-20',
                    'image': {'name': 'newt-eego-a4.bin', 'size': 4_000_000 + 14, 'sha256': image},
                    'manifest': {'name': 'newt-eego-a4.manifest', 'sha256': sha(text)},
                    'notices': {'name': 'NOTICES.txt', 'sha256': sha(b'notices')},
                } for channel in ('stable', 'test')},
            },
            'releases': [{'version': '0.16.0', 'channel': 'stable', 'targets': list(BOTH)}],
        })
        self.assertEqual(releases.catalog()['targets'][X3.id]['stable']['image']['name'], 'newt-xteink-x3.bin')
        self.assertEqual(sorted(releases.files_out()), ['catalog.json', *(
            f'updates/1/{target}/{channel}.manifest' for target in sorted(BOTH) for channel in ('stable', 'test'))])

    def test_staggered_targets_each_point_at_their_own_newest(self):
        releases = Releases()
        releases.add('0.16.0', [X3.id], legacy=True)
        releases.add('0.16.1', [A4.id])  # A4 leads X3
        self.assertEqual((releases.channel(X3.id, 'stable'), releases.channel(A4.id, 'stable')), ('0.16.0', '0.16.1'))
        releases.add('0.16.2', [X3.id], legacy=True)  # X3 leads A4
        self.assertEqual((releases.channel(X3.id, 'stable'), releases.channel(A4.id, 'stable')), ('0.16.2', '0.16.1'))
        self.assertEqual([row['targets'] for row in releases.catalog()['releases']], [[X3.id], [A4.id], [X3.id]])

    def test_the_test_channel_is_the_newest_of_stable_and_nightlies(self):
        releases = Releases()
        releases.add('0.15.1-dev.2612150900', BOTH, legacy=True)
        releases.add('0.16.0', [X3.id], legacy=True)
        releases.add('0.16.1-dev.2612200900', [X3.id], legacy=True)  # A4's build failed in this nightly
        releases.add('0.16.1-dev.20261219.1', BOTH, legacy=True)  # a legacy stamp sorts below the new ones
        self.assertEqual(releases.channel(X3.id, 'test'), '0.16.1-dev.2612200900')
        self.assertEqual(releases.channel(A4.id, 'test'), '0.16.1-dev.20261219.1')
        self.assertEqual(releases.channel(X3.id, 'stable'), '0.16.0')
        releases.add('0.16.1', BOTH, legacy=True)
        self.assertEqual([releases.channel(target, 'test') for target in BOTH], ['0.16.1', '0.16.1'])

    def test_an_unreleased_target_has_no_stable_pointer(self):
        releases = Releases()
        releases.add('0.16.0', [X3.id], legacy=True)
        self.assertEqual(releases.catalog()['targets'][A4.id], {'stable': None, 'test': None})
        self.assertIsNone(pointer(releases.files_out(), A4.id, 'test'))
        releases.add('0.16.1-dev.2612200900', BOTH, legacy=True)
        files = releases.files_out()
        self.assertIsNone(releases.catalog()['targets'][A4.id]['stable'])
        self.assertIsNone(pointer(files, A4.id, 'stable'))
        self.assertEqual(pointer(files, A4.id, 'test'), releases.files['v0.16.1-dev.2612200900', 'newt-eego-a4.manifest'])
        self.assertEqual(releases.catalog()['releases'], [{'version': '0.16.0', 'channel': 'stable', 'targets': [X3.id]}])

    def test_only_stable_releases_and_nightlies_count(self):
        releases = Releases()
        releases.add('0.16.0', [X3.id], legacy=True)
        releases.add('0.16.1-dev.2612200900', [X3.id], legacy=True)
        releases.add('0.17.0', [X3.id], legacy=True, prerelease=True)  # a stable version flagged as a test build
        releases.add('0.17.1-rc.1', [X3.id], legacy=True, prerelease=False)  # a hand-published candidate
        releases.add('0.17.1-rc.2', [X3.id], legacy=True, prerelease=True)
        releases.add('0.17.2-dev.2612200900', [X3.id], legacy=True, prerelease=False)  # an unflagged nightly
        self.assertEqual((releases.channel(X3.id, 'stable'), releases.channel(X3.id, 'test')),
                         ('0.16.0', '0.16.1-dev.2612200900'))

    def test_history_is_the_newest_20_stable_releases_in_semver_order(self):
        releases = Releases()
        for minor in range(25):
            releases.add(f'0.{minor}.0', [X3.id], legacy=True, day=25 - minor)  # published in reverse order
            releases.add(f'0.{minor}.1-dev.2612010000', [X3.id], legacy=True)
        releases.add('0.30.0')  # a stable release that carries no target
        self.assertEqual([row['version'] for row in releases.catalog()['releases']],
                         [f'0.{minor}.0' for minor in range(24, 4, -1)])

    def test_output_is_deterministic(self):
        releases = Releases()
        releases.add('0.14.1', legacy=True)
        releases.add('0.16.0', BOTH, legacy=True)
        releases.add('0.16.1-dev.2612200900', BOTH, legacy=True)
        releases.add('0.16.2', [A4.id])
        first = releases.files_out()
        random.Random(7).shuffle(releases.releases)
        self.assertEqual(releases.files_out(), first)
        with tempfile.TemporaryDirectory() as scratch:
            for name in ('a', 'b'):
                catalog.write_tree(Path(scratch) / name, releases.files_out())
            self.assertEqual(catalog.drift(Path(scratch) / 'a', first), [])
            self.assertEqual(catalog.drift(Path(scratch) / 'b', first), [])
            (Path(scratch) / 'empty').mkdir()  # a rename would replace it
            with self.assertRaisesRegex(ValueError, 'already exists'):
                catalog.write_tree(Path(scratch) / 'empty', first)

    def test_a_failed_write_leaves_nothing(self):
        with tempfile.TemporaryDirectory() as scratch:
            with self.assertRaises(TypeError):  # the second file is not bytes
                catalog.write_tree(Path(scratch) / 'out', {'catalog.json': b'{}', 'updates/1/x/stable.manifest': None})
            self.assertEqual(list(Path(scratch).iterdir()), [])

    def test_a_refused_catalog_writes_nothing(self):
        releases = Releases()
        releases.add('0.16.0', [X3.id], legacy=True)
        releases.releases[0]['assets'][1]['digest'] = 'sha256:' + '0' * 64  # newt-xteink-x3.manifest
        with tempfile.TemporaryDirectory() as scratch:
            snapshot = releases.snapshot(Path(scratch) / 'snapshot')
            self.assertEqual(run('--snapshot', snapshot, '--out', Path(scratch) / 'out'), 1)
            self.assertEqual(sorted(path.name for path in Path(scratch).iterdir()), ['snapshot'])

    def test_drafts_are_excluded(self):
        releases = Releases()
        releases.add('0.16.0', BOTH, legacy=True)
        releases.add('0.17.0', BOTH, legacy=True, draft=True)
        releases.add('0.17.1-dev.2612200900', BOTH, legacy=True, draft=True)
        self.assertEqual([releases.channel(target, channel) for target in BOTH for channel in ('stable', 'test')],
                         ['0.16.0'] * 4)

    def test_incomplete_pairs_are_excluded(self):
        releases = Releases()
        releases.add('0.16.0', BOTH, legacy=True)
        releases.add('0.16.1', BOTH, legacy=True)
        releases.drop('v0.16.1', 'newt-eego-a4.bin')  # a manifest without its image
        releases.drop('v0.16.1', 'newt-xteink-x3.manifest')  # an image without its manifest; X3's legacy pair
        self.assertEqual([releases.channel(target, 'stable') for target in BOTH], ['0.16.0', '0.16.0'])
        releases.drop('v0.16.1', 'newt-xteink-x3.bin')  # no target-named X3 asset at all: the legacy pair
        self.assertEqual(releases.channel(X3.id, 'stable'), '0.16.1')
        self.assertNotIn(f'updates/1/{X3.id}/stable.manifest', releases.files_out())

    def test_refuses_a_target_mismatch(self):
        releases = Releases()
        releases.add('0.16.0', BOTH, legacy=True)
        x3 = releases.files['v0.16.0', 'newt-xteink-x3.manifest']
        releases.replace('v0.16.0', 'newt-eego-a4.manifest', x3)
        self.assertRefused(releases, 'newt-eego-a4.manifest names target xteink-x3')
        releases = Releases()
        releases.add('0.16.0', legacy=True)
        releases.replace('v0.16.0', 'newt.manifest', releases.files['v0.16.0', 'newt.manifest'].replace(
            b'format=newt-update-1\nkind=newt\n', b'format=newt-update-2\nkind=newt\ntarget=xteink-x3\n'))
        self.assertRefused(releases, 'newt.manifest names target xteink-x3')

    def test_refuses_an_oversized_image_or_manifest(self):
        releases = Releases()
        release = releases.add('0.16.0', [A4.id])
        text = releases.files['v0.16.0', 'newt-eego-a4.manifest']
        oversized = text.replace(b'size=4000014', f'size={A4.usable_bytes + 1}'.encode())
        release['assets'][0]['size'] = A4.usable_bytes + 1
        releases.replace('v0.16.0', 'newt-eego-a4.manifest', oversized)
        self.assertRefused(releases, 'larger than the A4 app slot')
        releases.replace('v0.16.0', 'newt-eego-a4.manifest', text + b'#' * (513 - len(text)))
        self.assertRefused(releases, 'not a valid Newt manifest')

    def test_refuses_a_manifest_that_disagrees_with_its_release(self):
        cases = (
            ('image size', lambda release: release['assets'][0].update(size=1), 'does not match newt-eego-a4.bin'),
            ('image digest', lambda release: release['assets'][0].update(digest='sha256:' + '0' * 64),
             'does not match newt-eego-a4.bin'),
            ('manifest bytes', lambda release: release['assets'][1].update(digest='sha256:' + '0' * 64),
             'differs from its release asset'),
            ('no digest', lambda release: release['assets'][1].pop('digest'), 'has no SHA-256 digest'),
            ('version', lambda release: release.update(tag_name='v0.16.9'), 'is version 0.16.0'),
            ('notices', lambda release: release['assets'].pop(), 'has no NOTICES.txt'),
            ('notices digest', lambda release: release['assets'][-1].pop('digest'), 'NOTICES.txt has no SHA-256'),
            ('manifest size', lambda release: release['assets'][1].update(size=1), 'differs from its release asset'),
            ('publication time', lambda release: release.update(published_at='2026-12-01T'), 'no publication time'),
            ('time offset', lambda release: release.update(published_at='2026-12-01T23:55:00-00:75'),
             'no publication time'),
            ('short fields', lambda release: release.update(published_at='2026-1-2T3:4:5Z'), 'no publication time'),
            ('lower case', lambda release: release.update(published_at='2026-12-01t12:00:00z'), 'no publication time'),
            ('repeated asset', lambda release: release['assets'].append(dict(release['assets'][0], digest='x')),
             'repeats an asset name'),
        )
        for name, corrupt, message in cases:
            with self.subTest(name):
                releases = Releases()
                release = releases.add('0.16.0', [A4.id])
                releases.files['v0.16.9', 'newt-eego-a4.manifest'] = releases.files['v0.16.0', 'newt-eego-a4.manifest']
                corrupt(release)
                self.assertRefused(releases, message)

    def test_every_release_the_output_names_is_checked(self):
        def history(releases):  # every target of a release only the history names
            releases.add('0.15.0', BOTH, legacy=True)
            releases.add('0.16.0', BOTH, legacy=True)
            return 'v0.15.0', 'newt-eego-a4.manifest'

        def test_channel(releases):
            releases.add('0.16.0', [X3.id], legacy=True)
            releases.add('0.16.1-dev.2612200900', BOTH, legacy=True)
            return 'v0.16.1-dev.2612200900', 'newt-xteink-x3.manifest'

        def other_target(releases):  # A4 names the older nightly, so its X3 pair is checked too
            releases.add('0.16.1-dev.2612190900', BOTH, legacy=True)
            releases.add('0.16.1-dev.2612200900', [X3.id], legacy=True)
            return 'v0.16.1-dev.2612190900', 'newt-xteink-x3.manifest'

        for case in (history, test_channel, other_target):
            with self.subTest(case.__name__):
                releases = Releases()
                tag, name = case(releases)
                releases.replace(tag, name, releases.files[tag, name].replace(b'kind=newt', b'kind=other'))
                self.assertRefused(releases, f'{tag}: {name} is not a valid Newt manifest')

    def test_a_release_no_output_names_is_not_read(self):
        releases = Releases()
        for minor in range(15, 36):
            releases.add(f'0.{minor}.0', [X3.id], legacy=True)
        releases.add('0.35.1-dev.2612190900', BOTH, legacy=True)
        releases.add('0.35.1-dev.2612200900', BOTH, legacy=True)
        pairless = releases.add('0.35.1-dev.2612210900')
        pairless['assets'].clear()
        del pairless['published_at']
        expected = releases.files_out()
        for tag, name in (('v0.15.0', 'newt-xteink-x3.manifest'),  # past the history
                          ('v0.35.1-dev.2612190900', 'newt-eego-a4.manifest')):  # superseded
            releases.replace(tag, name, b'corrupt')
        self.assertEqual(self.accepted(releases), expected)

    def test_github_input_reads_every_page_and_the_asset_bytes(self):
        releases = Releases()
        releases.add('0.15.0', [X3.id], legacy=True)
        releases.add('0.16.0', BOTH, legacy=True)  # on the second page
        rows = [dict(release, assets=[dict(found, id=f'{release["tag_name"]} {found["name"]}')
                                      for found in release['assets']]) for release in releases.releases]

        def fake_gh(*arguments):
            """GitHub's answers for this repository: one page without --paginate, and JSON metadata
            without the octet-stream header."""
            endpoint = next(argument for argument in arguments if argument.startswith('repos/'))
            self.assertTrue(endpoint.startswith('repos/VargasDevelopment/newt/releases'), endpoint)
            if '/releases?' in endpoint:
                self.assertEqual(arguments[arguments.index('--jq') + 1], '.[] | tojson')  # the one jq this fakes
                return ''.join(json.dumps(row) + '\n' for row in rows[:None if '--paginate' in arguments else 1]).encode()
            tag, name = endpoint.rsplit('/', 1)[1].split(' ', 1)
            if 'Accept: application/octet-stream' not in arguments:
                return json.dumps({'name': name}).encode()
            return releases.files[tag, name]

        real_gh, catalog.gh = catalog.gh, fake_gh
        try:
            with tempfile.TemporaryDirectory() as scratch:
                self.assertEqual(run('--github', '--out', Path(scratch) / 'out'), 0)
                written = {path.relative_to(Path(scratch) / 'out').as_posix(): path.read_bytes()
                           for path in (Path(scratch) / 'out').rglob('*') if path.is_file()}
        finally:
            catalog.gh = real_gh
        self.assertEqual(written, releases.files_out())

    def test_refuses_a_row_github_would_not_send(self):
        for name, corrupt, message in (
                ('not an object', lambda rows: rows.append([]), 'has no draft flag'),
                ('no draft flag', lambda rows: rows[0].pop('draft'), 'has no draft flag'),
                ('no pre-release flag', lambda rows: rows[0].pop('prerelease'), "'v0.16.0' has no tag"),
                ('numeric pre-release flag', lambda rows: rows[0].update(prerelease=0), "'v0.16.0' has no tag"),
                ('no tag', lambda rows: rows[0].pop('tag_name'), 'None has no tag')):
            with self.subTest(name):
                releases = Releases()
                releases.add('0.16.0', [X3.id], legacy=True)
                corrupt(releases.releases)
                self.assertRefused(releases, message)

    def test_refuses_a_repeated_tag(self):
        releases = Releases()
        releases.add('0.16.0', [X3.id], legacy=True)
        for prerelease in (False, True):  # a copy that would not count still repeats the tag
            with self.subTest(prerelease=prerelease):
                releases.releases[1:] = [dict(releases.releases[0], prerelease=prerelease,
                                              published_at='2026-12-09T12:00:00Z')]
                self.assertRefused(releases, 'A tag has more than one release')
        releases.releases[1:] = [dict(releases.releases[0], draft=True)]  # a draft may share a release's tag
        self.assertIn('updates/1/xteink-x3/stable.manifest', self.accepted(releases))

    def test_check_finds_every_drift(self):
        releases = Releases()
        releases.add('0.16.0', [X3.id], legacy=True)
        releases.add('0.16.1-dev.2612200900', BOTH, legacy=True)
        files = releases.files_out()
        changes = {
            'differs updates/1/xteink-x3/test.manifest':
                lambda pointers: (pointers / 'xteink-x3/test.manifest').write_bytes(
                    (pointers / 'xteink-x3/stable.manifest').read_bytes()),
            'unexpected updates/1/eego-a4/stable.manifest':
                lambda pointers: (pointers / 'eego-a4/stable.manifest').write_bytes(files[
                    'updates/1/eego-a4/test.manifest']),
            'missing updates/1/eego-a4/test.manifest': lambda pointers: (pointers / 'eego-a4/test.manifest').unlink(),
            'unexpected updates/1/other/test.manifest':
                lambda pointers: (pointers / 'other').mkdir() or (pointers / 'other/test.manifest').write_bytes(b'x'),
            'unexpected updates/1/linked': lambda pointers: (pointers / 'linked').symlink_to('xteink-x3'),
            'differs updates/1/xteink-x3/stable.manifest':  # a link to the right bytes, outside the tree
                lambda pointers: (pointers / 'xteink-x3/stable.manifest').symlink_to(
                    (pointers / 'xteink-x3/stable.manifest').rename(pointers.parents[2] / 'kept')),
        }
        with tempfile.TemporaryDirectory() as scratch:
            snapshot = releases.snapshot(Path(scratch) / 'snapshot')
            check = lambda out: run('--snapshot', snapshot, '--check', out)
            self.assertEqual(run('--snapshot', snapshot, '--out', Path(scratch) / 'out'), 0)
            self.assertEqual(check(Path(scratch) / 'out'), 0)
            for number, (difference, change) in enumerate(changes.items()):
                with self.subTest(difference):
                    out = Path(scratch) / str(number)
                    catalog.write_tree(out, files)
                    change(out / 'updates/1')
                    self.assertEqual(catalog.drift(out, files), [difference])
                    self.assertEqual(check(out), 1)
            (snapshot / 'releases.json').write_text('[null]')
            self.assertEqual(check(Path(scratch) / 'out'), 1)

    def test_semver_precedence(self):
        ordered = ['0.9.0', '1.0.0-alpha', '1.0.0-alpha.1', '1.0.0-alpha.beta', '1.0.0-beta', '1.0.0-beta.2',
                   '1.0.0-beta.11', '1.0.0-dev.20261231.9', '1.0.0-dev.2601010000', '1.0.0-rc.1', '1.0.0',
                   '1.0.1', '1.10.0', '10.0.0']
        self.assertEqual(sorted(reversed(ordered), key=catalog.semver_key), ordered)


CONTROLS = (  # each removes one guard; its test must fail an assertion, not crash
    ("    require(parsed.target == (None if legacy else profile.id),", '    require(True,',
     'test_refuses_a_target_mismatch'),
    ("    require(parsed.size <= profile.usable_bytes,", '    require(True,', 'test_refuses_an_oversized_image_or_manifest'),
    ("    require(parsed.size == image['size'] and parsed.sha256 == digest(release, image),", '    require(True,',
     'test_refuses_a_manifest_that_disagrees_with_its_release'),
    ("    require(sha(data) == digest(release, manifest) and len(data) == manifest['size'],", '    require(True,',
     'test_refuses_a_manifest_that_disagrees_with_its_release'),
    ("    require(parsed.version == tag[1:],", '    require(True,', 'test_refuses_a_manifest_that_disagrees_with_its_release'),
    ("    require(published is not None and published.strftime(PUBLISHED) == release['published_at'],",
     '    require(published is not None,', 'test_refuses_a_manifest_that_disagrees_with_its_release'),
    ("    require(len(assets) == len(release['assets']),", '    require(True,',
     'test_refuses_a_manifest_that_disagrees_with_its_release'),
    ("    if release['draft']:\n        return None\n", '', 'test_drafts_are_excluded'),
    ("    legacy = profile.legacy_release_alias and not any(name in names for name in named)",
     '    legacy = profile.legacy_release_alias and not all(name in names for name in named)',
     'test_incomplete_pairs_are_excluded'),
    ("    if not prerelease and STABLE_TAG.fullmatch(tag):", '    if STABLE_TAG.fullmatch(tag):',
     'test_only_stable_releases_and_nightlies_count'),
    ("    if prerelease and NIGHTLY_TAG.fullmatch(tag):", '    if prerelease:', 'test_only_stable_releases_and_nightlies_count'),
    ("    require(isinstance(tag, str) and isinstance(prerelease, bool),", '    require(True,',
     'test_refuses_a_row_github_would_not_send'),
    ("    stables = [release for release, found in counted if found == 'stable']",
     '    stables = [release for release, found in counted]', 'test_an_unreleased_target_has_no_stable_pointer'),
    ('PROFILES.values())][:HISTORY]', 'PROFILES.values())]',
     'test_a_release_no_output_names_is_not_read'),
    ("    require(len(set(tags)) == len(tags),", '    require(True,', 'test_refuses_a_repeated_tag'),
    ("    tags = [release['tag_name'] for release in releases if not release['draft']]",
     "    tags = [release['tag_name'] for release in releases]", 'test_refuses_a_repeated_tag'),
    ("    rows = gh('--paginate', ", '    rows = gh(', 'test_github_input_reads_every_page_and_the_asset_bytes'),
    ("                                      '-H', 'Accept: application/octet-stream'))", '))',
     'test_github_input_reads_every_page_and_the_asset_bytes'),
    (" if found[path].is_symlink() or found[path].read_bytes() != files[path]]",
     " if found[path].read_bytes() != files[path]]", 'test_check_finds_every_drift'),
    ("found[path].read_bytes() != files[path]]", 'False]', 'test_check_finds_every_drift'),
    ('             if path.is_symlink() or not path.is_dir()}', '             if not path.is_dir()}',
     'test_check_finds_every_drift'),
    ("    except BaseException:\n        shutil.rmtree(staging)\n", '    except BaseException:\n',
     'test_a_failed_write_leaves_nothing'),
    ("    require(not os.path.lexists(out),", '    require(True,', 'test_output_is_deterministic'),
    ("    return Build(entry, None if legacy else data)", '    return Build(entry, data)',
     'test_a_legacy_x3_release_appears_in_catalog_without_a_pointer'),
    ("        if found and found.pointer is not None:", '        if found:',
     'test_a_legacy_x3_release_appears_in_catalog_without_a_pointer'),
)


def negative_controls():
    source = (args.tool_root / 'catalog.py').read_text()
    for old, new, test in CONTROLS:
        if source.count(old) != 1:
            raise RuntimeError(f'Negative control anchor drift: {test} ({old!r})')
        with tempfile.TemporaryDirectory(prefix='catalog-control-') as scratch:
            (Path(scratch) / 'catalog.py').write_text(source.replace(old, new))
            result = subprocess.run([sys.executable, '-B', __file__, '--tool-root', scratch, '--single', test],
                                    capture_output=True, text=True)
            if result.returncode == 0 or 'FAIL:' not in result.stderr:  # an assertion, not just a crash
                raise RuntimeError('Guard removal was not caught: ' + test + '\n' + result.stderr)
            print('PASS guard-removal control: ' + test, flush=True)


if __name__ == '__main__':
    loader = unittest.defaultTestLoader
    suite = (loader.loadTestsFromName(args.single, CatalogTests) if args.single
             else loader.loadTestsFromTestCase(CatalogTests))
    if not unittest.TextTestRunner(verbosity=2).run(suite).wasSuccessful():
        sys.exit(1)
    if args.negative_controls:
        negative_controls()
