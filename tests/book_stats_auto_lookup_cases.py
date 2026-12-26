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

        # 2. Power alone AND Right+Power (leading nav must NOT mask Power -> sleep cleanly, wake on Home!)
        for label, buttons in (("Power", str(t.POWER)), ("Right+Power", f"{t.RIGHT},{t.POWER}")):
            (world / "card-trace.txt").unlink(missing_ok=True)
            t.boot(firmware, world, OPEN_SECOND_STATS, extra_conf={
                **trace_conf, "card.back": "sample.epub", "card.button": buttons,
                "card.after_press": len(OPEN_SECOND_STATS),
            })
            read_b = epub_read_bytes(t.parse_trace_segments(world / "card-trace.txt")[-1], "sample.epub")
            assert 0 < read_b < 512 * 1024, f"X3 {label} did not abort 4 MB hash early ({read_b} B)"
            assert not list((world / "card/Newt/Cache").rglob("*.SHN")), f"Cancelled {label} wrote .SHN"
            fields, _ = t.boot(firmware, world, [])
            assert fields["screen"] == t.HOME, f"Wake after {label} during hash did not land on Home: {fields}"

        # 3. Timeout (card.slow > OPEN_BUDGET_MS) renders honest Statistics unavailable, writes NO .SHN!
        (world / "card-trace.txt").unlink(missing_ok=True)
        t.boot(firmware, world, OPEN_SECOND_STATS, extra_conf={
            **trace_conf, "card.slow": "sample.epub", "card.slow.ms": "20001",
            "card.after_press": len(OPEN_SECOND_STATS),
        })
        assert (world / "frame.pbm").read_bytes() == unavail_frame, \
            "Timeout during 4 MB EPUB hash did not render honest Statistics unavailable"
        assert not list((world / "card/Newt/Cache").rglob("*.SHN")), "Timed-out hash wrote .SHN"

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
        print(f"TIMING 4 MB host preview: unhinted={unhinted_4mb_ms:.1f} ms, hinted={cached_4mb_ms:.1f} ms")
