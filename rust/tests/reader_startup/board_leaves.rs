// SPDX-License-Identifier: MIT
//! Exercises the moved Salamander board leaves (`delay_ms`,
//! `allow_reading_crash_output`, `withhold_console`) and the real
//! `rust/firmware/app_power.rs` and `rust/firmware/app_startup.rs` across
//! `wifi-update` ON/OFF and `dev-usb` ON/OFF configurations.
//! Usage: board_leaves <leaves|reading|update>.
use core::ffi::c_void;
#[cfg(feature = "wifi-update")]
use core::ffi::c_char;
use std::sync::Mutex;

#[allow(dead_code)]
#[path = "../../firmware/app_power.rs"]
pub mod app_power;
#[allow(dead_code)]
#[path = "../../firmware/app_startup.rs"]
pub mod app_startup;
#[allow(dead_code)]
#[path = "../../firmware/reading_storage.rs"]
mod reading_storage;

use newt_core::update_mode_request::UpdateModeRequest;

static EVENTS: Mutex<Vec<String>> = Mutex::new(Vec::new());
static DELAYS: Mutex<Vec<u32>> = Mutex::new(Vec::new());
static NEXT_REQUEST: Mutex<UpdateModeRequest> = Mutex::new(UpdateModeRequest::None);

fn record(event: &str) {
    EVENTS.lock().unwrap().push(event.to_string());
}

#[allow(dead_code)]
pub(crate) fn stop() -> ! {
    record("stop");
    #[cfg(feature = "wifi-update")]
    {
        let events = EVENTS.lock().unwrap().clone();
        assert_eq!(
            events,
            vec!["withhold_console", "mode_ui::new", "trace_heap:start", "stop"],
            "update boot must withhold console before creating ModeUi and never allow reading crash output"
        );
        println!("PASS board leaves (update): withhold_console ran first and reading crash output stayed closed");
        std::process::exit(0);
    }
    #[cfg(not(feature = "wifi-update"))]
    panic!("unexpected stop() when wifi-update is off")
}

pub mod sdk {
    pub struct Sdk552;
    impl Sdk552 {
        /// # Safety
        /// Host stand-in: no native NVS is opened.
        pub unsafe fn from_exclusive_firmware_lease() -> Self { Self }
    }
}

pub mod start_failure {
    use newt_c3_board::Board;
    use newt_core::frame::Frame;
    use crate::serial_console::SerialConsole;

    pub const RETAINED: &str = "retained";

    pub fn stop(_: &mut SerialConsole, _: Option<(&mut Board<'_>, &mut Frame)>, reason: &str) -> ! {
        panic!("unexpected start failure: {reason}");
    }

    pub fn halt() -> ! {
        let events = crate::EVENTS.lock().unwrap().clone();
        assert_eq!(
            events,
            vec!["allow_reading_crash_output", "wifi_lend", "app_image::run"],
            "reading boot must open reading crash output before lending Wi-Fi memory and entering app_image::run"
        );
        println!("PASS board leaves (reading): allow_reading_crash_output ran on reading boot without withhold_console");
        std::process::exit(0);
    }
}

pub mod update_boot {
    pub use newt_core::update_mode_request::UpdateModeRequest;
    use newt_c3_board::Board;

    pub fn take(_: &mut Board<'_>, _: bool) -> Result<UpdateModeRequest, ()> {
        Ok(*crate::NEXT_REQUEST.lock().unwrap())
    }
}

pub mod retained_runtime {
    pub mod record {
        pub struct BootSnapshot { pub software_reset: bool }
        pub struct SleepRecord;
        pub fn stamp_rejection(_: &mut SleepRecord) {}
    }

    /// # Safety
    /// Host stand-in for a cold power-on snapshot.
    pub unsafe fn snapshot_before_board() -> Result<record::BootSnapshot, ()> {
        Ok(record::BootSnapshot { software_reset: false })
    }
}

pub mod serial_console {
    pub struct SerialConsole;
    impl SerialConsole {
        /// # Safety
        /// Host log stand-in.
        pub unsafe fn begin() -> Self { Self }
        pub fn flush(&mut self) {}
    }
    impl core::fmt::Write for SerialConsole {
        fn write_str(&mut self, _: &str) -> core::fmt::Result { Ok(()) }
    }
}

pub mod reader_action {
    pub struct Owner;
    pub struct Trace;
    pub fn allocate() -> Owner { Owner }
    impl Trace {
        #[cfg(feature = "wifi-update")]
        pub fn borrow(_: &Owner, _: newt_c3_board::MonotonicClock) -> Self { Self }
    }
}

pub mod wifi_memory {
    pub struct WifiLend;
    /// # Safety
    /// Host stand-in: records lend ordering.
    pub unsafe fn lend() -> WifiLend {
        crate::record("wifi_lend");
        WifiLend
    }
    #[cfg(feature = "wifi-update")]
    /// # Safety
    /// Host stand-in for update-mode constructors.
    pub unsafe fn run_constructors() {}
}

pub mod app_runtime {
    pub mod home_refresh { pub struct HomeRefresh; }
}

#[cfg(feature = "dev-usb")]
pub mod dev_usb {
    pub struct Bridge;
    pub struct PanelRing;
}

pub mod app_image {
    use crate::{
        reader_action::Owner,
        reading_storage::ReadingStorage,
        retained_runtime::record::{BootSnapshot, SleepRecord},
        sdk::Sdk552,
        serial_console::SerialConsole,
        wifi_memory::WifiLend,
    };
    use newt_c3_board::{Board, PendingInput, Probe};
    use newt_native_input_owner::{InputStart, StartFailure};

