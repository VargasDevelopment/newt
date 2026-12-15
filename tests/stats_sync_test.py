#!/usr/bin/env python3
"""Multi-device Stats sync: lineage, fence packs and the merge rules (NEWT-362).

rust/tests/stats_sync drives newt_core::reading_stats_sync. Its codec tests
round-trip and damage fence packs and the lineage record; its merge tests
port the Slot 501 merge model's scenarios over synthetic cards, devices and a
model Hub. This runs them in a scratch copy of rust/. Each negative control
then breaks one rule and expects the named test to fail, never to fail to
compile. The firmware Stats seed and Sync step and the transfer tool are not
wired yet, so the writeback, drop_lineage and late_seed controls break the
test's adapter model of them (rust/tests/stats_sync/world.rs); every other
control breaks newt_core.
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
from gate_tier import negative_controls

BINARY = 'stats_sync'
TESTS = 36
MERGE = 'core/src/reading_stats_sync.rs'
FENCE = 'core/src/reading_stats_sync/fence.rs'
LINEAGE = 'core/src/reading_stats_sync/lineage.rs'
WORLD = 'tests/stats_sync/world.rs'
CLONE = 'merge::a_clone_after_the_fence_is_exact_in_either_sync_order'
RANDOM = 'merge::sync_from_start_random_runs_are_exact'
# (what breaks, its file under rust/, its text there, the broken text, the test that must fail)
CONTROLS = (
    # The merge model's seven controls.
    ('legacy_sum: legacy shards add instead of max', MERGE,
     'Class::Legacy => self.legacy = self.legacy.max(value),',
     'Class::Legacy => self.legacy = self.legacy.saturating_add(value),',
     'merge::pre_sync_transfer_then_disjoint_reading_is_exact'),
    ('no_fork: a foreign origin is continued', LINEAGE,
     'Some(lineage) if lineage.creator == *creator => Mount::Keep,', 'Some(_) => Mount::Keep,', CLONE),
    ('writeback: merged values enter the card', WORLD,
     '        // The merged view is derived; it never enters the card.\n',
     '        for (key, value) in self.hub.merged() {\n'
     '            let cell = card.cells.entry(key).or_default();\n'
     '            *cell = (*cell).max(value);\n'
     '        }\n', CLONE),
    ('drop_lineage: a card copy leaves its lineage behind', WORLD,
     'let copy = card.clone();', 'let copy = Card { lineage: None, packs: HashMap::new(), ..card.clone() };', CLONE),
    ('lww_native: the last writer wins instead of cell-wise max', MERGE,
     '*stored = (*stored).max(value);', '*stored = value;', RANDOM),
    ('late_seed: reading folds before the lineage is seeded', WORLD,
     '        self.mount(name);\n        for (key, value) in [', '        for (key, value) in [', RANDOM),
    ('import_per_copy: import copies add instead of max', MERGE,
     'Class::Import => self.imported = self.imported.max(value),',
     'Class::Import => self.imported = self.imported.saturating_add(value),',
     'merge::an_import_on_two_cards_counts_once_and_a_reimport_supersedes'),
    # The lineage record and fence packs.
    ('a fork drops the previous origin instead of handing it off', LINEAGE,
     'let queued = previous.pending.iter().flatten().chain(core::iter::once(&previous.fence));',
     'let queued = previous.pending.iter().flatten();',
     'merge::a_removed_device_publishes_nothing_and_its_reenrolment_publishes_the_card_once'),
    ('a damaged lineage reseeds', LINEAGE,
     'StatsLoad::Absent => Ok(None),', 'StatsLoad::Absent | StatsLoad::Corrupt => Ok(None),',
     'codec::a_damaged_lineage_blocks_sync_instead_of_reseeding'),
    ('the reader trusts the stored checksum', FENCE,
     'let checksum = fnv(self.checksum, &trailer[..4]);\n        if self.count',
     'let checksum = get32(trailer, 4);\n        if self.count',
     'codec::every_single_byte_corruption_of_a_pack_is_refused'),
    ('a pack is read without its pin', FENCE,
     'if PackRef::from_parts(self.origin, self.count, checksum) != *expected {', 'if false {',
     'codec::a_stale_or_swapped_pack_is_refused'),
    ('a reader takes entries past the file length', FENCE,
     'if self.count == self.entries {', 'if false {',
     'codec::a_reader_fed_too_few_or_too_many_entries_refuses_the_pack'),
    ('a reader finishes before the file length', FENCE,
     'self.count != self.entries || ', '',
     'codec::a_reader_fed_too_few_or_too_many_entries_refuses_the_pack'),
    ('a pack reader takes import cells', FENCE,
     'if kind.is_import() || rest[1] != 0 || value == 0 {', 'if rest[1] != 0 || value == 0 {',
     'codec::a_well_sealed_pack_with_an_invalid_cell_is_refused'),
    ('a pack writer fences import cells', FENCE,
     'if value == 0 || key.kind().is_import() {', 'if value == 0 {',
     'codec::a_writer_skips_zero_cells_and_refuses_unordered_ones'),
    ('a lineage saves one slot', LINEAGE,
     'StatsSave::Saved => save(effects, self.store(), NAMESPACE, MAGIC, valid, lineage.encode()),',
     'StatsSave::Saved => StatsSave::Saved,',
     'codec::a_lineage_survives_either_slot_damaged'),
    ('legacy re-enters the hand-off chain', LINEAGE,
     '(distinct && legacy_first).then_some', '(distinct || !legacy_first).then_some',
     'codec::a_well_sealed_lineage_with_legacy_after_the_first_origin_is_corrupt'),
    ('a card that lost its lineage seeds again', LINEAGE,
     'None if packs => Mount::Blocked,', 'None if packs => Mount::Start,',
     'merge::a_card_that_lost_its_lineage_after_publishing_never_seeds_again'),
    ('an idle fork queues an empty hand-off', LINEAGE,
     'Some(Self { creator, fence, ..*self })', 'Self::start(Some(self), creator, fence)',
     'merge::idle_moves_between_devices_keep_every_hand_off'),
    ('unordered local cells are read past their fence', MERGE,
     'let fenced = if self.last.is_some_and(|previous| previous >= key) {', 'let fenced = if false {',
     'codec::unordered_cells_are_refused_rather_than_read_past_their_fence'),
    ('the fence tail past the last local cell goes unchecked', MERGE,
     'for (at, _) in self.fence.by_ref() {', 'for (at, _) in self.fence.by_ref().take(0) {',
     'codec::unordered_cells_are_refused_rather_than_read_past_their_fence'),
    ('a month cell leaves the library subject', MERGE,
     'subject == [0; 16] && (FIRST_MONTH..=LAST_MONTH)', '(FIRST_MONTH..=LAST_MONTH)',
     'codec::cells_check_their_day_against_their_kind'),
    ('imports enter native reading', MERGE,
     'Ok(_) if key.kind.is_import() => {}', 'Ok(_) if false => {}',
     'codec::native_reading_is_the_card_above_its_fence'),
)


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def test_binary(run, workspace, target):
    """Compiles the test; a compiler error is a failure, never a control's kill."""
    wire = run.cargo(workspace, target, 'test', '-p', 'newt-core', '--test', BINARY, '--no-run',
                     '--message-format=json')
    outputs = [row['executable'] for row in map(json.loads, wire.splitlines())
               if row.get('reason') == 'compiler-artifact' and row.get('executable')
               and row['target']['name'] == BINARY]
    if len(outputs) != 1:
        raise RuntimeError(f'one compiled {BINARY} test executable required')
    return outputs[0]


