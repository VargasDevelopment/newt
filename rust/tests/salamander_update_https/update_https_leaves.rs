// SPDX-License-Identifier: MIT
//! Exercises the moved Salamander HTTPS, `esp_timer` sweep, header callback
//! (`newt_https_note_header`), and in-frame TLS heap leaves
//! (`newt_c3_board::update_https::*`) plus the real `rust/firmware/update_https.rs`
//! `Https<'_>` / `Http` adapter over scripted C-ABI fakes.
//!
//! Usage: update_https_leaves <leaves|stop-detach-failure|stop-frame-mismatch|stop-drop-kept|stop-drop-active-kept>.
use core::ffi::{CStr, c_void};

use newt_c3_board::update_https::{self, HEADER_CAP_BYTES, HttpClient, SweepTimer, tls_frame};
use newt_core::{
    frame::{FRAME_BYTES, Frame},
    update_online::{Clock, Http, HttpHead, URL_BYTES},
};

#[allow(dead_code)]
#[path = "../../firmware/update_https.rs"]
pub mod update_https_fw;

mod update_https_fakes;
use update_https_fakes::{ExpectedStop, STATE, ScriptHeader, on_expected_stop};

pub mod app_power {
    pub fn stop() -> ! { crate::on_expected_stop() }
}
pub mod update_native {
    pub struct Sdk;
}

const _: () = {
    assert!(core::mem::size_of::<Option<HttpClient>>() == core::mem::size_of::<*mut c_void>());
    assert!(core::mem::size_of::<Option<SweepTimer>>() == core::mem::size_of::<*mut c_void>());
};

unsafe extern "C" { fn fixture_clock_set(ms: u32); }

struct FakeClock { now: u32, calls: u32 }
impl FakeClock { fn new(now: u32) -> Self { Self { now, calls: 0 } } }
impl Clock for FakeClock {
    fn millis(&mut self) -> u32 { self.calls += 1; self.now }
}

fn empty_loc() -> [u8; URL_BYTES] { let mut b = [0xFFu8; URL_BYTES]; b[0] = 0; b }

fn hdr(k: &str, v: &str) -> ScriptHeader {
    ScriptHeader {
        key: std::ffi::CString::new(k).unwrap(),
        value: std::ffi::CString::new(v).unwrap(),
    }
}

