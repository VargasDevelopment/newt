"""Exercise the opt-in firmware with buttons and raw A4 touch samples.

Each run starts a cold process with only the card and NVS retained. The preview
cipher copies synthetic bytes. These tests make no hardware or GCM claims.
"""
from pathlib import Path
import sys

ROOT = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(ROOT / 'tools'), str(ROOT / 'rust/host/preview')]
import host_common
import preview_driver
import rust_preview
import update_fixtures
from a4_touch_journey_test import SETTINGS_Y, panel_tap
from a4_wifi_keyboard_test import trace_modes
from gate_tier import negative_controls
from preview_update_test import SET_UP_WIFI, settings_row

# Each pair is the physical button sequence and the matching screen tap.
def row(index, *, detail=False):
    return ([5] * index + [1], (220, 180 + 56 * index + (88 if detail else 0)))


ADD, FIRST, SECOND = row(0), row(1), row(2)
TEST, CHANGE, FORGET = (row(i, detail=True) for i in range(3))
CANCEL, REMOVE = row(0, detail=True), row(1, detail=True)
BACK = ([0], (76, 112))
DIGIT = ([1], (60, 495))
SUBMIT = ([4, 2, 1], (468, 711))
PASSWORD = (DIGIT,) * 8 + (SUBMIT,)
JOINED = 'Newt Wi-Fi join: result 1,'
SAVED = 'Newt Wi-Fi network save: record 0'
FORGOT = 'Newt Wi-Fi network forget: record 0'
COLD = 'extra member did not join after cold boot'
PRIVATE = 'DEV FRAME returned a private Wi-Fi screen'
ERASE = 'Forget all left a named Wi-Fi key'


class Reader:
    def __init__(self, world, binary, touch):
        self.world, self.binary, self.touch = world, binary, touch
        update_fixtures.write(world, a4=touch)
        self.state = world / 'card/Newt/State'
        self.keys = world / 'nvs/newt_wifi'
        self.seed = 0

    def run(self, *actions, name='Studio', secured=False, **fault):
        w = self.world
        preview_driver.fresh(w)
        for file in ('retained.bin', 'card-trace.txt'):
            (w / file).unlink(missing_ok=True)
        self.seed += 1
        (w / 'fixture.conf').write_text('')
        preview_driver.write_conf(w, {'wifi.networks': f'-30,{int(not secured)},{name}',
                                      'hub.radio_seed': self.seed, **fault})
        if self.touch:
            taps = [(440, 658), (220, SETTINGS_Y['Wifi']), *(point for _, point in actions)]
            samples = [panel_tap(*point) for point in taps]
            (w / 'touch.txt').write_text(''.join(f'{x} {y} {ms}\n' for x, y, ms in samples))
            keys = list(range(10, 10 + len(samples)))
        else:
            keys = [*settings_row(7), 1, *(k for buttons, _ in actions for k in buttons)]
        _, log = rust_preview.run(self.binary, w, keys)
        assert (w / 'receipt.txt').read_text().splitlines()[-1] == 'ERROR no-frame', PRIVATE
        assert not any(value in log for value in (name, 'Studio', 'Garden', '11111111')), 'Wi-Fi data reached serial'
        self.frame = (w / 'frame.pbm').read_bytes()
        return log

    def add(self, name):
        assert SAVED in self.run(ADD, FIRST, name=name), 'save did not complete'

    def records(self):
        return {p.name: p.read_bytes() for p in (*self.state.glob('newt-net*'), *self.keys.glob('*'))}


def browse(r):
    empty = r.run()
    assert 'Wi-Fi scan:' not in empty and 'Wi-Fi join:' not in empty and not r.records()
    r.add('Studio')
    for actions in ((), (FIRST,), (FIRST, FORGET), (FIRST, FORGET, CANCEL), (SECOND,), (SECOND, ADD)):
        before = r.records()
        log = r.run(*actions)
        assert 'Wi-Fi scan:' not in log and 'Wi-Fi join:' not in log
        assert before == r.records(), 'browse or cancel mutated saved networks'

