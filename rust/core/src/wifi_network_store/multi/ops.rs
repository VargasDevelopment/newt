// SPDX-License-Identifier: MIT
//! Allocation-free multi-network Wi-Fi workflows: enumerate, upsert planning,
//! stage-before-commit with full inventory & key revalidation, restore with
//! validated hint fallback, mirrored-tombstone Forget One / Forget SSID, and
//! Fail-closed Forget All.
#![forbid(unsafe_code)]

use crate::durable::Load;
use crate::wire::fnv1a_seeded;
use super::{
    MAX_NETWORKS, MultiWifiKeyBackend, WifiCardBackend, WifiKeyReadStatus, WifiKeySlot,
    WifiSlotIndex, associated_for, load_wifi_slot_raw, read_wifi_key_slot,
    slot_both_match_empty_sequence,
};
use super::super::{NAME_BYTES, NONCE_BYTES, PASSWORD_BYTES, SealedWifiNetwork};
use super::super::hint::{WifiHint, load_wifi_hint};
use super::super::workflow::{
    Cipher, NativeWipe, RecordLoad, ScopedSecrets, Secret, WifiChoice, Work,
};

pub use super::forget::{
    ForgetAllReport, ForgetAllStatus, ForgetSlotReport, ForgetSsidReport, forget_all_wifi_networks,
    forget_wifi_slot, forget_wifi_ssid, repair_unmirrored_tombstones,
};
pub use super::stage::{
    StageError, StageReport, StagedWifiNetwork, UpsertPlan, UpsertRefusal,
    commit_staged_wifi_network, plan_wifi_upsert, stage_wifi_network,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum WifiSecurity {
    Open = 0,
    Secured = 1,
}

/// Non-secret metadata for one authenticated slot. Never carries a password or key.
/// Encapsulates `ssid_len` and binds the enumeration `card_session` so callers
/// cannot fabricate out-of-bounds lengths or delete a replacement card's slot.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WifiSlotEntry {
    index: WifiSlotIndex,
    ssid_len: u8,
    ssid: [u8; NAME_BYTES],
    security: WifiSecurity,
    nonce: [u8; NONCE_BYTES],
    card_session: u64,
    /// True when an earlier-priority slot (index 0 first, else lowest valid index)
    /// already owns the same exact raw SSID bytes (e.g. after a rollback edit).
    duplicate_conflict: bool,
    /// True when a higher-index slot holds a duplicate of this SSID or an
    /// unreadable/unmirrored state that could promote a duplicate if this slot
    /// were forgotten alone. Callers must use `forget_wifi_ssid` instead.
    blocked_by_higher_slot: bool,
    /// FNV-1a digest of the raw states of all slots `index+1..8` at enumeration time,
    /// revalidated before Forget One so a newly appearing higher slot is caught.
    higher_raw_digest: u32,
}

impl WifiSlotEntry {
    pub const fn index(&self) -> WifiSlotIndex { self.index }
    pub const fn security(&self) -> WifiSecurity { self.security }
    pub const fn nonce(&self) -> &[u8; NONCE_BYTES] { &self.nonce }
    pub const fn card_session(&self) -> u64 { self.card_session }
    pub const fn duplicate_conflict(&self) -> bool { self.duplicate_conflict }
    pub const fn blocked_by_higher_slot(&self) -> bool { self.blocked_by_higher_slot }
    pub(super) const fn higher_raw_digest(&self) -> u32 { self.higher_raw_digest }
    pub fn ssid_bytes(&self) -> &[u8] {
        &self.ssid[..usize::from(self.ssid_len).min(NAME_BYTES)]
    }
}

/// Verified raw state of one slot used consistently by both inventory scanning
/// and Forget One higher-slot revalidation (distinguishing clean absence from
/// torn outer files, and durable mirrored tombstones from unmirrored tombstones).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum VerifiedRawSlot {
    CleanAbsent,
    MirroredEmpty(u32),
    UnmirroredEmpty,
    Live([u8; NONCE_BYTES]),
    Corrupt,
    Ambiguous,
    Failed,
}

