"""Private Hub builds: the health report of a Hub build binds exactly the pinned
Hub inputs, keeps its own ceilings and never lets hub off grow. One control per failure."""
import copy
import json
import os
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from resource_fixture import BUILD, STACK, ResourceFixture, record, recorded
import code_health as health
import code_health_flash_policy as flash_rules
import code_health_resources as resources
import hub_inputs
import hub_workspace
import rust_preview

HUB = "regional-dev-usb-hub"
FOUNDER = "regional-dev-usb-hub-founder"
COMMIT = "c" * 40
LOOP = "rust/firmware/native/main.cpp::void loop()"


class HubTests(ResourceFixture):
    def setUp(self):
        super().setUp()
        checkout = tempfile.TemporaryDirectory()
        self.addCleanup(checkout.cleanup)
        self.checkout = Path(checkout.name) / "pin"
        crate = self.checkout / "crates/hub-protocol"
        for path, text in (("Cargo.toml", "[workspace]\n"), ("Cargo.lock", '[[package]]\nname = "demo"\nversion = "1.0.0"\n'
                                                           'checksum = "' + "d" * 64 + '"\n')):
            (self.checkout / path).parent.mkdir(parents=True, exist_ok=True)
            (self.checkout / path).write_text(text)
        (crate / "src").mkdir(parents=True)
        (crate / "Cargo.toml").write_text("[package]\n")
        (crate / "src/lib.rs").write_text("// hub crate\n")
        gitdir = Path(checkout.name) / "gitdir"
        gitdir.mkdir()
        (gitdir / "HEAD").write_text(COMMIT + "\n")
        (self.checkout / ".git").write_text(f"gitdir: {gitdir}\n")
        self.head = gitdir / "HEAD"
        self.enterContext(patch.dict(os.environ, NEWT_HUB_CHECKOUT=str(self.checkout)))
        for name in hub_inputs.MANIFESTS:
            path = self.root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text('[dependencies]\n')
        (self.root / "rust/Cargo.toml").write_text('[workspace]\n')
        (self.root / hub_inputs.PIN_SOURCE).parent.mkdir(parents=True, exist_ok=True)
        (self.root / hub_inputs.PIN_SOURCE).write_text(f'const COMMIT: &[u8] = b"{COMMIT}";\n')
        vendor = self.root / hub_inputs.VENDOR / "demo-1.0.0"
        (vendor / "src").mkdir(parents=True)
        (vendor / "src/lib.rs").write_text("// demo crate\n")
        self.vendor, self.crate, self.hub_extra = vendor, crate, None
        self.write_checksums()
        self.write_pins()
        # The Hub sources are ordinary inputs of the hub-off build too.
        self.report = self.build()
        self.save()
        self.budget["resources"][HUB] = {"ram_bytes": 160, "flash_bytes": 200,
                                         "stack_bytes": {LOOP: 32}}
        self.record_hub()
        self.write_private_limits()

    def write_private_limits(self):
        (self.root / hub_inputs.LIMITS).write_text(json.dumps({
            "resources": self.budget["resources"][HUB],
            "records": {k: v for k, v in self.budget["records"].items() if k.startswith(HUB + " ")},
        }))

    def write_checksums(self, package="d" * 64, **files):
        """.cargo-checksum.json as published: each file's digest and the package's."""
        source = {path.relative_to(self.vendor).as_posix(): hub_inputs.digest(path.read_bytes())
                  for path in sorted(self.vendor.rglob("*")) if path.is_file() and path.name != ".cargo-checksum.json"}
        (self.vendor / ".cargo-checksum.json").write_text(json.dumps({"files": {**source, **files}, "package": package}))

    def write_pins(self, **changes):
        measured = {"flash_bytes": 96, "ram_bytes": 160, "rtc_bytes": 0, "wifi_lent_bytes": 0, "stack_bytes": {LOOP: 32}}
        pins = {"hub": {"commit": COMMIT, "crate_sha256": hub_inputs.tree_sha256(self.crate),
                        "manifests_sha256": hub_inputs.manifests_sha256(self.checkout), "provenance": "test"},
                "vendor": {"demo-1.0.0": {"tree_sha256": hub_inputs.tree_sha256(self.vendor), "crates_io_sha256": "d" * 64,
                                          "provenance": "test"}},
                "bases": {"hub_off": {"commit": "a" * 40, "name": "main base", "measured": copy.deepcopy(measured)},
                          "release": {"commit": "b" * 40, "name": "release", "measured": copy.deepcopy(measured)}}}
        for key, value in changes.items():
            pins[key] = value
        (self.root / "tools").mkdir(exist_ok=True)
        (self.root / hub_inputs.PINS).write_text(json.dumps(pins))
        return pins

    def record_hub(self):
        values = flash_rules.limits(self.budget)
        self.budget["records"].update({name: record(value, value) for name, value in values.items()
                                       if name.startswith(HUB + " ")})

    def off(self):
        return hub_inputs.off_evidence(self.root, self.budget)

    def hub_build(self, flash_bytes=120, hub_off=None, extra=None):
        off = hub_off or self.off()
        self.hub_extra = extra
        self.hub_report = self.build(HUB, flash_bytes, hub_off=off)
        resources.receipt_path(self.root, HUB).parent.mkdir(parents=True, exist_ok=True)
        resources.receipt_path(self.root, HUB).write_text(json.dumps(self.hub_report))
        return self.hub_report

    def hub_check(self):
        return resources.check_resources(self.root, self.budget, HUB)

    def archive_dependencies(self, variant):
        if variant not in (HUB, FOUNDER):
            return super().archive_dependencies(variant)
        names = [str(self.crate / "src/lib.rs"), str(self.head), str(self.vendor / "src/lib.rs")] + (self.hub_extra or [])
        return "".join(" " + name for name in names)

    def config_text(self, variant):
        # The authored configuration defines DEV USB; only Founder drops it (daily_firmware.generated_configuration).
        flags = {HUB: " -DNEWT_DEV_USB=1 -DNEWT_HUB=1\n", FOUNDER: " -DNEWT_HUB=1\n"}
        return super().config_text(variant) + flags.get(variant, " -DNEWT_DEV_USB=1\n")

    def test_a_hub_build_of_the_pinned_inputs_passes_its_own_ceilings(self):
        report = self.hub_build()
        self.assertEqual(self.hub_check(), [])
        self.assertEqual(report["identity"]["hub_sha256"], hub_inputs.identity(self.root))
        lines = hub_inputs.cost_lines(hub_inputs.read_pins(self.root), hub_inputs.selected(report, [LOOP]),
                                      report["hub_off"], "tree")
        self.assertIn("vs hub-off of this tree: flash +24 B, ram +0 B, rtc +0 B, wifi_lent +0 B", "\n".join(lines))
        self.assertIn("vs release release: flash +24 B", "\n".join(lines))

    def test_founder_remaps_the_protocol_source(self):
        flags = hub_inputs.founder_remaps(self.root).split()
        self.assertIn(f"--remap-path-prefix={self.root}/rust=.", flags)
        self.assertIn(f"--remap-path-prefix={self.root}/{hub_inputs.VENDOR}=vendor", flags)
        fallback = flags.index(f"--remap-path-prefix={self.checkout}=hub-source")
        source = flags.index(f"--remap-path-prefix={self.checkout}/crates/hub-protocol/src=hub")
        self.assertLess(fallback, source)

    def test_the_default_variant_ignores_a_missing_overlay(self):
        with patch.dict(os.environ, NEWT_HUB_CHECKOUT=""):
            self.build()
            with self.assertRaisesRegex(ValueError, "NEWT_HUB_CHECKOUT"):
                hub_inputs.bound_files(self.root)

    def test_the_default_variant_still_stops_at_every_hub_input(self):
        self.hub_extra = None
        for dependency in (self.crate / "src/lib.rs", self.vendor / "src/lib.rs"):
            (self.root / resources.ARCHIVE).with_suffix(".d").write_text(
                resources.ARCHIVE + f": rust/firmware/main.rs {dependency}\n")
            with self.assertRaisesRegex(ValueError, "Unbound or missing compiler dependency"):
                resources.require_dependency_ownership(self.root, BUILD, resources.artifact_paths(self.root, BUILD))

    def test_a_hub_preview_is_only_of_the_pinned_crates_files(self):
        # hub_pin.rs reads only the checkout's commit, which an edit leaves alone.
        with patch.object(rust_preview, "ROOT", self.root), patch.object(rust_preview, "WORK", self.root / "work"), \
                patch.object(rust_preview, "LINK", self.root / "no-link.json"):
            for features, refused in ((), FileNotFoundError), (("hub",), ValueError):
                with patch.object(rust_preview, "FEATURES", features):
                    rust_preview.require_hub()
                    (self.crate / "src/lib.rs").write_text("// an edit\n")
                    for ask in (lambda: rust_preview.build(), lambda: rust_preview.control([("a.rs", "b", "c")])):
                        with patch.object(rust_preview.host_build, "Build", side_effect=FileNotFoundError), \
                                self.assertRaises(refused) as stopped:
                            ask()
                        if features:
                            self.assertIn("Wrong Hub crate checksum", str(stopped.exception))
                    (self.crate / "src/lib.rs").write_text("// hub crate\n")

    def test_an_unbound_file_stops_the_hub_report(self):
        with self.assertRaisesRegex(ValueError, "Unbound or missing compiler dependency"):
            self.hub_build(extra=["/elsewhere/unbound.rs"])
        (self.vendor.parent / "stray-1.0.0").mkdir()
        with self.assertRaisesRegex(ValueError, "Unbound vendored crate"):
            hub_inputs.bound_files(self.root)
        (self.vendor.parent / "stray-1.0.0").rmdir()
        (self.vendor.parent / "stray.txt").write_text("x")
        with self.assertRaisesRegex(ValueError, "Unbound vendored crate"):
            hub_inputs.bound_files(self.root)

    def test_a_wrong_checksum_stops_every_check(self):
        for path, message in ((self.crate / "src/lib.rs", "Wrong Hub crate checksum"),
                              (self.checkout / "Cargo.lock", "Wrong Hub manifest checksum"),
                              (self.vendor / "src/lib.rs", "Wrong vendored crate checksum"),
                              (self.vendor / "added.rs", "Wrong vendored crate checksum"),
                              (self.crate / "src/added.rs", "Wrong Hub crate checksum")):
            with self.subTest(path=path.name):
                existed = path.exists()
                content = path.read_bytes() if existed else b""
                path.write_bytes(content + b"changed")
                with self.assertRaisesRegex(ValueError, message):
                    hub_workspace.configure(self.root, self.root / "scratch", {})
                path.unlink() if not existed else path.write_bytes(content)
        for path, changed, message in (
                (self.vendor / ".cargo-checksum.json", (self.vendor / ".cargo-checksum.json").read_text().replace("d" * 64, "e" * 64),
                 "demo-1.0.0 is not the published"),
                (self.checkout / "Cargo.lock", (self.checkout / "Cargo.lock").read_text().replace("d" * 64, "e" * 64),
                 "demo-1.0.0 differs from the Hub's lock")):
            original = path.read_bytes()
            path.write_text(changed)
            # Re-pinned, so only the published checksum differs.
            self.write_pins()
            with self.assertRaisesRegex(ValueError, message):
                hub_inputs.bound_files(self.root)
            path.write_bytes(original)
            self.write_pins()
        self.assertTrue(hub_inputs.bound_files(self.root))
        link = self.vendor / "link.rs"
        link.symlink_to(self.vendor / "src/lib.rs")
        with self.assertRaisesRegex(ValueError, "regular file"):
            hub_inputs.bound_files(self.root)

    def test_a_vendored_file_must_be_the_published_one(self):
        # The tree is re-pinned each time, so only .cargo-checksum.json disagrees.
        source = self.vendor / "src/lib.rs"
        original = source.read_text()
        source.write_text("// edited and re-pinned\n")
        self.write_pins()
        with self.assertRaisesRegex(ValueError, "demo-1.0.0 differs from .cargo-checksum.json: src/lib.rs"):
            hub_inputs.bound_files(self.root)
        source.write_text(original)
        extra = self.vendor / "extra.rs"
        extra.write_text("// not published\n")
        self.write_pins()
        with self.assertRaisesRegex(ValueError, "differs from .cargo-checksum.json: extra.rs"):
            hub_inputs.bound_files(self.root)
        extra.unlink()
        self.write_checksums(**{"src/missing.rs": "a" * 64})
        self.write_pins()
        with self.assertRaisesRegex(ValueError, "differs from .cargo-checksum.json: src/missing.rs"):
            hub_inputs.bound_files(self.root)
        self.write_checksums()
        self.write_pins()
        self.assertTrue(hub_inputs.bound_files(self.root))

    def test_vendored_crates_are_built_from_their_one_place(self):
        manifest = self.root / "rust/Cargo.toml"
        original = manifest.read_text()
        for path in ("../elsewhere/demo-1.0.0", "../.toolchain/rust/vendor/demo-1.0.0"):
            manifest.write_text('[patch.crates-io]\ndemo = { path = "' + path + '" }\n')
            with self.assertRaisesRegex(ValueError, "Unexpected patch"):
                hub_inputs.bound_files(self.root)
        manifest.write_text(original)
        vendor = self.root / hub_inputs.VENDOR
        moved = vendor.with_name("vendor-elsewhere")
        vendor.rename(moved)
        vendor.symlink_to(moved)
        with self.assertRaisesRegex(ValueError, "Missing or symlinked vendored crates"):
            hub_inputs.bound_files(self.root)

    def test_prepare_verifies_the_worktree_before_replacing_the_lane(self):
        link = self.checkout / ".git"
        link.write_text("gitdir: ../gitdir\n")
        self.assertIn(self.head.resolve(), hub_inputs.bound_files(self.root))
        output = self.root / ".build/founder"
        saved = output / "hub-workspace/Cargo.toml"
        saved.parent.mkdir(parents=True)
        saved.write_text("previous manifest")
        self.head.write_text("f" * 40 + "\n")
        env = {"RUSTFLAGS": "-Dwarnings"}
        with self.assertRaisesRegex(ValueError, "The Hub pin moved"):
            hub_workspace.prepare(self.root, output, env)
        self.assertEqual(saved.read_text(), "previous manifest")
        self.assertEqual(env, {"RUSTFLAGS": "-Dwarnings"})

    def test_a_moved_pin_stops_before_and_after_the_crate_reads(self):
        original = self.head.read_text()
        for moved, message in (("f" * 40 + "\n", "is at f"), ("ref: refs/heads/branch\n", "is at ref")):
            self.head.write_text(moved)
            with self.assertRaisesRegex(ValueError, "The Hub pin moved: the Hub checkout " + message):
                hub_workspace.configure(self.root, self.root / "scratch", {})
        self.head.write_text(original)
        source = self.root / hub_inputs.PIN_SOURCE
        source.write_text('const COMMIT: &[u8] = b"' + "f" * 40 + '";\n')
        with self.assertRaisesRegex(ValueError, "The Hub pin moved"):
            hub_inputs.bound_files(self.root)
        source.write_text(f'const COMMIT: &[u8] = b"{COMMIT}";\n')
        pins = self.write_pins()
        pins["hub"]["commit"] = "f" * 40
        (self.root / hub_inputs.PINS).write_text(json.dumps(pins))
        with self.assertRaisesRegex(ValueError, "The Hub pin moved"):
            hub_inputs.bound_files(self.root)
        self.write_pins()
        for name in hub_inputs.MANIFESTS:
            manifest = self.root / name
            original = manifest.read_text()
            manifest.write_text(original + 'newt-hub-protocol = { path = "../other" }\n')
            with self.assertRaisesRegex(ValueError, "Private dependency"):
                hub_inputs.bound_files(self.root)
            manifest.write_text(original)
        self.assertTrue(hub_inputs.bound_files(self.root))

    def test_malformed_pins_bind_nothing(self):
        for mutate in (lambda p: p.pop("bases"), lambda p: p["hub"].update(crate_sha256="x"),
                       lambda p: p["vendor"]["demo-1.0.0"].pop("provenance"),
                       lambda p: p["bases"]["hub_off"]["measured"].update(flash_bytes=-1),
                       lambda p: p["bases"]["hub_off"]["measured"].update(stack_bytes={}),
                       lambda p: p["hub"].update(commit=int("1" * 40)),
                       lambda p: p["hub"].update(provenance=["test"]),
                       lambda p: p["vendor"]["demo-1.0.0"].update(provenance=1),
                       lambda p: p["bases"]["release"].update(name=1),
                       lambda p: p["bases"]["release"].pop("name")):
            pins = self.write_pins()
            mutate(pins)
            (self.root / hub_inputs.PINS).write_text(json.dumps(pins))
            with self.assertRaisesRegex(ValueError, "^Invalid "):
                hub_inputs.bound_files(self.root)
        text = json.dumps(self.write_pins())
        (self.root / hub_inputs.PINS).write_text(text.replace('"provenance": "test"', '"provenance": "x", "provenance": "test"', 1))
        with self.assertRaisesRegex(ValueError, "Invalid Hub pins: Duplicate key"):
            hub_inputs.bound_files(self.root)

    def test_a_hub_ceiling_stops_the_hub_and_never_the_default(self):
        self.hub_build()
        self.assertEqual(self.hub_check(), [])
        default = copy.deepcopy(self.budget["resources"][BUILD])
        for name, value, message in (("flash_bytes", 119, "regional-dev-usb-hub flash_bytes: 120 exceeds reviewed ceiling 119"),
                                     ("ram_bytes", 159, "regional-dev-usb-hub ram_bytes: 160 exceeds reviewed ceiling 159"),
                                     ("stack_bytes", {LOOP: 31}, "regional-dev-usb-hub static frame")):
            original = self.budget["resources"][HUB][name]
            self.budget["resources"][HUB][name] = value
            self.record_hub()
            failures = self.hub_check()
            self.assertEqual(len(failures), 1, failures)
            self.assertIn(message, failures[0])
            self.budget["resources"][HUB][name] = original
            self.record_hub()
        self.assertEqual(self.budget["resources"][BUILD], default)

    def test_a_larger_hub_ceiling_never_loosens_the_default(self):
        self.budget["resources"][HUB]["flash_bytes"] = 4000
        self.record_hub()
        self.assertEqual(self.check(), [])
        self.report = self.build(flash_bytes=97)
        self.save()
        self.assertIn("regional-dev-usb flash_bytes: 97 exceeds reviewed ceiling 96", self.check())

    def with_founder(self, flash_bytes):
        """The overlay as the build and the checks read it, with a Founder flash ceiling."""
        limits = json.loads((self.root / hub_inputs.LIMITS).read_text())
        limits["founder_flash_bytes"] = flash_bytes
        limits["records"][f"{FOUNDER} flash_bytes"] = record(None, flash_bytes)
        (self.root / hub_inputs.LIMITS).write_text(json.dumps(limits))
        public = {**self.budget, "resources": {BUILD: self.budget["resources"][BUILD]},
                  "records": {k: v for k, v in self.budget["records"].items() if not k.startswith(HUB + " ")}}
        return hub_inputs.with_private_limits(self.root, public)

    def test_the_founder_flash_ceiling_loosens_nothing_else(self):
        budget = self.with_founder(300)
        off = self.off()
        def failures(variant, flash_bytes):
            report = self.build(variant, flash_bytes, hub_off=None if variant == BUILD else off)
            path = resources.receipt_path(self.root, variant)
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(json.dumps(report))
            return resources.check_resources(self.root, budget, variant)
        # One size between the ceilings: Founder alone may be that large.
        self.assertEqual(failures(FOUNDER, 300), [])
        self.assertEqual(failures(FOUNDER, 301), [f"{FOUNDER} flash_bytes: 301 exceeds reviewed ceiling 300"])
        self.assertEqual(failures(HUB, 300), [f"{HUB} flash_bytes: 300 exceeds reviewed ceiling 200"])
        self.assertEqual(failures(BUILD, 300), [f"{BUILD} flash_bytes: 300 exceeds reviewed ceiling 96"])
        # Every other Founder ceiling is the Hub's own value.
        self.assertEqual({**budget["resources"][FOUNDER], "flash_bytes": 200}, budget["resources"][HUB])

    def test_a_dev_usb_configuration_is_never_founder_evidence(self):
        config = resources.configuration(self.root, HUB)
        for variant in (BUILD, HUB, FOUNDER):
            config.write_text(self.config_text(variant))
            for claimed in (BUILD, HUB, FOUNDER):
                with self.subTest(built=variant, claimed=claimed):
                    if claimed == variant:
                        hub_inputs.require_variant_configuration(config, claimed)
                    else:
                        with self.assertRaisesRegex(ValueError, f"The {variant} build's configuration cannot give {claimed} evidence"):
                            hub_inputs.require_variant_configuration(config, claimed)

    def test_the_founder_ceiling_moves_only_with_its_own_record(self):
        before, after = copy.deepcopy(self.budget), self.with_founder(300)
        self.assertEqual(flash_rules.changes(before, after, hub=True), [])
        self.assertEqual(flash_rules.changes(before, after), [])
        self.assertEqual(flash_rules.changes(after, before, hub=True), [f"{FOUNDER} flash_bytes: a limit cannot be removed"])
        raised = self.with_founder(400)
        self.assertEqual(flash_rules.changes(after, raised, hub=True),
                         [f"{FOUNDER} flash_bytes: changed from 300 to 400, so its record must run from 300"])
        del after["records"][f"{FOUNDER} flash_bytes"]
        with self.assertRaisesRegex(ValueError, "exactly one record"):
            resources.validate_budgets(after)

    def test_the_founder_budget_is_the_hub_budget_apart_from_flash(self):
        budget = self.with_founder(300)
        resources.validate_budgets(budget)
        looser = copy.deepcopy(budget)
        looser["resources"][FOUNDER]["ram_bytes"] += 16
        alone = copy.deepcopy(budget)
        del alone["resources"][HUB]
        for bad in (looser, alone):
            with self.assertRaisesRegex(ValueError, "Hub budget apart from flash"):
                resources.validate_budgets(bad)

    def test_adopting_the_founder_ceiling_does_not_readopt_the_hub_ceilings(self):
        before, after = copy.deepcopy(self.budget), self.with_founder(300)
        report = self.build(FOUNDER, 300, hub_off=self.off())
        # Below its unchanged ceiling, as a build without DEV USB may be.
        report["ram_bytes"] -= 16
        adopt = lambda: flash_rules.adoption_failures(before, after, FOUNDER, report)
        self.assertEqual(adopt(), [])
        report["flash_bytes"] = 299
        self.assertEqual(adopt(), [f"{FOUNDER} flash_bytes: raised ceiling 300 is not the adopted measurement 299"])

    def test_the_reviewed_private_flash_ceilings_are_the_approved_ones(self):
        root = Path(__file__).resolve().parents[1]
        budgets = hub_inputs.with_private_limits(root, health.read_baseline(root))["resources"]
        self.assertEqual((budgets[HUB]["flash_bytes"], budgets[FOUNDER]["flash_bytes"]), (4_497_408, 4_538_368))

    def test_hub_off_growing_stops_before_the_hub_build(self):
        for name, pinned, shown in (("flash_bytes", 95, "flash_bytes: 96 exceeds 95"),
                                    ("ram_bytes", 159, "ram_bytes: 160 exceeds 159")):
            pins = self.write_pins()
            pins["bases"]["hub_off"]["measured"][name] = pinned
            (self.root / hub_inputs.PINS).write_text(json.dumps(pins))
            with self.assertRaisesRegex(ValueError, r"Hub off must cost 0 B(?s:.)*" + shown):
                self.off()
        pins = self.write_pins()
        pins["bases"]["hub_off"]["measured"]["stack_bytes"][LOOP] = 31
        (self.root / hub_inputs.PINS).write_text(json.dumps(pins))
        with self.assertRaisesRegex(ValueError, "static frame"):
            self.off()

    def test_a_frame_missing_from_hub_off_is_not_a_frame_of_0_bytes(self):
        other = "rust/firmware/native/main.cpp::void gone()"
        pins = self.write_pins()
        pins["bases"]["hub_off"]["measured"]["stack_bytes"][other] = 16
        (self.root / hub_inputs.PINS).write_text(json.dumps(pins))
        with self.assertRaisesRegex(ValueError, "void gone.*: not measured, but 16 at base"):
            self.off()
        self.write_pins()
        report = self.hub_build()
        self.assertEqual(self.hub_check(), [])
        for frames, message in (({}, "Invalid hub-off evidence"), ({other: 0}, None)):
            report["hub_off"]["stack_bytes"] = frames
            resources.receipt_path(self.root, HUB).write_text(json.dumps(report))
            if message:
                with self.assertRaisesRegex(ValueError, message):
                    self.hub_check()
            else:
                self.assertIn("not measured, but 32 at base main base", "\n".join(self.hub_check()))

    def test_hub_off_growing_also_fails_a_later_check_of_the_receipt(self):
        self.hub_build()
        self.assertEqual(self.hub_check(), [])
        pins = hub_inputs.read_pins(self.root)
        pins["bases"]["hub_off"]["measured"]["flash_bytes"] = 95
        # The pins are part of the hub identity, so the receipt is stale too.
        (self.root / hub_inputs.PINS).write_text(json.dumps(pins))
        with self.assertRaisesRegex(ValueError, "Stale"):
            self.hub_check()
        self.write_pins()
        report = json.loads(resources.receipt_path(self.root, HUB).read_text())
        report["hub_off"]["flash_bytes"] = 999
        resources.receipt_path(self.root, HUB).write_text(json.dumps(report))
        self.assertIn("hub-off flash_bytes: 999 exceeds 96", "\n".join(self.hub_check()))

    def test_the_hub_off_evidence_must_come_from_this_tree(self):
        off = self.off()
        source = self.root / "rust/firmware/main.rs"
        source.write_text("// changed after hub off was measured")
        with self.assertRaisesRegex(ValueError, "not from this tree"):
            self.hub_build(hub_off=off)
        source.write_text("// Rust source fixture\n")
        self.report = self.build()
        self.save()
        report = self.hub_build()
        self.assertEqual(self.hub_check(), [])
        report["hub_off"]["identity"]["inputs_sha256"] = "0" * 64
        resources.receipt_path(self.root, HUB).write_text(json.dumps(report))
        with self.assertRaisesRegex(ValueError, "not from this tree"):
            self.hub_check()

    def test_hub_off_evidence_is_the_default_build(self):
        report = self.hub_build()
        hub, off = report["identity"], report["hub_off"]["identity"]
        for changed in ({"variant": HUB}, {"variant": None}, {"config_sha256": ""}, {"config_sha256": None},
                        {"config_sha256": hub["config_sha256"]}, {"hub_sha256": hub["hub_sha256"]}):
            for check in (lambda identity: self.hub_build(hub_off={**report["hub_off"], "identity": identity}),
                          self.receipt_with(report)):
                with self.subTest(changed=changed), self.assertRaisesRegex(ValueError, "not a default build's"):
                    check({**off, **changed})

    def receipt_with(self, report):
        def check(identity):
            resources.receipt_path(self.root, HUB).write_text(json.dumps(
                {**report, "hub_off": {**report["hub_off"], "identity": identity}}))
            return self.hub_check()
        return check

    def test_adoption_binds_every_raised_or_added_hub_ceiling_to_the_build(self):
        self.budget["resources"][HUB]["flash_bytes"] = 120
        self.record_hub()
        self.hub_build(flash_bytes=120)
        bare = copy.deepcopy(self.budget)
        del bare["resources"][HUB]
        lower = copy.deepcopy(self.budget)
        lower["resources"][HUB]["flash_bytes"] = 110
        adopt = lambda base: resources.check_resources(self.root, self.budget, HUB, base)
        self.assertEqual(adopt(bare), [])
        self.assertEqual(adopt(lower), [])
        for name, value in (("flash_bytes", 121), ("ram_bytes", 161)):
            original = self.budget["resources"][HUB][name]
            self.budget["resources"][HUB][name] = value
            self.record_hub()
            self.assertEqual(adopt(bare), [f"{HUB} {name}: raised ceiling {value} is not the adopted measurement {original}"])
            self.budget["resources"][HUB][name] = original
            self.record_hub()
        # Through the command: the base's baseline comes from the named revision.
        revisions = []
        def read(root, revision=None):
            revisions.append(revision)
            return bare
        self.budget["resources"][HUB]["flash_bytes"] = 121
        self.record_hub()
        self.write_private_limits()
        self.hub_build(hub_off=self.hub_report["hub_off"])
        with (patch.object(health, "ROOT", self.root), patch.object(health, "read_baseline", read),
              patch.object(health, "length_warnings", return_value=[]), patch.object(health, "base_failures", return_value=[]),
              patch.object(health, "verify_existing_inputs"),
              patch("sys.argv", ["code_health.py", "--variant", HUB, "--adopt", "base"])):
            with self.assertRaisesRegex(ValueError, "raised ceiling 121 is not the adopted measurement 120"):
                health.main()
        self.assertEqual(revisions, [None, "base"])

    def test_evidence_of_one_build_never_stands_for_the_other(self):
        config = resources.configuration(self.root, BUILD)
        original = config.read_text()
        config.write_text(original + " -DNEWT_HUB=1")
        with self.assertRaisesRegex(ValueError, "cannot give regional-dev-usb evidence"):
            resources.build_identity(self.root, BUILD)
        with self.assertRaisesRegex(ValueError, "cannot give"):
            self.check()
        config.write_text(original)
        with self.assertRaisesRegex(ValueError, "cannot give regional-dev-usb-hub evidence"):
            resources.build_identity(self.root, HUB)

    def test_a_receipt_of_hub_off_must_pass_before_the_hub(self):
        (self.root / f"artifacts/code-health-{BUILD}.json").unlink()
        with self.assertRaises(OSError):
            self.off()

    def test_budget_rules_keep_the_hub_apart_and_complete(self):
        resources.validate_budgets(self.budget)
        # Records of one build are never records of the other.
        self.assertIn(f"{HUB} flash_bytes", self.budget["records"])
        del self.budget["records"][f"{HUB} flash_bytes"]
        with self.assertRaisesRegex(ValueError, "exactly one record"):
            resources.validate_budgets(self.budget)
        self.record_hub()
        self.budget["resources"][HUB]["stack_bytes"] = {"rust/firmware/native/main.cpp::void other()": 32}
        self.record_hub()
        with self.assertRaisesRegex(ValueError, "keep every selected stack"):
            resources.validate_budgets(self.budget)
        self.budget["resources"]["regional"] = self.budget["resources"].pop(HUB)
        with self.assertRaisesRegex(ValueError, "exactly the one firmware build"):
            resources.validate_budgets(self.budget)

    def test_default_limits_ignore_the_hub_and_hub_limits_need_their_records(self):
        bare = copy.deepcopy(self.budget)
        del bare["resources"][HUB]
        bare["records"] = {name: value for name, value in bare["records"].items() if not name.startswith(HUB + " ")}
        # A base without the Hub, then with it, is no change to the default limits.
        self.assertEqual(flash_rules.changes(bare, self.budget), [])
        added = flash_rules.changes(bare, self.budget, hub=True)
        self.assertIn(f"{HUB} flash_bytes: changed from None to 200, so its record must run from None", added)
        raised = copy.deepcopy(self.budget)
        raised["resources"][HUB]["flash_bytes"] = 300
        raised["records"][f"{HUB} flash_bytes"] = record(200, 300)
        self.assertEqual(flash_rules.changes(self.budget, raised, hub=True), [])
        raised["records"][f"{HUB} flash_bytes"] = record(250, 300)
        self.assertIn("its record must run from 200", "\n".join(flash_rules.changes(self.budget, raised, hub=True)))
        self.assertIn("a limit cannot be removed", "\n".join(flash_rules.changes(self.budget, bare, hub=True)))

    def test_only_a_named_retired_hub_key_may_leave_and_only_for_its_replacement(self):
        p256 = f"{HUB} rust/salamander/board/native/p256.h::"
        sign = p256 + "bool nb_p256_sign(const uint8_t*, const uint8_t*, int (*)(void*, unsigned char*, std::size_t), void*, uint8_t*)"
        blind = p256 + "int p256::blind(void*, unsigned char*, std::size_t)"
        new = p256 + "bool nb_p256_sign(const uint8_t*, const uint8_t*, nb_p256_fill, void*, nb_p256_fill, void*, uint8_t*)"
        self.assertEqual(flash_rules.RETIRED_HUB, {sign: new, blind: None})
        def stacks(*names):
            state = copy.deepcopy(self.budget)
            for name in names:
                key = name.removeprefix(HUB + " ")
                state["resources"][HUB]["stack_bytes"][key] = 16
                state["records"][name] = record(None, 16)
            return state
        other = f"{HUB} rust/salamander/board/native/p256.h::void other()"
        moved = lambda base, head: flash_rules.changes(stacks(*base), stacks(*head), hub=True)
        self.assertEqual(moved([sign, blind], [new]), [])
        # Dropped with no replacement, or another key under the same file: refused.
        self.assertEqual(moved([sign, blind], []), [f"{sign}: a limit cannot be removed"])
        self.assertEqual(moved([blind, other], []), [f"{other}: a limit cannot be removed"])
        self.assertEqual(moved([new], []), [f"{new}: a limit cannot be removed"])
        # Once retired, neither comes back, even with a good record.
        back = [f"{name}: a retired limit cannot come back" for name in sorted((blind, sign))]
        self.assertEqual(sorted(moved([new], [new, blind, sign])), back)
        # The commit that first adds the Hub may still hold them.
        bare = copy.deepcopy(self.budget)
        del bare["resources"][HUB]
        bare["records"] = {name: value for name, value in bare["records"].items() if not name.startswith(HUB + " ")}
        first = stacks(sign, blind)
        for name, item in first["records"].items():
            if name.startswith(HUB + " "):
                item["before"] = None
        self.assertEqual(flash_rules.changes(bare, first, hub=True), [])
        # The replacement still needs a fresh record.
        bad = stacks(new)
        bad["records"][new] = record(8, 16)
        self.assertEqual(len(flash_rules.changes(stacks(sign), bad, hub=True)), 1)

    def branch(self, *states, private=False):
        """A repository whose first commit is a base without the Hub, then one commit per state."""
        repo = Path(tempfile.mkdtemp(dir=self.temp.name))
        def git(*arguments):
            return subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@t", *arguments], cwd=repo, check=True,
                                  capture_output=True, text=True).stdout.strip()
        base = copy.deepcopy(self.budget)
        del base["resources"][HUB]
        base["records"] = {k: v for k, v in base["records"].items() if not k.startswith(HUB + " ")}
        git("init", "-q")
        for index, state in enumerate((base, *states)):
            if private and index:
                limits = repo / hub_inputs.LIMITS
                limits.parent.mkdir(exist_ok=True)
                limits.write_text(json.dumps({
                    "resources": state["resources"][HUB],
                    "records": {k: v for k, v in state["records"].items() if k.startswith(HUB + " ")},
                }))
                public = base
            else:
                public = state
            (repo / health.BASELINE).write_text(json.dumps(
                {"version": 2, "policy": health.POLICY, "large_files": {}, **public}))
            git("add", "-A")
            git("commit", "-qm", "state")
        with patch("release_tools.destination_bases", return_value=[git("rev-list", "--max-parents=0", "HEAD")]):
            return health.base_failures(repo, health.read_baseline(repo))

    def hub_states(self):
        """The Hub added with records, then its flash ceiling raised with one."""
        added = copy.deepcopy(self.budget)
        for name, item in added["records"].items():
            if name.startswith(HUB + " "):
                item["before"] = None
        raised = copy.deepcopy(added)
        raised["resources"][HUB]["flash_bytes"] = 999
        raised["records"][f"{HUB} flash_bytes"] = record(200, 999)
        return added, raised

    def test_merge_sees_one_limit_transition_from_the_destination(self):
        # The first parent of a merge has none of the branch's intermediate records.
        from release_tools import destination_bases
        root = Path(__file__).resolve().parents[1]
        baseline = health.read_baseline(root)
        current = hub_inputs.with_private_limits(root, baseline)
        for base in destination_bases(root, "HEAD"):
            previous = hub_inputs.with_private_limits(root, health.read_baseline(root, base), base)
            self.assertEqual(flash_rules.changes(previous, current, hub=True), [])

    def test_a_clean_history_of_several_commits_passes(self):
        added, raised = self.hub_states()
        self.assertEqual(self.branch(added, raised), [])

    def test_private_limits_are_checked_in_a_checkout_of_only_the_branch(self):
        added, raised = self.hub_states()
        self.assertEqual(self.branch(added, raised, private=True), [])
        bad = copy.deepcopy(raised)
        bad["records"][f"{HUB} flash_bytes"]["before"] = 199
        failures = self.branch(added, bad, private=True)
        self.assertTrue(any("changed from 200 to 999" in failure for failure in failures), failures)

    def test_every_commit_of_the_branch_is_checked_not_just_the_last(self):
        added, raised = self.hub_states()
        # Added by records that do not run from None, then put right.
        failures = self.branch(self.budget, added, raised)
        self.assertTrue(any("must run from None" in failure for failure in failures), failures)
        self.assertEqual([f for f in failures if "changed from 200 to 999" in f], [])

    def test_a_malformed_commit_never_hides_behind_a_valid_one(self):
        added, _ = self.hub_states()
        flash = f"{HUB} flash_bytes"
        def raised(base, before, after):
            state = copy.deepcopy(base)
            state["resources"][HUB]["flash_bytes"] = after
            state["records"][flash] = record(before, after)
            return state
        middle = raised(added, 200, 500)
        last = raised(middle, 500, 999)
        self.assertEqual(self.branch(added, middle, last), [])
        for change, message in (
                (lambda s: s["records"][flash].update(after=998), "its record ends at 998, not the current 500"),
                (lambda s: s["records"][flash].update(reason=""), "Invalid limit record"),
                (lambda s: s["records"][flash].update(source_revision="x"), "Invalid limit record"),
                (lambda s: s["records"].pop(flash), "exactly one record"),
                (lambda s: s.update(version=1), "Unsupported code-health baseline version"),
                (lambda s: s.update(version=True), "Unsupported code-health baseline version"),
                (lambda s: s["resources"][HUB].update(ram_bytes=-1), "Invalid"),
                (lambda s: s["resources"][HUB].update(stack_bytes={}), "Missing selected stack budgets")):
            bad = copy.deepcopy(middle)
            change(bad)
            with self.subTest(message=message):
                failures = self.branch(added, bad, last)
                self.assertEqual(len(failures), 1, failures)
                self.assertRegex(failures[0], f"code-health-baseline.json at [0-9a-f]{{12}}: .*{message}")


if __name__ == "__main__":
    unittest.main()
