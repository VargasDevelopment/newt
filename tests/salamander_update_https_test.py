#!/usr/bin/env python3
"""ESP32-C3 HTTPS, `esp_timer` sweep, header callback, and TLS-frame Salamander
leaf tests, compile-fail guards, ASan/UBSan preview fake checks, and causal
negative controls (`rust/tests/salamander_update_https`).

It shares the board-leaf helpers in reader_startup_test.py, and has its own
gate phase so neither phase nears its CPU budget.
"""
import importlib.util
from pathlib import Path
import sys

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'tools'))
import gate_tier  # noqa: E402

startup = None


def prove(run, workspace, support):
    run.env['RUSTFLAGS'] = '-Dwarnings -Ccodegen-units=1'
    fake = run.output / 'update-https-board.o'
    run.run([run.tools['clang++'], '--no-default-config', '-x', 'c', '-std=c11', '-Wall',
             '-Wextra', '-Werror', '-O1', '-g', '-I', workspace / 'salamander/board/native',
             '-c', workspace / 'tests/reader_statistics/board_fake.c', '-o', fake], workspace)
    controls = gate_tier.negative_controls(__file__)
    board_target, board_graph = startup.board_crate_graph(run, workspace, support)
    update_https = startup.load('reader_startup_update_https', ROOT / 'tests/reader_startup_update_https.py')
    killed = update_https.check_update_https_leaves(
        startup, run, workspace, support, board_target, board_graph, fake, controls)
    return dict(host_startup=True, hardware=False, controls=killed)


def main():
    global startup
    spec = importlib.util.spec_from_file_location('reader_startup_test', ROOT / 'tests/reader_startup_test.py')
    startup = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(startup)
    startup.in_sealed_copy(prove, 'salamander-update-https-evidence')
    print('PASS salamander update https: HTTPS, timer sweep, header callback, TLS frame leaves and selected controls')


if __name__ == '__main__':
    main()
