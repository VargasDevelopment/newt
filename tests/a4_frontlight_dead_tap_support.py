"""A4 Frontlight drawer dead-tap and transition safety suite for a4_frontlight_drawer_test."""
from pathlib import Path
import re
import shutil
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / "tools"), str(ROOT / "tests")]
import host_common
import preview_driver
import rust_preview
from a4_frontlight_restore_test import nwtl
from a4_stats_touch_test import seed as seed_stats
from a4_touch_journey_test import SETTINGS_Y, panel_tap

LIFT = (65535, 0, 0)
INERT = (4, 430)
BOOKS, STATS, SETTINGS = (112, 658), (276, 658), (440, 658)
COVER, PAGE_NEXT = (390, 250), (440, 400)
SHELF_BOOK = (390, 250)
SLEEP_SCREEN_ROW = (87, SETTINGS_Y["SleepScreen"])
APPS_ROW = (87, SETTINGS_Y["Apps"])
TIME_OF_DAY = (276, 508)
DRAWER, TOGGLE, CROSS, OUTSIDE = (276, 11), (192, 58), (492, 56), (276, 400)
DIMMER, BRIGHTER, WARM_HIGH, RETRY = (240, 120), (330, 120), (350, 184), (442, 257)


def ltap(orientation, x, y):
    return (551 - y, x) if orientation == "landscape-ccw" else (y, 767 - x)


def write_light(world, state):
    folder = world / "nvs/newt_light"
    folder.mkdir(parents=True, exist_ok=True)
    (folder / "slot0").write_bytes(nwtl(*state))


def world_maker(*, on=None, book=False, stats=False, orientation=None, faults=None):
    def prepare(firmware, world):
        if stats:
            seed_stats(firmware, world, "portrait")
        else:
            if book:
                shelf = world / "card/Newt/Books"
                shelf.mkdir(parents=True, exist_ok=True)
                shutil.copyfile(preview_driver.SAMPLE, shelf / "Lantern.epub")
            preview_driver.write_conf(world, {"a4.frontlight": "present"})
            setup = preview_driver.QUICK_START[orientation] if orientation else preview_driver.SKIP_QUICK_START
            rust_preview.run(firmware, world, setup)
        if on:
            write_light(world, on)
        return dict(faults or {})
    return prepare


def play(firmware, prepare, steps, **conf):
    with host_common.native_fixture_root() as world:
        faults = prepare(firmware, world) or {}
        preview_driver.fresh(world)
        (world / "fixture.conf").unlink(missing_ok=True)
        preview_driver.write_conf(world, {"work.trace": 1, "a4.frontlight": "present", **faults, **conf})
        samples = [step for step in steps if isinstance(step, tuple)] + [panel_tap(*INERT)]
        keys, index = [], 10
        for step in steps:
            keys.append(index if isinstance(step, tuple) else step)
            index += isinstance(step, tuple)
        (world / "touch.txt").write_text("".join(f"{x} {y} {ms}\n" for x, y, ms in samples))
        _, serial = rust_preview.run(firmware, world, [*keys, index])
        refreshes = {int(step): int(count) for step, count in
                     re.findall(r"Preview work: step=(\d+) .* refreshes=(\d+)", serial)}
        return (world / f"before-touch-{len(keys) + 1}.bin").read_bytes(), refreshes


def raw(steps):
    return [panel_tap(*step) if isinstance(step, tuple) else step for step in steps]


def variants(firmware, prepare, steps, press):
    plain, refreshes = play(firmware, prepare, raw(steps))
    without, _ = play(firmware, prepare, raw([*steps[:press], *steps[press + 1:]]))
    assert plain != without, f"step {press + 1} does nothing even after the refresh"
    assert refreshes[press] > 0, f"step {press} did not repaint"
    tapped = raw(steps)
    during = 1 + sum(refreshes[step] for step in range(press))
    held = [*tapped[:press], (*tapped[press][:2], 0), LIFT, *tapped[press + 1:]]
    runs = {
        "queued": play(firmware, prepare, tapped, **{"touch.queue": press})[0],
        "during": play(firmware, prepare, tapped, **{"refresh.touch": during})[0],
        "straddling": play(firmware, prepare, held, **{"refresh.touch": during,
                           "script.next-press-after": press + 1, "script.next-press-ms": 40})[0],
    }
    return plain, without, runs


