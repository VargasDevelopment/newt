// SPDX-License-Identifier: MIT
use super::*;
use newt_core::hub_cutover::{Frontier, Inventory, ProgressMac, STATE_BYTES, leaf_hash};
use newt_core::hub_slots::{Hash, SlotFile};
use newt_hub_protocol::crypto::sha256;
use newt_native_storage::hub_one_book::removal::FrontierMac;
use support::STATE;

type Sha256 = hub_wire::Sha256;
const EPOCH_KEY: Hash = [0x31; 32];
const MAC: FrontierMac<'static> = FrontierMac(&EPOCH_KEY);
const SLOT: usize = journal::SLOT_BYTES;
const PAYLOAD: usize = 12 + 16 + 4 + 4 + SEALED_KEY_BYTES;
const TAG: usize = PAYLOAD + MAX_PACKAGE;
const PATH: &str = "/sd/Newt/State/newt-hub.nhc";

fn inventory(count: u32) -> Inventory {
    Inventory { fence: [3; 32], root: [if count == 0 { 0 } else { 4 }; 32], count }
}

fn start(file: &mut impl SlotFile, work: &mut Work<'_>) -> journal::Stored {
    let empty = journal::read::<_, Sha256>(file, work).unwrap();
    journal::prepare::<_, Sha256>(file, &empty, &TARGET, &KEY, work.sector).held().unwrap();
    journal::read::<_, Sha256>(file, work).unwrap()
}

fn state<'a>(work: &'a mut Work<'_>) -> &'a mut [u8; STATE_BYTES] {
    work.package.first_chunk_mut().unwrap()
}

fn book(index: u32) -> [u8; 16] {
    let mut book = [0; 16];
    book[..4].copy_from_slice(&index.to_be_bytes());
    book
}

fn push(frontier: &mut Frontier<'_>, index: u32) {
    frontier.push::<Sha256>(&book(index), leaf_hash::<Sha256>(&index.to_be_bytes())).unwrap();
}

fn oracle(start: u32, count: u32) -> Hash {
    match count {
        0 => [0; 32],
        1 => {
            let mut bytes = [0; 5];
            bytes[1..].copy_from_slice(&start.to_be_bytes());
            sha256(&bytes)
        }
        _ => {
            let left = count.next_power_of_two() / 2;
            let mut bytes = [1; 65];
            bytes[1..33].copy_from_slice(&oracle(start, left));
            bytes[33..].copy_from_slice(&oracle(start + left, count - left));
            sha256(&bytes)
        }
    }
}

#[test]
fn frontier_matches_rfc6962_and_limits_book_order() {
    let mut file = Memory::new([None; 2], FILE_BYTES);
    let mut work = Work { sector: &mut [0; SECTOR], key: &mut [0; SEALED_KEY_BYTES], package: &mut [0; MAX_PACKAGE] };
    let mut stored = start(&mut file, &mut work);
    for count in [0, 1, 2, 3, 7, 16, 511, 2_049, 4_096, 65_535] {
        let mut frontier = Frontier::start(&mut stored, state(&mut work), &inventory(count), &MAC).unwrap();
        for index in 0..count {
            assert!(frontier.root::<Sha256>().is_none());
            push(&mut frontier, index);
            assert!(frontier.push::<Sha256>(&book(index), [0; 32]).is_none());
        }
        assert_eq!(frontier.root::<Sha256>().unwrap(), oracle(0, count));
        assert!(frontier.push::<Sha256>(&book(count), [0; 32]).is_none());
    }
    assert!(Frontier::start(&mut stored, state(&mut work), &inventory(65_536), &MAC).is_none());
    let invalid_empty = Inventory { root: [4; 32], ..inventory(0) };
    assert!(Frontier::start(&mut stored, state(&mut work), &invalid_empty, &MAC).is_none());

    let mut firmware = Frontier::start(&mut stored, state(&mut work), &inventory(17), &MAC).unwrap();
    let mut hub = newt_hub_protocol::merkle::Frontier::new();
    for index in 0..17 {
        let mut encoded = [0; 93];
        let mut out = newt_hub_protocol::Encoder::new(&mut encoded);
        let source = newt_hub_protocol::client::cutover::Source {
            book: book(index), revision: 10, digest: [3; 32],
        };
        newt_hub_protocol::client::cutover::replacement(&mut out, &source, &[5; 32]).unwrap();
        let encoded = out.finish();
        let row = newt_hub_protocol::merkle::Row::manifest(encoded).unwrap();
        firmware.push::<Sha256>(&source.book, leaf_hash::<Sha256>(encoded)).unwrap();
        hub.push(row).unwrap();
    }
    assert_eq!(firmware.root::<Sha256>(), Some(hub.root().hash));
}

