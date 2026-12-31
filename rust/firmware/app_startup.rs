// SPDX-License-Identifier: MIT
//! Choose the separate update boot before SD, app, package or reader owners.
use core::ffi::c_void;
use core::mem::MaybeUninit;
use newt_c3_board::Board;
#[cfg(feature = "wifi-update")]
use newt_c3_board::{PendingInput, Probe};
#[cfg(feature = "wifi-update")]
use newt_core::frame::Frame;
use newt_native_input_owner::{StartFailure, run_acquired_deferred};
#[cfg(feature = "wifi-update")]
use newt_native_input_owner::InputStart;
use crate::{sdk::Sdk552, start_failure::{RETAINED, stop}, update_boot};

// Frozen loadedApp.app, homeRefresh, usbBridgeStorage, panelRing, sdSelection.title_, home, resumePicture.
// Each boot runs either reading or update. The selected path borrows the DEV slots once.
static mut STARTUP_TAKEN: bool = false;
static mut READING_DEFINITION: MaybeUninit<newt_tiny_app::Definition> = MaybeUninit::uninit();
static mut READING_HOME_REFRESH: MaybeUninit<crate::app_runtime::home_refresh::HomeRefresh> = MaybeUninit::uninit();
#[cfg(feature = "dev-usb")]
static mut STARTUP_BRIDGE: MaybeUninit<crate::dev_usb::Bridge> = MaybeUninit::uninit();
#[cfg(feature = "dev-usb")]
static mut STARTUP_PANELS: MaybeUninit<crate::dev_usb::PanelRing> = MaybeUninit::uninit();
static mut READING_TITLE: MaybeUninit<[u8; 256]> = MaybeUninit::uninit();
static mut READING_HOME: MaybeUninit<newt_stage_home::HomeData<'static>> = MaybeUninit::uninit();
static mut READING_PICTURE: MaybeUninit<newt_core::resume_picture::Mark> = MaybeUninit::uninit();
#[cfg(feature = "wifi-update")]
use crate::{app_image::{Events, TaskAccess}, update_boot::UpdateModeRequest, update_mode::Online, update_ui::ModeUi};

