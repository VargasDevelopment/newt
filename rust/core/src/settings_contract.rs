// SPDX-License-Identifier: MIT
//! The settings contract: each reader-facing setting's id, name, choices and
//! default, in one table. Firmware screens read names and labels from here,
//! through `Lookup`s the compiler copies out of it. The installer reads a
//! checked copy, `installer/src/settings-contract.ts`, and
//! `rust/core/tests/settings_contract.rs` fails when the two differ. MIT.
//!
//! The table maps the stored values and ids that already exist; it changes
//! neither. Ids never change once shipped, and messages carry ids, never
//! labels, so a label can change freely. A new reader-facing setting enters
//! this table before any surface shows it.
//!
//! Firmware never borrows a setting. `&ORIENTATION`, or `ORIENTATION.name`
//! passed to `write!` (which borrows its arguments), puts the whole setting
//! and its choices in flash. Copy what you need out instead: a name by value
//! or in `const { }`, and choices through a `Lookup`.
use crate::activity_reporting::Consent;
use crate::clock_format::{CLOCK_FORMAT_COUNT, ClockFormat};
use crate::preferences::{Orientation, ReadingFont, TextSize, ViewSettings};
use crate::time_zone::{TIME_ZONE_COUNT, TimeZone};
use salamander_device::{Capability, TargetProfile};

/// One choice of a setting.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Choice {
    pub id: &'static str,
    pub label: &'static str,
    /// What the setting's durable record holds for this choice.
    pub stored: u8,
}

/// How a setting's choices combine, and where the setting starts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    /// Exactly one choice at a time. `default` is its stored value.
    One { default: u8 },
    /// Each choice is its own On/Off switch, stored as its bit in one record.
    /// `default` holds the bits that start On.
    Switches { default: u8 },
    /// One saved network, set up by name: no choices and no default.
    Network,
    /// Device-local toggle, with brightness and warmth as percentages.
    Frontlight { default: crate::frontlight::Frontlight },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Setting {
    pub id: &'static str,
    pub name: &'static str,
    pub kind: Kind,
    pub choices: &'static [Choice],
    /// What a device must have for any surface to offer the setting.
    pub requires: Option<Capability>,
}

/// Whether `profile` offers `setting`. Firmware, the install page and the
/// Concierge share this one rule; the installer's copy is `supported` in
/// `installer/src/devices.ts`.
pub const fn supported(setting: &Setting, profile: &TargetProfile) -> bool {
    match setting.requires {
        None => true,
        Some(capability) => profile.has(capability),
    }
}

/// Whether the device this image is built for offers `setting`.
pub const fn supported_here(setting: &Setting) -> bool {
    supported(setting, &salamander_device::CURRENT)
}

impl Setting {
    /// The choice stored as `stored`.
    pub const fn choice(&self, stored: u8) -> Option<&'static Choice> {
        let choices = self.choices;
        let mut index = 0;
        while index < choices.len() {
            if choices[index].stored == stored {
                return Some(&choices[index]);
            }
            index += 1;
        }
        None
    }

    /// Its choices' labels. Build it in a `const`.
    pub const fn labels<const N: usize>(&self) -> Lookup<N> {
        self.lookup(false)
    }

    /// Its choices' ids. Build it in a `const`.
    pub const fn ids<const N: usize>(&self) -> Lookup<N> {
        self.lookup(true)
    }

    const fn lookup<const N: usize>(&self, ids: bool) -> Lookup<N> {
        assert!(self.choices.len() == N, "a lookup holds every choice of its setting");
        let mut lookup = Lookup { stored: [0; N], texts: [""; N] };
        let mut index = 0;
        while index < N {
            let choice = &self.choices[index];
            lookup.stored[index] = choice.stored;
            lookup.texts[index] = if ids { choice.id } else { choice.label };
            index += 1;
        }
        lookup
    }
}

