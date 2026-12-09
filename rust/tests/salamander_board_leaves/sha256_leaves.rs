// SPDX-License-Identifier: MIT
//! Exercises the moved Salamander SHA-256 leaves (`newt_c3_board::sha256::*`)
//! and the real `rust/firmware/{reader_hash.rs,reader_hash/package.rs,
//! reader_hash/loan.rs,reader_source_hash.rs}` over scripted C-ABI
//! `mbedtls_sha256_*` fakes.
use core::ffi::c_int;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;

#[allow(dead_code)]
#[path = "../../firmware/reader_hash.rs"]
pub mod reader_hash;

use newt_c3_board::sha256::{self, Context};
use newt_core::{reader_work_profile::ReaderHashOperation, zip_window::source::BookSource};
use newt_phased_reader::{
    hash_provider::CacheHash,
    imported_revision::{Digest, RevisionHasher},
};

const LIVE_MAGIC: u32 = 0x4E46_5348;
const REFUSED_CODE: c_int = -0x0074;

/// C-ABI mirror matching `reader_hash_layout.cpp` (`mbedtls_sha256_context`).
#[repr(C)]
struct RawContext {
    total: [u32; 2],
    state: [u32; 8],
    buffer: [u8; 64],
    first_block: c_int,
    mode: c_int,
    sha_state: c_int,
}

const _: () = {
    assert!(core::mem::size_of::<RawContext>() == 116);
    assert!(core::mem::align_of::<RawContext>() == 4);
    assert!(core::mem::size_of::<Context>() == core::mem::size_of::<RawContext>());
    assert!(core::mem::align_of::<Context>() == core::mem::align_of::<RawContext>());
    assert!(core::mem::offset_of!(RawContext, total) == 0);
    assert!(core::mem::offset_of!(RawContext, state) == 8);
    assert!(core::mem::offset_of!(RawContext, buffer) == 40);
    assert!(core::mem::offset_of!(RawContext, first_block) == 104);
    assert!(core::mem::offset_of!(RawContext, mode) == 108);
    assert!(core::mem::offset_of!(RawContext, sha_state) == 112);
};

struct ActiveHash {
    started: bool,
    data: Vec<u8>,
}

struct FakeSha {
    next_id: u32,
    contexts: BTreeMap<u32, ActiveHash>,
    starts_err: c_int,
    update_err: c_int,
    finish_err: c_int,
    oneshot_err: c_int,
    trace: Vec<String>,
}

impl FakeSha {
    const fn new() -> Self {
        Self {
            next_id: 1,
            contexts: BTreeMap::new(),
            starts_err: 0,
            update_err: 0,
            finish_err: 0,
            oneshot_err: 0,
            trace: Vec::new(),
        }
    }

    fn reset(&mut self) {
        self.next_id = 1;
        self.contexts.clear();
        self.starts_err = 0;
        self.update_err = 0;
        self.finish_err = 0;
        self.oneshot_err = 0;
        self.trace.clear();
    }
}

static STATE: Mutex<FakeSha> = Mutex::new(FakeSha::new());

fn take_trace() -> Vec<String> {
    core::mem::take(&mut STATE.lock().unwrap().trace)
}

/// Deterministic 32-byte digest model for scripted C-ABI forwarding checks.
fn model_digest(data: &[u8]) -> Digest {
    let mut out = [0u8; 32];
    let mut h0: u64 = 0xcbf2_9ce4_8422_2325 ^ (data.len() as u64);
    let mut h1: u64 = 0x1000_0000_01b3_5555;
    for (index, &byte) in data.iter().enumerate() {
        h0 = (h0 ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3);
        h1 = h1.rotate_left(7) ^ (u64::from(byte).wrapping_add(index as u64));
    }
    for lane in 0..4 {
        let mixed = if lane % 2 == 0 {
            h0.wrapping_add((lane as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15))
        } else {
            h1.wrapping_add((lane as u64).wrapping_mul(0xbf58_476d_1ce4_e5b9))
        };
        out[lane * 8..(lane + 1) * 8].copy_from_slice(&mixed.to_le_bytes());
    }
    out
}

