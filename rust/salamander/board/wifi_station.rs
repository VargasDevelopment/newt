// SPDX-License-Identifier: MIT
//! Wi-Fi station, join-scope, flash-fence and crypto FFI leaves.
//! The update-boot SDK lease is exclusive to the network loop. On devices
//! without a memory loan, the same lease can span a visit within a reading
//! boot after normal SDK startup and before resuming the reader.
//!
//! No station, task, event handler, or secret owner is retained past reset or
//! outside [`with_join`]. Leaf wrappers are `#[inline(always)]` so
//! `rust/firmware/update_native.rs` links directly to the pinned `newt_wifi_*`
//! symbols with zero flash or stack overhead.
mod scan;
pub use scan::{ScanError, scan_bounded};

use core::{
    ffi::c_void,
    marker::PhantomData,
    mem::ManuallyDrop,
    ptr::NonNull,
};

// SAFETY: `newt_wifi_with_join` invokes this exact trampoline synchronously
// once with its live context and native `JoinState` pointer before return.
type JoinCallback = unsafe extern "C" fn(*mut c_void, *mut c_void);

// SAFETY: linked `rust/firmware/native/wifi.cpp` (or matching host preview/test
// fake) uses the pinned ESP-IDF 5.5.2 ABI, borrows exact initialized extents
// synchronously, retains no Rust byte loans, frees/zeroizes its GCM key context
// before returning even on error, and invokes `newt_wifi_with_join`'s callback
// synchronously once with a non-null `JoinState` valid for the callback's
// duration (stack-owned in firmware `wifi.cpp`).
unsafe extern "C" {
    fn newt_wifi_fence(raised: u8);
    fn newt_wifi_fenced() -> u8;
    fn newt_wifi_refusals(out: *mut u8);
    fn newt_wifi_silence_log();
    fn newt_wifi_create_loop() -> i32;
    fn newt_wifi_delete_loop() -> i32;
    fn newt_wifi_init_no_nvs() -> i32;
    fn newt_wifi_usb_bbpll();
    fn newt_wifi_storage_ram() -> i32;
    fn newt_wifi_mode_station() -> i32;
    fn newt_wifi_start() -> i32;
    fn newt_wifi_scan() -> i32;
    fn newt_wifi_scan_count(count: *mut u16) -> i32;
    fn newt_wifi_scan_record(name: *mut u8, rssi: *mut i32, open: *mut u8) -> i32;
    fn newt_wifi_clear_ap_list() -> i32;
    fn newt_wifi_radio_draw(fresh: *mut u8);
    fn newt_wifi_random_word() -> u32;
    fn newt_wifi_stop() -> i32;
    fn newt_wifi_deinit() -> i32;
    fn newt_wifi_clear_config() -> i32;
    fn newt_wifi_sha256(input: *const u8, bytes: usize, output: *mut u8) -> i32;
    fn newt_wifi_gcm_seal(
        key: *const u8, nonce: *const u8, header: *const u8,
        plain: *const u8, cipher: *mut u8, tag: *mut u8,
    ) -> i32;
    fn newt_wifi_gcm_open(
        key: *const u8, nonce: *const u8, header: *const u8,
        cipher: *const u8, tag: *const u8, plain: *mut u8,
    ) -> i32;
    fn newt_wifi_with_join(context: *mut c_void, callback: JoinCallback);
    fn newt_wifi_netif_init() -> i32;
    fn newt_wifi_join_station(scope: *mut c_void) -> u8;
    fn newt_wifi_join_register_wifi(scope: *mut c_void) -> i32;
    fn newt_wifi_join_register_ip(scope: *mut c_void) -> i32;
    fn newt_wifi_join_prepare(
        scope: *mut c_void, name: *const u8, password: *const u8, size: usize,
    );
    fn newt_wifi_join_set_config(scope: *mut c_void) -> i32;
    fn newt_wifi_join_wipe_config(scope: *mut c_void);
    fn newt_wifi_connect() -> i32;
    fn newt_wifi_join_addressed(scope: *mut c_void) -> u8;
    fn newt_wifi_join_reason(scope: *mut c_void) -> u16;
    fn newt_wifi_join_connected(scope: *mut c_void) -> u8;
    fn newt_wifi_disconnect() -> i32;
    fn newt_wifi_join_destroy_station(scope: *mut c_void);
    fn newt_wifi_join_unregister_ip() -> i32;
    fn newt_wifi_join_unregister_wifi() -> i32;
}

