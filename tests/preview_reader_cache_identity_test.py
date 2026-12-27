#!/usr/bin/env python3
"""Page cache identity in the host preview (#190): only what lays out a page
names its cache.

One card, several launches of the real firmware with the generated book S
(tools/page_turn_fixtures.py) at the product default settings:

1. Read two pages and idle, so the producer seals chapters 1 and 2 and the
   place is saved; then go Home.
2. Give the Pages files the names v0.8.0 gave them. Home must look the same,
   Read must land on the same page, and each chapter must rebuild once.
3. Turn the slim bar off, then change the refresh cadence: each is saved and
   rebuilds nothing.
4. Change the text size: both chapters rebuild under new names.

After each Save, the newt_prefs record the firmware would load (its decoder
and A/B rules, ported below) must hold exactly the settings the upgraded read
started from plus that Save's change. Controls rewrite a saved record to a
wrong valid cadence, downgrade the 34 px record to version 2 (which firmware
rejects, falling back to the older slot) and give both records one sequence
(which firmware treats as ambiguous); each must fail the same check.

Each launch's `Reader action` and producer `PC start`/`PC finish` rows must
match the expected sequence exactly; doctored copies of those logs check that
an extra, missing or repeated build fails. The text size launch shows the test
sees a rebuild when one is due. Restoring the v0.8.0 identity itself is
controlled in rust/tests/reader_short_turn/upgrade.rs: the preview links the
reader as a prebuilt library, which its controls can't edit. The world
reports a known battery (`--telemetry sample`) so the producer runs.

A separate cold boot uses a v0.8.1 card and preferences. It checks the first
rebuild, reads the old receipt and title, and checks that the next cold boot
hits Pages. A compiled control opens at character zero during the rebuild.
The Home Read check also traces one fewer Pages lookup, restores identical
pixels and rejects a stale mount or cache name. A file changed on the second
open exercises the checked read after a successful presence probe.
"""
from collections import Counter
from pathlib import Path
import hashlib
import re
import shutil
import struct
import sys
import tempfile
import zlib
from zipfile import ZipFile

ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / 'tools'), str(ROOT / 'rust/host/preview')]
import page_turn_fixtures  # noqa: E402
import preview_driver  # noqa: E402
import rust_preview  # noqa: E402
from gate_tier import negative_controls  # noqa: E402
from preview_driver import BACK, CONFIRM, LEFT, POWER, RIGHT, WAIT_MINUTE  # noqa: E402
from preview_reader_wake_support import durable_slot, write_slot  # noqa: E402

ACTION = re.compile(r'^Reader action: schema=\d+ total=\d+ residual=\d+ flags=\d+ '
                    r'actions=(\d+) route=(\d+) miss=(\d+)$')
START = re.compile(r'^PC start: at=\d+ from=(\d+) next=(\d+)$')
FINISH = re.compile(r'^PC finish: at=\d+ status=(\d+) interrupted=(\d+)$')
ROWS = {'Reader action: ': ('turn', ACTION), 'PC start: ': ('build', START), 'PC finish: ': ('sealed', FINISH)}
CHARACTER = re.compile(r'\bactual_character=(\d+)')

# Revision 5 filenames pinned from a v0.8.0 build of this world. The rename
# exercises the retired namespace. The v0.8.1 card below has legacy envelopes.
V080_NAMES = (
    '234dd21bc87c6a76db0ce88283284c41562343e90b7fa87271dc24ec65280f5d',
    '8f245c8b851af27665821c9e411dc4c8f350448cf3fc0f827913b83c8b7d3ead',
)

# From a reading page: the menu, then Reading settings. Rows: Orientation,
# Text size, Font, Slim bar, Refresh, Save, Cancel.
SETTINGS = (CONFIRM, RIGHT, RIGHT, CONFIRM)
BAR_OFF = (*SETTINGS, RIGHT, RIGHT, RIGHT, CONFIRM, RIGHT, RIGHT, CONFIRM, RIGHT, LEFT)
NEXT_REFRESH = (*SETTINGS, RIGHT, RIGHT, RIGHT, RIGHT, CONFIRM, RIGHT, CONFIRM, RIGHT, LEFT)
NEXT_SIZE = (*SETTINGS, RIGHT, CONFIRM, RIGHT, RIGHT, RIGHT, RIGHT, CONFIRM, RIGHT, LEFT)


