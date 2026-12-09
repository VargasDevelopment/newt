// SPDX-License-Identifier: MIT
//! ESP32-C3 separate-update-boot HTTPS client, `esp_timer` lwIP deadline sweep,
//! synchronous header callback, and in-frame mbedTLS heap leaves
//! (`rust/firmware/native/update_https.cpp`).
//!
//! All leaf wrappers are `#[inline(always)]` so `rust/firmware/update_https.rs`
//! links directly to the pinned `nh_*` symbols with zero flash or stack
//! overhead. `HttpClient` and `SweepTimer` enforce unique ownership and consume
//! themselves on [`HttpClient::close`] / [`SweepTimer::stop`]; `fetch_headers`
//! detaches `user_data` before its stack context ends or invokes the caller's
//! non-unwinding fail-closed halt hook.
use core::{
    ffi::{CStr, c_char, c_void},
    marker::PhantomData,
    ptr::{self, NonNull},
};
use newt_core::{
    network_clock::parse_http_date,
    update_online::{HttpHead, URL_BYTES},
};

/// Maximum total header bytes (keys + values) accepted per response before
/// marking the response headers truncated (`cut = true`).
pub const HEADER_CAP_BYTES: usize = 16 * 1024;

// SAFETY: these callbacks use the pinned SDK C ABI. Allocator inputs follow
// calloc/free ownership; timer context is a deadline encoded by value, never a loan.
#[cfg(feature = "rust-app")]
type Calloc = unsafe extern "C" fn(usize, usize) -> *mut c_void;
// SAFETY: only the matching allocator's original pointer is passed to free.
#[cfg(feature = "rust-app")]
type Free = unsafe extern "C" fn(*mut c_void);
// SAFETY: the timer receives only an integer deadline by value, never an owner pointer.
type Sweep = unsafe extern "C" fn(*mut c_void);

// SAFETY: linked `rust/firmware/native/update_https.cpp` (or matching host
// preview/test fake) forwards these exact ESP-IDF 5.5.2 ABIs. Client and timer
// handles are uniquely owned; buffer/context loans last one synchronous call.
// The opaque TLS header lives exclusively inside the lent BSS logical frame.
unsafe extern "C" {
    fn nh_http_init(url: *const c_char, timeout: u32) -> *mut c_void;
    fn nh_http_set_header(client: *mut c_void, key: *const c_char, value: *const c_char) -> bool;
    fn nh_http_open(client: *mut c_void) -> bool;
    fn nh_http_set_context(client: *mut c_void, context: *mut c_void) -> bool;
    fn nh_http_headers(client: *mut c_void) -> i64;
    fn nh_http_status(client: *mut c_void) -> i32;
    fn nh_http_read(client: *mut c_void, bytes: *mut u8, count: i32) -> i32;
    fn nh_http_complete(client: *mut c_void) -> bool;
    fn nh_http_close(client: *mut c_void);
    fn nh_http_cleanup(client: *mut c_void);
    fn nh_timer_create(callback: Sweep, deadline: *mut c_void) -> *mut c_void;
    fn nh_timer_start(timer: *mut c_void, interval: u64) -> bool;
    fn nh_timer_stop(timer: *mut c_void);
    fn nh_timer_delete(timer: *mut c_void);
    fn nh_socket_first() -> i32;
    fn nh_socket_count() -> i32;
    fn nh_socket_shutdown(fd: i32);
    fn nh_socket_sem_deinit();
    #[cfg(feature = "rust-app")]
    fn nh_tls_header_bytes() -> usize;
    #[cfg(feature = "rust-app")]
    fn nh_tls_construct(header: *mut c_void);
    #[cfg(feature = "rust-app")]
    fn nh_tls_register(header: *mut c_void, start: *mut u8, bytes: usize) -> bool;
    #[cfg(feature = "rust-app")]
    fn nh_tls_bind_task_lock(header: *mut c_void);
    #[cfg(feature = "rust-app")]
    fn nh_tls_owner_is_current(header: *mut c_void) -> bool;
    #[cfg(feature = "rust-app")]
    fn nh_tls_malloc(header: *mut c_void, bytes: usize) -> *mut c_void;
    #[cfg(feature = "rust-app")]
    fn nh_tls_free(header: *mut c_void, bytes: *mut c_void);
    #[cfg(feature = "rust-app")]
    fn nh_tls_info(header: *mut c_void, allocated: *mut usize, lowest: *mut usize);
    #[cfg(feature = "rust-app")]
    fn nh_tls_install(calloc: Calloc, free: Free) -> i32;
    #[cfg(feature = "rust-app")]
    fn nh_tls_restore() -> i32;
    #[cfg(feature = "rust-app")]
    fn nh_tls_default_calloc(count: usize, size: usize) -> *mut c_void;
    #[cfg(feature = "rust-app")]
    fn nh_tls_default_free(bytes: *mut c_void);
}

