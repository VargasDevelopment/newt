// SPDX-License-Identifier: MIT

//! Live Suite 1 -> Suite 2 (`kind = 8`) upgrade rotation and paper Recovery
//! Backup code verification/derivation.
//!
//! Cryptographic invariant: the main Newt holds only the Recovery Backup's
//! public keys in `VerifiedRoster.recovery`, never the 32-byte paper secret.
//! Upgrading a Suite 1 collection that has a Recovery Backup requires the
//! reader to re-enter their existing 110-character paper Recovery Backup code.
//! We verify both its `BackupAnchor` digest and its Suite 1 X25519 public key
//! against the verified roster before transiently deriving the Suite 2 X-Wing
//! `ek` via `HKDF-SHA256(secret, "newt-hub-recovery-xwing-v2")`, immediately
//! zeroizing the paper secret and intermediate seeds on ALL exit paths.

use super::*;
use crate::hub_wire::VerifyRemoval;
use newt_core::hub_roster_state::{self as roster_state, Change, Piece, Roster};
use newt_hub_protocol::{
    Encoder, backup::Backup,
    crypto::{hkdf_sha256, sha256, wrap_public, xwing},
    device::{credentials::{DeviceCredentials, Trust}, pairing::EpochKeys, seal::open_cutover_key},
    roster::{Checkpoint, P256, UpgradePlan, VerifiedRoster},
    wire::{Codec, Form, Name, Suite, V1Bounds, View, core_suites, genesis_suites},
};
use zeroize::Zeroizing;

/// Domain separator for Suite 1 Recovery Backup X25519 wrap key derivation
/// from the 32-byte offline paper recovery secret.
pub const RECOVERY_X25519_V1_INFO: &[u8] = b"newt-hub-recovery-x25519-v1";

/// Maximum encoded size of `Form::BackupAnchor` (`[28, collection, origin, trust]`).
const MAX_BACKUP_ANCHOR: usize = 704;

const _: () = assert!(
    MAX_PACKAGE + SECTOR + roster_state::PART + crate::hub_loan::ROSTER
        <= newt_core::frame::FRAME_BYTES
);
const _: () = assert!(
    newt_core::frame::FRAME_BYTES - roster_state::MAX_BODY_V2 - crate::hub_loan::ROSTER
        >= MAX_BACKUP_ANCHOR + xwing::SCRATCH_MIN_RAW
);

/// Why a Suite 1 -> Suite 2 (`kind = 8`) upgrade cannot start or proceed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UpgradeError {
    NotMainAuthority,
    AlreadyUpgraded,
    PeerUpgradeRequired,
    PaperCodeRequired,
    InvalidPaperCode,
    WrongPaperCode,
    Crypto,
    Storage,
}

/// Summary of the current verified parent roster CBOR for `kind = 8` checks.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RosterSummary {
    pub suite: Suite,
    pub min_suite: Suite,
    pub device_count: usize,
    pub authority_id: [u8; 16],
    pub recovery_id: Option<[u8; 16]>,
}

/// Verify the per-group weighted mod-32 checksum used by `Backup::encode`
/// (`group` is 0-indexed `0..16`; `indices` holds the 6 or 5 Base32 symbol
/// indices `0..32` of that group including its trailing check symbol).
pub fn check_paper_group(group: usize, indices: &[u8]) -> bool {
    let expected_len = if group == 15 { 5 } else { 6 };
    if group >= 16 || indices.len() != expected_len {
        return false;
    }
    let plen = expected_len - 1;
    let mut check = group + 1;
    for (i, &idx) in indices[..plen].iter().enumerate() {
        if idx >= 32 {
            return false;
        }
        check += (2 * (i + 1) - 1) * usize::from(idx);
    }
    usize::from(indices[plen]) == check % 32
}

fn ct_eq_32(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for i in 0..32 { diff |= a[i] ^ b[i]; }
    core::hint::black_box(diff) == 0
}

/// A canonical package layout borrowed from its journal buffer.
struct SavedCutover<'a> {
    commit: SavedCommit<'a>,
    signed: View<'a>,
    body: View<'a>,
    core: View<'a>,
    intent: &'a Hash,
    wraps: &'a [u8],
    count: usize,
}

