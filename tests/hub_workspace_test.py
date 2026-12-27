"""The public archive stands alone. Private paths and unit identities stay local."""
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import tomllib
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'tools'))
import clean_export
import hub_workspace

RULES = [(name, clean_export.PATTERNS[name]) for name in ('home-path', 'mac', 'udev-serial')]
RULES += [
    ('checkout', re.compile(rb'(?:\.\.[/\\]+)+(?:[^\s"]*[/\\])?newt-hub\b|newt-hub-' + rb'pin-|[/\\]newt-hub[/\\]', re.I)),
    ('repository', re.compile(rb'[/\\]newt-hub(?:\.git)?(?![\w-]|\.\w)', re.I)),
    ('serial', re.compile(rb'/dev/serial/by-id/[^\s"\']+[0-9a-f]{6}', re.I)),
    ('runbook', re.compile(rb'newt-' + rb'flight|newt-private-' + rb'rules', re.I)),
]


def violations(data):
    return {rule for rule, pattern in RULES for match in pattern.finditer(data)
            if rule != "udev-serial" or not clean_export.generic(rule, match, set())}


def metadata(directory, home):
    tools = ROOT / '.toolchain/rust/toolchain/bin'
    return subprocess.run([tools / 'cargo', 'metadata', '--offline', '--locked', '--format-version', '1'],
                          cwd=directory / 'rust', capture_output=True, text=True,
                          env={'PATH': os.defpath, 'HOME': str(home), 'CARGO_HOME': str(home / 'empty'),
                               'RUSTC': str(tools / 'rustc')})


class PublicWorkspace(unittest.TestCase):
    def test_archived_workspace_resolves_without_private_inputs(self):
        with tempfile.TemporaryDirectory() as scratch:
            directory = Path(scratch).resolve() / 'isolated/source'
            directory.mkdir(parents=True)
            archive = subprocess.check_output(['git', 'archive', 'HEAD', 'rust'], cwd=ROOT)
            subprocess.run(['tar', '-x'], cwd=directory, input=archive, check=True)
            for source in (directory, ROOT):
                result = metadata(source, Path(scratch))
                self.assertEqual(result.returncode, 0, result.stderr)
                for package in json.loads(result.stdout)['packages']:
                    self.assertIsNone(package['source'])
                    self.assertTrue(Path(package['manifest_path']).resolve().is_relative_to(source / 'rust'))
            # Optional path dependencies are resolved even with all features off.
            manifest = directory / 'rust/core/Cargo.toml'
            with manifest.open('a') as stream:
                stream.write('\n[dependencies.absent]\npath = "../../../absent"\noptional = true\n')
            broken = metadata(directory, Path(scratch))
            self.assertNotEqual(broken.returncode, 0)
            self.assertIn('absent', broken.stderr)

    def test_overlay_manifests_extend_the_public_workspace(self):
        def packages(lock):
            return {(p['name'], p['version']): set(p.get('dependencies', []))
                    for p in tomllib.loads((ROOT / 'rust' / lock).read_text())['package']}

        overlay = packages('Hub.lock')
        for key, deps in packages('Cargo.lock').items():
            self.assertLessEqual(deps, overlay[key])
        checkout = Path('/fixture')
        for member in ('core', 'native-storage', 'firmware'):
            path = ROOT / 'rust' / member / 'Cargo.toml'
            manifest = tomllib.loads(hub_workspace.member_manifest(path, checkout))
            features = manifest['features']
            self.assertIn('dep:zeroize', features['hub'])
            self.assertIn('dep:newt-hub-mark', features['hub'])
            if member != 'core':
                self.assertIn('dep:newt-hub-protocol', features['hub'])
                protocol = manifest['dependencies']['newt-hub-protocol']
                self.assertEqual(Path(protocol['path']), checkout / 'crates/hub-protocol')
                self.assertTrue(protocol['optional'])
                self.assertEqual('sdk-crypto' in protocol['features'], member == 'firmware')

    def test_public_paths_and_contents(self):
        names = subprocess.check_output(['git', 'ls-files', '-z', '--cached', '--others', '--exclude-standard'], cwd=ROOT).split(b'\0')
        for name in filter(None, names):
            path = ROOT / os.fsdecode(name)
            if path.is_file():
                self.assertFalse(violations(name) | violations(path.read_bytes()), path)

    def test_private_patterns_are_detected(self):
        for rule, value in [('home-path', b'/ho' + b'me/fixture/project'), ('mac', b':'.join([b'04'] * 6)),
                            ('udev-serial', b'ATTRS{serial}' + b'=="unit123"'),
                            ('checkout', b'../../' + b'newt-hub/crates'),
                            ('checkout', b'newt-hub-' + b'pin-123'),
                            ('repository', b'owner/' + b'newt-hub at commit'),
                            ('repository', b'owner/' + b'newt-hub.git'),
                            ('repository', b'owner/' + b'newt-hub.'),
                            ('repository', b'owner/' + b'newt-hub.git.'),
                            ('repository', b'~/' + b'newt-hub'),
                            ('serial', b'/dev/serial/by-id/usb-' + b'1234567'),
                            ('runbook', b'newt-' + b'flight'), ('runbook', b'NEWT-PRIVATE-' + b'RULES')]:
            self.assertIn(rule, violations(value))
        self.assertFalse(violations(b'State/newt-hub.nhr'))

    def test_no_overlay_without_verified_inputs(self):
        from unittest.mock import patch
        with tempfile.TemporaryDirectory() as scratch, patch.dict(os.environ, NEWT_HUB_CHECKOUT=''):
            destination = Path(scratch)
            with self.assertRaisesRegex(ValueError, 'NEWT_HUB_CHECKOUT'):
                hub_workspace.configure(ROOT, destination, {})
            self.assertFalse(list(destination.iterdir()))
            env = {}
            with self.assertRaisesRegex(ValueError, 'NEWT_HUB_CHECKOUT'):
                hub_workspace.prepare(ROOT, destination, env)
            self.assertEqual(env, {})
            self.assertFalse(list(destination.iterdir()))


if __name__ == '__main__':
    unittest.main()
