#!/usr/bin/env python3
"""Build newt-preview: the real firmware, compiled for the host over C fakes.

tools/firmware_host_build.py compiles every rust/firmware source unchanged,
with the owner's daily features (tools/daily_firmware.py). The preview's own
code is only rust/host/preview: the C fakes of the board, input, NVS, serial,
card, radio and partition natives, the C main() that calls the firmware's own
native entry newt_rust_app_run (fakes/entry.c), the update fixture writer,
and the driver (tools/preview_driver.py) that turns the CLI into boots,
presses and fixture files. .build/newt-preview runs that driver.

`build(edits=...)` relinks a control: the generated firmware copy with exact
text edits, never rust/firmware. A nested module the copy includes by its
path (app_runtime/home_cover.rs) is copied in for its edit.
`run(binary, directory, keys)` is one preview world's boots: presses through
the input fake, a software reset on each restart (exit 75), until the presses
are used up and the loop is idle.
"""
import atexit
from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import zlib

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'tools'))
import firmware_host_build as host_build
import hub_inputs
import hub_workspace
import optional_dependencies
from daily_firmware import FEATURES
from device_profiles import A4, X3

BINARY = ROOT / '.build/newt-preview'
WORK = ROOT / '.build/rust-preview'
PREVIEW = ROOT / 'rust/host/preview'
FIRMWARE = WORK / 'firmware'
LINK = WORK / 'link.json'
# A boot that neither idles, sleeps nor restarts in this long is a fake bug.
BOOT_SECONDS = 60
WAKE = 'wake'
# The daily image's embedded sample reaches these two crates.
DEPENDENCY_FEATURES = ('newt-c3-board/embedded-sample', 'newt-reader-ui/embedded-sample')
A4_DEPENDENCY_FEATURES = ('newt-input-policy/a4', 'newt-c3-board/a4', 'newt-device-ui/a4', 'newt-tiny-app/a4', 'newt-native-io/a4')


def relocate(text: str) -> str:
    """A native POSIX source with its paths on the preview card."""
    for call in ('open', 'opendir', 'mkdir', 'unlink', 'rmdir', 'stat', 'lstat'):
        text = re.sub(r'\b' + call + r'\(path(?=[,)])', call + '(fixture_path(path)', text)
    return text.replace('rename(from, to)', 'rename(fixture_path(from), fixture_path(to))')


def replace_once(text: str, anchor: str, replacement: str) -> str:
    count = text.count(anchor)
    if count != 1:
        raise ValueError(f'Expected one preview patch anchor, found {count}: {anchor!r}')
    return text.replace(anchor, replacement)


