#!/usr/bin/env python3
"""Reader recovery on the real firmware driver with host ports: the short-turn
route, boot restore policy, Pages cache upgrades, boot resume and picture
restore (rust/tests/reader_short_turn), with their compiled controls.

It links against the same startup crate graph and native objects as
legacy_nvs_test.py, and has its own gate phase so neither phase nears its CPU
budget. Its reader-ui crate controls rebuild the crate graph for each control,
so they run alone under --crate-controls, as a third phase.
"""
from pathlib import Path
import shutil
import signal
import sys

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'tools'))
import gate_tier  # noqa: E402

legacy = None

# #199: these live in the reader-ui crate, so each needs its own crate graph.
CRATE_CONTROLS = (
    # A reload that reports Ready without reloading leaves the source with no read path.
    ('skip-reload', 'reader-ui/src/physical_source.rs',
     'ReaderSourceMode::MustReload(recovery) => self.reload_as(recovery, self.digest),',
     'ReaderSourceMode::MustReload(_) => Ok(()),',
     'Contents after a cancelled list load reloads the receipt and rebuilds the list'),
    # A cancelled Contents load latched as an I/O failure, as before #199.
    ('menu-cancel-latches', 'reader-ui/src/physical_owner.rs',
     'let status = perform(self.reader, self.revision, PageRequest::Menu(focus), self.resources);',
     'let status = Ok(perform(self.reader, self.revision, PageRequest::Menu(focus), self.resources)\n'
     '            .unwrap_or(Status::IoError));',
     'a cancelled Contents list load keeps the reader and its page'),
    # A cancelled Contents load that leaves no notice, so a timeout says nothing.
    ('menu-cancel-silent', 'reader-ui/src/lifecycle.rs',
     'if result.status.is_err() {', 'if false && result.status.is_err() {',
     'a cancelled Contents list load stays on Contents with the jump notice'),
    # A failed reload read as a new cancel keeps a changed book open.
    ('changed-book-open', 'reader-ui/src/physical_source.rs',
     'if self.revision.cancelled() {', 'if true {',
     'a changed receipt after a cancel gives Stale and closes the reader'),
    # The strict fallback reloading a receipt it never sealed, as the first #199 fix did.
    ('strict-reloads-receipt', 'reader-ui/src/physical_source.rs',
     'ReaderSourceMode::Strict => Recovery::Strict,',
     # Still names Strict, so dead-code analysis under -Dwarnings doesn't stop the build.
     'ReaderSourceMode::Strict => if true { Recovery::Receipt } else { Recovery::Strict },',
     'a turn after a cancelled strict jump hashes the book again and moves'),
    # A repaint that reads a cancelled reload as a changed book, as the first #199 fix did.
    ('repaint-cancel-latches', 'reader-ui/src/physical_owner.rs',
     'return work.settle();', 'return work.settle().or(Ok(Status::Stale));',
     "a cancel during a repaint's reload latches nothing and keeps the reader"),
    # A pending-verification repaint that skips the reload checks a closed source.
    ('pending-skips-reload', 'reader-ui/src/physical_owner.rs',
     'PhysicalSourceRef::Pending(pending) => pending.source.reload(),',
     'PhysicalSourceRef::Pending(_) => Ok(()),',
     'a pending-verification repaint after a cancel reloads first and draws the page'),
    # A cancelled verification read as a missing page, which the repaint latches.
    ('pending-cancel-latches', 'reader-ui/src/physical_owner/verification.rs',
     'Ok(false) if !allowed() => Err(Completion::Cancelled),',
     'Ok(false) if false && !allowed() => Err(Completion::Cancelled),',
     'a cancel during a pending verification latches nothing'),
    # A jump target published from reads the final check refused, kept as shown.
    ('cancel-keeps-unchecked-page', 'reader-ui/src/physical_owner/receipt.rs',
     'Completion::Published | Completion::MenuPrepared if fresh => return work,',
     'Completion::Published | Completion::MenuPrepared if fresh || true => return work,',
     'a jump cancelled at its final check keeps the shown page'),
    # The cancel question asked before the final check, so a cancel that lands
    # during the check reads as a changed book. The Contents paint sweep meets
    # it first, at a cancel inside the paint's final check.
    ('cancel-before-check', 'reader-ui/src/physical_owner/receipt.rs',
     '    let fresh = finish_receipt_checks(&mut source.revision, request);\n'
     '    let cancelled = work.result == Completion::Cancelled || source.revision.cancelled();\n',
     '    let cancelled = work.result == Completion::Cancelled || source.revision.cancelled();\n'
     '    let fresh = finish_receipt_checks(&mut source.revision, request);\n',
     'a cancelled Contents paint latches nothing and keeps the reader'),
    # Firmware's way to the held bytes skipping the gate, so it finds a closed source.
    ('gate-skips-reload', 'reader-ui/src/physical_source.rs',
     '        self.reload()?;\n        self.with_held_source(work)',
     '        self.with_held_source(work)',
     'a firmware read through the gate reloads the receipt first'),
    # A cancelled Contents load rolled back as a page publication, which flips
    # the reader's selection to a page Contents never published. The Contents
    # paint sweep meets it first: the next paint can't draw from that selection.
    ('menu-cancel-rolls-back', 'reader-ui/src/physical_owner/receipt.rs',
     'Completion::Published => reader.discard_chapter_publication(shown.info, shown.had_page),\n'
     '            // Pending is only work that read nothing a cancel interrupted\n'
     '            // (retry_after_loading), so it can safely retry.\n'
     '            Completion::VerificationPending => return work,\n'
     '            Completion::MenuPrepared | Completion::Captured',
     'Completion::Published | Completion::MenuPrepared\n'
     '                => reader.discard_chapter_publication(shown.info, shown.had_page),\n'
     '            Completion::VerificationPending => return work,\n'
     '            Completion::Captured',
     'a Contents paint after cancelled ones draws'),
    # An interrupted cache-only staging left owed as Pending, so the next
    # action keeps the receipt a cancel refused.
    ('cancelled-staging-pending', 'reader-ui/src/physical_owner.rs',
     'if revision.cancelled() { PageWork::CANCELLED }',
     'if false && revision.cancelled() { PageWork::CANCELLED }',
     'a cancelled cache-only turn keeps chapter 0 and closes the receipt'),
    # A cancelled action leaving its Pages scope open, so a refused index read
    # stays latched and the next Contents load reads it as a damaged index.
    ('cancel-keeps-cache-latch', 'reader-ui/src/physical_owner.rs',
     'if work.result == Completion::Cancelled { self.cache.store.close_after_cancel(); }',
     '',
     'a Contents paint after cancelled ones draws'),
    # A cancelled paint composed as a not-ready frame, which firmware would publish.
    ('cancelled-paint-composes', 'reader-ui/src/physical_owner.rs',
     'let Painted::Drawn { ready } = painted.0 else { return Ok(Composed::Cancelled) };',
     'let ready = matches!(painted.0, Painted::Drawn { ready: true });',
     'a cancelled paint composes nothing'),
    # A cancelled repaint's refused reads latched as a failure.
    ('repaint-read-cancel-latches', 'reader-ui/src/physical_owner.rs',
     'if refused && reader.opened() && source.revision.cancelled() {',
     'if false && refused {',
     'a cancelled repaint latches nothing and keeps the reader'),
    # A cancelled owner paint that still reports readiness from the owner status.
    ('cancelled-paint-ready', 'reader-ui/src/external_owner.rs',
     'if owner.paint_with(reader, source, now, pages).is_err() {',
     'if owner.paint_with(reader, source, now, pages).is_err() && false {',
     'a cancelled fallback paint never reports a ready frame'),
    # A timed-out Contents notice repainted from the book, reloading the receipt.
    ('notice-paint-reads', 'reader-ui/src/compose.rs',
     'let page = if timed_out {', 'let page = if false && timed_out {',
     'a timed-out Contents notice paints without reading the book'),
    # The Select that loads a timed-out Contents list also opens a row of it.
    ('timeout-select-opens-row', 'reader-ui/src/lifecycle.rs',
     'if ui.chapters_unshown && ui.panel', 'if false && ui.chapters_unshown && ui.panel',
     'the Select that loads a timed-out Contents list only shows it'),
    # Only that first Select is held: one queued behind it opens a row unseen.
    ('queued-select-opens-row', 'reader-ui/src/lifecycle.rs',
     'if ui.chapters_unshown && ui.panel', 'if core::mem::take(&mut ui.chapters_unshown) && ui.panel',
     'a Select queued behind the one that loaded a timed-out Contents list opens no row'),
    # The paint that draws a recovered list leaves it unshown.
    ('list-paint-keeps-unshown', 'reader-ui/src/compose.rs',
     'ui.chapters_unshown = false;', '',
     'the paint that draws the recovered list marks it shown'),
    # A failed checkpoint reload closes the source, as a press's reload does.
    ('checkpoint-reload-closes', 'reader-ui/src/physical_source.rs',
     'if !reloaded { self.mode = ReaderSourceMode::MustReload(recovery); }', '',
     'a changed receipt after a cancel gives Stale and closes the reader'),
)


