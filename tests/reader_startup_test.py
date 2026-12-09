#!/usr/bin/env python3
"""Reader settings, resume target and start failures through actual startup wiring,
using existing sealed host ports."""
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
import gate_tier


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module
    spec.loader.exec_module(module)
    return module


def startup_graph(run, workspace, support, target):
    clock = load('startup_clock', workspace / 'tests/board/clock/recipe.py')
    board = load('startup_board', workspace / 'tests/board/recipe.py')
    checkpoint = load('startup_checkpoint', workspace / 'tests/reader_checkpoint/recipe.py')
    return checkpoint.graph(run, workspace, run.output / target, clock, board, support.require)


def startup_natives(run, workspace, support):
    """(board fake, other link inputs): no control mutates these sources."""
    clock = load('startup_clock', workspace / 'tests/board/clock/recipe.py')
    home = load('startup_home', workspace / 'tests/home_startup/recipe.py')
    build = load('startup_build', workspace / 'tests/phased_reader/physical/build.py')
    build.storage_host(run, workspace, support, workspace / 'tests/phased_reader/physical')
    fake = run.output / 'startup-board.o'
    run.run([run.tools['clang++'], '--no-default-config', '-x', 'c', '-std=c11', '-Wall',
             '-Wextra', '-Werror', '-O1', '-g', '-I', workspace / 'salamander/board/native',
             '-c', workspace / 'tests/reader_statistics/board_fake.c', '-o', fake], workspace)
    hashing, _ = home.sha(run, ROOT)
    return fake, [home.native_io(run, workspace),
                  *(run.output / (name + '.o') for name in clock.NATIVE_LINK),
                  '-fsanitize=address,undefined', '-fno-sanitize-recover=all', *hashing, '-lstdc++']


def link_flags(build, run, graph, inputs, *, control):
    """rustc flags for a program over `graph`. A control only has to reach its
    runtime assertion, so it skips LTO and optimization: most of the compile
    CPU, and no change in behavior."""
    flags = [str(arg).replace('-Clink-arg=-fuse-ld=', '-Clink-arg=--ld-path=')
             for arg in build.host_link_args(run, graph, inputs)]
    return [arg for arg in flags if arg != '-Clto=fat'] + ['-Copt-level=0'] if control else flags


def startup(run, workspace, graph, inputs, label, *, control=False):
    build = load('startup_build', workspace / 'tests/phased_reader/physical/build.py')
    executable = run.output / label
    run.run([*link_flags(build, run, graph, inputs, control=control), *([] if control else ['-Copt-level=s']),
             '-Dwarnings', '--cfg', 'feature="dev-usb"', '--crate-name=reader_startup',
             workspace / 'tests/reader_startup/startup.rs', '-o', executable], workspace)
    return executable


def start_failure_graph(run, workspace, support, target_name='start-failure-target'):
    """The shipped app_startup's crates; its own source compiles per program."""
    clock = load('failure_clock', workspace / 'tests/board/clock/recipe.py')
    target = run.output / target_name
    run.cargo(workspace, target, 'build', '--release', '--lib', '-p', 'newt-native-input-owner',
              '-p', 'newt-device-ui', '-p', 'newt-tiny-app', '-p', 'newt-stage-home',
              '--features', 'newt-device-ui/dev-usb',
              '--target', 'x86_64-unknown-linux-gnu')
    return target, clock.rlibs(target / 'x86_64-unknown-linux-gnu/release/deps', support.require)


def check_native_atomic_guard(run, workspace, support, target, libraries):
    """Prove task_owner compiles with native-atomics and hits only its guard without it."""
    deps = target / 'x86_64-unknown-linux-gnu/release/deps'
    direct = [
        run.tools['rustc'], '--edition=2024', '--crate-type=lib', '--emit=metadata',
        '--crate-name=newt_native_input_owner', '--target=x86_64-unknown-linux-gnu',
        '-Cpanic=abort', '-Dwarnings',
        '--cfg', 'feature="native-input-task"',
        '--cfg', 'feature="rust-app"', '--cfg', 'feature="dev-usb"',
        '-L', 'dependency=' + str(deps),
        '--extern', 'newt_c3_board=' + str(libraries['newt_c3_board']),
        '--extern', 'newt_input_policy=' + str(libraries['newt_input_policy']),
        workspace / 'salamander/input/task_owner.rs',
    ]
    run.run([*direct, '--cfg', 'feature="native-atomics"',
             '-o', target / 'with-native-atomics.rmeta'], workspace)
    number = len(run.commands)
    try:
        run.run([*direct, '-o', target / 'missing-native-atomics.rmeta'], workspace)
    except RuntimeError:
        stderr = (run.output / f'{number:03d}.stderr').read_text()
        support.require('native input owner requires the native atomic backend' in stderr
                        and 'aborting due to 1 previous error' in stderr,
                        'direct task_owner build without native-atomics must hit only the compile guard')
    else:
        raise RuntimeError('direct task_owner build without native-atomics unexpectedly compiled')


