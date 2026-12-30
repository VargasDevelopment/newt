"""Wi-Fi station/join/crypto Salamander leaf tests, compile-fail lifetime/nesting
guards, and causal negative controls for `tests/salamander_board_leaves_test.py`."""
import shutil

from wifi_network_select import check_selector


WIFI_STATION_LEAF_CONTROLS = (
    ('wifi-scan-stop-dropped', 'salamander/board/wifi_station/scan.rs', True,
     'let stopped = !started || newt_wifi_scan_stop() == 0;', 'let stopped = true;',
     'timeout and cancellation must stop, clear and detach', 'leaves'),
    ('wifi-scan-clear-dropped', 'salamander/board/wifi_station/scan.rs', True,
     'let cleared = super::clear_ap_list() == 0;', 'let cleared = true;',
     'timeout and cancellation must stop, clear and detach', 'leaves'),
    ('wifi-scan-unobserve-dropped', 'salamander/board/wifi_station/scan.rs', True,
     'let detached = !registered || newt_wifi_scan_unobserve() == 0;', 'let detached = true;',
     'timeout and cancellation must stop, clear and detach', 'leaves'),
    ('wifi-station-fence-inverted', 'salamander/board/wifi_station.rs', True,
     '    unsafe { newt_wifi_fence(u8::from(raised)) }\n',
     '    unsafe { newt_wifi_fence(u8::from(!raised)) }\n',
     'newt_c3_board::wifi_station::fence(true) must raise fence and fenced must report true',
     'leaves'),
    ('wifi-station-fenced-inverted', 'salamander/board/wifi_station.rs', True,
     '    unsafe { newt_wifi_fenced() != 0 }\n',
     '    unsafe { newt_wifi_fenced() == 0 }\n',
     'newt_c3_board::wifi_station::fence(true) must raise fence and fenced must report true',
     'leaves'),
    ('wifi-station-refusals-swapped', 'salamander/board/wifi_station.rs', True,
     '    (u32::from(counts[0]), u32::from(counts[1]))\n',
     '    (u32::from(counts[1]), u32::from(counts[0]))\n',
     'newt_c3_board::wifi_station::refusals must map [opens, writes] in order',
     'leaves'),
    ('wifi-station-scan-record-clobbers-open', 'salamander/board/wifi_station.rs', True,
     '    if result == 0 {\n        *open = raw_open != 0;\n    }\n',
     '    *open = raw_open != 0;\n',
     "scan_record must preserve caller's open flag unchanged when native returns non-zero",
     'leaves'),
    ('wifi-station-sha256-error-ignored', 'salamander/board/wifi_station.rs', True,
     '    unsafe { newt_wifi_sha256(input.as_ptr(), input.len(), output.as_mut_ptr()) == 0 }\n',
     '    let _ = unsafe { newt_wifi_sha256(input.as_ptr(), input.len(), output.as_mut_ptr()) }; true\n',
     'newt_c3_board::wifi_station::sha256 must return false on non-zero status',
     'leaves'),
    ('wifi-station-gcm-seal-error-ignored', 'salamander/board/wifi_station.rs', True,
     '            plain.as_ptr(), cipher.as_mut_ptr(), tag.as_mut_ptr(),\n        ) == 0\n',
     '            plain.as_ptr(), cipher.as_mut_ptr(), tag.as_mut_ptr(),\n        ) >= -1000\n',
     'newt_c3_board::wifi_station::gcm_seal must return false on non-zero status',
     'leaves'),
    ('wifi-station-gcm-open-error-ignored', 'salamander/board/wifi_station.rs', True,
     '            cipher.as_ptr(), tag.as_ptr(), plain.as_mut_ptr(),\n        ) == 0\n',
     '            cipher.as_ptr(), tag.as_ptr(), plain.as_mut_ptr(),\n        ) >= -1000\n',
     'newt_c3_board::wifi_station::gcm_open must return false on non-zero status',
     'leaves'),
    ('wifi-station-prepare-size-guard-removed', 'salamander/board/wifi_station.rs', True,
     '        if size > password.len() || !name.iter().any(|&b| b == 0) {\n',
     '        if !name.iter().any(|&b| b == 0) {\n',
     'newt_wifi_join_prepare must never be called with size > 64',
     'leaves'),
    ('wifi-station-prepare-nul-guard-removed', 'salamander/board/wifi_station.rs', True,
     '        if size > password.len() || !name.iter().any(|&b| b == 0) {\n',
     '        if size > password.len() {\n',
     'newt_wifi_join_prepare must never be called with unterminated SSID',
     'leaves'),
    ('update-native-prepare-stop-dropped', 'firmware/update_native.rs', False,
     '        if !unsafe { self.token.prepare_config(name, password, size) } {\n            crate::stop();\n        }\n',
     '        let _ = unsafe { self.token.prepare_config(name, password, size) };\n',
     'JoinScope::prepare_config must call stop() on password size > 64',
     'stop-invalid-password-size'),
    ('update-native-create-station-oneshot-dropped', 'firmware/update_native.rs', False,
     '        if self.state & STATION_CREATED != 0 {\n            return false;\n        }\n',
     '        let _ = STATION_CREATED;\n',
     'JoinScope::create_default_station must be one-shot per join scope after observed join events',
     'leaves'),
    ('update-native-delete-loop-clears-station-bit', 'firmware/update_native.rs', False,
     '        self.state &= !(WIFI_REG | IP_REG);\n',
     '        self.state = 0;\n',
     'delete_default_event_loop must preserve STATION_CREATED so station cannot be recreated in same scope',
     'leaves'),
    ('update-native-delete-loop-clear-dropped', 'firmware/update_native.rs', False,
     '    if result == 0 {\n        self.state &= !(WIFI_REG | IP_REG);\n    }\n',
     '    let _ = result;\n',
     'unexpected crate::stop() during normal execution',
     'leaves'),
    ('update-native-delete-loop-clears-on-error', 'firmware/update_native.rs', False,
     '    if result == 0 {\n        self.state &= !(WIFI_REG | IP_REG);\n    }\n',
     '    self.state &= !(WIFI_REG | IP_REG);\n',
     'JoinScope::drop must call stop() when delete_default_event_loop and unregister both fail',
     'stop-drop-failed-delete-loop-and-unregister'),
    ('update-native-drop-wipe-dropped', 'firmware/update_native.rs', False,
     '        self.wipe_prepared_config();\n',
     '',
     'JoinScope::drop must wipe config, destroy station, unregister IP, then unregister Wi-Fi on early return',
     'leaves'),
    ('update-native-drop-destroy-station-dropped', 'firmware/update_native.rs', False,
     '        self.destroy_default_station();\n',
     '',
     'JoinScope::drop must wipe config, destroy station, unregister IP, then unregister Wi-Fi on early return',
     'leaves'),
    ('update-native-drop-unregister-ip-dropped', 'firmware/update_native.rs', False,
     '            if unsafe { wifi_station::unregister_ip() } == 0 {\n'
     '                left &= !IP_REG;\n'
     '            }\n',
     '            left |= 0;\n',
     'unexpected crate::stop() during normal execution',
     'leaves'),
    ('update-native-drop-unregister-wifi-dropped', 'firmware/update_native.rs', False,
     '            if unsafe { wifi_station::unregister_wifi() } != 0 {\n'
     '                crate::stop();\n'
     '            }\n',
     '            let _ = left;\n',
     'JoinScope::drop must wipe config, destroy station, unregister IP, then unregister Wi-Fi on early return',
     'leaves'),
    ('update-native-drop-failed-ip-stop-dropped', 'firmware/update_native.rs', False,
     '        if left & IP_REG != 0 {\n            crate::stop();\n        }\n',
     '        let _ = left;\n',
     'JoinScope::drop must call stop() when IP observer unregister fails',
     'stop-drop-failed-unregister-ip'),
    ('update-native-drop-failed-wifi-stop-dropped', 'firmware/update_native.rs', False,
     '            if unsafe { wifi_station::unregister_wifi() } != 0 {\n'
     '                crate::stop();\n'
     '            }\n',
     '            let _ = unsafe { wifi_station::unregister_wifi() };\n',
     'JoinScope::drop must call stop() when Wi-Fi observer unregister fails',
     'stop-drop-failed-unregister-wifi'),
)


