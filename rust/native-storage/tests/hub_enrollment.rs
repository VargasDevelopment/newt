// SPDX-License-Identifier: MIT
#![cfg(feature = "hub")]
extern crate alloc;
pub use newt_native_storage::*;
#[allow(dead_code)]
#[path = "../../tests/sd_reading_state/model.rs"]
mod model;
#[allow(dead_code)]
#[path = "index_store/card.rs"]
mod card;
#[path = "hub_records/boot.rs"]
mod boot;
use boot::Card;
use hub_enrollment::{FILE_BYTES, MAX_REQUEST, V1_FILE_BYTES, V1_MAX_REQUEST, load, save};
use model::{Effect, Fault, Op};
use newt_hub_protocol::crypto::sha256;
const ROOT: &str = "/sd/Cache";
const STATE: &str = "/sd/Newt/State";
const REQUEST: [u8; MAX_REQUEST] = [0x5a; MAX_REQUEST];

fn read(card: &mut Card) -> Option<Vec<u8>> {
    let mut out = [0; MAX_REQUEST];
    let len = load(&mut card.fat, &mut card.facts, STATE, &mut out, &mut [0; 512])?;
    Some(out[..len].to_vec())
}
fn write(card: &mut Card) -> bool {
    save(&mut card.fat, &mut card.facts, STATE, &REQUEST, &mut [0; 512])
}

#[test]
fn enrollment_reads_back_only_the_exact_durable_request_after_a_cold_boot() {
    let mut card = Card::new();
    assert_eq!(read(&mut card), None);
    assert!(write(&mut card));
    assert_eq!(read(&mut card), Some(REQUEST.to_vec()));
    card.boot();
    assert_eq!(read(&mut card), Some(REQUEST.to_vec()));
    let file = card.model.files.get_mut(&format!("{STATE}/newt-hub.nhe")).unwrap();
    file.durable[17] ^= 1;
    file.readable = file.durable.clone();
    card.boot();
    assert_eq!(read(&mut card), None, "corruption must refuse the request");
}

#[test]
fn enrollment_failed_sync_is_unconfirmed_even_when_fat_reads_the_written_bytes() {
    let mut card = Card::new();
    assert!(write(&mut card));
    card.model.faults.push(Fault::new(Op::Sync, 1, 100, Effect::Errno("EIO"), 0));
    assert!(!write(&mut card), "failed fsync cannot confirm enrollment");
    assert_eq!(read(&mut card), None, "a later owner must not read buffered bytes");
    card.boot();
    assert_eq!(read(&mut card), Some(REQUEST.to_vec()));
}

#[test]
fn enrollment_power_cuts_never_confirm_a_request_that_does_not_survive() {
    let mut full = false;
    for cut in 1..180 {
        let mut card = Card::new();
        card.cut_in(cut);
        let saved = write(&mut card);
        card.boot();
        let restored = read(&mut card);
        assert!(restored.is_none() || restored == Some(REQUEST.to_vec()));
        if saved {
            assert_eq!(restored, Some(REQUEST.to_vec()), "confirmed bytes were lost");
            full = true;
            break;
        }
    }
    assert!(full, "the cut sweep must include a complete save");
}

fn make_nhe1_file(payload: &[u8]) -> Vec<u8> {
    assert!(payload.len() <= V1_MAX_REQUEST);
    let mut bytes = vec![0u8; V1_FILE_BYTES];
    bytes[..4].copy_from_slice(b"NHE1");
    bytes[4..6].copy_from_slice(&(payload.len() as u16).to_le_bytes());
    bytes[6..6 + payload.len()].copy_from_slice(payload);
    let sum = sha256(&bytes[..480]);
    bytes[480..512].copy_from_slice(&sum);
    bytes
}

