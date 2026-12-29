#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Negative controls for the DEV Hub state probe: each breaks one line in a
private copy, and the named test must notice."""
import os
from pathlib import Path
import subprocess
import tempfile

import hub_workspace
import optional_dependencies

ROOT = Path(__file__).resolve().parents[1]
PROBE = 'native-storage/src/hub_state_probe.rs'
PRODUCTION = 'a_saved_production_setup_shows_over_a_valid_local_setup_file'
STATUSES = 'every_saved_status_reports_its_origin_only_while_it_can_connect'
UNREADABLE = 'an_unreadable_or_sealed_setup_never_looks_off'
FILES = 'a_missing_a_misplaced_and_an_invalid_setup_file_differ'
BOUNDS = 'the_longest_origin_fits_and_other_requests_are_refused'
CONTROLS = [
    ('the invite reaches the reply', PROBE,
     'let probe = card_word(&read);',
     'let probe = card_word(&read);\n    if let Ok(setup) = &read { write!(out, "{:?} ", setup.invite())?; }',
     PRODUCTION),
    ('the opened credentials reach the reply', PROBE,
     'Ok(credentials) => Ok(credentials.origin),',
     'Ok(credentials) => return Self { status: alloc::format!("{:?}", credentials.grant).leak(), origin: Err("none") },',
     STATUSES),
    ('a saved Newt Hub origin is not opened', PROBE,
     'Status::Bootstrap => activation.open_bootstrap(),', 'Status::Bootstrap => activation.open(),', PRODUCTION),
    ('a reading boot says nothing is saved', PROBE,
     'Err(if connects(status) { "sealed" } else { "none" })', 'Err("none")', PRODUCTION),
    ('a damaged setup looks off in a reading boot', PROBE,
     'JournalLoad::Corrupt | JournalLoad::Failed => None,',
     'JournalLoad::Corrupt | JournalLoad::Failed => Some(Status::Off),', UNREADABLE),
    ('a damaged setup looks off in an update boot', PROBE,
     'if matches!(restored, Restored::Corrupt | Restored::Unreadable) {',
     'if false && matches!(restored, Restored::Corrupt | Restored::Unreadable) {', UNREADABLE),
    ('credentials that did not open look absent', PROBE, 'Err(_) => Err("sealed"),', 'Err(_) => Err("none"),', UNREADABLE),
    ('the wrong folder goes unnoticed', PROBE, 'Ok(_) => "yes",', 'Ok(_) => "no",', FILES),
    ('an invalid file looks missing', PROBE,
     'Err(ReadError::Invalid) => "invalid",', 'Err(ReadError::Invalid) => "missing",', FILES),
    ('an unknown part answers', 'firmware/dev_usb/commands.rs',
     '                _ => None,\n            };\n            self.hub_state(',
     '                _ => Some(HubPart::Hub),\n            };\n            self.hub_state(', BOUNDS),
    ('a cut-off origin is sent', 'firmware/dev_usb/commands.rs',
     'let mut bytes = [0; 464];\n        let mut body = Text::new(&mut bytes);\n        body.bytes(b"HUBSTATE',
     'let mut bytes = [0; 300];\n        let mut body = Text::new(&mut bytes);\n        body.bytes(b"HUBSTATE', BOUNDS),
]


def main():
    build = ROOT / '.build'
    build.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='hub-state-controls-', dir=build) as scratch:
        tree = Path(scratch)
        firmware = tree / 'worktrees/firmware'
        optional_dependencies.copy_rust(ROOT / 'rust', firmware / 'rust')
        toolchain = ROOT / '.toolchain/rust'
        env = {**os.environ, 'CARGO_HOME': str(toolchain / 'cargo-home'),
               'RUSTC': str(toolchain / 'toolchain/bin/rustc'), 'CARGO_TARGET_DIR': str(tree / 'target')}
        manifest = hub_workspace.configure(ROOT, firmware / 'rust', env)

        def run():
            return subprocess.run([str(toolchain / 'toolchain/bin/cargo'), 'test', '--offline', '--locked',
                                   '--manifest-path', str(manifest), '-p', 'newt-native-storage',
                                   '--features', 'hub,dev-usb', '--test', 'hub_state_probe'],
                                  cwd=firmware, env=env, text=True, capture_output=True)

        good = run()
        if good.returncode:
            raise SystemExit(good.stdout + good.stderr)
        print('PASS probe baseline', flush=True)
        for what, name, old, new, case in CONTROLS:
            path = firmware / 'rust' / name
            original = path.read_text()
            assert original.count(old) == 1, (name, old)
            path.write_text(original.replace(old, new))
            result = run()
            path.write_text(original)
            if result.returncode == 0 or f'{case} ... FAILED' not in result.stdout:
                raise SystemExit(f'MISS control: {what}\n{result.stdout}\n{result.stderr}')
            print(f'PASS control: {what}', flush=True)


if __name__ == '__main__':
    main()
