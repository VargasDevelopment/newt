#!/usr/bin/env python3
"""Real-firmware preview tests for #241 (a failed open leaves the reader closed).

For every distinct failing open path driven in preview (with generated books only):
- Back reaches Home;
- Power sleeps cleanly;
- a second open succeeds once the fault clears, keeping the saved place (or
  pending unconfirmed place on a recovery open).

A negative control removes the single closing line in Runtime::fail_open and
proves these tests catch the trap.
"""
from pathlib import Path
import re
import shutil
import struct
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / 'tools'), str(ROOT / 'rust/host/preview')]
import page_turn_fixtures  # noqa: E402
import preview_driver  # noqa: E402
import rust_preview  # noqa: E402
from gate_tier import negative_controls  # noqa: E402
from preview_cover_status_test import note_strip, parse_pbm  # noqa: E402

BACK, CONFIRM, LEFT, RIGHT, UP, DOWN, POWER, WAIT_MINUTE = range(8)
HOME, READER, LIBRARY = 0, 4, 6
STATUS = re.compile(r'STATUS screen=(\d+) ')
DIAG_FIELD = re.compile(
    r'(reader_status|reader_open|actual_spine|actual_character|current_book|checkpoint_saved)=(\d+)'
)
INDEX_RESULT = re.compile(r'Reader index: outcome=(\d+) status=(\d+) ')
ROUTE = re.compile(r'Reader route: [^\n]*elapsed=(\d+) cancel=(\d+) ')

# Negative controls:
# 1. Removing the single closing line in fail_open leaves self.memory alive
#    after failed index_image, operate_image, or sample admission opens.
DROP_CLOSE = (
    'reader_image_open.rs',
    '    pub(super) fn fail_open(&mut self, failure: BookFailure) {\n'
    '        self.open_failed(failure);\n'
    '        self.memory = ReaderBacking::Closed;\n'
    '    }',
    '    pub(super) fn fail_open(&mut self, failure: BookFailure) {\n'
    '        self.open_failed(failure);\n'
    '    }',
)
# 2. Restoring the pre-fix sample admission branch leaves the already-open
#    Sample allocation alive after reader_image_preferences.rs retries open.
DROP_SAMPLE_RELEASE = (
    'reader_image_sample.rs',
    '        if let Some(guard) = guard {\n'
    '            self.observe_wake_attempt(guard, policy);\n'
    '            self.fail_open(BookFailure::Open(Status::OutOfMemory));\n'
    '            let _ = writeln!(home.bus.log, "Newt sample unavailable: insufficient reader heap headroom");',
    '        if let Some(guard) = guard {\n'
    '            self.saves.set_reader(ReaderIssue::Memory);\n'
    '            self.observe_wake_attempt(guard, policy);\n'
    '            let _ = writeln!(home.bus.log, "Newt sample unavailable: insufficient reader heap headroom");',
)

CLEAR_CONF = {
    'telemetry': 'sample',
    'card.absent': '',
    'card.back': '',
    'card.slow': '',
    'card.slow.ms': '',
    'card.slow.every': '',
    'card.after_refresh': '',
    'card.after_press': '',
    'card.button': '',
    'card.back.close': '',
    'open.eio': '',
    'open.slow': '',
    'open.back': '',
    'open.after_refresh': '',
    'open.skip': '',
    'store.refuse': '',
    'store.refuse.after': '',
    'store.drop': '',
    'heap.free': '',
    'heap.largest': '',
    'heap.largest.after': '',
    'xml.fail.after': '',
}


def screen_of(log: str):
    rows = STATUS.findall(log)
    return int(rows[-1]) if rows else None


def diag_of(log: str) -> dict[str, str]:
    return dict(DIAG_FIELD.findall(log.split(' DIAG ')[-1])) if ' DIAG ' in log else {}


def exit_of(directory: Path) -> str:
    path = directory / 'exit.txt'
    return path.read_text().strip() if path.exists() else ''


def write_conf(directory: Path, conf=None) -> None:
    preview_driver.write_conf(directory, {**CLEAR_CONF, **(conf or {})})


