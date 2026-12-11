#!/usr/bin/env python3
"""Acquire and verify the locked Linux x86_64 ESP32-S3 toolchain for EEGO A4.

Reuses an already-provisioned local A4_COMPILER_STORE without network access.
In CI, downloads only the four checksum-pinned official upstream archives,
extracts them with fail-closed path/link checks, and builds the deterministic
xtensa-esp32s3-none-elf Rust sysroot (libcore, libcompiler_builtins, liballoc).
"""
import argparse
from concurrent.futures import ThreadPoolExecutor
import hashlib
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
RECORD_PATH = '.build/ci-a4-toolchain.json'
STAMPED = (LOCK_PATH, 'tools/ci_a4_toolchain.py', 'tools/ci_toolchain.py')
REQUIRED_ROLES = frozenset(('rust', 'rust_src', 'gcc', 'idf_libs'))
RUST_COMPONENTS = ('rustc', 'cargo', 'rust-std-x86_64-unknown-linux-gnu')
SYSROOT_RLIBS = ('libcore.rlib', 'libcompiler_builtins.rlib', 'liballoc.rlib')
REQUIRED_TOOLS = (
    'rust/bin/rustc',
    'rust/bin/cargo',
    'gcc/xtensa-esp-elf/bin/xtensa-esp32s3-elf-gcc',
    'gcc/xtensa-esp-elf/bin/xtensa-esp32s3-elf-nm',
    'gcc/xtensa-esp-elf/bin/xtensa-esp32s3-elf-size',
    'idf/esp32-arduino-libs/esp32s3/pioarduino-build.py',
    'idf/esp32-arduino-libs/esp32s3/flags/defines',
)


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open('rb') as stream:
        while block := stream.read(1 << 20):
            digest.update(block)
    return digest.hexdigest()


def read_lock(root: Path) -> dict:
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
        '--remap-path-prefix', f'{src}=/rustc-src',
        '--remap-path-prefix', f'{out}=/rustc-sysroot',
    ]
    with tempfile.TemporaryDirectory(prefix='a4-sysroot-', dir=tmp_parent) as scratch:
        env = {'PATH': os.defpath, 'LC_ALL': 'C', 'HOME': os.environ.get('HOME', ''), 'TMPDIR': scratch}
        subprocess.run([*base, '--crate-name', 'core', str(src / 'core/src/lib.rs'), '-o', str(core_rlib)],
                       cwd=root, env=env, check=True)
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
            str(src / 'compiler-builtins/compiler-builtins/src/lib.rs'),
            '-o', str(cb_rlib),
        ], cwd=root, env=cb_env, check=True)
        subprocess.run([
            *base, '--crate-name', 'alloc',
            '--extern', f'core={core_rlib}',
            '--extern', f'compiler_builtins={cb_rlib}',
            str(src / 'alloc/src/lib.rs'),
            '-o', str(alloc_rlib),
        ], cwd=root, env=env, check=True)
    return {str(path): sha256_file(path) for path in (alloc_rlib, cb_rlib, core_rlib)}


