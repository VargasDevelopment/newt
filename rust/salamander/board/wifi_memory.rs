// SPDX-License-Identifier: MIT
//! Wi-Fi static memory lending, deferred SDK constructors, and DEV heap walks.
//! On devices without lending, the SDK owns the range and runs its constructors
//! at boot. Neither path below may reference the lending linker symbols there.
//!
//! On X3, linker scripts (`tools/wifi-sections.py`) carve out `.dram0.newt_wifi`
//! (`[_newt_wifi_start, _newt_wifi_end)`) and the deferred Wi-Fi constructor
//! table (`[_newt_wifi_init_start, _newt_wifi_init_end)`). Each boot chooses
//! exactly one exclusive owner: reading boots call [`lend`] once before SD or
//! input allocation, while update boots call [`run_constructors`] once before
//! any station/crypto/TLS SDK call.
use core::ffi::c_void;
use salamander_device::WIFI_MEMORY;

/// Result of lending `[_newt_wifi_start, _newt_wifi_end)` to the reading heap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(C)]
pub struct WifiLend {
    pub bytes: i32,
    pub error: i32,
}

const _: () = {
    assert!(core::mem::size_of::<WifiLend>() == 8);
    assert!(core::mem::align_of::<WifiLend>() == 4);
    assert!(core::mem::offset_of!(WifiLend, bytes) == 0);
    assert!(core::mem::offset_of!(WifiLend, error) == 4);
};

// SAFETY: pinned deferred entries in `[_newt_wifi_init_start, _newt_wifi_init_end)`
// have this exact SDK constructor ABI; boundary markers themselves are zero-sized.
type DeferredInit = unsafe extern "C" fn();

/// Scalar sink for one synchronous DEV heap walk ([`report_walk`]).
///
/// Implementations run while SDK heap locks are held, so [`visit`](Self::visit)
/// must only reduce scalar state (no allocation, logging, SDK calls, or panic).
pub trait HeapWalkVisitor {
    fn visit(&mut self, start: usize, end: usize, block: usize, size: usize, used: bool);
}

// SAFETY: pinned linker script defines the aligned range address markers
// `[_newt_wifi_start, _newt_wifi_end)` and the deferred SDK constructor table
// address markers `[_newt_wifi_init_start, _newt_wifi_init_end)`. Each marker
// is zero-sized so taking its address asserts no initialized storage at the
// boundary (including empty tables and exclusive end markers). Native
// `newt_wifi_lend_memory` forwards heap registration synchronously and writes
// `*bytes`; native `newt_wifi_memory_report_walk` projects each synchronous SDK
// walker callback into scalars, retains neither `context` nor `visit`, and
// always completes.
unsafe extern "C" {
    static _newt_wifi_start: [u8; 0];
    static _newt_wifi_end: [u8; 0];
    static _newt_wifi_init_start: [u8; 0];
    static _newt_wifi_init_end: [u8; 0];
    fn newt_wifi_lend_memory(start: usize, end: usize, bytes: *mut i32) -> i32;
    fn newt_wifi_memory_report_walk(
        context: *mut c_void,
        visit: extern "C" fn(*mut c_void, usize, usize, usize, usize, u8),
    );
}

