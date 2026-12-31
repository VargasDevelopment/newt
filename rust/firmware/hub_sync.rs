// SPDX-License-Identifier: MIT
//! The Hub sync pass (separate network boot on X3 and in-process visit on A4).
//! The keyless durable status decides first: Off, disabled, missing or corrupt
//! journals return without starting the radio. Otherwise the credentials open
//! before the radio starts (the flash fence refuses NVS meanwhile), the saved
//! network selection runs, the Hub pass runs on Check's HTTPS owner, and teardown
//! is Check's (failing closed to a `HubReturn` restart on any dirty teardown).
//!
//! The pass syncs the selected book (`hub_one_book`) and every way out
//! returns to it: the saved page reopens.
#![forbid(unsafe_code)]
use core::fmt::Write;
use crate::{app_image::Events, hub_bootstrap::{OnlinePorts, Reserve}, hub_entropy::PowerSave, hub_p256::SdkP256, update_boot::UpdateModeRequest,
    update_https::{self, hub::{HubFailure, HubPass}}, update_mode,
    update_native::Sdk, update_radio::{JoinDuty, WifiJoinReport}, update_runtime::{FlashFence, UpdateView},
    update_state::State, update_ui::{ModeUi, NetworkUi}};
#[cfg(any(feature = "a4", not(feature = "multi-wifi")))]
use crate::wifi_secrets::SecretBytes;
#[cfg(feature = "a4")]
use crate::wifi_secrets::Wipe;
use newt_c3_board::MonotonicClock;
use newt_core::{frame::Frame, hub_rules::Newest, hub_slots::Hash, update_mode_request::HubSyncResult,
    update_online::{Clock, Http}};
#[cfg(not(feature = "multi-wifi"))]
use newt_core::wifi_network_store::workflow::WifiChoice;
#[cfg(feature = "a4")]
use newt_core::wifi_network_store::workflow::{NativeWipe, Secret};
use newt_hub_protocol::{
    crypto::NetworkEntropy,
    device::{activation::{self, Restored, Status, Unopened}, credentials::DeviceCredentials, pairing::EpochKeys},
    wire::Suite,
};
use newt_native_io::UiIo;
use newt_native_storage::{
    hub_loan::{self, Network},
    hub_one_book::{self, Card, Link, Outcome, PassReport},
    hub_store::JournalSuite,
    reading_state::{FIRMWARE_STATE, StateFacts},
};
use newt_phased_reader::phase_storage::BuildLoan;

/// The whole pass, from the connection to its last reply. Provisional.
const PASS_MS: u32 = 10_000;

/// Both current entry points are manual. Sleep must opt into the shorter,
/// secured-only policy explicitly, independent of boot versus visit.
#[cfg(feature = "multi-wifi")]
pub enum Trigger { Manual, Sleep }
#[cfg(feature = "multi-wifi")]
impl Trigger {
    fn purpose(&self) -> newt_core::wifi_network_select::Purpose {
        use newt_core::wifi_network_select::Purpose;
        match self {
            Self::Manual => Purpose::Manual,
            Self::Sleep => Purpose::Headless { outer_ms: 4_500 },
        }
    }
}

