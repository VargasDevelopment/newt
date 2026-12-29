#!/usr/bin/env python3
"""Salamander board, SHA-256, Wi-Fi memory and station leaves and their controls.

The board leaves reuse the reader startup crate graph for the firmware adapters.
"""
import shutil
import sys

sys.dont_write_bytecode = True

from reader_startup_test import (  # noqa: E402
    ROOT, board_crate_graph, compile_board_fake, gate_tier, in_sealed_copy,
    link_flags, load, run_board_leaf_controls, start_failure_graph,
)


def board_leaves(run, workspace, graph, fake, label, *, wifi_update, dev_usb, control=False):
    build = load('failure_build', workspace / 'tests/phased_reader/physical/build.py')
    objects = [fake, '-fsanitize=address,undefined', '-fno-sanitize-recover=all', '-lstdc++']
    executable = run.output / label
    flags = [arg for arg in link_flags(build, run, graph, objects, control=control) if arg != '-Copt-level=0']
    run.run([*flags, '-Copt-level=s',
             *([] if control else ['-Dwarnings']),
             *(['--cfg', 'feature="wifi-update"'] if wifi_update else []),
             *(['--cfg', 'feature="dev-usb"'] if dev_usb else []),
             '--crate-name=board_leaves',
             workspace / 'tests/salamander_board_leaves/board_leaves.rs', '-o', executable], workspace)
    return executable


BOARD_LEAF_CONTROLS = (
    ('board-delay-ms-dropped', 'salamander/board/delay.rs', True, False, False, 'leaves',
     '    unsafe { nb_delay_ms(ms) }\n', '    let _ = (ms, nb_delay_ms);\n',
     'newt_c3_board::delay_ms must forward exact millisecond values'),
    ('board-millis-zeroed', 'salamander/board/delay.rs', True, False, False, 'leaves',
     '    unsafe { crate::nb_millis() }\n', '    let _ = crate::nb_millis; 0\n',
     'newt_c3_board::millis must forward exact millisecond values'),
    ('update-https-sweep-millis-zeroed', 'salamander/board/update_https.rs', True, True, False, 'leaves',
     '        if (crate::millis().wrapping_sub(deadline as usize as u32) as i32) < 0 {\n',
     '        if (0u32.wrapping_sub(deadline as usize as u32) as i32) < 0 {\n',
     'update_https::sweep must shut down sockets at deadline using newt_c3_board::millis'),
    ('board-withhold-console-dropped', 'salamander/board/startup.rs', True, True, False, 'leaves',
     '    unsafe { nb_withhold_console() }\n', '    let _ = nb_withhold_console;\n',
     'Salamander startup leaves must forward'),
    ('board-allow-reading-crash-output-dropped', 'salamander/board/startup.rs', True, False, False, 'leaves',
     '    unsafe { nb_allow_reading_crash_output() }\n', '    let _ = nb_allow_reading_crash_output;\n',
     'Salamander startup leaves must forward'),
    ('app-power-delay-ms-dropped', 'firmware/app_power.rs', False, False, True, 'leaves',
     '    unsafe { newt_c3_board::delay_ms(ms) }\n',
     '    let _ = ms;\n',
     'app_power::delay_ms must forward through newt_c3_board::delay_ms'),
    ('app-startup-allow-reading-crash-output-dropped', 'firmware/app_startup.rs', False, False, True, 'reading',
     '            newt_c3_board::allow_reading_crash_output();\n', '',
     'reading boot must open reading crash output'),
    ('app-startup-withhold-console-dropped', 'firmware/app_startup.rs', False, True, True, 'update',
     '\n        newt_c3_board::withhold_console();\n', '\n',
     'update boot must withhold console before creating ModeUi'),
)


def check_board_leaves(run, workspace, support, failures, fake, controls):
    for wifi_update in (False, True):
        for dev_usb in (False, True):
            tag = f'board-leaves-wifi-{int(wifi_update)}-usb-{int(dev_usb)}'
            program = board_leaves(run, workspace, failures, fake, tag,
                                   wifi_update=wifi_update, dev_usb=dev_usb)
            cases = ('leaves', 'reading', 'update') if wifi_update else ('leaves', 'reading')
            for case in cases:
                run.run([program, case], workspace)
    killed = []
    if controls:
        prev_rustflags = run.env.get('RUSTFLAGS')
        control_workspace = run.output / 'board-leaves-controls' / 'rust'
        shutil.copytree(workspace, control_workspace)
        for name, relpath, rebuild_crate, wifi_update, dev_usb, case, old, new, witness in BOARD_LEAF_CONTROLS:
            source = control_workspace / relpath
            text = source.read_text()
            support.require(text.count(old) == 1, f'control {name}: one causal mutation anchor')
            source.write_text(text.replace(old, new, 1))
            try:
                if rebuild_crate:
                    run.env['RUSTFLAGS'] = '-Ccodegen-units=1'
                    _, graph = start_failure_graph(run, control_workspace, support, 'board-leaves-control-target')
                else:
                    graph = failures
                program = board_leaves(run, control_workspace, graph, fake, 'leaves-' + name,
                                       wifi_update=wifi_update, dev_usb=dev_usb, control=True)
                number = len(run.commands)
                try:
                    run.run([program, case], control_workspace)
                except RuntimeError:
                    stderr = (run.output / f'{number:03d}.stderr').read_text()
                    support.require('panicked at ' in stderr and witness in stderr,
                                    f'control {name}: runtime assertion required for mutation kill')
                    killed.append(name)
                else:
                    raise RuntimeError('mutation survived: ' + name)
            finally:
                source.write_text(text)
                if prev_rustflags is not None:
                    run.env['RUSTFLAGS'] = prev_rustflags
    return killed