def check_lands(firmware, cases):
    for name, prepare, steps, press in cases:
        plain, _, runs = variants(firmware, prepare, steps, press)
        for kind, frame in runs.items():
            assert frame == plain, f"{name}: a tap {kind} the refresh was dropped"
        print(f"PASS A4 Frontlight dead-tap {name} (queued, during, straddling land)", flush=True)


def check_rejected(firmware, cases):
    for name, prepare, steps, press in cases:
        _, without, runs = variants(firmware, prepare, steps, press)
        for kind, frame in runs.items():
            assert frame == without, f"{name}: a stale tap {kind} the refresh reached the new surface"
        print(f"PASS A4 Frontlight transition {name} (queued, during, straddling rejected)", flush=True)


OFF_HOME = world_maker()
ON_HOME = world_maker(on=(1, 60, 40))
ON_GRAY_HOME = world_maker(on=(1, 60, 40), faults={"gray.direct": 1})
OFF_BOOK = world_maker(book=True)
ON_BOOK = world_maker(on=(1, 60, 40), book=True)
ON_BOOK_CCW = world_maker(on=(1, 60, 40), book=True, orientation="landscape-ccw")
OFF_STATS = world_maker(stats=True)
ON_STATS = world_maker(on=(1, 60, 40), stats=True)
REFUSE_OFF = world_maker(faults={"store.refuse": "nvs-set:newt_light$", "store.refuse.once": 1})
REFUSE_ON = world_maker(on=(1, 60, 40), faults={"store.refuse": "nvs-set:newt_light$", "store.refuse.once": 1})

LAND_CASES = (
    # Home (monochrome + gray): toggle cycles, close, outside, sliders
    ("Home toggle Off->On -> toggle", OFF_HOME, [DRAWER, TOGGLE, TOGGLE], 2),
    ("Home toggle On->Off -> toggle", ON_HOME, [DRAWER, TOGGLE, TOGGLE], 2),
    ("Home toggle On->Off -> cross", ON_HOME, [DRAWER, TOGGLE, CROSS], 2),
    ("Home toggle On->Off -> outside", ON_HOME, [DRAWER, TOGGLE, OUTSIDE], 2),
    ("Home gray brightness -> warmth", ON_GRAY_HOME, [DRAWER, DIMMER, WARM_HIGH], 2),
    ("Home gray toggle On->Off -> cross", ON_GRAY_HOME, [DRAWER, TOGGLE, CROSS], 2),
    # Reading (portrait + landscape): Surface::Page host
    ("Reading brightness -> brightness", ON_BOOK, [BOOKS, COVER, DRAWER, DIMMER, BRIGHTER], 4),
    ("Reading toggle Off->On -> toggle", OFF_BOOK, [BOOKS, COVER, DRAWER, TOGGLE, TOGGLE], 4),
    ("Reading CCW toggle On->Off -> cross", ON_BOOK_CCW,
     [BOOKS, COVER, ltap("landscape-ccw", 384, 11), ltap("landscape-ccw", 224, 56), ltap("landscape-ccw", 692, 56)], 4),
    # Books (Surface::Shelf), Settings (Device), Stats, Pocket Pause (TinyApp)
    ("Books toggle On->Off -> cross", ON_BOOK, [BOOKS, DRAWER, TOGGLE, CROSS], 3),
    ("Settings toggle Off->On -> toggle", OFF_HOME, [SETTINGS, DRAWER, TOGGLE, TOGGLE], 3),
    ("Stats toggle On->Off -> cross", ON_STATS, [STATS, DRAWER, TOGGLE, CROSS], 3),
    ("Pocket Pause toggle On->Off -> cross", ON_HOME, [SETTINGS, APPS_ROW, DRAWER, TOGGLE, CROSS], 4),
    # Retry transitions: stable controls stay live when banner appears or clears
    ("Retry banner appears -> cross", REFUSE_OFF, [DRAWER, TOGGLE, CROSS], 2),
    ("Retry clears (ON) -> brightness", REFUSE_ON, [DRAWER, DIMMER, RETRY, BRIGHTER], 3),
    ("Retry clears -> cross", REFUSE_OFF, [DRAWER, TOGGLE, RETRY, CROSS], 3),
)