fn check_http_client_and_headers() {
    STATE.lock().unwrap().reset(ExpectedStop::None);
    STATE.lock().unwrap().init_returns_null = true;
    // SAFETY: host test owns fake state.
    assert!(
        unsafe { HttpClient::init(c"https://example.test/null", 1234) }.is_none(),
        "HttpClient::init must return None when nh_http_init returns null"
    );

    STATE.lock().unwrap().reset(ExpectedStop::None);
    {
        let mut s = STATE.lock().unwrap();
        s.scripted_headers = vec![
            hdr("date", "Wed, 21 Oct 2015 07:28:00 GMT"),
            hdr("location", "https://cdn.example.test/fw.bin"),
        ];
        s.headers_return = 4096;
        s.status_code = 302;
        s.read_chunks = vec![4, 0];
        s.read_fill_byte = 0xAB;
        s.complete_ok = true;
    }
    let mut head = HttpHead::default();
    let mut location = empty_loc();
    // SAFETY: host test owns fake state and live client.
    unsafe {
        let mut client = HttpClient::init(c"https://api.example.test/r", 4321)
            .expect("HttpClient::init must return Some on non-null handle");
        assert!(client.set_header(c"Accept", c"application/json"));
        assert!(client.open());
        let (len, cut) = client
            .fetch_headers(&mut head, &mut location, app_power::stop)
            .expect("fetch_headers must succeed when attach succeeds");
        assert_eq!(len, 4096, "fetch_headers must propagate nh_http_headers length");
        assert!(!cut, "headers under 16 KiB must not set cut");
        assert_eq!(head.date, 1445412480, "newt_https_note_header must parse Date case-insensitively");
        assert!(!head.location_cut, "single in-bounds Location must not set location_cut");
        let loc = CStr::from_bytes_until_nul(&location).unwrap().to_str().unwrap();
        assert_eq!(loc, "https://cdn.example.test/fw.bin", "newt_https_note_header must copy NUL-terminated Location");
        assert_eq!(client.status(), 302, "HttpClient::status must forward exact status code");
        let mut buf = [0u8; 8];
        assert_eq!(client.read(&mut buf), 4, "HttpClient::read must forward byte count");
        assert_eq!(STATE.lock().unwrap().read_last_len, 8, "HttpClient::read must forward exact slice length");
        assert_eq!(&buf[..4], &[0xAB; 4]);
        assert_eq!(client.read(&mut buf), 0);
        assert!(client.complete(), "HttpClient::complete must forward bool");
        client.close();
    }
    {
        let s = STATE.lock().unwrap();
        assert_eq!(s.last_url, "https://api.example.test/r");
        assert_eq!(s.last_timeout, 4321);
        assert_eq!(s.attached_context, 0, "fetch_headers must detach context to NULL before returning");
        assert_eq!(
            s.log,
            vec![
                "http_init",
                "http_set_header:Accept=application/json",
                "http_open",
                "http_set_context:attach",
                "http_headers",
                "http_set_context:detach",
                "http_status",
                "http_read",
                "http_read",
                "http_complete",
                "http_close",
                "http_cleanup",
            ],
            "HttpClient lifecycle and close must execute nh_http_close before nh_http_cleanup and detach before status"
        );
    }

    STATE.lock().unwrap().reset(ExpectedStop::None);
    STATE.lock().unwrap().set_context_attach_ok = false;
    let mut head = HttpHead::default();
    let mut location = empty_loc();
    // SAFETY: host test owns fake state.
    unsafe {
        let mut client = HttpClient::init(c"https://example.test/a", 1000).unwrap();
        assert!(client.open(), "client must be open before fetch_headers");
        assert!(
            client.fetch_headers(&mut head, &mut location, app_power::stop).is_none(),
            "fetch_headers must return None when nh_http_set_context attach fails"
        );
        client.close();
    }
    assert!(
        !STATE.lock().unwrap().log.contains(&"http_headers".to_string())
            && !STATE.lock().unwrap().log.contains(&"http_set_context:detach".to_string()),
        "failed attach must not invoke nh_http_headers or detach"
    );

    // Null-pointer defense in newt_https_note_header.
    // SAFETY: null pointers must be ignored safely without dereferencing.
    unsafe {
        update_https::newt_https_note_header(core::ptr::null_mut(), c"Date".as_ptr(), c"x".as_ptr());
        update_https::newt_https_note_header(1usize as *mut c_void, core::ptr::null(), c"x".as_ptr());
        update_https::newt_https_note_header(1usize as *mut c_void, c"Date".as_ptr(), core::ptr::null());
    }

    // Exact 16 KiB cap (not cut) + exact URL_BYTES - 1 Location (fits with NUL).
    const EXPECTED_HEADER_CAP: usize = 16 * 1024;
    assert_eq!(HEADER_CAP_BYTES, EXPECTED_HEADER_CAP, "frozen header cap must stay 16 KiB");
    STATE.lock().unwrap().reset(ExpectedStop::None);
    let max_loc = "a".repeat(URL_BYTES - 1);
    let pad_len = EXPECTED_HEADER_CAP - ("Location".len() + max_loc.len() + "X".len());
    STATE.lock().unwrap().scripted_headers = vec![
        hdr("Location", &max_loc),
        hdr("X", &"p".repeat(pad_len)),
    ];
    let mut head = HttpHead::default();
    let mut location = empty_loc();
    // SAFETY: host test owns fake state.
    unsafe {
        let mut client = HttpClient::init(c"https://example.test/cap", 1000).unwrap();
        assert!(client.open(), "client must be open before fetch_headers");
        let (_, cut) = client.fetch_headers(&mut head, &mut location, app_power::stop).unwrap();
        assert!(!cut, "exact 16 KiB total headers must not set cut");
        assert!(!head.location_cut, "Location of URL_BYTES - 1 bytes must fit with NUL");
        assert_eq!(location[URL_BYTES - 1], 0);
        assert_eq!(CStr::from_bytes_until_nul(&location).unwrap().to_bytes().len(), URL_BYTES - 1);
        client.close();
    }

    // Exact 16 KiB + 1 byte (16,385 bytes total) must set cut.
    STATE.lock().unwrap().reset(ExpectedStop::None);
    STATE.lock().unwrap().scripted_headers = vec![hdr("Y", &"q".repeat(EXPECTED_HEADER_CAP))];
    let mut head = HttpHead::default();
    let mut location = empty_loc();
    // SAFETY: host test owns fake state.
    unsafe {
        let mut client = HttpClient::init(c"https://example.test/overcap", 1000).unwrap();
        assert!(client.open(), "client must be open before fetch_headers");
        let (_, cut) = client.fetch_headers(&mut head, &mut location, app_power::stop).unwrap();
        assert!(cut, "headers of exact 16 KiB + 1 bytes must set cut");
        client.close();
    }

    // Duplicate Location (including empty first Location) sets location_cut and preserves first.
    for (first, second) in [
        ("https://first.example.test/", "https://second.example.test/"),
        ("", "https://second.example.test/"),
    ] {
        STATE.lock().unwrap().reset(ExpectedStop::None);
        STATE.lock().unwrap().scripted_headers = vec![hdr("Location", first), hdr("LOCATION", second)];
        let mut head = HttpHead::default();
        let mut location = empty_loc();
        // SAFETY: host test owns fake state.
        unsafe {
            let mut client = HttpClient::init(c"https://example.test/dup", 1000).unwrap();
            assert!(client.open(), "client must be open before fetch_headers");
            let (_, cut) = client.fetch_headers(&mut head, &mut location, app_power::stop).unwrap();
            assert!(!cut, "duplicate Location headers under cap must not set cut");
            assert!(head.location_cut, "duplicate Location header must set location_cut");
            assert_eq!(
                CStr::from_bytes_until_nul(&location).unwrap().to_str().unwrap(), first,
                "duplicate Location must preserve first captured Location"
            );
            client.close();
        }
    }

    // Oversized Location (exact URL_BYTES, no room for NUL) sets location_cut.
    STATE.lock().unwrap().reset(ExpectedStop::None);
    STATE.lock().unwrap().scripted_headers = vec![hdr("Location", &"b".repeat(URL_BYTES))];
    let mut head = HttpHead::default();
    let mut location = empty_loc();
    // SAFETY: host test owns fake state.
    unsafe {
        let mut client = HttpClient::init(c"https://example.test/bigloc", 1000).unwrap();
        assert!(client.open(), "client must be open before fetch_headers");
        let _ = client.fetch_headers(&mut head, &mut location, app_power::stop).unwrap();
        assert!(head.location_cut, "Location of URL_BYTES bytes (no room for NUL) must set location_cut");
        assert_eq!(location[0], 0, "oversized Location must leave location buffer untouched");
        client.close();
    }
}