impl<'a> SavedCutover<'a> {
    fn decode(p256: P256, package: &'a [u8]) -> Option<Self> {
        // The pinned protocol validates the entire package but exposes only
        // its checkpoint. Frame the validated slices for the public wire codec.
        let commit = SavedCommit::decode(p256, package).ok()?;
        let [0x83, 0x58, 0x20, rest @ ..] = package else { return None; };
        let (intent, rest) = rest.split_first_chunk::<32>()?;
        let (signed, wraps) = super::merkle::cbor_item(rest, 0)?;
        let (&header, wraps) = wraps.split_first()?;
        let count = usize::from(header.checked_sub(0x80)?);
        if count > MAX_DEVICES + 1 { return None; }
        let codec = Codec::new(&V1Bounds, |_| Ok(true));
        let signed = codec.decode(Form::SignedSuccessor, signed).ok()?;
        let body = codec.decode(Form::SignedBody, signed.field(0).ok()?.encoded()).ok()?;
        let core = codec.decode(Form::Core, body.field(0).ok()?.encoded()).ok()?;
        Some(Self { commit, signed, body, core, intent, wraps, count })
    }

    fn checkpoint(&self) -> Option<Checkpoint> {
        self.commit.checkpoint().ok()
    }

    fn kind(&self) -> Option<u64> {
        self.core.field(4).ok()?.uint().ok()
    }

    fn signed(&self) -> &'a [u8] {
        self.signed.encoded()
    }

    fn signature(&self) -> Option<&'a [u8; 64]> {
        self.signed.field(1).ok()?.bytes().ok()?.try_into().ok()
    }

    fn wrap_for(&self, codec: &Codec<'_>, id: &[u8; 16]) -> Option<&'a [u8]> {
        let mut wraps = self.wraps;
        for _ in 0..self.count {
            let (raw, rest) = super::merkle::cbor_item(wraps, 0)?;
            wraps = rest;
            let wrap = codec.decode(Form::Wrap, raw).ok()?;
            let header = codec.decode(Form::WrapHeader, wrap.field(0).ok()?.encoded()).ok()?;
            if header.field(5).ok()?.bytes().ok()? == id {
                return Some(wrap.encoded());
            }
        }
        None
    }

    fn proves_parent(&self, removal: &Removal) -> Option<()> {
        let child = self.checkpoint()?;
        let parent = &removal.parent;
        (child.collection == parent.collection
            && child.version == parent.version.checked_add(1)?
            && child.epoch == parent.epoch.checked_add(1)?
            && self.core.field(3).ok()?.bytes().ok()? == parent.head
            && sha256(self.core.encoded()) == removal.core
            && *self.intent == removal.intent).then_some(())
    }
}

/// Verify the signature against the authority in an authenticated child body.
/// The caller proves the child core against a verified parent or an NVS-bound
/// draft before using the child to recover its authority.
#[inline(never)]
pub(super) fn verify_signed_successor<P: P256Port>(
    signed_bytes: &[u8], expected_head: &Hash, authority_id: &[u8; 16],
) -> bool {
    fn authority_signature<'a>(
        point: newt_hub_protocol::wire::P256PointCheck, signed_bytes: &'a [u8], expected_head: &Hash, authority_id: &[u8; 16],
    ) -> Option<(&'a [u8; 65], &'a [u8; 64])> {
        let codec = Codec::new(&V1Bounds, point);
        let signed = codec.decode(Form::SignedSuccessor, signed_bytes).ok()?;
        let body = codec.decode(Form::SignedBody, signed.field(0).ok()?.encoded()).ok()?;
        let sig = signed.field(1).ok()?.bytes().ok()?.try_into().ok()?;
        if sha256(body.encoded()) != *expected_head || sig == &super::UNSIGNED { return None; }
        let core = codec.decode(Form::Core, body.field(0).ok()?.encoded()).ok()?;
        for device in core.named(Name::Devices).ok()?.items().ok()? {
            let device = codec.decode(Form::Device, device.ok()?.encoded()).ok()?;
            if device.named(Name::Id).ok()?.bytes().ok()? == authority_id
                && device.named(Name::Role).ok()?.uint().ok()? == 1
            {
                return Some((device.named(Name::Signing).ok()?.bytes().ok()?.try_into().ok()?, sig));
            }
        }
        None
    }
    authority_signature(P::point, signed_bytes, expected_head, authority_id)
        .is_some_and(|(public, sig)| newt_hub_protocol::ecdsa::verify::<P>(public, expected_head, sig) == Ok(true))
}

