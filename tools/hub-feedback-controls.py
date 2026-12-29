#!/usr/bin/env python3
"""Focused host tests and negative controls for Hub demo feedback, re-ask,
not-started notices, duplicate-press draining and closed-set timing rows,
plus real-firmware preview renders (--render DIR).

Drives the real firmware built with `hub-demo` over `rust/host/preview`
(tools/hub_preview.py). Host facts only: says nothing about a real X3.
"""
import argparse
import binascii
import hashlib
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / "tools"), str(ROOT / "rust/host/preview")]
import host_common  # noqa: E402
import hub_preview  # noqa: E402
import page_turn_fixtures  # noqa: E402
import preview_driver  # noqa: E402
import rust_preview  # noqa: E402
from preview_driver import BACK, CONFIRM, LEFT, POWER, RIGHT, WAIT_MINUTE  # noqa: E402

QUEUED = 8
WAKE = rust_preview.WAKE

# Open the library's book, two pages in, and long enough to save the place.
READ = (CONFIRM, CONFIRM, RIGHT, RIGHT, WAIT_MINUTE)
# The reader menu's Sync, from the page.
SYNC = (CONFIRM, *[RIGHT] * 6, CONFIRM)
# Another reader's place, behind this reader's own.
OFFERED = (0, 200)

SLEEP_WORDS = 17
SD_RESUME_WORDS = 35
WIFI_MAGIC = 0x5744_574E
HUB_SYNC_MAGIC = 0x4844_574E
HUB_RETURN_MAGIC = 0x5244_574E
# HubSyncResult: an offer waits, after a history that synced or did not. The
# old ones are not the Hub's newest place.
SYNC_OFFER, SYNC_OFFER_HISTORY, SYNC_OLD_OFFER, SYNC_OLD_OFFER_HISTORY = 16, 17, 18, 19
SYNC_PLACE = 20

ASKED = "Newt Hub prompt: Done(Some(Ask("
RETIRED = "Newt Hub prompt: Done(Some(Retired(Saved(()))))"
UNCONFIRMED_RETIRE = "Newt Hub prompt: Done(Some(Retired(Unconfirmed)))"
CARD_LOST = "Newt Hub prompt: Lost"
NOTHING = "Newt Hub prompt: Done(Some(Nothing))"
NOT_SETTLED = "Newt Hub: the page is not settled:"
NOT_STARTED = "Newt Hub sync not started"
RECORD_CLOSE = "card-close:/newt-sd/Newt/State/nh"
# The save that ends an offer is unconfirmed, or the card is lost there.
RETIRE_REFUSED = {"store.refuse": "card-write:/newt-sd/Newt/State/nh", "store.refuse.after": "0"}
RETIRE_LOST = {"store.refuse": RECORD_CLOSE, "store.refuse.after": "0"}
# The offer is read once, then not again after its page was found.
SECOND_LOOKUP_FAILS = {"store.refuse": "card-read:/newt-sd/Newt/State/nh", "store.refuse.skip": "12"}
# Back stops the return's open before anything is drawn.
INTERRUPTED_OPEN = {"card.back": "/Pages/", "card.after_refresh": "0", "card.button": str(BACK)}
RESUME_WRITE = "card-write:/newt-sd/Newt/State/newt-resume"
SELECTION_WRITE = "card-write:/newt-sd/Newt/State/newt-selected"
PAGE = re.compile(r"Reader page: spine=(\d+) page=(\d+) count=(\d+) character=(\d+)")
DIAG = re.compile(r"DIAG .* reader_open=(\d) .* actual_spine=(\d+) actual_character=(\d+)")
WORK = re.compile(r"Preview work: step=(\d+) opens=\d+ reads=\d+ writes=\d+ syncs=\d+ refreshes=(\d+)")
TIMING = re.compile(
    r"Newt Hub timing: (?P<stage>press_accepted|ack_drawn|save_done|press_restart|"
    r"hub_boot|wifi_joined|tls_done|call_done|card_save_done|hub_restart|"
    r"return_boot|return_page_drawn|return_offer_checked) (?P<ms>0|[1-9][0-9]{0,19})"
)


def timing_map(log: str) -> dict[str, list[int]]:
    out: dict[str, list[int]] = {}
    for line in log.splitlines():
        match = TIMING.fullmatch(line)
        if match:
            out.setdefault(match.group("stage"), []).append(int(match.group("ms")))
    return out


def refresh_counts(log: str) -> list[int]:
    return [int(count) for _, count in WORK.findall(log)]


def boot_hub_return(firmware: Path, read: Path, book: bytes, directory: Path,
                    code: int, keys=(), conf=None, with_offer: bool = False,
                    offered: tuple[int, int] = OFFERED, rival: bool = False,
                    gap: bool = False):
    world = seed_world(read, book, directory, with_offer=with_offer, offered=offered,
                       rival=rival, gap=gap)
    preview_driver.write_conf(world, conf or {})
    preview_driver.fresh(world)
    write_request_word(world, HUB_RETURN_MAGIC + code)
    reason, left = rust_preview.boot(firmware, world, keys, "software")
    log = (world / "serial.log").read_text(errors="replace")
    return world, reason, left, log


def seed_world(read: Path, book: bytes, scratch: Path, with_key: bool = False,
               with_offer: bool = True, offered: tuple[int, int] = OFFERED,
               rival: bool = False, gap: bool = False) -> Path:
    directory = scratch / "world"
    shutil.copytree(read, directory)
    if with_offer:
        state = directory / "card/Newt/State"
        with tempfile.TemporaryDirectory(prefix="newt-hub-seed-") as tmp:
            out = Path(tmp)
            cmd = [str(hub_preview.SEEDER), str(hub_preview.SEED), "1", "ca", str(out),
                   hashlib.sha256(book).hexdigest(), str(offered[0]), str(offered[1])]
            if rival:
                cmd.append("rival")
            elif gap:
                cmd.append("gap")
            subprocess.run(cmd, check=True, capture_output=True, text=True)
            for name in ("newt-hub.nhj", "newt-hub.nhr"):
                shutil.copyfile(out / name, state / name)
            (record,) = out.glob("nh*.nhb")
            shutil.copyfile(record, state / record.name)
            if with_key:
                key_dir = directory / "nvs/newt_hub"
                key_dir.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(out / "newt-hub-sim.provision", key_dir / "key")
    return directory


def write_request_word(directory: Path, word: int) -> None:
    retained = directory / "retained.bin"
    raw = bytearray(retained.read_bytes()) if retained.exists() else bytearray((SLEEP_WORDS + SD_RESUME_WORDS) * 4)
    if len(raw) < (SLEEP_WORDS + SD_RESUME_WORDS) * 4:
        raw.extend(b"\x00" * ((SLEEP_WORDS + SD_RESUME_WORDS) * 4 - len(raw)))
    base = SLEEP_WORDS * 4
    struct.pack_into("<I", raw, base, 0)
    struct.pack_into("<I", raw, base + 4, word)
    struct.pack_into("<I", raw, base + (SD_RESUME_WORDS - 1) * 4, (~word) & 0xFFFF_FFFF)
    retained.write_bytes(raw)


def run(firmware: Path, directory: Path, keys, conf=None, kind="power-on"):
    preview_driver.write_conf(directory, conf or {"store.refuse": "", "store.refuse.after": "0"})
    preview_driver.fresh(directory)
    return rust_preview.run(firmware, directory, keys, kind)


def reask_on_home_read_reopen_and_sleep_wake(firmware, read, book, scratch):
    """After Back on an offer, Home -> Read reopen asks again without any page
    turn, and Sleep -> Wake asks again without any page turn."""
    directory = seed_world(read, book, scratch)
    # 1. Boot opens book -> offer asks.
    # 2. BACK closes offer, BACK goes Home, BACK (Read on Home) reopens book (no page turn) -> must ask again.
    # 3. BACK closes offer, POWER sleeps, WAKE wakes book (no page turn) -> must ask again.
    _, log = run(firmware, directory, (BACK, BACK, BACK, BACK, POWER, WAKE))
    asks = log.count(ASKED)
    if asks < 2:
        return f"Home -> Read reopen did not re-ask (asked {asks} time(s))"
    if asks < 3:
        return f"Sleep -> Wake did not re-ask (asked {asks} time(s))"
    return None


def hint_admitted_open_without_progress_settles_accepted_open(firmware, read, book, scratch):
    """A hint-admitted open with no saved progress record leaves ACCEPTED_OPEN_OWED
    set until verification completes; hub_settle_open_image must save it so the
    offer can ask."""
    directory = seed_world(read, book, scratch, offered=(1, 0))
    for record in (directory / "card/Newt/State").glob("*.nrs"):
        record.unlink()
    _, log = run(firmware, directory, (CONFIRM, CONFIRM))
    if log.count(ASKED) != 1:
        return f"hint-admitted open without progress did not ask after settling accepted open (asked {log.count(ASKED)} time(s))"
    return None


def refused_reopen_save_does_not_show_offer(firmware, read, book, scratch):
    """When the idle save at Home -> Read reopen is refused, the page stays
    unsettled, the offer does not appear, and hub_idle_image does not keep
    retrying mid-reading."""
    directory = seed_world(read, book, scratch)
    # 1. Boot opens book -> offer asks once.
    # 2. BACK closes offer, BACK goes Home (step 2 < 3: exit save succeeds).
    # 3. BACK reopens book from Home (step 3 >= 3: resume write refused) ->
    #    reopen idle save fails, place is unsettled, owed clears to false, and
    #    the offer does not appear even after turning a page and waiting.
    _, log = run(
        firmware, directory, (BACK, BACK, BACK, RIGHT, WAIT_MINUTE),
        {"store.refuse": RESUME_WRITE, "store.refuse.after": "3"},
    )
    asks = log.count(ASKED)
    if asks != 1:
        return f"expected only the initial boot offer (1), got {asks}"
    unsettled = log.count(NOT_SETTLED)
    if unsettled != 1:
        return f"expected exactly 1 unsettled reopen check, got {unsettled}"
    return None