/// A setting's labels, or its ids, beside the values they are stored as. It
/// is a copy of the table made when the crate compiles: the firmware reads
/// these, never the table, so it carries only the text it uses.
#[derive(Clone, Copy, Debug)]
pub struct Lookup<const N: usize> {
    stored: [u8; N],
    /// In table order.
    pub texts: [&'static str; N],
}

impl<const N: usize> Lookup<N> {
    /// The text for `stored`. The checks at the end of this module prove
    /// every value the firmware stores has a choice, so "" never shows.
    pub const fn get(&self, stored: u8) -> &'static str {
        let mut index = 0;
        while index < N {
            if self.stored[index] == stored {
                return self.texts[index];
            }
            index += 1;
        }
        ""
    }

    /// Its texts at the index of their stored value, for a setting stored as
    /// 0..N in table order. Checked when the crate compiles.
    pub const fn by_stored(self) -> [&'static str; N] {
        let mut index = 0;
        while index < N {
            assert!(self.stored[index] as usize == index, "choices are not stored as 0..N in table order");
            index += 1;
        }
        self.texts
    }
}

/// The stored value of the choice with `id`.
pub const fn stored_for(choices: &[Choice], id: &str) -> Option<u8> {
    let mut index = 0;
    while index < choices.len() {
        if same(choices[index].id, id) {
            return Some(choices[index].stored);
        }
        index += 1;
    }
    None
}

const fn same(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut index = 0;
    while index < a.len() {
        if a[index] != b[index] {
            return false;
        }
        index += 1;
    }
    true
}

/// The labels of one switch, and of each switch in a `Kind::Switches` setting.
pub const ON_OFF: [Choice; 2] =
    [Choice { id: "on", label: "On", stored: 1 }, Choice { id: "off", label: "Off", stored: 0 }];

pub const fn on_off(on: bool) -> &'static str {
    if on { const { ON_OFF[0].label } } else { const { ON_OFF[1].label } }
}

// Separate from ORIENTATION so the device's default can be looked up by id
// without depending on the setting it feeds.
pub(crate) const ORIENTATIONS: [Choice; 3] = [
    Choice { id: "portrait", label: "Portrait", stored: Orientation::Portrait as u8 },
    // A quarter turn counterclockwise, as on phones.
    Choice { id: "landscape-ccw", label: "Landscape right", stored: Orientation::LandscapeCcw as u8 },
    Choice { id: "landscape-cw", label: "Landscape left", stored: Orientation::LandscapeCw as u8 },
];

pub const ORIENTATION: Setting = Setting {
    id: "orientation",
    name: "Orientation",
    kind: Kind::One { default: ViewSettings::DEFAULT.orientation as u8 },
    choices: &ORIENTATIONS,
    requires: None,
};

pub const TEXT_SIZE: Setting = Setting {
    id: "text-size",
    name: "Text size",
    kind: Kind::One { default: ViewSettings::DEFAULT.text_size.byte() },
    choices: &[
        Choice { id: "22", label: "Extra small", stored: TextSize::Px22.byte() },
        Choice { id: "24", label: "Small", stored: TextSize::Px24.byte() },
        Choice { id: "27", label: "Medium", stored: TextSize::Px27.byte() },
        Choice { id: "30", label: "Large", stored: TextSize::Px30.byte() },
        Choice { id: "34", label: "Extra large", stored: TextSize::Px34.byte() },
    ],
    requires: None,
};

pub const FONT: Setting = Setting {
    id: "font",
    name: "Font",
    kind: Kind::One { default: ViewSettings::DEFAULT.font as u8 },
    choices: &[
        Choice { id: "lexend", label: "Fen", stored: ReadingFont::Lexend as u8 },
        Choice { id: "serif", label: "Axotl", stored: ReadingFont::Serif as u8 },
    ],
    requires: None,
};

pub const SLIM_PROGRESS_BAR: Setting = Setting {
    id: "slim-progress-bar",
    name: "Slim progress bar",
    kind: Kind::One { default: ViewSettings::DEFAULT.slim_progress_bar as u8 },
    choices: &ON_OFF,
    requires: None,
};

