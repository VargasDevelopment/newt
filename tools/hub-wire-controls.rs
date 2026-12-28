// SPDX-License-Identifier: MIT
//! Host test of the real update_https_hub.rs and hub_https.rs over scripted
//! `nhub_*` leaves. hub-wire-controls.py builds it.
use core::{cell::RefCell, ffi::{c_int, c_void}, ptr};
use scripted_trust::device::{credentials::{Origin, Trust}, trust::{self, Refusal}};
use update_https::{hub::HubFailure, HubDuty, with_hub_https};
use newt_core::{
    durable::{Backend, BlobRead, DurableWrite, StorageOpen},
    hub_time::{self, Floor, OFFICIAL_ORIGIN},
    network_clock,
    update_online::Http,
};

mod app_dev {
    pub fn network_clock_floor() -> u32 {
        newt_core::network_clock::network_clock_floor_bytes(b"2026-12-01")
    }
}

mod update_native {
    pub struct Sdk;
}

#[path = "/*CLOCK*/"]
mod update_network_clock;

mod app_power {
    pub fn stop() -> ! { panic!("stopped") }
    pub fn delay_ms(_: u32) {}
}

#[path = "/*HTTPS*/"]
mod update_https;

#[unsafe(no_mangle)]
extern "C" fn test_tls_lend_hub() -> bool { with(|leaves| leaves.frame) }

#[unsafe(no_mangle)]
extern "C" fn test_tls_reclaim() -> bool {
    with(|leaves| {
        if leaves.closed != leaves.opened {
            leaves.reclaimed_live = true;
        }
        !leaves.keep
    })
}

/// The leaves' script and what they saw.
#[derive(Default)]
struct Leaves {
    frame: bool,
    keep: bool,
    /// The connect leaf's results. Out of results, the handshake completes.
    connects: Vec<c_int>,
    /// Whether the handshake asks for the trust decision.
    asks: bool,
    ask_on_failure: bool,
    official: bool,
    flags: u32,
    dates: Option<[[c_int; 6]; 2]>,
    /// Added to the clock by each connect.
    takes: u32,
    write: c_int,
    reply: &'static [u8],
    busy: bool,
    now: u32,
    hook: usize,
    target: (String, u16),
    lefts: Vec<c_int>,
    opened: u32,
    closed: u32,
    reclaimed_live: bool,
    sent: usize,
}
thread_local!(static LEAVES: RefCell<Leaves> = RefCell::default());
fn with<R>(work: impl FnOnce(&mut Leaves) -> R) -> R { LEAVES.with_borrow_mut(work) }

unsafe extern "C" {
    fn newt_hub_uses_ca(hook: *const c_void) -> bool;
    fn newt_hub_certificate(hook: *const c_void, bundle: unsafe extern "C" fn(*mut c_void, *mut c_void, c_int, *mut u32) -> c_int,
        context: *mut c_void, certificate: *mut c_void, depth: c_int, flags: *mut u32, spki: *const u8, bytes: usize) -> c_int;
}
unsafe extern "C" fn bundle(_: *mut c_void, _: *mut c_void, _: c_int, _: *mut u32) -> c_int { 0 }

