#!/usr/bin/env python3
"""End-to-end offline qualification of the legacy -> pointer -> subsequent-update OTA journey.

Wires together the real components across all three rollout legs with zero network access:
  Leg 1: tools/legacy_release_compat.py extracts and compiles the real historical Rust parsers
         from pinned immutable release commits (v0.12.0..v0.14.1, verifying local tag refs when
         present) and verifies they parse a dual-asset cutover release (v0.15.0) cleanly,
         selecting the legacy X3 newt.bin + format-1 newt.manifest pair; the real X3 SlotInstaller
         then installs v0.15.0 into app1 on a running 0.14.1 device.
  Leg 2: tools/catalog.py enforces the rollout invariant across four snapshots — pre-cutover
         (v0.14.1 legacy-only), X3-only target-named cutover (v0.14.2), dual-target cutover
         (v0.15.0), and post-cutover (v0.16.0 + v0.16.1-dev.2612211500) — with --check verifying
         zero drift.
  Leg 3: The real compiled HEAD firmware preview binaries for both Xteink X3 and EEGO A4
         (tools/rust_preview.py) check the exact pointer files emitted by tools/catalog.py
         plus the GitHub-path target-named .bin assets (legacy newt.bin returns 404) over the
         local preview HTTPS fake:
           - X3 continuous app0 (0.14.1) -> app1 (0.15.0 pending->confirmed) -> app0 (0.16.0)
           - A4 0.15.0 -> 0.16.0 (pointer check, SHA-256 verification, atomic card staging, install)
           - X3 0.16.1-dev.2612211500 -> 0.16.0 official return (Test builds Off, sidecar + confirm)
           - Corrupt same-size digest fails as WrongFile without staging newt.manifest
           - Swapped X3/A4 pointers fail closed (WrongDevice, zero /Newt/Update mutations)
           - Pre-cutover catalog tree (omitted stable.manifest -> 404) fails closed (NoRelease)

These are host/preview facts only; RF, TLS, flash and panel hardware remain physical checks.
"""
import argparse
from contextlib import redirect_stderr, redirect_stdout
import importlib.util
import io
import json
from pathlib import Path
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / 'tools'), str(ROOT / 'rust/host/preview')]

from bench_candidate import sha  # noqa: E402
import catalog  # noqa: E402
from device_profiles import A4, PROFILES, X3  # noqa: E402
import legacy_release_compat  # noqa: E402
import preview_driver  # noqa: E402
from release_assets import LEGACY_ASSETS, TargetRelease, target_asset_names  # noqa: E402
import rust_preview  # noqa: E402
import update_fixtures  # noqa: E402
from update_manifest import UpdateManifest, write_manifest  # noqa: E402
import x3_slots  # noqa: E402

CONFIRM, DOWN = 1, 5
READY, NO_RELEASE, WRONG_FILE, WRONG_DEVICE = 3, 8, 9, 14  # newt_core::update_online::OnlineCheck::diagnostic_code
OPEN_UPDATE = update_fixtures.open_update()
CHECK_ONLINE = [*OPEN_UPDATE, CONFIRM]

PRE_VERSION = '0.14.1'
X3_ONLY_CUTOVER = '0.14.2'
CUTOVER_VERSION = '0.15.0'
NEXT_STABLE = '0.16.0'
NEXT_NIGHTLY = '0.16.1-dev.2612211500'
MUTATING_CARD_CALLS = ('card-write', 'card-truncate', 'card-unlink', 'card-rename', 'card-sync')
NOTICES = b'Newt third-party notices\n'
COMMIT = '0' * 40


