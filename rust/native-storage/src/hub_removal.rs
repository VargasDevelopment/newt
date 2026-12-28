// SPDX-License-Identifier: MIT

//! Move every authenticated source to the new epoch before signing a removal.
use super::*;
use crate::Directory;
use crate::hub_cutover::{Failure as ObservationFailure, SortedObservations, sort_observations};
use crate::hub_wire::Sha256;
use newt_core::hub_cutover::{self as journal, Inventory, MAX_PACKAGE, Phase, Stored as Journal, Work as CutoverWork};
use newt_core::hub_desk::BookRoom;
use newt_core::hub_roster_state::{MAX_BODY, MAX_BODY_V2, MAX_SUCCESSOR, MAX_SUCCESSOR_V2};
use newt_core::hub_slots::SECTOR;
use newt_hub_protocol::{
    Encoder,
    client::Operation,
    client::cutover::{self, SavedCommit, VerifiedCommit},
    crypto::{hmac_sha256, sha256, verify_hmac_sha256, xwing},
    device::seal::CUTOVER_RECORD,
    ecdsa,
    merkle as proto_merkle,
    roster::{MAX_ROTATION_WRAP_V2, SignedSuccessor, signed_successor},
    wire::{Codec, Form, MAX_DEVICES, Suite, V1Bounds},
};
use newt_sdk_heap::{Bytes, lent_size, with_lent};
use zeroize::{Zeroize, Zeroizing};

#[path = "hub_removal/merkle.rs"]
mod merkle;
#[path = "hub_removal/upgrade.rs"]
pub mod upgrade;
pub use merkle::PassCursor;

const SAVED_ROSTER: usize = lent_size::<Stored>();
const WORK: usize = merkle::STAGE_WORK;
const ASSEMBLY_FRAME: usize =
    MAX_BODY_V2 + crate::hub_loan::ROSTER + MAX_BODY_V2 + (MAX_DEVICES + 1) * MAX_ROTATION_WRAP_V2;
const ASSEMBLY_OUT: usize = MAX_PACKAGE + MAX_SUCCESSOR_V2;
// A legal-shaped signature field reserves its final wire width on the card.
const UNSIGNED: [u8; 64] = {
    let mut field = [0; 64];
    field[31] = 1;
    field[63] = 1;
    field
};
const _: () = assert!(MAX_PACKAGE >= xwing::SCRATCH_MIN_RAW);
const _: () = assert!(ASSEMBLY_FRAME <= newt_core::frame::FRAME_BYTES);
const _: () = assert!(ASSEMBLY_OUT <= newt_core::frame::FRAME_BYTES);
const _: () = assert!(MAX_PACKAGE + Body::OVERHEAD <= newt_core::frame::FRAME_BYTES - MAX_PACKAGE - BUCKET - SECTOR - CUTOVER_RECORD);
const _: () = assert!(MAX_PACKAGE + SECTOR + roster::PART + crate::hub_loan::ROSTER <= newt_core::frame::FRAME_BYTES);
const _: () = assert!(WORK + SAVED_ROSTER + crate::hub_loan::NETWORK <= newt_core::frame::FRAME_BYTES);

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum CutoverKind {
    Remove = 2,
    Upgrade = 8,
}

impl CutoverKind {
    pub fn floor(self, held: Suite) -> Suite {
        match self {
            Self::Remove => held,
            Self::Upgrade => Suite::V2,
        }
    }
}

pub struct Removal {
    pub kind: CutoverKind,
    pub target: [u8; 16],
    pub parent: verified::Checkpoint,
    pub core: Hash,
    pub intent: Hash,
    pub(super) legacy_limit: Option<u8>,
}

impl Removal {
    pub fn new(roster: &VerifiedRoster, target: [u8; 16], work: &mut [u8]) -> Option<Self> {
        let parent = roster.checkpoint();
        let legacy_limit = roster.removal_capacity(&target, MAX_BODY, work).ok().map(|(_, limit)| limit);
        let core = sha256(roster.remove_core(&target, work).ok()?);
        let intent = sha256(cutover::intent(&parent, &core, work).ok()?);
        Some(Self { kind: CutoverKind::Remove, parent, target, core, intent, legacy_limit })
    }

    /// Suite-aware removal plan for Suite 1 or Suite 2 rosters using `parent_cbor`
    /// (`Piece::Newest` from `newt-hub.nhr`).
    pub fn new_with_parent(
        roster: &VerifiedRoster,
        parent_cbor: &[u8],
        target: [u8; 16],
        work: &mut [u8],
    ) -> Option<Self> {
        let parent = roster.checkpoint();
        let legacy_limit = if roster.suite() == Suite::V1 {
            roster.removal_capacity_with_parent(parent_cbor, &target, MAX_BODY, work).ok().map(|(_, limit)| limit)
        } else {
            None
        };
        let core = sha256(roster.remove_core_with_parent(parent_cbor, &target, work).ok()?);
        let intent = sha256(cutover::intent(&parent, &core, work).ok()?);
        Some(Self { kind: CutoverKind::Remove, parent, target, core, intent, legacy_limit })
    }
}

