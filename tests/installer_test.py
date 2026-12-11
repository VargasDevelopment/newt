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

  installer_test.py           the gate
  installer_test.py --write   regenerate the vectors after a reviewed rule change

Public CI installs the Node packages first. The self-hosted CI runner has
none (installer/README.md, "CI"), so there, and only there, the vector and
wordmark checks run alone and the rest is skipped loudly.
"""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'tools'))
sys.path.insert(0, str(ROOT / 'tests'))
from gate_tier import negative_controls
import x3_slots
from x3_slots import SECTOR, Refused
from x3_slots_test import KINDS, SELECTIONS, VECTORS, images

INSTALLER = ROOT / 'installer'
OUTPUT = INSTALLER / 'test/x3-slot-vectors.json'
BIN = INSTALLER / 'node_modules/.bin'
# What the page's typed sources and tests are, for a scratch copy.
SOURCES = ('src', 'test', 'package.json', 'tsconfig.json', 'vite.config.ts')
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
    'the survey installs on a device it did not identify':
        ('src/session.ts', 'if (identifyTarget(device.chip, device.flashBytes, table) !== profile.id)',
         'if (false && identifyTarget(device.chip, device.flashBytes, table) !== profile.id)'),
    "the install writes at the X3's addresses whatever its device":
        ('src/session.ts', 'const layout = slotLayout(profile);',
         'const layout = slotLayout({ ...profile, slots: { ...profile.slots, otadata: 0xe000, offsets: [0x10000, 0x780000] } });'),
    'identification picks one of two matching devices':
        ('src/identify.ts', 'return only && others.length === 0 ? only.id', 'return only ? only.id'),
    "identification accepts another device's partition table":
        ('src/identify.ts', '&& isProfileTable(table, profile),', '),'),
    "the plan installs beside another device's Newt in the boot slot":
        ('src/slots.ts', "kind === 'invalid' || kind === 'wrong-device')", "kind === 'invalid')"),
    "the page starts the flasher stub on another device's chip":
        ('src/esp.ts', 'if (chip === romChip(profile) && !loader.secureDownloadMode)', 'if (!loader.secureDownloadMode)'),
    'a setting is offered on a device without what it requires':
        ('src/devices.ts', 'return setting.requires === null || profile.capabilities[setting.requires];', 'return true;'),
    'a setup link carries a setting the device cannot take':
        ('src/setup.ts', 'setupSettings.filter((each) => supported(each, device))', 'setupSettings'),
    'the public page offers an unreleased device':
        ('src/device-presentation.ts', 'released: false,', 'released: true,'),
    "the build bundles a release made for another device":
        ('src/bundle.ts', 'if (!firmware) throw', 'if (false && !firmware) throw'),
    'the page names the X3 whatever its device':
        ('src/view.ts', "h('span', { class: 'for' }, `for ${device.name}`)", "h('span', { class: 'for' }, 'for Xteink X3')"),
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
    'leaving during install or setup is allowed without confirmation':
        ('src/main.ts', 'event.preventDefault();', 'void event;'),
}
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


def node(tool, *arguments, cwd=INSTALLER, quiet=False):
    output = subprocess.DEVNULL if quiet else None
    return subprocess.run([str(BIN / tool), *arguments], cwd=cwd, stdout=output, stderr=output).returncode


def run_controls():
    for name, (source, good, bad) in CONTROLS.items():
        with tempfile.TemporaryDirectory() as scratch:
            copy = Path(scratch)
            for part in SOURCES:
                (shutil.copytree if (INSTALLER / part).is_dir() else shutil.copy)(INSTALLER / part, copy / part)
            (copy / 'node_modules').symlink_to(INSTALLER / 'node_modules')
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


def main():
    parser = argparse.ArgumentParser(description=__doc__.split('\n\n')[0])
    parser.add_argument('--write', action='store_true', help='regenerate the vectors file')
    parser.add_argument('--negative-controls', action='store_true', help='also run the negative controls')
    args = parser.parse_args()
    if args.write:
        OUTPUT.write_text(json.dumps(vectors(), indent=1) + '\n')
        print(f'Wrote {OUTPUT.relative_to(ROOT)}')
        return
    check_vectors()
    if subprocess.run([sys.executable, '-B', str(ROOT / 'tools/make-install-wordmark.py'), '--check']).returncode:
        sys.exit('FAIL installer wordmark')
    if not BIN.is_dir():
        if os.environ.get('GITHUB_ACTIONS') == 'true':
            print('SKIP installer type check, vitest and controls: this CI runner has no installer/node_modules '
                  '(installer/README.md, "CI")', flush=True)
            return
        sys.exit('FAIL installer/node_modules is missing: run pnpm install --frozen-lockfile in installer/')
    if node('tsc', '--noEmit') != 0:
        sys.exit('FAIL installer type check')
    if node('vitest', 'run') != 0:
        sys.exit('FAIL installer vitest')
    if args.negative_controls and negative_controls(__file__):
        run_controls()


if __name__ == '__main__':
    main()
