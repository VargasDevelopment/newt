// SPDX-License-Identifier: MIT
//! Exhaustive host tests for `newt_core::a4_battery` and the Salamander A4 FFI bridge.
use newt_core::a4_battery::{
    BOUNDARIES_MV, RTC_MAGIC, RTC_VERSION, RTC_WORDS, SAMPLE_COUNT, SettledEstimate, decode_rtc,
    encode_rtc, median_mv, qualify_charging, raw_percent, step, update,
};
use newt_core::wire::{fnv1a, put32};

#[path = "raw_battery.rs"]
mod hardware;

#[path = "a4_battery_ffi.rs"]
mod ffi;

const CHG_OFF: u8 = 0;
const CHG_ON: u8 = SAMPLE_COUNT as u8;

fn all(mv: u16) -> [u16; SAMPLE_COUNT] {
    [mv; SAMPLE_COUNT]
}

fn est(percentage: u16, millivolts: u16, charging: bool) -> SettledEstimate {
    SettledEstimate {
        percentage,
        millivolts,
        charging,
        reanchor: false,
    }
}

fn forge_rtc(magic: u32, version: u32, packed: u32) -> [u32; RTC_WORDS] {
    let mut bytes = [0u8; 12];
    put32(&mut bytes, 0, magic);
    put32(&mut bytes, 4, version);
    put32(&mut bytes, 8, packed);
    [magic, version, packed, fnv1a(&bytes)]
}

fn test_raw_boundaries() {
    assert_eq!(raw_percent(0), 0);
    assert_eq!(raw_percent(3564), 0);
    for (idx, &boundary) in BOUNDARIES_MV.iter().enumerate() {
        let low = (idx as u16) * 10;
        let high = low + 10;
        assert_eq!(raw_percent(boundary - 1), low, "below boundary {boundary}");
        assert_eq!(raw_percent(boundary), high, "at boundary {boundary}");
    }
    assert_eq!(raw_percent(u16::MAX), 100);
}

fn test_median_filter() {
    assert_eq!(
        median_mv([65535, 4120, 4125, 4122, 4123, 4124, 4121]),
        4123,
        "median failed to reject single high spike"
    );
    assert_eq!(
        median_mv([0, 4135, 4133, 4134, 4136, 4132, 4135]),
        4134,
        "median failed to reject single zero dip"
    );
    assert_eq!(
        median_mv([4135, 4132, 4136, 4134, 4133, 4135, 4134]),
        4134,
        "median should pick middle value"
    );
    assert_eq!(
        median_mv([0, 0, 0, 4135, 4136, 4137, 4138]),
        4135,
        "median failed to reject three low dips"
    );
    assert_eq!(
        median_mv([4131, 4132, 4133, 4134, 5000, 6000, 65535]),
        4134,
        "median failed to reject three high spikes"
    );
    assert_eq!(median_mv([0, 0, 0, 0, 4135, 4136, 4137]), 0);
}

fn test_rtc_codec_and_forged_corruption() {
    assert_eq!(decode_rtc(&[0; RTC_WORDS]), None, "zero RTC must be invalid");
    assert_eq!(decode_rtc(&[u32::MAX; RTC_WORDS]), None, "0xFF RTC must be invalid");

    // Invalid estimates cannot be encoded.
    assert_eq!(encode_rtc(est(100, 0, false)), None);
    assert_eq!(encode_rtc(est(73, 3990, false)), None);
    assert_eq!(encode_rtc(est(110, 4200, false)), None);

    for step_idx in 0..=10u16 {
        let pct = step_idx * 10;
        for charging in [false, true] {
            for reanchor in [false, true] {
                let sample = SettledEstimate {
                    percentage: pct,
                    millivolts: 3500 + pct * 7,
                    charging,
                    reanchor,
                };
                let words = encode_rtc(sample).expect("valid estimate must encode");
                assert_eq!(words[0], RTC_MAGIC);
                assert_eq!(words[1], RTC_VERSION);
                assert_eq!(decode_rtc(&words), Some(sample));

                // Every single bit flip across all 128 bits must fail verification.
                for word_idx in 0..RTC_WORDS {
                    for bit in 0..32u32 {
                        let mut damaged = words;
                        damaged[word_idx] ^= 1u32 << bit;
                        assert_eq!(
                            decode_rtc(&damaged),
                            None,
                            "corrupt RTC accepted after bit flip word={word_idx} bit={bit}"
                        );
                    }
                }
            }
        }
    }

    // Recompute valid FNV-1a checksums to prove each semantic guard works independently.
    let valid_packed = 4100u32 | (90u32 << 16);
    assert!(decode_rtc(&forge_rtc(RTC_MAGIC, RTC_VERSION, valid_packed)).is_some());

    assert_eq!(
        decode_rtc(&forge_rtc(RTC_MAGIC, RTC_VERSION, valid_packed | (1u32 << 26))),
        None,
        "forged reserved bits accepted"
    );
    assert_eq!(
        decode_rtc(&forge_rtc(RTC_MAGIC, 0, valid_packed)),
        None,
        "forged version 0 accepted"
    );
    assert_eq!(
        decode_rtc(&forge_rtc(RTC_MAGIC, 2, valid_packed)),
        None,
        "forged version 2 accepted"
    );
    assert_eq!(
        decode_rtc(&forge_rtc(0, RTC_VERSION, valid_packed)),
        None,
        "forged zero magic accepted"
    );
    assert_eq!(
        decode_rtc(&forge_rtc(RTC_MAGIC, RTC_VERSION, 90u32 << 16)),
        None,
        "forged zero millivolts accepted"
    );
    for bad_pct in [73u32, 105, 110, 255] {
        assert_eq!(
            decode_rtc(&forge_rtc(RTC_MAGIC, RTC_VERSION, 4100u32 | (bad_pct << 16))),
            None,
            "forged invalid percent {bad_pct} accepted"
        );
    }
}

