// SPDX-License-Identifier: MIT
//! Private Hub images only: Wi-Fi power saving, which the Hub's draws run
//! without (native/radio.h).

// SAFETY: native/radio.h. Synchronous, with no arguments.
unsafe extern "C" {
    fn nb_wifi_power_save_off() -> i32;
}

/// Power saving off for the rest of this join: the SDK's code, 0 once the
/// radio stays awake.
pub fn power_save_off() -> i32 {
    // SAFETY: no pointers cross; the SDK refuses a radio that is not started.
    unsafe { nb_wifi_power_save_off() }
}
