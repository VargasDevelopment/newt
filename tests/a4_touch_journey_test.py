#!/usr/bin/env python3
"""Drive the A4 app through raw GSLX680 registers and its real input task."""
from pathlib import Path
import argparse
import json
import re
import shutil
import sys

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
import host_common
import newt_package
import preview_driver
import rust_preview


def panel_tap(x, y):
    # Smallest digitizer coordinates that map to this portrait pixel.
    return 920 - (y * 920 + 766) // 767, (x * 680 + 550) // 551, 16


def reading_journey(firmware):
    with host_common.native_fixture_root() as world:
        books = world / "card/Newt/Books"
        books.mkdir(parents=True)
        shutil.copyfile(preview_driver.SAMPLE, books / "Lantern.epub")
        taps = (
            panel_tap(112, 660),    # Home: Books
            panel_tap(390, 250),    # Books: first cover (after Add books)
            panel_tap(440, 400),    # Reading: Next
            panel_tap(100, 400),    # Reading: Previous
            panel_tap(280, 400),    # Reading: menu
            panel_tap(250, 403),    # Menu: Reading settings
            (0x03a0, 0x1020, 16),   # Home key tap goes Back to menu
            (0x03a0, 0x1020, 712),  # Home key hold exits menu and reading
        )
        (world / "touch.txt").write_text("".join(f"{x} {y} {ms}\n" for x, y, ms in taps))
        setup = preview_driver.SKIP_QUICK_START
        frames, serial = rust_preview.run(firmware, world, [*setup, *range(10, 10 + len(taps))])
        snapshots = [(world / f"before-touch-{i}.bin").read_bytes()
                     for i in range(len(setup) + 1, len(setup) + len(taps) + 1)]
        home, shelf, first, second, previous, menu, settings, back = snapshots
        assert "LIBRARY result=ok books=1" in serial
        assert re.findall(r"Reader page: spine=0 page=(\d+)", serial)[:3] == ["0", "1", "0"]
        assert len({home, shelf, first, second, menu, settings}) == 6
        assert previous == first, "Previous did not restore the first page"
        assert back == menu, "Home-key tap did not return to the menu"
        receipt = (world / "receipt.txt").read_text()
        assert re.search(r"^STATUS screen=0 ", receipt, re.MULTILINE), receipt
        assert re.search(r"^DIAG .*reader_open=0 ", receipt, re.MULTILINE), receipt
        assert len(frames[-1]) == 552 * 768 // 8
        assert (world / "frame.pbm").read_bytes().startswith(b"P4\n552 768\n")
    print("PASS A4 raw touch through Home, Books, EPUB pages, menu, Back and Home")


def frame_after(firmware, actions, taps=(), *, degraded=False, books=0, installed_app=False, update=None):
    with host_common.native_fixture_root() as world:
        # Skip Quick Start in a separate boot so its physical fixture never
        # determines the modality of the screen under test.
        rust_preview.run(firmware, world, preview_driver.SKIP_QUICK_START)
        shelf = world / "card/Newt/Books"
        shelf.mkdir(parents=True, exist_ok=True)
        for index in range(books):
            shutil.copyfile(preview_driver.SAMPLE, shelf / f"Book {index + 1}.epub")
        if installed_app:
            preview_driver.app_world(firmware, world, "installed")
        if update:
            preview_driver.update_fixtures.write(world, update=update, other_firmware="missing",
                a4=True, run=lambda keys: rust_preview.run(firmware, world, keys))
        preview_driver.write_conf(world, {"work.trace": 1, "a4.touch.degraded": int(degraded)})
        (world / "touch.txt").write_text("".join(
            f"{raw_x} {raw_y} {ms}\n" for raw_x, raw_y, ms in (panel_tap(x, y) for x, y in taps)
        ))
        # The trailing inert contact causes the fake to log refreshes from the
        # last real input before the receipt is read.
        _, serial = rust_preview.run(firmware, world, [*actions, 9 + len(taps)] if taps else actions)
        refreshes = {int(step): int(count) for step, count in re.findall(
            r"Preview work: step=(\d+) .* refreshes=(\d+)", serial)}
        return (world / "frame.pbm").read_bytes(), refreshes


