#!/usr/bin/env python3
"""Publish a Newt update: `newt.bin` and `newt.manifest`, ready for /Newt/Update/.

One format for every source (docs/UPDATES.md, "Card install"): the same two files
serve the card, a release and the online check, so nothing here names a
source or a path. Another firmware needs no manifest: its own `.bin` file
goes in /Newt/Update/ as it is. The shipped parser (rust/core/src/update_manifest.rs)
and install checks (rust/core/src/slot_installer.rs) are the authority; this
refuses what they would refuse, and any Newt image that is not a clean build.
Offline: no device, no network.

  update_publish.py newt --out DIR       (this checkout's last clean build)
  update_publish.py newt --image BIN --receipt JSON --out DIR
  update_publish.py newt --candidate DIR --manifest-sha256 HASH --out DIR
"""
from __future__ import annotations
import argparse
import os
from pathlib import Path
import re
import sys

from bench_candidate import VARIANT, Candidate, json_bytes, require, sha, validate_image
from daily_firmware import A4_OFFLINE, BUILD_DIRECTORY, IDENTITY_RECEIPT, IMAGE, default_build, require_daily_image
from device_profiles import PROFILES, X3, target_argument
from update_manifest import SEMVER2, UpdateManifest, write_manifest
import x3_slots
from x3_slots import HEAD, NEWT_BUILD_BYTES, NEWT_IDENTITY_AT, NEWT_VERSION_BYTES

ROOT = Path(__file__).resolve().parents[1]

def newt_manifest(image, receipt, profile=X3, *, tagged=False, a4_build=A4_OFFLINE):
    """A clean build's manifest, from its image and identity receipt."""
    require(isinstance(receipt, dict), 'The identity receipt is not a JSON object')
    if profile.legacy_release_alias:
        require_daily_image(receipt)
        require(receipt.get('target', profile.id) == profile.id, 'The build receipt names a different target')
        variant = VARIANT
    else:
        require(receipt.get('image') == IMAGE and receipt.get('features') == list(a4_build.features) and
                receipt.get('target') == profile.id, f'Publication requires the {a4_build.variant} image and target receipt')
        variant = a4_build.variant
    require(receipt.get('dirty') is False, 'The build is dirty: commit the source and rebuild clean')
    require(receipt.get('variant') == variant, f'The receipt is not for the one firmware build ({variant})')
    build, revision = receipt.get('build_id'), receipt.get('git_revision')
    require(isinstance(build, str) and re.fullmatch('[0-9a-f]{12}', build) is not None,
            'The build ID is not exactly 12 lowercase hex')
    require(isinstance(revision, str) and revision[:12] == build, "The build ID is not the receipt's Git revision")
    require(receipt.get('binary_sha256') == sha(image), 'The image differs from its identity receipt')
    version = receipt.get('firmware_version')
    require(isinstance(version, str) and SEMVER2.fullmatch(version) is not None,
            'The firmware version is not SemVer 2.0.0')
    # The identity field keeps a NUL after the version.
    require(len(version) < NEWT_VERSION_BYTES,
            f'The firmware version is longer than {NEWT_VERSION_BYTES - 1} characters')
    validate_image(image, build, profile)
    require(x3_slots.classify(image[:HEAD], profile).kind == 'newt', 'The image lacks the target Newt mark')
    if not profile.legacy_release_alias:
        require(x3_slots.image_intact(image, profile.slot_bytes, profile), 'Invalid target app image structure')
        require(image[80:112] == b'Newt'.ljust(32, b'\0'), 'The app descriptor does not name Newt')
    # Byte for byte, NUL padding included, as the device's headMatchesManifest compares it.
    identity = image[NEWT_IDENTITY_AT:NEWT_IDENTITY_AT + NEWT_VERSION_BYTES + NEWT_BUILD_BYTES]
    expected = version.encode().ljust(NEWT_VERSION_BYTES, b'\0') + build.encode().ljust(NEWT_BUILD_BYTES, b'\0')
    require(identity == expected, "The image's identity block differs from the receipt's version and build")
    target = profile.id if tagged or not profile.legacy_release_alias else None
    return write_manifest(UpdateManifest(version, build, len(image), sha(image), target))


def publish(out, kind, image, text):
    """Writes `<kind>.bin`, then `<kind>.manifest`; never replaces either. Returns their SHA-256s."""
    return publish_files(out, {f'{kind}.bin': image, f'{kind}.manifest': text})


def publish_files(out, files):
    """Stage checked files without replacing any existing output."""
    out.mkdir(parents=True, exist_ok=True)
    taken = [name for name in files if os.path.lexists(out / name)]
    require(not taken, f'{out} already holds {" and ".join(taken)}; publish into a new folder')
    for name, data in files.items():
        with (out / name).open('xb') as file:
            file.write(data)
    # Digests of the files as written, not of what was meant to be written.
    return [(name, sha((out / name).read_bytes())) for name in files]


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.split('\n\n')[0])
    kinds = parser.add_subparsers(dest='kind', required=True)
    newt = kinds.add_parser('newt', help="a clean build's image and identity receipt")
    target_argument(newt)
    newt.add_argument('--format', type=int, choices=(1, 2), help='default: legacy for X3, target-tagged for A4')
    newt.add_argument('--image', type=Path, help=f'default: {BUILD_DIRECTORY}/firmware.bin')
    newt.add_argument('--receipt', type=Path, help=f'default: {IDENTITY_RECEIPT}')
    newt.add_argument('--candidate', type=Path, help='a bench candidate directory (docs/bench-flash.md)')
    newt.add_argument('--manifest-sha256', help="the candidate's reviewed manifest SHA-256")
    newt.add_argument('--out', type=Path, required=True, help='a folder without these two files yet')
    args = parser.parse_args(argv)
    if args.kind == 'newt' and (bool(args.candidate) != bool(args.manifest_sha256) or
                                (args.candidate and (args.image or args.receipt))):
        parser.error('use --candidate with --manifest-sha256, or --image and --receipt')
    profile = PROFILES[args.target]
    if args.format == 1 and not profile.legacy_release_alias:
        parser.error('format 1 is only for Xteink X3')
    try:
        if args.candidate:
            candidate = Candidate(args.candidate, args.manifest_sha256, profile)
            image, receipt = candidate.image, candidate.identity
        else:
            directory, receipt_path = default_build(profile)
            image = (args.image or ROOT / directory / 'firmware.bin').read_bytes()
            receipt = json_bytes((args.receipt or ROOT / receipt_path).read_bytes())
        text = newt_manifest(image, receipt, profile, tagged=args.format == 2)
        digests = publish(args.out, args.kind, image, text)
    except (OSError, KeyError, TypeError, ValueError) as error:
        print(f'Publish refused: {error}', file=sys.stderr)
        return 1
    print(text.decode(), end='')
    print('Copy newt.bin and newt.manifest to /Newt/Update/ on the card.')
    for name, digest in reversed(digests):
        print(f'{name} sha256 {digest}')
    return 0


if __name__ == '__main__':
    sys.exit(main())
