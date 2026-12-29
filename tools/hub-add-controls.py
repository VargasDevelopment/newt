#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Host regression and negative controls for H1 (single-use roster versions on
Add a Newt) against the real newt-hub server.

Drives the real firmware in host preview mode through an intercepting HTTP/TLS
proxy in front of newt-hub:
1. Drop-and-replay scenario: a hostile edge drops /v1/roster/commit and
   /v1/mutation/status while keeping a copy of S1. After the pending join
   expires, main must never settle S1, never say "Nothing was shared", and
   never sign a second successor S2 at v+1; it keeps resending the exact S1.
   Once the edge stops dropping, an honest Hub accepts that exact resent S1
   without activating joiner1's expired grant or pairing the waiting joiner2,
   main adopts S1, and a fresh joiner3 enrolls cleanly at v+2.
2. Honest-Hub expired-join recovery with a lost post-expiry commit reply:
   even if the reply to the post-expiry commit is also dropped, the next Add a
   Newt confirms S1 from the signed chain (and an exact retry is idempotent)
   and adopts S1 cleanly.
3. Kept check: with the previous add kept, the next Add a Newt first asks the
   Hub for the kept head without copying the kept successor and wrap (3,803 B)
   to the heap. Only a 403 copies them; a Hub one version behind gets the exact
   saved add again.
4. Negative controls:
   - Reintroducing H1 (settling staged add on unsigned empty Pending) must fail
     the drop-and-replay test AND prove a second distinct v+1 (S2 != S1) was
     signed.
   - Reverting the post-stage copy to "Nothing was shared." must fail the test.
   - Copying the kept successor before the Hub check must fail the kept check.
   - A successor buffer one device short must fail the five-add series at
     device 4.
   - Adopting anything but the add the card staged must fail the first add.
   - Ending a fresh Remove a Newt at the cleanup, one pass fewer after it,
     Done that asks for nothing, Done that reopens after a failure or a
     cleanup, and Back that asks for Remove a Newt each fail their removal
     case.
5. Five sequential adds: the roster grows from one device to six.
6. First Sync on an unread copy offers the paired Newt's place without replacing it.
7. Remove a Newt: a retry ends with the offline cleanup of a removal this Newt
   adopted, while a fresh Remove a Newt cleans it up, opens the list and can
   still remove another Newt. Done after "Newt removed." opens Remove a Newt
   again; Done after a failure or a retry's cleanup leaves for Settings, and
   Back for Home.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
import os
from pathlib import Path
import socket
import socketserver
import sqlite3
import ssl
import struct
import sys
import tempfile
from threading import Lock, Thread
import time

import hub_loopback_fixture
from hub_loopback_fixture import (HOST, SETTINGS_RETURN, SETUP, STATS_WRITE, SYNC, pending, read_http_request,
                                  read_http_response, request_boot)
import hub_preview
from hub_return_faults import page
import page_turn_fixtures
import preview_driver
import rust_preview

sys.path.insert(0, str(rust_preview.PREVIEW))
import update_fixtures  # noqa: E402

# Both Newts choose Same once the comparison settles: Right, then Confirm.
SAME = (preview_driver.LEFT, preview_driver.CONFIRM)
REMOVE = 0x4D44574E
CUTOVER_CLEANED = 'Hub Setup: Check Sync on your Newts.'
NO_OTHERS = 'Hub Setup: No other Newts are paired.'
ADD_UNCONFIRMED = 'The other Newt may have been added. Choose Add another Newt to try again.'
CONNECTED = 'Hub Setup: Your Newts are connected. To sync, choose Sync in the reading menu.'
# A later Add a Newt that lands or confirms an earlier staged add.
RECOVERED = 'Hub Setup: Check Sync on the Newt you were adding.'

OBSERVERS = [
    ('hub_bootstrap.rs', '    paint(ui, frame, message, true);',
     '    { use core::fmt::Write; let _ = writeln!(ui.bus.log, "Hub Setup: {}", '
     'core::str::from_utf8(message).unwrap_or("invalid")); }\n'
     '    paint(ui, frame, message, true);'),
    # Report whether `confirm_kept` confirmed on the Hub without reading SD
    # (`Ok(false)`) or fell back to reading the kept successor from SD (`Ok(true)`).
    ('hub_add.rs', '    }).map_err(staged_notice)?;\n    confirmed.map_err(staged_notice)\n}',
     '    }).map_err(staged_notice)?;\n'
     '    { use core::fmt::Write;\n'
     '      if matches!(confirmed, Ok(true)) { let _ = writeln!(ui.bus.log, "Hub add: kept read"); }\n'
     '      let _ = writeln!(ui.bus.log, "Hub add: kept check {:?}", confirmed.map_err(|_| ())); }\n'
     '    confirmed.map_err(staged_notice)\n}'),
]

