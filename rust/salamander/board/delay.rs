// SPDX-License-Identifier: MIT
//! Current-task millisecond delay over the pinned SDK scheduler.

// SAFETY: matching native entry (`board.cpp::nb_delay_ms`) forwards Arduino
// `delay(ms)` on the calling FreeRTOS task and retains no pointers.
unsafe extern "C" {
    fn nb_delay_ms(ms: u32);
}

/// Pause the current FreeRTOS task via Arduino `delay(ms)` (`vTaskDelay`).
///
/// # Safety
/// Call from a running FreeRTOS task while the scheduler is active (never from
/// an ISR or while the scheduler is suspended).
#[inline(always)]
pub unsafe fn delay_ms(ms: u32) {
    // SAFETY: caller upholds the active-scheduler FreeRTOS task context;
    // `nb_delay_ms` is a synchronous scalar delay that retains no pointers.
    unsafe { nb_delay_ms(ms) }
}
