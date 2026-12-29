// SPDX-License-Identifier: MIT

//! One book's Hub pass, on one kept connection: the roster first, then the
//! book's record, one `Desk::turn` at a time. Each request is signed for a
//! fresh challenge. Generic over the connection, the card and the P-256 port,
//! so the host runs the same steps over fakes.
use crate::{Directory, Native};
use crate::hub_loan::Network;
use crate::hub_records::{CardRecords, RecordFile};
use crate::hub_wire::{HubWire, VerifyRemoval};
use crate::reading_state::StateFacts;
use newt_core::hub_book_state;
use newt_core::hub_desk::{BUCKET, Cipher, Desk, Records, Turn};
use newt_core::hub_pass::{Ended, Pass, Plan};
use newt_core::hub_roster_state::{self as roster, Change, Chain, Piece, Roster, Stored, Work};
use newt_core::hub_rules::{Book, Gate, Newest};
use newt_core::hub_scope::{self, Checkpoint, Successor, Trust, Trusted};
use newt_core::hub_slots::{Hash, Saved};
use newt_core::hub_wire::Wire;
use newt_hub_protocol::client::{self, Binding, Body, Challenge, MigrationProof, Position, Read, Request, Service};
use newt_hub_protocol::crypto::{NetworkEntropy, TryCryptoRng};
use newt_hub_protocol::device::{credentials::DeviceCredentials, pairing::{EnrollmentWrap, EpochKeys}};
use newt_hub_protocol::ecdsa::P256Port;
use newt_hub_protocol::record::book_id;
use newt_hub_protocol::roster::{self as verified, P256, VerifiedRoster};
use newt_hub_protocol::wire::Suite;
use zeroize::Zeroize;

#[path = "hub_removal.rs"]
pub mod removal;

pub use stats::maintain_directory;
#[path = "hub_stats_pass.rs"]
mod stats;

#[path = "hub_live.rs"]
mod live;
use live::{LiveReply, read_live};

pub const CHALLENGE: &str = "/v1/challenge";
pub const ROSTER_READ: &str = "/v1/roster/read";
pub const ROSTER_COMMIT: &str = "/v1/roster/commit";
pub const RECORD_READ: &str = "/v1/record/read";
pub const RECORD_CAS: &str = "/v1/record/cas";

/// Turns in one pass. `Desk` needs at most three: one `Again`, one `Send`,
/// and the turn that settles it. One more is a Hub that answers oddly.
const TURNS: usize = 4;

/// Saved versions the whole chain is checked against. It is verified in one
/// pass and saves nothing until it differs, so past this it fails closed.
/// Provisional until a bench X3 times a verify.
const WHOLE_CHAIN: u8 = 10;

/// The kept connection.
pub trait Link {
    type Failure;
    /// One request; the reply's length in `reply`.
    fn post(&mut self, path: &str, body: &[u8], reply: &mut [u8]) -> Result<usize, Self::Failure>;
    /// The HTTP status, when one was received.
    fn status(failure: &Self::Failure) -> Option<u16>;
    /// An empty, well-framed 403 on a kept connection.
    fn kept_refusal(_failure: &Self::Failure) -> bool { false }
    fn remaining_ms(&mut self) -> u32 { 0 }
    /// Whether at least one request byte was offered over an accepted TLS
    /// connection in this pass. False means nothing could have reached the Hub.
    fn contacted(&self) -> bool;
}

/// The Hub's one refusal, for any unknown, forbidden, expired or replayed
/// request: a roster head it does not hold among them.
pub const REFUSED: u16 = 403;

/// The card, as the boot that runs the pass holds it.
pub struct Card<'c, N: Native> {
    pub native: &'c mut N,
    /// The selected state's own facts: never a second copy.
    pub facts: &'c mut StateFacts,
    pub state: &'static str,
    /// The boot's card latch: a close lost anywhere in this boot.
    pub lost: fn() -> bool,
    #[cfg(feature = "hub-adoption-bench")]
    pub after_rotation_sector: &'c mut dyn FnMut(),
}

/// How a pass ended. Each save it made before is on the card.
#[derive(Debug, PartialEq)]
pub enum Outcome<F> {
    /// The book's last turn.
    Desk(Turn),
    Link(F),
    /// The challenge received a 403. It is ambiguous and says nothing about the grant.
    UnknownNewt,
    /// A reply this reader may not use. Nothing of it was saved.
    Refused,
    /// The roster requires new keys, or the book was dropped by rotation.
    Rotation,
    /// The Hub showed another history. The roster is frozen.
    Frozen,
    /// The chain does not reach the sealed checkpoint yet.
    NotYet,
    /// A P-256 or entropy call could not run. A later pass tries again.
    Unavailable,
    /// Durable state or rotation evidence could not be confirmed. A later pass retries.
    Unsaved,
    /// A roster save may or may not be on the card. The next pass reads it.
    Unconfirmed,
    /// A card close was lost: what the pass did is not confirmed.
    CardLost,
    /// No collection keys yet.
    Keyless,
    /// More turns than any settled pass needs.
    Turns,
}

/// Before connecting: the roster opens the gate, and the book's record is
/// one this reader may use. None: nothing connects.
#[inline(never)]
pub fn ready<N: Native>(card: &mut Card<'_, N>, collection: &Hash, digest: &Hash, room: &mut Network<'_>) -> Option<(Gate, Stored)> {
    let (gate, stored) = ready_roster(card, collection, room)?;
    let usable = {
        let mut file = RecordFile::book(card.native, card.facts, card.state, digest)?;
        let room = room.turn.book.lend();
        let read = hub_book_state::read(&mut file, &HubWire, &gate.owner(digest), room.prefix, room.sector);
        Book::open(&gate, digest, read).is_some()
    };
    (usable && !(card.lost)()).then_some((gate, stored))
}

fn ready_roster<N: Native>(card: &mut Card<'_, N>, collection: &Hash, room: &mut Network<'_>) -> Option<(Gate, Stored)> {
    if (card.lost)() {
        return None;
    }
    let read = {
        let mut file = RecordFile::roster(card.native, card.facts, card.state)?;
        roster::read(&mut file, &HubWire, collection, &mut room.roster)
    };
    let gate = Gate::open(Some(collection), &read)?;
    let (roster::Read::Roster(stored) | roster::Read::OtherCollection(stored)) = read else { return None };
    Some((gate, stored))
}

