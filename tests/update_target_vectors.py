"""Shared manifest and image vectors for the Rust, Python and TypeScript consumers."""
import hashlib
import json
from pathlib import Path

from device_profiles import A4, NEWT_MARK_AT, X3

FIXTURE = Path(__file__).resolve().parents[1] / 'installer/test/update-target-vectors.json'
VECTORS = json.loads(FIXTURE.read_text())


def image_for(case, profile):
    foreign = A4 if profile == X3 else X3
    chip = profile.chip_id if case['chip'] == 'own' else foreign.chip_id
    image = bytearray.fromhex(VECTORS['baseImage'])
    image[12:14] = chip.to_bytes(2, 'little')
    mark = case['mark']
    label = profile.mark if mark == 'own' else foreign.mark if mark == 'foreign' else (
        mark.encode() + b'\0' if mark else bytes(len(profile.mark)))
    image[NEWT_MARK_AT:NEWT_MARK_AT + len(label)] = label
    if 'markFormat' in case:
        image[NEWT_MARK_AT + len(label) - 4] = case['markFormat']
    image[-33] = 0xef
    for byte in image[32:-48]:
        image[-33] ^= byte
    image[-32:] = hashlib.sha256(image[:-32]).digest()
    return bytes(image)


def wire_for(target, image):
    fmt = '1' if target is None else '2'
    tag = '' if target is None else f'target={target}\n'
    return (f'format=newt-update-{fmt}\nkind=newt\n{tag}version={VECTORS["version"]}\n'
            f'build={VECTORS["build"]}\nsize={len(image)}\nsha256={hashlib.sha256(image).hexdigest()}\n').encode()


def invalid_wires():
    valid = wire_for(A4.id, bytes.fromhex(VECTORS['baseImage'])).decode()
    for row in VECTORS['invalidManifests']:
        bad = valid.replace(row['replace'], row['with'])
        assert bad != valid, row['name']
        yield row['name'], bad.encode()
    yield 'extra trailing LF', valid.encode() + b'\n'
    yield 'missing trailing LF', valid[:-1].encode()
