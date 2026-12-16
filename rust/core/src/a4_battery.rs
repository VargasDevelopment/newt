// SPDX-License-Identifier: MIT
//! Allocation-free A4 ADC battery estimator with median filtering, STAT
//! burst qualification, notch hysteresis, and validated RTC retention across
//! screens and soft restarts.
//!
//! Policy note: every A4 screen and operational gate (status bar, Add Books
//! admission at 15% / cutoff at 10%, and reader background work at 20%) reads
//! this single stabilized percentage so UI and gates never contradict each
//! other. At the 10%/20% boundary (`3710 mV`), a settled 20% holds down to
//! `3685 mV` (above the nominal `3680 mV` 10% Li-ion anchor) and drops to 10%
//! at `3684 mV`.

use crate::wire::{fnv1a, put32};

/// Odd number of ADC + STAT samples per battery read; rejects up to three ADC outliers.
pub const SAMPLE_COUNT: usize = 7;

/// Retained RTC slot size in 32-bit words (16 bytes total).
pub const RTC_WORDS: usize = 4;

/// Voltage margin required to cross any 10% notch boundary in either direction.
pub const HYSTERESIS_MV: u16 = 25;

/// FreeInk `BatteryMonitor.cpp` 1S Li-ion 10%-notch boundaries in millivolts.
pub const BOUNDARIES_MV: [u16; 10] = [
    3565, 3710, 3755, 3780, 3805, 3845, 3895, 3950, 4020, 4130,
];