def wifi_station_leaves(owner, run, workspace, graph, fake, label, *, control=False):
    build = owner.load('failure_build', workspace / 'tests/phased_reader/physical/build.py')
    bin_dir = run.output / 'wifi-station-leaves-bin'
    bin_dir.mkdir(exist_ok=True)
    executable = bin_dir / label
    objects = [fake, '-fsanitize=address,undefined', '-fno-sanitize-recover=all', '-lstdc++']
    flags = [arg for arg in owner.link_flags(build, run, graph, objects, control=control) if arg != '-Copt-level=0']
    run.run([*flags, '-Copt-level=s',
             *([] if control else ['-Dwarnings']),
             '--crate-name=wifi_station_leaves',
             workspace / 'tests/salamander_board_leaves/wifi_station_leaves.rs', '-o', executable], workspace)
    return executable


def compile_wifi_station_probe(run, workspace, target, graph, name, source_text, *, with_core=False, control=False):
    probe_dir = run.output / 'wifi-station-probes'
    probe_dir.mkdir(exist_ok=True)
    source = probe_dir / f'{name}.rs'
    source.write_text(source_text)
    deps = target / 'x86_64-unknown-linux-gnu/release/deps'
    cmd = [
        run.tools['rustc'], '--edition=2024', '--crate-type=lib', '--emit=metadata',
        f'--crate-name=wifi_station_probe_{name.replace("-", "_")}',
        '--target=x86_64-unknown-linux-gnu', '-Cpanic=abort',
        *([] if control else ['-Dwarnings']),
        '-L', 'dependency=' + str(deps),
        '--extern', 'newt_c3_board=' + str(graph['newt_c3_board']),
        *(['--extern', 'newt_core=' + str(graph['newt_core'])] if with_core else []),
        source, '-o', probe_dir / f'{name}.rmeta',
    ]
    run.run(cmd, workspace)


