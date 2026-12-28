#!/usr/bin/env python3
"""Bench-only USB SD maintenance (NEWT-438) tests and negative controls.

Runs rust/tests/dev_sd_maint/maint.rs in a scratch copy of rust/ with
`--features dev-usb-sd-maint`. Each negative control breaks one security or
integrity rule there and proves the named test fails on an assertion.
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

BINARY = 'dev_sd_maint'
TESTS = 7

# (what breaks, file under rust/core/src, good text, broken text, test that must fail)
CONTROLS = (
    ('newt-net.nrs denylist removed from SDGET', 'dev_sd_maint/policy.rs',
     '    if is_wifi_creds_path(rel) {\n        return true;\n    }\n',
     '',
     'sdget_refuses_hard_secret_denylist_and_traversal'),
    ('Newt/Sync/ allowed in SDGET', 'dev_sd_maint/policy.rs',
     '    if is_secret_denied_read(rel) {\n        return Err(PathError::Forbidden);\n    }\n',
     '    if rel.starts_with("Newt/Sync/") {\n        return write_card_path(rel, out);\n    }\n    if is_secret_denied_read(rel) {\n        return Err(PathError::Forbidden);\n    }\n',
     'sdget_refuses_hard_secret_denylist_and_traversal'),
    ('.epub denylist removed from SDGET', 'dev_sd_maint/policy.rs',
     '    rel.len() >= 5 && rel.as_bytes()[rel.len() - 5..].eq_ignore_ascii_case(b".epub")',
     '    false',
     'sdget_refuses_hard_secret_denylist_and_traversal'),
    ('newt-net.nrs denylist removed from SDRM', 'dev_sd_maint/policy.rs',
     '    if is_secret_denied_remove(rel) {\n        return Err(PathError::Forbidden);\n    }\n',
     '',
     'sdrm_refuses_wifi_creds_device_settings_and_disallowed_paths'),
    ('SDRM SHA-256 mismatch check removed', 'dev_sd_maint.rs',
     '        if actual != expected {\n            return Err(Refused::HashMismatch);\n        }\n',
     '        let _ = (actual, expected);\n',
     'sdrm_requires_exact_sha256_match_and_verifies_missing'),
    ('SDRM post-remove missing verification removed', 'dev_sd_maint.rs',
     '        match self\n            .card\n            .stat(cstr(&self.scratch[target_start..target_end]))\n            .map_err(|code| Refused::RemoveUncertain("verify", code))?\n        {\n            Stat::Missing => {}\n            Stat::File(_) | Stat::Folder | Stat::Other => {\n                return Err(Refused::RemoveUncertain("verify", 0));\n            }\n        }\n',
     '',
     'sdrm_requires_exact_sha256_match_and_verifies_missing'),
    ('SDRM post-remove verify stat error downgraded to card error', 'dev_sd_maint.rs',
     '            .map_err(|code| Refused::RemoveUncertain("verify", code))?\n',
     '            .map_err(|code| Refused::Card("stat", code))?\n',
     'sdrm_requires_exact_sha256_match_and_verifies_missing'),
    ('SDRM post-remove OK reply made interruptible', 'dev_sd_maint.rs',
     '        self.answer(format_args!("OK"))\n',
     '        self.answer_bounded(started, RM_DEADLINE_MS, format_args!("OK"))\n',
     'sdrm_requires_exact_sha256_match_and_verifies_missing'),
    ('SDGET 65536-byte streaming cap removed', 'dev_sd_maint.rs',
     '    if let Some(cap) = max_bytes {\n        if next > cap {\n            return Err(Refused::TooLarge);\n        }\n    }\n',
     '',
     'sdget_streams_verified_bytes_and_sha256_up_to_cap'),
    ('premature EOF size check removed (shared SDGET/SDRM)', 'dev_sd_maint.rs',
     '    if total != expected_size {\n        return Err(Refused::SizeMismatch);\n    }\n',
     '',
     'sdrm_requires_exact_sha256_match_and_verifies_missing'),
    ('SDRM PUT recovery marker check removed', 'dev_sd_maint.rs',
     '        self.check_recovery(target_start, target_end)?;\n',
     '',
     'sdrm_requires_exact_sha256_match_and_verifies_missing'),
    ('SDMAINT physical takeover admission check removed', 'dev_sd_maint.rs',
     '    if !facts.writes_allowed || !facts.display_ready || facts.physical_takeover {',
     '    if !facts.writes_allowed || !facts.display_ready {',
     'interruption_and_protocol_boundaries_close_handles_and_cancel'),
    ('FatFs ~ short-alias rejection removed', 'dev_sd_maint/policy.rs',
     "            && !matches!(b, b'<' | b'>' | b':' | b'\"' | b'/' | b'\\\\' | b'|' | b'?' | b'*' | b'~')",
     "            && !matches!(b, b'<' | b'>' | b':' | b'\"' | b'/' | b'\\\\' | b'|' | b'?' | b'*')",
     'sdget_refuses_hard_secret_denylist_and_traversal'),
    ('.. traversal rejection removed', 'dev_sd_maint/policy.rs',
     '    if name.is_empty() || name.len() > 255 || name == b"." || name == b".." {\n        return false;\n    }\n    if name.windows(2).any(|pair| pair == b"..") {\n        return false;\n    }',
     '    if name.is_empty() || name.len() > 255 || name == b"." {\n        return false;\n    }',
     'sdget_refuses_hard_secret_denylist_and_traversal'),
    ('pre-unlink takeover check removed from SDRM', 'dev_sd_maint.rs',
     '        if let Some(reason) = self.op_interruption(started, RM_DEADLINE_MS) {\n            return Err(Refused::Abandoned(reason));\n        }\n        self.card\n            .remove(cstr(&self.scratch[target_start..target_end]))',
     '        self.card\n            .remove(cstr(&self.scratch[target_start..target_end]))',
     'interruption_and_protocol_boundaries_close_handles_and_cancel'),
    ('SDRM device deadline check removed', 'dev_sd_maint.rs',
     '        let elapsed = self.wire.now().wrapping_sub(started) >= deadline_ms;',
     '        let _ = (started, deadline_ms);\n        let elapsed = false;',
     'interruption_and_protocol_boundaries_close_handles_and_cancel'),
)


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def test_binary(run, workspace, target):
    wire = run.cargo(
        workspace, target, 'test', '-p', 'newt-core', '--features', 'dev-usb-sd-maint',
        '--test', BINARY, '--no-run', '--message-format=json',
    )
    outputs = [
        row['executable'] for row in map(json.loads, wire.splitlines())
        if row.get('reason') == 'compiler-artifact' and row.get('executable')
        and row['target']['name'] == BINARY
    ]
    if len(outputs) != 1:
        raise RuntimeError(f'one compiled {BINARY} test executable required')
    return outputs[0]


def control(run, workspace, target, support, name, source, good, bad, test):
    path = workspace / 'core/src' / source
    text = path.read_text()
    support.require(text.count(good) == 1,
                    f'control "{name}": its anchor is not in rust/core/src/{source} exactly once')
    path.write_text(text.replace(good, bad))
    try:
        binary = test_binary(run, workspace, target)
        number = len(run.commands)
        try:
            run.run([binary, test, '--exact'], workspace)
        except RuntimeError:
            stdout = (run.output / f'{number:03d}.stdout').read_text()
            support.require(
                'test result: FAILED. 0 passed; 1 failed' in stdout and 'panicked at' in stdout,
                f'control "{name}": {test} must fail on an assertion',
            )
        else:
            raise RuntimeError(f'control "{name}": {test} passed with the rule broken')
    finally:
        path.write_text(text)
    print(f'PASS control: {test} fails when {name}', flush=True)


def main():
    support = load('dev_sd_maint_support', ROOT / 'rust/tests/inflate/run_support.py')
    support.install_signal_handlers()
    scratch = ROOT / '.build/dev-sd-maint'
    scratch.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='run-', dir=scratch) as directory:
        output = Path(directory)
        workspace = output / 'rust'
        optional_dependencies.copy_rust(ROOT / 'rust', workspace)
        (output / 'logs').mkdir()
        run = support.Run(output / 'logs', support.verify_tools(), time.monotonic() + 600)
        run.env['RUSTFLAGS'] = '-Dwarnings -Ccodegen-units=1'
        target = output / 'target'
        try:
            result = run.run([test_binary(run, workspace, target)], workspace)
            support.require(
                f'test result: ok. {TESTS} passed; 0 failed; 0 ignored' in result,
                f'all {TESTS} {BINARY} tests ran and passed',
            )
            # Also compile and run the real Bridge harness with dev-usb-sd-maint enabled.
            bridge_wire = run.cargo(
                workspace, target, 'test', '-p', 'newt-core', '--features', 'dev-usb-sd-maint',
                '--test', 'dev_usb_live_capture', '--no-run', '--message-format=json',
            )
            bridge_bins = [
                row['executable'] for row in map(json.loads, bridge_wire.splitlines())
                if row.get('reason') == 'compiler-artifact' and row.get('executable')
                and row['target']['name'] == 'dev_usb_live_capture'
            ]
            support.require(len(bridge_bins) == 1, 'one compiled dev_usb_live_capture binary required')
            bridge_result = run.run([bridge_bins[0]], workspace)
            support.require(
                'test result: ok. 9 passed; 0 failed; 0 ignored' in bridge_result,
                'real Bridge harness with dev-usb-sd-maint enabled must pass all 9 tests',
            )
            print('PASS bench-only USB SD maintenance enforces allowlists, secret denylists and hash-pinned removal',
                  flush=True)
            if negative_controls(__file__):
                run.env['RUSTFLAGS'] = '-Ccodegen-units=1'
                for row in CONTROLS:
                    control(run, workspace, target, support, *row)
        except RuntimeError:
            for log in sorted((output / 'logs').glob('*.std*'))[-2:]:
                print(log.read_text(), file=sys.stderr, end='')
            raise


if __name__ == '__main__':
    main()
