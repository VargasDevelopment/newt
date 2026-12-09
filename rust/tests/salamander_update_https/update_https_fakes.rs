// SPDX-License-Identifier: MIT
//! Scripted C-ABI fakes for `nh_http_*`, `nh_timer_*`, `nh_socket_*`, and
//! `nh_tls_*` used by `rust/tests/salamander_update_https/update_https_leaves.rs`.
use core::ffi::{CStr, c_char, c_void};
use std::sync::Mutex;

use newt_c3_board::update_https;

pub type SweepFn = unsafe extern "C" fn(*mut c_void);
pub type CallocFn = unsafe extern "C" fn(usize, usize) -> *mut c_void;
pub type FreeFn = unsafe extern "C" fn(*mut c_void);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExpectedStop {
    None,
    DetachFailure,
    FrameMismatch,
    DropKept,
    DropActiveKept,
}

#[derive(Clone)]
pub struct ScriptHeader {
    pub key: std::ffi::CString,
    pub value: std::ffi::CString,
}

pub struct FrameProbe(pub *mut u8);

// SAFETY: host test suite runs single-threaded under `STATE` mutex, and the
// pointer is derived from `nh_tls_register`'s active frame loan and cleared on restore.
unsafe impl Send for FrameProbe {}

pub struct FakeState {
    pub log: Vec<String>,
    pub expected_stop: ExpectedStop,
    pub init_returns_null: bool,
    pub last_url: String,
    pub last_timeout: u32,
    pub header_results: Vec<bool>,
    pub recorded_headers: Vec<(String, String)>,
    pub open_ok: bool,
    pub client_opened: bool,
    pub set_context_attach_ok: bool,
    pub set_context_detach_ok: bool,
    pub attached_context: usize,
    pub scripted_headers: Vec<ScriptHeader>,
    pub headers_return: i64,
    pub status_code: i32,
    pub read_chunks: Vec<i32>,
    pub read_fill_byte: u8,
    pub read_last_len: i32,
    pub complete_ok: bool,
    pub timer_create_null: bool,
    pub timer_start_ok: bool,
    pub last_timer_interval: u64,
    pub registered_sweep: Option<(SweepFn, usize)>,
    pub socket_first: i32,
    pub socket_count: i32,
    pub shutdown_fds: Vec<i32>,
    pub sem_deinits: u32,
    pub tls_header_bytes: usize,
    pub tls_register_ok: bool,
    pub tls_last_header: usize,
    pub tls_last_start: usize,
    pub tls_last_length: usize,
    pub tls_owner_is_current: bool,
    pub tls_malloc_in_frame: bool,
    pub tls_malloc_ptr: usize,
    pub tls_malloc_len: usize,
    pub tls_last_free: usize,
    pub tls_default_calloc_calls: Vec<(usize, usize)>,
    pub tls_default_calloc_ret: usize,
    pub tls_default_free_calls: Vec<usize>,
    pub tls_info_allocated: usize,
    pub tls_info_minimum: usize,
    pub tls_client_holds_allocation: bool,
    pub client_live_allocations: usize,
    pub installed_calloc: Option<CallocFn>,
    pub installed_free: Option<FreeFn>,
    pub tls_restore_saw_nonzero_frame: bool,
    pub tls_probe_ptr: FrameProbe,
}

impl FakeState {
    pub const fn new() -> Self {
        Self {
            log: Vec::new(),
            expected_stop: ExpectedStop::None,
            init_returns_null: false,
            last_url: String::new(),
            last_timeout: 0,
            header_results: Vec::new(),
            recorded_headers: Vec::new(),
            open_ok: true,
            client_opened: false,
            set_context_attach_ok: true,
            set_context_detach_ok: true,
            attached_context: 0,
            scripted_headers: Vec::new(),
            headers_return: 0,
            status_code: 200,
            read_chunks: Vec::new(),
            read_fill_byte: 0x5A,
            read_last_len: 0,
            complete_ok: true,
            timer_create_null: false,
            timer_start_ok: true,
            last_timer_interval: 0,
            registered_sweep: None,
            socket_first: 10,
            socket_count: 3,
            shutdown_fds: Vec::new(),
            sem_deinits: 0,
            tls_header_bytes: 64,
            tls_register_ok: true,
            tls_last_header: 0,
            tls_last_start: 0,
            tls_last_length: 0,
            tls_owner_is_current: true,
            tls_malloc_in_frame: false,
            tls_malloc_ptr: 0,
            tls_malloc_len: 0,
            tls_last_free: 0,
            tls_default_calloc_calls: Vec::new(),
            tls_default_calloc_ret: 0xDEAD_BEE0,
            tls_default_free_calls: Vec::new(),
            tls_info_allocated: 0,
            tls_info_minimum: 40_000,
            tls_client_holds_allocation: false,
            client_live_allocations: 0,
            installed_calloc: None,
            installed_free: None,
            tls_restore_saw_nonzero_frame: false,
            tls_probe_ptr: FrameProbe(core::ptr::null_mut()),
        }
    }

