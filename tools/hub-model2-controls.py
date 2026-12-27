#!/usr/bin/env python3
"""Focused host-preview tests and negative controls for Hub counting model 2.

Drives the real firmware built with `hub-demo` over `rust/host/preview`
(tools/hub_preview.py) on a generated EPUB with pictures where counting models
1 and 2 disagree:
  - model-1 offer at the shown page's exact numbers is never silently retired;
    it shows the existing Stay-only card and Stay retires it;
  - model-1 offer at another page shows the Stay-only card, never moves, and
    Stay retires it;
  - model-2 offer at another page opens on Stay, so Confirm alone keeps the
    page and SD record; moving to Go lands exactly and saves a model-2 SD
    progress record;
  - an unbound non-zero local record pressing Sync sends nothing, whereas a
    bound model-2 record captures a model-2 passage.

Host facts only: says nothing about a real X3.
"""
from pathlib import Path
import re
import shutil
import struct
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / "tools"), str(ROOT / "tests"), str(ROOT / "rust/host/preview")]
import hub_preview  # noqa: E402
import preview_driver  # noqa: E402
import rust_preview  # noqa: E402
from page_turn_fixtures import _build_epub  # noqa: E402
from preview_driver import CONFIRM, LEFT, POWER, RIGHT, WAIT_MINUTE  # noqa: E402
from preview_reader_wake_support import durable_slot, u32, write_slot  # noqa: E402

# Pictures precede the chapter text so model-1 and model-2 character counts
# disagree on every page after the first.
PARAGRAPH = "<p>One quiet afternoon, they walked down to the garden and watched the clouds.</p>"
BODY = (
    "<p>A <b>bird</b><br/> was seen.</p>"
    '<p><img src="lost.png" alt=""/><image href="lost.svg"/></p>'
    + PARAGRAPH * 40
)

SLEEP_WORDS = 17
SD_RESUME_WORDS = 35
HUB_RETURN_MAGIC = 0x5244_574E
SYNC = (CONFIRM, *[RIGHT] * 6, CONFIRM)
PAGE = re.compile(r"Reader page: spine=(\d+) page=(\d+) count=(\d+) character=(\d+)")
ASKED = "Newt Hub prompt: Done(Some(Ask("
RETIRED = "Newt Hub prompt: Done(Some(Retired(Saved(()))))"
NOTHING = "Newt Hub prompt: Done(Some(Nothing))"
STAYED = "Newt Hub stay: Some(Saved(Saved(())))"
LANDED = "Newt Hub landed: Done(Some(Saved(Saved(()))))"
PRESS_SAVED = "Newt Hub press: Done(Ok(Saved(Saved(()))))"
PRESS_READY = "Newt Hub press: Done(Ok(Ready))"


def picture_book() -> bytes:
    return _build_epub("hub-model2-pictures", "Picture Count", [
        ("chapter.xhtml", "Chapter", f"<html><body>{BODY}</body></html>".encode()),
    ])


def write_return_word(directory: Path, code: int = 0) -> None:
    retained = directory / "retained.bin"
    raw = bytearray(retained.read_bytes()) if retained.exists() else bytearray((SLEEP_WORDS + SD_RESUME_WORDS) * 4)
    if len(raw) < (SLEEP_WORDS + SD_RESUME_WORDS) * 4:
        raw.extend(b"\x00" * ((SLEEP_WORDS + SD_RESUME_WORDS) * 4 - len(raw)))
    base = SLEEP_WORDS * 4
    word = HUB_RETURN_MAGIC + code
    struct.pack_into("<I", raw, base, 0)
    struct.pack_into("<I", raw, base + 4, word)
    struct.pack_into("<I", raw, base + (SD_RESUME_WORDS - 1) * 4, (~word) & 0xFFFF_FFFF)
    retained.write_bytes(raw)


def sd_progress(world: Path) -> tuple[int, int]:
    """Return (character, counting_model) from the durable SD progress slot."""
    (record,) = (world / "card/Newt/State").glob("nb*.nrs")
    raw, at = durable_slot(record, b"NWTR")
    return u32(raw, at + 44), u32(raw, at + 72)


