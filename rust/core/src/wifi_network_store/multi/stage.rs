// SPDX-License-Identifier: MIT
//! Allocation-free multi-network Wi-Fi upsert planning and stage-before-commit
//! workflows: exact raw-SSID matching, capacity refusal, downgrade guard,
//! two-key absence verification, session-bound staging, and full revalidation
//! before card commit.
#![forbid(unsafe_code)]

use super::{
    IndexedSealedWifi, MultiWifiKeyBackend, WifiCardBackend, WifiKeyReadStatus, WifiSlotIndex,
    associated_for, commit_wifi_slot_record_in_session, read_wifi_key_slot, write_wifi_key_slot,
};
use super::ops::{
    EmptySlotIdentity, WifiInventory, WifiSecurity, WifiSlotEntry, WifiSlotRestoreReport,
    choice_matches, open_sealed_slot, restore_wifi_slot, scan_wifi_inventory,
};
use super::super::{NAME_BYTES, NONCE_BYTES, PASSWORD_BYTES, SealedWifiNetwork};
use super::super::workflow::{
    Cipher, NativeWipe, Random, RecordLoad, ScopedSecrets, Secret, WifiChoice, WifiCommit, Work,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UpsertPlan {
    Create {
        target: WifiSlotIndex,
    },
    Update {
        target: WifiSlotIndex,
        prior_nonce: [u8; NONCE_BYTES],
        /// Bitmask of any conflicting duplicate slots holding the exact same raw SSID.
        duplicate_mask: u8,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum UpsertRefusal {
    InvalidInput,
    IncompleteInventory,
    SecurityDowngrade,
    AtCapacity,
}

/// Pure exact-SSID-byte upsert decision over a complete 8-slot inventory.
/// Refuses incomplete inventory (preventing hidden duplicate/downgrade bypasses
/// and damaged-slot recycling), never case-folds, never evicts at 8/8, and
/// never downgrades secured -> open.
pub fn plan_wifi_upsert(
    inv: &WifiInventory,
    ssid: &[u8],
    proposed_security: WifiSecurity,
) -> Result<UpsertPlan, UpsertRefusal> {
    if ssid.is_empty() || ssid.len() > NAME_BYTES || ssid.contains(&0) {
        return Err(UpsertRefusal::InvalidInput);
    }
    if !inv.is_complete() {
        return Err(UpsertRefusal::IncompleteInventory);
    }
    let mut primary_match: Option<WifiSlotEntry> = None;
    let mut duplicate_mask: u8 = 0;
    let mut any_secured = false;
    for entry in inv.entries.iter().flatten() {
        if entry.ssid_bytes() == ssid {
            if entry.security() == WifiSecurity::Secured {
                any_secured = true;
            }
            match primary_match {
                None => primary_match = Some(*entry),
                Some(_) => duplicate_mask |= 1u8 << entry.index().as_u8(),
            }
        }
    }
    if let Some(existing) = primary_match {
        if any_secured && proposed_security == WifiSecurity::Open {
            return Err(UpsertRefusal::SecurityDowngrade);
        }
        return Ok(UpsertPlan::Update {
            target: existing.index(),
            prior_nonce: *existing.nonce(),
            duplicate_mask,
        });
    }
    inv.first_proven_empty()
        .map(|target| UpsertPlan::Create { target })
        .ok_or(UpsertRefusal::AtCapacity)
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum ExpectedTargetPrior {
    CreateEmpty(EmptySlotIdentity),
    UpdateLive([u8; NONCE_BYTES]),
}

/// Caller-lent sealed candidate ready to commit after radio test succeeds.
/// Holds ZERO plaintext password and ZERO key bytes, is deliberately non-`Copy`
/// and non-`Clone`, and binds its creation/update target to the exact prior
/// empty-state identity & generation (or live nonce) so intervening saves and
/// removals invalidate stale candidates.
#[derive(Eq, PartialEq)]
pub struct StagedWifiNetwork {
    index: WifiSlotIndex,
    security: WifiSecurity,
    ssid_len: u8,
    ssid: [u8; NAME_BYTES],
    expected_prior: ExpectedTargetPrior,
    duplicate_mask: u8,
    card_session: u64,
    inventory_fingerprint: u32,
    record: IndexedSealedWifi,
}

impl StagedWifiNetwork {
    pub const fn index(&self) -> WifiSlotIndex { self.index }
    pub const fn security(&self) -> WifiSecurity { self.security }
    pub const fn duplicate_mask(&self) -> u8 { self.duplicate_mask }
    pub const fn nonce(&self) -> &[u8; NONCE_BYTES] { &self.record.sealed.nonce }
    pub const fn sealed(&self) -> &SealedWifiNetwork { &self.record.sealed }
    pub fn ssid_bytes(&self) -> &[u8] {
        let len = usize::from(self.ssid_len).min(NAME_BYTES);
        &self.ssid[..len]
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StageError {
    CardUnavailable,
    Refused(UpsertRefusal),
    KeyMalformed,
    KeyFailed,
    LiveAuthorityWithoutKey,
    KeyCommit(WifiCommit),
    SealFailed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StageReport {
    pub key_written: bool,
    pub key: WifiCommit,
}

/// Stage a candidate network record into caller-lent `staged` BEFORE running a
/// radio test (which consumes/wipes the entered password). Requires a mounted
/// card and complete inventory; requires consistent durable proven absence
/// across both key reads before generating `newt_wifi/key` or `newt_wifi/extra`.
pub fn stage_wifi_network(
    card: &mut dyn WifiCardBackend,
    keys: &mut dyn MultiWifiKeyBackend,
    cipher: &mut dyn Cipher,
    random: &mut dyn Random,
    scopes: &dyn ScopedSecrets,
    wipe: &dyn NativeWipe,
    ssid: &[u8],
    password: &dyn Secret<PASSWORD_BYTES>,
    work: &mut Work<'_>,
    staged: &mut Option<StagedWifiNetwork>,
) -> Result<StageReport, StageError> {
    *staged = None;
    let Some(session) = card.card_session() else {
        return Err(StageError::CardUnavailable);
    };
    if !card.readback_durable() {
        return Err(StageError::CardUnavailable);
    }
    let pass_len = password.size();
    if ssid.is_empty() || ssid.len() > NAME_BYTES || ssid.contains(&0) || pass_len > PASSWORD_BYTES {
        return Err(StageError::Refused(UpsertRefusal::InvalidInput));
    }
    let security = if pass_len == 0 { WifiSecurity::Open } else { WifiSecurity::Secured };
    let inv = scan_wifi_inventory(card, keys, cipher, scopes, wipe, work);
    if !inv.card_available || card.card_session() != Some(session) {
        return Err(StageError::CardUnavailable);
    }
    let plan = plan_wifi_upsert(&inv, ssid, security).map_err(StageError::Refused)?;
    let (target, expected_prior, duplicate_mask) = match plan {
        UpsertPlan::Create { target } => {
            let Some(empty_id) = inv.empty_identity(target) else {
                return Err(StageError::Refused(UpsertRefusal::IncompleteInventory));
            };
            (target, ExpectedTargetPrior::CreateEmpty(empty_id), 0)
        }
        UpsertPlan::Update { target, prior_nonce, duplicate_mask } => {
            (target, ExpectedTargetPrior::UpdateLive(prior_nonce), duplicate_mask)
        }
    };
    let key_slot = target.key_slot();
    let inv_key = inv.key_status(key_slot);
    match inv_key {
        WifiKeyReadStatus::Malformed => return Err(StageError::KeyMalformed),
        WifiKeyReadStatus::Failed => return Err(StageError::KeyFailed),
        WifiKeyReadStatus::Present | WifiKeyReadStatus::Missing => {}
    }
    let mut report = StageReport { key_written: false, key: WifiCommit::Saved };
    let mut outcome: Result<StagedWifiNetwork, StageError> = Err(StageError::SealFailed);
    scopes.with_key(work.key.borrow(), wipe, &mut |key| {
        let current_key = read_wifi_key_slot(keys, key_slot, key, wipe);
        match (inv_key, current_key) {
            (WifiKeyReadStatus::Present, WifiKeyReadStatus::Present) => {}
            (WifiKeyReadStatus::Missing, WifiKeyReadStatus::Missing) => {
                if card.card_session() != Some(session) {
                    outcome = Err(StageError::CardUnavailable);
                    return;
                }
                if !inv.is_complete() || !inv.group_proven_empty(key_slot) {
                    outcome = Err(StageError::LiveAuthorityWithoutKey);
                    return;
                }
                report.key_written = true;
                report.key = write_wifi_key_slot(
                    keys,
                    key_slot,
                    random,
                    key,
                    work.observed.borrow(),
                    work.readback,
                    scopes,
                    wipe,
                );
                if report.key != WifiCommit::Saved {
                    outcome = Err(StageError::KeyCommit(report.key));
                    return;
                }
            }
            (_, WifiKeyReadStatus::Malformed) => {
                outcome = Err(StageError::KeyMalformed);
                return;
            }
            _ => {
                // Inconsistent or failing read between inventory and staging: refuse.
                outcome = Err(StageError::KeyFailed);
                return;
            }
        }
        work.plain.fill(0);
        work.plain[0] = ssid.len() as u8;
        work.plain[1..1 + ssid.len()].copy_from_slice(ssid);
        work.plain[1 + NAME_BYTES] = pass_len as u8;
        work.plain[2 + NAME_BYTES..2 + NAME_BYTES + pass_len]
            .copy_from_slice(&password.bytes()[..pass_len]);
        let mut sealed = SealedWifiNetwork { network: true, ..SealedWifiNetwork::default() };
        let header = associated_for(target, true);
        let ok = random.fill(&mut sealed.nonce)
            && cipher.seal(
                key.bytes(),
                &sealed.nonce,
                &header,
                work.plain,
                &mut sealed.cipher,
                &mut sealed.tag,
            );
        wipe.wipe(work.plain);
        key.clear(wipe);
        if !ok {
            outcome = Err(StageError::SealFailed);
            return;
        }
        let mut ssid_buf = [0u8; NAME_BYTES];
        ssid_buf[..ssid.len()].copy_from_slice(ssid);
        outcome = Ok(StagedWifiNetwork {
            index: target,
            security,
            ssid_len: ssid.len() as u8,
            ssid: ssid_buf,
            expected_prior,
            duplicate_mask,
            card_session: session,
            inventory_fingerprint: inv.fingerprint(),
            record: IndexedSealedWifi { index: target, sealed },
        });
    });
    match outcome {
        Ok(candidate) => {
            if card.card_session() != Some(session) {
                return Err(StageError::CardUnavailable);
            }
            *staged = Some(candidate);
            Ok(report)
        }
        Err(err) => Err(err),
    }
}

/// Commit a staged network after radio test succeeds and radio is off.
/// Revalidates original staging `card_session`, full card inventory fingerprint,
/// current upsert decision, live key readability of the staged ciphertext, and
/// the exact expected prior slot (including two-copy durable emptiness) INSIDE
/// the single read-write transaction before mutating the card, then verifies
/// authenticated restore on the same session.
pub fn commit_staged_wifi_network(
    card: &mut dyn WifiCardBackend,
    keys: &mut dyn MultiWifiKeyBackend,
    cipher: &mut dyn Cipher,
    scopes: &dyn ScopedSecrets,
    wipe: &dyn NativeWipe,
    staged: &StagedWifiNetwork,
    work: &mut Work<'_>,
) -> WifiCommit {
    let session = staged.card_session;
    if card.card_session() != Some(session) {
        return WifiCommit::NotSaved;
    }
    if !card.readback_durable() {
        return WifiCommit::Unconfirmed;
    }
    let inv = scan_wifi_inventory(card, keys, cipher, scopes, wipe, work);
    if !inv.is_complete()
        || inv.fingerprint() != staged.inventory_fingerprint
        || card.card_session() != Some(session)
    {
        return WifiCommit::NotSaved;
    }
    let same_plan = match (
        staged.expected_prior,
        plan_wifi_upsert(&inv, staged.ssid_bytes(), staged.security),
    ) {
        (ExpectedTargetPrior::CreateEmpty(expected_empty), Ok(UpsertPlan::Create { target })) => {
            target == staged.index && inv.empty_identity(target) == Some(expected_empty)
        }
        (ExpectedTargetPrior::UpdateLive(prior), Ok(UpsertPlan::Update { target, prior_nonce, .. })) => {
            target == staged.index && prior_nonce == prior
        }
        _ => false,
    };
    if !same_plan {
        return WifiCommit::NotSaved;
    }
    // Verify the current NVS key still authenticates the staged ciphertext before any card write.
    let mut pre_choice = WifiChoice::default();
    let mut pre_report = WifiSlotRestoreReport::empty(staged.index);
    pre_report.record = RecordLoad::Loaded;
    open_sealed_slot(
        keys,
        cipher,
        scopes,
        wipe,
        staged.index,
        &staged.record.sealed,
        &mut pre_choice,
        None,
        work,
        &mut pre_report,
    );
    if !choice_matches(
        &pre_choice,
        &pre_report,
        staged.ssid_bytes(),
        staged.security,
        &staged.record.sealed.nonce,
    ) || card.card_session() != Some(session)
    {
        return WifiCommit::NotSaved;
    }
    let expected_prior = staged.expected_prior;
    let commit = commit_wifi_slot_record_in_session(
        card,
        session,
        staged.index,
        &staged.record.sealed,
        |snap| match expected_prior {
            ExpectedTargetPrior::CreateEmpty(EmptySlotIdentity::Absent) => {
                snap.current.is_none() && !snap.present
            }
            ExpectedTargetPrior::CreateEmpty(EmptySlotIdentity::MirroredTombstone(seq)) => {
                snap.current.is_some_and(|rec| !rec.sealed.network)
                    && snap.both_match_durable
                    && snap.selected_sequence == Some(seq)
            }
            ExpectedTargetPrior::UpdateLive(prior) => {
                snap.current.is_some_and(|rec| rec.sealed.network && rec.sealed.nonce == prior)
            }
        },
    );
    if commit != WifiCommit::Saved {
        return commit;
    }
    let mut choice = WifiChoice::default();
    let verify = restore_wifi_slot(
        card,
        keys,
        cipher,
        scopes,
        wipe,
        staged.index,
        &mut choice,
        None,
        work,
    );
    if card.card_session() == Some(session)
        && choice_matches(
            &choice,
            &verify,
            staged.ssid_bytes(),
            staged.security,
            &staged.record.sealed.nonce,
        )
    {
        WifiCommit::Saved
    } else {
        WifiCommit::Unconfirmed
    }
}
