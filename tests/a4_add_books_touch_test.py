#!/usr/bin/env python3
"""Drive A4 in-process Add books (0 reboots) with raw panel contacts: Done,
Stop, cancelling Stop by Back, a safe Home return, Books catalog refresh and
reading-position preservation, repeated visits + follow-up Wi-Fi, interrupted
upload retry, remount-error safety, fail-closed teardown, contacts that must
expire or wait for their page, and a Finishing page that offers no way out."""
from pathlib import Path
import argparse
import io
import os
import re
import struct
import sys
import zipfile
import zlib

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / "tools"), str(ROOT / "rust/host/preview")]
from gate_tier import negative_controls
import host_common
import preview_driver
import rust_preview
from a4_touch_journey_test import SETTINGS_Y, ink, native_ink, panel_tap
import update_fixtures

# Home's Books tile, the Add books tile, then its Start row.
START = [panel_tap(*point) for point in ((112, 658), (120, 250), (200, 680))]
# From Books: the Add books tile, then its Start row.
REOPEN_ADD_BOOKS = [panel_tap(*point) for point in ((120, 250), (200, 680))]
BACK = panel_tap(45, 100)
# The page's own Confirm row: Stop on the Stop prompt, Books on the summary.
ROW = panel_tap(200, 712)
# A contact that lands without lifting, and the lift, each a separate step.
# The panel starts a contact after a clean lift.
DOWN = (*BACK[:2], 0)
LIFT = (65535, 0, 0)
HOME_TAP = (0x03a0, 0x0020, 16)
HOME_HOLD = (0x03a0, 0x1020, 712)
# The top-left action in the title band.
BACK_LABEL = (24, 88, 128, 152)
# Reviewed glyphs in this rectangle only, including the chevron for Back.
DONE_CRC, STOP_CRC, BACK_CRC = 0x4376BA3E, 0x5B4FBBBA, 0x940B7279
# Left alone, the summary waits 5 s at the soonest; a tap returns sooner.
AT_ONCE_MS = 5_000
BOOK = "card/Newt/Books/The Small Lantern.epub"
LANTERN = (ROOT / "tests/fixtures/the-small-lantern.epub").read_bytes()
CONTROL_PARTS = ("1/2", "2/2")


def receipt_screen(world):
    receipt = (world / "receipt.txt").read_text() if (world / "receipt.txt").exists() else ""
    matches = re.findall(r"^STATUS screen=(\d+) ", receipt, re.MULTILINE)
    return matches[-1] if matches else ""


def boot_transfer(firmware, world, scenario, steps, files=(), *, skip_setup=False, prefix=START, **conf):
    """Start Add books by touch in one boot (0 reboots) under the fake's
    `scenario` with extra `files` in the world, playing `prefix + steps`."""
    if not skip_setup:
        rust_preview.run(firmware, world, preview_driver.SKIP_QUICK_START)
    shifted = dict(conf)
    for key in ("add-books.upload-at", "add-books.body-at", "card.remove-at", "touch.queue", "refresh.touch"):
        if key in shifted:
            shifted[key] = shifted[key] + len(prefix)
    preview_driver.write_conf(world, shifted)
    for path, data in files:
        (world / path).parent.mkdir(parents=True, exist_ok=True)
        (world / path).write_bytes(data)
    all_steps = [*prefix, *steps]
    (world / "touch.txt").write_text("".join(f"{x} {y} {ms}\n" for x, y, ms in all_steps))
    for stale in world.glob("before-touch-*.bin"):
        stale.unlink()
    os.environ["NEWT_PREVIEW_ADD_BOOKS"] = scenario
    try:
        return rust_preview.boot(firmware, world, list(range(10, 10 + len(all_steps))), "power-on")
    finally:
        del os.environ["NEWT_PREVIEW_ADD_BOOKS"]


def visit(firmware, steps, files=(), **conf):
    """Play `steps` in a single-boot transfer that waits on them. Returns the
    panel before each step, how long the summary stood before returning to Books
    (None if it did not return to Books), what the visit replied and whether the
    book landed."""
    with host_common.native_fixture_root() as world:
        reason, left = boot_transfer(firmware, world, "touch", steps, files, **{
            "card.trace": "panel", "card.trace.panel": 1, "card.trace.time": 1, "script.next-press-ms": 1000, **conf})
        assert not left, f"the visit ended {reason} with {len(left)} steps left"
        log = (world / "serial.log").read_text() if (world / "serial.log").exists() else ""
        shots = [world / f"before-touch-{len(START) + step}.bin" for step in range(1, len(steps) + 1)]
        frames = [shot.read_bytes() if shot.exists() else None for shot in shots]
        replies = (world / "http.txt").read_text() if (world / "http.txt").exists() else ""
        added = (world / BOOK).exists()
        if reason != "idle" or "Newt restarting" in log or receipt_screen(world) != "6":
            return frames, None, replies, added
        paints = [int(ms) for ms, op in re.findall(r"^(\d+) (binary-\w+) ",
                  (world / "card-trace.txt").read_text(), re.MULTILINE)]
        assert len(paints) >= 2, paints
        return frames, paints[-1] - paints[-2], replies, added


