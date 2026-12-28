"""Offline checks for a manifest-pinned bench app; no device access.

ESP image fields follow the pinned official esptool ESP32C3FirmwareImage format.
"""
import hashlib
import json
from pathlib import Path
import re
import struct

import x3_slots
from code_health_flash_policy import HUB_FOUNDER_VARIANT, HUB_VARIANT
from daily_firmware import A4_WIFI_UPDATE, FIRMWARE_BUILD, HUB_FEATURES, HUB_FOUNDER_FEATURES
from device_profiles import A4, X3
from x3_slots import HEAD, SECTOR

FLASH, CAPACITY, SLOTS, USABLE = X3.flash_bytes, X3.slot_bytes, X3.slots, X3.usable_bytes
VARIANT = FIRMWARE_BUILD
# Each private Hub build with the one feature set its receipts may name.
PRIVATE_FEATURES = {HUB_VARIANT: HUB_FEATURES, HUB_FOUNDER_VARIANT: HUB_FOUNDER_FEATURES}


def require(condition, message):
    if not condition:
        raise ValueError(message)


def sha(data):
    return hashlib.sha256(data).hexdigest()


def json_bytes(data):
    def unique(pairs):
        require(len(dict(pairs)) == len(pairs), 'Duplicate JSON key')
        return dict(pairs)
    return json.loads(data, object_pairs_hook=unique)


def write_span(offset, length, profile=X3):
    require(type(offset) is int and offset in profile.slots, 'Writes must start at an app slot')
    require(type(length) is int and 0 < length <= profile.usable_bytes, 'App exceeds usable slot')
    end = offset + (length + SECTOR - 1) // SECTOR * SECTOR
    require(end <= offset + profile.usable_bytes, 'Erase sectors exceed the usable app slot')
    return end - offset