#[unsafe(no_mangle)]
unsafe extern "C" fn nhub_open(host: *const u8, length: usize, port: u16, hook: *const c_void) -> *mut c_void {
    let host = unsafe { core::slice::from_raw_parts(host, length) };
    with(|leaves| {
        leaves.opened += 1;
        leaves.official = unsafe { newt_hub_uses_ca(hook) };
        leaves.target = (str::from_utf8(host).unwrap().into(), port);
        leaves.hook = hook.addr();
    });
    ptr::without_provenance_mut(16)
}
#[unsafe(no_mangle)]
unsafe extern "C" fn nhub_leaf_dates(_: *const c_void, dates: *mut [[c_int; 6]; 2]) {
    if let Some(value) = with(|leaves| leaves.dates) {
        unsafe { dates.write(value); }
    }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn nhub_connect(_: *mut c_void, left: c_int) -> c_int {
    let (result, ask, mut flags) = with(|leaves| {
        leaves.lefts.push(left);
        leaves.now += leaves.takes;
        let result = if leaves.connects.is_empty() { 0 } else { leaves.connects.remove(0) };
        (result, (leaves.asks && (result == 0 || leaves.ask_on_failure)).then_some(leaves.hook), leaves.flags)
    });
    let Some(hook) = ask else { return result };
    let verdict = unsafe { newt_hub_certificate(ptr::with_exposed_provenance(hook), bundle,
        ptr::null_mut(), ptr::null_mut(), 0, &mut flags, [7_u8; 4].as_ptr(), 4) };
    if verdict == 0 && flags == 0 { result } else { -4 }
}
#[unsafe(no_mangle)]
unsafe extern "C" fn nhub_write(_: *mut c_void, _: *const u8, count: usize) -> c_int {
    with(|leaves| {
        if leaves.write < 0 { return leaves.write; }
        leaves.sent += count;
        c_int::try_from(count).unwrap()
    })
}
#[unsafe(no_mangle)]
unsafe extern "C" fn nhub_read(_: *mut c_void, bytes: *mut u8, count: usize) -> c_int {
    with(|leaves| {
        let (now, rest) = leaves.reply.split_at(count.min(leaves.reply.len()));
        unsafe { ptr::copy_nonoverlapping(now.as_ptr(), bytes, now.len()) };
        leaves.reply = rest;
        c_int::try_from(now.len()).unwrap()
    })
}
#[unsafe(no_mangle)]
extern "C" fn nhub_quiet(_: *mut c_void) -> bool { with(|leaves| !leaves.busy) }
#[unsafe(no_mangle)]
extern "C" fn nhub_wait(_: *mut c_void, _: bool, milliseconds: u32) { with(|leaves| leaves.now += milliseconds.min(100)) }
#[unsafe(no_mangle)]
extern "C" fn nhub_close(_: *mut c_void) { with(|leaves| leaves.closed += 1) }

struct Now;
impl newt_core::update_online::Clock for Now { fn millis(&mut self) -> u32 { with(|leaves| leaves.now) } }

const ORIGIN: &str = "https://hub.example.com:8443";
const OK: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok";

fn leaves() -> Leaves { Leaves { frame: true, asks: true, reply: OK, ..Leaves::default() } }

/// A pass of `calls` requests. The last one's result, and what the leaves saw.
fn run(script: Leaves, origin: &str, verdict: Result<(), Refusal>, calls: u32) -> (Result<usize, HubFailure>, Leaves) {
    with(|leaves| *leaves = script);
    trust::VERDICT.set(verdict);
    let mut reply = [0; 16];
    let mut frame = [0u8; 64];
    let duty = HubDuty::new(None);
    let mut out = Err(HubFailure::Client);
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        with_hub_https(&mut frame, &duty, |http| {
            http.limit(10_000, &mut Now);
            out = http.hub_pass(&Origin(origin.into()), &Trust::Pin, &mut Now, |pass| {
                (0..calls).fold(Ok(0), |_, _| pass.post("/v1/challenge", b"body", &mut reply))
            }).and_then(|result| result);
        });
    }));
    let seen = with(core::mem::take);
    assert!(!seen.reclaimed_live, "reclaimed under a live session");
    (out, seen)
}
fn call(script: Leaves) -> (Result<usize, HubFailure>, Leaves) { run(script, ORIGIN, Ok(()), 1) }

#[test]
fn the_time_left_reaches_the_connect() {
    let (result, seen) = call(Leaves { connects: vec![-1, -2], takes: 200, ..leaves() });
    assert_eq!(result, Ok(2));
    assert_eq!(seen.lefts, [10_000, 9_700, 9_400]);
}

