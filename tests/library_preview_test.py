"""Library on the real firmware built for the host, with only CC0 books.

The preview (tools/rust_preview.py) runs rust/firmware over C fakes; each
call is a new card. Fields come from the firmware's own DEV USB replies:
STATUS screen (4 reading, 6 Library, 0 Home, 3 sleeping), DIAG
library_count/library_selected, and the open book's actual_character and
current_book (its identity). These are host facts, not hardware evidence.
"""
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import zipfile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
from gate_tier import negative_controls
from host_common import png_from_pbm
import preview_driver
from preview_reader_reimport_test import selected_book_id
import rust_preview

READING, LIBRARY, HOME, SLEEPING = "4", "6", "0", "3"


def firmware_of(binary: Path) -> Path:
    if binary.is_file():
        match = re.search(r'--firmware "([^"]+)"', binary.read_text(errors="ignore"))
        if match:
            return Path(match.group(1))
    return rust_preview.FIRMWARE


def write_opf_epub(path: Path, opf: bytes) -> None:
    with zipfile.ZipFile(preview_driver.SAMPLE) as src, zipfile.ZipFile(path, "w", zipfile.ZIP_STORED) as dst:
        for info in src.infolist():
            dst.writestr(info, opf if info.filename == "OEBPS/content.opf" else src.read(info))


def opf_entity_expansion_refusal(firmware: Path) -> None:
    """Entity-expansion OPFs take the exact existing ParseError refusal path and
    notice text on the real firmware, while a plain OPF >16 KiB still opens."""
    base_opf = zipfile.ZipFile(preview_driver.SAMPLE).read("OEBPS/content.opf")

    def run_single_book(opf: bytes):
        with tempfile.TemporaryDirectory(prefix="newt-opf-limits-") as td:
            directory = Path(td)
            preview_driver.first_boots(firmware, directory, [preview_driver.SKIP_QUICK_START])
            books = directory / "card/Newt/Books"
            books.mkdir(parents=True, exist_ok=True)
            write_opf_epub(books / "Synthetic Book.epub", opf)
            preview_driver.fresh(directory)
            preview_driver.play(firmware, directory, [preview_driver.CONFIRM, preview_driver.CONFIRM])
            frame = (directory / "frame.pbm").read_bytes()
            png_from_pbm(frame)
            fields = dict(re.findall(r"([a-z_]+)=(\d+)", (directory / "receipt.txt").read_text()))
            return frame, fields

    decl, sep, rest = base_opf.partition(b"<package")
    assert sep == b"<package"
    items = "".join(
        f'<item id="extra-{i:03d}" href="one.xhtml" media-type="application/xhtml+xml"/>'
        for i in range(300)
    ).encode()
    large_plain = base_opf.replace(b"</manifest>", items + b"</manifest>", 1)
    assert len(large_plain) > 22_000
    _, plain_fields = run_single_book(large_plain)
    assert plain_fields["screen"] == READING and plain_fields["reader_open"] == "1", plain_fields

    malformed_frame, malformed_fields = run_single_book(b"<package><")
    assert malformed_fields["screen"] == LIBRARY and malformed_fields["reader_open"] == "0", malformed_fields

    unit = b"x" * 1024
    nested_dtd = b"<!DOCTYPE package [<!ENTITY a '" + unit + b"'><!ENTITY b '" + b"&a;" * 32 + b"'>]>"
    flat_dtd = b"<!DOCTYPE package [<!ENTITY a '" + unit + b"'>]>"
    assert b"The Small Lantern" in rest and b'<item id="one"' in rest
    bombs = (
        decl + nested_dtd + sep + rest.replace(b"The Small Lantern", b"&b;" * 32, 1),
        decl + flat_dtd + sep + rest.replace(b"The Small Lantern", b"&a;" * 1024, 1),
        decl + nested_dtd + sep + rest.replace(b'<item id="one"', b'<item id="one" title="' + b"&b;" * 32 + b'"', 1),
    )
    for bomb in bombs:
        assert b"&a;" in bomb or b"&b;" in bomb
        frame, fields = run_single_book(bomb)
        assert fields["screen"] == LIBRARY and fields["reader_open"] == "0", fields
        assert frame == malformed_frame, "entity-expansion OPF must take the exact ParseError refusal screen and notice"


