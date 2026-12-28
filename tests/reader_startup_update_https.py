"""HTTPS, `esp_timer` sweep, header callback, and TLS-frame Salamander leaf
tests, compile-fail guards, and causal negative controls for
`tests/salamander_update_https_test.py`."""

UPDATE_HTTPS_LEAF_CONTROLS = (
    ('https-header-cap-raised', 'salamander/board/update_https.rs', True,
     '    if headers.bytes > HEADER_CAP_BYTES {\n',
     '    if headers.bytes > HEADER_CAP_BYTES + 1 {\n',
     'headers of exact 16 KiB + 1 bytes must set cut',
     'leaves'),
    ('https-header-cap-inclusive', 'salamander/board/update_https.rs', True,
     '    if headers.bytes > HEADER_CAP_BYTES {\n',
     '    if headers.bytes >= HEADER_CAP_BYTES {\n',
     'exact 16 KiB total headers must not set cut',
     'leaves'),
    ('https-header-date-skipped', 'salamander/board/update_https.rs', True,
     '        headers.head.date = parse_http_date(Some(value));\n',
     '        let _ = (value, parse_http_date);\n',
     'newt_https_note_header must parse Date case-insensitively',
     'leaves'),
    ('https-header-location-dup-overwrites', 'salamander/board/update_https.rs', True,
     '    if first && text.len() < headers.location.len() {\n',
     '    if text.len() < headers.location.len() {\n',
     'duplicate Location header must set location_cut',
     'leaves'),
    ('https-header-detach-halt-dropped', 'salamander/board/update_https.rs', True,
     '            (self.halt)();\n',
     '            let _ = self.halt;\n',
     'fetch_headers must call app_power::stop when detach fails',
     'stop-detach-failure'),
    ('https-client-close-omits-http-close', 'salamander/board/update_https.rs', True,
     '            nh_http_close(self.raw.as_ptr());\n',
     '            let _ = nh_http_close;\n',
     'HttpClient lifecycle and close must execute nh_http_close before nh_http_cleanup and detach before status',
     'leaves'),
    ('https-client-close-omits-http-cleanup', 'salamander/board/update_https.rs', True,
     '            nh_http_cleanup(self.raw.as_ptr());\n',
     '            let _ = nh_http_cleanup;\n',
     'HttpClient lifecycle and close must execute nh_http_close before nh_http_cleanup and detach before status',
     'leaves'),
    ('https-fw-limit-start-fail-leak', 'firmware/update_https.rs', False,
     '            if !unsafe { timer.start_periodic(1_000_000) } { self.stop_sweep(); }\n',
     '            let _ = unsafe { timer.start_periodic(1_000_000) };\n',
     'Https::limit must stop and delete timer when start_periodic fails',
     'leaves'),
    ('https-tls-lend-matches-guard-dropped', 'salamander/board/tls_frame.rs', True,
     '    if !matches(frame) {\n        return false;\n    }\n',
     '    let _ = matches(frame);\n',
     'tls_frame::lend must return false for non-BSS frame',
     'leaves'),
    ('https-tls-calloc-frame-bound-dropped', 'salamander/board/tls_frame.rs', True,
     '            if bytes != 0 && bytes <= FRAME_BYTES {\n',
     '            if bytes != 0 && bytes <= usize::MAX {\n',
     'requests > FRAME_BYTES must bypass nh_tls_malloc',
     'leaves'),
    ('https-tls-calloc-zero-dropped', 'salamander/board/tls_frame.rs', True,
     '                    unsafe { ptr::write_bytes(result.cast::<u8>(), 0, bytes); }\n',
     '                    let _ = bytes;\n',
     'calloc must zero exact count * size bytes',
     'leaves'),
    ('https-tls-free-upper-bound-inclusive', 'salamander/board/tls_frame.rs', True,
     '    if address >= base && address - base < FRAME_BYTES {\n',
     '    if address >= base && address - base <= FRAME_BYTES {\n',
     'null, frame - 1, and frame + FRAME_BYTES must route to nh_tls_default_free',
     'leaves'),
    ('https-tls-reclaim-wipe-before-restore', 'salamander/board/tls_frame.rs', True,
     '        let _ = nh_tls_restore();\n        ptr::write_bytes(frame.cast::<u8>(), 0, FRAME_BYTES);\n',
     '        ptr::write_bytes(frame.cast::<u8>(), 0, FRAME_BYTES);\n        let _ = nh_tls_restore();\n',
     'reclaim must call nh_tls_restore BEFORE wiping FRAME_BYTES',
     'leaves'),
    ('https-fw-frame-mismatch-stop-dropped', 'firmware/update_https.rs', False,
     '            if !tls_frame::matches(self.frame.as_ptr()) { crate::app_power::stop(); }\n',
     '            let _ = tls_frame::matches(self.frame.as_ptr());\n',
     'Https::open must call app_power::stop when frame is not BSS logical frame',
     'stop-frame-mismatch'),
    ('https-fw-drop-kept-stop-dropped', 'firmware/update_https.rs', False,
     '        if self.kept { crate::app_power::stop(); }\n',
     '        let _ = self.kept;\n',
     'Https::drop must call app_power::stop when frame remains kept',
     'stop-drop-kept'),
    ('https-fw-drop-skips-close', 'firmware/update_https.rs', False,
     '        self.end_sessions();\n',
     '        self.stop_sweep();\n',
     'Https::drop must close client, attempt reclaim, and halt when active frame remains kept',
     'stop-drop-active-kept'),
    ('https-fw-read-complete-ignored', 'firmware/update_https.rs', False,
     '        if unsafe { client.complete() } { 0 } else { -1 }\n',
     '        let _ = unsafe { client.complete() }; 0\n',
     'read 0 with complete=false must return -1',
     'leaves'),
    ('https-fw-close-reclaim-before-client', 'firmware/update_https.rs', False,
     '        self.close_client();\n        self.reclaim_frame();\n',
     '        self.reclaim_frame();\n        self.close_client();\n',
     'clean reclaim must leave kept == false',
     'leaves'),
)


