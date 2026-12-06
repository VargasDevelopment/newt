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
    semantic, = (directory / 'card/Newt/Cache/Meta').glob('*-00000002.ntsm')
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
        (current,) = meta.glob('*-00000002.ntsm')
        (estimate,) = meta.glob('*.ntpe')
        legacy = current.with_name(current.name.replace('-00000002.ntsm', '-00000001.ntsm'))
        current_title = bytearray(current.read_bytes()[:328])
        current_estimate = bytearray(estimate.read_bytes()[:-12])
        assert current_title[:12] == b'NTSM0001\x02\0\0\0'
        assert current_estimate[:12] == b'NTPE0001\x02\0\0\0'

        def cache(path, payload, policy):
            content = bytearray(payload)
            struct.pack_into('<I', content, 8, policy)
            path.write_bytes(content + struct.pack('<II4s', binascii.crc32(content), len(content), b'NTCC'))

        def home():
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
        (current,) = meta.glob('*-00000002.ntsm')
        (estimate,) = meta.glob('*.ntpe')
        legacy = current.with_name(current.name.replace('-00000002.ntsm', '-00000001.ntsm'))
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

        # 4) Title-only book (missing .ntci and missing percent) on a warm Home wake
        # (which carries a restored page-save notice) still writes home.nhp and hits.
        for extra in list(meta.glob('*.ntci')) + list(meta.glob('*.ntpe')):
            extra.unlink()
        for sm in list(meta.glob('*-00000002.ntsm')):
            title_only = bytearray(sm.read_bytes()[:328])
            struct.pack_into('<I', title_only, 12, 0)
            write_rec(sm.with_name(sm.name.replace('-00000002.ntsm', '-00000001.ntsm')), title_only, 1)
            sm.unlink()
        cache_file.unlink(missing_ok=True)
        preview_driver.fresh(d)
        (d / 'retained.bin').unlink(missing_ok=True)
        title_only_ref = rust_preview.run(binary, d, (), boot_kind='power-on')[0][-1]
        preview_driver.fresh(d)
        (d / 'retained.bin').unlink(missing_ok=True)
        rust_preview.run(binary, d, (POWER,), boot_kind='power-on')
        cache_file.unlink(missing_ok=True)
        # Warm Home wake carries retained.bin (no checkpoint_saved), then sleeps from Home.
        preview_driver.fresh(d)
        rust_preview.run(binary, d, (POWER,), boot_kind='deep-sleep')
        if not cache_file.is_file() or cache_file.stat().st_size != 1024:
            return 'title-only book on warm Home wake did not write home.nhp'
        preview_driver.fresh(d)
        (d / 'retained.bin').unlink(missing_ok=True)
        preview_driver.write_conf(d, {'card.trace': '/newt-sd/Newt'})
        hit_title_only, _ = rust_preview.run(binary, d, (), boot_kind='power-on')
        if hit_title_only[-1] != title_only_ref or '/newt-sd/Newt/Cache/Meta/' in (d / 'card-trace.txt').read_text():
            return 'title-only home.nhp did not hit cleanly with zero Meta/ touches'



# (case, its controls: (generated firmware file, exact text, replacement))
CASES = [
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
        ('reader_metadata.rs',
         'pub fn invalidate_home_cache<N: Native>(native: &mut N) -> bool {\n'
         '    matches!(native.unlink(HOME_CACHE_PATH), Ok(()) | Err(newt_native_storage::Error::Missing))\n'
         '}',
         'pub fn invalidate_home_cache<N: Native>(_native: &mut N) -> bool { true }'),
        ('reader_image_boot.rs',
         '    title[0] != 0 && !degraded',
         '    title[0] != 0 && !degraded && !needs_percent && identified'),
        ('reader_image_home.rs',
         '        if !self.progress_ready || self.recovery.is_some() { return; }',
         '        if !self.progress_ready || self.saves.page_unconfirmed() || self.recovery.is_some() { return; }')]),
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
