#!/usr/bin/env python3
"""The Hub's loan while reading, in the real firmware over the preview's card.

The preview (rust/host/preview) is the firmware with the private Hub feature,
built for the host. Each case build has a
probe in its generated copy (never in rust/firmware): on an idle page, take
the loan and open the book's record, the third of the card's three open files.
Each control is that build with one more change, which breaks what it guards.

These are host facts only. They say nothing about a device's card or panel.
"""
import argparse
import hashlib
from pathlib import Path
import re
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / "tools"), str(ROOT / "rust/host/preview")]
import hub_preview  # noqa: E402
import page_turn_fixtures  # noqa: E402
import preview_driver  # noqa: E402
import rust_preview  # noqa: E402
from preview_driver import BACK, CONFIRM, POWER, RIGHT, WAIT_MINUTE  # noqa: E402

# Two pages in, then long enough to seal the chapter's page file.
READ = (CONFIRM, CONFIRM, RIGHT, RIGHT, WAIT_MINUTE)
RECORD_BYTES = 8704
PAGES = "card-close:/newt-sd/Newt/Cache/Pages/"
RECEIPT = "card-close:/newt-sd/Newt/Cache/Imported/"
# The Statistics panel, with a page file opened on the way there, and back to the page.
STATISTICS = (RIGHT, CONFIRM, RIGHT, RIGHT, RIGHT, CONFIRM, BACK, BACK, RIGHT, POWER)
IDLE = "        let now = millis();\n"
PROBE = r"""
        {
            use core::{fmt::Write, sync::atomic::{AtomicBool, AtomicU32, Ordering}};
            use newt_core::{hub_slots::SlotFile, preferences::Orientation};
            use newt_native_storage::{hub_records::RecordFile, reading_state::FIRMWARE_STATE};
            static FIRST: AtomicU32 = AtomicU32::new(0);
            static PROBED: AtomicBool = AtomicBool::new(false);
            // Once, at the first idle after a page turn.
            let turned = // WHEN
            FIRST.compare_exchange(0, ui.displayed.generation, Ordering::Relaxed, Ordering::Relaxed).ok();
            if turned && !PROBED.swap(true, Ordering::Relaxed) {
                let digest = *self.selection.digest();
                // BEFORE
                // Whether the sitting ran, and what opening the record said.
                let mut room = |this: &mut Self, home: &mut Home<'_>, displayed: &crate::app_runtime::display::DisplayReceipt| {
                    let before = home.bus.board.frame().unwrap().to_vec();
                    let sat = this.with_hub_room(home, displayed, logical, |native, facts, room| {
                        room.book.prefix.fill(0x5a);
                        room.book.sector.fill(0x5a);
                        room.part.fill(0x5a);
                        let mut file = RecordFile::book(native, facts, FIRMWARE_STATE, &digest).unwrap();
                        let begun = file.begin(false);
                        file.end();
                        begun
                    });
                    (sat, home.bus.board.frame().unwrap() == before)
                };
                for (name, valid, grayscale) in [("no-page", false, false), ("gray", true, true)] {
                    (ui.displayed.valid, ui.displayed.grayscale) = (valid, grayscale);
                    let (sat, kept) = room(self, home, &ui.displayed);
                    let _ = writeln!(home.bus.log, "HUBROOM {name} sat={sat:?} page={kept}");
                }
                (ui.displayed.valid, ui.displayed.grayscale) = (true, false);
                // A boot's open left its page in the SDK frame, not yet rotated.
                let shown = home.bus.board.frame().unwrap().to_vec();
                for (out, byte) in home.bus.board.frame().unwrap().iter_mut().zip(logical.iter()) { *out = !*byte; }
                ui.displayed.composed = true;
                let (sat, kept) = room(self, home, &ui.displayed);
                let _ = writeln!(home.bus.log, "HUBROOM composed sat={sat:?} page={kept}");
                ui.displayed.composed = false;
                home.bus.board.frame().unwrap().copy_from_slice(&shown);
                // A choice that is saved but not shown yet.
                let chosen = core::mem::replace(&mut self.settings.orientation, Orientation::LandscapeCw);
                // And once more in the same session.
                for name in ["page", "again"] {
                    let (sat, kept) = room(self, home, &ui.displayed);
                    let _ = writeln!(home.bus.log, "HUBROOM {name} sat={sat:?} page={kept}");
                }
                self.settings.orientation = chosen;
            }
        }
"""
TURNED = "FIRST.load(Ordering::Relaxed) != 0 && FIRST.load(Ordering::Relaxed) != ui.displayed.generation;"
# Back to Home, then the library's other book: the first book's source closes
# and the second opens in a new session.
SWITCH = (BACK, CONFIRM, RIGHT, CONFIRM, RIGHT, POWER)
# Back to Home until its covers are drawn, then the same book again.
HOME = (BACK, WAIT_MINUTE, BACK, RIGHT, POWER)
BOOKS = "card-close:/newt-sd/Newt/Books/"
COVERS = "card-close:/newt-sd/Newt/Covers/"
# The library's cache, which the next book's name is read from.
LIBRARY = "card-close:/newt-sd/Newt/Cache/Library/"
# The reader's own State/ records, not the Hub's.
STATE = "card-close:/newt-sd/Newt/State/newt-"
RECORD = "card-close:/newt-sd/Newt/State/nh"
# Whether the reader went to Home in this boot: idle_image runs there too.
EXIT = "        if ui.app.screen != Screen::EpubReading {\n"
LEFT = ("        static LEFT: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);\n"
        "        if ui.app.screen != Screen::EpubReading { LEFT.store(true, core::sync::atomic::Ordering::Relaxed); }\n")