def update_https_leaves(owner, run, workspace, graph, fake, label, *, control=False):
    build = owner.load('failure_build', workspace / 'tests/phased_reader/physical/build.py')
    bin_dir = run.output / 'update-https-leaves-bin'
    bin_dir.mkdir(exist_ok=True)
    executable = bin_dir / label
    objects = [fake, '-fsanitize=address,undefined', '-fno-sanitize-recover=all', '-lstdc++']
    flags = [arg for arg in owner.link_flags(build, run, graph, objects, control=control) if arg != '-Copt-level=0']
    run.run([*flags, '-Copt-level=s',
             *([] if control else ['-Dwarnings']),
             '--crate-name=update_https_leaves',
             workspace / 'tests/salamander_update_https/update_https_leaves.rs', '-o', executable], workspace)
    return executable


def compile_update_https_probe(run, workspace, target, graph, name, source_text, *, with_core=False):
    probe_dir = run.output / 'update-https-probes'
    probe_dir.mkdir(exist_ok=True)
    source = probe_dir / f'{name}.rs'
    source.write_text(source_text)
    deps = target / 'x86_64-unknown-linux-gnu/release/deps'
    cmd = [
        run.tools['rustc'], '--edition=2024', '--crate-type=lib', '--emit=metadata',
        f'--crate-name=update_https_probe_{name.replace("-", "_")}',
        '--target=x86_64-unknown-linux-gnu', '-Cpanic=abort', '-Dwarnings',
        '-L', 'dependency=' + str(deps),
        '--extern', 'newt_c3_board=' + str(graph['newt_c3_board']),
        *(['--extern', 'newt_core=' + str(graph['newt_core'])] if with_core else []),
        source, '-o', probe_dir / f'{name}.rmeta',
    ]
    run.run(cmd, workspace)


def check_update_https_compile_guards(run, workspace, support, board_target, board_graph):
    adapter = (workspace / 'firmware/update_https.rs').as_posix()
    prelude = (
        f'#[allow(dead_code)] #[path = "{adapter}"] pub mod update_https;\n'
        'pub mod app_power { pub fn stop() -> ! { loop {} } }\n'
        'pub mod update_native { pub struct Sdk; }\n'
    )
    valid_src = (
        prelude
        + 'use newt_core::frame::Frame;\n'
        + 'pub fn ok(frame: &mut Frame, sdk: &mut update_native::Sdk) -> bool { update_https::with_https(frame, sdk, |h, _| h.kept()) }\n'
    )
    compile_update_https_probe(run, workspace, board_target, board_graph, 'https-valid', valid_src, with_core=True)

    probes = (
        ('client-not-send',
         'use newt_c3_board::update_https::HttpClient;\n'
         'fn need_send<T: Send>() {}\n'
         'pub fn check() { need_send::<HttpClient>(); }\n',
         False, ('`Send` is not implemented', 'cannot be sent between threads safely')),
        ('timer-not-send',
         'use newt_c3_board::update_https::SweepTimer;\n'
         'fn need_send<T: Send>() {}\n'
         'pub fn check() { need_send::<SweepTimer>(); }\n',
         False, ('`Send` is not implemented', 'cannot be sent between threads safely')),
        ('https-escape',
         prelude
         + 'use newt_core::frame::Frame;\n'
         + 'pub fn escape<\'a>(frame: &\'a mut Frame, sdk: &mut update_native::Sdk) -> &\'a mut update_https::Https<\'a> {\n'
         + '    update_https::with_https(frame, sdk, |h, _| h)\n'
         + '}\n',
         True, ('lifetime may not live long enough', 'does not live long enough', 'borrowed data escapes')),
    )
    for name, src, with_core, expected_tokens in probes:
        number = len(run.commands)
        try:
            compile_update_https_probe(run, workspace, board_target, board_graph, name, src, with_core=with_core)
        except RuntimeError:
            stderr = (run.output / f'{number:03d}.stderr').read_text()
            support.require(any(tok in stderr for tok in expected_tokens),
                            f'update_https compile guard {name} must fail with expected diagnostic')
        else:
            raise RuntimeError(f'update_https compile guard {name} unexpectedly compiled')


