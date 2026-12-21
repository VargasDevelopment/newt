#!/usr/bin/env python3
"""Drive A4 Reading history (dedicated shell) and book Statistics panel with raw contacts."""
from pathlib import Path
import argparse
import shutil
import sys
import zipfile
import zlib

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
import host_common
import preview_driver as preview
import rust_preview
import stats_content_id
from a4_clock_update_test import pcf8563
from a4_confirm_row_test import keys_and_taps, taps_only
from a4_touch_journey_test import ink

STATS = ((276, 658),)
BOOK = ((112, 660), (390, 250), (280, 400))


def seed(firmware, world, orientation, *, interrupt_label=False):
    preview.first_boots(firmware, world, [preview.QUICK_START[orientation]])
    books = world / "card/Newt/Books"
    books.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(preview.SAMPLE, books / "Book.epub")
    # Turn one page and leave the book on two dates, 90 days apart.
    forward, back = (preview.UP, preview.RIGHT) if orientation == "landscape-cw" else (preview.DOWN, preview.BACK)
    for month in (1, 4):
        preview.fresh(world)
        if interrupt_label:
            preview.write_conf(world, {"store.drop": "card-sync:/newt-sd/Newt/Stats/st" if month == 1 else ""})
        (world / "pcf8563.bin").write_bytes(pcf8563(2026, month, 11, 10, 30))
        rust_preview.run(firmware, world, [preview.CONFIRM, preview.CONFIRM, *[preview.WAIT_MINUTE] * 2,
                                         forward, preview.WAIT_MINUTE, back])
        if interrupt_label and month == 1:
            assert not list((world / "card/Newt/Stats").glob("st*.nrs")), "Label sync fault missed its target"
    assert (world / "card/Newt/Stats/sm202601.nrs").exists(), "missing January archive"


def portrait(orientation, x, y):
    if orientation == "landscape-ccw":
        return 551 - y, x
    if orientation == "landscape-cw":
        return y, 767 - x
    return x, y


def browse_system(firmware, world):
    # Dedicated Reading history shell: unboxed < Back in [24,128)x[88,152),
    # All time offers Time of day above the lower row of Days, Month and Year.
    nav_y = 706
    back = (76, 120)
    all_to_days, all_to_periods = (100, nav_y), (276, 508)
    # Time of day has Days, Year and All time.
    periods_to_days = (150, nav_y)
    # The three middle targets on Days are Month, Year and All time.
    earlier, days_to_all, later = (70, nav_y), (370, nav_y), (480, nav_y)
    divider_gap, chart_body, title_inert = (227, nav_y), (276, 380), (276, 120)
    depth = 3  # 90 days / 28-day A4 window = 3 steps back
    actions = [
        all_to_periods, periods_to_days,
        # Inert taps on Days (unavailable Later, divider gap, chart body, title).
        later, divider_gap, chart_body, title_inert,
        *[earlier] * depth, earlier,
        *[later] * depth,
        earlier, days_to_all, all_to_days, back,
    ]
    frames, _ = taps_only(firmware, world, [*STATS, *actions, (4, 430)])
    assert None not in frames
    previous = frames[0]
    first, time, latest, *rest = frames[1:]
    assert len({first, time, latest}) == 3, "tabs did not open three different views"
    assert rest[:4] == [latest] * 4, "inert tap changed Days"
    windows = [latest, *rest[4:4 + depth]]
    assert len(set(windows)) == depth + 1, "Earlier did not reach the oldest window"
    assert rest[4 + depth:5 + 2 * depth] == windows[::-1], "oldest wrapped or Later skipped a window"
    older, returned, reopened, closed = rest[5 + 2 * depth:9 + 2 * depth]
    assert (older, returned, reopened) == (windows[1], first, windows[1]), "undated view switch did not preserve Days anchor"
    assert closed == previous, "Back did not return to Home"


def browse_book(firmware, world, orientation):
    wide = orientation != "portrait"

    def tap(x, y):
        return portrait(orientation, x, y)

    start = (*BOOK, tap(250, 310 if wide else 450))
    tabs = 178 if wide else 318
    mid = (353 if orientation == "landscape-cw" else 369) if wide else 276
    step = 422 if wide else 562
    summary, days, periods = tap(140, tabs), tap(mid, tabs), tap(mid + 120, tabs)
    earlier, later = tap(mid - 100, step), tap(mid + 100, step)
    back = tap(110, 95 if wide else 235)
    depth = 2 if wide else 3
    actions = [periods, days, days, later, tap(mid, step), tap(mid, tabs + 107),
               *[earlier] * depth, earlier, *[later] * depth, earlier, summary, days, back,
               start[-1], tap(35, 40)]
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
    assert outside == [first, previous], "outside tap did not return to the reading menu"
    # A physical Next used to replace touch controls with a Select hint.
    if not wide:
        mixed, _ = keys_and_taps(firmware, world, [10, 11, 12, 13, preview.DOWN, 14, 15],
                                  [*start, earlier, later])
        assert mixed[-2:] == [latest, windows[1]], "button navigation changed touch controls"


def nvs_snapshot(world):
    nvs = world / "nvs"
    if not nvs.exists():
        return {}
    return {
        str(p.relative_to(nvs)): p.read_bytes()
        for p in sorted(nvs.rglob("*"))
        if p.is_file()
    }