#[test]
fn frontier_rejects_body_and_tag_tampering_with_valid_slot_checksums() {
    let mut base = Memory::new([None; 2], FILE_BYTES);
    let mut work = Work { sector: &mut [0; SECTOR], key: &mut [0; SEALED_KEY_BYTES], package: &mut [0; MAX_PACKAGE] };
    let mut staging = start(&mut base, &mut work);
    let expected = inventory(3);
    let mut bytes = [0; STATE_BYTES];
    let mut frontier = Frontier::start(&mut staging, &mut bytes, &expected, &MAC).unwrap();
    push(&mut frontier, 0);
    frontier.save::<_, Sha256>(&mut base, work.sector).held().unwrap();
    let old_layout = hub_slots::Layout { latest: 2, magic: *b"NHC2", sectors: journal::SECTORS };
    let records = [0, 1].map(|slot| {
        hub_slots::scan::<_, Sha256>(&mut CardBytes(&base.bytes), old_layout, slot, work.sector, &mut |_, _| {})
            .unwrap().unwrap()
    });
    let chosen = records.iter().position(|record| record.newer).expect("v2 must refuse v3") * SLOT;
    assert_eq!(records.iter().map(|record| record.version).sum::<u32>(), 5);
    assert_eq!(FILE_BYTES, 57_856);
    let mut legacy = [0; 32 + STATE_BYTES];
    legacy[..32].copy_from_slice(&expected.fence);
    legacy[32..].copy_from_slice(&bytes);
    let legacy_tag = newt_native_storage::hub_one_book::removal::progress_tag(&EPOCH_KEY, &legacy).unwrap();
    assert_ne!(legacy_tag, MAC.tag(&expected.fence, &bytes));

    for offset in [0, 32, 68, 72, 88, TAG - PAYLOAD] {
        let mut file = Memory::new([None; 2], FILE_BYTES);
        file.bytes.copy_from_slice(&base.bytes);
        let slot = &mut file.bytes[chosen..][..SLOT];
        slot[PAYLOAD + offset] ^= 1;
        support::reseal(slot);
        let mut stored = journal::read::<_, Sha256>(&mut file, &mut work).unwrap();
        assert_eq!(stored.progress_len(), STATE_BYTES);
        assert!(Frontier::resume(&mut stored, state(&mut work), &expected, &MAC).is_none(), "tampered frontier checkpoint");
    }
    let mut stored = journal::read::<_, Sha256>(&mut base, &mut work).unwrap();
    for other in [Inventory { fence: [5; 32], ..expected }, Inventory { root: [5; 32], ..expected }, Inventory { count: 4, ..expected }] {
        assert!(Frontier::resume(&mut stored, state(&mut work), &other, &MAC).is_none(), "different frozen inventory");
    }
    assert!(Frontier::resume(&mut stored, state(&mut work), &expected, &FrontierMac(&[0; 32])).is_none());
}

