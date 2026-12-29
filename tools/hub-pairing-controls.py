#!/usr/bin/env python3
# SPDX-License-Identifier: MIT
"""Drive the private Hub pairing firmware in the host preview."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
import runpy
import tempfile
from threading import Event
from types import SimpleNamespace

import hub_preview
from host_common import png_from_pbm
from hub_loopback_fixture import JOIN, SETUP, STATS_WRITE, SYNC, request_boot
from preview_driver import BACK, CONFIRM, DOWN, LEFT, RIGHT, UP, write_conf
import rust_preview

add = SimpleNamespace(**runpy.run_path(str(Path(__file__).with_name('hub-add-controls.py'))))

TIMEOUT = "Connection to Newt Hub timed out. Try again."
CONNECT = "Couldn't connect to Newt Hub. Check your Wi-Fi and try again."
UNAVAILABLE = "Newt Hub isn't available right now. Try again later."
RATE_LIMITED = "Too many tries. Wait a moment and try again."
UNVERIFIED = "Couldn't verify a secure connection to Newt Hub."
PEER_ENDED = "Pairing ended on the other Newt. Try again."
CANCELLED = "Pairing cancelled."

# The host renders the same logical frame that the firmware publishes.
FOOTERS = [
    ('update_ui_hub.rs', '            canvas.paragraph(PAGE_LEFT, PAGE_BODY_TOP + 210, Some(hint), 20, PAGE_WIDTH, PAGE_BOTTOM);\n        })',
     '''            canvas.paragraph(PAGE_LEFT, PAGE_BODY_TOP + 210, Some(hint), 20, PAGE_WIDTH, PAGE_BOTTOM);
            use newt_system_ui::system_footer_shows;
            let editing = focus.is_some();
            assert_eq!([0, 1, 2, 3].map(|slot| system_footer_shows(Some(frame), slot)),
                [true, editing, editing, editing]);
        })'''),
    ('update_ui_hub.rs', '            first\n        })',
     '''            use newt_system_ui::system_footer_shows;
            // Once Same is confirmed, only Back is offered.
            assert_eq!([0, 1, 2, 3].map(|slot| system_footer_shows(Some(frame), slot)),
                same.map_or([true, false, false, false], |same| [true, true, !same, same]));
            first
        })'''),
    ('update_ui_hub.rs',
     '        let buttons = if cancellable { SystemButtons::back_only(b"Back") } else { SystemButtons::none() };\n'
     '        self.paint_hub_notice(board, logical, message, buttons, true, false, false, origin)',
     '''        let buttons = if cancellable { SystemButtons::back_only(b"Back") } else { SystemButtons::none() };
        let res = self.paint_hub_notice(board, logical, message, buttons, true, false, false, origin);
        if res.is_ok() {
            use core::fmt::Write;
            use newt_system_ui::system_footer_shows;
            assert_eq!([0, 1, 2, 3].map(|slot| system_footer_shows(Some(logical), slot)),
                [cancellable, false, false, false]);
            let _ = writeln!(self.log, "Hub online: back={cancellable} msg={}",
                core::str::from_utf8(message).unwrap_or("invalid"));
        }
        res'''),
    ('update_ui_hub.rs',
     '        let buttons = SystemButtons::back_only(b"Back");\n'
     '        self.paint_hub_notice(board, logical, message, buttons, false, false, true, origin)',
     '''        let buttons = SystemButtons::back_only(b"Back");
        let res = self.paint_hub_notice(board, logical, message, buttons, false, false, true, origin);
        if res.is_ok() {
            use core::fmt::Write;
            use newt_system_ui::system_footer_shows;
            assert_eq!([0, 1, 2, 3].map(|slot| system_footer_shows(Some(logical), slot)),
                [true, false, false, false]);
            let _ = writeln!(self.log, "Hub wait: back=true msg={}",
                core::str::from_utf8(message).unwrap_or("invalid"));
        }
        res'''),
]

EDITOR = [
    ('hub_join_setup.rs', '    let code = pair_code::enter(ui, view, frame, events, began)?;',
     '''    let code = pair_code::enter(ui, view, frame, events, began)?;
    {
        use core::fmt::Write;
        let _ = writeln!(ui.bus.log, "Pairing code: {code:06}");
    }
    if code < 1_000_000 { return Ok(b"Code entered."); }'''),
    ('update_ui.rs', '            let full = !self.displayed.valid || (!defer && self.budget.needs_full()) || erase;',
     '''            let full = !self.displayed.valid || (!defer && self.budget.needs_full()) || erase;
            if defer_cleanup {
                use core::fmt::Write;
                let _ = writeln!(self.log, "Code edit full={full}");
            }'''),
]


CONTRACT = ('hub_bootstrap.rs',
    '    let status = state.hub_status(&mut ui.bus.board);\n    let main', '''
    use Action::{Activate, Back, Next, Previous, Read, Sleep};
    fn buttons(back: bool, confirm: Option<&'static [u8]>, prev: Option<&'static [u8]>,
        next: Option<&'static [u8]>) -> [Option<&'static [u8]>; 4] {
        [back.then_some(b"Back"), confirm, prev, next]
    }
    let cases = [
        (HubButtons::Code(None), buttons(true, None, None, None)),
        (HubButtons::Code(Some(0)), buttons(true, Some(b"Select"), Some(b"-"), Some(b"+"))),
        (HubButtons::Code(Some(5)), buttons(true, Some(b"Done"), Some(b"-"), Some(b"+"))),
        (HubButtons::Compare(Some(false)), buttons(true, Some(b"Select"), Some(b"Up"), None)),
        (HubButtons::Compare(Some(true)), buttons(true, Some(b"Select"), None, Some(b"Down"))),
        (HubButtons::Compare(None), buttons(true, None, None, None)),
        (HubButtons::Remove { focus: 0, count: 1, confirmation: false }, buttons(true, Some(b"Select"), None, None)),
        (HubButtons::Remove { focus: 0, count: 3, confirmation: false }, buttons(true, Some(b"Select"), None, Some(b"Down"))),
        (HubButtons::Remove { focus: 1, count: 3, confirmation: false }, buttons(true, Some(b"Select"), Some(b"Up"), Some(b"Down"))),
        (HubButtons::Remove { focus: 2, count: 3, confirmation: false }, buttons(true, Some(b"Select"), Some(b"Up"), None)),
        (HubButtons::Remove { focus: 1, count: 3, confirmation: true }, buttons(true, Some(b"Remove"), None, None)),
        (HubButtons::LegacyRecovery, buttons(true, Some(b"Yes"), None, None)),
    ];
    for (screen, expected) in cases {
        let labels = screen.labels();
        assert_eq!([labels.back, labels.confirm, labels.previous, labels.next], expected);
        for (input, label) in [Back, Activate, Previous, Next].into_iter().zip(expected) {
            assert_eq!(screen.action((input, false)), label.map(|_| input));
            if matches!(input, Previous | Next) {
                let action = if matches!(screen, HubButtons::Code(Some(_))) {
                    Some(if input == Previous { Next } else { Previous })
                } else { label.map(|_| input) };
                assert_eq!(screen.action((input, true)), action);
            }
        }
        assert_eq!(screen.action((Sleep, false)), Some(Sleep));
        assert_eq!(screen.action((Read, false)), None);
        // Every physical button, side rocker included, obeys main's ButtonContract.
        let physical = |input: newt_system_ui::PhysicalInput|
            screen.action((input.system_action(), input.is_vertical())).is_some();
        assert_eq!(screen.contract().verify_physical_dispatch(physical), Ok(()));
        let mut unlabeled_back = screen.contract();
        unlabeled_back.buttons.back = None;
        assert_eq!(unlabeled_back.verify_physical_dispatch(physical),
            Err(newt_system_ui::ContractViolation::UnlabeledHandled(Back)));
    }
    let status = state.hub_status(&mut ui.bus.board);
    let main''')


def editor(scratch):
    binary = rust_preview.control([*add.OBSERVERS, *FOOTERS, *EDITOR, CONTRACT], optimize=False)
    world = scratch / 'editor'
    add.setup_world(binary, world, 1, 0x20)
    write_conf(world, {'press.settle_ms': 200, 'script.next-press-after': 0, 'script.next-press-ms': 200})
    # 0 -> 9 with bottom Previous, 0 -> 1 with bottom Next, 0 -> 1 with
    # side Up, and 0 -> 9 with side Down. The Back revisits the last digit.
    # Ten extra clicks exceed the shell's normal nine-fast-paint budget.
    keys = (LEFT, *[LEFT] * 10, CONFIRM, RIGHT, CONFIRM, UP, CONFIRM,
            DOWN, CONFIRM, CONFIRM, BACK, RIGHT, CONFIRM, RIGHT, CONFIRM)
    log, requests = add.hub_boot(binary, world, JOIN, keys)
    assert 'Pairing code: 911911' in log and not requests, log
    assert log.count('Code edit full=false') == len(keys) - 1, log
    assert 'Code edit full=true' not in log, log
    log, requests = add.hub_boot(binary, world, JOIN, (BACK,))
    assert f'Hub Setup: {CANCELLED}' in log and not requests, log
    print('PASS digit controls, confirmation, Back, footer and fast edits')


def failure_edit(failure, count, *, back=False):
    """Inject a typed result at the joiner's Step 5 read in the real Relay."""
    target = '        let mut body = request.body(self.body).map_err(|_| ABANDONED)?;'
    call = ('            // Each try signs the same body with a fresh Hub challenge.\n'
            '            let result = self.link.call(&mut body, self.reply, self.entropy);')
    wait = 'app_power::delay_ms(120_001);' if back else ''
    return [
        ('hub_pair_exchange.rs', target, '''
        let step_five = matches!(request, PairingRequest::Relay { step: 5, message: None, .. });
        let mut faults = 0;
''' + target),
        ('hub_pair_exchange.rs', call, f'''
            let result = if step_five && faults < {count} {{
                faults += 1;
                {wait}
                Err(HubFailure::{failure})
            }} else {{
                self.link.call(&mut body, self.reply, self.entropy)
            }};'''),
    ]