def legacy_forget(r, legacy):
    def old_run(*actions):
        preview_driver.fresh(r.world)
        (r.world / 'retained.bin').unlink(missing_ok=True)
        preview_driver.write_conf(r.world, {'wifi.networks': '-30,1,Studio'})
        return rust_preview.run(legacy, r.world, [*settings_row(7), 1, *actions])[1]

    assert SAVED in old_run(5, 1)
    original = r.records()
    assert JOINED in r.run(FIRST, TEST)
    assert original.items() <= r.records().items(), 'upgrade rewrote the legacy member'
    r.add('Garden')
    extra = r.records()['extra']
    assert JOINED in old_run(5, 5, 1)
    assert FORGOT in old_run(5, 5, 5, 1)
    before = r.records()
    assert 'key' not in before and before['extra'] == extra
    assert JOINED in r.run(FIRST, TEST), 'legacy Forget hid the surviving member'
    assert r.records() == before, 'Test repaired the legacy tombstone'
    r.add('Studio')
    assert r.records()['extra'] == extra and JOINED in r.run(SECOND, TEST)


def two_keys(r, cold_binary=None):
    r.add('Studio')
    original = r.records()
    r.add('Garden')
    both = r.records()
    assert both['key'] == original['key'] and both['newt-net.nrs'] == original['newt-net.nrs']
    assert len(both['key']) == len(both['extra']) == 32 and both['key'] != both['extra']
    if cold_binary:
        r.binary = cold_binary
    log = r.run(SECOND, TEST)
    assert JOINED in log and 'Wi-Fi scan:' not in log, COLD
    assert both == r.records(), 'restore or repeated Test rewrote stored data'


def change(r):
    r.add('Studio')
    old = r.records()
    path = (FIRST, CHANGE, row(1, detail=True))
    r.run(*path, secured=True)
    r.run(*path, DIGIT, BACK, secured=True, **{'card.trace': 'panel', 'card.trace.panel': 1})
    if r.touch:
        assert trace_modes(r.world)[-1] == 'binary-full', 'password exit needs a full refresh'
    assert old == r.records(), 'password Back changed storage'
    failed = r.run(*path, *PASSWORD, secured=True, **{'wifi.join': 'wrong-password'})
    assert 'Wi-Fi join: result 2,' in failed and r.records() == old, 'failed change replaced the original'
    assert SAVED in r.run(*path, *PASSWORD, secured=True)
    assert b'11111111' in r.records()['newt-net.nrs'] and r.records()['key'] == old['key']


def forget_one(r):
    r.add('Studio')
    r.add('Garden')
    old = r.records()
    r.run(FIRST, FORGET, BACK)
    assert old == r.records()
    assert FORGOT in r.run(FIRST, FORGET, REMOVE)
    assert r.records()['newt-net1.nrs'] == old['newt-net1.nrs']
    assert JOINED in r.run(FIRST, TEST) and 'Wi-Fi scan:' not in r.run(FIRST)


def forget_all(r, erase_binary=None):
    r.add('Studio')
    r.add('Garden')
    before = r.records()
    r.run(row(3), ADD)
    assert before == r.records()
    if erase_binary:
        r.binary = erase_binary
    log = r.run(row(3), FIRST)
    assert not any(r.keys.glob('*')), ERASE
    assert FORGOT in log and 'Wi-Fi join:' not in r.run(FIRST, TEST)


def forget_all_after_empty_card(r):
    # Surviving NVS keys after card slots are empty (e.g. interrupted Forget all key erase or Forget one)
    # must keep Forget all reachable so the reader can finish clearing keys.
    r.add('Studio')
    r.add('Garden')
    assert FORGOT in r.run(FIRST, FORGET, REMOVE)
    assert FORGOT in r.run(FIRST, FORGET, REMOVE)
    assert any(r.keys.glob('*')), 'expected surviving keys after individual Forget'
    log = r.run(FIRST, FIRST)
    assert FORGOT in log and not any(r.keys.glob('*')), 'Forget all unreachable when no saved names remain'
    # Once keys are also gone, Forget all disappears from the empty list.
    assert FORGOT not in r.run(FIRST, FIRST)


def capacity(r):
    for i in range(8):
        r.add(f'Room{i}')
    before = r.records()
    assert 'Wi-Fi scan:' not in r.run(ADD), 'full list started discovery'
    assert r.records() == before
    assert JOINED in r.run(row(6), SECOND, TEST), 'eighth network unreachable on page two'
    assert JOINED in r.run(row(6), row(4), FIRST, TEST), 'previous page did not restore the first member'