fn check_sweep_timer() {
    STATE.lock().unwrap().reset(ExpectedStop::None);
    STATE.lock().unwrap().timer_create_null = true;
    // SAFETY: host test owns fake state.
    assert!(
        unsafe { SweepTimer::create(500) }.is_none(),
        "SweepTimer::create must return None when nh_timer_create returns null"
    );
    assert_eq!(STATE.lock().unwrap().log, vec!["timer_create"]);

    STATE.lock().unwrap().reset(ExpectedStop::None);
    STATE.lock().unwrap().timer_start_ok = false;
    // SAFETY: host test owns fake state.
    unsafe {
        let mut timer = SweepTimer::create(500).expect("SweepTimer::create must succeed");
        assert!(
            !timer.start_periodic(1_000_000),
            "SweepTimer::start_periodic must report false when nh_timer_start fails"
        );
        timer.stop();
    }
    assert_eq!(
        STATE.lock().unwrap().log,
        vec!["timer_create", "timer_start", "timer_stop", "timer_delete"],
        "SweepTimer::stop must stop and delete timer after failed start_periodic"
    );

    STATE.lock().unwrap().reset(ExpectedStop::None);
    // SAFETY: host test owns fake state and fake monotonic clock.
    unsafe {
        let mut timer = SweepTimer::create(14).expect("SweepTimer::create must succeed");
        assert!(timer.start_periodic(1_000_000), "SweepTimer::start_periodic must succeed");
        assert_eq!(STATE.lock().unwrap().last_timer_interval, 1_000_000);
        let (cb, arg) = STATE.lock().unwrap().registered_sweep.expect("timer_create must record callback");
        assert_eq!(arg, 14);
        for &before in &[u32::MAX, 0u32, 13u32] {
            fixture_clock_set(before);
            cb(arg as *mut c_void);
            let s = STATE.lock().unwrap();
            assert!(
                s.shutdown_fds.is_empty() && s.sem_deinits == 0,
                "SweepTimer sweep must not shut down sockets before wrapped deadline ({before})"
            );
        }
        fixture_clock_set(14);
        cb(arg as *mut c_void);
        {
            let s = STATE.lock().unwrap();
            assert_eq!(s.shutdown_fds, vec![10, 11, 12], "SweepTimer sweep must shut down [first..first+count)");
            assert_eq!(s.sem_deinits, 1, "SweepTimer sweep must call nh_socket_sem_deinit once at deadline");
        }
        timer.stop();
    }
    assert_eq!(
        STATE.lock().unwrap().log,
        vec!["timer_create", "timer_start", "timer_stop", "timer_delete"],
        "SweepTimer::stop must stop then delete the timer"
    );
}