def seed_peers(binary, world, port, invite):
    main, joiner = world / 'main', world / 'joiner'
    invite(add.setup_world(binary, main, port, 0x10))
    assert 'Sync is on.' in add.hub_boot(binary, main, SETUP)[0]
    invite(add.setup_world(binary, joiner, port, 0x51))
    return main, joiner


def relay_case(server, fixed, world, failure, count, expected, *, back=False):
    control = rust_preview.control([*add.OBSERVERS, *failure_edit(failure, count, back=back)], optimize=False)
    faults = add.EdgeFaults()
    faults.relay_pace = 0.015
    world.mkdir()
    with add.local_hub(server, world, faults) as (port, invite, expire, _):
        main, joiner = seed_peers(fixed, world, port, invite)
        success = expected == add.CONNECTED
        keys = add.SAME if success else (BACK,) if back else ()
        with ThreadPoolExecutor(max_workers=2) as pool:
            joined = pool.submit(add.hub_boot, control, joiner, SETUP, keys)
            add.wait_for_relay(joiner, joined)
            added = pool.submit(add.hub_boot, fixed, main, SETUP, add.SAME if success else ())
            join_log, join_requests = joined.result()
            if not success:
                expire()
            main_log, _ = added.result()
        assert expected in join_log, join_log
        if success:
            assert expected in main_log, main_log
        if back:
            assert '/v1/pairing/cancel' in join_requests, join_requests
    print(f'PASS step 5 {failure}, {expected}')


