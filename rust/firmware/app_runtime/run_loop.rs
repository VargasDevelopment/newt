// SPDX-License-Identifier: MIT
//! Safe startup and the real queue/DEV/paint loop over one persistent reader.
use crate::{
    app_image::{Application, Events, Home, PressState, Reader, TaskAccess},
    app_power::{PreparedSleep, enter_sleep_quiesced},
    computer_setup::{self, Phase},
    board_clock::BoardBus,
    home_startup::{FirmwareCard, HomeRuntime},
    rest_app::Work,
    retained_runtime::record::BootSnapshot,
    sdk::Sdk552,
    serial_console::SerialConsole,
    start_failure::{RETAINED, stop},
};
#[cfg(feature = "dev-usb")]
use crate::{app_power::SleepTail, dev_usb};
use core::{convert::Infallible, fmt::Write};
use newt_c3_board::{Board, Error, PendingInput, PowerPress, Probe, hardware::HardwareError, wake_mark};
use newt_core::{app::{self, Action, Screen}, frame::{INPUT_CAPS, InteractionModality}, update_confirm};
use newt_input_policy::{self as input, Consumption, native::{QueueItem, QuiescedInput}, touch_dispatch::{HomeReturn, PanelAction}};
use newt_native_input_owner::{InputStart, StartFailure, TaskNotRunning};
use newt_ui_canvas::Frame;
#[cfg(feature = "a4")]
use super::frontlight::{Drawer, Input as DrawerInput};

/// One press's way into sleep, and the only owner of the A4 light on that way. `begin` puts the
/// light out and `sleep` needs an attempt, so no sleep starts lit. `abandon` relights, and so does
/// a `commit` that returns. An error needs no relight: it restarts Newt, and the boot restores the
/// saved light.
#[must_use]
struct SleepAttempt {
    /// The generation shown before a synthetic press.
    #[cfg(feature = "dev-usb")]
    synthetic: Option<u32>,
    #[cfg(feature = "dev-usb")]
    timer_wake: bool,
}
impl SleepAttempt {
    /// Goes before the reader's exit writes and the sleep paint, so the boost never loads the
    /// supply under them.
    fn begin(home: &mut Home<'_>, #[cfg(feature = "dev-usb")] synthetic: Option<u32>,
        #[cfg(feature = "dev-usb")] timer_wake: bool,
    ) -> Self {
        #[cfg(feature = "a4")]
        home.light.darken(&mut home.bus.board);
        #[cfg(not(feature = "a4"))]
        let _ = home;
        Self { #[cfg(feature = "dev-usb")] synthetic, #[cfg(feature = "dev-usb")] timer_wake }
    }

    /// The reader stays awake: show the saved light again.
    fn abandon(self, home: &mut Home<'_>) {
        #[cfg(feature = "a4")]
        home.light.cancel(&mut home.bus.board);
        #[cfg(not(feature = "a4"))]
        let _ = home;
    }

    /// Power down. Returns, abandoned, only when Power capture or the wake pin could not be set up.
    fn commit<'sdk>(self, home: &mut Home<'sdk>, input: &QuiescedInput<'_>, power_press: Option<&mut PowerPress<'_>>,
        queued_wake: bool, #[cfg(feature = "dev-usb")] visible_us: u32,
        prepare: &mut dyn FnMut(&mut Home<'sdk>, &dyn Fn() -> bool) -> PreparedSleep,
    ) {
        enter_sleep_quiesced(home, input, power_press, queued_wake,
            #[cfg(feature = "dev-usb")] SleepTail { visible_us, timer_wake: self.timer_wake }, prepare);
        self.abandon(home);
    }
}

#[derive(Debug)]
pub enum ImageError { Board(Error), Hardware(HardwareError), InputTask(TaskNotRunning) }
impl From<Error> for ImageError {
    fn from(error: Error) -> Self { Self::Board(error) }
}
impl From<HardwareError> for ImageError {
    fn from(error: HardwareError) -> Self { Self::Hardware(error) }
}
impl From<TaskNotRunning> for ImageError {
    fn from(error: TaskNotRunning) -> Self { Self::InputTask(error) }
}

/// On A4+Hub builds, place `Application` (~2.6 KiB) in one boot-long `Fixed`
/// allocation out of line so its stack frame unwinds before `start.run` and
/// in-process `HubSync` runs with full loop-task stack margin.
#[cfg(all(feature = "a4", feature = "hub"))]
#[inline(never)]
fn alloc_application<'sdk>(
    board: &mut Board<'sdk>,
    nvs: &mut Sdk552,
    probe: &Probe,
    definition: &'static mut core::mem::MaybeUninit<newt_tiny_app::Definition>,
    home_refresh: &'static mut core::mem::MaybeUninit<super::home_refresh::HomeRefresh>,
    #[cfg(feature = "dev-usb")] bridge: &'static mut core::mem::MaybeUninit<crate::dev_usb::Bridge>,
    #[cfg(feature = "dev-usb")] panels: &'static mut core::mem::MaybeUninit<crate::dev_usb::PanelRing>,
) -> Option<newt_sdk_heap::Fixed<Application<'sdk>>> {
    let app = Application::new(
        board, nvs, probe, definition, home_refresh,
        #[cfg(feature = "dev-usb")] bridge,
        #[cfg(feature = "dev-usb")] panels,
    ).ok()?;
    newt_sdk_heap::Fixed::try_new(app)
}

