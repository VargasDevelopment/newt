#!/usr/bin/env python3
"""The CrossPoint history import on the X3 firmware preview: it only reads the
CrossPoint folder, Stats keep what it added across a cold boot, and the same
log again writes nothing, and book details still load beside it."""
from pathlib import Path
import argparse
import hashlib
import shutil
import sys
import zlib

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
import host_common
import preview_driver
import rust_preview
from preview_driver import CONFIRM, SCREENS, SKIP_QUICK_START

RECORD = "card/Newt/Stats/newt-stats-cp.nrs"
LOG = "/newt-sd/.crosspoint/reading_sessions.jsonl"
# Native card calls that change a card; reads, stats and listings do not.
WRITES = {"card-write", "card-sync", "card-truncate", "card-rename", "card-unlink", "card-mkdir"}


def snapshot(folder):
    """Every name, byte, mode and timestamp under the CrossPoint folder."""
    rows = {".": folder.stat().st_mtime_ns}
    for path in sorted(folder.rglob("*")):
        info = path.stat()
        data = hashlib.sha256(path.read_bytes()).hexdigest() if path.is_file() else None
        rows[path.relative_to(folder).as_posix()] = (info.st_mtime_ns, info.st_mode, data)
    return rows


def play(firmware, world, keys, conf=None):
    """A cold boot that presses `keys`; its last frame and card trace."""
    preview_driver.fresh(world)
    (world / "retained.bin").unlink(missing_ok=True)
    (world / "card-trace.txt").unlink(missing_ok=True)
    preview_driver.write_conf(world, {"card.trace": "", "script.next-press-ms": 4000, **(conf or {})})
    rust_preview.run(firmware, world, keys)
    trace = world / "card-trace.txt"
    rows = [line.split(" ", 1) for line in trace.read_text().splitlines()] if trace.exists() else []
    return (world / "frame.pbm").read_bytes(), rows


def session(seconds):
    """One CrossPoint 2.1 log line, as the genuine fixture's, read for `seconds`."""
    return ('{"doc":"9d94cc209686df92bad6fdc0f3f312a9","start":1797585304,"secs":%d,"tz":0,'
            '"from":0,"to":1260,"title":"The Small Lantern","path":"/the-small-lantern.epub","clk":1}\n' % seconds)


def check(firmware, seconds, conf=None):
    """Import a log read for `seconds`; the Stats frame that shows it."""
    with host_common.native_fixture_root() as world:
        rust_preview.run(firmware, world, SKIP_QUICK_START)
        folder = world / "card/.crosspoint"
        folder.mkdir(parents=True)
        (folder / "reading_sessions.jsonl").write_text(session(seconds) + "torn")
        source = snapshot(folder)
        # At normal input speed Stats opens before Home can seed or import.
        early, _ = play(firmware, world, SCREENS["stats"], {"script.next-press-ms": 300})
        record = world / RECORD
        assert not record.exists(), "opening Stats ran the idle import"
        # Return to Home in the same boot, let it settle, and reopen Stats.
        traced = {"card.trace": "/newt-sd/.crosspoint", "card.trace.calls": "1", **(conf or {})}
        same_boot, rows = play(firmware, world, SCREENS["stats"] + [preview_driver.BACK, CONFIRM],
                               {**traced, "script.next-press-ms": 300, "script.next-press-default-at": 3})
        assert ["card-open", LOG] in rows, f"the import never opened the CrossPoint log: {rows}"
        written = [row for row in rows if row[0] in WRITES]
        assert not written and snapshot(folder) == source, \
            f"the import changed the CrossPoint folder: {written or 'bytes, names or times'}"
        assert record.exists(), "the import saved nothing"
        assert same_boot != early, "Stats did not include the CrossPoint history"
        log = folder / "reading_sessions.jsonl"
        log.rename(world / "removed-log")
        cold, _ = play(firmware, world, SCREENS["stats"])
        (world / "removed-log").rename(log)
        assert cold == same_boot, "a cold boot lost the CrossPoint history from Stats"
        # The same log again: the idle job must leave the record alone.
        saved = record.read_bytes()
        _, rows = play(firmware, world, [preview_driver.WAIT_MINUTE],
                       {"card.trace": "/newt-sd/Newt/Stats/newt-stats-cp", "card.trace.calls": "1"})
        written = [row for row in rows if row[0] in WRITES]
        assert not written and record.read_bytes() == saved, f"importing the same log again wrote {written}"
        return cold