def enrollment_write(server, fixed, world, step):
    """Drop the response to a write after the pinned Hub has accepted it."""
    committed = Event()
    lost_reply = Event()

    def drop(path, body, reply, status):
        if path == '/v1/roster/commit' and status == 200:
            committed.set()
        if path == '/v1/pairing/relay' and status == 200:
            _, _, (_, number, message), _ = add.decode_cbor(body, 0)[0]
            if number == step and message is not None:
                if step == 10:
                    # Let the main Newt close the relay before the joiner retries.
                    if not committed.wait(timeout=3):
                        return reply
                lost_reply.set()
                return None
        return reply

    faults = add.EdgeFaults()
    faults.relay_pace = 0.02
    world.mkdir()
    with add.local_hub(server, world, faults, after_reply=drop) as (port, invite, expire, _):
        main, joiner = seed_peers(fixed, world, port, invite)
        with ThreadPoolExecutor(max_workers=2) as pool:
            joined = pool.submit(add.hub_boot, fixed, joiner, SETUP, add.SAME)
            add.wait_for_relay(joiner, joined)
            main_log, _ = add.hub_boot(fixed, main, SETUP, add.SAME)
            if step == 11:
                expire()
            join_log, requests = joined.result()
        assert lost_reply.is_set(), (step, main_log, join_log)
        if step == 10:
            assert add.CONNECTED in main_log and add.CONNECTED in join_log, (main_log, join_log)
            assert ('/v1/pairing/relay', 403) in faults.events and '/v1/roster/read' in requests, requests
        else:
            assert 'The other Newt may have been added.' in main_log, main_log
    print(f'PASS recoverable result after lost step {step} write reply')


