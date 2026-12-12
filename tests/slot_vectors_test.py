#!/usr/bin/env python3
"""The Rust card installer and firmware switch held to the shared X3 slot
vectors (#362).

rust/tests/slot_vectors/vectors.rs checks the Rust rules that write flash on
the device (slot_installer/identity.rs, slot_installer.rs, update_card.rs)
against installer/test/x3-slot-vectors.json, the vectors tools/x3_slots.py and
the install page already pass. This flattens the vectors for it and runs it in
a scratch copy of rust/. Each negative control then breaks one rule there and
expects the named test to fail on the named vector, never to fail to compile.
"""
import importlib.util
import json
from pathlib import Path
import shutil
import sys
import tempfile
import time

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'tools'))
sys.path.insert(0, str(ROOT / 'tests'))
from gate_tier import negative_controls
from installer_test import OUTPUT as VECTORS
from device_profiles import PROFILES
from update_target_vectors import VECTORS as TARGET_VECTORS, image_for, invalid_wires, wire_for

IDENTITY = 'core/src/slot_installer/identity.rs'
DEVICE = 'salamander/device/x3.rs'
INSTALLER = 'core/src/slot_installer.rs'
CARD = 'core/src/update_card.rs'
SEMVER = 'core/src/update_manifest/semver.rs'
ONLINE_MOD = 'core/src/update_online.rs'
ONLINE_CHECK = 'core/src/update_online/check.rs'
OFFICIAL_RETURN = 'core/src/official_return.rs'
FIXED_NIGHTLY = 'if numeric(rest) && rest.len() == 10 { return true; }'
IMAGE, INSTALL, HEADS, SELECTIONS = ('image_check_matches_every_vector', 'card_install_accepts_only_intact_images',
                                     'slot_names_match_every_head', 'boot_and_switch_records_match_every_selection')
