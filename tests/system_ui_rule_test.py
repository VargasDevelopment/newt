"""The system UI rule on the shipped preview renderers: every
non-reader system page shares the system bar, opens its list on the top row and
uses the shared button rail, where every shown button does something. Host pixels
of the real firmware built for the host (tools/rust_preview.py) only. Stage Home
has its own separately tested composition. The first open's page and installed
tiny apps are not reachable in this preview yet (issue #357)."""
import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
from host_common import png_from_pbm
import preview_driver
import rust_preview
from rust_preview import build, cli

WIDTH, HEIGHT, BAR, RAIL = 528, 792, 64, 748
CENTERS = (95, 201, 331, 437)  # Home's four button cells, in hardware order
PRESSES = ("back", "activate", "previous", "next")  # the same order, as preview actions
SETTINGS = "next,next,activate"
ZONE_LIST = SETTINGS + ",activate"  # opens on the published zone, the list's top
# Apps is Settings' fifth row; Stats is Home's centre section.
POCKET = SETTINGS + ",next" * 4 + ",activate"
STATS = "next,activate"
# Your pauses, from Pocket Pause: Select toggles the focused prompt (three rows,
# then Save), and Save returns to the experience with the new prompts.
EDIT = POCKET + ",activate"
# Update mode (docs/UPDATES.md, "Card install"), reached through Settings' Update row, or on Wi-Fi
# networks through the Wi-Fi row below it.
UPDATE = SETTINGS + ",next" * 6 + ",activate"
WIFI = SETTINGS + ",next" * 7 + ",activate"
FIRST_NEWT = SETTINGS + ",next,next,next,activate,activate" + ",activate" * 5
# Every system page state the shell preview reaches, by the presses that reach it.
SCREENS = {
    "library": "activate",
    "library-tile": "activate,previous",
    "add-books": "activate,previous,activate",
    "library-second": "activate,next",
    "library-last": "activate,next,next,next",
    "library-empty": "activate",
    "library-unavailable": "activate",
    "settings": SETTINGS,
    "settings-time-format": SETTINGS + ",next",
    "settings-time-format-saved": SETTINGS + ",next,activate",
    "settings-sleep-screen-row": SETTINGS + ",next,next",
    "settings-diagnostics-row": SETTINGS + ",next,next,next",
    "settings-last-row": SETTINGS + ",next" * 10,
    "firmware-switch-confirm": SETTINGS + ",next" * 5 + ",activate",
    "zone-list-top": ZONE_LIST,
    "zone-list-middle": ZONE_LIST + ",next" * 7,
    "zone-list-bottom": ZONE_LIST + ",next" * 14,
    # Sleep screen (#202, #128): three toggle rows plus Holiday outfits submenu.
    "sleep-screen": SETTINGS + ",next,next,activate",
    "sleep-screen-last-row": SETTINGS + ",next,next,activate,next,next,next",
    "sleep-screen-week-on": SETTINGS + ",next,next,activate,next,activate",
    "holiday-outfits": SETTINGS + ",next,next,activate,next,next,next,activate",
    "holiday-outfits-last-row": SETTINGS + ",next,next,activate,next,next,next,activate,next,next",
    "holiday-outfits-halloween-on": SETTINGS + ",next,next,activate,next,next,next,activate,activate",
    "diagnostics": SETTINGS + ",next,next,next,activate",
    "about": SETTINGS + ",next,next,next,activate,activate",
    "about-whats-new-row": SETTINGS + ",next,next,next,activate,activate,next",
    "whats-new": SETTINGS + ",next,next,next,activate,activate,next,activate",
    # Five Selects on About's Version open the first newt; Previous, Next,
    # Previous, Next there open the hidden Developer page.
    "first-newt": FIRST_NEWT,
    "developer": FIRST_NEWT + ",previous,next,previous,next",
    "developer-on": FIRST_NEWT + ",previous,next,previous,next,activate",
    "reading-statistics": STATS,
    "reading-statistics-year": STATS + ",previous",
    "reading-statistics-month": STATS + ",previous,previous",
    "reading-statistics-month-dates": STATS + ",previous,previous,activate",
    "reading-statistics-days": STATS + ",previous,previous,previous",
    "reading-statistics-periods": STATS + ",next",
    "reading-statistics-activity": STATS + ",down",
    "reading-statistics-activity-dates": STATS + ",down,activate",
    # Quick start (Settings' last row): every step in sequence.
    "quick-start-welcome": SETTINGS + ",next" * 9 + ",activate",
    "quick-start-reading": SETTINGS + ",next" * 9 + ",activate,activate",
    "quick-start-timezone": SETTINGS + ",next" * 9 + ",activate,activate,activate",
    "quick-start-wifi": SETTINGS + ",next" * 9 + ",activate,activate,activate,next,activate",
    "quick-start-books": SETTINGS + ",next" * 9 + ",activate,activate,activate,next,activate,next,activate",
    "quick-start-activity": SETTINGS + ",next" * 9 + ",activate,activate,activate,next,activate,next,activate,activate",
    "quick-start-done": SETTINGS + ",next" * 9 + ",activate,activate,activate,next,activate,next,activate,activate,activate",
    # Card app install offer and outcomes (--app-package).
    "app-offer": POCKET,
    "app-installed": POCKET + ",activate",
    "app-refused-damaged": POCKET,
    "app-unconfirmed": POCKET + ",activate",
    "pocket-pause": POCKET,
    "pocket-pause-two-enabled": EDIT + ",activate,next,next,next,activate",
    "pocket-pause-one-enabled": EDIT + ",activate,next,activate,next,next,activate",
    "pocket-pause-none-enabled": EDIT + ",activate,next,activate,next,activate,next,activate",
    "pocket-pause-settings": EDIT,
    "pocket-pause-settings-save-row": EDIT + ",previous",
    "update-list": UPDATE,
    "update-list-firmware": UPDATE,
    "update-list-firmware-file": UPDATE + ",next",
    "update-list-firmware-more": UPDATE + ",next",
    "update-confirm-firmware": UPDATE + ",next,activate",
    "update-confirm-firmware-other-slot": UPDATE + ",next,activate",
    "update-confirm-other-slot": UPDATE + ",activate",
    "update-firmware-unconfirmed": UPDATE + ",activate",
    "update-confirm-same": UPDATE + ",activate",
    "update-older": UPDATE,
    "update-none": UPDATE,
    "update-no-card": UPDATE,
    "update-rolled-back": UPDATE,
    "update-unreadable": UPDATE,
    # The other slot holds CrossInk, so an install first asks to replace it.
    "update-result-write": UPDATE + ",activate,activate",
    "update-result-unsettled": UPDATE + ",activate,activate",
    "update-result-unconfirmed": UPDATE + ",activate,activate",
    # The list's GitHub check (docs/UPDATES.md, "Updates over Wi-Fi").
    "update-check-row": UPDATE + ",next",
    "update-check-ready-row": UPDATE,
    "update-check-latest": UPDATE + ",activate",
    # The Wi-Fi networks page (invented names).
    "update-wifi": WIFI,
    "update-wifi-none": WIFI,
    "update-wifi-failed": WIFI,
    # Wi-Fi setup (docs/UPDATES.md, "Wi-Fi setup"): a network picked, its password, a result, Forget.
    "update-wifi-pick": WIFI + ",next",
    "update-wifi-password": WIFI + ",next,activate",
    "update-wifi-password-del-empty": WIFI + ",next,activate,down,down,down,previous",
    "update-wifi-saved": WIFI + ",next,activate" + ",activate" * 8 + ",up,previous,activate",
    "update-wifi-forget": WIFI + ",next" * 7,
    "update-wifi-connected": WIFI + ",next" * 6 + ",activate",
    # The first boot after an install: "Updated to" over Home, once (docs/UPDATES.md, "Card install").
    "updated": "",
}
# The card and outcome each update state runs with (rust/host/preview/update_fixtures.py).
UPDATES = {"update-list": "newer", "update-list-firmware": "firmware",
           "update-list-firmware-file": "firmware", "update-list-firmware-more": "firmware-more",
           "update-confirm-firmware": "firmware", "update-confirm-firmware-other-slot": "firmware-other-slot",
           "update-confirm-other-slot": "other-slot", "update-firmware-unconfirmed": "firmware-unconfirmed", "update-confirm-same": "same", "update-older": "older",
           "update-none": "none", "update-no-card": "no-card",
           "update-rolled-back": "rolled-back", "update-unreadable": "unreadable",
           "update-result-write": "fail-write", "update-result-unsettled": "fail-unsettled",
           "update-result-unconfirmed": "fail-unconfirmed", "updated": "updated",
           "update-check-row": "newer", "update-check-ready-row": "check-latest",
           "update-check-latest": "check-latest",
           "update-wifi": "newer",
           "update-wifi-none": "wifi-none", "update-wifi-failed": "wifi-failed",
           "update-wifi-pick": "newer", "update-wifi-password": "newer",
           "update-wifi-password-del-empty": "newer", "update-wifi-saved": "newer",
           "update-wifi-forget": "wifi-saved", "update-wifi-connected": "wifi-saved"}
