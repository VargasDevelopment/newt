#!/usr/bin/env python3
"""Host preview tests and negative control for #237 (whole-chapter cached anchor replay)."""
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / 'tools'), str(ROOT / 'rust/host/preview')]
import page_turn_fixtures  # noqa: E402
import preview_driver  # noqa: E402
import rust_preview  # noqa: E402
from gate_tier import negative_controls  # noqa: E402
from preview_driver import BACK, CONFIRM, LEFT, QUEUED, RIGHT, WAIT_MINUTE  # noqa: E402

ACTION = re.compile(r'^Reader action: schema=\d+ total=\d+ residual=\d+ flags=\d+ '
                    r'actions=(\d+) route=(\d+) miss=(\d+)$')
START = re.compile(r'^PC start: at=\d+ from=(\d+) next=(\d+)$')
FINISH = re.compile(r'^PC finish: at=\d+ status=(\d+) interrupted=(\d+)$')
DIAG_FIELD = re.compile(r'(actual_spine|actual_character|reader_open|reader_status)=(\d+)')


def parse_pbm(pbm: bytes):
    magic, size, pixels = pbm.split(b'\n', 2)
    assert magic == b'P4', f'unexpected pbm magic {magic!r}'
    w, h = map(int, size.split())
    assert (w, h) == (528, 792), f'unexpected frame size {(w, h)}'
    return (w + 7) // 8, pixels


def footer_band(pbm: bytes) -> bytes:
    """Center chapter-label region of the portrait footer (x=104..344, y=754..786)."""
    stride, pixels = parse_pbm(pbm)
    band = b''.join(pixels[y * stride + 13:y * stride + 43] for y in range(754, 786))
    assert any(band), 'footer chapter band unexpectedly blank'
    return band


def full_footer(pbm: bytes) -> bytes:
    stride, pixels = parse_pbm(pbm)
    return pixels[748 * stride:792 * stride]


def menu_body(pbm: bytes) -> bytes:
    """Contents menu rows excluding top battery/status header (y=120..700)."""
    stride, pixels = parse_pbm(pbm)
    return pixels[120 * stride:700 * stride]


def parse_log(log: str):
    acts = [tuple(map(int, m.groups())) for line in log.splitlines() if (m := ACTION.match(line))]
    builds = [(int(m.group(1)), int(m.group(2))) for line in log.splitlines() if (m := START.match(line))]
    sealed = [(int(m.group(1)), int(m.group(2))) for line in log.splitlines() if (m := FINISH.match(line))]
    diag = dict(DIAG_FIELD.findall(log.split(' DIAG ')[-1])) if ' DIAG ' in log else {}
    return acts, builds, sealed, diag


def chapter_xhtml(title: str, chapter_idx: int, paragraphs: int, *,
                  h1_id: str | None = None, extra_anchors: dict[int, str] | None = None) -> bytes:
    h1_attr = f' id="{h1_id}"' if h1_id else ''
    chunks = [
        '<?xml version="1.0" encoding="UTF-8"?>\n'
        '<html xmlns="http://www.w3.org/1999/xhtml" lang="en">'
        f'<head><title>{title}</title></head><body>\n'
        f'<h1{h1_attr}>{title}</h1>\n'
    ]
    for i in range(paragraphs):
        base = (19 * 131 + chapter_idx * 37 + i * 17) % len(page_turn_fixtures.SENTENCES)
        text = ' '.join(page_turn_fixtures.SENTENCES[(base + k) % len(page_turn_fixtures.SENTENCES)] for k in range(3))
        if extra_anchors and i in extra_anchors:
            chunks.append(f'<p id="{extra_anchors[i]}">{text}</p>\n')
        else:
            chunks.append(f'<p>{text}</p>\n')
    chunks.append('</body></html>\n')
    return ''.join(chunks).encode('utf-8')


