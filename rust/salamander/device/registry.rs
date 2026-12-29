// SPDX-License-Identifier: MIT
//! Shared device identities and profiles. The device_registry example generates the checked copies.
use crate::{AppImage, Display, InputCaps, Screen, WifiMemoryPolicy, a4, x3};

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

/// Future marks may use a different label length. Stop at the first NUL.
pub fn newt_app_mark(descriptor_tail: &[u8]) -> Option<&[u8]> {
    let label = descriptor_tail.strip_prefix(b"NEWT-")?;
    let end = label.iter().position(|&byte| byte == 0)?;
    let device = label[..end].strip_suffix(b"-APP")?;
    (!device.is_empty()).then(|| &descriptor_tail[..5 + end + 1])
}

impl Target {
    pub fn from_id(id: &[u8]) -> Option<Self> {
        TARGETS.into_iter().find(|target| target.identity().id.as_bytes() == id)
    }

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
                flash_bytes: 16 * 1024 * 1024,
                app_image: x3::APP_IMAGE,
                wifi_memory: x3::WIFI_MEMORY,
                display: x3::DISPLAY,
                screen: x3::SCREEN,
                input: x3::INPUT_CAPS,
                capabilities: Capabilities { frontlight: false, rtc: true, wifi_update: true, ota: true },
                usable_bytes: 7_016_448,
                layouts: &[PartitionLayout {
                    offsets: [0x10000, 0x780000],
                    bytes: 0x770000,
                    otadata: 0xe000,
                    partition_csv: "rust/firmware/x3_existing_partitions.csv",
                    partition_table_sha256: [
                        0x33, 0x4c, 0x95, 0x53, 0xe2, 0x79, 0x91, 0x07, 0xed, 0x33, 0xeb, 0x90, 0x57, 0xf8, 0x66, 0x1c,
                        0x6d, 0xd7, 0x57, 0xc6, 0x62, 0xa6, 0x61, 0xed, 0xac, 0x6c, 0x73, 0xbb, 0x99, 0xae, 0x7d, 0x5e,
                    ],
                }],
                legacy_release_alias: true,
            },
            Self::A4 => TargetProfile {
                target: self,
                soc: "esp32-s3",
                flash_bytes: 16 * 1024 * 1024,
                app_image: a4::APP_IMAGE,
                wifi_memory: a4::WIFI_MEMORY,
                display: a4::DISPLAY,
                screen: a4::SCREEN,
                input: a4::INPUT_CAPS,
                capabilities: Capabilities { frontlight: true, rtc: false, wifi_update: true, ota: true },
                usable_bytes: 4_718_592,
                layouts: &[PartitionLayout {
                    offsets: [0x10000, 0x510000],
                    bytes: 0x500000,
                    otadata: 0xe000,
                    partition_csv: "rust/firmware/a4_partitions.csv",
                    partition_table_sha256: [
                        0x71, 0xf9, 0xca, 0x09, 0x80, 0x94, 0x77, 0xff, 0xaf, 0x57, 0xc3, 0xb5, 0x1c, 0xc2, 0xdd, 0xce,
                        0x1f, 0x0c, 0x1e, 0x00, 0x91, 0x98, 0x88, 0x32, 0x38, 0x3d, 0xa8, 0x68, 0xa3, 0xbc, 0xf9, 0x94,
                    ],
                }, PartitionLayout {
                    offsets: [0x10000, 0x650000],
                    bytes: 0x640000,
                    otadata: 0xe000,
                    partition_csv: "rust/firmware/a4_crosspoint_partitions.csv",
                    partition_table_sha256: [
                        0xbd, 0x0f, 0x79, 0x54, 0xac, 0xa2, 0xef, 0x7d, 0x92, 0x5e, 0xe2, 0x1a, 0xaa, 0x1f, 0x3d, 0xc8,
                        0x82, 0x2d, 0x1d, 0x6c, 0xe5, 0xcb, 0xbd, 0x26, 0xa1, 0x35, 0xe5, 0x88, 0x6b, 0xff, 0xf6, 0xce,
                    ],
                }],
                legacy_release_alias: false,
            },
        }
    }
}

pub struct TargetProfile {
    pub target: Target,
    pub soc: &'static str,
    pub flash_bytes: u32,
    pub app_image: AppImage,
    pub wifi_memory: WifiMemoryPolicy,
    pub display: Display,
    pub screen: Screen,
    pub input: InputCaps,
    pub capabilities: Capabilities,
    /// One Newt image budget for every verified layout of this target.
    pub usable_bytes: u32,
    /// The build layout first, followed by verified in-place install layouts.
    pub layouts: &'static [PartitionLayout],
    pub legacy_release_alias: bool,
}

impl TargetProfile {
    /// Card scans can happen before the install checks the actual table.
    pub const fn largest_slot_bytes(&self) -> u32 {
        let mut largest = 0;
        let mut layouts = self.layouts;
        while let [layout, rest @ ..] = layouts {
            if layout.bytes > largest { largest = layout.bytes; }
            layouts = rest;
        }
        largest
    }

    pub const fn has(&self, capability: Capability) -> bool {
        let caps = &self.capabilities;
        match capability {
            Capability::Touch => self.input.has_touch(),
            Capability::Frontlight => caps.frontlight,
            Capability::Rtc => caps.rtc,
            Capability::WifiUpdate => caps.wifi_update,
            Capability::Ota => caps.ota,
        }
    }
}

/// Optional hardware or features a setting can require. `key` names it in the
/// generated copies, so a requirement and a profile's capabilities share one name.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Capability {
    Touch,
    Frontlight,
    Rtc,
    WifiUpdate,
    Ota,
}

impl Capability {
    pub const ALL: [Self; 5] = [Self::Touch, Self::Frontlight, Self::Rtc, Self::WifiUpdate, Self::Ota];

    pub const fn key(self) -> &'static str {
        match self {
            Self::Touch => "touch",
            Self::Frontlight => "frontlight",
            Self::Rtc => "rtc",
            Self::WifiUpdate => "wifiUpdate",
            Self::Ota => "ota",
        }
    }
}

/// Touch comes from InputCaps. The OTA slots exist on both targets, while
/// wifi_update describes the update feature available in Newt.
pub struct Capabilities {
    pub frontlight: bool,
    pub rtc: bool,
    pub wifi_update: bool,
    pub ota: bool,
}

pub struct PartitionLayout {
    pub offsets: [u32; 2],
    pub bytes: u32,
    pub otadata: u32,
    pub partition_csv: &'static str,
    /// SHA-256 of the whole 0xC00-byte table `partition_csv` builds (entries,
    /// MD5 entry, erased tail), as the bootloader reads it at 0x8000.
    /// tests/device_registry_test.py pins it to the CSV.
    pub partition_table_sha256: [u8; 32],
}

#[cfg(feature = "a4")]
pub const CURRENT: TargetProfile = Target::A4.profile();
#[cfg(not(feature = "a4"))]
pub const CURRENT: TargetProfile = Target::X3.profile();
