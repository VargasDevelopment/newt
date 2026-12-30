#!/usr/bin/env python3
"""Render the real firmware, built for the host, to PBM/PNG without connecting hardware."""
import argparse
from pathlib import Path

from device_profiles import A4, X3
from host_common import A4_FRAME_GEOMETRIES, FRAME_GEOMETRIES, ROOT, export_preview
from rust_preview import build, cli
from preview_driver import LIBRARIES

ACTIONS = {"previous", "next", "activate", "back", "sleep", "wake"}


def action_list(value: str) -> str:
    parts = value.split(",")
    if any(part not in ACTIONS for part in parts) or len(parts) > 1024:
        raise argparse.ArgumentTypeError(
            "Use up to 1024 comma-separated previous,next,activate,back,sleep,wake actions")
    return value


def main(argv: list[str] | None = None) -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--screen", choices=("home", "stats", "device", "sleeping", "epub", "app", "library"),
                        default="home")
    parser.add_argument("--telemetry", choices=("unknown", "sample"), default="unknown",
                        help="sample is invented preview telemetry, never a hardware measurement")
    parser.add_argument("--actions", type=action_list)
    parser.add_argument("--library-fixture", choices=LIBRARIES)
    parser.add_argument("--reader-orientation", choices=("portrait", "landscape-ccw", "landscape-cw"),
                        help="Quick Start's book orientation; without it Quick Start is skipped, which keeps "
                             "books upright. System screens remain portrait")
    parser.add_argument("--reader-progress-bar", choices=("on", "off"), default="on",
                        help="selected slim bar in book reading only")
    parser.add_argument("--clock", metavar="HH:MM",
                        help="invented 24-hour clock text for Home and every system screen, never the hardware clock")
    parser.add_argument("--date", metavar="YYYY-MM-DD",
                        help="invented date for the clock (needs --clock); a holiday outfit shows only on its day")
    parser.add_argument("--stats", choices=("ready", "counting", "undated", "unavailable", "newer", "crossink",
                                            "crossink-undated"),
                        help="invented reading history, for Reading statistics and the sleep screen's options")
    parser.add_argument("--other-firmware", choices=("crosspoint", "crossink", "stock", "missing", "failing", "unsaved",
                                                     "unconfirmed"), default="crossink",
                        help="the other app slot for Settings' firmware switch; the preview ends at a restart into it")
    parser.add_argument("--installer-setup", choices=("consent", "saving", "mixed", "saved"),
                        help="render a firmware screen driven by an invented installer message")
    parser.add_argument("--output", type=Path, default=ROOT / "artifacts",
                        help="directory for PBM and lossless PNG files")
    parser.add_argument("--multi-wifi", action="store_true", help="preview saved Wi-Fi network management")
    device = parser.add_mutually_exclusive_group()
    # Separate actions let argparse reject conflicting selectors in either order.
    for flag in ("--profile", "--device"):
        device.add_argument(flag, dest="profile", choices=(X3.id, A4.id), default=X3.id,
                            help=f"firmware device profile (default: {X3.id})")
    device.add_argument("--a4", dest="profile", action="store_const", const=A4.id,
                        help=f"shorthand for --profile {A4.id} (552 x 768)")
    args = parser.parse_args(argv)
    a4 = args.profile == A4.id
    firmware = build(a4=a4, multi_wifi=True) if args.multi_wifi else build(a4=a4)
    binary = cli(firmware, a4=a4)
    name = f"installer-setup-{args.installer_setup}" if args.installer_setup else "preview"
    export_preview(binary, name, args.screen, args.telemetry, args.actions, args.output,
                   args.reader_orientation, args.reader_progress_bar, args.clock, stats=args.stats,
                   other_firmware=args.other_firmware, date=args.date, installer_setup=args.installer_setup,
                   library=args.library_fixture,
                   geometries=A4_FRAME_GEOMETRIES if a4 else FRAME_GEOMETRIES)


if __name__ == "__main__":
    main()