/// Result of the offline `.nhb` scan into temporary `.nho` sorted runs.
pub enum LocalScan {
    Sorted(SortedObservations),
    /// A durable `.nhb` record is unreadable or conflicting. Fresh removals
    /// refuse before fencing; resumed removals abort the active fence.
    Refused,
    /// Skipped for resumed non-frontier journals (Branch A / Branch C), which
    /// reconcile or abort directly without reading `.nhb` files.
    NotNeeded,
}

struct WipeSlice<'a>(&'a mut [u8]);
impl Drop for WipeSlice<'_> {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

/// Sort all durable local `.nhb` observations offline in the lent display frame
/// before joining Wi-Fi or opening TLS. `Err(())` is a transient SD I/O error.
#[inline(never)]
pub fn sort_local<N: Native + Directory>(
    card: &mut Card<'_, N>,
    collection: &Hash,
    id_key: &Hash,
    frame: &mut [u8],
) -> Result<LocalScan, ()> {
    if (card.lost)() {
        return Err(());
    }
    let frame = WipeSlice(frame);
    let (prefix, rest) = frame.0.split_first_chunk_mut().ok_or(())?;
    let (sector, scratch) = rest.split_first_chunk_mut().ok_or(())?;
    let mut room = BookRoom { prefix, sector };
    let scanned = sort_observations(
        card.native, card.facts, card.state, collection, id_key, &mut room, scratch,
    );
    if (card.lost)() {
        return Err(());
    }
    match scanned {
        Ok(sorted) => Ok(LocalScan::Sorted(sorted)),
        Err(ObservationFailure::Refused) => Ok(LocalScan::Refused),
        Err(ObservationFailure::Io) => Err(()),
    }
}

/// Decide whether to scan local `.nhb` observations offline for `fresh` and the
/// saved journal state:
/// - Fresh removal (`fresh == true`): scan errors fail closed (`Err(())`).
/// - Resumed v3 frontier (`journal.is_frontier()`): scan errors fall back to
///   `LocalScan::NotNeeded` so empty (`count == 0`) or already-aborted
///   frontiers still lift or reconcile under persistent `.nhb` I/O errors,
///   while live nonempty frontiers fail closed (`Stage::Retry`) in staging.
/// - Resumed non-frontier journals (Branch A / Branch C): skip `.nhb` scanning
///   completely (`Ok(LocalScan::NotNeeded)`).
#[inline(never)]
pub fn scan_local<N: Native + Directory>(
    card: &mut Card<'_, N>,
    collection: &Hash,
    id_key: &Hash,
    frame: &mut [u8],
    fresh: bool,
    journal: &Journal,
) -> Result<LocalScan, ()> {
    if fresh {
        sort_local(card, collection, id_key, frame)
    } else if journal.is_frontier() {
        Ok(sort_local(card, collection, id_key, frame).unwrap_or(LocalScan::NotNeeded))
    } else {
        Ok(LocalScan::NotNeeded)
    }
}

