"""Play queued, during-refresh and straddling taps against the A4 preview."""
import re

import host_common
import preview_driver
import rust_preview
from a4_stats_touch_test import seed
from a4_touch_journey_test import panel_tap

LIFT = (65535, 0, 0)
INERT = (4, 430)
BOOKS, STATS, SETTINGS = (112, 658), (276, 658), (440, 658)
COVER, MENU = (390, 250), (280, 400)
EARLIER = (70, 706)
DRAWER = (276, 11)


def stats_world(firmware, world):
    seed(firmware, world, "portrait")


def play(firmware, prepare, steps, **conf):
    """Play `steps` (physical keys, or raw panel samples) in one boot of a
    fresh world. Returns the frame they leave and each step's refresh count."""
    with host_common.native_fixture_root() as world:
        faults = prepare(firmware, world) or {}
        preview_driver.fresh(world)
        (world / "fixture.conf").unlink(missing_ok=True)
        preview_driver.write_conf(world, {"work.trace": 1, "a4.frontlight": "present", **faults, **conf})
        # A trailing inert contact logs the last real step's refreshes and
        # shoots the frame the steps left; it may itself dismiss an overlay.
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


def variants(firmware, prepare, steps, press, repaints):
    """The run with step `press + 1` queued behind a tap at step `press` and,
    if that press repaints, made during its refresh, or pressed then and lifted
    after. Also the last frames with that tap made after the refresh, and
    without it."""
    plain, refreshes = play(firmware, prepare, raw(steps))
    without, _ = play(firmware, prepare, raw([*steps[:press], *steps[press + 1:]]))
    assert plain != without, f"step {press + 1} does nothing even after the refresh"
    assert bool(refreshes[press]) == repaints, f"step {press} {'did not repaint' if repaints else 'repainted'}"
    tapped = raw(steps)
    # Only a touch step can have another queued behind it.
    runs = {"queued": play(firmware, prepare, tapped, **{"touch.queue": press})} \
        if isinstance(steps[press - 1], tuple) else {}
    if repaints:
        # Step 0 is boot; the panel numbers refreshes from 1.
        during = 1 + sum(refreshes[step] for step in range(press))
        held = [*tapped[:press], (*tapped[press][:2], 0), LIFT, *tapped[press + 1:]]
        runs["during"] = play(firmware, prepare, tapped, **{"refresh.touch": during})
        # A lift after the usual 4 s settle would be a long press, not a tap.
        runs["straddling"] = play(firmware, prepare, held, **{"refresh.touch": during,
                                  "script.next-press-after": press + 1, "script.next-press-ms": 40})
    return plain, without, {name: frame for name, (frame, _) in runs.items()}


def lands(firmware, name, prepare, steps, press, repaints):
    """A tap on an unchanged target still lands after the repaint."""
    plain, _, runs = variants(firmware, prepare, steps, press, repaints)
    for kind, frame in runs.items():
        assert frame == plain, f"{name}: a tap {kind} the refresh was dropped"
    print(f"PASS A4 {name}: a tap {', '.join(runs)} lands")


def rejected(firmware, name, prepare, steps, press, repaints):
    """A tap on a replaced target does nothing after the repaint."""
    _, without, runs = variants(firmware, prepare, steps, press, repaints)
    for kind, frame in runs.items():
        assert frame == without, f"{name}: a stale tap {kind} the refresh reached the new page"
    print(f"PASS A4 {name}: a tap {', '.join(runs)} aimed at the replaced page is rejected")


def check(firmware, cases, outcome, repaints=True):
    for name, prepare, steps, press in cases:
        outcome(firmware, name, prepare, steps, press, repaints)


def expect_failure(name, run, expected):
    try:
        run()
    except AssertionError as error:
        assert expected in str(error), (name, error)
    else:
        raise AssertionError(f"{name} negative control survived")
    print(f"PASS A4 negative control: {name}")


def case(cases, name):
    return tuple(entry for entry in cases if entry[0] == name)
