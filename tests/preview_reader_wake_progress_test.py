#!/usr/bin/env python3
"""Durable progress and older saved records on warm wake and cold boot."""
import binascii
from pathlib import Path
import re
import struct
import tempfile
from zipfile import ZipFile

from preview_reader_wake_support import (
    BACK, CONFIRM, LEFT, PICTURE, POWER, RIGHT, ROOT, SHOWN, WAIT_MINUTE,
    check_cases, check_controls, diag_fields, durable_slot, preview_binary,
    preview_driver, projection_seed, rust_preview, u32, write_slot,
)
from gate_tier import negative_controls  # noqa: E402
from page_turn_fixtures import _build_epub, _chapter_xhtml  # noqa: E402

QUEUED = 8


def _nsm_policy1(path: Path) -> Path:
    """Derive the policy-1 8.3 `.NSM` sibling from a policy-2 `.NSM` path."""
    alpha = 'ABCDEFGHIJKLMNOPQRSTUVWXYZ234567'
    bits = 0
    for ch in path.name[:8]:
        bits = (bits << 5) | alpha.index(ch)
    raw = bytearray(bits.to_bytes(5, 'big'))
    raw[1] ^= 3  # policy 2 -> policy 1 (ShortName::for_semantic)
    bits1 = int.from_bytes(raw, 'big')
    stem = ''.join(alpha[(bits1 >> (35 - 5 * i)) & 31] for i in range(8))
    return path.with_name(f'{stem}.NSM')


def counted_resume_seed(binary, directory, chapters):
    options = preview_driver.parse(['--library-fixture', 'healthy', '--telemetry', 'sample'])
    preview_driver.world(binary, directory, options)
    books = directory / 'card/Newt/Books'
    for path in books.glob('*.epub'):
        path.unlink()
    sections = [(f'c{i}.xhtml', f'Chapter {i + 1}',
                 _chapter_xhtml(f'Chapter {i + 1}', i, 8, seed=106)) for i in range(chapters)]
    (books / 'Probe.epub').write_bytes(_build_epub('wake-probe', 'Generated wake probe', sections))
    rust_preview.run(binary, directory, (CONFIRM, CONFIRM, RIGHT, WAIT_MINUTE, POWER))
    preview_driver.fresh(directory)
    # Seed bound complete counts so an eager Home lookup actually walks them.
    semantic, = (directory / 'card/Newt/Cache/Meta').glob('*.NSM')
    payload = bytearray(semantic.read_bytes()[:328])
    assert payload[:8] == b'NTSM0001'
    struct.pack_into('<I', payload, 12, chapters)
    payload.extend(struct.pack('<I', 3000) * chapters)
    semantic.write_bytes(payload + struct.pack('<II4s', binascii.crc32(payload), len(payload), b'NTCC'))


def cold_resume_has_one_progress_scan(binary):
    observed = []
    for chapters in (2, 64):
        with tempfile.TemporaryDirectory(prefix='newt-wake-count-', dir=ROOT / '.build') as scratch:
            directory = Path(scratch)
            counted_resume_seed(binary, directory, chapters)
            (directory / 'retained.bin').unlink(missing_ok=True)
            preview_driver.write_conf(directory, {'card.trace': '/newt-sd/Newt',
                                                   'card.trace.reads': '1', 'card.trace.paint': '1'})
            _, log = rust_preview.run(binary, directory, (), boot_kind='power-on')
            trace = (directory / 'card-trace.txt').read_text().splitlines()
        if diag_fields(log).get('reader_open') != '1':
            return f'{chapters}-chapter fixture did not reopen the reader'
        before_page = trace[:trace.index('paint /newt-sd/Newt')]
        reads = [line for line in before_page if line.startswith('read ')]
        progress = [line for line in reads if line.startswith('read /newt-sd/Newt/State/nb')]
        # Exact cold resume already has the linked record from the peer scan.
        scans = sum(line.startswith('open /newt-sd/Newt/State/nb') for line in before_page)
        if scans != 1:
            return f'{chapters}-chapter wake scanned progress {scans} times before its page'
        if len(progress) > 18 or len(reads) > 63:
            return f'{chapters}-chapter wake read {len(progress)} progress chunks and {len(reads)} total before its page'
        # The direct Pages route verifies chapter data before painting.
        # Its EPUB and receipt reads depend on the content, unlike Home lookups.
        observed.append(sum(not line.startswith(('read /newt-sd/Newt/Books/',
                                                  'read /newt-sd/Newt/Cache/Imported/')) for line in reads))
    if observed[1] > observed[0]:
        return f'before-page non-source reads grew with chapter count ({observed})'


def cold_resume_refuses_unknown_peer_schema(binary):
    with tempfile.TemporaryDirectory(prefix='newt-wake-peer-', dir=ROOT / '.build') as scratch:
        directory = Path(scratch)
        projection_seed(binary, directory)
        (directory / 'retained.bin').unlink(missing_ok=True)
        progress, = (directory / 'card/Newt/State').glob('nb*.nrs')
        raw, newest = durable_slot(progress, b'NWTR')
        older = next(at for at in range(512, len(raw), 512)
                     if at != newest and raw[at:at + 4] == b'NRSK'
                     and raw[at + 20:at + 24] == b'NWTR'
                     and raw[at + 4:at + 12] != raw[newest + 4:newest + 12])
        struct.pack_into('<I', raw, older + 24, 2)
        write_slot(progress, raw, older)
        _, log = rust_preview.run(binary, directory, (), boot_kind='power-on')
    diag = diag_fields(log)
    if diag.get('restored') != '0' or diag.get('reader_open') != '0' or diag.get('progress_ready') != '1':
        return f'cold boot accepted an unknown checkpoint peer or discarded valid progress ({diag})'


def save_stale_boundary(state):
    progress_path, = state.glob('nb*.nrs')
    intent_path = state / 'newt-resume.nrs'
    progress, page = durable_slot(progress_path, b'NWTR')
    intent, destination = durable_slot(intent_path, b'NWBR')
    assert progress[page + 32:page + 40] == intent[destination + 32:destination + 40]
    assert u32(progress, page + 68) == u32(intent, destination + 40)
    assert not u32(intent, destination + 44) & 8, 'fixture needs an exact checkpoint'
    # Model an older layout's boundary one character into the same page.
    character = u32(progress, page + 44)
    assert character > 0
    struct.pack_into('<I', progress, page + 44, character + 1)
    checksum = binascii.crc32(progress[page + 20:page + 68])
    struct.pack_into('<I', progress, page + 68, checksum)
    write_slot(progress_path, progress, page)
    struct.pack_into('<I', intent, destination + 40, checksum)
    fnv = 2166136261
    for byte in intent[destination + 20:destination + 48]:
        fnv = ((fnv ^ byte) * 16777619) & 0xffffffff
    struct.pack_into('<I', intent, destination + 48, fnv)
    write_slot(intent_path, intent, destination)
    return character


def cold_power_on_at_old_boundary(binary):
    with tempfile.TemporaryDirectory(prefix='newt-cold-wake-') as scratch:
        directory = Path(scratch)
        preview_driver.world(binary, directory, preview_driver.parse([]))
        rust_preview.run(binary, directory, (CONFIRM, CONFIRM, RIGHT, POWER))
        character = save_stale_boundary(directory / 'card/Newt/State')
        # An upgrade boots without retained words or a matching resume picture.
        (directory / 'retained.bin').unlink(missing_ok=True)
        (directory / 'card/Newt/Cache/resume.pic').unlink(missing_ok=True)
        _, log = rust_preview.run(binary, directory, [], boot_kind='power-on')
    diag = dict(re.findall(r'(checkpoint_saved|character|reader_open|actual_character)=(\d+)',
                           log.split(' DIAG ')[-1]))
    if diag != {'checkpoint_saved': '1', 'character': str(character + 1),
                'reader_open': '1', 'actual_character': str(character)}:
        return f'cold power-on did not restore the page containing the saved checkpoint ({diag})'


def cold_resume_v011_sd_records(binary):
    """Resume the CC0 fixture from State files written by v0.11.0 (b8400676).

    Capture recipe: the default preview world, then CONFIRM, CONFIRM, RIGHT,
    POWER. A cold v0.11.0 boot without the resume picture opens spine 0 at 503.
    """
    fixture = ROOT / 'tests/fixtures/v0.11.0-reading-state.zip'
    with tempfile.TemporaryDirectory(prefix='newt-v011-resume-') as scratch:
        directory = Path(scratch)
        preview_driver.world(binary, directory, preview_driver.parse([]))
        state = directory / 'card/Newt/State'
        with ZipFile(fixture) as archive:
            saved = {name: archive.read(name) for name in archive.namelist()}
        for name, data in saved.items():
            (state / name).write_bytes(data)
        (directory / 'retained.bin').unlink(missing_ok=True)
        _, log = rust_preview.run(binary, directory, (), boot_kind='power-on')
        diag = diag_fields(log)
        if (diag.get('reader_open'), diag.get('actual_spine'), diag.get('actual_character')) != ('1', '0', '503'):
            return f'cold boot did not reopen the v0.11.0 saved page ({diag})'
        if any((state / name).read_bytes() != data for name, data in saved.items()):
            return 'cold boot rewrote v0.11.0 reading state'


def reseal_sleep(retained, **changes):
    """Update fields in retained.bin's 17-word SleepRecord and recompute word-FNV."""
    words = list(struct.unpack_from('<17I', retained, 0))
    offsets = {'screen': 2, 'character': 6, 'rejected': 7, 'sequence': 9, 'saved': 14, 'recovery': 15}
    for key, value in changes.items():
        words[offsets[key]] = value
    h = 2166136261
    for word in words[1:16]:
        h = ((h ^ word) * 16777619) & 0xffffffff
    words[16] = h
    out = bytearray(retained)
    struct.pack_into('<17I', out, 0, *words)
    return bytes(out)


def stale_world(binary, directory):
    """Advance an SD book to page 2 (captured as stale RTC + resume.pic), then
    two more pages so durable SD holds a newer sequence and character."""
    preview_driver.world(binary, directory, preview_driver.parse(['--library-fixture', 'healthy']))
    # Leave each page through the sleep checkpoint before any idle save.
    preview_driver.write_conf(directory, {'telemetry': 'sample', 'script.next-press-ms': '1500'})
    rust_preview.run(binary, directory, (CONFIRM, CONFIRM, RIGHT, POWER))
    stale_rtc = (directory / 'retained.bin').read_bytes()
    stale_pic = (directory / PICTURE).read_bytes()
    rust_preview.run(binary, directory, (RIGHT, RIGHT, POWER), boot_kind='deep-sleep')
    newer_rtc = (directory / 'retained.bin').read_bytes()
    stale_char = u32(stale_rtc, 24)
    newer_char = u32(newer_rtc, 24)
    assert newer_char > stale_char > 0
    return stale_rtc, stale_pic, stale_char, newer_char