class ReleaseSnapshot:
    """Synthetic GitHub release snapshot built from real ESP32 images and TargetRelease layouts."""

    def __init__(self):
        self.releases = []
        self.assets_by_tag = {}
        self.assets_by_id = {}
        self.targets = {}
        self._next_id = 1000

    def _add_asset(self, tag, name, data):
        asset_id = self._next_id
        self._next_id += 1
        self.assets_by_tag[tag, name] = data
        self.assets_by_id[asset_id] = data
        return {
            'id': asset_id,
            'name': name,
            'size': len(data),
            'digest': 'sha256:' + sha(data),
            'browser_download_url': f'{update_fixtures.RELEASE_SOURCE}/download/{tag}/{name}',
        }

    def add_legacy_x3(self, version, *, day):
        """Pre-cutover X3 release: carries only legacy newt.bin + format-1 newt.manifest."""
        tag = 'v' + version
        image = update_fixtures.newt_image(version, a4=False)
        manifest = write_manifest(UpdateManifest(version, update_fixtures.BUILD, len(image), sha(image), None))
        assets = [
            self._add_asset(tag, LEGACY_ASSETS[0], image),
            self._add_asset(tag, LEGACY_ASSETS[1], manifest),
            self._add_asset(tag, 'NOTICES.txt', NOTICES),
        ]
        release = {
            'tag_name': tag,
            'draft': False,
            'prerelease': '-' in version,
            'published_at': f'2026-12-{day:02}T12:00:00Z',
            'assets': assets,
        }
        self.releases.append(release)
        return release

    def add_dual_asset(self, version, profiles=(X3, A4), *, day):
        """Target-named release using TargetRelease's canonical asset layout (incl. X3 legacy alias)."""
        tag = 'v' + version
        assets = []
        for profile in profiles:
            image = update_fixtures.newt_image(version, a4=(profile == A4))
            identity = UpdateManifest(version, update_fixtures.BUILD, len(image), sha(image), profile.id)
            manifest = write_manifest(identity)
            target_release = TargetRelease(profile, image, manifest, identity, COMMIT, None, None)
            self.targets[tag, profile.id] = target_release
            for name, data in target_release.files():
                assets.append(self._add_asset(tag, name, data))
        assets.append(self._add_asset(tag, 'NOTICES.txt', NOTICES))
        release = {
            'tag_name': tag,
            'draft': False,
            'prerelease': '-' in version,
            'published_at': f'2026-12-{day:02}T12:00:00Z',
            'assets': assets,
        }
        self.releases.append(release)
        return release

    def write_snapshot(self, folder, up_to_tags):
        """Write a tools/catalog.py --snapshot folder containing only `up_to_tags`."""
        selected = [row for row in self.releases if row['tag_name'] in up_to_tags]
        (folder / 'assets').mkdir(parents=True, exist_ok=True)
        (folder / 'releases.json').write_text(json.dumps(selected, indent=2) + '\n', encoding='utf-8')
        for row in selected:
            tag = row['tag_name']
            tag_dir = folder / 'assets' / tag
            tag_dir.mkdir(exist_ok=True)
            for asset in row['assets']:
                name = asset['name']
                if name.endswith('.manifest'):
                    (tag_dir / name).write_bytes(self.assets_by_tag[tag, name])
        return folder

    def release_for(self, tag):
        return next(row for row in self.releases if row['tag_name'] == tag)


def run_catalog(catalog_module, *argv):
    stdout, stderr = io.StringIO(), io.StringIO()
    with redirect_stdout(stdout), redirect_stderr(stderr):
        rc = catalog_module.main(list(map(str, argv)))
    return rc, stdout.getvalue(), stderr.getvalue()


def online_result(log):
    lines = [line for line in log.splitlines() if line.startswith('Newt update online: result ')]
    return int(lines[-1].split()[4].rstrip(',')) if lines else None


def init_device_world(world, binary, profile, running_version, *, running_image=None, save_wifi=True):
    """Initialize a fresh preview world for `profile` running `running_version`."""
    is_a4 = profile == A4
    partitions = world / 'partitions'
    partitions.mkdir(parents=True, exist_ok=True)
    app0 = running_image if running_image is not None else update_fixtures.newt_image(running_version, a4=is_a4)
    (partitions / 'app0.bin').write_bytes(app0)
    (partitions / 'app1.bin').unlink(missing_ok=True)
    (partitions / 'otadata.bin').write_bytes(update_fixtures.otadata((1, update_fixtures.STATE_VALID)))
    (world / 'card/Newt/State').mkdir(parents=True, exist_ok=True)
    (world / 'card/Newt/Update').mkdir(parents=True, exist_ok=True)
    conf = {
        'wifi.networks': ';'.join(f'{r},{o},{n}' for r, o, n in update_fixtures.NETWORKS),
        'wifi.first': '7',
        'image.version': running_version,
    }
    (world / 'fixture.conf').write_text(''.join(f'{k}={v}\n' for k, v in conf.items()), encoding='utf-8')
    if is_a4:
        rust_preview.run(binary, world, preview_driver.SKIP_QUICK_START)
    if save_wifi:
        rust_preview.run(binary, world, update_fixtures.save_open_network(is_a4))


def seed_http_from_catalog(world, catalog_out, snapshot, active_tags, *, swap_targets=False):
    """Serve `catalog_out`'s pointer tree (404 for any omitted pointer) and target-named .bin assets.

    Legacy `newt.bin` URLs are served as HTTP 404 so pointer-client firmware cannot pass by
    fetching the legacy alias instead of `newt-<target>.bin`.
    """
    responses = world / 'http'
    responses.mkdir(exist_ok=True)
    header = b'200\nDate: Fri, 20 Nov 2026 12:00:00 GMT\n\n'
    swap = {X3.id: A4.id, A4.id: X3.id}
    for profile in PROFILES.values():
        source_target = swap.get(profile.id, profile.id) if swap_targets else profile.id
        for channel in ('stable', 'test'):
            pointer_path = catalog_out / catalog.POINTERS / source_target / f'{channel}.manifest'
            url = update_fixtures.pointer_url(profile.id, channel)
            reply = header + pointer_path.read_bytes() if pointer_path.is_file() else b'404\n\n'
            (responses / update_fixtures.http_name(url)).write_bytes(reply)
    for row in snapshot.releases:
        tag = row['tag_name']
        if tag not in active_tags:
            continue
        present = {asset['name']: asset for asset in row['assets']}
        legacy_url = f'{update_fixtures.RELEASE_SOURCE}/download/{tag}/{LEGACY_ASSETS[0]}'
        (responses / update_fixtures.http_name(legacy_url)).write_bytes(b'404\n\n')
        for profile in PROFILES.values():
            bin_name = target_asset_names(profile.id)[0]
            url = update_fixtures.image_url(tag[1:], profile.id)
            if bin_name in present:
                data = snapshot.assets_by_tag[tag, bin_name]
                (responses / update_fixtures.http_name(url)).write_bytes(header + data)
            else:
                (responses / update_fixtures.http_name(url)).write_bytes(b'404\n\n')


