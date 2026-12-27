// SPDX-License-Identifier: MIT
//! Focused Suite 2 (X-Wing 0x647a + AES-256-GCM) host tests:
//! - Paginated `RosterRead(limit = 1)` walking multi-successor Suite 2 chains
//!   (> 24 KiB aggregate) inside the 24 KiB `REPLY` budget, plus fail-closed
//!   refusal on empty `has_more = 1` loops and `> 1` item pages.
//! - Deferred `open_epoch` (after TLS closes) for Suite 2 rotation wraps,
//!   strict Suite 1 downgrade refusal when `min_suite >= 2`, and read-only
//!   Suite 1 compatibility when `min_suite == 1`.
//! - `SuiteCardJournal` monotonic `(suite, min_suite)` persistence, cold-boot
//!   restore, and downgrade refusal.
//! - Paper Recovery Backup Suite 2 X-Wing keypair derivation (`ENTRY_LEN == 110`,
//!   `"newt-hub-recovery-xwing-v2"`).
//! - `Removal::new_with_parent` + `assemble_commit` + `publish_from_card` via
//!   `NHC2`.

use super::*;
use core::result::Result as StdResult;
use newt_core::hub_cutover::{self as cutover_journal, Inventory, MAX_PACKAGE, Phase, Work as CutoverWork};
use newt_core::hub_roster_state as roster_state;
use newt_hub_protocol::{
    Encoder,
    backup::{Backup, ENTRY_LEN, RECOVERY_XWING_V2_INFO},
    crypto::{
        NetworkEntropy, TryCryptoRng, TryRng, hkdf_sha256, open_wrap_v2, seal_wrap_v2, sha256,
        xwing,
    },
    device::{
        activation::Journal as _,
        credentials::{CollectionKeys, DeviceCredentials, DeviceSecrets, Trust},
        seal::{CUTOVER_RECORD, open_cutover_key, seal_cutover_key},
    },
    ecdsa,
    merkle::Frontier,
    roster::{
        Checkpoint, MAX_ROTATION_WRAP_V2, P256, VerifiedRoster, encode_device, encode_genesis,
        signed_successor,
    },
    wire::{Codec, Suite, V1Bounds},
};
use newt_native_storage::{
    hub_journal::HubJournalFile,
    hub_loan,
    hub_one_book::{
        self, Card as OneBookCard, Link, Outcome as PassOutcome, PendingEpoch,
        removal::{self, Removal},
    },
    hub_records::RecordFile,
    hub_store::{CardJournal, JournalSuite, SuiteCardJournal},
    hub_wire::{HubWire, Sha256 as WireSha256},
};
use zeroize::Zeroizing;

const TEST_ORIGIN: &str = "https://hub.example.com";
const MAX_BODY_V2: usize = 14_336;
const MAX_GENESIS_V2: usize = 1_408;

#[derive(Clone, Copy)]
struct DetRng(u64);
impl TryRng for DetRng {
    type Error = core::convert::Infallible;
    fn try_next_u32(&mut self) -> StdResult<u32, Self::Error> {
        Ok(self.try_next_u64()? as u32)
    }
    fn try_next_u64(&mut self) -> StdResult<u64, Self::Error> {
        let mut x = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        self.0 = x;
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        Ok(x ^ (x >> 31))
    }
    fn try_fill_bytes(&mut self, dst: &mut [u8]) -> StdResult<(), Self::Error> {
        for chunk in dst.chunks_mut(8) {
            let v = self.try_next_u64()?.to_le_bytes();
            chunk.copy_from_slice(&v[..chunk.len()]);
        }
        Ok(())
    }
}
impl TryCryptoRng for DetRng {}

fn rng(seed: u64) -> NetworkEntropy<DetRng> {
    NetworkEntropy::from_ready_source(DetRng(seed))
}

fn synthetic_point(tag: u8, kind: u8) -> [u8; 65] {
    let mut pt = [0u8; 65];
    pt[0] = 0x04;
    pt[1] = tag;
    pt[2] = kind;
    pt[64] = tag.wrapping_mul(7).wrapping_add(kind);
    pt
}

struct Suite2Device {
    id: [u8; 16],
    grant: [u8; 16],
    signing: [u8; 32],
    signing_pub: [u8; 65],
    service: [u8; 32],
    service_pub: [u8; 65],
    wrap_seed: [u8; 32],
    wrap_pk: [u8; xwing::PK_LEN],
}

impl Suite2Device {
    fn new(tag: u8) -> Self {
        let mut id = [0u8; 16];
        id[0] = tag;
        id[15] = 0xa0 + tag;
        let mut grant = [0u8; 16];
        grant[0] = tag;
        grant[15] = 0xb0 + tag;
        let mut signing = [0u8; 32];
        signing[31] = tag;
        signing[0] = 0x11;
        let mut service = [0u8; 32];
        service[31] = tag;
        service[0] = 0x22;
        let mut wrap_seed = [0u8; 32];
        wrap_seed[31] = tag;
        wrap_seed[0] = 0x33;
        let signing_pub = synthetic_point(tag, 1);
        let service_pub = synthetic_point(tag, 2);
        let mut scratch = vec![0u8; xwing::SCRATCH_MIN_RAW];
        let wrap_pk = xwing::public_key(&wrap_seed, &mut scratch).unwrap();
        Self { id, grant, signing, signing_pub, service, service_pub, wrap_seed, wrap_pk }
    }

    fn descriptor(&self, role: u8) -> Vec<u8> {
        let codec = Codec::new(&V1Bounds, |_| Ok(true));
        let mut out = vec![0u8; 1_400];
        encode_device(
            &codec,
            &self.id,
            role,
            &self.signing_pub,
            &self.service_pub,
            &self.wrap_pk,
            &mut out,
        )
        .unwrap()
        .to_vec()
    }

    fn credentials(&self, checkpoint: Checkpoint, id_key: [u8; 32], content_key: [u8; 32]) -> DeviceCredentials {
        let mut creds = DeviceCredentials::new(
            TEST_ORIGIN,
            Trust::Pin([9; 32]),
            self.id,
            self.grant,
            DeviceSecrets {
                signing: Zeroizing::new(self.signing),
                service: Zeroizing::new(self.service),
                wrap: Zeroizing::new(self.wrap_seed),
            },
            checkpoint,
        )
        .unwrap();
        creds.keys = Some(CollectionKeys {
            id: Zeroizing::new(id_key),
            content: Zeroizing::new(content_key),
        });
        creds
    }
}

struct Suite2Chain {
    genesis: Vec<u8>,
    steps: Vec<(Vec<u8>, [u8; 32], Vec<Vec<u8>>)>,
    roster: VerifiedRoster,
    last_body_or_genesis: Vec<u8>,
}

impl Suite2Chain {
    fn new(founder: &Suite2Device) -> Self {
        let codec = Codec::new(&V1Bounds, |_| Ok(true));
        let initial = founder.descriptor(1);
        let mut gen_buf = [0u8; MAX_GENESIS_V2];
        let genesis = encode_genesis(&codec, Suite::V2, Suite::V2, &initial, &mut gen_buf)
            .unwrap()
            .to_vec();
        let collection = sha256(&genesis);
        let roster = VerifiedRoster::genesis(P256::of::<Issued>(), &collection, &genesis).unwrap();
        assert_eq!(roster.suite(), Suite::V2);
        assert_eq!(roster.min_suite(), Suite::V2);
        Self { last_body_or_genesis: genesis.clone(), genesis, steps: Vec::new(), roster }
    }

    fn add_device(
        &mut self,
        founder: &Suite2Device,
        joiner: &Suite2Device,
        id_key: &[u8; 32],
        content_key: &[u8; 32],
        seed: u64,
    ) {
        let desc = joiner.descriptor(2);
        let mut scratch = vec![0u8; xwing::SCRATCH_MIN_RAW];
        let mut body_buf = vec![0u8; MAX_BODY_V2];
        let mut wrap_buf = [0u8; MAX_ROTATION_WRAP_V2];
        let mut ent = rng(seed);
        let added = self
            .roster
            .add_device_with_parent(
                &self.last_body_or_genesis,
                &desc,
                &mut ent,
                (id_key, content_key),
                &mut scratch,
                (&mut body_buf, &mut wrap_buf),
            )
            .unwrap();
        let sig = ecdsa::sign::<Issued>(&founder.signing, &sha256(added.body), &mut ent).unwrap();
        let mut signed_buf = vec![0u8; MAX_BODY_V2 + 128];
        let signed = signed_successor(added.body, &sig, &mut signed_buf).unwrap().to_vec();
        Issued::issue(founder.signing_pub, &signed);
        let body_bytes = added.body.to_vec();
        let wrap_bytes = added.wrap.to_vec();
        self.roster.advance_in_place(&signed).unwrap();
        let head = self.roster.checkpoint().head;
        self.last_body_or_genesis = body_bytes;
        self.steps.push((signed, head, vec![wrap_bytes]));
    }
}

/// Extract the 3rd item (payload) from a 4-element signed Hub request CBOR array
/// `[grant(16), challenge(32), payload, sig(64)]`.
fn signed_request_payload(body: &[u8]) -> &[u8] {
    assert_eq!(body[0], 0x84, "expected 4-element signed request");
    assert_eq!(body[1], 0x50);
    assert_eq!(&body[18..20], &[0x58, 0x20]);
    assert_eq!(&body[body.len() - 66..body.len() - 64], &[0x58, 0x40]);
    &body[52..body.len() - 66]
}

/// Parse paginated `/v1/roster/read` payload: `[after_or_null, limit]`.
fn parse_roster_read_request(body: &[u8]) -> (Option<[u8; 32]>, usize) {
    let payload = signed_request_payload(body);
    assert_eq!(payload[0], 0x82, "expected [after, limit] paginated RosterRead");
    let (after, rest) = if payload[1] == 0xf6 {
        (None, &payload[2..])
    } else {
        assert_eq!(&payload[1..3], &[0x58, 0x20]);
        let h: [u8; 32] = payload[3..35].try_into().unwrap();
        (Some(h), &payload[35..])
    };
    assert_eq!(rest.len(), 1);
    let limit = usize::from(rest[0]);
    (after, limit)
}

enum PageFault {
    None,
    EmptyHasMore,
    ExtraItem,
}

struct PaginatedMockHub {
    genesis: Vec<u8>,
    steps: Vec<(Vec<u8>, [u8; 32], Vec<Vec<u8>>)>,
    roster_pages: usize,
    max_reply_len: usize,
    fault: PageFault,
    live_wrap: Option<Vec<u8>>,
}

impl PaginatedMockHub {
    fn from_chain(chain: &Suite2Chain) -> Self {
        Self {
            genesis: chain.genesis.clone(),
            steps: chain.steps.clone(),
            roster_pages: 0,
            max_reply_len: 0,
            fault: PageFault::None,
            live_wrap: None,
        }
    }

    fn heads(&self) -> Vec<[u8; 32]> {
        let mut h = vec![sha256(&self.genesis)];
        for (_, head, _) in &self.steps {
            h.push(*head);
        }
        h
    }
}

impl Link for PaginatedMockHub {
    type Failure = Option<u16>;

    fn post(&mut self, path: &str, body: &[u8], reply: &mut [u8]) -> StdResult<usize, Self::Failure> {
        match path {
            "/v1/challenge" => {
                let mut enc = Encoder::new(reply);
                enc.array(1).unwrap();
                enc.bytes(&[0xc4; 32]).unwrap();
                Ok(enc.finish().len())
            }
            "/v1/roster/read" => {
                self.roster_pages += 1;
                let (after, limit) = parse_roster_read_request(body);
                assert_eq!(limit, 1, "firmware RosterRead must request limit=1");

                let mut out = Encoder::new(reply);
                match self.fault {
                    PageFault::EmptyHasMore => {
                        out.array(3).unwrap();
                        if after.is_none() {
                            out.raw(&self.genesis).unwrap();
                        } else {
                            out.null().unwrap();
                        }
                        out.array(0).unwrap();
                        out.uint(1).unwrap();
                    }
                    PageFault::ExtraItem => {
                        assert!(self.steps.len() >= 2);
                        out.array(3).unwrap();
                        out.raw(&self.genesis).unwrap();
                        out.array(2).unwrap();
                        out.raw(&self.steps[0].0).unwrap();
                        out.raw(&self.steps[1].0).unwrap();
                        out.uint(0).unwrap();
                    }
                    PageFault::None => {
                        let heads = self.heads();
                        let start = match after {
                            None => 0,
                            Some(h) => heads.iter().position(|x| *x == h).ok_or(Some(403u16))?,
                        };
                        let remaining = self.steps.len() - start;
                        let take = remaining.min(limit);
                        let has_more = u64::from(start + take < self.steps.len());
                        out.array(3).unwrap();
                        if after.is_none() {
                            out.raw(&self.genesis).unwrap();
                        } else {
                            out.null().unwrap();
                        }
                        out.array(take).unwrap();
                        for (succ, _, _) in &self.steps[start..start + take] {
                            out.raw(succ).unwrap();
                        }
                        out.uint(has_more).unwrap();
                    }
                }
                let n = out.finish().len();
                self.max_reply_len = self.max_reply_len.max(n);
                Ok(n)
            }
            "/v1/record/read" => {
                let mut out = Encoder::new(reply);
                out.null().unwrap();
                Ok(out.finish().len())
            }
            "/v1/manifest/proof" => {
                let mut out = Encoder::new(reply);
                out.array(3).unwrap();
                out.uint(0).unwrap();
                out.null().unwrap();
                out.null().unwrap();
                Ok(out.finish().len())
            }
            "/v1/wrap/read" => {
                let wrap = self.live_wrap.as_ref().ok_or(Some(404u16))?;
                reply[..wrap.len()].copy_from_slice(wrap);
                Ok(wrap.len())
            }
            _ => Err(Some(404)),
        }
    }

    fn status(failure: &Self::Failure) -> Option<u16> {
        *failure
    }
    fn contacted(&self) -> bool {
        true
    }
}

