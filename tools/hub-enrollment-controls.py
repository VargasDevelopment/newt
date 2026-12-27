#!/usr/bin/env python3
"""Synthetic negative controls for the first-reader request and retry owner."""
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

import hub_workspace

ROOT = Path(__file__).resolve().parents[1]


def main():
    build = ROOT / '.build'
    build.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='hub-enrollment-controls-', dir=build) as scratch:
        tree = Path(scratch)
        firmware = tree / 'worktrees/firmware'
        shutil.copytree(ROOT / 'rust', firmware / 'rust')
        toolchain = ROOT / '.toolchain/rust'
        env = {**os.environ, 'CARGO_HOME': str(toolchain / 'cargo-home'),
               'RUSTC': str(toolchain / 'toolchain/bin/rustc'),
               'CARGO_TARGET_DIR': str(tree / 'target')}

        hub_workspace.configure(ROOT, firmware / 'rust', env)

        def run():
            return subprocess.run([str(toolchain / 'toolchain/bin/cargo'), 'test', '--offline', '--locked',
                                   '--manifest-path', str(firmware / 'rust/Cargo.toml'),
                                   '-p', 'newt-native-storage', '--features', 'hub',
                                   '--test', 'hub_enrollment', '--test', 'hub_public_setup'],
                                  cwd=firmware, env=env, text=True, capture_output=True)

        good = run()
        if good.returncode:
            raise SystemExit(good.stdout + good.stderr)
        print('PASS enrollment baseline', flush=True)
        controls = [
            ('native-storage/src/hub_enrollment.rs',
             '    if !file.commit() {\n        return false;\n    }\n    verify_v2_slot(file, slot, sequence, request, sector)',
             '    let _ = file.commit();\n    let _ = (slot, sequence, request, sector);\n    true',
             'enrollment_failed_sync_is_unconfirmed_even_when_fat_reads_the_written_bytes'),
            ('native-storage/src/hub_enrollment.rs', 'if sector[SUM..] != sum {', 'if false && sector[SUM..] != sum {',
             'enrollment_reads_back_only_the_exact_durable_request_after_a_cold_boot'),
            ('native-storage/src/hub_enrollment.rs',
             'Some(None) => load_v1(&mut file, output, sector),',
             'Some(None) => EnrollmentLoad::Empty,',
             'nhe1_reads_transparently_and_migrates_atomically_to_nhe2_through_every_cut'),
            ('native-storage/src/hub_enrollment.rs',
             '        // Legacy NHE1 file in [1,024 .. 4,608): extend without touching NHE1,\n'
             '        // write disjoint NHE2 slot 1 first, then mirror into slot 0.\n'
             '        (true, 1, 1)',
             '        (true, 0, 1)',
             'nhe1_reads_transparently_and_migrates_atomically_to_nhe2_through_every_cut'),
            ('native-storage/src/hub_enrollment.rs',
             '                (false, 1 - slot, sequence.wrapping_add(1))',
             '                (false, slot, sequence.wrapping_add(1))',
             'nhe2_round_trips_suite2_requests_and_survives_single_slot_corruption'),
            ('native-storage/src/hub_enrollment.rs',
             '    if version != VERSION_V2 {\n        return Some(SlotKind::Newer);\n    }',
             '    if version != VERSION_V2 {\n        return Some(SlotKind::EmptyOrCorrupt);\n    }',
             'nhe2_refuses_newer_version_and_recovers_from_partial_extension'),
            ('firmware/hub_public_setup.rs', 'body.starts_with(payload)', 'true',
             'saved_envelope_is_bound_to_the_bootstrap_grant_genesis_and_official_profile'),
            ('firmware/hub_public_setup.rs', 'Operation::SetupPublicFirst, &[0; 32]', 'Operation::SetupReconcile, &[0; 32]',
             'enrollment_possession_signature_binds_operation_origin_grant_collection_and_payload'),
            ('firmware/hub_public_setup.rs', 'pass.post_response("/v1/setup/public-first", request,',
             'pass.post_response("/v1/setup/public-first", b"different request",',
             'retries_are_exact_and_bounded_and_the_final_lost_reply_is_reconciled'),
        ]
        for name, old, new, case in controls:
            path = firmware / 'rust' / name
            original = path.read_text()
            assert original.count(old) == 1, (name, old)
            try:
                path.write_text(original.replace(old, new))
                result = run()
            finally:
                path.write_text(original)
            if result.returncode == 0 or f'{case} ... FAILED' not in result.stdout:
                raise SystemExit(f'MISS control {case}\n{result.stdout}\n{result.stderr}')
            print(f'PASS control: {case}', flush=True)


if __name__ == '__main__':
    main()