pub enum Stage {
    /// Every source is staged and checkpointed, and the unsigned draft has been
    /// assembled into the caller's `draft` out-parameter.
    Draft {
        inventory: Inventory,
    },
    /// Every source is staged and checkpointed; caller must close TLS and invoke
    /// [`assemble_commit`] over lent framebuffer scratch (never holding ML-KEM
    /// scratch and TLS simultaneously).
    ReadyToAssemble {
        inventory: Inventory,
        manifest_root: Hash,
    },
    /// Durable `.nhc` frontier advanced; caller may update progress UI and run
    /// the next TLS pass while Wi-Fi stays joined.
    Continue {
        staged: u32,
        total: u32,
    },
    /// An authenticated source conflicts with the inventory or cannot be opened.
    Abort(Hash),
    /// An abort receipt was confirmed or an unfenced Hub was observed.
    /// Local cleanup may finish. An unfenced probe cannot confirm retirement.
    AlreadyAborted,
    /// The Hub is unfenced, but no begin/abort receipt remains to confirm
    /// whether the target was retired; clear `.nhc` and require fresh consent.
    RestartRequired,
    /// The Hub roster cryptographically advanced past `removal.parent`;
    /// clear `.nhc` without making claims about the target's access.
    RosterChanged,
    /// A closing HTTP 403 closed the current TLS pass before fence state could be
    /// resolved; caller must probe on a fresh TLS pass (`probe_unfenced` for a
    /// v3 frontier, or a second `stage` pass before `LegacyFenceCheck` in Branch C).
    ProbeFence,
    /// A zero-progress resumed journal encountered a fenced Hub on an unchanged
    /// roster (e.g. an upgrade mid-legacy-begin). Never mutates automatically;
    /// caller must ask for explicit user confirmation before calling
    /// `recover_legacy_fence`.
    LegacyFenceCheck,
    /// After explicit user confirmation and a closing-403 fence probe, caller must
    /// invoke `begin_legacy_recovery` on a fresh TLS pass to fetch and persist the
    /// live legacy fence ID before aborting it.
    LegacyBeginReady,
    /// A guard refused the operation before this pass obtained a fence.
    Refused,
    BeginRefused,
    Retry,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Failure { Refused, BeginRefused, ReadRefused, LocalIo, Authentication, Retry }

impl From<Failure> for Stage {
    fn from(failure: Failure) -> Self {
        match failure {
            Failure::Refused => Self::Refused,
            Failure::BeginRefused => Self::BeginRefused,
            Failure::ReadRefused | Failure::LocalIo | Failure::Authentication | Failure::Retry => Self::Retry,
        }
    }
}

/// Firmware staging entry point: runs Merkle batch staging over TLS and returns
/// [`Stage::ReadyToAssemble`] once all sources are staged so [`assemble_commit`]
/// can run strictly AFTER TLS closes without holding ML-KEM scratch + TLS together.
#[inline(never)]
pub fn stage_batches<L: Link, N: Native + Directory, P: P256Port, R: TryCryptoRng>(
    link: &mut L,
    card: &mut Card<'_, N>,
    credentials: &DeviceCredentials,
    min_suite: Suite,
    removal: &Removal,
    key: &[u8; 32],
    room: &mut Network<'_>,
    scratch: &mut [u8],
    package: &mut [u8],
    entropy: &mut NetworkEntropy<R>,
    journal: &mut journal::Stored,
    fresh: bool,
    local: &LocalScan,
    cursor: &mut Option<PassCursor>,
) -> Stage {
    if !journal.can_abort() {
        return Stage::Retry;
    }
    if fresh && matches!(local, LocalScan::Refused) {
        return Stage::Refused;
    }
    if fresh && matches!(local, LocalScan::NotNeeded) {
        return Stage::Retry;
    }
    let Some((saved, scratch)) = scratch.split_first_chunk_mut::<SAVED_ROSTER>() else {
        return Stage::Retry;
    };
    let p256 = P256::of::<P>();
    with_lent(saved, |stored| {
        load_roster::<L::Failure, N>(card, credentials, removal, p256, min_suite, room, stored)?;
        let stored = stored.as_ref().ok_or(Failure::Retry)?;
        merkle::stage_merkle::<L, N, P, R>(
            link, card, credentials, removal, key, room, scratch,
            package, entropy, journal, fresh, local, cursor, stored,
        )
    }).unwrap_or(Err(Failure::Retry)).unwrap_or_else(Stage::from)
}

/// Host/test staging entry point: stages all batches and assembles the draft
/// (Suite 1 or Suite 2) into `draft`.
pub fn stage<L: Link, N: Native + Directory, P: P256Port, R: TryCryptoRng>(
    link: &mut L,
    card: &mut Card<'_, N>,
    credentials: &DeviceCredentials,
    removal: &Removal,
    key: &[u8; 32],
    room: &mut Network<'_>,
    scratch: &mut [u8],
    package: &mut [u8],
    draft: &mut Option<Bytes>,
    entropy: &mut NetworkEntropy<R>,
    journal: &mut journal::Stored,
    fresh: bool,
    local: &LocalScan,
    cursor: &mut Option<PassCursor>,
) -> Stage {
    match stage_batches::<L, N, P, R>(
        link, card, credentials, Suite::V1, removal, key, room, scratch, package, entropy, journal, fresh, local, cursor,
    ) {
        Stage::ReadyToAssemble { inventory, manifest_root } => {
            let Some(mut frame) = Bytes::try_new(newt_core::frame::FRAME_BYTES) else {
                return Stage::Retry;
            };
            let Some(mut out) = Bytes::try_new(newt_core::frame::FRAME_BYTES) else {
                return Stage::Retry;
            };
            let Some(len) = assemble_commit::<N, P, R>(
                card, credentials, Suite::V1, removal, &inventory, &manifest_root, key, entropy,
                frame.as_mut(), out.as_mut(),
            ) else {
                out.as_mut().zeroize();
                frame.as_mut().zeroize();
                return Stage::Retry;
            };
            let Some(mut bytes) = Bytes::try_new(len) else {
                out.as_mut().zeroize();
                frame.as_mut().zeroize();
                return Stage::Retry;
            };
            bytes.as_mut().copy_from_slice(&out.as_ref()[..len]);
            out.as_mut().zeroize();
            frame.as_mut().zeroize();
            *draft = Some(bytes);
            Stage::Draft { inventory }
        }
        other => other,
    }
}

pub(super) enum CutoverOp<'a> {
    Remove,
    Upgrade(&'a newt_hub_protocol::roster::UpgradePlan<'a>),
}

/// Assemble an unsigned Suite 1 or Suite 2 `CutoverCommit` draft strictly with
/// TLS CLOSED, borrowing `frame` (`52,272 B`) and `out_and_scratch` (`52,272 B`)
/// sequentially (`24 KiB` ML-KEM scratch zeroized on every exit path, ZERO heap).
/// On `Some(len)`, `out_and_scratch[..len]` holds the canonical `CutoverCommit`
/// request ready to freeze into `NHC2`.
#[inline(never)]
pub fn assemble_commit<N: Native, P: P256Port, R: TryCryptoRng>(
    card: &mut Card<'_, N>,
    credentials: &DeviceCredentials,
    min_suite: Suite,
    removal: &Removal,
    inventory: &Inventory,
    manifest_root: &Hash,
    epoch_key: &Hash,
    entropy: &mut NetworkEntropy<R>,
    frame: &mut [u8],
    out_and_scratch: &mut [u8],
) -> Option<usize> {
    assemble_commit_with_op::<N, P, R>(
        card,
        credentials,
        min_suite,
        removal,
        CutoverOp::Remove,
        inventory,
        manifest_root,
        epoch_key,
        entropy,
        frame,
        out_and_scratch,
    )
}

