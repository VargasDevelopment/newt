"""The exact LF wire format used by Newt's card and release manifests."""
from dataclasses import dataclass
import re

from device_profiles import PROFILES, X3

NUMBER = '(?:0|[1-9][0-9]*)'
PRE = f'(?:{NUMBER}|[0-9]*[A-Za-z-][0-9A-Za-z-]*)'
SEMVER2 = re.compile(fr'{NUMBER}\.{NUMBER}\.{NUMBER}(?:-{PRE}(?:\.{PRE})*)?(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?')
WIRE = re.compile(
    r'format=newt-update-(1|2)\nkind=newt\n(?:target=([a-z0-9]+(?:-[a-z0-9]+)*)\n)?'
    r'version=([0-9A-Za-z.+-]{1,23})\nbuild=([0-9a-f]{12})\nsize=([1-9][0-9]{0,9})\nsha256=([0-9a-f]{64})\n'
)


@dataclass(frozen=True)
class UpdateManifest:
    version: str
    build: str
    size: int
    sha256: str
    target: str | None = None

    def matches(self, profile):
        return (self.target if self.target is not None else X3.id) == profile.id


def parse_manifest(data):
    if len(data) > 512:
        return None
    try:
        match = WIRE.fullmatch(data.decode('ascii'))
    except UnicodeDecodeError:
        return None
    if match is None:
        return None
    fmt, target, version, build, size, sha256 = match.groups()
    size = int(size)
    if (fmt == '2') != (target is not None) or not SEMVER2.fullmatch(version) or size > 0xffffffff:
        return None
    return UpdateManifest(version, build, size, sha256, target)


def write_manifest(manifest):
    target = manifest.target
    if target is not None and target not in PROFILES:
        raise ValueError('Unregistered Newt target')
    lines = ['format=newt-update-1' if target is None else 'format=newt-update-2', 'kind=newt']
    if target is not None:
        lines.append(f'target={target}')
    lines.extend((f'version={manifest.version}', f'build={manifest.build}', f'size={manifest.size}',
                  f'sha256={manifest.sha256}'))
    data = ('\n'.join(lines) + '\n').encode('ascii')
    if parse_manifest(data) != manifest:
        raise ValueError('Invalid Newt manifest')
    return data