/// Uniquely owned `esp_http_client_handle_t` leaf wrapper.
/// Neither `Copy`, `Send`, nor `Sync`; callers must release via [`Self::close`],
/// which always runs `nh_http_close` followed by `nh_http_cleanup`.
#[must_use = "call HttpClient::close to release the SDK client"]
pub struct HttpClient {
    raw: NonNull<c_void>,
    _local: PhantomData<*mut ()>,
}

impl HttpClient {
    /// Initialize one synchronous HTTPS client (`nh_http_init`), attaching the
    /// pinned certificate bundle and disabling native redirects.
    /// # Safety
    /// Caller holds the sole update-boot SDK lease in task context after
    /// `wifi_memory::run_constructors`.
    // SAFETY: caller upholds the sole update-boot SDK lease and task context.
    #[inline(always)]
    pub unsafe fn init(url: &CStr, timeout_ms: u32) -> Option<Self> {
        // SAFETY: synchronous init copies `url` into its SDK owner.
        let raw = NonNull::new(unsafe { nh_http_init(url.as_ptr(), timeout_ms) })?;
        Some(Self { raw, _local: PhantomData })
    }

    /// Set one request header (`nh_http_set_header`).
    /// # Safety
    /// Sole update-boot SDK lease in task context on this live client.
    // SAFETY: caller holds this live client under the sole update-boot SDK lease.
    #[inline(always)]
    pub unsafe fn set_header(&mut self, key: &CStr, value: &CStr) -> bool {
        // SAFETY: valid NUL-terminated strings and this uniquely owned client.
        unsafe { nh_http_set_header(self.raw.as_ptr(), key.as_ptr(), value.as_ptr()) }
    }

    /// Open a GET request with no request body (`nh_http_open`).
    /// # Safety
    /// Sole update-boot SDK lease in task context on this configured client.
    // SAFETY: caller holds this live client under the sole update-boot SDK lease.
    #[inline(always)]
    pub unsafe fn open(&mut self) -> bool {
        // SAFETY: one GET open on the valid, configured client; no body to write.
        unsafe { nh_http_open(self.raw.as_ptr()) }
    }

    /// Fetch response headers synchronously (`nh_http_set_context` +
    /// `nh_http_headers`), routing `newt_https_note_header` into `head` and
    /// `location` with the 16 KiB header cap.
    ///
    /// Detaches `user_data` before returning (and on host unwinding). If detach
    /// fails, invokes `on_detach_failure` and never returns with a dangling
    /// stack pointer in the SDK client.
    ///
    /// # Safety
    /// Client is open under the sole update-boot SDK lease in task context.
    /// Native `nh_http_headers` must invoke `newt_https_note_header` serially on
    /// this calling task with the attached `context` and valid NUL-terminated
    /// C strings, and retain no pointer after `nh_http_set_context(client, null)`.
    /// `on_detach_failure` must terminate execution without unwinding (for
    /// example via `abort()` or `process::exit`) so neither caller nor unwind
    /// handler can observe or reuse `self` with a dangling `user_data` pointer.
    // SAFETY: caller upholds open-client exclusivity, synchronous delivery, and non-unwinding halt.
    #[inline(always)]
    pub unsafe fn fetch_headers(
        &mut self,
        head: &mut HttpHead,
        location: &mut [u8; URL_BYTES],
        on_detach_failure: fn() -> !,
    ) -> Option<(i64, bool)> {
        let mut headers = Headers { head, location, bytes: 0, cut: false, location_seen: false };
        // SAFETY: synchronous, non-async SDK receive-headers owns this context
        // only until `Attached` clears it before `headers` leaves scope.
        if !unsafe { nh_http_set_context(self.raw.as_ptr(), (&raw mut headers).cast()) } {
            return None;
        }
        let attached = Attached { client: self.raw, halt: on_detach_failure };
        // SAFETY: the unique client is open and its only live callback loans
        // are the stack `headers` fields above; SDK finishes header delivery here.
        let length = unsafe { nh_http_headers(self.raw.as_ptr()) };
        drop(attached);
        Some((length, headers.cut))
    }

