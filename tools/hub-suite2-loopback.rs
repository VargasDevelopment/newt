// SPDX-License-Identifier: MIT
//! Real hub-server Suite 2 end-to-end TLS loopback driving real firmware/storage
//! Hub client code (`hub_one_book`, `hub_removal`, `hub_store`, `hub_cutover`,
//! `hub_roster_state`, `Backup`) through:
//! 1. Suite 2 Genesis (`suite=2, min_suite=2`, 1,216 B X-Wing `wrap_pk`)
//! 2. 11-step Agile Pairing (17-element `PairStart`, `V2_ONLY`, Step 11 `Evidence`,
//!    `EnrollmentWrap::open_with_scratch`) up to 8 active devices
//! 3. Suite 2 Paper Recovery Backup (exact 110-char code, `RECOVERY_XWING_V2_INFO`,
//!    `kind = 4` provisioning)
//! 4. Paginated `RosterRead(limit = 1)` over the 9-successor (> 50 KiB) Suite 2
//!    chain inside the 24 KiB `REPLY` budget
//! 5. Book Sync across Suite 2 devices
//! 6. 8-device + Recovery Backup Removal `CutoverCommit` (`stage_batches` ->
//!    close TLS -> `assemble_commit` -> `NHC2` -> `publish_from_card`) + survivor
//!    deferred `open_epoch` + Recovery Backup X-Wing rotation wrap open
//! 7. Negative controls: Suite 1 joiner/successor/roster/wrap downgrade refusals,
//!    empty `has_more = 1` loop refusal, and Suite 1 (`min_suite = 1`) compatibility.
#[path = "@HUB@/crates/hub-server/tests/support/mod.rs"]
mod support;
#[path = "@FIRMWARE@/rust/tests/sd_reading_state/model.rs"]
mod model;
#[path = "@FIRMWARE@/rust/native-storage/tests/index_store/card.rs"]
mod card;
#[path = "@FIRMWARE@/rust/native-storage/tests/hub_records/boot.rs"]
mod boot;
extern crate alloc;
pub use newt_native_storage::{Directory, Error, Kind, Native, Open, Result, Stat};
use std::result::Result as StdResult;

use std::num::NonZeroU32;
use http::header::HeaderName;
use newt_core::{
    hub_cutover::{self as journal, Frontier, MAX_PACKAGE, Phase, STATE_BYTES, Work as CutoverWork},
    hub_desk::Turn,
    hub_pass::Ended,
    hub_roster_state as roster_state,
    hub_slots::SECTOR,
};
use newt_hub_protocol::{
    Encoder,
    backup::{Backup, ENTRY_LEN},
    client::{
        self as wire_client, Binding, Operation, Position, Service,
        pairing::{self as wire_pairing, MAX_MESSAGE as MAX_RELAY_MESSAGE},
    },
    crypto::{
        NetworkEntropy, TryCryptoRng, TryRng, seal_wrap_v2, sha256, wrap_public, xwing,
    },
    device::{
        activation::{Journal as _, JournalLoad, MAX_JOURNAL, Saved as JournalSaved},
        credentials::{CollectionKeys, DeviceCredentials, DeviceSecrets, Trust},
        pairing::{
            Endpoint, EnrollmentWrap, EpochKeys, Evidence, Peer, Possession, PossessionKey, Role,
            ShareSecret, join_start, join_start_agile, write_attestation, write_start,
            write_start_agile,
        },
        seal::{CUTOVER_RECORD, seal_cutover_key},
    },
    ecdsa,
    hub::{
        MAX_RECORDS,
        client::{self as host_client, Client, Outcome as HostOutcome, Signer},
    },
    record::book_id,
    roster::{
        Checkpoint, MAX_ROTATION_WRAP_V2, P256, VerifiedRoster, encode_device, encode_genesis,
        encode_recovery, signed_successor,
    },
    verify::{HostPort, p256_point},
    wire::{Codec, Form, Suite, SupportedSuites, V1Bounds},
};
use newt_hub_server::{Config, Deadlines, Instance};
use newt_native_storage::{
    hub_journal::HubJournalFile,
    hub_loan,
    hub_one_book::{
        self, Card as OneBookCard, Link, Outcome as PassOutcome, PendingEpoch,
        removal::{self, LocalScan, Removal, Stage},
    },
    hub_records::RecordFile,
    hub_store::{CardJournal, JournalSuite, SuiteCardJournal},
    hub_wire::{HubWire, Sha256 as WireSha256},
};
use p256::{
    SecretKey,
    ecdsa::{Signature, SigningKey, signature::hazmat::PrehashSigner},
    elliptic_curve::sec1::ToSec1Point,
};
use support::{Https, Scratch, ca_trust, certificates};
use zeroize::Zeroizing;

const ROOT: &str = "/sd/Cache";
const STATE: &str = "/sd/Newt/State";
const ORIGIN: &str = "https://localhost";
const SEALING_KEY: [u8; 32] = [0x61; 32];
const MAX_BODY_V2: usize = 14_336;
const MAX_GENESIS_V2: usize = 1_408;

struct StreamRng(u64);
impl TryRng for StreamRng {
    type Error = core::convert::Infallible;
    fn try_next_u32(&mut self) -> StdResult<u32, Self::Error> {
        let mut b = [0u8; 4];
        self.try_fill_bytes(&mut b)?;
        Ok(u32::from_le_bytes(b))
    }
    fn try_next_u64(&mut self) -> StdResult<u64, Self::Error> {
        let mut b = [0u8; 8];
        self.try_fill_bytes(&mut b)?;
        Ok(u64::from_le_bytes(b))
    }
    fn try_fill_bytes(&mut self, dst: &mut [u8]) -> StdResult<(), Self::Error> {
        for chunk in dst.chunks_mut(32) {
            self.0 = self.0.wrapping_add(1);
            let d = sha256(&self.0.to_le_bytes());
            chunk.copy_from_slice(&d[..chunk.len()]);
        }
        Ok(())
    }
}
impl TryCryptoRng for StreamRng {}

fn entropy(seed: u64) -> NetworkEntropy<StreamRng> {
    NetworkEntropy::from_ready_source(StreamRng(seed))
}

#[derive(Clone)]
struct SecretSigner([u8; 32]);
impl Signer for SecretSigner {
    fn sign_prehash(&self, digest: &[u8; 32]) -> [u8; 64] {
        let key = SigningKey::from_slice(&self.0).unwrap();
        let sig: Signature = key.sign_prehash(digest).unwrap();
        sig.normalize_s().to_bytes().as_slice().try_into().unwrap()
    }
}

fn p256_pub(secret: &[u8; 32]) -> [u8; 65] {
    let key = SecretKey::from_slice(secret).unwrap();
    key.public_key().to_sec1_point(false).as_bytes().try_into().unwrap()
}

#[derive(Clone)]
struct Device {
    id: [u8; 16],
    signing: [u8; 32],
    signing_pub: [u8; 65],
    service: [u8; 32],
    service_pub: [u8; 65],
    x25519_secret: [u8; 32],
    x25519_pub: [u8; 32],
    xwing_seed: [u8; 32],
    xwing_pub: [u8; xwing::PK_LEN],
}

impl Device {
    fn new(tag: u8) -> Self {
        let mut id = [0u8; 16];
        id[0] = tag;
        id[15] = tag.wrapping_mul(13).wrapping_add(7);
        let signing = sha256(&[b'S', tag, 1]);
        let service = sha256(&[b'V', tag, 2]);
        let x25519_secret = sha256(&[b'W', tag, 3]);
        let xwing_seed = sha256(&[b'Q', tag, 4]);
        let x25519_pub = wrap_public(&x25519_secret);
        let mut scratch = vec![0u8; xwing::SCRATCH_MIN_RAW];
        let xwing_pub = xwing::public_key(&xwing_seed, &mut scratch).unwrap();
        Self {
            id,
            signing_pub: p256_pub(&signing),
            signing,
            service_pub: p256_pub(&service),
            service,
            x25519_secret,
            x25519_pub,
            xwing_seed,
            xwing_pub,
        }
    }

    fn signing_signer(&self) -> SecretSigner {
        SecretSigner(self.signing)
    }
    fn service_signer(&self) -> SecretSigner {
        SecretSigner(self.service)
    }

    fn descriptor(&self, suite: Suite, role: u8) -> Vec<u8> {
        let codec = Codec::new(&V1Bounds, p256_point);
        let mut out = vec![0u8; 1_500];
        let pk: &[u8] = match suite {
            Suite::V1 => &self.x25519_pub,
            Suite::V2 => &self.xwing_pub,
        };
        encode_device(&codec, &self.id, role, &self.signing_pub, &self.service_pub, pk, &mut out)
            .unwrap()
            .to_vec()
    }

