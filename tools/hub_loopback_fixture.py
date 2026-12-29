# SPDX-License-Identifier: MIT
"""Disposable Hub server and HTTP framing for private firmware loopback tests."""
from contextlib import contextmanager
import select
import socket
import sqlite3
import struct
import subprocess

import hub_inputs
import rust_preview

HOST = 'hub.example.com'
ORIGIN = f'https://{HOST}'


SETUP = 0x5344574E
# A successful Suite 2 membership change must finish with a signed
# roster check, directory read, conditional write and exact readback.
STATS_WRITE = [path for operation in ("roster/read", "record/read", "record/cas", "record/read")
               for path in ("/v1/challenge", f"/v1/{operation}")]
JOIN = 0x4A44574E
SYNC = 0x4844574E
# Done on a Settings Sync result: the next boot opens Settings.
SETTINGS_RETURN = 0x5444574E
SLEEP_WORDS = 17
SD_RESUME_WORDS = 35


def request_boot(world, request, *, a4=False):
    """Seed the checked DEV mode word for a fresh software boot."""
    rtc = bytearray(4 * (SLEEP_WORDS + SD_RESUME_WORDS))
    struct.pack_into("<I", rtc, (SLEEP_WORDS + 1) * 4, request)
    struct.pack_into("<I", rtc, len(rtc) - 4, request ^ 0xFFFFFFFF)
    # A4 retains its sleep frame after the SD record. A short read clears all RTC words.
    if a4:
        rtc.extend(bytes(8))
    (world / "retained.bin").write_bytes(rtc)


def pending(world):
    """The mode request an X3 restart left for the next boot, if any."""
    rtc = (world / "retained.bin").read_bytes()
    word, = struct.unpack_from("<I", rtc, (SLEEP_WORDS + 1) * 4)
    check, = struct.unpack_from("<I", rtc, len(rtc) - 4)
    return word if word ^ check == 0xFFFFFFFF else None


def leaf_key(directory, host):
    """The server certificate's public key, as TLS shows it and as a pin hashes it."""
    pem = subprocess.run(['openssl', 'x509', '-in', str(directory / f'{host}.pem'), '-noout', '-pubkey'],
                         check=True, capture_output=True).stdout
    return subprocess.run(['openssl', 'pkey', '-pubin', '-outform', 'DER'], input=pem, check=True,
                          capture_output=True).stdout


@contextmanager
def local_hub(server, directory, host=HOST, origin=ORIGIN):
    """A disposable Hub. The default stands in for Newt Hub, whose files say
    `ca`; any other origin keeps the pin its server wrote."""
    with socket.socket() as reservation:
        reservation.bind(('127.0.0.1', 0))
        port = reservation.getsockname()[1]
    script = hub_inputs.pin_checkout(rust_preview.ROOT) / 'tools/dev-tls.sh'
    subprocess.run(['sh', script, directory, host], check=True, timeout=10)
    db = directory / 'hub.sqlite'
    argv = [str(server), '--origin', origin, '--bind', f'127.0.0.1:{port}', '--cert', f'{host}.pem',
            '--key', f'{host}.key', '--db', str(db)]
    with subprocess.Popen(argv, cwd=directory, stderr=subprocess.PIPE, text=True) as process:
        try:
            assert select.select([process.stderr], [], [], 5)[0], 'local Hub did not start'
            started = process.stderr.readline()
            assert 'newt-hub: serving' in started, started

            def invite(card):
                subprocess.run([argv[0], 'add-a-newt', *argv[1:]], cwd=directory, check=True,
                               capture_output=True, timeout=10)
                source = directory / 'newt-sync.txt'
                lines = source.read_text().splitlines()
                if origin == ORIGIN:
                    lines[3] = 'ca'
                card.write_text('\n'.join(lines) + '\n')
                source.unlink()

            yield port, invite, db
        finally:
            process.terminate()
            process.wait(timeout=5)


def stats_id(db):
    """The directory is the sole record before this fixture opens a book."""
    with sqlite3.connect(db) as conn:
        [(directory,)] = conn.execute("SELECT book FROM records").fetchall()
    return directory


def read_http_request(sock):
    buf = bytearray()
    while b'\r\n\r\n' not in buf:
        chunk = sock.recv(4096)
        if not chunk:
            return None
        buf.extend(chunk)
    head_end = buf.index(b'\r\n\r\n') + 4
    head = bytes(buf[:head_end]).decode('ascii', errors='replace')
    first = head.splitlines()[0].split(' ')
    path = first[1] if len(first) >= 2 else ''
    length = 0
    for line in head.splitlines()[1:]:
        if line.lower().startswith('content-length:'):
            length = int(line.split(':', 1)[1].strip())
    while len(buf) < head_end + length:
        chunk = sock.recv(65536)
        if not chunk:
            return None
        buf.extend(chunk)
    raw = bytes(buf[:head_end + length])
    return raw, path, raw[head_end:head_end + length]


def read_http_response(sock):
    buf = bytearray()
    while b'\r\n\r\n' not in buf:
        chunk = sock.recv(4096)
        if not chunk:
            return bytes(buf), 0
        buf.extend(chunk)
    head_end = buf.index(b'\r\n\r\n') + 4
    head = bytes(buf[:head_end]).decode('ascii', errors='replace')
    status = int(head.splitlines()[0].split(' ')[1])
    length = 0
    for line in head.splitlines()[1:]:
        if line.lower().startswith('content-length:'):
            length = int(line.split(':', 1)[1].strip())
    while len(buf) < head_end + length:
        chunk = sock.recv(65536)
        if not chunk:
            break
        buf.extend(chunk)
    return bytes(buf[:head_end + length]), status