# Negative control 1: reintroduce H1 by allowing Change::settle on Role::Staged
# and restoring unsigned-Pending settlement in hub_add.rs + hub_pair_exchange.rs.
H1_REINTRODUCED = (
    'H1 reintroduced: main signed a second distinct v+1',
    [
        ('hub_add.rs',
         '    let head = recovered.map_err(staged_notice)?;',
         '    let Some(head) = recovered.map_err(staged_notice)? else {\n'
         '        if state.finish_enrollment(&mut ui.bus.board, &checkpoint.collection, frame) {\n'
         '            return Err(exchange::ABANDONED);\n'
         '        }\n'
         '        return Err(exchange::ADD_UNCONFIRMED);\n'
         '    };'),
        ('hub_pair_exchange.rs',
         'pub(super) fn recover_add(\n'
         '    board: &mut Board<\'_>, frame: &mut Frame, joined: &mut dyn OnlinePorts, duty: &HubDuty<\'_>,\n'
         '    facts: &mut StateFacts, identity: &DeviceCredentials, min_suite: Suite, checkpoint: &Checkpoint,\n'
         ') -> SetupResult<Hash> {',
         'pub(super) fn recover_add(\n'
         '    board: &mut Board<\'_>, frame: &mut Frame, joined: &mut dyn OnlinePorts, duty: &HubDuty<\'_>,\n'
         '    facts: &mut StateFacts, identity: &DeviceCredentials, min_suite: Suite, checkpoint: &Checkpoint,\n'
         ') -> SetupResult<Option<Hash>> {'),
        ('hub_pair_exchange.rs',
         '            return if successor.encoded() == signed { Ok(staged_head) } else { Err(ADD_UNCONFIRMED) };\n'
         '        }\n'
         '        let head = publish_signed(relay, identity, collection, signed, wrap)?;\n'
         '        if head == staged_head { Ok(staged_head) } else { Err(ADD_UNCONFIRMED) }',
         '            return if successor.encoded() == signed { Ok(Some(staged_head)) } else { Err(ADD_UNCONFIRMED) };\n'
         '        }\n'
         '        let data = relay.request(PairingRequest::Pending)?;\n'
         '        let Some(_attempt) = relay::pending(data).map_err(|_| ADD_UNCONFIRMED)? else { return Ok(None); };\n'
         '        let head = publish_signed(relay, identity, collection, signed, wrap)?;\n'
         '        if head == staged_head { Ok(Some(staged_head)) } else { Err(ADD_UNCONFIRMED) }'),
    ],
    [('core/src/hub_roster_state.rs',
      'Roster::Known(chain) => chain.role == Role::Joining,',
      'Roster::Known(chain) => matches!(chain.role, Role::Staged | Role::Joining),')],
)

# Negative control 3: read the kept successor from SD before asking the Hub.
KEPT_READ_FIRST = (
    'kept successor copied before the Hub check',
    [('hub_pair_exchange.rs',
      '        let mut read_card = false;\n'
      '        match relay.read_roster_page(p256, Some(&checkpoint.head), ADD_UNCONFIRMED)? {',
      '        let _ = load_staged_from_card(io, facts, collection, Some(true), work, relay.reply)\n'
      '            .ok_or(ADD_UNCONFIRMED)?;\n'
      '        let mut read_card = true;\n'
      '        match relay.read_roster_page(p256, Some(&checkpoint.head), ADD_UNCONFIRMED)? {')],
    [],
)

# Negative control 2: revert post-stage copy to claim "Nothing was shared."
COPY_REVERTED = (
    'Nothing was shared',
    [('hub_pair_exchange.rs',
      f'pub(super) const ADD_UNCONFIRMED: &[u8] = b"{ADD_UNCONFIRMED}";',
      'pub(super) const ADD_UNCONFIRMED: &[u8] = b"Not added. Nothing was shared.";')],
    [],
)


# Negative control 4: a successor buffer one device short. A Suite 2 signed
# successor grows ~1,372 B per device (~2,850 B at 2 devices, ~4,220 B at 3,
# ~5,600 B at 4); 4,800 B holds devices 2 and 3 and fails device 4.
SUCCESSOR_SHORT = (
    # Device 4 sent no roster commit, and the main Newt stopped at the build.
    ("add of device 4 did not connect', []", "Hub Setup: Sync couldn't be set up."),
    [('hub_add.rs',
      'let signed = signed_successor(added.body, &signature, signed_out).map_err(|_| NOT_READY)?;',
      'let signed = signed_successor(added.body, &signature, &mut signed_out[..4800]).map_err(|_| NOT_READY)?;')],
    [],
)

def read_text(directory, name):
    path = directory / name
    return path.read_text() if path.exists() else ''


def decode_cbor(data, pos=0):
    """Minimal definite-length CBOR decoder returning (value, next_pos)."""
    head = data[pos]
    major, ai = head >> 5, head & 0x1f
    pos += 1
    if ai < 24:
        val = ai
    elif ai == 24:
        val, pos = data[pos], pos + 1
    elif ai == 25:
        val, pos = struct.unpack_from('>H', data, pos)[0], pos + 2
    elif ai == 26:
        val, pos = struct.unpack_from('>I', data, pos)[0], pos + 4
    elif ai == 27:
        val, pos = struct.unpack_from('>Q', data, pos)[0], pos + 8
    else:
        raise ValueError(f'unsupported CBOR additional info {ai}')
    if major == 0:
        return val, pos
    if major == 2:
        return data[pos:pos + val], pos + val
    if major == 3:
        return data[pos:pos + val].decode('utf-8'), pos + val
    if major == 4:
        items = []
        for _ in range(val):
            item, pos = decode_cbor(data, pos)
            items.append(item)
        return items, pos
    if major == 7 and head == 0xf6:
        return None, pos
    raise ValueError(f'unsupported CBOR major {major} head {head:#x}')


def lag_chain(reply):
    """An HTTP /v1/roster/read reply whose [genesis, [successors]] or paginated
    [genesis, [successors], has_more] body lacks its newest successor, as from
    a Hub restored one version back."""
    head, body = reply.split(b'\r\n\r\n', 1)
    assert body[0] in (0x82, 0x83), f'expected [genesis, successors[, has_more]], got {body[0]:#x}'
    paginated = body[0] == 0x83
    _, pos = decode_cbor(body, 1)
    count = body[pos]
    assert 0x81 <= count <= 0x97, f'expected 1..23 successors, got {count:#x}'
    spans, at = [], pos + 1
    for _ in range(count - 0x80):
        _, end = decode_cbor(body, at)
        spans.append((at, end))
        at = end
    tail = b'\x00' if paginated else b''
    lagged = body[:pos] + bytes([count - 1]) + body[pos + 1:spans[-1][0]] + tail
    lines = [line for line in head.split(b'\r\n') if not line.lower().startswith(b'content-length:')]
    return b'\r\n'.join([*lines, b'Content-Length: %d' % len(lagged)]) + b'\r\n\r\n' + lagged


def extract_commit_payload(body):
    """Return (raw canonical [signed_successor, wraps] bytes, roster_version)
    from a signed /v1/roster/commit request body."""
    assert body[0] == 0x84, f'expected 4-element signed request, got {body[0]:#x}'
    _, pos = decode_cbor(body, 1)      # grant
    _, pos = decode_cbor(body, pos)    # challenge
    start = pos
    req, end = decode_cbor(body, pos)  # [signed_successor, [wraps...]]
    # signed_successor = [tag, signed_body, sig]; signed_body = [tag, core, ...];
    # core = [tag, ver, suite, collection, parent, kind, version, epoch, ...].
    version = req[0][1][1][6]
    return body[start:end], version


