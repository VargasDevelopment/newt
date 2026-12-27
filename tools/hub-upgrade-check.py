#!/usr/bin/env python3
"""v0.8.0 -> new -> v0.8.0 -> new over a card that holds the Hub's records.

Both firmwares are host previews: <tree>/.build/rust-preview/firmware, built
in a v0.8.0 checkout and in this one by tools/rust_preview.py. Two cards run
the same launches and presses; one also holds a book record and a roster
record the real stores wrote (the ignored write_the_upgrade_record tests).
Every panel (Home with the title, progress and cover, and the reading page)
and every saved place must be the same on both cards, and the records keep
every byte. A control loses the place, changes the cover or touches a record,
and the check must fail.
"""
import argparse
from pathlib import Path
import re
import shutil
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / 'tools'), str(ROOT / 'rust/host/preview')]
sys.dont_write_bytecode = True
import preview_driver  # noqa: E402
import rust_preview  # noqa: E402
from preview_driver import BACK, CONFIRM, RIGHT, WAIT_MINUTE  # noqa: E402

BOOK = 'A Map of Morning'
CHARACTER = re.compile(r'\bactual_character=(\d+)')
# From Home: the Library's first book, then one page. The reader is left open.
OPEN = (CONFIRM, CONFIRM, RIGHT, WAIT_MINUTE)
# A power-on reopens an open book; Back is then Home, and from Home it reads.
TURN, HOME, READ_ON = (RIGHT, WAIT_MINUTE), (BACK,), (BACK, RIGHT, WAIT_MINUTE)
JOURNEY = (('old', OPEN), ('old', ()), ('new', ()), ('new', TURN), ('new', HOME), ('old', ()),
           ('old', READ_ON), ('old', HOME), ('new', ()), ('new', (BACK,)))


def journey(binaries, directory, records_folder, records, harm=None):
    """Each launch's (panel, saved character), then the records' final bytes."""
    preview_driver.world(binaries['old'], directory, preview_driver.parse(
        ['--telemetry', 'sample', '--library-fixture', 'empty']))
    card = directory / 'card'
    books = card / 'Newt/Books'
    books.mkdir(parents=True, exist_ok=True)
    shutil.copy2(records_folder / 'book.epub', books / f'{BOOK}.epub')
    state = card / 'Newt/State'
    for name, data in records.items():
        (state / name).write_bytes(data)
    shown = []
    for index, (firmware, keys) in enumerate(JOURNEY):
        if harm and index == 2:
            harm(card)
        preview_driver.fresh(directory)
        frames, _ = rust_preview.run(binaries[firmware], directory, keys)
        receipt = (directory / 'receipt.txt').read_text()
        characters = CHARACTER.findall(receipt)
        shown.append((frames[-1], characters[-1] if characters else None))
    found = {path.name: path.read_bytes() for path in state.iterdir() if path.suffix in ('.nhb', '.nhr')}
    places = [path.name for path in state.iterdir() if re.fullmatch(r'nb[0-9a-f]{13}\.nrs', path.name)]
    return shown, found, places


def lose_place(card):
    for path in (card / 'Newt/State').glob('nb*.nrs'):
        path.unlink()


def change_cover(card):
    book = card / f'Newt/Books/{BOOK}.epub'
    preview_driver.epub(book, BOOK, BOOK, cover=2)


def touch_record(card):
    path = next((card / 'Newt/State').glob('*.nhr'))
    data = bytearray(path.read_bytes())
    data[-1] ^= 1
    path.write_bytes(data)


def problem(plain, carried, records):
    for index, (want, got) in enumerate(zip(plain[0], carried[0])):
        if want != got:
            return f'launch {index + 1} ({JOURNEY[index][0]}) differs'
    if carried[1] != records:
        return 'a record changed'
    return None


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('old', type=Path, help='the v0.8.0 firmware binary')
    parser.add_argument('new', type=Path, help="this branch's firmware binary")
    parser.add_argument('records', type=Path, help='a folder with book.epub, one .nhb and one .nhr')
    parser.add_argument('--panels', type=Path, help='keep the panels here')
    parser.add_argument('--book', action='store_true', help='only write records/book.epub')
    args = parser.parse_args()
    if args.book:
        preview_driver.epub(args.records / 'book.epub', BOOK, BOOK, cover=0)
        return
    binaries = {'old': args.old.resolve(), 'new': args.new.resolve()}
    records = {path.name: path.read_bytes() for path in args.records.iterdir() if path.suffix != '.epub'}
    assert sorted(Path(name).suffix for name in records) == ['.nhb', '.nhr'], sorted(records)
    with tempfile.TemporaryDirectory(prefix='hub-upgrade-') as scratch:
        def run(name, records, harm=None):
            directory = Path(scratch) / name
            directory.mkdir()
            return journey(binaries, directory, args.records, records, harm)
        plain, carried = run('plain', {}), run('carried', records)
        # Home reports no place.
        characters = [int(character or 0) for _, character in plain[0]]
        places = [character for character in characters if character]
        assert places == sorted(places) and len(set(places)) == 3, f'the journey did not read on: {characters}'
        assert problem(plain, carried, records) is None, problem(plain, carried, records)
        [place] = carried[2]
        [book] = [name for name in records if name.endswith('.nhb')]
        assert place[2:15] == book[2:15], 'the record is not of the book that was read'
        for label, harm in (('lost place', lose_place), ('changed cover', change_cover), ('touched record', touch_record)):
            found = problem(plain, run(label, records, harm), records)
            assert found, f'control missed: {label}'
            print(f'PASS control: {label}: {found}')
    if args.panels:
        for index, (panel, _) in enumerate(carried[0]):
            (args.panels / f'{index + 1}-{JOURNEY[index][0]}.bin').write_bytes(panel)
    print(f'PASS: {len(JOURNEY)} launches look the same with both records on the card; places {characters}; '
          f'{sum(map(len, records.values()))} record bytes unchanged')


if __name__ == '__main__':
    main()