    pub fn reset(&mut self, expected_stop: ExpectedStop) {
        *self = Self::new();
        self.expected_stop = expected_stop;
    }
}

pub static STATE: Mutex<FakeState> = Mutex::new(FakeState::new());

pub fn on_expected_stop() -> ! {
    let (expected, log) = {
        let mut s = STATE.lock().unwrap();
        s.log.push("stop".to_string());
        (s.expected_stop, s.log.clone())
    };
    match expected {
        ExpectedStop::None => panic!("unexpected app_power::stop(); log={log:?}"),
        ExpectedStop::DetachFailure => {
            assert!(
                log.contains(&"http_set_context:attach".to_string())
                    && log.contains(&"http_headers".to_string())
                    && log.contains(&"http_set_context:detach".to_string()),
                "detach failure halt must run after failed nh_http_set_context(null): {log:?}"
            );
            println!("PASS update_https (stop-detach-failure)");
            std::process::exit(0);
        }
        ExpectedStop::FrameMismatch => {
            assert!(
                !log.contains(&"tls_construct".to_string()) && !log.contains(&"http_init".to_string()),
                "frame mismatch must halt before lending or initializing HTTP: {log:?}"
            );
            println!("PASS update_https (stop-frame-mismatch)");
            std::process::exit(0);
        }
        ExpectedStop::DropKept => {
            assert_eq!(
                log,
                vec!["tls_info", "timer_stop", "timer_delete", "stop"],
                "already-kept frame drop must retry reclaim, stop/delete timer, and halt without tls_restore: {log:?}"
            );
            println!("PASS update_https (stop-drop-kept)");
            std::process::exit(0);
        }
        ExpectedStop::DropActiveKept => {
            assert_eq!(
                log,
                vec![
                    "http_close",
                    "http_cleanup",
                    "tls_info",
                    "timer_stop",
                    "timer_delete",
                    "stop",
                ],
                "active kept-frame drop must close/cleanup client, attempt reclaim, stop/delete timer, and halt without tls_restore: {log:?}"
            );
            println!("PASS update_https (stop-drop-active-kept)");
            std::process::exit(0);
        }
    }
}

pub fn probe_frame_byte() -> u8 {
    let s = STATE.lock().unwrap();
    assert!(!s.tls_probe_ptr.0.is_null(), "nh_tls_register must have recorded active frame probe");
    // SAFETY: pointer was derived directly from `nh_tls_register`'s active lent frame range.
    unsafe { *s.tls_probe_ptr.0 }
}

const FAKE_CLIENT: usize = 0x1000_0010;
const FAKE_TIMER: usize = 0x2000_0020;

#[unsafe(no_mangle)]
extern "C" fn nh_http_init(url: *const c_char, timeout: u32) -> *mut c_void {
    let mut s = STATE.lock().unwrap();
    s.log.push("http_init".to_string());
    // SAFETY: test passes valid NUL-terminated URL.
    s.last_url = unsafe { CStr::from_ptr(url) }.to_string_lossy().into_owned();
    s.last_timeout = timeout;
    if s.init_returns_null {
        core::ptr::null_mut()
    } else {
        s.client_opened = false;
        if s.tls_client_holds_allocation {
            s.client_live_allocations += 1;
        }
        FAKE_CLIENT as *mut c_void
    }
}

#[unsafe(no_mangle)]
extern "C" fn nh_http_set_header(client: *mut c_void, key: *const c_char, value: *const c_char) -> bool {
    assert_eq!(client as usize, FAKE_CLIENT, "nh_http_set_header must pass live client");
    let mut s = STATE.lock().unwrap();
    // SAFETY: test passes valid static C strings.
    let k = unsafe { CStr::from_ptr(key) }.to_string_lossy().into_owned();
    let v = unsafe { CStr::from_ptr(value) }.to_string_lossy().into_owned();
    s.log.push(format!("http_set_header:{k}={v}"));
    s.recorded_headers.push((k, v));
    if s.header_results.is_empty() { true } else { s.header_results.remove(0) }
}

