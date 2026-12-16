// SPDX-License-Identifier: MIT
//! Thin A4 native-to-core bridge for stabilized ADC battery readings.
use crate::hardware::RawBattery;
use newt_core::a4_battery::{self, RTC_WORDS, SAMPLE_COUNT};

const NB_HW_OK: i32 = 0;
const NB_HW_NULL: i32 = 1;

// SAFETY: private hardware.h ABI for A4's synchronous UI-task battery read.
// Caller supplies live, aligned pointers to `SAMPLE_COUNT` u16 samples,
// `RTC_WORDS` u32 RTC words, and one `nb_hw_battery` output; null or unaligned
// pointers return `NB_HW_NULL` without dereferencing.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nb_a4_battery_stabilize(
    samples_mv: *const u16,
    charging_high_count: u8,
    discard_retained: u8,
    rtc_words: *mut u32,
    out: *mut RawBattery,
) -> i32 {
    if samples_mv.is_null()
        || !samples_mv.is_aligned()
        || rtc_words.is_null()
        || !rtc_words.is_aligned()
        || out.is_null()
        || !out.is_aligned()
    {
        return NB_HW_NULL;
    }
    // SAFETY: validated non-null aligned pointer to a live stack array of `SAMPLE_COUNT` u16s.
    let samples: [u16; SAMPLE_COUNT] = unsafe { *samples_mv.cast::<[u16; SAMPLE_COUNT]>() };
    // SAFETY: validated non-null aligned pointer to the sole UI-task RTC slot of `RTC_WORDS` u32s.
    let rtc: &mut [u32; RTC_WORDS] = unsafe { &mut *rtc_words.cast::<[u32; RTC_WORDS]>() };
    let reading = a4_battery::update(rtc, samples, charging_high_count, discard_retained != 0);
    // SAFETY: validated non-null aligned exclusive `nb_hw_battery` output.
    unsafe {
        out.write(RawBattery {
            percentage: reading.percentage,
            millivolts: reading.millivolts,
            percentage_known: u8::from(reading.percentage_known),
            millivolts_known: u8::from(reading.millivolts_known),
            charging_known: u8::from(reading.charging_known),
            charging: u8::from(reading.charging),
        });
    }
    NB_HW_OK
}
