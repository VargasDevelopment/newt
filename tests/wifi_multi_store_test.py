#!/usr/bin/env python3
"""NEWT-450 Phase 1 multi-network Wi-Fi core store & SD/NVS router tests and negative controls.

Runs newt-core's multi-network unit tests (default + multi-wifi features) and
newt-native-storage's real ReadingStateRouter + FAT model harness (`wifi_multi_router`)
in a scratch copy of rust/. Each negative control breaks one safeguard rule and
proves the named test fails on its exact assertion witness.
"""
import importlib.util
import json
from pathlib import Path
import sys
import tempfile
import time

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'tools'))
import optional_dependencies
from gate_tier import negative_controls

CORE_TESTS = 40
ROUTER_TESTS = 10

# (label, package, features, target_flag, test_name, witness, edits: tuple[(rel_path, good, bad)])
CONTROLS = (
    (
        'bypassed durable restore',
        'newt-native-storage',
        'multi-wifi',
        ('--test', 'wifi_multi_router'),
        'cold_boot_durable_restore_recovers_persisted_slot_from_disk',
        'cold-boot durable restore failed',
        ((
            'core/src/wifi_network_store/multi/ops.rs',
            '        Load::Loaded(record) => {\n'
            '            report.record = RecordLoad::Loaded;\n'
            '            record.sealed\n'
            '        }',
            '        Load::Loaded(_record) => {\n'
            '            report.record = RecordLoad::Loaded;\n'
            '            SealedWifiNetwork::default()\n'
            '        }',
        ),),
    ),
    (
        'skipped tombstone A/B mirroring',
        'newt-native-storage',
        'multi-wifi',
        ('--test', 'wifi_multi_router'),
        'mirrored_tombstone_prevents_revival_over_fat_router',
        'tombstone was not mirrored to both A/B slots',
        ((
            'core/src/durable.rs',
            '        let Some(second_target) = mirror_target else {\n'
            '            return Commit::Saved;\n'
            '        };\n'
            '        stamp(&mut encoded, first_seq.wrapping_add(1));\n'
            '        commit_bytes(\n'
            '            transaction.0,\n'
            '            SLOT_KEYS[second_target],\n'
            '            &encoded,\n'
            '            &mut slots.bytes[second_target],\n'
            '        )',
            '        let _ = mirror_target;\n'
            '        Commit::Saved',
        ),),
    ),
    (
        'accepted buffered unconfirmed read-back',
        'newt-core',
        'multi-wifi',
        ('--lib',),
        'wifi_network_store::multi::tests::buffered_unconfirmed_readback_is_never_reported_as_saved',
        'buffered unconfirmed read-back was accepted as Saved',
        ((
            'core/src/wifi_network_store/multi.rs',
            '    if session_lost || !card.readback_durable() || card.card_session() != Some(expected_session) {\n'
            '        return WifiCommit::Unconfirmed;\n'
            '    }\n'
            '    let observed = load_wifi_slot_raw(card, index);',
            '    if session_lost || card.card_session() != Some(expected_session) {\n'
            '        return WifiCommit::Unconfirmed;\n'
            '    }\n'
            '    let observed = load_wifi_slot_raw(card, index);',
        ),),
    ),
    (
        'cross-slot AAD bypass',
        'newt-core',
        'multi-wifi',
        ('--lib',),
        'wifi_network_store::multi::tests::cross_slot_swap_rejected_by_version_and_per_index_aad',
        'cross-slot AAD bypass accepted patched slot-1 ciphertext at slot 2',
        ((
            'core/src/wifi_network_store/multi.rs',
            'pub fn associated_for(index: WifiSlotIndex, network: bool) -> [u8; 12] {\n'
            '    let mut header = [0; 12];\n'
            '    put32(&mut header, 0, MAGIC);\n'
            '    put32(&mut header, 4, index.version_word());\n'
            '    put32(&mut header, 8, u32::from(network));\n'
            '    header\n'
            '}',
            'pub fn associated_for(_index: WifiSlotIndex, network: bool) -> [u8; 12] {\n'
            '    let mut header = [0; 12];\n'
            '    put32(&mut header, 0, MAGIC);\n'
            '    put32(&mut header, 4, VERSION);\n'
            '    put32(&mut header, 8, u32::from(network));\n'
            '    header\n'
            '}',
        ),),
    ),
    (
        'extra Wi-Fi namespace newt_net7 falling through to NVS',
        'newt-native-storage',
        'multi-wifi',
        ('--test', 'wifi_multi_router'),
        'router_routes_wifi_extras_and_hint_to_sd_and_blocks_near_matches_from_nvs',
        'missing SD file data/newt-sd/Newt/State/newt-net7.nrs',
        (
            (
                'core/src/reading_state_namespace.rs',
                "            && (b'1'..=b'7').contains(&bytes[8]))",
                "            && (b'1'..=b'6').contains(&bytes[8]))",
            ),
            (
                'core/src/reading_state_namespace.rs',
                '    name.as_bytes().starts_with(b"newt_net")',
                '    name != "newt_net7" && name.as_bytes().starts_with(b"newt_net")',
            ),
        ),
    ),
    (
        'near-match Wi-Fi namespace falling through to NVS',
        'newt-native-storage',
        'multi-wifi',
        ('--test', 'wifi_multi_router'),
        'router_routes_wifi_extras_and_hint_to_sd_and_blocks_near_matches_from_nvs',
        'near-match newt_net0 must fail closed',
        ((
            'native-storage/src/reading_state.rs',
            '            if newt_core::reading_state_namespace::MULTI_WIFI_ENABLED\n'
            '                && newt_core::reading_state_namespace::wifi_reserved_namespace(namespace)\n'
            '            {\n'
            '                return StorageOpen::Failed;\n'
            '            }',
            '            let _ = namespace;',
        ),),
    ),
    (
        'malformed key in empty group regenerated as missing',
        'newt-core',
        'multi-wifi',
        ('--lib',),
        'wifi_network_store::multi::tests::malformed_key_in_empty_group_is_refused_without_regeneration',
        'malformed key must never be regenerated',
        ((
            'core/src/wifi_network_store/multi.rs',
            '        BlobRead::Present(n) if n != 32 && durable => {\n'
            '            key.clear(wipe);\n'
            '            WifiKeyReadStatus::Malformed\n'
            '        }',
            '        BlobRead::Present(n) if n != 32 && durable => {\n'
            '            key.clear(wipe);\n'
            '            WifiKeyReadStatus::Missing\n'
            '        }',
        ),),
    ),
    (
        'extra networks share legacy key so legacy Forget loses extras on rollback',
        'newt-native-storage',
        'multi-wifi',
        ('--test', 'wifi_multi_router'),
        'cold_boot_eight_networks_legacy_rollback_and_hint_over_fat_router',
        'legacy forget must not lose extra networks',
        ((
            'core/src/wifi_network_store/multi.rs',
            '            Self::Primary => KEY_NAME,\n'
            '            Self::Extra => EXTRA_KEY_NAME,',
            '            Self::Primary => KEY_NAME,\n'
            '            Self::Extra => KEY_NAME,',
        ),),
    ),
)


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def compile_test_binary(run, workspace, target, package, features, target_flag):
    args = ['test', '-p', package, *target_flag, '--no-run', '--message-format=json']
    if features:
        args.extend(['--features', features])
    wire = run.cargo(workspace, target, *args)
    expected_kind = 'lib' if target_flag == ('--lib',) else 'test'
    expected_name = package.replace('-', '_') if target_flag == ('--lib',) else target_flag[1]
    outputs = [
        row['executable']
        for row in map(json.loads, wire.splitlines())
        if row.get('reason') == 'compiler-artifact'
        and row.get('executable')
        and expected_kind in row['target']['kind']
        and row['target']['name'] == expected_name
    ]
    if len(outputs) != 1:
        raise RuntimeError(f'one compiled test executable required for {package} {target_flag}')
    return outputs[0]


