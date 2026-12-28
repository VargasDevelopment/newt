// SPDX-License-Identifier: MIT
//! The pairing exchange through step 11, paginated enrollment walk, and
//! SD-backed commit/recovery over lent framebuffer scratch.
use super::*;
use newt_core::{
    frame::FRAME_BYTES,
    hub_roster_state::{
        self as roster_state, MAX_BODY_V2, MAX_GENESIS_V2, MAX_JOIN_RECORD_V2,
        MAX_SUCCESSOR_V2, MAX_TRANSCRIPT_V2, MAX_WRAP, PART, Piece, Read as RosterRead, Roster,
        VERSIONS,
    },
    hub_slots::SECTOR,
    hub_wire::Wire,
};
use newt_hub_protocol::{
    client::{
        Operation,
        pairing::{self as relay, MAX_MESSAGE, PairingRequest},
        roster as roster_client,
    },
    device::pairing::{
        Comparison, Endpoint, EnrollmentWrap, Evidence, Peer, Possession, PossessionKey, Role,
        ShareSecret, join_start_agile, write_attestation, write_start, write_start_agile,
    },
    ecdsa::P256Port,
    record::Id,
    roster::{P256, SignedSuccessor, VerifiedRoster},
    wire::{Codec, Form, MAX_ORIGIN, Name, Suite, SupportedSuites, V1Bounds, View, XWING_PK_LEN, pair_start_suites},
};
use newt_native_storage::{
    hub_records::RecordFile,
    hub_wire::HubWire,
    reading_state::{FIRMWARE_STATE, StateFacts},
};
use newt_sdk_heap::{Bytes, lent_size, with_lent};

pub(super) const HELLO: usize = 1_420;
const MESSAGE_BODY: usize = Body::OVERHEAD + MAX_SUCCESSOR_V2 + MAX_WRAP + 32;
const ROSTER_ROOM: usize = lent_size::<VerifiedRoster>();
const WORK_ROOM: usize = 2 * MAX_MESSAGE;
const REPLY_ROOM: usize = FRAME_BYTES - MESSAGE_BODY - ROSTER_ROOM - WORK_ROOM;

const ENROLL_BODY: usize = 512;
const ENROLL_WORK: usize = FRAME_BYTES - ENROLL_BODY - ROSTER_ROOM - REPLY_ROOM;
const ENROLL_HEADS: usize = VERSIONS as usize * 32;

const _: () = assert!(MESSAGE_BODY + ROSTER_ROOM + WORK_ROOM + REPLY_ROOM == FRAME_BYTES);
const _: () = assert!(REPLY_ROOM >= xwing::SCRATCH_MIN_RAW);
const _: () = assert!(REPLY_ROOM >= PART + SECTOR);
const _: () = assert!(REPLY_ROOM >= 1 + MAX_GENESIS_V2 + 1 + MAX_SUCCESSOR_V2 + 4);
const _: () = assert!(REPLY_ROOM >= MAX_BODY_V2);
const _: () = assert!(DESCRIPTOR_BYTES_V2 + MAX_TRANSCRIPT_V2 + 2 * HELLO + MAX_ORIGIN + 40 <= WORK_ROOM);
const _: () = assert!(DESCRIPTOR_BYTES_V2 + 2 * MAX_TRANSCRIPT_V2 <= WORK_ROOM);
const _: () = assert!(MAX_TRANSCRIPT_V2 + MAX_TRANSCRIPT_V2 + 256 <= WORK_ROOM);
const _: () = assert!(MAX_SUCCESSOR_V2 + MAX_WRAP <= WORK_ROOM);
const _: () = assert!(
    MAX_GENESIS_V2 + ENROLL_HEADS + MAX_BODY_V2 + 2 * DESCRIPTOR_BYTES_V2 + MAX_WRAP <= ENROLL_WORK
);
const _: () = assert!(MAX_JOIN_RECORD_V2 + PART + SECTOR + MAX_TRANSCRIPT_V2 + 256 <= FRAME_BYTES);

pub(super) const DEADLINE_MS: u32 = 600_000;

pub(super) fn remaining(began: u32, now: u32) -> u32 {
    DEADLINE_MS.saturating_sub(now.wrapping_sub(began))
}
pub(super) const ABANDONED: &[u8] = b"Couldn't complete pairing. Try again.";
pub(super) const CANCELLED: &[u8] = b"Pairing cancelled.";
pub(super) const EXPIRED: &[u8] = b"Pairing timed out. Start again from your main Newt.";
pub(super) const PEER_ENDED: &[u8] = b"Pairing ended on the other Newt. Try again.";
const RELAY_RETRIES: u8 = 5;
const RELAY_WAIT_MS: u32 = 500;
pub(super) const ADD_UNCONFIRMED: &[u8] = b"The other Newt may have been added. Choose Add another Newt to try again.";

#[derive(Clone, Copy)]
pub(super) enum PeerSide {
    Main(Checkpoint, Suite),
    Join,
}

#[derive(Clone, Copy)]
pub(super) struct Attempt {
    pub(super) id: Id,
    pub(super) began: u32,
}

pub(super) struct Compared {
    pub(super) attempt: Id,
    pub(super) checkpoint: Checkpoint,
    pub(super) selected_suite: Suite,
    pub(super) confirmation: Comparison,
    pub(super) began: u32,
    transcript: Option<Bytes>,
    len: usize,
    cap: usize,
}

pub(super) struct Proofs {
    pub(super) confirmations: [Hash; 2],
    pub(super) possession: [Possession; 2],
}

impl Compared {
    pub(super) fn transcript(&self) -> &[u8] {
        self.transcript.as_ref().map_or(&[], |bytes| &bytes.as_ref()[..self.len])
    }

    pub(super) fn release_transcript(&mut self) {
        self.transcript = None;
    }

    fn restore_transcript(&mut self, bytes: &[u8]) -> SetupResult<()> {
        let mut buf = Bytes::try_new(self.cap).ok_or(NOT_READY)?;
        buf.as_mut().get_mut(..bytes.len()).ok_or(NOT_READY)?.copy_from_slice(bytes);
        self.len = bytes.len();
        self.transcript = Some(buf);
        Ok(())
    }

    pub(super) fn into_transcript(self) -> Option<(Bytes, usize)> {
        self.transcript.map(|bytes| (bytes, self.len))
    }
}

struct Relay<'a, 'frame, R> {
    link: SignedLink<'a, 'frame>,
    entropy: &'a mut NetworkEntropy<R>,
    body: &'a mut [u8],
    reply: &'a mut [u8],
    roster: &'a mut [u8; ROSTER_ROOM],
    began: u32,
    cancelled: &'a dyn Fn() -> Option<Interruption>,
    joining: bool,
}

#[inline(never)]
fn check_attempt(cancelled: &dyn Fn() -> Option<Interruption>, began: u32, clock: &mut HubClock) -> SetupResult<()> {
    if let Some(input) = cancelled() { return Err(input.notice()); }
    if remaining(began, clock.millis()) == 0 { return Err(EXPIRED); }
    Ok(())
}

impl<R: TryCryptoRng> Relay<'_, '_, R> {
    #[inline(never)]
    fn request(&mut self, request: PairingRequest<'_>) -> SetupResult<&[u8]> {
        // The Hub accepts duplicate writes with identical attempt, step and bytes.
        // Open replaces any live code for this collection, so only try it once.
        let mut retries = match request {
            PairingRequest::Pending | PairingRequest::Relay { .. } => RELAY_RETRIES,
            _ => 0,
        };
        self.link.began = Some(self.began);
        let mut body = request.body(self.body).map_err(|_| ABANDONED)?;
        loop {
            check_attempt(self.cancelled, self.began, self.link.clock)?;
            // Each try signs the same body with a fresh Hub challenge.
            let result = self.link.call(&mut body, self.reply, self.entropy);
            if result.is_err() {
                check_attempt(self.cancelled, self.began, self.link.clock)?;
            }
            match result {
                Ok(len) => return Ok(&self.reply[..len]),
                Err(HubFailure::Deadline | HubFailure::Connect | HubFailure::Closed | HubFailure::Transport)
                    if retries > 0 =>
                {
                    retries -= 1;
                    app_power::delay_ms(RELAY_WAIT_MS.min(remaining(self.began, self.link.clock.millis())));
                }
                Err(HubFailure::Status(403, _)) => return Err(PEER_ENDED),
                // Cancelling the relay also revokes the joiner's temporary grant.
                Err(HubFailure::ChallengeRefused) if self.joining => return Err(PEER_ENDED),
                Err(error) => return Err(notice(error)),
            }
        }
    }