def turn(route, miss=0):
    """One press's action row. Route bits (ReaderOpenRoute): 1 probe, 2 hit, 4 laid out."""
    return ('turn', 1, route, miss)


HIT, MENU, LAID_OUT = turn(3), turn(0), turn(5, miss=2)
CHAPTERS_1_AND_2 = (('build', 0, 0), ('sealed', 0, 0), ('build', 0, 1), ('sealed', 0, 0))
# The resumed page, ten menu presses, Save's redraw, then next and back.
SAVED_CACHED = (HIT, *[MENU] * 10, HIT, HIT, HIT)
EXPECTED = {
    'seed': (MENU, LAID_OUT, *CHAPTERS_1_AND_2, HIT, HIT),
    'home': (HIT, MENU),
    'upgraded home': (),
    'upgraded read': (LAID_OUT, *CHAPTERS_1_AND_2),
    'bar off': SAVED_CACHED,
    'refresh': SAVED_CACHED,
    'text size': (HIT, *[MENU] * 10, LAID_OUT, *CHAPTERS_1_AND_2, HIT, HIT),
}
# Each Save's loaded settings after the orientation: (slim bar, refresh pages, text size byte).
SAVED = {'bar off': (0, 5, 0), 'refresh': (0, 10, 0), 'text size': (0, 10, 34)}
# The firmware's newt_prefs NVS keys (SLOT_KEYS, rust/core/src/durable.rs), and
# the settings it keeps when both are missing (ViewSettings::default).
SLOTS = ('slot0', 'slot1')
DEFAULTS = (0, 1, 5, 0)


def events(log):
    """Every action and producer run row, in order; a row that doesn't parse breaks the sequence."""
    found = []
    for line in log.splitlines():
        for prefix, (kind, pattern) in ROWS.items():
            if line.startswith(prefix):
                match = pattern.match(line)
                found.append((kind, *map(int, match.groups())) if match else ('unreadable', line))
    return found


def mismatch(expected, log):
    found = events(log)
    for index, (want, got) in enumerate(zip(expected, found)):
        if want != got:
            return f'event {index}: expected {want}, got {got}'
    if len(found) != len(expected):
        return f'{len(found)} events, expected {len(expected)}'
    return None


def u32(record, at):
    return int.from_bytes(record[at:at + 4], 'little')


def decode(record):
    """Preferences::decode (rust/core/src/preferences.rs): (sequence,
    (orientation, slim bar, refresh pages, text size byte)), or 'corrupt' or
    'unsupported'. There is no host decoder to reuse, so this follows it rule
    for rule, in its order."""
    if len(record) < 8 or record[:4] != b'NWTP':
        return 'corrupt'
    version = u32(record, 4)
    if not 1 <= version <= 4:
        return 'unsupported'
    if len(record) < 16 or record[12] > 2 or (record[12] == 2 and version < 3) \
            or not (record[15] == 0 or (version == 4 and record[15] in (22, 24, 27, 34))):
        return 'corrupt'
    if len(record) != 24 or record[13] > 1 or u32(record, 20) != zlib.crc32(record[:20]) \
            or (version == 1 and record[14] != 0) or (version > 1 and record[14] not in (1, 5, 10)) \
            or any(record[16:20]):
        return 'corrupt'
    return u32(record, 8), (record[12], record[13], 5 if version == 1 else record[14], record[15])