def calendar_views(firmware):
    with host_common.native_fixture_root() as world:
        seed(firmware, world, "portrait")
        # A closed, fully covered year, then four qualifying days in February.
        dates = [(2027, month, day) for month in range(1, 13) for day in (1, 10)] + [(2028, 2, day) for day in range(1, 5)]
        for i, (year, month, day) in enumerate(dates):
            preview.fresh(world)
            (world / "pcf8563.bin").write_bytes(pcf8563(year, month, day, 10, 30))
            # Alternate turns so the short fixture never runs out of pages.
            turn = preview.UP if i % 2 == 0 else preview.DOWN
            rust_preview.run(firmware, world, [preview.CONFIRM, preview.CONFIRM, preview.WAIT_MINUTE,
                                              turn, preview.WAIT_MINUTE, preview.BACK])

        before = nvs_snapshot(world)
        preview.write_conf(world, {"card.trace": "/", "card.trace.calls": "1", "nvs.trace": "1"})
        earlier, later = (70, 706), (480, 706)
        month, year, toggle = (276, 706), (276, 706), (450, 232)
        steps = [*STATS, toggle, earlier, toggle, toggle, toggle, later, month, earlier, earlier,
                 later, later, year, (226, 180), (271, 706), (280, 706),  # Activity, Habits, Compare
                 (412, 180), (196, 706), (76, 120), (4, 430)]  # Monthly, Annual, Back
        frames, _ = taps_only(firmware, world, steps)
        assert None not in frames
        home, current, inert, full, rings, returned, again, fallback, feb, jan, dec, jan2, feb2, annual, *tabs, closed = frames
        assert len(set(tabs)) == 5 and annual not in tabs, "expected five distinct reports"
        assert current == inert == fallback == annual, "incomplete year must stay on the map"
        assert full != current and full == returned, "year paging or map return failed"
        assert rings != full and rings == again, "Year in rings toggle failed"
        assert len({feb, jan, dec, full, current}) == 5 and (jan, feb) == (jan2, feb2), "month paging failed"
        assert home == closed, "calendar Back did not restore Home"
        lines = (world / "card-trace.txt").read_text().splitlines()
        assert not [line for line in lines if line.startswith(MUTATIONS)], "Calendar wrote to SD or NVS"
        assert nvs_snapshot(world) == before, "Calendar changed NVS"
        # Count failed opens too. Compare needs the two closed years, and
        # this year's calendar also covers the missing January.
        opens = [line for line in lines if line.startswith("card-open /newt-sd/Newt/Stats/sm")]
        expected = [f"card-open /newt-sd/Newt/Stats/sm{y}{m:02}.nrs"
                    for y in (2026, 2027) for m in range(1, 13)]
        expected.append("card-open /newt-sd/Newt/Stats/sm202801.nrs")
        assert sorted(opens) == expected, f"expected one attempt per month: {opens}"
        assert not any("sm202802.nrs" in line for line in lines), "active month opened an archive"


def insights_activity(firmware):
    with host_common.native_fixture_root() as world:
        seed(firmware, world, "portrait")
        # Seed additional days in Jan, Feb, Apr 2026 (March stays absent as a real gap).
        for month, day in ((1, 15), (2, 10), (4, 15)):
            preview.fresh(world)
            (world / "pcf8563.bin").write_bytes(pcf8563(2026, month, day, 10, 30))
            rust_preview.run(firmware, world, [preview.CONFIRM, preview.CONFIRM, preview.WAIT_MINUTE,
                                              preview.DOWN, preview.WAIT_MINUTE, preview.BACK])
        assert (world / "card/Newt/Stats/sm202601.nrs").exists()
        assert (world / "card/Newt/Stats/sm202602.nrs").exists()
        assert not (world / "card/Newt/Stats/sm202603.nrs").exists()

        before = nvs_snapshot(world)
        preview.write_conf(world, {"card.trace": "/", "card.trace.calls": "1", "nvs.trace": "1"})
        stats_tab, insights_tab = (88, 180), (226, 180)
        credit_inert, center_nav_inert = (276, 652), (276, 706)
        earlier, later, back = (70, 706), (480, 706), (76, 120)

        # Open Insights Activity and inspect its portrait frame.pbm for the reserved credit band.
        open_frames, _ = taps_only(firmware, world, [*STATS, insights_tab, (4, 430)])
        assert None not in open_frames
        assert open_frames[2] != open_frames[1], "Insights tab did not open Activity"
        act_pbm = (world / "frame.pbm").read_bytes()
        assert ink(act_pbm, 48, 644, 504, 662) > 0, "Insights credit missing on Activity"

        steps = [
            *STATS, insights_tab,
            # Inert taps: active Insights tab, credit line, empty center lower bar, unavailable Later.
            insights_tab, credit_inert, center_nav_inert, later,
            earlier, later,
            stats_tab, back, (4, 430),
        ]
        frames, _ = taps_only(firmware, world, steps)
        assert None not in frames
        home, stats_open, act_apr, i1, i2, i3, i4, act_mar, act_apr2, back_stats, closed = frames
        assert act_apr != stats_open, "Insights tab did not open Activity"
        assert [i1, i2, i3, i4] == [act_apr] * 4, "inert tap changed Activity"
        assert act_mar != act_apr and act_apr2 == act_apr, "Activity Earlier/Later paging failed"
        assert back_stats != act_apr, "Stats tab did not return from Insights"
        assert closed == home, "Activity Back did not restore Home"

        lines = (world / "card-trace.txt").read_text().splitlines()
        assert any(line.startswith("card-read ") for line in lines), "card tracing inactive on Insights"
        assert not [line for line in lines if line.startswith(MUTATIONS)], "Insights wrote to SD or NVS"
        assert nvs_snapshot(world) == before, "Insights changed NVS"
        assert not any("sm202604.nrs" in line for line in lines), "active month opened an archive on Activity"


def insights_habits_compare(firmware):
    with host_common.native_fixture_root() as world:
        seed(firmware, world, "portrait")
        before = nvs_snapshot(world)
        preview.write_conf(world, {"card.trace": "/", "card.trace.calls": "1", "nvs.trace": "1"})
        insights_tab = (226, 180)
        # Activity and Habits split the center [130,422) at 276; Compare splits [24,528) at 276.
        # Pixels 272-275 and 277-280 flank the divider and are inert; 271 and 281 are live.
        # Under the A4 board touch fit, panel_tap(279, 706) lands on x=280 and (280, 706) on x=281.
        habits, compare = (271, 706), (280, 706)
        gap_left, gap_right = (272, 706), (279, 706)
        earlier, later, credit = (70, 706), (480, 706), (276, 652)
        steps = [
            *STATS, insights_tab, habits,
            gap_left, gap_right, credit, earlier, later,
            compare, gap_left, gap_right, earlier, compare, later, (4, 430),
        ]
        frames, _ = taps_only(firmware, world, steps)
        assert None not in frames
        (_, _, activity, habits_apr, i1, i2, i3, habits_mar, habits_apr2,
         compare_page, i4, i5, habits_back, compare_again, activity_back) = frames
        assert habits_apr != activity, "Habits did not open from Activity"
        assert [i1, i2, i3] == [habits_apr] * 3, "inert tap changed Habits"
        assert habits_mar != habits_apr and habits_apr2 == habits_apr, "Habits Earlier/Later paging failed"
        assert compare_page not in (habits_apr, activity), "Compare did not open from Habits"
        assert [i4, i5] == [compare_page] * 2, "inert tap changed Compare"
        assert habits_back == habits_apr and compare_again == compare_page and activity_back == activity, \
            "Compare lower row failed"
        lines = (world / "card-trace.txt").read_text().splitlines()
        assert not [line for line in lines if line.startswith(MUTATIONS)], "Insights wrote to SD or NVS"
        assert nvs_snapshot(world) == before, "Insights changed NVS"
        assert not any("sm202604.nrs" in line for line in lines), "active month opened an archive on Habits"


