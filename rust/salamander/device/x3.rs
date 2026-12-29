// SPDX-License-Identifier: MIT
//! Xteink X3 device facts.
use crate::{
    AddressRange, AppImage, ButtonSet, Display, FooterPolicy, HintPlacement, InputCaps, Insets,
    NetworkIsolation, Screen, WifiMemoryPolicy,
};

pub const WIFI_MEMORY: WifiMemoryPolicy = WifiMemoryPolicy {
    lends_static_ram: true,
    isolation: NetworkIsolation::SeparateBootOnly,
};

/// The Xteink X3 panel. Newt draws it portrait, a quarter turn from native.
pub const POWER_WAKE_CAUSE: u32 = 7;

pub const DISPLAY: Display = Display { native_width: 792, native_height: 528 };

/// Reader-facing name of the device.
pub const DEVICE_NAME: &str = crate::Target::X3.identity().name;

/// The device's name in running copy: "Do not turn off the X3".
pub const DEVICE_SHORT_NAME: &str = crate::Target::X3.identity().short_name;

/// The Xteink X3's logical screen in portrait.
pub const SCREEN: Screen = Screen {
    width: DISPLAY.native_height as u16,
    height: DISPLAY.native_width as u16,
    safe: Insets::ZERO,
    footer: FooterPolicy::ButtonHints,
};

/// Physical controls on the Xteink X3, with the rail aligned to its chin buttons.
pub const INPUT_CAPS: InputCaps = InputCaps {
    buttons: ButtonSet::PREVIOUS
        .union(ButtonSet::NEXT)
        .union(ButtonSet::ACTIVATE)
        .union(ButtonSet::BACK)
        .union(ButtonSet::READ)
        .union(ButtonSet::SLEEP),
    hints: HintPlacement::Rail { centres: [95, 201, 331, 437] },
    touch: None,
    home_key: false,
};

// Orientations are named by the settings contract's ids
// (`newt_core::settings_contract`). Shared code knows only those ids and their
// names; what an orientation means on this device lives here.

/// The orientation a new X3 reads in.
pub const DEFAULT_ORIENTATION: &str = "portrait";

/// What a reader notices when holding the X3 in an orientation, added after
/// the shared description of its pages: "Wide pages, buttons right." Never a
/// choice's name. An orientation not listed has no note.
pub const ORIENTATION_NOTES: &[(&str, &str)] = &[
    ("landscape-ccw", "buttons right"),
    ("landscape-cw", "buttons left"),
];

/// The Xteink X3's ESP32-C3 app image facts: chip ID 5, 8 MiB DROM/IROM
/// flash-mapped windows, and 64 KiB MMU pages.
pub const APP_IMAGE: AppImage = AppImage {
    chip_id: 5,
    mapped_ranges: [
        AddressRange { start: 0x3c00_0000, end: 0x3c80_0000 },
        AddressRange { start: 0x4200_0000, end: 0x4280_0000 },
    ],
    page_bytes: 65_536,
};