#[test]
fn paginated_roster_read_walks_multi_successor_suite2_chain_over_24kib_inside_reply_budget() {
    let founder = Suite2Device::new(1);
    let id_key = [0x51; 32];
    let content_key = [0x62; 32];
    let mut chain = Suite2Chain::new(&founder);
    for i in 2u8..=7u8 {
        let peer = Suite2Device::new(i);
        chain.add_device(&founder, &peer, &id_key, &content_key, 100 + u64::from(i));
    }
    let aggregate_bytes: usize =
        chain.genesis.len() + chain.steps.iter().map(|(s, _, _)| s.len()).sum::<usize>();
    assert!(
        aggregate_bytes > hub_loan::REPLY,
        "test chain ({aggregate_bytes} B) must exceed single 24 KiB REPLY ({} B)",
        hub_loan::REPLY
    );

    let mut mock = PaginatedMockHub::from_chain(&chain);
    let creds = founder.credentials(
        Checkpoint {
            collection: sha256(&chain.genesis),
            version: 0,
            epoch: 0,
            head: sha256(&chain.genesis),
        },
        id_key,
        content_key,
    );
    let mut card = boot::Card::new();
    let digest = [0x77; 32];
    let mut frame = vec![0xffu8; newt_core::frame::FRAME_BYTES];
    let mut pending: Option<PendingEpoch> = None;
    let outcome = hub_loan::network(&mut frame, |room| {
        let mut c = OneBookCard { native: &mut card.fat, facts: &mut card.facts, state: STATE, lost: || false };
        let mut ready = hub_one_book::ready(&mut c, &creds.checkpoint.collection, &digest, room).unwrap();
        hub_one_book::run_reported_deferred::<_, _, Issued, _>(
            &mut mock,
            &mut c,
            &creds,
            Suite::V2,
            &digest,
            None,
            &mut ready,
            room,
            &mut rng(777),
            &mut || 0,
            &mut Default::default(),
            &mut pending,
        )
    })
    .unwrap();
    assert_eq!(outcome, PassOutcome::Desk(newt_core::hub_desk::Turn::Done(Ended::Current)));
    assert!(pending.is_none());
    assert_eq!(mock.roster_pages, 6, "6 successors must be fetched 1 per page");
    assert!(mock.max_reply_len <= hub_loan::REPLY);
}

#[test]
fn paginated_roster_read_refuses_empty_has_more_loop_and_oversized_page() {
    let founder = Suite2Device::new(1);
    let peer2 = Suite2Device::new(2);
    let peer3 = Suite2Device::new(3);
    let id_key = [0x51; 32];
    let content_key = [0x62; 32];
    let mut chain = Suite2Chain::new(&founder);
    chain.add_device(&founder, &peer2, &id_key, &content_key, 201);
    chain.add_device(&founder, &peer3, &id_key, &content_key, 202);
    let creds = founder.credentials(
        Checkpoint {
            collection: sha256(&chain.genesis),
            version: 0,
            epoch: 0,
            head: sha256(&chain.genesis),
        },
        id_key,
        content_key,
    );
    let digest = [0x78; 32];

    for (fault, label) in [(PageFault::EmptyHasMore, "empty has_more=1"), (PageFault::ExtraItem, ">1 item page")] {
        let mut mock = PaginatedMockHub::from_chain(&chain);
        mock.fault = fault;
        let mut card = boot::Card::new();
        let mut frame = vec![0xffu8; newt_core::frame::FRAME_BYTES];
        let mut pending: Option<PendingEpoch> = None;
        let outcome = hub_loan::network(&mut frame, |room| {
            let mut c = OneBookCard { native: &mut card.fat, facts: &mut card.facts, state: STATE, lost: || false };
            let mut ready = hub_one_book::ready(&mut c, &creds.checkpoint.collection, &digest, room).unwrap();
            hub_one_book::run_reported_deferred::<_, _, Issued, _>(
                &mut mock,
                &mut c,
                &creds,
                Suite::V2,
                &digest,
                None,
                &mut ready,
                room,
                &mut rng(888),
                &mut || 0,
                &mut Default::default(),
                &mut pending,
            )
        })
        .unwrap();
        assert_eq!(outcome, PassOutcome::Refused, "{label} must fail closed");
        assert_eq!(mock.roster_pages, 1, "{label} must stop immediately without looping");
    }
}

#[test]
fn suite2_min_suite_refuses_suite1_roster_and_suite1_wrap_while_v1_keeps_compatibility() {
    let mut hub_v1 = Hub::new(&["first-add"]);
    let reader_v1 = Newt::new(&hub_v1, 1);
    let digest = DIGEST;
    {
        let mut card = boot::Card::new();
        let mut frame = vec![0xffu8; newt_core::frame::FRAME_BYTES];
        let mut pending = None;
        let outcome = hub_loan::network(&mut frame, |room| {
            let mut c = OneBookCard { native: &mut card.fat, facts: &mut card.facts, state: STATE, lost: || false };
            let mut ready = hub_one_book::ready(&mut c, &reader_v1.credentials.checkpoint.collection, &digest, room).unwrap();
            let mut conn = Connection {
                hub: &mut hub_v1,
                contacted: false,
                calls: 0,
                cut_after_calls: None,
                refuse_connect: false,
            };
            hub_one_book::run_reported_deferred::<_, _, Issued, _>(
                &mut conn,
                &mut c,
                &reader_v1.credentials,
                Suite::V2,
                &digest,
                None,
                &mut ready,
                room,
                &mut rng(901),
                &mut || 0,
                &mut Default::default(),
                &mut pending,
            )
        })
        .unwrap();
        assert_eq!(outcome, PassOutcome::Refused, "min_suite=2 must refuse Suite 1 roster");
    }
    {
        let mut card = boot::Card::new();
        let mut frame = vec![0xffu8; newt_core::frame::FRAME_BYTES];
        let mut pending = None;
        let outcome = hub_loan::network(&mut frame, |room| {
            let mut c = OneBookCard { native: &mut card.fat, facts: &mut card.facts, state: STATE, lost: || false };
            let mut ready = hub_one_book::ready(&mut c, &reader_v1.credentials.checkpoint.collection, &digest, room).unwrap();
            let mut conn = Connection {
                hub: &mut hub_v1,
                contacted: false,
                calls: 0,
                cut_after_calls: None,
                refuse_connect: false,
            };
            hub_one_book::run_reported_deferred::<_, _, Issued, _>(
                &mut conn,
                &mut c,
                &reader_v1.credentials,
                Suite::V1,
                &digest,
                None,
                &mut ready,
                room,
                &mut rng(902),
                &mut || 0,
                &mut Default::default(),
                &mut pending,
            )
        })
        .unwrap();
        assert_eq!(outcome, PassOutcome::Desk(newt_core::hub_desk::Turn::Done(Ended::Current)));
    }

    // Deferred open_epoch succeeds for a genuine Suite 1 rotation wrap under min_suite == Suite::V1
    // and refuses that exact same valid Suite 1 wrap when min_suite == Suite::V2.
    let v1_founder = Suite2Device::new(31);
    let v1_peer = Suite2Device::new(32);
    let codec = Codec::new(&V1Bounds, |_| Ok(true));
    let v1_pk_founder = newt_hub_protocol::crypto::wrap_public(&v1_founder.wrap_seed);
    let v1_pk_peer = newt_hub_protocol::crypto::wrap_public(&v1_peer.wrap_seed);
    let mut d_buf = [0u8; 512];
    let v1_founder_desc = encode_device(
        &codec, &v1_founder.id, 1, &v1_founder.signing_pub, &v1_founder.service_pub, &v1_pk_founder, &mut d_buf,
    ).unwrap().to_vec();
    let v1_peer_desc = encode_device(
        &codec, &v1_peer.id, 2, &v1_peer.signing_pub, &v1_peer.service_pub, &v1_pk_peer, &mut d_buf,
    ).unwrap().to_vec();
    let mut g_buf = [0u8; 512];
    let v1_genesis = encode_genesis(&codec, Suite::V1, Suite::V1, &v1_founder_desc, &mut g_buf).unwrap().to_vec();
    let v1_col = sha256(&v1_genesis);
    let mut v1_roster = VerifiedRoster::genesis(P256::of::<Issued>(), &v1_col, &v1_genesis).unwrap();
    let mut body_buf = [0u8; 4096];
    let mut wrap_buf = [0u8; newt_hub_protocol::roster::MAX_ROTATION_WRAP];
    let mut ent = rng(904);
    let added_v1 = v1_roster.add_device(&v1_peer_desc, &mut ent, &ID_KEY, &CONTENT_KEY, &mut body_buf, &mut wrap_buf).unwrap();
    let add_sig = ecdsa::sign::<Issued>(&v1_founder.signing, &sha256(added_v1.body), &mut ent).unwrap();
    let mut signed_buf = [0u8; 4096];
    let signed_add = signed_successor(added_v1.body, &add_sig, &mut signed_buf).unwrap().to_vec();
    Issued::issue(v1_founder.signing_pub, &signed_add);
    v1_roster.advance_in_place(&signed_add).unwrap();
    let empty_root = Frontier::new().root();
    let mut manifest_buf = [0u8; 128];
    let mut enc = Encoder::new(&mut manifest_buf);
    empty_root.encode(&mut enc).unwrap();
    let manifest = enc.finish();
    let mut wraps = [[0u8; newt_hub_protocol::roster::MAX_ROTATION_WRAP]; 2];
    let rem = v1_roster
        .remove_device(&v1_peer.id, manifest, &mut ent, &ID_KEY, &[0x9a; 32], &mut body_buf, &mut wraps)
        .unwrap();
    let rem_sig = ecdsa::sign::<Issued>(&v1_founder.signing, &sha256(rem.body), &mut ent).unwrap();
    let signed_rem = signed_successor(rem.body, &rem_sig, &mut signed_buf).unwrap().to_vec();
    Issued::issue(v1_founder.signing_pub, &signed_rem);
    let v1_rot_wrap = rem.issued().next().unwrap().to_vec();
    v1_roster.advance_in_place(&signed_rem).unwrap();
    assert_eq!(v1_roster.checkpoint().epoch, 1);

    let v1_creds = v1_founder.credentials(
        Checkpoint { collection: v1_col, version: 0, epoch: 0, head: v1_col },
        ID_KEY,
        CONTENT_KEY,
    );
    for (enforce_suite, expect_ok) in [(Suite::V1, true), (Suite::V2, false)] {
        let mut mock_v1_rot = PaginatedMockHub {
            genesis: v1_genesis.clone(),
            steps: vec![
                (signed_add.clone(), sha256(WIRE.successor(&signed_add).unwrap()), vec![]),
                (signed_rem.clone(), sha256(WIRE.successor(&signed_rem).unwrap()), vec![v1_rot_wrap.clone()]),
            ],
            roster_pages: 0,
            max_reply_len: 0,
            fault: PageFault::None,
            live_wrap: Some(v1_rot_wrap.clone()),
        };
        let mut card_rot = boot::Card::new();
        let mut frame = vec![0xffu8; newt_core::frame::FRAME_BYTES];
        let mut pending_v1: Option<PendingEpoch> = None;
        let opened = hub_loan::network(&mut frame, |room| {
            let mut c = OneBookCard { native: &mut card_rot.fat, facts: &mut card_rot.facts, state: STATE, lost: || false };
            let mut ready = hub_one_book::ready(&mut c, &v1_col, &digest, room).unwrap();
            let out = hub_one_book::run_reported_deferred::<_, _, Issued, _>(
                &mut mock_v1_rot,
                &mut c,
                &v1_creds,
                Suite::V1,
                &digest,
                None,
                &mut ready,
                room,
                &mut rng(903),
                &mut || 0,
                &mut Default::default(),
                &mut pending_v1,
            );
            assert_eq!(out, PassOutcome::Rotation);
            let pending = pending_v1.take().expect("Suite 1 rotation must yield PendingEpoch");
            hub_one_book::open_epoch(&v1_creds, enforce_suite, pending, room)
        })
        .unwrap();
        if expect_ok {
            assert!(opened.is_ok(), "min_suite=1 must open valid classical Suite 1 wrap in open_epoch");
        } else {
            assert!(opened.is_err(), "min_suite=2 must refuse classical Suite 1 wrap in open_epoch");
        }
    }
}

#[test]
fn suite_card_journal_persists_monotonic_suite_and_refuses_downgrade_across_cold_boot() {
    let payload = [0x42u8; 96];
    let mut card = boot::Card::new();

    {
        let mut j = SuiteCardJournal::new(
            HubJournalFile::new(&mut card.fat, &mut card.facts, STATE).unwrap(),
            JournalSuite { suite: 2, min_suite: 2 },
        );
        assert_eq!(j.commit(&payload), newt_hub_protocol::device::activation::Saved::Saved);
    }
    card.boot();
    {
        let mut inner = CardJournal(HubJournalFile::new(&mut card.fat, &mut card.facts, STATE).unwrap());
        let mut out = [0u8; newt_hub_protocol::device::activation::MAX_JOURNAL];
        let (load, suite) = inner.load_with_suite(&mut out);
        assert_eq!(load, newt_hub_protocol::device::activation::JournalLoad::Loaded(payload.len()));
        assert_eq!(&out[..payload.len()], &payload);
        assert_eq!(suite, JournalSuite { suite: 2, min_suite: 2 });
    }
    {
        let mut j = SuiteCardJournal::new(
            HubJournalFile::new(&mut card.fat, &mut card.facts, STATE).unwrap(),
            JournalSuite { suite: 1, min_suite: 1 },
        );
        assert_ne!(
            j.commit(&payload),
            newt_hub_protocol::device::activation::Saved::Saved,
            "min_suite downgrade 2->1 must fail"
        );
    }
    card.boot();
    {
        let mut inner = CardJournal(HubJournalFile::new(&mut card.fat, &mut card.facts, STATE).unwrap());
        let mut out = [0u8; newt_hub_protocol::device::activation::MAX_JOURNAL];
        let (_, suite) = inner.load_with_suite(&mut out);
        assert_eq!(suite, JournalSuite { suite: 2, min_suite: 2 });
    }
}

