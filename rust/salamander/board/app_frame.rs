// SPDX-License-Identifier: MIT
//! The firmware's sole BSS logical frame.
//! The SDK's separate primary frame and parser loan remain Board operations.
use super::FRAME_BYTES;

static mut LOGICAL_FRAME: [u8; FRAME_BYTES] = [0; FRAME_BYTES];

/// Fixed address of the sole BSS logical frame for identity comparison and
/// exposed-provenance recovery inside installed TLS callbacks. Does not expose
/// `LOGICAL_FRAME`'s root provenance or grant permission to create a reference
/// or acquire the frame a second time.
#[inline(always)]
pub fn logical_addr() -> usize { (&raw const LOGICAL_FRAME).addr() }

/// No frame-sized stack temporary, allocation, copy or second backing.
///
/// # Safety
/// This is the firmware's only logical frame. Invoke only on the sole UI task,
/// with no live logical-frame loan,
/// native alias, callback reentry or interrupt access. The callback may lend
/// it sequentially to UI/reader operations but cannot return its reference.
/// These obligations include forgotten loans and last until the callback ends.
pub unsafe fn with_logical<R>(
    operation: impl for<'frame> FnOnce(&'frame mut [u8; FRAME_BYTES]) -> R,
) -> R {
    // SAFETY: caller excludes every other acquisition/access for this epoch.
    // BSS initializes this exact fixed owner before entry, without a stack move.
    operation(unsafe { &mut *(&raw mut LOGICAL_FRAME) })
}
