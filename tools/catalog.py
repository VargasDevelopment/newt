#!/usr/bin/env python3
"""Write readnewt.com's release catalog and update pointers from GitHub releases (docs/UPDATES.md,
"Catalog and update pointers").

The output is a function of the published releases alone: no clock and no hand input, so the
same releases always give the same bytes. GitHub Releases stay the authority for every file;
the catalog and pointers only name them. One run writes a new folder:

  catalog.json                          (schema newt-catalog-1)
  updates/1/<target>/stable.manifest    (only when the chosen stable release carries target-named assets)
  updates/1/<target>/test.manifest      (only when the chosen test release carries target-named assets)

A pointer is an exact byte copy of the chosen release's newt-<target>.manifest. An X3 release from
before target-named assets has only newt.bin and the format-1 newt.manifest; it still appears in
catalog.json, but emits no pointer under updates/1/ because pointer-client firmware derives
newt-<target>.bin from the pointer and would otherwise hit a dangling image URL. When the highest
release for a channel is legacy-only, the pointer is omitted rather than silently falling back to
an older release behind catalog.json.

Input is VargasDevelopment/newt's releases through gh, or a snapshot folder: releases.json (GitHub's release
objects) and assets/<tag>/<name> (the manifest files). --check writes nothing: it rebuilds the
output and refuses any missing, extra or different file in DIR.

  catalog.py --github --out DIR
  catalog.py --snapshot SNAPSHOT --out DIR
  catalog.py --snapshot SNAPSHOT --check DIR
"""
from __future__ import annotations
import argparse
from dataclasses import dataclass
from datetime import datetime
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile

from bench_candidate import require, sha
from device_profiles import PROFILES
from release_assets import LEGACY_ASSETS, target_asset_names
from release_tools import ANY_NIGHTLY, CORE
from update_manifest import parse_manifest

SCHEMA = 'newt-catalog-1'
REPOSITORY = 'VargasDevelopment/newt'
CATALOG = 'catalog.json'
POINTERS = 'updates/1'
NOTICES = 'NOTICES.txt'
PUBLISHED = '%Y-%m-%dT%H:%M:%SZ'  # GitHub's published_at
HISTORY = 20  # stable releases listed for What's new and per-target history
DIGEST = re.compile('sha256:([0-9a-f]{64})')
STABLE_TAG = re.compile('v' + CORE)
NIGHTLY_TAG = re.compile('v' + ANY_NIGHTLY)


def semver_key(version):
    """SemVer 2.0.0 precedence: a pre-release sorts below its release, and numeric identifiers
    below alphanumeric ones."""
    core, _, pre = version.partition('-')
    numbers = tuple(map(int, core.split('.')))
    if not pre:
        return numbers, (1,)
    return numbers, (0, tuple((0, int(part), '') if part.isdigit() else (1, 0, part) for part in pre.split('.')))


@dataclass(frozen=True)
class Build:
    """One release's verified image and manifest for one target.

    `pointer` is the exact bytes of `newt-<target>.manifest`, or None for a legacy-only X3 release.
    """
    entry: dict    # the catalog's view of it
    pointer: bytes | None


def digest(release, asset):
    found = DIGEST.fullmatch(str(asset.get('digest')))
    require(found is not None, f"{release['tag_name']}: {asset['name']} has no SHA-256 digest")
    return found[1]


def pair(names, profile):
    """(legacy, (image, manifest)): the release's complete pair for `profile`, or None. Its
    target-named pair decides; only an X3 release with none of those falls back to the legacy pair."""
    named = target_asset_names(profile.id)
    legacy = profile.legacy_release_alias and not any(name in names for name in named)
    chosen = LEGACY_ASSETS if legacy else named
    return (legacy, chosen) if all(name in names for name in chosen) else None


def carries(release, profile):
    return pair({asset['name'] for asset in release['assets']}, profile) is not None