def set_sd_model(world: Path, model: int) -> None:
    (record,) = (world / "card/Newt/State").glob("nb*.nrs")
    raw, at = durable_slot(record, b"NWTR")
    buf = bytearray(raw)
    struct.pack_into("<I", buf, at + 72, model)
    write_slot(record, buf, at)
    (world / "card/Newt/Cache/resume.pic").unlink(missing_ok=True)


def seed_picture_world(firmware: Path, book: bytes, base: Path) -> tuple[int, int]:
    """Create a world settled on page 2 of the picture book; return (p2, p3)."""
    preview_driver.world(firmware, base, preview_driver.parse(
        ["--telemetry", "sample", "--library-fixture", "empty"]))
    folder = base / "card/Newt/Books"
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "picture-count.epub").write_bytes(book)
    _, probe_log = rust_preview.run(firmware, base, (CONFIRM, CONFIRM, RIGHT, RIGHT, POWER))
    pages = [(int(s), int(p), int(c)) for s, p, _, c in PAGE.findall(probe_log)]
    p2 = next((c for s, p, c in pages if (s, p) == (0, 1)), 0)
    p3 = next((c for s, p, c in pages if (s, p) == (0, 2)), 0)
    assert 0 < p2 < p3, f"expected distinct page 2 and page 3 starts, got {pages}"
    # Now build the actual settled world on page 2 (with model 2).
    shutil.rmtree(base)
    preview_driver.world(firmware, base, preview_driver.parse(
        ["--telemetry", "sample", "--library-fixture", "empty"]))
    folder = base / "card/Newt/Books"
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "picture-count.epub").write_bytes(book)
    rust_preview.run(firmware, base, (CONFIRM, CONFIRM, RIGHT, WAIT_MINUTE))
    preview_driver.fresh(base)
    char, model = sd_progress(base)
    assert (char, model) == (p2, 2), f"expected settled model-2 at {p2}, got {(char, model)}"
    return p2, p3


def boot_offer(firmware: Path, base: Path, book: bytes, scratch: Path,
               offered: tuple[int, int], model: int, keys=()) -> tuple[Path, str]:
    world = scratch / "world"
    shutil.copytree(base, world)
    hub_preview.seed(world, book, offered[0], offered[1], model=model)
    preview_driver.write_conf(world, {"press.settle_ms": "1000", "idle.settle_ms": "1000"})
    preview_driver.fresh(world)
    write_return_word(world, 0)
    reason, left = rust_preview.boot(firmware, world, keys, "software")
    log = (world / "serial.log").read_text(errors="replace")
    if reason != "idle" or left:
        raise AssertionError(f"boot ended {reason!r}, left {left}\n{log[-1000:]}")
    return world, log


def check_m1_exact(firmware: Path, base: Path, book: bytes, p2: int, scratch: Path) -> str | None:
    # Model-1 offer at the shown page's EXACT numbers: never silently retired;
    # shows Stay-only card, so even Previous then Confirm executes Stay (never
    # Go), and reopen is Nothing.
    w1, log1 = boot_offer(firmware, base, book, scratch / "m1-exact", (0, p2), model=1, keys=(LEFT, CONFIRM))
    if RETIRED in log1:
        return f"model-1 offer at shown page ({p2}) was silently retired"
    if ASKED not in log1 or STAYED not in log1 or LANDED in log1:
        return f"model-1 offer at shown page did not stay cleanly: ask={ASKED in log1} stay={STAYED in log1} land={LANDED in log1}"
    pages1 = [(int(s), int(p), int(c)) for s, p, _, c in PAGE.findall(log1)]
    if not pages1 or pages1[-1] != (0, 1, p2):
        return f"model-1 offer at shown page moved reader: {pages1}"
    preview_driver.write_conf(w1, {"idle.settle_ms": "1000"})
    preview_driver.fresh(w1)
    write_return_word(w1, 0)
    reason, left = rust_preview.boot(firmware, w1, (), "software")
    re1 = (w1 / "serial.log").read_text(errors="replace")
    if reason != "idle" or left or NOTHING not in re1 or ASKED in re1:
        return "model-1 Stay did not retire offer on reopen"
    return None


