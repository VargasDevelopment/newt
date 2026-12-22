// SPDX-License-Identifier: MIT
//! Allocation-free A4 battery estimator for both battery sources, with STAT
//! burst qualification, hysteresis, and validated RTC retention across screens
//! and soft restarts.
//!
//! The boot probe fixes each unit's source. Gauge-less units read the GPIO10
//! ADC divider and report honest 10% notches (median filter, 25 mV
//! hysteresis). Units with a CW2015 fuel gauge report its state of charge as
//! stock's integer percent, with a 0.25% deadband against 1% chatter.
//!
//! Policy note: every A4 screen and operational gate (status bar, Add Books
//! admission at 15% / cutoff at 10%, and reader background work at 20%) reads
//! this single stabilized percentage so UI and gates never contradict each
//! other. ADC: at the 10%/20% boundary (`3710 mV`), a settled 20% holds down
//! to `3685 mV` (above the nominal `3680 mV` 10% Li-ion anchor) and drops to
//! 10% at `3684 mV`. Gauge: at or below 20% a drop is reported at once, so
//! the deadband never holds a gate open.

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

/// CW2015 `VCELL..CONFIG` (`0x02..=0x08`) followed by `MODE` (`0x0A`).
pub const GAUGE_REGISTERS: usize = 8;

/// State-of-charge margin, in the gauge's 1/256 % units, required to cross
/// any 1% boundary within one charging state (0.25%).
pub const GAUGE_DEADBAND_Q8: u16 = 64;

/// At or below this gauge percentage a drop is reported without the deadband,
/// so the reader-background (20%), Add Books start (15%) and cutoff (10%)
/// gates never see a level the gauge has already left.
pub const GAUGE_PROMPT_DROP_PERCENT: u16 = 20;

const GAUGE_MODE_SLEEP: u8 = 0xc0;
const GAUGE_MIN_MV: u32 = 2500;
const GAUGE_MAX_MV: u32 = 4500;
const GAUGE_MAX_SOC_Q8: u16 = 0x6400;

pub const RTC_MAGIC: u32 = u32::from_le_bytes(*b"NBAT");
/// Version 2 adds the source bit; a version 1 (ADC-only) slot is discarded.
pub const RTC_VERSION: u32 = 2;

const RTC_GAUGE_BIT: u32 = 26;

/// Where a unit's battery level comes from, fixed by its boot probe.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// The GPIO10 ADC divider: 10% notches.
    Adc,
    /// The CW2015 fuel gauge: 1% steps.
    Gauge,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SettledEstimate {
    pub percentage: u16,
    pub millivolts: u16,
    pub charging: bool,
    /// Set when the level became unknown after a unanimous STAT transition or
    /// a failed gauge read, so the next valid sample re-anchors instead of
    /// holding, and the new charge state is kept meanwhile.
    pub reanchor: bool,
    pub source: Source,
}

/// A validated CW2015 sample.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GaugeSample {
    pub millivolts: u16,
    /// State of charge in 1/256 %, at most `0x6400` (100.00%).
    pub soc_q8: u16,
}

/// One valid sample from a unit's battery source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sample {
    /// A nonzero median ADC millivolt reading.
    Adc(u16),
    Gauge(GaugeSample),
}

/// What one gauge read returned.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GaugeRead {
    /// Both register reads completed.
    Registers([u8; GAUGE_REGISTERS]),
    /// A transfer failed.
    Failed,
    /// The bus is leased to the touch upload; keep the settled level.
    Deferred,
    /// The boot probe could not tell whether a gauge is fitted, so the
    /// level is unknown whichever source the retained slot came from.
    Unidentified,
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

impl Sample {
    fn source(self) -> Source {
        match self {
            Sample::Adc(_) => Source::Adc,
            Sample::Gauge(_) => Source::Gauge,
        }
    }

    fn millivolts(self) -> u16 {
        match self {
            Sample::Adc(millivolts) => millivolts,
            Sample::Gauge(gauge) => gauge.millivolts,
        }
    }