/// Summary of one pass for user feedback and closed-set timing logs.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PassReport {
    /// This pass offered an upload to the Hub via `Turn::Send`.
    pub sent: bool,
    /// At least one HTTP request was offered over an accepted TLS connection.
    pub contacted: bool,
    /// The Stats directory and the reading history finished on this pass.
    pub history: bool,
    /// Monotonic ms when the last Hub HTTP call completed.
    pub call_done_ms: Option<u32>,
    /// Monotonic ms when the last card record step completed.
    pub card_save_done_ms: Option<u32>,
}

/// Map a Hub pass outcome and its report to the short user-facing feedback
/// code carried back to the reading boot.
///
/// - `Synced` only when `Done(Ended::Current)` held with confirmed saves and
///   the reading history finished too, whether or not anything was sent. With
///   one of them unconfirmed, the result names it.
/// - An offer is not a result yet: the reading boot asks, or reports for it.
/// - `Unreachable` only when nothing could have reached the Hub (no Wi-Fi join
///   or TCP/TLS failure before any request).
/// - `SyncUnconfirmed` whenever the Hub was reached or a state-changing request
///   was sent and the outcome could not be confirmed (`Ended::Unconfirmed`,
///   mid-pass link/deadline/transport failure, `Turns`, etc.).
pub fn classify_outcome<F>(
    outcome: Option<&Outcome<F>>,
    &PassReport { sent, contacted, history, .. }: &PassReport,
) -> newt_core::update_mode_request::HubSyncResult {
    use newt_core::hub_rules::Verdict;
    use newt_core::update_mode_request::HubSyncResult as R;
    match outcome {
        None => R::Unreachable,
        Some(Outcome::Desk(Turn::Done(Ended::Current))) => {
            if history { R::Synced } else { R::HistoryUnconfirmed }
        }
        Some(Outcome::Desk(Turn::Done(Ended::Unsent))) => {
            if history { R::PlaceUnconfirmed } else { R::SyncUnconfirmed }
        }
        Some(Outcome::Desk(Turn::Done(Ended::Waiting))) => {
            if history { R::OfferWaiting } else { R::OfferHistoryUnconfirmed }
        }
        Some(Outcome::Desk(Turn::Done(Ended::WaitingOld))) => {
            if history { R::OldOfferWaiting } else { R::OldOfferHistoryUnconfirmed }
        }
        Some(Outcome::Desk(Turn::Done(Ended::Stopped(Verdict::Absent)))) => R::Absent,
        Some(Outcome::Desk(Turn::Done(Ended::Stopped(_)))) => R::Stopped,
        Some(Outcome::Desk(Turn::Done(Ended::Unconfirmed))) => R::SyncUnconfirmed,
        Some(Outcome::Desk(Turn::Done(Ended::Unsettled))) => R::Stopped,
        Some(
            Outcome::Desk(Turn::Unsaved(Saved::Unconfirmed))
            | Outcome::Unconfirmed
            | Outcome::CardLost,
        ) => R::SaveUnconfirmed,
        Some(Outcome::Link(_)) => {
            if contacted || sent { R::SyncUnconfirmed } else { R::Unreachable }
        }
        Some(Outcome::UnknownNewt) => {
            if sent { R::SyncUnconfirmed } else { R::UnknownNewt }
        }
        Some(Outcome::Turns) => R::SyncUnconfirmed,
        Some(Outcome::Unavailable) => {
            if contacted || sent { R::SyncUnconfirmed } else { R::CouldNotStart }
        }
        Some(Outcome::Refused | Outcome::Desk(Turn::Refused)) if sent => R::SyncUnconfirmed,
        Some(
            Outcome::Refused
            | Outcome::Rotation
            | Outcome::Frozen
            | Outcome::NotYet
            | Outcome::Unsaved
            | Outcome::Keyless
            | Outcome::Desk(_),
        ) => R::Stopped,
    }
}

/// The pass, after `ready`. `newest` is the record this boot read from the
/// card before the radio started.
#[inline(never)]
pub fn run<L: Link, N: Native + Directory, P: P256Port, R: TryCryptoRng>(
    link: &mut L,
    card: &mut Card<'_, N>,
    credentials: &DeviceCredentials,
    digest: &Hash,
    newest: Option<Newest>,
    mut ready: (Gate, Stored),
    room: &mut Network<'_>,
    entropy: &mut NetworkEntropy<R>,
) -> Outcome<L::Failure> {
    let mut report = PassReport::default();
    run_reported::<L, N, P, R>(
        link,
        card,
        credentials,
        digest,
        newest,
        &mut ready,
        room,
        entropy,
        &mut || 0,
        &mut report,
        &mut None,
    )
}

/// Fetched rotation wrap staged in `room.roster.part[..wrap_len]` alongside the
/// verified roster in `room.verified`, ready for [`open_epoch`] once TLS has
/// closed and `room.reply` is free as ML-KEM scratch.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PendingEpoch {
    wrap_len: usize,
    suite: Suite,
    min_suite: Suite,
}

impl PendingEpoch {
    pub fn suite(&self) -> Suite {
        self.suite
    }

    pub fn min_suite(&self) -> Suite {
        self.min_suite
    }
}

struct WipeSlice<'a>(&'a mut [u8]);
impl Drop for WipeSlice<'_> {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

/// Same pass as `run`, recording whether an upload was sent and monotonic
/// completion timestamps for closed-set latency logs.
#[inline(never)]
pub fn run_reported<L: Link, N: Native + Directory, P: P256Port, R: TryCryptoRng>(
    link: &mut L,
    card: &mut Card<'_, N>,
    credentials: &DeviceCredentials,
    digest: &Hash,
    newest: Option<Newest>,
    ready: &mut (Gate, Stored),
    room: &mut Network<'_>,
    entropy: &mut NetworkEntropy<R>,
    clock: &mut dyn FnMut() -> u32,
    report: &mut PassReport,
    epoch: &mut Option<EpochKeys>,
) -> Outcome<L::Failure> {
    run_reported_with_suite::<L, N, P, R>(
        link, card, credentials, Suite::V1, digest, newest, ready, room, entropy, clock, report, epoch,
    )
}

