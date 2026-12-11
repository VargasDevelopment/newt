#!/usr/bin/env python3
"""Build the offline EEGO A4 development image from already provisioned tools."""
import configparser
import hashlib
import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys

from a4_image import verify
from daily_firmware import (A4_BUILD_DIRECTORY, A4_FEATURES, A4_IDENTITY_RECEIPT, A4_LANE, A4_VARIANT,
                            IMAGE, require_configuration)
from device_profiles import A4
from native_output import owned_directory, owned_file, write_text
import native_toolchain
from release_tools import git_output, source_identity

ROOT = Path(__file__).resolve().parents[1]
TARGET = 'xtensa-esp32s3-none-elf'
LANE = A4_LANE
PIO = ROOT / '.toolchain/platformio'


def writable_directories(directory):
    # The read-only shared view can contain 0555 directories. Only change modes
    # on private directories so a discarded build can always be recreated.
    for path, _, _ in os.walk(directory, followlinks=False):
        path = Path(path)
        path.chmod(path.stat().st_mode | stat.S_IWUSR)


def fresh_directory(directory):
    if directory.exists() or directory.is_symlink():
        owned_directory(ROOT, directory)
        writable_directories(directory)
        shutil.rmtree(directory)
    return owned_directory(ROOT, directory, create=True)


def copy_package(source, dest):
    shutil.copytree(source, dest, symlinks=True)
    writable_directories(dest)


def require_store(store):
    receipt = json.loads((store / 'RECEIPT.json').read_text())
    if (receipt.get('rust_target') != TARGET or
            receipt.get('idf_version') != 'v5.5.2-729-g87912cd291' or
            'esp-14.2.0_20251107' not in receipt.get('gcc_version', '')):
        raise ValueError('S3 compiler store receipt differs from the A4 toolchain pins')
    gcc = store / 'gcc/xtensa-esp-elf/bin/xtensa-esp32s3-elf-gcc'
    if 'esp-14.2.0_20251107' not in subprocess.check_output([gcc, '--version'], text=True):
        raise ValueError('S3 GCC does not match its receipt')
    digests = {Path(entry).name: digest for entry, digest in receipt['derived_target_sysroot'].items()}
    for name in ('liballoc.rlib', 'libcore.rlib', 'libcompiler_builtins.rlib'):
        path = store / 'rust/lib/rustlib' / TARGET / 'lib' / name
        with path.open('rb') as stream:
            if hashlib.file_digest(stream, 'sha256').hexdigest() != digests[name]:
                raise ValueError(f'S3 sysroot differs from its receipt: {name}')


def platformio_view(store, core):
    packages = core / 'packages'
    packages.mkdir()
    # PlatformIO can write its framework, package metadata, and Python state.
    # Expose only the compiler payload by symlink and copy the writable inputs.
    for name in ('framework-arduinoespressif32', 'tool-esp_install',
                 'tool-esptoolpy', 'tool-scons', 'contrib-piohome'):
        source = PIO / 'packages' / name
        copy_package(source, packages / name)
    libs = packages / 'framework-arduinoespressif32-libs'
    libs.mkdir()
    for name in ('package.json', '.piopm'):
        shutil.copyfile(PIO / 'packages' / libs.name / name, libs / name)
    copy_package(store / 'idf/esp32-arduino-libs/esp32s3', libs / 'esp32s3')
    for path in (packages / 'framework-arduinoespressif32/idf_component.yml',
                 libs / 'esp32s3/pioarduino-build.py'):
        owned_file(ROOT, path).chmod(path.stat().st_mode | stat.S_IWUSR)
    gcc = packages / 'toolchain-xtensa-esp-elf'
    gcc.mkdir()
    for path in (store / 'gcc/xtensa-esp-elf').iterdir():
        if path.is_dir():
            (gcc / path.name).symlink_to(path)
    version = '14.2.0+20251107'
    (gcc / 'package.json').write_text(json.dumps({'name': gcc.name, 'version': version}))
    (gcc / '.piopm').write_text(json.dumps({
        'type': 'tool', 'name': gcc.name, 'version': version,
        'spec': {'uri': gcc.as_uri(), 'name': gcc.name},
    }))
    for name in ('platforms', 'penv'):
        copy_package(PIO / name, core / name)


def configuration(core, build_id, date):
    config = configparser.ConfigParser(interpolation=None)
    config.read(ROOT / 'platformio-rust-app.ini')
    env = dict(config['env:newt_x3'])
    del config['env:newt_x3']
    config['platformio'].update(default_envs='newt_a4', core_dir=str(core),
                               build_dir=f'{LANE}/build', libdeps_dir=f'{LANE}/libdeps')
    env.update(board='esp32-s3-devkitc1-n16r8', extra_scripts='post:tools/a4_app_link.py',
               build_src_filter=env['build_src_filter'] + ' +<rust/salamander/board/native/a4_*.cpp>')
    # Offline A4 leaves the network and update transports out of the link.
    for source in ('rust/firmware/native/wifi.cpp', 'rust/firmware/native/update_https.cpp',
                   'rust/salamander/add-books/native/network.cpp'):
        env['build_src_filter'] = env['build_src_filter'].replace(f'+<{source}>', '')
    env['board_build.arduino.memory_type'] = 'dio_opi'
    env['board_build.psram_type'] = 'opi'
    env['lib_ignore'] = 'Wire'
    env['board_build.partitions'] = 'rust/firmware/a4_partitions.csv'
    env['lib_deps'] = '\n'.join(line for line in env['lib_deps'].splitlines()
                                if not line.startswith(('InputManager=', 'BatteryMonitor=', 'XteinkDetect=', 'FreeInkUI=')))
    # Some SDK device headers include Wire even in a translation unit whose
    # active A4 path never uses it. Supply headers while excluding its library.
    flags = env['build_flags'].replace('-DFREEINK_DEVICE_X3=1', '-DFREEINK_DEVICE_EEGO_A4=1')
    flags = flags.replace('-L.build/rust-app/ld\n', '')
    env['build_flags'] = '\n'.join((
        flags,
        '-DFREEINK_BATTERY_I2C_GAUGE=0',
        '-I.build/freeink-reader-sdk-regional-dev-usb/libs/hardware/FrontlightManager/src',
        '-I.build/freeink-reader-sdk-regional-dev-usb/libs/hardware/InputManager/src',
        f'-I{core}/packages/framework-arduinoespressif32/libraries/Wire/src',
        rf'-DNEWT_DEV_BUILD_ID=\"{build_id}\"',
        rf'-DNEWT_DEV_BUILD_DATE=\"{date}\"',
    ))
    config['env:newt_a4'] = env
    return config