def signed_successor(payload):
    """The encoded signed successor of a [signed_successor, wraps] commit payload."""
    assert payload[0] == 0x82, f'expected [signed_successor, wraps], got {payload[0]:#x}'
    _, end = decode_cbor(payload, 1)
    return payload[1:end]


class EdgeFaults:
    def __init__(self):
        self.lock = Lock()
        self.drop_commit = False
        self.drop_commit_reply_once = False
        self.drop_status = False
        self.break_403_poll = False
        self.refuse_roster_reads = 0
        self.lag_roster_read = False
        self.refuse_open = False
        # Seconds each relay call waits. The host preview polls the relay as fast
        # as the loop runs; this keeps a long series of adds inside the Hub's
        # per-grant challenge rate, as a Newt's real poll interval does.
        self.relay_pace = 0.0
        self.commits = []
        self.events = []

    def clear_events(self):
        with self.lock:
            self.events.clear()


@contextmanager
def local_hub(server, directory, faults, after_reply=None):
    with hub_loopback_fixture.local_hub(server, directory) as (port, invite, db):
        def expire_pending_join():
            with sqlite3.connect(db) as conn:
                conn.execute('UPDATE pending_join SET expires = 1')
                conn.execute('UPDATE relays SET expires = 1')
                conn.execute('UPDATE grants SET expires = 1 WHERE expires IS NOT NULL')

        def device_grant_count():
            with sqlite3.connect(db) as conn:
                return conn.execute('SELECT COUNT(*) FROM grants WHERE expires IS NULL').fetchone()[0]

        with intercepting_relay(port, directory / 'ca.pem', faults, after_reply) as relay_port:
            yield relay_port, invite, expire_pending_join, device_grant_count


@contextmanager
def intercepting_relay(port, ca, faults, after_reply=None, host=HOST):
    """HTTP/1.1 <-> TLS proxy with controllable hostile-edge faults."""
    context = ssl.create_default_context(cafile=ca)
    context.maximum_version = ssl.TLSVersion.TLSv1_2

    class Pipe(socketserver.BaseRequestHandler):
        def handle(self):
            self.request.settimeout(5)
            with socket.create_connection(('127.0.0.1', port), timeout=5) as raw:
                with context.wrap_socket(raw, server_hostname=host) as upstream:
                    upstream.settimeout(5)
                    while True:
                        req = read_http_request(self.request)
                        if req is None:
                            return
                        raw_req, path, body = req
                        with faults.lock:
                            drop_commit = faults.drop_commit
                            drop_status = faults.drop_status
                            drop_reply = faults.drop_commit_reply_once
                            break_403 = faults.break_403_poll
                            refuse_read = path == '/v1/roster/read' and faults.refuse_roster_reads > 0
                            refuse_open = path == '/v1/pairing/open' and faults.refuse_open
                            pace = faults.relay_pace if path == '/v1/pairing/relay' else 0.0
                            lag = path == '/v1/roster/read' and not refuse_read and faults.lag_roster_read
                            if refuse_read:
                                faults.refuse_roster_reads -= 1
                            if lag:
                                faults.lag_roster_read = False
                            if path == '/v1/roster/commit':
                                faults.commits.append(extract_commit_payload(body))
                        if refuse_read or refuse_open:
                            # As a Hub that lacks the head, or one that cannot open a code now.
                            status = 403 if refuse_read else 503
                            with faults.lock:
                                faults.events.append((path, status))
                            self.request.sendall(f'HTTP/1.1 {status} Refused\r\nContent-Length: 0\r\n\r\n'.encode())
                            continue
                        if path == '/v1/roster/commit' and drop_commit:
                            with faults.lock:
                                faults.events.append((path, 'dropped'))
                            return
                        if path == '/v1/mutation/status' and (drop_commit or drop_status):
                            with faults.lock:
                                faults.events.append((path, 'dropped'))
                            return
                        time.sleep(pace)
                        upstream.sendall(raw_req)
                        reply, status = read_http_response(upstream)
                        with faults.lock:
                            faults.events.append((path, status))
                        if not reply:
                            return
                        if path == '/v1/roster/commit' and drop_reply:
                            with faults.lock:
                                faults.drop_commit_reply_once = False
                            return
                        if lag and status == 200:
                            reply = lag_chain(reply)
                        if path in ('/v1/challenge', '/v1/roster/read') and status == 403 and break_403:
                            self.request.sendall(
                                b'HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n'
                            )
                            return
                        if after_reply is not None:
                            reply = after_reply(path, body, reply, status)
                            if reply is None:
                                return
                        self.request.sendall(reply)

    with socketserver.ThreadingTCPServer(('127.0.0.1', 0), Pipe) as proxy:
        thread = Thread(target=proxy.serve_forever, kwargs={'poll_interval': 0.02})
        thread.start()
        try:
            yield proxy.server_address[1]
        finally:
            proxy.shutdown()
            thread.join()


def setup_world(binary, directory, port, seed):
    directory.mkdir()
    preview_driver.world(binary, directory, preview_driver.parse(['--update', 'check-latest']))
    rust_preview.run(binary, directory, [1, 1, 3, 0])
    folder = directory / 'card/Newt/Update'
    image = update_fixtures.newt_image(update_fixtures.OLDER)
    (folder / 'newt.bin').write_bytes(image)
    (folder / 'newt.manifest').write_bytes(update_fixtures.manifest(update_fixtures.OLDER, image))
    setup = directory / 'card/Newt/Sync/newt-sync.txt'
    setup.parent.mkdir(exist_ok=True)
    preview_driver.write_conf(directory, {
        'hub.reply': 'accepted', 'hub.port': port, 'hub.radio_seed': seed,
        'idle.settle_ms': 610_001,
        # A Newt may wait idle in the relay before the comparison. Its first
        # scripted press waits out a long settle so it lands on the comparison
        # (whose paint restarts the settle), well inside the 600 s deadline.
        'press.settle_ms': 120_000, 'script.next-press-after': 1, 'script.next-press-ms': 4_000,
    })
    return setup


