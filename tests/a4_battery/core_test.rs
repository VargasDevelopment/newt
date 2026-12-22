// SPDX-License-Identifier: MIT
//! Exhaustive host tests for `newt_core::a4_battery` and the Salamander A4 FFI bridge.
use newt_core::a4_battery::{
    BOUNDARIES_MV, GAUGE_REGISTERS, GaugeRead, GaugeSample,
    RTC_MAGIC, RTC_VERSION, RTC_WORDS, SAMPLE_COUNT, Sample, SettledEstimate, Source, decode_gauge,
    decode_rtc, encode_rtc, gauge_percent, median_mv, qualify_charging, raw_percent, step, update_adc,
    update_gauge,
};
use newt_core::wire::{fnv1a, put32};

#[path = "raw_battery.rs"]
mod hardware;

#[path = "a4_battery_ffi.rs"]
mod ffi;

const CHG_OFF: u8 = 0;
const CHG_ON: u8 = SAMPLE_COUNT as u8;
// The gauge's 0.25% deadband and prompt-drop ceiling, stated here so a change
// to the crate's constants is a test failure rather than a moved expectation.
const DEADBAND_Q8: u16 = 64;
const PROMPT_DROP_PERCENT: u16 = 20;

fn all(mv: u16) -> [u16; SAMPLE_COUNT] {
    [mv; SAMPLE_COUNT]
}

fn est(percentage: u16, millivolts: u16, charging: bool) -> SettledEstimate {
    SettledEstimate {
        percentage,
        millivolts,
        charging,
        reanchor: false,
        source: Source::Adc,
    }
}

fn forge_rtc(magic: u32, version: u32, packed: u32) -> [u32; RTC_WORDS] {
    let mut bytes = [0u8; 12];
    put32(&mut bytes, 0, magic);
    put32(&mut bytes, 4, version);
    put32(&mut bytes, 8, packed);
    [magic, version, packed, fnv1a(&bytes)]
}

fn gauge_est(percentage: u16, charging: bool) -> SettledEstimate {
    SettledEstimate {
        percentage,
        millivolts: 3900,
        charging,
        reanchor: false,
        source: Source::Gauge,
    }
}

/// The CW2015 registers stock reads for a state of charge and voltage.
fn regs(soc_q8: u16, millivolts: u16, mode: u8) -> [u8; GAUGE_REGISTERS] {
    let vcell = (u32::from(millivolts) * 1000 - 500).div_ceil(305);
    assert_eq!((vcell * 305 + 500) / 1000, u32::from(millivolts));
    let [soc_hi, soc_lo] = soc_q8.to_be_bytes();
    [(vcell >> 8) as u8, vcell as u8, soc_hi, soc_lo, 0, 0, 0, mode]
}

fn gauge(soc_q8: u16) -> Sample {
    Sample::Gauge(GaugeSample { millivolts: 3900, soc_q8 })
}

