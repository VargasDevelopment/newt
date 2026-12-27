// SPDX-License-Identifier: MIT
//! The Hub's handshake decision end to end on the host: the verify callback
//! (newt_core::hub_chain) with the real trust decision, under mbedTLS's
//! contract and the pinned certificate bundle's rules, over every flag
//! combination. Private Hub builds only.
#![cfg(feature = "hub")]

use newt_core::hub_chain::{
    CN_MISMATCH, Chain, EXPIRED, FATAL, FUTURE, NOT_ANCHORED, NOT_TRUSTED, Seen,
};
use newt_hub_protocol::device::credentials::{DeviceCredentials, DeviceSecrets, Origin, Trust};
use newt_hub_protocol::device::trust::{self, Dates, Handshake, Refusal};
use newt_hub_protocol::record::Hash;
use newt_hub_protocol::roster::Checkpoint;
use std::sync::LazyLock;

/// Every BADCERT and BADCRL bit in the pinned mbedTLS 3.6.5.
const BITS: u32 = 20;
const BAD_MD: u32 = 0x4000;
const RIGHT: &[u8] = b"the pinned leaf key";
const WRONG: &[u8] = b"another leaf key";

/// What the bundle knows about a certificate's issuer.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Issuer {
    Anchored,
    /// Not in the bundle, or in it with a key that did not sign this.
    Unknown,
    /// The bundle itself is missing: the SDK's fatal error.
    NoBundle,
}
const ISSUERS: [Issuer; 3] = [Issuer::Anchored, Issuer::Unknown, Issuer::NoBundle];

/// esp_crt_verify_callback in the pinned SDK: it acts only when the flags,
/// BAD_MD aside, are exactly NOT_TRUSTED.
fn bundle(issuer: Issuer, flags: &mut u32) -> i32 {
    if *flags & !BAD_MD != NOT_TRUSTED {
        return 0;
    }
    match issuer {
        Issuer::Anchored => *flags = 0,
        Issuer::Unknown => return NOT_ANCHORED,
        Issuer::NoBundle => return FATAL,
    }
    0
}

/// Whether a certificate is trusted, said without the code under test. The
/// bundle leaves NOT_TRUSTED beside any other flag alone, the name's included.
fn trusted(issuer: Issuer, flags: u32, leaf: bool) -> bool {
    let flags = flags & !(EXPIRED | FUTURE);
    (flags == 0 || (leaf && flags == CN_MISMATCH)) || (flags & !BAD_MD == NOT_TRUSTED && issuer == Issuer::Anchored)
}

fn origin() -> Origin {
    let secrets = DeviceSecrets {
        signing: Default::default(),
        service: Default::default(),
        wrap: Default::default(),
    };
    let at = Checkpoint { collection: [1; 32], head: [2; 32], version: 0, epoch: 0 };
    DeviceCredentials::new("https://hub.example.com:8443", Trust::Ca, [3; 16], [4; 16], secrets, at)
        .unwrap()
        .origin
}

/// The two keys' digests, computed once for millions of handshakes.
fn digest(spki: &[u8]) -> Hash {
    static DIGESTS: LazyLock<[Hash; 2]> = LazyLock::new(|| [RIGHT, WRONG].map(trust::spki_digest));
    DIGESTS[usize::from(spki != RIGHT)]
}

struct Outcome {
    /// mbedTLS completes: no call failed and no flag was left set.
    connected: bool,
    accepted: bool,
    refusal: Option<Refusal>,
}

/// One handshake over `certificates`, top of the chain first.
fn handshake(origin: &Origin, mode: &Trust, dates: Dates, certificates: &[(Issuer, u32)], spki: &[u8]) -> Outcome {
    let mut chain = Chain::default();
    let mut refusal = None;
    let mut left = 0;
    for (at, &(issuer, mut flags)) in certificates.iter().enumerate() {
        let depth = (certificates.len() - 1 - at) as i32;
        let error = chain.certificate(depth, &mut flags, spki, |flags| bundle(issuer, flags), |seen: Seen<'_>| {
            let verdict = trust::check(origin, mode, &Handshake {
                origin: origin.as_str(),
                chain: seen.chain,
                hostname: seen.hostname,
                dates,
                leaf_spki: digest(seen.leaf_spki),
            });
            refusal = verdict.err();
            verdict.is_ok()
        });
        if error != 0 {
            return Outcome { connected: false, accepted: chain.accepted(), refusal };
        }
        left |= flags;
    }
    Outcome { connected: left == 0, accepted: chain.accepted(), refusal }
}