# The first idle after a page turn back from Home.
RETURNED = "LEFT.load(Ordering::Relaxed) && " + TURNED
# The page again, after the Statistics panel.
COUNTED = """{
                static PANEL: AtomicBool = AtomicBool::new(false);
                if self.reader_ui.panel == newt_reader_ui::ReaderPanel::Statistics { PANEL.store(true, Ordering::Relaxed); }
                PANEL.load(Ordering::Relaxed) && self.reader_ui.panel == newt_reader_ui::ReaderPanel::Page
            };"""
ROWS = re.compile(r"HUBROOM (\S+) sat=(\S+) page=(\S+)")


# What closes the page cache's file before the loan, and reports no failure.
SAVE = "let _ = self.with_store(home, |_, _| ());"
LOOKUP = ("self.projection.defer(self.selection.book_id(), self.saved.locator, true);\n"
          "                self.resolve_home(home);")
# What a receipt's reload does, which drops its close too.
RELOAD = """use crate::home_startup::CardPort;
                if let Some(session) = self.session.as_mut() {
                    let session::Session { route, receipt, .. } = &mut **session;
                    let route = route.lend(&boot::NoCancel, millis);
                    home.with_reader_io(|scope| {
                        let mut native = scope.card.port(scope.io);
                        crate::sd_revision::SdRevisionStorage::lend(receipt, &mut native, &route).unwrap().close();
                    }).unwrap();
                }"""


# The session closed and gone, its result dropped: the room has none to release.
CLOSED = """use crate::home_startup::CardPort;
                if let Some(mut session) = self.session.take() {
                    home.with_reader_io(|scope| {
                        let mut native = scope.card.port(scope.io);
                        let _ = session.close(&mut native, &boot::NoCancel, millis);
                    }).unwrap();
                }"""


# The release closes the receipt too and drops what it said, as a legacy
# record's copy does inside it (chapter_cache's adopt_legacy), which the
# preview cannot reach: such a release still says it was clean.
LATCH_RELEASE = "if !pages { self.note_release_failed(); }"
RELEASED = "        let pages = self.release_pages(native, cancel, now)?;\n        " + LATCH_RELEASE
DROPS = ("reader_image_session.rs", RELEASED,
         "        if DROP_RECEIPT.swap(false, core::sync::atomic::Ordering::Relaxed) {\n"
         "            let route = self.route.lend(cancel, now); let _ = self.receipt.close(native, &route);\n"
         "        }\n" + RELEASED)