def first_sync_retries_owed_selection_and_saves_shown_page(firmware, read, book, scratch):
    for turns in (0, 1, 2):
        world = first_open_world(firmware, book, scratch / str(turns))
        preview_driver.write_conf(world, {
            "press.settle_ms": 0, "idle.settle_ms": 1000,
            "store.refuse": SELECTION_WRITE, "store.refuse.once": 1,
        })
        reason, left = rust_preview.boot(firmware, world, (CONFIRM, CONFIRM, *[RIGHT] * turns, *SYNC), "power-on")
        log = (world / "serial.log").read_text()
        if reason != "restart" or left or "Newt restarting into Hub sync" not in log:
            return f"first Sync stalled after {turns} turns: {log}"
        pages = PAGE.findall(log)
        assert pages and tuple(map(int, pages[-1][:2])) == (0, turns), pages
        # Lose RTC entirely. The only way to recover the shown place is the
        # selected book, progress, and wake destination Sync saved to the card.
        (world / "retained.bin").unlink()
        preview_driver.fresh(world)
        _, restored = rust_preview.run(firmware, world, ())
        if PAGE.findall(restored)[-1:] != pages[-1:]:
            return f"cold boot lost the page after {turns} turns"
    return None


def first_open_world(firmware, book, world):
    preview_driver.world(firmware, world, preview_driver.parse(["--library-fixture", "empty"]))
    (world / "card/Newt/Books/book-s.epub").write_bytes(book)
    hub_preview.seed(world, None)
    return world


def reader_heap_open_stages(firmware, read, book, scratch):
    world = first_open_world(firmware, book, scratch / "stages")
    _, log = run(firmware, world, (*READ, BACK, BACK, POWER, WAKE))
    stages = re.findall(r"Reader heap: stage=(select|home|resume) ", log)
    if stages != ["select", "home", "resume"]:
        return f"unexpected heap stages for Books, Home and wake: {stages}"


def first_sync_refuses_failed_and_unconfirmed_saves(firmware, read, book, scratch):
    for fault, config in (
        ("selection", {"store.refuse": SELECTION_WRITE}),
        ("destination", {"store.drop": "card-sync:/newt-sd/Newt/State/newt-resume.nrs$"}),
    ):
        world = first_open_world(firmware, book, scratch / fault)
        _, log = run(firmware, world, (CONFIRM, CONFIRM, *SYNC),
                     {"press.settle_ms": 0, "idle.settle_ms": 1000, **config})
        if f"{NOT_STARTED}: LocalSaveUnconfirmed" not in log or "Newt restarting into Hub sync" in log:
            return f"first Sync did not refuse to leave after {fault} save fault: {log}"
    return None


def first_sync_refuses_unverified_source(firmware, read, book, scratch):
    # Force the verification owner to report an I/O failure after opening, at
    # the foreground verification boundary of the real Sync operation.
    fault = rust_preview.control([(
        "reader_image_hub_demo.rs",
        "        let committed = self.finish_verification_image(home, ui, logical, events, false);",
        "        self.session.as_mut().unwrap().verification.mark_failed();\n"
        "        let committed = self.finish_verification_image(home, ui, logical, events, false);",
    )])
    world = first_open_world(firmware, book, scratch / "verify")
    _, log = run(fault, world, (CONFIRM, CONFIRM, *SYNC), {
        "press.settle_ms": 0, "idle.settle_ms": 1000,
        "store.refuse": SELECTION_WRITE, "store.refuse.once": 1,
    })
    if f"{NOT_STARTED}: BookNotReady" not in log or "Newt restarting into Hub sync" in log:
        return f"first Sync did not refuse the unverified source: {log}"
    if list((world / "card/Newt/State").glob("nb*.nrs")):
        return "Sync saved a checkpoint for the unverified source"
    return None


def sync_start_identifies_missing_setup_and_wifi(firmware, read, book, scratch):
    world = first_open_world(firmware, book, scratch / "unpaired")
    (world / "card/Newt/State/newt-hub.nhj").unlink()
    _, log = run(firmware, world, (CONFIRM, CONFIRM, *SYNC), {"idle.settle_ms": 1000})
    if f"{NOT_STARTED}: SetupNeeded" not in log:
        return f"unpaired Sync did not direct the reader to setup: {log}"

    world = first_open_world(firmware, book, scratch / "no-wifi")
    reason, left = rust_preview.boot(firmware, world, (CONFIRM, CONFIRM, *SYNC), "power-on")
    if reason != "restart" or left:
        return f"the paired reading boot ended {reason!r}, left {left}"
    reason, left = rust_preview.boot(firmware, world, (), "software")
    retained = (world / "retained.bin").read_bytes()
    (word,) = struct.unpack_from("<I", retained, (SLEEP_WORDS + 1) * 4)
    if (reason, left, word) != ("restart", [], HUB_RETURN_MAGIC + 11):
        return f"no-Wi-Fi boot did not return WifiNeeded: {reason!r}, {left}, {word:#x}"
    if (world / "hub-requests.txt").exists():
        return "Sync sent requests without a saved Wi-Fi network"
    return None


def not_started_sync_shows_notice_instead_of_silent_page(firmware, read, book, scratch):
    """When hub_press_image cannot start Sync (refused card close on press),
    it shows the not-started/unconfirmed notice instead of silently returning
    to a bare reading page, and a later press clears it."""
    # Baseline: bare page after dismissing the offer with BACK.
    bare_dir = seed_world(read, book, scratch / "bare")
    bare_frames, _ = run(firmware, bare_dir, (BACK,))
    bare_pbm = (bare_dir / "frame.pbm").read_bytes()

    # Sync with card-close refused on the book record -> Sync does not start.
    # Capture before the 3 s auto-dismiss so the notice itself is observed.
    fail_dir = seed_world(read, book, scratch / "fail")
    _, log = run(
        firmware, fail_dir, (BACK, *SYNC),
        {"store.refuse": RECORD_CLOSE, "store.refuse.after": "1", "idle.settle_ms": "1000"},
    )
    if NOT_STARTED not in log:
        return "Sync unexpectedly started despite refused book-record close"
    if "Newt restarting into Hub sync" in log:
        return "Sync restarted after refusal"
    fail_pbm = (fail_dir / "frame.pbm").read_bytes()
    if fail_pbm == bare_pbm:
        return "not-started Sync silently returned to the bare page with no notice"
    saved, reason, left, _ = boot_hub_return(
        firmware, read, book, scratch / "save-unconfirmed", 14, conf={"idle.settle_ms": "1000"})
    if reason != "idle" or left or (saved / "frame.pbm").read_bytes() != fail_pbm:
        return "press-side unconfirmed close did not show the local save notice"

    # A normal press after the not-started notice clears it cleanly.
    clean_dir = seed_world(read, book, scratch / "clear")
    run(
        firmware, clean_dir, (BACK, *SYNC, CONFIRM, BACK),
        {"store.refuse": RECORD_CLOSE, "store.refuse.after": "1",
         "press.settle_ms": "1000", "idle.settle_ms": "1000"},
    )
    if (clean_dir / "frame.pbm").read_bytes() != bare_pbm:
        return "notice did not clear after subsequent input"
    return None


def duplicate_presses_during_sync_are_drained(firmware, read, book, scratch):
    """Extra Confirm presses queued right behind Sync are drained rather than
    opening the menu, dismissing the not-started notice, or starting a second
    Sync. On HubReturn, a stale queued press before return settles is ignored."""
    fail_dir = seed_world(read, book, scratch / "single")
    run(
        firmware, fail_dir, (BACK, *SYNC),
        {"store.refuse": RECORD_CLOSE, "store.refuse.after": "1", "idle.settle_ms": "1000"},
    )
    single_pbm = (fail_dir / "frame.pbm").read_bytes()

    dup_dir = seed_world(read, book, scratch / "dup")
    _, log = run(
        firmware, dup_dir, (BACK, *SYNC, QUEUED, CONFIRM, QUEUED, CONFIRM),
        {"store.refuse": RECORD_CLOSE, "store.refuse.after": "1", "idle.settle_ms": "1000"},
    )
    if log.count(NOT_STARTED) != 1:
        return f"queued duplicates ran Sync {log.count(NOT_STARTED)} times"
    if (dup_dir / "frame.pbm").read_bytes() != single_pbm:
        return "queued duplicate presses acted on the page after Sync did not start"
    return None


def timing_rows_match_closed_set_allowlist(firmware, read, book, scratch):
    """Sync -> Hub boot -> return logs closed-set numeric timing rows that
    every stage matches, with zero arbitrary text."""
    directory = seed_world(read, book, scratch)
    _, log = run(firmware, directory, (BACK, RIGHT, *SYNC))
    rows = [line for line in log.splitlines() if "Newt Hub timing:" in line]
    stages = []
    for row in rows:
        match = TIMING.fullmatch(row)
        if not match:
            return f"timing row did not match closed-set regex: {row!r}"
        stages.append(match.group("stage"))
    required = [
        "press_accepted", "ack_drawn", "save_done", "press_restart",
        "hub_boot", "hub_restart",
        "return_boot", "return_page_drawn", "return_offer_checked",
    ]
    position = 0
    for stage in required:
        try:
            position = stages.index(stage, position) + 1
        except ValueError:
            return f"missing or out-of-order timing stage {stage!r} in {stages}"
    return None


