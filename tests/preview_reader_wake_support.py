"""Shared fixtures and control runner for the reader wake tests."""
from pathlib import Path
import re
import struct
import sys

ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / 'tools'), str(ROOT / 'rust/host/preview')]
import preview_driver  # noqa: E402
import rust_preview  # noqa: E402

BACK, CONFIRM, LEFT, RIGHT, POWER, WAIT_MINUTE = 0, 1, 2, 3, 6, 7
# From Home: Library, open its first SD book, sleep.
SLEEP_IN_BOOK = (CONFIRM, CONFIRM, POWER)
WAKE_IN_BOOK = (*SLEEP_IN_BOOK, rust_preview.WAKE)
PICTURE = 'card/Newt/Cache/resume.pic'
SHOWN = 'Reader picture: result=shown'
COVER = re.compile(r'HOME_COVER eligible=(\d)')
BACK_AT_OPEN = {'open.back': '/Books/'}


def eligible(log):
    """Whether the last Home composition could show the book's cover."""
    rows = COVER.findall(log)
    return rows[-1] == '1' if rows else None


def u32(data, offset):
    return struct.unpack_from('<I', data, offset)[0]


def durable_slot(path, magic):
    data = bytearray(path.read_bytes())
    assert len(data) == 4096 and data[:4] == b'NRS2'
    slots = [at for at in range(512, len(data), 512)
             if data[at:at + 4] == b'NRSK' and data[at + 20:at + 24] == magic]
    # This fixture starts with fresh slots and writes only a few generations.
    return data, max(slots, key=lambda at: u32(data, at + 28))


def write_slot(path, data, at):
    struct.pack_into('<I', data, at + 252, preview_driver.crc32c(data[at:at + 252]))
    path.write_bytes(data)


def diag_fields(log):
    return dict(re.findall(
        r'(restored|checkpoint_saved|spine|character|reader_open|progress_ready|actual_spine|actual_character)=(\d+)',
        log.split(' DIAG ')[-1]))


def projection_seed(binary, directory):
    preview_driver.world(binary, directory, preview_driver.parse(['--library-fixture', 'healthy']))
    rust_preview.run(binary, directory, (CONFIRM, CONFIRM, RIGHT, POWER))
    preview_driver.fresh(directory)


def preview_binary():
    # The gate passes its one preview build; controls relink from it.
    return rust_preview.FIRMWARE if len(sys.argv) == 2 else rust_preview.build()


def check_cases(binary, cases):
    for case, _ in cases:
        problem = case(binary)
        assert problem is None, f'{case.__name__}: {problem}'


def check_controls(cases):
    # Cases that share a control share its build. The preview's clock is fake,
    # so these assertions don't depend on CPU speed and controls skip optimization.
    built = {}
    for case, controls in cases:
        for edit in controls:
            if edit not in built:
                built[edit] = rust_preview.control([edit], optimize=False)
            assert case(built[edit]) is not None, f'{case.__name__}: passes with {edit[0]} changed'
