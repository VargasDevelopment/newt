// SPDX-License-Identifier: MIT

//! Streaming Merkle cutover staging over authenticated batches and pages.
use super::*;
use crate::hub_cutover::{Failure as ObservationFailure, LocalObservations, SortedObservations};
use crate::hub_records::RecordFile;
use crate::hub_wire::{HubWire, Sha256};
use newt_core::hub_completeness::{Carried, Completeness, Error as CompletenessError, Streams};
use newt_core::hub_cutover::{Frontier, Inventory, STATE_BYTES, leaf_hash};
use newt_core::hub_observations::{Book, MERGE_BYTES, MergePosition, Observation};
use newt_core::hub_slots::{Digest, Saved, Sector};
use newt_hub_protocol::{
    Encoder,
    client::{
        Body, Read, Replacement, Service,
        cutover::{self, Source},
        merkle::{self, BATCH, Fence, MAX_MANIFEST_ROW, MAX_MIGRATION_ENVELOPE},
    },
    crypto::sha256,
    merkle as proto_merkle,
    roster::{P256, SignedSuccessor},
};
use newt_sdk_heap::{lent_size, with_lent};

#[path = "prior.rs"]
mod prior;
#[path = "reconcile.rs"]
mod reconcile;
use prior::{
    CarriedBuffer, CarriedState, PRIOR_SUCCESSOR, PriorInfo, PriorKind, load_prior, refill_carried,
};
pub(super) use reconcile::{begin_legacy_recovery, probe_unfenced, recover_legacy_fence};
use reconcile::{
    CHALLENGE_WINDOW_MS, FenceProbe, HubFence, PROBE_FENCE_REFUSED_ONCE, PROBE_ROSTER_UNCHANGED,
    PROBE_START, PROBE_UNFENCED, abort_committed, hub_fence_state, persist_abort_fence,
    probe_fence_once, reconcile_zero_progress, step_unfenced_receipts,
};

const BEGIN_MERKLE: &str = "/v1/cutover/begin_merkle";
const READ_BATCH: &str = "/v1/cutover/read_batch";
const STAGE_BATCH: &str = "/v1/cutover/stage_batch";

/// Books per `read_batch`/`stage_batch`. A 16-book `read_batch` reply (about
/// 10.5 KB) lands in Wi-Fi/lwIP receive buffers at once and set every
/// post-handshake heap low on Reader A, down to 43,164 B against the 45,056 B
/// floor. Eight books halve the reply.
const BATCH_BOOKS: usize = 8;
/// Batches per TLS pass (32 × 8 = 256 books): within the per-pass deadline
/// while keeping E Ink refreshes infrequent.
const PASS_BATCHES: usize = 32;
/// Save `.nhc` every 8 batches (64 books) and on any pass boundary.
const CHECKPOINT_BATCHES: usize = 8;
/// Yield early with durable progress when fewer than 15 seconds remain on TLS.
const PASS_RESERVE_MS: u32 = 15_000;

const MERKLE_PROOF_SCRATCH: usize = newt_core::hub_roster_state::V1_PART;
const SEALED_BATCH: usize = BATCH_BOOKS * MAX_MIGRATION_ENVELOPE;
pub(super) const STAGE_WORK: usize = MERGE_BYTES + PRIOR_SUCCESSOR;
const STAGE_BATCH_BODY: usize = Body::OVERHEAD + 70 + SEALED_BATCH;
const MAX_BATCH_OUTER: usize = 4 + 2 * proto_merkle::DEPTH * 34;
const MAX_BATCH_ROW: usize = 1 + MAX_MIGRATION_ENVELOPE + 1 + MAX_MANIFEST_ROW + 5 + 2 + proto_merkle::DEPTH * 34;

const _: () = assert!(STAGE_BATCH_BODY <= crate::hub_loan::REPLY);
const _: () = assert!(
    MAX_BATCH_OUTER + MAX_BATCH_ROW + newt_core::hub_roster_state::MAX_SUCCESSOR_V2 <= crate::hub_loan::REPLY
);
const _: () = assert!(
    lent_size::<CarriedBuffer>() + lent_size::<BatchLeaves>() <= newt_core::hub_book_state::PREFIX
);
const _: () = assert!(
    2 + 1 + MAX_MANIFEST_ROW + 5 + 2 + 34 * proto_merkle::DEPTH <= MERKLE_PROOF_SCRATCH
);
const _: () = assert!(MERKLE_PROOF_SCRATCH + SEALED_BATCH <= newt_core::hub_roster_state::PART);

/// In-RAM resume cursor across clean between-batch TLS passes of one Wi-Fi session.
/// Discarded on cold boot or any retryable error; never trusted without matching
/// the authenticated durable `.nhc` frontier.
pub struct PassCursor {
    fence: Hash,
    inventory_root: Hash,
    source_count: u32,
    prior_root: Option<proto_merkle::Root>,
    stream_valid: bool,
    pub(super) probe_step: u8,
    verified_prefix: u32,
    staged_count: u32,
    last_verified: Option<Book>,
    prior_next: u32,
    prior_last: Option<Book>,
    local_pos: MergePosition,
    completeness: Completeness,
}

impl PassCursor {
    /// Monotonic progress tuple `(staged_count, verified_prefix, probe_step)` across passes.
    pub fn progress(&self) -> (u32, u32, u8) {
        (self.staged_count, self.verified_prefix, self.probe_step)
    }

    /// Initial reconciled cursor after `abort_committed == Ok(false)` or fresh
    /// `begin_merkle` so a slow-link timeout before batch 0 completes can enter
    /// a fresh TLS pass without repeating `/v1/mutation/status`. `stream_valid`
    /// stays `false` so the next pass always starts stream state cleanly from 0.
    fn reconciled(
        fence: Hash,
        inventory: proto_merkle::Root,
        staged_count: u32,
    ) -> Self {
        Self {
            fence,
            inventory_root: inventory.hash,
            source_count: inventory.count,
            prior_root: None,
            stream_valid: false,
            probe_step: PROBE_START,
            verified_prefix: 0,
            staged_count,
            last_verified: None,
            prior_next: 0,
            prior_last: None,
            local_pos: MergePosition::START,
            completeness: Completeness::new(inventory.count, 0, None),
        }
    }

    /// Read-only reconciliation progress cursor for Branch A / Branch C /
    /// post-consent legacy recovery across slow-link TLS passes.
    pub(super) fn probe(intent: Hash, step: u8) -> Self {
        Self {
            fence: intent,
            inventory_root: [0; 32],
            source_count: 0,
            prior_root: None,
            stream_valid: false,
            probe_step: step,
            verified_prefix: 0,
            staged_count: 0,
            last_verified: None,
            prior_next: 0,
            prior_last: None,
            local_pos: MergePosition::START,
            completeness: Completeness::new(0, 0, None),
        }
    }