def main():
    os.chdir(ROOT)
    store_value = os.environ.get('A4_COMPILER_STORE')
    if not store_value:
        raise ValueError('Set A4_COMPILER_STORE to the provisioned S3 toolchain store')
    store = Path(store_value).resolve(strict=True)
    require_store(store)
    require_configuration(ROOT)
    out = owned_directory(ROOT, ROOT / LANE, create=True)
    scratch = owned_directory(ROOT, ROOT / '.build/tmp', create=True)
    # A failed build or a different store must not leave any reusable objects.
    core = fresh_directory(out / 'platformio')
    for name in ('build', 'libdeps', 'cargo-home', 'target'):
        fresh_directory(out / name)
    platformio_view(store, core)
    policy = core / 'policy'
    policy.mkdir()
    (policy / 'sitecustomize.py').symlink_to(ROOT / 'tools/a4_pio_offline.py')
    env = {'PATH': os.defpath, 'HOME': os.environ['HOME'], 'TMPDIR': str(scratch),
           'PYTHONDONTWRITEBYTECODE': '1', 'PIP_NO_INDEX': '1',
           'UV_OFFLINE': '1', 'UV_NO_INDEX': '1', 'UV_NO_BUILD_ISOLATION': '1',
           'PIP_CONFIG_FILE': '/dev/null', 'UV_CACHE_DIR': str(core / '.cache/uv'),
           'PYTHONPATH': os.pathsep.join(map(str, (policy, core / 'packages/tool-esptoolpy'))),
           'PLATFORMIO_CORE_DIR': str(core), 'PLATFORMIO_SETTING_ENABLE_TELEMETRY': 'no',
           'PLATFORMIO_SETTING_CHECK_PLATFORMIO_INTERVAL': '0', 'SCONSFLAGS': '--no-site-dir',
           'CARGO_HOME': str(out / 'cargo-home'), 'CARGO_TARGET_DIR': str(out / 'target'),
           'RUSTC': str(store / 'rust/bin/rustc'), 'CARGO_BUILD_JOBS': '2',
           'RUSTFLAGS': f'-Dwarnings --remap-path-prefix={ROOT}=.'}
    def run(*command):
        subprocess.run(command, env=env, check=True)
    source = source_identity(ROOT)
    build_id = source['git_revision'][:12] + ('-dirty' if source['dirty'] else '')
    date = git_output(ROOT, 'show', '-s', '--format=%cs', source['git_revision'])
    env.update(NEWT_DEV_BUILD_ID=build_id, NEWT_DEV_BUILD_DATE=date)
    run(sys.executable, '-B', 'tools/apply-freeink-patch.py', '--reader-lane', 'regional-dev-usb')
    run(store / 'rust/bin/cargo', 'build', '--offline', '--locked', '--ignore-rust-version',
        '--manifest-path', 'rust/Cargo.toml', '--lib', '--release', '--target', TARGET,
        '--features', ','.join(A4_FEATURES), '-p', 'newt-app-image')
    path = owned_file(ROOT, out / 'platformio.ini')
    with path.open('w') as stream:
        configuration(core, build_id, date).write(stream)
    run(core / 'penv/bin/python', '-B', '-m', 'platformio', 'run', '--project-conf', path, '-j', '2')
    sys.path[:0] = [str(PIO / 'packages/tool-esptoolpy'),
                    str(PIO / 'packages/framework-arduinoespressif32/tools')]
    from gen_esp32part import PartitionTable

    if source_identity(ROOT) != source:
        raise ValueError('A4 source identity changed during compilation')
    directory = ROOT / A4_BUILD_DIRECTORY
    verify(directory, store / 'gcc/xtensa-esp-elf/bin/xtensa-esp32s3-elf-nm',
           source['firmware_version'], '' if source['dirty'] else build_id, PartitionTable,
           ROOT / 'rust/firmware/a4_partitions.csv')
    receipt = {**source, 'variant': A4_VARIANT, 'image': IMAGE, 'features': list(A4_FEATURES),
               'target': A4.id, 'build_id': build_id,
               'binary_sha256': hashlib.sha256((directory / 'firmware.bin').read_bytes()).hexdigest()}
    write_text(ROOT, ROOT / A4_IDENTITY_RECEIPT, json.dumps(receipt, indent=2, sort_keys=True) + '\n')
    print(f'PASS: ESP32-S3 image, Newt identity, partition table and no Wire linkage: {directory}')


if __name__ == '__main__':
    try:
        with native_toolchain.quiescent(ROOT):
            main()
    except (OSError, ValueError, KeyError, RuntimeError, subprocess.CalledProcessError) as error:
        sys.exit(f'A4 firmware build stopped: {error}')