FIXTURES = {"library": "four", "library-tile": "four", "add-books": "four",
            "library-second": "four", "library-last": "four", "library-empty": "empty",
            "library-unavailable": "unavailable"}
# Extra CLI flags per screen (also reusable by future feature-gated preview screens
# without duplicating any firmware rendering logic outside rust/firmware).
EXTRA_ARGS = {
    "reading-statistics-year": ("--stats", "ready"),
    "reading-statistics-month": ("--stats", "ready"),
    "reading-statistics-month-dates": ("--stats", "ready"),
    "reading-statistics-days": ("--stats", "ready"),
    "reading-statistics-periods": ("--stats", "ready"),
    "reading-statistics-activity": ("--stats", "ready"),
    "reading-statistics-activity-dates": ("--stats", "ready"),
    "app-offer": ("--app-package", "offer"),
    "app-installed": ("--app-package", "offer"),
    "app-refused-damaged": ("--app-package", "damaged"),
    "app-unconfirmed": ("--app-package", "unconfirmed"),
}
# Presses that are intentionally unlabeled on a screen (no bottom-bar pill, yet
# accepted for a single-press effect). Multi-press Easter eggs leave a single
# press unchanged and need no exception here.
UNLABELED = frozenset()
# As the firmware switch's, an unconfirmed save keeps Select: it tries
# again, and goes on once a later reader save is verified. A save only
# happens for a book read in this boot, so Library's first book turns a page.
READ = "activate,activate,next,back,"
# Library's scan and Wi-Fi's scan are busy pages where the preview ends,
# so presses there are not replayed.
STATIC = {"update-not-started": ["--update", "unsaved", "--actions", READ + UPDATE],
          "wifi-not-started": ["--update", "unsaved", "--actions", READ + WIFI],
          "library-loading": ["--library-fixture", "loading", "--actions", "activate"],
          "update-wifi-scanning": ["--update", "wifi-scanning", "--actions", WIFI]}
