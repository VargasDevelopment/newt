#!/usr/bin/env python3
"""Unlock A4's hidden Developer page by touch and side keys, switch Test builds
on with a tap and keep the choice over a cold boot."""
from pathlib import Path
import argparse
import sys

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
sys.path.insert(0, str(ROOT / "tests"))
import host_common
import preview_driver
import rust_preview
from a4_confirm_row_test import INERT, keys_and_taps, screen
from a4_touch_journey_test import SETTINGS_Y

# Home's Settings tile, Settings' About row, then five taps on About's Version
# row open the first Newt. Its unlock is Previous, Next, Previous, Next on the
# side keys: that page has no touch targets for them.
VERSION = (87, 276)
UNLOCK_TAPS = ((440, 658), (87, SETTINGS_Y["About"]), *(VERSION,) * 5)
UNLOCK = [*range(10, 10 + len(UNLOCK_TAPS)), 4, 5, 4, 5]
TEST_BUILDS = (87, 180)
# Test builds' value at the right of its row, as byte columns of the 69-byte rows.
VALUE_COLUMNS, VALUE_ROWS = range(50, 65), range(152, 208)
HEADER = b"P4\n552 768\n"


def developer_after_cold_boot(firmware, switch):
    """The Developer page unlocked again after a cold boot; Test builds was switched first, or not."""
    with host_common.native_fixture_root() as world:
        rust_preview.run(firmware, world, preview_driver.SKIP_QUICK_START)
        # No Confirm key is pressed: only the tap can switch Test builds.
        taps = (*UNLOCK_TAPS, *((TEST_BUILDS,) if switch else ()), INERT)
        keys_and_taps(firmware, world, [*UNLOCK, *range(10 + len(UNLOCK_TAPS), 10 + len(taps))], taps)
        keys_and_taps(firmware, world, [*UNLOCK, 10 + len(UNLOCK_TAPS)], (*UNLOCK_TAPS, INERT))
        assert screen(world) == "2", "the cold boot's unlock did not reach Settings"
        frame = (world / "frame.pbm").read_bytes()
        assert frame.startswith(HEADER) and len(frame) == len(HEADER) + 69 * 768
        return frame[len(HEADER):]


def value_left(frame):
    """The leftmost pixel of Test builds' right-aligned value, which focus draws light on dark."""
    def ink(x, y):
        return bool(frame[y * 69 + x // 8] & (0x80 >> x % 8))
    xs = range(VALUE_COLUMNS.start * 8, VALUE_COLUMNS.stop * 8)
    background = ink(xs.start, VALUE_ROWS.start)
    return min(x for y in VALUE_ROWS for x in xs if ink(x, y) != background)


def test_builds_survive(firmware):
    # The unswitched world is the matched control: the same page, Test builds Off.
    on = developer_after_cold_boot(firmware, switch=True)
    off = developer_after_cold_boot(firmware, switch=False)
    changed = [divmod(offset, 69) for offset in range(len(on)) if on[offset] != off[offset]]
    assert changed, "Test builds did not survive a cold boot"
    assert all(row in VALUE_ROWS and column in VALUE_COLUMNS for row, column in changed), \
        "the Developer page changed outside Test builds' value"
    # In the pinned face "On" is narrower than "Off", so the switched value starts further right.
    assert value_left(on) > value_left(off), "Test builds did not switch On"
    print("PASS A4 touch unlocks Developer, switches Test builds on and keeps it over a cold boot")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--negative-controls", action="store_true")
    args = parser.parse_args()
    test_builds_survive(rust_preview.build(a4=True))
    if args.negative_controls:
        unsaved = rust_preview.control([
            ("device_lifecycle.rs", "home.commit(HomeChoice::TestBuilds(next))==Commit::Saved", "{let _=next;true}"),
        ], a4=True)
        try:
            test_builds_survive(unsaved)
        except AssertionError as error:
            assert "did not survive a cold boot" in str(error), error
        else:
            raise AssertionError("unsaved Test builds negative control survived")
        print("PASS A4 negative control: unsaved Test builds")
        with rust_preview.dependency_control_batch(a4=True) as build:
            swapped = build([], dependencies=[
                ("device-ui/src/developer.rs", 'if on { b"On" } else { b"Off" }', 'if on { b"Off" } else { b"On" }')])
            try:
                test_builds_survive(swapped)
            except AssertionError as error:
                assert "did not switch On" in str(error), error
            else:
                raise AssertionError("swapped Test builds value negative control survived")
        print("PASS A4 negative control: swapped Test builds value")


if __name__ == "__main__":
    main()
