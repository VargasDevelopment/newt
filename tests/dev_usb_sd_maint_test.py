"""dev-usb.py sd-ls / sd-get / sd-rm over a fake device lease: never imports pyserial or opens a device."""
import hashlib
import importlib.util
from pathlib import Path
import subprocess
import sys
import tempfile
import time
from types import SimpleNamespace
from unittest.mock import patch
import zlib

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'tools'))

spec = importlib.util.spec_from_file_location('dev_usb_client', ROOT / 'tools/dev-usb.py')
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)
import dev_usb_sd_maint as maint  # same module object dev-usb.py imported

BUILD = 'sdmaint-fixture'
maint.RM_SECONDS = 0.2


class MaintPeer(module.ProtocolClient):
    """In-memory N1 peer for HELLO, STATUS and SDMAINT (SDLS/SDGET/SDRM)."""

    def __init__(self, card=None, caps='press,status,frame,diag2,put,sdmaint', build=BUILD,
                 corrupt_get=False, silent=None, answers=None):
        super().__init__(0.1, randbelow=lambda size: 23)
        self.card = dict(card or {})
        self.caps, self.build = caps, build
        self.corrupt_get, self.silent, self.answers = corrupt_get, silent, answers or {}
        self.writes, self.pending, self.peer_session = [], b'', 0

    def _emit(self, identifier, body):
        payload = f'!N1 5150 {self.peer_session} {identifier} {body}'.encode()
        self.pending += payload + f' *{zlib.crc32(payload):08x}\n'.encode()

    def write_data(self, data, remaining):
        line = data.rstrip(b'\n').decode('ascii')
        tokens = line.split(' ')
        kind = 'HELLO' if tokens[1] == 'HELLO' else tokens[4]
        self.writes.append(kind)
        if kind == self.silent:
            return
        identifier = 0 if kind == 'HELLO' else int(tokens[3])
        if kind in self.answers:
            self._emit(identifier, self.answers[kind])
            return
        args = tokens[5:]
        if kind == 'HELLO':
            self.peer_session += 1
            self._emit(0, f'HELLO build={self.build} caps={self.caps} wake=physical-only')
        elif kind == 'STATUS':
            self._emit(identifier, 'STATUS screen=0 gen=1 ready=1 refresh_ms=0 heap=0 dropped=0 capture=0')
        elif kind == 'SDMAINT':
            self._emit(identifier, maint.BANNER)
        elif kind == 'SDLS':
            directory = bytes.fromhex(args[0]).decode('ascii')
            prefix = '' if directory == '.' else directory + '/'
            matched = []
            for path, content in sorted(self.card.items()):
                if directory == '.':
                    if '/' not in path and path.lower().endswith('.epub') and len(path) > 5:
                        matched.append((path, len(content)))
                elif path.startswith(prefix) and '/' not in path[len(prefix):]:
                    matched.append((path[len(prefix):], len(content)))
            for name, size in matched:
                self._emit(identifier, f'SDLS_ITEM size={size} name={name.encode().hex()}')
            self._emit(identifier, f'SDLS count={len(matched)} truncated=0')
        elif kind == 'SDGET':
            rel = bytes.fromhex(args[0]).decode('ascii')
            if rel not in self.card:
                self._emit(identifier, 'ERROR missing')
                return
            data_bytes = self.card[rel]
            digest = hashlib.sha256(data_bytes).hexdigest()
            wire_bytes = bytes([data_bytes[0] ^ 0xff]) + data_bytes[1:] if self.corrupt_get and data_bytes else data_bytes
            for offset in range(0, len(wire_bytes), maint.CHUNK_BYTES):
                chunk = wire_bytes[offset:offset + maint.CHUNK_BYTES]
                self._emit(identifier, f'SDGET_DATA {offset} {chunk.hex()}')
            self._emit(identifier, f'SDGET size={len(data_bytes)} sha256={digest}')
        elif kind == 'SDRM':
            rel = bytes.fromhex(args[0]).decode('ascii')
            expected = args[1]
            if rel not in self.card:
                self._emit(identifier, 'ERROR missing')
                return
            actual = hashlib.sha256(self.card[rel]).hexdigest()
            if actual != expected:
                self._emit(identifier, 'ERROR hash-mismatch')
                return
            del self.card[rel]
            self._emit(identifier, 'OK')

    def read_data(self, remaining):
        data, self.pending = self.pending[:13], self.pending[13:]
        if not data:
            time.sleep(min(0.002, remaining))
        return data

    def close(self):
        self.connection['closed'] = True