#[test]
fn frontier_rejects_a_mac_valid_noncanonical_peak() {
    let mut file = Memory::new([None; 2], FILE_BYTES);
    let mut work = Work { sector: &mut [0; SECTOR], key: &mut [0; SEALED_KEY_BYTES], package: &mut [0; MAX_PACKAGE] };
    let mut staging = start(&mut file, &mut work);
    let expected = inventory(3);
    let mut bytes = [0; STATE_BYTES];
    let mut frontier = Frontier::start(&mut staging, &mut bytes, &expected, &MAC).unwrap();
    push(&mut frontier, 0);
    frontier.save::<_, Sha256>(&mut file, work.sector).held().unwrap();
    let slot = file.bytes.chunks_exact_mut(SLOT).find(|slot| slot[4] == 3).unwrap();
    slot[PAYLOAD + 88 + 32] = 11;
    let tag = MAC.tag(&expected.fence, slot[PAYLOAD..].first_chunk().unwrap());
    slot[TAG..TAG + 32].copy_from_slice(&tag);
    support::reseal(slot);
    let mut stored = journal::read::<_, Sha256>(&mut file, &mut work).unwrap();
    assert!(Frontier::resume(&mut stored, state(&mut work), &expected, &MAC).is_none(), "unused peak must be zero");
}

#[test]
fn cold_boot_resumes_old_or_new_authenticated_frontier_at_every_write_cut() {
    let mut card = support::card_with(PATH, vec![0; FILE_BYTES]);
    let mut sector = [0; SECTOR];
    let mut work = Work { sector: &mut sector, key: &mut [0; SEALED_KEY_BYTES], package: &mut [0; MAX_PACKAGE] };
    let expected = inventory(5);
    {
        let mut file = hub_records::RecordFile::cutover(&mut card.fat, &mut card.facts, STATE).unwrap();
        let mut staging = start(&mut file, &mut work);
        let mut bytes = [0; STATE_BYTES];
        let mut frontier = Frontier::start(&mut staging, &mut bytes, &expected, &MAC).unwrap();
        for i in 0..2 { push(&mut frontier, i); }
        frontier.save::<_, Sha256>(&mut file, work.sector).held().unwrap();
    }
    let old = support::bytes_at(&card, PATH);
    let mut observed = [false; 2];
    for cut in 1..900 {
        let mut card = support::card_with(PATH, old.clone());
        {
            let mut file = hub_records::RecordFile::cutover(&mut card.fat, &mut card.facts, STATE).unwrap();
            let mut kept = journal::read::<_, Sha256>(&mut file, &mut work).unwrap();
            let mut bytes = *state(&mut work);
            let mut frontier = Frontier::resume(&mut kept, &mut bytes, &expected, &MAC).unwrap();
            push(&mut frontier, 2);
            push(&mut frontier, 3);
            drop(file);
            card.cut_in(cut);
            let mut file = hub_records::RecordFile::cutover(&mut card.fat, &mut card.facts, STATE).unwrap();
            let _ = frontier.save::<_, Sha256>(&mut file, work.sector);
        }
        let completed = !card.off;
        card.boot();
        card.model.cut_after = None;
        *work.package.first_chunk_mut::<STATE_BYTES>().unwrap() = [0xcc; STATE_BYTES];
        let mut file = hub_records::RecordFile::cutover(&mut card.fat, &mut card.facts, STATE).unwrap();
        let mut kept = journal::read::<_, Sha256>(&mut file, &mut work).unwrap();
        assert_eq!(*work.key, KEY);
        let mut frontier = Frontier::resume(&mut kept, state(&mut work), &expected, &MAC).unwrap();
        let staged = frontier.staged_count();
        assert!(matches!(staged, 2 | 4));
        observed[(staged == 4) as usize] = true;
        assert_eq!(frontier.last_book(), Some(&book(staged - 1)));
        for i in staged..5 { push(&mut frontier, i); }
        assert_eq!(frontier.root::<Sha256>(), Some(oracle(0, 5)));
        if completed {
            assert_eq!(staged, 4);
            assert_eq!(observed, [true, true]);
            return;
        }
    }
    panic!("frontier update never completed");
}