def retrospectives(firmware):
    with host_common.native_fixture_root() as world:
        seed(firmware, world, "portrait")
        # Same month a year later. The two preceding March archives are both gaps.
        preview.fresh(world)
        (world / "pcf8563.bin").write_bytes(pcf8563(2027, 4, 11, 10, 30))
        rust_preview.run(firmware, world, [preview.CONFIRM, preview.CONFIRM, preview.WAIT_MINUTE,
                                          preview.UP, preview.WAIT_MINUTE, preview.BACK])
        before = nvs_snapshot(world)
        preview.write_conf(world, {"card.trace": "/", "card.trace.calls": "1", "nvs.trace": "1"})
        tab, chart, switch = (412, 180), (276, 418), (196, 706)
        earlier, later, back = (70, 706), (480, 706), (76, 120)
        trace = world / "card-trace.txt"

        def other_reads():
            return [line for line in trace.read_text().splitlines()
                    if line.startswith(("list ", "card-open ")) and not line.startswith((
                        "card-open /newt-sd/Newt/Stats/sm", "card-open /newt-sd/Newt/Stats/newt-stats"))]

        # Exclude the ordinary book and cover reads on boot and on return to Home.
        taps_only(firmware, world, [*STATS, back, (4, 430)])
        home_reads = other_reads()
        trace.unlink()
        # Keep contacts inside the 8 px gaps even after panel_tap quantization.
        steps = [*STATS, tab, tab, chart, later, (125, 706), (426, 706), earlier, later,
                 switch, earlier, earlier, later, switch, back, (4, 430)]
        frames, _ = taps_only(firmware, world, steps)
        assert None not in frames
        (home, stats, monthly, *rest) = frames
        assert monthly != stats, "Retrospectives did not open Monthly"
        assert rest[:5] == [monthly] * 5, "inert tap changed Monthly"
        march, april, annual, old, clamped, returned, again, closed = rest[5:]
        assert march != monthly and april == monthly, "Monthly Earlier/Later paging failed"
        assert annual != monthly and annual == returned and old != annual, "Annual paging failed"
        assert old == clamped and again == monthly and closed == home, "Retrospectives clamp or Back failed"
        lines = (world / "card-trace.txt").read_text().splitlines()
        assert not [line for line in lines if line.startswith(MUTATIONS)], "Retrospectives wrote to SD or NVS"
        assert nvs_snapshot(world) == before, "Retrospectives changed NVS"
        assert other_reads() == home_reads, "Retrospectives scanned books"
        assert lines.count("open /newt-sd/Newt/Stats/sm202601.nrs") == 1, "unexpected January reads"
        assert not any("sm202704.nrs" in line for line in lines), "active month opened an archive"


MUTATIONS = ("card-write ", "card-truncate ", "card-sync ", "card-mkdir ", "card-unlink ", "card-rename ", "nvs-")


def archive_reads(firmware, world, nvs_before):
    preview.write_conf(world, {"card.trace": "/", "card.trace.calls": "1"})
    trace = world / "card-trace.txt"
    trace.unlink(missing_ok=True)
    # 1) All time -> Time of day (row y [476,540)): one January open in total; zero SD/NVS writes.
    taps_only(firmware, world, [*STATS, (276, 508), (4, 430)])
    lines = trace.read_text().splitlines()
    assert any(line.startswith("card-read ") for line in lines), "native card call tracing was not active"
    writes = [line for line in lines if line.startswith(MUTATIONS)]
    assert not writes, f"Reading history wrote to SD: {writes}"
    opens = lines.count("open /newt-sd/Newt/Stats/sm202601.nrs")
    assert opens == 1, f"expected one January open, got {opens}"
    assert nvs_snapshot(world) == nvs_before, "Reading history mutated NVS"
    # 2) Days + full Earlier/Later paging: zero SD writes and zero NVS mutations.
    trace.unlink(missing_ok=True)
    taps_only(firmware, world, [*STATS, (100, 706), (70, 706), (70, 706), (70, 706), (480, 706), (4, 430)])
    days_lines = trace.read_text().splitlines()
    assert any(line.startswith("card-read ") for line in days_lines), "native card call tracing was not active on Days"
    days_writes = [line for line in days_lines if line.startswith(MUTATIONS)]
    assert not days_writes, f"Reading history Days wrote to SD: {days_writes}"
    assert nvs_snapshot(world) == nvs_before, "Reading history Days mutated NVS"


def first_visit(firmware):
    with host_common.native_fixture_root() as world:
        seed(firmware, world, "portrait")
        ledger = world / "card/Newt/Stats/newt-stats.nrs"
        ledger.unlink()
        # Fail the first import read after counting. It must not trigger
        # another walk of every book when opening Time of day.
        ledger.with_name("newt-stats-ci.nrs").write_bytes(bytes(4096))
        # Enter before Home's two-second idle seed can run.
        preview.write_conf(world, {"card.trace": "/", "card.trace.calls": "1", "nvs.trace": "1",
                                   "script.next-press-ms": "400", "card.slow": "newt-stats-ci.nrs",
                                   "card.slow.ms": "0", "card.slow.eio": "1", "card.slow.press": "1"})
        frames, _ = taps_only(firmware, world, [*STATS, (4, 430), (276, 508), (4, 430)])
        assert None not in frames and frames[1] == frames[2] != frames[3], "first visit stuck counting"
        lines = (world / "card-trace.txt").read_text().splitlines()
        assert "stall /newt-sd/Newt/Stats/newt-stats-ci.nrs" in lines
        assert lines.count("list /newt-sd/Newt/State") == 1, "repeated first-use count"
        assert not ledger.exists() and not any(line.startswith(MUTATIONS) for line in lines), "seed wrote"


def failed_sync(firmware):
    with host_common.native_fixture_root() as world:
        seed(firmware, world, "portrait")
        # A refused sleep leaves a reading destination. Fail the Home
        # destination sync on Back, leaving the volume barrier outstanding.
        preview.write_conf(world, {"card.trace": "/", "card.trace.calls": "1", "card.trace.panel": "1",
                                   "script.next-press-ms": "350", "sleep.refuse_wake": "1",
                                   "store.drop": "card-sync:/newt-sd/Newt/State/newt-resume.nrs",
                                   "store.drop.press": "5"})
        keys = [preview.CONFIRM, preview.CONFIRM, preview.POWER, preview.DOWN, preview.BACK, 10, 11, 12]
        frames, serial = keys_and_taps(firmware, world, keys, [*STATS, (276, 508), (4, 430)])
        assert "Preview wake arm: refused" in serial
        trace = (world / "card-trace.txt").read_text()
        assert "card-sync /newt-sd/Newt/State/newt-resume.nrs" in trace
        after = trace.rsplit("refresh /newt-sd/ panel", 2)[-2]
        assert frames[5] != frames[6] == frames[7] and frames[6] is not None, "read through failed sync"
        assert not any(line.startswith(MUTATIONS) for line in after.splitlines()), "Stats paid a barrier"