#[test]
fn paper_recovery_backup_keeps_110_char_format_and_derives_suite2_xwing_keypair() {
    let secret = [0x3c; 32];
    let anchor_digest = [0xa7; 16];
    let backup = Backup::new(&secret, &anchor_digest);
    let printed = backup.encode();
    assert_eq!(printed.len(), ENTRY_LEN);
    assert_eq!(ENTRY_LEN, 110, "paper recovery code length must stay 110 chars");
    let decoded = Backup::decode(&*printed).unwrap();
    assert_eq!(decoded.secret(), &secret);
    assert_eq!(decoded.anchor_digest(), &anchor_digest);

    let mut expected_seed = [0u8; xwing::SEED_LEN];
    hkdf_sha256(None, &secret, RECOVERY_XWING_V2_INFO, &mut expected_seed).unwrap();
    let derived_seed = decoded.xwing_wrap_seed().unwrap();
    assert_eq!(&*derived_seed, &expected_seed);

    let mut scratch = vec![0u8; xwing::SCRATCH_MIN_RAW];
    let pk = decoded.xwing_wrap_public(&mut scratch).unwrap();
    assert!(xwing::check_public_key(&pk, &mut scratch).is_ok());

    let aad = [0x12u8; 40];
    let info = [0x34u8; 40];
    let plain = [0xab; 64];
    let mut buf = plain;
    let mut ent = rng(404);
    let sealed = seal_wrap_v2(&mut ent, &pk, &info, &aad, &mut buf, &mut scratch).unwrap();
    assert_ne!(buf, plain);
    open_wrap_v2(&derived_seed, &sealed.encapsulation, &info, &aad, &sealed.tag, &mut buf, &mut scratch).unwrap();
    assert_eq!(buf, plain);
}

#[test]
fn suite2_removal_assemble_commit_and_publish_from_card_round_trip() {
    let founder = Suite2Device::new(1);
    let victim = Suite2Device::new(2);
    let survivor = Suite2Device::new(3);
    let id_key = [0x51; 32];
    let content_key = [0x62; 32];
    let next_content_key = [0x73; 32];
    let sealing_key = [0x88; 32];

    let mut chain = Suite2Chain::new(&founder);
    chain.add_device(&founder, &victim, &id_key, &content_key, 501);
    chain.add_device(&founder, &survivor, &id_key, &content_key, 502);

    // Save the verified Suite 2 roster onto the card (so assemble_commit & publish_from_card read NHR2).
    let mut card = boot::Card::new();
    {
        let mut file = RecordFile::roster(&mut card.fat, &mut card.facts, STATE).unwrap();
        let mut work = roster_state::Work { part: &mut [0; roster_state::PART], sector: &mut [0; SECTOR] };
        let roster_state::Read::Roster(s0) =
            roster_state::read(&mut file, &HubWire, &chain.roster.checkpoint().collection, &mut work)
        else { panic!() };
        let c0 = roster_state::Change::begin(&HubWire, s0.roster(), &chain.genesis).unwrap();
        assert!(matches!(roster_state::save::<_, HubWire>(&mut file, &s0, &c0, work.sector), Saved::Saved(_)));
        let roster_state::Read::Roster(s1) =
            roster_state::read(&mut file, &HubWire, &chain.roster.checkpoint().collection, &mut work)
        else { panic!() };
        let heads: Vec<[u8; 32]> = chain.steps.iter().map(|(_, h, _)| *h).collect();
        let c1 = roster_state::Change::adopt(&HubWire, s1.roster(), &heads, &chain.last_body_or_genesis).unwrap();
        assert!(matches!(roster_state::save::<_, HubWire>(&mut file, &s1, &c1, work.sector), Saved::Saved(_)));
    }

    let mut plan_buf = vec![0u8; MAX_BODY_V2];
    let plan = Removal::new_with_parent(
        &chain.roster,
        &chain.last_body_or_genesis,
        victim.id,
        &mut plan_buf,
    )
    .unwrap();

    let founder_creds = founder.credentials(chain.roster.checkpoint(), id_key, content_key);
    let empty_root = Frontier::new().root();
    let inventory = Inventory { fence: [0x11; 32], root: empty_root.hash, count: 0 };
    let mut frame = vec![0xffu8; newt_core::frame::FRAME_BYTES];
    let mut out_and_scratch = vec![0u8; newt_core::frame::FRAME_BYTES];
    let mut ent = rng(503);
    let draft_len = {
        let mut c = OneBookCard { native: &mut card.fat, facts: &mut card.facts, state: STATE, lost: || false };
        removal::assemble_commit::<_, Issued, _>(
            &mut c,
            &founder_creds,
            Suite::V2,
            &plan,
            &inventory,
            &empty_root.hash,
            &next_content_key,
            &mut ent,
            &mut frame,
            &mut out_and_scratch,
        )
        .unwrap()
    };
    assert!(draft_len > 2_000 && draft_len <= MAX_PACKAGE);
    let draft_tag = removal::draft_tag(&sealing_key, &next_content_key, &out_and_scratch[..draft_len]);

    let mut key_record = [0u8; CUTOVER_RECORD];
    seal_cutover_key(
        &mut ent,
        &sealing_key,
        &chain.roster.checkpoint().collection,
        &plan.intent,
        &plan.core,
        &next_content_key,
        &mut key_record,
    )
    .unwrap();
    {
        let mut file = RecordFile::cutover(&mut card.fat, &mut card.facts, STATE).unwrap();
        let mut dummy_key = [0u8; CUTOVER_RECORD];
        let mut dummy_pkg = vec![0u8; MAX_PACKAGE];
        let mut work = CutoverWork {
            sector: frame.first_chunk_mut::<SECTOR>().unwrap(),
            key: &mut dummy_key,
            package: &mut dummy_pkg,
        };
        let empty = cutover_journal::read::<_, WireSha256>(&mut file, &mut work).unwrap();
        cutover_journal::prepare::<_, WireSha256>(&mut file, &empty, &plan.target, &key_record, work.sector)
            .held()
            .unwrap();
        let prepared = cutover_journal::read::<_, WireSha256>(&mut file, &mut work).unwrap();
        cutover_journal::save_draft::<_, WireSha256>(
            &mut file,
            &prepared,
            &out_and_scratch[..draft_len],
            &draft_tag,
            work.sector,
        )
        .held()
        .unwrap();
        let drafted = cutover_journal::read::<_, WireSha256>(&mut file, &mut work).unwrap();
        assert_eq!(drafted.phase(), Phase::Prepared(draft_len));
        let (offset, digest) =
            removal::draft_signature(P256::of::<Issued>(), &out_and_scratch[..draft_len], &plan).unwrap();
        let sig = ecdsa::sign::<Issued>(&founder.signing, &digest, &mut ent).unwrap();
        ISSUED.with(|issued| issued.borrow_mut().push((founder.signing_pub, digest, sig)));
        cutover_journal::sign::<_, WireSha256>(&mut file, &drafted, offset, &sig, work.sector)
            .held()
            .unwrap();
        let signed = cutover_journal::read::<_, WireSha256>(&mut file, &mut work).unwrap();
        assert_eq!(signed.phase(), Phase::Signed(draft_len));
    }

    struct CommitLink {
        collection: [u8; 32],
        committed: Option<Vec<u8>>,
        expected_head: Option<[u8; 32]>,
    }
    impl Link for CommitLink {
        type Failure = Option<u16>;
        fn post(&mut self, path: &str, body: &[u8], reply: &mut [u8]) -> StdResult<usize, Self::Failure> {
            match path {
                "/v1/challenge" => {
                    let mut enc = Encoder::new(reply);
                    enc.array(1).unwrap();
                    enc.bytes(&[0xc5; 32]).unwrap();
                    Ok(enc.finish().len())
                }
                "/v1/cutover/commit" => {
                    self.committed = Some(body.to_vec());
                    let grant = &body[2..18];
                    let payload = signed_request_payload(body);
                    let saved = newt_hub_protocol::client::cutover::SavedCommit::decode(P256::of::<Issued>(), payload).unwrap();
                    let head = saved.checkpoint().unwrap().head;
                    self.expected_head = Some(head);
                    let mut enc = Encoder::new(reply);
                    enc.array(10).unwrap();
                    enc.uint(32).unwrap();
                    enc.uint(1).unwrap();
                    enc.uint(1).unwrap();
                    enc.text(TEST_ORIGIN).unwrap();
                    enc.bytes(grant).unwrap();
                    enc.bytes(&self.collection).unwrap();
                    enc.uint(newt_hub_protocol::client::Operation::CutoverCommit as u64).unwrap();
                    enc.bytes(&sha256(payload)).unwrap();
                    enc.uint(1).unwrap();
                    enc.bytes(&head).unwrap();
                    Ok(enc.finish().len())
                }
                _ => Err(Some(404)),
            }
        }
        fn status(failure: &Self::Failure) -> Option<u16> {
            *failure
        }
        fn contacted(&self) -> bool {
            true
        }
    }

    let mut link = CommitLink {
        collection: chain.roster.checkpoint().collection,
        committed: None,
        expected_head: None,
    };
    let mut loan = vec![0u8; newt_core::frame::FRAME_BYTES];
    let mut c = OneBookCard { native: &mut card.fat, facts: &mut card.facts, state: STATE, lost: || false };
    let published = removal::publish_from_card::<_, _, Issued, _>(
        &mut link,
        &mut c,
        &founder_creds,
        Suite::V2,
        &sealing_key,
        &plan,
        draft_len,
        &mut loan,
        &mut rng(504),
    );
    assert_eq!(published, link.expected_head);
    assert!(published.is_some());
    assert!(link.committed.is_some());
    // After the roster advances, rebuild the removal from the saved package
    // and the lagging sealed checkpoint, as firmware does on a cold boot.
    use removal::{CutoverKind, upgrade::{SavedParent, plan_from_saved}};
    let mut recovered = None;
    for _ in 0..2 {
        card.boot();
        let mut sealed = [0; CUTOVER_RECORD];
        let mut package = vec![0; MAX_PACKAGE];
        let mut sector = [0; SECTOR];
        {
            let mut file = RecordFile::cutover(&mut card.fat, &mut card.facts, STATE).unwrap();
            let mut work = CutoverWork { sector: &mut sector, key: &mut sealed, package: &mut package };
            let stored = cutover_journal::read::<_, WireSha256>(&mut file, &mut work).unwrap();
            assert_eq!(stored.phase(), cutover_journal::Phase::Signed(draft_len));
        }
        let package = &package[..draft_len];
        let anchor = match recovered {
            None => SavedParent::Exact(plan.parent),
            Some(_) => SavedParent::Journal(founder_creds.checkpoint),
        };
        let rebuilt = plan_from_saved(
            P256::of::<Issued>(), package, anchor, plan.target, CutoverKind::Remove, &mut [0; 128],
        ).expect("rebuild removal at both durable checkpoints");
        assert_eq!((rebuilt.parent, rebuilt.core, rebuilt.intent), (plan.parent, plan.core, plan.intent));
        assert!(plan_from_saved(
            P256::of::<Issued>(), package, anchor, plan.target, CutoverKind::Upgrade, &mut [0; 128],
        ).is_none(), "an upgrade must reject a saved removal");
        let mut c = OneBookCard { native: &mut card.fat, facts: &mut card.facts, state: STATE, lost: || false };
        let (keys, suite, floor) = removal::upgrade::adopt_committed_cutover::<_, Issued>(
            &mut c, &founder_creds, &sealing_key, &rebuilt, draft_len, &published.unwrap(), Suite::V2, &mut loan,
        ).expect("committed removal must adopt its wrap on first run and after a cold boot");
        let at = keys.checkpoint();
        assert_eq!(at.head, published.unwrap());
        assert_eq!(at.epoch, plan.parent.epoch + 1);
        assert_eq!((suite, floor), (Suite::V2, Suite::V2));
        recovered = Some(at);
    }
    let mut key_copy = key_record;
    assert_eq!(
        *open_cutover_key(
            &sealing_key,
            &chain.roster.checkpoint().collection,
            &plan.intent,
            &plan.core,
            &mut key_copy
        )
        .unwrap(),
        next_content_key
    );
}

