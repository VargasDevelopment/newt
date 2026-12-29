#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Host-only gate for the private Hub firmware. Pass the pinned newt-hub
server executable, built offline from the Hub checkout the firmware uses."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
from pathlib import Path
import posixpath
import re
import select
import socket
import socketserver
import ssl
import sys
import tempfile
from threading import Thread
import time

from hub_loopback_fixture import HOST, ORIGIN, SETUP, STATS_WRITE, SYNC, local_hub as server_fixture, request_boot
import hub_preview
import preview_driver
import rust_preview

sys.path.insert(0, str(rust_preview.PREVIEW))
import update_fixtures  # noqa: E402

# The existing retained boot record, as written by update_mode_request.rs.
OBSERVERS = [
    ('hub_bootstrap.rs', '    paint(ui, frame, message, true);',
     '    { use core::fmt::Write; let _ = writeln!(ui.bus.log, "Hub Setup: {}", '
     'core::str::from_utf8(message.text()).unwrap_or("invalid")); }\n'
     '    paint(ui, frame, message, true);'),
    ('update_install.rs', '    ) -> Result<InstallIssue, Error> {\n',
     '    ) -> Result<InstallIssue, Error> {\n'
     '        { use core::fmt::Write; let _ = writeln!(ui.bus.log, "install entry"); }\n'),
    ('update_mode.rs', '    if update_runtime::needs_card_offers(request) { scan_offers(ui, view, card_ready); }',
     '''    if update_runtime::needs_card_offers(request) {
        scan_offers(ui, view, card_ready);
        let offers = view.offers.iter().enumerate().filter(|(i, _)|
            newt_device_ui::update::update_choice(view, *i) != newt_device_ui::update::UpdateChoice::None).count();
        let readable = view.offers.iter().filter(|offer| offer.present && offer.readable).count();
        let _ = writeln!(ui.bus.log, "card scan: {readable} readable, {offers} actionable");
    }'''),
]
# The first Setup handler's exit, shared by controls that cross into updater ports.
SETUP_EXIT = '    result_card(ui, view, frame, sdk, events, message, None)\n}\n\npub(crate) fn details('
CONTROLS = [
    ('card-write /newt-sd/Newt/Update/newt.manifest', ('hub_bootstrap_card.rs',
     '        with_card_port(board, &mut self.card, |native| hub_setup::remove_card(native, used))',
     '''        with_card_port(board, &mut self.card, |native| {
            use newt_native_storage::{Native, Open};
            if let Ok(fd) = native.open_cstr(c"/newt-sd/Newt/Update/newt.manifest", Open::ReadWrite) {
                let _ = native.write(fd, b"wrong namespace");
                let _ = native.close(fd);
            }
            hub_setup::remove_card(native, used)
        })''')),
    *((witness, ('hub_bootstrap.rs', SETUP_EXIT, operation + SETUP_EXIT))
      for witness, operation in [
        ('install entry',
         '    let _ = crate::update_install::Installer::new().install(ui, view, frame, events, false);\n'),
        ('HTTP open https___example.com_hub-isolation-control',
         """    let mut clock = HubClock(ui.bus.board.monotonic_clock());
    crate::update_https::with_https(frame, sdk, |http, _| {
        use newt_core::update_online::{Http, HttpHead, URL_BYTES};
        http.limit(1000, &mut clock);
        let _ = http.open(c"https://example.com/hub-isolation-control",
            &mut HttpHead::default(), &mut [0; URL_BYTES], &mut clock);
    });
"""),
        ('write app1',
         """    ui.bus.board.with_image_partitions(false, |parts| {
        let _ = parts.write_app(1, 0, &[0]);
    });
"""),
    ]),
]
MUTATIONS = {'card-write', 'card-truncate', 'card-sync', 'card-mkdir',
             'card-unlink', 'card-rename', 'card-rename-to', 'card-open-write'}
HUB_PATH = re.compile(r'/newt-sd/Newt/(State/(newt-hub\.nh[jrceophm]|nh[0-9a-f]{13}\.nhb)|Sync/newt-sync\.txt)')
DIRECTORIES = {'/newt-sd', '/newt-sd/Newt', '/newt-sd/Newt/State',
               '/newt-sd/Newt/Sync', '/newt-sd/Newt/Update'}
UPDATE_PATH = '/newt-sd/newt/update'


def read(directory, name):
    path = directory / name
    return path.read_text() if path.exists() else ''


