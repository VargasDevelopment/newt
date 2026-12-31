// SPDX-License-Identifier: MIT
//! Add books visit lifecycle: separate-boot entry on X3 and in-process audited
//! teardown on A4/ESP32-S3.
#[cfg(any(feature = "dev-usb", feature = "dev-add-books-sta"))]
use core::fmt::Write;
#[cfg(feature = "dev-add-books-sta")]
use core::ffi::CStr;
use newt_c3_board::Board;
use newt_core::{frame::Frame, update_mode_request::UpdateModeRequest, wifi_network_store::workflow::NativeWipe};
use newt_native_io::add_books_network as http;
#[cfg(feature = "dev-usb")]
use newt_native_io::add_books::disk_retries;
use http::Network;
use crate::{app_image::Events, update_ui::TouchContinuity, wifi_secrets::Wipe};
#[cfg(feature = "a4")]
use crate::update_ui::NetworkUi;
#[cfg(not(feature = "a4"))]
use crate::update_ui::ModeUi;
use super::{IDLE_MS, Panel, Session, check_card, screens::Screen, sweep_incoming};
#[cfg(feature = "a4")]
use super::START_CHARGE;
#[cfg(not(feature = "a4"))]
use super::power_ready;

fn wipe_join(join: &mut http::Join) {
    Wipe.wipe(&mut join.password);
    Wipe.wipe(&mut join.qr);
}

#[cfg(feature = "a4")]
fn teardown(
    mut network: Network,
    join: &mut http::Join,
    frame: &mut Frame,
    interrupted: bool,
) -> newt_c3_board::wifi_session::ExitAction {
    network.close_sockets();
    let radio_stopped = network.stop_wifi();
    let driver_wiped = network.clear_driver_config();
    let wifi_deinit = radio_stopped && network.deinit_wifi();
    let (netif_gone, loop_deleted) = if radio_stopped && wifi_deinit {
        let netif_gone = network.destroy_netif();
        let loop_deleted = network.delete_loop();
        // Radio stopped and Wi-Fi driver deinitialized; lower flash fence.
        super::lower_flash_fence();
        (netif_gone, loop_deleted)
    } else {
        (false, false)
    };
    wipe_join(join);
    frame.fill(0);
    let flash_fenced = super::flash_fenced();
    let audit = newt_c3_board::wifi_session::TeardownAudit {
        radio_stopped,
        deinitialized: wifi_deinit && netif_gone && loop_deleted,
        flash_fenced,
        tls_frame_reclaimed: true,
        secrets_wiped: driver_wiped,
        timed_out_dirty: false,
        interrupted_dirty: interrupted,
    };
    let action = newt_c3_board::wifi_session::SessionExit::Network(audit).action();
    network.release(action == newt_c3_board::wifi_session::ExitAction::ReturnInPlace);
    action
}

fn serve_session(
    network: &mut Network,
    session: &mut Session,
    panel: &mut Panel<'_, '_, '_, '_, '_>,
) -> bool {
    let mut idle = false;
    panel.show_join(0);
    loop {
        #[cfg(feature = "a4")]
        if panel.paint_failed || panel.ui.poll_page(true, None, panel.events).is_err() {
            panel.paint_failed = true;
            break;
        }
        if panel.reader_leaves(false) { break; }
        if panel.idle() { idle = true; break; }
        if let Some(request) = network.next() {
            if panel.idle() { idle = true; break; }
            if session.request(&request, panel) { idle = panel.idle(); break; }
        }
    }
    idle
}