    /// Keep the clean batch boundary this pass just reached, if the local
    /// observation stream has a resumable position. Out of line so the new
    /// cursor and its `Completeness` copy do not sit in `drive_pass`'s frame,
    /// which is under the deepest stack of every removal batch.
    #[inline(never)]
    fn keep_boundary(
        slot: &mut Option<Self>,
        fence: &Hash,
        inventory: proto_merkle::Root,
        prior_root: Option<proto_merkle::Root>,
        verified_prefix: u32,
        staged_count: u32,
        last_verified: Option<Book>,
        carried_buf: &CarriedBuffer,
        local_obs: &LocalObservations<'_>,
        completeness: &Completeness,
    ) {
        if let Some(local_pos) = local_obs.position() {
            *slot = Some(Self {
                fence: *fence,
                inventory_root: inventory.hash,
                source_count: inventory.count,
                prior_root,
                stream_valid: true,
                probe_step: PROBE_START,
                verified_prefix,
                staged_count,
                last_verified,
                prior_next: carried_buf.popped_count(),
                prior_last: carried_buf.last_popped(),
                local_pos,
                completeness: completeness.clone(),
            });
        }
    }

    pub(super) fn matches_probe(&self, intent: &Hash) -> bool {
        !self.stream_valid && self.probe_step != PROBE_START && self.fence == *intent
    }

    fn matches(
        &self,
        fence: &Hash,
        inventory: proto_merkle::Root,
        prior_root: Option<proto_merkle::Root>,
        entry_staged: u32,
        last_book: Option<Book>,
        prior_total: u32,
    ) -> bool {
        self.stream_valid
            && self.fence == *fence
            && self.inventory_root == inventory.hash
            && self.source_count == inventory.count
            && self.prior_root == prior_root
            && self.staged_count == entry_staged
            && self.verified_prefix <= entry_staged
            && (self.verified_prefix < entry_staged || self.last_verified == last_book)
            && self.prior_next <= prior_total
    }
}

struct BatchLeaves {
    entries: [(Book, Hash); BATCH],
}

impl BatchLeaves {
    #[inline(never)]
    fn init(slot: &mut Option<Self>) -> &mut Self {
        slot.insert(Self { entries: [([0; 16], [0; 32]); BATCH] })
    }
}

enum BatchOutcome {
    Done(Hash),
    Continue { staged: u32, total: u32 },
    Abort,
}

struct StageCtx<'a, 'b, P: P256Port, R: TryCryptoRng> {
    stored: &'a Stored,
    sign: &'a mut Signer<'b, P, R>,
    p256: P256,
    service: &'a Service<'a>,
    removal: &'a Removal,
    epoch_start: u64,
    key: &'a Hash,
    prior: Option<PriorInfo>,
    prior_buf: &'a [u8; PRIOR_SUCCESSOR],
    fence: Fence,
    inventory: proto_merkle::Root,
    batch_limit: usize,
    reconciled_this_pass: bool,
}