def update_native_probe_prelude(workspace):
    adapter = (workspace / 'firmware/update_native.rs').as_posix()
    fixture = (workspace / 'tests/salamander_board_leaves/wifi_station_fixture.rs').as_posix()
    return (
        f'#[allow(dead_code)] #[path = "{adapter}"] pub mod update_native;\n'
        'pub(crate) fn stop() -> ! { loop {} }\n'
        f'include!("{fixture}");\n'
    )


def check_wifi_station_compile_guards(owner, run, workspace, support, board_target, board_graph, controls):
    token_valid_src = (
        'use newt_c3_board::wifi_station;\n'
        'pub fn ok() -> u16 {\n'
        '    unsafe { wifi_station::with_join(|t| t.disconnect_reason()) }\n'
        '}\n'
    )
    token_escape_src = (
        'use newt_c3_board::wifi_station::{self, JoinToken};\n'
        'pub fn escape<\'a>(_borrow: &\'a mut u8) -> JoinToken<\'a> {\n'
        '    unsafe { wifi_station::with_join(|t| t) }\n'
        '}\n'
    )
    prelude = update_native_probe_prelude(workspace)
    scope_valid_src = (
        prelude
        + 'use crate::update_native::Sdk;\n'
        + 'use crate::update_radio::Ports;\n'
        + 'pub fn ok(sdk: &mut Sdk) -> u32 { sdk.with_join(|s| s.millis()) }\n'
    )
    scope_escape_src = (
        prelude
        + 'use crate::update_native::{JoinScope, Sdk};\n'
        + 'pub(crate) fn escape<\'a>(sdk: &\'a mut Sdk) -> &\'a mut JoinScope<\'a> {\n'
        + '    sdk.with_join(|s| s)\n'
        + '}\n'
    )
    scope_nested_src = (
        prelude
        + 'use crate::update_native::Sdk;\n'
        + 'pub fn nested(sdk: &mut Sdk) {\n'
        + '    sdk.with_join(|s| s.with_join(|_| ()))\n'
        + '}\n'
    )

    compile_wifi_station_probe(run, workspace, board_target, board_graph, 'token-valid', token_valid_src)
    compile_wifi_station_probe(run, workspace, board_target, board_graph, 'scope-valid', scope_valid_src, with_core=True)

    for probe_name, probe_src, with_core, expected_tokens in (
        ('token-escape', token_escape_src, False, ('lifetime may not live long enough', 'does not live long enough', 'borrowed data escapes')),
        ('scope-escape', scope_escape_src, True, ('lifetime may not live long enough', 'does not live long enough', 'borrowed data escapes')),
        ('scope-nested', scope_nested_src, True, ('no method named `with_join` found',)),
    ):
        number = len(run.commands)
        try:
            compile_wifi_station_probe(run, workspace, board_target, board_graph, probe_name, probe_src, with_core=with_core)
        except RuntimeError:
            stderr = (run.output / f'{number:03d}.stderr').read_text()
            support.require(any(tok in stderr for tok in expected_tokens),
                            f'wifi_station compile guard {probe_name} must fail with expected diagnostic')
        else:
            raise RuntimeError(f'wifi_station compile guard {probe_name} unexpectedly compiled')

    if not controls:
        return []

    killed = []
    prev_rustflags = run.env.get('RUSTFLAGS')
    control_workspace = run.output / 'wifi-station-compile-controls' / 'rust'
    shutil.copytree(workspace, control_workspace)
    control_prelude = update_native_probe_prelude(control_workspace)
    control_scope_escape = (
        control_prelude
        + 'use crate::update_native::{JoinScope, Sdk};\n'
        + 'pub(crate) fn escape<\'a>(sdk: &\'a mut Sdk) -> &\'a mut JoinScope<\'a> {\n'
        + '    sdk.with_join(|s| s)\n'
        + '}\n'
    )
    control_scope_nested = (
        control_prelude
        + 'use crate::update_native::Sdk;\n'
        + 'pub fn nested(sdk: &mut Sdk) {\n'
        + '    sdk.with_join(|s| s.with_join(|_| ()))\n'
        + '}\n'
    )
    try:
        run.env['RUSTFLAGS'] = '-Ccodegen-units=1'
        for name, relpath, rebuild_board, with_core, probe_src, replacements in (
            ('wifi-station-with-join-lifetime-weakened', 'salamander/board/wifi_station.rs', True, False, token_escape_src, (
                ("pub unsafe fn with_join<R, F>(work: F) -> R\nwhere\n    F: for<'scope> FnOnce(JoinToken<'scope>) -> R,\n",
                 "pub unsafe fn with_join<'a, R, F>(work: F) -> R\nwhere\n    F: FnOnce(JoinToken<'a>) -> R,\n"),
                ("    unsafe extern \"C\" fn invoke<F, R>(slot: *mut c_void, native: *mut c_void)\n    where\n        F: for<'scope> FnOnce(JoinToken<'scope>) -> R,\n",
                 "    unsafe extern \"C\" fn invoke<'a, F, R>(slot: *mut c_void, native: *mut c_void)\n    where\n        F: FnOnce(JoinToken<'a>) -> R,\n"),
                ("    unsafe { newt_wifi_with_join(core::ptr::from_mut(&mut slot).cast(), invoke::<F, R>); }\n",
                 "    unsafe { newt_wifi_with_join(core::ptr::from_mut(&mut slot).cast(), invoke::<'a, F, R>); }\n"),
            )),
            ('update-native-with-join-lifetime-weakened', 'firmware/update_native.rs', False, True, control_scope_escape, (
                ("    pub(crate) fn with_join<R, F>(&mut self, work: F) -> R\n    where\n        F: for<'scope> FnOnce(&mut JoinScope<'scope>) -> R,\n",
                 "    pub(crate) fn with_join<'a, R, F>(&'a mut self, work: F) -> R\n    where\n        F: FnOnce(&'a mut JoinScope<'a>) -> R,\n"),
                ("                work(&mut scope)\n",
                 "                work(unsafe { &mut *(core::ptr::from_mut(&mut scope) as *mut JoinScope<'a>) })\n"),
            )),
            ('update-native-nested-with-join-exposed', 'firmware/update_native.rs', False, True, control_scope_nested, (
                ("pub(crate) struct JoinScope<'scope> {\n",
                 "impl JoinScope<'_> {\n    pub(crate) fn with_join<R, F>(&mut self, work: F) -> R where F: FnOnce(&mut Self) -> R { work(self) }\n}\npub(crate) struct JoinScope<'scope> {\n"),
            )),
        ):
            source = control_workspace / relpath
            original = source.read_text()
            mutated = original
            for old, new in replacements:
                support.require(mutated.count(old) == 1, f'control {name}: one causal mutation anchor')
                mutated = mutated.replace(old, new, 1)
            source.write_text(mutated)
            try:
                if rebuild_board:
                    target, graph = owner.board_crate_graph(run, control_workspace, support, 'wifi-station-compile-control-target')
                else:
                    target, graph = board_target, board_graph
                compile_wifi_station_probe(run, control_workspace, target, graph, name, probe_src,
                                           with_core=with_core, control=True)
                killed.append(name)
            finally:
                source.write_text(original)
    finally:
        if prev_rustflags is not None:
            run.env['RUSTFLAGS'] = prev_rustflags
    return killed


def check_wifi_station_leaves(owner, run, workspace, support, board_target, board_graph, fake, controls):
    killed = check_selector(run, workspace, support, controls)
    killed += check_wifi_station_compile_guards(owner, run, workspace, support, board_target, board_graph, controls)
    program = wifi_station_leaves(owner, run, workspace, board_graph, fake, 'wifi-station-leaves')
    for case in (
        'leaves',
        'stop-invalid-password-size',
        'stop-unterminated-ssid',
        'stop-drop-failed-unregister-ip',
        'stop-drop-failed-unregister-wifi',
        'stop-drop-failed-delete-loop-and-unregister',
    ):
        run.run([program, case], workspace)
    if not controls:
        return killed
    killed += owner.run_board_leaf_controls(
        run, workspace, support, board_graph, 'wifi-station-leaves', None,
        WIFI_STATION_LEAF_CONTROLS,
        lambda ws, g, name: wifi_station_leaves(owner, run, ws, g, fake, 'station-' + name, control=True))
    return killed
