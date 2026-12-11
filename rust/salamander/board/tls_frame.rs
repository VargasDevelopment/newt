// SPDX-License-Identifier: MIT
//! Single-core ESP32-C3 in-frame `multi_heap` and mbedTLS `calloc`/`free`
//! allocator pair over `crate::app_frame`'s sole BSS logical frame.
//!
//! Excluded on dual-core ESP32-S3 (`a4`), where Core 0's Wi-Fi task can call
//! mbedTLS concurrently while Core 1 runs `loopTask` and ESP-IDF's
//! `mbedtls_platform_set_calloc_free` mutates unsynchronized global pointers.
use core::{ffi::c_void, ptr};
use newt_core::frame::{FRAME_BYTES, Frame};

// SAFETY: these callbacks use the pinned SDK C ABI. Allocator inputs follow
// calloc/free ownership.
type Calloc = unsafe extern "C" fn(usize, usize) -> *mut c_void;
// SAFETY: only the matching allocator's original pointer is passed to free.
type Free = unsafe extern "C" fn(*mut c_void);

// SAFETY: linked `rust/firmware/native/update_https.cpp` (or matching host
// preview/test fake) forwards these exact ESP-IDF 5.5.2 ABIs. The opaque TLS
// header lives exclusively inside the lent BSS logical frame.
unsafe extern "C" {
    fn nh_tls_header_bytes() -> usize;
    fn nh_tls_construct(header: *mut c_void);
    fn nh_tls_register(header: *mut c_void, start: *mut u8, bytes: usize) -> bool;
    fn nh_tls_bind_task_lock(header: *mut c_void);
    fn nh_tls_owner_is_current(header: *mut c_void) -> bool;
    fn nh_tls_malloc(header: *mut c_void, bytes: usize) -> *mut c_void;
    fn nh_tls_free(header: *mut c_void, bytes: *mut c_void);
    fn nh_tls_info(header: *mut c_void, allocated: *mut usize, lowest: *mut usize);
    fn nh_tls_install(calloc: Calloc, free: Free) -> i32;
    fn nh_tls_restore() -> i32;
    fn nh_tls_default_calloc(count: usize, size: usize) -> *mut c_void;
    fn nh_tls_default_free(bytes: *mut c_void);
}

/// Recover the lent BSS logical frame pointer using the provenance exposed
/// by [`lend`] from the caller's exclusive `&mut Frame` borrow; invoke only
/// inside installed TLS callbacks during `Https`'s active frame loan.
// SAFETY: caller is an installed TLS callback inside an active `lend` epoch.
#[inline(always)]
unsafe fn frame() -> *mut u8 {
    ptr::with_exposed_provenance_mut(crate::app_frame::logical_addr())
}

#[inline(always)]
fn header(frame: *mut u8) -> *mut c_void {
    let offset = frame.align_offset(16);
    // SAFETY: the 52,272-byte logical frame has room for its first 16-byte
    // aligned header; native asserts its 16-byte alignment and no second
    // header is constructed.
    unsafe { frame.add(offset).cast() }
}

/// Return whether `frame` has the address of `app_frame`'s sole BSS logical frame.
#[inline(always)]
pub fn matches(frame: *const Frame) -> bool {
    frame.addr() == crate::app_frame::logical_addr()
}

/// Construct the opaque 16-byte-aligned `TlsFrameLoan` header at the start
/// of `frame`, register the remaining bytes as its locked `multi_heap`, and
/// install the in-frame mbedTLS `calloc`/`free` hooks.
///
/// # Safety
/// Caller holds the sole update-boot SDK lease with no active TLS loan.
/// If `matches(frame)` is `false`, `lend` rejects the call and returns
/// `false` without touching `frame` or installing hooks. Otherwise `frame`
/// must belong to the active exclusive logical-frame epoch with no live
/// UI/native references to it; if `lend` returns `true`, the caller must
/// uphold the single-core priority-exclusion invariant documented on
/// [`reclaim`] and reclaim via [`reclaim`] or halt without returning `frame`.
// SAFETY: caller upholds sole update-boot SDK lease and exclusive frame loan.
#[inline(always)]
pub unsafe fn lend(frame: *mut Frame) -> bool {
    if !matches(frame) {
        return false;
    }
    let bytes = frame.cast::<u8>();
    // Expose the caller-derived exclusive frame provenance so installed
    // `calloc`/`free` callbacks derive all frame accesses from this borrow
    // instead of creating a fresh sibling pointer to `LOGICAL_FRAME`.
    let _ = bytes.expose_provenance();
    let loan = header(bytes);
    // SAFETY: the exclusive frame epoch has no UI/native references. Native
    // constructs the opaque heap/owner/lock in this frame.
    unsafe {
        nh_tls_construct(loan);
        let start = loan.cast::<u8>().add(nh_tls_header_bytes());
        let length = FRAME_BYTES - start.offset_from(bytes) as usize;
        if !nh_tls_register(loan, start, length) {
            return false;
        }
        nh_tls_bind_task_lock(loan);
        let _ = nh_tls_install(calloc, free);
    }
    true
}