def remount(firmware):
    with host_common.native_fixture_root() as world:
        seed(firmware, world, "portrait")
        preview.write_conf(world, {"card.trace": "/", "card.trace.calls": "1"})
        taps_only(firmware, world, [*STATS, (276, 508), (4, 430)])
        trace = (world / "card-trace.txt").read_text().splitlines()
        assert trace.count("card-open /newt-sd/Newt/Stats/sm202601.nrs") == 2, "reused after remount"


def archive_lifetime(firmware):
    with host_common.native_fixture_root() as world:
        seed(firmware, world, "portrait")
        # Keep January archived in both the newest and fallback ledgers.
        preview.fresh(world)
        (world / "pcf8563.bin").write_bytes(pcf8563(2026, 4, 13, 10, 30))
        rust_preview.run(firmware, world, [preview.CONFIRM, preview.CONFIRM, preview.WAIT_MINUTE,
                                          preview.UP, preview.WAIT_MINUTE, preview.BACK])
        trace = world / "card-trace.txt"
        january = world / "card/Newt/Stats/sm202601.nrs"
        original = january.read_bytes()
        preview.write_conf(world, {"card.trace": "/", "card.trace.calls": "1", "nvs.trace": "1"})

        def run(steps, expected):
            trace.unlink(missing_ok=True)
            frames, _ = taps_only(firmware, world, [*STATS, *steps, (4, 430)])
            lines = trace.read_text().splitlines()
            assert None not in frames and not any(line.startswith(MUTATIONS) for line in lines)
            assert lines.count("card-open /newt-sd/Newt/Stats/sm202601.nrs") == expected, "stale archive"
            return frames

        run([(76, 120), *STATS], 2)  # Back to Home, then a new visit in the same process.
        periods_and_back = [(276, 508), (450, 706)]
        summaries = set()
        for status in ("loaded", "unsupported", "corrupt", "absent"):
            if status == "unsupported":
                preview.grow_records(january)
            elif status == "corrupt":
                january.write_bytes(b"x")
            elif status == "absent":
                january.unlink()
            _, first, periods, again = run(periods_and_back, 1)
            assert first == again != periods, f"cached {status} changed the summary"
            summaries.add(first)
        assert len(summaries) == 4, "archive statuses collapsed"

        # Damage the newest copy between paints. The previous valid ledger
        # has different totals, so even a previously loaded month must reopen.
        january.write_bytes(original)
        ledger = january.with_name("newt-stats.nrs").read_bytes()
        slots = [at for at in range(1536, 3073, 512) if ledger[at:at + 4] == b"NRSK"]
        newest = max(slots, key=lambda at: int.from_bytes(ledger[at + 28:at + 32], "little"))
        preview.write_conf(world, {"card.edit": "/newt-sd/Newt/Stats/newt-stats.nrs",
                                   "card.edit.on": "newt-stats.nrs", "card.edit.after_press": "2",
                                   "card.edit.offset": str(newest)})
        _, first, _, again = run(periods_and_back, 2)
        assert first != again, "ledger revision did not change"


def absent_archive_distinct_from_verified_zero(firmware, world):
    # In the seeded world, Jan and Apr were read; Feb and Mar archives are absent.
    # Stepping to Days window -1 (15 Feb .. 14 Mar) must show missing-archive state,
    # distinct from a window that has verified zero days (18 Jan .. 14 Feb), and
    # the latest window (15 Mar .. 11 Apr) must differ when March is absent vs loaded.
    nav_y = 706
    frames, _ = taps_only(firmware, world, [*STATS, (100, nav_y), (70, nav_y), (4, 430)])
    assert None not in frames
    absent_latest, absent_feb_mar = frames[2], frames[3]
    # Also seed a sibling world that DOES have a March archive (reading on Mar 11, then Apr 11)
    # vs removing sm202603.nrs so March is absent — same April data, March absent vs loaded!
    with host_common.native_fixture_root() as verified:
        seed(firmware, verified, "portrait")
        preview.fresh(verified)
        (verified / "pcf8563.bin").write_bytes(pcf8563(2026, 3, 11, 10, 30))
        rust_preview.run(firmware, verified, [preview.CONFIRM, preview.CONFIRM, *[preview.WAIT_MINUTE] * 2,
                                              preview.DOWN, preview.WAIT_MINUTE, preview.BACK])
        preview.fresh(verified)
        (verified / "pcf8563.bin").write_bytes(pcf8563(2026, 4, 11, 10, 30))
        rust_preview.run(firmware, verified, [preview.CONFIRM, preview.CONFIRM, *[preview.WAIT_MINUTE] * 2,
                                              preview.DOWN, preview.WAIT_MINUTE, preview.BACK])
        march = verified / "card/Newt/Stats/sm202603.nrs"
        assert march.exists(), "expected March archive"
        # Window 0 covers 15 Mar .. 11 Apr: Mar 15..31 are VerifiedZero (0s in loaded March!).
        loaded_frames, _ = taps_only(firmware, verified, [*STATS, (100, nav_y), (4, 430)])
        march.unlink()
        absent_frames, _ = taps_only(firmware, verified, [*STATS, (100, nav_y), (4, 430)])
        assert loaded_frames[2] != absent_frames[2], "absent March archive rendered identically to verified zero"
    assert absent_latest != absent_feb_mar


def check(firmware, book, orientation="portrait"):
    with host_common.native_fixture_root() as world:
        seed(firmware, world, orientation)
        if book:
            browse_book(firmware, world, orientation)
        else:
            nvs_before = nvs_snapshot(world)
            browse_system(firmware, world)
            archive_reads(firmware, world, nvs_before)
            absent_archive_distinct_from_verified_zero(firmware, world)


