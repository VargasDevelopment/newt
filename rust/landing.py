"""Bounded landing evidence, deliberately separate from the mutation/full gate."""
from contextlib import contextmanager
import importlib.util
import json
from pathlib import Path
import re
import shlex
import subprocess
import sys
import time

SDK_PIN = '7f4a08f4dea9585d3ed441cc739c76d51e28a1c7'
HOST = 'x86_64-unknown-linux-gnu'
PORTABLE_MANIFEST = Path('rust') / 'portable-tests.txt'
A4_SHELF_TESTS = 17
RV32 = 'riscv32imc-unknown-none-elf'
FEATURES = 'dev-usb,wifi-update,embedded-sample'


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def sdk_inputs(root):
    """Copy only authenticated canonical SDK inputs, never historical bulk trees."""
    support = load('landing_support_inputs', root / 'rust/tests/inflate/run_support.py')
    native = load('landing_native_inputs', root / 'rust/tests/phased_reader/native.py')
    sdk = root / 'vendor/freeink-sdk'
    native.verify_native_inputs(support, sdk)
    pins = json.loads((root / 'rust/tests/phased_reader/native-inputs.json').read_text())
    support.require(pins['sdk'] == SDK_PIN, 'landing SDK identity')
    sources = dict(pins['sha256'])
    # Expat's file-set guard also authenticates its licence/build metadata.
    provenance = json.loads((root / 'rust/tests/xml_session/PROVENANCE.json').read_text())
    for row in provenance['files']:
        name, expected = row['path'], row['sha256']
        if name.startswith('libs/book/FreeInkBook/third_party/expat/'):
            support.require(name not in sources or sources[name] == expected, 'consistent Expat pin')
            support.require(support.digest(sdk / name) == expected, 'native Expat source changed')
            sources[name] = expected
    for record in ('inflate/provenance.json', 'page_renderer/PROVENANCE.json'):
        captured = json.loads((root / 'rust/tests' / record).read_text())['sha256']
        for name, expected in captured.items():
            # The active top-level notice is authenticated by native-inputs.
            if name == 'NOTICE':
                continue
            if any(word in Path(name).name for word in ('LICENSE', 'NOTICE', 'FTL.TXT')):
                support.require(name not in sources or sources[name] == expected, 'consistent licence pin')
                support.require(support.digest(sdk / name) == expected, 'native licence source changed')
                sources[name] = expected
    return {'vendor/freeink-sdk/' + name: sha for name, sha in sources.items()}


def portable_targets(ws, lines, stderr):
    """Cargo reports artifacts on stdout and execution order on stderr."""
    binaries = {}
    for line in lines:
        message = json.loads(line)
        if message['reason'] == 'build-finished' and message['success']:
            break
        if message['reason'] == 'compiler-artifact' and message['executable'] and message['profile']['test']:
            crate = Path(message['manifest_path']).parent.relative_to(ws)
            target = message['target']
            binaries[message['executable']] = f"{crate}::{target['kind'][0]}::{target['name']}"
    else:
        raise RuntimeError('missing portable Cargo build result')

    targets = []
    docs = 0
    for line in stderr.splitlines():
        line = line.strip()
        if line.startswith('Running '):
            match = re.fullmatch(r'Running .+ \((.+)\)', line)
            if not match or match[1] not in binaries:
                raise RuntimeError(f'unknown portable test binary: {line}')
            targets.append(binaries.pop(match[1]))
        elif line.startswith('Doc-tests '):
            docs += 1
    if binaries or len(targets) != len(set(targets)):
        raise RuntimeError('missing or duplicate portable test target')
    return targets, docs


def portable_tests(ws, stdout, stderr):
    lines = iter(filter(None, stdout.splitlines()))
    targets, docs = portable_targets(ws, lines, stderr)
    # Cargo runs binaries first. Rustdoc can emit one or two reports per crate,
    # but its names already include the workspace-relative source path.
    tests = []
    reports = merged = 0
    for line in lines:
        if reports > len(targets) and line.startswith('all doctests ran in '):
            merged += 1
            continue
        start = re.fullmatch(r'running (\d+) tests?', line)
        if not start:
            raise RuntimeError(f'unexpected portable test output: {line}')
        target = targets[reports] if reports < len(targets) else 'doc'
        reports += 1
        count = int(start[1])
        for _ in range(count):
            result = next(lines, '')
            passed = re.fullmatch(r'test (.+) \.\.\. ok', result)
            if not passed:
                raise RuntimeError(f'missing or non-passing portable test in {target}: {result}')
            tests.append(f'{target}::{passed[1]}')
        summary = next(lines, '')
        expected = f'test result: ok. {count} passed; 0 failed; 0 ignored; 0 measured; 0 filtered out;'
        if not summary.startswith(expected):
            raise RuntimeError(f'incomplete portable result for {target} ({count} passes): {summary}')
    if not docs <= reports - len(targets) <= docs + merged or merged > docs:
        raise RuntimeError(f'got {reports} portable reports for {len(targets)} binaries and {docs} doctest crates')
    if not tests or len(tests) != len(set(tests)):
        raise RuntimeError('empty or duplicate portable test names')
    return sorted(tests)


