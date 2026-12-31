// SPDX-License-Identifier: MIT
//! Exclusive network SDK trait adapters over Salamander's
//! [`newt_c3_board::wifi_station`] leaves. No station, task, or secret owner is
//! retained.
use core::marker::PhantomData;
use newt_c3_board::{
    Board, MonotonicClock,
    wifi_station::{self, JoinToken},
};
use newt_core::wifi_network_store::workflow::Cipher;
use crate::{
    update_radio::{JoinPorts, Ports},
    update_runtime::{EntropyPorts, FlashFence},
};

pub struct Sdk {
    #[cfg(feature = "a4")]
    pub(crate) audit: newt_c3_board::wifi_session::TeardownAudit,
    clock: MonotonicClock,
}

impl Sdk {
    /// # Safety
    /// Call once from task context (not an ISR) on the selected update boot
    /// after its skipped Wi-Fi constructors run. Wi-Fi memory must remain
    /// SDK-owned until reset; no other application may call the station SDK
    /// during this lease, and all methods on the returned [`Sdk`] and its
    /// [`JoinScope`] must be invoked from task context.
    // SAFETY: the caller supplies the unique task-context update-boot SDK lease.
    pub unsafe fn for_update_boot(board: &Board<'_>) -> Self {
        Self { clock: board.monotonic_clock(),
            #[cfg(feature = "a4")]
            audit: newt_c3_board::wifi_session::TeardownAudit::IDLE }
    }

    #[cfg(feature = "a4")]
    pub(crate) fn for_visit(board: &Board<'_>) -> Self {
        const { assert!(newt_c3_board::wifi_session::IN_PROCESS); }
        // No deferred constructors or static memory loan on this target.
        // The single UI loop owns the station until teardown completes.
        Self { clock: board.monotonic_clock(), audit: newt_c3_board::wifi_session::TeardownAudit::IDLE }
    }

    pub fn cipher(&self) -> Gcm {
        Gcm { _local: PhantomData }
    }

    pub fn clear_config(&mut self) -> i32 {
        // SAFETY: sole station lease during the network session.
        unsafe { wifi_station::clear_config() }
    }

    /// Enter one crate-internal non-reentrant join scope over `wifi_station::with_join`.
    /// Only the sequenced `update_radio::join_wifi_network*` workflows call this;
    /// `JoinScope` omits `with_join` (preventing nested scopes), enforces one-shot
    /// station creation, and guards staging credentials, station destruction, and
    /// registered event observers on `Drop`.
    #[inline(always)]
    pub(crate) fn with_join<R, F>(&mut self, work: F) -> R
    where
        F: for<'scope> FnOnce(&mut JoinScope<'scope>) -> R,
    {
        let clock = self.clock;
        // SAFETY: sole update-boot SDK lease; `JoinScope` omits `with_join` so
        // nested calls cannot re-enter, and `JoinScope::drop` wipes staging
        // config, destroys any created station, and unregisters observers or halts.
        unsafe {
            wifi_station::with_join(move |token| {
                let mut scope = JoinScope {
                    token,
                    clock,
                    state: 0,
                    #[cfg(feature = "multi-wifi")]
                    window: None,
                    #[cfg(feature = "hub")]
                    power_save_off: None,
                };
                work(&mut scope)
            })
        }
    }
}

macro_rules! status_call {
    ($name:ident, $leaf:path) => {
        fn $name(&mut self) -> i32 {
            // SAFETY: sole update-boot SDK lease; one synchronous SDK step.
            unsafe { $leaf() }
        }
    };
}

