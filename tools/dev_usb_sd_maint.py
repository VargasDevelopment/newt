"""Bench-only DEV USB SD maintenance client (SDLS, SDGET, SDRM).

Requires firmware compiled with opt-in `dev-usb-sd-maint` (HELLO caps include
`sdmaint`). All path allowlists and secret denylists are enforced both on-device
and locally before opening the port. `sd-get` verifies on-device SHA-256 before
writing the local destination file; `sd-rm` requires an explicit 64-hex SHA-256
and never retries an unknown completion.
"""
import hashlib
import os
from pathlib import Path
import re
import tempfile
import time

LINE_BYTES = 2048
CHUNK_BYTES = 200
MAX_GET_BYTES = 65_536
MAX_LS_ENTRIES = 512
MAX_REL_PATH_BYTES = 502
BANNER = f'SDMAINT line={LINE_BYTES} chunk={CHUNK_BYTES} max_get={MAX_GET_BYTES} max_ls={MAX_LS_ENTRIES} path=hex'
LS_SECONDS = 15
GET_SECONDS = 20
RM_SECONDS = 30
LS_DIRS = ('.', 'Newt/State', 'Newt/Stats', 'Newt/Sync')
FORBIDDEN_CHARS = '<>:"/\\|?*~'
RESERVED_NAMES = frozenset(('newt.put', 'newt.old', 'newt.mrk', '.newt-put', '.newt-old', '.newt-old-name'))
SHA256_RE = re.compile(r'[0-9a-f]{64}')
STATE_BOOK_RE = re.compile(r'nb[0-9a-f]{13}\.nrs')
STATE_HUB_RE = re.compile(r'newt-hub[A-Za-z0-9._-]*')
STATS_RM_RE = re.compile(
    r'(?:newt-stats(?:-(?:sk|ci|cp|sy))?|newt-import|sm[0-9]{6}|(?:sb|st|sd|se|ci)[0-9a-f]{13})\.nrs'
    r'|sy[0-9a-f]{13}\.bin'
)
SDLS_ITEM_RE = re.compile(r'SDLS_ITEM size=(0|[1-9][0-9]*) name=((?:[0-9a-f]{2})+)')
SDLS_DONE_RE = re.compile(r'SDLS count=(0|[1-9][0-9]*) truncated=([01])')
SDGET_DATA_RE = re.compile(r'SDGET_DATA (0|[1-9][0-9]*) ((?:[0-9a-f]{2})+)')
SDGET_DONE_RE = re.compile(r'SDGET size=(0|[1-9][0-9]*) sha256=([0-9a-f]{64})')


class MaintRefused(ValueError):
    """The device explicitly refused this maintenance request with ERROR."""


class RemoveUnknown(ValueError):
    """SDRM was sent and no final OK/ERROR arrived; do not retry automatically."""


def _component_ok(name):
    if not name or len(name) > 255 or name in ('.', '..') or '..' in name:
        return False
    if name.endswith(('.', ' ')) or name.lower() in RESERVED_NAMES:
        return False
    if any(ord(c) < 0x20 or ord(c) > 0x7e or c in FORBIDDEN_CHARS for c in name):
        return False
    stem = name.split('.', 1)[0].upper()
    if stem in ('CON', 'PRN', 'AUX', 'NUL') or re.fullmatch(r'(COM|LPT)[1-9]', stem):
        return False
    return True


def _hygiene_ok(rel):
    if not rel or len(rel) > MAX_REL_PATH_BYTES or rel.startswith('/') or rel.endswith('/'):
        return False
    if '\\' in rel or '..' in rel or any(ord(c) < 0x20 or ord(c) > 0x7e for c in rel):
        return False
    return all(_component_ok(part) for part in rel.split('/'))


def _is_epub(name):
    return len(name) > 5 and name.lower().endswith('.epub')


def _is_wifi_creds(rel):
    name = rel.rsplit('/', 1)[-1].lower()
    return name == 'newt-net.nrs' or name.startswith('newt-net.nrs.')


def validate_ls_dir(directory):
    if directory not in LS_DIRS:
        raise ValueError(f'SDLS directory not allowlisted: {directory!r} (allowed: {", ".join(LS_DIRS)})')
    return directory


def validate_get_path(rel):
    if not _hygiene_ok(rel):
        raise ValueError(f'Invalid SDGET path: {rel!r}')
    if _is_wifi_creds(rel) or rel.lower() == 'newt/sync' or rel.lower().startswith('newt/sync/') or _is_epub(rel):
        raise ValueError(f'Forbidden SDGET path: {rel!r}')
    for prefix in ('Newt/State/', 'Newt/Stats/'):
        if rel.startswith(prefix) and '/' not in rel[len(prefix):]:
            return rel
    raise ValueError(f'SDGET path outside allowlist: {rel!r}')


