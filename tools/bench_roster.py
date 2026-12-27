#!/usr/bin/env python3
"""Read the fixed Hub roster on the leased Reader A adoption probe."""

import argparse
import hashlib
import os
from pathlib import Path
import re

from bench_candidate import require
from bench_device import load_bridge, ready
from bench_lease import lease_unit, load_identity, require_reader_a, usb_identity

ROSTER_BYTES = 133 * 512
CHUNK_BYTES = 160


def read_roster(client):
    boot = client.boot
    result = bytearray()
    for offset in range(0, ROSTER_BYTES, CHUNK_BYTES):
        length = min(CHUNK_BYTES, ROSTER_BYTES - offset)
        body = client.request(f'ROSTER {offset}')[0]
        match = re.fullmatch(fr'ROSTER {offset} ([0-9a-f]{{{2 * length}}})', body)
        require(match is not None and client.boot == boot, 'Wrong roster reply or boot changed')
        result.extend(bytes.fromhex(match[1]))
    return bytes(result)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--identity-rule', type=Path, required=True)
    parser.add_argument('--expect-build', required=True)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    require(re.fullmatch('[0-9a-f]{12}-adoption-cut', args.expect_build) is not None,
            'Use the reviewed adoption-cut image')
    identity = load_identity(args.identity_rule)
    require_reader_a(identity)
    require(not args.output.exists(), 'Choose a fresh private output file')
    bridge = load_bridge()
    os.umask(0o077)
    with lease_unit(identity['mac']):
        usb_identity(identity)
        client = bridge.SerialClient(bridge.approved_serial(), identity['port'], timeout=5)
        try:
            ready(bridge, client, args.expect_build, budget=60)
            first = read_roster(client)
            require(read_roster(client) == first, 'Roster changed during read-back')
            with args.output.open('xb') as out:
                out.write(first)
                out.flush()
                os.fsync(out.fileno())
            print(f'{hashlib.sha256(first).hexdigest()}  {args.output}')
        finally:
            client.close()


if __name__ == '__main__':
    main()