#[test]
fn each_failure_keeps_its_name() {
    for (script, failure) in [
        (Leaves { frame: false, ..leaves() }, HubFailure::Client),
        (Leaves { keep: true, ..leaves() }, HubFailure::Kept),
        (Leaves { connects: vec![-3], ..leaves() }, HubFailure::Connect),
        (Leaves { connects: vec![-4], ..leaves() }, HubFailure::Unverified),
        (Leaves { asks: false, ..leaves() }, HubFailure::Unverified),
        (Leaves { connects: vec![-1; 200], ..leaves() }, HubFailure::Deadline),
        (Leaves { connects: vec![-3], takes: 10_000, ..leaves() }, HubFailure::Deadline),
        (Leaves { write: -3, ..leaves() }, HubFailure::Transport),
        (Leaves { reply: b"", ..leaves() }, HubFailure::Transport),
        (Leaves { reply: b"HTTP/1.1 404 No\r\nContent-Length: 0\r\n\r\n", ..leaves() }, HubFailure::Status(404, true)),
        (Leaves { reply: b"HTTP/1.1 200 OK\r\nContent-Length: 17\r\n\r\n", ..leaves() }, HubFailure::Oversize),
    ] {
        assert_eq!(call(script).0, Err(failure));
    }
    assert_eq!(run(Leaves { busy: true, ..leaves() }, ORIGIN, Ok(()), 2).0, Err(HubFailure::Closed));
    let (result, seen) = run(leaves(), "http://hub.example.com", Ok(()), 1);
    assert_eq!((result, seen.opened), (Err(HubFailure::Url), 0));
}

#[test]
fn a_refused_endpoint_is_named_and_gets_no_byte() {
    for refusal in [Refusal::Origin, Refusal::Pin, Refusal::Ca, Refusal::Hostname, Refusal::UntrustedTime] {
        // Even when the handshake also outlives the pass.
        for takes in [0, 10_000] {
            let (result, seen) = run(Leaves { takes, ..leaves() }, ORIGIN, Err(refusal), 2);
            assert_eq!(result, Err(HubFailure::Trust(refusal)));
            assert_eq!((seen.sent, seen.opened, seen.closed), (0, 1, 1));
        }
    }
}

#[test]
fn the_decision_is_about_this_endpoint() {
    call(leaves());
    let seen = trust::SEEN.with_borrow(Clone::clone);
    assert_eq!(seen, (ORIGIN.into(), true, true, vec![7; 4]));
}

#[test]
fn a_kept_frame_starts_nothing() {
    with(|leaves| *leaves = Leaves { keep: true, ..self::leaves() });
    trust::VERDICT.set(Ok(()));
    let mut frame = [0u8; 64];
    let duty = HubDuty::new(None);
    let mut first = None;
    let mut second = None;
    let mut ran = false;
    let mut opened_after = 0;
    let stopped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        with_hub_https(&mut frame, &duty, |http| {
            http.limit(10_000, &mut Now);
            let mut reply = [0; 16];
            first = Some(http.hub_pass(&Origin(ORIGIN.into()), &Trust::Pin, &mut Now,
                |pass| pass.post("/v1/challenge", b"body", &mut reply)));
            let opened_before = with(|leaves| leaves.opened);
            second = Some(http.hub_pass(&Origin(ORIGIN.into()), &Trust::Pin, &mut Now, |_| { ran = true; }));
            opened_after = with(|leaves| leaves.opened) - opened_before;
        });
    }));
    assert!(stopped.is_err(), "Drop must halt if frame stayed kept");
    assert!(!ran, "a kept frame ran a second pass");
    assert_eq!(first, Some(Err(HubFailure::Kept)));
    assert_eq!((second, opened_after), (Some(Err(HubFailure::Kept)), 0));
}

#[test]
fn the_port_is_the_origins() {
    for (origin, host, port) in [
        (ORIGIN, "hub.example.com", 8443),
        ("https://hub.example.com", "hub.example.com", 443),
        ("https://[2001:db8::1]", "2001:db8::1", 443),
        ("https://[2001:db8::1]:8443", "2001:db8::1", 8443),
    ] {
        assert_eq!(run(leaves(), origin, Ok(()), 1).1.target, (host.into(), port));
    }
    for origin in ["https://hub.example.com:", "https://hub.example.com:65536"] {
        assert_eq!(run(leaves(), origin, Ok(()), 1).0, Err(HubFailure::Url));
    }
}