pub const FULL_REFRESH: Setting = Setting {
    id: "full-refresh",
    name: "Full refresh",
    kind: Kind::One { default: ViewSettings::DEFAULT.refresh_pages },
    choices: &[
        Choice { id: "1", label: "every 1 page", stored: 1 },
        Choice { id: "5", label: "every 5 pages", stored: 5 },
        Choice { id: "10", label: "every 10 pages", stored: 10 },
    ],
    requires: None,
};

/// In stored order, so a zone list's row is its stored value.
const TIME_ZONES: [Choice; TIME_ZONE_COUNT as usize] = [
    Choice { id: "utc", label: "UTC", stored: TimeZone::Utc as u8 },
    Choice { id: "hawaii", label: "Hawaii", stored: TimeZone::Hawaii as u8 },
    Choice { id: "alaska", label: "Alaska", stored: TimeZone::Alaska as u8 },
    Choice { id: "us-pacific", label: "US Pacific", stored: TimeZone::UsPacific as u8 },
    Choice { id: "us-mountain", label: "US Mountain", stored: TimeZone::UsMountain as u8 },
    Choice { id: "arizona", label: "Arizona", stored: TimeZone::Arizona as u8 },
    Choice { id: "us-central", label: "US Central", stored: TimeZone::UsCentral as u8 },
    Choice { id: "us-eastern", label: "US Eastern", stored: TimeZone::UsEastern as u8 },
    Choice { id: "uk-ireland", label: "UK/Ireland", stored: TimeZone::UkIreland as u8 },
    Choice { id: "central-europe", label: "Central Europe", stored: TimeZone::CentralEurope as u8 },
    Choice { id: "eastern-europe", label: "Eastern Europe", stored: TimeZone::EasternEurope as u8 },
    Choice { id: "india", label: "India", stored: TimeZone::India as u8 },
    Choice { id: "china-singapore", label: "China/Singapore", stored: TimeZone::ChinaSingapore as u8 },
    Choice { id: "japan-korea", label: "Japan/Korea", stored: TimeZone::JapanKorea as u8 },
    Choice { id: "australia-eastern", label: "Australia Eastern", stored: TimeZone::AustraliaEastern as u8 },
];

pub const TIME_ZONE: Setting = Setting {
    id: "time-zone",
    name: "Time zone",
    kind: Kind::One { default: TimeZone::Utc as u8 },
    choices: &TIME_ZONES,
    requires: None,
};

pub const TIME_FORMAT: Setting = Setting {
    id: "time-format",
    name: "Time format",
    kind: Kind::One { default: ClockFormat::TwentyFourHour as u8 },
    choices: &[
        Choice { id: "12h", label: "12-hour", stored: ClockFormat::TwelveHour as u8 },
        Choice { id: "24h", label: "24-hour", stored: ClockFormat::TwentyFourHour as u8 },
    ],
    requires: None,
};

pub const WIFI: Setting = Setting { id: "wifi", name: "Wi-Fi", kind: Kind::Network, choices: &[], requires: None };

/// The `newt_sleep` record's bits. Missing or damaged, every switch is Off.
pub const SLEEP_SCREEN: Setting = Setting {
    id: "sleep-screen",
    name: "Sleep screen",
    kind: Kind::Switches { default: 0 },
    choices: &[
        Choice { id: "book-progress", label: "Book progress", stored: 1 },
        Choice { id: "last-7-days", label: "Last 7 days", stored: 2 },
        Choice { id: "when-you-read", label: "When you read", stored: 4 },
    ],
    requires: None,
};

/// The `newt_holiday` record's bits. Every outfit starts Off.
pub const HOLIDAY_OUTFITS: Setting = Setting {
    id: "holiday-outfits",
    name: "Holiday outfits",
    kind: Kind::Switches { default: 0 },
    choices: &[
        Choice { id: "halloween", label: "Halloween", stored: 1 },
        Choice { id: "thanksgiving", label: "Thanksgiving", stored: 2 },
        Choice { id: "christmas", label: "Christmas", stored: 4 },
    ],
    requires: None,
};

