// SPDX-License-Identifier: MIT
//! ESP32-C3 mbedTLS `sha256_alt.h` context layout and `mbedtls_sha256_*` FFI leaves.
//!
//! `rust/firmware/reader_hash_layout.cpp` must compile under the pinned X3
//! ESP-IDF 5.5.2 target flags before linking this module so the C++
//! `static_assert`s and the Rust layout assertions below agree on every byte
//! and offset of `mbedtls_sha256_context`.
use core::ffi::c_int;

/// Inline `mbedtls_sha256_context` mirror for the pinned ESP32-C3 SDK
/// (`sha256_alt.h` DMA/resume branch: inline scalars only, no self-pointers).
#[repr(C)]
pub struct Context {
    total: [u32; 2],
    state: [u32; 8],
    buffer: [u8; 64],
    first_block: c_int,
    mode: c_int,
    sha_state: c_int,
}

impl Context {
    /// Zeroed inline storage before [`init`] initializes it with the pinned SDK.
    #[inline(always)]
    pub const fn zeroed() -> Self {
        Self {
            total: [0; 2],
            state: [0; 8],
            buffer: [0; 64],
            first_block: 0,
            mode: 0,
            sha_state: 0,
        }
    }
}

// sha256_alt.h's ESP32-C3 DMA/resume branch contains inline scalars only.
const _: () = {
    assert!(core::mem::size_of::<Context>() == 116);
    assert!(core::mem::align_of::<Context>() == 4);
    assert!(core::mem::offset_of!(Context, total) == 0);
    assert!(core::mem::offset_of!(Context, state) == 8);
    assert!(core::mem::offset_of!(Context, buffer) == 40);
    assert!(core::mem::offset_of!(Context, first_block) == 104);
    assert!(core::mem::offset_of!(Context, mode) == 108);
    assert!(core::mem::offset_of!(Context, sha_state) == 112);
};

// SAFETY: pinned ESP-IDF 5.5.2 mbedTLS SHA-256 C API (and matching host fake).
// `reader_hash_layout.cpp` asserts `Context` matches `mbedtls_sha256_context`
// under target flags. Every call is synchronous, accesses only the supplied
// exclusive context/input/output extents, and retains no Rust pointers.
unsafe extern "C" {
    fn mbedtls_sha256_init(context: *mut Context);
    fn mbedtls_sha256_free(context: *mut Context);
    fn mbedtls_sha256_starts(context: *mut Context, is224: c_int) -> c_int;
    fn mbedtls_sha256_update(context: *mut Context, input: *const u8, length: usize) -> c_int;
    fn mbedtls_sha256_finish(context: *mut Context, output: *mut u8) -> c_int;
    fn mbedtls_sha256(input: *const u8, length: usize, output: *mut u8, is224: c_int) -> c_int;
}

/// Initialize an exclusive inline SHA-256 context via `mbedtls_sha256_init`.
///
/// # Safety
/// The pinned X3 ESP-IDF 5.5.2 mbedTLS runtime (with `reader_hash_layout.cpp`
/// compiled under target flags, or the matching host fake) must be linked and
/// live. `context` must be exclusively owned for this synchronous call.
#[inline(always)]
pub unsafe fn init(context: &mut Context) {
    // SAFETY: caller upholds the live pinned SDK and layout contract;
    // `context` is exclusively borrowed for this synchronous initialization
    // and contains inline scalars only (no self-pointers).
    unsafe { mbedtls_sha256_init(context) };
}

/// Release an initialized inline SHA-256 context via `mbedtls_sha256_free`.
///
/// # Safety
/// The pinned X3 mbedTLS runtime (or matching host fake) must be live, and
/// `context` must have been initialized by [`init`] (or zeroed) and be
/// exclusively borrowed for this synchronous teardown.
#[inline(always)]
pub unsafe fn free(context: &mut Context) {
    // SAFETY: caller upholds the live pinned SDK contract and exclusive
    // initialized context ownership for this synchronous teardown.
    unsafe { mbedtls_sha256_free(context) };
}