fn check_tls_frame_leaves() {
    STATE.lock().unwrap().reset(ExpectedStop::None);
    let mut other: Box<Frame> = Box::new([0u8; FRAME_BYTES]);
    assert!(!tls_frame::matches(other.as_ref()), "tls_frame::matches must reject non-BSS frame");
    // SAFETY: host test verifies fail-closed lend on non-BSS frame.
    assert!(
        !unsafe { tls_frame::lend(other.as_mut()) },
        "tls_frame::lend must return false for non-BSS frame"
    );
    assert!(STATE.lock().unwrap().log.is_empty(), "rejected lend must not invoke nh_tls_*");

    // SAFETY: host test owns the sole logical frame epoch.
    unsafe {
        newt_c3_board::app_frame::with_logical(|logical| {
            assert!(tls_frame::matches(logical), "tls_frame::matches must accept BSS logical frame");

            STATE.lock().unwrap().reset(ExpectedStop::None);
            STATE.lock().unwrap().tls_register_ok = false;
            assert!(!tls_frame::lend(logical), "tls_frame::lend must return false when nh_tls_register fails");
            assert_eq!(
                STATE.lock().unwrap().log,
                vec!["tls_construct", "tls_register"],
                "failed tls_register must skip bind_task_lock and install"
            );

            STATE.lock().unwrap().reset(ExpectedStop::None);
            logical.fill(0xCC);
            // Derive raw frame pointer and offsets before lending; never reborrow `logical` while lent.
            let logical_ptr: *mut Frame = logical;
            let frame_addr = logical_ptr as usize;
            let align_off = logical_ptr.cast::<u8>().align_offset(16);
            let expected_header = frame_addr + align_off;
            let expected_start = expected_header + 64;
            let expected_len = FRAME_BYTES - (align_off + 64);
            assert!(tls_frame::lend(logical_ptr), "tls_frame::lend must succeed when nh_tls_register succeeds");
            let (calloc_fn, free_fn) = {
                let s = STATE.lock().unwrap();
                assert_eq!(
                    s.log,
                    vec!["tls_construct", "tls_register", "tls_bind_task_lock", "tls_install"],
                    "tls_frame::lend must construct, register, bind lock, then install hooks"
                );
                assert_eq!(s.tls_last_header, expected_header, "header must be 16-byte aligned inside frame");
                assert_eq!(s.tls_last_start, expected_start, "heap start must immediately follow header");
                assert_eq!(s.tls_last_length, expected_len, "heap length must match remaining FRAME_BYTES");
                (s.installed_calloc.unwrap(), s.installed_free.unwrap())
            };

            let mut block = [0xAAu8; 32];
            {
                let mut s = STATE.lock().unwrap();
                s.tls_owner_is_current = true;
                s.tls_malloc_ptr = block.as_mut_ptr() as usize;
                s.tls_malloc_len = block.len();
            }
            let got = calloc_fn(3, 8);
            assert_eq!(got, block.as_mut_ptr().cast(), "calloc must return in-frame malloc block on owner task");
            assert_eq!(&block[..24], &[0u8; 24], "calloc must zero exact count * size bytes");
            assert_eq!(&block[24..], &[0xAAu8; 8], "calloc must not overwrite past count * size bytes");
            assert!(STATE.lock().unwrap().tls_default_calloc_calls.is_empty());

            STATE.lock().unwrap().tls_owner_is_current = false;
            assert_eq!(calloc_fn(2, 4) as usize, 0xDEAD_BEE0, "non-owner task must fall back to default calloc");
            STATE.lock().unwrap().tls_owner_is_current = true;
            assert_eq!(calloc_fn(0, 8) as usize, 0xDEAD_BEE0, "zero count must fall back to default calloc");
            assert_eq!(calloc_fn(8, 0) as usize, 0xDEAD_BEE0, "zero size must fall back to default calloc");
            assert_eq!(calloc_fn(usize::MAX, 2) as usize, 0xDEAD_BEE0, "overflow must fall back to default calloc");
            STATE.lock().unwrap().tls_malloc_ptr = 0;
            STATE.lock().unwrap().log.clear();
            assert_eq!(calloc_fn(1, FRAME_BYTES + 1) as usize, 0xDEAD_BEE0);
            assert_eq!(calloc_fn(1, usize::MAX - 14) as usize, 0xDEAD_BEE0);
            assert!(
                !STATE.lock().unwrap().log.iter().any(|e| e.starts_with("tls_malloc:")),
                "requests > FRAME_BYTES must bypass nh_tls_malloc"
            );
            assert_eq!(calloc_fn(4, 4) as usize, 0xDEAD_BEE0, "frame OOM must fall back to default calloc");
            assert_eq!(
                STATE.lock().unwrap().tls_default_calloc_calls,
                vec![(2, 4), (0, 8), (8, 0), (usize::MAX, 2), (1, FRAME_BYTES + 1), (1, usize::MAX - 14), (4, 4)],
                "all fallback paths must forward exact (count, size) to nh_tls_default_calloc"
            );

            free_fn(frame_addr as *mut c_void);
            assert_eq!(STATE.lock().unwrap().tls_last_free, frame_addr, "frame start must route to nh_tls_free");
            free_fn((frame_addr + FRAME_BYTES - 1) as *mut c_void);
            assert_eq!(
                STATE.lock().unwrap().tls_last_free,
                frame_addr + FRAME_BYTES - 1,
                "frame last byte must route to nh_tls_free"
            );
            free_fn(core::ptr::null_mut());
            free_fn((frame_addr - 1) as *mut c_void);
            free_fn((frame_addr + FRAME_BYTES) as *mut c_void);
            assert_eq!(
                STATE.lock().unwrap().tls_default_free_calls,
                vec![0, frame_addr - 1, frame_addr + FRAME_BYTES],
                "null, frame - 1, and frame + FRAME_BYTES must route to nh_tls_default_free"
            );

            let mut lowest = 45_000usize;
            {
                let mut s = STATE.lock().unwrap();
                s.log.clear();
                s.tls_info_allocated = 2;
                s.tls_info_minimum = 31_000;
            }
            assert!(!tls_frame::reclaim(logical_ptr, &mut lowest), "reclaim must return false when blocks remain allocated");
            assert_eq!(lowest, 31_000, "reclaim must update lowest watermark even on failure");
            assert_eq!(STATE.lock().unwrap().log, vec!["tls_info"]);
            assert_eq!(update_https_fakes::probe_frame_byte(), 0xCC, "failed reclaim must not wipe frame");

            {
                let mut s = STATE.lock().unwrap();
                s.log.clear();
                s.tls_info_allocated = 0;
                s.tls_info_minimum = 28_000;
            }
            assert!(tls_frame::reclaim(logical_ptr, &mut lowest), "reclaim must return true when allocated == 0");
            assert_eq!(lowest, 28_000, "reclaim must keep minimum lowest watermark");
            assert!(
                STATE.lock().unwrap().tls_restore_saw_nonzero_frame,
                "reclaim must call nh_tls_restore BEFORE wiping FRAME_BYTES"
            );
            assert_eq!(STATE.lock().unwrap().log, vec!["tls_info", "tls_restore"]);
            assert!(logical.iter().all(|&b| b == 0), "successful reclaim must zero all FRAME_BYTES");
        });
    }
}