def durable_beats_stale_rtc(binary):
    """#111: newer durable progress wins over a stale RTC sleep record across
    cold boot, warm deep-sleep wake, aborted-sleep restart, stale unconfirmed
    flags, stale Home PendingExact, and shifted durable layout boundaries."""
    with tempfile.TemporaryDirectory(prefix='newt-stale-rtc-') as scratch:
        d = Path(scratch)
        stale_rtc, stale_pic, _, newer = stale_world(binary, d)
        # 1. Cold power-on discards stale RTC and restores durable progress.
        (d / 'retained.bin').write_bytes(stale_rtc)
        _, log = rust_preview.run(binary, d, (), boot_kind='power-on')
        if diag_fields(log).get('actual_character') != str(newer):
            return f'cold power-on did not open newer durable progress ({diag_fields(log)})'
        # 2. Warm deep-sleep wake: durable beats stale RTC; stale picture is skipped.
        (d / 'retained.bin').write_bytes(stale_rtc)
        (d / PICTURE).write_bytes(stale_pic)
        _, log = rust_preview.run(binary, d, (), boot_kind='deep-sleep')
        got = diag_fields(log)
        if (got.get('restored'), got.get('checkpoint_saved'), got.get('character'),
                got.get('actual_character')) != ('1', '1', str(newer), str(newer)):
            return f'warm wake let stale RTC replace newer durable progress ({got})'
        if SHOWN in log:
            return 'warm wake flashed the stale RTC page picture instead of newer durable progress'
        # 3. Aborted-sleep software restart: durable beats stale RTC too.
        (d / 'retained.bin').write_bytes(reseal_sleep(stale_rtc, rejected=1))
        _, log = rust_preview.run(binary, d, (), boot_kind='software')
        if diag_fields(log).get('actual_character') != str(newer):
            return f'aborted-sleep restart let stale RTC replace durable progress ({diag_fields(log)})'
        # 4. Stale unconfirmed RTC (saved=0, PendingExact|PAGE): durable wins & clears notice.
        (d / 'retained.bin').write_bytes(reseal_sleep(stale_rtc, saved=0, recovery=5))
        _, log = rust_preview.run(binary, d, (), boot_kind='deep-sleep')
        got = diag_fields(log)
        if (got.get('checkpoint_saved'), got.get('actual_character')) != ('1', str(newer)):
            return f'stale unconfirmed RTC beat newer durable progress ({got})'
        # 5. Stale Home PendingExact RTC: stays Home, Read opens newer durable, Books not blocked.
        (d / 'retained.bin').write_bytes(reseal_sleep(stale_rtc, screen=0, saved=0, recovery=5))
        _, log = rust_preview.run(binary, d, (BACK,), boot_kind='deep-sleep')
        if diag_fields(log).get('actual_character') != str(newer):
            return f'stale Home PendingExact RTC replaced durable progress ({diag_fields(log)})'
        # 6. Shifted durable boundary (e.g. saved under another layout) while stale RTC matches
        #    current settings: must open via anchor policy (not stale RTC's ExactPage).
        shifted = save_stale_boundary(d / 'card/Newt/State')
        assert shifted == newer
        (d / 'retained.bin').write_bytes(stale_rtc)
        _, log = rust_preview.run(binary, d, (), boot_kind='deep-sleep')
        got = diag_fields(log)
        if (got.get('reader_open'), got.get('character'), got.get('actual_character')) != (
                '1', str(newer + 1), str(newer)):
            return f'warm wake failed to open shifted durable boundary ({got})'


def warm_fallback_failed_commit_and_storage_faults(binary):
    """Unconfirmed live progress at equal sequence survives a failed commit,
    lost-ack commits promote to durable on wake, and missing/corrupt durable
    storage still admits valid warm RTC while cold boot stays fail-closed."""
    with tempfile.TemporaryDirectory(prefix='newt-rtc-faults-') as scratch:
        d = Path(scratch)
        preview_driver.world(binary, d, preview_driver.parse(['--library-fixture', 'healthy']))
        rust_preview.run(binary, d, (CONFIRM, CONFIRM, RIGHT, POWER))
        base_rtc = (d / 'retained.bin').read_bytes()
        base_char = u32(base_rtc, 24)
        # 1. Refused write: durable stays at base_char (same seq), RTC carries unsaved page 3.
        preview_driver.write_conf(d, {'store.refuse': 'card-write:/newt-sd/Newt/State/nb'})
        rust_preview.run(binary, d, (RIGHT, POWER), boot_kind='deep-sleep')
        unconfirmed_rtc = (d / 'retained.bin').read_bytes()
        unsaved_char = u32(unconfirmed_rtc, 24)
        assert unsaved_char > base_char and u32(unconfirmed_rtc, 56) == 0
        preview_driver.write_conf(d, {'store.refuse': ''})
        _, log = rust_preview.run(binary, d, (), boot_kind='deep-sleep')
        got = diag_fields(log)
        if (got.get('checkpoint_saved'), got.get('actual_character')) != ('0', str(unsaved_char)):
            return f'unconfirmed warm wake lost unsaved live page ({got}, want {unsaved_char})'
        # 2. Lost-ack sync drop: bytes land on SD with seq+1 while RTC has old seq & saved=0.
        (d / 'retained.bin').write_bytes(base_rtc)
        preview_driver.write_conf(d, {'store.drop': 'card-sync:/newt-sd/Newt/State/nb'})
        rust_preview.run(binary, d, (RIGHT, POWER), boot_kind='deep-sleep')
        assert u32((d / 'retained.bin').read_bytes(), 56) == 0
        preview_driver.write_conf(d, {'store.drop': ''})
        _, log = rust_preview.run(binary, d, (), boot_kind='deep-sleep')
        got = diag_fields(log)
        if (got.get('checkpoint_saved'), got.get('actual_character')) != ('1', str(unsaved_char)):
            return f'lost-ack warm wake did not promote to committed durable progress ({got})'
        # 3. Corrupt durable progress payload inside intact NRSK slots: warm wake
        #    uses valid RTC; cold power-on refuses open (progress_ready=0).
        progress_path, = (d / 'card/Newt/State').glob('nb*.nrs')
        raw = bytearray(progress_path.read_bytes())
        corrupted = 0
        for at in range(512, len(raw), 512):
            if raw[at:at + 4] == b'NRSK' and raw[at + 20:at + 24] == b'NWTR':
                raw[at + 68] ^= 1  # corrupt NWTR CRC32 inside an intact NRSK envelope
                struct.pack_into('<I', raw, at + 252, preview_driver.crc32c(raw[at:at + 252]))
                corrupted += 1
        assert corrupted >= 1
        progress_path.write_bytes(raw)
        (d / 'retained.bin').write_bytes(base_rtc)
        _, log = rust_preview.run(binary, d, (), boot_kind='deep-sleep')
        if diag_fields(log).get('actual_character') != str(base_char):
            return f'warm wake with corrupt durable did not use valid RTC fallback ({diag_fields(log)})'
        (d / 'card/Newt/State/newt-resume.nrs').unlink(missing_ok=True)
        _, log = rust_preview.run(binary, d, (BACK,), boot_kind='power-on')
        got = diag_fields(log)
        if got.get('reader_open') != '0' or got.get('progress_ready') != '0':
            return f'cold power-on opened despite corrupt durable progress ({got})'
        # 4. Missing durable storage: warm wake uses valid RTC; cold power-on starts cleanly at 0.
        progress_path.unlink()
        (d / 'retained.bin').write_bytes(base_rtc)
        _, log = rust_preview.run(binary, d, (), boot_kind='deep-sleep')
        if diag_fields(log).get('actual_character') != str(base_char):
            return f'warm wake with missing durable did not use valid RTC fallback ({diag_fields(log)})'
        _, log = rust_preview.run(binary, d, (BACK,), boot_kind='power-on')
        got = diag_fields(log)
        if (got.get('reader_open'), got.get('actual_character')) != ('1', '0'):
            return f'cold power-on with missing durable did not start cleanly at 0 ({got})'


def late_reload_reconciles_stale_pending_recovery(binary):
    """When boot sees only the older durable slot and admits RTC PendingAnchor
    (RestorePolicy::Validated), and open's reload later reads a newer durable
    progress record, open must promote PendingRecovery instead of letting
    PendingRecovery shadow this.saved (rust/firmware/reader_image_operation.rs:84, #111)."""
    with tempfile.TemporaryDirectory(prefix='newt-late-reload-') as scratch:
        d = Path(scratch)
        stale_rtc, _, _, newer = stale_world(binary, d)
        progress_path, = (d / 'card/Newt/State').glob('nb*.nrs')
        raw = bytearray(progress_path.read_bytes())
        # Slot0 copy 1 starts at byte 2048 (the file's middle byte) and holds seq 3.
        # Flip it before boot so boot_restore sees only seq 2; card.edit flips it
        # back when prepare_image opens the EPUB, before Validated reloads progress.
        assert raw[2048:2052] == b'NRSK' and raw[2068:2072] == b'NWTR'
        assert u32(raw, 2092) == newer
        raw[2048] ^= 1
        progress_path.write_bytes(raw)
        (d / 'retained.bin').write_bytes(reseal_sleep(stale_rtc, recovery=2))
        preview_driver.write_conf(d, {
            'card.edit': f'/newt-sd/Newt/State/{progress_path.name}',
            'card.edit.on': '/Newt/Books/',
        })
        _, log = rust_preview.run(binary, d, (), boot_kind='deep-sleep')
        got = diag_fields(log)
        if (got.get('reader_open'), got.get('actual_character')) != ('1', str(newer)):
            return f'open did not reconcile stale PendingRecovery with newer durable progress ({got})'


def lost_ack_then_refused_write_keeps_later_position(binary):
    """A lost sync ack followed by a later forward or backward page turn whose
    write is refused must keep the later retained page on wake and on late
    PendingRecovery reload, never rolling back to the older durable page."""
    faults = {
        'store.drop': 'card-sync:/newt-sd/Newt/State/nb',
        'store.refuse': 'card-write:/newt-sd/Newt/State/nb',
        'store.refuse.after': '3',
    }
    for label, script, check in (
        ('forward', (RIGHT, WAIT_MINUTE, RIGHT, POWER), lambda live, dur: live > dur),
        ('backward', (RIGHT, WAIT_MINUTE, LEFT, LEFT, POWER), lambda live, dur: live == 0 < dur),
    ):
        with tempfile.TemporaryDirectory(prefix=f'newt-two-fault-{label}-') as scratch:
            d = Path(scratch)
            preview_driver.world(binary, d, preview_driver.parse(['--library-fixture', 'healthy']))
            # The WAIT_MINUTE below, rather than a settle between presses,
            # supplies the first idle checkpoint of the fault sequence.
            preview_driver.write_conf(d, {'script.next-press-ms': '1500'})
            rust_preview.run(binary, d, (CONFIRM, CONFIRM, RIGHT, POWER))
            base_char = u32((d / 'retained.bin').read_bytes(), 24)
            preview_driver.write_conf(d, faults)
            rust_preview.run(binary, d, script, boot_kind='deep-sleep')
            rtc = (d / 'retained.bin').read_bytes()
            live_char = u32(rtc, 24)
            progress_path, = (d / 'card/Newt/State').glob('nb*.nrs')
            raw, latest = durable_slot(progress_path, b'NWTR')
            durable_seq, durable_char = u32(raw, latest + 28), u32(raw, latest + 44)
            assert durable_seq == 3 and durable_char > base_char and u32(rtc, 56) == 0
            assert check(live_char, durable_char), (label, live_char, durable_char)
            preview_driver.write_conf(d, {})
            _, log = rust_preview.run(binary, d, (), boot_kind='deep-sleep')
            got = diag_fields(log)
            if (got.get('checkpoint_saved'), got.get('actual_character')) != ('0', str(live_char)):
                return f'{label} wake rolled back to older durable page ({got}, want {live_char})'
            if label == 'forward':
                # Home PendingAnchor (RestorePolicy::Validated) reloads durable progress on Read.
                anchor = reseal_sleep(rtc, screen=0, recovery=(u32(rtc, 60) & ~3) | 2)
                (d / 'retained.bin').write_bytes(anchor)
                _, log = rust_preview.run(binary, d, (BACK,), boot_kind='deep-sleep')
                got = diag_fields(log)
                if (got.get('checkpoint_saved'), got.get('actual_character')) != ('0', str(live_char)):
                    return f'late reload rolled back PendingRecovery ({got}, want {live_char})'


def sample_durable_beats_stale_rtc(binary):
    """Embedded sample (NVS newt_reader) obeys the same freshness rule on warm wake."""
    with tempfile.TemporaryDirectory(prefix='newt-sample-rtc-') as scratch:
        d = Path(scratch)
        preview_driver.world(binary, d, preview_driver.parse([]))
        rust_preview.run(binary, d, (BACK, RIGHT, POWER))
        stale_rtc = (d / 'retained.bin').read_bytes()
        rust_preview.run(binary, d, (RIGHT, RIGHT, POWER), boot_kind='deep-sleep')
        newer = u32((d / 'retained.bin').read_bytes(), 24)
        assert newer > u32(stale_rtc, 24) > 0
        (d / 'retained.bin').write_bytes(stale_rtc)
        _, log = rust_preview.run(binary, d, (), boot_kind='deep-sleep')
        got = diag_fields(log)
        if (got.get('reader_open'), got.get('actual_character')) != ('1', str(newer)):
            return f'sample warm wake let stale RTC replace newer NVS progress ({got})'
        (d / 'retained.bin').write_bytes(stale_rtc)
        _, log = rust_preview.run(binary, d, (BACK,), boot_kind='power-on')
        if diag_fields(log).get('actual_character') != str(newer):
            return f'sample cold power-on did not restore newer NVS progress ({diag_fields(log)})'


