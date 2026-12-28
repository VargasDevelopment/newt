"""A relocated Rust image must use its own sources and patch policy."""
import configparser
import gzip
import functools
import hashlib
from contextlib import nullcontext, redirect_stderr
import io
import importlib.util
import itertools
import json
import os
from pathlib import Path
import re
import shlex
import subprocess
import sys
import tempfile
import tomllib
import types
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'tools'))
SPEC = importlib.util.spec_from_file_location('rust_app_build', ROOT / 'tools/rust-app-build.py')
BUILD = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(BUILD)
import daily_firmware
import gate_tier
import optional_dependencies
import rust_app_archive
from cargo_fixture import cargo_build


class AddBooksAssets(unittest.TestCase):
    def test_gzip_assets_match_the_page_sources(self):
        page = ROOT / 'rust/firmware/add_books'
        for name in ('page.css', 'page.js'):
            with self.subTest(name=name):
                source = (page / name).read_bytes()
                packed = gzip.decompress((page / (name + '.gz')).read_bytes())
                self.assertEqual(packed, source, f'Repack {name}.gz from {name}')

    def test_device_and_host_transports_share_strict_logo_csp(self):
        header = (ROOT / 'rust/salamander/add-books/native/response.h').read_text()
        device = (ROOT / 'rust/salamander/add-books/native/network.cpp').read_text()
        host = (ROOT / 'rust/host/preview/fakes/add_books_http.c').read_text()
        css = (ROOT / 'rust/firmware/add_books/page.css').read_text()
        # Both transports must format replies from the single shared header.
        self.assertIn('#include "response.h"', device)
        self.assertIn('#include "../../../salamander/add-books/native/response.h"', host)
        for name, text in (('network.cpp', device), ('add_books_http.c', host)):
            with self.subTest(transport=name):
                self.assertIn('NEWT_ADD_BOOKS_REPLY_HEADER_FMT', text)
                self.assertIn('NEWT_ADD_BOOKS_REPLY_HEADER_CAP', text)
                self.assertNotIn('Content-Security-Policy:', text)
        # Policy allows only data: images (for the embedded SVG wordmark) without
        # relaxing default-src or script-src.
        self.assertIn('data:image/svg+xml', css)
        self.assertIn("default-src 'self'; img-src 'self' data:; frame-ancestors 'none'", header)
        for forbidden in ('unsafe-inline', 'unsafe-eval', 'script-src'):
            self.assertNotIn(forbidden, header)
        # Worst-case reply header (longest status + MIME + gzip + 10-digit size) must fit.
        cap_line = [line for line in header.splitlines() if line.startswith('#define NEWT_ADD_BOOKS_REPLY_HEADER_CAP ')][0]
        cap = int(cap_line.split()[-1])
        worst = (
            'HTTP/1.1 403 Forbidden\r\n'
            'Content-Type: text/html; charset=utf-8\r\n'
            'Content-Length: 4294967295\r\n'
            'Cache-Control: no-store\r\n'
            "Content-Security-Policy: default-src 'self'; img-src 'self' data:; frame-ancestors 'none'\r\n"
            'Connection: close\r\n'
            'Content-Encoding: gzip\r\n\r\n'
        )
        self.assertLess(len(worst), cap)

    def test_add_books_page_states_one_device_switch_without_paths_or_links(self):
        html = (ROOT / 'rust/firmware/add_books/page.html').read_text()
        self.assertIn("To switch devices, disconnect this one from Newt's Wi-Fi.", html)
        for forbidden in ('http://', 'https://', 'Newt/', '0:/'):
            self.assertNotIn(forbidden, html)