def hub_boot(binary, directory, request, keys=()):
    for name in ('serial.log', 'hub-requests.txt'):
        (directory / name).unlink(missing_ok=True)
    request_boot(directory, request)
    reason, rest = rust_preview.boot(binary, directory, keys, 'software')
    assert reason == 'restart' and not rest, (reason, rest, read_text(directory, 'serial.log'))
    return read_text(directory, 'serial.log'), read_text(directory, 'hub-requests.txt').splitlines()


def wait_for_relay(joiner, future):
    limit = time.monotonic() + 10
    while '/v1/pairing/relay' not in read_text(joiner, 'hub-requests.txt'):
        assert time.monotonic() < limit and not future.done(), (
            'joiner did not reach relay', read_text(joiner, 'serial.log'))
        time.sleep(0.005)


def hostile_edge_drop_and_replay(binary, server, scratch):
    """H1 regression: hostile edge drops S1 commit + status and keeps S1.
    Pending join expires. Main must never discard S1, never say 'Nothing was
    shared', and never sign a second v+1. Once the edge stops dropping, the
    exact resent S1 lands on the honest Hub without activating joiner1, and
    joiner2 enrolls cleanly at v+2."""
    faults = EdgeFaults()

    # Drop a Stats reply once for each Add outcome. Subsequent Syncs work.
    missing = {3: '/v1/record/read', 4: '/v1/record/cas'}

    def lose_stats(path, body, reply, status):
        attempt = len(faults.commits)
        if missing.get(attempt) == path:
            del missing[attempt]
            return None
        return reply

    with local_hub(server, scratch, faults, lose_stats) as (port, invite, expire_pending_join, device_grants):
        main = scratch / 'main'
        setup_main = setup_world(binary, main, port, 0x5a)
        invite(setup_main)
        log, reqs = hub_boot(binary, main, SETUP)
        assert reqs == ['/v1/setup/first', *STATS_WRITE] and 'Hub Setup: Sync is on.' in log, (reqs, log)
        assert device_grants() == 1

        # 1. Pair joiner1 while the hostile edge drops /v1/roster/commit + status.
        joiner1 = scratch / 'joiner1'
        setup_j1 = setup_world(binary, joiner1, port, 0xab)
        invite(setup_j1)
        faults.drop_commit = True
        with ThreadPoolExecutor(max_workers=2) as pool:
            j1_future = pool.submit(hub_boot, binary, joiner1, SETUP, SAME)
            wait_for_relay(joiner1, j1_future)
            main_log, _ = hub_boot(binary, main, SETUP, SAME)
            # Break joiner1's 403 poll loop cleanly once main has returned.
            with faults.lock:
                faults.break_403_poll = True
            j1_future.result()
        with faults.lock:
            faults.break_403_poll = False
        assert 'Nothing was shared' not in main_log, f'wrong post-stage copy: {main_log}'
        assert f'Hub Setup: {ADD_UNCONFIRMED}' in main_log, main_log
        assert len(faults.commits) == 1, faults.commits
        s1_bytes, s1_version = faults.commits[0]
        assert s1_version == 1, s1_version

        # 2. Expire joiner1's pending join on the honest Hub (10 minutes pass).
        expire_pending_join()

        # 3. Re-run Add a Newt while the hostile edge STILL drops commit + status.
        #    Main must NOT query /v1/pairing/pending, must NOT discard S1, and
        #    must resend the exact same S1 bytes.
        faults.clear_events()
        retry_log, retry_reqs = hub_boot(binary, main, SETUP)
        discarded = "Couldn't complete pairing. Try again." in retry_log or '/v1/pairing/pending' in retry_reqs
        if not discarded:
            assert f'Hub Setup: {ADD_UNCONFIRMED}' in retry_log, retry_log
            assert len(faults.commits) == 2, faults.commits
            assert faults.commits[1] == (s1_bytes, 1), 'retry signed a different v+1'

        # 4. Now a second joiner (joiner2) redeems a fresh invite while S1 is
        #    still staged and the edge stops dropping. Main must STILL land S1
        #    first (at v+1) rather than pairing joiner2 at v+1!
        joiner2 = scratch / 'joiner2'
        setup_j2 = setup_world(binary, joiner2, port, 0xcd)
        invite(setup_j2)
        faults.drop_commit = False
        with ThreadPoolExecutor(max_workers=2) as pool:
            if discarded:
                # Re-running Add with joiner2 proves the pre-fix firmware
                # equivocates by signing a second distinct S2 at v+1!
                j2_future = pool.submit(hub_boot, binary, joiner2, SETUP, SAME)
                wait_for_relay(joiner2, j2_future)
                hub_boot(binary, main, SETUP, SAME)
                j2_future.result()
                s2_bytes, s2_version = faults.commits[-1]
                # Equivocation is a second signed successor, not a different wrap.
                assert s2_version == 1 and signed_successor(s2_bytes) != signed_successor(s1_bytes), \
                    (s2_version, len(s2_bytes))
                raise AssertionError(
                    f'H1 reintroduced: main signed a second distinct v+1 '
                    f'(S1={len(s1_bytes)}B, S2={len(s2_bytes)}B, retry_reqs={retry_reqs})'
                )

            # First Add a Newt lands staged S1 (at v+1) without activating
            # joiner1, while joiner2 waits in the relay and never chooses Same.
            j2_future = pool.submit(hub_boot, binary, joiner2, SETUP)
            wait_for_relay(joiner2, j2_future)
            land_log, land_reqs = hub_boot(binary, main, SETUP)
            j2_log, _ = j2_future.result()
        assert RECOVERED + " Stats couldn't be confirmed." in land_log, (land_reqs, land_log)
        assert CONNECTED not in j2_log, j2_log
        assert len(faults.commits) == 3, faults.commits
        assert faults.commits[2] == (s1_bytes, 1), 'landed commit was not exact S1'
        assert device_grants() == 1, 'expired joiner1 must not get a device grant'

        # Verify joiner1's grant is still refused (403) by the honest Hub.
        faults.clear_events()
        with faults.lock:
            faults.break_403_poll = True
        j1_retry_log, _ = hub_boot(binary, joiner1, SETUP)
        with faults.lock:
            faults.break_403_poll = False
        assert ('/v1/challenge', 403) in faults.events, faults.events
        assert CONNECTED not in j1_retry_log, j1_retry_log

        # Second Add a Newt pairs a fresh joiner3 cleanly at v+2. joiner2's
        # relay deadline passed while main landed S1; its pending join expires.
        expire_pending_join()
        joiner3 = scratch / 'joiner3'
        invite(setup_world(binary, joiner3, port, 0xce))
        with ThreadPoolExecutor(max_workers=2) as pool:
            j3_future = pool.submit(hub_boot, binary, joiner3, SETUP, SAME)
            wait_for_relay(joiner3, j3_future)
            main2_log, main2_reqs = hub_boot(binary, main, SETUP, SAME)
            j3_log, j3_reqs = j3_future.result()
        assert not missing, missing
        assert "Hub Setup: Your Newts are connected. Stats couldn't be confirmed." in main2_log, (main2_reqs, main2_log)
        assert CONNECTED in j3_log, (j3_reqs, j3_log)
        assert len(faults.commits) == 4, faults.commits
        s2_bytes, s2_version = faults.commits[3]
        assert s2_version == 2 and s2_bytes != s1_bytes, (s2_version, len(s2_bytes))
        assert device_grants() == 2

        # Both main and joiner3 sync cleanly (no freeze).
        for label, device in (('main', main), ('joiner3', joiner3)):
            sync_log, _ = hub_boot(binary, device, SYNC)
            assert 'Newt Hub sync: Ok(Desk(Done(Current)))' in sync_log, (label, sync_log)