def home_from_pre_picture_metadata(binary):
    """Cold boot with released policy-1 Home records and a real SD checkpoint."""
    with tempfile.TemporaryDirectory(prefix='newt-home-metadata-') as scratch:
        d = Path(scratch)
        preview_driver.world(binary, d, preview_driver.parse(['--library-fixture', 'healthy']))
        rust_preview.run(binary, d, (CONFIRM, CONFIRM, RIGHT, RIGHT, BACK))
        card = d / 'card/Newt'
        meta = card / 'Cache/Meta'
        (current,) = meta.glob('*.NSM')
        (estimate,) = meta.glob('*.NPE')
        legacy = _nsm_policy1(current)
        current_title = bytearray(current.read_bytes()[:328])
        current_estimate = bytearray(estimate.read_bytes()[:-12])
        assert current_title[:12] == b'NTSM0001\x02\0\0\0'
        assert current_estimate[:12] == b'NTPE0001\x02\0\0\0'

        def cache(path, payload, policy):
            content = bytearray(payload)
            struct.pack_into('<I', content, 8, policy)
            path.write_bytes(content + struct.pack('<II4s', binascii.crc32(content), len(content), b'NTCC'))

        def home():
            (card / 'Cache/home.nhp').unlink(missing_ok=True)
            preview_driver.fresh(d)
            (d / 'retained.bin').unlink(missing_ok=True)
            return rust_preview.run(binary, d, ())[0][-1]

        # Make exact counts and weights describe the same percent. A title-only
        # current record plus weights is the reference estimated Home frame.
        struct.pack_into('<I', current_title, 12, 0)
        chapter_chars = u32(current_estimate, 16)
        assert chapter_chars > 0 and u32(current_estimate, 12) == 0
        struct.pack_into('<QQQ', current_estimate, 56, 0, chapter_chars, 2 * chapter_chars)
        cache(current, current_title, 2)
        cache(estimate, current_estimate, 2)
        expected = home()
        state = {p: p.read_bytes() for p in (card / 'State').glob('*.nrs')
                 if p.name.startswith(('nb', 'newt-selected.', 'newt-resume.'))}
        assert len(state) == 3, list(state)

        cache(legacy, current_title, 1)
        current.unlink()
        cache(estimate, current_estimate, 1)
        if home() != expected:
            return 'Home lost its title or estimate when only policy-1 records exist'

        counts = bytearray(current_title) + struct.pack('<II', chapter_chars, chapter_chars)
        struct.pack_into('<I', counts, 12, 2)
        cache(legacy, counts, 1)
        estimate.unlink()
        if home() != expected:
            return 'Home lost its estimated progress from complete policy-1 counts'
        old_counts = bytearray(current_title) + struct.pack('<I', chapter_chars)
        struct.pack_into('<I', old_counts, 12, 1)
        cache(legacy, old_counts, 1)
        old_frame = home()
        if old_frame == expected:
            return 'Different policy-1 counts did not change Home progress'
        cache(current, counts, 2)
        current_frame = home()
        legacy.unlink()
        if current_frame != expected or home() != current_frame:
            return 'Home let policy-1 metadata override complete current metadata'

        current.unlink()
        missing = home()
        if missing == expected:
            return 'Home failed to distinguish missing progress from a valid estimate'
        counts[16] ^= 1
        current_estimate[24] ^= 1
        cache(legacy, counts, 1)
        cache(estimate, current_estimate, 1)
        if home() != missing:
            return 'Home used cached metadata bound to another book'
        if any(path.read_bytes() != data for path, data in state.items()):
            return 'Home rewrote a durable reading record while loading display metadata'


def home_cache_v1_policy_and_invalidation(binary):
    """Upgraded policy-1 Home metadata is cached in home.nhp (0 Meta/ walks on wake),
    and writing a policy-2 record (same locator or after a page turn) invalidates it."""
    with tempfile.TemporaryDirectory(prefix='newt-home-v1-cache-') as scratch:
        d = Path(scratch)
        preview_driver.world(binary, d, preview_driver.parse(['--library-fixture', 'healthy']))
        rust_preview.run(binary, d, (CONFIRM, CONFIRM, RIGHT, RIGHT, BACK))
        meta = d / 'card/Newt/Cache/Meta'
        (current,) = meta.glob('*.NSM')
        (estimate,) = meta.glob('*.NPE')
        legacy = _nsm_policy1(current)
        v1_title = bytearray(current.read_bytes()[:328])
        v1_est = bytearray(estimate.read_bytes()[:-12])
        chapter_chars = u32(v1_est, 16)
        struct.pack_into('<I', v1_title, 12, 0)
        # Distinct policy-1 total weights so v1 and v2 Home frames differ at the same locator.
        struct.pack_into('<QQQ', v1_est, 56, 0, chapter_chars, 5 * chapter_chars)

        def write_rec(path, payload, policy):
            buf = bytearray(payload)
            struct.pack_into('<I', buf, 8, policy)
            path.write_bytes(buf + struct.pack('<II4s', binascii.crc32(buf), len(buf), b'NTCC'))

        write_rec(legacy, v1_title, 1)
        current.unlink()
        write_rec(estimate, v1_est, 1)
        cache_file = d / 'card/Newt/Cache/home.nhp'
        cache_file.unlink(missing_ok=True)

        # 1) Capture reference policy-1 Home frame, then sleep from Home to cache home.nhp.
        preview_driver.fresh(d)
        (d / 'retained.bin').unlink(missing_ok=True)
        v1_frame = rust_preview.run(binary, d, (), boot_kind='power-on')[0][-1]
        preview_driver.fresh(d)
        (d / 'retained.bin').unlink(missing_ok=True)
        rust_preview.run(binary, d, (POWER,), boot_kind='power-on')
        if not cache_file.is_file() or cache_file.stat().st_size != 1024:
            return 'policy-1 book did not write a 1,024-byte home.nhp on Home sleep'
        v1_raw = cache_file.read_bytes()

        # 2) Next cold wake hits home.nhp with zero Meta/ touches and matches v1_frame.
        preview_driver.fresh(d)
        (d / 'retained.bin').unlink(missing_ok=True)
        preview_driver.write_conf(d, {'card.trace': '/newt-sd/Newt'})
        hit_frames, _ = rust_preview.run(binary, d, (), boot_kind='power-on')
        if hit_frames[-1] != v1_frame or '/newt-sd/Newt/Cache/Meta/' in (d / 'card-trace.txt').read_text():
            return 'policy-1 home.nhp did not hit cleanly with zero Meta/ touches'

        # 3a) Reopen book, turn forward and back to the SAME locator, and exit:
        # writes v2 .ntsm/.ntpe at the exact cached locator and invalidates home.nhp.
        preview_driver.fresh(d)
        (d / 'retained.bin').unlink(missing_ok=True)
        preview_driver.write_conf(d, {'card.trace': ''})
        rust_preview.run(binary, d, (CONFIRM, CONFIRM, RIGHT, LEFT, BACK), boot_kind='power-on')
        preview_driver.fresh(d)
        (d / 'retained.bin').unlink(missing_ok=True)
        v2_same, _ = rust_preview.run(binary, d, (), boot_kind='power-on')
        if v2_same[-1] == v1_frame:
            return 'same-locator v2 metadata update still served stale policy-1 home.nhp'
        preview_driver.fresh(d)
        (d / 'retained.bin').unlink(missing_ok=True)
        cache_file.unlink(missing_ok=True)
        v2_ref, _ = rust_preview.run(binary, d, (), boot_kind='power-on')
        if v2_same[-1] != v2_ref[-1]:
            return 'cold wake after v1->v2 invalidation did not match fresh v2 Meta/'

        # 3b) Page turn from a v1-cached home.nhp writes a new locator + v2 record and never serves v1.
        cache_file.write_bytes(v1_raw)
        preview_driver.fresh(d)
        (d / 'retained.bin').unlink(missing_ok=True)
        rust_preview.run(binary, d, (CONFIRM, CONFIRM, RIGHT, POWER), boot_kind='power-on')
        preview_driver.fresh(d)
        (d / 'retained.bin').unlink(missing_ok=True)
        (d / 'card/Newt/State/newt-resume.nrs').unlink(missing_ok=True)
        v2_turned, _ = rust_preview.run(binary, d, (), boot_kind='power-on')
        preview_driver.fresh(d)
        (d / 'retained.bin').unlink(missing_ok=True)
        cache_file.unlink(missing_ok=True)
        v2_turned_ref, _ = rust_preview.run(binary, d, (), boot_kind='power-on')
        if v2_turned[-1] == v1_frame or v2_turned[-1] != v2_turned_ref[-1]:
            return 'page turn from v1-cached book served stale policy-1 home.nhp'

        # Neither a missing chapter nor an unconfirmed save may seed a new pair.
        identities = {path: path.read_bytes() for path in meta.glob('*.NCI')}
        assert identities
        for extra in identities:
            extra.unlink()
        preview_driver.fresh(d)
        rust_preview.run(binary, d, (POWER,), boot_kind='power-on')
        if cache_file.exists():
            return 'Home persisted a fallback chapter'
        for path, raw in identities.items():
            path.write_bytes(raw)
        rtc = d / 'retained.bin'
        rtc.write_bytes(reseal_sleep(rtc.read_bytes(), recovery=4))
        preview_driver.fresh(d)
        _, log = rust_preview.run(binary, d, (POWER,), boot_kind='deep-sleep')
        if 'Newt sleep request: resume=0, record=valid, progress-ready=1, storage-warning=1' not in log:
            return 'ordinary Home wake lost the retained page-save warning'
        if cache_file.exists():
            return 'Home persisted an unconfirmed projection'


def _chapter_boundary_seed(binary, directory):
    """Build a 3-chapter SD book parked at spine 0 (with spine-0 .ntpe and home.nhp),
    and measure how many RIGHT presses cross into spine 1 plus reference Home frames."""
    import shutil
    options = preview_driver.parse(['--library-fixture', 'healthy', '--telemetry', 'sample'])
    preview_driver.world(binary, directory, options)
    books = directory / 'card/Newt/Books'
    for path in books.glob('*.epub'):
        path.unlink()
    sections = [(f'c{i}.xhtml', f'Chapter {i + 1}',
                 _chapter_xhtml(f'Chapter {i + 1}', i, 2, seed=274)) for i in range(3)]
    (books / 'Chapters.epub').write_bytes(_build_epub('chapter-boundary-probe', 'Chapter Probe', sections))
    rust_preview.run(binary, directory, (CONFIRM, CONFIRM, BACK, POWER))
    preview_driver.fresh(directory)
    (directory / 'retained.bin').unlink(missing_ok=True)
    # Cache spine-0 Home projection in home.nhp too, so invalidation is also proven.
    rust_preview.run(binary, directory, (POWER,), boot_kind='power-on')
    preview_driver.fresh(directory)
    (directory / 'retained.bin').unlink(missing_ok=True)
    ntpe, = (directory / 'card/Newt/Cache/Meta').glob('*.NPE')
    assert u32(ntpe.read_bytes(), 12) == 0, 'seed must begin with spine-0 progress estimate'
    assert (directory / 'card/Newt/Cache/home.nhp').is_file()

    # Probe exact turns to enter spine 1 and capture reference cold Home frames.
    probe = directory.parent / 'probe-ref'
    shutil.copytree(directory, probe)
    turns_to_s1 = None
    for n in range(1, 8):
        shutil.rmtree(probe)
        shutil.copytree(directory, probe)
        _, log = rust_preview.run(binary, probe, (BACK, *(RIGHT,) * n), boot_kind='power-on')
        if diag_fields(log).get('actual_spine') == '1':
            turns_to_s1 = n
            break
    assert turns_to_s1 is not None, 'fixture did not cross into spine 1'

    shutil.rmtree(probe)
    shutil.copytree(directory, probe)
    rust_preview.run(binary, probe, (BACK, *(RIGHT,) * turns_to_s1, BACK), boot_kind='power-on')
    preview_driver.fresh(probe)
    (probe / 'retained.bin').unlink(missing_ok=True)
    # Reference frames must come from Meta even when the exit wrote a projection.
    (probe / 'card/Newt/Cache/home.nhp').unlink(missing_ok=True)
    expected_home = rust_preview.run(binary, probe, (), boot_kind='power-on')[0][-1]

    no_ntci = directory.parent / 'probe-no-ntci'
    shutil.copytree(probe, no_ntci)
    for path in (no_ntci / 'card/Newt/Cache/Meta').glob('*.NCI'):
        path.unlink()
    preview_driver.fresh(no_ntci)
    (no_ntci / 'retained.bin').unlink(missing_ok=True)
    generic_chapter_home = rust_preview.run(binary, no_ntci, (), boot_kind='power-on')[0][-1]
    assert generic_chapter_home != expected_home, 'fixture must distinguish chapter title from generic fallback'

    for path in (probe / 'card/Newt/Cache/Meta').glob('*.NPE'):
        path.unlink()
    preview_driver.fresh(probe)
    (probe / 'retained.bin').unlink(missing_ok=True)
    unavailable_home = rust_preview.run(binary, probe, (), boot_kind='power-on')[0][-1]
    assert unavailable_home != expected_home, 'fixture must distinguish available progress from Progress unavailable'
    return turns_to_s1, expected_home, generic_chapter_home, unavailable_home


