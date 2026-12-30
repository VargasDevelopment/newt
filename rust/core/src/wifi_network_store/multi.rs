// SPDX-License-Identifier: MIT
//! Indexed 8-network Wi-Fi storage primitives, per-index AAD binding, and
//! two-key NVS isolation (`newt_wifi/key` for index 0, `newt_wifi/extra` for
//! indices 1..=7). Allocation-free; single `RecordStore` monomorphization.
#![forbid(unsafe_code)]

use crate::durable::{
    Backend, BlobRead, Codec, Commit, DurableWrite, Load, RecordStore, SlotSnapshot, StorageOpen,
    commit_bytes,
};
use crate::reading_state_namespace::WIFI_EXTRA_NAMESPACES;
use crate::wire::{fnv1a, get32, put32};
use super::{BYTES, MAGIC, NAMESPACE, NONCE_BYTES, SEALED, SealedWifiNetwork, TAG, TAG_BYTES, VERSION};
use super::workflow::{KEY_NAME, KEY_NAMESPACE, KeyRegion, NativeWipe, Random, ScopedSecrets, Secret, WifiCommit, ports::BackendLoan};

#[path = "multi/ops.rs"]
pub mod ops;
#[path = "multi/stage.rs"]
pub mod stage;
#[path = "multi/forget.rs"]
pub mod forget;
#[cfg(test)]
#[path = "multi/tests.rs"]
mod tests;
#[cfg(test)]
#[path = "multi/security_tests.rs"]
mod security_tests;

pub const MAX_NETWORKS: usize = 8;
pub const EXTRA_KEY_NAME: &str = "extra";
/// High 16 bits of wire & AAD version word for indices 1..=7 (`0x0002_0001..=0x0002_0007`).
/// Index 0 remains exact v0.17.0 `VERSION = 1`.
pub const EXTRA_VERSION_MASK: u32 = 0x0002_0000;

/// Checked Wi-Fi network slot index in `0..8`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct WifiSlotIndex(u8);

impl WifiSlotIndex {
    pub const FIRST: Self = Self(0);
    pub const ALL: [Self; MAX_NETWORKS] = [
        Self(0), Self(1), Self(2), Self(3),
        Self(4), Self(5), Self(6), Self(7),
    ];

    pub const fn new(raw: u8) -> Option<Self> {
        if (raw as usize) < MAX_NETWORKS {
            Some(Self(raw))
        } else {
            None
        }
    }

    pub const fn as_u8(self) -> u8 { self.0 }
    pub const fn as_usize(self) -> usize { self.0 as usize }
    pub const fn is_primary(self) -> bool { self.0 == 0 }
    pub const fn is_extra(self) -> bool { self.0 != 0 }

    pub const fn key_slot(self) -> WifiKeySlot {
        if self.0 == 0 { WifiKeySlot::Primary } else { WifiKeySlot::Extra }
    }

    pub const fn namespace(self) -> &'static str {
        if self.0 == 0 {
            NAMESPACE
        } else {
            WIFI_EXTRA_NAMESPACES[(self.0 - 1) as usize]
        }
    }

    /// Wire & AAD version word: exact v0.17.0 `1` for index 0, `0x0002_0000 | index`
    /// for indices `1..=7`.
    pub const fn version_word(self) -> u32 {
        if self.0 == 0 { VERSION } else { EXTRA_VERSION_MASK | (self.0 as u32) }
    }

    pub const fn from_version_word(word: u32) -> Option<Self> {
        if word == VERSION {
            Some(Self(0))
        } else if (word & !0xFFFF) == EXTRA_VERSION_MASK {
            let raw = word & 0xFFFF;
            if raw >= 1 && (raw as usize) < MAX_NETWORKS {
                Some(Self(raw as u8))
            } else {
                None
            }
        } else {
            None
        }
    }
}

/// Independent 32-byte NVS keys inside `newt_wifi`:
/// - `Primary` (`newt_wifi/key`): exclusively index 0 (v0.17.0 rollback compatible).
/// - `Extra` (`newt_wifi/extra`): exclusively indices 1..=7.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum WifiKeySlot {
    Primary = 0,
    Extra = 1,
}