REJECT_CASES = (
    # Open transitions (closed -> open) reject pre-open contacts everywhere
    ("Home open -> toggle", OFF_HOME, [DRAWER, TOGGLE], 1),
    ("Reading open -> toggle", OFF_BOOK, [BOOKS, COVER, DRAWER, TOGGLE], 3),
    ("Books open -> toggle", OFF_BOOK, [BOOKS, DRAWER, TOGGLE], 2),
    ("Settings open -> toggle", OFF_HOME, [SETTINGS, DRAWER, TOGGLE], 2),
    ("Stats open -> toggle", OFF_STATS, [STATS, DRAWER, TOGGLE], 2),
    # Close transitions (open -> closed) reject pre-close contacts (no leak onto host screen)
    ("Home close -> Settings", ON_HOME, [DRAWER, CROSS, SETTINGS], 2),
    ("Reading close -> page next", ON_BOOK, [BOOKS, COVER, DRAWER, CROSS, PAGE_NEXT], 4),
    ("Books close -> open book", ON_BOOK, [BOOKS, DRAWER, CROSS, SHELF_BOOK], 3),
    ("Settings close -> Sleep screen", ON_HOME, [SETTINGS, DRAWER, CROSS, SLEEP_SCREEN_ROW], 3),
    ("Stats close -> Time of day", ON_STATS, [STATS, DRAWER, CROSS, TIME_OF_DAY], 3),
    # In-drawer changed controls still reject contacts started before the new frame completed
    ("Toggle Off->On -> newly live slider", OFF_HOME, [DRAWER, TOGGLE, BRIGHTER], 2),
    ("Retry banner appears -> newly live retry", REFUSE_OFF, [DRAWER, TOGGLE, RETRY], 2),
    # Retrying clears the banner: a stale tap on the old retry spot must not dismiss the drawer
    ("Retry clears -> disappearing retry spot", REFUSE_OFF, [DRAWER, TOGGLE, RETRY, RETRY], 3),
)


def pick(cases, *names):
    selected = tuple(entry for entry in cases if entry[0] in names)
    assert len(selected) == len(names), (names, [entry[0] for entry in selected])
    return selected


def run_controls():
    mutations = (
        ("stay-open guard", "app_runtime/run_loop.rs",
         "let drawer_stayed_open = matches!((shown_page, page), (Some(Page::Drawer(_)), Some(Page::Drawer(_))));",
         "let drawer_stayed_open = false;",
         check_lands, pick(LAND_CASES, "Home toggle On->Off -> cross", "Reading toggle Off->On -> toggle"),
         "was dropped"),
        ("drawer repaint hold", "app_runtime/frontlight.rs",
         "touch.resolve(event);\n                            touch.hold();",
         "touch.resolve(event);",
         check_lands, pick(LAND_CASES, "Reading brightness -> brightness"),
         "was dropped"),
        ("open/close transition guard", "app_runtime/run_loop.rs",
         "let drawer_stayed_open = matches!((shown_page, page), (Some(Page::Drawer(_)), Some(Page::Drawer(_))));",
         "let drawer_stayed_open = matches!(shown_page, Some(Page::Drawer(_))) || matches!(page, Some(Page::Drawer(_)));",
         check_rejected, pick(REJECT_CASES, "Home open -> toggle", "Home close -> Settings",
                              "Settings close -> Sleep screen"),
         "reached the new surface"),
        ("retry band guard", "app_runtime/frontlight.rs",
         "self.pending.is_some_and(|p| p.retry_changed)",
         "false",
         check_rejected, pick(REJECT_CASES, "Retry banner appears -> newly live retry",
                              "Retry clears -> disappearing retry spot"),
         "reached the new surface"),
        ("newly-live slider guard", "app_runtime/frontlight.rs",
         "self.pending.is_none_or(|p| p.sliders_live)",
         "true",
         check_rejected, pick(REJECT_CASES, "Toggle Off->On -> newly live slider"),
         "reached the new surface"),
    )
    for name, file, old, new, runner, cases, expected in mutations:
        try:
            firmware = rust_preview.control([(file, old, new)], optimize=False, a4=True)
        except subprocess.CalledProcessError as error:
            raise AssertionError(f"{name} mutation could not build:\n{error.stderr}") from None
        for entry in cases:
            try:
                runner(firmware, (entry,))
            except AssertionError as error:
                assert expected in str(error), (name, entry[0], str(error))
            else:
                raise AssertionError(f"{name} mutation survived on {entry[0]}")
        print(f"PASS Frontlight dead-tap negative control {name}", flush=True)


def run_suite(firmware, *, with_controls=False):
    check_lands(firmware, LAND_CASES)
    check_rejected(firmware, REJECT_CASES)
    if with_controls:
        run_controls()