#[test]
fn nhe2_round_trips_suite2_requests_and_survives_single_slot_corruption() {
    assert_eq!(FILE_BYTES, 4_608);
    assert_eq!(MAX_REQUEST, 1_536);
    let req_1465: Vec<u8> = (0..1_465).map(|i| ((i * 29 + 5) & 0xff) as u8).collect();
    let req_1536: Vec<u8> = (0..1_536).map(|i| ((i * 53 + 11) & 0xff) as u8).collect();

    let mut card = Card::new();
    assert!(save(&mut card.fat, &mut card.facts, STATE, &req_1465, &mut [0; 512]));
    card.boot();
    assert_eq!(read(&mut card), Some(req_1465.clone()));
    assert_eq!(card.model.files[&format!("{STATE}/newt-hub.nhe")].durable.len(), FILE_BYTES);

    // Second save writes the alternate NHE2 slot; corrupting the newer slot still falls back cleanly,
    // and corrupting the older slot keeps the newer 1,536 B request!
    assert!(save(&mut card.fat, &mut card.facts, STATE, &req_1536, &mut [0; 512]));
    card.boot();
    assert_eq!(read(&mut card), Some(req_1536.clone()));

    let path = format!("{STATE}/newt-hub.nhe");
    let intact = card.model.files[&path].durable.clone();
    // Corrupt slot 0 (older 1,465 B request) -> slot 1 (1,536 B) still stands!
    let mut damaged0 = card.model.files[&path].durable.clone();
    damaged0[100] ^= 1;
    card.model.files.insert(path.clone(), model::File { durable: damaged0.clone(), readable: damaged0 });
    card.boot();
    assert_eq!(read(&mut card), Some(req_1536.clone()));
    // Corrupt slot 1 (newer 1,536 B request) -> slot 0 (1,465 B) still stands!
    let mut damaged1 = intact;
    damaged1[2_048 + 100] ^= 1;
    card.model.files.insert(path, model::File { durable: damaged1.clone(), readable: damaged1 });
    card.boot();
    assert_eq!(read(&mut card), Some(req_1465));
}

#[test]
fn nhe1_reads_transparently_and_migrates_atomically_to_nhe2_through_every_cut() {
    let path = format!("{STATE}/newt-hub.nhe");
    let v1_req: Vec<u8> = (0..V1_MAX_REQUEST).map(|i| ((i * 17 + 9) & 0xff) as u8).collect();
    let v2_req: Vec<u8> = (0..MAX_REQUEST).map(|i| ((i * 41 + 3) & 0xff) as u8).collect();
    let v1_bytes = make_nhe1_file(&v1_req);
    assert_eq!(v1_bytes.len(), 1_024);

    // 1. Transparent read of authentic 1,024 B NHE1 file writes zero bytes.
    let mut card = Card::new();
    card.model.dirs.extend(["/sd/Newt".into(), STATE.into()]);
    card.model.files.insert(path.clone(), model::File { durable: v1_bytes.clone(), readable: v1_bytes.clone() });
    assert_eq!(read(&mut card), Some(v1_req.clone()));
    assert_eq!(card.writes, 0);
    assert_eq!(card.model.files[&path].durable, v1_bytes);

    // 2. Exhaustive power-cut sweep across NHE1 (1,024 B) -> NHE2 (4,608 B) migration:
    //    every cut cold-boots cleanly to EITHER the intact NHE1 request OR the full 1,536 B NHE2 request!
    let mut saw_v1 = false;
    let mut saw_v2 = false;
    let mut completed = false;
    for cut in 1..250 {
        let mut card = Card::new();
        card.model.dirs.extend(["/sd/Newt".into(), STATE.into()]);
        card.model.files.insert(path.clone(), model::File { durable: v1_bytes.clone(), readable: v1_bytes.clone() });
        card.cut_in(cut);
        let saved = save(&mut card.fat, &mut card.facts, STATE, &v2_req, &mut [0; 512]);
        let clean = !card.off;
        card.model.cut_after = None;
        card.boot();
        let restored = read(&mut card);
        if restored == Some(v1_req.clone()) {
            saw_v1 = true;
            assert!(!saved, "cut {cut} confirmed migration while still holding v1");
        } else if restored == Some(v2_req.clone()) {
            saw_v2 = true;
            if clean {
                assert!(saved);
                let disk = &card.model.files[&path].durable;
                assert_eq!(disk.len(), FILE_BYTES);
                assert_eq!(&disk[..4], b"NHE2");
                assert_eq!(&disk[2_048..2_052], b"NHE2");
                completed = true;
                break;
            }
        } else {
            panic!("NHE1 -> NHE2 migration cut {cut} lost request: {restored:?}");
        }
    }
    assert!(saw_v1 && saw_v2 && completed, "NHE1 -> NHE2 migration cut sweep must cross atomic point");

    // 3. Sector-tear sweep during NHE1 -> NHE2 migration: tearing any write (even on the very
    //    first slot sector before sync) must never destroy NHE1 before NHE2 slot 1 is durable!
    for nth in 1..20u32 {
        let mut card = Card::new();
        card.model.dirs.extend(["/sd/Newt".into(), STATE.into()]);
        card.model.files.insert(path.clone(), model::File { durable: v1_bytes.clone(), readable: v1_bytes.clone() });
        card.model.faults.push(Fault::new(Op::Write, nth, u32::MAX, Effect::Tear(200), 0));
        let _ = save(&mut card.fat, &mut card.facts, STATE, &v2_req, &mut [0; 512]);
        card.model.faults.clear();
        card.boot();
        let restored = read(&mut card);
        assert!(
            restored == Some(v1_req.clone()) || restored == Some(v2_req.clone()),
            "NHE1 -> NHE2 migration tear at write {nth} lost request: {restored:?}",
        );
    }
}

