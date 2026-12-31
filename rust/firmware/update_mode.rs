// SPDX-License-Identifier: MIT
//! Shared network queue/dispatch/paint loop. The caller lends
//! the already-placed view; this module never moves a filled secret owner.
#![forbid(unsafe_code)]
use core::fmt::Write;
use crate::{app_image::Events, app_runtime::run_loop::ImageError, update_install::Installer,
    update_native::Sdk, update_radio::{self, Ports, WifiJoinReport},
    update_runtime::{self, FlashFence, UpdateView}, update_state::State, update_ui::{NetworkUi, TouchContinuity},
    wifi_secrets::Wipe};
use newt_core::{frame::{Frame, INPUT_CAPS, InteractionModality}, update_card::{self, slot_installer::InstallIssue},
    update_manifest::UpdateKind, update_mode_request::UpdateModeRequest,
    wifi_network_store::workflow::WifiChoice};
#[cfg(not(feature = "multi-wifi"))]
use newt_core::wifi_network_store::workflow::WifiCommit;
use newt_device_ui::update::{self, UpdateIntent};
use newt_native_io::{UpdateDirectory, UpdateFiles};

pub(crate) const INACTIVITY_MS: u32 = 10 * 60 * 1000;

/// Required actual HTTPS/frame/download composition, still an explicit join
/// until its concrete implementation exists. There is no unavailable or
/// no-op implementation with which entry could silently enable Check.
pub trait Online {
    fn check(&mut self, ui: &mut NetworkUi<'_, '_>, state: &mut State, view: &mut UpdateView<'_>,
        logical: &mut Frame, sdk: &mut Sdk, events: &mut Events<'_, '_>) -> Result<(), ImageError>;
}

pub enum Destination {
    Caller,
    Home,
    #[cfg(feature = "a4")]
    Books,
    #[cfg(all(feature = "a4", feature = "hub"))]
    HubSync(newt_core::update_mode_request::HubSyncResult),
}

/// A separate boot has no caller to repaint. Only a clean session may
/// hand the input queue, frame and clock back to the reading loop.
#[cfg_attr(not(feature = "a4"), inline(always))]
pub fn run_boot(ui: &mut NetworkUi<'_, '_>, state: &mut State, view: &mut UpdateView<'_>, logical: &mut Frame,
    sdk: &mut Sdk, events: &mut Events<'_, '_>, request: UpdateModeRequest, card_ready: bool,
    online: &mut impl Online,
) -> ! {
    run_started(ui, state, view, logical, sdk, events, request, card_ready, online);
    // A retained request has no suspended reading loop to resume.
    leave(ui, view, Some(logical), sdk, events, "Newt")
}

