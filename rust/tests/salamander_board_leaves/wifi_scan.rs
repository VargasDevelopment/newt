// SPDX-License-Identifier: MIT
use super::*;

pub(super) fn test_bounded_scan() {
    use newt_core::wifi_network_select::Window;
    use wifi_station::{ScanError, scan_bounded};

    let window = Window { start_ms: u32::MAX - 4, limit_ms: 13 };
    for cancel in [false, true] {
        reset_state(ExpectedStop::None);
        // SAFETY: one fresh fake station, event loop and clock per scan.
        let result = unsafe {
            fixture_clock_set(window.start_ms);
            scan_bounded(window, || cancel && newt_c3_board::millis() != window.start_ms,
                |_, _, _| panic!("pending scan reported a record"))
        };
        assert_eq!(result, Err(if cancel { ScanError::Cancelled } else { ScanError::Timeout }));
        let s = STATE.lock().unwrap();
        assert_eq!(s.log[0..2], ["observe", "begin"]);
        assert_eq!(&s.log[s.log.len() - 3..], ["scan_stop", "clear_ap_list", "unobserve"],
            "timeout and cancellation must stop, clear and detach");
        assert!(!s.log.iter().any(|call| call == "scan_count"));
    }

    for (count, status, expected) in [
        (99, 1, Ok(())), (2, -1, Err(ScanError::Driver)), (0, 1, Ok(())),
    ] {
        reset_state(ExpectedStop::None);
        {
            let mut s = STATE.lock().unwrap();
            s.rc.scan_status = status;
            s.scan_count_value = count;
            s.scan_record_name = make_ssid(&[0xfe; 32]);
            s.scan_record_rssi = -52;
        }
        let mut seen = 0;
        // SAFETY: the sole fake SDK lease and clock are live through cleanup.
        let result = unsafe {
            fixture_clock_set(window.start_ms);
            scan_bounded(window, || false, |name, rssi, secured| {
                assert_eq!(name, &[0xfe; 32]);
                assert_eq!((rssi, secured), (-52, true));
                seen += 1;
            })
        };
        assert_eq!(result, expected);
        let s = STATE.lock().unwrap();
        assert_eq!(seen, if count == 99 { 64 } else { 0 });
        assert_eq!(s.log.iter().filter(|op| *op == "scan_record").count(), seen);
        assert_eq!(&s.log[s.log.len() - 3..], ["scan_stop", "clear_ap_list", "unobserve"]);
    }

    // The SDK list walk and consumer share the very same deadline as polling.
    for cancel in [true, false] {
        reset_state(ExpectedStop::None);
        {
            let mut s = STATE.lock().unwrap();
            s.rc.scan_status = 1;
            s.scan_count_value = 3;
        }
        let mut seen = 0;
        // SAFETY: advance only the host clock while the first record is scored.
        let result = unsafe {
            fixture_clock_set(window.start_ms);
            scan_bounded(window, || cancel && newt_c3_board::millis() != window.start_ms,
                |_, _, _| {
                    seen += 1;
                    fixture_clock_set(window.start_ms.wrapping_add(window.limit_ms));
                })
        };
        assert_eq!(seen, 1);
        assert_eq!(result, Err(if cancel { ScanError::Cancelled } else { ScanError::Timeout }));
        let s = STATE.lock().unwrap();
        assert_eq!(s.log.iter().filter(|op| *op == "scan_record").count(), 1);
        assert_eq!(&s.log[s.log.len() - 3..], ["scan_stop", "clear_ap_list", "unobserve"]);
    }

    for fault in [0u8, 1, 2] {
        reset_state(ExpectedStop::None);
        {
            let mut s = STATE.lock().unwrap();
            match fault {
                0 => s.rc.scan_stop = -1,
                1 => s.rc.clear_ap_list = -1,
                _ => s.rc.scan_unobserve = -1,
            }
        }
        // SAFETY: fake driver refuses one cleanup step, but all cleanup steps must still run.
        unsafe {
            fixture_clock_set(window.start_ms);
            assert_eq!(scan_bounded(window, || false, |_, _, _| {}), Err(ScanError::Cleanup));
        }
        let s = STATE.lock().unwrap();
        assert_eq!(&s.log[s.log.len() - 3..], ["scan_stop", "clear_ap_list", "unobserve"]);
    }
}