pub(super) struct AuthenticatedCutover<'a> {
    pub(super) checkpoint: Checkpoint,
    saved: SavedCutover<'a>,
}

impl<'a> AuthenticatedCutover<'a> {
    pub(super) fn body(&self) -> &'a [u8] {
        self.saved.body.encoded()
    }

    pub(super) fn verify(self, roster: &mut VerifiedRoster, plan: &Removal) -> Option<VerifiedCommit<'a>> {
        self.saved.commit.verify(roster, &plan.intent, &plan.core).ok()
    }
}

/// Restore the draft signature bytes only for its NVS-bound HMAC check.
#[inline(never)]
pub(super) fn authenticate_saved<'a, P: P256Port>(
    package: &'a mut [u8], stored: &Journal, removal: &Removal, sealing_key: &Hash,
    key_record: &mut [u8; CUTOVER_RECORD], authority_id: &[u8; 16],
) -> Option<AuthenticatedCutover<'a>> {
    if !stored.can_publish() || stored.phase() != Phase::Signed(package.len())
        || stored.target()? != &removal.target
    {
        return None;
    }
    let (checkpoint, offset, signature) = {
        let saved = SavedCutover::decode(P256::of::<P>(), package)?;
        if saved.kind()? != u64::from(removal.kind as u8) { return None; }
        saved.proves_parent(removal)?;
        let checkpoint = saved.checkpoint()?;
        let signature = saved.signature()?;
        if signature == &UNSIGNED { return None; }
        let offset = signature.as_ptr() as usize - package.as_ptr() as usize;
        (checkpoint, offset, *signature)
    };
    let epoch_key = open_cutover_key(sealing_key, &removal.parent.collection,
        &removal.intent, &removal.core, key_record).ok()?;
    package.get_mut(offset..offset + 64)?.copy_from_slice(&UNSIGNED);
    let authentic = authentic_draft(sealing_key, &epoch_key, package, stored.tag());
    package.get_mut(offset..offset + 64)?.copy_from_slice(&signature);
    if !authentic { return None; }
    let saved = SavedCutover::decode(P256::of::<P>(), package)?;
    verify_signed_successor::<P>(saved.signed(), &checkpoint.head, authority_id)
        .then_some(AuthenticatedCutover { checkpoint, saved })
}

/// Derive the Suite 1 Recovery Backup X25519 public wrap key from the 32-byte
/// paper secret, wiping the transient X25519 private scalar immediately.
#[inline(never)]
pub fn recovery_v1_wrap_public(backup: &Backup) -> Result<[u8; 32], UpgradeError> {
    let mut seed = Zeroizing::new([0u8; 32]);
    hkdf_sha256(None, backup.secret(), RECOVERY_X25519_V1_INFO, &mut seed[..])
        .map_err(|_| UpgradeError::Crypto)?;
    Ok(wrap_public(&seed))
}

/// Encode the canonical `Form::BackupAnchor` for `credentials` (`[28, collection,
/// origin, trust]`) and validate it against `codec`.
#[inline(never)]
pub fn encode_backup_anchor<'a>(
    codec: &Codec<'_>, credentials: &DeviceCredentials, out: &'a mut [u8],
) -> Result<&'a [u8], UpgradeError> {
    encode_backup_anchor_opt(codec, credentials, out).ok_or(UpgradeError::Crypto)
}

fn encode_backup_anchor_opt<'a>(
    codec: &Codec<'_>, credentials: &DeviceCredentials, out: &'a mut [u8],
) -> Option<&'a [u8]> {
    let mut enc = Encoder::new(out);
    enc.array(4).ok()?;
    enc.uint(Form::BackupAnchor as u64).ok()?;
    enc.bytes(&credentials.checkpoint.collection).ok()?;
    enc.text(credentials.origin.as_str()).ok()?;
    match &credentials.trust {
        Trust::Ca => {
            enc.array(2).ok()?;
            enc.uint(Form::CaTrust as u64).ok()?;
            enc.text(credentials.origin.host()).ok()?;
        }
        Trust::Pin(pin) => {
            enc.array(3).ok()?;
            enc.uint(Form::PinTrust as u64).ok()?;
            enc.text(credentials.origin.as_str()).ok()?;
            enc.bytes(pin).ok()?;
        }
    }
    codec.validate(Form::BackupAnchor, enc.finish()).ok()
}

