//! RTC v8 retained sleep record policy.
//! MIT; see LICENSE. No RTC access, allocation, or durable authority.
#![forbid(unsafe_code)]

use newt_core::app::{AppState, Screen};
use newt_core::preferences::{Orientation, PACKED_SETTINGS, ViewSettings};
use newt_core::progress::{Locator, Progress};

pub const MAGIC: u32 = 0x4e57_5433;
pub const VERSION: u32 = 8;
pub const WORDS: usize = 17;
pub const BYTES: usize = 68;

/// Cold RTC remains primitive words until validation succeeds. The acquisition
/// boundary must supply initialized words: repr(C) never licenses reading
/// uninitialized Rust memory. Actual RTC acquisition belongs to native wiring.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SleepRecord {
    pub magic: u32,
    pub version: u32,
    pub resume_screen: u32,
    pub book_low: u32,
    pub book_high: u32,
    pub spine: u32,
    pub character: u32,
    pub rejected_sleep: u32,
    pub reader_settings: u32,
    pub sequence: u32,
    pub active_low: u32,
    pub active_high: u32,
    pub forward_pages: u32,
    pub qualified_sessions: u32,
    pub checkpoint_saved: u32,
    pub recovery: u32,
    pub checksum: u32,
}
const _: () = assert!(core::mem::size_of::<SleepRecord>() == BYTES);
const _: () = assert!(core::mem::offset_of!(SleepRecord, rejected_sleep) == 28);
const _: () = assert!(core::mem::offset_of!(SleepRecord, checksum) == 64);

impl SleepRecord {
    pub const fn from_words(w: [u32; WORDS]) -> Self {
        Self {
            magic: w[0],
            version: w[1],
            resume_screen: w[2],
            book_low: w[3],
            book_high: w[4],
            spine: w[5],
            character: w[6],
            rejected_sleep: w[7],
            reader_settings: w[8],
            sequence: w[9],
            active_low: w[10],
            active_high: w[11],
            forward_pages: w[12],
            qualified_sessions: w[13],
            checkpoint_saved: w[14],
            recovery: w[15],
            checksum: w[16],
        }
    }
    #[cfg_attr(feature = "hub", inline(always))]
    pub const fn words(&self) -> [u32; WORDS] {
        [
            self.magic,
            self.version,
            self.resume_screen,
            self.book_low,
            self.book_high,
            self.spine,
            self.character,
            self.rejected_sleep,
            self.reader_settings,
            self.sequence,
            self.active_low,
            self.active_high,
            self.forward_pages,
            self.qualified_sessions,
            self.checkpoint_saved,
            self.recovery,
            self.checksum,
        ]
    }
    pub fn checksum(&self) -> u32 {
        let mut hash = 2_166_136_261u32;
        // Word-FNV, not byte-FNV; excludes magic and the checksum itself.
        for word in &self.words()[1..16] {
            hash = (hash ^ word).wrapping_mul(16_777_619);
        }
        hash
    }
    /// Bit 4: the SD selection's card commit was still owed at sleep. The
    /// wake keeps the warm choice over the card's only while the card still
    /// holds that book.
    pub const SELECTION_PENDING: u32 = 1 << 4;
    pub const ATTEMPTED_SHIFT: u32 = 5;
    pub const MAX_ATTEMPTED_DELTA: u32 = u32::MAX >> Self::ATTEMPTED_SHIFT;
    const FLAG_BITS: u32 = (1 << Self::ATTEMPTED_SHIFT) - 1;