def previewer(binary):
    def preview(screen="library", actions=None, fixture="healthy", orientation="portrait"):
        command = [str(binary), "--screen", screen, "--library-fixture", fixture,
                   "--reader-orientation", orientation]
        if actions is not None:
            command += ["--actions", actions]
        result = subprocess.run(command, check=True, capture_output=True)
        png_from_pbm(result.stdout)
        fields = dict(re.findall(r"([a-z_]+)=(\d+)", result.stderr.decode()))
        return result.stdout, fields
    return preview


def selection_problem(binary):
    """Library opens the selected book: the second starts at its first
    character after the first was read, and the first keeps its own place."""
    preview = previewer(binary)
    _, first = preview(actions="activate,next")
    _, second = preview(actions="activate,next,back,activate,next,activate")
    # One world: read the first, open the second, then return to the first.
    _, again = preview(actions="activate,next,back,activate,next,activate,back,activate,previous,activate")
    if second["current_book"] == first["current_book"] or second["actual_character"] != "0":
        return "the second book did not open at its start"
    if again["current_book"] != first["current_book"] or again["actual_character"] != first["actual_character"]:
        return "the first book did not resume its own place"


HOLD_OPEN = 254  # Hold Confirm for 600 ms through the physical input producer.
DETAILS = [1, HOLD_OPEN]
PROMPT = DETAILS + [3, 3, 1]
REMOVE = PROMPT + [3, 1]


def shelf(firmware, world, path="Newt/Books/sample.epub"):
    preview_driver.world(firmware, world, preview_driver.parse(["--library-fixture", "empty", "--telemetry", "sample"]))
    book = world / "card" / path
    book.parent.mkdir(parents=True, exist_ok=True)
    book.write_bytes(preview_driver.SAMPLE.read_bytes())
    return book


NOON = (2026, 11, 3, 12, 0)


def fields_of(world):
    return dict(re.findall(r"([a-z_]+)=(\d+)", (world / "receipt.txt").read_text()))


def boot(firmware, world, keys):
    preview_driver.fresh(world)
    preview_driver.set_clock(world, False, NOON)
    rust_preview.run(firmware, world, keys)
    return fields_of(world)