def run_control(run, workspace, target, support, label, package, features, target_flag, test_name, witness, edits):
    originals = []
    for rel_path, good, bad in edits:
        path = workspace / rel_path
        text = path.read_text()
        support.require(text.count(good) == 1, f'control "{label}": anchor not unique in rust/{rel_path}')
        originals.append((path, text))
    try:
        for (path, _), (_, good, bad) in zip(originals, edits):
            path.write_text(path.read_text().replace(good, bad, 1))
        binary = compile_test_binary(run, workspace, target, package, features, target_flag)
        number = len(run.commands)
        try:
            run.run([binary, test_name, '--exact'], workspace)
        except RuntimeError:
            stdout = (run.output / f'{number:03d}.stdout').read_text()
            support.require(
                'test result: FAILED. 0 passed; 1 failed' in stdout
                and 'panicked at' in stdout
                and witness in stdout,
                f'control "{label}": {test_name} must fail with witness {witness!r}, got:\n{stdout}',
            )
        else:
            raise RuntimeError(f'control "{label}": {test_name} passed with the rule broken')
    finally:
        for path, text in reversed(originals):
            path.write_text(text)
    print(f'PASS control: {test_name} fails on {label}', flush=True)


def main():
    support = load('wifi_multi_support', ROOT / 'rust/tests/inflate/run_support.py')
    support.install_signal_handlers()
    scratch = ROOT / '.build/wifi-multi-store'
    scratch.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='run-', dir=scratch) as directory:
        output = Path(directory)
        workspace = output / 'rust'
        optional_dependencies.copy_rust(ROOT / 'rust', workspace)
        (output / 'logs').mkdir()
        run = support.Run(output / 'logs', support.verify_tools(), time.monotonic() + 600)
        run.env['CARGO_INCREMENTAL'] = '1'
        run.env['RUSTFLAGS'] = '-Dwarnings -Ccodegen-units=1'
        target = output / 'target'
        try:
            for features in ('', 'multi-wifi'):
                core_bin = compile_test_binary(run, workspace, target, 'newt-core', features, ('--lib',))
                res = run.run([core_bin, 'wifi_network_store::multi::'], workspace)
                support.require(
                    f'test result: ok. {CORE_TESTS} passed; 0 failed; 0 ignored' in res,
                    f'all {CORE_TESTS} multi-network unit tests must pass (features={features!r})',
                )
                ns_res = run.run([core_bin, 'reading_state_namespace::tests::'], workspace)
                support.require(
                    'test result: ok. 4 passed; 0 failed; 0 ignored' in ns_res,
                    f'all 4 namespace routing unit tests must pass (features={features!r})',
                )
            router_bin = compile_test_binary(
                run, workspace, target, 'newt-native-storage', 'multi-wifi', ('--test', 'wifi_multi_router'),
            )
            router_res = run.run([router_bin], workspace)
            support.require(
                f'test result: ok. {ROUTER_TESTS} passed; 0 failed; 0 ignored' in router_res,
                f'all {ROUTER_TESTS} wifi_multi_router tests must pass',
            )
            print(
                f'PASS multi-network Wi-Fi core store ({CORE_TESTS} unit) + FAT router ({ROUTER_TESTS} integration)',
                flush=True,
            )
            if negative_controls(__file__):
                run.env['RUSTFLAGS'] = '-Ccodegen-units=1'
                for row in CONTROLS:
                    run_control(run, workspace, target, support, *row)
        except RuntimeError:
            for log in sorted((output / 'logs').glob('*.std*'))[-2:]:
                print(log.read_text(), file=sys.stderr, end='')
            raise


if __name__ == '__main__':
    main()
