#!/usr/bin/env python3
"""NEWT-391 Slice P2a tests & negative controls:
1. Single-read .ntsm + begin_immutable_read() (<= 2 stats/open) + tamper/corrupt/unlink safety.
2. Deferred read_freshness during exclusive post-fsync .tmp CRC read-back (<= 2 stats/seal)
   + mandatory negative control refusing externally tampered/replaced .tmp before rename.
3. #235 map-first segmented chapter probe (0 wasted base .fibp opens on segmented turn/resume)
   + missing/corrupt .map fallback safety.
4. #191 chunked .nlc cover reads (<= 4 reads/cover) + pixel-identical cover parity
   + visible-shelf focus-move status reuse + SD remount / external cover replacement invalidation.
"""
import os
from pathlib import Path
import shutil
import struct
import sys
import tempfile
import zlib

ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / 'tools'), str(ROOT / 'rust/host/preview'), str(ROOT / 'tests')]

import page_turn_fixtures  # noqa: E402
from gate_tier import negative_controls  # noqa: E402
from preview_cover_status_test import (  # noqa: E402
    MTIME, minimal_jpeg, note_strip, parse_pbm, seed_world, slot_box,
)
from preview_reader_reimport_test import diag_of, screen_of  # noqa: E402
from preview_reader_wake_support import (  # noqa: E402
    BACK, CONFIRM, LEFT, POWER, RIGHT, SLEEP_IN_BOOK,
    check_cases, preview_driver, rust_preview,
)

WAIT_MINUTE = 7
NLC_SIGNATURE = b'NLC2\x90\0\xbc\0'
COVER_PIXELS = 188 * 18
HEALTHY_BINARY = None


def seeder_for(binary):
    return HEALTHY_BINARY or binary


def trace_rows(world: Path):
    path = world / 'card-trace.txt'
    return path.read_text().splitlines() if path.exists() else []


def make_nlc_art(book: Path, pattern_byte: int) -> bytes:
    st = book.stat()
    raster = bytes(((i * 37 + pattern_byte) & 0xff) for i in range(COVER_PIXELS))
    crc = zlib.crc32(raster) & 0xffffffff
    return NLC_SIGNATURE + struct.pack('<QQI', st.st_size, int(st.st_mtime) & ~1, crc) + raster


def make_nlc_bare(book: Path, route: bytes) -> bytes:
    st = book.stat()
    return NLC_SIGNATURE + struct.pack('<QQ', st.st_size, int(st.st_mtime) & ~1) + route


