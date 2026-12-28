#!/usr/bin/env python3
"""The way back from Sync, and Stay, over cold starts, in the Hub preview
(tools/hub_preview.py): the real firmware with the private Hub demo, over the
preview's fakes. Sync restarts into the Hub boot, which finds no saved Wi-Fi
network here and returns at once, as a pass that cannot connect does. The
return boot reopens the saved page. Sync in Settings instead ends on a result:
Done returns to Settings, and Back to Home.

Each case drives the real startup code over a card seeded as a network pass
leaves it: one book's record offers another reader's place. Each control is
a build with one change that breaks what the case guards, most often the
durable restore. Pass --hub-server with the pinned server binary to exercise real Sync
faults and setup refusal notices against a disposable loopback Hub.
These are host facts only: they say nothing about a device.
"""
import argparse
from pathlib import Path
import re
import shutil
import struct
import sys
import tempfile
import zlib

ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / "tools"), str(ROOT / "tests"), str(ROOT / "rust/host/preview")]
import hub_preview  # noqa: E402
import hub_return_faults  # noqa: E402
import page_turn_fixtures  # noqa: E402
import preview_driver  # noqa: E402
import rust_preview  # noqa: E402
from hub_loopback_fixture import JOIN, SETTINGS_RETURN, SETUP, pending, request_boot  # noqa: E402
from preview_driver import BACK, CONFIRM, POWER, RIGHT, SETTINGS, WAIT_MINUTE  # noqa: E402
from preview_reader_wake_support import durable_slot, u32, write_slot  # noqa: E402

# Open the library's book, two pages in, and long enough to save the place.
READ = (CONFIRM, CONFIRM, RIGHT, RIGHT, WAIT_MINUTE)
# The reader menu's Sync, from the page.
SYNC = (CONFIRM, *[RIGHT] * 6, CONFIRM)
# Stay, from the offer that the open shows.
STAY = (RIGHT, CONFIRM)
# Another reader's place, behind this reader's own.
OFFERED = (0, 200)
RECORD = "card-close:/newt-sd/Newt/State/nh"
# The book record's writes.
WRITE = "card-write:/newt-sd/Newt/State/nh"
# The saved destination a return reopens.
DESTINATION = "card/Newt/State/newt-resume.nrs"
SLEEP_WORDS = 17
PAGE = re.compile(r"Reader page: spine=(\d+) page=\d+ count=\d+ character=(\d+)")
DIAG = re.compile(r"DIAG .* reader_open=(\d) .* actual_spine=(\d+) actual_character=(\d+)")
# (retained record restored, reader open) of a boot.
RESTORED = re.compile(r"DIAG .* restored=(\d) .* reader_open=(\d)")
ASKED = "Newt Hub prompt: Done(Some(Ask("
NOTHING = "Newt Hub prompt: Done(Some(Nothing))"
STAYED = "Newt Hub stay: Some(Saved(Saved(())))"
UNCONFIRMED = "Newt Hub stay: Some(Saved(Unconfirmed))"
RETURNED = ("Newt restarting into Hub sync", "Newt Hub boot: status active",
            "Newt Hub boot: no saved Wi-Fi network", "Newt restarting into Newt")


class World:
    """A copy of the read world, with the Hub's files seeded on its card."""
    def __init__(self, read: Path, book: bytes, scratch: Path, corrupt=False):
        self.directory = scratch / "world"
        shutil.copytree(read, self.directory)
        record = hub_preview.seed(self.directory, book, *OFFERED)
        if corrupt:
            # Both slots damaged: the record reads as missing.
            record.write_bytes(bytes(b ^ 0x5a for b in record.read_bytes()))

    def ready(self, conf=None):
        """The next launch starts a fresh log, under `conf`."""
        preview_driver.write_conf(self.directory, conf or {"store.refuse": "", "store.refuse.after": "0"})
        preview_driver.fresh(self.directory)

    def run(self, firmware, keys, conf=None, kind="power-on"):
        """The serial log of `keys` from a boot of `kind`, through restarts."""
        self.ready(conf)
        return rust_preview.run(firmware, self.directory, keys, kind)[1]

    def boot(self, firmware, keys, kind):
        """One launch: why it ended."""
        reason, left = rust_preview.boot(firmware, self.directory, keys, kind)
        if left:
            raise RuntimeError(f"{len(left)} presses left after {reason}")
        return reason

    def log(self):
        return (self.directory / "serial.log").read_text(errors="replace")


