#!/usr/bin/env python3
"""DEV USB live frame capture over ESP32-C3 HWCDC's 256-byte ring buffer (#38).

rust/tests/dev_usb_live_capture/capture.rs compiles the real firmware bridge
(rust/firmware/dev_usb.rs) and real board channel (rust/salamander/board/dev_usb.rs)
against a packet- and state-level model of ESP32-C3 USB_SERIAL_JTAG, Arduino
HWCDC's 256-byte wrapping TX ring buffer, 64-byte EP1 IN FIFO auto-flush, and
Linux cdc_acm's 512-byte Bulk IN URB. Because this host harness swaps out the
native C++ `nsc_*` helpers (rust/firmware/serial_console/native/serial_console.cpp)
with the Rust model, breaking the real C++ register flush would not fail this
suite; real-flush evidence comes from Virtual X3 and bench hardware runs.
Negative controls break each Rust part of the fix and verify the Apps stall,
Settings `ERROR capture-expired`, and cancelled-PUT tail-stall regressions.
"""
import importlib.util
import json
from pathlib import Path
import shutil
import sys
import tempfile
import time

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'tools'))
from gate_tier import negative_controls

BINARY = 'dev_usb_live_capture'
TESTS = 8
# (what breaks, path under rust/, good text, broken text, test that must fail)
CONTROLS = (
    ('Bridge skips flush_tx_tail on Apps live capture (reproduces Apps stall)',
     'firmware/dev_usb.rs',
     '        if channel.flush_tx_tail() {\n',
     '        let _ = channel; if true {\n',
     'apps_live_capture_completes_across_all_256_ring_offsets'),
    ('Bridge skips flush_tx_tail on Settings live capture (reproduces ERROR capture-expired)',
     'firmware/dev_usb.rs',
     '        if channel.flush_tx_tail() {\n',
     '        let _ = channel; if true {\n',
     'settings_live_capture_never_expires_under_idle_serial_log'),
    ('board flush_tx_tail ignores txfifo_writable and clears while 64-byte packet is still in HW FIFO',
     'salamander/board/dev_usb.rs',
     '    wake_transmitter()\n}',
     '    let _ = wake_transmitter();\n    true\n}',
     'flush_tx_tail_waits_for_ring_drain_and_hw_fifo_before_sending_zlp'),
    ('board flush_tx_tail does not wait for HWCDC TX ring buffer to empty first',
     'salamander/board/dev_usb.rs',
     '    if available_for_write() < HWCDC_TX_RING_BYTES {\n        let _ = wake_transmitter();\n        return false;\n    }\n',
     '',
     'flush_tx_tail_waits_for_ring_drain_and_hw_fifo_before_sending_zlp'),
    ('put_ended(End::Cancelled) drops pending tail flush after a cancelled PUT reply',
     'firmware/dev_usb/commands.rs',
     '                    _ => self.cancel(),\n'
     '                }\n'
     '                self.tx_progress = now;\n'
     '                self.tx_flush_pending = true;\n',
     '                    _ => self.cancel(),\n'
     '                }\n',
     'cancelled_put_reply_flushes_64_byte_tail'),
    ('put_ended drops the session-end reason of a PUT lost to the link (#170)',
     'firmware/dev_usb/commands.rs',
     '                    Some(ExitReason::Disconnected) => self.end(Ended::Link),\n',
     '                    Some(ExitReason::Disconnected) => self.cancel(),\n',
     'a_put_lost_to_the_link_or_a_stall_counts_its_session_end'),
    ('Bridge::cancel clears pending transport tail flush during session cancellation',
     'firmware/dev_usb.rs',
     '        self.capture = false;\n        self.capture_expired = false;\n    }\n',
     '        self.capture = false;\n        self.capture_expired = false;\n        self.tx_flush_pending = false;\n    }\n',
     'cancelled_put_reply_flushes_64_byte_tail'),
    ('board begin skips nsc_begin',
     'salamander/board/dev_usb.rs',
     '        nsc_begin();\n',
     '        let _ = nsc_begin;\n',
     'console_setup_and_raw_write_route_through_board_dev_usb'),
    ('board set_tx_timeout_ms drops timeout forwarding',
     'salamander/board/dev_usb.rs',
     '    unsafe { nsc_set_tx_timeout_ms(ms) }\n',
     '    let _ = (ms, nsc_set_tx_timeout_ms);\n',
     'console_setup_and_raw_write_route_through_board_dev_usb'),
    ('board write_raw gates on connected instead of direct SDK write',
     'salamander/board/dev_usb.rs',
     '    unsafe { nsc_write(bytes.as_ptr(), bytes.len()) }\n',
     '    if !connected() { return 0; }\n    unsafe { nsc_write(bytes.as_ptr(), bytes.len()) }\n',
     'console_setup_and_raw_write_route_through_board_dev_usb'),
    ('board write_raw discards nonzero disconnected return count',
     'salamander/board/dev_usb.rs',
     '    unsafe { nsc_write(bytes.as_ptr(), bytes.len()) }\n',
     '    let got = unsafe { nsc_write(bytes.as_ptr(), bytes.len()) };\n    if connected() { got } else { 0 }\n',
     'console_setup_and_raw_write_route_through_board_dev_usb'),
    ('board write_raw checks available_for_write before writing',
     'salamander/board/dev_usb.rs',
     '    unsafe { nsc_write(bytes.as_ptr(), bytes.len()) }\n',
     '    if available_for_write() <= 0 { return 0; }\n    unsafe { nsc_write(bytes.as_ptr(), bytes.len()) }\n',
     'console_setup_and_raw_write_route_through_board_dev_usb'),
)