    /// Bits 2/3 preserve uncertainty, bit 4 is SELECTION_PENDING; bits 5..=31
    /// carry the attempted-sequence delta for unconfirmed book/recovery
    /// records; low-bit value 3 is rejected.
    pub const fn recovery_kind(&self) -> Option<Recovery> {
        match self.recovery & 3 {
            0 => Some(Recovery::Ordinary),
            1 => Some(Recovery::PendingExact),
            2 => Some(Recovery::PendingAnchor),
            _ => None,
        }
    }
    pub const fn selection_pending(&self) -> bool {
        self.recovery & Self::SELECTION_PENDING != 0
    }
    /// An ordinary Home record carries the route, save notices and selection
    /// state only.
    pub(crate) fn retains_book(&self) -> bool {
        self.resume_screen == Screen::EpubReading as u32
            || self.recovery_kind() != Some(Recovery::Ordinary)
    }
    /// Highest durable sequence this retained candidate's session attempted to
    /// write (confirmed or not). Confirmed records carry no pending attempts.
    pub const fn attempted_sequence(&self) -> u32 {
        if self.checkpoint_saved != 0 {
            self.sequence
        } else {
            self.sequence
                .wrapping_add(self.recovery >> Self::ATTEMPTED_SHIFT)
        }
    }
    /// Pack the attempted-sequence delta into bits 5..=31 of `recovery` for an
    /// unconfirmed book/recovery record without growing the 68-byte RTC record.
    pub fn stamp_attempted(&mut self, attempted_sequence: u32) {
        let delta = if !self.retains_book() || self.checkpoint_saved != 0 {
            0
        } else {
            let forward = attempted_sequence.wrapping_sub(self.sequence);
            if forward < 0x8000_0000 {
                // >134M unconfirmed advances is unreachable in practice; saturation caps delta at 2^27-1, understating higher attempts instead of wrapping.
                forward.min(Self::MAX_ATTEMPTED_DELTA)
            } else {
                0
            }
        };
        self.recovery = (self.recovery & Self::FLAG_BITS) | (delta << Self::ATTEMPTED_SHIFT);
        self.checksum = self.checksum();
    }
    /// Raw discriminator bit; does not authenticate a cold record.
    pub const fn is_sd(&self) -> bool {
        self.reader_settings & 4 != 0
    }
    /// The reader settings in the packed word; bits 2 and 3 are this record's own.
    pub fn reader_view(&self) -> Option<ViewSettings> {
        ViewSettings::unpacked(self.reader_settings)
    }
    /// The orientation wake diagnostics report for a reopened book: the
    /// durable target's when boot used it, else the one packed here.
    pub fn wake_orientation(&self, durable: Option<ViewSettings>) -> Option<Orientation> {
        durable.or_else(|| self.reader_view()).map(|settings| settings.orientation)
    }
    pub const fn progress(&self) -> Progress {
        Progress {
            sequence: self.sequence,
            counting_model: 0,
            session_milliseconds: 0,
            book: join_words(self.book_low, self.book_high),
            locator: Locator {
                spine: self.spine,
                character: self.character,
            },
            active_milliseconds: join_words(self.active_low, self.active_high),
            forward_pages: self.forward_pages,
            qualified_sessions: self.qualified_sessions,
        }
    }
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Valid,
    Missing,
    Version,
    Checksum,
    ScreenRange,
    BookIdentity,
    SettingsRange,
    EntryRange,
    Reserved,
}
impl Status {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Valid => "valid",
            Self::Missing => "missing",
            Self::Version => "version",
            Self::Checksum => "checksum",
            Self::ScreenRange => "screen-range",
            Self::BookIdentity => "book-identity",
            Self::SettingsRange => "settings-range",
            Self::EntryRange => "sleep-entry-range",
            Self::Reserved => "reserved",
        }
    }
}
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Boot {
    OtherReset,
    DeepSleepWake,
    AbortedSleepRestart,
}
#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Recovery {
    Ordinary,
    PendingExact,
    PendingAnchor,
}

pub const fn join_words(low: u32, high: u32) -> u64 {
    ((high as u64) << 32) | low as u64
}

#[inline(never)]
pub fn stamp_rejection(retained: &mut SleepRecord) {
    retained.rejected_sleep = 1;
    retained.checksum = retained.checksum();
}

pub fn classify_boot(deep_wake: bool, software_reset: bool, record: &SleepRecord) -> Boot {
    if deep_wake {
        return Boot::DeepSleepWake;
    }
    if software_reset
        && record.magic == MAGIC
        && record.version == VERSION
        && record.rejected_sleep == 1
        && record.checksum == record.checksum()
    {
        return Boot::AbortedSleepRestart;
    }
    Boot::OtherReset
}

/// A validated warm selection can own newer pending progress than the card.
/// Source bytes still require verification before any reader publication.
pub fn retained_selection(snapshot: &BootSnapshot, identity: &newt_core::sd_resume::SdResumeRecord) -> bool {
    identity.valid()
        && classify_boot(snapshot.deep_wake, snapshot.software_reset, &snapshot.record) != Boot::OtherReset
        && validate(&snapshot.record, identity.book_id(), true) == Status::Valid
}