// The update boot shares the deferred input callback. Keep the reading
// owners out of that callback's live frame on a Hub network boot.
#[cfg_attr(feature = "hub", inline(never))]
pub fn run<'sdk>(mut board: Board<'sdk>, pending: PendingInput<'sdk>, start: InputStart<'_>,
    probe: Probe, mut log: SerialConsole, logical: &mut Frame, boot: &BootSnapshot, mut nvs: Sdk552,
    wifi_lend: crate::wifi_memory::WifiLend,
    storage: crate::reading_storage::ReadingStorage, action: crate::reader_action::Owner,
    return_to_books: bool,
) -> StartFailure {
    #[cfg(feature = "dev-usb")]
    let mut wifi_report = crate::wifi_memory::report::WifiLendReport::new(wifi_lend);
    #[cfg(not(feature = "dev-usb"))]
    let _ = wifi_lend;
    let crate::reading_storage::ReadingStorage { definition, home_refresh,
        #[cfg(feature = "dev-usb")] bridge,
        #[cfg(feature = "dev-usb")] panels, title, home: home_data, picture } = storage;
    #[cfg(not(all(feature = "a4", feature = "hub")))]
    let mut ui = match Application::new(&mut board, &mut nvs, &probe, definition, home_refresh,
        #[cfg(feature = "dev-usb")] bridge,
        #[cfg(feature = "dev-usb")] panels,
    ) {
        Ok(ui) => ui,
        Err(_) => stop(&mut log, Some((&mut board, logical)), "hardware unavailable"),
    };
    #[cfg(all(feature = "a4", feature = "hub"))]
    let mut ui = match alloc_application(&mut board, &mut nvs, &probe, definition, home_refresh,
        #[cfg(feature = "dev-usb")] bridge,
        #[cfg(feature = "dev-usb")] panels,
    ) {
        Some(ui) => ui,
        None => stop(&mut log, Some((&mut board, logical)), "hardware unavailable"),
    };
    ui.info.wake = Some(boot.reason().as_bytes());
    let mut home = HomeRuntime::restore_durable(BoardBus { board, log }, nvs, FirmwareCard);
    crate::reader_image::with_runtime(title, home_data, picture, |reader| {
        // Reader restore cannot depend on an input queue/task that does not
        // exist yet. Both one-shot magics are consumed once after arbitration.
        let trace = crate::reader_action::Trace::borrow(&action, home.bus.board.monotonic_clock());
        let restored = reader.boot(&mut home, &mut ui, boot, logical, trace);
        #[cfg(feature = "hub")]
        if boot.hub_settings { app::open_sync_settings(&mut ui.app); }
        #[cfg(feature = "a4")]
        {
            // Reader restore can replace AppState. The light probe belongs to this boot.
            ui.displayed.frontlight = Drawer::from_runtime(&home.light);
            ui.app.frontlight = ui.displayed.frontlight.is_some();
        }
        if home.consume_retained_boot().is_err() {
            stop(&mut home.bus.log, Some((&mut home.bus.board, logical)), RETAINED);
        }
        #[cfg(all(feature = "a4", feature = "wifi-update"))]
        let mut ready = Some(home);
        let failure = start.run(pending, |mut queue, mut control, mut task| {
            #[cfg(all(feature = "a4", feature = "wifi-update"))]
            let Some(home) = ready.as_ref() else { crate::app_power::stop() };
            let mut events = Events { action: crate::reader_action::Trace::borrow(&action, home.bus.board.monotonic_clock()), queue: &mut queue, control: &mut control, task: TaskAccess::Running(&mut task) };
            match after_input(
                #[cfg(all(feature = "a4", feature = "wifi-update"))] &mut ready,
                #[cfg(not(all(feature = "a4", feature = "wifi-update")))] &mut home,
                &mut ui, reader, logical, &mut events, restored, return_to_books,
                #[cfg(feature = "dev-usb")] &mut wifi_report,
            ) {
                Ok(never) => never,
                Err(_) => crate::app_power::stop(),
            }
        });
        #[cfg(all(feature = "a4", feature = "wifi-update"))]
        let Some(mut home) = ready else { crate::app_power::stop() };
        stop(&mut home.bus.log, Some((&mut home.bus.board, logical)), crate::app_startup::reason(&failure))
    })
}

fn after_input<'sdk>(
    #[cfg(all(feature = "a4", feature = "wifi-update"))] reading: &mut Option<Home<'sdk>>,
    #[cfg(not(all(feature = "a4", feature = "wifi-update")))] home: &mut Home<'sdk>,
    ui: &mut Application<'sdk>, reader: &mut impl Reader,
    logical: &mut Frame, events: &mut Events<'_, '_>, restored: bool, return_to_books: bool,
    #[cfg(feature = "dev-usb")] wifi_report: &mut crate::wifi_memory::report::WifiLendReport,
) -> Result<Infallible, ImageError> {
    #[cfg(all(feature = "a4", feature = "wifi-update"))]
    let home = reading.as_mut().ok_or(Error::Mode)?;
    ui.displayed.modality.begin();
    ui.read_info(home, events.action)?;
    home.begin_clock();
    ui.begin_press(reader);
    if return_to_books {
        wake_mark!(Destination, 2);
        enter_books(home, ui, reader, logical, events);
    } else if restored {
        wake_mark!(Destination, 1);
        events.action.begin();
        reader.open_boot(home, ui, logical, events);
    }
    else {
        let Application { app, quick_start, .. } = ui;
        let before = home.preferences.settings();
        // Done on a Sync result chose Settings: an unfinished Quick Start waits for the next boot.
        let chosen = cfg!(feature = "hub") && app.screen == Screen::Device;
        if home.begin_quick_start(app, quick_start, &mut newt_core::quick_start::Facts::default(), chosen)
            && home.preferences.settings() != before
        {
            reader.preferences_result(!home.preferences.unavailable(), home.preferences.settings());
        }
        // First Breath greets a first install's welcome; it starts once the welcome paints.
        #[cfg(feature = "a4")]
        if home.preferences.first_install && super::frontlight::welcome_showing(ui) {
            home.light.arm_breath();
        }
        // Only now is it known whether this wake shows Home or Quick Start.
        wake_mark!(Destination, if ui.app.screen == Screen::QuickStart { 3 } else { 0 });
    }
    let mut initial = true;
    let mut refuse = computer_setup::Refuse::default();
    loop {
        #[cfg(all(feature = "a4", feature = "wifi-update"))]
        let home = reading.as_mut().ok_or(Error::Mode)?;
        if ui.app.screen == Screen::QuickStart {
            quick_start_loop(home, ui, reader, logical, events, initial,
                #[cfg(feature = "dev-usb")] wifi_report)?;
        } else {
            loop_body(home, ui, reader, logical, events, &mut refuse, false, initial,
                #[cfg(feature = "dev-usb")] wifi_report)?;
        }
        initial = false;
        #[cfg(all(feature = "a4", feature = "wifi-update"))]
        if home.network != Default::default() {
            // Both the settings dispatch and Quick Start's serial listener have
            // unwound. Close the source before taking any radio or TLS workspace.
            reader.close_source(home)?;
            let destination = crate::update_ui::NetworkUi::visit(reading, ui, logical, events)?;
            let home = reading.as_mut().ok_or(Error::Mode)?;
            match destination {
                crate::update_mode::Destination::Home if can_return_home(ui) => {
                    let mut back = HomeReturn::default();
                    back.start();
                    while back.take() {
                        let result = ui.dispatch(home, reader, logical, Action::Back, false, true, events)?;
                        back.settle(result.changed, ui.app.screen != Screen::Home);
                    }
                }
                crate::update_mode::Destination::Books => enter_books(home, ui, reader, logical, events),
                #[cfg(feature = "hub")]
                crate::update_mode::Destination::HubSync(result) => {
                    // Match separate-boot HubReturn: ignore non-Power presses queued while
                    // the Syncing card stays on glass during SD remount and book reopen.
                    ui.home_unseen = true;
                    reader.note_input(home.bus.board.millis());
                    ui.read_info(home, events.action)?;
                    ui.begin_press(reader);
                    reader.finish_hub_sync(home, ui, logical, events, result);
                    if !continues_reopen(ui, reader) {
                        paint(home, ui, reader, logical, events, true, false)?;
                    }
                    finish_action(events, home);
                    #[cfg(feature = "dev-usb")]
                    ui.bridge.render_returned(ui.displayed.generation, true);
                    continue;
                }
                crate::update_mode::Destination::Caller | crate::update_mode::Destination::Home => {}
            }
            reader.note_input(home.bus.board.millis());
            ui.read_info(home, events.action)?;
            paint(home, ui, reader, logical, events, true, false)?;
            finish_action(events, home);
            #[cfg(feature = "dev-usb")]
            ui.bridge.render_returned(ui.displayed.generation, true);
        }
    }
}

#[inline(always)]
fn enter_books<'sdk>(home: &mut Home<'sdk>, ui: &mut Application<'sdk>, reader: &mut impl Reader,
    logical: &mut Frame, events: &mut Events<'_, '_>,
) {
    ui.app.screen = Screen::Library;
    events.action.begin();
    reader.work(home, ui, Work::EnterLibrary, logical, events);
}

#[inline(always)]
// First-run setup owns its durable step. Replaying Back would rewind it to Welcome.
fn can_return_home(ui: &Application<'_>) -> bool {
    ui.app.screen != Screen::Home && ui.visit.setup_phase() == Phase::Idle
        && (ui.app.screen != Screen::QuickStart || ui.quick_start.from_settings)
}

#[inline(never)]
fn quick_start_loop<'sdk>(home: &mut Home<'sdk>, ui: &mut Application<'sdk>, reader: &mut impl Reader,
    logical: &mut Frame, events: &mut Events<'_, '_>, initial: bool,
    #[cfg(feature = "dev-usb")] wifi_report: &mut crate::wifi_memory::report::WifiLendReport,
) -> Result<(), ImageError> {
    let Some(mut owner) = home.bus.log.take_receiver() else { return Err(Error::Io.into()); };
    // Mask RX before the first paint, and keep the FIFO loan across fragments
    // and paints. The SDK ISR drops packet tails when its queue fills.
    let result = {
        let mut listener = computer_setup::Listener::new(owner.receive());
        loop_body(home, ui, reader, logical, events, &mut listener, true, initial,
            #[cfg(feature = "dev-usb")] wifi_report)
    };
    home.bus.log.return_receiver(owner);
    if let Some(attempt) = result? { sleep(home, ui, reader, logical, events, attempt)?; }
    Ok(())
}

#[inline(never)]
fn loop_body<'sdk>(home: &mut Home<'sdk>, ui: &mut Application<'sdk>, reader: &mut impl Reader,
    logical: &mut Frame, events: &mut Events<'_, '_>, receive: &mut dyn computer_setup::Receive,
    listening: bool, initial: bool,
    #[cfg(feature = "dev-usb")] wifi_report: &mut crate::wifi_memory::report::WifiLendReport,
) -> Result<Option<SleepAttempt>, ImageError> {
    if initial {
        let force = !ui.press_answered();
        if ui.app.screen != Screen::Sleeping && !continues_reopen(ui, reader) {
            paint(home, ui, reader, logical, events, force, false)?;
        }
        finish_action(events, home);
    }
    while (ui.app.screen == Screen::QuickStart) == listening {
        #[cfg(feature = "a4")]
        home.bus.board.service_display_idle();
        #[cfg(feature = "a4")]
        if home.light.breathing() {
            if super::frontlight::welcome_showing(ui) {
                home.light.breathe(home.bus.board.millis(), &mut home.bus.board);
            } else {
                home.light.end_breath(&mut home.bus.board);
            }
        }
        // It may read the card, so the stale presses are dropped first.
        if !ui.home_unseen { finish_first_paint(home, ui, reader, logical, &events)?; }
        let held_usb = ui.visit.setup_holds_usb();
        if !held_usb {
            let ready = listening && ui.visit.setup_phase() == Phase::Idle;
            #[cfg(feature = "dev-usb")]
            poll_with_setup(home, ui, reader, logical, events, Some((receive, ready)))?;
            #[cfg(not(feature = "dev-usb"))]
            for _ in 0..64 { if receive.read(ready, home.bus.board.millis()) < 0 { break; } }
        }
        #[cfg(feature = "dev-usb")]
        let generation_before = ui.displayed.generation;
        #[cfg(feature = "dev-usb")]
        let mut synthetic_consumed = false;
        let mut attempt = None;
        let mut changed = false;
        let mut moved = false;
        // A timed-out action's Home is on the panel by now, so this drain is the
        // last that can hold a press made before it.
        let home_painted = ui.home_unseen;
        let mut home_return = HomeReturn::default();
        // Each press holds the shown targets until its repaint, so no later tap
        // dispatches before it. See the release after this drain.
        #[cfg(feature = "a4")]
        let shown_page = super::touch_selection::page(ui, reader);
        loop {
            #[cfg(feature = "dev-usb")]
            let mut cancellation = false;
            let (action, physical, button, index) = if INPUT_CAPS.touch.is_some() && home_return.take() {
                // The Home key's Backs go ahead of anything queued after it.
                reader.note_input(home.bus.board.millis());
                ui.begin_press(reader);
                (Action::Back, true, None, None)
            } else if let Some(item) = events.queue.try_receive() {
                // Any press ends First Breath before it is handled.
                #[cfg(feature = "a4")]
                home.light.end_breath(&mut home.bus.board);
                let button = match &item {
                    QueueItem::Physical(event) => event.queue_code(),
                    QueueItem::Synthetic { button, .. } => *button,
                };
                #[cfg(feature = "dev-usb")]
                let sleep_timer = matches!(item, QueueItem::Synthetic { .. })
                    && button == dev_usb::SLEEP_TIMER_BUTTON;
                #[cfg(not(feature = "dev-usb"))]
                let sleep_timer = false;
                let stale = ui.home_unseen && button != input::Button::Power as u8 && !sleep_timer;
                // Frozen noteCoverInput precedes ticket admission and navigation.
                if !stale { reader.note_input(home.bus.board.millis()); }
                let physical = matches!(&item, QueueItem::Physical(_));
                if ui.visit.setup_holds_usb() && !physical { continue; }
                #[cfg(feature = "dev-usb")]
                match &item {
                    QueueItem::Physical(_) => ui.bridge.physical_input(),
                    QueueItem::Synthetic { ticket, .. } => {
                        let clock = home.bus.board.monotonic_clock();
                        let connected = home.bus.log.dev_channel(clock, &mut ui.usb_link.watch).connected();
                        let now = clock.millis();
                        let accepted = events.task.gate().with_pending(|pending| {
                            ui.bridge.consume_pending(pending, *ticket, connected, now)
                        });
                        if !accepted || !acknowledge(home, ui, reader, logical, events, *ticket, receive)? { continue; }
                        synthetic_consumed = true;
                        #[cfg(feature = "touch-ui")]
                        if button == input::native::TOUCH_TICKET { continue; }
                    }
                }
                // A press made before that Home shows is only consumed, except
                // Power: any other effect could reach a later press (#199).
                if stale {
                    if let QueueItem::Physical(event) = item {
                        let _ = events.control.consume_physical(event, input_screen(ui.app.screen));
                    }
                    continue;
                }
                if physical || cfg!(feature = "dev-usb") { ui.begin_press(reader); }
                let action = match item {
                    QueueItem::Physical(event) => {
                        // A queued shelf release must never activate a details row.
                        let screen = if ui.visit.in_details() { input::Screen::Other } else { input_screen(ui.app.screen) };
                        match events.control.consume_physical(event, screen) {
                            Consumption::Action(action) => Some(action),
                            Consumption::CancelBack { dispatch_back } => {
                                #[cfg(feature = "dev-usb")]
                                { cancellation = true; }
                                changed = true;
                                dispatch_back.then_some(input::Action::Back)
                            }
                            Consumption::Ignored => None,
                        }
                    }
                    QueueItem::Synthetic { button, .. } => {
                        #[cfg(feature = "dev-usb")]
                        {
                            if button == dev_usb::PURGE_CACHE_BUTTON {
                                changed |= reader.purge_cache(home, ui);
                                continue;
                            }
                            if sleep_timer { Some(input::Action::Sleep) }
                            else { synthetic_action(button, ui.app.screen) }
                        }
                        #[cfg(not(feature = "dev-usb"))]
                        { let _ = button; None }
                    }
                };
                let Some(action) = action else { continue; };
                let action = newt_input_policy::facing(core_action(action), button, ui.app.screen, ui.displayed.orientation());
                (action, physical, Some(button), None)
            } else if INPUT_CAPS.touch.is_some() && let Some((panel, physical)) = {
                #[cfg(feature = "a4")]
                { ui.take_panel(home, events, &mut changed, home_painted) }
                #[cfg(not(feature = "a4"))]
                { events.take_panel(&mut ui.displayed.touch,
                    #[cfg(all(feature = "dev-usb", feature = "touch-ui"))] ui.bridge,
                    #[cfg(all(feature = "dev-usb", feature = "touch-ui"))] home.bus.board.millis()) }
            } {
                // Saving is the one setup phase with nothing to tap. Once Home has
                // painted after a timeout, panel events are already generation-checked
                // against Home's confirmed visibility epoch (unlike physical buttons).
                if (ui.home_unseen && !home_painted) || ui.visit.setup_phase() == Phase::Saving { continue; }
                #[cfg(feature = "dev-usb")]
                if physical { ui.bridge.physical_input(); }
                let PanelAction::Tap(tap) = panel else {
                    #[cfg(feature = "a4")]
                    if ui.displayed.frontlight.as_mut().is_some_and(|drawer| drawer.close(home)) {
                        ui.frontlight_paint_needed();
                        changed = true;
                        if ui.app.screen == Screen::Home { break; }
                    }
                    if can_return_home(ui) {
                        home_return.start();
                    }
                    continue;
                };
                reader.note_input(home.bus.board.millis());
                ui.begin_press(reader);
                (tap.action, physical, None, tap.index)
            } else {
                break;
            };
            #[cfg(not(feature = "dev-usb"))]
            let _ = button;
            if INPUT_CAPS.touch.is_some() {
                #[cfg(feature = "a4")]
                ui.displayed.hold_touch(events.control);
                if let Some(index) = index {
                    let tap = input::ResolvedTap { action, index: Some(index) };
                    if input::touch_dispatch::action_with_selection(tap, |index| super::touch_selection::select(ui, reader, index)).is_none() {
                        if !changed && !moved { ui.displayed.resume_touch(events.control); }
                        continue;
                    }
                }
                // Physical queue presses have a button code. Panel taps and the
                // Backs from the Home key use the same touch modality.
                if (physical || button.is_none()) && ui.displayed.modality.observe(
                    if button.is_some() { InteractionModality::ButtonNavigation } else { InteractionModality::TouchDirect },
                    action, ui.app.screen == Screen::EpubReading && reader.panel() == newt_reader_ui::ReaderPanel::Page,
                ) {
                    ui.home_refresh.invalidate_home();
                    newt_library_current_ui::invalidate_frame(&mut ui.library);
                    changed = true;
                }
            }
            // The frontlight drawer answers some actions itself; those count too.
            wake_mark!(ActionAccepted, button.map_or(0x100, u16::from));
            #[cfg(feature = "a4")]
            if let DrawerInput::Repaint = ui.frontlight_action(home, action) {
                ui.frontlight_paint_needed();
                changed = true;
                break;
            }
            #[cfg(feature = "dev-usb")]
            let before = (ui.app.screen, reader.facts().opened, home.bus.board.millis());
            events.action.begin();
            let zone_move = ui.app.screen == Screen::Device && ui.app.zone_list_open
                && matches!(action, Action::Previous | Action::Next);
            let updated = ui.app.about == app::AboutView::Updated;
            let setup_phase = ui.visit.setup_phase();
            if setup_phase != Phase::Idle {
                match (setup_phase, action) {
                    (Phase::Books, Action::Back) => ui.visit.reset_setup(),
                    (phase, Action::Sleep) if computer_setup::accepts_sleep(phase) => {
                        ui.visit.reset_setup();
                    }
                    _ => {
                        changed |= computer_setup::press(home, ui, reader, action, physical);
                        if INPUT_CAPS.touch.is_some() && !changed && !moved { ui.displayed.resume_touch(events.control); }
                        continue;
                    }
                }
            }
            let vertical = matches!(button, Some(4 | 5));
            attempt = (action == Action::Sleep).then(|| SleepAttempt::begin(home,
                #[cfg(feature = "dev-usb")] synthetic_consumed.then_some(generation_before),
                #[cfg(feature = "dev-usb")] (!physical && button == Some(dev_usb::SLEEP_TIMER_BUTTON))));
            let dispatched = ui.dispatch(home, reader, logical, action, vertical, physical, events)?;
            #[cfg(all(feature = "a4", feature = "wifi-update"))]
            if home.network != Default::default() {
                ui.displayed.invalidate_touch(events.control);
                finish_action(events, home);
                return Ok(None);
            }
            // The Updated page follows a whole install, so its Home starts from a clear. Later
            // presses wait for that paint: one could otherwise spend the clear elsewhere.
            let left_updated = updated && ui.app.screen == Screen::Home;
            if left_updated { ui.ui_refresh.owe_full(); }
            let work_changed = match dispatched.work {
                Work::None => false,
                work => reader.work(home, ui, work, logical, events),
            };
            #[cfg(all(feature = "a4", feature = "hub"))]
            if home.network != Default::default() {
                ui.displayed.invalidate_touch(events.control);
                finish_action(events, home);
                return Ok(None);
            }
            // Release the open's stack before leasing statistics and committing progress.
            // Complete the pair before another input can change the acknowledged page.
            reader.publish_accepted_open(home, ui, logical, events);
            // A failed or timed-out reader exit can answer Power without sleeping.
            if ui.app.screen != Screen::Sleeping && let Some(attempt) = attempt.take() { attempt.abandon(home); }
            if zone_move { moved |= dispatched.changed; } else { changed |= dispatched.changed; }
            if INPUT_CAPS.touch.is_some() {
                let leavable = ui.app.screen != Screen::Home && ui.app.screen != Screen::Sleeping;
                home_return.settle(dispatched.changed || work_changed, leavable);
            }
            changed |= work_changed || ui.press_answered();
            sync_back_button(ui, events.control);
            #[cfg(feature = "dev-usb")]
            if !cancellation && let Some(button) = button {
                reader.consumed_input(physical, button, action, before.2, before.0, ui.app.screen, before.1);
            }
            if INPUT_CAPS.touch.is_some() && !changed && !moved { ui.displayed.resume_touch(events.control); }
            // Show the destructive choice before accepting a new navigation sequence.
            if matches!(&ui.visit, crate::rest_app::VisitState::Details(book) if book.page.confirming()) {
                events.queue.discard_navigation(events.control.back_button());
                break;
            }
            if left_updated || attempt.is_some() { break; }
        }
        // A press that left the shown page retires its targets before anything
        // repaints: a tap aimed at the old page must never land on the new one.
        // An open drawer guards its own changed controls per contact (see Drawer::note_painted).
        #[cfg(feature = "a4")]
        {
            use super::touch_selection::Page;
            let page = super::touch_selection::page(ui, reader);
            let drawer_stayed_open = matches!((shown_page, page), (Some(Page::Drawer(_)), Some(Page::Drawer(_))));
            let retires = !drawer_stayed_open && (shown_page.is_none() || page != shown_page);
            if ui.displayed.touch_held() && (retires || continues_reopen(ui, reader)) {
                ui.displayed.suspend_touch(events.control);
            }
        }
        if let Some(request) = receive.take()
            && ui.app.screen == Screen::QuickStart && ui.visit.setup_phase() == Phase::Idle
        {
            if INPUT_CAPS.touch.is_some() { ui.displayed.invalidate_touch(events.control); }
            ui.quick_start.notice = newt_core::quick_start::Notice::None;
            ui.visit.start_setup(request, home.bus.board.millis());
            changed = true;
        }
        changed |= computer_setup::tick(home, ui, reader);
        if held_usb && !ui.visit.setup_holds_usb() { receive.discard(); }
        if home_painted { ui.home_unseen = false; }
        let dropped = events.control.take_dropped();
        if dropped != 0 { let _ = writeln!(home.bus.log, "Input queue overflow: {} presses lost", dropped); }
        if let Some(attempt) = attempt {
            if listening { return Ok(Some(attempt)); }
            sleep(home, ui, reader, logical, events, attempt)?;
            continue;
        }
        #[cfg(feature = "a4")]
        let touching_drawer = ui.displayed.frontlight.as_ref().is_some_and(Drawer::touching);
        #[cfg(not(feature = "a4"))]
        let touching_drawer = false;
        if !changed && ui.app.screen == Screen::Library
            && let crate::rest_app::VisitState::Details(book) = &ui.visit
            && book.stats.as_ref().is_some_and(|s| s.pending_paint)
        {
            changed = true;
        }
        wake_mark!(ActionSettled, u16::from(changed || moved));
        if changed || moved {
            ui.read_info(home, events.action)?;
            if !continues_reopen(ui, reader) {
                paint(home, ui, reader, logical, events, false, !changed)?;
                #[cfg(feature = "a4")]
                if let (Some(super::touch_selection::Page::Drawer(before)), Some(drawer)) =
                    (shown_page, &mut ui.displayed.frontlight)
                {
                    drawer.note_painted(before, ui.displayed.visible_at_ms.wrapping_sub(1));
                }
            }
        } else if !touching_drawer && background_ready(ui) && home.bus.board.millis().wrapping_sub(ui.last_battery_read) >= 60_000 {
            let previous = (ui.info.battery_known, ui.info.battery_percent);
            ui.read_info(home, events.action)?;
            let different = previous.0 != ui.info.battery_known || ui.info.battery_known && previous.1 != ui.info.battery_percent;
            if different || matches!(ui.app.screen, Screen::Home | Screen::Device | Screen::Stats) {
                // A clock or battery repaint keeps a page's targets live as a press does.
                #[cfg(feature = "a4")]
                if super::touch_selection::page(ui, reader).is_some() { ui.displayed.hold_touch(events.control); }
                paint(home, ui, reader, logical, events, false, ui.app.screen == Screen::Home)?;
            }
        }
        #[cfg(feature = "a4")]
        if home.light.pending() {
            home.light.poll(home.bus.board.millis(), &mut home.bus.board);
        }
        // Frozen completeReaderHousekeeping/report precede action completion
        // and deferred metadata/idle work. Only the actual Runtime write arms
        // this one report; its own backpressure guard runs every pass.
        #[cfg(feature = "dev-usb")]
        {
            if ui.runtime_lows.publish(&ui.bridge, &mut home.bus.log, &mut ui.hardware) { wifi_report.arm(); }
            ui.usb_link.publish(ui.bridge, &mut home.bus.log);
            wifi_report.publish(&mut home.bus.log, &ui.bridge);
        }
        events.action.complete(&mut home.bus.log, || {
            #[cfg(feature = "dev-usb")]
            if synthetic_consumed {
                ui.bridge.render_returned(ui.displayed.generation, ui.displayed.generation != generation_before);
            }
        });
        // Home was just painted: drop the stale presses before any idle card work.
        #[cfg(feature = "a4")]
        if ui.displayed.touch.get().is_some_and(|touch| touch.has_pending()) { continue; }
        if ui.home_unseen { continue; }
        if touching_drawer || ui.visit.setup_holds_usb() || !background_ready(ui) { crate::app_power::delay_ms(10); continue; }
        let (repaint, delay) = reader.idle(home, ui, logical, events);
        reader.publish_accepted_open(home, ui, logical, events);
        if repaint && !continues_reopen(ui, reader) {
            // An idle cover or stats repaint keeps an open drawer live.
            #[cfg(feature = "a4")]
            if ui.frontlight_allowed() && ui.displayed.frontlight.as_ref().is_some_and(Drawer::is_open) {
                ui.displayed.hold_touch(events.control);
            }
            paint(home, ui, reader, logical, events, false, false)?;
        }
        if events.action.running() { finish_action(events, home); }
        if (ui.app.screen == Screen::QuickStart) != listening { break; }
        crate::app_power::delay_ms(delay);
    }
    Ok(None)
}

fn finish_action(events: &Events<'_ , '_>, home: &mut Home<'_>) {
    events.action.complete(&mut home.bus.log, || {});
}

fn continues_reopen(ui: &Application<'_>, reader: &impl Reader) -> bool {
    let facts = reader.facts();
    facts.defers_paint(ui.app.screen)
}
fn background_ready(ui: &Application<'_>) -> bool {
    #[cfg(feature = "dev-usb")]
    { ui.bridge.background_work_ready() }
    #[cfg(not(feature = "dev-usb"))]
    { let _ = ui; true }
}
pub fn paint(home: &mut Home<'_>, ui: &mut Application<'_>, reader: &mut impl Reader,
    logical: &mut Frame, events: &mut Events<'_, '_>, force: bool, status_only: bool,
) -> Result<(), Error> {
    // A screen change can disallow the drawer before page() reflects the close;
    // retire its hold here so stale drawer taps never leak onto the new screen.
    #[cfg(feature = "a4")]
    if !ui.frontlight_allowed() && let Some(drawer) = &mut ui.displayed.frontlight
        && drawer.close(home)
    {
        ui.displayed.suspend_touch(events.control);
    }
    // First Breath lights only the welcome: no repaint may hold it over another page.
    #[cfg(feature = "a4")]
    if !super::frontlight::welcome_showing(ui) { home.light.end_breath(&mut home.bus.board); }
    ui.settle_press(reader);
    sync_back_button(ui, events.control);
    if ui.app.screen != Screen::Library {
        ui.shelf_covers.invalidate();
    }
    let result = match ui.app.screen {
        Screen::Home => {
            let view = reader.home_view(home);
            ui.paint_home(home, view, logical, force, status_only, events.control, events.action)
        }
        Screen::Library => {
            for _ in 0..2 {
                let shelf_state = reader.library_cover_state();
                let Some(painted) = ui.paint_library(home, logical, force, super::display::Composition::new(events.action), shelf_state, events.control, Some(events.queue), events.action)? else {
                    break;
                };
                if painted.mount_changed {
                    if ui.scan_library(home, reader, logical, events.control, events.action).is_err() {
                        crate::app_power::stop();
                    }
                    continue;
                }
                if painted.includes_cover {
                    reader.note_library_paint(painted.view, painted.any_making, home.bus.board.millis());
                } else {
                    reader.note_paint(ui.app.screen, ui.displayed.generation, false, home.bus.board.millis());
                }
                #[cfg(feature = "dev-usb")]
                reader.completed_paint(ui.app.screen, ui.displayed.generation);
                break;
            }
            Ok(None)
        }
        Screen::Reading => ui.paint_sample(home, logical, force, events.control, events.action).map(|painted| painted.then_some(true)),
        Screen::EpubReading | Screen::Sleeping => reader.paint(home, ui, logical, events, force)
            .map(|painted| painted.then_some(true)),
        _ => ui.paint_system(home, logical, crate::app_dev::build_identity(), force, events.control, events.action).map(|painted| painted.then_some(true)),
    };
    if let Some(includes_cover) = result? {
        reader.note_paint(ui.app.screen, ui.displayed.generation, includes_cover, home.bus.board.millis());
        #[cfg(feature = "dev-usb")]
        reader.completed_paint(ui.app.screen, ui.displayed.generation);
    }
    // No frame completed, so the held one is still on the panel.
    #[cfg(feature = "a4")]
    if ui.displayed.touch_held() { ui.displayed.resume_touch(events.control); }
    Ok(())
}

fn sync_back_button(ui: &Application<'_>, control: &input::UiControl<'_>) {
    control.set_book_tile(ui.app.screen == Screen::Library && !ui.library.add_books_focused
        && ui.library.add_books_page.is_none() && !ui.visit.in_details()
        && ui.catalog.as_ref().is_some_and(|c| ui.library.selected < c.size()));
    control.set_clockwise_back(app::clockwise_book(ui.app.screen, ui.displayed.orientation()));
}

fn finish_first_paint(home: &mut Home<'_>, ui: &mut Application<'_>, reader: &mut impl Reader,
    logical: &mut Frame, events: &Events<'_, '_>,
) -> Result<(), Error> {
    if !ui.displayed.valid || ui.press != PressState::Idle { return Ok(()); }
    ui.confirm_first_paint(home);
    if ui.first_screen != update_confirm::FirstScreen::Confirmed || ui.app.screen != Screen::Home { return Ok(()); }
    ui.first_screen = update_confirm::FirstScreen::Noted;
    if let Some(saved) = home.choose_reader_orientation() {
        reader.preferences_result(saved, home.preferences.settings());
    }
    let running = crate::app_dev::image_identity();
    let loaded = home.load_seen_build();
    if loaded == newt_core::durable::Load::Loaded(running) { return Ok(()); }
    if matches!(loaded, newt_core::durable::Load::Loaded(_)) {
        if INPUT_CAPS.touch.is_some() { ui.displayed.invalidate_touch(events.control); }
        ui.app.screen = Screen::Device;
        ui.app.about = app::AboutView::Updated;
        if ui.paint_system(home, logical, crate::app_dev::build_identity(), true, events.control, events.action)? {
            reader.note_paint(ui.app.screen, ui.displayed.generation, true, home.bus.board.millis());
        }
    }
    home.note_seen_build(running);
    Ok(())
}

#[cfg(feature = "dev-usb")]
pub fn poll(home: &mut Home<'_>, ui: &mut Application<'_>, reader: &impl Reader,
    logical: &Frame, events: &mut Events<'_, '_>,
) -> Result<(), ImageError> {
    poll_with_setup(home, ui, reader, logical, events, None)
}

#[cfg(feature = "dev-usb")]
fn poll_with_setup(home: &mut Home<'_>, ui: &mut Application<'_>, reader: &impl Reader,
    logical: &Frame, events: &mut Events<'_, '_>, setup: Option<(&mut dyn computer_setup::Receive, bool)>,
) -> Result<(), ImageError> {
    let facts = super::publication::Facts::current(ui);
    super::publication::Published { facts, displayed: &ui.displayed, hardware: &mut ui.hardware,
        bridge: &mut ui.bridge, link: &mut ui.usb_link.watch, panels: &ui.panels, writes: true }.poll(home, reader, logical, events, setup).map_err(ImageError::from)
}

#[cfg(feature = "dev-usb")]
fn acknowledge(home: &mut Home<'_>, ui: &mut Application<'_>, reader: &impl Reader,
    logical: &Frame, events: &mut Events<'_, '_>, ticket: u32, receive: &mut dyn computer_setup::Receive,
) -> Result<bool, ImageError> {
    let clock = home.bus.board.monotonic_clock();
    let started = clock.millis();
    let mut elapsed = 0;
    let mut accepted = false;
    while ui.bridge.consumption_pending(ticket) {
        elapsed = clock.millis().wrapping_sub(started);
        if elapsed >= 1000 { ui.bridge.physical_input(); break; }
        poll_with_setup(home, ui, reader, logical, events, Some((receive, false)))?;
        elapsed = clock.millis().wrapping_sub(started);
        if elapsed >= 1000 { ui.bridge.physical_input(); break; }
        if ui.bridge.consumption_acknowledged(ticket) { accepted = true; break; }
        crate::app_power::delay_ms(1);
    }
    if elapsed > 200 {
        let _ = super::trace::row(&mut home.bus.log, 80, format_args!("BG slow: work=input-ack ms={}\n", elapsed));
    }
    Ok(accepted)
}

fn sleep(home: &mut Home<'_>, ui: &mut Application<'_>, reader: &mut impl Reader,
    logical: &mut Frame, events: &mut Events<'_, '_>, attempt: SleepAttempt,
) -> Result<(), ImageError> {
    let now = home.bus.board.millis();
    let Events { queue, control, task, action: trace } = events;
    task.with_suspended(|suspended, input| newt_c3_board::with_power_press(&input, |power_press| {
        let mut events = Events { queue, control, action: *trace, task: suspended };
        // Frozen sleep_input_runtime.h retires cancellation before a live
        // sleep image. The same native suspension lasts through power entry.
        let mut queued_wake = false;
        while let Some(item) = events.queue.try_receive() {
            if let QueueItem::Physical(event) = item {
                queued_wake |= event.queue_code() == input::Button::Power as u8;
                let _ = events.control.consume_physical(event, input_screen(ui.app.screen));
            }
        }
        #[cfg(feature = "dev-usb")]
        let visible_us;
        {
            let _exit = if ui.app.resume_screen == Screen::EpubReading {
                events.action.boundary(crate::reader_action::ActionStage::MarkClose as u8);
                Some(events.action.scope(crate::reader_action::ActionStage::READER_EXIT))
            } else { None };
            paint(home, ui, reader, logical, &mut events, true, false)?;
            #[cfg(feature = "dev-usb")]
            { visible_us = home.bus.board.micros(); }
            let wake_requested = || queued_wake || power_press.as_deref()
                .is_some_and(newt_c3_board::PowerPress::requested);
            if reader.finish_sleep(home, ui, logical, &mut events, now, &wake_requested) {
                paint(home, ui, reader, logical, &mut events, true, false)?;
            }
        }
        finish_first_paint(home, ui, reader, logical, &events)?;
        events.action.complete(&mut home.bus.log, || {
            #[cfg(feature = "dev-usb")]
            if let Some(before) = attempt.synthetic {
                ui.bridge.render_returned(ui.displayed.generation, ui.displayed.generation != before);
            }
        });
        #[cfg(feature = "dev-usb")]
        {
            ui.bridge.going_to_sleep();
            let clock = home.bus.board.monotonic_clock();
            let started = clock.millis();
            while (ui.bridge.output_pending() || ui.bridge.request_pending()) && clock.millis().wrapping_sub(started) < 250 {
                poll(home, ui, reader, logical, &mut events)?;
                crate::app_power::delay_ms(1);
            }
        }
        attempt.commit(home, &input, power_press, queued_wake,
            #[cfg(feature = "dev-usb")] visible_us,
            &mut |home, wake_requested| reader.prepare_sleep(home, ui, logical, &mut events, wake_requested));
        app::wake(&mut ui.app);
        let now = home.bus.board.millis();
        reader.cancel_sleep(home, now);
        let _ = home.bus.board.with_retained(|mut words| words.clear_sd_resume_magic());
        let _ = home.bus.log.write_str("Newt sleep: no wake pin\n");
        Ok::<_, ImageError>(())
    }))??;
    // An abandoned attempt resumed the existing task after restoring the
    // live app/tracker; its replacement frame is outside that suspension.
    paint(home, ui, reader, logical, events, true, false)?;
    Ok(())
}

fn input_screen(screen: Screen) -> input::Screen {
    match screen {
        Screen::Home => input::Screen::Home,
        Screen::EpubReading => input::Screen::EpubReading,
        Screen::Library => input::Screen::Library,
        _ => input::Screen::Other,
    }
}
const fn core_action(action: input::Action) -> Action {
    match action { input::Action::Previous => Action::Previous, input::Action::Next => Action::Next,
        input::Action::Activate => Action::Activate, input::Action::Back => Action::Back,
        input::Action::Sleep => Action::Sleep, input::Action::Read => Action::Read,
        input::Action::BookDetails => Action::BookDetails }
}
// Bind Salamander's physical-to-logical system-screen map to ButtonContract's PhysicalInput.
const _: () = {
    use newt_system_ui::PhysicalInput as P;
    const PAIRS: [(input::Button, P); 7] = [
        (input::Button::Back, P::Back), (input::Button::Confirm, P::Confirm),
        (input::Button::Left, P::Left), (input::Button::Right, P::Right),
        (input::Button::Up, P::Up), (input::Button::Down, P::Down),
        (input::Button::Power, P::Power),
    ];
    let mut i = 0;
    while i < PAIRS.len() {
        let (btn, physical) = PAIRS[i];
        let actual = core_action(input::action_for_button(btn, input::Screen::Other)) as u8;
        let expected = physical.system_action() as u8;
        assert!(actual == expected);
        i += 1;
    }
};
#[cfg(feature = "dev-usb")]
fn synthetic_action(button: u8, screen: Screen) -> Option<input::Action> {
    let button = match button { 0 => input::Button::Back, 1 => input::Button::Confirm,
        2 => input::Button::Left, 3 => input::Button::Right, 4 => input::Button::Up,
        5 => input::Button::Down, 6 => input::Button::Power, _ => return None };
    Some(input::action_for_button(button, input_screen(screen)))
}