#[cfg(not(feature = "a4"))]
#[inline(never)]
pub(crate) fn run(ui: &mut ModeUi<'_>, frame: &mut Frame, events: &mut Events<'_, '_>,
    state: &mut crate::update_state::State,
    #[cfg(feature = "dev-add-books-sta")] sdk: &mut crate::update_native::Sdk,
) -> ! {
    ui.begin_modality();
    let mounted = ui.bus.board.mount_add_books_card().is_ok();
    #[cfg(all(feature = "dev-add-books-sta", not(feature = "multi-wifi")))]
    let mut choice = newt_core::wifi_network_store::workflow::WifiChoice::default();
    #[cfg(all(feature = "dev-add-books-sta", not(feature = "multi-wifi")))]
    let mut password = crate::wifi_secrets::SecretBytes::<64>::empty();
    if mounted {
        // This borrows the existing mount so restoring the clock never
        // prepares folders before a transfer.
        state.restore_clock(&mut ui.bus.board, &mut ui.clock);
        #[cfg(all(feature = "dev-add-books-sta", not(feature = "multi-wifi")))]
        state.restore(&mut ui.bus.board, &mut choice, Some(&mut password), sdk);
    }
    ui.begin_clock();
    let healthy = mounted && check_card();
    let powered = healthy && power_ready(&mut ui.bus.board.hardware_reader());
    #[cfg(all(feature = "dev-add-books-sta", feature = "multi-wifi"))]
    let ip_buf = [0u8; 24];
    #[cfg(all(feature = "dev-add-books-sta", not(feature = "multi-wifi")))]
    let mut ip_buf = [0u8; 24];
    let mut join = http::Join::EMPTY;
    #[cfg(all(feature = "dev-add-books-sta", feature = "multi-wifi"))]
    if powered && let Some(home) = saved_visit(ui, frame, events, state, sdk) {
        restart(home, &mut ui.bus.board)
    }
    #[cfg(any(not(feature = "dev-add-books-sta"), feature = "multi-wifi"))]
    let session = if powered { super::open_network(&mut join) } else { Ok(None) };
    #[cfg(all(feature = "dev-add-books-sta", not(feature = "multi-wifi")))]
    let session = if powered {
        let opened = if choice.saved {
            let ssid = CStr::from_bytes_until_nul(&choice.name).map_or(b"".as_slice(), CStr::to_bytes);
            let pass_len = newt_core::wifi_network_store::workflow::Secret::size(&password);
            let pass = &newt_core::wifi_network_store::workflow::Secret::bytes(&password)[..pass_len];
            super::open_network_sta(ssid, pass, &mut join, &mut ip_buf)
        } else {
            super::open_network(&mut join)
        };
        newt_core::wifi_network_store::workflow::Secret::clear(&mut password, &Wipe);
        opened
    } else {
        newt_core::wifi_network_store::workflow::Secret::clear(&mut password, &Wipe);
        Ok(None)
    };
    let Ok(session) = session else { restart(false, &mut ui.bus.board) };
    let home_requested = if let Some(mut network) = session {
        sweep_incoming();
        #[cfg(not(feature = "dev-add-books-sta"))]
        let mut session = Session::new();
        #[cfg(feature = "dev-add-books-sta")]
        let mut session = {
            let ip = CStr::from_bytes_until_nul(&ip_buf).map_or(b"".as_slice(), CStr::to_bytes);
            let _ = writeln!(ui.bus.log, "ADD_BOOKS_STA ip={}", core::str::from_utf8(ip).unwrap_or(""));
            Session::new(ip)
        };
        let last_activity = ui.bus.board.millis();
        let mut panel = Panel { ui, frame, events, join: &mut join, last_activity, exit: false, confirming: false,
            home_requested: Default::default(), last_battery_poll: last_activity, low_battery: false };
        let idle = serve_session(&mut network, &mut session, &mut panel);
        if network.close().is_err() { restart(panel.home_requested(), &mut panel.ui.bus.board) }
        panel.ui.bus.board.unmount_add_books_card();
        #[cfg(feature = "dev-usb")]
        {
            let (read_retries, write_retries) = disk_retries();
            let _ = writeln!(panel.ui.bus.log, "Newt add books: added {}, sd-retries {}/{}",
                session.added(), read_retries, write_retries);
        }
        wipe_join(panel.join);
        panel.frame.fill(0);
        if !panel.home_requested() {
            panel.show(&Screen::Results { attempts: &session.attempts[..session.count], idle }, false, TouchContinuity::Retire);
            wait_for_books(&mut panel, idle);
        }
        panel.home_requested()
    } else {
        if mounted {
            ui.bus.board.unmount_add_books_card();
        }
        use newt_library_current_ui::AddBooksPage;
        let screen = match (powered, healthy) {
            (true, _) => Screen::NoNetwork,
            (false, true) => Screen::Unstarted(AddBooksPage::Charge),
            (false, false) => Screen::Unstarted(AddBooksPage::Paused),
        };
        let _ = ui.paint_page(frame, false, events.control, TouchContinuity::Retire, false, &screen);
        crate::app_power::delay_ms(if powered { 5000 } else { 3500 });
        false
    };
    restart(home_requested, &mut ui.bus.board)
}

