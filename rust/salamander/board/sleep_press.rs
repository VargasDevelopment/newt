// SPDX-License-Identifier: MIT
//! The sleeping UI lends temporary state to the Power GPIO interrupt.
use core::cell::UnsafeCell;
use newt_input_policy::native::QuiescedInput;

// SAFETY: the declarations match Salamander's board.h.
unsafe extern "C" {
    fn nb_capture_power_press(state: *mut u32) -> u32;
    fn nb_finish_power_capture(state: *mut u32) -> u32;
    #[cfg(feature = "dev-usb")]
    fn nb_dev_sleep_timer() -> i32;
}

#[cfg(feature = "dev-usb")]
pub fn arm_dev_sleep_timer(_input: &QuiescedInput<'_>) -> bool {
    // SAFETY: the UI owns wake configuration while input is suspended.
    unsafe { nb_dev_sleep_timer() == 0 }
}

pub struct PowerPress<'a>(Option<&'a UnsafeCell<[u32; 2]>>);

pub fn with_power_press<R>(_input: &QuiescedInput<'_>,
    operation: impl FnOnce(Option<&mut PowerPress<'_>>) -> R,
) -> R {
    let state = UnsafeCell::new([0; 2]);
    // SAFETY: scoped input exclusion grants the pin. The stack state stays
    // live until the private guard removes the ISR.
    if unsafe { nb_capture_power_press(state.get().cast()) } == 0 { return operation(None); }
    operation(Some(&mut PowerPress(Some(&state))))
}

impl PowerPress<'_> {
    pub fn finish(&mut self) -> bool {
        let Some(state) = self.0.take() else { return false; };
        // SAFETY: the suspended task and ISR's original state are still live.
        unsafe { nb_finish_power_capture(state.get().cast()) != 0 }
    }
}

impl Drop for PowerPress<'_> {
    fn drop(&mut self) { self.finish(); }
}