def boot(binary, directory, request, keys=()):
    for name in ('serial.log', 'card-trace.txt', 'update-trace.txt', 'hub-requests.txt'):
        (directory / name).unlink(missing_ok=True)
    request_boot(directory, request)
    reason, rest = rust_preview.boot(binary, directory, keys, 'software')
    return reason, rest, read(directory, 'serial.log')


@contextmanager
def local_hub(server, directory):
    with server_fixture(server, directory) as (port, invite, _):
        with relay(port, directory / 'ca.pem') as relay_port:
            yield relay_port, invite


@contextmanager
def relay(port, ca):
    """Carry the fake TLS port's HTTP bytes over the local fixture's TLS."""
    context = ssl.create_default_context(cafile=ca)
    # TLS 1.3 tickets make a TLS socket readable with no HTTP bytes to relay.
    context.maximum_version = ssl.TLSVersion.TLSv1_2

    class Pipe(socketserver.BaseRequestHandler):
        def handle(self):
            with socket.create_connection(('127.0.0.1', port), timeout=2) as raw:
                with context.wrap_socket(raw, server_hostname=HOST) as upstream:
                    while True:
                        pair = {upstream: self.request, self.request: upstream}
                        ready = [upstream] if upstream.pending() else select.select(pair, [], [], 2)[0]
                        if not ready:
                            return
                        for source in ready:
                            if not (data := source.recv(65536)):
                                return
                            pair[source].sendall(data)

    with socketserver.ThreadingTCPServer(('127.0.0.1', 0), Pipe) as proxy:
        thread = Thread(target=proxy.serve_forever, kwargs={'poll_interval': 0.05})
        thread.start()
        try:
            yield proxy.server_address[1]
        finally:
            proxy.shutdown()
            thread.join()


def snapshot(directory):
    return {str(path.relative_to(directory)): path.read_bytes()
            for path in directory.rglob('*') if path.is_file()}


def setup_world(binary, directory, reply, port, seed):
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
        'hub.reply': reply, 'hub.port': port, 'hub.radio_seed': seed,
        'card.trace': '/newt-sd', 'card.trace.calls': 1, 'update.trace': 1,
        'idle.settle_ms': 610_001,
    })
    return setup


def hub_boot(binary, directory, request, keys=()):
    update = directory / 'card/Newt/Update'
    before = snapshot(update), snapshot(directory / 'partitions')
    nvs = directory / 'nvs'
    nvs_before = snapshot(nvs)
    reason, rest, log = boot(binary, directory, request, keys)
    assert 'install entry' not in log, 'install entry during Hub boot'
    assert not read(directory, 'update-trace.txt'), read(directory, 'update-trace.txt')
    trace = read(directory, 'card-trace.txt').splitlines()
    assert 'card-mount /newt-sd/' in trace, trace
    update_calls = []
    for line in trace:
        op, path = line.split(' ', 1)
        if op == 'card-mkdir' and path in DIRECTORIES:
            continue
        target = posixpath.normpath(path).lower()
        if target == UPDATE_PATH or target.startswith(UPDATE_PATH + '/'):
            update_calls.append(line)
        elif op in MUTATIONS:
            assert HUB_PATH.fullmatch(path), f'non-Hub card mutation: {line}'
    assert not update_calls, f"update card activity: {update_calls}"
    assert before == (snapshot(update), snapshot(directory / 'partitions')), 'update or partitions changed'
    after = snapshot(nvs)
    assert all(name.startswith('newt_hub/') or nvs_before.get(name) == after.get(name)
               for name in nvs_before.keys() | after.keys()), 'non-Hub NVS changed'
    assert (reason, rest) == ('restart', []), (reason, rest, log)
    return log, read(directory, 'hub-requests.txt').splitlines()