def verify_store(store: Path, lock: dict) -> dict:
    """Fail-closed verification of a local or CI-materialized S3 toolchain store."""
    if not store.is_dir():
        raise RuntimeError(f'S3 toolchain store does not exist: {store}')
    resolved = store.resolve(strict=True)
    receipt_path = resolved / 'RECEIPT.json'
    if not receipt_path.is_file() or receipt_path.is_symlink():
        raise RuntimeError(f'Missing S3 toolchain receipt: {receipt_path}')
    receipt = json.loads(receipt_path.read_text(), object_pairs_hook=ci_toolchain.unique_object)
    if (receipt.get('rust_target') != lock['rust_target']
            or receipt.get('idf_version') != lock['idf_version']
            or lock['gcc_version_marker'] not in receipt.get('gcc_version', '')
            or lock['rustc_version_marker'] not in receipt.get('rustc_version', '')):
        raise RuntimeError('S3 toolchain receipt differs from the locked A4 toolchain pins')
    for relative in REQUIRED_TOOLS:
        tool = resolved / relative
        if not tool.exists():
            raise RuntimeError(f'Missing required S3 toolchain tool or input: {relative}')
        if not tool.resolve(strict=True).is_relative_to(resolved) or not tool.is_file():
            raise RuntimeError(f'Invalid or escaping S3 toolchain tool: {relative}')
    defines = (resolved / 'idf/esp32-arduino-libs/esp32s3/flags/defines').read_text()
    if f'-DIDF_VER=\\"{lock["idf_version"]}\\"' not in defines:
        raise RuntimeError('S3 Arduino-ESP32 libraries differ from the locked IDF version')
    rustc_out = subprocess.run([str(resolved / 'rust/bin/rustc'), '--version', '--verbose'],
                               capture_output=True, text=True, check=True).stdout
    if lock['rustc_version_marker'] not in rustc_out:
        raise RuntimeError('S3 rustc version differs from the locked A4 toolchain pin')
    gcc_out = subprocess.run([str(resolved / 'gcc/xtensa-esp-elf/bin/xtensa-esp32s3-elf-gcc'), '--version'],
                             capture_output=True, text=True, check=True).stdout
    if lock['gcc_version_marker'] not in gcc_out:
        raise RuntimeError('S3 GCC version differs from the locked A4 toolchain pin')
    sysroot_receipt = receipt.get('derived_target_sysroot')
    if not isinstance(sysroot_receipt, dict):
        raise RuntimeError('S3 toolchain receipt is missing derived_target_sysroot')
    digests = {Path(entry).name: digest for entry, digest in sysroot_receipt.items()}
    if set(digests) != set(SYSROOT_RLIBS):
        raise RuntimeError('S3 toolchain receipt derived_target_sysroot does not match the three required rlibs')
    sysroot_dir = resolved / 'rust/lib/rustlib' / lock['rust_target'] / 'lib'
    for name in SYSROOT_RLIBS:
        rlib = sysroot_dir / name
        if rlib.is_symlink() or not rlib.is_file():
            raise RuntimeError(f'Missing S3 derived sysroot library: {name}')
        if sha256_file(rlib) != digests[name]:
            raise RuntimeError(f'S3 derived sysroot digest mismatch: {name}')
    return receipt


def store_stamp(root: Path, store: Path) -> dict:
    return {
        'locks': {name: sha256_file(root / name) for name in STAMPED},
        'store': str(store),
    }


def store_manifest(store: Path) -> list:
    """Every entry of the materialized S3 store, without following symlinks."""
    resolved = store.resolve(strict=True)
    entries, files = [], []
    for directory, dirnames, filenames in os.walk(resolved):
        base = Path(directory)
        for name in sorted(dirnames + filenames):
            path = base / name
            relative = path.relative_to(resolved).as_posix()
            mode = path.lstat().st_mode
            if stat.S_ISLNK(mode):
                if not path.resolve(strict=True).is_relative_to(resolved):
                    raise RuntimeError(f'S3 toolchain symlink escapes its store: {relative}')
                entries.append([relative, 'symlink', os.readlink(path)])
            elif stat.S_ISDIR(mode):
                entries.append([relative, 'directory'])
            elif stat.S_ISREG(mode):
                entries.append([relative, 'file', bool(mode & stat.S_IXUSR), path.stat().st_size])
                files.append((entries[-1], path))
            else:
                raise RuntimeError(f'Unsupported S3 toolchain entry: {relative}')
    with ThreadPoolExecutor(8) as pool:
        for (entry, _), digest in zip(files, pool.map(lambda item: sha256_file(item[1]), files)):
            entry.append(digest)
    return sorted(entries)


def reuse(root: Path, store: Path, lock: dict) -> bool:
    """True when a restored CI S3 store matches its lock stamp, full manifest, and receipt."""
    record = root / RECORD_PATH
    if not record.is_file() or not store.is_dir():
        print('NO cached A4 S3 toolchain store', flush=True)
        return False
    saved = json.loads(record.read_text(), object_pairs_hook=ci_toolchain.unique_object)
    if saved.get('stamp') != store_stamp(root, store):
        print('STALE cached A4 S3 toolchain: made from other locks or another workspace', flush=True)
        return False
    if store_manifest(store) != saved.get('manifest'):
        print('REJECTED cached A4 S3 toolchain: contents differ from recorded manifest', flush=True)
        return False
    verify_store(store, lock)
    print(f"REUSED cached A4 S3 toolchain: {len(saved['manifest'])} entries match their recorded manifest", flush=True)
    return True


