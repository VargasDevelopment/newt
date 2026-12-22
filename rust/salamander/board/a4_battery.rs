// SPDX-License-Identifier: MIT
//! Thin A4 native-to-core bridge for stabilized ADC and CW2015 battery readings.
use crate::hardware::RawBattery;
use newt_core::a4_battery::{self, BatteryReading, GAUGE_REGISTERS, GaugeRead, RTC_WORDS, SAMPLE_COUNT};

const NB_HW_OK: i32 = 0;
const NB_HW_NULL: i32 = 1;

// hardware.h's nb_a4_gauge_status.
const GAUGE_REGISTERS_READ: u8 = 0;
const GAUGE_FAILED: u8 = 1;
const GAUGE_DEFERRED: u8 = 2;
const GAUGE_UNIDENTIFIED: u8 = 3;

/// Validate the shared RTC and output pointers, run `update` and publish its reading.
///
/// # Safety
/// `rtc_words` and `out` are null or point to live, exclusive `RTC_WORDS` u32s
/// and one `nb_hw_battery`.
unsafe fn publish(
    rtc_words: *mut u32,
    out: *mut RawBattery,
    update: impl FnOnce(&mut [u32; RTC_WORDS]) -> BatteryReading,
) -> i32 {
    if rtc_words.is_null() || !rtc_words.is_aligned() || out.is_null() || !out.is_aligned() {
        return NB_HW_NULL;
    }
    // SAFETY: validated non-null aligned pointer to the sole UI-task RTC slot of `RTC_WORDS` u32s.
    let rtc: &mut [u32; RTC_WORDS] = unsafe { &mut *rtc_words.cast::<[u32; RTC_WORDS]>() };
    let reading = update(rtc);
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
    if samples_mv.is_null() || !samples_mv.is_aligned() {
        return NB_HW_NULL;
    }
    // SAFETY: validated non-null aligned pointer to a live stack array of `SAMPLE_COUNT` u16s.
    let samples: [u16; SAMPLE_COUNT] = unsafe { *samples_mv.cast::<[u16; SAMPLE_COUNT]>() };
    // SAFETY: the caller's contract above covers `rtc_words` and `out`.
    unsafe {
        publish(rtc_words, out, |rtc| {
            a4_battery::update_adc(rtc, samples, charging_high_count, discard_retained != 0)
        })
    }
}

// SAFETY: private hardware.h ABI for A4's synchronous UI-task battery read.
// Caller supplies a live pointer to `GAUGE_REGISTERS` bytes, read only when
// `status` says they were read, plus the same RTC and output pointers as
// `nb_a4_battery_stabilize`. Null or unaligned pointers, or an unknown
// `status`, return `NB_HW_NULL` without dereferencing.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nb_a4_battery_gauge(
    registers: *const u8,
    status: u8,
    charging_high_count: u8,
    discard_retained: u8,
    rtc_words: *mut u32,
    out: *mut RawBattery,
) -> i32 {
    if registers.is_null() {
        return NB_HW_NULL;
    }
    let read = match status {
        // SAFETY: validated non-null pointer to a live array of `GAUGE_REGISTERS` bytes.
        GAUGE_REGISTERS_READ => GaugeRead::Registers(unsafe { *registers.cast::<[u8; GAUGE_REGISTERS]>() }),
        GAUGE_FAILED => GaugeRead::Failed,
        GAUGE_DEFERRED => GaugeRead::Deferred,
        GAUGE_UNIDENTIFIED => GaugeRead::Unidentified,
        _ => return NB_HW_NULL,
    };
    // SAFETY: the caller's contract above covers `rtc_words` and `out`.
    unsafe {
        publish(rtc_words, out, |rtc| {
            a4_battery::update_gauge(rtc, read, charging_high_count, discard_retained != 0)
        })
    }
}
