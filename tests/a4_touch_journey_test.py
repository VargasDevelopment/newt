#!/usr/bin/env python3
"""Drive the A4 app through raw GSLX680 registers and its real input task."""
from pathlib import Path
import re
import shutil
import sys

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
import host_common
import preview_driver
import rust_preview


def panel_tap(x, y):
    # Smallest digitizer coordinates that map to this portrait pixel.
    return 920 - (y * 920 + 766) // 767, (x * 680 + 550) // 551, 16


def main():
    firmware = rust_preview.build(a4=True)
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


if __name__ == "__main__":
    main()