#[test]
fn v3_freezing_and_signing_preserve_the_package_through_torn_mirrors() {
    let mut base = Memory::new([None; 2], FILE_BYTES);
    let mut work = Work { sector: &mut [0; SECTOR], key: &mut [0; SEALED_KEY_BYTES], package: &mut [0; MAX_PACKAGE] };
    let mut staging = start(&mut base, &mut work);
    let expected = inventory(2);
    let mut bytes = [0; STATE_BYTES];
    let mut frontier = Frontier::start(&mut staging, &mut bytes, &expected, &MAC).unwrap();
    push(&mut frontier, 0);
    frontier.save::<_, Sha256>(&mut base, work.sector).held().unwrap();
    push(&mut frontier, 1);
    assert_eq!(frontier.freeze::<_, Sha256>(&mut base, &PACKAGE, &[1; 32], work.sector), Saved::NotSaved);
    frontier.save::<_, Sha256>(&mut base, work.sector).held().unwrap();
    let restored = journal::read::<_, Sha256>(&mut base, &mut work).unwrap();
    assert!(restored.is_frontier());
    assert_eq!(journal::save_progress::<_, Sha256>(&mut base, &restored, &[0; 12], &[1; 32], work.sector).held().err(), Some(Saved::NotSaved));
    assert_eq!(journal::save_draft::<_, Sha256>(&mut base, &restored, &PACKAGE, &[1; 32], work.sector), Saved::NotSaved);
    for left in 0..=(2 * journal::SECTORS + 1) {
        let mut file = Memory::new([None; 2], FILE_BYTES);
        file.bytes.copy_from_slice(&base.bytes);
        file.left = Some(left);
        let _ = frontier.freeze::<_, Sha256>(&mut file, &PACKAGE, &[1; 32], work.sector);
        file.left = None;
        let mut draft = journal::read::<_, Sha256>(&mut file, &mut work).unwrap();
        if draft.can_abort() {
            assert!(left < journal::SECTORS);
            continue;
        }
        assert!(draft.is_frontier());
        assert_eq!(draft.phase(), Phase::Prepared(MAX_PACKAGE));
        assert_eq!(draft.can_sign(), left >= 2 * journal::SECTORS);
        assert!(Frontier::resume(&mut draft, state(&mut work), &expected, &MAC).is_none());
        assert_eq!(*work.package, PACKAGE);
        if !draft.can_sign() {
            journal::mirror_package::<_, Sha256>(&mut file, &draft, work.sector).held().unwrap();
        }
        let mirrored = journal::read::<_, Sha256>(&mut file, &mut work).unwrap();
        if left != journal::SECTORS && left != 2 * journal::SECTORS {
            continue;
        }
        for signing_cut in 0..=(2 * journal::SECTORS + 1) {
            let mut signing = Memory::new([None; 2], FILE_BYTES);
            signing.bytes.copy_from_slice(&file.bytes);
            signing.left = Some(signing_cut);
            let _ = journal::sign::<_, Sha256>(&mut signing, &mirrored, OFFSET, &SIGNATURE, work.sector);
            signing.left = None;
            let signed = journal::read::<_, Sha256>(&mut signing, &mut work).unwrap();
            assert!(!signed.can_abort());
            assert!(signed.is_frontier());
            match signed.phase() {
                Phase::Prepared(_) => assert_eq!(*work.package, PACKAGE),
                Phase::Signed(_) => {
                    assert_eq!(signed.can_publish(), signing_cut >= 2 * journal::SECTORS);
                    assert_eq!(&work.package[OFFSET..][..64], &SIGNATURE);
                    assert_eq!(&work.package[..OFFSET], &PACKAGE[..OFFSET]);
                    assert_eq!(&work.package[OFFSET + 64..], &PACKAGE[OFFSET + 64..]);
                    assert_eq!(journal::sign::<_, Sha256>(&mut signing, &signed, OFFSET, &[1; 64], work.sector), Saved::NotSaved);
                }
                _ => panic!("signing reopened staging"),
            }
        }
    }
}