def honest_hub_expired_join_and_lost_reply(binary, server, scratch):
    """Honest Hub: S1 commit is dropped, pending join expires, then the next
    retry lands S1 on the Hub but its reply + status are dropped. A following
    Add a Newt confirms S1 from /v1/roster/read and adopts it cleanly."""
    faults = EdgeFaults()
    with local_hub(server, scratch, faults) as (port, invite, expire_pending_join, device_grants):
        main = scratch / 'main'
        setup_main = setup_world(binary, main, port, 0x31)
        invite(setup_main)
        log, _ = hub_boot(binary, main, SETUP)
        assert 'Hub Setup: Sync is on.' in log, log

        joiner1 = scratch / 'joiner1'
        setup_j1 = setup_world(binary, joiner1, port, 0x42)
        invite(setup_j1)
        faults.drop_commit = True
        with ThreadPoolExecutor(max_workers=2) as pool:
            j1_future = pool.submit(hub_boot, binary, joiner1, SETUP, SAME)
            wait_for_relay(joiner1, j1_future)
            main_log, _ = hub_boot(binary, main, SETUP, SAME)
            with faults.lock:
                faults.break_403_poll = True
            j1_future.result()
        with faults.lock:
            faults.break_403_poll = False
        assert f'Hub Setup: {ADD_UNCONFIRMED}' in main_log, main_log
        s1 = faults.commits[0]

        expire_pending_join()

        # Retry lands S1 post-expiry on the Hub, but proxy drops both reply and status.
        faults.drop_commit = False
        faults.drop_commit_reply_once = True
        faults.drop_status = True
        lost_log, _ = hub_boot(binary, main, SETUP)
        assert f'Hub Setup: {ADD_UNCONFIRMED}' in lost_log, lost_log
        assert faults.commits[-1] == s1

        # Next Add a Newt reads S1 from /v1/roster/read and adopts it without
        # needing another commit or activating joiner1.
        faults.drop_status = False
        confirm_log, confirm_reqs = hub_boot(binary, main, SETUP)
        assert RECOVERED in confirm_log, (confirm_reqs, confirm_log)
        assert '/v1/roster/read' in confirm_reqs and '/v1/roster/commit' not in confirm_reqs, confirm_reqs
        assert device_grants() == 1
        sync_log, _ = hub_boot(binary, main, SYNC)
        assert 'Newt Hub sync: Ok(Desk(Done(Current)))' in sync_log, sync_log


def kept_check_copies_nothing_until_403(binary, server, scratch):
    """After a clean add, the next Add a Newt asks the Hub for the kept head
    before copying the kept successor and wrap (3,803 B) to the heap. Only a
    403 (a Hub that lacks it) copies them, to re-send the exact add."""
    faults = EdgeFaults()
    with local_hub(server, scratch, faults) as (port, invite, _, device_grants):
        main = scratch / 'main'
        invite(setup_world(binary, main, port, 0x5a))
        log, _ = hub_boot(binary, main, SETUP)
        assert 'Hub Setup: Sync is on.' in log, log

        joiner = scratch / 'joiner'
        invite(setup_world(binary, joiner, port, 0xcd))
        with ThreadPoolExecutor(max_workers=2) as pool:
            joined = pool.submit(hub_boot, binary, joiner, SETUP, SAME)
            wait_for_relay(joiner, joined)
            added_log, _ = hub_boot(binary, main, SETUP, SAME)
            joined_log, _ = joined.result()
        assert CONNECTED in added_log and CONNECTED in joined_log, (added_log, joined_log)
        assert device_grants() == 2

        # The Hub has the kept head: one check, nothing read. The refused open ends the add.
        faults.refuse_open = True
        faults.clear_events()
        log, _ = hub_boot(binary, main, SETUP)
        assert 'Hub add: kept read' not in log, 'kept successor copied before the Hub check'
        assert 'Hub add: kept check Ok(false)' in log, log
        assert ('/v1/pairing/open', 503) in faults.events, faults.events

        # A 403 (as from a Hub without the kept head) reads the successor from
        # SD only then; the chain walk finds the head already on the Hub.
        faults.refuse_roster_reads = 1
        faults.clear_events()
        log, _ = hub_boot(binary, main, SETUP)
        checks = [line for line in log.splitlines() if line.startswith('Hub add: kept')]
        assert checks == ['Hub add: kept read', 'Hub add: kept check Ok(true)'], log
        reads = [event for event in faults.events if event[0] == '/v1/roster/read']
        assert reads == [('/v1/roster/read', 403), ('/v1/roster/read', 200)], faults.events

        # A Hub one version behind (initial check refused, chain without the kept
        # head): the Newt re-sends the exact saved add, and the Hub confirms it.
        kept_add = faults.commits[-1]
        faults.refuse_roster_reads = 1
        faults.lag_roster_read = True
        faults.clear_events()
        log, _ = hub_boot(binary, main, SETUP)
        checks = [line for line in log.splitlines() if line.startswith('Hub add: kept')]
        assert checks == ['Hub add: kept read', 'Hub add: kept check Ok(true)'], log
        assert ('/v1/roster/commit', 200) in faults.events, faults.events
        assert faults.commits[-1] == kept_add, 'the re-sent add is not the exact saved one'
        assert device_grants() == 2