/// Suite-aware pass enforcing `min_suite` (host / non-TLS-constrained callers).
#[inline(never)]
pub fn run_reported_with_suite<L: Link, N: Native + Directory, P: P256Port, R: TryCryptoRng>(
    link: &mut L,
    card: &mut Card<'_, N>,
    credentials: &DeviceCredentials,
    min_suite: Suite,
    digest: &Hash,
    newest: Option<Newest>,
    ready: &mut (Gate, Stored),
    room: &mut Network<'_>,
    entropy: &mut NetworkEntropy<R>,
    clock: &mut dyn FnMut() -> u32,
    report: &mut PassReport,
    epoch: &mut Option<EpochKeys>,
) -> Outcome<L::Failure> {
    let mut pending = None;
    let outcome = run_reported_deferred::<L, N, P, R>(
        link, card, credentials, min_suite, digest, newest, ready, room, entropy, clock, report, &mut pending,
    );
    if let Some(pending) = pending {
        match open_epoch(credentials, min_suite, pending, room) {
            Ok(keys) => {
                *epoch = Some(keys);
                return Outcome::Rotation;
            }
            Err(()) => return Outcome::Refused,
        }
    }
    outcome
}

/// Firmware pass: defers `EpochKeys::verify_with_scratch` so ML-KEM scratch
/// (`room.reply`) is borrowed strictly AFTER `http.hub_pass` closes TLS.
#[inline(never)]
pub fn run_reported_deferred<L: Link, N: Native + Directory, P: P256Port, R: TryCryptoRng>(
    link: &mut L,
    card: &mut Card<'_, N>,
    credentials: &DeviceCredentials,
    min_suite: Suite,
    digest: &Hash,
    newest: Option<Newest>,
    (gate, stored): &mut (Gate, Stored),
    room: &mut Network<'_>,
    entropy: &mut NetworkEntropy<R>,
    clock: &mut dyn FnMut() -> u32,
    report: &mut PassReport,
    pending_epoch: &mut Option<PendingEpoch>,
) -> Outcome<L::Failure> {
    let outcome = (|| {
        let p256 = P256::of::<P>();
        let mut sign = Signer::<P, R> { credentials, entropy, signer: core::marker::PhantomData };
        let chain = match catch_up(link, card, &mut sign, p256, min_suite, stored, room) {
            Ok(chain) => chain,
            Err(Outcome::Rotation) => {
                return match prepare_epoch(link, card, &mut sign, p256, min_suite, stored, room) {
                    Ok(pending) => {
                        *pending_epoch = Some(pending);
                        Outcome::Rotation
                    }
                    Err(outcome) => outcome,
                };
            }
            Err(outcome) => return outcome,
        };
        report.call_done_ms = Some(clock());
        let trust = match trust(card, &credentials.checkpoint, &chain, stored, room) {
            Ok(trust) => trust,
            Err(outcome) => return outcome,
        };
        let Some(keys) = credentials.keys.as_ref() else { return Outcome::Keyless };
        let collection = *chain.collection();
        let book = book_id(&keys.id, &collection, digest);
        // One `Pass` for the whole pass: it remembers what it sent.
        let mut pass = Pass::new(&trust, book, credentials.device, newest);
        let head = verified::Checkpoint { collection, head: *chain.head(), version: chain.version().into(), epoch: chain.epoch() };
        let mut live = match read_live(link, card, stored, &mut sign, live::Absence::Prove, &head, &book, room) {
            Ok(live) => {
                report.call_done_ms = Some(clock());
                live
            }
            Err(outcome) => return outcome,
        };
        for _ in 0..TURNS {
            if (card.lost)() {
                return Outcome::CardLost;
            }
            let turn = take_turn(card, gate, digest, stored, &mut pass, live.as_ref(), &keys.content, &book, &head, &mut sign, room);
            report.card_save_done_ms = Some(clock());
            if (card.lost)() {
                return Outcome::CardLost;
            }
            match turn {
                Turn::Send { length, base } => {
                    let Network { turn, body, reply, .. } = &mut *room;
                    let Some(envelope) = turn.envelope.get(..length) else { return Outcome::Refused };
                    report.sent = true;
                    let request = Request::RecordCas { base: base.map(|base| base.get()), envelope };
                    // Whatever the Hub answers, the next turn reads the record again.
                    let cas = sign.post(link, RECORD_CAS, &request, turn.bucket, &mut body[..], &mut reply[..]);
                    report.call_done_ms = Some(clock());
                    match cas {
                        Ok(Ok(_)) => {}
                        Ok(Err(failure)) if L::status(&failure).is_some() => {}
                        Ok(Err(failure)) => return Outcome::Link(failure),
                        Err(outcome) => return outcome,
                    }
                }
                Turn::Again => {}
                Turn::Done(Ended::Current | Ended::Unsent | Ended::Waiting | Ended::WaitingOld) => {
                    // Its directory cannot authorize a position, so a failed
                    // Stats update leaves the place settled. The report says
                    // so, also for a card lost there, and the next Sync tries
                    // again.
                    report.history = stats::update(link, card, stored, &mut sign, &head, room, stats::Purpose::Sync).is_ok();
                    return Outcome::Desk(turn);
                }
                turn => return Outcome::Desk(turn),
            }
            live = match read_live(link, card, stored, &mut sign, live::Absence::Prove, &head, &book, room) {
                Ok(live) => {
                    report.call_done_ms = Some(clock());
                    live
                }
                Err(outcome) => return outcome,
            };
        }
        Outcome::Turns
    })();
    report.contacted = link.contacted();
    outcome
}

/// Open a deferred rotation wrap using `room.reply` (`24 KiB >= 17,951 B`) as
/// ML-KEM scratch strictly after TLS has closed. Zeroizes both `room.reply`
/// and the staged wrap slice on every exit path and refuses any classical wrap
/// when `min_suite >= Suite::V2`.
#[inline(never)]
pub fn open_epoch(
    credentials: &DeviceCredentials,
    min_suite: Suite,
    pending: PendingEpoch,
    room: &mut Network<'_>,
) -> Result<EpochKeys, ()> {
    let scratch = WipeSlice(&mut room.reply[..]);
    let wrap_slice = room.roster.part.get_mut(..pending.wrap_len).ok_or(())?;
    let wrap_wipe = WipeSlice(wrap_slice);
    let roster = room.verified.as_ref().ok_or(())?;
    if roster.suite() < min_suite || roster.min_suite() < min_suite {
        return Err(());
    }
    let verified_wrap = EnrollmentWrap::verify(roster, roster, &credentials.device, wrap_wipe.0).map_err(|_| ())?;
    if verified_wrap.suite().map_err(|_| ())? < min_suite {
        return Err(());
    }
    EpochKeys::verify_with_scratch(roster, credentials, wrap_wipe.0, scratch.0).map_err(|_| ())
}