    fn cancel_on_back<T>(&mut self, attempt: &Id, result: SetupResult<T>) -> SetupResult<T> {
        if matches!(result, Err(reason) if reason == CANCELLED) {
            self.link.began = None;
            if let Ok(mut body) = PairingRequest::Cancel(attempt).body(self.body) {
                let _ = self.link.call(&mut body, self.reply, self.entropy);
            }
        }
        result
    }

    fn pending(&mut self) -> SetupResult<Id> {
        let response = self.request(PairingRequest::Pending)?;
        relay::pending(response).map_err(|_| ABANDONED)?
            .ok_or(b"Set up Sync on your main Newt first.")
    }

    #[inline(never)]
    fn read(&mut self, attempt: &Id, step: u64, out: &mut [u8]) -> SetupResult<usize> {
        loop {
            let reply = self.request(PairingRequest::Relay { attempt, step, message: None })?;
            if let Some(message) = relay::relay_message(reply).map_err(|_| ABANDONED)? {
                out.get_mut(..message.len()).ok_or(ABANDONED)?.copy_from_slice(message);
                return Ok(message.len());
            }
            app_power::delay_ms(RELAY_WAIT_MS.min(remaining(self.began, self.link.clock.millis())));
        }
    }

    #[inline(never)]
    fn send(&mut self, attempt: &Id, step: u64, bytes: &[u8]) -> SetupResult<()> {
        let reply = self.request(PairingRequest::Relay { attempt, step, message: Some(bytes) })?;
        if reply == [0xf6] { Ok(()) } else { Err(ABANDONED) }
    }

