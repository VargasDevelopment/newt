#!/usr/bin/env python3
"""Acquire and verify the locked Linux x86_64 ESP32-S3 toolchain for EEGO A4.

Reuses an already-provisioned local A4_COMPILER_STORE without network access.
In CI, downloads only the four checksum-pinned official upstream archives,
extracts them with fail-closed path/link checks, builds the deterministic
xtensa-esp32s3-none-elf Rust sysroot (libcore, libcompiler_builtins, liballoc),
verifies the assembled store before atomic publication, and optionally prepares
the pinned PlatformIO view alone (without host LLVM, OpenSSL, C3 Rust, or
release tools).
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
import hashlib
import importlib.util
import json
import os
from pathlib import Path, PurePosixPath
import shutil
import stat
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True

import ci_toolchain
import gate_tier
from native_output import owned_directory, owned_file, write_text

ROOT = Path(__file__).resolve().parents[1]
LOCK_PATH = 'docs/toolchain-a4-linux-lock.json'
STORE_DIR = '.build/a4-toolchain'
RAW_CACHE = '.build/ci-a4-downloads'
PIO_DIR = '.toolchain/platformio'
PIO_RAW_CACHE = '.toolchain/downloads'
RECORD_PATH = '.build/ci-a4-toolchain.json'
STAMPED = (LOCK_PATH, 'tools/ci_a4_toolchain.py', 'tools/ci_toolchain.py')
PIO_LOCKS = ('docs/toolchain-linux-lock.json', 'docs/toolchain-python-linux.lock', 'docs/toolchain-python.lock')
REQUIRED_ROLES = frozenset(('rust', 'rust_src', 'gcc', 'idf_libs'))
RUST_COMPONENTS = ('rustc', 'cargo', 'rust-std-x86_64-unknown-linux-gnu')
SYSROOT_RLIBS = ('libcore.rlib', 'libcompiler_builtins.rlib', 'liballoc.rlib')
VERIFIED_SUBTREES = ('rust', 'gcc/xtensa-esp-elf', 'idf/esp32-arduino-libs/esp32s3')
REQUIRED_TOOLS = (
    ('rust/bin/rustc', True),
    ('rust/lib/librustc_driver-029b1ff45b150c7d.so', False),
    ('rust/bin/cargo', True),
    ('gcc/xtensa-esp-elf/bin/xtensa-esp32s3-elf-gcc', True),
    ('gcc/xtensa-esp-elf/bin/xtensa-esp32s3-elf-nm', True),
    ('gcc/xtensa-esp-elf/bin/xtensa-esp32s3-elf-size', True),
    ('gcc/xtensa-esp-elf/bin/xtensa-esp-elf-gcc', True),
    ('gcc/xtensa-esp-elf/bin/xtensa-esp-elf-nm', True),
    ('gcc/xtensa-esp-elf/bin/xtensa-esp-elf-size', True),
    ('idf/esp32-arduino-libs/esp32s3/pioarduino-build.py', False),
    ('idf/esp32-arduino-libs/esp32s3/flags/defines', False),
)


def valid_sha256(value) -> bool:
    return isinstance(value, str) and len(value) == 64 and all(c in '0123456789abcdef' for c in value)


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open('rb') as stream:
        while block := stream.read(1 << 20):
            digest.update(block)
    return digest.hexdigest()


def read_lock(root: Path = ROOT) -> dict:
    path = owned_file(root, root / LOCK_PATH)
    lock = json.loads(path.read_text(), object_pairs_hook=ci_toolchain.unique_object)
    if (lock.get('schema') != 1 or lock.get('target') != 'linux-x86_64'
            or lock.get('device') != 'eego-a4'
            or lock.get('rust_target') != 'xtensa-esp32s3-none-elf'):
        raise RuntimeError('A4 toolchain lock header differs from the reviewed Linux S3 target')
    for key in ('rustc_version_marker', 'gcc_version_marker', 'idf_version', 'derived_target_options'):
        if not isinstance(lock.get(key), str) or not lock[key].strip():
            raise RuntimeError(f'A4 toolchain lock is missing required field: {key}')
    artifacts = lock.get('artifacts')
    if not isinstance(artifacts, list) or len(artifacts) != len(REQUIRED_ROLES):
        raise RuntimeError('A4 toolchain lock inventory differs from the four pinned S3 archives')
    roles, names = set(), set()
    for item in artifacts:
        if not isinstance(item, dict):
            raise RuntimeError('A4 toolchain lock artifact entry must be an object')
        ci_toolchain.validate_record(item)
        role = item.get('role')
        if role not in REQUIRED_ROLES or role in roles:
            raise RuntimeError(f'Duplicate or unexpected A4 toolchain archive role: {role!r}')
        if item['filename'] in names:
            raise RuntimeError('Duplicate A4 toolchain archive filename: ' + item['filename'])
        roles.add(role)
        names.add(item['filename'])
    if roles != REQUIRED_ROLES or sum(item['size'] for item in artifacts) != lock.get('download_bytes'):
        raise RuntimeError('A4 toolchain lock inventory or download_bytes differs from the pinned archives')
    tool_sha256 = lock.get('tool_sha256')
    expected_tools = {rel for rel, _ in REQUIRED_TOOLS}
    if (not isinstance(tool_sha256, dict) or set(tool_sha256) != expected_tools
            or not all(valid_sha256(digest) for digest in tool_sha256.values())):
        raise RuntimeError('A4 toolchain lock tool_sha256 pins are missing or malformed')
    sysroot_sha256 = lock.get('derived_sysroot_sha256')
    if (not isinstance(sysroot_sha256, dict) or set(sysroot_sha256) != set(SYSROOT_RLIBS)
            or not all(valid_sha256(digest) for digest in sysroot_sha256.values())):
        raise RuntimeError('A4 toolchain lock derived_sysroot_sha256 pins are missing or malformed')
    return lock


def plan(root: Path) -> dict:
    lock = read_lock(root)
    return {
        'target': lock['target'],
        'device': lock['device'],
        'rust_target': lock['rust_target'],
        'artifact_count': len(lock['artifacts']),
        'download_bytes': lock['download_bytes'],
        'artifacts': lock['artifacts'],
        'idf_version': lock['idf_version'],
        'gcc_version_marker': lock['gcc_version_marker'],
        'rustc_version_marker': lock['rustc_version_marker'],
        'derived_target_options': lock['derived_target_options'],
        'cache': 'Raw archives rechecked by size and SHA-256; cached store rechecked by full manifest',
    }


def rust_member(relative: PurePosixPath, kind: str) -> bool:
    return (len(relative.parts) >= 2 and relative.parts[0] in RUST_COMPONENTS
            and relative.parts[1] != 'manifest.in')


def rust_src_member(relative: PurePosixPath, kind: str) -> bool:
    return len(relative.parts) >= 2 and relative.parts[0] == 'rust-src' and relative.parts[1] == 'lib'


def s3_libs_member(relative: PurePosixPath, kind: str) -> bool:
    return relative.parts[0] == 'esp32s3'


def merge_tree(root: Path, source: Path, destination: Path) -> None:
    """Move extracted component files into destination, failing on any collision or link escape."""
    source = owned_directory(root, source)
    destination = owned_directory(root, destination, create=True)
    for directory, dirnames, filenames in os.walk(source):
        base = Path(directory)
        rel_dir = base.relative_to(source)
        target_dir = owned_directory(root, destination / rel_dir, create=True)
        for name in sorted(dirnames):
            entry = base / name
            if entry.is_symlink():
                raise RuntimeError('Unexpected symlinked directory in Rust archive: ' + str(rel_dir / name))
            owned_directory(root, target_dir / name, create=True)
        for name in sorted(filenames):
            entry = base / name
            target = target_dir / name
            if target.exists() or target.is_symlink():
                raise RuntimeError('Duplicate destination while assembling S3 Rust store: ' + str(rel_dir / name))
            if entry.is_symlink():
                link = os.readlink(entry)
                target.symlink_to(link)
                if not target.resolve(strict=True).is_relative_to(destination):
                    raise RuntimeError('S3 Rust symlink escapes its store: ' + str(rel_dir / name))
            else:
                owned_file(root, entry)
                owned_file(root, target)
                entry.replace(target)


def build_sysroot(root: Path, rust_root: Path, target: str) -> dict[str, str]:
    """Deterministically compile libcore, libcompiler_builtins and liballoc for ESP32-S3."""
    rustc = owned_file(root, rust_root / 'bin/rustc')
    src = owned_directory(root, rust_root / 'lib/rustlib/src/rust/library')
    out = owned_directory(root, rust_root / 'lib/rustlib' / target / 'lib', create=True)
    core_rlib = owned_file(root, out / 'libcore.rlib')
    cb_rlib = owned_file(root, out / 'libcompiler_builtins.rlib')
    alloc_rlib = owned_file(root, out / 'liballoc.rlib')
    tmp_parent = owned_directory(root, root / '.build/tmp', create=True)
    base = [
        str(rustc), '--edition', '2024', '--target', target,
        '--crate-type', 'rlib', '-Copt-level=s', '-Cpanic=abort',
        '--remap-path-prefix', f'{rust_root}=/rustc-root',
        '--remap-path-prefix', f'{src}=/rustc-src',
        '--remap-path-prefix', f'{out}=/rustc-sysroot',
    ]
    # Run from `src` (remapped to `/rustc-src`) with relative entry paths so the
    # derived .rlib digests are completely independent of the checkout/staging path.
    with tempfile.TemporaryDirectory(prefix='a4-sysroot-', dir=tmp_parent) as scratch:
        env = {'PATH': os.defpath, 'LC_ALL': 'C', 'HOME': os.environ.get('HOME', ''), 'TMPDIR': scratch}
        subprocess.run([*base, '--crate-name', 'core', 'core/src/lib.rs', '-o', str(core_rlib)],
                       cwd=src, env=env, check=True)
        cb_env = {**env, 'CARGO_PKG_VERSION': '0.1.160', 'CFG_CARGO_FEATURES': '[]',
                  'CFG_OPT_LEVEL': 's', 'CFG_TARGET_FEATURES': '[]'}
        subprocess.run([
            *base, '--crate-name', 'compiler_builtins',
            '--cfg', 'feature="compiler-builtins"',
            '--cfg', 'feature="mem"',
            '--cfg', 'feature="no-f16-f128"',
            '--cfg', 'intrinsics_enabled',
            '--cfg', 'arch_enabled',
            '--cfg', 'optimizations_enabled',
            '--cfg', 'feature="unstable-intrinsics"',
            '--extern', f'core={core_rlib}',
            'compiler-builtins/compiler-builtins/src/lib.rs',
            '-o', str(cb_rlib),
        ], cwd=src, env=cb_env, check=True)
        subprocess.run([
            *base, '--crate-name', 'alloc',
            '--extern', f'core={core_rlib}',
            '--extern', f'compiler_builtins={cb_rlib}',
            'alloc/src/lib.rs',
            '-o', str(alloc_rlib),
        ], cwd=src, env=env, check=True)
    return {path.name: sha256_file(path) for path in (alloc_rlib, cb_rlib, core_rlib)}


def require_contained_path(store: Path, relative: str) -> Path:
    """Walk every path segment under store without traversing symlinked directories."""
    current = store
    for part in PurePosixPath(relative).parts:
        if part in ('', '.', '..'):
            raise RuntimeError(f'Unsafe S3 toolchain path: {relative}')
        current = current / part
        if not current.exists() and not current.is_symlink():
            raise RuntimeError(f'Missing required S3 toolchain path: {relative}')
        if current.is_symlink():
            raise RuntimeError(f'S3 toolchain path must not traverse symlinks: {relative}')
    if current.resolve(strict=True) != current or not current.is_relative_to(store):
        raise RuntimeError(f'S3 toolchain path escapes its store: {relative}')
    return current


def verify_contained_tree(store: Path, subtree: str) -> None:
    """Confirm every entry under subtree stays within store with no symlinked directories."""
    root = require_contained_path(store, subtree)
    if not root.is_dir():
        raise RuntimeError(f'S3 toolchain subtree is not a directory: {subtree}')
    for directory, dirnames, filenames in os.walk(root, followlinks=False):
        base = Path(directory)
        for name in sorted(dirnames):
            entry = base / name
            if entry.is_symlink():
                raise RuntimeError(f'S3 toolchain directory symlink is not allowed: {entry.relative_to(store)}')
        for name in sorted(filenames):
            entry = base / name
            mode = entry.lstat().st_mode
            if stat.S_ISLNK(mode):
                try:
                    target = entry.resolve(strict=True)
                except OSError as error:
                    raise RuntimeError(f'Broken S3 toolchain symlink: {entry.relative_to(store)}') from error
                if not target.is_relative_to(store) or not target.is_file():
                    raise RuntimeError(f'S3 toolchain symlink escapes its store: {entry.relative_to(store)}')
            elif not stat.S_ISREG(mode):
                raise RuntimeError(f'Unsupported S3 toolchain entry: {entry.relative_to(store)}')


def verify_staged_tools(resolved: Path, lock: dict) -> None:
    """Verify tree containment, all independently pinned tool digests, and IDF version BEFORE running any compiler."""
    for subtree in VERIFIED_SUBTREES:
        verify_contained_tree(resolved, subtree)
    pinned_tools = lock['tool_sha256']
    for relative, executable in REQUIRED_TOOLS:
        tool = require_contained_path(resolved, relative)
        if not tool.is_file():
            raise RuntimeError(f'Missing required S3 toolchain tool or input: {relative}')
        if executable and not (tool.stat().st_mode & stat.S_IXUSR):
            raise RuntimeError(f'Required S3 toolchain binary is not executable: {relative}')
        if sha256_file(tool) != pinned_tools[relative]:
            raise RuntimeError(f'S3 toolchain tool digest differs from committed lock: {relative}')

    defines = (resolved / 'idf/esp32-arduino-libs/esp32s3/flags/defines').read_text()
    if f'-DIDF_VER=\\"{lock["idf_version"]}\\"' not in defines:
        raise RuntimeError('S3 Arduino-ESP32 libraries differ from the locked IDF version')


def read_and_validate_receipt(resolved: Path, lock: dict) -> dict:
    """Parse RECEIPT.json and validate its header and archive provenance against the committed lock."""
    receipt_path = require_contained_path(resolved, 'RECEIPT.json')
    if not receipt_path.is_file():
        raise RuntimeError(f'Missing S3 toolchain receipt: {receipt_path}')
    receipt = json.loads(receipt_path.read_text(), object_pairs_hook=ci_toolchain.unique_object)
    if (receipt.get('rust_target') != lock['rust_target']
            or receipt.get('idf_version') != lock['idf_version']
            or lock['gcc_version_marker'] not in receipt.get('gcc_version', '')
            or lock['rustc_version_marker'] not in receipt.get('rustc_version', '')):
        raise RuntimeError('S3 toolchain receipt differs from the locked A4 toolchain pins')
    receipt_archives = receipt.get('archives')
    if not isinstance(receipt_archives, list):
        raise RuntimeError('S3 toolchain receipt is missing archives provenance')
    expected_archives = {item['filename']: (item['sha256'], item['size']) for item in lock['artifacts']}
    actual_archives = {
        entry.get('name'): (entry.get('sha256'), entry.get('size'))
        for entry in receipt_archives if isinstance(entry, dict)
    }
    if len(receipt_archives) != len(expected_archives) or actual_archives != expected_archives:
        raise RuntimeError('S3 toolchain receipt archives differ from the locked A4 toolchain pins')
    return receipt


def verify_compiler_versions(resolved: Path, lock: dict) -> tuple[str, str]:
    """Run rustc and xtensa-esp32s3-elf-gcc version probes and validate their pinned markers."""
    rustc_out = subprocess.run([str(resolved / 'rust/bin/rustc'), '--version', '--verbose'],
                               capture_output=True, text=True, check=True).stdout
    if lock['rustc_version_marker'] not in rustc_out:
        raise RuntimeError('S3 rustc version differs from the locked A4 toolchain pin')
    gcc_out = subprocess.run([str(resolved / 'gcc/xtensa-esp-elf/bin/xtensa-esp32s3-elf-gcc'), '--version'],
                             capture_output=True, text=True, check=True).stdout
    if lock['gcc_version_marker'] not in gcc_out:
        raise RuntimeError('S3 GCC version differs from the locked A4 toolchain pin')
    return rustc_out, gcc_out


def verify_sysroot_output(resolved: Path, lock: dict, *, strict_sysroot: bool,
                          receipt: dict | None = None, digests: dict[str, str] | None = None) -> dict:
    """Validate RECEIPT.json and verify the derived sysroot .rlib files on disk."""
    receipt = read_and_validate_receipt(resolved, lock) if receipt is None else receipt
    sysroot_receipt = receipt.get('derived_target_sysroot')
    if not isinstance(sysroot_receipt, dict):
        raise RuntimeError('S3 toolchain receipt is missing derived_target_sysroot')
    receipt_digests = {Path(entry).name: digest for entry, digest in sysroot_receipt.items()}
    if set(receipt_digests) != set(SYSROOT_RLIBS):
        raise RuntimeError('S3 toolchain receipt derived_target_sysroot does not match the three required rlibs')
    pinned_sysroot = lock['derived_sysroot_sha256']
    sysroot_rel = f'rust/lib/rustlib/{lock["rust_target"]}/lib'
    require_contained_path(resolved, sysroot_rel)
    for name in SYSROOT_RLIBS:
        rlib = require_contained_path(resolved, f'{sysroot_rel}/{name}')
        if not rlib.is_file():
            raise RuntimeError(f'Missing S3 derived sysroot library: {name}')
        actual = digests[name] if digests is not None else sha256_file(rlib)
        if actual != receipt_digests[name]:
            raise RuntimeError(f'S3 derived sysroot digest mismatch: {name}')
        if strict_sysroot and actual != pinned_sysroot[name]:
            raise RuntimeError(f'S3 derived sysroot differs from committed deterministic lock: {name}')
    return receipt


def verify_store(store: Path, lock: dict | None = None, *, strict_sysroot: bool = False) -> dict:
    """Canonical fail-closed verifier for local and CI-materialized S3 toolchain stores.

    Always verifies every required compiler/tool binary and Arduino build script against
    the independently committed lock (`tool_sha256`) and verifies tree containment BEFORE
    executing either compiler. When `strict_sysroot=True` (CI materialization and cache
    reuse), also requires exact byte match to the lock's deterministic `derived_sysroot_sha256`.
    """
    lock = read_lock(ROOT) if lock is None else lock
    if not store.is_dir():
        raise RuntimeError(f'S3 toolchain store does not exist: {store}')
    resolved = store.resolve(strict=True)
    receipt = read_and_validate_receipt(resolved, lock)
    verify_staged_tools(resolved, lock)
    verify_sysroot_output(resolved, lock, strict_sysroot=strict_sysroot, receipt=receipt)
    verify_compiler_versions(resolved, lock)
    return receipt


def check_host(root: Path, expected_commit: str) -> None:
    """A4-specific CI preflight: exact Linux x86_64/Python/Ubuntu host and clean committed source.

    Decoupled from release wheel locks and OpenSSL build tools (make/perl).
    """
    ci_toolchain.require_runner('linux-x86_64')
    os_release = Path('/etc/os-release').read_text()
    if 'ID=ubuntu\n' not in os_release:
        raise RuntimeError('Linux CI requires the reviewed Ubuntu runner family')
    read_lock(root)
    ci_toolchain.read_lock(root, 'linux-x86_64')
    from ci_gate import committed_source
    committed_source(root, expected_commit)
    print('PASS exact A4 hosted runtime and committed source before acquisition', flush=True)


def verify_platformio(root: Path) -> None:
    """Confirm the prepared PlatformIO tree matches the reviewed package pins."""
    spec = importlib.util.spec_from_file_location('ci_a4_firmware_build', root / 'tools/firmware-build.py')
    builder = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(builder)
    builder.require_toolchain()


def tree_manifest(root: Path, trees: tuple[Path, ...]) -> list:
    """Every entry across the given workspace trees, without following symlinks."""
    resolved_root = root.resolve(strict=True)
    entries, files = [], []
    for tree in trees:
        resolved_tree = tree.resolve(strict=True)
        for directory, dirnames, filenames in os.walk(resolved_tree, followlinks=False):
            base = Path(directory)
            for name in sorted(dirnames + filenames):
                path = base / name
                relative = path.relative_to(resolved_root).as_posix()
                mode = path.lstat().st_mode
                if stat.S_ISLNK(mode):
                    entries.append([relative, 'symlink', os.readlink(path)])
                elif stat.S_ISDIR(mode):
                    entries.append([relative, 'directory'])
                elif stat.S_ISREG(mode):
                    entries.append([relative, 'file', bool(mode & stat.S_IXUSR), path.stat().st_size])
                    files.append((entries[-1], path))
                else:
                    raise RuntimeError(f'Unsupported A4 toolchain entry: {relative}')
    with ThreadPoolExecutor(8) as pool:
        for (entry, _), digest in zip(files, pool.map(lambda item: sha256_file(item[1]), files)):
            entry.append(digest)
    return sorted(entries)


def tracked_trees(root: Path, store: Path, *, with_platformio: bool) -> tuple[Path, ...]:
    return (root / PIO_DIR, store) if with_platformio else (store,)


def store_stamp(root: Path, store: Path, *, with_platformio: bool = False) -> dict:
    inputs = (*STAMPED, *PIO_LOCKS) if with_platformio else STAMPED
    return {
        'locks': {name: sha256_file(root / name) for name in inputs},
        'store': str(store),
        'with_platformio': with_platformio,
    }


def record_manifest(root: Path, store: Path, *, with_platformio: bool = False) -> None:
    write_text(root, root / RECORD_PATH, json.dumps({
        'stamp': store_stamp(root, store, with_platformio=with_platformio),
        'manifest': tree_manifest(root, tracked_trees(root, store, with_platformio=with_platformio)),
    }) + '\n')


def reuse(root: Path, store: Path, lock: dict, *, with_platformio: bool = False) -> bool:
    """True when restored CI trees match their lock stamp, full manifest, and verifier."""
    record = root / RECORD_PATH
    trees = tracked_trees(root, store, with_platformio=with_platformio)
    if not record.is_file() or not all(tree.is_dir() for tree in trees):
        print('NO cached A4 S3 toolchain store', flush=True)
        return False
    saved = json.loads(record.read_text(), object_pairs_hook=ci_toolchain.unique_object)
    if saved.get('stamp') != store_stamp(root, store, with_platformio=with_platformio):
        print('STALE cached A4 S3 toolchain: made from other locks or another workspace', flush=True)
        return False
    if tree_manifest(root, trees) != saved.get('manifest'):
        print('REJECTED cached A4 S3 toolchain: contents differ from recorded manifest', flush=True)
        return False
    verify_store(store, lock, strict_sysroot=True)
    if with_platformio:
        verify_platformio(root)
    print(f"REUSED cached A4 S3 toolchain: {len(saved['manifest'])} entries match their recorded manifest", flush=True)
    return True


def materialize_store(root: Path, store: Path, cache: Path, lock: dict, *, record: bool = True) -> Path:
    """Download/verify the four pinned archives, verify in a sibling staging dir, then publish atomically."""
    if store.exists() or store.is_symlink():
        raise RuntimeError('A4 S3 toolchain destination must be fresh and absent before materialization')
    cache = owned_directory(root, cache, create=True)
    ci_toolchain.validate_cache(root, cache, lock['artifacts'])
    by_role = {item['role']: ci_toolchain.acquire(root, cache, item) for item in lock['artifacts']}

    store_parent = owned_directory(root, store.parent, create=True)
    with tempfile.TemporaryDirectory(prefix=f'.{store.name}.', dir=store_parent) as temp_dir:
        temp_root = Path(temp_dir)
        staged = owned_directory(root, temp_root / 'store', create=True)
        unpack = owned_directory(root, temp_root / 'unpack', create=True)

        rust_unpack = unpack / 'rust'
        ci_toolchain.extract(root, by_role['rust'], rust_unpack, select=rust_member)
        rust_root = owned_directory(root, staged / 'rust', create=True)
        for component in RUST_COMPONENTS:
            merge_tree(root, rust_unpack / component, rust_root)

        rust_src_unpack = unpack / 'rust-src'
        ci_toolchain.extract(root, by_role['rust_src'], rust_src_unpack, select=rust_src_member)
        merge_tree(root, rust_src_unpack / 'rust-src', rust_root)

        ci_toolchain.extract(root, by_role['gcc'], staged / 'gcc/xtensa-esp-elf')
        ci_toolchain.extract(root, by_role['idf_libs'], staged / 'idf/esp32-arduino-libs', select=s3_libs_member)

        # Input verification: check tree containment, pinned tool hashes, and compiler versions ONCE before compiling.
        staged_resolved = staged.resolve(strict=True)
        verify_staged_tools(staged_resolved, lock)
        rustc_version, gcc_version = verify_compiler_versions(staged_resolved, lock)
        sysroot_digests = build_sysroot(root, staged / 'rust', lock['rust_target'])
        final_sysroot = store / 'rust/lib/rustlib' / lock['rust_target'] / 'lib'
        receipt = {
            'archives': [
                {
                    'name': item['filename'],
                    'url': item['url'],
                    'sha256': item['sha256'],
                    'size': item['size'],
                    'path': str(by_role[item['role']]),
                    'sha256_verified': True,
                }
                for item in lock['artifacts']
            ],
            'rustc': str(store / 'rust/bin/rustc'),
            'rustc_version': rustc_version,
            'gcc': str(store / 'gcc/xtensa-esp-elf/bin/xtensa-esp32s3-elf-gcc'),
            'gcc_version': gcc_version,
            'idf_s3': str(store / 'idf/esp32-arduino-libs/esp32s3'),
            'idf_version': lock['idf_version'],
            'rust_target': lock['rust_target'],
            'derived_target_sysroot': {str(final_sysroot / name): digest for name, digest in sysroot_digests.items()},
            'derived_target_options': lock['derived_target_options'],
        }
        write_text(root, staged / 'RECEIPT.json', json.dumps(receipt, indent=2) + '\n')
        # Output verification: validate written receipt and derived sysroot pins BEFORE atomic publication.
        verify_sysroot_output(staged_resolved, lock, strict_sysroot=True, digests=sysroot_digests)
        if store.exists() or store.is_symlink():
            raise RuntimeError('A4 S3 toolchain destination appeared before publication')
        os.replace(staged, store)

    if record:
        record_manifest(root, store, with_platformio=False)
    print(f'PASS fresh locked A4 S3 toolchain materialized at {store}', flush=True)
    return store


def reset_platformio_trees(root: Path) -> None:
    """Remove prepared PlatformIO trees while preserving raw locked downloads; refuse symlinked .toolchain."""
    toolchain = root / '.toolchain'
    if not toolchain.exists() and not toolchain.is_symlink():
        return
    toolchain = owned_directory(root, toolchain)
    for entry in toolchain.iterdir():
        if entry.name == 'downloads':
            continue
        if entry.is_symlink():
            entry.unlink()
        elif entry.is_dir():
            owned_directory(root, entry)
            shutil.rmtree(entry)
        else:
            owned_file(root, entry).unlink()


def prepare(root: Path, *, tier: str = 'full', store: Path | None = None,
            cache: Path | None = None, with_platformio: bool = False) -> Path:
    """Ensure a verified S3 toolchain store (and optionally PlatformIO alone in CI)."""
    lock = read_lock(root)
    env_store = os.environ.get('A4_COMPILER_STORE', '').strip()
    if env_store and not with_platformio:
        resolved = Path(env_store).resolve(strict=True)
        verify_store(resolved, lock)
        print(f'REUSED local A4_COMPILER_STORE: {resolved}', flush=True)
        return resolved

    ci_toolchain.require_runner('linux-x86_64')
    store = store or (root / STORE_DIR)
    cache = cache or (root / RAW_CACHE)
    if tier != 'full' and reuse(root, store, lock, with_platformio=with_platformio):
        return store

    owned_file(root, root / RECORD_PATH).unlink(missing_ok=True)
    if store.exists() or store.is_symlink():
        owned_directory(root, store)
        shutil.rmtree(store)
    if with_platformio:
        reset_platformio_trees(root)
        ci_toolchain.prepare(root, 'linux-x86_64')
    materialize_store(root, store, cache, lock, record=not with_platformio)
    if with_platformio:
        record_manifest(root, store, with_platformio=True)
    return store


def main():
    parser = argparse.ArgumentParser(description=__doc__.split('\n\n')[0])
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument('--plan', action='store_true', help='read-only exact S3 toolchain inventory as JSON')
    mode.add_argument('--check-host', action='store_true',
                      help='A4-only CI host/source preflight without release or OpenSSL prerequisites')
    mode.add_argument('--prepare', action='store_true',
                      help='verify local A4_COMPILER_STORE or materialize locked S3 store on CI')
    mode.add_argument('--verify-store', metavar='PATH', help='verify an existing S3 toolchain store offline')
    parser.add_argument('--strict-sysroot', action='store_true',
                        help='require derived sysroot rlibs to match committed deterministic digests')
    parser.add_argument('--with-platformio', action='store_true',
                        help='also prepare and manifest-check the locked Linux PlatformIO view (CI A4 lane)')
    parser.add_argument('--expected-commit', help='commit SHA for CI tier selection (used with --prepare)')
    parser.add_argument('--tier', choices=('local', 'push', 'full'), help='explicit CI tier override')
    args = parser.parse_args()
    if args.plan:
        print(json.dumps(plan(ROOT), indent=2, sort_keys=True))
    elif args.check_host:
        check_host(ROOT, os.environ['EXPECTED_COMMIT'])
    elif args.verify_store:
        lock = read_lock(ROOT)
        verify_store(Path(args.verify_store).resolve(strict=True), lock, strict_sysroot=args.strict_sysroot)
        print(f'PASS verified S3 toolchain store: {args.verify_store}')
    else:
        tier = args.tier or (gate_tier.ci_tier(ROOT, args.expected_commit) if args.expected_commit else 'full')
        prepare(ROOT, tier=tier, with_platformio=args.with_platformio)


if __name__ == '__main__':
    main()