/// Signs each request with the service key, for one challenge.
struct Signer<'s, P, R> {
    credentials: &'s DeviceCredentials,
    entropy: &'s mut NetworkEntropy<R>,
    signer: core::marker::PhantomData<P>,
}

impl<'s, P: P256Port, R: TryCryptoRng> Signer<'s, P, R> {
    fn service(&self) -> Service<'s> {
        let credentials = self.credentials;
        Service {
            origin: credentials.origin.as_str(),
            grant: &credentials.grant,
            collection: &credentials.checkpoint.collection,
        }
    }

    /// Ask for a challenge into `bucket`, sign `request` in `body` and send
    /// it. Inside Ok, what the link said of the request itself: the reply's
    /// length in `reply`, or its failure. A failed challenge is never the
    /// request's.
    #[inline(never)]
    fn post<L: Link>(
        &mut self,
        link: &mut L,
        path: &str,
        request: &Request<'_>,
        bucket: &mut [u8; BUCKET],
        body: &mut [u8],
        reply: &mut [u8],
    ) -> Result<Result<usize, L::Failure>, Outcome<L::Failure>> {
        let mut body = Body::new(request, body).map_err(|_| Outcome::Refused)?;
        self.post_body(link, path, &mut body, bucket, reply)
    }

    #[inline(never)]
    fn post_body<L: Link>(
        &mut self,
        link: &mut L,
        path: &str,
        body: &mut Body<'_>,
        bucket: &mut [u8; BUCKET],
        reply: &mut [u8],
    ) -> Result<Result<usize, L::Failure>, Outcome<L::Failure>> {
        let service = self.service();
        let length = link.post(CHALLENGE, &service.ask(), bucket).map_err(|failure| {
            if L::status(&failure) == Some(REFUSED) { Outcome::UnknownNewt } else { Outcome::Link(failure) }
        })?;
        let challenge = bucket.get(..length).and_then(|reply| Challenge::decode(reply).ok()).ok_or(Outcome::Refused)?;
        let entropy = &mut *self.entropy;
        let signed = body
            .sign_p256::<P>(&service, challenge, &self.credentials.secrets.service, entropy)
            .map_err(|_| Outcome::Unavailable)?;
        Ok(link.post(path, signed, reply))
    }
}

/// Post one paginated `/v1/roster/read` (`limit = 1`), decode its 3-element
/// reply `[genesis_or_null, page, has_more]`, and fail closed if the Hub
/// returns more than one successor or an empty page claiming `has_more = 1`.
#[inline(never)]
fn post_roster_page<'a, L: Link, P: P256Port, R: TryCryptoRng>(
    link: &mut L,
    sign: &mut Signer<'_, P, R>,
    p256: P256,
    after: Option<&Hash>,
    bucket: &mut [u8; BUCKET],
    body: &mut [u8],
    reply: &'a mut [u8],
) -> Result<Result<client::roster::ChainPage<'a>, L::Failure>, Outcome<L::Failure>> {
    let mut request = client::roster::read_page(after, 1, body).map_err(|_| Outcome::Refused)?;
    match sign.post_body(link, ROSTER_READ, &mut request, bucket, reply)? {
        Ok(length) => {
            let bytes = reply.get(..length).ok_or(Outcome::Refused)?;
            let page = client::roster::chain_page(p256, bytes).map_err(|error| refused(&error))?;
            if page.remaining() > 1 {
                return Err(Outcome::Refused);
            }
            Ok(Ok(page))
        }
        Err(failure) => Ok(Err(failure)),
    }
}

