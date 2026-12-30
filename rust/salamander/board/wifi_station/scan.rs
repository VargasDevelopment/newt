// SPDX-License-Identifier: MIT
//! Nonblocking scan over a fresh event loop and an already started station.
use newt_core::wifi_network_select::{MAX_SCAN_RECORDS, Window};

// SAFETY: firmware and host fakes share this scalar ABI. No event handler
// receives a Rust reference or retains the caller's stack.
unsafe extern "C" {
    fn newt_wifi_scan_observe() -> i32;
    fn newt_wifi_scan_begin() -> i32;
    fn newt_wifi_scan_status() -> i32;
    fn newt_wifi_scan_stop() -> i32;
    fn newt_wifi_scan_unobserve() -> i32;
}

#[derive(Debug, PartialEq, Eq)]
pub enum ScanError {
    Cancelled,
    Timeout,
    Driver,
    Cleanup,
}

/// Feed raw names, RSSI and security class to the consumer before display filtering.
/// Discard partial results on error. Cleanup failure forbids another radio operation.
///
/// # Safety
/// Hold the sole SDK lease on a running task with the flash fence raised. Use a
/// fresh event loop and station for each scan. Callbacks must be short, must not
/// unwind or re-enter Wi-Fi, and must leave the clock and scheduler running.
// SAFETY: caller owns this station and event loop through cleanup.
pub unsafe fn scan_bounded(
    window: Window, mut cancelled: impl FnMut() -> bool,
    mut observe: impl FnMut(&[u8], i32, bool),
) -> Result<(), ScanError> {
    let mut check = || {
        if cancelled() { return Err(ScanError::Cancelled); }
        // SAFETY: caller guarantees the running SDK clock.
        let left = window.remaining(unsafe { crate::millis() });
        if left == 0 { return Err(ScanError::Timeout); }
        Ok(left)
    };
    let ready = check();
    // SAFETY: sole SDK lease, one fresh event loop. All outputs are exact
    // SDK extents. Stop, release the list and detach before giving up the lease.
    unsafe {
        let registered = ready.is_ok() && newt_wifi_scan_observe() == 0;
        let mut started = false;
        let result = (|| {
            ready?;
            if !registered { return Err(ScanError::Driver); }
            check()?;
            if newt_wifi_scan_begin() != 0 { return Err(ScanError::Driver); }
            started = true;
            loop {
                let left = check()?;
                match newt_wifi_scan_status() {
                    0 => crate::delay_ms(left.min(10)),
                    1 => break,
                    _ => return Err(ScanError::Driver),
                }
            }
            let mut count = 0;
            if super::scan_count(&mut count) != 0 { return Err(ScanError::Driver); }
            for _ in 0..count.min(MAX_SCAN_RECORDS) {
                check()?;
                let (mut name, mut rssi, mut open) = ([0; 33], 0, false);
                if super::scan_record(&mut name, &mut rssi, &mut open) != 0 {
                    return Err(ScanError::Driver);
                }
                check()?;
                if let Ok(ssid) = core::ffi::CStr::from_bytes_until_nul(&name) {
                    observe(ssid.to_bytes(), rssi, !open);
                }
            }
            check()?;
            Ok(())
        })();
        let stopped = !started || newt_wifi_scan_stop() == 0;
        let cleared = super::clear_ap_list() == 0;
        let detached = !registered || newt_wifi_scan_unobserve() == 0;
        if !stopped || !cleared || !detached { return Err(ScanError::Cleanup); }
        result
    }
}
