// SPDX-License-Identifier: MIT
//! Wi-Fi-only static memory belongs either to the SDK or to the reading heap.
//! The sole boot entry selects that ownership before any SD/input allocation.

pub use newt_c3_board::wifi_memory::WifiLend;

/// # Safety
/// X3 only: upheld via [`newt_c3_board::wifi_memory::lend`]: call exactly once on a
/// reading boot, before SD mount or input-task allocation, while
/// `[_newt_wifi_start, _newt_wifi_end)` is unused and exclusively available to
/// hand over (with the pinned linker symbols and `newt_wifi_lend_memory` live).
/// No Wi-Fi SDK call or deferred constructor may run afterward, including
/// through another owner.
// SAFETY: the sole image entry chooses the exclusive boot-wide memory owner.
#[inline(never)]
pub unsafe fn lend() -> WifiLend {
    // The offline A4 image links no Wi-Fi memory range.
    #[cfg(feature = "a4")]
    return WifiLend { bytes: 0, error: 0 };
    #[cfg(not(feature = "a4"))]
    // SAFETY: the caller upholds the X3 lending contract.
    unsafe { newt_c3_board::wifi_memory::lend() }
}

/// # Safety
/// Upheld via [`newt_c3_board::wifi_memory::run_constructors`]: call exactly
/// once on the selected update boot, before any station/crypto/TLS SDK call.
/// The Wi-Fi range must never have been lent to the heap and must remain
/// SDK-owned afterward, with the pinned linker script placing the aligned
/// deferred constructor table in one contiguous allocation.
// SAFETY: the caller owns the one early-boot choice and SDK constructor scope.
#[cfg(feature = "wifi-update")]
#[inline(never)]
pub unsafe fn run_constructors() {
    // Standard S3 SDK ownership runs all constructors at boot and carves no
    // deferred Wi-Fi constructor table or lent DRAM section.
    #[cfg(not(feature = "a4"))]
    // SAFETY: caller upholds the sole update-boot constructor contract; the
    // Wi-Fi range remains SDK-owned for this update boot.
    unsafe { newt_c3_board::wifi_memory::run_constructors() }
}

#[cfg(feature = "dev-usb")]
pub mod report {
    //! Frozen DEV Wi-Fi lend/heap rows, one per quiet housekeeping pass.
    use super::WifiLend;
    use crate::{app_runtime::trace::row, dev_usb::Bridge, serial_console::SerialConsole};
    use newt_c3_board::wifi_memory::HeapWalkVisitor;

    /// The frozen report's eight scalar bytes plus the actual eight-byte lend
    /// result. Keep this one owner in the reading UI scope, not a boot print loop.
    #[repr(C)]
    pub struct WifiLendReport {
        lend: WifiLend,
        next: u32,
        armed: bool,
        lent: bool,
        blocks: bool,
        done: bool,
    }
    impl WifiLendReport {
        pub const fn new(lend: WifiLend) -> Self {
            Self { lend, next: 0, armed: false, lent: false, blocks: false, done: false }
        }

        /// The first actually published Runtime row arms the deferred report.
        pub fn arm(&mut self) { self.armed = true; }

        pub fn publish(&mut self, log: &mut SerialConsole, bridge: &Bridge) {
            if !self.armed || self.done || bridge.output_pending() || bridge.request_pending() { return; }
            if !self.lent {
                self.lent = row(log, 80, format_args!(
                    "Newt Wi-Fi memory lent: {} bytes, error {}\n", self.lend.bytes, self.lend.error));
                return;
            }
            let mut walk = Walk::new(self.blocks, self.next);
            // SAFETY: walk is exclusively lent for this synchronous call. Its
            // visitor only reduces scalars while SDK heap locks are held; all
            // formatting and Serial work happens after the complete walk returns.
            unsafe { newt_c3_board::wifi_memory::report_walk(&mut walk); }
            if !walk.found {
                self.done = self.blocks;
                self.blocks = true;
                self.next = 0;
                return;
            }
            let printed = if self.blocks {
                row(log, 80, format_args!(
                    "Newt heap block {}: heap={} at=0x{:08x} size={}\n",
                    self.next, walk.heap, walk.start, walk.size))
            } else {
                row(log, 96, format_args!(
                    "Newt heap {}: at=0x{:08x} size={} free={} largest={}\n",
                    self.next, walk.start, walk.end.wrapping_sub(walk.start), walk.free, walk.largest))
            };
            if printed { self.next = self.next.wrapping_add(1); }
        }
    }

    /// Attempt-local frozen Walk: no copied heap list survives this pass.
    #[repr(C)]
    struct Walk {
        blocks: bool,
        wanted: u32,
        heaps: u32,
        seen: u32,
        heap: u32,
        found: bool,
        current: usize,
        start: usize,
        end: usize,
        free: usize,
        largest: usize,
        size: usize,
    }
    impl Walk {
        fn new(blocks: bool, wanted: u32) -> Self {
            Self { blocks, wanted, heaps: 0, seen: 0, heap: 0, found: false,
                current: 0, start: 0, end: 0, free: 0, largest: 0, size: 0 }
        }
    }
    impl HeapWalkVisitor for Walk {
        fn visit(&mut self, start: usize, end: usize, block: usize, size: usize, used: bool) {
            if self.heaps == 0 || self.current != start {
                self.current = start;
                self.heaps = self.heaps.wrapping_add(1);
            }
            if self.blocks {
                if !used || size < 8192 { return; }
                let seen = self.seen;
                self.seen = self.seen.wrapping_add(1);
                if seen != self.wanted { return; }
                self.found = true;
                self.heap = self.heaps.wrapping_sub(1);
                self.start = block;
                self.size = size;
                return;
            }
            if self.heaps != self.wanted.wrapping_add(1) { return; }
            self.found = true;
            self.start = start;
            self.end = end;
            if used { return; }
            self.free = self.free.wrapping_add(size);
            self.largest = self.largest.max(size);
        }
    }

    const _: () = assert!(core::mem::size_of::<WifiLendReport>() == 16);
    #[cfg(target_pointer_width = "32")]
    const _: () = assert!(core::mem::size_of::<Walk>() == 48);
}
