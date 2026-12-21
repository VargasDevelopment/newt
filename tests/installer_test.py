#!/usr/bin/env python3
"""The install page's checks (installer/): its slot rule against the Python
rule, its wordmark against the approved brand source, its type check and its
vitest suite.

installer/src/slots.ts copies the X3 slot rule. This exports
tests/x3_slots_test.py's byte vectors, with tools/x3_slots.py's answers, to
installer/test/x3-slot-vectors.json and checks that file is current, so the
Python rule and its vectors cannot change without the TypeScript copy seeing
it. The negative controls break one safety rule each in a scratch copy and
expect vitest to fail.

  installer_test.py                       positive checks
  installer_test.py --negative-controls   positive checks and all controls
  installer_test.py --write               regenerate the vectors after a reviewed rule change

The gate runs --cases-only and two --controls-only --part=K/2 phases.

Public CI installs the Node packages first. The self-hosted CI runner has
none (installer/README.md, "CI"), so there, and only there, the vector and
wordmark checks run alone and the rest is skipped loudly.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'tools'))
sys.path.insert(0, str(ROOT / 'tests'))
from device_profiles import A4, PROFILES, REGISTRY as DEVICE_REGISTRY, X3
from gate_tier import negative_controls
import x3_slots
from x3_slots import SECTOR, Refused
from x3_slots_test import KINDS, SELECTIONS, VECTORS, images

INSTALLER = ROOT / 'installer'
OUTPUT = INSTALLER / 'test/x3-slot-vectors.json'
BIN = INSTALLER / 'node_modules/.bin'
# What the page's typed sources, build files and tests are, for a scratch copy.
SOURCES = ('src', 'test', 'package.json', 'tsconfig.json', 'vite.config.ts', 'index.html', 'gallery.html', 'NOTICES.txt')
# Each control breaks one safety rule in the page's source; vitest must then fail.
CONTROLS = {
    'incoming serial bytes do not wake a waiting read':
        ('src/esp.ts', 'this.#queued += chunk.length;\n      this.#wakeInput();',
         'this.#queued += chunk.length;'),
    'blank otadata selects app1 with sequence 1':
        ('src/slots.ts', 'selection = { offset: layout.otadata, sector: recordSector(2) };',
         'selection = { offset: layout.otadata, sector: recordSector(1) };'),
    'the write guard allows any write':
        ('src/slots.ts', 'if (!app && !selection) throw', 'if (false && !app && !selection) throw'),
    'a device with unverified flash size can reach the install survey':
        ('src/session.ts', 'if (device.flashBytes !== profile.flashBytes) return', 'if (false && device.flashBytes !== profile.flashBytes) return'),
    'the survey ignores a firmware target mismatch':
        ('src/session.ts', 'if (firmware.target !== profile.id) return', 'if (false && firmware.target !== profile.id) return'),
    "another device's chip reaches the install survey":
        ('src/session.ts', 'if (device.chip !== romChip(profile)) return', 'if (false && device.chip !== romChip(profile)) return'),
    'the survey ignores the identified device':
        ('src/session.ts', 'if (matched?.id !== profile.id)', 'if (false)'),
    "the install writes at the X3's addresses whatever its device":
        ('src/partitions.ts', 'const { otadata, bytes: size, offsets: [app0, app1] } = layout.slots;',
         'const [otadata, size, app0, app1] = [0xe000, 0x770000, 0x10000, 0x780000];'),
    'the survey installs on an unidentified table':
        ('src/partitions.ts', '  return null;\n}\n\nexport function slotLayout', '  return slotLayout(profile);\n}\n\nexport function slotLayout'),
    "the install uses the factory slots for every table":
        ('src/partitions.ts', 'return slotLayout(layout);', 'return slotLayout(profile);'),
    'identification picks one of two matching devices':
        ('src/identify.ts', 'return only && others.length === 0 ? only', 'return only ? only'),
    "identification accepts another device's partition table":
        ('src/partitions.ts', 'if (tableBytes(layout.partitions).every((byte, i) => byte === bytes[i]))', 'if (true)'),
    'the running image check uses the factory slot size':
        ('src/image.ts', 'walk(data, slot.size, profile)', 'walk(data, profile.slots.bytes, profile)'),
    "the plan installs beside another device's Newt in the boot slot":
        ('src/slots.ts', "kind === 'invalid' || kind === 'wrong-device')", "kind === 'invalid')"),
    "the page starts the flasher stub on another device's chip":
        ('src/esp.ts', 'if (chip === romChip(profile) && !loader.secureDownloadMode)', 'if (!loader.secureDownloadMode)'),
    'a setting is offered on a device without what it requires':
        ('src/devices.ts', 'return setting.requires === null || profile.capabilities[setting.requires];', 'return true;'),
    'a setup link carries a setting the device cannot take':
        ('src/setup.ts', 'setupSettings.filter((each) => supported(each, device))', 'setupSettings'),
    'the public page offers an unreleased device':
        ('src/device-presentation.ts', 'const offered = registry.filter((profile) => shown[profile.id].released);',
         'const offered = registry;'),
    "the build bundles a release made for another device":
        ('src/bundle.ts', 'if (!firmware) throw', 'if (false && !firmware) throw'),
    'the page names the X3 whatever its device':
        ('src/view.ts', "h('span', { class: 'for' }, `for ${device.name}`)", "h('span', { class: 'for' }, 'for Xteink X3')"),
    'a Newt release consumes the reserved sectors':
        ('src/image.ts', 'data.length > profile.slots.usableBytes', 'data.length > profile.slots.bytes'),
    'a Newt file chosen as another firmware fills the reserve':
        ('src/image.ts', 'if (length > imageCeiling(identity, profile, largest))', 'if (length > profile.slots.bytes)'),
    'the survey lets a Newt image fill the reserve':
        ('src/session.ts', 'if (firmware.image.length > imageCeiling(firmware.identity, profile, layout.slots[found.target].size))',
         'if (firmware.image.length > profile.slots.bytes)'),
    'foreign Newt files can be chosen as another firmware':
        ('src/image.ts', "if (identity.kind === 'wrong-device') return { ok: false, problem: 'other-device-newt' };", ''),
    'a selection may take the reserved sequence 0xffffffff':
        ('src/slots.ts', 'if (seq >= 0xffffffff) throw', 'if (false && seq >= 0xffffffff) throw'),
    'the firmware that stays is not checked whole':
        ('src/session.ts', 'if (!(await slotImageIntact(', 'if (false && !(await slotImageIntact('),
    'an image the bootloader refuses for segment placement passes':
        ('src/image.ts', 'if (!segmentPlaced(', 'if (false && !segmentPlaced('),
    'erased padding after an image is refused':
        ('src/image.ts', '.every((byte) => byte === 0xff)', '.every((byte) => byte === 0xff && false)'),
    'bytes after an image are accepted':
        ('src/image.ts', '.every((byte) => byte === 0xff)', '.every((byte) => byte === 0xff || true)'),
    'carry-on treats a programmed spare as erased':
        ('src/session.ts', '=== md5Hex(new Uint8Array(length).fill(0xff));',
         '=== md5Hex(new Uint8Array(length).fill(0xff)) || true;'),
    'a late spare check carries on after its summary was replaced':
        ('src/session.ts', 'if (this.#screen !== screen) return;', 'if (false && this.#screen !== screen) return;'),
    'the setup link keeps fields that were never checked':
        ('src/setup.ts', 'return found as Choices;', 'return { ...Object.fromEntries(params), ...found } as Choices;'),
    'the count opt-out link keeps the incoming link unchecked':
        ('src/setup.ts', 'return pageHash(choices, undefined, hasChoices(choices) && wantsSend(hash));', 'return hash;'),
    'leaving during install or setup is allowed without confirmation':
        ('src/main.ts', 'event.preventDefault();', 'void event;'),
    'counts name the X3 whatever the device':
        ('src/counts.ts', 'device: presentations[firmware.target].counted,', "device: 'x3',"),
}
# Each bundle control disables part of the public build's unreleased-device
# exclusion in a scratch copy; the production Vite build still succeeds, and
# the public-bundle leak check must fail.
BUNDLE_CONTROLS = {
    'the public build does not run the unreleased-device exclusion plugin':
        ('vite.config.ts', '...(includeUnreleased ? [] : [publicDevices()]),', '...[],'),
    'the public build leaves unreleased device profiles in device-registry.ts':
        ('vite.config.ts', 'if (modulePath === REGISTRY_FILE)', 'if (false && modulePath === REGISTRY_FILE)'),
    'the public build leaves unreleased metadata in device-presentation.ts':
        ('vite.config.ts', 'if (modulePath !== PRESENTATION_FILE) return null;', 'return null;'),
    'NEWT_RELEASES bundles every registered device, not only the offered ones':
        ('vite.config.ts', 'if (releases) return offered.map(', 'if (releases) return deviceRegistry.devices.map('),
}
BUNDLE_BINARY_SUFFIXES = {'.bin', '.png', '.woff2', '.woff', '.ico'}
# Alternate within each family so new controls join a part automatically.
CONTROL_PARTS = {'1/2': slice(0, None, 2), '2/2': slice(1, None, 2)}
RECORD = 32


def record_hex(selection, index):
    """One record's 32 bytes; the rest of its sector must read erased."""
    sector = selection[index * SECTOR:(index + 1) * SECTOR]
    assert sector[RECORD:] == b'\xff' * (SECTOR - RECORD), 'a selection vector holds bytes past its record'
    return sector[:RECORD].hex()