def materialize_store(root: Path, store: Path, cache: Path, lock: dict) -> Path:
    """Download/verify the four pinned archives and materialize a verified S3 toolchain store."""
    if store.exists() or store.is_symlink():
        raise RuntimeError('A4 S3 toolchain destination must be fresh and absent before materialization')
    cache = owned_directory(root, cache, create=True)
    ci_toolchain.validate_cache(root, cache, lock['artifacts'])
    by_role = {item['role']: ci_toolchain.acquire(root, cache, item) for item in lock['artifacts']}

    owned_directory(root, store, create=True)
    staging = owned_directory(root, root / '.build/.a4-toolchain-staging', create=True)
    if any(staging.iterdir()):
        shutil.rmtree(staging)
        owned_directory(root, staging, create=True)
    try:
        rust_unpack = staging / 'rust'
        ci_toolchain.extract(root, by_role['rust'], rust_unpack, select=rust_member)
        rust_root = owned_directory(root, store / 'rust', create=True)
        for component in RUST_COMPONENTS:
            merge_tree(root, rust_unpack / component, rust_root)

        rust_src_unpack = staging / 'rust-src'
        ci_toolchain.extract(root, by_role['rust_src'], rust_src_unpack, select=rust_src_member)
        merge_tree(root, rust_src_unpack / 'rust-src', rust_root)

        ci_toolchain.extract(root, by_role['gcc'], store / 'gcc/xtensa-esp-elf')
        ci_toolchain.extract(root, by_role['idf_libs'], store / 'idf/esp32-arduino-libs', select=s3_libs_member)
    finally:
        shutil.rmtree(staging, ignore_errors=True)

    sysroot = build_sysroot(root, store / 'rust', lock['rust_target'])
    rustc_bin = store / 'rust/bin/rustc'
    gcc_bin = store / 'gcc/xtensa-esp-elf/bin/xtensa-esp32s3-elf-gcc'
    rustc_version = subprocess.run([str(rustc_bin), '--version', '--verbose'],
                                   capture_output=True, text=True, check=True).stdout
    gcc_version = subprocess.run([str(gcc_bin), '--version'],
                                 capture_output=True, text=True, check=True).stdout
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
        'rustc': str(rustc_bin),
        'rustc_version': rustc_version,
        'gcc': str(gcc_bin),
        'gcc_version': gcc_version,
        'idf_s3': str(store / 'idf/esp32-arduino-libs/esp32s3'),
        'idf_version': lock['idf_version'],
        'rust_target': lock['rust_target'],
        'derived_target_sysroot': sysroot,
        'derived_target_options': lock['derived_target_options'],
    }
    write_text(root, store / 'RECEIPT.json', json.dumps(receipt, indent=2) + '\n')
    verify_store(store, lock)
    write_text(root, root / RECORD_PATH, json.dumps({
        'stamp': store_stamp(root, store),
        'manifest': store_manifest(store),
    }) + '\n')
    print(f'PASS fresh locked A4 S3 toolchain materialized at {store}', flush=True)
    return store


def prepare(root: Path, *, tier: str = 'full', store: Path | None = None, cache: Path | None = None) -> Path:
    """Ensure a verified S3 toolchain store: reuse local A4_COMPILER_STORE or materialize in CI."""
    lock = read_lock(root)
    env_store = os.environ.get('A4_COMPILER_STORE', '').strip()
    if env_store:
        resolved = Path(env_store).resolve(strict=True)
        verify_store(resolved, lock)
        print(f'REUSED local A4_COMPILER_STORE: {resolved}', flush=True)
        return resolved

    ci_toolchain.require_runner('linux-x86_64')
    store = store or (root / STORE_DIR)
    cache = cache or (root / RAW_CACHE)
    if tier != 'full' and reuse(root, store, lock):
        return store
    owned_file(root, root / RECORD_PATH).unlink(missing_ok=True)
    if store.exists() or store.is_symlink():
        owned_directory(root, store)
        shutil.rmtree(store)
    return materialize_store(root, store, cache, lock)


def main():
    parser = argparse.ArgumentParser(description=__doc__.split('\n\n')[0])
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument('--plan', action='store_true', help='read-only exact S3 toolchain inventory as JSON')
    mode.add_argument('--prepare', action='store_true',
                      help='verify local A4_COMPILER_STORE or materialize locked S3 store on CI')
    mode.add_argument('--verify-store', metavar='PATH', help='verify an existing S3 toolchain store offline')
    parser.add_argument('--expected-commit', help='commit SHA for CI tier selection (used with --prepare)')
    parser.add_argument('--tier', choices=('local', 'push', 'full'), help='explicit CI tier override')
    args = parser.parse_args()
    if args.plan:
        print(json.dumps(plan(ROOT), indent=2, sort_keys=True))
    elif args.verify_store:
        lock = read_lock(ROOT)
        verify_store(Path(args.verify_store).resolve(strict=True), lock)
        print(f'PASS verified S3 toolchain store: {args.verify_store}')
    else:
        tier = args.tier or (gate_tier.ci_tier(ROOT, args.expected_commit) if args.expected_commit else 'full')
        prepare(ROOT, tier=tier)


if __name__ == '__main__':
    main()