def region(panel, left, top, right, bottom):
    # Portrait (x, y) maps to (y, 551 - x) on the native 768 x 552 panel.
    assert top % 8 == bottom % 8 == 0
    return b"".join(panel[row * 96 + top // 8:row * 96 + bottom // 8] for row in range(552 - right, 552 - left))


def title_action(panel):
    return zlib.crc32(region(panel, *BACK_LABEL))


def done_then_books(firmware):
    (join, summary), waited, _, added = visit(firmware, [BACK, ROW])
    assert summary != join, "the Done tap did not leave Join"
    assert title_action(join) == DONE_CRC, "Join should show Done"
    assert not added
    assert waited is not None and waited < AT_ONCE_MS, f"the Books row did not return at once ({waited} ms)"


def stop(firmware):
    # Stop while the book is still arriving, then at the save gate, where the
    # whole book waits on the prompt before it is renamed in.
    for body_at in (9, 1):
        (receiving, prompt, summary), waited, replies, added = visit(
            firmware, [BACK, ROW, ROW], **{"add-books.upload-at": 0, "add-books.body-at": body_at})
        assert prompt != receiving, "the Stop tap did not ask to stop"
        assert title_action(receiving) == STOP_CRC, "Receiving should show Stop"
        assert title_action(prompt) == BACK_CRC, "the Stop prompt should show < Back"
        assert summary not in (receiving, prompt), "the Stop row did not stop"
        assert '"interrupted"' in replies and not added, "the Stop row did not stop the send"
        assert waited is not None and waited < AT_ONCE_MS, f"the Books row did not return at once ({waited} ms)"


def cancel_stop(firmware):
    (receiving, prompt, join, _), waited, replies, added = visit(
        firmware, [BACK, BACK, BACK, ROW], **{"add-books.upload-at": 0, "add-books.body-at": 2})
    assert prompt != receiving, "the Back tap did not ask to stop"
    assert '"added"' in replies and added, "Back on the Stop prompt did not let the book finish"
    assert join not in (receiving, prompt) and waited is not None, "the visit did not return to Join, then Books"


def return_home(firmware):
    for steps in ([HOME_TAP], [BACK, HOME_TAP], [BACK, HOME_HOLD]):
        with host_common.native_fixture_root() as world:
            transfer = steps[-1] == HOME_HOLD
            conf = {"add-books.upload-at": 0, "add-books.body-at": 2} if transfer else {}
            reason, left = boot_transfer(firmware, world, "touch", steps, **conf)
            log = (world / "serial.log").read_text() if (world / "serial.log").exists() else ""
            assert reason == "idle" and not left and "Newt restarting" not in log and "Newt add books:" in log, (
                "Home did not end the visit"
            )
            if transfer:
                assert (world / BOOK).exists(), "Home interrupted the transfer"
            assert receipt_screen(world) == "0", f"Home did not return to Home (screen={receipt_screen(world)!r})"
    # Returning Home after Add books unmounts the card must remount before Home reads its cover.
    with host_common.native_fixture_root() as world:
        seed_existing_book_progress(firmware, world, book=epub_with_cover())
        reason, left = boot_transfer(firmware, world, "touch", [HOME_TAP], skip_setup=True)
        log = (world / "serial.log").read_text()
        assert reason == "idle" and not left and "Newt restarting" not in log, (reason, left)
        assert receipt_screen(world) == "0", receipt_screen(world)
        covers = [line for line in log.splitlines() if line.startswith("HOME_COVER ")]
        assert covers and "step=7 ready=1 painted=1" in covers[-1], f"Home lost book cover after Add books: {covers}"


def blocked(firmware):
    # A book's checks and reply block the loop, and Join's repaint would void
    # a tap aimed at the page before it. Stop tapped meanwhile still ends the
    # visit, whatever became of the book, and so does Back on Receiving.
    copy = (BOOK, LANTERN)
    slow = ("add-books-admission.txt", b"t")
    checked, answered, bad = {"add-books.tail-ms": 1500}, {"add-books.reply-ms": 1500}, {"add-books.invalid": 1}
    stop_steps = [BACK, ROW, ROW]
    for name, steps, files, conf, reply in (
            ("Stop as a failing book is checked", stop_steps, (), {**checked, **bad}, '"why"'),
            ("Stop as a slow book is checked", stop_steps, (slow,), checked, '"interrupted"'),
            ("Stop as a copy is checked", stop_steps, (copy,), checked, '"same"'),
            ("Stop as a failing book is answered", stop_steps, (), {**answered, **bad}, '"why"'),
            ("Back as a book is answered", [BACK, ROW], (), {**answered, "add-books.body-at": 0}, '"added"')):
        _, waited, replies, _ = visit(firmware, steps, files, **{
            "add-books.upload-at": 0, "add-books.body-at": 1, **conf})
        assert reply in replies, f"{name}: the book ended {replies!r}"
        assert waited is not None and waited < AT_ONCE_MS, f"{name} did not end the visit"


def queued_taps(firmware):
    # Two Back taps land before the loop polls: the first asks to stop, and the
    # second waits for the page it asked for instead of dismissing it unseen.
    (receiving, _, prompt, _), waited, replies, added = visit(
        firmware, [BACK, BACK, ROW, ROW], **{"add-books.upload-at": 0, "add-books.body-at": 9, "touch.queue": 1})
    assert prompt != receiving, "a queued second tap dismissed the Stop prompt"
    assert '"interrupted"' in replies and not added and waited is not None, "the Stop row did not stop the send"


def stale_before_paint(firmware):
    # A finger lands on Join's Back, the send starts and Receiving takes the
    # panel, then the finger lifts: that contact belongs to Join. Steps come
    # quickly so the contact stays a tap, not a hold.
    quick = {"script.next-press-ms": 200}
    _, waited, _, added = visit(firmware, [LIFT, DOWN, LIFT, ROW], **quick)
    assert waited is not None and not added, "the held contact was not a tap on Join's Back"
    (_, join, receiving, _, _), waited, replies, added = visit(
        firmware, [LIFT, DOWN, LIFT, BACK, ROW], **{**quick, "add-books.upload-at": 2, "add-books.body-at": 3})
    assert receiving != join, "the send did not start under the finger"
    assert '"added"' in replies and added, "a contact from Join stopped the send on Receiving"
    assert waited is not None, "a contact from Join raised Stop on Receiving"


def stale_during_paint(firmware):
    # A whole tap on Back while Receiving refreshes; the reader has not seen it.
    _, waited, replies, added = visit(
        firmware, [BACK, BACK, ROW], **{"add-books.upload-at": 0, "add-books.body-at": 1, "refresh.touch": 2})
    assert '"added"' in replies and added, "a contact during the Receiving refresh stopped the send"
    assert waited is not None, "a contact during the Receiving refresh raised Stop"


def finishing(firmware):
    # Finishing keeps the book it is saving: unlike Receiving, it offers no Back.
    for scenario, shows_back in (("receiving", True), ("finishing", False)):
        with host_common.native_fixture_root() as world:
            reason, _ = boot_transfer(firmware, world, scenario, [])
            assert reason == "freeze", f"{scenario} did not hold its page"
            back = ink((world / "frame.pbm").read_bytes(), *BACK_LABEL) > 0
            assert back == shows_back, f"{scenario} {'lost' if shows_back else 'offers'} its Back"


def epub_with_cover():
    """Copy the CC0 fixture with a minimal 8-bit grayscale PNG cover."""
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    rows = b"".join(b"\0" + bytes(((x + y) & 0xff) for x in range(144)) for y in range(188))
    cover = (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">IIBBBBB", 144, 188, 8, 0, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(rows, 9))
        + chunk(b"IEND", b"")
    )
    out = io.BytesIO()
    with zipfile.ZipFile(io.BytesIO(LANTERN), "r") as src, zipfile.ZipFile(out, "w") as dst:
        for info in src.infolist():
            data = src.read(info.filename)
            if info.filename == "OEBPS/content.opf":
                item = b'<item id="cover" href="cover.png" media-type="image/png" properties="cover-image"/>'
                assert b"</manifest>" in data
                data = data.replace(b"</manifest>", item + b"</manifest>", 1)
            dst.writestr(info, data)
        dst.writestr("OEBPS/cover.png", cover, compress_type=zipfile.ZIP_STORED)
    return out.getvalue()


def seed_existing_book_progress(firmware, world, book=LANTERN):
    """Put Existing.epub on the card, advance to page 2, and return to Home."""
    rust_preview.run(firmware, world, preview_driver.SKIP_QUICK_START)
    books = world / "card/Newt/Books"
    books.mkdir(parents=True, exist_ok=True)
    (books / "Existing.epub").write_bytes(book)
    # Home -> Books -> Existing.epub -> Next page -> Back to Home.
    _, log = rust_preview.run(firmware, world, [1, 1, 5, 0])
    pages = [line for line in log.splitlines() if line.startswith("Reader page:")]
    assert len(pages) >= 2 and "spine=0 page=1 " in pages[-1], f"failed to advance Existing.epub: {pages}"
    progress, = (world / "card/Newt/State").glob("nb*.nrs")
    resume = world / "card/Newt/State/newt-resume.nrs"
    return (books / "Existing.epub").read_bytes(), progress.read_bytes(), resume.read_bytes(), pages[-1]


def in_process_catalog_and_reading_position(firmware):
    """0-reboot Add books refreshes Books catalog immediately and keeps saved reading position."""
    with host_common.native_fixture_root() as world:
        book_bytes, progress_bytes, resume_bytes, saved_page = seed_existing_book_progress(firmware, world)
        # Single boot: Books -> Add books -> Start (upload Lantern) -> Done -> Books -> Back to Home -> Read.
        steps = [BACK, ROW, BACK, panel_tap(276, 483)]
        reason, left = boot_transfer(firmware, world, "touch", steps, skip_setup=True, **{
            "add-books.upload-at": 0, "add-books.body-at": 0, "script.next-press-ms": 1000,
        })
        log = (world / "serial.log").read_text()
        assert reason == "idle" and not left, f"in-process Add books failed: {reason}, left={left}"
        assert "Newt restarting" not in log, "in-process Add books unexpectedly restarted"
        assert (world / BOOK).exists(), "uploaded book missing from card"
        libraries = [line for line in log.splitlines() if line.startswith("LIBRARY ")]
        assert len(libraries) >= 2 and "result=ok books=2 " in libraries[-1], (
            f"catalog did not refresh with uploaded book: {libraries}"
        )
        assert saved_page in log, f"saved reading position was not restored: {saved_page!r}"
        progress, = (world / "card/Newt/State").glob("nb*.nrs")
        assert (world / "card/Newt/Books/Existing.epub").read_bytes() == book_bytes
        assert progress.read_bytes() == progress_bytes
        assert (world / "card/Newt/State/newt-resume.nrs").read_bytes() == resume_bytes


def repeated_visits_and_followup_wifi(firmware):
    """Two back-to-back Add books visits + follow-up Settings Wi-Fi scan in one boot (0 reboots)."""
    with host_common.native_fixture_root() as world:
        rust_preview.run(firmware, world, preview_driver.SKIP_QUICK_START)
        steps = [
            BACK, ROW,                          # Finish visit 1 -> Books
            *REOPEN_ADD_BOOKS, BACK, ROW,       # Visit 2 -> Books
            BACK,                               # Home
            panel_tap(440, 658),                # Settings
            panel_tap(220, SETTINGS_Y["Wifi"]), # Wi-Fi (scans automatically)
            BACK,                               # Back to Settings
        ]
        reason, left = boot_transfer(firmware, world, "touch", steps, skip_setup=True, **{
            "add-books.upload-at": 0, "add-books.body-at": 0,
            "add-books.book-name": "First.epub", "add-books.book-name-2": "Second.epub",
            "wifi.networks": "-50,1,Tower 7", "update.trace": 1, "script.next-press-ms": 1000,
        })
        log = (world / "serial.log").read_text()
        assert reason == "idle" and not left, f"repeated visits failed: {reason}, left={left}"
        assert "Newt restarting" not in log, "repeated visits restarted"
        assert (world / "card/Newt/Books/First.epub").exists() and (world / "card/Newt/Books/Second.epub").exists()
        libraries = [line for line in log.splitlines() if line.startswith("LIBRARY ")]
        assert any("result=ok books=1 " in line for line in libraries) and "result=ok books=2 " in libraries[-1], libraries
        assert "Newt Wi-Fi scan: error 0" in log, "follow-up Wi-Fi scan failed after Add books"
        assert receipt_screen(world) == "2", f"did not land on Settings after Wi-Fi: {receipt_screen(world)!r}"
        trace = (world / "update-trace.txt").read_text().splitlines()
        assert [line for line in trace if line.startswith("console ")] == ["console withhold"], trace
        ab = [line for line in trace if line.startswith("add-books ")]
        one = ["add-books open", "add-books stop", "add-books wipe", "add-books deinit",
               "add-books destroy", "add-books delete", "add-books unmount"]
        assert ab == one + one, f"unexpected repeated teardown trace: {ab}"


def interrupted_upload_and_retry(firmware):
    """Interrupted send leaves existing books & progress intact and retry succeeds in-process."""
    with host_common.native_fixture_root() as world:
        book_bytes, progress_bytes, resume_bytes, _ = seed_existing_book_progress(firmware, world)
        reason, left = boot_transfer(firmware, world, "touch", [BACK, ROW], skip_setup=True, **{
            "add-books.upload-at": 0, "add-books.body-at": 0,
            "add-books.retry": 1, "add-books.book-name": "Retry.epub",
            "script.next-press-ms": 1000,
        })
        log = (world / "serial.log").read_text()
        replies = (world / "http.txt").read_text() if (world / "http.txt").exists() else ""
        assert reason == "idle" and not left and "Newt restarting" not in log, (reason, left)
        assert '"interrupted"' in replies and '"added"' in replies, replies
        assert (world / "card/Newt/Books/Retry.epub").read_bytes() == LANTERN
        incoming = world / "card/Newt/Incoming"
        assert not incoming.exists() or not list(incoming.iterdir()), "leftover staging files in Incoming"
        libraries = [line for line in log.splitlines() if line.startswith("LIBRARY ")]
        assert len(libraries) >= 2 and "result=ok books=2 " in libraries[-1], libraries
        progress, = (world / "card/Newt/State").glob("nb*.nrs")
        assert (world / "card/Newt/Books/Existing.epub").read_bytes() == book_bytes
        assert progress.read_bytes() == progress_bytes
        assert (world / "card/Newt/State/newt-resume.nrs").read_bytes() == resume_bytes


def remount_error_fails_safely(firmware):
    """Card removal / remount failure on return to Books fails safely without corrupting state."""
    with host_common.native_fixture_root() as world:
        book_bytes, progress_bytes, resume_bytes, _ = seed_existing_book_progress(firmware, world)
        # card.remove-at=1 (shifted by len(START)=3 -> step 4, right when ROW triggers return to Books).
        reason, left = boot_transfer(firmware, world, "touch", [BACK, ROW], skip_setup=True, **{
            "card.remove-at": 1, "update.trace": 1, "script.next-press-ms": 1000,
        })
        log = (world / "serial.log").read_text()
        assert reason == "idle" and not left and "Newt restarting" not in log, (reason, left)
        assert receipt_screen(world) == "6", f"expected safe Books no-card screen, got {receipt_screen(world)!r}"
        trace = (world / "update-trace.txt").read_text().splitlines()
        assert "add-books unmount" in trace, trace
        progress, = (world / "card/Newt/State").glob("nb*.nrs")
        assert (world / "card/Newt/Books/Existing.epub").read_bytes() == book_bytes
        assert progress.read_bytes() == progress_bytes
        assert (world / "card/Newt/State/newt-resume.nrs").read_bytes() == resume_bytes


def unstarted(firmware):
    wait = {"script.next-press-ms": 500, "script.final-settle-ms": 6000}
    with host_common.native_fixture_root() as world:
        boot_transfer(firmware, world, "failed", [START[-1]], **wait)
        no_network = (world / "before-touch-4.bin").read_bytes()
    body = (24, 152, 528, 648)
    footer = (24, 648, 528, 752)
    assert native_ink(no_network, *footer), "NoNetwork missing its return note"
    # Fail at entry (step 2), then after Start (step 3). Only entry can retry.
    for name, entry, visit_fault in (
        ("Charge", {"a4.battery.sequence": "80,80,10,80"}, {"a4.battery.sequence": "80,80,80,80,10"}),
        ("Paused", {"add-books.space-fail-step": 2}, {"add-books.space-fail-step": 3}),
    ):
        with host_common.native_fixture_root() as world:
            reason, left = boot_transfer(firmware, world, "touch", [BACK], **entry)
            assert reason == "idle" and not left and receipt_screen(world) == "6", name
            prompt = (world / "before-touch-3.bin").read_bytes()
            ready = (world / "before-touch-4.bin").read_bytes()
            assert title_action(prompt) == BACK_CRC and native_ink(prompt, 36, 662, 516, 714), name
            assert region(prompt, *body) != region(ready, *body), f"{name} retry did not change the page"
            assert "Newt update mode start:" not in (world / "serial.log").read_text(), name
        with host_common.native_fixture_root() as world:
            reason, left = boot_transfer(firmware, world, "touch", [START[-1]], **visit_fault, **wait)
            log = (world / "serial.log").read_text()
            assert "Newt update mode start:" in log and "Newt restarting" not in log, name
            assert reason == "idle" and not left and receipt_screen(world) == "6", name
            notice = (world / "before-touch-4.bin").read_bytes()
            assert region(ready, *body) == region((world / "before-touch-3.bin").read_bytes(), *body), name
            assert region(notice, *body) == region(prompt, *body), f"{name} guidance changed"
            assert not native_ink(notice, *BACK_LABEL), f"{name} notice shows Back"
            assert region(notice, *footer) == region(no_network, *footer), f"{name} should only show the return note"


def failed_open_drains_presses(firmware):
    """A physical press made on the NoNetwork wait page must not leak onto Books."""
    with host_common.native_fixture_root() as world:
        rust_preview.run(firmware, world, preview_driver.SKIP_QUICK_START)
        preview_driver.write_conf(world, {"script.next-press-ms": 500, "script.final-settle-ms": 6000})
        (world / "touch.txt").write_text("".join(f"{x} {y} {ms}\n" for x, y, ms in START))
        os.environ["NEWT_PREVIEW_ADD_BOOKS"] = "failed"
        try:
            # Physical Back (0) queued during the 5 s NoNetwork wait; if leaked, Books would back out to Home (screen=0).
            reason, left = rust_preview.boot(firmware, world, [10, 11, 12, 0], "power-on")
        finally:
            del os.environ["NEWT_PREVIEW_ADD_BOOKS"]
        log = (world / "serial.log").read_text() if (world / "serial.log").exists() else ""
        assert reason == "idle" and not left and "Newt restarting" not in log, (reason, left)
        assert receipt_screen(world) == "6", f"press during NoNetwork leaked onto Books (screen={receipt_screen(world)!r})"


def summary_double_press_does_not_leak(firmware):
    """An extra physical Back queued on the summary must be drained instead of backing Books out to Home."""
    with host_common.native_fixture_root() as world:
        # Refresh 1: Home, 2: Books, 3: Add books intro, 4: Join, 5: Results.
        # Two physical Backs (0, 0) arrive together on Results; the first leaves
        # Results and the second must be drained instead of backing Books to Home.
        reason, left = boot_transfer(firmware, world, "touch", [BACK], **{
            "script.next-press-ms": 500, "refresh.press": 5, "card.button": "0,0",
        })
        log = (world / "serial.log").read_text() if (world / "serial.log").exists() else ""
        assert reason == "idle" and not left and "Newt restarting" not in log, (reason, left)
        assert receipt_screen(world) == "6", f"extra summary press leaked onto Books (screen={receipt_screen(world)!r})"


def reuseaddr_source_guard(_firmware):
    """In-process S3 listeners must set SO_REUSEADDR before bind() so quick second visits never hit EADDRINUSE."""
    source = (ROOT / "rust/salamander/add-books/native/network.cpp").read_text()
    matches = re.findall(r"setsockopt\(net\.listener,\s*SOL_SOCKET,\s*SO_REUSEADDR,\s*&reuse,\s*sizeof\(reuse\)\)\s*==\s*0", source)
    assert len(matches) == 2, f"expected SO_REUSEADDR in both AP and STA listeners, found {len(matches)}"
    for idx in [m.start() for m in re.finditer(r"SO_REUSEADDR", source)]:
        bind_pos = source.find("bind(net.listener", idx)
        assert bind_pos > idx and bind_pos - idx < 220, "SO_REUSEADDR must precede bind(net.listener, ...)"


def teardown_fail_closed(firmware):
    """Every dirty teardown fault forces panel-sleep + restart; clean teardown returns in-process."""
    for fault in ("", "init", "stop", "wipe", "deinit", "netif", "loop", "fence"):
        with host_common.native_fixture_root() as world:
            conf = {"add-books.fail": fault, "wifi.fail": fault, "update.trace": 1, "card.trace": "panel",
                    "card.trace.panel": 1, "script.next-press-ms": 1000}
            reason, left = boot_transfer(firmware, world, "touch", [BACK, ROW], **conf)
            trace = (world / "update-trace.txt").read_text().splitlines()
            assert [line for line in trace if line.startswith("console ")] == ["console withhold"], (
                f"console protection missing for fault={fault!r}: {trace}"
            )
            ab = [line for line in trace if line.startswith("add-books ")]
            if fault == "":
                log = (world / "serial.log").read_text()
                assert reason == "idle" and not left and "Newt restarting" not in log, (
                    f"clean teardown did not return in-place: {(reason, left)}"
                )
                assert receipt_screen(world) == "6", f"clean teardown missed Books: {receipt_screen(world)!r}"
                assert ab == ["add-books open", "add-books stop", "add-books wipe", "add-books deinit",
                              "add-books destroy", "add-books delete", "add-books unmount"], (
                    f"clean teardown out of order: {ab}"
                )
            else:
                if fault != "init":
                    assert ab[:3] == ["add-books open", "add-books stop", "add-books wipe"], (
                        f"driver config clear did not run before deinit for fault={fault!r}: {ab}"
                    )
                assert reason == "restart", f"dirty teardown {fault!r} did not fail closed to restart: {reason}"
                panel = [line.split()[0] for line in (world / "card-trace.txt").read_text().splitlines()]
                assert panel[-1:] == ["sleep"], f"restart for {fault!r} skipped panel sleep: {panel[-3:]}"
                rust_preview.boot(firmware, world, [], "software")
                assert receipt_screen(world) == "6", f"fail-closed restart for {fault!r} did not recover to Books"


def paint_failure_restarts(firmware):
    """A failed binary refresh on Join (radio on) or Results (radio off) fails closed to restart."""
    for name, fail_at, steps, expected_ab in (
        ("Join", 4, [], ["add-books open", "add-books stop", "add-books wipe",
                         "add-books deinit", "add-books destroy", "add-books delete"]),
        ("Results", 5, [BACK], ["add-books open", "add-books stop", "add-books wipe",
                                "add-books deinit", "add-books destroy", "add-books delete",
                                "add-books unmount"]),
    ):
        with host_common.native_fixture_root() as world:
            conf = {"panel.update.fail-at": fail_at, "update.trace": 1, "card.trace": "panel",
                    "card.trace.panel": 1, "script.next-press-ms": 500}
            reason, _ = boot_transfer(firmware, world, "touch", steps, **conf)
            trace = (world / "update-trace.txt").read_text().splitlines()
            ab = [line for line in trace if line.startswith("add-books ")]
            assert reason == "restart", f"{name} paint failure did not restart: {reason}"
            assert ab == expected_ab, f"{name} paint failure teardown mismatch: {ab}"
            panel = [line.split()[0] for line in (world / "card-trace.txt").read_text().splitlines()]
            assert panel[-1:] == ["sleep"], f"{name} paint failure skipped panel sleep: {panel[-3:]}"


CASES = (
    ("Done and Books", done_then_books),
    ("Stop", stop),
    ("cancel Stop", cancel_stop),
    ("return Home", return_home),
    ("input while a book blocks", blocked),
    ("queued taps", queued_taps),
    ("stale before paint", stale_before_paint),
    ("stale during paint", stale_during_paint),
    ("Finishing", finishing),
    ("in-process catalog & reading position", in_process_catalog_and_reading_position),
    ("repeated visits & follow-up Wi-Fi", repeated_visits_and_followup_wifi),
    ("interrupted upload & retry", interrupted_upload_and_retry),
    ("remount error safety", remount_error_fails_safely),
    ("interactive entry and timed notices", unstarted),
    ("failed open drains presses", failed_open_drains_presses),
    ("summary double press does not leak", summary_double_press_does_not_leak),
    ("SO_REUSEADDR source guard", reuseaddr_source_guard),
    ("fail-closed teardown", teardown_fail_closed),
    ("paint failure restarts", paint_failure_restarts),
)

CONTROLS_PART_1 = (
    ("tap dispatch", done_then_books,
     ("add_books.rs", "self.ui.take_panel(self.events)?", "None?"),
     "Done tap did not leave"),
    ("Stop row", stop,
     ("add_books/screens.rs", 'page.confirm_row(b"Stop", || CONFIRM_ROW_TOP);', ""),
     "Stop row did not stop"),
    ("Books row", done_then_books,
     ("add_books/screens.rs", 'page.confirm_row(b"Books", || CONFIRM_ROW_TOP);', ""),
     "Books row did not return"),
    ("save gate", stop,
     ("add_books.rs", "                    if self.battery_cut_due() { return false; }\n"
      "                    if self.drain_confirm_buttons(attempt, position, total, added) { return false; }\n",
      "                    if self.battery_cut_due() { return false; }\n"),
     "Stop row did not stop"),
    ("input while a book blocks", blocked,
     ("add_books.rs", "let stopped = panel.exit || panel.idle() || panel.reader_leaves(false);",
      "let stopped = panel.exit || panel.idle();"),
     "did not end the visit"),
    ("one tap per page", queued_taps,
     ("add_books.rs", "        self.ui.suspend_touch(self.events.control);\n", ""),
     "dismissed the Stop prompt"),
    ("Home key", return_home,
     ("add_books.rs", "self.home_requested.fill(true);", "self.home_requested.fill(false);"),
     "Home did not end the visit"),
)

CONTROLS_PART_2 = (
    ("Finishing Back", finishing,
     ("add_books/screens.rs", "Self::Finishing(_) | Self::NoNetwork => SystemButtons::none(),",
      'Self::Finishing(_) | Self::NoNetwork => SystemButtons::back_only(b"Stop"),'),
     "finishing offers its Back"),
    ("driver config clear", teardown_fail_closed,
     ("add_books/visit.rs", "    let driver_wiped = network.clear_driver_config();\n",
      "    let driver_wiped = true;\n"),
     "clean teardown"),
    ("SessionExit fail-closed", teardown_fail_closed,
     ("add_books/visit.rs",
      "        if teardown(network, panel.join, panel.frame, panel.paint_failed)\n"
      "            != newt_c3_board::wifi_session::ExitAction::ReturnInPlace",
      "        if teardown(network, panel.join, panel.frame, panel.paint_failed)\n"
      "            == newt_c3_board::wifi_session::ExitAction::MandatoryReboot"),
     "did not fail closed to restart"),
    ("console withhold", teardown_fail_closed,
     ("app_startup.rs", "            newt_c3_board::withhold_console();",
      "            newt_c3_board::allow_reading_crash_output();"),
     "console protection missing"),
    ("catalog refresh", in_process_catalog_and_reading_position,
     ("app_runtime/run_loop.rs",
      "                crate::update_mode::Destination::Books => enter_books(home, ui, reader, logical, events),\n",
      "                crate::update_mode::Destination::Books => {},\n"),
     "catalog did not refresh"),
    ("summary press drain", summary_double_press_does_not_leak,
     ("add_books/visit.rs", "        drain_inputs(panel.ui, panel.events);\n", ""),
     "extra summary press leaked"),
    ("Home cover remount", return_home,
     ("update_ui/visit.rs", "        let _ = ui.bus.board.ensure_sd_mounted();\n", ""),
     "Home lost book cover after Add books"),
)


def run_cases():
    firmware = rust_preview.build(a4=True)
    for _, case in CASES:
        case(firmware)
    print("PASS A4 Add books transfer touch:", ", ".join(name for name, _ in CASES), flush=True)


def run_control_list(controls):
    for name, case, edit, expected in controls:
        control = rust_preview.control([edit], a4=True, optimize=False)
        try:
            case(control)
        except AssertionError as error:
            assert expected in str(error), (name, error)
        else:
            raise AssertionError(f"{name} negative control survived")
        print(f"PASS A4 Add books negative control: {name}", flush=True)


def run_controls(part=None):
    ran = 0
    if part in (None, "1/2"):
        run_control_list(CONTROLS_PART_1)
        ran += len(CONTROLS_PART_1)
    if part in (None, "2/2"):
        run_control_list(CONTROLS_PART_2)
        ran += len(CONTROLS_PART_2)
        # Without frame epochs a tap counts wherever it lands, whatever was showing.
        with rust_preview.dependency_control_batch(a4=True) as build:
            no_epochs = build([], dependencies=[
                ("salamander/input/touch_dispatch.rs",
                 "                let active = if interactive && (sample.generation == self.generation || preserved) {\n"
                 "                    sample.generation\n"
                 "                } else {\n"
                 "                    sample.generation.wrapping_add(1)\n"
                 "                };",
                 "                let active = sample.generation;"),
                ("salamander/input/touch_dispatch.rs", "resolve(point, &self.targets, sample.generation, 0)",
                 "resolve(point, &self.targets, self.targets.generation(), 0)")])
            try:
                stale_during_paint(no_epochs)
            except AssertionError as error:
                assert "raised Stop" in str(error), error
            else:
                raise AssertionError("stale during paint negative control survived")
            print("PASS A4 Add books negative control: stale during paint", flush=True)
            ran += 1
    label = f"part {part}" if part else "all"
    print(f"PASS A4 Add books controls ({label}); each of {ran} controls fails", flush=True)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--negative-controls", action="store_true")
    mode.add_argument("--cases-only", action="store_true")
    mode.add_argument("--controls-only", action="store_true")
    parser.add_argument("--part", choices=CONTROL_PARTS, action="append")
    args = parser.parse_args(argv)
    if args.part and (not args.controls_only or len(args.part) != 1):
        parser.error("--part requires --controls-only and may appear only once")
    if not args.controls_only:
        run_cases()
    if args.controls_only or args.negative_controls or (not args.cases_only and negative_controls(__file__)):
        run_controls(args.part[0] if args.part else None)


if __name__ == "__main__":
    main()
