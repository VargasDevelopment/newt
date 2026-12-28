// SPDX-License-Identifier: MIT
use core::ffi::c_void;

// SAFETY: these callbacks use the SDK C ABI. Allocator inputs follow calloc/
// free ownership; timer context is a deadline encoded by value, never a loan.
pub type Calloc = unsafe extern "C" fn(usize, usize) -> *mut c_void;
// SAFETY: only the matching allocator's original pointer is passed to free.
pub type Free = unsafe extern "C" fn(*mut c_void);
// SAFETY: the matching SDK header lives only in the exclusive logical frame
// loan. Each allocator callback uses the native ABI and the original pointer.
unsafe extern "C" {
    pub fn nh_tls_header_bytes() -> usize;
    pub fn nh_tls_construct(header: *mut c_void);
    pub fn nh_tls_register(header: *mut c_void, start: *mut u8, bytes: usize) -> bool;
    pub fn nh_tls_bind_task_lock(header: *mut c_void);
    pub fn nh_tls_owner_is_current(header: *mut c_void) -> bool;
    pub fn nh_tls_malloc(header: *mut c_void, bytes: usize) -> *mut c_void;
    pub fn nh_tls_free(header: *mut c_void, bytes: *mut c_void);
    pub fn nh_tls_info(header: *mut c_void, allocated: *mut usize, lowest: *mut usize);
    pub fn nh_tls_install(calloc: Calloc, free: Free) -> i32;
    pub fn nh_tls_restore() -> i32;
    pub fn nh_tls_default_calloc(count: usize, size: usize) -> *mut c_void;
    pub fn nh_tls_default_free(bytes: *mut c_void);
}
