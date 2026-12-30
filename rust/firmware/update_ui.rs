// SPDX-License-Identifier: MIT
//! The network pages' live clock, input and completed publication.
//! Parts lends these owners while the same Board serves partition progress.
#![forbid(unsafe_code)]
use crate::{app_image::Events, app_runtime::{display::{self, DisplayReceipt}, run_loop::ImageError},
    board_clock::{BoardBus, read_board_clock}, serial_console::SerialConsole,
    update_runtime::UpdateView};
#[cfg(feature = "hub")]
#[path = "update_ui_hub.rs"]
mod hub;
#[cfg(feature = "hub")]
pub(crate) use hub::{EditorPaint, KEYPAD_CLEAR, KEYPAD_DELETE, KEYPAD_DONE};

use newt_c3_board::{Board, Error, Probe, Refresh, hardware::{HardwareError, HardwareReader}};
use newt_core::{app::Action, frame::{self, Frame}, preferences::Orientation, refresh::UiRefresh};
use newt_device_ui::{DeviceInfo, home_clock::{ClockReason, HomeClockSource}, update::{self, UpdatePage}};
use newt_input_policy::{self as input, native::QueueItem};
#[cfg(feature = "dev-usb")]
use crate::dev_usb::{Bridge, Diagnostics, PanelRing, Status};

// A page with more targets than the list holds would publish none at all.
const _: () = assert!(update::PASSWORD_TARGETS <= input::touch_dispatch::TARGETS, "every Wi-Fi key gets a touch target");

/// Whether a repaint keeps the published touch epoch live across the refresh
/// (`Preserve`) or retires contacts immediately before painting (`Retire`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TouchContinuity {
    Preserve,
    Retire,
}

/// Only Hub pages can defer publication to their caller.
#[derive(Clone, Copy)]
enum PaintTouch<'a> {
    Managed(&'a input::UiControl<'a>, TouchContinuity),
    #[cfg(feature = "hub")]
    Detached,
}

/// A page drawn into whichever target sink the device has: touch devices
/// collect its targets, others pass `()` and carry none.
pub trait TargetPage {
    fn draw(&self, bar: &newt_system_ui::SystemBar, frame: &mut Frame, targets: impl newt_system_ui::HitTargetSink);
}

#[cfg(feature = "a4")]
mod visit;

pub type ModeUi<'sdk> = NetworkUi<'static, 'sdk>;

/// Holds `DisplayReceipt` off the A4+Hub visit stack: separate boots allocate
/// it once via `Fixed` and in-process visits borrow `Application::displayed`
/// directly in place without copying ~1.2 KiB onto `NetworkUi::visit`'s stack.
#[cfg(all(feature = "a4", feature = "hub"))]
pub(super) enum DisplayedSlot<'io> {
    Owned(newt_sdk_heap::Fixed<DisplayReceipt>),
    Borrowed(&'io mut DisplayReceipt),
}

#[cfg(all(feature = "a4", feature = "hub"))]
impl core::ops::Deref for DisplayedSlot<'_> {
    type Target = DisplayReceipt;
    fn deref(&self) -> &DisplayReceipt {
        match self {
            Self::Owned(owned) => owned,
            Self::Borrowed(borrowed) => borrowed,
        }
    }
}

#[cfg(all(feature = "a4", feature = "hub"))]
impl core::ops::DerefMut for DisplayedSlot<'_> {
    fn deref_mut(&mut self) -> &mut DisplayReceipt {
        match self {
            Self::Owned(owned) => owned,
            Self::Borrowed(borrowed) => borrowed,
        }
    }
}

#[cfg(all(feature = "a4", feature = "hub"))]
#[inline(never)]
fn alloc_displayed() -> DisplayedSlot<'static> {
    let Some(owned) = newt_sdk_heap::Fixed::try_new_with(DisplayReceipt::default) else {
        crate::stop();
    };
    DisplayedSlot::Owned(owned)
}

