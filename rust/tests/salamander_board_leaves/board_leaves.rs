// SPDX-License-Identifier: MIT
//! Exercises the moved Salamander board leaves (`delay_ms`, `millis`,
//! `allow_reading_crash_output`, `withhold_console`) and the real
//! `rust/firmware/app_power.rs`, `rust/firmware/app_startup.rs`, and
//! `rust/firmware/update_https.rs` across `wifi-update` ON/OFF and
//! `dev-usb` ON/OFF configurations.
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
#[cfg(feature = "wifi-update")]
#[allow(dead_code)]
#[path = "../../firmware/update_https.rs"]
pub mod update_https;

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

#[cfg(feature = "wifi-update")]
mod https_fakes {
    use core::ffi::{c_char, c_void};
    use std::sync::Mutex;

    pub(crate) type SweepFn = unsafe extern "C" fn(*mut c_void);

    #[derive(Clone, Copy)]
    pub(crate) struct RegisteredSweep {
        pub(crate) callback: SweepFn,
        pub(crate) deadline: usize,
    }

    pub(crate) static REGISTERED_SWEEP: Mutex<Option<RegisteredSweep>> = Mutex::new(None);
    pub(crate) static SHUTDOWN_FDS: Mutex<Vec<i32>> = Mutex::new(Vec::new());
    pub(crate) static SEM_DEINITS: Mutex<u32> = Mutex::new(0);

    #[unsafe(no_mangle)]
    extern "C" fn nh_timer_create(callback: SweepFn, deadline: *mut c_void) -> *mut c_void {
        *REGISTERED_SWEEP.lock().unwrap() = Some(RegisteredSweep {
            callback,
            deadline: deadline as usize,
        });
        1usize as *mut c_void
    }
    #[unsafe(no_mangle)]
    extern "C" fn nh_timer_start(_timer: *mut c_void, _interval: u64) -> bool { true }
    #[unsafe(no_mangle)]
    extern "C" fn nh_timer_stop(_timer: *mut c_void) {}
    #[unsafe(no_mangle)]
    extern "C" fn nh_timer_delete(_timer: *mut c_void) {}
    #[unsafe(no_mangle)]
    extern "C" fn nh_socket_first() -> i32 { 10 }
    #[unsafe(no_mangle)]
    extern "C" fn nh_socket_count() -> i32 { 2 }
    #[unsafe(no_mangle)]
    extern "C" fn nh_socket_shutdown(fd: i32) {
        SHUTDOWN_FDS.lock().unwrap().push(fd);
    }
    #[unsafe(no_mangle)]
    extern "C" fn nh_socket_sem_deinit() {
        *SEM_DEINITS.lock().unwrap() += 1;
    }
    #[unsafe(no_mangle)]
    extern "C" fn nh_http_init(_url: *const c_char, _timeout: u32) -> *mut c_void {
        core::ptr::null_mut()
    }
    #[unsafe(no_mangle)]
    extern "C" fn nh_http_set_header(_c: *mut c_void, _k: *const c_char, _v: *const c_char) -> bool { false }
    #[unsafe(no_mangle)]
    extern "C" fn nh_http_open(_c: *mut c_void) -> bool { false }
    #[unsafe(no_mangle)]
    extern "C" fn nh_http_set_context(_c: *mut c_void, _ctx: *mut c_void) -> bool { false }
    #[unsafe(no_mangle)]
    extern "C" fn nh_http_headers(_c: *mut c_void) -> i64 { -1 }
    #[unsafe(no_mangle)]
    extern "C" fn nh_http_status(_c: *mut c_void) -> i32 { 0 }
    #[unsafe(no_mangle)]
    extern "C" fn nh_http_read(_c: *mut c_void, _b: *mut u8, _n: i32) -> i32 { -1 }
    #[unsafe(no_mangle)]
    extern "C" fn nh_http_complete(_c: *mut c_void) -> bool { false }
    #[unsafe(no_mangle)]
    extern "C" fn nh_http_close(_c: *mut c_void) {}
    #[unsafe(no_mangle)]
    extern "C" fn nh_http_cleanup(_c: *mut c_void) {}
    #[unsafe(no_mangle)]
    extern "C" fn nh_tls_header_bytes() -> usize { 0 }
    #[unsafe(no_mangle)]
    extern "C" fn nh_tls_construct(_h: *mut c_void) {}
    #[unsafe(no_mangle)]
    extern "C" fn nh_tls_register(_h: *mut c_void, _s: *mut u8, _b: usize) -> bool { false }
    #[unsafe(no_mangle)]
    extern "C" fn nh_tls_bind_task_lock(_h: *mut c_void) {}
    #[unsafe(no_mangle)]
    extern "C" fn nh_tls_owner_is_current(_h: *mut c_void) -> bool { false }
    #[unsafe(no_mangle)]
    extern "C" fn nh_tls_malloc(_h: *mut c_void, _b: usize) -> *mut c_void { core::ptr::null_mut() }
    #[unsafe(no_mangle)]
    extern "C" fn nh_tls_free(_h: *mut c_void, _b: *mut c_void) {}
    #[unsafe(no_mangle)]
    extern "C" fn nh_tls_info(_h: *mut c_void, _a: *mut usize, _l: *mut usize) {}
    #[unsafe(no_mangle)]
    extern "C" fn nh_tls_install(
        _c: unsafe extern "C" fn(usize, usize) -> *mut c_void,
        _f: unsafe extern "C" fn(*mut c_void),
    ) -> i32 { 0 }
    #[unsafe(no_mangle)]
    extern "C" fn nh_tls_restore() -> i32 { 0 }
    #[unsafe(no_mangle)]
    extern "C" fn nh_tls_default_calloc(_c: usize, _s: usize) -> *mut c_void { core::ptr::null_mut() }
    #[unsafe(no_mangle)]
    extern "C" fn nh_tls_default_free(_b: *mut c_void) {}
}