    /// Read the HTTP status code (`nh_http_status`) after headers are fetched.
    /// # Safety
    /// Sole update-boot SDK lease in task context on this live client.
    // SAFETY: caller holds this live client under the sole update-boot SDK lease.
    #[inline(always)]
    pub unsafe fn status(&self) -> i32 {
        // SAFETY: headers fetch ended and detached its context; client stays live.
        unsafe { nh_http_status(self.raw.as_ptr()) }
    }

    /// Read up to `bytes.len()` response body bytes (`nh_http_read`).
    /// Pinned `esp_http_client_init` allocates the response/buffer state, so
    /// reads on any live initialized handle remain memory-safe even before `open`.
    /// # Safety
    /// Sole update-boot SDK lease in task context on this live client.
    // SAFETY: caller holds this live client under the sole update-boot SDK lease.
    #[inline(always)]
    pub unsafe fn read(&mut self, bytes: &mut [u8]) -> i32 {
        #[cfg(target_pointer_width = "32")]
        let count = bytes.len() as i32;
        #[cfg(not(target_pointer_width = "32"))]
        let count = bytes.len().min(i32::MAX as usize) as i32;
        // SAFETY: short writable extent belongs to this single blocking read;
        // on 32-bit targets Rust slices never exceed `isize::MAX == i32::MAX`.
        unsafe { nh_http_read(self.raw.as_ptr(), bytes.as_mut_ptr(), count) }
    }

    /// Return whether the SDK confirmed complete body reception (`nh_http_complete`).
    /// # Safety
    /// Sole update-boot SDK lease in task context on this live client.
    // SAFETY: caller holds this live client under the sole update-boot SDK lease.
    #[inline(always)]
    pub unsafe fn complete(&self) -> bool {
        // SAFETY: read-only query on this uniquely owned live client.
        unsafe { nh_http_complete(self.raw.as_ptr()) }
    }
    /// Close and clean up this SDK client (`nh_http_close` then `nh_http_cleanup`).
    /// Both calls run even if close reports failure.
    /// # Safety
    /// Sole update-boot SDK lease in task context; all per-call header contexts
    /// have already detached.
    // SAFETY: caller holds this live client under the sole update-boot SDK lease.
    #[inline(always)]
    pub unsafe fn close(self) {
        // SAFETY: exactly one live SDK handle; all per-call header contexts
        // have detached. Both calls run even if close reports failure.
        unsafe {
            nh_http_close(self.raw.as_ptr());
            nh_http_cleanup(self.raw.as_ptr());
        }
    }
}

struct Headers<'a> {
    head: &'a mut HttpHead,
    location: &'a mut [u8; URL_BYTES],
    bytes: usize,
    cut: bool,
    location_seen: bool,
}

struct Attached {
    client: NonNull<c_void>,
    halt: fn() -> !,
}

impl Drop for Attached {
    #[inline(always)]
    fn drop(&mut self) {
        // SAFETY: the client is still live; clear `user_data` before the stack
        // `Headers` context or its `head`/`location` loans end, including unwinding.
        if !unsafe { nh_http_set_context(self.client.as_ptr(), ptr::null_mut()) } {
            (self.halt)();
        }
    }
}