def probe(before="", when=TURNED, drops=False):
    """The case build's edits."""
    # Normal reading now borrows the room too. Inject the dropped close only on the probed loan.
    if drops:
        before = "session::DROP_RECEIPT.store(true, Ordering::Relaxed);"
    edits = [("reader_image_work.rs", IDLE, IDLE + PROBE.replace("// BEFORE", before).replace("// WHEN", when))]
    if when == RETURNED:
        edits.append(("reader_image_work.rs", EXIT, LEFT + EXIT))
    if drops:
        edits.append(("reader_image_session.rs", "pub(super) struct Session {",
                      "pub(super) static DROP_RECEIPT: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);\n"
                      "pub(super) struct Session {"))
        edits.append(DROPS)
    return edits


def session(binary, refuse, keys=(RIGHT, POWER), after="1", library="empty", books="s"):
    """(the probe's rows, whether it stopped, the serial log, how often the Hub
    record opened) of a read and `keys`, which end in a sleep; `refuse` then
    fails the closes of those paths from press `after`."""
    with tempfile.TemporaryDirectory(prefix="newt-hub-room-") as scratch:
        directory = Path(scratch)
        preview_driver.world(binary, directory, preview_driver.parse(["--telemetry", "sample", "--library-fixture", library]))
        folder = directory / "card/Newt/Books"
        folder.mkdir(parents=True, exist_ok=True)
        written = [page_turn_fixtures.build_book(name) for name in books]
        for name, book in zip(books, written):
            (folder / f"book-{name}.epub").write_bytes(book)
        rust_preview.run(binary, directory, READ)
        # A record to open. The fourth open on the card is refused, so it opens
        # only where the page cache's own file is closed.
        for book in written:
            number = int.from_bytes(hashlib.sha256(book).digest()[:7]) >> 4
            (directory / f"card/Newt/State/nh{number:013x}.nhb").write_bytes(bytes(RECORD_BYTES))
        faults = {"store.refuse": refuse, "store.refuse.after": after} if refuse else {}
        preview_driver.write_conf(directory, {**faults, "card.trace": RECORD.removeprefix("card-close:")})
        preview_driver.fresh(directory)
        try:
            rust_preview.run(binary, directory, keys)
            stopped = False
        except RuntimeError:
            stopped = True
        log = (directory / "serial.log").read_text(errors="replace")
        trace = directory / "card-trace.txt"
        opened = trace.read_text().count("open ") if trace.exists() else 0
        return ROWS.findall(log), stopped, log, opened


def a_record_fits(binary):
    """The page cache gives its file to the record, and the shown page is back.
    Nothing is lent over a page that could not be painted back, or is not painted yet."""
    rows, stopped, _, _ = session(binary, None)
    if rows != [("no-page", "Refused", "true"), ("gray", "Refused", "true"),
                ("composed", "Refused", "true"), ("page", "Done(Ready)", "true"),
                ("again", "Done(Ready)", "true")] or stopped:
        return f"{rows}, stopped {stopped}"


def a_failed_release(binary):
    """A close that fails lends nothing for the rest of the session, and the
    sleep still reports it. Nothing sits: the record never opens."""
    rows, stopped, log, opened = session(binary, PAGES)
    if not stopped or "Newt reader close error" not in log:
        return f"forgot the failed close: stopped {stopped}"
    if rows[-2:] != [("page", "Refused", "true"), ("again", "Refused", "true")]:
        return f"lent after a failed close: {rows}"
    if opened:
        return "sat after a failed close"