macro_rules! status_leaf {
    ($(#[$meta:meta])* $name:ident, $native:ident) => {
        $(#[$meta])*
        // SAFETY: caller upholds the sole update-boot SDK lease and pinned ABI.
        #[inline(always)]
        pub unsafe fn $name() -> i32 {
            // SAFETY: sole update-boot SDK lease; one synchronous scalar SDK call.
            unsafe { $native() }
        }
    };
}

/// Raise or lower the Wi-Fi flash-write fence (`newt_wifi_fence`).
/// Operational contract: callers keep the fence raised while the Wi-Fi driver is initialized.
/// # Safety: caller holds the sole update-boot SDK lease after `wifi_memory::run_constructors`.
// SAFETY: caller upholds the sole update-boot SDK lease.
#[inline(always)]
pub unsafe fn fence(raised: bool) {
    // SAFETY: serialized NVS guard leaf; no reference crosses FFI.
    unsafe { newt_wifi_fence(u8::from(raised)) }
}

/// Return whether the Wi-Fi flash-write fence is raised (`newt_wifi_fenced`).
/// # Safety: linked `wifi.cpp` NVS guard (or host fake) must be live.
// SAFETY: caller upholds the linked NVS guard contract.
#[inline(always)]
pub unsafe fn fenced() -> bool {
    // SAFETY: read-only serialized leaf of the NVS guard.
    unsafe { newt_wifi_fenced() != 0 }
}

/// Read the saturating NVS flash-fence refusal counts `(opens, writes)`.
/// # Safety: linked `wifi.cpp` NVS guard (or host fake) must be live.
// SAFETY: caller upholds the linked NVS guard contract.
#[inline(always)]
pub unsafe fn refusals() -> (u32, u32) {
    let mut counts = [0u8; 2];
    // SAFETY: serialized NVS guard writes its two saturating refusal counts
    // into this exact 2-byte output buffer synchronously.
    unsafe { newt_wifi_refusals(counts.as_mut_ptr()) }
    (u32::from(counts[0]), u32::from(counts[1]))
}

/// Suppress verbose ESP-IDF Wi-Fi driver logs (`newt_wifi_silence_log`).
/// # Safety: caller holds the sole update-boot SDK lease.
// SAFETY: caller upholds the sole update-boot SDK lease.
#[inline(always)]
pub unsafe fn silence_log() {
    // SAFETY: SDK scalar log-level setting; no private text crosses FFI.
    unsafe { newt_wifi_silence_log() }
}

status_leaf!(/// Create default event loop (`newt_wifi_create_loop`). # Safety: sole update-boot SDK lease, task context (not ISR).
    create_loop, newt_wifi_create_loop);
status_leaf!(/// Delete default event loop (`newt_wifi_delete_loop`). # Safety: sole update-boot SDK lease, task context (not ISR).
    delete_loop, newt_wifi_delete_loop);
status_leaf!(/// Init Wi-Fi with `nvs_enable = 0` (`newt_wifi_init_no_nvs`). # Safety: sole update-boot SDK lease.
    init_no_nvs, newt_wifi_init_no_nvs);

/// Apply the pinned ESP32-C3 USB BBPLL workaround (`newt_wifi_usb_bbpll`).
/// # Safety: caller holds the sole update-boot SDK lease.
// SAFETY: caller upholds the sole update-boot SDK lease.
#[inline(always)]
pub unsafe fn usb_bbpll() {
    // SAFETY: pinned ESP32-C3 USB BBPLL workaround, one scalar SDK call.
    unsafe { newt_wifi_usb_bbpll() }
}

status_leaf!(/// Set RAM-only Wi-Fi storage (`newt_wifi_storage_ram`). # Safety: sole update-boot SDK lease.
    storage_ram, newt_wifi_storage_ram);
status_leaf!(/// Set station mode (`newt_wifi_mode_station`). # Safety: sole update-boot SDK lease.
    mode_station, newt_wifi_mode_station);
status_leaf!(/// Start Wi-Fi station (`newt_wifi_start`). # Safety: sole update-boot SDK lease.
    start, newt_wifi_start);
status_leaf!(/// Blocking Wi-Fi scan (`newt_wifi_scan`). # Safety: sole update-boot SDK lease.
    scan, newt_wifi_scan);

/// Read scanned AP count (`newt_wifi_scan_count`). # Safety: sole update-boot SDK lease.
// SAFETY: caller upholds the sole update-boot SDK lease.
#[inline(always)]
pub unsafe fn scan_count(count: &mut u16) -> i32 {
    // SAFETY: exclusive initialized exact SDK count output.
    unsafe { newt_wifi_scan_count(count) }
}

/// Read one scanned AP record (`newt_wifi_scan_record`), updating `*open` only on `0`.
/// # Safety: caller holds the sole update-boot SDK lease.
// SAFETY: caller upholds the sole update-boot SDK lease.
#[inline(always)]
pub unsafe fn scan_record(name: &mut [u8; 33], rssi: &mut i32, open: &mut bool) -> i32 {
    let mut raw_open = u8::from(*open);
    // SAFETY: exact SDK-projected SSID/rssi/auth extents; native writes
    // complete outputs only on SDK success (`0`) and retains no references.
    let result = unsafe { newt_wifi_scan_record(name.as_mut_ptr(), rssi, &mut raw_open) };
    if result == 0 {
        *open = raw_open != 0;
    }
    result
}

status_leaf!(/// Clear driver AP list (`newt_wifi_clear_ap_list`). # Safety: sole update-boot SDK lease.
    clear_ap_list, newt_wifi_clear_ap_list);

/// Draw 32 bytes of RF entropy (`newt_wifi_radio_draw`). # Safety: sole update-boot SDK lease.
// SAFETY: caller upholds the sole update-boot SDK lease.
#[inline(always)]
pub unsafe fn radio_draw(fresh: &mut [u8; 32]) {
    // SAFETY: exact initialized 32-byte output for synchronous SDK draw.
    unsafe { newt_wifi_radio_draw(fresh.as_mut_ptr()) }
}

/// Read one hardware RNG word (`newt_wifi_random_word`). # Safety: sole update-boot SDK lease.
// SAFETY: caller upholds the sole update-boot SDK lease.
#[inline(always)]
pub unsafe fn random_word() -> u32 {
    // SAFETY: SDK scalar RNG; entropy authority is separately enforced by Core.
    unsafe { newt_wifi_random_word() }
}

status_leaf!(/// Stop Wi-Fi station (`newt_wifi_stop`). # Safety: sole update-boot SDK lease.
    stop, newt_wifi_stop);
status_leaf!(/// Deinit Wi-Fi driver (`newt_wifi_deinit`). # Safety: sole update-boot SDK lease.
    deinit, newt_wifi_deinit);
status_leaf!(/// Install empty driver config (`newt_wifi_clear_config`). # Safety: sole update-boot SDK lease.
    clear_config, newt_wifi_clear_config);

/// One-shot SHA-256 digest (`newt_wifi_sha256`), returning `true` on `0`.
/// # Safety: sole update-boot SDK lease in a non-ISR task context.
// SAFETY: caller upholds the sole update-boot SDK lease and task context.
#[inline(always)]
pub unsafe fn sha256(input: &[u8], output: &mut [u8; 32]) -> bool {
    // SAFETY: exact readable input and exclusive 32-byte digest, synchronous call.
    unsafe { newt_wifi_sha256(input.as_ptr(), input.len(), output.as_mut_ptr()) == 0 }
}

/// Seal a 98-byte payload with AES-256-GCM (`newt_wifi_gcm_seal`), returning `true` on `0`.
/// # Safety: sole update-boot SDK lease in a non-ISR task context.
// SAFETY: caller upholds the sole update-boot SDK lease and task context.
#[inline(always)]
pub unsafe fn gcm_seal(
    key: &[u8; 32], nonce: &[u8; 12], header: &[u8; 12],
    plain: &[u8; 98], cipher: &mut [u8; 98], tag: &mut [u8; 16],
) -> bool {
    // SAFETY: fixed reviewed GCM extents are disjoint typed loans; native
    // frees/zeroizes its sole SDK key context before returning, even on error.
    unsafe {
        newt_wifi_gcm_seal(
            key.as_ptr(), nonce.as_ptr(), header.as_ptr(),
            plain.as_ptr(), cipher.as_mut_ptr(), tag.as_mut_ptr(),
        ) == 0
    }
}

/// Open and authenticate a 98-byte AES-256-GCM ciphertext (`newt_wifi_gcm_open`).
/// # Safety: sole update-boot SDK lease in a non-ISR task context.
// SAFETY: caller upholds the sole update-boot SDK lease and task context.
#[inline(always)]
pub unsafe fn gcm_open(
    key: &[u8; 32], nonce: &[u8; 12], header: &[u8; 12],
    cipher: &[u8; 98], tag: &[u8; 16], plain: &mut [u8; 98],
) -> bool {
    // SAFETY: fixed reviewed authenticated SDK GCM operation with full
    // native key-context cleanup before return.
    unsafe {
        newt_wifi_gcm_open(
            key.as_ptr(), nonce.as_ptr(), header.as_ptr(),
            cipher.as_ptr(), tag.as_ptr(), plain.as_mut_ptr(),
        ) == 0
    }
}

status_leaf!(/// Initialize `esp_netif` (`newt_wifi_netif_init`). # Safety: sole update-boot SDK lease.
    netif_init, newt_wifi_netif_init);
status_leaf!(/// Connect station (`newt_wifi_connect`). # Safety: sole update-boot SDK lease.
    connect, newt_wifi_connect);
status_leaf!(/// Disconnect station (`newt_wifi_disconnect`). # Safety: sole update-boot SDK lease.
    disconnect, newt_wifi_disconnect);
status_leaf!(/// Unregister IP join observer (`newt_wifi_join_unregister_ip`). # Safety: sole update-boot SDK lease, task context (not ISR).
    unregister_ip, newt_wifi_join_unregister_ip);
status_leaf!(/// Unregister Wi-Fi join observer (`newt_wifi_join_unregister_wifi`). # Safety: sole update-boot SDK lease, task context (not ISR).
    unregister_wifi, newt_wifi_join_unregister_wifi);

/// Scoped token for `newt_wifi_with_join`'s native `JoinState` (stack-owned in
/// firmware `wifi.cpp`). Invariant in `'scope` and neither `Copy`, `Send`, nor
/// `Sync`, so neither the token nor any borrow of it can escape [`with_join`].
pub struct JoinToken<'scope> {
    native: NonNull<c_void>,
    _scope: PhantomData<*mut &'scope mut ()>,
}

/// Enter one non-reentrant scoped native join context (`newt_wifi_with_join`).
///
/// The sequenced join workflow (`update_radio::join_wifi_network_with`) owns
/// driver-level radio/config/fence teardown; this leaf enforces only the scoped
/// `JoinState` pointer lifetime boundary.
///
/// # Safety
/// Caller holds the sole update-boot SDK lease in task context (not an ISR)
/// after `wifi_memory::run_constructors` and must not re-enter `with_join`
/// while a join scope is active (nested entry clobbers host fake state and
/// global observer registrations). Linked `wifi.cpp` (or host fake) must invoke
/// the callback synchronously once on the calling task/thread with the exact
/// `context` pointer passed in and a non-null `JoinState` pointer that remains
/// valid throughout the callback (stack-owned in firmware `wifi.cpp`), without
/// unwinding across C or retaining either pointer or the callback past return
/// (`F` and `R` need not be `Send`). Every event observer registered via
/// [`JoinToken::register_wifi`] or [`JoinToken::register_ip`] must be
/// unregistered (or the default event loop deleted, or execution halted)
/// before `work` returns so SDK callbacks cannot dereference `JoinState` after
/// the scope ends.
// SAFETY: caller upholds the sole update-boot SDK lease, non-reentrancy, and observer removal.
#[inline(always)]
pub unsafe fn with_join<R, F>(work: F) -> R
where
    F: for<'scope> FnOnce(JoinToken<'scope>) -> R,
{
    union Slot<F, R> {
        work: ManuallyDrop<F>,
        output: ManuallyDrop<R>,
    }
    // SAFETY: only `newt_wifi_with_join` invokes this trampoline, once with
    // a live `JoinState` and matching `Slot<F, R>`; neither escapes and `R`
    // cannot borrow `'scope`.
    unsafe extern "C" fn invoke<F, R>(slot: *mut c_void, native: *mut c_void)
    where
        F: for<'scope> FnOnce(JoinToken<'scope>) -> R,
    {
        // SAFETY: synchronous `newt_wifi_with_join` passes this exact live `Slot`.
        let slot = unsafe { &mut *slot.cast::<Slot<F, R>>() };
        // SAFETY: `newt_wifi_with_join` passes a non-null `JoinState` pointer
        // that stays valid throughout this synchronous callback invocation.
        let native = unsafe { NonNull::new_unchecked(native) };
        let token = JoinToken { native, _scope: PhantomData };
        // SAFETY: native invokes once; `slot.work` is initialized on entry and
        // taking `FnOnce` leaves no second use before `slot.output` overwrites it.
        let work = unsafe { ManuallyDrop::take(&mut slot.work) };
        slot.output = ManuallyDrop::new(work(token));
    }

    let mut slot = Slot { work: ManuallyDrop::new(work) };
    // SAFETY: `newt_wifi_with_join` calls `invoke::<F, R>` synchronously once
    // and retains neither `slot` nor `native` past return.
    unsafe { newt_wifi_with_join(core::ptr::from_mut(&mut slot).cast(), invoke::<F, R>); }
    // SAFETY: the sole native callback initialized `slot.output` before return.
    unsafe { ManuallyDrop::into_inner(slot.output) }
}