# Logs the confirmed comparison that choose_same paints before confirm joins Wi-Fi.
CONFIRMED = ('hub_bootstrap.rs', '''                    Action::Activate if same => ui.with_hub_parts(events.control, |board, parts|
                        parts.paint_hub_comparison(board, frame, digits, None, false)).map_err(|_| NOT_READY),''',
    '''                    Action::Activate if same => {
                        let painted = ui.with_hub_parts(events.control, |board, parts|
                            parts.paint_hub_comparison(board, frame, digits, None, false)).map_err(|_| NOT_READY);
                        { use core::fmt::Write; let _ = writeln!(ui.bus.log, "Hub compare: confirmed {}", painted.is_ok()); }
                        painted
                    }''')


def back_after_proof(server, fixed, world):
    fetch = '                fetch_enrollment(\n                    &mut env, identity, attempt,'
    control = rust_preview.control([*add.OBSERVERS, *FOOTERS, CONFIRMED, ('hub_pair_exchange.rs', fetch,
        '                app_power::delay_ms(120_001);\n' + fetch)], optimize=False)
    faults = add.EdgeFaults()
    faults.relay_pace = 0.02
    world.mkdir()
    with add.local_hub(server, world, faults) as (port, invite, _, _):
        main, joiner = seed_peers(fixed, world, port, invite)
        write_conf(joiner, {'script.next-press-default-at': 2})
        with ThreadPoolExecutor(max_workers=2) as pool:
            joined = pool.submit(add.hub_boot, control, joiner, SETUP, (*add.SAME, BACK))
            add.wait_for_relay(joiner, joined)
            main_log, _ = add.hub_boot(fixed, main, SETUP, add.SAME)
            join_log, requests = joined.result()
        assert add.CONNECTED in main_log, main_log
        assert "Setup couldn't be confirmed." in join_log and '/v1/pairing/cancel' not in requests, join_log
        assert 'Hub wait: back=true msg=Now choose Add another Newt on your main Newt.' in join_log, join_log
        assert 'Hub online: back=true msg=Waiting for your main Newt...' in join_log, join_log
        assert 'msg=Finishing setup...' not in join_log, join_log
        # Choosing Same painted the confirmed comparison before the result.
        confirmed = join_log.find('Hub compare: confirmed true')
        assert -1 < confirmed < join_log.find("Hub Setup: Setup couldn't be confirmed."), join_log
    print('PASS Back after possession proof reports unconfirmed setup (with X3 Back footer on Waiting for your main Newt...)')