#[inline(never)]
#[expect(clippy::too_many_arguments, reason = "explicit split framebuffer slices")]
pub(super) fn assemble_commit_with_op<N: Native, P: P256Port, R: TryCryptoRng>(
    card: &mut Card<'_, N>,
    credentials: &DeviceCredentials,
    min_suite: Suite,
    removal: &Removal,
    op: CutoverOp<'_>,
    inventory: &Inventory,
    manifest_root: &Hash,
    epoch_key: &Hash,
    entropy: &mut NetworkEntropy<R>,
    frame: &mut [u8],
    out_and_scratch: &mut [u8],
) -> Option<usize> {
    let keys = credentials.keys.as_ref()?;
    let p256 = P256::of::<P>();
    let frame = WipeSlice(frame);
    let (parent_buf, frame_rest) = frame.0.split_first_chunk_mut::<MAX_BODY_V2>()?;
    let parent_len = load_parent(card, &removal.parent, parent_buf, out_and_scratch)?;
    let parent_cbor = &parent_buf[..parent_len];
    let (roster_slot, frame_rest) = frame_rest.split_first_chunk_mut::<{ crate::hub_loan::ROSTER }>()?;
    let (body_out, frame_rest) = frame_rest.split_first_chunk_mut::<MAX_BODY_V2>()?;
    let (wraps_raw, _) = frame_rest.split_first_chunk_mut::<{ (MAX_DEVICES + 1) * MAX_ROTATION_WRAP_V2 }>()?;
    let (wraps_out, []) = wraps_raw.as_chunks_mut::<MAX_ROTATION_WRAP_V2>() else { return None };

    let mut manifest = [0u8; 48];
    let mut enc = Encoder::new(&mut manifest);
    proto_merkle::Root { count: inventory.count, hash: *manifest_root }.encode(&mut enc).ok()?;
    let manifest = enc.finish();

    let (commit_or_xwing, rest) = out_and_scratch.split_first_chunk_mut::<MAX_PACKAGE>()?;
    let (signed_buf, _) = rest.split_first_chunk_mut::<MAX_SUCCESSOR_V2>()?;
    let signed_wipe = WipeSlice(signed_buf);

    with_lent(roster_slot, |slot| {
        if removal.parent.version == 0 {
            VerifiedRoster::genesis_into(slot, p256, &removal.parent.collection, parent_cbor).ok()?;
        } else {
            VerifiedRoster::from_body_into(slot, p256, &removal.parent, parent_cbor).ok()?;
        }
        let roster = slot.as_ref()?;
        if roster.suite() < min_suite || roster.min_suite() < min_suite {
            return None;
        }
        let xwing_scratch = WipeSlice(commit_or_xwing);
        let rotated = match op {
            CutoverOp::Remove => roster.remove_device_with_parent(
                parent_cbor,
                (&removal.target, manifest),
                entropy,
                (&keys.id, epoch_key),
                &mut xwing_scratch.0[..],
                (body_out, wraps_out),
            ).ok()?,
            CutoverOp::Upgrade(plan) => roster.upgrade_suite(
                plan,
                manifest,
                entropy,
                (&keys.id, epoch_key),
                &mut xwing_scratch.0[..],
                (body_out, wraps_out),
            ).ok()?,
        };
        drop(xwing_scratch);
        commit_rotated(p256, &removal.intent, &rotated, signed_wipe.0, commit_or_xwing)
    }).flatten()
}

/// Copy the verified parent roster's newest CBOR into `parent_buf`, using
/// `scratch` for the roster read. Out of line so the record file and read
/// state are not live while the rotation seals wraps.
#[inline(never)]
fn load_parent<N: Native>(
    card: &mut Card<'_, N>,
    parent: &verified::Checkpoint,
    parent_buf: &mut [u8],
    scratch: &mut [u8],
) -> Option<usize> {
    let scratch = WipeSlice(scratch);
    let (part, rest) = scratch.0.split_first_chunk_mut::<{ roster::PART }>()?;
    let sector = rest.first_chunk_mut::<SECTOR>()?;
    let mut work = roster::Work { part, sector };
    let mut file = RecordFile::roster(card.native, card.facts, card.state)?;
    let roster::Read::Roster(stored) = roster::read(&mut file, &HubWire, &parent.collection, &mut work) else {
        return None;
    };
    let Roster::Known(chain) = stored.roster() else { return None; };
    if chain.head() != &parent.head
        || u64::from(chain.version()) != parent.version
        || chain.epoch() != parent.epoch
    {
        return None;
    }
    let newest = roster::piece::<_, HubWire>(&mut file, &stored, Piece::Newest, &mut work)?;
    let len = newest.len();
    parent_buf.get_mut(..len)?.copy_from_slice(newest);
    Some(len)
}