#[inline(never)]
pub(super) fn stage_merkle<L: Link, N: Native + Directory, P: P256Port, R: TryCryptoRng>(
    link: &mut L,
    card: &mut Card<'_, N>,
    credentials: &DeviceCredentials,
    removal: &Removal,
    key: &[u8; 32],
    room: &mut Network<'_>,
    scratch: &mut [u8],
    package: &mut [u8],
    entropy: &mut NetworkEntropy<R>,
    journal: &mut Journal,
    fresh: bool,
    local: &LocalScan,
    cursor: &mut Option<PassCursor>,
    stored: &Stored,
) -> Result<Stage, Failure> {
    use Failure::{Refused, Retry};
    let p256 = P256::of::<P>();
    let parent = &removal.parent;
    let Roster::Known(chain) = stored.roster() else { return Err(Refused) };
    let _keys = credentials.keys.as_ref().ok_or(Refused)?;
    let service = Service {
        origin: credentials.origin.as_str(),
        grant: &credentials.grant,
        collection: &parent.collection,
    };
    let mut sign = Signer::<P, R> { credentials, entropy, signer: core::marker::PhantomData };
    let epoch_start = u64::from(chain.epoch_start());

    // Branch A: upgrade mid-legacy-staging (nonempty v2 progress) OR persisted
    // 32-byte pre-begin/abort fence record. Authenticate the saved fence ID
    // directly from `.nhc`, reconcile via `/v1/mutation/status` (within 24h) or
    // positive `200 OK /v1/pairing/pending` (unfenced >24h), else abort directly.
    if !journal.is_frontier() && journal.progress_len() != 0 {
        let prefix = package.get(..journal.progress_len()).ok_or(Retry)?;
        let saved_fence = verify_legacy_progress(key, prefix, journal.tag()).ok_or(Retry)?;
        let entry_step = cursor
            .as_ref()
            .filter(|c| c.matches_probe(&removal.intent))
            .map_or(PROBE_START, |c| c.probe_step);
        if entry_step >= PROBE_UNFENCED && journal.progress_len() == 32 {
            let mut step = entry_step;
            return step_unfenced_receipts(
                link, &mut sign, &service, removal, room, entry_step, &mut step, cursor,
            );
        }
        let mut step = entry_step;
        if step < PROBE_ROSTER_UNCHANGED {
            if abort_committed(
                link, &mut sign, &service, removal, &saved_fence,
                room.turn.bucket, room.body, room.reply,
            )? {
                *cursor = None;
                return Ok(Stage::AlreadyAborted);
            }
            step = PROBE_ROSTER_UNCHANGED;
        }
        while step < PROBE_UNFENCED {
            match probe_fence_once(link, &mut sign, room.turn.bucket, room.body, room.reply) {
                Ok(FenceProbe::Unfenced) => {
                    if journal.progress_len() > 32 {
                        *cursor = None;
                        return Ok(Stage::AlreadyAborted);
                    }
                    step = PROBE_UNFENCED;
                }
                Ok(FenceProbe::KeptRefused) => {
                    if step == PROBE_FENCE_REFUSED_ONCE {
                        *cursor = None;
                        return Ok(Stage::Abort(saved_fence));
                    }
                    step = PROBE_FENCE_REFUSED_ONCE;
                }
                Err(Retry) if step > entry_step => {
                    *cursor = Some(PassCursor::probe(removal.intent, step));
                    return Ok(Stage::Continue { staged: 0, total: 0 });
                }
                _ => {
                    *cursor = None;
                    return Ok(Stage::Abort(saved_fence));
                }
            }
        }
        return step_unfenced_receipts(
            link, &mut sign, &service, removal, room, entry_step, &mut step, cursor,
        );
    }

    // Branch B: resumed v3 Merkle frontier (including `count == 0` empty
    // inventories). Authenticate the saved `Inventory` (and shape) directly from
    // `.nhc`, reconcile any already-committed abort via `/v1/mutation/status` or
    // positive `200 OK /v1/pairing/pending`, and NEVER call `begin_merkle`: all
    // subsequent operations stay bound to the authenticated `saved_inv.fence`.
    let mac = FrontierMac(key);
    let was_frontier = journal.is_frontier();

    // Branch C: zero-progress resumed journal (`!fresh && !is_frontier && progress_len == 0`).
    // Never issue any mutating begin (`begin_merkle` or legacy `begin`) automatically.
    if !was_frontier && !fresh {
        return reconcile_zero_progress(link, &mut sign, p256, &service, removal, room, cursor);
    }

    let (merge_scratch, rest) = scratch.split_first_chunk_mut::<MERGE_BYTES>().ok_or(Retry)?;
    let (prior_buf, _) = rest.split_first_chunk_mut::<PRIOR_SUCCESSOR>().ok_or(Retry)?;

    let (fence, inventory, prior, reconciled_this_pass) = if was_frontier {
        let saved_inv = saved_frontier_inventory(key, package, journal.tag()).ok_or(Retry)?;
        let saved_staged = {
            let frontier_bytes = package.first_chunk_mut::<STATE_BYTES>().ok_or(Retry)?;
            Frontier::resume(journal, frontier_bytes, &saved_inv, &mac).ok_or(Retry)?.staged_count()
        };
        let already_reconciled = cursor.as_ref().is_some_and(|c| c.fence == saved_inv.fence);
        if !already_reconciled {
            *cursor = None;
            if abort_committed(
                link, &mut sign, &service, removal, &saved_inv.fence,
                room.turn.bucket, room.body, room.reply,
            )? {
                return Ok(Stage::AlreadyAborted);
            }
        }
        // Empty resumed v3 frontiers and non-sorted local scans cannot advance via
        // `read_batch`: probe `/v1/pairing/pending` (reconciling on 200 OK, handing
        // off across a slow-link timeout after `abort_committed`), and otherwise
        // return `Stage::Abort(fence)` (for empty/Refused) or `Retry`.
        let inv_root = proto_merkle::Root { count: saved_inv.count, hash: saved_inv.root };
        if saved_inv.count == 0 || !matches!(local, LocalScan::Sorted(_)) {
            let abort_if_fenced = saved_inv.count == 0 || matches!(local, LocalScan::Refused);
            let entry_step = if already_reconciled {
                cursor.as_ref().map_or(PROBE_ROSTER_UNCHANGED, |c| c.probe_step.max(PROBE_ROSTER_UNCHANGED))
            } else {
                PROBE_START
            };
            let mut step = if already_reconciled { entry_step } else { PROBE_ROSTER_UNCHANGED };
            loop {
                match probe_fence_once(link, &mut sign, room.turn.bucket, room.body, room.reply) {
                    Ok(FenceProbe::Unfenced) => {
                        *cursor = None;
                        return Ok(Stage::AlreadyAborted);
                    }
                    Ok(FenceProbe::KeptRefused) => {
                        if step == PROBE_FENCE_REFUSED_ONCE {
                            *cursor = None;
                            return if abort_if_fenced { Ok(Stage::Abort(saved_inv.fence)) } else { Err(Retry) };
                        }
                        step = PROBE_FENCE_REFUSED_ONCE;
                    }
                    Err(Retry) if step > entry_step => {
                        let mut c = PassCursor::reconciled(saved_inv.fence, inv_root, saved_staged);
                        c.probe_step = step;
                        *cursor = Some(c);
                        return Ok(Stage::Continue { staged: saved_staged, total: saved_inv.count });
                    }
                    _ => {
                        *cursor = None;
                        return if abort_if_fenced { Ok(Stage::Abort(saved_inv.fence)) } else { Err(Retry) };
                    }
                }
            }
        }
        // Nonempty live v3 frontier: go straight to fence-bound `read_batch` /
        // `stage_batch` on this open pass (never risking a closing 403 on
        // `/v1/pairing/pending` before staging). If `read_batch` is refused
        // (`ReadRefused`), reconcile below via `/v1/pairing/pending`.
        let prior = match load_prior(
            link, card, stored, &mut sign, p256, parent, epoch_start,
            &mut room.roster, room.turn.bucket, room.body, room.reply, prior_buf,
        ) {
            Ok(prior) => prior,
            Err(Retry) if !already_reconciled => {
                *cursor = Some(PassCursor::reconciled(saved_inv.fence, inv_root, saved_staged));
                return Ok(Stage::Continue { staged: saved_staged, total: saved_inv.count });
            }
            Err(err) => {
                *cursor = None;
                return Err(err);
            }
        };
        (
            Fence { intent: removal.intent, fence: saved_inv.fence },
            inv_root,
            prior,
            !already_reconciled,
        )
    } else {
        // Fresh user-confirmed removal (`fresh == true`, `LocalScan::Sorted`).
        // Load and validate the prior rotation BEFORE calling `begin_merkle` so a
        // refused roster read cannot clear `.nhc` after the Hub has fenced/retired.
        let prior = load_prior(
            link, card, stored, &mut sign, p256, parent, epoch_start,
            &mut room.roster, room.turn.bucket, room.body, room.reply, prior_buf,
        )?;
        let (fence, inventory) = begin_merkle(
            link, card, journal, key, room.turn.book.sector, &mut sign, &service, removal,
            room.turn.envelope, room.body, room.turn.bucket, room.reply,
        )?;
        (fence, inventory, prior, true)
    };

    let LocalScan::Sorted(sorted) = local else {
        return Err(Retry);
    };

    let inv = Inventory { fence: fence.fence, root: inventory.hash, count: inventory.count };
    let frontier_bytes = package.first_chunk_mut::<STATE_BYTES>().ok_or(Retry)?;
    let mut frontier = if was_frontier {
        Frontier::resume(journal, frontier_bytes, &inv, &mac).ok_or(Retry)?
    } else {
        match Frontier::start(journal, frontier_bytes, &inv, &mac) {
            Some(mut frontier) => {
                // Immediately persist the authenticated v3 frontier (with `fence` ID)
                // before reading batch 0 so every subsequent retry stays fence-bound.
                save_frontier(&mut frontier, card, room.turn.book.sector)?;
                frontier
            }
            None => {
                persist_abort_fence(card, journal, key, &fence.fence, room.turn.book.sector)?;
                return Ok(Stage::Abort(fence.fence));
            }
        }
    };

    let batch_limit = safe_batch_limit(inventory, prior);
    if batch_limit == 0 {
        drop(frontier);
        return Ok(Stage::Abort(fence.fence));
    }

    let outcome = {
        let mut ctx = StageCtx {
            stored,
            sign: &mut sign,
            p256,
            service: &service,
            removal,
            epoch_start,
            key,
            prior,
            prior_buf,
            fence,
            inventory,
            batch_limit,
            reconciled_this_pass,
        };
        run_batches(
            link, card, &mut ctx, room, merge_scratch,
            &mut frontier, sorted, cursor,
        )
    };
    drop(frontier);

    let outcome = match outcome {
        Ok(outcome) => outcome,
        Err(Failure::ReadRefused) if was_frontier => {
            *cursor = None;
            return match hub_fence_state(link, &mut sign, room.turn.bucket, room.body, room.reply) {
                Ok(HubFence::Unfenced) => Ok(Stage::AlreadyAborted),
                Ok(HubFence::Refused) => Err(Retry),
                Ok(HubFence::ClosingRefused) | Err(_) => Ok(Stage::ProbeFence),
            };
        }
        Err(err) => return Err(err),
    };

    match outcome {
        BatchOutcome::Done(merkle_root) => Ok(Stage::ReadyToAssemble { inventory: inv, manifest_root: merkle_root }),
        BatchOutcome::Continue { staged, total } => Ok(Stage::Continue { staged, total }),
        BatchOutcome::Abort => Ok(Stage::Abort(fence.fence)),
    }
}