/// # Safety
/// `output` must be non-null and valid for 32 writable bytes for this call.
unsafe fn scribble(output: *mut u8) {
    for i in 0..32usize {
        // SAFETY: caller guarantees `output` is valid for 32 writable bytes.
        unsafe { *output.add(i) = 0xE0 | (i as u8 & 0x0f) };
    }
}

/// # Safety
/// `ctx` must be null or a valid, aligned, initialized `RawContext` pointer.
unsafe fn ctx_id(ctx: *const RawContext) -> u32 {
    if ctx.is_null() {
        return 0;
    }
    // SAFETY: caller guarantees non-null `ctx` is valid, aligned, and initialized.
    let raw = unsafe { &*ctx };
    if raw.total[1] == LIVE_MAGIC {
        raw.total[0]
    } else {
        0
    }
}

#[unsafe(no_mangle)]
unsafe extern "C" fn mbedtls_sha256_init(ctx: *mut RawContext) {
    assert!(!ctx.is_null(), "mbedtls_sha256_init must receive non-null context");
    let mut state = STATE.lock().unwrap();
    let id = state.next_id;
    state.next_id += 1;
    state.contexts.insert(id, ActiveHash { started: false, data: Vec::new() });
    // SAFETY: caller supplied a live exclusive RawContext pointer.
    let raw = unsafe { &mut *ctx };
    *raw = RawContext {
        total: [id, LIVE_MAGIC],
        state: [0; 8],
        buffer: [0; 64],
        first_block: 0,
        mode: 0,
        sha_state: 0,
    };
    state.trace.push(format!("init:{id}"));
}

#[unsafe(no_mangle)]
unsafe extern "C" fn mbedtls_sha256_free(ctx: *mut RawContext) {
    // SAFETY: C-ABI caller supplies null or a valid initialized `RawContext`.
    let id = unsafe { ctx_id(ctx) };
    let mut state = STATE.lock().unwrap();
    if id != 0 {
        state.contexts.remove(&id);
    }
    if !ctx.is_null() {
        // SAFETY: caller supplied a live exclusive RawContext pointer.
        unsafe {
            core::ptr::write_bytes(ctx, 0, 1);
        }
    }
    state.trace.push(format!("free:{id}"));
}

#[unsafe(no_mangle)]
unsafe extern "C" fn mbedtls_sha256_starts(ctx: *mut RawContext, is224: c_int) -> c_int {
    // SAFETY: C-ABI caller supplies null or a valid initialized `RawContext`.
    let id = unsafe { ctx_id(ctx) };
    let mut state = STATE.lock().unwrap();
    let result = if state.starts_err != 0 {
        let code = state.starts_err;
        state.starts_err = 0;
        code
    } else if is224 != 0 {
        REFUSED_CODE
    } else if let Some(active) = state.contexts.get_mut(&id) {
        active.started = true;
        active.data.clear();
        0
    } else {
        REFUSED_CODE
    };
    state.trace.push(format!("starts:{id}:is224={is224}:{result}"));
    result
}

#[unsafe(no_mangle)]
unsafe extern "C" fn mbedtls_sha256_update(
    ctx: *mut RawContext,
    input: *const u8,
    length: usize,
) -> c_int {
    // SAFETY: C-ABI caller supplies null or a valid initialized `RawContext`.
    let id = unsafe { ctx_id(ctx) };
    let bytes = if length == 0 {
        &[][..]
    } else {
        assert!(!input.is_null(), "mbedtls_sha256_update non-empty input must be non-null");
        // SAFETY: caller supplied a live readable slice of `length` bytes.
        unsafe { core::slice::from_raw_parts(input, length) }
    };
    let mut state = STATE.lock().unwrap();
    let result = if state.update_err != 0 {
        let code = state.update_err;
        state.update_err = 0;
        code
    } else if let Some(active) = state.contexts.get_mut(&id) {
        if active.started {
            active.data.extend_from_slice(bytes);
            0
        } else {
            REFUSED_CODE
        }
    } else {
        REFUSED_CODE
    };
    state.trace.push(format!("update:{id}:len={length}:{result}"));
    result
}