def check_preview_https_fake(run, workspace):
    probe_dir = run.output / 'update-https-probes'
    probe_dir.mkdir(exist_ok=True)
    bad_status = probe_dir / 'bad_status.http'
    bad_status.write_text('not-a-status\n\nbody')
    driver = probe_dir / 'preview_https_read_guard.c'
    driver.write_text(
        '#include <assert.h>\n'
        '#include <stdbool.h>\n'
        '#include <stdint.h>\n'
        '#include <stddef.h>\n'
        '#include <string.h>\n'
        'void *nh_http_init(const char *url, uint32_t timeout);\n'
        'bool nh_http_open(void *opaque);\n'
        'int32_t nh_http_read(void *opaque, uint8_t *bytes, int32_t count);\n'
        'bool nh_http_complete(void *opaque);\n'
        'void nh_http_close(void *opaque);\n'
        'void nh_http_cleanup(void *opaque);\n'
        'void newt_https_note_header(void *c, const char *k, const char *v) { (void)c; (void)k; (void)v; }\n'
        'long preview_conf_long(const char *k, long fb) { (void)k; return fb; }\n'
        f'static const char *BAD = "{bad_status.as_posix()}";\n'
        'const char *preview_path(const char *r) {\n'
        '    return strstr(r, "bad") ? BAD : "/nonexistent/newt-preview-http";\n'
        '}\n'
        'void preview_freeze_at(const char *p) { (void)p; }\n'
        'void preview_update_trace(const char *op, const char *t) { (void)op; (void)t; }\n'
        'int main(void) {\n'
        '    uint8_t buf[8] = {0};\n'
        '    void *c = nh_http_init("https://example.test/missing", 1000);\n'
        '    assert(c != NULL);\n'
        '    assert(nh_http_read(c, buf, 8) == -1);\n'
        '    assert(!nh_http_complete(c));\n'
        '    assert(!nh_http_open(c));\n'
        '    assert(nh_http_read(c, buf, 8) == -1);\n'
        '    nh_http_close(c);\n'
        '    nh_http_cleanup(c);\n'
        '    void *b = nh_http_init("https://example.test/bad", 1000);\n'
        '    assert(b != NULL);\n'
        '    assert(!nh_http_open(b));\n'
        '    assert(nh_http_read(b, buf, 8) == -1);\n'
        '    assert(!nh_http_complete(b));\n'
        '    nh_http_close(b);\n'
        '    nh_http_cleanup(b);\n'
        '    return 0;\n'
        '}\n'
    )
    exe = probe_dir / 'preview_https_read_guard'
    run.run([
        run.tools['clang++'], '--no-default-config', '-x', 'c', '-std=c11',
        '-Wall', '-Wextra', '-Werror', '-fsanitize=address,undefined', '-fno-sanitize-recover=all',
        '-I', workspace / 'host/preview/fakes',
        workspace / 'host/preview/fakes/https.c', driver, '-o', exe,
    ], workspace)
    run.run([exe], workspace)


def check_update_https_leaves(owner, run, workspace, support, board_target, board_graph, fake, controls):
    check_update_https_compile_guards(run, workspace, support, board_target, board_graph)
    check_preview_https_fake(run, workspace)
    program = update_https_leaves(owner, run, workspace, board_graph, fake, 'update-https-leaves')
    for case in ('leaves', 'stop-detach-failure', 'stop-frame-mismatch', 'stop-drop-kept', 'stop-drop-active-kept'):
        run.run([program, case], workspace)
    if not controls:
        return []
    return owner.run_board_leaf_controls(
        run, workspace, support, board_graph, 'update-https-leaves', None,
        UPDATE_HTTPS_LEAF_CONTROLS,
        lambda ws, g, name: update_https_leaves(owner, run, ws, g, fake, 'https-' + name, control=True))