pub(crate) fn run_started(ui: &mut NetworkUi<'_, '_>, state: &mut State, view: &mut UpdateView<'_>, logical: &mut Frame,
    sdk: &mut Sdk, events: &mut Events<'_, '_>, request: UpdateModeRequest, card_ready: bool,
    online: &mut impl Online,
) -> Destination {
    #[cfg(feature = "sim-trace")]
    ui.trace_stack();
    let mut installer = Installer::new();
    view.quick_start = request == UpdateModeRequest::QuickStartWifi;
    if update_runtime::needs_card_offers(request) { scan_offers(ui, view, card_ready); }
    #[cfg(feature = "multi-wifi")]
    if request == UpdateModeRequest::Update {
        view.saved.saved = state.networks(&mut ui.bus.board, sdk).count != 0;
    }
    #[cfg(not(feature = "multi-wifi"))]
    {
        let report = state.restore(&mut ui.bus.board, &mut view.saved, None, sdk);
        let _ = writeln!(ui.bus.log, "Newt Wi-Fi network restore: record {}, network {}, key {}, opened {}",
            report.record as u8, u8::from(report.network), report.key as u8, u8::from(report.opened));
    }
    #[cfg(all(feature = "hub", feature = "dev-usb"))]
    { ui.saved_hub = state.saved_hub(&mut ui.bus.board); }
    #[cfg(all(feature = "a4", feature = "dev-usb"))]
    let generation = ui.generation();
    let first = update_runtime::open_requested_page(view, request);
    #[cfg(feature = "multi-wifi")]
    if first == Some(UpdateIntent::Reload) { state.saved_networks(&mut ui.bus.board, view, sdk); }
    let initialized = if first == Some(UpdateIntent::Scan) { scan_networks(ui, view, logical, sdk, events) }
        else { ui.paint_retiring(view, Some(logical), sdk.flash_fenced_for_wifi(), events.control).map_err(ImageError::from) };
    if initialized.is_err() { interrupted(ui, view, logical, sdk, events); }
    #[cfg(all(feature = "a4", feature = "dev-usb"))]
    ui.render_returned(true, generation);
    let mut last_press = ui.bus.board.millis();
    let destination = 'session: loop {
        if ui.poll(view, Some(logical), events).is_err() { interrupted(ui, view, logical, sdk, events); }
        let before = ui.generation();
        let mut synthetic = false;
        #[cfg(feature = "touch-ui")]
        let mut coalesced: u8 = 0;
        loop {
            let (action, side, source) = match ui.next_action(view, Some(logical), events, &mut synthetic) {
                Ok(Some((action, side, physical))) => (action, side, physical.then_some(InteractionModality::ButtonNavigation)),
                Ok(None) => {
                    use newt_input_policy::touch_dispatch::PanelAction;
                    let tap = match ui.take_panel(events) {
                        Some(PanelAction::Tap(tap)) => tap,
                        Some(PanelAction::Home) => break 'session Destination::Home,
                        #[cfg(feature = "touch-ui")]
                        None if coalesced != 0 => {
                            coalesced = 0;
                            if ui.paint(view, Some(logical), sdk.flash_fenced_for_wifi(), events.control,
                                TouchContinuity::Preserve, true).is_err() {
                                interrupted(ui, view, logical, sdk, events);
                            }
                            continue;
                        }
                        None => break,
                    };
                    let Some(action) = newt_input_policy::touch_dispatch::action_with_selection(tap, |index|
                        update::select_update_row(view, index)) else { continue; };
                    (action, false, Some(InteractionModality::TouchDirect))
                }
                Err(_) => interrupted(ui, view, logical, sdk, events),
            };
            last_press = ui.bus.board.millis();
            // An in-place repaint on the same interactive page keeps every target
            // in place, so taps queued behind it stay live rather than expiring unseen.
            let page_before = INPUT_CAPS.touch.is_some().then(|| update::page_key(view)).flatten();
            if page_before.is_some() { ui.hold_touch(events.control); } else { ui.suspend_touch(events.control); }
            let navigable = matches!(view.page, update::UpdatePage::List | update::UpdatePage::Networks | update::UpdatePage::Password);
            // A Back tap can return from a page with no cursor to a list that has one.
            let modality_changed = INPUT_CAPS.touch_first() && source.is_some_and(|source| {
                (source == InteractionModality::TouchDirect || navigable) && ui.observe(source, action)
            });
            let mut intent = update::dispatch_update(view, action, side, &Wipe);
            #[cfg(feature = "touch-ui")]
            let owed = core::mem::take(&mut coalesced);
            #[cfg(feature = "touch-ui")]
            if intent == UpdateIntent::None && (modality_changed || owed != 0) { intent = UpdateIntent::Repaint; }
            #[cfg(not(feature = "touch-ui"))]
            if intent == UpdateIntent::None && modality_changed { intent = UpdateIntent::Repaint; }
            let same_page = page_before.is_some() && update::page_key(view) == page_before;
            // Taps already queued on the same Password geometry share one repaint so
            // burst typing never falls behind blocking refreshes and overflows the queue.
            #[cfg(feature = "touch-ui")]
            if INPUT_CAPS.touch.is_some() && same_page && view.page == update::UpdatePage::Password
                && !synthetic && source == Some(InteractionModality::TouchDirect)
                && intent == UpdateIntent::Repaint && owed < 16 && events.queue.panel_pending()
            {
                coalesced = owed + 1;
                ui.resume_touch(events.control);
                continue;
            }
            let result = match intent {
                UpdateIntent::None => {
                    ui.resume_touch(events.control);
                    Ok(())
                }
                UpdateIntent::Exit => break 'session Destination::Caller,
                UpdateIntent::Repaint => {
                    let continuity = if same_page { TouchContinuity::Preserve } else { TouchContinuity::Retire };
                    let defer_cleanup = same_page && view.page == update::UpdatePage::Password;
                    ui.paint(view, Some(logical), sdk.flash_fenced_for_wifi(), events.control, continuity, defer_cleanup)
                        .map_err(ImageError::from)
                }
                #[cfg(feature = "multi-wifi")]
                UpdateIntent::Reload => {
                    state.saved_networks(&mut ui.bus.board, view, sdk);
                    ui.paint_retiring(view, Some(logical), sdk.flash_fenced_for_wifi(), events.control).map_err(ImageError::from)
                }
                UpdateIntent::Scan => scan_networks(ui, view, logical, sdk, events),
                UpdateIntent::Network => {
                    #[cfg(feature = "multi-wifi")]
                    let changed = connect(ui, state, view, logical, sdk, events);
                    #[cfg(not(feature = "multi-wifi"))]
                    let changed = change_network(ui, state, view, logical, sdk, events);
                    if changed.is_ok() { intent = update::check_after_save(view); }
                    changed
                }
                _ => Ok(()),
            };
            if result.is_err() { interrupted(ui, view, logical, sdk, events); }
            if intent == UpdateIntent::Join && connect(ui, state, view, logical, sdk, events).is_err() {
                interrupted(ui, view, logical, sdk, events);
            }
            if intent == UpdateIntent::Check {
                if online.check(ui, state, view, logical, sdk, events).is_err() {
                    interrupted(ui, view, logical, sdk, events);
                }
                discard_actions(ui, view, logical, sdk, events, &mut synthetic);
                last_press = ui.bus.board.millis();
            }
            if intent != UpdateIntent::Install { continue; }
            let issue = match installer.install(ui, view, logical, events, sdk.flash_fenced_for_wifi()) {
                Ok(issue) => issue,
                Err(_) => interrupted(ui, view, logical, sdk, events),
            };
            if issue == InstallIssue::None {
                let into = update::focused_offer(view).map(|index| &view.offers[index]);
                let into = match into {
                    Some(offer) if offer.manifest.kind == UpdateKind::Firmware => match offer.name {
                        update_card::FirmwareName::Eego => "EEGO",
                        update_card::FirmwareName::CrossInk => "CrossInk",
                        update_card::FirmwareName::CrossPoint => "CrossPoint",
                        update_card::FirmwareName::Unknown => "the other firmware",
                    },
                    _ => "the new Newt",
                };
                use newt_c3_board::wifi_session::{ExitAction, SessionExit};
                match SessionExit::OtaActivation.action() {
                    ExitAction::MandatoryReboot => leave(ui, view, Some(logical), sdk, events, into),
                    _ => crate::app_power::stop(),
                }
            }
            discard_actions(ui, view, logical, sdk, events, &mut synthetic);
            last_press = ui.bus.board.millis();
        }
        ui.render_returned(synthetic, before);
        if ui.bus.board.millis().wrapping_sub(last_press) >= INACTIVITY_MS {
            break Destination::Caller;
        }
        crate::app_power::delay_ms(10);
    };
    #[cfg(feature = "a4")]
    {
        view.clear_secrets(&Wipe);
        sdk.audit.interrupted_dirty |= installer.selection_unconfirmed;
        if sdk.exit_action() == newt_c3_board::wifi_session::ExitAction::ReturnInPlace {
            return destination;
        }
    }
    #[cfg(not(feature = "a4"))]
    let _ = destination;
    leave(ui, view, Some(logical), sdk, events, "Newt")
}