def native_io(text: str) -> str:
    """native_io.c on the preview card, with the store-fault hooks."""
    text = replace_once(text, '#include "native_io.h"', '#include "native_io.h"\n'
                        'extern char *fixture_path(const char *);\n'
                        'extern void preview_io_open(int32_t, const char *);\n'
                        'extern int preview_io_admit(void);\n'
                        'extern int preview_io_close(int32_t);\n'
                        'extern void preview_io_list(const char *);\n'
                        'extern void preview_io_entry(void);\n'
                        'extern int preview_io_fault(const char *, int32_t);\n'
                        'extern void preview_io_call(const char *, int32_t, const char *);\n'
                        'extern void preview_io_read_bytes(int32_t, size_t);\n'
                        'extern int preview_index_error(int32_t, uint32_t, int);\n'
                        'extern int preview_stat_fault(const char *);\n'
                        'extern int preview_io_readonly(const char *);\n'
                        'extern int preview_io_rename_exists(const char *);')
    text = replace_once(text, '    *out = fd;', '    preview_io_open(fd, path);\n    *out = fd;')
    # The card's three open files, and a refused close that still frees its slot.
    text = replace_once(text, '    const int fd = open(path, flags, 0600);',
                        ('    if (flags & (O_CREAT | O_TRUNC)) preview_io_call("card-open-write", -1, path);\n' if 'hub' in FEATURES else '') +
                        '    if (!preview_io_admit()) return failure(ENFILE);\n'
                        '    const int fd = open(path, flags, 0600);')
    text = replace_once(text, 'int32_t newt_io_close(int32_t fd) { return status(close(fd)); }',
                        'int32_t newt_io_close(int32_t fd) {\n'
                        '    const int refused = preview_io_close(fd);\n'
                        '    const int32_t result = status(close(fd));\n'
                        '    return refused && result == N_OK ? failure(EIO) : result;\n}')
    text = replace_once(text, '    DIR *dir = opendir(path);', '    preview_io_list(path);\n    DIR *dir = opendir(path);')
    text = replace_once(text, '    const size_t n = strlen(entry->d_name);',
                        '    if (strcmp(entry->d_name, ".") && strcmp(entry->d_name, "..")) preview_io_entry();\n'
                        '    const size_t n = strlen(entry->d_name);')
    text = replace_once(text, 'int32_t newt_io_stat(const char *path, uint32_t no_follow, struct newt_io_stat *out) {',
                        'int32_t newt_io_stat(const char *path, uint32_t no_follow, struct newt_io_stat *out) {\n'
                        '    if (preview_stat_fault(path)) return failure(EIO);')
    # A refused read or write moves nothing; a dropped sync reports the medium failed.
    text = replace_once(text, '    const ssize_t result = read(fd, data, bytes);',
                        '    const int fault = preview_io_fault("card-read", fd);\n'
                        '    if (fault == 1) return failure(EIO);\n'
                        '    const int error = preview_index_error(fd, 0, 0);\n'
                        '    if (error) return failure(error);\n'
                        '    const ssize_t result = read(fd, data, fault == 3 && bytes > 1 ? bytes / 2 : bytes);\n'
                        '    if (result >= 0) preview_io_read_bytes(fd, (size_t)result);')
    text = replace_once(text, '    const off_t result = lseek(fd, (off_t)at, SEEK_SET);',
                        '    const int error = preview_index_error(fd, at, 1);\n'
                        '    if (error) return failure(error);\n'
                        '    const off_t result = lseek(fd, (off_t)at, SEEK_SET);')
    text = replace_once(text, '    const ssize_t result = write(fd, data, bytes);',
                        '    const int fault = preview_io_fault("card-write", fd);\n'
                        '    if (fault == 1 || fault == 4) return failure(fault == 4 ? ENOSPC : EIO);\n'
                        '    const ssize_t result = write(fd, data, bytes);')
    text = replace_once(text, 'return status(fsync(fd));',
                        'if (preview_io_fault("card-sync", fd) == 2) return failure(EIO); return status(fsync(fd));')
    text = replace_once(text, 'return status(unlink(path));',
                        'if (preview_io_readonly(path)) return failure(EACCES); return status(unlink(path));')
    # FAT refuses a rename onto an existing name; the host's would replace it.
    text = replace_once(text, '    return status(rename(from, to));',
                        ('    preview_io_call("card-rename-to", -1, to);\n' if 'hub' in FEATURES else '') +
                        '    if (preview_io_rename_exists(to)) return failure(EEXIST);\n'
                        '    return status(rename(from, to));')
    # Each card call as it starts (card.trace.calls), where card.slow can stall it.
    for start, call in [
        ('int32_t newt_io_open(const char *path, uint32_t mode, int32_t *out) {', '"card-open", -1, path'),
        ('int32_t newt_io_read(int32_t fd, uint8_t *data, size_t bytes, size_t *out) {', '"card-read", fd, 0'),
        ('int32_t newt_io_write(int32_t fd, const uint8_t *data, size_t bytes, size_t *out) {',
         '"card-write", fd, 0'),
        ('int32_t newt_io_seek(int32_t fd, uint32_t at, uint64_t *out) {', '"card-seek", fd, 0'),
        ('int32_t newt_io_truncate(int32_t fd, uint32_t bytes) {', '"card-truncate", fd, 0'),
        ('int32_t newt_io_sync(int32_t fd) {', '"card-sync", fd, 0'),
        ('int32_t newt_io_fstat(int32_t fd, struct newt_io_stat *out) {', '"card-fstat", fd, 0'),
        # After the stat fault, whose "stat" row (card.trace.stats) also marks the start.
        ('    if (preview_stat_fault(path)) return failure(EIO);', '"card-stat", -1, path'),
        ('int32_t newt_io_mkdir(const char *path) {', '"card-mkdir", -1, path'),
        ('int32_t newt_io_unlink(const char *path) {', '"card-unlink", -1, path'),
        ('int32_t newt_io_rename(const char *from, const char *to) {', '"card-rename", -1, from'),
    ]:
        text = replace_once(text, start, f'{start} preview_io_call({call});')
    return relocate(text)


