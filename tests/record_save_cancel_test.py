#!/usr/bin/env python3
"""Real FilePort record replacement on the host FAT model, with negative controls."""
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

CONTROLS = (
    ('cancelled_replacement_restores_the_canonical_record',
     'cancelled replacement must restore the old canonical record',
     '        if !self.allowed() || self.receipt_invalid() {\n            return self.rollback_pair(canonical, canonical_c, backup_c);\n        }',
     '        if !self.allowed() || self.receipt_invalid() {\n            return false;\n        }'),
    ('producer_rollback_failure_overrides_cancellation',
     'rollback I/O failure must override producer cancellation',
     '        if restored.is_err() {\n            self.producer_io_failure();',
     '        if restored.is_err() {\n            self.producer_failure();'),
    ('producer_cancel_before_backup_rename_skips_rollback',
     'a refused backup rename must skip rollback',
     '            Err(Error::Cancelled) => return false,',
     '            Err(Error::Cancelled) => return self.rollback_pair(canonical, canonical_c, backup_c),'),
    ('producer_cancelled_replacement_restores_the_canonical_record',
     'cancelled producer replacement must restore the old canonical record',
     '        self.boundary();\n        let native = &mut *self.port.native;',
     '        if !self.boundary() {\n            return false;\n        }\n        let native = &mut *self.port.native;'),
    ('producer_backup_rename_failing_after_the_move_is_rolled_back',
     'a backup rename that fails after moving must be rolled back',
     '                self.producer_failure();\n                return self.rollback_pair(canonical, canonical_c, backup_c);',
     '                self.producer_failure();\n                return false;'),
    ('producer_rollback_stat_failure_is_reported',
     'a rollback stat failure must be reported',
     '            Err(error) => Err(error),\n        };\n        if restored.is_err() {',
     '            Err(_) => Ok(()),\n        };\n        if restored.is_err() {'),
)

def test_binary(run, workspace, target):
    output = run.cargo(workspace, target, 'test', '-p', 'newt-native-storage',
                       '--test', 'record_save_cancel', '--target', 'x86_64-unknown-linux-gnu',
                       '--no-run', '--message-format=json')
    [binary] = [row['executable'] for row in map(json.loads, output.splitlines())
                if row.get('reason') == 'compiler-artifact' and row.get('executable')]
    return binary


def main():
    spec = importlib.util.spec_from_file_location(
        'record_save_support', ROOT / 'rust/tests/inflate/run_support.py')
    support = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(support)
    support.install_signal_handlers()
    scratch = ROOT / '.build/record-save-cancel'
    scratch.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='run-', dir=scratch) as directory:
        output = Path(directory)
        workspace = output / 'rust'
        shutil.copytree(ROOT / 'rust', workspace, ignore=shutil.ignore_patterns('target', '__pycache__'))
        logs = output / 'logs'
        logs.mkdir()
        run = support.Run(logs, support.verify_tools(), time.monotonic() + 120)
        target = output / 'target'
        try:
            result = run.run([test_binary(run, workspace, target)], workspace)
            support.require(f'test result: ok. {len(CONTROLS)} passed; 0 failed' in result,
                            'all replacement cancellation tests must run')
            print(result, flush=True)
            if negative_controls(__file__):
                port = workspace / 'native-storage/src/port.rs'
                original = port.read_text()
                for case, witness, fixed, broken in CONTROLS:
                    support.require(original.count(fixed) == 1, f'{case}: one mutation anchor required')
                    port.write_text(original.replace(fixed, broken))
                    binary = test_binary(run, workspace, target)
                    number = len(run.commands)
                    try:
                        run.run([binary, case, '--exact'], workspace)
                    except RuntimeError:
                        result = (logs / f'{number:03d}.stdout').read_text()
                        support.require(run.commands[number].get('returncode') == 101
                                        and 'test result: FAILED. 0 passed; 1 failed' in result
                                        and witness in result, f'{case}: mutant must fail on its assertion')
                    else:
                        raise RuntimeError(f'{case}: test passed with the rule broken')
                    print(f'PASS control: {witness}', flush=True)
        except RuntimeError:
            for log in sorted(logs.glob('*.std*'))[-2:]:
                print(log.read_text(), file=sys.stderr, end='')
            raise


if __name__ == '__main__':
    main()