def validate_rm_path(rel):
    if not _hygiene_ok(rel):
        raise ValueError(f'Invalid SDRM path: {rel!r}')
    if _is_wifi_creds(rel):
        raise ValueError(f'Forbidden SDRM path: {rel!r}')
    if rel.startswith('Newt/State/'):
        name = rel[len('Newt/State/'):]
        if '/' not in name and not _is_epub(name) and (
            STATE_BOOK_RE.fullmatch(name) or STATE_HUB_RE.fullmatch(name)
        ):
            return rel
    elif rel.startswith('Newt/Stats/'):
        name = rel[len('Newt/Stats/'):]
        if '/' not in name and STATS_RM_RE.fullmatch(name):
            return rel
    elif rel.startswith('Newt/Sync/'):
        name = rel[len('Newt/Sync/'):]
        if '/' not in name:
            return rel
    elif '/' not in rel and _is_epub(rel):
        return rel
    raise ValueError(f'SDRM path outside allowlist: {rel!r}')


def validate_sha256(value):
    if not isinstance(value, str) or not SHA256_RE.fullmatch(value):
        raise ValueError('SDRM requires --sha256 as 64 lowercase hexadecimal characters')
    return value


class MaintLease:
    """Bounded SDMAINT lease over the client's open N1 session."""

    def __init__(self, client):
        if 'sdmaint' not in client.capabilities:
            raise ValueError('This build has no SD maintenance (HELLO caps lack sdmaint)')
        self.client = client
        self.written = False

    def _next_id(self):
        self.client.request_id += 1
        if self.client.request_id > 0xffffffff:
            raise ValueError('Session request IDs exhausted; request a fresh handshake')
        return self.client.boot, self.client.session, self.client.request_id

    def send_command(self, body, seconds, kind):
        identity = self._next_id()
        data = f'N1 {identity[0]} {identity[1]} {identity[2]} {body}\n'.encode('ascii')
        if len(data) > LINE_BYTES + 1:
            raise ValueError('SDMAINT command exceeds the bounded wire format')
        self.client.trace('request', *identity, kind, body)
        self.written = False
        self.client.write_data(data, seconds)
        self.written = True
        self.client.last_sent = time.monotonic()
        return identity

    def enter(self, timeout):
        identity = self.send_command('SDMAINT', timeout, 'SDMAINT')
        deadline = time.monotonic() + timeout
        boot, session, identifier, reply = self.client.record(deadline)
        if (boot, session, identifier) != identity:
            raise ValueError('Stale or unrelated protocol response')
        if reply.startswith('ERROR '):
            raise MaintRefused(reply)
        if reply != BANNER:
            raise ValueError(f'Unsupported SDMAINT lease: {reply}')


def sd_ls(client, directory, timeout):
    validate_ls_dir(directory)
    lease = MaintLease(client)
    lease.enter(timeout)
    client.untraced = ('SDLS_ITEM ',)
    entries = []
    try:
        identity = lease.send_command(f'SDLS {directory.encode("ascii").hex()}', timeout, 'SDLS')
        deadline = time.monotonic() + max(timeout, LS_SECONDS)
        while True:
            boot, session, identifier, reply = client.record(deadline)
            if (boot, session, identifier) != identity:
                raise ValueError('Stale or unrelated protocol response')
            if reply.startswith('ERROR '):
                raise MaintRefused(reply)
            item = SDLS_ITEM_RE.fullmatch(reply)
            if item:
                if len(entries) >= MAX_LS_ENTRIES:
                    raise ValueError('SDLS entry count exceeded protocol bound')
                name = bytes.fromhex(item[2]).decode('utf-8', errors='replace')
                entries.append({'name': name, 'size': int(item[1])})
                continue
            done = SDLS_DONE_RE.fullmatch(reply)
            if done:
                count = int(done[1])
                if count != len(entries):
                    raise ValueError('SDLS count mismatch')
                client.trace('response', *identity, 'SDLS_ITEM', f'{count} entries')
                return {'dir': directory, 'entries': entries, 'count': count, 'truncated': done[2] == '1'}
            raise ValueError(f'Malformed SDLS reply: {reply}')
    finally:
        client.untraced = ()