def download(text: str) -> str:
    """download.c on the preview card, sharing its clock and card fault hooks."""
    text = replace_once(text, '#include <unistd.h>', '#include <unistd.h>\n'
                        'extern char *fixture_path(const char *);\nextern uint32_t nb_millis(void);\n'
                        'extern void preview_io_open(int32_t, const char *);\n'
                        'extern int preview_io_admit(void);\n'
                        'extern int preview_io_close(int32_t);\n'
                        'extern int preview_io_fault(const char *, int32_t);\n'
                        'extern void preview_io_call(const char *, int32_t, const char *);')
    text = replace_once(text, '    *fd = result;', '    preview_io_open(result, path);\n    *fd = result;')
    text = replace_once(text, '    const int result = open(path, O_WRONLY | O_CREAT | O_TRUNC, (mode_t)mode);',
                        ('    preview_io_call("card-open-write", -1, path);\n' if 'hub' in FEATURES else '') +
                        '    if (!preview_io_admit()) return ENFILE;\n'
                        '    const int result = open(path, O_WRONLY | O_CREAT | O_TRUNC, (mode_t)mode);')
    text = replace_once(text, '    const int result = close(fd);',
                        '    const int refused = preview_io_close(fd);\n'
                        '    const int result = close(fd);\n'
                        '    if (refused && result == 0) return EIO;')
    text = replace_once(text, '    const ssize_t result = write(fd, bytes, count);',
                        '    if (preview_io_fault("card-write", fd) == 1) return EIO;\n'
                        '    const ssize_t result = write(fd, bytes, count);')
    text = replace_once(text, '    const int result = fsync(fd);',
                        '    if (preview_io_fault("card-sync", fd) == 2) return EIO;\n'
                        '    const int result = fsync(fd);')
    for operation in ('mkdir', 'unlink') if 'hub' in FEATURES else ():
        signature = f'int32_t newt_download_{operation}(const char* path'
        signature += ', uint32_t mode) {' if operation == 'mkdir' else ') {'
        text = replace_once(text, signature, f'{signature}\n    preview_io_call("card-{operation}", -1, path);')
    start = text.index('uint32_t newt_download_millis(void) {')
    end = text.index('/* FATFS')
    text = text[:start] + 'uint32_t newt_download_millis(void) { return nb_millis(); }\n' + text[end:]
    text = replace_once(text, 'statvfs(base, ', 'statvfs(fixture_path(base), ')
    return relocate(text)


def expat_bridge(text: str) -> str:
    """expat_bridge.c with the preview parser-allocation fault hook."""
    text = replace_once(text, '#include <stdint.h>', '#include <stdint.h>\nextern int preview_xml_fail(void);')
    return replace_once(text, 'void *newt_xml_create(void) {\n',
                        'void *newt_xml_create(void) {\n  if (preview_xml_fail()) return NULL;\n')


def posix_directory(text: str) -> str:
    """Count entries returned through Salamander's borrowed-name listing."""
    text = replace_once(text, '#include <errno.h>', '#include <errno.h>\n#include <string.h>\n'
                        'extern void preview_io_entry(void);')
    return replace_once(text, '    *name=entry ? entry->d_name : NULL;',
                        '    if (entry && strcmp(entry->d_name, ".") && strcmp(entry->d_name, "..")) preview_io_entry();\n'
                        '    *name=entry ? entry->d_name : NULL;')


def require_hub():
    """A Hub build is of the pinned Hub crate's files: its own pin check
    (hub_pin.rs) reads only the checkout's commit."""
    if 'hub' in FEATURES:
        hub_inputs.bound_files(ROOT)


def hub_manifest(workspace, env):
    # Only the loopback preview copy uses a fixture CA origin. The device
    # and the exact-origin tests always compile the shipping constants.
    clock = workspace / 'core/src/hub_time.rs'
    text = clock.read_text()
    for name, value in [('OFFICIAL_HOST', 'hub.example.com'), ('OFFICIAL_ORIGIN', 'https://hub.example.com')]:
        text, count = re.subn(rf'pub const {name}: &str = "[^"]+";', f'pub const {name}: &str = "{value}";', text)
        if count != 1:
            raise ValueError(f'Missing preview constant {name}')
    clock.write_text(text)
    return hub_workspace.configure(ROOT, workspace, env)