/// The smallest state of charge stock shows as `percent` (2..=100).
fn soc_floor(percent: u16) -> u16 {
    256 * (percent - 1) - 128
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
                    source: Source::Adc,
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

    for reserved in 27..32 {
        assert_eq!(
            decode_rtc(&forge_rtc(RTC_MAGIC, RTC_VERSION, valid_packed | (1u32 << reserved))),
            None,
            "forged reserved bits accepted (bit {reserved})"
        );
    }
    for version in [0, 1, 3] {
        assert_eq!(
            decode_rtc(&forge_rtc(RTC_MAGIC, version, valid_packed)),
            None,
            "forged version {version} accepted"
        );
    }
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
        step(at_100, Sample::Adc(4130 - DEADBAND_MV), false).percentage,
        100,
        "hysteresis failed to hold 100% inside deadband"
    );
    assert_eq!(
        step(at_100, Sample::Adc(4130 - DEADBAND_MV - 1), false).percentage,
        90,
        "failed to step down from 100% to 90% past deadband"
    );

    let at_90 = Some(est(90, 4104, false));
    assert_eq!(
        step(at_90, Sample::Adc(4130 + DEADBAND_MV - 1), false).percentage,
        90,
        "hysteresis failed to hold 90% inside deadband"
    );
    assert_eq!(
        step(at_90, Sample::Adc(4130 + DEADBAND_MV), false).percentage,
        100,
        "failed to step up from 90% to 100% past deadband"
    );

    for (idx, &boundary) in BOUNDARIES_MV.iter().enumerate() {
        let lower_pct = (idx as u16) * 10;
        let upper_pct = lower_pct + 10;

        let from_upper = Some(est(upper_pct, boundary + 5, false));
        assert_eq!(
            step(from_upper, Sample::Adc(boundary - DEADBAND_MV), false).percentage,
            upper_pct,
            "upper notch {upper_pct}% dropped inside deadband at boundary {boundary}"
        );
        assert_eq!(
            step(from_upper, Sample::Adc(boundary - DEADBAND_MV - 1), false).percentage,
            lower_pct,
            "upper notch {upper_pct}% did not step down to {lower_pct}% at boundary {boundary}"
        );

        let from_lower = Some(est(lower_pct, boundary - 5, false));
        assert_eq!(
            step(from_lower, Sample::Adc(boundary + DEADBAND_MV - 1), false).percentage,
            lower_pct,
            "lower notch {lower_pct}% rose inside deadband at boundary {boundary}"
        );
        assert_eq!(
            step(from_lower, Sample::Adc(boundary + DEADBAND_MV), false).percentage,
            upper_pct,
            "lower notch {lower_pct}% did not step up to {upper_pct}% at boundary {boundary}"
        );
    }

    // Global monotonicity across all previous notches and voltages.
    for prev_idx in 0..=10u16 {
        let prev = Some(est(prev_idx * 10, 3900, false));
        let mut last = 0u16;
        for mv in 3400..=4300u16 {
            let pct = step(prev, Sample::Adc(mv), false).percentage;
            assert!(pct >= last, "non-monotonic step at prev={} mv={mv}", prev_idx * 10);
            assert!(pct <= 100 && pct % 10 == 0);
            last = pct;
        }
    }

    // Large real jumps update directly in one step without single-notch lag.
    assert_eq!(step(at_100, Sample::Adc(3800), false).percentage, 50);
    assert_eq!(step(Some(est(20, 3740, true)), Sample::Adc(4180), true).percentage, 100);
}

fn test_low_battery_operational_gates() {
    let retained_20 = Some(est(20, 3720, false));
    assert_eq!(step(retained_20, Sample::Adc(3710), false).percentage, 20);
    assert_eq!(step(retained_20, Sample::Adc(3709), false).percentage, 20);
    assert_eq!(step(retained_20, Sample::Adc(3685), false).percentage, 20);
    assert_eq!(step(retained_20, Sample::Adc(3684), false).percentage, 10);

    assert_eq!(step(None, Sample::Adc(3684), false).percentage, 10);
    assert_eq!(step(None, Sample::Adc(3685), false).percentage, 10);
    assert_eq!(step(None, Sample::Adc(3709), false).percentage, 10);
    assert_eq!(step(None, Sample::Adc(3710), false).percentage, 20);
}

