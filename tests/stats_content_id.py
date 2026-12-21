"""Check Model 2 Stats identity in the real reader against independent CC0 vectors."""
import hashlib
import io
import zipfile

import host_common
import preview_driver as preview
import rust_preview
from preview_reader_saved_place_test import fnv

# Independent SHA-256 of the Model 2 stream (2,261 + 2,215 units).
LANTERN = bytes.fromhex("1aa74463e19b50e50e0c6da27178a13449a059ed12213507274c057c83fb4cb4")


def repack(*, text=None, missing=False):
    out = io.BytesIO()
    with zipfile.ZipFile(preview.SAMPLE) as original, zipfile.ZipFile(out, "w") as copy:
        for name in reversed(original.namelist()):
            body = original.read(name)
            if name.endswith(".opf"):
                body = body.replace(b"</metadata>", b'<meta name="calibre:timestamp" content="0"/></metadata>')
                body = body.replace(b"two.xhtml", b"renamed.xhtml")
            if name.endswith("two.xhtml"):
                if missing:
                    continue
                name = "OEBPS/renamed.xhtml"
                body = body.replace(b"<body>", b'<body><div class="wrapper">\n')
                body = body.replace(b"</body>", b"\n</div></body>")
                if text is not None:
                    body = text
            copy.writestr(name, body, compress_type=zipfile.ZIP_DEFLATED)
    return out.getvalue()


def turn_page(firmware, world):
    preview.fresh(world)
    preview.write_conf(world, {"script.next-press-ms": "8000"})
    rust_preview.run(firmware, world, [preview.CONFIRM, preview.CONFIRM, preview.DOWN, preview.BACK])


def read(firmware, world):
    turn_page(firmware, world)
    paths = list((world / "card/Newt/Stats").glob("st*.nrs"))
    assert paths, "Missing verified label"
    path, = paths
    return path


def newest(path):
    data = path.read_bytes()
    records = [data[i + 20:i + 252] for i in range(256, len(data), 256)
               if data[i + 20:i + 24] == b"NWTL"]
    value = max(records, key=lambda record: int.from_bytes(record[8:12], "little"))
    assert value[:8] == b"NWTL\x01\0\0\0" and int.from_bytes(value[228:], "little") == fnv(value[:228])
    return value


def check_label(record, data):
    assert record[12:44] == hashlib.sha256(data).digest()
    assert record[80:80 + record[45]] == b"The Small Lantern"
    assert record[176:176 + record[46]] == b"Newt"


def capture(firmware, data):
    with host_common.native_fixture_root() as world:
        preview.first_boots(firmware, world, [preview.QUICK_START["portrait"]])
        books = world / "card/Newt/Books"
        books.mkdir(exist_ok=True)
        (books / "Book.epub").write_bytes(data)
        record = newest(read(firmware, world))
        check_label(record, data)
        return record[44], record[48:80]


def compatible_copies(firmware):
    base = preview.SAMPLE.read_bytes()
    copy = repack()
    assert base != copy
    for book in (base, copy):
        assert capture(firmware, book) == (2, LANTERN), "Wrong Model 2 identity"
    with zipfile.ZipFile(preview.SAMPLE) as original:
        chapter = original.read("OEBPS/two.xhtml")
    at = chapter.index(b"<p>") + 3
    edit = chapter[:at] + b"X" + chapter[at + 1:]
    assert edit != chapter
    model, changed = capture(firmware, repack(text=edit))
    assert model == 2 and changed not in (LANTERN, bytes(32)), "Same-length edit lost"
    picture = chapter.replace(b"</body>", b'<img src="map.jpg" alt="map"/></body>')
    expected = bytes.fromhex("7f18a2925f50cd2a7a075135607277640477e17bbb21e9c886bf00d578515ed3")
    assert capture(firmware, repack(text=picture)) == (2, expected), "Wrong picture token"
    for damaged in (repack(missing=True), repack(text=chapter[:-16])):
        assert capture(firmware, damaged) == (0, bytes(32)), "Partial spine identity"


def legacy(record):
    if record[20:24] == b"NWTL":
        record[64] = 0
        record[68:100] = bytes(32)
        record[100] = ord("X")
        record[248:252] = fnv(record[20:248]).to_bytes(4, "little")


def batch_book():
    # Repeat a resolved member across the 16-entry batch boundary.
    out = io.BytesIO()
    with zipfile.ZipFile(preview.SAMPLE) as original, zipfile.ZipFile(out, "w") as copy:
        for name in original.namelist():
            body = original.read(name)
            if name.endswith(".opf"):
                first = b'<itemref idref="one"/>'
                body = body.replace(first, first * 16)
            copy.writestr(name, body)
    return out.getvalue()


def mark_world(firmware, world, data):
    preview.world(firmware, world, preview.parse(["--library-fixture", "empty"]))
    books = world / "card/Newt/Books"
    books.mkdir(exist_ok=True, parents=True)
    (books / "Book.epub").write_bytes(data)
    preview.write_conf(world, {"script.next-press-ms": 300, "add-books.battery": 14,
                               "add-books.charging": "off", "telemetry": "sample"})


