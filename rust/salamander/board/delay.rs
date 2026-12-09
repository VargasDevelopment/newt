// SPDX-License-Identifier: MIT
//! Millisecond delay and monotonic millisecond clock over the pinned SDK.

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

/// Read the monotonic millisecond clock via Arduino `millis()` (`esp_timer`).
/// Wraps naturally at 32 bits.
///
/// # Safety
/// Call only after SDK startup has initialized `esp_timer` and while the SDK
/// timer runtime remains alive. Prefer `Board::millis` or `MonotonicClock::millis`
/// whenever a live `Board` or `MonotonicClock` handle is already in scope.
#[inline(always)]
pub unsafe fn millis() -> u32 {
    // SAFETY: caller upholds that the SDK `esp_timer` runtime is initialized
    // and live; `nb_millis` is a read-only scalar timer query that retains no
    // pointers.
    unsafe { crate::nb_millis() }
}