    /// The sample's own percentage, bracketed by the percentages a reading one
    /// margin lower and one margin higher would give; at or below 20% the
    /// gauge's upper edge is its own percentage, so drops land at once. A
    /// settled level inside that bracket holds; outside it moves to the
    /// nearest edge.
    fn bracket(self) -> (u16, u16, u16) {
        match self {
            Sample::Adc(mv) => (
                raw_percent(mv.saturating_sub(HYSTERESIS_MV)),
                raw_percent(mv),
                raw_percent(mv.saturating_add(HYSTERESIS_MV)),
            ),
            Sample::Gauge(GaugeSample { soc_q8, .. }) => {
                let raw = gauge_percent(soc_q8);
                let upper = if raw <= GAUGE_PROMPT_DROP_PERCENT {
                    raw
                } else {
                    gauge_percent(soc_q8.saturating_add(GAUGE_DEADBAND_Q8))
                };
                (gauge_percent(soc_q8.saturating_sub(GAUGE_DEADBAND_Q8)), raw, upper)
            }
        }
    }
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

/// Stock's battery-icon percent: the state of charge rounded to an integer
/// plus one, capped at 100.
pub fn gauge_percent(soc_q8: u16) -> u16 {
    let rounded = (u32::from(soc_q8) + 0x80) / 256 + 1;
    rounded.min(100) as u16
}

/// Decode stock's CW2015 read, rejecting it as stock does while the gauge
/// sleeps, outside `2500..=4500 mV`, or above 100.00% state of charge.
pub fn decode_gauge(registers: [u8; GAUGE_REGISTERS]) -> Option<GaugeSample> {
    let mode = registers[GAUGE_REGISTERS - 1];
    if mode & GAUGE_MODE_SLEEP == GAUGE_MODE_SLEEP {
        return None;
    }
    // 14-bit VCELL at 305 uV per count.
    let vcell = (u32::from(registers[0] & 0x3f) << 8) | u32::from(registers[1]);
    let millivolts = (vcell * 305 + 500) / 1000;
    let soc_q8 = u16::from_be_bytes([registers[2], registers[3]]);
    if !(GAUGE_MIN_MV..=GAUGE_MAX_MV).contains(&millivolts) || soc_q8 > GAUGE_MAX_SOC_Q8 {
        return None;
    }
    Some(GaugeSample {
        millivolts: millivolts as u16,
        soc_q8,
    })
}

// Only a level its source can produce: a 10% notch from a nonzero ADC
// median, or a decoded gauge sample's 1..=100% within 2500..=4500 mV.
fn valid_level(source: Source, percentage: u16, millivolts: u16) -> bool {
    match source {
        Source::Adc => millivolts != 0 && percentage <= 100 && percentage.is_multiple_of(10),
        Source::Gauge => {
            (GAUGE_MIN_MV..=GAUGE_MAX_MV).contains(&u32::from(millivolts)) && (1..=100).contains(&percentage)
        }
    }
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
    if !valid_level(estimate.source, estimate.percentage, estimate.millivolts) {
        return None;
    }
    let packed = u32::from(estimate.millivolts)
        | (u32::from(estimate.percentage as u8) << 16)
        | (u32::from(u8::from(estimate.charging)) << 24)
        | (u32::from(u8::from(estimate.reanchor)) << 25)
        | (u32::from(u8::from(estimate.source == Source::Gauge)) << RTC_GAUGE_BIT);
    let header = [RTC_MAGIC, RTC_VERSION, packed];
    Some([header[0], header[1], header[2], rtc_checksum(header)])
}

/// Decode and verify four retained RTC words; returns `None` on any corruption.
pub fn decode_rtc(words: &[u32; RTC_WORDS]) -> Option<SettledEstimate> {
    if words[0] != RTC_MAGIC || words[1] != RTC_VERSION {
        return None;
    }
    if (words[2] >> (RTC_GAUGE_BIT + 1)) != 0 {
        return None;
    }
    if words[3] != rtc_checksum([words[0], words[1], words[2]]) {
        return None;
    }
    let millivolts = (words[2] & 0xffff) as u16;
    let percentage = ((words[2] >> 16) & 0xff) as u16;
    let charging = ((words[2] >> 24) & 1) != 0;
    let reanchor = ((words[2] >> 25) & 1) != 0;
    let source = if (words[2] >> RTC_GAUGE_BIT) & 1 != 0 {
        Source::Gauge
    } else {
        Source::Adc
    };
    if !valid_level(source, percentage, millivolts) {
        return None;
    }
    Some(SettledEstimate {
        percentage,
        millivolts,
        charging,
        reanchor,
        source,
    })
}

/// Advance the settled estimate from one valid sample and qualified charge state.
///
/// Within the same source and charging state (and without a pending
/// re-anchor), a settled level holds until the sample clears its boundary by
/// the source's margin: `HYSTERESIS_MV` for the ADC, `GAUGE_DEADBAND_Q8` for
/// the gauge, which drops at once at or below `GAUGE_PROMPT_DROP_PERCENT`.
/// Anything else re-anchors immediately to the sample's own percentage.
pub fn step(previous: Option<SettledEstimate>, sample: Sample, charging: bool) -> SettledEstimate {
    let (lower, raw, upper) = sample.bracket();
    let percentage = match previous {
        Some(prev)
            if !prev.reanchor
                && prev.charging == charging
                && prev.source == sample.source()
                && valid_level(prev.source, prev.percentage, prev.millivolts) =>
        {
            prev.percentage.max(lower).min(upper)
        }
        _ => raw,
    };
    SettledEstimate {
        percentage,
        millivolts: sample.millivolts(),
        charging,
        reanchor: false,
        source: sample.source(),
    }
}

/// What a read contributes to the settled estimate.
enum Measurement {
    Fresh(Sample),
    /// The level is unknown: report it so, failing closed.
    Unknown,
    /// No fresh sample, but the settled level still stands.
    Held,
}

/// Process one A4 ADC burst against the retained RTC slot. A `0 mV` median is
/// a failed read.
pub fn update_adc(
    rtc_words: &mut [u32; RTC_WORDS],
    samples_mv: [u16; SAMPLE_COUNT],
    charging_high_count: u8,
    discard_retained: bool,
) -> BatteryReading {
    let measurement = match median_mv(samples_mv) {
        0 => Measurement::Unknown,
        millivolts => Measurement::Fresh(Sample::Adc(millivolts)),
    };
    settle(rtc_words, Some(Source::Adc), measurement, charging_high_count, discard_retained)
}

/// Process one CW2015 read against the retained RTC slot. A failed or
/// rejected read is unknown, never an ADC fallback: on gauged units GPIO6
/// powers the card, not the divider. It also leaves the retained level
/// awaiting re-anchor, so only a fresh sample makes it known again.
///
/// An unidentified gauge is a failed read of whichever source the slot
/// holds, so a unanimous STAT transition survives into the next boot that
/// does identify the board.
pub fn update_gauge(
    rtc_words: &mut [u32; RTC_WORDS],
    read: GaugeRead,
    charging_high_count: u8,
    discard_retained: bool,
) -> BatteryReading {
    let (source, measurement) = match read {
        GaugeRead::Registers(registers) => match decode_gauge(registers) {
            Some(gauge) => (Some(Source::Gauge), Measurement::Fresh(Sample::Gauge(gauge))),
            None => (Some(Source::Gauge), Measurement::Unknown),
        },
        GaugeRead::Failed => (Some(Source::Gauge), Measurement::Unknown),
        GaugeRead::Deferred => (Some(Source::Gauge), Measurement::Held),
        GaugeRead::Unidentified => (None, Measurement::Unknown),
    };
    settle(rtc_words, source, measurement, charging_high_count, discard_retained)
}

fn known(estimate: SettledEstimate) -> BatteryReading {
    BatteryReading {
        percentage: estimate.percentage,
        millivolts: estimate.millivolts,
        percentage_known: true,
        millivolts_known: true,
        charging_known: true,
        charging: estimate.charging,
    }
}

/// When `discard_retained` is true (first read after cold power-on, brownout, or
/// abnormal reset), the RTC slot is cleared before seeding so stale pre-boot
/// bytes never survive even if the first sample fails. A slot from another
/// source than `source`, or an older version, is ignored; `None` (an
/// unidentified gauge) takes the slot of either source.
fn settle(
    rtc_words: &mut [u32; RTC_WORDS],
    source: Option<Source>,
    measurement: Measurement,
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
    }
    .filter(|prev| source.is_none_or(|source| prev.source == source));
    let charging = qualify_charging(previous, charging_high_count);
    // Whether an unknown level awaits re-anchor even without a STAT change: a
    // failed gauge read leaves a level the gauge has since failed to confirm,
    // which a deferred read must not republish. ADC reads never defer, so an
    // ADC failure keeps its hysteresis anchor.
    let unconfirmed = match measurement {
        Measurement::Fresh(sample) => {
            let settled = step(previous, sample, charging);
            if let Some(encoded) = encode_rtc(settled) {
                *rtc_words = encoded;
            }
            return known(settled);
        }
        // A settled level stands only for the charging state it was settled in.
        Measurement::Held => match previous {
            Some(prev) if !prev.reanchor && prev.charging == charging => return known(prev),
            _ => false,
        },
        Measurement::Unknown => previous.is_some_and(|prev| prev.source == Source::Gauge),
    };
    // Preserve a unanimous plug/unplug transition even while the level is
    // unknown so a subsequent glitchy STAT read cannot resurrect the old
    // charging state.
    if let Some(prev) = previous
        && (charging != prev.charging || unconfirmed)
        && let Some(encoded) = encode_rtc(SettledEstimate {
            charging,
            reanchor: true,
            ..prev
        })
    {
        *rtc_words = encoded;
    }
    BatteryReading {
        percentage: 0,
        millivolts: 0,
        percentage_known: false,
        millivolts_known: false,
        charging_known: true,
        charging,
    }
}