def last_page(log):
    """The place last drawn before Sync left the reader."""
    before = log.split(RETURNED[0])[0]
    return PAGE.findall(before)[-1]


def reopened(log):
    """(open, spine, character) of the last boot's reader."""
    found = DIAG.findall(log)
    return found[-1] if found else None


def returned(log, page):
    """Why the return did not reopen `page`, if it did not."""
    at = 0
    for line in RETURNED:
        at = log.find(line, at)
        if at < 0:
            return f"no return: {line!r} missing"
    if reopened(log[at:]) != ("1", *page):
        return f"the return opened {reopened(log[at:])}, not {page}"


def a_return_reopens_the_saved_page(firmware, read, book, scratch):
    """Sync from a page turned after the open: the return boot, with no
    retained place and no RAM of the reading boot, reopens that page."""
    world = World(read, book, scratch)
    log = world.run(firmware, (BACK, RIGHT, *SYNC))
    page = last_page(log)
    if page != ("0", "1610"):
        return f"Sync from {page}"
    return returned(log, page)


# A saved place inside the read world's page, which starts at 1075, as a
# reopen keeps it.
INSIDE = 1100


def a_kept_place_inside_the_page_syncs(firmware, read, book, scratch):
    """A saved place inside the shown page, kept by a cold open from Home, is
    proved on that page: Sync sends it, returns to the page, and keeps the
    place where it was saved, not at the page's start."""
    directory = scratch / "world"
    shutil.copytree(read, directory)
    hub_preview.seed(directory, None)
    (record,) = (directory / "card/Newt/State").glob("nb*.nrs")
    data, at = durable_slot(record, b"NWTR")
    # The character, then the NWTR record's own checksum, then the slot's.
    struct.pack_into("<I", data, at + 44, INSIDE)
    struct.pack_into("<I", data, at + 68, zlib.crc32(data[at + 20:at + 68]))
    write_slot(record, data, at)
    (directory / "card/Newt/Cache/resume.pic").unlink(missing_ok=True)
    preview_driver.write_conf(directory, {"press.settle_ms": "1000", "idle.settle_ms": "1000"})
    preview_driver.fresh(directory)
    log = rust_preview.run(firmware, directory, (CONFIRM, CONFIRM, WAIT_MINUTE, *SYNC))[1]
    if "Newt Hub press: Done(Ok(Saved(Saved(()))))" not in log:
        return "Sync from inside the page: " + " | ".join(re.findall(r"Newt Hub (?:press|sync).*", log))
    if problem := returned(log, ("0", "1075")):
        return problem
    data, at = durable_slot(record, b"NWTR")
    if u32(data, at + 44) != INSIDE:
        return f"the saved place moved to {u32(data, at + 44)}"


def rejected_home(slept):
    """A rejected sleep's record with Home to resume, in the magic and version
    of `slept`: checksum-valid and eligible on a software reset, as the
    return boot is."""
    magic, version = struct.unpack_from("<2I", slept)
    words = [magic, version, 0, 0, 0, 0, 0, 1, *[0] * 8]
    checksum = 2_166_136_261
    for word in words[1:]:
        checksum = (checksum ^ word) * 16_777_619 & 0xFFFF_FFFF
    return struct.pack(f"<{SLEEP_WORDS}I", *words, checksum)


def a_stale_retained_place_is_not_reopened(firmware, read, book, scratch):
    """A retained Home that would still restore, put back before the return
    boot, is not where the return goes: the saved place reopens."""
    world = World(read, book, scratch)
    world.run(firmware, (BACK, POWER))
    stale = rejected_home((world.directory / "retained.bin").read_bytes())
    (world.directory / "serial.log").unlink()
    if world.boot(firmware, (BACK, RIGHT, *SYNC), "deep-sleep") != "restart":
        return "Sync did not restart"
    if world.boot(firmware, (), "software") != "restart":
        return "the Hub boot did not return"
    retained = world.directory / "retained.bin"
    retained.write_bytes(stale + retained.read_bytes()[SLEEP_WORDS * 4:])
    world.boot(firmware, (), "software")
    log = world.log()
    if RESTORED.findall(log.split(RETURNED[-1])[-1])[-1:] == [("1", "0")]:
        return "the retained Home place won"
    return returned(log, last_page(log))