/// Query the lent in-frame TLS heap's live allocation count and minimum
/// free watermark (`*lowest = (*lowest).min(minimum)`). When zero blocks
/// remain allocated, restores mbedTLS's default allocator and wipes all
/// `FRAME_BYTES` to zero before returning `true`.
///
/// # Safety
/// A prior [`lend`] succeeded on this exact `frame` and has not yet been
/// reclaimed; no Rust reference to `frame` exists while the heap is live.
/// The caller must uphold single-core priority exclusion across
/// `nh_tls_restore` and the wipe: no equal- or lower-priority task calls
/// mbedTLS, the owner task's own mbedTLS client is closed, and any higher-
/// priority task that can call `mbedtls_calloc` (e.g., ESP-IDF's priority-23
/// Wi-Fi task during EAPOL) cannot be preempted by this task during its
/// non-blocking `nh_tls_owner_is_current` read (nor enter `calloc` once
/// `nh_tls_restore` writes `mbedtls_calloc_func` before `mbedtls_free_func`).
// SAFETY: caller upholds active-loan exclusivity and single-core priority exclusion.
#[inline(always)]
pub unsafe fn reclaim(frame: *mut Frame, lowest: &mut usize) -> bool {
    let mut allocated = 0;
    let mut minimum = 0;
    // SAFETY: a successful `lend` initialized this same header/heap, whose
    // lock synchronizes SDK frees. No frame reference exists while live.
    unsafe { nh_tls_info(header(frame.cast()), &mut allocated, &mut minimum); }
    *lowest = (*lowest).min(minimum);
    if allocated != 0 {
        return false;
    }
    // SAFETY: all frame blocks are gone. Restore the original SDK allocator
    // before wiping its entire backing; callbacks cannot access it afterward.
    unsafe {
        let _ = nh_tls_restore();
        ptr::write_bytes(frame.cast::<u8>(), 0, FRAME_BYTES);
    }
    true
}

// SAFETY: installed only under the exclusive frame epoch. SDK callers use C
// calloc extents; other tasks/overflow/zero inputs use the original allocator.
unsafe extern "C" fn calloc(count: usize, size: usize) -> *mut c_void {
    // SAFETY: callback runs only while TLS allocator hooks are installed
    // within the exclusive BSS logical-frame epoch.
    let loan = header(unsafe { frame() });
    // SAFETY: callback installation follows header initialization; native
    // task comparison reads only its stored SDK task handle.
    if unsafe { nh_tls_owner_is_current(loan) } {
        if let Some(bytes) = count.checked_mul(size) {
            if bytes != 0 && bytes <= FRAME_BYTES {
                // SAFETY: the initialized locked heap receives this checked,
                // non-zero, frame-bounded extent (never wrapping multi_heap alignment).
                let result = unsafe { nh_tls_malloc(loan, bytes) };
                if !result.is_null() {
                    // SAFETY: successful allocation uniquely owns all bytes;
                    // calloc zeroes that exact requested extent before returning.
                    unsafe { ptr::write_bytes(result.cast::<u8>(), 0, bytes); }
                    return result;
                }
            }
        }
    }
    // SAFETY: preserve the SDK's own zero/overflow/failure behavior on fallback.
    unsafe { nh_tls_default_calloc(count, size) }
}

// SAFETY: mbedTLS returns its original pointer once to this installed pair;
// address membership chooses the same allocator without a second owner table.
unsafe extern "C" fn free(bytes: *mut c_void) {
    // SAFETY: callback runs only while TLS allocator hooks are installed
    // within the exclusive BSS logical-frame epoch.
    let first = unsafe { frame() };
    let address = bytes.addr();
    let base = first.addr();
    if address >= base && address - base < FRAME_BYTES {
        // SAFETY: membership identifies the original locked frame heap block.
        unsafe { nh_tls_free(header(first), bytes); }
    } else {
        // SAFETY: every other pointer, including null, goes to SDK default free.
        unsafe { nh_tls_default_free(bytes); }
    }
}