class CheckoutSources(unittest.TestCase):
    def _relocated(self, arguments, payload=b'unit-test certificate bundle'):
        with tempfile.TemporaryDirectory() as directory:
            project = Path(directory) / 'detached'
            (project / 'rust/firmware/native').mkdir(parents=True)
            (project / 'rust/firmware/native/firmware_version.h').write_text(
                (ROOT / 'rust/firmware/native/firmware_version.h').read_text())
            (project / 'platformio-rust-app.ini').write_text(
                (ROOT / 'platformio-rust-app.ini').read_text())
            bundle = project / '.build/regional-dev-usb/crt/x509_crt_bundle'
            calls, loaded, exclusions = [], [], []

            (project / 'rust/Cargo.toml').write_text((ROOT / 'rust/Cargo.toml').read_text())

            def run(command, **options):
                calls.append((command, options))
                if command[1:2] == ['build']:  # Cargo makes the archive
                    return subprocess.CompletedProcess(command, 0, stdout=cargo_build(project))
                if command[0] == 'pio' and payload != b'unit-test certificate bundle':
                    self.fail('Native link dispatched before rejecting the changed bundle')
                if str(project / 'tools/crt_bundle.py') in command:
                    bundle.parent.mkdir(parents=True)
                    bundle.write_bytes(payload)
                value = 'a' * 12 if command[:2] == ['git', 'rev-parse'] else ''
                if command[:2] == ['git', 'show']:
                    value = '2026-11-15'
                return subprocess.CompletedProcess(command, 0, stdout=value)

            def load(name, file):
                loaded.append(Path(file))
                self.assertEqual(Path(file).parent, project / 'tools')
                if name == 'app_wifi_sections':
                    module = types.SimpleNamespace(pinned_text=lambda root: self.assertEqual(root, project) or 'pinned',
                                                   derive=lambda *a, **k: 'sections')
                else:
                    module = types.SimpleNamespace(build_environment=lambda: {},
                        require_toolchain=lambda: Path('/installed/pio'),
                        build_command=lambda _: ['pio'],
                        native_toolchain=types.SimpleNamespace(
                            quiescent=lambda p: exclusions.append(p) or nullcontext(),
                            restore=lambda p: exclusions.append(p)))
                return types.SimpleNamespace(loader=types.SimpleNamespace(exec_module=lambda _: None),
                                             module=module)

            with patch.object(BUILD, 'ROOT', project), \
                    patch.object(BUILD, 'CRT_BUNDLE_SHA256', hashlib.sha256(b'unit-test certificate bundle').hexdigest()), \
                    patch.object(daily_firmware, 'CRT_BUNDLE_SHA256', hashlib.sha256(b'unit-test certificate bundle').hexdigest()), \
                    patch.object(sys, 'argv', ['rust-app-build.py', *arguments]), \
                    patch.object(BUILD.subprocess, 'run', side_effect=run), \
                    patch.object(BUILD.importlib.util, 'spec_from_file_location', side_effect=load), \
                    patch.object(BUILD.importlib.util, 'module_from_spec', side_effect=lambda s: s.module):
                BUILD.main()
            self.assertEqual(exclusions, [project, project])
            self.assertTrue(any(str(project / 'tools/apply-freeink-patch.py') in c for c, _ in calls))
            self.assertEqual(len(loaded), 2)
            self.assertTrue(bundle.is_file())
            cargo = [(command, options['env']) for command, options in calls
                     if command[0] == str(project / '.toolchain/rust/toolchain/bin/cargo')]
            self.assertEqual(calls[0][0],
                             [sys.executable, '-B', str(project / 'tools/rust-toolchain.py'), '--verify'])
            self.assertEqual([command[1] for command, _ in cargo],
                             [] if '--native-only' in arguments else ['clean', 'build'])
            for command, _ in cargo:
                if command[1] == 'build':
                    self.assertIn('--locked', command)
            for _, environment in cargo:
                for name in ('CARGO_ENCODED_RUSTFLAGS', 'LD_PRELOAD', 'LD_LIBRARY_PATH', 'PYTHONOPTIMIZE'):
                    self.assertNotIn(name, environment)
                self.assertEqual(environment['RUSTC_WRAPPER'], '')
                self.assertNotIn('RUSTC_WORKSPACE_WRAPPER', environment)
                self.assertEqual(environment['CARGO_HOME'], str(project / '.toolchain/rust/cargo-home'))
                self.assertEqual(environment['RUSTC'], str(project / '.toolchain/rust/toolchain/bin/rustc'))
                self.assertIn(f'--remap-path-prefix={project}=.', environment['RUSTFLAGS'])
            self.assertTrue(any(str(project / 'tools/crt_bundle.py') in command for command, _ in calls))
            configuration = project / (BUILD.CONFIGURATION if '--daily' in arguments
                                       else '.build/rust-app/platformio.ini')
            native = ['pio', '--project-dir', str(project), '--project-conf', str(configuration)]
            self.assertEqual([command for command, _ in calls if command[0] == 'pio'],
                             [native + ['-t', 'clean'], native] if '--clean' in arguments else [native])
            config = configparser.ConfigParser(interpolation=None)
            config.read(configuration)
            self.assertEqual(config['platformio']['core_dir'], '.toolchain/platformio')
            if '--daily' in arguments:
                self.assertEqual(config['platformio']['build_dir'], '.pio/regional-dev-usb/build')
                self.assertEqual(config['platformio']['libdeps_dir'], '.pio/regional-dev-usb/libdeps')
                command = next(command for command, _ in cargo if command[1] == 'build')
                self.assertEqual(command[command.index('--features') + 1],
                                 'rust-app,dev-usb,wifi-update,embedded-sample')
            flags = shlex.split(config['env:newt_x3']['build_flags'])
            for flag in flags:
                if flag.startswith(('-I', '-L')):
                    self.assertFalse(Path(flag[2:]).is_absolute(), flag)
            self.assertIn(str(bundle), ' '.join(flags))
            for dependency in config['env:newt_x3']['lib_deps'].split():
                self.assertTrue(dependency.split('=')[1].startswith('symlink://.build/'), dependency)

    def test_fixture_features_refuse_before_any_process_or_output(self):
        for features in ('newt-core/pinned-harness', 'dev-usb,newt-core/pinned-harness', 'unreviewed-feature'):
            with self.subTest(features=features), tempfile.TemporaryDirectory() as directory:
                output = Path(directory)/'absent'
                with patch.object(sys, 'argv', ['rust-app-build.py', '--output', str(output),
                         '--features', features]), patch.object(BUILD.subprocess, 'run') as dispatch, \
                         patch('sys.stderr'), self.assertRaises(SystemExit):
                    BUILD.main()
                dispatch.assert_not_called()
                self.assertFalse(output.exists())

    def test_full_product_features_remain_available(self):
        self._relocated(['--clean', '--features', 'dev-usb,wifi-update,embedded-sample'])

    def test_daily_build_has_all_features_and_canonical_outputs(self):
        self._relocated(['--daily', '--clean'])

    def test_ambient_flags_and_compiler_wrappers_cannot_override_the_daily_build(self):
        with patch.dict(os.environ, {'RUSTC_WRAPPER': '/outside/compiler-wrapper',
                         'CARGO_ENCODED_RUSTFLAGS': '-Copt-level=0',
                         'LD_PRELOAD': '/outside/override.so', 'LD_LIBRARY_PATH': '/outside',
                         'PYTHONOPTIMIZE': '2'}):
            self._relocated(['--daily', '--clean'])

    def test_daily_build_refuses_feature_omissions_or_partial_builds(self):
        for options in (['--native-only'], ['--rust-only'], ['--features', 'dev-usb'],
                        ['--package', 'another-package']):
            with self.subTest(options=options), \
                    patch.object(sys, 'argv', ['rust-app-build.py', '--daily', *options]), \
                    patch.object(BUILD.subprocess, 'run') as dispatch, redirect_stderr(io.StringIO()), \
                    self.assertRaises(SystemExit):
                BUILD.main()
            dispatch.assert_not_called()

    def test_changed_daily_dependency_scope_dispatches_nothing(self):
        with tempfile.TemporaryDirectory() as directory:
            project = Path(directory)
            (project / 'platformio-rust-app.ini').write_bytes(
                (ROOT / 'platformio-rust-app.ini').read_bytes() + b'\nextra_scripts = unreviewed.py\n')
            output = project / 'absent'
            with patch.object(BUILD, 'ROOT', project), \
                    patch.object(sys, 'argv', ['rust-app-build.py', '--daily', '--clean',
                                              '--output', str(output)]), \
                    patch.object(BUILD.subprocess, 'run') as dispatch, \
                    self.assertRaisesRegex(ValueError, 'reviewed dependency/build scope'):
                BUILD.main()
            dispatch.assert_not_called()
            self.assertFalse(output.exists())

    def test_failed_toolchain_verification_dispatches_no_build_or_output(self):
        with tempfile.TemporaryDirectory() as directory:
            project = Path(directory) / 'project'
            output = project / 'absent'
            command = [sys.executable, '-B', str(project / 'tools/rust-toolchain.py'), '--verify']
            with patch.object(BUILD, 'ROOT', project), \
                    patch.object(sys, 'argv', ['rust-app-build.py', '--output', str(output)]), \
                    patch.object(BUILD.subprocess, 'run',
                                 side_effect=subprocess.CalledProcessError(1, command)) as dispatch, \
                    self.assertRaises(subprocess.CalledProcessError):
                BUILD.main()
            dispatch.assert_called_once_with(command, cwd=project, check=True)
            self.assertFalse(output.exists())

    def test_default_clean_image_uses_only_relocated_inputs(self):
        self._relocated(['--clean'])

    def test_native_only_keeps_the_existing_archive(self):
        self._relocated(['--native-only'])

    def test_changed_generated_bundle_refuses_link(self):
        with self.assertRaisesRegex(RuntimeError, 'TLS certificate bundle changed'):
            self._relocated(['--clean'], b'changed certificate bundle')

    def test_rust_only_does_not_load_the_sdk(self):
        with tempfile.TemporaryDirectory() as directory:
            project = Path(directory)
            (project / 'rust/firmware/native').mkdir(parents=True)
            (project / 'rust/firmware/native/firmware_version.h').write_bytes(
                (ROOT / 'rust/firmware/native/firmware_version.h').read_bytes())
            (project / 'rust/Cargo.toml').write_text((ROOT / 'rust/Cargo.toml').read_text())

            def run(command, **options):
                if command[1:2] == ['build']:
                    return subprocess.CompletedProcess(command, 0, stdout=cargo_build(project))
                value = 'a' * 12 if command[:2] == ['git', 'rev-parse'] else ''
                return subprocess.CompletedProcess(command, 0, stdout=value)
            with patch.object(BUILD, 'ROOT', project), \
                    patch.object(sys, 'argv', ['rust-app-build.py', '--rust-only']), \
                    patch.object(BUILD.subprocess, 'run', side_effect=run) as calls, \
                    patch.object(BUILD.importlib.util, 'spec_from_file_location',
                                 side_effect=AssertionError('SDK loaded for archive-only build')):
                BUILD.main()
            self.assertEqual(sum(call.args[0][0].endswith('/cargo')
                                 for call in calls.call_args_list), 1)