#[inline(never)]
fn run_batches<L: Link, N: Native + Directory, P: P256Port, R: TryCryptoRng>(
    link: &mut L,
    card: &mut Card<'_, N>,
    ctx: &mut StageCtx<'_, '_, P, R>,
    room: &mut Network<'_>,
    merge_scratch: &mut [u8; MERGE_BYTES],
    frontier: &mut Frontier<'_>,
    sorted: &SortedObservations,
    cursor: &mut Option<PassCursor>,
) -> Result<BatchOutcome, Failure> {
    use Failure::{Authentication, Retry};
    let prior_root = ctx.prior.and_then(|info| info.merkle_root());
    let prior_total = ctx.prior.map_or(0, |info| info.total());
    let initial_pos = cursor.as_ref().filter(|c| {
        c.matches(
            &ctx.fence.fence, ctx.inventory, prior_root,
            frontier.staged_count(), frontier.last_book().copied(), prior_total,
        )
    }).map(|c| c.local_pos);

    let native_result = sorted.with_local_at(card.native, card.state, merge_scratch, initial_pos, |native, local_obs| {
        let Some((carried_slot, leaves_slot)) = room.turn.book.prefix
            .split_first_chunk_mut::<{ lent_size::<CarriedBuffer>() }>()
        else { return Ok(Err(Retry)); };
        let Some(leaves_slot) = leaves_slot
            .first_chunk_mut::<{ lent_size::<BatchLeaves>() }>()
        else { return Ok(Err(Retry)); };
        let Some((proof_buf, rest)) = room.roster.part
            .split_first_chunk_mut::<MERKLE_PROOF_SCRATCH>()
        else { return Ok(Err(Retry)); };
        let Some(sealed_buf) = rest.first_chunk_mut::<SEALED_BATCH>()
        else { return Ok(Err(Retry)); };
        let mut card = Card {
            native,
            facts: card.facts,
            state: card.state,
            lost: card.lost,
            #[cfg(feature = "hub-adoption-bench")]
            after_rotation_sector: card.after_rotation_sector,
        };
        let result = with_lent(carried_slot, |carried_opt| {
            let carried_buf = CarriedBuffer::init(carried_opt);
            with_lent(leaves_slot, |leaves_opt| {
                let batch_leaves = BatchLeaves::init(leaves_opt);
                drive_pass(
                    link, &mut card, ctx,
                    room.turn.book.sector, proof_buf, room.roster.sector, room.turn.bucket,
                    room.body, room.reply, sealed_buf, frontier, local_obs, carried_buf,
                    batch_leaves, cursor,
                )
            })
        });
        match result {
            Some(Some(outcome)) => Ok(outcome),
            _ => Ok(Err(Retry)),
        }
    });

    match native_result {
        Ok(Ok(outcome)) => Ok(outcome),
        Ok(Err(Authentication)) => Ok(BatchOutcome::Abort),
        Ok(Err(other)) => Err(other),
        Err(ObservationFailure::Refused) => Ok(BatchOutcome::Abort),
        Err(ObservationFailure::Io) => Err(Retry),
    }
}