    /// Paginated `/v1/roster/read` (`limit = 1`), validating `has_more` and
    /// refusing any server page containing more than one successor.
    #[inline(never)]
    fn read_roster_page(&mut self, p256: P256, after: Option<&Hash>, err: &'static [u8])
        -> Result<Result<roster_client::ChainPage<'_>, HubFailure>, &'static [u8]>
    {
        let mut req = roster_client::read_page(after, 1, self.body).map_err(|_| err)?;
        match self.link.call(&mut req, self.reply, self.entropy) {
            Ok(len) => {
                let page = checked_page(p256, self.reply.get(..len).ok_or(err)?, err)?;
                Ok(Ok(page))
            }
            Err(failure) => Ok(Err(failure)),
        }
    }
}

#[inline(never)]
pub(super) fn compare(
    board: &mut Board<'_>, frame: &mut Frame, joined: &mut dyn OnlinePorts, floor: Option<&Floor>,
    identity: &DeviceCredentials, collection: &Hash, side: PeerSide, opened: Option<Attempt>, cancelled: &dyn Fn() -> Option<Interruption>,
) -> SetupResult<Compared> {
    let cap = if matches!(side, PeerSide::Join) && opened.is_some() { MAX_JOIN_RECORD_V2 } else { MAX_TRANSCRIPT_V2 };
    let mut entropy = hub_entropy::open(joined).map_err(|_| NO_ENTROPY)?;
    online(board, frame, floor, &mut entropy, identity, collection, cancelled, |relay, _, work| {
        relay.joining = matches!(side, PeerSide::Join);
        let attempt = if let Some(attempt) = opened {
            relay.began = attempt.began;
            attempt.id
        } else if matches!(side, PeerSide::Main(..)) {
            relay.pending()?
        } else {
            identity.grant
        };
        let suite = match side {
            PeerSide::Main(_, suite) => suite,
            PeerSide::Join => Suite::V2,
        };
        let (descriptor, work) = work.split_at_mut_checked(DESCRIPTOR_BYTES_V2).ok_or(NOT_READY)?;
        // Derive own descriptor (including Suite 2 X-Wing public key) into lent
        // scratch while no TLS session is open (`SignedLink::post` closes TLS on return).
        let desc_len = device_descriptor_for_suite(
            descriptor, &identity.device, &identity.secrets, matches!(side, PeerSide::Main(..)),
            suite, relay.entropy, work.first_chunk_mut().ok_or(NOT_READY)?, relay.reply,
        )?;
        let result = run(relay, identity, side, suite, attempt, &descriptor[..desc_len], cap, work);
        relay.cancel_on_back(&attempt, result)
    })
}

#[inline(never)]
pub(super) fn open(
    board: &mut Board<'_>, frame: &mut Frame, joined: &mut dyn OnlinePorts, floor: Option<&Floor>,
    identity: &DeviceCredentials, collection: &Hash, cancelled: &dyn Fn() -> Option<Interruption>,
) -> SetupResult<Option<relay::Opened>> {
    let mut entropy = hub_entropy::open(joined).map_err(|_| NO_ENTROPY)?;
    online(board, frame, floor, &mut entropy, identity, collection, cancelled, |relay, _, _| {
        match relay.request(PairingRequest::Open) {
            Ok(reply) => relay::Opened::decode(reply).map(Some).map_err(|_| UNCONFIRMED),
            // The Hub refuses Open while there is a live setup-file relay.
            // Pending is still scoped to this collection and needs the same SAS.
            Err(reason) if reason == PEER_ENDED => relay.pending().map(|_| None),
            Err(reason) => Err(reason),
        }
    })
}

fn online<T, R: TryCryptoRng>(
    board: &mut Board<'_>, frame: &mut Frame, floor: Option<&Floor>, entropy: &mut NetworkEntropy<R>,
    identity: &DeviceCredentials, collection: &Hash,
    cancelled: &dyn Fn() -> Option<Interruption>,
    work: impl FnOnce(&mut Relay<'_, '_, R>, &newt_native_io::UiIo, &mut [u8]) -> SetupResult<T>,
) -> SetupResult<T> {
    let mut work = Some(work);
    let mut out = Err(NOT_READY);
    online_dyn(board, frame, floor, entropy, identity, collection, cancelled, &mut |relay, io, buffers| {
        if let Some(work) = work.take() {
            out = work(relay, io, buffers);
        }
    })?;
    out
}

#[inline(never)]
fn online_dyn<R: TryCryptoRng>(
    board: &mut Board<'_>, frame: &mut Frame, floor: Option<&Floor>, entropy: &mut NetworkEntropy<R>,
    identity: &DeviceCredentials, collection: &Hash,
    cancelled: &dyn Fn() -> Option<Interruption>,
    work: &mut dyn FnMut(&mut Relay<'_, '_, R>, &newt_native_io::UiIo, &mut [u8]),
) -> SetupResult<()> {
    let mut clock = HubClock(board.monotonic_clock());
    let began = clock.millis();
    update_https::with_hub_https(frame, floor, |http| {
        board.with_reader_io(|panel, io| panel.with_parse(|scratch| {
            let scratch = WipeSlice(scratch);
            let (body, rest) = scratch.0.split_first_chunk_mut::<MESSAGE_BODY>().ok_or(NOT_READY)?;
            let (roster, rest) = rest.split_first_chunk_mut::<ROSTER_ROOM>().ok_or(NOT_READY)?;
            let (buffers, reply) = rest.split_first_chunk_mut::<WORK_ROOM>().ok_or(NOT_READY)?;
            let link = SignedLink { http, clock: &mut clock, credentials: identity, collection, began: None };
            let mut relay = Relay { link, entropy, body, reply, roster, began, cancelled, joining: false };
            work(&mut relay, io, buffers);
            Ok(())
        })).map_err(|_| NOT_READY)?.map_err(|_| NOT_READY)?
    })
}

#[inline(never)]
fn run(
    relay: &mut Relay<'_, '_, impl TryCryptoRng>, identity: &DeviceCredentials, side: PeerSide,
    suite: Suite, attempt: Id, descriptor: &[u8], cap: usize, work: &mut [u8],
) -> SetupResult<Compared> {
    let codec = Codec::new(&V1Bounds, SdkP256::point);
    let main = matches!(side, PeerSide::Main(..));
    let role = if main { Role::Inviter } else { Role::Joiner };
    let (start_buf, rest) = work.split_at_mut_checked(MAX_TRANSCRIPT_V2).ok_or(NOT_READY)?;
    let (committed, start_len, checkpoint, selected_suite, peer_share) = {
        let (own_hello, rest) = rest.split_first_chunk_mut::<HELLO>().ok_or(NOT_READY)?;
        let (peer_hello, rest) = rest.split_first_chunk_mut::<HELLO>().ok_or(NOT_READY)?;
        let trust = rest.first_chunk_mut::<{ MAX_ORIGIN + 40 }>().ok_or(NOT_READY)?;
        let challenge = sample(relay.entropy)?;
        let own = Peer { challenge: &challenge, descriptor };
        let hello = own.write_hello(role, &codec, own_hello).map_err(|_| ABANDONED)?;
        if main { relay.send(&attempt, 1, hello)?; }
        let len = relay.read(&attempt, if main { 2 } else { 1 }, peer_hello)?;
        let peer = Peer::read_hello(role.opposite(), &codec, &peer_hello[..len]).map_err(|_| ABANDONED)?;
        // Validate peer's Suite 2 X-Wing encapsulation key (modulus check < 3329 &
        // canonical non-low-order X25519) before SAS comparison, while TLS is closed.
        if suite == Suite::V2 {
            let peer_dev = codec.decode(Form::Device, peer.descriptor).map_err(|_| ABANDONED)?;
            let pk_bytes = peer_dev.named(Name::WrapKey).and_then(|f| f.bytes()).map_err(|_| ABANDONED)?;
            let pk: &[u8; XWING_PK_LEN] = pk_bytes.try_into().map_err(|_| ABANDONED)?;
            let wipe = WipeSlice(relay.reply);
            xwing::check_public_key(pk, wipe.0).map_err(|_| ABANDONED)?;
        }
        if !main { relay.send(&attempt, 2, hello)?; }
        let origin = identity.origin.as_str();
        let trust = hub_setup::write_trust(origin, &identity.trust, trust).ok_or(NOT_READY)?;
        let endpoint = Endpoint { origin, trust };
        let secret = ShareSecret::generate(relay.entropy).map_err(|_| NO_ENTROPY)?;
        match side {
            PeerSide::Main(checkpoint, suite) => {
                // Suite 2 collections emit the agile 17-element `PairStart` (`V2_ONLY`);
                // legacy Suite 1 collections (`min_suite == 1`) keep canonical 15-element
                // `PairStart` so existing Suite 1 joiners remain compatible while Suite 2
                // joiners (`join_start_agile(..., V2_ONLY)`) strictly refuse downgrade.
                let start = match suite {
                    Suite::V2 => write_start_agile(
                        &codec, own, peer, &endpoint, &checkpoint,
                        (SupportedSuites::V2_ONLY, SupportedSuites::V2_ONLY), start_buf,
                    ),
                    Suite::V1 => write_start(&codec, own, peer, &endpoint, &checkpoint, start_buf),
                }.map_err(|_| ABANDONED)?;
                let start_len = start.len();
                relay.send(&attempt, 3, start)?;
                let commitment = read_hash(relay, &attempt, 4)?;
                let (committed, share) = secret.answer(start, commitment);
                send_hash(relay, &attempt, 5, &share)?;
                let peer_share = read_hash(relay, &attempt, 6)?;
                (committed, start_len, checkpoint, suite, peer_share)
            }
            PeerSide::Join => {
                let len = relay.read(&attempt, 3, start_buf)?;
                let start = &start_buf[..len];
                // Public-beta joiners require agile 17-element Suite 2 `PairStart`
                // and refuse any stripped legacy downgrade or Suite 1 selection.
                let joined = join_start_agile(&codec, start, peer, own, &endpoint, SupportedSuites::V2_ONLY)
                    .map_err(|_| ABANDONED)?;
                if joined.selected_suite != Suite::V2 || joined.checkpoint.collection != *relay.link.collection {
                    return Err(ABANDONED);
                }
                let (committed, digest) = secret.commit(start, relay.reply).map_err(|_| ABANDONED)?;
                send_hash(relay, &attempt, 4, &digest)?;
                let peer_share = read_hash(relay, &attempt, 5)?;
                (committed, len, joined.checkpoint, joined.selected_suite, peer_share)
            }
        }
    };
    let start = &start_buf[..start_len];
    let (confirmation, encoded, share) = committed.compare(&codec, start, &peer_share, rest)
        .map_err(|_| ABANDONED)?;
    let len = encoded.len();
    // Send step 6 BEFORE allocating `transcript` on heap so zero 3.6 KiB buffer
    // sits on the ESP32-C3 heap during any TLS handshake in `compare()`.
    if !main { send_hash(relay, &attempt, 6, &share)?; }
    let mut transcript = Bytes::try_new(cap).ok_or(NOT_READY)?;
    transcript.as_mut().get_mut(..len).ok_or(NOT_READY)?.copy_from_slice(encoded);
    Ok(Compared {
        attempt, checkpoint, selected_suite, confirmation, began: relay.began,
        transcript: Some(transcript), len, cap,
    })
}

#[inline(never)]
pub(super) fn confirm(
    board: &mut Board<'_>, frame: &mut Frame, joined: &mut dyn OnlinePorts, floor: Option<&Floor>,
    identity: &DeviceCredentials, compared: &mut Compared, role: Role, cancelled: &dyn Fn() -> Option<Interruption>,
) -> SetupResult<Proofs> {
    let mut entropy = hub_entropy::open(joined).map_err(|_| NO_ENTROPY)?;
    let mut clock = HubClock(board.monotonic_clock());
    let collection = compared.checkpoint.collection;
    let attempt = compared.attempt;
    let began = compared.began;
    board.with_reader_io(|panel, _| panel.with_parse(|scratch| {
        let scratch = WipeSlice(scratch);
        let (body, rest) = scratch.0.split_first_chunk_mut::<MESSAGE_BODY>().ok_or(NOT_READY)?;
        let (roster, rest) = rest.split_first_chunk_mut::<ROSTER_ROOM>().ok_or(NOT_READY)?;
        let (buffers, reply) = rest.split_first_chunk_mut::<WORK_ROOM>().ok_or(NOT_READY)?;
        let (tx_buf, work) = buffers.split_first_chunk_mut::<MAX_TRANSCRIPT_V2>().ok_or(NOT_READY)?;
        let tx_len = compared.transcript().len();
        if tx_len == 0 || tx_len > tx_buf.len() {
            return Err(ABANDONED);
        }
        tx_buf[..tx_len].copy_from_slice(compared.transcript());
        // Drop the 3.6 KiB heap transcript BEFORE TLS handshakes in steps 7..10,
        // and restore it from lent scratch only after TLS closes.
        compared.release_transcript();
        let result = update_https::with_hub_https(frame, floor, |http| {
            let link = SignedLink { http, clock: &mut clock, credentials: identity, collection: &collection, began: None };
            let mut relay = Relay {
                link, entropy: &mut entropy, body, reply, roster, began, cancelled,
                joining: role == Role::Joiner,
            };
            let result = confirmations(&mut relay, identity, &attempt, &compared.confirmation, &tx_buf[..tx_len], role, work);
            relay.cancel_on_back(&attempt, result)
        });
        let proofs = result?;
        compared.restore_transcript(&tx_buf[..tx_len])?;
        Ok(proofs)
    })).map_err(|_| NOT_READY)?.map_err(|_| NOT_READY)?
}

#[inline(never)]
pub(super) fn cancel(
    board: &mut Board<'_>, frame: &mut Frame, joined: &mut dyn OnlinePorts, floor: Option<&Floor>,
    identity: &DeviceCredentials, collection: &Hash, attempt: &Id,
) -> SetupResult<()> {
    let mut entropy = hub_entropy::open(joined).map_err(|_| NO_ENTROPY)?;
    let mut clock = HubClock(board.monotonic_clock());
    let mut bytes = [0; Body::OVERHEAD + 18];
    let mut request = PairingRequest::Cancel(attempt).body(&mut bytes).map_err(|_| ABANDONED)?;
    let mut reply = [0; 1];
    update_https::with_hub_https(frame, floor, |http| {
        let mut link = SignedLink { http, clock: &mut clock, credentials: identity,
            collection, began: None };
        let len = link.call(&mut request, &mut reply, &mut entropy).map_err(notice)?;
        if reply[..len] == [0xf6] { Ok(()) } else { Err(ABANDONED) }
    })
}

pub(super) struct Publication<'a> {
    pub(super) compared: &'a mut Compared,
    pub(super) proofs: &'a Proofs,
    pub(super) core: Hash,
}