def exact_reopen_repairs_home_estimate(binary):
    """A previous-release-style card can have a saved place but no usable estimate."""
    import shutil
    from preview_reader_finish_test import seed_warm_home_multiblock
    with tempfile.TemporaryDirectory(prefix='newt-exact-estimate-') as scratch:
        root = Path(scratch)
        turns, numeric, _, unavailable = _chapter_boundary_seed(binary, root / 'seed')
        seed = root / 'seed'
        original, = (seed / 'card/Newt/Cache/Meta').glob('*.NPE')
        wrong_spine = original.read_bytes()
        assert u32(wrong_spine, 12) == 0
        rust_preview.run(binary, seed, (BACK, *(RIGHT,) * turns, BACK), boot_kind='power-on')
        payload = bytearray(original.read_bytes()[:-12])
        assert u32(payload, 12) == 1
        # A valid, different total detects a rewrite even though save skips equal records.
        struct.pack_into('<Q', payload, 72, struct.unpack_from('<Q', payload, 72)[0] * 2)
        def seal(payload):
            return payload + struct.pack('<II4s', binascii.crc32(payload), len(payload), b'NTCC')

        valid = seal(payload)
        struct.pack_into('<I', payload, 8, 1)
        legacy = seal(payload)
        for label, record in (('missing', None), ('wrong-spine', wrong_spine),
                              ('corrupt', b'invalid'), ('valid', valid), ('legacy', legacy)):
            world = root / label
            shutil.copytree(seed, world)
            card = world / 'card/Newt'
            place, = (card / 'State').glob('nb*.nrs')
            saved = place.read_bytes()
            estimate = card / 'Cache/Meta' / original.name
            if record is None:
                estimate.unlink()
            else:
                estimate.write_bytes(record)
            (card / 'Cache/home.nhp').unlink(missing_ok=True)
            before = _cold_home_frame(binary, world)
            usable = label in ('valid', 'legacy')
            if (before == unavailable) == usable:
                return f'{label}: unexpected Home frame before exact reopen'
            preview_driver.write_conf(world, {'card.trace': '/newt-sd/Newt'})
            _, log = rust_preview.run(binary, world, (BACK, BACK), boot_kind='power-on')
            trace = (world / 'card-trace.txt').read_text().splitlines()
            if place.read_bytes() != saved:
                return f'{label}: exact reopen changed the saved place'
            writes = [line for line in trace if line.startswith('open ')
                      and line.endswith(('.PTM', '.CTM'))]
            if 'Reader page: spine=1 ' not in log:
                return f'{label}: Read did not reopen the saved chapter'
            if usable and (writes or estimate.read_bytes() != record):
                return f'{label}: valid estimate triggered metadata writes: {writes}'
            if not usable and (len(writes) != 1 or not writes[0].endswith('.PTM')):
                return f'{label}: exact reopen should write only one estimate: {writes}'
            if _cold_home_frame(binary, world) != numeric:
                return f'{label}: Home projection after exact reopen differs from live progress'
            # Verify the underlying Meta estimate directly without home.nhp masking it.
            (card / 'Cache/home.nhp').unlink(missing_ok=True)
            if _cold_home_frame(binary, world) != (before if usable else numeric):
                return f'{label}: cold Home still lacks numeric progress after exact reopen'

        world = root / 'unverified'
        seed_warm_home_multiblock(binary, world)
        meta = world / 'card/Newt/Cache/Meta'
        estimate, = meta.glob('*.NPE')
        estimate.unlink()
        place, = (world / 'card/Newt/State').glob('nb*.nrs')
        saved = place.read_bytes()
        _cold_home_frame(binary, world)
        preview_driver.write_conf(world, {'card.trace': '/newt-sd/Newt', 'card.trace.paint': '1',
                                          'card.slow': '.epub', 'card.after_refresh': '2',
                                          'card.slow.ms': '1', 'card.slow.eio': '1'})
        _, log = rust_preview.run(binary, world, (BACK, BACK), boot_kind='power-on')
        trace = (world / 'card-trace.txt').read_text().splitlines()
        if 'Reader page: spine=0 ' not in log or not any(line.startswith('read-eio ') for line in trace):
            return 'fault fixture did not open the saved chapter and fail its source read'
        if estimate.exists() or place.read_bytes() != saved:
            return 'failed source verification published an estimate or changed the saved place'


def _cold_home_frame(binary, directory, keep_resume=False):
    preview_driver.fresh(directory)
    (directory / 'retained.bin').unlink(missing_ok=True)
    if not keep_resume:
        (directory / 'card/Newt/State/newt-resume.nrs').unlink(missing_ok=True)
    preview_driver.write_conf(directory, {'card.trace': '', 'card.slow': '', 'card.back': '',
                                          'store.refuse': '', 'store.drop': ''})
    return rust_preview.run(binary, directory, (), boot_kind='power-on')[0][-1]


def _newest_valid_resume_intent(path):
    """Return (sequence, book_lo, book_hi, checkpoint, settings) for the newest
    firmware-valid NWBR v1 record in newt-resume.nrs's slot0/slot1 copies, or None.
    Mirrors ReadingStateRouter wrapping copy generations and SleepResumeStore
    (ALLOW_TORN=false, full settings validation, wrapping logical order)."""
    data = path.read_bytes()
    assert len(data) == 4096
    # Validate full canonical 256-byte sector-0 NRS2 header for "newt_resume"
    # (matches matches_header in rust/native-storage/src/reading_state.rs).
    expected_header = (
        b'NRS2v2\x00\x00\x00\x00\x00\x00'
        + (32).to_bytes(4, 'little')
        + (0).to_bytes(4, 'little')
        + b'newt_resume' + b'\x00' * 21
        + b'\x00' * 200
    )
    expected_header += preview_driver.crc32c(expected_header).to_bytes(4, 'little')
    if data[:256] != expected_header:
        return None
    decoded = []
    for key_index, key_name in ((1, b'slot0'), (2, b'slot1')):
        best_at = None
        best_gen = 0
        for copy in (0, 1):
            at = (1 + 2 * key_index + copy) * 512
            if data[at:at + 4] != b'NRSK':
                continue
            if preview_driver.crc32c(data[at:at + 252]) != u32(data, at + 252):
                continue
            stored = data[at + 4:at + 12].split(b'\x00', 1)[0]
            if stored != key_name or u32(data, at + 12) > 232:
                return None
            gen = u32(data, at + 16)
            # Signed wrapping order; a tie or half-range gap keeps copy 0.
            if best_at is None or 0 < ((gen - best_gen) & 0xffffffff) < 0x80000000:
                best_at = at
                best_gen = gen
        if best_at is None:
            continue
        at = best_at
        if u32(data, at + 12) != 32:
            return None
        payload = data[at + 20:at + 52]
        if payload[:4] != b'NWBR' or u32(payload, 4) != 1:
            return None
        fnv = 2166136261
        for byte in payload[:28]:
            fnv = ((fnv ^ byte) * 16777619) & 0xffffffff
        if fnv != u32(payload, 28):
            return None
        seq = u32(payload, 8)
        book_lo, book_hi = u32(payload, 12), u32(payload, 16)
        checkpoint, settings = u32(payload, 20), u32(payload, 24)
        if (book_lo | book_hi) == 0:
            if checkpoint != 0 or settings != 0:
                return None
        else:
            # Matches SleepResumeIntent::valid and ViewSettings::unpacked (no font bit).
            if (settings & 4) == 0 or (settings & ~(0xff_ff13 | 0xc)) != 0:
                return None
            if (settings & 0x11) not in (0, 1, 0x11):
                return None
            if ((settings >> 8) & 0xff) not in (1, 5, 10):
                return None
            if ((settings >> 16) & 0xff) not in (0, 22, 24, 27, 34):
                return None
        decoded.append(((seq, book_lo, book_hi, checkpoint, settings), payload))
    if not decoded:
        return None
    if len(decoded) == 1:
        return decoded[0][0]
    (a, pa), (b, pb) = decoded[0], decoded[1]
    diff = (a[0] - b[0]) & 0xffffffff
    if diff == 0:
        return a if pa == pb else None
    if diff == 0x80000000:
        return None
    return a if diff < 0x80000000 else b