pub fn make_record(
    state: &AppState,
    progress: Option<&Progress>,
    settings: ViewSettings,
    checkpoint_saved: bool,
    recovery: Recovery,
    sd_source: bool,
) -> SleepRecord {
    let destination = if state.screen == Screen::Sleeping {
        state.resume_screen
    } else {
        state.screen
    };
    let mut record = SleepRecord {
        version: VERSION,
        resume_screen: Screen::Home as u32,
        recovery: recovery as u32,
        ..SleepRecord::default()
    };
    if destination == Screen::EpubReading || recovery != Recovery::Ordinary {
        if let Some(progress) = progress.filter(|progress| progress.book != 0) {
            if destination == Screen::EpubReading {
                record.resume_screen = Screen::EpubReading as u32;
            }
            record.book_low = progress.book as u32;
            record.book_high = (progress.book >> 32) as u32;
            record.spine = progress.locator.spine;
            record.character = progress.locator.character;
            record.reader_settings = settings.packed() | (u32::from(sd_source) << 2);
            record.sequence = progress.sequence;
            record.active_low = progress.active_milliseconds as u32;
            record.active_high = (progress.active_milliseconds >> 32) as u32;
            record.forward_pages = progress.forward_pages;
            record.qualified_sessions = progress.qualified_sessions;
            record.checkpoint_saved = u32::from(checkpoint_saved);
        }
    }
    record.checksum = record.checksum();
    record.magic = MAGIC;
    record
}