fn test_update_lifecycle() {
    // 1. Cold boot discards stale valid RTC and seeds freshly.
    let mut rtc = encode_rtc(est(100, 4160, false)).unwrap();
    let r = update_adc(&mut rtc, all(4120), CHG_OFF, true);
    assert_eq!(r.percentage, 90, "cold boot kept stale RTC estimate");
    assert!(r.percentage_known && r.millivolts_known && r.charging_known && !r.charging);
    assert_eq!(decode_rtc(&rtc), Some(est(90, 4120, false)));

    // 2. Cold boot with failed first ADC (0 mV) clears stale RTC so read #2 seeds fresh.
    rtc = encode_rtc(est(100, 4160, false)).unwrap();
    let failed = update_adc(&mut rtc, all(0), CHG_OFF, true);
    assert!(!failed.percentage_known && !failed.millivolts_known);
    assert_eq!(rtc, [0; RTC_WORDS], "cold boot failed ADC did not clear stale RTC");
    let second = update_adc(&mut rtc, all(4120), CHG_OFF, false);
    assert_eq!(second.percentage, 90, "stale RTC survived failed cold-boot read");

    // 3. Retained estimate survives warm read / soft restart and blocks 90% <-> 100% bounce.
    let r1 = update_adc(&mut rtc, all(4155), CHG_OFF, false);
    assert_eq!(r1.percentage, 100);
    let sag = update_adc(&mut rtc, [4110, 4112, 4108, 4111, 3500, 4113, 4109], CHG_OFF, false);
    assert_eq!(sag.millivolts, 4110);
    assert_eq!(
        sag.percentage, 100,
        "retained RTC anchor did not prevent 100% -> 90% bounce on load sag"
    );

    // 4. Warm transient ADC failure (0 mV, same charge state) preserves valid RTC anchor.
    let saved_rtc = rtc;
    let glitch = update_adc(&mut rtc, all(0), CHG_OFF, false);
    assert!(!glitch.percentage_known && !glitch.millivolts_known);
    assert_eq!(rtc, saved_rtc, "transient warm 0 mV read clobbered valid RTC");
    let after_glitch = update_adc(&mut rtc, all(4112), CHG_OFF, false);
    assert_eq!(after_glitch.percentage, 100);

    // 5. Corrupt RTC on warm boot falls back cleanly to fresh median sample and heals RTC.
    rtc[3] ^= 1;
    let healed = update_adc(&mut rtc, all(4120), CHG_OFF, false);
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
        let r = update_adc(&mut rtc, all(4147), glitch_count, false);
        assert_eq!(
            r.percentage, 90,
            "STAT glitch ({glitch_count}/7) defeated hysteresis inside deadband"
        );
        assert!(!r.charging, "STAT glitch ({glitch_count}/7) flipped charging");
    }
    // Genuine plug-in (7/7 HIGH) and unplug (0/7 HIGH) re-anchor immediately.
    let plugged = update_adc(&mut rtc, all(4147), CHG_ON, false);
    assert_eq!((plugged.percentage, plugged.charging), (100, true));
    let unplugged = update_adc(&mut rtc, all(4113), CHG_OFF, false);
    assert_eq!((unplugged.percentage, unplugged.charging), (90, false));

    // Qualified unplug during a 0 mV ADC failure must persist across a subsequent 1/7 STAT glitch
    // AND re-anchor the next valid voltage cleanly (charging=true -> false).
    rtc = encode_rtc(est(10, 3680, true)).unwrap();
    let unplug_fault = update_adc(&mut rtc, all(0), CHG_OFF, false);
    assert!(!unplug_fault.percentage_known && !unplug_fault.charging);
    let after_unplug = update_adc(&mut rtc, all(3680), 1, false);
    assert!(
        !after_unplug.charging,
        "failed ADC burst undid qualified unplug after 1/7 STAT glitch"
    );
    assert_eq!(after_unplug.percentage, 10);

    // Same unplug-during-0mV re-anchors 100% -> 90% on 4115 mV (within deadband of old 100%).
    rtc = encode_rtc(est(100, 4180, true)).unwrap();
    let _ = update_adc(&mut rtc, all(0), CHG_OFF, false);
    let reanchored_unplug = update_adc(&mut rtc, all(4115), CHG_OFF, false);
    assert_eq!((reanchored_unplug.percentage, reanchored_unplug.charging), (90, false));

    // Reverse direction: qualified plug-in during a 0 mV ADC failure persists across a 6/7 STAT
    // glitch AND re-anchors 90% -> 100% on 4147 mV.
    rtc = encode_rtc(est(90, 4115, false)).unwrap();
    let plug_fault = update_adc(&mut rtc, all(0), CHG_ON, false);
    assert!(!plug_fault.percentage_known && plug_fault.charging);
    let after_plug = update_adc(&mut rtc, all(4147), CHG_ON - 1, false);
    assert!(
        after_plug.charging,
        "failed ADC burst undid qualified plug-in after 6/7 STAT glitch"
    );
    assert_eq!(after_plug.percentage, 100);
}