/// Lend the linker-carved `.dram0.newt_wifi` range
/// `[_newt_wifi_start, _newt_wifi_end)` to the reading heap via
/// `newt_wifi_lend_memory`.
///
/// # Safety
/// On lending devices, call at most once on a reading boot, before SD mount or input-task
/// allocation. At the time of the call, `[_newt_wifi_start, _newt_wifi_end)`
/// must be unused and exclusively available to hand over (no prior Wi-Fi SDK
/// initialization, deferred constructor, or live reference may point into it),
/// aligned for the pinned heap allocator with `_newt_wifi_start <= _newt_wifi_end`
/// and byte length representable in `i32`. The pinned linker script (or
/// matching host fake) must provide the range markers and synchronous
/// `newt_wifi_lend_memory` leaf (retaining no pointer to `bytes`). No Wi-Fi
/// SDK call or deferred constructor may run afterward, including through
/// another owner.
#[inline(always)]
pub unsafe fn lend() -> WifiLend {
    let mut result = WifiLend { bytes: 0, error: 0 };
    if !WIFI_MEMORY.lends_static_ram { return result; }
    let start = core::ptr::addr_of!(_newt_wifi_start) as usize;
    let end = core::ptr::addr_of!(_newt_wifi_end) as usize;
    // Have the synchronous SDK leaf report the actual extent too, so linker
    // addresses cannot escape this ownership boundary through a folded return.
    // SAFETY: caller grants this aligned unused range to IDF with the frozen
    // caps/priority; result.bytes is exclusively lent until the call returns.
    result.error = unsafe { newt_wifi_lend_memory(start, end, &mut result.bytes) };
    result
}

/// Run every deferred Wi-Fi SDK constructor in
/// `[_newt_wifi_init_start, _newt_wifi_init_end)` in ascending address order.
///
/// # Safety
/// On lending devices, call at most once on the selected update boot, before any station/crypto/
/// TLS SDK call. The Wi-Fi memory range must remain SDK-owned and must never
/// have been (or later be) lent to the reading heap. The pinned linker script
/// (or matching host fake) must place the entire non-empty table
/// `[_newt_wifi_init_start, _newt_wifi_init_end)` within one contiguous
/// allocation reachable via `pointer::add` from `_newt_wifi_init_start`,
/// aligned to `DeferredInit`, spanning an exact multiple of
/// `size_of::<DeferredInit>()` bytes with `_newt_wifi_init_end` at or one-past
/// the end, and containing only complete live `DeferredInit` entries that may
/// run once on the calling startup thread without unwinding across the C ABI.
#[inline(always)]
pub unsafe fn run_constructors() {
    if !WIFI_MEMORY.lends_static_ram { return; }
    let mut next = core::ptr::addr_of!(_newt_wifi_init_start).cast::<DeferredInit>();
    let end = core::ptr::addr_of!(_newt_wifi_init_end).cast::<DeferredInit>();
    while next < end {
        // SAFETY: pinned linker emitted complete aligned live function pointers
        // strictly before `end`; each constructor is called once while the
        // Wi-Fi range remains SDK-owned.
        unsafe {
            (*next)();
            next = next.add(1);
        }
    }
}

/// Walk every SDK heap block synchronously via `newt_wifi_memory_report_walk`,
/// forwarding each `(start, end, block, size, used)` projection to `visitor`.
///
/// # Safety
/// The pinned DEV SDK heap walker (`wifi_memory_report.cpp` built with
/// `NEWT_DEV_USB`, or the matching host fake) must be linked and live, and
/// must invoke the supplied callback sequentially on the calling thread with
/// the exact `context` pointer without retaining `context` or callback after
/// return. `visitor.visit` runs while SDK heap locks are held and must never
/// allocate, log, invoke SDK work, or unwind across the C callback boundary.
#[inline(always)]
pub unsafe fn report_walk<V: HeapWalkVisitor>(visitor: &mut V) {
    extern "C" fn trampoline<V: HeapWalkVisitor>(
        context: *mut c_void,
        start: usize,
        end: usize,
        block: usize,
        size: usize,
        used: u8,
    ) {
        // SAFETY: `report_walk` passes its one live exclusive `V` as
        // `context`. Native calls sequentially under each heap lock and
        // retains no pointer; caller upholds that `visit` does not unwind
        // across the C ABI boundary.
        let visitor = unsafe { &mut *context.cast::<V>() };
        visitor.visit(start, end, block, size, used != 0);
    }
    // SAFETY: `visitor` is exclusively lent for this synchronous walk; native
    // retains neither `context` nor `trampoline` and always completes the walk.
    unsafe {
        newt_wifi_memory_report_walk(core::ptr::from_mut(visitor).cast(), trampoline::<V>);
    }
}