fn check_firmware_https_adapter() {
    // SAFETY: host test owns sole logical frame epoch.
    unsafe {
        newt_c3_board::app_frame::with_logical(|logical| {
            STATE.lock().unwrap().reset(ExpectedStop::None);
            {
                let mut s = STATE.lock().unwrap();
                s.scripted_headers = vec![hdr("Date", "Wed, 21 Oct 2015 07:28:00 GMT")];
                s.headers_return = 123;
                s.status_code = 200;
                s.read_chunks = vec![3, 0];
                s.read_fill_byte = 0x77;
                s.complete_ok = true;
                s.tls_info_allocated = 0;
                s.tls_info_minimum = 33_333;
                s.tls_client_holds_allocation = true;
            }
            logical.fill(0xEE);
            let mut clock = FakeClock::new(1000);
            let mut sdk = update_native::Sdk;
            update_https_fw::with_https(logical, &mut sdk, |https, _| {
                assert!(https.with_frame(|f| f.is_some()), "with_frame must lend frame before open");
                let mut buf = [0u8; 8];
                assert_eq!(https.read(&mut buf, &mut clock), -1, "read without client must return -1");
                assert_eq!(clock.calls, 0, "read without client must short-circuit before clock.millis");

                let mut head = HttpHead::default();
                let mut location = [0u8; URL_BYTES];
                assert!(!https.open(c"https://example.test/no-timer", false, &mut head, &mut location, &mut clock));
                assert_eq!(https.sessions(), 1, "first open lends logical frame once");
                assert!(https.with_frame(|f| f.is_none()), "with_frame must return None while frame is lent");
                assert!(!STATE.lock().unwrap().log.contains(&"http_init".to_string()));

                {
                    let mut s = STATE.lock().unwrap();
                    s.log.clear();
                    s.timer_start_ok = false;
                }
                https.limit(25_000, &mut clock);
                assert_eq!(
                    STATE.lock().unwrap().log,
                    vec!["timer_create", "timer_start", "timer_stop", "timer_delete"],
                    "Https::limit must stop and delete timer when start_periodic fails"
                );
                assert!(
                    !https.open(c"https://example.test/start-failed", false, &mut head, &mut location, &mut clock),
                    "open must refuse after failed timer start leaves no live sweep timer"
                );
                assert!(
                    !STATE.lock().unwrap().log.contains(&"http_init".to_string()),
                    "failed timer start must prevent next open from initializing HTTP"
                );
                STATE.lock().unwrap().timer_start_ok = true;

                https.limit(25_000, &mut clock);
                assert!(
                    https.open(c"https://api.github.com/test", true, &mut head, &mut location, &mut clock),
                    "open must succeed with active timer and valid 200 headers"
                );
                assert_eq!(STATE.lock().unwrap().last_timeout, 10_000, "timeout must clamp to 10_000 ms");
                assert_eq!(
                    STATE.lock().unwrap().recorded_headers,
                    vec![
                        ("Accept".to_string(), "application/vnd.github+json".to_string()),
                        ("X-GitHub-Api-Version".to_string(), "2022-11-28".to_string()),
                    ],
                    "api=true must install Accept then X-GitHub-Api-Version"
                );
                assert_eq!(head.status, 200);
                assert_eq!(head.length, 123);
                assert_eq!(https.time().seconds, 1445412480, "first opened response must capture network time");
                assert_eq!(https.time().at_ms, 1000);

                // Exercise real in-frame calloc/free while `with_https` holds `&mut Frame`.
                {
                    let (calloc_fn, free_fn, start_addr) = {
                        let mut s = STATE.lock().unwrap();
                        s.tls_malloc_in_frame = true;
                        (s.installed_calloc.unwrap(), s.installed_free.unwrap(), s.tls_last_start)
                    };
                    let in_frame = calloc_fn(4, 16);
                    assert_eq!(in_frame as usize, start_addr, "in-frame calloc must allocate inside lent frame");
                    let zeroed = core::slice::from_raw_parts(in_frame.cast::<u8>(), 64);
                    assert!(zeroed.iter().all(|&b| b == 0), "in-frame calloc must zero lent frame bytes");
                    free_fn(in_frame);
                    STATE.lock().unwrap().tls_malloc_in_frame = false;
                }

                assert_eq!(https.read(&mut buf, &mut clock), 3);
                assert_eq!(&buf[..3], &[0x77; 3]);
                assert_eq!(https.read(&mut buf, &mut clock), 0, "read 0 with complete=true must return 0");

                STATE.lock().unwrap().read_chunks = vec![0];
                STATE.lock().unwrap().complete_ok = false;
                assert_eq!(https.read(&mut buf, &mut clock), -1, "read 0 with complete=false must return -1");

                {
                    let mut s = STATE.lock().unwrap();
                    s.recorded_headers.clear();
                    s.header_results = vec![false];
                }
                assert!(!https.open(c"https://api.github.com/fail", true, &mut head, &mut location, &mut clock));
                assert_eq!(
                    STATE.lock().unwrap().recorded_headers,
                    vec![("Accept".to_string(), "application/vnd.github+json".to_string())],
                    "failed Accept header must short-circuit before X-GitHub-Api-Version"
                );

                STATE.lock().unwrap().log.clear();
                https.end_sessions();
                assert!(!https.kept(), "clean reclaim must leave kept == false");
                assert_eq!(https.frame_lowest(), 33_333);
                assert_eq!(
                    STATE.lock().unwrap().log,
                    vec![
                        "http_close",
                        "http_cleanup",
                        "tls_info",
                        "tls_restore",
                        "timer_stop",
                        "timer_delete",
                    ],
                    "end_sessions must run http_close -> http_cleanup -> tls_info -> tls_restore -> timer_stop -> timer_delete"
                );
                assert!(
                    STATE.lock().unwrap().tls_restore_saw_nonzero_frame,
                    "end_sessions must restore allocator before zero-wiping frame"
                );
                assert!(https.with_frame(|f| f.is_some()), "with_frame must return Some after clean reclaim");
                https.with_frame(|f| {
                    assert!(
                        f.unwrap().iter().all(|&b| b == 0),
                        "end_sessions must zero-wipe frame before returning it to with_frame"
                    );
                });
            });

            // Scope exit with an active client and lent frame must close, reclaim, wipe, and stop timer on Drop.
            STATE.lock().unwrap().reset(ExpectedStop::None);
            {
                let mut s = STATE.lock().unwrap();
                s.status_code = 200;
                s.tls_info_allocated = 0;
                s.tls_info_minimum = 29_000;
                s.tls_client_holds_allocation = true;
            }
            logical.fill(0xDD);
            let mut sdk = update_native::Sdk;
            update_https_fw::with_https(logical, &mut sdk, |https, _| {
                https.limit(5000, &mut clock);
                let mut head = HttpHead::default();
                let mut location = [0u8; URL_BYTES];
                assert!(https.open(c"https://example.test/drop-clean", false, &mut head, &mut location, &mut clock));
                STATE.lock().unwrap().log.clear();
            });
            assert_eq!(
                STATE.lock().unwrap().log,
                vec!["http_close", "http_cleanup", "tls_info", "tls_restore", "timer_stop", "timer_delete"],
                "Https::drop must close/cleanup client, reclaim/restore frame, and stop/delete timer"
            );
            assert!(
                STATE.lock().unwrap().tls_restore_saw_nonzero_frame,
                "Https::drop reclaim must restore allocator before zero-wiping frame"
            );
            assert!(logical.iter().all(|&b| b == 0), "Https::drop reclaim must zero-wipe frame");
        });
    }
}