fn test_gauge_decode() {
    // RRT_ALERT and CONFIG bytes do not matter.
    let mut r = regs(0x5700, 3950, 0x00);
    assert_eq!(decode_gauge(r), Some(GaugeSample { millivolts: 3950, soc_q8: 0x5700 }));
    r[4..7].copy_from_slice(&[0xff, 0xff, 0xff]);
    assert!(decode_gauge(r).is_some());
    // Sleep is both MODE sleep bits, whatever the low bits; one bit alone is awake.
    assert!(decode_gauge(regs(0x5700, 3950, 0x40)).is_some());
    assert_eq!(decode_gauge(regs(0x5700, 3950, 0xff)), None, "gauge decode differs from stock at MODE 0xff");
    assert_eq!(decode_gauge(regs(0xffff, 4200, 0)), None, "gauge decode differs from stock at SoC 0xffff");
    // An empty battery is a known 1%, not unknown.
    let empty = decode_gauge(regs(0, 3300, 0));
    assert_eq!(empty, Some(GaugeSample { millivolts: 3300, soc_q8: 0 }), "zero state of charge rejected");
    assert_eq!(step(None, Sample::Gauge(empty.unwrap()), false).percentage, 1);

    // Every 14-bit VCELL, with and without the two non-voltage bits, against
    // stock's formula and limits, for state of charge and MODE on both sides
    // of their limits.
    for vcell in 0..0x4000u16 {
        let millivolts = ((u32::from(vcell) * 305 + 500) / 1000) as u16;
        for (high, soc, mode) in [0u8, 0xc0].into_iter().flat_map(|high| {
            [0u16, 0x6400, 0x6401].into_iter().flat_map(move |soc| [0u8, 0x80, 0xc0].map(|mode| (high, soc, mode)))
        }) {
            let [soc_hi, soc_lo] = soc.to_be_bytes();
            let r = [high | (vcell >> 8) as u8, vcell as u8, soc_hi, soc_lo, 0, 0, 0, mode];
            let valid = (2500..=4500).contains(&millivolts) && soc <= 0x6400 && mode != 0xc0;
            let want = valid.then_some(GaugeSample { millivolts, soc_q8: soc });
            assert_eq!(decode_gauge(r), want, "gauge decode differs from stock at VCELL {vcell:#06x}, {r:02x?}");
        }
    }

    // Every raw state of charge against stock: rounded half up, plus one, capped at 100.
    for soc in 0..=u16::MAX {
        let want = ((u32::from(soc) + 0x80) / 256 + 1).min(100) as u16;
        assert_eq!(gauge_percent(soc), want, "gauge rounding differs from stock at {soc:#06x}");
    }
    assert_eq!((gauge_percent(0x567f), gauge_percent(0x5680)), (87, 88));
    for percent in 2..=100 {
        assert_eq!(gauge_percent(soc_floor(percent)), percent);
        assert_eq!(gauge_percent(soc_floor(percent) - 1), percent - 1);
    }
}