pub struct NetworkUi<'io, 'sdk> {
    lifetime: core::marker::PhantomData<&'io mut ()>,
    pub bus: BoardBus<'sdk, SerialConsole>,
    #[cfg(feature = "a4")]
    pub light: newt_core::frontlight::Runtime,
    pub clock: HomeClockSource<BoardBus<'sdk, SerialConsole>>,
    info: DeviceInfo<'static>,
    #[cfg(not(all(feature = "a4", feature = "hub")))]
    displayed: DisplayReceipt,
    #[cfg(all(feature = "a4", feature = "hub"))]
    displayed: DisplayedSlot<'io>,
    budget: UiRefresh,
    hardware: HardwareReader<'sdk>,
    #[cfg(all(feature = "dev-usb", not(any(feature = "hub", feature = "a4"))))]
    bridge: Bridge,
    #[cfg(all(any(feature = "hub", feature = "a4"), feature = "dev-usb"))]
    bridge: &'io mut Bridge,
    #[cfg(feature = "dev-usb")]
    link: newt_core::dev_link::LinkWatch,
    #[cfg(all(feature = "dev-usb", not(any(feature = "hub", feature = "a4"))))]
    panels: PanelRing,
    #[cfg(all(any(feature = "hub", feature = "a4"), feature = "dev-usb"))]
    panels: &'io mut PanelRing,
    #[cfg(feature = "dev-usb")]
    fingerprint: u64,
    /// Read once by the Update page, before its radio; None on Hub pages.
    #[cfg(all(feature = "hub", feature = "dev-usb"))]
    pub saved_hub: Option<newt_sdk_heap::Fixed<newt_native_storage::hub_state_probe::SavedHub>>,
}