def boot_selection(directory):
    """Return (slot, seq, state) for the record the bootloader will follow next (tools/x3_slots.py)."""
    ota = (directory / 'partitions/otadata.bin').read_bytes()
    records = x3_slots.selections(ota)
    record = records[x3_slots.boot_record(ota)]
    return (record.seq - 1) % 2, record.seq, record.state


def run_on_slot(binary, world, keys, *, running_slot=0):
    """Play `keys` through `rust_preview.boot`, stopping when a restart selects the OTHER slot."""
    if running_slot == 0:
        return rust_preview.run(binary, world, keys)
    log = world / 'serial.log'
    log.unlink(missing_ok=True)
    kind, remaining = 'power-on', list(keys)
    while True:
        reason, remaining = rust_preview.boot(binary, world, remaining, kind)
        if reason != 'restart':
            break
        chosen_slot, _, _ = boot_selection(world)
        if chosen_slot != running_slot:
            assert not remaining, f'presses left after restart into slot {chosen_slot}: {remaining}'
            return [], log.read_text(errors='replace')
        kind = 'software'
    assert not remaining, f'{len(remaining)} presses left after {reason}'
    return [], log.read_text(errors='replace') if log.exists() else ''


def check_legacy_tag_ref_guards():
    """Verify legacy_release_compat.release_commit allows missing tags (--no-tags) and refuses
    wrong-commit, corrupt, dangling, or non-commit tag refs (plus Git < 2.43 files-backend fallback)."""
    wrong_commit = legacy_release_compat.LEGACY_RELEASES[0][1]
    tag, pinned = legacy_release_compat.LEGACY_RELEASES[-1]
    ref = f'refs/tags/{tag}'
    with tempfile.TemporaryDirectory(prefix='ota-tag-guards-') as scratch:
        repo = Path(scratch) / 'repo'
        subprocess.run(['git', 'clone', '--shared', '--no-tags', '--no-checkout', '--quiet', str(ROOT), str(repo)],
                       check=True)
        # Missing tag (--no-tags checkout) falls back to the pinned immutable commit.
        assert legacy_release_compat._ref_absent_on_files_backend(repo, ref)
        assert legacy_release_compat.release_commit(repo, tag, pinned) == pinned
        # Valid tag pointing to the pinned commit passes.
        subprocess.run(['git', '-C', str(repo), 'update-ref', ref, pinned], check=True)
        assert not legacy_release_compat._ref_absent_on_files_backend(repo, ref)
        assert legacy_release_compat.release_commit(repo, tag, pinned) == pinned
        # Tag pointing to a different valid commit fails closed.
        subprocess.run(['git', '-C', str(repo), 'update-ref', ref, wrong_commit], check=True)
        try:
            legacy_release_compat.release_commit(repo, tag, pinned)
        except ValueError:
            pass
        else:
            raise AssertionError('wrong-commit tag ref was not refused')
        # Non-commit (blob) tag fails closed.
        blob = subprocess.run(['git', '-C', str(repo), 'hash-object', '-w', '--stdin'],
                              input=b'not-a-commit\n', check=True, capture_output=True).stdout.decode().strip()
        subprocess.run(['git', '-C', str(repo), 'update-ref', ref, blob], check=True)
        try:
            legacy_release_compat.release_commit(repo, tag, pinned)
        except ValueError:
            pass
        else:
            raise AssertionError('non-commit tag ref was not refused')
        # Malformed/corrupt tag ref file fails closed (never mistaken for absent).
        (repo / '.git/refs/tags' / tag).write_text('not-a-valid-sha\n', encoding='ascii')
        assert not legacy_release_compat._ref_absent_on_files_backend(repo, ref)
        try:
            legacy_release_compat.release_commit(repo, tag, pinned)
        except ValueError:
            pass
        else:
            raise AssertionError('corrupt tag ref was not refused')
        # Tag pointing to a missing/dangling object fails closed.
        (repo / '.git/refs/tags' / tag).write_text('f' * 40 + '\n', encoding='ascii')
        assert not legacy_release_compat._ref_absent_on_files_backend(repo, ref)
        try:
            legacy_release_compat.release_commit(repo, tag, pinned)
        except ValueError:
            pass
        else:
            raise AssertionError('dangling tag ref was not refused')
        # Packed dangling ref is also detected as present by the Git < 2.43 files-backend fallback.
        (repo / '.git/refs/tags' / tag).unlink()
        (repo / '.git/packed-refs').write_text(f'# pack-refs with: peeled\n{"f" * 40} {ref}\n', encoding='ascii')
        assert not legacy_release_compat._ref_absent_on_files_backend(repo, ref)


