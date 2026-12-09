// SPDX-License-Identifier: MIT
//! Exercises the moved Salamander NVS SDK leaves (`newt_nvs_guard::sdk::*`) and
//! the real `rust/firmware/nvs/{nvs.rs,sdk.rs,sdk/leaf.rs,sdk/ports.rs}` over
//! scripted C-ABI `newt_nvs_*` fakes.
use core::ffi::{CStr, c_char, c_void};
use std::collections::BTreeMap;
use std::sync::Mutex;

#[allow(dead_code)]
#[path = "../../firmware/nvs/nvs.rs"]
pub mod nvs;
#[allow(dead_code)]
#[path = "../../firmware/nvs/sdk.rs"]
pub mod sdk;

use newt_core::durable::{Backend, BlobRead, Commit, StorageOpen, commit_bytes};
use nvs::{Native, NativeError, NvsBlobBackend};
use sdk::Sdk552;

const ESP_ERR_NVS_READ_ONLY: i32 = 0x1104;
const ESP_ERR_NVS_INVALID_HANDLE: i32 = 0x1107;
const ESP_ERR_NVS_INVALID_LENGTH: i32 = 0x110c;

struct FakeNvs {
    ready: u8,
    issue: u8,
    next_handle: u32,
    open_err: i32,
    get_err: i32,
    set_err: i32,
    commit_err: i32,
    erase_err: i32,
    handles: BTreeMap<u32, (String, bool)>,
    store: BTreeMap<(String, String), Vec<u8>>,
    trace: Vec<String>,
}

impl FakeNvs {
    const fn new() -> Self {
        Self {
            ready: 1,
            issue: 0,
            next_handle: 10,
            open_err: 0,
            get_err: 0,
            set_err: 0,
            commit_err: 0,
            erase_err: 0,
            handles: BTreeMap::new(),
            store: BTreeMap::new(),
            trace: Vec::new(),
        }
    }

    fn reset(&mut self) {
        self.ready = 1;
        self.issue = 0;
        self.next_handle = 10;
        self.open_err = 0;
        self.get_err = 0;
        self.set_err = 0;
        self.commit_err = 0;
        self.erase_err = 0;
        self.handles.clear();
        self.store.clear();
        self.trace.clear();
    }
}

static STATE: Mutex<FakeNvs> = Mutex::new(FakeNvs::new());

fn take_trace() -> Vec<String> {
    core::mem::take(&mut STATE.lock().unwrap().trace)
}

#[unsafe(no_mangle)]
extern "C" fn newt_nvs_ready() -> u8 {
    let mut state = STATE.lock().unwrap();
    let ready = state.ready;
    state.trace.push(format!("ready:{ready}"));
    ready
}

#[unsafe(no_mangle)]
extern "C" fn newt_nvs_issue() -> u8 {
    let mut state = STATE.lock().unwrap();
    let issue = state.issue;
    state.trace.push(format!("issue:{issue}"));
    issue
}

#[unsafe(no_mangle)]
unsafe extern "C" fn newt_nvs_open(name: *const c_char, readonly: u8, handle: *mut u32) -> i32 {
    // SAFETY: test callers pass valid NUL-terminated CStr and &mut u32.
    let ns = unsafe { CStr::from_ptr(name) }.to_str().unwrap().to_string();
    let mut state = STATE.lock().unwrap();
    state.trace.push(format!("open:{ns}:{readonly}"));
    if state.open_err != 0 {
        return state.open_err;
    }
    if readonly != 0 && !state.store.keys().any(|(space, _)| space == &ns) {
        return NativeError::NOT_FOUND.code();
    }
    let assigned = state.next_handle;
    state.next_handle += 1;
    state.handles.insert(assigned, (ns, readonly != 0));
    // SAFETY: caller supplied a live exclusive handle pointer.
    unsafe { *handle = assigned };
    0
}

#[unsafe(no_mangle)]
extern "C" fn newt_nvs_close(handle: u32) {
    let mut state = STATE.lock().unwrap();
    state.trace.push(format!("close:{handle}"));
    state.handles.remove(&handle);
}

