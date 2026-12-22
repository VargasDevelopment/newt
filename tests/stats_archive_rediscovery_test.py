#!/usr/bin/env python3
"""Monthly archive rediscovery on the X3 firmware preview: missing or corrupt
newt-stats.nrs rebuilds from intact smYYYYMM.nrs archives across a cold boot,
preserves corrupt archives untouched, fails closed on newer-version archives,
and rolls over without double-counting."""
from pathlib import Path
import argparse
import shutil
import struct
import sys

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / "tools"), str(ROOT / "tests")]
import host_common
import preview_driver
import rust_preview
from preview_driver import BACK, CONFIRM, LEFT, RIGHT, SCREENS, WAIT_MINUTE
from preview_reader_wake_support import durable_slot

STATS = "card/Newt/Stats"
LEDGER = f"{STATS}/newt-stats.nrs"


def fnv1a(data: bytes) -> int:
    value = 2166136261
    for byte in data:
        value = ((value ^ byte) * 16777619) & 0xFFFFFFFF
    return value


def cold_boot(firmware, world, keys, *, clock=(2026, 3, 15, 14, 0), conf=None):
    preview_driver.fresh(world)
    (world / "retained.bin").unlink(missing_ok=True)
    preview_driver.set_clock(world, False, clock)
    preview_driver.write_conf(world, {"script.next-press-ms": 4000, **(conf or {})})
    _, serial = rust_preview.run(firmware, world, keys)
    return (world / "frame.pbm").read_bytes(), serial


def seed_three_months(firmware, world):
    """Produce real firmware-written sm202601.nrs and sm202602.nrs archives."""
    preview_driver.world(firmware, world, preview_driver.parse(["--library-fixture", "healthy"]))
    for month_idx in range(3):
        preview_driver.fresh(world)
        preview_driver.set_clock(world, False, (2026, month_idx + 1, 10, 12, 30))
        turn = RIGHT if month_idx % 2 == 0 else LEFT
        rust_preview.run(firmware, world, (CONFIRM, CONFIRM, WAIT_MINUTE, turn, WAIT_MINUTE, BACK))
    months = sorted(p.name for p in (world / STATS).glob("sm*.nrs"))
    assert months == ["sm202601.nrs", "sm202602.nrs"], f"unexpected archives: {months}"


def newest_payload(path: Path, magic: bytes) -> bytes:
    """Return the highest-generation intact payload across both A/B slots and copies."""
    data, at = durable_slot(path, magic)
    length = struct.unpack_from("<I", data, at + 12)[0]
    return bytes(data[at + 20 : at + 20 + length])


def bump_month_version_to_v2(path: Path):
    """Bump each sealed NWTM record's version to 2 using preview_driver.reseal_records."""
    def bump(record: bytearray):
        length = struct.unpack_from("<I", record, 12)[0]
        if length != 104 or record[20:24] != b"NWTM":
            return
        payload = bytearray(record[20 : 20 + length])
        struct.pack_into("<I", payload, 4, 2)  # version = 2 (Unsupported)
        struct.pack_into("<I", payload, length - 4, fnv1a(bytes(payload[:-4])))
        record[20 : 20 + length] = payload

    preview_driver.reseal_records(path, bump)


def check_missing_and_rollover(firmware, base_world):
    """Missing NWTS rebuilds from sm*.nrs, survives cold boot, and rolls over cleanly."""
    with host_common.native_fixture_root() as scratch:
        recovered = scratch / "recovered"
        empty = scratch / "empty"
        shutil.copytree(base_world, recovered)
        shutil.copytree(base_world, empty)

        # Control world with both ledger and sm*.nrs removed (undated seed).
        (empty / LEDGER).unlink()
        for sm in (empty / STATS).glob("sm*.nrs"):
            sm.unlink()
        _, serial = cold_boot(firmware, empty, (WAIT_MINUTE,))
        assert "STATS kind=seed result=done" in serial, serial
        undated_frame, _ = cold_boot(firmware, empty, SCREENS["stats"])

        # Recovery world: only newt-stats.nrs removed; sm202601 & sm202602 intact.
        (recovered / LEDGER).unlink()
        _, serial = cold_boot(firmware, recovered, (WAIT_MINUTE,))
        assert "STATS kind=seed result=done" in serial, serial
        assert (recovered / LEDGER).is_file(), "seed_stats did not rebuild newt-stats.nrs"

        # Cold boot reads rebuilt NWTS directly from SD and renders dated history.
        recovered_frame, _ = cold_boot(firmware, recovered, SCREENS["stats"])
        assert recovered_frame != undated_frame, (
            "Stats after archive rediscovery matched undated fallback (sm*.nrs not recovered)"
        )
        # Rebuilt ledger must record oldest=2026-01 (24312) and newest=2026-02 (24313).
        ledger_before = newest_payload(recovered / LEDGER, b"NWTS")
        oldest, newest, total_sec = struct.unpack_from("<HHI", ledger_before, 12)
        active_month = struct.unpack_from("<H", ledger_before, 30)[0]
        assert (oldest, newest, active_month) == (24312, 24313, 24313), (oldest, newest, active_month)

        # Rollover in a later month (2026-03 > newest) must not double-count.
        feb_before = newest_payload(recovered / STATS / "sm202602.nrs", b"NWTM")
        feb_sec = sum(struct.unpack_from("<4I", feb_before, 20))
        cold_boot(
            firmware,
            recovered,
            (CONFIRM, CONFIRM, WAIT_MINUTE, RIGHT, WAIT_MINUTE, BACK),
            clock=(2026, 3, 20, 14, 0),
        )
        feb_after = newest_payload(recovered / STATS / "sm202602.nrs", b"NWTM")
        assert sum(struct.unpack_from("<4I", feb_after, 20)) == feb_sec, "rollover double-counted sm202602"
        # Ledger active month rolled forward to 2026-03 (24314) while preserving oldest=2026-01.
        ledger_after = newest_payload(recovered / LEDGER, b"NWTS")
        o2, n2, total_after = struct.unpack_from("<HHI", ledger_after, 12)
        m2 = struct.unpack_from("<H", ledger_after, 30)[0]
        assert (o2, n2, m2) == (24312, 24314, 24314), (o2, n2, m2)
        assert total_sec < total_after < total_sec + 300, (total_sec, total_after)


