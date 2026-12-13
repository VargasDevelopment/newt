//! Reader view settings and NWTP v1-v4 compatibility.
use crate::frame::{Insets, Screen};
use crate::settings_contract::{Lookup, ORIENTATION, ORIENTATIONS, TEXT_SIZE, stored_for};
use crate::wire::{crc32, get32, put32};

pub const BYTES: usize = 24;

/// How the reader holds the device. The two landscapes share one layout; the
/// clockwise one is the counterclockwise frame turned half a turn. Salamander's
/// device facts say what each one means on the device, such as where its
/// buttons end up.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Orientation {
    Portrait = 0,
    /// A quarter turn counterclockwise.
    LandscapeCcw = 1,
    /// A quarter turn clockwise.
    LandscapeCw = 2,
}

impl Orientation {
    pub const ALL: [Self; 3] = [Self::Portrait, Self::LandscapeCcw, Self::LandscapeCw];

    /// Both landscapes lay out pages alike, so they share pages and caches.
    pub const fn is_landscape(self) -> bool {
        match self {
            Self::Portrait => false,
            Self::LandscapeCcw | Self::LandscapeCw => true,
        }
    }

    /// Orient portrait geometry in the same directions as the reader frame.
    /// The footer stays at the bottom of the oriented safe area.
    pub const fn screen(self, portrait: Screen) -> Screen {
        let Insets { top, right, bottom, left } = portrait.safe;
        let safe = match self {
            Self::Portrait => return portrait,
            Self::LandscapeCcw => Insets { top: right, right: bottom, bottom: left, left: top },
            Self::LandscapeCw => Insets { top: left, right: top, bottom: right, left: bottom },
        };
        Screen { width: portrait.height, height: portrait.width, safe, ..portrait }
    }

    pub const fn from_byte(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Portrait),
            1 => Some(Self::LandscapeCcw),
            2 => Some(Self::LandscapeCw),
            _ => None,
        }
    }

    /// The device's default, from Salamander's device facts. An id the
    /// settings contract doesn't know fails the build.
    pub const DEVICE_DEFAULT: Self = match Self::from_id(salamander_device::DEFAULT_ORIENTATION) {
        Some(orientation) => orientation,
        // Unreachable: the assertion below fails the build first.
        None => Self::Portrait,
    };

    /// The settings contract id; also the DEV USB and wake evidence name.
    pub const fn id(self) -> &'static str {
        ORIENTATION_IDS[self as usize]
    }

    pub const fn label(self) -> &'static str {
        ORIENTATION_LABELS[self as usize]
    }

    pub const fn from_id(id: &str) -> Option<Self> {
        match stored_for(&ORIENTATIONS, id) {
            Some(stored) => Self::from_byte(stored),
            None => None,
        }
    }

    /// One sentence on what reading looks like in this orientation, the same
    /// on any device, ending with the device's note when it gives one:
    /// "Wide pages, buttons right."
    pub fn pages_line(self) -> &'static str {
        let (start, end) = (PAGES_BOUNDS[self as usize], PAGES_BOUNDS[self as usize + 1]);
        PAGES_TEXT.get(start..end).and_then(|bytes| core::str::from_utf8(bytes).ok()).unwrap_or("")
    }

    const fn pages(self) -> &'static str {
        match self {
            Self::Portrait => "Tall pages, held like a book",
            Self::LandscapeCcw | Self::LandscapeCw => "Wide pages",
        }
    }
}

// Each orientation's id, label and pages line at its stored value, worked out
// when the crate compiles.
const ORIENTATION_IDS: [&str; Orientation::ALL.len()] = ORIENTATION.ids().by_stored();
const ORIENTATION_LABELS: [&str; Orientation::ALL.len()] = ORIENTATION.labels().by_stored();
// Every pages line, packed end to end so flash holds only their text.
static PAGES_TEXT: [u8; pages_end(Orientation::ALL.len())] = {
    let mut text = [0; pages_end(Orientation::ALL.len())];
    let mut index = 0;
    while index < Orientation::ALL.len() {
        let mut used = pages_end(index);
        let orientation = Orientation::ALL[index];
        used = append(&mut text, used, orientation.pages());
        if let Some(note) = device_note(orientation) {
            used = append(&mut text, used, ", ");
            used = append(&mut text, used, note);
        }
        append(&mut text, used, ".");
        index += 1;
    }
    text
};
// Where each orientation's pages line starts in PAGES_TEXT, then where the last ends.
static PAGES_BOUNDS: [usize; Orientation::ALL.len() + 1] = {
    let mut bounds = [0; Orientation::ALL.len() + 1];
    let mut index = 0;
    while index < bounds.len() {
        bounds[index] = pages_end(index);
        index += 1;
    }
    bounds
};

/// The total length of the first `count` orientations' pages lines.
const fn pages_end(count: usize) -> usize {
    let mut total = 0;
    let mut index = 0;
    while index < count {
        let orientation = Orientation::ALL[index];
        total += orientation.pages().len() + ".".len();
        if let Some(note) = device_note(orientation) {
            total += ", ".len() + note.len();
        }
        index += 1;
    }
    total
}