fn official(script: Leaves, origin: &str, floor: &Floor) -> (Result<usize, HubFailure>, Leaves) {
    with(|leaves| *leaves = script);
    let mut reply = [0; 16];
    let mut frame = [0u8; 64];
    let duty = HubDuty::new(Some(floor));
    let mut out = Err(HubFailure::Client);
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        with_hub_https(&mut frame, &duty, |http| {
            http.limit(10_000, &mut Now);
            out = http.hub_pass(&Origin(origin.into()), &Trust::Ca, &mut Now,
                |pass| pass.post("/v1/challenge", b"body", &mut reply)).and_then(|result| result);
        });
    }));
    let seen = with(core::mem::take);
    assert!(!seen.reclaimed_live, "reclaimed under a live session");
    (out, seen)
}

const LEAF: [[i32; 6]; 2] = [[2026, 11, 1, 0, 0, 0], [2026, 12, 20, 0, 0, 0]];

#[test]
fn official_floor_refusals_write_nothing() {
    let floor = Floor::restore(hub_time::build_date("2026-12-21").unwrap(), None);
    let (result, seen) = official(Leaves { dates: Some(LEAF), ..leaves() }, OFFICIAL_ORIGIN, &floor);
    assert_eq!(result, Err(HubFailure::OfficialTrust));
    assert_eq!(seen.sent, 0);
    assert!(seen.official);
}

#[test]
fn official_requires_the_configured_origin_and_verification() {
    let floor = Floor::restore(hub_time::build_date("2026-10-01").unwrap(), None);
    for flags in [newt_core::hub_chain::NOT_TRUSTED, newt_core::hub_chain::CN_MISMATCH] {
        let (result, seen) = official(Leaves { flags, dates: Some(LEAF), ..leaves() }, OFFICIAL_ORIGIN, &floor);
        assert_eq!((result, seen.sent, floor.pending()), (Err(HubFailure::OfficialTrust), 0, None));
    }
    let (result, seen) = official(leaves(), &format!("{OFFICIAL_ORIGIN}:8443"), &floor);
    assert_eq!((result, seen.opened), (Err(HubFailure::OfficialTrust), 0));
}

#[test]
fn a_floor_advances_only_after_finished_and_survives_cold_boot() {
    let build = hub_time::build_date("2026-10-01").unwrap();
    let floor = Floor::restore(build, None);
    let old = [[2026, 9, 1, 0, 0, 0], [2026, 10, 31, 23, 59, 59]];
    let (result, seen) = official(Leaves { dates: Some(LEAF), connects: vec![-3], ask_on_failure: true, ..leaves() },
        OFFICIAL_ORIGIN, &floor);
    assert_eq!((result, seen.sent, floor.pending()), (Err(HubFailure::Connect), 0, None));
    assert_eq!(official(Leaves { dates: Some(LEAF), ..leaves() }, OFFICIAL_ORIGIN, &floor).0, Ok(2));
    let mut nvs = TestNvs { durable: true, ..TestNvs::default() };
    assert!(floor.persist(&mut nvs, "newt_hub"));
    drop(floor);
    let rebooted = Floor::load(&mut nvs, "newt_hub", build).unwrap();
    let (result, seen) = official(Leaves { dates: Some(old), ..leaves() }, OFFICIAL_ORIGIN, &rebooted);
    assert_eq!((result, seen.sent, rebooted.pending()), (Err(HubFailure::OfficialTrust), 0, None));
}

#[test]
fn invalid_or_absent_storage_still_uses_the_build_floor() {
    let build = hub_time::build_date("2026-11-15").unwrap();
    let mut corrupt = hub_time::encode(hub_time::build_date("2028-01-01").unwrap());
    corrupt[15] ^= 1;
    assert_eq!(hub_time::decode(&corrupt), None);
    for bytes in [None, Some(corrupt)] {
        let mut nvs = TestNvs { durable: true, bytes, ..TestNvs::default() };
        let floor = Floor::load(&mut nvs, "newt_hub", build).unwrap();
        assert_eq!(official(Leaves { dates: Some(LEAF), ..leaves() }, OFFICIAL_ORIGIN, &floor).0, Ok(2));
        assert_eq!(floor.pending(), None);
        let old = [[2026, 1, 1, 0, 0, 0], [2026, 11, 14, 23, 59, 59]];
        let (result, seen) = official(Leaves { dates: Some(old), ..leaves() }, OFFICIAL_ORIGIN, &floor);
        assert_eq!((result, seen.sent), (Err(HubFailure::OfficialTrust), 0));
    }
}