def hub_sync_notice_clears_after_timeout(firmware, read, book, scratch):
    """Success and failure Hub sync result notices stay up before 3 s, then
    clear themselves with exactly one extra refresh to the bare reading page."""
    bare_dir = seed_world(read, book, scratch / "bare", with_offer=False)
    run(firmware, bare_dir, ())
    bare_pbm = (bare_dir / "frame.pbm").read_bytes()

    for code in (1, 3, 6, 8):  # Synced, Unreachable, SaveUnconfirmed, SyncUnconfirmed.
        # 1800 ms stays under firmware SETTLE_MS (2000 ms) even after immediate
        # HubReturn verification resets ports.c's settled counter.
        early, reason, left, early_log = boot_hub_return(
            firmware, read, book, scratch / f"early-{code}", code,
            conf={"idle.settle_ms": "1800", "work.trace": "1"})
        if reason != "idle" or left:
            return f"early notice {code} ended {reason!r}, left {left}"
        if (early / "frame.pbm").read_bytes() == bare_pbm:
            return f"notice {code} did not show before timeout"
        if len(PAGE.findall(early_log)) != 1:
            return f"notice {code} painted {len(PAGE.findall(early_log))} pages before timeout"
        early_refreshes = sum(refresh_counts(early_log))
        if early_refreshes != 1:
            return f"notice {code} used {early_refreshes} refreshes on HubReturn, expected 1"

        cleared, reason, left, log = boot_hub_return(
            firmware, read, book, scratch / f"cleared-{code}", code, conf={"work.trace": "1"})
        if reason != "idle" or left:
            return f"cleared notice {code} ended {reason!r}, left {left}"
        if (cleared / "frame.pbm").read_bytes() != bare_pbm:
            return f"notice {code} did not auto-clear after timeout"
        if sum(refresh_counts(log)) != early_refreshes + 1 or len(PAGE.findall(log)) != 2:
            return f"notice {code} used {refresh_counts(log)} refreshes (early {early_refreshes})"

    # Without sampled clock telemetry, the preview has an idle window in
    # which the short notice has cleared and the long notice is still painted.
    timed = scratch / "timed"
    preview_driver.world(firmware, timed, preview_driver.parse(["--library-fixture", "empty"]))
    (timed / "card/Newt/Books/book-s.epub").write_bytes(book)
    run(firmware, timed, READ)
    preview_driver.fresh(timed)
    for code, settle_ms, pages in ((1, 2_500, 2), (9, 2_500, 1), (9, 3_500, 2)):
        _, reason, left, log = boot_hub_return(
            firmware, timed, book, scratch / f"timed-{code}-{settle_ms}", code,
            conf={"idle.settle_ms": str(settle_ms), "work.trace": "1"})
        if reason != "idle" or left:
            return f"timed notice ended {reason!r}, left {left}"
        if len(PAGE.findall(log)) != pages:
            return f"notice {code} painted the wrong number of pages at {settle_ms} idle ms"

    # Press-side failure (Sync couldn't save/start) also auto-clears after 3 s.
    fail_dir = seed_world(read, book, scratch / "press-fail", with_offer=False)
    _, log = run(firmware, fail_dir, SYNC,
                 {"store.refuse": RECORD_CLOSE, "store.refuse.after": "1", "work.trace": "1"})
    if NOT_STARTED not in log:
        return "press-side failure test unexpectedly started Sync"
    if (fail_dir / "frame.pbm").read_bytes() != bare_pbm:
        return "press-side failure notice did not auto-clear after timeout"
    if refresh_counts(log)[-1] != 3:  # ack card + notice page + 1 timeout clear
        return f"press-side failure used {refresh_counts(log)[-1]} final refreshes, expected 3"
    return None


def press_clears_hub_sync_notice_and_keeps_effect(firmware, read, book, scratch):
    """Pressing Next while the notice shows turns the page, clears the notice,
    and triggers no extra refresh after 3 s; Sleep before 3 s sleeps cleanly."""
    base_dir = seed_world(read, book, scratch / "next-bare", with_offer=False)
    _, base_log = run(firmware, base_dir, (RIGHT,), {"work.trace": "1"})
    next_pbm = (base_dir / "frame.pbm").read_bytes()
    next_page = PAGE.findall(base_log)[-1]

    pressed, reason, left, log = boot_hub_return(
        firmware, read, book, scratch / "press-next", 1, keys=(RIGHT,),
        conf={"press.settle_ms": "1000", "work.trace": "1"})
    if reason != "idle" or left:
        return f"press-next ended {reason!r}, left {left}"
    pages = PAGE.findall(log)
    if not pages or pages[-1] != next_page:
        return f"press did not turn the page: got {pages}, expected {next_page}"
    if (pressed / "frame.pbm").read_bytes() != next_pbm:
        return "press did not clear the notice on the turned page"
    # 1 single paint on HubReturn + 1 page turn = 2 refreshes total (no timer refresh).
    if len(pages) != 2 or sum(refresh_counts(log)) != 2:
        return f"press triggered extra refresh: pages={len(pages)} refreshes={refresh_counts(log)} expected 2"

    # Sleep before 3 s clears the notice and never re-shows it on wake.
    slept, reason, left, _ = boot_hub_return(
        firmware, read, book, scratch / "press-sleep", 1, keys=(POWER,), conf={"press.settle_ms": "1000"})
    if reason != "sleep" or left:
        return f"sleep before timeout ended {reason!r}, left {left}"
    preview_driver.write_conf(slept, {"idle.settle_ms": "1000", "work.trace": "1"})
    preview_driver.fresh(slept)
    reason, left = rust_preview.boot(firmware, slept, (), "deep-sleep")
    wake_log = (slept / "serial.log").read_text(errors="replace")
    if reason != "idle" or left or len(PAGE.findall(wake_log)) != 1:
        return f"wake after sleep-before-timeout ended {reason!r}, pages {len(PAGE.findall(wake_log))}"
    return None


def hub_boot_does_not_repaint_sync_card(firmware, read, book, scratch):
    """Hub boot never repaints the Sync card already on glass; its exit
    returns to the reading boot, which paints the page and failure notice."""
    hub_dir = seed_world(read, book, scratch / "hub-boot", with_key=True, with_offer=True)
    preview_driver.write_conf(hub_dir, {"wifi.networks": "-40,1,BenchNet", "wifi.join": "timeout"})
    preview_driver.fresh(hub_dir)
    write_request_word(hub_dir, WIFI_MAGIC)
    reason, left = rust_preview.boot(firmware, hub_dir, (RIGHT, CONFIRM, BACK), "software")
    if reason not in ("idle", "restart") or left:
        return f"wifi setup ended {reason!r}, left {left}"

    # Run HubSync boot: must perform 0 panel refreshes, disable Wi-Fi power save
    # before connect_station, and exit via restart.
    preview_driver.write_conf(hub_dir, {"wifi.join": "not-found", "work.trace": "1", "wifi.trace_ps": "1"})
    preview_driver.fresh(hub_dir)
    write_request_word(hub_dir, HUB_SYNC_MAGIC)
    reason, left = rust_preview.boot(firmware, hub_dir, (), "software")
    log = (hub_dir / "serial.log").read_text(errors="replace")
    if reason != "restart" or left:
        return f"hub boot ended {reason!r}, left {left}"
    if sum(refresh_counts(log)) != 0 or (hub_dir / "frame.pbm").exists():
        return f"hub boot unexpectedly painted panel: refreshes={refresh_counts(log)}"
    ps_trace = (hub_dir / "wifi-ps.txt").read_text() if (hub_dir / "wifi-ps.txt").exists() else ""
    if ps_trace.strip() != "ps_off_before_connect=1":
        return f"hub boot did not turn Wi-Fi power save off before connect_station: {ps_trace!r}"
    # Follow the HubReturn it wrote: reading boot paints the page + notice once
    # (and immediately opens the seeded offer on a second refresh).
    preview_driver.write_conf(hub_dir, {"idle.settle_ms": "1800", "work.trace": "1"})
    preview_driver.fresh(hub_dir)
    reason, left = rust_preview.boot(firmware, hub_dir, (), "software")
    ret_log = (hub_dir / "serial.log").read_text(errors="replace")
    if reason != "idle" or left or len(PAGE.findall(ret_log)) != 2 or ASKED not in ret_log or sum(refresh_counts(ret_log)) != 2:
        return f"HubReturn after Hub boot ended {reason!r}, pages={len(PAGE.findall(ret_log))}, refreshes={refresh_counts(ret_log)}"
    return None


def hub_return_single_paint_and_slow_path_fallback(firmware, read, book, scratch):
    """HubReturn paints the book page once (with or without notice, and even
    when a bare resume picture exists on SD). When hints miss, it falls back
    to painting Opening... before full reopen."""
    # 1. Fast path with no resume picture: 1 refresh for code 0, 1, 8.
    for code in (0, 1, 8):
        _, reason, left, log = boot_hub_return(
            firmware, read, book, scratch / f"fast-{code}", code,
            conf={"idle.settle_ms": "1800", "work.trace": "1"})
        if reason != "idle" or left:
            return f"fast HubReturn {code} ended {reason!r}, left {left}"
        if sum(refresh_counts(log)) != 1:
            return f"fast HubReturn {code} used {refresh_counts(log)} refreshes, expected 1"

    # 2. Fast path WITH a bare resume picture saved (from exiting to Home):
    #    HubReturn with notice (code 1) must still paint once, not bare+notice.
    pic_world = seed_world(read, book, scratch / "with-pic", with_offer=False)
    run(firmware, pic_world, (BACK,))  # Home exit writes resume picture
    preview_driver.write_conf(pic_world, {"idle.settle_ms": "1800", "work.trace": "1"})
    preview_driver.fresh(pic_world)
    write_request_word(pic_world, HUB_RETURN_MAGIC + 1)
    reason, left = rust_preview.boot(firmware, pic_world, (), "software")
    pic_log = (pic_world / "serial.log").read_text(errors="replace")
    if reason != "idle" or left:
        return f"with-picture HubReturn ended {reason!r}, left {left}"
    if sum(refresh_counts(pic_log)) != 1:
        return f"with-picture HubReturn used {refresh_counts(pic_log)} refreshes, expected 1"

    # 3. Slow-path fallback: remove cached hints/receipt under Newt/Cache ->
    #    hints miss, so HubReturn paints Opening... (or First open...) + page (2 refreshes).
    slow_world = seed_world(read, book, scratch / "slow", with_offer=False)
    cache_dir = slow_world / "card/Newt/Cache"
    if cache_dir.exists():
        shutil.rmtree(cache_dir)
    preview_driver.write_conf(slow_world, {"idle.settle_ms": "1800", "work.trace": "1"})
    preview_driver.fresh(slow_world)
    write_request_word(slow_world, HUB_RETURN_MAGIC + 1)
    reason, left = rust_preview.boot(firmware, slow_world, (), "software")
    slow_log = (slow_world / "serial.log").read_text(errors="replace")
    if reason != "idle" or left:
        return f"slow-path HubReturn ended {reason!r}, left {left}"
    if sum(refresh_counts(slow_log)) < 2:
        return f"slow-path HubReturn did not paint Opening fallback: refreshes={refresh_counts(slow_log)}"
    return None


def hub_return_interrupted_open_covers_sync_card_with_opening(firmware, read, book, scratch):
    """When a press interrupts the one-paint HubReturn open, Opening... covers
    the Sync card immediately before open_boot returns and before the owed
    reopen begins."""
    re_dir, reason, left, re_log = boot_hub_return(
        firmware, read, book, scratch / "interrupted-reopen", 1,
        conf={"card.back": "/Pages/", "card.after_refresh": "0",
              "card.button": str(BACK), "card.trace": "/Newt", "card.trace.paint": "1",
              "idle.settle_ms": "1000", "work.trace": "1"})
    if reason != "idle" or left:
        return f"interrupted HubReturn reopen ended {reason!r}, left {left}"
    if len(PAGE.findall(re_log)) != 1:
        return f"interrupted HubReturn reopen painted {len(PAGE.findall(re_log))} pages, expected 1"
    trace = (re_dir / "card-trace.txt").read_text().splitlines()
    paints = [i for i, line in enumerate(trace) if line == "paint /newt-sd/Newt"]
    receipt_opens = [i for i, line in enumerate(trace) if line.startswith("open ") and line.endswith(".RCP")]
    if not paints or len(receipt_opens) < 2:
        return f"interrupted HubReturn trace incomplete: paints={paints} receipts={receipt_opens}"
    if paints[0] > receipt_opens[1]:
        return f"interrupted HubReturn left Sync card uncovered until owed reopen (paint@{paints[0]} > receipt@{receipt_opens[1]})"
    if len(paints) < 2 or sum(refresh_counts(re_log)) != 2:
        return f"interrupted HubReturn used {refresh_counts(re_log)} refreshes and {len(paints)} paint events, expected 2"
    return None


