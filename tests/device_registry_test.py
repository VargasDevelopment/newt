#!/usr/bin/env python3
"""Check the generated device contracts. Pass --write to regenerate them."""
import argparse
import csv
import hashlib
import json
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / 'tools'), str(ROOT / 'rust/tests/inflate')]
from code_health_flash_policy import usable_flash
from device_profiles import partition_table
from gate_tier import negative_controls
from run_support import Run, verify_tools

PARTITIONS = (
    ('x3_existing_partitions.csv', '334c9553e2799107ed33eb9057f8661c6dd757c662a661edac6c73bb99ae7d5e'),
    ('a4_partitions.csv', '71f9ca09809477ffaf57c3b51cc2ddce1f0c1e0091988832383da868a3bcf994'),
    ('a4_crosspoint_partitions.csv', 'bd0f7954aca2ef7d925ee21aaa1f3dc8822d1d6ce5cbbd26a135e5886bfff6ce'),
)
COPIES = (
    ('installer/src/device-registry.ts', b'Xteink X3', b'Xteink X4'),
    ('tools/devices.json', b'"chipId": 5', b'"chipId": 9'),
    ('tools/devices.json', b'bd0f7954', b'bd0f7955'),
    ('rust/salamander/device/native/device_mark.h', b'NEWT-X3-APP', b'NEWT-X4-APP'),
)


def check_profiles():
    registry = json.loads((ROOT / 'tools/devices.json').read_bytes())
    assert registry['markFormat'] == 1
    assert [(profile['id'], profile['chipId'], bytes(profile['mark']), profile['legacyReleaseAlias'])
            for profile in registry['devices']] == [
        ('xteink-x3', 5, b'NEWT-X3-APP\0', True),
        ('eego-a4', 9, b'NEWT-A4-APP\0', False),
    ]
    x3, a4 = registry['devices']
    assert x3['alternateLayouts'] == []
    crosspoint, = a4['alternateLayouts']
    for profile in (x3, a4):
        slots = profile['slots']
        assert slots['usableBytes'] == usable_flash(slots['bytes'])
    assert x3['slots']['usableBytes'] == 7_016_448
    assert a4['slots']['usableBytes'] == 4_718_592 <= crosspoint['slots']['bytes']
    for layout, (partitions, digest) in zip((x3, a4, crosspoint), PARTITIONS, strict=True):
        rows = (ROOT / 'rust/firmware' / partitions).read_text().splitlines()
        offsets = {name: (int(at, 0), int(size, 0))
                   for name, _, _, at, size, _ in csv.reader(row for row in rows if not row.startswith('#'))}
        slots = layout['slots']
        assert offsets['otadata'] == (slots['otadata'], 8192), partitions
        assert [(row['label'], row['offset'], row['size']) for row in layout['partitions']] == [
            (name, at, size) for name, (at, size) in offsets.items()], partitions
        assert [offsets[f'app{idx}'] for idx in range(2)] == [
            (at, slots['bytes']) for at in slots['offsets']], partitions
        assert layout['partitionTableSha256'] == hashlib.sha256(partition_table(layout['partitions'])).hexdigest() == digest, partitions


def check_drift(binary, scratch):
    for name, _ in PARTITIONS:
        directory = scratch / 'rust/firmware'
        directory.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(ROOT / 'rust/firmware' / name, directory / name)
    for name, _, _ in COPIES:
        path = scratch / name
        path.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(ROOT / name, path)
    for name, original, changed in COPIES:
        path = scratch / name
        expected = path.read_bytes()
        assert expected.count(original) == 1, name
        path.write_bytes(expected.replace(original, changed))
        result = subprocess.run([binary, '--check'], cwd=scratch, capture_output=True, timeout=10)
        assert result.returncode == 1 and result.stderr == (
            f'{name} differs from the Rust device registry. The file should read:\n'.encode()
            + expected + b'\n'
        ), result.stderr.decode()
        path.write_bytes(expected)
        print(f'PASS control: drift in {name} prints the exact expected copy')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--write', action='store_true')
    args = parser.parse_args()
    scratch = ROOT / '.build/device-registry'
    scratch.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='run-', dir=scratch) as directory:
        work = Path(directory)
        run = Run(work, verify_tools(), time.monotonic() + 90)
        run.cargo(ROOT / 'rust', work / 'target', 'build', '-p', 'salamander-device', '--example', 'device_registry')
        binary = work / 'target/debug/examples/device_registry'
        subprocess.run([binary, '--write' if args.write else '--check'], cwd=ROOT, check=True, timeout=10)
        check_profiles()
        print('PASS registry copies, permanent device identities and slot geometry')
        if not args.write and negative_controls(__file__):
            check_drift(binary, work / 'drift')


if __name__ == '__main__':
    main()