/// # Safety
/// Same one-shot SDK/display/input/global contract as newt_rust_app_run. No
/// Wi-Fi calls or early SD mount may precede this choice; panic cannot unwind.
/// The concrete Online and mode operations must edit the pinned view in place,
/// never move or replace its filled secret fields.
// SAFETY: only the sole native image entry supplies these exclusive owners.
pub unsafe fn run(display: *mut c_void, input: *mut c_void) -> ! {
    // SAFETY: raw retained evidence is sampled before Serial or acquisition.
    let boot = match unsafe { crate::retained_runtime::snapshot_before_board() } {
        Ok(boot) => boot,
        // SAFETY: this failure path begins Serial once, after the sampling and
        // before any other serial user; it never returns.
        Err(_) => stop(&mut unsafe { crate::serial_console::SerialConsole::begin() }, None, RETAINED),
    };
    // SAFETY: the unique entry begins Serial once before any other serial user.
    let mut log = unsafe { crate::serial_console::SerialConsole::begin() };
    let action = crate::reader_action::allocate();
    // SAFETY: caller grants sole initialized SDK/display/input access.
    let (mut board, pending, probe) = match unsafe { Board::acquire_x3_panel_deferred_input(display, input) } {
        // Frozen fail("display buffer unavailable") had no panel to paint.
        Ok(acquired) => acquired, Err(_) => stop(&mut log, None, "display buffer unavailable"),
    };
    // SAFETY: the native app is excluded and no NVS owner was created yet.
    let nvs = unsafe { Sdk552::from_exclusive_firmware_lease() };
    // SAFETY: sole firmware entry; no other logical frame loan exists.
    let failure = unsafe { newt_c3_board::app_frame::with_logical(|logical| {
        let _request = match update_boot::take(&mut board, boot.software_reset) {
            Ok(request) => request,
            Err(_) => {
                #[cfg(feature = "a4")]
                finish_panel(&mut board, &mut log, nvs);
                stop(&mut log, Some((&mut board, logical)), RETAINED)
            }
        };
        // The Hub's returns are reading boots: they reach the reader or Settings, not
        // update mode. A retained sleep record predates the pass, so neither uses it.
        #[cfg(feature = "hub")]
        let (_request, boot) = match _request {
            crate::update_boot::UpdateModeRequest::HubReturn(result) => (crate::update_boot::UpdateModeRequest::None,
                crate::retained_runtime::record::BootSnapshot { hub_result: result, hub_return: true, record: Default::default(), ..boot }),
            crate::update_boot::UpdateModeRequest::SettingsAfterHub => (crate::update_boot::UpdateModeRequest::None,
                crate::retained_runtime::record::BootSnapshot { hub_settings: true, record: Default::default(), ..boot }),
            request => (request, boot),
        };
        // SAFETY: panel acquisition above granted the same sole SDK lease;
        // this starts only the deferred owner, not the input queue or task.
        run_acquired_deferred(board, pending, probe, move |mut board, pending, start, probe| {
            // SAFETY: this is the sole firmware startup thread and the native
            // owner's FnOnce callback, before queue/task creation. The guard
            // fails closed before any second reference can be formed. No other
            // code names these slots; all later access uses the returned loans.
            if STARTUP_TAKEN { stop(&mut log, Some((&mut board, logical)), reason(&StartFailure::Contract)); }
            STARTUP_TAKEN = true;
            #[cfg(feature = "dev-usb")]
            let bridge = &mut *(&raw mut STARTUP_BRIDGE);
            #[cfg(feature = "dev-usb")]
            let panels = &mut *(&raw mut STARTUP_PANELS);
            #[cfg(all(feature = "a4", feature = "wifi-update"))]
            let _request = if _request == UpdateModeRequest::AddBooks {
                UpdateModeRequest::BooksAfterAddBooks
            } else { _request };
            #[cfg(feature = "wifi-update")]
            if !matches!(_request, UpdateModeRequest::None | UpdateModeRequest::BooksAfterAddBooks) {
                #[cfg(feature = "a4")]
                let nvs = finish_panel(&mut board, &mut log, nvs);
                return run_update(board, pending, start, probe, log, nvs, logical, _request,
                    &mut crate::update_online_runtime::Online, action,
                    #[cfg(all(any(feature = "hub", feature = "a4"), feature = "dev-usb"))] bridge,
                    #[cfg(all(any(feature = "hub", feature = "a4"), feature = "dev-usb"))] panels,
                );
            }
            // SAFETY: keep crash dumps and SDK logs closed for the entire boot
            // if it can ever handle passwords. Newt's own USB transport stays live.
            #[cfg(all(feature = "a4", feature = "wifi-update"))]
            newt_c3_board::withhold_console();
            #[cfg(not(all(feature = "a4", feature = "wifi-update")))]
            newt_c3_board::allow_reading_crash_output();
            // SAFETY: only separate-boot devices lend. This precedes SD and input.
            let lend = crate::wifi_memory::lend();
            let mount = board.ensure_sd_mounted();
            #[cfg(feature = "a4")]
            let nvs = finish_panel(&mut board, &mut log, nvs);
            match mount {
                Ok(()) | Err(newt_c3_board::Error::Io) => {}
                Err(_) => stop(&mut log, Some((&mut board, logical)), "storage unavailable"),
            }
            let storage = crate::reading_storage::ReadingStorage {
                definition: &mut *(&raw mut READING_DEFINITION),
                home_refresh: &mut *(&raw mut READING_HOME_REFRESH),
                #[cfg(feature = "dev-usb")]
                bridge,
                #[cfg(feature = "dev-usb")]
                panels,
                title: &mut *(&raw mut READING_TITLE),
                home: &mut *(&raw mut READING_HOME),
                picture: &mut *(&raw mut READING_PICTURE),
            };
            crate::app_image::run(board, pending, start, probe, log, logical, &boot, nvs, lend, storage, action,
                _request == newt_core::update_mode_request::UpdateModeRequest::BooksAfterAddBooks)
        })
    }) };
    // Every startup failure above stops with its reason. Only a native owner
    // that never ran startup returns here; the log moved into that startup.
    let _ = failure;
    crate::start_failure::halt()
}

// Join the A4 worker before even loading calibration, including on the
// diagnostic paths. A failed begin has no framebuffer to paint a reason on.
#[cfg(feature = "a4")]
fn finish_panel(board: &mut Board<'_>, log: &mut impl core::fmt::Write, mut nvs: Sdk552) -> Sdk552 {
    if board.calibrate_vcom(&mut crate::nvs::NvsBlobBackend::new(&mut nvs)).is_err() {
        stop(log, None, "display buffer unavailable");
    }
    nvs
}

/// Frozen fail() reasons for the input start; the others name their step.
pub(crate) fn reason(failure: &StartFailure) -> &'static str {
    match failure {
        StartFailure::Queue => "input queue unavailable",
        StartFailure::Task => "input task unavailable",
        StartFailure::Board(_) => "input unavailable",
        StartFailure::Contract => "startup contract broken",
    }
}