def check_m1_other_page(firmware: Path, base: Path, book: bytes, p2: int, p3: int, scratch: Path) -> str | None:
    # Model-1 offer at page 3: Stay-only card, so even Previous then Confirm
    # is Stay, never Go; page stays on page 2 and SD progress stays at p2.
    w2, log2 = boot_offer(firmware, base, book, scratch / "m1-p3", (0, p3), model=1, keys=(LEFT, CONFIRM))
    if RETIRED in log2 or ASKED not in log2:
        return f"model-1 offer at page 3 did not ask: ask={ASKED in log2} retired={RETIRED in log2}"
    if LANDED in log2 or STAYED not in log2:
        return f"model-1 offer at page 3 did not stay on Confirm: stay={STAYED in log2} land={LANDED in log2}"
    pages2 = [(int(s), int(p), int(c)) for s, p, _, c in PAGE.findall(log2)]
    if not pages2 or pages2[-1] != (0, 1, p2):
        return f"model-1 offer at page 3 moved reader: {pages2}"
    if sd_progress(w2) != (p2, 2):
        return f"model-1 offer at page 3 altered SD progress: {sd_progress(w2)}"
    return None


def check_m2_stay(firmware: Path, base: Path, book: bytes, p2: int, p3: int, scratch: Path) -> str | None:
    # Model-2 offer at page 3: focus opens on Stay, so a lone Confirm keeps
    # page 2 and its SD record.
    w, log = boot_offer(firmware, base, book, scratch / "m2-stay", (0, p3), model=2, keys=(CONFIRM,))
    if ASKED not in log or STAYED not in log or LANDED in log:
        return f"model-2 offer did not stay on a lone Confirm: ask={ASKED in log} stay={STAYED in log} land={LANDED in log}"
    pages = [(int(s), int(p), int(c)) for s, p, _, c in PAGE.findall(log)]
    if not pages or pages[-1] != (0, 1, p2):
        return f"model-2 offer moved reader on a lone Confirm: {pages}"
    if sd_progress(w) != (p2, 2):
        return f"model-2 offer altered SD progress on a lone Confirm: {sd_progress(w)}"
    return None


def check_m2_go(firmware: Path, base: Path, book: bytes, p3: int, scratch: Path) -> str | None:
    # Model-2 offer at page 3: Previous moves focus to Go, then Confirm lands
    # exactly on page 3, settles and retires the offer, and saves a model-2 SD record.
    w3, log3 = boot_offer(firmware, base, book, scratch / "m2-p3", (0, p3), model=2, keys=(LEFT, CONFIRM, WAIT_MINUTE))
    if ASKED not in log3 or LANDED not in log3 or STAYED in log3:
        return f"model-2 offer at page 3 did not land via Go: ask={ASKED in log3} land={LANDED in log3}"
    pages3 = [(int(s), int(p), int(c)) for s, p, _, c in PAGE.findall(log3)]
    if not pages3 or pages3[-1] != (0, 2, p3):
        return f"model-2 Go did not land on page 3 ({p3}): {pages3}"
    if sd_progress(w3) != (p3, 2):
        return f"model-2 Go did not save model-2 record at {p3}: {sd_progress(w3)}"
    return None


def check_receive(firmware: Path, base: Path, book: bytes, p2: int, p3: int, scratch: Path) -> str | None:
    return (
        check_m1_exact(firmware, base, book, p2, scratch)
        or check_m1_other_page(firmware, base, book, p2, p3, scratch)
        or check_m2_stay(firmware, base, book, p2, p3, scratch)
        or check_m2_go(firmware, base, book, p3, scratch)
    )