def book_context(firmware):
    with host_common.native_fixture_root() as world:
        seed(firmware, world, "portrait")
        # Exercise legacy cards where only a derived title survived.
        for record in (world / "card/Newt/Stats").glob("st*.nrs"):
            record.unlink()
        before = nvs_snapshot(world)
        trace = world / "card-trace.txt"
        retro, by_book, load, idle = (412, 180), (356, 706), (280, 582), (4, 430)
        route = [*STATS, retro, by_book]

        def run(binary, taps, delay=-1):
            trace.unlink(missing_ok=True)
            preview.write_conf(world, {
                "card.trace": "/", "card.trace.calls": "1", "nvs.trace": "1",
                "script.press-after-paint-ms": str(delay), "script.next-press-after": "4",
            })
            frames, _ = taps_only(binary, world, taps)
            lines = trace.read_text().splitlines()
            assert not any(line.startswith(MUTATIONS) for line in lines), "Book lookup wrote to SD or NVS"
            assert nvs_snapshot(world) == before, "Book lookup changed NVS"
            assert None not in frames
            return frames, lines

        directory = "list /newt-sd/Newt/Stats"
        frames, lines = run(firmware, [*route, idle])
        requested = frames[-1]
        assert requested != frames[-2] and directory not in lines, "By book must wait for a request"
        frames, lines = run(firmware, [*route, load, (70, 706), (480, 706), idle])
        assert lines.count(directory) == 1, "By book must scan once on request"
        assert any(line.startswith("open /newt-sd/Newt/Stats/sd") for line in lines), "missing leased days"
        loaded = frames[4]
        assert loaded != requested and frames[-1] == requested, "By book leaked results across dates"

        # The next tap arrives after the counting frame, inside the directory walk.
        frames, lines = run(firmware, [*route, load, (280, 582), idle], delay=4)
        assert directory in lines and frames[4] not in (requested, loaded), "missing counting frame"
        assert frames[-1] == requested, "Cancel did not restore By book"

        short = rust_preview.control([("reader_image_work.rs",
            "home.lookup_books(visit, ui.home_refresh, logical, events.queue)",
            "home.lookup_books(visit, ui.home_refresh, &mut logical[..1], events.queue)")],
            a4=True, optimize=False)
        frames, lines = run(short, [*route, load, load, idle])
        assert directory not in lines and frames[4] == frames[5] and frames[4] not in (loaded, requested), (
            "a short loan must refuse without reading or publishing book results")

        # The unread book sorts first and leaves less than one book of
        # fallback budget if hashed before the renamed book below.
        unread = world / "card/Newt/Books/A.epub"
        preview.epub(unread, "Unread", "unread")
        with zipfile.ZipFile(unread, "a") as archive:
            archive.writestr("extra.bin", bytes(8 * 1024 * 1024 - unread.stat().st_size - 512))
        frames, lines = run(firmware, [*route, load, idle])
        lookup = lines[lines.index(directory):]
        assert frames[-1] == loaded and "card-open /newt-sd/Newt/Books/A.epub" not in lookup, (
            "A hinted lookup hashed an unrelated unread book")

        # Keep the saved days but move the EPUB away from its source hint.
        book = world / "card/Newt/Books/Book.epub"
        moved = world / "card/Books/Renamed.epub"
        moved.parent.mkdir(exist_ok=True)
        book.rename(moved)
        frames, _ = run(firmware, [*route, load, idle])
        assert frames[-1] == loaded, "Renaming a book lost its title"
        resolved = (world / "frame.pbm").read_bytes()
        moved.unlink()
        with zipfile.ZipFile(unread, "a") as archive:
            archive.writestr("padding.bin", bytes(1024))
        frames, lines = run(firmware, [*route, load, idle])
        assert "card-open /newt-sd/Newt/Books/A.epub" not in lines[lines.index(directory):], (
            "A removed book with a cached title triggered an exhaustive search")
        cached = (world / "frame.pbm").read_bytes()
        assert ink(resolved, 120, 288, 516, 310) > ink(cached, 120, 288, 516, 310) > 0, (
            "Expected the live author and the retained title after removal")
        cache = world / "card/Newt/Cache"
        cache.rename(world / "saved-cache")
        frames, _ = run(firmware, [*route, load, idle])
        missing = (world / "frame.pbm").read_bytes()
        assert ink(missing, 120, 288, 516, 310) == 0, "Invented a title after cache purge"
        assert resolved[-(768 - 310) * 69:] == missing[-(768 - 310) * 69:], (
            "Missing EPUB changed the recorded days")


def short_read_title(firmware):
    # Count a page and settle before the first periodic checkpoint.
    with host_common.native_fixture_root() as world:
        preview.first_boots(firmware, world, [preview.QUICK_START["portrait"]])
        root = world / "card/Newt"
        (root / "Books").mkdir(exist_ok=True)
        shutil.copyfile(preview.SAMPLE, root / "Books/Book.epub")
        preview.write_conf(world, {"script.next-press-ms": "8000"})
        rust_preview.run(firmware, world, [preview.CONFIRM, preview.CONFIRM, preview.DOWN, preview.BACK])
        assert list((root / "Stats").glob("st*.nrs")), "Short read lost its history title"


def historical_titles(firmware):
    # Give the CC0 lease a dated finish. Keep the day records untouched.
    from preview_reader_saved_place_test import fnv

    def finish(record):
        if record[20:24] == b"NWTS":
            record[48:50] = (1).to_bytes(2, "little")
            record[104:106] = record[102:104]
            record[196:200] = fnv(record[20:196]).to_bytes(4, "little")

    with host_common.native_fixture_root() as world:
        seed(firmware, world, "portrait")
        root = world / "card/Newt"
        preview.reseal_records(root / "Stats/newt-stats.nrs", finish)
        preview.write_conf(world, {"card.trace": "/", "card.trace.calls": "1", "nvs.trace": "1"})
        trace = world / "card-trace.txt"

        def reports():
            out = []
            for steps in ([], [(356, 706)]):
                trace.unlink(missing_ok=True)
                frames, _ = taps_only(firmware, world, [*STATS, (412, 180), *steps, (280, 582), (4, 430)])
                lines = trace.read_text().splitlines()
                assert "list /newt-sd/Newt/Stats" in lines and frames[-1] is not None
                assert not any(line.startswith(MUTATIONS) for line in lines), "Title lookup wrote to storage"
                out.append(frames[-1])
            return out

        # Use the live, uncached OPF label as the independent reference.
        record, = (root / "Stats").glob("st*.nrs")
        retained = record.read_bytes()
        record.unlink()
        live = reports()
        # A replacement may retain the same route, size and FAT timestamp.
        hint, = (root / "Cache/Imported").glob("*.SHN")
        stale = bytearray(hint.read_bytes())
        stale[63] ^= 1
        stale[96:100] = zlib.crc32(stale[:96]).to_bytes(4, "little")
        hint.write_bytes(stale)
        cache = root / "Cache"
        sources = [cache / leaf for leaf in ("Meta", "Index", "home.nhp")]
        for path in sources:
            path.rename(world / path.name)
        assert reports() == live, "A stale source hint excluded the correct EPUB"
        (root / "Books/Book.epub").unlink()
        absent = reports()
        record.write_bytes(retained)
        assert reports() == live, "Durable title and author missing after removal and cache purge"
        record.write_bytes(retained[:1500])
        assert reports() == absent, "Torn title did not fall back to unavailable"
        record.unlink()
        for path in sources:
            (world / path.name).rename(path)
            result = reports()
            if path.name == "Meta":
                cached = result
                assert all(len(set(states)) == 3 for states in zip(live, cached, absent)), (
                    "Expected live, cached and unknown labels in both reports")
            assert result == cached, f"Failed to recover the same title from {path.name}"
            path.rename(world / path.name)

        # A damaged primary must not hide independent evidence.
        (world / "Meta").rename(cache / "Meta")
        semantic, = (cache / "Meta").glob("*.NSM")
        semantic.write_bytes(semantic.read_bytes()[:-1])
        for path in sources[1:]:
            (world / path.name).rename(path)
            assert reports() == cached, f"Torn Meta hid {path.name}"
            if path.is_dir():
                record, = path.glob("*.IDX")
            else:
                record = path
            record.write_bytes(record.read_bytes()[:-1])
            assert reports() == absent, f"Accepted a torn {path.name}"
            path.rename(world / path.name)

        # A real v0.14.1 record, including its old route, with no EPUB or selection dependency.
        meta = cache / "Meta"
        with zipfile.ZipFile(ROOT / "tests/fixtures/v0.14.1-home.zip") as archive:
            name, = (n for n in archive.namelist() if n.endswith(".ntsm"))
            legacy = meta / Path(name).name
            data = bytearray(archive.read(name))
        legacy.write_bytes(data)
        assert reports() == cached, "Missing legacy semantic title"
        backup = legacy.rename(legacy.with_suffix(".ntsm.bak"))
        assert reports() == cached, "Missing legacy backup title"
        data[47] ^= 1
        data[-12:-8] = zlib.crc32(data[:-12]).to_bytes(4, "little")
        backup.write_bytes(data)
        assert reports() == absent, "Accepted a foreign digest with a valid CRC"