fn test_hysteresis_all_notches_and_monotonicity() {
    const DEADBAND_MV: u16 = 25;

    let at_100 = Some(est(100, 4135, false));
    assert_eq!(
        step(at_100, 4130 - DEADBAND_MV, false).percentage,
        100,
        "hysteresis failed to hold 100% inside deadband"
    );
    assert_eq!(
        step(at_100, 4130 - DEADBAND_MV - 1, false).percentage,
        90,
        "failed to step down from 100% to 90% past deadband"
    );

    let at_90 = Some(est(90, 4104, false));
    assert_eq!(
        step(at_90, 4130 + DEADBAND_MV - 1, false).percentage,
        90,
        "hysteresis failed to hold 90% inside deadband"
    );
    assert_eq!(
        step(at_90, 4130 + DEADBAND_MV, false).percentage,
        100,
        "failed to step up from 90% to 100% past deadband"
    );

    for (idx, &boundary) in BOUNDARIES_MV.iter().enumerate() {
        let lower_pct = (idx as u16) * 10;
        let upper_pct = lower_pct + 10;

        let from_upper = Some(est(upper_pct, boundary + 5, false));
        assert_eq!(
            step(from_upper, boundary - DEADBAND_MV, false).percentage,
            upper_pct,
            "upper notch {upper_pct}% dropped inside deadband at boundary {boundary}"
        );
        assert_eq!(
            step(from_upper, boundary - DEADBAND_MV - 1, false).percentage,
            lower_pct,
            "upper notch {upper_pct}% did not step down to {lower_pct}% at boundary {boundary}"
        );

        let from_lower = Some(est(lower_pct, boundary - 5, false));
        assert_eq!(
            step(from_lower, boundary + DEADBAND_MV - 1, false).percentage,
            lower_pct,
            "lower notch {lower_pct}% rose inside deadband at boundary {boundary}"
        );
        assert_eq!(
            step(from_lower, boundary + DEADBAND_MV, false).percentage,
            upper_pct,
            "lower notch {lower_pct}% did not step up to {upper_pct}% at boundary {boundary}"
        );
    }

    // Global monotonicity across all previous notches and voltages.
    for prev_idx in 0..=10u16 {
        let prev = Some(est(prev_idx * 10, 3900, false));
        let mut last = 0u16;
        for mv in 3400..=4300u16 {
            let pct = step(prev, mv, false).percentage;
            assert!(pct >= last, "non-monotonic step at prev={} mv={mv}", prev_idx * 10);
            assert!(pct <= 100 && pct % 10 == 0);
            last = pct;
        }
    }

    // Large real jumps update directly in one step without single-notch lag.
    assert_eq!(step(at_100, 3800, false).percentage, 50);
    assert_eq!(step(Some(est(20, 3740, true)), 4180, true).percentage, 100);
}

fn test_low_battery_operational_gates() {
    let retained_20 = Some(est(20, 3720, false));
    assert_eq!(step(retained_20, 3710, false).percentage, 20);
    assert_eq!(step(retained_20, 3709, false).percentage, 20);
    assert_eq!(step(retained_20, 3685, false).percentage, 20);
    assert_eq!(step(retained_20, 3684, false).percentage, 10);

    assert_eq!(step(None, 3684, false).percentage, 10);
    assert_eq!(step(None, 3685, false).percentage, 10);
    assert_eq!(step(None, 3709, false).percentage, 10);
    assert_eq!(step(None, 3710, false).percentage, 20);
}

