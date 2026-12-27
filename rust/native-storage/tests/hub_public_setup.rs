// SPDX-License-Identifier: MIT
//! Run the firmware's enrollment retry owner over scripted transport results.
#![cfg(feature = "hub")]
use std::{collections::VecDeque, marker::PhantomData};
use newt_core::{hub_roster_state::{MAX_GENESIS, MAX_GENESIS_V2}, hub_slots::Hash};
use newt_hub_protocol::{client::{self, Service}, crypto::{NetworkEntropy, TryCryptoRng, TryRng, sha256},
    device::credentials::{DeviceCredentials, DeviceSecrets, Trust}, ecdsa, roster::Checkpoint};
use newt_native_storage::hub_enrollment::MAX_REQUEST;
type SetupResult<T> = Result<T, &'static [u8]>;
const NOT_READY: &[u8] = b"not ready";
const NO_IDENTITY: &[u8] = b"no identity";
const UNCONFIRMED: &[u8] = b"unconfirmed";
const CLAIM_MS: u32 = 10000;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum HubFailure { Status(u16, bool), OfficialTrust, Trust(()), Transport }
struct HubClock;
fn notice(_: HubFailure) -> &'static [u8] { b"official trust notice" }
mod app_power {
    thread_local! { pub static DELAYS: std::cell::RefCell<Vec<u32>> = const { std::cell::RefCell::new(Vec::new()) }; }
    pub fn delay_ms(ms: u32) { DELAYS.with(|delays| delays.borrow_mut().push(ms)); }
}
// Capture the prehash at the arithmetic port. The pinned protocol owns
// arithmetic and nonce tests; these tests own the firmware proof context.
thread_local! { static DIGEST: std::cell::Cell<Option<Hash>> = const { std::cell::Cell::new(None) }; }
struct SdkP256;
impl ecdsa::P256Port for SdkP256 {
    fn point(_: &[u8; 65]) -> Result<bool, ecdsa::Unavailable> { Err(ecdsa::Unavailable) }
    fn verify(_: &[u8; 65], _: &[u8; 32], _: &[u8; 64]) -> Result<bool, ecdsa::Unavailable> { Err(ecdsa::Unavailable) }
    fn sign(secret: &[u8; 32], digest: &[u8; 32], _: &mut ecdsa::Nonces, blinding: &mut ecdsa::Blinding,
        signature: &mut [u8; 64]) -> Result<(), ecdsa::Unavailable> {
        assert_eq!(*secret, [2; 32]);
        DIGEST.with(|held| held.set(Some(*digest)));
        blinding.fill(&mut [0; 32]).map_err(|_| ecdsa::Unavailable)?;
        signature.fill(1);
        Ok(())
    }
    fn scrub() {}
}
struct Https<'a> {
    reconciles: VecDeque<Result<[u8; 32], HubFailure>>,
    replies: VecDeque<Result<(u16, Vec<u8>), HubFailure>>,
    sent: Vec<Vec<u8>>,
    _life: PhantomData<&'a ()>,
}
impl Https<'_> {
    fn limit(&mut self, ms: u32, _: &mut HubClock) { assert_eq!(ms, CLAIM_MS); }
    fn hub_pass<R>(&mut self, origin: &newt_hub_protocol::device::credentials::Origin, trust: &Trust,
        _: &mut HubClock, work: impl FnOnce(&mut Self) -> R) -> Result<R, HubFailure> {
        assert_eq!(origin.as_str(), newt_core::hub_time::OFFICIAL_ORIGIN);
        assert_eq!(*trust, Trust::Ca);
        Ok(work(self))
    }
    fn post_response(&mut self, path: &str, request: &[u8], reply: &mut [u8]) -> Result<newt_core::hub_http::Response, HubFailure> {
        assert_eq!(path, "/v1/setup/public-first");
        self.sent.push(request.to_vec());
        let (status, bytes) = self.replies.pop_front().expect("unexpected enrollment request")?;
        reply[..bytes.len()].copy_from_slice(&bytes);
        Ok(newt_core::hub_http::Response { status, length: bytes.len() })
    }
}
fn reconcile(http: &mut Https<'_>, _: &mut HubClock, _: &DeviceCredentials,
    _: &mut NetworkEntropy<impl TryCryptoRng>) -> Result<[u8; 32], HubFailure> {
    http.reconciles.pop_front().expect("unexpected reconciliation")
}
#[allow(dead_code)]
#[path = "../../firmware/hub_public_setup.rs"]
mod public;
struct Random;
impl TryRng for Random {
    type Error = core::convert::Infallible;
    fn try_next_u32(&mut self) -> Result<u32, Self::Error> { Ok(5) }
    fn try_next_u64(&mut self) -> Result<u64, Self::Error> { Ok(5) }
    fn try_fill_bytes(&mut self, output: &mut [u8]) -> Result<(), Self::Error> { output.fill(5); Ok(()) }
}
impl TryCryptoRng for Random {}
fn credentials() -> DeviceCredentials {
    DeviceCredentials::new(newt_core::hub_time::OFFICIAL_ORIGIN, Trust::Ca, [1; 16], [2; 16],
        DeviceSecrets { signing: [1; 32].into(), service: [2; 32].into(), wrap: [3; 32].into() },
        Checkpoint { collection: [7; 32], head: [7; 32], version: 0, epoch: 0 }).unwrap()
}
fn http(reconciles: Vec<Result<[u8; 32], HubFailure>>, replies: Vec<Result<(u16, Vec<u8>), HubFailure>>) -> Https<'static> {
    app_power::DELAYS.with(|delays| delays.borrow_mut().clear());
    Https { reconciles: reconciles.into(), replies: replies.into(), sent: Vec::new(), _life: PhantomData }
}
fn enroll(http: &mut Https<'_>) -> SetupResult<[u8; 32]> {
    public::enroll(http, &mut HubClock, &credentials(), b"saved signed bytes", &mut NetworkEntropy::from_ready_source(Random))
}
#[test]
fn committed_enrollment_recovers_without_submitting_even_when_enrollment_is_closed() {
    let mut link = http(vec![Ok([7; 32])], vec![]);
    assert_eq!(enroll(&mut link), Ok([7; 32]));
    assert!(link.sent.is_empty());
    let mut wrong = http(vec![Ok([8; 32])], vec![]);
    assert_eq!(enroll(&mut wrong), Err(UNCONFIRMED));
    assert!(wrong.sent.is_empty());
}
#[test]
fn retries_are_exact_and_bounded_and_the_final_lost_reply_is_reconciled() {
    let mut link = http(vec![Err(HubFailure::Status(403, true)); 5], vec![Err(HubFailure::Transport); 4]);
    assert_eq!(enroll(&mut link), Err(UNCONFIRMED));
    assert_eq!(link.sent, vec![b"saved signed bytes".to_vec(); 4]);
    app_power::DELAYS.with(|delays| assert_eq!(*delays.borrow(), [1000, 2000, 4000]));
    let mut recovered = http(vec![Err(HubFailure::Status(403, true)), Ok([7; 32])], vec![Err(HubFailure::Transport)]);
    assert_eq!(enroll(&mut recovered), Ok([7; 32]));
    assert_eq!(recovered.sent.len(), 1);
}
#[test]
fn only_exact_authenticated_policy_responses_receive_specific_copy() {
    for (body, expected) in [
        (vec![0x81, 1], b"Newt Hub is currently at capacity. Check back soon.".as_slice()),
        (vec![0x81, 2], b"Newt Hub isn't accepting new readers right now.".as_slice()),
    ] {
        let mut link = http(vec![Err(HubFailure::Status(403, true))], vec![Ok((503, body))]);
        assert_eq!(enroll(&mut link), Err(expected));
        assert_eq!(link.sent.len(), 1);
    }
    for body in [vec![], vec![0x81, 3], vec![0x81, 1, 0], vec![0x81, 2, 0]] {
        let mut link = http(vec![Err(HubFailure::Status(403, true)); 5], vec![Ok((503, body)); 4]);
        assert_eq!(enroll(&mut link), Err(UNCONFIRMED));
    }
    let mut pinned_error = http(vec![Err(HubFailure::Trust(()))], vec![]);
    assert_eq!(enroll(&mut pinned_error), Err(UNCONFIRMED));
    assert!(pinned_error.sent.is_empty());
    let mut untrusted = http(vec![Err(HubFailure::OfficialTrust)], vec![]);
    assert_eq!(enroll(&mut untrusted), Err(notice(HubFailure::OfficialTrust)));
    assert!(untrusted.sent.is_empty());
}
#[test]
fn saved_envelope_is_bound_to_the_bootstrap_grant_genesis_and_official_profile() {
    for len in [MAX_GENESIS, MAX_GENESIS_V2] {
        let mut identity = credentials();
        let genesis = vec![3u8; len];
        identity.checkpoint.collection = sha256(&genesis);
        let mut payload = vec![0u8; MAX_GENESIS_V2 + 20];
        let payload = client::public_setup_payload(&identity.grant, &genesis, &mut payload).unwrap();
        let mut packet = [0; MAX_REQUEST];
        let request = client::public_setup_request(payload, &[5; 64], &mut packet).unwrap();
        let mut scratch = vec![0u8; MAX_GENESIS_V2 + 600];
        assert!(public::matches(&identity, &genesis, request, &mut scratch));
        let wrong_genesis = vec![4u8; len];
        assert!(!public::matches(&identity, &wrong_genesis, request, &mut scratch));
        let mut other = credentials();
        other.checkpoint = identity.checkpoint;
        other.grant = [6; 16];
        assert!(!public::matches(&other, &genesis, request, &mut scratch));
        other = credentials(); other.checkpoint = identity.checkpoint; other.trust = Trust::Pin([7; 32]);
        assert!(!public::matches(&other, &genesis, request, &mut scratch));
        let mut trailing = request.to_vec(); trailing.push(0);
        assert!(!public::matches(&identity, &genesis, &trailing, &mut scratch));
    }
}

#[test]
fn enrollment_possession_signature_binds_operation_origin_grant_collection_and_payload() {
    for len in [MAX_GENESIS, MAX_GENESIS_V2] {
        let mut identity = credentials();
        let genesis = vec![3u8; len];
        identity.checkpoint.collection = sha256(&genesis);
        let mut packet = [0; MAX_REQUEST];
        let mut scratch = vec![0u8; MAX_GENESIS_V2 + 600];
        let req_len = public::signed(&identity, &genesis, &mut NetworkEntropy::from_ready_source(Random), &mut scratch, &mut packet).unwrap();
        assert!(public::matches(&identity, &genesis, &packet[..req_len], &mut scratch));
        let mut payload = vec![0u8; MAX_GENESIS_V2 + 20];
        let payload = client::public_setup_payload(&identity.grant, &genesis, &mut payload).unwrap();
        let service = Service { origin: identity.origin.as_str(), grant: &identity.grant,
            collection: &identity.checkpoint.collection };
        let mut proof = [0; 512];
        let proof = client::service_proof(&service, client::Operation::SetupPublicFirst, &[0; 32], &sha256(payload), &mut proof).unwrap();
        DIGEST.with(|held| assert_eq!(held.get(), Some(sha256(proof))));
    }
}
