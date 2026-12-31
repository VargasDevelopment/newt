"""Cold firmware boots with only synthetic SD/NVS and fake radio and HTTP ports."""
import os
from pathlib import Path
import re
import subprocess
import sys
from unittest.mock import patch

from wifi_multi_ui_test import (ADD, FIRST, FORGET, FORGOT, PASSWORD, REMOVE, SAVED, Reader,
                                host_common, preview_driver, rust_preview, settings_row)
from preview_update_test import CHECK
from gate_tier import negative_controls
from hub_loopback_fixture import SYNC, request_boot

HINT = 'newt-net-hint.nrs'
CHECKED = 'Newt update online: result 7, join 1,'
MISSED = 'Check did not follow the visible saved network'
LOST = 'Update routed a surviving slot to setup'
STALE = 'hint did not name the addressed slot and nonce'
RETRIED = 'service failure triggered another radio operation'
ADD_FAILED = 'Add books did not serve on the alternate station'
POWER = 'Hub did not disable power save before each association'
OPEN = 'headless join used an open network'
BUDGET = 'join waits exceeded the shared selection budget'


def credentials(reader):
    return {k: v for k, v in reader.records().items() if k != HINT}


def assert_hint(reader, index):
    # Both A/B generations can be present. Follow-up cold boots also require
    # the firmware to accept the newest record and try it before scanning.
    data = reader.records()[HINT]
    copies = [data[m.start():m.start() + 32] for m in re.finditer(b'NWNH', data)]
    latest = max(copies, key=lambda b: int.from_bytes(b[8:12], 'little'))
    slot = reader.records()['newt-net1.nrs' if index else 'newt-net.nrs']
    start = slot.index(b'NWTN')
    assert latest[12:14] == bytes([1, index]) and latest[16:28] == slot[start+16:start+28], STALE


def pair(reader):
    for name in ('Home', 'Farm'):
        assert SAVED in reader.run(ADD, FIRST, *PASSWORD, name=name, secured=True)


def cold(reader, visible, **fault):
    world = reader.world
    preview_driver.fresh(world)
    for name in ('retained.bin', 'wifi-attempts.txt', 'fixture.conf'):
        (world / name).unlink(missing_ok=True)
    preview_driver.write_conf(world, {
        'wifi.attempts': 1, 'wifi.join': 'not-found', 'telemetry': 'sample',
        'wifi.networks': ';'.join(f'-30,0,{name}' for name in visible),
        **{f'wifi.join.{name}': 'connected' for name in visible}, **fault,
    })


def attempts(reader):
    trace = reader.world / 'wifi-attempts.txt'
    return [line.split() for line in trace.read_text().splitlines()] if trace.exists() else []


def path(reader):
    return [name if step == 'join' else 'scan' for _, _, step, name in attempts(reader) if step != 'disconnect']


def check(reader, binary, *visible, **fault):
    cold(reader, visible, **fault)
    return rust_preview.run(binary, reader.world, CHECK)[1]


def upgrade(reader, binary):
    # The feature-off firmware writes the v0.17.0 single-network format.
    preview_driver.write_conf(reader.world, {'wifi.networks': '-30,0,Home'})
    keys = [*settings_row(7), 1, 5, 1, *(key for buttons, _ in PASSWORD for key in buttons)]
    assert SAVED in rust_preview.run(legacy, reader.world, keys)[1]
    original = credentials(reader)
    assert b'NWTN\x01\0\0\0' in original['newt-net.nrs']
    assert SAVED in reader.run(ADD, FIRST, *PASSWORD, name='Farm', secured=True)
    both = credentials(reader)
    assert original.items() <= both.items()
    for index, away, here in ((0, 'Farm', 'Home'), (1, 'Home', 'Farm'), (0, 'Farm', 'Home')):
        log = check(reader, binary, here)
        assert CHECKED in log and path(reader) == [away, 'scan', here], MISSED
        assert credentials(reader) == both
        assert_hint(reader, index)


def survivor(reader, binary):
    pair(reader)
    assert FORGOT in reader.run(FIRST, FORGET, REMOVE)
    log = check(reader, binary, 'Farm')
    assert 'Newt update online:' in log, LOST
    assert CHECKED in log and path(reader) == ['Farm'], MISSED
    assert_hint(reader, 1)