def run(binary: Path, directory: Path, keys, *, boot='power-on', conf=None,
        from_seed=True, drop_rtc=True):
    if from_seed:
        shutil.rmtree(directory / 'card')
        shutil.copytree(directory / 'seed-card', directory / 'card')
    preview_driver.fresh(directory)
    if drop_rtc:
        (directory / 'retained.bin').unlink(missing_ok=True)
    write_conf(directory, conf)
    return rust_preview.run(binary, directory, keys, boot)[1]


def seed_generated(binary: Path, directory: Path):
    """Build a generated EPUB, open it from Books, turn two pages, and go Home."""
    preview_driver.world(binary, directory, preview_driver.parse(['--library-fixture', 'empty']))
    books = directory / 'card/Newt/Books'
    books.mkdir(parents=True, exist_ok=True)
    (books / 'gen.epub').write_bytes(page_turn_fixtures.build_book('s'))
    run(binary, directory, (CONFIRM, CONFIRM, RIGHT, RIGHT, BACK), from_seed=False)
    shutil.copytree(directory / 'card', directory / 'seed-card')
    log = run(binary, directory, (BACK,))
    got = diag_of(log)
    assert screen_of(log) == READER and got.get('reader_open') == '1', (screen_of(log), got)
    place = (got['current_book'], got['actual_spine'], got['actual_character'])
    assert int(place[2]) > 0, f'expected saved non-zero character position, got {place}'
    return place


def reopen_place(binary: Path, directory: Path, *, boot='power-on', keys=None):
    if keys is None:
        log = run(binary, directory, (), boot=boot, from_seed=False, drop_rtc=(boot == 'power-on'))
        got = diag_of(log)
        if screen_of(log) != READER or got.get('reader_open') != '1':
            log = run(binary, directory, (BACK,), boot=boot, from_seed=False, drop_rtc=(boot == 'power-on'))
            got = diag_of(log)
    else:
        log = run(binary, directory, keys, boot=boot, from_seed=False, drop_rtc=(boot == 'power-on'))
        got = diag_of(log)
    if screen_of(log) != READER or got.get('reader_open') != '1':
        return None, f'reopen failed (screen={screen_of(log)}, diag={got})'
    return (got['current_book'], got['actual_spine'], got['actual_character']), None


def verify_failed_open_exits_and_recovers(
    binary: Path, directory: Path, label: str, saved, *,
    boot='power-on', open_keys=(BACK,), fault_conf=None, mutate=None, restore=None,
    expect_log=None,
):
    """Drive one failing open path and check:
    1. open fails closed on screen 4;
    2. Back reaches Home and a second open after clearing the fault keeps `saved`;
    3. Power sleeps cleanly and a second open after clearing the fault keeps `saved`.
    """
    def prepare():
        shutil.rmtree(directory / 'card')
        shutil.copytree(directory / 'seed-card', directory / 'card')
        if mutate:
            mutate(directory)

    # 1. Open fails on reading screen with reader_open=0.
    prepare()
    log = run(binary, directory, open_keys, boot=boot, conf=fault_conf,
              from_seed=False, drop_rtc=(boot == 'power-on'))
    got = diag_of(log)
    if screen_of(log) != READER or got.get('reader_open') != '0':
        return f'{label}: failed open did not land closed on reader screen (screen={screen_of(log)}, diag={got})'
    if expect_log:
        problem = expect_log(log, got)
        if problem:
            return f'{label}: {problem}'

    # 2. Back reaches Home, then Read after clearing the fault opens at `saved`.
    prepare()
    log = run(binary, directory, (*open_keys, BACK), boot=boot, conf=fault_conf,
              from_seed=False, drop_rtc=(boot == 'power-on'))
    if screen_of(log) != HOME or diag_of(log).get('reader_open') != '0':
        return f'{label}: Back did not reach Home (screen={screen_of(log)}, diag={diag_of(log)})'
    if restore:
        restore(directory)
    place, err = reopen_place(binary, directory)
    if err or place != saved:
        return f'{label}: Read after Back did not restore {saved} ({err or place})'

    # 3. Power sleeps cleanly, then Read after clearing the fault opens at `saved`.
    prepare()
    log = run(binary, directory, (*open_keys, POWER), boot=boot, conf=fault_conf,
              from_seed=False, drop_rtc=(boot == 'power-on'))
    if exit_of(directory) != 'sleep':
        return f'{label}: Power did not sleep (exit={exit_of(directory)!r}, screen={screen_of(log)})'
    if restore:
        restore(directory)
    place, err = reopen_place(binary, directory)
    if err or place != saved:
        return f'{label}: Read after Power sleep did not restore {saved} ({err or place})'
    return None