// A failed paint or input read cannot hand a trustworthy page back to the caller.
#[cfg_attr(not(feature = "a4"), inline(always))]
fn interrupted(ui: &mut NetworkUi<'_, '_>, view: &mut UpdateView<'_>, logical: &Frame,
    sdk: &mut Sdk, events: &mut Events<'_, '_>,
) -> ! {
    #[cfg(feature = "a4")]
    {
        sdk.audit.interrupted_dirty = true;
        if sdk.exit_action() != newt_c3_board::wifi_session::ExitAction::FallbackRestart {
            crate::app_power::stop();
        }
    }
    leave(ui, view, Some(logical), sdk, events, "Newt")
}

fn discard_actions(ui: &mut NetworkUi<'_, '_>, view: &UpdateView<'_>, logical: &Frame, sdk: &mut Sdk,
    events: &mut Events<'_, '_>, synthetic: &mut bool,
) {
    loop {
        match ui.next_action(view, Some(logical), events, synthetic) {
            Ok(Some(_)) => (), Ok(None) => break,
            // There is no reader/secret transition in queue retirement. A
            // native observation failure stops before another action runs.
            Err(_) => { let _ = sdk; crate::app_power::stop(); }
        }
    }
}

fn scan_offers(ui: &mut NetworkUi<'_, '_>, view: &mut UpdateView<'_>, card_ready: bool) {
    view.card_ready = card_ready;
    view.official_return = update::ReturnOffer::None;
    let channel = ui.clock.test_builds();
    if card_ready {
        ui.bus.board.with_optional_sd_io(|board, io| {
            let mut files = UpdateFiles::new(io); let mut directory = UpdateDirectory::new(io);
            let mut scratch = [0; newt_core::update_manifest::MAX_BYTES + 1];
            let source = board.with_image_partitions(true, |slots| {
                let source = update_runtime::running_identity(slots);
                update_runtime::scan_offers(view, card_ready, &mut files, &mut directory, slots, &mut scratch);
                source
            });
            view.official_return = crate::update_download::official_return::Store::new(io)
                .restore(&source, &view.offers[0].manifest, channel)
                .map(update::ReturnOffer::Offered).unwrap_or_default();
        });
        return;
    }
    // Frozen card-ready=false skips offers. Slot/rollback observations still
    // use actual partitions; there is no fake Files provider or mount retry.
    ui.bus.board.with_image_partitions(true, |slots| update_runtime::scan_target(view, slots));
}

