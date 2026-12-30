// SPDX-License-Identifier: MIT
//! Exercises the moved Salamander Wi-Fi station/join/crypto leaves
//! (`newt_c3_board::wifi_station::*`) and the real `rust/firmware/update_native.rs`
//! trait adapter (`Sdk`, `Gcm`, `JoinScope`, `Drop`, fail-closed `stop()`)
//! over scripted C-ABI fakes.
//! Usage: wifi_station_leaves <leaves|stop-invalid-password-size|stop-unterminated-ssid|
//!                             stop-drop-failed-unregister-ip|stop-drop-failed-unregister-wifi|
//!                             stop-drop-failed-delete-loop-and-unregister>.
use core::ffi::c_void;
use std::sync::Mutex;

use newt_c3_board::{Board, wifi_station};
use newt_core::wifi_network_store::workflow::Cipher;

#[allow(dead_code)]
#[path = "../../firmware/update_native.rs"]
pub mod update_native;

include!("wifi_station_fixture.rs");

mod wifi_scan;

use update_native::Sdk;
use update_radio::{JoinPorts, Ports};
use update_runtime::{EntropyPorts, FlashFence};

const _: () = {
    assert!(core::mem::size_of::<Sdk>() == 0);
    assert!(core::mem::size_of::<update_native::Gcm>() == 0);
    assert!(core::mem::size_of::<wifi_station::JoinToken<'_>>() == core::mem::size_of::<usize>());
};

unsafe extern "C" {
    fn checkpoint_cold_reset();
    fn fixture_clock_set(ms: u32);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExpectedStop {
    None,
    InvalidPasswordSize,
    UnterminatedSsid,
    DropFailedUnregisterIp,
    DropFailedUnregisterWifi,
    DropFailedDeleteLoopAndUnregister,
}

#[derive(Default)]
struct StatusCodes {
    create_loop: i32,
    delete_loop: i32,
    init_no_nvs: i32,
    storage_ram: i32,
    mode_station: i32,
    start: i32,
    scan: i32,
    scan_status: i32,
    scan_stop: i32,
    scan_unobserve: i32,
    scan_count: i32,
    scan_record: i32,
    clear_ap_list: i32,
    stop: i32,
    deinit: i32,
    clear_config: i32,
    sha256: i32,
    gcm_seal: i32,
    gcm_open: i32,
    netif_init: i32,
    register_wifi: i32,
    register_ip: i32,
    set_config: i32,
    connect: i32,
    disconnect: i32,
    unregister_ip: i32,
    unregister_wifi: i32,
}

struct FakeState {
    log: Vec<String>,
    expected_stop: ExpectedStop,
    rc: StatusCodes,
    fenced_raw: u8,
    refusals: [u8; 2],
    scan_count_value: u16,
    scan_record_name: [u8; 33],
    scan_record_rssi: i32,
    scan_record_open: u8,
    scan_record_mutate_open_on_err: bool,
    radio_draw_bytes: [u8; 32],
    random_word_value: u32,
    sha256_last_input: Vec<u8>,
    sha256_out: [u8; 32],
    gcm_last_key: [u8; 32],
    gcm_last_nonce: [u8; 12],
    gcm_last_header: [u8; 12],
    gcm_last_tag_in: [u8; 16],
    join_station_raw: u8,
    addressed_raw: u8,
    reason_value: u16,
    connected_raw: u8,
    active_join_scope: usize,
    prepared_name: [u8; 33],
    prepared_password: [u8; 64],
    prepared_size: usize,
    prepare_calls: usize,
}

impl FakeState {
    const fn new() -> Self {
        Self {
            log: Vec::new(),
            expected_stop: ExpectedStop::None,
            rc: StatusCodes {
                create_loop: 0, delete_loop: 0, init_no_nvs: 0, storage_ram: 0,
                mode_station: 0, start: 0, scan: 0, scan_count: 0, scan_record: 0,
                scan_status: 0, scan_stop: 0, scan_unobserve: 0,
                clear_ap_list: 0, stop: 0, deinit: 0, clear_config: 0, sha256: 0,
                gcm_seal: 0, gcm_open: 0, netif_init: 0, register_wifi: 0,
                register_ip: 0, set_config: 0, connect: 0, disconnect: 0,
                unregister_ip: 0, unregister_wifi: 0,
            },
            fenced_raw: 0,
            refusals: [0; 2],
            scan_count_value: 0,
            scan_record_name: [0; 33],
            scan_record_rssi: 0,
            scan_record_open: 0,
            scan_record_mutate_open_on_err: false,
            radio_draw_bytes: [0; 32],
            random_word_value: 0,
            sha256_last_input: Vec::new(),
            sha256_out: [0; 32],
            gcm_last_key: [0; 32],
            gcm_last_nonce: [0; 12],
            gcm_last_header: [0; 12],
            gcm_last_tag_in: [0; 16],
            join_station_raw: 1,
            addressed_raw: 0,
            reason_value: 0,
            connected_raw: 0,
            active_join_scope: 0,
            prepared_name: [0; 33],
            prepared_password: [0; 64],
            prepared_size: 0,
            prepare_calls: 0,
        }
    }
}

static STATE: Mutex<FakeState> = Mutex::new(FakeState::new());

fn reset_state(expected_stop: ExpectedStop) {
    let mut s = STATE.lock().unwrap();
    *s = FakeState::new();
    s.expected_stop = expected_stop;
}

pub(crate) fn stop() -> ! {
    let (expected, log, prepare_calls) = {
        let mut s = STATE.lock().unwrap();
        s.log.push("stop".to_string());
        (s.expected_stop, s.log.clone(), s.prepare_calls)
    };
    match expected {
        ExpectedStop::None => panic!("unexpected crate::stop() during normal execution; log={log:?}"),
        ExpectedStop::InvalidPasswordSize => {
            assert_eq!(prepare_calls, 0, "oversized password must stop before newt_wifi_join_prepare");
            assert_eq!(log, vec!["with_join:enter", "stop"]);
        }
        ExpectedStop::UnterminatedSsid => {
            assert_eq!(prepare_calls, 0, "unterminated SSID must stop before newt_wifi_join_prepare");
            assert_eq!(log, vec!["with_join:enter", "stop"]);
        }
        ExpectedStop::DropFailedUnregisterIp => assert_eq!(
            log,
            vec!["with_join:enter", "join_register_wifi", "join_register_ip", "join_prepare",
                 "join_wipe_config", "join_destroy_station", "join_unregister_ip",
                 "join_unregister_wifi", "stop"],
            "Drop must wipe config, destroy station, attempt IP then Wi-Fi unregister, and stop when IP unregister fails"
        ),
        ExpectedStop::DropFailedUnregisterWifi => assert_eq!(
            log,
            vec!["with_join:enter", "join_register_wifi", "join_register_ip",
                 "join_wipe_config", "join_destroy_station", "join_unregister_ip",
                 "join_unregister_wifi", "stop"],
            "Drop must wipe config, destroy station, unregister IP, attempt Wi-Fi unregister, and stop when Wi-Fi unregister fails"
        ),
        ExpectedStop::DropFailedDeleteLoopAndUnregister => assert_eq!(
            log,
            vec!["with_join:enter", "join_register_wifi", "delete_loop",
                 "join_wipe_config", "join_destroy_station", "join_unregister_wifi", "stop"],
            "failed delete_default_event_loop must preserve registered bits so Drop unregisters and stops"
        ),
    }
    std::process::exit(0);
}

fn assert_scope(scope: *mut c_void, label: &str) {
    let expected = STATE.lock().unwrap().active_join_scope;
    assert_ne!(expected, 0, "{label} called outside newt_wifi_with_join");
    assert_eq!(scope as usize, expected, "{label} must receive the exact active JoinState pointer");
}

macro_rules! fake_void {
    ($($fn_name:ident => $tag:literal),* $(,)?) => { $(
        #[unsafe(no_mangle)]
        unsafe extern "C" fn $fn_name() { STATE.lock().unwrap().log.push($tag.to_string()); }
    )* };
}
macro_rules! fake_rc {
    ($($fn_name:ident => $field:ident, $tag:literal),* $(,)?) => { $(
        #[unsafe(no_mangle)]
        unsafe extern "C" fn $fn_name() -> i32 {
            let mut s = STATE.lock().unwrap();
            s.log.push($tag.to_string());
            s.rc.$field
        }
    )* };
}
macro_rules! fake_scope_rc {
    ($($fn_name:ident => $field:ident, $tag:literal),* $(,)?) => { $(
        #[unsafe(no_mangle)]
        unsafe extern "C" fn $fn_name(scope: *mut c_void) -> i32 {
            assert_scope(scope, stringify!($fn_name));
            let mut s = STATE.lock().unwrap();
            s.log.push($tag.to_string());
            s.rc.$field
        }
    )* };
}

fake_void!(
    newt_wifi_silence_log => "silence_log",
    newt_wifi_usb_bbpll => "usb_bbpll",
);
fake_rc!(
    newt_wifi_create_loop => create_loop, "create_loop",
    newt_wifi_delete_loop => delete_loop, "delete_loop",
    newt_wifi_init_no_nvs => init_no_nvs, "init_no_nvs",
    newt_wifi_storage_ram => storage_ram, "storage_ram",
    newt_wifi_mode_station => mode_station, "mode_station",
    newt_wifi_start => start, "start",
    newt_wifi_scan => scan, "scan",
    newt_wifi_scan_observe => scan, "observe",
    newt_wifi_scan_begin => scan, "begin",
    newt_wifi_scan_status => scan_status, "scan_status",
    newt_wifi_scan_stop => scan_stop, "scan_stop",
    newt_wifi_scan_unobserve => scan_unobserve, "unobserve",
    newt_wifi_clear_ap_list => clear_ap_list, "clear_ap_list",
    newt_wifi_stop => stop, "stop_station",
    newt_wifi_deinit => deinit, "deinit",
    newt_wifi_clear_config => clear_config, "clear_config",
    newt_wifi_netif_init => netif_init, "netif_init",
    newt_wifi_connect => connect, "connect",
    newt_wifi_disconnect => disconnect, "disconnect",
    newt_wifi_join_unregister_ip => unregister_ip, "join_unregister_ip",
    newt_wifi_join_unregister_wifi => unregister_wifi, "join_unregister_wifi",
);
fake_scope_rc!(
    newt_wifi_join_register_wifi => register_wifi, "join_register_wifi",
    newt_wifi_join_register_ip => register_ip, "join_register_ip",
    newt_wifi_join_set_config => set_config, "join_set_config",
);

#[unsafe(no_mangle)]
unsafe extern "C" fn newt_wifi_fence(raised: u8) {
    let mut s = STATE.lock().unwrap();
    s.fenced_raw = raised;
    s.log.push(format!("fence:{raised}"));
}

#[unsafe(no_mangle)]
unsafe extern "C" fn newt_wifi_fenced() -> u8 {
    let mut s = STATE.lock().unwrap();
    s.log.push("fenced".to_string());
    s.fenced_raw
}

#[unsafe(no_mangle)]
unsafe extern "C" fn newt_wifi_refusals(out: *mut u8) {
    assert!(!out.is_null());
    let mut s = STATE.lock().unwrap();
    s.log.push("refusals".to_string());
    // SAFETY: caller supplies an exclusive 2-byte buffer.
    unsafe {
        *out.add(0) = s.refusals[0];
        *out.add(1) = s.refusals[1];
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn newt_wifi_scan_count(count: *mut u16) -> i32 {
    assert!(!count.is_null());
    let mut s = STATE.lock().unwrap();
    s.log.push("scan_count".to_string());
    if s.rc.scan_count == 0 {
        // SAFETY: exclusive `&mut u16` out-parameter.
        unsafe { *count = s.scan_count_value; }
    }
    s.rc.scan_count
}

#[unsafe(no_mangle)]
unsafe extern "C" fn newt_wifi_scan_record(name: *mut u8, rssi: *mut i32, open: *mut u8) -> i32 {
    assert!(!name.is_null() && !rssi.is_null() && !open.is_null());
    let mut s = STATE.lock().unwrap();
    s.log.push("scan_record".to_string());
    if s.rc.scan_record == 0 {
        // SAFETY: exact exclusive 33-byte name, i32 rssi, and u8 open outputs.
        unsafe {
            core::ptr::copy_nonoverlapping(s.scan_record_name.as_ptr(), name, 33);
            *rssi = s.scan_record_rssi;
            *open = s.scan_record_open;
        }
    } else if s.scan_record_mutate_open_on_err {
        // SAFETY: `open` points to the caller's stack `raw_open`.
        unsafe { *open = (*open == 0) as u8; }
    }
    s.rc.scan_record
}

#[unsafe(no_mangle)]
unsafe extern "C" fn newt_wifi_radio_draw(fresh: *mut u8) {
    assert!(!fresh.is_null());
    let mut s = STATE.lock().unwrap();
    s.log.push("radio_draw".to_string());
    // SAFETY: exact exclusive 32-byte output buffer.
    unsafe { core::ptr::copy_nonoverlapping(s.radio_draw_bytes.as_ptr(), fresh, 32); }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn newt_wifi_random_word() -> u32 {
    let mut s = STATE.lock().unwrap();
    s.log.push("random_word".to_string());
    s.random_word_value
}

#[unsafe(no_mangle)]
unsafe extern "C" fn newt_wifi_sha256(input: *const u8, bytes: usize, output: *mut u8) -> i32 {
    assert!(!output.is_null() && (bytes == 0 || !input.is_null()));
    let mut s = STATE.lock().unwrap();
    s.log.push(format!("sha256:{bytes}"));
    // SAFETY: caller supplies a readable `bytes`-length slice and 32-byte output.
    let slice = if bytes == 0 { &[][..] } else { unsafe { core::slice::from_raw_parts(input, bytes) } };
    s.sha256_last_input = slice.to_vec();
    if s.rc.sha256 == 0 {
        // SAFETY: exact exclusive 32-byte digest output.
        unsafe { core::ptr::copy_nonoverlapping(s.sha256_out.as_ptr(), output, 32); }
    }
    s.rc.sha256
}

fn expected_fake_gcm_tag(key: &[u8; 32], nonce: &[u8; 12], header: &[u8; 12]) -> [u8; 16] {
    let mut tag = [0u8; 16];
    for (idx, dst) in tag.iter_mut().enumerate() {
        *dst = (header[idx % 12] ^ nonce[idx % 12] ^ key[idx]).wrapping_add(idx as u8);
    }
    tag
}

#[unsafe(no_mangle)]
unsafe extern "C" fn newt_wifi_gcm_seal(
    key: *const u8, nonce: *const u8, header: *const u8,
    plain: *const u8, cipher: *mut u8, tag: *mut u8,
) -> i32 {
    assert!(!key.is_null() && !nonce.is_null() && !header.is_null()
        && !plain.is_null() && !cipher.is_null() && !tag.is_null());
    let mut s = STATE.lock().unwrap();
    s.log.push("gcm_seal".to_string());
    // SAFETY: fixed reviewed GCM extents are disjoint typed loans.
    unsafe {
        s.gcm_last_key.copy_from_slice(core::slice::from_raw_parts(key, 32));
        s.gcm_last_nonce.copy_from_slice(core::slice::from_raw_parts(nonce, 12));
        s.gcm_last_header.copy_from_slice(core::slice::from_raw_parts(header, 12));
        let src = core::slice::from_raw_parts(plain, 98);
        if s.rc.gcm_seal == 0 {
            let out_c = core::slice::from_raw_parts_mut(cipher, 98);
            for (idx, dst) in out_c.iter_mut().enumerate() {
                *dst = src[idx] ^ s.gcm_last_key[idx % 32] ^ s.gcm_last_nonce[idx % 12];
            }
            let out_t = core::slice::from_raw_parts_mut(tag, 16);
            out_t.copy_from_slice(&expected_fake_gcm_tag(&s.gcm_last_key, &s.gcm_last_nonce, &s.gcm_last_header));
        }
    }
    s.rc.gcm_seal
}

#[unsafe(no_mangle)]
unsafe extern "C" fn newt_wifi_gcm_open(
    key: *const u8, nonce: *const u8, header: *const u8,
    cipher: *const u8, tag: *const u8, plain: *mut u8,
) -> i32 {
    assert!(!key.is_null() && !nonce.is_null() && !header.is_null()
        && !cipher.is_null() && !tag.is_null() && !plain.is_null());
    let mut s = STATE.lock().unwrap();
    s.log.push("gcm_open".to_string());
    // SAFETY: fixed reviewed GCM extents are disjoint typed loans.
    unsafe {
        s.gcm_last_key.copy_from_slice(core::slice::from_raw_parts(key, 32));
        s.gcm_last_nonce.copy_from_slice(core::slice::from_raw_parts(nonce, 12));
        s.gcm_last_header.copy_from_slice(core::slice::from_raw_parts(header, 12));
        s.gcm_last_tag_in.copy_from_slice(core::slice::from_raw_parts(tag, 16));
        if s.rc.gcm_open != 0 {
            return s.rc.gcm_open;
        }
        let expected = expected_fake_gcm_tag(&s.gcm_last_key, &s.gcm_last_nonce, &s.gcm_last_header);
        if s.gcm_last_tag_in != expected {
            return -0x0012;
        }
        let src = core::slice::from_raw_parts(cipher, 98);
        let out_p = core::slice::from_raw_parts_mut(plain, 98);
        for (idx, dst) in out_p.iter_mut().enumerate() {
            *dst = src[idx] ^ s.gcm_last_key[idx % 32] ^ s.gcm_last_nonce[idx % 12];
        }
    }
    0
}

#[unsafe(no_mangle)]
unsafe extern "C" fn newt_wifi_with_join(
    context: *mut c_void,
    callback: unsafe extern "C" fn(*mut c_void, *mut c_void),
) {
    assert!(!context.is_null());
    let mut stack_join_state = [0u64; 4];
    let scope_ptr = stack_join_state.as_mut_ptr().cast::<c_void>();
    {
        let mut s = STATE.lock().unwrap();
        assert_eq!(s.active_join_scope, 0, "nested newt_wifi_with_join unexpected");
        s.active_join_scope = scope_ptr as usize;
        s.log.push("with_join:enter".to_string());
    }
    // SAFETY: invokes the provided trampoline once with its context and live stack JoinState.
    unsafe { callback(context, scope_ptr); }
    {
        let mut s = STATE.lock().unwrap();
        assert_eq!(s.active_join_scope, scope_ptr as usize);
        s.active_join_scope = 0;
        s.log.push("with_join:exit".to_string());
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn newt_wifi_join_station(scope: *mut c_void) -> u8 {
    assert_scope(scope, "newt_wifi_join_station");
    let mut s = STATE.lock().unwrap();
    s.log.push("join_station".to_string());
    s.join_station_raw
}

#[unsafe(no_mangle)]
unsafe extern "C" fn newt_wifi_join_prepare(
    scope: *mut c_void, name: *const u8, password: *const u8, size: usize,
) {
    assert_scope(scope, "newt_wifi_join_prepare");
    assert!(!name.is_null() && !password.is_null());
    assert!(size <= 64, "newt_wifi_join_prepare must never be called with size > 64");
    // SAFETY: validated 33-byte NUL-terminated SSID and `size <= 64` password prefix.
    let name_bytes = unsafe { core::slice::from_raw_parts(name, 33) };
    let ssid_len = name_bytes.iter().position(|&b| b == 0)
        .expect("newt_wifi_join_prepare must never be called with unterminated SSID");
    let pass_bytes = unsafe { core::slice::from_raw_parts(password, size) };
    let mut s = STATE.lock().unwrap();
    s.log.push("join_prepare".to_string());
    s.prepare_calls += 1;
    s.prepared_name = [0; 33];
    s.prepared_name[..ssid_len].copy_from_slice(&name_bytes[..ssid_len]);
    s.prepared_password = [0; 64];
    s.prepared_password[..size].copy_from_slice(pass_bytes);
    s.prepared_size = size;
}

#[unsafe(no_mangle)]
unsafe extern "C" fn newt_wifi_join_wipe_config(scope: *mut c_void) {
    assert_scope(scope, "newt_wifi_join_wipe_config");
    let mut s = STATE.lock().unwrap();
    s.log.push("join_wipe_config".to_string());
    s.prepared_name = [0; 33];
    s.prepared_password = [0; 64];
    s.prepared_size = 0;
}

#[unsafe(no_mangle)]
unsafe extern "C" fn newt_wifi_join_addressed(scope: *mut c_void) -> u8 {
    assert_scope(scope, "newt_wifi_join_addressed");
    let mut s = STATE.lock().unwrap();
    s.log.push("join_addressed".to_string());
    s.addressed_raw
}

#[unsafe(no_mangle)]
unsafe extern "C" fn newt_wifi_join_reason(scope: *mut c_void) -> u16 {
    assert_scope(scope, "newt_wifi_join_reason");
    let mut s = STATE.lock().unwrap();
    s.log.push("join_reason".to_string());
    s.reason_value
}

#[unsafe(no_mangle)]
unsafe extern "C" fn newt_wifi_join_connected(scope: *mut c_void) -> u8 {
    assert_scope(scope, "newt_wifi_join_connected");
    let mut s = STATE.lock().unwrap();
    s.log.push("join_connected".to_string());
    s.connected_raw
}

#[unsafe(no_mangle)]
unsafe extern "C" fn newt_wifi_join_destroy_station(scope: *mut c_void) {
    assert_scope(scope, "newt_wifi_join_destroy_station");
    STATE.lock().unwrap().log.push("join_destroy_station".to_string());
}

fn with_board<R>(work: impl FnOnce(&Board<'_>) -> R) -> R {
    let mut tokens = [0u8; 2];
    let [display, input] = &mut tokens;
    // SAFETY: host board fake owns these distinct non-null tokens after cold reset.
    let (board, _pending, _probe) = unsafe {
        checkpoint_cold_reset();
        Board::acquire_x3_optional_sd_deferred_input(
            (display as *mut u8).cast(),
            (input as *mut u8).cast(),
        )
        .expect("board fake acquisition must succeed")
    };
    work(&board)
}

fn make_ssid(text: &[u8]) -> [u8; 33] {
    let mut name = [0u8; 33];
    name[..text.len()].copy_from_slice(text);
    name
}

fn test_board_station_and_crypto_leaves() {
    reset_state(ExpectedStop::None);

    // SAFETY: host test owns the sole fake update-boot SDK lease.
    unsafe {
        wifi_station::fence(true);
        assert!(
            wifi_station::fenced(),
            "newt_c3_board::wifi_station::fence(true) must raise fence and fenced must report true"
        );
        wifi_station::fence(false);
        assert!(
            !wifi_station::fenced(),
            "newt_c3_board::wifi_station::fence(false) must lower fence and fenced must report false"
        );
        STATE.lock().unwrap().fenced_raw = 0x7f;
        assert!(wifi_station::fenced(), "fenced must treat any non-zero byte as true");
        STATE.lock().unwrap().refusals = [7, 255];
        assert_eq!(
            wifi_station::refusals(),
            (7, 255),
            "newt_c3_board::wifi_station::refusals must map [opens, writes] in order"
        );

        {
            let mut s = STATE.lock().unwrap();
            s.rc.create_loop = -11; s.rc.init_no_nvs = -12; s.rc.storage_ram = -13;
            s.rc.mode_station = -14; s.rc.start = -15; s.rc.scan = -16;
            s.rc.clear_ap_list = -17; s.rc.stop = -18; s.rc.deinit = -19;
            s.rc.clear_config = -20; s.rc.delete_loop = -21; s.rc.netif_init = -22;
            s.rc.connect = -23; s.rc.disconnect = -24;
            s.rc.unregister_ip = -25; s.rc.unregister_wifi = -26;
        }
        wifi_station::silence_log();
        assert_eq!(wifi_station::create_loop(), -11);
        assert_eq!(wifi_station::init_no_nvs(), -12);
        wifi_station::usb_bbpll();
        assert_eq!(wifi_station::storage_ram(), -13);
        assert_eq!(wifi_station::mode_station(), -14);
        assert_eq!(wifi_station::start(), -15);
        assert_eq!(wifi_station::scan(), -16);
        assert_eq!(wifi_station::clear_ap_list(), -17);
        assert_eq!(wifi_station::stop(), -18);
        assert_eq!(wifi_station::deinit(), -19);
        assert_eq!(wifi_station::clear_config(), -20);
        assert_eq!(wifi_station::delete_loop(), -21);
        assert_eq!(wifi_station::netif_init(), -22);
        assert_eq!(wifi_station::connect(), -23);
        assert_eq!(wifi_station::disconnect(), -24);
        assert_eq!(wifi_station::unregister_ip(), -25);
        assert_eq!(wifi_station::unregister_wifi(), -26);

        {
            let mut s = STATE.lock().unwrap();
            s.scan_count_value = 42;
            s.scan_record_name = make_ssid(b"LanternAP");
            s.scan_record_rssi = -61;
            s.scan_record_open = 2;
        }
        let mut count = 0u16;
        assert_eq!(wifi_station::scan_count(&mut count), 0);
        assert_eq!(count, 42);

        let (mut name, mut rssi, mut open) = ([0u8; 33], 0i32, false);
        assert_eq!(wifi_station::scan_record(&mut name, &mut rssi, &mut open), 0);
        assert_eq!((name, rssi, open), (make_ssid(b"LanternAP"), -61, true));

        {
            let mut s = STATE.lock().unwrap();
            s.rc.scan_record = -0x3002;
            s.scan_record_mutate_open_on_err = true;
        }
        open = true;
        assert_eq!(wifi_station::scan_record(&mut name, &mut rssi, &mut open), -0x3002);
        assert!(open, "scan_record must preserve caller's open flag unchanged when native returns non-zero");

        {
            let mut s = STATE.lock().unwrap();
            s.radio_draw_bytes = [0xA5; 32];
            s.random_word_value = 0xDEAD_BEEF;
            s.sha256_out = [0x3C; 32];
        }
        let mut fresh = [0u8; 32];
        wifi_station::radio_draw(&mut fresh);
        assert_eq!(fresh, [0xA5; 32]);
        assert_eq!(wifi_station::random_word(), 0xDEAD_BEEF);

        let mut digest = [0u8; 32];
        assert!(wifi_station::sha256(b"newt-entropy", &mut digest));
        assert_eq!(digest, [0x3C; 32]);
        assert_eq!(STATE.lock().unwrap().sha256_last_input, b"newt-entropy");
        STATE.lock().unwrap().rc.sha256 = -1;
        assert!(
            !wifi_station::sha256(b"fail", &mut digest),
            "newt_c3_board::wifi_station::sha256 must return false on non-zero status"
        );

        let (key, nonce, header, plain) = ([0x11u8; 32], [0x22u8; 12], [0x33u8; 12], [0x44u8; 98]);
        let (mut cipher, mut tag, mut opened) = ([0u8; 98], [0u8; 16], [0u8; 98]);
        assert!(wifi_station::gcm_seal(&key, &nonce, &header, &plain, &mut cipher, &mut tag));
        {
            let s = STATE.lock().unwrap();
            assert_eq!((s.gcm_last_key, s.gcm_last_nonce, s.gcm_last_header), (key, nonce, header));
        }
        assert_eq!(tag, expected_fake_gcm_tag(&key, &nonce, &header));
        assert!(wifi_station::gcm_open(&key, &nonce, &header, &cipher, &tag, &mut opened));
        assert_eq!(opened, plain);
        {
            let s = STATE.lock().unwrap();
            assert_eq!((s.gcm_last_key, s.gcm_last_nonce, s.gcm_last_header, s.gcm_last_tag_in),
                       (key, nonce, header, tag));
        }

        STATE.lock().unwrap().rc.gcm_seal = -0x0012;
        assert!(
            !wifi_station::gcm_seal(&key, &nonce, &header, &plain, &mut cipher, &mut tag),
            "newt_c3_board::wifi_station::gcm_seal must return false on non-zero status"
        );
        STATE.lock().unwrap().rc.gcm_open = -0x0012;
        assert!(
            !wifi_station::gcm_open(&key, &nonce, &header, &cipher, &tag, &mut opened),
            "newt_c3_board::wifi_station::gcm_open must return false on non-zero status"
        );
        STATE.lock().unwrap().rc.gcm_open = 0;
        assert!(
            !wifi_station::gcm_open(&key, &nonce, &[0x99u8; 12], &cipher, &tag, &mut opened),
            "newt_c3_board::wifi_station::gcm_open must reject tampered header/tag"
        );
    }
}

fn test_board_join_token_bounds_and_trampoline() {
    reset_state(ExpectedStop::None);
    // SAFETY: host test owns the sole fake update-boot SDK lease and cleans up before return.
    let result = unsafe {
        wifi_station::with_join(|mut token| {
            let (unterminated, valid_name, pass) = ([b'x'; 33], make_ssid(b"HomeNet"), [b'p'; 64]);
            assert!(!token.prepare_config(&valid_name, &pass, 65));
            assert!(!token.prepare_config(&unterminated, &pass, 8));
            assert_eq!(STATE.lock().unwrap().prepare_calls, 0);

            let mut short_pass = [0xAAu8; 64];
            short_pass[..11].copy_from_slice(b"short-pw-11");
            assert!(token.prepare_config(&valid_name, &short_pass, 11));
            {
                let s = STATE.lock().unwrap();
                let mut expected_pass = [0u8; 64];
                expected_pass[..11].copy_from_slice(b"short-pw-11");
                assert_eq!((s.prepare_calls, s.prepared_size, s.prepared_name, s.prepared_password),
                           (1, 11, valid_name, expected_pass));
            }

            let mut max_ssid = [b'z'; 33];
            max_ssid[32] = 0;
            assert!(token.prepare_config(&max_ssid, &pass, 64));
            {
                let s = STATE.lock().unwrap();
                assert_eq!((s.prepare_calls, s.prepared_size, s.prepared_name, s.prepared_password),
                           (2, 64, max_ssid, pass));
            }

            {
                let mut s = STATE.lock().unwrap();
                s.join_station_raw = 0x55;
                s.addressed_raw = 2;
                s.reason_value = 201;
                s.connected_raw = 3;
            }
            assert!(token.create_station());
            assert_eq!(token.register_wifi(), 0);
            assert_eq!(token.register_ip(), 0);
            assert_eq!(token.set_config(), 0);
            assert!(token.addressed());
            assert_eq!(token.disconnect_reason(), 201);
            assert!(token.connected());
            token.wipe_config();
            token.destroy_station();
            assert_eq!(wifi_station::unregister_ip(), 0);
            assert_eq!(wifi_station::unregister_wifi(), 0);
            0xCAFE_1234u32
        })
    };
    assert_eq!(result, 0xCAFE_1234u32);
    assert_eq!(STATE.lock().unwrap().active_join_scope, 0);
}

fn on_join_ports<R>(scope: &mut dyn JoinPorts, work: impl FnOnce(&mut dyn JoinPorts) -> R) -> R {
    work(scope)
}

fn test_firmware_sdk_and_join_scope_teardown(board: &Board<'_>) {
    reset_state(ExpectedStop::None);
    // SAFETY: host board fake sets monotonic clock and owns the sole update-boot lease.
    let mut sdk = unsafe {
        fixture_clock_set(123_456);
        Sdk::for_update_boot(board)
    };
    assert_eq!(sdk.millis(), 123_456);

    sdk.fence_flash_for_wifi(true);
    assert!(sdk.flash_fenced_for_wifi());
    STATE.lock().unwrap().refusals = [3, 9];
    assert_eq!(sdk.flash_fence_refusals(), (3, 9));
    sdk.silence_wifi_log();
    assert_eq!(sdk.create_default_event_loop(), 0);
    assert_eq!(sdk.init_station_without_nvs(), 0);
    sdk.enable_usb_bbpll();
    assert_eq!(sdk.set_storage_ram(), 0);
    assert_eq!(sdk.set_station_mode(), 0);
    assert_eq!(sdk.start_station(), 0);
    assert_eq!(sdk.scan_blocking(), 0);
    let mut count = 0u16;
    assert_eq!(sdk.scan_count(&mut count), 0);
    let (mut name, mut rssi, mut open) = ([0u8; 33], 0i32, false);
    assert_eq!(sdk.scan_record(&mut name, &mut rssi, &mut open), 0);
    assert_eq!(sdk.clear_ap_list(), 0);
    let mut fresh = [0u8; 32];
    sdk.radio_draw(&mut fresh);
    assert_eq!(sdk.stop_station(), 0);
    assert_eq!(sdk.deinit_station(), 0);
    assert_eq!(sdk.clear_config(), 0);
    assert_eq!(sdk.delete_default_event_loop(), 0);

    STATE.lock().unwrap().random_word_value = 0x1357_2468;
    assert_eq!(sdk.random_word(), 0x1357_2468);
    STATE.lock().unwrap().sha256_out = [0x77; 32];
    let mut digest = [0u8; 32];
    assert!(sdk.sha256(b"adapter", &mut digest));
    assert_eq!(digest, [0x77; 32]);

    let mut cipher = sdk.cipher();
    let (key, nonce, header, plain) = ([0x99u8; 32], [0x88u8; 12], [0x77u8; 12], [0x66u8; 98]);
    let (mut ct, mut tag, mut pt) = ([0u8; 98], [0u8; 16], [0u8; 98]);
    assert!(cipher.seal(&key, &nonce, &header, &plain, &mut ct, &mut tag));
    {
        let s = STATE.lock().unwrap();
        assert_eq!((s.gcm_last_key, s.gcm_last_nonce, s.gcm_last_header), (key, nonce, header));
    }
    assert_eq!(tag, expected_fake_gcm_tag(&key, &nonce, &header));
    assert!(!cipher.open(&key, &nonce, &[0x55u8; 12], &ct, &tag, &mut pt));
    assert!(cipher.open(&key, &nonce, &header, &ct, &tag, &mut pt));
    assert_eq!(pt, plain);

    // 1) Normal early exit: Drop wipes config, destroys station, unregisters IP, then Wi-Fi.
    reset_state(ExpectedStop::None);
    sdk.with_join(|scope| on_join_ports(scope, |scope| {
        assert_eq!(scope.millis(), 123_456);
        assert!(scope.create_default_station());
        assert_eq!(scope.register_wifi_observer(), 0);
        assert_eq!(scope.register_ip_observer(), 0);
        scope.prepare_config(&make_ssid(b"EarlyExit"), &[b's'; 64], 10);
    }));
    {
        let s = STATE.lock().unwrap();
        assert_eq!(
            s.log,
            vec!["with_join:enter", "join_station", "join_register_wifi", "join_register_ip",
                 "join_prepare", "join_wipe_config", "join_destroy_station", "join_unregister_ip",
                 "join_unregister_wifi", "with_join:exit"],
            "JoinScope::drop must wipe config, destroy station, unregister IP, then unregister Wi-Fi on early return"
        );
        assert_eq!(s.prepared_name, [0; 33], "JoinScope::drop must zero prepared SSID");
        assert_eq!(s.prepared_password, [0; 64], "JoinScope::drop must zero prepared password");
    }

    // 2) One-shot create_default_station after observed GOT_IP event and delete_default_event_loop.
    reset_state(ExpectedStop::None);
    sdk.with_join(|scope| on_join_ports(scope, |scope| {
        assert!(scope.create_default_station());
        STATE.lock().unwrap().addressed_raw = 1;
        assert!(scope.addressed());
        scope.destroy_default_station();
        assert!(
            !scope.create_default_station(),
            "JoinScope::create_default_station must be one-shot per join scope after observed join events"
        );
        assert_eq!(scope.delete_default_event_loop(), 0);
        assert!(
            !scope.create_default_station(),
            "delete_default_event_loop must preserve STATION_CREATED so station cannot be recreated in same scope"
        );
    }));
    assert_eq!(
        STATE.lock().unwrap().log,
        vec!["with_join:enter", "join_station", "join_addressed", "join_destroy_station",
             "delete_loop", "join_wipe_config", "join_destroy_station", "with_join:exit"],
        "second create_default_station must not cross FFI"
    );

    // 3) Explicit wipe + unregister leaves Drop with no observer unregister to repeat.
    reset_state(ExpectedStop::None);
    STATE.lock().unwrap().reason_value = 15;
    sdk.with_join(|scope| on_join_ports(scope, |scope| {
        assert_eq!(scope.netif_init(), 0);
        assert!(scope.create_default_station());
        assert_eq!(scope.register_wifi_observer(), 0);
        assert_eq!(scope.register_ip_observer(), 0);
        scope.prepare_config(&make_ssid(b"Explicit"), &[b'k'; 64], 5);
        assert_eq!(scope.set_prepared_config(), 0);
        assert_eq!(scope.connect_station(), 0);
        assert!(!scope.addressed());
        assert_eq!(scope.disconnect_reason(), 15);
        assert!(!scope.connected());
        assert_eq!(scope.disconnect_station(), 0);
        scope.wipe_prepared_config();
        scope.destroy_default_station();
        assert_eq!(scope.unregister_ip_observer(), 0);
        assert_eq!(scope.unregister_wifi_observer(), 0);
    }));
    assert_eq!(
        STATE.lock().unwrap().log,
        vec!["with_join:enter", "netif_init", "join_station", "join_register_wifi",
             "join_register_ip", "join_prepare", "join_set_config", "connect",
             "join_addressed", "join_reason", "join_connected", "disconnect",
             "join_wipe_config", "join_destroy_station", "join_unregister_ip",
             "join_unregister_wifi", "join_wipe_config", "join_destroy_station",
             "with_join:exit"],
        "explicit unregister must clear Drop observer bits so unregister is not repeated"
    );

    // 4) Successful delete_default_event_loop clears registered bits before Drop.
    reset_state(ExpectedStop::None);
    {
        let mut s = STATE.lock().unwrap();
        s.rc.delete_loop = 0;
        s.rc.unregister_ip = -1;
        s.rc.unregister_wifi = -1;
    }
    sdk.with_join(|scope| on_join_ports(scope, |scope| {
        assert_eq!(scope.register_wifi_observer(), 0);
        assert_eq!(scope.register_ip_observer(), 0);
        assert_eq!(scope.delete_default_event_loop(), 0);
    }));
    assert_eq!(
        STATE.lock().unwrap().log,
        vec!["with_join:enter", "join_register_wifi", "join_register_ip", "delete_loop",
             "join_wipe_config", "join_destroy_station", "with_join:exit"],
        "successful delete_default_event_loop must clear registered observer bits before Drop"
    );

    // 5) Failed register calls must not set observer bits.
    reset_state(ExpectedStop::None);
    {
        let mut s = STATE.lock().unwrap();
        s.rc.register_wifi = -1;
        s.rc.register_ip = -2;
        s.rc.unregister_wifi = -9;
        s.rc.unregister_ip = -9;
    }
    sdk.with_join(|scope| on_join_ports(scope, |scope| {
        assert_eq!(scope.register_wifi_observer(), -1);
        assert_eq!(scope.register_ip_observer(), -2);
    }));
    assert_eq!(
        STATE.lock().unwrap().log,
        vec!["with_join:enter", "join_register_wifi", "join_register_ip",
             "join_wipe_config", "join_destroy_station", "with_join:exit"],
        "failed register calls must not mark observers registered"
    );
}

fn run_stop_case(board: &Board<'_>, case: &str) {
    // SAFETY: host test owns the sole fake update-boot SDK lease.
    let mut sdk = unsafe { Sdk::for_update_boot(board) };
    match case {
        "stop-invalid-password-size" => {
            reset_state(ExpectedStop::InvalidPasswordSize);
            sdk.with_join(|scope| on_join_ports(scope, |scope| {
                scope.prepare_config(&make_ssid(b"BadLen"), &[0u8; 64], 65);
            }));
            panic!("JoinScope::prepare_config must call stop() on password size > 64");
        }
        "stop-unterminated-ssid" => {
            reset_state(ExpectedStop::UnterminatedSsid);
            sdk.with_join(|scope| on_join_ports(scope, |scope| {
                scope.prepare_config(&[b'A'; 33], &[0u8; 64], 8);
            }));
            panic!("JoinScope::prepare_config must call stop() on unterminated SSID");
        }
        "stop-drop-failed-unregister-ip" => {
            reset_state(ExpectedStop::DropFailedUnregisterIp);
            STATE.lock().unwrap().rc.unregister_ip = -1;
            sdk.with_join(|scope| on_join_ports(scope, |scope| {
                assert_eq!(scope.register_wifi_observer(), 0);
                assert_eq!(scope.register_ip_observer(), 0);
                scope.prepare_config(&make_ssid(b"FailIp"), &[b'x'; 64], 4);
            }));
            panic!("JoinScope::drop must call stop() when IP observer unregister fails");
        }
        "stop-drop-failed-unregister-wifi" => {
            reset_state(ExpectedStop::DropFailedUnregisterWifi);
            STATE.lock().unwrap().rc.unregister_wifi = -1;
            sdk.with_join(|scope| on_join_ports(scope, |scope| {
                assert_eq!(scope.register_wifi_observer(), 0);
                assert_eq!(scope.register_ip_observer(), 0);
            }));
            panic!("JoinScope::drop must call stop() when Wi-Fi observer unregister fails");
        }
        "stop-drop-failed-delete-loop-and-unregister" => {
            reset_state(ExpectedStop::DropFailedDeleteLoopAndUnregister);
            {
                let mut s = STATE.lock().unwrap();
                s.rc.delete_loop = -1;
                s.rc.unregister_wifi = -1;
            }
            sdk.with_join(|scope| on_join_ports(scope, |scope| {
                assert_eq!(scope.register_wifi_observer(), 0);
                assert_eq!(scope.delete_default_event_loop(), -1);
            }));
            panic!("JoinScope::drop must call stop() when delete_default_event_loop and unregister both fail");
        }
        other => panic!("unknown case {other}"),
    }
}

fn main() {
    let case = std::env::args().nth(1).unwrap_or_else(|| "leaves".to_string());
    with_board(|board| match case.as_str() {
        "leaves" => {
            test_board_station_and_crypto_leaves();
            wifi_scan::test_bounded_scan();
            test_board_join_token_bounds_and_trampoline();
            test_firmware_sdk_and_join_scope_teardown(board);
        }
        other => run_stop_case(board, other),
    });
}
