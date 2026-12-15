#!/usr/bin/env python3
"""newt-preview's command line: the real firmware, built for the host by
tools/rust_preview.py, driven through one preview world.

A world is a folder the C fakes read (rust/host/preview/fakes): the card,
NVS, the clock, the app slots and fixture.conf. Every flag becomes data in
that world or presses on its buttons; the firmware decides every screen.
A preview runs in two parts. Setup boots a new card and answers Quick Start
(and any reader preference) with real presses, then seeds statistics by
reading on fixture dates. The preview then cold-boots that card, reaches
--screen and plays --actions. stdout is the last frame as PBM; stderr is the
firmware's own DEV USB replies (HELLO, DIAG, STATUS, FRAME).

Exit codes: 2 invalid input, 3 a book did not open.
"""
import argparse
import json
import os
from pathlib import Path
import shutil
import sys
import tempfile
from xml.etree import ElementTree as ET
import zipfile
import zlib

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / 'tools'), str(ROOT / 'rust/host/preview')]
import rust_preview  # noqa: E402
from rust_preview import WAKE  # noqa: E402
import update_fixtures  # noqa: E402

BACK, CONFIRM, LEFT, RIGHT, UP, DOWN, POWER, WAIT_MINUTE, QUEUED = range(9)
# action_for_button: Back is Read on Home, so "read" and "back" are one button.
ACTIONS = {'previous': LEFT, 'up': UP, 'next': RIGHT, 'down': DOWN, 'activate': CONFIRM,
           'back': BACK, 'read': BACK, 'sleep': POWER, 'wake': WAKE}
# From Home, whose Books section has focus after a cold boot. Apps is the
# fifth row of Settings.
SETTINGS = [RIGHT, RIGHT, CONFIRM]
SCREENS = {'home': [], 'library': [CONFIRM], 'stats': [RIGHT, CONFIRM], 'device': SETTINGS,
           'app': SETTINGS + [RIGHT] * 4 + [CONFIRM], 'epub': [BACK], 'sleeping': [POWER]}
# Quick Start from a new card: skip it, or Start and answer its five steps
# (reading orientation, skip the time zone and Wi-Fi, Books' Next, Report
# reading days No which is focused by default so fixture worlds never report),
# then Done.
SKIP_QUICK_START = [RIGHT, CONFIRM]
QUICK_START = {'portrait': [CONFIRM, CONFIRM, DOWN, CONFIRM, DOWN, CONFIRM, CONFIRM, CONFIRM, CONFIRM],
               'landscape-ccw': [CONFIRM, DOWN, CONFIRM, DOWN, CONFIRM, DOWN, CONFIRM, CONFIRM, CONFIRM, CONFIRM],
               'landscape-cw': [CONFIRM, DOWN, DOWN, CONFIRM, DOWN, CONFIRM, DOWN, CONFIRM, CONFIRM, CONFIRM,
                                CONFIRM]}
# From Home: the sample's Reading settings, its slim bar switched off, saved.
# Rows: Orientation, Text size, Font, Slim bar, Refresh, Save, Cancel.
BAR_OFF = [BACK, CONFIRM, RIGHT, RIGHT, CONFIRM, RIGHT, RIGHT, RIGHT, CONFIRM, RIGHT, RIGHT, CONFIRM, BACK]
TELEMETRY = ('unknown', 'sample')
STATS = ('ready', 'counting', 'undated', 'unavailable', 'newer', 'crossink', 'crossink-undated')
LIBRARIES = ('healthy', 'four', 'no-covers', 'cover-fault', 'shelf', 'sparse', 'long-title', 'loading',
             'unavailable', 'empty')
# --app-package: the card app worlds. Each seeds /Newt/Apps and NVS from the
# invented apps in tests/fixtures/apps; `installed` and `revert` first install
# Quiet Hour with real presses in setup, so the preview boots after it.
APP_PACKAGES = ('offer', 'long', 'damaged', 'newer', 'many', 'unreadable', 'changed', 'storage',
                'unconfirmed', 'installed', 'revert', 'unavailable')