#[test]
fn second_suite2_removal_verifies_migrated_book_from_nhp_cache() {
    use newt_core::hub_cutover::{Frontier as CutoverFrontier, STATE_BYTES};
    use newt_hub_protocol::{
        client::{
            self, Binding, Operation, Position,
            cutover::{self, Source},
        },
        merkle::{Root as ProtoRoot, Row as ProtoRow},
        roster::MAX_ROTATION_WRAP_V2,
    };
    use newt_native_storage::hub_one_book::removal::{FrontierMac, PassCursor, Stage};

    let founder = Suite2Device::new(1);
    let peer2 = Suite2Device::new(2);
    let victim1 = Suite2Device::new(3);
    let victim2 = Suite2Device::new(4);
    let id_key = [0x51; 32];
    let content_key_0 = [0x62; 32];
    let content_key_1 = [0x73; 32];
    let content_key_2 = [0x84; 32];
    let mut chain = Suite2Chain::new(&founder);
    chain.add_device(&founder, &peer2, &id_key, &content_key_0, 701);
    chain.add_device(&founder, &victim1, &id_key, &content_key_0, 702);
    chain.add_device(&founder, &victim2, &id_key, &content_key_0, 703);

    let v3_at = chain.roster.checkpoint();
    let collection = v3_at.collection;
    let book = [0x44; 16];
    let prior_src = Source { book, revision: 1, digest: [0x11; 32] };

    // Build rotation 1 (removing `victim1`, leaving 3 Suite 2 devices -> signed
    // successor > 4,100 B, exceeding `PRIOR_SUCCESSOR = 2,395 B`) carrying one
    // migrated book whose replacement envelope uses `Binding::Migration`.
    let mut rot1_plan_buf = vec![0u8; MAX_BODY_V2];
    let rot1_plan = Removal::new_with_parent(
        &chain.roster,
        &chain.last_body_or_genesis,
        victim1.id,
        &mut rot1_plan_buf,
    )
    .unwrap();
    let locator = support::locator(12, 4, 2);
    let mut live_buf = [0u8; 1024];
    let migrated_live = client::seal_position(
        &mut rng(704),
        &content_key_1,
        &Position {
            book,
            revision: 2,
            predecessor: Some(prior_src.digest),
            locator: &locator,
            binding: Binding::Migration {
                parent: v3_at,
                target: Checkpoint { version: v3_at.version + 1, epoch: v3_at.epoch + 1, ..v3_at },
                core: rot1_plan.core,
            },
        },
        &mut live_buf,
    )
    .unwrap()
    .to_vec();
    let rep_digest = sha256(&migrated_live);
    let mut row_buf = [0u8; 128];
    let manifest_row = {
        let mut enc = Encoder::new(&mut row_buf);
        cutover::replacement(&mut enc, &prior_src, &rep_digest).unwrap();
        enc.finish().to_vec()
    };
    let prior_root = ProtoRoot { count: 1, hash: ProtoRow::manifest(&manifest_row).unwrap().hash() };
    let mut prior_manifest_buf = [0u8; 48];
    let prior_manifest_cbor = {
        let mut enc = Encoder::new(&mut prior_manifest_buf);
        prior_root.encode(&mut enc).unwrap();
        enc.finish().to_vec()
    };
    let mut manifest_page_buf = [0u8; 256];
    let manifest_page_reply = {
        let mut enc = Encoder::new(&mut manifest_page_buf);
        enc.array(2).unwrap();
        enc.array(1).unwrap();
        enc.raw(&manifest_row).unwrap();
        enc.array(0).unwrap();
        enc.finish().to_vec()
    };

    let mut rot1_body_buf = vec![0u8; MAX_BODY_V2];
    let mut rot1_wraps = vec![[0u8; MAX_ROTATION_WRAP_V2]; 8];
    let mut xwing_scratch = vec![0u8; xwing::SCRATCH_MIN_RAW];
    let mut ent = rng(705);
    let rot1_built = chain
        .roster
        .remove_device_with_parent(
            &chain.last_body_or_genesis,
            (&victim1.id, &prior_manifest_cbor),
            &mut ent,
            (&id_key, &content_key_1),
            &mut xwing_scratch,
            (&mut rot1_body_buf, &mut rot1_wraps),
        )
        .unwrap();
    let rot1_sig = ecdsa::sign::<Issued>(&founder.signing, &sha256(rot1_built.body), &mut ent).unwrap();
    let mut rot1_signed_buf = vec![0u8; MAX_BODY_V2 + 128];
    let rot1_signed = signed_successor(rot1_built.body, &rot1_sig, &mut rot1_signed_buf)
        .unwrap()
        .to_vec();
    assert!(
        rot1_signed.len() > 2_395,
        "3-device Suite 2 prior rotation ({} B) must exceed PRIOR_SUCCESSOR (2,395 B) so it lives in newt-hub.nhp",
        rot1_signed.len()
    );
    Issued::issue(founder.signing_pub, &rot1_signed);
    let rot1_body = rot1_built.body.to_vec();
    chain.roster.advance_in_place(&rot1_signed).unwrap();
    let rot1_at = chain.roster.checkpoint();
    chain.steps.push((rot1_signed.clone(), rot1_at.head, Vec::new()));
    chain.last_body_or_genesis = rot1_body.clone();

    // Now prepare rotation 2 (removing `victim2`) on epoch 1 with `migrated_live`
    // STILL carrying its epoch 1 `Binding::Migration` envelope (never rewritten!).
    let mut rot2_plan_buf = vec![0u8; MAX_BODY_V2];
    let rot2_plan = Removal::new_with_parent(
        &chain.roster,
        &chain.last_body_or_genesis,
        victim2.id,
        &mut rot2_plan_buf,
    )
    .unwrap();

    let mut card = boot::Card::new();
    {
        let mut file = RecordFile::roster(&mut card.fat, &mut card.facts, STATE).unwrap();
        let mut part = [0u8; roster_state::PART];
        let mut sector = [0u8; SECTOR];
        let mut work = roster_state::Work { part: &mut part, sector: &mut sector };
        fn apply<'a, N: newt_native_storage::Native>(
            file: &mut RecordFile<'_, N>,
            collection: &[u8; 32],
            work: &mut roster_state::Work<'_>,
            build: impl FnOnce(&roster_state::Roster) -> Option<roster_state::Change<'a>>,
        ) {
            let roster_state::Read::Roster(stored) = roster_state::read(file, &HubWire, collection, work) else { panic!() };
            let change = build(stored.roster()).unwrap();
            let newt_core::hub_slots::Saved::Saved(wrote) = roster_state::save::<_, HubWire>(file, &stored, &change, work.sector) else { panic!() };
            let roster_state::Read::Roster(again) = roster_state::read(file, &HubWire, collection, work) else { panic!() };
            assert!(again.holds(wrote));
        }
        apply(&mut file, &collection, &mut work, |from| roster_state::Change::begin(&HubWire, from, &chain.genesis));
        let pre_rot_heads = [chain.steps[0].1, chain.steps[1].1, chain.steps[2].1];
        let v3_body = HubWire.successor(&chain.steps[2].0).unwrap();
        apply(&mut file, &collection, &mut work, |from| roster_state::Change::adopt(&HubWire, from, &pre_rot_heads, v3_body));
        struct Accept<'a>(&'a [u8]);
        impl roster_state::VerifyRemoval for Accept<'_> {
            fn verify(&mut self, _: &roster_state::Chain, signed: &[u8]) -> bool {
                signed == self.0
            }
        }
        apply(&mut file, &collection, &mut work, |from| {
            roster_state::Change::rotate(&HubWire, from, &rot1_signed, &rot1_at.head, &mut Accept(&rot1_signed))
        });
    }

    let sources = vec![Source { book, revision: 2, digest: rep_digest }];
    let mut inv_frontier = Frontier::new();
    let mut inv_row = [0u8; 64];
    for s in &sources {
        let mut enc = Encoder::new(&mut inv_row);
        enc.array(3).unwrap();
        enc.bytes(&s.book).unwrap();
        enc.uint(u64::from(s.revision)).unwrap();
        enc.bytes(&s.digest).unwrap();
        inv_frontier.push(ProtoRow::inventory(enc.finish()).unwrap()).unwrap();
    }
    let inv_root = inv_frontier.root();
    let fence = [0xf2; 32];
    let expected_inv = Inventory { fence, root: inv_root.hash, count: inv_root.count };

    let mut package = vec![0u8; MAX_PACKAGE];
    let mut stored = {
        let mut file = RecordFile::cutover(&mut card.fat, &mut card.facts, STATE).unwrap();
        let mut key_buf = [0u8; CUTOVER_RECORD];
        let mut work = CutoverWork { sector: &mut [0; SECTOR], key: &mut key_buf, package: &mut package };
        let empty = cutover_journal::read::<_, WireSha256>(&mut file, &mut work).unwrap();
        cutover_journal::prepare::<_, WireSha256>(&mut file, &empty, &rot2_plan.target, &[0xaa; CUTOVER_RECORD], work.sector)
            .held()
            .unwrap();
        let mut prep = cutover_journal::read::<_, WireSha256>(&mut file, &mut work).unwrap();
        let mac = FrontierMac(&content_key_2);
        let mut f = CutoverFrontier::start(
            &mut prep,
            work.package.first_chunk_mut::<STATE_BYTES>().unwrap(),
            &expected_inv,
            &mac,
        )
        .unwrap();
        f.save::<_, WireSha256>(&mut file, work.sector).held().unwrap();
        cutover_journal::read::<_, WireSha256>(&mut file, &mut work).unwrap()
    };

    struct SecondRemovalHub {
        collection: [u8; 32],
        intent: [u8; 32],
        fence: [u8; 32],
        inv_root: ProtoRoot,
        steps: Vec<(Vec<u8>, [u8; 32])>,
        genesis: Vec<u8>,
        migrated_live: Vec<u8>,
        manifest_row: Vec<u8>,
        manifest_page_reply: Vec<u8>,
        staged_batches: usize,
    }
    impl Link for SecondRemovalHub {
        type Failure = Option<u16>;
        fn post(&mut self, path: &str, body: &[u8], reply: &mut [u8]) -> StdResult<usize, Self::Failure> {
            match path {
                "/v1/challenge" => {
                    let mut enc = Encoder::new(reply);
                    enc.array(1).unwrap();
                    enc.bytes(&[0xc6; 32]).unwrap();
                    Ok(enc.finish().len())
                }
                "/v1/mutation/status" => {
                    let grant = &body[2..18];
                    let inner = &body[52..body.len() - 66];
                    let req_digest = &inner[inner.len() - 32..];
                    let op_code = if inner[1] == 0x18 { u64::from(inner[2]) } else { u64::from(inner[1]) };
                    let mut enc = Encoder::new(reply);
                    enc.array(10).unwrap();
                    enc.uint(32).unwrap();
                    enc.uint(1).unwrap();
                    enc.uint(1).unwrap();
                    enc.text(TEST_ORIGIN).unwrap();
                    enc.bytes(grant).unwrap();
                    enc.bytes(&self.collection).unwrap();
                    enc.uint(op_code).unwrap();
                    enc.bytes(req_digest).unwrap();
                    enc.uint(3).unwrap();
                    enc.null().unwrap();
                    Ok(enc.finish().len())
                }
                "/v1/roster/read" => {
                    let (after, limit) = parse_roster_read_request(body);
                    assert_eq!(limit, 1);
                    let mut heads = vec![sha256(&self.genesis)];
                    heads.extend(self.steps.iter().map(|(_, h)| *h));
                    let start = match after {
                        None => 0,
                        Some(h) => heads.iter().position(|x| *x == h).ok_or(Some(404u16))?,
                    };
                    let take = (self.steps.len() - start).min(limit);
                    let has_more = u64::from(start + take < self.steps.len());
                    let mut enc = Encoder::new(reply);
                    enc.array(3).unwrap();
                    if after.is_none() {
                        enc.raw(&self.genesis).unwrap();
                    } else {
                        enc.null().unwrap();
                    }
                    enc.array(take).unwrap();
                    for (s, _) in &self.steps[start..start + take] {
                        enc.raw(s).unwrap();
                    }
                    enc.uint(has_more).unwrap();
                    Ok(enc.finish().len())
                }
                "/v1/manifest/page" => {
                    reply[..self.manifest_page_reply.len()].copy_from_slice(&self.manifest_page_reply);
                    Ok(self.manifest_page_reply.len())
                }
                "/v1/cutover/read_batch" => {
                    // `[ [[migrated_live, [manifest_row, 0, []]]], [] ]`
                    let mut enc = Encoder::new(reply);
                    enc.array(2).unwrap();
                    enc.array(1).unwrap();
                    enc.array(2).unwrap();
                    enc.raw(&self.migrated_live).unwrap();
                    enc.array(3).unwrap();
                    enc.raw(&self.manifest_row).unwrap();
                    enc.uint(0).unwrap();
                    enc.array(0).unwrap();
                    enc.array(0).unwrap();
                    Ok(enc.finish().len())
                }
                "/v1/cutover/stage_batch" => {
                    self.staged_batches += 1;
                    let grant = &body[2..18];
                    let payload = signed_request_payload(body);
                    // payload = `[intent (34 B), fence (34 B), [envelope]]` (1-element array -> 0x81)
                    let env_bytes = &payload[70..];
                    let env_digest = sha256(env_bytes);
                    let batch_id = sha256(&env_digest);
                    let mut enc = Encoder::new(reply);
                    enc.array(10).unwrap();
                    enc.uint(32).unwrap();
                    enc.uint(1).unwrap();
                    enc.uint(1).unwrap();
                    enc.text(TEST_ORIGIN).unwrap();
                    enc.bytes(grant).unwrap();
                    enc.bytes(&self.collection).unwrap();
                    enc.uint(Operation::CutoverStageBatch as u64).unwrap();
                    enc.bytes(&sha256(payload)).unwrap();
                    enc.uint(1).unwrap();
                    enc.bytes(&batch_id).unwrap();
                    Ok(enc.finish().len())
                }
                "/v1/cutover/begin_merkle" => {
                    let grant = &body[2..18];
                    let payload = signed_request_payload(body);
                    let mut enc = Encoder::new(reply);
                    enc.array(2).unwrap();
                    enc.array(10).unwrap();
                    enc.uint(32).unwrap();
                    enc.uint(1).unwrap();
                    enc.uint(1).unwrap();
                    enc.text(TEST_ORIGIN).unwrap();
                    enc.bytes(grant).unwrap();
                    enc.bytes(&self.collection).unwrap();
                    enc.uint(Operation::CutoverBeginMerkle as u64).unwrap();
                    enc.bytes(&sha256(payload)).unwrap();
                    enc.uint(1).unwrap();
                    enc.bytes(&self.intent).unwrap();
                    enc.array(2).unwrap();
                    enc.bytes(&self.fence).unwrap();
                    self.inv_root.encode(&mut enc).unwrap();
                    Ok(enc.finish().len())
                }
                _ => Err(Some(404)),
            }
        }
        fn status(failure: &Self::Failure) -> Option<u16> {
            *failure
        }
        fn contacted(&self) -> bool {
            true
        }
    }

    let founder_creds = founder.credentials(rot1_at, id_key, content_key_1);
    let mut link = SecondRemovalHub {
        collection,
        intent: rot2_plan.intent,
        fence,
        inv_root,
        steps: chain.steps.iter().map(|(s, h, _)| (s.clone(), *h)).collect(),
        genesis: chain.genesis.clone(),
        migrated_live,
        manifest_row,
        manifest_page_reply,
        staged_batches: 0,
    };
    let mut frame = vec![0xffu8; newt_core::frame::FRAME_BYTES];
    let local = {
        let mut c = OneBookCard { native: &mut card.fat, facts: &mut card.facts, state: STATE, lost: || false };
        removal::scan_local(&mut c, &collection, &id_key, &mut frame, false, &stored).unwrap()
    };
    let mut cursor: Option<PassCursor> = None;
    let staged = {
        let mut c = OneBookCard { native: &mut card.fat, facts: &mut card.facts, state: STATE, lost: || false };
        hub_loan::network_with(&mut frame, |room, scratch| {
            removal::stage_batches::<_, _, Issued, _>(
                &mut link,
                &mut c,
                &founder_creds,
                Suite::V2,
                &rot2_plan,
                &content_key_2,
                room,
                scratch,
                &mut package,
                &mut rng(706),
                &mut stored,
                false,
                &local,
                &mut cursor,
            )
        })
        .unwrap()
    };
    let stage_name = match &staged {
        Stage::ReadyToAssemble { .. } => "ReadyToAssemble",
        Stage::Draft { .. } => "Draft",
        Stage::Continue { .. } => "Continue",
        Stage::Abort(_) => "Abort",
        Stage::AlreadyAborted => "AlreadyAborted",
        Stage::BeginRefused => "BeginRefused",
        Stage::Refused => "Refused",
        Stage::Retry => "Retry",
        Stage::ProbeFence => "ProbeFence",
        _ => "Other",
    };
    assert!(
        matches!(staged, Stage::ReadyToAssemble { .. }),
        "second Suite 2 removal with migrated book (>2,395 B prior successor in newt-hub.nhp) must reach ReadyToAssemble, got {stage_name}"
    );
    assert_eq!(link.staged_batches, 1);
}