def hub_return_offer_check_runs_without_settle_and_press_cancels(firmware, read, book, scratch):
    """After HubReturn, pending verification and the offer check run without
    waiting SETTLE_MS (2000 ms), while a press cancels verification immediately."""
    world, reason, left, log = boot_hub_return(
        firmware, read, book, scratch / "fast-offer", 0,
        conf={"idle.settle_ms": "1000", "work.trace": "1"}, with_offer=True)
    if reason != "idle" or left:
        return f"fast-offer HubReturn ended {reason!r}, left {left}"
    if ASKED not in log:
        return "offer did not appear on HubReturn"
    times = timing_map(log)
    if "return_page_drawn" not in times or "return_offer_checked" not in times:
        return f"missing timing rows: {times}"
    delta = times["return_offer_checked"][0] - times["return_page_drawn"][0]
    if delta >= 1000:
        return f"HubReturn offer check waited too long ({delta} ms >= 1000 ms)"

    # A press queued during HubReturn's immediate source verification cancels
    # the fast offer check and turns the page cleanly.
    pressed, reason, left, press_log = boot_hub_return(
        firmware, read, book, scratch / "cancel-verify", 0, keys=(),
        conf={"card.back": ".epub", "card.after_refresh": "1", "card.button": str(RIGHT),
              "idle.settle_ms": "1000", "work.trace": "1"},
        with_offer=True)
    if reason != "idle" or left:
        return f"press-during-verify ended {reason!r}, left {left}"
    pages = PAGE.findall(press_log)
    if len(pages) < 2 or pages[-1] == pages[0]:
        return f"press during HubReturn verification did not turn the page: {pages}"
    if ASKED in press_log:
        return "offer appeared before handling the pending press"
    return None


def _configure_layout(firmware: Path, base_world: Path, dst: Path, orientation_clicks: int, size_clicks: int):
    """Apply Reading Settings orientation/text size on the real firmware UI,
    turn to page 2 (0-indexed page 1) of chapter 1, and wait to save progress."""
    shutil.copytree(base_world, dst)
    keys = []
    if orientation_clicks or size_clicks:
        # Page -> Menu -> Reading settings (row 2)
        keys += [CONFIRM, RIGHT, RIGHT, CONFIRM]
        # Row 0: Orientation
        keys += [CONFIRM] * orientation_clicks
        # Row 1: Text size
        keys += [RIGHT] + [CONFIRM] * size_clicks
        # Row 5: Save and return (from row 1 -> 4 RIGHT presses: Font, SlimProgressBar, Refresh, Save)
        keys += [RIGHT, RIGHT, RIGHT, RIGHT, CONFIRM]
    # Advance from page 1 to page 2 (0-indexed page 1) and save durable checkpoint.
    keys += [RIGHT, WAIT_MINUTE]
    _, log = run(firmware, dst, tuple(keys))
    pages = PAGE.findall(log)
    assert pages, f"no Reader page logged during layout setup: {log[-500:]}"
    p2 = pages[-1]
    assert p2[0] == "0" and p2[1] == "1", f"expected spine 0 page 1, got {p2}"
    p2_start = int(p2[3])
    # Probe page 3's start on a throwaway copy to get exact page boundary.
    probe_dir = dst.parent / (dst.name + "-probe")
    shutil.copytree(dst, probe_dir)
    _, probe_log = run(firmware, probe_dir, (RIGHT,))
    probe_pages = PAGE.findall(probe_log)
    assert len(probe_pages) >= 2, f"could not read page 3 start: {probe_pages}"
    p3 = probe_pages[-1]
    assert p3[0] == "0" and p3[1] == "2", f"expected spine 0 page 2, got {p3}"
    p3_start = int(p3[3])
    return p2_start, p3_start


def hub_sync_notices_fit_portrait_and_landscape_text_sizes(firmware, read, book, scratch):
    """Render Sync's unconfirmed and challenge refusal notices in both
    orientations at the default and largest reading text sizes."""
    lantern = (ROOT / "tests/fixtures/the-small-lantern.epub").read_bytes()
    base = scratch / "lantern-base"
    preview_driver.world(firmware, base, preview_driver.parse(
        ["--telemetry", "sample", "--library-fixture", "empty"]))
    folder = base / "card/Newt/Books"
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "the-small-lantern.epub").write_bytes(lantern)
    rust_preview.run(firmware, base, (CONFIRM, CONFIRM, WAIT_MINUTE))
    preview_driver.fresh(base)

    # Default TextSize is Px30; cycle is Px22 -> Px24 -> Px27 -> Px30 -> Px34 -> Px22.
    # So from Px30: 0 = default (Px30), 1 = largest (Px34), 2 = smallest (Px22).
    layouts = [
        ("portrait-default", 0, 0),
        ("portrait-largest", 0, 1),
        ("landscape-default", 1, 0),
        ("landscape-largest", 1, 1),
    ]
    for name, ori, sz in layouts:
        layout_world = scratch / f"notice-{name}"
        _configure_layout(firmware, base, layout_world, ori, sz)
        bare, reason, left, _ = boot_hub_return(
            firmware, layout_world, lantern, scratch / f"bare-{name}", 0,
            conf={"idle.settle_ms": "1800"})
        if reason != "idle" or left:
            return f"{name} bare ended {reason!r}, left {left}"
        bare_pbm = (bare / "frame.pbm").read_bytes()
        shown_frames = {}
        for code in (6, 8, 9):
            shown, reason, left, _ = boot_hub_return(
                firmware, layout_world, lantern, scratch / f"show-{name}-{code}", code,
                conf={"idle.settle_ms": "1800"})
            if reason != "idle" or left:
                return f"{name} code {code} ended {reason!r}, left {left}"
            pbm = (shown / "frame.pbm").read_bytes()
            if pbm == bare_pbm:
                return f"{name} code {code} drew no notice"
            shown_frames[code] = pbm
            cleared, reason, left, _ = boot_hub_return(
                firmware, layout_world, lantern, scratch / f"clear-{name}-{code}", code)
            if reason != "idle" or left:
                return f"{name} code {code} clear ended {reason!r}, left {left}"
            if (cleared / "frame.pbm").read_bytes() != bare_pbm:
                return f"{name} code {code} did not auto-clear"
        if shown_frames[6] != shown_frames[8]:
            return f"{name}: code 6 (SaveUnconfirmed) and code 8 (SyncUnconfirmed) rendered differently"
        if shown_frames[9] == shown_frames[8]:
            return f"{name}: challenge refusal drew the same notice as SyncUnconfirmed"
    return None


def holding_check_survives_card_button_interrupt(firmware, read, book, scratch):
    """An offer on the next page triggers holding()'s page turn; injecting
    Back during that turn must leave the page unchanged, latch no failure
    status, and still Ask."""
    lantern = (ROOT / "tests/fixtures/the-small-lantern.epub").read_bytes()
    base = scratch / "lantern-base"
    preview_driver.world(firmware, base, preview_driver.parse(
        ["--telemetry", "sample", "--library-fixture", "empty"]))
    folder = base / "card/Newt/Books"
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "the-small-lantern.epub").write_bytes(lantern)
    rust_preview.run(firmware, base, (CONFIRM, CONFIRM, WAIT_MINUTE))
    preview_driver.fresh(base)

    layout_world = scratch / "portrait-p2"
    p2_start, p3_start = _configure_layout(firmware, base, layout_world, 0, 0)
    bare, reason, left, _ = boot_hub_return(
        firmware, layout_world, lantern, scratch / "bare", 0, conf={"idle.settle_ms": "1000"})
    if reason != "idle" or left:
        return f"bare ended {reason!r}, left {left}"
    bare_pbm = (bare / "frame.pbm").read_bytes()

    # Inject Back during holding()'s /Pages/ read on the next-page offer.
    # Expect: holding() completes cleanly without latching failure, Ask opens,
    # and the queued Back closes the Ask back onto the unchanged page 2.
    world, reason, left, log = boot_hub_return(
        firmware, layout_world, lantern, scratch / "interrupt-holding-back", 0,
        conf={"card.back": "/Pages/", "card.after_refresh": "1",
              "card.button": str(BACK), "idle.settle_ms": "1000", "work.trace": "1"},
        with_offer=True, offered=(0, p3_start))
    if reason != "idle" or left:
        return f"interrupted holding (Back) ended {reason!r}, left {left}"
    if ASKED not in log:
        return f"interrupted holding (Back) did not Ask: {log[-800:]}"
    diags = DIAG.findall(log)
    if not diags or diags[-1] != ("1", "0", str(p2_start)):
        return f"interrupted holding (Back) latched failure or moved page: diag={diags}"
    if (world / "frame.pbm").read_bytes() != bare_pbm:
        return "interrupted holding (Back) changed the shown page frame"

    # Also inject Right during holding()'s /Pages/ read: Ask still opens on
    # unchanged page 2 with no latched failure, and Right moves focus to Stay.
    rworld, reason, left, rlog = boot_hub_return(
        firmware, layout_world, lantern, scratch / "interrupt-holding-right", 0,
        conf={"card.back": "/Pages/", "card.after_refresh": "1",
              "card.button": str(RIGHT), "idle.settle_ms": "1000", "work.trace": "1"},
        with_offer=True, offered=(0, p3_start))
    if reason != "idle" or left:
        return f"interrupted holding (Right) ended {reason!r}, left {left}"
    if ASKED not in rlog:
        return f"interrupted holding (Right) did not Ask: {rlog[-800:]}"
    rdiags = DIAG.findall(rlog)
    if not rdiags or rdiags[-1] != ("1", "0", str(p2_start)):
        return f"interrupted holding (Right) latched failure or moved page: diag={rdiags}"
    if (rworld / "frame.pbm").read_bytes() == bare_pbm:
        return "interrupted holding (Right) did not leave the Ask sheet visible"
    return None


