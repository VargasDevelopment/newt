# SPDX-License-Identifier: MIT
"""Focused automatic historical Book stats lookup, CrossInk-unopened, invariance,
and mid-hash cancellation/timeout cases run by book_stats_details_test.py."""
from pathlib import Path
import hashlib
import os
import re
import shutil
import struct
import tempfile
import time

HINT_WRITE_RE = re.compile(
    r"^(?:card-write|card-create|card-unlink|card-rename)\s+"
    r"/newt-sd/Newt/Cache/Imported/[A-Za-z0-9]{8}\.(?:SHN|HTM|HBK)$"
)


def fnv1a64(data: bytes) -> int:
    h = 14695981039346656037
    for b in data:
        h = ((h ^ b) * 1099511628211) & 0xffffffffffffffff
    return h


def snapshot_tree_hashes(root: Path) -> dict[str, str]:
    """Return relative-path -> SHA-256 for every file under root (if it exists)."""
    if not root.exists():
        return {}
    return {
        str(p.relative_to(root)): hashlib.sha256(p.read_bytes()).hexdigest()
        for p in sorted(root.rglob("*"))
        if p.is_file()
    }


def non_cache_hint_writes(writes: list[str]) -> list[str]:
    """Permit ONLY atomic .SHN/.HTM/.HBK hint files under /Newt/Cache/Imported/."""
    return [w for w in writes if not HINT_WRITE_RE.match(w)]


def epub_read_bytes(seg: list[str], suffix: str) -> int:
    return sum(
        int(line.split(" ", 2)[1])
        for line in seg
        if line.startswith("read-bytes ") and line.endswith(suffix)
    )