/// Inspect a verified parent CBOR object (`Genesis` or `SignedBody`) for
/// suite/min_suite, member count, authority ID, and optional recovery ID.
/// Callers MUST verify `parent_cbor` against `VerifiedRoster`.
#[inline(never)]
pub fn roster_summary(parent_cbor: &[u8]) -> Result<RosterSummary, UpgradeError> {
    parse_roster_summary(parent_cbor).ok_or(UpgradeError::Storage)
}

fn parse_roster_summary(parent_cbor: &[u8]) -> Option<RosterSummary> {
    let codec = Codec::new(&V1Bounds, |_| Ok(true));
    if let Ok(genesis) = codec.decode(Form::Genesis, parent_cbor) {
        let (suite, min_suite) = genesis_suites(genesis).ok()?;
        let initial = codec.decode(Form::Device, genesis.named(Name::Initial).ok()?.encoded()).ok()?;
        let authority_id = initial.named(Name::Id).ok()?.bytes().ok()?.try_into().ok()?;
        return Some(RosterSummary {
            suite, min_suite, device_count: 1, authority_id, recovery_id: None,
        });
    }
    let body = codec.decode(Form::SignedBody, parent_cbor).ok()?;
    let core = codec.decode(Form::Core, body.field(0).ok()?.encoded()).ok()?;
    let (suite, min_suite) = core_suites(core).ok()?;
    let mut count = 0;
    let mut authority = None;
    for item in core.named(Name::Devices).ok()?.items().ok()? {
        let device = codec.decode(Form::Device, item.ok()?.encoded()).ok()?;
        if device.named(Name::Role).ok()?.uint().ok()? == 1 {
            authority = Some(device.named(Name::Id).ok()?.bytes().ok()?.try_into().ok()?);
        }
        count += 1;
    }
    let recovery = core.named(Name::Recovery).ok()?;
    let recovery_id = if recovery.is_null() {
        None
    } else {
        let recovery = codec.decode(Form::Recovery, recovery.encoded()).ok()?;
        Some(recovery.named(Name::Id).ok()?.bytes().ok()?.try_into().ok()?)
    };
    Some(RosterSummary { suite, min_suite, device_count: count, authority_id: authority?, recovery_id })
}

/// Extract an already-present Suite 2 X-Wing Recovery Backup public key from a
/// `(suite = 2, min_suite = 1)` roster so raising `min_suite` from 1 -> 2 does
/// not ask the reader to re-enter their paper code unnecessarily.
#[inline(never)]
pub fn extract_existing_recovery_v2(
    roster: &VerifiedRoster, parent_cbor: &[u8], out: &mut [u8; xwing::PK_LEN],
) -> Result<(), UpgradeError> {
    if roster.suite() != Suite::V2 || roster.min_suite() >= Suite::V2 {
        return Err(UpgradeError::AlreadyUpgraded);
    }
    let rec_id = roster_summary(parent_cbor)?.recovery_id.ok_or(UpgradeError::Storage)?;
    let raw = roster.extract_wrap_key(parent_cbor, &rec_id).map_err(|_| UpgradeError::Storage)?;
    let pk: &[u8; xwing::PK_LEN] = raw.try_into().map_err(|_| UpgradeError::Storage)?;
    *out = *pk;
    Ok(())
}