impl WifiKeySlot {
    pub const fn key_name(self) -> &'static str {
        match self {
            Self::Primary => KEY_NAME,
            Self::Extra => EXTRA_KEY_NAME,
        }
    }
}

/// Key read outcome distinguishing true absence from malformed length or I/O error.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum WifiKeyReadStatus {
    /// Exact 32-byte key read into caller's Secret.
    Present,
    /// Proven absent (`StorageOpen::Missing` or `BlobRead::Missing`).
    Missing,
    /// Blob exists with wrong byte length (`n != 32`); never regenerate over it.
    Malformed,
    /// Storage open or read failure; never regenerate over it.
    Failed,
}

/// Scoped NVS key backend supporting `newt_wifi/key` and `newt_wifi/extra`
/// independently without conflating erases across the two keys.
pub trait MultiWifiKeyBackend {
    fn backend(&mut self) -> &mut dyn Backend;
    fn erase_named_key(&mut self, key_name: &str) -> bool;
}

/// Card backend boundary that distinguishes genuine file absence, clean
/// post-create initialized-empty files, damaged files, unmounted media, and
/// card swaps across multi-step operations.
pub trait WifiCardBackend: Backend {
    /// Stable non-zero mount session token while the same mounted SD card stays
    /// continuously attached without removal or replacement; `None` if unmounted
    /// or if the medium does not provide mount-session continuity tracking.
    /// Must NOT close an active open transaction when called mid-transaction.
    fn card_session(&mut self) -> Option<u64>;
    /// True only when a mounted SD card positively confirms that `namespace`
    /// has NO file on disk. An unmounted card or a damaged file returns `false`.
    fn namespace_absent(&mut self, namespace: &str) -> bool;
    /// True only when a mounted SD card holds an intact NRS2 file for `namespace`
    /// whose `slot0` and `slot1` copies are all zero (power cut after file
    /// creation before any first payload commit).
    fn namespace_initialized_empty(&mut self, namespace: &str) -> bool;
    /// True only when the currently open SD transaction holds zero non-zero
    /// bytes across all `slot0`/`slot1` physical copy sectors (distinguishing
    /// clean empty files from torn outer `NRSK` copies inside a write transaction).
    fn active_copies_all_zero(&mut self) -> bool;
    /// Begin a transaction bound to `expected_session`: checks the mount session
    /// AFTER confirming the mount and BEFORE any `create` or `settle` mutates SD.
    fn begin_in_session(
        &mut self,
        namespace: &str,
        readonly: bool,
        expected_session: u64,
    ) -> StorageOpen {
        if self.card_session() != Some(expected_session) {
            return StorageOpen::Failed;
        }
        self.begin(namespace, readonly)
    }
}

/// Session-bound, torn-empty-checked `Backend` wrapper shared by both Wi-Fi
/// slot commits (`multi.rs`) and hint commits (`hint.rs`). Enforces:
/// 1) `card_session() == Some(expected_session)` before `begin`, after `begin`,
///    immediately before `put_bytes`, and immediately after `readback_bytes`;
/// 2) if both `slot0` and `slot1` read as `Missing` inside an open transaction,
///    requires `active_copies_all_zero()` so torn outer `NRSK` copies fail closed.
pub(super) struct SessionCardBackend<'a> {
    card: &'a mut dyn WifiCardBackend,
    expected_session: u64,
    wrote: &'a mut bool,
    session_lost: &'a mut bool,
    slot0_missing: bool,
    any_present: bool,
}

impl<'a> SessionCardBackend<'a> {
    pub(super) fn new(
        card: &'a mut dyn WifiCardBackend,
        expected_session: u64,
        wrote: &'a mut bool,
        session_lost: &'a mut bool,
    ) -> Self {
        Self {
            card,
            expected_session,
            wrote,
            session_lost,
            slot0_missing: false,
            any_present: false,
        }
    }

    fn check_session(&mut self) -> bool {
        if *self.session_lost || self.card.card_session() != Some(self.expected_session) {
            *self.session_lost = true;
            false
        } else {
            true
        }
    }
}