#[test]
fn invalid_leaf_ranges_write_nothing() {
    let floor = Floor::restore(hub_time::build_date("2026-10-01").unwrap(), None);
    for dates in [
        [[2026, 12, 31, 0, 0, 0], LEAF[1]],
        [LEAF[0], [2028, 1, 1, 0, 0, 0]],
        [LEAF[0], [2027, 2, 29, 0, 0, 0]],
    ] {
        let (result, seen) = official(Leaves { dates: Some(dates), ..leaves() }, OFFICIAL_ORIGIN, &floor);
        assert_eq!((result, seen.sent), (Err(HubFailure::OfficialTrust), 0));
    }
}

#[derive(Default)]
struct TestNvs {
    bytes: Option<[u8; 16]>,
    durable: bool,
    open: bool,
    writable: bool,
}

impl Backend for TestNvs {
    fn begin(&mut self, namespace: &str, readonly: bool) -> StorageOpen {
        assert_eq!(namespace, "newt_hub");
        assert!(!self.open);
        self.open = true;
        self.writable = !readonly;
        StorageOpen::Opened
    }
    fn end(&mut self) { self.open = false; }
    fn read_blob(&mut self, key: &str, output: &mut [u8]) -> BlobRead {
        assert!(self.open && key == "official_time");
        let Some(bytes) = self.bytes else { return BlobRead::Missing; };
        output.copy_from_slice(&bytes);
        BlobRead::Present(bytes.len())
    }
    fn put_bytes(&mut self, _: DurableWrite, key: &str, bytes: &[u8]) -> usize {
        assert!(self.open && self.writable && key == "official_time");
        self.bytes = Some(bytes.try_into().unwrap());
        if self.durable { bytes.len() } else { 0 }
    }
    fn readback_durable(&self) -> bool { self.durable }
}

#[test]
fn an_unconfirmed_save_cannot_claim_a_durable_floor() {
    let build = hub_time::build_date("2026-10-01").unwrap();
    let floor = Floor::restore(build, None);
    assert_eq!(official(Leaves { dates: Some(LEAF), ..leaves() }, OFFICIAL_ORIGIN, &floor).0, Ok(2));
    let mut cached = TestNvs::default();
    assert!(!floor.persist(&mut cached, "newt_hub"));
    assert!(cached.bytes.is_some() && !cached.open);
    // Cut discards the uncommitted cache; restore sees only the durable empty store.
    let mut cold = TestNvs::default();
    let restored = Floor::load(&mut cold, "newt_hub", build).unwrap();
    let old = [[2026, 9, 1, 0, 0, 0], [2026, 10, 31, 23, 59, 59]];
    assert_eq!(official(Leaves { dates: Some(old), ..leaves() }, OFFICIAL_ORIGIN, &restored).0, Ok(2));
}

const DATED_OK: &[u8] = b"HTTP/1.1 200 OK\r\nDate: Mon, 28 Dec 2026 15:42:00 GMT\r\nContent-Length: 2\r\n\r\nok";
const PRE_FLOOR_OK: &[u8] = b"HTTP/1.1 200 OK\r\nDate: Wed, 31 Dec 2025 23:59:59 GMT\r\nContent-Length: 2\r\n\r\nok";
const FUTURE_DATE_OK: &[u8] = b"HTTP/1.1 200 OK\r\nDate: Mon, 01 Jan 2029 00:00:00 GMT\r\nContent-Length: 2\r\n\r\nok";

fn sink_log() -> String { String::new() }

