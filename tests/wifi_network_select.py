"""Portable Core selector against causal mutations in the board gate's scratch tree."""
import shutil


# Each independent mutation must compile and fail the named portable assertion.
CONTROLS = (
    ('reset-deadline', 'deadline.phase(now, limit_ms)?',
     'Window { start_ms: now, limit_ms }',
     'fallback_keeps_the_original_deadline_across_wrap'),
    ('display-cutoff', 'self.heard >= MAX_SCAN_RECORDS', 'self.heard >= 10',
     'one_scan_after_a_miss_scores_below_the_display_cutoff'),
    ('retry-after-deinit-failure', '!self.clean_teardown || self.fenced', 'self.fenced',
     'teardown_or_fence_is_terminal_after_each_phase'),
    ('open-fallback', 'member.secured && Some(member.index)', 'Some(member.index)',
     'manual_open_direct_only_and_no_unattended_open_fallback'),
    ('manual-open-priority', '(!m.secured, Some(m.index) != last_success, m.index)',
     '(Some(m.index) != last_success, m.index)',
     'manual_prefers_secured_over_open_even_with_lower_index_or_hint'),
    ('downgrade', 'm.secured == secured && self.eligible(m)', 'self.eligible(m)',
     'no_downgrade_or_prefix_match'),
)


def check_selector(run, workspace, support, controls):
    directory = run.output / 'selector'
    directory.mkdir()
    original = workspace / 'core/src/wifi_network_select.rs'
    source = directory / original.name
    shutil.copytree(original.with_suffix(''), source.with_suffix(''))
    program = directory / 'tests'

    def compile_tests(text):
        source.write_text(text)
        run.run([run.tools['rustc'], '--edition=2024', '--test',
                 '-Clinker=' + str(run.tools['clang++']), '-Clink-arg=--no-default-config',
                 '-Clink-arg=--ld-path=' + str(run.tools['native-ld']), source, '-o', program], directory)

    text = original.read_text()
    compile_tests(text)
    run.run([program], directory)
    killed = []
    for name, old, new, witness in CONTROLS if controls else ():
        support.require(text.count(old) == 1, f'control {name}: one causal mutation anchor')
        compile_tests(text.replace(old, new))
        number = len(run.commands)
        try:
            run.run([program, '--exact', 'tests::' + witness, '--nocapture'], directory)
        except RuntimeError:
            stderr = (run.output / f'{number:03d}.stderr').read_text()
            support.require(witness in stderr and 'assertion `left == right` failed' in stderr,
                            f'control {name}: expected assertion did not fail')
            killed.append('wifi-select-' + name)
        else:
            raise RuntimeError('mutation survived: ' + name)
    return killed
