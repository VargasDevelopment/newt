#!/usr/bin/env python3
"""NEWT-391 Slice P1 tests & negative controls: Regression A elimination,
deferred EPUB verification, same-session Verification::Verified continuity,
and chapter-crossing write-through .fibp preservation."""
import binascii
import os
from pathlib import Path
import re
import shutil
import struct
import sys
import tempfile
import zipfile

ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / 'tools'), str(ROOT / 'rust/host/preview'), str(ROOT / 'tests')]

import page_turn_fixtures  # noqa: E402
from gate_tier import negative_controls  # noqa: E402
from preview_reader_reimport_test import (  # noqa: E402
    crc_neutral_ascii, diag_of, screen_of, selected_book_id,
)
from preview_reader_wake_support import (  # noqa: E402
    BACK, CONFIRM, LEFT, PICTURE, POWER, RIGHT, SHOWN, SLEEP_IN_BOOK,
    check_cases, check_controls, preview_binary, preview_driver, rust_preview,
)

WORK_RE = re.compile(r'Preview work: step=(\d+) opens=(\d+) reads=(\d+) writes=(\d+) syncs=(\d+) refreshes=(\d+)')
FIRST_PAINT_RE = re.compile(r'Preview first paint: step=(\d+) opens=(\d+) reads=(\d+) writes=(\d+) syncs=(\d+) refreshes=(\d+)')
LAYOUT_RE = re.compile(r'Reader layout: pages=(\d+)')
IO_SOURCE_BYTES_RE = re.compile(r'Reader io: bucket=0 [^\n]*bytes=(\d+)')
SPINE_DIAG_RE = re.compile(r'actual_spine=(\d+)')


def drop_pages(world: Path):
    for path in (world / 'card/Newt/Cache/Pages').glob('*.fibp'):
        path.unlink()


def fibp_files(world: Path):
    pages = world / 'card/Newt/Cache/Pages'
    return sorted(pages.glob('*.fibp')) if pages.is_dir() else []


def make_large_synthetic_world(binary, world: Path, pad_bytes: int = 160_000, orientation: str = 'landscape-ccw'):
    options = preview_driver.parse([
        '--telemetry', 'sample', '--library-fixture', 'empty',
        '--reader-orientation', orientation, '--reader-progress-bar', 'on',
    ])
    preview_driver.world(binary, world, options)
    book = world / 'card/Newt/Books/book.epub'
    book.parent.mkdir(parents=True, exist_ok=True)
    book.write_bytes(page_turn_fixtures.build_book('s'))
    if pad_bytes > 0:
        with zipfile.ZipFile(book, 'a', compression=zipfile.ZIP_STORED) as zf:
            zf.writestr('OEBPS/pad.bin', b'P' * pad_bytes)
    return book


def make_large_lantern_world(binary, world: Path, pad_bytes: int = 160_000):
    """CC0 the-small-lantern.epub padded >128 KiB with stored chapters for same-CRC edits."""
    preview_driver.world(binary, world, preview_driver.parse(['--library-fixture', 'healthy']))
    book = sorted((world / 'card/Newt/Books').glob('*.epub'))[0]
    with zipfile.ZipFile(book, 'r') as src:
        entries = [(info, src.read(info)) for info in src.infolist()]
    pad1 = b'<!-- ' + b'0' * 8192 + b' -->'
    pad2 = b'<!-- ' + b'0' * 8192 + b' -->'
    with zipfile.ZipFile(book, 'w', zipfile.ZIP_STORED) as dst:
        for info, data in entries:
            if info.filename.endswith('one.xhtml'):
                data = data.replace(b'</body>', pad1 + b'</body>')
            elif info.filename.endswith('two.xhtml'):
                data = data.replace(b'</body>', pad2 + b'</body>')
            dst.writestr(info, data, compress_type=zipfile.ZIP_STORED)
        if pad_bytes > 0:
            dst.writestr('OEBPS/pad.bin', b'P' * pad_bytes, compress_type=zipfile.ZIP_STORED)
    return book


def mutate_member_same_stat_crc(book: Path, member_suffix: str):
    """Modify bytes inside a stored EPUB chapter keeping exact size, mtime, and ZIP CRC-32."""
    st = book.stat()
    raw = bytearray(book.read_bytes())
    with zipfile.ZipFile(book, 'r') as zf:
        info = [i for i in zf.infolist() if i.filename.endswith(member_suffix)][0]
        data = zf.read(info)
        lhoff = info.header_offset
        fnlen, exlen = struct.unpack_from('<HH', raw, lhoff + 26)
        data_off = lhoff + 30 + fnlen + exlen
    marker = data.index(b'<!-- ' + b'0' * 100) + 5
    # Ensure mutation sits outside block 0 (offset >= 4096) when possible so
    # block-0 verification alone cannot catch it.
    flip_in_data = max(marker, 4096 - data_off) if data_off + len(data) > 4200 else marker
    assert flip_in_data + 33 < len(data)
    raw[data_off:data_off + len(data)] = crc_neutral_ascii(data, flip_in_data)
    book.write_bytes(raw)
    os.utime(book, ns=(st.st_atime_ns, st.st_mtime_ns))