#[cfg(feature = "a4")]
#[inline(never)]
pub(crate) fn run_visit(ui: &mut NetworkUi<'_, '_>, frame: &mut Frame, events: &mut Events<'_, '_>,
    #[cfg(feature = "dev-add-books-sta")] state: &mut crate::update_state::State,
    #[cfg(feature = "dev-add-books-sta")] sdk: &mut crate::update_native::Sdk,
) -> crate::update_mode::Destination {
    // NetworkUi::visit already mounted the card and restored clock choices.
    let mounted = ui.bus.board.sd_mounted();
    #[cfg(all(feature = "dev-add-books-sta", not(feature = "multi-wifi")))]
    let mut choice = newt_core::wifi_network_store::workflow::WifiChoice::default();
    #[cfg(all(feature = "dev-add-books-sta", not(feature = "multi-wifi")))]
    let mut password = crate::wifi_secrets::SecretBytes::<64>::empty();
    #[cfg(all(feature = "dev-add-books-sta", not(feature = "multi-wifi")))]
    if mounted {
        state.restore(&mut ui.bus.board, &mut choice, Some(&mut password), sdk);
    }
    let healthy = mounted && check_card();
    let powered = healthy && ui.read_battery_percent().is_some_and(|percentage| percentage >= START_CHARGE);
    #[cfg(all(feature = "dev-add-books-sta", feature = "multi-wifi"))]
    let ip_buf = [0u8; 24];
    #[cfg(all(feature = "dev-add-books-sta", not(feature = "multi-wifi")))]
    let mut ip_buf = [0u8; 24];
    let mut join = http::Join::EMPTY;
    let opened = if powered {
        #[cfg(all(feature = "dev-add-books-sta", feature = "multi-wifi"))]
        if let Some(home) = saved_visit(ui, frame, events, state, sdk) {
            drain_inputs(ui, events);
            return if home { crate::update_mode::Destination::Home } else { crate::update_mode::Destination::Books };
        }
        #[cfg(any(not(feature = "dev-add-books-sta"), feature = "multi-wifi"))]
        let result = super::open_network_a4(&mut join);
        #[cfg(all(feature = "dev-add-books-sta", not(feature = "multi-wifi")))]
        let result = {
            let opened = if choice.saved {
                let ssid = CStr::from_bytes_until_nul(&choice.name).map_or(b"".as_slice(), CStr::to_bytes);
                let pass_len = newt_core::wifi_network_store::workflow::Secret::size(&password);
                let pass = &newt_core::wifi_network_store::workflow::Secret::bytes(&password)[..pass_len];
                super::open_network_sta_a4(ssid, pass, &mut join, &mut ip_buf)
            } else {
                super::open_network_a4(&mut join)
            };
            newt_core::wifi_network_store::workflow::Secret::clear(&mut password, &Wipe);
            opened
        };
        match result {
            http::OpenResult::Opened(network) => Some(network),
            http::OpenResult::Failed { partial, init_failed } => {
                if let Some(network) = partial {
                    if teardown(network, &mut join, frame, init_failed)
                        != newt_c3_board::wifi_session::ExitAction::ReturnInPlace
                    {
                        restart(false, &mut ui.bus.board)
                    }
                } else {
                    wipe_join(&mut join);
                    frame.fill(0);
                }
                None
            }
        }
    } else {
        #[cfg(all(feature = "dev-add-books-sta", not(feature = "multi-wifi")))]
        newt_core::wifi_network_store::workflow::Secret::clear(&mut password, &Wipe);
        None
    };

    if let Some(mut network) = opened {
        sweep_incoming();
        // Keep Session (~4.5 KB) off the 20 KB reading-loop stack, as UpdateView does.
        #[cfg(not(feature = "dev-add-books-sta"))]
        let session = newt_sdk_heap::Fixed::try_new_with(Session::new);
        #[cfg(feature = "dev-add-books-sta")]
        let session = {
            let ip = CStr::from_bytes_until_nul(&ip_buf).map_or(b"".as_slice(), CStr::to_bytes);
            let _ = writeln!(ui.bus.log, "ADD_BOOKS_STA ip={}", core::str::from_utf8(ip).unwrap_or(""));
            newt_sdk_heap::Fixed::try_new_with(|| Session::new(ip))
        };
        let Some(mut session) = session else {
            let _ = teardown(network, &mut join, frame, true);
            restart(false, &mut ui.bus.board)
        };
        let last_activity = ui.bus.board.millis();
        let mut panel = Panel { ui, frame, events, join: &mut join, last_activity, exit: false, confirming: false,
            home_requested: Default::default(), last_battery_poll: last_activity, low_battery: false,
            shown_join_battery: (false, 0), paint_failed: false };
        let idle = serve_session(&mut network, &mut session, &mut panel);
        // Explicit wipe because a fail-closed restart below never runs Drop.
        session.wipe_token();
        if teardown(network, panel.join, panel.frame, panel.paint_failed)
            != newt_c3_board::wifi_session::ExitAction::ReturnInPlace
        {
            restart(panel.home_requested(), &mut panel.ui.bus.board)
        }
        panel.ui.bus.board.unmount_add_books_card();
        #[cfg(feature = "dev-usb")]
        {
            let (read_retries, write_retries) = disk_retries();
            let _ = writeln!(panel.ui.bus.log, "Newt add books: added {}, sd-retries {}/{}",
                session.added(), read_retries, write_retries);
        }
        if !panel.home_requested() {
            panel.show(&Screen::Results { attempts: &session.attempts[..session.count], idle }, false, TouchContinuity::Retire);
            if panel.paint_failed { restart(false, &mut panel.ui.bus.board) }
            wait_for_books(&mut panel, idle);
            if panel.paint_failed { restart(false, &mut panel.ui.bus.board) }
        }
        let home = panel.home_requested();
        drain_inputs(panel.ui, panel.events);
        if home { crate::update_mode::Destination::Home }
        else { crate::update_mode::Destination::Books }
    } else {
        if mounted {
            ui.bus.board.unmount_add_books_card();
        }
        use newt_library_current_ui::AddBooksPage;
        let screen = match (powered, healthy) {
            (true, _) => Screen::NoNetwork,
            (false, true) => Screen::Unstarted(AddBooksPage::Charge),
            (false, false) => Screen::Unstarted(AddBooksPage::Paused),
        };
        if ui.paint_page(frame, false, events.control, TouchContinuity::Retire, false, &screen).is_err() {
            restart(false, &mut ui.bus.board)
        }
        drain_wait(ui, events, if powered { 5000 } else { 3500 });
        crate::update_mode::Destination::Books
    }
}