def run_card(binary: Path, work_dir: Path, card_src: Path, keys, *, live_only: bool = False):
    telem = 'unknown' if live_only else 'sample'
    preview_driver.world(binary, work_dir, preview_driver.parse(
        ['--telemetry', telem, '--library-fixture', 'empty']))
    shutil.rmtree(work_dir / 'card')
    shutil.copytree(card_src, work_dir / 'card')
    if live_only:
        pdir = work_dir / 'card/Newt/Cache/Pages'
        if pdir.exists():
            shutil.rmtree(pdir)
            pdir.mkdir(parents=True, exist_ok=True)
    (work_dir / 'retained.bin').unlink(missing_ok=True)
    (work_dir / 'card/Newt/Cache/resume.pic').unlink(missing_ok=True)
    preview_driver.fresh(work_dir)
    _, log = rust_preview.run(binary, work_dir, keys, 'power-on')
    pbm = (work_dir / 'frame.pbm').read_bytes()
    return pbm, *parse_log(log)


def seed_book(binary: Path, work_dir: Path, epub_bytes: bytes, seed_keys):
    shutil.rmtree(work_dir / 'card', ignore_errors=True)
    (work_dir / 'retained.bin').unlink(missing_ok=True)
    preview_driver.world(binary, work_dir, preview_driver.parse(
        ['--telemetry', 'sample', '--library-fixture', 'empty']))
    books = work_dir / 'card/Newt/Books'
    books.mkdir(parents=True, exist_ok=True)
    (books / 'book.epub').write_bytes(epub_bytes)
    preview_driver.fresh(work_dir)
    _, log = rust_preview.run(binary, work_dir, seed_keys, 'power-on')
    seed_dir = work_dir / 'seed-card'
    if seed_dir.exists():
        shutil.rmtree(seed_dir)
    shutil.copytree(work_dir / 'card', seed_dir)
    return seed_dir, parse_log(log)