/// Read `Piece::Staged` (`<= 13,061 B`) and `Piece::Wrap(0)` (`<= 1,408 B`) from
/// `newt-hub.nhr` directly into `work` (`16,384 B`) using `roster_scratch`
/// (`>= PART + SECTOR`) with zero heap allocation across TLS.
fn load_staged_from_card<'w>(
    io: &newt_native_io::UiIo,
    facts: &mut StateFacts,
    collection: &Hash,
    expected_kept: Option<bool>,
    work: &'w mut [u8],
    roster_scratch: &mut [u8],
) -> Option<(&'w [u8], &'w [u8])> {
    let (part, rest) = roster_scratch.split_first_chunk_mut::<PART>()?;
    let sector = rest.first_chunk_mut::<SECTOR>()?;
    let mut roster_work = roster_state::Work { part, sector };
    let mut native = io.port();
    let mut file = RecordFile::roster(&mut native, facts, FIRMWARE_STATE)?;
    let RosterRead::Roster(stored) = roster_state::read(&mut file, &HubWire, collection, &mut roster_work) else {
        return None;
    };
    let Roster::Known(chain) = stored.roster() else { return None; };
    match (chain.role(), expected_kept) {
        (roster_state::Role::Staged, Some(false) | None)
        | (roster_state::Role::Kept, Some(true) | None) => {}
        _ => return None,
    }
    let (signed_buf, rest) = work.split_first_chunk_mut::<MAX_SUCCESSOR_V2>()?;
    let wrap_buf = rest.first_chunk_mut::<MAX_WRAP>()?;
    let signed_len = {
        let piece = roster_state::piece::<_, HubWire>(&mut file, &stored, Piece::Staged, &mut roster_work)?;
        signed_buf.get_mut(..piece.len())?.copy_from_slice(piece);
        piece.len()
    };
    let wrap_len = {
        let piece = roster_state::piece::<_, HubWire>(&mut file, &stored, Piece::Wrap(0), &mut roster_work)?;
        wrap_buf.get_mut(..piece.len())?.copy_from_slice(piece);
        piece.len()
    };
    Some((&signed_buf[..signed_len], &wrap_buf[..wrap_len]))
}

#[inline(never)]
pub(super) fn publish(
    board: &mut Board<'_>, frame: &mut Frame, joined: &mut dyn OnlinePorts, floor: Option<&Floor>,
    facts: &mut StateFacts, identity: &DeviceCredentials, publication: Publication<'_>,
) -> SetupResult<Hash> {
    let mut entropy = hub_entropy::open(joined).map_err(|_| NO_ENTROPY)?;
    let mut clock = HubClock(board.monotonic_clock());
    let collection = publication.compared.checkpoint.collection;
    let attempt = publication.compared.attempt;
    let began = publication.compared.began;
    board.with_reader_io(|panel, io| panel.with_parse(|scratch| {
        let scratch = WipeSlice(scratch);
        let (body, rest) = scratch.0.split_first_chunk_mut::<MESSAGE_BODY>().ok_or(NOT_READY)?;
        let (roster, rest) = rest.split_first_chunk_mut::<ROSTER_ROOM>().ok_or(NOT_READY)?;
        let (work, reply) = rest.split_first_chunk_mut::<WORK_ROOM>().ok_or(NOT_READY)?;
        // Build & sign Step 11 Evidence into lent scratch and drop the 3.6 KiB
        // heap transcript BEFORE entering `with_hub_https` (zero heap across TLS).
        let evidence_len = {
            let codec = Codec::new(&V1Bounds, SdkP256::point);
            let Proofs { confirmations, possession } = publication.proofs;
            let (attestation, evidence) = work.split_at_mut_checked(MAX_MESSAGE).ok_or(NOT_READY)?;
            let attestation = write_attestation(
                &codec, publication.compared.transcript(), confirmations.each_ref(), possession.each_ref(),
                attestation,
            ).map_err(|_| ADD_UNCONFIRMED)?;
            let evidence = Evidence::write(&codec, attestation, &publication.core, |digest| {
                ecdsa::sign::<SdkP256>(&identity.secrets.signing, digest, &mut entropy)
                    .map_err(|_| newt_hub_protocol::device::Error::Mismatch)
            }, evidence).map_err(|_| ADD_UNCONFIRMED)?;
            evidence.len()
        };
        publication.compared.release_transcript();
        update_https::with_hub_https(frame, floor, |http| {
            let link = SignedLink { http, clock: &mut clock, credentials: identity, collection: &collection, began: None };
            let mut relay = Relay {
                link, entropy: &mut entropy, body, reply, roster, began, cancelled: &|| None, joining: false,
            };
            // The successor is already staged on SD and can be published on the next add.
            relay.send(&attempt, 11, &work[MAX_MESSAGE..MAX_MESSAGE + evidence_len])
                .map_err(|error| if error == WRONG_HUB { error } else { ADD_UNCONFIRMED })?;
            // Step 11 is done; reuse `work` (`16,384 B`) to hold the SD-staged
            // successor + wrap (`<= 14,469 B`) with zero heap allocation across TLS.
            let (signed, wrap) = load_staged_from_card(io, facts, &collection, Some(false), work, relay.reply)
                .ok_or(ADD_UNCONFIRMED)?;
            publish_signed(&mut relay, identity, &collection, signed, wrap)
        })
    })).map_err(|_| NOT_READY)?.map_err(|_| NOT_READY)?
}

// Historical pages may precede a suite upgrade. Enforce the floor at the
// checkpoint the caller intends to use, and again after a staged advance.
fn replay_meets_floor(state: &VerifiedRoster, floor: Suite) -> bool {
    state.suite() >= floor && state.min_suite() >= floor
}

fn checked_page<'a>(p256: P256, reply: &'a [u8], error: &'static [u8])
    -> SetupResult<roster_client::ChainPage<'a>>
{
    let page = roster_client::chain_page(p256, reply).map_err(|_| error)?;
    if page.remaining() > 1 { Err(error) } else { Ok(page) }
}

fn replay_page<'a>(
    p256: P256, reply: &'a [u8], collection: &Hash, cursor: &mut Option<Hash>,
    slot: &mut Option<VerifiedRoster>, error: &'static [u8],
    on_genesis: impl FnOnce(&[u8], &VerifiedRoster) -> SetupResult<()>,
) -> SetupResult<(bool, Option<SignedSuccessor<'a>>)> {
    let mut page = checked_page(p256, reply, error)?;
    if page.genesis.is_some() != cursor.is_none() {
        return Err(error);
    }
    if let Some(genesis) = page.genesis {
        VerifiedRoster::genesis_into(slot, p256, collection, genesis).map_err(|_| error)?;
        on_genesis(genesis, slot.as_ref().ok_or(error)?)?;
        *cursor = Some(*collection);
    }
    let successor = page.next().transpose().map_err(|_| error)?;
    if let Some(successor) = &successor {
        let state = slot.as_mut().ok_or(error)?;
        state.advance_signed(successor).map_err(|_| error)?;
        *cursor = Some(state.checkpoint().head);
    }
    Ok((page.has_more, successor))
}