def reconnect_recovery(binary, server, scratch):
    """Transient Wi-Fi timeouts/rejects and pre-request TLS connect failures
    recover within bounded retries; exhausted retries report honest pending."""
    faults = add.EdgeFaults()
    faults.relay_pace = 0.05
    with add.local_hub(server, scratch, faults) as (port, invite, _, device_grants):
        main = scratch / 'main'
        invite(add.setup_world(binary, main, port, 0x5a))
        # setup_first: join 1=PREPARING, 2=claim, 3=finish_stats (20s DHCP no-address timeout -> retry recovers).
        write_conf(main, {'wifi.join.fail_from': 3, 'wifi.join.fail_count': 1, 'wifi.join.fail_kind': 'no-address'})
        log, reqs = add.hub_boot(binary, main, SETUP)
        assert reqs == ['/v1/setup/first', *STATS_WRITE] and 'Hub Setup: Sync is on. This is your main Newt.' in log, (
            'setup timeout retry failed', reqs, log)

        def pair_with_fault(name, seed, conf):
            joiner = scratch / name
            invite(add.setup_world(binary, joiner, port, seed))
            write_conf(main, conf)
            with ThreadPoolExecutor(max_workers=2) as pool:
                pending = pool.submit(add.hub_boot, binary, joiner, SETUP, add.SAME)
                add.wait_for_relay(joiner, pending)
                m_log, m_reqs = add.hub_boot(binary, main, SETUP, add.SAME)
                j_log, _ = pending.result()
            return m_log, m_reqs, j_log

        # Add 1: join 4=commit(stage+publish), 5=finish_stats (fail 2x -> recover on 3rd).
        m1, r1, j1 = pair_with_fault('joiner1', 0xcd, {'wifi.join.fail_from': 5, 'wifi.join.fail_count': 2, 'wifi.join.fail_kind': 'failed'})
        assert add.CONNECTED in m1 and add.CONNECTED in j1 and r1[-len(STATS_WRITE):] == STATS_WRITE, (r1, m1, j1)
        # Add 2 (Role::Kept -> +1 ensure_kept): join 6=finish_stats fails all 3 -> honest pending, 0 stats HTTP.
        m2, r2, j2 = pair_with_fault('joiner2', 0xac, {'wifi.join.fail_from': 6, 'wifi.join.fail_count': 3})
        assert "Hub Setup: Your Newts are connected. Stats couldn't be confirmed." in m2, (r2, m2)
        assert '/v1/record/read' not in r2 and '/v1/record/cas' not in r2 and add.CONNECTED in j2 and device_grants() == 3, (r2, j2)
        # Add 3: transient drop on commit itself (join 5 after ensure_kept) recovers with 1 commit + stats.
        m3, r3, j3 = pair_with_fault('joiner3', 0x83, {'wifi.join.fail_from': 5, 'wifi.join.fail_count': 1})
        assert add.CONNECTED in m3 and add.CONNECTED in j3 and r3.count('/v1/roster/commit') == 1 and r3[-len(STATS_WRITE):] == STATS_WRITE, (
            'commit retry failed', r3, m3)
        write_conf(main, {'wifi.join.fail_from': 0, 'wifi.join.fail_count': 0})
        assert 'Newt Hub sync: Ok(Desk(Done(Current)))' in add.hub_boot(binary, main, SYNC)[0]

    # Pre-request TLS connect failure in finish_stats (connect #1=/v1/setup/first, #2=finish_stats) recovers.
    tls_dir = scratch / 'tls-connect'
    tls_dir.mkdir()
    with add.local_hub(server, tls_dir, add.EdgeFaults()) as (port2, invite2, _, _):
        main2 = tls_dir / 'main'
        invite2(add.setup_world(binary, main2, port2, 0x33))
        write_conf(main2, {'hub.connect.fail_from': 2, 'hub.connect.fail_count': 1})
        log2, reqs2 = add.hub_boot(binary, main2, SETUP)
        assert reqs2 == ['/v1/setup/first', *STATS_WRITE] and 'Hub Setup: Sync is on. This is your main Newt.' in log2, (
            'pre-request TLS connect retry failed', reqs2, log2)