#[test]
fn suite1_to_suite2_upgraded_collection_adopts_upgrade_and_freezes_fork() {
    use newt_hub_protocol::roster::UpgradePlan;

    // Founder starts with Suite 1 v0 genesis (suite=1, min_suite=1), then
    // upgrades the collection via canonical `kind = 8` to Suite 2 (suite=2,
    // min_suite=2, epoch=1).
    let founder = Suite2Device::new(1);
    let codec = Codec::new(&V1Bounds, |_| Ok(true));
    let mut v1_desc_buf = [0u8; 256];
    let v1_wrap_pk: [u8; 32] = founder.wrap_pk[1184..].try_into().unwrap();
    let v1_desc = encode_device(
        &codec,
        &founder.id,
        1,
        &founder.signing_pub,
        &founder.service_pub,
        &v1_wrap_pk,
        &mut v1_desc_buf,
    )
    .unwrap()
    .to_vec();
    let mut gen_buf = [0u8; 512];
    let genesis = encode_genesis(&codec, Suite::V1, Suite::V1, &v1_desc, &mut gen_buf)
        .unwrap()
        .to_vec();
    let collection = sha256(&genesis);
    let roster = VerifiedRoster::genesis(P256::of::<Issued>(), &collection, &genesis).unwrap();
    assert_eq!(roster.suite(), Suite::V1);
    assert_eq!(roster.min_suite(), Suite::V1);

    let id_key = [0x51; 32];
    let content_key_1 = [0x62; 32];
    let devices = [(&founder.id, founder.wrap_pk.as_slice())];
    let upgrade_plan = UpgradePlan {
        new_suite: Suite::V2,
        new_min_suite: Suite::V2,
        devices: &devices,
        recovery: None,
    };
    let mut empty_manifest_buf = [0u8; 48];
    let empty_manifest = {
        let mut enc = Encoder::new(&mut empty_manifest_buf);
        Frontier::new().root().encode(&mut enc).unwrap();
        enc.finish().to_vec()
    };
    let mut up_body_buf = vec![0u8; MAX_BODY_V2];
    let mut up_wraps = vec![[0u8; MAX_ROTATION_WRAP_V2]; 2];
    let mut xwing_scratch = vec![0u8; xwing::SCRATCH_MIN_RAW];
    let mut ent = rng(801);
    let upgraded = roster
        .upgrade_suite(
            &upgrade_plan,
            &empty_manifest,
            &mut ent,
            (&id_key, &content_key_1),
            &mut xwing_scratch,
            (&mut up_body_buf, &mut up_wraps),
        )
        .unwrap();
    let up_wrap = upgraded.issued().next().unwrap().to_vec();
    let up_sig = ecdsa::sign::<Issued>(&founder.signing, &sha256(upgraded.body), &mut ent).unwrap();
    let mut up_signed_buf = vec![0u8; MAX_BODY_V2 + 128];
    let up_signed = signed_successor(upgraded.body, &up_sig, &mut up_signed_buf)
        .unwrap()
        .to_vec();
    Issued::issue(founder.signing_pub, &up_signed);
    let mut upgraded_roster = roster.clone();
    upgraded_roster.advance_in_place(&up_signed).unwrap();
    let v1_at = upgraded_roster.checkpoint();
    assert_eq!(upgraded_roster.suite(), Suite::V2);
    assert_eq!(upgraded_roster.min_suite(), Suite::V2);

    // (a) A reader still sealed at v0 with `min_suite = V2` MUST still refuse the Suite 1 genesis.
    let v0_creds = founder.credentials(
        Checkpoint { collection, version: 0, epoch: 0, head: collection },
        id_key,
        content_key_1,
    );
    let mut mock_v0 = PaginatedMockHub {
        genesis: genesis.clone(),
        steps: vec![(up_signed.clone(), v1_at.head, Vec::new())],
        roster_pages: 0,
        max_reply_len: 0,
        fault: PageFault::None,
        live_wrap: None,
    };
    let mut card_v0 = boot::Card::new();
    let mut frame = vec![0xffu8; newt_core::frame::FRAME_BYTES];
    let mut pending = None;
    let res_v0 = hub_loan::network(&mut frame, |room| {
        let mut c = OneBookCard { native: &mut card_v0.fat, facts: &mut card_v0.facts, state: STATE, lost: || false };
        let mut ready = hub_one_book::ready(&mut c, &collection, &[0x77; 32], room).unwrap();
        hub_one_book::run_reported_deferred::<_, _, Issued, _>(
            &mut mock_v0, &mut c, &v0_creds, Suite::V2, &[0x77; 32], None, &mut ready, room,
            &mut rng(802), &mut || 0, &mut Default::default(), &mut pending,
        )
    })
    .unwrap();
    assert_eq!(res_v0, PassOutcome::Refused, "sealed v0 with min_suite=2 must refuse Suite 1 genesis");

    // (b) Existing Suite 1 reader (`min_suite = V1`, sealed at v0) adopts the
    // `kind = 8` Suite 2 upgrade rotation at v1, transitions to `(v1, min_suite = V2)`,
    // and syncs cleanly on epoch 1.
    let v1_creds = founder.credentials(v1_at, id_key, content_key_1);
    let mut mock_v1 = PaginatedMockHub {
        genesis: genesis.clone(),
        steps: vec![(up_signed.clone(), v1_at.head, Vec::new())],
        roster_pages: 0,
        max_reply_len: 0,
        fault: PageFault::None,
        live_wrap: Some(up_wrap),
    };
    let mut card = boot::Card::new();
    let res_upgrade = hub_loan::network(&mut frame, |room| {
        let mut c = OneBookCard { native: &mut card.fat, facts: &mut card.facts, state: STATE, lost: || false };
        let mut ready = hub_one_book::ready(&mut c, &collection, &[0x77; 32], room).unwrap();
        hub_one_book::run_reported_deferred::<_, _, Issued, _>(
            &mut mock_v1, &mut c, &v0_creds, Suite::V1, &[0x77; 32], None, &mut ready, room,
            &mut rng(803), &mut || 0, &mut Default::default(), &mut pending,
        )
    })
    .unwrap();
    assert_eq!(res_upgrade, PassOutcome::Rotation, "Suite 1 reader adopting kind=8 upgrade must return Rotation");
    assert!(pending.is_some(), "kind=8 upgrade must stage pending Suite 2 epoch wrap");
    let res_after = hub_loan::network(&mut frame, |room| {
        let mut c = OneBookCard { native: &mut card.fat, facts: &mut card.facts, state: STATE, lost: || false };
        let mut ready = hub_one_book::ready(&mut c, &collection, &[0x77; 32], room).unwrap();
        hub_one_book::run_reported_deferred::<_, _, Issued, _>(
            &mut mock_v1, &mut c, &v1_creds, Suite::V2, &[0x77; 32], None, &mut ready, room,
            &mut rng(804), &mut || 0, &mut Default::default(), &mut pending,
        )
    })
    .unwrap();
    assert_eq!(res_after, PassOutcome::Desk(newt_core::hub_desk::Turn::Done(Ended::Current)));

    // (c1) Hostile Hub serves a competing Suite 1 `v1'` signed by the equivocating
    // v0 authority at exact upgrade version `saved.epoch_start() == 1`: `whole_chain`
    // MUST freeze (`Outcome::Frozen`) rather than merely returning `Outcome::Refused`!
    let mut card_v1_fork = boot::Card::new();
    let _ = hub_loan::network(&mut frame, |room| {
        let mut c = OneBookCard { native: &mut card_v1_fork.fat, facts: &mut card_v1_fork.facts, state: STATE, lost: || false };
        let mut ready = hub_one_book::ready(&mut c, &collection, &[0x77; 32], room).unwrap();
        hub_one_book::run_reported_deferred::<_, _, Issued, _>(
            &mut mock_v1, &mut c, &v0_creds, Suite::V1, &[0x77; 32], None, &mut ready, room,
            &mut rng(8045), &mut || 0, &mut Default::default(), &mut pending,
        )
    })
    .unwrap();
    let peer_v1 = Suite2Device::new(9);
    let peer_v1_pk: [u8; 32] = peer_v1.wrap_pk[1184..].try_into().unwrap();
    let mut peer_v1_desc_buf = [0u8; 256];
    let peer_v1_desc = encode_device(
        &codec,
        &peer_v1.id,
        2,
        &peer_v1.signing_pub,
        &peer_v1.service_pub,
        &peer_v1_pk,
        &mut peer_v1_desc_buf,
    )
    .unwrap();
    let mut v1_add_body = [0u8; 2048];
    let mut v1_add_wrap = [0u8; 512];
    let v1_added = roster
        .add_device_with_parent(
            &genesis,
            peer_v1_desc,
            &mut rng(8046),
            (&id_key, &content_key_1),
            &mut xwing_scratch,
            (&mut v1_add_body, &mut v1_add_wrap),
        )
        .unwrap();
    let v1_add_sig = ecdsa::sign::<Issued>(&founder.signing, &sha256(v1_added.body), &mut rng(8047)).unwrap();
    let mut v1_add_signed_buf = [0u8; 2200];
    let v1_add_signed = signed_successor(v1_added.body, &v1_add_sig, &mut v1_add_signed_buf)
        .unwrap()
        .to_vec();
    Issued::issue(founder.signing_pub, &v1_add_signed);
    let v1_add_head = sha256(v1_added.body);
    let mut mock_v1_fork = PaginatedMockHub {
        genesis: genesis.clone(),
        steps: vec![(v1_add_signed, v1_add_head, Vec::new())],
        roster_pages: 0,
        max_reply_len: 0,
        fault: PageFault::None,
        live_wrap: None,
    };
    let res_v1_fork = hub_loan::network(&mut frame, |room| {
        let mut c = OneBookCard { native: &mut card_v1_fork.fat, facts: &mut card_v1_fork.facts, state: STATE, lost: || false };
        let mut ready = hub_one_book::ready(&mut c, &collection, &[0x77; 32], room).unwrap();
        hub_one_book::run_reported_deferred::<_, _, Issued, _>(
            &mut mock_v1_fork, &mut c, &v1_creds, Suite::V2, &[0x77; 32], None, &mut ready, room,
            &mut rng(8048), &mut || 0, &mut Default::default(), &mut pending,
        )
    })
    .unwrap();
    assert_eq!(res_v1_fork, PassOutcome::Frozen, "competing Suite 1 v1 fork at upgrade version must freeze");

    // (c2) Now a hostile Hub serves a FORKED Suite 2 v1 (`kind = 8` with a different content
    // key / head) after returning 403 for the saved v1 head: `whole_chain` MUST
    // replay Suite 1 v0 genesis, detect the v1 fork, and return `Outcome::Frozen`!
    let mut fork_body_buf = vec![0u8; MAX_BODY_V2];
    let mut fork_wraps = vec![[0u8; MAX_ROTATION_WRAP_V2]; 2];
    let forked = roster
        .upgrade_suite(
            &upgrade_plan,
            &empty_manifest,
            &mut rng(805),
            (&id_key, &[0x99; 32]),
            &mut xwing_scratch,
            (&mut fork_body_buf, &mut fork_wraps),
        )
        .unwrap();
    let fork_sig = ecdsa::sign::<Issued>(&founder.signing, &sha256(forked.body), &mut rng(806)).unwrap();
    let mut fork_signed_buf = vec![0u8; MAX_BODY_V2 + 128];
    let fork_signed = signed_successor(forked.body, &fork_sig, &mut fork_signed_buf)
        .unwrap()
        .to_vec();
    Issued::issue(founder.signing_pub, &fork_signed);
    let fork_head = sha256(forked.body);
    assert_ne!(fork_head, v1_at.head);

    let mut mock_fork = PaginatedMockHub {
        genesis: genesis.clone(),
        steps: vec![(fork_signed, fork_head, Vec::new())],
        roster_pages: 0,
        max_reply_len: 0,
        fault: PageFault::None,
        live_wrap: None,
    };
    let res_fork = hub_loan::network(&mut frame, |room| {
        let mut c = OneBookCard { native: &mut card.fat, facts: &mut card.facts, state: STATE, lost: || false };
        let mut ready = hub_one_book::ready(&mut c, &collection, &[0x77; 32], room).unwrap();
        hub_one_book::run_reported_deferred::<_, _, Issued, _>(
            &mut mock_fork, &mut c, &v1_creds, Suite::V2, &[0x77; 32], None, &mut ready, room,
            &mut rng(807), &mut || 0, &mut Default::default(), &mut pending,
        )
    })
    .unwrap();
    assert_eq!(res_fork, PassOutcome::Frozen, "forked v1 on upgraded collection must freeze instead of aborting on v0 genesis");
}