def selection_answer(selection, slot):
    try:
        layout = x3_slots.Layout(0, 1, x3_slots.boot_slot(selection), ())
        write = x3_slots.selection_write(layout, selection, slot)
    except x3_slots.SequenceExhausted:
        return 'exhausted'
    except Refused:
        return 'unknown'
    if write is None:
        return 'selected'
    return {'into': (write[0] - x3_slots.OTADATA) // SECTOR, 'record': write[1][:RECORD].hex()}


def boot(selection):
    try:
        return {'record': x3_slots.boot_record(selection), 'slot': x3_slots.boot_slot(selection)}
    except Refused:
        return None


def vectors():
    heads = [{'name': name, 'hex': data.hex(), 'kind': KINDS[name], 'project': x3_slots.classify(data).project,
              'shown': x3_slots.classify(data).name}
             for name, data in VECTORS.items()]
    selections = [{'name': name, 'records': [record_hex(data, 0), record_hex(data, 1)], 'boot': boot(data),
                   'select': [selection_answer(data, 0), selection_answer(data, 1)]}
                  for name, data in SELECTIONS.items()]
    image_vectors = [{'name': name, 'hex': data.hex(), 'slotBytes': slot, 'intact': intact,
                      'length': x3_slots.image_length(data), 'extraData': x3_slots.extra_data(data)}
                     for name, data, slot, intact in images()]
    return {'source': 'tests/installer_vectors.py from tools/x3_slots.py and tests/x3_slots_test.py',
            'heads': heads, 'selections': selections, 'images': image_vectors}


def check_vectors():
    text = json.dumps(vectors(), indent=1) + '\n'
    if not OUTPUT.exists() or OUTPUT.read_text() != text:
        sys.exit(f'{OUTPUT.relative_to(ROOT)} differs from tools/x3_slots.py: run tests/installer_test.py --write '
                 'and update installer/src/slots.ts to match')
    print(f'PASS {OUTPUT.relative_to(ROOT)} matches tools/x3_slots.py', flush=True)


def node(tool, *arguments, cwd=INSTALLER, quiet=False, env=None):
    output = subprocess.DEVNULL if quiet else None
    return subprocess.run([str(BIN / tool), *arguments], cwd=cwd, stdout=output, stderr=output, env=env).returncode


RELEASED_IDS = frozenset((X3.id, A4.id))


def _unreleased_ids(released_ids=RELEASED_IDS):
    return tuple(profile['id'] for profile in DEVICE_REGISTRY['devices'] if profile['id'] not in released_ids)


def _unreleased_markers(unreleased_ids=None):
    if unreleased_ids is None:
        unreleased_ids = _unreleased_ids(frozenset((X3.id,)))
    markers = []
    for profile in DEVICE_REGISTRY['devices']:
        if profile['id'] not in unreleased_ids:
            continue
        mark_ascii = bytes(profile['mark']).rstrip(b'\0').decode('ascii')
        mark_bytes = ','.join(str(byte) for byte in profile['mark'])
        # The id's vendor prefix ('eego') also catches the maker's name in copy and
        # its firmware's project, wherever a module outside the stripped files holds them.
        vendor = profile['id'].split('-')[0]
        markers.extend((profile['id'], needle) for needle in (profile['id'], profile['name'], vendor, mark_ascii, mark_bytes))
    if unreleased_ids and not markers:
        raise ValueError(f'Expected unreleased devices {unreleased_ids!r} in tools/devices.json')
    return markers


def _mark_a4_unreleased(installer_dir):
    presentation = installer_dir / 'src/device-presentation.ts'
    text = presentation.read_text()
    anchor = "'eego-a4': {\n    released: true,"
    if text.count(anchor) != 1:
        raise RuntimeError('Expected one released eego-a4 entry in installer/src/device-presentation.ts')
    presentation.write_text(text.replace(anchor, "'eego-a4': {\n    released: false,"))


def _write_synthetic_release(folder, profile=X3, version='0.1.0-alpha.11', build='0ee595fb7ae0'):
    desc = bytearray(256)
    struct.pack_into('<I', desc, 0, x3_slots.DESC_MAGIC)
    desc[16:16 + len(build)] = build.encode('ascii')
    desc[48:52] = b'Newt'
    identity = profile.mark + version.encode('ascii').ljust(24, b'\0') + build.encode('ascii').ljust(16, b'\0')
    payload = bytes(desc) + identity + bytes(range(255))
    payload += b'\0' * (-len(payload) % 4)
    header = bytearray(24)
    header[:4] = b'\xe9\x01\x02\x4f'
    struct.pack_into('<H', header, 12, profile.chip_id)
    header[23] = 1
    data = bytes(header) + struct.pack('<II', 0x3c000020, len(payload)) + payload
    checksum = 0xef
    for byte in payload:
        checksum ^= byte
    data += b'\0' * (15 - len(data) % 16) + bytes([checksum])
    image = data + hashlib.sha256(data).digest()
    sha = hashlib.sha256(image).hexdigest()
    # The X3 keeps format 1, which names no target (manifest.ts manifestMatches).
    target = '' if profile is X3 else f'target={profile.id}\n'
    manifest = (f'format=newt-update-{1 if profile is X3 else 2}\nkind=newt\n{target}version={version}\n'
                f'build={build}\nsize={len(image)}\nsha256={sha}\n')
    (folder / 'newt.bin').write_bytes(image)
    (folder / 'newt.manifest').write_text(manifest, encoding='ascii')
    (folder / 'NOTICES.txt').write_text('notices\n', encoding='ascii')


def _build_and_scan_leaks(installer_dir, *, extra_env=None, mode=None, sourcemap=False, releases=False,
                          unreleased_ids=None, required_files=None):
    """Build the installer into a temp outDir and return (leaks, combined_js_text).

    `releases`: bundle through NEWT_RELEASES, a folder holding every registered
    device's release, so only the offered devices' choice keeps the others out."""
    markers = _unreleased_markers(unreleased_ids)
    with tempfile.TemporaryDirectory() as scratch:
        tmp = Path(scratch)
        out_dir = tmp / 'dist'
        env = {k: v for k, v in os.environ.items() if k not in ('NEWT_RELEASE', 'NEWT_RELEASES', 'NEWT_INCLUDE_UNRELEASED')}
        args = ['build', '--outDir', str(out_dir), '--logLevel', 'silent']
        if sourcemap:
            args.append('--sourcemap')
        if mode is not None:
            args.extend(['--mode', mode])
        elif releases:
            for profile in PROFILES.values():
                (tmp / 'releases' / profile.id).mkdir(parents=True)
                _write_synthetic_release(tmp / 'releases' / profile.id, profile)
            env['NEWT_RELEASES'] = str(tmp / 'releases')
        else:
            rel_dir = tmp / 'release'
            rel_dir.mkdir()
            _write_synthetic_release(rel_dir)
            env['NEWT_RELEASE'] = str(rel_dir)
        if extra_env:
            env.update(extra_env)
        if node('vite', *args, cwd=installer_dir, quiet=True, env=env) != 0:
            raise RuntimeError(f'vite {" ".join(args)} failed in {installer_dir}')
        entry_glob = 'gallery-*.js' if mode == 'gallery' else 'index-*.js'
        if not list((out_dir / 'assets').glob(entry_glob)):
            raise RuntimeError(f'vite build emitted no assets/{entry_glob}')
        if sourcemap and not list((out_dir / 'assets').glob('*.js.map')):
            raise RuntimeError('vite build --sourcemap emitted no assets/*.js.map')
        if mode is None:
            expected = required_files or ('index.html', f'firmware/{X3.id}/newt.bin', 'firmware/newt.bin')
            for required in expected:
                if not (out_dir / required).is_file():
                    raise RuntimeError(f'vite build omitted {required}')
        leaks = []
        for path in sorted(out_dir.rglob('*')):
            if not path.is_file():
                continue
            rel_path = path.relative_to(out_dir)
            # Paths too: an unreleased device's bundled firmware is a binary file.
            for dev_id, needle in markers:
                if needle.lower() in str(rel_path).lower():
                    leaks.append(f'{rel_path} names unreleased {dev_id} marker {needle!r}')
            if path.suffix.lower() in BUNDLE_BINARY_SUFFIXES:
                continue
            lower = path.read_text(encoding='utf-8', errors='replace').lower()
            for dev_id, needle in markers:
                if needle.lower() in lower:
                    leaks.append(f'{rel_path} contains unreleased {dev_id} marker {needle!r}')
        all_js = '\n'.join(p.read_text(encoding='utf-8') for p in sorted((out_dir / 'assets').glob('*.js')))
        return leaks, all_js


def _public_leaks(installer_dir):
    """Leaks in a public build through either release variable, and its JS."""
    leaks, public_js = _build_and_scan_leaks(installer_dir)
    multi_leaks, _ = _build_and_scan_leaks(installer_dir, releases=True)
    return leaks + [f'(NEWT_RELEASES) {leak}' for leak in multi_leaks], public_js


def _check_single_release_rejected(installer_dir):
    with tempfile.TemporaryDirectory() as scratch:
        tmp = Path(scratch)
        rel_dir = tmp / 'release'
        rel_dir.mkdir()
        _write_synthetic_release(rel_dir)
        env = {k: v for k, v in os.environ.items() if k not in ('NEWT_RELEASE', 'NEWT_RELEASES', 'NEWT_INCLUDE_UNRELEASED')}
        env['NEWT_RELEASE'] = str(rel_dir)
        result = subprocess.run(
            [str(BIN / 'vite'), 'build', '--outDir', str(tmp / 'dist'), '--logLevel', 'error'],
            cwd=installer_dir, capture_output=True, text=True, env=env,
        )
        combined = result.stdout + result.stderr
        if result.returncode == 0 or 'set NEWT_RELEASES to a folder of <device id>/ release folders' not in combined:
            sys.exit(f'FAIL expected NEWT_RELEASE rejection with multi-device diagnostic, got rc={result.returncode}: {combined}')


def check_public_bundle():
    unreleased = _unreleased_ids(RELEASED_IDS)
    required = ('index.html', f'firmware/{X3.id}/newt.bin', 'firmware/newt.bin', f'firmware/{A4.id}/newt.bin')
    leaks, public_js = _build_and_scan_leaks(INSTALLER, releases=True, unreleased_ids=unreleased, required_files=required)
    for profile in (X3, A4):
        if profile.id not in public_js or profile.name not in public_js:
            sys.exit(f'FAIL public installer bundle is missing the released {profile.id} profile')
    if leaks:
        sys.exit('FAIL public installer bundle leaked unreleased device metadata:\n  ' + '\n  '.join(leaks))
    _check_single_release_rejected(INSTALLER)
    gallery_leaks, gallery_js = _build_and_scan_leaks(INSTALLER, mode='gallery', sourcemap=True, unreleased_ids=unreleased)
    for profile in (X3, A4):
        if profile.id not in gallery_js or profile.name not in gallery_js:
            sys.exit(f'FAIL gallery installer bundle is missing the released {profile.id} profile')
    if gallery_leaks:
        sys.exit('FAIL gallery installer bundle leaked unreleased device metadata:\n  ' + '\n  '.join(gallery_leaks))
    with tempfile.TemporaryDirectory() as scratch:
        copy = _copy_installer(scratch)
        _mark_a4_unreleased(copy)
        leaks, copy_js = _public_leaks(copy)
        if X3.id not in copy_js or X3.name not in copy_js:
            sys.exit('FAIL single-device public bundle is missing the released X3 profile')
        if leaks:
            sys.exit('FAIL public installer bundle leaked unreleased device metadata:\n  ' + '\n  '.join(leaks))
        gallery_leaks, copy_gallery_js = _build_and_scan_leaks(copy, mode='gallery', sourcemap=True)
        if X3.id not in copy_gallery_js or X3.name not in copy_gallery_js:
            sys.exit('FAIL single-device gallery bundle is missing the released X3 profile')
        if gallery_leaks:
            sys.exit('FAIL gallery installer bundle leaked unreleased device metadata:\n  ' + '\n  '.join(gallery_leaks))
        optin_leaks, _ = _build_and_scan_leaks(copy, extra_env={'NEWT_INCLUDE_UNRELEASED': '1'})
        if not optin_leaks:
            sys.exit('FAIL NEWT_INCLUDE_UNRELEASED=1 opt-in build did not retain unreleased device profiles')
    print('PASS public installer bundle ships released devices and excludes unreleased profiles', flush=True)


def _copy_installer(scratch):
    copy = Path(scratch)
    for part in SOURCES:
        (shutil.copytree if (INSTALLER / part).is_dir() else shutil.copy)(INSTALLER / part, copy / part)
    (copy / 'node_modules').symlink_to(INSTALLER / 'node_modules')
    return copy


def run_controls(controls, bundle_controls):
    for name, (source, good, bad) in controls:
        with tempfile.TemporaryDirectory() as scratch:
            copy = _copy_installer(scratch)
            broken = copy / source
            text = broken.read_text()
            if text.count(good) != 1:
                sys.exit(f'FAIL control "{name}": its anchor is not in installer/{source} exactly once')
            broken.write_text(text.replace(good, bad))
            # Only the tests that import the broken file run, and at least one
            # of them must fail: finding no test is not a caught break.
            report = copy / 'report.json'
            node('vitest', 'related', '--run', source, '--reporter=json', f'--outputFile={report}', cwd=copy, quiet=True)
            if not report.exists() or json.loads(report.read_text())['numFailedTests'] == 0:
                sys.exit(f'FAIL control "{name}": vitest passed with the rule broken')
        print(f'PASS control: vitest fails when {name}', flush=True)
    for name, (source, good, bad) in bundle_controls:
        with tempfile.TemporaryDirectory() as scratch:
            copy = _copy_installer(scratch)
            _mark_a4_unreleased(copy)
            broken = copy / source
            text = broken.read_text()
            if text.count(good) != 1:
                sys.exit(f'FAIL control "{name}": its anchor is not in installer/{source} exactly once')
            broken.write_text(text.replace(good, bad))
            leaks, _ = _public_leaks(copy)
            if not leaks:
                sys.exit(f'FAIL control "{name}": public bundle check passed with the exclusion broken')
        print(f'PASS control: public bundle check fails when {name}', flush=True)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.split('\n\n')[0], allow_abbrev=False)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument('--write', action='store_true', help='regenerate the vectors file')
    mode.add_argument('--negative-controls', action='store_true', help='also run the negative controls')
    mode.add_argument('--cases-only', action='store_true', help='run the positive checks only')
    mode.add_argument('--controls-only', action='store_true', help='run the negative controls only')
    parser.add_argument('--part', choices=CONTROL_PARTS, action='append')
    args = parser.parse_args(argv)
    if args.part and (not args.controls_only or len(args.part) != 1):
        parser.error('--part requires --controls-only and may appear only once')
    if args.write:
        OUTPUT.write_text(json.dumps(vectors(), indent=1) + '\n')
        print(f'Wrote {OUTPUT.relative_to(ROOT)}')
        return
    if not args.controls_only:
        check_vectors()
        if subprocess.run([sys.executable, '-B', str(ROOT / 'tools/make-install-wordmark.py'), '--check']).returncode:
            sys.exit('FAIL installer wordmark')
    if not BIN.is_dir():
        if os.environ.get('GITHUB_ACTIONS') == 'true':
            print('SKIP installer type check, vitest and controls: this CI runner has no installer/node_modules '
                  '(installer/README.md, "CI")', flush=True)
            return
        sys.exit('FAIL installer/node_modules is missing: run pnpm install --frozen-lockfile in installer/')
    if not args.controls_only:
        if node('tsc', '--noEmit') != 0:
            sys.exit('FAIL installer type check')
        if node('vitest', 'run') != 0:
            sys.exit('FAIL installer vitest')
        check_public_bundle()
    if args.controls_only or (args.negative_controls and negative_controls(__file__)):
        part = CONTROL_PARTS[args.part[0]] if args.part else slice(None)
        run_controls(tuple(CONTROLS.items())[part], tuple(BUNDLE_CONTROLS.items())[part])


if __name__ == '__main__':
    main()