fn test_gauge_deadband_and_low_battery() {
    let floor_88 = soc_floor(88);
    let at_88 = Some(gauge_est(88, false));
    assert_eq!(
        step(at_88, gauge(floor_88 - DEADBAND_Q8), false).percentage,
        88,
        "gauge deadband failed to hold 88% inside deadband"
    );
    assert_eq!(step(at_88, gauge(floor_88 - DEADBAND_Q8 - 1), false).percentage, 87);
    let at_87 = Some(gauge_est(87, false));
    assert_eq!(step(at_87, gauge(floor_88 + DEADBAND_Q8 - 1), false).percentage, 87);
    assert_eq!(step(at_87, gauge(floor_88 + DEADBAND_Q8), false).percentage, 88);

    // Every settled level against every state of charge: the result is the
    // settled level clamped to the deadband bracket, monotonic in SoC, and a
    // drop at or below 20% is never delayed, charging or not.
    for (prev, charging) in (0..=100u16).flat_map(|prev| [(prev, false), (prev, true)]) {
        let settled = Some(gauge_est(prev, charging));
        let mut last = 0u16;
        for soc in 0..=0x6400u16 {
            let raw = gauge_percent(soc);
            let got = step(settled, gauge(soc), charging).percentage;
            assert!(got >= last, "non-monotonic gauge step at prev={prev} soc={soc} charging={charging}");
            last = got;
            let lower = gauge_percent(soc.saturating_sub(DEADBAND_Q8));
            let upper = gauge_percent(soc.saturating_add(DEADBAND_Q8));
            assert!(lower <= got && got <= upper, "gauge step outside deadband at prev={prev} soc={soc} charging={charging}");
            if raw <= PROMPT_DROP_PERCENT && raw < prev {
                assert_eq!(got, raw, "low-battery drop delayed at prev={prev} soc={soc} charging={charging}");
            } else if (lower..=upper).contains(&prev) {
                assert_eq!(got, prev, "gauge chatter at prev={prev} soc={soc} charging={charging}");
            }
        }
    }

    // Operational gate boundaries: Add Books start (>= 15%), cutoff (<= 10%),
    // reader background work (>= 20%). Each drop lands at once.
    for (settled, shown) in [(16, 15), (15, 14), (11, 10), (21, 20), (20, 19)] {
        let soc = soc_floor(shown + 1) - 1;
        assert_eq!(gauge_percent(soc), shown);
        assert_eq!(
            step(Some(gauge_est(settled, false)), gauge(soc), false).percentage,
            shown,
            "low-battery drop {settled}% -> {shown}% delayed"
        );
        assert_eq!(step(None, gauge(soc), false).percentage, shown);
    }
    // Rises stay conservative, charging or not: a settled 14%/19%/10% holds
    // inside the deadband.
    for settled in [10, 14, 19] {
        let soc = soc_floor(settled + 1) + DEADBAND_Q8 - 1;
        for charging in [false, true] {
            assert_eq!(step(Some(gauge_est(settled, charging)), gauge(soc), charging).percentage, settled);
        }
    }

    // A charging change, a pending re-anchor, or the other source re-anchor at once.
    let inside = gauge(floor_88 - DEADBAND_Q8);
    assert_eq!(step(Some(gauge_est(88, false)), inside, true).percentage, 87);
    let mut pending = gauge_est(88, false);
    pending.reanchor = true;
    assert_eq!(step(Some(pending), inside, false).percentage, 87);
    assert_eq!(step(Some(est(90, 4100, false)), inside, false).percentage, 87, "step crossed sources");
    assert_eq!(step(Some(gauge_est(90, false)), Sample::Adc(4113), false).percentage, 90);
    assert_eq!(step(Some(gauge_est(100, false)), Sample::Adc(4113), false).percentage, 90);
    let settled = step(None, inside, false);
    assert_eq!((settled.source, settled.millivolts), (Source::Gauge, 3900));
}