    fn credentials(
        &self,
        grant: [u8; 16],
        checkpoint: Checkpoint,
        suite: Suite,
        id_key: [u8; 32],
        content_key: [u8; 32],
    ) -> DeviceCredentials {
        let wrap = match suite {
            Suite::V1 => self.x25519_secret,
            Suite::V2 => self.xwing_seed,
        };
        let mut creds = DeviceCredentials::new(
            ORIGIN,
            Trust::Pin([9; 32]),
            self.id,
            grant,
            DeviceSecrets {
                signing: Zeroizing::new(self.signing),
                service: Zeroizing::new(self.service),
                wrap: Zeroizing::new(wrap),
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

struct LiveHub {
    _dir: Scratch,
    trust: Vec<u8>,
    instance: Instance,
    ca: std::path::PathBuf,
}

impl LiveHub {
    fn start(capacity: Option<usize>) -> Self {
        let dir = Scratch::new();
        let certs = dir.0.join("certs");
        certificates(&certs, &["localhost"]);
        let config = Config {
            origin: ORIGIN.into(),
            enrollment_capacity: capacity,
            bind: "127.0.0.1:0".parse().unwrap(),
            certificate: certs.join("localhost.pem"),
            private_key: certs.join("localhost.key"),
            database: dir.0.join("hub.sqlite"),
            deadlines: Deadlines::default(),
            max_records: NonZeroU32::new(MAX_RECORDS).unwrap(),
            control_directory: None,
            trusted_proxy: Some(("127.0.0.1".into(), HeaderName::from_static("cf-connecting-ip"))),
            log_device_key: None,
        };
        let instance = Instance::start(&config).unwrap();
        Self {
            trust: ca_trust("localhost"),
            ca: certs.join("ca.pem"),
            instance,
            _dir: dir,
        }
    }

    fn https(&self) -> Https {
        let mut net = Https::new(self.instance.address(), "localhost", &self.ca);
        net.keep = true;
        net
    }

    fn client(&self, grant: [u8; 16], collection: [u8; 32], dev: &Device) -> Client<SecretSigner> {
        Client::new(ORIGIN, &self.trust, grant, collection, dev.service_signer()).unwrap()
    }
}

fn post_raw_ip(net: &mut Https, route: &str, ip: &str, body: &[u8]) -> (u16, Vec<u8>) {
    let (status, bytes) = net
        .send_with_headers(route, &["application/cbor"], &[("cf-connecting-ip", ip)], body.to_vec())
        .unwrap();
    (status.as_u16(), bytes)
}

fn public_setup_request(grant: [u8; 16], genesis: &[u8], authority: &Device) -> Vec<u8> {
    let mut payload_buf = vec![0u8; 2_048];
    let payload = wire_client::public_setup_payload(&grant, genesis, &mut payload_buf).unwrap();
    let collection = sha256(genesis);
    let service = Service { origin: ORIGIN, grant: &grant, collection: &collection };
    let mut proof_buf = [0u8; 512];
    let proof = wire_client::service_proof(
        &service,
        Operation::SetupPublicFirst,
        &[0u8; 32],
        &sha256(payload),
        &mut proof_buf,
    )
    .unwrap();
    let sig = authority.service_signer().sign_prehash(&sha256(proof));
    let mut req = vec![0u8; 2_560];
    wire_client::public_setup_request(payload, &sig, &mut req).unwrap().to_vec()
}

struct FirmwareLink {
    net: Https,
    roster_reads: usize,
    max_roster_reply: usize,
    inject_empty_has_more: bool,
}

impl FirmwareLink {
    fn new(net: Https) -> Self {
        Self { net, roster_reads: 0, max_roster_reply: 0, inject_empty_has_more: false }
    }
}

impl Link for FirmwareLink {
    type Failure = Option<u16>;
    fn post(&mut self, path: &str, body: &[u8], reply: &mut [u8]) -> StdResult<usize, Self::Failure> {
        if path == "/v1/roster/read" {
            self.roster_reads += 1;
            if self.inject_empty_has_more {
                let mut enc = Encoder::new(reply);
                enc.array(3).unwrap();
                enc.null().unwrap();
                enc.array(0).unwrap();
                enc.uint(1).unwrap();
                return Ok(enc.finish().len());
            }
        }
        let route = path.strip_prefix("/v1/").unwrap();
        let (status, bytes) = self
            .net
            .send(route, &["application/cbor"], body.to_vec())
            .map_err(|e| { eprintln!("HTTPS error on {path}: {e}"); None })?;
        if status.as_u16() != 200 {
            return Err(Some(status.as_u16()));
        }
        assert!(bytes.len() <= reply.len(), "reply on {path} ({}) exceeded buffer ({})", bytes.len(), reply.len());
        if path == "/v1/roster/read" {
            self.max_roster_reply = self.max_roster_reply.max(bytes.len());
        }
        reply[..bytes.len()].copy_from_slice(&bytes);
        Ok(bytes.len())
    }
    fn status(failure: &Self::Failure) -> Option<u16> {
        *failure
    }
    fn kept_refusal(failure: &Self::Failure) -> bool {
        *failure == Some(403)
    }
    fn remaining_ms(&mut self) -> u32 {
        90_000
    }
    fn contacted(&self) -> bool {
        true
    }
}

fn relay_send(client: &Client<SecretSigner>, net: &mut Https, attempt: &[u8; 16], step: usize, message: &[u8]) {
    let req = host_client::relay(attempt, step, Some(message)).unwrap();
    let reply = client.call(net, Operation::Relay, &req).unwrap();
    assert_eq!(reply, [0xf6]);
}

fn relay_read(client: &Client<SecretSigner>, net: &mut Https, attempt: &[u8; 16], step: usize) -> Vec<u8> {
    let req = host_client::relay(attempt, step, None).unwrap();
    let reply = client.call(net, Operation::Relay, &req).unwrap();
    host_client::relay_message(&reply).unwrap().unwrap().to_vec()
}

/// Complete all 11 Suite 2 agile pairing steps over real HTTPS against real `newt-hub`:
/// 17-element `PairStart(V2_ONLY)`, `xwing::check_public_key`, SAS confirmation,
/// Step 11 `Evidence` (~4 KiB), `add_device_with_parent`, `/v1/roster/commit`,
/// and joiner `EnrollmentWrap::open_with_scratch`!
#[allow(clippy::too_many_arguments)]
fn pair_suite2_device_e2e(
    hub: &LiveHub,
    net: &mut Https,
    main_client: &Client<SecretSigner>,
    main_dev: &Device,
    joiner: &Device,
    parent: &VerifiedRoster,
    parent_cbor: &[u8],
    keys: (&[u8; 32], &[u8; 32]),
    seed: u64,
) -> ([u8; 16], VerifiedRoster, Vec<u8>, Vec<u8>) {
    pair_device_e2e(hub, net, main_client, main_dev, joiner, parent, parent_cbor, Suite::V2, keys, seed)
}

#[allow(clippy::too_many_arguments)]
fn pair_device_e2e(
    hub: &LiveHub,
    net: &mut Https,
    main_client: &Client<SecretSigner>,
    main_dev: &Device,
    joiner: &Device,
    parent: &VerifiedRoster,
    parent_cbor: &[u8],
    suite: Suite,
    keys: (&[u8; 32], &[u8; 32]),
    seed: u64,
) -> ([u8; 16], VerifiedRoster, Vec<u8>, Vec<u8>) {
    let codec = Codec::new(&V1Bounds, p256_point);
    let mut rng = entropy(seed);
    let mut scratch = vec![0u8; xwing::SCRATCH_MIN_RAW];

    let open_reply = main_client.call(net, Operation::PairingOpen, &[0x80]).unwrap();
    let opened = wire_pairing::Opened::decode(&open_reply).unwrap();

    let joiner_desc = joiner.descriptor(suite, 2);
    let mut redeem_buf = vec![0u8; 2_048];
    let redeem_req = wire_pairing::redeem_code(opened.code, &joiner_desc, &mut redeem_buf).unwrap();
    let ip = format!("192.0.2.{}", joiner.id[0]);
    let (status, redeem_reply) = post_raw_ip(net, "pairing/redeem", &ip, redeem_req);
    assert_eq!(status, 200);
    let redeemed = wire_pairing::Redeemed::decode(&redeem_reply).unwrap();
    assert_eq!(redeemed.collection, parent.checkpoint().collection);
    assert_eq!(redeemed.attempt, opened.attempt);

    let joiner_client = hub.client(redeemed.grant, redeemed.collection, joiner);
    let endpoint = Endpoint { origin: ORIGIN, trust: &hub.trust };
    let main_desc = main_dev.descriptor(suite, 1);
    let chal_a = *rng.key().unwrap();
    let chal_b = *rng.key().unwrap();
    let peer_a = Peer { challenge: &chal_a, descriptor: &main_desc };
    let peer_b = Peer { challenge: &chal_b, descriptor: &joiner_desc };

    let mut hbuf = vec![0u8; 2_048];
    let hello_a = peer_a.write_hello(Role::Inviter, &codec, &mut hbuf).unwrap().to_vec();
    relay_send(main_client, net, &opened.attempt, 1, &hello_a);
    let got_hello_a = relay_read(&joiner_client, net, &opened.attempt, 1);
    assert_eq!(got_hello_a, hello_a);
    let mut hbuf2 = vec![0u8; 2_048];
    let hello_b = peer_b.write_hello(Role::Joiner, &codec, &mut hbuf2).unwrap().to_vec();
    relay_send(&joiner_client, net, &opened.attempt, 2, &hello_b);
    let got_hello_b = relay_read(main_client, net, &opened.attempt, 2);
    assert_eq!(got_hello_b, hello_b);

    if suite == Suite::V2 {
        let pk_a = codec.decode(Form::Device, peer_a.descriptor).unwrap().field(4).unwrap().bytes().unwrap();
        let pk_b = codec.decode(Form::Device, peer_b.descriptor).unwrap().field(4).unwrap().bytes().unwrap();
        xwing::check_public_key(pk_a.try_into().unwrap(), &mut scratch).unwrap();
        xwing::check_public_key(pk_b.try_into().unwrap(), &mut scratch).unwrap();
    }

    let mut start_buf = vec![0u8; MAX_RELAY_MESSAGE];
    let start_a = match suite {
        Suite::V2 => write_start_agile(
            &codec, peer_a, peer_b, &endpoint, &parent.checkpoint(),
            (SupportedSuites::V2_ONLY, SupportedSuites::V2_ONLY), &mut start_buf,
        ),
        Suite::V1 => write_start(&codec, peer_a, peer_b, &endpoint, &parent.checkpoint(), &mut start_buf),
    }.unwrap().to_vec();
    relay_send(main_client, net, &opened.attempt, 3, &start_a);
    let got_start = relay_read(&joiner_client, net, &opened.attempt, 3);
    match suite {
        Suite::V2 => {
            let joined = join_start_agile(
                &codec, &got_start, peer_a, peer_b, &endpoint, SupportedSuites::V2_ONLY,
            ).unwrap();
            assert_eq!(joined.selected_suite, Suite::V2);
        }
        Suite::V1 => {
            let _ = join_start(&codec, &got_start, peer_a, peer_b, &endpoint).unwrap();
        }
    }

    // Steps 4..6: Share commit / answer / reveal
    let b32 = |val: &[u8; 32]| {
        let mut buf = [0u8; 34];
        let mut enc = Encoder::new(&mut buf);
        enc.bytes(val).unwrap();
        enc.finish().to_vec()
    };
    let secret_a = ShareSecret::generate(&mut rng).unwrap();
    let secret_b = ShareSecret::generate(&mut rng).unwrap();
    let mut commit_scratch = vec![0u8; got_start.len() + 64];
    let (comm_b, commit_digest) = secret_b.commit(&got_start, &mut commit_scratch).unwrap();
    relay_send(&joiner_client, net, &opened.attempt, 4, &b32(&commit_digest));
    let _ = relay_read(main_client, net, &opened.attempt, 4);

    let (comm_a, share_a) = secret_a.answer(&start_a, commit_digest);
    relay_send(main_client, net, &opened.attempt, 5, &b32(&share_a));
    let _ = relay_read(&joiner_client, net, &opened.attempt, 5);

    let mut tr_b = vec![0u8; got_start.len() + 128];
    let (cmp_b, transcript_b, share_b) = comm_b.compare(&codec, &got_start, &share_a, &mut tr_b).unwrap();
    let transcript_b = transcript_b.to_vec();
    relay_send(&joiner_client, net, &opened.attempt, 6, &b32(&share_b));
    let _ = relay_read(main_client, net, &opened.attempt, 6);

    let mut tr_a = vec![0u8; start_a.len() + 128];
    let (cmp_a, transcript_a, _) = comm_a.compare(&codec, &start_a, &share_b, &mut tr_a).unwrap();
    let transcript_a = transcript_a.to_vec();
    assert_eq!(transcript_a, transcript_b);
    assert_eq!(cmp_a.digits(), cmp_b.digits(), "SAS digits must match");

    // Steps 7 & 8: Confirmation MACs
    let mut mac_scratch = vec![0u8; transcript_a.len() + 64];
    let conf_a = cmp_a.confirm(Role::Inviter, &transcript_a, &mut mac_scratch).unwrap();
    relay_send(main_client, net, &opened.attempt, 7, &b32(&conf_a));
    let _ = relay_read(&joiner_client, net, &opened.attempt, 7);
    assert!(cmp_b.matches(Role::Inviter, &transcript_b, &conf_a, &mut mac_scratch).unwrap());

    let conf_b = cmp_b.confirm(Role::Joiner, &transcript_b, &mut mac_scratch).unwrap();
    relay_send(&joiner_client, net, &opened.attempt, 8, &b32(&conf_b));
    let _ = relay_read(main_client, net, &opened.attempt, 8);
    assert!(cmp_a.matches(Role::Joiner, &transcript_a, &conf_b, &mut mac_scratch).unwrap());

    // Steps 9 & 10: Possession proofs
    let poss_a = Possession {
        signing: main_dev.signing_signer().sign_prehash(
            &PossessionKey::Signing.prehash(Role::Inviter, &transcript_a, &mut mac_scratch).unwrap(),
        ),
        service: main_dev.service_signer().sign_prehash(
            &PossessionKey::Service.prehash(Role::Inviter, &transcript_a, &mut mac_scratch).unwrap(),
        ),
    };
    let mut pbuf = [0u8; 160];
    relay_send(main_client, net, &opened.attempt, 9, poss_a.encode(&mut pbuf).unwrap());
    let _ = relay_read(&joiner_client, net, &opened.attempt, 9);

    let poss_b = Possession {
        signing: joiner.signing_signer().sign_prehash(
            &PossessionKey::Signing.prehash(Role::Joiner, &transcript_b, &mut mac_scratch).unwrap(),
        ),
        service: joiner.service_signer().sign_prehash(
            &PossessionKey::Service.prehash(Role::Joiner, &transcript_b, &mut mac_scratch).unwrap(),
        ),
    };
    relay_send(&joiner_client, net, &opened.attempt, 10, poss_b.encode(&mut pbuf).unwrap());
    let _ = relay_read(main_client, net, &opened.attempt, 10);

    // Step 11: Main builds Suite 2 add_device_with_parent, commits to Hub, sends ~4 KiB Evidence
    let mut body_buf = vec![0u8; MAX_BODY_V2];
    let mut wrap_buf = [0u8; MAX_ROTATION_WRAP_V2];
    let added = parent
        .add_device_with_parent(
            parent_cbor,
            &joiner_desc,
            &mut rng,
            keys,
            &mut scratch,
            (&mut body_buf, &mut wrap_buf),
        )
        .unwrap();
    let core_bytes = codec.decode(Form::SignedBody, added.body).unwrap().field(0).unwrap().encoded().to_vec();
    let core_hash = sha256(&core_bytes);
    let sig = main_dev.signing_signer().sign_prehash(&sha256(added.body));
    let mut signed_buf = vec![0u8; MAX_BODY_V2 + 128];
    let signed = signed_successor(added.body, &sig, &mut signed_buf).unwrap().to_vec();
    let wrap = added.wrap.to_vec();
    let body_bytes = added.body.to_vec();

    let mut att_buf = vec![0u8; transcript_a.len() + 512];
    let attestation = write_attestation(&codec, &transcript_a, [&conf_a, &conf_b], [&poss_a, &poss_b], &mut att_buf).unwrap();
    let mut ev_buf = vec![0u8; attestation.len() + 256];
    let ev_bytes = Evidence::write(
        &codec,
        attestation,
        &core_hash,
        |digest| Ok(main_dev.signing_signer().sign_prehash(digest)),
        &mut ev_buf,
    )
    .unwrap()
    .to_vec();
    if suite == Suite::V2 {
        assert!(ev_bytes.len() > 2_048 && ev_bytes.len() <= MAX_RELAY_MESSAGE, "Step 11 Evidence size {}", ev_bytes.len());
    }
    relay_send(main_client, net, &opened.attempt, 11, &ev_bytes);
    let got_ev = relay_read(&joiner_client, net, &opened.attempt, 11);
    assert_eq!(got_ev, ev_bytes);

    let commit_req = host_client::roster_commit(&signed, &[wrap.as_slice()]).unwrap();
    let next_state = parent.advance(&signed).unwrap();
    assert_eq!(
        main_client.mutate(net, Operation::RosterCommit, &commit_req),
        Ok(HostOutcome::Committed(next_state.checkpoint().head))
    );

    let verified_wrap = EnrollmentWrap::verify(&next_state, &next_state, &joiner.id, &wrap).unwrap();
    let opened_keys = match suite {
        Suite::V2 => verified_wrap.open_with_scratch(&joiner.xwing_seed, &mut scratch).unwrap(),
        Suite::V1 => verified_wrap.open(&joiner.x25519_secret).unwrap(),
    };
    assert_eq!(&*opened_keys.id, keys.0);
    assert_eq!(&*opened_keys.content, keys.1);

    (redeemed.grant, next_state, body_bytes, wrap)
}

fn run_pass(
    card: &mut boot::Card,
    link: &mut FirmwareLink,
    creds: &DeviceCredentials,
    min_suite: Suite,
    digest: &[u8; 32],
) -> (PassOutcome<Option<u16>>, Option<EpochKeys>) {
    let mut frame = vec![0xffu8; newt_core::frame::FRAME_BYTES];
    let mut pending: Option<PendingEpoch> = None;
    let mut opened: Option<EpochKeys> = None;
    let outcome = hub_loan::network(&mut frame, |room| {
        let mut c = OneBookCard { native: &mut card.fat, facts: &mut card.facts, state: STATE, lost: || false };
        let mut ready = hub_one_book::ready(&mut c, &creds.checkpoint.collection, digest, room).unwrap();
        let out = hub_one_book::run_reported_deferred::<_, _, HostPort, _>(
            link,
            &mut c,
            creds,
            min_suite,
            digest,
            None,
            &mut ready,
            room,
            &mut entropy(9_001),
            &mut || 0,
            &mut Default::default(),
            &mut pending,
        );
        // Deferred open_epoch runs strictly AFTER TLS work returns!
        if let Some(p) = pending.take() {
            opened = hub_one_book::open_epoch(creds, min_suite, p, room).ok();
        }
        out
    })
    .unwrap();
    (outcome, opened)
}

fn read_card_roster_and_newest(card: &mut boot::Card, at: &Checkpoint) -> (VerifiedRoster, Vec<u8>) {
    let mut part = Box::new([0u8; roster_state::PART]);
    let mut sector = [0u8; SECTOR];
    let mut work = roster_state::Work { part: &mut *part, sector: &mut sector };
    let mut file = RecordFile::roster(&mut card.fat, &mut card.facts, STATE).unwrap();
    let roster_state::Read::Roster(stored) =
        roster_state::read(&mut file, &HubWire, &at.collection, &mut work)
    else { panic!("expected saved NHR2 roster") };
    let newest = roster_state::piece::<_, HubWire>(&mut file, &stored, roster_state::Piece::Newest, &mut work)
        .unwrap()
        .to_vec();
    let mut slot = None;
    if at.version == 0 {
        VerifiedRoster::genesis_into(&mut slot, P256::of::<HostPort>(), &at.collection, &newest).unwrap();
    } else {
        VerifiedRoster::from_body_into(&mut slot, P256::of::<HostPort>(), at, &newest).unwrap();
    }
    (slot.unwrap(), newest)
}

fn main() {
    let hub = LiveHub::start(Some(2));
    let mut net = hub.https();
    let codec = Codec::new(&V1Bounds, p256_point);

    // 1. Suite 2 Genesis (suite = 2, min_suite = 2, 1,216 B X-Wing wrap_pk)
    let founder = Device::new(1);
    let genesis = {
        let initial = founder.descriptor(Suite::V2, 1);
        let mut gbuf = [0u8; MAX_GENESIS_V2];
        encode_genesis(&codec, Suite::V2, Suite::V2, &initial, &mut gbuf).unwrap().to_vec()
    };
    assert_eq!(genesis.len(), 1_377, "Suite 2 genesis size");
    let collection = sha256(&genesis);
    let founder_grant = [0x21u8; 16];
    let (st, _) = post_raw_ip(
        &mut net,
        "setup/public-first",
        "192.0.2.1",
        &public_setup_request(founder_grant, &genesis, &founder),
    );
    assert_eq!(st, 200, "Suite 2 public_first genesis enrollment failed");
    let main_client = hub.client(founder_grant, collection, &founder);
    let id_key = [0x33u8; 32];
    let content_key = [0x44u8; 32];
    let mut state = VerifiedRoster::genesis(P256::HOST, &collection, &genesis).unwrap();
    assert_eq!((state.suite(), state.min_suite()), (Suite::V2, Suite::V2));
    let mut last_cbor = genesis.clone();
    let mut members: Vec<(Device, [u8; 16])> = vec![(founder.clone(), founder_grant)];

    // Persist founder NHJ1-v2 with monotonic (suite=2, min_suite=2) and prove downgrade refusal.
    let mut founder_card = boot::Card::new();
    {
        let mut j = SuiteCardJournal::new(
            HubJournalFile::new(&mut founder_card.fat, &mut founder_card.facts, STATE).unwrap(),
            JournalSuite { suite: 2, min_suite: 2 },
        );
        assert_eq!(j.commit(&[0x5a; 80]), JournalSaved::Saved);
    }
    founder_card.boot();
    {
        let mut j = SuiteCardJournal::new(
            HubJournalFile::new(&mut founder_card.fat, &mut founder_card.facts, STATE).unwrap(),
            JournalSuite { suite: 1, min_suite: 1 },
        );
        assert_ne!(j.commit(&[0x5a; 80]), JournalSaved::Saved, "NHJ1-v2 must refuse min_suite 2->1 downgrade");
    }
    {
        let mut inner = CardJournal(HubJournalFile::new(&mut founder_card.fat, &mut founder_card.facts, STATE).unwrap());
        let mut out = [0u8; MAX_JOURNAL];
        let (load, suite) = inner.load_with_suite(&mut out);
        assert_eq!(load, JournalLoad::Loaded(80));
        assert_eq!(suite, JournalSuite { suite: 2, min_suite: 2 });
    }
    println!("PASS 1. Suite 2 Genesis (1,377 B, suite=2, min_suite=2) + NHJ1-v2 monotonic persistence");

    // 2. Negative control: real hub-server refuses Suite 1 joiner descriptor on Suite 2 collection.
    {
        let probe_dev = Device::new(90);
        let open_reply = main_client.call(&mut net, Operation::PairingOpen, &[0x80]).unwrap();
        let opened = wire_pairing::Opened::decode(&open_reply).unwrap();
        let wrong_v1_desc = probe_dev.descriptor(Suite::V1, 2);
        let mut rbuf = vec![0u8; 512];
        let (st, _) = post_raw_ip(
            &mut net,
            "pairing/redeem",
            "192.0.2.90",
            wire_pairing::redeem_code(opened.code, &wrong_v1_desc, &mut rbuf).unwrap(),
        );
        assert_eq!(st, 403, "real hub-server must refuse Suite 1 joiner descriptor on Suite 2 collection");
        let mut cbuf = [0u8; 24];
        let creq = {
            let mut enc = Encoder::new(&mut cbuf);
            enc.array(1).unwrap();
            enc.bytes(&opened.attempt).unwrap();
            enc.finish()
        };
        main_client.call(&mut net, Operation::PairingCancel, creq).unwrap();
    }

    // 3. 11-step Agile Pairing for 7 more Suite 2 readers -> 8 active Suite 2 devices!
    for tag in 2u8..=8u8 {
        let peer = Device::new(tag);
        let (grant, next_state, body_bytes, _) = pair_suite2_device_e2e(
            &hub,
            &mut net,
            &main_client,
            &founder,
            &peer,
            &state,
            &last_cbor,
            (&id_key, &content_key),
            200 + u64::from(tag),
        );
        state = next_state;
        last_cbor = body_bytes;
        members.push((peer, grant));
    }
    assert_eq!(members.len(), 8);
    assert_eq!(state.checkpoint().version, 7);
    println!("PASS 2. 11-step Agile Pairing x7 (17-element PairStart V2_ONLY + Step 11 Evidence) -> 8 Suite 2 devices");

    // 4. Provision Suite 2 Paper Recovery Backup (exact 110-char format + RECOVERY_XWING_V2_INFO)
    let backup_secret = sha256(b"suite2-recovery-backup-secret");
    let backup = Backup::new(&backup_secret, &[0xa5; 16]);
    let paper_code = backup.encode();
    assert_eq!(paper_code.len(), ENTRY_LEN);
    assert_eq!(ENTRY_LEN, 110);
    let parsed_backup = Backup::decode(&*paper_code).unwrap();
    let rec_xwing_seed = parsed_backup.xwing_wrap_seed().unwrap();
    let mut scratch = vec![0u8; xwing::SCRATCH_MIN_RAW];
    let rec_xwing_pk = parsed_backup.xwing_wrap_public(&mut scratch).unwrap();
    let rec_dev = Device::new(99);
    let rec_desc = {
        let mut out = vec![0u8; 1_500];
        encode_recovery(&codec, &rec_dev.id, &rec_dev.signing_pub, &rec_dev.service_pub, &rec_xwing_pk, &mut out)
            .unwrap()
            .to_vec()
    };
    {
        let at = state.checkpoint();
        let next_ver = at.version + 1;
        let mut core_buf = vec![0u8; 16_384];
        let mut enc = Encoder::new(&mut core_buf);
        enc.array(11).unwrap();
        for v in [Form::Core as u64, 1, 2] { enc.uint(v).unwrap(); }
        enc.bytes(&at.collection).unwrap();
        enc.bytes(&at.head).unwrap();
        for v in [4u64, next_ver, at.epoch] { enc.uint(v).unwrap(); }
        let mut sorted: Vec<&Device> = members.iter().map(|(d, _)| d).collect();
        sorted.sort_by_key(|d| d.id);
        enc.array(sorted.len()).unwrap();
        for d in &sorted {
            let role = if d.id == founder.id { 1 } else { 2 };
            enc.raw(&d.descriptor(Suite::V2, role)).unwrap();
        }
        enc.raw(&rec_desc).unwrap();
        enc.uint(2).unwrap();
        let core_bytes = codec.validate(Form::Core, enc.finish()).unwrap().to_vec();
        let core_hash = sha256(&core_bytes);

        // Seal Suite 2 wrap to Recovery Backup X-Wing public key
        let pk_hash = newt_hub_protocol::crypto::wrap_pk_hash_v2(&rec_xwing_pk);
        let mut hdr_buf = [0u8; 160];
        let hdr = {
            let mut h = Encoder::new(&mut hdr_buf);
            h.array(9).unwrap();
            h.uint(Form::WrapHeader as u64).unwrap();
            h.bytes(&core_hash).unwrap();
            h.uint(next_ver).unwrap();
            h.uint(at.epoch).unwrap();
            h.bytes(&at.collection).unwrap();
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
            let mut penc = Encoder::new(&mut payload[..70]);
            penc.array(3).unwrap();
            penc.uint(Form::WrapPayload as u64).unwrap();
            penc.bytes(&id_key).unwrap();
            penc.bytes(&content_key).unwrap();
        }
        let mut rng = entropy(399);
        let sealed = seal_wrap_v2(&mut rng, &rec_xwing_pk, &info, &hdr, &mut payload[..70], &mut scratch).unwrap();
        payload[70..].copy_from_slice(&sealed.tag);
        let mut wbuf = vec![0u8; MAX_ROTATION_WRAP_V2];
        let mut we = Encoder::new(&mut wbuf);
        we.array(4).unwrap();
        we.uint(Form::Wrap as u64).unwrap();
        we.raw(&hdr).unwrap();
        we.bytes(&sealed.encapsulation).unwrap();
        we.bytes(&payload).unwrap();
        let wrap = codec.validate(Form::Wrap, we.finish()).unwrap().to_vec();

        // Carry forward existing commitments from `last_cbor` (SignedBody) + add recovery commitment!
        let last_body = codec.decode(Form::SignedBody, &last_cbor).unwrap();
        let mut commits: Vec<([u8; 16], u64, [u8; 32])> = last_body
            .field(1)
            .unwrap()
            .items()
            .unwrap()
            .map(|item| {
                let c = codec.decode(Form::Commitment, item.unwrap().encoded()).unwrap();
                (
                    c.field(0).unwrap().bytes().unwrap().try_into().unwrap(),
                    c.field(1).unwrap().uint().unwrap(),
                    c.field(2).unwrap().bytes().unwrap().try_into().unwrap(),
                )
            })
            .collect();
        commits.push((rec_dev.id, next_ver, sha256(&wrap)));
        commits.sort_by_key(|(id, _, _)| *id);

        let mut bbuf = vec![0u8; 16_384];
        let mut be = Encoder::new(&mut bbuf);
        be.array(4).unwrap();
        be.uint(Form::SignedBody as u64).unwrap();
        be.raw(&core_bytes).unwrap();
        be.array(commits.len()).unwrap();
        for (id, ver, dig) in &commits {
            be.array(3).unwrap();
            be.bytes(id).unwrap();
            be.uint(*ver).unwrap();
            be.bytes(dig).unwrap();
        }
        be.null().unwrap();
        let body = codec.validate(Form::SignedBody, be.finish()).unwrap().to_vec();
        let sig = founder.signing_signer().sign_prehash(&sha256(&body));
        let mut sbuf = vec![0u8; 16_384];
        let signed = signed_successor(&body, &sig, &mut sbuf).unwrap().to_vec();
        let next_state = state.advance(&signed).unwrap();
        let creq = host_client::roster_commit(&signed, &[wrap.as_slice()]).unwrap();
        assert_eq!(
            main_client.mutate(&mut net, Operation::RosterCommit, &creq),
            Ok(HostOutcome::Committed(next_state.checkpoint().head))
        );
        state = next_state;
        let _ = body;
    }
    assert_eq!(state.checkpoint().version, 8);
    println!("PASS 3. Suite 2 Paper Recovery Backup (110-char code + X-Wing wrap_pk) provisioned -> 8 devices + 1 recovery (v8)");

    // 5. Paginated RosterRead(limit = 1) walking the full 8-successor Suite 2 chain (> 45 KiB)
    //    inside the 24 KiB REPLY budget on BOTH founder and survivor!
    let founder_creds = founder.credentials(
        founder_grant,
        Checkpoint { collection, version: 0, epoch: 0, head: collection },
        Suite::V2,
        id_key,
        content_key,
    );
    let mut survivor_creds = members[2].0.credentials(
        members[2].1,
        Checkpoint { collection, version: 0, epoch: 0, head: collection },
        Suite::V2,
        id_key,
        content_key,
    );
    let digest_a = [0xa1; 32];
    let digest_b = [0xb2; 32];
    // Seed 2 encrypted books in epoch 0 on real hub-server.
    for (digest, seed) in [(digest_a, 10u64), (digest_b, 11u64)] {
        let bid = book_id(&id_key, &collection, &digest);
        let mut ebuf = [0u8; 1_024];
        let env = wire_client::seal_position(
            &mut entropy(seed),
            &content_key,
            &Position {
                book: bid,
                revision: 1,
                predecessor: None,
                binding: Binding::Writer(state.checkpoint()),
                locator: &support::vector("Locator"),
            },
            &mut ebuf,
        )
        .unwrap();
        let upload = host_client::record_cas(None, env).unwrap();
        assert!(matches!(main_client.mutate(&mut net, Operation::RecordCas, &upload), Ok(HostOutcome::Committed(_))));
    }

    let mut link = FirmwareLink::new(hub.https());
    let (out, ep) = run_pass(&mut founder_card, &mut link, &founder_creds, Suite::V2, &digest_a);
    assert_eq!(out, PassOutcome::Desk(Turn::Done(Ended::Waiting)));
    assert!(ep.is_none());
    assert_eq!(link.roster_reads, 8, "founder must paginate all 8 successors 1 per page");
    assert!(link.max_roster_reply <= hub_loan::REPLY, "max page {} > 24 KiB", link.max_roster_reply);

    let mut survivor_card = boot::Card::new();
    let mut slink = FirmwareLink::new(hub.https());
    let (sout, sep) = run_pass(&mut survivor_card, &mut slink, &survivor_creds, Suite::V2, &digest_a);
    assert_eq!(sout, PassOutcome::Desk(Turn::Done(Ended::Waiting)));
    assert!(sep.is_none());
    assert_eq!(slink.roster_reads, 8, "survivor must paginate all 8 successors 1 per page");
    println!(
        "PASS 4. Paginated RosterRead(limit=1) walked 8 Suite 2 successors + Sync (max page = {} B <= {} B)",
        link.max_roster_reply,
        hub_loan::REPLY
    );

    // 6. Negative control: empty has_more = 1 page fails closed immediately on page 1!
    {
        let mut bad_card = boot::Card::new();
        let mut bad_link = FirmwareLink::new(hub.https());
        bad_link.inject_empty_has_more = true;
        let (bout, _) = run_pass(&mut bad_card, &mut bad_link, &founder_creds, Suite::V2, &digest_a);
        assert_eq!(bout, PassOutcome::Refused, "empty has_more=1 loop must fail closed");
        assert_eq!(bad_link.roster_reads, 1, "empty has_more=1 must stop on page 1 without looping");
    }

    // 7. 8-Device + Recovery Backup Removal CutoverCommit using real firmware storage flow:
    //    Removal::new_with_parent -> sort_local -> stage_batches (TLS) -> close TLS ->
    //    assemble_commit (zero heap, 24 KiB ML-KEM scratch) -> NHC2 -> sign -> publish_from_card!
    let founder_at_v8 = founder.credentials(founder_grant, state.checkpoint(), Suite::V2, id_key, content_key);
    let (card_roster, newest_cbor) = read_card_roster_and_newest(&mut founder_card, &state.checkpoint());
    let victim_id = members[1].0.id;
    let mut plan_buf = vec![0u8; MAX_BODY_V2];
    let plan = Removal::new_with_parent(&card_roster, &newest_cbor, victim_id, &mut plan_buf).unwrap();

    let mut frame = vec![0u8; newt_core::frame::FRAME_BYTES];
    let local = {
        let mut c = OneBookCard { native: &mut founder_card.fat, facts: &mut founder_card.facts, state: STATE, lost: || false };
        removal::sort_local(&mut c, &collection, &id_key, &mut frame).unwrap()
    };
    assert!(matches!(local, LocalScan::Sorted(_)));

    let mut key_record = [0u8; CUTOVER_RECORD];
    let next_content_key = *entropy(700).key().unwrap();
    seal_cutover_key(&mut entropy(701), &SEALING_KEY, &collection, &plan.intent, &plan.core, &next_content_key, &mut key_record).unwrap();
    {
        let mut file = RecordFile::cutover(&mut founder_card.fat, &mut founder_card.facts, STATE).unwrap();
        let mut dummy_key = [0u8; CUTOVER_RECORD];
        let mut dummy_pkg = vec![0u8; MAX_PACKAGE];
        let mut work = CutoverWork { sector: frame.first_chunk_mut::<SECTOR>().unwrap(), key: &mut dummy_key, package: &mut dummy_pkg };
        let empty = journal::read::<_, WireSha256>(&mut file, &mut work).unwrap();
        journal::prepare::<_, WireSha256>(&mut file, &empty, &plan.target, &key_record, work.sector).held().unwrap();
    }
    let mut stored = {
        let mut file = RecordFile::cutover(&mut founder_card.fat, &mut founder_card.facts, STATE).unwrap();
        let mut k = [0u8; CUTOVER_RECORD];
        let mut p = vec![0u8; MAX_PACKAGE];
        let mut work = CutoverWork { sector: frame.first_chunk_mut::<SECTOR>().unwrap(), key: &mut k, package: &mut p };
        journal::read::<_, WireSha256>(&mut file, &mut work).unwrap()
    };

    // Stage batches over TLS -> returns ReadyToAssemble BEFORE any ML-KEM runs!
    let (inventory, manifest_root) = {
        let mut stage_link = FirmwareLink::new(hub.https());
        let mut cursor = None;
        let mut stage_pkg = vec![0u8; MAX_PACKAGE];
        let stage_res = hub_loan::network_with(&mut frame, |room, stage_work| {
            let mut c = OneBookCard { native: &mut founder_card.fat, facts: &mut founder_card.facts, state: STATE, lost: || false };
            removal::stage_batches::<_, _, HostPort, _>(
                &mut stage_link,
                &mut c,
                &founder_at_v8,
                Suite::V2,
                &plan,
                &next_content_key,
                room,
                stage_work,
                &mut stage_pkg,
                &mut entropy(702),
                &mut stored,
                true,
                &local,
                &mut cursor,
            )
        })
        .unwrap();
        match stage_res {
            Stage::ReadyToAssemble { inventory, manifest_root } => (inventory, manifest_root),
            _ => panic!("expected Stage::ReadyToAssemble"),
        }
    };
    // TLS link is DROPPED here! Now assemble Suite 2 CutoverCommit strictly with TLS closed!
    let mut out_and_scratch = vec![0u8; newt_core::frame::FRAME_BYTES];
    let draft_len = {
        let mut c = OneBookCard { native: &mut founder_card.fat, facts: &mut founder_card.facts, state: STATE, lost: || false };
        removal::assemble_commit::<_, HostPort, _>(
            &mut c,
            &founder_at_v8,
            Suite::V2,
            &plan,
            &inventory,
            &manifest_root,
            &next_content_key,
            &mut entropy(703),
            &mut frame,
            &mut out_and_scratch,
        )
        .unwrap()
    };
    assert!(
        draft_len > 16_384 && draft_len <= MAX_PACKAGE,
        "8-device + recovery Suite 2 CutoverCommit draft_len = {draft_len} B (must exercise NHC2 > 16 KiB and <= {MAX_PACKAGE} B)"
    );
    let draft_tag = removal::draft_tag(&SEALING_KEY, &next_content_key, &out_and_scratch[..draft_len]);
    let (offset, digest_to_sign) = removal::draft_signature(P256::HOST, &out_and_scratch[..draft_len], &plan).unwrap();
    let sig = ecdsa::sign::<HostPort>(&founder.signing, &digest_to_sign, &mut entropy(704)).unwrap();

    // Freeze Prepared -> Signed in NHC2 via Frontier::resume + draft_matches_root + frontier.freeze
    // (exact production firmware sequence from hub_remove.rs::assemble_and_freeze) and cold-boot!
    {
        let mut file = RecordFile::cutover(&mut founder_card.fat, &mut founder_card.facts, STATE).unwrap();
        let mut k = [0u8; CUTOVER_RECORD];
        let mut frontier_bytes = [0u8; STATE_BYTES];
        let sector = frame.first_chunk_mut::<SECTOR>().unwrap();
        let mut work = CutoverWork { sector, key: &mut k, package: &mut frontier_bytes };
        let mut cur = journal::read::<_, WireSha256>(&mut file, &mut work).unwrap();
        let mac = removal::FrontierMac(&next_content_key);
        let frontier = Frontier::resume(&mut cur, &mut frontier_bytes, &inventory, &mac).unwrap();
        let root = frontier.root::<WireSha256>().unwrap();
        assert_eq!(root, manifest_root);
        assert!(removal::draft_matches_root(
            P256::HOST,
            &out_and_scratch[..draft_len],
            &plan,
            inventory.count,
            &root,
        ));
        frontier
            .freeze::<_, WireSha256>(&mut file, &out_and_scratch[..draft_len], &draft_tag, sector)
            .held()
            .unwrap();
        let mut p = vec![0u8; MAX_PACKAGE];
        let mut work2 = CutoverWork { sector, key: &mut k, package: &mut p };
        let prep = journal::read::<_, WireSha256>(&mut file, &mut work2).unwrap();
        assert_eq!(prep.phase(), Phase::Prepared(draft_len));
        journal::sign::<_, WireSha256>(&mut file, &prep, offset, &sig, work2.sector).held().unwrap();
        let sgn = journal::read::<_, WireSha256>(&mut file, &mut work2).unwrap();
        assert_eq!(sgn.phase(), Phase::Signed(draft_len));
    }
    founder_card.boot();

    let new_head = {
        let mut pub_link = FirmwareLink::new(hub.https());
        let mut loan = vec![0u8; newt_core::frame::FRAME_BYTES];
        let mut c = OneBookCard { native: &mut founder_card.fat, facts: &mut founder_card.facts, state: STATE, lost: || false };
        removal::publish_from_card::<_, _, HostPort, _>(
            &mut pub_link,
            &mut c,
            &founder_at_v8,
            Suite::V2,
            &SEALING_KEY,
            &plan,
            draft_len,
            &mut loan,
            &mut entropy(705),
        )
        .expect("publish_from_card must commit 8-device + recovery Suite 2 CutoverCommit")
    };
    println!("PASS 5. 8-device + Recovery Backup Suite 2 Removal CutoverCommit ({draft_len} B via NHC2 -> publish_from_card)");

    // 8. Survivor adopts epoch 1 via paginated RosterRead + deferred open_epoch (after TLS closes)
    //    and syncs migrated books in epoch 1!
    survivor_card.boot();
    let mut slink2 = FirmwareLink::new(hub.https());
    let (rot_out, rot_keys) = run_pass(&mut survivor_card, &mut slink2, &survivor_creds, Suite::V2, &digest_a);
    assert_eq!(rot_out, PassOutcome::Rotation);
    let epoch_keys = rot_keys.expect("survivor must open Suite 2 rotation wrap via deferred open_epoch");
    assert_eq!(epoch_keys.checkpoint().head, new_head);
    assert_eq!(epoch_keys.checkpoint().epoch, 1);
    assert_eq!(epoch_keys.checkpoint().version, 9);
    survivor_creds.checkpoint = epoch_keys.checkpoint();
    survivor_creds.keys.as_mut().unwrap().content = Zeroizing::new(next_content_key);
    for d in [&digest_a, &digest_b] {
        survivor_card.boot();
        let (sync_out, _) = run_pass(&mut survivor_card, &mut slink2, &survivor_creds, Suite::V2, d);
        assert_eq!(sync_out, PassOutcome::Desk(Turn::Done(Ended::Waiting)));
    }

    // Verify Recovery Backup X-Wing key opens its Suite 2 rotation wrap from real hub-server!
    {
        let mut r_final = card_roster.clone();
        let next_roster_page = {
            let mut rbuf = [0u8; 512];
            let req = wire_client::roster::read_page(Some(&state.checkpoint().head), 1, &mut rbuf).unwrap();
            let rep = main_client.call(&mut net, Operation::RosterRead, req.request()).unwrap();
            let page = wire_client::roster::chain_page(P256::HOST, &rep).unwrap();
            page.into_iter().next().unwrap().unwrap().encoded().to_vec()
        };
        r_final.advance_in_place(&next_roster_page).unwrap();
        assert_eq!(r_final.checkpoint().head, new_head);
        // Verify hub-server refuses cross-device /v1/wrap/read for recovery member, AND
        // verify the Recovery Backup's Suite 2 X-Wing rotation wrap inside the committed NHC2
        // package opens with `rec_xwing_seed` derived from the 110-char paper code!
        assert!(
            main_client
                .call(&mut net, Operation::WrapRead, &host_client::wrap_read(&new_head, &rec_dev.id))
                .is_err(),
            "hub-server must refuse cross-device wrap/read"
        );
        // `offset + 64` is the exact byte immediately after `signed_successor` in `[intent, signed_successor, [wraps...]]`.
        let mut cursor = &out_and_scratch[offset + 64..draft_len];
        assert_eq!(cursor[0], 0x80 + 8, "expected 8 rotation wraps (7 surviving devices + 1 recovery)");
        cursor = &cursor[1..];
        let mut opened_rec = false;
        for _ in 0..8 {
            let mut end = cursor.len();
            // Find the exact end of this CBOR Wrap by decoding its 4-item prefix.
            let mut dec_slice = cursor;
            while dec_slice.len() > 4 {
                if codec.validate(Form::Wrap, dec_slice).is_ok() {
                    end = dec_slice.len();
                    break;
                }
                dec_slice = &dec_slice[..dec_slice.len() - 1];
            }
            let raw = &cursor[..end];
            if let Ok(ew) = EnrollmentWrap::verify(&r_final, &r_final, &rec_dev.id, raw) {
                let rec_keys = ew.open_with_scratch(&rec_xwing_seed, &mut scratch).unwrap();
                assert_eq!(&*rec_keys.id, &id_key);
                assert_eq!(&*rec_keys.content, &next_content_key);
                opened_rec = true;
            }
            cursor = &cursor[end..];
        }
        assert!(cursor.is_empty(), "all 8 rotation wraps must parse cleanly");
        assert!(opened_rec, "Recovery Backup X-Wing keypair must open its Suite 2 rotation wrap");
    }
    println!("PASS 6. Survivor deferred open_epoch + epoch 1 sync + Recovery Backup X-Wing rotation wrap verified");

    // 9. Negative controls:
    //    a) Real hub-server refuses Suite 1 successor downgrade on min_suite = 2 collection
    //    b) Client with min_suite = 2 refuses Suite 1 collection from real hub-server
    //    c) Client with min_suite = 1 preserves Suite 1 read-only/sync compatibility
    {
        // (a) Craft a Suite 1 downgrade core on our live Suite 2 collection and assert hub-server rejects it!
        let at_v9 = survivor_creds.checkpoint;
        let mut bad_core_buf = vec![0u8; 4_096];
        let mut enc = Encoder::new(&mut bad_core_buf);
        enc.array(11).unwrap();
        for v in [Form::Core as u64, 1, 1] { enc.uint(v).unwrap(); } // suite = 1 downgrade!
        enc.bytes(&at_v9.collection).unwrap();
        enc.bytes(&at_v9.head).unwrap();
        for v in [1u64, at_v9.version + 1, at_v9.epoch] { enc.uint(v).unwrap(); }
        enc.array(1).unwrap();
        enc.raw(&founder.descriptor(Suite::V1, 1)).unwrap();
        enc.null().unwrap();
        enc.uint(1).unwrap(); // min_suite = 1 downgrade!
        let bad_core = enc.finish().to_vec();
        let mut bad_body_buf = vec![0u8; 4_096];
        let mut be = Encoder::new(&mut bad_body_buf);
        be.array(4).unwrap();
        be.uint(Form::SignedBody as u64).unwrap();
        be.raw(&bad_core).unwrap();
        be.array(0).unwrap();
        be.null().unwrap();
        let bad_body = be.finish().to_vec();
        let bad_sig = founder.signing_signer().sign_prehash(&sha256(&bad_body));
        let mut bad_signed_buf = vec![0u8; 4_096];
        let bad_signed = signed_successor(&bad_body, &bad_sig, &mut bad_signed_buf).unwrap().to_vec();
        let bad_req = host_client::roster_commit(&bad_signed, &[] as &[&[u8]]).unwrap();
        assert!(
            main_client.mutate(&mut net, Operation::RosterCommit, &bad_req).is_err(),
            "real hub-server must refuse Suite 1 downgrade successor on min_suite=2 collection"
        );

        let hub_v1 = LiveHub::start(Some(2));
        let mut net_v1 = hub_v1.https();
        let d1 = Device::new(50);
        let gen_v1 = {
            let initial = d1.descriptor(Suite::V1, 1);
            let mut gbuf = [0u8; 512];
            encode_genesis(&codec, Suite::V1, Suite::V1, &initial, &mut gbuf).unwrap().to_vec()
        };
        let col_v1 = sha256(&gen_v1);
        let grant_v1 = [0x55u8; 16];
        let (st, _) = post_raw_ip(
            &mut net_v1,
            "setup/public-first",
            "192.0.2.50",
            &public_setup_request(grant_v1, &gen_v1, &d1),
        );
        assert_eq!(st, 200);
        let creds_v1 = d1.credentials(
            grant_v1,
            Checkpoint { collection: col_v1, version: 0, epoch: 0, head: col_v1 },
            Suite::V1,
            id_key,
            content_key,
        );
        let mut c_refuse = boot::Card::new();
        let mut l_refuse = FirmwareLink::new(hub_v1.https());
        let (out_refuse, _) = run_pass(&mut c_refuse, &mut l_refuse, &creds_v1, Suite::V2, &digest_a);
        assert_eq!(out_refuse, PassOutcome::Refused, "min_suite=2 must refuse Suite 1 collection from real hub-server");

        let mut c_ok = boot::Card::new();
        let mut l_ok = FirmwareLink::new(hub_v1.https());
        let (out_ok, _) = run_pass(&mut c_ok, &mut l_ok, &creds_v1, Suite::V1, &digest_a);
        assert_eq!(out_ok, PassOutcome::Desk(Turn::Done(Ended::Current)), "min_suite=1 must keep Suite 1 compatibility");
    }
    println!("PASS 7. Negative controls (Suite 1 joiner 403, Suite 1 successor downgrade refusal, min_suite=2 client refusal, empty has_more=1 refusal, min_suite=1 compatibility)");

    test_kind8_with_recovery(&codec);
    println!("PASS 8. Live Suite 1 -> kind = 8 -> Suite 2 upgrade WITH Recovery Backup (wrong code rejected, real hub-server commit, peer catch-up, same 110-char paper code kind = 7 recovery & min_suite downgrade refusal)");

    test_kind8_solo_power_cuts(&codec);
    println!("PASS 9. Live Suite 1 -> kind = 8 -> Suite 2 WITHOUT Recovery Backup + Staging/Prepared power-cut recovery verified");
    println!("PASS Suite 2 real hub-server E2E loopback complete");
}

fn prepare_cutover_journal(
    card: &mut boot::Card,
    collection: &[u8; 32],
    plan: &Removal,
    target: &[u8; 16],
    next_content_key: &[u8; 32],
    seed: u64,
    frame: &mut [u8],
) -> journal::Stored {
    let mut key_rec = [0u8; CUTOVER_RECORD];
    seal_cutover_key(
        &mut entropy(seed),
        &SEALING_KEY,
        collection,
        &plan.intent,
        &plan.core,
        next_content_key,
        &mut key_rec,
    )
    .unwrap();
    let mut file = RecordFile::cutover(&mut card.fat, &mut card.facts, STATE).unwrap();
    let mut dk = [0u8; CUTOVER_RECORD];
    let mut dp = vec![0u8; MAX_PACKAGE];
    let mut cw = CutoverWork { sector: frame.first_chunk_mut::<SECTOR>().unwrap(), key: &mut dk, package: &mut dp };
    let empty = journal::read::<_, WireSha256>(&mut file, &mut cw).unwrap();
    journal::prepare::<_, WireSha256>(&mut file, &empty, target, &key_rec, cw.sector).held().unwrap();
    journal::read::<_, WireSha256>(&mut file, &mut cw).unwrap()
}

fn freeze_cutover_draft(
    card: &mut boot::Card,
    plan: &Removal,
    inv: &newt_core::hub_cutover::Inventory,
    mroot: &[u8; 32],
    next_content_key: &[u8; 32],
    draft: &[u8],
    frame: &mut [u8],
) {
    let tag = removal::draft_tag(&SEALING_KEY, next_content_key, draft);
    let mut file = RecordFile::cutover(&mut card.fat, &mut card.facts, STATE).unwrap();
    let mut k = [0u8; CUTOVER_RECORD];
    let mut fbuf = [0u8; STATE_BYTES];
    let sector = frame.first_chunk_mut::<SECTOR>().unwrap();
    let mut cw = CutoverWork { sector, key: &mut k, package: &mut fbuf };
    let mut cur = journal::read::<_, WireSha256>(&mut file, &mut cw).unwrap();
    let mac = removal::FrontierMac(next_content_key);
    let frontier = Frontier::resume(&mut cur, &mut fbuf, inv, &mac).unwrap();
    let root = frontier.root::<WireSha256>().unwrap();
    assert_eq!(root, *mroot);
    assert!(removal::draft_matches_root(P256::HOST, draft, plan, inv.count, &root));
    frontier.freeze::<_, WireSha256>(&mut file, draft, &tag, sector).held().unwrap();
}

fn resume_prepared_upgrade_and_sign(
    card: &mut boot::Card,
    signer: &Device,
    parent: &Checkpoint,
    expected_key: &[u8; 32],
    draft_len: usize,
    seed: u64,
    frame: &mut [u8],
) -> (Removal, Vec<u8>, usize) {
    use newt_hub_protocol::device::seal::open_cutover_key;
    use removal::{CutoverKind, upgrade::{SavedParent, plan_from_saved}};

    let mut file = RecordFile::cutover(&mut card.fat, &mut card.facts, STATE).unwrap();
    let mut k = [0u8; CUTOVER_RECORD];
    let mut p = vec![0u8; MAX_PACKAGE];
    let sector = frame.first_chunk_mut::<SECTOR>().unwrap();
    let mut cw = CutoverWork { sector, key: &mut k, package: &mut p };
    let mut prep = journal::read::<_, WireSha256>(&mut file, &mut cw).unwrap();
    assert_eq!(prep.phase(), Phase::Prepared(draft_len));
    if !prep.can_sign() {
        journal::mirror_package::<_, WireSha256>(&mut file, &prep, cw.sector).held().unwrap();
        prep = journal::read::<_, WireSha256>(&mut file, &mut cw).unwrap();
    }
    let mut ibuf = [0u8; 128];
    let rem = plan_from_saved(P256::HOST, &cw.package[..draft_len], SavedParent::Exact(*parent), signer.id, CutoverKind::Upgrade, &mut ibuf).unwrap();
    let mut kc = *cw.key;
    let ok_key = open_cutover_key(&SEALING_KEY, &parent.collection, &rem.intent, &rem.core, &mut kc).unwrap();
    assert_eq!(*ok_key, *expected_key);
    assert!(removal::authentic_draft(&SEALING_KEY, &ok_key, &cw.package[..draft_len], prep.tag()));
    let (off, dig) = removal::draft_signature(P256::HOST, &cw.package[..draft_len], &rem).unwrap();
    let sig = ecdsa::sign::<HostPort>(&signer.signing, &dig, &mut entropy(seed)).unwrap();
    journal::sign::<_, WireSha256>(&mut file, &prep, off, &sig, cw.sector).held().unwrap();
    let mut sgn = journal::read::<_, WireSha256>(&mut file, &mut cw).unwrap();
    assert_eq!(sgn.phase(), Phase::Signed(draft_len));
    if !sgn.can_publish() {
        journal::mirror_package::<_, WireSha256>(&mut file, &sgn, cw.sector).held().unwrap();
        sgn = journal::read::<_, WireSha256>(&mut file, &mut cw).unwrap();
    }
    assert!(sgn.can_publish());
    (rem, cw.package[..draft_len].to_vec(), off)
}

fn test_kind8_with_recovery(codec: &Codec<'_>) {
    use newt_hub_protocol::{
        client::cutover as wire_cutover,
        crypto::seal_wrap,
        roster::UpgradePlan,
    };
    use newt_native_storage::hub_one_book::removal::upgrade::{
        self, UpgradeError, adopt_committed_cutover, encode_backup_anchor,
        plan_upgrade, recovery_v1_wrap_public, verify_and_derive_recovery_v2,
    };

    let hub_up = LiveHub::start(Some(4));
    let mut net_up = hub_up.https();
    let up_founder = Device::new(60);
    let up_peer = Device::new(61);
    let up_rec = Device::new(62);
    let up_repl = Device::new(63);
    let up_id_key = [0x41u8; 32];
    let up_content_0 = [0x42u8; 32];
    let up_content_1 = [0x43u8; 32];
    let up_content_2 = [0x44u8; 32];

    // (a) Real Suite 1 genesis on hub-server.
    let gen_v1 = {
        let initial = up_founder.descriptor(Suite::V1, 1);
        let mut gbuf = [0u8; 512];
        encode_genesis(codec, Suite::V1, Suite::V1, &initial, &mut gbuf).unwrap().to_vec()
    };
    let col_up = sha256(&gen_v1);
    let grant_f = [0x60u8; 16];
    let (st, _) = post_raw_ip(
        &mut net_up,
        "setup/public-first",
        "192.0.2.60",
        &public_setup_request(grant_f, &gen_v1, &up_founder),
    );
    assert_eq!(st, 200);
    let mut up_state = VerifiedRoster::genesis(P256::HOST, &col_up, &gen_v1).unwrap();
    let mut up_last_cbor = gen_v1.clone();
    let f_client = Client::new(ORIGIN, &hub_up.trust, grant_f, col_up, up_founder.service_signer()).unwrap();

    // (b) Enroll second Suite 1 device (`up_peer`) via full 11-step Suite 1 pairing!
    let (grant_p, next_state, body_v1, _) = pair_device_e2e(
        &hub_up,
        &mut net_up,
        &f_client,
        &up_founder,
        &up_peer,
        &up_state,
        &up_last_cbor,
        Suite::V1,
        (&up_id_key, &up_content_0),
        801,
    );
    up_state = next_state;
    up_last_cbor = body_v1;

    // (c) Provision Suite 1 Paper Recovery Backup (`kind = 4`) with real BackupAnchor & 110-char code!
    let f_creds_v0 = up_founder.credentials(grant_f, up_state.checkpoint(), Suite::V1, up_id_key, up_content_0);
    let mut anchor_buf = [0u8; 704];
    let anchor = encode_backup_anchor(codec, &f_creds_v0, &mut anchor_buf).unwrap().to_vec();
    let anchor_digest: [u8; 16] = sha256(&anchor)[..16].try_into().unwrap();
    let paper_secret = sha256(b"real-hub-suite1-to-suite2-paper-secret");
    let backup_v1 = Backup::new(&paper_secret, &anchor_digest);
    let paper_code = backup_v1.encode();
    assert_eq!(paper_code.len(), ENTRY_LEN);
    let rec_v1_pk = recovery_v1_wrap_public(&backup_v1).unwrap();
    let rec_desc_v1 = {
        let mut out = [0u8; 256];
        encode_recovery(codec, &up_rec.id, &up_rec.signing_pub, &up_rec.service_pub, &rec_v1_pk, &mut out)
            .unwrap()
            .to_vec()
    };
    {
        let at = up_state.checkpoint();
        let next_ver = at.version + 1;
        let mut cbuf = [0u8; 4_096];
        let mut enc = Encoder::new(&mut cbuf);
        enc.array(10).unwrap();
        for v in [Form::Core as u64, 1, 1] { enc.uint(v).unwrap(); }
        enc.bytes(&at.collection).unwrap();
        enc.bytes(&at.head).unwrap();
        for v in [4u64, next_ver, at.epoch] { enc.uint(v).unwrap(); }
        let mut devs = [(&up_founder, 1u8), (&up_peer, 2u8)];
        devs.sort_by_key(|(d, _)| d.id);
        enc.array(2).unwrap();
        for (d, role) in devs { enc.raw(&d.descriptor(Suite::V1, role)).unwrap(); }
        enc.raw(&rec_desc_v1).unwrap();
        let core_bytes = codec.validate(Form::Core, enc.finish()).unwrap().to_vec();
        let core_hash = sha256(&core_bytes);

        let mut hdr_buf = [0u8; 160];
        let hdr = {
            let mut h = Encoder::new(&mut hdr_buf);
            h.array(9).unwrap();
            h.uint(Form::WrapHeader as u64).unwrap();
            h.bytes(&core_hash).unwrap();
            h.uint(next_ver).unwrap();
            h.uint(at.epoch).unwrap();
            h.bytes(&at.collection).unwrap();
            h.uint(1).unwrap();
            h.bytes(&up_rec.id).unwrap();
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
            pe.bytes(&up_id_key).unwrap();
            pe.bytes(&up_content_0).unwrap();
        }
        let sealed = seal_wrap(&mut entropy(802), &rec_v1_pk, &info, &hdr, &mut payload[..70]).unwrap();
        payload[70..].copy_from_slice(&sealed.tag);
        let mut wbuf = [0u8; 256];
        let rec_wrap = {
            let mut we = Encoder::new(&mut wbuf);
            we.array(4).unwrap();
            we.uint(Form::Wrap as u64).unwrap();
            we.raw(&hdr).unwrap();
            we.bytes(&sealed.encapsulation).unwrap();
            we.bytes(&payload).unwrap();
            codec.validate(Form::Wrap, we.finish()).unwrap().to_vec()
        };

        let prev_body = codec.decode(Form::SignedBody, &up_last_cbor).unwrap();
        let mut commits: Vec<([u8; 16], u64, [u8; 32])> = prev_body
            .field(1).unwrap().items().unwrap()
            .map(|it| {
                let c = codec.decode(Form::Commitment, it.unwrap().encoded()).unwrap();
                (
                    c.field(0).unwrap().bytes().unwrap().try_into().unwrap(),
                    c.field(1).unwrap().uint().unwrap(),
                    c.field(2).unwrap().bytes().unwrap().try_into().unwrap(),
                )
            })
            .collect();
        commits.push((up_rec.id, next_ver, sha256(&rec_wrap)));
        commits.sort_by_key(|(id, _, _)| *id);

        let mut bbuf = [0u8; 4_096];
        let mut be = Encoder::new(&mut bbuf);
        be.array(4).unwrap();
        be.uint(Form::SignedBody as u64).unwrap();
        be.raw(&core_bytes).unwrap();
        be.array(commits.len()).unwrap();
        for (id, ver, dig) in &commits {
            be.array(3).unwrap();
            be.bytes(id).unwrap();
            be.uint(*ver).unwrap();
            be.bytes(dig).unwrap();
        }
        be.null().unwrap();
        let body = codec.validate(Form::SignedBody, be.finish()).unwrap().to_vec();
        let sig = up_founder.signing_signer().sign_prehash(&sha256(&body));
        let mut sbuf = [0u8; 4_200];
        let signed = signed_successor(&body, &sig, &mut sbuf).unwrap().to_vec();
        let next = up_state.advance(&signed).unwrap();
        let creq = host_client::roster_commit(&signed, &[rec_wrap.as_slice()]).unwrap();
        assert_eq!(
            f_client.mutate(&mut net_up, Operation::RosterCommit, &creq),
            Ok(HostOutcome::Committed(next.checkpoint().head))
        );
        up_state = next;
    }
    assert_eq!(up_state.suite(), Suite::V1);
    assert_eq!(up_state.min_suite(), Suite::V1);
    assert_eq!(up_state.checkpoint().version, 2);

    // Seed 2 epoch-0 books on real hub-server!
    let up_digest_1 = [0xd1u8; 32];
    let up_digest_2 = [0xd2u8; 32];
    for (dig, seed) in [(up_digest_1, 810u64), (up_digest_2, 811u64)] {
        let bid = book_id(&up_id_key, &col_up, &dig);
        let mut ebuf = [0u8; 1_024];
        let env = wire_client::seal_position(
            &mut entropy(seed),
            &up_content_0,
            &Position {
                book: bid,
                revision: 1,
                predecessor: None,
                binding: Binding::Writer(up_state.checkpoint()),
                locator: &support::vector("Locator"),
            },
            &mut ebuf,
        ).unwrap();
        let upload = host_client::record_cas(None, env).unwrap();
        assert!(matches!(f_client.mutate(&mut net_up, Operation::RecordCas, &upload), Ok(HostOutcome::Committed(_))));
    }

    // Founder syncs epoch 0 on Suite 1 (populates NHR2 at v2 + NHJ1-v2 at (1, 1)).
    let mut up_f_card = boot::Card::new();
    {
        let mut j = SuiteCardJournal::new(
            HubJournalFile::new(&mut up_f_card.fat, &mut up_f_card.facts, STATE).unwrap(),
            JournalSuite { suite: 1, min_suite: 1 },
        );
        assert_eq!(j.commit(b"nhj-v1-before-upgrade"), JournalSaved::Saved);
    }
    let f_creds_v1_start = up_founder.credentials(
        grant_f,
        Checkpoint { collection: col_up, version: 0, epoch: 0, head: col_up },
        Suite::V1,
        up_id_key,
        up_content_0,
    );
    let mut up_link = FirmwareLink::new(hub_up.https());
    let (o0, _) = run_pass(&mut up_f_card, &mut up_link, &f_creds_v1_start, Suite::V1, &up_digest_1);
    assert_eq!(o0, PassOutcome::Desk(Turn::Done(Ended::Waiting)));
    let f_creds_v2_at = up_founder.credentials(grant_f, up_state.checkpoint(), Suite::V2, up_id_key, up_content_0);

    // (d) Wrong 110-char paper code is rejected fail-closed with ZERO state mutation!
    let (card_roster, newest_cbor) = read_card_roster_and_newest(&mut up_f_card, &up_state.checkpoint());
    let wrong_code = Backup::new(&sha256(b"wrong-paper-code"), &anchor_digest).encode();
    let mut rec_v2_pk = [0x99u8; xwing::PK_LEN];
    let mut vscratch = vec![0x77u8; 32_768];
    assert_eq!(
        verify_and_derive_recovery_v2(&f_creds_v2_at, &card_roster, &newest_cbor, &*wrong_code, &mut vscratch, &mut rec_v2_pk),
        Err(UpgradeError::WrongPaperCode)
    );
    assert!(vscratch.iter().all(|&b| b == 0), "scratch must be wiped on wrong paper code");
    assert!(rec_v2_pk.iter().all(|&b| b == 0x99), "rec_v2_pk must be untouched on wrong paper code");
    {
        let mut j = SuiteCardJournal::preserve(HubJournalFile::new(&mut up_f_card.fat, &mut up_f_card.facts, STATE).unwrap());
        let mut out = [0u8; 64];
        let _ = j.load(&mut out);
        assert_eq!(j.loaded_suite, Some(JournalSuite { suite: 1, min_suite: 1 }));
    }

    // (e) Correct 110-char paper code -> derive Suite 2 rec_v2_pk -> plan_upgrade ->
    //     stage_batches (real TLS!) -> close TLS -> assemble_upgrade_commit -> NHC2 Prepared ->
    //     cold boot -> plan_from_saved (NO paper code!) -> sign -> NHC2 Signed ->
    //     cold boot -> publish_from_card -> adopt_committed_cutover -> NHJ1-v2 (2, 2)!
    vscratch.fill(0x77);
    verify_and_derive_recovery_v2(&f_creds_v2_at, &card_roster, &newest_cbor, &*paper_code, &mut vscratch, &mut rec_v2_pk).unwrap();
    assert!(vscratch.iter().all(|&b| b == 0), "scratch must be wiped after recovery derivation");

    let up_devices = [
        (&up_founder.id, up_founder.xwing_pub.as_slice()),
        (&up_peer.id, up_peer.xwing_pub.as_slice()),
    ];
    let up_rem = plan_upgrade(
        &card_roster, &newest_cbor, up_founder.id, &up_devices, Some(&rec_v2_pk), &mut vscratch,
    ).unwrap();

    let mut uframe = vec![0u8; newt_core::frame::FRAME_BYTES];
    let local_up = {
        let mut c = OneBookCard { native: &mut up_f_card.fat, facts: &mut up_f_card.facts, state: STATE, lost: || false };
        removal::sort_local(&mut c, &col_up, &up_id_key, &mut uframe).unwrap()
    };
    let mut up_stored = prepare_cutover_journal(
        &mut up_f_card, &col_up, &up_rem, &up_founder.id, &up_content_1, 812, &mut uframe,
    );
    let (up_inv, up_mroot) = {
        let mut slink = FirmwareLink::new(hub_up.https());
        let mut cursor = None;
        let mut spkg = vec![0u8; MAX_PACKAGE];
        let res = hub_loan::network_with(&mut uframe, |room, swork| {
            let mut c = OneBookCard { native: &mut up_f_card.fat, facts: &mut up_f_card.facts, state: STATE, lost: || false };
            removal::stage_batches::<_, _, HostPort, _>(
                &mut slink, &mut c, &f_creds_v2_at, Suite::V1, &up_rem, &up_content_1,
                room, swork, &mut spkg, &mut entropy(813), &mut up_stored, true, &local_up, &mut cursor,
            )
        }).unwrap();
        match res {
            Stage::ReadyToAssemble { inventory, manifest_root } => (inventory, manifest_root),
            _ => panic!("expected ReadyToAssemble for kind = 8"),
        }
    };
    let up_plan_obj = UpgradePlan {
        new_suite: Suite::V2,
        new_min_suite: Suite::V2,
        devices: &up_devices,
        recovery: Some(&rec_v2_pk),
    };
    let mut up_out = vec![0u8; newt_core::frame::FRAME_BYTES];
    let up_draft_len = {
        let mut c = OneBookCard { native: &mut up_f_card.fat, facts: &mut up_f_card.facts, state: STATE, lost: || false };
        upgrade::assemble_upgrade_commit::<_, HostPort, _>(
            &mut c, &f_creds_v2_at, Suite::V1, &up_rem, &up_plan_obj, &up_inv, &up_mroot,
            &up_content_1, &mut entropy(814), &mut uframe, &mut up_out,
        ).unwrap()
    };
    freeze_cutover_draft(&mut up_f_card, &up_rem, &up_inv, &up_mroot, &up_content_1, &up_out[..up_draft_len], &mut uframe);

    // Cold boot at Phase::Prepared -> resume via plan_from_saved WITHOUT paper code!
    up_f_card.boot();
    let (resumed_up_rem, signed_pkg_bytes, sig_off) = resume_prepared_upgrade_and_sign(
        &mut up_f_card, &up_founder, &up_state.checkpoint(), &up_content_1, up_draft_len, 815, &mut uframe,
    );

    // Cold boot at Phase::Signed -> publish_from_card to REAL hub-server -> adopt_committed_cutover!
    up_f_card.boot();
    let up_head = {
        let mut plink = FirmwareLink::new(hub_up.https());
        let mut loan = vec![0u8; newt_core::frame::FRAME_BYTES];
        let mut c = OneBookCard { native: &mut up_f_card.fat, facts: &mut up_f_card.facts, state: STATE, lost: || false };
        removal::publish_from_card::<_, _, HostPort, _>(
            &mut plink, &mut c, &f_creds_v2_at, Suite::V1, &SEALING_KEY, &resumed_up_rem, up_draft_len, &mut loan, &mut entropy(816),
        ).expect("real hub-server must commit kind = 8 Suite 1 -> Suite 2 upgrade")
    };
    let mut adopt_loan = vec![0xaau8; newt_core::frame::FRAME_BYTES];
    let (adopted_keys, _, _) = {
        let mut c = OneBookCard { native: &mut up_f_card.fat, facts: &mut up_f_card.facts, state: STATE, lost: || false };
        adopt_committed_cutover::<_, HostPort>(
            &mut c, &f_creds_v2_at, &SEALING_KEY, &resumed_up_rem, up_draft_len, &up_head, Suite::V1, &mut adopt_loan,
        ).expect("founder must locally adopt kind = 8 into NHR2 and open Suite 2 EpochKeys")
    };
    assert!(adopt_loan.iter().all(|&b| b == 0));
    assert_eq!(adopted_keys.checkpoint().head, up_head);
    assert_eq!(adopted_keys.checkpoint().epoch, 1);
    assert_eq!(adopted_keys.checkpoint().version, 3);
    {
        let mut j = SuiteCardJournal::new(
            HubJournalFile::new(&mut up_f_card.fat, &mut up_f_card.facts, STATE).unwrap(),
            JournalSuite { suite: 2, min_suite: 2 },
        );
        assert_eq!(j.commit(b"nhj-v2-upgraded"), JournalSaved::Saved);
    }
    up_f_card.boot();
    {
        let mut j = SuiteCardJournal::preserve(HubJournalFile::new(&mut up_f_card.fat, &mut up_f_card.facts, STATE).unwrap());
        let mut out = [0u8; 64];
        let _ = j.load(&mut out);
        assert_eq!(j.loaded_suite, Some(JournalSuite { suite: 2, min_suite: 2 }));
    }
    let up_succ_bytes = &signed_pkg_bytes[35..sig_off + 64];
    up_state.advance_in_place(up_succ_bytes).unwrap();
    assert_eq!(up_state.suite(), Suite::V2);
    assert_eq!(up_state.min_suite(), Suite::V2);
    let f_creds_e1 = up_founder.credentials(grant_f, adopted_keys.checkpoint(), Suite::V2, up_id_key, up_content_1);
    for d in [&up_digest_1, &up_digest_2] {
        let mut slink = FirmwareLink::new(hub_up.https());
        let (so, _) = run_pass(&mut up_f_card, &mut slink, &f_creds_e1, Suite::V2, d);
        assert_eq!(so, PassOutcome::Desk(Turn::Done(Ended::Waiting)));
    }

    // (f) Second reader (`up_peer`) catches up via REAL firmware `run_pass` and
    //     original 110-char paper code opens Recovery Backup's Suite 2 wrap!
    {
        let mut peer_card = boot::Card::new();
        let mut peer_creds = up_peer.credentials(
            grant_p,
            Checkpoint { collection: col_up, version: 0, epoch: 0, head: col_up },
            Suite::V2,
            up_id_key,
            up_content_0,
        );
        let mut plink = FirmwareLink::new(hub_up.https());
        let (p_rot, p_keys) = run_pass(&mut peer_card, &mut plink, &peer_creds, Suite::V1, &up_digest_1);
        assert_eq!(p_rot, PassOutcome::Rotation, "second reader must adopt kind = 8 rotation");
        assert_eq!(plink.roster_reads, 3, "second reader must paginate all 3 successors (v1, v2, kind=8 v3)");
        let p_epoch_keys = p_keys.expect("second reader must unwrap Suite 2 epoch key via deferred open_epoch");
        assert_eq!(p_epoch_keys.checkpoint().head, up_head);
        assert_eq!(p_epoch_keys.checkpoint().epoch, 1);
        assert_eq!(p_epoch_keys.checkpoint().version, 3);
        peer_creds.checkpoint = p_epoch_keys.checkpoint();
        peer_creds.keys.as_mut().unwrap().content = Zeroizing::new(up_content_1);
        for d in [&up_digest_1, &up_digest_2] {
            peer_card.boot();
            let mut plink_e1 = FirmwareLink::new(hub_up.https());
            let (so, _) = run_pass(&mut peer_card, &mut plink_e1, &peer_creds, Suite::V2, d);
            assert_eq!(so, PassOutcome::Desk(Turn::Done(Ended::Waiting)));
        }

        let mut wcursor = &signed_pkg_bytes[sig_off + 64..];
        assert_eq!(wcursor[0], 0x83, "expected 3 Suite 2 rotation wraps (founder, peer, recovery)");
        wcursor = &wcursor[1..];
        let mut rec_opened = false;
        let rec_v2_seed = Backup::decode(&*paper_code).unwrap().xwing_wrap_seed().unwrap();
        let mut xsc = vec![0u8; xwing::SCRATCH_MIN_RAW];
        for _ in 0..3 {
            let mut end = wcursor.len();
            while end > 4 && codec.validate(Form::Wrap, &wcursor[..end]).is_err() {
                end -= 1;
            }
            let raw = &wcursor[..end];
            if let Ok(ew) = EnrollmentWrap::verify(&up_state, &up_state, &up_rec.id, raw) {
                let rk = ew.open_with_scratch(&rec_v2_seed, &mut xsc).unwrap();
                assert_eq!(&*rk.id, &up_id_key);
                assert_eq!(&*rk.content, &up_content_1);
                rec_opened = true;
            }
            wcursor = &wcursor[end..];
        }
        assert!(rec_opened, "same original 110-char paper code must unwrap Suite 2 epoch key after kind = 8");
    }

    // (g) Same original 110-char paper Recovery code performs real kind = 7 recovery takeover:
    //     1) hub-server MUST refuse kind = 7 lowering min_suite to 1!
    //     2) hub-server MUST accept kind = 7 preserving suite = 2, min_suite = 2!
    {
        let at_v3 = up_state.checkpoint();
        let rec_desc_v2 = {
            let mut out = vec![0u8; 1_500];
            encode_recovery(codec, &up_rec.id, &up_rec.signing_pub, &up_rec.service_pub, &rec_v2_pk, &mut out)
                .unwrap()
                .to_vec()
        };
        let build_k7 = |min_s: Suite, manifest: &[u8], content_next: &[u8; 32], seed: u64| -> (Vec<u8>, Vec<Vec<u8>>, [u8; 32]) {
            let next_ver = at_v3.version + 1;
            let next_ep = at_v3.epoch + 1;
            let mut cbuf = vec![0u8; 8_192];
            let mut enc = Encoder::new(&mut cbuf);
            enc.array(11).unwrap();
            for v in [Form::Core as u64, 1, 2] { enc.uint(v).unwrap(); }
            enc.bytes(&at_v3.collection).unwrap();
            enc.bytes(&at_v3.head).unwrap();
            for v in [7u64, next_ver, next_ep] { enc.uint(v).unwrap(); }
            let mut devs = [(&up_repl, 1u8), (&up_peer, 2u8)];
            devs.sort_by_key(|(d, _)| d.id);
            enc.array(2).unwrap();
            for (d, role) in devs { enc.raw(&d.descriptor(Suite::V2, role)).unwrap(); }
            enc.raw(&rec_desc_v2).unwrap();
            enc.uint(u64::from(min_s as u8)).unwrap();
            let core_bytes = codec.validate(Form::Core, enc.finish()).unwrap().to_vec();
            let core_hash = sha256(&core_bytes);

            let mut recipients: [([u8; 16], u8, &[u8; xwing::PK_LEN]); 3] = [
                (up_repl.id, 1, &up_repl.xwing_pub),
                (up_peer.id, 2, &up_peer.xwing_pub),
                (up_rec.id, 3, &rec_v2_pk),
            ];
            recipients.sort_by_key(|(rid, _, _)| *rid);
            let mut wraps = Vec::new();
            let mut commits = Vec::new();
            let mut sc = vec![0u8; xwing::SCRATCH_MIN_RAW];
            let mut rng = entropy(seed);
            for (rid, rrole, rpk) in recipients {
                let pk_hash = newt_hub_protocol::crypto::wrap_pk_hash_v2(rpk);
                let mut hbuf = [0u8; 160];
                let hdr = {
                    let mut h = Encoder::new(&mut hbuf);
                    h.array(9).unwrap();
                    h.uint(Form::WrapHeader as u64).unwrap();
                    h.bytes(&core_hash).unwrap();
                    h.uint(next_ver).unwrap();
                    h.uint(next_ep).unwrap();
                    h.bytes(&at_v3.collection).unwrap();
                    h.uint(2).unwrap();
                    h.bytes(&rid).unwrap();
                    h.uint(u64::from(rrole)).unwrap();
                    h.bytes(&pk_hash).unwrap();
                    h.finish().to_vec()
                };
                let mut info = hdr.clone();
                info[1] = Form::WrapInfo as u8;
                let mut pl = [0u8; 86];
                {
                    let mut pe = Encoder::new(&mut pl[..70]);
                    pe.array(3).unwrap();
                    pe.uint(Form::WrapPayload as u64).unwrap();
                    pe.bytes(&up_id_key).unwrap();
                    pe.bytes(content_next).unwrap();
                }
                let sealed = seal_wrap_v2(&mut rng, rpk, &info, &hdr, &mut pl[..70], &mut sc).unwrap();
                pl[70..].copy_from_slice(&sealed.tag);
                let mut wb = vec![0u8; MAX_ROTATION_WRAP_V2];
                let w = {
                    let mut we = Encoder::new(&mut wb);
                    we.array(4).unwrap();
                    we.uint(Form::Wrap as u64).unwrap();
                    we.raw(&hdr).unwrap();
                    we.bytes(&sealed.encapsulation).unwrap();
                    we.bytes(&pl).unwrap();
                    codec.validate(Form::Wrap, we.finish()).unwrap().to_vec()
                };
                commits.push((rid, next_ver, sha256(&w)));
                wraps.push(w);
            }
            commits.sort_by_key(|(id, _, _)| *id);
            let mut bbuf = vec![0u8; 12_288];
            let mut be = Encoder::new(&mut bbuf);
            be.array(4).unwrap();
            be.uint(Form::SignedBody as u64).unwrap();
            be.raw(&core_bytes).unwrap();
            be.array(commits.len()).unwrap();
            for (id, ver, dig) in &commits {
                be.array(3).unwrap();
                be.bytes(id).unwrap();
                be.uint(*ver).unwrap();
                be.bytes(dig).unwrap();
            }
            be.raw(manifest).unwrap();
            let body = codec.validate(Form::SignedBody, be.finish()).unwrap().to_vec();
            let sig = up_rec.signing_signer().sign_prehash(&sha256(&body));
            let mut sbuf = vec![0u8; 12_288];
            let signed = signed_successor(&body, &sig, &mut sbuf).unwrap().to_vec();
            (signed, wraps, core_hash)
        };

        let empty_manifest = {
            let mut mb = [0u8; 16];
            let mut me = Encoder::new(&mut mb);
            me.array(2).unwrap();
            me.uint(Form::RotationManifest as u64).unwrap();
            me.array(0).unwrap();
            me.finish().to_vec()
        };
        let stage_all_books = |net: &mut _, core_hash: [u8; 32], intent_dig: [u8; 32], frozen: &[wire_cutover::Source], content_next: &[u8; 32], seed_base: u64| -> Vec<u8> {
            let target_cp = Checkpoint {
                collection: col_up,
                head: [0u8; 32],
                version: at_v3.version + 1,
                epoch: at_v3.epoch + 1,
            };
            let mut rows = Vec::new();
            for (i, src) in frozen.iter().enumerate() {
                let mut ebuf = [0u8; 1_024];
                let env = wire_client::seal_position(
                    &mut entropy(seed_base + i as u64),
                    content_next,
                    &Position {
                        book: src.book,
                        revision: src.revision + 1,
                        predecessor: Some(src.digest),
                        binding: Binding::Migration { parent: at_v3, target: target_cp, core: core_hash },
                        locator: &support::vector("Locator"),
                    },
                    &mut ebuf,
                ).unwrap();
                let dig = sha256(env);
                assert_eq!(
                    f_client.mutate(net, Operation::CutoverStage, &host_client::cutover_stage(&intent_dig, env).unwrap()),
                    Ok(HostOutcome::Committed(dig))
                );
                let mut rbuf = [0u8; 128];
                let mut re = Encoder::new(&mut rbuf);
                wire_cutover::replacement(&mut re, src, &dig).unwrap();
                rows.push(re.finish().to_vec());
            }
            let mut mb = vec![0u8; 512];
            let mut me = Encoder::new(&mut mb);
            me.array(2).unwrap();
            me.uint(Form::RotationManifest as u64).unwrap();
            me.array(rows.len()).unwrap();
            for r in &rows { me.raw(r).unwrap(); }
            me.finish().to_vec()
        };

        // (g1) Isolated negative control on REAL hub-server: EVERY field (staged replacements,
        //      2-row manifest, Suite 2 wraps, Recovery signature) is valid EXCEPT `min_suite = 1`!
        let (_, _, k7_bad_core) = build_k7(Suite::V1, &empty_manifest, &up_content_2, 820);
        let mut ib = [0u8; 128];
        let bad_intent = wire_cutover::intent(&at_v3, &k7_bad_core, &mut ib).unwrap().to_vec();
        let bad_intent_dig = sha256(&bad_intent);
        let bad_sig = up_founder.signing_signer().sign_prehash(&bad_intent_dig);
        let frozen_bad = f_client.begin_cutover(&mut net_up, &bad_intent, &bad_sig).unwrap();
        assert_eq!(frozen_bad.len(), 2, "must freeze both epoch-1 books");
        let bad_manifest = stage_all_books(&mut net_up, k7_bad_core, bad_intent_dig, &frozen_bad, &up_content_2, 840);
        let (k7_bad_succ, k7_bad_wraps, k7_bad_core2) = build_k7(Suite::V1, &bad_manifest, &up_content_2, 820);
        assert_eq!(k7_bad_core2, k7_bad_core);
        assert!(up_state.advance(&k7_bad_succ).is_err(), "local VerifiedRoster must also refuse kind = 7 min_suite=1");
        assert!(
            f_client.mutate(
                &mut net_up,
                Operation::CutoverCommit,
                &host_client::cutover_commit(&bad_intent_dig, &k7_bad_succ, &k7_bad_wraps).unwrap(),
            ).is_err(),
            "real hub-server must refuse kind = 7 recovery lowering min_suite from 2 to 1"
        );
        // Abort failed downgrade fence so we can commit the valid Suite 2 kind = 7 recovery!
        let mut bbuf = [0u8; 512];
        let begin_req = wire_cutover::begin(&bad_intent, &bad_sig, &mut bbuf).unwrap().request().to_vec();
        let begin_rep = f_client.call(&mut net_up, Operation::CutoverBegin, &begin_req).unwrap();
        let svc = Service { origin: ORIGIN, grant: &grant_f, collection: &col_up };
        let fence = wire_cutover::began(&svc, &sha256(&begin_req), &bad_intent, &begin_rep).unwrap().fence().unwrap();
        let ab_sig = up_founder.signing_signer().sign_prehash(&wire_cutover::abort_digest(&bad_intent_dig, &fence).unwrap());
        let mut abb = [0u8; 256];
        let ab_req = wire_cutover::abort(&bad_intent_dig, &fence, &ab_sig, &mut abb).unwrap().request().to_vec();
        assert_eq!(f_client.mutate(&mut net_up, Operation::CutoverAbort, &ab_req), Ok(HostOutcome::Committed(fence)));

        // (g2) Real `hub-server` COMMIT of Suite 2 `kind = 7` recovery keeping `min_suite = 2`!
        let (_, _, k7_ok_core) = build_k7(Suite::V2, &empty_manifest, &up_content_2, 821);
        let ok_intent = wire_cutover::intent(&at_v3, &k7_ok_core, &mut ib).unwrap().to_vec();
        let ok_intent_dig = sha256(&ok_intent);
        let ok_sig = up_founder.signing_signer().sign_prehash(&ok_intent_dig);
        let frozen_ok = f_client.begin_cutover(&mut net_up, &ok_intent, &ok_sig).unwrap();
        assert_eq!(frozen_ok.len(), 2);
        let ok_manifest = stage_all_books(&mut net_up, k7_ok_core, ok_intent_dig, &frozen_ok, &up_content_2, 850);
        let (k7_ok_succ, k7_ok_wraps, k7_ok_core2) = build_k7(Suite::V2, &ok_manifest, &up_content_2, 821);
        assert_eq!(k7_ok_core2, k7_ok_core);
        let r_after_k7 = up_state.advance(&k7_ok_succ).unwrap();
        assert_eq!(
            f_client.mutate(
                &mut net_up,
                Operation::CutoverCommit,
                &host_client::cutover_commit(&ok_intent_dig, &k7_ok_succ, &k7_ok_wraps).unwrap(),
            ),
            Ok(HostOutcome::Committed(r_after_k7.checkpoint().head)),
            "real hub-server must accept valid Suite 2 kind = 7 recovery keeping min_suite = 2"
        );
        assert_eq!(r_after_k7.suite(), Suite::V2);
        assert_eq!(r_after_k7.min_suite(), Suite::V2);
        assert_eq!(r_after_k7.checkpoint().epoch, 2);
        let ew_repl = k7_ok_wraps
            .iter()
            .find_map(|w| EnrollmentWrap::verify(&r_after_k7, &r_after_k7, &up_repl.id, w).ok())
            .expect("replacement reader must find its Suite 2 wrap in committed kind = 7 wraps");
        let mut rsc = vec![0u8; xwing::SCRATCH_MIN_RAW];
        let repl_keys = ew_repl.open_with_scratch(&up_repl.xwing_seed, &mut rsc).unwrap();
        assert_eq!(&*repl_keys.id, &up_id_key);
        assert_eq!(&*repl_keys.content, &up_content_2);
    }
}

fn test_kind8_solo_power_cuts(codec: &Codec<'_>) {
    use newt_hub_protocol::{device::seal::open_cutover_key, roster::UpgradePlan};
    use newt_native_storage::hub_one_book::removal::upgrade::{
        self, adopt_committed_cutover, plan_upgrade,
    };

    let hub_solo = LiveHub::start(Some(2));
    let mut net_solo = hub_solo.https();
    let solo_dev = Device::new(70);
    let solo_id_key = [0x51u8; 32];
    let solo_c0 = [0x52u8; 32];
    let solo_c1 = [0x53u8; 32];
    let solo_grant = [0x70u8; 16];

    let gen_v1 = {
        let initial = solo_dev.descriptor(Suite::V1, 1);
        let mut gbuf = [0u8; 512];
        encode_genesis(codec, Suite::V1, Suite::V1, &initial, &mut gbuf).unwrap().to_vec()
    };
    let col_solo = sha256(&gen_v1);
    let (st, _) = post_raw_ip(
        &mut net_solo,
        "setup/public-first",
        "192.0.2.70",
        &public_setup_request(solo_grant, &gen_v1, &solo_dev),
    );
    assert_eq!(st, 200);
    let s_client = Client::new(ORIGIN, &hub_solo.trust, solo_grant, col_solo, solo_dev.service_signer()).unwrap();
    let v0_cp = Checkpoint { collection: col_solo, version: 0, epoch: 0, head: col_solo };
    let solo_dig = [0xe1u8; 32];
    {
        let bid = book_id(&solo_id_key, &col_solo, &solo_dig);
        let mut ebuf = [0u8; 1_024];
        let env = wire_client::seal_position(
            &mut entropy(830),
            &solo_c0,
            &Position {
                book: bid,
                revision: 1,
                predecessor: None,
                binding: Binding::Writer(v0_cp),
                locator: &support::vector("Locator"),
            },
            &mut ebuf,
        ).unwrap();
        let upload = host_client::record_cas(None, env).unwrap();
        assert!(matches!(s_client.mutate(&mut net_solo, Operation::RecordCas, &upload), Ok(HostOutcome::Committed(_))));
    }

    let mut scard = boot::Card::new();
    let screds_v1 = solo_dev.credentials(solo_grant, v0_cp, Suite::V1, solo_id_key, solo_c0);
    let mut slink = FirmwareLink::new(hub_solo.https());
    let (so0, _) = run_pass(&mut scard, &mut slink, &screds_v1, Suite::V1, &solo_dig);
    assert_eq!(so0, PassOutcome::Desk(Turn::Done(Ended::Waiting)));

    let screds_v2 = solo_dev.credentials(solo_grant, v0_cp, Suite::V2, solo_id_key, solo_c0);
    let (sroster, snewest) = read_card_roster_and_newest(&mut scard, &v0_cp);
    let sdevs = [(&solo_dev.id, solo_dev.xwing_pub.as_slice())];
    let mut swork = vec![0u8; 32_768];
    let srem = plan_upgrade(&sroster, &snewest, solo_dev.id, &sdevs, None, &mut swork).unwrap();

    let mut sframe = vec![0u8; newt_core::frame::FRAME_BYTES];
    let _ = prepare_cutover_journal(
        &mut scard, &col_solo, &srem, &solo_dev.id, &solo_c1, 831, &mut sframe,
    );

    // POWER CUT #1a: cut right after NHC2 prepare (BEFORE cutover/begin reaches hub-server):
    // firmware reconciles via mutation/status and returns Stage::RestartRequired cleanly!
    scard.boot();
    {
        let mut file = RecordFile::cutover(&mut scard.fat, &mut scard.facts, STATE).unwrap();
        let mut dk = [0u8; CUTOVER_RECORD];
        let mut dp = vec![0u8; MAX_PACKAGE];
        let mut cw = CutoverWork { sector: sframe.first_chunk_mut::<SECTOR>().unwrap(), key: &mut dk, package: &mut dp };
        let mut st = journal::read::<_, WireSha256>(&mut file, &mut cw).unwrap();
        assert_eq!(st.phase(), Phase::Staging);
        assert_eq!(st.target(), Some(&solo_dev.id));
        let opened = open_cutover_key(&SEALING_KEY, &col_solo, &srem.intent, &srem.core, &mut dk).unwrap();
        assert_eq!(*opened, solo_c1);
        drop(file);
        let slocal = {
            let mut c = OneBookCard { native: &mut scard.fat, facts: &mut scard.facts, state: STATE, lost: || false };
            removal::scan_local(&mut c, &col_solo, &solo_id_key, &mut sframe, false, &st).unwrap()
        };
        let mut link_pre = FirmwareLink::new(hub_solo.https());
        let mut cursor = None;
        let mut spkg = vec![0u8; MAX_PACKAGE];
        let res = hub_loan::network_with(&mut sframe, |room, sw| {
            let mut c = OneBookCard { native: &mut scard.fat, facts: &mut scard.facts, state: STATE, lost: || false };
            removal::stage_batches::<_, _, HostPort, _>(
                &mut link_pre, &mut c, &screds_v2, Suite::V1, &srem, &opened,
                room, sw, &mut spkg, &mut entropy(832), &mut st, false, &slocal, &mut cursor,
            )
        }).unwrap();
        assert!(matches!(res, Stage::RestartRequired), "pre-begin Staging power cut must reconcile to RestartRequired");
    }

    // Start fresh Staging (calls cutover/begin -> saves Merkle frontier to NHC2),
    // then simulate POWER CUT #1b right after frontier persistence (`Phase::Staging` with frontier)!
    let slocal_fresh = {
        let mut c = OneBookCard { native: &mut scard.fat, facts: &mut scard.facts, state: STATE, lost: || false };
        removal::sort_local(&mut c, &col_solo, &solo_id_key, &mut sframe).unwrap()
    };
    let mut sstored_fresh = {
        let mut file = RecordFile::cutover(&mut scard.fat, &mut scard.facts, STATE).unwrap();
        let mut dk = [0u8; CUTOVER_RECORD];
        let mut dp = vec![0u8; MAX_PACKAGE];
        let mut cw = CutoverWork { sector: sframe.first_chunk_mut::<SECTOR>().unwrap(), key: &mut dk, package: &mut dp };
        journal::read::<_, WireSha256>(&mut file, &mut cw).unwrap()
    };
    let (sinv, smroot) = {
        let mut link2 = FirmwareLink::new(hub_solo.https());
        let mut cursor = None;
        let mut spkg = vec![0u8; MAX_PACKAGE];
        let res = hub_loan::network_with(&mut sframe, |room, sw| {
            let mut c = OneBookCard { native: &mut scard.fat, facts: &mut scard.facts, state: STATE, lost: || false };
            removal::stage_batches::<_, _, HostPort, _>(
                &mut link2, &mut c, &screds_v2, Suite::V1, &srem, &solo_c1,
                room, sw, &mut spkg, &mut entropy(8321), &mut sstored_fresh, true, &slocal_fresh, &mut cursor,
            )
        }).unwrap();
        match res {
            Stage::ReadyToAssemble { inventory, manifest_root } => (inventory, manifest_root),
            _ => panic!("expected ReadyToAssemble on solo kind = 8"),
        }
    };
    // POWER CUT #1b: cold boot while NHC2 still holds the persisted Staging frontier!
    scard.boot();
    let (sinv, smroot) = {
        let mut file = RecordFile::cutover(&mut scard.fat, &mut scard.facts, STATE).unwrap();
        let mut dk = [0u8; CUTOVER_RECORD];
        let mut dp = vec![0u8; MAX_PACKAGE];
        let mut cw = CutoverWork { sector: sframe.first_chunk_mut::<SECTOR>().unwrap(), key: &mut dk, package: &mut dp };
        let mut st = journal::read::<_, WireSha256>(&mut file, &mut cw).unwrap();
        assert_eq!(st.phase(), Phase::Staging);
        assert!(st.is_frontier(), "NHC2 must hold persisted Merkle frontier before Prepared freeze");
        let opened = open_cutover_key(&SEALING_KEY, &col_solo, &srem.intent, &srem.core, &mut dk).unwrap();
        assert_eq!(*opened, solo_c1);
        drop(file);
        let slocal_resumed = {
            let mut c = OneBookCard { native: &mut scard.fat, facts: &mut scard.facts, state: STATE, lost: || false };
            removal::scan_local(&mut c, &col_solo, &solo_id_key, &mut sframe, false, &st).unwrap()
        };
        let mut link3 = FirmwareLink::new(hub_solo.https());
        let mut cursor = None;
        let res = hub_loan::network_with(&mut sframe, |room, sw| {
            let mut c = OneBookCard { native: &mut scard.fat, facts: &mut scard.facts, state: STATE, lost: || false };
            removal::stage_batches::<_, _, HostPort, _>(
                &mut link3, &mut c, &screds_v2, Suite::V1, &srem, &opened,
                room, sw, &mut dp, &mut entropy(8322), &mut st, false, &slocal_resumed, &mut cursor,
            )
        }).unwrap();
        match res {
            Stage::ReadyToAssemble { inventory, manifest_root } => {
                assert_eq!(inventory.root, sinv.root);
                assert_eq!(manifest_root, smroot);
                (inventory, manifest_root)
            }
            _ => panic!("expected ReadyToAssemble on Staging frontier power-cut resume"),
        }
    };
    let splan = UpgradePlan { new_suite: Suite::V2, new_min_suite: Suite::V2, devices: &sdevs, recovery: None };
    let mut sout = vec![0u8; newt_core::frame::FRAME_BYTES];
    let sdraft_len = {
        let mut c = OneBookCard { native: &mut scard.fat, facts: &mut scard.facts, state: STATE, lost: || false };
        upgrade::assemble_upgrade_commit::<_, HostPort, _>(
            &mut c, &screds_v2, Suite::V1, &srem, &splan, &sinv, &smroot,
            &solo_c1, &mut entropy(833), &mut sframe, &mut sout,
        ).unwrap()
    };
    freeze_cutover_draft(&mut scard, &srem, &sinv, &smroot, &solo_c1, &sout[..sdraft_len], &mut sframe);

    // POWER CUT #2 during Phase::Prepared! Cold boot -> resume via plan_from_saved!
    scard.boot();
    let (resumed_srem, _, _) = resume_prepared_upgrade_and_sign(
        &mut scard, &solo_dev, &v0_cp, &solo_c1, sdraft_len, 834, &mut sframe,
    );
    scard.boot();
    let shead = {
        let mut plink = FirmwareLink::new(hub_solo.https());
        let mut loan = vec![0u8; newt_core::frame::FRAME_BYTES];
        let mut c = OneBookCard { native: &mut scard.fat, facts: &mut scard.facts, state: STATE, lost: || false };
        removal::publish_from_card::<_, _, HostPort, _>(
            &mut plink, &mut c, &screds_v2, Suite::V1, &SEALING_KEY, &resumed_srem, sdraft_len, &mut loan, &mut entropy(835),
        ).expect("solo kind = 8 without recovery must commit after Staging + Prepared power cuts")
    };
    let mut aloan = vec![0u8; newt_core::frame::FRAME_BYTES];
    let (skeys, _, _) = {
        let mut c = OneBookCard { native: &mut scard.fat, facts: &mut scard.facts, state: STATE, lost: || false };
        adopt_committed_cutover::<_, HostPort>(
            &mut c, &screds_v2, &SEALING_KEY, &resumed_srem, sdraft_len, &shead, Suite::V1, &mut aloan,
        ).unwrap()
    };
    assert_eq!(skeys.checkpoint().head, shead);
    assert_eq!(skeys.checkpoint().epoch, 1);
    let screds_e1 = solo_dev.credentials(solo_grant, skeys.checkpoint(), Suite::V2, solo_id_key, solo_c1);
    let mut slink_e1 = FirmwareLink::new(hub_solo.https());
    let (so1, _) = run_pass(&mut scard, &mut slink_e1, &screds_e1, Suite::V2, &solo_dig);
    assert_eq!(so1, PassOutcome::Desk(Turn::Done(Ended::Waiting)));
}