fn test_update_lifecycle() {
    // 1. Cold boot discards stale valid RTC and seeds freshly.
    let mut rtc = encode_rtc(est(100, 4160, false)).unwrap();
    let r = update(&mut rtc, all(4120), CHG_OFF, true);
    assert_eq!(r.percentage, 90, "cold boot kept stale RTC estimate");
    assert!(r.percentage_known && r.millivolts_known && r.charging_known && !r.charging);
    assert_eq!(decode_rtc(&rtc), Some(est(90, 4120, false)));

    // 2. Cold boot with failed first ADC (0 mV) clears stale RTC so read #2 seeds fresh.
    rtc = encode_rtc(est(100, 4160, false)).unwrap();
    let failed = update(&mut rtc, all(0), CHG_OFF, true);
    assert!(!failed.percentage_known && !failed.millivolts_known);
    assert_eq!(rtc, [0; RTC_WORDS], "cold boot failed ADC did not clear stale RTC");
    let second = update(&mut rtc, all(4120), CHG_OFF, false);
    assert_eq!(second.percentage, 90, "stale RTC survived failed cold-boot read");

    // 3. Retained estimate survives warm read / soft restart and blocks 90% <-> 100% bounce.
    let r1 = update(&mut rtc, all(4155), CHG_OFF, false);
    assert_eq!(r1.percentage, 100);
    let sag = update(&mut rtc, [4110, 4112, 4108, 4111, 3500, 4113, 4109], CHG_OFF, false);
    assert_eq!(sag.millivolts, 4110);
    assert_eq!(
        sag.percentage, 100,
        "retained RTC anchor did not prevent 100% -> 90% bounce on load sag"
    );

    // 4. Warm transient ADC failure (0 mV, same charge state) preserves valid RTC anchor.
    let saved_rtc = rtc;
    let glitch = update(&mut rtc, all(0), CHG_OFF, false);
    assert!(!glitch.percentage_known && !glitch.millivolts_known);
    assert_eq!(rtc, saved_rtc, "transient warm 0 mV read clobbered valid RTC");
    let after_glitch = update(&mut rtc, all(4112), CHG_OFF, false);
    assert_eq!(after_glitch.percentage, 100);

    // 5. Corrupt RTC on warm boot falls back cleanly to fresh median sample and heals RTC.
    rtc[3] ^= 1;
    let healed = update(&mut rtc, all(4120), CHG_OFF, false);
    assert_eq!(healed.percentage, 90, "corrupt RTC was not discarded");
    assert_eq!(decode_rtc(&rtc), Some(est(90, 4120, false)));
}

fn test_stat_qualification_and_zero_mv_transitions() {
    let settled_off = Some(est(90, 4113, false));
    let settled_on = Some(est(100, 4147, true));

    for count in 1..CHG_ON {
        assert!(
            !qualify_charging(settled_off, count),
            "mixed STAT burst {count}/7 flipped charging off->on"
        );
        assert!(
            qualify_charging(settled_on, count),
            "mixed STAT burst {count}/7 flipped charging on->off"
        );
    }
    assert!(qualify_charging(settled_off, CHG_ON));
    assert!(!qualify_charging(settled_on, CHG_OFF));
    assert!(!qualify_charging(None, 3));
    assert!(qualify_charging(None, 4));

    // A STAT glitch inside the deadband (4147 mV with 1..6 HIGH) must NOT reset hysteresis.
    let mut rtc = encode_rtc(settled_off.unwrap()).unwrap();
    for glitch_count in 1..CHG_ON {
        let r = update(&mut rtc, all(4147), glitch_count, false);
        assert_eq!(
            r.percentage, 90,
            "STAT glitch ({glitch_count}/7) defeated hysteresis inside deadband"
        );
        assert!(!r.charging, "STAT glitch ({glitch_count}/7) flipped charging");
    }
    // Genuine plug-in (7/7 HIGH) and unplug (0/7 HIGH) re-anchor immediately.
    let plugged = update(&mut rtc, all(4147), CHG_ON, false);
    assert_eq!((plugged.percentage, plugged.charging), (100, true));
    let unplugged = update(&mut rtc, all(4113), CHG_OFF, false);
    assert_eq!((unplugged.percentage, unplugged.charging), (90, false));

    // Qualified unplug during a 0 mV ADC failure must persist across a subsequent 1/7 STAT glitch
    // AND re-anchor the next valid voltage cleanly (charging=true -> false).
    rtc = encode_rtc(est(10, 3680, true)).unwrap();
    let unplug_fault = update(&mut rtc, all(0), CHG_OFF, false);
    assert!(!unplug_fault.percentage_known && !unplug_fault.charging);
    let after_unplug = update(&mut rtc, all(3680), 1, false);
    assert!(
        !after_unplug.charging,
        "failed ADC burst undid qualified unplug after 1/7 STAT glitch"
    );
    assert_eq!(after_unplug.percentage, 10);

    // Same unplug-during-0mV re-anchors 100% -> 90% on 4115 mV (within deadband of old 100%).
    rtc = encode_rtc(est(100, 4180, true)).unwrap();
    let _ = update(&mut rtc, all(0), CHG_OFF, false);
    let reanchored_unplug = update(&mut rtc, all(4115), CHG_OFF, false);
    assert_eq!((reanchored_unplug.percentage, reanchored_unplug.charging), (90, false));

    // Reverse direction: qualified plug-in during a 0 mV ADC failure persists across a 6/7 STAT
    // glitch AND re-anchors 90% -> 100% on 4147 mV.
    rtc = encode_rtc(est(90, 4115, false)).unwrap();
    let plug_fault = update(&mut rtc, all(0), CHG_ON, false);
    assert!(!plug_fault.percentage_known && plug_fault.charging);
    let after_plug = update(&mut rtc, all(4147), CHG_ON - 1, false);
    assert!(
        after_plug.charging,
        "failed ADC burst undid qualified plug-in after 6/7 STAT glitch"
    );
    assert_eq!(after_plug.percentage, 100);
}