#[unsafe(no_mangle)]
unsafe extern "C" fn mbedtls_sha256_finish(ctx: *mut RawContext, output: *mut u8) -> c_int {
    assert!(!output.is_null(), "mbedtls_sha256_finish must receive non-null output");
    // SAFETY: C-ABI caller supplies null or a valid initialized `RawContext`.
    let id = unsafe { ctx_id(ctx) };
    let mut state = STATE.lock().unwrap();
    let result = if state.finish_err != 0 {
        let code = state.finish_err;
        state.finish_err = 0;
        // SAFETY: C-ABI caller supplies a live writable 32-byte digest buffer.
        unsafe { scribble(output) };
        code
    } else if let Some(active) = state.contexts.get(&id) {
        if active.started {
            let digest = model_digest(&active.data);
            // SAFETY: caller supplied a live writable 32-byte digest buffer.
            unsafe { core::ptr::copy_nonoverlapping(digest.as_ptr(), output, 32) };
            0
        } else {
            REFUSED_CODE
        }
    } else {
        REFUSED_CODE
    };
    state.trace.push(format!("finish:{id}:{result}"));
    result
}

#[unsafe(no_mangle)]
unsafe extern "C" fn mbedtls_sha256(
    input: *const u8,
    length: usize,
    output: *mut u8,
    is224: c_int,
) -> c_int {
    assert!(!output.is_null(), "mbedtls_sha256 must receive non-null output");
    let bytes = if length == 0 {
        &[][..]
    } else {
        assert!(!input.is_null(), "mbedtls_sha256 non-empty input must be non-null");
        // SAFETY: caller supplied a live readable slice of `length` bytes.
        unsafe { core::slice::from_raw_parts(input, length) }
    };
    let mut state = STATE.lock().unwrap();
    let result = if state.oneshot_err != 0 {
        let code = state.oneshot_err;
        state.oneshot_err = 0;
        // SAFETY: C-ABI caller supplies a live writable 32-byte digest buffer.
        unsafe { scribble(output) };
        code
    } else if is224 != 0 {
        REFUSED_CODE
    } else {
        let digest = model_digest(bytes);
        // SAFETY: caller supplied a live writable 32-byte digest buffer.
        unsafe { core::ptr::copy_nonoverlapping(digest.as_ptr(), output, 32) };
        0
    };
    state.trace.push(format!("oneshot:len={length}:is224={is224}:{result}"));
    result
}

fn check_layout_and_zeroed() {
    assert_eq!(
        core::mem::size_of::<Context>(),
        116,
        "newt_c3_board::sha256::Context size must match pinned 116-byte ESP32-C3 layout"
    );
    assert_eq!(
        core::mem::align_of::<Context>(),
        4,
        "newt_c3_board::sha256::Context alignment must match pinned 4-byte ESP32-C3 layout"
    );
    let zeroed = Context::zeroed();
    // SAFETY: Context is a #[repr(C)] plain-data struct of initialized scalar fields.
    let raw_bytes = unsafe {
        core::slice::from_raw_parts((&zeroed as *const Context).cast::<u8>(), core::mem::size_of::<Context>())
    };
    assert!(
        raw_bytes.iter().all(|&byte| byte == 0),
        "Context::zeroed() must zero all 116 bytes"
    );
}