#[cfg(feature = "a4")]
fn drain_wait(ui: &mut NetworkUi<'_, '_>, events: &mut Events<'_, '_>, duration_ms: u32) {
    let started = ui.bus.board.millis();
    while ui.bus.board.millis().wrapping_sub(started) < duration_ms {
        if ui.poll_page(true, None, events).is_err() { restart(false, &mut ui.bus.board) }
        drain_inputs(ui, events);
        crate::app_power::delay_ms(25);
    }
    drain_inputs(ui, events);
}

#[cfg(feature = "a4")]
fn drain_inputs(ui: &mut NetworkUi<'_, '_>, events: &mut Events<'_, '_>) {
    while let Some(item) = events.queue.try_receive() {
        match item {
            newt_input_policy::native::QueueItem::Physical(event) => {
                let _ = events.control.consume_physical(event, newt_input_policy::Screen::Other);
            }
            newt_input_policy::native::QueueItem::Synthetic { ticket, .. } => {
                #[cfg(feature = "dev-usb")]
                ui.discard_synthetic(events, ticket);
                #[cfg(not(feature = "dev-usb"))]
                let _ = ticket;
            }
        }
    }
    while ui.take_panel(events).is_some() {}
}

fn wait_for_books(panel: &mut Panel<'_, '_, '_, '_, '_>, idle: bool) {
    let started = panel.now();
    let wait = if idle { 5000 } else { IDLE_MS };
    while panel.now().wrapping_sub(started) < wait {
        #[cfg(feature = "a4")]
        if panel.ui.poll_page(true, None, panel.events).is_err() {
            panel.paint_failed = true;
            break;
        }
        if panel.next_action().is_some() || panel.home_requested() { break; }
        crate::app_power::delay_ms(25);
    }
}