pub(super) fn inspect_verified_raw_slot(
    card: &mut dyn WifiCardBackend,
    session: u64,
    index: WifiSlotIndex,
) -> (VerifiedRawSlot, Option<SealedWifiNetwork>) {
    if card.card_session() != Some(session) {
        return (VerifiedRawSlot::Failed, None);
    }
    match load_wifi_slot_raw(card, index) {
        Load::Empty => {
            if namespace_clean_empty(card, session, index.namespace()) {
                (VerifiedRawSlot::CleanAbsent, None)
            } else if card.card_session() != Some(session) {
                (VerifiedRawSlot::Failed, None)
            } else {
                (VerifiedRawSlot::Corrupt, None)
            }
        }
        Load::Corrupt => (VerifiedRawSlot::Corrupt, None),
        Load::Ambiguous => (VerifiedRawSlot::Ambiguous, None),
        Load::Failed => (VerifiedRawSlot::Failed, None),
        Load::Loaded(rec) => {
            if !rec.sealed.network {
                if let Some(seq) = slot_both_match_empty_sequence(card, index) {
                    if card.card_session() == Some(session) {
                        (VerifiedRawSlot::MirroredEmpty(seq), None)
                    } else {
                        (VerifiedRawSlot::Failed, None)
                    }
                } else if card.card_session() != Some(session) {
                    (VerifiedRawSlot::Failed, None)
                } else {
                    (VerifiedRawSlot::UnmirroredEmpty, None)
                }
            } else {
                (VerifiedRawSlot::Live(rec.sealed.nonce), Some(rec.sealed))
            }
        }
    }
}

