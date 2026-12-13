#!/usr/bin/env python3
"""NEWT-391 Slice P2b (#152) tests & mandatory negative controls:
1. Strict 8.3 short filenames across Cache/{Pages,Meta,Imported,Index} (0 LFN files).
2. Hash-collision safety across .FBP (NTBE), .SHN (NTSH0002), and .RCP (NTRV0002):
   colliding 8.3 filenames with distinct 32-byte route keys NEVER return a false hit.
3. Power-cut / .RBK backup recovery & orphan .FTM/.PTM/.RTM cleanup.
4. External EPUB replacement / SD swap never hits stale 8.3 cache.
5. Previous-release (c36faeb4) LFN upgrade & bounded legacy sweep: keeps saved
   book/progress/settings intact, never mistakes legacy files for corrupt user data,
   and sweeps legacy LFN files in Pages/, Meta/, and Imported/ cleanly.
"""
import hashlib
import os
from pathlib import Path
import re
import shutil
import struct
import sys
import tempfile
import zlib

ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / 'tools'), str(ROOT / 'rust/host/preview'), str(ROOT / 'tests')]

import page_turn_fixtures  # noqa: E402
from gate_tier import negative_controls  # noqa: E402
from preview_reader_reimport_test import screen_of  # noqa: E402
from preview_reader_wake_support import (  # noqa: E402
    BACK, CONFIRM, POWER, RIGHT, SLEEP_IN_BOOK,
    check_cases, diag_fields, preview_driver, rust_preview,
)

WAIT_MINUTE = 7
SHORT_83 = {
    'Pages': re.compile(r'^[A-Z2-7]{8}\.(FBP|FBK|FTM)$'),
    'Index': re.compile(r'^[A-Z2-7]{8}\.(IDX|BAK|TMP|WRK)$'),
    'Meta': re.compile(r'^[A-Z2-7]{8}\.(NPE|PBK|PTM|NSM|SBK|STM|NCI|CBK|CTM)$'),
    'Imported': re.compile(r'^[A-Z2-7]{8}\.(RCP|RBK|RTM|SHN|HBK|HTM)$'),
}
PREPARE_BYTES = re.compile(r'^Reader io: bucket=0 [^\n]*bytes=(\d+)$', re.M)
LAYOUT_PAGES = re.compile(r'^Reader layout: pages=(\d+)', re.M)
HEALTHY_BINARY = None


def seeder_for(binary):
    return HEALTHY_BINARY or binary


def trace_rows(world: Path):
    path = world / 'card-trace.txt'
    return path.read_text().splitlines() if path.exists() else []


def seed_short_book(binary, directory: Path):
    options = preview_driver.parse([
        '--telemetry', 'sample', '--library-fixture', 'empty',
        '--reader-orientation', 'portrait', '--reader-progress-bar', 'on',
    ])
    preview_driver.world(binary, directory, options)
    book = directory / 'card/Newt/Books/book.epub'
    book.parent.mkdir(parents=True, exist_ok=True)
    book.write_bytes(page_turn_fixtures.build_book('s'))
    os.utime(book, (1780315200, 1780315200))
    _, log = rust_preview.run(binary, directory, (CONFIRM, CONFIRM, RIGHT, RIGHT, WAIT_MINUTE, BACK, POWER), 'power-on')
    assert 'Newt sleep request:' in log, log[-400:]
    return book