def dependency_flags(a4, multi_wifi):
    flags = (*DEPENDENCY_FEATURES, *A4_DEPENDENCY_FEATURES) if a4 else DEPENDENCY_FEATURES
    if multi_wifi:
        return (*flags, 'newt-device-ui/multi-wifi', 'newt-native-storage/multi-wifi', 'newt-native-io/multi-wifi')
    return flags


def preview_work(a4, multi_wifi):
    work = WORK / 'a4' if a4 else WORK
    return work / 'multi-wifi' if multi_wifi else work


def build(edits=None, *, build_date="host", dev_usb=True, a4=False, multi_wifi=False) -> Path:
    """The firmware host binary. With `edits` ([(firmware file under
    rust/firmware, exact old text, new text)]), a control relinked from the
    last build's generated copy; each old text must occur exactly once."""
    if edits:
        return control(edits, a4=a4, multi_wifi=multi_wifi)
    require_hub()
    work = preview_work(a4, multi_wifi) if dev_usb else WORK / 'without-dev-usb'
    work.mkdir(parents=True, exist_ok=True)
    env = os.environ.copy()
    run = host_build.logged_runner(work, env, timeout=900)
    build = host_build.Build(work, ROOT, run)
    env.update(build.environment(env, 'host-preview'))
    env['NEWT_DEV_BUILD_DATE'] = build_date
    dependency_features = dependency_flags(a4, multi_wifi)
    defines = ('-DNEWT_PREVIEW_A4=1',) if a4 else ()
    if dev_usb:
        defines = (*defines, '-DNEWT_DEV_USB=1')
    if 'hub' in FEATURES:
        with tempfile.TemporaryDirectory(dir=work) as scratch:
            manifest = hub_manifest(_copy_control_workspace(Path(scratch)), env)
            build.dependencies(dependency_features, FEATURES, manifest=manifest, dev_usb=dev_usb)
    else:
        build.dependencies(dependency_features, FEATURES, dev_usb=dev_usb)
    (work / 'expat_bridge.c').write_text(
        expat_bridge((ROOT / 'rust/target-expat/native/expat_bridge.c').read_text()))
    build.parser_objects(PREVIEW / 'fakes/board.c', bridge=work / 'expat_bridge.c', defines=defines)
    build.generate_sources()
    build.wire_sources()
    (work / 'download.c').write_text(download((host_build.SALAMANDER / 'native_io/native/download.c').read_text()))
    # The entry, fixture, radio, HTTPS and partition fakes sit beside board.c and ports.c.
    others = [(path.stem, path) for path in sorted((PREVIEW / 'fakes').glob('*.c'))
              if path.name not in ('board.c', 'ports.c') and (path.stem != 'hub' or 'hub' in FEATURES)]
    directory = work / 'posix_directory.c'
    directory.write_text(posix_directory(
        (host_build.SALAMANDER / 'native_io/native/posix_directory.c').read_text()))
    build.posix_objects(build.native_io(native_io), PREVIEW / 'fakes/ports.c',
                        extra=[('download', work / 'download.c'), *others], directory=directory,
                        defines=(*defines, *partition_defines(A4 if a4 else X3)))
    if a4:
        build_a4_panel(build)
    features = FEATURES if dev_usb else tuple(f for f in FEATURES if f != 'dev-usb')
    if a4:
        features = (*features, 'a4', 'touch-ui')
    if multi_wifi:
        features = (*features, 'multi-wifi')
    firmware = work / 'firmware'
    build.root(None, features=features)
    build.link(firmware)
    if not dev_usb:
        return firmware
    # Controls in later processes relink with this exact command and root.
    (work / LINK.name).write_text(json.dumps({'command': list(map(str, build.command)), 'environment': {
        key: env[key] for key in ('RUSTC', 'CARGO_HOME', 'NEWT_DEV_BUILD_ID', 'NEWT_DEV_BUILD_DATE')}}, indent=1) + '\n')
    if not multi_wifi:
        cli(firmware, None if a4 else BINARY, a4=a4)
    return firmware