def service_failure(reader, binary):
    pair(reader)
    log = check(reader, binary, 'Farm', 'Home')
    assert log.count(CHECKED) == 1 and path(reader) == ['Farm'], RETRIED


def hint_loss(reader, binary):
    pair(reader)
    before = credentials(reader)
    hint = reader.state / HINT
    for corrupt in (False, True):
        if corrupt:
            hint.write_bytes(bytes(4096))
        else:
            hint.unlink()
        assert CHECKED in check(reader, binary, 'Home')
        assert path(reader) == ['scan', 'Home'] and before == credentials(reader)
        if not corrupt:
            assert_hint(reader, 0)
        else:
            assert CHECKED in check(reader, binary, "Farm") and before == credentials(reader)


def hint_write_failure(reader, binary):
    pair(reader)
    log = check(reader, binary, 'Home', **{'store.refuse': 'card-write:/newt-sd/Newt/State/' + HINT})
    assert CHECKED in log and path(reader) == ['Farm', 'scan', 'Home']
    assert_hint(reader, 1)


def no_address(reader, binary):
    pair(reader)
    before = reader.records()
    check(reader, binary, 'Home', **{'wifi.join': 'timeout', 'wifi.join.Home': 'timeout', 'idle.settle_ms': 50000, 'script.final-settle-ms': 50000})
    assert path(reader) == ['Farm', 'scan', 'Home'], BUDGET
    times = [int(row[0]) for row in attempts(reader)]
    assert times[1] - times[0] == 6000 and times[-1] - times[0] == 19000, BUDGET
    assert reader.records() == before


def dirty_stop(reader, binary):
    pair(reader)
    before = reader.records()
    check(reader, binary, 'Home', **{'wifi.fail': 'stop'})
    assert path(reader) == ['Farm'] and reader.records() == before


def add_books(reader, binary):
    pair(reader)
    assert CHECKED in check(reader, reader.binary, 'Home')
    cold(reader, ['Farm'])
    request_boot(reader.world, 0x4244_574e)
    with patch.dict(os.environ, NEWT_PREVIEW_ADD_BOOKS='idle'):
        rust_preview.boot(binary, reader.world, [], 'software')
    log = (reader.world / 'serial.log').read_text()
    assert 'ADD_BOOKS_STA ip=192.0.2.1' in log and path(reader) == ['Home', 'scan', 'Farm'], ADD_FAILED
    assert_hint(reader, 1)


def run(case, binary, test_binary=None, witness=None):
    with host_common.native_fixture_root() as world:
        try:
            case(Reader(world, binary, False), test_binary or binary)
        except AssertionError as error:
            if not witness or str(error) != witness:
                raise
        else:
            assert not witness, f'control survived: {witness}'
    print('PASS', case.__name__, witness or '', flush=True)


def control(*edits):
    try:
        return rust_preview.control(edits, optimize=False, multi_wifi=True)
    except subprocess.CalledProcessError as error:
        raise RuntimeError(error.stderr) from error


def controls(binary):
    for file, old, new, case, witness in (
        ('update_mode.rs', 'view.saved.saved = state.networks(&mut ui.bus.board, sdk).count != 0;',
         'let set = state.networks(&mut ui.bus.board, sdk); view.saved.saved = set.saved[..set.count].iter().any(|m| m.index == 0);', survivor, LOST),
        ('update_online_runtime.rs', 'let configured = networks.count != 0;',
         'let configured = networks.saved[..networks.count].iter().any(|m| m.index == 0);', survivor, MISSED),
        ('update_radio/selection.rs', 'radio.state.remember_network(&mut radio.ui.bus.board, self.session, self.target(index));',
         'let _ = index;', upgrade, STALE),
        ('update_radio/selection.rs', 'WifiJoin::Connected => Ok(()),',
         'WifiJoin::Connected => Err(Failure::Disconnected),', service_failure, RETRIED),
        ('update_radio/selection.rs', 'ports.window = Some(window);',
         'ports.window = None;', no_address, BUDGET),
        ('add_books/visit.rs', 'if networks.count == 0 { return None; }',
         'if networks.count != 0 { return None; }', add_books, ADD_FAILED),
    ):
        run(case, binary, control((file, old, new)), witness)