pub const FRONTLIGHT: Setting = Setting {
    id: "frontlight",
    name: "Frontlight",
    kind: Kind::Frontlight { default: crate::frontlight::Frontlight::DEFAULT },
    choices: &[
        Choice { id: "off", label: "Off", stored: 0 },
        Choice { id: "on", label: "On", stored: 1 },
    ],
    requires: Some(Capability::Frontlight),
};

/// Whether this device sends anonymous active-device counts (DAD, WAD and
/// MAD) when the reader checks for updates. Stored as `newt_act`'s consent
/// byte. A missing, damaged or never-answered record reads as No.
pub const SHARE_ACTIVITY: Setting = Setting {
    id: "share-activity",
    name: "Report reading days",
    kind: Kind::One { default: Consent::No as u8 },
    choices: &[
        Choice { id: "yes", label: "Yes", stored: Consent::Yes as u8 },
        Choice { id: "no", label: "No", stored: Consent::No as u8 },
    ],
    requires: None,
};

/// Report reading days' label for a saved answer. Unset reads as No.
pub fn share_activity_label(consent: Consent) -> &'static str {
    const LABELS: Lookup<2> = SHARE_ACTIVITY.labels();
    LABELS.get(if consent == Consent::Yes { Consent::Yes as u8 } else { Consent::No as u8 })
}

/// Whether a computer may set `setting` through setup: the install page's
/// link and its one setup message. Frontlight has no card on
/// readnewt.com/choose, and the reader answers Report reading days on the
/// device itself. The installer's copy is `setupSettings` in `installer/src/setup.ts`.
pub const fn set_by_computer(setting: &Setting) -> bool {
    !matches!(setting.kind, Kind::Frontlight { .. }) && !same(setting.id, SHARE_ACTIVITY.id)
}

/// Every reader-facing setting, in the order surfaces list them.
pub const SETTINGS: [Setting; 12] = [
    ORIENTATION,
    TEXT_SIZE,
    FONT,
    SLIM_PROGRESS_BAR,
    FULL_REFRESH,
    TIME_ZONE,
    TIME_FORMAT,
    WIFI,
    SLEEP_SCREEN,
    HOLIDAY_OUTFITS,
    FRONTLIGHT,
    SHARE_ACTIVITY,
];

// Every value the firmware stores has a choice, so `Lookup::get` never
// misses. Checked when the crate compiles.
const _: () = {
    let mut index = 0;
    while index < Orientation::ALL.len() {
        assert!(ORIENTATION.choice(Orientation::ALL[index] as u8).is_some());
        index += 1;
    }
    let mut index = 0;
    while index < TextSize::ALL.len() {
        assert!(TEXT_SIZE.choice(TextSize::ALL[index].byte()).is_some());
        index += 1;
    }
    let mut index = 0;
    while index < ReadingFont::ALL.len() {
        assert!(FONT.choice(ReadingFont::ALL[index] as u8).is_some());
        index += 1;
    }
    assert!(SLIM_PROGRESS_BAR.choice(0).is_some() && SLIM_PROGRESS_BAR.choice(1).is_some());
    assert!(FULL_REFRESH.choice(1).is_some() && FULL_REFRESH.choice(5).is_some());
    assert!(FULL_REFRESH.choice(10).is_some());
    let mut stored = 0;
    while stored < TIME_ZONE_COUNT {
        assert!(TIME_ZONES[stored as usize].stored == stored as u8);
        stored += 1;
    }
    let mut stored = 0;
    while stored < CLOCK_FORMAT_COUNT {
        assert!(TIME_FORMAT.choice(stored as u8).is_some());
        stored += 1;
    }
    // Unset is never shown: it reads as the default, No.
    assert!(SHARE_ACTIVITY.choice(Consent::Yes as u8).is_some() && SHARE_ACTIVITY.choice(Consent::No as u8).is_some());
};