/// Encode the unsigned `CutoverCommit` for `rotated` at `output[..len]`. Out
/// of line so the wrap slice table is not live while the rotation seals wraps.
#[inline(never)]
fn commit_rotated<const W: usize>(
    p256: P256,
    intent: &Hash,
    rotated: &newt_hub_protocol::roster::Removal<'_, W>,
    signed_buf: &mut [u8],
    output: &mut [u8],
) -> Option<usize> {
    let successor = signed_successor(rotated.body, &UNSIGNED, signed_buf).ok()?;
    let mut issued = [&[][..]; MAX_DEVICES + 1];
    let count = rotated.issued().len();
    for (dst, wrap) in issued.iter_mut().zip(rotated.issued()) {
        *dst = wrap;
    }
    let commit = cutover::commit(p256, intent, successor, issued[..count].iter().copied(), output).ok()?;
    let req_len = commit.request().len();
    if req_len > MAX_PACKAGE {
        return None;
    }
    // `Body::write` prepends its fixed signing header before `commit.request()`.
    // Shift `request()` to offset 0 so `output[..req_len]` holds the canonical
    // `CutoverCommit` package ready for `NHC2`.
    let req_offset = commit.request().as_ptr() as usize - output.as_ptr() as usize;
    output.copy_within(req_offset..req_offset + req_len, 0);
    output[req_len..].zeroize();
    Some(req_len)
}

/// Recover and prepare to abort a live legacy inline fence on a zero-progress
/// resumed journal after explicit user confirmation. Always re-probes read-only
/// `/v1/pairing/pending` and `/v1/roster/read` before issuing `/v1/cutover/begin`.
pub fn recover_legacy_fence<L: Link, N: Native, P: P256Port, R: TryCryptoRng>(
    link: &mut L,
    card: &mut Card<'_, N>,
    credentials: &DeviceCredentials,
    min_suite: Suite,
    removal: &Removal,
    key: &Hash,
    room: &mut Network<'_>,
    scratch: &mut [u8],
    entropy: &mut NetworkEntropy<R>,
    journal: &mut journal::Stored,
    cursor: &mut Option<PassCursor>,
) -> Stage {
    if !journal.can_abort() || journal.is_frontier() || journal.progress_len() != 0 {
        return Stage::Retry;
    }
    let Some((saved, _)) = scratch.split_first_chunk_mut::<SAVED_ROSTER>() else {
        return Stage::Retry;
    };
    let p256 = P256::of::<P>();
    with_lent(saved, |stored| {
        load_roster::<L::Failure, N>(card, credentials, removal, p256, min_suite, room, stored)?;
        merkle::recover_legacy_fence::<L, N, P, R>(
            link, card, credentials, removal, key, room, entropy, journal, cursor,
        )
    }).unwrap_or(Err(Failure::Retry)).unwrap_or_else(Stage::from)
}

/// Probe read-only `/v1/pairing/pending` on a fresh TLS pass after a closing
/// HTTP 403 on fence-bound `read_batch` (nonempty v3 frontier): returns
/// `Stage::AlreadyAborted` on positive `200 OK`, else `Stage::Retry`.
pub fn probe_unfenced<L: Link, N: Native, P: P256Port, R: TryCryptoRng>(
    link: &mut L,
    card: &mut Card<'_, N>,
    credentials: &DeviceCredentials,
    min_suite: Suite,
    removal: &Removal,
    room: &mut Network<'_>,
    scratch: &mut [u8],
    entropy: &mut NetworkEntropy<R>,
) -> Stage {
    let Some((saved, _)) = scratch.split_first_chunk_mut::<SAVED_ROSTER>() else {
        return Stage::Retry;
    };
    let p256 = P256::of::<P>();
    with_lent(saved, |stored| {
        load_roster::<L::Failure, N>(card, credentials, removal, p256, min_suite, room, stored)?;
        merkle::probe_unfenced::<L, P, R>(link, credentials, room, entropy)
    }).unwrap_or(Err(Failure::Retry)).unwrap_or_else(Stage::from)
}

/// Issue idempotent `/v1/cutover/begin` on a fresh TLS pass after explicit user
/// confirmation and a closing-403 fence probe (`Stage::LegacyBeginReady`),
/// persisting the returned fence ID in `.nhc` before returning `Stage::Abort`.
pub fn begin_legacy_recovery<L: Link, N: Native, P: P256Port, R: TryCryptoRng>(
    link: &mut L,
    card: &mut Card<'_, N>,
    credentials: &DeviceCredentials,
    min_suite: Suite,
    removal: &Removal,
    key: &Hash,
    room: &mut Network<'_>,
    scratch: &mut [u8],
    entropy: &mut NetworkEntropy<R>,
    journal: &mut journal::Stored,
) -> Stage {
    if !journal.can_abort() || journal.is_frontier() || journal.progress_len() != 0 {
        return Stage::Retry;
    }
    let Some((saved, _)) = scratch.split_first_chunk_mut::<SAVED_ROSTER>() else {
        return Stage::Retry;
    };
    let p256 = P256::of::<P>();
    with_lent(saved, |stored| {
        load_roster::<L::Failure, N>(card, credentials, removal, p256, min_suite, room, stored)?;
        merkle::begin_legacy_recovery::<L, N, P, R>(
            link, card, credentials, removal, key, room, entropy, journal,
        )
    }).unwrap_or(Err(Failure::Retry)).unwrap_or_else(Stage::from)
}

