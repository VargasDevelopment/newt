#!/usr/bin/env python3
"""Legacy saved positions open near the saved place only when the page is proved."""
from functools import partial
import shutil
import struct
import tempfile
import zlib
from pathlib import Path

from preview_reader_position_binding_test import (
    APPROXIMATE, EXACT, INLINE, OWNER, PARAGRAPH, PICTURES, TEXT, control, envelope,
    open_from_library, seed,
)
from preview_reader_saved_place_test import BACK, LIBRARY, POWER, RIGHT, STATE, boot, cold_boot, fallback, notice, shown
from preview_reader_wake_support import durable_slot, preview_binary, preview_driver, rust_preview, write_slot

from gate_tier import negative_controls


def compare_open(binary, base, body, model, expected, *, cache, root="html", offset=0):
    with tempfile.TemporaryDirectory(prefix='newt-position-') as scratch:
        world = Path(scratch)
        record, place = seed(base, world, body, root=root)
        envelope(record, place + offset, model)
        before = record.read_bytes()
        if not cache:
            shutil.rmtree(world / 'card/Newt/Cache/Pages', ignore_errors=True)
        diag, frame = open_from_library(binary, world)
        if expected == 'chapter':
            fallback(diag, frame, 0, 'chapter')
        else:
            assert shown(diag) == ('1', '0', str(place)), diag
            assert notice(frame) == expected, notice(frame)
        assert record.read_bytes() == before, 'open wrote a saved place'
        return frame


def page_edge(binary, base, *, chapter_end):
    with tempfile.TemporaryDirectory(prefix='newt-bound-edge-') as scratch:
        world = Path(scratch)
        record, place = seed(base, world, INLINE + TEXT + PICTURES)
        if chapter_end:
            # A decorative img and a placed SVG image contribute two
            # possible units, but only the SVG contributes a counted unit.
            end = len("A bird\n was seen.") + 40 * (len(PARAGRAPH) - 7) + 1
        else:
            diag, _ = open_from_library(base, world, (RIGHT,))
            end = int(diag['actual_character'])
            assert end > place, diag
        envelope(record, end - 2, 0)
        before = record.read_bytes()
        diag, frame = open_from_library(binary, world)
        fallback(diag, frame, 0, 'chapter')
        assert record.read_bytes() == before


def zero(binary, base):
    with tempfile.TemporaryDirectory(prefix='newt-bound-zero-') as scratch:
        world = Path(scratch)
        # Only a chapter with picture uncertainty distinguishes the zero
        # shortcut from the general legacy proof.
        record, _ = seed(base, world, INLINE + TEXT + PICTURES)
        envelope(record, 0, 0)
        _, exact = open_from_library(base, world)
        before = record.read_bytes()
        diag, frame = open_from_library(binary, world)
        assert shown(diag) == ('1', '0', '0'), diag
        assert notice(frame) == notice(exact), 'unbound chapter start must be silent'
        assert record.read_bytes() == before


def silent_exact(binary, base):
    with tempfile.TemporaryDirectory(prefix='newt-position-silent-') as scratch:
        world = Path(scratch)
        record, place = seed(base, world, INLINE + TEXT)
        _, exact = open_from_library(base, world)
        envelope(record, place, 0)
        before = record.read_bytes()
        diag, frame = open_from_library(binary, world)
        assert shown(diag) == ('1', '0', str(place)), diag
        assert frame == exact, 'zero uncertainty showed a notice'
        assert record.read_bytes() == before, 'exact open rewrote the legacy record'
        open_from_library(binary, world, (POWER,))
        diag, frame = boot(binary, world, kind='deep-sleep')
        assert shown(diag) == ('1', '0', str(place)) and frame == exact, 'wake changed the exact place'
        assert record.read_bytes() == before, 'wake rewrote the legacy record'
        cold_boot(world)
        diag, frame = boot(binary, world)
        assert shown(diag) == ('1', '0', str(place)) and frame == exact, 'cold boot changed the exact place'
        assert record.read_bytes() == before, 'cold boot rewrote the legacy record'