    pub struct Bus<'sdk> {
        pub board: Board<'sdk>,
        pub log: SerialConsole,
    }
    pub struct Home<'sdk> {
        pub bus: Bus<'sdk>,
    }
    impl Home<'_> {
        pub fn write_retained_sleep(&mut self, _: &SleepRecord) -> Result<(), ()> { Ok(()) }
    }

    #[cfg(feature = "wifi-update")]
    pub enum TaskAccess<'a, 'task> {
        Running(&'a mut newt_native_input_owner::InputTaskControl<'task>),
    }

    #[cfg(feature = "wifi-update")]
    pub struct Events<'a, 'task> {
        pub action: crate::reader_action::Trace,
        pub queue: &'a mut newt_input_policy::native::UiQueue<'task>,
        pub control: &'a mut newt_input_policy::UiControl<'task>,
        pub task: TaskAccess<'a, 'task>,
    }

    #[allow(clippy::too_many_arguments)]
    pub fn run(
        _: Board<'_>,
        _: PendingInput<'_>,
        _: InputStart<'_>,
        _: Probe,
        _: SerialConsole,
        _: &mut newt_core::frame::Frame,
        _: BootSnapshot,
        _: Sdk552,
        _: WifiLend,
        _: ReadingStorage,
        _: Owner,
        _: bool,
    ) -> StartFailure {
        crate::record("app_image::run");
        StartFailure::Contract
    }
}

#[cfg(feature = "wifi-update")]
pub mod update_ui {
    use crate::serial_console::SerialConsole;
    use newt_c3_board::{Board, Probe};

    pub struct Bus<'sdk> {
        pub board: Board<'sdk>,
        pub log: SerialConsole,
    }
    pub struct ModeUi<'sdk> {
        pub bus: Bus<'sdk>,
        pub clock: (),
    }
    impl<'sdk> ModeUi<'sdk> {
        pub fn new(board: Board<'sdk>, log: SerialConsole, _: &Probe) -> Self {
            crate::record("mode_ui::new");
            Self { bus: Bus { board, log }, clock: () }
        }
        pub fn trace_heap(&mut self, tag: &str) -> Result<(), ()> {
            crate::record(&format!("trace_heap:{tag}"));
            Err(())
        }
        pub fn read_info(&mut self) -> Result<(), ()> { Ok(()) }
        pub fn begin_clock(&mut self) {}
    }
}

#[cfg(feature = "wifi-update")]
pub mod update_native {
    use newt_c3_board::Board;
    pub struct Sdk;
    impl Sdk {
        /// # Safety
        /// Host stand-in.
        pub unsafe fn for_update_boot(_: &Board<'_>) -> Self { Self }
    }
}

#[cfg(feature = "wifi-update")]
pub mod update_state {
    use crate::sdk::Sdk552;
    use newt_c3_board::Board;
    pub struct State;
    impl State {
        pub fn new(_: Sdk552) -> Self { Self }
        pub fn restore_clock(&mut self, _: &mut Board<'_>, _: &mut ()) -> bool { false }
    }
}

#[cfg(feature = "wifi-update")]
pub mod add_books {
    use crate::{app_image::Events, update_state::State, update_ui::ModeUi};
    use newt_core::frame::Frame;
    pub fn run(_: &mut ModeUi<'_>, _: &mut Frame, _: &mut Events<'_, '_>, _: &mut State) {}
}

#[cfg(feature = "wifi-update")]
pub mod update_runtime {
    use core::ffi::CStr;
    pub struct View;
    pub fn empty_view(_: &'static CStr) -> View { View }
}

#[cfg(feature = "wifi-update")]
pub mod update_mode {
    use crate::{
        app_image::Events,
        update_boot::UpdateModeRequest,
        update_native::Sdk,
        update_runtime::View,
        update_state::State,
        update_ui::ModeUi,
    };
    use newt_core::frame::Frame;