fn before_begin<F>(failure: Outcome<F>) -> Failure {
    match failure {
        Outcome::Frozen | Outcome::NotYet | Outcome::Refused | Outcome::UnknownNewt => Failure::Refused,
        _ => Failure::Retry,
    }
}

#[inline(never)]
fn load_roster<F, N: Native>(
    card: &mut Card<'_, N>, credentials: &DeviceCredentials, removal: &Removal, p256: P256,
    min_suite: Suite, room: &mut Network<'_>, slot: &mut Option<Stored>,
) -> Result<(), Failure> {
    let parent = &removal.parent;
    let mut stored = {
        let mut file = RecordFile::roster(card.native, card.facts, card.state).ok_or(Failure::Retry)?;
        match roster::read(&mut file, &HubWire, &parent.collection, &mut room.roster) {
            roster::Read::Roster(stored) => stored,
            roster::Read::Failed => return Err(Failure::Retry),
            _ => return Err(Failure::Refused),
        }
    };
    let Roster::Known(chain) = stored.roster() else { return Err(Failure::Refused) };
    if !matches!(chain.role(), roster::Role::None | roster::Role::Kept) || chain.head() != &parent.head
        || chain.epoch() != parent.epoch || u64::from(chain.version()) != parent.version
    {
        return Err(Failure::Refused);
    }
    let chain = *chain;
    trust::<F, N>(card, &credentials.checkpoint, &chain, &mut stored, room).map_err(before_begin)?;
    base::<F, N>(card, &chain, &stored, p256, min_suite, room.verified, &mut room.roster).map_err(before_begin)?;
    *slot = Some(stored);
    Ok(())
}

/// Authenticate the full v3 payload using the cutover epoch key.
pub struct FrontierMac<'a>(pub &'a Hash);

const LEGACY_PROGRESS: &[u8] = b"Newt cutover progress/v1";
const FRONTIER_PROGRESS: &[u8] = b"Newt cutover frontier/v1";

impl newt_core::hub_cutover::ProgressMac for FrontierMac<'_> {
    fn tag(&self, fence: &Hash, state: &[u8; newt_core::hub_cutover::STATE_BYTES]) -> Hash {
        hmac_sha256(&*progress_key(self.0, fence, FRONTIER_PROGRESS), state)
    }

    fn verify(&self, fence: &Hash, state: &[u8; newt_core::hub_cutover::STATE_BYTES], tag: &Hash) -> bool {
        verify_hmac_sha256(&*progress_key(self.0, fence, FRONTIER_PROGRESS), state, tag)
    }
}

fn progress_key(key: &Hash, fence: &[u8], domain: &[u8]) -> Zeroizing<Hash> {
    let purpose = Zeroizing::new(hmac_sha256(key, domain));
    Zeroizing::new(hmac_sha256(&*purpose, fence))
}

pub fn progress_tag(key: &Hash, prefix: &[u8]) -> Option<Hash> {
    let (fence, rows) = prefix.split_at_checked(32)?;
    Some(hmac_sha256(&*progress_key(key, fence, LEGACY_PROGRESS), rows))
}

const LEGACY_ROW_BYTES: usize = 84;

pub(super) fn verify_legacy_progress(key: &Hash, prefix: &[u8], tag: &Hash) -> Option<Hash> {
    let (fence_bytes, rows) = prefix.split_at_checked(32)?;
    if rows.len() % LEGACY_ROW_BYTES != 0 {
        return None;
    }
    let fence: Hash = fence_bytes.try_into().ok()?;
    verify_hmac_sha256(&*progress_key(key, &fence, LEGACY_PROGRESS), rows, tag).then_some(fence)
}

#[inline(never)]
pub fn abort<L: Link, P: P256Port, R: TryCryptoRng>(
    link: &mut L, credentials: &DeviceCredentials, entropy: &mut NetworkEntropy<R>,
    removal: &Removal, fence: &Hash, room: &mut Network<'_>, scratch: &mut [u8], journal: &journal::Stored,
) -> Option<()> {
    if !journal.can_abort() { return None; }
    let digest = cutover::abort_digest(&removal.intent, fence).ok()?;
    let authority = ecdsa::sign::<P>(&credentials.secrets.signing, &digest, entropy).ok()?;
    let mut sign = Signer::<P, R> { credentials, entropy, signer: core::marker::PhantomData };
    let mut body = cutover::abort(&removal.intent, fence, &authority, scratch).ok()?;
    let len = sign.post_body(link, "/v1/cutover/abort", &mut body, room.turn.bucket, room.reply).ok()?.ok()?;
    (sign.service().outcome(room.reply.get(..len)?, Operation::CutoverAbort, body.digest()).ok()?
        == client::Outcome::Committed(*fence)).then_some(())
}

fn draft_key(sealing_key: &Hash, epoch_key: &Hash) -> Zeroizing<Hash> {
    let root = Zeroizing::new(hmac_sha256(sealing_key, b"Newt cutover draft/v1"));
    Zeroizing::new(hmac_sha256(&*root, epoch_key))
}