#[inline(never)]
#[expect(clippy::too_many_arguments, reason = "explicit split framebuffer slices")]
fn drive_pass<L: Link, N: Native, P: P256Port, R: TryCryptoRng>(
    link: &mut L,
    card: &mut Card<'_, N>,
    ctx: &mut StageCtx<'_, '_, P, R>,
    sector: &mut Sector,
    proof_buf: &mut [u8; MERKLE_PROOF_SCRATCH],
    roster_sector: &mut Sector,
    bucket: &mut [u8; BUCKET],
    body: &mut [u8],
    reply: &mut [u8; crate::hub_loan::REPLY],
    sealed_buf: &mut [u8; SEALED_BATCH],
    frontier: &mut Frontier<'_>,
    local_obs: &mut LocalObservations<'_>,
    carried_buf: &mut CarriedBuffer,
    batch_leaves: &mut BatchLeaves,
    cursor: &mut Option<PassCursor>,
) -> Result<BatchOutcome, Failure> {
    use Failure::{Authentication, Retry};

    let entry_staged = frontier.staged_count();
    let mut saved_count = entry_staged;
    let last_book = frontier.last_book().copied();
    let prior_total = ctx.prior.map_or(0, |info| info.total());

    let prior_root = ctx.prior.and_then(|info| info.merkle_root());
    let matched_valid = cursor.as_ref().is_some_and(|c| {
        c.matches(&ctx.fence.fence, ctx.inventory, prior_root, entry_staged, last_book, prior_total)
    });
    if !matched_valid {
        *cursor = None;
    }

    let (entry_verified, mut verified_prefix, mut last_verified, mut completeness, carried_start, carried_last) =
        match cursor.as_ref() {
            Some(c) => (c.verified_prefix, c.verified_prefix, c.last_verified, c.completeness.clone(), c.prior_next, c.prior_last),
            None => (0, 0, None, Completeness::new(ctx.inventory.count, prior_total, None), 0, None),
        };
    carried_buf.reset(carried_start, carried_last);
    let mut carried_state = CarriedState { next_fetch: carried_start, last_fetched: carried_last };

    let mut batches_this_pass = 0usize;
    let mut fetched_carried_page = false;
    let mut loop_error = None;

    // On cold boot (or after a retryable error), replay proof-verified inventory
    // over `[0..staged_count)` through the exact same `Completeness` state machine
    // so rebuilt `.nho` observations for already-staged books are fully checked.
    while verified_prefix < frontier.staged_count() {
        if (card.lost)() {
            loop_error = Some(Failure::LocalIo);
            break;
        }
        if batches_this_pass >= PASS_BATCHES
            || (batches_this_pass > 0 && link.remaining_ms() < PASS_RESERVE_MS)
        {
            break;
        }
        let count = ctx.batch_limit.min((frontier.staged_count() - verified_prefix) as usize);
        match refill_carried(
            link, card, ctx.sign, ctx.prior, ctx.prior_buf, &ctx.removal.parent, count + 1,
            bucket, body, reply, carried_buf, &mut carried_state,
        ) {
            Ok(cached) => fetched_carried_page |= cached,
            Err(err) => {
                loop_error = Some(err);
                break;
            }
        }
        let reply_len = match fetch_batch(
            link, ctx.sign, ctx.fence, ctx.inventory, verified_prefix, count, bucket, body, reply,
        ) {
            Ok(len) => len,
            Err(err) => {
                loop_error = Some(err);
                break;
            }
        };
        match verify_prefix_batch(
            &reply[..reply_len], count, ctx.p256, &ctx.removal.parent.collection,
            card.native, &mut completeness, carried_buf, local_obs,
        ) {
            Ok(batch_last) => {
                verified_prefix += count as u32;
                last_verified = batch_last;
                batches_this_pass += 1;
                PassCursor::keep_boundary(
                    cursor, &ctx.fence.fence, ctx.inventory, prior_root, verified_prefix,
                    frontier.staged_count(), last_verified, carried_buf, local_obs, &completeness,
                );
            }
            Err(err) => {
                loop_error = Some(err);
                break;
            }
        }
    }

    if loop_error.is_none()
        && verified_prefix == frontier.staged_count()
        && frontier.staged_count() > 0
        && last_verified != frontier.last_book().copied()
    {
        *cursor = None;
        return Err(Authentication);
    }

    let target = verified::Checkpoint {
        version: ctx.removal.parent.version.checked_add(1).ok_or(Authentication)?,
        epoch: ctx.removal.parent.epoch.checked_add(1).ok_or(Authentication)?,
        ..ctx.removal.parent
    };

    while loop_error.is_none()
        && verified_prefix == frontier.staged_count()
        && frontier.staged_count() < ctx.inventory.count
    {
        if (card.lost)() {
            loop_error = Some(Failure::LocalIo);
            break;
        }
        if batches_this_pass >= PASS_BATCHES
            || (batches_this_pass > 0 && link.remaining_ms() < PASS_RESERVE_MS)
        {
            break;
        }
        let start = frontier.staged_count();
        let count = ctx.batch_limit.min((ctx.inventory.count - start) as usize);

        // Refill carried queue BEFORE read_batch overwrites `reply`.
        // At most `count` carried rows match this batch, plus 1 peek for tail check.
        match refill_carried(
            link, card, ctx.sign, ctx.prior, ctx.prior_buf, &ctx.removal.parent, count + 1,
            bucket, body, reply, carried_buf, &mut carried_state,
        ) {
            Ok(cached) => fetched_carried_page |= cached,
            Err(err) => {
                loop_error = Some(err);
                break;
            }
        }

        let reply_len = match fetch_batch(
            link, ctx.sign, ctx.fence, ctx.inventory, start, count, bucket, body, reply,
        ) {
            Ok(len) => len,
            Err(err) => {
                loop_error = Some(err);
                break;
            }
        };

        let mut sealed_offsets = [0usize; BATCH + 1];
        let (batch_reply, prior_scratch) = reply.split_at_mut(reply_len);
        let batch_digest = match seal_batch::<L::Failure, N, P, R>(
            batch_reply, prior_scratch, count, card, ctx, &target, proof_buf, roster_sector, bucket,
            sealed_buf, &mut sealed_offsets, batch_leaves,
            &mut completeness, carried_buf, local_obs,
        ) {
            Ok(digest) => digest,
            Err(err) => {
                loop_error = Some(err);
                break;
            }
        };

        if let Err(err) = submit_batch(
            link, ctx.sign, ctx.service, ctx.fence, sealed_buf, &sealed_offsets[..=count],
            &batch_digest, bucket, reply, body,
        ) {
            loop_error = Some(err);
            break;
        }

        for &(book, leaf) in &batch_leaves.entries[..count] {
            if frontier.push::<Sha256>(&book, leaf).is_none() {
                *cursor = None;
                return Err(Authentication);
            }
        }
        verified_prefix = frontier.staged_count();
        last_verified = frontier.last_book().copied();
        batches_this_pass += 1;

        if frontier.staged_count() == ctx.inventory.count || batches_this_pass % CHECKPOINT_BATCHES == 0 {
            if save_frontier(frontier, card, sector).is_err() {
                *cursor = None;
                return Err(Retry);
            }
            saved_count = frontier.staged_count();
        }
        PassCursor::keep_boundary(
            cursor, &ctx.fence.fence, ctx.inventory, prior_root, verified_prefix,
            frontier.staged_count(), last_verified, carried_buf, local_obs, &completeness,
        );
    }

    match loop_error {
        None if verified_prefix == ctx.inventory.count && frontier.staged_count() == ctx.inventory.count => {
            *cursor = None;
            if ctx.inventory.count == 0 {
                let _ = refill_carried(
                    link, card, ctx.sign, ctx.prior, ctx.prior_buf, &ctx.removal.parent, 1,
                    bucket, body, reply, carried_buf, &mut carried_state,
                )?;
            }
            let end = {
                let mut streams = BatchStreams {
                    source: None,
                    carried: carried_buf,
                    local: local_obs,
                    native: card.native,
                };
                completeness.next(&mut streams)
            };
            match end {
                Ok(None) => {}
                Ok(Some(_)) => return Err(Authentication),
                Err(CompletenessError::Stream(ObservationFailure::Io)) => return Err(Failure::LocalIo),
                Err(_) => return Err(Authentication),
            }
            if saved_count != ctx.inventory.count {
                save_frontier(frontier, card, sector)?;
            }
            let root = frontier.root::<Sha256>().ok_or(Authentication)?;
            Ok(BatchOutcome::Done(root))
        }
        None => {
            if frontier.staged_count() > saved_count {
                if save_frontier(frontier, card, sector).is_err() {
                    *cursor = None;
                    return Err(Retry);
                }
            }
            Ok(BatchOutcome::Continue { staged: frontier.staged_count(), total: ctx.inventory.count })
        }
        Some(Authentication) => {
            *cursor = None;
            Err(Authentication)
        }
        Some(Failure::LocalIo) => {
            // Local SD `.nho` failure: discard in-RAM cursor so next pass revalidates from 0.
            *cursor = None;
            if frontier.staged_count() > saved_count {
                if save_frontier(frontier, card, sector).is_ok() {
                    saved_count = frontier.staged_count();
                    return Ok(BatchOutcome::Continue { staged: saved_count, total: ctx.inventory.count });
                }
                return Err(Retry);
            }
            if saved_count > entry_staged {
                return Ok(BatchOutcome::Continue { staged: saved_count, total: ctx.inventory.count });
            }
            Err(Retry)
        }
        Some(other) => {
            // Network/timeout failure on an unfinished batch: save any completed
            // batches first, then preserve the clean boundary cursor captured before
            // the failed batch started so a slow link never replays the same prefix!
            if frontier.staged_count() > saved_count {
                if save_frontier(frontier, card, sector).is_ok() {
                    saved_count = frontier.staged_count();
                } else {
                    *cursor = None;
                    return Err(Retry);
                }
            }
            let advanced = cursor.as_ref().is_some_and(|c| {
                c.stream_valid
                    && c.staged_count == saved_count
                    && (c.staged_count, c.verified_prefix) > (entry_staged, entry_verified)
            });
            if advanced {
                return Ok(BatchOutcome::Continue { staged: saved_count, total: ctx.inventory.count });
            }
            if saved_count > entry_staged {
                *cursor = Some(PassCursor::reconciled(ctx.fence.fence, ctx.inventory, saved_count));
                return Ok(BatchOutcome::Continue { staged: saved_count, total: ctx.inventory.count });
            }
            if !matches!(other, Failure::ReadRefused) {
                if fetched_carried_page {
                    if let Some(c) = cursor.as_mut().filter(|c| c.stream_valid && c.staged_count == saved_count) {
                        c.probe_step = 1;
                    } else {
                        let mut c = PassCursor::reconciled(ctx.fence.fence, ctx.inventory, saved_count);
                        c.probe_step = 1;
                        *cursor = Some(c);
                    }
                    return Ok(BatchOutcome::Continue { staged: saved_count, total: ctx.inventory.count });
                }
                if ctx.reconciled_this_pass {
                    *cursor = Some(PassCursor::reconciled(ctx.fence.fence, ctx.inventory, saved_count));
                    return Ok(BatchOutcome::Continue { staged: saved_count, total: ctx.inventory.count });
                }
            }
            *cursor = None;
            Err(other)
        }
    }
}