    pub trait Online {}

    pub fn run_started<O: Online>(
        _: &mut ModeUi<'_>,
        _: &mut State,
        _: &mut View,
        _: &mut Frame,
        _: &mut Sdk,
        _: &mut Events<'_, '_>,
        _: UpdateModeRequest,
        _: bool,
        _: &mut O,
    ) -> ! {
        panic!("host test stops at trace_heap before run_started")
    }
}

#[cfg(feature = "wifi-update")]
pub mod update_online_runtime {
    pub struct Online;
    impl crate::update_mode::Online for Online {}
}

#[unsafe(no_mangle)]
extern "C" fn nb_delay_ms(ms: u32) {
    DELAYS.lock().unwrap().push(ms);
}

#[cfg(feature = "wifi-update")]
#[unsafe(no_mangle)]
extern "C" fn nb_withhold_console() {
    record("withhold_console");
}

#[unsafe(no_mangle)]
extern "C" fn nb_allow_reading_crash_output() {
    record("allow_reading_crash_output");
}

#[cfg(feature = "wifi-update")]
#[unsafe(no_mangle)]
extern "C" fn nb_running_image_version() -> *const c_char {
    c"test".as_ptr()
}

#[unsafe(no_mangle)]
extern "C" fn np_owner_with_deferred(
    body: extern "C" fn(*mut c_void, *mut c_void) -> u32,
    argument: *mut c_void,
) -> u32 {
    static mut OWNER: u8 = 0;
    body((&raw mut OWNER).cast(), argument)
}

unsafe extern "C" {
    fn checkpoint_cold_reset();
}

fn check_leaves() {
    DELAYS.lock().unwrap().clear();
    EVENTS.lock().unwrap().clear();

    for &ms in &[0u32, 1, 25, 1000, u32::MAX] {
        // SAFETY: host test exercises the fake delay callback on the main thread.
        unsafe { newt_c3_board::delay_ms(ms) };
    }
    assert_eq!(
        *DELAYS.lock().unwrap(),
        vec![0, 1, 25, 1000, u32::MAX],
        "newt_c3_board::delay_ms must forward exact millisecond values to nb_delay_ms"
    );

    DELAYS.lock().unwrap().clear();
    for &ms in &[1u32, 10, 5000] {
        app_power::delay_ms(ms);
    }
    assert_eq!(
        *DELAYS.lock().unwrap(),
        vec![1, 10, 5000],
        "app_power::delay_ms must forward through newt_c3_board::delay_ms to nb_delay_ms"
    );

    // SAFETY: host test owns the fake console-gate callbacks.
    unsafe {
        #[cfg(feature = "wifi-update")]
        newt_c3_board::withhold_console();
        newt_c3_board::allow_reading_crash_output();
    }
    #[cfg(feature = "wifi-update")]
    assert_eq!(
        *EVENTS.lock().unwrap(),
        vec!["withhold_console", "allow_reading_crash_output"],
        "Salamander startup leaves must forward to nb_withhold_console and nb_allow_reading_crash_output"
    );
    #[cfg(not(feature = "wifi-update"))]
    assert_eq!(
        *EVENTS.lock().unwrap(),
        vec!["allow_reading_crash_output"],
        "Salamander startup leaves must forward to nb_allow_reading_crash_output without linking nb_withhold_console"
    );
    println!("PASS board leaves (direct): delay_ms, app_power::delay_ms, withhold_console and allow_reading_crash_output");
}

fn run_startup(request: UpdateModeRequest) -> ! {
    *NEXT_REQUEST.lock().unwrap() = request;
    EVENTS.lock().unwrap().clear();
    let mut tokens = [0u8; 2];
    let [display, input] = &mut tokens;
    // SAFETY: host board fake owns these distinct tokens after cold reset.
    unsafe {
        checkpoint_cold_reset();
        app_startup::run((display as *mut u8).cast(), (input as *mut u8).cast())
    }
}

fn main() {
    let case = std::env::args().nth(1).expect("usage: board_leaves <leaves|reading|update>");
    match case.as_str() {
        "leaves" => check_leaves(),
        "reading" => run_startup(UpdateModeRequest::None),
        "update" => {
            #[cfg(feature = "wifi-update")]
            {
                run_startup(UpdateModeRequest::Update)
            }
            #[cfg(not(feature = "wifi-update"))]
            {
                panic!("update case requires wifi-update feature")
            }
        }
        other => panic!("unknown case {other}"),
    }
}