/// Before starting another Add or Removal, check that a kept signed successor
/// reached the Hub. Uses paginated `RosterRead(limit = 1)` and reads the kept
/// successor/wrap from SD only if the Hub lacks the saved head (zero heap).
/// Returns `Ok(true)` if the SD fallback path ran, `Ok(false)` if the first
/// Hub check confirmed the head without touching SD.
#[inline(never)]
pub(super) fn confirm_kept(
    board: &mut Board<'_>, frame: &mut Frame, joined: &mut dyn OnlinePorts, floor: Option<&Floor>,
    facts: &mut StateFacts, identity: &DeviceCredentials, min_suite: Suite, checkpoint: &Checkpoint,
) -> SetupResult<bool> {
    let mut entropy = hub_entropy::open(joined).map_err(|_| NO_ENTROPY)?;
    let collection = &checkpoint.collection;
    online(board, frame, floor, &mut entropy, identity, collection, &|| None, |relay, io, work| {
        let p256 = P256::of::<SdkP256>();
        let mut read_card = false;
        match relay.read_roster_page(p256, Some(&checkpoint.head), ADD_UNCONFIRMED)? {
            Ok(mut page) => {
                if page.genesis.is_some() || page.next().is_some() || page.has_more {
                    return Err(ADD_UNCONFIRMED);
                }
                return Ok(read_card);
            }
            Err(HubFailure::Status(403, _)) => {}
            Err(error) => return Err(notice(error)),
        }
        if checkpoint.version == 0 || checkpoint.version > 10 {
            return Err(ADD_UNCONFIRMED);
        }
        let (signed, wrap) = load_staged_from_card(io, facts, collection, Some(true), work, relay.reply)
            .ok_or(ADD_UNCONFIRMED)?;
        read_card = true;
        let mut after: Option<Hash> = None;
        let mut has_more = false;
        let mut authority = None;
        let already_on_hub = {
            let Relay { link, entropy, body, reply, roster, .. } = relay;
            with_lent(&mut **roster, |slot| {
                for _ in 0..=checkpoint.version {
                    let mut req = roster_client::read_page(after.as_ref(), 1, body).map_err(|_| ADD_UNCONFIRMED)?;
                    let len = link.call(&mut req, reply, entropy).map_err(|error| match error {
                        HubFailure::Status(403, _) => ADD_UNCONFIRMED,
                        other => notice(other),
                    })?;
                    let (more, successor) = replay_page(
                        p256, reply.get(..len).ok_or(ADD_UNCONFIRMED)?, collection,
                        &mut after, slot, ADD_UNCONFIRMED, |genesis, _| {
                            authority = HubWire.authority(genesis);
                            Ok(())
                        },
                    )?;
                    has_more = more;
                    if let Some(successor) = successor {
                        let state = slot.as_ref().ok_or(ADD_UNCONFIRMED)?;
                        authority = HubWire.successor(successor.encoded()).and_then(|body| HubWire.authority(body));
                        if state.checkpoint().version > checkpoint.version {
                            return Err(ADD_UNCONFIRMED);
                        }
                        if state.checkpoint().version == checkpoint.version {
                            if state.checkpoint() != *checkpoint
                                || has_more
                                || !replay_meets_floor(state, min_suite)
                            {
                                return Err(ADD_UNCONFIRMED);
                            }
                            return Ok(true);
                        }
                    }
                    if !has_more {
                        break;
                    }
                }
                let state = slot.as_mut().ok_or(ADD_UNCONFIRMED)?;
                if has_more
                    || state.checkpoint().version + 1 != checkpoint.version
                    || authority != Some(identity.device)
                    || !replay_meets_floor(state, min_suite)
                {
                    return Err(ADD_UNCONFIRMED);
                }
                state.advance_in_place(signed).map_err(|_| ADD_UNCONFIRMED)?;
                if !replay_meets_floor(state, min_suite)
                    || state.checkpoint().head != checkpoint.head
                {
                    return Err(ADD_UNCONFIRMED);
                }
                Ok(false)
            }).ok_or(NOT_READY)??
        };
        if already_on_hub {
            return Ok(read_card);
        }
        let head = publish_signed(relay, identity, collection, signed, wrap)?;
        if head == checkpoint.head {
            Ok(read_card)
        } else {
            Err(ADD_UNCONFIRMED)
        }
    })
}

/// A later boot confirms an exact staged add from the signed chain (paginated
/// `limit = 1`), or re-sends that exact add from SD until the Hub confirms it.
#[inline(never)]
pub(super) fn recover_add(
    board: &mut Board<'_>, frame: &mut Frame, joined: &mut dyn OnlinePorts, floor: Option<&Floor>,
    facts: &mut StateFacts, identity: &DeviceCredentials, min_suite: Suite, checkpoint: &Checkpoint,
) -> SetupResult<Hash> {
    let mut entropy = hub_entropy::open(joined).map_err(|_| NO_ENTROPY)?;
    let collection = &checkpoint.collection;
    online(board, frame, floor, &mut entropy, identity, collection, &|| None, |relay, io, work| {
        let (signed, wrap) = load_staged_from_card(io, facts, collection, Some(false), work, relay.reply)
            .ok_or(ADD_UNCONFIRMED)?;
        let staged_body = HubWire.successor(signed).ok_or(ADD_UNCONFIRMED)?;
        let (staged_suite, staged_min) = HubWire.suites(staged_body).ok_or(ADD_UNCONFIRMED)?;
        if staged_suite < min_suite || staged_min < min_suite {
            return Err(ADD_UNCONFIRMED);
        }
        let staged_head = sha256(staged_body);
        let p256 = P256::of::<SdkP256>();
        let mut page = match relay.read_roster_page(p256, Some(&checkpoint.head), ADD_UNCONFIRMED)? {
            Ok(page) => page,
            Err(HubFailure::Status(403, _)) => return Err(ADD_UNCONFIRMED),
            Err(other) => return Err(notice(other)),
        };
        if page.genesis.is_some() { return Err(ADD_UNCONFIRMED); }
        if let Some(successor) = page.next() {
            let successor = successor.map_err(|_| ADD_UNCONFIRMED)?;
            return if successor.encoded() == signed { Ok(staged_head) } else { Err(ADD_UNCONFIRMED) };
        }
        let head = publish_signed(relay, identity, collection, signed, wrap)?;
        if head == staged_head { Ok(staged_head) } else { Err(ADD_UNCONFIRMED) }
    })
}

#[inline(never)]
fn publish_signed(
    relay: &mut Relay<'_, '_, impl TryCryptoRng>, identity: &DeviceCredentials, collection: &Hash,
    signed: &[u8], wrap: &[u8],
) -> SetupResult<Hash> {
    let mut request = relay::commit(P256::of::<SdkP256>(), signed, &[wrap], relay.body)
        .map_err(|_| ADD_UNCONFIRMED)?;
    let digest = *request.digest();
    let sent = relay.link.call(&mut request, relay.reply, relay.entropy);
    let len = match sent {
        Ok(len) => len,
        Err(_) => {
            let mut status = relay::commit_status(&digest, relay.body).map_err(|_| ADD_UNCONFIRMED)?;
            relay.link.call(&mut status, relay.reply, relay.entropy).map_err(|_| ADD_UNCONFIRMED)?
        }
    };
    let service = Service { origin: identity.origin.as_str(), grant: &identity.grant, collection };
    match service.outcome(&relay.reply[..len], Operation::RosterCommit, &digest) {
        Ok(client::Outcome::Committed(head)) => Ok(head),
        _ => Err(ADD_UNCONFIRMED),
    }
}

pub(super) struct Enrolled {
    pub(super) checkpoint: Checkpoint,
    pub(super) core: Hash,
    pub(super) keys: CollectionKeys,
    pub(super) suite: Suite,
    pub(super) min_suite: Suite,
    pub(super) reserved: NetworkEntropy<Reserve>,
}