def start_failure(run, workspace, graph, label, *, control=False):
    build = load('failure_build', workspace / 'tests/phased_reader/physical/build.py')
    fake = run.output / (label + '-board.o')
    run.run([run.tools['clang++'], '--no-default-config', '-x', 'c', '-std=c11', '-Wall',
             '-Wextra', '-Werror', '-O1', '-g', '-I', workspace / 'salamander/board/native',
             '-c', workspace / 'tests/reader_statistics/board_fake.c', '-o', fake], workspace)
    objects = [fake, '-fsanitize=address,undefined', '-fno-sanitize-recover=all', '-lstdc++']
    executable = run.output / label
    run.run([*link_flags(build, run, graph, objects, control=control), *([] if control else ['-Copt-level=s']),
             '-Dwarnings', '--cfg', 'feature="dev-usb"', '--crate-name=start_failure',
             workspace / 'tests/reader_startup/start_failure.rs', '-o', executable], workspace)
    return executable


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
             workspace / 'tests/reader_startup/board_leaves.rs', '-o', executable], workspace)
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
     '        newt_c3_board::withhold_console();\n', '',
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


def nvs_leaves_graph(run, workspace, support, target_name='nvs-leaves-target'):
    clock = load('failure_clock', workspace / 'tests/board/clock/recipe.py')
    target = run.output / target_name
    run.cargo(workspace, target, 'build', '--release', '--lib', '-p', 'newt-nvs-guard',
              '--target', 'x86_64-unknown-linux-gnu')
    return target, clock.rlibs(target / 'x86_64-unknown-linux-gnu/release/deps', support.require)


def nvs_sdk_leaves(run, workspace, graph, label, *, control=False):
    build = load('failure_build', workspace / 'tests/phased_reader/physical/build.py')
    # Place executables in a subdirectory so receipt cleanup retains only logs and RESULT.json.
    bin_dir = run.output / 'nvs-sdk-leaves-bin'
    bin_dir.mkdir(exist_ok=True)
    executable = bin_dir / label
    flags = [arg for arg in link_flags(build, run, graph, [], control=control) if arg != '-Copt-level=0']
    run.run([*flags, '-Copt-level=s',
             *([] if control else ['-Dwarnings']),
             '--crate-name=nvs_sdk_leaves',
             workspace / 'tests/reader_startup/nvs_sdk_leaves.rs', '-o', executable], workspace)
    return executable