def notice_lifetime(binary, base):
    with tempfile.TemporaryDirectory(prefix='newt-position-notice-') as scratch:
        world = Path(scratch)
        record, place = seed(base, world, INLINE + TEXT + PICTURES)
        envelope(record, place, 2)
        _, exact = open_from_library(base, world)
        envelope(record, place, 0)
        before = record.read_bytes()
        _, showing = open_from_library(binary, world, settle_ms=2500)
        assert notice(showing) == APPROXIMATE, 'notice dismissed early'
        diag, dismissed = open_from_library(binary, world, settle_ms=4000)
        assert shown(diag) == ('1', '0', str(place)), diag
        assert dismissed == exact, 'expiry did not restore the unobstructed page'
        assert record.read_bytes() == before, 'expiry wrote a saved place'
        _, reopened = open_from_library(binary, world)
        assert reopened == exact, 'the acknowledged notice reappeared'
        open_from_library(binary, world, (POWER,))
        diag, frame = boot(binary, world, kind='deep-sleep')
        assert shown(diag) == ('1', '0', str(place)) and frame == exact
        cold_boot(world)
        diag, frame = boot(binary, world)
        assert shown(diag) == ('1', '0', str(place)) and frame == exact
        assert record.read_bytes() == before, 'acknowledged opens rewrote the saved place'


def acknowledgement_input(binary, base):
    with tempfile.TemporaryDirectory(prefix='newt-position-ack-input-') as scratch:
        world = Path(scratch)
        record, place = seed(base, world, INLINE + TEXT + PICTURES)
        envelope(record, place, 0)
        before = record.read_bytes()
        preview_driver.write_conf(world, {'script.next-press-after': len(LIBRARY),
                                           'script.next-press-ms': 200})
        open_from_library(binary, world, (BACK,))
        assert record.read_bytes() == before, 'input dismissal wrote a saved place'
        _, frame = open_from_library(binary, world)
        assert notice(frame) == EXACT, 'input dismissal was forgotten'

        # The same book, locator and sequence with changed counter bytes is a different record.
        raw, at = durable_slot(record, b'NWTR')
        raw[at + 48] ^= 1
        struct.pack_into('<I', raw, at + 68, zlib.crc32(raw[at + 20:at + 68]))
        write_slot(record, raw, at)
        changed = record.read_bytes()
        diag, frame = open_from_library(binary, world)
        assert shown(diag) == ('1', '0', str(place))
        assert notice(frame) == APPROXIMATE, 'a different record inherited the acknowledgement'
        assert record.read_bytes() == changed


def acknowledgement_write_failed(binary, base):
    with tempfile.TemporaryDirectory(prefix='newt-position-ack-refused-') as scratch:
        world = Path(scratch)
        record, place = seed(base, world, INLINE + TEXT + PICTURES)
        envelope(record, place, 0)
        before = record.read_bytes()
        cold_boot(world, {'store.refuse': 'card-write:/newt-sd/Newt/State/na'})
        _, frame = boot(binary, world, LIBRARY, settle_ms=4000)
        assert notice(frame) == EXACT, 'a failed acknowledgement held the notice on screen'
        assert not list((world / STATE).glob('na*.nrs')), 'the failed acknowledgement was stored'
        diag, frame = open_from_library(binary, world)
        assert shown(diag) == ('1', '0', str(place))
        assert notice(frame) == APPROXIMATE, 'failed acknowledgement suppressed the notice'
        assert record.read_bytes() == before


BOUNDS = 'phased-reader/src/legacy_position.rs'
REFUSALS = {
    'depth': (TEXT + '<div>' * 15 + '<span style="display:none">hidden</span>' + '</div>' * 15,
              'html', 'self.refused |= self.depth > 16;', ''),
    'text': (TEXT + '<p>' + 'abcdefghij ' * 279 + 'ab <br/>C</p>',
             'html', 'self.refused |= self.text_bytes > 2048;', ''),
    'events': (TEXT + '<span/>' * 13,
               'html', 'self.refused |= self.events > 24;', ''),
    'body': (TEXT, 'section', 'self.depth == 1 && name != b"html"', 'false'),
    'size': (TEXT + PARAGRAPH * 440,
             'html', 'const CHAPTER_BYTES: u64 = 32 * 1024;', 'const CHAPTER_BYTES: u64 = 64 * 1024;'),
}