fn check_direct_salamander_leaves() {
    STATE.lock().unwrap().reset();
    let mut ctx = Context::zeroed();
    let mut out = [0xAAu8; 32];

    // SAFETY: scripted host fakes satisfy the pinned C-ABI contract.
    unsafe {
        sha256::init(&mut ctx);
        assert_eq!(
            STATE.lock().unwrap().contexts.len(),
            1,
            "newt_c3_board::sha256::init must initialize the context via mbedtls_sha256_init"
        );
        assert_eq!(
            sha256::starts(&mut ctx),
            0,
            "newt_c3_board::sha256::starts must forward is224=0 and return 0 on success"
        );
        assert_eq!(
            sha256::update(&mut ctx, b"hello "),
            0,
            "newt_c3_board::sha256::update must return 0 on success"
        );
        assert_eq!(
            sha256::update(&mut ctx, b""),
            0,
            "newt_c3_board::sha256::update must allow empty slices"
        );
        assert_eq!(
            sha256::update(&mut ctx, b"world"),
            0,
            "newt_c3_board::sha256::update must accumulate subsequent chunks"
        );
        assert_eq!(
            sha256::finish(&mut ctx, &mut out),
            0,
            "newt_c3_board::sha256::finish must return 0 on success"
        );
        sha256::free(&mut ctx);
    }

    assert_eq!(
        out,
        model_digest(b"hello world"),
        "newt_c3_board::sha256 incremental pipeline must produce exact digest"
    );
    assert!(
        STATE.lock().unwrap().contexts.is_empty(),
        "newt_c3_board::sha256::free must release the active context"
    );
    assert_eq!(
        take_trace(),
        vec![
            "init:1",
            "starts:1:is224=0:0",
            "update:1:len=6:0",
            "update:1:len=0:0",
            "update:1:len=5:0",
            "finish:1:0",
            "free:1",
        ],
        "newt_c3_board::sha256 incremental leaves must invoke init/starts(is224=0)/update/finish/free in order"
    );

    // One-shot forwarding + empty input.
    let mut oneshot_out = [0u8; 32];
    // SAFETY: scripted host fakes satisfy the pinned C-ABI contract.
    let rc = unsafe { sha256::one_shot(b"lantern-book", &mut oneshot_out) };
    assert_eq!(
        rc, 0,
        "newt_c3_board::sha256::one_shot must forward is224=0 and return 0 on success"
    );
    assert_eq!(oneshot_out, model_digest(b"lantern-book"));
    let mut empty_out = [0xAAu8; 32];
    // SAFETY: scripted host fakes satisfy the pinned C-ABI contract.
    let empty_rc = unsafe { sha256::one_shot(b"", &mut empty_out) };
    assert_eq!(
        empty_rc, 0,
        "newt_c3_board::sha256::one_shot must succeed on empty input"
    );
    assert_eq!(empty_out, model_digest(b""));
    assert_eq!(
        take_trace(),
        vec!["oneshot:len=12:is224=0:0", "oneshot:len=0:is224=0:0"],
        "newt_c3_board::sha256::one_shot must pass exact length and is224=0 for nonempty and empty inputs"
    );

    // Exact error return propagation for starts / update / finish / one_shot.
    STATE.lock().unwrap().reset();
    let mut err_ctx = Context::zeroed();
    // SAFETY: scripted host fakes satisfy the pinned C-ABI contract.
    unsafe {
        sha256::init(&mut err_ctx);

        STATE.lock().unwrap().starts_err = -0x0011;
        assert_eq!(
            sha256::starts(&mut err_ctx),
            -0x0011,
            "newt_c3_board::sha256::starts must propagate exact mbedTLS error code"
        );
        assert_eq!(sha256::starts(&mut err_ctx), 0);

        STATE.lock().unwrap().update_err = -0x0022;
        assert_eq!(
            sha256::update(&mut err_ctx, b"abc"),
            -0x0022,
            "newt_c3_board::sha256::update must propagate exact mbedTLS error code"
        );

        STATE.lock().unwrap().finish_err = -0x0033;
        let mut bad_digest = [0u8; 32];
        assert_eq!(
            sha256::finish(&mut err_ctx, &mut bad_digest),
            -0x0033,
            "newt_c3_board::sha256::finish must propagate exact mbedTLS error code"
        );

        sha256::free(&mut err_ctx);

        STATE.lock().unwrap().oneshot_err = -0x0044;
        assert_eq!(
            sha256::one_shot(b"xyz", &mut bad_digest),
            -0x0044,
            "newt_c3_board::sha256::one_shot must propagate exact mbedTLS error code"
        );
    }
    assert!(STATE.lock().unwrap().contexts.is_empty());
}