def checked(release, read):
    """{target: Build} for every target the release carries, by target ID. Refuses a release with a
    repeated asset name, no NOTICES.txt or publication time, or a complete pair that disagrees with
    itself or its tag."""
    tag = release['tag_name']
    assets = {asset['name']: asset for asset in release['assets']}
    require(len(assets) == len(release['assets']), f'{tag} repeats an asset name')
    require(NOTICES in assets, f'{tag} has no {NOTICES}')
    try:
        published = datetime.strptime(release['published_at'], PUBLISHED)
    except (KeyError, TypeError, ValueError):
        published = None
    # GitHub's one format, exactly: strptime alone also takes 2026-1-2t3:4:5z
    require(published is not None and published.strftime(PUBLISHED) == release['published_at'],
            f'{tag} has no publication time')
    shared = {'published': published.date().isoformat(),
              'notices': {'name': NOTICES, 'sha256': digest(release, assets[NOTICES])}}
    return {profile.id: verified(release, assets, profile, read, shared, *found)
            for profile in PROFILES.values() if (found := pair(assets, profile))}


def verified(release, assets, profile, read, shared, legacy, names):
    """The release's build for `profile` from its complete pair `names`."""
    tag = release['tag_name']
    image, manifest = (assets[name] for name in names)
    label = f'{tag}: {manifest["name"]}'
    data = read(release, manifest)
    require(sha(data) == digest(release, manifest) and len(data) == manifest['size'],
            f'{label} differs from its release asset')
    parsed = parse_manifest(data)
    require(parsed is not None, f'{label} is not a valid Newt manifest')
    require(parsed.target == (None if legacy else profile.id), f'{label} names target {parsed.target}')
    require(parsed.version == tag[1:], f'{label} is version {parsed.version}')
    require(parsed.size <= profile.usable_bytes, f'{label} is larger than the {profile.short_name} app slot')
    require(parsed.size == image['size'] and parsed.sha256 == digest(release, image),
            f'{label} does not match {image["name"]}')
    entry = {
        'version': parsed.version,
        'tag': tag,
        'build': parsed.build,
        'published': shared['published'],
        'image': {'name': image['name'], 'size': parsed.size, 'sha256': parsed.sha256},
        'manifest': {'name': manifest['name'], 'sha256': digest(release, manifest)},
        'notices': shared['notices'],
    }
    return Build(entry, None if legacy else data)


def kind(release):
    """'stable' or 'nightly' (docs/RELEASING.md), or None for a draft or any other release, such as a
    hand-published candidate, which no channel offers. Refuses a row GitHub would not send, which
    would otherwise just count for nothing."""
    require(isinstance(release, dict) and isinstance(release.get('draft'), bool),
            f'A release row has no draft flag: {str(release)[:80]}')
    if release['draft']:
        return None
    tag, prerelease = release.get('tag_name'), release.get('prerelease')
    require(isinstance(tag, str) and isinstance(prerelease, bool), f'Release {tag!r} has no tag or pre-release flag')
    if not prerelease and STABLE_TAG.fullmatch(tag):
        return 'stable'
    if prerelease and NIGHTLY_TAG.fullmatch(tag):
        return 'nightly'
    return None


def catalog_files(releases, read):
    """{path: bytes} for catalog.json and every pointer. Chooses releases by their asset names, then
    checks every release the output names (each channel's and the history's), for every target it
    carries; any failure refuses the catalog. CI keeps every nightly, so the manifests of a release
    no output names are never downloaded and cannot block it."""
    kinds = [kind(release) for release in releases]
    tags = [release['tag_name'] for release in releases if not release['draft']]
    require(len(set(tags)) == len(tags), 'A tag has more than one release')
    counted = sorted(((release, found) for release, found in zip(releases, kinds) if found),
                     key=lambda item: semver_key(item[0]['tag_name'][1:]), reverse=True)
    stables = [release for release, found in counted if found == 'stable']
    everything = [release for release, _ in counted]
    chosen = {(profile.id, channel): next((release for release in candidates if carries(release, profile)), None)
              for profile in PROFILES.values() for channel, candidates in (('stable', stables), ('test', everything))}
    history = [release for release in stables
               if any(carries(release, profile) for profile in PROFILES.values())][:HISTORY]
    named = {release['tag_name']: release for release in [*chosen.values(), *history] if release}
    builds = {tag: checked(release, read) for tag, release in named.items()}

    files, targets = {}, {}
    for (target, channel), release in chosen.items():
        found = release and builds[release['tag_name']][target]
        targets.setdefault(target, {})[channel] = found and found.entry
        if found and found.pointer is not None:
            files[f'{POINTERS}/{target}/{channel}.manifest'] = found.pointer
    rows = [{'version': release['tag_name'][1:], 'channel': 'stable', 'targets': list(builds[release['tag_name']])}
            for release in history]
    catalog = {'schema': SCHEMA, 'repository': REPOSITORY, 'targets': targets, 'releases': rows}
    files[CATALOG] = (json.dumps(catalog, indent=2) + '\n').encode('ascii')
    return files