def case(binary, scratch, server, reply):
    main = scratch / 'main'
    if reply != 'accepted':
        setup = setup_world(binary, main, reply, 1, 0x5a)
        setup.write_text(f'newt-sync 1\nfirst\n{ORIGIN}\nca\n{"42" * 32}\n')
        log, requests = hub_boot(binary, main, SETUP)
        expected = {'rejected': "Setup couldn't be confirmed.", 'oversized': "Couldn't reach Newt Hub."}
        assert f'Hub Setup: {expected[reply]}' in log, log
        assert requests == ['/v1/setup/first'], requests
        assert setup.exists(), f'{reply} reply consumed Setup file'
    else:
        with local_hub(server, scratch) as (port, invite):
            setup = setup_world(binary, main, reply, port, 0x5a)
            invite(setup)
            log, requests = hub_boot(binary, main, SETUP)
            assert requests == ['/v1/setup/first', *STATS_WRITE] and 'Hub Setup: Sync is on.' in log, (requests, log)
            assert not setup.exists(), 'main Newt did not consume its Setup file'
            joiner = scratch / 'joiner'
            setup = setup_world(binary, joiner, reply, port, 0xab)
            invite(setup)
            # Choose Same only after the comparison has drained queued input.
            for device, delay in ((main, 12_000), (joiner, 20_000)):
                preview_driver.write_conf(device, {'script.next-press-ms': delay, 'script.next-press-after': 0})
            with ThreadPoolExecutor(max_workers=2) as pool:
                joined = pool.submit(hub_boot, binary, joiner, SETUP, (4, 1))
                limit = time.monotonic() + 5
                while '/v1/pairing/relay' not in read(joiner, 'hub-requests.txt'):
                    assert time.monotonic() < limit and not joined.done(), 'joiner did not reach the relay'
                    time.sleep(0.005)
                main_log, requests = hub_boot(binary, main, SETUP, (4, 1))
                join_log, joined_requests = joined.result()
            connected = 'Hub Setup: Your Newts are connected. To sync, choose Sync in the reading menu.'
            assert all(connected in log for log in (main_log, join_log)), (main_log, join_log)
            for device in (main, joiner):
                preview_driver.write_conf(device, {'script.next-press-ms': 0})
            assert '/v1/roster/commit' in requests and '/v1/wrap/read' in joined_requests, (requests, joined_requests)
            assert not setup.exists(), 'joiner did not activate'
            log, requests = hub_boot(binary, joiner, SYNC)
            assert '/v1/record/read' in requests and 'Newt Hub sync: Ok(Desk(Done(Current)))' in log, (requests, log)
            cold_scan(binary, joiner)
            for failure, result in [('rejected', 'Refused'), ('oversized', 'Link(Oversize)')]:
                preview_driver.write_conf(joiner, {'hub.reply': failure})
                log, requests = hub_boot(binary, joiner, SYNC)
                assert requests == ['/v1/challenge'] and f'Newt Hub sync: Ok({result})' in log, (requests, log)
            cold_scan(binary, joiner)
    cold_scan(binary, main)


def cold_scan(binary, directory):
    (directory / 'retained.bin').unlink(missing_ok=True)
    (directory / 'update-trace.txt').unlink(missing_ok=True)
    # From a cold Home, open Settings and its Update row. The older sentinel
    # pair is readable, but cannot be installed without an official return.
    _, log = rust_preview.run(binary, directory, [5, 5, 1, *[5] * 6, 1])
    assert 'card scan: 1 readable, 0 actionable' in log and 'install entry' not in log, log
    trace = read(directory, 'update-trace.txt').splitlines()
    assert trace and all(call.startswith('read ') for call in trace), trace


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('hub_server', type=Path)
    args = parser.parse_args()
    server = args.hub_server.resolve(strict=True)
    start = time.monotonic()
    hub_preview.use()
    rust_preview.build(build_date='2026-12-01')
    original = rust_preview.control(OBSERVERS, optimize=False)
    with tempfile.TemporaryDirectory(prefix='isolation-', dir=rust_preview.WORK) as directory:
        scratch = Path(directory)
        for reply in ('accepted', 'rejected', 'oversized'):
            world = scratch / reply
            world.mkdir()
            case(original, world, server, reply)
            print(f'PASS Hub isolation: {reply}', flush=True)
        # Each relink owns its generated firmware copy and fixture.
        with ThreadPoolExecutor(max_workers=2) as pool:
            binaries = list(pool.map(lambda control: rust_preview.control([*OBSERVERS, control[1]], optimize=False),
                                     CONTROLS))
        for index, ((witness, _), binary) in enumerate(zip(CONTROLS, binaries, strict=True)):
            world = scratch / str(index)
            world.mkdir()
            try:
                case(binary, world, server, 'accepted')
            except AssertionError as error:
                assert witness in str(error), error
            else:
                raise AssertionError(f'control missed: {witness}')
            print(f'PASS control: {witness}', flush=True)
    print(f'PASS Hub isolation gate ({time.monotonic() - start:.1f} s)')


if __name__ == '__main__':
    main()
