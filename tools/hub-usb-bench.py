#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Host proof that a DEV Hub image can be set up over DEV USB alone.

The real client (tools/dev-usb.py) drives the real firmware, built for the
host, over a loopback wire and across every restart, against a real newt-hub
server. Nothing presses a button and no device is opened. It replays the bench
failures of Slot 697: the file in the wrong folder, then a saved Newt Hub setup
that a good local file cannot displace. It also asks for a capture in the two
places where the frame may hold a secret; --negative-controls undoes each
protection and requires the check to notice."""
import argparse
import base64
from concurrent.futures import ThreadPoolExecutor
import importlib.util
import json
import os
from pathlib import Path
import shutil
import socket
import tempfile
from threading import Thread
import time
from types import SimpleNamespace

import hub_loopback_fixture
import hub_preview
import preview_driver
import rust_preview

TOOLS = Path(__file__).resolve().parent


def load(name):
    spec = importlib.util.spec_from_file_location(name.replace('-', '_'), TOOLS / f'{name}.py')
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


dev_usb = load('dev-usb')
adds = load('hub-add-controls')

OFFICIAL = dev_usb.OFFICIAL_ORIGIN
PREVIEW_HOST = hub_loopback_fixture.HOST
PREVIEW_OFFICIAL = hub_loopback_fixture.ORIGIN
LOCAL_HOST = '192.168.4.25'
LOCAL = f'https://{LOCAL_HOST}:18443'
WIRE_SECONDS = 20


class Wire(dev_usb.ProtocolClient):
    """One tools/dev-usb.py call. Closing it leaves the wire up, as a boot does."""
    def __init__(self, stream):
        super().__init__(8)
        self.stream = stream

    def read_data(self, remaining):
        self.stream.settimeout(max(0.001, min(0.05, remaining)))
        try:
            data = self.stream.recv(4096)
        except TimeoutError:
            return b''
        if not data:
            raise OSError('The Newt restarted')
        return data

    def write_data(self, data, remaining):
        self.stream.settimeout(remaining)
        self.stream.sendall(data)

    def close(self):
        self.connection['closed'] = True


class Newt:
    """A preview world whose only input is its DEV USB wire."""
    def __init__(self, binary, directory, pictures, kind='power-on'):
        self.binary, self.directory, self.pictures = binary, directory, pictures
        self.ends, self.reports, self.stream = [], [], None
        self.listener = socket.create_server(('127.0.0.1', 0))
        self.listener.settimeout(WIRE_SECONDS)
        preview_driver.write_conf(directory, {'usb.live': self.listener.getsockname()[1], 'idle.settle_ms': 1000})
        self.thread = Thread(target=self.boots, args=(kind,), daemon=True)
        self.thread.start()
        self.connect()

    def boots(self, kind):
        while True:
            reason, _ = rust_preview.boot(self.binary, self.directory, (), kind)
            self.ends.append(reason)
            if reason != 'restart':
                return
            kind = 'software'

    def connect(self):
        if self.stream:
            self.stream.close()
        self.stream, _ = self.listener.accept()

    def close(self):
        self.stream.close()
        self.listener.close()
        self.thread.join(WIRE_SECONDS)
        assert self.ends[-1] == 'idle', self.ends

    def call(self, *presses, mode='live', **options):
        """One client call, reported exactly as the command line prints it."""
        args = SimpleNamespace(**{'mode': mode, 'actions': ['PRESS ' + key for key in presses], 'expect_build': None,
                                  'timeout': 8, 'listen': 0, 'diagnostics': False, 'hub_state': False,
                                  'output': None, **options})
        self.reports.append(dev_usb.run_session(Wire(self.stream), args))
        return self.reports[-1]

    def usb(self, *presses, **options):
        report = self.call(*presses, **options)
        assert 'error' not in report, (presses, report['error'])
        return report

    def leave(self, *presses, boots=1):
        """Presses whose last one restarts, so its completion cannot be reported.
        Sync restarts twice: into its own boot and back to the page."""
        before = len(self.ends)
        report = self.call(*presses)
        assert report.get('error', '').startswith('PRESS completion unknown'), report
        for _ in range(boots):
            self.connect()
        assert self.ends[before:] == ['restart'] * boots, self.ends

    def restart(self, *presses, boots=1):
        self.leave(*presses, boots=boots)
        self.settle()

    def settle(self):
        """Wait for a page that takes a choice and stays. Hub work answers
        ready=0 while Wi-Fi joins and nothing at all while it blocks."""
        limit, last = time.monotonic() + WIRE_SECONDS, None
        while ' ready=1 ' not in (now := self.call().get('status', '')) or now != last:
            assert time.monotonic() < limit, self.reports[-1]
            last = now
            time.sleep(0.4)

    def picture(self, name):
        self.usb(output=self.pictures / name)

    def put(self, folder, file):
        self.usb(mode='put', folder=folder, files=dev_usb.plan([file], None))

    def state(self):
        state = self.usb(hub_state=True)['hub_state']
        hub, card = state['hub'], state['card']
        assert hub['sealed'] == (hub['status'] in dev_usb.CONNECTING), hub
        return hub['status'], card['probe'], card['origin'], card['stray'], state['setup_contact']

    def saved(self):
        """The saved status and origin, which only the Update page can open.
        Asking there contacts nothing."""
        contacted = self.text('hub-opened.txt'), self.text('hub-requests.txt')
        self.usb('next', 'next', 'activate', *['next'] * 6)
        self.restart('activate')
        state = self.usb(hub_state=True)['hub_state']
        expect((state['card'], state['setup_contact']), (None, state['hub']['origin']))
        self.restart('back')
        expect((self.text('hub-opened.txt'), self.text('hub-requests.txt')), contacted)
        return state['hub']['status'], state['hub']['origin']

    def open_sync(self):
        """From Home to Settings, Sync, whose first row has focus."""
        self.usb('next', 'next', 'activate', *['next'] * 10, 'activate')

    def finish(self):
        """Done on a result opens Settings; Back from there is Home."""
        self.restart('activate')
        assert ' screen=0 ' in self.usb('back')['status']

    def text(self, name):
        path = self.directory / name
        return path.read_text(errors='replace') if path.exists() else ''


def expect(found, wanted):
    assert found == wanted, f'found {found}, wanted {wanted}'


def plug_in(binary, world, relay, leaf, seed, pictures):
    """A set-up Newt with saved Wi-Fi, whose network reaches only the local Hub."""
    adds.setup_world(binary, world, relay, seed).parent.rmdir()  # The bench makes the folder over USB.
    (world / 'hub-leaf.der').write_bytes(leaf)
    preview_driver.write_conf(world, {
        'hub.local': LOCAL.removeprefix('https://'), 'hub.reply': 'accepted', 'hub.port': relay, 'hub.radio_seed': seed})
    for name in ('hub-opened.txt', 'hub-requests.txt', 'serial.log'):
        (world / name).unlink(missing_ok=True)
    return Newt(binary, world, pictures)


def sealing_keys(newt):
    keys = [path.read_bytes() for path in (newt.directory / 'nvs').rglob('*')
            if path.is_file() and 'hub' in path.relative_to(newt.directory).as_posix()]
    assert keys, 'the sealing key was not found'
    return keys


def disclosed(newt, private):
    """Whether the wire or a client report carried any of these private values."""
    said = (newt.directory / 'serial.log').read_bytes() + json.dumps(newt.reports).encode()
    return any(form in said for value in private
               for form in (value, value.hex().encode(), value.hex().upper().encode(), base64.b64encode(value)))


def prove(binary, server, scratch, pictures):
    world, hub, invites = scratch / 'main', scratch / 'hub', scratch / 'invites'
    hub.mkdir()
    invites.mkdir()
    file = invites / 'newt-sync.txt'
    faults = adds.EdgeFaults()
    with (hub_loopback_fixture.local_hub(server, hub, LOCAL_HOST, LOCAL) as (port, invite, _),
          adds.intercepting_relay(port, hub / 'ca.pem', faults, host=LOCAL_HOST) as relay):
        leaf = hub_loopback_fixture.leaf_key(hub, LOCAL_HOST)
        private = []

        def new_invite():
            invite(file)
            private.extend(bytes.fromhex(line) for line in file.read_text().splitlines()[3:5])

        new_invite()
        newt = plug_in(binary, world, relay, leaf, 0x5a, pictures)

        # Slot 697's second failure: the file in Sync/, not in Newt/Sync/.
        newt.put('Sync', file)
        expect(newt.state(), ('off', 'missing', None, 'yes', OFFICIAL))
        print('PASS a file in the wrong folder reads as missing, with a stray copy', flush=True)

        newt.open_sync()
        newt.picture('1-sync-page')
        newt.restart('activate')
        newt.picture('2-newt-hub-unreachable')
        expect(set(newt.text('hub-opened.txt').split()), {f'{PREVIEW_HOST}:443'})
        newt.finish()

        # Its third failure: that try was saved, and a good local file cannot displace it.
        newt.put('Newt/Sync', file)
        expect(newt.state(), ('bootstrap', 'ok', LOCAL, 'yes', None))
        expect(newt.saved(), ('bootstrap', PREVIEW_OFFICIAL))
        newt.open_sync()
        newt.restart('activate')
        expect(set(newt.text('hub-opened.txt').split()), {f'{PREVIEW_HOST}:443'})
        expect(faults.events, [])
        assert 'Newt Hub setup: status=bootstrap card=ok\n' in newt.text('serial.log')
        assert f'Newt Hub setup: contact={PREVIEW_OFFICIAL} file=other\n' in newt.text('serial.log')
        newt.finish()
        print('PASS a saved Newt Hub setup shows over a valid local file, and Set up still contacts only Newt Hub', flush=True)

        newt.open_sync()
        newt.usb('next', 'next', 'activate')
        newt.picture('3-forget')
        newt.restart('activate')
        newt.picture('4-forgotten')
        newt.finish()
        expect(newt.state(), ('off', 'ok', LOCAL, 'yes', LOCAL))
        expect(faults.events, [])
        print('PASS Forget, Done: off, and the next Set up would reach the local Hub', flush=True)

        newt.open_sync()
        newt.restart('activate')
        newt.picture('5-set-up')
        expect(faults.events[0], ('/v1/setup/first', 200))
        assert all(status == 200 for _, status in faults.events), faults.events
        assert f'Newt Hub setup: contact={LOCAL} file=same\n' in newt.text('serial.log')
        newt.finish()
        expect(newt.state(), ('active', 'missing', None, 'yes', None))
        expect(newt.saved(), ('active', LOCAL))
        print(f'PASS Set up reached the local Hub: {len(faults.events)} requests, all 200', flush=True)

        faults.clear_events()
        new_invite()
        other = plug_in(binary, scratch / 'other', relay, leaf, 0xab, pictures)
        other.put('Newt/Sync', file)
        other.open_sync()
        with ThreadPoolExecutor(max_workers=2) as pool:
            joining = pool.submit(other.restart, 'activate')
            newt.open_sync()
            newt.picture('6-main-sync-page')
            newt.restart('activate')
            joining.result()
            newt.picture('7-compare')
            other.picture('7-compare-other')
            for one in (newt, other):
                one.usb('previous')
            # Each Newt then waits online for the other's choice, so press both
            # at once. The press may complete only after that wait.
            list(pool.map(lambda one: one.call('activate'), (newt, other)))
            newt.settle()
            other.settle()
        newt.picture('8-added')
        other.picture('8-connected')
        for one in (newt, other):
            one.finish()
            expect(one.saved(), ('active', LOCAL))
        assert ('/v1/roster/commit', 200) in faults.events, faults.events
        print('PASS Add another Newt: both Newts compared, chose Same and connected over USB', flush=True)

        faults.clear_events()
        newt.usb('previous', 'previous', 'activate', 'activate', 'next')
        newt.picture('9-book')
        newt.usb('activate', *['next'] * 6)
        newt.picture('10-reading-menu')
        newt.restart('activate', boots=2)
        newt.picture('11-synced')
        assert ('/v1/record/cas', 200) in faults.events, faults.events
        assert all(status == 200 for _, status in faults.events), faults.events
        assert 'Newt Hub boot: status active\n' in newt.text('serial.log')
        expect((pictures / '11-synced.pbm').read_bytes(), (pictures / '9-book.pbm').read_bytes())
        print(f'PASS Sync from the reading menu: {len(faults.events)} requests, all 200, back on the same page', flush=True)

        newt.close()
        other.close()
        private += sealing_keys(newt) + sealing_keys(other)
        assert not disclosed(newt, private) and not disclosed(other, private), 'a private value was disclosed'
        print('PASS no invite, server key or sealing key in any wire byte or report', flush=True)


# A Hub boot that opens on the Recovery Backup code instead of its own work.
BACKUP_PAGE = [
    ('hub_upgrade.rs', '#[inline(never)]\nfn enter_paper_code(', '#[inline(never)]\npub(crate) fn enter_paper_code('),
    ('hub_bootstrap.rs', '    let status = state.hub_status(&mut ui.bus.board);\n    let main', '''\
    if ui.generation() < u32::MAX {
        let _ = upgrade::enter_paper_code(ui, view, frame, events, exchange::CANCELLED);
        update_mode::leave(ui, view, Some(frame), sdk, events, "Newt");
    }
    let status = state.hub_status(&mut ui.bus.board);
    let main'''),
]
JOIN_PAGE = ('hub_bootstrap.rs', 'parts.joining = true;', 'parts.joining = false;')
BACKUP_SHOWN = ('hub_upgrade.rs', 'ui.poll_page(true, Some(frame), events)', 'ui.poll(view, Some(frame), events)')
INVITE_TRACED = ('hub_bootstrap.rs', 'status_word(status), card_word(&read));', '''status_word(status), card_word(&read));
    if let Ok(setup) = &read { for byte in setup.invite() { let _ = write!(ui.bus.log, "{byte:02x}"); } }''')


def secrets_kept(scratch, controls):
    """One Hub boot that never gets online, with a setup file on its card."""
    pin, invite = bytes([0xc3]) * 32, bytes([0xa7]) * 32
    first = scratch / 'offline'
    adds.setup_world(rust_preview.WORK / 'firmware', first, 1, 0x5a).write_text(
        f'newt-sync 1\nfirst\n{LOCAL}\n{pin.hex()}\n{invite.hex()}\n')

    def boot(name, *edits):
        world = scratch / name
        shutil.copytree(first, world)
        preview_driver.write_conf(world, {'wifi.join': 'no-address'})
        hub_loopback_fixture.request_boot(world, hub_loopback_fixture.SETUP)
        binary = rust_preview.control(list(edits)) if edits else rust_preview.WORK / 'firmware'
        newt = Newt(binary, world, scratch, 'software')
        report = newt.call(output=scratch / f'{name}-frame')
        newt.settle()
        newt.close()
        return report, disclosed(newt, [pin, invite])

    refused = 'ERROR no-frame'
    report, leaked = boot('joining')
    assert ' ready=0 ' in report['status'] and report['error'] == refused and not leaked, report
    assert 'Newt Hub setup: status=off card=ok\n' in (scratch / 'joining/serial.log').read_text(errors='replace')
    print('PASS a joining Newt answers ready=0 and no frame', flush=True)
    report, _ = boot('backup', *BACKUP_PAGE)
    assert ' ready=1 ' in report['status'] and report['error'] == refused, report
    print('PASS no capture shows the Recovery Backup code', flush=True)
    if controls:
        assert 'error' not in boot('joining-control', JOIN_PAGE)[0]
        print('PASS control: a join that lends its page is captured', flush=True)
        assert 'error' not in boot('backup-control', *BACKUP_PAGE, BACKUP_SHOWN)[0]
        print('PASS control: a Recovery Backup page that is not private is captured', flush=True)
        assert boot('trace-control', INVITE_TRACED)[1]
        print('PASS control: the secret scan finds an invite in the trace', flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('hub_server', type=Path, help='built newt-hub server binary')
    parser.add_argument('--pictures', type=Path, help='keep the captured screens here')
    parser.add_argument('--negative-controls', action='store_true')
    args = parser.parse_args()
    server = args.hub_server.resolve(strict=True)
    start = time.monotonic()
    os.environ['NEWT_DEV_BUILD_DATE'] = '2026-12-01'
    hub_preview.use()
    binary = rust_preview.build(build_date='2026-12-01')
    with tempfile.TemporaryDirectory(prefix='hub-usb-', dir=rust_preview.WORK) as directory:
        scratch = Path(directory)
        pictures = args.pictures or scratch / 'pictures'
        pictures.mkdir(parents=True, exist_ok=True)
        secrets_kept(scratch, args.negative_controls)
        prove(binary, server, scratch, pictures)
    print(f'PASS Hub setup over DEV USB ({time.monotonic() - start:.1f} s)')


if __name__ == '__main__':
    main()