pub const RTC_MAGIC: u32 = u32::from_le_bytes(*b"NBAT");
pub const RTC_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SettledEstimate {
    pub percentage: u16,
    pub millivolts: u16,
    pub charging: bool,
    /// Set when a unanimous STAT transition occurred during a `0 mV` ADC failure
    /// so the next valid voltage re-anchors cleanly without losing the new charge state.
    pub reanchor: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BatteryReading {
    pub percentage: u16,
    pub millivolts: u16,
    pub percentage_known: bool,
    pub millivolts_known: bool,
    pub charging_known: bool,
    pub charging: bool,
}

/// Exact median of `SAMPLE_COUNT` millivolt samples, rejecting isolated spikes or dips.
pub fn median_mv(mut samples: [u16; SAMPLE_COUNT]) -> u16 {
    let mut i = 1;
    while i < SAMPLE_COUNT {
        let value = samples[i];
        let mut j = i;
        while j > 0 && samples[j - 1] > value {
            samples[j] = samples[j - 1];
            j -= 1;
        }
        samples[j] = value;
        i += 1;
    }
    samples[SAMPLE_COUNT / 2]
}

/// Qualify the charger STAT pin across the `SAMPLE_COUNT` burst.
///
/// Only a unanimous burst (`0` or `SAMPLE_COUNT` HIGH readings) is accepted as
/// a power-state transition when a prior settled estimate exists; mixed bursts
/// keep `previous.charging` so a transient STAT glitch cannot reset hysteresis.
/// Without a prior estimate (cold boot), majority vote determines `charging`.
pub fn qualify_charging(previous: Option<SettledEstimate>, charging_high_count: u8) -> bool {
    let clamped = usize::from(charging_high_count).min(SAMPLE_COUNT);
    if clamped == SAMPLE_COUNT {
        true
    } else if clamped == 0 {
        false
    } else if let Some(prev) = previous {
        prev.charging
    } else {
        clamped > SAMPLE_COUNT / 2
    }
}

/// Raw 10%-step percentage from a millivolt value, without hysteresis.
pub fn raw_percent(millivolts: u16) -> u16 {
    let mut percent = 0u16;
    for &boundary in &BOUNDARIES_MV {
        if millivolts < boundary {
            break;
        }
        percent += 10;
    }
    percent
}

fn valid_notch(percentage: u16) -> bool {
    percentage <= 100 && percentage.is_multiple_of(10)
}

fn rtc_checksum(words: [u32; 3]) -> u32 {
    let mut bytes = [0u8; 12];
    put32(&mut bytes, 0, words[0]);
    put32(&mut bytes, 4, words[1]);
    put32(&mut bytes, 8, words[2]);
    fnv1a(&bytes)
}

/// Encode a valid settled estimate into four RTC words (magic, version, payload, FNV-1a).
pub fn encode_rtc(estimate: SettledEstimate) -> Option<[u32; RTC_WORDS]> {
    if estimate.millivolts == 0 || !valid_notch(estimate.percentage) {
        return None;
    }
    let packed = u32::from(estimate.millivolts)
        | (u32::from(estimate.percentage as u8) << 16)
        | (u32::from(u8::from(estimate.charging)) << 24)
        | (u32::from(u8::from(estimate.reanchor)) << 25);
    let header = [RTC_MAGIC, RTC_VERSION, packed];
    Some([header[0], header[1], header[2], rtc_checksum(header)])
}

/// Decode and verify four retained RTC words; returns `None` on any corruption.
pub fn decode_rtc(words: &[u32; RTC_WORDS]) -> Option<SettledEstimate> {
    if words[0] != RTC_MAGIC || words[1] != RTC_VERSION {
        return None;
    }
    if (words[2] >> 26) != 0 {
        return None;
    }
    if words[3] != rtc_checksum([words[0], words[1], words[2]]) {
        return None;
    }
    let millivolts = (words[2] & 0xffff) as u16;
    let percentage = ((words[2] >> 16) & 0xff) as u16;
    let charging = ((words[2] >> 24) & 1) != 0;
    let reanchor = ((words[2] >> 25) & 1) != 0;
    if millivolts == 0 || !valid_notch(percentage) {
        return None;
    }
    Some(SettledEstimate {
        percentage,
        millivolts,
        charging,
        reanchor,
    })
}

/// Advance the settled estimate from one median millivolt reading and qualified charge state.
///
/// Within the same charging state (and without a pending re-anchor), stepping up
/// or down across any notch boundary requires clearing the boundary by
/// `HYSTERESIS_MV`. Changing `charging` (or completing a deferred re-anchor after
/// a `0 mV` transition) re-anchors immediately to the fresh notch.
pub fn step(previous: Option<SettledEstimate>, millivolts: u16, charging: bool) -> SettledEstimate {
    let raw = raw_percent(millivolts);
    let percentage = match previous {
        Some(prev) if !prev.reanchor && prev.charging == charging && valid_notch(prev.percentage) => {
            if raw > prev.percentage {
                let biased = raw_percent(millivolts.saturating_sub(HYSTERESIS_MV));
                if biased > prev.percentage {
                    biased
                } else {
                    prev.percentage
                }
            } else if raw < prev.percentage {
                let biased = raw_percent(millivolts.saturating_add(HYSTERESIS_MV));
                if biased < prev.percentage {
                    biased
                } else {
                    prev.percentage
                }
            } else {
                prev.percentage
            }
        }
        _ => raw,
    };
    SettledEstimate {
        percentage,
        millivolts,
        charging,
        reanchor: false,
    }
}

/// Process one A4 battery read against the retained RTC slot.
///
/// When `discard_retained` is true (first read after cold power-on, brownout, or
/// abnormal reset), the RTC slot is cleared before seeding so stale pre-boot
/// bytes never survive even if the first ADC sample fails.
pub fn update(
    rtc_words: &mut [u32; RTC_WORDS],
    samples_mv: [u16; SAMPLE_COUNT],
    charging_high_count: u8,
    discard_retained: bool,
) -> BatteryReading {
    if discard_retained {
        *rtc_words = [0; RTC_WORDS];
    }
    let previous = if discard_retained {
        None
    } else {
        decode_rtc(rtc_words)
    };
    let charging = qualify_charging(previous, charging_high_count);
    let millivolts = median_mv(samples_mv);
    if millivolts == 0 {
        // Preserve a unanimous plug/unplug transition even across a 0 mV ADC fault
        // so a subsequent glitchy STAT read cannot resurrect the old charging state.
        if let Some(prev) = previous
            && charging != prev.charging
            && let Some(encoded) = encode_rtc(SettledEstimate {
                percentage: prev.percentage,
                millivolts: prev.millivolts,
                charging,
                reanchor: true,
            })
        {
            *rtc_words = encoded;
        }
        return BatteryReading {
            percentage: 0,
            millivolts: 0,
            percentage_known: false,
            millivolts_known: false,
            charging_known: true,
            charging,
        };
    }
    let settled = step(previous, millivolts, charging);
    if let Some(encoded) = encode_rtc(settled) {
        *rtc_words = encoded;
    }
    BatteryReading {
        percentage: settled.percentage,
        millivolts: settled.millivolts,
        percentage_known: true,
        millivolts_known: true,
        charging_known: true,
        charging: settled.charging,
    }
}