NVS_SDK_LEAF_CONTROLS = (
    ('nvs-sdk-ready-inverted', 'salamander/nvs_guard/sdk.rs', True,
     '    unsafe { newt_nvs_ready() != 0 }\n',
     '    unsafe { newt_nvs_ready() == 0 }\n',
     'newt_nvs_guard::sdk::storage_ready must match newt_nvs_ready != 0'),
    ('nvs-sdk-issue-zeroed', 'salamander/nvs_guard/sdk.rs', True,
     '    unsafe { newt_nvs_issue() }\n',
     '    let _ = newt_nvs_issue; 0\n',
     'newt_nvs_guard::sdk::storage_issue must forward exact NvsIssue byte'),
    ('nvs-sdk-open-readonly-inverted', 'salamander/nvs_guard/sdk.rs', True,
     '    unsafe { newt_nvs_open(name.as_ptr(), u8::from(readonly), handle) }\n',
     '    unsafe { newt_nvs_open(name.as_ptr(), u8::from(!readonly), handle) }\n',
     'newt_nvs_guard::sdk::open RW must succeed and return handle'),
    ('nvs-sdk-close-dropped', 'salamander/nvs_guard/sdk.rs', True,
     '    unsafe { newt_nvs_close(handle) }\n',
     '    let _ = (handle, newt_nvs_close);\n',
     'Salamander get_blob/erase_key/close must forward exact arguments'),
    ('nvs-sdk-invalid-length-changed', 'salamander/nvs_guard/sdk.rs', True,
     'pub const INVALID_LENGTH: i32 = 0x110c;\n',
     'pub const INVALID_LENGTH: i32 = 0x1102;\n',
     'newt_nvs_guard::sdk::INVALID_LENGTH must match ESP_ERR_NVS_INVALID_LENGTH (0x110c)'),
    ('nvs-sdk-get-capacity-guard-removed', 'salamander/nvs_guard/sdk.rs', True,
     '    if output.as_ref().is_some_and(|buffer| *size > buffer.len()) {\n        return INVALID_LENGTH;\n    }\n',
     '    if false && output.as_ref().is_some_and(|buffer| *size > buffer.len()) {\n        return INVALID_LENGTH;\n    }\n',
     'get_blob must reject oversized *size with INVALID_LENGTH before calling newt_nvs_get'),
    ('nvs-sdk-get-error-dropped', 'salamander/nvs_guard/sdk.rs', True,
     '    unsafe { newt_nvs_get(handle, key.as_ptr(), pointer, size) }\n',
     '    let _ = unsafe { newt_nvs_get(handle, key.as_ptr(), pointer, size) }; 0\n',
     'newt_nvs_guard::sdk::get_blob on opened handle must propagate native error codes verbatim'),
    ('nvs-sdk-set-dropped', 'salamander/nvs_guard/sdk.rs', True,
     '    unsafe { newt_nvs_set(handle, key.as_ptr(), bytes.as_ptr().cast(), bytes.len()) }\n',
     '    let _ = (handle, key, bytes, newt_nvs_set); 0\n',
     'Salamander open/set_blob/commit must forward exact arguments'),
    ('nvs-sdk-commit-dropped', 'salamander/nvs_guard/sdk.rs', True,
     '    unsafe { newt_nvs_commit(handle) }\n',
     '    let _ = (handle, newt_nvs_commit); 0\n',
     'Salamander open/set_blob/commit must forward exact arguments'),
    ('nvs-sdk-erase-dropped', 'salamander/nvs_guard/sdk.rs', True,
     '    unsafe { newt_nvs_erase(handle, key.as_ptr()) }\n',
     '    let _ = (handle, key, newt_nvs_erase); 0\n',
     'Salamander get_blob/erase_key/close must forward exact arguments'),
    ('firmware-leaf-open-readonly-dropped', 'firmware/nvs/sdk/leaf.rs', False,
     '    NativeError::from_code(unsafe { newt_nvs_guard::sdk::open(name, readonly, handle) })\n',
     '    let _ = readonly; NativeError::from_code(unsafe { newt_nvs_guard::sdk::open(name, false, handle) })\n',
     'Sdk552 RO open of missing namespace must forward readonly=true and map NOT_FOUND'),
    ('firmware-leaf-commit-skipped', 'firmware/nvs/sdk/leaf.rs', False,
     '    NativeError::from_code(unsafe { newt_nvs_guard::sdk::commit(handle) })\n',
     '    let _ = handle; Ok(())\n',
     'NvsBlobBackend over Sdk552 must execute ready/open/set/commit/close'),
    ('firmware-leaf-issue-zeroed', 'firmware/nvs/sdk/leaf.rs', False,
     '    unsafe { newt_nvs_guard::sdk::storage_issue() }\n',
     '    0\n',
     'Sdk552::storage_issue must forward through leaf to newt_nvs_guard::sdk::storage_issue'),
)


def check_nvs_sdk_leaves(run, workspace, support, controls):
    _, nvs_graph = nvs_leaves_graph(run, workspace, support)
    program = nvs_sdk_leaves(run, workspace, nvs_graph, 'nvs-sdk-leaves')
    run.run([program], workspace)
    killed = []
    if controls:
        prev_rustflags = run.env.get('RUSTFLAGS')
        control_workspace = run.output / 'nvs-sdk-leaves-controls' / 'rust'
        shutil.copytree(workspace, control_workspace)
        for name, relpath, rebuild_crate, old, new, witness in NVS_SDK_LEAF_CONTROLS:
            source = control_workspace / relpath
            text = source.read_text()
            support.require(text.count(old) == 1, f'control {name}: one causal mutation anchor')
            source.write_text(text.replace(old, new, 1))
            try:
                if rebuild_crate:
                    run.env['RUSTFLAGS'] = '-Ccodegen-units=1'
                    _, graph = nvs_leaves_graph(run, control_workspace, support, 'nvs-sdk-leaves-control-target')
                else:
                    graph = nvs_graph
                mutant_program = nvs_sdk_leaves(run, control_workspace, graph, 'nvs-' + name, control=True)
                number = len(run.commands)
                try:
                    run.run([mutant_program], control_workspace)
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