const fn append(out: &mut [u8], used: usize, text: &str) -> usize {
    let text = text.as_bytes();
    let mut index = 0;
    while index < text.len() {
        out[used + index] = text[index];
        index += 1;
    }
    used + text.len()
}

const fn device_note(orientation: Orientation) -> Option<&'static str> {
    let notes = salamander_device::ORIENTATION_NOTES;
    let mut index = 0;
    while index < notes.len() {
        if let Some(found) = Orientation::from_id(notes[index].0) {
            if found as u8 == orientation as u8 {
                return Some(notes[index].1);
            }
        }
        index += 1;
    }
    None
}

// The device's facts must name only orientations the settings contract knows,
// so a typo there fails the build instead of quietly dropping a choice.
const _: () = assert!(
    Orientation::from_id(salamander_device::DEFAULT_ORIENTATION).is_some(),
    "the device's default orientation is not a settings contract id"
);
const _: () = assert!(
    device_notes_known(),
    "the device has a note for an orientation the settings contract doesn't know"
);

const fn device_notes_known() -> bool {
    let notes = salamander_device::ORIENTATION_NOTES;
    let mut index = 0;
    while index < notes.len() {
        if Orientation::from_id(notes[index].0).is_none() {
            return false;
        }
        index += 1;
    }
    true
}

impl Default for Orientation {
    fn default() -> Self {
        Self::DEVICE_DEFAULT
    }
}

/// Reading text size, named by its ascent in pixels. 30 px was the only size
/// before the choice existed, so it stays the default.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(u8)]
pub enum TextSize {
    Px22 = 22,
    Px24 = 24,
    Px27 = 27,
    #[default]
    Px30 = 30,
    Px34 = 34,
}

impl TextSize {
    pub const ALL: [Self; 5] = [Self::Px22, Self::Px24, Self::Px27, Self::Px30, Self::Px34];

    pub const fn px(self) -> u16 {
        self as u16
    }

    /// Stored byte: 0 for the default, so a default record or word stays
    /// byte-identical to one written before sizes existed.
    pub const fn byte(self) -> u8 {
        match self {
            Self::Px30 => 0,
            other => other as u8,
        }
    }

    pub const fn label(self) -> &'static str {
        const LABELS: Lookup<5> = TEXT_SIZE.labels();
        LABELS.get(self.byte())
    }

    pub const fn from_byte(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Px30),
            22 => Some(Self::Px22),
            24 => Some(Self::Px24),
            27 => Some(Self::Px27),
            34 => Some(Self::Px34),
            _ => None,
        }
    }
}

/// The face used for body text. The default atlas supplies missing glyphs.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[repr(u8)]
pub enum ReadingFont {
    #[default]
    Lexend = 0,
    Serif = 1,
}

impl ReadingFont {
    pub const ALL: [Self; 2] = [Self::Lexend, Self::Serif];

    pub const fn from_byte(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Lexend),
            1 => Some(Self::Serif),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ViewSettings {
    pub orientation: Orientation,
    pub slim_progress_bar: bool,
    pub refresh_pages: u8,
    pub text_size: TextSize,
    pub font: ReadingFont,
}

impl ViewSettings {
    /// The product default; the settings contract's defaults read it.
    pub const DEFAULT: Self = Self {
        orientation: Orientation::DEVICE_DEFAULT,
        slim_progress_bar: true,
        refresh_pages: 5,
        text_size: TextSize::Px30,
        font: ReadingFont::Lexend,
    };
}

impl Default for ViewSettings {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// What a page's layout depends on: the layout class, text size and face. The
/// half turn, slim bar and refresh cadence change no page.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PageLayout {
    pub landscape: bool,
    pub text_size: TextSize,
    pub font: ReadingFont,
}

impl PageLayout {
    pub const PORTRAIT: Self = Self { landscape: false, text_size: TextSize::Px30, font: ReadingFont::Lexend };
    pub const LANDSCAPE: Self = Self { landscape: true, text_size: TextSize::Px30, font: ReadingFont::Lexend };
}

pub fn valid_refresh_pages(value: u32) -> bool {
    matches!(value, 1 | 5 | 10)
}

/// Packed settings words: bit 0 is the layout
/// class, bit 4 the half turn, bit 1 the slim bar, bits 8..16 the refresh
/// cadence, bits 16..24 the text size byte and bit 24 the RTC reading font.
/// Bits 2 and 3 belong to each record. Older builds reject a bit they do
/// not know instead of restoring a page under different settings.
pub const PACKED_FONT: u32 = 1 << 24;
pub const PACKED_SETTINGS: u32 = 0xff_ff13 | PACKED_FONT;

impl ViewSettings {
    pub const fn page_layout(self) -> PageLayout {
        PageLayout { landscape: self.orientation.is_landscape(), text_size: self.text_size, font: self.font }
    }