fn test_gauge_rtc_and_v1_migration() {
    for percentage in 1..=100u16 {
        for charging in [false, true] {
            let sample = gauge_est(percentage, charging);
            let words = encode_rtc(sample).expect("gauge percent must encode");
            assert_eq!(words[2] >> 26 & 1, 1, "gauge source bit missing");
            assert_eq!(decode_rtc(&words), Some(sample));
        }
    }
    assert_eq!(encode_rtc(gauge_est(101, false)), None);
    assert_eq!(encode_rtc(gauge_est(0, false)), None, "gauge 0% encoded");
    assert_eq!(encode_rtc(est(87, 3900, false)), None, "ADC estimate off a notch encoded");
    // A forged gauge-flagged record must still hold a valid percentage.
    let gauge_bit = 1u32 << 26;
    assert!(decode_rtc(&forge_rtc(RTC_MAGIC, RTC_VERSION, 3900 | (87 << 16) | gauge_bit)).is_some());
    assert_eq!(decode_rtc(&forge_rtc(RTC_MAGIC, RTC_VERSION, 3900 | (87 << 16))), None);
    assert_eq!(decode_rtc(&forge_rtc(RTC_MAGIC, RTC_VERSION, 3900 | (101 << 16) | gauge_bit)), None);
    // ...and a level decode_gauge could have produced: 1..=100% at 2500..=4500 mV.
    for (millivolts, percentage, known) in [(2499, 88, false), (2500, 88, true), (4500, 88, true), (4501, 88, false), (3900, 0, false)] {
        let forged = forge_rtc(RTC_MAGIC, RTC_VERSION, millivolts | (percentage << 16) | gauge_bit);
        assert_eq!(decode_rtc(&forged).is_some(), known, "forged gauge record at {millivolts} mV, {percentage}% decoded");
    }

    // v0.15.1's NBAT v1 slot (same layout, ADC only) is discarded on the
    // first read after an OTA or soft restart, for either source.
    let v1_full = forge_rtc(RTC_MAGIC, 1, 4135 | (100 << 16));
    let mut rtc = v1_full;
    let adc = update_adc(&mut rtc, all(4113), CHG_OFF, false);
    assert_eq!(adc.percentage, 90, "NBAT v1 slot seeded a v2 estimate");
    assert_eq!(rtc[1], RTC_VERSION);
    rtc = v1_full;
    let gauged = update_gauge(&mut rtc, GaugeRead::Registers(regs(0x5700, 3950, 0)), CHG_OFF, false);
    assert_eq!((gauged.percentage, gauged.millivolts), (88, 3950));
    assert_eq!(decode_rtc(&rtc).map(|e| e.source), Some(Source::Gauge));
    // A v1 slot cannot carry a STAT transition through a failed read either.
    rtc = forge_rtc(RTC_MAGIC, 1, 4135 | (100 << 16) | (1 << 24));
    let failed = update_gauge(&mut rtc, GaugeRead::Failed, CHG_OFF, false);
    assert!(!failed.percentage_known);
    assert_eq!(rtc[1], 1, "failed read rewrote a v1 slot");
}