def partition_defines(profile):
    """The partition fake's default device: the profile's slots and table."""
    digest = ','.join(f'{byte:#04x}' for byte in hashlib.sha256(profile.partition_table).digest())
    return f'-DNEWT_PREVIEW_SLOT_BYTES={profile.slot_bytes}', f'-DNEWT_PREVIEW_TABLE_SHA256={digest}'


def build_a4_panel(build):
    """Link the production panel and bus against the focused host driver fakes."""
    native = host_build.SALAMANDER / 'board/native'
    fixture = ROOT / 'tests/a4_i2c'
    gsl = ROOT / 'vendor/freeink-sdk/libs/hardware/InputManager/src'
    for source in (*(native / f'a4_{name}.cpp' for name in ('i2c', 'touch', 'panel', 'frontlight', 'clock', 'gauge')),
                   fixture / 'owner_test.cpp', fixture / 'panel_fakes.cpp',
                   fixture / 'task_fakes.cpp'):
        obj = build.out / (source.stem + '.o')
        build.run([build.clang, '--no-default-config', '-std=c++17', '-O1',
                   '-DFREEINK_DEVICE_EEGO_A4=1', '-DNEWT_PREVIEW_A4=1',
                   '-I', fixture / 'fakes', '-I', native, '-I', gsl,
                   '-I', ROOT / 'vendor/freeink-sdk/libs/hardware/BoardConfig/include',
                   '-I', ROOT / 'vendor/freeink-sdk/libs/hardware/FrontlightManager/src',
                   '-c', source, '-o', obj])
        build.objects.append(obj)
    # The frontlight's current split uses libm.
    build.objects.append('-lm')


def cli(firmware: Path, path: Path | None = None, *, a4=False) -> Path:
    """The newt-preview command (tools/preview_driver.py) over `firmware`;
    beside it unless `path` is given."""
    path = path or firmware.parent / 'newt-preview'
    path.unlink(missing_ok=True)
    target = ' --a4' if a4 else ''
    path.write_text(f'#!/bin/sh\nexec "{sys.executable}" -B "{ROOT / "tools/preview_driver.py"}" '
                    f'--firmware "{firmware}"{target} "$@"\n')
    path.chmod(0o755)
    return path


def _control_command(command, optimize):
    if optimize:
        return list(command)
    # Response files and bundled short options can hide codegen overrides.
    # Refuse those spellings instead of implementing rustc's option parser.
    for arg in command:
        if arg.startswith('@') or (arg.startswith('-') and not arg.startswith(('--', '-C', '-L'))
                                   and len(arg) > 2 and any(flag in arg for flag in 'OC')):
            raise ValueError('control cannot validate response files or bundled O/C flags')
    options, pending = [], False
    for arg in command:
        if pending:
            options.append(arg)
            pending = False
        elif arg in ('-C', '--codegen'):
            pending = True
        elif arg.startswith('-C'):
            options.append(arg[2:])
        elif arg.startswith('--codegen='):
            options.append(arg.removeprefix('--codegen='))
        elif arg == '-O':
            options.append('opt-level=2')
    keys = [option.split('=', 1)[0].replace('_', '-') for option in options]
    if pending or command.count('-Copt-level=1') != 1 or keys.count('opt-level') != 1:
        raise ValueError('control requires the root opt-level=1 policy exactly once')
    if any(key in ('debug-assertions', 'overflow-checks') for key in keys):
        raise ValueError('control requires the root default debug/overflow policies')
    # opt-level=1 defaults both policies off. Reject an explicit root override
    # rather than silently changing its semantics in the cheaper control.
    return ['-Copt-level=0' if arg == '-Copt-level=1' else arg for arg in command] + [
        '-Cdebug-assertions=no', '-Coverflow-checks=no']


# A control's folder: controls/<edits key>-<owner pid>-<random>.
CONTROL_FOLDER = re.compile(r'[0-9a-f]{8}-([0-9]+)-[^/]+')
_owned_controls: list[Path] = []


def _owner_alive(pid: int) -> bool:
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:  # another user's process: alive
        pass
    return True


def sweep_controls(controls: Path) -> None:
    """Remove controls whose owner process is gone: a phase killed before its
    exit cleanup leaks its folders. A live owner's folder is never removed; a
    reused pid only delays removal until that process exits too. Anything
    else, such as an older checkout's controls/<edits key>, is left alone."""
    for entry in controls.iterdir():
        owner = CONTROL_FOLDER.fullmatch(entry.name)
        if owner and not _owner_alive(int(owner.group(1))):
            shutil.rmtree(entry, ignore_errors=True)