def chapter_boundary_home_sleep_preserves_progress(binary):
    """Crossing a chapter boundary then exiting via Back + immediate Power (or
    Home input -> Power) must flush spine-1 .ntpe/.ntci so cold Home wake shows
    exact chapter and percentage rather than Progress unavailable."""
    import shutil
    with tempfile.TemporaryDirectory(prefix='newt-ch-sleep-', dir=ROOT / '.build') as scratch:
        root = Path(scratch)
        seed = root / 'seed'
        seed.mkdir()
        turns, expected_home, _, unavailable_home = _chapter_boundary_seed(binary, seed)

        # 1) Back + immediate Power right on Back's Home paint (before idle_image):
        # Start from a seeded Reading destination in newt-resume.nrs so cold wake
        # also proves the newest durable record is an actual Home tombstone.
        # Power hits note_input, then finish_sleep_image + prepare_sleep (resume=0)
        # must flush exit_metadata after close_runtime.
        reading_seed = root / 'reading-resume-seed'
        shutil.copytree(seed, reading_seed)
        preview_driver.write_conf(reading_seed, {'script.next-press-ms': '1500'})
        rust_preview.run(binary, reading_seed, (BACK, POWER), boot_kind='power-on')
        shutil.copy2(seed / 'card/Newt/Cache/home.nhp', reading_seed / 'card/Newt/Cache/home.nhp')
        preview_driver.fresh(reading_seed)
        (reading_seed / 'retained.bin').unlink(missing_ok=True)
        seed_intent = _newest_valid_resume_intent(reading_seed / 'card/Newt/State/newt-resume.nrs')
        assert seed_intent is not None and (seed_intent[1] | seed_intent[2]) != 0, (
            f'seed must start with a valid durable Reading destination ({seed_intent})')
        seed_res_seq = seed_intent[0]

        count_dir = root / 'count-refreshes'
        shutil.copytree(reading_seed, count_dir)
        preview_driver.write_conf(count_dir, {'script.next-press-ms': '1500',
                                              'card.trace': '/newt-sd/Newt', 'card.trace.paint': '1'})
        rust_preview.run(binary, count_dir, (*(RIGHT,) * turns,), boot_kind='power-on')
        home_refresh = sum(line.startswith('paint ')
                           for line in (count_dir / 'card-trace.txt').read_text().splitlines()) + 1

        imm_sleep = root / 'back-immediate-power'
        shutil.copytree(reading_seed, imm_sleep)
        # Keep reading pace under 5 s so no idle checkpoint/metadata runs before Back.
        preview_driver.write_conf(imm_sleep, {
            'script.next-press-ms': '1500',
            'refresh.press': str(home_refresh), 'card.button': str(POWER),
        })
        _, log = rust_preview.run(binary, imm_sleep, (*(RIGHT,) * turns, BACK), boot_kind='power-on')
        if 'Newt sleep request: resume=0, record=valid' not in log:
            return f'Back + immediate Power did not sleep from Home ({log})'
        end_intent = _newest_valid_resume_intent(imm_sleep / 'card/Newt/State/newt-resume.nrs')
        if end_intent is None or end_intent[0] <= seed_res_seq \
                or (end_intent[1], end_intent[2], end_intent[3], end_intent[4]) != (0, 0, 0, 0):
            return f'Back + immediate Power did not persist a valid newer Home tombstone ({end_intent})'
        ntpe, = (imm_sleep / 'card/Newt/Cache/Meta').glob('*.NPE')
        if u32(ntpe.read_bytes(), 12) != 1:
            return f'Back + immediate Power left stale spine {u32(ntpe.read_bytes(), 12)} in .ntpe'
        cache = imm_sleep / 'card/Newt/Cache/home.nhp'
        if not cache.exists() or cache.read_bytes() == (seed / 'card/Newt/Cache/home.nhp').read_bytes():
            return 'Back + immediate Power failed to replace spine-0 home.nhp'
        woke = _cold_home_frame(binary, imm_sleep, keep_resume=True)
        if woke == unavailable_home or woke != expected_home:
            return 'cold Home wake after Back + immediate Power lost chapter progress'

        # 1b) Back + immediate Power with wake pin arming refused (skips prepare_sleep):
        # Home must stay awake and Home idle must still publish spine-1 .ntpe.
        refused_wake = root / 'back-power-refuse-wake'
        shutil.copytree(reading_seed, refused_wake)
        preview_driver.write_conf(refused_wake, {
            'script.next-press-ms': '1500', 'sleep.refuse_wake': '1',
            'refresh.press': str(home_refresh), 'card.button': str(POWER),
        })
        _, log = rust_preview.run(binary, refused_wake, (*(RIGHT,) * turns, BACK), boot_kind='power-on')
        if 'Preview wake arm: refused' not in log:
            return 'sleep.refuse_wake never reached nb_arm_power_wake'
        if 'Newt sleep request:' in log:
            return 'sleep.refuse_wake still entered prepare_sleep'
        ntpe, = (refused_wake / 'card/Newt/Cache/Meta').glob('*.NPE')
        if u32(ntpe.read_bytes(), 12) != 1:
            return f'refused wake pin dropped spine-1 .ntpe (spine={u32(ntpe.read_bytes(), 12)})'
        if _cold_home_frame(binary, refused_wake) != expected_home:
            return 'cold Home wake after refused wake pin lost chapter progress'

        # 2) Back + Home input (RIGHT) before idle writes .ntpe: note_input must
        # not drop exit_metadata, so the following idle pass still publishes .ntpe.
        home_input = root / 'back-home-input'
        shutil.copytree(seed, home_input)
        keys = (BACK, *(RIGHT,) * turns, BACK)
        preview_driver.write_conf(home_input, {
            'script.next-press-ms': '1500',
            'card.trace': '/newt-sd/Newt/Cache/Meta', 'card.trace.time': '1',
            'card.after_press': str(len(keys)),
            'card.back': '.NPE', 'card.button': str(RIGHT),
        })
        rust_preview.run(binary, home_input, keys, boot_kind='power-on')
        trace = (home_input / 'card-trace.txt').read_text()
        assert ' inject ' in trace, trace
        ntpe, = (home_input / 'card/Newt/Cache/Meta').glob('*.NPE')
        if u32(ntpe.read_bytes(), 12) != 1:
            return f'Home input during Back idle dropped spine-1 .ntpe (spine={u32(ntpe.read_bytes(), 12)})'
        woke = _cold_home_frame(binary, home_input)
        if woke != expected_home:
            return 'cold Home wake after interrupted Home input lost chapter progress'

        # 2b) Pending spine-1 exit_metadata -> Read starts reopen -> Back+Power cancels
        # reopen before reader opens: sleep falls back to Home (resume=0) and
        # prepare_sleep must still flush spine-1 .ntpe.
        aborted_reopen = root / 'back-read-power-cancel'
        shutil.copytree(seed, aborted_reopen)
        back_step = 1 + turns + 1
        keys = (BACK, *(RIGHT,) * turns, BACK, BACK)
        preview_driver.write_conf(aborted_reopen, {
            'script.next-press-ms': '1500',
            'card.trace': '/newt-sd/Newt/Cache', 'card.trace.time': '1',
            'card.slow': '.NPE', 'card.slow.operation': 'card-read',
            'card.slow.press': str(back_step),
            'card.slow.ms': '120', 'card.slow.every': '1',
            'card.after_press': str(back_step),
            'card.back': '/Pages/', 'card.button': f'{BACK},{POWER}',
        })
        _, log = rust_preview.run(binary, aborted_reopen, keys, boot_kind='power-on')
        trace = (aborted_reopen / 'card-trace.txt').read_text()
        assert ' stall ' in trace and ' inject ' in trace, trace
        injected_at = next(i for i, l in enumerate(trace.splitlines()) if ' inject ' in l)
        if any(l.endswith('.PTM') for l in trace.splitlines()[:injected_at]):
            return 'aborted reopen test wrote .ntpe before reopen cancellation'
        if 'Newt sleep request: resume=0, record=valid' not in log:
            return f'cancelled reopen + Power did not sleep from Home ({log})'
        ntpe, = (aborted_reopen / 'card/Newt/Cache/Meta').glob('*.NPE')
        if u32(ntpe.read_bytes(), 12) != 1:
            return f'aborted reopen + Power dropped spine-1 .ntpe (spine={u32(ntpe.read_bytes(), 12)})'
        if _cold_home_frame(binary, aborted_reopen, keep_resume=True) != expected_home:
            return 'cold Home wake after aborted reopen + Power lost chapter progress'

        # 3) Direct Power sleep from Reading after chapter boundary writes spine-1 .ntpe.
        direct_sleep = root / 'direct-reading-power'
        shutil.copytree(seed, direct_sleep)
        preview_driver.write_conf(direct_sleep, {'script.next-press-ms': '1500'})
        rust_preview.run(binary, direct_sleep, (BACK, *(RIGHT,) * turns, POWER), boot_kind='power-on')
        ntpe, = (direct_sleep / 'card/Newt/Cache/Meta').glob('*.NPE')
        if u32(ntpe.read_bytes(), 12) != 1:
            return f'direct Reading sleep left stale spine {u32(ntpe.read_bytes(), 12)} in .ntpe'
        if _cold_home_frame(binary, direct_sleep) != expected_home:
            return 'cold Home wake after direct Reading sleep lost chapter progress'