fn test_update_gauge_lifecycle() {
    let reading = |soc| GaugeRead::Registers(regs(soc, 3950, 0));
    let floor_88 = soc_floor(88);

    // Cold boot seeds the gauge's own percentage and millivolts.
    let mut rtc = encode_rtc(gauge_est(40, false)).unwrap();
    let r = update_gauge(&mut rtc, reading(floor_88), CHG_OFF, true);
    assert_eq!((r.percentage, r.millivolts), (88, 3950), "cold boot kept stale gauge estimate");
    assert!(r.percentage_known && r.millivolts_known && r.charging_known && !r.charging);

    // Warm reads keep the deadband.
    let held = update_gauge(&mut rtc, reading(floor_88 - DEADBAND_Q8), CHG_OFF, false);
    assert_eq!(held.percentage, 88, "retained gauge anchor did not hold inside deadband");

    // Transient failure, rejected sample or sleeping gauge: unknown, never a
    // fallback. The slot keeps its level and charging state but awaits a
    // re-anchor, so a deferred read cannot republish it.
    for failed in [GaugeRead::Failed, GaugeRead::Registers(regs(0x5700, 3950, 0xc0)),
                   GaugeRead::Registers(regs(0x6401, 3950, 0)), GaugeRead::Registers([0; GAUGE_REGISTERS])] {
        let settled = update_gauge(&mut rtc, reading(floor_88), CHG_OFF, false);
        assert_eq!(settled.percentage, 88);
        let r = update_gauge(&mut rtc, failed, CHG_OFF, false);
        assert!(!r.percentage_known && !r.millivolts_known, "failed gauge read published a level: {failed:?}");
        assert!(r.charging_known && !r.charging);
        assert_eq!((r.percentage, r.millivolts), (0, 0));
        assert_eq!(
            decode_rtc(&rtc),
            Some(SettledEstimate { millivolts: 3950, reanchor: true, ..gauge_est(88, false) }),
            "failed gauge read did not leave the level awaiting re-anchor"
        );
        let deferred = update_gauge(&mut rtc, GaugeRead::Deferred, CHG_OFF, false);
        assert!(!deferred.percentage_known, "deferred read republished a level after a failed read: {failed:?}");
    }
    // The next sample re-anchors to the gauge's own percentage.
    assert_eq!(update_gauge(&mut rtc, reading(floor_88 - DEADBAND_Q8), CHG_OFF, false).percentage, 87);
    assert_eq!(update_gauge(&mut rtc, reading(floor_88 + DEADBAND_Q8 - 1), CHG_OFF, false).percentage, 87);

    // A unanimous plug-in during a failed read persists across a later STAT
    // glitch and re-anchors the next sample inside the old deadband.
    let plug = update_gauge(&mut rtc, GaugeRead::Failed, CHG_ON, false);
    assert!(!plug.percentage_known && plug.charging);
    let after = update_gauge(&mut rtc, reading(floor_88 + DEADBAND_Q8 - 1), 3, false);
    assert!(after.charging, "failed gauge read undid qualified plug-in");
    assert_eq!(after.percentage, 88, "pending re-anchor kept the old deadband");

    // Deferred (touch lease): the settled level stands unchanged...
    let saved = rtc;
    let deferred = update_gauge(&mut rtc, GaugeRead::Deferred, CHG_ON, false);
    assert_eq!(deferred, newt_core::a4_battery::BatteryReading {
        percentage: 88, millivolts: 3950, percentage_known: true, millivolts_known: true,
        charging_known: true, charging: true,
    }, "deferred read lost the settled level");
    assert_eq!(rtc, saved, "deferred read rewrote the slot");
    // ...but not across an unplug, which is kept for the next sample.
    let unplugged = update_gauge(&mut rtc, GaugeRead::Deferred, CHG_OFF, false);
    assert!(!unplugged.percentage_known && !unplugged.charging, "deferred read kept a level across unplug");
    assert!(decode_rtc(&rtc).is_some_and(|e| e.reanchor && !e.charging));
    let pending = update_gauge(&mut rtc, GaugeRead::Deferred, CHG_OFF, false);
    assert!(!pending.percentage_known, "deferred read published a level awaiting re-anchor");
    // Nothing settled yet (cold boot): unknown.
    let mut empty = [0; RTC_WORDS];
    let cold = update_gauge(&mut empty, GaugeRead::Deferred, 5, true);
    assert!(!cold.percentage_known && cold.charging);
    assert_eq!(empty, [0; RTC_WORDS]);

    // Each source ignores the other's slot.
    rtc = encode_rtc(est(90, 4100, false)).unwrap();
    let saved = rtc;
    let foreign = update_gauge(&mut rtc, GaugeRead::Failed, CHG_ON, false);
    assert!(foreign.charging && rtc == saved, "gauge read took over an ADC slot without a sample");
    assert_eq!(update_gauge(&mut rtc, reading(floor_88 - DEADBAND_Q8), CHG_OFF, false).percentage, 87);
    let adc = update_adc(&mut rtc, all(4113), CHG_OFF, false);
    assert_eq!(adc.percentage, 90, "ADC read used a gauge slot");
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
    // Gauge bridge: registers are required, status must be known, and only a
    // read status reads them.
    let registers = regs(soc_floor(88), 3950, 0);
    let mut rtc = [0u32; RTC_WORDS];
    let mut out = hardware::RawBattery::default();
    assert_eq!(
        unsafe { ffi::nb_a4_battery_gauge(core::ptr::null(), 0, CHG_OFF, 1, rtc.as_mut_ptr(), &mut out) },
        1
    );
    for status in [4u8, 255] {
        let mut untouched = hardware::RawBattery { percentage: 7, ..Default::default() };
        assert_eq!(
            unsafe { ffi::nb_a4_battery_gauge(registers.as_ptr(), status, CHG_OFF, 1, rtc.as_mut_ptr(), &mut untouched) },
            1
        );
        assert_eq!(untouched.percentage, 7);
        assert_eq!(rtc, [0; RTC_WORDS]);
    }
    assert_eq!(
        unsafe { ffi::nb_a4_battery_gauge(registers.as_ptr(), 0, CHG_OFF, 1, unaligned_rtc, &mut out) },
        1
    );
    assert_eq!(
        unsafe { ffi::nb_a4_battery_gauge(registers.as_ptr(), 0, CHG_OFF, 1, rtc.as_mut_ptr(), unaligned_out) },
        1
    );
    assert_eq!(
        unsafe { ffi::nb_a4_battery_gauge(registers.as_ptr(), 0, CHG_ON, 1, rtc.as_mut_ptr(), &mut out) },
        0
    );
    assert_eq!((out.percentage, out.millivolts), (88, 3950));
    assert_eq!((out.percentage_known, out.millivolts_known, out.charging_known, out.charging), (1, 1, 1, 1));
    assert_eq!(
        unsafe { ffi::nb_a4_battery_gauge(registers.as_ptr(), 2, CHG_ON, 0, rtc.as_mut_ptr(), &mut out) },
        0
    );
    assert_eq!((out.percentage, out.percentage_known), (88, 1), "deferred bridge read lost the level");
    assert_eq!(
        unsafe { ffi::nb_a4_battery_gauge(registers.as_ptr(), 1, CHG_ON, 0, rtc.as_mut_ptr(), &mut out) },
        0
    );
    assert_eq!((out.percentage, out.millivolts, out.percentage_known, out.millivolts_known), (0, 0, 0, 0));
    assert_eq!((out.charging_known, out.charging), (1, 1));
    assert_eq!(
        unsafe { ffi::nb_a4_battery_gauge(registers.as_ptr(), 3, CHG_OFF, 0, rtc.as_mut_ptr(), &mut out) },
        0
    );
    assert_eq!((out.percentage_known, out.charging_known, out.charging), (0, 1, 0), "unidentified bridge status");
}