def check_cases_a_through_e_and_a1(binary: Path) -> str | None:
    """Cases (a)-(e) plus A1 (crowded Pages/ eviction after Contents) on one generated EPUB."""
    c0 = chapter_xhtml('Alpha Dawn', 0, 5)
    c1 = chapter_xhtml('Beta Creek', 1, 25, h1_id='ch2')
    c2 = chapter_xhtml('Gamma Ridge', 2, 16, h1_id='part1', extra_anchors={10: 'part2'})
    c3 = chapter_xhtml('Delta Cove', 3, 6, h1_id='ch4')
    epub = page_turn_fixtures._build_epub(
        'chapter-label-ae', 'Fragment Anchor Book',
        [('c00.xhtml', 'Alpha Dawn', c0), ('c01.xhtml', 'Beta Creek', c1),
         ('c02.xhtml', 'Gamma Ridge', c2), ('c03.xhtml', 'Delta Cove', c3)],
        toc_entries=[
            ('c00.xhtml', 'Alpha Dawn'),
            ('c01.xhtml#ch2', 'Beta Creek'),
            ('c02.xhtml#part1', 'Part One'),
            ('c02.xhtml#part2', 'Part Two'),
            ('c03.xhtml#ch4', 'Delta Cove'),
        ],
    )
    jump_row = lambda r: (CONFIRM, RIGHT, CONFIRM, *[LEFT] * 10, *[RIGHT] * r, CONFIRM)
    with tempfile.TemporaryDirectory(prefix='newt-cl-ae-') as tmp:
        d = Path(tmp)
        # Seed ch0, ch1, ch2 cached; leave position at ch0 p0 (BACK Home).
        seed, _ = seed_book(
            binary, d, epub,
            (CONFIRM, CONFIRM, WAIT_MINUTE, *jump_row(2), WAIT_MINUTE, *jump_row(0), BACK),
        )
        # Reference live frames for ch1 p0 ("Beta Creek") and Contents opened on ch1 p0
        p_live_c1, a_l1, _, _, d_l1 = run_card(binary, d, seed, (BACK, *jump_row(1), LEFT, RIGHT), live_only=True)
        if d_l1.get('actual_spine') != '1' or a_l1[-1][1] not in (4, 5):
            return f'live reference did not lay out spine 1: diag={d_l1} route={a_l1[-1]}'
        pm_live_c1, _, _, _, _ = run_card(
            binary, d, seed, (BACK, *jump_row(1), LEFT, RIGHT, CONFIRM, RIGHT, CONFIRM), live_only=True)

        # (a) Jump -> LEFT -> RIGHT (cached hit!) -> footer must match live layout; Contents must match live layout!
        p_a, a_a, _, _, d_a = run_card(binary, d, seed, (BACK, *jump_row(1), LEFT, RIGHT), live_only=False)
        if a_a[-1][1] != 3 or d_a.get('actual_spine') != '1':
            return f'case (a) did not hit cache on spine 1: route={a_a[-1]} diag={d_a}'
        if footer_band(p_a) != footer_band(p_live_c1):
            return 'cached-turn label assertion failed in case (a): cached footer differs from live layout'
        pm_a, _, _, _, _ = run_card(
            binary, d, seed, (BACK, *jump_row(1), LEFT, RIGHT, CONFIRM, RIGHT, CONFIRM), live_only=False)
        if menu_body(pm_a) != menu_body(pm_live_c1):
            return 'cached-turn Contents assertion failed in case (a): extra generic row or menu mismatch'

        # (b) Sequential forward turn from ch0 across boundary into cached ch1
        p_b, a_b, _, _, d_b = run_card(binary, d, seed, (BACK, RIGHT, RIGHT), live_only=False)
        if a_b[-1][1] != 3 or d_b.get('actual_spine') != '1':
            return f'case (b) did not hit cache on spine 1: route={a_b[-1]} diag={d_b}'
        if footer_band(p_b) != footer_band(p_live_c1):
            return 'cached-turn label assertion failed in case (b): sequential forward crossing wrong'

        # (c) Cold boot -> Home -> Read into cached ch1 (seed saved on ch1 p0)
        seed_c, _ = seed_book(binary, d, epub, (CONFIRM, CONFIRM, WAIT_MINUTE, *jump_row(1), BACK))
        home_cached, _, _, _, _ = run_card(binary, d, seed_c, (), live_only=False)
        home_live, _, _, _, _ = run_card(binary, d, seed_c, (), live_only=True)
        if menu_body(home_cached) != menu_body(home_live):
            return 'case (c) Home frame differs between cached and live cards'
        p_c, a_c, _, _, d_c = run_card(binary, d, seed_c, (BACK,), live_only=False)
        if a_c[-1][1] != 3 or d_c.get('actual_spine') != '1':
            return f'case (c) Read from Home did not hit cache: route={a_c[-1]} diag={d_c}'
        if footer_band(p_c) != footer_band(p_live_c1):
            return 'cached-turn label assertion failed in case (c): cold-boot Read from Home wrong'

        # (d) Backward turn from ch2 p0 into cached ch1 last page
        p_d_live, _, _, _, d_dl = run_card(binary, d, seed, (BACK, *jump_row(2), LEFT), live_only=True)
        p_d, a_d, _, _, d_d = run_card(binary, d, seed, (BACK, *jump_row(2), LEFT), live_only=False)
        if a_d[-1][1] != 3 or d_d.get('actual_spine') != '1' or d_d.get('actual_character') != d_dl.get('actual_character'):
            return f'case (d) mismatch: route={a_d[-1]} cached={d_d} live={d_dl}'
        if footer_band(p_d) != footer_band(p_d_live):
            return 'cached-turn label assertion failed in case (d): backward boundary crossing wrong'

        # (e) Multi-entry chapter (Part One -> Part Two -> Part One) on cached turns
        enter_c2 = (BACK, *jump_row(2), LEFT, RIGHT)
        p_e1_l, _, _, _, _ = run_card(binary, d, seed, enter_c2, live_only=True)
        p_e1_c, a_e1, _, _, _ = run_card(binary, d, seed, enter_c2, live_only=False)
        p_e2_l, _, _, _, d_e2l = run_card(binary, d, seed, enter_c2 + (RIGHT,) * 5, live_only=True)
        p_e2_c, a_e2, _, _, d_e2c = run_card(binary, d, seed, enter_c2 + (RIGHT,) * 5, live_only=False)
        p_e3_c, a_e3, _, _, _ = run_card(binary, d, seed, enter_c2 + (RIGHT,) * 5 + (LEFT,) * 5, live_only=False)
        if a_e1[-1][1] != 3 or a_e2[-1][1] != 3 or a_e3[-1][1] != 3:
            return f'case (e) expected cache hits: {a_e1[-1]} {a_e2[-1]} {a_e3[-1]}'
        if d_e2l.get('actual_spine') != '2' or d_e2c != d_e2l:
            return f'case (e) mid-chapter position mismatch: {d_e2c} vs {d_e2l}'
        if footer_band(p_e1_l) == footer_band(p_e2_l):
            return 'case (e) fixture did not cross from Part One into Part Two'
        if footer_band(p_e1_c) != footer_band(p_e1_l) or footer_band(p_e2_c) != footer_band(p_e2_l) or footer_band(p_e3_c) != footer_band(p_e1_l):
            return 'cached-turn label assertion failed in case (e): multi-entry chapter transitions wrong'

        # A1: crowded Pages/ (120 files), open/close Contents, idle prefetch evicts ch1 -> live layout -> turn back stays right
        seed_2ch, _ = seed_book(binary, d, epub, (CONFIRM, CONFIRM, WAIT_MINUTE, BACK))
        seed_a1 = d / 'seed-a1'
        shutil.copytree(seed_2ch, seed_a1)
        pdir = seed_a1 / 'Newt/Cache/Pages'
        existing = sorted(pdir.glob('*.fibp'), key=lambda p: p.stat().st_size)
        assert len(existing) == 2
        ch0_f, ch1_f = existing[0], existing[1]
        prefix = ch0_f.name.split('-')[0]
        other = '1' * len(prefix)
        base_ts = 1790800000
        os.utime(ch1_f, (base_ts, base_ts))
        os.utime(ch0_f, (base_ts + 5000, base_ts + 5000))
        for i in range(118):
            dum = pdir / f'{other}-{i:064x}.fibp'
            dum.write_bytes(b'dummy')
            os.utime(dum, (base_ts + 1000 + i, base_ts + 1000 + i))
        open_close = (QUEUED, CONFIRM, QUEUED, RIGHT, QUEUED, CONFIRM, QUEUED, BACK, QUEUED, BACK)
        p_a1_miss, a_a1, _, _, d_a1 = run_card(binary, d, seed_a1, (BACK, RIGHT, RIGHT, *open_close, WAIT_MINUTE, RIGHT))
        p_a1_back, a_a1b, _, _, _ = run_card(binary, d, seed_a1, (BACK, RIGHT, RIGHT, *open_close, WAIT_MINUTE, RIGHT, LEFT))
        if a_a1[-1][1] != 5 or d_a1.get('actual_spine') != '1':
            return f'A1 did not trigger eviction miss on spine 1 p1: route={a_a1[-1]} diag={d_a1}'
        if footer_band(p_a1_miss) != footer_band(p_live_c1) or footer_band(p_a1_back) != footer_band(p_live_c1):
            return 'A1 eviction miss or back-turn lost chapter label'
    return None