def check_both(firmware, conf=None):
    # Stats show what was imported: two hours and five hours read look different.
    assert check(firmware, 7200, conf) != check(firmware, 18000, conf), "Stats did not include the CrossPoint history"


def pending_input(firmware):
    # A real Confirm from the input queue opens Books during the first read.
    # Back leaves Home quiet long enough to retry in the same boot.
    with host_common.native_fixture_root() as world:
        rust_preview.run(firmware, world, SKIP_QUICK_START)
        log = world / "card/.crosspoint/reading_sessions.jsonl"
        log.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(ROOT / "rust/tests/crosspoint-2.1/genuine-2.jsonl", log)
        preview_driver.write_conf(world, {"card.back": log.name, "card.button": CONFIRM})
        for keys, expected in (([], ["cancelled"]), ([preview_driver.BACK, preview_driver.WAIT_MINUTE], ["cancelled", "done"])):
            preview_driver.fresh(world)
            _, serial = rust_preview.run(firmware, world, keys)
            results = [line.split()[1] for line in serial.splitlines() if line.startswith("CROSSPOINT ")]
            assert results == ["result=" + value for value in expected], f"wrong idle retry: {results}"
            assert (world / RECORD).exists() == ("done" in expected)


def books_after_import(firmware):
    """Stats' book request after an import: the lookup binds to the same
    revision as the screen, so it answers and Books leaves the footer."""
    with host_common.native_fixture_root() as world:
        preview_driver.first_boots(firmware, world, [SKIP_QUICK_START])
        conf = preview_driver.library("healthy", world / "card")
        conf.update(preview_driver.seed_statistics(firmware, world, "ready"))
        preview_driver.write_conf(world, conf)
        folder = world / "card/.crosspoint"
        folder.mkdir(parents=True)
        shutil.copyfile(ROOT / "rust/tests/crosspoint-2.1" / "genuine-2.jsonl", folder / "reading_sessions.jsonl")
        play(firmware, world, [preview_driver.WAIT_MINUTE])
        assert (world / RECORD).exists(), "the import saved nothing"
        offered, _ = play(firmware, world, SCREENS["stats"])
        answered, _ = play(firmware, world, SCREENS["stats"] + [CONFIRM])
        # The footer's last 56 rows (66 bytes each) hold Books while a request
        # can still be made, as it can after a failed lookup.
        footer = 56 * 66
        assert answered[-footer:] != offered[-footer:], "book details failed beside the CrossPoint import"


def expect_failure(name, run, expected):
    try:
        run()
    except AssertionError as error:
        assert expected in str(error), (name, error)
    else:
        raise AssertionError(f"{name} negative control survived")
    print(f"PASS history import negative control: {name}")


def crossink_v2(firmware, conf=None):
    """Cold-boot real firmware over a mixed card, then remove both sources."""
    def slot(seconds, sequence):
        payload = bytearray(175)
        payload[0] = 4
        payload[5:9] = seconds.to_bytes(4, "little")
        payload[159:] = bytes(range(16))
        payload.extend(sequence.to_bytes(4, "little"))
        return payload + zlib.crc32(payload).to_bytes(4, "little")

    with host_common.native_fixture_root() as world:
        rust_preview.run(firmware, world, SKIP_QUICK_START)
        folder = world / "card/.crosspoint"
        backup = world / "card/.crossink-stats-backup"
        folder.mkdir(parents=True)
        backup.mkdir()
        (folder / "reading_sessions.jsonl").write_text(session(7200))
        (folder / "global_stats.bin").write_bytes(bytes([2]) + bytes(16))
        primary = "global_stats_crossink-123456789abc.bin"
        torn = slot(36000, 9)
        torn[-1] ^= 1
        (folder / primary).write_bytes(torn)
        (folder / (primary + ".bak")).write_bytes(slot(18000, 8))
        (folder / "global_stats_crossink-abcdefabcdef.bin").write_bytes(slot(9000, 42))
        (backup / "stats_123.bin").write_bytes(slot(42000, 99))
        before = snapshot(folder), snapshot(backup)
        frame, rows = play(firmware, world, SCREENS["stats"],
                           {"card.trace": "/newt-sd/.cross", "card.trace.calls": "1", **(conf or {})})
        assert before == (snapshot(folder), snapshot(backup)) and not any(row[0] in WRITES for row in rows), \
            "changed CrossInk files"
        stats = world / "card/Newt/Stats"
        record = stats / "newt-stats-ci.nrs"
        assert record.exists() and (stats / "newt-import.nrs").exists(), "missing durable import"
        assert (world / RECORD).exists(), "lost CrossPoint import"
        expected = bytes([3]) + bytes(4) + (18000).to_bytes(4, "little") + bytes(150)
        assert expected in record.read_bytes(), "wrong CrossInk snapshot"
        saved = snapshot(stats)
        play(firmware, world, [preview_driver.WAIT_MINUTE])
        assert saved == snapshot(stats), "rewrote frozen Stats"
        folder.rename(world / "removed")
        backup.rename(world / "removed-backup")
        cold, _ = play(firmware, world, SCREENS["stats"])
        assert cold == frame, "cold boot lost mixed history"