/// Start a SHA-256 (`is224 = 0`) digest on an initialized context via
/// `mbedtls_sha256_starts`, returning the raw mbedTLS status code (`0` on success).
///
/// # Safety
/// The pinned X3 mbedTLS runtime (or matching host fake) must be live, and
/// `context` must have been initialized by [`init`] and be exclusively borrowed
/// for this synchronous call.
#[inline(always)]
pub unsafe fn starts(context: &mut Context) -> c_int {
    // SAFETY: caller upholds the live pinned SDK contract and exclusive
    // initialized context ownership; `is224 = 0` selects SHA-256.
    unsafe { mbedtls_sha256_starts(context, 0) }
}

/// Feed `input` into an initialized SHA-256 context via `mbedtls_sha256_update`,
/// returning the raw mbedTLS status code (`0` on success).
///
/// Call [`starts`] before feeding data to produce a valid SHA-256 digest; on an
/// unstarted context the pinned ESP32-C3 SDK hashes with its zeroed initial mode
/// and the host fake returns a negative error code.
///
/// # Safety
/// The pinned X3 mbedTLS runtime (or matching host fake) must be live, and
/// `context` must have been initialized by [`init`] and be exclusively borrowed
/// for this synchronous call. Call from a running FreeRTOS task context, never
/// from an ISR (`mbedtls_sha256_update` acquires the blocking ESP32-C3 hardware
/// SHA lock).
#[inline(always)]
pub unsafe fn update(context: &mut Context, input: &[u8]) -> c_int {
    // SAFETY: caller upholds the live pinned SDK, non-ISR task context, and
    // exclusive initialized context; `input` stays readable for this synchronous
    // call only.
    unsafe { mbedtls_sha256_update(context, input.as_ptr(), input.len()) }
}

/// Finalize an initialized SHA-256 context into `output` via `mbedtls_sha256_finish`,
/// returning the raw mbedTLS status code (`0` on success).
///
/// Call [`starts`] before finalizing to produce a valid SHA-256 digest; on an
/// unstarted context the pinned ESP32-C3 SDK finishes its zeroed initial mode
/// and the host fake returns a negative error code.
///
/// # Safety
/// The pinned X3 mbedTLS runtime (or matching host fake) must be live, and
/// `context` must have been initialized by [`init`] and be exclusively borrowed
/// for this synchronous call. Call from a running FreeRTOS task context, never
/// from an ISR (`mbedtls_sha256_finish` acquires the blocking ESP32-C3 hardware
/// SHA lock via `mbedtls_sha256_update`).
#[inline(always)]
pub unsafe fn finish(context: &mut Context, output: &mut [u8; 32]) -> c_int {
    // SAFETY: caller upholds the live pinned SDK, non-ISR task context, and
    // exclusive initialized context; `output` is a complete live 32-byte buffer.
    unsafe { mbedtls_sha256_finish(context, output.as_mut_ptr()) }
}

/// Compute a one-shot SHA-256 (`is224 = 0`) digest of `input` into `output` via
/// `mbedtls_sha256`, returning the raw mbedTLS status code (`0` on success).
///
/// # Safety
/// The pinned X3 mbedTLS runtime (or matching host fake) must be live. Call
/// from a running FreeRTOS task context, never from an ISR (`mbedtls_sha256`
/// acquires the blocking ESP32-C3 hardware SHA lock).
#[inline(always)]
pub unsafe fn one_shot(input: &[u8], output: &mut [u8; 32]) -> c_int {
    // SAFETY: caller upholds the live pinned SDK and non-ISR task context;
    // `input` and the 32-byte `output` remain live for this synchronous call,
    // which retains no context or pointer (`is224 = 0` selects SHA-256).
    unsafe { mbedtls_sha256(input.as_ptr(), input.len(), output.as_mut_ptr(), 0) }
}