/// Bound `read_batch` count so `reply` (`24,576 B`) always retains enough tail
/// headroom (`prior_scratch`) to load an SD-cached Suite 2 prior successor
/// (`newt-hub.nhp`, up to `MAX_SUCCESSOR_V2 = 13,061 B`) when `!info.in_ram`.
fn safe_batch_limit(inventory: proto_merkle::Root, prior: Option<PriorInfo>) -> usize {
    let depth = |count: u32| (u32::BITS - count.saturating_sub(1).leading_zeros()) as usize;
    let prior_root = prior.and_then(|info| info.merkle_root());
    let reserved = prior.filter(|info| !info.in_ram).map_or(0, |info| info.succ_len);
    let outer = 4 + 2 * depth(inventory.count) * 34;
    let witness = prior_root.map_or(1, |root| 1 + MAX_MANIFEST_ROW + 5 + 2 + depth(root.count) * 34);
    let budget = crate::hub_loan::REPLY.saturating_sub(reserved).saturating_sub(outer);
    let fit = budget / (1 + MAX_MIGRATION_ENVELOPE + witness);
    merkle::read_capacity(inventory, prior_root).min(BATCH_BOOKS).min(fit)
}

fn saved_frontier_inventory(key: &Hash, package: &[u8], tag: &Hash) -> Option<Inventory> {
    use newt_core::hub_cutover::ProgressMac;
    let state = package.first_chunk::<STATE_BYTES>()?;
    let fence: Hash = state[..32].try_into().ok()?;
    let root: Hash = state[32..64].try_into().ok()?;
    let count = u32::from_le_bytes(state[64..68].try_into().ok()?);
    FrontierMac(key).verify(&fence, state, tag).then_some(Inventory { fence, root, count })
}

fn decode_source<'a>(
    p256: P256,
    envelope_bytes: &'a [u8],
    collection: &Hash,
    source: &Source,
    predecessor: Option<&Hash>,
) -> Result<client::Envelope<'a>, Failure> {
    use Failure::Authentication;
    let Read::Record(record) = Read::decode(p256, envelope_bytes, collection, &source.book)
        .map_err(|_| Authentication)?
    else {
        return Err(Authentication);
    };
    if record.revision().map_err(|_| Authentication)? != source.revision
        || record.digest() != source.digest
        || (predecessor.is_some() && record.predecessor().map_err(|_| Authentication)?.as_ref() != predecessor)
    {
        return Err(Authentication);
    }
    Ok(record)
}

#[inline(never)]
fn verify_prefix_batch<N: Native>(
    reply: &[u8],
    count: usize,
    p256: P256,
    collection: &Hash,
    native: &mut N,
    completeness: &mut Completeness,
    carried_buf: &mut CarriedBuffer,
    local_obs: &mut LocalObservations<'_>,
) -> Result<Option<Book>, Failure> {
    use Failure::Authentication;
    let mut batch_cursor = BatchCursor::new(reply, count)?;
    let mut last = None;
    for _ in 0..count {
        let (source, envelope_bytes, _) = batch_cursor.next()?.ok_or(Authentication)?;
        let obs = Observation { book: source.book, revision: source.revision, digest: source.digest };
        let covered = {
            let mut streams = BatchStreams {
                source: Some(obs),
                carried: carried_buf,
                local: local_obs,
                native,
            };
            match completeness.next(&mut streams) {
                Ok(Some(covered)) => covered,
                Ok(None) => return Err(Authentication),
                Err(CompletenessError::Stream(ObservationFailure::Io)) => return Err(Failure::LocalIo),
                Err(_) => return Err(Authentication),
            }
        };
        if covered.source != obs {
            return Err(Authentication);
        }
        // Share the exact source-envelope + predecessor digest check with first-time staging.
        decode_source(p256, envelope_bytes, collection, &source, covered.predecessor.as_ref())?;
        last = Some(source.book);
    }
    Ok(last)
}

#[inline(never)]
#[expect(clippy::too_many_arguments, reason = "explicit split framebuffer slices")]
fn seal_batch<F, N: Native, P: P256Port, R: TryCryptoRng>(
    reply: &[u8],
    prior_scratch: &mut [u8],
    count: usize,
    card: &mut Card<'_, N>,
    ctx: &mut StageCtx<'_, '_, P, R>,
    target: &verified::Checkpoint,
    proof_buf: &mut [u8; MERKLE_PROOF_SCRATCH],
    roster_sector: &mut Sector,
    bucket: &mut [u8; BUCKET],
    sealed_buf: &mut [u8; SEALED_BATCH],
    sealed_offsets: &mut [usize; BATCH + 1],
    batch_leaves: &mut BatchLeaves,
    completeness: &mut Completeness,
    carried_buf: &mut CarriedBuffer,
    local_obs: &mut LocalObservations<'_>,
) -> Result<Hash, Failure> {
    use Failure::{Authentication, Retry};
    let mut batch_cursor = BatchCursor::new(reply, count)?;
    let mut sealed_pos = 0usize;
    let mut batch_hasher = Sha256::default();
    let mut prior_loaded: Option<usize> = None;

    for idx in 0..count {
        let (source, envelope_bytes, witness_bytes) = batch_cursor.next()?.ok_or(Authentication)?;
        let obs = Observation { book: source.book, revision: source.revision, digest: source.digest };
        let covered = {
            let mut streams = BatchStreams {
                source: Some(obs),
                carried: carried_buf,
                local: local_obs,
                native: card.native,
            };
            match completeness.next(&mut streams) {
                Ok(Some(covered)) => covered,
                Ok(None) => return Err(Authentication),
                Err(CompletenessError::Stream(ObservationFailure::Io)) => return Err(Failure::LocalIo),
                Err(_) => return Err(Authentication),
            }
        };
        if covered.source != obs {
            return Err(Authentication);
        }

        let dst = sealed_buf
            .get_mut(sealed_pos..sealed_pos + MAX_MIGRATION_ENVELOPE)
            .ok_or(Retry)?;
        // Admit here, not inside the reseal: the prior manifest's witness
        // check recurses once per tree level and is the deepest stack of a
        // removal, so it must not also sit under the reseal's frame.
        let admitted = admit_frozen::<F, N, P, R>(
            card, ctx, &source, covered.predecessor.as_ref(), envelope_bytes, witness_bytes,
            proof_buf, prior_scratch, &mut prior_loaded, roster_sector,
        )?;
        let sealed_len = reseal_frozen(ctx, target, &source, admitted, bucket, dst)?;
        let rep_digest = sha256(&dst[..sealed_len]);
        batch_hasher.update(&rep_digest);

        batch_leaves.entries[idx] = (source.book, replacement_leaf(&source, &rep_digest)?);

        sealed_pos += sealed_len;
        sealed_offsets[idx + 1] = sealed_pos;
    }
    Ok(batch_hasher.finish())
}

/// Hash the replacement manifest row of one resealed book. Out of line so the
/// row buffer is not in `seal_batch`'s frame under the witness check.
#[inline(never)]
fn replacement_leaf(source: &Source, rep_digest: &Hash) -> Result<Hash, Failure> {
    let mut row_buf = [0u8; MAX_MANIFEST_ROW];
    let mut out = Encoder::new(&mut row_buf);
    cutover::replacement(&mut out, source, rep_digest).map_err(|_| Failure::Retry)?;
    Ok(leaf_hash::<Sha256>(out.finish()))
}