#[unsafe(no_mangle)]
unsafe extern "C" fn newt_nvs_get(
    handle: u32,
    key: *const c_char,
    output: *mut c_void,
    size: *mut usize,
) -> i32 {
    // SAFETY: test callers pass valid NUL-terminated CStr and &mut usize.
    let key_str = unsafe { CStr::from_ptr(key) }.to_str().unwrap().to_string();
    let requested = unsafe { *size };
    let mut state = STATE.lock().unwrap();
    let kind = if output.is_null() { "query" } else { "data" };
    state
        .trace
        .push(format!("get:{kind}:{handle}:{key_str}:{requested}"));
    let Some((ns, _)) = state.handles.get(&handle).cloned() else {
        return ESP_ERR_NVS_INVALID_HANDLE;
    };
    if state.get_err != 0 {
        return state.get_err;
    }
    let Some(bytes) = state.store.get(&(ns, key_str)).cloned() else {
        return NativeError::NOT_FOUND.code();
    };
    if output.is_null() {
        // SAFETY: size is valid for the synchronous call.
        unsafe { *size = bytes.len() };
        return 0;
    }
    if requested < bytes.len() {
        // SAFETY: size is valid for the synchronous call.
        unsafe { *size = bytes.len() };
        return ESP_ERR_NVS_INVALID_LENGTH;
    }
    // Never write past `bytes.len()`; test capacity-guard controls do not store
    // blobs larger than the caller buffer, and keep `output` untouched on error.
    // SAFETY: caller buffer is at least `requested >= bytes.len()` bytes when
    // the capacity guard holds; capacity-guard negative test uses an empty store
    // or checks trace before reaching here.
    unsafe {
        core::ptr::copy_nonoverlapping(bytes.as_ptr(), output.cast::<u8>(), bytes.len());
        *size = bytes.len();
    }
    0
}

#[unsafe(no_mangle)]
unsafe extern "C" fn newt_nvs_set(
    handle: u32,
    key: *const c_char,
    bytes: *const c_void,
    size: usize,
) -> i32 {
    // SAFETY: test callers pass valid NUL-terminated CStr and slice pointer/length.
    let key_str = unsafe { CStr::from_ptr(key) }.to_str().unwrap().to_string();
    let data = if size == 0 {
        Vec::new()
    } else {
        // SAFETY: non-zero slice is live for this synchronous call.
        unsafe { core::slice::from_raw_parts(bytes.cast::<u8>(), size) }.to_vec()
    };
    let mut state = STATE.lock().unwrap();
    state.trace.push(format!("set:{handle}:{key_str}:{size}"));
    let Some((ns, readonly)) = state.handles.get(&handle).cloned() else {
        return ESP_ERR_NVS_INVALID_HANDLE;
    };
    if readonly {
        return ESP_ERR_NVS_READ_ONLY;
    }
    if state.set_err != 0 {
        return state.set_err;
    }
    state.store.insert((ns, key_str), data);
    0
}

#[unsafe(no_mangle)]
extern "C" fn newt_nvs_commit(handle: u32) -> i32 {
    let mut state = STATE.lock().unwrap();
    state.trace.push(format!("commit:{handle}"));
    if !state.handles.contains_key(&handle) {
        return ESP_ERR_NVS_INVALID_HANDLE;
    }
    if state.commit_err != 0 {
        return state.commit_err;
    }
    0
}

#[unsafe(no_mangle)]
unsafe extern "C" fn newt_nvs_erase(handle: u32, key: *const c_char) -> i32 {
    // SAFETY: test callers pass valid NUL-terminated CStr.
    let key_str = unsafe { CStr::from_ptr(key) }.to_str().unwrap().to_string();
    let mut state = STATE.lock().unwrap();
    state.trace.push(format!("erase:{handle}:{key_str}"));
    let Some((ns, readonly)) = state.handles.get(&handle).cloned() else {
        return ESP_ERR_NVS_INVALID_HANDLE;
    };
    if readonly {
        return ESP_ERR_NVS_READ_ONLY;
    }
    if state.erase_err != 0 {
        return state.erase_err;
    }
    if state.store.remove(&(ns, key_str)).is_some() {
        0
    } else {
        NativeError::NOT_FOUND.code()
    }
}