def check_a2_split_spine_both_directions(binary: Path) -> str | None:
    """A2: split-spine chapter (c01a.xhtml#ch2 + unlisted c01b.xhtml) stays named in BOTH directions."""
    c0 = chapter_xhtml('Alpha Dawn', 0, 5)
    c1a = chapter_xhtml('Beta Creek', 1, 8, h1_id='ch2')
    c1b = chapter_xhtml('Continued', 2, 10)
    c2 = chapter_xhtml('Gamma Ridge', 3, 6)
    epub = page_turn_fixtures._build_epub(
        'chapter-label-a2', 'Split Spine Book',
        [('c00.xhtml', 'Alpha Dawn', c0), ('c01a.xhtml', 'Beta Creek', c1a),
         ('c01b.xhtml', 'Continued', c1b), ('c02.xhtml', 'Gamma Ridge', c2)],
        toc_entries=[('c00.xhtml', 'Alpha Dawn'), ('c01a.xhtml#ch2', 'Beta Creek'), ('c02.xhtml', 'Gamma Ridge')],
    )
    jump_row = lambda r: (CONFIRM, RIGHT, CONFIRM, *[LEFT] * 10, *[RIGHT] * r, CONFIRM)
    with tempfile.TemporaryDirectory(prefix='newt-cl-a2-') as tmp:
        d = Path(tmp)
        seed, _ = seed_book(binary, d, epub, (CONFIRM, CONFIRM, WAIT_MINUTE, BACK))
        enter = (BACK, *jump_row(1), LEFT, RIGHT)
        p_live_a, _, _, _, _ = run_card(binary, d, seed, enter, live_only=True)
        p_c_a, a_a, _, _, d_a = run_card(binary, d, seed, enter, live_only=False)
        p_c_b, a_b, _, _, d_b = run_card(binary, d, seed, enter + (RIGHT, RIGHT, RIGHT), live_only=False)
        p_c_back, a_bk, _, _, d_bk = run_card(binary, d, seed, enter + (RIGHT, RIGHT, RIGHT, LEFT), live_only=False)
        if (a_a[-1][1], a_b[-1][1], a_bk[-1][1]) != (3, 3, 3):
            return f'A2 expected cache hits: {a_a[-1]} {a_b[-1]} {a_bk[-1]}'
        if (d_a.get('actual_spine'), d_b.get('actual_spine'), d_bk.get('actual_spine')) != ('1', '2', '1'):
            return f'A2 unexpected spines: {d_a} {d_b} {d_bk}'
        named = footer_band(p_live_a)
        if footer_band(p_c_a) != named or footer_band(p_c_b) != named or footer_band(p_c_back) != named:
            return 'cached-turn label assertion failed in A2: split-spine label lost in forward or back direction'
    return None