#[test]
fn nhe2_refuses_newer_version_and_recovers_from_partial_extension() {
    use hub_enrollment::{EnrollmentLoad, load_status};
    let path = format!("{STATE}/newt-hub.nhe");

    // 1. Intact NHE2 slot with unknown version 2 must return Failed and refuse writes with zero disk changes.
    let mut newer = vec![0u8; FILE_BYTES];
    newer[..4].copy_from_slice(b"NHE2");
    newer[4..8].copy_from_slice(&2u32.to_le_bytes());
    newer[8..12].copy_from_slice(&1u32.to_le_bytes());
    let sum = sha256(&newer[..2_048 - 32]);
    newer[2_048 - 32..2_048].copy_from_slice(&sum);
    let mut card = Card::new();
    card.model.dirs.extend(["/sd/Newt".into(), STATE.into()]);
    card.model.files.insert(path.clone(), model::File { durable: newer.clone(), readable: newer.clone() });
    let mut out = [0xeeu8; MAX_REQUEST];
    assert_eq!(load_status(&mut card.fat, &mut card.facts, STATE, &mut out, &mut [0; 512]), EnrollmentLoad::Failed);
    assert!(out.iter().all(|&b| b == 0), "failed load must wipe output buffer");
    card.writes = 0;
    assert!(!save(&mut card.fat, &mut card.facts, STATE, &REQUEST, &mut [0; 512]));
    assert_eq!(card.writes, 0, "newer NHE2 version must not be overwritten");
    assert_eq!(card.model.files[&path].durable, newer);

    // 2. Partial-extension crash missing only the barrier sector (4,096 B = 2 * SLOT_BYTES)
    //    still reads intact NHE1 and completes migration to 4,608 B NHE2 on retry.
    let v1_req: Vec<u8> = (0..V1_MAX_REQUEST).map(|i| ((i * 7 + 1) & 0xff) as u8).collect();
    let mut partial = make_nhe1_file(&v1_req);
    partial.resize(2 * 2_048, 0);
    let mut card = Card::new();
    card.model.dirs.extend(["/sd/Newt".into(), STATE.into()]);
    card.model.files.insert(path.clone(), model::File { durable: partial.clone(), readable: partial });
    assert_eq!(read(&mut card), Some(v1_req));
    assert!(save(&mut card.fat, &mut card.facts, STATE, &REQUEST, &mut [0; 512]));
    card.boot();
    assert_eq!(read(&mut card), Some(REQUEST.to_vec()));
    assert_eq!(card.model.files[&path].durable.len(), FILE_BYTES);
}