fn scan_networks(ui: &mut NetworkUi<'_, '_>, view: &mut UpdateView<'_>, logical: &mut Frame,
    sdk: &mut Sdk, events: &mut Events<'_, '_>,
) -> Result<(), ImageError> {
    ui.paint_retiring(view, Some(logical), sdk.flash_fenced_for_wifi(), events.control)?;
    ui.trace_heap("wifi-before")?;
    let report = update_radio::scan_wifi_networks(view, sdk);
    let _ = writeln!(ui.bus.log, "Newt Wi-Fi scan: error {}, heard {}, listed {}, start-ms {}, scan-ms {}, stop-ms {}, fenced-opens {}, fenced-writes {}",
        report.run.error, report.heard, view.network_count, report.run.start_ms, report.scan_ms,
        report.run.stop_ms, report.run.fenced_opens, report.run.fenced_writes);
    if !sdk.finished(&report.run, true) { leave(ui, view, Some(logical), sdk, events, "Newt"); }
    ui.trace_heap("wifi-stopped")?;
    ui.paint_retiring(view, Some(logical), sdk.flash_fenced_for_wifi(), events.control)?;
    Ok(())
}

#[cfg(not(feature = "multi-wifi"))]
fn change_network(ui: &mut NetworkUi<'_, '_>, state: &mut State, view: &mut UpdateView<'_>, logical: &mut Frame,
    sdk: &mut Sdk, events: &Events<'_, '_>,
) -> Result<(), ImageError> {
    ui.paint_retiring(view, Some(logical), sdk.flash_fenced_for_wifi(), events.control)?;
    let report = state.change(&mut ui.bus.board, view, sdk);
    // Wi-Fi-only boots skip the offer scan. Use the mount after this save attempt.
    if report.record == WifiCommit::NotSaved { view.card_ready = ui.bus.board.sd_mounted(); }
    let _ = writeln!(ui.bus.log, "Newt Wi-Fi network {}: record {}, key-written {}, key {}",
        if view.forgetting { "forget" } else { "save" }, report.record as u8,
        u8::from(report.key_written), report.key as u8);
    ui.paint_retiring(view, Some(logical), sdk.flash_fenced_for_wifi(), events.control)?;
    Ok(())
}

fn connect(ui: &mut NetworkUi<'_, '_>, state: &mut State, view: &mut UpdateView<'_>, logical: &mut Frame,
    sdk: &mut Sdk, events: &mut Events<'_, '_>,
) -> Result<(), ImageError> {
    ui.paint_retiring(view, Some(logical), sdk.flash_fenced_for_wifi(), events.control)?;
    ui.trace_heap("join-before")?;
    #[cfg(not(feature = "multi-wifi"))]
    let mut network = WifiChoice::default();
    #[cfg(not(feature = "multi-wifi"))]
    state.restore(&mut ui.bus.board, &mut network, Some(&mut view.password), sdk);
    #[cfg(feature = "multi-wifi")]
    let Some(pending) = state.prepare(&mut ui.bus.board, view, sdk) else {
        if view.page == update::UpdatePage::Join { view.join = update::WifiJoin::Failed; }
        return finish_network(ui, view, logical, sdk, events);
    };
    #[cfg(feature = "multi-wifi")]
    let network = WifiChoice { saved: true, name: view.joining.name };
    let mut report = WifiJoinReport::not_started();
    if network.saved {
        let private = update::update_frame_private(view);
        #[cfg(not(feature = "multi-wifi"))]
        {
            report = ui.with_parts(|board, parts| sdk.with_join(|ports| {
                update_radio::join_wifi_network(&network, &mut view.password, ports, &mut |_| {
                    crate::app_power::delay_ms(10);
                    if parts.poll_ready(board, private, Some(logical), events).is_err() { crate::app_power::stop(); }
                }, None)
            }));
        }
        #[cfg(feature = "multi-wifi")]
        {
            report = ui.with_parts(|board, parts| sdk.with_join(|ports| {
                update_radio::join_wifi_network_with(&network, &mut view.password, ports, &mut |_, duty| {
                    match duty {
                        #[cfg(feature = "hub")]
                        update_radio::JoinDuty::Started => (),
                        update_radio::JoinDuty::Wait => {
                            crate::app_power::delay_ms(10);
                            if parts.poll_ready(board, private, Some(logical), events).is_err() { crate::app_power::stop(); }
                        }
                        update_radio::JoinDuty::Online => {
                            if parts.paint_connected(board, logical, events.control).is_err() { crate::app_power::stop(); }
                        }
                    }
                })
            }));
        }
    }
    view.join = report.result;
    let _ = writeln!(ui.bus.log, "Newt Wi-Fi join: result {}, reason {}, error {}, start-ms {}, join-ms {}, stop-ms {}, fenced-opens {}, fenced-writes {}",
        report.result as u8, report.reason, report.run.error, report.run.start_ms, report.join_ms,
        report.run.stop_ms, report.run.fenced_opens, report.run.fenced_writes);
    if !sdk.finished(&report.run, true) { leave(ui, view, Some(logical), sdk, events, "Newt"); }
    ui.trace_heap("join-stopped")?;
    #[cfg(feature = "multi-wifi")]
    {
        use update::{UpdatePage, WifiJoin};
        if report.result == WifiJoin::Connected && report.run.error == 0 && !sdk.flash_fenced_for_wifi() {
            state.connected(&mut ui.bus.board, view, sdk, pending);
        } else {
            if report.result == WifiJoin::Connected { view.join = WifiJoin::Failed; }
            view.page = UpdatePage::Join;
        }
        finish_network(ui, view, logical, sdk, events)
    }
    #[cfg(not(feature = "multi-wifi"))]
    {
        ui.paint_retiring(view, Some(logical), sdk.flash_fenced_for_wifi(), events.control)?;
        Ok(())
    }
}