def check_limits_segmented_gt12_and_duplicate(binary: Path) -> str | None:
    """129-page segmented chapter stays generic; >12 targets matches live; duplicate id stays ambiguous/generic."""
    c0 = chapter_xhtml('Alpha Dawn', 0, 5)
    # 130+ pages (~390 paragraphs) with fragment #long -> segmented (>128 pp) -> must stay generic on cache hit!
    c_long = chapter_xhtml('Long Valley', 1, 390, h1_id='long')
    # 13 fragment targets on spine 2 -> RECORD_OVERFLOW -> must stay generic matching live layout!
    c_gt12 = chapter_xhtml('Crowded Headings', 2, 20, h1_id='t0',
                           extra_anchors={i: f't{i}' for i in range(1, 13)})
    # Genuinely duplicated id="dup" at h1 and paragraph 5 -> AMBIGUOUS -> must stay generic matching live layout!
    c_dup = chapter_xhtml('Twin Anchor', 3, 12, h1_id='dup', extra_anchors={5: 'dup'})
    toc = [
        ('c00.xhtml', 'Alpha Dawn'),
        ('c01.xhtml#long', 'Long Valley'),
        *[(f'c02.xhtml#t{i}', f'Entry {i}') for i in range(13)],
        ('c03.xhtml#dup', 'Twin Anchor'),
    ]
    epub = page_turn_fixtures._build_epub(
        'chapter-label-limits', 'Limits Book',
        [('c00.xhtml', 'Alpha Dawn', c0), ('c01.xhtml', 'Long Valley', c_long),
         ('c02.xhtml', 'Crowded Headings', c_gt12), ('c03.xhtml', 'Twin Anchor', c_dup)],
        toc_entries=toc,
    )
    jump_row = lambda r: (CONFIRM, RIGHT, CONFIRM, *[LEFT] * 25, *[RIGHT] * r, CONFIRM)
    with tempfile.TemporaryDirectory(prefix='newt-cl-lim-') as tmp:
        d = Path(tmp)
        # Seed ch0, ch1 (segmented), ch2 (>12 targets), and ch3 (duplicate id, prefetched after ch2!)
        seed, _ = seed_book(
            binary, d, epub,
            (CONFIRM, CONFIRM, WAIT_MINUTE, *jump_row(1), WAIT_MINUTE,
             *jump_row(2), WAIT_MINUTE, *jump_row(0), BACK),
        )
        # 1. Segmented 129+ page chapter (spine 1): live jump names "Long Valley", cached turn matches generic "Section 2"
        generic_epub = page_turn_fixtures._build_epub(
            'chapter-label-generic-ref', 'Generic Ref',
            [('c00.xhtml', 'Alpha Dawn', chapter_xhtml('Alpha Dawn', 0, 1)),
             ('c01.xhtml', 'Long Valley', chapter_xhtml('Long Valley', 1, 5))],
            toc_entries=[('c00.xhtml', 'Alpha Dawn'), ('c01.xhtml#missing', 'Long Valley')],
        )
        gen_d = d / 'gen-ref'
        gen_d.mkdir()
        gen_seed, _ = seed_book(binary, gen_d, generic_epub, (CONFIRM, CONFIRM, BACK))
        p_generic_s1, _, _, _, d_gs1 = run_card(binary, gen_d, gen_seed, (BACK, RIGHT), live_only=True)
        if d_gs1.get('actual_spine') != '1':
            return f'generic reference did not reach spine 1: {d_gs1}'

        p_long_live, _, _, _, d_ll = run_card(binary, d, seed, (BACK, *jump_row(1)), live_only=True)
        p_long_cached, a_lc, _, _, d_lc = run_card(binary, d, seed, (BACK, *jump_row(1), LEFT, RIGHT), live_only=False)
        if a_lc[-1][1] != 3 or d_lc.get('actual_spine') != '1':
            return f'segmented chapter did not hit segment cache: route={a_lc[-1]} diag={d_lc}'
        if footer_band(p_long_cached) == footer_band(p_long_live):
            return 'segmented >128-page chapter must stay generic, not replay partial segment anchors'
        if footer_band(p_long_cached) != footer_band(p_generic_s1):
            return 'segmented >128-page chapter cached footer does not match known generic Section 2 footer'

        # 2. >12 targets on spine 2: cached matches live (both generic)
        p_gt12_l, _, _, _, d_g12l = run_card(binary, d, seed, (BACK, *jump_row(2), LEFT, RIGHT), live_only=True)
        p_gt12_c, a_g12c, _, _, d_g12c = run_card(binary, d, seed, (BACK, *jump_row(2), LEFT, RIGHT), live_only=False)
        if a_g12c[-1][1] != 3 or d_g12c.get('actual_spine') != '2' or d_g12c != d_g12l:
            return f'>12 targets mismatch: route={a_g12c[-1]} {d_g12c} vs {d_g12l}'
        if footer_band(p_gt12_c) != footer_band(p_gt12_l):
            return '>12 targets cached footer differs from live layout'

        # 3. Duplicate id on spine 3: cached matches live (both ambiguous/generic)
        p_dup_l, _, _, _, d_dupl = run_card(binary, d, seed, (BACK, *jump_row(2)) + (RIGHT,) * 10, live_only=True)
        p_dup_c, a_dupc, _, _, d_dupc = run_card(binary, d, seed, (BACK, *jump_row(2)) + (RIGHT,) * 10, live_only=False)
        if d_dupl.get('actual_spine') != '3' or d_dupc != d_dupl or a_dupc[-1][1] != 3:
            return f'duplicate id check failed to hit cached spine 3: route={a_dupc[-1]} {d_dupc} vs {d_dupl}'
        if footer_band(p_dup_c) != footer_band(p_dup_l):
            return 'duplicate id cached footer differs from live layout (must remain ambiguous/generic)'
    return None