def run_mode(peer, mode, **extra):
    args = SimpleNamespace(
        mode=mode, expect_build=BUILD, actions=[], diagnostics=False, hub_state=False, output=extra.get('output'),
        listen=0, timeout=0.1, dir=extra.get('dir'), path=extra.get('path'), sha256=extra.get('sha256'),
    )
    return module.run_session(peer, args)


def end_to_end_ls_get_rm():
    nrs = bytes((i * 11) & 0xff for i in range(4096))
    epub = bytes((i * 5) & 0xff for i in range(2500))
    card = {
        'Newt/State/nb0123456789abc.nrs': nrs,
        'Newt/State/newt-net.nrs': b'wifi-creds',
        'The Small Lantern.epub': epub,
        'readme.txt': b'ignored',
    }
    with tempfile.TemporaryDirectory() as directory:
        dest = Path(directory) / 'snap/nb0123456789abc.nrs'
        # SDLS on root (only .epub) and Newt/State.
        peer_root = MaintPeer(card)
        rep_root = run_mode(peer_root, 'sd-ls', dir='.')
        assert 'error' not in rep_root, rep_root
        assert rep_root['sd_ls'] == {
            'dir': '.', 'entries': [{'name': 'The Small Lantern.epub', 'size': len(epub)}],
            'count': 1, 'truncated': False,
        }
        peer_state = MaintPeer(card)
        rep_state = run_mode(peer_state, 'sd-ls', dir='Newt/State')
        assert rep_state['sd_ls']['count'] == 2

        # SDGET downloads and verifies SHA-256.
        peer_get = MaintPeer(card)
        rep_get = run_mode(peer_get, 'sd-get', path='Newt/State/nb0123456789abc.nrs', output=dest)
        assert 'error' not in rep_get, rep_get
        expected_sha = hashlib.sha256(nrs).hexdigest()
        assert rep_get['sd_get']['sha256'] == expected_sha and rep_get['sd_get']['size'] == len(nrs)
        assert dest.read_bytes() == nrs

        # SDRM with wrong hash fails closed and preserves card state.
        peer_bad_rm = MaintPeer(card)
        rep_bad = run_mode(peer_bad_rm, 'sd-rm', path='Newt/State/nb0123456789abc.nrs', sha256='0' * 64)
        assert 'ERROR hash-mismatch' in rep_bad['error']
        assert rep_bad['sd_rm']['result'] == 'unchanged'
        assert 'Newt/State/nb0123456789abc.nrs' in peer_bad_rm.card

        # SDRM with exact hash unlinks.
        peer_ok_rm = MaintPeer(card)
        rep_ok = run_mode(peer_ok_rm, 'sd-rm', path='Newt/State/nb0123456789abc.nrs', sha256=expected_sha)
        assert 'error' not in rep_ok, rep_ok
        assert rep_ok['sd_rm']['result'] == 'removed'
        assert 'Newt/State/nb0123456789abc.nrs' not in peer_ok_rm.card