fn check_direct_salamander_leaves() {
    STATE.lock().unwrap().reset();

    // storage_ready forwards exact truthiness from newt_nvs_ready.
    for (raw, expected) in [(0u8, false), (1, true), (2, true)] {
        STATE.lock().unwrap().ready = raw;
        // SAFETY: host test owns the scripted newt_nvs_* fakes.
        let got = unsafe { newt_nvs_guard::sdk::storage_ready() };
        assert_eq!(
            got, expected,
            "newt_nvs_guard::sdk::storage_ready must match newt_nvs_ready != 0"
        );
    }
    assert_eq!(take_trace(), vec!["ready:0", "ready:1", "ready:2"]);

    // storage_issue preserves named and unnamed raw NvsIssue bytes verbatim.
    for raw in [0u8, 1, 2, 3, 42, 255] {
        STATE.lock().unwrap().issue = raw;
        // SAFETY: host test owns the scripted newt_nvs_* fakes.
        let got = unsafe { newt_nvs_guard::sdk::storage_issue() };
        assert_eq!(
            got, raw,
            "newt_nvs_guard::sdk::storage_issue must forward exact NvsIssue byte"
        );
    }
    assert_eq!(
        take_trace(),
        vec!["issue:0", "issue:1", "issue:2", "issue:3", "issue:42", "issue:255"]
    );

    // open (RW), set_blob (data + empty), commit, get_blob (query, read, capacity guard),
    // erase_key, close, and open (RO).
    let mut handle = 0u32;
    // SAFETY: host test owns the scripted newt_nvs_* fakes.
    unsafe {
        assert_eq!(
            newt_nvs_guard::sdk::open(c"newt_prefs", false, &mut handle),
            0,
            "newt_nvs_guard::sdk::open RW must succeed and return handle"
        );
        assert_eq!(handle, 10);
        assert_eq!(
            newt_nvs_guard::sdk::set_blob(handle, c"slot0", &[0xde, 0xad, 0xbe, 0xef]),
            0,
            "newt_nvs_guard::sdk::set_blob must forward payload and return 0"
        );
        assert_eq!(
            newt_nvs_guard::sdk::set_blob(handle, c"empty", &[]),
            0,
            "newt_nvs_guard::sdk::set_blob must accept empty slices"
        );
        assert_eq!(
            newt_nvs_guard::sdk::commit(handle),
            0,
            "newt_nvs_guard::sdk::commit must forward handle and return 0"
        );
    }
    assert_eq!(
        take_trace(),
        vec![
            "open:newt_prefs:0",
            "set:10:slot0:4",
            "set:10:empty:0",
            "commit:10",
        ],
        "Salamander open/set_blob/commit must forward exact arguments"
    );

    // Capacity guard: *size > buffer.len() must fail with literal 0x110c before FFI.
    assert_eq!(
        newt_nvs_guard::sdk::INVALID_LENGTH,
        ESP_ERR_NVS_INVALID_LENGTH,
        "newt_nvs_guard::sdk::INVALID_LENGTH must match ESP_ERR_NVS_INVALID_LENGTH (0x110c)"
    );
    let mut small = [0xa5u8; 4];
    let mut oversized = 5usize;
    // SAFETY: host test owns the scripted newt_nvs_* fakes.
    let guard_err =
        unsafe { newt_nvs_guard::sdk::get_blob(handle, c"slot0", Some(&mut small), &mut oversized) };
    assert_eq!(
        guard_err,
        ESP_ERR_NVS_INVALID_LENGTH,
        "get_blob must reject oversized *size with INVALID_LENGTH before calling newt_nvs_get"
    );
    assert_eq!(small, [0xa5u8; 4]);
    assert_eq!(oversized, 5);
    assert!(
        take_trace().is_empty(),
        "get_blob must reject oversized *size with INVALID_LENGTH before calling newt_nvs_get"
    );

    // Query then exact data read, erase, close.
    let mut size = 0usize;
    let mut out = [0u8; 4];
    // SAFETY: host test owns the scripted newt_nvs_* fakes.
    unsafe {
        assert_eq!(newt_nvs_guard::sdk::get_blob(handle, c"slot0", None, &mut size), 0);
        assert_eq!(size, 4);
        assert_eq!(
            newt_nvs_guard::sdk::get_blob(handle, c"slot0", Some(&mut out), &mut size),
            0
        );
        assert_eq!(out, [0xde, 0xad, 0xbe, 0xef]);
        assert_eq!(
            newt_nvs_guard::sdk::erase_key(handle, c"empty"),
            0,
            "newt_nvs_guard::sdk::erase_key must forward handle and key"
        );
        newt_nvs_guard::sdk::close(handle);
    }
    assert_eq!(
        take_trace(),
        vec![
            "get:query:10:slot0:0",
            "get:data:10:slot0:4",
            "erase:10:empty",
            "close:10",
        ],
        "Salamander get_blob/erase_key/close must forward exact arguments"
    );

    // Read-only open forwards readonly=1 and rejects mutations with 0x1104.
    let mut ro_handle = 0u32;
    // SAFETY: host test owns the scripted newt_nvs_* fakes.
    unsafe {
        assert_eq!(
            newt_nvs_guard::sdk::open(c"newt_prefs", true, &mut ro_handle),
            0,
            "newt_nvs_guard::sdk::open RO must forward readonly=1"
        );
        assert_eq!(
            newt_nvs_guard::sdk::set_blob(ro_handle, c"slot0", &[1]),
            ESP_ERR_NVS_READ_ONLY
        );
        assert_eq!(
            newt_nvs_guard::sdk::erase_key(ro_handle, c"slot0"),
            ESP_ERR_NVS_READ_ONLY
        );
        newt_nvs_guard::sdk::close(ro_handle);
    }
    assert_eq!(
        take_trace(),
        vec![
            "open:newt_prefs:1",
            "set:11:slot0:1",
            "erase:11:slot0",
            "close:11",
        ],
        "newt_nvs_guard::sdk::open RO must forward readonly=1 and close must forward handle"
    );

    // Error code preservation across open/get/set/commit/erase on an opened handle.
    let mut err_handle = 0u32;
    // SAFETY: host test owns the scripted newt_nvs_* fakes.
    unsafe {
        assert_eq!(
            newt_nvs_guard::sdk::open(c"newt_prefs", false, &mut err_handle),
            0
        );
    }
    {
        let mut state = STATE.lock().unwrap();
        state.open_err = 0x103;
        state.get_err = 0x1106;
        state.set_err = 0x1105;
        state.commit_err = -1;
        state.erase_err = 0x1108;
    }
    let mut read_len = 0usize;
    // SAFETY: host test owns the scripted newt_nvs_* fakes.
    unsafe {
        assert_eq!(newt_nvs_guard::sdk::open(c"x", false, &mut ro_handle), 0x103);
        assert_eq!(
            newt_nvs_guard::sdk::get_blob(err_handle, c"slot0", None, &mut read_len),
            0x1106,
            "newt_nvs_guard::sdk::get_blob on opened handle must propagate native error codes verbatim"
        );
        assert_eq!(newt_nvs_guard::sdk::set_blob(err_handle, c"k", &[1]), 0x1105);
        assert_eq!(newt_nvs_guard::sdk::commit(err_handle), -1);
        assert_eq!(newt_nvs_guard::sdk::erase_key(err_handle, c"slot0"), 0x1108);
        newt_nvs_guard::sdk::close(err_handle);
    }
    // With injected faults still active, invalid (0) and closed (ro_handle)
    // handles must still return ESP_ERR_NVS_INVALID_HANDLE (0x1107), and a
    // read-only handle must still return ESP_ERR_NVS_READ_ONLY (0x1104) on
    // set/erase before any injected fault is consulted.
    let mut probe_size = 0usize;
    // SAFETY: host test owns the scripted newt_nvs_* fakes.
    unsafe {
        for bad_handle in [0u32, ro_handle] {
            assert_eq!(
                newt_nvs_guard::sdk::get_blob(bad_handle, c"slot0", None, &mut probe_size),
                ESP_ERR_NVS_INVALID_HANDLE,
                "invalid or closed handle get_blob must return ESP_ERR_NVS_INVALID_HANDLE (0x1107)"
            );
            assert_eq!(
                newt_nvs_guard::sdk::set_blob(bad_handle, c"slot0", &[1]),
                ESP_ERR_NVS_INVALID_HANDLE
            );
            assert_eq!(
                newt_nvs_guard::sdk::commit(bad_handle),
                ESP_ERR_NVS_INVALID_HANDLE
            );
            assert_eq!(
                newt_nvs_guard::sdk::erase_key(bad_handle, c"slot0"),
                ESP_ERR_NVS_INVALID_HANDLE
            );
            newt_nvs_guard::sdk::close(bad_handle);
        }
    }
    STATE.lock().unwrap().open_err = 0;
    let mut ro_fault_handle = 0u32;
    // SAFETY: host test owns the scripted newt_nvs_* fakes.
    unsafe {
        assert_eq!(
            newt_nvs_guard::sdk::open(c"newt_prefs", true, &mut ro_fault_handle),
            0
        );
        assert_eq!(
            newt_nvs_guard::sdk::set_blob(ro_fault_handle, c"slot0", &[1]),
            ESP_ERR_NVS_READ_ONLY
        );
        assert_eq!(
            newt_nvs_guard::sdk::erase_key(ro_fault_handle, c"slot0"),
            ESP_ERR_NVS_READ_ONLY
        );
        newt_nvs_guard::sdk::close(ro_fault_handle);
    }
    {
        let mut state = STATE.lock().unwrap();
        state.get_err = 0;
        state.set_err = 0;
        state.commit_err = 0;
        state.erase_err = 0;
    }
    take_trace();
}