impl Backend for SessionCardBackend<'_> {
    fn begin(&mut self, namespace: &str, readonly: bool) -> StorageOpen {
        self.slot0_missing = false;
        self.any_present = false;
        if !self.check_session() {
            return StorageOpen::Failed;
        }
        let open = self.card.begin_in_session(namespace, readonly, self.expected_session);
        if open == StorageOpen::Opened && !self.check_session() {
            self.card.end();
            return StorageOpen::Failed;
        }
        open
    }

    fn end(&mut self) {
        self.card.end();
    }

    fn read_blob(&mut self, key: &str, output: &mut [u8]) -> BlobRead {
        let res = self.card.read_blob(key, output);
        match res {
            BlobRead::Present(_) => self.any_present = true,
            BlobRead::Missing => {
                if key == "slot0" {
                    self.slot0_missing = true;
                } else if key == "slot1" && self.slot0_missing && !self.any_present {
                    if !self.card.active_copies_all_zero() {
                        return BlobRead::Failed;
                    }
                }
            }
            BlobRead::Failed => {}
        }
        res
    }

    fn readback_bytes(&mut self, key: &str, expected: &[u8], output: &mut [u8]) -> BlobRead {
        let res = self.card.readback_bytes(key, expected, output);
        if !self.check_session() {
            return BlobRead::Failed;
        }
        res
    }

    fn put_bytes(&mut self, permit: DurableWrite, key: &str, bytes: &[u8]) -> usize {
        if !self.check_session() {
            return 0;
        }
        *self.wrote = true;
        self.card.put_bytes(permit, key, bytes)
    }

    fn readback_durable(&self) -> bool {
        !*self.session_lost && self.card.readback_durable()
    }
}

/// Sealed 146 B record bound to its expected `WifiSlotIndex`.
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct IndexedSealedWifi {
    pub index: WifiSlotIndex,
    pub sealed: SealedWifiNetwork,
}

impl IndexedSealedWifi {
    pub fn empty(index: WifiSlotIndex) -> Self {
        Self { index, sealed: SealedWifiNetwork::default() }
    }
}

/// Per-index 12-byte GCM AAD: `[MAGIC, version_word(index), kind]`.
/// Byte-for-byte identical to `WifiNetworkCodec::associated` when `index == 0`.
pub fn associated_for(index: WifiSlotIndex, network: bool) -> [u8; 12] {
    let mut header = [0; 12];
    put32(&mut header, 0, MAGIC);
    put32(&mut header, 4, index.version_word());
    put32(&mut header, 8, u32::from(network));
    header
}

/// Pure wire codec for the 146 B indexed Wi-Fi record format (`0..8`).
/// Does NOT implement `durable::Codec` publicly so external callers cannot pass
/// it directly to `RecordStore` and bypass per-slot namespace routing.
pub struct IndexedWifiCodec;

impl IndexedWifiCodec {
    pub fn known(bytes: &[u8]) -> bool {
        bytes.len() == BYTES
            && get32(bytes, 0) == MAGIC
            && WifiSlotIndex::from_version_word(get32(bytes, 4)).is_some()
    }

    pub fn decode_bytes(bytes: &[u8]) -> Option<IndexedSealedWifi> {
        if !Self::known(bytes) || get32(bytes, BYTES - 4) != fnv1a(&bytes[..BYTES - 4]) {
            return None;
        }
        let index = WifiSlotIndex::from_version_word(get32(bytes, 4))?;
        let kind = get32(bytes, 12);
        if kind > 1 {
            return None;
        }
        let mut sealed = SealedWifiNetwork { network: kind == 1, ..SealedWifiNetwork::default() };
        sealed.nonce.copy_from_slice(&bytes[SEALED..SEALED + NONCE_BYTES]);
        sealed.cipher.copy_from_slice(&bytes[SEALED + NONCE_BYTES..TAG]);
        sealed.tag.copy_from_slice(&bytes[TAG..TAG + TAG_BYTES]);
        if !sealed.network && sealed != SealedWifiNetwork::default() {
            return None;
        }
        Some(IndexedSealedWifi { index, sealed })
    }