def delete_index(directory: Path) -> None:
    for path in (directory / 'card/Newt/Cache/Index').glob('*'):
        path.unlink()


def delete_pages(directory: Path) -> None:
    pages = directory / 'card/Newt/Cache/Pages'
    if pages.exists():
        for path in pages.glob('*'):
            path.unlink()


def index_write_refused(binary: Path):
    """index_image fails when writing the new index file is refused."""
    with tempfile.TemporaryDirectory(prefix='newt-fail-idx-write-') as td:
        d = Path(td)
        saved = seed_generated(binary, d)
        return verify_failed_open_exits_and_recovers(
            binary, d, 'index-write-refused', saved,
            fault_conf={'store.refuse': 'card-write:/newt-sd/Newt/Cache/Index/'},
            mutate=delete_index,
            expect_log=lambda log, diag: (
                None if ('Reader index: outcome=3 status=1 ' in log and diag.get('reader_status') == '1')
                else f'expected index outcome=3 status=1, got diag={diag}'
            ),
        )


def index_read_stalled_past_3s_budget(binary: Path):
    """index_image fails when every index read stalls past the 3 s cache budget."""
    with tempfile.TemporaryDirectory(prefix='newt-fail-idx-3s-') as td:
        d = Path(td)
        saved = seed_generated(binary, d)
        return verify_failed_open_exits_and_recovers(
            binary, d, 'index-read-3s-stall', saved,
            fault_conf={'card.slow': '/Cache/Index/', 'card.slow.ms': '3001', 'card.slow.every': '1'},
            expect_log=lambda log, diag: (
                None if ('Reader index: outcome=3 ' in log and diag.get('reader_open') == '0')
                else f'expected index_image failure on 3s-stalled reads (diag={diag}, index={INDEX_RESULT.findall(log)})'
            ),
        )


def index_open_timed_out(binary: Path):
    """index_image fails on 20 s open-budget timeout (not treated as a pause)."""
    with tempfile.TemporaryDirectory(prefix='newt-fail-idx-20s-') as td:
        d = Path(td)
        saved = seed_generated(binary, d)
        problem = verify_failed_open_exits_and_recovers(
            binary, d, 'index-20s-timeout', saved,
            fault_conf={'card.slow': '/Cache/Index/'},
            expect_log=lambda log, diag: (
                None if ('Reader index: outcome=3 status=10 ' in log
                         and any(int(c) == 2 for _, c in ROUTE.findall(log)))
                else f'expected 20s timeout cancel=2 in index_image (diag={diag}, routes={ROUTE.findall(log)})'
            ),
        )
        if problem:
            return problem
        # card.slow fires once per boot: Back -> Home -> Read in the same boot must reopen cleanly.
        log = run(binary, d, (BACK, BACK, BACK), conf={'card.slow': '/Cache/Index/'})
        got = diag_of(log)
        place = (got.get('current_book'), got.get('actual_spine'), got.get('actual_character'))
        if screen_of(log) != READER or got.get('reader_open') != '1' or place != saved:
            return f'index-20s-timeout: same-boot Read after Back did not reopen {saved} (screen={screen_of(log)}, diag={got})'
        return None


