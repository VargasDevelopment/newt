// SPDX-License-Identifier: MIT

//! Durable reader preferences store over NVS.
//! NVS is the fixed device-settings authority; State is consulted only for
//! the first orientation choice. A failed save never publishes its draft.
use crate::nvs::{self, NvsBlobBackend};

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum SaveResult { Saved, NotSaved, NotConfirmed }

impl SaveResult {
    fn unverified(rejected: bool) -> Self {
        if rejected { Self::NotSaved } else { Self::NotConfirmed }
    }
}
use newt_core::durable::{Backend, BlobRead, Commit, DurableWrite, Load, ReadingFontCodec, RecordStore, StorageOpen};
use newt_core::preferences::{BYTES, Orientation, Preferences, ReadingFont, ViewSettings};
use newt_core::preferences_store::{NAMESPACE, PreferencesStore, StoreError};
use newt_core::reading_stats_store::StatsBackend;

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
    value: Preferences,
    writable: bool,
    orientation_pending: bool,
    unavailable: bool,
    font_state: FontState,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum FontState {
    #[default]
    Confirmed,
    UnreadableAtBoot,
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
                self.value = value;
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
        self.restore_font(native);
        loaded
    }

    #[inline(never)]
    fn restore_font<N: nvs::Native>(&mut self, native: &mut N) {
        let mut backend = NvsBlobBackend::new(native);
        match RecordStore::<_, ReadingFontCodec, 20>::new(&mut backend).load() {
            Load::Loaded(value) => {
                self.value.settings.font = ReadingFont::from_byte(value as u8).unwrap_or_default();
            }
            Load::Empty | Load::Corrupt => {}
            Load::Failed | Load::Ambiguous => self.font_state = FontState::UnreadableAtBoot,
        }
    }

    pub fn settings(&self) -> ViewSettings {
        self.value.settings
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
    /// retires even when its commit is unconfirmed, retaining runtime defaults.
    pub fn choose_orientation<N: nvs::Native>(
        &mut self,
        native: &mut N,
        history: CardHistory,
    ) -> Option<bool> {
        if !self.orientation_pending || history == CardHistory::Unknown {
            return None;
        }
        let mut settings = self.value.settings;
        settings.orientation = if history == CardHistory::New {
            Orientation::Portrait
        } else {
            Orientation::LandscapeCcw
        };
        let saved = self.save(native, settings);
        self.orientation_pending = false;
        Some(saved)
    }

    /// Save an explicit Quick Start orientation choice; retire the default
    /// only after a verified commit.
    pub fn save_explicit_orientation<N: nvs::Native>(
        &mut self,
        native: &mut N,
        orientation: Orientation,
    ) -> bool {
        let mut settings = self.value.settings;
        settings.orientation = orientation;
        let saved = self.save(native, settings);
        if saved {
            self.orientation_pending = false;
        }
        saved
    }

    /// All NWTP writes verify the font here before touching the view record.
    /// A later NWTP failure leaves the draft unconfirmed.
    pub fn save<N: nvs::Native>(&mut self, native: &mut N, settings: ViewSettings) -> bool {
        let font_changed = settings.font != self.value.settings.font;
        // The fallback face draws the page but cannot authorize a write.
        if self.font_state == FontState::UnreadableAtBoot && !font_changed {
            self.unavailable = true;
            return false;
        }
        let verify_font = self.font_state != FontState::Confirmed || font_changed;
        if !self.writable || (verify_font && self.save_font(native, settings.font) != SaveResult::Saved) {
            self.unavailable = true;
            return false;
        }
        let result = self.save_view(native, settings);
        if result == SaveResult::Saved { self.font_state = FontState::Confirmed; }
        result == SaveResult::Saved
    }

    /// Only this item's record participates. A later choice cannot retry an
    /// earlier unconfirmed font write under the old in-use font.
    pub(crate) fn save_choice<N: nvs::Native>(&mut self, native: &mut N, settings: ViewSettings,
        orientation: bool, font: bool) -> SaveResult {
        let result = if font {
            let result = self.save_font(native, settings.font);
            if result == SaveResult::Saved {
                self.value.settings.font = settings.font;
                self.font_state = FontState::Confirmed;
                self.unavailable = false;
            } else {
                self.unavailable = true;
            }
            result
        } else if self.writable {
            self.save_view(native, settings)
        } else {
            SaveResult::NotConfirmed
        };
        if orientation && result == SaveResult::Saved { self.orientation_pending = false; }
        result
    }

    fn save_view<N: nvs::Native>(&mut self, native: &mut N, settings: ViewSettings) -> SaveResult {
        let mut proposed = Preferences {
            settings: ViewSettings { font: ReadingFont::Lexend, ..settings },
            ..self.value
        };
        let mut backend = PreferencesBackend::new(native);
        if PreferencesStore::new(&mut backend)
            .save(&mut proposed)
            .is_err()
        {
            self.unavailable = true;
            return SaveResult::unverified(backend.inner.write_rejected());
        }
        proposed.settings.font = settings.font;
        self.value = proposed;
        self.unavailable = false;
        SaveResult::Saved
    }

    #[inline(never)]
    fn save_font<N: nvs::Native>(&mut self, native: &mut N, font: ReadingFont) -> SaveResult {
        // Keep uncertainty until both records are verified. A later NWTP
        // failure can still leave this write.
        if self.font_state != FontState::UnreadableAtBoot {
            self.font_state = FontState::UnconfirmedSave;
        }
        let mut backend = NvsBlobBackend::new(native);
        if RecordStore::<_, ReadingFontCodec, 20>::new(&mut backend).save(font as u32) == Commit::Saved {
            SaveResult::Saved
        } else {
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