pub fn draft_tag(sealing_key: &Hash, epoch_key: &Hash, draft: &[u8]) -> Hash {
    hmac_sha256(&*draft_key(sealing_key, epoch_key), draft)
}

pub fn authentic_draft(sealing_key: &Hash, epoch_key: &Hash, draft: &[u8], tag: &Hash) -> bool {
    verify_hmac_sha256(&*draft_key(sealing_key, epoch_key), draft, tag)
}

fn locate_draft<'a>(
    p256: P256, package: &'a [u8], removal: &Removal,
) -> Option<(usize, Hash, &'a [u8])> {
    let [0x83, 0x58, 0x20, contents @ ..] = package else { return None; };
    let (intent, rest) = contents.split_first_chunk::<32>()?;
    if intent != &removal.intent { return None; }
    let codec = Codec::new(&V1Bounds, |_| Ok(true));
    // The wire draft contains exactly one signature field at this position
    // in a valid SignedSuccessor. A matching byte string inside its body
    // cannot decode as a complete successor.
    for (at, bytes) in rest.windows(66).enumerate() {
        if !bytes.starts_with(&[0x58, 0x40]) || bytes[2..] != UNSIGNED { continue; }
        let encoded = &rest[..at + 66];
        let Ok(signed) = SignedSuccessor::decode(p256, encoded) else { continue; };
        let view = codec.decode(Form::SignedSuccessor, signed.encoded()).ok()?;
        let body = codec.decode(Form::SignedBody, view.field(0).ok()?.encoded()).ok()?;
        if sha256(body.field(0).ok()?.encoded()) != removal.core { return None; }
        let manifest = body.field(2).ok()?.encoded();
        return Some((35 + at + 2, signed.head().ok()?, manifest));
    }
    None
}

/// Parse only the durable draft and locate the sole range the journal may
/// fill. The body hash and all wrap commitments stay identical on reboot.
pub fn draft_signature(p256: P256, package: &[u8], removal: &Removal) -> Option<(usize, Hash)> {
    let (offset, head, _) = locate_draft(p256, package, removal)?;
    Some((offset, head))
}

/// Tie the assembled draft to the exact completed `ManifestRoot` computed from
/// the durable `.nhc` frontier before freezing `Phase::Prepared`.
pub fn draft_matches_root(
    p256: P256, package: &[u8], removal: &Removal, count: u32, root: &Hash,
) -> bool {
    if SavedCommit::decode(p256, package).is_err() {
        return false;
    }
    let Some((_, _, manifest)) = locate_draft(p256, package, removal) else {
        return false;
    };
    proto_merkle::Root::decode(manifest).ok() == Some(proto_merkle::Root { count, hash: *root })
}

struct WipeBucket<'a>(&'a mut [u8; BUCKET]);
impl Drop for WipeBucket<'_> {
    fn drop(&mut self) { self.0.zeroize(); }
}

#[inline(never)]
pub fn publish<L: Link, P: P256Port, R: TryCryptoRng>(
    link: &mut L, credentials: &DeviceCredentials, parent: &verified::Checkpoint,
    package: &VerifiedCommit<'_>, room: &mut Network<'_>,
    _scratch: &mut [u8], entropy: &mut NetworkEntropy<R>,
) -> Option<Hash> {
    let service = Service { origin: credentials.origin.as_str(), grant: &credentials.grant,
        collection: &credentials.checkpoint.collection };
    let mut sign = Signer::<P, R> { credentials, entropy, signer: core::marker::PhantomData };
    {
        // `room.reply` (`24,576 B`) holds a full Suite 2 `CutoverCommit` body (`<= 22,593 B`),
        // while `room.body` (`1,536 B`) receives the small commit receipt (`<= 256 B`).
        let mut body = package.body(room.reply).ok()?;
        if let Ok(Ok(len)) = sign.post_body(link, "/v1/cutover/commit", &mut body, room.turn.bucket, room.body)
            && service.outcome(room.body.get(..len)?, body.operation(), body.digest()).ok()
                == Some(client::Outcome::Committed(*package.head()))
        {
            return Some(*package.head());
        }
    }
    // Receipts expire. The exact signed child in the roster is durable
    // evidence even when the commit route can no longer report its receipt.
    let mut page = post_roster_page(link, &mut sign, P256::of::<P>(), Some(&parent.head),
        room.turn.bucket, room.body, room.reply).ok()?.ok()?;
    if page.genesis.is_some() { return None; }
    let successor = page.next()?.ok()?;
    (successor.head().ok()? == *package.head()).then_some(*package.head())
}