/// Both modes against one chain. Trusted dates are the weaker refusal, so
/// they carry the CA claim; the firmware's unchecked dates refuse more.
fn check(origin: &Origin, certificates: &[(Issuer, u32)]) {
    let all = certificates.iter().enumerate().all(|(i, &(issuer, flags))| {
        trusted(issuer, flags, i + 1 == certificates.len())
    });
    let aborts = certificates.iter().any(|&(issuer, flags)| {
        issuer == Issuer::NoBundle && flags & !(EXPIRED | FUTURE | BAD_MD) == NOT_TRUSTED
    });
    let named = certificates.last().unwrap().1 & CN_MISMATCH == 0;
    let ca = handshake(origin, &Trust::Ca, Dates::Trusted, certificates, RIGHT);
    assert_eq!(ca.connected, ca.accepted, "CA connected without its decision: {certificates:x?}");
    assert!(!ca.connected || (all && named), "CA accepted an untrusted chain: {certificates:x?}");
    assert!(ca.connected || !(all && named && !aborts), "CA refused a trusted chain: {certificates:x?}");
    if !aborts && !all {
        assert_eq!(ca.refusal, Some(Refusal::Ca), "an untrusted chain was not refused as such: {certificates:x?}");
    }

    let pin = Trust::Pin(digest(RIGHT));
    let wrong = handshake(origin, &pin, Dates::Unchecked, certificates, WRONG);
    assert!(!wrong.connected && !wrong.accepted, "a pin accepted the wrong key: {certificates:x?}");
    if !aborts {
        assert_eq!(wrong.refusal, Some(Refusal::Pin));
    }
    let right = handshake(origin, &pin, Dates::Unchecked, certificates, RIGHT);
    assert_eq!(right.connected, !aborts, "a pin refused its own key: {certificates:x?}");
    assert_eq!(right.accepted, right.connected);
}

#[test]
fn no_leaf_flags_make_ca_accept_an_untrusted_chain_or_a_pin_a_wrong_key() {
    let origin = origin();
    for flags in 0..1 << BITS {
        for issuer in ISSUERS {
            check(&origin, &[(issuer, flags)]);
        }
    }
}

#[test]
fn no_issuer_above_the_leaf_is_forgotten() {
    let origin = origin();
    // Each bit alone and beside NOT_TRUSTED, as the bundle's rule reads it.
    let flags: Vec<u32> = (0..BITS)
        .flat_map(|bit| [1 << bit, 1 << bit | NOT_TRUSTED])
        .chain([0, NOT_TRUSTED, NOT_TRUSTED | EXPIRED | FUTURE, NOT_TRUSTED | BAD_MD | FUTURE])
        .collect();
    let upper: Vec<(Issuer, u32)> =
        ISSUERS.iter().flat_map(|&issuer| flags.iter().map(move |&flags| (issuer, flags))).collect();
    for &first in &upper {
        for &second in &upper {
            check(&origin, &[first, second]);
            for leaf in [(Issuer::Anchored, 0), (Issuer::Anchored, NOT_TRUSTED), (Issuer::Unknown, NOT_TRUSTED)] {
                check(&origin, &[first, second, leaf]);
            }
        }
    }
}

#[test]
fn any_other_bundle_error_aborts_and_an_aborted_or_empty_leaf_is_never_accepted() {
    for error in [1, -1, FATAL, NOT_ANCHORED - 1, NOT_ANCHORED + 1, i32::MIN] {
        let mut chain = Chain::default();
        assert_eq!(chain.certificate(0, &mut 0, RIGHT, |_| 0, |_| true), 0);
        assert!(chain.accepted());
        assert_eq!(chain.certificate(0, &mut 0, RIGHT, |_| error, |_| panic!("an aborted leaf was decided")), error);
        assert!(!chain.accepted(), "an earlier accept outlived an abort");
    }
    let mut flags = 0;
    let mut chain = Chain::default();
    assert_eq!(chain.certificate(0, &mut flags, b"", |_| 0, |_| panic!("an empty key was decided")), 0);
    assert!(!chain.accepted() && flags == NOT_TRUSTED);
    assert!(!Chain::default().accepted(), "no callback means no accept");
}

#[test]
fn a_name_mismatch_above_the_leaf_is_a_ca_failure() {
    let certificates = [(Issuer::Anchored, CN_MISMATCH), (Issuer::Anchored, 0)];
    let ca = handshake(&origin(), &Trust::Ca, Dates::Trusted, &certificates, RIGHT);
    assert!(!ca.connected, "a non-leaf name mismatch was masked");
    assert_eq!(ca.refusal, Some(Refusal::Ca));
}

#[test]
fn a_negative_depth_aborts_without_invoking_the_bundle() {
    let mut chain = Chain::default();
    assert_eq!(chain.certificate(0, &mut 0, RIGHT, |_| 0, |_| true), 0);
    assert!(chain.accepted());
    let mut called = false;
    let result = chain.certificate(-1, &mut 0, RIGHT, |_| { called = true; 0 }, |_| true);
    assert_eq!(result, FATAL, "a negative certificate depth did not abort");
    assert!(!called && !chain.accepted());
}

/// This test's build has no reviewed date exception.
#[test]
fn unchecked_dates_refuse_ca() {
    let good = handshake(&origin(), &Trust::Ca, Dates::Unchecked, &[(Issuer::Anchored, NOT_TRUSTED)], RIGHT);
    assert!(!good.connected && !good.accepted, "CA connected without trusted time");
    assert_eq!(good.refusal, Some(Refusal::UntrustedTime));
}
