"""Reviewed firmware build profiles and their identity receipts."""
import configparser
from dataclasses import dataclass
import hashlib
from pathlib import Path
import re
import shlex

from freeink_sdk_routes import FIRMWARE_BUILD
from native_output import owned_file

IMAGE = 'rust-app'
FEATURES = ('rust-app', 'dev-usb', 'wifi-update', 'embedded-sample')
BUILD_DIRECTORY = f'.pio/{FIRMWARE_BUILD}/build/newt_x3'
IDENTITY_RECEIPT = f'artifacts/firmware-identity-{FIRMWARE_BUILD}.json'
CONFIGURATION = f'.build/{FIRMWARE_BUILD}/platformio.ini'
SOURCE_CONFIGURATION = 'platformio-rust-app.ini'
CONFIGURATION_SHA256 = '90a59bff44224da451115c5dbaaaa46089d4de6c22132ff79271bd0aecd62ee2'
CRT_BUNDLE_SHA256 = '2af490c0dbd133a23e122f8eb834bf0f083fbcd9e906f4449f60b7e32f926a56'


@dataclass(frozen=True)
class A4Profile:
    variant: str
    features: tuple[str, ...]

    @property
    def wifi_update(self):
        return 'wifi-update' in self.features

    @property
    def hub(self):
        return 'hub' in self.features

    @property
    def cargo_features(self) -> tuple[str, ...]:
        # Keep public receipt features stable. Only Founder omits DEV USB.
        return self.features if self.hub else (*self.features, 'rust-app', 'dev-usb')

    @property
    def wake_trace(self):
        return WAKE_TRACE_FEATURE in self.features

    def with_wake_trace(self):
        """The bench-only trace build of this profile, in its own lane."""
        return A4Profile(f'{self.variant}-wake-trace', (*self.features, WAKE_TRACE_FEATURE))

    @property
    def lane(self):
        return f'.build/{self.variant}'

    @property
    def build_directory(self):
        return f'{self.lane}/build/newt_a4'

    @property
    def identity_receipt(self):
        return f'{self.build_directory}/firmware-identity-{self.variant}.json'


WAKE_TRACE_FEATURE = 'a4-wake-trace'
A4_VARIANT = 'a4'
A4_FEATURES = ('a4', 'embedded-sample')
A4_OFFLINE = A4Profile(A4_VARIANT, A4_FEATURES)
A4_WIFI_UPDATE = A4Profile('a4-wifi-update', ('a4', 'wifi-update', 'embedded-sample'))
A4_HUB_FOUNDER = A4Profile('a4-hub-founder', (*A4_WIFI_UPDATE.features, 'rust-app', 'hub'))


def default_build(profile, *, a4_build=A4_OFFLINE):
    """The shipping image directory and identity receipt for this device."""
    if profile.legacy_release_alias:
        return BUILD_DIRECTORY, IDENTITY_RECEIPT
    return a4_build.build_directory, a4_build.identity_receipt


def require_configuration(root):
    """Changes to dependency routes or build hooks require an explicit review."""
    path = owned_file(Path(root), Path(root) / SOURCE_CONFIGURATION)
    if hashlib.sha256(path.read_bytes()).hexdigest() != CONFIGURATION_SHA256:
        raise ValueError('Daily Rust configuration differs from the reviewed dependency/build scope')


def require_daily_image(receipt):
    """A clean build binds this declaration to the linked image and its inputs."""
    if receipt.get('image') != IMAGE or receipt.get('features') != list(FEATURES):
        raise ValueError('Publication requires the full Rust daily image with DEV USB, Wi-Fi and sample')


# Private Hub builds: the same build with the hub feature, never shipped.
HUB_FEATURES = (*FEATURES, 'hub')
HUB_FOUNDER_FEATURES = tuple(feature for feature in HUB_FEATURES if feature != 'dev-usb')


def generated_configuration(root, build_id, date, hub=False, adoption_bench=False, founder=False):
    """Only output paths, source identity and the pinned TLS input are generated."""
    root = Path(root)
    require_configuration(root)
    suffix = '-adoption-cut' if adoption_bench else ''
    if ((adoption_bench or founder) and not hub
            or not re.fullmatch(r'[0-9a-f]{12}(?:-dirty)?' + suffix, build_id)
            or not re.fullmatch(r'[0-9]{4}-[0-9]{2}-[0-9]{2}', date)):
        raise ValueError('Development identifier differs from the approved generated format')
    bundle = owned_file(root, root / '.build/regional-dev-usb/crt/x509_crt_bundle')
    if hashlib.sha256(bundle.read_bytes()).hexdigest() != CRT_BUNDLE_SHA256:
        raise ValueError('Pinned existing TLS certificate bundle changed')
    config = configparser.ConfigParser(interpolation=None)
    config.read(root / SOURCE_CONFIGURATION)
    build = Path(BUILD_DIRECTORY)
    config['platformio'].update(build_dir=build.parent.as_posix(),
                               libdeps_dir=(build.parents[1] / 'libdeps').as_posix())
    config['env:newt_x3']['build_flags'] += (
        '\n' + r'-DNEWT_DEV_BUILD_ID=\"' + build_id + r'\"'
        + '\n' + r'-DNEWT_DEV_BUILD_DATE=\"' + date + r'\"'
        + '\n' + r'-DNEWT_CRT_BUNDLE_PATH=\"' + str(bundle) + r'\"'
        # Private Hub builds only; the shipping FEATURES never name it.
        + ('\n-DNEWT_HUB=1' if hub else ''))
    if hub:
        # Private Hub PQ KEM unit (mlkem-native v2.1.0); never compiled Hub-off.
        config['env:newt_x3']['build_flags'] += '\n-Irust/salamander/board/native/pq'
        config['env:newt_x3']['build_src_filter'] += (
            ' +<rust/salamander/board/native/pq/nb_pq_mlkem.c>')
    if founder:
        flags = config['env:newt_x3']['build_flags']
        config['env:newt_x3']['build_flags'] = flags.replace('\n-DNEWT_DEV_USB=1', '')
    return config


def require_generated_configuration(root, path, hub=False, adoption_bench=False, founder=False):
    config = configparser.ConfigParser(interpolation=None)
    config.read(owned_file(Path(root), Path(path)))
    flags = shlex.split(config['env:newt_x3']['build_flags'])
    identifiers = []
    for name in ('NEWT_DEV_BUILD_ID', 'NEWT_DEV_BUILD_DATE'):
        found = [flag for flag in flags if flag.startswith('-D' + name + '=')]
        if len(found) != 1:
            raise ValueError('Exactly one generated build ID and date are required')
        identifiers.append(found[0].removeprefix('-D' + name + '=').removeprefix('"').removesuffix('"'))
    expected = generated_configuration(root, *identifiers, hub=hub, adoption_bench=adoption_bench, founder=founder)
    if {section: dict(config[section]) for section in config} != {
            section: dict(expected[section]) for section in expected}:
        raise ValueError('Generated daily configuration exceeds the reviewed build scope')