def validate_image(image, build, profile=X3):
    write_span(profile.slots[0], len(image), profile)
    require(len(image) >= 24 and image[0] == 0xe9 and 0 < image[1] <= 16,
            'Invalid ESP app header')
    if profile.legacy_release_alias:
        require(image[2:4] == b'\x02\x4f' and struct.unpack_from('<H', image, 12)[0] == profile.chip_id,
                'Expected ESP32-C3 DIO/80MHz/16MB image')
    else:
        x3_slots.require_flash_header(image, profile)
    require(image[23] == 1, 'App must include its SHA-256 digest')
    at, checksum = 24, 0xef
    for _ in range(image[1]):
        require(at + 8 <= len(image), 'Truncated app segment header')
        length = struct.unpack_from('<I', image, at + 4)[0]
        at += 8
        require(length <= profile.flash_bytes and at + length <= len(image), 'Truncated app segment')
        for byte in image[at:at + length]:
            checksum ^= byte
        at += length
    checksum_at = (at // 16 + 1) * 16 - 1
    require(len(image) == checksum_at + 1 + 32, 'Unexpected app length or trailing bytes')
    require(image[checksum_at] == checksum, 'App checksum mismatch')
    require(hashlib.sha256(image[:-32]).digest() == image[-32:], 'App digest mismatch')
    require(build.encode() + b'\0' in image and (build + '-dirty').encode() not in image,
            'App build identity differs or is dirty')


def other_image(path, image_sha256):
    """install-other's pinned image of another firmware: one whole ESP32-C3
    app (header, 1 to 16 placed segments, checksum and appended SHA-256, as
    the bootloader and Newt's own switch check it), DIO/80MHz/16MB as the X3's
    own, inside the usable slot and without Newt's mark."""
    require(re.fullmatch('[0-9a-f]{64}', image_sha256) is not None, 'Invalid image SHA-256')
    image = Path(path).read_bytes()
    require(sha(image) == image_sha256, 'Image SHA-256 differs from its pin')
    write_span(SLOTS[0], len(image))
    require(image[2:4] == b'\x02\x4f' and image[23] == 1,
            'Expected a DIO/80MHz/16MB image with its SHA-256 digest')
    # Exact, unlike a chosen file (x3_slots.extra_data): install-other writes, and
    # restore-other later compares, the pinned file's own bytes.
    require(x3_slots.image_length(image) == len(image) and x3_slots.image_intact(image, CAPACITY),
            'Not one whole ESP32-C3 app image')
    require(x3_slots.classify(image[:HEAD]).kind == 'other',
            'A Newt image installs with install and its reviewed manifest')
    return image


def partition_layout(table, profile=X3):
    require(len(table) in (0xc00, SECTOR), 'Expected a generated partition table')
    if profile == A4:
        require(table == profile.partition_table.ljust(len(table), b'\xff'),
                'Partition table differs from the A4 factory layout')
    entries = []
    for at in range(0, len(table), 32):
        magic, kind, subtype, offset, size, label, flags = struct.unpack_from('<HBBII16sI', table, at)
        if magic == 0xebeb:
            require(table[at + 16:at + 32] == hashlib.md5(table[:at]).digest(),
                    'Partition table checksum differs')
            require(table[at + 32:] == b'\xff' * (len(table) - at - 32), 'Partition table trailing data')
            break
        require(magic == 0x50aa and size > 0 and offset + size <= profile.flash_bytes and flags == 0,
                'Invalid/unsupported partition table')
        entries.append((kind, subtype, offset, size, label.rstrip(b'\0')))
    else:
        raise ValueError('Missing partition table MD5')
    require(all(sum(e[:4] == (0, 0x10 + i, at, profile.slot_bytes) and e[4] == b'app%d' % i for e in entries) == 1
                for i, at in enumerate(profile.slots)), 'Candidate must use the reviewed app slots')
    ota = [e for e in entries if e[:2] == (1, 0)]
    apps = sorted(e for e in entries if e[0] == 0)
    require(len(ota) == 1 and ota[0][2:4] == (profile.otadata, 2 * SECTOR) and
            [e[1] for e in apps] == [0x10, 0x11], 'Unsupported OTA layout')
    spans = sorted((e[2], e[2] + e[3]) for e in entries)
    require(all(a[1] <= b[0] for a, b in zip(spans, spans[1:])), 'Overlapping partitions')


class Candidate:
    def __init__(self, directory, manifest_sha256, profile=X3, *, private_hub=False):
        require(not private_hub or profile == X3, 'Private Hub bench validation requires X3')
        variants = (VARIANT if profile.legacy_release_alias else A4_WIFI_UPDATE.variant,)
        if private_hub:
            variants = tuple(PRIVATE_FEATURES)
        directory = Path(directory)
        require(re.fullmatch('[0-9a-f]{64}', manifest_sha256) is not None, 'Invalid manifest SHA-256')
        raw = (directory / 'manifest.json').read_bytes()
        require(sha(raw) == manifest_sha256, 'Reviewed manifest identity differs')
        manifest = json_bytes(raw)
        files = manifest['files']
        require(isinstance(files, dict), 'Invalid candidate file list')
        contents = {}
        for name, digest in files.items():
            require(Path(name).name == name and name not in ('.', '..'), 'Unsafe candidate file name')
            contents[name] = (directory / name).read_bytes()
            require(sha(contents[name]) == digest, 'Candidate file hash differs: ' + name)
        revision = manifest['revision']
        require(re.fullmatch('[0-9a-f]{40}', revision) is not None, 'Invalid candidate revision')
        identities = [n for n in contents if n.startswith('firmware-identity-') and n.endswith('.json')]
        require(len(identities) == 1, 'Expected exactly one firmware identity receipt')
        identity = json_bytes(contents[identities[0]])
        variant = identity['variant']
        require(variant in variants and identities[0] == f'firmware-identity-{variant}.json' and
                identity['git_revision'] == revision and identity['dirty'] is False,
                'Candidate lacks a clean matching identity receipt')
        self.image, self.table = contents['firmware.bin'], contents['partitions.bin']
        require(identity['binary_sha256'] == sha(self.image), 'App differs from identity receipt')
        gate = json_bytes(contents['gate-receipt.json'])
        require(gate['revision'] == revision and type(gate['exit']) is int and gate['exit'] == 0 and
                gate['log_sha256'] == sha(contents['gate.log']), 'Missing/failing candidate gate receipt')
        # The A4 builder records measured flash use in the image identity itself.
        report = identity if profile == A4 else json_bytes(contents[f'code-health-{variant}.json'])
        if profile == A4:
            require(report['flash_bytes'] == len(self.image), 'A4 flash measurement differs from the image')
        require(report['flash_bytes'] == manifest['flash'][variant], 'Resource report differs: ' + variant)
        self.build = identity.get('build_id', revision[:12] + '-regional-experiment')
        if private_hub:
            self.verify_private(identity, gate, report, revision)
        else:
            require(self.build in (revision[:12], revision[:12] + '-regional-experiment'),
                    'Candidate build identity differs from its revision')
        self.manifest_sha256 = manifest_sha256
        self.identity = identity
        # The shipping A4 and the Founder build have no DEV USB bridge to answer HELLO.
        self.bridge = profile != A4 and variant != HUB_FOUNDER_VARIANT
        validate_image(self.image, self.build, profile)
        partition_layout(self.table, profile)
        self.table = self.table.ljust(SECTOR, b'\xff')

    def verify_private(self, identity, gate, report, revision):
        from code_health import ROOT, read_baseline, validate_limits
        from hub_inputs import with_private_limits

        variant = identity['variant']
        features = list(PRIVATE_FEATURES[variant])
        if variant == HUB_VARIANT and self.build == revision[:12] + '-adoption-cut':
            features.append('hub-adoption-bench')
        else:
            require(self.build == revision[:12], 'Unexpected private Hub build ID')
        require(identity['features'] == features and gate.get('features') == features,
                'Private gate and image must identify the same feature set')
        require(gate.get('binary_sha256') == identity['binary_sha256'] and
                report['identity'] == identity['resource_identity'] and
                report['identity']['variant'] == variant,
                'Private gate and resource receipts must bind this image')
        public = read_baseline(ROOT)
        baseline = with_private_limits(ROOT, public)
        require(baseline is not public, 'Missing private Hub resource limits')
        validate_limits(baseline)
        limit = baseline['resources'][variant]['flash_bytes']
        require(report['flash_bytes'] == len(self.image) <= limit,
                'Private Hub app exceeds the ceiling or differs from its receipt')
        for name, data in (('firmware.bin', self.image), ('partitions.bin', self.table)):
            digests = [digest for path, digest in report['artifacts'].items() if Path(path).name == name]
            require(digests == [sha(data)], 'Resource receipt does not bind ' + name)