def select(slots):
    """PreferencesStore::read_and_select (rust/core/src/preferences_store.rs)
    over [slot0, slot1], None for a missing key: the active slot's index, None
    when both are missing, or why firmware loads neither."""
    read = ['missing' if slot is None else 'failed' if len(slot) > 24 else decode(slot) for slot in slots]
    for error in ('failed', 'unsupported'):
        if error in read:
            return f'newt_prefs {error}'
    valid = [index for index, value in enumerate(read) if not isinstance(value, str)]
    if len(valid) == 2:
        delta = (read[0][0] - read[1][0]) % 2**32
        if delta == 2**31 or (delta == 0 and slots[0] != slots[1]):
            return 'newt_prefs ambiguous'
        return int(delta >= 2**31)
    if valid:
        return valid[0]
    return None if read == ['missing', 'missing'] else 'newt_prefs corrupt'


def loaded(slots):
    """The settings firmware loads from these slots, or why it loads none."""
    index = select(slots)
    if isinstance(index, str):
        return index
    return DEFAULTS if index is None else decode(slots[index])[1]


def save_problem(slots):
    """None if each Save's loaded settings are the upgraded read's orientation
    plus exactly that Save's change, else the first that isn't."""
    before = loaded(slots['upgraded read'])
    if isinstance(before, str):
        return f'upgraded read: {before}'
    for name, change in SAVED.items():
        expected = (before[0], *change)
        saved = loaded(slots[name])
        if saved != expected:
            return f'{name}: saved {saved}, expected {expected}'
    return None


class Card:
    """One preview world whose card, NVS and retained state carry across launches."""

    def __init__(self, binary, directory):
        self.binary, self.directory, self.logs, self.slots = binary, directory, {}, {}
        preview_driver.world(binary, directory, preview_driver.parse(
            ['--telemetry', 'sample', '--library-fixture', 'empty']))
        books = directory / 'card/Newt/Books'
        books.mkdir(parents=True, exist_ok=True)
        (books / 'book-s.epub').write_bytes(page_turn_fixtures.build_book('s'))
        self.pages = directory / 'card/Newt/Cache/Pages'

    def launch(self, name, keys):
        """(final frame, saved character, whether the prefs record changed), after checking the rows."""
        preview_driver.fresh(self.directory)
        prefs = self.prefs()
        frames, log = rust_preview.run(self.binary, self.directory, keys)
        self.logs[name], self.slots[name] = log, self.prefs()
        problem = mismatch(EXPECTED[name], log)
        assert problem is None, f'{name}: {problem}'
        diag = [line for line in (self.directory / 'receipt.txt').read_text().splitlines()
                if line.startswith('DIAG ')]
        return frames[-1], int(CHARACTER.search(diag[-1])[1]), self.prefs() != prefs

    def prefs(self):
        """[slot0, slot1] bytes, None for a missing key, so a gap can't shift the other slot."""
        paths = [self.directory / 'nvs/newt_prefs' / key for key in SLOTS]
        return [path.read_bytes() if path.exists() else None for path in paths]

    def files(self):
        """{name: bytes} of the Pages folder (canonical 8.3 `.FBP` and legacy `.fibp`)."""
        return {path.name: path.read_bytes() for path in list(self.pages.glob('*.FBP')) + list(self.pages.glob('*.fibp'))}

    def rename_to_v080(self):
        book = '0' * 64
        for path, old_name in zip(sorted(self.pages.glob('*.FBP')), V080_NAMES, strict=True):
            path.rename(self.pages / f'{book}-{old_name}.fibp')