static OWNER_YIELDS: AtomicU32 = AtomicU32::new(0);
fn owner_yield_hook() {
    OWNER_YIELDS.fetch_add(1, Ordering::Relaxed);
}

struct SliceSource<'a> {
    bytes: &'a [u8],
    step: usize,
    reported_size: u64,
    size_after_reads: Option<u64>,
    override_got: Option<i32>,
    reads: usize,
}

impl<'a> SliceSource<'a> {
    fn new(bytes: &'a [u8], step: usize) -> Self {
        Self {
            bytes,
            step,
            reported_size: bytes.len() as u64,
            size_after_reads: None,
            override_got: None,
            reads: 0,
        }
    }
}

impl BookSource for SliceSource<'_> {
    fn size(&self) -> u64 {
        if self.reads > 0 {
            if let Some(changed) = self.size_after_reads {
                return changed;
            }
        }
        self.reported_size
    }

    fn read_at(&mut self, offset: u64, out: &mut [u8]) -> i32 {
        self.reads += 1;
        if let Some(forced) = self.override_got {
            return forced;
        }
        let Ok(start) = usize::try_from(offset) else {
            return -1;
        };
        if start >= self.bytes.len() {
            return 0;
        }
        let n = (self.bytes.len() - start).min(out.len()).min(self.step);
        out[..n].copy_from_slice(&self.bytes[start..start + n]);
        n as i32
    }
}

struct RecordingObserver {
    clock: AtomicU32,
    events: Mutex<Vec<String>>,
}

impl RecordingObserver {
    fn new() -> Self {
        Self {
            clock: AtomicU32::new(100),
            events: Mutex::new(Vec::new()),
        }
    }
}

impl reader_hash::SourceHashObserver for RecordingObserver {
    fn micros(&self) -> u32 {
        self.clock.fetch_add(10, Ordering::Relaxed)
    }

    fn hash(&self, operation: ReaderHashOperation, _microseconds: u32, bytes: u32) {
        let label = match operation {
            ReaderHashOperation::Begin => "obs:begin",
            ReaderHashOperation::Update => "obs:update",
            ReaderHashOperation::Wait => "obs:wait",
            ReaderHashOperation::End => "obs:end",
        };
        self.events.lock().unwrap().push(format!("{label}:{bytes}"));
        STATE.lock().unwrap().trace.push(format!("{label}:{bytes}"));
    }
}

