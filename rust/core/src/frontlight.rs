// SPDX-License-Identifier: MIT
//! The reader's frontlight choice, its A/B NVS record and its live apply.
//!
//! The durable record is the only authority: every boot, cold or from deep
//! sleep, restores it before the light is first driven, and there is no RTC
//! copy. A missing or damaged record is Off at 60% brightness and 40% warmth,
//! the level turning the light on first shows. Off keeps the last nonzero
//! level and warmth so turning the light back on returns to them.
//!
//! Boards without a frontlight never reference this module.
use crate::durable::{
    Backend, Codec, Commit, commit_publish, restore, scalar_decode, scalar_encode, scalar_known,
};

/// What the board's frontlight can show, decided once by its boot probe.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Capability {
    /// No light answered; nothing is ever written.
    None,
    /// One channel; warmth is kept but has no effect.
    BrightnessOnly,
    /// Warm and cool banks; warmth mixes them.
    DualBankWarmth,
}

impl Capability {
    pub const fn from_raw(raw: u8) -> Self {
        match raw {
            1 => Self::BrightnessOnly,
            2 => Self::DualBankWarmth,
            _ => Self::None,
        }
    }
}

/// One frontlight state. Brightness and warmth are percentages, 0..=100.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Frontlight {
    enabled: bool,
    brightness: u8,
    warmth: u8,
}

impl Frontlight {
    /// The product default and the missing/damaged record: Off at 60/40.
    pub const DEFAULT: Self = Self { enabled: false, brightness: 60, warmth: 40 };

    /// Values above 100 are clamped to 100.
    pub const fn new(enabled: bool, brightness: u8, warmth: u8) -> Self {
        Self {
            enabled,
            brightness: if brightness > 100 { 100 } else { brightness },
            warmth: if warmth > 100 { 100 } else { warmth },
        }
    }

    pub const fn enabled(self) -> bool {
        self.enabled
    }

    pub const fn brightness(self) -> u8 {
        self.brightness
    }

    pub const fn warmth(self) -> u8 {
        self.warmth
    }

    /// Whether any bank is driven; otherwise the light is powered down.
    pub const fn lit(self) -> bool {
        self.enabled && self.brightness != 0
    }

    /// The record a choice saves as. Zero brightness is the light off, and the
    /// record keeps `saved`'s nonzero level to return to.
    const fn durable(self, saved: Self) -> Self {
        if self.brightness == 0 {
            Self { enabled: false, brightness: saved.brightness, warmth: self.warmth }
        } else {
            self
        }
    }
}

const MAGIC: u32 = 0x4c54_574e; // "NWTL"
const ENABLED: u32 = 1;

/// `newt_light`: the scalar A/B record. Its value packs enabled (bit 0),
/// brightness (bits 8..16, 1..=100) and warmth (bits 16..24, 0..=100); any
/// other bit or range makes the record damaged.
pub struct FrontlightCodec;

impl FrontlightCodec {
    const fn pack(light: Frontlight) -> Option<u32> {
        if light.brightness == 0 || light.brightness > 100 || light.warmth > 100 {
            return None;
        }
        Some(light.enabled as u32 | (light.brightness as u32) << 8 | (light.warmth as u32) << 16)
    }

    const fn unpack(value: u32) -> Option<Frontlight> {
        let light = Frontlight {
            enabled: value & ENABLED != 0,
            brightness: (value >> 8) as u8,
            warmth: (value >> 16) as u8,
        };
        match Self::pack(light) {
            Some(packed) if packed == value => Some(light),
            _ => None,
        }
    }
}

impl Codec<20> for FrontlightCodec {
    type Value = Frontlight;
    const NAMESPACE: &'static str = "newt_light";
    // A slot this firmware cannot decode never blocks the light: restore
    // falls back past it and the next choice overwrites it, as newt_font does.
    const REPLACE_DAMAGED: bool = true;
    const IGNORE_UNKNOWN: bool = true;

    fn known(bytes: &[u8]) -> bool {
        scalar_known(bytes, MAGIC)
    }