def reconnect_controls(server, fixed, scratch):
    world = scratch / 'reconnect-pass'
    world.mkdir()
    reconnect_recovery(fixed, server, world)
    print('PASS back-to-back Wi-Fi timeout/reject and pre-request TLS connect recovery')
    controls = [
        ('setup timeout retry failed',
         [('hub_bootstrap.rs', 'const RECONNECT_ATTEMPTS: usize = 3;', 'const RECONNECT_ATTEMPTS: usize = 1;')]),
        ('commit retry failed', [
            ('hub_add.rs',
             'let pass = network_reconnect(ui, state, view, frame, sdk, events, &mut |board, frame, joined, _, duty, facts| {',
             'let pass = network(ui, state, view, frame, sdk, events, NetworkScreen::Keep, &mut |board, frame, joined, _, duty, facts| {'),
            ('hub_add.rs', 'Err(err) => { committed = Err(err); return err != NO_ENTROPY; }', 'Err(err) => { committed = Err(err); return; }'),
            ('hub_add.rs', 'Err(err) if err == NO_ENTROPY => { committed = Err(err); return false; }', 'Err(err) if err == NO_ENTROPY => Err(err),'),
            ('hub_add.rs', '        true\n    });', '    });'),
        ]),
        ('pre-request TLS connect retry failed', [(
            'hub_bootstrap.rs',
            'Err(HubFailure::Connect | HubFailure::Closed | HubFailure::Deadline | HubFailure::Transport)\n                if !offered => false,',
            'Err(HubFailure::Connect | HubFailure::Closed | HubFailure::Deadline | HubFailure::Transport)\n                if false => false,',
        )]),
    ]
    for index, (witness, edits) in enumerate(controls):
        control_bin = rust_preview.control([*add.OBSERVERS, *edits], optimize=False)
        cworld = scratch / f'reconnect-control-{index}'
        cworld.mkdir()
        try:
            reconnect_recovery(control_bin, server, cworld)
        except AssertionError as error:
            assert witness in str(error), f'unexpected failure for reconnect control {index}: {error}'
            print(f'PASS reconnect control ({witness})')
        else:
            raise AssertionError(f'reconnect control ({witness}) was not caught')
    mid_commit_drop_control(server, scratch)