def check_leg1_and_x3_continuous_journey(snapshot, x3_binary, post_out, post_tags):
    """Leg 1 + Leg 3 X3 continuous device journey on ONE preview world:
      1. Historical X3 Rust parsers (v0.12.0..v0.14.1) parse v0.15.0's dual-asset release JSON.
      2. Running 0.14.1 in app0 installs v0.15.0's legacy newt.bin + format-1 newt.manifest into
         app1 and selects app1 in otadata.
      3. Rebooting that SAME device from app1 (pending -> confirmed) checks catalog.py's
         xteink-x3/stable.manifest, downloads v0.16.0/newt-xteink-x3.bin (legacy newt.bin is 404),
         verifies SHA-256, stages atomically, installs into app0 (1 - running), and selects app0.
    """
    pre = snapshot.release_for('v' + PRE_VERSION)
    pre_names = {asset['name'] for asset in pre['assets']}
    assert set(LEGACY_ASSETS) <= pre_names, 'pre-cutover release must carry legacy pair'
    assert target_asset_names(X3.id)[0] not in pre_names, 'pre-cutover release must be legacy-only'

    cutover_tag = 'v' + CUTOVER_VERSION
    cutover = snapshot.release_for(cutover_tag)
    draft_json = json.dumps(cutover).encode('utf-8')
    x3_cutover = snapshot.targets[cutover_tag, X3.id]
    legacy_release_compat.verify(ROOT, draft_json, x3_cutover, snapshot.assets_by_id.__getitem__)

    legacy_bin = snapshot.assets_by_tag[cutover_tag, LEGACY_ASSETS[0]]
    legacy_manifest = snapshot.assets_by_tag[cutover_tag, LEGACY_ASSETS[1]]
    assert len(legacy_bin) == x3_cutover.identity.size and sha(legacy_bin) == x3_cutover.identity.sha256, (
        'cutover legacy newt.bin disagrees with format-1 newt.manifest')

    with tempfile.TemporaryDirectory(prefix='ota-x3-continuous-') as scratch:
        world = Path(scratch)
        init_device_world(world, x3_binary, X3, PRE_VERSION, save_wifi=False)
        card = world / 'card/Newt/Update'
        (card / 'newt.bin').write_bytes(legacy_bin)
        (card / 'newt.manifest').write_bytes(legacy_manifest)
        _, log = rust_preview.run(x3_binary, world, [*OPEN_UPDATE, CONFIRM])
        assert 'Newt restarting into the new Newt' in log, 'X3 0.14.1 did not install v0.15.0 legacy pair'
        assert boot_selection(world) == (1, 2, x3_slots.STATE_NEW), (
            f'v0.15.0 legacy install did not arm app1 with STATE_NEW: {boot_selection(world)}')
        installed_cutover = (world / 'partitions/app1.bin').read_bytes()[:len(legacy_bin)]
        assert installed_cutover == legacy_bin, 'installed v0.15.0 cutover bytes differ from legacy newt.bin'

        # Boot the newly selected app1 (0.15.0 pending -> confirmed) on the SAME device directory:
        # first boot confirms app1 in partitions/state and updates newt_seen ("Updated to 0.15.0"),
        # then saves Wi-Fi and takes the subsequent 0.15.0 -> 0.16.0 pointer update into app0.
        for name in ('newt.bin', 'newt.manifest'):
            (card / name).unlink(missing_ok=True)
        (world / 'partitions/state').unlink(missing_ok=True)
        preview_driver.write_conf(world, {
            'slot.running': '1',
            'image.version': CUTOVER_VERSION,
            'image.state': '1',  # pending verify on first boot; firmware confirms after first paint
        })
        run_on_slot(x3_binary, world, [], running_slot=1)
        assert (world / 'partitions/state').read_text(encoding='utf-8').strip() == '2', (
            'v0.15.0 in app1 did not confirm itself valid on first finished paint')
        run_on_slot(x3_binary, world, update_fixtures.save_open_network(), running_slot=1)
        seed_http_from_catalog(world, post_out, snapshot, post_tags)
        _, check_log = run_on_slot(x3_binary, world, CHECK_ONLINE, running_slot=1)
        got = online_result(check_log)
        assert got == READY, f'xteink-x3 (from app1): expected OnlineCheck::Ready ({READY}), got {got}'
        target = snapshot.targets['v' + NEXT_STABLE, X3.id]
        assert (card / 'newt.bin').read_bytes() == target.image, 'xteink-x3: staged newt.bin mismatch'
        assert (card / 'newt.manifest').read_bytes() == target.manifest, 'xteink-x3: staged manifest mismatch'
        _, install_log = run_on_slot(x3_binary, world, [*OPEN_UPDATE, CONFIRM], running_slot=1)
        assert 'Newt restarting into the new Newt' in install_log, 'xteink-x3: staged 0.16.0 did not install'
        app0 = (world / 'partitions/app0.bin').read_bytes()
        assert app0[:len(target.image)] == target.image, 'xteink-x3: installed app0 differs from 0.16.0'
        assert boot_selection(world) == (0, 3, x3_slots.STATE_NEW), (
            f'xteink-x3: otadata did not arm app0 with STATE_NEW: {boot_selection(world)}')
        return installed_cutover