SERIAL_CONSOLE_CONTROLS = (
    ('SerialConsole::begin skips dev-usb tx timeout',
     True,
     '            newt_c3_board::dev_usb::set_tx_timeout_ms(DEV_TX_TIMEOUT_MS);\n',
     '            let _ = DEV_TX_TIMEOUT_MS;\n'),
    ('SerialConsole::begin forwards wrong dev-usb tx timeout',
     True,
     'const DEV_TX_TIMEOUT_MS: u32 = 5;\n',
     'const DEV_TX_TIMEOUT_MS: u32 = 10;\n'),
    ('SerialConsole::begin sets tx timeout when dev-usb is off',
     False,
     '            #[cfg(feature = "dev-usb")]\n            newt_c3_board::dev_usb::set_tx_timeout_ms(DEV_TX_TIMEOUT_MS);\n',
     '            newt_c3_board::dev_usb::set_tx_timeout_ms(5);\n'),
)


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def test_binary(run, workspace, target):
    """Compiles the test; a compiler error is a failure, never a control's kill."""
    wire = run.cargo(workspace, target, 'test', '-p', 'newt-core', '--test', BINARY, '--no-run',
                     '--message-format=json')
    outputs = [row['executable'] for row in map(json.loads, wire.splitlines())
               if row.get('reason') == 'compiler-artifact' and row.get('executable')
               and row['target']['name'] == BINARY]
    if len(outputs) != 1:
        raise RuntimeError(f'one compiled {BINARY} test executable required')
    return outputs[0]


def control(run, workspace, target, support, name, source, good, bad, test):
    path = workspace / source
    text = path.read_text()
    support.require(text.count(good) == 1, f'control "{name}": its anchor is not in rust/{source} exactly once')
    path.write_text(text.replace(good, bad))
    try:
        binary = test_binary(run, workspace, target)
        number = len(run.commands)
        try:
            run.run([binary, test, '--exact'], workspace)
        except RuntimeError:
            stdout = (run.output / f'{number:03d}.stdout').read_text()
            support.require('test result: FAILED. 0 passed; 1 failed' in stdout and 'panicked at' in stdout,
                            f'control "{name}": {test} must fail on an assertion')
        else:
            raise RuntimeError(f'control "{name}": {test} passed with the rule broken')
    finally:
        path.write_text(text)
    print(f'PASS control: {test} fails when {name}', flush=True)


def build_board_deps(run, workspace, target, support):
    """Build real newt-c3-board and newt-core host rlibs for SerialConsole tests."""
    wire = run.cargo(workspace, target, 'build', '--lib', '-p', 'newt-c3-board', '-p', 'newt-core',
                     '--features', 'newt-core/dev-usb', '--message-format=json')
    rlibs = {}
    for line in wire.splitlines():
        row = json.loads(line)
        if row.get('reason') == 'compiler-artifact' and 'lib' in row.get('target', {}).get('kind', []):
            name = row['target']['name'].replace('-', '_')
            files = [path for path in row.get('filenames', []) if path.endswith('.rlib')]
            if len(files) == 1:
                rlibs[name] = files[0]
    support.require('newt_c3_board' in rlibs and 'newt_core' in rlibs,
                    'built newt_c3_board and newt_core rlibs required')
    return target / 'debug/deps', rlibs