WRITE = 'card_install_writes_only_the_image'
RETURN = 'official_return::only_a_confirmed_matching_return_can_erase'
RETURN_OFFER = 'official_return::online_tests::latest_feed_only_issues_an_older_return_after_verified_staging'
POINTER_RULES = 'update_online::test_builds_tests::pointer_status_size_format_target_and_channel_rules_fail_closed'
READ_BOUND = 'update_online::loan_tests::consumer_can_mutate_same_client_between_reads'
UPDATE_HINT = 'update::paint::tests::older_offer_hint_recognizes_new_and_legacy_nightlies'
WRONG_DEVICE_TEXT = 'update::status::tests::wrong_device_result_names_the_reader'
DEVICE_MARKS = 'device_marks::device_marks_keep_other_devices_out_of_the_installer'
TESTS = 8
# (what breaks, file under rust/, its text, the broken text, the test that must fail, the vector it fails on)
CONTROLS = (
    ('an older hand-copied pair bypasses the return authorization', INSTALLER,
     'if order < 0 {', 'if order < 0 && false {', RETURN, 'official return'),
    ('a fixed-width nightly is not recognized for official return', SEMVER,
     FIXED_NIGHTLY, '', RETURN, 'official return'),
    ('the image magic is not checked', IDENTITY, "header[0] != 0xe9 || ", "", IMAGE, 'magic'),
    ('the chip id is not checked', IDENTITY, " || chip != I::IMAGE.chip_id", "", IMAGE, 'chip'),
    ('the device chip id is wrong', DEVICE, "chip_id: 5,", "chip_id: 9,", IMAGE, 'valid'),
    ('a segment may end past the slot', IDENTITY, "at + u64::from(length) > u64::from(slot_bytes) || ", "",
     IMAGE, 'truncated'),
    ('segment placement is not checked', IDENTITY, "length % 4 == 0 && (!mapped || u64::from(load % I::IMAGE.page_bytes) == data_at % u64::from(I::IMAGE.page_bytes))",
     "length % 4 == 0", IMAGE, 'mapped address off its data'),
    ('the device DROM mapped window misses the segment', DEVICE,
     "AddressRange { start: 0x3c00_0000, end: 0x3c80_0000 },",
     "AddressRange { start: 0x3c00_0000, end: 0x3c00_0001 },", IMAGE, 'mapped address off its data'),
    ('the checksum is not checked', IDENTITY, " || chunk[tail-1] != checksum", "", IMAGE, 'checksum'),
    ('the appended SHA-256 is not compared', IDENTITY, " && digest == stored", "", IMAGE, 'digest'),
    ('the digest may lie past the slot', IDENTITY, "digest_at + (if appended { 32 } else { 0 }) > u64::from(slot_bytes) || ",
     "", IMAGE, 'digest beyond slot'),
    ('a card file larger than the slot is accepted', INSTALLER, " || manifest.size > slot_bytes", "", INSTALL,
     'digest beyond slot'),
    ('the card install accepts a file without an intact image', INSTALLER,
     "hash) else { return InstallIssue::Image; };", "hash) else { return InstallIssue::None; };", INSTALL, 'chip'),
    ('a card file may end in bytes other than erased padding', INSTALLER,
     "if chunk[image..count].iter().any(|&byte| byte != 0xff) { return InstallIssue::Image; }", "", INSTALL,
     'extra data'),
    ('erased padding after a card image is refused', INSTALLER, "byte != 0xff", "byte != 0xff || true", INSTALL,
     'erased padding'),
    ('the card install writes the whole padded file', INSTALLER, "if !self.write(bytes, target)",
     "if !self.write(manifest.size, target)", WRITE, 'erased padding'),
    ('a name matches a longer project', CARD, 'b"CrossInk\\0"', 'b"CrossInk"', HEADS, 'crossink-prefix'),
    ('a foreign mark is treated as other firmware', CARD,
     'SlotImage::WrongDevice(TARGETS.into_iter().find(|target| mark == target.identity().mark))', 'SlotImage::Other',
     DEVICE_MARKS, 'foreign mark, matching chip'),
    ('an unknown Newt mark is treated as third-party firmware', CARD,
     'SlotImage::WrongDevice(TARGETS.into_iter().find(|target| mark == target.identity().mark))',
     'TARGETS.into_iter().find(|target| mark == target.identity().mark).map_or(SlotImage::Other, |target| SlotImage::WrongDevice(Some(target)))',
     DEVICE_MARKS, 'future mark, matching chip'),
    ('the installer skips the foreign mark check before chip validation', INSTALLER,
     'if source.read(0, &mut head) && let SlotImage::WrongDevice(target) = classify(&head) {',
     'if false && source.read(0, &mut head) && let SlotImage::WrongDevice(target) = classify(&head) {',
     DEVICE_MARKS, 'foreign target'),
    ('the installer ignores a format-2 manifest for another device', INSTALLER,
     'if newt && !manifest.target.matches_current() {',
     'if newt && matches!(manifest.target, crate::update_manifest::ManifestTarget::LegacyX3) && !manifest.target.matches_current() {',
     DEVICE_MARKS, 'tagged A4 / own mark'),
    ('a record with a bad CRC is followed', IDENTITY, "record.crc == ota_seq_crc(record.seq) && ", "", SELECTIONS,
     'bad-crc'),
    ('a pending record is followed', IDENTITY, "if records[followed].state != STATE_PENDING { return followed as i32; }",
     "return followed as i32;", SELECTIONS, 'pending'),
    ('a switch may take sequence 0xffffffff', IDENTITY, "if seq == u32::MAX { return OtaSelection::Exhausted; }", "",
     SELECTIONS, 'exhausted'),
)


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def flatten(vectors):
    """One tab-separated row per vector, in the order vectors.rs reads them."""
    rows = [('image', v['name'], v['hex'], v['slotBytes'], int(v['intact']), int(v['extraData']), v['length'])
            for v in vectors['images']]
    rows += [('head', v['name'], v['hex'], v['kind'], v['shown']) for v in vectors['heads']]
    for v in vectors['selections']:
        boot = '-' if v['boot'] is None else f"{v['boot']['record']}:{v['boot']['slot']}"
        select = [s if isinstance(s, str) else f"{s['into']}:{s['record']}" for s in v['select']]
        rows.append(('selection', v['name'], *v['records'], boot, *select))
    # Synthetic intact images exercise the real installer, not just SemVer.
    sys.path.insert(0, str(ROOT / 'rust/host/preview'))
    from update_fixtures import newt_image, manifest
    for version in ('0.5.1-dev.2611251500', '0.5.1-dev.20261125.1', '0.5.0', '0.5.0+changed'):
        image = newt_image(version)
        rows.append(('official', version, image.hex(), manifest(version, image).hex()))
    for profile in PROFILES.values():
        for image in TARGET_VECTORS['images']:
            data = image_for(image, profile)
            rows.append(('target-raw', image['name'], profile.id, image['kind'], image['raw'], data.hex()))
            for case in TARGET_VECTORS['manifests']:
                target = case['target']
                matches = profile.id in case['accepted']
                rows.append(('target-pair', f"{case['name']} / {image['name']}", profile.id,
                             target or '-', int(matches), image['pair'] if matches else 'wrong-device',
                             data.hex(), wire_for(target, data).hex()))
    rows.extend(('target-invalid', name, wire.hex()) for name, wire in invalid_wires())
    return ''.join('\t'.join(map(str, row)) + '\n' for row in rows)