    pub fn encode_bytes(value: IndexedSealedWifi, sequence: u32, bytes: &mut [u8; BYTES]) -> bool {
        if !value.sealed.network && value.sealed != SealedWifiNetwork::default() {
            return false;
        }
        bytes.fill(0);
        put32(bytes, 0, MAGIC);
        put32(bytes, 4, value.index.version_word());
        put32(bytes, 8, sequence);
        put32(bytes, 12, u32::from(value.sealed.network));
        bytes[SEALED..SEALED + NONCE_BYTES].copy_from_slice(&value.sealed.nonce);
        bytes[SEALED + NONCE_BYTES..TAG].copy_from_slice(&value.sealed.cipher);
        bytes[TAG..TAG + TAG_BYTES].copy_from_slice(&value.sealed.tag);
        let checksum = fnv1a(&bytes[..BYTES - 4]);
        put32(bytes, BYTES - 4, checksum);
        true
    }
}

/// Private `Codec<BYTES>` bound exclusively to `WifiSlotBackend` inside `multi`.
struct SlotRecordCodec;

impl Codec<BYTES> for SlotRecordCodec {
    type Value = IndexedSealedWifi;
    // Remapped to `slot.namespace()` by `WifiSlotBackend::begin`.
    const NAMESPACE: &'static str = NAMESPACE;
    const REPLACE_DAMAGED: bool = true;
    fn known(bytes: &[u8]) -> bool { IndexedWifiCodec::known(bytes) }
    fn decode(bytes: &[u8]) -> Option<IndexedSealedWifi> { IndexedWifiCodec::decode_bytes(bytes) }
    fn encode(value: IndexedSealedWifi, sequence: u32, bytes: &mut [u8; BYTES]) -> bool {
        IndexedWifiCodec::encode_bytes(value, sequence, bytes)
    }
}

/// Small internal `Backend` adapter that maps `SlotRecordCodec::NAMESPACE` to one
/// checked `WifiSlotIndex` namespace and enforces `slot.version_word()` on
/// reads, writes, and read-backs so swapped-slot or future-format files fail closed.
pub(crate) struct WifiSlotBackend<'a> {
    card: &'a mut dyn Backend,
    slot: WifiSlotIndex,
    wrote: Option<&'a mut bool>,
}

impl<'a> WifiSlotBackend<'a> {
    pub fn new(card: &'a mut dyn Backend, slot: WifiSlotIndex, wrote: Option<&'a mut bool>) -> Self {
        Self { card, slot, wrote }
    }

    fn version_matches(&self, bytes: &[u8]) -> bool {
        bytes.len() == BYTES
            && get32(bytes, 0) == MAGIC
            && get32(bytes, 4) == self.slot.version_word()
    }
}

impl Backend for WifiSlotBackend<'_> {
    fn begin(&mut self, _namespace: &str, readonly: bool) -> StorageOpen {
        self.card.begin(self.slot.namespace(), readonly)
    }

    fn end(&mut self) {
        self.card.end();
    }

    fn read_blob(&mut self, key: &str, output: &mut [u8]) -> BlobRead {
        let result = self.card.read_blob(key, output);
        if let BlobRead::Present(observed) = result {
            if observed > output.len() {
                return BlobRead::Failed;
            }
            if observed == BYTES
                && output.len() >= BYTES
                && get32(output, 0) == MAGIC
                && get32(output, 4) != self.slot.version_word()
            {
                return BlobRead::Failed;
            }
        }
        result
    }

    fn readback_bytes(&mut self, key: &str, expected: &[u8], output: &mut [u8]) -> BlobRead {
        if !self.version_matches(expected) || output.len() < BYTES {
            return BlobRead::Failed;
        }
        let result = self.card.readback_bytes(key, expected, output);
        if let BlobRead::Present(observed) = result {
            if observed != BYTES || !self.version_matches(&output[..BYTES]) {
                return BlobRead::Failed;
            }
        }
        result
    }

    fn put_bytes(&mut self, permit: DurableWrite, key: &str, bytes: &[u8]) -> usize {
        if !self.version_matches(bytes) {
            return 0;
        }
        if let Some(wrote) = self.wrote.as_deref_mut() {
            *wrote = true;
        }
        self.card.put_bytes(permit, key, bytes)
    }

    fn readback_durable(&self) -> bool {
        self.card.readback_durable()
    }
}