pub fn validate(record: &SleepRecord, expected_book: u64, expected_sd_source: bool) -> Status {
    if record.magic != MAGIC {
        return Status::Missing;
    }
    if record.version != VERSION {
        return Status::Version;
    }
    if record.checksum != record.checksum() {
        return Status::Checksum;
    }
    if record.resume_screen != Screen::Home as u32
        && record.resume_screen != Screen::EpubReading as u32
    {
        return Status::ScreenRange;
    }
    if record.rejected_sleep > 1 || record.checkpoint_saved > 1 {
        return Status::EntryRange;
    }
    if record.recovery_kind().is_none() {
        return Status::Reserved;
    }
    if !record.retains_book() {
        if record.recovery & !SleepRecord::FLAG_BITS != 0
            || record.book_low != 0
            || record.book_high != 0
            || record.spine != 0
            || record.character != 0
            || record.reader_settings != 0
            || record.sequence != 0
            || record.active_low != 0
            || record.active_high != 0
            || record.forward_pages != 0
            || record.qualified_sessions != 0
            || record.checkpoint_saved != 0
        {
            return Status::Reserved;
        }
    } else {
        if record.checkpoint_saved != 0 && record.recovery & !SleepRecord::FLAG_BITS != 0 {
            return Status::Reserved;
        }
        if expected_book == 0
            || join_words(record.book_low, record.book_high) != expected_book
            || record.is_sd() != expected_sd_source
        {
            return Status::BookIdentity;
        }
        // Bit 2 is the SD source; the rest are the shared packed settings.
        if record.reader_settings & !(PACKED_SETTINGS | 4) != 0
            || record.reader_view().is_none()
        {
            return Status::SettingsRange;
        }
    }
    Status::Valid
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RestoreExpectation {
    pub book: u64,
    pub sd_source: bool,
    pub durable_present: bool,
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Restored {
    None,
    Retained,
    DurableProgress,
}
impl Restored {
    pub const fn restored(self) -> bool {
        !matches!(self, Self::None)
    }
    pub const fn durable_progress(self) -> bool {
        matches!(self, Self::DurableProgress)
    }
}

/// Every failure preserves all outputs; Home leaves optional book outputs alone.
/// When `expected.durable_present` is true, `*progress` holds the loaded
/// durable record and is preserved whenever it supersedes `record`'s position.
pub fn restore(
    record: &SleepRecord,
    state: &mut AppState,
    progress: Option<&mut Progress>,
    settings: Option<&mut ViewSettings>,
    expected: RestoreExpectation,
) -> Restored {
    if validate(record, expected.book, expected.sd_source) != Status::Valid {
        return Restored::None;
    }
    let mut durable_progress = false;
    if record.retains_book() {
        let (Some(progress), Some(settings), Some(view)) =
            (progress, settings, record.reader_view()) else {
            return Restored::None;
        };
        let retained = record.progress();
        if expected.durable_present
            && progress.supersedes(&retained, record.checkpoint_saved != 0, record.attempted_sequence())
        {
            durable_progress = true;
        } else {
            let model = if expected.durable_present && progress.same_checkpoint(&retained) {
                progress.counting_model
            } else {
                0
            };
            *progress = Progress { counting_model: model, ..retained };
        }
        *settings = view;
    }
    let screen = if record.resume_screen == Screen::Home as u32 {
        Screen::Home
    } else {
        Screen::EpubReading
    };
    *state = AppState {
        screen,
        resume_screen: screen,
        ..AppState::default()
    };
    if durable_progress {
        Restored::DurableProgress
    } else {
        Restored::Retained
    }
}

pub fn restore_on_boot(
    boot: Boot,
    record: &SleepRecord,
    state: &mut AppState,
    progress: Option<&mut Progress>,
    settings: Option<&mut ViewSettings>,
    expected: RestoreExpectation,
) -> Restored {
    if boot == Boot::OtherReset {
        return Restored::None;
    }
    restore(record, state, progress, settings, expected)
}

/// Caller supplies observations from its SDK boundary; this module reads no hardware.
#[derive(Clone, Copy, Debug)]
pub struct BootSnapshot {
    pub record: SleepRecord,
    pub reset: u32,
    pub cause: u32,
    pub deep_wake: bool,
    pub software_reset: bool,
    pub gpio_wake: bool,
    /// Back from the Hub network boot: reopen as a power-on boot would.
    #[cfg(feature = "hub")]
    pub hub_return: bool,
    /// One-shot Sync feedback carried across the return restart.
    #[cfg(feature = "hub")]
    pub hub_result: newt_core::update_mode_request::HubSyncResult,
    /// Done on a Settings Sync screen: start in Settings, not Home.
    #[cfg(feature = "hub")]
    pub hub_settings: bool,
}
impl BootSnapshot {
    /// Why this boot happened, for Diagnostics: ESP-IDF's esp_reset_reason_t,
    /// whether or not anything resumed.
    pub fn reason(&self) -> &'static str {
        match self.reset {
            _ if classify_boot(self.deep_wake, self.software_reset, &self.record) == Boot::AbortedSleepRestart =>
                "sleep entry rejected",
            _ if self.deep_wake => if self.gpio_wake { "power-button wake" } else { "deep-sleep wake" },
            1 => "power-on",
            3 => "restart",
            4 | 15 => "panic reset",
            5..=7 => "watchdog reset",
            9 => "brownout reset",
            14 => "power-glitch reset",
            _ => "other reset",
        }
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BootReport {
    pub reset: u32,
    pub cause: u32,
    pub status: Status,
    pub requested: u32,
    pub restored: bool,
    pub durable_progress: bool,
    pub checkpoint_saved: bool,
}
/// Portable restoreSleepBoot semantics, including unconditional one-shot consumption.
/// Logging and reset/cause acquisition are pending.
pub fn restore_boot(
    snapshot: &BootSnapshot,
    retained: &mut SleepRecord,
    state: &mut AppState,
    progress: Option<&mut Progress>,
    settings: Option<&mut ViewSettings>,
    expected: RestoreExpectation,
) -> BootReport {
    let eligibility = classify_boot(
        snapshot.deep_wake,
        snapshot.software_reset,
        &snapshot.record,
    );
    let status = validate(&snapshot.record, expected.book, expected.sd_source);
    let outcome = restore_on_boot(
        eligibility,
        &snapshot.record,
        state,
        progress,
        settings,
        expected,
    );
    let restored = outcome.restored();
    let durable_progress = outcome.durable_progress();
    retained.magic = 0;
    BootReport {
        reset: snapshot.reset,
        cause: snapshot.cause,
        status,
        requested: snapshot.record.resume_screen,
        restored,
        durable_progress,
        checkpoint_saved: status == Status::Valid
            && (snapshot.record.checkpoint_saved == 1 || durable_progress),
    }
}
