#!/usr/bin/env python3
"""Target-tagged manifests and profile-driven plans, exercised offline."""
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'tools'))
from daily_firmware import A4_FEATURES, A4_VARIANT, IMAGE
from device_profiles import A4, PROFILES, X3
from update_manifest import parse_manifest, write_manifest
from update_publish import newt_manifest
from update_target_vectors import VECTORS, image_for, invalid_wires, wire_for
from x3_slots_test import BENCH, CROSSINK, NEWT
import x3_slots


class Targets(unittest.TestCase):
    def test_shared_vectors(self):
        for profile in PROFILES.values():
            for vector in VECTORS['images']:
                with self.subTest(profile=profile.id, image=vector['name']):
                    image = image_for(vector, profile)
                    self.assertEqual(x3_slots.classify(image, profile).kind, vector['kind'])
                    self.assertEqual(x3_slots.image_intact(image, profile.slot_bytes, profile), vector['chip'] == 'own')
                    for case in VECTORS['manifests']:
                        wire = wire_for(case['target'], image)
                        parsed = parse_manifest(wire)
                        self.assertIsNotNone(parsed)
                        if case['target'] is None or case['target'] in PROFILES:
                            self.assertEqual(write_manifest(parsed), wire)
                        else:
                            with self.assertRaisesRegex(ValueError, 'Unregistered Newt target'):
                                write_manifest(parsed)
                        self.assertEqual(parsed.matches(profile), profile.id in case['accepted'])
        for name, wire in invalid_wires():
            with self.subTest(name):
                self.assertIsNone(parse_manifest(wire))

    def test_default_x3_bench_plan_is_the_base_revision_plan(self):
        layout = x3_slots.decide(BENCH, (CROSSINK, NEWT))
        selection = [(offset, payload.hex()) for offset, payload in x3_slots.install_selection(layout, BENCH)]
        plan = {'layout': layout.report(BENCH), 'selection': selection}
        digest = hashlib.sha256(json.dumps(plan, sort_keys=True).encode()).hexdigest()
        # Captured from 692a76eb from the same records and app heads.
        self.assertEqual(digest, 'c94b03d7094fc17b93bd36ffec5c9664362b29a8066afea8c4e18c95c47a9d7d')
        self.assertEqual(layout, x3_slots.decide(BENCH, (CROSSINK, NEWT), profile=X3))

    def test_a4_profile_drives_the_offline_plan(self):
        own = image_for(VECTORS['images'][0], A4)
        third_party = image_for(VECTORS['images'][-1], A4)
        plan = x3_slots.decide(BENCH, (third_party, own), profile=A4)
        self.assertEqual(plan.newt_offset, A4.slots[1])
        self.assertEqual(plan.images[1].kind, 'newt')
        self.assertEqual(plan.other_offset, A4.slots[0])
        foreign = image_for(VECTORS['images'][2], A4)
        with self.assertRaisesRegex(x3_slots.Refused, 'another reader'):
            x3_slots.decide(BENCH, (foreign, own), profile=A4)

    def test_a4_publisher_and_cli_refuse_wrong_targets(self):
        image = image_for(VECTORS['images'][0], A4)
        receipt = {'variant': A4_VARIANT, 'image': IMAGE, 'target': A4.id, 'features': list(A4_FEATURES),
                   'dirty': False, 'build_id': VECTORS['build'], 'git_revision': VECTORS['build'].ljust(40, '0'),
                   'binary_sha256': hashlib.sha256(image).hexdigest(), 'firmware_version': VECTORS['version']}
        self.assertEqual(newt_manifest(image, receipt, A4), wire_for(A4.id, image))
        with self.assertRaisesRegex(ValueError, 'target receipt'):
            newt_manifest(image, {**receipt, 'target': X3.id}, A4)
        with self.assertRaisesRegex(ValueError, 'full Rust daily image'):
            newt_manifest(image, receipt)
        with tempfile.TemporaryDirectory(prefix='newt-a4-publish-') as directory:
            root = Path(directory)
            (root / 'image').write_bytes(image)
            (root / 'receipt').write_text(json.dumps(receipt))
            cmd = [sys.executable, '-B', str(ROOT / 'tools/update_publish.py'), 'newt', '--target', A4.id,
                   '--image', str(root / 'image'), '--receipt', str(root / 'receipt'), '--out', str(root / 'pair')]
            denied = subprocess.run([*cmd, '--format', '1'], capture_output=True, text=True)
            self.assertIn('format 1 is only for Xteink X3', denied.stderr)
            self.assertFalse((root / 'pair').exists())
            subprocess.run(cmd, capture_output=True, check=True)
            self.assertEqual((root / 'pair/newt.manifest').read_bytes(), wire_for(A4.id, image))
            self.assertEqual((root / 'pair/newt.bin').read_bytes(), image)


if __name__ == '__main__':
    unittest.main(verbosity=2)