def rekey_ntbe_page(raw: bytes, new_route: bytes) -> bytes:
    """Re-sign an NTBE v9 page envelope with a colliding 32-byte route key."""
    assert len(raw) >= 64 and raw[-64:-60] == b'NTBE'
    payload_len = struct.unpack_from('<I', raw, len(raw) - 56)[0]
    block_bytes = struct.unpack_from('<I', raw, len(raw) - 52)[0]
    block_count = struct.unpack_from('<I', raw, len(raw) - 48)[0]
    assert len(raw) == payload_len + 4 * block_count + 64
    payload = raw[:payload_len]
    directory = bytearray()
    for blk in range(block_count):
        chunk = payload[blk * block_bytes:(blk + 1) * block_bytes]
        seed = zlib.crc32(new_route, 0)
        seed = zlib.crc32(struct.pack('<II', blk, len(chunk)), seed)
        blk_crc = zlib.crc32(chunk, seed) & 0xffffffff
        directory.extend(struct.pack('<I', blk_crc))
    dir_crc = zlib.crc32(directory) & 0xffffffff
    pay_crc = zlib.crc32(payload) & 0xffffffff
    manifest = bytearray(raw[-64:])
    struct.pack_into('<II', manifest, 20, dir_crc, pay_crc)
    manifest[28:60] = new_route
    man_crc = zlib.crc32(manifest[:60]) & 0xffffffff
    struct.pack_into('<I', manifest, 60, man_crc)
    return bytes(payload) + bytes(directory) + bytes(manifest)


def pure_83_names_across_all_cache_dirs(binary):
    """1. Every file created in Cache/{Pages,Meta,Imported,Index} is a strict
    12-byte uppercase 8.3 short name (0 LFN files)."""
    with tempfile.TemporaryDirectory(prefix='newt-p2b-names-') as scratch:
        world = Path(scratch) / 'world'
        world.mkdir()
        seed_short_book(binary, world)
        cache = world / 'card/Newt/Cache'
        for folder, pattern in SHORT_83.items():
            d = cache / folder
            files = sorted(p.name for p in d.iterdir()) if d.is_dir() else []
            if not files:
                return f'Cache/{folder} produced no files'
            bad = [name for name in files if not pattern.match(name)]
            if bad:
                return f'Cache/{folder} contained non-8.3 or unexpected names: {bad}'
        # Also verify every required family is present on disk.
        required = {
            'Pages': '.FBP',
            'Index': '.IDX',
            'Meta': ('.NPE', '.NSM', '.NCI'),
            'Imported': ('.RCP', '.SHN'),
        }
        for folder, exts in required.items():
            names = [p.name for p in (cache / folder).iterdir()]
            for ext in (exts if isinstance(exts, tuple) else (exts,)):
                if not any(n.endswith(ext) for n in names):
                    return f'Cache/{folder} missing expected {ext} record (found {names})'


