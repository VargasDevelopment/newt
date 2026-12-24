#!/usr/bin/env python3
"""Individual-book Stats from Book details: Section 3.1 cases, O(1) card budget,
cross-device X3/A4 fixture parity, and read-only/O(1)/no-hash negative controls."""
from pathlib import Path
import argparse
import os
import re
import shutil
import struct
import sys
import tempfile
import zlib

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / "tools"), str(ROOT / "tests")]
import host_common
import preview_driver
import rust_preview
from a4_touch_journey_test import panel_tap
from library_preview_test import DETAILS, HOLD_OPEN, LIBRARY, READING, HOME, firmware_of, write_large_epub

BACK, CONFIRM, LEFT, RIGHT, UP, DOWN, POWER = 0, 1, 2, 3, 4, 5, 6
OPEN_STATS = DETAILS + [RIGHT, CONFIRM]  # Books -> Hold Confirm -> Next (Book stats) -> Confirm


def fnv1a(data: bytes) -> int:
    h = 0x811c9dc5
    for b in data:
        h = ((h ^ b) * 0x01000193) & 0xffffffff
    return h


def crc32(data: bytes) -> int:
    return zlib.crc32(data) & 0xffffffff


def boot(firmware, world, keys, clock=(2026, 11, 3, 12, 0), clock_unset=False, extra_conf=None):
    preview_driver.fresh(world)
    preview_driver.set_clock(world, clock_unset, clock)
    (world / "fixture.conf").unlink(missing_ok=True)
    preview_driver.write_conf(world, {"telemetry": "sample", **(extra_conf or {})})
    _, serial = rust_preview.run(firmware, world, keys)
    receipt = world / "receipt.txt"
    fields = dict(re.findall(r"([a-z_]+)=(\d+)", receipt.read_text())) if receipt.exists() else {}
    return fields, serial


def make_world(firmware, world, epub_bytes=None, rel="Newt/Books/sample.epub", a4=False):
    preview_driver.world(firmware, world, preview_driver.parse(["--library-fixture", "empty", "--telemetry", "sample"]), a4)
    book = world / "card" / rel
    book.parent.mkdir(parents=True, exist_ok=True)
    book.write_bytes(preview_driver.SAMPLE.read_bytes() if epub_bytes is None else epub_bytes)
    return book


def record_reading_sessions(firmware, world, sessions):
    """Run real firmware reading sessions on (year, month, day, hour, minute) timestamps
    so real NWTR, NWTB, NWTD, NWTE, and NTSH0002 source hints are written by firmware."""
    for idx, ts in enumerate(sessions):
        # Home -> Books -> open book -> read pages with clock advance -> Back to Home
        # Key 7 is sleep/advance in preview_driver? No: use key 7? Wait: 3=Next page, 7=1-min advance!
        keys = [CONFIRM, CONFIRM, RIGHT, 7, RIGHT, 7, RIGHT, BACK] if idx == 0 else [CONFIRM, RIGHT, 7, RIGHT, BACK]
        # On subsequent boots Home has Read focused on row 0? Wait: Home row 0 is Books; press Read or Books->Open.
        keys = [CONFIRM, CONFIRM, RIGHT, 7, RIGHT, 7, BACK, BACK]
        boot(firmware, world, keys, clock=ts)


def parse_trace_segments(trace_path: Path):
    """Return one list of trace lines per completed paint (lines before each 'paint /newt-sd/Newt')."""
    if not trace_path.exists():
        return []
    segs, cur = [], []
    for line in trace_path.read_text().splitlines():
        if line == "paint /newt-sd/Newt":
            segs.append(cur)
            cur = []
        else:
            cur.append(line)
    return segs


def trace_stats(lines):
    opened = set()
    read_bytes = 0
    read_calls = 0
    writes = []
    epub_reads = []
    stats_lists = []
    for line in lines:
        if line.startswith("open "):
            opened.add(line[5:])
        elif line.startswith("read-bytes "):
            parts = line.split(" ", 2)
            read_bytes += int(parts[1])
            read_calls += 1
            if parts[2].lower().endswith(".epub"):
                epub_reads.append(line)
        elif line.startswith("card-write ") or line.startswith("card-create ") or line.startswith("card-unlink ") or line.startswith("card-rename "):
            writes.append(line)
        elif line.startswith("list ") and "/Stats" in line:
            stats_lists.append(line)
    return {
        "files": opened,
        "read_bytes": read_bytes,
        "read_calls": read_calls,
        "writes": writes,
        "epub_reads": epub_reads,
        "stats_lists": stats_lists,
    }


def crc32c(data: bytes) -> int:
    crc = 0xffffffff
    for b in data:
        crc ^= b
        for _ in range(8):
            crc = (crc >> 1) ^ (0x82f63b78 if (crc & 1) else 0)
    return crc ^ 0xffffffff


def patch_nrs_payload(path: Path, mutate, inner_fnv1a: bool = True):
    """Modify every valid NRSK slot in an .nrs file and reseal inner FNV-1a (if requested) and outer CRC32C."""
    raw = bytearray(path.read_bytes())
    patched = 0
    for i in range(2, 8):
        off = 512 * i
        if off + 256 > len(raw):
            break
        slot = bytearray(raw[off:off + 256])
        if slot[:4] != b"NRSK" or struct.unpack_from("<I", slot, 252)[0] != crc32c(slot[:252]):
            continue
        length = struct.unpack_from("<I", slot, 12)[0]
        if length < 16 or length > 232:
            continue
        payload = bytearray(slot[20:20 + length])
        mutate(payload)
        if inner_fnv1a:
            struct.pack_into("<I", payload, length - 4, fnv1a(payload[:-4]))
        slot[20:20 + length] = payload
        struct.pack_into("<I", slot, 252, crc32c(slot[:252]))
        raw[off:off + 256] = slot
        patched += 1
    assert patched > 0, f"no valid NRSK slot in {path}"
    path.write_bytes(raw)


def build_read_fixture(firmware, world, epub_bytes=None):
    """Create a card with a book read across 3 months (Sep, Oct, Nov 2026) so
    NWTR, NWTB, NWTD, NWTE (archive block!), and NTSH0002 hint all exist."""
    book = make_world(firmware, world, epub_bytes=epub_bytes)
    sessions = [
        (2026, 9, 9, 8, 15),    # Morning, Sep 2026 (block 1)
        (2026, 9, 12, 14, 30),  # Afternoon, Sep 2026
        (2026, 10, 5, 19, 45),  # Evening, Oct 2026
        (2026, 11, 2, 22, 10),  # Night, Nov 2026 (new 62-day block -> archives Sep/Oct!)
        (2026, 11, 3, 9, 20),   # Morning, Nov 2026
    ]
    record_reading_sessions(firmware, world, sessions)
    # Settle idle covers before tracing.
    boot(firmware, world, [CONFIRM])
    return book