/// Read the chain after the saved head one page (`limit = 1`) at a time,
/// verify each successor, and save it before the next page is requested.
/// An empty roster starts at genesis. A suffix the Hub refuses, or one whose
/// scope or signature does not verify, asks the whole chain once; a whole
/// chain read from genesis already is refused.
#[inline(never)]
fn catch_up<L: Link, N: Native, P: P256Port, R: TryCryptoRng>(
    link: &mut L,
    card: &mut Card<'_, N>,
    sign: &mut Signer<'_, P, R>,
    p256: P256,
    min_suite: Suite,
    stored: &mut Stored,
    room: &mut Network<'_>,
) -> Result<Chain, Outcome<L::Failure>> {
    let sealed = checkpoint(&sign.credentials.checkpoint);
    let saved = match *stored.roster() {
        Roster::Known(chain) => Some(chain),
        Roster::Empty => None,
        // No pairing in this version.
        Roster::Joining { .. } => return Err(Outcome::Refused),
    };
    if saved.is_some_and(|chain| chain.epoch() != sealed.epoch) {
        return Err(Outcome::Rotation);
    }
    let mut after = saved.map(|chain| *chain.head());
    let mut first_page = true;
    for _ in 0..=usize::from(roster::VERSIONS) {
        let mut has_more = false;
        let mut fallback_whole = None;
        'page: {
            let Network { turn, roster: work, verified: slot, body, reply, .. } = &mut *room;
            let mut page = match post_roster_page(link, sign, p256, after.as_ref(), turn.bucket, &mut body[..], &mut reply[..])? {
                Ok(page) => page,
                // The Hub does not take the saved head: its history may end below it.
                Err(failure) if L::status(&failure) == Some(REFUSED) && first_page => {
                    if let Some(chain) = saved {
                        fallback_whole = Some(chain);
                        // Break out of this block to drop `room` borrow before `whole_chain`.
                        break 'page;
                    }
                    return Err(Outcome::Link(failure));
                }
                Err(failure) => return Err(Outcome::Link(failure)),
            };
            match (after, page.genesis) {
                (None, Some(genesis)) => {
                    // The sealed collection is the hash of the only genesis this reader takes.
                    VerifiedRoster::genesis_into(slot, p256, &sealed.collection, genesis)
                        .map_err(|error| roster_refused(&error))?;
                    let state = slot.as_ref().ok_or(Outcome::Unavailable)?;
                    if sealed.version == 0 && (state.suite() < min_suite || state.min_suite() < min_suite) {
                        return Err(Outcome::Refused);
                    }
                    let change = Change::begin(&HubWire, stored.roster(), genesis).ok_or(Outcome::Refused)?;
                    save(card, &sealed.collection, stored, &change, work, #[cfg(feature = "hub-adoption-bench")] false)?;
                    after = Some(sealed.collection);
                }
                (Some(_), None) => {}
                // A suffix with a genesis, or a whole chain without one.
                _ => return Err(Outcome::Refused),
            }
            has_more = page.has_more;
            if let Some(successor) = page.next() {
                let successor = successor.map_err(|error| refused(&error))?;
                let Roster::Known(chain) = *stored.roster() else { return Err(Outcome::Refused) };
                let encoded = successor.encoded();
                let base_min = if u64::from(chain.version()) < sealed.version { Suite::V1 } else { min_suite };
                match hub_scope::successor(&chain, &encoded[..encoded.len().min(hub_scope::SUCCESSOR_PREFIX)]) {
                    Successor::Next => {}
                    Successor::Rotation if HubWire.successor(encoded).and_then(|body| HubWire.body(body))
                        .is_some_and(|body| matches!(body.kind, 2 | 8)) => {
                        check_trust(card, &sealed, &chain, stored, work)?;
                        if slot.is_none() {
                            base(card, &chain, stored, p256, base_min, slot, work)?;
                        }
                        let state = slot.as_mut().ok_or(Outcome::Unavailable)?;
                        let head = successor.head().map_err(|_| Outcome::Refused)?;
                        let change = Change::rotate(&HubWire, stored.roster(), encoded, &head, &mut VerifyRemoval(state))
                            .ok_or(Outcome::Refused)?;
                        if state.suite() < min_suite || state.min_suite() < min_suite {
                            return Err(Outcome::Refused);
                        }
                        save(card, &sealed.collection, stored, &change, work, #[cfg(feature = "hub-adoption-bench")] true)?;
                        return Err(Outcome::Rotation);
                    }
                    Successor::Rotation => return Err(Outcome::Rotation),
                    // Another parent or version: the Hub's history may differ below
                    // the saved head.
                    Successor::Refused if saved.is_some() && first_page => {
                        fallback_whole = Some(chain);
                    }
                    Successor::Refused => return Err(Outcome::Refused),
                }
                if fallback_whole.is_none() {
                    if slot.is_none() {
                        base(card, &chain, stored, p256, base_min, slot, work)?;
                    }
                    let state = slot.as_mut().ok_or(Outcome::Unavailable)?;
                    if let Err(error) = state.advance_signed(&successor) {
                        match roster_refused(&error) {
                            Outcome::Refused if saved.is_some() && first_page => {
                                fallback_whole = Some(chain);
                            }
                            outcome => return Err(outcome),
                        }
                    }
                }
                if fallback_whole.is_none() {
                    let state = slot.as_ref().ok_or(Outcome::Unavailable)?;
                    if state.checkpoint().version >= sealed.version
                        && (state.suite() < min_suite || state.min_suite() < min_suite)
                    {
                        return Err(Outcome::Refused);
                    }
                    let head = successor.head().map_err(|_| Outcome::Refused)?;
                    if !sealed.admits(&chain, &[head]) {
                        return Err(freeze(card, &sealed.collection, stored, work));
                    }
                    let body = HubWire.successor(encoded).ok_or(Outcome::Refused)?;
                    let heads = [head];
                    let change = Change::adopt(&HubWire, stored.roster(), &heads, body).ok_or(Outcome::Refused)?;
                    save(card, &sealed.collection, stored, &change, work, #[cfg(feature = "hub-adoption-bench")] false)?;
                    after = Some(head);
                }
            }
        }
        if let Some(chain) = fallback_whole {
            return whole_chain(link, card, sign, p256, min_suite, &chain, stored, room);
        }
        first_page = false;
        if !has_more {
            return match *stored.roster() {
                Roster::Known(chain) => {
                    // Ensure the final adopted head respects `min_suite` (including
                    // unchanged rosters and upgraded chains replayed from blank SD).
                    if room.verified.is_none() {
                        base(card, &chain, stored, p256, min_suite, room.verified, &mut room.roster)?;
                    } else if room.verified.as_ref().is_none_or(|s| s.suite() < min_suite || s.min_suite() < min_suite) {
                        return Err(Outcome::Refused);
                    }
                    Ok(chain)
                }
                _ => Err(Outcome::Refused),
            };
        }
    }
    Err(Outcome::Refused)
}

/// Resume after a confirmed roster save, including on a cold boot whose
/// journal still holds the previous epoch. Fetch the wrap into `room.roster.part`
/// so ML-KEM wrap opening runs strictly after TLS closes.
#[inline(never)]
fn prepare_epoch<L: Link, N: Native, P: P256Port, R: TryCryptoRng>(
    link: &mut L, card: &mut Card<'_, N>, sign: &mut Signer<'_, P, R>, p256: P256,
    min_suite: Suite, stored: &Stored, room: &mut Network<'_>,
) -> Result<PendingEpoch, Outcome<L::Failure>> {
    let Roster::Known(chain) = *stored.roster() else { return Err(Outcome::Rotation) };
    let previous = checkpoint(&sign.credentials.checkpoint);
    if chain.role() != roster::Role::None || previous.epoch.checked_add(1) != Some(chain.epoch())
        || chain.epoch_start() != chain.version() || previous.version >= u64::from(chain.version())
        || !previous.reaches(&chain, row(card, stored, &mut room.roster, previous.version)?.as_ref())
    {
        return Err(Outcome::Rotation);
    }
    let Network { turn, roster: work, verified, body, reply, .. } = room;
    base(card, &chain, stored, p256, min_suite, verified, work)?;
    let roster = verified.as_ref().ok_or(Outcome::Unavailable)?;
    let (suite, roster_min) = (roster.suite(), roster.min_suite());
    let request = Request::WrapRead { head: chain.head(), device: &sign.credentials.device };
    let len = sign.post(link, "/v1/wrap/read", &request, turn.bucket, &mut body[..], &mut reply[..])?
        .map_err(Outcome::Link)?;
    let wrap = client::pairing::wrap(reply.get(..len).ok_or(Outcome::Refused)?)
        .map_err(|error| refused(&error))?.ok_or(Outcome::Refused)?;
    let verified_wrap = EnrollmentWrap::verify(roster, roster, &sign.credentials.device, wrap)
        .map_err(|_| Outcome::Refused)?;
    if verified_wrap.suite().map_err(|_| Outcome::Refused)? < min_suite {
        return Err(Outcome::Refused);
    }
    let wrap_len = wrap.len();
    if wrap_len > roster::MAX_WRAP {
        return Err(Outcome::Refused);
    }
    work.part.get_mut(..wrap_len).ok_or(Outcome::Refused)?.copy_from_slice(wrap);
    Ok(PendingEpoch { wrap_len, suite, min_suite: roster_min.max(min_suite) })
}

/// The whole chain, walked one page (`limit = 1`) at a time from genesis.
/// Verified from genesis, the first head that differs from the saved table
/// freezes. If the Hub ends exactly one version below the saved head with
/// equal heads and this authority kept its exact signed successor and wraps,
/// re-send them without re-signing; anything else proves nothing, and nothing
/// is saved.
#[inline(never)]
fn whole_chain<L: Link, N: Native, P: P256Port, R: TryCryptoRng>(
    link: &mut L,
    card: &mut Card<'_, N>,
    sign: &mut Signer<'_, P, R>,
    p256: P256,
    min_suite: Suite,
    saved: &Chain,
    stored: &mut Stored,
    room: &mut Network<'_>,
) -> Result<Chain, Outcome<L::Failure>> {
    if saved.version() > WHOLE_CHAIN {
        return Err(Outcome::Refused);
    }
    let sealed = checkpoint(&sign.credentials.checkpoint);
    let mut after: Option<Hash> = None;
    let mut hub_version: u8 = 0;
    let mut hub_authority: Option<[u8; 16]> = None;
    let mut has_more = false;
    for _ in 0..=usize::from(saved.version()) {
        let Network { turn, roster: work, verified: slot, body, reply, .. } = &mut *room;
        let mut page = match post_roster_page(link, sign, p256, after.as_ref(), turn.bucket, &mut body[..], &mut reply[..]) {
            Ok(Ok(page)) => page,
            Ok(Err(failure)) => return Err(Outcome::Link(failure)),
            Err(outcome) => return Err(outcome),
        };
        if after.is_none() {
            let Some(genesis) = page.genesis else { return Err(Outcome::Refused) };
            if let Err(error) = VerifiedRoster::genesis_into(slot, p256, &sealed.collection, genesis) {
                return Err(roster_refused(&error));
            }
            let state = slot.as_ref().ok_or(Outcome::Unavailable)?;
            if saved.epoch_start() == 0 && (state.suite() < min_suite || state.min_suite() < min_suite) {
                return Err(Outcome::Refused);
            }
            hub_authority = HubWire.authority(genesis);
            after = Some(sealed.collection);
        } else if page.genesis.is_some() {
            return Err(Outcome::Refused);
        }
        has_more = page.has_more;
        if let Some(successor) = page.next() {
            let successor = match successor {
                Ok(successor) => successor,
                Err(error) => return Err(refused(&error)),
            };
            let version = hub_version.checked_add(1).ok_or(Outcome::Refused)?;
            if version > saved.version() {
                break;
            }
            let Some(state) = slot.as_mut() else { return Err(Outcome::Unavailable) };
            if let Err(error) = state.advance_signed(&successor) {
                return Err(roster_refused(&error));
            }
            let Ok(head) = successor.head() else { return Err(Outcome::Refused) };
            let mut records = CardRecords {
                native: &mut *card.native,
                facts: &mut *card.facts,
                state: card.state,
                digest: &[0; 32],
                roster: Some((&*stored, &mut *work.sector)),
            };
            // Check fork equivocation BEFORE `min_suite` so an equivocating v0
            // authority signing a competing Suite 1 successor at `saved.epoch_start()`
            // freezes the roster rather than merely returning `Outcome::Refused`.
            match records.row(version.into()) {
                None => return Err(Outcome::Unsaved),
                Some(row) if row != head => return Err(freeze(card, &sealed.collection, stored, work)),
                Some(_) => {}
            }
            if u64::from(version) >= u64::from(saved.epoch_start())
                && (state.suite() < min_suite || state.min_suite() < min_suite)
            {
                return Err(Outcome::Refused);
            }
            hub_version = version;
            after = Some(head);
            hub_authority = HubWire.successor(successor.encoded()).and_then(|body| HubWire.authority(body));
            if hub_version == saved.version() {
                break;
            }
        }
        if !has_more {
            break;
        }
    }
    if u16::from(hub_version) + 1 == u16::from(saved.version())
        && !has_more
        && saved.role() == roster::Role::Kept
        && hub_authority == Some(sign.credentials.device)
        && room.verified.as_ref().is_some_and(|s| s.suite() >= min_suite && s.min_suite() >= min_suite)
    {
        return resend_kept(link, card, sign, p256, min_suite, saved, stored, room);
    }
    Err(Outcome::Refused)
}

/// Re-send the exact kept signed successor and wraps when the Hub is exactly
/// one version behind this authority's saved head. Leaves `Role::Kept` intact
/// until a later verified state change supersedes it; an unsigned `Committed`
/// receipt never drops the kept copy.
#[inline(never)]
fn resend_kept<L: Link, N: Native, P: P256Port, R: TryCryptoRng>(
    link: &mut L,
    card: &mut Card<'_, N>,
    sign: &mut Signer<'_, P, R>,
    p256: P256,
    min_suite: Suite,
    saved: &Chain,
    stored: &Stored,
    room: &mut Network<'_>,
) -> Result<Chain, Outcome<L::Failure>> {
    // `room.roster.part` (`14,336 B`) holds the staged Suite 1 or Suite 2
    // signed successor (`<= 13,061 B`) directly; `room.reply` (`24,576 B`)
    // holds the commit body (`<= 16,384 B`), up to two wraps (`2 * 1,408 B`),
    // and the commit receipt (`5,376 B`).
    const COMMIT_BUF: usize = 16_384;
    const _: () = assert!(
        Body::OVERHEAD + 4 + roster::MAX_SUCCESSOR_V2 + 2 * roster::MAX_WRAP <= COMMIT_BUF
    );
    const _: () = assert!(COMMIT_BUF + 2 * roster::MAX_WRAP + 512 <= crate::hub_loan::REPLY);
    let Network { turn, roster: work, verified: slot, reply, .. } = room;
    let (commit_buf, rest) = reply.split_at_mut(COMMIT_BUF);
    let (wrap0_buf, rest) = rest.split_at_mut(roster::MAX_WRAP);
    let (wrap1_buf, receipt_buf) = rest.split_at_mut(roster::MAX_WRAP);
    let mut file = RecordFile::roster(card.native, card.facts, card.state).ok_or(Outcome::Unsaved)?;
    let w0 = roster::piece::<_, HubWire>(&mut file, stored, Piece::Wrap(0), work).ok_or(Outcome::Refused)?;
    let wrap0_len = w0.len();
    wrap0_buf.get_mut(..wrap0_len).ok_or(Outcome::Refused)?.copy_from_slice(w0);
    let wrap1_len = match roster::piece::<_, HubWire>(&mut file, stored, Piece::Wrap(1), work) {
        Some(w1) => {
            let len = w1.len();
            wrap1_buf.get_mut(..len).ok_or(Outcome::Refused)?.copy_from_slice(w1);
            len
        }
        None => 0,
    };
    let signed = roster::piece::<_, HubWire>(&mut file, stored, Piece::Staged, work).ok_or(Outcome::Refused)?;
    drop(file);
    let state = slot.as_mut().ok_or(Outcome::Unavailable)?;
    state.advance_in_place(signed).map_err(|error| roster_refused(&error))?;
    if state.suite() < min_suite
        || state.min_suite() < min_suite
        || state.checkpoint().head != *saved.head()
        || state.checkpoint().version != u64::from(saved.version())
    {
        return Err(Outcome::Refused);
    }
    let body_bytes = HubWire.successor(signed).ok_or(Outcome::Refused)?;
    let body_info = HubWire.body(body_bytes).ok_or(Outcome::Refused)?;
    let wrap_slices = [&wrap0_buf[..wrap0_len], &wrap1_buf[..wrap1_len]];
    let wraps = match body_info.issued_count {
        1 if wrap1_len == 0 => &wrap_slices[..1],
        2 if wrap1_len != 0 => &wrap_slices[..2],
        _ => return Err(Outcome::Refused),
    };
    let mut commit = client::pairing::commit(p256, signed, wraps, commit_buf)
        .map_err(|error| refused(&error))?;
    let digest = *commit.digest();
    let len = match sign.post_body(link, ROSTER_COMMIT, &mut commit, turn.bucket, receipt_buf)? {
        Ok(len) => len,
        Err(failure) if L::status(&failure) == Some(REFUSED) => return Err(Outcome::Refused),
        Err(failure) => return Err(Outcome::Link(failure)),
    };
    let receipt = receipt_buf.get(..len).ok_or(Outcome::Refused)?;
    match sign.service().outcome(receipt, client::Operation::RosterCommit, &digest) {
        Ok(client::Outcome::Committed(head)) if head == *saved.head() => Ok(*saved),
        _ => Err(Outcome::Refused),
    }
}

/// The saved head's state, the base each successor is verified from. It is
/// rebuilt from bytes this reader verified and saved; `Trust::check` still
/// decides.
#[inline(never)]
fn base<F, N: Native>(
    card: &mut Card<'_, N>,
    chain: &Chain,
    stored: &Stored,
    p256: P256,
    min_suite: Suite,
    slot: &mut Option<VerifiedRoster>,
    work: &mut Work<'_>,
) -> Result<(), Outcome<F>> {
    let mut file = RecordFile::roster(card.native, card.facts, card.state).ok_or(Outcome::Unsaved)?;
    let newest = roster::piece::<_, HubWire>(&mut file, stored, Piece::Newest, work).ok_or(Outcome::Unsaved)?;
    let rebuilt = match chain.version() {
        0 => VerifiedRoster::genesis_into(slot, p256, chain.collection(), newest),
        version => {
            let at = verified::Checkpoint { collection: *chain.collection(), head: *chain.head(), version: version.into(), epoch: chain.epoch() };
            VerifiedRoster::from_body_into(slot, p256, &at, newest)
        }
    };
    rebuilt.map_err(|error| roster_refused(&error))?;
    let state = slot.as_ref().ok_or(Outcome::Unavailable)?;
    if state.suite() < min_suite || state.min_suite() < min_suite {
        *slot = None;
        return Err(Outcome::Refused);
    }
    Ok(())
}

/// Save one roster change and read the record again: only the record that
/// save wrote is used. Any other read cannot say the write did not land.
#[inline(never)]
fn save<F, N: Native>(
    card: &mut Card<'_, N>,
    collection: &Hash,
    stored: &mut Stored,
    change: &Change<'_>,
    work: &mut Work<'_>,
    #[cfg(feature = "hub-adoption-bench")] cut: bool,
) -> Result<(), Outcome<F>> {
    let mut file = RecordFile::roster(card.native, card.facts, card.state).ok_or(Outcome::Unsaved)?;
    #[cfg(feature = "hub-adoption-bench")]
    if cut {
        file.before_second_write(card.after_rotation_sector);
    }
    let wrote = roster::save::<_, HubWire>(&mut file, stored, change, work.sector).held().map_err(|unsaved| match unsaved {
        Saved::Unconfirmed => Outcome::Unconfirmed,
        _ => Outcome::Unsaved,
    })?;
    match roster::read(&mut file, &HubWire, collection, work) {
        roster::Read::Roster(again) if again.holds(wrote) => {
            *stored = again;
            Ok(())
        }
        _ => Err(Outcome::Unconfirmed),
    }
}

/// Stop for good: nothing is adopted. Frozen only once the frozen record
/// is saved; a record that cannot freeze was not a chain.
#[inline(never)]
fn freeze<F, N: Native>(card: &mut Card<'_, N>, collection: &Hash, stored: &mut Stored, work: &mut Work<'_>) -> Outcome<F> {
    let Some(change) = Change::freeze(stored.roster()) else { return Outcome::Refused };
    match save::<F, N>(card, collection, stored, &change, work, #[cfg(feature = "hub-adoption-bench")] false) {
        Ok(()) => Outcome::Frozen,
        Err(outcome) => outcome,
    }
}

/// The chain holds the sealed checkpoint.
#[inline(never)]
fn trust<F, N: Native>(
    card: &mut Card<'_, N>,
    sealed: &verified::Checkpoint,
    chain: &Chain,
    stored: &mut Stored,
    room: &mut Network<'_>,
) -> Result<Trust, Outcome<F>> {
    check_trust(card, &checkpoint(sealed), chain, stored, &mut room.roster)
}

#[inline(never)]
fn check_trust<F, N: Native>(
    card: &mut Card<'_, N>,
    sealed: &Checkpoint,
    chain: &Chain,
    stored: &mut Stored,
    work: &mut Work<'_>,
) -> Result<Trust, Outcome<F>> {
    let row = row(card, stored, work, sealed.version)?;
    match Trust::check(chain, sealed, row.as_ref()) {
        Trusted::Yes(trust) => Ok(trust),
        Trusted::NotYet => Err(Outcome::NotYet),
        Trusted::Refused => Err(Outcome::Refused),
        Trusted::Fork => Err(freeze(card, &sealed.collection, stored, work)),
    }
}

/// Find a durable table row. Genesis is the collection ID.
fn row<F, N: Native>(
    card: &mut Card<'_, N>, stored: &Stored, work: &mut Work<'_>, version: u64,
) -> Result<Option<Hash>, Outcome<F>> {
    row_sector(card, stored, work.sector, version)
}

fn row_sector<F, N: Native>(
    card: &mut Card<'_, N>, stored: &Stored, sector: &mut newt_core::hub_slots::Sector, version: u64,
) -> Result<Option<Hash>, Outcome<F>> {
    let Roster::Known(chain) = stored.roster() else { return Ok(None) };
    if version == 0 {
        return Ok(Some(*chain.collection()));
    }
    if version == u64::from(chain.version()) {
        return Ok(Some(*chain.head()));
    }
    if version > u64::from(chain.version()) {
        return Ok(None);
    }
    let mut records = CardRecords {
        native: &mut *card.native,
        facts: &mut *card.facts,
        state: card.state,
        digest: &[0; 32],
        roster: Some((stored, sector)),
    };
    records.row(version).map(Some).ok_or(Outcome::Unsaved)
}

/// One sitting over the book's record, between two requests.
#[inline(never)]
fn take_turn<N: Native, P: P256Port, R: TryCryptoRng>(
    card: &mut Card<'_, N>,
    gate: &Gate,
    digest: &Hash,
    stored: &Stored,
    pass: &mut Pass<'_>,
    live: Option<&LiveReply>,
    content: &[u8; 32],
    book: &[u8; 16],
    head: &verified::Checkpoint,
    sign: &mut Signer<'_, P, R>,
    room: &mut Network<'_>,
) -> Turn {
    let Network { turn, roster: work, body, reply, .. } = room;
    let mut records = CardRecords {
        native: &mut *card.native,
        facts: &mut *card.facts,
        state: card.state,
        digest,
        roster: Some((stored, &mut *work.sector)),
    };
    let migration = live.and_then(|live| live.migration.as_ref());
    pass.migration(migration.map(|proof| {
        let at = proof.writer();
        hub_scope::Migration {
            writer: newt_core::hub_wire::Writer { version: at.version, head: at.head },
            digest: *proof.digest(),
        }
    }));
    let mut cipher = Keys { p256: P256::of::<P>(), content, book, head, migration, entropy: &mut *sign.entropy };
    let live = live.and_then(|live| reply.get(..live.len));
    Desk { wire: &HubWire, gate, digest, records: &mut records }.turn(pass, live, &mut cipher, turn.lend(), super::hub_loan::SittingBody(body))
}

/// The collection's content key.
struct Keys<'k, R> {
    p256: P256,
    content: &'k [u8; 32],
    book: &'k [u8; 16],
    /// This reader's newest adopted state: what it writes in.
    head: &'k verified::Checkpoint,
    migration: Option<&'k MigrationProof>,
    entropy: &'k mut NetworkEntropy<R>,
}

impl<R: TryCryptoRng> Cipher for Keys<'_, R> {
    fn open<'b>(&mut self, envelope: &[u8], bucket: &'b mut [u8; BUCKET]) -> Option<&'b [u8]> {
        let Ok(Read::Record(record)) = Read::decode(self.p256, envelope, &self.head.collection, self.book) else { return None };
        // `Desk::turn` found the writer among the adopted heads before this.
        let head = self.head;
        let admitted = if let Some(proof) = self.migration {
            record.admit_migration(proof)
        } else {
            record.admit(head, |writer| Ok(verified::Checkpoint { version: writer.version, head: writer.head, ..*head }))
        }.ok()?;
        admitted.open(self.content, bucket).ok()
    }

    fn seal(&mut self, plan: &Plan<'_>, out: &mut [u8; hub_book_state::Envelope::MAX]) -> Option<usize> {
        let position = Position {
            book: *self.book,
            revision: plan.revision.get(),
            predecessor: plan.predecessor,
            binding: Binding::Writer(*self.head),
            locator: plan.locator,
        };
        client::seal_position(self.entropy, self.content, &position, out).ok().map(<[u8]>::len)
    }
}

fn checkpoint(sealed: &verified::Checkpoint) -> Checkpoint {
    Checkpoint { collection: sealed.collection, version: sealed.version, epoch: sealed.epoch, head: sealed.head }
}

fn refused<F>(error: &client::Error) -> Outcome<F> {
    match error {
        client::Error::Unavailable => Outcome::Unavailable,
        _ => Outcome::Refused,
    }
}

fn roster_refused<F>(error: &verified::Error) -> Outcome<F> {
    match error {
        verified::Error::Unavailable => Outcome::Unavailable,
        _ => Outcome::Refused,
    }
}