def write_tree(out, files):
    """Writes every file into a new folder, then moves it to `out` in one rename; never replaces."""
    require(not os.path.lexists(out), f'{out} already exists; write into a new folder')
    out.parent.mkdir(parents=True, exist_ok=True)
    staging = Path(tempfile.mkdtemp(prefix=f'.{out.name}-', dir=out.parent))
    try:
        for path, data in files.items():
            (staging / path).parent.mkdir(parents=True, exist_ok=True)
            (staging / path).write_bytes(data)
        staging.rename(out)
    except BaseException:
        shutil.rmtree(staging)
        raise


def drift(out, files):
    """Every way the folder `out` differs from `files`: a missing, extra or changed file. A symlink
    counts as a file, so a linked folder cannot hide pointers, and never matches, since an upload
    may copy the link rather than its bytes."""
    found = {path.relative_to(out).as_posix(): path for path in out.rglob('*')
             if path.is_symlink() or not path.is_dir()}
    return ([f'missing {path}' for path in sorted(files.keys() - found.keys())] +
            [f'unexpected {path}' for path in sorted(found.keys() - files.keys())] +
            [f'differs {path}' for path in sorted(files.keys() & found.keys())
                                if found[path].is_symlink() or found[path].read_bytes() != files[path]])


def snapshot_input(folder):
    """Releases and a manifest reader from a snapshot folder."""
    releases = json.loads((folder / 'releases.json').read_text(encoding='utf-8'))
    require(isinstance(releases, list), 'releases.json is not a list of releases')
    return releases, lambda release, asset: (folder / 'assets' / release['tag_name'] / asset['name']).read_bytes()


def gh(*arguments):
    answer = subprocess.run(['gh', 'api', *arguments], capture_output=True)
    require(answer.returncode == 0, f'gh api {arguments[0]} failed: {answer.stderr.decode().strip()}')
    return answer.stdout


def github_input():
    """Releases and a manifest reader from GitHub through gh (drafts are listed, then excluded)."""
    rows = gh('--paginate', f'repos/{REPOSITORY}/releases?per_page=100', '--jq', '.[] | tojson')
    return ([json.loads(row) for row in rows.splitlines()],
            lambda release, asset: gh(f'repos/{REPOSITORY}/releases/assets/{asset["id"]}',
                                      '-H', 'Accept: application/octet-stream'))


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.split('\n\n')[0])
    source = parser.add_mutually_exclusive_group(required=True)
    source.add_argument('--github', action='store_true', help=f'read the releases of {REPOSITORY} through gh')
    source.add_argument('--snapshot', type=Path, help='read releases.json and assets/<tag>/<name> from a folder')
    output = parser.add_mutually_exclusive_group(required=True)
    output.add_argument('--out', type=Path, help='a new folder to write')
    output.add_argument('--check', type=Path, help='a written folder to compare, byte for byte')
    args = parser.parse_args(argv)
    try:
        releases, read = snapshot_input(args.snapshot) if args.snapshot else github_input()
        files = catalog_files(releases, read)
        if args.check:
            require(args.check.is_dir(), f'{args.check} is not a folder')
            differences = drift(args.check, files)
            require(not differences, f'{args.check} has drifted: ' + '; '.join(differences))
        else:
            write_tree(args.out, files)
    except (AttributeError, OSError, KeyError, TypeError, ValueError) as error:
        print(f'Catalog refused: {error}', file=sys.stderr)
        return 1
    for path, data in sorted(files.items()):
        print(f'{path} sha256 {sha(data)}')
    return 0


if __name__ == '__main__':
    sys.exit(main())