def a_stay_holds_after_the_return_and_a_cold_boot(firmware, read, book, scratch):
    """Stay is the reader's own place, chosen: the return and a power-on
    after it reopen that page, and the offer is not asked again."""
    world = World(read, book, scratch)
    log = world.run(firmware, (*STAY, *SYNC))
    if ASKED not in log or STAYED not in log:
        return f"no Stay: {log.count(ASKED)} asked"
    if problem := returned(log, last_page(log)):
        return problem
    if log.split(RETURNED[-1])[1].count(NOTHING) != 1:
        return "asked again after the return"
    log = world.run(firmware, (WAIT_MINUTE,))
    if NOTHING not in log or ASKED in log:
        return "asked again after a cold boot"


def a_lost_stay_close_is_unconfirmed(firmware, read, book, scratch):
    """The Stay's record close is lost after the answer was written: the
    reader says so, Select answers nothing more, and Sync does not start in
    this boot. A cold boot reads the card again; the answer is on it."""
    world = World(read, book, scratch)
    log = world.run(firmware, (*STAY, CONFIRM, *SYNC, POWER),
                    {"store.refuse": RECORD, "store.refuse.after": str(len(STAY))})
    if UNCONFIRMED not in log:
        return f"the lost close was not reported: {[line for line in log.splitlines() if 'Newt Hub stay' in line]}"
    if log.count("Newt Hub stay:") != 1:
        return "answered again after an unconfirmed Stay"
    if "Newt Hub sync not started" not in log or RETURNED[0] in log:
        return "Sync started after the lost close"
    log = world.run(firmware, (*SYNC,))
    if NOTHING not in log or ASKED in log:
        return "asked again after a cold boot"
    return returned(log, last_page(log))


def a_refused_stay_is_unconfirmed_and_asked_again(firmware, read, book, scratch):
    """The card refuses the Stay's writes: the reader says the answer is
    unconfirmed, and Select answers nothing more. Nothing reached the card,
    so a cold boot asks again."""
    world = World(read, book, scratch)
    log = world.run(firmware, (*STAY, CONFIRM), {"store.refuse": WRITE, "store.refuse.after": str(len(STAY))})
    if UNCONFIRMED not in log:
        return f"the refused Stay was not reported: {[line for line in log.splitlines() if 'Newt Hub stay' in line]}"
    if log.count("Newt Hub stay:") != 1:
        return "answered again after an unconfirmed Stay"
    log = world.run(firmware, (WAIT_MINUTE,))
    if ASKED not in log:
        return "not asked again after a cold boot"


def a_corrupt_record_offers_nothing(firmware, read, book, scratch):
    """A record whose slots are both damaged reads as none: nothing is
    offered, the pass saves over it, and Sync returns to the page."""
    world = World(read, book, scratch, corrupt=True)
    log = world.run(firmware, (RIGHT, *SYNC))
    if ASKED in log:
        return "a damaged record offered a place"
    if "Newt Hub press: Done(Ok(Saved(Saved(()))))" not in log:
        return f"the pass did not save over a damaged record: {'Newt Hub press' in log}"
    return returned(log, last_page(log))


def wrong_checksum(record):
    """The saved destination's own checksum, wrong; its file's seal intact."""
    if record[20:24] == b"NWBR":
        record[48] ^= 1


def a_corrupt_destination_opens_home(firmware, read, book, scratch):
    """The saved destination fails its checksum before the return boot: it
    reads as none, and the return opens Home, the default."""
    world = World(read, book, scratch)
    world.ready()
    if world.boot(firmware, (BACK, RIGHT, *SYNC), "power-on") != "restart":
        return "Sync did not restart"
    if world.boot(firmware, (), "software") != "restart":
        return "the Hub boot did not return"
    preview_driver.reseal_records(world.directory / DESTINATION, wrong_checksum)
    world.boot(firmware, (), "software")
    log = world.log().split(RETURNED[-1])
    if len(log) < 2:
        return "no return"
    found = RESTORED.findall(log[-1])[-1:]
    if found == [("1", "1")]:
        return "the corrupt destination reopened its page"
    if found != [("0", "0")]:
        return f"the return was {found}, not Home"


