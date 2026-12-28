// SPDX-License-Identifier: MIT
#![cfg(feature = "hub")]

extern crate alloc;
pub use newt_native_storage::*;
#[allow(dead_code)] // Reuse the complete FAT model for card faults.
#[path = "../../tests/sd_reading_state/model.rs"]
mod model;

use hub_setup::{MAX_BYTES, Purpose, ReadError, Setup, read_card};
use model::{Effect, Fault, Op};
use newt_hub_protocol::wire::{self, Codec, Form, MAX_ORIGIN, Name, V1Bounds};
use zeroize::Zeroizing;

const ORIGIN: &str = "https://hub.example.com:8443";
const PIN: &str = "a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1";
const INVITE: &str = "b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2b2";

#[test]
fn supplies_exact_origin_and_pin_to_the_pairing_transcript() {
    for (ending, purpose, word) in [("\n", Purpose::First, "first"), ("\r\n", Purpose::Join, "join")] {
        let bytes = ["newt-sync 1", word, ORIGIN, PIN, INVITE, ""].join(ending);
        let setup = Setup::decode(bytes.as_bytes()).unwrap();
        assert_eq!(setup.purpose(), purpose);
        assert_eq!(setup.origin(), ORIGIN);
        assert_eq!(setup.trust(), newt_hub_protocol::device::credentials::Trust::Pin([0xa1; 32]));
        assert_eq!(setup.invite(), &[0xb2; 32]);
        let mut output = [0; MAX_ORIGIN + 40];
        let trust = setup.trust_descriptor(&mut output).unwrap();
        let bound = Codec::new(&V1Bounds, |_| Err(wire::Unavailable))
            .decode(Form::PinTrust, trust)
            .unwrap();
        assert_eq!(bound.named(Name::Origin).unwrap().text().unwrap(), ORIGIN);
        assert_eq!(bound.field(1).unwrap().bytes().unwrap(), &[0xa1; 32]);
    }
}

#[test]
fn rejects_ambiguous_or_unbounded_setup_inputs() {
    for (version, purpose, origin, pin, invite) in [
        ("newt-sync 2", "join", ORIGIN, PIN, INVITE),
        ("newt-sync 1", "member", ORIGIN, PIN, INVITE),
        ("newt-sync 1", "join", "http://hub.example.com", PIN, INVITE),
        ("newt-sync 1", "join", "https://hub.example.com/", PIN, INVITE),
        ("newt-sync 1", "join", "https://x@hub.example.com", PIN, INVITE),
        ("newt-sync 1", "first", "https://hub.example.com/invite", PIN, INVITE),
        ("newt-sync 1", "first", "https://hub.example.com?token=secret", PIN, INVITE),
        ("newt-sync 1", "first", "https://hub.example.com#pin", PIN, INVITE),
        ("newt-sync 1", "join", "https://hub.example.com:0", PIN, INVITE),
        ("newt-sync 1", "join", "https://hub.example.com\0", PIN, INVITE),
        ("newt-sync 1", "join", ORIGIN, &PIN[..63], INVITE),
        ("newt-sync 1", "join", ORIGIN, INVITE, ""),
        ("newt-sync 1", "join", ORIGIN, PIN, &"0".repeat(64)),
    ] {
        let bytes = format!("{version}\n{purpose}\n{origin}\n{pin}\n{invite}\n");
        assert!(Setup::decode(bytes.as_bytes()).is_none());
    }
    let origin = format!("https://{}", "a".repeat(MAX_BYTES));
    let bytes = format!("newt-sync 1\njoin\n{origin}\n{PIN}\n{INVITE}\n");
    assert!(Setup::decode(bytes.as_bytes()).is_none());
    let bytes = format!("newt-sync 1\njoin\n{ORIGIN}\n{PIN}\n{INVITE}\n{PIN}");
    assert!(Setup::decode(bytes.as_bytes()).is_none());
    assert!(Setup::decode(b"\xff").is_none());
}

const SETUP_PATH: &str = "/newt-sd/Newt/Sync/newt-sync.txt";

fn setup_file_bytes() -> Vec<u8> {
    format!(
        "newt-sync 1\njoin\nhttps://hub.example.com\n{}\n{}\n",
        "ab".repeat(32),
        "cd".repeat(32),
    ).into_bytes()
}

fn setup_file_card(bytes: &[u8]) -> model::Model {
    let mut card = model::Model::default();
    card.files.insert(SETUP_PATH.into(), model::File {
        durable: bytes.into(),
        readable: bytes.into(),
    });
    card
}