def mid_commit_drop_control(server, scratch):
    """A link drop (NO_ENTROPY) between build_and_stage and publish retries
    only publish on a fresh Wi-Fi join without re-staging."""
    inject = [
        *add.OBSERVERS,
        ('hub_add.rs',
         'let mut staged: Option<(Hash, Hash)> = None;',
         'let mut staged: Option<(Hash, Hash)> = None;\n    let mut builds = 0u32;\n    let mut drop_once = true;'),
        ('hub_add.rs',
         'Ok(built) => { staged = Some(built); built }',
         'Ok(built) => { builds += 1; staged = Some(built); built }'),
        ('hub_add.rs',
         'committed = match exchange::publish(board, frame, joined, duty, facts, identity, publication) {',
         'let res = if core::mem::take(&mut drop_once) { Err(NO_ENTROPY) } else { exchange::publish(board, frame, joined, duty, facts, identity, publication) };\n'
         '        committed = match res {'),
        ('hub_add.rs',
         'let head = committed.map_err(map_err)?;',
         '{ use core::fmt::Write; let _ = writeln!(ui.bus.log, "Hub commit builds={builds}"); }\n'
         '    let head = committed.map_err(map_err)?;'),
    ]

    def run_once(binary, directory):
        directory.mkdir()
        faults = add.EdgeFaults()
        faults.relay_pace = 0.05
        with add.local_hub(server, directory, faults) as (port, invite, _, _):
            main, joiner = seed_peers(binary, directory, port, invite)
            with ThreadPoolExecutor(max_workers=2) as pool:
                pending = pool.submit(add.hub_boot, binary, joiner, SETUP, add.SAME)
                add.wait_for_relay(joiner, pending)
                m_log, m_reqs = add.hub_boot(binary, main, SETUP, add.SAME)
                j_log, _ = pending.result()
        assert add.CONNECTED in m_log and add.CONNECTED in j_log, ('mid-commit drop retry failed', m_log, j_log)
        assert 'Hub commit builds=1' in m_log and m_reqs.count('/v1/roster/commit') == 1, (m_log, m_reqs)

    run_once(rust_preview.control(inject, optimize=False), scratch / 'mid-commit-pass')
    print('PASS mid-commit link drop retries publish once without re-staging')
    broken = rust_preview.control([
        *inject,
        ('hub_add.rs',
         'Err(err) if err == NO_ENTROPY => { committed = Err(err); return false; }',
         'Err(err) if err == NO_ENTROPY => Err(err),'),
    ], optimize=False)
    try:
        run_once(broken, scratch / 'mid-commit-control')
    except AssertionError as error:
        assert 'mid-commit drop retry failed' in str(error), error
        print('PASS reconnect control (mid-commit drop retry failed)')
    else:
        raise AssertionError('mid-commit drop control was not caught')


SYNC_SETTINGS = ('update_ui_hub.rs', '    pub(crate) fn paint_hub_setup',
    '''    pub(crate) fn paint_preview_sync(&mut self, board: &mut Board<'_>, frame: &mut Frame, main: bool)
        -> Result<(), Error> {
        use newt_core::app::{AppState, Screen, SettingsRow, SyncSetup};
        let app = AppState { screen: Screen::Device, row_open: true, settings_row: SettingsRow::Sync,
            sync_setup: if main { SyncSetup::Main } else { SyncSetup::Available },
            list_focus: u8::from(!main), ..AppState::default() };
        self.paint_body(board, Some(frame), 0, false, false, &mut |bar, frame| {
            newt_device_ui::render_device_ui(&app, &newt_device_ui::DeviceInfo::default(), bar, Some(frame), Default::default(),
                None, newt_device_ui::FIRMWARE_BUILD, Default::default(), Default::default(), Default::default());
            true
        })
    }
    #[cfg(feature = "hub")]
    pub(crate) fn paint_hub_setup''')


