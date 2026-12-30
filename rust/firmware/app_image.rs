// SPDX-License-Identifier: MIT
//! The actual image's boot-owned application components and synchronous UI loop.
//! Native acquisition stays in lib.rs; no frame, reader or durable owner copy.
#![forbid(unsafe_code)]
pub use crate::app_runtime::run_loop::run;
use crate::{
    app_runtime::{AppRuntime, Press, card_app::{self, Prompt}, display::{self, DisplayReceipt}, home_cover::HomeCover,
        home_refresh::HomeRefresh, installed_app::InstalledApp},
    dev_usb::Diagnostics,
    home_startup::{FirmwareCard, HomeRuntime},
    nvs::NvsBlobBackend,
    rest_app::{Dispatch, RestApp, VisitState, Work},
    retained_runtime::record::BootSnapshot,
    sdk::Sdk552,
    serial_console::SerialConsole,
};
#[cfg(feature = "dev-usb")]
use crate::dev_usb::{Bridge, PanelRing};
use core::fmt::Write;
use newt_c3_board::{Board, Error, Probe, hardware::{HardwareError, HardwareReader}};
use newt_core::{
    app::{self, Action, AppState, Screen},
    frame::Frame,
    preferences::ViewSettings,
    quick_start,
    refresh::UiRefresh,
    save_notice::SaveOutcome,
    sd_resume::SdResumeRecord,
    update_confirm::{self, FirstScreen, Image, ImageState},
};
use newt_device_ui::{DeviceInfo, BuildIdentity};
use newt_input_policy::{UiControl, native::UiQueue};
use newt_library_current::Catalog;
use newt_library_current_ui::LibraryUiState;
#[path = "home_startup/statistics.rs"]
mod statistics;
#[path = "app_input.rs"]
mod input_events;
pub use input_events::TaskAccess;
use newt_sdk_heap::Fixed;
use newt_stage_home::{HeaderInfo, HomeData, HomeStyle};
use newt_tiny_app::{Definition, State as TinyState, pause::PocketPause};
use crate::app_runtime::platform::DevicePlatform;
use crate::reader_action::{ActionStage, Trace};

pub type Home<'sdk> = HomeRuntime<'sdk, SerialConsole, Sdk552, FirmwareCard>;

/// A short view of the real input task/queue, never a second input owner.
pub struct Events<'a, 'task> {
    pub action: crate::reader_action::Trace<'a>,
    pub queue: &'a mut UiQueue<'task>,
    pub control: &'a mut UiControl<'task>,
    pub task: TaskAccess<'a, 'task>,
}

#[path = "app_runtime/reader_facts.rs"]
mod facts;
pub use facts::ReaderFacts;
/// The title/identity remain borrowed from the selection owner for one paint.
pub struct HomeView<'a> {
    pub data: HomeData<'a>,
    pub identity: Option<&'a SdResumeRecord>,
    pub cover_eligible: bool,
    pub cover_generation: u32,
}