fn eq_ascii_lower(a: &[u8], lower: &[u8]) -> bool {
    a.len() == lower.len() && a.iter().zip(lower).all(|(&x, &y)| x.to_ascii_lowercase() == y)
}
/// Synchronous C-ABI header callback invoked by `rust/firmware/native/update_https.cpp`
/// (`headerEvent` on `HTTP_EVENT_ON_HEADER`) and host preview/test fakes.
///
/// # Safety
/// If any of `context`, `key`, or `value` is null, this function returns
/// immediately without dereferencing any argument (even outside
/// [`HttpClient::fetch_headers`]). Otherwise it must be called only serially
/// during [`HttpClient::fetch_headers`] with the live `Headers` context
/// attached via `nh_http_set_context` and valid NUL-terminated C strings `key`
/// and `value`.
// SAFETY: this exact symbol is called only by the synchronous native header
// trampoline, with its currently attached live `Headers` and whole C strings.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn newt_https_note_header(
    context: *mut c_void,
    key: *const c_char,
    value: *const c_char,
) {
    if context.is_null() || key.is_null() || value.is_null() { return; }
    // SAFETY: pointers are non-null and native calls serially inside
    // `fetch_headers`; no Rust access to the context overlaps this exclusive loan.
    let (headers, key, value) = unsafe {
        (&mut *context.cast::<Headers<'_>>(), CStr::from_ptr(key), CStr::from_ptr(value))
    };
    let text = value.to_bytes();
    headers.bytes = headers.bytes.wrapping_add(key.to_bytes().len()).wrapping_add(text.len());
    if headers.bytes > HEADER_CAP_BYTES {
        headers.cut = true;
    }
    if eq_ascii_lower(key.to_bytes(), b"date") {
        headers.head.date = parse_http_date(Some(value));
        return;
    }
    if !eq_ascii_lower(key.to_bytes(), b"location") { return; }
    let first = !headers.location_seen;
    headers.location_seen = true;
    if first && text.len() < headers.location.len() {
        headers.location[..text.len() + 1].copy_from_slice(value.to_bytes_with_nul());
    } else { headers.head.location_cut = true; }
}

/// Uniquely owned periodic `esp_timer` sweeping lwIP sockets once
/// [`crate::millis()`] reaches the by-value `deadline`.
/// Neither `Copy`, `Send`, nor `Sync`; callers must release via [`Self::stop`].
#[must_use = "call SweepTimer::stop to stop and delete the SDK timer"]
pub struct SweepTimer {
    raw: NonNull<c_void>,
    _local: PhantomData<*mut ()>,
}

impl SweepTimer {
    /// Create a stopped periodic deadline-sweep timer (`nh_timer_create`).
    /// # Safety: sole update-boot SDK lease in task context; timer/lwIP/clock stay live.
    // SAFETY: caller upholds the sole update-boot SDK lease and timer/lwIP lifetime.
    #[inline(always)]
    pub unsafe fn create(deadline: u32) -> Option<Self> {
        // SAFETY: `sweep` receives the `u32` deadline by value, never a loan.
        let raw = NonNull::new(unsafe { nh_timer_create(sweep, deadline as usize as *mut c_void) })?;
        Some(Self { raw, _local: PhantomData })
    }

    /// Start periodic firing on a created timer (`nh_timer_start`).
    /// # Safety: sole update-boot SDK lease in task context on this live timer.
    // SAFETY: caller holds this live timer under the sole update-boot SDK lease.
    #[inline(always)]
    pub unsafe fn start_periodic(&mut self, interval_us: u64) -> bool {
        // SAFETY: `self.raw` is this newly created, uniquely owned SDK timer.
        unsafe { nh_timer_start(self.raw.as_ptr(), interval_us) }
    }

    /// Stop and delete this SDK timer (`nh_timer_stop` then `nh_timer_delete`).
    /// # Safety: sole update-boot SDK lease in task context on this live timer.
    // SAFETY: caller holds this live timer under the sole update-boot SDK lease.
    #[inline(always)]
    pub unsafe fn stop(self) {
        // SAFETY: `sweep` holds only a by-value deadline; stop/delete precede release.
        unsafe {
            nh_timer_stop(self.raw.as_ptr());
            nh_timer_delete(self.raw.as_ptr());
        }
    }
}

// SAFETY: the SDK invokes this static C callback with its copied deadline only;
// it neither borrows any Rust owner nor accesses a frame/client that may have closed.
unsafe extern "C" fn sweep(deadline: *mut c_void) {
    // SAFETY: scheduler, lwIP and Arduino clock remain alive for this SDK timer.
    unsafe {
        if (crate::millis().wrapping_sub(deadline as usize as u32) as i32) < 0 {
            return;
        }
        let first = nh_socket_first();
        for fd in first..first + nh_socket_count() {
            nh_socket_shutdown(fd);
        }
        nh_socket_sem_deinit();
    }
}

/// Single in-frame `multi_heap` and mbedTLS `calloc`/`free` allocator pair over
/// `crate::app_frame`'s sole BSS logical frame.
#[cfg(feature = "rust-app")]
pub mod tls_frame {
    use core::{ffi::c_void, ptr};
    use newt_core::frame::{FRAME_BYTES, Frame};
    use super::{
        nh_tls_bind_task_lock, nh_tls_construct, nh_tls_default_calloc, nh_tls_default_free,
        nh_tls_free, nh_tls_header_bytes, nh_tls_info, nh_tls_install, nh_tls_malloc,
        nh_tls_owner_is_current, nh_tls_register, nh_tls_restore,
    };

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
}