def work_by_step(log: str):
    return {int(m[0]): tuple(int(x) for x in m[1:]) for m in WORK_RE.findall(log)}


def first_paint_by_step(log: str):
    return {int(m[0]): tuple(int(x) for x in m[1:]) for m in FIRST_PAINT_RE.findall(log)}


def reseal_picture(data: bytearray):
    struct.pack_into('<I', data, 356, binascii.crc32(data[512:]))
    struct.pack_into('<I', data, 508, binascii.crc32(data[:508]))


def regression_a_eliminated_and_write_through(binary):
    """Regression A (chapter cross -> sleep -> wake -> Home -> reopen) on >128 KiB EPUB:
    1) Chapter cross writes through .fibp and next turn hits cache (0 layout pages).
    2) Wake and Home->Reopen each take 1 refresh (0 Opening... frames) and Home->Reopen
       retains Verification::Verified without re-hashing the EPUB.
    3) Even without .fibp (drop_pages), >128 KiB wake shows resume.pic in 1 refresh and
       Home->Reopen retains Verification::Verified (<= 8 reads).
    4) CC0 <128 KiB the-small-lantern.epub also completes the same flow cleanly."""
    with tempfile.TemporaryDirectory(prefix='newt-p1-rega-') as scratch:
        seed = Path(scratch) / 'seed'
        seed.mkdir()
        book = make_large_synthetic_world(binary, seed, pad_bytes=160_000)
        assert book.stat().st_size > 131_072
        conf = {
            'telemetry': 'sample', 'work.trace': '1', 'work.trace.first-paint': '1',
            'script.press-after-paint-ms': '1000', 'script.next-press-after': '2',
        }
        preview_driver.fresh(seed)
        preview_driver.write_conf(seed, conf)
        _, log1 = rust_preview.run(binary, seed, (CONFIRM, CONFIRM) + (RIGHT,) * 15 + (POWER,), 'power-on')
        if len(fibp_files(seed)) != 1:
            return f'chapter crossing did not write through exactly 1 .fibp ({len(fibp_files(seed))})'
        # Page 1 of chapter 2 (the 15th turn) must hit the written-through .fibp (0 layout pages).
        layouts = [int(x) for x in LAYOUT_RE.findall(log1)]
        if len(layouts) < 2 or layouts[-2] != 0:
            return f'turn after chapter crossing did not hit written-through .fibp ({layouts[-4:]})'

        # Boot 2 (with .fibp): Wake -> Back (Home) -> Back (Reopen)
        cached = Path(scratch) / 'cached'
        shutil.copytree(seed, cached)
        preview_driver.fresh(cached)
        preview_driver.write_conf(cached, conf)
        _, log2 = rust_preview.run(binary, cached, (BACK, BACK), 'deep-sleep')
        fp2, wk2 = first_paint_by_step(log2), work_by_step(log2)
        if screen_of(log2) != 4:
            return f'Home->Reopen did not return to reading screen (screen={screen_of(log2)})'
        # Wake must hit the written-through .fibp directly (no resume.pic fallback, 0 layout pages).
        if SHOWN in log2 or any(int(x) != 0 for x in LAYOUT_RE.findall(log2)):
            return f'wake did not hit written-through .fibp directly (layouts={LAYOUT_RE.findall(log2)})'
        if fp2.get(0, (0, 0, 0, 0, 0))[4] != 1 or wk2.get(0, (0, 0, 0, 0, 0))[4] != 1:
            return f'wake took >1 refresh on cached >128 KiB EPUB: fp={fp2} wk={wk2}'
        if fp2.get(2, (0, 0, 0, 0, 0))[4] != 1 or wk2.get(2, (0, 0, 0, 0, 0))[4] != 1:
            return f'Home->Reopen took >1 refresh on cached >128 KiB EPUB: fp={fp2} wk={wk2}'
        # Reopen with retained Verification::Verified must NOT re-hash the 166 KiB EPUB:
        # both open-time bucket=0 bytes AND total step-2 reads stay tiny (far below a full rehash).
        io_bytes2 = [int(x) for x in IO_SOURCE_BYTES_RE.findall(log2)]
        reopen_reads2 = wk2.get(2, (999, 999, 0, 0, 0))[1]
        if len(io_bytes2) < 2 or io_bytes2[-1] > 32_768 or reopen_reads2 > 150:
            return f'Home->Reopen re-hashed >128 KiB EPUB instead of retaining Verification::Verified (io_bytes={io_bytes2}, reads={reopen_reads2})'

        # Boot 3 (drop_pages): picture-only wake on >128 KiB EPUB + Home->Reopen
        pic = Path(scratch) / 'pic'
        shutil.copytree(seed, pic)
        drop_pages(pic)
        preview_driver.fresh(pic)
        preview_driver.write_conf(pic, conf)
        _, log3 = rust_preview.run(binary, pic, (BACK, BACK), 'deep-sleep')
        fp3, wk3 = first_paint_by_step(log3), work_by_step(log3)
        if screen_of(log3) != 4 or SHOWN not in log3:
            return 'picture-only wake on >128 KiB EPUB did not show resume.pic and reopen'
        if wk3.get(0, (0, 0, 0, 0, 0))[4] != 1 or wk3.get(2, (0, 0, 0, 0, 0))[4] != 1:
            return f'picture-only wake or Home->Reopen flashed Opening...: fp={fp3} wk={wk3}'
        io_bytes3 = [int(x) for x in IO_SOURCE_BYTES_RE.findall(log3)]
        reopen_reads3 = wk3.get(2, (999, 999, 0, 0, 0))[1]
        if len(io_bytes3) < 2 or io_bytes3[-1] > 49_152 or reopen_reads3 > 350:
            return f'Home->Reopen after picture wake re-hashed full >128 KiB EPUB (io_bytes={io_bytes3}, reads={reopen_reads3})'

    # Small (<128 KiB) CC0 the-small-lantern.epub control.
    with tempfile.TemporaryDirectory(prefix='newt-p1-small-') as scratch:
        world = Path(scratch)
        preview_driver.world(binary, world, preview_driver.parse(['--library-fixture', 'healthy']))
        book = sorted((world / 'card/Newt/Books').glob('*.epub'))[0]
        assert book.stat().st_size < 131_072
        rust_preview.run(binary, world, SLEEP_IN_BOOK, 'power-on')
        preview_driver.fresh(world)
        preview_driver.write_conf(world, {'telemetry': 'sample', 'work.trace': '1'})
        _, log = rust_preview.run(binary, world, (BACK, BACK), 'deep-sleep')
        wk = work_by_step(log)
        if screen_of(log) != 4 or wk.get(0, (0, 0, 0, 0, 0))[4] != 1 or wk.get(2, (0, 0, 0, 0, 0))[4] != 1:
            return f'CC0 small book regressed wake or Home->Reopen refreshes: screen={screen_of(log)} wk={wk}'