def unproved_bounds(binary, check, build_control):
    def rejected(candidate, base):
        compare_open(candidate, base, INLINE + TEXT, 0, 'chapter', cache=False)

    end = 'let end = if page.page_index + 1 == pages { chars } else { page.char_end };'
    checks = (
        ([(BOUNDS, end, 'let end = 0;')],
         [(BOUNDS, end, 'let end = chars;')]),
        ([(BOUNDS, end, end + '\n        let malformed_start = position.saturating_add(1);'),
          (BOUNDS, 'if position < page.char_start || position >= end',
           'if position < malformed_start || position >= end')],
         [(BOUNDS, end, end + '\n        let _malformed_start = position.saturating_add(1);'),
          (BOUNDS, 'if position < page.char_start || position >= end',
           'if position >= end')]),
        ([('phased-reader/src/reader.rs', 'while status == Status::Ok && !eof && !handler.stop_parse() {',
           'while status == Status::Ok && !eof && !handler.stop_parse() && stream.bytes_consumed() == 0 {')],
         [('phased-reader/src/reader.rs', 'while status == Status::Ok && !eof && !handler.stop_parse() {',
           'while status == Status::Ok && !eof && !handler.stop_parse() && stream.bytes_consumed() == 0 {'),
          (BOUNDS, 'status == Ok(Status::Ok) && bounds.seen_body', 'bounds.seen_body')]),
    )
    for fault, bypass in checks:
        with_fault = build_control([], optimize=False, dependencies=fault)
        rejected(with_fault, binary)
        check(rejected, dependencies=bypass)


def refusal(binary, base, case):
    body, root, _, _ = REFUSALS[case]
    compare_open(binary, base, body, 0, 'chapter', cache=False, root=root)


def check_controls(binary, build_control):
    check = partial(control, binary, build_control=build_control)

    def approximate(binary, base):
        compare_open(binary, base, INLINE + TEXT + PICTURES, 0, APPROXIMATE, cache=True)

    check(approximate, dependencies=[('reader-ui/src/notice.rs',
        'Some(SavedPlaceFallback::Approximate) => ReaderUiNotice::SavedPlaceApproximate,',
        'Some(SavedPlaceFallback::Approximate) => ReaderUiNotice::None,')])
    check(silent_exact, dependencies=[(BOUNDS,
        'if uncertainty == 0', 'if false')])
    check(notice_lifetime, dependencies=[('reader-ui/src/notice.rs',
        'const DISMISS_MS: u32 = 3_000;', 'const DISMISS_MS: u32 = 5_000;')])
    check(notice_lifetime, edits=[('restoration_ack.rs',
        'let _ = access(store, key, true);', 'let _ = (store, key);')])
    check(acknowledgement_input, edits=[('restoration_ack.rs',
        'identity[32..].copy_from_slice(&progress.encode()?);', 'let _ = progress;')])
    check(acknowledgement_write_failed, edits=[('restoration_ack.rs',
        'access(store, key, false)', 'let _ = (store, key); true')])
    check(zero, dependencies=[(OWNER,
        'model == COUNTING_MODEL || model == 0 && character == 0', 'model == COUNTING_MODEL')])
    for case, (_, _, old, new) in REFUSALS.items():
        def refuses(binary, base):
            refusal(binary, base, case)
        check(refuses, dependencies=[(BOUNDS, old, new)])
    def next_boundary(binary, base):
        page_edge(binary, base, chapter_end=False)
    check(next_boundary, dependencies=[(BOUNDS, '|last| last < end', '|last| last <= end')])
    check(next_boundary, dependencies=[(BOUNDS, 'bounds.pictures', '0')])
    unproved_bounds(binary, check, build_control)


if __name__ == '__main__':
    binary = preview_binary()
    for cache in (False, True):
        compare_open(binary, binary, INLINE + TEXT, 0, EXACT, cache=cache)
        compare_open(binary, binary, INLINE + TEXT + PICTURES, 0, APPROXIMATE, cache=cache)
    for case in REFUSALS:
        refusal(binary, binary, case)
    for chapter_end in (False, True):
        page_edge(binary, binary, chapter_end=chapter_end)
    zero(binary, binary)
    silent_exact(binary, binary)
    notice_lifetime(binary, binary)
    acknowledgement_input(binary, binary)
    acknowledgement_write_failed(binary, binary)
    print('PASS: legacy page proofs, bounds, fallback and notices', flush=True)

    if negative_controls(__file__):
        with rust_preview.dependency_control_batch() as build_control:
            check_controls(binary, build_control)