def lib_test_binary(run, workspace, target, package, *, a4=False):
    """Compiles a crate's unit tests; a compiler error is a failure, never a control's kill."""
    wire = run.cargo(workspace, target, 'test', '-p', package, '--lib', '--no-run',
                     *(('--features', 'salamander-device/a4') if a4 else ()),
                     '--message-format=json')
    outputs = [row['executable'] for row in map(json.loads, wire.splitlines())
               if row.get('reason') == 'compiler-artifact' and row.get('executable')
               and row['target']['name'] == package.replace('-', '_')]
    if len(outputs) != 1:
        raise RuntimeError(f'one compiled {package} unit test executable required')
    return outputs[0]


def lib_control(run, workspace, target, support, name, source, good, bad, package, test, *, a4=False):
    path = workspace / source
    text = path.read_text()
    support.require(text.count(good) == 1, f'lib control "{name}": anchor not in rust/{source} exactly once')
    path.write_text(text.replace(good, bad))
    try:
        binary = lib_test_binary(run, workspace, target, package, a4=a4)
        number = len(run.commands)
        try:
            run.run([binary, test, '--exact'], workspace)
        except RuntimeError:
            stdout = (run.output / f'{number:03d}.stdout').read_text()
            support.require('test result: FAILED.' in stdout,
                            f'lib control "{name}": {package}::{test} must fail at runtime')
        else:
            raise RuntimeError(f'lib control "{name}": {package}::{test} passed with the rule broken')
    finally:
        path.write_text(text)
    print(f'PASS control: {package}::{test} fails when {name}', flush=True)


def online_pointer_controls(run, workspace, target, support):
    """Negative controls for online pointer format-2, target match, declared oversize, and A4 return floor."""
    lib_control(run, workspace, target, support,
                'online pointer accepts format-1 manifest on X3', ONLINE_CHECK,
                'let crate::update_manifest::ManifestTarget::Tagged(target) = manifest.target else { return OnlineCheck::WrongFile; };',
                'let target = manifest.target.known();',
                'newt-core', RETURN_OFFER)
    lib_control(run, workspace, target, support,
                'online pointer ignores wrong target', ONLINE_CHECK,
                'if !manifest.target.matches_current() { return OnlineCheck::WrongDevice(target); }',
                'let _ = target;',
                'newt-core', RETURN_OFFER)
    lib_control(run, workspace, target, support,
                'online pointer ignores declared oversize Content-Length', ONLINE_CHECK,
                'if head.status != 200 || head.length > crate::update_manifest::MAX_BYTES as i64 {',
                'if head.status != 200 {',
                'newt-core', POINTER_RULES)
    lib_control(run, workspace, target, support,
                'body reader stops shrinking slice to remaining budget plus one', ONLINE_MOD,
                'let got = http.read(&mut buffer[..want], clock);',
                'let _ = want; let got = http.read(buffer, clock);',
                'newt-core', READ_BOUND)
    lib_control(run, workspace, target, support,
                'A4 official return floor drops to 0.5.0', OFFICIAL_RETURN,
                'salamander_device::Target::A4 => c"0.15.0",',
                'salamander_device::Target::A4 => c"0.5.0",',
                'newt-core', RETURN_OFFER, a4=True)


def nightly_format_controls(run, workspace, target, support):
    """Removing the fixed-width dev.<10> form from semver2_is_nightly must break both the official-return
    Check offer and the Update page's nightly hint."""
    path = workspace / SEMVER
    text = path.read_text()
    support.require(text.count(FIXED_NIGHTLY) == 1, f'nightly control anchor is not in rust/{SEMVER} exactly once')
    path.write_text(text.replace(FIXED_NIGHTLY, ''))
    try:
        for package, test in (('newt-core', RETURN_OFFER), ('newt-device-ui', UPDATE_HINT)):
            binary = lib_test_binary(run, workspace, target, package)
            number = len(run.commands)
            try:
                run.run([binary, test, '--exact'], workspace)
            except RuntimeError:
                stdout = (run.output / f'{number:03d}.stdout').read_text()
                support.require('test result: FAILED.' in stdout,
                                f'nightly control: {package}::{test} must fail at runtime')
            else:
                raise RuntimeError(f'nightly control: {package}::{test} passed without dev.<10>')
            print(f'PASS control: {package}::{test} fails when fixed-width dev.<10> is removed', flush=True)
    finally:
        path.write_text(text)