/// How the shared Hub sync pass holds the Wi-Fi password and exits.
enum ExitMode<'a, 'v> {
    /// Separate boot: always restarts via `update_mode::leave`.
    Boot(&'a mut UpdateView<'v>, #[cfg(feature = "multi-wifi")] Trigger),
    /// In-process ESP32-S3 visit: returns to the reading loop on verified clean
    /// teardown, or fails closed to a restart with `HubReturn`.
    #[cfg(feature = "a4")]
    Visit(&'a mut SecretBytes<64>, #[cfg(feature = "multi-wifi")] Trigger),
}

impl ExitMode<'_, '_> {
    #[cfg(not(feature = "multi-wifi"))]
    fn password(&mut self) -> &mut SecretBytes<64> {
        match self {
            Self::Boot(view, ..) => &mut view.password,
            #[cfg(feature = "a4")]
            Self::Visit(password, ..) => password,
        }
    }

    fn private(&self) -> bool {
        match self {
            Self::Boot(view, ..) => newt_device_ui::update::update_frame_private(view),
            #[cfg(feature = "a4")]
            Self::Visit(..) => true,
        }
    }

    fn wipe_password(&mut self) {
        match self {
            // Separate boot always exits via `update_mode::leave`, which calls `view.clear_secrets(&Wipe)`.
            Self::Boot(..) => {}
            #[cfg(feature = "a4")]
            Self::Visit(password, ..) => password.clear(&Wipe),
        }
    }
}

/// Shared keyless durable status gate for both separate-boot and in-process Sync.
#[cfg_attr(not(feature = "a4"), inline(always))]
fn check_status(ui: &mut NetworkUi<'_, '_>, state: &mut State) -> Result<(), HubSyncResult> {
    let status = state.hub_status(&mut ui.bus.board);
    #[cfg(feature = "sim-trace")]
    ui.trace_stack();
    let _ = writeln!(ui.bus.log, "Newt Hub boot: status {}", match status {
        Status::Off => "off",
        Status::Pending { .. } | Status::Bootstrap | Status::Joining => "pending",
        Status::Active { enabled: true } => "active",
        Status::Active { enabled: false } => "disabled",
        Status::Newer => "newer",
    });
    match status {
        Status::Active { enabled: true } => Ok(()),
        Status::Newer => Err(HubSyncResult::CouldNotStart),
        _ => Err(HubSyncResult::SetupNeeded),
    }
}

/// Out of line: inlined, its frame would grow the update boot's caller,
/// which every Wi-Fi path also runs under.
#[inline(never)]
pub fn run(ui: &mut ModeUi<'_>, state: &mut State, view: &mut UpdateView<'_>, logical: &mut Frame,
    sdk: &mut Sdk, events: &mut Events<'_, '_>,
    #[cfg(feature = "multi-wifi")] trigger: Trigger,
) -> ! {
    #[cfg(feature = "sim-trace")]
    ui.trace_stack();
    #[cfg(feature = "hub-demo")]
    let _ = writeln!(ui.bus.log, "Newt Hub timing: hub_boot {}", ui.bus.board.millis());
    #[cfg(feature = "sim-hub-provision")]
    {
        // The simulator driver runs before any paint or TLS. Real Setup
        // paints digits first and real Activate follows TLS. Neither uses
        // this framebuffer loan.
        use newt_hub_protocol::device::activation::ACTIVATION_BYTES;
        if let Some(scratch) = logical.first_chunk_mut::<ACTIVATION_BYTES>() {
            if let Some((operation, result)) = state.hub_sim_write(&mut ui.bus.board, sdk, scratch) {
                scratch.fill(0);
                ui.trace_stack();
                let _ = writeln!(ui.bus.log, "Newt Hub sim: {operation:?} {result}");
                update_mode::leave(ui, view, None, sdk, events, "Newt");
            }
        }
    }
    #[cfg(feature = "sim-hub-provision")]
    if let Some(made) = state.hub_sim_key(&mut ui.bus.board, &mut ui.bus.log) {
        let _ = writeln!(ui.bus.log, "Newt Hub sim: provisioned {made:?}");
        update_mode::leave(ui, view, Some(logical), sdk, events, "Newt");
    }
    if let Err(result) = check_status(ui, state) {
        back(ui, view, Some(logical), sdk, events, result);
    }
    let _ = connect(ui, state, ExitMode::Boot(view, #[cfg(feature = "multi-wifi")] trigger), logical, sdk, events);
    crate::app_power::stop()
}

/// Volatile-zero 12 KiB of stack below `run_visit` after `connect` returns so
/// no plaintext credentials, rotated `EpochKeys`, X25519 wrap secrets, AES key
/// schedules, sealing keys, nonces, or Wi-Fi password copies survive in the
/// reading loop. Covers `connect` + `hub_credentials_with_suite` +
/// `with_hub_native` + `activation::unseal`, `save_epoch` + `write_bootstrap`,
/// and `sync` -> `hub_pass` / `open_epoch` -> `open_wrap_v2` -> `xwing::decaps`
/// (`PublicKey::from(&StaticSecret)` -> `square_inner` reaches ~11.1 KiB below
/// `run_visit`, leaving ~1.2 KiB margin inside the 12,336 B scrub frame).
#[cfg(feature = "a4")]
#[inline(never)]
fn scrub_visit_stack() {
    const SCRUB_BYTES: usize = 12 * 1024;
    let mut stack = [0u8; SCRUB_BYTES];
    Wipe.wipe(&mut stack);
    core::hint::black_box(&mut stack);
}

/// In-process ESP32-S3 manual Hub Sync visit. Shares the status gate and full
/// sync pass with `run`, zeroizes credentials/password/frame scratch and scrubs
/// the unwound visit stack on every returning exit, and fails closed to a
/// `HubReturn` restart if teardown is dirty.
#[cfg(feature = "a4")]
#[inline(never)]
pub fn run_visit(
    ui: &mut NetworkUi<'_, '_>,
    state: &mut State,
    logical: &mut Frame,
    sdk: &mut Sdk,
    events: &mut Events<'_, '_>,
    #[cfg(feature = "multi-wifi")] trigger: Trigger,
) -> HubSyncResult {
    #[cfg(feature = "sim-trace")]
    ui.trace_stack();
    #[cfg(feature = "hub-demo")]
    let _ = writeln!(ui.bus.log, "Newt Hub timing: hub_boot {}", ui.bus.board.millis());
    let result = if let Err(result) = check_status(ui, state) {
        finish_visit(ui, None, Some(logical), sdk, events, true, result)
    } else {
        let mut password = SecretBytes::<64>::empty();
        let result = connect(ui, state, ExitMode::Visit(&mut password, #[cfg(feature = "multi-wifi")] trigger), logical, sdk, events);
        password.clear(&Wipe);
        result
    };
    scrub_visit_stack();
    result
}

/// Discard physical input made during the Hub boot so presses never queue or
/// overflow the input ring.
fn drain_input(events: &mut Events<'_, '_>) {
    while let Some(item) = events.queue.try_receive() {
        if let newt_input_policy::native::QueueItem::Physical(event) = item {
            let _ = events.control.consume_physical(event, newt_input_policy::Screen::Other);
        }
    }
}

/// Discard physical presses and ignored DEV tickets queued while an in-process
/// S3 visit runs (during Wi-Fi join wait or at visit exit).
#[cfg(feature = "a4")]
fn drain_join_visit_input(
    board: &mut newt_c3_board::Board<'_>,
    parts: &mut crate::update_ui::Parts<'_, '_>,
    events: &mut Events<'_, '_>,
) {
    while let Some(item) = events.queue.try_receive() {
        match item {
            newt_input_policy::native::QueueItem::Physical(event) => {
                let _ = events.control.consume_physical(event, newt_input_policy::Screen::Other);
            }
            newt_input_policy::native::QueueItem::Synthetic { ticket, .. } => {
                #[cfg(feature = "dev-usb")]
                parts.discard_synthetic(board, events, ticket);
                #[cfg(not(feature = "dev-usb"))]
                let _ = (&board, &parts, ticket);
            }
        }
    }
}

/// Discard physical presses, ignored DEV tickets, and panel taps queued while
/// the frosted Syncing card stayed on glass during an in-process S3 visit.
#[cfg(feature = "a4")]
fn drain_visit_input(ui: &mut NetworkUi<'_, '_>, events: &mut Events<'_, '_>) {
    ui.with_parts(|board, parts| drain_join_visit_input(board, parts, events));
    while ui.take_panel(events).is_some() {}
}

/// Canonical exit gate for every in-process S3 Hub Sync path: unconditionally
/// wipes password and logical frame scratch, enforces clean teardown +
/// `ReturnInPlace` (failing closed to a `HubReturn` restart otherwise), and
/// drains queued visit input.
#[cfg(feature = "a4")]
fn finish_visit(
    ui: &mut NetworkUi<'_, '_>,
    password: Option<&mut SecretBytes<64>>,
    logical: Option<&mut Frame>,
    sdk: &mut Sdk,
    events: &mut Events<'_, '_>,
    clean: bool,
    result: HubSyncResult,
) -> HubSyncResult {
    if let Some(password) = password {
        password.clear(&Wipe);
    }
    let can_return = clean
        && logical.is_some()
        && !newt_native_io::close_lost()
        && sdk.exit_action() == newt_c3_board::wifi_session::ExitAction::ReturnInPlace;
    if let Some(frame) = logical {
        Wipe.wipe(frame);
        if !can_return {
            back_visit(ui, Some(frame), sdk, events, result);
        }
    } else if !can_return {
        back_visit(ui, None, sdk, events, result);
    }
    drain_visit_input(ui, events);
    result
}

/// Finish an early pre-join exit: always restarts on `Boot`, or funnels
/// through `finish_visit` on `Visit`.
#[cfg_attr(not(feature = "a4"), inline(always))]
fn finish_early(
    ui: &mut NetworkUi<'_, '_>,
    mode: ExitMode<'_, '_>,
    logical: &mut Frame,
    sdk: &mut Sdk,
    events: &mut Events<'_, '_>,
    result: HubSyncResult,
) -> HubSyncResult {
    match mode {
        ExitMode::Boot(view, ..) => back(ui, view, Some(logical), sdk, events, result),
        #[cfg(feature = "a4")]
        ExitMode::Visit(password, ..) => finish_visit(ui, Some(password), Some(logical), sdk, events, true, result),
    }
}

/// Out of line so the status gate above runs without these buffers.
#[inline(never)]
fn connect(ui: &mut NetworkUi<'_, '_>, state: &mut State, mut mode: ExitMode<'_, '_>, logical: &mut Frame,
    sdk: &mut Sdk, events: &mut Events<'_, '_>,
) -> HubSyncResult {
    #[cfg(feature = "multi-wifi")]
    let purpose = match &mode {
        ExitMode::Boot(_, trigger) => trigger.purpose(),
        #[cfg(feature = "a4")]
        ExitMode::Visit(_, trigger) => trigger.purpose(),
    };
    #[cfg(feature = "multi-wifi")]
    let networks = state.networks(&mut ui.bus.board, sdk);
    #[cfg(not(feature = "multi-wifi"))]
    let mut network = WifiChoice::default();
    #[cfg(not(feature = "multi-wifi"))]
    state.restore(&mut ui.bus.board, &mut network, Some(mode.password()), sdk);
    #[cfg(feature = "multi-wifi")]
    let configured = networks.count != 0;
    #[cfg(not(feature = "multi-wifi"))]
    let configured = network.saved;
    #[cfg(feature = "sim-trace")]
    ui.trace_stack();
    if !configured {
        let _ = writeln!(ui.bus.log, "Newt Hub boot: no saved Wi-Fi network");
        return finish_early(ui, mode, logical, sdk, events, HubSyncResult::WifiNeeded);
    }
    // `wipe` drops and zeroizes the live credentials slot before restart or
    // return (`leave` never returns to drop locals). On A4 in-process visits,
    // `run_visit` also calls `scrub_visit_stack()` (12 KiB) after `connect`
    // returns to volatile-zero callee/move residue across `hub_credentials_with_suite`,
    // `sync`/`hub_pass`/`open_epoch`/`open_wrap_v2`, and `save_epoch`.
    let mut nhj_suite = None;
    let mut credentials = state.hub_credentials_with_suite(&mut ui.bus.board, &mut nhj_suite);
    if let Err(failure) = &credentials {
        let _ = writeln!(ui.bus.log, "Newt Hub boot: no credentials ({failure:?})");
        return finish_early(ui, mode, logical, sdk, events, HubSyncResult::CouldNotStart);
    }
    let Some(min_suite) = nhj_suite.and_then(|s| Suite::from_u64(u64::from(s.min_suite)).ok()) else {
        let _ = writeln!(ui.bus.log, "Newt Hub boot: unreadable suite metadata");
        wipe(&mut credentials);
        return finish_early(ui, mode, logical, sdk, events, HubSyncResult::CouldNotStart);
    };
    let Some((digest, newest)) = state.hub_book(&mut ui.bus.board) else {
        let _ = writeln!(ui.bus.log, "Newt Hub boot: no book selected");
        wipe(&mut credentials);
        return finish_early(ui, mode, logical, sdk, events, HubSyncResult::BookNotReady);
    };
    #[cfg(feature = "sim-trace")]
    ui.trace_stack();
    let floor = state.hub_floor();
    let duty = update_https::HubDuty::new(floor.as_ref());
    update_https::with_hub_https(logical, &duty, |http| {
        #[cfg(feature = "multi-wifi")]
        let deadline = match purpose {
            newt_core::wifi_network_select::Purpose::Headless { outer_ms } =>
                Some(newt_core::wifi_network_select::Window { start_ms: networks.start_ms, limit_ms: outer_ms.saturating_sub(500) }),
            _ => None,
        };
        let mut outcome: Option<Synced> = None;
        let mut pass_report = PassReport::default();
        let mut epoch = None;
        #[cfg(feature = "hub-demo")]
        let mut wifi_joined_ms: Option<u32> = None;
        let private = mode.private();
        #[cfg(feature = "a4")]
        let visit = matches!(mode, ExitMode::Visit(..));
        #[cfg(feature = "hub-trace")]
        let mut pass_times = None;
        let report: WifiJoinReport = {
            let mut duty = |board: &mut newt_c3_board::Board<'_>, parts: &mut crate::update_ui::Parts<'_, '_>,
                facts: &mut newt_native_storage::reading_state::StateFacts, joined: &mut crate::update_native::JoinScope<'_>, duty| match duty {
                    JoinDuty::Started => {}
                    JoinDuty::Wait => {
                        crate::app_power::delay_ms(10);
                        #[cfg(feature = "a4")]
                        if visit {
                            drain_join_visit_input(board, parts, events);
                        } else {
                            drain_input(events);
                        }
                        #[cfg(not(feature = "a4"))]
                        drain_input(events);
                        #[cfg(feature = "dev-usb")]
                        { parts.joining = true; }
                        if http.with_frame(|frame| parts.poll_ready(board, private, frame.as_deref(), events)).is_err() {
                            wipe(&mut credentials);
                            crate::app_power::stop();
                        }
                    }
                    JoinDuty::Online => {
                        let Ok(credentials) = credentials.as_ref() else { return };
                        #[cfg(feature = "hub-adoption-bench")]
                        parts.trace_hub_bench("sync-joined");
                        let mut clock = HubClock(board.monotonic_clock());
                        #[cfg(feature = "hub-demo")]
                        { wifi_joined_ms = Some(clock.millis()); }
                        // Two frames, two loans: the logical frame is TLS's and
                        // the display frame holds this pass's buffers. It comes
                        // back white, so nothing in this pass draws to it again;
                        // separate boot leaves via `leave`, and A4 visit returns
                        // with `displayed.valid = false` so the reader repaints.
                        outcome = Some(Synced::Loan);
                        let _ = board.with_reader_io(|panel, io| panel.with_parse(|loan| hub_loan::network(loan, |room| {
                            let synced = sync(http, credentials, min_suite, facts, io, &digest, newest, room, joined, &mut clock, &mut pass_report, &mut epoch,
                                #[cfg(feature = "multi-wifi")] deadline,
                                #[cfg(feature = "hub-adoption-bench")] &mut || {
                                    parts.trace_hub_bench("adoption-sector");
                                    let _ = writeln!(parts.log, "Newt Hub bench: alternate roster sector durable");
                                    crate::app_power::delay_ms(3000);
                                    let _ = writeln!(parts.log, "Newt Hub bench: roster writes resuming");
                                });
                            #[cfg(feature = "hub-trace")]
                            if matches!(synced, Synced::Pass(Ok(_))) {
                                pass_times = Some(measure(http, credentials, room, &mut clock));
                            }
                            outcome = Some(synced);
                        })));
                        // End the SDK client and timer before join teardown.
                        http.end_sessions();
                        #[cfg(feature = "hub-adoption-bench")]
                        parts.trace_hub_bench("sync-duty");
                    }
                };
            #[cfg(feature = "multi-wifi")]
            let joined = networks.join_with_parts(ui, state, sdk, crate::update_radio::Caller::Hub(purpose), &mut duty);
            #[cfg(not(feature = "multi-wifi"))]
            let joined = ui.with_parts(|board, parts| sdk.with_join(|ports| {
                crate::hub_entropy::join(&network, mode.password(), ports,
                    &mut |ports, step| duty(board, parts, &mut state.facts, ports, step))
            }));
            joined
        };
        // Zeroize secrets immediately after the join: leave restarts without
        // dropping them, and in-process visits must not carry plaintext past teardown.
        wipe(&mut credentials);
        mode.wipe_password();
        let _ = writeln!(ui.bus.log, "Newt Hub boot: join {}, reason {}, error {}, stop-ms {}, sessions {}, kept {}, call {:?}",
            report.result as u8, report.reason, report.run.error, report.run.stop_ms, http.sessions(),
            u8::from(http.kept()), outcome.is_some());
        // The driver of the two-reader demo reads this row.
        let _ = match &outcome {
            Some(Synced::Pass(ended)) => writeln!(ui.bus.log, "Newt Hub sync: {ended:?}"),
            other => writeln!(ui.bus.log, "Newt Hub sync: {other:?}"),
        };
        #[cfg(feature = "hub-demo")]
        {
            if let Some(ms) = wifi_joined_ms {
                let _ = writeln!(ui.bus.log, "Newt Hub timing: wifi_joined {ms}");
            }
            if let Some(ms) = http.hub_tls_done_ms() {
                let _ = writeln!(ui.bus.log, "Newt Hub timing: tls_done {ms}");
            }
            if let Some(ms) = pass_report.call_done_ms {
                let _ = writeln!(ui.bus.log, "Newt Hub timing: call_done {ms}");
            }
            if let Some(ms) = pass_report.card_save_done_ms {
                let _ = writeln!(ui.bus.log, "Newt Hub timing: card_save_done {ms}");
            }
        }
        #[cfg(feature = "hub-trace")]
        {
            if let Some([kept, each]) = pass_times {
                for (name, Times { calls, ms, end }) in [("kept", kept), ("each", each)] {
                    let _ = writeln!(ui.bus.log, "Newt Hub pass: {name} calls {calls}, ms {ms}, end {end:?}");
                }
            }
            let [base, trust, open, write, read] = http.hub_lows();
            let _ = writeln!(ui.bus.log, "Newt Hub stack: base {base}, trust {trust}, open {open}, write {write}, read {read}, frame low {}", http.frame_lowest());
            let _ = ui.trace_heap("Hub pass");
        }
        #[cfg(feature = "a4")]
        let clean = sdk.finished(&report.run, !http.kept());
        let saved_floor = floor.as_ref().and_then(newt_core::hub_time::Floor::pending).is_none()
            || (report.run.off && !sdk.flash_fenced_for_wifi() && state.save_hub_floor(floor.as_ref()));
        if !http.kept() {
            crate::update_network_clock::apply_hub(
                &mut ui.bus.board, &mut ui.bus.log, duty.network_time(),
                report.run.off, sdk.flash_fenced_for_wifi(),
            );
        }
        let result = match (&mut epoch, &outcome) {
            (Some(_), _) if report.run.off => {
                let saved = epoch.take().and_then(|(keys, mut reserve, next_suite)| {
                    http.with_frame(|frame| frame.map(|frame| {
                        state.save_epoch(&mut ui.bus.board, sdk, frame, &mut reserve, keys, next_suite)
                    }))
                });
                #[cfg(feature = "hub-adoption-bench")]
                ui.with_parts(|_, parts| parts.trace_hub_bench("adoption-keys"));
                match saved {
                    Some(activation::Outcome::Saved) => {
                        let _ = writeln!(ui.bus.log, "Newt Hub epoch saved");
                        HubSyncResult::EpochUpdated
                    }
                    _ => HubSyncResult::SaveUnconfirmed,
                }
            }
            (Some(_), _) => HubSyncResult::SaveUnconfirmed,
            (None, None) => HubSyncResult::Unreachable,
            (None, Some(Synced::NoEntropy)) if pass_report.contacted => HubSyncResult::SyncUnconfirmed,
            (None, Some(Synced::Loan | Synced::NotReady | Synced::NoEntropy)) => HubSyncResult::CouldNotStart,
            (None, Some(Synced::Pass(Err(HubFailure::OfficialTrust) | Ok(Outcome::Link(HubFailure::OfficialTrust)))))
                if !pass_report.contacted && !pass_report.sent => HubSyncResult::OfficialTrust,
            (None, Some(Synced::Pass(Err(_)))) => {
                if pass_report.contacted || pass_report.sent {
                    HubSyncResult::SyncUnconfirmed
                } else {
                    HubSyncResult::CouldNotStart
                }
            }
            (None, Some(Synced::Pass(Ok(ended)))) => {
                hub_one_book::classify_outcome(Some(ended), &pass_report)
            }
        };
        // Drop/zeroize any unconsumed EpochKeys/Reserve before returning in-process.
        #[cfg(feature = "a4")]
        drop(epoch.take());
        // A kept frame or a radio that did not stop still leaves the same
        // way; with_frame withholds a kept frame from drawing.
        let result = if saved_floor { result } else { HubSyncResult::SaveUnconfirmed };
        match mode {
            ExitMode::Boot(view, ..) => {
                http.with_frame(|frame| back(ui, view, frame.as_deref(), sdk, events, result))
            }
            #[cfg(feature = "a4")]
            ExitMode::Visit(password, ..) => {
                let clean = clean && !http.kept();
                http.with_frame(|frame| finish_visit(ui, Some(password), frame, sdk, events, clean, result))
            }
        }
    })
}

#[cfg_attr(not(feature = "a4"), inline(always))]
fn request_hub_return(ui: &mut NetworkUi<'_, '_>, result: HubSyncResult) {
    #[cfg(feature = "hub-demo")]
    let _ = writeln!(ui.bus.log, "Newt Hub timing: hub_restart {}", ui.bus.board.millis());
    if crate::update_boot::request(&mut ui.bus.board, UpdateModeRequest::HubReturn(result)).is_err() {
        crate::app_power::stop();
    }
}

/// Back to the reader: the saved page reopens. `leave` clears only the
/// resume record's first word, so the return word written here survives it.
fn back(ui: &mut NetworkUi<'_, '_>, view: &mut UpdateView<'_>, logical: Option<&Frame>, sdk: &mut Sdk,
    events: &mut Events<'_, '_>, result: HubSyncResult,
) -> ! {
    drain_input(events);
    request_hub_return(ui, result);
    update_mode::leave(ui, view, logical, sdk, events, "Newt")
}

/// Fail-closed restart for an in-process S3 visit whose teardown was dirty.
#[cfg(feature = "a4")]
fn back_visit(
    ui: &mut NetworkUi<'_, '_>,
    logical: Option<&Frame>,
    sdk: &mut Sdk,
    events: &mut Events<'_, '_>,
    result: HubSyncResult,
) -> ! {
    drain_visit_input(ui, events);
    request_hub_return(ui, result);
    update_mode::leave_visit(ui, true, logical, sdk, events, "Newt")
}

/// How the network boot's sync ended.
#[derive(Debug)]
enum Synced {
    /// No frame to lend.
    Loan,
    /// The roster or the book's record refused it: nothing connected.
    NotReady,
    /// The radio gave no entropy: nothing connected.
    NoEntropy,
    Pass(Result<Outcome<HubFailure>, HubFailure>),
}

impl PowerSave for crate::update_native::JoinScope<'_> {
    fn disable_power_save(&mut self) { self.disable_power_save(); }
    fn power_save_off(&mut self) -> i32 { self.power_save_status() }
}

impl Link for HubPass<'_> {
    type Failure = HubFailure;
    fn post(&mut self, path: &str, body: &[u8], reply: &mut [u8]) -> Result<usize, HubFailure> {
        HubPass::post(self, path, body, reply)
    }
    fn status(failure: &HubFailure) -> Option<u16> {
        match failure { HubFailure::Status(status, _) => Some(*status), _ => None }
    }
    fn kept_refusal(failure: &HubFailure) -> bool {
        matches!(failure, HubFailure::Status(hub_one_book::REFUSED, true))
    }
    fn remaining_ms(&mut self) -> u32 { HubPass::remaining_ms(self) }
    fn contacted(&self) -> bool { self.requests() > 0 }
}

/// One book's pass, on one kept connection. Out of line: no buffer of the
/// pass is in the frames TLS runs under.
#[inline(never)]
fn sync(http: &mut update_https::Https<'_>, credentials: &DeviceCredentials, min_suite: Suite, facts: &mut StateFacts,
    io: &UiIo, digest: &Hash, newest: Option<Newest>, room: &mut Network<'_>, joined: &mut dyn OnlinePorts, clock: &mut HubClock,
    report: &mut PassReport,
    epoch: &mut Option<(EpochKeys, NetworkEntropy<Reserve>, JournalSuite)>,
    #[cfg(feature = "multi-wifi")] deadline: Option<newt_core::wifi_network_select::Window>,
    #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut dyn FnMut(),
) -> Synced {
    let mut native = io.port();
    let mut card = Card { native: &mut native, facts, state: FIRMWARE_STATE, lost: newt_native_io::close_lost,
        #[cfg(feature = "hub-adoption-bench")] after_rotation_sector };
    let Some(mut ready) = hub_one_book::ready(&mut card, &credentials.checkpoint.collection, digest, room) else {
        return Synced::NotReady;
    };
    // Once, for every seal and signature of this duty.
    let Ok(mut entropy) = crate::hub_entropy::open(joined) else { return Synced::NoEntropy };
    #[cfg(feature = "multi-wifi")]
    let limit = deadline.map_or(PASS_MS, |window| window.remaining(clock.millis()));
    #[cfg(not(feature = "multi-wifi"))]
    let limit = PASS_MS;
    if limit == 0 { return Synced::NotReady; }
    http.limit(limit, clock);
    let tick = clock.0;
    let mut now = || tick.millis();
    let mut pending_epoch = None;
    let mut result = http.hub_pass(&credentials.origin, &credentials.trust, clock, |hub| {
        hub_one_book::run_reported_deferred::<_, _, SdkP256, _>(
            hub, &mut card, credentials, min_suite, digest, newest, &mut ready, room, &mut entropy, &mut now, report, &mut pending_epoch,
        )
    });
    // TLS is now closed and `tls_frame` reclaimed; borrow `room.reply` (`24 KiB`)
    // strictly between TLS sessions to open Suite 1 / Suite 2 rotation wraps.
    // Never run ML-KEM decapsulation or mask `HubFailure::Kept` if TLS close failed.
    if result.is_ok() && let Some(pending) = pending_epoch {
        match hub_one_book::open_epoch(credentials, min_suite, pending, room) {
            Ok(keys) => {
                let Ok(reserve) = Reserve::sample(&mut entropy) else { return Synced::NoEntropy };
                let next_suite = JournalSuite { suite: pending.suite() as u8, min_suite: pending.min_suite() as u8 };
                *epoch = Some((keys, reserve, next_suite));
            }
            Err(()) => {
                result = Ok(Outcome::Refused);
            }
        }
    }
    Synced::Pass(result)
}

/// The challenge request, in the pass's body buffer.
#[cfg(feature = "hub-trace")]
#[inline(never)]
fn challenge<'a>(credentials: &DeviceCredentials, body: &'a mut [u8; newt_hub_protocol::client::RECORD_BODY]) -> &'a [u8] {
    let service = newt_hub_protocol::client::Service { origin: credentials.origin.as_str(), grant: &credentials.grant,
        collection: &credentials.checkpoint.collection };
    let ask = service.ask();
    let body = &mut body[..ask.len()];
    body.copy_from_slice(&ask);
    body
}

/// Opened credentials zeroize where they are when replaced.
fn wipe(credentials: &mut Result<DeviceCredentials, Unopened>) {
    *credentials = Err(Unopened::Restored(Restored::Unreadable));
}

#[cfg(feature = "hub-trace")]
struct Times { calls: u32, ms: u32, end: Result<(), HubFailure> }

/// A pass's worth of calls on one kept connection, then on one connection
/// for each call. Diagnostic builds only.
#[cfg(feature = "hub-trace")]
#[inline(never)]
fn measure(http: &mut update_https::Https<'_>, credentials: &DeviceCredentials,
    room: &mut Network<'_>, clock: &mut HubClock,
) -> [Times; 2] {
    const CALLS: u32 = 14;
    let body = challenge(credentials, room.body);
    [CALLS, 1].map(|of_each| {
        let start = clock.millis();
        let mut times = Times { calls: 0, ms: 0, end: Ok(()) };
        while times.calls < CALLS && times.end.is_ok() {
            http.limit(PASS_MS, clock);
            times.end = http.hub_pass(&credentials.origin, &credentials.trust, clock, |pass| {
                for _ in 0..of_each {
                    pass.post(hub_one_book::CHALLENGE, body, room.turn.bucket)?;
                    times.calls += 1;
                }
                Ok(())
            }).and_then(|result| result);
        }
        times.ms = clock.millis().wrapping_sub(start);
        times
    })
}

struct HubClock(MonotonicClock);
impl Clock for HubClock { fn millis(&mut self) -> u32 { self.0.millis() } }