def ntsm_single_read_and_invalidation(binary):
    """1. .ntsm warm open uses <= 2 card-stat calls and <= 5 card-read calls;
    corrupt, truncated, or externally unlinked .ntsm is still caught safely."""
    with tempfile.TemporaryDirectory(prefix='newt-p2a-ntsm-') as scratch:
        seed = Path(scratch) / 'seed'
        seed.mkdir()
        seeder = seeder_for(binary)
        preview_driver.world(seeder, seed, preview_driver.parse(['--library-fixture', 'healthy']))
        rust_preview.run(seeder, seed, SLEEP_IN_BOOK, 'power-on')
        ntsm_files = list((seed / 'card/Newt/Cache/Meta').glob('*.ntsm'))
        if len(ntsm_files) != 1:
            return f'expected 1 seeded .ntsm, got {len(ntsm_files)}'
        ntsm_name = ntsm_files[0].name
        ntsm_card_path = f'/newt-sd/Newt/Cache/Meta/{ntsm_name}'

        # (a) Positive: warm open inspects .ntsm in <= 2 card-stats and <= 5 card-reads.
        warm = Path(scratch) / 'warm'
        shutil.copytree(seed, warm)
        preview_driver.fresh(warm)
        preview_driver.write_conf(warm, {
            'telemetry': 'sample',
            'card.trace': ntsm_name,
            'card.trace.calls': '1',
        })
        _, log = rust_preview.run(binary, warm, (), 'deep-sleep')
        if screen_of(log) != 4:
            return f'warm wake did not land on reading screen ({screen_of(log)})'
        rows = trace_rows(warm)
        ntsm_stats = [r for r in rows if r == f'card-stat {ntsm_card_path}']
        ntsm_reads = [r for r in rows if r == f'card-read {ntsm_card_path}']
        if not (1 <= len(ntsm_stats) <= 2):
            return f'.ntsm warm open used {len(ntsm_stats)} card-stat calls (expected 1..2): {rows}'
        if not (1 <= len(ntsm_reads) <= 5):
            return f'.ntsm warm open used {len(ntsm_reads)} card-read calls (expected 1..5): {rows}'

        # (b) Safety: corrupt CRC and truncated .ntsm are both caught and repaired cleanly.
        for label, mutate in (
            ('corrupt_crc', lambda raw: raw[:72] + bytes([raw[72] ^ 0xff]) + raw[73:]),
            ('truncated', lambda raw: raw[:120]),
        ):
            bad = Path(scratch) / label
            shutil.copytree(seed, bad)
            target = bad / 'card/Newt/Cache/Meta' / ntsm_name
            target.write_bytes(mutate(target.read_bytes()))
            preview_driver.fresh(bad)
            preview_driver.write_conf(bad, {'telemetry': 'sample'})
            _, log_b = rust_preview.run(binary, bad, (), 'deep-sleep')
            if screen_of(log_b) != 4:
                return f'{label} .ntsm broke reader wake (screen={screen_of(log_b)})'
            repaired = target.read_bytes()
            if len(repaired) != 340 or repaired[:8] != b'NTSM0001':
                return f'{label} .ntsm was not repaired cleanly (len={len(repaired)})'
            payload, footer = repaired[:-12], repaired[-12:]
            crc_val, pay_len, magic = struct.unpack('<II4s', footer)
            if magic != b'NTCC' or pay_len != len(payload) or crc_val != (zlib.crc32(payload) & 0xffffffff):
                return f'{label} repaired .ntsm failed NTCC CRC check'

        # (c) Safety: .ntsm unlinked mid-read during inspect_title_record must NOT be
        # trusted as published (finish_cache_read catches unlink -> Err(Unreadable)).
        unlinked = Path(scratch) / 'unlinked'
        shutil.copytree(seed, unlinked)
        preview_driver.fresh(unlinked)
        preview_driver.write_conf(unlinked, {
            'telemetry': 'sample',
            'card.trace': ntsm_name,
            'card.trace.calls': '1',
            'card.unlink.on_read': ntsm_card_path,
        })
        _, log_u = rust_preview.run(binary, unlinked, (RIGHT,), 'deep-sleep')
        rows_u = trace_rows(unlinked)
        if f'unlinked {ntsm_card_path}' not in rows_u:
            return f'mid-read unlink fault did not fire on .ntsm: {rows_u}'
        # The unlinked record was caught as Unreadable on wake (leaving the file absent,
        # not blindly overwritten); then a subsequent verified turn (RIGHT) retries and repairs it!
        if not (unlinked / 'card/Newt/Cache/Meta' / ntsm_name).is_file():
            return 'mid-read unlinked .ntsm was wrongly trusted as published instead of re-published on retry'