def crossink_controls(firmware):
    expect_failure("CrossInk source write", lambda: crossink_v2(firmware, {"card.change": "global_stats_crossink-"}),
                   "changed CrossInk files")
    with rust_preview.dependency_control_batch() as build:
        for name, path, old, new, error in [
            ("CRC", "crossink_import/qualified.rs", "if crc32(&b[..size + 4]) !=", "if false && crc32(&b[..size + 4]) !=",
             "wrong CrossInk snapshot"),
            ("aliases", "crossink_import/qualified.rs", "if let Some(old) = &best {",
             "if let Some(old) = &best { if old.reader != next.reader && let Target::Global(copy) = &mut target { let out = &mut copy.bytes; "
             "let sum = get32(out, 5) + get32(data, 5); crate::wire::put32(out, 5, sum); return Ok(()); }", "wrong CrossInk snapshot"),
            ("commit", "crossink_import.rs", "let mut saved = save(effects, store, name, magic, &valid, encoded);",
             "if name == CROSS_INK_NAMESPACE { return ImportResult::Done; } "
             "let mut saved = save(effects, store, name, magic, &valid, encoded);", "missing durable import"),
        ]:
            control = build([], optimize=False, dependencies=[("core/src/" + path, old, new)])
            expect_failure("CrossInk " + name, lambda: crossink_v2(control), error)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("preview", nargs="?", help="the gate's newt-preview build folder")
    parser.add_argument("--negative-controls", action="store_true")
    args = parser.parse_args()
    firmware = rust_preview.FIRMWARE if args.preview else rust_preview.build()
    check_both(firmware)
    books_after_import(firmware)
    pending_input(firmware)
    crossink_v2(firmware)
    print("PASS CrossInk v2 mixed card, cold boot and source preservation")
    print("PASS CrossPoint import: reads only, survives a cold boot, adds nothing twice, keeps book details")
    if not args.negative_controls:
        return
    crossink_controls(firmware)
    # The fixture edits the log as Newt reads it: the snapshot must see that.
    expect_failure("CrossPoint folder changed", lambda: check_both(firmware, {"card.change": "reading_sessions.jsonl"}),
                   "changed the CrossPoint folder")
    # Stats that load the import but never add it.
    unmerged = rust_preview.control([
        ("home_startup/statistics.rs", "load_stats_imports(stats.store(), &mut copy, &mut history)",
         "load_stats_imports(stats.store(), &mut copy, &mut history.clone())")], optimize=False)
    expect_failure("Stats without the import", lambda: check_both(unmerged), "Stats did not include")
    # A screen bound to a revision without the import, as its book lookup was.
    unbound = rust_preview.control([
        ("home_startup/statistics.rs", "imported.revision(ledger, &history)",
         "imported.revision(ledger, &CrossInkHistory::default())")], optimize=False)
    expect_failure("Book lookup on another revision", lambda: books_after_import(unbound), "book details failed")
    settled = rust_preview.control([
        ("reader_image_home_stats.rs", "if result != ImportResult::Cancelled { self.crosspoint_mount = mount; }",
         "self.crosspoint_mount = mount;")], optimize=False)
    expect_failure("settled after cancellation", lambda: pending_input(settled), "wrong idle retry")
    disabled = rust_preview.control([
        ("reader_image_home_stats.rs", "|| self.service_crosspoint_import_image(home, events)",
         "|| (false && self.service_crosspoint_import_image(home, events))")], optimize=False)
    expect_failure("idle service disabled", lambda: check_both(disabled), "never opened")


if __name__ == "__main__":
    main()