def build_and_verify_catalog(catalog_module, snapshot, scratch, name, tags):
    snap_dir = snapshot.write_snapshot(scratch / f'snap-{name}', tags)
    out_dir = scratch / f'out-{name}'
    rc, _, err = run_catalog(catalog_module, '--snapshot', snap_dir, '--out', out_dir)
    assert rc == 0, f'{name} catalog failed: {err}'
    rc, _, err = run_catalog(catalog_module, '--snapshot', snap_dir, '--check', out_dir)
    assert rc == 0, f'{name} catalog --check failed: {err}'
    return out_dir


def check_leg2_catalog_rollout_gate(snapshot, scratch, catalog_module=catalog):
    """Leg 2: catalog.py omits legacy-only pointers pre-cutover, emits X3-only pointers at the
    first target-named release (docs/RELEASING.md), and emits both targets at/post dual-target cutover."""
    pre_tags = {'v' + PRE_VERSION}
    x3_only_tags = pre_tags | {'v' + X3_ONLY_CUTOVER}
    cutover_tags = x3_only_tags | {'v' + CUTOVER_VERSION}
    post_tags = cutover_tags | {'v' + NEXT_STABLE, 'v' + NEXT_NIGHTLY}

    pre_out = build_and_verify_catalog(catalog_module, snapshot, scratch, 'pre', pre_tags)
    pre_catalog = json.loads((pre_out / catalog.CATALOG).read_text(encoding='utf-8'))
    assert pre_catalog['targets'][X3.id]['stable']['version'] == PRE_VERSION
    assert pre_catalog['targets'][X3.id]['stable']['image']['name'] == LEGACY_ASSETS[0]
    assert pre_catalog['targets'][A4.id] == {'stable': None, 'test': None}
    for profile in PROFILES.values():
        for channel in ('stable', 'test'):
            pointer_path = pre_out / catalog.POINTERS / profile.id / f'{channel}.manifest'
            assert not pointer_path.exists(), f'pre-cutover emitted unexpected pointer: {pointer_path}'

    x3_only_out = build_and_verify_catalog(catalog_module, snapshot, scratch, 'x3-only', x3_only_tags)
    x3_only_catalog = json.loads((x3_only_out / catalog.CATALOG).read_text(encoding='utf-8'))
    assert x3_only_catalog['targets'][X3.id]['stable']['version'] == X3_ONLY_CUTOVER
    assert x3_only_catalog['targets'][A4.id] == {'stable': None, 'test': None}
    x3_expected = snapshot.targets['v' + X3_ONLY_CUTOVER, X3.id].manifest
    for channel in ('stable', 'test'):
        assert (x3_only_out / catalog.POINTERS / X3.id / f'{channel}.manifest').read_bytes() == x3_expected
        assert not (x3_only_out / catalog.POINTERS / A4.id / f'{channel}.manifest').exists()

    cutover_out = build_and_verify_catalog(catalog_module, snapshot, scratch, 'cutover', cutover_tags)
    for profile in PROFILES.values():
        expected = snapshot.targets['v' + CUTOVER_VERSION, profile.id].manifest
        for channel in ('stable', 'test'):
            actual = (cutover_out / catalog.POINTERS / profile.id / f'{channel}.manifest').read_bytes()
            assert actual == expected, f'cutover {profile.id}/{channel} pointer bytes differ'

    post_out = build_and_verify_catalog(catalog_module, snapshot, scratch, 'post', post_tags)
    for profile in PROFILES.values():
        stable_expected = snapshot.targets['v' + NEXT_STABLE, profile.id].manifest
        test_expected = snapshot.targets['v' + NEXT_NIGHTLY, profile.id].manifest
        assert (post_out / catalog.POINTERS / profile.id / 'stable.manifest').read_bytes() == stable_expected
        assert (post_out / catalog.POINTERS / profile.id / 'test.manifest').read_bytes() == test_expected
    return pre_out, post_out, pre_tags, post_tags