def centered_add_books(firmware, a4=False):
    # The ink may have asymmetric side bearings. Check the actual caption on
    # initial paint and after focus moves in both directions.
    for keys in ([1], [1, 2], [1, 2, 3]):
        with tempfile.TemporaryDirectory() as td:
            world = Path(td)
            preview_driver.world(firmware, world, preview_driver.parse(["--library-fixture", "four"]), a4)
            rust_preview.run(firmware, world, keys)
            _, geometry, data = (world / "frame.pbm").read_bytes().split(b"\n", 2)
            width = int(geometry.split()[0])
            center, top = (158, 362) if a4 else (146, 334)
            ink = [x for x in range(center - 96, center + 96)
                   if any(data[(y * width + x) // 8] & (128 >> (x % 8)) for y in range(top, top + 28))]
            assert ink and abs(ink[0] + ink[-1] + 1 - 2 * center) <= 4, f"caption off center after {keys}"


def details_preview(firmware):
    with tempfile.TemporaryDirectory() as td:
        world = Path(td)
        book = shelf(firmware, world)
        boot(firmware, world, [1])  # Finish idle cover generation before tracing.
        preview_driver.write_conf(world, {"card.trace": "/Books/sample.epub", "card.trace.reads": 1})
        boot(firmware, world, [1])
        trace = world / "card-trace.txt"
        assert not trace.exists() or "read " not in trace.read_text(), "shelf read the EPUB"
        boot(firmware, world, [1, 2, 1])
        add = (world / "frame.pbm").read_bytes()
        boot(firmware, world, [1, 2, HOLD_OPEN])
        assert add == (world / "frame.pbm").read_bytes(), "hold changed Add books"
        assert boot(firmware, world, DETAILS)["screen"] == LIBRARY, "hold opened the book"
        assert "read " in trace.read_text(), "hold did not inspect the EPUB"
        page = (world / "frame.pbm").read_bytes()
        boot(firmware, world, PROMPT)
        assert book.exists() and page != (world / "frame.pbm").read_bytes()
        boot(firmware, world, PROMPT + [1])
        assert book.exists() and page == (world / "frame.pbm").read_bytes(), "Cancel was not the default"
        assert boot(firmware, world, DETAILS + [1])["reader_open"] == "1"
    with tempfile.TemporaryDirectory() as td:
        world = Path(td)
        book = shelf(firmware, world, "Elsewhere/sample.epub")
        boot(firmware, world, REMOVE)
        assert book.exists(), "removed an EPUB outside Books"


def bounded_description(firmware):
    def render(text):
        with tempfile.TemporaryDirectory() as td:
            world = Path(td)
            book = shelf(firmware, world)
            with zipfile.ZipFile(book) as archive:
                opf = archive.read("OEBPS/content.opf")
            description = b"<dc:description/> <dc:description>" + text + b"</dc:description>"
            write_opf_epub(book, opf.replace(b"</metadata>", description + b"</metadata>"))
            assert boot(firmware, world, DETAILS)["screen"] == LIBRARY
            return (world / "frame.pbm").read_bytes()

    plain = render(b"A quiet harbour")
    assert plain == render(b"&lt;p&gt;A <em>quiet</em> harbour&lt;/p&gt;"), "description markup visible"
    assert plain != render(b"Another harbour"), "description not shown"
    assert render(b"A" + b" " * 512 + b"B") == render(b"A" + b" " * 512 + b"C"), "description past capture limit"


def refused_close(firmware):
    with tempfile.TemporaryDirectory(prefix="newt-refused-close-") as td:
        world = Path(td)
        book = shelf(firmware, world)
        preview_driver.write_conf(world, {"store.refuse": "card-close:/newt-sd/Newt/Books/sample.epub$", "store.refuse.after": 6})
        assert boot(firmware, world, REMOVE)["library_count"] == "1"
        assert book.read_bytes() == preview_driver.SAMPLE.read_bytes()
    with tempfile.TemporaryDirectory(prefix="newt-refused-sel-") as td:
        world = Path(td)
        book = shelf(firmware, world)
        boot(firmware, world, [1, 1, 0])
        state_dir = world / "card/Newt/State"
        state_dir.chmod(0o555)
        try:
            assert boot(firmware, world, REMOVE)["library_count"] == "1"
            assert book.read_bytes() == preview_driver.SAMPLE.read_bytes(), "unlinked EPUB when selection clear failed"
        finally:
            state_dir.chmod(0o755)


def retained_book(firmware):
    with tempfile.TemporaryDirectory() as td:
        world = Path(td)
        book = shelf(firmware, world)
        root = world / "card/Newt"
        boot(firmware, world, [1, 1, 3, 7, 3, 0])
        records = [*root.glob("State/nb*.nrs"), *root.glob("Stats/*.nrs")]
        before = {p: p.read_bytes() for p in records}
        assert any(p.name.startswith("nb") for p in records) and any(p.name.startswith("st") for p in records)
        cover = root / "Covers/sample.epub.nlc"
        pending = cover.with_suffix(".nlc.tmp")
        stage = cover.with_suffix(".cover-stage.tmp")
        stage.write_bytes(b"interrupted")
        pending.write_bytes(b"unfinished")
        assert cover.exists()
        assert boot(firmware, world, REMOVE + [0])["current_book"] == "0", "active book still selected"
        assert not book.exists() and not cover.exists() and not pending.exists() and not stage.exists(), "removal incomplete"
        home = (world / "frame.pbm").read_bytes()
        boot(firmware, world, [])
        assert (world / "frame.pbm").read_bytes() == home, "cold boot restored deleted book"
        assert before == {p: p.read_bytes() for p in records}, "removal changed reading history or progress"
        book.write_bytes(preview_driver.SAMPLE.read_bytes())
        reopened = boot(firmware, world, [1, 1])
        assert reopened["reader_open"] == "1" and int(reopened["actual_character"]) > 0
        assert set(records) == {*root.glob("State/nb*.nrs"), *root.glob("Stats/*.nrs")}, "duplicate records"


SELECTED = "card/Newt/State/newt-selected.nrs"
SELECTION_WRITE = "card-write:/newt-sd/Newt/State/newt-selected"
READ, POWER = 0, 6  # From Home: Back opens Read.


def start(firmware, world, cold, keys, refuse=""):
    """Run `keys` from a warm wake, or from a cold boot, which has no RTC
    memory. The card refuses writes that match `refuse`."""
    if cold:
        (world / "retained.bin").unlink(missing_ok=True)
    preview_driver.write_conf(world, {"store.refuse": refuse})
    preview_driver.fresh(world)
    preview_driver.set_clock(world, False, NOON)
    rust_preview.run(firmware, world, keys, "power-on" if cold else "deep-sleep")


def current(firmware, world, cold):
    """Home's frame and the book its Read opens (None when none opens), from
    starts of copies of `world`."""
    with tempfile.TemporaryDirectory() as td:
        home, read = (Path(shutil.copytree(world, Path(td) / name)) for name in ("home", "read"))
        start(firmware, home, cold, ())
        start(firmware, read, cold, (READ,))
        fields = fields_of(read)
        opened = fields["screen"] == READING and fields["reader_open"] == "1"
        return (home / "frame.pbm").read_bytes(), fields["current_book"] if opened else None


def refused_removal(firmware):
    """The card refuses to remove the current book or one of its records: the
    book stays, and stays current, however the device next starts."""
    for locked in ("Books/sample.epub", "State/newt-resume.nrs", "State/newt-selected.nrs"):
        for refuse in ("", SELECTION_WRITE):
            with tempfile.TemporaryDirectory(prefix="newt-refused-removal-") as td:
                world = Path(td)
                book = shelf(firmware, world)
                boot(firmware, world, [1, 1, 0])
                expected = current(firmware, world, True)
                assert expected[1] == selected_book_id(world)
                (world / "card/Newt" / locked).chmod(0o444)
                case = f"{locked}, {'refused' if refuse else 'accepted'} save"
                if not refuse:
                    # Power can go before any sleep.
                    assert boot(firmware, world, REMOVE)["library_count"] == "1", f"{case}: removal did not fail"
                    assert current(firmware, world, True) == expected, f"{case}: power loss forgot the current book"
                    # Reading on in the same boot still saves the place, which
                    # the next boot opens unless the resume record is locked.
                    with tempfile.TemporaryDirectory() as copy:
                        reading = Path(shutil.copytree(world, Path(copy) / "world"))
                        boot(firmware, reading, [*REMOVE, 0, READ, 3, 3, 7])
                        place = boot(firmware, reading, [READ] if "resume" in locked else [])
                    assert int(place["actual_character"]) > 0, f"{case}: reading on lost the place"
                start(firmware, world, True, [*REMOVE, 0, POWER], refuse)
                assert book.read_bytes() == preview_driver.SAMPLE.read_bytes(), case
                if locked.startswith("Books/"):
                    assert (world / SELECTED).exists() != bool(refuse), f"{case}: the fixture did not reach its state"
                assert current(firmware, world, False) == expected, f"{case}: warm wake forgot the current book"
                # The next sleep saves what the card refused before.
                start(firmware, world, False, [POWER])
                assert current(firmware, world, True) == expected, f"{case}: cold boot forgot the current book"


def removed_stale_selection(firmware):
    """The card still names the first book, because it refused to save the
    choice of the second. Removing the first must not leave it selected."""
    for refuse in ("", SELECTION_WRITE):
        with tempfile.TemporaryDirectory(prefix="newt-stale-selection-") as td:
            world = Path(td)
            book = shelf(firmware, world)
            with zipfile.ZipFile(book) as archive:
                opf = archive.read("OEBPS/content.opf")
            write_opf_epub(book.with_name("second.epub"), opf.replace(b"Lantern", b"Harbour"))
            # The second book has a saved place, so its next wake has nothing to
            # recover and Books can remove a book.
            start(firmware, world, True, [1, 5, 1, 3, 3, 0, POWER])
            start(firmware, world, True, [1, 1, 0, POWER])
            first = selected_book_id(world)
            start(firmware, world, False, [1, 5, 1, 0, POWER], SELECTION_WRITE)
            second = current(firmware, world, False)[1]
            assert selected_book_id(world) == first and second not in (None, first), "the second book's save did not fail"
            start(firmware, world, False, [*REMOVE, 0, POWER], refuse)
            assert not book.exists(), "the first book was not removed"
            if refuse:
                assert not (world / SELECTED).exists(), "the card still selects the removed book"
                assert current(firmware, world, False)[1] == second, "warm wake lost the second book"
                start(firmware, world, False, [POWER])
            assert current(firmware, world, True)[1] == second, "cold boot lost the second book"


def interrupted_removal(firmware):
    for removed in (False, True):
        with tempfile.TemporaryDirectory() as td:
            world = Path(td)
            book = shelf(firmware, world)
            fault = ({"card.remove.read": "Books/sample.epub", "card.remove.after_press": len(REMOVE)} if removed else
                     {"card.edit": "/newt-sd/Newt/Books/sample.epub", "card.edit.on": "Books/sample.epub",
                      "card.edit.after_press": len(REMOVE)})
            preview_driver.write_conf(world, fault)
            boot(firmware, world, REMOVE)
            if removed:
                assert (world / "removed-card/Newt/Books/sample.epub").read_bytes() == preview_driver.SAMPLE.read_bytes()
            else:
                assert book.exists(), "removed a same-size replacement"
                assert book.read_bytes() != preview_driver.SAMPLE.read_bytes()


def write_large_epub(path: Path, payload_bytes: int = 4 * 1024 * 1024, title: bytes = b"The Small Lantern") -> None:
    """Synthetic multi-megabyte CC0 EPUB with large stored and deflated payloads
    placed both before and after a deflated OEBPS/content.opf."""
    half = payload_bytes // 2
    with zipfile.ZipFile(preview_driver.SAMPLE) as src, zipfile.ZipFile(path, "w") as dst:
        infos = src.infolist()
        for info in infos:
            if info.filename == "mimetype":
                dst.writestr(info, src.read(info), compress_type=zipfile.ZIP_STORED)
        dst.writestr("OEBPS/payload-before.bin", b"A" * half, compress_type=zipfile.ZIP_STORED)
        for info in infos:
            if info.filename != "mimetype":
                data = src.read(info)
                if info.filename == "OEBPS/content.opf":
                    assert b"The Small Lantern" in data
                    data = data.replace(b"The Small Lantern", title, 1)
                mode = zipfile.ZIP_DEFLATED if info.filename in ("META-INF/container.xml", "OEBPS/content.opf") else zipfile.ZIP_STORED
                dst.writestr(info, data, compress_type=mode)
        dst.writestr("OEBPS/payload-after.bin", b"B" * half, compress_type=zipfile.ZIP_STORED)
        dst.writestr("OEBPS/payload-deflated.bin", (b"0123456789abcdef" * 4096), compress_type=zipfile.ZIP_DEFLATED)


def write_padded_deflate_opf_epub(path: Path, pad_blocks: int = 110_000) -> None:
    """Synthetic CC0 EPUB whose OEBPS/content.opf has tiny uncompressed size
    but >500 KiB of valid empty DEFLATE stored blocks before the real stream."""
    import struct
    import zlib
    with zipfile.ZipFile(preview_driver.SAMPLE) as src:
        entries = [(info.filename, src.read(info)) for info in src.infolist()]
    local_parts = []
    central_parts = []
    offset = 0
    for name, raw in entries:
        name_b = name.encode("utf-8")
        crc = zlib.crc32(raw) & 0xFFFFFFFF
        if name == "OEBPS/content.opf":
            method = 8
            co = zlib.compressobj(level=6, method=zlib.DEFLATED, wbits=-15)
            # Empty non-final stored DEFLATE blocks (5 bytes each, 0 output bytes)
            comp = b"\x00\x00\x00\xff\xff" * pad_blocks + co.compress(raw) + co.flush()
        else:
            method = 0
            comp = raw
        local = struct.pack(
            "<IHHHHHIIIHH", 0x04034B50, 20, 0, method, 0, 0, crc, len(comp), len(raw), len(name_b), 0
        ) + name_b + comp
        central = struct.pack(
            "<IHHHHHHIIIHHHHHII",
            0x02014B50, 20, 20, 0, method, 0, 0, crc, len(comp), len(raw),
            len(name_b), 0, 0, 0, 0, 0, offset,
        ) + name_b
        local_parts.append(local)
        central_parts.append(central)
        offset += len(local)
    cd = b"".join(central_parts)
    eocd = struct.pack("<IHHHHIIH", 0x06054B50, 0, 0, len(entries), len(entries), len(cd), offset, 0)
    path.write_bytes(b"".join(local_parts) + cd + eocd)


def traced_epub_read_bytes(world: Path, epub_suffix: str) -> int:
    rows = (world / "card-trace.txt").read_text().splitlines()
    reads = [int(r.split()[1]) for r in rows if r.startswith("read-bytes ") and r.endswith(epub_suffix)]
    assert len(reads) == sum(1 for r in rows if r.startswith("read ") and r.endswith(epub_suffix)), (
        "incomplete EPUB read-byte trace"
    )
    return sum(reads)


def large_epub_read_budget(firmware):
    """Opening Book details and removing a >4 MiB EPUB read strictly O(1) bytes
    and still refuse same-size replacements in the head, middle, or tail windows."""
    budget = 64 * 1024
    with tempfile.TemporaryDirectory(prefix="newt-large-details-") as td:
        world = Path(td)
        preview_driver.world(firmware, world, preview_driver.parse(["--library-fixture", "empty", "--telemetry", "sample"]))
        book = world / "card/Newt/Books/large.epub"
        book.parent.mkdir(parents=True, exist_ok=True)
        write_large_epub(book)
        original = book.read_bytes()
        size = len(original)
        assert size > 4 * 1024 * 1024
        boot(firmware, world, [1])  # Finish idle cover generation before tracing.
        shelf_frame = (world / "frame.pbm").read_bytes()

        preview_driver.write_conf(world, {"card.trace": "/Books/large.epub", "card.trace.reads": 1, "card.trace.bytes": 1})
        trace = world / "card-trace.txt"
        assert boot(firmware, world, DETAILS)["screen"] == LIBRARY
        details_frame = (world / "frame.pbm").read_bytes()
        assert details_frame != shelf_frame, "Book details did not open for large EPUB"
        inspect_bytes = traced_epub_read_bytes(world, "/Books/large.epub")
        assert 0 < inspect_bytes <= budget, f"Book details inspect exceeded O(1) read budget: {inspect_bytes} > {budget}"

        # Confirm deflated OPF metadata actually rendered (not silent filename fallback).
        with tempfile.TemporaryDirectory(prefix="newt-large-title-") as alt_td:
            alt_world = Path(alt_td)
            preview_driver.world(firmware, alt_world, preview_driver.parse(["--library-fixture", "empty", "--telemetry", "sample"]))
            alt_book = alt_world / "card/Newt/Books/large.epub"
            alt_book.parent.mkdir(parents=True, exist_ok=True)
            write_large_epub(alt_book, title=b"The Quiet Harbour")
            assert boot(firmware, alt_world, DETAILS)["screen"] == LIBRARY
            assert (alt_world / "frame.pbm").read_bytes() != details_frame, "deflated OPF metadata did not render"

        # Confirm same-size edits in head, middle, and tail abort removal on >12 KiB files.
        for label, offset in (("head", 0), ("middle", size // 2), ("tail", size - 1)):
            with tempfile.TemporaryDirectory(prefix=f"newt-large-edit-{label}-") as edit_td:
                edit_world = Path(edit_td)
                preview_driver.world(firmware, edit_world, preview_driver.parse(["--library-fixture", "empty", "--telemetry", "sample"]))
                edit_book = edit_world / "card/Newt/Books/large.epub"
                edit_book.parent.mkdir(parents=True, exist_ok=True)
                edit_book.write_bytes(original)
                preview_driver.write_conf(edit_world, {
                    "card.edit": "/newt-sd/Newt/Books/large.epub",
                    "card.edit.on": "Books/large.epub",
                    "card.edit.after_press": len(REMOVE),
                    "card.edit.offset": offset,
                })
                boot(firmware, edit_world, REMOVE)
                assert edit_book.exists(), f"removed a same-size large replacement ({label})"
                with edit_book.open("rb") as f:
                    f.seek(offset)
                    assert f.read(1) != original[offset:offset + 1], f"card.edit did not mutate {label} byte"

        trace.unlink(missing_ok=True)
        assert boot(firmware, world, REMOVE)["library_count"] == "0"
        assert not book.exists(), "large EPUB was not removed"
        total_bytes = traced_epub_read_bytes(world, "/Books/large.epub")
        remove_bytes = total_bytes - inspect_bytes
        assert 0 < remove_bytes <= budget, f"Book details remove exceeded O(1) read budget: {remove_bytes} > {budget}"
        assert total_bytes <= 2 * budget, f"Book details inspect+remove exceeded O(1) read budget: {total_bytes}"

    # Oversized compressed OPF stream (tiny uncompressed size) must fall back to filename
    # details without scanning its compressed payload, and remain removable from Details.
    with tempfile.TemporaryDirectory(prefix="newt-padded-opf-") as td:
        world = Path(td)
        preview_driver.world(firmware, world, preview_driver.parse(["--library-fixture", "empty", "--telemetry", "sample"]))
        book = world / "card/Newt/Books/padded.epub"
        book.parent.mkdir(parents=True, exist_ok=True)
        write_padded_deflate_opf_epub(book)
        padded_size = book.stat().st_size
        assert padded_size > 500 * 1024
        boot(firmware, world, [1])
        preview_driver.write_conf(world, {"card.trace": "/Books/padded.epub", "card.trace.reads": 1, "card.trace.bytes": 1})
        assert boot(firmware, world, DETAILS)["screen"] == LIBRARY
        padded_details = (world / "frame.pbm").read_bytes()
        padded_bytes = traced_epub_read_bytes(world, "/Books/padded.epub")
        assert 0 < padded_bytes <= budget, f"Padded compressed OPF exceeded O(1) read budget: {padded_bytes} > {budget}"
        (world / "card-trace.txt").unlink(missing_ok=True)
        assert boot(firmware, world, REMOVE)["library_count"] == "0"
        assert not book.exists(), "oversized OPF book did not open removable Details fallback"
        padded_remove = traced_epub_read_bytes(world, "/Books/padded.epub") - padded_bytes
        assert 0 < padded_remove <= budget, f"Padded compressed OPF remove exceeded O(1) read budget: {padded_remove} > {budget}"
        # Compare against a same-name, same-size metadata-free file to prove exact fallback rendering.
        book.write_bytes(b"X" * padded_size)
        assert boot(firmware, world, DETAILS)["screen"] == LIBRARY
        assert (world / "frame.pbm").read_bytes() == padded_details, "oversized OPF did not render filename fallback"


RELEASE = "this.selection.release_book(store, &name, &mut |store, record| store.remove(record))"


def removal_controls():
    full_file_hash = (
        "{ use newt_phased_reader::imported_revision::RevisionHasher; "
        "let mut h = unsafe { crate::reader_hash::MbedHasher::new(None) }; "
        "if !h.begin() { return None; } "
        "source.blocks(&mut scratch[..8192], &mut |c| h.update(c))?; "
        "if !h.finish(&mut current) { return None; } }"
    )
    for check, file, old, new, reason in (
        (interrupted_removal, "reader_book_details.rs", "deleting && current != self.fingerprint", "false", "same-size"),
        (retained_book, "reader_book_details.rs", "if !release()", "if false && !release()", "cold boot"),
        (refused_removal, "reader_book_details.rs", RELEASE,
         "{ let flags = this.selection.flags(); let released = " + RELEASE
         + "; *this.selection.flags_mut() = flags; released }", "forgot the current book"),
        (removed_stale_selection, "reader_book_details.rs", RELEASE,
         "(!this.selection.selects(&name) || " + RELEASE + ")", "still selects the removed book"),
        (large_epub_read_budget, "reader_book_details.rs",
         "fingerprint(&mut source, scratch, &mut current)?;", full_file_hash, "read budget"),
    ):
        try:
            check(rust_preview.control([(file, old, new)], optimize=False))
        except AssertionError as error:
            assert reason in str(error), error
        else:
            raise AssertionError(f"removal control survived: {reason}")
        print(f"PASS removal control: {reason}")


def main():
    binary = Path(sys.argv[1]) if len(sys.argv) == 2 else rust_preview.cli(rust_preview.build())
    preview = previewer(binary)
    # Flags are fixture data, applied before any press whatever their order.
    late = subprocess.run([str(binary), "--actions", "next", "--reader-orientation", "portrait",
                           "--library-fixture", "four", "--screen", "library"], check=True, capture_output=True)
    early = subprocess.run([str(binary), "--library-fixture", "four", "--screen", "library", "--actions", "next",
                            "--reader-orientation", "portrait"], check=True, capture_output=True)
    assert (late.stdout, late.stderr) == (early.stdout, early.stderr)

    initial, fields = preview()
    assert fields["screen"] == LIBRARY and fields["library_count"] == "2" and fields["library_selected"] == "0"
    focused, fields = preview(actions="next")
    assert fields["library_selected"] == "1" and focused != initial
    tile, tile_fields = preview(actions="previous")
    assert tile != initial and tile_fields["library_selected"] == "0"
    assert tile_fields["library_count"] == "2"
    assert preview(actions="previous,previous")[0] == tile
    assert preview(actions="previous,next")[0] == initial
    add_books, add_fields = preview(actions="previous,activate")
    assert add_fields["screen"] == LIBRARY and add_books != tile
    assert preview(actions="previous,activate,back")[0] == tile
    assert preview(actions="next,next")[0] == focused
    assert preview(actions="next,previous")[0] == initial
    assert preview(screen="home", actions="activate")[0] == initial
    problem = selection_problem(binary)
    assert problem is None, problem
    for orientation in ("portrait", "landscape-ccw"):
        for focus in ("", "next,"):
            page, fields = preview(actions=focus + "activate", orientation=orientation)
            assert fields["screen"] == READING and fields["reader_open"] == "1"
            assert fields["actual_character"] == "0"
            assert page.split(b"\n", 2)[1] == (b"528 792" if orientation == "portrait" else b"792 528")
            turned, fields = preview(actions=focus + "activate,next", orientation=orientation)
            assert turned != page and int(fields["actual_character"]) > 0
            home_page, home_fields = preview(actions=focus + "activate,next,back", orientation=orientation)
            assert home_fields["screen"] == HOME and home_fields["reader_open"] == "0"
            assert home_page != preview(screen="home", orientation=orientation)[0]
            # Home's Read resumes the book Library opened, at its own place.
            resumed, resumed_fields = preview(actions=focus + "activate,next,back,read", orientation=orientation)
            assert resumed == turned and resumed_fields["actual_character"] == fields["actual_character"]
            assert resumed_fields["current_book"] == fields["current_book"]
            sleeping, sleep_fields = preview(actions=focus + "activate,next,sleep", orientation=orientation)
            assert sleeping != turned
            awake, wake_fields = preview(actions=focus + "activate,next,sleep,wake", orientation=orientation)
            assert awake == turned and wake_fields["actual_character"] == fields["actual_character"]
    home, fields = preview(actions="back")
    assert fields["screen"] == HOME
    states = {initial}
    for fixture in ("empty", "unavailable"):
        card, fields = preview(fixture=fixture)
        assert fields["library_count"] == "0" and card not in states
        states.add(card)
        assert preview(fixture=fixture, actions="next,previous")[0] == card
        assert preview(fixture=fixture, actions="back")[1]["screen"] == HOME
    for arguments in (("--library-fixture", "private"), ("--library-fixture",)):
        rejected = subprocess.run([str(binary), *arguments], capture_output=True)
        assert rejected.returncode == 2 and not rejected.stdout
    four, fields = preview(fixture="four")
    no_covers = preview(fixture="no-covers")[0]
    cover_fault = preview(fixture="cover-fault")[0]
    assert fields["library_count"] == "4" and four != no_covers and four != cover_fault
    assert cover_fault != no_covers
    for fixture, count in (("four", 4), ("sparse", 5)):
        focused, fields = preview(fixture=fixture, actions=",".join(["next"] * (count + 3)))
        assert int(fields["library_selected"]) == count - 1
        assert preview(fixture=fixture, actions=",".join(["next"] * count + ["previous"] * (count - 1)))[0] \
            == preview(fixture=fixture)[0]
    assert preview(fixture="shelf")[1]["library_count"] == "61"
    loading, fields = preview(fixture="loading")
    assert loading not in states and loading != initial
    assert preview(fixture="long-title")[1]["library_count"] == "1"
    opf_entity_expansion_refusal(firmware_of(binary))
    centered_add_books(firmware_of(binary))
    details_preview(firmware_of(binary))
    bounded_description(firmware_of(binary))
    refused_close(firmware_of(binary))
    retained_book(firmware_of(binary))
    refused_removal(firmware_of(binary))
    removed_stale_selection(firmware_of(binary))
    interrupted_removal(firmware_of(binary))
    large_epub_read_budget(firmware_of(binary))
    if negative_controls(__file__):
        removal_controls()
        # The control opens the first book whatever Library selected.
        control = rust_preview.build(edits=[("reader_image_work.rs",
            "self.open_candidate_image(home, ui, logical, &mut events, index)",
            "self.open_candidate_image(home, ui, logical, &mut events, { let _ = index; 0 })")])
        assert selection_problem(rust_preview.cli(control)) is not None, \
            "the selection check passes when Library ignores it"
    print("PASS: Library grid, focus, the selected book's open and resume, sleep/wake, and empty/fault/loading cards"
          " on the firmware host build")


if __name__ == "__main__":
    main()