#[test]
fn kind8_upgrade_with_recovery_paper_code_reentry_and_cold_boot_resume() {
    use removal::CutoverKind;
    use newt_hub_protocol::{
        crypto::{seal_wrap, wrap_public},
        device::pairing::{EnrollmentWrap, EpochKeys},
        roster::{UpgradePlan, encode_recovery},
        wire::Form,
    };
    use newt_native_storage::hub_one_book::removal::upgrade::{
        self, SavedParent, UpgradeError, adopt_committed_cutover, encode_backup_anchor, plan_from_saved,
        plan_upgrade, recovery_v1_wrap_public, roster_summary, verify_and_derive_recovery_v2,
    };

    let codec = Codec::new(&V1Bounds, |_| Ok(true));
    let founder = Suite2Device::new(11);
    let rec_dev = Suite2Device::new(19);
    let id_key = [0x21u8; 32];
    let content_key_0 = [0x22u8; 32];
    let content_key_1 = [0x23u8; 32];
    let sealing_key = [0x61u8; 32];

    // 1. Suite 1 genesis (`suite = 1, min_suite = 1`).
    let founder_v1_pk = wrap_public(&founder.wrap_seed);
    let mut f_desc_buf = [0u8; 256];
    let f_desc = encode_device(
        &codec, &founder.id, 1, &founder.signing_pub, &founder.service_pub, &founder_v1_pk, &mut f_desc_buf,
    ).unwrap().to_vec();
    let mut gen_buf = [0u8; 512];
    let genesis = encode_genesis(&codec, Suite::V1, Suite::V1, &f_desc, &mut gen_buf).unwrap().to_vec();
    let collection = sha256(&genesis);
    let v0_cp = Checkpoint { collection, version: 0, epoch: 0, head: collection };
    let v0_creds = founder.credentials(v0_cp, id_key, content_key_0);

    // 2. Provision Suite 1 paper Recovery Backup (`kind = 4`) whose `wrap_pk` is
    //    `HKDF-SHA256(paper_secret, "newt-hub-recovery-x25519-v1") -> X25519 pub`.
    let mut anchor_buf = [0u8; 704];
    let anchor = encode_backup_anchor(&codec, &v0_creds, &mut anchor_buf).unwrap().to_vec();
    let anchor_digest: [u8; 16] = sha256(&anchor)[..16].try_into().unwrap();
    let paper_secret = sha256(b"phase2d1-suite1-recovery-paper-secret");
    let backup = Backup::new(&paper_secret, &anchor_digest);
    let paper_code = backup.encode();
    assert_eq!(paper_code.len(), ENTRY_LEN);
    let rec_v1_pk = recovery_v1_wrap_public(&backup).unwrap();

    let mut rec_desc_buf = [0u8; 256];
    let rec_desc = encode_recovery(
        &codec, &rec_dev.id, &rec_dev.signing_pub, &rec_dev.service_pub, &rec_v1_pk, &mut rec_desc_buf,
    ).unwrap().to_vec();

    let mut core_buf = [0u8; 1024];
    let core_v1 = {
        let mut enc = Encoder::new(&mut core_buf);
        enc.array(10).unwrap();
        for v in [Form::Core as u64, 1, 1] { enc.uint(v).unwrap(); }
        enc.bytes(&collection).unwrap();
        enc.bytes(&collection).unwrap();
        for v in [4u64, 1, 0] { enc.uint(v).unwrap(); }
        enc.array(1).unwrap();
        enc.raw(&f_desc).unwrap();
        enc.raw(&rec_desc).unwrap();
        codec.validate(Form::Core, enc.finish()).unwrap().to_vec()
    };
    let core_v1_hash = sha256(&core_v1);
    let mut hdr_buf = [0u8; 160];
    let hdr = {
        let mut h = Encoder::new(&mut hdr_buf);
        h.array(9).unwrap();
        h.uint(Form::WrapHeader as u64).unwrap();
        h.bytes(&core_v1_hash).unwrap();
        h.uint(1).unwrap();
        h.uint(0).unwrap();
        h.bytes(&collection).unwrap();
        h.uint(1).unwrap();
        h.bytes(&rec_dev.id).unwrap();
        h.uint(3).unwrap();
        h.bytes(&rec_v1_pk).unwrap();
        h.finish().to_vec()
    };
    let mut info = hdr.clone();
    info[1] = Form::WrapInfo as u8;
    let mut payload = [0u8; 86];
    {
        let mut pe = Encoder::new(&mut payload[..70]);
        pe.array(3).unwrap();
        pe.uint(Form::WrapPayload as u64).unwrap();
        pe.bytes(&id_key).unwrap();
        pe.bytes(&content_key_0).unwrap();
    }
    let sealed_v1 = seal_wrap(&mut rng(901), &rec_v1_pk, &info, &hdr, &mut payload[..70]).unwrap();
    payload[70..].copy_from_slice(&sealed_v1.tag);
    let mut wbuf = [0u8; 256];
    let rec_v1_wrap = {
        let mut we = Encoder::new(&mut wbuf);
        we.array(4).unwrap();
        we.uint(Form::Wrap as u64).unwrap();
        we.raw(&hdr).unwrap();
        we.bytes(&sealed_v1.encapsulation).unwrap();
        we.bytes(&payload).unwrap();
        codec.validate(Form::Wrap, we.finish()).unwrap().to_vec()
    };
    let mut body_buf = [0u8; 2048];
    let body_v1 = {
        let mut be = Encoder::new(&mut body_buf);
        be.array(4).unwrap();
        be.uint(Form::SignedBody as u64).unwrap();
        be.raw(&core_v1).unwrap();
        be.array(1).unwrap();
        be.array(3).unwrap();
        be.bytes(&rec_dev.id).unwrap();
        be.uint(1).unwrap();
        be.bytes(&sha256(&rec_v1_wrap)).unwrap();
        be.null().unwrap();
        codec.validate(Form::SignedBody, be.finish()).unwrap().to_vec()
    };
    let sig_v1 = ecdsa::sign::<Issued>(&founder.signing, &sha256(&body_v1), &mut rng(902)).unwrap();
    let mut signed_v1_buf = [0u8; 2200];
    let signed_v1 = signed_successor(&body_v1, &sig_v1, &mut signed_v1_buf).unwrap().to_vec();
    Issued::issue(founder.signing_pub, &signed_v1);

    let mut roster = VerifiedRoster::genesis(P256::of::<Issued>(), &collection, &genesis).unwrap();
    roster.advance_in_place(&signed_v1).unwrap();
    let v1_cp = roster.checkpoint();
    assert_eq!(roster.suite(), Suite::V1);
    assert_eq!(roster.min_suite(), Suite::V1);
    let v1_creds = founder.credentials(v1_cp, id_key, content_key_0);

    // Seed durable NHR2 at v1 and NHJ1-v2 at (suite=1, min_suite=1).
    let mut card = boot::Card::new();
    {
        let mut part = [0u8; roster_state::PART];
        let mut sector = [0u8; SECTOR];
        let mut work = roster_state::Work { part: &mut part, sector: &mut sector };
        let mut file = RecordFile::roster(&mut card.fat, &mut card.facts, STATE).unwrap();
        let roster_state::Read::Roster(s0) = roster_state::read(&mut file, &HubWire, &collection, &mut work) else { panic!() };
        let c0 = roster_state::Change::begin(&HubWire, s0.roster(), &genesis).unwrap();
        let _ = roster_state::save::<_, HubWire>(&mut file, &s0, &c0, work.sector);
        let roster_state::Read::Roster(s1) = roster_state::read(&mut file, &HubWire, &collection, &mut work) else { panic!() };
        let heads = [v1_cp.head];
        let c1 = roster_state::Change::adopt(&HubWire, s1.roster(), &heads, &body_v1).unwrap();
        let _ = roster_state::save::<_, HubWire>(&mut file, &s1, &c1, work.sector);
    }
    let summary = roster_summary(&body_v1).unwrap();
    assert_eq!(summary.suite, Suite::V1);
    assert_eq!(summary.min_suite, Suite::V1);
    assert_eq!(summary.device_count, 1);
    assert_eq!(summary.authority_id, founder.id);
    assert_eq!(summary.recovery_id, Some(rec_dev.id));

    // 3. Negative controls: wrong secret, wrong anchor, invalid checksum, missing recovery key!
    let mut derived_pk = [0xaau8; xwing::PK_LEN];
    let mut scratch = vec![0x55u8; 32_768];
    let wrong_secret_code = Backup::new(&sha256(b"wrong-secret"), &anchor_digest).encode();
    assert_eq!(
        verify_and_derive_recovery_v2(&v1_creds, &roster, &body_v1, &*wrong_secret_code, &mut scratch, &mut derived_pk),
        Err(UpgradeError::WrongPaperCode)
    );
    assert!(scratch.iter().all(|&b| b == 0), "scratch must be zeroized on WrongPaperCode");
    assert!(derived_pk.iter().all(|&b| b == 0xaa), "output must not be mutated on WrongPaperCode");

    scratch.fill(0x55);
    let wrong_anchor_code = Backup::new(&paper_secret, &[0xee; 16]).encode();
    assert_eq!(
        verify_and_derive_recovery_v2(&v1_creds, &roster, &body_v1, &*wrong_anchor_code, &mut scratch, &mut derived_pk),
        Err(UpgradeError::WrongPaperCode)
    );
    assert!(scratch.iter().all(|&b| b == 0), "scratch must be zeroized on anchor mismatch");

    scratch.fill(0x55);
    let mut corrupt_code = *paper_code;
    corrupt_code[0] = if corrupt_code[0] == b'A' { b'B' } else { b'A' };
    assert_eq!(
        verify_and_derive_recovery_v2(&v1_creds, &roster, &body_v1, &corrupt_code, &mut scratch, &mut derived_pk),
        Err(UpgradeError::InvalidPaperCode)
    );
    assert!(scratch.iter().all(|&b| b == 0), "scratch must be zeroized on InvalidPaperCode");

    let devices = [(&founder.id, founder.wrap_pk.as_slice())];
    let mut work = vec![0u8; 32_768];
    assert_eq!(
        plan_upgrade(&roster, &body_v1, founder.id, &devices, None, &mut work).err(),
        Some(UpgradeError::PaperCodeRequired)
    );

    // 4. Valid 110-char paper code derives exact Suite 2 X-Wing `ek` and zeroizes scratch!
    scratch.fill(0x55);
    verify_and_derive_recovery_v2(&v1_creds, &roster, &body_v1, &*paper_code, &mut scratch, &mut derived_pk).unwrap();
    assert!(scratch.iter().all(|&b| b == 0), "scratch must be zeroized on success");
    let expected_rec_v2_pk = backup.xwing_wrap_public(&mut scratch).unwrap();
    assert_eq!(derived_pk, expected_rec_v2_pk);

    // 5. Plan kind = 8 upgrade, assemble unsigned draft, freeze Prepared -> cold boot ->
    //    reconstruct Removal via plan_from_saved (no paper code!) -> sign -> cold boot ->
    //    adopt_committed_cutover -> verify mirrored NHJ1-v2 (2, 2) + paper card recovery wrap!
    let plan = plan_upgrade(
        &roster, &body_v1, founder.id, &devices, Some(&derived_pk), &mut work,
    ).unwrap();
    assert_eq!(plan.target, founder.id);
    assert_eq!(plan.parent, v1_cp);

    let mut key_record = [0u8; CUTOVER_RECORD];
    seal_cutover_key(
        &mut rng(903), &sealing_key, &collection, &plan.intent, &plan.core, &content_key_1, &mut key_record,
    ).unwrap();
    let empty_root = Frontier::new().root();
    let inventory = Inventory { fence: [0xf1; 32], root: empty_root.hash, count: 0 };
    let manifest_root = empty_root.hash;
    let mut frame = vec![0u8; newt_core::frame::FRAME_BYTES];
    let mut out_and_scratch = vec![0u8; newt_core::frame::FRAME_BYTES];
    let up_plan = UpgradePlan {
        new_suite: Suite::V2,
        new_min_suite: Suite::V2,
        devices: &devices,
        recovery: Some(&derived_pk),
    };
    let draft_len = {
        let mut c = OneBookCard { native: &mut card.fat, facts: &mut card.facts, state: STATE, lost: || false };
        upgrade::assemble_upgrade_commit::<_, Issued, _>(
            &mut c, &v1_creds, Suite::V1, &plan, &up_plan, &inventory, &manifest_root,
            &content_key_1, &mut rng(904), &mut frame, &mut out_and_scratch,
        ).unwrap()
    };
    let draft = out_and_scratch[..draft_len].to_vec();
    let tag = removal::draft_tag(&sealing_key, &content_key_1, &draft);
    {
        let mut file = RecordFile::cutover(&mut card.fat, &mut card.facts, STATE).unwrap();
        let mut k = [0u8; CUTOVER_RECORD];
        let mut p = vec![0u8; MAX_PACKAGE];
        let mut sec = [0u8; SECTOR];
        let mut cw = CutoverWork { sector: &mut sec, key: &mut k, package: &mut p };
        let empty = cutover_journal::read::<_, WireSha256>(&mut file, &mut cw).unwrap();
        cutover_journal::prepare::<_, WireSha256>(&mut file, &empty, &plan.target, &key_record, cw.sector).held().unwrap();
        let mut st = cutover_journal::read::<_, WireSha256>(&mut file, &mut cw).unwrap();
        let mut fbuf = [0u8; newt_core::hub_cutover::STATE_BYTES];
        let mac = removal::FrontierMac(&content_key_1);
        let mut frontier = newt_core::hub_cutover::Frontier::start(&mut st, &mut fbuf, &inventory, &mac).unwrap();
        frontier.save::<_, WireSha256>(&mut file, cw.sector).held().unwrap();
        let mut st2 = cutover_journal::read::<_, WireSha256>(&mut file, &mut cw).unwrap();
        let frontier2 = newt_core::hub_cutover::Frontier::resume(&mut st2, &mut fbuf, &inventory, &mac).unwrap();
        frontier2.freeze::<_, WireSha256>(&mut file, &draft, &tag, cw.sector).held().unwrap();
    }
    // Cold boot at Phase::Prepared -> resume via plan_from_saved WITHOUT paper code!
    card.boot();
    let expected_head = {
        let mut file = RecordFile::cutover(&mut card.fat, &mut card.facts, STATE).unwrap();
        let mut k = [0u8; CUTOVER_RECORD];
        let mut p = vec![0u8; MAX_PACKAGE];
        let mut sec = [0u8; SECTOR];
        let mut cw = CutoverWork { sector: &mut sec, key: &mut k, package: &mut p };
        let mut prep = cutover_journal::read::<_, WireSha256>(&mut file, &mut cw).unwrap();
        assert_eq!(prep.phase(), Phase::Prepared(draft_len));
        if !prep.can_sign() {
            cutover_journal::mirror_package::<_, WireSha256>(&mut file, &prep, cw.sector).held().unwrap();
            prep = cutover_journal::read::<_, WireSha256>(&mut file, &mut cw).unwrap();
        }
        assert!(prep.can_sign());
        let mut ibuf = [0u8; 128];
        let resumed_plan = plan_from_saved(P256::of::<Issued>(), &cw.package[..draft_len], SavedParent::Exact(v1_cp), founder.id, CutoverKind::Upgrade, &mut ibuf).unwrap();
        assert_eq!(resumed_plan.target, plan.target);
        assert_eq!(resumed_plan.parent, plan.parent);
        assert_eq!(resumed_plan.core, plan.core);
        assert_eq!(resumed_plan.intent, plan.intent);
        let mut k_copy = *cw.key;
        let opened_key = open_cutover_key(&sealing_key, &collection, &resumed_plan.intent, &resumed_plan.core, &mut k_copy).unwrap();
        assert_eq!(*opened_key, content_key_1);
        assert!(removal::authentic_draft(&sealing_key, &opened_key, &cw.package[..draft_len], prep.tag()));
        let (sig_off, digest) = removal::draft_signature(P256::of::<Issued>(), &cw.package[..draft_len], &resumed_plan).unwrap();
        let sig = ecdsa::sign::<Issued>(&founder.signing, &digest, &mut rng(905)).unwrap();
        cutover_journal::sign::<_, WireSha256>(&mut file, &prep, sig_off, &sig, cw.sector).held().unwrap();
        let mut sgn = cutover_journal::read::<_, WireSha256>(&mut file, &mut cw).unwrap();
        assert_eq!(sgn.phase(), Phase::Signed(draft_len));
        if !sgn.can_publish() {
            cutover_journal::mirror_package::<_, WireSha256>(&mut file, &sgn, cw.sector).held().unwrap();
            sgn = cutover_journal::read::<_, WireSha256>(&mut file, &mut cw).unwrap();
        }
        assert!(sgn.can_publish());
        // Register signature for fake Issued P-256 verifier.
        let saved_pkg = newt_hub_protocol::client::cutover::SavedCommit::decode(P256::of::<Issued>(), &cw.package[..draft_len]).unwrap();
        let head = saved_pkg.checkpoint().unwrap().head;
        let mut signed_slice = cw.package[..draft_len].to_vec();
        signed_slice[sig_off..sig_off + 64].copy_from_slice(&sig);
        let succ_start = 35; // 0x83, 0x58, 0x20, 32-byte intent
        let succ_end = sig_off + 64;
        Issued::issue(founder.signing_pub, &signed_slice[succ_start..succ_end]);
        head
    };
    // Cold boot at Phase::Signed -> adopt_committed_cutover persists NHR2 and opens Suite 2 EpochKeys!
    card.boot();
    let mut loan = vec![0xaau8; newt_core::frame::FRAME_BYTES];
    // Negative control: wrong NVS sealing key MUST be rejected before touching NHR2!
    {
        let mut c = OneBookCard { native: &mut card.fat, facts: &mut card.facts, state: STATE, lost: || false };
        assert!(
            adopt_committed_cutover::<_, Issued>(
                &mut c, &v1_creds, &[0xff; 32], &plan, draft_len, &expected_head, Suite::V1, &mut loan
            ).is_none(),
            "adopt_committed_cutover must refuse wrong NVS sealing key"
        );
        assert!(loan.iter().all(|&b| b == 0), "loan must be zeroized on sealing key refusal");
    }
    // Negative control: `saved_parent` recovers v1 parent even when NHJ1 lags at v0!
    {
        let pkg_for_parent = {
            let mut file = RecordFile::cutover(&mut card.fat, &mut card.facts, STATE).unwrap();
            let mut k = [0u8; CUTOVER_RECORD];
            let mut p = vec![0u8; MAX_PACKAGE];
            let mut sec = [0u8; SECTOR];
            let mut cw = CutoverWork { sector: &mut sec, key: &mut k, package: &mut p };
            let _ = cutover_journal::read::<_, WireSha256>(&mut file, &mut cw).unwrap();
            p[..draft_len].to_vec()
        };
        let mut ib = [0u8; 128];
        let lag_plan = plan_from_saved(
            P256::of::<Issued>(), &pkg_for_parent, SavedParent::Journal(v0_cp), founder.id, CutoverKind::Upgrade, &mut ib,
        ).expect("plan_from_saved must recover v1 parent when NHJ1 lags at v0");
        assert_eq!(lag_plan.parent, v1_cp);
        assert_eq!(lag_plan.intent, plan.intent);
        assert_eq!(lag_plan.core, plan.core);
        assert!(plan_from_saved(
            P256::of::<Issued>(), &pkg_for_parent, SavedParent::Journal(v0_cp), founder.id, CutoverKind::Remove, &mut ib,
        ).is_none(), "removal recovery must reject a saved upgrade");

        // Negative controls on plan_from_saved: mismatched parent head and tampered intent!
        let mut wrong_parent = v1_cp;
        wrong_parent.head[0] ^= 0xff;
        assert!(
            plan_from_saved(P256::of::<Issued>(), &pkg_for_parent, SavedParent::Exact(wrong_parent), founder.id, CutoverKind::Upgrade, &mut ib).is_none(),
            "plan_from_saved must reject mismatched parent.head"
        );
        let mut bad_intent = pkg_for_parent.clone();
        bad_intent[3] ^= 0xff;
        assert!(
            plan_from_saved(P256::of::<Issued>(), &bad_intent, SavedParent::Exact(v1_cp), founder.id, CutoverKind::Upgrade, &mut ib).is_none(),
            "plan_from_saved must reject tampered intent"
        );
    }
    let roster_path = format!("{STATE}/newt-hub.nhr");
    let parent_roster = card.fat.model.files[&roster_path].clone();
    let (adopted, _, _): (EpochKeys, _, _) = {
        let mut c = OneBookCard { native: &mut card.fat, facts: &mut card.facts, state: STATE, lost: || false };
        adopt_committed_cutover::<_, Issued>(
            &mut c, &v1_creds, &sealing_key, &plan, draft_len, &expected_head, Suite::V1, &mut loan
        ).unwrap()
    };
    assert!(loan.iter().all(|&b| b == 0), "adopt_committed_cutover must zeroize loan");
    assert_eq!(adopted.checkpoint().head, expected_head);
    assert_eq!(adopted.checkpoint().version, 2);
    assert_eq!(adopted.checkpoint().epoch, 1);

    // Also verify idempotent re-adoption if crash occurred right after NHR2 save before NHJ1-v2 save!
    card.boot();
    let (adopted_again, _, _) = {
        let mut c = OneBookCard { native: &mut card.fat, facts: &mut card.facts, state: STATE, lost: || false };
        adopt_committed_cutover::<_, Issued>(
            &mut c, &v1_creds, &sealing_key, &plan, draft_len, &expected_head, Suite::V1, &mut loan
        ).unwrap()
    };
    assert_eq!(adopted_again.checkpoint(), adopted.checkpoint());

    // Verify SuiteCardJournal persists (suite=2, min_suite=2) across cold boot & refuses downgrade!
    {
        let mut j = SuiteCardJournal::new(
            HubJournalFile::new(&mut card.fat, &mut card.facts, STATE).unwrap(),
            JournalSuite { suite: 2, min_suite: 2 },
        );
        assert_eq!(j.commit(b"nhj-v2-after-kind8"), newt_hub_protocol::device::activation::Saved::Saved);
    }
    card.boot();
    {
        let mut j = SuiteCardJournal::preserve(HubJournalFile::new(&mut card.fat, &mut card.facts, STATE).unwrap());
        let mut out = [0u8; 64];
        let _ = j.load(&mut out);
        assert_eq!(j.loaded_suite, Some(JournalSuite { suite: 2, min_suite: 2 }));
    }
    {
        let mut down = SuiteCardJournal::new(
            HubJournalFile::new(&mut card.fat, &mut card.facts, STATE).unwrap(),
            JournalSuite { suite: 2, min_suite: 1 },
        );
        assert_ne!(down.commit(b"downgrade-attempt"), newt_hub_protocol::device::activation::Saved::Saved);
    }

    // Verify the original 110-char paper code still opens Recovery Backup's Suite 2 wrap!
    let mut rec_scratch = vec![0u8; xwing::SCRATCH_MIN_RAW];
    let rec_seed_v2 = Backup::decode(&*paper_code).unwrap().xwing_wrap_seed().unwrap();
    let mut final_roster = roster.clone();
    let pkg_after_sign = {
        let mut file = RecordFile::cutover(&mut card.fat, &mut card.facts, STATE).unwrap();
        let mut k = [0u8; CUTOVER_RECORD];
        let mut p = vec![0u8; MAX_PACKAGE];
        let mut sec = [0u8; SECTOR];
        let mut cw = CutoverWork { sector: &mut sec, key: &mut k, package: &mut p };
        let _ = cutover_journal::read::<_, WireSha256>(&mut file, &mut cw).unwrap();
        p[..draft_len].to_vec()
    };
    let (sig_off, _) = removal::draft_signature(P256::of::<Issued>(), &draft, &plan).unwrap();
    final_roster.advance_in_place(&pkg_after_sign[35..sig_off + 64]).unwrap();
    assert_eq!(final_roster.suite(), Suite::V2);
    assert_eq!(final_roster.min_suite(), Suite::V2);
    // Extract the 2 wraps after `signed_successor` (`0x82` + wrap0 + wrap1).
    let wraps_tail = &pkg_after_sign[sig_off + 64..];
    assert_eq!(wraps_tail[0], 0x82, "expected 2 Suite 2 rotation wraps (founder + recovery)");
    let mut cursor = &wraps_tail[1..];
    let mut opened_recovery = false;
    for _ in 0..2 {
        let mut end = cursor.len();
        while end > 4 && codec.validate(Form::Wrap, &cursor[..end]).is_err() {
            end -= 1;
        }
        let raw = &cursor[..end];
        if let Ok(ew) = EnrollmentWrap::verify(&final_roster, &final_roster, &rec_dev.id, raw) {
            let rk = ew.open_with_scratch(&rec_seed_v2, &mut rec_scratch).unwrap();
            assert_eq!(&*rk.id, &id_key);
            assert_eq!(&*rk.content, &content_key_1);
            opened_recovery = true;
        }
        cursor = &cursor[end..];
    }
    assert!(opened_recovery, "original 110-char paper code must open Recovery Backup's Suite 2 wrap");

    struct RosterReply<'a> { successor: &'a [u8], requests: usize }
    impl Link for RosterReply<'_> {
        type Failure = Option<u16>;
        fn post(&mut self, path: &str, _: &[u8], reply: &mut [u8]) -> StdResult<usize, Self::Failure> {
            self.requests += 1;
            let mut enc = Encoder::new(reply);
            match path {
                "/v1/challenge" => {
                    enc.array(1).unwrap();
                    enc.bytes(&[0xd4; 32]).unwrap();
                }
                "/v1/roster/read" => {
                    enc.array(3).unwrap();
                    enc.null().unwrap();
                    enc.array(1).unwrap();
                    enc.raw(self.successor).unwrap();
                    enc.uint(0).unwrap();
                }
                _ => return Err(Some(404)),
            }
            Ok(enc.finish().len())
        }
        fn status(failure: &Self::Failure) -> Option<u16> { *failure }
        fn contacted(&self) -> bool { self.requests != 0 }
    }

    let real_signature = pkg_after_sign[sig_off..sig_off + 64].try_into().unwrap();
    let placeholder = draft[sig_off..sig_off + 64].try_into().unwrap();
    let mut substituted_signature: [u8; 64] = real_signature;
    substituted_signature[0] ^= 1;
    let mut bad_tag = tag;
    bad_tag[0] ^= 1;
    let mut substituted_core = draft.clone();
    let at = draft.windows(65).position(|window| window == founder.service_pub).unwrap();
    substituted_core[at + 64] ^= 1;
    let signed = codec.decode(Form::SignedSuccessor, &substituted_core[35..sig_off + 64]).unwrap();
    let body = codec.decode(Form::SignedBody, signed.field(0).unwrap().encoded()).unwrap();
    let core = sha256(body.field(0).unwrap().encoded());
    let alternate_intent = sha256(newt_hub_protocol::client::cutover::intent(&v1_cp, &core, &mut [0; 128]).unwrap());
    substituted_core[3..35].copy_from_slice(&alternate_intent);
    let replacement = plan_from_saved(
        P256::of::<Issued>(), &substituted_core, SavedParent::Exact(v1_cp), founder.id, CutoverKind::Upgrade, &mut [0; 128],
    ).expect("substituted core has valid canonical shape and a matching intent");
    assert_ne!(replacement.core, plan.core);

    let child_roster = card.fat.model.files[&roster_path].clone();
    for (phase, roster) in [("resumed publish", parent_roster), ("already adopted", child_roster)] {
        card.fat.model.files.insert(roster_path.clone(), roster);
        for (case, draft_bytes, signature, draft_tag) in [
            ("prepared relabelled signed", &draft, placeholder, tag),
            ("substituted core", &substituted_core, real_signature, tag),
            ("substituted signature", &draft, substituted_signature, tag),
            ("substituted tag", &draft, real_signature, bad_tag),
            ("genuine signed package", &draft, real_signature, tag),
        ] {
            card.boot();
            card.fat.unlink(&format!("{STATE}/newt-hub.nhc")).unwrap();
            let mut k = [0; CUTOVER_RECORD];
            let mut p = vec![0; MAX_PACKAGE];
            let mut sec = [0; SECTOR];
            let mut cw = CutoverWork { sector: &mut sec, key: &mut k, package: &mut p };
            {
                let mut file = RecordFile::cutover(&mut card.fat, &mut card.facts, STATE).unwrap();
                let empty = cutover_journal::read::<_, WireSha256>(&mut file, &mut cw).unwrap();
                cutover_journal::prepare::<_, WireSha256>(
                    &mut file, &empty, &plan.target, &key_record, cw.sector,
                ).held().unwrap();
                let staging = cutover_journal::read::<_, WireSha256>(&mut file, &mut cw).unwrap();
                cutover_journal::save_draft::<_, WireSha256>(
                    &mut file, &staging, draft_bytes, &draft_tag, cw.sector,
                ).held().unwrap();
                let mut prepared = cutover_journal::read::<_, WireSha256>(&mut file, &mut cw).unwrap();
                if !prepared.can_sign() {
                    cutover_journal::mirror_package::<_, WireSha256>(&mut file, &prepared, cw.sector).held().unwrap();
                    prepared = cutover_journal::read::<_, WireSha256>(&mut file, &mut cw).unwrap();
                }
                cutover_journal::sign::<_, WireSha256>(
                    &mut file, &prepared, sig_off, &signature, cw.sector,
                ).held().unwrap();
                let signed = cutover_journal::read::<_, WireSha256>(&mut file, &mut cw).unwrap();
                if !signed.can_publish() {
                    cutover_journal::mirror_package::<_, WireSha256>(&mut file, &signed, cw.sector).held().unwrap();
                    cutover_journal::read::<_, WireSha256>(&mut file, &mut cw).unwrap();
                }
            }
            let successor = &cw.package[35..sig_off + 64];
            let checkpoint = newt_hub_protocol::client::cutover::SavedCommit::decode(
                P256::of::<Issued>(), &cw.package[..draft_len],
            ).unwrap().checkpoint().unwrap();
            if case == "prepared relabelled signed" || case == "substituted core" {
                // The journal checks must reject these even if the signature port accepts them.
                Issued::issue(founder.signing_pub, successor);
            }
            let mut hub = RosterReply { successor, requests: 0 };
            let mut c = OneBookCard { native: &mut card.fat, facts: &mut card.facts, state: STATE, lost: || false };
            let genuine = case == "genuine signed package";
            let candidate = if case == "substituted core" { &replacement } else { &plan };
            let published = removal::publish_from_card::<_, _, Issued, _>(
                &mut hub, &mut c, &v1_creds, Suite::V1, &sealing_key, candidate, draft_len, &mut loan, &mut rng(908),
            );
            assert_eq!(published, genuine.then_some(expected_head), "{phase}: {case}: publish");
            if !genuine {
                assert_eq!(hub.requests, 0, "{phase}: {case}: unauthenticated network request");
            }
            let adopted = adopt_committed_cutover::<_, Issued>(
                &mut c, &v1_creds, &sealing_key, candidate, draft_len, &checkpoint.head, Suite::V1, &mut loan,
            );
            assert_eq!(adopted.map(|(keys, _, _)| keys.checkpoint().head), genuine.then_some(expected_head), "{phase}: {case}: adopt");
        }
    }

}

