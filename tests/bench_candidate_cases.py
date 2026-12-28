"""Offline candidate identity/integrity cases for the injected BenchTests harness."""
import json
from pathlib import Path
import tempfile

import bench_candidate as candidate
from bench_flash_fixtures import APP1, BUILD, REVISION, app_bytes, make_candidate


class CandidateCases:
    def test_private_probe_requires_receipts_for_the_same_image(self):
        directory, pin, build, receipts, repack = self.private_candidate()
        self.assertEqual(candidate.Candidate(directory, pin, private_hub=True).build, build)
        with self.assertRaisesRegex(ValueError, 'clean matching identity receipt'):
            candidate.Candidate(directory, pin)
        receipts['gate-receipt.json']['binary_sha256'] = '0' * 64
        with self.assertRaisesRegex(ValueError, 'receipts must bind this image'):
            candidate.Candidate(directory, repack(), private_hub=True)

    def test_private_candidate_enforces_flash_ceiling(self):
        from code_health import ROOT
        from hub_inputs import LIMITS

        limits = json.loads((ROOT / LIMITS).read_text())
        hub, founder = limits['resources']['flash_bytes'], limits['founder_flash_bytes']
        self.assertLess(hub, founder)
        # A Founder image between the two ceilings passes; a DEV or fault-injection image there does not.
        directory, pin, build, _, _ = self.private_candidate(extra=hub, variant=candidate.HUB_FOUNDER_VARIANT)
        self.assertEqual(candidate.Candidate(directory, pin, private_hub=True).build, build)
        for variant, suffix, extra in ((candidate.HUB_VARIANT, '', hub), (candidate.HUB_VARIANT, '-adoption-cut', hub),
                                       (candidate.HUB_FOUNDER_VARIANT, '', founder)):
            with self.subTest(variant=variant, suffix=suffix):
                directory, pin, _, _, _ = self.private_candidate(extra=extra, variant=variant, suffix=suffix)
                with self.assertRaisesRegex(ValueError, 'exceeds the ceiling'):
                    candidate.Candidate(directory, pin, private_hub=True)

    def test_a_dev_hub_image_cannot_claim_the_founder_variant(self):
        for variant, features, suffix in (
                (candidate.HUB_FOUNDER_VARIANT, candidate.HUB_FEATURES, ''),
                (candidate.HUB_VARIANT, candidate.HUB_FOUNDER_FEATURES, ''),
                (candidate.HUB_FOUNDER_VARIANT, (*candidate.HUB_FOUNDER_FEATURES, 'hub-adoption-bench'), '-adoption-cut')):
            with self.subTest(variant=variant, features=features):
                directory, pin, _, _, _ = self.private_candidate(variant=variant, features=features, suffix=suffix)
                with self.assertRaisesRegex(ValueError, 'same feature set|Unexpected private Hub build ID'):
                    candidate.Candidate(directory, pin, private_hub=True)

    def private_candidate(self, extra=0, variant=candidate.HUB_VARIANT, features=None, suffix=None):
        """A private pack; the default is the fault-injection build of the Hub variant."""
        directory = Path(tempfile.mkdtemp(prefix='private-', dir=self.root))
        if suffix is None:
            suffix = '-adoption-cut' if variant == candidate.HUB_VARIANT else ''
        build = REVISION[:12] + suffix
        if features is None:
            features = (*candidate.PRIVATE_FEATURES[variant], *(['hub-adoption-bench'] if suffix else []))
        features = list(features)
        image = app_bytes(build, extra=extra)
        table = self.image.table[:0xc00]
        identity = {'variant': variant}
        files = {'firmware.bin': image, 'partitions.bin': table, 'gate.log': b'PASS\n'}
        receipts = {
            f'firmware-identity-{variant}.json': dict(variant=variant, git_revision=REVISION,
                dirty=False, build_id=build, features=features, resource_identity=identity,
                binary_sha256=candidate.sha(image)),
            f'code-health-{variant}.json': dict(identity=identity, flash_bytes=len(image),
                artifacts={'build/firmware.bin': candidate.sha(image),
                           'build/partitions.bin': candidate.sha(table)}),
            'gate-receipt.json': dict(revision=REVISION, exit=0, features=features,
                binary_sha256=candidate.sha(image), log_sha256=candidate.sha(files['gate.log'])),
        }

        def repack():
            all_files = files | {name: json.dumps(value).encode() for name, value in receipts.items()}
            for name, data in all_files.items():
                (directory / name).write_bytes(data)
            manifest = json.dumps(dict(revision=REVISION, flash={variant: len(image)},
                files={name: candidate.sha(data) for name, data in all_files.items()})).encode()
            (directory / 'manifest.json').write_bytes(manifest)
            return candidate.sha(manifest)

        return directory, repack(), build, receipts, repack

    def test_candidate_requires_the_one_build_identity(self):
        image = candidate.Candidate(self.root / 'candidate', self.pin)
        self.assertEqual(image.build, BUILD)
        self.assertIn(BUILD.encode() + b'\0', image.image)
        # A release image (Arduino metadata, no Git ID) or the old plain DEV ID.
        for name, other in (('release', 'arduino-version'), ('wrong-revision', 'abcdefabcdef')):
            with self.subTest(image=name):
                directory = self.root / name
                pin = make_candidate(directory, image=app_bytes(other))
                with self.assertRaisesRegex(ValueError, 'App build identity differs or is dirty'):
                    candidate.Candidate(directory, pin)
        for variant in ('default', 'dev-usb', 'regional'):
            with self.subTest(variant=variant):
                directory = self.root / variant
                pin = make_candidate(directory, variant=variant)
                with self.assertRaisesRegex(ValueError, 'clean matching identity receipt'):
                    candidate.Candidate(directory, pin)

    def test_legacy_regional_candidate_uses_its_own_receipt(self):
        directory = self.root / 'legacy'
        pin = make_candidate(directory, legacy=True)
        image = candidate.Candidate(directory, pin)
        self.assertEqual(image.build, REVISION[:12] + '-regional-experiment')

    def test_candidate_refuses_dirty_build_identity(self):
        # Include the clean string too, so only the dirty guard rejects it.
        image = app_bytes(BUILD + '-dirty', project=BUILD)
        directory = self.root / 'dirty'
        pin = make_candidate(directory, image=image)
        with self.assertRaisesRegex(ValueError, 'App build identity differs or is dirty'):
            candidate.Candidate(directory, pin)

    def test_candidate_requires_matching_image_receipt(self):
        directory = self.root / 'replaced'
        make_candidate(directory)
        # A valid replacement app, re-pinned by the manifest, but the original
        # clean identity receipt still names the original app.
        image = app_bytes(BUILD, extra=1)
        (directory / 'firmware.bin').write_bytes(image)
        manifest = json.loads((directory / 'manifest.json').read_bytes())
        manifest['files']['firmware.bin'] = candidate.sha(image)
        raw = json.dumps(manifest).encode()
        (directory / 'manifest.json').write_bytes(raw)
        with self.assertRaisesRegex(ValueError, 'App differs from identity receipt'):
            candidate.Candidate(directory, candidate.sha(raw))

    def test_candidate_integrity_guards(self):
        path = self.root / 'candidate/firmware.bin'
        valid = self.image
        path.write_bytes(path.read_bytes() + b'bad')
        with self.assertRaisesRegex(ValueError, 'hash differs'):
            candidate.Candidate(path.parent, self.pin)
        with self.assertRaisesRegex(ValueError, 'manifest identity'):
            candidate.Candidate(path.parent, '0' * 64)
        candidate.partition_layout(self.image.table[:0xc00])
        for at in (0, 2, 12, 23, 32, len(valid.image) - 1):
            with self.subTest(offset=at):
                image = bytearray(valid.image)
                image[at] ^= 1
                with self.assertRaises(ValueError):
                    candidate.validate_image(bytes(image), valid.build)
        for length in (0, candidate.USABLE + 1):
            with self.assertRaises(ValueError):
                candidate.write_span(APP1, length)