#[unsafe(no_mangle)]
extern "C" fn nh_http_open(client: *mut c_void) -> bool {
    assert_eq!(client as usize, FAKE_CLIENT, "nh_http_open must pass live client");
    let mut s = STATE.lock().unwrap();
    s.log.push("http_open".to_string());
    if s.open_ok {
        s.client_opened = true;
    }
    s.open_ok
}

#[unsafe(no_mangle)]
extern "C" fn nh_http_set_context(client: *mut c_void, context: *mut c_void) -> bool {
    assert_eq!(client as usize, FAKE_CLIENT, "nh_http_set_context must pass live client");
    let mut s = STATE.lock().unwrap();
    if context.is_null() {
        s.log.push("http_set_context:detach".to_string());
        if s.set_context_detach_ok {
            s.attached_context = 0;
            true
        } else {
            false
        }
    } else {
        assert!(s.client_opened, "nh_http_set_context attach requires an open client");
        s.log.push("http_set_context:attach".to_string());
        if s.set_context_attach_ok {
            s.attached_context = context as usize;
            true
        } else {
            false
        }
    }
}

#[unsafe(no_mangle)]
extern "C" fn nh_http_headers(client: *mut c_void) -> i64 {
    assert_eq!(client as usize, FAKE_CLIENT, "nh_http_headers must pass live client");
    let (ctx, headers, ret) = {
        let mut s = STATE.lock().unwrap();
        assert!(s.client_opened, "nh_http_headers requires an open client");
        s.log.push("http_headers".to_string());
        (s.attached_context, s.scripted_headers.clone(), s.headers_return)
    };
    assert_ne!(ctx, 0, "nh_http_headers requires attached header context");
    for h in &headers {
        // SAFETY: synchronous delivery of live attached context and valid C strings.
        unsafe { update_https::newt_https_note_header(ctx as *mut c_void, h.key.as_ptr(), h.value.as_ptr()); }
    }
    ret
}

#[unsafe(no_mangle)]
extern "C" fn nh_http_status(client: *mut c_void) -> i32 {
    assert_eq!(client as usize, FAKE_CLIENT, "nh_http_status must pass live client");
    let mut s = STATE.lock().unwrap();
    s.log.push("http_status".to_string());
    s.status_code
}

#[unsafe(no_mangle)]
extern "C" fn nh_http_read(client: *mut c_void, bytes: *mut u8, count: i32) -> i32 {
    assert_eq!(client as usize, FAKE_CLIENT, "nh_http_read must pass live client");
    let mut s = STATE.lock().unwrap();
    s.log.push("http_read".to_string());
    s.read_last_len = count;
    if !s.client_opened || count < 0 {
        return -1;
    }
    let got = if s.read_chunks.is_empty() { 0 } else { s.read_chunks.remove(0) };
    if got > 0 {
        let n = (got as usize).min(count as usize);
        // SAFETY: caller lent `bytes` for `count` writable bytes.
        unsafe { core::ptr::write_bytes(bytes, s.read_fill_byte, n); }
    }
    got
}

#[unsafe(no_mangle)]
extern "C" fn nh_http_complete(client: *mut c_void) -> bool {
    assert_eq!(client as usize, FAKE_CLIENT, "nh_http_complete must pass live client");
    let mut s = STATE.lock().unwrap();
    s.log.push("http_complete".to_string());
    s.complete_ok
}

#[unsafe(no_mangle)]
extern "C" fn nh_http_close(client: *mut c_void) {
    assert_eq!(client as usize, FAKE_CLIENT, "nh_http_close must pass live client");
    let mut s = STATE.lock().unwrap();
    s.client_opened = false;
    s.log.push("http_close".to_string());
}

#[unsafe(no_mangle)]
extern "C" fn nh_http_cleanup(client: *mut c_void) {
    assert_eq!(client as usize, FAKE_CLIENT, "nh_http_cleanup must pass live client");
    let mut s = STATE.lock().unwrap();
    s.log.push("http_cleanup".to_string());
    s.client_live_allocations = s.client_live_allocations.saturating_sub(1);
}