#[inline(never)]
fn save_frontier<N: Native>(
    frontier: &mut Frontier<'_>,
    card: &mut Card<'_, N>,
    sector: &mut Sector,
) -> Result<(), Failure> {
    if (card.lost)() {
        return Err(Failure::Retry);
    }
    // Borrow the constructed record in place through the deep save call.
    let mut file = RecordFile::cutover(card.native, card.facts, card.state);
    let file = file.as_mut().ok_or(Failure::Retry)?;
    match frontier.save::<_, Sha256>(file, sector) {
        Saved::Saved(()) if !(card.lost)() => Ok(()),
        _ => Err(Failure::Retry),
    }
}

struct BatchStreams<'a, 'b, N: Native> {
    source: Option<Observation>,
    carried: &'a mut CarriedBuffer,
    local: &'a mut LocalObservations<'b>,
    native: &'a mut N,
}

impl<N: Native> Streams for BatchStreams<'_, '_, N> {
    type Error = ObservationFailure;

    fn inventory(&mut self) -> Result<Option<Observation>, Self::Error> {
        Ok(self.source.take())
    }

    fn carried(&mut self) -> Result<Option<Carried>, Self::Error> {
        Ok(self.carried.pop())
    }

    fn local(&mut self) -> Result<Option<Observation>, Self::Error> {
        self.local.next(self.native)
    }
}

#[inline(never)]
fn begin_merkle<L: Link, N: Native, P: P256Port, R: TryCryptoRng>(
    link: &mut L,
    card: &mut Card<'_, N>,
    journal: &mut Journal,
    key: &Hash,
    sector: &mut Sector,
    sign: &mut Signer<'_, P, R>,
    service: &Service<'_>,
    removal: &Removal,
    intent_bytes: &mut [u8],
    request: &mut [u8],
    challenge: &mut [u8; BUCKET],
    reply: &mut [u8],
) -> Result<(Fence, proto_merkle::Root), Failure> {
    use Failure::{BeginRefused, Refused, Retry};
    let intent = cutover::intent(&removal.parent, &removal.core, intent_bytes).map_err(|_| Refused)?;
    if sha256(intent) != removal.intent {
        return Err(Refused);
    }
    let signature = ecdsa::sign::<P>(&sign.credentials.secrets.signing, &removal.intent, sign.entropy)
        .map_err(|_| Retry)?;
    let mut body = merkle::begin(intent, &signature, request).map_err(|_| Refused)?;
    let before = link.remaining_ms();
    let chal_len = link.post(CHALLENGE, &service.ask(), challenge).map_err(|failure| {
        if L::status(&failure) == Some(REFUSED) { Refused } else { Retry }
    })?;
    let chal_bytes = challenge.get(..chal_len).ok_or(Retry)?;
    let parsed = client::Challenge::decode(chal_bytes).map_err(|_| Retry)?;
    let nonce: Hash = chal_bytes.get(3..35).and_then(|s| s.try_into().ok()).ok_or(Retry)?;
    // Persist the challenge nonce (the Hub's new fence ID) into `.nhc` BEFORE
    // sending `/v1/cutover/begin_merkle` so a lost reply or crash before the
    // first frontier save can always abort that exact fence without re-beginning.
    persist_abort_fence(card, journal, key, &nonce, sector)?;
    let signed = body
        .sign_p256::<P>(service, parsed, &sign.credentials.secrets.service, sign.entropy)
        .map_err(|_| Retry)?;
    let len = match link.post(BEGIN_MERKLE, signed, reply) {
        Ok(len) => len,
        Err(failure) => {
            if L::kept_refusal(&failure) && before.saturating_sub(link.remaining_ms()) < CHALLENGE_WINDOW_MS {
                return Err(BeginRefused);
            }
            return Err(Retry);
        }
    };
    merkle::began(service, body.digest(), intent, reply.get(..len).ok_or(Retry)?).map_err(|_| Retry)
}

#[inline(never)]
fn fetch_batch<L: Link, P: P256Port, R: TryCryptoRng>(
    link: &mut L,
    sign: &mut Signer<'_, P, R>,
    fence: Fence,
    inventory: proto_merkle::Root,
    start: u32,
    count: usize,
    bucket: &mut [u8; BUCKET],
    body: &mut [u8],
    reply: &mut [u8],
) -> Result<usize, Failure> {
    let mut req = merkle::read_batch(fence, start, count, body).map_err(|_| Failure::Retry)?;
    let len = sign.post_body(link, READ_BATCH, &mut req, bucket, reply)
        .map_err(|_| Failure::Retry)?
        .map_err(|failure| {
            if L::status(&failure) == Some(REFUSED) { Failure::ReadRefused } else { Failure::Retry }
        })?;
    // Verify the batch subtree inclusion proof against `inventory` before touching any envelope.
    let bytes = reply.get(..len).ok_or(Failure::Authentication)?;
    for row in merkle::read(inventory, start, count, bytes).map_err(|_| Failure::Authentication)? {
        row.map_err(|_| Failure::Authentication)?;
    }
    Ok(len)
}

#[inline(never)]
fn submit_batch<L: Link, P: P256Port, R: TryCryptoRng>(
    link: &mut L,
    sign: &mut Signer<'_, P, R>,
    service: &Service<'_>,
    fence: Fence,
    sealed_buf: &[u8; SEALED_BATCH],
    offsets: &[usize],
    expected_digest: &Hash,
    bucket: &mut [u8; BUCKET],
    req_buf: &mut [u8; crate::hub_loan::REPLY],
    receipt_buf: &mut [u8],
) -> Result<(), Failure> {
    let slices = offsets.windows(2).map(|w| &sealed_buf[w[0]..w[1]]);
    let mut stage = merkle::stage_batch(fence, slices, &mut req_buf[..STAGE_BATCH_BODY])
        .map_err(|_| Failure::Retry)?;
    let reply_len = sign.post_body(link, STAGE_BATCH, &mut stage, bucket, receipt_buf)
        .map_err(|_| Failure::Retry)?
        .map_err(|_| Failure::Retry)?;
    match service.outcome(receipt_buf.get(..reply_len).ok_or(Failure::Retry)?, stage.operation(), stage.digest())
        .map_err(|_| Failure::Retry)?
    {
        client::Outcome::Committed(confirmed) if confirmed == *expected_digest => Ok(()),
        client::Outcome::Committed(_) => Err(Failure::Authentication),
        _ => Err(Failure::Retry),
    }
}

/// Open an admitted envelope and reseal its padded payload, unread, for the
/// target checkpoint. A record form this firmware cannot parse is carried, so
/// it never blocks removal or key rotation.
#[inline(never)]
fn reseal_frozen<P: P256Port, R: TryCryptoRng>(
    ctx: &mut StageCtx<'_, '_, P, R>,
    target: &verified::Checkpoint,
    source: &Source,
    admitted: client::Admitted<'_>,
    bucket: &mut [u8; BUCKET],
    output: &mut [u8],
) -> Result<usize, Failure> {
    use Failure::{Authentication, Retry};
    let parent = ctx.removal.parent;
    let old = &ctx.sign.credentials.keys.as_ref().ok_or(Retry)?.content;
    let (len, expected) = {
        let bucket = WipeBucket(bucket);
        let payload = admitted.open_payload(old, bucket.0).map_err(|_| Authentication)?;
        let replacement = Replacement {
            book: source.book,
            revision: source.revision.checked_add(1).ok_or(Authentication)?,
            source: source.digest,
            parent,
            target: *target,
            core: ctx.removal.core,
            payload,
        };
        (client::seal_replacement(ctx.sign.entropy, ctx.key, &replacement, output).map_err(|_| Retry)?.len(), sha256(payload))
    };
    cutover::verify_replacement(ctx.p256, &output[..len], target, &source.book, ctx.key, &expected, bucket)
        .map_err(|_| Authentication)?;
    Ok(len)
}