fn run_stop_detach_failure() {
    // SAFETY: host test owns sole logical frame epoch.
    unsafe {
        newt_c3_board::app_frame::with_logical(|logical| {
            STATE.lock().unwrap().reset(ExpectedStop::DetachFailure);
            STATE.lock().unwrap().set_context_detach_ok = false;
            let mut clock = FakeClock::new(1000);
            let mut sdk = update_native::Sdk;
            update_https_fw::with_https(logical, &mut sdk, |https, _| {
                https.limit(5000, &mut clock);
                let mut head = HttpHead::default();
                let mut location = [0u8; URL_BYTES];
                let _ = https.open(c"https://example.test/detach", false, &mut head, &mut location, &mut clock);
            });
        });
    }
    panic!("fetch_headers must call app_power::stop when detach fails");
}

fn run_stop_frame_mismatch() {
    STATE.lock().unwrap().reset(ExpectedStop::FrameMismatch);
    let mut wrong_frame: Box<Frame> = Box::new([0u8; FRAME_BYTES]);
    let mut clock = FakeClock::new(1000);
    let mut sdk = update_native::Sdk;
    update_https_fw::with_https(&mut wrong_frame, &mut sdk, |https, _| {
        https.limit(5000, &mut clock);
        let mut head = HttpHead::default();
        let mut location = [0u8; URL_BYTES];
        let _ = https.open(c"https://example.test/mismatch", false, &mut head, &mut location, &mut clock);
    });
    panic!("Https::open must call app_power::stop when frame is not BSS logical frame");
}