def _remove_owned_controls() -> None:
    for folder in _owned_controls:
        shutil.rmtree(folder, ignore_errors=True)


@contextmanager
def dependency_control_batch(*, a4=False):
    """Give sequential controls one private Cargo workspace and target."""
    controls = (WORK / 'a4' if a4 else WORK) / 'controls'
    controls.mkdir(parents=True, exist_ok=True)
    sweep_controls(controls)
    with tempfile.TemporaryDirectory(prefix=f'00000000-{os.getpid()}-', dir=controls) as directory:
        batch = Path(directory)
        _copy_control_workspace(batch)

        def build(edits, *, optimize=True, dependencies=()):
            return control(edits, optimize=optimize, dependencies=dependencies, dependency_batch=batch, a4=a4)

        yield build


def _copy_control_workspace(directory: Path) -> Path:
    workspace = directory / 'rust'
    optional_dependencies.copy_rust(ROOT / 'rust', workspace)
    return workspace


@contextmanager
def _dependency_edits(workspace: Path, edits):
    originals = {}
    try:
        for name, old, new in edits:
            path = workspace / name
            source = path.read_bytes()
            originals.setdefault(path, source)
            old = old.encode() if isinstance(old, str) else old
            new = new.encode() if isinstance(new, str) else new
            if source.count(old) != 1:
                raise ValueError(f'{name}: the control input must occur exactly once')
            path.write_bytes(source.replace(old, new))
        yield
    finally:
        for path, source in originals.items():
            path.write_bytes(source)


def control(edits, *, optimize: bool = True, dependencies=(), dependency_batch: Path | None = None,
            a4: bool = False, multi_wifi: bool = False) -> Path:
    """Relink the last build over a private copy of its generated sources, so
    parallel controls never see each other's edits. Timing-independent suites
    may skip root optimization; the positive preview stays optimized.

    Gate phases run at once and may ask for the same control, so each call
    links into a folder of its own that no other call touches; this process
    removes it on exit. Each variant is relinked. A serial batch lets Cargo
    reuse unchanged dependency crates across variants."""
    require_hub()
    work = preview_work(a4, multi_wifi)
    link = json.loads((work / LINK.name).read_text())
    command = _control_command(link['command'], optimize)
    key = '%08x' % zlib.crc32(json.dumps((edits, optimize, dependencies), default=bytes.hex).encode())
    controls = work / 'controls'
    controls.mkdir(parents=True, exist_ok=True)
    sweep_controls(controls)
    out = Path(tempfile.mkdtemp(prefix=f'{key}-{os.getpid()}-', dir=controls))
    if not _owned_controls:
        atexit.register(_remove_owned_controls)
    _owned_controls.append(out)
    source = work / 'source'
    copies = out / 'source'
    shutil.copytree(source, copies)
    rewire = lambda text: text.replace(json.dumps(str(source))[1:-1] + '/', json.dumps(str(copies))[1:-1] + '/')
    for path in copies.rglob('*.rs'):
        path.write_text(rewire(path.read_text()))
    for name, old, new in edits:
        path = copies / name
        if not path.exists():
            original = host_build.FIRMWARE / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(host_build.resolve_paths(original.read_text(), original.parent))
            quoted = json.dumps(str(original))
            for module in copies.glob('*.rs'):
                text = module.read_text()
                if quoted in text:
                    module.write_text(text.replace(quoted, json.dumps(str(path))))
        text = path.read_text()
        if text.count(old) != 1:
            raise ValueError(f'{name}: the control text must occur exactly once')
        path.write_text(text.replace(old, new))
    host = out / 'host.rs'
    host.write_text(rewire((work / 'host.rs').read_text()))
    env = {**os.environ, **link['environment']}
    if dependencies:
        workspace = _copy_control_workspace(out) if dependency_batch is None else dependency_batch / 'rust'
        build = host_build.Build(dependency_batch or out, ROOT, host_build.logged_runner(out, env, timeout=900))
        env.update(build.environment(env, 'host-preview'))
        env.update(link['environment'])
        if 'hub' in FEATURES:
            hub_manifest(workspace, env)
        with _dependency_edits(workspace, dependencies):
            features = dependency_flags(a4, multi_wifi)
            build.dependencies(features, FEATURES, manifest=workspace / 'Cargo.toml')
        deps = iter(build.deps)
        for i, arg in enumerate(command):
            if arg.startswith('-Ldependency='):
                command[i] = f'-Ldependency={next(deps)}'
            elif i and command[i - 1] == '--extern':
                name = arg.split('=', 1)[0]
                command[i] = f'{name}={build.libraries[name]}'
    program = out / 'firmware'
    subprocess.run([*command, host, '-o', program], cwd=ROOT, env=env, check=True,
                   capture_output=True, text=True, timeout=900)
    return program


