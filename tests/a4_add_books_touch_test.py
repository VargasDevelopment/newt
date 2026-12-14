#!/usr/bin/env python3
"""Drive the A4 Add books transfer boot with raw panel contacts: Done, Stop,
cancelling Stop by Back, a safe Home return, Books, contacts that must expire or
wait for their page, and a Finishing page that offers no way out."""
from pathlib import Path
import argparse
import os
import re
import sys

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
import host_common
import preview_driver
import rust_preview
from a4_touch_journey_test import ink, panel_tap

# Home's Books tile, the Add books tile, then its Start row.
START = [panel_tap(*point) for point in ((112, 658), (120, 250), (200, 680))]
BACK = panel_tap(45, 100)
# The page's own Confirm row: Stop on the Stop prompt, Books on the summary.
ROW = panel_tap(200, 712)
# A contact that lands without lifting, and the lift, each a separate step.
# The panel starts a contact after a clean lift.
DOWN = (*BACK[:2], 0)
LIFT = (65535, 0, 0)
HOME_TAP = (0x03a0, 0x0020, 16)
HOME_HOLD = (0x03a0, 0x1020, 712)
# Where the title band draws `< Back`.
BACK_LABEL = (20, 85, 120, 120)
# Left alone, the summary restarts after 5 s at the soonest; a tap restarts sooner.
AT_ONCE_MS = 5_000
BOOK = "card/Newt/Books/The Small Lantern.epub"


def boot_transfer(firmware, world, scenario, steps, files=(), **conf):
    """Start Add books by touch, then boot the transfer under the fake's
    `scenario` with extra `files` in the world, playing `steps` (raw (x, y, ms)
    contacts)."""
    rust_preview.run(firmware, world, preview_driver.SKIP_QUICK_START)
    preview_driver.write_conf(world, {"add-books.battery": 73})
    (world / "touch.txt").write_text("".join(f"{x} {y} {ms}\n" for x, y, ms in START))
    reason, left = rust_preview.boot(firmware, world, [10, 11, 12], "power-on")
    assert reason == "restart" and not left, "the Start row did not restart into Add books"
    # A set battery freezes the visit; the transfer reads the fake's default.
    conf_path = world / "fixture.conf"
    conf_path.write_text("".join(f"{line}\n" for line in conf_path.read_text().splitlines()
                                 if not line.startswith("add-books.battery=")))
    preview_driver.write_conf(world, conf)
    for path, data in files:
        (world / path).parent.mkdir(parents=True, exist_ok=True)
        (world / path).write_bytes(data)
    (world / "touch.txt").write_text("".join(f"{x} {y} {ms}\n" for x, y, ms in steps))
    for stale in world.glob("before-touch-*.bin"):
        stale.unlink()
    os.environ["NEWT_PREVIEW_ADD_BOOKS"] = scenario
    try:
        return rust_preview.boot(firmware, world, list(range(10, 10 + len(steps))), "software")
    finally:
        del os.environ["NEWT_PREVIEW_ADD_BOOKS"]


def visit(firmware, steps, files=(), **conf):
    """Play `steps` in a transfer that waits on them. Returns the panel before
    each step, how long the last page stood before the restart to Books (None
    without one), what the visit replied and whether the book landed."""
    with host_common.native_fixture_root() as world:
        reason, left = boot_transfer(firmware, world, "touch", steps, files, **{
            "card.trace": "panel", "card.trace.panel": 1, "card.trace.time": 1, "script.next-press-ms": 1000, **conf})
        assert not left, f"the visit ended {reason} with {len(left)} steps left"
        shots = [world / f"before-touch-{step}.bin" for step in range(1, len(steps) + 1)]
        frames = [shot.read_bytes() if shot.exists() else None for shot in shots]
        replies = (world / "http.txt").read_text() if (world / "http.txt").exists() else ""
        added = (world / BOOK).exists()
        if reason != "restart":
            return frames, None, replies, added
        panel = re.findall(r"^(\d+) (\w+) ", (world / "card-trace.txt").read_text(), re.MULTILINE)
        assert panel[-1][1] == "sleep", panel[-3:]
        last_paint = max(int(ms) for ms, operation in panel if operation == "refresh")
        rust_preview.boot(firmware, world, [], "software")
        assert "screen=6" in (world / "receipt.txt").read_text().split(), "the restart did not return to Books"
        return frames, int(panel[-1][0]) - last_paint, replies, added


