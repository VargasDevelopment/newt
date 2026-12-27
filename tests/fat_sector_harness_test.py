#!/usr/bin/env python3
"""Host-only FAT sector harness: vendored FatFs pin, sdkconfig shim parity,
firmware-isolation guard, full fault matrix, and negative-control mutations.
"""
import hashlib
import json
from pathlib import Path
import re
import resource
import shutil
import subprocess
import sys
import tempfile
import tomllib

ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / "tools"), str(ROOT / "tests")]

from gate_tier import negative_controls
import host_common as host
import hub_workspace
from host_objects import compiler_environment
from native_output import owned_directory, owned_file
from rust_app_archive import build_environment, verify_toolchain
import rust_resource_inputs

HARNESS_DIR = ROOT / "rust/tests/fat_harness"
VENDOR_FATFS = HARNESS_DIR / "vendor/fatfs"
COMPAT_DIR = HARNESS_DIR / "compat"
BUILD = ROOT / ".build/fat-sector-harness"

TOOLCHAIN_ESP32C3 = ROOT / ".toolchain/platformio/packages/framework-arduinoespressif32-libs/esp32c3"
TOOLCHAIN_FATFS_SRC = TOOLCHAIN_ESP32C3 / "include/fatfs/src"
TOOLCHAIN_SDKCONFIG_H = TOOLCHAIN_ESP32C3 / "dio_qspi/include/sdkconfig.h"

FORBIDDEN_FIRMWARE_REFS = re.compile(r"fat_harness|vendor/fatfs")
SDKCONFIG_DEFINE_RE = re.compile(r"^\s*#define\s+(CONFIG_(?:FATFS|WL_SECTOR_SIZE)[A-Z0-9_]*)\s+(.+?)\s*$")

HARNESS_SOURCES = (
    "ff_host_sys.c",
    "sector_disk.c",
    "fatfs_ops.c",
    "vfs_adapter.c",
    "cold_check.c",
    "seeds.c",
    "ref_transfer.c",
    "harness_main.c",
)

VENDOR_SOURCES = (
    "ff.c",
    "ffunicode.c",
)

EXPECTED_MUTATIONS = (
    "PASS mutation [unlink_anything]:",
    "PASS mutation [skip_compare_on_duplicate]:",
    "PASS mutation [create_not_create_new]:",
    "PASS mutation [rename_overwrites_dest]: caught by op_audit (rename_overwrote_existing)",
    "PASS mutation [ignore_failed_sync]:",
    "PASS mutation [accept_short_write/FR_OK]:",
    "PASS mutation [accept_short_write/F13_ERR]:",
    "PASS mutation [vfs_accept_positive_short]:",
    "PASS mutation [added_without_readback]:",
    "PASS mutation [added_after_failed_w5]:",
    "PASS mutation [ignore_incoming_cap]:",
    "PASS mutation [ignore_listing_error]:",
    "PASS mutation [continue_after_error]:",
    "PASS mutation [skip_staged_readback]: caught by op_audit (w5_without_staged_readback)",
    "PASS mutation [skip_compare_memcmp]: caught by op_audit (false_already_on_newt)",
    "PASS mutation [ignore_staged_mismatch]: caught by op_audit (w5_after_staged_readback_mismatch)",
    "PASS mutation [ignore_disk_sticky_error]:",
    "PASS cold-checker controls:",
    "PASS h3_exact_shape_controls:",
    "PASS d33_classifier_controls:",
)

EXPECTED_BOUNDS = (
    "PASS bounds_regression [data_area_bound]:",
    "PASS bounds_regression [oversize_3_5g]:",
    "PASS bounds_regression [oversize_4m_vs_1k_chain]:",
    "PASS bounds_regression [cumulative_budget]:",
    "PASS bounds_regression [dir_cycle]:",
    "PASS bounds_regression [entry_cap_4097]:",
    "PASS bounds_regression [long_chain_65000]:",
    "PASS bounds_regression [shared_chain]:",
    "PASS bounds_regression [chain_work_cap]:",
)