#[test]
fn kind8_upgrade_without_recovery_and_peer_precondition() {
    use newt_hub_protocol::crypto::wrap_public;
    use newt_native_storage::hub_one_book::removal::upgrade::{
        UpgradeError, plan_upgrade, roster_summary,
    };

    let codec = Codec::new(&V1Bounds, |_| Ok(true));
    let founder = Suite2Device::new(21);
    let peer = Suite2Device::new(22);
    let id_key = [0x31u8; 32];
    let content_key = [0x32u8; 32];

    let founder_v1_pk = wrap_public(&founder.wrap_seed);
    let mut f_desc_buf = [0u8; 256];
    let f_desc = encode_device(
        &codec, &founder.id, 1, &founder.signing_pub, &founder.service_pub, &founder_v1_pk, &mut f_desc_buf,
    ).unwrap().to_vec();
    let mut gen_buf = [0u8; 512];
    let genesis = encode_genesis(&codec, Suite::V1, Suite::V1, &f_desc, &mut gen_buf).unwrap().to_vec();
    let collection = sha256(&genesis);
    let mut roster = VerifiedRoster::genesis(P256::of::<Issued>(), &collection, &genesis).unwrap();

    // Solo Suite 1 genesis (NO Recovery Backup) upgrades directly with recovery_v2_pk = None.
    let mut scratch = vec![0u8; 32_768];
    let mut work = vec![0u8; 32_768];
    let solo = [(&founder.id, founder.wrap_pk.as_slice())];
    assert_eq!(roster_summary(&genesis).unwrap().recovery_id, None);
    let solo_plan = plan_upgrade(&roster, &genesis, founder.id, &solo, None, &mut work).unwrap();
    assert_eq!(solo_plan.target, founder.id);

    // Wrong authority ID is refused.
    assert_eq!(
        plan_upgrade(&roster, &genesis, peer.id, &solo, None, &mut work).err(),
        Some(UpgradeError::NotMainAuthority)
    );

    // Add Suite 1 peer -> missing peer Suite 2 key returns PeerUpgradeRequired; supplying both succeeds!
    let peer_v1_pk = wrap_public(&peer.wrap_seed);
    let mut p_desc_buf = [0u8; 256];
    let p_desc = encode_device(
        &codec, &peer.id, 2, &peer.signing_pub, &peer.service_pub, &peer_v1_pk, &mut p_desc_buf,
    ).unwrap().to_vec();
    let mut bbuf = [0u8; 2048];
    let mut wbuf = [0u8; 512];
    let added = roster.add_device_with_parent(
        &genesis, &p_desc, &mut rng(910), (&id_key, &content_key), &mut scratch, (&mut bbuf, &mut wbuf),
    ).unwrap();
    let sig = ecdsa::sign::<Issued>(&founder.signing, &sha256(added.body), &mut rng(911)).unwrap();
    let mut sbuf = [0u8; 2200];
    let signed = signed_successor(added.body, &sig, &mut sbuf).unwrap().to_vec();
    let body_v1 = added.body.to_vec();
    Issued::issue(founder.signing_pub, &signed);
    roster.advance_in_place(&signed).unwrap();

    assert_eq!(
        plan_upgrade(&roster, &body_v1, founder.id, &solo, None, &mut work).err(),
        Some(UpgradeError::PeerUpgradeRequired)
    );
    let both = [(&founder.id, founder.wrap_pk.as_slice()), (&peer.id, peer.wrap_pk.as_slice())];
    let both_plan = plan_upgrade(&roster, &body_v1, founder.id, &both, None, &mut work).unwrap();
    assert_eq!(both_plan.parent, roster.checkpoint());

    // Already-upgraded Suite 2 collection refuses plan_upgrade with AlreadyUpgraded.
    let s2 = Suite2Chain::new(&founder);
    assert_eq!(
        plan_upgrade(&s2.roster, &s2.genesis, founder.id, &solo, None, &mut work).err(),
        Some(UpgradeError::AlreadyUpgraded)
    );
}