# A system page with the same bar where the clock changed: a saved 12-hour
# format, and the GitHub check, which sets the clock from GitHub's Date.
BAR_AFTER = {"settings-time-format-saved": (SCREENS["settings-time-format-saved"] + ",back,activate",),
             "update-check-latest": (SCREENS["update-check-latest"] + ",back", "--update", "check-latest")}
# Back on an unconfirmed install restarts, and the other slot may start: the
# preview ends there, as it draws no other firmware.
RESTARTS = {("update-result-unconfirmed", "back")}


def ink(data, x, y, width=WIDTH):
    return bool(data[(y * width + x) // 8] & (0x80 >> (x % 8)))


def pixels(pbm):
    png_from_pbm(pbm)  # exact geometry and byte count
    header, size, data = pbm.split(b"\n", 2)
    assert header == b"P4" and size == f"{WIDTH} {HEIGHT}".encode()
    return data


def shown(data, center):
    return any(ink(data, center + dx, y) for dx in range(-49, 50) for y in range(RAIL, HEIGHT))


def joined(*actions):
    return ",".join(action for action in actions if action)


def verify_rail_contract(before, probe, *, restarts=(), unlabeled=()):
    """Verify both directions of the bottom-bar rail contract on rendered pixels:
    every shown button changes the screen (unless in `restarts`), and every
    hidden button leaves the screen unchanged (unless in `unlabeled`).
    Returns a list of violation messages (empty means pass).
    """
    data = pixels(before)
    violations = []
    for center, press in zip(CENTERS, PRESSES):
        visible = shown(data, center)
        if visible and press not in restarts:
            if probe(press) == before:
                violations.append(f"{press} is shown, so it must change the screen")
        elif not visible and press not in unlabeled:
            if probe(press) != before:
                violations.append(f"{press} is hidden, so it must not change the screen")
    return violations


class SystemUiRuleTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.binary = Path(sys.argv[1]) if len(sys.argv) > 1 else cli(build())
        cls.cache = {}
        cls.system = cls.frame(SETTINGS + ",next")

    @classmethod
    def frame(cls, actions="", *arguments):
        return pixels(cls.output(actions, *arguments))

    @classmethod
    def output(cls, actions="", *arguments):
        """The preview's whole output, which may be a landscape book page."""
        command = [str(cls.binary), "--screen", "home", "--telemetry", "sample", "--clock", "21:41",
                   *arguments, *(("--actions", actions) if actions else ())]
        key = tuple(command)
        if key not in cls.cache:
            cls.cache[key] = subprocess.run(command, check=True, capture_output=True).stdout
        return cls.cache[key]

    @classmethod
    def screen(cls, name, press=""):
        """The output of a named state, after one more press."""
        if name in STATIC:
            return cls.output("", *STATIC[name])
        fixture = ("--library-fixture", FIXTURES[name]) if name in FIXTURES else ()
        card = ("--update", UPDATES[name]) if name in UPDATES else ()
        extra = EXTRA_ARGS.get(name, ())
        return cls.output(joined(SCREENS[name], press), *fixture, *card, *extra)

    def test_every_system_screen_shares_the_system_bar(self):
        for name in [*SCREENS, *STATIC]:
            with self.subTest(name):
                reference = self.frame(*BAR_AFTER[name]) if name in BAR_AFTER else self.system
                self.assertEqual(pixels(self.screen(name))[:BAR * WIDTH // 8], reference[:BAR * WIDTH // 8],
                                 "the shared wordmark, clock and Offline · battery")

    def test_settings_list_opens_on_its_top_row(self):
        entry = self.frame(SETTINGS)
        self.assertEqual(self.frame(SETTINGS + ",previous"), entry, "nothing above the entry row")
        self.assertNotEqual(self.frame(SETTINGS + ",next"), entry, "the rows lie below it")
        self.assertEqual(self.frame(SETTINGS + ",next,back,activate"), entry,
                         "a new visit opens on the top row again")
        # Stated exception: Back from a child page returns to the row that opened it.
        self.assertEqual(self.frame(SETTINGS + ",next,next,activate,back"), self.frame(SETTINGS + ",next,next"))

    def test_every_control_uses_the_shared_button_frame(self):
        # Home's button frame: the pixels every Home button inks, by offset
        # from its cell's center, outside the label's inner area.
        offsets = [(dx, y) for dx in range(-49, 50) for y in range(RAIL, HEIGHT)]
        label = lambda dx, y: -46 <= dx < 46 and RAIL + 4 <= y < HEIGHT - 6
        button = {(dx, y) for dx, y in offsets
                  if not label(dx, y) and all(ink(self.system, c + dx, y) for c in CENTERS)}
        self.assertTrue(button, "the middle Settings row shows all four button frames")
        cells = {c + dx for c in CENTERS for dx in range(-55, 56)}
        frames = {name: pixels(self.screen(name)) for name in [*SCREENS, *STATIC]}
        for name, data in frames.items():
            with self.subTest(name):
                self.assertFalse([x for x in range(WIDTH) if x not in cells
                                  for y in range(RAIL, HEIGHT) if ink(data, x, y)],
                                 "the rail is white paper outside Home's button cells")
                visible = [c for c in CENTERS if shown(data, c)]
                for c in visible:
                    self.assertTrue(all(ink(data, c + dx, y) for dx, y in button),
                                    f"the control at {c} has Home's button frame")
                self.assertTrue(visible, "every screen shows at least Back")

    def test_the_named_ends_stop(self):
        # The states below are real ends, so their hidden buttons are checked
        # where a press does nothing.
        for name, press in (("zone-list-top", "previous"), ("zone-list-bottom", "next"),
                            ("library-tile", "previous"), ("library-last", "next"),
                            ("settings", "previous"), ("settings-last-row", "next"),
                            ("sleep-screen", "previous"), ("sleep-screen-last-row", "next"),
                            ("holiday-outfits", "previous"), ("holiday-outfits-last-row", "next"),
                            ("pocket-pause-one-enabled", "next"), ("pocket-pause-one-enabled", "previous"),
                            ("pocket-pause-none-enabled", "next"),
                            # About's Version Select only counts toward the first newt.
                            ("about", "previous"), ("about", "activate"), ("about-whats-new-row", "next"),
                            ("whats-new", "previous"), ("whats-new", "next"), ("whats-new", "activate"),
                            # The unlock's presses change nothing shown until the last one.
                            ("first-newt", "previous"), ("first-newt", "next"), ("first-newt", "activate"),
                            ("developer", "previous"), ("developer", "next"),
                            ("updated", "previous"), ("updated", "next"), ("updated", "activate")):
            with self.subTest(name, press=press):
                self.assertEqual(self.screen(name, press), self.screen(name))
        self.assertEqual(self.screen("library", "previous"), self.screen("library-tile"))
        self.assertEqual(self.screen("add-books", "back"), self.screen("library-tile"))
        # The update list's offer tops it and its check row ends it; an older
        # offer is refused. Scan tops the networks; with none heard and none
        # saved it is the only row.
        for name, press in (("update-check-row", "next"),
                            ("update-list", "previous"), ("update-older", "activate"),
                            ("update-wifi-none", "next"), ("update-wifi", "previous"),
                            ("update-wifi-forget", "next")):
            with self.subTest(name, press=press):
                self.assertEqual(self.screen(name, press), self.screen(name))
        # With no saved network that row sets up Wi-Fi: Select opens the networks page (#365).
        self.assertEqual(self.screen("update-check-row", "activate"), self.screen("update-wifi"))
        # Back from What's new returns to About with focus on its row.
        self.assertEqual(self.screen("whats-new", "back"), self.screen("about-whats-new-row"))
        # Back from Holiday outfits returns to Sleep screen with focus on its row.
        self.assertEqual(self.screen("holiday-outfits", "back"), self.screen("sleep-screen-last-row"))
        self.assertNotEqual(self.screen("zone-list-middle", "next"), self.screen("zone-list-middle"))

    def test_the_developer_unlock(self):
        developer, first = self.screen("developer"), self.screen("first-newt")
        self.assertNotEqual(developer, first)
        self.assertEqual(self.screen("first-newt", "back"), self.screen("about"))
        self.assertEqual(self.screen("developer", "back"), first)
        # A wrong press restarts the sequence; Previous starts it again.
        self.assertEqual(self.screen("first-newt", "previous,next,next,previous,next"), first)
        self.assertEqual(self.screen("first-newt", "previous,previous,next,previous,next"), developer)
        # The unlock is never kept: leaving the first newt forgets it.
        self.assertEqual(self.screen("developer", "back,back" + ",activate" * 5), first)

    def test_update_writing_waits(self):
        # While writing, checking GitHub and on the success page (which
        # restarts) no button shows; the bar is still the shared one. The
        # preview ends at a busy page, so presses there are not replayed.
        writing = pixels(self.output(UPDATE + ",activate,activate", "--update", "writing"))
        self.assertEqual(writing[:BAR * WIDTH // 8], self.system[:BAR * WIDTH // 8])
        self.assertFalse([c for c in CENTERS if shown(writing, c)], "no button while writing")
        running = pixels(self.output(UPDATE + ",activate", "--update", "check-downloading"))
        self.assertFalse([c for c in CENTERS if shown(running, c)], "no button while checking")
        done = pixels(self.output(UPDATE + ",activate,activate", "--update", "newer"))
        self.assertFalse([c for c in CENTERS if shown(done, c)], "no button on the restarting page")
        self.assertNotEqual(done, writing)
        switching = pixels(self.output(SETTINGS + ",next" * 5 + ",activate,activate", "--other-firmware", "crosspoint"))
        self.assertEqual(switching[:BAR * WIDTH // 8], self.system[:BAR * WIDTH // 8])
        self.assertFalse([c for c in CENTERS if shown(switching, c)], "no button while switching firmware")

    def test_every_shown_button_does_something_and_hidden_ones_do_nothing(self):
        # Bidirectional rail contract on every reachable screen: a shown button
        # changes the screen, and a hidden button does nothing unless explicitly
        # declared unlabeled.
        for name in SCREENS:
            before = self.screen(name)
            restarts = {press for screen, press in RESTARTS if screen == name}
            unlabeled = {press for screen, press in UNLABELED if screen == name}
            with self.subTest(name):
                violations = verify_rail_contract(
                    before, lambda press, n=name: self.screen(n, press),
                    restarts=restarts, unlabeled=unlabeled,
                )
                self.assertEqual(violations, [], "; ".join(violations))

    def test_installer_setup_button_contract(self):
        # Computer setup screens use the shared button rail and obey the same
        # bidirectional contract on the real firmware: Consent (both rows),
        # Saving (Cancel only, ignores Confirm/Prev/Next/Power), Summary (Next).
        expected_slots = {
            "consent": [CENTERS[0], CENTERS[1], CENTERS[3]],
            "saving": [CENTERS[0]],
            "saved": [CENTERS[1]],
        }
        for scene, expected in expected_slots.items():
            with self.subTest(scene):
                frame = subprocess.run(
                    [str(self.binary), "--installer-setup", scene],
                    check=True, capture_output=True,
                ).stdout
                visible = [c for c in CENTERS if shown(pixels(frame), c)]
                self.assertEqual(visible, expected, f"installer-setup {scene} button slots")

        firmware = rust_preview.FIRMWARE
        key_codes = {"back": 0, "activate": 1, "previous": 2, "next": 3}

        def setup_frame(keys, *, conf=None):
            with tempfile.TemporaryDirectory(prefix="newt-setup-rule-") as scratch:
                directory = Path(scratch)
                card = directory / "card"
                card.mkdir()
                shutil.copyfile(preview_driver.SAMPLE, card / "The Small Lantern.epub")
                choices = {"orientation": "portrait", "font": "serif", "time-format": "12h",
                           "time-zone": "us-pacific", "holiday-outfits": ["christmas"]}
                message = {"newt": "setup", "version": 1, "choices": choices}
                (directory / "usb-input.txt").write_text(json.dumps(message, separators=(",", ":")) + "\n")
                if conf:
                    preview_driver.write_conf(directory, conf)
                rust_preview.boot(firmware, directory, keys, "power-on")
                return (directory / "frame.pbm").read_bytes()

        # Live Consent (row 0 = Allow, row 1 = Not now): bidirectional rail contract.
        for label, prefix in (("consent-allow", ()), ("consent-not-now", (3,))):
            with self.subTest(label):
                before = setup_frame(prefix)
                violations = verify_rail_contract(
                    before, lambda press, p=prefix: setup_frame((*p, key_codes[press])),
                )
                self.assertEqual(violations, [], "; ".join(violations))

        # Live Saving: Back cancels early (different Summary), while Confirm/Prev/Next/Power are ignored.
        saving_conf = {"script.press-after-paint-ms": 50}
        completed = setup_frame((1,), conf=saving_conf)
        cancelled = setup_frame((1, 0), conf=saving_conf)
        self.assertNotEqual(cancelled, completed, "Cancel during Saving must stop before all items save")
        for press, code in (("activate", 1), ("previous", 2), ("next", 3), ("sleep", 6)):
            with self.subTest("saving", press=press):
                self.assertEqual(
                    setup_frame((1, code), conf=saving_conf), completed,
                    f"{press} during Saving must be ignored",
                )

        # Live Summary: bidirectional rail contract (only Confirm/Next changes the screen).
        summary = subprocess.run(
            [str(self.binary), "--installer-setup", "saved"],
            check=True, capture_output=True,
        ).stdout
        violations = verify_rail_contract(
            summary,
            lambda press: subprocess.run(
                [str(self.binary), "--installer-setup", "saved", "--actions", press],
                check=True, capture_output=True,
            ).stdout,
        )
        self.assertEqual(violations, [], "; ".join(violations))

    def test_side_rocker_matches_bottom_navigation(self):
        # Physical side Up/Down map to the same logical Previous/Next as chin
        # Left/Right on lists, and move rows on the 2D Wi-Fi password keyboard.
        self.assertEqual(self.screen("settings", "down"), self.screen("settings", "next"))
        self.assertEqual(self.screen("zone-list-middle", "up"), self.screen("zone-list-middle", "previous"))
        self.assertEqual(self.screen("zone-list-middle", "down"), self.screen("zone-list-middle", "next"))
        self.assertNotEqual(self.screen("update-wifi-password", "down"), self.screen("update-wifi-password", "next"))

    def test_rail_contract_negative_controls(self):
        # Prove verify_rail_contract catches both a labeled unhandled button and
        # an unlabeled handled button.
        before = self.screen("whats-new")  # only Back is shown
        other = self.screen("about-whats-new-row")
        self.assertNotEqual(before, other)
        # 1. Back is shown, but pressing Back does nothing -> caught.
        labeled_unhandled = verify_rail_contract(before, lambda _press: before)
        self.assertTrue(any("back is shown" in msg for msg in labeled_unhandled), labeled_unhandled)
        # 2. Next is hidden, yet pressing Next changes the screen -> caught.
        unlabeled_handled = verify_rail_contract(
            before, lambda press: other if press in ("back", "next") else before
        )
        self.assertTrue(any("next is hidden" in msg for msg in unlabeled_handled), unlabeled_handled)
        # 3. Declaring Next intentionally unlabeled clears the violation.
        self.assertEqual(
            verify_rail_contract(
                before,
                lambda press: other if press in ("back", "next") else before,
                unlabeled=("next",),
            ),
            [],
        )


if __name__ == "__main__":
    unittest.main(argv=sys.argv[:1])
