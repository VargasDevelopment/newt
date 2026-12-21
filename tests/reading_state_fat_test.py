#!/usr/bin/env python3
"""Reading state and statistics over pinned FatFs: the real owners, through
native_io.c and the ESP vfs_fat mapping, judged at every sector cut, tear,
unsynced drop, reorder, recovery cut and live sync failure. The negative
controls break a durability rule in a copy of the owners and expect the matrix
to catch it.
"""
import argparse
from pathlib import Path
import resource
import shutil
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / "tools"), str(ROOT / "tests")]

from gate_tier import negative_controls
import host_common as host
from host_objects import compiler_environment
from native_output import owned_directory, owned_file
from rust_app_archive import build_environment, verify_toolchain

HARNESS = ROOT / "rust/tests/fat_harness"
BUILD = ROOT / ".build/reading-state-fat"
INCLUDES = ("-I", str(HARNESS / "compat"), "-I", str(HARNESS / "vendor/fatfs"), "-I", str(HARNESS))
STRICT = ("-Wall", "-Wextra", "-Werror", "-pedantic")
C_SOURCES = (  # (source, standard, warnings)
    (HARNESS / "vendor/fatfs/ff.c", "c99", ()),
    (HARNESS / "vendor/fatfs/ffunicode.c", "c99", ()),
    (HARNESS / "ff_host_sys.c", "c99", STRICT),
    (HARNESS / "sector_disk.c", "c99", STRICT),
    (HARNESS / "cold_check.c", "c99", STRICT),
    (HARNESS / "seeds.c", "c99", STRICT),
    (HARNESS / "reading_state_main.c", "c99", STRICT),
    # native_io.c needs C11 (_Static_assert).
    (HARNESS / "state_vfs.c", "c11", STRICT),
)
PACKAGES = ("newt-core", "newt-native-storage", "newt-native-io")

# (name, file, anchor, replacement, scenario, expected failure)
CONTROLS = (
    ("unprotected_checkpoint_slot", "core/src/progress_store.rs",
     "plan.target_slot = 1 - kept;", "plan.target_slot ^= 0 * kept; // protection ignored",
     "lagging_destination", "does not resolve"),
    ("ack_without_sync", "native-storage/src/reading_state.rs",
     "!self.put(io, copy_offset(index, target), &record)\n            || io.call(|n| n.sync(fd)).is_err()",
     "!self.put(io, copy_offset(index, target), &record)",
     "turn", "lost"),
    # Syncs but acknowledges past a failed one: only the sync-failure drops see it.
    ("sync_error_ignored", "native-storage/src/reading_state.rs",
     "!self.put(io, copy_offset(index, target), &record)\n            || io.call(|n| n.sync(fd)).is_err()",
     "!self.put(io, copy_offset(index, target), &record)\n            || { let _ = io.call(|n| n.sync(fd)); false }",
     "turn", "sync failure="),
    # Skips fsync on writes that follow a post-settle sync-failure recovery in
    # the same boot: only live drops in windows > sync see it.
    ("retry_without_sync", "native-storage/src/reading_state.rs",
     (
         ("facts.sync_failed = false;\n        if active.write(io, key, bytes) {",
          "if facts.sync_failed { facts.sync_failed = false; facts.next_nonce(); }\n"
          "        if facts.nonce != 0 { active.buffered = true; }\n"
          "        if active.write(io, key, bytes) {"),
         ("!self.put(io, copy_offset(index, target), &record)\n            || io.call(|n| n.sync(fd)).is_err()",
          "!self.put(io, copy_offset(index, target), &record)\n            || (!core::mem::take(&mut self.buffered) && io.call(|n| n.sync(fd)).is_err())"),
     ),
     None,
     "turn", "sync failure="),
    # Reports a failed progress save as verified: only the live cuts after
    # the failed sync see the progress it never wrote.
    ("failed_save_reported", "firmware/reader_checkpoint.rs",
     "                self.note_attempted(candidate.book, attempted);\n            }\n            self.observe(result);\n            return result;",
     "                self.note_attempted(candidate.book, attempted);\n            }\n            let mut result = result;\n"
     "            result.progress = Outcome::Verified;\n            self.observe(result);\n            return result;",
     "first_open", "sync failure="),
    # Reports a Reading destination it never wrote when the progress save fails.
    ("unwritten_destination_reported", "firmware/reader_checkpoint.rs",
     "            progress: Outcome::Unconfirmed,\n            destination: Outcome::Unchanged,\n        };\n        // Frozen",
     "            progress: Outcome::Unconfirmed,\n"
     "            destination: if commit_reading { Outcome::Verified } else { Outcome::Unchanged },\n        };\n        // Frozen",
     "first_open", "sync failure="),
    ("destination_before_progress", "firmware/reader_checkpoint.rs",
     "        let mut proposed = candidate;\n        let mut progress_store",
     "        if commit_reading {\n"
     "            let mut early = candidate;\n"
     "            early.sequence = self.acknowledged.map_or(1, |p| p.sequence.wrapping_add(1));\n"
     "            Self::store_destination(store, SleepResumeIntent::reading(&early, settings.packed(), false));\n"
     "        }\n"
     "        let mut proposed = candidate;\n        let mut progress_store",
     "turn", "does not resolve"),
    ("archive_rediscovery_bypassed", "core/src/reading_stats_service.rs",
     '    }) && (!recover_archives\n'
     '        || store.for_each_namespace_cancellable("sm", &mut check_cancel, &mut |s, n| {\n'
     '            scan.month(s, n)\n'
     '        }));',
     '    }) && (!recover_archives\n'
     '        || true\n'
     '        || store.for_each_namespace_cancellable("sm", &mut check_cancel, &mut |s, n| {\n'
     '            scan.month(s, n)\n'
     '        }));',
     "stats_corrupt_ledger_recovers_archive", "active month"),
)