def check_corrupt_ledger_and_corrupt_archive(firmware, base_world):
    """Both-slot-corrupt NWTS is set aside as .bad and rebuilt; corrupt sm*.nrs stays untouched."""
    with host_common.native_fixture_root() as scratch:
        world = scratch / "corrupt"
        shutil.copytree(base_world, world)
        (world / LEDGER).write_bytes(b"\xee" * 4096)
        corrupt_sm = world / STATS / "sm202603.nrs"
        corrupt_bytes = b"\xaa" * 4096
        corrupt_sm.write_bytes(corrupt_bytes)

        _, serial = cold_boot(firmware, world, (WAIT_MINUTE,))
        assert "STATS kind=seed result=done" in serial, serial
        bads = list((world / STATS).glob("newt-stats.nrs.*.bad"))
        assert len(bads) == 1 and bads[0].read_bytes() == b"\xee" * 4096, bads
        assert corrupt_sm.read_bytes() == corrupt_bytes, "corrupt sm*.nrs was modified (Fault Rule)"
        payload = newest_payload(world / LEDGER, b"NWTS")
        oldest, newest = struct.unpack_from("<HH", payload, 12)
        assert (oldest, newest) == (24312, 24313), (oldest, newest)


def check_unsupported_archive_fails_closed(firmware, base_world):
    """A newer-version sm*.nrs aborts recovery with Unsupported and writes no NWTS."""
    with host_common.native_fixture_root() as scratch:
        world = scratch / "unsupported"
        shutil.copytree(base_world, world)
        (world / LEDGER).unlink()
        bump_month_version_to_v2(world / STATS / "sm202602.nrs")

        _, serial = cold_boot(firmware, world, (WAIT_MINUTE,))
        assert "STATS kind=seed result=unsupported" in serial, (
            f"expected result=unsupported, got: {serial}"
        )
        assert not (world / LEDGER).exists(), "Unsupported sm*.nrs still wrote newt-stats.nrs"


def expect_failure(name, fn, expected):
    try:
        fn()
    except AssertionError as error:
        assert expected in str(error), (name, error)
    else:
        raise AssertionError(f"{name} negative control survived")
    print(f"PASS stats archive rediscovery negative control: {name}", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("preview", nargs="?", help="the gate's newt-preview build folder")
    parser.add_argument("--negative-controls", action="store_true")
    args = parser.parse_args()
    firmware = rust_preview.FIRMWARE if args.preview else rust_preview.build()
    with host_common.native_fixture_root() as base_root:
        base_world = base_root / "seed"
        base_world.mkdir()
        seed_three_months(firmware, base_world)
        check_missing_and_rollover(firmware, base_world)
        check_corrupt_ledger_and_corrupt_archive(firmware, base_world)
        check_unsupported_archive_fails_closed(firmware, base_world)
        print("PASS stats archive rediscovery: missing, corrupt, unsupported, rollover, cold boot", flush=True)
        if not args.negative_controls:
            return
        bypassed = rust_preview.control(
            [],
            optimize=False,
            dependencies=[(
                "core/src/reading_stats_service.rs",
                '    }) && (!recover_archives\n'
                '        || store.for_each_namespace_cancellable("sm", &mut check_cancel, &mut |s, n| {\n'
                '            scan.month(s, n)\n'
                '        }));',
                '    }) && (!recover_archives\n'
                '        || true\n'
                '        || store.for_each_namespace_cancellable("sm", &mut check_cancel, &mut |s, n| {\n'
                '            scan.month(s, n)\n'
                '        }));',
            )],
        )
        expect_failure(
            "sm archive rediscovery bypassed",
            lambda: check_missing_and_rollover(bypassed, base_world),
            "sm*.nrs not recovered",
        )
        ignore_unsupported = rust_preview.control(
            [],
            optimize=False,
            dependencies=[(
                "core/src/reading_stats_service.rs",
                "            StatsLoad::Unsupported => {\n                self.unsupported = true;\n                false\n            }",
                "            StatsLoad::Unsupported => {\n                self.unsupported = false;\n                true\n            }",
            )],
        )
        expect_failure(
            "unsupported sm archive ignored",
            lambda: check_unsupported_archive_fails_closed(ignore_unsupported, base_world),
            "result=unsupported",
        )


if __name__ == "__main__":
    main()