def books_open_failure_repaints(binary: Path):
    """Books shows the failure notice without another press."""
    with tempfile.TemporaryDirectory(prefix='newt-books-open-failure-') as td:
        d = Path(td)
        seed_generated(binary, d)
        # The scan checks elapsed time every 64 entries.
        for index in range(64):
            (d / 'seed-card/Newt/Books' / f'ignored-{index}.txt').touch()
        frame = d / 'frame.pbm'
        run(binary, d, (CONFIRM,))
        normal = note_strip(parse_pbm(frame.read_bytes()))
        for label, fault in (
            # A slow rollback scan replaces Opening with Loading.
            ('open timeout', {'card.slow': '/Cache/Index/', 'library.entry.ms': '10'}),
            ('wake destination unavailable', {
                'store.refuse': 'card-read:/newt-sd/Newt/State/newt-resume.nrs',
                'store.refuse.after': '2',
            }),
        ):
            log = run(binary, d, (CONFIRM, CONFIRM), conf=fault)
            if label == 'open timeout' and not (
                'Reader index: outcome=3 status=10 ' in log
                and any(int(cancel) == 2 for _, cancel in ROUTE.findall(log))
            ):
                return f'{label}: did not time out during the index open'
            if screen_of(log) != LIBRARY or diag_of(log).get('reader_open') != '0':
                return f'{label}: expected Books with a closed reader (screen={screen_of(log)}, diag={diag_of(log)})'
            notice = note_strip(parse_pbm(frame.read_bytes()))
            if not any(notice) or notice == normal:
                return f'{label}: the final panel did not show a Books failure notice'


def operate_image_read_failed(binary: Path):
    """operate_image fails after index_image hits the valid index."""
    with tempfile.TemporaryDirectory(prefix='newt-fail-operate-') as td:
        d = Path(td)
        saved = seed_generated(binary, d)
        # Sleep once so deep-sleep wake exercises open_boot_image -> index hit -> operate_image book read EIO.
        run(binary, d, (BACK, POWER), from_seed=True)
        saved_rtc = (d / 'retained.bin').read_bytes()
        shutil.rmtree(d / 'seed-card')
        shutil.copytree(d / 'card', d / 'seed-card')

        def setup(directory: Path) -> None:
            delete_pages(directory)
            # Force layout through the index hit. The picture path verifies the
            # EPUB before its first refresh, outside this fault's trigger window.
            (directory / 'card/Newt/Cache/resume.pic').unlink()
            (directory / 'retained.bin').write_bytes(saved_rtc)

        problem = verify_failed_open_exits_and_recovers(
            binary, d, 'operate-image-eio', saved,
            boot='deep-sleep', open_keys=(),
            fault_conf={'open.eio': '/Books/', 'open.after_refresh': '1'},
            mutate=setup,
            expect_log=lambda log, diag: (
                None if ('Reader index: outcome=0 status=0 ' in log and diag.get('reader_open') == '0')
                else f'expected index hit before operate_image failure (index={INDEX_RESULT.findall(log)}, diag={diag})'
            ),
        )
        if problem:
            return problem
        # open.eio fires once per boot: Back -> Home -> Read in the same boot must reopen cleanly.
        shutil.rmtree(d / 'card')
        shutil.copytree(d / 'seed-card', d / 'card')
        setup(d)
        log = run(binary, d, (BACK, BACK), boot='deep-sleep',
                  conf={'open.eio': '/Books/', 'open.after_refresh': '1'},
                  from_seed=False, drop_rtc=False)
        got = diag_of(log)
        place = (got.get('current_book'), got.get('actual_spine'), got.get('actual_character'))
        if screen_of(log) != READER or got.get('reader_open') != '1' or place != saved:
            return f'operate-image-eio: same-boot Read after Back did not reopen {saved} (screen={screen_of(log)}, diag={got})'
        return None


def admission_refused(binary: Path):
    """admit_image_memory refuses open when free heap is below the required floor."""
    with tempfile.TemporaryDirectory(prefix='newt-fail-admit-') as td:
        d = Path(td)
        saved = seed_generated(binary, d)
        return verify_failed_open_exits_and_recovers(
            binary, d, 'admission-free-heap', saved,
            fault_conf={'heap.free': '65536'},
            expect_log=lambda log, diag: (
                None if diag.get('reader_status') == '7'
                else f'expected OutOfMemory status=7, got diag={diag}'
            ),
        )