def compile_objects(stage: Path, env: dict[str, str]) -> list[Path]:
    objects = []
    for source, standard, warnings in C_SOURCES:
        obj = owned_file(ROOT, stage / (source.stem + ".o"))
        subprocess.run([host.C_COMPILER, "--no-default-config", f"-std={standard}", *warnings,
                        *host.SANITIZERS, *INCLUDES, "-c", str(source), "-o", str(obj)],
                       check=True, cwd=ROOT, env=env)
        objects.append(obj)
    return objects


def build(rust: Path, rust_env: dict[str, str], workspace: Path, stage: Path,
          objects: list[Path], env: dict[str, str], name: str) -> Path:
    """Builds the owners from `workspace` and links them with the C matrix."""
    target = stage / "rust"
    subprocess.run([str(rust / "cargo"), "build", "--offline", "--locked", "--release", "--quiet",
                    "--manifest-path", str(workspace / "Cargo.toml"), "--target-dir", str(target),
                    *(flag for package in PACKAGES for flag in ("-p", package))],
                   check=True, cwd=ROOT, env=rust_env)
    compiled = target / "release"
    port = owned_file(ROOT, stage / f"lib{name}.a")
    subprocess.run([str(rust / "rustc"), "--edition=2024", "--crate-type=staticlib", "-Dwarnings",
                    "-Copt-level=2", "-Cpanic=abort", "-Clto=fat", "-L", f"dependency={compiled / 'deps'}",
                    *(flag for crate in ("newt_core", "newt_native_storage", "newt_native_io")
                      for flag in ("--extern", f"{crate}={compiled / f'lib{crate}.rlib'}")),
                    str(workspace / "tests/fat_harness/reading_state_port.rs"), "-o", str(port)],
                   check=True, cwd=ROOT, env=rust_env)
    binary = owned_file(ROOT, stage / name)
    subprocess.run([host.C_COMPILER, "--no-default-config", *host.SANITIZERS, *map(str, objects), str(port),
                    "-lm", "-o", str(binary)], check=True, cwd=ROOT, env=env)
    return binary


def run_controls(rust: Path, rust_env: dict[str, str], env: dict[str, str], stage: Path) -> None:
    objects = compile_objects(stage, env)
    workspace = stage / "workspace"
    if workspace.exists():
        shutil.rmtree(workspace)
    shutil.copytree(ROOT / "rust", workspace, ignore=shutil.ignore_patterns("target", "__pycache__"))
    for name, relative, anchor, replacement, scenario, expected in CONTROLS:
        source = workspace / relative
        original = source.read_text()
        edits = anchor if replacement is None else ((anchor, replacement),)
        mutated = original
        for old, new in edits:
            assert mutated.count(old) == 1, (name, old)
            mutated = mutated.replace(old, new)
        source.write_text(mutated)
        try:
            binary = build(rust, rust_env, workspace, stage, objects, env, f"control-{name}")
        finally:
            source.write_text(original)
        result = subprocess.run([str(binary), scenario], cwd=ROOT, env=env, capture_output=True, text=True)
        output = result.stdout + result.stderr
        assert result.returncode == 1 and expected in output, (name, result.returncode, output[-2000:])
        reason, fault = [line for line in output.splitlines() if line.startswith("FAIL reading-state")][:2]
        print(f"PASS negative control [{name}]: {fault.split(']: ', 1)[1]}: {reason.split(']: ', 1)[1]}",
              flush=True)


def run_matrix(rust: Path, rust_env: dict[str, str], env: dict[str, str], stage: Path) -> None:
    objects = compile_objects(stage, env)
    binary = build(rust, rust_env, ROOT / "rust", stage, objects, env, "reading-state-fat")

    before = resource.getrusage(resource.RUSAGE_CHILDREN)
    result = subprocess.run([str(binary)], cwd=ROOT, env=env, capture_output=True, text=True)
    after = resource.getrusage(resource.RUSAGE_CHILDREN)
    print(result.stdout, end="", flush=True)
    if result.returncode != 0:
        print(result.stderr, file=sys.stderr, flush=True)
        raise SystemExit(f"reading-state-fat exited with {result.returncode}")
    assert "PASS reading-state matrix:" in result.stdout, result.stdout

    cpu = (after.ru_utime - before.ru_utime) + (after.ru_stime - before.ru_stime)
    print(f"PASS reading_state_fat_test.py (matrix CPU {cpu:.1f}s)", flush=True)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    phase = parser.add_mutually_exclusive_group()
    phase.add_argument("--matrix-only", action="store_true", help="run the full FAT32/FAT16 matrix")
    phase.add_argument("--controls-only", action="store_true", help="run the compiled negative controls")
    phase.add_argument("--negative-controls", action="store_true", help="run both phases regardless of tier")
    args = parser.parse_args()

    env = compiler_environment(ROOT)
    rust = verify_toolchain(ROOT)
    rust_env = build_environment(ROOT, rust, {})
    rust_env["RUSTFLAGS"] = "-Dwarnings"
    if not args.controls_only:
        run_matrix(rust, rust_env, env, owned_directory(ROOT, BUILD / "matrix", create=True))
    if not args.matrix_only and (args.controls_only or args.negative_controls or negative_controls(__file__)):
        run_controls(rust, rust_env, env, owned_directory(ROOT, BUILD / "controls", create=True))


if __name__ == "__main__":
    main()