pub(super) fn verified_raw_digest_step(h: u32, index: WifiSlotIndex, raw: VerifiedRawSlot) -> u32 {
    let tag: u8 = match raw {
        VerifiedRawSlot::CleanAbsent => 0,
        VerifiedRawSlot::MirroredEmpty(_) => 1,
        VerifiedRawSlot::UnmirroredEmpty => 2,
        VerifiedRawSlot::Live(_) => 3,
        VerifiedRawSlot::Corrupt => 4,
        VerifiedRawSlot::Ambiguous => 5,
        VerifiedRawSlot::Failed => 6,
    };
    let h = fnv1a_seeded(&[index.as_u8(), tag], h);
    match raw {
        VerifiedRawSlot::MirroredEmpty(seq) => fnv1a_seeded(&seq.to_le_bytes(), h),
        VerifiedRawSlot::Live(nonce) => fnv1a_seeded(&nonce, h),
        _ => h,
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum WifiSlotState {
    /// Positively proven empty: file absent on mounted card, or both A/B slots
    /// verified canonical empty. Safe to allocate.
    Empty,
    /// Authenticated usable network.
    Usable,
    /// Newest A/B slot is canonical empty, but the peer slot is not mirrored
    /// empty (e.g. interrupted Forget or legacy v0.17.0 single-slot Forget).
    /// Discoverable after cold boot and repairable on retry.
    UnmirroredTombstone,
    /// Live sealed record whose key is missing/malformed/failed or whose open
    /// failed. Never recycled as free space.
    Unavailable,
    /// Recognized-corrupt record or damaged SD file on a mounted card. Never recycled.
    Corrupt,
    /// Ambiguous A/B generations; never recycled as free space.
    Ambiguous,
    /// Card unavailable, storage error, unknown/future version, or cross-slot swap.
    Failed,
}

/// Proven empty-slot identity: either no record exists on disk (`Absent`) or
/// both A/B slots durably match canonical empty at exact newest sequence `seq`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum EmptySlotIdentity {
    Absent,
    MirroredTombstone(u32),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WifiInventory {
    pub card_available: bool,
    pub states: [WifiSlotState; MAX_NETWORKS],
    pub entries: [Option<WifiSlotEntry>; MAX_NETWORKS],
    pub primary_key: WifiKeyReadStatus,
    pub extra_key: WifiKeyReadStatus,
    empty_identities: [Option<EmptySlotIdentity>; MAX_NETWORKS],
    raw_digest: u32,
}

impl Default for WifiInventory {
    fn default() -> Self {
        Self {
            card_available: false,
            states: [WifiSlotState::Failed; MAX_NETWORKS],
            entries: [None; MAX_NETWORKS],
            primary_key: WifiKeyReadStatus::Missing,
            extra_key: WifiKeyReadStatus::Missing,
            empty_identities: [None; MAX_NETWORKS],
            raw_digest: 0,
        }
    }
}

impl WifiInventory {
    pub fn usable_count(&self) -> usize {
        self.states.iter().filter(|&&s| s == WifiSlotState::Usable).count()
    }

    /// True only when the card is mounted and every slot `0..8` is either
    /// positively proven empty or authenticated usable.
    pub fn is_complete(&self) -> bool {
        self.card_available
            && self
                .states
                .iter()
                .all(|&s| matches!(s, WifiSlotState::Empty | WifiSlotState::Usable))
    }

    /// Legacy Forget leaves a single tombstone. Other members can still be
    /// read, but allocation requires repair and a fresh complete inventory.
    pub fn is_readable(&self) -> bool {
        use WifiSlotState::*;
        self.card_available && self.states.iter().all(|s| matches!(s, Empty | Usable | UnmirroredTombstone))
    }

    pub fn first_proven_empty(&self) -> Option<WifiSlotIndex> {
        for index in WifiSlotIndex::ALL {
            if self.states[index.as_usize()] == WifiSlotState::Empty {
                return Some(index);
            }
        }
        None
    }

    pub fn group_proven_empty(&self, key_slot: WifiKeySlot) -> bool {
        if !self.card_available {
            return false;
        }
        match key_slot {
            WifiKeySlot::Primary => self.states[0] == WifiSlotState::Empty,
            WifiKeySlot::Extra => (1..MAX_NETWORKS).all(|i| self.states[i] == WifiSlotState::Empty),
        }
    }

    pub fn key_status(&self, key_slot: WifiKeySlot) -> WifiKeyReadStatus {
        match key_slot {
            WifiKeySlot::Primary => self.primary_key,
            WifiKeySlot::Extra => self.extra_key,
        }
    }

    pub(super) fn empty_identity(&self, index: WifiSlotIndex) -> Option<EmptySlotIdentity> {
        self.empty_identities[index.as_usize()]
    }

    /// Deterministic FNV-1a digest of the full 8-slot card inventory — including
    /// each slot's raw verified identity (absent, mirrored tombstone sequence,
    /// or live record nonce even when unreadable) — so intervening saves,
    /// removals, or same-session card swaps always invalidate stale
    /// confirmations and staging.
    pub fn fingerprint(&self) -> u32 {
        let mut h = fnv1a_seeded(&[u8::from(self.card_available)], 2_166_136_261);
        h = fnv1a_seeded(&self.raw_digest.to_le_bytes(), h);
        for i in 0..MAX_NETWORKS {
            h = fnv1a_seeded(&[i as u8, self.states[i] as u8], h);
            match self.empty_identities[i] {
                None => h = fnv1a_seeded(&[0], h),
                Some(EmptySlotIdentity::Absent) => h = fnv1a_seeded(&[1], h),
                Some(EmptySlotIdentity::MirroredTombstone(seq)) => {
                    h = fnv1a_seeded(&[2], h);
                    h = fnv1a_seeded(&seq.to_le_bytes(), h);
                }
            }
            if let Some(entry) = self.entries[i] {
                h = fnv1a_seeded(&[entry.ssid_len, entry.security as u8], h);
                h = fnv1a_seeded(entry.ssid_bytes(), h);
                h = fnv1a_seeded(&entry.nonce, h);
            }
        }
        h
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct WifiSlotRestoreReport {
    pub index: WifiSlotIndex,
    pub record: RecordLoad,
    pub network: bool,
    pub key: WifiKeyReadStatus,
    pub opened: bool,
    pub security: WifiSecurity,
    pub nonce: [u8; NONCE_BYTES],
}

impl WifiSlotRestoreReport {
    pub(super) fn empty(index: WifiSlotIndex) -> Self {
        Self {
            index,
            record: RecordLoad::Empty,
            network: false,
            key: WifiKeyReadStatus::Missing,
            opened: false,
            security: WifiSecurity::Open,
            nonce: [0; NONCE_BYTES],
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PreferredRestoreReport {
    pub selected: Option<WifiSlotIndex>,
    pub used_hint: bool,
    pub slot: Option<WifiSlotRestoreReport>,
}

/// Open an already-loaded live sealed record for `index`, wiping key and
/// plaintext workspace before returning. Performs zero card I/O.
pub(super) fn open_sealed_slot(
    keys: &mut dyn MultiWifiKeyBackend,
    cipher: &mut dyn Cipher,
    scopes: &dyn ScopedSecrets,
    wipe: &dyn NativeWipe,
    index: WifiSlotIndex,
    sealed: &SealedWifiNetwork,
    choice: &mut WifiChoice,
    mut password: Option<&mut dyn Secret<PASSWORD_BYTES>>,
    work: &mut Work<'_>,
    report: &mut WifiSlotRestoreReport,
) {
    report.network = sealed.network;
    if !sealed.network {
        return;
    }
    report.nonce = sealed.nonce;
    let header = associated_for(index, true);
    scopes.with_key(work.key.borrow(), wipe, &mut |key| {
        report.key = read_wifi_key_slot(keys, index.key_slot(), key, wipe);
        if report.key != WifiKeyReadStatus::Present {
            return;
        }
        work.plain.fill(0);
        let opened = cipher.open(
            key.bytes(),
            &sealed.nonce,
            &header,
            &sealed.cipher,
            &sealed.tag,
            work.plain,
        );
        key.clear(wipe);
        let ssid_len = usize::from(work.plain[0]);
        let pass_len = usize::from(work.plain[1 + NAME_BYTES]);
        if opened
            && (1..=NAME_BYTES).contains(&ssid_len)
            && pass_len <= PASSWORD_BYTES
            && !work.plain[1..1 + ssid_len].contains(&0)
        {
            report.opened = true;
            report.security = if pass_len == 0 {
                WifiSecurity::Open
            } else {
                WifiSecurity::Secured
            };
            choice.saved = true;
            choice.name[..ssid_len].copy_from_slice(&work.plain[1..1 + ssid_len]);
            if let Some(pw) = password.as_deref_mut() {
                if !pw.fill(pass_len, wipe, &mut |out| {
                    out.copy_from_slice(&work.plain[2 + NAME_BYTES..2 + NAME_BYTES + out.len()]);
                    true
                }) {
                    *choice = WifiChoice::default();
                    report.opened = false;
                }
            }
        }
        wipe.wipe(work.plain);
    });
}

pub(super) fn choice_matches(
    choice: &WifiChoice,
    report: &WifiSlotRestoreReport,
    ssid: &[u8],
    security: WifiSecurity,
    nonce: &[u8; NONCE_BYTES],
) -> bool {
    let len = ssid.len();
    report.opened
        && choice.saved
        && len <= NAME_BYTES
        && choice.name[..len] == *ssid
        && choice.name[len] == 0
        && report.security == security
        && report.nonce == *nonce
}

/// Restore one exact slot (`0..8`) without writing anything. Enforces card
/// session continuity across the read and key open, wiping caller outputs on
/// any failure or session loss.
pub fn restore_wifi_slot(
    card: &mut dyn WifiCardBackend,
    keys: &mut dyn MultiWifiKeyBackend,
    cipher: &mut dyn Cipher,
    scopes: &dyn ScopedSecrets,
    wipe: &dyn NativeWipe,
    index: WifiSlotIndex,
    choice: &mut WifiChoice,
    mut password: Option<&mut dyn Secret<PASSWORD_BYTES>>,
    work: &mut Work<'_>,
) -> WifiSlotRestoreReport {
    let mut report = WifiSlotRestoreReport::empty(index);
    *choice = WifiChoice::default();
    if let Some(pw) = password.as_deref_mut() {
        pw.clear(wipe);
    }
    let Some(session) = card.card_session() else {
        report.record = RecordLoad::Failed;
        return report;
    };
    let sealed = match load_wifi_slot_raw(card, index) {
        Load::Loaded(record) => {
            report.record = RecordLoad::Loaded;
            record.sealed
        }
        Load::Empty => {
            if card.card_session() != Some(session) {
                report.record = RecordLoad::Failed;
            }
            return report;
        }
        Load::Ambiguous => {
            report.record = RecordLoad::Ambiguous;
            return report;
        }
        Load::Corrupt | Load::Failed => {
            report.record = RecordLoad::Failed;
            return report;
        }
    };
    if card.card_session() != Some(session) {
        report.record = RecordLoad::Failed;
        return report;
    }
    open_sealed_slot(
        keys,
        cipher,
        scopes,
        wipe,
        index,
        &sealed,
        choice,
        match password {
            Some(ref mut pw) => Some(&mut **pw),
            None => None,
        },
        work,
        &mut report,
    );
    if card.card_session() != Some(session) {
        *choice = WifiChoice::default();
        if let Some(pw) = password.as_deref_mut() {
            pw.clear(wipe);
        }
        report.opened = false;
        report.record = RecordLoad::Failed;
    }
    report
}

fn merge_key_status(current: WifiKeyReadStatus, observed: WifiKeyReadStatus) -> WifiKeyReadStatus {
    match (current, observed) {
        (WifiKeyReadStatus::Failed, _) | (_, WifiKeyReadStatus::Failed) => WifiKeyReadStatus::Failed,
        (WifiKeyReadStatus::Malformed, _) | (_, WifiKeyReadStatus::Malformed) => WifiKeyReadStatus::Malformed,
        (WifiKeyReadStatus::Present, _) | (_, WifiKeyReadStatus::Present) => WifiKeyReadStatus::Present,
        _ => WifiKeyReadStatus::Missing,
    }
}

pub(super) fn namespace_clean_empty(
    card: &mut dyn WifiCardBackend,
    session: u64,
    namespace: &str,
) -> bool {
    card.card_session() == Some(session)
        && (card.namespace_absent(namespace) || card.namespace_initialized_empty(namespace))
}

/// Inspect all 8 fixed slots one at a time into `work`, distinguishing genuine
/// file absence and clean post-create initialized-empty files from damaged SD
/// files, card swaps, and unmounted media, and identifying any unmirrored
/// tombstones. Never retains passwords or both keys in RAM. Writes nothing.
pub fn scan_wifi_inventory(
    card: &mut dyn WifiCardBackend,
    keys: &mut dyn MultiWifiKeyBackend,
    cipher: &mut dyn Cipher,
    scopes: &dyn ScopedSecrets,
    wipe: &dyn NativeWipe,
    work: &mut Work<'_>,
) -> WifiInventory {
    let mut inv = WifiInventory::default();
    let Some(session) = card.card_session() else {
        return inv;
    };
    inv.card_available = true;
    let mut key_checked = [false; 2];
    let mut raw_verified = [VerifiedRawSlot::Failed; MAX_NETWORKS];
    for index in WifiSlotIndex::ALL {
        let i = index.as_usize();
        let (raw, live_sealed) = inspect_verified_raw_slot(card, session, index);
        raw_verified[i] = raw;
        let sealed = match raw {
            VerifiedRawSlot::CleanAbsent => {
                inv.states[i] = WifiSlotState::Empty;
                inv.empty_identities[i] = Some(EmptySlotIdentity::Absent);
                continue;
            }
            VerifiedRawSlot::MirroredEmpty(seq) => {
                inv.states[i] = WifiSlotState::Empty;
                inv.empty_identities[i] = Some(EmptySlotIdentity::MirroredTombstone(seq));
                continue;
            }
            VerifiedRawSlot::UnmirroredEmpty => {
                inv.states[i] = WifiSlotState::UnmirroredTombstone;
                continue;
            }
            VerifiedRawSlot::Corrupt => {
                inv.states[i] = WifiSlotState::Corrupt;
                continue;
            }
            VerifiedRawSlot::Ambiguous => {
                inv.states[i] = WifiSlotState::Ambiguous;
                continue;
            }
            VerifiedRawSlot::Failed => {
                if card.card_session() != Some(session) {
                    inv.card_available = false;
                }
                inv.states[i] = WifiSlotState::Failed;
                continue;
            }
            VerifiedRawSlot::Live(_) => {
                let Some(sealed) = live_sealed else {
                    inv.states[i] = WifiSlotState::Failed;
                    continue;
                };
                sealed
            }
        };
        let mut choice = WifiChoice::default();
        let mut report = WifiSlotRestoreReport::empty(index);
        report.record = RecordLoad::Loaded;
        open_sealed_slot(
            keys,
            cipher,
            scopes,
            wipe,
            index,
            &sealed,
            &mut choice,
            None,
            work,
            &mut report,
        );
        let ks = index.key_slot() as usize;
        if !key_checked[ks] {
            key_checked[ks] = true;
            if ks == 0 { inv.primary_key = report.key; } else { inv.extra_key = report.key; }
        } else if ks == 0 {
            inv.primary_key = merge_key_status(inv.primary_key, report.key);
        } else {
            inv.extra_key = merge_key_status(inv.extra_key, report.key);
        }
        if !report.opened {
            inv.states[i] = WifiSlotState::Unavailable;
            continue;
        }
        let ssid_len = choice.name.iter().position(|&b| b == 0).unwrap_or(NAME_BYTES);
        let mut ssid = [0u8; NAME_BYTES];
        ssid[..ssid_len].copy_from_slice(&choice.name[..ssid_len]);
        let duplicate_conflict = inv.entries[..i]
            .iter()
            .flatten()
            .any(|prior| prior.ssid_bytes() == &ssid[..ssid_len]);
        inv.states[i] = WifiSlotState::Usable;
        inv.entries[i] = Some(WifiSlotEntry {
            index,
            ssid_len: ssid_len as u8,
            ssid,
            security: report.security,
            nonce: report.nonce,
            card_session: session,
            duplicate_conflict,
            blocked_by_higher_slot: false,
            higher_raw_digest: 0,
        });
        if card.card_session() != Some(session) {
            inv.card_available = false;
        }
    }
    for i in 0..MAX_NETWORKS {
        let Some(entry) = inv.entries[i] else { continue };
        let mut blocked = false;
        let mut digest = 2_166_136_261u32;
        for j in (i + 1)..MAX_NETWORKS {
            digest = verified_raw_digest_step(digest, WifiSlotIndex::ALL[j], raw_verified[j]);
            match inv.states[j] {
                WifiSlotState::Empty => {}
                WifiSlotState::Usable => {
                    if inv.entries[j].is_some_and(|other| other.ssid_bytes() == entry.ssid_bytes()) {
                        blocked = true;
                    }
                }
                WifiSlotState::UnmirroredTombstone
                | WifiSlotState::Unavailable
                | WifiSlotState::Corrupt
                | WifiSlotState::Ambiguous
                | WifiSlotState::Failed => {
                    blocked = true;
                }
            }
        }
        if let Some(slot_entry) = inv.entries[i].as_mut() {
            slot_entry.blocked_by_higher_slot = blocked;
            slot_entry.higher_raw_digest = digest;
        }
    }
    for (slot, checked) in [(WifiKeySlot::Primary, key_checked[0]), (WifiKeySlot::Extra, key_checked[1])] {
        if !checked {
            let mut status = WifiKeyReadStatus::Failed;
            scopes.with_key(work.key.borrow(), wipe, &mut |key| {
                status = read_wifi_key_slot(keys, slot, key, wipe);
                key.clear(wipe);
            });
            if slot == WifiKeySlot::Primary {
                inv.primary_key = status;
            } else {
                inv.extra_key = status;
            }
        }
    }
    let mut raw_digest = 2_166_136_261u32;
    for index in WifiSlotIndex::ALL {
        raw_digest = verified_raw_digest_step(raw_digest, index, raw_verified[index.as_usize()]);
    }
    inv.raw_digest = raw_digest;
    if !inv.card_available || card.card_session() != Some(session) {
        inv.card_available = false;
        inv.entries = [None; MAX_NETWORKS];
        inv.states = [WifiSlotState::Failed; MAX_NETWORKS];
        inv.empty_identities = [None; MAX_NETWORKS];
        inv.raw_digest = 0;
    }
    inv
}

/// Stream non-secret metadata `(index, raw_ssid, open/secured, duplicate_conflict)`
/// one slot at a time without retaining passwords. Suppresses all rows if card
/// session continuity was lost during the scan. Writes nothing.
pub fn enumerate_wifi_networks(
    card: &mut dyn WifiCardBackend,
    keys: &mut dyn MultiWifiKeyBackend,
    cipher: &mut dyn Cipher,
    scopes: &dyn ScopedSecrets,
    wipe: &dyn NativeWipe,
    work: &mut Work<'_>,
    mut emit: impl FnMut(WifiSlotEntry),
) -> WifiInventory {
    let inv = scan_wifi_inventory(card, keys, cipher, scopes, wipe, work);
    if !inv.card_available {
        return inv;
    }
    for entry in inv.entries.iter().flatten() {
        emit(*entry);
    }
    inv
}

/// Restore the preferred network using `newt_net_hint` strictly validated against
/// the referenced authenticated slot's nonce, exact SSID, and security class.
/// Clears caller outputs on any mismatch (e.g. mid-restore card swap). Writes nothing.
pub fn restore_preferred_wifi_network(
    card: &mut dyn WifiCardBackend,
    keys: &mut dyn MultiWifiKeyBackend,
    cipher: &mut dyn Cipher,
    scopes: &dyn ScopedSecrets,
    wipe: &dyn NativeWipe,
    choice: &mut WifiChoice,
    mut password: Option<&mut dyn Secret<PASSWORD_BYTES>>,
    work: &mut Work<'_>,
) -> PreferredRestoreReport {
    *choice = WifiChoice::default();
    if let Some(pw) = password.as_deref_mut() {
        pw.clear(wipe);
    }
    let Some(session) = card.card_session() else {
        return PreferredRestoreReport { selected: None, used_hint: false, slot: None };
    };
    let inv = scan_wifi_inventory(card, keys, cipher, scopes, wipe, work);
    if !inv.card_available || card.card_session() != Some(session) {
        return PreferredRestoreReport { selected: None, used_hint: false, slot: None };
    }
    let hint_load = load_wifi_hint(card);
    if card.card_session() != Some(session) {
        return PreferredRestoreReport { selected: None, used_hint: false, slot: None };
    }
    let hint_pick = match hint_load {
        Load::Loaded(WifiHint { target: Some(target) }) => inv.entries[target.index.as_usize()]
            .filter(|entry| !entry.duplicate_conflict && entry.nonce == target.nonce),
        _ => None,
    };
    let (winner, used_hint) = match hint_pick {
        Some(entry) => (Some(entry), true),
        None => {
            let fallback = inv
                .entries
                .iter()
                .flatten()
                .find(|entry| !entry.duplicate_conflict)
                .copied();
            (fallback, false)
        }
    };
    let Some(expected) = winner else {
        return PreferredRestoreReport { selected: None, used_hint: false, slot: None };
    };
    let report = restore_wifi_slot(
        card,
        keys,
        cipher,
        scopes,
        wipe,
        expected.index,
        choice,
        match password {
            Some(ref mut pw) => Some(&mut **pw),
            None => None,
        },
        work,
    );
    if card.card_session() == Some(session)
        && choice_matches(choice, &report, expected.ssid_bytes(), expected.security, &expected.nonce)
    {
        PreferredRestoreReport { selected: Some(expected.index), used_hint, slot: Some(report) }
    } else {
        *choice = WifiChoice::default();
        if let Some(pw) = password.as_deref_mut() {
            pw.clear(wipe);
        }
        PreferredRestoreReport { selected: None, used_hint: false, slot: Some(report) }
    }
}
