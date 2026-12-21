// SPDX-License-Identifier: MIT

//! Durable reader preferences store over NVS.
//! NVS is the fixed device-settings authority; State is consulted only for
//! the first orientation choice. Each record is published after verification.
use crate::nvs::{self, NvsBlobBackend};
use newt_core::durable::{Backend, BlobRead, Commit, DurableWrite, Load, ReadingFontCodec, RecordStore, StorageOpen};
use newt_core::preferences::{BYTES, Orientation, Preferences, ReadingFont, ViewSettings};
use newt_core::preferences_store::{NAMESPACE, PreferencesStore, StoreError};
use newt_core::reading_stats_store::StatsBackend;

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum SaveResult { Saved, NotSaved, NotConfirmed }

impl SaveResult {
    fn unverified(rejected: bool) -> Self {
        if rejected { Self::NotSaved } else { Self::NotConfirmed }
    }
}

pub struct SettingsSave {
    font: SaveResult,
    view: SaveResult,
}

impl SettingsSave {
    pub fn confirmed(&self) -> bool {
        self.font == SaveResult::Saved && self.view == SaveResult::Saved
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CardHistory {
    Unknown,
    New,
    RanNewt,
}

/// The real State folder and legacy history namespaces, including failures.
pub fn card_history<B: StatsBackend>(store: &mut B, folder: StorageOpen) -> CardHistory {
    match folder {
        StorageOpen::Opened => return CardHistory::RanNewt,
        StorageOpen::Missing => {}
        _ => return CardHistory::Unknown,
    }
    for name in ["newt_seen", "newt_selected", "newt_resume"] {
        let opened = store.begin(name, true);
        store.end();
        if opened == StorageOpen::Opened {
            return CardHistory::RanNewt;
        }
        if opened != StorageOpen::Missing || store.reading_state_unavailable() {
            return CardHistory::Unknown;
        }
    }
    CardHistory::New
}

/// The boot's published preference record and its frozen write gate.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct ReaderPreferences {
    settings: ViewSettings,
    writable: bool,
    orientation_pending: bool,
    unavailable: bool,
    font_state: FontState,
    #[cfg(feature = "a4")]
    pub(crate) view_restored: bool,
    /// First Breath's once-only guard: this boot found newt_prefs empty (the
    /// device never kept a Newt preference) and confirmed its first record, the
    /// default orientation, before any welcome shows. A refused save leaves it
    /// false, since nothing would then keep the next boot from greeting again.
    #[cfg(feature = "a4")]
    pub(crate) first_install: bool,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum FontState {
    #[default]
    Confirmed,
    UnreadableAtBoot,
    // A later Reading settings Save can verify the face it intends to use.
    UnconfirmedSave,
}

impl ReaderPreferences {
    /// Called by the real Home startup before its clock boot read. Resetting
    /// defaults here prevents stale component state becoming boot authority.
    pub fn restore<N: nvs::Native>(&mut self, native: &mut N) -> Option<StoreError> {
        *self = Self::default();
        let mut backend = PreferencesBackend::new(native);
        let loaded = match PreferencesStore::new(&mut backend).load() {
            Ok(value) => {
                self.settings = value.settings;
                self.writable = true;
                None
            }
            Err(StoreError::Empty) => {
                self.writable = true;
                self.orientation_pending = true;
                Some(StoreError::Empty)
            }
            Err(error) => {
                self.unavailable = true;
                Some(error)
            }
        };
        #[cfg(feature = "a4")]
        { self.view_restored = loaded.is_none(); }
        self.restore_font(native);
        loaded
    }

    #[inline(never)]
    fn restore_font<N: nvs::Native>(&mut self, native: &mut N) {
        let mut backend = NvsBlobBackend::new(native);
        let font = RecordStore::<_, ReadingFontCodec, 20>::new(&mut backend).load();
        #[cfg(feature = "a4")]
        { self.view_restored &= matches!(font, Load::Loaded(_) | Load::Empty); }
        match font {
            Load::Loaded(value) => {
                self.settings.font = ReadingFont::from_byte(value as u8).unwrap_or_default();
            }
            Load::Empty | Load::Corrupt => {}
            Load::Failed | Load::Ambiguous => self.font_state = FontState::UnreadableAtBoot,
        }
    }

    pub fn settings(&self) -> ViewSettings {
        self.settings
    }
    pub fn writable(&self) -> bool {
        self.writable
    }
    pub fn orientation_pending(&self) -> bool {
        self.orientation_pending
    }
    pub fn unavailable(&self) -> bool {
        self.unavailable
    }

    /// Unknown history defers without a write. Otherwise the pending choice
    /// retires even when its commit is unconfirmed, keeping the history's
    /// default active for this boot.
    pub fn choose_orientation<N: nvs::Native>(
        &mut self,
        native: &mut N,
        history: CardHistory,
    ) -> Option<bool> {
        if !self.orientation_pending || history == CardHistory::Unknown {
            return None;
        }
        let orientation = if history == CardHistory::New {
            Orientation::DEVICE_DEFAULT
        } else {
            // Cards that already ran Newt without newt_prefs keep the prior default.
            Orientation::LandscapeCcw
        };
        self.settings.orientation = orientation;
        let saved = self.save_explicit_orientation(native, orientation);
        self.orientation_pending = false;
        // Only a boot that found newt_prefs empty chooses its orientation.
        #[cfg(feature = "a4")]
        { self.first_install = saved; }
        Some(saved)
    }

    /// Save an explicit Quick Start orientation choice; retire the default
    /// only after a verified commit.
    pub fn save_explicit_orientation<N: nvs::Native>(
        &mut self,
        native: &mut N,
        orientation: Orientation,
    ) -> bool {
        let mut settings = self.settings;
        settings.orientation = orientation;
        self.save_choice(native, settings, true, false) == SaveResult::Saved
    }

    /// An unreadable boot font requires an explicit, verified font choice
    /// before the view record can change.
    pub fn save<N: nvs::Native>(&mut self, native: &mut N, settings: ViewSettings) -> SettingsSave {
        let font_changed = settings.font != self.settings.font;
        if !self.writable || (self.font_state == FontState::UnreadableAtBoot && !font_changed) {
            self.unavailable = true;
            return SettingsSave { font: SaveResult::NotConfirmed, view: SaveResult::NotConfirmed };
        }
        let font = if self.font_state != FontState::Confirmed || font_changed {
            self.save_font(native, settings.font)
        } else {
            SaveResult::Saved
        };
        let view = if self.font_state == FontState::UnreadableAtBoot {
            SaveResult::NotConfirmed
        } else if self.orientation_pending && settings.orientation == self.settings.orientation {
            SaveResult::NotSaved
        } else {
            self.save_view(native, settings)
        };
        if view == SaveResult::Saved { self.orientation_pending = false; }
        let result = SettingsSave { font, view };
        self.unavailable = !result.confirmed();
        result
    }

    /// Only this item's record participates.
    pub fn save_choice<N: nvs::Native>(&mut self, native: &mut N, settings: ViewSettings,
        orientation: bool, font: bool) -> SaveResult {
        let result = if font {
            self.save_font(native, settings.font)
        } else if !orientation && self.orientation_pending {
            SaveResult::NotSaved
        } else {
            self.save_view(native, settings)
        };
        self.unavailable = result != SaveResult::Saved;
        if orientation && result == SaveResult::Saved { self.orientation_pending = false; }
        result
    }

    fn save_view<N: nvs::Native>(&mut self, native: &mut N, settings: ViewSettings) -> SaveResult {
        if !self.writable { return SaveResult::NotConfirmed; }
        let mut proposed = Preferences {
            settings: ViewSettings { font: ReadingFont::Lexend, ..settings },
            sequence: 0,
        };
        let mut backend = PreferencesBackend::new(native);
        if PreferencesStore::new(&mut backend)
            .save(&mut proposed)
            .is_err()
        {
            return SaveResult::unverified(backend.inner.write_rejected());
        }
        proposed.settings.font = self.settings.font;
        self.settings = proposed.settings;
        SaveResult::Saved
    }

    #[inline(never)]
    fn save_font<N: nvs::Native>(&mut self, native: &mut N, font: ReadingFont) -> SaveResult {
        let mut backend = NvsBlobBackend::new(native);
        if RecordStore::<_, ReadingFontCodec, 20>::new(&mut backend).save(font as u32) == Commit::Saved {
            self.settings.font = font;
            self.font_state = FontState::Confirmed;
            SaveResult::Saved
        } else {
            if self.font_state != FontState::UnreadableAtBoot {
                self.font_state = FontState::UnconfirmedSave;
            }
            SaveResult::unverified(backend.write_rejected())
        }
    }
}

/// Same namespace, keys, readonly and extent checks as the frozen NVS port.
struct PreferencesBackend<'a, N: nvs::Native> {
    inner: NvsBlobBackend<'a, N>,
    readonly: bool,
}
impl<'a, N: nvs::Native> PreferencesBackend<'a, N> {
    fn new(native: &'a mut N) -> Self {
        Self {
            inner: NvsBlobBackend::new(native),
            readonly: true,
        }
    }
}
fn allowed(key: &str) -> bool {
    matches!(key, "slot0" | "slot1")
}
impl<N: nvs::Native> Backend for PreferencesBackend<'_, N> {
    fn begin(&mut self, name: &str, readonly: bool) -> StorageOpen {
        if name != NAMESPACE {
            return StorageOpen::Failed;
        }
        self.readonly = readonly;
        self.inner.begin(NAMESPACE, readonly)
    }
    fn end(&mut self) {
        self.inner.end();
        self.readonly = true;
    }
    fn read_blob(&mut self, key: &str, out: &mut [u8]) -> BlobRead {
        if !allowed(key) || !(8..=BYTES).contains(&out.len()) {
            return BlobRead::Failed;
        }
        self.inner.read_blob(key, out)
    }
    fn put_bytes(&mut self, permit: DurableWrite, key: &str, bytes: &[u8]) -> usize {
        if self.readonly || !allowed(key) || bytes.len() != BYTES {
            return 0;
        }
        self.inner.put_bytes(permit, key, bytes)
    }
    fn readback_durable(&self) -> bool {
        self.inner.readback_durable()
    }
}