// Return the admitted envelope before opening or resealing it. The storage
// and proof checks do not need to hold their temporary values under AES,
// and the reseal's frame is not live under them.
#[inline(never)]
#[expect(clippy::too_many_arguments, reason = "explicit split framebuffer slices")]
fn admit_frozen<'a, F, N: Native, P: P256Port, R: TryCryptoRng>(
    card: &mut Card<'_, N>,
    ctx: &StageCtx<'_, '_, P, R>,
    source: &Source,
    predecessor: Option<&Hash>,
    envelope_bytes: &'a [u8],
    witness_bytes: Option<&[u8]>,
    proof_scratch: &mut [u8; MERKLE_PROOF_SCRATCH],
    prior_scratch: &mut [u8],
    prior_loaded: &mut Option<usize>,
    roster_sector: &mut Sector,
) -> Result<client::Admitted<'a>, Failure> {
    use Failure::{Authentication, Retry};
    let parent = ctx.removal.parent;
    let record = decode_source(ctx.p256, envelope_bytes, &parent.collection, source, predecessor)?;
    let mut io_failed = false;
    if record.migration_parent().map_err(|_| Authentication)?.is_some() {
        let info = ctx.prior.ok_or(Authentication)?;
        let prior_bytes: &[u8] = if info.in_ram {
            &ctx.prior_buf[..info.succ_len]
        } else {
            let loaded = match *prior_loaded {
                Some(len) => len,
                None => {
                    let len = prior::read_cached_prior(card.native, card.state, prior_scratch)
                        .filter(|&len| len == info.succ_len)
                        .ok_or(Retry)?;
                    *prior_loaded = Some(len);
                    len
                }
            };
            &prior_scratch[..loaded]
        };
        let prior_succ = SignedSuccessor::decode(ctx.p256, prior_bytes)
            .map_err(|_| Authentication)?;
        if prior_succ.head().ok() != Some(info.rot_head) {
            return Err(Authentication);
        }
        let adopted = |at: u64| {
            if at == info.version - 1 {
                Some(info.prev_head)
            } else if at == info.version {
                Some(info.rot_head)
            } else {
                None
            }
        };
        let proof = match info.kind {
            PriorKind::Merkle(_) => {
                let witness = witness_bytes.ok_or(Authentication)?;
                let total = 2 + witness.len();
                let proof_buf = proof_scratch.get_mut(..total).ok_or(Authentication)?;
                proof_buf[0] = 0x82;
                proof_buf[1] = 0x01;
                proof_buf[2..total].copy_from_slice(witness);
                record.verify_merkle_migration(&parent, &prior_succ, adopted, proof_buf)
                    .map_err(|_| Authentication)?
            }
            PriorKind::Inline { .. } => {
                record.verify_migration(&parent, &prior_succ, adopted)
                    .map_err(|_| Authentication)?
            }
        };
        record.admit_migration(&proof).map_err(|_| Authentication)
    } else {
        record.admit(&parent, |writer| {
            if writer.version < ctx.epoch_start {
                return Err(client::Error::Refused);
            }
            let held = row_sector::<F, N>(card, ctx.stored, roster_sector, writer.version).map_err(|_| {
                io_failed = true;
                client::Error::Refused
            })?;
            if held != Some(writer.head) {
                return Err(client::Error::Refused);
            }
            Ok(verified::Checkpoint { version: writer.version, head: writer.head, ..parent })
        }).map_err(|_| if io_failed { Retry } else { Authentication })
    }
}

struct BatchCursor<'a> {
    rest: &'a [u8],
    left: usize,
}

impl<'a> BatchCursor<'a> {
    fn new(reply: &'a [u8], count: usize) -> Result<Self, Failure> {
        use Failure::Authentication;
        let (outer, rest) = cbor_head(reply).ok_or(Authentication)?;
        if outer != (4, 2) {
            return Err(Authentication);
        }
        let (rows, rest) = cbor_head(rest).ok_or(Authentication)?;
        if rows != (4, count as u64) {
            return Err(Authentication);
        }
        Ok(Self { rest, left: count })
    }

    fn next(&mut self) -> Result<Option<(Source, &'a [u8], Option<&'a [u8]>)>, Failure> {
        use Failure::Authentication;
        if self.left == 0 {
            return Ok(None);
        }
        self.left -= 1;
        let (pair, rest) = cbor_head(self.rest).ok_or(Authentication)?;
        if pair != (4, 2) {
            return Err(Authentication);
        }
        let (envelope_bytes, rest) = cbor_item(rest, 0).ok_or(Authentication)?;
        let (witness_bytes, rest) = cbor_item(rest, 0).ok_or(Authentication)?;
        self.rest = rest;
        let witness = if witness_bytes == [0xf6] { None } else { Some(witness_bytes) };
        let header = HubWire.envelope(envelope_bytes).ok_or(Authentication)?;
        let source = Source {
            book: header.book,
            revision: header.revision.get(),
            digest: sha256(envelope_bytes),
        };
        Ok(Some((source, envelope_bytes, witness)))
    }
}

fn cbor_head(input: &[u8]) -> Option<((u8, u64), &[u8])> {
    let (&first, rest) = input.split_first()?;
    let major = first >> 5;
    let info = first & 0x1f;
    let (val, rest) = match info {
        0..=23 => (u64::from(info), rest),
        24 => {
            let (&b, r) = rest.split_first()?;
            (u64::from(b), r)
        }
        25 => {
            let (b, r) = rest.split_first_chunk::<2>()?;
            (u64::from(u16::from_be_bytes(*b)), r)
        }
        26 => {
            let (b, r) = rest.split_first_chunk::<4>()?;
            (u64::from(u32::from_be_bytes(*b)), r)
        }
        27 => {
            let (b, r) = rest.split_first_chunk::<8>()?;
            (u64::from_be_bytes(*b), r)
        }
        _ => return None,
    };
    Some(((major, val), rest))
}

pub(super) fn cbor_item(input: &[u8], depth: u8) -> Option<(&[u8], &[u8])> {
    if depth > 6 {
        return None;
    }
    let ((major, val), mut rest) = cbor_head(input)?;
    match major {
        0 | 1 | 7 => {}
        2 | 3 => {
            let len = usize::try_from(val).ok()?;
            rest = rest.get(len..)?;
        }
        4 => {
            for _ in 0..val {
                let (_, next) = cbor_item(rest, depth + 1)?;
                rest = next;
            }
        }
        5 => {
            for _ in 0..val {
                let (_, next) = cbor_item(rest, depth + 1)?;
                let (_, next) = cbor_item(next, depth + 1)?;
                rest = next;
            }
        }
        6 => {
            let (_, next) = cbor_item(rest, depth + 1)?;
            rest = next;
        }
        _ => return None,
    }
    let consumed = input.len() - rest.len();
    Some((&input[..consumed], rest))
}
