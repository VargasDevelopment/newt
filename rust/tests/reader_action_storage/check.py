# SPDX-License-Identifier: MIT
"""Exercise the complete firmware action entry with actual revision loans.

Run through `tests/reader_recovery_test.py` (the sole entry point) inside a
sealed workspace copy with shared board fake and pinned host toolchain.
"""
from contextlib import contextmanager
import importlib.util
import json
from pathlib import Path
import re
import shutil
import sys
import zipfile

sys.dont_write_bytecode = True
HOST = 'x86_64-unknown-linux-gnu'
CRATES = ('newt-c3-board', 'newt-device-ui', 'newt-library-current', 'newt-input-policy', 'newt-core')


def paths(text, parent, replacements=None):
    replacements = replacements or {}
    def replace(match):
        source = (parent / match[1]).resolve()
        return '#[path = ' + json.dumps(str(replacements.get(source, source))) + ']'
    return re.sub(r'#\[path\s*=\s*"([^"]+)"\]', replace, text)


@contextmanager
def _scoped_env(run, **updates):
    previous = {key: run.env.get(key) for key in updates}
    run.env.update(updates)
    try:
        yield
    finally:
        for key, value in previous.items():
            if value is None:
                run.env.pop(key, None)
            else:
                run.env[key] = value


def _rlibs(wire):
    libraries = {}
    for line in wire.splitlines():
        item = json.loads(line)
        if item.get('reason') == 'compiler-artifact':
            for file in item['filenames']:
                if file.endswith('.rlib'):
                    libraries[item['target']['name']] = Path(file)
    return libraries


def _crypto_link_args(root):
    spec = importlib.util.spec_from_file_location('action_storage_host_common', root / 'tools/host_common.py')
    host_common = importlib.util.module_from_spec(spec)
    tools_dir = str(root / 'tools')
    if tools_dir not in sys.path:
        sys.path.insert(0, tools_dir)
    spec.loader.exec_module(host_common)
    return ['-Clink-arg=' + arg for arg in host_common.crypto_flags()[2:]]


def _build_libraries(run, workspace, target):
    args = ['build', '--lib']
    for crate in CRATES:
        args += ['-p', crate]
    args += ['--features', 'newt-phased-reader/dev-usb', '--target', HOST, '--message-format=json']
    return _rlibs(run.cargo(workspace, target, *args))


def _rustc_base(run, deps, libraries, board_obj, crypto_args):
    command = [
        run.tools['rustc'], '--edition=2024', '--target', HOST,
        '-Clinker=' + str(run.tools['clang++']), '-Clink-arg=--no-default-config',
        '-Clink-arg=--ld-path=' + str(run.tools['native-ld']),
        '-Ldependency=' + str(deps),
    ]
    for name, library in libraries.items():
        command += ['--extern', name + '=' + str(library)]
    command += [
        '-Clink-arg=' + str(board_obj),
        '-Clink-arg=-fsanitize=address,undefined',
        '-Clink-arg=-fno-sanitize-recover=all',
        *crypto_args,
    ]
    return command


def _require_kill(run, support, command, cwd, label, witness):
    number = len(run.commands)
    try:
        run.run(command, cwd)
    except RuntimeError:
        returncode = run.commands[number].get('returncode')
        if returncode is None:
            raise
        stderr = (run.output / f'{number:03d}.stderr').read_text()
        support.require(
            returncode == 101 and 'panicked at ' in stderr and witness in stderr,
            f'{label}: expected panic with {witness!r}, got exit {returncode}:\n{stderr[-3000:]}',
        )
    else:
        raise RuntimeError(f'{label}: mutation survived ({witness})')