def externally_replaced_epub_fails_closed(binary):
    """Guardrail 1: Externally replaced >128 KiB EPUB fails closed in all 3 modes:
    (a) same-stat/same-CRC edit in displayed chapter refuses resume.pic,
    (b) same-stat/same-CRC edit in another chapter is caught by deferred verification,
    (c) edit while sitting on Home invalidates retained Verification::Verified."""
    # (a) Same-stat, same-CRC mutation inside displayed chapter (one.xhtml)
    with tempfile.TemporaryDirectory(prefix='newt-p1-ext-cur-') as scratch:
        world = Path(scratch)
        book = make_large_lantern_world(binary, world, pad_bytes=160_000)
        assert book.stat().st_size > 131_072
        preview_driver.write_conf(world, {'telemetry': 'sample'})
        rust_preview.run(binary, world, SLEEP_IN_BOOK, 'power-on')
        assert (world / PICTURE).is_file()
        old_id = selected_book_id(world)
        drop_pages(world)
        mutate_member_same_stat_crc(book, 'one.xhtml')
        (world / 'retained.bin').unlink(missing_ok=True)
        preview_driver.fresh(world)
        preview_driver.write_conf(world, {'telemetry': 'sample'})
        _, log = rust_preview.run(binary, world, (), 'power-on')
        if SHOWN in log:
            return 'resume.pic was shown after a same-stat/same-CRC edit to the displayed chapter'
        if selected_book_id(world) == old_id:
            return 'tampered displayed chapter kept the stale book digest'

    # (b) Same-stat, same-CRC mutation inside ANOTHER chapter (two.xhtml)
    with tempfile.TemporaryDirectory(prefix='newt-p1-ext-other-') as scratch:
        world = Path(scratch)
        book = make_large_lantern_world(binary, world, pad_bytes=160_000)
        preview_driver.write_conf(world, {'telemetry': 'sample'})
        rust_preview.run(binary, world, SLEEP_IN_BOOK, 'power-on')
        old_id = selected_book_id(world)
        drop_pages(world)
        mutate_member_same_stat_crc(book, 'two.xhtml')
        (world / 'retained.bin').unlink(missing_ok=True)
        preview_driver.fresh(world)
        preview_driver.write_conf(world, {'telemetry': 'sample'})
        _, log = rust_preview.run(binary, world, (), 'power-on')
        if selected_book_id(world) == old_id:
            return 'deferred verification failed to detect same-stat/same-CRC edit in another chapter'

    # (c) Externally replaced EPUB with changed size/mtime/content between sessions
    # (retaining old .receipt, .IDX, .fibp, and resume.pic) must fail closed and reimport.
    with tempfile.TemporaryDirectory(prefix='newt-p1-ext-replace-') as scratch:
        world = Path(scratch)
        book = make_large_lantern_world(binary, world, pad_bytes=160_000)
        rust_preview.run(binary, world, SLEEP_IN_BOOK, 'power-on')
        assert (world / PICTURE).is_file()
        old_id = selected_book_id(world)
        # Replace EPUB at same path with extra padding (changed size + mtime + content).
        with zipfile.ZipFile(book, 'a', compression=zipfile.ZIP_STORED) as zf:
            zf.writestr('OEBPS/extra.bin', b'X' * 4096)
        (world / 'retained.bin').unlink(missing_ok=True)
        preview_driver.fresh(world)
        preview_driver.write_conf(world, {'telemetry': 'sample'})
        _, log = rust_preview.run(binary, world, (), 'power-on')
        if SHOWN in log:
            return 'externally replaced EPUB (changed size/mtime) still showed stale resume.pic'
        if selected_book_id(world) == old_id:
            return 'externally replaced EPUB (changed size/mtime) kept stale book digest'

    # (d)+(e) Same-session in-place same-size/same-mtime edit to displayed chapter while
    # sitting on Home (NO SD card removal!) must fail closed BOTH when resume.pic is
    # present (no .fibp) AND when .fibp is present with resume.pic absent.
    for variant, drop_cache, drop_pic in (
        ('pic_only', True, False),
        ('fibp_only', False, True),
    ):
        with tempfile.TemporaryDirectory(prefix=f'newt-p1-ext-inplace-{variant}-') as scratch:
            world = Path(scratch)
            if drop_cache:
                book = make_large_lantern_world(binary, world, pad_bytes=160_000)
                rust_preview.run(binary, world, SLEEP_IN_BOOK, 'power-on')
                drop_pages(world)
                chapter_suffix = 'one.xhtml'
            else:
                book = make_large_synthetic_world(binary, world, pad_bytes=160_000)
                rust_preview.run(binary, world, (CONFIRM, CONFIRM) + (RIGHT,) * 15 + (POWER,), 'power-on')
                if not fibp_files(world):
                    return 'fibp_only inplace-edit seed did not produce .fibp'
                chapter_suffix = 'c01.xhtml'
            if drop_pic:
                (world / PICTURE).unlink(missing_ok=True)
            old_id = selected_book_id(world)
            with zipfile.ZipFile(book, 'r') as zf:
                info = [i for i in zf.infolist() if i.filename.endswith(chapter_suffix)][0]
                raw = book.read_bytes()
                fnlen, exlen = struct.unpack_from('<HH', raw, info.header_offset + 26)
                edit_off = max(info.header_offset + 30 + fnlen + exlen + 20, 4120)
            card_book = f'/newt-sd/Newt/Books/{book.name}'
            preview_driver.fresh(world)
            preview_driver.write_conf(world, {
                'telemetry': 'sample',
                'card.trace': '/newt-sd',
                'card.edit': card_book,
                'card.edit.on': '/Newt/State/',
                'card.edit.after_press': '1',
                'card.edit.offset': str(edit_off),
            })
            _, log = rust_preview.run(binary, world, (BACK, BACK), 'deep-sleep')
            trace = (world / 'card-trace.txt').read_text()
            if 'edit ' not in trace:
                return f'same-session in-place edit ({variant}) did not fire on Home'
            if not drop_pic and log.count(SHOWN) > 1:
                return f'Home->Reopen ({variant}) showed stale resume.pic after in-place chapter edit'
            if selected_book_id(world) == old_id:
                return f'Home->Reopen ({variant}) did not detect same-session in-place chapter edit on Home'


