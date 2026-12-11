// SPDX-License-Identifier: MIT
//! The A4's LM3630A behind Core's frontlight port (native/a4_frontlight.cpp).
use super::Board;
use newt_core::frontlight::{Capability, Frontlight, Light};

// SAFETY: the declarations match Salamander's board.h.
unsafe extern "C" {
    fn nb_frontlight_capability() -> u8;
    fn nb_frontlight_apply(enabled: u32, brightness: u8, warmth: u8) -> i32;
}

impl Light for Board<'_> {
    fn capability(&self) -> Capability {
        // SAFETY: select_x3's probe set this byte before any Board existed.
        Capability::from_raw(unsafe { nb_frontlight_capability() })
    }

    fn apply(&mut self, light: Frontlight) -> bool {
        // SAFETY: the exclusive Board loan is the boot task's authority over
        // the enable pin; the shared bus serializes the register writes.
        unsafe { nb_frontlight_apply(light.enabled().into(), light.brightness(), light.warmth()) == 0 }
    }
}