#[test]
fn official_pass_applies_trusted_date_to_clock() {
    let build = hub_time::build_date("2026-10-01").unwrap();
    let floor = Floor::restore(build, None);
    let duty = HubDuty::new(Some(&floor));
    let mut frame = [0u8; 64];
    with(|leaves| *leaves = Leaves { dates: Some(LEAF), reply: DATED_OK, takes: 200, ..self::leaves() });
    let mut reply = [0; 16];
    let result = with_hub_https(&mut frame, &duty, |http| {
        http.limit(10_000, &mut Now);
        http.hub_pass(&Origin(OFFICIAL_ORIGIN.into()), &Trust::Ca, &mut Now,
            |pass| pass.post("/v1/challenge", b"body", &mut reply)).and_then(|r| r)
    });
    assert_eq!(result, Ok(2));
    let expected = network_clock::parse_http_date(Some(c"Mon, 28 Dec 2026 15:42:00 GMT"));
    let captured = duty.network_time();
    assert_eq!((captured.seconds, captured.at_ms), (expected, 200));

    // Stale DS3231 with OSF=1 gets updated, verified, and OSF cleared.
    let mut raw = [0u8; 16];
    raw[15] = 0x80;
    let mut board = newt_c3_board::Board::new(raw, 2_200); // +2.0s elapsed -> 15:42:02
    let mut log = sink_log();
    update_network_clock::apply_hub(&mut board, &mut log, captured, true, false);
    assert!(board.writes > 0);
    assert_eq!(board.raw[15] & 0x80, 0, "DS3231 OSF cleared");
    assert_eq!((board.raw[0], board.raw[1], board.raw[2], board.raw[4], board.raw[5], board.raw[6]),
        (0x02, 0x42, 0x15, 0x28, 0x12, 0x26));

    // Within +-2s deadband: no RTC write occurs.
    let writes_before = board.writes;
    board.now_ms = 3_200; // chip is 15:42:02, expected utc is 15:42:03 -> drift -1s
    update_network_clock::apply_hub(&mut board, &mut log, captured, true, false);
    assert_eq!(board.writes, writes_before);

    // HTTP Date never feeds into hub_time::Floor TLS certificate validity.
    let floor_before = floor.pending();
    with(|leaves| *leaves = Leaves { dates: Some(LEAF), reply: FUTURE_DATE_OK, ..self::leaves() });
    let result = with_hub_https(&mut frame, &duty, |http| {
        http.limit(10_000, &mut Now);
        http.hub_pass(&Origin(OFFICIAL_ORIGIN.into()), &Trust::Ca, &mut Now,
            |pass| pass.post("/v1/challenge", b"body", &mut reply)).and_then(|r| r)
    });
    assert_eq!(result, Ok(2));
    assert_eq!(floor.pending(), floor_before, "HTTP Date must never advance TLS cert floor");
}

#[test]
fn teardown_and_flash_fence_suppress_hub_clock_write() {
    let build = hub_time::build_date("2026-10-01").unwrap();
    let floor = Floor::restore(build, None);
    let duty = HubDuty::new(Some(&floor));
    let mut frame = [0u8; 64];
    with(|leaves| *leaves = Leaves { dates: Some(LEAF), reply: DATED_OK, ..self::leaves() });
    let mut reply = [0; 16];
    let result = with_hub_https(&mut frame, &duty, |http| {
        http.limit(10_000, &mut Now);
        http.hub_pass(&Origin(OFFICIAL_ORIGIN.into()), &Trust::Ca, &mut Now,
            |pass| pass.post("/v1/challenge", b"body", &mut reply)).and_then(|r| r)
    });
    assert_eq!(result, Ok(2));
    let captured = duty.network_time();
    assert_ne!(captured.seconds, 0);

    let mut raw = [0u8; 16];
    raw[15] = 0x80;
    let mut log = sink_log();
    for (radio_off, flash_fenced) in [(false, false), (true, true), (false, true)] {
        let mut board = newt_c3_board::Board::new(raw, 1_000);
        update_network_clock::apply_hub(&mut board, &mut log, captured, radio_off, flash_fenced);
        assert_eq!(board.writes, 0, "radio_off={radio_off} flash_fenced={flash_fenced}");
        assert_eq!(board.raw, raw);
    }
    let mut board = newt_c3_board::Board::new(raw, 1_000);
    update_network_clock::apply_hub(&mut board, &mut log, captured, true, false);
    assert!(board.writes > 0);
}