pub fn load_wifi_slot_raw(card: &mut dyn Backend, index: WifiSlotIndex) -> Load<IndexedSealedWifi> {
    match RecordStore::<_, SlotRecordCodec, BYTES>::new(&mut WifiSlotBackend::new(card, index, None)).load() {
        Load::Loaded(record) if record.index == index => Load::Loaded(record),
        Load::Loaded(_) => Load::Failed,
        other => other,
    }
}

pub fn slot_both_match_empty(card: &mut dyn Backend, index: WifiSlotIndex) -> bool {
    slot_both_match_empty_sequence(card, index).is_some()
}

pub(crate) fn slot_both_match_empty_sequence(
    card: &mut dyn Backend,
    index: WifiSlotIndex,
) -> Option<u32> {
    RecordStore::<_, SlotRecordCodec, BYTES>::new(&mut WifiSlotBackend::new(card, index, None))
        .load_both_match_sequence(IndexedSealedWifi::empty(index))
}

/// Sealed-only presence check across `0..8` (for Quick Start in reading mode):
/// zero GCM, zero NVS keys, stops on the first live sealed network.
pub fn any_wifi_network_sealed(card: &mut dyn Backend) -> bool {
    for index in WifiSlotIndex::ALL {
        if matches!(load_wifi_slot_raw(card, index), Load::Loaded(rec) if rec.sealed.network) {
            return true;
        }
    }
    false
}

/// Read one isolated 32 B Wi-Fi key (`Primary` or `Extra`), requiring durable
/// readback for BOTH present and absent keys so buffered keys can never
/// authorize a save or completion.
pub fn read_wifi_key_slot(
    keys: &mut dyn MultiWifiKeyBackend,
    slot: WifiKeySlot,
    key: &mut dyn Secret<32>,
    wipe: &dyn NativeWipe,
) -> WifiKeyReadStatus {
    key.clear(wipe);
    match keys.backend().begin(KEY_NAMESPACE, true) {
        StorageOpen::Missing => {
            return if keys.backend().readback_durable() {
                WifiKeyReadStatus::Missing
            } else {
                WifiKeyReadStatus::Failed
            };
        }
        StorageOpen::Opened => {}
        _ => return WifiKeyReadStatus::Failed,
    }
    let mut read = BlobRead::Failed;
    key.fill(32, wipe, &mut |bytes| {
        read = keys.backend().read_blob(slot.key_name(), bytes);
        read == BlobRead::Present(bytes.len())
    });
    let durable = keys.backend().readback_durable();
    keys.backend().end();
    match read {
        BlobRead::Present(32) if key.size() == 32 && durable => WifiKeyReadStatus::Present,
        BlobRead::Missing if durable => WifiKeyReadStatus::Missing,
        BlobRead::Present(n) if n != 32 && durable => {
            key.clear(wipe);
            WifiKeyReadStatus::Malformed
        }
        _ => {
            key.clear(wipe);
            WifiKeyReadStatus::Failed
        }
    }
}

/// Internal key inspection outcome carrying exact byte identity for both valid
/// 32 B keys and malformed short blobs (`len < 32`), while failing closed on
/// oversized (`len > 32`) blobs whose full bytes cannot be verified in 32 B scratch.
pub(crate) enum KeyEraseInspection {
    Missing,
    Present,
    MalformedShort(usize),
    UnverifiableMalformed,
    Failed,
}