def capability_and_integrity_refusals():
    nrs = b'record-bytes' * 30
    with tempfile.TemporaryDirectory() as directory:
        dest = Path(directory) / 'out.nrs'
        # Missing sdmaint cap refuses before sending SDMAINT.
        for caps in ('press,status,frame,diag2,put', 'press,status,frame,diag2,put,touch'):
            peer = MaintPeer({'Newt/State/newt-hub.nhr': nrs}, caps=caps)
            rep = run_mode(peer, 'sd-ls', dir='Newt/State')
            assert 'lack sdmaint' in rep['error'], rep
            assert 'SDMAINT' not in peer.writes

        # Corrupted SDGET bytes fail SHA-256 verification and write nothing to dest.
        corrupt = MaintPeer({'Newt/State/newt-hub.nhr': nrs}, corrupt_get=True)
        rep = run_mode(corrupt, 'sd-get', path='Newt/State/newt-hub.nhr', output=dest)
        assert 'error' in rep and 'SDGET SHA-256 mismatch' in rep['error'], rep
        assert not dest.exists(), 'unverified bytes must never be written to disk'

        # Busy admission refusal from device.
        busy = MaintPeer({'Newt/State/newt-hub.nhr': nrs}, answers={'SDMAINT': 'ERROR busy reason=reading'})
        rep = run_mode(busy, 'sd-get', path='Newt/State/newt-hub.nhr', output=dest)
        assert 'ERROR busy reason=reading' in rep['error']
        assert 'SDGET' not in busy.writes and not dest.exists()

        # Uncertain removal / post-unlink verification error must report unknown (never unchanged) and never retry.
        for reply in ('ERROR remove-uncertain step=verify code=0', 'ERROR remove-uncertain step=remove code=-5'):
            uncertain = MaintPeer({'Newt/State/newt-hub.nhr': nrs}, answers={'SDRM': reply})
            rep = run_mode(uncertain, 'sd-rm', path='Newt/State/newt-hub.nhr',
                           sha256=hashlib.sha256(nrs).hexdigest())
            assert reply in rep['error'], rep
            assert rep['sd_rm']['result'] == 'unknown' and rep['sd_rm']['host_write_completed'] is True
            assert uncertain.writes.count('SDRM') == 1

        # Silent SDRM reports unknown and never retries.
        silent = MaintPeer({'Newt/State/newt-hub.nhr': nrs}, silent='SDRM')
        rep = run_mode(silent, 'sd-rm', path='Newt/State/newt-hub.nhr',
                       sha256=hashlib.sha256(nrs).hexdigest())
        assert 'do not retry' in rep['error']
        assert rep['sd_rm']['result'] == 'unknown' and rep['sd_rm']['host_write_completed'] is True
        assert silent.writes.count('SDRM') == 1

        # Operator KeyboardInterrupt during or right after SDRM reply must report unknown, NEVER unchanged!
        class InterruptingPeer(MaintPeer):
            def __init__(self, card, phase):
                super().__init__(card)
                self.phase = phase

            def write_data(self, data, remaining):
                super().write_data(data, remaining)
                if self.writes[-1] == 'SDRM' and self.phase == 'write':
                    raise KeyboardInterrupt()

            def record(self, deadline):
                rec = super().record(deadline)
                if self.writes and self.writes[-1] == 'SDRM' and self.phase == 'after-ok':
                    raise KeyboardInterrupt()
                return rec

        for phase in ('write', 'after-ok'):
            peer = InterruptingPeer({'Newt/State/newt-hub.nhr': nrs}, phase)
            rep = run_mode(peer, 'sd-rm', path='Newt/State/newt-hub.nhr',
                           sha256=hashlib.sha256(nrs).hexdigest())
            assert rep.get('interrupted') is True, (phase, rep)
            assert rep['sd_rm']['result'] == 'unknown', (phase, rep)
            assert peer.writes.count('SDRM') == 1