impl<'io, 'sdk> NetworkUi<'io, 'sdk> {
    /// Stops the image if the hardware reader fails, as its one caller did.
    /// Returning `Self`, not a Result, lets it be built straight into
    /// run_update's slot: unwrapping a Result kept a second ~1 KB copy in that
    /// frame for the whole update boot (#170).
    #[inline(never)]
    pub fn new(board: Board<'sdk>, log: SerialConsole, probe: &Probe,
        #[cfg(all(any(feature = "hub", feature = "a4"), feature = "dev-usb"))]
        bridge: &'static mut core::mem::MaybeUninit<Bridge>,
        #[cfg(all(any(feature = "hub", feature = "a4"), feature = "dev-usb"))]
        panels: &'static mut core::mem::MaybeUninit<PanelRing>,
    ) -> Self {
        let hardware = board.hardware_reader();
        #[cfg(feature = "dev-usb")]
        let mut hardware = hardware;
        #[cfg(feature = "dev-usb")]
        let Ok(boot) = hardware.random_word() else { crate::stop() };
        #[cfg(feature = "dev-usb")]
        let fingerprint = crate::app_dev::fingerprint(&mut hardware);
        let mut info = DeviceInfo::default();
        info.panel = Some(crate::app_runtime::info::panel_label(probe));
        Self { lifetime: core::marker::PhantomData, bus: BoardBus { board, log }, clock: HomeClockSource::new(), info,
            #[cfg(not(all(feature = "a4", feature = "hub")))]
            displayed: DisplayReceipt::default(),
            #[cfg(all(feature = "a4", feature = "hub"))]
            displayed: alloc_displayed(),
            budget: UiRefresh::default(), hardware,
            #[cfg(feature = "a4")] light: newt_core::frontlight::Runtime::new(),
            #[cfg(all(feature = "dev-usb", not(any(feature = "hub", feature = "a4"))))] bridge: Bridge::new(boot),
            #[cfg(all(any(feature = "hub", feature = "a4"), feature = "dev-usb"))]
            bridge: crate::reading_storage::initialize(bridge, || Bridge::new(boot)),
            #[cfg(feature = "dev-usb")] link: newt_core::dev_link::LinkWatch::default(),
            #[cfg(all(feature = "dev-usb", not(any(feature = "hub", feature = "a4"))))] panels: PanelRing::default(),
            #[cfg(all(any(feature = "hub", feature = "a4"), feature = "dev-usb"))]
            panels: crate::reading_storage::initialize(panels, PanelRing::default),
            #[cfg(feature = "dev-usb")] fingerprint,
            #[cfg(all(feature = "hub", feature = "dev-usb"))] saved_hub: None }
    }

    /// After InputStart::run, before the view: one readDeviceInfo, then the
    /// caller restores clock preferences through the actual state router.
    pub fn read_info(&mut self) -> Result<(), HardwareError> {
        crate::app_runtime::info::read_device_info(&mut self.info, &mut self.hardware,
            &self.bus.board.monotonic_clock()).map(|_| ())
    }

    /// Read the battery once and publish it into this mode's `DeviceInfo` so
    /// Add Books admission/cutoff checks and the rendered system bar agree.
    #[cfg(feature = "a4")]
    pub fn read_battery_percent(&mut self) -> Option<u16> {
        let Ok(status) = self.hardware.battery_status() else {
            crate::app_runtime::info::clear_battery_status(&mut self.info);
            return None;
        };
        crate::app_runtime::info::apply_battery_status(&mut self.info, status);
        self.info.battery_known.then_some(self.info.battery_percent)
    }

    #[cfg(feature = "a4")]
    pub fn battery_display(&self) -> (bool, u16) {
        (self.info.battery_known, self.info.battery_percent)
    }
    pub fn begin_clock(&mut self) { self.clock.begin_reader(&mut self.bus, Some(read_board_clock)); }

    pub fn with_parts<R>(&mut self, work: impl FnOnce(&mut Board<'sdk>, &mut Parts<'_, 'sdk>) -> R) -> R {
        let Self { lifetime: _, bus, clock, info, displayed, budget, hardware,
            #[cfg(feature = "a4")] light: _,
            #[cfg(feature = "dev-usb")] bridge,
            #[cfg(feature = "dev-usb")] link,
            #[cfg(feature = "dev-usb")] panels,
            #[cfg(feature = "dev-usb")] fingerprint,
            #[cfg(all(feature = "hub", feature = "dev-usb"))] saved_hub } = self;
        work(&mut bus.board, &mut Parts { log: &mut bus.log, clock, info,
            #[cfg(not(all(feature = "a4", feature = "hub")))]
            displayed,
            #[cfg(all(feature = "a4", feature = "hub"))]
            displayed: &mut *displayed,
            budget, hardware,
            #[cfg(feature = "dev-usb")] bridge,
            #[cfg(feature = "dev-usb")] link,
            #[cfg(feature = "dev-usb")] panels,
            #[cfg(feature = "dev-usb")] fingerprint: *fingerprint,
            #[cfg(all(feature = "hub", feature = "dev-usb"))] saved_hub: saved_hub.as_deref(),
            #[cfg(all(feature = "hub", feature = "dev-usb"))] joining: false })
    }
    pub fn begin_modality(&mut self) { self.displayed.modality.begin(); }

    pub fn observe(&mut self, source: newt_core::frame::InteractionModality, action: Action) -> bool {
        self.displayed.modality.observe(source, action, false)
    }

    pub fn generation(&self) -> u32 { self.displayed.generation }
    pub fn trace_heap(&mut self, when: &str) -> Result<(), HardwareError> {
        self.with_parts(|_, parts| parts.trace_heap(when))
    }
    #[cfg(feature = "sim-trace")]
    pub fn trace_stack(&mut self) {
        use core::fmt::Write;
        let low = self.hardware.current_task_stack_low_bytes();
        let _ = writeln!(self.bus.log, "Newt update mode stack: lowest free {:?}", low.ok());
    }
    pub fn render_returned(&mut self, synthetic: bool, before: u32) {
        #[cfg(feature = "dev-usb")]
        if synthetic { self.bridge.render_returned(self.displayed.generation, self.displayed.generation != before); }
        #[cfg(not(feature = "dev-usb"))]
        let _ = (synthetic, before);
    }
    #[inline(always)]
    pub fn drain_before_restart_page(&mut self, private: bool, logical: Option<&Frame>, events: &mut Events<'_, '_>) {
        #[cfg(feature = "dev-usb")]
        {
            let started = self.bus.board.millis();
            while (self.bridge.output_pending() || self.bridge.request_pending())
                && self.bus.board.millis().wrapping_sub(started) < 250 {
                if self.poll_page(private, logical, events).is_err() { break; }
                crate::app_power::delay_ms(1);
            }
        }
        #[cfg(not(feature = "dev-usb"))]
        let _ = (private, logical, events);
    }
    /// Paint a full page with explicit touch continuity and optional cleanup
    /// deferral. Completion publishes the resulting touch epoch once the
    /// refresh finishes.
    pub fn paint_page(&mut self, frame: &mut Frame, radio_on: bool, control: &input::UiControl<'_>,
        continuity: TouchContinuity, defer_cleanup: bool, page: &impl TargetPage,
    ) -> Result<(), Error> {
        let defer_cleanup = defer_cleanup && frame::INPUT_CAPS.touch_first();
        self.with_parts(|board, parts| if frame::INPUT_CAPS.touch.is_some() {
            parts.paint_body_with(board, Some(frame), 0, radio_on, PaintTouch::Managed(control, continuity), defer_cleanup,
                |bar, frame, displayed| {
                    match displayed.touch.get() {
                        Some(touch) => page.draw(bar, frame, touch.stage(frame::SCREEN)),
                        None => page.draw(bar, frame, ()),
                    }
                    true
                })
        } else {
            parts.paint_body(board, Some(frame), 0, radio_on, control, continuity, defer_cleanup,
                &mut |bar, frame| {
                    page.draw(bar, frame, ());
                    true
                })
        })
    }

    /// Paint an update view with explicit touch continuity and optional cleanup deferral.
    pub fn paint(&mut self, view: &mut UpdateView<'_>, logical: Option<&mut Frame>, radio_on: bool,
        control: &input::UiControl<'_>, continuity: TouchContinuity, defer_cleanup: bool,
    ) -> Result<(), Error> {
        self.with_parts(|board, parts| parts.paint(board, view, logical, radio_on, control, continuity, defer_cleanup))
    }

    /// Paint an update-view transition or busy state, always retiring stale touch
    /// contacts and honoring the normal full-refresh cleanup budget.
    pub fn paint_retiring(&mut self, view: &mut UpdateView<'_>, logical: Option<&mut Frame>, radio_on: bool,
        control: &input::UiControl<'_>,
    ) -> Result<(), Error> {
        self.paint(view, logical, radio_on, control, TouchContinuity::Retire, false)
    }

    /// Keep the published targets through the next `TouchContinuity::Preserve`
    /// paint; contacts on them while it refreshes stay live if it draws the
    /// same ones. A `TouchContinuity::Retire` paint invalidates even a held frame.
    pub fn hold_touch(&mut self, control: &input::UiControl<'_>) {
        self.displayed.hold_touch(control);
    }

    pub fn suspend_touch(&mut self, control: &input::UiControl<'_>) {
        self.displayed.suspend_touch(control);
    }

    pub fn resume_touch(&mut self, control: &input::UiControl<'_>) {
        self.displayed.resume_touch(control);
    }
    pub fn poll(&mut self, view: &UpdateView<'_>, logical: Option<&Frame>, events: &mut Events<'_, '_>) -> Result<(), HardwareError> {
        self.poll_page(update::update_frame_private(view), logical, events)
    }
    /// A `private` page shows a secret, so no DEV capture may take it.
    pub fn poll_page(&mut self, private: bool, logical: Option<&Frame>, events: &mut Events<'_, '_>) -> Result<(), HardwareError> {
        #[cfg(feature = "a4")]
        if self.light.pending() {
            self.light.poll(self.bus.board.millis(), &mut self.bus.board);
        }
        self.with_parts(|board, parts| parts.poll_frame(board, private, logical, events, true))
    }

    /// Queue codes and ticket acknowledgement are the same input task/bridge
    /// protocol as the app. No press made during a blocking operation is lost.
    pub fn next_action(&mut self, view: &UpdateView<'_>, logical: Option<&Frame>, events: &mut Events<'_, '_>,
        synthetic: &mut bool,
    ) -> Result<Option<(Action, bool, bool)>, ImageError> {
        #[cfg(not(feature = "dev-usb"))]
        let _ = (view, logical);
        while let Some(item) = events.queue.try_receive() {
            let physical = frame::INPUT_CAPS.touch_first() && matches!(&item, QueueItem::Physical(_));
            let button = match item {
                QueueItem::Physical(event) => {
                    #[cfg(feature = "dev-usb")]
                    self.bridge.physical_input();
                    let code = event.queue_code();
                    // Update has no reader open/cancel scope. Consume the same
                    // physical event to retire its real input bookkeeping.
                    let _ = events.control.consume_physical(event, input::Screen::Other);
                    code
                }
                QueueItem::Synthetic { ticket, button } => {
                    #[cfg(feature = "dev-usb")]
                    {
                        let clock = self.bus.board.monotonic_clock();
                        let connected = self.bus.log.dev_channel(clock, &mut self.link).connected();
                        if !events.task.gate().with_pending(|pending|
                            self.bridge.consume_pending(pending, ticket, connected, clock.millis())) { continue; }
                        if !self.acknowledge(view, logical, events, ticket)? { continue; }
                        *synthetic = true;
                        #[cfg(feature = "touch-ui")]
                        if button == input::native::TOUCH_TICKET { return Ok(None); }
                        button
                    }
                    #[cfg(not(feature = "dev-usb"))]
                    { let _ = (ticket, button, &*synthetic); continue; }
                }
            };
            let key = match button { 0 => input::Button::Back, 1 => input::Button::Confirm,
                2 => input::Button::Left, 3 => input::Button::Right, 4 => input::Button::Up,
                5 => input::Button::Down, 6 => input::Button::Power, _ => continue };
            let action = match input::action_for_button(key, input::Screen::Other) {
                input::Action::Previous => Action::Previous, input::Action::Next => Action::Next,
                input::Action::Activate => Action::Activate, input::Action::Back => Action::Back,
                input::Action::Sleep => Action::Sleep, input::Action::Read => Action::Read, input::Action::BookDetails => continue };
            return Ok(Some((action, button == 4 || button == 5, physical)));
        }
        Ok(None)
    }

    pub(crate) fn take_panel(&mut self, events: &mut Events<'_, '_>) -> Option<input::touch_dispatch::PanelAction> {
        let (action, physical) = events.take_panel(&mut self.displayed.touch,
            #[cfg(all(feature = "dev-usb", feature = "touch-ui"))] &mut self.bridge,
            #[cfg(all(feature = "dev-usb", feature = "touch-ui"))] self.bus.board.millis())?;
        #[cfg(feature = "dev-usb")]
        if physical { self.bridge.physical_input(); }
        #[cfg(not(feature = "dev-usb"))]
        let _ = physical;
        Some(action)
    }

    /// Release an ignored DEV synthetic press so the USB bridge does not stay
    /// blocked on an unconsumed ticket after an in-process visit.
    #[cfg(all(feature = "a4", feature = "dev-usb"))]
    pub(crate) fn discard_synthetic(&mut self, events: &mut Events<'_, '_>, ticket: u32) {
        self.with_parts(|board, parts| parts.discard_synthetic(board, events, ticket));
    }

    #[cfg(feature = "dev-usb")]
    fn acknowledge(&mut self, view: &UpdateView<'_>, logical: Option<&Frame>, events: &mut Events<'_, '_>, ticket: u32) -> Result<bool, HardwareError> {
        let clock = self.bus.board.monotonic_clock();
        let started = clock.millis(); let mut elapsed = 0; let mut accepted = false;
        while self.bridge.consumption_pending(ticket) {
            elapsed = clock.millis().wrapping_sub(started);
            if elapsed >= 1000 { self.bridge.physical_input(); break; }
            self.poll(view, logical, events)?;
            elapsed = clock.millis().wrapping_sub(started);
            if elapsed >= 1000 { self.bridge.physical_input(); break; }
            if self.bridge.consumption_acknowledged(ticket) { accepted = true; break; }
            crate::app_power::delay_ms(1);
        }
        if elapsed > 200 {
            let _ = crate::app_runtime::trace::row(&mut self.bus.log, 80, format_args!("BG slow: work=input-ack ms={}\n", elapsed));
        }
        Ok(accepted)
    }
}

/// Short references only. ImagePartitions::board reborrows the same Board
/// between SDK calls; these references never alias the partition owner.
pub struct Parts<'a, 'sdk> {
    pub log: &'a mut SerialConsole,
    clock: &'a mut HomeClockSource<BoardBus<'sdk, SerialConsole>>,
    info: &'a DeviceInfo<'static>,
    displayed: &'a mut DisplayReceipt,
    budget: &'a mut UiRefresh,
    hardware: &'a mut HardwareReader<'sdk>,
    #[cfg(feature = "dev-usb")] bridge: &'a mut Bridge,
    #[cfg(feature = "dev-usb")] link: &'a mut newt_core::dev_link::LinkWatch,
    #[cfg(feature = "dev-usb")] panels: &'a mut PanelRing,
    #[cfg(feature = "dev-usb")] fingerprint: u64,
    #[cfg(all(feature = "hub", feature = "dev-usb"))]
    saved_hub: Option<&'a newt_native_storage::hub_state_probe::SavedHub>,
    /// Set for this loan while Wi-Fi joins for the Hub: the frame may hold opened
    /// credentials and nothing on the panel takes a choice, so a DEV host gets no page.
    #[cfg(all(feature = "hub", feature = "dev-usb"))]
    pub(crate) joining: bool,
}
struct Bus<'a, 'sdk> { board: &'a mut Board<'sdk>, log: &'a mut SerialConsole }
fn read_clock(bus: &mut Bus<'_, '_>, reason: ClockReason, zone: newt_core::time_zone::TimeZone,
    format: newt_core::clock_format::ClockFormat, text: &mut [u8; 5],
) {
    let snapshot = bus.board.clock_snapshot();
    crate::board_clock::finish_clock_read(bus.log, snapshot, reason, zone, format, text);
}
impl Parts<'_, '_> {
    #[cfg(all(feature = "a4", feature = "dev-usb"))]
    pub(crate) fn discard_synthetic(&mut self, board: &mut Board<'_>, events: &mut Events<'_, '_>, ticket: u32) {
        let clock = board.monotonic_clock();
        let connected = self.log.dev_channel(clock, self.link).connected();
        if events.task.gate().with_pending(|pending|
            self.bridge.consume_pending(pending, ticket, connected, clock.millis())) {
            self.bridge.render_returned(self.displayed.generation, false);
        }
    }

    #[cfg(feature = "hub-adoption-bench")]
    #[inline(never)]
    pub(crate) fn trace_hub_bench(&mut self, phase: &str) {
        use core::fmt::Write;
        let (Ok(heap), Ok(largest), Ok(stack)) = (self.hardware.min_free_heap_bytes(),
            self.hardware.largest_heap_block_bytes(), self.hardware.current_task_stack_low_bytes()) else { return };
        let _ = writeln!(self.log, "Newt Hub bench memory: {} heap-min {} largest {} stack-min {}",
            phase, heap, largest, stack);
    }

    #[cfg(feature = "multi-wifi")]
    pub fn paint_connected(&mut self, board: &mut Board<'_>, logical: &mut Frame,
        control: &input::UiControl<'_>,
    ) -> Result<(), Error> {
        self.paint_body(board, Some(logical), 0, true, control, TouchContinuity::Retire, false,
            &mut |bar, frame| {
                update::render_connected(bar, frame);
                false
            })
    }

    pub fn paint_online(&mut self, board: &mut Board<'_>, status: &update::OnlineStatus<'_>,
        password_on_panel: &mut bool, logical: Option<&mut Frame>, radio_on: bool, control: &input::UiControl<'_>,
    ) -> Result<(), Error> {
        self.paint_body(board, logical, status.percent, radio_on, control, TouchContinuity::Retire, false,
            &mut |bar, frame| {
                update::render_online(status, bar, Some(frame));
                let erase = *password_on_panel;
                *password_on_panel = false;
                erase
            })
    }
    pub fn trace_heap(&mut self, when: &str) -> Result<(), HardwareError> {
        use core::fmt::Write;
        let free = self.hardware.free_heap_bytes()?;
        let largest = self.hardware.largest_heap_block_bytes()?;
        let lowest = self.hardware.min_free_heap_bytes()?;
        let _ = writeln!(self.log, "Newt update mode {}: heap free {}, largest block {}, lowest {}", when, free, largest, lowest);
        Ok(())
    }
    pub fn paint_installing(&mut self, board: &mut Board<'_>, checking: bool, percent: u8,
        password_on_panel: &mut bool, logical: &mut Frame, radio_on: bool, control: &input::UiControl<'_>,
    ) -> Result<(), Error> {
        self.paint_body(board, Some(logical), percent, radio_on, control, TouchContinuity::Retire, false,
            &mut |bar, frame| {
                update::render_installing(checking, percent, bar, Some(frame));
                let erase = *password_on_panel;
                *password_on_panel = false;
                erase
            })
    }
    pub fn paint(&mut self, board: &mut Board<'_>, view: &mut UpdateView<'_>, logical: Option<&mut Frame>,
        radio_on: bool, control: &input::UiControl<'_>, continuity: TouchContinuity, defer_cleanup: bool,
    ) -> Result<(), Error> {
        let percent = view.percent;
        let defer_cleanup = defer_cleanup && frame::INPUT_CAPS.touch_first();
        if frame::INPUT_CAPS.touch.is_some() {
            self.paint_body_with(board, logical, percent, radio_on, PaintTouch::Managed(control, continuity), defer_cleanup,
                |bar, frame, displayed| {
                    let scanning = view.page == UpdatePage::Networks && view.scan == update::WifiScan::Scanning;
                    match displayed.touch.get() {
                        Some(touch) if !scanning =>
                            update::render_update_to(view, bar, Some(frame), touch.stage(frame::SCREEN)),
                        _ => update::render_update(view, bar, Some(frame)),
                    }
                    Self::password_repaint(view)
                })
        } else {
            self.paint_body(board, logical, percent, radio_on, control, continuity, defer_cleanup,
                &mut |bar, frame| {
                    update::render_update(view, bar, Some(frame));
                    Self::password_repaint(view)
                })
        }
    }

    fn password_repaint(view: &mut UpdateView<'_>) -> bool {
        let password = view.page == UpdatePage::Password;
        let erase = view.password_on_panel && !password;
        view.password_on_panel = password;
        erase
    }

    #[inline(never)]
    fn paint_body(&mut self, board: &mut Board<'_>, logical: Option<&mut Frame>, percent: u8, radio_on: bool,
        control: &input::UiControl<'_>, continuity: TouchContinuity, defer_cleanup: bool,
        draw: &mut dyn FnMut(&newt_system_ui::SystemBar, &mut Frame) -> bool,
    ) -> Result<(), Error> {
        #[cfg(feature = "hub")]
        {
            self.paint_body_core(board, logical, percent, radio_on, PaintTouch::Managed(control, continuity),
                defer_cleanup, &mut |bar, frame, _| draw(bar, frame))
        }
        #[cfg(not(feature = "hub"))]
        {
            self.paint_body_with(board, logical, percent, radio_on, PaintTouch::Managed(control, continuity), defer_cleanup,
                |bar, frame, _| draw(bar, frame))
        }
    }

    #[cfg(feature = "hub")]
    #[inline(never)]
    fn paint_body_core(&mut self, board: &mut Board<'_>, logical: Option<&mut Frame>, percent: u8, radio_on: bool,
        touch: PaintTouch<'_>, defer_cleanup: bool,
        draw: &mut dyn FnMut(&newt_system_ui::SystemBar, &mut Frame, &mut DisplayReceipt) -> bool,
    ) -> Result<(), Error> {
        self.paint_body_with(board, logical, percent, radio_on, touch, defer_cleanup, draw)
    }

    #[inline(always)]
    fn paint_body_with(&mut self, board: &mut Board<'_>, logical: Option<&mut Frame>, percent: u8, radio_on: bool,
        touch: PaintTouch<'_>, defer_cleanup: bool,
        draw: impl FnOnce(&newt_system_ui::SystemBar, &mut Frame, &mut DisplayReceipt) -> bool,
    ) -> Result<(), Error> {
        match touch {
            PaintTouch::Managed(control, TouchContinuity::Preserve) => self.displayed.hold_touch(control),
            PaintTouch::Managed(control, TouchContinuity::Retire) => self.displayed.invalidate_touch(control),
            #[cfg(feature = "hub")]
            PaintTouch::Detached => {
                if let Some(touch) = self.displayed.touch.get() && !touch.held() {
                    touch.invalidate();
                }
            }
        }
        let started = display::refresh_start(board);
        let full = if let Some(logical) = logical {
            let mut bar = self.clock.with_context(read_clock, |clock| clock.read_system_bar(
                &mut Bus { board, log: self.log }, self.info, radio_on));
            bar.modality = self.displayed.modality.current();
            let erase = draw(&bar, logical, self.displayed);
            let defer = defer_cleanup;
            let full = !self.displayed.valid || (!defer && self.budget.needs_full()) || erase;
            frame::to_native_frame(logical, board.frame()?.try_into().map_err(|_| Error::Length)?, Orientation::Portrait);
            full
        } else {
            let bar = update::update_bar(u32::from(percent));
            if !frame::fill_native_rect(board.frame()?.try_into().map_err(|_| Error::Length)?,
                bar.left, bar.top, bar.filled, bar.height) { return Err(Error::Length); }
            false
        };
        #[cfg(feature = "dev-usb")]
        let panels = Some(&mut *self.panels);
        #[cfg(not(feature = "dev-usb"))]
        let panels = None;
        let refresh = if full { Refresh::Full } else { Refresh::Fast };
        match touch {
            PaintTouch::Managed(control, _) => {
                let kickoff = self.displayed.run_refresh(board, control, Orientation::Portrait, refresh, |b| b.millis(), |board| {
                    display::blocking_binary(board, panels, refresh, "ui")
                })?;
                self.budget.painted(full);
                self.displayed.completed_portrait(board, false, false, started, control, kickoff);
            }
            // The caller publishes these targets, so the kickoff must not arm them.
            #[cfg(feature = "hub")]
            PaintTouch::Detached => {
                display::blocking_binary(board, panels, refresh, "ui")?;
                self.budget.painted(full);
                self.displayed.completed_portrait_unpublished(board, false, false, started);
            }
        }
        Ok(())
    }

    pub fn poll_ready(&mut self, board: &mut Board<'_>, private: bool, logical: Option<&Frame>, events: &mut Events<'_, '_>) -> Result<(), HardwareError> {
        self.poll_frame(board, private, logical, events, false)
    }
    fn poll_frame(&mut self, board: &mut Board<'_>, private: bool, logical: Option<&Frame>, events: &mut Events<'_, '_>,
        _interactive: bool,
    ) -> Result<(), HardwareError> {
        #[cfg(feature = "dev-usb")]
        {
            events.task.gate().with_pending(|pending| self.bridge.drain_pending(pending));
            let free_heap = self.hardware.free_heap_bytes()?;
            let largest = self.hardware.largest_heap_block_bytes()?;
            // Network pages publish no reading diagnostics or catalog.
            #[cfg(feature = "hub")]
            let (paged, logical) = (!self.joining, logical.filter(|_| !self.joining));
            #[cfg(not(feature = "hub"))]
            let paged = true;
            let status = Status { generation: self.displayed.generation, refresh_ms: self.displayed.refresh_ms,
                free_heap, dropped: events.control.dropped(), screen: 0, width: frame::WIDTH as u32, height: frame::HEIGHT as u32,
                ready: self.displayed.valid && paged, orientation: Orientation::Portrait, monochrome: true };
            let diagnostics = Diagnostics { record: 255, requested: 255,
                reader_status: newt_core::zip_container::Status::NotFound as u32,
                free_heap, largest_block: largest, opening: events.control.active(),
                device_fingerprint: self.fingerprint, ..Diagnostics::default() };
            let frame = if private { None } else { logical };
            #[cfg(feature = "hub")]
            let mut hub = |read: crate::app_dev::HubRead<'_>| match (read, self.saved_hub) {
                (crate::app_dev::HubRead::State(crate::dev_usb::HubPart::Hub, out), Some(saved)) => write!(out, "{saved}").is_ok(),
                _ => false,
            };
            let mut publication = crate::app_dev::Publication { status, frame, queue: events.queue,
                #[cfg(feature = "touch-ui")]
                touch_generation: if _interactive && logical.is_some() {
                    self.displayed.touch.interactive_generation()
                } else { None },
                panels: self.panels, diagnostics, put: crate::app_dev::Put::Unavailable,
                #[cfg(feature = "hub")] hub: Some(&mut hub) };
            let mut channel = self.log.dev_channel(board.monotonic_clock(), self.link);
            crate::app_dev::poll(self.bridge, &mut channel, &mut publication, crate::app_dev::build_id(), true);
        }
        #[cfg(not(feature = "dev-usb"))]
        let _ = (board, private, logical, events, &self.hardware);
        Ok(())
    }
}