class ArchiveClean(unittest.TestCase):
    def test_clean_removes_the_cross_build_output(self):
        """--clean must leave no <triple>/release output for a build to reuse (#281)."""
        toolchain = ROOT / '.toolchain/rust/toolchain/bin'
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            optional_dependencies.copy_rust(ROOT / 'rust', root / 'rust')
            target = root / '.build/rust-app/target'
            for output in ('release/libnewt.a', f'{rust_app_archive.TARGET}/release/libnewt_app_image.a',
                           f'{rust_app_archive.TARGET}/release/deps/newt.o'):
                (target / output).parent.mkdir(parents=True, exist_ok=True)
                (target / output).write_bytes(b'stale')
            rust_app_archive.clean_archive(
                root, toolchain, rust_app_archive.build_environment(root, toolchain, {}))
            self.assertFalse((target / rust_app_archive.TARGET / 'release').exists())
            self.assertFalse((target / 'release').exists())

    def test_clean_sd_maint_lane_preserves_shipping_archive(self):
        toolchain = ROOT / '.toolchain/rust/toolchain/bin'
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            optional_dependencies.copy_rust(ROOT / 'rust', root / 'rust')
            shipping = root / '.build/rust-app/target' / rust_app_archive.TARGET / 'release/libnewt_app_image.a'
            maint = root / '.build/rust-app-sd-maint/target'
            maint_lib = maint / rust_app_archive.TARGET / 'release/libnewt_app_image.a'
            for path in (shipping, maint_lib):
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(b'archive')
            rust_app_archive.clean_archive(
                root, toolchain, rust_app_archive.build_environment(root, toolchain, {}), target_dir=maint)
            self.assertFalse(maint_lib.exists())
            self.assertTrue(shipping.is_file())


