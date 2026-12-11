"""Focused tests and negative controls for locked EEGO A4 S3 toolchain acquisition.

Uses only local synthetic archives and mocked tools; never accesses the network.
"""
import hashlib
import importlib.util
import io
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'tools'))
import ci_a4_toolchain as a4_ci
import ci_toolchain


class A4CiToolchainTests(unittest.TestCase):
    def fixture_root(self) -> Path:
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        root = Path(scratch.name).resolve()
        (root / 'tools').mkdir()
        (root / a4_ci.LOCK_PATH).parent.mkdir(parents=True, exist_ok=True)
        (root / '.build').mkdir()
        for rel in ('tools/ci_a4_toolchain.py', 'tools/ci_toolchain.py'):
            (root / rel).write_text('# fixture\n')
        return root

    def tar_gz(self, path: Path, entries: list[tuple[str, bytes, bytes, str, int]]) -> Path:
        with tarfile.open(path, 'w:gz') as archive:
            for name, data, kind, link, mode in entries:
                info = tarfile.TarInfo(name)
                info.type = kind
                info.linkname = link
                info.mode = mode
                info.size = len(data) if kind == tarfile.REGTYPE else 0
                archive.addfile(info, io.BytesIO(data) if kind == tarfile.REGTYPE else None)
        return path

    def make_synthetic_store_archives(self, root: Path) -> tuple[dict, dict[str, Path]]:
        raw = root / 'raw-source'
        raw.mkdir()
        fake_rustc = (
            b'#!/bin/sh\n'
            b'if [ "$1" = "--version" ]; then\n'
            b'  printf "rustc 1.93.0-nightly (2b43689c5 2026-01-27) (1.93.0.0)\\nrelease: 1.93.0-nightly\\n"\n'
            b'  exit 0\n'
            b'fi\n'
            b'out=""\n'
            b'crate=""\n'
            b'while [ $# -gt 0 ]; do\n'
            b'  if [ "$1" = "-o" ]; then out="$2"; shift 2; continue; fi\n'
            b'  if [ "$1" = "--crate-name" ]; then crate="$2"; shift 2; continue; fi\n'
            b'  shift\n'
            b'done\n'
            b'printf "synthetic-rlib:%s\\n" "$crate" > "$out"\n'
        )
        fake_cargo = b'#!/bin/sh\necho "cargo 1.93.0"\n'
        fake_gcc = (
            b'#!/bin/sh\n'
            b'echo "xtensa-esp-elf-gcc (crosstool-NG esp-14.2.0_20251107) 14.2.0"\n'
        )
        fake_tool = b'#!/bin/sh\nexit 0\n'

        fake_driver = b'ELF-synthetic-rustc-driver\n'
        rust_tar = self.tar_gz(raw / 'rust-fixture.tar.gz', [
            ('rust-nightly/rustc/bin/rustc', fake_rustc, tarfile.REGTYPE, '', 0o755),
            ('rust-nightly/rustc/lib/librustc_driver-029b1ff45b150c7d.so', fake_driver, tarfile.REGTYPE, '', 0o644),
            ('rust-nightly/rustc/manifest.in', b'ignored\n', tarfile.REGTYPE, '', 0o644),
            ('rust-nightly/cargo/bin/cargo', fake_cargo, tarfile.REGTYPE, '', 0o755),
            ('rust-nightly/rust-std-x86_64-unknown-linux-gnu/lib/rustlib/x86_64-unknown-linux-gnu/lib/libstd.rlib',
             b'host-std', tarfile.REGTYPE, '', 0o644),
            ('rust-nightly/rust-docs/share/doc/index.html', b'skip-docs', tarfile.REGTYPE, '', 0o644),
            ('rust-nightly/clippy-preview/bin/cargo-clippy', b'skip-clippy', tarfile.REGTYPE, '', 0o755),
        ])
        rust_src_tar = self.tar_gz(raw / 'rust-src-fixture.tar.gz', [
            ('rust-src-nightly/rust-src/lib/rustlib/src/rust/library/core/src/lib.rs',
             b'// core\n', tarfile.REGTYPE, '', 0o644),
            ('rust-src-nightly/rust-src/lib/rustlib/src/rust/library/compiler-builtins/compiler-builtins/src/lib.rs',
             b'// compiler_builtins\n', tarfile.REGTYPE, '', 0o644),
            ('rust-src-nightly/rust-src/lib/rustlib/src/rust/library/alloc/src/lib.rs',
             b'// alloc\n', tarfile.REGTYPE, '', 0o644),
        ])
        gcc_tar = self.tar_gz(raw / 'gcc-fixture.tar.gz', [
            ('xtensa-esp-elf/bin/xtensa-esp32s3-elf-gcc', fake_gcc, tarfile.REGTYPE, '', 0o755),
            ('xtensa-esp-elf/bin/xtensa-esp32s3-elf-nm', fake_tool, tarfile.REGTYPE, '', 0o755),
            ('xtensa-esp-elf/bin/xtensa-esp32s3-elf-size', fake_tool, tarfile.REGTYPE, '', 0o755),
            ('xtensa-esp-elf/bin/xtensa-esp-elf-gcc', fake_gcc, tarfile.REGTYPE, '', 0o755),
            ('xtensa-esp-elf/bin/xtensa-esp-elf-nm', fake_tool, tarfile.REGTYPE, '', 0o755),
            ('xtensa-esp-elf/bin/xtensa-esp-elf-size', fake_tool, tarfile.REGTYPE, '', 0o755),
            ('xtensa-esp-elf/bin/xtensa-esp-elf-cc', b'', tarfile.SYMTYPE, 'xtensa-esp32s3-elf-gcc', 0o777),
        ])
        idf_build_py = b'# s3 build\n'
        idf_defines = b'-DIDF_VER=\\"v5.5.2-729-g87912cd291\\" -DESP_PLATFORM\n'
        idf_tar = self.tar_gz(raw / 'idf-fixture.tar.gz', [
            ('esp32-arduino-libs/esp32s3/pioarduino-build.py', idf_build_py, tarfile.REGTYPE, '', 0o644),
            ('esp32-arduino-libs/esp32s3/flags/defines', idf_defines, tarfile.REGTYPE, '', 0o644),
            ('esp32-arduino-libs/esp32c3/pioarduino-build.py', b'# other chip\n', tarfile.REGTYPE, '', 0o644),
        ])
        paths = {'rust': rust_tar, 'rust_src': rust_src_tar, 'gcc': gcc_tar, 'idf_libs': idf_tar}
        artifacts = [
            {
                'role': role,
                'filename': path.name,
                'url': f'https://github.com/example/s3-toolchain/releases/download/v1/{path.name}',
                'size': path.stat().st_size,
                'sha256': a4_ci.sha256_file(path),
            }
            for role, path in paths.items()
        ]
        def h(data: bytes) -> str:
            return hashlib.sha256(data).hexdigest()

        lock = {
            'schema': 1,
            'target': 'linux-x86_64',
            'device': 'eego-a4',
            'rust_target': 'xtensa-esp32s3-none-elf',
            'rustc_version_marker': '(1.93.0.0)',
            'gcc_version_marker': 'esp-14.2.0_20251107',
            'idf_version': 'v5.5.2-729-g87912cd291',
            'derived_target_options': 'synthetic options',
            'download_bytes': sum(item['size'] for item in artifacts),
            'tool_sha256': {
                'rust/bin/rustc': h(fake_rustc),
                'rust/lib/librustc_driver-029b1ff45b150c7d.so': h(fake_driver),
                'rust/bin/cargo': h(fake_cargo),
                'gcc/xtensa-esp-elf/bin/xtensa-esp32s3-elf-gcc': h(fake_gcc),
                'gcc/xtensa-esp-elf/bin/xtensa-esp32s3-elf-nm': h(fake_tool),
                'gcc/xtensa-esp-elf/bin/xtensa-esp32s3-elf-size': h(fake_tool),
                'gcc/xtensa-esp-elf/bin/xtensa-esp-elf-gcc': h(fake_gcc),
                'gcc/xtensa-esp-elf/bin/xtensa-esp-elf-nm': h(fake_tool),
                'gcc/xtensa-esp-elf/bin/xtensa-esp-elf-size': h(fake_tool),
                'idf/esp32-arduino-libs/esp32s3/pioarduino-build.py': h(idf_build_py),
                'idf/esp32-arduino-libs/esp32s3/flags/defines': h(idf_defines),
            },
            'derived_sysroot_sha256': {
                'libcore.rlib': h(b'synthetic-rlib:core\n'),
                'libcompiler_builtins.rlib': h(b'synthetic-rlib:compiler_builtins\n'),
                'liballoc.rlib': h(b'synthetic-rlib:alloc\n'),
            },
            'artifacts': artifacts,
        }
        (root / a4_ci.LOCK_PATH).write_text(json.dumps(lock, indent=2) + '\n')
        return lock, paths

    def seed_raw_cache(self, root: Path, paths: dict[str, Path]) -> Path:
        cache = root / a4_ci.RAW_CACHE
        cache.mkdir(parents=True, exist_ok=True)
        for path in paths.values():
            (cache / path.name).write_bytes(path.read_bytes())
        return cache

    def test_committed_lock_pins_the_four_official_s3_archives_and_matches_linux_libs(self):
        report = a4_ci.plan(ROOT)
        self.assertEqual(report['target'], 'linux-x86_64')
        self.assertEqual(report['device'], 'eego-a4')
        self.assertEqual(report['rust_target'], 'xtensa-esp32s3-none-elf')
        self.assertEqual(report['artifact_count'], 4)
        self.assertEqual(report['download_bytes'], 778208965)
        by_name = {item['filename']: item for item in report['artifacts']}
        self.assertEqual(set(by_name), {
            'rust-1.93.0.0-x86_64-unknown-linux-gnu.tar.xz',
            'rust-src-1.93.0.0.tar.xz',
            'xtensa-esp-elf-14.2.0_20251107-x86_64-linux-gnu.tar.gz',
            'esp32-core-3.3.7-libs.tar.xz',
        })
        self.assertEqual(
            by_name['rust-1.93.0.0-x86_64-unknown-linux-gnu.tar.xz']['sha256'],
            '6b6e46ab64c922da0edead7b3aaea963f0e6bd3c6e4f72a24d3a4c2afdfaad6a',
        )
        self.assertEqual(
            by_name['rust-src-1.93.0.0.tar.xz']['sha256'],
            'f690cb6563eba050b4dc6e27f4eb53c520a535a56843529b69a89b6a3a90e8a8',
        )
        self.assertEqual(
            by_name['xtensa-esp-elf-14.2.0_20251107-x86_64-linux-gnu.tar.gz']['sha256'],
            'c8aced923fe9bb8d3614212aee94b9f354f1c47992ac987f74138997212e0393',
        )
        self.assertEqual(
            by_name['esp32-core-3.3.7-libs.tar.xz']['sha256'],
            'a67e82c5af501db31261b37cae4cf0270b9c08a8d73b68d867f825669e85a2f6',
        )
        # Shared Arduino-ESP32 libs pin must agree with docs/toolchain-linux-lock.json.
        linux_lock = ci_toolchain.read_lock(ROOT, 'linux-x86_64')
        linux_libs = next(item for item in linux_lock['artifacts'] if item['filename'] == 'esp32-core-3.3.7-libs.tar.xz')
        a4_libs = by_name['esp32-core-3.3.7-libs.tar.xz']
        for field in ('url', 'size', 'sha256'):
            self.assertEqual(a4_libs[field], linux_libs[field], field)

    def test_lock_validation_rejects_mutated_inventory_urls_sizes_and_digests(self):
        mutations = [
            lambda lock: lock['artifacts'].pop(),
            lambda lock: lock['artifacts'][0].update(role='unknown'),
            lambda lock: lock['artifacts'][0].update(filename='../escape.tar.xz'),
            lambda lock: lock['artifacts'][0].update(url='http://github.com/esp-rs/rust.tar.xz'),
            lambda lock: lock['artifacts'][0].update(url='https://evil.example/rust.tar.xz'),
            lambda lock: lock['artifacts'][0].update(sha256='bad-sha'),
            lambda lock: lock['artifacts'][0].update(size=0),
            lambda lock: lock['artifacts'][0].update(size=True),
            lambda lock: lock.update(download_bytes=123),
            lambda lock: lock.update(rust_target='riscv32imc-unknown-none-elf'),
        ]
        for index, mutate in enumerate(mutations):
            with self.subTest(index=index):
                root = self.fixture_root()
                lock, _ = self.make_synthetic_store_archives(root)
                mutate(lock)
                (root / a4_ci.LOCK_PATH).write_text(json.dumps(lock))
                with self.assertRaises(RuntimeError):
                    a4_ci.read_lock(root)
        # Duplicate JSON keys are rejected.
        root = self.fixture_root()
        (root / a4_ci.LOCK_PATH).write_text('{"schema": 1, "schema": 1}\n')
        with self.assertRaises(RuntimeError):
            a4_ci.read_lock(root)

    def test_sha256_and_size_mismatch_fail_closed_without_network_or_extraction(self):
        for kind in ('sha256', 'size', 'unexpected-file'):
            with self.subTest(kind=kind):
                root = self.fixture_root()
                lock, paths = self.make_synthetic_store_archives(root)
                cache = self.seed_raw_cache(root, paths)
                target = cache / paths['rust'].name
                if kind == 'sha256':
                    original = target.read_bytes()
                    flipped = bytes([original[0] ^ 0xff]) + original[1:]
                    target.write_bytes(flipped)
                elif kind == 'size':
                    target.write_bytes(target.read_bytes() + b'extra')
                else:
                    (cache / 'stray.tar.xz').write_bytes(b'unpinned')
                with patch.object(ci_toolchain.urllib.request, 'build_opener') as network:
                    with self.assertRaises(RuntimeError):
                        a4_ci.materialize_store(root, root / a4_ci.STORE_DIR, cache, lock)
                    network.assert_not_called()
                self.assertFalse((root / a4_ci.STORE_DIR).exists())

    def test_tar_path_traversal_and_symlink_escape_fail_closed(self):
        cases = [
            ('dotdot', [('rust-nightly/../../outside', b'bad', tarfile.REGTYPE, '', 0o644)]),
            ('absolute', [('/outside', b'bad', tarfile.REGTYPE, '', 0o644)]),
            ('symlink-escape', [('xtensa-esp-elf/bin/escape', b'', tarfile.SYMTYPE, '../../../outside', 0o777)]),
            ('hardlink-escape', [('xtensa-esp-elf/bin/escape', b'', tarfile.LNKTYPE, '../outside', 0o644)]),
            ('fifo-special', [('xtensa-esp-elf/bin/fifo', b'', tarfile.FIFOTYPE, '', 0o644)]),
        ]
        for name, bad_entries in cases:
            with self.subTest(case=name):
                root = self.fixture_root()
                lock, paths = self.make_synthetic_store_archives(root)
                bad_tar = self.tar_gz(root / 'raw-source' / paths['gcc'].name, bad_entries)
                for item in lock['artifacts']:
                    if item['role'] == 'gcc':
                        item['size'] = bad_tar.stat().st_size
                        item['sha256'] = a4_ci.sha256_file(bad_tar)
                lock['download_bytes'] = sum(item['size'] for item in lock['artifacts'])
                (root / a4_ci.LOCK_PATH).write_text(json.dumps(lock))
                cache = self.seed_raw_cache(root, paths)
                with patch.object(ci_toolchain.urllib.request, 'build_opener') as network:
                    with self.assertRaises(RuntimeError):
                        a4_ci.materialize_store(root, root / a4_ci.STORE_DIR, cache, lock)
                    network.assert_not_called()
                self.assertFalse((root / 'outside').exists())

    def test_materialize_reuse_tamper_rejection_and_local_offline_store(self):
        root = self.fixture_root()
        lock, paths = self.make_synthetic_store_archives(root)
        cache = self.seed_raw_cache(root, paths)
        store = root / a4_ci.STORE_DIR

        with patch.object(ci_toolchain.urllib.request, 'build_opener') as network:
            materialized = a4_ci.materialize_store(root, store, cache, lock)
            network.assert_not_called()
        self.assertEqual(materialized, store)
        # Docs/clippy and non-S3 chips are omitted; required binaries and derived sysroot exist.
        self.assertFalse((store / 'rust/share/doc').exists())
        self.assertFalse((store / 'rust/bin/cargo-clippy').exists())
        self.assertFalse((store / 'idf/esp32-arduino-libs/esp32c3').exists())
        self.assertTrue((store / 'idf/esp32-arduino-libs/esp32s3/pioarduino-build.py').is_file())
        for rlib in a4_ci.SYSROOT_RLIBS:
            self.assertTrue((store / 'rust/lib/rustlib/xtensa-esp32s3-none-elf/lib' / rlib).is_file())

        # Local offline reuse via A4_COMPILER_STORE works outside GitHub Actions with zero network.
        with patch.dict(os.environ, {'A4_COMPILER_STORE': str(store)}, clear=True), \
                patch.object(ci_toolchain.urllib.request, 'build_opener') as network:
            reused = a4_ci.prepare(root, tier='local')
            network.assert_not_called()
        self.assertEqual(reused, store)

        # Tampered derived sysroot fails closed in verify_store and local A4_COMPILER_STORE reuse.
        libcore = store / 'rust/lib/rustlib/xtensa-esp32s3-none-elf/lib/libcore.rlib'
        good_core = libcore.read_bytes()
        libcore.write_bytes(b'tampered')
        with patch.dict(os.environ, {'A4_COMPILER_STORE': str(store)}, clear=True):
            with self.assertRaisesRegex(RuntimeError, 'digest mismatch'):
                a4_ci.prepare(root, tier='local')
        # Tampered cached store is rejected by reuse() before verify_store passes.
        self.assertFalse(a4_ci.reuse(root, store, lock))
        libcore.write_bytes(good_core)
        self.assertTrue(a4_ci.reuse(root, store, lock))

        # Missing required tool binary fails closed.
        nm = store / 'gcc/xtensa-esp-elf/bin/xtensa-esp32s3-elf-nm'
        nm_bytes = nm.read_bytes()
        nm.unlink()
        with self.assertRaisesRegex(RuntimeError, 'Missing required S3 toolchain'):
            a4_ci.verify_store(store, lock)
        nm.write_bytes(nm_bytes)
        nm.chmod(0o755)
        a4_ci.verify_store(store, lock)

        # Full tier never reuses a cached store; non-full tier reuses it without re-materializing.
        with patch.dict(os.environ, {'GITHUB_ACTIONS': 'true'}, clear=True), \
                patch.object(ci_toolchain, 'require_runner'), \
                patch.object(a4_ci, 'materialize_store') as rebuild:
            a4_ci.prepare(root, tier='local', store=store, cache=cache)
            rebuild.assert_not_called()
            a4_ci.prepare(root, tier='full', store=store, cache=cache)
            rebuild.assert_called_once()

    def test_build_entry_point_rejects_escaping_sysroot_parent_and_sdk_symlinks_before_running_compilers(self):
        """Negative control at firmware-build-a4.py's require_store() entry point."""
        spec = importlib.util.spec_from_file_location('a4_builder_under_test', ROOT / 'tools/firmware-build-a4.py')
        builder = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(builder)

        for attack in ('sysroot-parent-symlink', 'idf-escaping-symlink'):
            with self.subTest(attack=attack):
                root = self.fixture_root()
                lock, paths = self.make_synthetic_store_archives(root)
                cache = self.seed_raw_cache(root, paths)
                store = root / a4_ci.STORE_DIR
                a4_ci.materialize_store(root, store, cache, lock)

                outside = root / 'outside-dir'
                outside.mkdir()
                (outside / 'payload').write_bytes(b'external')
                if attack == 'sysroot-parent-symlink':
                    sysroot_target = store / 'rust/lib/rustlib/xtensa-esp32s3-none-elf'
                    moved = outside / 'moved-target'
                    sysroot_target.rename(moved)
                    sysroot_target.symlink_to(moved, target_is_directory=True)
                else:
                    (store / 'idf/esp32-arduino-libs/esp32s3/escape').symlink_to(outside / 'payload')

                with patch.object(a4_ci, 'read_lock', return_value=lock), \
                        patch.object(a4_ci.subprocess, 'run') as compiler_exec:
                    with self.assertRaises(RuntimeError):
                        builder.require_store(store)
                    compiler_exec.assert_not_called()

    def test_modified_cargo_build_script_or_paired_rlib_receipt_tamper_fail_closed(self):
        """Independently committed digests reject modified cargo, pioarduino-build.py, and paired rlib+receipt."""
        spec = importlib.util.spec_from_file_location('a4_builder_tamper_test', ROOT / 'tools/firmware-build-a4.py')
        builder = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(builder)

        for target_rel in ('rust/bin/cargo',
                           'rust/lib/librustc_driver-029b1ff45b150c7d.so',
                           'idf/esp32-arduino-libs/esp32s3/pioarduino-build.py'):
            with self.subTest(modified=target_rel):
                root = self.fixture_root()
                lock, paths = self.make_synthetic_store_archives(root)
                cache = self.seed_raw_cache(root, paths)
                store = root / a4_ci.STORE_DIR
                a4_ci.materialize_store(root, store, cache, lock)

                victim = store / target_rel
                mode = victim.stat().st_mode
                victim.write_bytes(b'#!/bin/sh\necho tampered\n')
                victim.chmod(mode)
                with patch.object(a4_ci, 'read_lock', return_value=lock), \
                        patch.object(a4_ci.subprocess, 'run') as compiler_exec:
                    with self.assertRaisesRegex(RuntimeError, 'tool digest differs from committed lock'):
                        builder.require_store(store)
                    compiler_exec.assert_not_called()

        # Modifying an rlib AND its RECEIPT.json entry together fails closed under strict_sysroot=True
        # and at firmware-build-a4.py's require_store() entry point when GITHUB_ACTIONS=true.
        root = self.fixture_root()
        lock, paths = self.make_synthetic_store_archives(root)
        cache = self.seed_raw_cache(root, paths)
        store = root / a4_ci.STORE_DIR
        a4_ci.materialize_store(root, store, cache, lock)
        libcore = store / 'rust/lib/rustlib/xtensa-esp32s3-none-elf/lib/libcore.rlib'
        libcore.write_bytes(b'forged-core')
        receipt_path = store / 'RECEIPT.json'
        receipt = json.loads(receipt_path.read_text())
        for key in list(receipt['derived_target_sysroot']):
            if key.endswith('libcore.rlib'):
                receipt['derived_target_sysroot'][key] = a4_ci.sha256_file(libcore)
        receipt_path.write_text(json.dumps(receipt))
        with patch.object(a4_ci, 'read_lock', return_value=lock), \
                patch.object(a4_ci.subprocess, 'run') as compiler_exec:
            with self.assertRaisesRegex(RuntimeError, 'committed deterministic lock'):
                a4_ci.verify_store(store, lock, strict_sysroot=True)
            with patch.dict(os.environ, {'GITHUB_ACTIONS': 'true'}, clear=True), \
                    self.assertRaisesRegex(RuntimeError, 'committed deterministic lock'):
                builder.require_store(store)
            compiler_exec.assert_not_called()

    def test_fresh_materialization_rejects_tool_pin_mismatch_before_running_any_compiler(self):
        root = self.fixture_root()
        lock, paths = self.make_synthetic_store_archives(root)
        lock['tool_sha256']['rust/bin/rustc'] = '0' * 64
        (root / a4_ci.LOCK_PATH).write_text(json.dumps(lock))
        cache = self.seed_raw_cache(root, paths)
        store = root / a4_ci.STORE_DIR
        with patch.object(a4_ci.subprocess, 'run') as compiler_exec:
            with self.assertRaisesRegex(RuntimeError, 'tool digest differs from committed lock: rust/bin/rustc'):
                a4_ci.materialize_store(root, store, cache, lock)
            compiler_exec.assert_not_called()
        self.assertFalse(store.exists())

    def test_reset_platformio_trees_refuses_symlinked_toolchain_without_deleting_outside_files(self):
        root = self.fixture_root()
        outside = root / 'outside-target'
        outside.mkdir()
        sentinel = outside / 'keep.txt'
        sentinel.write_text('untouched')
        (root / '.toolchain').symlink_to(outside, target_is_directory=True)
        with self.assertRaisesRegex(RuntimeError, 'symlink or alias'):
            a4_ci.reset_platformio_trees(root)
        self.assertTrue(sentinel.is_file())
        self.assertEqual(sentinel.read_text(), 'untouched')

    def test_build_sysroot_remaps_cwd_rust_root_src_and_out_for_path_independence(self):
        root = self.fixture_root()
        rust_root = root / '.build/staged/rust'
        rustc = rust_root / 'bin/rustc'
        rustc.parent.mkdir(parents=True)
        rustc.write_text('#!/bin/sh\n')
        rustc.chmod(0o755)
        src = rust_root / 'lib/rustlib/src/rust/library'
        src.mkdir(parents=True)
        calls = []

        def fake_rustc(command, **kwargs):
            calls.append((command, kwargs['cwd']))
            out_path = Path(command[command.index('-o') + 1])
            out_path.write_bytes(b'rlib')
            return subprocess.CompletedProcess(command, 0)

        with patch.object(a4_ci.subprocess, 'run', side_effect=fake_rustc):
            a4_ci.build_sysroot(root, rust_root, 'xtensa-esp32s3-none-elf')
        self.assertEqual(len(calls), 3)
        out_dir = rust_root / 'lib/rustlib/xtensa-esp32s3-none-elf/lib'
        expected_remaps = [
            f'{rust_root}=/rustc-root',
            f'{src}=/rustc-src',
            f'{out_dir}=/rustc-sysroot',
        ]
        for command, cwd in calls:
            self.assertEqual(cwd, src)
            remaps = [command[i + 1] for i, arg in enumerate(command) if arg == '--remap-path-prefix']
            self.assertEqual(remaps, expected_remaps)
            # Entry file path is relative to remapped `src`, never an absolute checkout path.
            self.assertFalse(Path(command[-3]).is_absolute(), command[-3])

    def test_a4_host_preflight_requires_exact_runtime_without_release_or_openssl_inputs(self):
        root = self.fixture_root()
        self.make_synthetic_store_archives(root)
        # No requirements-release.txt, no .github/ci-release-linux-lock.json, no /usr/bin/make or perl needed.
        with patch.object(ci_toolchain, 'require_runner') as runner, \
                patch.object(ci_toolchain, 'read_lock') as pio_lock, \
                patch.object(Path, 'read_text', return_value='ID=ubuntu\n'), \
                patch.object(a4_ci, 'read_lock') as a4_lock, \
                patch('ci_gate.committed_source') as source:
            a4_ci.check_host(root, 'a' * 40)
            runner.assert_called_once_with('linux-x86_64')
            a4_lock.assert_called_once_with(root)
            pio_lock.assert_called_once_with(root, 'linux-x86_64')
            source.assert_called_once_with(root, 'a' * 40)
        with patch.object(ci_toolchain, 'require_runner'), \
                patch.object(Path, 'read_text', return_value='ID=debian\n'):
            with self.assertRaisesRegex(RuntimeError, 'Ubuntu'):
                a4_ci.check_host(root, 'a' * 40)

    def test_failed_materialization_or_verification_leaves_final_store_and_record_absent(self):
        """Atomic publication: neither partial store nor manifest record appears on failure."""
        for phase in ('extract', 'sysroot', 'verify'):
            with self.subTest(phase=phase):
                root = self.fixture_root()
                lock, paths = self.make_synthetic_store_archives(root)
                cache = self.seed_raw_cache(root, paths)
                store = root / a4_ci.STORE_DIR
                if phase == 'extract':
                    ctx = patch.object(ci_toolchain, 'extract', side_effect=RuntimeError('boom-extract'))
                elif phase == 'sysroot':
                    ctx = patch.object(a4_ci, 'build_sysroot', side_effect=RuntimeError('boom-sysroot'))
                else:
                    ctx = patch.object(a4_ci, 'verify_sysroot_output', side_effect=RuntimeError('boom-verify'))
                with ctx, self.assertRaisesRegex(RuntimeError, f'boom-{phase}'):
                    a4_ci.materialize_store(root, store, cache, lock)
                self.assertFalse(store.exists())
                self.assertFalse((root / a4_ci.RECORD_PATH).exists())

    def test_with_platformio_mode_manifests_both_trees_without_ci_hosted(self):
        root = self.fixture_root()
        lock, paths = self.make_synthetic_store_archives(root)
        cache = self.seed_raw_cache(root, paths)
        for rel in a4_ci.PIO_LOCKS:
            (root / rel).write_text('{}\n')
        store = root / a4_ci.STORE_DIR

        def fake_pio_prepare(target_root, target):
            self.assertEqual(target, 'linux-x86_64')
            pio_bin = target_root / a4_ci.PIO_DIR / 'penv/bin/pio'
            pio_bin.parent.mkdir(parents=True, exist_ok=True)
            pio_bin.write_text('#!/bin/sh\n')
            pio_bin.chmod(0o755)

        with patch.dict(os.environ, {'GITHUB_ACTIONS': 'true'}, clear=True), \
                patch.object(ci_toolchain, 'require_runner'), \
                patch.object(ci_toolchain, 'prepare', side_effect=fake_pio_prepare) as pio_prep, \
                patch.object(a4_ci, 'verify_platformio') as pio_verify:
            a4_ci.prepare(root, tier='local', store=store, cache=cache, with_platformio=True)
            pio_prep.assert_called_once()
            # Reused on next non-full run without re-running PlatformIO prepare.
            a4_ci.prepare(root, tier='local', store=store, cache=cache, with_platformio=True)
            self.assertEqual(pio_prep.call_count, 1)
            pio_verify.assert_called_once()
            # Tampering with .toolchain/platformio invalidates the combined manifest.
            (root / a4_ci.PIO_DIR / 'penv/bin/pio').write_text('#!/bin/sh\n# tampered\n')
            self.assertFalse(a4_ci.reuse(root, store, lock, with_platformio=True))

    def test_prepare_without_local_store_refuses_non_ci_host_before_side_effects(self):
        root = self.fixture_root()
        self.make_synthetic_store_archives(root)
        with patch.dict(os.environ, {}, clear=True), \
                patch.object(ci_toolchain.urllib.request, 'build_opener') as network:
            with self.assertRaisesRegex(RuntimeError, 'GITHUB_ACTIONS=true'):
                a4_ci.prepare(root, tier='local')
            network.assert_not_called()
        self.assertFalse((root / a4_ci.STORE_DIR).exists())
        self.assertFalse((root / a4_ci.RAW_CACHE).exists())


if __name__ == '__main__':
    unittest.main()