def hash_collision_refuses_false_hits(binary):
    """2. Colliding 8.3 filenames with distinct 32-byte route keys MUST NEVER
    return a false hit across .SHN (NTSH0002), .RCP (NTRV0002), and .FBP (NTBE)."""
    with tempfile.TemporaryDirectory(prefix='newt-p2b-collision-') as scratch:
        seed = Path(scratch) / 'seed'
        seed.mkdir()
        seeder = seeder_for(binary)
        seed_short_book(seeder, seed)
        # Keep resume picture out so page open proves .FBP verification directly.
        for pic in (seed / 'card/Newt/Cache').glob('*.pic'):
            pic.unlink()

        # (a) .SHN (NTSH0002) route-key collision: flip byte 31 of route_key (offset 95)
        # and recompute CRC32. Same 8.3 filename, same size/mtime/digest, valid CRC,
        # different route_key -> MUST reject .SHN and hash the EPUB!
        shn_world = Path(scratch) / 'shn'
        shutil.copytree(seed, shn_world)
        shn, = (shn_world / 'card/Newt/Cache/Imported').glob('*.SHN')
        raw = bytearray(shn.read_bytes())
        if len(raw) != 104 or raw[:8] != b'NTSH0002':
            return f'expected 104-byte NTSH0002, got len={len(raw)} magic={raw[:8]!r}'
        raw[95] ^= 1
        struct.pack_into('<I', raw, 96, zlib.crc32(raw[:96]) & 0xffffffff)
        shn.write_bytes(raw)
        preview_driver.fresh(shn_world)
        (shn_world / 'retained.bin').unlink(missing_ok=True)
        preview_driver.write_conf(shn_world, {'telemetry': 'sample'})
        _, log_shn = rust_preview.run(binary, shn_world, (BACK,), 'power-on')
        if screen_of(log_shn) != 4 or diag_fields(log_shn).get('reader_open') != '1':
            return f'colliding .SHN broke reader open ({diag_fields(log_shn)})'
        hashed = [int(x) for x in PREPARE_BYTES.findall(log_shn)]
        if not hashed or max(hashed) == 0:
            return f'colliding .SHN route_key falsely bypassed whole-source hash: bytes={hashed}'

        # (b) .RCP (NTRV0002) route-key collision: flip byte 31 of route_key (offset 115)
        # and recompute trailing SHA-256. Same 8.3 filename, valid SHA-256, matching
        # book size/digest, different route_key -> MUST reject .RCP and reimport (.RTM)!
        rcp_world = Path(scratch) / 'rcp'
        shutil.copytree(seed, rcp_world)
        rcp, = (rcp_world / 'card/Newt/Cache/Imported').glob('*.RCP')
        raw = bytearray(rcp.read_bytes())
        if raw[:8] != b'NTRV0002' or len(raw) < 192:
            return f'expected NTRV0002 receipt, got len={len(raw)} magic={raw[:8]!r}'
        raw[115] ^= 1
        raw[-32:] = hashlib.sha256(raw[:-32]).digest()
        rcp.write_bytes(raw)
        preview_driver.fresh(rcp_world)
        (rcp_world / 'retained.bin').unlink(missing_ok=True)
        preview_driver.write_conf(rcp_world, {'telemetry': 'sample', 'card.trace': '/newt-sd/Newt/Cache/Imported'})
        _, log_rcp = rust_preview.run(binary, rcp_world, (BACK,), 'power-on')
        if screen_of(log_rcp) != 4 or diag_fields(log_rcp).get('reader_open') != '1':
            return f'colliding .RCP broke reader open ({diag_fields(log_rcp)})'
        rows = trace_rows(rcp_world)
        if not any(r.startswith('open ') and r.endswith('.RTM') for r in rows):
            return f'colliding .RCP route_key falsely accepted without reimport: {rows}'

        # (c) .FBP (NTBE) route-key collision: re-sign EVERY .FBP with route[31] ^= 1
        # (valid NTBE v9 manifest + valid block CRCs for the colliding route).
        # Healthy firmware MUST refuse the colliding .FBP and lay out live (pages > 0)!
        fbp_world = Path(scratch) / 'fbp'
        shutil.copytree(seed, fbp_world)
        fbps = sorted((fbp_world / 'card/Newt/Cache/Pages').glob('*.FBP'))
        if not fbps:
            return 'seed produced no .FBP files'
        for fbp in fbps:
            raw = fbp.read_bytes()
            route = bytearray(raw[-36:-4])
            route[31] ^= 1
            fbp.write_bytes(rekey_ntbe_page(raw, bytes(route)))
        preview_driver.fresh(fbp_world)
        (fbp_world / 'retained.bin').unlink(missing_ok=True)
        preview_driver.write_conf(fbp_world, {'telemetry': 'sample'})
        _, log_fbp = rust_preview.run(binary, fbp_world, (BACK,), 'power-on')
        if screen_of(log_fbp) != 4 or diag_fields(log_fbp).get('reader_open') != '1':
            return f'colliding .FBP broke reader open ({diag_fields(log_fbp)})'
        layouts = [int(x) for x in LAYOUT_PAGES.findall(log_fbp)]
        if not layouts or max(layouts) == 0:
            return f'colliding .FBP route_key falsely hit page cache (0 live layout pages): {layouts}'