def five_sequential_adds(binary, server, scratch):
    """Main adds five fresh Newts one after another: the roster grows from one
    device to six, and every add reaches its commit."""
    faults = EdgeFaults()
    faults.relay_pace = 0.05
    with local_hub(server, scratch, faults) as (port, invite, _, device_grants):
        main = scratch / 'main'
        # The preview radio draws seed + 7i + count, so nearby seeds repeat keys.
        invite(setup_world(binary, main, port, 0x10))
        log, _ = hub_boot(binary, main, SETUP)
        assert 'Hub Setup: Sync is on.' in log, log
        for peer in range(2, 7):
            joiner = scratch / f'joiner{peer}'
            invite(setup_world(binary, joiner, port, 0x10 + 41 * (peer - 1)))
            with ThreadPoolExecutor(max_workers=2) as pool:
                joined = pool.submit(hub_boot, binary, joiner, SETUP, SAME)
                wait_for_relay(joiner, joined)
                added_log, _ = hub_boot(binary, main, SETUP, SAME)
                joined_log, _ = joined.result()
            assert CONNECTED in added_log and CONNECTED in joined_log, (
                f'add of device {peer} did not connect', faults.commits[peer - 1:], added_log, joined_log)
            assert device_grants() == peer, (peer, device_grants())


@contextmanager
def paired_main(binary, server, scratch, joiners=1):
    """A main Newt that added `joiners` Newts on a local Hub: (main, faults)."""
    faults = EdgeFaults()
    faults.relay_pace = 0.05
    with local_hub(server, scratch, faults) as (port, invite, _, _):
        main = scratch / 'main'
        invite(setup_world(binary, main, port, 0x5a))
        log, _ = hub_boot(binary, main, SETUP)
        assert 'Hub Setup: Sync is on.' in log, log
        for seed in (0xcd, 0xac)[:joiners]:
            joiner = scratch / f'joiner-{seed:x}'
            invite(setup_world(binary, joiner, port, seed))
            with ThreadPoolExecutor(max_workers=2) as pool:
                pending = pool.submit(hub_boot, binary, joiner, SETUP, SAME)
                wait_for_relay(joiner, pending)
                added, paths = hub_boot(binary, main, SETUP, SAME)
                assert paths[-len(STATS_WRITE):] == STATS_WRITE, paths
                joined, _ = pending.result()
            assert CONNECTED in added and CONNECTED in joined, (added, joined)
        preview_driver.write_conf(main, {'idle.settle_ms': 610_001})
        yield main, faults


def interrupted_removal(main):
    """Remove the only other Newt, losing the cleanup after the durable epoch
    save: the journal keeps an adopted removal. Returns the journal."""
    journal = main / 'card/Newt/State/newt-hub.nhc'
    interrupted_boot = rust_preview.control([
        *OBSERVERS,
        ('hub_cutover.rs', '        || !state.cutover_finished(&mut ui.bus.board)\n',
         '        || true\n'),
    ], optimize=False)
    confirm = preview_driver.CONFIRM
    interrupted, requests = hub_boot(interrupted_boot, main, REMOVE, (confirm, confirm))
    assert '/v1/cutover/commit' in requests and journal.is_file(), (requests, interrupted)
    return journal


def removal_cleanup_ends_retry(binary, server, scratch):
    with paired_main(binary, server, scratch) as (main, faults):
        journal = interrupted_removal(main)
        faults.clear_events()
        (main / 'serial.log').unlink()
        reason, remaining = rust_preview.boot(binary, main, (preview_driver.CONFIRM,), 'software')
        log = read_text(main, 'serial.log')
        assert (reason, remaining) == ('restart', []), log
        assert CUTOVER_CLEANED in log, f'cleanup did not end with a neutral result: {log}'
        assert 'Newt removed.' not in log and 'No Newt removed.' not in log, log
        assert pending(main) == SETTINGS_RETURN, ('Done after the cleanup did not open Settings', pending(main))
        assert not journal.exists() and not faults.events, faults.events


def fresh_removal_cleans_up_and_opens_the_list(binary, server, scratch):
    """Remove a Newt over a removal this Newt already adopted cleans it up
    offline and goes on to the list, which has no other Newt left."""
    with paired_main(binary, server, scratch) as (main, faults):
        journal = interrupted_removal(main)
        faults.clear_events()
        log, _ = hub_boot(binary, main, REMOVE)
        assert NO_OTHERS in log and CUTOVER_CLEANED not in log, f'a fresh removal stopped at the cleanup: {log}'
        assert not journal.exists() and not faults.events, faults.events


