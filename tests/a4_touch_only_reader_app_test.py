#!/usr/bin/env python3
"""Chapters and card app controls for the A4 touch-only acceptance journeys."""
from pathlib import Path
import argparse
import sys

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "tools"))
import rust_preview
from a4_touch_only_acceptance_test import books_and_reader, card_app, dependency_controls


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--negative-controls", action="store_true", required=True)
    parser.parse_args()
    # This phase can run on its own shard. Generate the sources and link command here.
    rust_preview.build(a4=True)
    dependency_controls((
        ("Chapters pager targets", books_and_reader, "chapters Next did nothing",
            ("reader-ui/src/overlay.rs", "push(rect_in(screen, side.x, side.y, side.x + side.width, side.y + side.height), action, None);",
             "let _ = (side, action);")),
        ("Chapters paging", books_and_reader, "chapters Next did nothing",
            ("reader-ui/src/dispatch.rs", "action == Action::Next, ui.modality)",
             "action == Action::Next, Default::default())")),
        ("card app choice pager", card_app, "choice Previous did nothing",
            ("tiny-app/src/lib.rs", "page.pager(band, true, true);", "let _ = band;")),
        ("card app overflow pager", card_app, "overflow Next did nothing",
            ("tiny-app/src/lib.rs", "page.pager(below, true, true);", "let _ = below;")),
    ))


if __name__ == "__main__":
    main()