# From the page a power-on reopens to Home.
LEAVE_BOOK = (BACK, WAIT_MINUTE)
# From Home to Settings at its last row, Sync.
SYNC_ROW = (*SETTINGS, *[RIGHT] * 10)
# Each Settings Sync request, and the presses that reach its result here. With
# no Wi-Fi network and no pairing, each ends on a refusal, but for Forget Sync.
RESULTS = {"Set up": (SETUP, ()), "Add this Newt": (JOIN, (BACK,)), "Forget Sync": (0x4644574E, ()),
           "Newt details": (0x4944574E, ()), "Remove a Newt": (0x4D44574E, ()),
           "Upgrade": (0x5044574E, ())}


def at_home(firmware, read, scratch):
    """A copy of the read world that left its book, so a power-on opens Home;
    and the panels of Settings at Sync and of Home, as presses reach them."""
    directory = scratch / "home"
    shutil.copytree(read, directory)
    rust_preview.run(firmware, directory, LEAVE_BOOK)
    return directory, *(rust_preview.run(firmware, directory, keys)[0][-1] for keys in (SYNC_ROW, ()))


def done_opens_settings_and_back_opens_home(firmware, read, book, scratch):
    """Every Settings Sync result, over its restart: Done shows Settings at
    Sync, and Back shows Home. A paired Newt's Set up is Add another Newt."""
    started, settings, home = at_home(firmware, read, scratch)
    results = [(name, False, *result) for name, result in RESULTS.items()]
    results.append(("Add another Newt", True, SETUP, ()))
    for name, paired, request, reach in results:
        for press, key, shown in (("Done", CONFIRM, settings), ("Back", BACK, home)):
            directory = scratch / f"{name} {press}"
            shutil.copytree(started, directory)
            if paired:
                hub_preview.seed(directory, None)
            request_boot(directory, request)
            frames, log = rust_preview.run(firmware, directory, (*reach, key), "software")
            if len(frames) != 2 or RETURNED[-1] not in log:
                return f"{press} on {name} took {len(frames)} boots"
            if frames[-1] != shown:
                return f"{press} on {name} did not open {'Settings' if key == CONFIRM else 'Home'}"


def done_returns_to_working_settings(firmware, read, book, scratch):
    """The whole trip by presses: Settings, Sync, Set up, Done. Settings then
    works as it did: Select opens Sync, and Back leaves for Home at Settings."""
    world, _, _ = at_home(firmware, read, scratch)
    trip = (*SYNC_ROW, CONFIRM, CONFIRM, CONFIRM)
    for name, after, same in (("Select", (CONFIRM,), (*SYNC_ROW, CONFIRM)), ("Back", (BACK,), (*SYNC_ROW, BACK))):
        shown = rust_preview.run(firmware, world, same)[0][-1]
        frames, log = rust_preview.run(firmware, world, (*trip, *after))
        if "Newt restarting into Sync setup" not in log:
            return "Set up did not start"
        if len(frames) != 3 or frames[-1] != shown:
            return f"{name} after Done differs from {name} in Settings"


def only_the_done_restart_opens_settings(firmware, read, book, scratch):
    """The return is good for the one restart after Done. A power-on, a wake
    or a damaged word opens Home, and so does the restart after Settings."""
    directory, settings, home = at_home(firmware, read, scratch)
    retained = directory / "retained.bin"
    request_boot(directory, SETUP)
    if rust_preview.boot(firmware, directory, (CONFIRM,), "software") != ("restart", []):
        return "Done did not restart"
    if pending(directory) != SETTINGS_RETURN:
        return f"Done left {pending(directory)}"
    asked = retained.read_bytes()
    damaged = asked[:-1] + bytes([asked[-1] ^ 1])

    def opens(kind, words=None):
        if words:
            retained.write_bytes(words)
        rust_preview.boot(firmware, directory, (), kind)
        return (directory / "panel.bin").read_bytes()

    for name, kind, words in (("a power-on", "power-on", asked), ("a wake", "deep-sleep", asked),
                              ("a damaged word", "software", damaged)):
        if opens(kind, words) != home:
            return f"{name} did not open Home"
    if opens("software", asked) != settings:
        return "the restart did not open Settings"
    if opens("software") != home:
        return "the next restart did not open Home"