/// On lending devices this boot owns every station/TLS path. Keep it visible
/// in the image, so the linked memory check can prove reading never reaches it.
// SAFETY: run's caller granted the same exclusive globals; this branch has
// neither lent Wi-Fi memory nor started input and it never enters reading.
#[cfg(feature = "wifi-update")]
#[inline(never)]
// Keep size-mode outlining from adding a call before console suppression.
// SAFETY: only a unique .text.* input section name, which the linker places
// with all other code, so the Hub's size build keeps this boundary whole.
#[cfg_attr(feature = "hub", unsafe(link_section = ".text.newt_run_update"))]
unsafe fn run_update<'sdk, O: Online>(board: Board<'sdk>, pending: PendingInput<'sdk>,
    start: InputStart<'_>, probe: Probe, log: crate::serial_console::SerialConsole,
    nvs: Sdk552, logical: &mut Frame, request: UpdateModeRequest, online: &mut O,
    action: crate::reader_action::Owner,
    #[cfg(all(any(feature = "hub", feature = "a4"), feature = "dev-usb"))]
    bridge: &'static mut MaybeUninit<crate::dev_usb::Bridge>,
    #[cfg(all(any(feature = "hub", feature = "a4"), feature = "dev-usb"))]
    panels: &'static mut MaybeUninit<crate::dev_usb::PanelRing>,
) -> StartFailure {
    // SAFETY: only the selected update boot reaches these SDK operations and
    // the filled view never moves; every success remains in this scope until reset.
    unsafe {
        // SAFETY: first step of the selected update boot on the sole startup thread.
        newt_c3_board::withhold_console();
        let mut ui = ModeUi::new(board, log, &probe,
            #[cfg(all(any(feature = "hub", feature = "a4"), feature = "dev-usb"))] bridge,
            #[cfg(all(any(feature = "hub", feature = "a4"), feature = "dev-usb"))] panels,
        );
        if ui.trace_heap("start").is_err() { crate::stop(); }
        crate::wifi_memory::run_constructors();
        let mut sdk = crate::update_native::Sdk::for_update_boot(&ui.bus.board);
        let failure = start.run(pending, |mut queue, mut control, mut task| {
            let mut events = Events { action: crate::reader_action::Trace::borrow(&action, ui.bus.board.monotonic_clock()), queue: &mut queue, control: &mut control,
                task: TaskAccess::Running(&mut task) };
            if ui.read_info().is_err() { crate::stop(); }
            let mut state = crate::update_state::State::new(nvs);
            #[cfg(not(feature = "a4"))]
            if request == UpdateModeRequest::AddBooks {
                #[cfg(not(feature = "dev-add-books-sta"))]
                crate::add_books::run(&mut ui, logical, &mut events, &mut state);
                #[cfg(feature = "dev-add-books-sta")]
                crate::add_books::run(&mut ui, logical, &mut events, &mut state, &mut sdk);
            }
            let card_ready = state.restore_clock(&mut ui.bus.board, &mut ui.clock);
            ui.begin_clock();
            ui.begin_modality();
            // Hub requests leave before run_started. Both paths need the saved light.
            #[cfg(feature = "a4")]
            state.restore_light(&mut ui.bus.board, &mut ui.light);
            // Only empty secret fields move into their final pinned slot.
            let mut view = core::pin::pin!(crate::update_runtime::empty_view(newt_c3_board::image::running_image_version()));
            let view = view.as_mut().get_unchecked_mut();
            // The Hub boot never reaches the update pages or offers. It starts
            // here, not in run_started, to keep that frame off its stack.
            #[cfg(feature = "hub")]
            if request == UpdateModeRequest::HubSync {
                crate::hub_sync::run(&mut ui, &mut state, view, logical, &mut sdk, &mut events,
                    #[cfg(feature = "multi-wifi")] crate::hub_sync::Trigger::Manual);
            }
            #[cfg(feature = "hub")]
            if matches!(request, UpdateModeRequest::HubSetup | UpdateModeRequest::HubJoin) {
                #[cfg(feature = "sim-hub-crypto")]
                {
                    use core::fmt::Write;
                    let [failed, missed] = newt_hub_protocol::crypto::vectors::run();
                    let [p256, control] =
                        newt_hub_protocol::crypto::vectors::p256::<crate::hub_p256::SdkP256>();
                    let (failed, missed) = (failed | (p256 << 6), missed | (control << 6));
                    let _ = writeln!(ui.bus.log, "Newt Hub crypto vectors: failures {failed}, missed controls {missed}");
                }
                crate::hub_bootstrap::run(&mut ui, &mut state, view, logical, &mut sdk, &mut events,
                    request == UpdateModeRequest::HubJoin);
            }
            #[cfg(feature = "hub")]
            if request == UpdateModeRequest::HubForget {
                crate::hub_bootstrap::forget(&mut ui, &mut state, view, logical, &mut sdk, &mut events);
            }
            #[cfg(feature = "hub")]
            if request == UpdateModeRequest::HubDetails {
                crate::hub_bootstrap::details(&mut ui, &mut state, view, logical, &mut sdk, &mut events);
            }
            #[cfg(feature = "hub")]
            match request {
                UpdateModeRequest::HubRemove =>
                    crate::hub_bootstrap::remove::run(&mut ui, &mut state, view, logical, &mut sdk, &mut events, 0),
                UpdateModeRequest::HubRemoveRetry(attempt) =>
                    crate::hub_bootstrap::remove::run(&mut ui, &mut state, view, logical, &mut sdk, &mut events, attempt),
                UpdateModeRequest::HubUpgrade =>
                    crate::hub_bootstrap::upgrade::run(&mut ui, &mut state, view, logical, &mut sdk, &mut events, 0),
                UpdateModeRequest::HubUpgradeRetry(attempt) =>
                    crate::hub_bootstrap::upgrade::run(&mut ui, &mut state, view, logical, &mut sdk, &mut events, attempt),
                _ => {}
            }
            crate::update_mode::run_boot(&mut ui, &mut state, view, logical,
                &mut sdk, &mut events, request, card_ready, online)
        });
        stop(&mut ui.bus.log, Some((&mut ui.bus.board, logical)), reason(&failure))
    }
}