def journey(binary, directory):
    card = Card(binary, directory)
    page, saved, _ = card.launch('seed', (CONFIRM, CONFIRM, RIGHT, RIGHT, WAIT_MINUTE))
    assert saved > 0, 'the seed never left the first page'
    seeded_files = card.files()
    current_names = set(seeded_files)
    assert len(current_names) == len(V080_NAMES), f'unexpected seed Pages: {sorted(current_names)}'
    route_hashes = {raw[-36:-4].hex() for raw in seeded_files.values()}
    assert route_hashes.isdisjoint(V080_NAMES), 'the new build reused a v0.8.0 Pages route hash'
    home, _, _ = card.launch('home', (BACK,))

    card.rename_to_v080()
    shown, _, _ = card.launch('upgraded home', ())
    assert shown == home, 'Home looks different after the upgrade'
    shown, character, _ = card.launch('upgraded read', (BACK,))
    assert (shown, character) == (page, saved), f'Read landed on character {character}, not {saved}'
    rebuilt = card.files()
    assert set(rebuilt) == current_names, f'unexpected Pages files after legacy sweep: {sorted(rebuilt)}'

    # Reading a saved place does not replace Home's wake destination.
    # Sleep in the reader to prepare the next launch's cached wake.
    preview_driver.fresh(directory)
    rust_preview.run(binary, directory, (BACK, POWER))
    bar_off, character, saved_choice = card.launch('bar off', BAR_OFF)
    assert saved_choice and bar_off != page and character == saved, 'the slim bar did not turn off in place'
    shown, character, saved_choice = card.launch('refresh', NEXT_REFRESH)
    assert saved_choice and shown == bar_off and character == saved, 'the refresh change was not saved in place'
    assert card.files() == rebuilt, 'a presentation setting changed the Pages files'

    _, _, saved_choice = card.launch('text size', NEXT_SIZE)
    # Each Save stores exactly its one change: bar off, refresh 5 -> 10, then 30 -> 34 px.
    problem = save_problem(card.slots)
    assert problem is None, problem
    resized = card.files()
    assert saved_choice and len(resized) == len(rebuilt) + 2 and set(rebuilt) < set(resized), \
        f'the text size change did not add two chapters: {sorted(resized)}'
    return card


def doctored(log, change):
    lines = log.splitlines()
    change(lines)
    return '\n'.join(lines)


def first(lines, pattern):
    return next(i for i, line in enumerate(lines) if pattern.match(line))


def drop_builds(lines):
    lines[:] = [line for line in lines if not (START.match(line) or FINISH.match(line))]


def build_again(lines):
    at = first(lines, FINISH) + 1
    lines[at:at] = ['PC start: at=0 from=0 next=0', 'PC finish: at=0 status=0 interrupted=0']


def build_after_save(lines):
    lines.append('PC start: at=0 from=0 next=0')


# Each a slack the sequence check must refuse: (launch, change, its exact failure).
LOG_CONTROLS = {
    'v0.8.0 Pages accepted instead of rebuilt': ('upgraded read', drop_builds, '1 events, expected 5'),
    'chapter 1 rebuilt twice after the upgrade': ('upgraded read', build_again,
                                                  "event 3: expected ('build', 0, 1), got ('build', 0, 0)"),
    'the slim bar change rebuilds': ('bar off', build_after_save, '15 events, expected 14'),
    'the refresh change rebuilds': ('refresh', build_after_save, '15 events, expected 14'),
}


def rewritten(slots, index, at, value):
    """slots with slot index's bytes from at replaced by value, its CRC recomputed."""
    slots = [bytearray(slot) for slot in slots]
    record = slots[index]
    record[at:at + len(value)] = value
    record[20:] = zlib.crc32(record[:20]).to_bytes(4, 'little')
    return [bytes(slot) for slot in slots]


# Each a saved record the Save check must refuse: (launch, rewrite of its
# slots given the active index, the exact failure under orientation o).
SAVE_CONTROLS = {
    'a valid but wrong cadence': (
        'refresh', lambda slots, at: rewritten(slots, at, 14, b'\x01'),
        'refresh: saved ({o}, 0, 1, 0), expected ({o}, 0, 10, 0)'),
    'the 34 px record downgraded to version 2': (
        'text size', lambda slots, at: rewritten(slots, at, 4, (2).to_bytes(4, 'little')),
        'text size: saved ({o}, 0, 10, 0), expected ({o}, 0, 10, 34)'),
    'both records on one sequence': (
        'text size', lambda slots, at: rewritten(slots, 1 - at, 8, slots[at][8:12]),
        'text size: saved newt_prefs ambiguous, expected ({o}, 0, 10, 34)'),
}