def harness(run, workspace, objects):
    """The harness's build recipe and link inputs: its board fake and the startup objects."""
    build = legacy.load('recovery_build', workspace / 'tests/phased_reader/physical/build.py')
    out = run.output / 'reader-recovery'
    out.mkdir()
    fake = out / 'checkpoint-board.o'
    run.run([run.tools['clang++'], '--no-default-config', '-x', 'c', '-std=c11', '-O1', '-g',
             '-fsanitize=address,undefined', '-fno-sanitize-recover=all',
             '-I', workspace / 'salamander/board/native',
             '-c', workspace / 'tests/reader_checkpoint/board_fake.c', '-o', fake], workspace)
    return build, [fake, *objects]


def recorder(run, workspace, support):
    """Runs a command; with a witness, it must abort at that runtime assertion."""
    def recorded(command, *, witness=None):
        if witness is None:
            return run.run(command, workspace)
        number = len(run.commands)
        try:
            run.run(command, workspace)
        except RuntimeError:
            stderr = (run.output / f'{number:03d}.stderr').read_text()
            support.require(run.commands[number].get('returncode') == -signal.SIGABRT
                            and 'panicked at ' in stderr and witness in stderr,
                            'short-turn or recovery control must reach its runtime assertion')
        else:
            raise RuntimeError('mutation survived: ' + witness)
    return recorded