def sha256_file(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def parse_fatfs_defines(text: str) -> dict[str, str]:
    defines: dict[str, str] = {}
    for line in text.splitlines():
        match = SDKCONFIG_DEFINE_RE.match(line)
        if match:
            defines[match.group(1)] = match.group(2)
    return defines


def check_sdkconfig_shim_parity(shim_text: str, toolchain_text: str) -> list[str]:
    """Compare compat/sdkconfig.h against the pinned ESP32-C3 sdkconfig.h."""
    shim = parse_fatfs_defines(shim_text)
    tc = parse_fatfs_defines(toolchain_text)
    errors: list[str] = []
    for key, val in sorted(tc.items()):
        if key not in shim:
            errors.append(f"missing {key}={val} in compat/sdkconfig.h")
        elif shim[key] != val:
            errors.append(f"mismatch {key}: compat={shim[key]} toolchain={val}")
    for key, val in sorted(shim.items()):
        if key not in tc and val != "0":
            errors.append(f"extra non-zero {key}={val} in compat/sdkconfig.h not set in toolchain")
    return errors


def verify_vendored_fatfs_pins(run_controls: bool) -> None:
    manifest = json.loads((VENDOR_FATFS / "PROVENANCE.json").read_text())
    assert manifest["commit"] == "87912cd291d68f4319f13695718af6754879a83f"
    assert manifest["ff_defined"] == 80286
    for name, info in manifest["files"].items():
        path = VENDOR_FATFS / name
        assert path.is_file(), f"Missing vendored FatFs file: {path}"
        assert path.stat().st_size == info["bytes"], f"Size drift in {name}"
        assert sha256_file(path) == info["sha256"], f"SHA-256 drift in {name}"
    if TOOLCHAIN_FATFS_SRC.is_dir():
        for header in ("ff.h", "ffconf.h", "diskio.h"):
            assert (VENDOR_FATFS / header).read_bytes() == (TOOLCHAIN_FATFS_SRC / header).read_bytes(), (
                f"Vendored {header} differs from pinned ESP-IDF toolchain header"
            )
    assert TOOLCHAIN_SDKCONFIG_H.is_file(), f"Missing pinned toolchain sdkconfig.h: {TOOLCHAIN_SDKCONFIG_H}"
    shim_text = (COMPAT_DIR / "sdkconfig.h").read_text()
    tc_text = TOOLCHAIN_SDKCONFIG_H.read_text()
    parity_errors = check_sdkconfig_shim_parity(shim_text, tc_text)
    assert parity_errors == [], f"compat/sdkconfig.h drift vs toolchain sdkconfig.h: {parity_errors}"
    print("PASS vendored FatFs pins and compat/sdkconfig.h match ESP-IDF 87912cd291 toolchain", flush=True)

    if run_controls:
        for bad_from, bad_to in (
            ("#define CONFIG_FATFS_FS_LOCK 0", "#define CONFIG_FATFS_FS_LOCK 1"),
            ("#define CONFIG_FATFS_PER_FILE_CACHE 1", "#define CONFIG_FATFS_PER_FILE_CACHE 0"),
            ("#define CONFIG_FATFS_USE_FASTSEEK 0", "#define CONFIG_FATFS_USE_FASTSEEK 1"),
        ):
            assert bad_from in shim_text, bad_from
            errs = check_sdkconfig_shim_parity(shim_text.replace(bad_from, bad_to, 1), tc_text)
            assert errs, f"sdkconfig parity control failed to catch: {bad_to}"
        print("PASS negative control: compat/sdkconfig.h parity check catches config drift", flush=True)


def firmware_build_inputs(root: Path) -> list[Path]:
    """Every file that feeds the ESP32-C3 firmware build (must never reference vendored FatFs)."""
    inputs: set[Path] = set()
    inputs.add(root / "platformio-rust-app.ini")
    for rel in rust_resource_inputs.native_sources(root):
        inputs.add(root / rel)

    # All firmware build scripts, SDK patcher, linker-script generator, and pin files.
    for tool_name in (
        "tools/firmware-build.py",
        "tools/rust-app-build.py",
        "tools/rust_app_link.py",
        "tools/rust_app_archive.py",
        "tools/daily_firmware.py",
        "tools/apply-freeink-patch.py",
        "tools/wifi-sections.py",
        "tools/crt_bundle.py",
        "tools/freeink_sdk_routes.py",
        "tools/freeink_sdk_provenance.py",
        "tools/freeink_source_pin.py",
        "tools/rust_resource_inputs.py",
    ):
        p = root / tool_name
        if p.is_file():
            inputs.add(p)

    # SDK patches applied by tools/apply-freeink-patch.py (invoked by tools/rust-app-build.py:72).
    patches_dir = root / "patches"
    if patches_dir.is_dir():
        for p in patches_dir.rglob("*"):
            if p.is_file():
                inputs.add(p)

    # Partition table & lockfile.
    for extra in ("rust/firmware/x3_existing_partitions.csv", "rust/Cargo.lock", "rust/Cargo.toml"):
        p = root / extra
        if p.is_file():
            inputs.add(p)

    # All firmware workspace crates (excluding host-only preview/probe crates and rust/tests/).
    workspace = tomllib.loads((root / "rust/Cargo.toml").read_text())
    for member in workspace["workspace"]["members"]:
        if member in ("host", "target-probe"):
            continue
        mdir = root / "rust" / member
        if not mdir.is_dir():
            continue
        for path in mdir.rglob("*"):
            if not path.is_file() or "target" in path.parts:
                continue
            if path.suffix in (".rs", ".c", ".cpp", ".cc", ".h", ".hpp", ".toml", ".ld", ".csv"):
                inputs.add(path)

    # FreeInk SDK library sources referenced by platformio-rust-app.ini lib_deps.
    sdk_libs = root / "vendor/freeink-sdk/libs"
    if sdk_libs.is_dir():
        for path in sdk_libs.rglob("*"):
            if path.is_file() and path.suffix in (".c", ".cpp", ".cc", ".h", ".hpp", ".json"):
                inputs.add(path)

    return sorted(inputs)


def find_forbidden_firmware_references(paths: list[Path], overrides: dict[Path, str] | None = None) -> list[str]:
    overrides = overrides or {}
    hits = []
    for path in paths:
        text = overrides[path] if path in overrides else path.read_text(errors="ignore")
        if FORBIDDEN_FIRMWARE_REFS.search(text):
            hits.append(path.relative_to(ROOT).as_posix() if path.is_relative_to(ROOT) else str(path))
    return hits


def verify_firmware_isolation(run_controls: bool) -> None:
    inputs = firmware_build_inputs(ROOT)
    assert len(inputs) > 100, f"Unexpectedly few firmware inputs: {len(inputs)}"
    assert (ROOT / "patches/freeink-regional-gray.patch") in inputs, "SDK patch missing from isolation scan"
    assert (ROOT / "tools/apply-freeink-patch.py") in inputs, "apply-freeink-patch.py missing from isolation scan"
    hits = find_forbidden_firmware_references(inputs)
    assert hits == [], f"Firmware build inputs must never reference host FatFs harness: {hits}"
    print(f"PASS firmware isolation: {len(inputs)} firmware build inputs (including SDK patches & libs) free of vendored FatFs references", flush=True)

    if run_controls:
        samples = [
            ("platformio.ini", ROOT / "platformio-rust-app.ini",
             (ROOT / "platformio-rust-app.ini").read_text() + "\n+<rust/tests/fat_harness/vendor/fatfs/ff.c>\n"),
            ("native C source", ROOT / "rust/salamander/native_io/native/native_io.c",
             '#include "../../../tests/fat_harness/vendor/fatfs/ff.h"\n'),
            ("Cargo.toml", ROOT / "rust/Cargo.toml",
             (ROOT / "rust/Cargo.toml").read_text() + '\n# rust/tests/fat_harness\n'),
            ("firmware Rust source", ROOT / "rust/firmware/lib.rs",
             '// rust/tests/fat_harness/vendor/fatfs\n'),
            ("SDK patch", ROOT / "patches/freeink-regional-gray.patch",
             '+ #include "rust/tests/fat_harness/vendor/fatfs/ff.h"\n'),
            ("apply-freeink-patch.py", ROOT / "tools/apply-freeink-patch.py",
             '# rust/tests/fat_harness\n'),
        ]
        for label, target, text in samples:
            caught = find_forbidden_firmware_references(inputs, {target: text})
            assert caught == [target.relative_to(ROOT).as_posix()], (label, caught)
        print("PASS negative control: firmware isolation catches references in ini, C, Cargo.toml, Rust, SDK patch, and patcher", flush=True)


def build_harness_binary() -> tuple[Path, list[Path]]:
    stage = owned_directory(ROOT, BUILD, create=True)
    env = compiler_environment(ROOT)
    includes = ["-I", str(COMPAT_DIR), "-I", str(VENDOR_FATFS), "-I", str(HARNESS_DIR)]
    objects: list[Path] = []

    for name in VENDOR_SOURCES:
        src = VENDOR_FATFS / name
        obj = owned_file(ROOT, stage / (Path(name).stem + ".o"))
        subprocess.run(
            [host.C_COMPILER, "--no-default-config", "-std=c99", *host.SANITIZERS, *includes,
             "-c", str(src), "-o", str(obj)],
            check=True, cwd=ROOT, env=env,
        )
        objects.append(obj)

    for name in HARNESS_SOURCES:
        src = HARNESS_DIR / name
        obj = owned_file(ROOT, stage / (Path(name).stem + ".o"))
        subprocess.run(
            [host.C_COMPILER, "--no-default-config", "-std=c99",
             "-Wall", "-Wextra", "-Werror", "-pedantic",
             *host.SANITIZERS, *includes,
             "-c", str(src), "-o", str(obj)],
            check=True, cwd=ROOT, env=env,
        )
        objects.append(obj)

    binary = owned_file(ROOT, stage / "fat-sector-harness")
    subprocess.run(
        [host.C_COMPILER, "--no-default-config", *host.SANITIZERS, *map(str, objects), "-o", str(binary)],
        check=True, cwd=ROOT, env=env,
    )
    return binary, objects


PRODUCTION_DISK_WRAPS = ["-Wl,--wrap=ff_disk_read", "-Wl,--wrap=ff_disk_write", "-Wl,--wrap=ff_disk_ioctl"]


def build_production_harness(objects: list[Path], env: dict[str, str]) -> tuple[Path, Path]:
    stage = owned_directory(ROOT, BUILD, create=True)
    target = stage / "rust"
    rust = verify_toolchain(ROOT)
    rust_env = build_environment(ROOT, rust, {})
    rust_env["RUSTFLAGS"] = "-Dwarnings"
    subprocess.run(
        [str(rust / "cargo"), "build", "--offline", "--locked", "--release",
         "--manifest-path", "rust/Cargo.toml", "--target-dir", str(target),
         "-p", "newt-core", "-p", "newt-native-io"],
        check=True, cwd=ROOT, env=rust_env,
    )
    compiled = target / "release"
    transfer = owned_file(ROOT, stage / "libadd_books_port.a")
    subprocess.run(
        [str(rust / "rustc"), "--edition=2024", "--crate-type=staticlib", "-Copt-level=2", "-Cpanic=abort", "-Clto=fat",
         "-L", f"dependency={compiled / 'deps'}",
         "--extern", f"newt_core={compiled / 'libnewt_core.rlib'}",
         "--extern", f"newt_native_io={compiled / 'libnewt_native_io.rlib'}",
         str(HARNESS_DIR / "add_books_port.rs"), "-o", str(transfer)],
        check=True, cwd=ROOT, env=rust_env,
    )
    compiler = [host.C_COMPILER, "--no-default-config", *host.SANITIZERS]
    flags = ["-std=c99", "-Wall", "-Wextra", "-Werror", "-pedantic",
             "-I", str(COMPAT_DIR), "-I", str(VENDOR_FATFS), "-I", str(HARNESS_DIR)]
    crypto = host.crypto_flags()
    port = owned_file(ROOT, stage / "add_books_port.o")
    main = owned_file(ROOT, stage / "production_main.o")
    subprocess.run([*compiler, *flags, *crypto[:2], "-c", str(HARNESS_DIR / "add_books_port.c"),
                    "-o", str(port)], check=True, cwd=ROOT, env=env)
    subprocess.run([*compiler, *flags, "-DPRODUCTION_ADD_BOOKS", "-c",
                    str(HARNESS_DIR / "harness_main.c"), "-o", str(main)],
                   check=True, cwd=ROOT, env=env)
    binary = owned_file(ROOT, stage / "add-books-fat-sector")
    common = [str(obj) for obj in objects if obj.name != "harness_main.o"]
    subprocess.run([*compiler, *common, str(main), str(port), str(transfer), *crypto,
                    *PRODUCTION_DISK_WRAPS, "-lm", "-o", str(binary)], check=True, cwd=ROOT, env=env)
    return binary, transfer


def production_control(objects: list[Path], env: dict[str, str], transfer: Path, name: str,
                       anchor: str, replacement: str, checks: str, expected: str) -> None:
    stage = transfer.parent
    source = ROOT / "rust/salamander/native_io/native/add_books_fat.c"
    original = source.read_text()
    assert original.count(anchor) == 1
    bad_source = owned_file(ROOT, stage / f"{name}.c")
    bad_source.write_text(original.replace(anchor, replacement))
    compiler = [host.C_COMPILER, "--no-default-config", *host.SANITIZERS]
    crypto = host.crypto_flags()
    port = owned_file(ROOT, stage / f"{name}.o")
    subprocess.run([*compiler, "-std=c99", "-I", str(COMPAT_DIR), "-I", str(VENDOR_FATFS),
                    *crypto[:2], f'-DADD_BOOKS_FAT_SOURCE="{bad_source}"', "-c",
                    str(HARNESS_DIR / "add_books_port.c"), "-o", str(port)],
                   check=True, cwd=ROOT, env=env)
    binary = owned_file(ROOT, stage / name)
    common = [str(obj) for obj in objects if obj.name != "harness_main.o"]
    subprocess.run([*compiler, *common, str(stage / "production_main.o"), str(port), str(transfer), *crypto,
                    *PRODUCTION_DISK_WRAPS, "-lm", "-o", str(binary)], check=True, cwd=ROOT, env=env)
    control = subprocess.run([str(binary), checks], cwd=ROOT, env=env, capture_output=True, text=True)
    assert control.returncode == 1 and expected in control.stdout + control.stderr, control
    print(f"PASS production mutation {name}: {expected}", flush=True)


def production_core_control(objects: list[Path], env: dict[str, str], transfer: Path, name: str,
                            anchor: str, replacement: str, checks: str, expected: str) -> None:
    stage = transfer.parent
    mut_dir = stage / f"mut-{name}"
    if mut_dir.exists():
        shutil.rmtree(mut_dir)
    shutil.copytree(ROOT / "rust/core/src", mut_dir)
    target_rs = mut_dir / "add_books.rs"
    original = target_rs.read_text()
    assert original.count(anchor) == 1
    target_rs.write_text(original.replace(anchor, replacement))
    rust = verify_toolchain(ROOT)
    rust_env = build_environment(ROOT, rust, {})
    compiled = stage / "rust/release"
    mut_core = owned_file(ROOT, stage / f"libnewt_core_{name}.rlib")
    mut_transfer = owned_file(ROOT, stage / f"libadd_books_port_{name}.a")
    salamander_dev = next((compiled / "deps").glob("libsalamander_device-*.rlib"))
    subprocess.run(
        [str(rust / "rustc"), "--edition=2024", "--crate-name=newt_core", "--crate-type=rlib",
         "-Copt-level=2", "-Cpanic=abort", "-L", f"dependency={compiled / 'deps'}",
         "--extern", f"salamander_device={salamander_dev}",
         str(mut_dir / "lib.rs"), "-o", str(mut_core)],
        check=True, cwd=ROOT, env=rust_env,
    )
    mut_io_src = owned_file(ROOT, stage / f"mut_io_{name}.rs")
    mut_io_src.write_text(f'#[path = "{ROOT / "rust/salamander/native_io/add_books.rs"}"] pub mod add_books;\n')
    mut_io = owned_file(ROOT, stage / f"libnewt_native_io_{name}.rlib")
    subprocess.run(
        [str(rust / "rustc"), "--edition=2024", "--crate-name=newt_native_io", "--crate-type=rlib",
         "-Copt-level=2", "-Cpanic=abort", "-L", f"dependency={compiled / 'deps'}",
         "--extern", f"newt_core={mut_core}",
         str(mut_io_src), "-o", str(mut_io)],
        check=True, cwd=ROOT, env=rust_env,
    )
    subprocess.run(
        [str(rust / "rustc"), "--edition=2024", "--crate-type=staticlib", "-Copt-level=2", "-Cpanic=abort", "-Clto=fat",
         "-L", f"dependency={compiled / 'deps'}",
         "--extern", f"newt_core={mut_core}",
         "--extern", f"newt_native_io={mut_io}",
         str(HARNESS_DIR / "add_books_port.rs"), "-o", str(mut_transfer)],
        check=True, cwd=ROOT, env=rust_env,
    )
    compiler = [host.C_COMPILER, "--no-default-config", *host.SANITIZERS]
    crypto = host.crypto_flags()
    binary = owned_file(ROOT, stage / f"core-{name}")
    common = [str(obj) for obj in objects if obj.name != "harness_main.o"]
    subprocess.run([*compiler, *common, str(stage / "production_main.o"), str(stage / "add_books_port.o"),
                    str(mut_transfer), *crypto, *PRODUCTION_DISK_WRAPS, "-lm", "-o", str(binary)],
                   check=True, cwd=ROOT, env=env)
    control = subprocess.run([str(binary), checks], cwd=ROOT, env=env, capture_output=True, text=True)
    assert control.returncode == 1 and expected in control.stdout + control.stderr, control
    print(f"PASS production core mutation {name}: {expected}", flush=True)


HUB_BUILD = BUILD / "hub"
HUB_MUTANTS = BUILD / "hub-mutants"
HUB_CRATES = ("newt_core", "newt_native_storage", "newt_native_io", "newt_hub_protocol")
HUB_HARNESS_OBJECTS = ("ff.o", "ffunicode.o", "ff_host_sys.o", "sector_disk.o", "cold_check.o", "seeds.o")
HUB_OWNERS = (".nhj", ".nhr", ".nhb", ".nhc", ".nhe")

# Each breaks one real owner in a scratch copy; the Hub matrix must fail for this reason.
HUB_MUTATIONS = (
    ("slot-in-place", "core/src/hub_slots.rs", "            slot: 1 - i,\n", "            slot: i,\n",
     "FAIL Hub FAT .nhr update: tear of write 0: wrong record"),
    ("journal-in-place", "core/src/durable.rs", "usize::from(selected == Some(0))", "selected.unwrap_or(0)",
     "FAIL Hub FAT .nhj update: tear of write 0: wrong record"),
    # A read that starts a short file again, as a write does.
    ("read-repairs-short-file", "native-storage/src/hub_file.rs",
     "        let mode = if readonly { Open::ReadNonblock } else { Open::ReadWrite };\n",
     "        if readonly && let Ok(fd) = self.open_file(Open::ReadWrite) {\n"
     "            let short = matches!(self.native.fstat(fd), Ok(info) if info.size < self.bytes() as i64);\n"
     "            let _ = short && self.zero(fd, &[0; SECTOR]);\n"
     "            let _ = self.native.close(fd);\n"
     "        }\n"
     "        let mode = if readonly { Open::ReadNonblock } else { Open::ReadWrite };\n",
     "FAIL Hub FAT .nhj create: cut before write 1: wrote during recovery"),
    # A slot read that fails looks damaged, so the other slot is chosen.
    ("failed-read-is-damage", "core/src/hub_slots.rs",
     "        if !file.read(slot * layout.sectors + i, sector) {\n            return None;\n",
     "        if !file.read(slot * layout.sectors + i, sector) {\n            return Some(None);\n",
     "FAIL Hub FAT .nhr create: failed read 3: a failed read decoded another record"),
)


def build_hub_port(rust_root: Path, target: Path, name: str) -> Path:
    """The Hub owners as one staticlib, from the crates under `rust_root`."""
    rust = verify_toolchain(ROOT)
    rust_env = build_environment(ROOT, rust, {})
    rust_env["RUSTFLAGS"] = "-Dwarnings"
    if rust_root == ROOT / "rust":
        manifest = hub_workspace.prepare(ROOT, target.parent, rust_env)
    else:
        manifest = hub_workspace.configure(ROOT, rust_root, rust_env)
    built = subprocess.run(
        [str(rust / "cargo"), "build", "--offline", "--locked", "--release", "--message-format=json",
         "--manifest-path", str(manifest), "--target-dir", str(target),
         "-p", "newt-native-io", "--features", "hub"],
        check=True, cwd=rust_root.parent, env=rust_env, stdout=subprocess.PIPE, text=True,
    )
    rlibs: dict[str, str] = {}
    for line in built.stdout.splitlines():
        message = json.loads(line)
        if message.get("reason") == "compiler-artifact" and message["target"]["name"] in HUB_CRATES:
            rlibs[message["target"]["name"]] = next(f for f in message["filenames"] if f.endswith(".rlib"))
    assert sorted(rlibs) == sorted(HUB_CRATES), rlibs
    port = owned_file(ROOT, target.parent / f"lib{name}.a")
    externs = [arg for crate, rlib in sorted(rlibs.items()) for arg in ("--extern", f"{crate}={rlib}")]
    subprocess.run(
        [str(rust / "rustc"), "--edition=2024", "--crate-type=staticlib", "-Copt-level=2", "-Cpanic=abort",
         "-Clto=fat", "-Dwarnings", "-L", f"dependency={target / 'release/deps'}", *externs,
         str(HARNESS_DIR / "hub_sector_port.rs"), "-o", str(port)],
        check=True, cwd=ROOT, env=rust_env,
    )
    return port


def link_hub_harness(objects: list[Path], env: dict[str, str], driver: Path, port: Path, name: str) -> Path:
    compiler = [host.C_COMPILER, "--no-default-config", *host.SANITIZERS]
    common = [str(obj) for obj in objects if obj.name in HUB_HARNESS_OBJECTS]
    assert len(common) == len(HUB_HARNESS_OBJECTS), common
    binary = owned_file(ROOT, port.parent / name)
    subprocess.run([*compiler, *common, str(driver), str(port), "-lm", "-o", str(binary)],
                   check=True, cwd=ROOT, env=env)
    return binary


def build_hub_harness(objects: list[Path], env: dict[str, str]) -> tuple[Path, Path]:
    """The Hub record owners' sector matrix, over the pinned Hub crate."""
    stage = owned_directory(ROOT, HUB_BUILD, create=True)
    driver = owned_file(ROOT, stage / "hub_sector.o")
    subprocess.run(
        [host.C_COMPILER, "--no-default-config", "-std=c99", "-Wall", "-Wextra", "-Werror", "-pedantic",
         *host.SANITIZERS, "-I", str(COMPAT_DIR), "-I", str(VENDOR_FATFS), "-I", str(HARNESS_DIR),
         "-c", str(HARNESS_DIR / "hub_sector.c"), "-o", str(driver)],
        check=True, cwd=ROOT, env=env,
    )
    port = build_hub_port(ROOT / "rust", stage / "rust", "hub_sector_port")
    return link_hub_harness(objects, env, driver, port, "hub-fat-sector"), driver


def run_hub_harness(binary: Path, env: dict[str, str], run_controls: bool) -> None:
    args = [str(binary), *(["--negative-controls"] if run_controls else [])]
    result = subprocess.run(args, cwd=ROOT, env=env, capture_output=True, text=True)
    print(result.stdout, end="", flush=True)
    if result.returncode != 0:
        print(result.stderr, file=sys.stderr, flush=True)
        raise SystemExit(f"hub-fat-sector exited with {result.returncode}")
    for owner in HUB_OWNERS:
        for write in ("create", "update"):
            assert f"PASS Hub FAT {owner} {write}: " in result.stdout, (owner, write)
            assert (f"PASS Hub FAT control {owner} {write}:" in result.stdout) == run_controls, (owner, write)
    assert ("PASS Hub FAT control: recovery unlink detected" in result.stdout) == run_controls


def run_hub_production_controls(objects: list[Path], env: dict[str, str], driver: Path) -> None:
    """Break a real owner in a scratch copy of rust/; the matrix must catch it."""
    tree = owned_directory(ROOT, HUB_MUTANTS, create=True)
    firmware = owned_directory(ROOT, tree / "worktrees/firmware", create=True)
    if (firmware / "rust").exists():
        shutil.rmtree(firmware / "rust")
    shutil.copytree(ROOT / "rust", firmware / "rust", ignore=shutil.ignore_patterns("target"))
    for name, path, anchor, replacement, expected in HUB_MUTATIONS:
        source = firmware / "rust" / path
        original = source.read_text()
        assert (ROOT / "rust" / path).read_text().count(anchor) == 1, (name, anchor)
        source.write_text(original.replace(anchor, replacement))
        try:
            port = build_hub_port(firmware / "rust", tree / "target", f"hub_{name.replace('-', '_')}")
        finally:
            source.write_text(original)
        binary = link_hub_harness(objects, env, driver, port, f"hub-{name}")
        result = subprocess.run([str(binary)], cwd=ROOT, env=env, capture_output=True, text=True)
        assert result.returncode == 1 and expected in result.stdout, (name, result.stdout[-2000:], result.stderr[-2000:])
        print(f"PASS Hub production mutation {name}: {expected}", flush=True)


def run_hub(objects: list[Path], env: dict[str, str], run_controls: bool) -> None:
    binary, driver = build_hub_harness(objects, env)
    run_hub_harness(binary, env, run_controls)
    if run_controls:
        run_hub_production_controls(objects, env, driver)


def run_source_negative_controls(objects: list[Path], env: dict[str, str]) -> None:
    """Prove every cold-checker bound (8 guards), H3 exact-shape guards (slot identity, EOC,
    both-FATs alias), Decision 33 classifier guards (window guard, non-dropped sector identity),
    AND all four transfer guards (staged read-back, staged mismatch, memcmp, sticky diskio error)
    fail when removed in source."""
    includes = ["-I", str(COMPAT_DIR), "-I", str(VENDOR_FATFS), "-I", str(HARNESS_DIR)]
    sources = {
        "cold_check.c": (HARNESS_DIR / "cold_check.c").read_text(),
        "ref_transfer.c": (HARNESS_DIR / "ref_transfer.c").read_text(),
        "harness_main.c": (HARNESS_DIR / "harness_main.c").read_text(),
    }

    cases = [
        (
            "cold_check.c",
            "payload_data_area_bound",
            [("return (uint64_t)file_size <= geom_data_area_bytes(geom);", "return true;")],
            "--control-data-area",
            "FAIL [bounds_regression/data_area_bound]:",
        ),
        (
            "cold_check.c",
            "payload_chain_bytes_bound",
            [("if ((uint64_t)file_size > chain_bytes)", "if (0)")],
            "--control-chain-bytes",
            "FAIL [bounds_regression/oversize_4m_vs_1k_chain]:",
        ),
        (
            "cold_check.c",
            "payload_cumulative_budget",
            [(
                "if (snap->total_payload_bytes > max_snap_bytes\n"
                "        || (uint64_t)file_size > (max_snap_bytes - snap->total_payload_bytes))",
                "if (0)",
            )],
            "--control-cum-budget",
            "FAIL [bounds_regression/cumulative_budget]:",
        ),
        (
            "cold_check.c",
            "dir_cycle_visited_bitmap",
            [
                ("if (bitmap_test(ctx->visited_dir_bitmap, max_clst, start_cluster))", "if (0)"),
                ("if (bitmap_test(ctx->visited_dir_bitmap, max_clst, chain[ci]))", "if (0)"),
            ],
            "--control-dir-cycle",
            "FAIL [bounds_regression/dir_cycle]:",
        ),
        (
            "cold_check.c",
            "entry_cap_4097",
            [("if (post.entry_cap_exceeded)", "if (0)")],
            "--control-entry-cap",
            "FAIL [bounds_regression/entry_cap_4097]:",
        ),
        (
            "cold_check.c",
            "chain_cycle_bitmap",
            [("if (bitmap_test(seen_bm, max_clst, next))", "if (0)")],
            "--control-chain-cycle",
            "FAIL [bounds_regression/long_chain]:",
        ),
        (
            "cold_check.c",
            "chain_pool_sharing",
            [("if (cached >= 0)", "if (0)")],
            "--control-chain-share",
            "FAIL [bounds_regression/shared_chain]:",
        ),
        (
            "cold_check.c",
            "chain_work_cap",
            [("ctx.max_chain_steps = (uint64_t)snap->geom.cluster_count * 2u;", "ctx.max_chain_steps = 10000000u;")],
            "--control-chain-work",
            "FAIL [bounds_regression/chain_work_cap]:",
        ),
        (
            "cold_check.c",
            "h3_alias_slot_check_removed",
            [("if (e->sfn.lba != ow->sfn_lba || e->sfn.offset != ow->sfn_offset) return false;", "if (0) return false;")],
            "--control-h3-alias",
            "FAIL [h3_control/disk/sfn_offset]:",
        ),
        (
            "cold_check.c",
            "h3_alias_eoc_check_removed",
            [("if (!fat_is_eoc(geom, sf2))", "if (0)")],
            "--control-h3-alias",
            "FAIL [h3_control/onward_free_252]: unexpectedly passed",
        ),
        (
            "cold_check.c",
            "h3_alias_both_fats_check_removed",
            [(
                "if (fat_read_entry(disk, geom, fi, alias->owner_a.tail_cluster) != shared\n"
                "            || fat_read_entry(disk, geom, fi, alias->owner_b.tail_cluster) != shared)",
                "if (0)",
            )],
            "--control-h3-alias",
            "FAIL [h3_control/split_fat_non_alias]:",
        ),
        (
            "harness_main.c",
            "d33_window_guard_removed",
            [("if (drop_idx >= book1_wlog_end) return false;", "if (0) return false;")],
            "--control-d33",
            "FAIL [d33_control/window_guard]:",
        ),
        (
            "harness_main.c",
            "d33_sector_identity_removed",
            [(
                "if (!verify_non_dropped_sectors_identical(disk, expected_no_drop, drop_lba, probe_log,\n"
                "                                              &after_book1->geom, book1_entry, drop_cls))",
                "if (0)",
            )],
            "--control-d33",
            "FAIL [d33_control/post_next_alloc_payload_flip]:",
        ),
        (
            "ref_transfer.c",
            "transfer_staged_readback_removed",
            [("if (spec->mutation != MUT_SKIP_STAGED_READBACK)", "if (0)")],
            "--control-transfer",
            "FAIL [transfer_control/add]: out=added audit=w5_without_staged_readback",
        ),
        (
            "ref_transfer.c",
            "transfer_staged_mismatch_ignored",
            [("if (stage_cmp != 1) return FH_OUTCOME_NOT_CONFIRMED;",
              "if (stage_cmp < 0) return FH_OUTCOME_NOT_CONFIRMED;")],
            "--control-transfer",
            "FAIL [transfer_control/staged_mismatch]: out=added renames=1 audit=w5_after_staged_readback_mismatch",
        ),
        (
            "ref_transfer.c",
            "transfer_compare_memcmp_removed",
            [("if (!skip_memcmp_mutant && memcmp(buf, payload + off, br) != 0)", "if (0)")],
            "--control-transfer",
            "FAIL [transfer_control/eq_compare]: out=already_on_newt audit=false_already_on_newt",
        ),
        (
            "ref_transfer.c",
            "transfer_sticky_disk_err_ignored",
            [(
                "if (sector_disk_had_write_or_sync_error(sector_disk_active())) return FH_OUTCOME_NOT_CONFIRMED;",
                "if (0) return FH_OUTCOME_NOT_CONFIRMED;",
            ), (
                "if (sector_disk_had_write_or_sync_error(sector_disk_active())) return FH_OUTCOME_NOT_CONFIRMED;",
                "if (0) return FH_OUTCOME_NOT_CONFIRMED;",
            )],
            "--control-transfer",
            "FAIL [transfer_control/disk_fat2_error]: out=added audit=added_after_disk_write_or_sync_error",
        ),
    ]

    with tempfile.TemporaryDirectory(dir=BUILD) as tmp:
        tmp_path = Path(tmp)
        for src_name, label, replacements, flag, expected_fail in cases:
            mutated = sources[src_name]
            for old, new in replacements:
                assert old in mutated, f"Missing target for source negative control {label}: {old}"
                mutated = mutated.replace(old, new, 1)
            obj_name = Path(src_name).stem + ".o"
            other_objs = [o for o in objects if o.name != obj_name]
            mut_c = tmp_path / f"{Path(src_name).stem}_{label}.c"
            mut_o = tmp_path / f"{Path(src_name).stem}_{label}.o"
            mut_bin = tmp_path / f"harness_{label}"
            mut_c.write_text(mutated)
            subprocess.run(
                [host.C_COMPILER, "--no-default-config", "-std=c99",
                 "-Wno-unused-variable", "-Wno-unused-function",
                 *host.SANITIZERS, *includes,
                 "-c", str(mut_c), "-o", str(mut_o)],
                check=True, cwd=ROOT, env=env,
            )
            subprocess.run(
                [host.C_COMPILER, "--no-default-config", *host.SANITIZERS,
                 *map(str, other_objs), str(mut_o), "-o", str(mut_bin)],
                check=True, cwd=ROOT, env=env,
            )
            res = subprocess.run([str(mut_bin), flag], cwd=ROOT, env=env, capture_output=True, text=True)
            assert res.returncode != 0, f"Source negative control [{label}] unexpectedly passed!\n{res.stdout}"
            assert expected_fail in res.stderr, (
                f"Source negative control [{label}] failed for unexpected reason:\n{res.stderr}"
            )
            print(f"PASS negative control [source/{label}]: removing guard caught by regression", flush=True)


def main() -> None:
    cli = set(sys.argv[1:])
    run_controls = negative_controls(__file__) or "--negative-controls" in cli
    bounds_only = "--bounds-only" in cli
    matrix_only = "--matrix-only" in cli
    mutations_only = "--mutations-only" in cli
    hub_only = "--hub-only" in cli

    verify_vendored_fatfs_pins(run_controls)
    verify_firmware_isolation(run_controls)

    binary, objects = build_harness_binary()
    env = compiler_environment(ROOT)

    if hub_only:
        run_hub(objects, env, run_controls)
        return

    if "--production" in cli:
        production, transfer = build_production_harness(objects, env)
        subprocess.run([str(production), "--production-fault-close-checks"], check=True, cwd=ROOT, env=env)
        subprocess.run([str(production), "--production-moved-book-sweep"], check=True, cwd=ROOT, env=env)
        subprocess.run([str(production), "--matrix"], check=True, cwd=ROOT, env=env)
        if run_controls:
            stat = "    FRESULT result = ADD_BOOKS_FAT_CALL(stat)(path, &info);"
            production_control(objects, env, transfer, "ignore-integrity",
                               stat, stat + "\n    if (result == FR_INT_ERR) return CARD_MISSING;",
                               "--production-read-checks", "FAIL production self-healing")
            production_control(objects, env, transfer, "skip-disk-retry",
                               "enum { NEWT_SD_DISK_RETRIES = 3 };",
                               "enum { NEWT_SD_DISK_RETRIES = 0 };",
                               "--production-read-checks", "FAIL production self-healing")
            production_control(objects, env, transfer, "ignore-fat2-disk-err",
                               "        if (result != RES_OK) op_disk_failed = true;\n    }\n    return result;\n}\n\nDRESULT __wrap_ff_disk_ioctl",
                               "    }\n    return result;\n}\n\nDRESULT __wrap_ff_disk_ioctl",
                               "--production-read-checks", "FAIL production self-healing")
            production_core_control(objects, env, transfer, "unlink-shared-stage",
                                    "if chainless_empty {",
                                    "if chainless_empty || opened.first_cluster.is_some() {",
                                    "--production-moved-book-sweep",
                                    "FAT chain or payload changed (reused head=1)")
            production_core_control(objects, env, transfer, "unlink-allocated-empty",
                                    "opened.bytes == 0 && opened.first_cluster.is_none()",
                                    "opened.bytes == 0",
                                    "--production-read-checks", "step=sweep_empty_chainless_only")
            production_core_control(objects, env, transfer, "ignore-admission-cleanup-fault",
                                    "        card.remove_stage(stage)?;\n        return outcome;",
                                    "        let _ = card.remove_stage(stage);\n        return outcome;",
                                    "--production-read-checks", "step=admission_cleanup_fault")
        return

    args = [str(binary)]
    if bounds_only:
        args.append("--bounds-regression")
    elif matrix_only:
        args.extend(["--bounds-regression", "--matrix"])
    elif mutations_only:
        args.append("--mutations")
    else:
        args.extend(["--bounds-regression", "--matrix"])
        if run_controls:
            args.append("--mutations")

    with tempfile.TemporaryDirectory(dir=BUILD) as tmp:
        if not bounds_only and not mutations_only:
            img_path = Path(tmp) / "roundtrip.img"
            args.extend(["--file-backed", str(img_path)])
        ru_before = resource.getrusage(resource.RUSAGE_CHILDREN)
        result = subprocess.run(args, cwd=ROOT, env=env, capture_output=True, text=True)
        ru_after = resource.getrusage(resource.RUSAGE_CHILDREN)

    cpu_s = (ru_after.ru_utime - ru_before.ru_utime) + (ru_after.ru_stime - ru_before.ru_stime)
    if result.stdout:
        print(result.stdout, end="", flush=True)
    if result.returncode != 0:
        if result.stderr:
            print(result.stderr, file=sys.stderr, flush=True)
        raise SystemExit(f"fat-sector-harness exited with {result.returncode}")

    if not mutations_only:
        for marker in EXPECTED_BOUNDS:
            assert marker in result.stdout, f"Missing expected bounds regression: {marker}"
    if not bounds_only and not mutations_only:
        assert "PASS matrix:" in result.stdout, result.stdout
        assert "KNOWN_OPEN [h3/torn_fat_dir_alloc]:" in result.stdout, result.stdout
        assert "PASS staged_readback_mismatch:" in result.stdout, result.stdout
        assert "PASS stat_zero_writes [" in result.stdout, result.stdout
        assert "PASS cross_window_reorder [" in result.stdout, result.stdout
        assert "PASS cross_window_summary:" in result.stdout, result.stdout
        assert "RECORDED [decision33/lost_fat_alloc]:" in result.stdout, result.stdout
        assert "PASS file-backed image save/load round-trip" in result.stdout, result.stdout
    if (run_controls and not matrix_only and not bounds_only) or mutations_only:
        assert "PASS mutations: all 16 v5 negative controls and 16 cold-checker controls caught" in result.stdout, result.stdout
        for marker in EXPECTED_MUTATIONS:
            assert marker in result.stdout, f"Missing expected mutation result: {marker}"
    if run_controls and not matrix_only:
        run_source_negative_controls(objects, env)

    print(f"PASS fat_sector_harness_test.py (child CPU {cpu_s:.2f}s, controls={run_controls})", flush=True)


if __name__ == "__main__":
    main()