def prepare_source_missing(binary: Path):
    """prepare_image fails when the selected book file is missing from the card."""
    with tempfile.TemporaryDirectory(prefix='newt-fail-prepare-') as td:
        d = Path(td)
        saved = seed_generated(binary, d)
        book_bytes = (d / 'seed-card/Newt/Books/gen.epub').read_bytes()
        return verify_failed_open_exits_and_recovers(
            binary, d, 'prepare-source-missing', saved,
            mutate=lambda directory: (directory / 'card/Newt/Books/gen.epub').unlink(),
            restore=lambda directory: (directory / 'card/Newt/Books/gen.epub').write_bytes(book_bytes),
        )


def wake_open_index_failed(binary: Path):
    """open_boot_image on deep-sleep wake fails at index_image and leaves reader closed."""
    with tempfile.TemporaryDirectory(prefix='newt-fail-wake-') as td:
        d = Path(td)
        saved = seed_generated(binary, d)
        run(binary, d, (BACK, POWER), from_seed=True)
        saved_rtc = (d / 'retained.bin').read_bytes()
        shutil.rmtree(d / 'seed-card')
        shutil.copytree(d / 'card', d / 'seed-card')

        def setup(directory: Path) -> None:
            delete_index(directory)
            (directory / 'retained.bin').write_bytes(saved_rtc)

        return verify_failed_open_exits_and_recovers(
            binary, d, 'wake-open-index-refused', saved,
            boot='deep-sleep', open_keys=(),
            fault_conf={'store.refuse': 'card-write:/newt-sd/Newt/Cache/Index/'},
            mutate=setup,
        )


def seed_pending_recovery(binary, d):
    durable = seed_generated(binary, d)
    # Turn one more page and sleep with durable progress write refused -> RTC holds pending place.
    run(binary, d, (BACK, RIGHT, POWER),
        conf={'store.refuse': 'card-write:/newt-sd/Newt/State/nb'})
    pending_rtc = (d / 'retained.bin').read_bytes()
    pending_char = str(struct.unpack_from('<I', pending_rtc, 24)[0])
    assert int(pending_char) > int(durable[2]), (pending_char, durable)
    assert struct.unpack_from('<I', pending_rtc, 56)[0] == 0, 'expected unconfirmed checkpoint_saved=0'
    shutil.rmtree(d / 'seed-card')
    shutil.copytree(d / 'card', d / 'seed-card')
    want = (durable[0], durable[1], pending_char)
    return pending_rtc, want


def recovery_open_index_failed_keeps_pending_position(binary: Path):
    """A failed recovery open (unconfirmed checkpoint in RTC) still lets Back go
    Home and Power sleep while preserving the pending unsaved reading position."""
    with tempfile.TemporaryDirectory(prefix='newt-fail-recovery-') as td:
        d = Path(td)
        pending_rtc, want = seed_pending_recovery(binary, d)

        fault = {'store.refuse': 'card-write:/newt-sd/Newt/Cache/Index/'}

        # 1. Back reaches Home; sleeping from Home and waking + Read still restores the pending page.
        shutil.rmtree(d / 'card')
        shutil.copytree(d / 'seed-card', d / 'card')
        delete_index(d)
        (d / 'retained.bin').write_bytes(pending_rtc)
        log = run(binary, d, (BACK,), boot='deep-sleep', conf=fault, from_seed=False, drop_rtc=False)
        if screen_of(log) != HOME or diag_of(log).get('reader_open') != '0':
            return f'recovery-open: Back did not reach Home (screen={screen_of(log)}, diag={diag_of(log)})'

        shutil.rmtree(d / 'card')
        shutil.copytree(d / 'seed-card', d / 'card')
        delete_index(d)
        (d / 'retained.bin').write_bytes(pending_rtc)
        log = run(binary, d, (BACK, POWER), boot='deep-sleep', conf=fault, from_seed=False, drop_rtc=False)
        if exit_of(d) != 'sleep':
            return f'recovery-open: Back+Power did not sleep (exit={exit_of(d)!r})'
        place, err = reopen_place(binary, d, boot='deep-sleep', keys=(BACK,))
        if err or place != want:
            return f'recovery-open: Read after Back+sleep restored {err or place}, want pending {want}'

        # 2. Power directly from the failed recovery open sleeps and preserves pending page on wake.
        shutil.rmtree(d / 'card')
        shutil.copytree(d / 'seed-card', d / 'card')
        delete_index(d)
        (d / 'retained.bin').write_bytes(pending_rtc)
        log = run(binary, d, (POWER,), boot='deep-sleep', conf=fault, from_seed=False, drop_rtc=False)
        if exit_of(d) != 'sleep':
            return f'recovery-open: Power did not sleep (exit={exit_of(d)!r})'
        place, err = reopen_place(binary, d, boot='deep-sleep', keys=())
        if err or place != want:
            return f'recovery-open: wake after Power restored {err or place}, want pending {want}'
    return None


