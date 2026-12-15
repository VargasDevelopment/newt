# SPDX-License-Identifier: MIT
"""The preview's update and firmware-switch worlds, as fixture files.

The preview runs the real firmware over C fakes (fakes/). This writes what
those fakes read, under one NEWT_PREVIEW_DIR: the card's update offers, the
two app slots and otadata, the GitHub responses, and fixture.conf. The
firmware's own policy decides every page from them; nothing here names a
page. Images are small, valid app images for the selected target's chip
(ESP32-C3 on the X3, ESP32-S3 on the A4), so the firmware's own
classification, digest and integrity checks pass or fail for real.

`write(directory, update=..., other_firmware=..., run=...)`: `run(keys)`
replays presses through the driver; fixtures that need a saved Wi-Fi network
use it so the firmware's own Save writes the card record and the NVS key.
"""
import hashlib
from pathlib import Path
import re
import struct
import zlib

ROOT = Path(__file__).resolve().parents[3]
RUNNING = re.search(r'#define NEWT_FIRMWARE_VERSION "([^"]+)"',
                    (ROOT / 'rust/firmware/native/firmware_version.h').read_text())[1]
NEWER, OLDER = '9.0.0', '0.0.9'
# A test build: a GitHub pre-release, offered only with Test builds On.
TEST_BUILD = f'{NEWER}-dev.20261123.1'
# The widest nightly that fits its own Updated to line: 23 characters, exactly
# the 428 px line (rust/tests/device_ui/version_label.rs).
LONGEST = '0.0.4-dev.20300404.4444'
BUILD = '0123456789ab'
SECTOR = 4096
STATE_VALID, STATE_ABORTED = 2, 4

# Scan order; the first scan hears the first seven, each rescan one more.
NETWORKS = [(-71, 0, 'Lighthouse Reading Room'), (-48, 0, ''), (-58, 0, 'Harbour Cafe Guest'),
            (-52, 0, 'Lighthouse Reading Room'), (-66, 0, 'Maple Street Loft 5G Extended Ne'),
            (-80, 0, 'Bibliothèque Été'), (-88, 1, 'Tower 7'), (-63, 0, 'Garden Studio'),
            (-75, 0, 'Riverside Commons'), (-84, 0, 'Orchard Lane 2.4')]
# Buttons: 0 Back, 1 Confirm, 5 Down. From Home on a card that ran Newt:
# A4 omits firmware switching, so Update and Wi-Fi are one row earlier.
def open_update(a4=False):
    return [5, 5, 1, *[5] * (5 if a4 else 6), 1]


def save_open_network(a4=False):
    # Settings, Wi-Fi, Tower 7 (fifth listed network), then Back.
    return [5, 5, 1, *[5] * (6 if a4 else 7), 1, *[5] * 5, 1, 0]