def done_after_removal_opens_the_list(binary, server, scratch):
    """Done after "Newt removed." opens Remove a Newt again; Back leaves for Home."""
    confirm = preview_driver.CONFIRM
    with paired_main(binary, server, scratch, joiners=2) as (main, _):
        for done, again in ((preview_driver.BACK, None), (confirm, REMOVE)):
            log, paths = hub_boot(binary, main, REMOVE, (confirm, confirm, done))
            assert paths[-4:] == STATS_WRITE[-4:], ("missing removal renewal", paths)
            assert 'Hub Setup: Newt removed.' in log, log
            assert pending(main) == again, (
                'Back reopened Remove a Newt' if again is None else 'Done did not reopen Remove a Newt', pending(main))
        # The reopened list is empty: Done on that failure leaves for Settings.
        (main / 'serial.log').unlink()
        reason, remaining = rust_preview.boot(binary, main, (confirm,), 'software')
        log = read_text(main, 'serial.log')
        assert (reason, remaining) == ('restart', []) and NO_OTHERS in log, f'Done did not reopen Remove a Newt: {log}'
        assert pending(main) == SETTINGS_RETURN, ('Done after a failure did not open Settings', pending(main))


def fresh_cleanup_leaves_room_to_remove(binary, server, scratch):
    """A fresh Remove a Newt cleans up an adopted removal and still has the
    passes to remove another Newt in the same open."""
    confirm = preview_driver.CONFIRM
    with paired_main(binary, server, scratch, joiners=2) as (main, _):
        journal = interrupted_removal(main)
        log, _ = hub_boot(binary, main, REMOVE, (confirm, confirm))
        assert 'Hub Setup: Newt removed.' in log and CUTOVER_CLEANED not in log, (
            f'a fresh cleanup did not leave room to remove: {log}')
        assert not journal.exists(), 'the removal left its journal'


def first_sync_offers_other_newts_chapter(binary, server, scratch):
    faults = EdgeFaults()
    faults.relay_pace = 0.05
    with local_hub(server, scratch, faults) as (port, invite, _, device_grants):
        main, joiner = scratch / "main", scratch / "joiner"
        invite(setup_world(binary, main, port, 0x10))
        log, _ = hub_boot(binary, main, SETUP)
        assert "Hub Setup: Sync is on." in log, log
        invite(setup_world(binary, joiner, port, 0x39))
        with ThreadPoolExecutor(max_workers=2) as pool:
            joined = pool.submit(hub_boot, binary, joiner, SETUP, SAME)
            wait_for_relay(joiner, joined)
            main_log, _ = hub_boot(binary, main, SETUP, SAME)
            joiner_log, _ = joined.result()
        assert CONNECTED in main_log and CONNECTED in joiner_log and device_grants() == 2

        directory = hub_loopback_fixture.stats_id(scratch / "hub.sqlite")
        book = page_turn_fixtures.build_book("s")
        for world in (main, joiner):
            folder = world / "card/Newt/Books"
            folder.mkdir(exist_ok=True)
            for old_book in folder.glob("*.epub"):
                old_book.unlink()
            (folder / "shared.epub").write_bytes(book)
            (world / "retained.bin").unlink(missing_ok=True)
            preview_driver.fresh(world)
            preview_driver.write_conf(world, {
                "hub.reply": "accepted", "hub.port": port,
                "hub.radio_seed": 0x10 if world == main else 0x39, "idle.settle_ms": 1000,
                "press.settle_ms": 0, "script.next-press-ms": 0,
            })

        confirm, right = preview_driver.CONFIRM, preview_driver.RIGHT
        open_book = (confirm, confirm)
        sync = (confirm, *[right] * 6, confirm)
        # Reach Chapter 5 through Contents, then dwell and turn so the first
        # Sync has a place to send even with no prior Hub mark.
        contents = (confirm, right, confirm, *[preview_driver.LEFT] * 5, *[right] * 4, confirm)
        preview_driver.write_conf(main, {"press.settle_ms": 1600, "script.next-press-ms": 1600})
        faults.clear_events()
        try:
            rust_preview.run(binary, main, (*open_book, *contents, preview_driver.WAIT_MINUTE, right, *sync))
        except RuntimeError as error:
            raise AssertionError(read_text(main, "serial.log")) from error
        target = page(main)
        assert target[1].startswith("spine=4 page=1 "), target
        assert ("/v1/record/cas", 200) in faults.events, faults.events

        def records():
            """In write order: Sync sends the place, the Stats directory, then
            the history summary. The Hub replaces a row on every write."""
            with sqlite3.connect(scratch / "hub.sqlite") as conn:
                return conn.execute("SELECT book, revision, digest, envelope FROM records ORDER BY rowid").fetchall()

        before = records()
        # The Stats directory is at 3 after setup, add and reading.
        assert [(row[0] == directory, row[1]) for row in before] == [(False, 1), (True, 3), (False, 1)]
        faults.clear_events()
        # The first selected-book save can fail before there is any progress
        # record. The explicit Sync press must settle the retry itself.
        preview_driver.write_conf(joiner, {
            "store.refuse": "card-write:/newt-sd/Newt/State/newt-selected",
            "store.refuse.once": 1,
        })
        reason, remaining = rust_preview.boot(binary, joiner, (*open_book, *sync), "power-on")
        assert (reason, remaining) == ("restart", []), (reason, remaining, read_text(joiner, "serial.log"))
        assert "Reader page: spine=0 page=0" in read_text(joiner, "serial.log")
        assert not list((joiner / "card/Newt/State").glob("nh*.nhb")), "Page 1 staged an upload"
        preview_driver.write_conf(joiner, {"store.refuse": ""})
        assert rust_preview.boot(binary, joiner, (), "software") == ("restart", [])
        assert ("/v1/roster/read", 200) in faults.events and ("/v1/record/read", 200) in faults.events, faults.events
        synced = records()
        assert synced[0] == before[0], "the first Sync replaced Chapter 5 with Page 1"
        # The joiner's earlier reading takes a row in each Stats record. It
        # tries no other write.
        assert [row[:2] for row in synced[1:]] == [(before[1][0], 4), (before[2][0], 2)]
        assert [path for path, _ in faults.events].count("/v1/record/cas") == 2, faults.events

        # Give the reading boot time to draw the offer before choosing Go
        # (Previous from the focused Stay here, then Confirm).
        preview_driver.write_conf(joiner, {"press.settle_ms": 1000, "script.next-press-ms": 1000})
        _, returned = rust_preview.run(binary, joiner, (preview_driver.LEFT, confirm), "software")
        assert "Reader page: spine=0 page=0" in returned
        assert "Newt Hub prompt: Done(Some(Ask(" in returned, returned
        assert page(joiner) == target, (page(joiner), target)
        assert records() == synced