def build_mutated_preview(scratch: Path, needle: str, replacement: str) -> Path:
    """Recompile only newt_phased_reader, newt_reader_ui and host.rs with one edit."""
    pr_src = scratch / 'phased-reader-src'
    shutil.copytree(ROOT / 'rust/phased-reader/src', pr_src)
    cache_show = pr_src / 'cache_show.rs'
    original = cache_show.read_text()
    assert original.count(needle) == 1, 'mutation site missing in phased-reader/src/cache_show.rs'
    cache_show.write_text(original.replace(needle, replacement, 1))

    link = json.loads(rust_preview.LINK.read_text())
    base_cmd = rust_preview._control_command(link['command'], optimize=False)
    rustc = base_cmd[0]
    target = base_cmd[base_cmd.index('--target') + 1]
    dep_dir = next(arg.split('=', 1)[1] for arg in base_cmd if arg.startswith('-Ldependency='))
    externs = {}
    for idx, arg in enumerate(base_cmd):
        if arg == '--extern' and idx + 1 < len(base_cmd) and '=' in base_cmd[idx + 1]:
            name, path = base_cmd[idx + 1].split('=', 1)
            externs[name] = path
    env = {**os.environ, **link['environment']}

    def compile_rlib(crate: str, lib_rs: Path, features: tuple[str, ...], deps: tuple[str, ...]) -> Path:
        out = scratch / f'lib{crate}.rlib'
        cmd = [
            rustc, '--edition=2024', '--crate-name', crate, '--crate-type', 'lib',
            '--target', target, '-Copt-level=0', '-Cpanic=abort',
            f'-Ldependency={dep_dir}', f'-Ldependency={scratch}',
            *[item for f in features for item in ('--cfg', f'feature="{f}"')],
            *[item for d in deps for item in ('--extern', f'{d}={externs[d]}')],
            str(lib_rs), '-o', str(out),
        ]
        subprocess.run(cmd, cwd=ROOT, env=env, check=True, capture_output=True, text=True, timeout=300)
        return out

    externs['newt_phased_reader'] = str(compile_rlib(
        'newt_phased_reader', pr_src / 'lib.rs', ('dev-usb',),
        ('newt_core', 'newt_reader_atlas', 'newt_reader_navigation', 'newt_phased_sink', 'newt_target_expat'),
    ))
    externs['newt_reader_ui'] = str(compile_rlib(
        'newt_reader_ui', ROOT / 'rust/reader-ui/src/lib.rs', ('embedded-sample',),
        ('newt_core', 'newt_ui_canvas', 'newt_system_ui', 'newt_phased_reader',
         'newt_reader_atlas', 'newt_reader_navigation', 'newt_device_ui', 'newt_phased_sink', 'newt_target_expat'),
    ))
    externs['newt_c3_board'] = str(compile_rlib(
        'newt_c3_board', ROOT / 'rust/salamander/board/lib.rs', ('rust-app', 'embedded-sample'),
        ('newt_core', 'newt_input_policy', 'newt_native_io', 'newt_reader_ui',
         'newt_phased_reader', 'newt_phased_sink', 'newt_sdk_heap'),
    ))
    externs['newt_native_input_owner'] = str(compile_rlib(
        'newt_native_input_owner', ROOT / 'rust/salamander/input/task_owner.rs',
        ('native-input-task', 'rust-app', 'dev-usb', 'native-atomics'),
        ('newt_core', 'newt_input_policy', 'newt_c3_board'),
    ))

    rewritten, skip = [], False
    for idx, arg in enumerate(base_cmd):
        if skip:
            skip = False
            continue
        if arg == '--extern' and idx + 1 < len(base_cmd) and '=' in base_cmd[idx + 1]:
            crate_name, old_path = base_cmd[idx + 1].split('=', 1)
            rewritten += ['--extern', f'{crate_name}={externs.get(crate_name, old_path)}']
            skip = True
        else:
            rewritten.append(arg)
    program = scratch / 'firmware-no-replay'
    subprocess.run([*rewritten, f'-Ldependency={scratch}', str(rust_preview.WORK / 'host.rs'), '-o', str(program)],
                   cwd=ROOT, env=env, check=True, capture_output=True, text=True, timeout=300)
    return program


def main():
    binary = rust_preview.FIRMWARE if len(sys.argv) == 2 else rust_preview.build()
    for check in (
        check_cases_a_through_e_and_a1,
        check_a2_split_spine_both_directions,
        check_limits_segmented_gt12_and_duplicate,
    ):
        problem = check(binary)
        assert problem is None, f'{check.__name__}: {problem}'
    if not negative_controls(__file__):
        print('PASS: cached chapter-label replay checks (a)-(e), A1, A2 and limits passed (controls not in this tier)')
        return
    with tempfile.TemporaryDirectory(prefix='newt-cl-ctrl-') as tmp:
        disabled = build_mutated_preview(
            Path(tmp),
            'let replay = segment.is_none()\n'
            '        && cache.page_count() <= segment::PAGES\n'
            '        && index.anchors.len() < newt_core::page_cache::Profile::Small.max_anchors();',
            'let replay = false;',
        )
        failure = check_cases_a_through_e_and_a1(disabled)
        assert failure is not None and 'cached-turn label assertion failed' in failure, (
            f'negative control did not fail at cached-turn label assertion: {failure!r}'
        )
    print('PASS: cached chapter-label replay checks (a)-(e), A1, A2, limits and compiled negative control passed')


if __name__ == '__main__':
    main()