def sd_card_removal_invalidates_verified(binary):
    """Guardrail 2: SD card removal/reinsertion while leaving to Home invalidates
    retained Verification::Verified across Home->Reopen (BACK, BACK), so both:
    (a) a non-displayed padding edit triggers background full-file re-verification, and
    (b) a displayed-chapter edit refuses resume.pic (SHOWN absent on reopen)."""
    with tempfile.TemporaryDirectory(prefix='newt-p1-sd-pull-') as scratch:
        seed = Path(scratch) / 'seed'
        seed.mkdir()
        book = make_large_lantern_world(binary, seed, pad_bytes=160_000)
        rust_preview.run(binary, seed, SLEEP_IN_BOOK, 'power-on')
        old_id = selected_book_id(seed)
        with zipfile.ZipFile(book, 'r') as zf:
            info = [i for i in zf.infolist() if i.filename.endswith('one.xhtml')][0]
            raw = book.read_bytes()
            fnlen, exlen = struct.unpack_from('<HH', raw, info.header_offset + 26)
            chapter_off = max(info.header_offset + 30 + fnlen + exlen + 20, 4120)
        pad_off = book.stat().st_size - 20_000
        card_book = f'/newt-sd/Newt/Books/{book.name}'

        for label, offset, forbid_reopen_pic in (
            ('padding', pad_off, False),
            ('chapter', chapter_off, True),
        ):
            world = Path(scratch) / label
            shutil.copytree(seed, world)
            preview_driver.fresh(world)
            preview_driver.write_conf(world, {
                'telemetry': 'sample',
                'card.trace': '/newt-sd',
                'card.trace.calls': '1',
                'card.remove.read': '/Newt/State/',
                'card.remove.after_press': '1',
                'card.return.press': '1',
                'card.edit': card_book,
                'card.edit.on': '/Newt/',
                'card.edit.after_press': '2',
                'card.edit.offset': str(offset),
            })
            _, log = rust_preview.run(binary, world, (BACK, BACK), 'deep-sleep')
            trace = (world / 'card-trace.txt').read_text()
            if 'removed ' not in trace or 'edit ' not in trace:
                return f'test fault ({label}) did not trigger SD card removal and post-return edit'
            if forbid_reopen_pic and log.count(SHOWN) > 1:
                return f'Home->Reopen after SD removal + {label} edit showed stale resume.pic'
            if selected_book_id(world) == old_id:
                return f'Home->Reopen after SD removal + {label} edit kept stale Verification::Verified'
            if screen_of(log) != 4:
                return f'Home->Reopen after SD removal + {label} edit did not recover (screen={screen_of(log)})'


