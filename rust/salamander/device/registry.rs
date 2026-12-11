// SPDX-License-Identifier: MIT
//! Shared device identities and profiles. The device_registry example generates the checked copies.
use crate::{AppImage, Display, InputCaps, Screen, a4, x3};

pub const CATALOG_ORIGIN: &str = "https://readnewt.com";
/// GitHub Releases remains the authoritative source of immutable release artifacts.
pub const RELEASE_SOURCE: &str = "https://github.com/VargasDevelopment/newt/releases";

pub const APP_MARK_OFFSET: usize = 0x120;
pub const APP_MARK_FORMAT: u32 = 1;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Target {
    X3,
    A4,
}

#[derive(Clone, Copy)]
pub struct TargetIdentity {
    /// A public ID is permanent once assigned.
    pub id: &'static str,
    pub name: &'static str,
    pub short_name: &'static str,
    pub mark: [u8; 12],
    pub chip_id: u16,
}

pub const TARGETS: [Target; 2] = [Target::X3, Target::A4];

impl Target {
    pub const fn identity(self) -> TargetIdentity {
        match self {
            Self::X3 => TargetIdentity {
                id: "xteink-x3",
                name: "Xteink X3",
                short_name: "X3",
                mark: *b"NEWT-X3-APP\0",
                chip_id: x3::APP_IMAGE.chip_id,
            },
            Self::A4 => TargetIdentity {
                id: "eego-a4",
                name: "EEGO A4",
                short_name: "A4",
                mark: *b"NEWT-A4-APP\0",
                chip_id: a4::APP_IMAGE.chip_id,
            },
        }
    }

    pub const fn profile(self) -> TargetProfile {
        match self {
            Self::X3 => TargetProfile {
                target: self,
                soc: "esp32-c3",
                app_image: x3::APP_IMAGE,
                display: x3::DISPLAY,
                screen: x3::SCREEN,
                input: x3::INPUT_CAPS,
                capabilities: Capabilities { frontlight: false, rtc: true, wifi_update: true, ota: true },
                slots: SLOTS,
                legacy_release_alias: true,
            },
            Self::A4 => TargetProfile {
                target: self,
                soc: "esp32-s3",
                app_image: a4::APP_IMAGE,
                display: a4::DISPLAY,
                screen: a4::SCREEN,
                input: a4::INPUT_CAPS,
                capabilities: Capabilities { frontlight: true, rtc: false, wifi_update: false, ota: true },
                // The A4 layout is for the development image. A stock layout has yet to be qualified.
                slots: SLOTS,
                legacy_release_alias: false,
            },
        }
    }
}

pub struct TargetProfile {
    pub target: Target,
    pub soc: &'static str,
    pub app_image: AppImage,
    pub display: Display,
    pub screen: Screen,
    pub input: InputCaps,
    pub capabilities: Capabilities,
    pub slots: SlotGeometry,
    pub legacy_release_alias: bool,
}

/// Touch comes from InputCaps. The OTA slots exist on both targets, while
/// wifi_update describes the update feature available in Newt.
pub struct Capabilities {
    pub frontlight: bool,
    pub rtc: bool,
    pub wifi_update: bool,
    pub ota: bool,
}

pub struct SlotGeometry {
    pub offsets: [u32; 2],
    pub bytes: u32,
    pub usable_bytes: u32,
    pub otadata: u32,
}

const SLOTS: SlotGeometry = SlotGeometry {
    offsets: [0x10000, 0x780000],
    bytes: 0x770000,
    usable_bytes: 7_016_448,
    otadata: 0xe000,
};

#[cfg(feature = "a4")]
pub const CURRENT: TargetProfile = Target::A4.profile();
#[cfg(not(feature = "a4"))]
pub const CURRENT: TargetProfile = Target::X3.profile();