/// Inspect one key slot for `forget_all_wifi_networks`, capturing exact durable
/// byte identity into `key` (for 32 B keys) or `short_buf[..len]` (for `< 32 B`
/// malformed blobs).
pub(crate) fn inspect_wifi_key_for_erase(
    keys: &mut dyn MultiWifiKeyBackend,
    slot: WifiKeySlot,
    key: &mut dyn Secret<32>,
    short_buf: &mut [u8; 32],
    wipe: &dyn NativeWipe,
) -> KeyEraseInspection {
    key.clear(wipe);
    short_buf.fill(0);
    match keys.backend().begin(KEY_NAMESPACE, true) {
        StorageOpen::Missing => {
            return if keys.backend().readback_durable() {
                KeyEraseInspection::Missing
            } else {
                KeyEraseInspection::Failed
            };
        }
        StorageOpen::Opened => {}
        _ => return KeyEraseInspection::Failed,
    }
    let mut read = BlobRead::Failed;
    key.fill(32, wipe, &mut |bytes| {
        read = keys.backend().read_blob(slot.key_name(), bytes);
        read == BlobRead::Present(bytes.len())
    });
    let mut outcome = match read {
        BlobRead::Present(32) if key.size() == 32 => KeyEraseInspection::Present,
        BlobRead::Missing => KeyEraseInspection::Missing,
        BlobRead::Present(n) if n < 32 => {
            key.clear(wipe);
            let exact = if n == 0 {
                BlobRead::Present(0)
            } else {
                keys.backend().read_blob(slot.key_name(), &mut short_buf[..n])
            };
            if exact == BlobRead::Present(n) {
                KeyEraseInspection::MalformedShort(n)
            } else {
                wipe.wipe(short_buf);
                KeyEraseInspection::Failed
            }
        }
        BlobRead::Present(_) => {
            key.clear(wipe);
            KeyEraseInspection::UnverifiableMalformed
        }
        BlobRead::Failed => {
            key.clear(wipe);
            KeyEraseInspection::Failed
        }
    };
    let durable = keys.backend().readback_durable();
    keys.backend().end();
    if !durable {
        key.clear(wipe);
        wipe.wipe(short_buf);
        outcome = KeyEraseInspection::Failed;
    }
    outcome
}

/// Generate, commit, and read-back-verify one isolated 32 B Wi-Fi key.
/// Enforces durable proven absence (`BlobRead::Missing && readback_durable()`)
/// INSIDE the writable NVS transaction before committing so an existing,
/// malformed, buffered, or unreadable key can never be overwritten.
pub(crate) fn write_wifi_key_slot(
    keys: &mut dyn MultiWifiKeyBackend,
    slot: WifiKeySlot,
    random: &mut dyn Random,
    key: &mut dyn Secret<32>,
    observed: KeyRegion<'_>,
    readback: &mut [u8; 32],
    scopes: &dyn ScopedSecrets,
    wipe: &dyn NativeWipe,
) -> WifiCommit {
    if !key.fill(32, wipe, &mut |bytes| random.fill(bytes)) {
        return WifiCommit::NotSaved;
    }
    if keys.backend().begin(KEY_NAMESPACE, false) != StorageOpen::Opened {
        key.clear(wipe);
        return WifiCommit::NotSaved;
    }
    readback.fill(0);
    let existing = keys.backend().read_blob(slot.key_name(), readback);
    let durable_before = keys.backend().readback_durable();
    wipe.wipe(readback);
    if existing != BlobRead::Missing || !durable_before {
        keys.backend().end();
        key.clear(wipe);
        return WifiCommit::NotSaved;
    }
    let commit = commit_bytes(
        &mut BackendLoan::new(keys.backend(), None),
        slot.key_name(),
        key.bytes(),
        readback,
    );
    let durable_after = keys.backend().readback_durable();
    keys.backend().end();
    wipe.wipe(readback);
    if commit == Commit::Saved && durable_after {
        return WifiCommit::Saved;
    }
    let mut result = WifiCommit::Unconfirmed;
    if keys.backend().readback_durable() {
        scopes.with_key(observed, wipe, &mut |obs| {
            let read = read_wifi_key_slot(keys, slot, obs, wipe);
            if read == WifiKeyReadStatus::Present && obs.bytes() == key.bytes() {
                result = WifiCommit::Saved;
                return;
            }
            if matches!(read, WifiKeyReadStatus::Missing | WifiKeyReadStatus::Present | WifiKeyReadStatus::Malformed) {
                result = WifiCommit::NotSaved;
            }
        });
    }
    if result == WifiCommit::Saved {
        return result;
    }
    key.clear(wipe);
    result
}