def offer_on_shown_page_retires_silently_across_layouts(firmware, read, book, scratch):
    """Across portrait and landscape at smallest (Px22), default (Px27), and
    largest (Px34) text sizes with the CC0 book:
      - place inside shown page -> retired silently, frame unchanged, no re-offer;
      - rival or gap place inside shown page -> retired silently;
      - place at exact shown page start -> retired silently;
      - place at next page's start (boundary) -> Ask, then Go moves 1 page;
      - place on another chapter -> Ask."""
    lantern = (ROOT / "tests/fixtures/the-small-lantern.epub").read_bytes()
    base = scratch / "lantern-base"
    preview_driver.world(firmware, base, preview_driver.parse(
        ["--telemetry", "sample", "--library-fixture", "empty"]))
    folder = base / "card/Newt/Books"
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "the-small-lantern.epub").write_bytes(lantern)
    rust_preview.run(firmware, base, (CONFIRM, CONFIRM, WAIT_MINUTE))
    preview_driver.fresh(base)

    # From default Px30: 2 Confirm = Px22 (smallest), 0 = Px30 (default), 1 = Px34 (largest).
    layouts = [
        ("portrait-smallest", 0, 2),
        ("portrait-default", 0, 0),
        ("portrait-largest", 0, 1),
        ("landscape-smallest", 1, 2),
        ("landscape-default", 1, 0),
        ("landscape-largest", 1, 1),
    ]
    for name, ori, sz in layouts:
        layout_world = scratch / f"layout-{name}"
        p2_start, p3_start = _configure_layout(firmware, base, layout_world, ori, sz)
        inside = (p2_start + p3_start) // 2
        if not (p2_start < inside < p3_start):
            return f"{name}: degenerate page range [{p2_start}, {p3_start})"

        # Bare frame baseline on page 2.
        bare, reason, left, _ = boot_hub_return(
            firmware, layout_world, lantern, scratch / f"bare-{name}", 0,
            conf={"idle.settle_ms": "1000"})
        if reason != "idle" or left:
            return f"{name}: bare ended {reason!r}, left {left}"
        bare_pbm = (bare / "frame.pbm").read_bytes()

        # 1. Place strictly inside shown page -> retired silently, frame unchanged,
        #    and reopening does not re-offer it.
        in_dir, reason, left, in_log = boot_hub_return(
            firmware, layout_world, lantern, scratch / f"inside-{name}", 0,
            conf={"idle.settle_ms": "1000"}, with_offer=True, offered=(0, inside))
        if reason != "idle" or left:
            return f"{name} inside({inside}): ended {reason!r}, left {left}"
        if RETIRED not in in_log or ASKED in in_log:
            return f"{name} inside({inside}): expected silent Retired, log had ask={ASKED in in_log} retired={RETIRED in in_log}"
        if (in_dir / "frame.pbm").read_bytes() != bare_pbm:
            return f"{name} inside({inside}): shown frame changed after silent retirement"
        # Reopen again: offer is retired on card -> Nothing (never re-offered).
        preview_driver.write_conf(in_dir, {"idle.settle_ms": "1000"})
        preview_driver.fresh(in_dir)
        write_request_word(in_dir, HUB_RETURN_MAGIC)
        reason, left = rust_preview.boot(firmware, in_dir, (), "software")
        re_log = (in_dir / "serial.log").read_text(errors="replace")
        if reason != "idle" or left or NOTHING not in re_log or ASKED in re_log:
            return f"{name} inside reopen: expected Nothing, ask={ASKED in re_log}"

        # 1b/1c. Rival and gap places strictly inside shown page -> retired
        #        silently, frame unchanged, no re-offer.
        if name == "portrait-smallest":
            for tag, is_rival, is_gap in (("rival", True, False), ("gap", False, True)):
                sp_dir, reason, left, sp_log = boot_hub_return(
                    firmware, layout_world, lantern, scratch / f"{tag}-inside-{name}", 0,
                    conf={"idle.settle_ms": "1000"}, with_offer=True, offered=(0, inside),
                    rival=is_rival, gap=is_gap)
                if reason != "idle" or left:
                    return f"{name} {tag} inside({inside}): ended {reason!r}, left {left}"
                if RETIRED not in sp_log or ASKED in sp_log:
                    return (f"{name} {tag} inside({inside}): expected silent Retired, "
                            f"log had ask={ASKED in sp_log} retired={RETIRED in sp_log}")
                if (sp_dir / "frame.pbm").read_bytes() != bare_pbm:
                    return f"{name} {tag} inside({inside}): shown frame changed after silent retirement"
                preview_driver.write_conf(sp_dir, {"idle.settle_ms": "1000"})
                preview_driver.fresh(sp_dir)
                write_request_word(sp_dir, HUB_RETURN_MAGIC)
                reason, left = rust_preview.boot(firmware, sp_dir, (), "software")
                re_log = (sp_dir / "serial.log").read_text(errors="replace")
                if reason != "idle" or left or NOTHING not in re_log or ASKED in re_log:
                    return f"{name} {tag} inside reopen: expected Nothing, ask={ASKED in re_log}"

        # 2. Place at exact start of shown page -> retired silently.
        st_dir, reason, left, st_log = boot_hub_return(
            firmware, layout_world, lantern, scratch / f"start-{name}", 0,
            conf={"idle.settle_ms": "1000"}, with_offer=True, offered=(0, p2_start))
        if reason != "idle" or left:
            return f"{name} start({p2_start}): ended {reason!r}, left {left}"
        if RETIRED not in st_log or ASKED in st_log:
            return f"{name} start({p2_start}): expected silent Retired"
        if (st_dir / "frame.pbm").read_bytes() != bare_pbm:
            return f"{name} start({p2_start}): shown frame changed"

        # 3. Place at next page's exact start (boundary) -> Ask, then Go (Previous
        #    from the focused Stay, then Confirm) moves 1 page.
        bd_dir, reason, left, bd_log = boot_hub_return(
            firmware, layout_world, lantern, scratch / f"boundary-{name}", 0,
            keys=(LEFT, CONFIRM), conf={"press.settle_ms": "1000", "idle.settle_ms": "1000"},
            with_offer=True, offered=(0, p3_start))
        if reason != "idle" or left:
            return f"{name} boundary({p3_start}): ended {reason!r}, left {left}"
        if ASKED not in bd_log:
            return f"{name} boundary({p3_start}): did not Ask at page boundary"
        bd_pages = PAGE.findall(bd_log)
        if not bd_pages or (int(bd_pages[-1][0]), int(bd_pages[-1][1]), int(bd_pages[-1][3])) != (0, 2, p3_start):
            return f"{name} boundary({p3_start}): Go did not move one page to (0, 2, {p3_start}), got {bd_pages}"

        # 4. Place on another chapter (spine 1, character 0) -> Ask.
        ch_dir, reason, left, ch_log = boot_hub_return(
            firmware, layout_world, lantern, scratch / f"chapter-{name}", 0,
            conf={"idle.settle_ms": "1000"}, with_offer=True, offered=(1, 0))
        if reason != "idle" or left:
            return f"{name} other-chapter: ended {reason!r}, left {left}"
        if ASKED not in ch_log:
            return f"{name} other-chapter: did not Ask for another chapter"
    return None


def _shown_place(firmware, read, book, scratch) -> tuple[int, int]:
    """The place that starts the page the book reopens on."""
    _, _, _, log = boot_hub_return(firmware, read, book, scratch, 0, conf={"idle.settle_ms": "1000"})
    spine, _, _, character = PAGE.findall(log)[-1]
    return int(spine), int(character)


def sync_that_left_an_offer_asks_or_tells_its_result(firmware, read, book, scratch):
    """A Sync that found another Newt's place ends in Go/Stay or in its result,
    never in silence:
      - the shown page already holds the place: the same notice as without an
        offer, by whether the reading history synced;
      - that place is not the Hub's newest, or the end of the offer is not
        confirmed: never a synced place, and never Go/Stay for the shown page;
      - another place: Go/Stay, the same as before, whatever the history did.
    The same in a boot without memory for the reader's session (NO_SESSION)."""
    def ended(tag, code, offered=None, conf=None):
        world, reason, left, log = boot_hub_return(
            firmware, read, book, scratch / tag, code, conf={"idle.settle_ms": "1000", **(conf or {})},
            with_offer=offered is not None, offered=offered or OFFERED)
        assert reason == "idle" and not left, f"{tag} ended {reason!r}, left {left}"
        return (world / "frame.pbm").read_bytes(), log

    bare, synced, history, place, neither = (ended(f"plain-{code}", code)[0] for code in (0, 1, 2, SYNC_PLACE, 8))
    if len({bare, synced, history, place, neither}) != 5:
        return "two different results drew the same frame"
    # The page shows the charge too.
    low = {frame: ended(f"low-plain-{code}", code, conf=LOW_BATTERY)[0]
           for code, frame in ((1, synced), (2, history), (SYNC_PLACE, place), (8, neither))}
    shown = _shown_place(firmware, read, book, scratch / "shown")
    for code, expected, unconfirmed in (
        (SYNC_OFFER, synced, place), (SYNC_OFFER_HISTORY, history, neither),
        (SYNC_OLD_OFFER, place, place), (SYNC_OLD_OFFER_HISTORY, neither, neither),
    ):
        frame, log = ended(f"held-{code}", code, shown)
        if RETIRED not in log or ASKED in log:
            return f"code {code}: the shown place was not retired: {log[-600:]}"
        if frame == bare:
            return f"code {code}: Sync was silent about a place the page already shows"
        if frame != expected:
            return f"code {code}: the result is not the one shown without an offer"
        # A nearly empty battery puts off other checks, not this one.
        if ended(f"low-{code}", code, shown, LOW_BATTERY)[0] != low[expected]:
            return f"code {code}: no result at a low charge"

        # The same Sync, but the card does not confirm the end of the offer.
        inside = (shown[0], shown[1] + 1)
        for tag, conf, outcome, at in (("unsaved", RETIRE_REFUSED, UNCONFIRMED_RETIRE, shown),
                                       ("lost", RETIRE_LOST, CARD_LOST, shown),
                                       ("unread", SECOND_LOOKUP_FAILS, NOTHING, inside)):
            frame, log = ended(f"{tag}-{code}", code, at, conf)
            if ASKED in log:
                return f"code {code} {tag}: asked about a place the page already shows"
            if outcome not in log:
                return f"code {code} {tag}: the refused save did not reach the offer: {log[-600:]}"
            if frame in (bare, synced, history):
                return f"code {code} {tag}: an unconfirmed place was reported as synced, or not at all"
            if frame != unconfirmed:
                return f"code {code} {tag}: the unconfirmed part is not named"

    asked, _ = ended("asked", 0, OFFERED)
    for code in (SYNC_OFFER, SYNC_OFFER_HISTORY, SYNC_OLD_OFFER, SYNC_OLD_OFFER_HISTORY):
        frame, log = ended(f"asked-{code}", code, OFFERED)
        if ASKED not in log or frame != asked:
            return f"code {code}: Go/Stay changed"
    return None