macro_rules! impl_station_ports {
    ($target:ty => $self:ident, $clock:expr, $delete_loop:expr) => {
        impl Ports for $target {
            fn millis(&$self) -> u32 { ($clock).millis() }
            fn fence_flash_for_wifi(&mut $self, raised: bool) {
                // SAFETY: sole update-boot SDK lease; serialized NVS guard leaf.
                unsafe { wifi_station::fence(raised) }
            }
            fn silence_wifi_log(&mut $self) {
                // SAFETY: sole update-boot SDK lease; scalar SDK log setting.
                unsafe { wifi_station::silence_log() }
            }
            status_call!(create_default_event_loop, wifi_station::create_loop);
            status_call!(init_station_without_nvs, wifi_station::init_no_nvs);
            fn enable_usb_bbpll(&mut $self) {
                // SAFETY: sole update-boot SDK lease; pinned ESP32-C3 workaround.
                unsafe { wifi_station::usb_bbpll() }
            }
            status_call!(set_storage_ram, wifi_station::storage_ram);
            status_call!(set_station_mode, wifi_station::mode_station);
            status_call!(start_station, wifi_station::start);
            status_call!(scan_blocking, wifi_station::scan);
            fn scan_count(&mut $self, count: &mut u16) -> i32 {
                // SAFETY: sole update-boot SDK lease; exclusive initialized output.
                unsafe { wifi_station::scan_count(count) }
            }
            fn scan_record(&mut $self, name: &mut [u8; 33], rssi: &mut i32, open: &mut bool) -> i32 {
                // SAFETY: sole update-boot SDK lease; exact SDK output buffers.
                unsafe { wifi_station::scan_record(name, rssi, open) }
            }
            status_call!(clear_ap_list, wifi_station::clear_ap_list);
            fn radio_draw(&mut $self, fresh: &mut [u8; 32]) {
                // SAFETY: sole update-boot SDK lease; exclusive 32-byte output.
                unsafe { wifi_station::radio_draw(fresh) }
            }
            status_call!(stop_station, wifi_station::stop);
            status_call!(deinit_station, wifi_station::deinit);
            fn flash_fence_refusals(&$self) -> (u32, u32) {
                // SAFETY: read-only serialized NVS guard leaf.
                unsafe { wifi_station::refusals() }
            }
            fn delete_default_event_loop(&mut $self) -> i32 { $delete_loop }
        }
    };
}

fn delete_loop() -> i32 {
    // SAFETY: only the sole SDK lease or its exclusive join scope deletes the loop.
    unsafe { wifi_station::delete_loop() }
}
impl_station_ports!(Sdk => self, self.clock, delete_loop());
impl_station_ports!(JoinScope<'_> => self, self.clock, {
    // Deleting the loop removes its handlers.
    let result = delete_loop();
    if result == 0 {
        self.state &= !(WIFI_REG | IP_REG);
    }
    result
});

impl FlashFence for Sdk {
    fn flash_fenced_for_wifi(&self) -> bool {
        // SAFETY: read-only serialized NVS guard leaf.
        unsafe { wifi_station::fenced() }
    }
}

impl EntropyPorts for Sdk {
    fn random_word(&mut self) -> u32 {
        // SAFETY: sole update-boot SDK lease; scalar SDK RNG.
        unsafe { wifi_station::random_word() }
    }

    fn sha256(&mut self, input: &[u8], output: &mut [u8; 32]) -> bool {
        // SAFETY: sole update-boot SDK lease; one-shot synchronous digest.
        unsafe { wifi_station::sha256(input, output) }
    }
}

pub struct Gcm {
    _local: PhantomData<*mut ()>,
}

impl Cipher for Gcm {
    fn seal(
        &mut self, key: &[u8; 32], nonce: &[u8; 12], header: &[u8; 12],
        plain: &[u8; 98], cipher: &mut [u8; 98], tag: &mut [u8; 16],
    ) -> bool {
        // SAFETY: sole update-boot SDK lease; disjoint fixed GCM extents.
        unsafe { wifi_station::gcm_seal(key, nonce, header, plain, cipher, tag) }
    }

    fn open(
        &mut self, key: &[u8; 32], nonce: &[u8; 12], header: &[u8; 12],
        cipher: &[u8; 98], tag: &[u8; 16], plain: &mut [u8; 98],
    ) -> bool {
        // SAFETY: sole update-boot SDK lease; disjoint fixed GCM extents.
        unsafe { wifi_station::gcm_open(key, nonce, header, cipher, tag, plain) }
    }
}

const WIFI_REG: u8 = 1 << 0;
const IP_REG: u8 = 1 << 1;
const STATION_CREATED: u8 = 1 << 2;

/// Crate-internal scoped guard for `wifi_station::with_join`. Protects staging
/// credentials, one-shot default station creation/destruction, and registered
/// event observers on scope exit.
pub(crate) struct JoinScope<'scope> {
    token: JoinToken<'scope>,
    clock: MonotonicClock,
    #[cfg(feature = "multi-wifi")]
    pub(crate) window: Option<newt_core::wifi_network_select::Window>,
    state: u8,
    #[cfg(feature = "hub")]
    power_save_off: Option<i32>,
}