def sha256_leaves(run, workspace, graph, label, *, control=False):
    build = load('failure_build', workspace / 'tests/phased_reader/physical/build.py')
    bin_dir = run.output / 'sha256-leaves-bin'
    bin_dir.mkdir(exist_ok=True)
    executable = bin_dir / label
    flags = [arg for arg in link_flags(build, run, graph, [], control=control) if arg != '-Copt-level=0']
    run.run([*flags, '-Copt-level=s',
             *([] if control else ['-Dwarnings']),
             '--crate-name=sha256_leaves',
             workspace / 'tests/salamander_board_leaves/sha256_leaves.rs', '-o', executable], workspace)
    return executable


SHA256_LAYOUT_GUARD = (
    'sha256-context-layout-guard',
    'salamander/board/sha256.rs',
    (('    buffer: [u8; 64],\n', '    buffer: [u8; 68],\n'),
     ('            buffer: [0; 64],\n', '            buffer: [0; 68],\n')),
    ('core::mem::size_of::<Context>() == 116', 'core::mem::offset_of!(Context, first_block) == 104'),
    'sha256 layout guard must reject drifted Context size/offsets at compile time',
)

SHA256_LEAF_CONTROLS = (
    ('sha256-init-dropped', 'salamander/board/sha256.rs', True,
     '    unsafe { mbedtls_sha256_init(context) };\n',
     '    let _ = (context, mbedtls_sha256_init);\n',
     'newt_c3_board::sha256::init must initialize the context via mbedtls_sha256_init'),
    ('sha256-free-dropped', 'salamander/board/sha256.rs', True,
     '    unsafe { mbedtls_sha256_free(context) };\n',
     '    let _ = (context, mbedtls_sha256_free);\n',
     'newt_c3_board::sha256::free must release the active context'),
    ('sha256-starts-is224-flipped', 'salamander/board/sha256.rs', True,
     '    unsafe { mbedtls_sha256_starts(context, 0) }\n',
     '    unsafe { mbedtls_sha256_starts(context, 1) }\n',
     'newt_c3_board::sha256::starts must forward is224=0 and return 0 on success'),
    ('sha256-starts-error-dropped', 'salamander/board/sha256.rs', True,
     '    unsafe { mbedtls_sha256_starts(context, 0) }\n',
     '    let _ = unsafe { mbedtls_sha256_starts(context, 0) }; 0\n',
     'newt_c3_board::sha256::starts must propagate exact mbedTLS error code'),
    ('sha256-update-error-dropped', 'salamander/board/sha256.rs', True,
     '    unsafe { mbedtls_sha256_update(context, input.as_ptr(), input.len()) }\n',
     '    let _ = unsafe { mbedtls_sha256_update(context, input.as_ptr(), input.len()) }; 0\n',
     'newt_c3_board::sha256::update must propagate exact mbedTLS error code'),
    ('sha256-finish-error-dropped', 'salamander/board/sha256.rs', True,
     '    unsafe { mbedtls_sha256_finish(context, output.as_mut_ptr()) }\n',
     '    let _ = unsafe { mbedtls_sha256_finish(context, output.as_mut_ptr()) }; 0\n',
     'newt_c3_board::sha256::finish must propagate exact mbedTLS error code'),
    ('sha256-oneshot-is224-flipped', 'salamander/board/sha256.rs', True,
     '    unsafe { mbedtls_sha256(input.as_ptr(), input.len(), output.as_mut_ptr(), 0) }\n',
     '    unsafe { mbedtls_sha256(input.as_ptr(), input.len(), output.as_mut_ptr(), 1) }\n',
     'newt_c3_board::sha256::one_shot must forward is224=0 and return 0 on success'),
    ('sha256-oneshot-error-dropped', 'salamander/board/sha256.rs', True,
     '    unsafe { mbedtls_sha256(input.as_ptr(), input.len(), output.as_mut_ptr(), 0) }\n',
     '    let _ = unsafe { mbedtls_sha256(input.as_ptr(), input.len(), output.as_mut_ptr(), 0) }; 0\n',
     'newt_c3_board::sha256::one_shot must propagate exact mbedTLS error code'),
    ('reader-hash-drop-free-dropped', 'firmware/reader_hash.rs', False,
     '        unsafe { sha256::free(&mut self.context) };\n',
     '        let _ = &mut self.context;\n',
     'MbedHasher::drop must release context via newt_c3_board::sha256::free'),
    ('reader-hash-package-error-ignored', 'firmware/reader_hash.rs', False,
     '    if unsafe { sha256::one_shot(input, &mut digest) } != 0 {\n        return false;\n    }\n',
     '    let _ = unsafe { sha256::one_shot(input, &mut digest) };\n',
     'package_hash must return false when newt_c3_board::sha256::one_shot returns nonzero'),
    ('reader-source-hash-free-dropped', 'firmware/reader_source_hash.rs', False,
     '        unsafe { sha256::free(&mut self.context) };\n',
     '        let _ = &mut self.context;\n',
     'hash_source must free its TemporaryContext via newt_c3_board::sha256::free'),
)