def other_slot_selected(directory: Path) -> bool:
    """The restart boots app1: otadata's newest valid record (not invalid or
    aborted, as the bootloader skips) selects it, so the next boot is
    another firmware and the preview ends."""
    try:
        data = (directory / 'partitions/otadata.bin').read_bytes()
    except FileNotFoundError:
        return False
    newest = 0
    for at in (0, 4096):
        seq = int.from_bytes(data[at:at + 4], 'little')
        state = int.from_bytes(data[at + 24:at + 28], 'little')
        crc = int.from_bytes(data[at + 28:at + 32], 'little')
        if (seq not in (0, 0xffffffff) and state not in (3, 4)
                and crc == zlib.crc32(data[at:at + 4], 0xffffffff)):
            newest = max(newest, seq)
    return bool(newest) and (newest - 1) % 2 == 1


class Unplayable(ValueError):
    """Presses the device could not take: a wake while awake, or presses
    left after a sleep or after the restart into another firmware."""


def boot(binary, directory: Path, keys, kind: str) -> tuple[str, list]:
    """One launch: (why it ended, presses it left)."""
    (directory / 'script.txt').write_text(''.join(f'{key}\n' for key in keys))
    (directory / 'boot.txt').write_text(kind + '\n')
    (directory / 'exit.txt').unlink(missing_ok=True)
    result = subprocess.run([str(binary)], env={**os.environ, 'NEWT_PREVIEW_DIR': str(directory)},
                            capture_output=True, text=True, timeout=BOOT_SECONDS)
    reason = (directory / 'exit.txt').read_text() if (directory / 'exit.txt').exists() else ''
    expected = {'idle': 0, 'sleep': 0, 'freeze': 0, 'restart': 75, 'power-cut': 76}
    if expected.get(reason) != result.returncode:
        raise RuntimeError(f'preview boot ended {result.returncode} ({reason or "no reason"}): '
                           + result.stderr[-4000:])
    if reason == 'power-cut':
        return reason, []
    return reason, [int(key) for key in (directory / 'script.txt').read_text().split()]


def run(binary, directory, keys, boot_kind: str = 'power-on') -> tuple[list[bytes], str]:
    """(final panel bytes of each launch, serial output of every launch).
    `keys` are button codes (0 Back, 1 Confirm, 2 Left, 3 Right, 4 Up,
    5 Down, 6 Power) and WAKE, which powers a sleeping device back on."""
    directory = Path(directory)
    segments, current = [], []
    for key in keys:
        if key == WAKE:
            segments.append(current)
            current = []
        else:
            current.append(int(key))
    segments.append(current)
    log = directory / 'serial.log'
    log.unlink(missing_ok=True)
    frames, kind, reason = [], boot_kind, None
    for index, script in enumerate(segments):
        if index:
            if reason != 'sleep':
                raise Unplayable('wake while awake')
            kind = 'deep-sleep'
        while True:
            reason, script = boot(binary, directory, script, kind)
            frames.append((directory / 'panel.bin').read_bytes() if (directory / 'panel.bin').exists() else b'')
            if reason != 'restart':
                break
            if other_slot_selected(directory):
                if script or index + 1 < len(segments):
                    raise Unplayable('presses after the restart into another firmware')
                return frames, log.read_text(errors='replace')
            kind = 'software'
        if script:
            raise Unplayable(f'{len(script)} presses left after {reason}')
    return frames, log.read_text(errors='replace') if log.exists() else ''


if __name__ == '__main__':
    print(build().relative_to(ROOT))