def board_crate_graph(run, workspace, support, target_name='board-leaves-target'):
    clock = load('failure_clock', workspace / 'tests/board/clock/recipe.py')
    target = run.output / target_name
    run.cargo(workspace, target, 'build', '--release', '--lib', '-p', 'newt-c3-board',
              '--target', 'x86_64-unknown-linux-gnu')
    return target, clock.rlibs(target / 'x86_64-unknown-linux-gnu/release/deps', support.require)


def check_board_layout_guard(run, control_workspace, support, target_name, guard):
    """Prove Salamander's compile-time layout assertions reject layout drift."""
    name, relpath, replacements, witnesses, failure_message = guard
    source = control_workspace / relpath
    text = source.read_text()
    mutated = text
    for old, new in replacements:
        support.require(mutated.count(old) == 1, f'control {name}: exact layout anchor')
        mutated = mutated.replace(old, new, 1)
    source.write_text(mutated)
    number = len(run.commands)
    try:
        try:
            board_crate_graph(run, control_workspace, support, target_name)
        except RuntimeError:
            stderr = (run.output / f'{number:03d}.stderr').read_text()
            support.require(any(witness in stderr for witness in witnesses), failure_message)
            return name
        else:
            raise RuntimeError('mutation survived: ' + name)
    finally:
        source.write_text(text)


def run_board_leaf_controls(run, workspace, support, base_graph, suite, layout_guard, items, compile_program):
    prev_rustflags = run.env.get('RUSTFLAGS')
    control_workspace = run.output / f'{suite}-controls' / 'rust'
    target_name = f'{suite}-control-target'
    shutil.copytree(workspace, control_workspace)
    try:
        run.env['RUSTFLAGS'] = '-Ccodegen-units=1'
        killed = ([check_board_layout_guard(run, control_workspace, support, target_name, layout_guard)]
                  if layout_guard is not None else [])
        for item in items:
            name, relpath, rebuild_crate, old, new, witness = item[:6]
            case = item[6] if len(item) > 6 else None
            source = control_workspace / relpath
            text = source.read_text()
            support.require(text.count(old) == 1, f'control {name}: one causal mutation anchor')
            source.write_text(text.replace(old, new, 1))
            try:
                if rebuild_crate:
                    _, graph = board_crate_graph(run, control_workspace, support, target_name)
                else:
                    graph = base_graph
                mutant_program = compile_program(control_workspace, graph, name)
                number = len(run.commands)
                try:
                    run.run([mutant_program, case] if case else [mutant_program], control_workspace)
                except RuntimeError:
                    stderr = (run.output / f'{number:03d}.stderr').read_text()
                    support.require('panicked at ' in stderr and witness in stderr,
                                    f'control {name}: runtime assertion required for mutation kill')
                    killed.append(name)
                else:
                    raise RuntimeError('mutation survived: ' + name)
            finally:
                source.write_text(text)
        return killed
    finally:
        if prev_rustflags is not None:
            run.env['RUSTFLAGS'] = prev_rustflags


def sha256_leaves(run, workspace, graph, label, *, control=False):
    build = load('failure_build', workspace / 'tests/phased_reader/physical/build.py')
    bin_dir = run.output / 'sha256-leaves-bin'
    bin_dir.mkdir(exist_ok=True)
    executable = bin_dir / label
    flags = [arg for arg in link_flags(build, run, graph, [], control=control) if arg != '-Copt-level=0']
    run.run([*flags, '-Copt-level=s',
             *([] if control else ['-Dwarnings']),
             '--crate-name=sha256_leaves',
             workspace / 'tests/reader_startup/sha256_leaves.rs', '-o', executable], workspace)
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
             workspace / 'tests/reader_startup/wifi_memory_leaves.rs', '-o', executable], workspace)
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
    wifi_station = load('reader_startup_wifi_station', ROOT / 'tests/reader_startup_wifi_station.py')
    return wifi_station.check_wifi_station_leaves(
        sys.modules[__name__], run, workspace, support, board_target, board_graph, fake, controls)


def check_update_https_leaves(run, workspace, support, board_target, board_graph, fake, controls):
    update_https = load('reader_startup_update_https', ROOT / 'tests/reader_startup_update_https.py')
    return update_https.check_update_https_leaves(
        sys.modules[__name__], run, workspace, support, board_target, board_graph, fake, controls)