class DailyConfiguration(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        (self.root / daily_firmware.SOURCE_CONFIGURATION).write_bytes(
            (ROOT / daily_firmware.SOURCE_CONFIGURATION).read_bytes())
        self.bundle = self.root / '.build/regional-dev-usb/crt/x509_crt_bundle'
        self.bundle.parent.mkdir(parents=True)
        self.bundle.write_bytes(b'fixed certificate fixture')
        pin = patch.object(daily_firmware, 'CRT_BUNDLE_SHA256',
                           hashlib.sha256(self.bundle.read_bytes()).hexdigest())
        pin.start()
        self.addCleanup(pin.stop)
        self.output = self.root / daily_firmware.CONFIGURATION

    def write(self, config):
        with self.output.open('w') as stream:
            config.write(stream)

    def test_generated_inputs_have_exactly_the_reviewed_scope(self):
        for identifier in ('a' * 12, 'a' * 12 + '-dirty'):
            self.write(daily_firmware.generated_configuration(self.root, identifier, '2026-11-16'))
            daily_firmware.require_generated_configuration(self.root, self.output)

    def test_pq_native_source_is_strictly_hub_gated(self):
        pq_unit = '+<rust/salamander/board/native/pq/nb_pq_mlkem.c>'
        pq_inc = '-Irust/salamander/board/native/pq'
        off = daily_firmware.generated_configuration(self.root, 'a' * 12, '2026-11-16', hub=False)
        self.assertNotIn('nb_pq_mlkem.c', off['env:newt_x3']['build_src_filter'])
        self.assertNotIn(pq_inc, off['env:newt_x3']['build_flags'])
        hub = daily_firmware.generated_configuration(self.root, 'a' * 12, '2026-11-16', hub=True)
        self.assertIn(pq_unit, hub['env:newt_x3']['build_src_filter'])
        self.assertIn(pq_inc, hub['env:newt_x3']['build_flags'])
        self.write(hub)
        daily_firmware.require_generated_configuration(self.root, self.output, hub=True)

    def test_sd_maint_uses_isolated_x3_lane_and_rejects_adoption_pair(self):
        maint_bundle = self.root / '.build/regional-dev-usb-sd-maint/crt/x509_crt_bundle'
        maint_bundle.parent.mkdir(parents=True)
        maint_bundle.write_bytes(self.bundle.read_bytes())
        plain = daily_firmware.generated_configuration(self.root, 'a' * 12, '2026-11-16')
        self.assertEqual(plain['platformio']['build_dir'], '.pio/regional-dev-usb/build')
        self.assertEqual(plain['platformio']['libdeps_dir'], '.pio/regional-dev-usb/libdeps')
        self.assertIn('-L.build/rust-app/ld', plain['env:newt_x3']['build_flags'])
        self.assertNotIn('rust-app-sd-maint', plain['env:newt_x3']['build_flags'])
        maint = daily_firmware.generated_configuration(self.root, 'a' * 12 + '-sd-maint', '2026-11-16', sd_maint=True)
        self.assertEqual(maint['platformio']['build_dir'], '.pio/regional-dev-usb-sd-maint/build')
        self.assertEqual(maint['platformio']['libdeps_dir'], '.pio/regional-dev-usb-sd-maint/libdeps')
        self.assertIn('-L.build/rust-app-sd-maint/ld', maint['env:newt_x3']['build_flags'])
        self.assertNotIn('-L.build/rust-app/ld', maint['env:newt_x3']['build_flags'])
        self.assertIn('.build/regional-dev-usb-sd-maint/crt/x509_crt_bundle', maint['env:newt_x3']['build_flags'])
        self.assertNotIn('.build/regional-dev-usb/crt/x509_crt_bundle', maint['env:newt_x3']['build_flags'])
        self.write(maint)
        daily_firmware.require_generated_configuration(self.root, self.output, sd_maint=True)
        with self.assertRaises(ValueError):
            daily_firmware.generated_configuration(
                self.root, 'a' * 12 + '-adoption-cut-sd-maint', '2026-11-16',
                hub=True, adoption_bench=True, sd_maint=True)

    def test_extra_flags_scripts_dependencies_or_paths_are_rejected(self):
        for section, key, value in (
                ('env:newt_x3', 'extra_scripts', 'post:unreviewed.py'),
                ('env:newt_x3', 'lib_deps', 'https://example.invalid/dependency'),
                ('env:newt_x3', 'build_flags', '-std=gnu++2a'),
                ('env:newt_x3', 'build_unflags', '-fstack-usage'),
                ('platformio', 'extra_configs', 'other.ini'),
                ('platformio', 'build_dir', '/outside/build'),
                ('platformio', 'libdeps_dir', '/outside/dependencies'),
                ('DEFAULT', 'injected', 'unreviewed')):
            with self.subTest(section=section, key=key):
                config = daily_firmware.generated_configuration(self.root, 'a' * 12, '2026-11-16')
                config[section][key] = value
                self.write(config)
                with self.assertRaises(ValueError):
                    daily_firmware.require_generated_configuration(self.root, self.output)

    def test_identifier_format_and_pinned_bundle_cannot_drift(self):
        for identifier, date in (('a' * 12 + '-other', '2026-11-16'),
                                 ('a' * 12, 'Nov 16 2026')):
            with self.subTest(identifier=identifier, date=date), self.assertRaises(ValueError):
                daily_firmware.generated_configuration(self.root, identifier, date)
        self.bundle.write_bytes(b'changed bundle')
        with self.assertRaisesRegex(ValueError, 'certificate bundle changed'):
            daily_firmware.generated_configuration(self.root, 'a' * 12, '2026-11-16')


class PinnedHarness(unittest.TestCase):
    """The pinned-harness feature skips the open-time ZIP member check (#60)."""

    def test_only_host_harnesses_and_core_tests_enable_it(self):
        users = {}
        for manifest in sorted((ROOT / 'rust').glob('**/Cargo.toml')):
            if 'pinned-harness' in manifest.read_text():
                users[manifest.parent.relative_to(ROOT / 'rust').as_posix()] = tomllib.loads(manifest.read_text())
        self.assertEqual(set(users), {'core', 'host'})
        core = users['core']
        self.assertEqual(core['features']['pinned-harness'], [])
        self.assertEqual(core['dev-dependencies']['newt-core']['features'], ['pinned-harness'])
        self.assertNotIn('pinned-harness', core['features'].get('default', []))
        self.assertNotIn('pinned-harness', str(core.get('dependencies', {})))
        self.assertEqual(users['host']['dependencies']['newt-core']['features'], ['pinned-harness'])
        # The host harness crate is a leaf, so no other graph inherits its features.
        host = users['host']['package']['name']
        for manifest in (ROOT / 'rust').glob('**/Cargo.toml'):
            if manifest.parent.name != 'host':
                self.assertNotIn(host, manifest.read_text(), manifest)

    def resolved_core_features(self, package, features):
        """newt-core's features as Cargo resolves them for one RV32 build."""
        toolchain = ROOT / '.toolchain/rust/toolchain/bin'
        env = {k: v for k, v in os.environ.items() if not k.startswith(('CARGO_', 'RUST'))}
        with tempfile.TemporaryDirectory() as home:
            env.update(CARGO_HOME=home, RUSTC=str(toolchain / 'rustc'))
            tree = subprocess.run(
                [toolchain / 'cargo', 'tree', '--offline', '--locked', '-p', package,
                 '--target', rust_app_archive.TARGET, '-e', 'normal,build', '--prefix', 'none',
                 '--format', '{p} [{f}]', '--features', features],
                cwd=ROOT / 'rust', env=env, capture_output=True, text=True, check=True).stdout
        lines = {line for line in tree.splitlines() if line.startswith('newt-core ')}
        self.assertTrue(lines, tree)
        return {feature for line in lines for feature in line.split('[', 1)[1].split(']', 1)[0].split(',') if feature}

    def test_the_firmware_build_never_resolves_it(self):
        self.assertNotIn('pinned-harness', self.resolved_core_features('newt-app-image', ','.join(daily_firmware.FEATURES)))
        # Control: the same query does see it where a harness turns it on.
        self.assertIn('pinned-harness', self.resolved_core_features('newt-parity', 'xml-native'))

    def test_dev_usb_sd_maint_is_opt_in_and_excluded_from_shipping_images(self):
        for features in (daily_firmware.FEATURES, daily_firmware.HUB_FEATURES, daily_firmware.HUB_FOUNDER_FEATURES):
            self.assertNotIn('dev-usb-sd-maint',
                             self.resolved_core_features('newt-app-image', ','.join(features)))
        opt_in = self.resolved_core_features(
            'newt-app-image', ','.join(daily_firmware.FEATURES + ('dev-usb-sd-maint',)))
        self.assertIn('dev-usb-sd-maint', opt_in)
        with self.assertRaises(ValueError):
            daily_firmware.require_daily_image({
                'image': daily_firmware.IMAGE,
                'features': list(daily_firmware.FEATURES) + ['dev-usb-sd-maint'],
            })
        nvs_spec = importlib.util.spec_from_file_location('verify_nvs_guard', ROOT / 'tools/verify-nvs-guard.py')
        nvs_guard = importlib.util.module_from_spec(nvs_spec)
        nvs_spec.loader.exec_module(nvs_guard)
        plain_syms = '40120000 g     F .flash.text 00000010 newt_rust_app_run\n'
        maint_syms = (
            '42001000 g     F .flash.text 00000020 newt_core::dev_sd_maint::run\n'
            '42001040 g     F .flash.text 00000020 newt_app_image::app_runtime::card_write::sd_maint_lease\n'
            '42001080 l     F .flash.text 00000078 <newt_app_image::app_dev::Publication as newt_app_image::dev_usb::types::Device>::sd_maint\n'
            '42001100 g     F .flash.text 00000010 dev_sd_maint\n'
            '42001120 g     F .flash.text 00000010 sd_maint\n'
            '42001140 g     F .flash.text 00000010 sdmaint\n'
        )
        nvs_guard.validate_sd_maint_boundary(plain_syms, sd_maint=False)
        nvs_guard.validate_sd_maint_boundary(plain_syms + maint_syms, sd_maint=True)
        for line in maint_syms.splitlines():
            with self.subTest(line=line), self.assertRaisesRegex(RuntimeError, 'bench-only dev-usb-sd-maint'):
                nvs_guard.validate_sd_maint_boundary(plain_syms + line + '\n', sd_maint=False)
        with self.assertRaisesRegex(RuntimeError, 'no dev_sd_maint symbols'):
            nvs_guard.validate_sd_maint_boundary(plain_syms, sd_maint=True)

    def test_page_turn_trace_is_opt_in_and_excluded_from_shipping_image(self):
        daily = self.resolved_core_features('newt-app-image', ','.join(daily_firmware.FEATURES))
        self.assertNotIn('page-turn-trace', daily)
        diagnostic = self.resolved_core_features(
            'newt-app-image', ','.join(daily_firmware.FEATURES + ('page-turn-trace',)))
        self.assertIn('page-turn-trace', diagnostic)
        with self.assertRaises(ValueError):
            daily_firmware.require_daily_image({
                'image': daily_firmware.IMAGE,
                'features': list(daily_firmware.FEATURES) + ['page-turn-trace'],
            })
        # Release build tooling stays free of diagnostic flags.
        self.assertNotIn('--page-turn-trace', (ROOT / 'tools/firmware-build.py').read_text())
        spec = importlib.util.spec_from_file_location(
            'page_turn_trace_build', ROOT / 'tools/page-turn-trace-build.py')
        diag = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(diag)
        self.assertEqual(diag.DIAGNOSTIC_FEATURES, daily_firmware.FEATURES + ('page-turn-trace',))
        with patch.object(sys, 'argv', ['page-turn-trace-build.py', '--health-report']), \
                redirect_stderr(io.StringIO()):
            with self.assertRaises(SystemExit) as exited:
                diag.main()
            self.assertEqual(exited.exception.code, 2)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            receipt = root / 'artifacts/code-health-regional-dev-usb.json'
            receipt.parent.mkdir(parents=True)
            with patch.object(diag, 'ROOT', root), \
                    patch('code_health_resources.check_resources') as check:
                diag.write_diagnostic_report(receipt, {'ok': True})
                check.assert_not_called()
                self.assertEqual(json.loads(receipt.read_text()), {'ok': True})

    PINNED_HARNESS_ERROR = 'pinned-harness skips the open-time member check; never enable it on firmware'
    COMPILE_GUARD = (
        '#[cfg(all(feature = "pinned-harness", target_os = "none"))]\n'
        f'compile_error!("{PINNED_HARNESS_ERROR}");'
    )
    UNVERIFIED_CFG = '#[cfg(all(feature = "pinned-harness", not(target_os = "none")))]'
    UNVERIFIED_GUARD = f'{UNVERIFIED_CFG}\n    pub const fn unverified('

    def _assert_bare_metal_guard(self, source):
        self.assertIn(self.COMPILE_GUARD, source,
                      'member_check.rs lost the bare-metal pinned-harness compile_error! guard')
        self.assertIn(self.UNVERIFIED_GUARD, source,
                      'Checked::unverified must be excluded on bare-metal targets')

    def _cargo_core(self, workspace, target_dir, *args):
        toolchain = ROOT / '.toolchain/rust/toolchain/bin'
        env = {k: v for k, v in os.environ.items()
               if not k.startswith(('CARGO_', 'RUST', 'CCC_'))
               and k not in ('PYTHONOPTIMIZE', 'LD_PRELOAD', 'LD_LIBRARY_PATH')}
        home = target_dir / 'cargo-home'
        home.mkdir(parents=True, exist_ok=True)
        env.update(
            CARGO_HOME=str(home),
            CARGO_NET_OFFLINE='true',
            CARGO_BUILD_JOBS='2',
            CARGO_INCREMENTAL='0',
            RUSTC=str(toolchain / 'rustc'),
            RUSTFLAGS='-Dwarnings',
        )
        return subprocess.run(
            [toolchain / 'cargo', *args, '--offline', '--locked', '-p', 'newt-core',
             '--jobs', '2', '--target-dir', str(target_dir)],
            cwd=workspace, env=env, capture_output=True, text=True,
        )

    def _assert_bare_metal_compile_refusal(self, workspace, target_dir):
        result = self._cargo_core(
            workspace, target_dir, 'check', '--lib',
            '--target', rust_app_archive.TARGET, '--features', 'pinned-harness',
        )
        self.assertNotEqual(result.returncode, 0,
                            'bare-metal pinned-harness build unexpectedly succeeded')
        self.assertIn(self.PINNED_HARNESS_ERROR, result.stderr)

    def test_firmware_targets_refuse_it_at_compile_time(self):
        source = (ROOT / 'rust/core/src/member_check.rs').read_text()
        self._assert_bare_metal_guard(source)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            target_dir = root / 'target'
            self._assert_bare_metal_compile_refusal(ROOT / 'rust', target_dir)
            # Without pinned-harness, the same bare-metal target compiles cleanly.
            bare = self._cargo_core(
                ROOT / 'rust', target_dir, 'check', '--lib', '--target', rust_app_archive.TARGET)
            self.assertEqual(bare.returncode, 0, bare.stderr)
            # Host library and integration tests using Checked::unverified still compile and pass.
            host_lib = self._cargo_core(
                ROOT / 'rust', target_dir, 'check', '--lib', '--features', 'pinned-harness')
            self.assertEqual(host_lib.returncode, 0, host_lib.stderr)
            host_test = self._cargo_core(
                ROOT / 'rust', target_dir, 'test', '--test', 'zip_container')
            self.assertEqual(host_test.returncode, 0, host_test.stderr)
            self.assertRegex(host_test.stdout, r'test result: ok\. [1-9]\d* passed; 0 failed; 0 ignored')
            if gate_tier.negative_controls(__file__):
                workspace = root / 'rust'
                optional_dependencies.copy_rust(ROOT / 'rust', workspace)
                copy_member_check = workspace / 'core/src/member_check.rs'
                # Control 1: removing the compile_error! guard lets bare-metal pinned-harness compile.
                self.assertEqual(source.count(self.COMPILE_GUARD), 1)
                without_guard = source.replace(self.COMPILE_GUARD, '')
                copy_member_check.write_text(without_guard)
                with self.assertRaises(AssertionError):
                    self._assert_bare_metal_guard(without_guard)
                with self.assertRaisesRegex(AssertionError, 'unexpectedly succeeded'):
                    self._assert_bare_metal_compile_refusal(workspace, target_dir)
                # Control 2: narrowing the guard back to one CPU architecture fails the guard check.
                arch_only = source.replace(
                    self.COMPILE_GUARD,
                    self.COMPILE_GUARD.replace('target_os = "none"', 'target_arch = "riscv32"'),
                )
                with self.assertRaises(AssertionError):
                    self._assert_bare_metal_guard(arch_only)
                # Control 3: exposing Checked::unverified on bare-metal targets fails the guard check.
                self.assertEqual(source.count(self.UNVERIFIED_CFG), 1)
                unscoped_unverified = source.replace(
                    self.UNVERIFIED_CFG, '#[cfg(feature = "pinned-harness")]')
                with self.assertRaises(AssertionError):
                    self._assert_bare_metal_guard(unscoped_unverified)


# Files under test are read fresh, so a negative control can change their text.
MUTANTS: dict[str, str] = {}
NATIVE = ROOT / '.toolchain/platformio/packages/toolchain-riscv32-esp/bin'
ARCHIVE = '.build/rust-app/target/riscv32imc-unknown-none-elf/release/libnewt_app_image.a'
# The pinned firmware compiler.
CC = f'{NATIVE}/riscv32-esp-elf-gcc -march=rv32imc -mabi=ilp32'
HUB_FLAGS = ('-DNEWT_HUB', '-include', 'newt_hub.h')
IMAGES = ('firmware.elf', 'firmware.relocs.elf', 'firmware.bin')
# PlatformIO's build in miniature, run by its pinned SCons with its two jobs:
# each unit compiled with the config's forced includes and the build's
# defines, both links (firmware.elf, and firmware.relocs.elf by
# tools/rust_app_link.py) without the link script's own flags, firmware.bin
# made from firmware.elf, and the link script run as PlatformIO runs it.
SCONSTRUCT = '''
import json
from pathlib import Path
from SCons.Tool import createObjBuilders
spec = json.loads(Path('spec.json').read_text())
env = Environment(tools=[], BUILDERS={'Program': Builder(action='$LINKCOM')}, **spec['env'])
# SCons filters the caller's environment. Keep compiler scratch in this temporary project.
env['ENV']['TMPDIR'] = str(Path.cwd())
compile_object, _ = createObjBuilders(env)
for suffix in ('.c', '.cxx'):
    compile_object.add_action(suffix, '$CCCOM')
objects = []
for name, unit in spec['units']:
    if 'ENV' in unit:
        unit['ENV'] = {**env['ENV'], **unit['ENV']}
    objects.extend(env.Object(f'build/{name}.o', f'src/{name}', **unit))
env.Append(LIBS=[env.File(each) if '/' in each else each for each in spec['libs']])
env['PIOBUILDFILES'], env['PIOMAINPROG'] = objects, env.Program(env.subst('$PROGPATH'), objects)
env.Alias('buildprog', env.Command('$BUILD_DIR/${PROGNAME}.bin', env['PIOMAINPROG'], Copy('$TARGET', '$SOURCE')))
exec(compile(Path('rust_app_link.py').read_text(), 'rust_app_link.py', 'exec'), {'Import': lambda name: None, 'env': env})
'''


def source_of(path: str) -> str:
    return MUTANTS.get(path) or (ROOT / path).read_text()


def forced_includes() -> list[str]:
    """The `-include` flags of the firmware's build_flags."""
    config = configparser.ConfigParser(interpolation=None)
    config.read_string(source_of('platformio-rust-app.ini'))
    flags = shlex.split(config['env:newt_x3']['build_flags'])
    return [flag for index, flag in enumerate(flags) if '-include' in (flag, *flags[index - 1:index])]


def marks_of(path: str) -> str:
    return '\n'.join(re.findall(r'^core::arch::global_asm!\(".pushsection \.newt\.hub.*$', source_of(path), re.M))


@functools.cache
def rust_archive(marks: str) -> bytes:
    """The Rust archive's bytes: one object of `marks`, compiled by the pinned
    rustc for the firmware target, with NEWT_RUST_UNIT, which the link pulls in."""
    with tempfile.TemporaryDirectory() as directory:
        crate, member = Path(directory) / 'lib.rs', Path(directory) / 'newt_app_image-0.rcgu.o'
        crate.write_text(f'#![no_std]\n{marks}\n#[unsafe(no_mangle)]\npub static NEWT_RUST_UNIT: u8 = 0;\n')
        subprocess.run([str(ROOT / '.toolchain/rust/toolchain/bin/rustc'), '--edition', '2024', '--crate-type', 'lib',
                        '--emit', 'obj', '--target', rust_app_archive.TARGET, '-o', str(member), str(crate)], check=True)
        subprocess.run([str(NATIVE / 'riscv32-esp-elf-ar'), 'rcs', str(member.with_name('lib.a')), str(member)], check=True)
        return member.with_name('lib.a').read_bytes()


def rust(hub: bool) -> bytes:
    """The archive of rust/firmware/lib.rs's canary and, with `hub`, rust/hub-mark's mark."""
    return rust_archive(marks_of('rust/firmware/lib.rs') + ('\n' + marks_of('rust/hub-mark/lib.rs') if hub else ''))


@functools.cache
def unified_archive(mark: str, unified: bool) -> bytes:
    """A staticlib built by the pinned Cargo like the Rust archive, whose crate
    `leaf` has a `hub` feature as the workspace's crates do (with `mark` the
    mark crate's source). The top crate never asks for `hub`; with `unified`,
    another of its dependencies does, and Cargo's feature unification turns it on."""
    with tempfile.TemporaryDirectory() as directory:
        root = Path(directory)
        profile = tomllib.loads(source_of('rust/Cargo.toml'))['profile']['release']
        crates = {
            'Cargo.toml': '[workspace]\nmembers = ["mark", "leaf", "other", "top"]\nresolver = "2"\n[profile.release]\n'
                          + ''.join(f'{key} = {json.dumps(value)}\n' for key, value in profile.items()
                                    if not isinstance(value, dict)),
            'mark/Cargo.toml': '[package]\nname = "newt-hub-mark"\nversion = "0.0.0"\nedition = "2024"\n[lib]\npath = "lib.rs"\n',
            'mark/lib.rs': mark,
            'leaf/Cargo.toml': '[package]\nname = "leaf"\nversion = "0.0.0"\nedition = "2024"\n[features]\n'
                               'hub = ["dep:newt-hub-mark"]\n[dependencies]\n'
                               'newt-hub-mark = { path = "../mark", optional = true }\n',
            'leaf/src/lib.rs': '#![no_std]\n#![forbid(unsafe_code)]\n#[cfg(feature = "hub")]\nextern crate newt_hub_mark;\n'
                               'pub fn leaf() -> u8 { 1 }\n',
            'other/Cargo.toml': '[package]\nname = "other"\nversion = "0.0.0"\nedition = "2024"\n[dependencies]\n'
                                'leaf = { path = "../leaf", features = ["hub"] }\n',
            'other/src/lib.rs': '#![no_std]\n',
            'top/Cargo.toml': '[package]\nname = "top"\nversion = "0.0.0"\nedition = "2024"\n[lib]\n'
                              'crate-type = ["staticlib"]\n[dependencies]\nleaf = { path = "../leaf" }\n'
                              + ('other = { path = "../other" }\n' if unified else ''),
            'top/src/lib.rs': f'#![no_std]\n{marks_of("rust/firmware/lib.rs")}\n#[unsafe(no_mangle)]\n'
                              'pub static NEWT_RUST_UNIT: u8 = 0;\n#[unsafe(no_mangle)]\npub extern "C" fn top() -> u8 '
                              '{ leaf::leaf() }\n#[panic_handler]\nfn panic(_: &core::panic::PanicInfo) -> ! { loop {} }\n'}
        for path, text in crates.items():
            (root / path).parent.mkdir(parents=True, exist_ok=True)
            (root / path).write_text(text)
        toolchain = ROOT / '.toolchain/rust/toolchain/bin'
        subprocess.run([str(toolchain / 'cargo'), 'build', '--offline', '--release', '-p', 'top', '--target',
                        rust_app_archive.TARGET], cwd=root, check=True, capture_output=True,
                       env=archive_tool().build_environment(ROOT, toolchain, {}))
        return (root / f'target/{rust_app_archive.TARGET}/release/libtop.a').read_bytes()


def archive_tool() -> types.ModuleType:
    module = types.ModuleType('rust_app_archive')
    exec(compile(source_of('tools/rust_app_archive.py'), 'rust_app_archive.py', 'exec'), module.__dict__)
    return module


class HubUnits(unittest.TestCase):
    """Each unit compiled with Hub on marks the image's ELF, so the link stops
    unless an image has Hub marks exactly when its build has the switch."""

    @staticmethod
    def linked(hub, *units, rust_bytes=None, files=None, targets=('buildprog',), **link):
        """Builds `targets` with SCONSTRUCT in a fresh project, with the Hub
        switch when `hub`: a unit is its Object's construction variables, with
        TEXT its source and NAME its file (a plain C unit unless given); `link`
        sets construction variables, with a Path in LIBS as a file.
        `rust_bytes` is the Rust archive (rust(hub) unless given). `files` are
        more project files. The result has `images`, the names of the images
        it left, and `elf`, firmware.elf's bytes if it is left."""
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            archive = root / ARCHIVE
            archive.parent.mkdir(parents=True)
            archive.write_bytes(rust(hub) if rust_bytes is None else rust_bytes)
            forced = forced_includes()
            files = {**{path: source_of(path) for path in forced[1::2]}, **(files or {}),
                     'rust_app_link.py': source_of('tools/rust_app_link.py'), 'SConstruct': SCONSTRUCT}
            named = []
            for index, unit in enumerate(units):
                unit = dict(unit)
                named.append((unit.pop('NAME', f'unit{index}.c'), unit))
                files[f'src/{named[-1][0]}'] = unit.pop('TEXT', 'static int unit;\n')
            for path, text in files.items():
                (root / path).parent.mkdir(parents=True, exist_ok=True)
                (root / path).write_text(text)
            libraries = [str(each) for each in link.pop('LIBS', ())]
            (root / 'spec.json').write_text(json.dumps({'units': named, 'libs': libraries, 'env': {
                'PROJECT_DIR': str(root), 'BUILD_DIR': str(root / 'build'), 'PROGNAME': 'firmware', 'PROGSUFFIX': '.elf',
                'PROGPATH': '$BUILD_DIR/${PROGNAME}${PROGSUFFIX}', 'CC': CC, 'CCFLAGS': [],
                'FORCED': forced, 'CPPDEFINES': ['NEWT_HUB=1'] if hub else [], 'CPPDEFPREFIX': '-D', 'CPPDEFSUFFIX': '',
                'CCCOM': '$CC -o $TARGET -c $FORCED $_CPPDEFFLAGS $CCFLAGS $SOURCES',
                'LIBDIRPREFIX': '-L', 'LIBDIRSUFFIX': '', 'LIBLINKPREFIX': '-l', 'LIBLINKSUFFIX': '', 'LINKEXTRA': '',
                'LINKCOM': f'{NATIVE}/riscv32-esp-elf-gcc -nostdlib -Wl,-e,0 -Wl,-u,hubby -Wl,-u,NEWT_RUST_UNIT '
                           '$LINKEXTRA -o $TARGET $SOURCES $_LIBDIRFLAGS $_LIBFLAGS', **link}}))
            result = subprocess.run([sys.executable, str(ROOT / '.toolchain/platformio/packages/tool-scons/scons.py'),
                                     '-s', '-Q', '-j2', *targets], cwd=root, capture_output=True, text=True)
            result.images = {name for name in IMAGES if (root / 'build' / name).exists()}
            result.elf = (root / 'build/firmware.elf').read_bytes() if 'firmware.elf' in result.images else None
            return result

    def stops(self, result, marks, hub=False):
        """The build failed, each link that ran said its image has `marks`
        (each letter once, in any order), and no image is left."""
        marks = '|'.join(map(''.join, itertools.permutations(marks)))
        self.assertNotEqual(result.returncode, 0)
        lines = set(result.stdout.splitlines())
        self.assertTrue(lines, result.stderr)
        for line in lines:
            self.assertRegex(line, rf"^Hub mismatch: \S*build/firmware(\.relocs)?\.elf has the Hub marks b'({marks})', "
                                   rf"but this build is Hub-{'on' if hub else 'off'}$")
        self.assertEqual(result.images, set())

    def passes(self, result, images=IMAGES):
        self.assertEqual((result.returncode, result.stdout, result.images), (0, '', set(images)), result.stderr)

    @staticmethod
    def library(folder: Path, flags=()) -> Path:
        """libhubby.a in `folder`: one unit that defines hubby (which the link
        pulls in), compiled with `flags` beside newt_hub.h."""
        folder.mkdir()
        (folder / 'hubby.c').write_text('int hubby;\n')
        (folder / 'newt_hub.h').write_text(source_of('rust/firmware/native/newt_hub.h'))
        subprocess.run([*shlex.split(CC), *flags, '-c', 'hubby.c', '-o', 'hubby.o'], cwd=folder, check=True)
        subprocess.run([str(NATIVE / 'riscv32-esp-elf-ar'), 'rcs', 'libhubby.a', 'hubby.o'], cwd=folder, check=True)
        return folder / 'libhubby.a'

    def routes(self, folder: Path):
        """(route, units, link): ways a unit compiled with Hub on reaches a Hub-off image."""
        yield 'one unit', [{}, {'CCFLAGS': ['-DNEWT_HUB']}], {}
        # Only some of its code is referenced, and the rest collected.
        yield 'unit after --gc-sections', [{'CCFLAGS': ['-DNEWT_HUB', '-ffunction-sections', '-fdata-sections'],
                                            'TEXT': 'int hubby;\nint hub_unused(void) { return 1; }\n'}], \
            {'LINKEXTRA': '-Wl,--gc-sections'}
        library = self.library(folder / 'plain', HUB_FLAGS)
        yield 'library named by -l', [{}], {'LIBS': ['hubby'], 'LIBPATH': [str(library.parent)]}
        yield 'prebuilt archive', [{}], {'LIBS': [library]}

    def test_a_build_passes_when_its_marks_match_its_switch(self):
        self.passes(self.linked(False, {}, {}))
        self.passes(self.linked(True, {}, {}))
        # Hub code whose every byte the link collects leaves no mark.
        self.passes(self.linked(False, {'CCFLAGS': ['-DNEWT_HUB', '-ffunction-sections'],
                                        'TEXT': 'int hub_unused(void) { return 1; }\n'}, LINKEXTRA='-Wl,--gc-sections'))
        # Names that are not NEWT_HUB, and NEWT_HUB undefined again.
        self.passes(self.linked(False, {}, CPPDEFINES=['NEWT_HUB_TEST_DIAL=1']))
        self.passes(self.linked(False, {'CCFLAGS': ['-DNEWT_HUB', '-UNEWT_HUB']}))

    def test_hub_code_in_a_hub_off_build_stops_the_link(self):
        with tempfile.TemporaryDirectory() as directory:
            for route, units, link in self.routes(Path(directory)):
                with self.subTest(route):
                    self.stops(self.linked(False, *units, **link), 'CN')
        with self.subTest('the Rust archive'):
            self.stops(self.linked(False, {}, rust_bytes=rust(True)), 'NR')

    def test_newt_hub_0_builds_hub_off(self):
        zero = self.linked(False, {}, CPPDEFINES=['NEWT_HUB=0'])
        self.passes(zero)
        self.assertEqual(zero.elf, self.linked(False, {}).elf)

    def test_a_hub_on_build_missing_either_mark_stops_the_link(self):
        # A stale Hub-off Rust archive, and C units that missed newt_hub.h.
        self.stops(self.linked(True, {}, rust_bytes=rust(False)), 'CN', hub=True)
        self.stops(self.linked(True, {'FORCED': []}), 'NR', hub=True)

    def test_a_lost_hub_section_stops_the_link(self):
        discard = 'SECTIONS { /DISCARD/ : { *(.newt.hub) } } INSERT AFTER .text;\n'
        for case, link, left in (('orphans discarded', {'LINKEXTRA': '-Wl,--orphan-handling=discard'}, ''),
                                 ('a /DISCARD/ rule', {'LINKEXTRA': '-Wl,-T,discard.ld', 'files': {'discard.ld': discard}}, ''),
                                 ('no canary', {'rust_bytes': rust_archive('')}, 'C')):
            for hub in (False, True):
                with self.subTest(case, hub=hub):
                    self.stops(self.linked(hub, {}, **link), left if hub else '', hub)

    def test_a_crate_whose_hub_feature_another_turns_on_marks_the_archive(self):
        mark = source_of('rust/hub-mark/lib.rs')
        self.passes(self.linked(False, {}, rust_bytes=unified_archive(mark, False)))
        self.stops(self.linked(False, {}, rust_bytes=unified_archive(mark, True)), 'NR')

    def test_every_hub_feature_of_the_workspace_brings_the_mark(self):
        # The pattern the test above proves, on each of the workspace's crates:
        # Hub code is reached only through `hub`, which links the mark crate.
        for member in tomllib.loads(source_of('rust/Cargo.toml'))['workspace']['members']:
            manifest = tomllib.loads(source_of(f'rust/{member}/Cargo.toml'))
            features = manifest.get('features', {})
            with self.subTest(member):
                for name, dependency in manifest.get('dependencies', {}).items():
                    if name.startswith('newt-hub-'):
                        self.assertTrue(dependency.get('optional'), name)
                for name, enables in features.items():
                    if name != 'hub' and 'hub' in (name + str(enables)):
                        self.assertIn('hub', enables, name)
                if 'hub' in features:
                    self.assertIn('dep:newt-hub-mark', features['hub'])
                    root = manifest.get('lib', {}).get('path', 'src/lib.rs')
                    self.assertIn('\n#[cfg(feature = "hub")]\nextern crate newt_hub_mark;\n',
                                  source_of(f'rust/{member}/{root}'))

    def test_the_side_link_is_checked_on_its_own(self):
        self.stops(self.linked(False, {}, {'CCFLAGS': ['-DNEWT_HUB']}, targets=('build/firmware.relocs.elf',)), 'CN')

    def test_only_the_marker_reads_or_defines_newt_hub(self):
        # Each would compile Hub code with no mark, or read a stale marker.
        for case, unit, files, error in (
                ('a .cxx source', {'NAME': 'unit.cxx', 'TEXT': '#define NEWT_HUB 1\n'}, {}, 'poisoned'),
                ('a header CPATH finds after the marker', {'TEXT': '#include "board_config.h"\n',
                 'ENV': {'CPATH': 'shadow'}}, {'shadow/board_config.h': '#ifdef NEWT_HUB\n#endif\n'}, 'poisoned'),
                ('a stale newt_hub.h on the include path', {'TEXT': '#include "newt_hub.h"\n', 'CCFLAGS': ['-Ishadow']},
                 {'shadow/newt_hub.h': '#ifdef NEWT_HUB\nint hub_code;\n#endif\n'}, 'poisoned'),
                ('NEWT_HUB_ENABLED from a flag', {'CCFLAGS': ['-DNEWT_HUB_ENABLED=1']}, {},
                 'NEWT_HUB_ENABLED comes only from newt_hub.h')):
            with self.subTest(case):
                result = self.linked(False, {}, unit, files=files)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn(error, result.stderr)
                self.assertEqual((result.stdout, result.images), ('', set()))


# Each (file, old, new, test): the rule the test pins, broken.
CONTROLS = (
    # Every unit compiled with Hub on carries its mark.
    ('rust/firmware/native/newt_hub.h', '#if defined(__ELF__) && defined(NEWT_HUB_ENABLED)', '#if 0',
     'test_hub_code_in_a_hub_off_build_stops_the_link'),
    ('platformio-rust-app.ini', '\t-include rust/firmware/native/newt_hub.h\n', '',
     'test_hub_code_in_a_hub_off_build_stops_the_link'),
    ('rust/hub-mark/lib.rs', '.ascii \\"R\\"', '.ascii \\"\\"',
     'test_a_crate_whose_hub_feature_another_turns_on_marks_the_archive'),
    ('rust/core/Cargo.toml', '["dep:newt-hub-mark"]', '[]', 'test_every_hub_feature_of_the_workspace_brings_the_mark'),
    ('rust/core/src/lib.rs', 'extern crate newt_hub_mark;', '', 'test_every_hub_feature_of_the_workspace_brings_the_mark'),
    ('rust/firmware/Cargo.toml', 'hub-trace = ["hub", ', 'hub-trace = [',
     'test_every_hub_feature_of_the_workspace_brings_the_mark'),
    # Nothing else reads NEWT_HUB, and only a set, nonzero NEWT_HUB is Hub-on.
    ('rust/firmware/native/newt_hub.h', '#pragma GCC poison NEWT_HUB', '', 'test_only_the_marker_reads_or_defines_newt_hub'),
    ('rust/firmware/native/newt_hub.h', '#error "NEWT_HUB_ENABLED comes only from newt_hub.h"', '',
     'test_only_the_marker_reads_or_defines_newt_hub'),
    ('rust/firmware/native/newt_hub.h', '#if NEWT_HUB\n', '#ifdef NEWT_HUB\n', 'test_newt_hub_0_builds_hub_off'),
    ('tools/rust_app_link.py', '(=1)?', r'(=\S*)?', 'test_newt_hub_0_builds_hub_off'),
    ('tools/rust_app_link.py', r"-DNEWT_HUB(=1)?(?!\S)", '-DNEWT_HUB', 'test_a_build_passes_when_its_marks_match_its_switch'),
    # Every image holds the canary, so a lost section can't pass for Hub-off.
    ('rust/firmware/lib.rs', '.ascii \\"N\\"', '.ascii \\"\\"',
     'test_a_build_passes_when_its_marks_match_its_switch'),
    ('tools/rust_app_link.py', 'if set(marks) == set(', 'if set(marks) <= set(', 'test_a_lost_hub_section_stops_the_link'),
    # Each link's marks match the one switch, and a failed image is gone.
    ('tools/rust_app_link.py', "== set(b'NCR' if hub else b'N')", "<= set(b'NCR')",
     'test_hub_code_in_a_hub_off_build_stops_the_link'),
    ('tools/rust_app_link.py', "set(b'NCR' if hub", "set(b'NC' if hub", 'test_a_hub_on_build_missing_either_mark_stops_the_link'),
    ('tools/rust_app_link.py', "set(b'NCR' if hub", "set(b'NR' if hub", 'test_a_hub_on_build_missing_either_mark_stops_the_link'),
    ('tools/rust_app_link.py', '    image.unlink(missing_ok=True)\n', '', 'test_hub_code_in_a_hub_off_build_stops_the_link'),
    ('tools/rust_app_link.py', '    for program in programs:\n', '    for program in programs[:1]:\n',
     'test_the_side_link_is_checked_on_its_own'),
)

def negative_controls():
    for path, old, new, test in CONTROLS:
        source = (ROOT / path).read_text()
        if source.count(old) != 1:
            raise RuntimeError(f'Negative control anchor drift: {path}: {old}')
        MUTANTS[path] = source.replace(old, new)
        try:
            result = unittest.TextTestRunner(stream=io.StringIO()).run(
                unittest.defaultTestLoader.loadTestsFromName(test, HubUnits))
        finally:
            MUTANTS.clear()
        # Only a failed assertion catches the broken rule; an error could come from anything.
        if result.errors or not result.failures:
            raise RuntimeError(f'Negative control not caught by an assertion: {test} with {path}: '
                               f'{old!r} -> {new!r}: {[str(error) for _, error in result.errors][:1]}')
        print(f'PASS negative control: {test} ({path}: {old!r} -> {new!r})', flush=True)

if __name__ == '__main__':
    if not unittest.main(exit=False).result.wasSuccessful():
        sys.exit(1)
    if gate_tier.negative_controls(__file__):
        negative_controls()
