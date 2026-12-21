"""The qualified firmware and asset names of one GitHub release."""
from dataclasses import dataclass, replace
from pathlib import Path
import re

from bench_candidate import json_bytes, require, sha
from daily_firmware import A4_WIFI_UPDATE, default_build
from device_profiles import A4, PROFILES, X3, Profile
from release_tools import NIGHTLY
from update_manifest import SEMVER2, UpdateManifest, parse_manifest, write_manifest
from update_publish import newt_manifest

LEGACY_ASSETS = ('newt.bin', 'newt.manifest')


@dataclass(frozen=True)
class TargetInput:
    image: bytes
    receipt: dict
    bench: Path | None = None
    simulator: Path | None = None


@dataclass(frozen=True)
class TargetRelease:
    profile: Profile
    image: bytes
    manifest: bytes
    identity: UpdateManifest
    commit: str
    bench: Path | None
    simulator: Path | None

    @classmethod
    def checked(cls, target, candidate):
        profile = PROFILES[target]
        image, receipt = candidate.image, candidate.receipt
        manifest = newt_manifest(image, receipt, profile, tagged=True, a4_build=A4_WIFI_UPDATE)
        identity = UpdateManifest(receipt['firmware_version'], receipt['build_id'], len(image), sha(image), target)
        require(parse_manifest(manifest) == identity, f'{target}: format-2 manifest differs from the checked image')
        return cls(profile, image, manifest, identity, receipt['git_revision'], candidate.bench, candidate.simulator)

    @property
    def asset_names(self):
        return target_asset_names(self.profile.id)

    @property
    def qualified_manifest(self):
        # X3 qualification still uses the same format-1 card pair older releases installed.
        if self.profile.legacy_release_alias:
            return write_manifest(replace(self.identity, target=None))
        return self.manifest

    def files(self):
        image_name, manifest_name = self.asset_names
        yield image_name, self.image
        yield manifest_name, self.manifest
        if self.profile.legacy_release_alias:
            yield LEGACY_ASSETS[0], self.image
            yield LEGACY_ASSETS[1], self.qualified_manifest

    def qualify(self, previous_version):
        identity = self.identity
        expected = {'target': self.profile.id, 'version': identity.version, 'build': identity.build,
                    'bin_sha256': identity.sha256, 'manifest_sha256': sha(self.qualified_manifest)}
        bench = {**expected, 'boot': 'VALID', 'home': True}
        journey = {**expected, 'home_matches': True, 'saved_page_matches': True}
        a4 = self.profile == A4
        if a4:
            bench['boot_proof'] = 'factory-slot-readback'
        label = 'upgrade journey' if a4 else 'simulator journey'
        refusals, install = receipt_refusals('bench install', self.bench, previous_version, bench)
        failures, upgrade = receipt_refusals(label, self.simulator, previous_version, journey)
        if refusals or failures:
            return refusals + failures
        # Older receipts omit status; an explicit one must say PASS.
        if any(record.get('status', 'PASS') != 'PASS' for record in (install, upgrade)):
            refusals.append(f'Both {self.profile.id} receipts must pass')
        if a4:
            if upgrade.get('kind') not in ('physical-ota', 'simulator'):
                refusals.append('The eego-a4 journey requires kind physical-ota or simulator')
            if previous_version is None:
                start = install['from_version']
                if not re.fullmatch(NIGHTLY, start) or upgrade['from_version'] != start:
                    refusals.append('Both eego-a4 receipts must start from the same soaked nightly')
        elif upgrade.get('kind', 'simulator') != 'simulator':
            refusals.append('The X3 journey requires a simulator')
        return refusals


def target_asset_names(target):
    return f'newt-{target}.bin', f'newt-{target}.manifest'


def receipt_refusals(kind, path, previous, expected):
    label = f"{expected['target']} {kind} receipt"
    if path is None:
        return [f'No {label}'], None
    try:
        record = json_bytes(path.read_bytes())
        require(isinstance(record, dict), 'expected a JSON object')
    except (OSError, ValueError) as error:
        return [f'The {label} cannot be read: {error}'], None
    found = [f'The {label} has {key}={record.get(key)!r}, expected {value!r}'
             for key, value in expected.items()
             if type(record.get(key)) is not type(value) or record.get(key) != value]
    baseline = record.get('from_version')
    if (not isinstance(baseline, str) or not SEMVER2.fullmatch(baseline) or baseline == expected['version']
            or (previous is not None and baseline != previous)):
        found.append(f'The {label} must start from {previous or "its qualified starting version"}')
    return found, record


def latest_versions(releases):
    """Published stable versions by target, including the original X3 asset names."""
    latest = {}
    for release in sorted(releases, key=lambda row: row.get('published_at') or '', reverse=True):
        names = {asset['name'] for asset in release.get('assets', ())}
        tag = release['tag_name']
        if not tag.startswith('v') or not SEMVER2.fullmatch(tag[1:]):
            continue
        for profile in PROFILES.values():
            if set(target_asset_names(profile.id)) <= names or (profile.legacy_release_alias and set(LEGACY_ASSETS) <= names):
                latest.setdefault(profile.id, tag[1:])
    return latest


def target_paths(targets, option, values):
    paths = {}
    for value in values:
        target, equals, path = value.partition('=')
        if len(targets) == 1 and (not equals or target not in PROFILES):
            target, path = targets[0], value
        require(target in targets and path, f'{option} requires a path for a selected target (TARGET=PATH)')
        require(target not in paths, f'{option} was supplied twice for {target}')
        paths[target] = Path(path)
    return paths


def release_targets(value):
    targets = value.split(',')
    require(len(set(targets)) == len(targets) and all(target in PROFILES for target in targets),
            '--targets must list distinct registered target IDs')
    return tuple(targets)


def release_inputs(args, root):
    targets = release_targets(args.targets)
    images = target_paths(targets, '--image', args.image)
    receipts = target_paths(targets, '--receipt', args.receipt)
    bench = target_paths(targets, '--bench-receipt', args.bench_receipt)
    simulator = target_paths(targets, '--simulator-receipt', args.simulator_receipt)
    inputs = {}
    for target in targets:
        directory, receipt_path = default_build(PROFILES[target], a4_build=A4_WIFI_UPDATE)
        try:
            image = images.get(target, root / directory / 'firmware.bin').read_bytes()
            receipt = json_bytes(receipts.get(target, root / receipt_path).read_bytes())
        except (OSError, ValueError) as error:
            raise ValueError(f'{target}: cannot read image and clean build receipt: {error}') from error
        inputs[target] = TargetInput(image, receipt, bench.get(target), simulator.get(target))
    return inputs


def add_input_arguments(parser):
    parser.add_argument('--targets', default=X3.id,
                        help=f'comma-separated registered targets (default: {X3.id})')
    for option, help_text in (
            ('--image', 'firmware binary (defaults to the target build output)'),
            ('--receipt', 'clean build identity receipt (defaults to the target build output)'),
            ('--bench-receipt', 'bench install receipt'),
            ('--simulator-receipt', 'upgrade journey receipt (X3 simulator, A4 physical-ota or simulator)')):
        parser.add_argument(option, action='append', default=[], metavar='[TARGET=]PATH', help=help_text)