def stale_or_mismatched_resume_pic_rejected(binary):
    """Guardrail 3: Stale or mismatched resume.pic (wrong book, page, font, orientation,
    header CRC, payload CRC, version) is refused on >128 KiB EPUB and recovers cleanly."""
    with tempfile.TemporaryDirectory(prefix='newt-p1-bad-pic-') as scratch:
        seed = Path(scratch) / 'seed'
        seed.mkdir()
        make_large_lantern_world(binary, seed, pad_bytes=160_000)
        rust_preview.run(binary, seed, SLEEP_IN_BOOK, 'power-on')
        assert (seed / PICTURE).is_file()
        drop_pages(seed)
        (seed / 'retained.bin').unlink(missing_ok=True)
        original = (seed / PICTURE).read_bytes()

        def mutate_header_field(offset: int, mask: int = 0x01, reseal: bool = True):
            buf = bytearray(original)
            buf[offset] ^= mask
            if reseal:
                reseal_picture(buf)
            return bytes(buf)

        # Resume picture header layout (rust/core/src/resume_picture.rs):
        # 4: version, 8..40: font_digest, 40..72: book digest, 72..76: spine,
        # 80: orientation, 83: text_size, 356: frame_crc, 360: font, 508: header_crc.
        variants = [
            ('version', mutate_header_field(4, 1, reseal=True)),
            ('book_digest', mutate_header_field(40, 0xff, reseal=True)),
            ('spine_anchor', mutate_header_field(72, 1, reseal=True)),
            ('orientation', mutate_header_field(80, 1, reseal=True)),
            ('font_setting', mutate_header_field(360, 1, reseal=True)),
            ('payload_crc', mutate_header_field(512 + 32, 0xff, reseal=False)),
            ('header_crc', mutate_header_field(508, 0xff, reseal=False)),
        ]
        for label, payload in variants:
            world = Path(scratch) / label
            shutil.copytree(seed, world)
            (world / PICTURE).write_bytes(payload)
            preview_driver.fresh(world)
            preview_driver.write_conf(world, {'telemetry': 'sample'})
            _, log = rust_preview.run(binary, world, (), 'power-on')
            if SHOWN in log:
                return f'mismatched resume.pic ({label}) was wrongly shown'
            if screen_of(log) != 4 or diag_of(log).get('reader_open') != '1':
                return f'mismatched resume.pic ({label}) failed to recover to reading screen'