#[test]
fn check_paper_group_matches_backup_encode_and_extract_existing_recovery_v2_works() {
    use newt_hub_protocol::{
        crypto::wrap_pk_hash_v2,
        roster::encode_recovery,
        wire::Form,
    };
    const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";
    use newt_native_storage::hub_one_book::removal::upgrade::{
        UpgradeError, check_paper_group, extract_existing_recovery_v2, plan_upgrade,
    };

    // 1. Parity between `check_paper_group` and `Backup::encode` across all 16 groups
    //    plus single-symbol corruption refusal.
    let backup = Backup::new(&sha256(b"group-checksum-test"), &[0x5c; 16]);
    let encoded = backup.encode();
    let parts: Vec<&[u8]> = encoded.split(|&b| b == b'-').collect();
    assert_eq!(parts.len(), 16);
    for (g, part) in parts.iter().enumerate() {
        let mut idx: Vec<u8> = part
            .iter()
            .map(|c| ALPHABET.iter().position(|a| a == c).unwrap() as u8)
            .collect();
        assert!(check_paper_group(g, &idx), "valid group {g} must pass");
        for pos in 0..idx.len() {
            idx[pos] = (idx[pos] + 1) % 32;
            assert!(!check_paper_group(g, &idx), "corrupted group {g} pos {pos} must fail");
            idx[pos] = (idx[pos] + 31) % 32;
        }
        assert!(!check_paper_group(g, &idx[..idx.len() - 1]), "short group must fail");
    }
    assert!(!check_paper_group(16, &[0; 6]), "out-of-range group must fail");
    assert!(!check_paper_group(0, &[32, 0, 0, 0, 0, 0]), "out-of-range symbol must fail");

    // 2. `(suite = 2, min_suite = 1)` roster with Suite 2 Recovery Backup extracts
    //    the existing X-Wing recovery key directly without paper-code re-entry!
    let codec = Codec::new(&V1Bounds, |_| Ok(true));
    let founder = Suite2Device::new(31);
    let rec_dev = Suite2Device::new(32);
    let id_key = [0x41u8; 32];
    let content_key = [0x42u8; 32];
    let mut f_desc_buf = vec![0u8; 1_500];
    let f_desc = encode_device(
        &codec, &founder.id, 1, &founder.signing_pub, &founder.service_pub, &founder.wrap_pk, &mut f_desc_buf,
    ).unwrap().to_vec();
    let mut gen_buf = vec![0u8; 1_600];
    let genesis = encode_genesis(&codec, Suite::V2, Suite::V1, &f_desc, &mut gen_buf).unwrap().to_vec();
    let collection = sha256(&genesis);
    let mut roster = VerifiedRoster::genesis(P256::of::<Issued>(), &collection, &genesis).unwrap();
    assert_eq!((roster.suite(), roster.min_suite()), (Suite::V2, Suite::V1));

    let mut rec_desc_buf = vec![0u8; 1_500];
    let rec_desc = encode_recovery(
        &codec, &rec_dev.id, &rec_dev.signing_pub, &rec_dev.service_pub, &rec_dev.wrap_pk, &mut rec_desc_buf,
    ).unwrap().to_vec();
    let mut core_buf = vec![0u8; 4_096];
    let core = {
        let mut enc = Encoder::new(&mut core_buf);
        enc.array(11).unwrap();
        for v in [Form::Core as u64, 1, 2] { enc.uint(v).unwrap(); }
        enc.bytes(&collection).unwrap();
        enc.bytes(&collection).unwrap();
        for v in [4u64, 1, 0] { enc.uint(v).unwrap(); }
        enc.array(1).unwrap();
        enc.raw(&f_desc).unwrap();
        enc.raw(&rec_desc).unwrap();
        enc.uint(1).unwrap(); // min_suite = 1!
        codec.validate(Form::Core, enc.finish()).unwrap().to_vec()
    };
    let core_hash = sha256(&core);
    let pk_hash = wrap_pk_hash_v2(&rec_dev.wrap_pk);
    let mut hdr_buf = [0u8; 160];
    let hdr = {
        let mut h = Encoder::new(&mut hdr_buf);
        h.array(9).unwrap();
        h.uint(Form::WrapHeader as u64).unwrap();
        h.bytes(&core_hash).unwrap();
        h.uint(1).unwrap();
        h.uint(0).unwrap();
        h.bytes(&collection).unwrap();
        h.uint(2).unwrap();
        h.bytes(&rec_dev.id).unwrap();
        h.uint(3).unwrap();
        h.bytes(&pk_hash).unwrap();
        h.finish().to_vec()
    };
    let mut info = hdr.clone();
    info[1] = Form::WrapInfo as u8;
    let mut payload = [0u8; 86];
    {
        let mut pe = Encoder::new(&mut payload[..70]);
        pe.array(3).unwrap();
        pe.uint(Form::WrapPayload as u64).unwrap();
        pe.bytes(&id_key).unwrap();
        pe.bytes(&content_key).unwrap();
    }
    let mut scratch = vec![0u8; 32_768];
    let sealed = seal_wrap_v2(&mut rng(920), &rec_dev.wrap_pk, &info, &hdr, &mut payload[..70], &mut scratch).unwrap();
    payload[70..].copy_from_slice(&sealed.tag);
    let mut wbuf = vec![0u8; newt_hub_protocol::roster::MAX_ROTATION_WRAP_V2];
    let rec_wrap = {
        let mut we = Encoder::new(&mut wbuf);
        we.array(4).unwrap();
        we.uint(Form::Wrap as u64).unwrap();
        we.raw(&hdr).unwrap();
        we.bytes(&sealed.encapsulation).unwrap();
        we.bytes(&payload).unwrap();
        codec.validate(Form::Wrap, we.finish()).unwrap().to_vec()
    };
    let mut bbuf = vec![0u8; 6_000];
    let body = {
        let mut be = Encoder::new(&mut bbuf);
        be.array(4).unwrap();
        be.uint(Form::SignedBody as u64).unwrap();
        be.raw(&core).unwrap();
        be.array(1).unwrap();
        be.array(3).unwrap();
        be.bytes(&rec_dev.id).unwrap();
        be.uint(1).unwrap();
        be.bytes(&sha256(&rec_wrap)).unwrap();
        be.null().unwrap();
        codec.validate(Form::SignedBody, be.finish()).unwrap().to_vec()
    };
    let sig = ecdsa::sign::<Issued>(&founder.signing, &sha256(&body), &mut rng(921)).unwrap();
    let mut sbuf = vec![0u8; 6_200];
    let signed = signed_successor(&body, &sig, &mut sbuf).unwrap().to_vec();
    Issued::issue(founder.signing_pub, &signed);
    roster.advance_in_place(&signed).unwrap();

    let mut extracted = [0u8; xwing::PK_LEN];
    extract_existing_recovery_v2(&roster, &body, &mut extracted).unwrap();
    assert_eq!(extracted, rec_dev.wrap_pk);
    let devs = [(&founder.id, founder.wrap_pk.as_slice())];
    let plan = plan_upgrade(&roster, &body, founder.id, &devs, Some(&extracted), &mut scratch).unwrap();
    assert_eq!(plan.parent, roster.checkpoint());

    // Already-strict Suite 2 (`min_suite = 2`) refuses extract_existing_recovery_v2.
    let s2 = Suite2Chain::new(&founder);
    assert_eq!(
        extract_existing_recovery_v2(&s2.roster, &s2.genesis, &mut extracted),
        Err(UpgradeError::AlreadyUpgraded)
    );
}

pub(super) fn stats_roster() -> (Hub, Vec<u8>) {
    let founder = Suite2Device::new(1);
    let mut chain = Suite2Chain::new(&founder);
    chain.add_device(&founder, &Suite2Device::new(2), &ID_KEY, &CONTENT_KEY, 42);
    let mut hub = Hub::new(&[]);
    hub.genesis = chain.genesis;
    (hub, chain.steps.pop().unwrap().0)
}