/// Verify a re-entered 110-character paper Recovery Backup code against both
/// `BackupAnchor` and the verified Suite 1 roster's Recovery public key, then
/// transiently derive its Suite 2 X-Wing `ek` (`1,216 B`) into `out` via
/// `HKDF-SHA256(secret, "newt-hub-recovery-xwing-v2")`.
///
/// Zeroizes the paper secret, intermediate seeds, and `scratch` on ALL exit paths
/// and keeps large buffers off the stack.
#[inline(never)]
pub fn verify_and_derive_recovery_v2(
    credentials: &DeviceCredentials, roster: &VerifiedRoster, parent_cbor: &[u8],
    paper_code: &[u8], scratch: &mut [u8], out: &mut [u8; xwing::PK_LEN],
) -> Result<(), UpgradeError> {
    let scratch = WipeSlice(scratch);
    if roster.suite() != Suite::V1 || roster.min_suite() >= Suite::V2 {
        return Err(UpgradeError::AlreadyUpgraded);
    }
    let summary = roster_summary(parent_cbor)?;
    let rec_id = summary.recovery_id.ok_or(UpgradeError::WrongPaperCode)?;
    let expected_raw = roster.extract_wrap_key(parent_cbor, &rec_id).map_err(|_| UpgradeError::Storage)?;
    let expected_v1_pk: &[u8; 32] = expected_raw.try_into().map_err(|_| UpgradeError::Storage)?;

    let backup = Backup::decode(paper_code).map_err(|_| UpgradeError::InvalidPaperCode)?;
    let codec = Codec::new(&V1Bounds, |_| Ok(true));
    let (anchor_buf, xwing_scratch) = scratch.0
        .split_first_chunk_mut::<MAX_BACKUP_ANCHOR>()
        .ok_or(UpgradeError::Crypto)?;
    let anchor = encode_backup_anchor(&codec, credentials, anchor_buf)?;
    if !backup.matches_anchor(&codec, anchor) {
        return Err(UpgradeError::WrongPaperCode);
    }
    let derived_v1_pk = recovery_v1_wrap_public(&backup)?;
    if !ct_eq_32(&derived_v1_pk, expected_v1_pk) {
        return Err(UpgradeError::WrongPaperCode);
    }
    derive_xwing_pk_into(&backup, xwing_scratch, out)
}

#[inline(never)]
fn derive_xwing_pk_into(
    backup: &Backup, scratch: &mut [u8], out: &mut [u8; xwing::PK_LEN],
) -> Result<(), UpgradeError> {
    *out = backup.xwing_wrap_public(scratch).map_err(|_| UpgradeError::Crypto)?;
    Ok(())
}

/// Build the canonical `kind = 8` (`suite = 2, min_suite = 2`) rotation plan
/// (`Removal`) for an existing Suite 1 (or `(suite = 2, min_suite = 1)`)
/// collection. Uses `work` sequentially for X-Wing key validation and CBOR
/// encoding, wiping `work` on every exit path.
#[inline(never)]
pub fn plan_upgrade(
    roster: &VerifiedRoster, parent_cbor: &[u8], authority_id: [u8; 16],
    devices: &[(&[u8; 16], &[u8])], recovery_v2_pk: Option<&[u8]>,
    work: &mut [u8],
) -> Result<Removal, UpgradeError> {
    let work = WipeSlice(work);
    if roster.suite() >= Suite::V2 && roster.min_suite() >= Suite::V2 {
        return Err(UpgradeError::AlreadyUpgraded);
    }
    let summary = roster_summary(parent_cbor)?;
    if summary.authority_id != authority_id { return Err(UpgradeError::NotMainAuthority); }
    roster.extract_wrap_key(parent_cbor, &authority_id).map_err(|_| UpgradeError::Storage)?;
    if devices.len() != summary.device_count { return Err(UpgradeError::PeerUpgradeRequired); }
    if recovery_v2_pk.is_some() != summary.recovery_id.is_some() {
        return Err(UpgradeError::PaperCodeRequired);
    }
    for pk in devices.iter().map(|&(_, pk)| pk).chain(recovery_v2_pk) {
        let pk: &[u8; xwing::PK_LEN] = pk.try_into().map_err(|_| UpgradeError::Crypto)?;
        xwing::check_public_key(pk, work.0).map_err(|_| UpgradeError::Crypto)?;
    }
    let plan = UpgradePlan {
        new_suite: Suite::V2, new_min_suite: Suite::V2, devices, recovery: recovery_v2_pk,
    };
    let parent = roster.checkpoint();
    let core_bytes = roster.upgrade_suite_core(&plan, work.0).map_err(|_| UpgradeError::Crypto)?;
    let core = sha256(core_bytes);
    let intent = sha256(cutover::intent(&parent, &core, work.0).map_err(|_| UpgradeError::Crypto)?);
    Ok(Removal { kind: CutoverKind::Upgrade, target: authority_id, parent, core, intent, legacy_limit: None })
}