def stale_label(firmware, keys):
    with host_common.native_fixture_root() as world:
        mark_world(firmware, world, batch_book())
        # Change a ZIP timestamp in the block containing the OPF. The XML
        # and CRC remain valid, so only revision verification can reject it.
        preview.write_conf(world, {"card.edit": "/newt-sd/Newt/Books/Book.epub",
                                   "card.edit.on": "/Books/", "card.edit.offset": 10,
                                   "card.edit.after_press": len(keys), "card.trace": "/Books/"})
        rust_preview.run(firmware, world, keys)
        assert "edit " in (world / "card-trace.txt").read_text()
        if list((world / "card/Newt/Stats").glob("st*.nrs")):
            return "Saved a label from a changed revision"


def mark_finished(firmware, keys):
    expected = bytes.fromhex("a4f145b64a0caff244b5ba8018b288d2322e46eddf0114522aab7155376bd5aa")
    data = batch_book()
    with host_common.native_fixture_root() as world:
        mark_world(firmware, world, data)
        rust_preview.run(firmware, world, keys)
        path, = (world / "card/Newt/Stats").glob("st*.nrs")
        title = newest(path)
        check_label(title, data)
        assert title[44] == 0 and title[48:80] == bytes(32), "Mark waited for identity"
        after = newest(read(firmware, world))
        assert after[80:228] == title[80:228], "Cold backfill replaced the label"
        assert after[44] == 2 and after[48:80] == expected, "Idle backfill missed the second batch"

    # Stall a verified metadata block, then turn through an uncached chapter.
    with host_common.native_fixture_root() as world:
        mark_world(firmware, world, data)
        preview.write_conf(world, {"card.slow": "/Books/", "card.slow.press": len(keys),
                                   "card.slow.skip": 3, "card.trace": "/Books/", "card.trace.time": 1})
        rust_preview.run(firmware, world, (*keys, preview.BACK, *([preview.RIGHT] * 12)))
        assert "stall " in (world / "card-trace.txt").read_text()
        assert not list((world / "card/Newt/Stats").glob("st*.nrs")), "Saved an interrupted label"
        log = (world / "receipt.txt").read_text()
        if "reader_open=1" not in log or "actual_spine=0 " in log:
            return "A stopped metadata pass broke the next chapter"


def interrupted_identity(firmware):
    with host_common.native_fixture_root() as world:
        data = batch_book()
        mark_world(firmware, world, data)
        # Only the identity pass uses the spine index after the page turn.
        preview.write_conf(world, {"card.slow": ".IDX", "card.slow.press": 3,
                                   "card.trace": "/Newt/", "card.trace.calls": 1})
        turn_page(firmware, world)
        before, stall, after = (world / "card-trace.txt").read_text().partition("stall ")
        assert stall and ".IDX" in after.splitlines()[0], "Missed the identity pass"
        if "card-sync /newt-sd/Newt/Stats/st" not in before:
            return "Identity ran before the label was saved"
        path, = (world / "card/Newt/Stats").glob("st*.nrs")
        title = newest(path)
        check_label(title, data)
        assert title[44] == 0 and title[48:80] == bytes(32), "Committed an interrupted identity"


def backfill(firmware):
    with host_common.native_fixture_root() as world:
        preview.first_boots(firmware, world, [preview.QUICK_START["portrait"]])
        books = world / "card/Newt/Books"
        books.mkdir(exist_ok=True)
        (books / "Book.epub").write_bytes(preview.SAMPLE.read_bytes())
        path = read(firmware, world)
        preview.reseal_records(path, legacy)
        before = newest(path)
        assert before[44] == 0
        after = newest(read(firmware, world))
        assert after[44] == 2 and after[48:80] == LANTERN, "Skipped identity backfill"
        assert after[80:228] == before[80:228], "Replaced the saved title"
        saved = path.read_bytes()
        read(firmware, world)
        assert path.read_bytes() == saved, "Rewrote a complete record"


def controls():
    with rust_preview.dependency_control_batch(a4=True) as build:
        for name, edit, message in (
            ("chapter framing", ("phased-reader/src/phase_storage/content_id.rs",
                                 "stream.write(&spine.to_le_bytes())?;", ""), "Wrong Model 2 identity"),
            ("picture unit", ("core/src/book_semantic_index.rs", "self.push(1);", ""), "Wrong picture token"),
        ):
            broken = build([], optimize=False, dependencies=[edit])
            try:
                compatible_copies(broken)
            except AssertionError as error:
                assert message in str(error), (name, error)
            else:
                raise AssertionError(f"{name} control survived")
            print(f"PASS Stats identity negative control: {name}", flush=True)
    for name, old, new, check, expected in (
        ("receipt lost", "revision.producer_receipt_live()", "false", compatible_copies, "Missing verified label"),
        ("legacy ignored", "if !title.has_identity()", "if false", backfill, "Skipped identity backfill"),
    ):
        broken = rust_preview.control([("reader_stats_title.rs", old, new)], a4=True, optimize=False)
        try:
            check(broken)
        except AssertionError as error:
            assert expected in str(error), (name, error)
        else:
            raise AssertionError(f"{name} control survived")
        print(f"PASS Stats identity negative control: {name}", flush=True)