def transferred_title(firmware):
    with host_common.native_fixture_root() as world:
        preview.first_boots(firmware, world, [preview.QUICK_START["portrait"]])
        root = world / "card/Newt"
        book = root / "Books/Volume.epub"
        book.parent.mkdir(parents=True, exist_ok=True)
        preview.epub(book, "Across the Water", "transfer")
        with zipfile.ZipFile(book, "a") as archive:
            for i in range(8):
                archive.writestr(f"extra{i}.bin", bytes(1024 * 1024))
        (world / "pcf8563.bin").write_bytes(pcf8563(2026, 4, 11, 10, 30))
        rust_preview.run(firmware, world, [preview.CONFIRM, preview.CONFIRM, preview.WAIT_MINUTE,
                                          preview.DOWN, preview.WAIT_MINUTE, preview.BACK])
        taps = [*STATS, (412, 180), (356, 706), (280, 582), (4, 430)]
        # A legacy transfer has no side record to bypass the large EPUB search.
        for record in (root / "Stats").glob("st*.nrs"):
            record.unlink()
        reference, _ = taps_only(firmware, world, taps)
        (root / "Cache").rename(world / "source-cache")
        moved = book.rename(book.with_name("Renamed.epub"))
        transferred, _ = taps_only(firmware, world, taps)
        assert transferred[-1] == reference[-1], "Lost an unhinted EPUB above the shortlist budget"
        moved.unlink()
        removed, _ = taps_only(firmware, world, taps)
        assert removed[-1] != reference[-1], "No live title in transfer reference"


def clear_history(firmware):
    with host_common.native_fixture_root() as world:
        seed(firmware, world, "portrait", interrupt_label=True)
        root = world / "card/Newt"
        # Removing Stats is the card's history reset. Include misrouted
        # files in the search so an accidental move to State fails here.
        assert any(root.rglob("st*.nrs")), "Missing history title before clear"
        shutil.rmtree(root / "Stats")
        assert not list(root.rglob("st*.nrs*")), "Clearing history left private titles behind"
        assert list((root / "State").glob("nb*.nrs")), "Clearing history removed progress"


CONTROL_PARTS = ("1/2", "2/2")
PART1_STATS_COUNT = 11

REMOUNT_SWAP = (
    "home_startup/statistics.rs",
    "let mut stats = StatsStore::new(store);",
    "let mount = mount + u16::from(visit.view == HistoryView::TimeOfDay);\n"
    "    let mut stats = StatsStore::new(store);",
)