# Negative control 5: adopt bytes other than the add the card staged. The
# publish pass frees the heap copy, so commit re-reads the card; adopting
# anything but the published successor must fail the first add.
ADOPT_UNSTAGED = (
    'add of device 2 did not connect',
    [('hub_add.rs',
      'let body = HubWire.successor(&signed[..signed_len]).ok_or(exchange::ADD_UNCONFIRMED)?;',
      'let body_len = HubWire.successor(&signed[..signed_len]).ok_or(exchange::ADD_UNCONFIRMED)?.len();\n'
      '    let (copy, scratch) = scratch.split_first_chunk_mut::<MAX_SUCCESSOR_V2>().ok_or(exchange::ADD_UNCONFIRMED)?;\n'
      '    copy[..body_len].copy_from_slice(HubWire.successor(&signed[..signed_len]).ok_or(exchange::ADD_UNCONFIRMED)?);\n'
      '    copy[body_len - 1] ^= 1;\n'
      '    let body = &copy[..body_len];')],
    [],
)

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('hub_server', type=Path, help='built newt-hub server binary')
    parser.add_argument('--case', action='append', help='run only these cases and their controls')
    args = parser.parse_args()
    server = args.hub_server.resolve(strict=True)
    start = time.monotonic()
    os.environ['NEWT_DEV_BUILD_DATE'] = '2026-12-01'
    hub_preview.use()
    rust_preview.build(build_date='2026-12-01')
    fixed = rust_preview.control(OBSERVERS, optimize=False)

    with tempfile.TemporaryDirectory(prefix='hub-add-', dir=rust_preview.WORK) as directory:
        scratch = Path(directory)
        cases = {
            'hostile_edge_drop_and_replay': hostile_edge_drop_and_replay,
            'honest_hub_expired_join_and_lost_reply': honest_hub_expired_join_and_lost_reply,
            'kept_check_copies_nothing_until_403': kept_check_copies_nothing_until_403,
            'five_sequential_adds': five_sequential_adds,
            'removal_cleanup_ends_retry': removal_cleanup_ends_retry,
            'fresh_removal_cleans_up_and_opens_the_list': fresh_removal_cleans_up_and_opens_the_list,
            'done_after_removal_opens_the_list': done_after_removal_opens_the_list,
            'fresh_cleanup_leaves_room_to_remove': fresh_cleanup_leaves_room_to_remove,
            'first_sync_offers_other_newts_chapter': first_sync_offers_other_newts_chapter,
        }
        chosen = args.case or list(cases)
        for name in chosen:
            world = scratch / name
            world.mkdir()
            cases[name](fixed, server, world)
            print(f'PASS {name}', flush=True)

        controls = [(hostile_edge_drop_and_replay, H1_REINTRODUCED), (hostile_edge_drop_and_replay, COPY_REVERTED),
                    (kept_check_copies_nothing_until_403, KEPT_READ_FIRST),
                    (five_sequential_adds, SUCCESSOR_SHORT), (five_sequential_adds, ADOPT_UNSTAGED)]
        for result, witness in (('Ok(None)', 'cleanup did not end with a neutral result'),
                                ('Ok(Some(copy.done))', 'cleanup did not end with a neutral result'),
                                ('Ok(Some(CLEANED))', 'Done after the cleanup did not open Settings')):
            controls.append((removal_cleanup_ends_retry, (
                witness, [('hub_cutover.rs', 'Err(CLEANED)', result)], [],
            )))
        controls += [
            (done_after_removal_opens_the_list, (
                'missing removal renewal', [],
                [('native-storage/src/hub_stats_pass.rs', 'suite2(room) && ancestor(',
                  'head.epoch == 0 && suite2(room) && ancestor(')])),
            (fresh_removal_cleans_up_and_opens_the_list, (
                'a fresh removal stopped at the cleanup',
                [('hub_cutover.rs', 'if again.is_some() && retry == 0 && ', 'if false && ')], [])),
            (fresh_cleanup_leaves_room_to_remove, (
                'a fresh cleanup did not leave room to remove',
                [('hub_cutover.rs', 'for _ in 0..4 {', 'for _ in 0..3 {')], [])),
            (done_after_removal_opens_the_list, (
                'Done after a failure did not open Settings',
                [('hub_cutover.rs', 'let again = again.filter(|_| result.is_ok());', '')], [])),
            (done_after_removal_opens_the_list, (
                'Done did not reopen Remove a Newt',
                [('hub_bootstrap.rs', 'again.unwrap_or(', 'again.filter(|_| false).unwrap_or(')], [])),
            (done_after_removal_opens_the_list, (
                'Back reopened Remove a Newt',
                [('hub_bootstrap.rs', 'Ok(Some((Action::Back | Action::Sleep, _))) | Err(_) => break,',
                  'Ok(Some((Action::Back | Action::Sleep, _))) | Err(_) => {\n'
                  '                if let Some(again) = again { let _ = crate::update_boot::request(&mut ui.bus.board, again); }\n'
                  '                break;\n'
                  '            }')], [])),
        ]
        for index, (case, (witness, own, deps)) in enumerate(controls):
            if case.__name__ not in chosen:
                continue
            control_bin = rust_preview.control([*OBSERVERS, *own], dependencies=deps, optimize=False)
            world = scratch / f'control-{index}'
            world.mkdir()
            try:
                case(control_bin, server, world)
            except AssertionError as error:
                witnesses = witness if isinstance(witness, tuple) else (witness,)
                assert all(part in str(error) for part in witnesses), f'unexpected failure for control {index}: {error}'
                print(f'PASS control ({witness})', flush=True)
            else:
                raise AssertionError(f'control {index} ({witness}) was not caught')

    print(f'PASS Hub H1 add controls ({time.monotonic() - start:.1f} s)')


if __name__ == '__main__':
    main()
