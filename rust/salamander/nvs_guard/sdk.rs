// SPDX-License-Identifier: MIT

//! Stateless guarded IDF 5.5.2 NVS SDK FFI leaves (`sdk_shim.cpp`).
//!
//! These calls cross into `sdk_shim.cpp`, which forwards to the `--wrap`-guarded
//! ESP-IDF NVS APIs and `nvs_guard` state. No Rust pointer is retained past any
//! synchronous call.
use core::ffi::{CStr, c_char, c_void};

/// `ESP_ERR_NVS_INVALID_LENGTH` (`sdk_shim.cpp` static_assert).
pub const INVALID_LENGTH: i32 = 0x110c;

// SAFETY: matching `sdk_shim.cpp` (and host preview fake) entries forward to
// the pinned IDF 5.5.2 NVS C API and Newt's `nvs_guard` wrappers. Every call
// is synchronous, retains no Rust pointer, validates any `u32` handle value,
// and accesses only the supplied scalar or byte extent; the SDK owns all
// mutable native state.
unsafe extern "C" {
    fn newt_nvs_ready() -> u8;
    fn newt_nvs_issue() -> u8;
    fn newt_nvs_open(name: *const c_char, readonly: u8, handle: *mut u32) -> i32;
    fn newt_nvs_close(handle: u32);
    fn newt_nvs_get(handle: u32, key: *const c_char, output: *mut c_void, size: *mut usize) -> i32;
    fn newt_nvs_set(handle: u32, key: *const c_char, bytes: *const c_void, size: usize) -> i32;
    fn newt_nvs_commit(handle: u32) -> i32;
    fn newt_nvs_erase(handle: u32, key: *const c_char) -> i32;
}

/// Return whether the linked `nvs_guard` reports shared NVS storage as ready.
///
/// # Safety
/// Caller must hold the exclusive firmware NVS SDK lease over the pinned
/// `sdk_shim.cpp` (or matching host fake) and active `nvs_guard` wrappers.
#[inline(always)]
pub unsafe fn storage_ready() -> bool {
    // SAFETY: caller upholds the linked Newt guard and matching ABI contract.
    unsafe { newt_nvs_ready() != 0 }
}

/// Return the guard's raw `NvsIssue` byte, preserving unnamed values verbatim.
///
/// # Safety
/// Caller must hold the exclusive firmware NVS SDK lease over the pinned
/// `sdk_shim.cpp` (or matching host fake) and active `nvs_guard` wrappers.
#[inline(always)]
pub unsafe fn storage_issue() -> u8 {
    // SAFETY: caller upholds the linked Newt guard and matching ABI contract.
    unsafe { newt_nvs_issue() }
}

/// Open a guarded NVS namespace handle and return the raw `esp_err_t`.
///
/// # Safety
/// Caller must hold the exclusive firmware NVS SDK lease over the pinned
/// `sdk_shim.cpp` (or matching host fake) and active `nvs_guard` wrappers.
#[inline(always)]
pub unsafe fn open(name: &CStr, readonly: bool, handle: &mut u32) -> i32 {
    // SAFETY: caller upholds the exclusive NVS lease; `name` is NUL-terminated
    // and `handle` is exclusively borrowed for this synchronous call.
    unsafe { newt_nvs_open(name.as_ptr(), u8::from(readonly), handle) }
}

/// Close an NVS namespace handle (invalid handles are ignored by the SDK/fake).
///
/// # Safety
/// Caller must hold the exclusive firmware NVS SDK lease over the pinned
/// `sdk_shim.cpp` (or matching host fake) and active `nvs_guard` wrappers.
#[inline(always)]
pub unsafe fn close(handle: u32) {
    // SAFETY: caller upholds the exclusive NVS lease; `newt_nvs_close` accepts
    // any scalar handle value and retains no pointers.
    unsafe { newt_nvs_close(handle) }
}

/// Read an NVS blob or query its byte length when `output` is `None`.
///
/// Rejects `*size > buffer.len()` with [`INVALID_LENGTH`] (`0x110c`) before
/// crossing FFI so native code can never write past `output`.
///
/// # Safety
/// Caller must hold the exclusive firmware NVS SDK lease over the pinned
/// `sdk_shim.cpp` (or matching host fake) and active `nvs_guard` wrappers.
#[inline(always)]
pub unsafe fn get_blob(
    handle: u32,
    key: &CStr,
    output: Option<&mut [u8]>,
    size: &mut usize,
) -> i32 {
    if output.as_ref().is_some_and(|buffer| *size > buffer.len()) {
        return INVALID_LENGTH;
    }
    let pointer = output.map_or(core::ptr::null_mut(), |buffer| buffer.as_mut_ptr().cast());
    // SAFETY: caller upholds the exclusive NVS lease; `handle` is validated by
    // the SDK/fake, `key`, `size`, and any non-null `pointer` remain live for
    // this synchronous call, and the guard above ensures any non-null `output`
    // has at least `*size` writable bytes.
    unsafe { newt_nvs_get(handle, key.as_ptr(), pointer, size) }
}

/// Write an NVS blob under `handle` and `key`, returning the raw `esp_err_t`.
///
/// # Safety
/// Caller must hold the exclusive firmware NVS SDK lease over the pinned
/// `sdk_shim.cpp` (or matching host fake) and active `nvs_guard` wrappers.
#[inline(always)]
pub unsafe fn set_blob(handle: u32, key: &CStr, bytes: &[u8]) -> i32 {
    // SAFETY: caller upholds the exclusive NVS lease; `handle` is validated by
    // the SDK/fake and `key`/`bytes` remain borrowed for this synchronous call.
    unsafe { newt_nvs_set(handle, key.as_ptr(), bytes.as_ptr().cast(), bytes.len()) }
}

/// Commit pending writes on `handle`, returning the raw `esp_err_t`.
///
/// # Safety
/// Caller must hold the exclusive firmware NVS SDK lease over the pinned
/// `sdk_shim.cpp` (or matching host fake) and active `nvs_guard` wrappers.
#[inline(always)]
pub unsafe fn commit(handle: u32) -> i32 {
    // SAFETY: caller upholds the exclusive NVS lease; `handle` is validated by
    // the SDK/fake and the shim retains no references or Rust lease state.
    unsafe { newt_nvs_commit(handle) }
}

/// Erase `key` from `handle`, returning the raw `esp_err_t`.
///
/// # Safety
/// Caller must hold the exclusive firmware NVS SDK lease over the pinned
/// `sdk_shim.cpp` (or matching host fake) and active `nvs_guard` wrappers.
#[inline(always)]
pub unsafe fn erase_key(handle: u32, key: &CStr) -> i32 {
    // SAFETY: caller upholds the exclusive NVS lease; `handle` is validated by
    // the SDK/fake and `key` is NUL-terminated through this synchronous call.
    unsafe { newt_nvs_erase(handle, key.as_ptr()) }
}