STATS_CONTROLS = (
        ("skip durable titles", ("reader_book_titles.rs", "if titles.missing(i) {",
                                "if queue.pending() && titles.missing(i) {"),
         "titles", "Durable title and author missing"),
        ("skip cached titles", ("reader_book_titles.rs", "    titles.cached_titles();",
                                "    if queue.pending() { titles.cached_titles(); }"),
         "titles", "Expected live, cached and unknown labels"),
        ("skip larger transfers", ("reader_book_titles.rs", "    if !titles.complete() {",
                                   "    if titles.complete() {"),
         "transferred", "Lost an unhinted EPUB"),
        ("book lookup write", ("home_startup/statistics.rs",
                                "if visit.counting() {",
                                'if visit.counting() {\n'
                                '            use newt_core::durable::{Backend, StorageOpen, commit_bytes};\n'
                                '            let mut probe = crate::nvs::NvsBlobBackend::new(&mut self.nvs);\n'
                                '            if probe.begin("newt_probe", false) == StorageOpen::Opened {\n'
                                '                let _ = commit_bytes(&mut probe, "k", b"x", &mut [0u8; 1]);\n'
                                '                probe.end();\n'
                                '            }'),
         "books", "Book lookup wrote to SD or NVS"),
        ("insights credit", ("app_runtime/paint.rs",
                             "                self.rest.visit.with_history(|history| {\n"
                             "                    newt_device_ui::render_stats_to(history, &bar, frame, stats, targets);\n"
                             "                });",
                             "                let mut f = frame;\n"
                             "                self.rest.visit.with_history(|history| {\n"
                             "                    newt_device_ui::render_stats_to(history, &bar, f.as_deref_mut(), stats, targets);\n"
                             "                    if history.view == newt_core::reading_history::HistoryView::Activity {\n"
                             "                        if let Some(buf) = f.as_deref_mut() { buf[644 * 69..662 * 69].fill(0); }\n"
                             "                    }\n"
                             "                });"),
         "insights", "Insights credit missing on Activity"),
        ("insights paging", ("app_runtime/touch_selection.rs",
                             "return ui.visit.with_history(|h| h.select_tap(index, days));",
                             "if newt_core::reading_history::HistoryTap::from_index(index) == Some(newt_core::reading_history::HistoryTap::Earlier) { return false; }\n            return ui.visit.with_history(|h| h.select_tap(index, days));"),
         "insights", "Activity Earlier/Later paging failed"),
        ("insights tab", ("app_runtime/touch_selection.rs",
                          "return ui.visit.with_history(|h| h.select_tap(index, days));",
                          "if newt_core::reading_history::HistoryTap::from_index(index) == Some(newt_core::reading_history::HistoryTap::Tab(newt_core::reading_history::HistoryTab::Insights)) { return false; }\n            return ui.visit.with_history(|h| h.select_tap(index, days));"),
         "insights", "Insights tab did not open Activity"),
        ("insights SD write", ("home_startup/statistics.rs",
                               "let future = &mut activity.future_activity_seen;",
                               'let future = &mut activity.future_activity_seen;\n'
                               '                if store.begin("newt_stats_sk", false) == newt_core::durable::StorageOpen::Opened {\n'
                               '                    let _ = newt_core::durable::commit_bytes(store, "slot0", b"x", &mut [0u8; 1]);\n'
                               '                    store.end();\n'
                               '                }'),
         "insights", "Insights wrote to SD or NVS"),
        ("insights NVS write", ("home_startup/statistics.rs",
                                "if visit.counting() {",
                                'if visit.view == HistoryView::Activity {\n'
                                '            use newt_core::durable::{Backend, StorageOpen, commit_bytes};\n'
                                '            let mut probe = crate::nvs::NvsBlobBackend::new(&mut self.nvs);\n'
                                '            if probe.begin("newt_probe", false) == StorageOpen::Opened {\n'
                                '                let _ = commit_bytes(&mut probe, "k", b"x", &mut [0u8; 1]);\n'
                                '                probe.end();\n'
                                '            }\n'
                                '        }\n'
                                '        if visit.counting() {'),
         "insights", "Insights wrote to SD or NVS"),
        ("compare tab", ("app_runtime/touch_selection.rs",
                         "return ui.visit.with_history(|h| h.select_tap(index, days));",
                         "if newt_core::reading_history::HistoryTap::from_index(index) == Some(newt_core::reading_history::HistoryTap::View(newt_core::reading_history::HistoryView::Compare)) { return false; }\n            return ui.visit.with_history(|h| h.select_tap(index, days));"),
         "habits", "Compare did not open from Habits"),
        ("habits SD write", ("home_startup/statistics.rs",
                             "settle_insights(visit, prior_future, habits.accounting, future, &mut habits.insights);",
                             'settle_insights(visit, prior_future, habits.accounting, future, &mut habits.insights);\n'
                             '                    if store.begin("newt_stats_sk", false) == newt_core::durable::StorageOpen::Opened {\n'
                             '                        let _ = newt_core::durable::commit_bytes(store, "slot0", b"x", &mut [0u8; 1]);\n'
                             '                        store.end();\n'
                             '                    }'),
         "habits", "Insights wrote to SD or NVS"),
        ("retrospectives tab", ("app_runtime/touch_selection.rs",
                                  "return ui.visit.with_history(|h| h.select_tap(index, days));",
                                  "if newt_core::reading_history::HistoryTap::from_index(index) == Some(newt_core::reading_history::HistoryTap::Tab(newt_core::reading_history::HistoryTab::Retrospectives)) { return false; }\n            return ui.visit.with_history(|h| h.select_tap(index, days));"),
         "retrospectives", "Retrospectives did not open Monthly"),
        ("retrospectives SD write", ("home_startup/statistics.rs",
                                     "review.future_activity_seen |= prior_future;",
                                     'review.future_activity_seen |= prior_future;\n'
                                     '                    if store.begin("newt_stats_sk", false) == newt_core::durable::StorageOpen::Opened {\n'
                                     '                        let _ = newt_core::durable::commit_bytes(store, "slot0", b"x", &mut [0u8; 1]);\n'
                                     '                        store.end();\n'
                                     '                    }'),
         "retrospectives", "Retrospectives wrote to SD or NVS"),
        ("calendar toggle", ("home_startup/statistics.rs",
                             "calendar.future_activity_seen |= prior_future;",
                             "calendar.future_activity_seen |= prior_future; calendar.partial = true;"),
         "calendar", "Year in rings toggle failed"),
        ("calendar SD write", ("home_startup/statistics.rs",
                          "calendar.future_activity_seen |= prior_future;",
                          'calendar.future_activity_seen |= prior_future;\n'
                          '                if store.begin("newt_stats_sk", false) == newt_core::durable::StorageOpen::Opened {\n'
                          '                    let _ = newt_core::durable::commit_bytes(store, "slot0", b"x", &mut [0u8; 1]);\n'
                          '                    store.end();\n'
                          '                }'),
         "calendar", "Calendar wrote to SD or NVS"),
        ("rings NVS write", ("home_startup/statistics.rs",
                          "if visit.counting() {",
                          'if visit.rings() {\n'
                          '            use newt_core::durable::{Backend, StorageOpen, commit_bytes};\n'
                          '            let mut probe = crate::nvs::NvsBlobBackend::new(&mut self.nvs);\n'
                          '            if probe.begin("newt_probe", false) == StorageOpen::Opened {\n'
                          '                let _ = commit_bytes(&mut probe, "k", b"x", &mut [0u8; 1]);\n'
                          '                probe.end();\n'
                          '            }\n'
                          '        }\n'
                          '        if visit.counting() {'),
         "calendar", "Calendar wrote to SD or NVS"),
        ("system tabs", ("app_runtime/touch_selection.rs",
                         "return ui.visit.with_history(|h| h.select_tap(index, days));", "return false;"),
         "system", "tabs did not open"),
        ("book Earlier", ("reader_statistics_panel.rs",
                          "ui.stats_earlier = view.as_ref().is_some_and(|v| v.earlier);", "ui.stats_earlier = false;"),
         "book", "Earlier did not reach"),
        ("mount change", ("home_startup/statistics.rs", "saved.mount != mount", "false"),
         "remount", "reused after remount"),
        ("owed sync", ("home_startup/statistics.rs", "if self.facts.barrier_owed()", "if false"),
         "barrier", "read through failed sync"),
        ("lost count", ("app_runtime/history_cache.rs",
                        "if matches!(self.0.as_deref(), Some(Source::Dated(_))) { self.0 = None; }",
                        "self.0 = None;"), "first", "repeated first-use count"),
        ("first visit", ("reader_image_work.rs", "return home.count_history(ui.home_refresh, events.queue);",
                         "return false;"), "first", "first visit stuck counting"),
        ("revision change", ("home_startup/statistics.rs",
                             "if !same_rev || !matches!(cache,", "if !matches!(cache,"),
         "lifetime", "stale archive"),
        ("cached errors", ("app_runtime/history_cache.rs",
                           "return Some(*status)", "return Some(ArchiveStatus::Absent)"),
         "lifetime", "cached unsupported changed the summary"),
        ("archive reuse", ("app_runtime/history_cache.rs",
                           "slots[index].read(month, out)", "None::<ArchiveStatus>"),
         "calendar", "expected one attempt per month"),
        ("Periods scan", ("home_startup/statistics.rs",
                          "let mut graph = query_history_periods(\n                ledger, clock, load, &periods, ink_seconds, cross_ref, import_status, total,\n            );",
                          "let _ = query_history_overview(ledger, clock, |m, out| ArchiveStatus::from(stats.load_month(m, out)), cross_ref, import_status, false);\n"
                          "            let mut graph = query_history_periods(ledger, clock, |m, out| ArchiveStatus::from(stats.load_month(m, out)), &periods, ink_seconds, cross_ref, import_status, total);"),
         "system", "expected one January open, got 3"),
        ("absent archive becomes zero", ("app_runtime/history_cache.rs",
                          "let status = ArchiveStatus::from(stats.load_month(month, out));",
                          "let status = match stats.load_month(month, out) {\n"
                          "        newt_core::reading_stats_store::StatsLoad::Absent => { *out = newt_core::reading_stats::empty_stats_month(month); ArchiveStatus::Loaded }\n"
                          "        other => ArchiveStatus::from(other),\n"
                          "    };"),
         "system", "absent March archive rendered identically to verified zero"),
        ("zero writes (Days)", ("home_startup/statistics.rs",
                          "let (mut days, oldest, anchor_end) = query_history_days(ledger, &query, load);",
                          "let (mut days, oldest, anchor_end) = query_history_days(ledger, &query, load);\n"
                          "            if store.begin(\"newt_stats_sk\", false) == newt_core::durable::StorageOpen::Opened {\n"
                          "                let mut rb = [0u8; 1];\n"
                          "                let _ = newt_core::durable::commit_bytes(store, \"slot0\", b\"x\", &mut rb);\n"
                          "                store.end();\n"
                          "            }"),
         "system", "Reading history Days wrote to SD"),
        ("zero NVS writes", ("home_startup/statistics.rs",
                          "if visit.counting() {",
                          "let mut nvs_b = crate::nvs::NvsBlobBackend::new(&mut self.nvs);\n"
                          "        if newt_core::durable::Backend::begin(&mut nvs_b, \"newt_probe\", false) == newt_core::durable::StorageOpen::Opened {\n"
                          "            let mut rb = [0u8; 1];\n"
                          "            let _ = newt_core::durable::commit_bytes(&mut nvs_b, \"k\", b\"x\", &mut rb);\n"
                          "            newt_core::durable::Backend::end(&mut nvs_b);\n"
                          "        }\n"
                          "        if visit.counting() {"),
         "system", "Reading history mutated NVS"),
)


