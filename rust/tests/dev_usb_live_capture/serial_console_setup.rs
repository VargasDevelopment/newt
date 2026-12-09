// SPDX-License-Identifier: MIT
//! Exercises the real `rust/firmware/serial_console.rs` against the real
//! `newt_c3_board` crate in both `dev-usb` ON and `dev-usb` OFF configurations.
//! Compiled by `tests/dev_usb_live_capture_test.py` with `rustc --test`.

use std::cell::RefCell;

#[allow(dead_code)]
mod computer_setup {
    pub trait Receive {
        fn read(&mut self, ready: bool, now: u32) -> i32;
    }
}

#[allow(dead_code)]
#[path = "../../firmware/serial_console.rs"]
mod serial_console;

#[derive(Default)]
struct State {
    events: Vec<String>,
    connected: bool,
    available_for_write: i32,
    micros: u32,
    writes: Vec<Vec<u8>>,
    disconnected_write_result: usize,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::new(State::default());
}

fn with_state<R>(f: impl FnOnce(&mut State) -> R) -> R {
    STATE.with(|cell| f(&mut cell.borrow_mut()))
}

fn reset_state(connected: bool, disconnected_write_result: usize) {
    with_state(|s| {
        *s = State {
            events: Vec::new(),
            connected,
            available_for_write: 256,
            micros: 0,
            writes: Vec::new(),
            disconnected_write_result,
        };
    });
}

#[unsafe(no_mangle)]
pub extern "C" fn nsc_begin() {
    with_state(|s| s.events.push("begin".to_string()));
}

#[unsafe(no_mangle)]
pub extern "C" fn nsc_set_tx_timeout_ms(ms: u32) {
    with_state(|s| s.events.push(format!("tx_timeout:{ms}")));
}

#[unsafe(no_mangle)]
pub extern "C" fn nsc_connected() -> u8 {
    with_state(|s| u8::from(s.connected))
}

#[unsafe(no_mangle)]
pub extern "C" fn nsc_link_present() -> u8 {
    with_state(|s| u8::from(s.connected))
}

#[unsafe(no_mangle)]
pub extern "C" fn nsc_available() -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn nsc_read_byte() -> i32 {
    -1
}

#[unsafe(no_mangle)]
pub extern "C" fn nsc_available_for_write() -> i32 {
    with_state(|s| s.available_for_write)
}

#[unsafe(no_mangle)]
pub extern "C" fn nsc_wake_transmitter() -> u8 {
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn nsc_flush() {}

#[unsafe(no_mangle)]
pub extern "C" fn nb_micros() -> u32 {
    with_state(|s| {
        s.micros = s.micros.wrapping_add(10);
        s.micros
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn nsc_write(data: *const u8, len: usize) -> usize {
    if data.is_null() || len == 0 {
        return 0;
    }
    // SAFETY: `newt_c3_board::dev_usb::write_raw` passes a valid slice pointer and length.
    let bytes = unsafe { std::slice::from_raw_parts(data, len) };
    with_state(|s| {
        s.writes.push(bytes.to_vec());
        if s.connected {
            bytes.len()
        } else {
            s.disconnected_write_result.min(bytes.len())
        }
    })
}

#[test]
fn serial_console_begin_and_write_bytes_follow_dev_usb_cfg() {
    reset_state(true, 0);

    // SAFETY: single-threaded host test owns the fake Serial state.
    let console = unsafe { serial_console::SerialConsole::begin() };

    #[cfg(feature = "dev-usb")]
    with_state(|s| assert_eq!(s.events, vec!["begin", "tx_timeout:5"]));
    #[cfg(not(feature = "dev-usb"))]
    with_state(|s| assert_eq!(s.events, vec!["begin"]));

    assert_eq!(console.write_bytes(b"boot\n"), 5);
    with_state(|s| assert_eq!(s.writes, vec![b"boot\n".to_vec()]));

    // Disconnected console write still calls nsc_write and forwards nonzero counts unchanged.
    with_state(|s| {
        s.connected = false;
        s.disconnected_write_result = 3;
    });
    assert_eq!(console.write_bytes(b"offline\n"), 3);
    with_state(|s| assert_eq!(s.writes.last().map(Vec::as_slice), Some(b"offline\n".as_slice())));
}
