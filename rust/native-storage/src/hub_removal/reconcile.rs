// SPDX-License-Identifier: MIT

//! Read-only mutation-status reconciliation and legacy inline fence recovery.
use super::*;
use crate::hub_records::RecordFile;
use crate::hub_wire::Sha256;
use newt_core::hub_cutover as journal;
use newt_core::hub_slots::{Saved, Sector};
use newt_hub_protocol::{
    Encoder,
    client::{self, Challenge, Operation, Service, cutover, merkle, pairing},
    crypto::sha256,
    ecdsa,
    roster::{P256, VerifiedRoster},
};

const BEGIN_LEGACY: &str = "/v1/cutover/begin";
const PAIRING_PENDING: &str = "/v1/pairing/pending";
const MUTATION_STATUS: &str = "/v1/mutation/status";
/// Maximum round-trip window (ms) for `/v1/challenge` + signed POST to treat a
/// 403 refusal as fresh. Hub `CHALLENGE_TTL` is 60 s, leaving a 15 s margin.
pub(super) const CHALLENGE_WINDOW_MS: u32 = 45_000;

pub(super) const PROBE_START: u8 = 0;
pub(super) const PROBE_ROSTER_UNCHANGED: u8 = 1;
pub(super) const PROBE_FENCE_REFUSED_ONCE: u8 = 2;
pub(super) const PROBE_UNFENCED: u8 = 3;
pub(super) const PROBE_LEGACY2_PENDING: u8 = 4;
pub(super) const PROBE_LEGACY3_PENDING: u8 = 5;

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum FenceProbe {
    /// Positive `200 OK` from read-only `/v1/pairing/pending` proves `fenced == false`.
    Unfenced,
    /// One qualifying fresh-challenge kept HTTP 403 refusal on an open connection.
    KeptRefused,
    /// One qualifying fresh-challenge closing HTTP 403 (`Connection: close`).
    ClosingRefused,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum HubFence {
    /// Positive `200 OK` from read-only `/v1/pairing/pending` proves `fenced == false`.
    Unfenced,
    /// Two qualifying fresh-challenge kept 403 refusals on an open connection.
    Refused,
    /// A closing HTTP 403 (`Connection: close`, `kept_refusal == false`) closed
    /// the current TLS pass; any follow-up POST requires a fresh TLS pass.
    ClosingRefused,
}

/// Query `/v1/mutation/status` (read-only, never creates a fence or mutates Hub state)
/// for a deterministic request digest. Returns `Ok(Some(id))` on `Committed(id)`,
/// `Ok(None)` on `Pending`, and `Err(Retry)` on transport/protocol error.
#[inline(never)]
fn query_mutation_status<L: Link, P: P256Port, R: TryCryptoRng>(
    link: &mut L,
    sign: &mut Signer<'_, P, R>,
    service: &Service<'_>,
    operation: Operation,
    request_digest: &Hash,
    bucket: &mut [u8; BUCKET],
    body: &mut [u8],
    reply: &mut [u8],
) -> Result<Option<Hash>, Failure> {
    use Failure::Retry;
    let chal_len = link.post(CHALLENGE, &service.ask(), bucket).map_err(|_| Retry)?;
    let chal_bytes = bucket.get(..chal_len).ok_or(Retry)?;
    Challenge::decode(chal_bytes).map_err(|_| Retry)?;
    let challenge: Hash = chal_bytes.get(3..35).and_then(|s| s.try_into().ok()).ok_or(Retry)?;

    let mut inner_buf = [0u8; 48];
    let mut inner = Encoder::new(&mut inner_buf);
    inner.array(2).map_err(|_| Retry)?;
    inner.uint(operation as u64).map_err(|_| Retry)?;
    inner.bytes(request_digest).map_err(|_| Retry)?;
    let inner_bytes = inner.finish();
    let inner_digest = sha256(inner_bytes);

    let proof = {
        let preimage = client::service_proof(
            service, Operation::MutationStatus, &challenge, &inner_digest, bucket,
        ).map_err(|_| Retry)?;
        sha256(preimage)
    };
    let sig = ecdsa::sign::<P>(&sign.credentials.secrets.service, &proof, sign.entropy)
        .map_err(|_| Retry)?;

    let req_len = {
        let mut out = Encoder::new(body);
        out.array(4).map_err(|_| Retry)?;
        out.bytes(service.grant).map_err(|_| Retry)?;
        out.bytes(&challenge).map_err(|_| Retry)?;
        out.raw(inner_bytes).map_err(|_| Retry)?;
        out.bytes(&sig).map_err(|_| Retry)?;
        out.finish().len()
    };
    let reply_len = link.post(MUTATION_STATUS, &body[..req_len], reply).map_err(|_| Retry)?;
    match service.outcome(reply.get(..reply_len).ok_or(Retry)?, operation, request_digest)
        .map_err(|_| Retry)?
    {
        client::Outcome::Committed(id) => Ok(Some(id)),
        client::Outcome::Pending => Ok(None),
        _ => Err(Retry),
    }
}

/// Check whether `/v1/cutover/abort` for `(intent, fence)` already committed on
/// the Hub (using deterministic RFC 6979 ECDSA so the request digest matches).
#[inline(never)]
pub(super) fn abort_committed<L: Link, P: P256Port, R: TryCryptoRng>(
    link: &mut L,
    sign: &mut Signer<'_, P, R>,
    service: &Service<'_>,
    removal: &Removal,
    fence: &Hash,
    bucket: &mut [u8; BUCKET],
    body: &mut [u8],
    reply: &mut [u8],
) -> Result<bool, Failure> {
    use Failure::Retry;
    let digest = cutover::abort_digest(&removal.intent, fence).map_err(|_| Retry)?;
    let sig = ecdsa::sign::<P>(&sign.credentials.secrets.signing, &digest, sign.entropy)
        .map_err(|_| Retry)?;
    let abort_digest = *cutover::abort(&removal.intent, fence, &sig, reply)
        .map_err(|_| Retry)?
        .digest();
    match query_mutation_status(
        link, sign, service, Operation::CutoverAbort, &abort_digest, bucket, body, reply,
    )? {
        Some(committed) if committed == *fence => Ok(true),
        Some(_) => Err(Retry),
        None => Ok(false),
    }
}

/// Check read-only whether a 2-arg legacy `/v1/cutover/begin` already committed
/// for this exact intent (within the Hub's 24-hour receipt window).
#[inline(never)]
fn legacy_begin_2_committed<L: Link, P: P256Port, R: TryCryptoRng>(
    link: &mut L,
    sign: &mut Signer<'_, P, R>,
    service: &Service<'_>,
    removal: &Removal,
    intent_bytes: &mut [u8],
    bucket: &mut [u8; BUCKET],
    body: &mut [u8],
    reply: &mut [u8],
) -> Result<bool, Failure> {
    use Failure::{Refused, Retry};
    let intent = cutover::intent(&removal.parent, &removal.core, intent_bytes).map_err(|_| Refused)?;
    if sha256(intent) != removal.intent {
        return Err(Refused);
    }
    let sig = ecdsa::sign::<P>(&sign.credentials.secrets.signing, &removal.intent, sign.entropy)
        .map_err(|_| Retry)?;
    let unbounded = *cutover::begin(intent, &sig, reply).map_err(|_| Refused)?.digest();
    Ok(query_mutation_status(
        link, sign, service, Operation::CutoverBegin, &unbounded, bucket, body, reply,
    )? == Some(removal.intent))
}

/// Check read-only whether PR 4's 3-arg bounded `/v1/cutover/begin` already
/// committed for this exact intent. No network call when `legacy_limit` is `None`.
#[inline(never)]
fn legacy_begin_3_committed<L: Link, P: P256Port, R: TryCryptoRng>(
    link: &mut L,
    sign: &mut Signer<'_, P, R>,
    service: &Service<'_>,
    removal: &Removal,
    intent_bytes: &mut [u8],
    bucket: &mut [u8; BUCKET],
    body: &mut [u8],
    reply: &mut [u8],
) -> Result<bool, Failure> {
    use Failure::{Refused, Retry};
    let Some(limit) = removal.legacy_limit else {
        return Ok(false);
    };
    let intent = cutover::intent(&removal.parent, &removal.core, intent_bytes).map_err(|_| Refused)?;
    if sha256(intent) != removal.intent {
        return Err(Refused);
    }
    let sig = ecdsa::sign::<P>(&sign.credentials.secrets.signing, &removal.intent, sign.entropy)
        .map_err(|_| Retry)?;
    let bounded = *cutover::begin_bounded(intent, &sig, limit, reply)
        .map_err(|_| Refused)?
        .digest();
    Ok(query_mutation_status(
        link, sign, service, Operation::CutoverBegin, &bounded, bucket, body, reply,
    )? == Some(removal.intent))
}

/// Check read-only whether `/v1/cutover/begin_merkle` already committed for this
/// exact intent (within the Hub's 24-hour receipt window). Never creates a fence
/// or retires a target.
#[inline(never)]
pub(super) fn merkle_begin_committed<L: Link, P: P256Port, R: TryCryptoRng>(
    link: &mut L,
    sign: &mut Signer<'_, P, R>,
    service: &Service<'_>,
    removal: &Removal,
    intent_bytes: &mut [u8],
    bucket: &mut [u8; BUCKET],
    body: &mut [u8],
    reply: &mut [u8],
) -> Result<bool, Failure> {
    use Failure::{Refused, Retry};
    let intent = cutover::intent(&removal.parent, &removal.core, intent_bytes).map_err(|_| Refused)?;
    if sha256(intent) != removal.intent {
        return Err(Refused);
    }
    let sig = ecdsa::sign::<P>(&sign.credentials.secrets.signing, &removal.intent, sign.entropy)
        .map_err(|_| Retry)?;
    let digest = *merkle::begin(intent, &sig, reply).map_err(|_| Refused)?.digest();
    Ok(query_mutation_status(
        link, sign, service, Operation::CutoverBeginMerkle, &digest, bucket, body, reply,
    )? == Some(removal.intent))
}

/// Perform one read-only `/v1/pairing/pending` probe on a fresh challenge.
/// Only a valid `200 OK` decoded by `pairing::pending` returns `FenceProbe::Unfenced`.
#[inline(never)]
pub(super) fn probe_fence_once<L: Link, P: P256Port, R: TryCryptoRng>(
    link: &mut L,
    sign: &mut Signer<'_, P, R>,
    bucket: &mut [u8; BUCKET],
    body: &mut [u8],
    reply: &mut [u8],
) -> Result<FenceProbe, Failure> {
    let mut req = pairing::PairingRequest::Pending.body(body).map_err(|_| Failure::Retry)?;
    let before = link.remaining_ms();
    let posted = sign
        .post_body(link, PAIRING_PENDING, &mut req, bucket, reply)
        .map_err(|_| Failure::Retry)?;
    match posted {
        Ok(len) => {
            pairing::pending(reply.get(..len).ok_or(Failure::Retry)?).map_err(|_| Failure::Retry)?;
            Ok(FenceProbe::Unfenced)
        }
        Err(failure) => {
            if before.saturating_sub(link.remaining_ms()) >= CHALLENGE_WINDOW_MS {
                return Err(Failure::Retry);
            }
            if L::kept_refusal(&failure) {
                Ok(FenceProbe::KeptRefused)
            } else if L::status(&failure) == Some(REFUSED) {
                Ok(FenceProbe::ClosingRefused)
            } else {
                Err(Failure::Retry)
            }
        }
    }
}

/// Query read-only `/v1/pairing/pending` to obtain positive evidence of whether
/// the Hub collection is unfenced (`fenced == false`), independent of the 24-hour
/// receipt TTL and applicable to empty (`count == 0`) as well as nonempty inventories.
/// Only a valid `200 OK` decoded by `pairing::pending` returns `HubFence::Unfenced`;
/// superseded-challenge 403s can NEVER return `Unfenced` or clear an active fence.
#[inline(never)]
pub(super) fn hub_fence_state<L: Link, P: P256Port, R: TryCryptoRng>(
    link: &mut L,
    sign: &mut Signer<'_, P, R>,
    bucket: &mut [u8; BUCKET],
    body: &mut [u8],
    reply: &mut [u8],
) -> Result<HubFence, Failure> {
    let mut confirmed = false;
    loop {
        match probe_fence_once(link, sign, bucket, body, reply)? {
            FenceProbe::Unfenced => return Ok(HubFence::Unfenced),
            FenceProbe::ClosingRefused => return Ok(HubFence::ClosingRefused),
            FenceProbe::KeptRefused => {
                if confirmed {
                    return Ok(HubFence::Refused);
                }
                confirmed = true;
            }
        }
    }
}

/// Check read-only whether the Hub's roster has cryptographically advanced past
/// `parent.head` by decoding and verifying the first child successor against
/// `verified_parent` via `VerifiedRoster::advance_signed`. Rejects empty suffixes,
/// malformed first items, unverified signatures, and replays of the current head;
/// once the first child is verified, the caller exits immediately without reusing
/// `verified_parent` (trailing items beyond the verified first child are not needed).
#[inline(never)]
pub(super) fn roster_moved<L: Link, P: P256Port, R: TryCryptoRng>(
    link: &mut L,
    sign: &mut Signer<'_, P, R>,
    p256: P256,
    verified_parent: &mut Option<VerifiedRoster>,
    parent: &verified::Checkpoint,
    bucket: &mut [u8; BUCKET],
    body: &mut [u8],
    reply: &mut [u8],
) -> Result<bool, Failure> {
    use Failure::Retry;
    let mut page = post_roster_page(link, sign, p256, Some(&parent.head), bucket, body, reply)
        .map_err(|_| Retry)?
        .map_err(|_| Retry)?;
    if page.genesis.is_some() {
        return Err(Retry);
    }
    let Some(first) = page.next() else {
        return Ok(false);
    };
    let successor = first.map_err(|_| Retry)?;
    let roster = verified_parent.as_mut().ok_or(Retry)?;
    roster.advance_signed(&successor).map_err(|_| Retry)?;
    Ok(true)
}

/// Durably record an authenticated 32-byte fence ID into `.nhc` (either the
/// pre-begin `/v1/challenge` nonce before posting `/v1/cutover/begin_merkle`,
/// or a fence returned before a v3 frontier can start) so a lost reply or
/// crash before the first frontier save can always abort that exact fence.
#[inline(never)]
pub(super) fn persist_abort_fence<N: Native>(
    card: &mut Card<'_, N>,
    journal_state: &mut Journal,
    key: &Hash,
    fence: &Hash,
    sector: &mut Sector,
) -> Result<(), Failure> {
    use Failure::Retry;
    if journal_state.is_frontier()
        || (journal_state.progress_len() != 0 && journal_state.progress_len() != 32)
    {
        return Ok(());
    }
    if (card.lost)() {
        return Err(Retry);
    }
    let tag = progress_tag(key, fence).ok_or(Retry)?;
    let mut file = RecordFile::cutover(card.native, card.facts, card.state).ok_or(Retry)?;
    match journal::save_progress::<_, Sha256>(&mut file, journal_state, fence, &tag, sector) {
        Saved::Saved(updated) if !(card.lost)() => {
            *journal_state = updated;
            Ok(())
        }
        _ => Err(Retry),
    }
}

/// Recover a live legacy inline fence ID after explicit user confirmation on a
/// zero-progress resumed journal (`!is_frontier && progress_len == 0`).
/// Checks read-only `/v1/roster/read` first (always 200 OK, never closes pass),
/// then probes `/v1/pairing/pending` so an unfenced Hub or moved roster exits
/// with zero mutating begins. On a closing HTTP 403 (`HubFence::ClosingRefused`),
#[inline(never)]
pub(super) fn step_unfenced_receipts<L: Link, P: P256Port, R: TryCryptoRng>(
    link: &mut L,
    sign: &mut Signer<'_, P, R>,
    service: &Service<'_>,
    removal: &Removal,
    room: &mut Network<'_>,
    entry_step: u8,
    step: &mut u8,
    cursor: &mut Option<PassCursor>,
) -> Result<Stage, Failure> {
    use Failure::Retry;
    if *step < PROBE_LEGACY2_PENDING {
        match legacy_begin_2_committed(
            link, sign, service, removal,
            room.turn.envelope, room.turn.bucket, room.body, room.reply,
        ) {
            Ok(true) => {
                *cursor = None;
                return Ok(Stage::AlreadyAborted);
            }
            Ok(false) => *step = PROBE_LEGACY2_PENDING,
            Err(Retry) if *step > entry_step => {
                *cursor = Some(PassCursor::probe(removal.intent, *step));
                return Ok(Stage::Continue { staged: 0, total: 0 });
            }
            Err(err) => {
                *cursor = None;
                return Err(err);
            }
        }
    }
    if *step < PROBE_LEGACY3_PENDING {
        match legacy_begin_3_committed(
            link, sign, service, removal,
            room.turn.envelope, room.turn.bucket, room.body, room.reply,
        ) {
            Ok(true) => {
                *cursor = None;
                return Ok(Stage::AlreadyAborted);
            }
            Ok(false) => *step = PROBE_LEGACY3_PENDING,
            Err(Retry) if *step > entry_step => {
                *cursor = Some(PassCursor::probe(removal.intent, *step));
                return Ok(Stage::Continue { staged: 0, total: 0 });
            }
            Err(err) => {
                *cursor = None;
                return Err(err);
            }
        }
    }
    match merkle_begin_committed(
        link, sign, service, removal,
        room.turn.envelope, room.turn.bucket, room.body, room.reply,
    ) {
        Ok(true) => {
            *cursor = None;
            Ok(Stage::AlreadyAborted)
        }
        Ok(false) => {
            *cursor = None;
            Ok(Stage::RestartRequired)
        }
        Err(Retry) if *step > entry_step => {
            *cursor = Some(PassCursor::probe(removal.intent, *step));
            Ok(Stage::Continue { staged: 0, total: 0 })
        }
        Err(err) => {
            *cursor = None;
            Err(err)
        }
    }
}

/// Branch C read-only reconciliation for a zero-progress resumed journal.
/// Never issues any mutating begin request; carries completed read-only steps
/// across passes via `PassCursor::probe` so slow links reach `LegacyFenceCheck`
/// (consent screen), `AlreadyAborted`, `RestartRequired`, or `RosterChanged`.
#[inline(never)]
pub(super) fn reconcile_zero_progress<L: Link, P: P256Port, R: TryCryptoRng>(
    link: &mut L,
    sign: &mut Signer<'_, P, R>,
    p256: P256,
    service: &Service<'_>,
    removal: &Removal,
    room: &mut Network<'_>,
    cursor: &mut Option<PassCursor>,
) -> Result<Stage, Failure> {
    use Failure::Retry;
    let entry_step = cursor
        .as_ref()
        .filter(|c| c.matches_probe(&removal.intent))
        .map_or(PROBE_START, |c| c.probe_step);
    let mut step = entry_step;
    if step < PROBE_ROSTER_UNCHANGED {
        if roster_moved(
            link, sign, p256, room.verified, &removal.parent,
            room.turn.bucket, room.body, room.reply,
        )? {
            *cursor = None;
            return Ok(Stage::RosterChanged);
        }
        step = PROBE_ROSTER_UNCHANGED;
    }
    while step < PROBE_UNFENCED {
        match probe_fence_once(link, sign, room.turn.bucket, room.body, room.reply) {
            Ok(FenceProbe::Unfenced) => {
                step = PROBE_UNFENCED;
            }
            Ok(FenceProbe::KeptRefused) => {
                if step == PROBE_FENCE_REFUSED_ONCE {
                    *cursor = None;
                    return Ok(Stage::LegacyFenceCheck);
                }
                step = PROBE_FENCE_REFUSED_ONCE;
            }
            Ok(FenceProbe::ClosingRefused) => {
                if step == PROBE_FENCE_REFUSED_ONCE {
                    *cursor = None;
                    return Ok(Stage::LegacyFenceCheck);
                }
                *cursor = Some(PassCursor::probe(removal.intent, PROBE_FENCE_REFUSED_ONCE));
                return Ok(Stage::ProbeFence);
            }
            Err(Retry) if step > entry_step => {
                *cursor = Some(PassCursor::probe(removal.intent, step));
                return Ok(Stage::Continue { staged: 0, total: 0 });
            }
            Err(err) => {
                *cursor = None;
                return Err(err);
            }
        }
    }
    step_unfenced_receipts(link, sign, service, removal, room, entry_step, &mut step, cursor)
}

/// After explicit user confirmation on a zero-progress resumed journal,
/// re-probe read-only `/v1/roster/read` and `/v1/pairing/pending` before
/// calling `/v1/cutover/begin` to retrieve and persist a live legacy fence ID
/// for immediate abort. Carries completed read-only checks across passes via
/// `cursor`, and returns `Stage::LegacyBeginReady` when a closing 403 or low
/// pass budget requires a fresh TLS pass for `begin_legacy_recovery`.
#[inline(never)]
pub(in crate::hub_one_book::removal) fn recover_legacy_fence<L: Link, N: Native, P: P256Port, R: TryCryptoRng>(
    link: &mut L,
    card: &mut Card<'_, N>,
    credentials: &DeviceCredentials,
    removal: &Removal,
    key: &Hash,
    room: &mut Network<'_>,
    entropy: &mut NetworkEntropy<R>,
    journal: &mut Journal,
    cursor: &mut Option<PassCursor>,
) -> Result<Stage, Failure> {
    use Failure::Retry;
    if journal.is_frontier() || journal.progress_len() != 0 {
        return Err(Retry);
    }
    let p256 = P256::of::<P>();
    let parent = &removal.parent;
    let service = Service {
        origin: credentials.origin.as_str(),
        grant: &credentials.grant,
        collection: &parent.collection,
    };
    let mut sign = Signer::<P, R> { credentials, entropy, signer: core::marker::PhantomData };
    let entry_step = cursor
        .as_ref()
        .filter(|c| c.matches_probe(&removal.intent))
        .map_or(PROBE_START, |c| c.probe_step);
    let mut step = entry_step;
    if step < PROBE_ROSTER_UNCHANGED {
        if roster_moved(
            link, &mut sign, p256, room.verified, parent,
            room.turn.bucket, room.body, room.reply,
        )? {
            *cursor = None;
            return Ok(Stage::RosterChanged);
        }
        step = PROBE_ROSTER_UNCHANGED;
    }
    while step < PROBE_UNFENCED {
        match probe_fence_once(link, &mut sign, room.turn.bucket, room.body, room.reply) {
            Ok(FenceProbe::Unfenced) => {
                step = PROBE_UNFENCED;
            }
            Ok(FenceProbe::ClosingRefused) => {
                *cursor = None;
                return Ok(Stage::LegacyBeginReady);
            }
            Ok(FenceProbe::KeptRefused) => {
                if step == PROBE_FENCE_REFUSED_ONCE {
                    *cursor = None;
                    if link.remaining_ms() < 40_000 {
                        return Ok(Stage::LegacyBeginReady);
                    }
                    return post_legacy_begin(link, card, &mut sign, &service, removal, key, room, journal);
                }
                step = PROBE_FENCE_REFUSED_ONCE;
            }
            Err(Retry) if step > entry_step => {
                *cursor = Some(PassCursor::probe(removal.intent, step));
                return Ok(Stage::Continue { staged: 0, total: 0 });
            }
            Err(err) => {
                *cursor = None;
                return Err(err);
            }
        }
    }
    step_unfenced_receipts(link, &mut sign, &service, removal, room, entry_step, &mut step, cursor)
}

#[inline(never)]
pub(in crate::hub_one_book::removal) fn begin_legacy_recovery<L: Link, N: Native, P: P256Port, R: TryCryptoRng>(
    link: &mut L,
    card: &mut Card<'_, N>,
    credentials: &DeviceCredentials,
    removal: &Removal,
    key: &Hash,
    room: &mut Network<'_>,
    entropy: &mut NetworkEntropy<R>,
    journal: &mut Journal,
) -> Result<Stage, Failure> {
    if journal.is_frontier() || journal.progress_len() != 0 {
        return Err(Failure::Retry);
    }
    let service = Service {
        origin: credentials.origin.as_str(),
        grant: &credentials.grant,
        collection: &removal.parent.collection,
    };
    let mut sign = Signer::<P, R> { credentials, entropy, signer: core::marker::PhantomData };
    post_legacy_begin(link, card, &mut sign, &service, removal, key, room, journal)
}

#[inline(never)]
fn post_legacy_begin<L: Link, N: Native, P: P256Port, R: TryCryptoRng>(
    link: &mut L,
    card: &mut Card<'_, N>,
    sign: &mut Signer<'_, P, R>,
    service: &Service<'_>,
    removal: &Removal,
    key: &Hash,
    room: &mut Network<'_>,
    journal: &mut Journal,
) -> Result<Stage, Failure> {
    use Failure::{Refused, Retry};
    let intent = cutover::intent(&removal.parent, &removal.core, room.turn.envelope).map_err(|_| Refused)?;
    if sha256(intent) != removal.intent {
        return Err(Refused);
    }
    let signature = ecdsa::sign::<P>(&sign.credentials.secrets.signing, &removal.intent, sign.entropy)
        .map_err(|_| Retry)?;
    let mut body = cutover::begin(intent, &signature, room.body).map_err(|_| Refused)?;
    let len = sign
        .post_body(link, BEGIN_LEGACY, &mut body, room.turn.bucket, room.reply)
        .map_err(|_| Retry)?
        .map_err(|_| Retry)?;
    let inv = cutover::began(service, body.digest(), intent, room.reply.get(..len).ok_or(Retry)?)
        .map_err(|_| Retry)?;
    let fence = inv.fence().ok_or(Retry)?;
    persist_abort_fence(card, journal, key, &fence, room.turn.book.sector)?;
    Ok(Stage::Abort(fence))
}

#[inline(never)]
pub(in crate::hub_one_book::removal) fn probe_unfenced<L: Link, P: P256Port, R: TryCryptoRng>(
    link: &mut L,
    credentials: &DeviceCredentials,
    room: &mut Network<'_>,
    entropy: &mut NetworkEntropy<R>,
) -> Result<Stage, Failure> {
    let mut sign = Signer::<P, R> { credentials, entropy, signer: core::marker::PhantomData };
    match probe_fence_once(link, &mut sign, room.turn.bucket, room.body, room.reply) {
        Ok(FenceProbe::Unfenced) => Ok(Stage::AlreadyAborted),
        Ok(FenceProbe::KeptRefused) => {
            match probe_fence_once(link, &mut sign, room.turn.bucket, room.body, room.reply) {
                Ok(FenceProbe::Unfenced) => Ok(Stage::AlreadyAborted),
                Err(Failure::Retry) => Ok(Stage::ProbeFence),
                _ => Err(Failure::Retry),
            }
        }
        _ => Err(Failure::Retry),
    }
}