def lends(binary, refuse, keys=(RIGHT, POWER), sits=0, **world):
    """The loan runs, and does not after `refuse`: no sit opens the record
    after the lost close, and `sits` before it, which lost it: what that sit
    did is not confirmed. The sleep is the same."""
    first = "Lost" if sits else "Refused"
    for path, sat in (None, ("Done(Ready)", "Done(Ready)")), (refuse, (first, "Refused")):
        rows, stopped, _, opened = session(binary, path, keys, **world)
        if rows[-2:] != [("page", sat[0], "true"), ("again", sat[1], "true")] or stopped:
            return f"a close refused {path is not None}: {rows}, stopped {stopped}"
    if opened != sits:
        return f"sat after a lost close: {opened} opens"


def a_lost_release(binary):
    """So does a close that failed in a save or a lookup before it. The sleep
    reports that one no more than it did."""
    return lends(binary, PAGES)


def a_lost_statistics_release(binary):
    """And one that failed on the way to the Statistics panel, where a later
    release of the closed port succeeds."""
    return lends(binary, PAGES, STATISTICS)


def a_lost_receipt(binary):
    """And the receipt's, whose reload reports none."""
    return lends(binary, RECEIPT)


def a_lost_release_close(binary):
    """And one lost inside the release itself, which the release calls clean."""
    return lends(binary, RECEIPT)


def a_lost_source(binary):
    """And a book's source closed for the next book, in the same boot: the new
    session has lost nothing of its own."""
    return lends(binary, BOOKS, SWITCH, books="sl")


def a_lost_library(binary):
    """And the library's file, closed through LibraryFiles, not the reader's port."""
    return lends(binary, LIBRARY, SWITCH, books="sl")


def a_lost_cover(binary):
    """And a Home cover's, before the same book again."""
    return lends(binary, COVERS, HOME, library="healthy")


def a_lost_state(binary):
    """And a reading record's, from the first press on."""
    return lends(binary, STATE, after="0")


def a_lost_record_close(binary):
    """The Hub record's own close, lost in the sit: what the sit did is not
    confirmed, and nothing more is lent."""
    return lends(binary, RECORD, sits=1)


def no_session(binary):
    """And any of them with no session at all."""
    return lends(binary, PAGES)


ROOM, SESSION = "reader_image_hub.rs", "reader_image_session.rs"
NATIVE = "salamander/native_io/lib.rs"
LATCH = "        hub_close::mark_lost();"
CLEAR = ("salamander/native_io/hub_close.rs", "pub fn close_lost() -> bool {",
         "pub fn forget() { CLOSE_LOST.store(false, core::sync::atomic::Ordering::Relaxed); }\npub fn close_lost() -> bool {")
ASKED = "if newt_native_io::close_lost() || "
# Lent and ran in full; or sat after a lost close, which shows as Lost.
LENT, SAT = "('page', 'Done(Ready)'", "('page', 'Lost'"
RECHECK = "\n                    || newt_native_io::close_lost())"
# The ways to forget a lost close: the boot's latch never set, or not asked
# before the sit, neither before the release nor after it (the one after the
# sit drops what the sit did).
FORGETS = [((NATIVE, LATCH, ""), LENT), ([(ROOM, ASKED, "if "), (ROOM, RECHECK, ")")], SAT)]
# Or cleared by a later close that worked, where one comes before the loan.
CLEARED = ([CLEAR, (NATIVE, "    if status != 0 {\n" + LATCH + "\n    }",
                    "    if status != 0 { hub_close::mark_lost(); } else { hub_close::forget(); }")], LENT)
# Or cleared when a session opens, as a session's own latch would be.
OPENS = "            if context.is_none() { *context = session::Session::try_new("
PER_SESSION = ([CLEAR, (NATIVE, "pub use hub_close::close_lost;", "pub use hub_close::{close_lost, forget};"),
                ("reader_image_open.rs", OPENS, OPENS.replace("{ *context", "{ newt_native_io::forget(); *context"))],
               LENT)
# Or asked only while a session is open.
SESSION_ONLY = ((ROOM, ASKED, "if (self.session.is_some() && newt_native_io::close_lost()) || "), SAT)
# Or LibraryFiles' close not latched.
UNLATCHED = (("salamander/native_io/library_files.rs", "crate::closed(unsafe { newt_io_close(fd) }) == 0",
              "(unsafe { newt_io_close(fd) }) == 0"), LENT)