def tmp_readback_stat_reduction_and_tamper_refusal(binary):
    """2. .fibp cache seal uses <= 2 card-stats on .tmp (instead of 66), while
    BOTH external .tmp replacement after fsync AND in-place byte flip during
    read-back are caught and REFUSED before rename (0 .fibp promoted!)."""
    with tempfile.TemporaryDirectory(prefix='newt-p2a-tmp-') as scratch:
        base_world = Path(scratch) / 'base'
        base_world.mkdir()
        seeder = seeder_for(binary)
        options = preview_driver.parse([
            '--telemetry', 'sample', '--library-fixture', 'empty',
            '--reader-orientation', 'landscape-ccw', '--reader-progress-bar', 'on',
        ])
        preview_driver.world(seeder, base_world, options)
        book = base_world / 'card/Newt/Books/book.epub'
        book.parent.mkdir(parents=True, exist_ok=True)
        book.write_bytes(page_turn_fixtures.build_book('s'))

        conf = {
            'telemetry': 'sample',
            'script.press-after-paint-ms': '1000',
            'script.next-press-after': '2',
        }
        keys = (CONFIRM, CONFIRM) + (RIGHT,) * 15 + (POWER,)

        # (a) Positive: clean .fibp seal uses <= 2 card-stat calls on its .tmp.
        clean = Path(scratch) / 'clean'
        shutil.copytree(base_world, clean)
        preview_driver.fresh(clean)
        preview_driver.write_conf(clean, {
            **conf,
            'card.trace': '/newt-sd/Newt/Cache/Pages/',
            'card.trace.calls': '1',
        })
        _, log = rust_preview.run(binary, clean, keys, 'power-on')
        if 'Newt sleep request:' not in log:
            return f'clean .fibp seal did not finish cleanly ({screen_of(log)})'
        fibps = sorted((clean / 'card/Newt/Cache/Pages').glob('*.fibp'))
        if len(fibps) != 1:
            return f'expected 1 sealed .fibp, got {len(fibps)}'
        rows = trace_rows(clean)
        tmp_stats = [r for r in rows if r.startswith('card-stat ') and r.endswith('.tmp')]
        if not (1 <= len(tmp_stats) <= 2):
            return f'.fibp seal used {len(tmp_stats)} card-stat calls on .tmp (expected 1..2)'

        # (b) Safety / mandatory negative control target: externally replacing .tmp
        # after fsync (new inode at same .tmp path while open fd reads valid bytes)
        # MUST be caught by commit_with_scratch's final stat() before rename!
        for mode, conf_key, marker in (
            ('replace', 'card.tamper.replace', 'tampered-replace'),
            ('flip', 'card.tamper.flip', 'tampered-flip'),
        ):
            tampered = Path(scratch) / f'tamper_{mode}'
            shutil.copytree(base_world, tampered)
            preview_driver.fresh(tampered)
            preview_driver.write_conf(tampered, {
                **conf,
                'card.trace': '/newt-sd/Newt/Cache/Pages/',
                'card.trace.calls': '1',
                conf_key: '.fibp.',
            })
            _, log_t = rust_preview.run(binary, tampered, keys, 'power-on')
            if 'Newt sleep request:' not in log_t:
                return f'tamper-{mode} did not finish cleanly ({screen_of(log_t)})'
            rows_t = trace_rows(tampered)
            if not any(r.startswith(f'{marker} ') for r in rows_t):
                return f'tamper-{mode} fault did not trigger on .fibp .tmp'
            promoted = sorted((tampered / 'card/Newt/Cache/Pages').glob('*.fibp'))
            if promoted:
                return f'tampered .tmp ({mode}) was WRONGLY promoted to {promoted[0].name}!'
            leftovers = sorted((tampered / 'card/Newt/Cache/Pages').glob('*.tmp'))
            if leftovers:
                return f'tampered .tmp ({mode}) was not unlinked: {leftovers}'


