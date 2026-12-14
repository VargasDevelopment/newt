// SPDX-License-Identifier: MIT
//! X3 DEV-USB heap intervals. Reader work and COVER run serially on the UI task.
#![forbid(unsafe_code)]
use crate::serial_console::Row;
use core::fmt::Write;
use newt_c3_board::dev_usb;
use newt_native_io::cover::{free_bytes, observer as sdk};

/// The SDK has one local monitor. End each interval before the next starts,
/// including on refused opens, cancellation and picture cache hits.
pub(crate) struct Stage {
    name: &'static str,
    before: usize,
    start: i32,
}
impl Stage {
    #[inline(never)]
    pub(crate) fn start(name: &'static str) -> Self {
        Self { name, before: free_bytes(), start: sdk::monitor_start() }
    }

    pub(crate) fn finish_as(mut self, name: &'static str) {
        self.name = name;
    }

    pub(crate) fn next(self, name: &'static str) -> Self {
        drop(self);
        Self::start(name)
    }
}
impl Drop for Stage {
    #[inline(never)]
    fn drop(&mut self) {
        // Read the local low before stop restores the boot-wide minimum.
        // A failed start owns nothing and must never stop another observer.
        let (low, stop) = if self.start == 0 {
            (sdk::monitor_minimum(), sdk::monitor_stop())
        } else { (0, -1) };
        let mut bytes = [0; 192];
        let mut row = Row::new(&mut bytes);
        if writeln!(row, "Reader heap: stage={} before={} free_heap={} largest_free_block={} heap_min_free={} start={} stop={}",
            self.name, self.before, free_bytes(), sdk::monitor_largest(), low, self.start, stop).is_ok()
            && dev_usb::available_for_write() >= row.length as i32
        {
            dev_usb::write_raw(&row.bytes[..row.length]);
        }
    }
}