/// Firmware SD-staged `CutoverCommit` publisher: reads the signed `NHC2`
/// package directly from SD into the lent `loan` (`52,272 B`) with ZERO heap
/// allocation across TLS, verifies it against the durable roster in
/// `newt-hub.nhr` via `SavedCommit::verify`, posts `/v1/cutover/commit`, and
/// falls back to paginated `RosterRead(limit = 1)`.
#[inline(never)]
pub fn publish_from_card<L: Link, N: Native, P: P256Port, R: TryCryptoRng>(
    link: &mut L,
    card: &mut Card<'_, N>,
    credentials: &DeviceCredentials,
    min_suite: Suite,
    sealing_key: &Hash,
    removal: &Removal,
    expected_len: usize,
    loan: &mut [u8],
    entropy: &mut NetworkEntropy<R>,
) -> Option<Hash> {
    let loan = WipeSlice(loan);
    let (package_buf, rest) = loan.0.split_first_chunk_mut::<MAX_PACKAGE>()?;
    let p256 = P256::of::<P>();
    let saved = {
        let (sector, rest) = rest.split_first_chunk_mut::<SECTOR>()?;
        let (key_tmp, _) = rest.split_first_chunk_mut::<CUTOVER_RECORD>()?;
        let mut file = RecordFile::cutover(card.native, card.facts, card.state)?;
        let mut work = CutoverWork { sector, key: key_tmp, package: package_buf };
        let stored = journal::read::<_, Sha256>(&mut file, &mut work)?;
        if (card.lost)() {
            return None;
        }
        upgrade::authenticate_saved::<P>(
            package_buf.get_mut(..expected_len)?, &stored, removal, sealing_key, key_tmp, &credentials.device,
        )?
    };
    let saved_cp = saved.checkpoint;
    let expected_head = {
        let verified = {
            let (sector, rest) = rest.split_first_chunk_mut::<SECTOR>()?;
            let (part, rest) = rest.split_first_chunk_mut::<{ roster::PART }>()?;
            let (roster_slot, _) = rest.split_first_chunk_mut::<{ crate::hub_loan::ROSTER }>()?;
            let mut work = roster::Work { part, sector };
            with_lent(roster_slot, |slot| {
                let mut file = RecordFile::roster(card.native, card.facts, card.state)?;
                let roster::Read::Roster(roster_stored) =
                    roster::read(&mut file, &HubWire, &removal.parent.collection, &mut work)
                else {
                    return None;
                };
                let Roster::Known(chain) = roster_stored.roster() else { return None; };
                // Crash recovery: if `NHR2` already holds `saved_cp` (saved after commit
                // but before `NHJ1-v2` persisted `EpochKeys`), verify all `removal`/suite/
                // P-256 signature invariants against `NHR2` and `NHC2`, then confirm
                // `saved_cp.head` on the Hub via `post_roster_page` below.
                if chain.head() == &saved_cp.head
                    && chain.role() == roster::Role::None
                    && removal.parent.version.checked_add(1) == Some(u64::from(chain.version()))
                    && removal.parent.epoch.checked_add(1) == Some(chain.epoch())
                {
                    let newest = roster::piece::<_, HubWire>(&mut file, &roster_stored, Piece::Newest, &mut work)?;
                    if saved.body() != newest { return None; }
                    VerifiedRoster::from_body_into(slot, p256, &saved_cp, newest).ok()?;
                    let roster = slot.as_ref()?;
                    if roster.suite() < min_suite || roster.min_suite() < min_suite { return None; }
                    return Some(None);
                }
                if chain.head() != &removal.parent.head
                    || u64::from(chain.version()) != removal.parent.version
                    || chain.epoch() != removal.parent.epoch
                {
                    return None;
                }
                let newest = roster::piece::<_, HubWire>(&mut file, &roster_stored, Piece::Newest, &mut work)?;
                if removal.parent.version == 0 {
                    VerifiedRoster::genesis_into(slot, p256, &removal.parent.collection, newest).ok()?;
                } else {
                    VerifiedRoster::from_body_into(slot, p256, &removal.parent, newest).ok()?;
                }
                let roster = slot.as_mut()?;
                if roster.suite() < min_suite || roster.min_suite() < min_suite {
                    return None;
                }
                saved.verify(roster, removal).map(Some)
            }).flatten()?
        };
        if let Some(verified) = verified {
            let head = *verified.head();
            let (body_buf, rest) = rest.split_first_chunk_mut::<{ MAX_PACKAGE + Body::OVERHEAD }>()?;
            let (bucket, receipt_buf) = rest.split_first_chunk_mut::<BUCKET>()?;
            let service = Service {
                origin: credentials.origin.as_str(),
                grant: &credentials.grant,
                collection: &credentials.checkpoint.collection,
            };
            let mut sign = Signer::<P, R> { credentials, entropy, signer: core::marker::PhantomData };
            let mut body = verified.body(body_buf).ok()?;
            if let Ok(Ok(len)) = sign.post_body(link, "/v1/cutover/commit", &mut body, bucket, receipt_buf)
                && service.outcome(receipt_buf.get(..len)?, body.operation(), body.digest()).ok()
                    == Some(client::Outcome::Committed(head))
            {
                return Some(head);
            }
            head
        } else {
            saved_cp.head
        }
    };
    let (bucket, receipt_buf) = rest.split_first_chunk_mut::<BUCKET>()?;
    let mut sign = Signer::<P, R> { credentials, entropy, signer: core::marker::PhantomData };
    let mut page = post_roster_page(link, &mut sign, p256, Some(&removal.parent.head), bucket, receipt_buf, package_buf)
        .ok()?.ok()?;
    if page.genesis.is_some() {
        return None;
    }
    let successor = page.next()?.ok()?;
    (successor.head().ok()? == expected_head
        && upgrade::verify_signed_successor::<P>(successor.encoded(), &expected_head, &credentials.device))
        .then_some(expected_head)
}