def render(directory, scratch):
    def parts(call):
        return f'ui.with_parts(|board, parts| parts.{call}).unwrap();'

    frames = [
        ('main-sync-settings', parts('paint_preview_sync(board, frame, true)')),
        ('connecting-to-wifi', 'paint(ui, frame, CONNECTING_WIFI, false);'),
        ('contacting-your-hub', parts('paint_hub_progress(board, frame, CONTACTING_HUB, true)')),
        ('add-another-newt', 'pair_code::show(ui, frame, events.control, 381642).unwrap();'),
        ('joiner-sync-settings', parts('paint_preview_sync(board, frame, false)')),
        ('enter-code-first-digit', parts('paint_hub_code(board, frame, &[0; 6], Some(0), true)')),
        ('enter-code-last-digit', parts('paint_hub_code(board, frame, &[3, 8, 1, 6, 4, 2], Some(5), true)')),
        ('preparing-secure-setup', 'paint(ui, frame, PREPARING, false);'),
        ('connecting-to-main-newt', parts('paint_hub_progress(board, frame, CONNECTING_MAIN, true)')),
        ('compare-numbers-different', parts('paint_hub_comparison(board, frame, [3816, 4275, 9142], Some(false), true)')),
        ('compare-numbers-same', parts('paint_hub_comparison(board, frame, [3816, 4275, 9142], Some(true), true)')),
        ('compare-numbers-confirmed', parts('paint_hub_comparison(board, frame, [3816, 4275, 9142], None, false)')),
        ('cancelling-pairing', parts('paint_hub_progress(board, frame, CANCELLING, false)')),
        ('finishing-setup', parts('paint_hub_progress(board, frame, FINISHING, true)')),
        ('connected', 'paint(ui, frame, CONNECTED, true);'),
        ('hub-unavailable', 'paint(ui, frame, notice(HubFailure::Status(503, false)), true);'),
        ('connection-timeout', 'paint(ui, frame, notice(HubFailure::Deadline), true);'),
        ('connection-failed', 'paint(ui, frame, notice(HubFailure::Connect), true);'),
        ('pairing-cancelled', 'paint(ui, frame, exchange::CANCELLED, true);'),
        ('code-expired', 'paint(ui, frame, exchange::EXPIRED, true);'),
        ('main-pairing-expired', 'paint(ui, frame, MAIN_EXPIRED, true);'),
        ('peer-ended', 'paint(ui, frame, exchange::PEER_ENDED, true);'),
    ]
    directory.mkdir(parents=True, exist_ok=True)
    for index, (name, paint) in enumerate(frames, 1):
        code = '    let status = state.hub_status(&mut ui.bus.board);\n    let main'
        binary = rust_preview.control([*FOOTERS, SYNC_SETTINGS, ('hub_bootstrap.rs', code, f'''
    if ui.generation() < u32::MAX {{
        {paint}
        loop {{ app_power::delay_ms(100); }}
    }}
{code}''')], optimize=False)
        world = scratch / f"preview-{name}"
        add.setup_world(binary, world, 1, 0x20)
        write_conf(world, {'idle.settle_ms': 500})
        request_boot(world, JOIN)
        assert rust_preview.boot(binary, world, (), 'software') == ('idle', [])
        (directory / f'{index:02d}_{name}.png').write_bytes(png_from_pbm((world / 'frame.pbm').read_bytes()))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('hub_server', type=Path)
    parser.add_argument('--previews', type=Path)
    parser.add_argument('--render-only', action='store_true')
    args = parser.parse_args()
    server = args.hub_server.resolve(strict=True)
    hub_preview.use()
    rust_preview.build(build_date='2026-12-01')
    with tempfile.TemporaryDirectory(prefix='hub-pairing-') as tmp:
        scratch = Path(tmp)
        if args.previews:
            render(args.previews, scratch)
        if args.render_only:
            return
        editor(scratch)
        fixed = rust_preview.control(add.OBSERVERS, optimize=False)
        for label, failure, count, expected, back in [
            ('retry-deadline', 'Deadline', 5, add.CONNECTED, False),
            ('retry-transport', 'Transport', 1, add.CONNECTED, False),
            ('exhaust-deadline', 'Deadline', 6, TIMEOUT, False),
            ('exhaust-transport', 'Transport', 6, CONNECT, False),
            ('exhaust-connect', 'Connect', 6, CONNECT, False),
            ('back', 'Transport', 6, CANCELLED, True),
            ('peer-ended', 'Status(403, false)', 1, PEER_ENDED, False),
            ('peer-grant-revoked', 'ChallengeRefused', 1, PEER_ENDED, False),
            ('unavailable', 'Status(503, false)', 1, UNAVAILABLE, False),
            ('rate-limited', 'Status(429, false)', 1, RATE_LIMITED, False),
            ('unverified', 'Unverified', 1, UNVERIFIED, False),
        ]:
            relay_case(server, fixed, scratch / label, failure, count, expected, back=back)
        for step in (10, 11):
            enrollment_write(server, fixed, scratch / f'lost-step-{step}-reply', step)
        back_after_proof(server, fixed, scratch / 'back-after-proof')
        reconnect_controls(server, fixed, scratch)
    print('PASS Hub pairing controls')


if __name__ == '__main__':
    main()
