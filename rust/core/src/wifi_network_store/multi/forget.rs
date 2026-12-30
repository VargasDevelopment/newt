// SPDX-License-Identifier: MIT
//! Allocation-free multi-network Wi-Fi forget & tombstone-recovery workflows:
//! Forget One (A/B mirrored tombstone), interrupted tombstone repair, Forget by
//! exact SSID (with transaction-checked nonces & unresolved reporting), and
//! Forget All (continuous card-session barrier before both key erases).
#![forbid(unsafe_code)]

use crate::durable::{Load, SlotSnapshot};
use super::{
    ExpectedKeyErase, IndexedSealedWifi, KeyEraseInspection, MAX_NETWORKS, MultiWifiKeyBackend,
    WifiCardBackend, WifiKeySlot, WifiSlotIndex, commit_wifi_slot_mirrored_tombstone_in_session,
    erase_wifi_key_slot_checked, inspect_wifi_key_for_erase, load_wifi_slot_raw,
    slot_both_match_empty,
};
use super::ops::{
    WifiSlotEntry, WifiSlotState, inspect_verified_raw_slot, namespace_clean_empty,
    scan_wifi_inventory, verified_raw_digest_step,
};
use super::super::{NAME_BYTES, NONCE_BYTES};
use super::super::hint::{
    HINT_NAMESPACE, WifiHint, WifiHintTarget, clear_wifi_hint_in_session, hint_both_slots_empty,
    invalidate_hint_if_matches_in_session, load_wifi_hint,
};
use super::super::workflow::{Cipher, NativeWipe, ScopedSecrets, WifiCommit, Work};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ForgetSlotReport {
    pub record: WifiCommit,
    pub hint: WifiCommit,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum ExpectedSlotTarget {
    None,
    Live([u8; NONCE_BYTES]),
    EmptyRecord,
    Corrupt,
}

impl ExpectedSlotTarget {
    fn matches(self, snap: SlotSnapshot<IndexedSealedWifi>) -> bool {
        match self {
            Self::None => false,
            Self::Live(nonce) => {
                snap.current.is_some_and(|rec| rec.sealed.network && rec.sealed.nonce == nonce)
            }
            Self::EmptyRecord => snap.current.is_some_and(|rec| !rec.sealed.network),
            Self::Corrupt => snap.current.is_none() && snap.present,
        }
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum ExpectedHintTarget {
    None,
    Live(WifiHintTarget),
    EmptyRecord,
    Corrupt,
}

impl ExpectedHintTarget {
    fn matches(self, snap: SlotSnapshot<WifiHint>) -> bool {
        match self {
            Self::None => false,
            Self::Live(target) => snap.current == Some(WifiHint { target: Some(target) }),
            Self::EmptyRecord => snap.current == Some(WifiHint::EMPTY),
            Self::Corrupt => snap.current.is_none() && snap.present,
        }
    }
}

/// Forget one enumerated network entry by writing and A/B-mirroring a canonical
/// empty tombstone, keeping `newt_wifi/key` and `newt_wifi/extra` alive for
/// siblings, and invalidating a matching hint. Binds BOTH `entry.card_session()`
/// AND `entry.nonce()` from enumeration inside the single write transaction so
/// a card swap or concurrent modification between enumeration and confirmation
/// can never delete an unrelated network.
pub fn forget_wifi_slot(
    card: &mut dyn WifiCardBackend,
    entry: &WifiSlotEntry,
) -> ForgetSlotReport {
    let session = entry.card_session();
    let index = entry.index();
    let expected_nonce = *entry.nonce();
    if entry.blocked_by_higher_slot() || card.card_session() != Some(session) {
        return ForgetSlotReport { record: WifiCommit::NotSaved, hint: WifiCommit::NotSaved };
    }
    if !card.readback_durable() {
        return ForgetSlotReport { record: WifiCommit::Unconfirmed, hint: WifiCommit::NotSaved };
    }
    // Revalidate that no higher-index slot changed since enumeration using the
    // exact same verified rules as inventory scanning (distinguishing clean absence
    // from torn outer files, and mirrored durable tombstones from unmirrored ones).
    let mut digest = 2_166_136_261u32;
    for j in (index.as_usize() + 1)..MAX_NETWORKS {
        let higher = WifiSlotIndex::ALL[j];
        let (raw, _) = inspect_verified_raw_slot(card, session, higher);
        if card.card_session() != Some(session) {
            return ForgetSlotReport { record: WifiCommit::NotSaved, hint: WifiCommit::NotSaved };
        }
        digest = verified_raw_digest_step(digest, higher, raw);
    }
    if digest != entry.higher_raw_digest() {
        return ForgetSlotReport { record: WifiCommit::NotSaved, hint: WifiCommit::NotSaved };
    }
    let expected = ExpectedSlotTarget::Live(expected_nonce);
    let record = commit_wifi_slot_mirrored_tombstone_in_session(
        card,
        session,
        index,
        |snap| expected.matches(snap),
    );
    let hint = if record == WifiCommit::Saved {
        invalidate_hint_if_matches_in_session(card, session, index)
    } else {
        WifiCommit::Saved
    };
    ForgetSlotReport { record, hint }
}

/// Complete mirroring on any slot in `0..8` whose newest A/B copy is canonical
/// empty while its peer still needs a tombstone (e.g. after a power cut or
/// legacy v0.17.0 Forget). Validates session and non-live state inside each write transaction.
pub fn repair_unmirrored_tombstones(card: &mut dyn WifiCardBackend) -> (u8, u8) {
    let Some(session) = card.card_session() else {
        return (0, 0xff);
    };
    if !card.readback_durable() {
        return (0, 0xff);
    }
    let (mut repaired, mut failed) = (0u8, 0u8);
    for index in WifiSlotIndex::ALL {
        let bit = 1u8 << index.as_u8();
        if card.card_session() != Some(session) {
            failed |= bit;
            continue;
        }
        if let Load::Loaded(rec) = load_wifi_slot_raw(card, index) {
            if !rec.sealed.network && !slot_both_match_empty(card, index) {
                let commit = commit_wifi_slot_mirrored_tombstone_in_session(
                    card,
                    session,
                    index,
                    |snap| snap.current.is_some_and(|cur| !cur.sealed.network),
                );
                if commit == WifiCommit::Saved {
                    let _ = invalidate_hint_if_matches_in_session(card, session, index);
                    repaired |= bit;
                } else {
                    failed |= bit;
                }
            }
        }
    }
    (repaired, failed)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ForgetSsidReport {
    pub card_unavailable: bool,
    pub matched_mask: u8,
    pub removed_mask: u8,
    /// Interrupted tombstones discovered and mirrored during this call (retry recovery).
    pub repaired_tombstone_mask: u8,
    /// Slots that could not be inspected or changed unexpectedly before deletion.
    pub unresolved_mask: u8,
    pub unconfirmed_mask: u8,
    pub not_saved_mask: u8,
    /// Slots whose credential removal succeeded but whose hint invalidation was not confirmed.
    pub hint_unconfirmed_mask: u8,
}

fn apply_checked_tombstone(
    card: &mut dyn WifiCardBackend,
    session: u64,
    index: WifiSlotIndex,
    bit: u8,
    expected_ok: impl FnOnce(Option<super::IndexedSealedWifi>) -> bool,
    success_mask: &mut u8,
    report: &mut ForgetSsidReport,
) {
    if card.card_session() != Some(session) {
        report.unresolved_mask |= bit;
        return;
    }
    let mut predicate_ran = false;
    let mut target_changed = false;
    let commit = commit_wifi_slot_mirrored_tombstone_in_session(
        card,
        session,
        index,
        |snap| {
            predicate_ran = true;
            let ok = expected_ok(snap.current);
            if !ok {
                target_changed = true;
            }
            ok
        },
    );
    if target_changed || (!predicate_ran && commit == WifiCommit::NotSaved) {
        report.unresolved_mask |= bit;
        return;
    }
    match commit {
        WifiCommit::Saved => {
            if invalidate_hint_if_matches_in_session(card, session, index) != WifiCommit::Saved {
                report.hint_unconfirmed_mask |= bit;
            }
            *success_mask |= bit;
        }
        WifiCommit::Unconfirmed => report.unconfirmed_mask |= bit,
        WifiCommit::NotSaved => report.not_saved_mask |= bit,
    }
}

/// Forget every slot matching exact raw `ssid` bytes (including rollback duplicates),
/// revalidating each target slot's exact nonce inside the write transaction so a
/// card swap can never erase an unrelated network. Completes interrupted
/// unmirrored tombstones on retry and reports unreadable or changed targets in
/// `unresolved_mask`.
pub fn forget_wifi_ssid(
    card: &mut dyn WifiCardBackend,
    keys: &mut dyn MultiWifiKeyBackend,
    cipher: &mut dyn Cipher,
    scopes: &dyn ScopedSecrets,
    wipe: &dyn NativeWipe,
    ssid: &[u8],
    work: &mut Work<'_>,
) -> ForgetSsidReport {
    let mut report = ForgetSsidReport {
        card_unavailable: false,
        matched_mask: 0,
        removed_mask: 0,
        repaired_tombstone_mask: 0,
        unresolved_mask: 0,
        unconfirmed_mask: 0,
        not_saved_mask: 0,
        hint_unconfirmed_mask: 0,
    };
    if ssid.is_empty() || ssid.len() > NAME_BYTES || ssid.contains(&0) {
        return report;
    }
    let Some(session) = card.card_session() else {
        report.card_unavailable = true;
        report.unresolved_mask = 0xff;
        return report;
    };
    if !card.readback_durable() {
        report.card_unavailable = true;
        report.unresolved_mask = 0xff;
        return report;
    }
    let inv = scan_wifi_inventory(card, keys, cipher, scopes, wipe, work);
    if !inv.card_available || card.card_session() != Some(session) {
        report.card_unavailable = true;
        report.unresolved_mask = 0xff;
        return report;
    }
    // Process slots in reverse priority order (7..=0) so suppressed lower-priority
    // duplicates are always removed and confirmed BEFORE the preferred slot.
    // Whenever ANY higher-index slot cannot be ruled out as a surviving duplicate
    // (unreadable/corrupt/unavailable/ambiguous, failed unmirrored-tombstone repair,
    // or failed duplicate removal), preserve the preferred slot (marking it
    // unresolved) so an interrupted or partial forget can never promote a duplicate.
    let mut higher_slot_uncertain = false;
    for index in WifiSlotIndex::ALL.into_iter().rev() {
        let i = index.as_usize();
        let bit = 1u8 << index.as_u8();
        match inv.states[i] {
            WifiSlotState::Empty => {}
            WifiSlotState::UnmirroredTombstone => {
                let mut repaired = report.repaired_tombstone_mask;
                apply_checked_tombstone(
                    card,
                    session,
                    index,
                    bit,
                    |cur| cur.is_some_and(|rec| !rec.sealed.network),
                    &mut repaired,
                    &mut report,
                );
                if (repaired & bit) == 0 {
                    higher_slot_uncertain = true;
                }
                report.repaired_tombstone_mask = repaired;
            }
            WifiSlotState::Unavailable
            | WifiSlotState::Corrupt
            | WifiSlotState::Ambiguous
            | WifiSlotState::Failed => {
                report.unresolved_mask |= bit;
                higher_slot_uncertain = true;
            }
            WifiSlotState::Usable => {
                if let Some(entry) = inv.entries[i] {
                    if entry.ssid_bytes() == ssid {
                        report.matched_mask |= bit;
                        if !entry.duplicate_conflict() && higher_slot_uncertain {
                            report.unresolved_mask |= bit;
                            continue;
                        }
                        let mut removed = report.removed_mask;
                        let expected_nonce = *entry.nonce();
                        apply_checked_tombstone(
                            card,
                            session,
                            index,
                            bit,
                            |cur| {
                                cur.is_some_and(|rec| {
                                    rec.sealed.network && rec.sealed.nonce == expected_nonce
                                })
                            },
                            &mut removed,
                            &mut report,
                        );
                        if entry.duplicate_conflict() && (removed & bit) == 0 {
                            higher_slot_uncertain = true;
                        }
                        report.removed_mask = removed;
                    }
                }
            }
        }
    }
    report
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum ForgetAllStatus {
    /// Every slot is positively proven absent, clean post-create empty, or durably
    /// A/B-mirrored empty on the SAME mounted card session, hint is cleared/absent,
    /// and both `newt_wifi/key` and `newt_wifi/extra` are durably erased.
    Completed,
    /// Card is unmounted, buffered state is unsettled, or at least one slot/hint
    /// is unreadable, damaged-file, ambiguous, or unknown-version. Nothing mutated.
    UnreadableInventory,
    /// Operation stopped partway (I/O, card removal/swap, or verification failure).
    /// Exact per-slot, hint, and key outcomes are reported; retry is idempotent.
    Incomplete,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ForgetAllReport {
    pub status: ForgetAllStatus,
    pub slots: [WifiCommit; MAX_NETWORKS],
    pub hint: WifiCommit,
    pub primary_key: WifiCommit,
    pub extra_key: WifiCommit,
}

fn slot_verified_cleared(
    card: &mut dyn WifiCardBackend,
    session: u64,
    index: WifiSlotIndex,
) -> bool {
    card.card_session() == Some(session)
        && (card.namespace_absent(index.namespace())
            || card.namespace_initialized_empty(index.namespace())
            || slot_both_match_empty(card, index))
}

fn hint_verified_cleared(card: &mut dyn WifiCardBackend, session: u64) -> bool {
    card.card_session() == Some(session)
        && (card.namespace_absent(HINT_NAMESPACE)
            || card.namespace_initialized_empty(HINT_NAMESPACE)
            || hint_both_slots_empty(card))
}

/// Forget every saved network on a mounted card with a complete readable inventory,
/// bound to a single continuous `card_session()` across every destructive step:
/// 1) capture stable `session` and verify all 8 slots + hint are readable;
/// 2) tombstone & A/B-mirror every present, corrupt, or unmirrored slot;
/// 3) clear & A/B-mirror `newt_net_hint`;
/// 4) re-verify `session` continuity and cleared state of all 8 slots + hint;
/// 5) verify `session` continuity BEFORE EACH key erase (`Primary`, then `Extra`).
pub fn forget_all_wifi_networks(
    card: &mut dyn WifiCardBackend,
    keys: &mut dyn MultiWifiKeyBackend,
    scopes: &dyn ScopedSecrets,
    wipe: &dyn NativeWipe,
    work: &mut Work<'_>,
) -> ForgetAllReport {
    let mut report = ForgetAllReport {
        status: ForgetAllStatus::UnreadableInventory,
        slots: [WifiCommit::NotSaved; MAX_NETWORKS],
        hint: WifiCommit::NotSaved,
        primary_key: WifiCommit::NotSaved,
        extra_key: WifiCommit::NotSaved,
    };
    let Some(session) = card.card_session() else {
        return report;
    };
    if !card.readback_durable() {
        return report;
    }
    let mut targets = [ExpectedSlotTarget::None; MAX_NETWORKS];
    for index in WifiSlotIndex::ALL {
        let i = index.as_usize();
        match load_wifi_slot_raw(card, index) {
            Load::Empty => {
                if !namespace_clean_empty(card, session, index.namespace()) {
                    return report;
                }
            }
            Load::Corrupt => targets[i] = ExpectedSlotTarget::Corrupt,
            Load::Loaded(rec) => {
                if rec.sealed.network {
                    targets[i] = ExpectedSlotTarget::Live(rec.sealed.nonce);
                } else if !slot_both_match_empty(card, index) {
                    targets[i] = ExpectedSlotTarget::EmptyRecord;
                }
            }
            Load::Ambiguous | Load::Failed => return report,
        }
        if card.card_session() != Some(session) {
            return report;
        }
    }
    let hint_target = match load_wifi_hint(card) {
        Load::Empty => {
            if !namespace_clean_empty(card, session, HINT_NAMESPACE) {
                return report;
            }
            ExpectedHintTarget::None
        }
        Load::Corrupt => ExpectedHintTarget::Corrupt,
        Load::Loaded(WifiHint { target: Some(t) }) => ExpectedHintTarget::Live(t),
        Load::Loaded(WifiHint { target: None }) => {
            if hint_both_slots_empty(card) {
                ExpectedHintTarget::None
            } else {
                ExpectedHintTarget::EmptyRecord
            }
        }
        Load::Ambiguous | Load::Failed => return report,
    };
    if card.card_session() != Some(session) {
        return report;
    }
    for i in 0..MAX_NETWORKS {
        if targets[i] == ExpectedSlotTarget::None {
            report.slots[i] = WifiCommit::Saved;
        }
    }
    if hint_target == ExpectedHintTarget::None {
        report.hint = WifiCommit::Saved;
    }
    report.status = ForgetAllStatus::Incomplete;

    // Tombstone in reverse priority order (7..=0) so an interruption never removes
    // a higher-priority slot (e.g. secured index 0) while leaving a lower-priority
    // duplicate eligible for promotion.
    for index in WifiSlotIndex::ALL.into_iter().rev() {
        let i = index.as_usize();
        let expected = targets[i];
        if expected == ExpectedSlotTarget::None {
            continue;
        }
        if card.card_session() != Some(session) {
            return report;
        }
        report.slots[i] = commit_wifi_slot_mirrored_tombstone_in_session(
            card,
            session,
            index,
            |snap| expected.matches(snap),
        );
        if report.slots[i] != WifiCommit::Saved {
            return report;
        }
    }
    if hint_target != ExpectedHintTarget::None {
        if card.card_session() != Some(session) {
            return report;
        }
        report.hint = clear_wifi_hint_in_session(card, session, |snap| {
            hint_target.matches(snap)
        });
        if report.hint != WifiCommit::Saved {
            return report;
        }
    }
    if card.card_session() != Some(session)
        || !card.readback_durable()
        || !WifiSlotIndex::ALL.iter().all(|&idx| slot_verified_cleared(card, session, idx))
        || !hint_verified_cleared(card, session)
    {
        return report;
    }
    for key_slot in [WifiKeySlot::Primary, WifiKeySlot::Extra] {
        if card.card_session() != Some(session) {
            return report;
        }
        let mut commit = WifiCommit::Unconfirmed;
        let mut aborted = false;
        let mut short_expected = [0u8; 32];
        scopes.with_key(work.key.borrow(), wipe, &mut |expected_key| {
            let inspection = inspect_wifi_key_for_erase(
                keys,
                key_slot,
                expected_key,
                &mut short_expected,
                wipe,
            );
            if card.card_session() != Some(session) {
                expected_key.clear(wipe);
                wipe.wipe(&mut short_expected);
                aborted = true;
                return;
            }
            commit = match inspection {
                KeyEraseInspection::Missing => {
                    if keys.backend().readback_durable() {
                        WifiCommit::Saved
                    } else {
                        WifiCommit::Unconfirmed
                    }
                }
                KeyEraseInspection::Present => erase_wifi_key_slot_checked(
                    keys,
                    key_slot,
                    ExpectedKeyErase::Present(expected_key.bytes()),
                    work.readback,
                    work.observed.borrow(),
                    scopes,
                    wipe,
                    || card.card_session() == Some(session),
                ),
                KeyEraseInspection::MalformedShort(len) => erase_wifi_key_slot_checked(
                    keys,
                    key_slot,
                    ExpectedKeyErase::MalformedShort { len, bytes: &short_expected[..len] },
                    work.readback,
                    work.observed.borrow(),
                    scopes,
                    wipe,
                    || card.card_session() == Some(session),
                ),
                KeyEraseInspection::UnverifiableMalformed => WifiCommit::NotSaved,
                KeyEraseInspection::Failed => WifiCommit::Unconfirmed,
            };
            expected_key.clear(wipe);
            wipe.wipe(&mut short_expected);
        });
        if aborted {
            return report;
        }
        if key_slot == WifiKeySlot::Primary {
            report.primary_key = commit;
        } else {
            report.extra_key = commit;
        }
    }
    if card.card_session() == Some(session)
        && report.primary_key == WifiCommit::Saved
        && report.extra_key == WifiCommit::Saved
    {
        report.status = ForgetAllStatus::Completed;
    }
    report
}