def image(project, version=None, newt=None, intact=True, a4=False):
    """One-segment ESP32 app image: its descriptor (version, project) sits
    at the segment start, a Newt identity (version, build) at 288, then the
    checksum byte and the appended SHA-256 that app_image_intact checks."""
    data = bytearray(512)
    data[0:4] = struct.pack('<I', 0xabcd5432)
    data[16:16 + len(version or '')] = (version or '').encode()
    data[48:48 + len(project)] = project.encode()
    if newt:
        data[256:272] = b'NEWT-A4-APP\0\x01\0\0\0' if a4 else b'NEWT-X3-APP\0\x01\0\0\0'
        data[272:272 + len(newt)] = newt.encode()
        data[296:308] = BUILD.encode()
    header = bytes([0xe9, 1, 2, 0x20]) + struct.pack('<I', 0x42000000) + bytes(4) + struct.pack('<H', 9 if a4 else 5) + bytes(9) + b'\1'
    body = header + struct.pack('<II', 0x3c000020, len(data)) + bytes(data)
    checksum = 0xef
    for byte in data:
        checksum ^= byte
    tail = bytearray((len(body) // 16 + 1) * 16 - len(body))
    tail[-1] = checksum
    body += bytes(tail)
    digest = hashlib.sha256(body).digest()
    return body + (digest if intact else bytes(32))


def newt_image(version, a4=False):
    return image('newt', version, newt=version, a4=a4)


def manifest(version, payload, a4=False, *, tagged=False):
    if a4:
        header = 'format=newt-update-2\nkind=newt\ntarget=eego-a4\n'
    elif tagged:
        header = 'format=newt-update-2\nkind=newt\ntarget=xteink-x3\n'
    else:
        header = 'format=newt-update-1\nkind=newt\n'
    return (f'{header}version={version}\nbuild={BUILD}\n'
            f'size={len(payload)}\nsha256={hashlib.sha256(payload).hexdigest()}\n').encode()


def otadata(*records):
    """Two otadata sectors; each record is (seq, state) or None (erased)."""
    data = bytearray(b'\xff' * 2 * SECTOR)
    for index, record in enumerate(records):
        if record:
            seq, state = record
            data[index * SECTOR:index * SECTOR + 32] = (struct.pack('<I', seq) + b'\xff' * 20
                + struct.pack('<II', state, zlib.crc32(struct.pack("<I", seq), 0xffffffff)))
    return bytes(data)


def others(a4=False):
    """The image each --other-firmware choice leaves in app1."""
    return {'crossink': image('CrossInk', '1.2.0', a4=a4), 'crosspoint': image('crosspoint-reader', '2.0.0', a4=a4),
            'stock': image('eegoread_firmware', 'V1.1.7', a4=True) if a4 else image('x3-reader', 'V6.5.5'), 'missing': None,
            'failing': image('CrossInk', '1.2.0', intact=False, a4=a4),
            'unsaved': image('CrossInk', '1.2.0', a4=a4), 'unconfirmed': image('CrossInk', '1.2.0', a4=a4)}


OTHERS = tuple(others())
# What else each other-firmware choice changes: a reader save that cannot be
# confirmed, or an otadata read that fails after the slot checks pass.
OTHER_CONF = {'unsaved': {'store.drop': 'card-sync:/newt-sd/Newt/State/nb'}, 'unconfirmed': {'slot.fail': 'otadata-read'}}


def card_files(a4=False):
    return {'crosspoint-2.0.0-x3.bin': image('crosspoint-reader', '2.0.0', a4=a4),
            'reader-6.5.bin': image('x3-reader', 'V6.5.5', a4=a4), 'notes.bin': b'not firmware\n' * 64}


CATALOG_ORIGIN = 'https://readnewt.com'
RELEASE_SOURCE = 'https://github.com/VargasDevelopment/newt/releases'


def pointer_url(target='xteink-x3', channel='stable'):
    return f'{CATALOG_ORIGIN}/updates/1/{target}/{channel}.manifest'


def image_url(version, target='xteink-x3'):
    return f'{RELEASE_SOURCE}/download/v{version}/newt-{target}.bin'


def release(version, channel='stable', target='xteink-x3'):
    """Target pointer manifest at readnewt.com and its GitHub Releases target image."""
    a4 = target == 'eego-a4'
    payload = newt_image(version, a4=a4)
    return {
        pointer_url(target, channel): manifest(version, payload, a4=a4, tagged=True),
        image_url(version, target): payload,
    }


def update_world(name, a4=False):
    """(card offer version | None, card firmware files, app1 image or 'other',
    conf, http responses, needs a saved network) for one --update name. Every
    image is built for the selected target's chip."""
    target = 'eego-a4' if a4 else 'xteink-x3'
    world = dict(offer=NEWER, files={}, app1='other', conf={}, http={}, saved=False, status={})
    offers = {'newer': NEWER, 'same': RUNNING, 'older': OLDER}
    if name in offers:
        world['offer'] = offers[name]
        # Replacing another firmware asks first, so a reinstall's own question
        # needs an empty other slot.
        if name == 'same':
            world['app1'] = None
    elif name in ('firmware-lower', 'firmware-higher'):
        version = '0.4.0' if name == 'firmware-lower' else '1.2.0'
        world.update(offer=None, files={'other.bin': image('CrossInk', version, a4=a4)})
    elif name in ('firmware', 'firmware-other-slot', 'firmware-empty-slot'):
        world['files'] = card_files(a4)
        world['app1'] = {'firmware': newt_image(RUNNING, a4=a4), 'firmware-other-slot': 'other',
                         'firmware-empty-slot': None}[name]
    elif name == 'firmware-more':
        files = card_files(a4)
        world['files'] = {'crosspoint-2.0.0-x3.bin': files['crosspoint-2.0.0-x3.bin'],
                          'newt-old.bin': newt_image(OLDER, a4=a4), 'reader-6.5.bin': files['reader-6.5.bin'],
                          'zz-extra.bin': image('x3-reader', 'V7.0.0', a4=a4)}
    elif name == 'firmware-unconfirmed':
        world.update(offer=None, files={'crosspoint-2.0.0-x3.bin': card_files(a4)['crosspoint-2.0.0-x3.bin']},
                     conf={'slot.fail': 'otadata-read'})
    elif name == 'other-slot':
        pass
    elif name == 'empty-slot':
        world['app1'] = None
    elif name == 'rolled-back':
        world['otadata'] = otadata((1, STATE_VALID), (2, STATE_ABORTED))
    elif name == 'unreadable':
        world['manifest'] = b'format=newt-update-1\nkind=newt\nversion=broken\n'
    elif name == 'unsaved':
        world['conf'] = {'store.drop': 'card-sync:/newt-sd/Newt/State/nb'}
    elif name in ('updated', 'updated-longest'):
        world.update(offer=None, conf={'image.state': '1'})
        if name == 'updated-longest':
            world['conf']['image.version'] = LONGEST
    elif name == 'none':
        world['offer'] = None
    elif name == 'no-card':
        world.update(offer=None, conf={'card.absent': '1'})
    elif name in ('fail-write', 'fail-unsettled', 'fail-unconfirmed'):
        world['conf'] = {'fail-write': {'slot.fail': 'app1-write'}, 'fail-unsettled': {'slot.lose': 'app1'},
                         'fail-unconfirmed': {'slot.fail': 'otadata-reread'}}[name]
    elif name in ('wifi-none', 'wifi-failed'):
        world['conf'] = {'wifi.scan': name[5:]}
    elif name == 'wifi-scanning':
        world['conf'] = {'freeze': 'wifi.scan'}
    elif name == 'wifi-not-saved':
        world['conf'] = {'store.refuse': 'nvs-set:newt_wifi'}
    elif name == 'wifi-unconfirmed':
        # A first save makes the record file; the next save rewrites it in
        # place and loses that sync, so the new bytes may or may not last.
        world.update(saved=True, conf={'store.drop': 'card-sync:/newt-sd/Newt/State/newt-net.nrs'})
    elif name == 'writing':
        world['conf'] = {'freeze': 'slot.write'}
    elif name in ('wifi-saved', 'wifi-joining', 'wifi-wrong-password', 'wifi-not-found'):
        world.update(saved=True, conf={'wifi-saved': {}, 'wifi-joining': {'freeze': 'wifi.join'},
                                       'wifi-wrong-password': {'wifi.join': 'wrong-password'},
                                       'wifi-not-found': {'wifi.join': 'not-found'}}[name])
    elif name == 'official-return':
        world.update(offer=None, saved=True, running='0.5.1-dev.20261125.1', http=release('0.5.0', target=target))
    elif name in ('check-latest', 'check-no-release', 'check-ready', 'check-downloading'):
        world.update(offer=None, saved=True, http=release(RUNNING if name == 'check-latest' else NEWER, target=target))
        if name == 'check-no-release':
            world.update(http={}, status={pointer_url(target): 404})
        if name == 'check-downloading':
            world['conf'] = {'freeze': 'http.read', 'http.freeze_bytes': '256'}
    elif name in ('test-builds', 'test-builds-unconfirmed'):
        # The latest stable release is the running one; the test pointer is a test build.
        world.update(offer=None, saved=True,
                     http={**release(RUNNING, 'stable', target), **release(TEST_BUILD, 'test', target)})
        if name == 'test-builds-unconfirmed':
            world['conf'] = {'store.drop': 'card-sync:/newt-sd/Newt/State/newt-builds.nrs'}
    else:
        raise ValueError(f'unknown update fixture: {name}')
    return world


def http_name(url):
    return re.sub(r'[^A-Za-z0-9.-]', '_', url)


def write(directory, update=None, other_firmware='crossink', run=None, a4=False):
    """Fill `directory` (NEWT_PREVIEW_DIR) for one preview world. Without an
    `update`, the card offers nothing and Wi-Fi hears the default networks."""
    directory = Path(directory)
    world = update_world(update, a4) if update else dict(offer=None, files={}, app1='other', conf={},
                                                     http={}, saved=False, status={})
    if other_firmware not in OTHERS:
        raise ValueError(f'unknown other firmware: {other_firmware}')
    conf = {'wifi.networks': ';'.join(f'{rssi},{open_},{name}' for rssi, open_, name in NETWORKS),
            'wifi.first': '7', **OTHER_CONF.get(other_firmware, {})}
    if 'running' in world:
        conf['image.version'] = world['running']
    partitions = directory / 'partitions'
    partitions.mkdir(parents=True, exist_ok=True)
    (partitions / 'app0.bin').write_bytes(newt_image(world.get('running', RUNNING), a4=a4))
    app1 = others(a4)[other_firmware] if world['app1'] == 'other' else world['app1']
    if app1:
        (partitions / 'app1.bin').write_bytes(app1)
    (partitions / 'otadata.bin').write_bytes(world.get('otadata') or otadata((1, STATE_VALID)))
    folder = directory / 'card/Newt/Update'
    folder.mkdir(parents=True, exist_ok=True)
    if world['offer']:
        payload = newt_image(world['offer'], a4=a4)
        (folder / 'newt.bin').write_bytes(payload)
        (folder / 'newt.manifest').write_bytes(world.get('manifest') or manifest(world['offer'], payload, a4=a4))
    for name, data in world['files'].items():
        (folder / name).write_bytes(data)
    (directory / 'card/Newt/State').mkdir(parents=True, exist_ok=True)
    if world['saved']:
        if run is None:
            raise ValueError(f'{update} needs a saved network: pass run')
        (directory / 'fixture.conf').write_text(''.join(f'{k}={v}\n' for k, v in conf.items()))
        run(save_open_network(a4))
    responses = directory / 'http'
    responses.mkdir(exist_ok=True)
    for url, body in world['http'].items():
        (responses / http_name(url)).write_bytes(b'200\nDate: Fri, 20 Nov 2026 12:00:00 GMT\n\n' + body)
    for url, status in world['status'].items():
        (responses / http_name(url)).write_bytes(f'{status}\n\n'.encode())
    conf.update(world['conf'])
    (directory / 'fixture.conf').write_text(''.join(f'{k}={v}\n' for k, v in conf.items()))