def interrupted_return_still_tells_its_result(firmware, read, book, scratch):
    """A press that stops the return's open does not cost the reader its
    result: the owed reopen shows it, with or without an offer."""
    shown = _shown_place(firmware, read, book, scratch / "shown")
    for code, offered in ((1, None), (SYNC_OFFER, shown)):
        frames = []
        for tag, conf in (("whole", {}), ("interrupted", INTERRUPTED_OPEN)):
            world, reason, left, _ = boot_hub_return(
                firmware, read, book, scratch / f"{tag}-{code}", code, conf={"idle.settle_ms": "1000", **conf},
                with_offer=offered is not None, offered=offered or OFFERED)
            if reason != "idle" or left:
                return f"code {code} {tag} ended {reason!r}, left {left}"
            opens = [line for line in (world / "serial.log").read_text(errors="replace").splitlines() if PAGE.search(line)]
            if not opens:
                return f"code {code} {tag}: the book did not reopen"
            frames.append((world / "frame.pbm").read_bytes())
        if frames[0] != frames[1]:
            return f"code {code}: the interrupted return lost its result"
    return None


# In the open menu: Reading settings, the refresh interval, Save.
NEW_REFRESH = (RIGHT, RIGHT, CONFIRM, *[RIGHT] * 4, CONFIRM, RIGHT, CONFIRM)


def waiting_result_outlives_settings_but_not_home(firmware, read, book, scratch):
    """A press can come before the offer check. New Reading settings reopen the
    same book, which still shows the result. A Read from Home shows none."""
    shown = _shown_place(firmware, read, book, scratch / "shown")
    for tag, pressed, keys, paints, why in (
        # The press opens the menu. The notice is drawn, and cleared after its time.
        ("settings", CONFIRM, NEW_REFRESH, 2, "new settings lost the result"),
        ("home", BACK, (BACK,), 0, "the result came back after Home"),
    ):
        _, reason, left, log = boot_hub_return(
            firmware, read, book, scratch / tag, SYNC_OFFER, keys=keys, with_offer=True, offered=shown,
            conf={"card.back": ".epub", "card.after_refresh": "1", "card.button": str(pressed)})
        assert reason == "idle" and not left, f"{tag} ended {reason!r}, left {left}"
        before, checked, after = log.partition(RETIRED)
        if not checked or before.count("Reader admission") != 2:
            return f"{tag}: the offer check did not wait for the second open"
        if len(PAGE.findall(after)) != paints:
            return why
    return None


def answered_offer_leaves_no_result(firmware, read, book, scratch):
    """Go/Stay was this Sync's result. After Stay, new Reading settings reopen
    the book, and that offer check has nothing to report."""
    _, reason, left, log = boot_hub_return(
        firmware, read, book, scratch / "stay", SYNC_OFFER, keys=(CONFIRM, CONFIRM, *NEW_REFRESH), with_offer=True)
    assert reason == "idle" and not left, f"ended {reason!r}, left {left}"
    reopened = log.partition(ASKED)[2].partition("Reader admission")[2]
    _, checked, after = reopened.partition(NOTHING)
    if not checked:
        return "no second offer check after Stay"
    if PAGE.search(after):
        return "a result came back after Stay"
    return None


def hub_sync_notice_does_not_return_after_home_read(firmware, read, book, scratch):
    """Leaving to Home before 3 s and reopening via Read never brings the notice
    back and fires no lingering timeout refresh."""
    bare_dir = seed_world(read, book, scratch / "bare", with_offer=False)
    run(firmware, bare_dir, ())
    bare_pbm = (bare_dir / "frame.pbm").read_bytes()

    # Check both early (< 3 s, catches a re-shown notice) and late (> 3 s, catches a lingering timer).
    counts = {}
    for tag, conf in (
        ("early", {"press.settle_ms": "1000", "idle.settle_ms": "1000", "work.trace": "1"}),
        ("late", {"press.settle_ms": "1000", "work.trace": "1"}),
    ):
        reopened, reason, left, log = boot_hub_return(
            firmware, read, book, scratch / f"home-read-{tag}", 1, keys=(BACK, BACK), conf=conf)
        if reason != "idle" or left:
            return f"Home -> Read ({tag}) ended {reason!r}, left {left}"
        if (reopened / "frame.pbm").read_bytes() != bare_pbm:
            return f"notice reappeared after Home -> Read ({tag})"
        if len(PAGE.findall(log)) != 2:
            return f"Home -> Read ({tag}) painted {len(PAGE.findall(log))} pages, expected 2"
        counts[tag] = refresh_counts(log)[-1]
    if counts["late"] != counts["early"]:
        return f"Home -> Read fired lingering timeout refresh: {counts}"
    return None


# Negative controls: each breaks one specific safeguard and proves the test fails.
NO_SETTLE_ACCEPTED_OPEN = (
    ("reader_image_hub_demo.rs", "        self.hub_settle_open_image(home, ui, logical, events);", "        // skipped"),
    "Home -> Read reopen did not re-ask",
)
NO_SETTLE_ACCEPTED_OPEN_BRANCH = (
    ("reader_image_hub_demo.rs", "        if self.selection.flags() & flag::ACCEPTED_OPEN_OWED != 0 {", "        if false {"),
    "did not ask after settling accepted open",
)
SILENT_NOT_STARTED = (
    ("reader_image_hub_demo.rs",
     "        self.reader_ui.notice = newt_reader_ui::notice_for_hub_result(failure);",
     "        self.reader_ui.notice = ReaderUiNotice::None;"),
    "silently returned to the bare page",
)
STALE_SELECTION_NOTICE = (
    ("reader_image_hub_demo.rs",
     "self.selection.publish_selection_notice(&mut self.saves);\n        let digest =",
     "let digest ="),
    "first Sync stalled",
)
NO_DRAIN = (
    ("reader_image_hub_demo.rs", "fn drain_hub_input(events: &mut Events<'_, '_>) {",
     "fn drain_hub_input(events: &mut Events<'_, '_>) { if true { return; }"),
    "queued duplicate presses acted on the page",
)
LONG_NOTICE_TOO_SHORT = (
    ("reader_image_hub_demo.rs", "if length > 60 { 5_000 } else { 3_000 }", "let _ = length; 3_000"),
    "notice 9 painted the wrong number of pages at 2500 idle ms",
)
NO_AUTO_DISMISS = (
    ("reader_image_hub_demo.rs", "        if !self.hub.notice_expired(self.reader_ui.notice, now) {",
     "        if true || !self.hub.notice_expired(self.reader_ui.notice, now) {"),
    "did not auto-clear after timeout",
)
KEEP_NOTICE_ON_PRESS = (
    ("reader-ui/src/dispatch.rs", " || is_hub_sync_notice(ui.notice)", ""),
    "press triggered extra refresh",
)
KEEP_RETURN_NOTICE_ON_REOPEN = (
    ("reader_image_hub_demo.rs",
     "        self.returning_open = false;\n"
     "        self.return_notice = ReaderUiNotice::None;\n",
     ""),
    "notice reappeared after Home -> Read",
)

NO_PRE_CONNECT_PS_OFF = (
    ("hub_entropy.rs", "        if matches!(duty, JoinDuty::Started) { ports.disable_power_save(); }", ""),
    "did not turn Wi-Fi power save off before connect_station",
)
REPAINT_HUB_BOOT = (
    ("hub_sync.rs", "    let facts = state.hub_facts();",
     '    let _ = crate::app_runtime::display::blocking_binary(&mut ui.bus.board, None, newt_c3_board::Refresh::Full, "hub-sync");\n    let facts = state.hub_facts();'),
    "hub boot unexpectedly painted panel",
)
NO_HUB_RETURN_SINGLE_PAINT = (
    ("reader_image_open.rs",
     "        // A wake or boot resume is not the reader asking: Read on Home is.",
     """        if self.hub.is_returning_open() {
            self.acknowledge_work_image(home, ui, logical,
                newt_reader_ui::SlowWork::Opening, events.control, events.action);
        }
        // A wake or boot resume is not the reader asking: Read on Home is."""),
    "expected 1",
)
NO_INTERRUPTED_OPENING_FALLBACK = (
    ("reader_image_open.rs",
     "            if self.hub.is_returning_open() && self.reopen_owed() && !ui.press_answered() {",
     "            if false {"),
    "left Sync card uncovered",
)
NO_FAST_RETURN_OFFER = (
    ("reader_image_work.rs", "            if let Some(repaint) = self.hub_return_idle_image(home, ui, logical, events, delay) {",
     "            if false && self.hub_return_idle_image(home, ui, logical, events, delay).is_some() { let repaint = false;"),
    "offer did not appear",
)
SILENT_HELD_OFFER = (
    ("reader_image_hub_demo.rs", "newt_reader_ui::notice_for_quiet_offer(place && newest, history);", "ReaderUiNotice::None;"),
    "Sync was silent about a place the page already shows",
)
UNCONFIRMED_PLACE_SYNCED = (
    ("reader_image_hub_demo.rs", "matches!(prompted, Sat::Done(Some(Prompted::Retired(Saved::Saved(())))))", "matches!(prompted, Sat::Done(Some(Prompted::Retired(_))))"),
    "an unconfirmed place was reported as synced",
)
UNCONFIRMED_HISTORY_SYNCED = (
    ("reader_image_hub_demo.rs", "HubSyncResult::OfferHistoryUnconfirmed => Some((true, false)),",
     "HubSyncResult::OfferHistoryUnconfirmed => Some((true, true)),"),
    "code 17: the result is not the one shown without an offer",
)
OLD_OFFER_SYNCED = (
    ("reader_image_hub_demo.rs", "HubSyncResult::OldOfferWaiting => Some((false, true)),",
     "HubSyncResult::OldOfferWaiting => Some((true, true)),"),
    "code 18: the result is not the one shown without an offer",
)
ASK_ABOUT_THE_SHOWN_PAGE = (
    ("reader_image_hub_demo.rs", "if !matches!(held, Sat::Done(Some(Prompted::Ask(_)))) {",
     "if matches!(held, Sat::Done(Some(Prompted::Retired(_))) | Sat::Lost) {"),
    "code 16 unread: asked about a place the page already shows",
)
LOSE_RESULT_ON_REOPEN = (
    ("reader_image_hub_demo.rs", "        self.owed = true;\n",
     "        self.owed = true;\n        if !self.returning_open { self.offer_synced = None; }\n"),
    "new settings lost the result",
)
KEEP_RESULT_PAST_HOME = (
    ("reader_image_open.rs", "self.hub.chosen();", "self.hub.finish_return_open();"),
    "the result came back after Home",
)
KEEP_RESULT_PAST_QUESTION = (
    ("reader_image_hub_demo.rs", "        // The question is this Sync's result.\n        self.hub.offer_synced = None;\n", ""),
    "a result came back after Stay",
)
LOW_BATTERY = {"add-books.battery": "15", "add-books.charging": "off"}
WAIT_FOR_CHARGE = (
    ("reader_image_hub_demo.rs", "let due = self.hub.offer_synced.is_some()", "let due = false"),
    "code 16: no result at a low charge",
)
NO_SESSION = ("reader_image_open.rs", "if context.is_none() { *context = session::Session::try_new(&mut native, key, &cancel, millis); }",
              "if context.is_none() { *context = None; }")