def require_portable_tests(path, tests):
    expected = path.read_text() if path.exists() else ''
    if expected != '\n'.join(tests) + '\n':
        recorded = set(expected.splitlines())
        missing = sorted(recorded.difference(tests))
        extra = sorted(set(tests) - recorded)
        details = [*(f'missing: {name}' for name in missing), *(f'unexpected: {name}' for name in extra)]
        raise RuntimeError('\n'.join([
            'Portable tests differ from the sorted rust/portable-tests.txt manifest.', *details,
            'For intentional changes, run: python3 -B rust/landing.py --update-portable-tests']))


def require_tests(support, output, expected, *, filtered=False):
    rows = re.findall(r'test result: ok\. (\d+) passed; (\d+) failed; (\d+) ignored; (\d+) measured; (\d+) filtered out;', output)
    support.require(bool(rows) and sum(int(row[0]) for row in rows) == expected
                    and all(row[1:4] == ('0', '0', '0') and (filtered or row[4] == '0') for row in rows),
                    f'landing requires exactly {expected} passing tests, none failed/ignored/measured')


@contextmanager
def foundation_commands(checker, runner):
    """Keep the shared foundation implementation on the same recorded Run."""
    original = checker.run

    def recorded(command, *, seals=(), **kwargs):
        env = runner.env
        try:
            runner.env = kwargs.pop('env', checker.environment())
            text = kwargs.pop('text', True)
            stdin = kwargs.pop('input', None)
            if isinstance(stdin, bytes):
                stdin = stdin.decode('ascii')
            cwd = kwargs.pop('cwd', checker.ROOT)
            if kwargs:
                raise RuntimeError('unsupported landing foundation command options')
            with checker.source_commands(seals):
                stdout = runner.run(command, cwd, stdin)
            log = runner.output / f'{len(runner.commands)-1:03d}.stderr'
            return subprocess.CompletedProcess(command, 0, stdout if text else stdout.encode('utf-8'), log.read_text())
        finally:
            runner.env = env
    checker.run = recorded
    try:
        yield
    finally:
        checker.run = original


def native_forwarding(checker, support, runner, snapshot):
    native = load('landing_native', snapshot / 'rust/tests/phased_reader/native.py')
    # assemble's source roots must both resolve inside the sealed snapshot.
    native.ROOT = snapshot
    native.root_ws = snapshot / 'rust'
    ws = native.assemble(runner.output, support)
    sdk = snapshot / 'vendor/freeink-sdk'
    native.verify_native_inputs(support, sdk)
    crypto = checker.ROOT / '.toolchain/openssl'
    sha = load('landing_sha', snapshot / 'rust/tests/native_crypto.py')
    sha.verify(snapshot)
    seals = (support.SourceSeal(ws), support.SourceSeal(crypto))
    runner.extra_seals = seals
    try:
        _, executable = native.native(runner, support, ws, snapshot, sdk)
        native.reader_layout(runner, ws, executable)
        obj = runner.output / 'native_sha.o'
        runner.run([runner.tools['clang++'], '--no-default-config', '-std=c++17',
                    '-O1', '-g', '-fsanitize=address,undefined', '-fno-sanitize-recover=all',
                    '-fno-omit-frame-pointer', '-I', snapshot / 'rust/tests/include',
                    '-I', crypto / 'include', '-c',
                    snapshot / 'rust/tests/producer_forwarding/native_sha.cpp', '-o', obj], snapshot)
        runner.env['RUSTFLAGS'] += ' ' + shlex.join([
            '-C', 'link-arg='+str(obj), '-C', 'link-arg='+str(crypto/'lib/libcrypto.a'),
            '-C', 'link-arg=-lstdc++', '-C', 'link-arg=-ldl', '-C', 'link-arg=-lpthread'])
        output = runner.cargo(ws, runner.output/'target', 'test', '-p', 'newt-phased-reader',
                              '--lib', '--features', 'native-host', '--target', HOST,
                              'producer_stream_tests::traces')
        require_tests(support, output, 19, filtered=True)
        recipe = load('landing_recipe', snapshot / 'rust/tests/producer_forwarding/recipe.py')
        support.require(len(recipe.MATRIX) == 55, 'complete forwarding matrix')
        return {'passed_tests': 19, 'forwarding_cases': 55,
                'fixture_sha256': checker.digest(ws/'tests/producer_forwarding/expected-outputs.bin.zlib'),
                'native_source_sha256': support.source_inventory(ws),
                'openssl_inputs': seals[1].hashes}
    finally:
        try:
            support.close_sources(seals)
        finally:
            runner.extra_seals = ()


