// SPDX-License-Identifier: MIT
//! Device facts for shared code. Native ports live elsewhere in Salamander.
//! The default target is X3. Enable `a4` to select A4 at compile time.
#![no_std]
#![forbid(unsafe_code)]

pub mod a4;
pub mod x3;
mod input_caps;
mod screen;
mod registry;

pub use registry::*;

#[cfg(feature = "a4")]
pub use a4::*;
#[cfg(not(feature = "a4"))]
pub use x3::*;

pub use input_caps::{ButtonSet, HintPlacement, InputCaps, InteractionModality, RuntimeModality, TouchCaps};
pub use screen::{FooterPolicy, Insets, LayoutRect, Screen};

/// An e-ink panel as its controller scans it: `native_height` rows of
/// `native_width` one-bit pixels.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Display {
    pub native_width: usize,
    pub native_height: usize,
}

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

const fn validate(display: Display, screen: Screen, input: InputCaps, image: AppImage) {
    assert!(display.native_height == screen.width as usize);
    assert!(display.native_width == screen.height as usize);
    assert!(display.native_width % 8 == 0);
    assert!(input.is_valid_for(screen));
    assert!(image.is_valid());
}

const _: () = {
    validate(x3::DISPLAY, x3::SCREEN, x3::INPUT_CAPS, x3::APP_IMAGE);
    validate(a4::DISPLAY, a4::SCREEN, a4::INPUT_CAPS, a4::APP_IMAGE);
};
