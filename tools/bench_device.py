"""The only live transport for bench_flash; explicit identity-locked port only."""
import importlib.util
from pathlib import Path
import signal
import time

from bench_candidate import SECTOR, require, write_span
from bench_lease import usb_identity
from device_profiles import A4, X3
import x3_slots

CONFIRM_SECONDS = 30
# An upper bound, not a measured boot time. Installs answered in 6.74-11.79 s,
# but a bench title lookup before the first finished screen took 27.86 s, so
# boot plus lookup can pass the 30 s hold. Polling past the hold is safe: the
# port stays open until the handshake ends. The step log's timing lines show
# the real number.
HELLO_BUDGET = 60


def settled_selection(ota):
    """A pending first boot would make boot_record report the fallback, not the running slot."""
    records = x3_slots.selections(ota)
    current = records[x3_slots.boot_record(ota)]
    require(current.seq == max(r.seq for r in records if r.usable), 'The reader has a newer pending selection')
    return current


class Device:
    def __init__(self, identity, profile=X3):
        self.profile = profile
        self.identity, self.esp = identity, None
        self.close_after = 0
        self.cancelled = None
        self.signal_handlers = {}

    def connect(self):
        import esptool
        require(esptool.__version__ == '5.1.2', 'Use the approved project esptool 5.1.2')
        usb_identity(self.identity)  # Must pass before the port is opened.
        self.esp = esptool.detect_chip(self.identity['port'], baud=460800, connect_attempts=1)
        require(self.esp.CHIP_NAME == self.profile.rom_chip, f'Expected {self.profile.rom_chip}')
        esptool.cmds.read_mac(self.esp)
        require(':'.join(f'{n:02x}' for n in self.esp.read_mac()) == self.identity['mac'], 'MAC differs')
        security = self.esp.get_security_info()
        esptool.cmds.get_security_info(self.esp)
        require(not security['parsed_flags']['SECURE_BOOT_EN'] and
                security['flash_crypt_cnt'].bit_count() % 2 == 0, 'Security enabled; no write')
        self.esp = self.esp.run_stub()
        esptool.cmds.attach_flash(self.esp)
        mib = self.profile.flash_bytes // (1024 * 1024)
        require(esptool.cmds.detect_flash_size(self.esp) == f'{mib}MB', f'Expected {mib} MiB flash')
        self.esp.flash_set_parameters(self.profile.flash_bytes)

    def read(self, offset, length):
        return self.esp.read_flash(offset, length)

    def md5(self, offset, length):
        return self.esp.flash_md5sum(offset, length)

    def write(self, layout, offset, image):
        """The layout's writable app slot or one OTA selection sector; never
        the other firmware's slot, and without one never the Newt that boots."""
        # Defense at the transport boundary as well (x3_slots decides the layout).
        require(layout.profile == self.profile, 'Layout and connected device profiles differ')
        require(offset != layout.other_offset, "Never write the other firmware's slot")
        if offset in self.profile.slots:
            require(offset == layout.newt_offset, 'Writes go only to the writable app slot')
            write_span(offset, len(image), self.profile)
        else:
            otadata = self.profile.otadata
            require(offset in (otadata, otadata + SECTOR) and len(image) == SECTOR,
                    'Writes go only to Newt\'s slot or one OTA selection sector')
        if self.profile == A4:
            require(layout.newt != layout.boot or offset not in A4.slots,
                    'Never overwrite the selected A4 slot')
            ota = self.read(A4.otadata, x3_slots.OTADATA_SIZE)
            require((settled_selection(ota).seq - 1) % 2 == layout.boot, 'A4 boot selection changed')
            if offset in (A4.otadata, A4.otadata + SECTOR):
                require((offset, image) == x3_slots.selection_record(ota, 1 - layout.boot, profile=A4),
                        'Expected one fresh selection in the inactive A4 sector')
        self._flash(offset, image)

    def write_spare(self, boot, offset, image):
        """install-other and restore-other: only the slot that does not boot,
        beside the running Newt in `boot` (x3_slots.running_newt), and nothing else."""
        require(self.profile == X3, 'Spare firmware writes are X3 only')
        require(boot in (0, 1) and offset == self.profile.slots[1 - boot], 'Writes go only to the slot that does not boot')
        write_span(offset, len(image), self.profile)
        self._flash(offset, image)

    def _flash(self, offset, image):
        require(self.profile in (X3, A4), 'Unqualified bench profile')
        import esptool
        require(len(image) % SECTOR == 0, 'Payload must cover complete erase sectors')
        # Official esptool otherwise retries both blocks and whole writes.
        esptool.loader.WRITE_BLOCK_ATTEMPTS = 1
        self.esp.WRITE_FLASH_ATTEMPTS = 1
        esptool.cmds.write_flash(self.esp, [(offset, image)], no_progress=True)

    def reset(self, hold=CONFIRM_SECONDS):
        from esptool.reset import HardReset
        self.defer_cancellation()
        # Even a reset error may have reached the unit. Keep its handle and
        # lease for the confirmation window before a close can reset it again.
        self.close_after = time.monotonic() + hold
        try:
            # ESP32-C3's pinned hard_reset uses HardReset(port, False).
            # Call its sequence once: ResetStrategy.__call__ retries by closing
            # and reopening the port on OSError, too early for confirmation.
            HardReset(self.esp._port).reset()
        finally:
            self.close_after = time.monotonic() + hold

    def confirm_window(self):
        """Give the new app time to confirm its selection: Newt at its
        first finished screen, an Arduino-based firmware in initArduino. This
        is no proof that it did.

        Applied to read-only resets and DEV errors too. No port reopen or
        control-line operation is allowed in this window. A killed process or
        physical unplug cannot be protected by a host tool.
        """
        while (remaining := self.close_after - time.monotonic()) > 0:
            try:
                time.sleep(remaining)
            except KeyboardInterrupt as error:
                self.cancelled = self.cancelled or error

    def defer_cancellation(self):
        """Arm before the reset, covering HELLO, explicit waits and cleanup.

        Signals record intent until the held port is closed. Repeated Ctrl-C
        cannot skip a finally block or release the unit lease early. SIGKILL
        and physical unplug remain outside a Python process's control.
        """
        if not self.signal_handlers:
            for number in (signal.SIGINT, signal.SIGTERM):
                self.signal_handlers[number] = signal.signal(number, self.cancel)

    def cancel(self, number, frame):
        if self.cancelled is None:
            self.cancelled = KeyboardInterrupt() if number == signal.SIGINT else SystemExit(128 + number)

    def close(self):
        while self.esp is not None:
            try:
                self.confirm_window()
                self.esp._port.close()
                self.esp = None
            except KeyboardInterrupt as error:
                self.cancelled = self.cancelled or error
        # Restore only after closure, while main still owns the unit lease.
        for number, handler in self.signal_handlers.items():
            signal.signal(number, handler)
        self.signal_handlers.clear()
        cancelled, self.cancelled = self.cancelled, None
        if cancelled is not None:
            raise cancelled

    def hello(self, expected_build):
        """Readiness and handshake on the port still open from the reset.

        Opening another port resets the X3; between a new selection's first
        boot and the app's confirmation, that second reset makes the rollback
        bootloader abort the selection (docs/UPDATES.md, "Slots").
        """
        # bench_flash holds the shared unit lease through this client and closure.
        bridge = load_bridge()
        started = time.monotonic()
        client = held_client(bridge, self.esp._port, timeout=5)
        try:
            print(ready(bridge, client, expected_build, budget=HELLO_BUDGET))
            if 'diag' in client.capabilities or 'diag2' in client.capabilities:
                print(client.request('DIAG'))
            return client.receipt() | client.firmware_rows.report()
        finally:
            # The mark attempt precedes the read-back that authorizes HELLO.
            # Keep its timing even on failure, when there is no boot receipt.
            for row in client.firmware_rows.rows:
                if row['row'] == 'image_mark':
                    print(f"Image mark: {row['result']} at +{row['monotonic'] - started:.3f}s")
            client.close()