# Generated by the v0.8.1 host firmware (ed9e5bb), using the synthetic book S.
# Open S, turn twice, idle, turn Slim bar off in Reading settings, idle and
# sleep. Keep its SD and preference files with the optional resume picture
# omitted, so the first paint must come from Pages. Each boot has fresh RAM/RTC.
V081_CARD = ROOT / 'tests/fixtures/reader-v081-card.zip'
V081_READING_FRAME = '067e346061ef98cae6fb356f8bd0808ab2e26333f274af245776a68227b49137'
V081_CHARACTER = 1075
LOSE_POSITION = (
    'reader_book_run.rs',
    'request.saved, policy,',
    'Progress { locator: newt_core::progress::Locator { character: 0, ..request.saved.locator }, ..request.saved }, policy,',
)


def v081_upgrade(binary, directory):
    with ZipFile(V081_CARD) as fixture:
        fixture.extractall(directory)
    card = directory / 'card/Newt'
    pages = card / 'Cache/Pages'
    prior_pages = {path: path.read_bytes() for path in pages.glob('*.fibp')}
    receipt, = (card / 'Cache/Imported').glob('*.receipt')
    title, = (card / 'Cache/Meta').glob('*.ntsm')
    progress, = (card / 'State').glob('nb*.nrs')
    settings = [directory / 'nvs/newt_prefs' / slot for slot in SLOTS]
    records = {path: path.read_bytes() for path in (progress, *settings)}
    assert len(prior_pages) == 2
    assert b'Synthetic Short Chapters (S)' in title.read_bytes()
    assert loaded([records[path] for path in settings]) == (0, 0, 5, 0)
    preview_driver.write_conf(directory, {'telemetry': 'sample', 'card.trace': '/newt-sd/Newt',
                                           'card.trace.reads': '1', 'script.final-settle-ms': 8000})
    settled, log = rust_preview.run(binary, directory, (WAIT_MINUTE,), boot_kind='power-on')
    problem = mismatch((LAID_OUT, *CHAPTERS_1_AND_2), log)
    assert problem is None, f'v0.8.1 Pages did not rebuild: {problem}'
    diag = dict(re.findall(r'(\w+)=(\d+)', log.split(' DIAG ')[-1].splitlines()[0]))
    assert (diag['restored'], diag['reader_open'], diag['actual_spine']) == ('1', '1', '0')
    if int(diag['actual_character']) != V081_CHARACTER:
        return f"rebuild lost reading position: character {diag['actual_character']}"
    new_receipt, = (card / 'Cache/Imported').glob('*.RCP')
    assert new_receipt.read_bytes()[:8] == b'NTRV0002'
    rebuilt = {path: path.read_bytes() for path in pages.glob('*.FBP')}
    assert len(rebuilt) == 2, f'expected 2 rebuilt 8.3 .FBP pages, got {sorted(rebuilt)}'
    assert not list(pages.glob('*.fibp')), 'v0.8.1 legacy .fibp files were not swept by Pages census'
    assert all(path.read_bytes() == data for path, data in records.items()), 'cold open changed durable records'

    preview_driver.fresh(directory)
    (directory / 'retained.bin').unlink(missing_ok=True)
    preview_driver.write_conf(directory, {'script.final-settle-ms': 500})
    cached, log = rust_preview.run(binary, directory, (), boot_kind='power-on')
    assert events(log) == [HIT], 'second cold boot rebuilt Pages again'
    assert cached[-1] == settled[-1], 'cached legacy open changed the picture-free page'
    assert hashlib.sha256(cached[-1]).hexdigest() == V081_READING_FRAME, 'v0.8.1 page or settings changed'
    assert progress.read_bytes() == records[progress], 'exact legacy open rewrote the record'
    assert rebuilt == {path: path.read_bytes() for path in pages.glob('*.FBP')}

    new_title, = (card / 'Cache/Meta').glob('*.NSM')
    new_title_bytes = new_title.read_bytes()
    assert b'Synthetic Short Chapters (S)' in new_title_bytes

    preview_driver.fresh(directory)
    (directory / 'retained.bin').unlink(missing_ok=True)
    rust_preview.run(binary, directory, (BACK,), boot_kind='power-on')
    trace = (directory / 'card-trace.txt').read_text()
    assert any(row.startswith('read ') and row.endswith(new_title.name) for row in trace.splitlines())
    assert new_title.read_bytes() == new_title_bytes, 'Home rewrote the saved title'


