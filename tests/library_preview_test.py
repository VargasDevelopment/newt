"""Library on the real firmware built for the host, with only CC0 books.

The preview (tools/rust_preview.py) runs rust/firmware over C fakes; each
call is a new card. Fields come from the firmware's own DEV USB replies:
STATUS screen (4 reading, 6 Library, 0 Home, 3 sleeping), DIAG
library_count/library_selected, and the open book's actual_character and
current_book (its identity). These are host facts, not hardware evidence.
"""
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import zipfile

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
from gate_tier import negative_controls
from host_common import png_from_pbm
import preview_driver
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
PROMPT = DETAILS + [3, 1]
REMOVE = PROMPT + [3, 1]


def shelf(firmware, world, path="Newt/Books/sample.epub"):
    preview_driver.world(firmware, world, preview_driver.parse(["--library-fixture", "empty", "--telemetry", "sample"]))
    book = world / "card" / path
    book.parent.mkdir(parents=True, exist_ok=True)
    book.write_bytes(preview_driver.SAMPLE.read_bytes())
    return book


def boot(firmware, world, keys):
    preview_driver.fresh(world)
    preview_driver.set_clock(world, False, (2026, 11, 3, 12, 0))
    rust_preview.run(firmware, world, keys)
    return dict(re.findall(r"([a-z_]+)=(\d+)", (world / "receipt.txt").read_text()))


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


def interrupted_removal(firmware):
    for removed in (False, True):
        with tempfile.TemporaryDirectory() as td:
            world = Path(td)
            book = shelf(firmware, world)
            fault = ({"card.remove.read": "Books/sample.epub", "card.remove.after_press": 6} if removed else
                     {"card.edit": "/newt-sd/Newt/Books/sample.epub", "card.edit.on": "Books/sample.epub",
                      "card.edit.after_press": 6})
            preview_driver.write_conf(world, fault)
            boot(firmware, world, REMOVE)
            if removed:
                assert (world / "removed-card/Newt/Books/sample.epub").read_bytes() == preview_driver.SAMPLE.read_bytes()
            else:
                assert book.exists(), "removed a same-size replacement"
                assert book.read_bytes() != preview_driver.SAMPLE.read_bytes()


def removal_controls():
    for check, file, old, new, reason in (
        (interrupted_removal, "reader_book_details.rs", "deleting && digest != self.digest", "false", "same-size"),
        (retained_book, "reader_book_details.rs", "if clear_selection",
         "if false && clear_selection", "cold boot"),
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
    interrupted_removal(firmware_of(binary))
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