pub(super) struct JoinAttempt {
    pub(super) attempt: Hash,
    pub(super) relay_id: Id,
    pub(super) checkpoint: Checkpoint,
    pub(super) began: u32,
}

/// Read the staged `Piece::Join` record from SD into `frame` BEFORE TLS opens,
/// verify its digest against `attempt.attempt`, extract the Suite 2 peer
/// descriptors (`main`, `joiner`) into lent scratch, and compute/encode step 10
/// possession proof — leaving ZERO transcript bytes on heap across TLS.
#[inline(never)]
#[expect(clippy::too_many_arguments, reason = "explicit split framebuffer slices")]
fn prepare_join_from_card(
    io: &newt_native_io::UiIo,
    facts: &mut StateFacts,
    identity: &DeviceCredentials,
    entropy: &mut NetworkEntropy<impl TryCryptoRng>,
    attempt: &JoinAttempt,
    proof: Option<&Possession>,
    frame: &mut Frame,
    main_desc: &mut [u8; DESCRIPTOR_BYTES_V2],
    joiner_desc: &mut [u8; DESCRIPTOR_BYTES_V2],
    proof_out: &mut [u8; 133],
) -> SetupResult<(Suite, usize, usize, usize)> {
    let frame_wipe = WipeSlice(frame);
    let (join_buf, rest) = frame_wipe.0.split_first_chunk_mut::<MAX_JOIN_RECORD_V2>().ok_or(NOT_READY)?;
    let (part, rest) = rest.split_first_chunk_mut::<PART>().ok_or(NOT_READY)?;
    let (sector, prehash_scratch) = rest.split_first_chunk_mut::<SECTOR>().ok_or(NOT_READY)?;
    let join_len = {
        let mut work = roster_state::Work { part, sector };
        let mut native = io.port();
        let mut file = RecordFile::roster(&mut native, facts, FIRMWARE_STATE).ok_or(UNCONFIRMED)?;
        let RosterRead::Roster(stored) = roster_state::read(&mut file, &HubWire, &attempt.checkpoint.collection, &mut work) else {
            return Err(UNCONFIRMED);
        };
        let piece = roster_state::piece::<_, HubWire>(&mut file, &stored, Piece::Staged, &mut work)
            .ok_or(UNCONFIRMED)?;
        let held = sha256(piece);
        if !matches!(
            newt_core::hub_scope::pairing(Some(&attempt.attempt), stored.roster(), Some(&held)),
            newt_core::hub_scope::Pairing::Continue,
        ) {
            return Err(UNCONFIRMED);
        }
        join_buf.get_mut(..piece.len()).ok_or(UNCONFIRMED)?.copy_from_slice(piece);
        piece.len()
    };
    let (_, transcript) = roster_state::join_transcript(&join_buf[..join_len]).ok_or(UNCONFIRMED)?;
    let codec = Codec::new(&V1Bounds, SdkP256::point);
    let start = read_start(&codec, transcript)?;
    let (selected_suite, agile) = pair_start_suites(start).map_err(|_| UNCONFIRMED)?;
    // Public-beta joiners require agile Suite 2 PairStart and refuse downgrade.
    if agile.is_none() || selected_suite != Suite::V2 {
        return Err(UNCONFIRMED);
    }
    let main = peer(&codec, &start, Role::Inviter)?.encoded();
    let joiner = peer(&codec, &start, Role::Joiner)?.encoded();
    main_desc.get_mut(..main.len()).ok_or(UNCONFIRMED)?.copy_from_slice(main);
    joiner_desc.get_mut(..joiner.len()).ok_or(UNCONFIRMED)?.copy_from_slice(joiner);
    let generated;
    let proof = match proof {
        Some(proof) => proof,
        None => {
            generated = possession(identity, entropy, Role::Joiner, transcript, prehash_scratch)?;
            &generated
        }
    };
    let proof_len = proof.encode(proof_out).map_err(|_| UNCONFIRMED)?.len();
    Ok((selected_suite, main.len(), joiner.len(), proof_len))
}

/// Complete step 10, walk the Hub's roster via paginated `RosterRead(limit = 1)`
/// into lent `panel.with_parse` scratch (ZERO heap for transcript/genesis/heads/body!),
/// close TLS, open the Suite 2 wrap with `reply` ML-KEM scratch, and adopt
/// directly into `newt-hub.nhr`.
#[inline(never)]
pub(super) fn enroll(
    board: &mut Board<'_>, frame: &mut Frame, joined: &mut dyn OnlinePorts, floor: Option<&Floor>,
    facts: &mut StateFacts, identity: &DeviceCredentials, attempt: &JoinAttempt,
    proof: Option<&Possession>, cancelled: &dyn Fn() -> Option<Interruption>,
) -> SetupResult<Enrolled> {
    let mut entropy = hub_entropy::open(joined).map_err(|_| NO_ENTROPY)?;
    let collection = &attempt.checkpoint.collection;
    let mut clock = HubClock(board.monotonic_clock());
    board.with_reader_io(|panel, io| panel.with_parse(|scratch| {
        let scratch = WipeSlice(scratch);
        let (body, rest) = scratch.0.split_first_chunk_mut::<ENROLL_BODY>().ok_or(NOT_READY)?;
        let (roster_room, rest) = rest.split_first_chunk_mut::<ROSTER_ROOM>().ok_or(NOT_READY)?;
        let (reply, work) = rest.split_first_chunk_mut::<REPLY_ROOM>().ok_or(NOT_READY)?;
        let (genesis_buf, rest) = work.split_first_chunk_mut::<MAX_GENESIS_V2>().ok_or(NOT_READY)?;
        let (heads_raw, rest) = rest.split_first_chunk_mut::<ENROLL_HEADS>().ok_or(NOT_READY)?;
        let (heads, []) = heads_raw.as_chunks_mut::<32>() else { return Err(NOT_READY); };
        let (body_buf, rest) = rest.split_first_chunk_mut::<MAX_BODY_V2>().ok_or(NOT_READY)?;
        let (main_desc_buf, rest) = rest.split_first_chunk_mut::<DESCRIPTOR_BYTES_V2>().ok_or(NOT_READY)?;
        let (joiner_desc_buf, rest) = rest.split_first_chunk_mut::<DESCRIPTOR_BYTES_V2>().ok_or(NOT_READY)?;
        let wrap_buf = rest.first_chunk_mut::<MAX_WRAP>().ok_or(NOT_READY)?;

        // Phase 0 (TLS CLOSED, `frame` FREE): load `Piece::Join` from SD, verify
        // digest, extract Suite 2 peer descriptors & step 10 proof, zeroize `frame`.
        let mut proof_bytes = [0u8; 133];
        let (selected_suite, main_len, joiner_len, proof_len) = prepare_join_from_card(
            io, facts, identity, &mut entropy, attempt, proof, frame,
            main_desc_buf, joiner_desc_buf, &mut proof_bytes,
        )?;
        let main_desc = &main_desc_buf[..main_len];
        let joiner_desc = &joiner_desc_buf[..joiner_len];

        with_lent(roster_room, |slot| {
            // Phase 1 (TLS active only inside individual `SignedLink::post` calls):
            // send step 10, walk paginated roster, and fetch the enrollment wrap.
            let fetched = update_https::with_hub_https(frame, floor, |http| {
                let link = SignedLink { http, clock: &mut clock, credentials: identity, collection, began: Some(attempt.began) };
                let mut env = EnrollLink { link, entropy: &mut entropy, body, reply, began: attempt.began, cancelled };
                match env.send_step10(&attempt.relay_id, &proof_bytes[..proof_len]) {
                    Ok(()) => {}
                    // Main can commit and close the relay after a write whose reply we lost.
                    Err(reason) if reason == PEER_ENDED => {}
                    Err(error) => return Err(enrollment_notice(error)),
                }
                fetch_enrollment(
                    &mut env, identity, attempt, selected_suite, main_desc, joiner_desc,
                    slot, genesis_buf, heads, body_buf, wrap_buf,
                )
            })?;
            // Phase 2 (TLS CLOSED, `frame` FREE): open the Suite 2 wrap over
            // `reply` (`>= 17,951 B`) ML-KEM scratch and persist verified roster to SD.
            let state = slot.as_ref().ok_or(UNCONFIRMED)?;
            let wrap = wrap_buf.get(..fetched.wrap_len).ok_or(UNCONFIRMED)?;
            let verified_wrap = EnrollmentWrap::verify(state, state, &identity.device, wrap)
                .map_err(|_| UNCONFIRMED)?;
            if verified_wrap.suite().map_err(|_| UNCONFIRMED)? < fetched.selected_suite {
                return Err(UNCONFIRMED);
            }
            let keys = {
                let xwing_wipe = WipeSlice(reply);
                verified_wrap.open_with_scratch(&identity.secrets.wrap, xwing_wipe.0)
                    .map_err(|_| UNCONFIRMED)?
            };
            let count = usize::try_from(fetched.checkpoint.version).map_err(|_| UNCONFIRMED)?;
            if !adopt_enrollment_on_card(
                io, facts, &fetched.checkpoint.collection,
                &genesis_buf[..fetched.genesis_len],
                &heads[..count],
                &body_buf[..fetched.body_len],
                fetched.epoch_start,
                frame,
            ) {
                return Err(UNCONFIRMED);
            }
            let reserved = Reserve::sample(&mut entropy)?;
            Ok(Enrolled {
                checkpoint: fetched.checkpoint,
                core: fetched.core,
                keys,
                suite: state.suite(),
                min_suite: state.min_suite(),
                reserved,
            })
        }).ok_or(NOT_READY)?
    })).map_err(|_| NOT_READY)?.map_err(|_| NOT_READY)?
}

