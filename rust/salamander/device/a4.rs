// SPDX-License-Identifier: MIT
//! EEGO A4 device facts.
use crate::{
    AddressRange, AppImage, ButtonSet, Display, FooterPolicy, HintPlacement, InputCaps, Insets,
    NetworkIsolation, Screen, TouchCaps, WifiMemoryPolicy,
};

pub const WIFI_MEMORY: WifiMemoryPolicy = WifiMemoryPolicy {
    lends_static_ram: false,
    isolation: NetworkIsolation::InProcessEligible,
};

pub const DEVICE_NAME: &str = crate::Target::A4.identity().name;
pub const DEVICE_SHORT_NAME: &str = crate::Target::A4.identity().short_name;
pub const POWER_WAKE_CAUSE: u32 = 3;

pub const DISPLAY: Display = Display { native_width: 768, native_height: 552 };

// FreeInk's EEGO_A4 bezel insets in portrait.
pub const SCREEN: Screen = Screen {
    width: DISPLAY.native_height as u16,
    height: DISPLAY.native_width as u16,
    safe: Insets { top: 24, right: 24, bottom: 8, left: 24 },
    footer: FooterPolicy::None,
};

pub const INPUT_CAPS: InputCaps = InputCaps {
    buttons: ButtonSet::PREVIOUS.union(ButtonSet::NEXT).union(ButtonSet::SLEEP),
    hints: HintPlacement::None,
    touch: Some(TouchCaps { contacts: 1, wake: false }),
    home_key: true,
};

pub const DEFAULT_ORIENTATION: &str = "portrait";
pub const ORIENTATION_NOTES: &[(&str, &str)] = &[
    ("landscape-ccw", "home button right"),
    ("landscape-cw", "home button left"),
];

// ESP32-S3 chip ID and mapped windows from ESP-IDF; A4 uses 64 KiB MMU pages.
pub const APP_IMAGE: AppImage = AppImage {
    chip_id: 9,
    mapped_ranges: [
        AddressRange { start: 0x3c00_0000, end: 0x3e00_0000 },
        AddressRange { start: 0x4200_0000, end: 0x4400_0000 },
    ],
    page_bytes: 65_536,
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a4_uses_the_rounded_panel_safe_area_and_touch_first_controls() {
        #[cfg(feature = "a4")]
        assert_eq!((crate::SCREEN, crate::INPUT_CAPS, crate::DEVICE_NAME), (SCREEN, INPUT_CAPS, DEVICE_NAME));
        #[cfg(not(feature = "a4"))]
        assert_eq!((crate::SCREEN, crate::INPUT_CAPS, crate::DEVICE_NAME),
                   (crate::x3::SCREEN, crate::x3::INPUT_CAPS, crate::x3::DEVICE_NAME));
        assert_eq!((SCREEN.width, SCREEN.height), (552, 768));
        assert_eq!(SCREEN.safe, Insets { top: 24, right: 24, bottom: 8, left: 24 });
        assert_eq!(SCREEN.footer, FooterPolicy::None);
        assert!(INPUT_CAPS.touch_first() && INPUT_CAPS.home_key);
        assert_eq!(INPUT_CAPS.touch, Some(TouchCaps { contacts: 1, wake: false }));
        assert_eq!(INPUT_CAPS.buttons, ButtonSet::PREVIOUS.union(ButtonSet::NEXT).union(ButtonSet::SLEEP));
    }
}
