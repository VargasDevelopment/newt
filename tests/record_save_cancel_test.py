#!/usr/bin/env python3
"""Real FilePort record replacement on the host FAT model, with a control."""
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

CASE = 'cancelled_replacement_restores_the_canonical_record'
WITNESS = 'cancelled replacement must restore the old canonical record'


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
            result = run.run([test_binary(run, workspace, target), CASE, '--exact'], workspace)
            support.require('test result: ok. 1 passed; 0 failed' in result, 'the regression test must run')
            print(f'PASS {CASE}', flush=True)
            if negative_controls(__file__):
                port = workspace / 'native-storage/src/port.rs'
                original = port.read_text()
                fixed = '        if !self.allowed() {\n            return self.rollback();\n        }'
                support.require(original.count(fixed) == 1, 'one post-move cancellation anchor required')
                port.write_text(original.replace(fixed, fixed.replace('self.rollback()', 'false')))
                binary = test_binary(run, workspace, target)
                number = len(run.commands)
                try:
                    run.run([binary, CASE, '--exact'], workspace)
                except RuntimeError:
                    result = (logs / f'{number:03d}.stdout').read_text()
                    support.require(run.commands[number].get('returncode') == 101
                                    and 'test result: FAILED. 0 passed; 1 failed' in result
                                    and WITNESS in result, 'the mutant must fail on the canonical record assertion')
                else:
                    raise RuntimeError('the test passed without cancellation rollback')
                print('PASS control: skipping rollback leaves the canonical record missing', flush=True)
        except RuntimeError:
            for log in sorted(logs.glob('*.std*'))[-2:]:
                print(log.read_text(), file=sys.stderr, end='')
            raise


if __name__ == '__main__':
    main()