def control_selection(part=None):
    if part is None:
        return True, tuple(name for name, *_ in STATS_CONTROLS)
    if part == "1/2":
        return True, tuple(name for name, *_ in STATS_CONTROLS[:PART1_STATS_COUNT])
    if part == "2/2":
        return False, tuple(name for name, *_ in STATS_CONTROLS[PART1_STATS_COUNT:])
    raise ValueError(f"unknown control part: {part!r}")


def run_controls(include_prefix, selected_names):
    if include_prefix:
        stats_content_id.controls()
        misplaced = rust_preview.control([], a4=True, optimize=False, dependencies=[
            ("native-storage/src/reading_state.rs", "self.stats = stats_namespace(name);",
             'self.stats = stats_namespace(name) && !name.starts_with("st");')])
        try:
            clear_history(misplaced)
        except AssertionError as error:
            assert "Clearing history left private titles behind" in str(error), error
        else:
            raise AssertionError("misrouted history title control survived")
        print("PASS A4 Statistics negative control: title outside Stats", flush=True)
        # The preview board cannot swap cards mid-visit. Change the generation
        # seen on the second view without changing a single ledger byte.
        remount(rust_preview.control([REMOUNT_SWAP], a4=True, optimize=False))
    wanted = set(selected_names)
    for name, edit, journey, message in STATS_CONTROLS:
        if name not in wanted:
            continue
        edits = [REMOUNT_SWAP, edit] if journey == "remount" else [edit]
        broken = rust_preview.control(edits, a4=True, optimize=False)
        try:
            if journey == "first":
                first_visit(broken)
            elif journey == "barrier":
                failed_sync(broken)
            elif journey == "remount":
                remount(broken)
            elif journey == "lifetime":
                archive_lifetime(broken)
            elif journey == "titles":
                historical_titles(broken)
            elif journey == "transferred":
                transferred_title(broken)
            elif journey == "books":
                book_context(broken)
            elif journey == "retrospectives":
                retrospectives(broken)
            elif journey == "calendar":
                calendar_views(broken)
            elif journey == "insights":
                insights_activity(broken)
            elif journey == "habits":
                insights_habits_compare(broken)
            else:
                check(broken, journey == "book")
        except AssertionError as error:
            assert message in str(error), (name, error)
        else:
            raise AssertionError(f"{name} control survived")
        print(f"PASS A4 Statistics negative control: {name}", flush=True)


def controls(part=None):
    include_prefix, selected = control_selection(part)
    run_controls(include_prefix, selected)


def run_cases():
    firmware = rust_preview.build(a4=True)
    check(firmware, False, "landscape-ccw")
    print("PASS portrait system Reading history and archive reads", flush=True)
    first_visit(firmware)
    failed_sync(firmware)
    archive_lifetime(firmware)
    print("PASS A4 archive status, visit and revision boundaries", flush=True)
    calendar_views(firmware)
    print("PASS A4 calendar navigation, bounded archive reads and no writes", flush=True)
    insights_activity(firmware)
    print("PASS A4 Insights Activity navigation, credit, paging and zero writes", flush=True)
    retrospectives(firmware)
    print("PASS A4 Retrospectives navigation, paging and zero writes", flush=True)
    book_context(firmware)
    print("PASS A4 By book request, cancel, short loan and zero writes", flush=True)
    short_read_title(firmware)
    stats_content_id.compatible_copies(firmware)
    stats_content_id.backfill(firmware)
    print("PASS Model 2 compatible copies, incomplete chapters and cold backfill", flush=True)
    historical_titles(firmware)
    clear_history(firmware)
    transferred_title(firmware)
    print("PASS Monthly and By book metadata recovery and transfer", flush=True)
    insights_habits_compare(firmware)
    print("PASS A4 Insights Habits and Compare navigation, paging and zero writes", flush=True)
    for orientation in preview.QUICK_START:
        check(firmware, True, orientation)
        print(f"PASS book Statistics in {orientation}", flush=True)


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
    if args.negative_controls or args.controls_only:
        controls(args.part[0] if args.part else None)


if __name__ == "__main__":
    main()