/// Required physical/session operations supplied by the persistent W3 owner.
/// No operation has a fallback implementation or manufactured readiness fact.
pub trait Reader {
    fn boot(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>, boot: &BootSnapshot,
        logical: &mut Frame, trace: crate::reader_action::Trace<'_>) -> bool;
    fn open_boot(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>, logical: &mut Frame,
        events: &mut Events<'_, '_>);
    fn work(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>, work: Work,
        logical: &mut Frame, events: &mut Events<'_, '_>) -> bool;
    fn publish_accepted_open(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>, logical: &mut Frame,
        events: &mut Events<'_, '_>);
    fn paint(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>, logical: &mut Frame,
        events: &mut Events<'_, '_>, force: bool) -> Result<bool, Error>;
    fn home_view(&mut self, home: &mut Home<'_>) -> HomeView<'_>;
    fn facts(&self) -> ReaderFacts;
    /// The reading screen's page or overlay panel.
    fn panel(&self) -> newt_reader_ui::ReaderPanel;
    fn select_touch_row(&mut self, index: u8) -> bool;
    fn has_saved_place(&self) -> bool;
    fn diagnostics(&self, out: &mut Diagnostics);
    fn idle(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>, logical: &mut Frame,
        events: &mut Events<'_, '_>) -> (bool, u32);
    fn save_exit(&mut self, home: &mut Home<'_>, now: u32, trace: crate::reader_action::Trace<'_>) -> SaveOutcome;
    fn close_source(&mut self, home: &mut Home<'_>) -> Result<(), Error>;
    #[cfg(all(feature = "a4", feature = "hub"))]
    fn finish_hub_sync(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>, logical: &mut Frame,
        events: &mut Events<'_, '_>, result: newt_core::update_mode_request::HubSyncResult);
    fn preferences_result(&mut self, saved: bool, settings: ViewSettings);
    fn same_books(&mut self, io: &newt_native_io::UiIo, kept: &[u8], copy: &[u8]) -> bool;
    fn purge_cache(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>) -> bool;
    fn settle_press(&mut self, cleanup: bool);
    fn finish_sleep(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>, logical: &mut Frame,
        events: &mut Events<'_, '_>, now: u32, wake_requested: &dyn Fn() -> bool) -> bool;
    fn prepare_sleep(&mut self, home: &mut Home<'_>, ui: &mut Application<'_>, logical: &mut Frame,
        events: &mut Events<'_, '_>, wake_requested: &dyn Fn() -> bool,
    ) -> crate::app_power::PreparedSleep;
    fn cancel_sleep(&mut self, home: &mut Home<'_>, now: u32);
    fn note_input(&mut self, now: u32);
    fn note_paint(&mut self, screen: Screen, generation: u32, includes_cover: bool, now: u32);
    fn library_cover_state(&self) -> crate::reader_image::cover_idle::ShelfCoverState;
    fn note_library_paint(&mut self, view: u32, any_making: bool, now: u32);
    #[cfg(feature = "dev-usb")]
    fn consumed_input(&mut self, physical: bool, button: u8, action: Action, now: u32,
        before: Screen, after: Screen, reader_was_open: bool);
    #[cfg(feature = "dev-usb")]
    fn completed_paint(&mut self, screen: Screen, generation: u32);
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum PressState { #[default] Idle, Accepted, Deferred, AnsweredFast, AnsweredCleanup }

pub use newt_library_current_ui::ShelfCoverCache;

pub struct Application<'sdk> {
    pub app: AppState,
    pub library: LibraryUiState<'static>,
    pub shelf_covers: ShelfCoverCache,
    pub catalog: Option<Fixed<Catalog>>,
    pub tiny: TinyState,
    pub pause: PocketPause,
    pub quick_start: quick_start::State,
    pub(crate) visit: VisitState,
    pub installed: InstalledApp,
    pub prompt: Prompt,
    pub info: DeviceInfo<'static>,
    pub displayed: DisplayReceipt,
    pub ui_refresh: UiRefresh,
    pub home_refresh: &'static mut HomeRefresh,
    pub home_cover: HomeCover,
    pub hardware: HardwareReader<'sdk>,
    pub last_battery_read: u32,
    #[cfg(all(feature = "a4", feature = "wifi-update"))]
    battery_info_fresh: bool,
    pub first_screen: FirstScreen,
    pub press: PressState,
    /// A timed-out reader action went Home: presses made before Home is on the
    /// panel are stale. The run loop clears it at the drain after that paint (#199).
    pub home_unseen: bool,
    pub firmware_switch: crate::firmware_switch::State,
    #[cfg(feature = "dev-usb")]
    pub bridge: &'static mut Bridge,
    #[cfg(feature = "dev-usb")]
    pub panels: &'static mut PanelRing,
    #[cfg(feature = "dev-usb")]
    pub runtime_lows: crate::runtime_lows::RuntimeLows,
    #[cfg(feature = "dev-usb")]
    pub usb_link: crate::usb_link_row::UsbLinkRow,
    #[cfg(feature = "dev-usb")]
    pub device_fingerprint: u64,
}

impl<'sdk> Application<'sdk> {
    pub(crate) fn modality(&self) -> newt_core::frame::RuntimeModality {
        self.displayed.modality.current()
    }

    /// Package and Pause precede reader preference/retained restoration, as
    /// frozen setup. Battery/Wire initialization waits until input has begun.
    pub fn new(board: &mut Board<'sdk>, nvs: &mut Sdk552, probe: &Probe,
        definition: &'static mut core::mem::MaybeUninit<Definition>,
        home_refresh: &'static mut core::mem::MaybeUninit<HomeRefresh>,
        #[cfg(feature = "dev-usb")] bridge: &'static mut core::mem::MaybeUninit<Bridge>,
        #[cfg(feature = "dev-usb")] panels: &'static mut core::mem::MaybeUninit<PanelRing>,
    ) -> Result<Self, HardwareError> {
        let hardware = board.hardware_reader();
        #[cfg(feature = "dev-usb")]
        let mut hardware = hardware;
        #[cfg(feature = "dev-usb")]
        let boot = hardware.random_word()?;
        #[cfg(feature = "dev-usb")]
        let device_fingerprint = crate::app_dev::fingerprint(&mut hardware);
        let definition = crate::reading_storage::initialize(definition, Definition::default);
        let installed = InstalledApp::restore(&mut NvsBlobBackend::new(nvs), definition);
        let mut pause = PocketPause::default();
        pause.load(&mut NvsBlobBackend::new(nvs));
        let mut info = DeviceInfo::default();
        info.firmware_switch = if crate::firmware_switch::found(board, &mut info.other_firmware) {
            newt_device_ui::FirmwareSwitch::Available
        } else { newt_device_ui::FirmwareSwitch::Missing };
        info.panel = Some(crate::app_runtime::info::panel_label(probe));
        Ok(Self {
            app: AppState::default(), library: LibraryUiState::default(),
            shelf_covers: ShelfCoverCache::default(), catalog: None,
            tiny: TinyState::default(), pause,
            quick_start: quick_start::State::default(),
            installed, prompt: Prompt::Ready, info,
            visit: VisitState::default(),
            displayed: DisplayReceipt::default(), ui_refresh: UiRefresh::default(),
            home_refresh: crate::reading_storage::initialize(home_refresh, HomeRefresh::default),
            home_cover: HomeCover::default(), hardware,
            last_battery_read: 0,
            #[cfg(all(feature = "a4", feature = "wifi-update"))]
            battery_info_fresh: false,
            first_screen: FirstScreen::Owed, press: PressState::Idle, home_unseen: false,
            firmware_switch: crate::firmware_switch::State::new(),
            #[cfg(feature = "dev-usb")]
            bridge: crate::reading_storage::initialize(bridge, || Bridge::new(boot)),
            #[cfg(feature = "dev-usb")]
            panels: crate::reading_storage::initialize(panels, PanelRing::default),
            #[cfg(feature = "dev-usb")]
            runtime_lows: crate::runtime_lows::RuntimeLows::default(),
            #[cfg(feature = "dev-usb")]
            usb_link: crate::usb_link_row::UsbLinkRow::default(),
            #[cfg(feature = "dev-usb")]
            device_fingerprint,
        })
    }

    pub fn runtime(&mut self) -> AppRuntime<'_, 'static> {
        AppRuntime { rest: RestApp { app: &mut self.app, library: &mut self.library,
            tiny: &mut self.tiny, pause: &mut self.pause, visit: &mut self.visit,
            definition: self.installed.running(), prompt: &mut self.prompt },
            quick_start: &mut self.quick_start }
    }

    pub fn press_answered(&self) -> bool {
        matches!(self.press, PressState::AnsweredFast | PressState::AnsweredCleanup)
    }
    pub fn settle_press(&mut self, reader: &mut impl Reader) {
        if self.press_answered() && self.app.screen != Screen::Sleeping {
            let cleanup = self.press == PressState::AnsweredCleanup;
            if self.app.screen == Screen::EpubReading { reader.settle_press(cleanup); }
            else { self.ui_refresh.painted(cleanup); }
        }
        self.press = PressState::Idle;
    }
    pub fn begin_press(&mut self, reader: &mut impl Reader) {
        self.settle_press(reader);
        self.press = PressState::Accepted;
    }

    /// One real BatteryMonitor::readStatus followed by the raw free-heap read.
    pub fn read_info(&mut self, home: &mut Home<'_>, trace: Trace<'_>) -> Result<(), HardwareError> {
        self.read_info_with_clock(&home.bus.board.monotonic_clock(), trace)
    }

    /// Producer pauses can refresh the same facts while Home's state is lent.
    pub fn read_info_with_clock(&mut self, clock: &newt_c3_board::MonotonicClock, trace: Trace<'_>) -> Result<(), HardwareError> {
        let _action = trace.scope(ActionStage::DeviceInfo);
        #[cfg(all(feature = "a4", feature = "wifi-update"))]
        if core::mem::take(&mut self.battery_info_fresh) {
            self.info.free_heap = self.hardware.free_heap_bytes()?;
            return Ok(());
        }
        self.last_battery_read = crate::app_runtime::info::read_device_info(&mut self.info, &mut self.hardware, clock)?;
        Ok(())
    }

    /// Check Add Books charge admission and publish that exact reading into
    /// `self.info` so the immediately following paint never contradicts it.
    #[cfg(all(feature = "a4", feature = "wifi-update"))]
    pub fn add_books_power_ready(&mut self, clock: &newt_c3_board::MonotonicClock) -> bool {
        self.battery_info_fresh = true;
        match self.hardware.battery_status() {
            Ok(status) => {
                crate::app_runtime::info::apply_battery_status(&mut self.info, status);
                self.last_battery_read = clock.millis();
                self.info.battery_known && self.info.battery_percent >= crate::add_books::START_CHARGE
            }
            Err(_) => {
                crate::app_runtime::info::clear_battery_status(&mut self.info);
                false
            }
        }
    }

    /// One press answers once. Refresh credit remains owed until settle_press,
    /// after the real open has reset its destination's existing budget.
    pub fn acknowledge_reader_work(&mut self, home: &mut Home<'_>, work: newt_reader_ui::SlowWork,
        settings: ViewSettings, logical: &mut Frame, control: &UiControl<'_>, trace: Trace<'_>,
    ) -> Result<bool, Error> {
        if !matches!(self.press, PressState::Accepted | PressState::Deferred) { return Ok(false); }
        let started = display::refresh_start(&mut home.bus.board);
        self.home_refresh.invalidate();
        self.home_cover.release();
        let bar = if matches!(work, newt_reader_ui::SlowWork::FirstOpen) {
            home.clock.read_system_bar(&mut home.bus, &self.info, false)
        } else {
            newt_system_ui::SystemBar::new(None, home.clock.format(), self.info.battery_known, self.info.battery_percent)
        };
        #[cfg(feature = "dev-usb")]
        let panels = Some(&mut *self.panels);
        #[cfg(not(feature = "dev-usb"))]
        let panels = None;
        let cleanup = display::working(&mut home.bus.board, &mut self.displayed,
            work, &bar, settings, logical, panels, started, control, trace)?;
        self.press = if cleanup { PressState::AnsweredCleanup } else { PressState::AnsweredFast };
        Ok(true)
    }

    // Keep action work out of the input-drain frame on X3.
    #[inline(never)]
    pub fn dispatch(
        &mut self, home: &mut Home<'sdk>, reader: &mut impl Reader, logical: &mut Frame, action: Action,
        vertical: bool, physical: bool, events: &mut Events<'_, '_>,
    ) -> Result<Dispatch, HardwareError> {
        let count = self.catalog.as_ref().map_or(0, |catalog| catalog.size());
        let random = if self.app.screen == Screen::TinyApp || app::opens_apps(&self.app, action) {
            self.hardware.random_word()?
        } else { 0 }; // Not consumed outside Tiny/Pause; no entropy is promised.
        let before = self.app.screen;
        let settings_quick = self.app.settings_row == app::SettingsRow::QuickStart;
        let quick_press = self.runtime().rest.quick_start_press(action, settings_quick);
        let wifi_saved = quick_press
            && matches!(self.quick_start.step, quick_start::Step::Wifi | quick_start::Step::Done)
            && home.wifi_network_saved();
        #[cfg(feature = "wifi-update")]
        if self.app.screen == Screen::Library
            && (self.library.add_books_page.is_some()
                || action == Action::Activate && self.library.add_books_focused) {
            if let Some(result) = self.dispatch_add_books(home, reader, logical, action, physical, events)? {
                return Ok(result);
            }
        }
        #[cfg(not(feature = "wifi-update"))]
        let _ = physical;
        let press = Press { action, vertical, catalog_count: count, random, wifi_saved,
            modality: self.displayed.modality.current() };
        #[cfg(feature = "dev-usb")]
        let facts = crate::app_runtime::publication::Facts::current(self);
        let Self { app, library, tiny, pause, visit, installed, prompt, quick_start, info,
            displayed, ui_refresh, firmware_switch, press: press_state, hardware,
            #[cfg(feature = "dev-usb")] bridge,
            #[cfg(feature = "dev-usb")] panels,
            .. } = self;
        let mut runtime = AppRuntime { rest: RestApp { app, library, tiny, pause, visit,
            definition: installed.running(), prompt }, quick_start };
        let quick = runtime.dispatch_quick_with(home, press, &mut |home, effect| match effect {
            crate::quick_start_ports::Effect::Preferences { saved, settings } => {
                reader.preferences_result(saved, settings);
                saved
            }
            crate::quick_start_ports::Effect::EnterWifi => {
                let mut ports = crate::app_runtime::restart::Exit { home, reader, logical,
                    events, displayed,
                    #[cfg(feature = "dev-usb")] hardware,
                    #[cfg(feature = "dev-usb")] bridge,
                    #[cfg(feature = "dev-usb")] panels,
                    #[cfg(feature = "dev-usb")] facts };
                match crate::update_entry::enter_update_mode(&mut ports,
                    newt_core::update_mode_request::UpdateModeRequest::QuickStartWifi, "Wi-Fi setup") {
                    Ok(entered) => entered, Err(_) => crate::app_power::stop(),
                }
            }
        });
        let result = if let Some(quick) = quick { quick } else {
            #[cfg(feature = "dev-usb")]
            let panels = Some(&mut **panels);
            #[cfg(not(feature = "dev-usb"))]
            let panels = None;
            let mut platform = DevicePlatform { reader, info, displayed, budget: ui_refresh,
                switch: firmware_switch, logical, panels, press: press_state, events, hardware,
                #[cfg(feature = "dev-usb")] bridge,
                #[cfg(feature = "dev-usb")] facts };
            runtime.dispatch_after_quick(home, press, &mut platform)
        };
        if before == Screen::Home && self.app.screen != Screen::Home { self.home_cover.release(); }
        // Books rescans on entry. Release its window before allocating history.
        if before != Screen::Stats && self.app.screen == Screen::Stats { self.catalog = None; }
        if before == Screen::Stats && self.app.screen != Screen::Stats { self.home_refresh.invalidate(); }
        if self.app.screen != Screen::Library { self.shelf_covers.invalidate(); }
        Ok(result)
    }

    pub fn paint_sample(&mut self, home: &mut Home<'_>, logical: &mut Frame, force: bool,
        control: &UiControl<'_>, trace: Trace<'_>,
    ) -> Result<bool, Error> {
        if self.app.screen != Screen::Reading { return Ok(false); }
        self.displayed.invalidate_touch(control);
        let started = display::refresh_start(&mut home.bus.board);
        self.home_refresh.invalidate();
        self.home_cover.release();
        let composition = display::Composition::new(trace);
        if !crate::sample_scene::paint(&self.app, Some(logical)) { return Ok(false); }
        #[cfg(feature = "a4")]
        self.displayed.compose_reading_frontlight(logical, newt_core::preferences::Orientation::Portrait);
        #[cfg(feature = "dev-usb")]
        let panels = Some(&mut *self.panels);
        #[cfg(not(feature = "dev-usb"))]
        let panels = None;
        self.displayed.binary(&mut home.bus.board, logical, &mut self.ui_refresh, panels, force, started, composition, control)?;
        #[cfg(feature = "dev-usb")]
        self.runtime_lows.painted(self.app.screen);
        Ok(true)
    }

    pub fn paint_system(&mut self, home: &mut Home<'_>, logical: &mut Frame,
        build: BuildIdentity<'_>, force: bool, control: &UiControl<'_>, trace: Trace<'_>,
    ) -> Result<bool, Error> {
        let started = display::refresh_start(&mut home.bus.board);
        #[cfg(feature = "a4")]
        let frontlight = self.frontlight_allowed();
        let Self { app, library, tiny, pause, visit, installed, prompt, quick_start, info, displayed,
            ui_refresh, home_refresh, home_cover, .. } = self;
        let app_unavailable = installed.unavailable();
        let mut runtime = AppRuntime { rest: RestApp { app, library, tiny, pause, visit, definition: installed.running(), prompt }, quick_start };
        let composition = display::Composition::new(trace);
        let Some(mut prepared) = runtime.prepare_actual_system(home, info, false) else { return Ok(false); };
        prepared.bar.modality = displayed.modality.current();
        home_cover.release();
        let stats = runtime.rest.app.screen == Screen::Stats;
        if !stats { home_refresh.invalidate(); }
        let painted = if let Some(setup) = runtime.rest.visit.setup_active().filter(|s| {
            matches!(s.phase, crate::computer_setup::Phase::Consent | crate::computer_setup::Phase::Saving | crate::computer_setup::Phase::Summary)
        }) {
            if let Some(touch) = displayed.touch.get() {
                crate::computer_setup::render(setup, runtime.quick_start.notice, &prepared.bar, logical,
                    touch.stage(newt_core::frame::SCREEN));
            } else {
                crate::computer_setup::render(setup, runtime.quick_start.notice, &prepared.bar, logical, &mut ());
            }
            true
        } else if stats {
            // Load the 24 B synced view before paint_system_ready puts ReadingHistoryView on stack.
            // On first entry to Stats this may run once before an opening Year landing discards it.
            #[cfg(feature = "hub")]
            let synced = runtime.rest.visit.reading_all_time().then(|| home.synced_all_time_view()).flatten();
            #[cfg(feature = "hub")]
            home.load_peer_months(logical);
            #[cfg(feature = "hub")]
            let mut read_stats = |shown: &mut _, count, view: &mut _, peers: &[u8]| {
                home.read_stats_screen(shown, count, home_refresh, view, synced.as_ref(), peers)
            };
            #[cfg(not(feature = "hub"))]
            let mut read_stats = |shown: &mut _, count, view: &mut _| home.read_stats_screen(shown, count, home_refresh, view);
            if let Some(touch) = displayed.touch.get() {
                runtime.paint_system_ready_to(prepared, info, Some(logical), None,
                    Some(&mut read_stats), build, app_unavailable, touch.stage(newt_core::frame::SCREEN))
            } else {
                runtime.paint_system_ready(prepared, info, Some(logical), None,
                    Some(&mut read_stats), build, app_unavailable)
            }
        } else if let Some(touch) = displayed.touch.get() {
            let targets = touch.stage(newt_core::frame::SCREEN);
            home.bus.board.with_build_storage(|scratch| {
                let scratch: &mut Frame = scratch.try_into().map_err(|_| Error::Length)?;
                Ok::<_, Error>(runtime.paint_system_ready_to(prepared, info, Some(logical), Some(scratch), None, build, app_unavailable, targets))
            })??
        } else {
            home.bus.board.with_build_storage(|scratch| {
                let scratch: &mut Frame = scratch.try_into().map_err(|_| Error::Length)?;
                Ok::<_, Error>(runtime.paint_system_ready(prepared, info, Some(logical), Some(scratch), None, build, app_unavailable))
            })??
        };
        if painted {
            #[cfg(feature = "a4")]
            if frontlight && let Some(drawer) = &displayed.frontlight {
                drawer.compose(logical, newt_core::preferences::Orientation::Portrait);
            }
            #[cfg(feature = "dev-usb")]
            let panels = Some(&mut *self.panels);
            #[cfg(not(feature = "dev-usb"))]
            let panels = None;
            displayed.publish_touch(control);
            displayed.binary(&mut home.bus.board, logical, ui_refresh, panels, force, started, composition, control)?;
            #[cfg(feature = "dev-usb")]
            self.runtime_lows.painted(self.app.screen);
        }
        Ok(painted)
    }

    /// Some reports a completed display and whether its cover region was painted.
    pub fn paint_home(&mut self, home: &mut Home<'_>, mut view: HomeView<'_>, logical: &mut Frame,
        force: bool, status_only: bool, control: &UiControl<'_>, trace: Trace<'_>,
    ) -> Result<Option<bool>, Error> {
        let _action = trace.scope(ActionStage::HOME_PAINT);
        let book = view.identity.map_or(0, SdResumeRecord::book_id);
        self.home_cover.observe(view.cover_eligible, book, view.cover_generation, &mut self.home_refresh);
        view.data.clock = None;
        view.data.set_clock_format(home.clock.format());
        let header = HeaderInfo { battery_known: self.info.battery_known, battery_percent: self.info.battery_percent };
        let Self { app, library, tiny, pause, visit, installed, prompt, quick_start, home_cover, home_refresh,
            ui_refresh, displayed, .. } = self;
        let runtime = AppRuntime { rest: RestApp { app, library, tiny, pause, visit, definition: installed.running(), prompt }, quick_start };
        #[cfg(feature = "dev-usb")]
        let panels = Some(&mut *self.panels);
        #[cfg(not(feature = "dev-usb"))]
        let panels = None;
        let Some(painted) = display::home(&runtime, home, home_refresh, ui_refresh, displayed,
            &header, view.data, logical, &HomeStyle::for_modality(displayed.modality.current()), home_cover, view.identity, force, status_only, panels, control)? else {
            return Ok(None);
        };
        #[cfg(feature = "dev-usb")]
        self.runtime_lows.stage_painted(painted.grayscale, painted.full, painted.overlay);
        Ok(Some(painted.full))
    }

    /// Apps opened: one card scan, read-only. No card is no offer.
    /// Kept out of the shared work dispatch frame.
    #[inline(never)]
    pub fn enter_apps(&mut self, home: &mut Home<'_>) -> bool {
        let Self { prompt, installed, .. } = self;
        home.with_storage_io(|_, io| {
            let mut listing = newt_native_io::CrossInkFiles::new(io);
            card_app::enter(prompt, installed.running(), &mut listing, &mut newt_native_io::UpdateFiles::new(io))
        }).unwrap_or(false)
    }

    /// Install chosen: the record session reads the card again (app_store).
    /// Kept out of the shared work dispatch frame.
    #[inline(never)]
    pub fn install_app(&mut self, home: &mut Home<'_>) -> bool {
        let Self { prompt, installed, tiny, .. } = self;
        home.with_storage_io(|home, io| card_app::install(prompt, installed, tiny,
            &mut NvsBlobBackend::new(&mut home.nvs), &mut newt_native_io::UpdateFiles::new(io)))
            .unwrap_or_else(|_| { card_app::unreadable(prompt); true })
    }

    /// HELLO stays unanswered until the existing first-finished-paint policy
    /// confirms the actual running OTA image. No completed frame means no call.
    pub fn confirm_first_paint(&mut self, home: &mut Home<'_>) {
        if self.displayed.valid && self.press == PressState::Idle && self.first_screen == FirstScreen::Owed {
            self.first_screen = if update_confirm::confirm_image(&mut RunningImage(home)) {
                FirstScreen::Confirmed
            } else { FirstScreen::Unconfirmed };
        }
    }
}

struct RunningImage<'a, 'sdk>(&'a mut Home<'sdk>);
impl Image for RunningImage<'_, '_> {
    fn state(&mut self) -> u8 {
        match self.0.bus.board.running_image_state() {
            Ok(1) => ImageState::Pending as u8,
            Ok(_) | Err(Error::Native(0x105)) => ImageState::Settled as u8,
            Err(_) => ImageState::Unreadable as u8,
        }
    }
    fn mark_valid(&mut self) -> bool {
        let marked = self.0.bus.board.mark_running_image_valid().is_ok();
        let _ = writeln!(self.0.bus.log, "Newt image {} after its first finished screen", if marked { "marked valid" } else { "not marked valid" });
        marked
    }
}