def power_cut_backup_recovery_and_orphan_cleanup(binary):
    """3. Interrupted rename leaves .RBK recoverable without full re-hash, and
    orphan .FTM/.PTM/.RTM temporaries are swept cleanly."""
    with tempfile.TemporaryDirectory(prefix='newt-p2b-powercut-') as scratch:
        world = Path(scratch) / 'world'
        world.mkdir()
        seeder = seeder_for(binary)
        seed_short_book(seeder, world)
        cache = world / 'card/Newt/Cache'

        # Simulate interrupted rename on .RCP -> .RBK + leave orphan 8.3 temporaries
        # (pre-sentinel card, e.g. interrupted before initial sweep completion).
        (cache / 'SHORT83.OK').unlink(missing_ok=True)
        rcp, = (cache / 'Imported').glob('*.RCP')
        rbk = rcp.with_suffix('.RBK')
        rcp.rename(rbk)
        orphan_ftm = cache / 'Pages/AAAAAAAA.FTM'
        orphan_ptm = cache / 'Meta/AAAAAAAA.PTM'
        orphan_rtm = cache / 'Imported/AAAAAAAA.RTM'
        for orphan in (orphan_ftm, orphan_ptm, orphan_rtm):
            orphan.write_bytes(b'partial-temp-before-power-cut')
        # Also remove one .FBP so foreground/producer census runs in Pages/.
        for fbp in sorted((cache / 'Pages').glob('*.FBP'))[:1]:
            fbp.unlink()

        preview_driver.fresh(world)
        (world / 'retained.bin').unlink(missing_ok=True)
        preview_driver.write_conf(world, {'telemetry': 'sample', 'card.trace': '/newt-sd/Newt/Cache/Imported'})
        _, log = rust_preview.run(binary, world, (BACK, WAIT_MINUTE), 'power-on')
        if screen_of(log) != 4 or diag_fields(log).get('reader_open') != '1':
            return f'power-cut backup recovery failed to open book ({diag_fields(log)})'
        hashed = [int(x) for x in PREPARE_BYTES.findall(log)]
        if any(x > 0 for x in hashed):
            return f'.RBK backup did not recover cleanly (re-hashed {hashed} bytes)'
        if orphan_ftm.exists():
            return 'Pages/ census did not clean orphan .FTM'
        if orphan_ptm.exists():
            return 'Meta/ idle sweep did not clean orphan .PTM'
        if orphan_rtm.exists():
            return 'Imported/ idle sweep did not clean orphan .RTM'
        if not rbk.exists():
            return 'idle sweep wrongly deleted live .RBK backup'

        # Post-sentinel: even with SHORT83.OK present (no idle walk), a
        # deterministic .PTM left by a power-cut on an active record is
        # self-reclaimed when that record is rewritten (never accumulates).
        if not (cache / 'SHORT83.OK').is_file():
            return 'idle sweep did not persist SHORT83.OK after cleaning orphans'
        npe, = (cache / 'Meta').glob('*.NPE')
        ptm = npe.with_suffix('.PTM')
        npe.unlink()
        ptm.write_bytes(b'interrupted-progress-estimate')
        preview_driver.fresh(world)
        (world / 'retained.bin').unlink(missing_ok=True)
        _, log2 = rust_preview.run(binary, world, (BACK, RIGHT, BACK), 'power-on')
        if screen_of(log2) != 0:
            return f'post-sentinel .PTM self-reclamation run failed to return Home (screen={screen_of(log2)})'
        if ptm.exists():
            return 'deterministic .PTM temp was not self-reclaimed on rebuild'
        if not npe.is_file():
            return 'rebuilt .NPE canonical record missing after .PTM self-reclamation'