def unavailable(r):
    r.add('Studio')
    (r.keys / 'key').write_bytes(b'short')
    before = r.records()
    assert 'Wi-Fi scan:' not in r.run(ADD) and before == r.records(), 'unavailable key silently replaced'
    # Cancel-default Forget all from Unavailable must leave damaged records untouched on Cancel,
    # then recover cleanly when confirmed so the reader can save networks again.
    r.run(FIRST, ADD)
    assert before == r.records(), 'cancelling Forget all from Unavailable mutated storage'
    log = r.run(FIRST, FIRST)
    assert FORGOT in log and not any(r.keys.glob('*')), 'Forget all from Unavailable did not clear damaged credentials'
    r.add('Studio')
    assert JOINED in r.run(FIRST, TEST)


def no_replacement(r):
    r.add('Studio')
    before = r.records()
    for path, name in (((ADD, FIRST), 'Studio'), ((FIRST, CHANGE, REMOVE), 'Garden')):
        log = r.run(*path, name=name)
        assert 'Wi-Fi join:' not in log and before == r.records(), 'Add or Change replaced the wrong member'


def last_used(r):
    r.add('Studio')
    r.add('Garden')
    hint = r.records()['newt-net-hint.nrs']
    failed = r.run(FIRST, TEST, **{'wifi.join': 'not-found'})
    assert 'Wi-Fi join: result 3,' in failed and r.records()['newt-net-hint.nrs'] == hint
    assert JOINED in r.run(FIRST, TEST) and r.records()['newt-net-hint.nrs'] != hint


def stale_tap(r):
    r.add('Studio')
    r.run(FIRST)
    detail = r.frame
    log = r.run(FIRST, TEST, **{'touch.queue': 3})
    assert 'Wi-Fi join:' not in log and r.frame == detail, 'tap crossed into the new detail page'


def quick_start(r):
    # With no Newt directory, setup restarts from the first-run wizard.
    (r.world / 'card/Newt/State').rmdir()
    (r.world / 'card/Newt/Update').rmdir()
    (r.world / 'card/Newt').rmdir()
    preview_driver.write_conf(r.world, {'wifi.networks': '-30,1,Studio'})
    _, log = rust_preview.run(r.binary, r.world, [*SET_UP_WIFI, 1, 5, 1])
    assert SAVED in log and log.count('Newt update online: result') == 1, 'Quick Start missed its one Check'


def unconfirmed(r):
    r.add('Studio')
    log = r.run(FIRST, CHANGE, row(1, detail=True), *PASSWORD, secured=True,
                **{'store.drop': 'card-sync:/newt-sd/Newt/State/newt-net.nrs'})
    assert 'Wi-Fi network save: record 2' in log and SAVED not in log, 'failed sync was not unconfirmed'


def private_detail(r, broken):
    r.add('Studio')
    r.binary = broken
    r.run(FIRST)


def controls(binary):
    for file, old, new, case, witness in (
        ('update_ui.rs', 'let frame = if private { None } else { logical };',
         'let frame = logical;', private_detail, PRIVATE),
        ('update_keys.rs', 'self.backend.read_blob(key,output)',
         'if key == EXTRA_KEY_NAME { BlobRead::Missing } else { self.backend.read_blob(key,output) }',
         two_keys, COLD),
        ('update_keys.rs', 'self.backend.erase_key(name)', 'self.backend.erase_key(KEY_NAME)', forget_all, ERASE),
    ):
        broken = rust_preview.control([(file, old, new)], optimize=False, multi_wifi=True)
        with host_common.native_fixture_root() as world:
            try:
                case(Reader(world, binary, False), broken)
            except AssertionError as error:
                if str(error) != witness:
                    raise
            else:
                raise AssertionError(f'control passed: {witness}')
        print('PASS control:', witness)


def main():
    for touch in (False, True):
        binary = rust_preview.build(a4=touch, multi_wifi=True)
        for case in (browse, two_keys, change, forget_one, forget_all, forget_all_after_empty_card,
                     capacity, unavailable, unconfirmed,
                     no_replacement, last_used, stale_tap if touch else quick_start):
            with host_common.native_fixture_root() as world:
                case(Reader(world, binary, touch))
            print('PASS', 'A4' if touch else 'X3', case.__name__)
        if not touch:
            legacy = Path(sys.argv[1]) if len(sys.argv) > 1 else rust_preview.build()
            with host_common.native_fixture_root() as world:
                legacy_forget(Reader(world, binary, False), legacy)
            print('PASS X3 legacy Forget and re-entry')
        if not touch and negative_controls(__file__):
            controls(binary)


if __name__ == '__main__':
    main()