#[unsafe(no_mangle)]
extern "C" fn nh_timer_create(callback: SweepFn, deadline: *mut c_void) -> *mut c_void {
    let mut s = STATE.lock().unwrap();
    s.log.push("timer_create".to_string());
    if s.timer_create_null { return core::ptr::null_mut(); }
    s.registered_sweep = Some((callback, deadline as usize));
    FAKE_TIMER as *mut c_void
}

#[unsafe(no_mangle)]
extern "C" fn nh_timer_start(timer: *mut c_void, interval: u64) -> bool {
    assert_eq!(timer as usize, FAKE_TIMER, "nh_timer_start must pass live timer");
    let mut s = STATE.lock().unwrap();
    s.log.push("timer_start".to_string());
    s.last_timer_interval = interval;
    s.timer_start_ok
}

#[unsafe(no_mangle)]
extern "C" fn nh_timer_stop(timer: *mut c_void) {
    assert_eq!(timer as usize, FAKE_TIMER, "nh_timer_stop must pass live timer");
    STATE.lock().unwrap().log.push("timer_stop".to_string());
}

#[unsafe(no_mangle)]
extern "C" fn nh_timer_delete(timer: *mut c_void) {
    assert_eq!(timer as usize, FAKE_TIMER, "nh_timer_delete must pass live timer");
    STATE.lock().unwrap().log.push("timer_delete".to_string());
}

#[unsafe(no_mangle)]
extern "C" fn nh_socket_first() -> i32 { STATE.lock().unwrap().socket_first }

#[unsafe(no_mangle)]
extern "C" fn nh_socket_count() -> i32 { STATE.lock().unwrap().socket_count }

#[unsafe(no_mangle)]
extern "C" fn nh_socket_shutdown(fd: i32) { STATE.lock().unwrap().shutdown_fds.push(fd); }

#[unsafe(no_mangle)]
extern "C" fn nh_socket_sem_deinit() { STATE.lock().unwrap().sem_deinits += 1; }

#[repr(C, align(16))]
struct FakeTlsHeader {
    start: *mut u8,
    length: usize,
    owner_flag: usize,
    allocated_count: usize,
}

#[unsafe(no_mangle)]
extern "C" fn nh_tls_header_bytes() -> usize { STATE.lock().unwrap().tls_header_bytes }

#[unsafe(no_mangle)]
extern "C" fn nh_tls_construct(header: *mut c_void) {
    assert_eq!((header as usize) % 16, 0, "nh_tls_construct header must be 16-byte aligned");
    assert!(core::mem::size_of::<FakeTlsHeader>() <= STATE.lock().unwrap().tls_header_bytes);
    // SAFETY: caller exclusively lent the 16-byte-aligned logical frame prefix.
    unsafe {
        header.cast::<FakeTlsHeader>().write(FakeTlsHeader {
            start: core::ptr::null_mut(),
            length: 0,
            owner_flag: 0,
            allocated_count: 0,
        });
    }
    let mut s = STATE.lock().unwrap();
    s.log.push("tls_construct".to_string());
    s.tls_last_header = header as usize;
}

#[unsafe(no_mangle)]
extern "C" fn nh_tls_register(header: *mut c_void, start: *mut u8, bytes: usize) -> bool {
    let mut s = STATE.lock().unwrap();
    s.log.push("tls_register".to_string());
    assert_eq!(header as usize, s.tls_last_header, "nh_tls_register must receive constructed header");
    // SAFETY: `header` was constructed in-frame by `nh_tls_construct`.
    unsafe {
        let h = &mut *header.cast::<FakeTlsHeader>();
        h.start = start;
        h.length = bytes;
    }
    s.tls_last_start = start as usize;
    s.tls_last_length = bytes;
    if s.tls_register_ok && bytes > 0 {
        // SAFETY: `start` covers `bytes` writable bytes inside the actively lent frame.
        s.tls_probe_ptr = FrameProbe(unsafe { start.add(bytes - 1) });
    }
    s.tls_register_ok
}

#[unsafe(no_mangle)]
extern "C" fn nh_tls_bind_task_lock(header: *mut c_void) {
    let mut s = STATE.lock().unwrap();
    s.log.push("tls_bind_task_lock".to_string());
    assert_eq!(header as usize, s.tls_last_header, "nh_tls_bind_task_lock must receive constructed header");
    // SAFETY: `header` was constructed in-frame by `nh_tls_construct`.
    unsafe { (*header.cast::<FakeTlsHeader>()).owner_flag = 1; }
}