def corrupted_epub_and_cache_artifacts_recover(binary):
    """Guardrail 4: Corrupted .fibp, .IDX, resume.pic, or >128 KiB EPUB all fail closed
    without showing corrupted cached pixels or crashing."""
    with tempfile.TemporaryDirectory(prefix='newt-p1-corrupt-') as scratch:
        seed = Path(scratch) / 'seed'
        seed.mkdir()
        book = make_large_synthetic_world(binary, seed, pad_bytes=160_000)
        rust_preview.run(binary, seed, (CONFIRM, CONFIRM) + (RIGHT,) * 15 + (POWER,), 'power-on')
        assert fibp_files(seed), 'seed must have written-through .fibp'

        # (a) Corrupted .fibp -> rejected, falls back cleanly to live layout
        bad_fibp = Path(scratch) / 'bad_fibp'
        shutil.copytree(seed, bad_fibp)
        for p in fibp_files(bad_fibp):
            raw = bytearray(p.read_bytes())
            raw[len(raw) // 2] ^= 0xff
            p.write_bytes(raw)
        preview_driver.fresh(bad_fibp)
        preview_driver.write_conf(bad_fibp, {'telemetry': 'sample'})
        _, log = rust_preview.run(binary, bad_fibp, (), 'deep-sleep')
        if screen_of(log) != 4 or diag_of(log).get('reader_open') != '1':
            return 'corrupted .fibp did not recover cleanly to reading screen'

        # (b) Corrupted .IDX + drop_pages -> refuses resume.pic, recovers cleanly
        bad_idx = Path(scratch) / 'bad_idx'
        shutil.copytree(seed, bad_idx)
        drop_pages(bad_idx)
        for p in (bad_idx / 'card/Newt/Cache/Index').glob('*.IDX'):
            raw = bytearray(p.read_bytes())
            raw[len(raw) // 2] ^= 0xff
            p.write_bytes(raw)
        (bad_idx / 'retained.bin').unlink(missing_ok=True)
        preview_driver.fresh(bad_idx)
        preview_driver.write_conf(bad_idx, {'telemetry': 'sample'})
        _, log = rust_preview.run(binary, bad_idx, (), 'power-on')
        if SHOWN in log:
            return 'corrupted .IDX still allowed resume.pic on >128 KiB EPUB'
        if screen_of(log) != 4 or diag_of(log).get('reader_open') != '1':
            return 'corrupted .IDX did not recover cleanly'

        # (c) Truncated resume.pic + drop_pages -> refused, recovers cleanly
        trunc_pic = Path(scratch) / 'trunc_pic'
        shutil.copytree(seed, trunc_pic)
        drop_pages(trunc_pic)
        (trunc_pic / PICTURE).write_bytes((trunc_pic / PICTURE).read_bytes()[:200])
        (trunc_pic / 'retained.bin').unlink(missing_ok=True)
        preview_driver.fresh(trunc_pic)
        preview_driver.write_conf(trunc_pic, {'telemetry': 'sample'})
        _, log = rust_preview.run(binary, trunc_pic, (), 'power-on')
        if SHOWN in log or screen_of(log) != 4:
            return 'truncated resume.pic did not fail closed and recover'

        # (d) Truncated >128 KiB EPUB + drop_pages -> refuses resume.pic, no crash
        bad_epub = Path(scratch) / 'bad_epub'
        shutil.copytree(seed, bad_epub)
        drop_pages(bad_epub)
        corrupt_book = bad_epub / 'card/Newt/Books' / book.name
        corrupt_book.write_bytes(corrupt_book.read_bytes()[:4096])
        (bad_epub / 'retained.bin').unlink(missing_ok=True)
        preview_driver.fresh(bad_epub)
        preview_driver.write_conf(bad_epub, {'telemetry': 'sample'})
        _, log = rust_preview.run(binary, bad_epub, (), 'power-on')
        if SHOWN in log:
            return 'truncated EPUB still showed stale resume.pic'


def interrupted_deferred_verification_no_stale_claim(binary):
    """Guardrail 5: Interrupting deferred verification mid-flight (Back or Power)
    cancels cleanly with no stale Verification::Verified claim; next reopen verifies."""
    with tempfile.TemporaryDirectory(prefix='newt-p1-interrupt-') as scratch:
        seed = Path(scratch) / 'seed'
        seed.mkdir()
        make_large_lantern_world(binary, seed, pad_bytes=160_000)
        rust_preview.run(binary, seed, SLEEP_IN_BOOK, 'power-on')
        drop_pages(seed)

        # (c) Back pressed mid-.IDX on the SAME-SESSION reused-Verified path
        # (wake -> Home -> Reopen cancelled mid-.IDX -> Reopen again) must NOT
        # misclassify cancellation as BookChanged or revoke the book identity.
        w_reuse = Path(scratch) / 'reused_cancel'
        shutil.copytree(seed, w_reuse)
        old_id = selected_book_id(w_reuse)
        preview_driver.fresh(w_reuse)
        preview_driver.write_conf(w_reuse, {
            'telemetry': 'sample',
            'card.back': '.IDX',
            'card.button': str(BACK),
            'card.after_press': '2',
        })
        _, log_c = rust_preview.run(binary, w_reuse, (BACK, BACK), 'deep-sleep')
        if log_c.count(SHOWN) > 1:
            return 'cancelled reused-Verified reopen wrongly showed resume.pic a second time'
        if screen_of(log_c) != 0:
            return f'cancelled reused-Verified reopen did not return cleanly to Home (screen={screen_of(log_c)})'
        if 'BookChanged' in log_c or diag_of(log_c).get('verification') == 'changed':
            return 'cancelled reused-Verified reopen falsely reported BookChanged'
        if selected_book_id(w_reuse) != old_id:
            return 'cancelled reused-Verified reopen altered unchanged book identity'

        (seed / 'retained.bin').unlink(missing_ok=True)

        # (a) Back pressed mid-verify during cold picture wake (.IDX read inside
        # verify_picture_chapter_image) -> cancels cleanly to Home, never shows resume.pic.
        w_back = Path(scratch) / 'back'
        shutil.copytree(seed, w_back)
        preview_driver.fresh(w_back)
        preview_driver.write_conf(w_back, {
            'telemetry': 'sample',
            'card.back': '.IDX',
            'card.button': str(BACK),
        })
        _, log = rust_preview.run(binary, w_back, (), 'power-on')
        if SHOWN in log:
            return 'Back mid-deferred-verification still published resume.pic'
        if screen_of(log) != 0:
            return f'Back mid-deferred-verification did not cancel cleanly to Home (screen={screen_of(log)})'
        # Next boot: reopen cleanly with no fault injection (clear card.back!).
        preview_driver.fresh(w_back)
        preview_driver.write_conf(w_back, {'telemetry': 'sample', 'card.back': '', 'card.button': ''})
        _, log2 = rust_preview.run(binary, w_back, (), 'power-on')
        if screen_of(log2) != 4 or diag_of(log2).get('reader_open') != '1':
            return f'reopen after interrupted deferred verification failed (screen={screen_of(log2)}, diag={diag_of(log2)})'

        # (b) Power pressed mid-verify (.IDX read) -> cleanly sleeps without corrupting durable state.
        w_pwr = Path(scratch) / 'power'
        shutil.copytree(seed, w_pwr)
        preview_driver.fresh(w_pwr)
        preview_driver.write_conf(w_pwr, {
            'telemetry': 'sample',
            'card.back': '.IDX',
            'card.button': str(POWER),
        })
        _, log_p = rust_preview.run(binary, w_pwr, (), 'power-on')
        if 'Newt sleep request:' not in log_p:
            return 'Power mid-deferred-verification did not sleep cleanly'
        preview_driver.fresh(w_pwr)
        preview_driver.write_conf(w_pwr, {'telemetry': 'sample', 'card.back': '', 'card.button': ''})
        _, log_p2 = rust_preview.run(binary, w_pwr, (), 'deep-sleep')
        if screen_of(log_p2) != 4 or diag_of(log_p2).get('reader_open') != '1':
            return 'wake after Power-interrupted deferred verification failed'


def cold_boot_durable_authority(binary):
    """Guardrail 6: Cold boot with all RTC/RAM lost restores durable book/chapter/page
    from SD durable records; corrupt durable resume record falls back to product default."""
    with tempfile.TemporaryDirectory(prefix='newt-p1-cold-') as scratch:
        seed = Path(scratch) / 'seed'
        seed.mkdir()
        make_large_synthetic_world(binary, seed, pad_bytes=160_000)
        rust_preview.run(binary, seed, (CONFIRM, CONFIRM) + (RIGHT,) * 15 + (POWER,), 'power-on')
        expected_id = selected_book_id(seed)

        # Cold boot with retained.bin removed (all RTC/RAM gone).
        cold = Path(scratch) / 'cold'
        shutil.copytree(seed, cold)
        (cold / 'retained.bin').unlink(missing_ok=True)
        preview_driver.fresh(cold)
        preview_driver.write_conf(cold, {'telemetry': 'sample', 'work.trace': '1'})
        _, log = rust_preview.run(binary, cold, (), 'power-on')
        d = diag_of(log)
        if screen_of(log) != 4 or d.get('reader_open') != '1':
            return f'cold boot did not restore reading screen ({d})'
        if d.get('current_book') != expected_id or d.get('actual_character') != '428':
            return f'cold boot lost exact durable chapter/page position ({d}, expected book={expected_id} char=428)'
        spines = SPINE_DIAG_RE.findall(log.split(' DIAG ')[-1])
        if not spines or spines[-1] != '1':
            return f'cold boot lost exact durable spine=1 ({spines})'
        wk = work_by_step(log)
        if wk.get(0, (0, 0, 0, 0, 0))[4] != 1:
            return f'cold boot on cached >128 KiB book took >1 refresh ({wk})'

        # Corrupt durable resume record -> falls back cleanly to Home (product default).
        corrupt = Path(scratch) / 'corrupt_resume'
        shutil.copytree(seed, corrupt)
        (corrupt / 'retained.bin').unlink(missing_ok=True)
        resume_file = corrupt / 'card/Newt/State/newt-resume.nrs'
        resume_file.write_bytes(b'\xff' * 4096)
        preview_driver.fresh(corrupt)
        preview_driver.write_conf(corrupt, {'telemetry': 'sample'})
        _, log_c = rust_preview.run(binary, corrupt, (), 'power-on')
        if screen_of(log_c) != 0:
            return f'corrupt durable resume record did not fall back to Home (screen={screen_of(log_c)})'


CASES = [
    (regression_a_eliminated_and_write_through, [
        ('reader_image_open.rs',
         'let reuse_verified = same_bound_source',
         'let reuse_verified = false && same_bound_source'),
    ]),
    (externally_replaced_epub_fails_closed, [
        ('reader_image_picture.rs',
         '!self.verify_picture_source_image(home, logical, events) || control.cancelled()',
         'control.cancelled()'),
        ('reader_image_open.rs',
         'if self.session.as_ref().is_some_and(|s| s.reused_verified()) {',
         'if false && self.session.as_ref().is_some_and(|s| s.reused_verified()) {'),
    ]),
    (sd_card_removal_invalidates_verified, []),
    (stale_or_mismatched_resume_pic_rejected, []),
    (corrupted_epub_and_cache_artifacts_recover, [
        ('reader_image_picture.rs',
         '!self.verify_picture_source_image(home, logical, events) || control.cancelled()',
         'control.cancelled()'),
    ]),
    (interrupted_deferred_verification_no_stale_claim, []),
    (cold_boot_durable_authority, [
        ('reader_image_boot.rs',
         '        if durable && !report.restored {',
         '        if false && durable && !report.restored {'),
    ]),
]


def run_dependency_controls():
    no_write_through = rust_preview.control([], optimize=False, dependencies=[(
        'phased-reader/src/phase_session.rs',
        '        if !reader.has_page()',
        '        if true || !reader.has_page()',
    )])
    assert regression_a_eliminated_and_write_through(no_write_through) is not None, (
        'control disabling write-through unexpectedly passed'
    )
    no_chapter_verify = rust_preview.control([], optimize=False, dependencies=[(
        'phased-reader/src/reader_indexed.rs',
        'verify_slice(&mut action, &mut budget, at, count)?;',
        'let _ = (at, count);',
    )])
    assert externally_replaced_epub_fails_closed(no_chapter_verify) is not None, (
        'control removing chapter range verify unexpectedly passed'
    )
    unchecked_picture = rust_preview.control([], optimize=False, dependencies=[(
        'core/src/resume_picture.rs',
        '            || get32(bytes, 4) != Self::VERSION\n',
        '',
    )])
    assert stale_or_mismatched_resume_pic_rejected(unchecked_picture) is not None, (
        'control ignoring resume.pic version unexpectedly passed'
    )
    uninvalidated_sd = rust_preview.control([
        ('reader_image_open.rs',
         '                && saves_clean\n',
         '                && (true || saves_clean)\n'),
        ('reader_image_checkpoint.rs',
         '            if let Some(session) = self.session.as_mut() { session.clear_verified(); }\n',
         ''),
    ], optimize=False)
    assert sd_card_removal_invalidates_verified(uninvalidated_sd) is not None, (
        'control preserving Verification::Verified across SD removal unexpectedly passed'
    )
    uncancelled_verify = rust_preview.control([
        ('reader_image_verification.rs',
         'let allowed = || !duty.cancelled();',
         'let allowed = || true;'),
        ('reader_image_picture.rs',
         '!self.verify_picture_source_image(home, logical, events) || control.cancelled()',
         '!self.verify_picture_source_image(home, logical, events)'),
        ('reader_image_picture.rs',
         '        if control.cancelled() { return Ok(false); }\n',
         ''),
    ], optimize=False)
    assert interrupted_deferred_verification_no_stale_claim(uncancelled_verify) is not None, (
        'control ignoring mid-verify cancellation unexpectedly passed'
    )


def main():
    args = [arg for arg in sys.argv[1:] if arg != '--negative-controls']
    force_controls = '--negative-controls' in sys.argv[1:]
    # The gate passes the CLI preview wrapper path as argv[1]; rust_preview.run
    # drives the compiled firmware binary (same convention as preview_binary()).
    binary = rust_preview.FIRMWARE if (args and rust_preview.FIRMWARE.exists()) else rust_preview.build()
    check_cases(binary, CASES)
    if not (force_controls or negative_controls(__file__)):
        print(f'PASS: {len(CASES)} NEWT-391 P1 cases pass (controls not in this tier)')
        return
    check_controls(CASES)
    run_dependency_controls()
    print(f'PASS: {len(CASES)} NEWT-391 P1 cases pass; each control fails')


if __name__ == '__main__':
    main()