def reader_recovery(run, workspace, graph, objects, support, *, controls):
    here = workspace / 'tests/reader_short_turn'
    checks = legacy.load('reader_short_turn', here / 'check.py')
    build, inputs = harness(run, workspace, objects)
    out = run.output / 'reader-recovery'
    # The startup graph and parser objects already cover this firmware fixture.
    flags = [arg for arg in legacy.link_flags(build, run, graph, inputs, control=True)
             if arg != '-Dwarnings']
    executable = out / 'positive'
    # Its runs open many pages, so the positive keeps opt 1 (rustc takes the last opt-level).
    run.run([*flags, '-Copt-level=1', here / 'host.rs', '-o', executable], workspace)
    recorded = recorder(run, workspace, support)
    checks.check_short_turn(recorded, flags, workspace, out, executable, controls=controls)
    checks.check_recovery(recorded, flags, workspace, out, executable, controls=controls)


def crate_controls(run, workspace, support, build, inputs, recorded):
    """One mutant tree and target serve every crate control, so after the first
    graph each control rebuilds only reader-ui and the crates above it. The
    sealed workspace stays unmutated."""
    mutant = run.output / 'crate-controls' / 'rust'
    shutil.copytree(workspace, mutant)
    for name, file, original, mutation, witness in CRATE_CONTROLS:
        source = mutant / file
        text = source.read_text()
        support.require(text.count(original) == 1, 'one causal mutation anchor: ' + name)
        source.write_text(text.replace(original, mutation, 1))
        graph = legacy.startup_graph(run, mutant, support, 'crate-controls-target')
        flags = [arg for arg in legacy.link_flags(build, run, graph, inputs, control=True) if arg != '-Dwarnings']
        program = run.output / 'reader-recovery' / name
        run.run([*flags, mutant / 'tests/reader_short_turn/host.rs', '-o', program], mutant)
        recorded([program, '--cache-only-cancel'], witness=witness)
        source.write_text(text)
    print(f'PASS {len(CRATE_CONTROLS)} reader-ui cancel-reload controls rejected')


def prove(run, workspace, support):
    run.env['RUSTFLAGS'] = '-Dwarnings -Ccodegen-units=1'
    graph = legacy.startup_graph(run, workspace, support, 'startup-target')
    _, objects = legacy.startup_natives(run, workspace, support)
    controls = gate_tier.negative_controls(__file__)
    reader_recovery(run, workspace, graph, objects, support, controls=controls)
    return dict(host_startup=True, hardware=False, controls=controls)


def prove_crate_controls(run, workspace, support):
    run.env['RUSTFLAGS'] = '-Dwarnings -Ccodegen-units=1'
    _, objects = legacy.startup_natives(run, workspace, support)
    build, inputs = harness(run, workspace, objects)
    crate_controls(run, workspace, support, build, inputs, recorder(run, workspace, support))
    return dict(host_startup=True, hardware=False, controls=True)


def main():
    global legacy
    import importlib.util
    spec = importlib.util.spec_from_file_location('legacy_nvs_test', ROOT / 'tests/legacy_nvs_test.py')
    legacy = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(legacy)
    if '--crate-controls' not in sys.argv[1:]:
        legacy.in_sealed_copy(prove, 'reader-recovery-evidence')
        print('PASS reader recovery: short turns, restore policy, Pages upgrades, boot resume and picture restore')
    elif gate_tier.negative_controls(__file__):
        legacy.in_sealed_copy(prove_crate_controls, 'reader-recovery-controls-evidence')
    else:
        print('SKIP reader-ui cancel-reload controls: not selected for this run')


if __name__ == '__main__':
    main()