def an_unfinished_quick_start_waits_for_the_next_boot(firmware, read, book, scratch):
    """Quick Start left unfinished opens at every start, but not over the
    Settings that Done asked for. Its record stays: the next start opens it."""
    directory, settings, _ = at_home(firmware, read, scratch)
    # Quick Start is the row above Sync. The power goes while it is open.
    quick_start = rust_preview.run(firmware, directory, (*SYNC_ROW[:-1], CONFIRM))[0][-1]
    if rust_preview.run(firmware, directory, ())[0][-1] != quick_start:
        return "the unfinished Quick Start did not open again"
    request_boot(directory, SETUP)
    if rust_preview.run(firmware, directory, (CONFIRM,), "software")[0][-1] != settings:
        return "Quick Start replaced Settings"
    if rust_preview.run(firmware, directory, ())[0][-1] != quick_start:
        return "the next start lost Quick Start"


# Done as it was: it asks for nothing, so the restart opens Home.
FORGOTTEN = (("hub_bootstrap.rs",
              "let _ = crate::update_boot::request(&mut ui.bus.board, again.unwrap_or(UpdateModeRequest::SettingsAfterHub));",
              "if let Some(again) = again { let _ = crate::update_boot::request(&mut ui.bus.board, again); }"),
             "Done on Set up did not open Settings")
# Startup reads the return and drops it.
DROPPED = (("app_startup.rs", "hub_settings: true, record", "hub_settings: false, record"),
           "Done on Set up did not open Settings")
# Back asks for Settings too.
BACK_TOO = (("hub_bootstrap.rs", "            Ok(Some((Action::Activate, _))) => {",
             "            Ok(Some((Action::Activate | Action::Back, _))) => {"), "Back on Set up did not open Home")
# Settings opens over a Home that never had it focused.
UNFOCUSED = (("core/src/app.rs", "    state.selected = HomeSection::Settings as u32;\n    state.settings_row = SettingsRow::Sync;",
              "    state.settings_row = SettingsRow::Sync;"), "Back after Done differs from Back in Settings")
# An unfinished Quick Start opens at every start.
OVERTAKEN = (("app_runtime/run_loop.rs", 'cfg!(feature = "hub") && app.screen == Screen::Device', "false"),
             "Quick Start replaced Settings")
# Any reset honours the request, its checksum is not checked, or it is kept.
ANY_RESET = (("core/src/update_mode_request.rs", "if software_restart { page } else { UpdateModeRequest::None }",
              "let _ = software_restart;\n    page"), "did not open Home")
UNSEALED = (("core/src/update_mode_request.rs", " || *checksum != !*version {", " {"),
            "a damaged word did not open Home")
KEPT = (("core/src/update_mode_request.rs", "    *version = 0;\n    *checksum = 0;\n    if software_restart",
         "    if software_restart"), "the next restart did not open Home")
# The return boot as a software reset, not a power-on: the saved page is not read.
RESTORE = (("reader_image_boot.rs", "let power_on = power_on || boot.hub_return;", "let power_on = power_on;"),
           "the return opened")
# A kept place is never proved on the shown page.
UNPROVED = (("reader_image_hub_demo.rs", "Some(newest) if self.book().is_some_and(",
             "Some(newest) if false && self.book().is_some_and("), "CouldNotStart")
# The return keeps the retained sleep record.
STALE = (("app_startup.rs", "hub_return: true, record: Default::default(), ..boot", "hub_return: true, ..boot"),
         "the retained Home place won")
# A refused write counts as nothing written, though a card may hold part of it.
NOT_WRITTEN = (("core/src/hub_slots.rs", "    else {\n        return Saved::Unconfirmed;\n    };\n    seen.slots[target.slot]",
                "    else {\n        return Saved::NotSaved;\n    };\n    seen.slots[target.slot]"),
               "the refused Stay was not reported")
# A damaged slot fails the read, rather than reading as none.
DAMAGED = (("core/src/hub_book_state.rs",
            "read_slot::<F, W>(session.0, slot, prefix, sector).ok_or(None)? else {\n            continue;",
            "read_slot::<F, W>(session.0, slot, prefix, sector).ok_or(None)? else {\n            return Err(None);"),
           "the pass did not save over a damaged record")