def settings_save_requires_recovery(binary):
    """A failed reopen of the pending page must stop Save before it writes NVS."""
    with tempfile.TemporaryDirectory(prefix='newt-fail-recovery-settings-') as td:
        d = Path(td)
        _, want = seed_pending_recovery(binary, d)
        delete_index(d)
        def preferences():
            return {path: path.read_bytes() for namespace in ('newt_prefs', 'newt_font')
                    for path in (d / 'nvs' / namespace).glob('*')}

        before = preferences()
        # A closed book's menu starts on Reading settings. Change orientation and font.
        keys = (CONFIRM, CONFIRM, CONFIRM, RIGHT, RIGHT, CONFIRM, RIGHT, RIGHT, RIGHT, CONFIRM)
        log = run(binary, d, (*keys, POWER), boot='deep-sleep', from_seed=False, drop_rtc=False,
                  conf={'store.refuse': 'card-write:/newt-sd/Newt/Cache/Index/'})
        if preferences() != before:
            return 'Settings Save wrote NVS before recovery succeeded'
        assert len(INDEX_RESULT.findall(log)) >= 2, log

        assert exit_of(d) == 'sleep'
        place, err = reopen_place(binary, d, boot='deep-sleep', keys=())
        if err or place != want:
            return f'Settings Save changed the pending page: {err or place}, wanted {want}'


def sample_admission_refused_closes_existing_owner(binary: Path):
    """Sample open -> Right -> idle save refused (pending recovery) -> parser
    alloc fails on next turn -> Settings Save retries open with largest block
    64,000 < 72,039. Admission refusal must release the old Sample backing
    while preserving the pending place across Power and next open."""
    fault = {
        'store.refuse': 'nvs-set:newt_reader',
        'xml.fail.after': '4',
        'heap.largest': '64000',
        'heap.largest.after': '5',
    }
    # Step 0: BACK opens Sample; 1: RIGHT moves to char 503; 2: WAIT_MINUTE
    # hits refused idle save (arms recovery at 503); 3: RIGHT fails parser
    # alloc (reader_open=0 while Sample stays alive); 4..11: Menu -> Settings
    # -> Save (five rows down) retries open_sample_image with largest=64000 < 72039.
    trigger = (BACK, RIGHT, WAIT_MINUTE, RIGHT, CONFIRM, CONFIRM, DOWN, DOWN, DOWN, DOWN, DOWN, CONFIRM)
    with tempfile.TemporaryDirectory(prefix='newt-failed-open-sample-adm-') as tmp:
        d = Path(tmp)
        preview_driver.world(binary, d, preview_driver.parse(['--library-fixture', 'empty']))
        # The baseline turn may now checkpoint. Give it separate NVS so the
        # admission sequence starts on the first page.
        baseline = d / 'baseline'
        preview_driver.world(binary, baseline, preview_driver.parse(['--library-fixture', 'empty']))
        log = run(binary, baseline, (BACK, RIGHT), from_seed=False)
        seed = diag_of(log)
        if seed.get('reader_open') != '1' or int(seed.get('actual_character', '0')) == 0:
            return f'sample-admission: baseline page turn did not move ({seed})'
        want = (seed['current_book'], seed['actual_spine'], seed['actual_character'])

        # 1. Admission refusal on retry closes the already-open Sample owner.
        preview_driver.world(binary, d, preview_driver.parse(['--library-fixture', 'empty']))
        log = run(binary, d, trigger, from_seed=False, conf=fault)
        if 'Reader admission: free=172032 largest=64000 ' not in log or 'Newt sample unavailable:' not in log:
            return 'sample-admission: retry did not hit largest-block guard'
        diag = diag_of(log)
        if diag.get('reader_open') != '0' or diag.get('current_book') != '0' or diag.get('actual_character') != '0':
            return f'sample-admission: existing Sample backing remained live ({diag})'

        # 2. Power sleeps and keeps the pending place; wake with memory restored reopens it.
        preview_driver.world(binary, d, preview_driver.parse(['--library-fixture', 'empty']))
        log = run(binary, d, trigger + (POWER,), from_seed=False, conf=fault)
        if exit_of(d) != 'sleep':
            return f'sample-admission: Power did not sleep (exit={exit_of(d)!r})'
        place, err = reopen_place(binary, d, boot='deep-sleep', keys=())
        if err or place != want:
            return f'sample-admission: wake after Power restored {err or place}, want pending {want}'

        # 3. Back leaves Settings -> Page -> Home with the owner closed; sleeping from Home
        #    and reopening once memory returns still restores the pending place.
        preview_driver.world(binary, d, preview_driver.parse(['--library-fixture', 'empty']))
        log = run(binary, d, trigger + (BACK, BACK), from_seed=False, conf=fault)
        if screen_of(log) != HOME or diag_of(log).get('current_book') != '0':
            return f'sample-admission: Back did not reach Home closed (screen={screen_of(log)}, diag={diag_of(log)})'
        preview_driver.world(binary, d, preview_driver.parse(['--library-fixture', 'empty']))
        log = run(binary, d, trigger + (BACK, BACK, POWER), from_seed=False, conf=fault)
        if exit_of(d) != 'sleep':
            return f'sample-admission: Back+Power did not sleep (exit={exit_of(d)!r})'
        place, err = reopen_place(binary, d, boot='deep-sleep', keys=(BACK,))
        if err or place != want:
            return f'sample-admission: Read after Back+sleep restored {err or place}, want pending {want}'
    return None


