// SPDX-License-Identifier: MIT
//! Host test of the real update_https_hub.rs and hub_https.rs over scripted
//! `nhub_*` leaves. hub-wire-controls.py builds it.
use core::{cell::RefCell, ffi::{c_int, c_void}, ptr};
use scripted_trust::device::{credentials::{Origin, Trust}, trust::{self, Refusal}};
use https::{hub::HubFailure, Https};
use newt_core::{
    durable::{Backend, BlobRead, DurableWrite, StorageOpen},
    hub_time::{self, Floor, OFFICIAL_ORIGIN},
};

mod app_power {
    pub fn stop() -> ! { panic!("stopped") }
    pub fn delay_ms(_: u32) {}
}

mod https {
    use core::{marker::PhantomData, ptr::NonNull};
    use newt_core::{hub_time::Floor, update_online::{Clock, Http}};
    mod tls_frame {
        use super::super::with;
        pub fn matches(_: *mut u8) -> bool { true }
        pub unsafe fn lend_hub(_: *mut u8) -> bool { with(|leaves| leaves.frame) }
    }
    #[path = "/*HUB*/"]
    pub mod hub;

    pub struct Https<'frame> {
        pub hub_floor: Option<&'frame Floor>,
        frame: NonNull<u8>,
        lent: bool,
        pub kept: bool,
        sessions: u32,
        _frame: PhantomData<&'frame mut u8>,
    }
    impl Https<'_> {
        pub fn new() -> Self {
            Self { hub_floor: None, frame: NonNull::dangling(), lent: false, kept: false, sessions: 0, _frame: PhantomData }
        }
        fn remaining(&self, clock: &mut dyn Clock) -> u32 { 10_000_u32.saturating_sub(clock.millis()) }
        fn close_client(&mut self) {}
    }
    impl Http for Https<'_> {
        fn close(&mut self) {
            self.kept = super::with(|leaves| {
                assert_eq!(leaves.closed, leaves.opened, "reclaimed under a live session");
                leaves.keep
            });
            self.lent = self.kept;
        }
    }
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
    let result = Https::new().hub_pass(&Origin(origin.into()), &Trust::Pin, &mut Now, |pass| {
        (0..calls).fold(Ok(0), |_, _| pass.post("/v1/challenge", b"body", &mut reply))
    }).and_then(|result| result);
    (result, with(core::mem::take))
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
    with(|leaves| *leaves = self::leaves());
    let mut https = Https::new();
    https.kept = true;
    let result = https.hub_pass(&Origin(ORIGIN.into()), &Trust::Pin, &mut Now, |_| panic!("ran"));
    assert_eq!((result, with(|leaves| leaves.opened)), (Err::<(), _>(HubFailure::Kept), 0));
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
    let mut https = Https::new();
    https.hub_floor = Some(floor);
    let result = https.hub_pass(&Origin(origin.into()), &Trust::Ca, &mut Now,
        |pass| pass.post("/v1/challenge", b"body", &mut reply)).and_then(|result| result);
    (result, with(core::mem::take))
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