def check_target_update_and_install(binary, profile, post_out, snapshot, post_tags, *, running_image=None):
    """0.15.0 -> 0.16.0 via catalog.py stable pointer: Ready, atomic card staging, and slot install."""
    with tempfile.TemporaryDirectory(prefix=f'ota-update-{profile.id}-') as scratch:
        world = Path(scratch)
        init_device_world(world, binary, profile, CUTOVER_VERSION, running_image=running_image)
        seed_http_from_catalog(world, post_out, snapshot, post_tags)
        entry = update_fixtures.open_update(profile == A4)
        _, log = rust_preview.run(binary, world, [*entry, CONFIRM])
        got = online_result(log)
        assert got == READY, f'{profile.id}: expected OnlineCheck::Ready ({READY}), got {got}'
        target = snapshot.targets['v' + NEXT_STABLE, profile.id]
        card = world / 'card/Newt/Update'
        assert (card / 'newt.bin').read_bytes() == target.image, f'{profile.id}: staged newt.bin mismatch'
        assert (card / 'newt.manifest').read_bytes() == target.manifest, f'{profile.id}: staged manifest mismatch'
        _, install_log = rust_preview.run(binary, world, [*entry, CONFIRM])
        assert 'Newt restarting into the new Newt' in install_log, f'{profile.id}: staged 0.16.0 did not install'
        app1 = (world / 'partitions/app1.bin').read_bytes()
        assert app1[:len(target.image)] == target.image, f'{profile.id}: installed app1 differs from 0.16.0'
        assert boot_selection(world) == (1, 2, x3_slots.STATE_NEW), (
            f'{profile.id}: otadata did not arm app1 with STATE_NEW: {boot_selection(world)}')


def assert_refusal_keeps_staged_files(world, binary, expected_code, label, expected_files, *, profile=X3):
    """Run Check with staged files already on the card and prove refusal performs no mutations."""
    card = world / 'card/Newt/Update'
    preview_driver.write_conf(world, {'card.trace': 'Newt/Update', 'card.trace.calls': '1'})
    trace_path = world / 'card-trace.txt'
    trace_path.unlink(missing_ok=True)
    _, log = rust_preview.run(binary, world, [*update_fixtures.open_update(profile == A4), DOWN, CONFIRM])
    got = online_result(log)
    assert got == expected_code, f'{label}: expected OnlineCheck {expected_code}, got {got}'
    for name, expected_bytes in expected_files.items():
        assert (card / name).read_bytes() == expected_bytes, f'{label}: modified staged {name}'
    assert trace_path.is_file(), f'{label}: card trace was not written'
    lines = trace_path.read_text(encoding='utf-8').splitlines()
    assert any(line == 'open /newt-sd/Newt/Update/newt.manifest' for line in lines), (
        f'{label}: trace missing manifest read:\n' + '\n'.join(lines))
    assert not any(line == 'open /newt-sd/Newt/Update/newt.bin' for line in lines), (
        f'{label}: opened newt.bin despite refusal:\n' + '\n'.join(lines))
    mutating = [line for line in lines if line.split(' ', 1)[0] in MUTATING_CARD_CALLS]
    assert not mutating, f'{label}: performed mutating card calls in /Newt/Update:\n' + '\n'.join(mutating)


def check_x3_official_return(x3_binary, pre_out, post_out, snapshot, pre_tags, post_tags):
    """X3 running 0.16.1-dev.2612211500 with Test builds Off returns to 0.16.0 via stable.manifest,
    preserving its staged official.return sidecar across subsequent WrongDevice/NoRelease refusals."""
    with tempfile.TemporaryDirectory(prefix='ota-return-x3-') as scratch:
        world = Path(scratch)
        init_device_world(world, x3_binary, X3, NEXT_NIGHTLY)
        seed_http_from_catalog(world, post_out, snapshot, post_tags)
        _, log = rust_preview.run(x3_binary, world, CHECK_ONLINE)
        got = online_result(log)
        assert got == READY, f'official return: expected OnlineCheck::Ready ({READY}), got {got}'
        card = world / 'card/Newt/Update'
        receipt = card / 'official.return'
        receipt_bytes = receipt.read_bytes()
        assert receipt.is_file() and len(receipt_bytes) == 84, 'official return sidecar missing or wrong size'
        target = snapshot.targets['v' + NEXT_STABLE, X3.id]
        assert (card / 'newt.bin').read_bytes() == target.image
        assert (card / 'newt.manifest').read_bytes() == target.manifest
        staged = {'newt.bin': target.image, 'newt.manifest': target.manifest, 'official.return': receipt_bytes}
        # Subsequent refusals must preserve the already-staged return image, manifest, and sidecar.
        seed_http_from_catalog(world, post_out, snapshot, post_tags, swap_targets=True)
        assert_refusal_keeps_staged_files(world, x3_binary, WRONG_DEVICE, 'return+swapped (WrongDevice)', staged)
        seed_http_from_catalog(world, pre_out, snapshot, pre_tags)
        assert_refusal_keeps_staged_files(world, x3_binary, NO_RELEASE, 'return+pre-cutover (NoRelease)', staged)
        _, install_log = rust_preview.run(x3_binary, world, [*OPEN_UPDATE, CONFIRM, CONFIRM])
        assert 'Newt restarting into the new Newt' in install_log, 'confirmed official return did not install'
        assert not receipt.exists(), 'official return sidecar was not consumed after install'
        app1 = (world / 'partitions/app1.bin').read_bytes()
        assert app1[:len(target.image)] == target.image
        assert boot_selection(world) == (1, 2, x3_slots.STATE_NEW), (
            f'official return: otadata did not arm app1 with STATE_NEW: {boot_selection(world)}')