def done_then_books(firmware):
    (join, summary), waited, _, added = visit(firmware, [BACK, ROW])
    assert summary != join, "the Done tap did not leave Join"
    assert not added
    assert waited is not None and waited < AT_ONCE_MS, f"the Books row did not restart at once ({waited} ms)"


def stop(firmware):
    # Stop while the book is still arriving, then at the save gate, where the
    # whole book waits on the prompt before it is renamed in.
    for body_at in (9, 1):
        (receiving, prompt, summary), waited, replies, added = visit(
            firmware, [BACK, ROW, ROW], **{"add-books.upload-at": 0, "add-books.body-at": body_at})
        assert prompt != receiving, "the Back tap did not ask to stop"
        assert summary not in (receiving, prompt), "the Stop row did not stop"
        assert '"interrupted"' in replies and not added, "the Stop row did not stop the send"
        assert waited is not None and waited < AT_ONCE_MS, f"the Books row did not restart at once ({waited} ms)"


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
            assert reason == "restart" and not left, "Home did not end the visit"
            if transfer:
                assert (world / BOOK).exists(), "Home interrupted the transfer"
            rust_preview.boot(firmware, world, [], "software")
            assert "screen=0" in (world / "receipt.txt").read_text().split(), "Home restarted into Books"


def blocked(firmware):
    # A book's checks and reply block the loop, and Join's repaint would void
    # a tap aimed at the page before it. Stop tapped meanwhile still ends the
    # visit, whatever became of the book, and so does Back on Receiving.
    copy = (BOOK, (ROOT / "tests/fixtures/the-small-lantern.epub").read_bytes())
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


# Taken, a stale Back raises Stop; the next Back dismisses it, so the book still
# lands, but the closing Books tap then meets Join and nothing restarts.

def stale_before_paint(firmware):
    # A finger lands on Join's Back, the send starts and Receiving takes the
    # panel, then the finger lifts: that contact belongs to Join. Steps come
    # quickly so the contact stays a tap, not a hold.
    quick = {"script.next-press-ms": 200}
    # Left alone on Join, the same contact is Done. The panel's own C++ cancels
    # it across the repaint, which no preview control can edit, so this
    # positive variant is what shows the case exercises a real tap.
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
)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--negative-controls", action="store_true")
    args = parser.parse_args()
    firmware = rust_preview.build(a4=True)
    for _, case in CASES:
        case(firmware)
    print("PASS A4 Add books transfer touch:", ", ".join(name for name, _ in CASES))
    if not args.negative_controls:
        return
    # Each safeguard a case names has a control that removes it, and the case must fail.
    for name, case, edit, expected in (
        ("tap dispatch", done_then_books,
         ("add_books.rs", "self.ui.take_panel(self.events)?", "None?"),
         "Done tap did not leave"),
        ("Stop row", stop,
         ("add_books/screens.rs", 'page.confirm_row(b"Stop", || CONFIRM_ROW_TOP);', ""),
         "Stop row did not stop"),
        ("Books row", done_then_books,
         ("add_books/screens.rs", 'page.confirm_row(b"Books", || CONFIRM_ROW_TOP);', ""),
         "Books row did not restart"),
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
        ("Finishing Back", finishing,
         ("add_books/screens.rs", "Self::Finishing(_) | Self::NoNetwork => SystemButtons::none(),",
          'Self::Finishing(_) | Self::NoNetwork => SystemButtons::back_only(b"Stop"),'),
         "finishing offers its Back"),
    ):
        control = rust_preview.control([edit], a4=True, optimize=False)
        try:
            case(control)
        except AssertionError as error:
            assert expected in str(error), (name, error)
        else:
            raise AssertionError(f"{name} negative control survived")
        print(f"PASS A4 Add books negative control: {name}", flush=True)
    # Without frame epochs a tap counts wherever it lands, whatever was showing.
    # The panel itself also cancels a contact whose frame changes under it, so
    # only a tap wholly inside a refresh reaches the epochs alone.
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


if __name__ == "__main__":
    main()