#[test]
fn pinned_trust_never_sets_network_clock() {
    let build = hub_time::build_date("2026-10-01").unwrap();
    let floor = Floor::restore(build, None);
    // Production loads a floor before knowing endpoint trust: verify pinned
    // sessions ignore Date both with `None` and with a persisted `Some(&floor)`.
    for floor_opt in [None, Some(&floor)] {
        let duty = HubDuty::new(floor_opt);
        let mut frame = [0u8; 64];
        with(|leaves| *leaves = Leaves { reply: DATED_OK, ..self::leaves() });
        trust::VERDICT.set(Ok(()));
        let mut reply = [0; 16];
        let result = with_hub_https(&mut frame, &duty, |http| {
            http.limit(10_000, &mut Now);
            http.hub_pass(&Origin(ORIGIN.into()), &Trust::Pin, &mut Now,
                |pass| pass.post("/v1/challenge", b"body", &mut reply)).and_then(|r| r)
        });
        assert_eq!(result, Ok(2));
        assert_eq!(duty.network_time().seconds, 0);

        let mut raw = [0u8; 16];
        raw[15] = 0x80;
        let mut board = newt_c3_board::Board::new(raw, 1_000);
        let mut log = sink_log();
        update_network_clock::apply_hub(&mut board, &mut log, duty.network_time(), true, false);
        assert_eq!(board.writes, 0);
        assert_eq!(board.raw, raw);
    }
}

#[test]
fn pre_floor_date_on_official_pass_never_writes_clock() {
    let build = hub_time::build_date("2026-10-01").unwrap();
    let floor = Floor::restore(build, None);
    let duty = HubDuty::new(Some(&floor));
    let mut frame = [0u8; 64];
    with(|leaves| *leaves = Leaves { dates: Some(LEAF), reply: PRE_FLOOR_OK, ..self::leaves() });
    let mut reply = [0; 16];
    let result = with_hub_https(&mut frame, &duty, |http| {
        http.limit(10_000, &mut Now);
        http.hub_pass(&Origin(OFFICIAL_ORIGIN.into()), &Trust::Ca, &mut Now,
            |pass| pass.post("/v1/challenge", b"body", &mut reply)).and_then(|r| r)
    });
    assert_eq!(result, Ok(2));
    assert_ne!(duty.network_time().seconds, 0);

    let mut raw = [0u8; 16];
    raw[15] = 0x80;
    let mut board = newt_c3_board::Board::new(raw, 500);
    let mut log = sink_log();
    update_network_clock::apply_hub(&mut board, &mut log, duty.network_time(), true, false);
    assert_eq!(board.writes, 0, "pre-floor Date must never write RTC");
    assert_eq!(board.raw, raw);
}

#[test]
fn refused_or_kept_official_pass_never_sets_network_clock() {
    let build = hub_time::build_date("2026-10-01").unwrap();
    let floor = Floor::restore(build, None);
    for (flags, keep, want) in [
        (newt_core::hub_chain::NOT_TRUSTED, false, HubFailure::OfficialTrust),
        (newt_core::hub_chain::CN_MISMATCH, false, HubFailure::OfficialTrust),
        (0, true, HubFailure::Kept),
    ] {
        let duty = HubDuty::new(Some(&floor));
        let mut frame = [0u8; 64];
        with(|leaves| *leaves = Leaves { flags, keep, dates: Some(LEAF), reply: DATED_OK, ..self::leaves() });
        let mut reply = [0; 16];
        let mut result = Ok(0);
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            with_hub_https(&mut frame, &duty, |http| {
                http.limit(10_000, &mut Now);
                result = http.hub_pass(&Origin(OFFICIAL_ORIGIN.into()), &Trust::Ca, &mut Now,
                    |pass| pass.post("/v1/challenge", b"body", &mut reply)).and_then(|r| r);
            });
        }));
        assert_eq!(result, Err(want));
        assert_eq!(duty.network_time().seconds, 0);
    }
}