def prepare_hub(reader, binary):
    import hub_preview
    import page_turn_fixtures
    world = reader.world
    subprocess.run([hub_preview.SEEDER, hub_preview.SEED, '1', 'ca', reader.state], check=True)
    key = world / 'nvs/newt_hub/key'
    key.parent.mkdir(exist_ok=True)
    (reader.state / 'newt-hub-sim.provision').rename(key)
    books = world / 'card/Newt/Books'
    books.mkdir(exist_ok=True)
    (books / 'sample.epub').write_bytes(page_turn_fixtures.build_book('s'))
    cold(reader, [])
    assert rust_preview.boot(binary, world, [1, 1, 3, preview_driver.WAIT_MINUTE], 'power-on') == ('idle', [])


def sync(reader, binary, **config):
    prepare_hub(reader, binary)
    cold(reader, ['Home'], **{'idle.settle_ms': 30000, **config})
    request_boot(reader.world, SYNC)
    assert rust_preview.boot(binary, reader.world, [], 'software') == ('restart', [])
    log = (reader.world / 'serial.log').read_text()
    assert 'Newt Hub boot: status active' in log
    return log


def manual_hub(reader, binary):
    pair(reader)
    log = sync(reader, binary, **{'wifi.join.Farm': 'timeout'})
    assert path(reader) == ['Farm', 'scan', 'Home'] and 'call true' in log, MISSED
    rows = attempts(reader)
    assert [ps for _, ps, step, _ in rows if step == 'join'] == ['1', '2'], POWER
    assert int(rows[1][0]) - int(rows[0][0]) == 6000, BUDGET
    assert_hint(reader, 0)


def headless_budget(reader, binary):
    pair(reader)
    log = sync(reader, binary, **{'wifi.join.Farm': 'timeout', 'wifi.join.Home': 'timeout'})
    rows = attempts(reader)
    assert path(reader) == ['Farm', 'scan', 'Home'] and 'call false' in log
    assert [ps for _, ps, step, _ in rows if step == 'join'] == ['1', '2'], POWER
    start = int(rows[0][0])
    assert int(rows[1][0]) - start == 1000 and int(rows[-1][0]) - start == 2500, BUDGET
    assert_hint(reader, 1)


def headless_open(reader, binary):
    reader.add('Home')
    log = sync(reader, binary, **{'wifi.networks': '-30,1,Home'})
    assert 'call false' in log and not attempts(reader), OPEN


def headless_fallback(reader, binary):
    reader.add('Home')
    assert SAVED in reader.run(ADD, FIRST, *PASSWORD, name='Farm', secured=True)
    log = sync(reader, binary, **{'wifi.networks': '-30,1,Home'})
    assert 'call false' in log and path(reader) == ['Farm'], OPEN
    assert_hint(reader, 1)


def hub_tests(binary):
    import hub_preview
    hub = hub_preview.build(multi_wifi=True)
    run(manual_hub, binary, hub)
    # This base has manual boot and visit only. Inject the sleep trigger at
    # the caller boundary, keeping the actual Sync pass and power policy.
    sleep = ('app_startup.rs', 'crate::hub_sync::Trigger::Manual', 'crate::hub_sync::Trigger::Sleep')
    headless = control(sleep)
    run(headless_budget, binary, headless)
    run(headless_open, binary, headless)
    run(headless_fallback, binary, headless)
    if negative_controls(__file__):
        run(headless_open, binary, hub, OPEN)
        limited = control(('hub_sync.rs', 'let configured = networks.count != 0;',
                           'let configured = networks.saved[..networks.count].iter().all(|m| m.index == 0);'))
        run(manual_hub, binary, limited, MISSED)
        broken = control(('hub_entropy.rs', 'ports.disable_power_save();', ''))
        run(manual_hub, binary, broken, POWER)


if __name__ == '__main__':
    legacy = Path(sys.argv[1]) if len(sys.argv) > 1 else rust_preview.build()
    with patch.object(rust_preview, 'FEATURES', (*rust_preview.FEATURES, 'dev-add-books-sta')), \
         patch.object(rust_preview, 'DEPENDENCY_FEATURES', (*rust_preview.DEPENDENCY_FEATURES, 'newt-native-io/dev-add-books-sta')):
        binary = rust_preview.build(multi_wifi=True)
        for case in (upgrade, survivor, service_failure, hint_loss, hint_write_failure,
                     no_address, dirty_stop, add_books):
            run(case, binary)
        if negative_controls(__file__):
            controls(binary)
    if os.environ.get('NEWT_HUB_CHECKOUT'):
        hub_tests(binary)