/// Assemble an unsigned Suite 2 `kind = 8` `CutoverCommit` draft strictly with
/// TLS CLOSED, borrowing `frame` and `out_and_scratch` sequentially with ZERO
/// heap allocation and `WipeSlice` zeroization on all exit paths.
#[inline(never)]
#[expect(clippy::too_many_arguments, reason = "explicit split framebuffer slices")]
pub fn assemble_upgrade_commit<N: Native, P: P256Port, R: TryCryptoRng>(
    card: &mut Card<'_, N>, credentials: &DeviceCredentials, min_suite: Suite,
    removal: &Removal, plan: &UpgradePlan<'_>, inventory: &Inventory, manifest_root: &Hash,
    epoch_key: &Hash, entropy: &mut NetworkEntropy<R>, frame: &mut [u8],
    out_and_scratch: &mut [u8],
) -> Option<usize> {
    super::assemble_commit_with_op::<N, P, R>(
        card, credentials, min_suite, removal, super::CutoverOp::Upgrade(plan),
        inventory, manifest_root, epoch_key, entropy, frame, out_and_scratch,
    )
}

/// The durable checkpoint available when rebuilding a cutover plan.
#[derive(Clone, Copy)]
pub enum SavedParent {
    /// NHR still has the parent before the rotation.
    Exact(Checkpoint),
    /// NHR already holds the child. NHJ may lag within the parent epoch.
    Journal(Checkpoint),
}

/// Rebuild a candidate plan. Publishing and adoption authenticate it against
/// the NVS-bound draft and verify the signature before using the package.
#[inline(never)]
pub fn plan_from_saved(
    p256: P256, package: &[u8], parent: SavedParent, target: [u8; 16],
    kind: CutoverKind, work: &mut [u8],
) -> Option<Removal> {
    let (anchor, exact_parent) = match parent {
        SavedParent::Exact(at) => (at, true),
        SavedParent::Journal(at) => (at, false),
    };
    let saved = SavedCutover::decode(p256, package)?;
    let next_cp = saved.checkpoint()?;
    let parent_ver = next_cp.version.checked_sub(1)?;
    if next_cp.collection != anchor.collection
        || next_cp.epoch != anchor.epoch.checked_add(1)?
        || if exact_parent { parent_ver != anchor.version } else { parent_ver < anchor.version }
    {
        return None;
    }
    let parent_head = saved.core.field(3).ok()?.bytes().ok()?.try_into().ok()?;
    if (kind == CutoverKind::Upgrade && core_suites(saved.core).ok()? != (Suite::V2, Suite::V2))
        || (parent_ver == anchor.version && parent_head != anchor.head)
        || saved.kind()? != u64::from(kind as u8)
    {
        return None;
    }
    let parent = Checkpoint {
        collection: anchor.collection,
        head: parent_head,
        version: parent_ver,
        epoch: anchor.epoch,
    };
    let core = sha256(saved.core.encoded());
    let intent = sha256(cutover::intent(&parent, &core, work).ok()?);
    if intent != *saved.intent { return None; }
    Some(Removal { kind, target, parent, core, intent, legacy_limit: None })
}

