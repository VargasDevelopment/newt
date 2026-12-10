// SPDX-License-Identifier: MIT
//! What the device is, as plain data Newt may read. No natives: shared crates
//! depend on this, never on Salamander's native crates. The X3 is the only
//! device; real interfaces wait for a second one (#292).
#![no_std]
#![forbid(unsafe_code)]

/// An e-ink panel as its controller scans it: `native_height` rows of
/// `native_width` one-bit pixels.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Display {
    pub native_width: usize,
    pub native_height: usize,
}

/// The Xteink X3 panel. Newt draws it portrait, a quarter turn from native.
pub const DISPLAY: Display = Display { native_width: 792, native_height: 528 };

mod input_caps;
mod screen;
pub use input_caps::{ButtonSet, HintPlacement, INPUT_CAPS, InputCaps, TouchCaps};
pub use screen::{FooterPolicy, Insets, LayoutRect, Screen};

/// Reader-facing name of the device.
pub const DEVICE_NAME: &str = "Xteink X3";

/// The device's name in running copy: "Do not turn off the X3".
pub const DEVICE_SHORT_NAME: &str = "X3";

/// The Xteink X3's logical screen in portrait.
pub const SCREEN: Screen = Screen {
    width: DISPLAY.native_height as u16,
    height: DISPLAY.native_width as u16,
    safe: Insets::ZERO,
    footer: FooterPolicy::ButtonHints,
};

/// A touch-first second device for host tests of shared UI. Not a device
/// Newt runs on; nothing outside tests may read it.
#[doc(hidden)]
pub mod a4_fixture {
    use crate::{ButtonSet, FooterPolicy, HintPlacement, InputCaps, Insets, Screen, TouchCaps};

    pub const DEVICE_NAME: &str = "EEGO A4";
    pub const DEVICE_SHORT_NAME: &str = "A4";
    pub const SCREEN: Screen = Screen { width: 552, height: 768, safe: Insets::ZERO, footer: FooterPolicy::None };
    pub const INPUT_CAPS: InputCaps = InputCaps {
        buttons: ButtonSet::PREVIOUS.union(ButtonSet::NEXT).union(ButtonSet::SLEEP),
        hints: HintPlacement::None,
        touch: Some(TouchCaps { contacts: 1, wake: false }),
        home_key: true,
    };
}

const _: () = assert!(
    DISPLAY.native_height <= u16::MAX as usize
        && DISPLAY.native_width <= u16::MAX as usize
        && SCREEN.is_valid()
);

// Orientations are named by the settings contract's ids
// (`newt_core::settings_contract`). Shared code knows only those ids and their
// names; what an orientation means on this device lives here.

/// The orientation a new X3 reads in.
pub const DEFAULT_ORIENTATION: &str = "portrait";

/// What a reader notices when holding the X3 in an orientation, added after
/// the shared description of its pages: "Wide pages, buttons right." Never a
/// choice's name. An orientation not listed has no note.
pub const ORIENTATION_NOTES: [(&str, &str); 2] = [
    ("landscape-ccw", "buttons right"),
    ("landscape-cw", "buttons left"),
];

/// A half-open virtual address window (`start..end`) mapped directly from flash.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AddressRange {
    pub start: u32,
    pub end: u32,
}

impl AddressRange {
    #[inline]
    pub const fn contains(self, address: u32) -> bool {
        address >= self.start && address < self.end
    }
}

/// What an installable ESP app image looks like for this device's SoC.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AppImage {
    /// ESP image header chip ID (`esp_chip_id_t`, bytes 12..14).
    pub chip_id: u16,
    /// Flash-mapped DROM and IROM virtual address windows whose segments must
    /// align with their file offset modulo `page_bytes`.
    pub mapped_ranges: [AddressRange; 2],
    /// MMU page alignment in bytes for flash-mapped segments (power of two).
    pub page_bytes: u32,
}

impl AppImage {
    #[inline]
    pub const fn is_valid(self) -> bool {
        self.page_bytes.is_power_of_two()
            && self.mapped_ranges[0].start < self.mapped_ranges[0].end
            && self.mapped_ranges[1].start < self.mapped_ranges[1].end
    }

    #[inline]
    pub const fn is_mapped(self, load_address: u32) -> bool {
        self.mapped_ranges[0].contains(load_address)
            || self.mapped_ranges[1].contains(load_address)
    }
}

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

const _: () = assert!(APP_IMAGE.is_valid());