def external_epub_replacement_invalidates_83_cache(binary):
    """4. Externally replacing an EPUB at the same path (same size + different
    mtime, AND same size + identical mtime with live .FBP/.SHN/.RCP) NEVER hits
    stale 8.3 cache and renders the replacement book's actual frame."""
    with tempfile.TemporaryDirectory(prefix='newt-p2b-replace-') as scratch:
        seed = Path(scratch) / 'seed'
        seed.mkdir()
        seeder = seeder_for(binary)
        book = seed_short_book(seeder, seed)
        # Capture reference reading frame for original book.
        ref_world = Path(scratch) / 'ref'
        shutil.copytree(seed, ref_world)
        preview_driver.fresh(ref_world)
        (ref_world / 'retained.bin').unlink(missing_ok=True)
        ref_frames, _ = rust_preview.run(seeder, ref_world, (BACK,), 'power-on')
        original_frame = ref_frames[-1]

        # Build a distinct replacement EPUB with different text padded via ZIP
        # comment to the EXACT same byte size, so size alone cannot detect it.
        orig_len = book.stat().st_size
        ch0 = page_turn_fixtures._chapter_xhtml('Replacement Chapter One', 0, 10, seed=777)
        ch1 = page_turn_fixtures._chapter_xhtml('Replacement Chapter Two', 1, 10, seed=778)
        replacement = page_turn_fixtures._build_epub('replaced-id', 'Replaced Book', [
            ('c0.xhtml', 'Replacement Chapter One', ch0),
            ('c1.xhtml', 'Replacement Chapter Two', ch1),
        ])
        assert replacement[-22:-18] == b'PK\x05\x06' and replacement[-2:] == b'\0\0'
        pad = orig_len - len(replacement)
        assert pad >= 0, f'replacement ({len(replacement)}) larger than original ({orig_len})'
        if pad > 0:
            replacement = replacement[:-2] + pad.to_bytes(2, 'little') + b' ' * pad

        # Capture clean ground-truth frame for the replacement book (fresh card, no stale cache).
        clean_rep = Path(scratch) / 'clean-rep'
        clean_rep.mkdir()
        options = preview_driver.parse([
            '--telemetry', 'sample', '--library-fixture', 'empty',
            '--reader-orientation', 'portrait', '--reader-progress-bar', 'on',
        ])
        preview_driver.world(seeder, clean_rep, options)
        clean_book = clean_rep / 'card/Newt/Books/book.epub'
        clean_book.parent.mkdir(parents=True, exist_ok=True)
        clean_book.write_bytes(replacement)
        os.utime(clean_book, (1780315200, 1780315200))
        clean_frames, clean_log = rust_preview.run(seeder, clean_rep, (CONFIRM, CONFIRM), 'power-on')
        if screen_of(clean_log) != 4 or diag_fields(clean_log).get('reader_open') != '1':
            return f'clean replacement reference failed to open ({diag_fields(clean_log)})'
        expected_replacement_frame = clean_frames[-1]
        assert expected_replacement_frame != original_frame

        # (a) Same byte size, different mtime: .SHN mismatch forces immediate full re-hash on open.
        rep_world = Path(scratch) / 'replaced-mtime'
        shutil.copytree(seed, rep_world)
        rep_book = rep_world / 'card/Newt/Books/book.epub'
        rep_book.write_bytes(replacement)
        os.utime(rep_book, (1780315999, 1780315999))
        preview_driver.fresh(rep_world)
        (rep_world / 'retained.bin').unlink(missing_ok=True)
        preview_driver.write_conf(rep_world, {'telemetry': 'sample'})
        frames, log = rust_preview.run(binary, rep_world, (BACK,), 'power-on')
        hashed = [int(x) for x in PREPARE_BYTES.findall(log)]
        if not hashed or hashed[0] < len(replacement):
            return f'replaced EPUB bypassed full re-hash (hashed={hashed}, expected>={len(replacement)})'
        if screen_of(log) != 4 or diag_fields(log).get('reader_open') != '1':
            return f'replaced EPUB failed to open ({diag_fields(log)})'
        if frames[-1] == original_frame:
            return 'replaced EPUB rendered stale cached frame from original book'
        if frames[-1] != expected_replacement_frame:
            return 'replaced EPUB did not render the replacement book frame'

        # (b) Same byte size AND exact same mtime (1780315200) with live .FBP/.SHN/.RCP:
        # .RCP SHA-256 block verification MUST immediately detect the stale bytes
        # (Status::Stale / reader_open=0) and refuse any stale .FBP cache hit.
        same_world = Path(scratch) / 'replaced-same-mtime'
        shutil.copytree(seed, same_world)
        same_book = same_world / 'card/Newt/Books/book.epub'
        same_book.write_bytes(replacement)
        os.utime(same_book, (1780315200, 1780315200))
        preview_driver.fresh(same_world)
        (same_world / 'retained.bin').unlink(missing_ok=True)
        preview_driver.write_conf(same_world, {'telemetry': 'sample', 'script.final-settle-ms': 500})
        same_frames, same_log = rust_preview.run(binary, same_world, (BACK,), 'power-on')
        same_diag = diag_fields(same_log)
        if same_diag.get('reader_open') != '0' or 'reader_status=10' not in same_log:
            return f'same-mtime replaced EPUB was not rejected as stale ({same_diag})'
        if same_frames[-1] == original_frame:
            return 'same-mtime replaced EPUB rendered stale cached frame from original book'