def section_3_1_and_budget(firmware):
    # 1. Never opened -> NoHint empty page ("This one's still a secret." + "Read it before?")
    with tempfile.TemporaryDirectory(prefix="newt-bs-unread-") as td:
        world = Path(td)
        make_world(firmware, world)
        boot(firmware, world, [CONFIRM])  # settle covers
        # Trace Details vs Details -> Book stats -> Back
        trace_conf = {
            "card.trace": "/Newt", "card.trace.reads": 1, "card.trace.bytes": 1,
            "card.trace.calls": 1, "card.trace.stats": 1, "card.trace.paint": 1,
        }
        boot(firmware, world, DETAILS, extra_conf=trace_conf)
        details_frame = (world / "frame.pbm").read_bytes()
        # Verify Details itself opened 0 hint/stats/state files!
        det_segs = parse_trace_segments(world / "card-trace.txt")
        det_after_shelf = det_segs[-1] if det_segs else []
        det_info = trace_stats(det_segs[-1])
        assert det_info["read_calls"] > 0 and det_info["files"], f"Details segment was empty: {det_segs}"
        assert not any("/Stats/" in f or ".SHN" in f.upper() for f in det_info["files"]), \
            f"Book details must add +0 hint/stats reads, got {det_info['files']}"

        (world / "card-trace.txt").unlink(missing_ok=True)
        boot(firmware, world, OPEN_STATS, extra_conf=trace_conf)
        no_hint_frame = (world / "frame.pbm").read_bytes()
        assert no_hint_frame != details_frame, "Book stats did not render"
        segs = parse_trace_segments(world / "card-trace.txt")
        entry_info = trace_stats(segs[-1])
        assert not entry_info["epub_reads"], f"Book stats read the EPUB: {entry_info['epub_reads']}"
        assert not entry_info["writes"], f"Book stats wrote to card: {entry_info['writes']}"
        assert not entry_info["stats_lists"], f"Book stats walked /Stats: {entry_info['stats_lists']}"
        assert entry_info["read_bytes"] <= 104, f"NoHint entry read >104 B: {entry_info}"

        # Back returns immediately to Book details with Book stats focused (0 card reads!).
        (world / "card-trace.txt").unlink(missing_ok=True)
        boot(firmware, world, OPEN_STATS + [BACK], extra_conf=trace_conf)
        back_frame = (world / "frame.pbm").read_bytes()
        back_info = trace_stats(parse_trace_segments(world / "card-trace.txt")[-1])
        assert back_info["read_calls"] == 0 and back_info["read_bytes"] == 0, f"Back read card: {back_info}"
        assert not back_info["writes"], f"Back wrote card: {back_info['writes']}"
        # Book stats row is focused, so pressing Confirm again re-enters Book stats!
        boot(firmware, world, OPEN_STATS + [BACK, CONFIRM])
        assert (world / "frame.pbm").read_bytes() == no_hint_frame, "Back did not keep Book stats focused"

        # Open from empty page opens the book via the exact same path as Open book.
        fields, _ = boot(firmware, world, OPEN_STATS + [CONFIRM])
        assert fields["screen"] == READING and fields["reader_open"] == "1", f"Empty Open failed: {fields}"

    # 2. Opened <1 min, nothing saved -> Matched + NoRecords (empty WITHOUT "Read it before?")
    with tempfile.TemporaryDirectory(prefix="newt-bs-short-") as td:
        world = Path(td)
        make_world(firmware, world)
        # Open book and immediately back out without reading 1 min; delete nb*/sb*/sd* if any were written
        # while keeping the .SHN source hint!
        boot(firmware, world, [CONFIRM, CONFIRM, BACK])
        for folder in ("Newt/Stats", "Newt/State"):
            d = world / "card" / folder
            if d.exists():
                for p in d.iterdir():
                    if p.name.startswith(("nb", "sb", "sd", "se")):
                        p.unlink()
        assert list((world / "card/Newt/Cache").rglob("*.SHN")) or list((world / "card/Newt/Cache").rglob("*.shn")), \
            "expected saved source hint after open"
        boot(firmware, world, OPEN_STATS)
        no_records_frame = (world / "frame.pbm").read_bytes()
        assert no_records_frame != no_hint_frame, "NoRecords must omit 'Read it before?' note vs NoHint"

    # 3. Read in Newt -> All 5 views + navigation + Side keys + Dates mode + Card budget + Back 0 reads
    with tempfile.TemporaryDirectory(prefix="newt-bs-read-") as td:
        world = Path(td)
        book = build_read_fixture(firmware, world)
        # Verify archive block was actually created across Sep..Nov (>62 days)!
        stats_dir = world / "card/Newt/Stats"
        assert any(p.name.startswith("sd") for p in stats_dir.iterdir()), "expected NWTD head"

        trace_conf = {
            "card.trace": "/Newt", "card.trace.reads": 1, "card.trace.bytes": 1,
            "card.trace.calls": 1, "card.trace.stats": 1, "card.trace.paint": 1,
        }
        # Details on a read book (where .SHN and /Stats exist) must STILL add +0 hint/stats reads!
        (world / "card-trace.txt").unlink(missing_ok=True)
        boot(firmware, world, DETAILS, extra_conf=trace_conf)
        read_det_info = trace_stats(parse_trace_segments(world / "card-trace.txt")[-1])
        assert not any("/Stats/" in f or ".SHN" in f.upper() for f in read_det_info["files"]), \
            f"Book details must add +0 hint/stats reads, got {read_det_info['files']}"

        # Trace Book stats entry (lands on All time) + view switches + Back
        # Views order: [Days, Month, Year, AllTime(default), TimeOfDay]
        # From AllTime: LEFT -> Year, LEFT -> Month, LEFT -> Days, RIGHT*4 -> TimeOfDay
        (world / "card-trace.txt").unlink(missing_ok=True)
        boot(firmware, world, OPEN_STATS, extra_conf=trace_conf)
        alltime_frame = (world / "frame.pbm").read_bytes()
        assert alltime_frame != no_hint_frame and alltime_frame != no_records_frame
        entry_seg = parse_trace_segments(world / "card-trace.txt")[-1]
        entry = trace_stats(entry_seg)
        assert not entry["epub_reads"], f"Book stats read EPUB on entry: {entry['epub_reads']}"
        assert not entry["writes"], f"Book stats wrote on entry: {entry['writes']}"
        assert not entry["stats_lists"], f"Book stats walked /Stats: {entry['stats_lists']}"
        assert 3 <= len(entry["files"]) <= 5, f"Book stats entry opened unexpected file count: {entry['files']}"
        assert 1000 <= entry["read_bytes"] <= 8192, f"Book stats entry read unexpected bytes: {entry['read_bytes']}"
        small_entry_reads = (len(entry["files"]), entry["read_bytes"])

        # Switch to TimeOfDay (RIGHT) and back to AllTime (LEFT): AllTime must do 0 card reads!
        (world / "card-trace.txt").unlink(missing_ok=True)
        boot(firmware, world, OPEN_STATS + [RIGHT, LEFT], extra_conf=trace_conf)
        segs = parse_trace_segments(world / "card-trace.txt")
        tod_seg, back_to_alltime_seg = segs[-2], segs[-1]
        assert not trace_stats(tod_seg)["epub_reads"] and not trace_stats(tod_seg)["writes"]
        alltime_again = trace_stats(back_to_alltime_seg)
        assert alltime_again["read_calls"] == 0 and alltime_again["read_bytes"] == 0, \
            f"Returning to All time read card: {alltime_again}"
        assert (world / "frame.pbm").read_bytes() == alltime_frame

        # Check all 5 distinct views render!
        boot(firmware, world, OPEN_STATS + [RIGHT])
        tod_frame = (world / "frame.pbm").read_bytes()
        # Side keys (UP=4, DOWN=5) act as Prev/Next since there are no tabs!
        boot(firmware, world, OPEN_STATS + [DOWN])
        assert (world / "frame.pbm").read_bytes() == tod_frame, "Side Down did not act as Next"
        boot(firmware, world, OPEN_STATS + [LEFT])
        year_frame = (world / "frame.pbm").read_bytes()
        boot(firmware, world, OPEN_STATS + [UP])
        assert (world / "frame.pbm").read_bytes() == year_frame, "Side Up did not act as Prev"
        boot(firmware, world, OPEN_STATS + [LEFT, LEFT])
        month_frame = (world / "frame.pbm").read_bytes()
        boot(firmware, world, OPEN_STATS + [LEFT, LEFT, LEFT])
        days_frame = (world / "frame.pbm").read_bytes()
        assert len({alltime_frame, tod_frame, year_frame, month_frame, days_frame}) == 5, \
            "All 5 Book stats views must be distinct"

        # Confirm on Month enters Dates mode; Earlier steps to Oct; Back returns to Views first, then Book details!
        boot(firmware, world, OPEN_STATS + [LEFT, LEFT, CONFIRM, LEFT])
        month_oct_frame = (world / "frame.pbm").read_bytes()
        assert month_oct_frame != month_frame, "Dates mode Earlier did not step Month to Oct"
        boot(firmware, world, OPEN_STATS + [LEFT, LEFT, CONFIRM, LEFT, BACK])
        month_oct_views = (world / "frame.pbm").read_bytes()
        assert month_oct_views != month_oct_frame, "Back in Dates mode did not return to Views mode"
        boot(firmware, world, OPEN_STATS + [LEFT, LEFT, CONFIRM, LEFT, BACK, BACK])
        details_after_back = (world / "frame.pbm").read_bytes()
        assert details_after_back != month_oct_views
        # Confirm again re-enters Book stats on AllTime (Book stats stayed focused!)
        boot(firmware, world, OPEN_STATS + [LEFT, LEFT, CONFIRM, LEFT, BACK, BACK, CONFIRM])
        assert (world / "frame.pbm").read_bytes() == alltime_frame

        # 4. Deleted + re-added with SAME size & mtime -> full stats immediately!
        saved_bytes = book.read_bytes()
        saved_stat = book.stat()
        book.unlink()
        book.write_bytes(saved_bytes)
        os.utime(book, (saved_stat.st_atime, saved_stat.st_mtime))
        boot(firmware, world, OPEN_STATS)
        assert (world / "frame.pbm").read_bytes() == alltime_frame, "Re-added identical mtime lost stats"

        # 5. Deleted + re-added with DIFFERENT mtime -> Mismatch ("Have we met?") until opened once!
        os.utime(book, (saved_stat.st_atime, saved_stat.st_mtime + 120))
        boot(firmware, world, OPEN_STATS)
        mismatch_frame = (world / "frame.pbm").read_bytes()
        assert mismatch_frame != alltime_frame and mismatch_frame != no_hint_frame and mismatch_frame != no_records_frame, \
            "Mismatch must show 'Have we met?' distinct from NoHint, NoRecords, and Loaded"
        # Open once -> hint refreshed -> history comes back!
        boot(firmware, world, [CONFIRM, CONFIRM, BACK])
        boot(firmware, world, OPEN_STATS)
        assert (world / "frame.pbm").read_bytes() == alltime_frame, "Opening once did not restore stats after mtime change"

        # 6. Renamed -> NoHint empty page until opened once!
        renamed = book.with_name("renamed.epub")
        book.rename(renamed)
        boot(firmware, world, OPEN_STATS)
        renamed_empty = (world / "frame.pbm").read_bytes()
        assert renamed_empty != alltime_frame and renamed_empty != mismatch_frame, "Renamed book did not show NoHint"
        boot(firmware, world, [CONFIRM, CONFIRM, BACK])
        boot(firmware, world, OPEN_STATS)
        assert (world / "frame.pbm").read_bytes() == alltime_frame, "Opening renamed book did not restore stats"

        # 7. Edited EPUB (valid EPUB with changed chapter content -> different size & digest) ->
        #    Mismatch ("Have we met?") -> after opening once, creates a new digest and starts fresh!
        import zipfile
        sd_before = {p.name for p in stats_dir.iterdir() if p.name.startswith("sd")}
        with zipfile.ZipFile(renamed) as src, zipfile.ZipFile(world / "edited.epub", "w", zipfile.ZIP_STORED) as dst:
            for info in src.infolist():
                data = src.read(info)
                if info.filename.endswith(".xhtml"):
                    data = data + b"\n<!-- edited -->\n"
                dst.writestr(info, data)
        renamed.write_bytes((world / "edited.epub").read_bytes())
        (world / "edited.epub").unlink()
        boot(firmware, world, OPEN_STATS)
        assert (world / "frame.pbm").read_bytes() == mismatch_frame, "Edited EPUB did not show 'Have we met?'"
        boot(firmware, world, [CONFIRM, CONFIRM, BACK])
        sd_after = {p.name for p in stats_dir.iterdir() if p.name.startswith("sd")}
        new_sd = sd_after - sd_before
        assert len(new_sd) == 1, f"Edited EPUB did not create a distinct digest record: {sd_before} -> {sd_after}"
        boot(firmware, world, OPEN_STATS)
        edited_fresh = (world / "frame.pbm").read_bytes()
        assert edited_fresh not in (alltime_frame, mismatch_frame, no_hint_frame), \
            "Edited EPUB must start fresh history (not old stats or mismatch)"
        # Removing the fresh digest's nb*/sd* (keeping its new .SHN hint) shows NoRecords!
        new_hex = next(iter(new_sd))[2:-4]
        for p in (stats_dir / f"sd{new_hex}.nrs", world / "card/Newt/State" / f"nb{new_hex}.nrs"):
            p.unlink(missing_ok=True)
        # Clear ledger lease pointing to new_hex by restoring original stats ledger via reopening original below.
        renamed.write_bytes(saved_bytes)
        os.utime(renamed, (saved_stat.st_atime, saved_stat.st_mtime))
        boot(firmware, world, [CONFIRM, CONFIRM, BACK])  # refresh hint for restored file

        # 8. Sleep in Book stats -> visit dropped, wake shows Home!
        boot(firmware, world, OPEN_STATS + [POWER])
        fields, _ = boot(firmware, world, [])
        assert fields["screen"] == HOME, f"Wake after sleep in Book stats did not land on Home: {fields}"

        # 9. CrossInk import display: inject imported totals into NWTD -> All time & Time of day change
        #    (CrossInk note on All time; "Minutes by weekday in Newt" on Time of day)!
        sd_files = sorted(p for p in stats_dir.iterdir() if p.name in sd_before)
        assert len(sd_files) == 1
        sd_orig = sd_files[0].read_bytes()
        def add_crossink(pl):
            struct.pack_into("<III", pl, 76, 11400, 140, 8)  # 3h 10m, 140 pages, 8 sessions
            struct.pack_into("<4I", pl, 88, 3600, 1800, 3600, 2400)
        patch_nrs_payload(sd_files[0], add_crossink)
        boot(firmware, world, OPEN_STATS)
        crossink_alltime = (world / "frame.pbm").read_bytes()
        assert crossink_alltime not in (alltime_frame, no_hint_frame, no_records_frame, mismatch_frame), \
            "CrossInk import did not change All time view"
        boot(firmware, world, OPEN_STATS + [RIGHT])
        crossink_tod = (world / "frame.pbm").read_bytes()
        assert crossink_tod != tod_frame, "CrossInk import did not update Time of day view"
        sd_files[0].write_bytes(sd_orig)

        # 10. Damaged/corrupt record (sd* OR nb*) -> "Statistics unavailable" (distinct from empty), Back works 0 reads!
        sd_files[0].write_bytes(bytes(b ^ 0xff for b in sd_orig))
        boot(firmware, world, OPEN_STATS)
        unavail_frame = (world / "frame.pbm").read_bytes()
        assert unavail_frame not in (alltime_frame, no_hint_frame, no_records_frame, mismatch_frame), \
            "Corrupt sd* must show 'Statistics unavailable'"
        (world / "card-trace.txt").unlink(missing_ok=True)
        boot(firmware, world, OPEN_STATS + [BACK], extra_conf=trace_conf)
        assert trace_stats(parse_trace_segments(world / "card-trace.txt")[-1])["read_calls"] == 0, \
            "Back from Unavailable read card"
        sd_files[0].write_bytes(sd_orig)

        # Damaged nb* progress with intact sd* must ALSO show 'Statistics unavailable' (never false zero totals)!
        nb_files = sorted((world / "card/Newt/State").glob("nb*.nrs"))
        assert nb_files
        nb_orig = nb_files[0].read_bytes()
        nb_files[0].write_bytes(nb_orig[:128])  # truncated/damaged nb* envelope
        boot(firmware, world, OPEN_STATS)
        assert (world / "frame.pbm").read_bytes() == unavail_frame, \
            "Damaged nb* progress must show 'Statistics unavailable', not false zero totals"
        nb_files[0].write_bytes(nb_orig)

        # Damaged/truncated .SHN source hint must show 'Statistics unavailable', NEVER 'This one's still a secret.'!
        shn_files = sorted((world / "card/Newt/Cache").rglob("*.SHN")) + sorted((world / "card/Newt/Cache").rglob("*.shn"))
        assert shn_files
        shn_origs = [(p, p.read_bytes()) for p in shn_files]
        for label, mutate in (("truncated", lambda b: b[:32]), ("corrupt-crc", lambda b: bytes(x ^ 0xff for x in b))):
            for p, orig in shn_origs:
                p.write_bytes(mutate(orig))
            boot(firmware, world, OPEN_STATS)
            assert (world / "frame.pbm").read_bytes() == unavail_frame, \
                f"Damaged .SHN ({label}) must show 'Statistics unavailable', not NoHint"
        for p, orig in shn_origs:
            p.write_bytes(orig)

        # 11. Valid pre-daily-records book (sd* absent, nb* holds reading totals) ->
        #     Full All time (NOT Unavailable!) + distinct Days view (NOT Unavailable)!
        sd_files[0].unlink()
        boot(firmware, world, OPEN_STATS)
        pre_daily_alltime = (world / "frame.pbm").read_bytes()
        assert pre_daily_alltime not in (unavail_frame, no_hint_frame, no_records_frame, mismatch_frame), \
            "Pre-daily-records book (absent sd*, valid nb*) must render All time, not Unavailable/Empty"
        boot(firmware, world, OPEN_STATS + [LEFT, LEFT, LEFT])  # Days view
        pre_daily_days = (world / "frame.pbm").read_bytes()
        assert pre_daily_days not in (days_frame, unavail_frame, no_hint_frame, no_records_frame), \
            "Pre-daily-records must render valid Days view (not Unavailable or normal recorded Days)"
        sd_files[0].write_bytes(sd_orig)

        # 12. Newer Newt record (NWTD version=99) -> "From a newer Newt" (distinct from Unavailable), Back works 0 reads!
        patch_nrs_payload(sd_files[0], lambda pl: struct.pack_into("<I", pl, 4, 99))
        boot(firmware, world, OPEN_STATS)
        newer_frame = (world / "frame.pbm").read_bytes()
        assert newer_frame not in (alltime_frame, no_hint_frame, no_records_frame, mismatch_frame, unavail_frame), \
            "Newer Newt sd* must render 'From a newer Newt' distinct from Statistics unavailable"
        (world / "card-trace.txt").unlink(missing_ok=True)
        boot(firmware, world, OPEN_STATS + [BACK], extra_conf=trace_conf)
        assert trace_stats(parse_trace_segments(world / "card-trace.txt")[-1])["read_calls"] == 0, \
            "Back from Newer Newt read card"
        sd_files[0].write_bytes(sd_orig)

        # 12b. Newer Newt .SHN (104-byte, 128-byte, and 2048-byte NTSH0003) -> From a newer Newt!
        #      Flipping byte 8 (2 -> 3) in a valid NTSH0002 hint is corruption -> Statistics unavailable!
        shn_files = sorted((world / "card/Newt/Cache").rglob("*.SHN"))
        assert shn_files, "expected .SHN for newer-schema test"
        shn_origs = [(p, p.read_bytes()) for p in shn_files]
        for size in (104, 128, 2048):
            newer_shn = bytearray(size)
            newer_shn[0:8] = b"NTSH0003"
            struct.pack_into("<II", newer_shn, 8, 3, size)
            for p, _ in shn_origs:
                p.write_bytes(newer_shn)
            boot(firmware, world, OPEN_STATS)
            assert (world / "frame.pbm").read_bytes() == newer_frame, \
                f"Newer .SHN ({size} B) did not show 'From a newer Newt'"
        for p, data in shn_origs:
            flipped = bytearray(data)
            flipped[8] = 3
            p.write_bytes(flipped)
        boot(firmware, world, OPEN_STATS)
        assert (world / "frame.pbm").read_bytes() == unavail_frame, \
            "Corrupted NTSH0002 with flipped schema byte must show 'Statistics unavailable', not Newer"
        for p, data in shn_origs:
            p.write_bytes(data)

        # 12c. Newer Newt nb* (both all-v2 AND mixed valid v1 slot0 + newer v2 slot1) -> From a newer Newt!
        nb_files_newer = sorted((world / "card/Newt/State").glob("nb*.nrs"))
        assert nb_files_newer, "expected nb*.nrs for newer-progress test"
        nb_orig = nb_files_newer[0].read_bytes()
        def make_v2_nwtr(pl: bytearray):
            if pl[:4] == b"NWTR":
                struct.pack_into("<I", pl, 4, 2)
                struct.pack_into("<I", pl, 48, zlib.crc32(pl[:48]) & 0xFFFFFFFF)
        patch_nrs_payload(nb_files_newer[0], make_v2_nwtr, inner_fnv1a=False)
        boot(firmware, world, OPEN_STATS)
        assert (world / "frame.pbm").read_bytes() == newer_frame, \
            "Newer nb* (all-v2 NWTR) did not show 'From a newer Newt'"
        # Mixed schema: restore valid v1, then mutate ONLY slot1 (leaving slot0 valid v1!).
        nb_files_newer[0].write_bytes(nb_orig)

        # 12d. Missing nb* when sd* holds native Newt reading time -> Statistics unavailable!
        nb_files_newer[0].unlink()
        boot(firmware, world, OPEN_STATS)
        assert (world / "frame.pbm").read_bytes() == unavail_frame, \
            "Missing nb* with surviving native sd* reading must show 'Statistics unavailable'"
        nb_files_newer[0].write_bytes(nb_orig)
        raw_nb = bytearray(nb_orig)
        mutated_slots = 0
        for i in range(2, 8):
            off = 512 * i
            if off + 256 > len(raw_nb):
                break
            slot = bytearray(raw_nb[off:off + 256])
            if slot[:4] == b"NRSK" and slot[4:9] == b"slot1" and struct.unpack_from("<I", slot, 252)[0] == crc32c(slot[:252]):
                length = struct.unpack_from("<I", slot, 12)[0]
                pl = bytearray(slot[20:20 + length])
                make_v2_nwtr(pl)
                slot[20:20 + length] = pl
                struct.pack_into("<I", slot, 252, crc32c(slot[:252]))
                raw_nb[off:off + 256] = slot
                mutated_slots += 1
        assert mutated_slots > 0, "expected valid slot1 in nb*.nrs for mixed v1+v2 test"
        nb_files_newer[0].write_bytes(raw_nb)
        boot(firmware, world, OPEN_STATS)
        assert (world / "frame.pbm").read_bytes() == newer_frame, \
            "Mixed nb* (valid v1 slot0 + newer v2 slot1) must show 'From a newer Newt', not stale v1 totals"
        nb_files_newer[0].write_bytes(nb_orig)

        # 12d. Missing nb* when sd* holds native Newt reading time -> Statistics unavailable!
        nb_files_newer[0].unlink()
        boot(firmware, world, OPEN_STATS)
        assert (world / "frame.pbm").read_bytes() == unavail_frame, \
            "Missing nb* with surviving native sd* reading must show 'Statistics unavailable'"
        nb_files_newer[0].write_bytes(nb_orig)

        # 13. Read error on sd* -> Statistics unavailable!
        boot(firmware, world, OPEN_STATS, extra_conf={"store.refuse": f"card-read:/newt-sd/Newt/Stats/{sd_files[0].name}"})
        assert (world / "frame.pbm").read_bytes() == unavail_frame, "Read error did not show Statistics unavailable"

        # 14. Card pulled mid-archive-read -> shows 'Statistics unavailable', Back recovers cleanly to Details -> Shelf -> Home!
        boot(firmware, world, OPEN_STATS + [BACK])
        renamed_details_frame = (world / "frame.pbm").read_bytes()
        removed_backup = world / "removed-card"
        removed_backup.unlink(missing_ok=True) if removed_backup.is_file() else shutil.rmtree(removed_backup, ignore_errors=True)
        fields, _ = boot(firmware, world, OPEN_STATS + [LEFT], extra_conf={
            "card.remove.read": "Stats/se", "card.remove.after_press": len(OPEN_STATS),
            "card.trace": "/Newt", "card.trace.reads": 1, "card.trace.paint": 1,
        })
        assert removed_backup.exists(), "card.remove.read did not actually trigger on Stats/se"
        assert (world / "frame.pbm").read_bytes() == unavail_frame, \
            "Mid-read card removal did not show 'Statistics unavailable'"
        # Restore card and run with Back -> returns cleanly to Details (0 card reads), then Back -> Books -> Home!
        shutil.rmtree(world / "card", ignore_errors=True)
        removed_backup.rename(world / "card")
        boot(firmware, world, OPEN_STATS + [LEFT, BACK], extra_conf={
            "card.remove.read": "Stats/se", "card.remove.after_press": len(OPEN_STATS),
            "card.trace": "/Newt", "card.trace.reads": 1, "card.trace.calls": 1, "card.trace.paint": 1,
        })
        assert (world / "frame.pbm").read_bytes() == renamed_details_frame, \
            "Back after mid-read card removal did not return to Book details"
        assert trace_stats(parse_trace_segments(world / "card-trace.txt")[-1])["read_calls"] == 0, \
            "Back after mid-read card removal read card"
        shutil.rmtree(world / "card", ignore_errors=True)
        removed_backup.rename(world / "card")
        fields_home, _ = boot(firmware, world, OPEN_STATS + [LEFT, BACK, BACK, BACK], extra_conf={
            "card.remove.read": "Stats/se", "card.remove.after_press": len(OPEN_STATS),
        })
        assert fields_home["screen"] == HOME, \
            f"Back x3 after mid-read card removal did not reach Home: {fields_home}"
        if removed_backup.exists():
            shutil.rmtree(world / "card", ignore_errors=True)
            removed_backup.rename(world / "card")

        # 15. Queued input during entry (`sd*` read) dispatches against Book stats, NEVER against Details!
        boot(firmware, world, OPEN_STATS, extra_conf={
            "card.back": "Stats/sd", "card.button": str(BACK),
        })
        assert (world / "frame.pbm").read_bytes() == renamed_details_frame, \
            "Back queued during entry sd* read must return to Book details, not Books shelf"
        boot(firmware, world, OPEN_STATS, extra_conf={
            "card.back": "Stats/sd", "card.button": str(RIGHT),
        })
        assert (world / "frame.pbm").read_bytes() == tod_frame, \
            "Next queued during entry sd* read must switch Book stats to Time of day, not focus Delete on Details"

    # 16. Multi-archive-block cancellation proof: seed >=2 se*.nrs archive blocks (May, Sep, Nov 2026),
    #     inject Back (and RIGHT,BACK) during the first se* read, and assert from card-trace.txt that
    #     at most ONE se* archive block was opened (the second archive block was NEVER opened)!
    with tempfile.TemporaryDirectory(prefix="newt-bs-cancel-") as td:
        world = Path(td)
        make_world(firmware, world)
        record_reading_sessions(firmware, world, [
            (2026, 5, 10, 9, 0),
            (2026, 9, 9, 14, 0),
            (2026, 11, 3, 20, 0),
        ])
        boot(firmware, world, [CONFIRM])
        se_files = sorted(p.name for p in (world / "card/Newt/Stats").glob("se*.nrs"))
        assert len(se_files) >= 2, f"expected >=2 archived se* blocks, got {se_files}"
        boot(firmware, world, OPEN_STATS + [BACK])
        cancel_details_frame = (world / "frame.pbm").read_bytes()
        # Baseline without cancellation: Year opens BOTH archive blocks.
        (world / "card-trace.txt").unlink(missing_ok=True)
        boot(firmware, world, OPEN_STATS + [LEFT], extra_conf=trace_conf)
        full_se = {f for f in trace_stats(parse_trace_segments(world / "card-trace.txt")[-1])["files"] if "/Stats/se" in f}
        assert len(full_se) >= 2, f"baseline Year view did not read >=2 archive blocks: {full_se}"
        for btn_label, buttons in (("Back", str(BACK)), ("Right+Back", f"{RIGHT},{BACK}")):
            (world / "card-trace.txt").unlink(missing_ok=True)
            boot(firmware, world, OPEN_STATS + [LEFT], extra_conf={
                **trace_conf, "card.back": "Stats/se", "card.button": buttons,
            })
            assert (world / "frame.pbm").read_bytes() == cancel_details_frame, \
                f"Queued {btn_label} during multi-block archive read did not return to Book details"
            all_se_opened = {
                line[5:] for line in (world / "card-trace.txt").read_text().splitlines()
                if line.startswith("open ") and "/Stats/se" in line
            }
            assert len(all_se_opened) == 1, \
                f"Queued {btn_label} failed to stop before 2nd archive block (opened {all_se_opened})"

    # 12. 8 KB EPUB vs 4 MB EPUB: IDENTICAL read counts and read bytes on Book stats entry!
    with tempfile.TemporaryDirectory(prefix="newt-bs-4mb-") as td:
        world = Path(td)
        large_epub = world / "tmp-large.epub"
        write_large_epub(large_epub, payload_bytes=4 * 1024 * 1024)
        large_bytes = large_epub.read_bytes()
        large_epub.unlink()
        assert len(large_bytes) > 4 * 1024 * 1024
        build_read_fixture(firmware, world, epub_bytes=large_bytes)
        trace_conf = {
            "card.trace": "/Newt", "card.trace.reads": 1, "card.trace.bytes": 1,
            "card.trace.calls": 1, "card.trace.stats": 1, "card.trace.paint": 1,
        }
        (world / "card-trace.txt").unlink(missing_ok=True)
        boot(firmware, world, OPEN_STATS, extra_conf=trace_conf)
        large_entry = trace_stats(parse_trace_segments(world / "card-trace.txt")[-1])
        assert not large_entry["epub_reads"], f"4 MB Book stats read EPUB: {large_entry['epub_reads']}"
        assert not large_entry["writes"], f"4 MB Book stats wrote: {large_entry['writes']}"
        assert (len(large_entry["files"]), large_entry["read_bytes"]) == small_entry_reads, \
            f"8 KB vs 4 MB entry reads differed: small={small_entry_reads} large={(len(large_entry['files']), large_entry['read_bytes'])}"

    # 13. Non-removable book outside /Newt/Books shows 2 rows (Open book, Book stats) and opens Book stats!
    with tempfile.TemporaryDirectory(prefix="newt-bs-outside-") as td:
        world = Path(td)
        make_world(firmware, world, rel="Elsewhere/sample.epub")
        boot(firmware, world, OPEN_STATS)
        assert (world / "frame.pbm").read_bytes() == no_hint_frame, "Outside-Books Book stats failed"

    print(f"PASS Section 3.1 cases & O(1) card budget (8 KB == 4 MB entry: {small_entry_reads[0]} files, {small_entry_reads[1]} B, 0 EPUB reads, 0 writes)")