def check_send(firmware: Path, base: Path, p2: int, scratch: Path) -> str | None:
    # 1. Bound model-2 record pressing Sync saves a model-2 passage.
    w_m2 = scratch / "send-m2"
    shutil.copytree(base, w_m2)
    hub_preview.seed(w_m2, None)
    preview_driver.write_conf(w_m2, {"press.settle_ms": "1000", "idle.settle_ms": "1000"})
    preview_driver.fresh(w_m2)
    reason, left = rust_preview.boot(firmware, w_m2, SYNC, "power-on")
    log_m2 = (w_m2 / "serial.log").read_text(errors="replace")
    if reason != "restart" or left or PRESS_SAVED not in log_m2:
        return f"model-2 Sync did not save passage: reason={reason!r} press_saved={PRESS_SAVED in log_m2}"

    # 2. Unbound non-zero record (model=0, character=p2 > 0) opens via
    #    Approximate fallback without rewriting model; pressing Sync captures
    #    no passage (Ready, no .nhb written).
    w_u = scratch / "send-unbound"
    shutil.copytree(base, w_u)
    set_sd_model(w_u, 0)
    hub_preview.seed(w_u, None)
    preview_driver.write_conf(w_u, {"press.settle_ms": "1000", "idle.settle_ms": "1000"})
    preview_driver.fresh(w_u)
    reason, left = rust_preview.boot(firmware, w_u, SYNC, "power-on")
    log_u = (w_u / "serial.log").read_text(errors="replace")
    if reason != "restart" or left:
        return f"unbound Sync did not restart: reason={reason!r} left={left}"
    if PRESS_SAVED in log_u or PRESS_READY not in log_u:
        return f"unbound non-zero record captured a passage: saved={PRESS_SAVED in log_u} ready={PRESS_READY in log_u}"
    if list((w_u / "card/Newt/State").glob("nh*.nhb")):
        return "unbound non-zero record wrote a book sync file"
    if sd_progress(w_u) != (p2, 0):
        return f"unbound Sync unexpectedly changed SD model: {sd_progress(w_u)}"
    return None


CONTROLS = [
    ("m1_other_page", ("reader_image_hub_demo.rs", ".filter(|place| place.text_model == TEXT_MODEL)", ""),
     "model-1 offer at page 3 did not stay on Confirm"),
    ("m2_stay_focus", ("reader-ui/src/dispatch.rs", "Some(_) => (ReaderPanel::Offer, OFFER_STAY),",
                       "Some(_) => (ReaderPanel::Offer, OFFER_GO),"),
     "model-2 offer did not stay on a lone Confirm"),
    ("m1_exact", ("core/src/hub_rules.rs", "            && place.text_model == text_model\n", ""),
     "model-1 offer at shown page"),
    ("send", ("native-storage/src/hub_reading.rs",
              "    if !newt_core::progress::is_exact_model(record.counting_model, record.locator.character) {\n"
              "        return None;\n    }\n", ""),
     "unbound non-zero record captured a passage"),
]


def main():
    firmware = hub_preview.build()
    book = picture_book()
    with tempfile.TemporaryDirectory(prefix="newt-hub-model2-", dir=ROOT / ".build") as tmp:
        scratch = Path(tmp)
        base = scratch / "base"
        p2, p3 = seed_picture_world(firmware, book, base)

        problem = check_receive(firmware, base, book, p2, p3, scratch / "receive")
        assert problem is None, f"receive: {problem}"
        print(f"PASS counting_model_2 receive (p2={p2}, p3={p3})", flush=True)

        problem = check_send(firmware, base, p2, scratch / "send")
        assert problem is None, f"send: {problem}"
        print("PASS counting_model_2 send (model-2 saves, unbound non-zero sends nothing)", flush=True)

        runners = {
            "m1_other_page": lambda fw, sub: check_m1_other_page(fw, base, book, p2, p3, sub),
            "m1_exact": lambda fw, sub: check_m1_exact(fw, base, book, p2, sub),
            "m2_stay_focus": lambda fw, sub: check_m2_stay(fw, base, book, p2, p3, sub),
            "send": lambda fw, sub: check_send(fw, base, p2, sub),
        }
        for idx, (kind, edit, expected) in enumerate(CONTROLS):
            path, old, new = edit
            own, deps = ([], [edit]) if "/" in path else ([edit], [])
            mutated = rust_preview.control(own, dependencies=deps)
            problem = runners[kind](mutated, scratch / f"control-{idx}")
            assert problem and expected in problem, f"control {idx} ({path}): expected {expected!r}, got {problem!r}"
            print(f"PASS control {kind} ({path}): {problem}", flush=True)
    print(f"PASS: counting_model_2 host preview + {len(CONTROLS)} negative controls")


if __name__ == "__main__":
    main()