fn test_ffi_bridge() {
    let samples = all(4135);
    let mut rtc = [0u32; RTC_WORDS];
    let mut out = hardware::RawBattery::default();

    // Null pointer rejection.
    assert_eq!(
        unsafe { ffi::nb_a4_battery_stabilize(core::ptr::null(), CHG_OFF, 1, rtc.as_mut_ptr(), &mut out) },
        1
    );
    assert_eq!(
        unsafe { ffi::nb_a4_battery_stabilize(samples.as_ptr(), CHG_OFF, 1, core::ptr::null_mut(), &mut out) },
        1
    );
    assert_eq!(
        unsafe { ffi::nb_a4_battery_stabilize(samples.as_ptr(), CHG_OFF, 1, rtc.as_mut_ptr(), core::ptr::null_mut()) },
        1
    );

    // Guaranteed-misaligned pointers from explicitly 4-byte-aligned storage.
    #[repr(align(4))]
    struct Aligned([u8; 64]);
    let mut raw_buf = Aligned([0u8; 64]);
    let unaligned_samples = unsafe { raw_buf.0.as_ptr().add(1).cast::<u16>() };
    let unaligned_rtc = unsafe { raw_buf.0.as_mut_ptr().add(1).cast::<u32>() };
    let unaligned_out = unsafe { raw_buf.0.as_mut_ptr().add(1).cast::<hardware::RawBattery>() };
    assert!(!unaligned_samples.is_aligned() && !unaligned_rtc.is_aligned() && !unaligned_out.is_aligned());
    assert_eq!(
        unsafe { ffi::nb_a4_battery_stabilize(unaligned_samples, CHG_OFF, 1, rtc.as_mut_ptr(), &mut out) },
        1
    );
    assert_eq!(
        unsafe { ffi::nb_a4_battery_stabilize(samples.as_ptr(), CHG_OFF, 1, unaligned_rtc, &mut out) },
        1
    );
    assert_eq!(
        unsafe { ffi::nb_a4_battery_stabilize(samples.as_ptr(), CHG_OFF, 1, rtc.as_mut_ptr(), unaligned_out) },
        1
    );

    // Normal FFI call seeds RTC and stabilizes next call.
    assert_eq!(
        unsafe { ffi::nb_a4_battery_stabilize(samples.as_ptr(), CHG_OFF, 1, rtc.as_mut_ptr(), &mut out) },
        0
    );
    assert_eq!(out.percentage, 100);
    assert_eq!(out.millivolts, 4135);
    assert_eq!((out.percentage_known, out.millivolts_known, out.charging_known, out.charging), (1, 1, 1, 0));

    let sag = all(4112);
    assert_eq!(
        unsafe { ffi::nb_a4_battery_stabilize(sag.as_ptr(), CHG_OFF, 0, rtc.as_mut_ptr(), &mut out) },
        0
    );
    assert_eq!(out.percentage, 100);
    assert_eq!(out.millivolts, 4112);
}

fn main() {
    test_raw_boundaries();
    test_median_filter();
    test_rtc_codec_and_forged_corruption();
    test_hysteresis_all_notches_and_monotonicity();
    test_low_battery_operational_gates();
    test_update_lifecycle();
    test_stat_qualification_and_zero_mv_transitions();
    test_ffi_bridge();
    println!("PASS A4 battery core estimator, STAT qualification, hysteresis, RTC codec, corruption and FFI tests");
}