def test_binary(run, workspace, target, *, a4=False):
    """Compiles the test; a compiler error is a failure, never a control's kill."""
    wire = run.cargo(workspace, target, 'test', '-p', 'newt-core', '--test', 'slot_vectors', '--no-run',
                     *(('--features', 'salamander-device/a4') if a4 else ()),
                     '--message-format=json')
    outputs = [row['executable'] for row in map(json.loads, wire.splitlines())
               if row.get('reason') == 'compiler-artifact' and row.get('executable')
               and row['target']['name'] == 'slot_vectors']
    if len(outputs) != 1:
        raise RuntimeError('one compiled slot_vectors test executable required')
    return outputs[0]


def control(run, workspace, target, support, name, source, good, bad, test, vector, *, a4=False):
    path = workspace / source
    text = path.read_text()
    support.require(text.count(good) == 1, f'control "{name}": its anchor is not in rust/{source} exactly once')
    path.write_text(text.replace(good, bad))
    try:
        binary = test_binary(run, workspace, target, a4=a4)
        number = len(run.commands)
        try:
            run.run([binary, test, '--exact'], workspace)
        except RuntimeError:
            stdout = (run.output / f'{number:03d}.stdout').read_text()
            # Each mismatch line starts with its vector's name.
            failed = any(line.startswith(f'{vector}: ') for line in stdout.splitlines())
            support.require('test result: FAILED.' in stdout and failed,
                            f'control "{name}": {test} must fail on the {vector} vector')
        else:
            raise RuntimeError(f'control "{name}": {test} passed with the rule broken')
    finally:
        path.write_text(text)
    print(f'PASS control: {test} fails on {vector} when {name}', flush=True)


def main():
    support = load('slot_vectors_support', ROOT / 'rust/tests/inflate/run_support.py')
    support.install_signal_handlers()
    scratch = ROOT / '.build/slot-vectors'
    scratch.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='run-', dir=scratch) as directory:
        output = Path(directory)
        workspace = output / 'rust'
        shutil.copytree(ROOT / 'rust', workspace, ignore=shutil.ignore_patterns('target', '__pycache__'))
        vectors = output / 'vectors.tsv'
        vectors.write_text(flatten(json.loads(VECTORS.read_text())))
        (output / 'logs').mkdir()
        # Wall-clock safety cap under parallel CI contention; CPU budget stays in gate-cpu-budgets.json.
        run = support.Run(output / 'logs', support.verify_tools(), time.monotonic() + 600)
        run.env.update(RUSTFLAGS='-Dwarnings -Ccodegen-units=1', NEWT_SLOT_VECTORS=str(vectors))
        target = output / 'target'
        try:
            result = run.run([test_binary(run, workspace, target)], workspace)
            support.require(f'test result: ok. {TESTS} passed; 0 failed; 0 ignored' in result,
                            f'all {TESTS} slot vector tests ran and passed')
            result = run.run([test_binary(run, workspace, target, a4=True), DEVICE_MARKS, '--exact'], workspace)
            support.require('test result: ok. 1 passed; 0 failed; 0 ignored' in result,
                            'A4 recognizes its own mark and refuses the X3 mark before any erase')
            print('PASS X3 and A4 device marks and cross-device write refusal', flush=True)
            for package, tests, a4 in (
                ('newt-core', (RETURN_OFFER, POINTER_RULES), False),
                ('newt-core', (RETURN_OFFER, POINTER_RULES), True),
                ('newt-device-ui', (UPDATE_HINT, WRONG_DEVICE_TEXT), False),
            ):
                binary = lib_test_binary(run, workspace, target, package, a4=a4)
                for test in tests:
                    out = run.run([binary, test, '--exact'], workspace)
                    support.require('test result: ok. 1 passed; 0 failed; 0 ignored' in out,
                                    f'{package}::{test} ran and passed')
            print(f'PASS Rust slot rules match {VECTORS.relative_to(ROOT)}', flush=True)
            if negative_controls(__file__):
                # A broken rule can leave a value unused; only the test may kill it.
                run.env['RUSTFLAGS'] = '-Ccodegen-units=1'
                for row in CONTROLS:
                    control(run, workspace, target, support, *row)
                control(run, workspace, target, support, 'the A4 accepts a legacy manifest', INSTALLER,
                        'if newt && !manifest.target.matches_current() {',
                        'if newt && !matches!(manifest.target, crate::update_manifest::ManifestTarget::LegacyX3) && !manifest.target.matches_current() {',
                        DEVICE_MARKS, 'legacy / own mark', a4=True)
                online_pointer_controls(run, workspace, target, support)
                nightly_format_controls(run, workspace, target, support)
        except RuntimeError:
            for log in sorted((output / 'logs').glob('*.std*'))[-2:]:
                print(log.read_text(), file=sys.stderr, end='')
            raise


if __name__ == '__main__':
    main()