def check(checker, before, snapshot, identity, *, update_portable_tests=False):
    output = checker.BUILD / 'landing.json'
    # An interrupted rerun cannot leave an old receipt looking like this run passed.
    output.unlink(missing_ok=True)
    support = load('landing_support', snapshot / 'rust/tests/inflate/run_support.py')
    support.ROOT = checker.ROOT
    tools = support.verify_tools()

    def verify_inputs():
        expected_toolchain = json.loads((snapshot/'rust/toolchain.json').read_text())
        support.require(checker.toolchain.verify_installed(expected_toolchain) == identity,
                        'Installed Rust toolchain changed during landing')
        checker.verify_sources(before)
        support.verify_source_inventory(snapshot, before)
        support.close_sources(checker._command_seals)

    with checker.tempfile.TemporaryDirectory(prefix='landing-', dir=checker.SCRATCH) as directory:
        class SealedRun(support.Run):
            extra_seals = ()

            def run(self, *args, **kwargs):
                try:
                    with support.source_commands((*checker._command_seals, *self.extra_seals)):
                        result = super().run(*args, **kwargs)
                        self.commands[-1]['rustflags'] = self.env.get('RUSTFLAGS', '')
                        return result
                except RuntimeError:
                    # Temporary build outputs go away; preserve failing diagnostics in the gate log.
                    if self.commands and self.commands[-1].get('returncode') != 0:
                        for kind in ('stdout', 'stderr'):
                            path = self.output/(self.commands[-1]['log']+'.'+kind)
                            if path.is_file(): print(path.read_text(), file=sys.stderr, end='')
                    raise

        runner = SealedRun(Path(directory), tools, time.monotonic() + 600)
        runner.env.update(checker.environment())
        # Host checks need debug assertions, but don't consume Rust debug symbols.
        runner.env['CARGO_PROFILE_DEV_DEBUG'] = '0'
        ws = snapshot / 'rust'
        host_target = checker.BUILD / 'target'
        # tests/landing_test.py (contract and source privacy) is its own gate
        # phase: with it, landing exceeded the per-phase CPU budget (#337).
        portable = runner.cargo(ws, host_target, 'test', '--workspace',
                                '--exclude', 'newt-app-image', '--exclude', 'newt-native-input-owner',
                                '--target', HOST, '--message-format=json-render-diagnostics')
        log = runner.commands[-1]['log']
        tests = portable_tests(ws, portable, (runner.output / f'{log}.stderr').read_text())
        if update_portable_tests:
            verify_inputs()
            temporary = runner.output / PORTABLE_MANIFEST.name
            temporary.write_text('\n'.join(tests) + '\n')
            temporary.replace(checker.ROOT / PORTABLE_MANIFEST)
            print(f'Updated {PORTABLE_MANIFEST} ({len(tests)} tests). Review the diff before committing.')
            return
        require_portable_tests(snapshot / PORTABLE_MANIFEST, tests)
        record_save = runner.cargo(ws, host_target, 'test', '-p', 'newt-core',
                                   '--test', 'record_save', '--target', HOST)
        require_tests(support, record_save, 1)
        # The default workspace compiles the X3 frame and erases touch modality.
        a4_shelf = runner.cargo(ws, host_target, 'test', '-p', 'newt-library-current-ui',
                                '--features', 'newt-core/a4', '--target', HOST)
        require_tests(support, a4_shelf, A4_SHELF_TESTS)
        # Use the portable build's triple, profile and target directory for parity.
        runner.cargo(ws, host_target, 'build', '-p', 'newt-parity', '--target', HOST)
        with foundation_commands(checker, runner):
            cases, expected, binary = checker.check_foundation(snapshot, host_target/HOST/'debug/newt-parity')
        support.require(len(cases) == 60368, 'complete foundation corpus')
        forwarding = native_forwarding(checker, support, runner, snapshot)
        runner.env = checker.environment()
        runner.env['RUSTFLAGS'] = ('-Dwarnings -Ctarget-feature=+zicsr,+zifencei '
                                  '-Cllvm-args=--force-dwarf-frame-section '
                                  f'--remap-path-prefix={snapshot}=.')
        revision = runner.run(['git', 'rev-parse', '--short=12', 'HEAD'], checker.ROOT).strip()
        dirty = bool(runner.run(['git', 'status', '--porcelain', '--untracked-files=no'], checker.ROOT))
        date = runner.run(['git', 'show', '-s', '--format=%cs', 'HEAD'], checker.ROOT).strip()
        support.require(re.fullmatch(r'[0-9a-f]{12}', revision) is not None
                        and re.fullmatch(r'\d{4}-\d{2}-\d{2}', date) is not None,
                        'product build metadata absent/ambiguous')
        build_metadata = {'NEWT_DEV_BUILD_ID': revision + ('-dirty' if dirty else ''),
                          'NEWT_DEV_BUILD_DATE': date}
        runner.env.update(build_metadata)
        target = checker.BUILD/'landing-rv32-target'
        archive_output = runner.cargo(ws, target, 'build', '-p', 'newt-app-image', '--release',
                     '--target', RV32, '--features', FEATURES, '--message-format=json')
        artifact = target/RV32/'release/libnewt_app_image.a'
        compiled = [json.loads(line) for line in archive_output.splitlines() if line]
        products = [message for message in compiled
                    if message.get('reason') == 'compiler-artifact'
                    and message.get('target', {}).get('name') == 'newt_app_image'
                    and str(artifact) in message.get('filenames', [])]
        support.require(len(products) == 1, 'product archive compiler receipt absent/ambiguous')
        features = products[0].get('features', [])
        support.require(isinstance(features, list) and all(isinstance(f, str) for f in features)
                        and len(features) == len(set(features))
                        and set(features) == {'default', 'rust-app', *FEATURES.split(',')},
                        'product features changed or fixture-only feature enabled')
        support.require(artifact.is_file() and artifact.stat().st_size > 0, 'product archive absent/empty')
        for command in runner.commands:
            for kind in ('stdout', 'stderr'):
                command[kind + '_sha256'] = checker.digest(runner.output / (command['log'] + '.' + kind))
        evidence = {
            'scope': 'bounded-rust-landing', 'complete_rust_gate': False,
            'omitted': ['mutation controls', '20-family gate', 'SDK image/link', 'hardware',
                        'landing contract test (own gate phase)'],
            'source_sha256': before, 'toolchain': identity, 'sdk_pin': SDK_PIN,
            'portable': {'passed_tests': len(tests), 'excluded': ['newt-app-image', 'newt-native-input-owner']},
            'a4_shelf': {'passed_tests': A4_SHELF_TESTS},
            'foundation': {'comparisons': len(cases), 'independent_checks': True,
                           'host_binary_sha256': checker.digest(binary)},
            'native_forwarding': forwarding,
            'archive': {'target': RV32, 'features': FEATURES, 'default_features': True,
                        'enabled_features': features, 'fixture_only_feature': False,
                        'build_metadata': build_metadata,
                        'bytes': artifact.stat().st_size, 'sha256': checker.digest(artifact)},
            'logs_directory': 'landing-logs',
            'commands': runner.commands, 'firmware_linked': False, 'hardware_checked': False,
        }
        # Preserve actual stdout/stderr and command files next to the receipt.
        logs = checker.BUILD/'landing-logs'
        logs.mkdir(exist_ok=True)
        for path in runner.output.iterdir():
            if path.is_file() and path.suffix in ('.stdout', '.stderr', '.json'):
                checker.shutil.copyfile(path, logs/path.name)
        verify_inputs()
        temporary = output.with_suffix('.json.partial')
        temporary.write_text(json.dumps(evidence, indent=2)+'\n')
        temporary.replace(output)
    print(f'PASS bounded Rust landing (not complete Rust gate): {output}', flush=True)


if __name__ == '__main__':
    sys.dont_write_bytecode = True
    import check as checker
    checker.main(['--landing', *sys.argv[1:]])