/// Adopt the confirmed child from the mirrored journal, recovering the
/// same wrap after a reboot between the roster save and the epoch save.
#[inline(never)]
#[expect(clippy::too_many_arguments, reason = "confirmed head, sealed plan and lent storage")]
pub fn adopt_committed_cutover<N: Native, P: P256Port>(
    card: &mut Card<'_, N>, credentials: &DeviceCredentials, sealing_key: &Hash,
    plan: &Removal, expected_len: usize, expected_head: &Hash, min_suite: Suite, loan: &mut [u8],
) -> Option<(EpochKeys, Suite, Suite)> {
    let parent = &plan.parent;
    let floor = plan.kind.floor(min_suite);
    let loan = WipeSlice(loan);
    let (package_buf, rest) = loan.0.split_first_chunk_mut::<MAX_PACKAGE>()?;
    let p256 = P256::of::<P>();
    let (signed_range, wrap_range) = {
        let (sector, rest) = rest.split_first_chunk_mut::<SECTOR>()?;
        let (key_tmp, _) = rest.split_first_chunk_mut::<CUTOVER_RECORD>()?;
        let mut file = RecordFile::cutover(card.native, card.facts, card.state)?;
        let mut work = CutoverWork { sector, key: key_tmp, package: package_buf };
        let stored = journal::read::<_, Sha256>(&mut file, &mut work)?;
        if (card.lost)() {
            return None;
        }
        let package = package_buf.get_mut(..expected_len)?;
        let base = package.as_ptr() as usize;
        let authenticated = authenticate_saved::<P>(package, &stored, plan, sealing_key, key_tmp, &credentials.device)?;
        if &authenticated.checkpoint.head != expected_head { return None; }
        let saved = authenticated.saved;
        let wrap = saved.wrap_for(&Codec::new(&V1Bounds, |_| Ok(true)), &credentials.device)?;
        let offset = |bytes: &[u8]| {
            let start = bytes.as_ptr() as usize - base;
            start..start + bytes.len()
        };
        (offset(saved.signed()), offset(wrap))
    };

    let (sector, rest) = rest.split_first_chunk_mut::<SECTOR>()?;
    let (part, rest) = rest.split_first_chunk_mut::<{ roster_state::PART }>()?;
    let (roster_slot, _) = rest.split_first_chunk_mut::<{ crate::hub_loan::ROSTER }>()?;

    // Adopt into NHR, copy our wrap into `part`, wipe `package_buf` and reuse
    // `package_buf` (`24,576 B`) as ML-KEM decapsulation scratch!
    with_lent(roster_slot, |slot| {
        let mut work = roster_state::Work { part, sector };
        let mut file = RecordFile::roster(card.native, card.facts, card.state)?;
        let roster_state::Read::Roster(stored) =
            roster_state::read(&mut file, &HubWire, &parent.collection, &mut work)
        else { return None; };
        let Roster::Known(chain) = stored.roster() else { return None; };
        let signed_bytes = package_buf.get(signed_range.clone())?;
        if chain.head() == expected_head
            && chain.role() == roster_state::Role::None
            && parent.version.checked_add(1) == Some(u64::from(chain.version()))
            && parent.epoch.checked_add(1) == Some(chain.epoch())
        {
            let newest = roster_state::piece::<_, HubWire>(&mut file, &stored, Piece::Newest, &mut work)?;
            // `signed_bytes` is already NVS-HMAC authenticated; require byte-for-byte parity with `NHR2`.
            if HubWire.successor(signed_bytes)? != newest { return None; }
            let cp = Checkpoint {
                collection: parent.collection, head: *expected_head,
                version: u64::from(chain.version()), epoch: chain.epoch(),
            };
            VerifiedRoster::from_body_into(slot, p256, &cp, newest).ok()?;
        } else {
            if chain.head() != &parent.head
                || u64::from(chain.version()) != parent.version
                || chain.epoch() != parent.epoch
            {
                return None;
            }
            let newest = roster_state::piece::<_, HubWire>(&mut file, &stored, Piece::Newest, &mut work)?;
            if parent.version == 0 {
                VerifiedRoster::genesis_into(slot, p256, &parent.collection, newest).ok()?;
            } else {
                VerifiedRoster::from_body_into(slot, p256, parent, newest).ok()?;
            }
            let change = Change::rotate(
                &HubWire, stored.roster(), signed_bytes, expected_head, &mut VerifyRemoval(slot.as_mut()?),
            )?;
            if slot.as_ref()?.min_suite() < floor {
                return None;
            }
            let Saved::Saved(wrote) = roster_state::save::<_, HubWire>(&mut file, &stored, &change, work.sector)
            else { return None; };
            let roster_state::Read::Roster(confirmed) =
                roster_state::read(&mut file, &HubWire, &parent.collection, &mut work)
            else { return None; };
            if !confirmed.holds(wrote) || (card.lost)() { return None; }
        }
        let state = slot.as_ref()?;
        if state.min_suite() < floor { return None; }
        let wrap_len = wrap_range.len();
        part.get_mut(..wrap_len)?.copy_from_slice(package_buf.get(wrap_range)?);
        package_buf.zeroize();
        let keys = EpochKeys::verify_with_scratch(state, credentials, &part[..wrap_len], package_buf).ok()?;
        Some((keys, state.suite(), state.min_suite()))
    }).flatten()
}