def control(run, workspace, target, support, name, source, good, bad, test):
    path = workspace / source
    text = path.read_text()
    support.require(text.count(good) == 1, f'control "{name}": its anchor is not in rust/{source} exactly once')
    path.write_text(text.replace(good, bad))
    try:
        binary = test_binary(run, workspace, target)
        number = len(run.commands)
        try:
            run.run([binary, test, '--exact'], workspace)
        except RuntimeError:
            stdout = (run.output / f'{number:03d}.stdout').read_text()
            support.require('test result: FAILED. 0 passed; 1 failed' in stdout and 'panicked at' in stdout,
                            f'control "{name}": {test} must fail on an assertion')
        else:
            raise RuntimeError(f'control "{name}": {test} passed with the rule broken')
    finally:
        path.write_text(text)
    print(f'PASS control: {test} fails when {name}', flush=True)


def main():
    support = load('stats_sync_support', ROOT / 'rust/tests/inflate/run_support.py')
    support.install_signal_handlers()
    scratch = ROOT / '.build/stats-sync'
    scratch.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix='run-', dir=scratch) as directory:
        output = Path(directory)
        workspace = output / 'rust'
        shutil.copytree(ROOT / 'rust', workspace, ignore=shutil.ignore_patterns('target', '__pycache__'))
        (output / 'logs').mkdir()
        # Wall-clock safety cap under parallel CI contention; CPU budget stays in gate-cpu-budgets.json.
        run = support.Run(output / 'logs', support.verify_tools(), time.monotonic() + 600)
        run.env['RUSTFLAGS'] = '-Dwarnings -Ccodegen-units=1'
        target = output / 'target'
        try:
            result = run.run([test_binary(run, workspace, target)], workspace)
            support.require(f'test result: ok. {TESTS} passed; 0 failed; 0 ignored' in result,
                            f'all {TESTS} {BINARY} tests ran and passed')
            print('PASS Stats sync never over-counts and its lineage and fence packs refuse damage', flush=True)
            if negative_controls(__file__):
                # A broken rule can leave a value unused; only the test may kill it.
                run.env['RUSTFLAGS'] = '-Ccodegen-units=1'
                for row in CONTROLS:
                    control(run, workspace, target, support, *row)
        except RuntimeError:
            for log in sorted((output / 'logs').glob('*.std*'))[-2:]:
                print(log.read_text(), file=sys.stderr, end='')
            raise


if __name__ == '__main__':
    main()