APP_FIXTURES = ROOT / 'tests/fixtures/apps'
POCKET_PAUSE = ROOT / 'rust/tiny-app/src/pocket-pause.app'
SAMPLE = ROOT / 'tests/fixtures/the-small-lantern.epub'
COVER_ART = ROOT / 'tests/fixtures/library-cover-images'
LONG_TITLE = 'A very long title about the quiet orchard and the letters we carried home from the shore'
# Statistics' fixture dates: three evenings of reading, the last on "today".
TODAY = (2026, 11, 3)
READING = [((2026, 10, 30, 20, 0), 40), ((2026, 11, 1, 8, 0), 25), ((2026, 11, 3, 22, 0), 12)]


class Invalid(ValueError):
    """Input the old preview rejected with exit 2."""


def clock_registers(year, month, day, hour, minute):
    """DS3231 registers (BCD, UTC): what the board fake's clock reads."""
    bcd = lambda value: (value // 10) << 4 | value % 10
    weekday = __import__('datetime').date(year, month, day).isoweekday()
    return bytes([0, bcd(minute), bcd(hour), weekday, bcd(day), bcd(month), bcd(year % 100)]) + bytes(9)


def pcf8563(year, month, day, hour, minute, second=0, *, control1=0x00, vl=False, clkout=0x80):
    """PCF8563 registers 0x00..0x0f: what the A4 board fake's clock reads."""
    bcd = lambda value: (value // 10) << 4 | value % 10
    regs = bytearray(16)
    regs[0x00] = control1
    regs[0x02] = bcd(second) | (0x80 if vl else 0x00)
    regs[0x03] = bcd(minute)
    regs[0x04] = bcd(hour)
    regs[0x05] = bcd(day)
    regs[0x06] = __import__('datetime').date(year, month, day).isoweekday() - 1
    regs[0x07] = bcd(month) | (0x80 if year < 2000 else 0x00)
    regs[0x08] = bcd(year % 100)
    regs[0x0d] = clkout
    return bytes(regs)


def set_clock(directory, a4, when=None):
    """The next run's clock chip: the X3's DS3231 or the A4's PCF8563, set to
    `when` (year, month, day, hour, minute) or left unset."""
    path = directory / ('pcf8563.bin' if a4 else 'clock.bin')
    path.unlink(missing_ok=True)
    if when:
        path.write_bytes((pcf8563 if a4 else clock_registers)(*when))


def clock_value(text):
    hours, colon, minutes = text.partition(':')
    if not (len(text) == 5 and colon and hours.isdigit() and minutes.isdigit()
            and int(hours) < 24 and int(minutes) < 60):
        raise Invalid(f'--clock needs HH:MM, not {text!r}')
    return int(hours), int(minutes)


def date_value(text):
    try:
        day = __import__('datetime').date.fromisoformat(text)
    except ValueError:
        raise Invalid(f'--date needs YYYY-MM-DD, not {text!r}') from None
    if len(text) != 10:
        raise Invalid(f'--date needs YYYY-MM-DD, not {text!r}')
    # The DS3231 fake stores two year digits and no century bit.
    if not 2000 <= day.year <= 2099:
        raise Invalid(f'--date needs a year from 2000 to 2099, not {day.year}')
    return day.year, day.month, day.day


def action_codes(text):
    """Comma-separated presses. "a+b" presses b before a's screen settles, so
    one input drain handles both; wake cannot join a group."""
    groups = [group.split('+') for group in text.split(',')]
    if (sum(map(len, groups)) > 1024 or any(name not in ACTIONS for group in groups for name in group)
            or any(len(group) > 1 and 'wake' in group for group in groups)):
        raise Invalid(f'--actions: {text!r}')
    codes = []
    for first, *queued in groups:
        codes.append(ACTIONS[first])
        for name in queued:
            codes += [QUEUED, ACTIONS[name]]
    return codes


def choice(flag, value, allowed):
    if value not in allowed:
        raise Invalid(f'{flag}: {value!r}')
    return value


def parse(arguments):
    """The old CLI's flags, validated before anything boots."""
    if len(arguments) % 2:
        raise Invalid('missing argument value')
    flags = {}
    for flag, value in zip(arguments[::2], arguments[1::2]):
        flags.setdefault(flag, []).append(value)
    def last(flag, default=None):
        return flags.get(flag, [default])[-1]
    known = {'--screen', '--telemetry', '--actions', '--clock', '--reader-orientation', '--reader-progress-bar',
             '--stats', '--other-firmware', '--update', '--library-fixture', '--build-id', '--build-date',
             '--working-preview', '--opening-preview', '--quick-start', '--quick-start-facts', '--radio',
             '--app-package', '--date', '--installer-setup'}
    unknown = set(flags) - known
    if unknown:
        raise Invalid(f'unknown flags {sorted(unknown)}')
    if '--date' in flags and '--clock' not in flags:
        raise Invalid('--date needs --clock')
    keys = []
    for screen in flags.get('--screen', []):
        keys += SCREENS[choice('--screen', screen, SCREENS)]
    for actions in flags.get('--actions', []):
        keys += action_codes(actions)
    other = last('--other-firmware', 'crossink')
    if other not in update_fixtures.OTHERS:
        raise Invalid(f'--other-firmware: {other!r}')
    update = last('--update')
    if update is not None:
        try:
            update_fixtures.update_world(update)
        except ValueError as error:
            raise Invalid(str(error)) from None
    for flag in ('--build-id', '--build-date', '--working-preview', '--opening-preview', '--quick-start',
                 '--quick-start-facts', '--radio'):
        if flag in flags:
            # The firmware's build identity is fixed at compile time, and these
            # states have no fixture in the real firmware yet (issue #357).
            raise Invalid(f'{flag} is not available in the firmware preview')
    return dict(
        keys=keys,
        installer_setup=choice('--installer-setup', last('--installer-setup'),
                               (None, 'consent', 'saving', 'mixed', 'saved')),
        telemetry=choice('--telemetry', last('--telemetry', 'unknown'), TELEMETRY),
        clock=clock_value(last('--clock')) if '--clock' in flags else None,
        date=date_value(last('--date')) if '--date' in flags else TODAY,
        orientation=choice('--reader-orientation', last('--reader-orientation'), (None, *QUICK_START)),
        bar=choice('--reader-progress-bar', last('--reader-progress-bar', 'on'), ('on', 'off')),
        stats=choice('--stats', last('--stats'), (None, *STATS)),
        library=choice('--library-fixture', last('--library-fixture', 'healthy'), LIBRARIES),
        other=other, update=update,
        app=choice('--app-package', last('--app-package'), (None, *APP_PACKAGES)))


def epub(path, title, identifier, cover=None):
    """The sample EPUB under another title and identifier, so each book's
    bytes differ; `cover` (0-3) adds one of the authored cover images."""
    opf, dc = 'http://www.idpf.org/2007/opf', 'http://purl.org/dc/elements/1.1/'
    ET.register_namespace('', opf)
    ET.register_namespace('dc', dc)
    with zipfile.ZipFile(SAMPLE) as source:
        package = ET.fromstring(source.read('OEBPS/content.opf'))
        package.find(f'.//{{{dc}}}title').text = title
        package.find(f'.//{{{dc}}}identifier').text = f'urn:newt-preview:{identifier}'
        if cover is not None:
            ET.SubElement(package.find(f'{{{opf}}}manifest'), f'{{{opf}}}item',
                          {'id': 'newt-cover', 'href': 'cover.png', 'media-type': 'image/png',
                           'properties': 'cover-image'})
        with zipfile.ZipFile(path, 'w', compression=zipfile.ZIP_STORED) as archive:
            for entry in source.infolist():
                data = ET.tostring(package) if entry.filename == 'OEBPS/content.opf' else source.read(entry)
                archive.writestr(entry, data)
            if cover is not None:
                archive.writestr('OEBPS/cover.png', (COVER_ART / f'style-{cover}.png').read_bytes())
    os.utime(path, (1790812800, 1790812800))


def prepare_covers(books, covers):
    """Offline-prepared covers, as tools/prepare-library-covers.py makes them.
    The firmware can redraw these PNG covers itself, but prepared ones keep
    the reviewed frames' art."""
    import importlib.util
    spec = importlib.util.spec_from_file_location('prepare_library_covers', ROOT / 'tools/prepare-library-covers.py')
    tool = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(tool)
    with tempfile.TemporaryDirectory(prefix='newt-preview-covers-') as work:
        tool.prepare(books, covers, [sys.executable, '-I', '-B', str(ROOT / 'tools/library-cover-fixture.py')],
                     Path(work))


def library(name, card):
    """The --library-fixture card: Newt/Books and its prepared covers. Built
    once per name under .build and copied with its file times."""
    cached = rust_preview.WORK / 'libraries' / name
    if not cached.exists():
        cached.parent.mkdir(parents=True, exist_ok=True)
        scratch = Path(tempfile.mkdtemp(prefix=name + '.', dir=cached.parent))
        books = scratch / 'Newt/Books'
        books.mkdir(parents=True)
        authored = ('A Map of Morning', 'Letters from the Shore', 'The Quiet Orchard', 'The Small Lantern')
        titles = {'healthy': [('The Small Lantern', None), ('The Small Lantern - copy', None)],
                  'four': [(title, style) for style, title in enumerate(authored)],
                  'cover-fault': [(title, style) for style, title in enumerate(authored)],
                  'no-covers': [(title, None) for title in authored],
                  'loading': [(f'Lantern stories {index:02}', None) for index in range(1, 71)],
                  'shelf': [(f'Lantern stories {index:02}', index % 4) for index in range(1, 62)],
                  'sparse': [(f'Lantern stories {index:02}', index % 4) for index in range(1, 6)],
                  'long-title': [(LONG_TITLE, None)]}.get(name, [])
        for title, cover in titles:
            epub(books / f'{title}.epub', title, title, cover)
        if any(cover is not None for _, cover in titles):
            prepare_covers(books, scratch / 'Newt/Covers')
        if name == 'cover-fault':
            # A damaged prepared cover: each file ends a third of the way in.
            # The firmware would redraw it from the book; this fixture's
            # conf holds the producer back to show the fault.
            for cover in (scratch / 'Newt/Covers').iterdir():
                stat = cover.stat()
                cover.write_bytes(cover.read_bytes()[:stat.st_size // 3])
                os.utime(cover, (stat.st_atime, stat.st_mtime))
        try:
            scratch.rename(cached)
        except OSError:  # Another preview built it first.
            shutil.rmtree(scratch)
    shutil.copytree(cached, card, dirs_exist_ok=True)
    return {'loading': {'freeze': 'library.scan'},
            'unavailable': {'store.refuse': 'card-list:/newt-sd'},
            # Only the 64 KiB cover reserve free: no cover work is admitted.
            'cover-fault': {'cover.heap.free': str(64 * 1024)}}.get(name, {})


def app_package(name):
    """One invented fixture app as its canonical NEWTAPP1 package."""
    import newt_package
    return newt_package.encode_app(newt_package.validate_source((APP_FIXTURES / f'{name}.json').read_bytes()))


def app_world(firmware, directory, name):
    """Card files, NVS slots and fixture.conf keys for one --app-package."""
    apps = directory / 'card/Newt/Apps'
    apps.mkdir(parents=True, exist_ok=True)
    quiet = apps / 'quiet-hour.newt'
    files = {'long': {'long-text.newt': app_package('long-text')},
             'damaged': {'quiet-hour.newt': b'not an app'},
             'newer': {'quiet-hour.newt': b'NEWTAPP2' + bytes(700)},
             'many': {'quiet-hour.newt': app_package('quiet-hour'), 'long-text.newt': app_package('long-text')}}
    for file, data in files.get(name, {'quiet-hour.newt': app_package('quiet-hour')}).items():
        (apps / file).write_bytes(data)
    slots = directory / 'nvs/newt_apps'
    if name in ('storage', 'unavailable'):
        slots.mkdir(parents=True, exist_ok=True)
        # A newer record format, or a damaged slot beside a missing one.
        (slots / 'slot0').write_bytes(b'NEWTGEN2' + bytes(683) if name == 'storage' else bytes(range(256)) * 2 + bytes(179))
    if name in ('installed', 'revert'):
        play(firmware, directory, SCREENS['app'] + [CONFIRM])
        fresh(directory)
        assert (slots / 'slot0').exists(), 'setup installed no app'
    if name == 'revert':
        quiet.write_bytes(POCKET_PAUSE.read_bytes())
    return {'unreadable': {'store.refuse': 'card-read:/newt-sd/Newt/Apps/'},
            'changed': {'card.change': '/newt-sd/Newt/Apps/'},
            'unconfirmed': {'store.drop': 'nvs-commit:newt_apps'}}.get(name, {})


def write_conf(directory, extra):
    """fixture.conf: what update_fixtures wrote, with this preview's keys."""
    path = directory / 'fixture.conf'
    lines = [line for line in (path.read_text().splitlines() if path.exists() else []) if line]
    conf = dict(line.split('=', 1) for line in lines)
    conf.update(extra)
    path.write_text(''.join(f'{key}={value}\n' for key, value in conf.items()))


def fresh(directory):
    """Forget a part's run files; the card, NVS, retained words and slots stay."""
    for name in ('panel.bin', 'frame.pbm', 'receipt.txt', 'serial.log', 'exit.txt', 'script.txt', 'clock.bin'):
        (directory / name).unlink(missing_ok=True)


def play(firmware, directory, keys):
    try:
        return rust_preview.run(firmware, directory, keys)
    except rust_preview.Unplayable as error:
        raise Invalid(str(error)) from None


def seed_statistics(firmware, directory, state, a4=False):
    """Statistics the firmware itself counted: Library's first book (the
    embedded sample counts nothing) read on each fixture evening, with a
    page turn every four minutes so no interval idles out."""
    if state == 'counting':
        # The ledger is not yet written: setup's seed is gone, and the card
        # refuses the seed's next write.
        (directory / 'card/Newt/Stats/newt-stats.nrs').unlink()
        return {'store.refuse': 'card-write:/newt-sd/Newt/Stats/newt-stats.nrs'}
    dated = state not in ('undated', 'crossink-undated')
    for (year, month, day, hour, minute), minutes in READING:
        fresh(directory)
        set_clock(directory, a4, (year, month, day, hour, minute) if dated else None)
        turns = []
        for index in range(minutes // 4):
            turns += [WAIT_MINUTE] * 4 + [RIGHT if index % 2 == 0 else LEFT]
        play(firmware, directory, [CONFIRM, CONFIRM, *turns, *[WAIT_MINUTE] * (minutes % 4), BACK])
    if state.startswith('crossink'):
        # CrossInk's own global statistics file (version 2): sessions,
        # seconds, pages and finished books it counted before Newt.
        folder = directory / 'card/.crosspoint'
        folder.mkdir(parents=True, exist_ok=True)
        (folder / 'global_stats.bin').write_bytes(
            bytes([2]) + b''.join(value.to_bytes(4, 'little') for value in (41, 98400, 1830, 2)))
    if state == 'newer':
        grow_records(directory / 'card/Newt/Stats/newt-stats.nrs')
    return {'unavailable': {'store.refuse': 'card-read:/newt-sd/Newt/Stats/'}}.get(state, {})


def crc32c(data):
    crc = 0xffffffff
    for byte in data:
        crc ^= byte
        for _ in range(8):
            crc = crc >> 1 ^ (0x82f63b78 if crc & 1 else 0)
    return crc ^ 0xffffffff


def reseal_records(path, edit):
    """Apply `edit` to each sealed key record of a core sd_record file
    (256-byte records, an NRSK tag on each key's record, size at 12, the
    value from 20, CRC32C last) and seal it again."""
    data = bytearray(path.read_bytes())
    for at in range(256, len(data), 256):
        record = data[at:at + 256]
        if record[:4] != b'NRSK' or int.from_bytes(record[252:], 'little') != crc32c(record[:252]):
            continue
        edit(record)
        record[252:] = crc32c(record[:252]).to_bytes(4, 'little')
        data[at:at + 256] = record
    path.write_bytes(bytes(data))


def grow_records(path):
    """A newer firmware's ledger: each record four bytes longer, so this
    firmware reads it as a newer layout."""
    def grow(record):
        record[12:16] = (int.from_bytes(record[12:16], 'little') + 4).to_bytes(4, 'little')
    reseal_records(path, grow)


def older_seen_build(path):
    """The last Newt that reached Home (core update_seen: NWTS, version at 12,
    FNV-1a at 52) becomes an older one, so this boot is the first after an
    update."""
    def older(record):
        value = record[20:76]
        if value[:4] != b'NWTS':
            return
        value[12:36] = update_fixtures.OLDER.encode().ljust(24, b'\0')
        hash = 2166136261
        for byte in value[:52]:
            hash = (hash ^ byte) * 16777619 & 0xffffffff
        value[52:56] = hash.to_bytes(4, 'little')
        record[20:76] = value
    reseal_records(path, older)


def first_boots(firmware, directory, keys):
    """A new card's first boots (Quick Start, then any bar choice). They are
    the same for every preview of one build, so their finished world is kept
    per build and copied; a new build (size or time) boots them again."""
    stat = Path(firmware).stat()
    key = '%08x' % zlib.crc32(json.dumps([str(firmware), stat.st_size, stat.st_mtime_ns, keys]).encode())
    kept = rust_preview.WORK / 'first-boots' / key
    if not kept.exists():
        kept.parent.mkdir(parents=True, exist_ok=True)
        scratch = Path(tempfile.mkdtemp(prefix='new-', dir=kept.parent))
        for part in keys:
            play(firmware, scratch, part)
        try:
            scratch.rename(kept)  # Parallel previews publish one complete copy.
        except OSError:
            shutil.rmtree(scratch)
    shutil.copytree(kept, directory, dirs_exist_ok=True)


def world(firmware, directory, options, a4=False):
    """Setup: a new card's first boots, then this preview's fixture data."""
    orientation = options['orientation']
    first_boots(firmware, directory, [QUICK_START[orientation] if orientation else SKIP_QUICK_START,
                                      *([BAR_OFF] if options['bar'] == 'off' else [])])
    conf = library(options['library'], directory / 'card')
    if options['stats']:
        conf.update(seed_statistics(firmware, directory, options['stats'], a4))
    fresh(directory)
    update_fixtures.write(directory, update=options['update'], other_firmware=options['other'], a4=a4,
                          run=lambda keys: (play(firmware, directory, keys), fresh(directory)))
    if options['update'] in ('updated', 'updated-longest'):
        older_seen_build(directory / 'card/Newt/State/newt-seen.nrs')
    if options['telemetry'] == 'sample':
        conf['telemetry'] = 'sample'
    if options['app']:
        conf.update(app_world(firmware, directory, options['app']))
    write_conf(directory, conf)
    fresh(directory)
    set_clock(directory, a4, (*options['date'], *options['clock']) if options['clock'] else None)


def installer_setup_world(directory, scene):
    """Seed a USB message, then let the firmware make the requested paint."""
    card = directory / 'card'
    card.mkdir()
    shutil.copyfile(SAMPLE, card / 'The Small Lantern.epub')
    choices = {'orientation': 'portrait', 'font': 'serif', 'time-format': '12h',
               'time-zone': 'us-pacific', 'holiday-outfits': ['christmas']}
    message = {'newt': 'setup', 'version': 1, 'choices': choices}
    (directory / 'usb-input.txt').write_text(json.dumps(message, separators=(',', ':')) + '\n')
    if scene == 'mixed':
        write_conf(directory, {'store.refuse': 'nvs-set:newt_font$',
                               'store.drop': 'card-sync:/newt-sd/Newt/State/newt-clock.nrs'})
    if scene in ('consent', 'saving'):
        write_conf(directory, {'refresh.freeze': 2 if scene == 'consent' else 3})
    return () if scene == 'consent' else (CONFIRM,)


def preview(firmware, arguments, a4=False):
    options = parse(arguments)
    with tempfile.TemporaryDirectory(prefix='newt-preview-') as scratch:
        directory = Path(scratch)
        if scene := options['installer_setup']:
            play(firmware, directory, (*installer_setup_world(directory, scene), *options['keys']))
        else:
            world(firmware, directory, options, a4)
            play(firmware, directory, options['keys'])
        if os.environ.get('NEWT_PREVIEW_KEEP'):
            # Debugging aid: keep the finished world (card, NVS, serial.log).
            shutil.copytree(directory, os.environ['NEWT_PREVIEW_KEEP'], dirs_exist_ok=True)
        frame = directory / 'frame.pbm'
        if not frame.exists():
            raise RuntimeError('the firmware never refreshed the panel')
        receipt = directory / 'receipt.txt'
        return frame.read_bytes(), receipt.read_text() if receipt.exists() else ''


def prepared_library(firmware, arguments):
    """`prepared-library CARD COVERS SELECTED [damaged]`: an authored card
    and its prepared covers in Library, SELECTED focused; `damaged` opens a
    zeroed copy of that book, so the firmware draws its own open error."""
    if (len(arguments) not in (3, 4) or not arguments[2].isdigit()
            or arguments[3:] not in ([], ['damaged'])):
        raise Invalid('prepared-library CARD COVERS SELECTED [damaged]')
    card, covers, selected = Path(arguments[0]), Path(arguments[1]), int(arguments[2])
    with tempfile.TemporaryDirectory(prefix='newt-preview-') as scratch:
        directory = Path(scratch)
        first_boots(firmware, directory, [SKIP_QUICK_START])
        shutil.copytree(card, directory / 'card', dirs_exist_ok=True)
        shutil.copytree(covers, directory / 'card/Newt/Covers', dirs_exist_ok=True)
        keys = [CONFIRM, *[RIGHT] * selected]
        if len(arguments) == 4:
            books = sorted((directory / 'card/Newt/Books').glob('*.epub'))
            damaged = books[selected]
            stat = damaged.stat()
            # The same size and time, so its prepared cover still matches.
            damaged.write_bytes(bytes(stat.st_size))
            os.utime(damaged, (stat.st_atime, stat.st_mtime))
            keys.append(CONFIRM)
        fresh(directory)
        play(firmware, directory, keys)
        return (directory / 'frame.pbm').read_bytes(), (directory / 'receipt.txt').read_text()


def main():
    parser = argparse.ArgumentParser(add_help=False)
    parser.add_argument('--firmware', type=Path, required=True)
    # The A4 build reads A4 fixtures: its own clock chip and image mark.
    parser.add_argument('--a4', action='store_true')
    known, arguments = parser.parse_known_args()
    try:
        if arguments[:1] == ['prepared-library']:
            frame, receipt = prepared_library(known.firmware, arguments[1:])
        else:
            frame, receipt = preview(known.firmware, arguments, known.a4)
    except Invalid as error:
        print(f'newt-preview: {error}', file=sys.stderr)
        return 2
    sys.stderr.write(receipt)
    sys.stdout.buffer.write(frame)
    return 0


if __name__ == '__main__':
    sys.exit(main())