fn check_firmware_sdk_leaf_and_backend() {
    STATE.lock().unwrap().reset();
    // SAFETY: single host test lease over the scripted newt_nvs_* fakes.
    let mut sdk = unsafe { Sdk552::from_exclusive_firmware_lease() };

    assert!(sdk.readback_durable());

    STATE.lock().unwrap().issue = 2;
    assert_eq!(
        sdk.storage_issue(),
        2,
        "Sdk552::storage_issue must forward through leaf to newt_nvs_guard::sdk::storage_issue"
    );
    assert_eq!(take_trace(), vec!["issue:2"]);

    // Missing namespace on readonly open returns StorageOpen::Missing.
    {
        let mut backend = NvsBlobBackend::new(&mut sdk);
        assert_eq!(
            backend.begin("newt_prefs", true),
            StorageOpen::Missing,
            "Sdk552 RO open of missing namespace must forward readonly=true and map NOT_FOUND"
        );
        backend.end();
    }
    assert_eq!(
        take_trace(),
        vec!["ready:1", "open:newt_prefs:1"],
        "Sdk552 RO open must pass readonly=1 through leaf"
    );

    // Full RW write + commit + readback, then RO readback via Sdk552::with_ports.
    {
        let mut backend = NvsBlobBackend::new(&mut sdk);
        assert_eq!(backend.begin("newt_prefs", false), StorageOpen::Opened);
        let mut readback = [0u8; 4];
        assert_eq!(
            commit_bytes(&mut backend, "slot0", &[1, 2, 3, 4], &mut readback),
            Commit::Saved
        );
        assert_eq!(readback, [1, 2, 3, 4]);
        assert!(!backend.write_rejected());
        backend.end();
    }
    assert_eq!(
        take_trace(),
        vec![
            "ready:1",
            "open:newt_prefs:0",
            "set:10:slot0:4",
            "commit:10",
            "get:query:10:slot0:0",
            "get:data:10:slot0:4",
            "close:10",
        ],
        "NvsBlobBackend over Sdk552 must execute ready/open/set/commit/close"
    );

    sdk.with_ports(|mut first, mut second| {
        assert!(first.storage_ready());
        assert!(second.readback_durable());
        let mut b1 = NvsBlobBackend::new(&mut first);
        assert_eq!(b1.begin("newt_prefs", true), StorageOpen::Opened);
        let mut buf = [0u8; 4];
        assert_eq!(b1.read_blob("slot0", &mut buf), BlobRead::Present(4));
        assert_eq!(buf, [1, 2, 3, 4]);
        b1.end();

        // Direct SdkPort capacity guard check before FFI against literal 0x110c.
        let mut size = 9usize;
        let err = second.get_blob(10, c"slot0", Some(&mut buf), &mut size);
        assert_eq!(err, NativeError::from_code(ESP_ERR_NVS_INVALID_LENGTH));

        // Exercise SdkPort::set_blob + commit + readback + erase_key.
        let mut b2 = NvsBlobBackend::new(&mut second);
        assert_eq!(b2.begin("newt_prefs", false), StorageOpen::Opened);
        let mut verify = [0u8; 4];
        assert_eq!(
            commit_bytes(&mut b2, "slot1", &[5, 6, 7, 8], &mut verify),
            Commit::Saved,
            "SdkPort::set_blob + commit + get_blob must round-trip"
        );
        assert_eq!(verify, [5, 6, 7, 8]);
        assert!(b2.erase_key("slot0"));
        b2.end();
    });
    assert_eq!(
        take_trace(),
        vec![
            "ready:1",
            "ready:1",
            "open:newt_prefs:1",
            "get:query:11:slot0:0",
            "get:data:11:slot0:4",
            "close:11",
            "ready:1",
            "open:newt_prefs:0",
            "set:12:slot1:4",
            "commit:12",
            "get:query:12:slot1:0",
            "get:data:12:slot1:4",
            "erase:12:slot0",
            "commit:12",
            "close:12",
        ],
        "Sdk552::with_ports must forward both ports through leaf and Salamander"
    );

    // Read error injected via newt_nvs_get must surface as BlobRead::Failed.
    STATE.lock().unwrap().get_err = 0x1106;
    {
        let mut backend = NvsBlobBackend::new(&mut sdk);
        assert_eq!(backend.begin("newt_prefs", true), StorageOpen::Opened);
        let mut buf = [0u8; 4];
        assert_eq!(
            backend.read_blob("slot1", &mut buf),
            BlobRead::Failed,
            "native get_blob error must surface as BlobRead::Failed"
        );
        backend.end();
    }
    assert_eq!(
        take_trace(),
        vec![
            "ready:1",
            "open:newt_prefs:1",
            "get:query:13:slot1:0",
            "close:13",
        ]
    );
    STATE.lock().unwrap().get_err = 0;

    // Exercise Sdk552::erase_key directly through NvsBlobBackend.
    {
        let mut backend = NvsBlobBackend::new(&mut sdk);
        assert_eq!(backend.begin("newt_prefs", false), StorageOpen::Opened);
        assert!(
            backend.erase_key("slot1"),
            "Sdk552::erase_key must forward through leaf and commit"
        );
        backend.end();
    }
    assert_eq!(
        take_trace(),
        vec![
            "ready:1",
            "open:newt_prefs:0",
            "erase:14:slot1",
            "commit:14",
            "close:14",
        ]
    );

    // Failed commit must propagate through leaf::commit and reject the write.
    STATE.lock().unwrap().commit_err = -1;
    {
        let mut backend = NvsBlobBackend::new(&mut sdk);
        assert_eq!(backend.begin("newt_prefs", false), StorageOpen::Opened);
        let mut readback = [0u8; 4];
        assert_eq!(
            commit_bytes(&mut backend, "slot1", &[9, 8, 7, 6], &mut readback),
            Commit::Unconfirmed,
            "failed commit through leaf::commit must never acknowledge bytes"
        );
        backend.end();
    }
    assert_eq!(
        take_trace(),
        vec![
            "ready:1",
            "open:newt_prefs:0",
            "set:15:slot1:4",
            "commit:15",
            "close:15",
        ]
    );
    STATE.lock().unwrap().commit_err = 0;

    // Storage not ready prevents open from crossing FFI.
    STATE.lock().unwrap().ready = 0;
    {
        let mut backend = NvsBlobBackend::new(&mut sdk);
        assert_eq!(backend.begin("newt_prefs", false), StorageOpen::Failed);
    }
    assert_eq!(take_trace(), vec!["ready:0"]);
}

fn main() {
    check_direct_salamander_leaves();
    check_firmware_sdk_leaf_and_backend();
    println!("PASS nvs sdk leaves: direct Salamander leaves, capacity guard, Sdk552, SdkPort and NvsBlobBackend");
}