def prove(run, workspace, support):
    run.env['RUSTFLAGS'] = '-Dwarnings -Ccodegen-units=1'
    graph = startup_graph(run, workspace, support, 'startup-target')
    fake, objects = startup_natives(run, workspace, support)
    run.run([startup(run, workspace, graph, [fake, *objects], 'startup')], workspace)
    controls = gate_tier.negative_controls(__file__)
    failure_target, failures = start_failure_graph(run, workspace, support)
    check_native_atomic_guard(run, workspace, support, failure_target, failures)
    failure_program = start_failure(run, workspace, failures, 'start-failure')
    for case in ('panel', 'no-panel'):
        run.run([failure_program, case], workspace)
    killed = check_board_leaves(run, workspace, support, failures, fake, controls)
    killed += check_nvs_sdk_leaves(run, workspace, support, controls)
    board_target, board_graph = board_crate_graph(run, workspace, support)
    killed += check_sha256_leaves(run, workspace, support, board_graph, controls)
    killed += check_wifi_memory_leaves(run, workspace, support, board_graph, controls)
    killed += check_wifi_station_leaves(run, workspace, support, board_target, board_graph, fake, controls)
    killed += check_update_https_leaves(run, workspace, support, board_target, board_graph, fake, controls)
    if controls:
        for control in json.loads((workspace / 'tests/reader_startup/controls.json').read_text()):
            name = control['name']
            mutant = run.output / name / 'rust'
            shutil.copytree(workspace, mutant)
            source = mutant / control['file']
            text = source.read_text()
            support.require(text.count(control['old']) == 1, 'one causal mutation anchor')
            source.write_text(text.replace(control['old'], control['new'], 1))
            # Compilation must succeed separately; only the asserted runtime
            # witness may kill a mutation, never a compiler or transport error.
            kind = control.get('kind')
            # A startup or start-failure mutation touches only the program's own
            # sources, so it reuses the unmutated crate graph. A startup-crate
            # mutation rebuilds the graph in its own target, so the shared one
            # stays unmutated (rlib names do not depend on the tree's path).
            if kind == 'startup':
                program = startup(run, mutant, graph, [fake, *objects], 'startup-' + name, control=True)
            elif kind == 'startup-crate':
                program = startup(run, mutant, startup_graph(run, mutant, support, name + '-target'),
                                  [fake, *objects], 'startup-' + name, control=True)
            else:
                program = start_failure(run, mutant, failures, 'start-failure-' + name, control=True)
            arguments = [program, control['case']] if kind == 'start-failure' else [program]
            number = len(run.commands)
            try:
                run.run(arguments, mutant)
            except RuntimeError:
                stderr = (run.output / f'{number:03d}.stderr').read_text()
                support.require('panicked at ' in stderr
                                and control['witness'] in stderr,
                                'runtime assertion required for mutation kill')
                killed.append(name)
            else:
                raise RuntimeError('mutation survived: ' + name)
    return dict(host_startup=True, hardware=False, controls=killed)


def in_sealed_copy(prove, evidence):
    """Run `prove(run, workspace, support)` over a sealed copy of rust/, keeping
    small command logs and a RESULT.json under .build/`evidence`."""
    support = load('startup_support', ROOT / 'rust/tests/inflate/run_support.py')
    support.install_signal_handlers()
    evidence = ROOT / '.build' / evidence
    evidence.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='run-', dir=evidence) as directory:
        output = Path(directory)
        sources = output / 'sources'
        workspace = sources / 'rust'
        sources.mkdir()
        original = support.SourceSeal(ROOT / 'rust')
        header = ROOT / 'rust/firmware/native/firmware_version.h'
        header_before = header.read_bytes()
        shutil.copytree(ROOT / 'rust', workspace, ignore=shutil.ignore_patterns('target', '__pycache__'))
        sealed = support.SourceSeal(sources)
        class SealedRun(support.Run):
            def run(self, *args, **kwargs):
                with support.source_commands([original, sealed]):
                    return super().run(*args, **kwargs)
        run = SealedRun(output, support.verify_tools(), time.monotonic() + 600)
        result = dict(complete=False, hardware=False)
        try:
            result.update(prove(run, workspace, support), complete=True)
        finally:
            original.close()
            sealed.close()
            support.require(header.read_bytes() == header_before, 'version header changed')
            support.require(run.tools == support.verify_tools(), 'shared tools changed during the check')
            result['commands'] = run.commands
            # Keep small command logs and receipts; discard generated trees.
            retained = evidence / output.name
            retained = retained.with_name(retained.name + '-receipt')
            retained.mkdir()
            for path in output.iterdir():
                if path.is_file():
                    shutil.copy2(path, retained / path.name)
            (retained / 'RESULT.json').write_text(json.dumps(result, indent=2) + '\n')


def main():
    in_sealed_copy(prove, 'reader-startup-evidence')
    print('PASS reader startup: durable settings, resume target, start failures and selected controls')


if __name__ == '__main__':
    main()