def previous_release_lfn_upgrade_and_cleanup(binary):
    """5. Previous-release (c36faeb4) card with legacy long-named files across
    Pages/, Meta/, and Imported/ plus saved progress & NVS settings opens Home
    and Reader cleanly, preserves progress & settings, and sweeps legacy LFN
    files cleanly without touching live 8.3 records or unknown files."""
    with tempfile.TemporaryDirectory(prefix='newt-p2b-upgrade-') as scratch:
        world = Path(scratch) / 'upgrade'
        world.mkdir()
        seeder = seeder_for(binary)
        seed_short_book(seeder, world)
        cache = world / 'card/Newt/Cache'
        state_dir = world / 'card/Newt/State'

        # Record durable reading progress & NVS settings BEFORE upgrade.
        progress_file, = state_dir.glob('nb*.nrs')
        saved_progress = progress_file.read_bytes()
        nvs_dir = world / 'nvs/newt_prefs'
        saved_prefs = {p.name: p.read_bytes() for p in nvs_dir.iterdir()} if nvs_dir.is_dir() else {}

        # Reference exact reading position before replacing cache with legacy LFN files.
        probe = Path(scratch) / 'probe'
        shutil.copytree(world, probe)
        preview_driver.fresh(probe)
        (probe / 'retained.bin').unlink(missing_ok=True)
        preview_driver.write_conf(probe, {'telemetry': 'sample'})
        _, probe_log = rust_preview.run(seeder, probe, (BACK,), 'power-on')
        expected_spine = diag_fields(probe_log)['actual_spine']
        expected_char = diag_fields(probe_log)['actual_character']

        # Replace cache contents with c36faeb4-format long-named files in all 3 dirs
        # (>8 in Meta/ and Imported/ to prove multi-pass bounded sweep) plus unknown files.
        (cache / 'SHORT83.OK').unlink(missing_ok=True)
        for sub in ('Pages', 'Meta', 'Imported'):
            for p in (cache / sub).iterdir():
                p.unlink()
        (cache / 'home.nhp').unlink(missing_ok=True)
        for i in range(6):
            (cache / 'Pages' / f'{i:064x}-{i + 1:064x}.fibp').write_bytes(b'legacy-fibp' * 32)
        for i in range(10):
            (cache / 'Meta' / f'{i:064x}-pe-{i:064x}.ntpe').write_bytes(b'legacy-ntpe')
        (cache / 'Meta' / f'{"a" * 64}-sm-{"b" * 64}-{"c" * 40}-00000002.ntsm').write_bytes(b'legacy-ntsm')
        # Real c36faeb4 base32hex .ntci digest (non-hex g-v chars, ending in 'g').
        (cache / 'Meta' / f'{"a" * 64}-c0-{"ghijklmnopqrstuv" * 3}vvvg.ntci').write_bytes(b'legacy-ntci')
        for i in range(10):
            (cache / 'Imported' / f'{i:064x}.receipt').write_bytes(b'legacy-rcp')
        (cache / 'Imported' / f'{"d" * 64}.source-hints').write_bytes(b'legacy-shn')
        keep_meta = cache / 'Meta/user-note.txt'
        keep_imp = cache / 'Imported/keep.txt'
        keep_meta.write_bytes(b'keep-meta')
        keep_imp.write_bytes(b'keep-imp')

        # Boot 1: Cold boot to Home -> open Reader -> idle passes sweep legacy files.
        preview_driver.fresh(world)
        (world / 'retained.bin').unlink(missing_ok=True)
        preview_driver.write_conf(world, {'telemetry': 'sample'})
        _, log1 = rust_preview.run(binary, world, (BACK, WAIT_MINUTE, WAIT_MINUTE, WAIT_MINUTE), 'power-on')
        if screen_of(log1) != 4 or diag_fields(log1).get('reader_open') != '1':
            return f'legacy LFN card failed to open Reader cleanly ({diag_fields(log1)})'
        got_diag = diag_fields(log1)
        if got_diag.get('actual_spine') != expected_spine or got_diag.get('actual_character') != expected_char:
            return f'legacy LFN upgrade lost position: got {got_diag}, expected ({expected_spine}, {expected_char})'
        if 'storage-warning=1' in log1:
            return 'legacy LFN files triggered a false storage warning'
        if progress_file.read_bytes() != saved_progress:
            return 'legacy LFN upgrade unexpectedly mutated saved reading progress'
        after_prefs = {p.name: p.read_bytes() for p in nvs_dir.iterdir()} if nvs_dir.is_dir() else {}
        if after_prefs != saved_prefs:
            return 'legacy LFN upgrade unexpectedly mutated NVS settings'

        # Verify legacy LFN files were swept in Pages/, Meta/, and Imported/.
        rem_pages = list((cache / 'Pages').glob('*.fibp'))
        rem_meta = [p.name for p in (cache / 'Meta').iterdir() if p.suffix in ('.ntpe', '.ntsm', '.ntci')]
        rem_imp = [p.name for p in (cache / 'Imported').iterdir() if p.suffix in ('.receipt', '.source-hints')]
        if rem_pages:
            return f'Pages/ census left {len(rem_pages)} legacy .fibp file(s) unswept'
        if rem_meta:
            return f'Meta/ idle sweep left {len(rem_meta)} legacy file(s) unswept: {rem_meta[:3]}'
        if rem_imp:
            return f'Imported/ idle sweep left {len(rem_imp)} legacy file(s) unswept: {rem_imp[:3]}'
        if not keep_meta.exists() or not keep_imp.exists():
            return 'legacy idle sweep deleted unknown non-cache file'
        if not list((cache / 'Pages').glob('*.FBP')) or not list((cache / 'Imported').glob('*.RCP')):
            return 'upgraded card did not publish new 8.3 cache files'
        if not (cache / 'SHORT83.OK').is_file():
            return 'completed legacy sweep did not persist Cache/SHORT83.OK sentinel'


