#!/usr/bin/env python3
"""Drive both A4 Statistics cards with raw contacts and firmware-counted history."""
from pathlib import Path
import argparse
import shutil
import sys

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
import host_common
import preview_driver as preview
import rust_preview
from a4_clock_update_test import pcf8563
from a4_confirm_row_test import keys_and_taps, taps_only

SETTINGS = ((440, 658), (200, 360))
BOOK = ((112, 660), (390, 250), (280, 400))


def seed(firmware, world, orientation):
    preview.first_boots(firmware, world, [preview.QUICK_START[orientation]])
    books = world / "card/Newt/Books"
    books.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(preview.SAMPLE, books / "Book.epub")
    # Turn one page and leave the book on two dates, 90 days apart.
    forward, back = (preview.UP, preview.RIGHT) if orientation == "landscape-cw" else (preview.DOWN, preview.BACK)
    for month in (1, 4):
        preview.fresh(world)
        (world / "pcf8563.bin").write_bytes(pcf8563(2026, month, 11, 10, 30))
        rust_preview.run(firmware, world, [preview.CONFIRM, preview.CONFIRM, *[preview.WAIT_MINUTE] * 2,
                                         forward, preview.WAIT_MINUTE, back])
    assert (world / "card/Newt/Stats/sm202601.nrs").exists(), "missing January archive"


def portrait(orientation, x, y):
    if orientation == "landscape-ccw":
        return 551 - y, x
    if orientation == "landscape-cw":
        return y, 767 - x
    return x, y


def browse(firmware, world, orientation, book):
    wide = book and orientation != "portrait"
    facing = orientation if book else "portrait"

    def tap(x, y):
        return portrait(facing, x, y)

    start = (*BOOK, tap(250, 310 if wide else 450)) if book else SETTINGS
    tabs = (178 if wide else 318) if book else 182
    mid = (353 if orientation == "landscape-cw" else 369) if wide else 276
    step = (422 if wide else 562) if book else 681
    summary, days, periods = tap(140, tabs), tap(mid, tabs), tap(mid + 120, tabs)
    earlier, later = tap(mid - 100, step), tap(mid + 100, step)
    back = tap(110, (95 if wide else 235) if book else 125)
    # The first and last windows each omit one control. The gutter, active
    # tab and chart itself must not turn pages, step history or close the card.
    depth = 2 if wide else 3
    actions = [periods, days, days, later, tap(mid, step), tap(mid, tabs + 107),
               *[earlier] * depth, earlier, *[later] * depth, earlier, summary, days, back]
    if book:
        actions += [start[-1], tap(35, 40)]
    frames, _ = taps_only(firmware, world, [*start, *actions, (4, 430)])
    assert None not in frames
    previous = frames[len(start) - 1]
    first, time, latest, *rest = frames[len(start):]
    assert len({first, time, latest}) == 3, "tabs did not open three different views"
    assert rest[:4] == [latest] * 4, "inert tap changed Days"
    windows = [latest, *rest[4:4 + depth]]
    assert len(set(windows)) == depth + 1, "Earlier did not reach the oldest window"
    assert rest[4 + depth:5 + 2 * depth] == windows[::-1], "oldest wrapped or Later skipped a window"
    older, returned, reopened, closed, *outside = rest[5 + 2 * depth:]
    assert (older, returned, reopened) == (windows[1], first, latest), "view switch retained an old window"
    assert closed == previous, "Back did not return to the menu"
    if book:
        assert outside == [first, previous], "outside tap did not return to the reading menu"
        # A physical Next used to replace touch controls with a Select hint.
        if not wide:
            mixed, _ = keys_and_taps(firmware, world, [10, 11, 12, 13, preview.DOWN, 14, 15],
                                      [*start, earlier, later])
            assert mixed[-2:] == [latest, windows[1]], "button navigation changed touch controls"


def archive_reads(firmware, world):
    preview.write_conf(world, {"card.trace": "/Stats/sm"})
    trace = world / "card-trace.txt"
    trace.unlink(missing_ok=True)
    # One open by Summary, one by Time of day. April is in the ledger.
    taps_only(firmware, world, [*SETTINGS, (400, 182), (4, 430)])
    opens = trace.read_text().splitlines().count("open /newt-sd/Newt/Stats/sm202601.nrs")
    assert opens == 2, f"expected two January opens, got {opens}"


def check(firmware, book, orientation="portrait"):
    with host_common.native_fixture_root() as world:
        seed(firmware, world, orientation)
        browse(firmware, world, orientation, book)
        if not book:
            archive_reads(firmware, world)


def controls():
    for name, edit, book, message in (
        ("system tabs", ("app_runtime/touch_selection.rs",
                         "return ui.app.stats.select(&mut ui.app.list_focus, index)", "return false"),
         False, "tabs did not open"),
        ("book Earlier", ("reader_statistics_panel.rs",
                          "ui.stats_earlier = view.as_ref().is_some_and(|v| v.earlier);", "ui.stats_earlier = false;"),
         True, "Earlier did not reach"),
        ("Periods scan", ("home_startup/statistics.rs", "read_graphs(store, today, shown, count, &mut view)",
                          "if shown.view == StatsGraphView::Periods { summarize_stored_stats(store, today, &mut view.page.summary); }\n"
                          "                read_graphs(store, today, shown, count, &mut view)"),
         False, "expected two January opens, got 3"),
    ):
        broken = rust_preview.control([edit], a4=True, optimize=False)
        try:
            check(broken, book)
        except AssertionError as error:
            assert message in str(error), (name, error)
        else:
            raise AssertionError(f"{name} control survived")
        print(f"PASS A4 Statistics negative control: {name}", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--negative-controls", action="store_true")
    args = parser.parse_args()
    firmware = rust_preview.build(a4=True)
    check(firmware, False, "landscape-ccw")
    print("PASS portrait system Statistics and archive reads", flush=True)
    for orientation in preview.QUICK_START:
        check(firmware, True, orientation)
        print(f"PASS book Statistics in {orientation}", flush=True)
    if args.negative_controls:
        controls()
