# SPDX-License-Identifier: MIT
"""Shared preview boot, fixture, trace, and wire helpers for Book stats tests."""
from pathlib import Path
import hashlib
import re
import struct
import sys
import zlib

ROOT = Path(__file__).resolve().parents[1]
for _dir in (str(ROOT / "tools"), str(ROOT / "tests")):
    if _dir not in sys.path:
        sys.path.insert(0, _dir)

import preview_driver
import rust_preview
from library_preview_test import DETAILS, HOLD_OPEN, HOME, LIBRARY, READING, write_large_epub

BACK, CONFIRM, LEFT, RIGHT, UP, DOWN, POWER = 0, 1, 2, 3, 4, 5, 6
OPEN_STATS = DETAILS + [RIGHT, CONFIRM]  # Books -> Hold Confirm -> Next (Book stats) -> Confirm

HINT_WRITE_RE = re.compile(
    r"^(?:card-write|card-create|card-unlink|card-rename)\s+"
    r"/newt-sd/Newt/Cache/Imported/[A-Za-z0-9]{8}\.(?:SHN|HTM|HBK)$"
)


def fnv1a(data: bytes) -> int:
    h = 0x811c9dc5
    for b in data:
        h = ((h ^ b) * 0x01000193) & 0xffffffff
    return h


def fnv1a64(data: bytes) -> int:
    h = 14695981039346656037
    for b in data:
        h = ((h ^ b) * 1099511628211) & 0xffffffffffffffff
    return h


def crc32(data: bytes) -> int:
    return zlib.crc32(data) & 0xffffffff


def crc32c(data: bytes) -> int:
    crc = 0xffffffff
    for b in data:
        crc ^= b
        for _ in range(8):
            crc = (crc >> 1) ^ (0x82f63b78 if (crc & 1) else 0)
    return crc ^ 0xffffffff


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


def boot(firmware, world, keys, clock=(2026, 11, 3, 12, 0), clock_unset=False, extra_conf=None, boot_kind="power-on"):
    preview_driver.fresh(world)
    preview_driver.set_clock(world, clock_unset, clock)
    (world / "fixture.conf").unlink(missing_ok=True)
    preview_driver.write_conf(world, {"telemetry": "sample", **(extra_conf or {})})
    _, serial = rust_preview.run(firmware, world, keys, boot_kind=boot_kind)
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
    for ts in sessions:
        boot(firmware, world, [CONFIRM, CONFIRM, RIGHT, 7, RIGHT, 7, BACK, BACK], clock=ts)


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
        elif line.startswith(("card-write ", "card-create ", "card-unlink ", "card-rename ")):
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