SESSION_NEEDED = (
    ("reader_image_hub_demo.rs", "self.session.as_ref().is_none_or(", "self.session.as_ref().is_some_and("),
    "code 16: the shown place was not retired",
)
LOSE_INTERRUPTED_RESULT = (
    ("reader_image_open.rs", "if !matches!(self.memory, ReaderBacking::Interrupted) { self.hub.finish_return_open(); }",
     "self.hub.finish_return_open();"),
    "code 1: the interrupted return lost its result",
)
PEERS_ONLY_FOR_THE_HABIT = (
    ("reader_image_paint.rs", "if let Some(identity) = crate::hub_keys::public_identity(&mut home.nvs) {",
     "if choices.habit && let Some(identity) = crate::hub_keys::public_identity(&mut home.nvs) {"),
    "the other Newts' days are missing",
)
PEERS_WITHOUT_LIVE_READING = (
    ("reader_image_paint.rs", ".sleep_extras(store, choices, unsaved, &mut extras);",
     ".sleep_extras(store, choices, 0 * unsaved, &mut extras);"),
    "a minute read here is not in the streak",
)
NO_HOLDING_RETIRE = (
    ("core/src/hub_rules.rs", "                Some(page) if page.start == settled.start => page.holds(&offered),",
     "                Some(_) => offered == settled.record.locator,"),
    "expected silent Retired",
)
NO_RIVAL_HOLDING_RETIRE = (
    ("reader_image_hub_demo.rs", "        if let Some(place) = place\n",
     "        if !asked.rival && let Some(place) = place\n"),
    "rival inside",
)
NO_GAP_HOLDING_RETIRE = (
    ("reader_image_hub_demo.rs", "        if let Some(place) = place\n",
     "        if !asked.gap && let Some(place) = place\n"),
    "gap inside",
)

def enroll(scratch):
    """Make the world's reader the seed's first one: (seed, collection, device)."""
    hub_preview.seed(scratch, None)
    fields = dict(line.split("=", 1) for line in hub_preview.SEED.read_text().splitlines() if "=" in line)
    collection, device = (bytes.fromhex(fields[key]) for key in ("collection", "device"))
    nvs = scratch / "nvs/newt_hub"
    nvs.mkdir(exist_ok=True)
    (nvs / "public_id").write_bytes(collection + device)
    return fields, collection, device


def peer_december(collection, origin, last, start):
    """newt-hub.nhh as peer.rs reads it, holding the other Newts' December
    2026: half an hour each night from `start` through `last`."""
    def sealed(signature, body):
        page = struct.pack("<I", signature) + body.ljust(504, b"\0")
        return page + struct.pack("<I", binascii.crc32(page))

    def chain(digest, value):
        return binascii.crc32(struct.pack("<II", digest, value))

    first = 2026 * 12
    days = [1800 if start <= day <= last else 0 for day in range(1, 32)]
    pages, whole = [], 0
    for chunk in range(3):
        months = b""
        for month in range(first + 5 * chunk, first + 5 * chunk + 5):
            read = days if month == first + 11 else [0] * 31
            months += struct.pack("<H5I31H", month, sum(read) // 60, 0, 0, 0, sum(read), *read)
        pages.append(sealed(chunk + 1, months))
        whole = chain(whole, chunk + 1)
    counts = (b"NHH1" + struct.pack("<II", len(pages), last - start + 1) + collection + bytes(116) + origin).ljust(504, b"\0")
    # The firmware opens only a file of its full size: 48 chunks and two more pages.
    return (sealed(chain(whole, binascii.crc32(counts)), counts) + b"".join(pages)).ljust(50 * 512, b"\0")


def the_week_alone_sleeps_with_the_other_newts_days(firmware, read, book, scratch):
    """Last 7 days is on and When you read is off: only the rings can change.
    A minute here completes the streak. After waking into the book, the
    next Sleep screen still counts the other Newts' days."""
    base = scratch / "base"
    preview_driver.world(firmware, base, preview_driver.parse(["--library-fixture", "empty"]))
    folder = base / "card/Newt/Books"
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "book-s.epub").write_bytes(book)
    _, collection, _ = enroll(base)

    def frame(world, *keys):
        preview_driver.fresh(world)
        preview_driver.set_clock(world, False, (2026, 12, 25, 21, 0))
        preview_driver.play(firmware, world, keys)
        return (world / "frame.pbm").read_bytes()

    if frame(base, *preview_driver.SETTINGS, RIGHT, RIGHT, CONFIRM) == frame(
            base, *preview_driver.SETTINGS, RIGHT, RIGHT, CONFIRM, RIGHT, CONFIRM):
        return "Last 7 days did not switch on"
    pack, = (base / "card/Newt/Stats").glob("sy*.bin")
    origin = pack.read_bytes()[8:24]

    def asleep(last, *keys, start=1):
        with tempfile.TemporaryDirectory(dir=scratch) as world:
            shutil.copytree(base, world, dirs_exist_ok=True)
            if last:
                (Path(world) / "card/Newt/State/newt-hub.nhh").write_bytes(peer_december(collection, origin, last, start))
            return frame(Path(world), *keys, POWER)

    if asleep(25) == asleep(0):
        return "the other Newts' days are missing"
    if asleep(24, *READ) != asleep(25, *READ):
        return "a minute read here is not in the streak"
    if asleep(24, *READ) == asleep(23, *READ):
        return "the streak does not show"
    woken = (*READ, POWER, WAKE)
    # Identical rings and backdrop. Only the count (7, 8 or 25) changes.
    if asleep(25, *woken, start=19) in (asleep(25, *woken, start=18), asleep(25, *woken)):
        return "the streak is missing after waking into a book"
    return None


def stats_cache_is_only_a_view(firmware, read, book, scratch):
    """A real cold boot seeds the fence. Removing the journal or damaging
    the synthetic network cache restores the exact local All time frame."""
    options = preview_driver.parse(["--screen", "stats", "--stats", "undated"])
    preview_driver.world(firmware, scratch, options)
    stats = scratch / "card/Newt/Stats"
    state = scratch / "card/Newt/State"

    def frame():
        preview_driver.fresh(scratch)
        preview_driver.play(firmware, scratch, options["keys"])
        return (scratch / "frame.pbm").read_bytes()

    original = frame()
    if list(stats.glob("sy*")) or (stats / "newt-stats-sy.nrs").exists():
        return "unenrolled reader seeded Stats"
    fields, collection, device = enroll(scratch)
    if frame() != original:
        return "enrollment changed local Stats"
    pack, = stats.glob("sy*.bin")
    origin = pack.read_bytes()[8:24]
    creator = hashlib.sha256(b"newt-stats-creator" + device).digest()[:16]
    cache = state / "newt-hub.nhs"

    def merged(seconds, turns, head=bytes.fromhex(fields["head"])):
        view = b"NSV1" + head + creator + origin + struct.pack("<6I", seconds, turns, 5200, 10, 0, 0)
        cache.write_bytes((view + struct.pack("<I", binascii.crc32(view))).ljust(1024, b"\0"))
        return frame()

    # Two different merged totals must draw differently, so the synced
    # layout alone cannot pass without the cached numbers on screen.
    if merged(9900, 61, collection) != original:
        return "older roster totals still visible"
    other = merged(9900, 61)
    if merged(8100, 37) in (original, other):
        return "merged totals missing"
    journal = state / "newt-hub.nhj"
    active = journal.read_bytes()
    journal.unlink()
    if frame() != original:
        return "disabled reader used merged totals"
    journal.write_bytes(active)
    cache.write_bytes(bytes(1024))
    if frame() != original:
        return "corrupt cache changed local Stats"