struct EnrollLink<'a, 'frame, R> {
    link: SignedLink<'a, 'frame>,
    entropy: &'a mut NetworkEntropy<R>,
    body: &'a mut [u8; ENROLL_BODY],
    reply: &'a mut [u8; REPLY_ROOM],
    began: u32,
    cancelled: &'a dyn Fn() -> Option<Interruption>,
}

impl<R: TryCryptoRng> EnrollLink<'_, '_, R> {
    #[inline(never)]
    fn send_step10(&mut self, attempt: &Id, bytes: &[u8]) -> SetupResult<()> {
        let mut retries = RELAY_RETRIES;
        let mut body = PairingRequest::Relay { attempt, step: 10, message: Some(bytes) }
            .body(self.body).map_err(|_| ABANDONED)?;
        loop {
            check_attempt(self.cancelled, self.began, self.link.clock)?;
            let result = self.link.call(&mut body, self.reply, self.entropy);
            if result.is_err() {
                check_attempt(self.cancelled, self.began, self.link.clock)?;
            }
            match result {
                Ok(len) if self.reply[..len] == [0xf6] => return Ok(()),
                Ok(_) => return Err(ABANDONED),
                Err(HubFailure::Deadline | HubFailure::Connect | HubFailure::Closed | HubFailure::Transport)
                    if retries > 0 =>
                {
                    retries -= 1;
                    app_power::delay_ms(RELAY_WAIT_MS.min(remaining(self.began, self.link.clock.millis())));
                }
                Err(HubFailure::Status(403, _) | HubFailure::ChallengeRefused) => return Err(PEER_ENDED),
                Err(error) => return Err(notice(error)),
            }
        }
    }
}

struct FetchedEnrollment {
    checkpoint: Checkpoint,
    core: Hash,
    selected_suite: Suite,
    genesis_len: usize,
    body_len: usize,
    wrap_len: usize,
    epoch_start: u8,
}