/// Expected exact byte identity validated inside the writable NVS transaction
/// before erasing a Wi-Fi key, preventing erasure of a replaced valid or malformed key.
pub(crate) enum ExpectedKeyErase<'a> {
    Present(&'a [u8; 32]),
    MalformedShort { len: usize, bytes: &'a [u8] },
}

/// Erase one isolated Wi-Fi key only if `still_allowed()` remains true AND the
/// key currently stored in writable NVS durably matches the exact byte identity
/// in `expected` inside the transaction.
pub(crate) fn erase_wifi_key_slot_checked(
    keys: &mut dyn MultiWifiKeyBackend,
    slot: WifiKeySlot,
    expected: ExpectedKeyErase<'_>,
    readback: &mut [u8; 32],
    observed: KeyRegion<'_>,
    scopes: &dyn ScopedSecrets,
    wipe: &dyn NativeWipe,
    mut still_allowed: impl FnMut() -> bool,
) -> WifiCommit {
    if !still_allowed() {
        return WifiCommit::NotSaved;
    }
    if keys.backend().begin(KEY_NAMESPACE, false) != StorageOpen::Opened {
        return WifiCommit::NotSaved;
    }
    let matches_expected = match expected {
        ExpectedKeyErase::Present(expected_bytes) => {
            readback.fill(0);
            let res = keys.backend().read_blob(slot.key_name(), readback);
            let ok = keys.backend().readback_durable()
                && res == BlobRead::Present(32)
                && readback == expected_bytes;
            wipe.wipe(readback);
            ok
        }
        ExpectedKeyErase::MalformedShort { len, bytes } => {
            readback.fill(0);
            let res = if len == 0 {
                keys.backend().read_blob(slot.key_name(), readback)
            } else {
                keys.backend().read_blob(slot.key_name(), &mut readback[..len])
            };
            let ok = keys.backend().readback_durable()
                && res == BlobRead::Present(len)
                && &readback[..len] == bytes;
            wipe.wipe(readback);
            ok
        }
    };
    if !matches_expected || !still_allowed() {
        keys.backend().end();
        return WifiCommit::NotSaved;
    }
    let erased = keys.erase_named_key(slot.key_name());
    let durable = keys.backend().readback_durable();
    keys.backend().end();
    if !durable || !keys.backend().readback_durable() {
        return WifiCommit::Unconfirmed;
    }
    let mut read = WifiKeyReadStatus::Failed;
    scopes.with_key(observed, wipe, &mut |obs| {
        read = read_wifi_key_slot(keys, slot, obs, wipe);
        obs.clear(wipe);
    });
    if read == WifiKeyReadStatus::Missing && keys.backend().readback_durable() {
        WifiCommit::Saved
    } else if !erased && matches!(read, WifiKeyReadStatus::Present | WifiKeyReadStatus::Malformed) {
        WifiCommit::NotSaved
    } else {
        WifiCommit::Unconfirmed
    }
}

/// Internal helper: commit a sealed network record to `index` with durable
/// read-back discipline and card-session continuity. Restricted to `pub(crate)`
/// so external callers must go through `commit_staged_wifi_network` with an
/// encapsulated, index-bound, live-key-authenticated `StagedWifiNetwork`.
#[cfg(test)]
pub(crate) fn commit_wifi_slot_record(
    card: &mut dyn WifiCardBackend,
    index: WifiSlotIndex,
    sealed: &SealedWifiNetwork,
) -> WifiCommit {
    commit_wifi_slot_record_if(card, index, sealed, |_| true)
}

/// Internal helper: commit a sealed network record to `index` only if `allow`
/// holds inside the single read-write transaction.
#[cfg(test)]
pub(crate) fn commit_wifi_slot_record_if(
    card: &mut dyn WifiCardBackend,
    index: WifiSlotIndex,
    sealed: &SealedWifiNetwork,
    allow: impl FnOnce(SlotSnapshot<IndexedSealedWifi>) -> bool,
) -> WifiCommit {
    let Some(session) = card.card_session() else {
        return WifiCommit::NotSaved;
    };
    commit_wifi_slot_record_in_session(card, session, index, sealed, allow)
}

/// Internal session-bound commit helper used by `commit_staged_wifi_network`:
/// enforces `expected_session` inside `begin`, immediately before `put_bytes`,
/// after `readback_bytes`, on the fast path, and both before and after any
/// fallback verification read.
pub(crate) fn commit_wifi_slot_record_in_session(
    card: &mut dyn WifiCardBackend,
    expected_session: u64,
    index: WifiSlotIndex,
    sealed: &SealedWifiNetwork,
    allow: impl FnOnce(SlotSnapshot<IndexedSealedWifi>) -> bool,
) -> WifiCommit {
    let record = IndexedSealedWifi { index, sealed: *sealed };
    let mut wrote = false;
    let mut session_lost = false;
    let saved = {
        let mut session_card =
            SessionCardBackend::new(card, expected_session, &mut wrote, &mut session_lost);
        let mut slot_backend = WifiSlotBackend::new(&mut session_card, index, None);
        RecordStore::<_, SlotRecordCodec, BYTES>::new(&mut slot_backend).save_if(record, allow)
    };
    if saved == Commit::Saved {
        if !session_lost && card.card_session() == Some(expected_session) {
            return WifiCommit::Saved;
        }
        return if wrote { WifiCommit::Unconfirmed } else { WifiCommit::NotSaved };
    }
    if !wrote {
        return WifiCommit::NotSaved;
    }
    if session_lost || !card.readback_durable() || card.card_session() != Some(expected_session) {
        return WifiCommit::Unconfirmed;
    }
    let observed = load_wifi_slot_raw(card, index);
    if card.card_session() != Some(expected_session) {
        return WifiCommit::Unconfirmed;
    }
    match observed {
        Load::Loaded(rec) if rec == record => WifiCommit::Saved,
        Load::Loaded(_) => WifiCommit::NotSaved,
        Load::Empty
            if (card.namespace_absent(index.namespace())
                || card.namespace_initialized_empty(index.namespace()))
                && card.card_session() == Some(expected_session) =>
        {
            WifiCommit::NotSaved
        }
        _ => WifiCommit::Unconfirmed,
    }
}

/// Internal session-bound mirrored tombstone helper used by forget workflows:
/// validates `allow(snapshot)` inside the single read-write transaction and
/// enforces `expected_session` across `begin`, `put_bytes`, `readback_bytes`,
/// and post-write verification.
pub(crate) fn commit_wifi_slot_mirrored_tombstone_in_session(
    card: &mut dyn WifiCardBackend,
    expected_session: u64,
    index: WifiSlotIndex,
    allow: impl FnOnce(SlotSnapshot<IndexedSealedWifi>) -> bool,
) -> WifiCommit {
    let empty = IndexedSealedWifi::empty(index);
    let mut wrote = false;
    let mut session_lost = false;
    let saved = {
        let mut session_card =
            SessionCardBackend::new(card, expected_session, &mut wrote, &mut session_lost);
        let mut slot_backend = WifiSlotBackend::new(&mut session_card, index, None);
        RecordStore::<_, SlotRecordCodec, BYTES>::new(&mut slot_backend)
            .save_mirrored_if(empty, allow)
    };
    if saved == Commit::Saved {
        if !session_lost && card.card_session() == Some(expected_session) {
            return WifiCommit::Saved;
        }
        return if wrote { WifiCommit::Unconfirmed } else { WifiCommit::NotSaved };
    }
    if !wrote {
        return WifiCommit::NotSaved;
    }
    if session_lost || !card.readback_durable() || card.card_session() != Some(expected_session) {
        return WifiCommit::Unconfirmed;
    }
    if slot_both_match_empty(card, index) && card.card_session() == Some(expected_session) {
        WifiCommit::Saved
    } else {
        WifiCommit::Unconfirmed
    }
}