def _write_atomic(dest, data):
    dest = Path(dest)
    dest.parent.mkdir(parents=True, exist_ok=True)
    fd, tmp = tempfile.mkstemp(prefix='.sdget-', dir=dest.parent)
    try:
        with os.fdopen(fd, 'wb') as handle:
            handle.write(data)
            handle.flush()
            os.fsync(handle.fileno())
        os.replace(tmp, dest)
    except BaseException:
        Path(tmp).unlink(missing_ok=True)
        raise


def sd_get(client, rel_path, dest, timeout):
    validate_get_path(rel_path)
    lease = MaintLease(client)
    lease.enter(timeout)
    client.untraced = ('SDGET_DATA ',)
    payload = bytearray()
    chunks = 0
    try:
        identity = lease.send_command(f'SDGET {rel_path.encode("ascii").hex()}', timeout, 'SDGET')
        deadline = time.monotonic() + max(timeout, GET_SECONDS)
        while True:
            boot, session, identifier, reply = client.record(deadline)
            if (boot, session, identifier) != identity:
                raise ValueError('Stale or unrelated protocol response')
            if reply.startswith('ERROR '):
                raise MaintRefused(reply)
            part = SDGET_DATA_RE.fullmatch(reply)
            if part:
                offset = int(part[1])
                chunk = bytes.fromhex(part[2])
                if offset != len(payload) or not 1 <= len(chunk) <= CHUNK_BYTES:
                    raise ValueError('Malformed SDGET chunk offset or length')
                if len(payload) + len(chunk) > MAX_GET_BYTES:
                    raise ValueError('SDGET payload exceeds 65536-byte cap')
                payload.extend(chunk)
                chunks += 1
                continue
            done = SDGET_DONE_RE.fullmatch(reply)
            if done:
                expected_size = int(done[1])
                expected_sha256 = done[2]
                if len(payload) != expected_size:
                    raise ValueError('SDGET size mismatch')
                actual_sha256 = hashlib.sha256(payload).hexdigest()
                if actual_sha256 != expected_sha256:
                    raise ValueError('SDGET SHA-256 mismatch')
                client.trace('response', *identity, 'SDGET_DATA', f'{chunks} chunks, {expected_size} bytes verified')
                _write_atomic(dest, bytes(payload))
                return {'path': rel_path, 'dest': str(dest), 'size': expected_size, 'sha256': actual_sha256}
            raise ValueError(f'Malformed SDGET reply: {reply}')
    finally:
        client.untraced = ()


def sd_rm(client, rel_path, sha256, timeout, entry=None):
    validate_rm_path(rel_path)
    validate_sha256(sha256)
    result = entry if entry is not None else {'path': rel_path, 'sha256': sha256, 'result': 'unchanged'}
    result.update(path=rel_path, sha256=sha256, result='unchanged')
    lease = MaintLease(client)
    lease.enter(timeout)
    # Transition to 'unknown' BEFORE writing SDRM onto the wire so any
    # interruption (including KeyboardInterrupt right after OK arrives) can
    # never leave a false 'unchanged' receipt.
    result['result'] = 'unknown'
    result['host_write_completed'] = False
    try:
        identity = lease.send_command(f'SDRM {rel_path.encode("ascii").hex()} {sha256}', timeout, 'SDRM')
        result['host_write_completed'] = True
        deadline = time.monotonic() + max(timeout, RM_SECONDS)
        boot, session, identifier, reply = client.record(deadline)
    except MaintRefused:
        result['result'] = 'unchanged'
        result.pop('host_write_completed', None)
        raise
    except (ValueError, OSError, KeyboardInterrupt) as error:
        result['host_write_completed'] = lease.written
        unknown = RemoveUnknown('SDRM completion unknown; do not retry automatically. '
                                'Establish a fresh handshake and inspect with sd-ls first.')
        unknown.host_write_completed = lease.written
        raise unknown from error
    if (boot, session, identifier) != identity:
        unknown = RemoveUnknown('Stale or unrelated response during SDRM; check card with sd-ls first.')
        unknown.host_write_completed = True
        raise unknown
    if reply.startswith('ERROR remove-uncertain'):
        unknown = RemoveUnknown(f'{reply}: removal state uncertain; inspect with sd-ls before retrying.')
        unknown.host_write_completed = True
        raise unknown
    if reply.startswith('ERROR '):
        result['result'] = 'unchanged'
        result.pop('host_write_completed', None)
        raise MaintRefused(reply)
    if reply != 'OK':
        unknown = RemoveUnknown(f'Unexpected SDRM reply ({reply}); check card with sd-ls first.')
        unknown.host_write_completed = True
        raise unknown
    result['result'] = 'removed'
    result.pop('host_write_completed', None)
    return result