/// B/W pages leave the panel booster on. Power it off and deep-sleep it before
/// the chip resets, even by abort; a failing panel never blocks the restart.
fn restart(home_requested: bool, board: &mut Board<'_>) -> ! {
    #[cfg(feature = "a4")]
    {
        use newt_core::frontlight::{Frontlight, Light};
        // A software restart skips the deep-sleep rail shutdown. Leave NVS alone.
        board.apply(Frontlight::DEFAULT);
    }
    let _ = board.panel_sleep();
    if !home_requested && crate::update_boot::request(board, UpdateModeRequest::BooksAfterAddBooks).is_err() {
        crate::app_power::stop();
    }
    board.restart();
    crate::app_power::stop()
}

/// Only the dev STA build serves on a saved LAN. No saved network keeps the
/// existing SoftAP path. An addressed listener failure never triggers a retry.
#[cfg(all(feature = "dev-add-books-sta", feature = "multi-wifi"))]
fn saved_visit(ui: &mut crate::update_ui::NetworkUi<'_, '_>, frame: &mut Frame,
    events: &mut Events<'_, '_>, state: &mut crate::update_state::State,
    sdk: &mut crate::update_native::Sdk,
) -> Option<bool> {
    use crate::update_radio::{Caller, JoinDuty};
    let networks = state.networks(&mut ui.bus.board, sdk);
    if networks.count == 0 { return None; }
    let mut join = http::Join::EMPTY;
    let mut result = None;
    let mut home = false;
    #[cfg(feature = "a4")]
    let mut clean = true;
    #[cfg(not(feature = "a4"))]
    let clean = true;
    let report = networks.join(ui, state, sdk, Caller::Manual, &mut |ui, _, _, duty| match duty {
        #[cfg(feature = "hub")]
        JoinDuty::Started => {}
        JoinDuty::Wait => crate::app_power::delay_ms(10),
        JoinDuty::Online => Network::with_listener(&mut join, |network, join, ip| {
            let _ = writeln!(ui.bus.log, "ADD_BOOKS_STA ip={}", core::str::from_utf8(ip).unwrap_or(""));
            let Some(mut session) = newt_sdk_heap::Fixed::try_new_with(|| Session::new(ip)) else { return };
            sweep_incoming();
            let last_activity = ui.bus.board.millis();
            let mut panel = Panel { ui, frame, events, join, last_activity, exit: false, confirming: false,
                home_requested: Default::default(), last_battery_poll: last_activity, low_battery: false,
                #[cfg(feature = "a4")] shown_join_battery: (false, 0),
                #[cfg(feature = "a4")] paint_failed: false };
            let idle = serve_session(network, &mut session, &mut panel);
            session.wipe_token();
            home = panel.home_requested();
            #[cfg(feature = "a4")]
            { clean = !panel.paint_failed; }
            result = Some((session, idle));
        }),
    });
    wipe_join(&mut join);
    frame.fill(0);
    if !clean || !sdk.finished(&report.run, true) || report.run.error != 0 {
        restart(home, &mut ui.bus.board)
    }
    ui.bus.board.unmount_add_books_card();
    if !home {
        let last_activity = ui.bus.board.millis();
        let mut panel = Panel { ui, frame, events, join: &mut join, last_activity, exit: false, confirming: false,
            home_requested: Default::default(), last_battery_poll: last_activity, low_battery: false,
            #[cfg(feature = "a4")] shown_join_battery: (false, 0),
            #[cfg(feature = "a4")] paint_failed: false };
        if let Some((session, idle)) = result {
            panel.show(&Screen::Results { attempts: &session.attempts[..session.count], idle }, false, TouchContinuity::Retire);
            wait_for_books(&mut panel, idle);
        } else {
            panel.show(&Screen::NoNetwork, false, TouchContinuity::Retire);
            crate::app_power::delay_ms(5000);
        }
        home = panel.home_requested();
        #[cfg(feature = "a4")]
        if panel.paint_failed { restart(home, &mut panel.ui.bus.board) }
    }
    Some(home)
}