# The Pages trace includes attempted opens and distinct native stat/fstat calls.
PAGES_TRACE = {
    'card.trace': '/newt-sd/Newt/Cache/Pages/',
    'card.trace.calls': '1',
    'script.final-settle-ms': 500,
}
OPEN_ROUTE = re.compile(r'^Reader route: flags=(\d+) terminal=(\d+) status=(\d+) .* ready=(\d+) ', re.M)
PAGE = re.compile(r'^Reader page: spine=(\d+) page=\d+ count=\d+ character=(\d+)$', re.M)
WARM_HIT, WARM_MISS = 1 << 1, 1 << 2
CACHE_MISS, ORDINARY_PAGE = 1 << 16, 1 << 18
PROBE_CALLS = ('card-open', 'close', 'card-stat', 'card-fstat', 'card-seek', 'card-read')
# One more scoped presence check opens and closes a descriptor, reads the
# envelope, and checks the path and descriptor before and after it.
EXTRA_PROBE = (1, 1, 2, 2, 1, 1)


def reopen(binary, seed, name, *, remove=None, replaced=False, **conf):
    world = seed.parent / name
    shutil.copytree(seed, world)
    preview_driver.fresh(world)
    (world / 'card/Newt/Cache/resume.pic').unlink(missing_ok=True)
    if remove is not None:
        (world / 'card/Newt/Cache/Pages' / remove).unlink()
    if replaced:
        (world / 'card/Newt/Books/book-s.epub').write_bytes(page_turn_fixtures.build_book('l'))
    preview_driver.write_conf(world, {**PAGES_TRACE, **conf})
    frames, log = rust_preview.run(binary, world, (BACK,))
    flags, terminal, status, ready = map(int, OPEN_ROUTE.findall(log)[-1])
    assert (terminal, status, ready) == (4, 0, 1), f'{name}: reader failed to open'
    spine, character = map(int, PAGE.findall(log)[-1])
    rows = [line.split(' ', 1) for line in (world / 'card-trace.txt').read_text().splitlines()]
    # Missing Meta identities also probe their legacy paths under Pages.
    rows = [(op, path) for op, path in rows if path.endswith('.FBP')]
    counts = Counter(op for op, _ in rows)
    chapter = next(Path(path).name for op, path in rows if op == 'card-open')
    return frames[-1], (spine, character), flags, chapter, tuple(counts[op] for op in PROBE_CALLS)


def warm_read_presence(binary, directory, controls):
    card = Card(binary, directory / 'seed')
    page, saved, _ = card.launch('seed', (CONFIRM, CONFIRM, RIGHT, RIGHT, WAIT_MINUTE))
    card.launch('home', (BACK,))
    frame, anchor, flags, chapter, calls = reopen(binary, card.directory, 'warm')
    assert saved > 0 and anchor == (0, saved) and frame == page and flags & WARM_HIT
    assert calls == (2, 2, 4, 4, 8, 8), f'expected one presence probe and one checked read, got {calls}'

    for name, fault in [('missing', {'remove': chapter}), ('corrupt on checked open', {'card.change': chapter})]:
        frame, exact, flags, _, _ = reopen(binary, card.directory, name, **fault)
        assert exact == anchor and frame == page, f'{name}: fallback changed the saved page'
        fallback = CACHE_MISS | ORDINARY_PAGE
        assert flags & fallback == fallback, f'{name}: expected checked cache miss and fallback, flags={flags}'
        if name == 'missing':
            assert flags & WARM_MISS, 'missing chapter staged as present'

    frame, exact, flags, _, _ = reopen(binary, card.directory, 'replaced book', replaced=True)
    assert exact == (0, 0) and frame != page and not flags & WARM_HIT, 'same-name replacement reused old pages'

    if controls:
        for name, edits in PRESENCE_CONTROLS.items():
            altered = rust_preview.control(edits, optimize=False)
            frame, exact, flags, _, other = reopen(altered, card.directory, name)
            assert exact == anchor and frame == page and flags & WARM_HIT, f'{name}: changed the restored page'
            extra = tuple(after - before for before, after in zip(calls, other, strict=True))
            assert extra == EXTRA_PROBE, f'{name}: expected the unhinted I/O, got delta {extra}'
        print(f'PASS: warm Read saved one scoped Pages lookup {dict(zip(PROBE_CALLS, EXTRA_PROBE))}')
    print('PASS: warm Read hit the exact saved anchor and frame; missing, corrupt and replaced files reopened safely')