RELEASE = ("            if let Some(session) = self.session.as_mut()\n"
           "                && (session.release_for_hub(&mut native, &boot::NoCancel, millis) != Ok(true)\n"
           "                    || newt_native_io::close_lost()) { return None; }\n")
CASES = [
    (a_record_fits, {}, [
        ((ROOM, RELEASE, ""), "Failed"),
        ((ROOM, "!displayed.valid || ", ""), "'no-page', 'Done"),
        ((ROOM, " || displayed.grayscale", ""), "'gray', 'Done"),
        ((ROOM, " || displayed.composed", ""), "'composed', 'Done(Ready)', 'false'"),
        ((ROOM, "logical, displayed.orientation(),", "logical, self.settings.orientation,"), "'Done(Ready)', 'false'"),
    ]),
    (a_failed_release, {}, [
        # Ok(false) comes with the latch set, so only both guards gone let it
        # sit, and that sit shows as Lost.
        ((ROOM, " != Ok(true)" + RECHECK, ".is_err())"), "('page', 'Lost'"),
        ((SESSION, LATCH_RELEASE, ""), "forgot the failed close"),
    ]),
    (a_lost_release, {"before": SAVE}, FORGETS),
    (a_lost_release, {"before": LOOKUP}, FORGETS),
    (a_lost_statistics_release, {"when": COUNTED}, [*FORGETS, CLEARED]),
    (a_lost_receipt, {"before": RELOAD}, FORGETS),
    (a_lost_release_close, {"drops": True}, [FORGETS[0], ((ROOM, RECHECK, ")"), SAT)]),
    (a_lost_source, {"when": RETURNED}, [*FORGETS, CLEARED, PER_SESSION]),
    (a_lost_library, {"when": RETURNED}, [*FORGETS, UNLATCHED]),
    (a_lost_cover, {"when": RETURNED}, [*FORGETS, CLEARED]),
    (a_lost_state, {}, [*FORGETS, CLEARED]),
    # Its sit loses the close; sitting again shows as a second lost one.
    (a_lost_record_close, {}, [FORGETS[0], (FORGETS[1][0], "('again', 'Lost'"),
                               (hub_preview.IGNORE_LOST_CLOSE, LENT)]),
    (no_session, {"before": CLOSED}, [*FORGETS, SESSION_ONLY]),
]


def main():
    argparse.ArgumentParser(description=__doc__).parse_args()
    # Beside the product's preview, which never has the Hub.
    rust_preview.FEATURES = ("hub", *rust_preview.FEATURES)
    rust_preview.WORK = ROOT / ".build/hub-room-preview"
    rust_preview.BINARY = ROOT / ".build/hub-room-preview/newt-preview"
    rust_preview.FIRMWARE = rust_preview.WORK / "firmware"
    rust_preview.LINK = rust_preview.WORK / "link.json"
    rust_preview.build()
    count = 0
    for case, probed, controls in CASES:
        edits = probe(**probed)
        name = f"{case.__name__} {''.join(v for v in probed.values() if isinstance(v, str))[:16]}".strip()
        problem = case(rust_preview.control(edits))
        assert problem is None, f"{name}: {problem}"
        for control, expected in controls:
            changes = control if isinstance(control, list) else [control]
            # A change in another crate rebuilds that crate too.
            own = [*edits, *(change for change in changes if "/" not in change[0])]
            dependencies = [change for change in changes if "/" in change[0]]
            problem = case(rust_preview.control(own, dependencies=dependencies))
            label = f"{changes[-1][1].strip()[:40]!r} -> {changes[-1][2].strip()[:40]!r}"
            assert problem and expected in problem, f"{name}: {label} gave {problem}"
            count += 1
            print(f"PASS {name}: {label}", flush=True)
    print(f"PASS: {len(CASES)} cases, {count} controls")


if __name__ == "__main__":
    main()
