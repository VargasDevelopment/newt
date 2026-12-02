// SPDX-License-Identifier: MIT

//! Durable reader preferences store over NVS.
//! NVS is the fixed device-settings authority; State is consulted only for
//! the first orientation choice. A failed save never publishes its draft.
use crate::nvs::{self, NvsBlobBackend};
use newt_core::durable::{self, Backend, BlobRead, Commit, DurableWrite, ReadingFontCodec, RecordStore, StorageOpen};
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
    font_unconfirmed: bool,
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
        let value = durable::restore::<_, ReadingFontCodec, 20>(&mut NvsBlobBackend::new(native), 0);
        self.value.settings.font = ReadingFont::from_byte(value as u8).unwrap_or_default();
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

    /// Verify the legacy settings first, then the font. Publish the complete
    /// draft only after both are confirmed. A failure can leave durable writes.
    pub fn save<N: nvs::Native>(&mut self, native: &mut N, settings: ViewSettings) -> bool {
        if !self.writable {
            self.unavailable = true;
            return false;
        }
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
            return false;
        }
        if !self.save_font(native, settings.font) {
            self.unavailable = true;
            return false;
        }
        proposed.settings.font = settings.font;
        self.value = proposed;
        self.unavailable = false;
        true
    }

    #[inline(never)]
    fn save_font<N: nvs::Native>(&mut self, native: &mut N, font: ReadingFont) -> bool {
        // An unconfirmed write may have landed. Verify an explicit return to
        // the live choice too, so a cancelled draft cannot reappear at boot.
        if font != self.value.settings.font || self.font_unconfirmed {
            let mut backend = NvsBlobBackend::new(native);
            self.font_unconfirmed = RecordStore::<_, ReadingFontCodec, 20>::new(&mut backend)
                .save(font as u32) != Commit::Saved;
        }
        !self.font_unconfirmed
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