    pub const fn packed(self) -> u32 {
        let orientation = match self.orientation {
            Orientation::Portrait => 0,
            Orientation::LandscapeCcw => 1,
            Orientation::LandscapeCw => 0x11,
        };
        orientation
            | ((self.slim_progress_bar as u32) << 1)
            | ((self.refresh_pages as u32) << 8)
            | ((self.text_size.byte() as u32) << 16)
            | ((self.font as u32) << 24)
    }

    /// Bits 2 and 3 are interpreted by the enclosing record.
    pub fn unpacked(word: u32) -> Option<Self> {
        if word & !(PACKED_SETTINGS | 0xc) != 0 {
            return None;
        }
        let orientation = match word & 0x11 {
            0 => Orientation::Portrait,
            1 => Orientation::LandscapeCcw,
            0x11 => Orientation::LandscapeCw,
            _ => return None,
        };
        let refresh = word >> 8 & 0xff;
        let text_size = TextSize::from_byte((word >> 16 & 0xff) as u8)?;
        valid_refresh_pages(refresh).then_some(Self {
            orientation,
            slim_progress_bar: word & 2 != 0,
            refresh_pages: refresh as u8,
            text_size,
            font: ReadingFont::from_byte((word >> 24) as u8)?,
        })
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Preferences {
    pub sequence: u32,
    pub settings: ViewSettings,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DecodeError {
    Corrupt,
    Unsupported,
}

impl Preferences {
    pub fn encode(&self) -> Option<[u8; BYTES]> {
        if !valid_refresh_pages(u32::from(self.settings.refresh_pages)) {
            return None;
        }
        let mut bytes = [0; BYTES];
        bytes[..4].copy_from_slice(b"NWTP");
        // Use the lowest version that holds these fields. The font has
        // its own record so older firmware can read every NWTP version.
        let version = if self.settings.text_size != TextSize::Px30 {
            4
        } else if self.settings.orientation == Orientation::LandscapeCw {
            3
        } else {
            2
        };
        put32(&mut bytes, 4, version);
        put32(&mut bytes, 8, self.sequence);
        bytes[12] = self.settings.orientation as u8;
        bytes[13] = u8::from(self.settings.slim_progress_bar);
        bytes[14] = self.settings.refresh_pages;
        bytes[15] = self.settings.text_size.byte();
        let checksum = crc32(&bytes[..20]);
        put32(&mut bytes, 20, checksum);
        Some(bytes)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, DecodeError> {
        if bytes.len() < 8 || &bytes[..4] != b"NWTP" {
            return Err(DecodeError::Corrupt);
        }
        let version = get32(bytes, 4);
        if !(1..=4).contains(&version) {
            return Err(DecodeError::Unsupported);
        }
        let Some(orientation) = bytes.get(12).copied().and_then(Orientation::from_byte)
            .filter(|&o| o != Orientation::LandscapeCw || version >= 3)
        else {
            return Err(DecodeError::Corrupt);
        };
        let Some(text_size) = bytes.get(15).copied()
            .filter(|&byte| byte == 0 || version == 4)
            .and_then(TextSize::from_byte)
        else {
            return Err(DecodeError::Corrupt);
        };
        if bytes.len() != BYTES
            || bytes[13] > 1
            || get32(bytes, 20) != crc32(&bytes[..20])
            || (version == 1 && bytes[14] != 0)
            || (version > 1 && !valid_refresh_pages(u32::from(bytes[14])))
            || bytes[16..20].iter().any(|&byte| byte != 0)
        {
            return Err(DecodeError::Corrupt);
        }
        Ok(Self {
            sequence: get32(bytes, 8),
            settings: ViewSettings {
                orientation,
                slim_progress_bar: bytes[13] == 1,
                refresh_pages: if version == 1 { 5 } else { bytes[14] },
                text_size,
                font: ReadingFont::Lexend,
            },
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Geometry {
    pub width: u16,
    pub height: u16,
    pub margin: u16,
    pub content_bottom: u16,
    /// Page text may ink down to here. Layout reserves only 0.2 em below a
    /// baseline, so at every reading size a full page's last-line descenders
    /// (and cedillas or ogoneks) reach up to 3 px under `content_bottom`.
    /// Three white rows still separate them from the slim bar.
    pub ink_bottom: u16,
    pub bar_y: u16,
    pub footer_y: u16,
}

pub fn geometry(settings: ViewSettings) -> Geometry {
    let (width, height) = if settings.orientation.is_landscape() {
        (crate::frame::HEIGHT as u16, crate::frame::WIDTH as u16)
    } else {
        (crate::frame::WIDTH as u16, crate::frame::HEIGHT as u16)
    };
    Geometry {
        width,
        height,
        margin: 16,
        content_bottom: height - 48,
        ink_bottom: height - 45,
        bar_y: height - 42,
        footer_y: height - 33,
    }
}