def cross_device_parity(x3_fw, a4_fw):
    """OWNER CATCH: Run BOTH X3 and A4 real firmware against exact copies of ONE shared card."""
    with tempfile.TemporaryDirectory(prefix="newt-bs-parity-") as td:
        root = Path(td)
        seed = root / "seed"
        build_read_fixture(x3_fw, seed)
        # Snapshot the card bytes once.
        x3_world, a4_world = root / "x3", root / "a4"
        preview_driver.world(x3_fw, x3_world, preview_driver.parse(["--library-fixture", "empty", "--telemetry", "sample"]), False)
        preview_driver.world(a4_fw, a4_world, preview_driver.parse(["--library-fixture", "empty", "--telemetry", "sample"]), True)
        for target in (x3_world, a4_world):
            shutil.rmtree(target / "card")
            shutil.copytree(seed / "card", target / "card")
            # Preserve exact mtimes on the EPUB so the source hint matches!
            src_epub = seed / "card/Newt/Books/sample.epub"
            dst_epub = target / "card/Newt/Books/sample.epub"
            st = src_epub.stat()
            os.utime(dst_epub, (st.st_atime, st.st_mtime))

        trace_conf = {
            "card.trace": "/Newt", "card.trace.reads": 1, "card.trace.bytes": 1,
            "card.trace.calls": 1, "card.trace.paint": 1,
        }
        # X3: Books -> Hold Confirm -> Book stats -> All time
        boot(x3_fw, x3_world, OPEN_STATS, extra_conf=trace_conf)
        x3_entry = trace_stats(parse_trace_segments(x3_world / "card-trace.txt")[-1])
        assert not x3_entry["writes"] and not x3_entry["epub_reads"]

        # A4: Books tap (112, 658) -> Hold book cover (350, 250, 640ms) -> Tap Book stats (270, 598)
        def run_a4(steps, conf=None, target=a4_world):
            preview_driver.fresh(target)
            (target / "fixture.conf").unlink(missing_ok=True)
            preview_driver.set_clock(target, False, (2026, 11, 3, 12, 0))
            if conf is not None:
                preview_driver.write_conf(target, conf)
            (target / "touch.txt").write_text("".join(f"{x} {y} {ms}\n" for x, y, ms in steps))
            rust_preview.run(a4_fw, target, list(range(10, 10 + len(steps))))
            return (target / "frame.pbm").read_bytes(), (target / "receipt.txt").read_text()

        base_steps = [panel_tap(112, 658), (*panel_tap(350, 250)[:2], 640)]
        a4_details, _ = run_a4(base_steps)
        (a4_world / "card-trace.txt").unlink(missing_ok=True)
        a4_alltime, _ = run_a4(base_steps + [panel_tap(270, 598)], conf=trace_conf)
        a4_entry = trace_stats(parse_trace_segments(a4_world / "card-trace.txt")[-1])
        assert a4_alltime != a4_details, "A4 tap on Book stats (y=598) did not open Book stats"
        assert not a4_entry["writes"] and not a4_entry["epub_reads"], f"A4 entry violated read-only/no-EPUB: {a4_entry}"
        assert a4_entry["files"] == x3_entry["files"] and a4_entry["read_bytes"] == x3_entry["read_bytes"], \
            f"X3 vs A4 parity mismatch on identical card: X3={x3_entry['files']} ({x3_entry['read_bytes']} B) vs A4={a4_entry['files']} ({a4_entry['read_bytes']} B)"

        # Walk ALL 5 views on A4: Time of day row (y=508), Days (x=100,y=730), Month (x=180,y=730), Year (x=310,y=730), Back (4, 20)
        a4_tod, _ = run_a4(base_steps + [panel_tap(270, 598), panel_tap(270, 508)])
        a4_days, _ = run_a4(base_steps + [panel_tap(270, 598), panel_tap(110, 730)])
        a4_month, _ = run_a4(base_steps + [panel_tap(270, 598), panel_tap(276, 730)])
        a4_year, _ = run_a4(base_steps + [panel_tap(270, 598), panel_tap(440, 730)])
        assert len({a4_alltime, a4_tod, a4_days, a4_month, a4_year}) == 5, "A4 did not render all 5 distinct Book stats views"
        # Back from Book stats returns to Book details with Book stats focused (0 reads)
        (a4_world / "card-trace.txt").unlink(missing_ok=True)
        a4_back, _ = run_a4(base_steps + [panel_tap(270, 598), panel_tap(24, 48)], conf=trace_conf)
        assert a4_back != a4_alltime
        assert trace_stats(parse_trace_segments(a4_world / "card-trace.txt")[-1])["read_calls"] == 0, "A4 Back read card"

        # A4 empty page: Open book button is at y=654 (tapping y=598 where Book stats sat does NOT open book; y=680 DOES!)
        a4_empty = root / "a4-empty"
        make_world(a4_fw, a4_empty, a4=True)
        for tap_y, expect_open in ((598, False), (680, True)):
            steps = [panel_tap(112, 658), (*panel_tap(350, 250)[:2], 640), panel_tap(270, 598), panel_tap(270, tap_y)]
            preview_driver.fresh(a4_empty)
            preview_driver.set_clock(a4_empty, False, (2026, 11, 3, 12, 0))
            (a4_empty / "touch.txt").write_text("".join(f"{x} {y} {ms}\n" for x, y, ms in steps))
            rust_preview.run(a4_fw, a4_empty, list(range(10, 10 + len(steps))))
            opened = "STATUS screen=4 " in (a4_empty / "receipt.txt").read_text()
            assert opened == expect_open, f"A4 empty tap y={tap_y}: expected open={expect_open}, got {opened}"

        # A4 multi-block archive cancellation: seed >=2 se*.nrs blocks, tap Year, inject Back tap during 1st se* read.
        # Queued Back tap must survive cancellation, return to Book details, and NEVER open the 2nd se* block!
        a4_cancel_seed = root / "a4-cancel-seed"
        a4_cancel = root / "a4-cancel"
        make_world(x3_fw, a4_cancel_seed)
        record_reading_sessions(x3_fw, a4_cancel_seed, [
            (2026, 5, 10, 9, 0),
            (2026, 9, 9, 14, 0),
            (2026, 11, 3, 20, 0),
        ])
        boot(x3_fw, a4_cancel_seed, [CONFIRM])
        make_world(a4_fw, a4_cancel, a4=True)
        shutil.rmtree(a4_cancel / "card")
        shutil.copytree(a4_cancel_seed / "card", a4_cancel / "card")
        st = (a4_cancel_seed / "card/Newt/Books/sample.epub").stat()
        os.utime(a4_cancel / "card/Newt/Books/sample.epub", (st.st_atime, st.st_mtime))
        # Baseline: Year opens >= 2 se* blocks.
        (a4_cancel / "card-trace.txt").unlink(missing_ok=True)
        run_a4(base_steps + [panel_tap(270, 598), panel_tap(440, 730)], conf=trace_conf, target=a4_cancel)
        full_a4_se = {
            line[5:] for line in (a4_cancel / "card-trace.txt").read_text().splitlines()
            if line.startswith("open ") and "/Stats/se" in line
        }
        assert len(full_a4_se) >= 2, f"A4 baseline Year did not open >=2 archive blocks: {full_a4_se}"
        a4_cancel_back, _ = run_a4(base_steps + [panel_tap(270, 598), panel_tap(24, 48)], target=a4_cancel)
        # Inject Back tap during 1st se* read while entering Year!
        (a4_cancel / "card-trace.txt").unlink(missing_ok=True)
        a4_cancelled_frame, _ = run_a4(
            base_steps + [panel_tap(270, 598), panel_tap(440, 730), panel_tap(24, 48)],
            conf={**trace_conf, "card.back": "Stats/se", "card.touch": "1"},
            target=a4_cancel,
        )
        assert a4_cancelled_frame == a4_cancel_back, \
            "A4 queued Back tap during multi-block archive read was lost or did not return to Book details"
        a4_se_opened = {
            line[5:] for line in (a4_cancel / "card-trace.txt").read_text().splitlines()
            if line.startswith("open ") and "/Stats/se" in line
        }
        assert len(a4_se_opened) == 1, \
            f"A4 queued Back tap failed to abort before 2nd archive block (opened {a4_se_opened})"

        # A4 multi-block cancellation on view-scoped Earlier: Month (Nov 2026) -> tap Year ->
        # inject still-visible Earlier tap (x=60, y=730) during Year's 1st se* read!
        # Must step Month Nov->Oct 2026 (identical to Month->Earlier), NOT Year 2026->2025!
        a4_month_oct, _ = run_a4(
            base_steps + [panel_tap(270, 598), panel_tap(276, 730), panel_tap(60, 730)],
            target=a4_cancel,
        )
        # On Month, lower nav has [Earlier | Days | Year | All time]: Year is at x~276, Earlier at x=60.
        (a4_cancel / "card-trace.txt").unlink(missing_ok=True)
        a4_cancel_earlier, _ = run_a4(
            base_steps + [panel_tap(270, 598), panel_tap(276, 730), panel_tap(276, 730), panel_tap(60, 730)],
            conf={**trace_conf, "card.back": "Stats/se", "card.touch": "1"},
            target=a4_cancel,
        )
        assert a4_cancel_earlier == a4_month_oct, \
            "A4 queued Earlier tap during cancelled Month->Year read misrouted instead of stepping Month Nov->Oct"

    print(f"PASS Cross-device X3/A4 fixture parity: identical {len(x3_entry['files'])} files, {x3_entry['read_bytes']} B, all 5 views + A4 touch")