fn check_firmware_reader_hash() {
    // 1. MbedHasher incremental lifecycle + yield credit carried across begin() and into MbedLoan + Drop frees context.
    STATE.lock().unwrap().reset();
    OWNER_YIELDS.store(0, Ordering::Relaxed);
    let chunk_40k = vec![0x5Au8; 40_000];
    let chunk_25536 = vec![0xA5u8; 25_536];
    let chunk_50k = vec![0x3Cu8; 50_000];
    let chunk_15536 = vec![0xC3u8; 15_536];
    let mut digest = [0u8; 32];
    {
        // SAFETY: scripted host fakes satisfy the pinned C-ABI contract.
        let mut hasher = unsafe { reader_hash::MbedHasher::new(Some(owner_yield_hook)) };
        assert!(hasher.begin(), "MbedHasher::begin must succeed");
        assert!(hasher.update(&chunk_40k), "MbedHasher::update 40000 bytes must succeed");
        assert_eq!(OWNER_YIELDS.load(Ordering::Relaxed), 0);

        // Partial yield credit (40000) must carry across begin() so 25536 more bytes hits 65536.
        assert!(hasher.begin(), "second MbedHasher::begin must preserve accumulated yield credit");
        assert!(hasher.update(&chunk_25536), "MbedHasher::update 25536 bytes must hit yield threshold");
        assert_eq!(
            OWNER_YIELDS.load(Ordering::Relaxed),
            1,
            "MbedHasher::begin must preserve partial yield credit across hashes"
        );
        assert!(hasher.finish(&mut digest), "MbedHasher::finish must succeed");
        assert_eq!(digest, model_digest(&chunk_25536));

        // Carry 50000 bytes of credit into MbedLoan across loan.begin(); 15536 more hits 65536 on loan hook.
        assert!(hasher.begin());
        assert!(hasher.update(&chunk_50k));
        assert_eq!(OWNER_YIELDS.load(Ordering::Relaxed), 1);

        let loan_yields = AtomicU32::new(0);
        let loan_hook = || {
            loan_yields.fetch_add(1, Ordering::Relaxed);
        };
        let mut loan = hasher.borrow_with_yield(&loan_hook);
        assert!(loan.begin());
        assert!(loan.update(&chunk_15536));
        assert_eq!(
            loan_yields.load(Ordering::Relaxed),
            1,
            "MbedLoan must inherit accumulated yield credit across begin() and fire loan hook at 65536"
        );
        assert_eq!(
            OWNER_YIELDS.load(Ordering::Relaxed),
            1,
            "MbedLoan yield must call loan hook rather than owner hook"
        );
        let mut loan_digest = [0u8; 32];
        assert!(loan.finish(&mut loan_digest));
        assert_eq!(loan_digest, model_digest(&chunk_15536));
    }
    assert!(
        STATE.lock().unwrap().contexts.is_empty(),
        "MbedHasher::drop must release context via newt_c3_board::sha256::free"
    );

    // 2. MbedHasher error paths return false.
    STATE.lock().unwrap().reset();
    {
        // SAFETY: scripted host fakes satisfy the pinned C-ABI contract.
        let mut hasher = unsafe { reader_hash::MbedHasher::new(None) };
        STATE.lock().unwrap().starts_err = -0x0011;
        assert!(!hasher.begin(), "MbedHasher::begin must fail on nonzero starts status");
        assert!(hasher.begin());
        STATE.lock().unwrap().update_err = -0x0022;
        assert!(!hasher.update(b"bad"), "MbedHasher::update must fail on nonzero update status");
        STATE.lock().unwrap().finish_err = -0x0033;
        let mut out = [0u8; 32];
        assert!(!hasher.finish(&mut out), "MbedHasher::finish must fail on nonzero finish status");
    }
    assert!(
        STATE.lock().unwrap().contexts.is_empty(),
        "MbedHasher::drop must still free context after errors"
    );

    // 3. PackageHasher and package_hash: size bound, success, and error does not clobber output.
    STATE.lock().unwrap().reset();
    let mut pkg = reader_hash::PackageHasher::from_live_sdk();
    let mut pkg_out = [0x33u8; 32];
    assert!(pkg.hash(b"route-key", &mut pkg_out));
    assert_eq!(pkg_out, model_digest(b"route-key"));

    let oversized = vec![0x11u8; 8193];
    let sentinel = [0x77u8; 32];
    pkg_out = sentinel;
    assert!(!pkg.hash(&oversized, &mut pkg_out), "package_hash must reject inputs > 8192 bytes");
    assert_eq!(pkg_out, sentinel, "package_hash rejection must leave output untouched");

    STATE.lock().unwrap().oneshot_err = -0x0055;
    assert!(
        !pkg.hash(b"fail-oneshot", &mut pkg_out),
        "package_hash must return false when newt_c3_board::sha256::one_shot returns nonzero"
    );
    assert_eq!(
        pkg_out, sentinel,
        "package_hash must keep caller output untouched when one_shot fails"
    );

    // 4. hash_source: multi-chunk, yield, observer ordering (free precedes obs:end), guard checks, and error cleanup.
    STATE.lock().unwrap().reset();
    let payload: Vec<u8> = (0..70000usize).map(|i| (i.wrapping_mul(31) & 0xff) as u8).collect();
    let mut src = SliceSource::new(&payload, 1024);
    let mut src_out = [0u8; 32];
    let mut yields = 0u32;
    let observer = RecordingObserver::new();
    // SAFETY: scripted host fakes satisfy the pinned C-ABI contract.
    let ok = unsafe {
        reader_hash::hash_source(&mut src, &mut src_out, &mut || yields += 1, Some(&observer))
    };
    assert!(ok, "hash_source must succeed over valid source");
    assert_eq!(src_out, model_digest(&payload));
    assert_eq!(yields, 1, "hash_source must yield once across 70000 bytes");
    assert!(
        STATE.lock().unwrap().contexts.is_empty(),
        "hash_source must free its TemporaryContext via newt_c3_board::sha256::free"
    );
    let trace = take_trace();
    let free_pos = trace
        .iter()
        .position(|entry| entry == "free:1")
        .expect("hash_source must record context free");
    let end_pos = trace
        .iter()
        .position(|entry| entry == "obs:end:0")
        .expect("hash_source must record observer end");
    assert!(free_pos < end_pos, "hash_source context free must precede Trace::drop End");

    // Empty source fails immediately before initializing a context.
    STATE.lock().unwrap().reset();
    let mut empty_src = SliceSource::new(b"", 1024);
    let mut unused_out = [0u8; 32];
    // SAFETY: scripted host fakes satisfy the pinned C-ABI contract.
    assert!(!unsafe { reader_hash::hash_source(&mut empty_src, &mut unused_out, &mut || {}, None) });
    assert!(take_trace().is_empty(), "hash_source must not call init on zero-length source");

    // Overreported read_at (> want), zero read, and negative read all fail cleanly without calling update.
    for forced in [0i32, -1, 11] {
        STATE.lock().unwrap().reset();
        let mut bad_read = SliceSource::new(b"small-book", 1024);
        bad_read.override_got = Some(forced);
        let mut out = [0u8; 32];
        // SAFETY: scripted host fakes satisfy the pinned C-ABI contract.
        let ok = unsafe { reader_hash::hash_source(&mut bad_read, &mut out, &mut || {}, None) };
        assert!(!ok, "hash_source must reject invalid read_at return ({forced})");
        assert!(STATE.lock().unwrap().contexts.is_empty());
        let events = take_trace();
        assert!(
            !events.iter().any(|entry| entry.starts_with("update:")),
            "hash_source must not pass invalid read_at return ({forced}) into update"
        );
    }

    // Source size drift between start and finish fails before calling finish and still frees context.
    STATE.lock().unwrap().reset();
    let mut drifted = SliceSource::new(b"small-book", 1024);
    drifted.size_after_reads = Some(12);
    let mut out = [0u8; 32];
    // SAFETY: scripted host fakes satisfy the pinned C-ABI contract.
    let ok = unsafe { reader_hash::hash_source(&mut drifted, &mut out, &mut || {}, None) };
    assert!(!ok, "hash_source must reject source size change before finish");
    assert!(STATE.lock().unwrap().contexts.is_empty());
    let events = take_trace();
    assert!(
        !events.iter().any(|entry| entry.starts_with("finish:")),
        "hash_source must not call finish when source.size() changed"
    );

    // hash_source error cleanup (starts/update/finish errors all free context).
    for which in ["starts", "update", "finish"] {
        STATE.lock().unwrap().reset();
        match which {
            "starts" => STATE.lock().unwrap().starts_err = -0x0011,
            "update" => STATE.lock().unwrap().update_err = -0x0022,
            "finish" => STATE.lock().unwrap().finish_err = -0x0033,
            _ => unreachable!(),
        }
        let mut small = SliceSource::new(b"small-book", 1024);
        let mut fail_out = [0u8; 32];
        // SAFETY: scripted host fakes satisfy the pinned C-ABI contract.
        let ok = unsafe { reader_hash::hash_source(&mut small, &mut fail_out, &mut || {}, None) };
        assert!(!ok, "hash_source must return false on {which} failure");
        assert!(
            STATE.lock().unwrap().contexts.is_empty(),
            "hash_source must free TemporaryContext even on {which} failure"
        );
    }
}

fn main() {
    check_layout_and_zeroed();
    check_direct_salamander_leaves();
    check_firmware_reader_hash();
    println!("PASS sha256 leaves: layout, Salamander leaves, error propagation, MbedHasher, PackageHasher, and hash_source");
}