def run_crossink_unopened_cases(t, firmware, empty_frame, unavail_frame, newer_frame, trace_conf):
    """CrossInk-imported book NEVER opened in Newt loads read-only on 1st & 2nd visit."""
    with tempfile.TemporaryDirectory(prefix="newt-bs-crossink-unopened-") as td:
        world = Path(td)
        t.make_world(firmware, world)
        src_name = f"epub_{fnv1a64(b'/Newt/Books/sample.epub')}"
        ci_dir = world / "card/.crosspoint" / src_name
        ci_dir.mkdir(parents=True, exist_ok=True)
        # v2 CrossInk book stats: version=2, sessions=5, seconds=3600, pages=80, completed=1
        ci_dir.joinpath("stats_v5.bin").write_bytes(struct.pack("<BHIIB", 2, 5, 3600, 80, 1))
        # Settle Home so real firmware runs seed_stats + service_crossink_import_image.
        t.boot(firmware, world, [], extra_conf={"settle_ms": 2500})
        stats_dir = world / "card/Newt/Stats"
        assert any(p.name.startswith("ci") for p in stats_dir.iterdir()), "expected frozen ci* record"
        assert not list((world / "card/Newt/Cache").rglob("*.SHN")), "book must have no .SHN before Book stats"

        state_before = snapshot_tree_hashes(world / "card/Newt/State")
        stats_before = snapshot_tree_hashes(world / "card/Newt/Stats")
        (world / "card-trace.txt").unlink(missing_ok=True)
        t.boot(firmware, world, t.OPEN_STATS, extra_conf=trace_conf)
        ci_alltime = (world / "frame.pbm").read_bytes()
        assert ci_alltime not in (empty_frame, unavail_frame, newer_frame), \
            "CrossInk-imported book never opened in Newt must render loaded All time stats"
        ci_info = t.trace_stats(t.parse_trace_segments(world / "card-trace.txt")[-1])
        assert not non_cache_hint_writes(ci_info["writes"]), f"CrossInk lookup wrote forbidden path: {ci_info['writes']}"
        assert snapshot_tree_hashes(world / "card/Newt/State") == state_before
        assert snapshot_tree_hashes(world / "card/Newt/Stats") == stats_before

        # Verify Time of day renders a distinct loaded view (proving BookStatsStatus::Loaded, not a fault).
        t.boot(firmware, world, t.OPEN_STATS + [t.RIGHT])
        ci_tod = (world / "frame.pbm").read_bytes()
        assert ci_tod not in (ci_alltime, empty_frame, unavail_frame, newer_frame), \
            "CrossInk unopened book did not render a distinct loaded Time of day view"

        # Second visit hits the cached .SHN (0 EPUB reads, 0 writes anywhere) and preserves the exact loaded frame!
        (world / "card-trace.txt").unlink(missing_ok=True)
        t.boot(firmware, world, t.OPEN_STATS, extra_conf=trace_conf)
        assert (world / "frame.pbm").read_bytes() == ci_alltime, \
            "Second visit to unopened CrossInk book lost its loaded stats"
        revisit = t.trace_stats(t.parse_trace_segments(world / "card-trace.txt")[-1])
        assert not revisit["epub_reads"], f"Second CrossInk visit re-read EPUB: {revisit['epub_reads']}"
        assert not revisit["writes"], f"Second CrossInk visit wrote to card: {revisit['writes']}"
        assert snapshot_tree_hashes(world / "card/Newt/State") == state_before
        assert snapshot_tree_hashes(world / "card/Newt/Stats") == stats_before

        # Remove .crosspoint after freezing so Book stats relies solely on frozen Stats/ records
        # and Home does not re-import over the injected corruption below.
        shutil.rmtree(world / "card/.crosspoint")

        # Corrupt newt_import marker OR sole corrupt ci* frozen source must show Unavailable, NEVER Empty!
        marker = stats_dir / "newt-import.nrs"
        marker_orig = marker.read_bytes()
        marker.write_bytes(bytes(b ^ 0xff for b in marker_orig))
        t.boot(firmware, world, t.OPEN_STATS)
        assert (world / "frame.pbm").read_bytes() == unavail_frame, \
            "Corrupt newt_import marker must show 'Statistics unavailable', not Empty"
        marker.write_bytes(marker_orig)

        ci_files = sorted(p for p in stats_dir.iterdir() if p.name.startswith("ci"))
        assert len(ci_files) == 1
        ci_orig = ci_files[0].read_bytes()
        ci_files[0].write_bytes(bytes(b ^ 0xff for b in ci_orig))
        t.boot(firmware, world, t.OPEN_STATS)
        assert (world / "frame.pbm").read_bytes() == unavail_frame, \
            "Sole corrupt frozen ci* source must show 'Statistics unavailable', not Empty"
        # Deleting the sole ci* while retaining newt-import.nrs (sources=1) must ALSO show Unavailable, never Empty!
        ci_files[0].unlink()
        t.boot(firmware, world, t.OPEN_STATS)
        assert (world / "frame.pbm").read_bytes() == unavail_frame, \
            "Missing frozen ci* source with newt-import.nrs present must show 'Statistics unavailable', not Empty"
        ci_files[0].write_bytes(ci_orig)

    # Identical CrossInk counters with completed=0 must render a DIFFERENT All time frame ("Not yet")
    # than completed=1 (ci_alltime, "Unknown"), proving the cross_ink_completed rendering branch is active!
    with tempfile.TemporaryDirectory(prefix="newt-bs-crossink-not-done-") as td:
        world = Path(td)
        t.make_world(firmware, world)
        src_name = f"epub_{fnv1a64(b'/Newt/Books/sample.epub')}"
        ci_dir = world / "card/.crosspoint" / src_name
        ci_dir.mkdir(parents=True, exist_ok=True)
        ci_dir.joinpath("stats_v5.bin").write_bytes(struct.pack("<BHIIB", 2, 5, 3600, 80, 0))
        t.boot(firmware, world, [], extra_conf={"settle_ms": 2500})
        t.boot(firmware, world, t.OPEN_STATS)
        ci_not_finished = (world / "frame.pbm").read_bytes()
        assert ci_not_finished not in (empty_frame, unavail_frame, newer_frame, ci_alltime), \
            "CrossInk completed=1 must render 'Unknown' distinct from completed=0 ('Not yet')"

    # Completion-only CrossInk v2 book (sessions=0, seconds=0, pages=0, completed=1) NEVER opened in Newt:
    # renders loaded All time (Finished: Unknown) and distinct Time of day on 1st & 2nd visit, never Empty!
    with tempfile.TemporaryDirectory(prefix="newt-bs-crossink-comp-only-") as td:
        world = Path(td)
        t.make_world(firmware, world)
        src_name = f"epub_{fnv1a64(b'/Newt/Books/sample.epub')}"
        ci_dir = world / "card/.crosspoint" / src_name
        ci_dir.mkdir(parents=True, exist_ok=True)
        ci_dir.joinpath("stats_v5.bin").write_bytes(struct.pack("<BHIIB", 2, 0, 0, 0, 1))
        t.boot(firmware, world, [], extra_conf={"settle_ms": 2500})
        stats_dir = world / "card/Newt/Stats"
        assert any(p.name.startswith("ci") for p in stats_dir.iterdir()), "expected frozen ci* record"
        assert not list((world / "card/Newt/Cache").rglob("*.SHN")), "book must have no .SHN before Book stats"

        state_before = snapshot_tree_hashes(world / "card/Newt/State")
        stats_before = snapshot_tree_hashes(world / "card/Newt/Stats")
        (world / "card-trace.txt").unlink(missing_ok=True)
        t.boot(firmware, world, t.OPEN_STATS, extra_conf=trace_conf)
        comp_alltime = (world / "frame.pbm").read_bytes()
        assert comp_alltime not in (empty_frame, unavail_frame, newer_frame, ci_alltime), \
            "Completion-only CrossInk v2 book must render distinct loaded All time stats"
        comp_info = t.trace_stats(t.parse_trace_segments(world / "card-trace.txt")[-1])
        assert not non_cache_hint_writes(comp_info["writes"]), \
            f"Completion-only CrossInk lookup wrote forbidden path: {comp_info['writes']}"
        assert snapshot_tree_hashes(world / "card/Newt/State") == state_before
        assert snapshot_tree_hashes(world / "card/Newt/Stats") == stats_before

        t.boot(firmware, world, t.OPEN_STATS + [t.RIGHT])
        comp_tod = (world / "frame.pbm").read_bytes()
        assert comp_tod not in (comp_alltime, empty_frame, unavail_frame, newer_frame), \
            "Completion-only CrossInk book did not render a distinct loaded Time of day view"

        (world / "card-trace.txt").unlink(missing_ok=True)
        t.boot(firmware, world, t.OPEN_STATS, extra_conf=trace_conf)
        assert (world / "frame.pbm").read_bytes() == comp_alltime, \
            "Second visit to completion-only CrossInk book lost its loaded stats"
        revisit = t.trace_stats(t.parse_trace_segments(world / "card-trace.txt")[-1])
        assert not revisit["epub_reads"] and not revisit["writes"], \
            f"Second visit to completion-only CrossInk book did extra I/O: {revisit}"