# The destination's own checksum is not checked.
UNCHECKED = (("core/src/sleep_intent.rs", "if !Self::known(bytes) || get32(bytes, 28) != fnv1a(&bytes[..28]) {",
              "if !Self::known(bytes) {"), "the corrupt destination reopened its page")
# Stay says it saved, and writes nothing.
UNSAVED = (("core/src/hub_desk.rs", "            Held::Change(_) => Answered::Saved(self.save(held, sector)),",
            "            Held::Change(_) => Answered::Saved(Saved::Saved(())),"), "asked again")
# The same, where the card refused the writes: it is reported saved.
CLAIMED = (UNSAVED[0], "the refused Stay was not reported")
# A close lost in the sitting counts as done.
LOST = (hub_preview.IGNORE_LOST_CLOSE, "the lost close was not reported")
CASES = [
    (a_return_reopens_the_saved_page, [RESTORE]),
    (a_stale_retained_place_is_not_reopened, [STALE]),
    (a_kept_place_inside_the_page_syncs, [UNPROVED]),
    (a_stay_holds_after_the_return_and_a_cold_boot, [RESTORE, UNSAVED]),
    (a_lost_stay_close_is_unconfirmed, [LOST, UNSAVED]),
    (a_refused_stay_is_unconfirmed_and_asked_again, [CLAIMED, NOT_WRITTEN]),
    (a_corrupt_record_offers_nothing, [DAMAGED]),
    (a_corrupt_destination_opens_home, [UNCHECKED]),
    (done_opens_settings_and_back_opens_home, [FORGOTTEN, DROPPED, BACK_TOO]),
    (done_returns_to_working_settings, [UNFOCUSED]),
    (an_unfinished_quick_start_waits_for_the_next_boot, [OVERTAKEN]),
    (only_the_done_restart_opens_settings, [ANY_RESET, UNSEALED, KEPT]),
]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cases", nargs="*", help="only these cases")
    parser.add_argument("--hub-server", type=Path, help="also check the fault matrix and setup refusals against this pinned server")
    args = parser.parse_args()
    run_faults = bool(args.hub_server and (not args.cases or "fault-matrix" in args.cases))
    if "fault-matrix" in args.cases and not args.hub_server:
        parser.error("fault-matrix requires --hub-server")
    firmware = hub_preview.build(build_date="2026-12-01" if run_faults else "host")
    count = 0
    with tempfile.TemporaryDirectory(prefix="newt-hub-return-", dir=ROOT / ".build") as scratch:
        scratch = Path(scratch)
        read = scratch / "read"
        preview_driver.world(firmware, read, preview_driver.parse(
            ["--telemetry", "sample", "--library-fixture", "empty"]))
        folder = read / "card/Newt/Books"
        folder.mkdir(parents=True, exist_ok=True)
        book = page_turn_fixtures.build_book("s")
        (folder / "book-s.epub").write_bytes(book)
        rust_preview.run(firmware, read, READ)
        preview_driver.fresh(read)
        selected = [case for case in CASES if not args.cases or case[0].__name__ in args.cases]

        def check(case, binary):
            with tempfile.TemporaryDirectory(dir=scratch) as one:
                return case(binary, read, book, Path(one))

        for case, controls in selected:
            problem = check(case, firmware)
            assert problem is None, f"{case.__name__}: {problem}"
            for (path, old, new), expected in controls:
                # A change in another crate rebuilds that crate too.
                edit = (path, old, new)
                own, dependencies = ([edit], []) if (ROOT / "rust/firmware" / path).exists() else ([], [edit])
                problem = check(case, rust_preview.control(own, dependencies=dependencies))
                label = f"{old.strip()[:40]!r} -> {new.strip()[:40]!r}"
                assert problem and expected in problem, f"{case.__name__}: {label} gave {problem}"
                count += 1
                print(f"PASS {case.__name__}: {label}", flush=True)
        if run_faults:
            hub_return_faults.run(args.hub_server.resolve(strict=True), scratch, SYNC, (RIGHT, WAIT_MINUTE))
    print(f"PASS: {len(selected)} cases, {count} controls")


if __name__ == "__main__":
    main()