CASES = [
    (pure_83_names_across_all_cache_dirs, []),
    (hash_collision_refuses_false_hits, []),
    (power_cut_backup_recovery_and_orphan_cleanup, []),
    (external_epub_replacement_invalidates_83_cache, []),
    (previous_release_lfn_upgrade_and_cleanup, []),
]


def require_control_failure(label, fn, mutant, expected_substring):
    err = fn(mutant)
    assert err is not None, f'control "{label}" unexpectedly passed'
    assert expected_substring in err, (
        f'control "{label}" failed with unrelated error:\n  got:      {err}\n  expected: {expected_substring}'
    )


def run_all_controls():
    with rust_preview.dependency_control_batch() as build:
        # Control 1a (Hash-collision): breaking NTSH0002 route_key check lets colliding .SHN skip hash.
        no_shn_route = build([], optimize=False, dependencies=[(
            'core/src/reader_source_hints.rs',
            'wire[64..96] != expected_route[..] ||',
            'false ||',
        )])
        require_control_failure(
            'collision-shn-route', hash_collision_refuses_false_hits, no_shn_route,
            'colliding .SHN route_key falsely bypassed whole-source hash',
        )

        # Control 1b (Hash-collision): breaking NTRV0002 route_key check lets colliding .RCP hit.
        no_rcp_route = build([], optimize=False, dependencies=[(
            'phased-reader/src/imported_revision.rs',
            '&& header[84..116] == expected_route[..]',
            '&& true',
        )])
        require_control_failure(
            'collision-rcp-route', hash_collision_refuses_false_hits, no_rcp_route,
            'colliding .RCP route_key falsely accepted without reimport',
        )

        # Control 1c (Hash-collision): trusting NTBE manifest's route instead of caller's expected route
        # lets a colliding .FBP falsely hit the page cache!
        no_fbp_route = build([], optimize=False, dependencies=[(
            'core/src/page_envelope.rs',
            '|| &input[28..60] != route',
            '',
        ), (
            'core/src/page_envelope.rs',
            'let valid = block_crc(&self.query.route, block, &self.window[..length as usize])\n'
            '                    == get32(self.directory, 4 * block as usize);',
            'let valid = true;',
        )])
        require_control_failure(
            'collision-fbp-route', hash_collision_refuses_false_hits, no_fbp_route,
            'colliding .FBP route_key falsely hit page cache',
        )

        # Control 2 (Power-cut / orphan cleanup): disabling .RBK backup fallback forces full re-hash.
        no_backup_open = build([], optimize=False, dependencies=[(
            'native-storage/src/port.rs',
            'if opened == Err(Error::Missing) && self.canonical().len() < PATH_BYTES {',
            'if false && opened == Err(Error::Missing) && self.canonical().len() < PATH_BYTES {',
        )])
        require_control_failure(
            'powercut-no-rbk', power_cut_backup_recovery_and_orphan_cleanup, no_backup_open,
            '.RBK backup did not recover cleanly',
        )

        # Control 3 (External EPUB replacement): ignoring source-hint size/mtime mismatch hits stale cache.
        no_hint_verify = build([(
            'reader_image_hints.rs',
            'record.inspect(digest) == Ok(current)',
            'record.inspect(digest).is_ok()',
        )], optimize=False)
        require_control_failure(
            'replace-skip-hints', external_epub_replacement_invalidates_83_cache, no_hint_verify,
            'replaced EPUB bypassed full re-hash',
        )

        # Control 4a (Legacy LFN eviction - Pages/): disabling obsolete_page leaves legacy .fibp wedged.
        no_pages_legacy = build([], optimize=False, dependencies=[(
            'native-storage/src/page_entry_census.rs',
            'let obsolete_page=self.request.policy.kind==NameKind::Page\n'
            '            && raw.legacy && raw.kind!=NameKind::Unknown;',
            'let obsolete_page=false;',
        )])
        require_control_failure(
            'legacy-pages-wedged', previous_release_lfn_upgrade_and_cleanup, no_pages_legacy,
            'Pages/ census left',
        )

        # Control 4b (Legacy LFN eviction - Meta/Imported): disabling sweep_legacy_folder leaves Meta/ wedged.
        no_meta_sweep = build([], optimize=False, dependencies=[(
            'native-storage/src/page_entry_census.rs',
            'belongs && (parsed.legacy || parsed.form == Form::Temporary)',
            'false',
        )])
        require_control_failure(
            'legacy-meta-wedged', previous_release_lfn_upgrade_and_cleanup, no_meta_sweep,
            'Meta/ idle sweep left',
        )
    print('PASS: all 7 P2b negative controls failed with expected diagnostics')


def main():
    global HEALTHY_BINARY
    binary = rust_preview.FIRMWARE if len(sys.argv) == 2 else rust_preview.build()
    HEALTHY_BINARY = binary
    check_cases(binary, CASES)
    print('PASS: NEWT-391 Slice P2b 8.3 short names, collision safety, power-cut recovery, EPUB replacement & legacy LFN sweep')
    if negative_controls(__file__):
        run_all_controls()


if __name__ == '__main__':
    main()