def load_bridge():
    spec = importlib.util.spec_from_file_location('bench_dev_usb', Path(__file__).with_name('dev-usb.py'))
    bridge = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(bridge)
    return bridge


def held_client(bridge, port, timeout):
    """dev-usb's serial client over a port its owner already holds open.

    It never opens the port (that resets the X3) and never closes it: the
    owner, esptool's Device, does.
    """
    class Held(bridge.SerialClient):
        def __init__(self):
            bridge.ProtocolClient.__init__(self, timeout)
            self.connection.update(transport='serial', port=port.port, opening_may_reset_device=False, held=True)
            self.port = port
            self.connection_event('held')
            port.reset_input_buffer()  # Discard host receive bytes, not a reset command.

        def close(self):
            self.connection['closed'] = True
            self.connection_event('released')
    return Held()


def ready(bridge, client, expected_build, budget, attempt=1.0, quiet=0.5):
    """Bounded readiness after a reset, then the strict handshake.

    A HELLO sent while the device still boots can be discarded, so resend it
    until the bridge answers or the budget is spent. Replies to earlier
    attempts may still arrive; drain them until the line is quiet so the
    strict handshake sees only its own replies.
    """
    started = time.monotonic()
    deadline = started + budget
    while True:
        require(time.monotonic() < deadline, 'Bridge did not answer HELLO within the readiness budget '
                '(Newt answers HELLO only once its image is confirmed, at its first finished screen)')
        client.send('N1 HELLO', deadline)
        try:
            record = client.record(min(deadline, time.monotonic() + attempt))
            break
        except bridge.ProtocolTimeout:
            continue
    first_reply = time.monotonic() - started
    while True:
        require(record[2] == 0 and record[3].startswith('HELLO '),
                'Expected only handshake replies while waiting for readiness')
        require(time.monotonic() < deadline, 'Bridge output did not settle within the readiness budget')
        try:
            record = client.record(min(deadline, time.monotonic() + quiet))
        except bridge.ProtocolTimeout:
            break
    print(f'First readiness HELLO: +{first_reply:.3f}s')
    return client.hello(expected_build)