impl JoinPorts for JoinScope<'_> {
    #[cfg(feature = "a4")]
    status_call!(clear_driver_config, wifi_station::clear_config);
    #[cfg(feature = "multi-wifi")]
    fn window(&self) -> Option<newt_core::wifi_network_select::Window> { self.window }
    status_call!(netif_init, wifi_station::netif_init);
    status_call!(connect_station, wifi_station::connect);
    status_call!(disconnect_station, wifi_station::disconnect);

    fn create_default_station(&mut self) -> bool {
        if self.state & STATION_CREATED != 0 {
            return false;
        }
        self.state |= STATION_CREATED;
        // SAFETY: one-shot per join scope; `Drop` destroys any created station.
        unsafe { self.token.create_station() }
    }

    fn register_wifi_observer(&mut self) -> i32 {
        // SAFETY: `Drop` unregisters this observer or halts before stack expiry.
        let result = unsafe { self.token.register_wifi() };
        if result == 0 {
            self.state |= WIFI_REG;
        }
        result
    }

    fn register_ip_observer(&mut self) -> i32 {
        // SAFETY: `Drop` unregisters this observer or halts before stack expiry.
        let result = unsafe { self.token.register_ip() };
        if result == 0 {
            self.state |= IP_REG;
        }
        result
    }

    fn prepare_config(&mut self, name: &[u8; 33], password: &[u8; 64], size: usize) {
        // SAFETY: `prepare_config` checks bounds and NUL termination; `Drop` wipes.
        if !unsafe { self.token.prepare_config(name, password, size) } {
            crate::stop();
        }
    }

    fn set_prepared_config(&mut self) -> i32 {
        // SAFETY: live `JoinToken` inside `with_join`; `join_wifi_network_with` clears.
        unsafe { self.token.set_config() }
    }

    fn wipe_prepared_config(&mut self) {
        // SAFETY: live `JoinToken` inside `with_join`; volatile zeroization.
        unsafe { self.token.wipe_config() }
    }

    fn addressed(&self) -> bool {
        // SAFETY: live `JoinToken`; atomic native load.
        unsafe { self.token.addressed() }
    }

    fn disconnect_reason(&self) -> u16 {
        // SAFETY: live `JoinToken`; atomic native load.
        unsafe { self.token.disconnect_reason() }
    }

    fn connected(&self) -> bool {
        // SAFETY: live `JoinToken`; atomic native load.
        unsafe { self.token.connected() }
    }

    fn destroy_default_station(&mut self) {
        // SAFETY: live `JoinToken`; idempotent destruction of this scope's station.
        unsafe { self.token.destroy_station() }
    }

    fn unregister_ip_observer(&mut self) -> i32 {
        // SAFETY: SDK synchronizes removal of the exact registered IP callback.
        let result = unsafe { wifi_station::unregister_ip() };
        if result == 0 {
            self.state &= !IP_REG;
        }
        result
    }

    fn unregister_wifi_observer(&mut self) -> i32 {
        // SAFETY: SDK synchronizes removal of the exact registered Wi-Fi callback.
        let result = unsafe { wifi_station::unregister_wifi() };
        if result == 0 {
            self.state &= !WIFI_REG;
        }
        result
    }
}

/// Hub boot only: turn Wi-Fi power save off once the station starts, before
/// connect_station, and record the SDK status for hub_entropy::open.
#[cfg(feature = "hub")]
impl JoinScope<'_> {
    pub fn disable_power_save(&mut self) {
        self.power_save_off = Some(newt_c3_board::hub_radio::power_save_off());
    }
    pub fn power_save_status(&self) -> i32 {
        self.power_save_off.unwrap_or(-1)
    }
}

impl Drop for JoinScope<'_> {
    fn drop(&mut self) {
        let mut left = self.state;
        self.wipe_prepared_config();
        self.destroy_default_station();
        if left & IP_REG != 0 {
            // SAFETY: SDK synchronizes removal of the exact registered IP callback.
            if unsafe { wifi_station::unregister_ip() } == 0 {
                left &= !IP_REG;
            }
        }
        if left & WIFI_REG != 0 {
            // SAFETY: SDK synchronizes removal of the exact registered Wi-Fi callback.
            if unsafe { wifi_station::unregister_wifi() } != 0 {
                crate::stop();
            }
        }
        // A failed removal cannot allow the SDK to access an expired stack.
        if left & IP_REG != 0 {
            crate::stop();
        }
    }
}

#[cfg(feature = "multi-wifi")]
impl Sdk {
    pub(crate) fn scan_candidates(&mut self, window: newt_core::wifi_network_select::Window,
        candidates: &mut newt_core::wifi_network_select::Candidates<'_>,
    ) -> Result<(), newt_core::wifi_network_select::Failure> {
        use newt_core::wifi_network_select::Failure;
        use wifi_station::ScanError;
        // SAFETY: selection holds the sole running station, loop and flash fence.
        // The observer only updates the bounded set of non-secret candidates.
        unsafe { wifi_station::scan_bounded(window, || false, |name, rssi, secured| {
            candidates.observe(name, rssi, secured);
        }) }.map_err(|error| match error {
            ScanError::Cancelled => Failure::Cancelled,
            ScanError::Timeout => Failure::Timeout,
            ScanError::Driver => Failure::Driver,
            ScanError::Cleanup => Failure::Teardown,
        })
    }
}