fn run_stop_drop_kept() {
    // SAFETY: host test owns sole logical frame epoch.
    unsafe {
        newt_c3_board::app_frame::with_logical(|logical| {
            STATE.lock().unwrap().reset(ExpectedStop::DropKept);
            {
                let mut s = STATE.lock().unwrap();
                s.status_code = 200;
                s.tls_info_allocated = 1;
                s.tls_info_minimum = 12_345;
            }
            let mut clock = FakeClock::new(1000);
            let mut sdk = update_native::Sdk;
            update_https_fw::with_https(logical, &mut sdk, |https, _| {
                https.limit(5000, &mut clock);
                let mut head = HttpHead::default();
                let mut location = [0u8; URL_BYTES];
                assert!(https.open(c"https://example.test/kept", false, &mut head, &mut location, &mut clock));
                https.close();
                assert!(https.kept(), "allocated > 0 on reclaim must latch kept = true");
                assert!(https.with_frame(|f| f.is_none()), "with_frame must remain None while kept");
                assert!(
                    !https.open(c"https://example.test/after-kept", false, &mut head, &mut location, &mut clock),
                    "open must refuse once frame is kept"
                );
                STATE.lock().unwrap().log.clear();
            });
        });
    }
    panic!("Https::drop must call app_power::stop when frame remains kept");
}