def ink(frame, left, top, right, bottom):
    header = b"P4\n552 768\n"
    assert frame.startswith(header)
    body = frame[len(header):]
    return sum(bool(body[y * 69 + x // 8] & (0x80 >> (x % 8)))
               for y in range(top, bottom) for x in range(left, right))


def home_focus(firmware):
    healthy, _ = frame_after(firmware, [])
    degraded, _ = frame_after(firmware, [], degraded=True)
    region = (99, 576, 123, 584)
    assert ink(healthy, *region) == 0, "healthy Home shows a Books focus bar"
    assert ink(degraded, *region) > 0, "degraded Home is missing the Books focus bar"


def settings_modality(firmware):
    # At row zero, Up is clamped. It should show focus once. A tap on
    # unavailable Other firmware is accepted but its action is a no-op.
    taps = ((440, 658), (87, 396), (87, 396), (4, 430))
    touch, _ = frame_after(firmware, [10], taps)
    buttons, counted = frame_after(firmware, [10, 4, 4], taps)
    resumed, counted_return = frame_after(firmware, [10, 4, 4, 11, 12], taps)
    assert ink(touch, 74, 178, 83, 195) == 0, "touch Settings shows a row cursor"
    assert ink(buttons, 74, 178, 83, 195) > 0, "physical navigation did not restore the Settings cursor"
    assert counted[2] == 1 and counted[3] == 0, counted
    assert resumed == touch, "touch return left focus chrome in Settings"
    assert counted_return[4] == 1 and counted_return[5] == 0, f"touch transition repaint counts: {counted_return}"


def books_modality(firmware):
    taps = ((112, 658), (90, 127), (112, 658), (4, 430))
    initial, _ = frame_after(firmware, [10], taps, books=2)
    buttons, _ = frame_after(firmware, [10, 5], taps, books=2)
    returned, _ = frame_after(firmware, [10, 5, 11, 12], taps, books=2)
    assert initial != buttons, "physical navigation did not restore Books focus"
    assert returned == initial, "Books retained focus chrome on return to touch"


def reader_page_turn(firmware):
    taps = ((112, 658), (390, 250), (440, 400), (280, 400), (4, 20))
    touched, _ = frame_after(firmware, [10, 11, 12, 13], taps, books=1)
    physical, counted = frame_after(firmware, [10, 11, 5, 13], taps, books=1)
    assert counted[3] == 1, f"physical page turn refreshed {counted[3]} times"
    assert physical == touched, "a side-button page turn changed the reading menu"


def update_back_tap(firmware):
    taps = ((440, 658), (120, 438), (100, 125), (4, 430))
    touch, _ = frame_after(firmware, [10, 11], taps, update="same")
    # Show button focus, open the confirm screen, then tap Back on that page.
    returned, _ = frame_after(firmware, [10, 11, 4, 1, 12], taps, update="same")
    assert returned == touch, "Back from Update confirmation restored stale focus"


def saved_state(firmware):
    zone, _ = frame_after(firmware, [10, 11], ((440, 658), (160, 182), (300, 165)))
    assert ink(zone, 351, 218, 423, 245) > 0, "saved zone has no current badge"


def pause_layout(firmware):
    pauses, _ = frame_after(firmware, [10, 1], ((276, 658), (4, 430)))
    assert ink(pauses, 74, 147, 420, 187) > 0, "pause subtitle collides with the header"
    assert ink(pauses, 74, 194, 420, 220) > 0, "pause subtitle is missing its second line"


def card_app_layout(firmware):
    app, _ = frame_after(firmware, [10], ((276, 658), (4, 430)), installed_app=True)
    settings, _ = frame_after(firmware, [10], ((440, 658), (4, 430)))
    back = (74, 108, 154, 146)
    assert ink(app, *back) == ink(settings, *back), "card app title collides with Back"
    assert ink(app, 74, 170, 350, 200) > 0, "card app missing body title"


def taps_only(firmware, world, taps):
    """Run raw touches alone; return the frame each tap met (before-touch; None
    after a restart renumbers them) and the serial."""
    return keys_and_taps(firmware, world, list(range(10, 10 + len(taps))), taps)


def keys_and_taps(firmware, world, actions, taps):
    """Like taps_only, with physical keys among the touch steps (10 + tap index);
    a shot per action, None for keys."""
    preview_driver.fresh(world)
    # An earlier run's shots would stand in for steps this run never reached.
    for stale in world.glob("before-touch-*.bin"):
        stale.unlink()
    (world / "touch.txt").write_text("".join(f"{x} {y} {ms}\n" for x, y, ms in (panel_tap(*tap) for tap in taps)))
    _, serial = rust_preview.run(firmware, world, actions)
    shots = (world / f"before-touch-{step}.bin" for step in range(1, len(actions) + 1))
    return [shot.read_bytes() if shot.exists() else None for shot in shots], serial


def screen(world):
    return re.search(r"^STATUS screen=(\d+) ", (world / "receipt.txt").read_text(), re.MULTILINE).group(1)


# Page Confirm rows. Where no footer labels Confirm, each page whose Confirm is
# its own action draws it as a row; these taps land on those rows.
INERT = (4, 430)


def setup_summary(firmware):
    # Allow, then the summary's Next. Each step's save is checked by a cold boot.
    with host_common.native_fixture_root() as world:
        # The installer's message waits on the new card's Quick start; Allow is a tap here.
        preview_driver.installer_setup_world(world, "saved")
        frames, serial = taps_only(firmware, world, ((120, 273), (200, 445), INERT))
        assert '"setting":"holiday-outfits","result":"saved"' in serial, serial
        _, summary, books = frames
        assert summary != books, "the Quick start summary did not move on with a tap on Next"
        # The summary's Next saved Quick start at Books: a cold boot resumes there.
        (world / "usb-input.txt").unlink()
        resumed, _ = taps_only(firmware, world, (INERT,))
        assert screen(world) == "7" and resumed[0] == books, "a cold boot after the summary did not resume at Books"
        # Resumed, Books leads to You're all set; Go to Home finishes, and stays finished.
        taps_only(firmware, world, ((120, 384), (160, 414), INERT))
        assert screen(world) == "0", "the resumed Quick start did not finish at Home"
        preview_driver.fresh(world)
        rust_preview.run(firmware, world, [])
        assert screen(world) == "0", "a cold boot after Quick start reopened it"


def update_confirm_install(firmware):
    # Another firmware in the spare slot makes Update ask before Install.
    with host_common.native_fixture_root() as world:
        rust_preview.run(firmware, world, preview_driver.SKIP_QUICK_START)
        preview_driver.update_fixtures.write(world, update="newer", a4=True)
        payload = (world / "card/Newt/Update/newt.bin").read_bytes()
        _, serial = taps_only(firmware, world, ((440, 658), (220, 444), (220, 188), (200, 315)))
        assert "Newt restarting into the new Newt" in serial, "Update's Install row did not install"
        app1 = (world / "partitions/app1.bin").read_bytes()
        assert app1[:len(payload)] == payload and rust_preview.other_slot_selected(world), \
            "Update's Install row did not write and select app1"


def card_app_install(firmware):
    with host_common.native_fixture_root() as world:
        rust_preview.run(firmware, world, preview_driver.SKIP_QUICK_START)
        preview_driver.app_world(firmware, world, "offer")
        taps_only(firmware, world, ((276, 658), (200, 547), INERT))
        assert (world / "nvs/newt_apps/slot0").exists(), "the card app offer's Install row did not install"


def card_app_open(firmware):
    # Install with the Confirm key so only Open's row is under test; a later
    # visit to Apps shows the same app.
    with host_common.native_fixture_root() as world:
        rust_preview.run(firmware, world, preview_driver.SKIP_QUICK_START)
        preview_driver.app_world(firmware, world, "offer")
        frames, _ = keys_and_taps(firmware, world, [10, preview_driver.CONFIRM, 11, 12],
                                  ((276, 658), (200, 317), INERT))
        assert (world / "nvs/newt_apps/slot0").exists(), "the Confirm key did not install the card app"
        _, _, installed, opened = frames
        assert opened != installed, "Installed's Open row did not open the app"
        again, _ = taps_only(firmware, world, ((276, 658), INERT))
        assert again[1] == opened, "Installed's Open row did not open the installed app"


def row_label_bottom(pbm, name):
    """The bottom of the lowest inked band in the card body, checked to be a
    lone row label: one line tall with a blank gap above. In touch modality a
    row shows only its label."""
    rows = [y for y in range(160, 724) if ink(pbm, 80, y, 470, y + 1)]
    label = rows[-1]
    while label - 1 in rows:
        label -= 1
    above = label - max((y for y in rows if y < label), default=160) - 1
    # Text running into the row would merge with its label into a taller band.
    assert rows[-1] - label < 24 and above >= 8, \
        f"the {name} row is not clear of the page's text ({rows[-1] - label + 1} px tall, {above} px apart)"
    return rows[-1]


def wide_app(version):
    source = json.loads((preview_driver.APP_FIXTURES / "quiet-hour.json").read_text())
    source.update(title="MMMMMMMM MMMMMMMM MMMMMMMM MMMMM", subtitle="W" * 9 + (" " + "W" * 9) * 5, version=version)
    return newt_package.encode_app(newt_package.validate_source(json.dumps(source).encode()))


def card_app_long_offer(firmware):
    # The widest title and a long subtitle still leave the Install row its own
    # place, also when the update's "It will replace ..." line no longer fits.
    with host_common.native_fixture_root() as world:
        rust_preview.run(firmware, world, preview_driver.SKIP_QUICK_START)
        (world / "card/Newt/Apps").mkdir(parents=True)
        slots = world / "nvs/newt_apps"
        saved = lambda: {slot.name: slot.read_bytes() for slot in slots.glob("slot*")}
        for version in ("1.2.0", "1.2.1"):
            (world / "card/Newt/Apps/wide.newt").write_bytes(wide_app(version))
            before = saved() if slots.exists() else {}
            taps_only(firmware, world, ((276, 658),))
            bottom = row_label_bottom((world / "frame.pbm").read_bytes(), f"{version} Install")
            taps_only(firmware, world, ((276, 658), (200, bottom - 12)))
            assert slots.exists() and saved() != before, f"the long {version} offer's Install row did not install"


def card_app_select(firmware):
    # An installed card app's choice is the page's own Select; the first one opens the book.
    with host_common.native_fixture_root() as world:
        rust_preview.run(firmware, world, preview_driver.SKIP_QUICK_START)
        books = world / "card/Newt/Books"
        books.mkdir(parents=True)
        shutil.copyfile(preview_driver.SAMPLE, books / "Lantern.epub")
        preview_driver.app_world(firmware, world, "installed")
        taps_only(firmware, world, ((276, 658), INERT))
        bottom = row_label_bottom((world / "frame.pbm").read_bytes(), "Select")
        taps_only(firmware, world, ((276, 658), (200, bottom - 12), INERT))
        assert screen(world) == "4", "the card app's Select row did not open the book"


def pause_edit(firmware):
    with host_common.native_fixture_root() as world:
        rust_preview.run(firmware, world, preview_driver.SKIP_QUICK_START)
        frames, _ = taps_only(firmware, world, ((276, 658), (200, 386), (112, 127), INERT))
        _, prompt, edit, back = frames
        assert edit != prompt, "Pocket pause's Edit row did not open Your pauses"
        assert back == prompt, "Back from Your pauses did not return to the pause"


def pause_edit_when_off(firmware):
    # Every pause saved off: the prompt's note asks for Edit, and its row reopens Your pauses.
    with host_common.native_fixture_root() as world:
        rust_preview.run(firmware, world, preview_driver.SKIP_QUICK_START)
        # Apps, Edit, the three pauses' rows to Off, then Save pauses.
        saved, _ = taps_only(firmware, world, ((276, 658), (200, 386), (200, 267), (200, 312), (200, 353), (200, 398), INERT))
        off = saved[-1]
        bottom = row_label_bottom((world / "frame.pbm").read_bytes(), "pauses-off Edit")
        # A cold boot keeps the saved choice.
        frames, _ = taps_only(firmware, world, ((276, 658), (200, bottom - 12), INERT))
        _, prompt, edit = frames
        assert prompt == off, "the saved pauses-off prompt did not return after a cold boot"
        assert edit != prompt, "the pauses-off Edit row did not open Your pauses"


CONFIRM_ROWS = (
    ("summary Next", setup_summary, "summary did not move on"),
    ("Update Install", update_confirm_install, "Install row did not install"),
    ("card app Install", card_app_install, "Install row did not install"),
    ("card app Open", card_app_open, "Open row did not open"),
    ("long card app offer", card_app_long_offer, "Install row"),
    ("card app Select", card_app_select, "Select row"),
    ("Pocket pause Edit", pause_edit, "Edit row did not open"),
    ("Pocket pause Edit with every pause off", pause_edit_when_off, "Edit row"),
)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--negative-controls", action="store_true")
    args = parser.parse_args()
    firmware = rust_preview.build(a4=True)
    reading_journey(firmware)
    home_focus(firmware)
    settings_modality(firmware)
    books_modality(firmware)
    reader_page_turn(firmware)
    update_back_tap(firmware)
    saved_state(firmware)
    pause_layout(firmware)
    card_app_layout(firmware)
    print("PASS A4 modality, one repaint per change, and preserved state")
    for _, check, _ in CONFIRM_ROWS:
        check(firmware)
    print("PASS A4 page Confirm rows:", ", ".join(name for name, _, _ in CONFIRM_ROWS))
    if args.negative_controls:
        controls = [
            ("healthy focus", home_focus, "healthy Home", [
                ("salamander/device/input_caps.rs", "Some(InteractionModality::TouchDirect) => false,",
                 "Some(InteractionModality::TouchDirect) => true,")]),
            ("degraded focus", home_focus, "degraded Home", [
                ("salamander/input/touch_dispatch.rs", "RuntimeModality::from_touch_ready(ready);",
                 "RuntimeModality::from_touch_ready(true);")]),
            ("touch return", settings_modality, "focus chrome", [
                ("salamander/input/touch_dispatch.rs", "let next = RuntimeModality::new(source);",
                 "if self.current.shows_navigation_focus() && source == InteractionModality::TouchDirect { return false; } let next = RuntimeModality::new(source);")]),
            ("saved state", saved_state, "saved zone", [
                ("system-ui/src/lib.rs", 'Some(b"/ current"), 17, true, 95, true',
                 'Some(b""), 17, true, 95, true')]),
            ("pause layout", pause_layout, "pause subtitle", [
                ("tiny-app/src/pause.rs", "LEFT, SUBTITLE_TOP, subtitle, 24, WIDTH, settings_top - 6",
                 "LEFT, SUBTITLE_TOP - 24, subtitle, 24, WIDTH, 190")]),
            ("card app layout", card_app_layout, "card app title", [
                ("tiny-app/src/lib.rs", "let mut top = CARD_APP_TOP;", "let mut top = TOP;")]),
            # The prompt draws Edit in two places; this removes only the pauses-off one.
            ("pauses-off Edit", pause_edit_when_off, "Edit row", [
                ("tiny-app/src/pause.rs", "page.confirm_row(EDIT, || BODY_TOP + 70", "let _ = (EDIT, || BODY_TOP + 70")]),
        ]
        update_control = rust_preview.control([
            ("update_mode.rs", "(source == InteractionModality::TouchDirect || navigable) && ui.observe(source, action)",
             "navigable && ui.observe(source, action)")
        ], a4=True)
        try:
            update_back_tap(update_control)
        except AssertionError as error:
            assert "restored stale focus" in str(error), error
        else:
            raise AssertionError("Update confirmation negative control survived")
        print("PASS A4 negative control: Update confirmation Back")
        summary_control = rust_preview.control([
            ("app_runtime/run_loop.rs", "ui.setup.phase == Phase::Saving { continue; }",
             "!matches!(ui.setup.phase, Phase::Idle | Phase::Books | Phase::Consent) { continue; }")
        ], a4=True)
        try:
            setup_summary(summary_control)
        except AssertionError as error:
            assert "summary did not move on" in str(error), error
        else:
            raise AssertionError("summary touch negative control survived")
        print("PASS A4 negative control: summary touch")
        # The summary moves on without saving: only the cold boot can tell.
        unsaved_control = rust_preview.control([
            ("computer_setup.rs", "if home.commit_quick_start(record) == Commit::Saved {",
             "if !finished || home.commit_quick_start(record) == Commit::Saved {")
        ], a4=True)
        try:
            setup_summary(unsaved_control)
        except AssertionError as error:
            assert "did not resume at Books" in str(error), error
        else:
            raise AssertionError("summary save negative control survived")
        print("PASS A4 negative control: summary save")
        with rust_preview.dependency_control_batch(a4=True) as build:
            for name, check, expected, edits in controls:
                control = build([], dependencies=edits)
                try:
                    check(control)
                except AssertionError as error:
                    assert expected in str(error), (name, error)
                else:
                    raise AssertionError(f"{name} negative control survived")
                print(f"PASS A4 negative control: {name}")
            # Without the shared row, each page's Confirm is out of reach again.
            no_rows = build([], dependencies=[
                ("system-ui/src/lib.rs", "draw_confirm_row(&mut self.canvas, &layout::SHELL, top(), label, &mut self.targets);",
                 "let _ = (top, label);")])
            for name, check, expected in CONFIRM_ROWS:
                try:
                    check(no_rows)
                except AssertionError as error:
                    assert expected in str(error), (name, error)
                else:
                    raise AssertionError(f"{name} row negative control survived")
                print(f"PASS A4 negative control: {name} row")
            # An offer whose "It will replace ..." line does not fit drew the
            # rest at the card's top, and the row over the header.
            overflow = build([], dependencies=[
                ("tiny-app/src/install.rs", "paragraph(c, top.map(|y| y + 16), &capabilities(app), BODY_PIXELS)",
                 "paragraph(c, Some(top.unwrap_or(-1) + 16), &capabilities(app), BODY_PIXELS)")])
            try:
                card_app_long_offer(overflow)
            except AssertionError as error:
                assert "1.2.1" in str(error), error
            else:
                raise AssertionError("offer overflow negative control survived")
            print("PASS A4 negative control: offer overflow")
            # Without the reserved space, long card text leaves the row no place on the card.
            no_room = build([], dependencies=[
                ("system-ui/src/lib.rs", "if layout::SHELL.touch_actions { 56 } else { 0 }", "0")])
            try:
                card_app_long_offer(no_room)
            except AssertionError as error:
                assert "Install row" in str(error), error
            else:
                raise AssertionError("Confirm row space negative control survived")
            print("PASS A4 negative control: Confirm row space")


if __name__ == "__main__":
    main()