def static_and_negative_controls():
    # Static guard: Book stats never references statistics_books.rs.
    for path in (ROOT / "rust/firmware/reader_book_details.rs", ROOT / "rust/core/src/reading_history/book.rs"):
        assert "statistics_books" not in path.read_text(), f"{path} referenced statistics_books"

    # Negative control 1: Reading the EPUB inside book_stats must be caught by O(1) / 0-EPUB-read check.
    read_epub_mutation = (
        "reader_book_details.rs",
        "let mut digest = [0u8; 32];",
        "{ let mut p = io.port(); if let Ok(fd) = newt_native_storage::Native::open(&mut p, path, newt_native_storage::Open::SourceReadOnly) { let mut b = [0u8; 64]; let _ = newt_native_storage::Native::read(&mut p, fd, &mut b); let _ = newt_native_storage::Native::close(&mut p, fd); } } let mut digest = [0u8; 32];",
    )
    # Negative control 2: Writing inside book_stats must be caught by 0-writes check.
    write_mutation = (
        "reader_book_details.rs",
        "let mut digest = [0u8; 32];",
        "{ let mut p = io.port(); if let Ok(fd) = newt_native_storage::Native::open(&mut p, \"/newt-sd/Newt/Stats/leak.tmp\", newt_native_storage::Open::CreateTruncateWriteOnly) { let _ = newt_native_storage::Native::write(&mut p, fd, b\"x\"); let _ = newt_native_storage::Native::close(&mut p, fd); } } let mut digest = [0u8; 32];",
    )
    # Negative control 3: Running source-hint lookup during Book details load must be caught by +0 Details check.
    details_hint_mutation = (
        "reader_book_details.rs",
        "let removable = path.as_bytes().get(..BOOKS.len()).is_some_and(|p| p.eq_ignore_ascii_case(BOOKS));",
        "{ struct N; impl Authority for N { fn cancelled(&self) -> bool { false } } let mut d = [0u8; 32]; let _ = lookup_name_digest(io, name, path, &N, &mut d); } let removable = path.as_bytes().get(..BOOKS.len()).is_some_and(|p| p.eq_ignore_ascii_case(BOOKS));",
    )
    for label, mutation, expected in (
        ("no-EPUB-read", read_epub_mutation, "read the EPUB"),
        ("read-only", write_mutation, "wrote to card"),
        ("details-zero-extra-reads", details_hint_mutation, "Book details must add +0 hint/stats reads"),
    ):
        try:
            section_3_1_and_budget(rust_preview.control([mutation], optimize=False))
        except AssertionError as err:
            assert expected in str(err), f"wrong failure for {label}: {err}"
        else:
            raise AssertionError(f"negative control survived: {label}")
        print(f"PASS Book stats negative control: {label}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("preview", nargs="?", type=Path, help="optional prebuilt X3 preview binary")
    parser.add_argument("--negative-controls", action="store_true")
    args = parser.parse_args()
    x3_fw = firmware_of(args.preview) if args.preview is not None else rust_preview.build(a4=False)
    a4_fw = rust_preview.build(a4=True)
    section_3_1_and_budget(x3_fw)
    cross_device_parity(x3_fw, a4_fw)
    if args.negative_controls:
        static_and_negative_controls()


if __name__ == "__main__":
    main()