def check_corrupt_digest_refused(x3_binary, post_out, snapshot, post_tags, *, running_image=None):
    """A same-size image with a mismatching SHA-256 fails as WrongFile without staging a manifest."""
    with tempfile.TemporaryDirectory(prefix='ota-bad-digest-') as scratch:
        world = Path(scratch)
        init_device_world(world, x3_binary, X3, CUTOVER_VERSION, running_image=running_image)
        seed_http_from_catalog(world, post_out, snapshot, post_tags)
        url = update_fixtures.image_url(NEXT_STABLE, X3.id)
        asset_file = world / 'http' / update_fixtures.http_name(url)
        raw = bytearray(asset_file.read_bytes())
        raw[-1] ^= 0xff  # same size, corrupt digest
        asset_file.write_bytes(bytes(raw))
        _, log = rust_preview.run(x3_binary, world, CHECK_ONLINE)
        got = online_result(log)
        assert got == WRONG_FILE, f'corrupt digest: expected OnlineCheck::WrongFile ({WRONG_FILE}), got {got}'
        assert not (world / 'card/Newt/Update/newt.manifest').exists(), 'corrupt digest staged newt.manifest'


def check_swapped_pointer_refused(binary, profile, post_out, snapshot, post_tags):
    """Swapping X3 and A4 generated pointers fails closed with WrongDevice and zero card write."""
    with tempfile.TemporaryDirectory(prefix=f'ota-swap-{profile.id}-') as scratch:
        world = Path(scratch)
        init_device_world(world, binary, profile, CUTOVER_VERSION)
        seed_http_from_catalog(world, post_out, snapshot, post_tags, swap_targets=True)
        staged = snapshot.targets['v' + CUTOVER_VERSION, profile.id]
        card = world / 'card/Newt/Update'
        (card / 'newt.bin').write_bytes(staged.image)
        (card / 'newt.manifest').write_bytes(staged.manifest)
        assert_refusal_keeps_staged_files(
            world, binary, WRONG_DEVICE, f'{profile.id} swapped pointer (WrongDevice)',
            {'newt.bin': staged.image, 'newt.manifest': staged.manifest}, profile=profile)


def check_pre_cutover_404_fails_closed(binary, profile, pre_out, snapshot, pre_tags,
                                       running_version=CUTOVER_VERSION):
    """Pre-cutover catalog tree (no stable.manifest -> HTTP 404) fails closed cleanly with NoRelease."""
    with tempfile.TemporaryDirectory(prefix=f'ota-pre-{profile.id}-') as scratch:
        world = Path(scratch)
        init_device_world(world, binary, profile, running_version)
        seed_http_from_catalog(world, pre_out, snapshot, pre_tags)
        staged = snapshot.targets['v' + CUTOVER_VERSION, profile.id]
        card = world / 'card/Newt/Update'
        (card / 'newt.bin').write_bytes(staged.image)
        (card / 'newt.manifest').write_bytes(staged.manifest)
        assert_refusal_keeps_staged_files(
            world, binary, NO_RELEASE, f'{profile.id} pre-cutover (NoRelease)',
            {'newt.bin': staged.image, 'newt.manifest': staged.manifest}, profile=profile)


def load_mutated_catalog(scratch, name, replacements):
    source = (ROOT / 'tools/catalog.py').read_text(encoding='utf-8')
    for old, new in replacements:
        assert source.count(old) == 1, f'catalog.py control anchor drift: {old!r}'
        source = source.replace(old, new)
    path = scratch / f'{name}.py'
    path.write_text(source, encoding='utf-8')
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    try:
        spec.loader.exec_module(module)
    finally:
        sys.modules.pop(name, None)
    return module


def expect_failure(label, fn, expected_substring):
    try:
        fn()
    except AssertionError as error:
        assert expected_substring in str(error), (label, error)
    else:
        raise AssertionError(f'OTA rollout negative control {label} unexpectedly passed')