def check_sha256_leaves(run, workspace, support, board_graph, controls):
    program = sha256_leaves(run, workspace, board_graph, 'sha256-leaves')
    run.run([program], workspace)
    if not controls:
        return []
    return run_board_leaf_controls(
        run, workspace, support, board_graph, 'sha256-leaves', SHA256_LAYOUT_GUARD,
        SHA256_LEAF_CONTROLS, lambda ws, g, name: sha256_leaves(run, ws, g, 'sha256-' + name, control=True))


def wifi_memory_leaves(run, workspace, graph, label, *, dev_usb=True, wifi_update=True, empty_ctors=False, control=False):
    build = load('failure_build', workspace / 'tests/phased_reader/physical/build.py')
    bin_dir = run.output / 'wifi-memory-leaves-bin'
    bin_dir.mkdir(exist_ok=True)
    executable = bin_dir / label
    flags = [arg for arg in link_flags(build, run, graph, [], control=control) if arg != '-Copt-level=0']
    run.run([*flags, '-Copt-level=s',
             *([] if control else ['-Dwarnings']),
             *(['--cfg', 'feature="dev-usb"'] if dev_usb else []),
             *(['--cfg', 'feature="wifi-update"'] if wifi_update else []),
             *(['--cfg', 'empty_ctors'] if empty_ctors else []),
             '--crate-name=wifi_memory_leaves',
             workspace / 'tests/salamander_board_leaves/wifi_memory_leaves.rs', '-o', executable], workspace)
    return executable


WIFI_MEMORY_LAYOUT_GUARD = (
    'wifi-memory-lend-layout-guard',
    'salamander/board/wifi_memory.rs',
    (('    pub error: i32,\n', '    pub error: i32,\n    _pad: u32,\n'),
     ('    let mut result = WifiLend { bytes: 0, error: 0 };\n',
      '    let mut result = WifiLend { bytes: 0, error: 0, _pad: 0 };\n')),
    ('core::mem::size_of::<WifiLend>() == 8',),
    'wifi_memory layout guard must reject drifted WifiLend size at compile time',
)