    fn decode(bytes: &[u8]) -> Option<Frontlight> {
        scalar_decode(bytes, MAGIC, u32::MAX).and_then(Self::unpack)
    }

    fn encode(value: Frontlight, sequence: u32, bytes: &mut [u8; 20]) -> bool {
        Self::pack(value).is_some_and(|packed| scalar_encode(bytes, MAGIC, u32::MAX, packed, sequence))
    }
}

/// The board's frontlight driver.
pub trait Light {
    fn capability(&self) -> Capability;
    /// Drive `light` now; false if the hardware refused it. An unlit state
    /// powers every bank down.
    fn apply(&mut self, light: Frontlight) -> bool;
}

/// Live writes while a control moves are at most one per this interval; the
/// latest draft is written when it elapses. The light shares the touch bus.
pub const LIVE_INTERVAL_MS: u32 = 40;

/// The published choice and the live light. Only the boot task owns it.
pub struct Runtime {
    capability: Capability,
    saved: Frontlight,
    /// What the hardware shows; None until a write succeeds.
    shown: Option<Frontlight>,
    pending: Option<Frontlight>,
    last_write_ms: Option<u32>,
}

impl Runtime {
    pub const fn new() -> Self {
        Self {
            capability: Capability::None,
            saved: Frontlight::DEFAULT,
            shown: None,
            pending: None,
            last_write_ms: None,
        }
    }

    pub const fn capability(&self) -> Capability {
        self.capability
    }

    /// The published choice: the restored record or the last verified commit.
    pub const fn saved(&self) -> Frontlight {
        self.saved
    }

    /// Publish the durable choice and drive it. A failed probe writes nothing.
    pub fn restore<B: Backend, L: Light>(&mut self, store: &mut B, light: &mut L) {
        self.capability = light.capability();
        self.saved = restore::<B, FrontlightCodec, 20>(store, Frontlight::DEFAULT);
        self.write(self.saved, None, light);
    }

    /// Show `draft` without saving it, rate-limited to `LIVE_INTERVAL_MS`.
    /// Nothing repaints; `poll` writes a draft held back by the limit.
    pub fn preview<L: Light>(&mut self, draft: Frontlight, now_ms: u32, light: &mut L) {
        if self.shown == Some(draft) {
            self.pending = None;
        } else if self.last_write_ms.is_some_and(|at| now_ms.wrapping_sub(at) < LIVE_INTERVAL_MS) {
            self.pending = Some(draft);
        } else {
            self.write(draft, Some(now_ms), light);
        }
    }

    /// Whether `poll` has a write to make, so an idle loop reads no clock.
    pub fn pending(&self) -> bool {
        self.pending.is_some()
    }

    /// Write a draft held back by the limit, or retry a refused write. The
    /// run loop calls this on every pass that has one `pending`.
    pub fn poll<L: Light>(&mut self, now_ms: u32, light: &mut L) {
        if let Some(draft) = self.pending {
            self.preview(draft, now_ms, light);
        }
    }

    /// Save `choice` and publish it only once it is durably confirmed. An
    /// unconfirmed save keeps the old choice published and shown.
    pub fn commit<B: Backend, L: Light>(&mut self, store: &mut B, choice: Frontlight, light: &mut L) -> Commit {
        let result = commit_publish::<B, FrontlightCodec, 20>(store, choice.durable(self.saved), &mut self.saved);
        self.write(self.saved, None, light);
        result
    }

    /// Drop any draft and show the published choice again.
    pub fn cancel<L: Light>(&mut self, light: &mut L) {
        self.write(self.saved, None, light);
    }

    /// A refused write stays pending, so `poll` retries it instead of
    /// leaving the light on a stale or dark state.
    fn write<L: Light>(&mut self, state: Frontlight, now_ms: Option<u32>, light: &mut L) {
        self.pending = None;
        if self.capability == Capability::None || self.shown == Some(state) {
            return;
        }
        self.shown = light.apply(state).then_some(state);
        if self.shown.is_none() {
            self.pending = Some(state);
        }
        if now_ms.is_some() {
            self.last_write_ms = now_ms;
        }
    }
}

impl Default for Runtime {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests;