#[cfg(feature = "multi-wifi")]
fn finish_network(ui: &mut NetworkUi<'_, '_>, view: &mut UpdateView<'_>, logical: &mut Frame,
    sdk: &Sdk, events: &Events<'_, '_>,
) -> Result<(), ImageError> {
    use newt_core::wifi_network_store::workflow::Secret;
    view.password.clear(&Wipe);
    view.committing = false;
    if view.page == update::UpdatePage::Network {
        let _ = writeln!(ui.bus.log, "Newt Wi-Fi network {}: record {}",
            if view.forgetting { "forget" } else { "save" }, view.commit as u8);
    }
    ui.paint_retiring(view, Some(logical), sdk.flash_fenced_for_wifi(), events.control)?;
    Ok(())
}

/// Final reset path for separate boots, failed teardown and slot activation.
/// A missing frame stays private even during the final USB drain.
pub fn leave(ui: &mut NetworkUi<'_, '_>, view: &mut UpdateView<'_>, logical: Option<&Frame>, sdk: &mut Sdk,
    events: &mut Events<'_, '_>, into: &'static str,
) -> ! {
    view.clear_secrets(&Wipe);
    leave_drained(ui, update::update_frame_private(view), logical, sdk, events, into)
}

#[cfg(all(feature = "a4", feature = "hub"))]
pub(crate) fn leave_visit(ui: &mut NetworkUi<'_, '_>, private: bool, logical: Option<&Frame>, sdk: &mut Sdk,
    events: &mut Events<'_, '_>, into: &'static str,
) -> ! {
    leave_drained(ui, private, logical, sdk, events, into)
}

#[cfg_attr(not(all(feature = "a4", feature = "hub")), inline(always))]
fn leave_drained(ui: &mut NetworkUi<'_, '_>, private: bool, logical: Option<&Frame>, sdk: &mut Sdk,
    events: &mut Events<'_, '_>, into: &'static str,
) -> ! {
    let _ = sdk.clear_config(); let _ = sdk.stop_station(); let _ = sdk.deinit_station();
    ui.drain_before_restart_page(private, logical, events);
    if ui.bus.board.with_retained(|mut words| {
        words.clear_sleep_magic(); words.clear_sd_resume_magic();
    }).is_err() { crate::app_power::stop(); }
    #[cfg(feature = "a4")]
    {
        use newt_core::frontlight::{Frontlight, Light};
        // A software restart skips the deep-sleep rail shutdown. Leave NVS alone.
        ui.bus.board.apply(Frontlight::DEFAULT);
    }
    let _ = ui.bus.board.panel_sleep();
    #[cfg(feature = "sim-trace")]
    ui.trace_stack();
    let _ = writeln!(ui.bus.log, "Newt restarting into {}", into);
    ui.bus.log.flush();
    ui.bus.board.restart();
    crate::app_power::stop()
}