#[test]
fn hub_setup_card_reads_a_bounded_file_without_consuming_it() {
    let mut scratch = Zeroizing::new([0; MAX_BYTES + 1]);
    assert!(matches!(read_card(&mut model::Model::default(), &mut scratch), Err(ReadError::Missing)));

    let bytes = setup_file_bytes();
    let mut card = setup_file_card(&bytes);
    card.faults.push(Fault::new(Op::Read, 1, 8, Effect::Short(24), 24));
    let setup = read_card(&mut card, &mut scratch).unwrap();
    assert_eq!(setup.purpose(), Purpose::Join);
    assert_eq!(setup.invite(), &[0xcd; 32]);
    assert_eq!(card.files[SETUP_PATH].readable, bytes);
    assert_eq!(card.files[SETUP_PATH].durable, bytes);
}

#[test]
fn hub_setup_card_refuses_unverified_reads() {
    let bytes = setup_file_bytes();
    let mut scratch = Zeroizing::new([0; MAX_BYTES + 1]);
    for op in [Op::Fstat, Op::Read, Op::Close] {
        let mut card = setup_file_card(&bytes);
        card.faults.push(Fault::new(op, 1, 1, Effect::Errno("EIO"), 0));
        assert!(matches!(read_card(&mut card, &mut scratch), Err(ReadError::Card)), "{op:?}");
        assert_eq!(card.files[SETUP_PATH].readable, bytes);
        assert_eq!(card.files[SETUP_PATH].durable, bytes);
    }
}

#[test]
fn hub_setup_card_refuses_a_valid_prefix_of_a_larger_file() {
    let mut bytes = setup_file_bytes();
    let complete_prefix = bytes.len();
    bytes.extend_from_slice(b"unexpected line\n");
    let mut scratch = Zeroizing::new([0; MAX_BYTES + 1]);
    let mut card = setup_file_card(&bytes);
    card.faults.push(Fault::new(Op::Read, 1, 1, Effect::Short(complete_prefix), 0));
    card.faults.push(Fault::new(Op::Read, 2, 1, Effect::Short(0), 0));
    assert!(matches!(read_card(&mut card, &mut scratch), Err(ReadError::Invalid)));
    assert_eq!(card.files[SETUP_PATH].readable, bytes);
    assert_eq!(card.files[SETUP_PATH].durable, bytes);

    bytes.resize(MAX_BYTES + 1, 0);
    let mut card = setup_file_card(&bytes);
    assert!(matches!(read_card(&mut card, &mut scratch), Err(ReadError::Invalid)));
    assert_eq!(card.files[SETUP_PATH].durable, bytes);
}

#[test]
fn cleanup_removes_only_the_redeemed_delivery() {
    use newt_hub_protocol::crypto::sha256;
    let bytes = setup_file_bytes();
    let consumed = sha256(&[0xcd; 32]);
    let another = sha256(&[0x82; 32]);
    let mut card = setup_file_card(&bytes);
    assert!(!hub_setup::remove_card(&mut card, &another));
    assert_eq!(card.files[SETUP_PATH].durable, bytes);
    let mut card = setup_file_card(&bytes);
    card.faults.push(Fault::new(Op::Close, 1, 1, Effect::Errno("EIO"), 0));
    assert!(!hub_setup::remove_card(&mut card, &consumed));
    assert_eq!(card.files[SETUP_PATH].durable, bytes);
    let mut card = setup_file_card(&bytes);
    assert!(hub_setup::remove_card(&mut card, &consumed));
    assert!(!card.files.contains_key(SETUP_PATH));
    assert!(hub_setup::remove_card(&mut card, &consumed));
}

#[test]
fn ca_delivery_is_bound_to_the_exact_official_origin() {
    use newt_core::hub_time::{OFFICIAL_HOST, OFFICIAL_ORIGIN as official};
    for origin in [official, &format!("{official}:443"), "https://other.example.com"] {
        let bytes = format!("newt-sync 1\njoin\n{origin}\nca\n{INVITE}\n");
        let setup = Setup::decode(bytes.as_bytes());
        if origin == official {
            let setup = setup.unwrap();
            assert_eq!(setup.trust(), newt_hub_protocol::device::credentials::Trust::Ca);
            let mut output = [0; MAX_ORIGIN + 40];
            let descriptor = setup.trust_descriptor(&mut output).unwrap();
            let codec = Codec::new(&V1Bounds, |_| Err(wire::Unavailable));
            let bound = codec.decode(Form::CaTrust, descriptor).unwrap();
            assert_eq!(bound.named(Name::Host).unwrap().text().unwrap(), OFFICIAL_HOST);
        } else {
            assert!(setup.is_none());
        }
    }
}