unsafe extern "C" {
    fn checkpoint_cold_reset();
    fn fixture_clock_set(value: u32);
}

#[cfg(feature = "wifi-update")]
fn check_update_https_sweep() {
    use newt_core::{frame::{FRAME_BYTES, Frame}, update_online::{Clock, Http}};

    struct FakeClock(u32);
    impl Clock for FakeClock {
        fn millis(&mut self) -> u32 { self.0 }
    }

    let mut frame: Box<Frame> = Box::new([0u8; FRAME_BYTES]);
    let mut sdk = update_native::Sdk;
    update_https::with_https(&mut frame, &mut sdk, |https, _| {
        // Case 1: linear deadline (1000 + 50 = 1050).
        *https_fakes::REGISTERED_SWEEP.lock().unwrap() = None;
        https_fakes::SHUTDOWN_FDS.lock().unwrap().clear();
        *https_fakes::SEM_DEINITS.lock().unwrap() = 0;
        let mut clock = FakeClock(1000);
        https.limit(50, &mut clock);
        let reg = https_fakes::REGISTERED_SWEEP.lock().unwrap().expect("limit must create sweep timer");
        assert_eq!(reg.deadline, 1050);

        // SAFETY: host test sets fake monotonic clock and invokes sweep callback directly.
        unsafe {
            fixture_clock_set(1049);
            (reg.callback)(reg.deadline as *mut c_void);
        }
        assert!(
            https_fakes::SHUTDOWN_FDS.lock().unwrap().is_empty()
                && *https_fakes::SEM_DEINITS.lock().unwrap() == 0,
            "update_https::sweep must not shut down sockets before deadline"
        );

        // SAFETY: host test advances fake monotonic clock to deadline.
        unsafe {
            fixture_clock_set(1050);
            (reg.callback)(reg.deadline as *mut c_void);
        }
        assert_eq!(
            *https_fakes::SHUTDOWN_FDS.lock().unwrap(),
            vec![10, 11],
            "update_https::sweep must shut down sockets at deadline using newt_c3_board::millis"
        );
        assert_eq!(
            *https_fakes::SEM_DEINITS.lock().unwrap(),
            1,
            "update_https::sweep must call nh_socket_sem_deinit at deadline"
        );

        // Case 2: 32-bit wrap-around (u32::MAX - 10 + 25 = 14).
        *https_fakes::REGISTERED_SWEEP.lock().unwrap() = None;
        https_fakes::SHUTDOWN_FDS.lock().unwrap().clear();
        *https_fakes::SEM_DEINITS.lock().unwrap() = 0;
        let mut wrap_clock = FakeClock(u32::MAX - 10);
        https.limit(25, &mut wrap_clock);
        let reg = https_fakes::REGISTERED_SWEEP.lock().unwrap().expect("limit must create wrapped sweep timer");
        assert_eq!(reg.deadline, 14);

        for &before in &[u32::MAX, 0u32, 13u32] {
            // SAFETY: host test sets fake clock before wrapped deadline.
            unsafe {
                fixture_clock_set(before);
                (reg.callback)(reg.deadline as *mut c_void);
            }
            assert!(
                https_fakes::SHUTDOWN_FDS.lock().unwrap().is_empty()
                    && *https_fakes::SEM_DEINITS.lock().unwrap() == 0,
                "update_https::sweep must preserve 32-bit wrap semantics before deadline ({before})"
            );
        }

        // SAFETY: host test sets fake clock to wrapped deadline.
        unsafe {
            fixture_clock_set(14);
            (reg.callback)(reg.deadline as *mut c_void);
        }
        assert_eq!(
            *https_fakes::SHUTDOWN_FDS.lock().unwrap(),
            vec![10, 11],
            "update_https::sweep must shut down sockets across 32-bit wrap using newt_c3_board::millis"
        );
        assert_eq!(*https_fakes::SEM_DEINITS.lock().unwrap(), 1);
    });
}

fn check_leaves() {
    DELAYS.lock().unwrap().clear();
    EVENTS.lock().unwrap().clear();

    for &value in &[0u32, 1, 42, 0x7fff_ffff, 0x8000_0000, u32::MAX] {
        // SAFETY: host test controls the fake nb_millis clock on the main thread.
        let got = unsafe {
            fixture_clock_set(value);
            newt_c3_board::millis()
        };
        assert_eq!(
            got, value,
            "newt_c3_board::millis must forward exact millisecond values from nb_millis"
        );
    }

    #[cfg(feature = "wifi-update")]
    check_update_https_sweep();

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
    println!("PASS board leaves (direct): millis, delay_ms, app_power::delay_ms, withhold_console and allow_reading_crash_output");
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