impl JoinToken<'_> {
    /// Create the default Wi-Fi station netif (`newt_wifi_join_station`).
    /// # Safety: live scope, called at most once per [`with_join`] scope (recreating
    /// overwrites the slot and observes stale `JoinState` events); destroy via
    /// [`destroy_station`](Self::destroy_station) before exit.
    // SAFETY: caller upholds one-shot station creation and teardown before exit.
    #[inline(always)]
    pub unsafe fn create_station(&mut self) -> bool {
        // SAFETY: only this live native `JoinState` owns the resulting station.
        unsafe { newt_wifi_join_station(self.native.as_ptr()) != 0 }
    }

    /// Register Wi-Fi event observer (`newt_wifi_join_register_wifi`).
    /// # Safety: task context (not ISR); caller must unregister (or delete loop, or halt on failure) before exit.
    // SAFETY: caller guarantees task context and observer removal or halt before scope exit.
    #[inline(always)]
    pub unsafe fn register_wifi(&mut self) -> i32 {
        // SAFETY: caller unregisters this observer or halts before scope exit.
        unsafe { newt_wifi_join_register_wifi(self.native.as_ptr()) }
    }

    /// Register IP event observer (`newt_wifi_join_register_ip`).
    /// # Safety: task context (not ISR); caller must unregister (or delete loop, or halt on failure) before exit.
    // SAFETY: caller guarantees task context and observer removal or halt before scope exit.
    #[inline(always)]
    pub unsafe fn register_ip(&mut self) -> i32 {
        // SAFETY: caller unregisters this observer or halts before scope exit.
        unsafe { newt_wifi_join_register_ip(self.native.as_ptr()) }
    }

    /// Copy a NUL-terminated SSID (`<= 32` bytes before NUL) and `size <= 64` bytes
    /// of password into `JoinState::config`; returns `false` without crossing FFI on invalid inputs.
    /// # Safety: live scope; caller wipes via [`wipe_config`](Self::wipe_config) before exit.
    // SAFETY: bounds and NUL termination are checked here; caller wipes before exit.
    #[inline(always)]
    pub unsafe fn prepare_config(&mut self, name: &[u8; 33], password: &[u8; 64], size: usize) -> bool {
        if size > password.len() || !name.iter().any(|&b| b == 0) {
            return false;
        }
        // SAFETY: validated NUL-terminated SSID (at most 32 bytes before NUL)
        // and bounded password slice (`size <= 64`); native copies into its
        // scoped `JoinState::config` and retains no pointer to these inputs.
        unsafe { newt_wifi_join_prepare(self.native.as_ptr(), name.as_ptr(), password.as_ptr(), size); }
        true
    }

    /// Install `JoinState::config` into the Wi-Fi driver (`newt_wifi_join_set_config`).
    /// # Safety: sole update-boot SDK lease and live [`with_join`] scope.
    // SAFETY: caller holds this live `JoinToken` under the sole update-boot SDK lease.
    #[inline(always)]
    pub unsafe fn set_config(&mut self) -> i32 {
        // SAFETY: `self.native`'s `JoinState::config` stays initialized for scope.
        unsafe { newt_wifi_join_set_config(self.native.as_ptr()) }
    }

    /// Volatile-zeroize `JoinState::config` (`newt_wifi_join_wipe_config`).
    /// # Safety: called within the live [`with_join`] scope.
    // SAFETY: caller holds this live `JoinToken` inside `with_join`.
    #[inline(always)]
    pub unsafe fn wipe_config(&mut self) {
        // SAFETY: native volatile zeroization covers only this scoped `JoinState::config`.
        unsafe { newt_wifi_join_wipe_config(self.native.as_ptr()) }
    }

    /// Atomic read of whether `IP_EVENT_STA_GOT_IP` was observed. # Safety: live scope.
    // SAFETY: caller holds this live `JoinToken` inside `with_join`.
    #[inline(always)]
    pub unsafe fn addressed(&self) -> bool {
        // SAFETY: native atomic load; no Rust reference aliases the event task.
        unsafe { newt_wifi_join_addressed(self.native.as_ptr()) != 0 }
    }

    /// Atomic read of recorded disconnect reason (`0` if none). # Safety: live scope.
    // SAFETY: caller holds this live `JoinToken` inside `with_join`.
    #[inline(always)]
    pub unsafe fn disconnect_reason(&self) -> u16 {
        // SAFETY: native atomic load of the recorded disconnect reason.
        unsafe { newt_wifi_join_reason(self.native.as_ptr()) }
    }

    /// Atomic read of whether `WIFI_EVENT_STA_CONNECTED` was observed. # Safety: live scope.
    // SAFETY: caller holds this live `JoinToken` inside `with_join`.
    #[inline(always)]
    pub unsafe fn connected(&self) -> bool {
        // SAFETY: native atomic load of the recorded connected state.
        unsafe { newt_wifi_join_connected(self.native.as_ptr()) != 0 }
    }

    /// Destroy this scope's default Wi-Fi station netif (`newt_wifi_join_destroy_station`).
    /// Idempotent (no-op when no station is live). # Safety: sole SDK lease, live scope.
    // SAFETY: caller holds this live `JoinToken` inside `with_join`.
    #[inline(always)]
    pub unsafe fn destroy_station(&mut self) {
        // SAFETY: consumes only this scope's station; native clears its slot.
        unsafe { newt_wifi_join_destroy_station(self.native.as_ptr()) }
    }
}
