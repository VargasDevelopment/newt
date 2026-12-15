#!/usr/bin/env python3
"""Active-device reporting. Mutate one rule at a time in a scratch checkout."""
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
from gate_tier import negative_controls

ENGINE = 'activity_reporting.rs'
PAYLOAD = 'activity_reporting/payload.rs'
RECORD = 'activity_reporting/record.rs'
LOAD = 'let state = record::load(store).ok_or(fmt::Error)?;'


def silent_control(choice):
    # Simulate unconditionally reporting a wake for an off device.
    return ('unset_silent' if choice == 'Unset' else 'explicit_no_silent', PAYLOAD, LOAD,
            LOAD + f' let state = if state.consent == super::Consent::{choice} {{ '
            'State { consent: super::Consent::Yes, secret: [1; 16], undated: true, ..state } } else { state };',
            'off must send nothing')


CONTROLS = (
    ('pre_consent_backfill', ENGINE, 'day < state.enabled_since || ', '', 'never store pre-consent days'),
    silent_control('Unset'),
    silent_control('No'),
    *(('revoke_zeroize', ENGINE, 'consent: Consent::No, internal: state.internal,',
       f'consent: Consent::No, internal: state.internal, {field}: state.{field},',
       'clear all reporting fields') for field in ('secret', 'pending', 'enabled_since')),
    ('revoke_zeroize', RECORD, 'if declining {', 'if false {', 'both peers declined'),
    *(('window_bounds', PAYLOAD, f'{scope} => {age},', f'{scope} => {age + 1},', f'age {age + 1}')
      for scope, age in [('Day', 14), ('Week', 28), ('Month', 31)]),
    ('period_unlinkability', PAYLOAD, 'token(&state.secret, message, sha)',
     'token(&state.secret, b"fixed", sha)', 'independent HMAC tokens'),
    ('ack_idempotency', ENGINE, 'state.sent = self.sent;', 'state.sent = [0; 3];', 'acked days stay silent'),
    ('corrected_rtc_retires_future_marks_without_upload', PAYLOAD,
     'let anchor = state.enabled_since', 'if time.day < state.enabled_since { return Ok(Plan::Idle); } let anchor = state.enabled_since',
     'expected local reconciliation'),
    ('no_payload_retires_obsolete_marks', ENGINE, 'state.pending = 0;', 'state.pending = self.before.pending; state.latest = self.before.latest;', 'no phantom wake'),
    ('cold_boot', ENGINE, 'map_or(Consent::Unset, |state| state.consent)',
     'map_or(Consent::Unset, |_| Consent::Unset)', 'restore durable consent'),
    ('cold_boot', RECORD, 'get32(bytes, 60) != crc32(&bytes[..60])', 'false', 'reject corrupt newer slot'),
    ('pending_secret_preserves_days_and_blocks_prepare_until_committed', PAYLOAD,
     'if state.status() != ReportingStatus::Ready || time.day < state.server_day {',
     'if state.consent != super::Consent::Yes || time.day < state.server_day {',
     'pending secret must never prepare tokens'),
    ('pending_secret_preserves_days_and_blocks_prepare_until_committed', ENGINE,
     'if state.status() != ReportingStatus::PendingSecret {',
     'if state.consent != Consent::Yes {',
     'cannot rotate provisioned secret'),
    ('pending_secret_codec_rejects_mismatched_flag_or_sent_watermarks', RECORD,
     'if bytes[13] & !3 != (u8::from(has_secret) << 2)',
     'if false',
     'reject pending secret with has_secret bit set'),
)


def binary(run, workspace, target, features=''):
    selected = ('--features', features) if features else ()
    result = run.cargo(workspace, target, 'test', '-p', 'newt-core', *selected,
                       '--test', 'activity_reporting', '--no-run', '--message-format=json')
    [path] = [row['executable'] for row in map(json.loads, result.splitlines())
              if row.get('reason') == 'compiler-artifact' and row.get('executable')]
    return path


def main():
    spec = importlib.util.spec_from_file_location('activity_support', ROOT / 'rust/tests/inflate/run_support.py')
    support = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(support)
    support.install_signal_handlers()
    scratch = ROOT / '.build/activity-reporting'
    scratch.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=scratch) as directory:
        output = Path(directory)
        workspace = output / 'rust'
        shutil.copytree(ROOT / 'rust', workspace, ignore=shutil.ignore_patterns('target', '__pycache__'))
        logs = output / 'logs'
        logs.mkdir()
        run = support.Run(logs, support.verify_tools(), time.monotonic() + 300)
        # Each mutant changes just one expression in the same local workspace.
        run.env['CARGO_INCREMENTAL'] = '1'
        target = output / 'target'
        try:
            for features in ('', 'a4'):
                result = run.run([binary(run, workspace, target, features)], workspace)
                support.require('test result: ok. 24 passed; 0 failed; 0 ignored' in result, 'all cases ran')
                print(f'PASS {features or "x3"} {result}', flush=True)
            if not negative_controls(__file__):
                return
            for case, source, good, bad, witness in CONTROLS:
                path = workspace / 'core/src' / source
                original = path.read_text()
                support.require(original.count(good) == 1, f'{case}: one mutation anchor required')
                path.write_text(original.replace(good, bad))
                executable = binary(run, workspace, target)
                path.write_text(original)
                number = len(run.commands)
                try:
                    run.run([executable, case, '--exact'], workspace)
                except RuntimeError:
                    result = (logs / f'{number:03d}.stdout').read_text()
                    support.require(run.commands[number].get('returncode') == 101
                                    and 'test result: FAILED. 0 passed; 1 failed' in result
                                    and 'panicked at' in result and witness in result,
                                    f'{case}: mutant must fail on the intended assertion')
                else:
                    raise RuntimeError(f'{case}: passed with the rule broken')
                print(f'PASS control {case} ({witness})', flush=True)
        except RuntimeError:
            for log in sorted(logs.glob('*.std*'))[-2:]:
                print(log.read_text(), file=sys.stderr, end='')
            raise


if __name__ == '__main__':
    main()