def serial_console_binary(run, workspace, output, deps, rlibs, *, dev_usb, warnings_as_errors=True):
    label = 'on' if dev_usb else 'off'
    binary = output / f'serial-console-setup-{label}'
    command = [
        run.tools['rustc'], '--edition=2024', '--test', '--crate-name=serial_console_setup',
        '-Ccodegen-units=1',
        *(['-Dwarnings'] if warnings_as_errors else []),
        *(['--cfg', 'feature="dev-usb"'] if dev_usb else []),
        '-L', 'dependency=' + str(deps),
        '--extern', 'newt_c3_board=' + rlibs['newt_c3_board'],
        '--extern', 'newt_core=' + rlibs['newt_core'],
        workspace / 'tests/dev_usb_live_capture/serial_console_setup.rs',
        '-o', binary,
    ]
    run.run(command, workspace)
    return binary


def check_serial_console_setup(run, workspace, target, output, support):
    deps, rlibs = build_board_deps(run, workspace, target, support)
    for dev_usb in (True, False):
        binary = serial_console_binary(run, workspace, output, deps, rlibs, dev_usb=dev_usb)
        result = run.run([binary], workspace)
        support.require('test result: ok. 1 passed; 0 failed; 0 ignored' in result,
                        f'SerialConsole setup test (dev_usb={dev_usb}) must pass')
    print('PASS SerialConsole::begin and write_bytes follow dev-usb cfg through Salamander', flush=True)
    if not negative_controls(__file__):
        return
    path = workspace / 'firmware/serial_console.rs'
    good = path.read_text()
    for name, dev_usb, before, after in SERIAL_CONSOLE_CONTROLS:
        support.require(good.count(before) == 1, f'control "{name}": anchor must appear once in serial_console.rs')
        path.write_text(good.replace(before, after))
        try:
            binary = serial_console_binary(run, workspace, output, deps, rlibs,
                                           dev_usb=dev_usb, warnings_as_errors=False)
            number = len(run.commands)
            try:
                run.run([binary, 'serial_console_begin_and_write_bytes_follow_dev_usb_cfg', '--exact'], workspace)
            except RuntimeError:
                stdout = (run.output / f'{number:03d}.stdout').read_text()
                support.require('test result: FAILED. 0 passed; 1 failed' in stdout and 'panicked at' in stdout,
                                f'control "{name}": SerialConsole setup test must fail on an assertion')
            else:
                raise RuntimeError(f'control "{name}": SerialConsole setup test passed with the rule broken')
        finally:
            path.write_text(good)
        print(f'PASS control: serial_console_begin_and_write_bytes_follow_dev_usb_cfg fails when {name}', flush=True)


def main():
    support = load('dev_usb_live_capture_support', ROOT / 'rust/tests/inflate/run_support.py')
    support.install_signal_handlers()
    scratch = ROOT / '.build/dev-usb-live-capture'
    scratch.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='run-', dir=scratch) as directory:
        output = Path(directory)
        workspace = output / 'rust'
        shutil.copytree(ROOT / 'rust', workspace, ignore=shutil.ignore_patterns('target', '__pycache__'))
        (output / 'logs').mkdir()
        run = support.Run(output / 'logs', support.verify_tools(), time.monotonic() + 300)
        # This core test includes the firmware bridge directly. Its touch
        # feature is known to rustc here, but remains off for the X3 model.
        run.env['RUSTFLAGS'] = '-Dwarnings -Ccodegen-units=1 --check-cfg=cfg(feature,values("touch-ui"))'
        target = output / 'target'
        try:
            result = run.run([test_binary(run, workspace, target)], workspace)
            support.require(f'test result: ok. {TESTS} passed; 0 failed; 0 ignored' in result,
                            f'all {TESTS} {BINARY} tests ran and passed')
            print('PASS DEV USB live capture flushes 64-byte HWCDC tail boundaries without stalls or lease expiry',
                  flush=True)
            if negative_controls(__file__):
                run.env['RUSTFLAGS'] = '-Ccodegen-units=1'
                for row in CONTROLS:
                    control(run, workspace, target, support, *row)
            run.env['RUSTFLAGS'] = '-Dwarnings -Ccodegen-units=1'
            check_serial_console_setup(run, workspace, target, output, support)
        except RuntimeError:
            for log in sorted((output / 'logs').glob('*.std*'))[-2:]:
                print(log.read_text(), file=sys.stderr, end='')
            raise


if __name__ == '__main__':
    main()