def cli_preflight_refusals():
    script = ROOT / 'tools/dev-usb.py'
    base = ['--port', '/dev/mock-only', '--expect-build', BUILD]
    digest = 'a' * 64
    with tempfile.TemporaryDirectory() as directory:
        out = str(Path(directory) / 'out.bin')
        bad_invocations = [
            (['sd-ls', *base], '--dir belongs to sd-ls only'),
            (['sd-ls', *base, '--dir', 'Newt/Books'], 'SDLS directory not allowlisted'),
            (['sd-ls', *base, '--dir', '..'], 'SDLS directory not allowlisted'),
            (['sd-get', *base, '--path', 'Newt/State/newt-hub.nhr'], 'sd-get requires --path and --output'),
            (['sd-get', *base, '--path', 'Newt/State/newt-net.nrs', '--output', out], 'Forbidden SDGET path'),
            (['sd-get', *base, '--path', 'Newt/State/newt-net.nrs.1.bad', '--output', out], 'Forbidden SDGET path'),
            (['sd-get', *base, '--path', 'Newt/State/newt-net.nrs.tmp', '--output', out], 'Forbidden SDGET path'),
            (['sd-get', *base, '--path', 'Newt/Sync/newt-sync.txt', '--output', out], 'Forbidden SDGET path'),
            (['sd-get', *base, '--path', 'book.epub', '--output', out], 'Forbidden SDGET path'),
            (['sd-get', *base, '--path', 'Newt/State/NEWT-N~1.NRS', '--output', out], 'Invalid SDGET path'),
            (['sd-rm', *base, '--path', 'Newt/State/newt-hub.nhr'], '--sha256 belongs to sd-rm only'),
            (['sd-rm', *base, '--path', 'Newt/State/newt-hub.nhr', '--sha256', 'short'], '64 lowercase hexadecimal'),
            (['sd-rm', *base, '--path', 'Newt/State/newt-net.nrs', '--sha256', digest], 'Forbidden SDRM path'),
            (['sd-rm', *base, '--path', 'Newt/Sync/newt-net.nrs', '--sha256', digest], 'Forbidden SDRM path'),
            (['sd-rm', *base, '--path', 'Newt/Sync/NEWT-NET.NRS', '--sha256', digest], 'Forbidden SDRM path'),
            (['sd-rm', *base, '--path', 'Newt/Sync/newt-net.nrs.1.bad', '--sha256', digest], 'Forbidden SDRM path'),
            (['sd-rm', *base, '--path', 'Newt/Sync/newt-net.nrs.tmp', '--sha256', digest], 'Forbidden SDRM path'),
            (['sd-rm', *base, '--path', 'Newt/State/newt-selected.nrs', '--sha256', digest], 'SDRM path outside allowlist'),
            (['sd-rm', *base, '--path', 'Newt/Stats/settings.nrs', '--sha256', digest], 'SDRM path outside allowlist'),
            (['sd-rm', *base, '--path', 'Newt/Stats/story.nrs', '--sha256', digest], 'SDRM path outside allowlist'),
            (['sd-rm', *base, '--path', 'Newt/Stats/system.bin', '--sha256', digest], 'SDRM path outside allowlist'),
            (['sd-rm', *base, '--path', 'Newt/Stats/sm12.nrs', '--sha256', digest], 'SDRM path outside allowlist'),
            (['sd-rm', *base, '--path', 'Newt/Stats/newt-stats-extra.nrs', '--sha256', digest], 'SDRM path outside allowlist'),
            (['sd-rm', *base, '--path', 'Newt/Books/book.epub', '--sha256', digest], 'SDRM path outside allowlist'),
            (['sd-rm', *base, '--path', 'NEWT.PUT', '--sha256', digest], 'Invalid SDRM path'),
            (['live', *base, '--dir', '.'], '--dir belongs to sd-ls only'),
            (['live', *base, '--path', 'Newt/State/newt-hub.nhr'], '--path belongs to sd-get and sd-rm only'),
            (['live', *base, '--sha256', digest], '--sha256 belongs to sd-rm only'),
            (['sd-ls', *base, '--dir', 'Newt/State', '--hub-state'], 'sd-ls takes only'),
            (['sd-get', *base, '--path', 'Newt/State/newt-hub.nhr', '--output', out, '--hub-state'], 'sd-get requires'),
            (['sd-rm', *base, '--path', 'Newt/State/newt-hub.nhr', '--sha256', digest, '--hub-state'], 'sd-rm takes only'),
        ]
        for argv, expected in bad_invocations:
            res = subprocess.run([sys.executable, str(script), *argv], capture_output=True, text=True)
            assert res.returncode == 2 and not res.stdout, (argv, res.returncode, res.stdout, res.stderr)
            assert expected in res.stderr, (argv, expected, res.stderr)
            assert 'approved pyserial' not in res.stderr, (argv, res.stderr)


def negative_controls():
    # Control 1: Skipping host SHA-256 verification lets corrupt bytes pass.
    fixed_digest = hashlib.sha256(b'record-bytes' * 30).hexdigest()
    with patch.object(maint.hashlib, 'sha256',
                      side_effect=lambda data: SimpleNamespace(hexdigest=lambda: fixed_digest)):
        try:
            capability_and_integrity_refusals()
        except AssertionError:
            pass
        else:
            raise AssertionError('Control 1 survived: corrupted SDGET accepted')

    # Control 2: Disabling newt-net.nrs check lets Wi-Fi credentials pass local validation.
    with patch.object(maint, '_is_wifi_creds', lambda rel: False):
        try:
            maint.validate_get_path('Newt/State/newt-net.nrs')
        except ValueError:
            raise AssertionError('Control 2 anchor broken')
        else:
            pass  # Confirmed: disabling _is_wifi_creds allows newt-net.nrs; real validator rejects it.
    try:
        maint.validate_get_path('Newt/State/newt-net.nrs')
    except ValueError as err:
        assert 'Forbidden' in str(err)
    else:
        raise AssertionError('newt-net.nrs accepted by validate_get_path')

    # Control 3: Touching A4 sdmaint and combined hubstate capability strings work too.
    for caps in ('press,status,frame,diag2,put,touch,sdmaint',
                 'press,status,frame,diag2,put,sdmaint,hubstate',
                 'press,status,frame,diag2,put,touch,sdmaint,hubstate'):
        peer = MaintPeer({'Newt/State/newt-hub.nhr': b'ok'}, caps=caps)
        rep = run_mode(peer, 'sd-ls', dir='Newt/State')
        assert 'error' not in rep and rep['sd_ls']['count'] == 1, (caps, rep)


def main():
    end_to_end_ls_get_rm()
    capability_and_integrity_refusals()
    cli_preflight_refusals()
    negative_controls()
    print('PASS: dev-usb sd-ls/sd-get/sd-rm: verified SHA-256, capability check, hash-pinned removal, '
          'CLI preflight refusals, unknown-completion non-retry and controls; no device access')


if __name__ == '__main__':
    main()