CASES = [
    (the_week_alone_sleeps_with_the_other_newts_days, [PEERS_ONLY_FOR_THE_HABIT, PEERS_WITHOUT_LIVE_READING]),
    (stats_cache_is_only_a_view, []),
    (reader_heap_open_stages, []),
    (first_sync_retries_owed_selection_and_saves_shown_page, [STALE_SELECTION_NOTICE]),
    (first_sync_refuses_failed_and_unconfirmed_saves, []),
    (first_sync_refuses_unverified_source, []),
    (sync_start_identifies_missing_setup_and_wifi, []),
    (reask_on_home_read_reopen_and_sleep_wake, [NO_SETTLE_ACCEPTED_OPEN]),
    (hint_admitted_open_without_progress_settles_accepted_open, [NO_SETTLE_ACCEPTED_OPEN_BRANCH]),
    (refused_reopen_save_does_not_show_offer, []),
    (not_started_sync_shows_notice_instead_of_silent_page, [SILENT_NOT_STARTED]),
    (duplicate_presses_during_sync_are_drained, [NO_DRAIN]),
    (timing_rows_match_closed_set_allowlist, []),
    (hub_sync_notice_clears_after_timeout, [NO_AUTO_DISMISS, LONG_NOTICE_TOO_SHORT]),
    (press_clears_hub_sync_notice_and_keeps_effect, [KEEP_NOTICE_ON_PRESS]),
    (hub_sync_notice_does_not_return_after_home_read, [KEEP_RETURN_NOTICE_ON_REOPEN]),
    (hub_boot_does_not_repaint_sync_card, [NO_PRE_CONNECT_PS_OFF, REPAINT_HUB_BOOT]),
    (hub_return_single_paint_and_slow_path_fallback, [NO_HUB_RETURN_SINGLE_PAINT]),
    (hub_return_interrupted_open_covers_sync_card_with_opening, [NO_INTERRUPTED_OPENING_FALLBACK]),
    (hub_return_offer_check_runs_without_settle_and_press_cancels, [NO_FAST_RETURN_OFFER]),
    (hub_sync_notices_fit_portrait_and_landscape_text_sizes, []),
    (holding_check_survives_card_button_interrupt, []),
    (sync_that_left_an_offer_asks_or_tells_its_result,
     [SILENT_HELD_OFFER, UNCONFIRMED_PLACE_SYNCED, UNCONFIRMED_HISTORY_SYNCED, OLD_OFFER_SYNCED,
      ASK_ABOUT_THE_SHOWN_PAGE, WAIT_FOR_CHARGE]),
    (sync_that_left_an_offer_asks_or_tells_its_result, [SESSION_NEEDED], NO_SESSION),
    (interrupted_return_still_tells_its_result, [LOSE_INTERRUPTED_RESULT]),
    (waiting_result_outlives_settings_but_not_home, [LOSE_RESULT_ON_REOPEN, KEEP_RESULT_PAST_HOME]),
    (answered_offer_leaves_no_result, [KEEP_RESULT_PAST_QUESTION]),
    (offer_on_shown_page_retires_silently_across_layouts,
     [NO_HOLDING_RETIRE, NO_RIVAL_HOLDING_RETIRE, NO_GAP_HOLDING_RETIRE]),
]


def save_pbm_as_png(pbm_path: Path, png_path: Path) -> None:
    png_path.parent.mkdir(parents=True, exist_ok=True)
    png_path.write_bytes(host_common.png_from_pbm(pbm_path.read_bytes()))


def render_all(firmware: Path, read: Path, book: bytes, out_dir: Path, scratch: Path) -> None:
    """Export real-firmware preview renders for acknowledgment card and every
    Sync result notice (including SaveUnconfirmed/SyncUnconfirmed across layouts)."""
    out_dir.mkdir(parents=True, exist_ok=True)
    commit = subprocess.check_output(["git", "-C", str(ROOT), "rev-parse", "--short", "HEAD"], text=True).strip()
    manifest = [f"Firmware renders from host hub-preview (commit {commit}):", ""]

    # 1. Acknowledgment card: stop at the Sync restart (panel holds the frosted page + Sync card).
    ack_dir = seed_world(read, book, scratch / "render-ack")
    preview_driver.write_conf(ack_dir, {})
    preview_driver.fresh(ack_dir)
    reason, left = rust_preview.boot(firmware, ack_dir, (BACK, *SYNC), "power-on")
    assert reason == "restart" and not left, f"ack render ended {reason!r}, left {left}"
    save_pbm_as_png(ack_dir / "frame.pbm", out_dir / "ack-card.png")
    manifest.append("- ack-card.png (firmware render): Sync acknowledgment card over frosted page")

    # 1b. Position offer as it opens (Stay focused), and after Previous (Go focused).
    for keys, filename, what in (((), "offer-opens-on-stay.png", "offer as it opens, Stay focused"),
                                 ((LEFT,), "offer-go-focused.png", "offer after Previous, Go focused")):
        offer, reason, left, _ = boot_hub_return(
            firmware, read, book, scratch / f"render-{filename}", 0, keys=keys,
            conf={"press.settle_ms": "1000", "idle.settle_ms": "1000"}, with_offer=True)
        assert reason == "idle" and not left, f"{filename} ended {reason!r}, left {left}"
        save_pbm_as_png(offer / "frame.pbm", out_dir / filename)
        manifest.append(f"- {filename} (firmware render): {what}")

    # 2. HubSyncResult notices rendered on the real reopened book page.
    notices = [
        (1, "notice-synced.png", "Your reading is synced."),
        (2, "notice-history-unconfirmed.png",
         "Your place is synced. Reading history couldn't be confirmed. Try again."),
        (SYNC_PLACE, "notice-place-unconfirmed.png",
         "Reading history is synced. Your place couldn't be confirmed. Try again."),
        (3, "notice-unreachable.png", "Sync didn't finish. Couldn't reach Newt Hub."),
        (4, "notice-absent.png", "Sync stopped. Newt Hub doesn't have this book's place."),
        (5, "notice-stopped.png", "Sync stopped."),
        (6, "notice-unconfirmed.png", "Sync couldn't be confirmed. Try again."),
        (7, "notice-could-not-start.png", "Sync couldn't start. Try again."),
        (8, "notice-sync-unconfirmed.png", "Sync couldn't be confirmed. Try again."),
        (9, "notice-refused.png", "Newt Hub refused Sync. ... Forget Sync on this Newt in Settings, Sync, then Add this Newt."),
        (11, "notice-wifi-needed.png", "Add Wi-Fi in Settings to sync."),
        (12, "notice-setup-needed.png", "Set up Sync in Settings."),
        (13, "notice-book-not-ready.png", "Book not ready to sync. Try again."),
        (14, "notice-local-save-unconfirmed.png", "Save unconfirmed. Try Sync again."),
    ]
    for code, filename, copy in notices:
        notice_dir, reason, left, _ = boot_hub_return(
            firmware, read, book, scratch / f"render-notice-{code}", code, conf={"idle.settle_ms": "1000"})
        assert reason == "idle" and not left, f"notice {code} ended {reason!r}, left {left}"
        save_pbm_as_png(notice_dir / "frame.pbm", out_dir / filename)
        manifest.append(f"- {filename} (firmware render): {copy}")

    # 2b. How a Sync ends when the offered place is the page already shown, and
    #     when it is another one.
    shown = _shown_place(firmware, read, book, scratch / "render-shown")
    for code, offered, conf, filename, what in (
        (SYNC_OFFER, shown, {}, "offer-on-page-synced.png", "Your reading is synced."),
        (SYNC_OFFER, shown, RETIRE_REFUSED, "offer-on-page-place-unconfirmed.png",
         "Reading history is synced. Your place couldn't be confirmed. Try again."),
        (SYNC_OFFER, OFFERED, {}, "offer-conflict.png", "Go/Stay for another place"),
    ):
        ended, reason, left, _ = boot_hub_return(
            firmware, read, book, scratch / f"render-{filename}", code,
            conf={"idle.settle_ms": "1000", **conf}, with_offer=True, offered=offered)
        assert reason == "idle" and not left, f"{filename} ended {reason!r}, left {left}"
        save_pbm_as_png(ended / "frame.pbm", out_dir / filename)
        manifest.append(f"- {filename} (firmware render): {what}")

    # 3. The two new results, longer SaveUnconfirmed (code 6), SyncUnconfirmed (code 8) and refusal (code 9) across
    #    portrait & landscape at default (Px27) and largest (Px34) text sizes.
    lantern = (ROOT / "tests/fixtures/the-small-lantern.epub").read_bytes()
    base = scratch / "render-lantern-base"
    preview_driver.world(firmware, base, preview_driver.parse(
        ["--telemetry", "sample", "--library-fixture", "empty"]))
    folder = base / "card/Newt/Books"
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "the-small-lantern.epub").write_bytes(lantern)
    rust_preview.run(firmware, base, (CONFIRM, CONFIRM, WAIT_MINUTE))
    preview_driver.fresh(base)
    for name, ori, sz in (
        ("portrait-default", 0, 0),
        ("portrait-largest", 0, 1),
        ("landscape-default", 1, 0),
        ("landscape-largest", 1, 1),
    ):
        layout_world = scratch / f"render-layout-{name}"
        _configure_layout(firmware, base, layout_world, ori, sz)
        for code, tag in ((1, "synced"), (2, "history-unconfirmed"), (6, "save-unconfirmed"), (8, "sync-unconfirmed"), (9, "refused")):
            notice_dir, reason, left, _ = boot_hub_return(
                firmware, layout_world, lantern, scratch / f"render-{name}-{code}", code,
                conf={"idle.settle_ms": "1000"})
            assert reason == "idle" and not left, f"render {name} {code} ended {reason!r}, left {left}"
            fname = f"notice-{tag}-{name}.png"
            save_pbm_as_png(notice_dir / "frame.pbm", out_dir / fname)
            manifest.append(f"- {fname} (firmware render): code {code} in {name}")

    (out_dir / "RENDERS.txt").write_text("\n".join(manifest) + "\n")
    print(f"RENDERED {len(manifest) - 2} firmware frames to {out_dir}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cases", nargs="*", help="only these cases")
    parser.add_argument("--render", type=Path, help="export firmware preview renders to this directory")
    args = parser.parse_args()
    firmware = hub_preview.build()
    count = 0
    with tempfile.TemporaryDirectory(prefix="newt-hub-feedback-", dir=ROOT / ".build") as scratch:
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

        if args.render:
            render_all(firmware, read, book, args.render, scratch)
            if not args.cases:
                return

        selected = [case for case in CASES if not args.cases or case[0].__name__ in args.cases]

        def relinked(edits):
            """The firmware with these edits; a path with a folder is a dependency's."""
            return rust_preview.control([edit for edit in edits if "/" not in edit[0]],
                                        dependencies=[edit for edit in edits if "/" in edit[0]])

        def check(case, binary):
            with tempfile.TemporaryDirectory(dir=scratch) as one:
                return case(binary, read, book, Path(one))

        # `given`: edits that the case itself runs under.
        for case, controls, *given in selected:
            problem = check(case, relinked(given) if given else firmware)
            assert problem is None, f"{case.__name__} {given}: {problem}"
            print(f"PASS {case.__name__}{' given ' + given[0][2].strip() if given else ''}", flush=True)
            for (path, old, new), expected in controls:
                problem = check(case, relinked([*given, (path, old, new)]))
                label = f"{old.strip()[:40]!r} -> {new.strip()[:40]!r}"
                assert problem and expected in problem, f"{case.__name__}: {label} gave {problem}"
                count += 1
                print(f"PASS control {case.__name__}: {label}", flush=True)
    print(f"PASS: {len(selected)} cases, {count} controls")


if __name__ == "__main__":
    main()