def check_action_storage(run, workspace, support, out, *, target, board_obj, controls):
    """Run positive checks and (when `controls` is true) all negative controls."""
    out = Path(out)
    out.mkdir(parents=True, exist_ok=True)
    target = Path(target)
    here = workspace / 'tests/reader_action_storage'
    operation = workspace / 'firmware/reader_image_operation.rs'
    reopen = workspace / 'firmware/reader_index_reopen.rs'
    duty_src = workspace / 'firmware/reader_duty.rs'

    with _scoped_env(run, CARGO_PROFILE_DEV_DEBUG='0'):
        libraries = _build_libraries(run, workspace, target)
        deps = target / HOST / 'debug/deps'
        crypto_args = _crypto_link_args(support.ROOT)
        base_cmd = _rustc_base(run, deps, libraries, board_obj, crypto_args)

        host_fixture = (here / 'host.rs').read_text()
        positive = out / 'host.rs'
        positive.write_text(paths(host_fixture, here))
        run.run([*base_cmd, '-Copt-level=1', positive, '-o', out / 'positive'], workspace)

        book = out / 'generated.epub'
        with zipfile.ZipFile(book, 'w', compression=zipfile.ZIP_STORED) as archive:
            archive.writestr('META-INF/container.xml', '<container><rootfiles><rootfile full-path="package.opf"/></rootfiles></container>')
            archive.writestr('package.opf', '<package><manifest><item id="chapter" href="chapter.xhtml" media-type="application/xhtml+xml"/></manifest><spine><itemref idref="chapter"/></spine></package>')
            archive.writestr('chapter.xhtml', '<html><body><p>' + 'generated ' * 1500 + '</p></body></html>')

        positive_stderr = []
        for name in ('synthetic.epub', ':Shelf:Nested:synthetic.epub'):
            number = len(run.commands)
            stdout = run.run([out / 'positive', book, name], workspace)
            positive_stderr.append((run.output / f'{number:03d}.stderr').read_text())
            support.require(
                stdout.startswith('PASS whole actual operate_image:')
                and 'PASS spill-reopened first open:' in stdout,
                f'action-storage host fixture ({name}) did not report all PASS lines',
            )

        duty_fixture = (here / 'duty_cases.rs').read_text()
        duty_positive = out / 'duty_cases.rs'
        duty_positive.write_text(paths(duty_fixture, here))
        run.run([*base_cmd, '-Copt-level=1', duty_positive, '-o', out / 'duty-positive'], workspace)
        duty_stdout = run.run([out / 'duty-positive'], workspace)
        support.require(duty_stdout.startswith('PASS real ReaderDuty renewal:'),
                        'ReaderDuty host fixture did not report PASS')

        # Reuse the dev-usb feature set already built into `target` (neither test
        # has dev-usb-gated code, and `--landing` also runs workspace tests without it).
        for args in (
            ('-p', 'newt-reader-ui', '--test', 'action_storage'),
            ('-p', 'newt-phased-reader', '--lib', 'cache_scope'),
        ):
            out_text = run.cargo(workspace, target, 'test', '--target', HOST,
                                 '--features', 'newt-phased-reader/dev-usb', *args)
            counts = re.findall(r'test result: ok\. (\d+) passed; 0 failed;', out_text)
            support.require(bool(counts) and all(int(n) > 0 for n in counts),
                            f'cargo test {" ".join(args)} did not run and pass tests')

        if not controls:
            print('PASS action storage, index loans and ReaderDuty positive checks')
            return

        host_argv = (book, 'synthetic.epub')
        file_controls = (
            ('compact-control', operation,
             (('session::with_source_lent(state, RevisionPorts', 'session::with_source(state, RevisionPorts'),
              ('}, action_storage, |revision| {', '}, |revision| {')),
             'real operate_image must lend whole-block action scratch exactly once', host_fixture, host_argv),
            ('idle-lending-control', operation,
             (('let action_storage = if initialize || paint_first',
               'let action_storage = if true || initialize || paint_first'),),
             'idle keeps compact scratch', host_fixture, host_argv),
            ('wrong-route-control', workspace / 'firmware/reader_image_sources.rs',
             (('reader_book::CACHE_ROOT', '"/newt-sd/Newt/OtherCache"'),),
             'index and operate_image must lend the same cache route', host_fixture, host_argv),
            ('keep-index-control', workspace / 'firmware/reader_index_invalidation.rs',
             (('pages.invalidate_index(digest)', 'true'),),
             'failed verification must remove the derived index', host_fixture, host_argv),
            ('skip-prepare-hash', workspace / 'firmware/reader_standalone_open.rs',
             (('let hashed = unsafe { reader_hash::hash_source(raw, &mut digest, &mut || yielded(), observer) };',
               'digest=expected.unwrap_or_default(); let hashed=true;'),),
             'strict prepare hash must reject changed bytes', host_fixture, host_argv),
            ('skip-session-reopened-verification', reopen,
             (('Some(verification) => restart_verification(verification, raw)', 'Some(verification) => true'),),
             'session reopen must restart verification', host_fixture, host_argv),
            ('skip-reopened-verification', reopen,
             (('None => verify_standalone_reopen(raw, digest, yielded)', 'None => true'),),
             'changed reopened bytes must fail verification', host_fixture, host_argv),
            ('trust-orphan', reopen,
             (('            pages.0.invalidate_index(digest);\n            return Err(BookFailure::Open(status));',
               '            /* retain orphan */\n            return Err(BookFailure::Open(status));'),),
             'failed or missing reopened source must revoke its index', host_fixture, host_argv),
            ('selected-after-spill-reopen', operation,
             (('None, run_turn(prepared), &yielded', 'None, run_turn(false), &yielded'),),
             'a spill-reopened first open must finish the prepared import', host_fixture, host_argv),
            ('no-renew-on-foreground', operation,
             (('let renew = initialize || matches!(step, Some(BookStep::Action(_)));', 'let renew = false;'),),
             'foreground actions must allow long-chapter budget renewal', host_fixture, host_argv),
            ('duty-no-progress-renewal', duty_src,
             (('self.progress_step.set(step as u8);', 'self.progress_step.set(step as u8); return;'),),
             'long chapter up to 4096 pages must renew across milestones', duty_fixture, ()),
            ('duty-uncapped-pages', duty_src,
             (('if pages <= MAX_PAGES', 'if true'),),
             'milestones past MAX_PAGES must not renew the open budget', duty_fixture, ()),
            ('duty-stalled-renews', duty_src,
             (('if pages <= MAX_PAGES && (step as u8) > self.progress_step.get()',
               'if pages <= MAX_PAGES && step > 0'),),
             'duplicate, regressive or invalid milestones must not renew', duty_fixture, ()),
            ('duty-phase-cap-progress-reset', duty_src,
             (('                    let count = self.phase_renewals.get();\n'
               '                    if count < MAX_PHASE_RENEWALS {\n'
               '                        self.phase_renewals.set(count + 1);\n'
               '                        self.progress_step.set(0);',
               '                    self.progress_step.set(0);\n'
               '                    let count = self.phase_renewals.get();\n'
               '                    if count < MAX_PHASE_RENEWALS {\n'
               '                        self.phase_renewals.set(count + 1);'),),
             'phase renewals must be bounded even with repeated milestones', duty_fixture, ()),
            ('duty-uncapped-total', duty_src,
             (('&& renewals < MAX_PROGRESS_RENEWALS', '&& renewals < u8::MAX'),),
             'page-milestone renewals must be bounded across passes', duty_fixture, ()),
        )

        # Positive runs exercise catch_unwind power cuts; confirm no control
        # witness appeared in positive stderr, which would allow a false kill.
        stale_witness = 'publication must bind the bytes digest'
        all_witnesses = (*(row[3] for row in file_controls), stale_witness)
        for stderr in positive_stderr:
            for witness in all_witnesses:
                support.require(witness not in stderr,
                                f'positive stderr unexpectedly contained witness {witness!r}')

        for name, source_file, edits, witness, fixture_text, argv in file_controls:
            mutated = source_file.read_text()
            for good, bad in edits:
                support.require(mutated.count(good) == 1,
                                f'control "{name}": anchor must appear once in {source_file.name}')
                mutated = mutated.replace(good, bad, 1)
            replacement = out / f'{name}.rs'
            replacement.write_text(paths(mutated, source_file.parent))
            control = out / f'{name}-host.rs'
            control.write_text(paths(fixture_text, here, {source_file: replacement}))
            run.run([*base_cmd, '-Copt-level=0', control, '-o', out / name], workspace)
            _require_kill(run, support, [out / name, *argv], workspace, name, witness)

        # Crate-level mutation: copy the sealed rust tree and build into its own
        # target dir so mutated rlibs cannot leak back into the clean graph.
        index_build = workspace / 'phased-reader/src/index_build.rs'
        index_text = index_build.read_text()
        stale_before = 'Identity { digest: *digest, policy:'
        stale_after = 'Identity { digest: [0;32], policy:'
        support.require(index_text.count(stale_before) == 1,
                        'stale-published-digest anchor must appear once in index_build.rs')
        mutant = out / 'mutant-rust'
        shutil.copytree(workspace, mutant, ignore=shutil.ignore_patterns('target', '__pycache__'))
        (mutant / index_build.relative_to(workspace)).write_text(index_text.replace(stale_before, stale_after, 1))
        mutant_target = target / 'stale-digest-mutant'
        # Drop -Dwarnings during the crate mutant build: mutating `digest` to
        # `[0;32]` can make a binding unused, and only the runtime assertion may kill it.
        with _scoped_env(run, RUSTFLAGS='-Ccodegen-units=1'):
            mutant_libraries = _build_libraries(run, mutant, mutant_target)
        mutant_cmd = _rustc_base(run, mutant_target / HOST / 'debug/deps', mutant_libraries,
                                 board_obj, crypto_args)
        run.run([*mutant_cmd, '-Copt-level=0', positive, '-o', out / 'stale-published-digest'], workspace)
        _require_kill(run, support, [out / 'stale-published-digest', *host_argv], workspace,
                      'stale-published-digest', stale_witness)

        total_controls = len(file_controls) + 1
        print(f'PASS action storage, index loans and ReaderDuty renewal; {total_controls} compiled controls rejected')