CASES = (
    books_open_failure_repaints,
    index_write_refused,
    index_read_stalled_past_3s_budget,
    index_open_timed_out,
    operate_image_read_failed,
    admission_refused,
    prepare_source_missing,
    wake_open_index_failed,
    recovery_open_index_failed_keeps_pending_position,
    settings_save_requires_recovery,
    sample_admission_refused_closes_existing_owner,
)


def main():
    binary = rust_preview.FIRMWARE if len(sys.argv) == 2 else rust_preview.build()
    for case in CASES:
        problem = case(binary)
        if problem:
            raise SystemExit(f'FAIL {case.__name__}: {problem}')
        print(f'PASS {case.__name__}')
    if negative_controls(__file__):
        control = rust_preview.control([DROP_CLOSE], optimize=False)
        for case in (
            index_write_refused,
            index_read_stalled_past_3s_budget,
            operate_image_read_failed,
            sample_admission_refused_closes_existing_owner,
        ):
            problem = case(control)
            if not problem:
                raise SystemExit(f'FAIL control drop-close -> {case.__name__} did not notice')
            print(f'PASS control drop-close -> {case.__name__}: {problem}')
        sample_control = rust_preview.control([DROP_SAMPLE_RELEASE], optimize=False)
        problem = sample_admission_refused_closes_existing_owner(sample_control)
        if not problem:
            raise SystemExit('FAIL control drop-sample-release -> sample_admission_refused_closes_existing_owner did not notice')
        print(f'PASS control drop-sample-release -> sample_admission_refused_closes_existing_owner: {problem}')
        skip_recovery = rust_preview.control([(
            'reader_image_preferences.rs',
            'if self.recovery.is_some() || !self.opened() {',
            'if false && (self.recovery.is_some() || !self.opened()) {',
        )], optimize=False)
        problem = settings_save_requires_recovery(skip_recovery)
        assert problem == 'Settings Save wrote NVS before recovery succeeded', problem
        print(f'PASS control skip-recovery: {problem}')
    print('PASS preview_reader_failed_open_test')


if __name__ == '__main__':
    main()
