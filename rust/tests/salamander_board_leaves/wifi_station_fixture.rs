// SPDX-License-Identifier: MIT
// Shared trait stubs matching `rust/firmware/update_radio` and
// `rust/firmware/update_runtime` for both `wifi_station_leaves.rs` and the
// `update_native` compile-fail lifetime/nesting probes.
pub mod update_radio {
    pub trait Ports {
        fn millis(&self) -> u32;
        fn fence_flash_for_wifi(&mut self, raised: bool);
        fn silence_wifi_log(&mut self);
        fn create_default_event_loop(&mut self) -> i32;
        fn init_station_without_nvs(&mut self) -> i32;
        fn enable_usb_bbpll(&mut self);
        fn set_storage_ram(&mut self) -> i32;
        fn set_station_mode(&mut self) -> i32;
        fn start_station(&mut self) -> i32;
        fn scan_blocking(&mut self) -> i32;
        fn scan_count(&mut self, count: &mut u16) -> i32;
        fn scan_record(&mut self, name: &mut [u8; 33], rssi: &mut i32, open: &mut bool) -> i32;
        fn clear_ap_list(&mut self) -> i32;
        fn radio_draw(&mut self, fresh: &mut [u8; 32]);
        fn stop_station(&mut self) -> i32;
        fn deinit_station(&mut self) -> i32;
        fn flash_fence_refusals(&self) -> (u32, u32);
        fn delete_default_event_loop(&mut self) -> i32;
    }

    pub trait JoinPorts: Ports {
        fn netif_init(&mut self) -> i32;
        fn create_default_station(&mut self) -> bool;
        fn register_wifi_observer(&mut self) -> i32;
        fn register_ip_observer(&mut self) -> i32;
        fn prepare_config(&mut self, name: &[u8; 33], password: &[u8; 64], size: usize);
        fn set_prepared_config(&mut self) -> i32;
        fn wipe_prepared_config(&mut self);
        fn connect_station(&mut self) -> i32;
        fn addressed(&self) -> bool;
        fn disconnect_reason(&self) -> u16;
        fn connected(&self) -> bool;
        fn disconnect_station(&mut self) -> i32;
        fn destroy_default_station(&mut self);
        fn unregister_ip_observer(&mut self) -> i32;
        fn unregister_wifi_observer(&mut self) -> i32;
    }
}

pub mod update_runtime {
    pub trait FlashFence {
        fn flash_fenced_for_wifi(&self) -> bool;
    }

    pub trait EntropyPorts {
        fn random_word(&mut self) -> u32;
        fn sha256(&mut self, input: &[u8], output: &mut [u8; 32]) -> bool;
    }
}

// The lifetime probes include this file too. Their SDK calls never link.
#[unsafe(no_mangle)]
extern "C" fn nb_delay_ms(ms: u32) {
    unsafe extern "C" { fn fixture_clock_set(ms: u32); }
    // SAFETY: single host test task, using the board fake's wrapping clock.
    unsafe { fixture_clock_set(newt_c3_board::millis().wrapping_add(ms)); }
}