fn enrollment_notice(error: &'static [u8]) -> &'static [u8] {
    // Once we try to send step 10, Back or expiry only stops our wait.
    if error == CANCELLED || error == EXPIRED { UNCONFIRMED } else { error }
}

#[inline(never)]
#[expect(clippy::too_many_arguments, reason = "explicit split framebuffer slices")]
fn fetch_enrollment(
    env: &mut EnrollLink<'_, '_, impl TryCryptoRng>,
    identity: &DeviceCredentials,
    attempt: &JoinAttempt,
    selected_suite: Suite,
    main_desc: &[u8],
    joiner_desc: &[u8],
    slot: &mut Option<VerifiedRoster>,
    genesis_buf: &mut [u8; MAX_GENESIS_V2],
    heads: &mut [Hash],
    body_buf: &mut [u8; MAX_BODY_V2],
    wrap_buf: &mut [u8; MAX_WRAP],
) -> SetupResult<FetchedEnrollment> {
    let p256 = P256::of::<SdkP256>();
    let at = attempt.checkpoint;

    let mut after: Option<Hash> = None;
    let mut genesis_len = 0usize;
    let mut at_body_len = 0usize;
    let mut epoch_start = 0u8;
    let mut index = 0usize;
    let mut expected_core: Option<Hash> = None;
    let mut enrolled: Option<(Hash, usize)> = None;

    for _ in 0..=usize::from(VERSIONS) {
        let len = loop {
            check_attempt(env.cancelled, env.began, env.link.clock).map_err(enrollment_notice)?;
            let mut req = roster_client::read_page(after.as_ref(), 1, env.body).map_err(|_| NOT_READY)?;
            match env.link.call(&mut req, env.reply, env.entropy) {
                Ok(len) => break len,
                Err(HubFailure::Status(403, _)) if after.is_none() => app_power::delay_ms(RELAY_WAIT_MS),
                Err(HubFailure::Status(403, _)) => return Err(UNCONFIRMED),
                Err(HubFailure::ChallengeRefused) => return Err(PEER_ENDED),
                Err(error) => return Err(notice(error)),
            }
        };
        let has_more = {
            let previous_epoch = slot.as_ref().map_or(0, |state| state.checkpoint().epoch);
            let (has_more, successor) = replay_page(
                p256, env.reply.get(..len).ok_or(UNCONFIRMED)?, &at.collection,
                &mut after, slot, UNCONFIRMED, |genesis, state| {
                    genesis_len = genesis.len();
                    genesis_buf.get_mut(..genesis_len).ok_or(UNCONFIRMED)?.copy_from_slice(genesis);
                    if at.version == 0 {
                        if state.checkpoint() != at
                            || state.suite() != selected_suite
                            || !replay_meets_floor(state, selected_suite)
                            || !state.lists(main_desc).map_err(|_| UNCONFIRMED)?
                        {
                            return Err(UNCONFIRMED);
                        }
                        expected_core = Some(sha256(
                            state.add_core_with_parent(genesis, joiner_desc, body_buf)
                                .map_err(|_| UNCONFIRMED)?,
                        ));
                    }
                    Ok(())
                },
            )?;
            if let Some(successor) = successor {
                let state = slot.as_ref().ok_or(UNCONFIRMED)?;
                if state.checkpoint().epoch != previous_epoch {
                    let body = HubWire.successor(successor.encoded()).and_then(|body| HubWire.body(body))
                        .ok_or(UNCONFIRMED)?;
                    if !matches!(body.kind, 2 | 8) {
                        return Err(UNCONFIRMED);
                    }
                    epoch_start = u8::try_from(state.checkpoint().version).map_err(|_| UNCONFIRMED)?;
                }
                let head = state.checkpoint().head;
                *heads.get_mut(index).ok_or(UNCONFIRMED)? = head;
                index += 1;
                let succ_body = HubWire.successor(successor.encoded()).ok_or(UNCONFIRMED)?;
                if let Some(expected) = expected_core.take() {
                    // Equivalent to `enrollment_matches_agile` without placing a second
                    // 2.5 KiB `VerifiedRoster` on the stack: pre-checked `at` suite,
                    // `min_suite`, `lists(main)`, and `add_core_with_parent`; now verify
                    // the post-advance suite, `min_suite`, and exact `core_hash`.
                    if state.suite() != selected_suite
                        || !replay_meets_floor(state, selected_suite)
                        || state.core_hash() != Some(expected)
                    {
                        return Err(UNCONFIRMED);
                    }
                    body_buf.get_mut(..succ_body.len()).ok_or(UNCONFIRMED)?.copy_from_slice(succ_body);
                    enrolled = Some((expected, succ_body.len()));
                    break;
                } else if state.checkpoint() == at {
                    // Keep `at`'s exact `SignedBody` CBOR for `add_core_with_parent` once `page` drops.
                    body_buf.get_mut(..succ_body.len()).ok_or(UNCONFIRMED)?.copy_from_slice(succ_body);
                    at_body_len = succ_body.len();
                }
            }
            has_more
        };
        if at_body_len != 0 && expected_core.is_none() {
            let state = slot.as_ref().ok_or(UNCONFIRMED)?;
            if state.suite() != selected_suite
                || !replay_meets_floor(state, selected_suite)
                || !state.lists(main_desc).map_err(|_| UNCONFIRMED)?
            {
                return Err(UNCONFIRMED);
            }
            // `page` is dropped so `env.reply` (`>= 17,951 B >= MAX_BODY_V2`) is free.
            expected_core = Some(sha256(
                state.add_core_with_parent(&body_buf[..at_body_len], joiner_desc, env.reply)
                    .map_err(|_| UNCONFIRMED)?,
            ));
        }
        if !has_more {
            break;
        }
    }

    let state = slot.as_ref().ok_or(UNCONFIRMED)?;
    let (core, body_len) = enrolled.ok_or(UNCONFIRMED)?;
    let checkpoint = state.checkpoint();
    let mut request = relay::read_wrap(&checkpoint.head, &identity.device, env.body)
        .map_err(|_| UNCONFIRMED)?;
    let wrap_reply = env.reply.get_mut(..MAX_WRAP).ok_or(NOT_READY)?;
    let len = env.link.call(&mut request, wrap_reply, env.entropy).map_err(notice)?;
    let wrap = relay::wrap(&wrap_reply[..len]).map_err(|_| UNCONFIRMED)?.ok_or(UNCONFIRMED)?;
    let wrap_len = wrap.len();
    wrap_buf.get_mut(..wrap_len).ok_or(NOT_READY)?.copy_from_slice(wrap);
    Ok(FetchedEnrollment {
        checkpoint,
        core,
        selected_suite,
        genesis_len,
        body_len,
        wrap_len,
        epoch_start,
    })
}

#[inline(never)]
#[expect(clippy::too_many_arguments, reason = "explicit borrowed roster adoption buffers")]
fn adopt_enrollment_on_card(
    io: &newt_native_io::UiIo,
    facts: &mut StateFacts,
    collection: &Hash,
    genesis: &[u8],
    heads: &[Hash],
    body: &[u8],
    epoch_start: u8,
    scratch: &mut [u8],
) -> bool {
    let Some((part, rest)) = scratch.split_first_chunk_mut::<PART>() else { return false; };
    let Some(sector) = rest.first_chunk_mut::<SECTOR>() else { return false; };
    let mut work = roster_state::Work { part, sector };
    let mut native = io.port();
    let Some(mut file) = RecordFile::roster(&mut native, facts, FIRMWARE_STATE) else { return false; };
    let RosterRead::Roster(stored) = roster_state::read(&mut file, &HubWire, collection, &mut work) else {
        return false;
    };
    crate::update_state::adopt_enrollment_on_file(
        &mut file, stored, &mut work, collection, Some(genesis), 0, heads, body, epoch_start,
    ) && !newt_native_io::close_lost()
}

#[inline(never)]
fn confirmations(
    relay: &mut Relay<'_, '_, impl TryCryptoRng>, identity: &DeviceCredentials,
    attempt: &Id, confirmation: &Comparison, transcript: &[u8], role: Role,
    scratch: &mut [u8],
) -> SetupResult<Proofs> {
    let ours = confirmation.confirm(role, transcript, scratch).map_err(|_| ABANDONED)?;
    let main = role == Role::Inviter;
    if main { send_hash(relay, attempt, 7, &ours)?; }
    let other = read_hash(relay, attempt, if main { 8 } else { 7 })?;
    if !confirmation.matches(role.opposite(), transcript, &other, scratch)
        .map_err(|_| ABANDONED)? { return Err(ABANDONED); }
    if !main { send_hash(relay, attempt, 8, &ours)?; }

    let codec = Codec::new(&V1Bounds, SdkP256::point);
    let start = read_start(&codec, transcript)?;
    let peer = peer(&codec, &start, role.opposite())?;
    let mut bytes = [0; 133];
    let own = possession(identity, relay.entropy, role, transcript, scratch)?;
    if main {
        let bytes = own.encode(&mut bytes).map_err(|_| ABANDONED)?;
        relay.send(attempt, 9, bytes)?;
    }
    let len = relay.read(attempt, if main { 10 } else { 9 }, &mut bytes)?;
    let proof = Possession::decode(&bytes[..len]).map_err(|_| ABANDONED)?;
    if !proof.verify::<SdkP256>(&peer, role.opposite(), transcript, scratch)
        .map_err(|_| ABANDONED)? { return Err(ABANDONED); }
    // The joiner saves its checkpoint and transcript before its step 10
    // releases the authority to publish. Confirmation alone cannot enroll it.
    let (confirmations, possession) = if main { ([ours, other], [own, proof]) }
        else { ([other, ours], [proof, own]) };
    Ok(Proofs { confirmations, possession })
}

pub(super) fn compared_start<'a>(codec: &Codec<'_>, compared: &'a Compared) -> SetupResult<View<'a>> {
    read_start(codec, compared.transcript())
}

fn read_start<'a>(codec: &Codec<'_>, transcript: &'a [u8]) -> SetupResult<View<'a>> {
    let transcript = codec.decode(Form::Transcript, transcript).map_err(|_| ABANDONED)?;
    let start = transcript.field(0).map_err(|_| ABANDONED)?.encoded();
    codec.decode(Form::PairStart, start).map_err(|_| ABANDONED)
}

fn peer<'a>(codec: &Codec<'_>, start: &View<'a>, role: Role) -> SetupResult<View<'a>> {
    let name = if role == Role::Inviter { Name::PeerA } else { Name::PeerB };
    codec.decode(Form::Device, start.named(name).map_err(|_| ABANDONED)?.encoded())
        .map_err(|_| ABANDONED)
}

#[inline(never)]
fn possession(
    identity: &DeviceCredentials, entropy: &mut NetworkEntropy<impl TryCryptoRng>,
    role: Role, transcript: &[u8], scratch: &mut [u8],
) -> SetupResult<Possession> {
    let signing = PossessionKey::Signing.prehash(role, transcript, scratch).map_err(|_| ABANDONED)?;
    let signing = ecdsa::sign::<SdkP256>(&identity.secrets.signing, &signing, entropy)
        .map_err(|_| ABANDONED)?;
    let service = PossessionKey::Service.prehash(role, transcript, scratch).map_err(|_| ABANDONED)?;
    let service = ecdsa::sign::<SdkP256>(&identity.secrets.service, &service, entropy)
        .map_err(|_| ABANDONED)?;
    Ok(Possession { signing, service })
}

#[inline(never)]
fn read_hash(relay: &mut Relay<'_, '_, impl TryCryptoRng>, attempt: &Id, step: u64) -> SetupResult<Hash> {
    let mut bytes = [0; 34];
    let len = relay.read(attempt, step, &mut bytes)?;
    let [0x58, 0x20, value @ ..] = &bytes[..len] else { return Err(ABANDONED) };
    value.try_into().map_err(|_| ABANDONED)
}

#[inline(never)]
fn send_hash(
    relay: &mut Relay<'_, '_, impl TryCryptoRng>, attempt: &Id, step: u64, value: &Hash,
) -> SetupResult<()> {
    let mut bytes = [0; 34];
    let mut out = Encoder::new(&mut bytes);
    out.bytes(value).map_err(|_| ABANDONED)?;
    relay.send(attempt, step, out.finish())
}