def segmented_chapter_map_first_and_fallback(binary):
    """3. #235: Segmented chapter (>128 pages, book-l.epub) probes segment .map
    FIRST on wake/resume and segment file directly on page turns with 0 wasted
    base .fibp opens; missing or corrupt .map falls back cleanly without losing
    reading position."""
    with tempfile.TemporaryDirectory(prefix='newt-p2a-seg-') as scratch:
        seed = Path(scratch) / 'seed'
        seed.mkdir()
        seeder = seeder_for(binary)
        options = preview_driver.parse([
            '--telemetry', 'sample', '--library-fixture', 'empty',
            '--reader-orientation', 'portrait', '--reader-progress-bar', 'on',
        ])
        preview_driver.world(seeder, seed, options)
        book = seed / 'card/Newt/Books/book-l.epub'
        book.parent.mkdir(parents=True, exist_ok=True)
        book.write_bytes(page_turn_fixtures.build_book('l'))

        # Seed: open book-l, allow idle producer to build segments + .map (WAIT_MINUTE),
        # turn a page, and sleep.
        preview_driver.fresh(seed)
        preview_driver.write_conf(seed, {'telemetry': 'sample'})
        _, log_seed = rust_preview.run(seeder, seed, (CONFIRM, CONFIRM, WAIT_MINUTE, RIGHT, POWER), 'power-on')
        if screen_of(log_seed) != 0 and 'Newt sleep request:' not in log_seed:
            return f'book-l seed failed: {log_seed[-300:]}'
        pages_dir = seed / 'card/Newt/Cache/Pages'
        fibps = sorted(pages_dir.glob('*.fibp'))
        if len(fibps) < 2:
            return f'book-l seed did not produce segmented cache files + .map (found {len(fibps)})'
        # Identify the .map file (smallest .fibp file: 28 + 4*N bytes + NTBE manifest).
        map_file = min(fibps, key=lambda p: p.stat().st_size)

        # (a) Positive: wake + turn + Home -> Reopen + turn on segmented chapter.
        # Once .IDX is open on wake (capture_traced_checked) AND across the entire
        # Home -> Reopen + turn, ZERO wasted opens of an absent base .fibp may occur!
        warm = Path(scratch) / 'warm'
        shutil.copytree(seed, warm)
        preview_driver.fresh(warm)
        preview_driver.write_conf(warm, {
            'telemetry': 'sample',
            'card.trace': '/newt-sd/Newt/Cache/',
            'card.trace.calls': '1',
        })
        _, log_w = rust_preview.run(binary, warm, (RIGHT, BACK, BACK, RIGHT), 'deep-sleep')
        if screen_of(log_w) != 4 or diag_of(log_w).get('reader_open') != '1':
            return f'segmented warm wake/reopen failed ({diag_of(log_w)})'
        rows_w = trace_rows(warm)
        existing_names = {p.name for p in fibps}
        idx_open = next(
            (i for i, r in enumerate(rows_w) if r.startswith('card-open /newt-sd/Newt/Cache/Index/')),
            None,
        )
        if idx_open is None:
            return 'segmented wake did not open .IDX'
        opened_pages = [
            r.split(' ', 1)[1].rsplit('/', 1)[-1]
            for r in rows_w[idx_open:]
            if r.startswith('card-open /newt-sd/Newt/Cache/Pages/') and r.endswith('.fibp')
        ]
        if map_file.name not in opened_pages:
            return f'segmented wake/reopen did not open segment .map ({map_file.name}); opened={opened_pages}'
        wasted_base_opens = [name for name in opened_pages if name not in existing_names]
        if wasted_base_opens:
            return f'segmented wake/reopen/turn wasted {len(wasted_base_opens)} absent base .fibp open(s): {wasted_base_opens}'

        # Compute expected character after a single wake + RIGHT turn for fallback parity.
        ref = Path(scratch) / 'ref'
        shutil.copytree(seed, ref)
        preview_driver.fresh(ref)
        preview_driver.write_conf(ref, {'telemetry': 'sample'})
        _, log_ref = rust_preview.run(seeder, ref, (RIGHT,), 'deep-sleep')
        expected_char = diag_of(log_ref).get('actual_character')

        # (b) Safety: corrupt .map and missing .map both fall back cleanly without
        # failing open or losing exact durable position.
        for label, corrupt in (('corrupt_map', True), ('missing_map', False)):
            fb = Path(scratch) / label
            shutil.copytree(seed, fb)
            target_map = fb / 'card/Newt/Cache/Pages' / map_file.name
            if corrupt:
                raw = bytearray(target_map.read_bytes())
                raw[len(raw) // 2] ^= 0xff
                target_map.write_bytes(raw)
            else:
                target_map.unlink()
            (fb / 'retained.bin').unlink(missing_ok=True)
            preview_driver.fresh(fb)
            preview_driver.write_conf(fb, {'telemetry': 'sample'})
            _, log_fb = rust_preview.run(binary, fb, (RIGHT,), 'power-on')
            d = diag_of(log_fb)
            if screen_of(log_fb) != 4 or d.get('reader_open') != '1':
                return f'{label} fallback failed to open reading screen ({d})'
            if d.get('actual_character') != expected_char:
                return f'{label} fallback lost position: got char={d.get("actual_character")}, want {expected_char}'


def chunked_cover_reads_parity_and_invalidation(binary):
    """4. #191: .nlc cover reads use <= 4 reads/cover (down from 189), render
    100% pixel-identical cover rasters, reuse visible-shelf cover status across
    focus moves (0 extra SD ops), and observe external replacement after leaving
    Books or remounting."""
    with tempfile.TemporaryDirectory(prefix='newt-p2a-covers-') as scratch:
        world = Path(scratch) / 'world'
        world.mkdir()
        seeder = seeder_for(binary)
        spec = [
            ('A First', minimal_jpeg()),
            ('B Second', minimal_jpeg()),
            ('C Missing', None),
            ('D Unsupported', minimal_jpeg(frame=0xc9)),
        ]
        seed_world(seeder, world, spec)
        books_dir = world / 'card/Newt/Books'
        covers_dir = world / 'card/Newt/Covers'
        covers_dir.mkdir(parents=True, exist_ok=True)

        art_a = make_nlc_art(books_dir / 'A First.epub', 0x11)
        art_b = make_nlc_art(books_dir / 'B Second.epub', 0x77)
        (covers_dir / 'A First.epub.nlc').write_bytes(art_a)
        (covers_dir / 'B Second.epub.nlc').write_bytes(art_b)
        (covers_dir / 'C Missing.epub.nlc').write_bytes(make_nlc_bare(books_dir / 'C Missing.epub', b'CJDM'))
        (covers_dir / 'D Unsupported.epub.nlc').write_bytes(make_nlc_bare(books_dir / 'D Unsupported.epub', b'CJDU'))

        # (a) Positive: initial shelf paint uses <= 4 card-read calls per art cover
        # AND renders 100% bit-identical cover pixels to the .nlc raster payload.
        preview_driver.fresh(world)
        preview_driver.write_conf(world, {
            'card.trace': '/newt-sd/Newt/Covers/',
            'card.trace.calls': '1',
        })
        _, log1 = rust_preview.run(binary, world, (CONFIRM,))
        if screen_of(log1) != 6:
            return f'Books did not open (screen={screen_of(log1)})'
        rows1 = trace_rows(world)
        for name, expected_nlc, visual_slot in (
            ('A First.epub.nlc', art_a, 1),
            ('B Second.epub.nlc', art_b, 2),
        ):
            cover_path = f'/newt-sd/Newt/Covers/{name}'
            first_open = rows1.index(f'card-open {cover_path}')
            first_close = rows1.index(f'close {cover_path}', first_open)
            paint_reads = [
                r for r in rows1[first_open:first_close]
                if r == f'card-read {cover_path}'
            ]
            if not (1 <= len(paint_reads) <= 4):
                return f'{name} shelf paint used {len(paint_reads)} card-read calls (expected 1..4)'
            frame1 = parse_pbm((world / 'frame.pbm').read_bytes())
            # Pack rendered 144x188 slot bits back to 3,384 bytes and verify exact parity!
            rendered_bits = slot_box(frame1, visual_slot)
            rendered_bytes = bytes(
                sum(rendered_bits[i + b] << (7 - b) for b in range(8))
                for i in range(0, len(rendered_bits), 8)
            )
            if rendered_bytes != expected_nlc[28:]:
                return f'{name} rendered pixels differed from exact .nlc raster!'

        # (b) Positive: moving focus across the SAME shelf (RIGHT, RIGHT) reuses cached
        # visible-shelf cover status -> 0 extra /Newt/Covers/ opens/stats/reads AND
        # still draws C Missing's exact bottom cover note!
        (world / 'card-trace.txt').unlink(missing_ok=True)
        preview_driver.fresh(world)
        preview_driver.write_conf(world, {
            'card.trace': '/newt-sd/Newt/Covers/',
            'card.trace.calls': '1',
        })
        _, log_focus = rust_preview.run(binary, world, (CONFIRM, RIGHT, RIGHT))
        if screen_of(log_focus) != 6:
            return f'Books focus move failed (screen={screen_of(log_focus)})'
        rows_focus = trace_rows(world)
        if rows_focus != rows1:
            extra = rows_focus[len(rows1):]
            return f'Books focus moves issued extra /Newt/Covers/ I/O instead of reusing shelf status: {extra}'
        frame_c = parse_pbm((world / 'frame.pbm').read_bytes())
        note_c = note_strip(frame_c)
        if not any(note_c):
            return 'focus move to C Missing lost its bottom cover note when reusing shelf status'

        # (c) Safety: leaving Books (BACK) -> externally replacing A First.epub.nlc
        # with different art -> re-entering Books (CONFIRM) observes the new cover!
        art_a2 = make_nlc_art(books_dir / 'A First.epub', 0xd5)
        assert art_a2 != art_a
        (covers_dir / 'A First.epub.nlc').write_bytes(art_a2)
        preview_driver.fresh(world)
        preview_driver.write_conf(world, {'card.trace': ''})
        _, log2 = rust_preview.run(binary, world, (CONFIRM,))
        if screen_of(log2) != 6:
            return f'Books reopen after external cover replacement failed (screen={screen_of(log2)})'
        frame2 = parse_pbm((world / 'frame.pbm').read_bytes())
        rendered_bits2 = slot_box(frame2, 1)
        rendered_bytes2 = bytes(
            sum(rendered_bits2[i + b] << (7 - b) for b in range(8))
            for i in range(0, len(rendered_bits2), 8)
        )
        if rendered_bytes2 != art_a2[28:]:
            return 'externally replaced .nlc cover was not observed on Books revisit!'

        # (d) Safety: same-session SD card removal -> Home -> card return -> Books
        # invalidates shelf_covers, re-reads fresh cover files, renders exact art,
        # and then reuses shelf status across subsequent RIGHT, RIGHT focus moves.
        (world / 'card-trace.txt').unlink(missing_ok=True)
        preview_driver.fresh(world)
        preview_driver.write_conf(world, {
            'card.trace': '/newt-sd/Newt/Covers/',
            'card.trace.calls': '1',
            'card.remove.read': 'B Second.epub.nlc',
            'card.remove.after_press': '0',
            'card.return.press': '2',
        })
        _, log_re = rust_preview.run(binary, world, (CONFIRM, BACK, CONFIRM, RIGHT, RIGHT))
        if screen_of(log_re) != 6:
            return f'Books card-remove -> Home -> return -> Books failed (screen={screen_of(log_re)})'
        rows_re = trace_rows(world)
        if 'removed /newt-sd/Newt/Covers/B Second.epub.nlc' not in rows_re:
            return f'same-process card removal did not fire during Books open: {rows_re[:30]}'
        # Both Books visits open A First.epub.nlc once in PreparedCovers (with card-fstat)
        # and zero extra times during RIGHT, RIGHT focus moves after return.
        fstats_re = [r for r in rows_re if r == 'card-fstat /newt-sd/Newt/Covers/A First.epub.nlc']
        if len(fstats_re) != 2:
            return f'expected 2 fresh PreparedCovers opens across card remove/return, got {len(fstats_re)}'
        fstats_c = [r for r in rows_re if r == 'card-fstat /newt-sd/Newt/Covers/C Missing.epub.nlc']
        if len(fstats_c) != 1:
            return f'focus move after card return did not reuse shelf status for C Missing (fstats={len(fstats_c)})'
        frame_re = parse_pbm((world / 'frame.pbm').read_bytes())
        for expected_nlc, visual_slot in ((art_a2, 1), (art_b, 2)):
            bits = slot_box(frame_re, visual_slot)
            rendered = bytes(
                sum(bits[i + b] << (7 - b) for b in range(8))
                for i in range(0, len(bits), 8)
            )
            if rendered != expected_nlc[28:]:
                return f'cover pixels in slot {visual_slot} stale after same-process card remove/return!'

        # (e) Safety: same-process cover_generation transition across a focus-only paint!
        # Pace RIGHT at 200 ms (before the 2 s cover-idle delay) so B Second settles first,
        # then inject a second RIGHT during A First.epub cover generation (hitting
        # slots_for()==None + focus-only clear_slots() BEFORE A First.epub.nlc exists),
        # then let idle finish A First.epub.nlc (bumping cover_generation) and repaint.
        gen_world = Path(scratch) / 'gen_world'
        gen_world.mkdir()
        seed_world(seeder, gen_world, spec)
        gen_books = gen_world / 'card/Newt/Books'
        gen_covers = gen_world / 'card/Newt/Covers'
        gen_covers.mkdir(parents=True, exist_ok=True)
        (gen_covers / 'B Second.epub.nlc').write_bytes(make_nlc_art(gen_books / 'B Second.epub', 0x77))
        (gen_covers / 'C Missing.epub.nlc').write_bytes(make_nlc_bare(gen_books / 'C Missing.epub', b'CJDM'))
        (gen_covers / 'D Unsupported.epub.nlc').write_bytes(make_nlc_bare(gen_books / 'D Unsupported.epub', b'CJDU'))
        preview_driver.fresh(gen_world)
        preview_driver.write_conf(gen_world, {
            'card.trace': '/newt-sd/Newt/',
            'card.trace.time': '1',
            'script.press-after-paint-ms': '200',
            'card.back': 'A First.epub',
            'card.button': str(RIGHT),
        })
        _, log_gen = rust_preview.run(binary, gen_world, (CONFIRM, RIGHT, WAIT_MINUTE, LEFT))
        if screen_of(log_gen) != 6:
            return f'same-process cover generation transition failed (screen={screen_of(log_gen)})'
        rows_gen = trace_rows(gen_world)
        if not any('inject /newt-sd/Newt/Books/A First.epub' in r for r in rows_gen):
            return f'mid-generation RIGHT interrupt did not fire before A First.epub.nlc finished: {rows_gen[:30]}'
        generated_nlc = gen_covers / 'A First.epub.nlc'
        if not generated_nlc.is_file() or generated_nlc.stat().st_size != 28 + COVER_PIXELS:
            return 'idle cover producer did not generate A First.epub.nlc in same-process test'
        frame_gen = parse_pbm((gen_world / 'frame.pbm').read_bytes())
        gen_bits = slot_box(frame_gen, 1)
        gen_bytes = bytes(
            sum(gen_bits[i + b] << (7 - b) for b in range(8))
            for i in range(0, len(gen_bits), 8)
        )
        if gen_bytes != generated_nlc.read_bytes()[28:]:
            return 'same-process cover_generation bump did not repaint A First cover pixels!'


def check_cover_alloc_fallback_parity(no_buf_binary):
    """Prove that even when PreparedCovers buffer allocation returns None (OOM fallback),
    cover rendering still produces 100% bit-identical cover rasters."""
    with tempfile.TemporaryDirectory(prefix='newt-p2a-cover-oom-') as scratch:
        world = Path(scratch) / 'world'
        world.mkdir()
        seeder = seeder_for(no_buf_binary)
        spec = [
            ('A First', minimal_jpeg()),
            ('B Second', minimal_jpeg()),
        ]
        seed_world(seeder, world, spec)
        books_dir = world / 'card/Newt/Books'
        covers_dir = world / 'card/Newt/Covers'
        covers_dir.mkdir(parents=True, exist_ok=True)
        art_a = make_nlc_art(books_dir / 'A First.epub', 0x11)
        art_b = make_nlc_art(books_dir / 'B Second.epub', 0x77)
        (covers_dir / 'A First.epub.nlc').write_bytes(art_a)
        (covers_dir / 'B Second.epub.nlc').write_bytes(art_b)
        preview_driver.fresh(world)
        preview_driver.write_conf(world, {'card.trace': ''})
        _, log = rust_preview.run(no_buf_binary, world, (CONFIRM,))
        assert screen_of(log) == 6, f'OOM-fallback Books open failed (screen={screen_of(log)})'
        frame = parse_pbm((world / 'frame.pbm').read_bytes())
        for expected_nlc, visual_slot in ((art_a, 1), (art_b, 2)):
            bits = slot_box(frame, visual_slot)
            rendered = bytes(
                sum(bits[i + b] << (7 - b) for b in range(8))
                for i in range(0, len(bits), 8)
            )
            assert rendered == expected_nlc[28:], (
                f'OOM fallback (self.buf = None) diverged from exact .nlc raster in slot {visual_slot}'
            )


CASES = [
    (ntsm_single_read_and_invalidation, []),
    (tmp_readback_stat_reduction_and_tamper_refusal, []),
    (segmented_chapter_map_first_and_fallback, []),
    (chunked_cover_reads_parity_and_invalidation, []),
]


def require_control_failure(label, fn, mutant, expected_substring):
    err = fn(mutant)
    assert err is not None, f'control "{label}" unexpectedly passed'
    assert expected_substring in err, (
        f'control "{label}" failed with unrelated error:\n  got:      {err}\n  expected: {expected_substring}'
    )


def run_all_controls():
    # Control 1a: removing begin_cache_read/finish_cache_read around inspect_title_record
    # regresses .ntsm warm open above 2 card-stat calls.
    no_ntsm_scope = rust_preview.control([(
        'reader_image_metadata.rs',
        'let inspected = if pages.0.access().begin_cache_read(false, READ_ATTEMPTS) {\n'
        '                    let inspected = ReaderSemanticMetadata::inspect_title_record(&mut pages, &digest, title);\n'
        '                    if pages.0.access().finish_cache_read() { inspected } else { Err(Unreadable) }\n'
        '                } else {\n'
        '                    Err(Unreadable)\n'
        '                };',
        'let inspected = ReaderSemanticMetadata::inspect_title_record(&mut pages, &digest, title);',
    )], optimize=False)
    require_control_failure(
        'no-ntsm-scope', ntsm_single_read_and_invalidation, no_ntsm_scope,
        'card-stat calls (expected 1..2)',
    )

    # Control 1b: skipping finish_path_check fails to catch mid-read unlinked .ntsm.
    no_ntsm_recheck = rust_preview.control([], optimize=False, dependencies=[(
        'native-storage/src/port.rs',
        'self.finish_path_check() && fresh',
        'fresh',
    )])
    require_control_failure(
        'no-ntsm-recheck', ntsm_single_read_and_invalidation, no_ntsm_recheck,
        'mid-read unlinked .ntsm was wrongly trusted',
    )

    # Control 2a: removing deferred synced-write stat check regresses .tmp stats above 2.
    no_tmp_defer = rust_preview.control([], optimize=False, dependencies=[(
        'native-storage/src/port.rs',
        'if self.port.state.writing && (!self.port.state.synced || defer_synced_write) {',
        'if self.port.state.writing && !self.port.state.synced {',
    )])
    require_control_failure(
        'no-tmp-defer', tmp_readback_stat_reduction_and_tamper_refusal, no_tmp_defer,
        'card-stat calls on .tmp (expected 1..2)',
    )

    # Control 2b (MANDATORY): removing commit_with_scratch's final stable() check
    # lets an externally replaced .tmp promote to .fibp -> test MUST specifically catch promotion!
    no_commit_stat = rust_preview.control([], optimize=False, dependencies=[(
        'native-storage/src/port.rs',
        'if !self.port.state.writing || !self.port.state.synced || !self.stable(self.port.state.generation) {',
        'if !self.port.state.writing || !self.port.state.synced {',
    )])
    require_control_failure(
        'no-commit-stat', tmp_readback_stat_reduction_and_tamper_refusal, no_commit_stat,
        'tampered .tmp (replace) was WRONGLY promoted',
    )

    # Control 3: disabling map-first segmented probe wastes base .fibp opens -> test MUST catch it!
    no_map_first = rust_preview.control([], optimize=False, dependencies=[(
        'phased-reader/src/cache_show.rs',
        'selection.is_some_and(|s| s.entry.uncompressed_size >= SEGMENT_HINT_BYTES)',
        'false',
    ), (
        'phased-reader/src/cache_show.rs',
        '|| request.target >= SEGMENT_HINT_CHARS',
        '&& false',
    )])
    require_control_failure(
        'no-map-first', segmented_chapter_map_first_and_fallback, no_map_first,
        'segmented wake/reopen/turn wasted',
    )

    # Control 4a: forcing PreparedCovers allocation failure (self.buf = None) regresses
    # read count above 4/cover, while STILL producing 100% pixel-identical cover rasters!
    no_cover_buf = rust_preview.control([(
        'library_covers.rs',
        'self.buf = Bytes::try_new(PIXELS);',
        'self.buf = None;',
    )], optimize=False)
    check_cover_alloc_fallback_parity(no_cover_buf)
    require_control_failure(
        'no-cover-buf', chunked_cover_reads_parity_and_invalidation, no_cover_buf,
        'card-read calls (expected 1..4)',
    )

    # Control 4b: disabling shelf cover status cache regresses focus moves to extra SD I/O.
    no_shelf_cache = rust_preview.control([(
        'app_runtime/library.rs',
        'let cached_slots = shelf_covers.slots_for(view, mount_gen, &snapshot);',
        'let cached_slots = None;',
    )], optimize=False)
    require_control_failure(
        'no-shelf-cache', chunked_cover_reads_parity_and_invalidation, no_shelf_cache,
        'Books focus moves issued extra /Newt/Covers/ I/O',
    )


def main():
    global HEALTHY_BINARY
    args = [arg for arg in sys.argv[1:] if arg != '--negative-controls']
    force_controls = '--negative-controls' in sys.argv[1:]
    # Gate passes argv[1] = .build/newt-preview; always drive rust_preview.FIRMWARE.
    binary = rust_preview.FIRMWARE if (args and rust_preview.FIRMWARE.exists()) else rust_preview.build()
    HEALTHY_BINARY = binary
    check_cases(binary, CASES)
    if not (force_controls or negative_controls(__file__)):
        print(f'PASS: {len(CASES)} NEWT-391 P2a cases pass (controls not in this tier)')
        return
    run_all_controls()
    print(f'PASS: {len(CASES)} NEWT-391 P2a cases pass; each control fails with expected reason')


if __name__ == '__main__':
    main()
