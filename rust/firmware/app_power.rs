// SPDX-License-Identifier: MIT
//! Final UI-task power boundary. Reader commits, records and closure stay in
//! the required preparation callback while input remains suspended.
use crate::{app_image::Home, retained_runtime::record::{SleepRecord, stamp_rejection}};
use core::fmt::Write;
use newt_c3_board::PowerPress;
use newt_input_policy::native::QuiescedInput;

#[cfg(feature = "dev-usb")]
pub(crate) struct SleepTail {
    pub(crate) visible_us: u32,
    pub(crate) timer_wake: bool,
}

#[cfg_attr(not(any(feature = "dev-usb", feature = "a4")), repr(transparent))]
pub struct PreparedSleep {
    #[cfg(feature = "a4")]
    pub(crate) page_crc: u32,
    pub(crate) record: SleepRecord,
    #[cfg(feature = "dev-usb")]
    pub(crate) request_us: u32,
}

pub fn delay_ms(ms: u32) {
    // SAFETY: the application's UI loop runs on the Arduino FreeRTOS task with
    // the scheduler active, never from an ISR or with the scheduler suspended.
    unsafe { newt_c3_board::delay_ms(ms) }
}

/// A real native failure cannot return into a partially updated application.
pub fn stop() -> ! { crate::stop() }

/// The caller's actual reader preparation closes its source/session and all
/// derived I/O before returning the record. This fixed image boundary never
/// resumes the task after rails or wake configuration have been committed: it
/// returns only when Power capture or the wake pin could not be set up.
pub(crate) fn enter_sleep_quiesced<'sdk>(home: &mut Home<'sdk>, input: &QuiescedInput<'_>,
    power_press: Option<&mut PowerPress<'_>>,
    queued_wake: bool,
    #[cfg(feature = "dev-usb")] tail: SleepTail,
    prepare: &mut dyn FnMut(&mut Home<'sdk>, &dyn Fn() -> bool) -> PreparedSleep,
) {
    let Some(power_press) = power_press else { return; };
    // SAFETY: the task is suspended and the scoped Power handler only samples
    // the pin. No frame or parser loan reaches this boundary.
    unsafe { home.bus.board.wait_power_release(input); }
    // SAFETY: the same physical-input barrier remains live through reset.
    if !unsafe { home.bus.board.arm_power_wake_pin_available(input) } { return; }
    let prepared = prepare(home, &|| queued_wake || power_press.requested());
    let mut retained = prepared.record;
    let _written = home.write_retained_sleep(&retained).is_ok();
    let _retired = home.bus.board.panel_sleep().is_ok();
    #[cfg(feature = "a4")]
    home.bus.board.record_sleep_frame(retained.checksum,
        if _written && _retired { prepared.page_crc } else { 0 });
    #[cfg(feature = "dev-usb")]
    {
        let pre_rails_us = home.bus.board.micros();
        let _ = writeln!(home.bus.log, "Sleep tail us: {} {}",
            prepared.request_us.wrapping_sub(tail.visible_us), pre_rails_us.wrapping_sub(prepared.request_us));
    }
    home.bus.log.flush();
    if power_press.finish() || queued_wake {
        restart_to_saved_route(home, &mut retained);
    }
    #[cfg(feature = "dev-usb")]
    if tail.timer_wake && !newt_c3_board::arm_dev_sleep_timer(input) {
        restart_to_saved_route(home, &mut retained);
    }
    // SAFETY: the image's actual prepare callback closed every selected
    // file, optional session and storage/parse loan before this point.
    unsafe { home.bus.board.power_down_rails(input); }
    enter_prepared_sleep(home, input, &mut retained)
}

/// Preparation closed the reader. Reuse the rejected-sleep boot path before
/// cutting any rails or returning control to the input task.
#[inline(never)]
fn restart_to_saved_route(home: &mut Home<'_>, retained: &mut SleepRecord) -> ! {
    stamp_rejection(retained);
    let _ = home.write_retained_sleep(retained);
    home.bus.board.restart();
    stop()
}

/// Frozen enterDeepSleep's named, straight-line try/stamp/restart boundary.
/// Keep it out of line so the image gate can verify every required edge.
#[inline(never)]
// SAFETY: only a unique .text.* input section name, which the linker places
// with all other code, so the Hub's size build keeps this boundary whole.
#[cfg_attr(feature = "hub", unsafe(link_section = ".text.newt_enter_prepared_sleep"))]
fn enter_prepared_sleep(home: &mut Home<'_>, input: &QuiescedInput<'_>, retained: &mut SleepRecord) -> ! {
    // SAFETY: task stays suspended; wake is armed, records/IO are closed,
    // the button was released and the SDK panel/rails have powered down.
    let error = unsafe { home.bus.board.try_sleep(input) };
    stamp_rejection(retained);
    store_rejection(home, retained, error);
    home.bus.board.restart();
    stop()
}

/// The existing RTC write and diagnostics, after rejection was stamped and
/// before restart. This holds no I/O/source or additional record owner.
#[inline(never)]
// SAFETY: only a unique .text.* input section name, which the linker places
// with all other code, so the Hub's size build keeps this boundary whole.
#[cfg_attr(feature = "hub", unsafe(link_section = ".text.newt_store_rejection"))]
fn store_rejection(home: &mut Home<'_>, retained: &SleepRecord, error: i32) {
    let _ = home.write_retained_sleep(retained);
    let _ = writeln!(home.bus.log, "Newt sleep entry returned: error={}; restarting to saved route", error);
    home.bus.log.flush();
}