fn run_stop_drop_active_kept() {
    // SAFETY: host test owns sole logical frame epoch.
    unsafe {
        newt_c3_board::app_frame::with_logical(|logical| {
            STATE.lock().unwrap().reset(ExpectedStop::DropActiveKept);
            {
                let mut s = STATE.lock().unwrap();
                s.status_code = 200;
                s.tls_info_allocated = 1;
                s.tls_info_minimum = 12_345;
                s.tls_client_holds_allocation = true;
            }
            let mut clock = FakeClock::new(1000);
            let mut sdk = update_native::Sdk;
            update_https_fw::with_https(logical, &mut sdk, |https, _| {
                https.limit(5000, &mut clock);
                let mut head = HttpHead::default();
                let mut location = [0u8; URL_BYTES];
                assert!(https.open(c"https://example.test/drop-active-kept", false, &mut head, &mut location, &mut clock));
                // Do not call close() or end_sessions(); Drop itself must close, attempt reclaim, stop timer, and halt.
                STATE.lock().unwrap().log.clear();
            });
        });
    }
    panic!("Https::drop must close client, attempt reclaim, and halt when active frame remains kept");
}

fn main() {
    let case = std::env::args().nth(1).expect("usage: update_https_leaves <case>");
    match case.as_str() {
        "leaves" => {
            check_http_client_and_headers();
            check_sweep_timer();
            check_tls_frame_leaves();
            check_firmware_https_adapter();
            println!("PASS update_https (leaves): HttpClient, headers, SweepTimer, tls_frame, and Https adapter");
        }
        "stop-detach-failure" => run_stop_detach_failure(),
        "stop-frame-mismatch" => run_stop_frame_mismatch(),
        "stop-drop-kept" => run_stop_drop_kept(),
        "stop-drop-active-kept" => run_stop_drop_active_kept(),
        other => panic!("unknown case {other}"),
    }
}
