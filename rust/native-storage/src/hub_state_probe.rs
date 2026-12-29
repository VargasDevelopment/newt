// SPDX-License-Identifier: MIT

//! What a bench may read over DEV USB about Newt Hub setup: the saved status
//! and origin, and whether a setup file is on the card and where it points.
//! Bench images only (`dev-usb` with `hub`). It never writes.
//!
//! Only an update boot may open the saved credentials: a reading boot has lent
//! the RAM that the Hub's AES and HMAC run in to the heap, so there the origin
//! stays `sealed` (tools/verify-wifi-link.py stops an image that forgets this).
//!
//! [`SavedHub`] and [`CardReport`] are the whole disclosure: they hold closed
//! words, a size and an origin, so no invite, pin, key, grant or identity can
//! reach a reply. Add a field only for a value that is safe to print.
use core::fmt::{self, Write};

use newt_hub_protocol::device::activation::{
    ACTIVATION_BYTES, Activation, Journal, JournalLoad, MAX_JOURNAL, Restored, SealingKey, Status, decode_status,
};
use newt_hub_protocol::device::credentials::Origin;
use zeroize::Zeroizing;

use crate::{
    Error, Native,
    hub_setup::{self, CARD_PATH, MAX_BYTES, Purpose, ReadError, Setup},
};

/// Where a hand copy that missed the `Newt` folder puts the file.
const STRAY_PATH: &core::ffi::CStr = c"/newt-sd/Sync/newt-sync.txt";

/// Holds opened credentials and the setup file's text; wiped when dropped.
pub struct Scratch {
    activation: Zeroizing<[u8; ACTIVATION_BYTES]>,
    card: Zeroizing<[u8; MAX_BYTES + 1]>,
}

impl Scratch {
    pub fn new() -> Self {
        Self { activation: Zeroizing::new([0; ACTIVATION_BYTES]), card: Zeroizing::new([0; MAX_BYTES + 1]) }
    }
}

impl Default for Scratch {
    fn default() -> Self {
        Self::new()
    }
}

/// The saved setup. `Err` is the word that stands in for an origin.
pub struct SavedHub {
    status: &'static str,
    origin: Result<Origin, &'static str>,
}

struct CardReport<'a> {
    probe: &'static str,
    size: Option<i64>,
    purpose: &'static str,
    stray: &'static str,
    origin: &'a str,
}

impl fmt::Display for SavedHub {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        let origin = match &self.origin {
            Ok(origin) => origin.as_str(),
            Err(word) => word,
        };
        write!(out, "part=hub version=1 status={} origin={origin}", self.status)
    }
}

impl fmt::Display for CardReport<'_> {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "part=card version=1 probe={} size=", self.probe)?;
        match self.size {
            Some(size) => write!(out, "{size}")?,
            None => out.write_str("none")?,
        }
        write!(out, " purpose={} stray={} origin={}", self.purpose, self.stray, self.origin)
    }
}

/// The status word shared by `HUBSTATE` and the setup trace.
pub fn status_word(status: Status) -> &'static str {
    match status {
        Status::Off => "off",
        Status::Bootstrap => "bootstrap",
        Status::Joining => "joining",
        Status::Pending { .. } => "pending",
        Status::Active { enabled: true } => "active",
        Status::Active { enabled: false } => "disabled",
        Status::Newer => "newer",
    }
}

/// The setup file word shared by `HUBSTATE` and the setup trace.
pub fn card_word(read: &Result<Setup<'_>, ReadError>) -> &'static str {
    match read {
        Ok(_) => "ok",
        Err(ReadError::Missing) => "missing",
        Err(ReadError::Invalid) => "invalid",
        Err(ReadError::Card) => "card_error",
    }
}

impl SavedHub {
    /// A damaged or failed read, which the setup itself treats as off.
    pub const UNREADABLE: Self = Self { status: "unreadable", origin: Err("none") };

    /// For a reading boot: the status alone. It takes no key, so it cannot decrypt.
    pub fn read_status(journal: &mut impl Journal, scratch: &mut Scratch) -> Self {
        let bytes = &mut scratch.activation[..MAX_JOURNAL];
        let status = match journal.load(bytes) {
            JournalLoad::Loaded(len) => bytes.get(..len).and_then(decode_status).map(|(status, _)| status),
            JournalLoad::Empty => Some(Status::Off),
            JournalLoad::Newer => Some(Status::Newer),
            JournalLoad::Corrupt | JournalLoad::Failed => None,
        };
        status.map_or(Self::UNREADABLE, |status| Self {
            status: status_word(status),
            origin: Err(if connects(status) { "sealed" } else { "none" }),
        })
    }

    /// For an update boot, before its radio starts: the origin too, or `sealed`
    /// when the saved credentials do not open.
    pub fn open(journal: impl Journal, key: impl SealingKey, scratch: &mut Scratch) -> Self {
        let (mut activation, restored) = Activation::restore_in(journal, key, &mut *scratch.activation);
        if matches!(restored, Restored::Corrupt | Restored::Unreadable) {
            return Self::UNREADABLE;
        }
        let opened = match activation.status() {
            Status::Bootstrap => activation.open_bootstrap(),
            Status::Joining => activation.open_joining(),
            _ => activation.open(),
        };
        // Opening can find that newer firmware sealed the credentials.
        let status = activation.status();
        let origin = match opened {
            _ if !connects(status) => Err("none"),
            Ok(credentials) => Ok(credentials.origin),
            Err(_) => Err("sealed"),
        };
        Self { status: status_word(status), origin }
    }
}

/// Whether Sync or Set up would use the saved origin.
fn connects(status: Status) -> bool {
    status.may_connect() || matches!(status, Status::Bootstrap | Status::Joining)
}

/// The card did not mount, so nothing is known of the setup file.
pub fn write_unreadable_card(out: &mut dyn Write) -> fmt::Result {
    let (probe, stray) = ("card_error", "unreadable");
    write!(out, "{}", CardReport { probe, size: None, purpose: "none", stray, origin: "none" })
}

/// The setup file, judged by the same reader that setup uses.
pub fn write_card(native: &mut impl Native, scratch: &mut Scratch, out: &mut dyn Write) -> fmt::Result {
    let size = native.stat_cstr(CARD_PATH, true).ok().map(|info| info.size);
    let stray = match native.stat_cstr(STRAY_PATH, true) {
        Ok(_) => "yes",
        Err(Error::Missing) => "no",
        Err(_) => "unreadable",
    };
    let read = hub_setup::read_card(native, &mut scratch.card);
    let (purpose, origin) = match &read {
        Ok(setup) if setup.purpose() == Purpose::First => ("first", setup.origin()),
        Ok(setup) => ("join", setup.origin()),
        Err(_) => ("none", "none"),
    };
    let probe = card_word(&read);
    write!(out, "{}", CardReport { probe, size, purpose, stray, origin })
}