def exit_metadata_idle_interruption_and_refusal(binary):
    """ExitMetadataIdle cancellation retains unwritten work across idle passes
    and prepare_sleep; sustained >100 ms stalls pause idle without spinning;
    non-cancelled SD refusals drop without retry-looping."""
    import shutil
    with tempfile.TemporaryDirectory(prefix='newt-ch-idle-', dir=ROOT / '.build') as scratch:
        root = Path(scratch)
        seed = root / 'seed'
        seed.mkdir()
        turns, expected_home, generic_chapter_home, _ = _chapter_boundary_seed(binary, seed)

        # 1a) Transient 120 ms stall during .ntpe write cancels pass 1; pass 2 completes both.
        after_first = root / 'idle-cutoff-during-ntpe'
        shutil.copytree(seed, after_first)
        preview_driver.write_conf(after_first, {
            'script.next-press-ms': '1500',
            'card.trace': '/newt-sd/Newt/Cache/Meta',
            'card.slow': '.PTM', 'card.slow.operation': 'card-write', 'card.slow.ms': '120',
        })
        rust_preview.run(binary, after_first, (BACK, *(RIGHT,) * turns, BACK), boot_kind='power-on')
        trace = (after_first / 'card-trace.txt').read_text()
        assert 'stall ' in trace, trace
        ntpe, = (after_first / 'card/Newt/Cache/Meta').glob('*.NPE')
        if u32(ntpe.read_bytes(), 12) != 1:
            return 'idle cutoff during .ntpe lost spine-1 estimate'
        woke = _cold_home_frame(binary, after_first)
        if woke == generic_chapter_home or woke != expected_home:
            return 'idle cutoff during .ntpe dropped deferred .ntci chapter identity'

        # 1b) 120 ms stall during .ntci read after .ntpe already succeeded: pass 2 writes .ntci only.
        after_ntpe = root / 'idle-cutoff-during-ntci'
        shutil.copytree(seed, after_ntpe)
        preview_driver.write_conf(after_ntpe, {
            'script.next-press-ms': '1500',
            'card.trace': '/newt-sd/Newt/Cache/Meta',
            'card.slow': '.NCI', 'card.slow.operation': 'card-read', 'card.slow.ms': '120',
        })
        rust_preview.run(binary, after_ntpe, (BACK, *(RIGHT,) * turns, BACK), boot_kind='power-on')
        trace = (after_ntpe / 'card-trace.txt').read_text()
        assert 'stall ' in trace, trace
        ntpe_tmps = sum(line.startswith('open ') and line.endswith('.PTM')
                        for line in trace.splitlines())
        if ntpe_tmps != 1:
            return f'pass 2 rewrote already-saved .ntpe ({ntpe_tmps} tmp writes)'
        woke = _cold_home_frame(binary, after_ntpe)
        if woke == generic_chapter_home or woke != expected_home:
            return 'idle cutoff during .ntci dropped deferred chapter identity'

        # 1d) Recoverable Back destination sync drop (leaving facts.sync_failed
        # owed while nb*.nrs spine-1 checkpoint IS verified):
        #  - 1d-a: Back still captures exit_metadata; Home idle defers cleanly
        #    while barrier is owed; Power repairs the Home tombstone, clears
        #    the barrier, and flushes spine-1 .ntpe/.ntci.
        #  - 1d-b: Home idle does NOT burn exit_metadata_idle_timeouts while the
        #    barrier is owed; once a Settings save (Time format) clears the
        #    barrier, Home idle immediately publishes spine-1 .ntpe without Power.
        barrier_seed = root / 'owed-barrier-seed'
        shutil.copytree(seed, barrier_seed)
        preview_driver.write_conf(barrier_seed, {'script.next-press-ms': '1500'})
        # Pre-create newt-clock.nrs (so Settings -> Time format opens it existing
        # and settles any owed barrier) and seed a Reading destination.
        rust_preview.run(binary, barrier_seed, (RIGHT, RIGHT, CONFIRM, RIGHT, CONFIRM, BACK, BACK, POWER),
                         boot_kind='power-on')
        assert (barrier_seed / 'card/Newt/State/newt-clock.nrs').is_file()
        shutil.copy2(seed / 'card/Newt/Cache/home.nhp', barrier_seed / 'card/Newt/Cache/home.nhp')
        preview_driver.fresh(barrier_seed)
        (barrier_seed / 'retained.bin').unlink(missing_ok=True)
        barrier_seed_intent = _newest_valid_resume_intent(barrier_seed / 'card/Newt/State/newt-resume.nrs')
        assert barrier_seed_intent is not None and (barrier_seed_intent[1] | barrier_seed_intent[2]) != 0
        barrier_back_step = turns + 1

        barrier_power = root / 'owed-barrier-then-power'
        shutil.copytree(barrier_seed, barrier_power)
        preview_driver.write_conf(barrier_power, {
            'script.next-press-ms': '1500',
            'store.drop': 'card-sync:/newt-sd/Newt/State/newt-resume.nrs',
            'store.drop.press': str(barrier_back_step),
        })
        try:
            _, log = rust_preview.run(binary, barrier_power, (*(RIGHT,) * turns, BACK, POWER), boot_kind='power-on')
        except RuntimeError as error:
            if 'unsettled' in str(error):
                return 'owed recovery barrier spun Home idle (unsettled)'
            raise
        if 'Newt sleep request: resume=0, record=valid' not in log:
            return f'owed barrier + Power did not sleep from Home ({log})'
        barrier_end_intent = _newest_valid_resume_intent(barrier_power / 'card/Newt/State/newt-resume.nrs')
        if barrier_end_intent is None or barrier_end_intent[0] <= barrier_seed_intent[0] \
                or (barrier_end_intent[1], barrier_end_intent[2], barrier_end_intent[3], barrier_end_intent[4]) != (0, 0, 0, 0):
            return f'owed barrier + Power did not persist valid Home tombstone ({barrier_end_intent})'
        ntpe, = (barrier_power / 'card/Newt/Cache/Meta').glob('*.NPE')
        if u32(ntpe.read_bytes(), 12) != 1:
            return f'owed recovery barrier dropped spine-1 .ntpe before Power flush (spine={u32(ntpe.read_bytes(), 12)})'
        if _cold_home_frame(binary, barrier_power, keep_resume=True) != expected_home:
            return 'cold Home wake after owed barrier + Power lost chapter progress'

        # 1d-b: Boot to Home (so finish_first_paint runs load_seen_build() on
        # boot rather than clearing the barrier on Back), open Reading, refuse
        # one sleep (writes Reading intent to newt-resume.nrs and stays in
        # Reading), cross into spine 1, then drop Back's newt-resume.nrs sync.
        # Home idle runs while the barrier stays owed and must not burn
        # exit_metadata_idle_timeouts; Settings -> Time format then commits
        # newt-clock.nrs (clearing the barrier) and Home idle publishes .ntpe.
        barrier_recover = root / 'owed-barrier-settings-recover'
        shutil.copytree(seed, barrier_recover)
        shutil.copy2(barrier_seed / 'card/Newt/State/newt-clock.nrs',
                     barrier_recover / 'card/Newt/State/newt-clock.nrs')
        recover_back_step = turns + 3
        preview_driver.write_conf(barrier_recover, {
            'script.next-press-ms': '1500',
            'card.trace': '/newt-sd/Newt', 'card.trace.time': '1',
            'sleep.refuse_wake': '1',
            'store.drop': 'card-sync:/newt-sd/Newt/State/newt-resume.nrs',
            'store.drop.press': str(recover_back_step),
        })
        _, recover_log = rust_preview.run(
            binary, barrier_recover,
            (BACK, POWER, *(RIGHT,) * turns, BACK, RIGHT, RIGHT, CONFIRM, RIGHT, CONFIRM, BACK),
            boot_kind='power-on',
        )
        assert 'Preview wake arm: refused' in recover_log, recover_log
        recover_trace = (barrier_recover / 'card-trace.txt').read_text().splitlines()
        clock_opens = [i for i, l in enumerate(recover_trace) if ' open ' in l and 'newt-clock.nrs' in l]
        ntpe_tmps = [i for i, l in enumerate(recover_trace) if ' open ' in l and l.endswith('.PTM')]
        assert len(clock_opens) >= 2, recover_trace
        if not ntpe_tmps or ntpe_tmps[0] < clock_opens[-1]:
            return f'owed barrier did not defer .ntpe publication until barrier recovery (clock={clock_opens}, ntpe={ntpe_tmps})'
        ntpe, = (barrier_recover / 'card/Newt/Cache/Meta').glob('*.NPE')
        if u32(ntpe.read_bytes(), 12) != 1:
            return f'owed barrier exhausted idle timeout budget before recovery (spine={u32(ntpe.read_bytes(), 12)})'
        if _cold_home_frame(binary, barrier_recover) != expected_home:
            return 'cold Home wake after barrier recovery on Home lost chapter progress'

        # 2) Sustained >100 ms slow .ntpe read: idle pauses after 2 timeouts (no spin) and prepare_sleep flushes it.
        slow_pause = root / 'idle-slow-pause-then-sleep'
        shutil.copytree(seed, slow_pause)
        preview_driver.write_conf(slow_pause, {
            'script.next-press-ms': '1500',
            'card.trace': '/newt-sd/Newt/Cache', 'card.trace.calls': '1',
            'card.slow': '.NPE', 'card.slow.operation': 'card-read',
            'card.slow.ms': '120', 'card.slow.every': '1',
        })
        try:
            rust_preview.run(binary, slow_pause, (BACK, *(RIGHT,) * turns, BACK, POWER), boot_kind='power-on')
        except RuntimeError as error:
            if 'unsettled' in str(error):
                return 'sustained >100 ms .ntpe stall spun Home idle (unsettled)'
            raise
        trace_lines = (slow_pause / 'card-trace.txt').read_text().splitlines()
        if sum(line.startswith('card-write ') and line.endswith('/home.nhp') for line in trace_lines) != 1:
            return 'slow Meta retries must publish exactly one Home sector'
        ntpe_opens = sum(line.startswith('open ') and line.endswith('.NPE') for line in trace_lines)
        if ntpe_opens > 5:
            return f'sustained >100 ms .ntpe stall spun Home idle ({ntpe_opens} opens)'
        ntpe, = (slow_pause / 'card/Newt/Cache/Meta').glob('*.NPE')
        if u32(ntpe.read_bytes(), 12) != 1:
            return 'prepare_sleep did not flush .ntpe after Home idle paused on slow card'
        if _cold_home_frame(binary, slow_pause) != expected_home:
            return 'cold Home wake after slow-card sleep flush lost chapter progress'

        # 3) Non-cancelled SD refusal drops cleanly without retry-looping.
        refused = root / 'idle-sd-refusal'
        shutil.copytree(seed, refused)
        ntpe_ref, = (refused / 'card/Newt/Cache/Meta').glob('*.NPE')
        before_ntpe = ntpe_ref.read_bytes()
        ptm_name = ntpe_ref.with_suffix('.PTM').name
        preview_driver.write_conf(refused, {
            'script.next-press-ms': '1500',
            'card.trace': '/newt-sd/Newt/Cache/Meta',
            'store.refuse': f'card-write:/newt-sd/Newt/Cache/Meta/{ptm_name}',
        })
        rust_preview.run(binary, refused, (BACK, *(RIGHT,) * turns, BACK), boot_kind='power-on')
        trace_lines = (refused / 'card-trace.txt').read_text().splitlines()
        tmp_attempts = sum(line.startswith('open ') and line.endswith('.PTM')
                           for line in trace_lines)
        if tmp_attempts != 1:
            return f'non-cancelled .ntpe refusal attempted {tmp_attempts} writes (expected 1)'
        if ntpe_ref.read_bytes() != before_ntpe:
            return 'refused .ntpe write unexpectedly updated canonical .NPE bytes'

        # 4) Single-launch stale-reopen: Read interrupts spine-1 .ntpe publish,
        # book reopens in the SAME process and advances to spine 2; spine-1 .ntpe
        # is never written after reopen, and final exit publishes spine 2.
        probe_s2 = root / 'probe-s2'
        turns_to_s2 = None
        for n in range(1, 8):
            shutil.rmtree(probe_s2, ignore_errors=True)
            shutil.copytree(seed, probe_s2)
            _, log = rust_preview.run(binary, probe_s2, (BACK, *(RIGHT,) * (turns + n)), boot_kind='power-on')
            if diag_fields(log).get('actual_spine') == '2':
                turns_to_s2 = n
                break
        assert turns_to_s2 is not None, 'fixture did not cross into spine 2'

        reopen = root / 'stale-reopen'
        shutil.copytree(seed, reopen)
        back_step = 1 + turns + 1
        keys = (BACK, *(RIGHT,) * turns, BACK, *(RIGHT,) * turns_to_s2, BACK)
        preview_driver.write_conf(reopen, {
            'script.next-press-ms': '1500',
            'card.trace': '/newt-sd/Newt/Cache/Meta', 'card.trace.time': '1',
            'card.after_press': str(back_step),
            'card.back': '.NPE', 'card.button': str(BACK),
        })
        rust_preview.run(binary, reopen, keys, boot_kind='power-on')
        trace_lines = (reopen / 'card-trace.txt').read_text().splitlines()
        injected_at = next((i for i, l in enumerate(trace_lines) if ' inject ' in l), None)
        assert injected_at is not None, trace_lines
        ntpe_tmps = [l for l in trace_lines[injected_at:] if ' open ' in l and l.endswith('.PTM')]
        if len(ntpe_tmps) != 1:
            return f'stale spine-1 capture wrote .ntpe before spine-2 exit ({len(ntpe_tmps)} writes)'
        ntpe, = (reopen / 'card/Newt/Cache/Meta').glob('*.NPE')
        if u32(ntpe.read_bytes(), 12) != 2:
            return f'single-launch reopen after interrupted Back left spine {u32(ntpe.read_bytes(), 12)}'

        # 5) Same book and EXACT SAME locator, different sequence: seed a card
        # whose durable checkpoint is spine 1 (seq N) while .ntpe is still
        # spine 0 and home.nhp is intact. Open spine 1, turn right then left
        # back to the exact same locator, and exit via Back (writes seq N+1).
        # Every Home idle publish stalls on home.nhp's open, so the capture
        # is still pending when Read starts. Flipping the seq N+1 slot leaves
        # the card at the same (spine 1, char 0) locator with seq N. A
        # cancelled reopen reloads self.saved to seq N before Home sleep;
        # capture.sequence (N+1) mismatches, so the capture is discarded
        # without writing.
        seq_seed = root / 'same-loc-seq-seed'
        shutil.copytree(after_first, seq_seed)
        seed_ntpe, = (seed / 'card/Newt/Cache/Meta').glob('*.NPE')
        dst_ntpe, = (seq_seed / 'card/Newt/Cache/Meta').glob('*.NPE')
        shutil.copy2(seed_ntpe, dst_ntpe)
        shutil.copy2(seed / 'card/Newt/Cache/home.nhp', seq_seed / 'card/Newt/Cache/home.nhp')
        preview_driver.fresh(seq_seed)
        (seq_seed / 'card-trace.txt').unlink(missing_ok=True)
        (seq_seed / 'retained.bin').unlink(missing_ok=True)
        (seq_seed / 'card/Newt/State/newt-resume.nrs').unlink(missing_ok=True)

        seq_probe = root / 'same-loc-seq-probe'
        shutil.copytree(seq_seed, seq_probe)
        preview_driver.write_conf(seq_probe, {'script.next-press-ms': '1500',
                                              'card.trace': '/newt-sd/Newt', 'card.trace.paint': '1'})
        rust_preview.run(binary, seq_probe, (BACK, RIGHT, LEFT, BACK), boot_kind='power-on')
        probe_nb, = (seq_probe / 'card/Newt/State').glob('nb*.nrs')
        _, next_seq_slot_offset = durable_slot(probe_nb, b'NWTR')
        seq_home_refresh = sum(line.startswith('paint ')
                               for line in (seq_probe / 'card-trace.txt').read_text().splitlines())

        same_loc_reopen = root / 'same-loc-diff-seq-reopen'
        shutil.copytree(seq_seed, same_loc_reopen)
        nb_file, = (same_loc_reopen / 'card/Newt/State').glob('nb*.nrs')
        keys_5 = (BACK, RIGHT, LEFT, BACK, BACK)
        preview_driver.write_conf(same_loc_reopen, {
            'script.next-press-ms': '1500',
            'card.trace': '/newt-sd/Newt', 'card.trace.time': '1',
            'card.after_refresh': str(seq_home_refresh),
            'card.slow': 'home.nhp', 'card.slow.operation': 'card-open',
            'card.slow.press': '4', 'card.slow.ms': '120', 'card.slow.every': '1',
            'card.after_press': '4',
            'card.edit': f'/newt-sd/Newt/State/{nb_file.name}',
            'card.edit.on': '.RCP',
            'card.edit.after_press': '5',
            'card.edit.offset': str(next_seq_slot_offset),
            'card.back': '/Pages/', 'card.button': f'{BACK},{POWER}',
        })
        _, log = rust_preview.run(binary, same_loc_reopen, keys_5, boot_kind='power-on')
        trace = (same_loc_reopen / 'card-trace.txt').read_text()
        assert ' stall ' in trace and ' edit ' in trace and ' inject ' in trace, trace
        if 'Newt sleep request: resume=0, record=valid' not in log:
            return f'same-locator cancelled reopen did not sleep from Home ({log})'
        ntpe, = (same_loc_reopen / 'card/Newt/Cache/Meta').glob('*.NPE')
        if u32(ntpe.read_bytes(), 12) != 0:
            return f'cancelled reopen attached stale capture to different sequence at same locator (spine={u32(ntpe.read_bytes(), 12)})'


