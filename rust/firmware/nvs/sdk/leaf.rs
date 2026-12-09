// SPDX-License-Identifier: MIT

//! One implementation of the stateless, guarded IDF 5.5.2 NVS calls.
use super::Sdk552;
use crate::nvs::NativeError;
use core::ffi::CStr;

pub(super) fn storage_ready(_sdk: &Sdk552) -> bool {
    // SAFETY: the borrowed lease requires the linked Newt guard and matching ABI.
    unsafe { newt_nvs_guard::sdk::storage_ready() }
}
pub(super) fn storage_issue(_sdk: &Sdk552) -> u8 {
    // SAFETY: as storage_ready; the guard's frozen NvsIssue value, unnamed values kept.
    unsafe { newt_nvs_guard::sdk::storage_issue() }
}
pub(super) fn open(_sdk: &Sdk552, name: &CStr, readonly: bool, handle: &mut u32) -> Result<(), NativeError> {
    // SAFETY: borrowed lease; CStr and exclusive handle live through this synchronous call.
    NativeError::from_code(unsafe { newt_nvs_guard::sdk::open(name, readonly, handle) })
}
pub(super) fn close(_sdk: &Sdk552, handle: u32) {
    // SAFETY: borrowed lease; Salamander/SDK validate any scalar handle value.
    unsafe { newt_nvs_guard::sdk::close(handle) }
}
pub(super) fn get_blob(_sdk: &Sdk552, handle: u32, key: &CStr, output: Option<&mut [u8]>, size: &mut usize) -> Result<(), NativeError> {
    // SAFETY: borrowed lease; Salamander rejects *size > output.len() before FFI, unchanged.
    NativeError::from_code(unsafe { newt_nvs_guard::sdk::get_blob(handle, key, output, size) })
}
pub(super) fn set_blob(_sdk: &Sdk552, handle: u32, key: &CStr, bytes: &[u8]) -> Result<(), NativeError> {
    // SAFETY: borrowed lease; input pointers remain borrowed throughout the synchronous call.
    NativeError::from_code(unsafe { newt_nvs_guard::sdk::set_blob(handle, key, bytes) })
}
pub(super) fn commit(_sdk: &Sdk552, handle: u32) -> Result<(), NativeError> {
    // SAFETY: borrowed lease; shim retains no references and mutates no Rust lease state.
    NativeError::from_code(unsafe { newt_nvs_guard::sdk::commit(handle) })
}
pub(super) fn erase_key(_sdk: &Sdk552, handle: u32, key: &CStr) -> Result<(), NativeError> {
    // SAFETY: borrowed lease; key is NUL-terminated and lives through the native call.
    NativeError::from_code(unsafe { newt_nvs_guard::sdk::erase_key(handle, key) })
}
pub(super) fn readback_durable(_sdk: &Sdk552) -> bool {
    // Frozen nvs_blob_backend.h: pinned IDF writes flash before set returns;
    // commit is a no-op. This existing fact requires the constructor's contract.
    true
}