#[unsafe(no_mangle)]
extern "C" fn nh_tls_owner_is_current(header: *mut c_void) -> bool {
    let s = STATE.lock().unwrap();
    assert_eq!(header as usize, s.tls_last_header, "nh_tls_owner_is_current must receive aligned frame header");
    // SAFETY: callback passed the lent in-frame header pointer derived from `lend`.
    let bound = unsafe { (*header.cast::<FakeTlsHeader>()).owner_flag != 0 };
    bound && s.tls_owner_is_current
}

#[unsafe(no_mangle)]
extern "C" fn nh_tls_malloc(header: *mut c_void, bytes: usize) -> *mut c_void {
    let mut s = STATE.lock().unwrap();
    assert_eq!(header as usize, s.tls_last_header, "nh_tls_malloc must receive aligned frame header");
    s.log.push(format!("tls_malloc:{bytes}"));
    if s.tls_malloc_in_frame {
        // SAFETY: `header` and its registered `[start, start + length)` live inside the lent frame.
        unsafe {
            let h = &mut *header.cast::<FakeTlsHeader>();
            if !h.start.is_null() && bytes <= h.length {
                core::ptr::write_bytes(h.start, 0xBB, bytes);
                h.allocated_count += 1;
                return h.start.cast();
            }
        }
        return core::ptr::null_mut();
    }
    if s.tls_malloc_ptr != 0 && bytes <= s.tls_malloc_len {
        s.tls_malloc_ptr as *mut c_void
    } else {
        core::ptr::null_mut()
    }
}

#[unsafe(no_mangle)]
extern "C" fn nh_tls_free(header: *mut c_void, bytes: *mut c_void) {
    let mut s = STATE.lock().unwrap();
    assert_eq!(header as usize, s.tls_last_header, "nh_tls_free must receive aligned frame header");
    s.log.push("tls_free".to_string());
    s.tls_last_free = bytes as usize;
    if s.tls_malloc_in_frame {
        // SAFETY: `header` lives inside the lent frame and owns `h.start`.
        unsafe {
            let h = &mut *header.cast::<FakeTlsHeader>();
            if !h.start.is_null() && bytes.cast::<u8>() == h.start && h.allocated_count > 0 {
                h.allocated_count -= 1;
            }
        }
    }
}

#[unsafe(no_mangle)]
extern "C" fn nh_tls_info(header: *mut c_void, allocated: *mut usize, lowest: *mut usize) {
    let mut s = STATE.lock().unwrap();
    s.log.push("tls_info".to_string());
    assert_eq!(header as usize, s.tls_last_header, "nh_tls_info must receive aligned frame header");
    // SAFETY: `header` lives in-frame and caller provides exclusive out pointers.
    unsafe {
        let in_frame = (*header.cast::<FakeTlsHeader>()).allocated_count;
        *allocated = in_frame + s.tls_info_allocated + s.client_live_allocations;
        *lowest = s.tls_info_minimum;
    }
}

#[unsafe(no_mangle)]
extern "C" fn nh_tls_install(calloc: CallocFn, free: FreeFn) -> i32 {
    let mut s = STATE.lock().unwrap();
    s.log.push("tls_install".to_string());
    s.installed_calloc = Some(calloc);
    s.installed_free = Some(free);
    0
}

#[unsafe(no_mangle)]
extern "C" fn nh_tls_restore() -> i32 {
    let mut s = STATE.lock().unwrap();
    s.log.push("tls_restore".to_string());
    if !s.tls_probe_ptr.0.is_null() {
        // SAFETY: probe was derived from `nh_tls_register`'s active lent frame range.
        let byte = unsafe { *s.tls_probe_ptr.0 };
        s.tls_restore_saw_nonzero_frame = byte != 0;
        s.tls_probe_ptr = FrameProbe(core::ptr::null_mut());
    }
    0
}

#[unsafe(no_mangle)]
extern "C" fn nh_tls_default_calloc(count: usize, size: usize) -> *mut c_void {
    let mut s = STATE.lock().unwrap();
    s.log.push("tls_default_calloc".to_string());
    s.tls_default_calloc_calls.push((count, size));
    s.tls_default_calloc_ret as *mut c_void
}

#[unsafe(no_mangle)]
extern "C" fn nh_tls_default_free(bytes: *mut c_void) {
    let mut s = STATE.lock().unwrap();
    s.log.push("tls_default_free".to_string());
    s.tls_default_free_calls.push(bytes as usize);
}
