// SPDX-License-Identifier: MIT
//! The official first-reader request is immutable across retries and boots.
use super::*;
use newt_core::hub_time::OFFICIAL_ORIGIN;
use newt_hub_protocol::{client::Operation, device::credentials::Trust};
use newt_native_storage::hub_enrollment::MAX_REQUEST;

pub(super) fn official(credentials: &DeviceCredentials) -> bool {
    credentials.origin.as_str() == OFFICIAL_ORIGIN && credentials.trust == Trust::Ca
}

#[inline(never)]
pub(super) fn signed(
    credentials: &DeviceCredentials, genesis: &[u8],
    entropy: &mut NetworkEntropy<impl TryCryptoRng>, scratch: &mut [u8], output: &mut [u8; MAX_REQUEST],
) -> SetupResult<usize> {
    if !official(credentials) || sha256(genesis) != credentials.checkpoint.collection { return Err(NOT_READY); }
    let (payload_buf, proof_buf) = scratch.split_at_mut_checked(MAX_GENESIS_V2 + 20).ok_or(NOT_READY)?;
    let payload = client::public_setup_payload(&credentials.grant, genesis, payload_buf).map_err(|_| NOT_READY)?;
    let service = Service { origin: credentials.origin.as_str(), grant: &credentials.grant,
        collection: &credentials.checkpoint.collection };
    let proof_buf = proof_buf.get_mut(..512).ok_or(NOT_READY)?;
    let proof = client::service_proof(&service, Operation::SetupPublicFirst, &[0; 32], &sha256(payload), proof_buf)
        .map_err(|_| NOT_READY)?;
    let signature = ecdsa::sign::<SdkP256>(&credentials.secrets.service, &sha256(proof), entropy)
        .map_err(|_| NO_IDENTITY)?;
    client::public_setup_request(payload, &signature, output).map(|request| request.len()).map_err(|_| NOT_READY)
}

/// The envelope cannot redirect a saved identity, grant or genesis. The Hub
/// verifies its possession signature against the genesis service key.
pub(super) fn matches(credentials: &DeviceCredentials, genesis: &[u8], request: &[u8], scratch: &mut [u8]) -> bool {
    let Some(payload_buf) = scratch.get_mut(..MAX_GENESIS_V2 + 20) else { return false; };
    let Ok(payload) = client::public_setup_payload(&credentials.grant, genesis, payload_buf) else { return false; };
    official(credentials) && sha256(genesis) == credentials.checkpoint.collection && request.first() == Some(&0x82)
        && request.get(1..).is_some_and(|body| body.starts_with(payload))
        && request.len() == 1 + payload.len() + 66
        && request.get(1 + payload.len()..3 + payload.len()) == Some(&[0x58, 0x40])
}

pub(super) fn enroll(
    http: &mut Https<'_>, clock: &mut HubClock, credentials: &DeviceCredentials,
    request: &[u8], entropy: &mut NetworkEntropy<impl TryCryptoRng>,
) -> SetupResult<Hash> {
    // Reconcile before every retry, including after policy closes enrollment.
    // A refusal proves nothing about whether an earlier send committed.
    for attempt in 0..4 {
        match reconcile(http, clock, credentials, entropy) {
            Ok(found) if found == credentials.checkpoint.collection => return Ok(found),
            Ok(_) => return Err(UNCONFIRMED),
            Err(HubFailure::Status(403, _)) => {}
            Err(error @ HubFailure::OfficialTrust) => return Err(notice(error)),
            Err(HubFailure::Trust(_)) => return Err(UNCONFIRMED),
            Err(_) => return Err(UNCONFIRMED),
        }
        let mut reply = [0; 35];
        http.limit(CLAIM_MS, clock);
        let response = http.hub_pass(&credentials.origin, &credentials.trust, clock,
            |pass| pass.post_response("/v1/setup/public-first", request, &mut reply));
        match response {
            Ok(Ok(response)) if response.status == 200 => {
                let found = client::setup_collection(&reply[..response.length]).map_err(|_| UNCONFIRMED)?;
                return if found == credentials.checkpoint.collection { Ok(found) } else { Err(UNCONFIRMED) };
            }
            Ok(Ok(response)) if response.status == 503 && &reply[..response.length] == [0x81, 1] =>
                return Err(b"Newt Hub is currently at capacity. Check back soon."),
            Ok(Ok(response)) if response.status == 503 && &reply[..response.length] == [0x81, 2] =>
                return Err(b"Newt Hub isn't accepting new readers right now."),
            Err(HubFailure::OfficialTrust) | Ok(Err(HubFailure::OfficialTrust)) =>
                return Err(notice(HubFailure::OfficialTrust)),
            _ => {}
        }
        if attempt < 3 { app_power::delay_ms(1000 << attempt); }
    }
    // The final lost reply may have committed as well.
    reconcile(http, clock, credentials, entropy)
        .ok().filter(|found| *found == credentials.checkpoint.collection).ok_or(UNCONFIRMED)
}