def power_press_during_sleep_tail(binary):
    with tempfile.TemporaryDirectory(prefix='newt-sleep-tail-power-') as scratch:
        root = Path(scratch)
        for scenario in ('none', 'release', 'tap', 'tap-bounce'):
            world = root / scenario
            preview_driver.world(binary, world, preview_driver.parse(['--library-fixture', 'healthy']))
            conf = {'script.next-press-ms': '1500'}
            if scenario != 'none':
                conf['sleep.power_edge'] = scenario
            preview_driver.write_conf(world, conf)
            frames, log = rust_preview.run(binary, world, (CONFIRM, CONFIRM, RIGHT, POWER))
            reason = (world / 'exit.txt').read_text()
            if log.count('Newt sleep request:') != 1:
                return f'{scenario}: sleep preparation ran an unexpected number of times'
            if scenario == 'none':
                if reason != 'sleep':
                    return f'{scenario}: expected sleep, got {reason}'
                sleep_frame = frames[-1]
                _, log = rust_preview.run(binary, world, (), boot_kind='deep-sleep')
                expected_page = diag_fields(log).get('actual_character')
                if not expected_page or expected_page == '0':
                    return 'control did not save the second page'
            elif scenario == 'release' and (reason != 'sleep' or frames[-1] != sleep_frame):
                return 'initiating Power release and contact bounce woke the device'
            elif scenario in ('tap', 'tap-bounce'):
                diag = diag_fields(log)
                if reason != 'idle' or len(frames) != 2 or frames[0] != sleep_frame:
                    return f'{scenario}: tail press did not wake exactly once after sleep presentation ({reason})'
                if (diag.get('reader_open'), diag.get('actual_character')) != ('1', expected_page):
                    return f'tail press did not reopen the saved page ({diag})'
                _, cold = rust_preview.run(binary, world, (), boot_kind='power-on')
                if diag_fields(cold).get('actual_character') != expected_page:
                    return 'tail press interrupted the durable checkpoint'


def confirmed_back_home_wake(binary):
    """The tail restart restores Home without inventing page uncertainty."""
    with tempfile.TemporaryDirectory(prefix='newt-wake-home-confirmed-') as scratch:
        world = Path(scratch)
        preview_driver.world(binary, world, preview_driver.parse(['--library-fixture', 'healthy']))
        preview_driver.write_conf(world, {'script.next-press-ms': '1500', 'sleep.power_edge': 'tap'})
        reason, remaining = rust_preview.boot(binary, world, (CONFIRM, CONFIRM, RIGHT, BACK, POWER), 'power-on')
        assert (reason, remaining) == ('restart', []), 'the Power tap must restart from the sleep tail'
        rtc_path = world / 'retained.bin'
        rtc = rtc_path.read_bytes()
        assert tuple(u32(rtc, at) for at in (8, 28, 36, 56, 60)) == (0, 1, 0, 0, 0), \
            'expected an ordinary Home record stamped for a rejected sleep entry'
        progress, = (world / 'card/Newt/State').glob('nb*.nrs')
        saved, slot = durable_slot(progress, b'NWTR')
        spine, character = (u32(saved, slot + at) for at in (40, 44))
        assert character > 0, 'Back must have saved the page turn before restart'

        preview_driver.write_conf(world, {'script.next-press-ms': '1500'})
        warm, log = rust_preview.run(binary, world, (), boot_kind='software')
        diag = diag_fields(log)
        if (diag.get('restored'), diag.get('reader_open')) != ('1', '0'):
            return f'tail restart did not restore Home ({diag})'
        cold, _ = rust_preview.run(binary, world, (), boot_kind='power-on')
        if warm[-1] != cold[-1]:
            return 'warm Home shows a save warning after a confirmed Back save'
        if progress.read_bytes() != saved:
            return 'waking on Home changed the saved progress record'

        # Replay the same restart with input, after observing its idle Home frame.
        rtc_path.write_bytes(rtc)
        _, log = rust_preview.run(binary, world, (BACK,), boot_kind='software')
        diag = diag_fields(log)
        if (diag.get('reader_open'), diag.get('actual_spine'), diag.get('actual_character')) != (
                '1', str(spine), str(character)):
            return f'Read did not reopen the exact saved page ({diag})'
        rtc_path.write_bytes(rtc)
        _, log = rust_preview.run(binary, world, (BACK, RIGHT, POWER), boot_kind='software')
        if 'Newt sleep request: resume=4, record=valid, progress-ready=1, storage-warning=0' not in log:
            return 'the next turn did not checkpoint cleanly after reopening'
        advanced, slot = durable_slot(progress, b'NWTR')
        if (u32(advanced, slot + 40), u32(advanced, slot + 44)) <= (spine, character):
            return 'the next turn did not advance the saved page'


def unconfirmed_back_home_wake(binary):
    """An explicit Back destination warning survives a Home deep-sleep wake."""
    with tempfile.TemporaryDirectory(prefix='newt-wake-home-unconfirmed-') as scratch:
        options = preview_driver.parse(['--library-fixture', 'healthy'])
        keys = (CONFIRM, CONFIRM, RIGHT, BACK)
        conf = {'script.next-press-ms': '1500',
                'store.refuse': 'card-write:/newt-sd/Newt/State/newt-resume.nrs'}
        reference = Path(scratch) / 'failed-back'
        preview_driver.world(binary, reference, options)
        preview_driver.write_conf(reference, conf)
        warned, _ = rust_preview.run(binary, reference, keys)

        world = Path(scratch) / 'failed-back-sleep'
        preview_driver.world(binary, world, options)
        preview_driver.write_conf(world, conf)
        _, log = rust_preview.run(binary, world, (*keys, POWER))
        assert (world / 'exit.txt').read_text() == 'sleep'
        assert 'Newt sleep request: resume=0, record=valid, progress-ready=1, storage-warning=1' in log
        rtc = (world / 'retained.bin').read_bytes()
        assert u32(rtc, 56) == 1 and u32(rtc, 60) & 12 == 8, \
            'the page must be confirmed with only the destination warning retained'
        preview_driver.write_conf(world, {})
        warm, log = rust_preview.run(binary, world, (), boot_kind='deep-sleep')
        diag = diag_fields(log)
        if (diag.get('restored'), diag.get('reader_open')) != ('1', '0'):
            return f'failed destination wake did not restore Home ({diag})'
        cold, _ = rust_preview.run(binary, world, (), boot_kind='power-on')
        assert warned[-1] != cold[-1], 'the failed Back reference must show a warning'
        if warm[-1] != warned[-1]:
            return 'warm Home lost the unconfirmed Back destination warning'


def power_press_yields_optional_sleep_metadata(binary):
    """A physical tap during estimate temp write leaves the durable route ready."""
    import shutil
    with tempfile.TemporaryDirectory(prefix='newt-sleep-tail-yield-', dir=ROOT / '.build') as scratch:
        root = Path(scratch)
        seed = root / 'seed'
        turns, _, _, _ = _chapter_boundary_seed(binary, seed)
        keys = (BACK, *(RIGHT,) * turns)
        probe = root / 'probe'
        shutil.copytree(seed, probe)
        conf = {
            'script.next-press-ms': '1500',
            'card.trace': '/newt-sd/Newt', 'card.trace.calls': '1', 'card.trace.paint': '1',
        }
        preview_driver.write_conf(probe, conf)
        _, reading = rust_preview.run(binary, probe, keys, boot_kind='power-on')
        def locator(log):
            diag = diag_fields(log)
            return diag.get('actual_spine'), diag.get('actual_character')
        expected = locator(reading)
        assert expected[0] == '1' and expected[1] is not None
        home_paint = 1 + sum(line.startswith('paint ')
                             for line in (probe / 'card-trace.txt').read_text().splitlines())
        for scenario in ('reading', 'home'):
            world = root / scenario
            shutil.copytree(seed, world)
            metadata = world / 'card/Newt/Cache/Meta'
            records_before = {path.name: path.read_bytes() for path in metadata.iterdir()}
            wake_conf = conf | {'sleep.wake_on_path': '.PTM', 'sleep.wake_on_operation': 'card-write'}
            if scenario == 'home':
                wake_conf |= {'refresh.press': str(home_paint), 'card.button': str(POWER)}
            preview_driver.write_conf(world, wake_conf)
            _, log = rust_preview.run(binary, world, (*keys, BACK if scenario == 'home' else POWER),
                                      boot_kind='power-on')
            trace = (world / 'card-trace.txt').read_text().splitlines()
            taps = [i for i, line in enumerate(trace) if 'wake-tap ' in line]
            if len(taps) != 1:
                return f'{scenario}: expected one physical tap during a metadata temp write ({len(taps)})'
            later = trace[taps[0] + 1:]
            if any(('card-write ' in line or 'card-rename ' in line)
                   and '/Cache/Meta/' in line for line in later):
                return f'{scenario}: later metadata writes continued after the physical wake tap'
            records_after = {path.name: path.read_bytes() for path in metadata.iterdir()}
            if records_before != records_after:
                return f'{scenario}: cancelled publication changed a record or leaked a temp file'
            resume = 0 if scenario == 'home' else 4
            if log.count(f'Newt sleep request: resume={resume}, record=valid') != 1 \
                    or (world / 'exit.txt').read_text() != 'idle':
                return f'{scenario}: wake failed to restart once to the saved route ({log})'
            intent = _newest_valid_resume_intent(world / 'card/Newt/State/newt-resume.nrs')
            if intent is None or (intent[1:] == (0, 0, 0, 0)) != (scenario == 'home'):
                return f'{scenario}: durable destination changed after wake yield ({intent})'
            if scenario == 'reading' and locator(log) != expected:
                return f'{scenario}: warm wake restored {locator(log)}, expected {expected}'
            preview_driver.fresh(world)
            (world / 'retained.bin').unlink(missing_ok=True)
            preview_driver.write_conf(world, {})
            _, cold = rust_preview.run(binary, world, (BACK,) if scenario == 'home' else (),
                                       boot_kind='power-on')
            if locator(cold) != expected:
                return f'{scenario}: cold boot restored {locator(cold)}, expected {expected}'


def power_press_yields_home_cache_save(binary):
    """A wake while opening Home's cache for repair gives the descriptor back."""
    with tempfile.TemporaryDirectory(prefix='newt-sleep-tail-cache-', dir=ROOT / '.build') as scratch:
        root = Path(scratch)
        world = root / 'seed'
        _chapter_boundary_seed(binary, world)
        path = world / 'card/Newt/Cache/home.nhp'
        original = path.read_bytes()
        damaged = bytes(len(original))
        path.write_bytes(damaged)
        preview_driver.write_conf(world, {
            'card.trace': '/newt-sd/Newt', 'card.trace.calls': '1', 'card.trace.paint': '1',
            'sleep.wake_on_path': 'home.nhp', 'sleep.wake_on_operation': 'card-open',
        })
        _, log = rust_preview.run(binary, world, (POWER,), boot_kind='power-on')
        card_path = '/newt-sd/Newt/Cache/home.nhp'
        trace = (world / 'card-trace.txt').read_text().splitlines()
        tap = f'wake-tap {card_path}'
        if trace.count(tap) != 1:
            return 'did not tap Power during post-paint Home cache open'
        after = trace[trace.index(tap) + 1:]
        # Restart may open the same name before its first Home paint.
        reopened = f'card-open {card_path}'
        before_reopen = after[:after.index(reopened)] if reopened in after else after
        if any(line.endswith(card_path) and line.startswith(('card-fstat ', 'card-read ', 'card-write '))
               for line in before_reopen):
            return 'Home cache inspected or mutated the file after the tap and before reopening'
        if path.read_bytes() != damaged:
            return 'wake during Home cache open changed its bytes'
        if log.count('Newt sleep request: resume=0, record=valid') != 1 \
                or (world / 'exit.txt').read_text() != 'idle':
            return 'wake during Home cache open did not restart once to Home'