def run_negative_controls(snapshot, x3_binary, pre_out, post_out, pre_tags, post_tags):
    """Prove breaking each rollout invariant makes the journey qualification fail."""
    catalog_controls = (
        ('dangling-legacy-pointer', [
            ('    return Build(entry, None if legacy else data)', '    return Build(entry, data)'),
        ], (CUTOVER_VERSION,)),
        ('legacy-format2-pointer', [
            ('from dataclasses import dataclass', 'from dataclasses import dataclass, replace'),
            ('from update_manifest import parse_manifest', 'from update_manifest import parse_manifest, write_manifest'),
            ('    return Build(entry, None if legacy else data)',
             '    return Build(entry, write_manifest(replace(parsed, target=profile.id)) if legacy else data)'),
        ], (CUTOVER_VERSION, '0.14.0')),
    )
    for name, replacements, probe_versions in catalog_controls:
        with tempfile.TemporaryDirectory(prefix=f'ota-ctrl-{name}-') as tmp:
            scratch = Path(tmp)
            mutated = load_mutated_catalog(scratch, f'mutated_{name.replace("-", "_")}', replacements)
            expect_failure(
                f'{name} (Leg 2)',
                lambda: check_leg2_catalog_rollout_gate(snapshot, scratch / 'leg2', catalog_module=mutated),
                'unexpected pointer',
            )
            mutated_pre_out = build_and_verify_catalog(mutated, snapshot, scratch / 'leg3', 'pre', pre_tags)
            for running_version in probe_versions:
                expect_failure(
                    f'{name} (Leg 3 {running_version})',
                    lambda v=running_version: check_pre_cutover_404_fails_closed(
                        x3_binary, X3, mutated_pre_out, snapshot, pre_tags, running_version=v),
                    f'expected OnlineCheck {NO_RELEASE}, got',
                )
            print(f'PASS OTA rollout negative control: {name}', flush=True)

    fw_controls = (
        ('omit-target-check',
         [('core/src/update_online/check.rs',
           'if !manifest.target.matches_current() { return OnlineCheck::WrongDevice(target); }',
           'let _ = target;')],
         lambda mutated_x3: check_swapped_pointer_refused(mutated_x3, X3, post_out, snapshot, post_tags),
         f'expected OnlineCheck {WRONG_DEVICE}, got'),
        ('omit-no-release-404',
         [('core/src/update_online/check.rs',
           'return if head.status == 404 { OnlineCheck::NoRelease }',
           'return if false { OnlineCheck::NoRelease }')],
         lambda mutated_x3: check_pre_cutover_404_fails_closed(mutated_x3, X3, pre_out, snapshot, pre_tags),
         f'expected OnlineCheck {NO_RELEASE}, got'),
        ('omit-digest-check',
         [('core/src/update_online/check.rs',
           'else if digest != manifest.sha256 { OnlineCheck::WrongFile }',
           'else if false { OnlineCheck::WrongFile }')],
         lambda mutated_x3: check_corrupt_digest_refused(mutated_x3, post_out, snapshot, post_tags),
         f'expected OnlineCheck::WrongFile ({WRONG_FILE}), got'),
    )
    with rust_preview.dependency_control_batch() as build:
        for name, deps, probe, expected in fw_controls:
            mutated_x3 = build([], optimize=False, dependencies=deps)
            expect_failure(name, lambda: probe(mutated_x3), expected)
            print(f'PASS OTA rollout negative control: {name}', flush=True)


def build_snapshot():
    snapshot = ReleaseSnapshot()
    snapshot.add_legacy_x3(PRE_VERSION, day=10)
    snapshot.add_dual_asset(X3_ONLY_CUTOVER, (X3,), day=11)
    snapshot.add_dual_asset(CUTOVER_VERSION, (X3, A4), day=12)
    snapshot.add_dual_asset(NEXT_STABLE, (X3, A4), day=18)
    snapshot.add_dual_asset(NEXT_NIGHTLY, (X3, A4), day=21)
    return snapshot


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument('preview', nargs='?', help='optional compiled X3 newt-preview wrapper from the gate')
    parser.add_argument('--negative-controls', action='store_true')
    args = parser.parse_args()

    snapshot = build_snapshot()
    check_legacy_tag_ref_guards()
    x3_binary = rust_preview.FIRMWARE if args.preview else rust_preview.build()
    a4_binary = rust_preview.build(a4=True)

    with tempfile.TemporaryDirectory(prefix='ota-rollout-journey-') as tmp:
        scratch = Path(tmp)
        pre_out, post_out, pre_tags, post_tags = check_leg2_catalog_rollout_gate(snapshot, scratch)
        x3_cutover_installed = check_leg1_and_x3_continuous_journey(snapshot, x3_binary, post_out, post_tags)
        check_target_update_and_install(a4_binary, A4, post_out, snapshot, post_tags)
        check_x3_official_return(x3_binary, pre_out, post_out, snapshot, pre_tags, post_tags)
        check_corrupt_digest_refused(x3_binary, post_out, snapshot, post_tags, running_image=x3_cutover_installed)
        check_swapped_pointer_refused(x3_binary, X3, post_out, snapshot, post_tags)
        check_swapped_pointer_refused(a4_binary, A4, post_out, snapshot, post_tags)
        check_pre_cutover_404_fails_closed(x3_binary, X3, pre_out, snapshot, pre_tags)
        check_pre_cutover_404_fails_closed(a4_binary, A4, pre_out, snapshot, pre_tags)
        if args.negative_controls:
            run_negative_controls(snapshot, x3_binary, pre_out, post_out, pre_tags, post_tags)
            print('PASS OTA rollout journey (Leg 1 legacy parsers+install, Leg 2 catalog gate, Leg 3 X3/A4 firmware + 5 controls)')
            return
    print('PASS OTA rollout journey (Leg 1 legacy parsers+install, Leg 2 catalog gate, Leg 3 X3/A4 firmware)')


if __name__ == '__main__':
    main()