def different_chapter(digest, spine, settings):
    # Change only the recorded identity after the real presence probe. This
    # simulates a stale result without changing the book or the rendering.
    write_name = 'present.copy_from_slice(name);'
    return ('reader_image_picture.rs', write_name,
            f'assert!(newt_phased_reader::cached({settings}, {digest}, {spine},\n'
            '    &mut crate::reader_hash::PackageHasher::from_live_sdk(), &mut |other| {\n'
            '        present.copy_from_slice(other); true\n'
            '    }));')


PRESENCE_CONTROLS = {
    'mismatched mount': [
        # The Hub-off open; the Hub's own copy follows its cfg.
        ('reader_image_open.rs', '(name, home.bus.board.sd_mount_generation()))\n        };',
         '(name, home.bus.board.sd_mount_generation().wrapping_sub(2)))\n        };'),
    ],
    'mismatched digest': [different_chapter('&[0; 32]', 'binding.anchor.spine', 'binding.settings')],
    'mismatched spine': [different_chapter('&binding.book', 'binding.anchor.spine + 1', 'binding.settings')],
    'mismatched layout': [different_chapter(
        '&binding.book', 'binding.anchor.spine',
        'newt_reader_ui::ViewSettings { text_size: newt_core::preferences::TextSize::Px34, ..binding.settings }')],
}


def main():
    binary = rust_preview.FIRMWARE if len(sys.argv) == 2 else rust_preview.build()
    with tempfile.TemporaryDirectory(prefix='newt-cache-identity-') as scratch:
        card = journey(binary, Path(scratch))
    with tempfile.TemporaryDirectory(prefix='newt-v081-upgrade-') as scratch:
        problem = v081_upgrade(binary, Path(scratch))
        assert problem is None, problem
    controls = negative_controls(__file__)
    with tempfile.TemporaryDirectory(prefix='newt-warm-presence-') as scratch:
        warm_read_presence(binary, Path(scratch), controls)
    if controls:
        mutant = rust_preview.control([LOSE_POSITION], optimize=False)
        with tempfile.TemporaryDirectory(prefix='newt-v081-upgrade-control-') as scratch:
            problem = v081_upgrade(mutant, Path(scratch))
            assert problem == 'rebuild lost reading position: character 0', problem
    print('PASS: v0.8.1 cold boot rebuilt Pages once, restored the saved page and settings, and reused its receipt and title')
    logs = card.logs
    for label, (name, change, failure) in LOG_CONTROLS.items():
        problem = mismatch(EXPECTED[name], doctored(logs[name], change))
        assert problem == failure, f'log control {label}: {problem!r}'
    orientation = loaded(card.slots['upgraded read'])[0]
    for label, (name, change, failure) in SAVE_CONTROLS.items():
        problem = save_problem({**card.slots, name: change(card.slots[name], select(card.slots[name]))})
        assert problem == failure.format(o=orientation), f'save control {label}: {problem!r}'
    print('PASS: v0.8.0 Pages rebuild once with Home and the page unchanged; the slim bar and refresh '
          f'keep the cache; a text size change rebuilds; each Save stores exactly its setting; '
          f'{len(LOG_CONTROLS)} log controls and {len(SAVE_CONTROLS)} saved-record controls fail')


if __name__ == '__main__':
    main()