def estimate_save_uses_checked_snapshot(binary):
    """The update probe checks the opened name once more after reading its bytes."""
    import shutil
    with tempfile.TemporaryDirectory(prefix='newt-sleep-estimate-', dir=ROOT / '.build') as scratch:
        root = Path(scratch)
        seed = root / 'seed'
        turns, _, _, _ = _chapter_boundary_seed(binary, seed)
        estimate, = (seed / 'card/Newt/Cache/Meta').glob('*.NPE')
        relative = estimate.relative_to(seed / 'card')
        card_path = f'/newt-sd/{relative.as_posix()}'
        keys = (BACK, *(RIGHT,) * turns, POWER)
        for scenario in ('current', 'missing', 'bad-crc', 'unlinked', 'read-error'):
            world = root / scenario
            shutil.copytree(seed, world)
            conf = {
                'script.next-press-ms': '1500',
                'card.trace': '/newt-sd/Newt', 'card.trace.calls': '1', 'card.trace.paint': '1',
            }
            path = world / 'card' / relative
            if scenario == 'missing':
                path.unlink()
            elif scenario == 'bad-crc':
                record = path.read_bytes()
                path.write_bytes(record[:-12] + bytes([record[-12] ^ 1]) + record[-11:])
            elif scenario == 'unlinked':
                conf['card.unlink.on_read'] = card_path
            elif scenario == 'read-error':
                conf |= {'card.slow': card_path, 'card.slow.press': str(len(keys)),
                         'card.slow.ms': '1', 'card.slow.eio': '1'}
            preview_driver.write_conf(world, conf)
            _, log = rust_preview.run(binary, world, keys, boot_kind='power-on')
            if 'Newt sleep request: resume=4, record=valid' not in log:
                return f'{scenario}: estimate probe changed the saved route'
            trace = (world / 'card-trace.txt').read_text().splitlines()
            tail = trace[len(trace) - trace[::-1].index('paint /newt-sd/Newt'):]
            if scenario == 'current':
                probes = tail.count(f'card-stat {card_path}')
                if probes != 2:
                    return f'expected two name checks for the estimate snapshot, observed {probes}'
                if u32(path.read_bytes(), 12) != 1:
                    return 'checked estimate update left the old chapter estimate'
            elif scenario in ('missing', 'bad-crc'):
                if u32(path.read_bytes(), 12) != 1:
                    return f'{scenario}: a confirmed cache miss was not repaired'
            elif scenario == 'unlinked':
                if f'unlinked {card_path}' not in tail or path.exists():
                    return 'a detached estimate descriptor authorized a new publication'
            elif f'read-eio {card_path}' not in tail or path.read_bytes() != estimate.read_bytes():
                return 'an unreadable estimate authorized a new publication'


def dev_usb_sleep_timer_is_opt_in(binary):
    with tempfile.TemporaryDirectory(prefix='newt-sleep-tail-timer-') as scratch:
        for command in ('sleep', 'sleep-timer'):
            world = Path(scratch) / command
            preview_driver.world(binary, world, preview_driver.parse([]))
            (world / 'usb-input.txt').write_text(f'N1 HELLO\nN1 42 1 3 PRESS {command}\n')
            _, log = rust_preview.run(binary, world, ())
            if (world / 'exit.txt').read_text() != 'sleep':
                return f'USB {command} did not enter sleep'
            if ('Preview sleep timer armed' in log) != (command == 'sleep-timer'):
                return f'USB {command} configured the wrong wake source'
            if not re.search(r'^Sleep tail us: [0-9]+ [0-9]+$', log, re.M):
                return f'USB {command} omitted the numeric sleep tail row'


# (case, its controls: (generated firmware file, exact text, replacement))
CASES = [
    (dev_usb_sleep_timer_is_opt_in, []),
    (confirmed_back_home_wake, [
        ('reader_image_boot.rs',
         '            retained_book && self.saved.book != 0 && !report.checkpoint_saved);',
         '            report.restored && self.saved.book != 0 && !report.checkpoint_saved);')]),
    (unconfirmed_back_home_wake, [
        ('reader_image_boot.rs',
         '        self.saves.restore(recovery_bits,',
         '        self.saves.restore(recovery_bits & !8,')]),
    (power_press_during_sleep_tail, [
        ('app_power.rs', 'if power_press.finish() || queued_wake {',
         'if { power_press.finish(); queued_wake } {')]),
    (exact_reopen_repairs_home_estimate, [
        ('reader_book_exit.rs',
         '                    if !self.facts.barrier_owed() {',
         '                    if false && !self.facts.barrier_owed() {')]),
    (power_press_yields_home_cache_save, [
        ('reader_image_home.rs',
         '        Ok(fd) if wake_requested() => {',
         '        Ok(fd) if false && wake_requested() => {')]),
    (estimate_save_uses_checked_snapshot, [
        ('reader_metadata/estimate.rs',
         '    if !store.begin_metadata_read(CACHE_READ_ATTEMPTS) { return false; }\n'
         '    let previous = load(store, digest, POLICY_VERSION);\n'
         '    let fresh = store.finish_metadata_read();\n'
         '    if !fresh { return false; }',
         '    let previous = load(store, digest, POLICY_VERSION);'),
        ('reader_metadata/estimate.rs',
         '    if !fresh { return false; }',
         '    let _ = fresh;')]),
    (power_press_yields_optional_sleep_metadata, [
        ('reader_image_exit.rs',
         'self.deadline.expired() || (self.wake_requested)()',
         '{ let _ = self.wake_requested; self.deadline.expired() }')]),
    (chapter_boundary_home_sleep_preserves_progress, [
        ('reader_image_checkpoint.rs',
         '            self.publish_exit_metadata(home, &budget);',
         '            let _ = &budget;'),
        ('reader_image_app.rs',
         '    fn note_input(&mut self, now: u32) {\n'
         '        self.note_idle_input(now);\n'
         '    }',
         '    fn note_input(&mut self, now: u32) {\n'
         '        self.exit_metadata = None;\n'
         '        self.note_idle_input(now);\n'
         '    }'),
        ('reader_image_exit.rs',
         '        if had_progress { self.clear_exit_metadata(); }',
         '        let _ = had_progress; self.clear_exit_metadata();'),
        ('reader_image_open.rs',
         '        if !session_checkpoint { self.reflow_anchor = None; }\n'
         '        self.closed_exit = ClosedExit::None;',
         '        if !session_checkpoint { self.reflow_anchor = None; }\n'
         '        self.clear_exit_metadata();\n'
         '        self.closed_exit = ClosedExit::None;')]),
    (exit_metadata_idle_interruption_and_refusal, [
        ('reader_image_checkpoint.rs',
         '        if keep {\n'
         '            self.exit_metadata = Some(capture);\n'
         '        }',
         '        if false && keep {\n'
         '            self.exit_metadata = Some(capture);\n'
         '        }'),
        ('reader_exit_metadata.rs',
         '            && self.sequence == sequence',
         '            && { let _ = sequence; true }'),
        ('reader_book_exit.rs',
         '        if self.checkpoint.result().progress == checkpoint::Outcome::Verified',
         '        if checkpoint_verified(self.checkpoint)'),
        ('reader_image_work.rs',
         '        if self.exit_metadata.is_some()\n'
         '            && self.exit_metadata_idle_timeouts < 2\n'
         '            && !home.facts.barrier_owed()',
         '        if self.exit_metadata.is_some()\n'
         '            && self.exit_metadata_idle_timeouts < 2'),
        ('reader_image_work.rs',
         '            if self.exit_metadata_bits() == before && !idle.input_pending() {\n'
         '                self.exit_metadata_idle_timeouts = self.exit_metadata_idle_timeouts.saturating_add(1);\n'
         '            }',
         '            if false && self.exit_metadata_bits() == before && !idle.input_pending() {\n'
         '                self.exit_metadata_idle_timeouts = self.exit_metadata_idle_timeouts.saturating_add(1);\n'
         '            }')]),
    (cold_resume_has_one_progress_scan, [
        ('reader_image_boot.rs',
         '                            |_, saved, _| {\n'
         '                                let Some(peer) = peer else { return Load::Empty; };\n'
         '                                *saved = peer;\n'
         '                                Load::Loaded(())\n'
         '                            }',
         '                            |store, saved, at| selection.load_checkpoint(store, saved, at)')]),
    (cold_resume_refuses_unknown_peer_schema, []),
    (home_from_pre_picture_metadata, [
        ('reader_image_boot.rs',
         '    for policy in [POLICY_VERSION, PRE_PICTURE_POLICY_VERSION] {',
         '    let _ = PRE_PICTURE_POLICY_VERSION;\n    for policy in [POLICY_VERSION] {'),
        ('reader_image_boot.rs',
         '    for policy in [POLICY_VERSION, PRE_PICTURE_POLICY_VERSION] {',
         '    for policy in [PRE_PICTURE_POLICY_VERSION, POLICY_VERSION] {')]),
    (home_cache_v1_policy_and_invalidation, [
        ('reader_image_boot.rs',
         '        home.set_generic_chapter(at.spine);\n        degraded = true;',
         '        home.set_generic_chapter(at.spine);'),
        ('reader_image_home.rs',
         'self.progress_ready && self.recovery.is_none() && !self.saves.unconfirmed()',
         'self.progress_ready && self.recovery.is_none()')]),
    (cold_power_on_at_old_boundary, [
        # Boot asks a durable reopen for its exact page.
        ('reader_image_boot.rs',
         '                policy: boot_restore_policy(durable_checkpoint,\n'
         '                    report.restored.then_some(&boot.record), self.settings),',
         '                policy: if durable { newt_reader_ui::RestorePolicy::ExactPage } '
         'else { boot_restore_policy(durable_checkpoint,\n'
         '                    report.restored.then_some(&boot.record), self.settings) },')]),
    (cold_resume_v011_sd_records, [
        ('reader_image_boot.rs',
         '                        let loaded = self.load_progress(store, trace,\n'
         '                            target.committed_checkpoint().map(|checkpoint| (checkpoint, &mut peer)));',
         '                        let loaded = if power_on { Load::Empty } else { self.load_progress(store, trace,\n'
         '                            target.committed_checkpoint().map(|checkpoint| (checkpoint, &mut peer))) };')]),
    (durable_beats_stale_rtc, [
        # Admitted sleep record overwrites newer durable progress without comparing sequence (#111).
        ('retained_runtime/record.rs',
         '        if expected.durable_present\n'
         '            && progress.supersedes(&retained, record.checkpoint_saved != 0, record.attempted_sequence())\n'
         '        {',
         '        if false && expected.durable_present\n'
         '            && progress.supersedes(&retained, record.checkpoint_saved != 0, record.attempted_sequence())\n'
         '        {'),
        # Superseded warm wake keeps stale RTC's ExactPage policy instead of ColdCheckpoint (#111).
        ('reader_image_boot.rs',
         '            } else if report.durable_progress {\n'
         '                Some(DurableCheckpoint::PageStart)\n',
         '            } else if false && report.durable_progress {\n'
         '                Some(DurableCheckpoint::PageStart)\n')]),
    (warm_fallback_failed_commit_and_storage_faults, []),
    (late_reload_reconciles_stale_pending_recovery, [
        # Reloaded durable progress does not reconcile PendingRecovery before open (#111).
        ('reader_image_open.rs',
         '                self.reconcile_recovery_progress();\n',
         '                let _ = Self::reconcile_recovery_progress;\n')]),
    (lost_ack_then_refused_write_keeps_later_position, [
        # Boot restore drops attempted-sequence provenance and rolls back after lost ack + refusal.
        ('retained_runtime/record.rs',
         '            && progress.supersedes(&retained, record.checkpoint_saved != 0, record.attempted_sequence())',
         '            && progress.supersedes(&retained, record.checkpoint_saved != 0, retained.sequence)'),
        # PendingRecovery late reload drops attempted-sequence provenance and rolls back.
        ('reader_pending_recovery.rs',
         '        if !durable.supersedes(&self.progress, checkpoint_saved, self.attempted_sequence) {',
         '        if !durable.supersedes(&self.progress, checkpoint_saved, self.progress.sequence) {')]),
    (sample_durable_beats_stale_rtc, []),
]


def main():
    binary = preview_binary()
    check_cases(binary, CASES)
    if negative_controls(__file__):
        check_controls(CASES)
        unchecked_peer = rust_preview.control([], optimize=False, dependencies=[
            ('core/src/progress_store.rs',
             'let acknowledged = if self.slots.unknown_schema { Load::Failed } else {',
             'let acknowledged = if false { Load::Failed } else {')])
        assert cold_resume_refuses_unknown_peer_schema(unchecked_peer) is not None
    print(f'PASS: {len(CASES)} durable progress and cold-start flows run the firmware')


if __name__ == '__main__':
    main()