// A probe fault is a failed read of whichever source the slot holds.
fn test_unidentified_gauge() {
    // An ADC unit's unanimous unplug during a probe fault reaches the next
    // boot that finds no gauge: 3709 mV re-anchors to 10% instead of holding 20%.
    let mut rtc = encode_rtc(est(20, 3730, true)).unwrap();
    let r = update_gauge(&mut rtc, GaugeRead::Unidentified, CHG_OFF, false);
    assert!(!r.percentage_known && !r.millivolts_known && r.charging_known && !r.charging);
    assert_eq!(
        decode_rtc(&rtc),
        Some(SettledEstimate { reanchor: true, ..est(20, 3730, false) }),
        "probe fault lost a qualified unplug on an ADC slot"
    );
    let next = update_adc(&mut rtc, all(3709), 1, false);
    assert_eq!((next.percentage, next.charging), (10, false), "unplug across a probe fault did not re-anchor");

    // Without a STAT change an ADC slot keeps its anchor, as for an ADC failure.
    rtc = encode_rtc(est(20, 3730, false)).unwrap();
    let saved = rtc;
    let _ = update_gauge(&mut rtc, GaugeRead::Unidentified, CHG_OFF, false);
    assert_eq!(rtc, saved, "probe fault rewrote an unchanged ADC slot");

    // A gauge slot awaits re-anchor, as for a failed gauge read.
    rtc = encode_rtc(gauge_est(88, false)).unwrap();
    let _ = update_gauge(&mut rtc, GaugeRead::Unidentified, CHG_OFF, false);
    assert!(decode_rtc(&rtc).is_some_and(|e| e.reanchor && e.source == Source::Gauge));

    // Cold boot discards either slot.
    let cold = update_gauge(&mut rtc, GaugeRead::Unidentified, CHG_ON, true);
    assert!(!cold.percentage_known && cold.charging);
    assert_eq!(rtc, [0; RTC_WORDS]);
}

fn main() {
    test_raw_boundaries();
    test_median_filter();
    test_rtc_codec_and_forged_corruption();
    test_hysteresis_all_notches_and_monotonicity();
    test_low_battery_operational_gates();
    test_update_lifecycle();
    test_stat_qualification_and_zero_mv_transitions();
    test_gauge_decode();
    test_gauge_deadband_and_low_battery();
    test_gauge_rtc_and_v1_migration();
    test_update_gauge_lifecycle();
    test_unidentified_gauge();
    test_ffi_bridge();
    println!("PASS A4 battery core estimator, STAT qualification, hysteresis, CW2015 decode and deadband, RTC codec and v1 migration, corruption and FFI tests");
}