def run_large_invariance_and_cancel_cases(t, firmware, small_entry_reads, unavail_frame, trace_conf):
    """Two-book invariance, 4 MB unhinted auto-lookup, latency, and Back / Right+Back /
    Power / Right+Power / timeout cancellation on X3."""
    with tempfile.TemporaryDirectory(prefix="newt-bs-4mb-") as td:
        world = Path(td)
        large_epub = world / "tmp-large.epub"
        t.write_large_epub(large_epub, payload_bytes=4 * 1024 * 1024)
        large_bytes = large_epub.read_bytes()
        large_epub.unlink()
        assert len(large_bytes) > 4 * 1024 * 1024
        t.build_read_fixture(firmware, world, epub_bytes=large_bytes)

        (world / "card-trace.txt").unlink(missing_ok=True)
        t0 = time.monotonic()
        t.boot(firmware, world, t.OPEN_STATS, extra_conf=trace_conf)
        cached_4mb_ms = (time.monotonic() - t0) * 1000.0
        large_alltime_frame = (world / "frame.pbm").read_bytes()
        large_entry = t.trace_stats(t.parse_trace_segments(world / "card-trace.txt")[-1])
        assert not large_entry["epub_reads"], f"4 MB hinted Book stats read EPUB: {large_entry['epub_reads']}"
        assert not large_entry["writes"], f"4 MB hinted Book stats wrote: {large_entry['writes']}"
        assert (len(large_entry["files"]), large_entry["read_bytes"]) == small_entry_reads, \
            f"8 KB vs 4 MB hinted entry reads differed: small={small_entry_reads} large={(len(large_entry['files']), large_entry['read_bytes'])}"

        # Add a SECOND book (`active.epub`, sorts BEFORE `sample.epub`) as the active book on Home!
        (world / "card/Newt/Books/active.epub").write_bytes(t.preview_driver.SAMPLE.read_bytes())
        t.boot(firmware, world, [t.CONFIRM, t.CONFIRM, t.RIGHT, 7, t.BACK, t.BACK])
        shutil.rmtree(world / "card/Newt/Cache", ignore_errors=True)
        state_before = snapshot_tree_hashes(world / "card/Newt/State")
        stats_before = snapshot_tree_hashes(world / "card/Newt/Stats")
        selected_before = (world / "card/Newt/State/newt-selected.nrs").read_bytes()

        OPEN_SECOND_STATS = [t.CONFIRM, t.RIGHT, t.HOLD_OPEN, t.RIGHT, t.CONFIRM]
        t.boot(firmware, world, [t.CONFIRM, t.RIGHT, t.HOLD_OPEN, t.RIGHT])
        second_details_frame = (world / "frame.pbm").read_bytes()

        # 1. Back alone AND Right+Back (leading nav must NOT mask Back or move Details focus!)
        for label, buttons in (("Back", str(t.BACK)), ("Right+Back", f"{t.RIGHT},{t.BACK}")):
            (world / "card-trace.txt").unlink(missing_ok=True)
            t.boot(firmware, world, OPEN_SECOND_STATS, extra_conf={
                **trace_conf, "card.back": "sample.epub", "card.button": buttons,
                "card.after_press": len(OPEN_SECOND_STATS),
            })
            assert (world / "frame.pbm").read_bytes() == second_details_frame, \
                f"X3 {label} during 4 MB EPUB hash did not return cleanly to Book details with Book stats focused"
            read_b = epub_read_bytes(t.parse_trace_segments(world / "card-trace.txt")[-1], "sample.epub")
            assert 0 < read_b < 512 * 1024, f"X3 {label} did not abort 4 MB hash early ({read_b} B)"
            assert not list((world / "card/Newt/Cache").rglob("*.SHN")), f"Cancelled {label} wrote .SHN"

        # 2. Power alone AND Right+Power (leading nav must NOT mask Power -> actual sleep exit + deep-sleep wake on Home!)
        for label, buttons in (("Power", str(t.POWER)), ("Right+Power", f"{t.RIGHT},{t.POWER}")):
            (world / "card-trace.txt").unlink(missing_ok=True)
            t.boot(firmware, world, OPEN_SECOND_STATS, extra_conf={
                **trace_conf, "card.back": "sample.epub", "card.button": buttons,
                "card.after_press": len(OPEN_SECOND_STATS),
            })
            exit_reason = (world / "exit.txt").read_text().strip()
            assert exit_reason == "sleep", \
                f"X3 {label} during 4 MB EPUB hash did not enter sleep (exit={exit_reason!r})"
            read_b = epub_read_bytes(t.parse_trace_segments(world / "card-trace.txt")[-1], "sample.epub")
            assert 0 < read_b < 512 * 1024, f"X3 {label} did not abort 4 MB hash early ({read_b} B)"
            assert not list((world / "card/Newt/Cache").rglob("*.SHN")), f"Cancelled {label} wrote .SHN"
            fields, _ = t.boot(firmware, world, [], boot_kind="deep-sleep")
            assert (world / "exit.txt").read_text().strip() == "idle"
            assert fields["screen"] == t.HOME, f"Deep-sleep wake after {label} during hash did not land on Home: {fields}"

        # 3. Timeout (card.slow > OPEN_BUDGET_MS) during EPUB hash OR during sd* read renders honest
        #    Statistics unavailable and writes NO .SHN (never silently publishing late Loaded/Empty)!
        for slow_target in ("sample.epub", "Stats/sd"):
            (world / "card-trace.txt").unlink(missing_ok=True)
            t.boot(firmware, world, OPEN_SECOND_STATS, extra_conf={
                **trace_conf, "card.slow": slow_target, "card.slow.ms": "20001",
                "card.after_press": len(OPEN_SECOND_STATS),
            })
            assert (world / "frame.pbm").read_bytes() == unavail_frame, \
                f"Timeout during unhinted {slow_target} did not render honest Statistics unavailable"
            assert not list((world / "card/Newt/Cache").rglob("*.SHN")), \
                f"Timed-out {slow_target} wrote .SHN"

        # 3b. Best-effort .SHN write stall on .HTM:
        #     - Stalling card-write BEFORE promote aborts promotion (NO .SHN left) while preserving already-loaded stats!
        #     - Stalling card-rename DURING promote publishes valid .SHN AND keeps UI consistently Loaded (never Unavailable)!
        t.boot(firmware, world, OPEN_SECOND_STATS, extra_conf={
            **trace_conf, "card.slow": ".HTM", "card.slow.operation": "card-write",
            "card.slow.ms": "20001", "card.after_press": len(OPEN_SECOND_STATS),
        })
        assert (world / "frame.pbm").read_bytes() == large_alltime_frame, \
            "Stalled best-effort .HTM write retracted valid already-loaded stats"
        assert not list((world / "card/Newt/Cache").rglob("*.SHN")), \
            "Timed-out .HTM write must abort before promoting .SHN"
        t.boot(firmware, world, OPEN_SECOND_STATS, extra_conf={
            **trace_conf, "card.slow": ".HTM", "card.slow.operation": "card-rename",
            "card.slow.ms": "20001", "card.after_press": len(OPEN_SECOND_STATS),
        })
        assert (world / "frame.pbm").read_bytes() == large_alltime_frame, \
            "Stalled .HTM rename contradicted published .SHN by reporting Unavailable"
        assert list((world / "card/Newt/Cache").rglob("*.SHN")), \
            "Completed .HTM rename should have published .SHN"
        shutil.rmtree(world / "card/Newt/Cache", ignore_errors=True)

        # 4. Automatic unhinted lookup of 4 MB finished book: loads stats with ZERO State/Stats/selection mutation!
        (world / "card-trace.txt").unlink(missing_ok=True)
        t0 = time.monotonic()
        t.boot(firmware, world, OPEN_SECOND_STATS, extra_conf=trace_conf)
        unhinted_4mb_ms = (time.monotonic() - t0) * 1000.0
        assert (world / "frame.pbm").read_bytes() == large_alltime_frame, \
            "4 MB unhinted finished book did not automatically load historical stats"
        unhinted_info = t.trace_stats(t.parse_trace_segments(world / "card-trace.txt")[-1])
        assert not non_cache_hint_writes(unhinted_info["writes"])
        assert snapshot_tree_hashes(world / "card/Newt/State") == state_before
        assert snapshot_tree_hashes(world / "card/Newt/Stats") == stats_before
        assert (world / "card/Newt/State/newt-selected.nrs").read_bytes() == selected_before

        # 5. Re-entering Book stats on the 4 MB book hits refreshed .SHN: 0 EPUB reads, 0 writes!
        (world / "card-trace.txt").unlink(missing_ok=True)
        t.boot(firmware, world, OPEN_SECOND_STATS, extra_conf=trace_conf)
        rehit_4mb = t.trace_stats(t.parse_trace_segments(world / "card-trace.txt")[-1])
        assert not rehit_4mb["epub_reads"] and not rehit_4mb["writes"], f"4 MB refreshed .SHN missed: {rehit_4mb}"

        # 6. Hinted fast-path sd* timeout (20,001 ms stall on Stats/sd) MUST render Statistics unavailable,
        #    never silently publishing late Loaded!
        t.boot(firmware, world, OPEN_SECOND_STATS, extra_conf={
            **trace_conf, "card.slow": "Stats/sd", "card.slow.ms": "20001",
            "card.after_press": len(OPEN_SECOND_STATS),
        })
        assert (world / "frame.pbm").read_bytes() == unavail_frame, \
            "Timeout during hinted fast-path Stats/sd read published late Loaded instead of Statistics unavailable"
        print(f"TIMING 4 MB host preview: unhinted={unhinted_4mb_ms:.1f} ms, hinted={cached_4mb_ms:.1f} ms")

    # 7. Confirm queued during a 4 MB unread EPUB hash MUST NOT open the book from an unshown Empty page!
    with tempfile.TemporaryDirectory(prefix="newt-bs-unread-confirm-") as td:
        world = Path(td)
        large_epub = world / "tmp-large.epub"
        t.write_large_epub(large_epub, payload_bytes=4 * 1024 * 1024)
        large_bytes = large_epub.read_bytes()
        large_epub.unlink()
        t.make_world(firmware, world, epub_bytes=large_bytes)
        t.boot(firmware, world, [t.CONFIRM])  # settle covers
        t.boot(firmware, world, t.OPEN_STATS)
        unread_empty_frame = (world / "frame.pbm").read_bytes()
        shutil.rmtree(world / "card/Newt/Cache", ignore_errors=True)

        fields, _ = t.boot(firmware, world, t.OPEN_STATS, extra_conf={
            "card.back": "sample.epub", "card.button": str(t.CONFIRM),
            "card.after_press": len(t.OPEN_STATS),
        })
        assert fields["screen"] == t.LIBRARY and fields["reader_open"] == "0", \
            f"Confirm queued during unread EPUB hash opened the book before Empty painted: {fields}"
        assert (world / "frame.pbm").read_bytes() == unread_empty_frame, \
            "Empty page did not stay displayed after ignoring Confirm queued during hash"
        assert not (world / "card/Newt/State/newt-selected.nrs").exists(), \
            "Confirm queued during unread EPUB hash created newt-selected.nrs"
        assert not list((world / "card/Newt/State").glob("nb*.nrs")), \
            "Confirm queued during unread EPUB hash created nb* progress"

        # Once the Empty page HAS painted, pressing Confirm opens the book normally.
        fields_open, _ = t.boot(firmware, world, t.OPEN_STATS + [t.CONFIRM])
        assert fields_open["screen"] == t.READING and fields_open["reader_open"] == "1", \
            f"Confirm after Empty page painted did not open the book: {fields_open}"