WIFI_MEMORY_LEAF_CONTROLS = (
    ('wifi-memory-board-lend-error-dropped', 'salamander/board/wifi_memory.rs', True,
     '    result.error = unsafe { newt_wifi_lend_memory(start, end, &mut result.bytes) };\n',
     '    let _ = unsafe { newt_wifi_lend_memory(start, end, &mut result.bytes) };\n',
     'newt_c3_board::wifi_memory::lend must propagate native error code and written byte count verbatim'),
    ('wifi-memory-board-lend-end-swapped', 'salamander/board/wifi_memory.rs', True,
     '    result.error = unsafe { newt_wifi_lend_memory(start, end, &mut result.bytes) };\n',
     '    result.error = unsafe { newt_wifi_lend_memory(start, start, &mut result.bytes) }; let _ = end;\n',
     'newt_c3_board::wifi_memory::lend must forward [_newt_wifi_start, _newt_wifi_end) and return exact WifiLend'),
    ('wifi-memory-board-ctors-skipped', 'salamander/board/wifi_memory.rs', True,
     '            (*next)();\n',
     '            let _ = *next;\n',
     'newt_c3_board::wifi_memory::run_constructors must call every deferred constructor in ascending order'),
    ('wifi-memory-board-ctors-inclusive-end', 'salamander/board/wifi_memory.rs', True,
     '    while next < end {\n',
     '    while next <= end {\n',
     'run_constructors must never call or read past _newt_wifi_init_end'),
    ('wifi-memory-board-report-walk-dropped', 'salamander/board/wifi_memory.rs', True,
     '        newt_wifi_memory_report_walk(core::ptr::from_mut(visitor).cast(), trampoline::<V>);\n',
     '        let _ = (visitor, newt_wifi_memory_report_walk, trampoline::<V> as usize);\n',
     'newt_c3_board::wifi_memory::report_walk must call newt_wifi_memory_report_walk'),
    ('wifi-memory-board-report-walk-used-inverted', 'salamander/board/wifi_memory.rs', True,
     '        visitor.visit(start, end, block, size, used != 0);\n',
     '        visitor.visit(start, end, block, size, used == 0);\n',
     'newt_c3_board::wifi_memory::report_walk must project exact fields and map used != 0 to bool'),
    ('wifi-memory-firmware-lend-zeroed', 'firmware/wifi_memory.rs', False,
     '    unsafe { newt_c3_board::wifi_memory::lend() }\n',
     '    WifiLend { bytes: 0, error: 0 }\n',
     'firmware::wifi_memory::lend must forward through newt_c3_board::wifi_memory::lend'),
    ('wifi-memory-firmware-ctors-dropped', 'firmware/wifi_memory.rs', False,
     '    unsafe { newt_c3_board::wifi_memory::run_constructors() }\n',
     '    {}\n',
     'firmware::wifi_memory::run_constructors must forward through newt_c3_board::wifi_memory::run_constructors'),
    ('wifi-memory-firmware-walk-threshold-changed', 'firmware/wifi_memory.rs', False,
     '                if !used || size < 8192 { return; }\n',
     '                if !used || size <= 8192 { return; }\n',
     'large block walk must include used blocks with size >= 8192 and skip free or <8192 blocks'),
    ('wifi-memory-firmware-walk-free-used-ignored', 'firmware/wifi_memory.rs', False,
     '            if used { return; }\n',
     '            let _ = used;\n',
     'heap summary must sum only free blocks and track largest free block'),
)


def check_wifi_memory_leaves(run, workspace, support, board_graph, controls):
    # Cover the full 2x2 (dev-usb x wifi-update) feature matrix plus an empty constructor table.
    for label, dev_usb, wifi_update, empty_ctors in (
        ('wifi-memory-leaves-full', True, True, False),
        ('wifi-memory-leaves-empty-ctors', True, True, True),
        ('wifi-memory-leaves-update-no-dev', False, True, False),
        ('wifi-memory-leaves-dev-reading-only', True, False, False),
        ('wifi-memory-leaves-reading-only', False, False, False),
    ):
        program = wifi_memory_leaves(run, workspace, board_graph, label,
                                     dev_usb=dev_usb, wifi_update=wifi_update, empty_ctors=empty_ctors)
        run.run([program], workspace)
    if not controls:
        return []
    return run_board_leaf_controls(
        run, workspace, support, board_graph, 'wifi-memory-leaves', WIFI_MEMORY_LAYOUT_GUARD,
        WIFI_MEMORY_LEAF_CONTROLS, lambda ws, g, name: wifi_memory_leaves(run, ws, g, 'wifi-' + name, control=True))


def check_wifi_station_leaves(run, workspace, support, board_target, board_graph, fake, controls):
    wifi_station = load('salamander_board_wifi_station', ROOT / 'tests/salamander_board_wifi_station.py')
    return wifi_station.check_wifi_station_leaves(
        sys.modules[__name__], run, workspace, support, board_target, board_graph, fake, controls)


def prove(run, workspace, support):
    run.env['RUSTFLAGS'] = '-Dwarnings -Ccodegen-units=1'
    fake = compile_board_fake(run, workspace, 'board-leaves-board.o')
    controls = gate_tier.negative_controls(__file__)
    _, failures = start_failure_graph(run, workspace, support)
    killed = check_board_leaves(run, workspace, support, failures, fake, controls)
    board_target, board_graph = board_crate_graph(run, workspace, support)
    killed += check_sha256_leaves(run, workspace, support, board_graph, controls)
    killed += check_wifi_memory_leaves(run, workspace, support, board_graph, controls)
    killed += check_wifi_station_leaves(run, workspace, support, board_target, board_graph, fake, controls)
    return dict(host_startup=True, hardware=False, controls=killed)


def main():
    in_sealed_copy(prove, 'salamander-board-leaves-evidence')
    print('PASS salamander board leaves: board, SHA-256, Wi-Fi memory and station leaves and selected controls')


if __name__ == '__main__':
    main()
