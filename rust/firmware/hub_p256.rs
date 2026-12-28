// SPDX-License-Identifier: MIT
//! The Hub's P-256 over the SDK. Profile and nonces are `newt_hub_protocol::ecdsa`'s.
#![forbid(unsafe_code)]
use newt_c3_board::hub_p256;
use newt_hub_protocol::ecdsa::{Blinding, Nonces, P256Port, PublicKeyPort, Unavailable};

pub struct SdkP256;

impl P256Port for SdkP256 {
    fn point(encoded: &[u8; 65]) -> Result<bool, Unavailable> {
        hub_p256::point(encoded).map_err(unavailable)
    }
    fn verify(public: &[u8; 65], digest: &[u8; 32], signature: &[u8; 64]) -> Result<bool, Unavailable> {
        hub_p256::verify(public, digest, signature).map_err(unavailable)
    }
    fn sign(secret: &[u8; 32], digest: &[u8; 32], nonces: &mut Nonces, blinding: &mut Blinding,
        signature: &mut [u8; 64],
    ) -> Result<(), Unavailable> {
        hub_p256::sign(secret, digest, |out| nonces.draw(out), |out| blinding.fill(out).is_ok(), signature)
            .map_err(unavailable)
    }
    #[inline(always)]
    fn scrub() { hub_p256::scrub() }
}

impl PublicKeyPort for SdkP256 {
    fn public(secret: &[u8; 32], blinding: &mut Blinding, point: &mut [u8; 65]) -> Result<(), Unavailable> {
        match hub_p256::public(secret, |out| blinding.fill(out).is_ok(), point) {
            Ok(true) => Ok(()),
            _ => Err(Unavailable),
        }
    }
}

fn unavailable(_: hub_p256::Unavailable) -> Unavailable { Unavailable }
