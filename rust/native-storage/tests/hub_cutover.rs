// SPDX-License-Identifier: MIT
//! Removal journal durability and immutable retry bytes.
#![cfg(feature = "hub")]
extern crate alloc;
pub use newt_native_storage::*;
#[allow(dead_code)] // Reuse the complete existing FAT model.
#[path = "../../tests/sd_reading_state/model.rs"]
mod model;
#[allow(dead_code)]
#[path = "index_store/card.rs"]
mod card;
#[path = "hub_records/boot.rs"]
mod boot;
#[allow(dead_code)]
#[path = "hub_records/support.rs"]
mod support;

use newt_core::hub_cutover::{
    self as journal, FILE_BYTES, MAX_PACKAGE, Phase, SEALED_KEY_BYTES, V1_FILE_BYTES,
    V1_MAX_PACKAGE, V1_SECTORS, Work,
};
use newt_core::hub_slots::{SECTOR, Saved};
use support::Memory;

const ROOT: &str = "/sd/Cache";
const KEY: [u8; SEALED_KEY_BYTES] = [9; SEALED_KEY_BYTES];
const PACKAGE: [u8; MAX_PACKAGE] = [4; MAX_PACKAGE];
const TARGET: [u8; 16] = [6; 16];

const OFFSET: usize = 501;
const SIGNATURE: [u8; 64] = [5; 64];

#[test]
fn a_valid_card_checksum_cannot_authorize_an_altered_draft() {
    use newt_native_storage::hub_one_book::removal::{authentic_draft, draft_tag};
    let sealing_key = [0x33; 32];
    let epoch_key = [0x41; 32];
    let mut file = Memory::new([None; 2], FILE_BYTES);
    let mut work = Work { sector: &mut [0; SECTOR], key: &mut [0; SEALED_KEY_BYTES], package: &mut [0; MAX_PACKAGE] };
    let empty = journal::read::<_, hub_wire::Sha256>(&mut file, &mut work).unwrap();
    journal::prepare::<_, hub_wire::Sha256>(&mut file, &empty, &TARGET, &KEY, work.sector).held().unwrap();
    let staging = journal::read::<_, hub_wire::Sha256>(&mut file, &mut work).unwrap();
    let tag = draft_tag(&sealing_key, &epoch_key, &PACKAGE);
    assert!(authentic_draft(&sealing_key, &epoch_key, &PACKAGE, &tag));
    let mut forged = PACKAGE;
    forged[OFFSET] ^= 1;
    journal::save_draft::<_, hub_wire::Sha256>(&mut file, &staging, &forged, &tag, work.sector).held().unwrap();
    let readable = journal::read::<_, hub_wire::Sha256>(&mut file, &mut work).unwrap();
    assert!(readable.can_sign(), "the journal alone confirms only storage integrity");
    assert!(!authentic_draft(&sealing_key, &epoch_key, work.package, readable.tag()),
        "a valid card checksum cannot authenticate altered draft bytes");
    assert!(!authentic_draft(&sealing_key, &[8; 32], &PACKAGE, &tag));
}

#[test]
fn confirmed_progress_returns_in_staging_after_power_loss() {
    let mut file = Memory::new([None; 2], FILE_BYTES);
    let mut work = Work { sector: &mut [0; SECTOR], key: &mut [0; SEALED_KEY_BYTES], package: &mut [0; MAX_PACKAGE] };
    let empty = journal::read::<_, hub_wire::Sha256>(&mut file, &mut work).unwrap();
    journal::prepare::<_, hub_wire::Sha256>(&mut file, &empty, &TARGET, &KEY, work.sector).held().unwrap();
    let staging = journal::read::<_, hub_wire::Sha256>(&mut file, &mut work).unwrap();
    let progress = [0x73; 1500];
    let tag = [0x11; 32];
    journal::save_progress::<_, hub_wire::Sha256>(&mut file, &staging, &progress, &tag, work.sector).held().unwrap();
    let restored = journal::read::<_, hub_wire::Sha256>(&mut file, &mut work).unwrap();
    assert!(restored.can_abort());
    assert!(!restored.can_sign());
    assert_eq!(restored.progress_len(), progress.len());
    assert_eq!(restored.tag(), &tag);
    assert_eq!(&work.package[..progress.len()], &progress);
    journal::save_draft::<_, hub_wire::Sha256>(&mut file, &restored, &PACKAGE[..1000], &tag, work.sector).held().unwrap();
    let draft = journal::read::<_, hub_wire::Sha256>(&mut file, &mut work).unwrap();
    assert!(draft.can_sign());
    assert_eq!(draft.progress_len(), 0);
}

#[test]
fn signing_a_removal_keeps_its_original_sealed_key_and_request() {
    let mut work = Work { sector: &mut [0; SECTOR], key: &mut [0; SEALED_KEY_BYTES], package: &mut [0; MAX_PACKAGE] };
    let mut expected = PACKAGE;
    expected[OFFSET..OFFSET + SIGNATURE.len()].copy_from_slice(&SIGNATURE);
    let mut base = Memory::new([None; 2], FILE_BYTES);
    let empty = journal::read::<_, hub_wire::Sha256>(&mut base, &mut work).unwrap();
    assert_eq!(empty.phase(), Phase::Empty);
    let _ = journal::prepare::<_, hub_wire::Sha256>(&mut base, &empty, &TARGET, &KEY, work.sector).held().unwrap();
    let staging = journal::read::<_, hub_wire::Sha256>(&mut base, &mut work).unwrap();
    assert!(staging.can_abort());
    assert_eq!(journal::sign::<_, hub_wire::Sha256>(&mut base, &staging, OFFSET, &SIGNATURE, work.sector), Saved::NotSaved);
    let _ = journal::save_draft::<_, hub_wire::Sha256>(&mut base, &staging, &PACKAGE, &[0x99; 32], work.sector).held().unwrap();
    let draft = journal::read::<_, hub_wire::Sha256>(&mut base, &mut work).unwrap();
    assert!(draft.can_sign());
    assert!(!draft.can_abort(), "draft must bar abort");

    for left in 0..200 {
        let mut file = Memory::new([None; 2], FILE_BYTES);
        file.bytes.copy_from_slice(&base.bytes);
        file.left = Some(left);
        let result = journal::sign::<_, hub_wire::Sha256>(&mut file, &draft, OFFSET, &SIGNATURE, work.sector);
        file.left = None;
        let restored = journal::read::<_, hub_wire::Sha256>(&mut file, &mut work).expect("a cut retains the earlier draft");
        assert_eq!(*work.key, KEY);
        assert_eq!(restored.target(), Some(&TARGET));
        assert!(!restored.can_abort(), "power loss after signing never permits abort");
        assert_eq!(journal::save_draft::<_, hub_wire::Sha256>(&mut file, &restored, &[7; 240], &[0x77; 32], work.sector), Saved::NotSaved);
        match restored.phase() {
            Phase::Signed(len) => {
                assert_eq!(len, expected.len());
                assert!(*work.package == expected, "signature write changed the prepared package");
                assert_eq!(journal::sign::<_, hub_wire::Sha256>(&mut file, &restored, OFFSET, &[7; 64], work.sector), Saved::NotSaved);
            }
            Phase::Prepared(len) => {
                assert_eq!(len, PACKAGE.len());
                assert_eq!(*work.package, PACKAGE, "a retry has the same body and wraps");
            }
            _ => panic!("signing cannot return to staging"),
        }
        if let Saved::Saved(wrote) = result {
            assert!(restored.holds(wrote));
            assert!(restored.can_publish());
            for slot in [0, 1] {
                let mut damaged = Memory::new([None; 2], FILE_BYTES);
                damaged.bytes.copy_from_slice(&file.bytes);
                damaged.bytes[slot * journal::SECTORS * SECTOR + 2 * SECTOR] ^= 1;
                let surviving = journal::read::<_, hub_wire::Sha256>(&mut damaged, &mut work).unwrap();
                assert_eq!(surviving.phase(), Phase::Signed(PACKAGE.len()));
                assert!(!surviving.can_publish());
                assert!(matches!(journal::mirror_package::<_, hub_wire::Sha256>(&mut damaged, &surviving, work.sector), Saved::Saved(_)));
                assert!(journal::read::<_, hub_wire::Sha256>(&mut damaged, &mut work).unwrap().can_publish());
                assert!(*work.package == expected, "signature write changed the prepared package");
            }
            return;
        }
    }
    panic!("one full write must succeed");
}

#[test]
fn interrupted_preparation_can_retry_before_the_first_fence() {
    let mut work = Work { sector: &mut [0; SECTOR], key: &mut [0; SEALED_KEY_BYTES], package: &mut [0; MAX_PACKAGE] };
    for left in 0..200 {
        let mut file = Memory::new([None; 2], FILE_BYTES);
        let empty = journal::read::<_, hub_wire::Sha256>(&mut file, &mut work).unwrap();
        file.left = Some(left);
        let result = journal::prepare::<_, hub_wire::Sha256>(&mut file, &empty, &TARGET, &KEY, work.sector);
        file.left = None;
        let restored = journal::read::<_, hub_wire::Sha256>(&mut file, &mut work)
            .expect("preparation can always resume");
        match restored.phase() {
            Phase::Empty => {
                assert!(matches!(journal::prepare::<_, hub_wire::Sha256>(&mut file, &restored, &TARGET, &KEY, work.sector),
                    Saved::Saved(_)));
            }
            Phase::Staging => assert_eq!(*work.key, KEY),
            Phase::Prepared(_) | Phase::Signed(_) => panic!("nothing was signed"),
        }
        if let Saved::Saved(wrote) = result {
            assert!(restored.holds(wrote));
            return;
        }
    }
    panic!("one full preparation must succeed");
}

#[test]
fn an_interrupted_draft_cannot_sign_before_it_is_mirrored() {
    let mut work = Work { sector: &mut [0; SECTOR], key: &mut [0; SEALED_KEY_BYTES], package: &mut [0; MAX_PACKAGE] };
    let mut base = Memory::new([None; 2], FILE_BYTES);
    let empty = journal::read::<_, hub_wire::Sha256>(&mut base, &mut work).unwrap();
    let _ = journal::prepare::<_, hub_wire::Sha256>(&mut base, &empty, &TARGET, &KEY, work.sector).held().unwrap();
    let staging = journal::read::<_, hub_wire::Sha256>(&mut base, &mut work).unwrap();

    let mut complete = Memory::new([None; 2], FILE_BYTES);
    complete.bytes.copy_from_slice(&base.bytes);
    let _ = journal::save_draft::<_, hub_wire::Sha256>(&mut complete, &staging, &PACKAGE, &[0x99; 32], work.sector).held().unwrap();
    let slots = ..FILE_BYTES - SECTOR;

    let mut saw_single_copy = false;
    for left in 0..200 {
        let mut file = Memory::new([None; 2], FILE_BYTES);
        file.bytes.copy_from_slice(&base.bytes);
        file.left = Some(left);
        let outcome = journal::save_draft::<_, hub_wire::Sha256>(&mut file, &staging, &PACKAGE, &[0x99; 32], work.sector);
        file.left = None;
        let restored = journal::read::<_, hub_wire::Sha256>(&mut file, &mut work).unwrap();
        if let Saved::Saved(wrote) = outcome {
            assert!(restored.holds(wrote) && restored.can_sign());
            assert!(saw_single_copy, "the sweep covers power loss between the copies");
            return;
        }
        match restored.phase() {
            Phase::Staging => assert!(restored.can_abort()),
            Phase::Prepared(_) => {
                assert!(!restored.can_abort());
                if file.bytes[slots.clone()] != complete.bytes[slots.clone()] {
                    assert!(!restored.can_sign(), "one durable draft copy cannot enable signing");
                    saw_single_copy = true;
                    let _ = journal::mirror_package::<_, hub_wire::Sha256>(&mut file, &restored, work.sector).held().unwrap();
                    assert!(journal::read::<_, hub_wire::Sha256>(&mut file, &mut work).unwrap().can_sign());
                }
                assert_eq!(*work.package, PACKAGE);
            }
            _ => panic!("a draft save cannot sign"),
        }
    }
    panic!("one full draft save must succeed");
}

#[allow(dead_code)] // Use the real slot scanner with the previous layout.
#[path = "../../core/src/hub_slots.rs"]
mod hub_slots;
use newt_core::{durable, wire};

struct CardBytes<'a>(&'a [u8]);
impl hub_slots::SlotFile for CardBytes<'_> {
    fn begin(&mut self, _: bool) -> hub_slots::Begin { unreachable!() }
    fn end(&mut self) { unreachable!() }
    fn read(&mut self, sector: usize, output: &mut hub_slots::Sector) -> bool {
        let start = sector * SECTOR;
        output.copy_from_slice(&self.0[start..start + SECTOR]);
        true
    }
    fn make(&mut self, _: &hub_slots::Sector) -> bool { unreachable!() }
    fn write(&mut self, _: usize, _: &hub_slots::Sector) -> bool { unreachable!() }
    fn commit(&mut self) -> bool { unreachable!() }
    fn durable(&self) -> bool { unreachable!() }
}
impl hub_slots::Digest for hub_wire::Sha256 {
    fn update(&mut self, bytes: &[u8]) { newt_core::hub_slots::Digest::update(self, bytes); }
    fn finish(&mut self) -> hub_slots::Hash { newt_core::hub_slots::Digest::finish(self) }
}

#[test]
fn cutover_progress_has_a_v2_header_that_v1_refuses() {
    let mut file = Memory::new([None; 2], FILE_BYTES);
    let mut work = Work { sector: &mut [0; SECTOR], key: &mut [0; SEALED_KEY_BYTES], package: &mut [0; MAX_PACKAGE] };
    let empty = journal::read::<_, hub_wire::Sha256>(&mut file, &mut work).unwrap();
    journal::prepare::<_, hub_wire::Sha256>(&mut file, &empty, &TARGET, &KEY, work.sector).held().unwrap();
    let staging = journal::read::<_, hub_wire::Sha256>(&mut file, &mut work).unwrap();
    journal::save_progress::<_, hub_wire::Sha256>(&mut file, &staging, &[1; 116], &[2; 32], work.sector)
        .held().unwrap();

    let v1 = hub_slots::Layout { latest: 1, magic: *b"NHC2", sectors: (FILE_BYTES / SECTOR - 1) / 2 };
    for slot in [0, 1] {
        let intact = hub_slots::scan::<_, hub_wire::Sha256>(
            &mut CardBytes(&file.bytes), v1, slot, work.sector, &mut |_, _| {},
        ).unwrap().unwrap();
        assert_eq!(intact.version, 2, "cutover slot must declare format 2");
        assert!(intact.newer, "v1 must refuse a v2 cutover slot");
    }
}

/// Explicitly prove NHC2 handles payloads >= 16,384 B (including 24,000 B = 0x5DC0,
/// which sets bit 14 that collided with v1's PROGRESS = 0x4000 bit!) cleanly across
/// Staging -> Prepared -> Signed and every sector write cut.
#[test]
fn nhc2_round_trips_24000_byte_payload_with_bit14_set_across_all_phases() {
    const BIG: usize = 24_000;
    const _: () = assert!(BIG & 0x4000 != 0 && BIG <= MAX_PACKAGE);
    const BIG_SIG_OFFSET: usize = 20_000;

    let mut payload = vec![0u8; BIG];
    for (i, b) in payload.iter_mut().enumerate() {
        *b = ((i * 37 + 13) & 0xff) as u8;
    }
    let mut signed_payload = payload.clone();
    signed_payload[BIG_SIG_OFFSET..BIG_SIG_OFFSET + SIGNATURE.len()].copy_from_slice(&SIGNATURE);

    let mut work = Work {
        sector: &mut [0; SECTOR],
        key: &mut [0; SEALED_KEY_BYTES],
        package: &mut [0; MAX_PACKAGE],
    };
    let mut base = Memory::new([None; 2], FILE_BYTES);
    let empty = journal::read::<_, hub_wire::Sha256>(&mut base, &mut work).unwrap();
    journal::prepare::<_, hub_wire::Sha256>(&mut base, &empty, &TARGET, &KEY, work.sector)
        .held()
        .unwrap();
    let mut staging = journal::read::<_, hub_wire::Sha256>(&mut base, &mut work).unwrap();

    // 1. Progress at 16,384 B (0x4000) and 24,000 B (0x5DC0) stays in Staging with exact length!
    for len in [16_384usize, BIG] {
        let tag = [0x2a; 32];
        journal::save_progress::<_, hub_wire::Sha256>(
            &mut base, &staging, &payload[..len], &tag, work.sector,
        )
        .held()
        .unwrap();
        let restored = journal::read::<_, hub_wire::Sha256>(&mut base, &mut work).unwrap();
        assert_eq!(restored.phase(), Phase::Staging, "len={len} must stay Staging");
        assert!(restored.can_abort() && !restored.can_sign());
        assert_eq!(restored.progress_len(), len);
        assert_eq!(&work.package[..len], &payload[..len]);
        assert_eq!(restored.tag(), &tag);
        staging = restored;
        if len == BIG {
            let restored = &staging;
            // 2. Save 24,000 B draft -> Phase::Prepared(24_000) across every write cut.
            let pre_draft = base.bytes.clone();
            let draft_tag = [0x5b; 32];
            let mut completed_draft = false;
            for left in 0..=(2 * journal::SECTORS + 2) {
                let mut cut = Memory { bytes: pre_draft.clone(), left: Some(left) };
                let saved = journal::save_draft::<_, hub_wire::Sha256>(
                    &mut cut, restored, &payload, &draft_tag, work.sector,
                );
                cut.left = None;
                let after = journal::read::<_, hub_wire::Sha256>(&mut cut, &mut work).unwrap();
                match after.phase() {
                    Phase::Staging => {
                        assert_eq!(after.progress_len(), BIG);
                        assert_eq!(&work.package[..BIG], &payload[..]);
                    }
                    Phase::Prepared(n) => {
                        assert_eq!(n, BIG);
                        assert_eq!(&work.package[..BIG], &payload[..]);
                        assert_eq!(after.tag(), &draft_tag);
                        if matches!(saved, Saved::Saved(_)) {
                            assert!(after.can_sign());
                            base = cut;
                            completed_draft = true;
                            break;
                        }
                    }
                    other => panic!("unexpected phase during draft cut {left}: {other:?}"),
                }
            }
            assert!(completed_draft, "24,000 B draft must complete");

            // 3. Sign at offset 20,000 -> Phase::Signed(24_000) across every write cut.
            let draft = journal::read::<_, hub_wire::Sha256>(&mut base, &mut work).unwrap();
            let pre_sign = base.bytes.clone();
            let mut completed_sign = false;
            for left in 0..=(2 * journal::SECTORS + 2) {
                let mut cut = Memory { bytes: pre_sign.clone(), left: Some(left) };
                let saved = journal::sign::<_, hub_wire::Sha256>(
                    &mut cut, &draft, BIG_SIG_OFFSET, &SIGNATURE, work.sector,
                );
                cut.left = None;
                let after = journal::read::<_, hub_wire::Sha256>(&mut cut, &mut work).unwrap();
                match after.phase() {
                    Phase::Prepared(n) => {
                        assert_eq!(n, BIG);
                        assert_eq!(&work.package[..BIG], &payload[..]);
                    }
                    Phase::Signed(n) => {
                        assert_eq!(n, BIG);
                        assert_eq!(&work.package[..BIG], &signed_payload[..]);
                        if matches!(saved, Saved::Saved(_)) {
                            assert!(after.can_publish());
                            completed_sign = true;
                            break;
                        }
                    }
                    other => panic!("unexpected phase during sign cut {left}: {other:?}"),
                }
            }
            assert!(completed_sign, "24,000 B sign must complete");
        }
    }
}

/// Build an authentic 10,752 B `NHC1` slot (v1 geometry: 10 sectors = 5,120 B/slot,
/// u16 bit-packed length at offset 28: PREPARED=0x8000, PROGRESS=0x4000).
fn make_nhc1_slot(version: u32, sequence: u32, length_word: u16, payload: &[u8], tag: &[u8; 32]) -> Vec<u8> {
    let slot_bytes = V1_SECTORS * SECTOR;
    let mut slot = vec![0u8; slot_bytes];
    slot[12..28].copy_from_slice(&TARGET);
    slot[28..30].copy_from_slice(&length_word.to_le_bytes());
    slot[30..30 + SEALED_KEY_BYTES].copy_from_slice(&KEY);
    let pkg_off = 30 + SEALED_KEY_BYTES;
    slot[pkg_off..pkg_off + payload.len()].copy_from_slice(payload);
    let tag_off = pkg_off + V1_MAX_PACKAGE;
    slot[tag_off..tag_off + 32].copy_from_slice(tag);
    support::seal(&mut slot, b"NHC1", version, sequence);
    slot
}

/// Recover an in-flight v1 10,752 B `NHC1` cutover journal across Staging,
/// Prepared, Signed (both legacy v2 and Merkle v3), and prove atomic power-cut-safe
/// migration to 57,856 B `NHC2`.
#[test]
fn nhc1_in_flight_recovers_and_migrates_atomically_to_nhc2_through_cuts() {
    const NHC_PATH: &str = "/sd/Newt/State/newt-hub.nhc";
    let tag = [0x6c; 32];
    let v1_draft: Vec<u8> = (0..1_200).map(|i| (i * 19 + 7) as u8).collect();
    let v1_progress: Vec<u8> = (0..300).map(|i| (i * 11 + 3) as u8).collect();
    let v1_frontier: Vec<u8> = (0..journal::STATE_BYTES).map(|i| (i * 13 + 5) as u8).collect();
    let mut work = Work {
        sector: &mut [0; SECTOR],
        key: &mut [0; SEALED_KEY_BYTES],
        package: &mut [0; MAX_PACKAGE],
    };

    // 1. Read every in-flight NHC1 phase transparently without modifying disk.
    let cases = [
        ("v2 staging empty", 2u32, 0u16, &[][..], [0u8; 32], Phase::Staging, false, true, false, false),
        ("v2 staging progress", 2, 0x4000 | (v1_progress.len() as u16), &v1_progress, tag, Phase::Staging, false, true, false, false),
        ("v3 frontier progress", 3, 0x4000 | (v1_frontier.len() as u16), &v1_frontier, tag, Phase::Staging, true, true, false, false),
        ("v2 prepared draft", 2, 0x8000 | (v1_draft.len() as u16), &v1_draft, tag, Phase::Prepared(v1_draft.len()), false, false, true, false),
        ("v3 prepared draft", 3, 0x8000 | (v1_draft.len() as u16), &v1_draft, tag, Phase::Prepared(v1_draft.len()), true, false, true, false),
        ("v3 signed package", 3, v1_draft.len() as u16, &v1_draft, tag, Phase::Signed(v1_draft.len()), true, false, false, true),
    ];
    for (name, ver, word, payload, t, phase, is_frontier, can_abort, can_sign, can_publish) in cases {
        let s0 = make_nhc1_slot(ver, 3, word, payload, &t);
        let s1 = make_nhc1_slot(ver, 4, word, payload, &t);
        let bytes = support::file_of([Some(&s0), Some(&s1)], V1_FILE_BYTES);
        assert_eq!(bytes.len(), 10_752);
        let mut card = support::card_with(NHC_PATH, bytes.clone());
        let mut file = hub_records::RecordFile::cutover(&mut card.fat, &mut card.facts, support::STATE).unwrap();
        let stored = journal::read::<_, hub_wire::Sha256>(&mut file, &mut work).expect(name);
        drop(file);
        assert_eq!(card.writes, 0, "{name}: reading NHC1 must not write");
        assert_eq!(card.model.files[NHC_PATH].durable, bytes);
        assert_eq!(stored.phase(), phase, "{name}");
        assert_eq!(stored.is_frontier(), is_frontier, "{name}");
        assert_eq!(stored.can_abort(), can_abort, "{name}");
        assert_eq!(stored.can_sign(), can_sign, "{name}");
        assert_eq!(stored.can_publish(), can_publish, "{name}");
        assert_eq!(stored.target(), Some(&TARGET), "{name}");
        assert_eq!(*work.key, KEY, "{name}");
        assert_eq!(stored.tag(), &t, "{name}");
        assert_eq!(&work.package[..payload.len()], payload, "{name}");
    }

    // 2. Exhaustive power-cut sweep while signing an in-flight mirrored v3 Prepared NHC1
    //    journal (migrating 10,752 B NHC1 -> 57,856 B NHC2 atomically!).
    let s0 = make_nhc1_slot(3, 5, 0x8000 | (v1_draft.len() as u16), &v1_draft, &tag);
    let s1 = make_nhc1_slot(3, 6, 0x8000 | (v1_draft.len() as u16), &v1_draft, &tag);
    let v1_bytes = support::file_of([Some(&s0), Some(&s1)], V1_FILE_BYTES);
    let mut expected_signed = v1_draft.clone();
    expected_signed[OFFSET..OFFSET + SIGNATURE.len()].copy_from_slice(&SIGNATURE);

    let mut saw_prepared = false;
    let mut saw_signed = false;
    let mut completed = false;
    for cut in 1..2000 {
        let mut card = support::card_with(NHC_PATH, v1_bytes.clone());
        let outcome = {
            let mut file = hub_records::RecordFile::cutover(&mut card.fat, &mut card.facts, support::STATE).unwrap();
            let draft = journal::read::<_, hub_wire::Sha256>(&mut file, &mut work).unwrap();
            assert!(draft.can_sign());
            drop(file);
            card.cut_in(cut);
            let mut file = hub_records::RecordFile::cutover(&mut card.fat, &mut card.facts, support::STATE).unwrap();
            journal::sign::<_, hub_wire::Sha256>(&mut file, &draft, OFFSET, &SIGNATURE, work.sector)
        };
        let clean = !card.off;
        card.model.cut_after = None;
        card.boot();
        let mut file = hub_records::RecordFile::cutover(&mut card.fat, &mut card.facts, support::STATE).unwrap();
        let after = journal::read::<_, hub_wire::Sha256>(&mut file, &mut work)
            .expect("NHC1 -> NHC2 migration cut must always recover");
        drop(file);
        assert_eq!(*work.key, KEY);
        assert_eq!(after.target(), Some(&TARGET));
        assert!(after.is_frontier());
        match after.phase() {
            Phase::Prepared(len) => {
                saw_prepared = true;
                assert_eq!(len, v1_draft.len());
                assert_eq!(&work.package[..len], &v1_draft[..]);
                assert!(!matches!(outcome, Saved::Saved(_)));
            }
            Phase::Signed(len) => {
                saw_signed = true;
                assert_eq!(len, expected_signed.len());
                assert_eq!(&work.package[..len], &expected_signed[..]);
                if clean {
                    assert!(matches!(outcome, Saved::Saved(_)));
                    assert!(after.can_publish());
                    let disk = support::bytes_at(&card, NHC_PATH);
                    assert_eq!(disk.len(), FILE_BYTES);
                    for slot in disk[..2 * journal::SLOT_BYTES].chunks_exact(journal::SLOT_BYTES) {
                        assert_eq!(&slot[..4], b"NHC2");
                    }
                    completed = true;
                    break;
                }
            }
            other => panic!("NHC1 -> NHC2 migration cut {cut} left invalid phase: {other:?}"),
        }
    }
    assert!(saw_prepared && saw_signed && completed, "NHC1 -> NHC2 cut sweep must complete");
}

/// Regression for torn-empty NHC1 migration + in-flight v3 Merkle Frontier
/// migration + post-partial-extension recovery.
#[test]
fn nhc1_torn_empty_and_v3_frontier_migrate_to_nhc2_through_cuts() {
    use newt_core::hub_cutover::{Frontier, Inventory, ProgressMac, STATE_BYTES, leaf_hash};
    use newt_native_storage::hub_one_book::removal::FrontierMac;
    const NHC_PATH: &str = "/sd/Newt/State/newt-hub.nhc";
    let mut work = Work {
        sector: &mut [0; SECTOR],
        key: &mut [0; SEALED_KEY_BYTES],
        package: &mut [0; MAX_PACKAGE],
    };

    // 1. Torn-empty NHC1 (interrupted v1 prepare before first fence: magic "NHC1" at 0..4,
    //    all zeros at 12..512, invalid SHA-256). Migrating through prepare() must NEVER brick
    //    at any power-cut point (including after extend() reaches 113 sectors and before NHC2 slot 1 finishes!).
    let mut torn_v1 = vec![0u8; V1_FILE_BYTES];
    torn_v1[..4].copy_from_slice(b"NHC1");
    torn_v1[4..8].copy_from_slice(&2u32.to_le_bytes());
    torn_v1[8..12].copy_from_slice(&1u32.to_le_bytes());
    let mut completed = false;
    for cut in 1..2000 {
        let mut card = support::card_with(NHC_PATH, torn_v1.clone());
        let outcome = {
            let mut file = hub_records::RecordFile::cutover(&mut card.fat, &mut card.facts, support::STATE).unwrap();
            let empty = journal::read::<_, hub_wire::Sha256>(&mut file, &mut work)
                .expect("torn-empty NHC1 must read as Empty");
            assert_eq!(empty.phase(), Phase::Empty);
            drop(file);
            card.cut_in(cut);
            let mut file = hub_records::RecordFile::cutover(&mut card.fat, &mut card.facts, support::STATE).unwrap();
            journal::prepare::<_, hub_wire::Sha256>(&mut file, &empty, &TARGET, &KEY, work.sector)
        };
        let clean = !card.off;
        card.model.cut_after = None;
        card.boot();
        let mut file = hub_records::RecordFile::cutover(&mut card.fat, &mut card.facts, support::STATE).unwrap();
        let after = journal::read::<_, hub_wire::Sha256>(&mut file, &mut work)
            .unwrap_or_else(|| panic!("torn-empty NHC1 migration bricked at cut {cut}"));
        match after.phase() {
            Phase::Empty => {
                // Retry prepare() to completion from the cut state!
                assert!(matches!(
                    journal::prepare::<_, hub_wire::Sha256>(&mut file, &after, &TARGET, &KEY, work.sector),
                    Saved::Saved(_),
                ), "retry after cut {cut} must succeed");
            }
            Phase::Staging => {
                assert_eq!(*work.key, KEY);
                assert_eq!(after.target(), Some(&TARGET));
                if clean {
                    assert!(matches!(outcome, Saved::Saved(_)));
                    completed = true;
                    break;
                }
            }
            other => panic!("unexpected phase at cut {cut}: {other:?}"),
        }
    }
    assert!(completed, "torn-empty NHC1 prepare migration must complete");

    // 2. Negative check: a torn NON-EMPTY NHC2 slot 1 (non-zero target) alongside torn-empty NHC1
    //    must still fail closed (never treated as Empty!).
    let mut dangerous = torn_v1.clone();
    dangerous.resize(FILE_BYTES, 0);
    dangerous[journal::SLOT_BYTES..journal::SLOT_BYTES + 4].copy_from_slice(b"NHC2");
    dangerous[journal::SLOT_BYTES + 12..journal::SLOT_BYTES + 28].copy_from_slice(&TARGET);
    let mut card = support::card_with(NHC_PATH, dangerous);
    let mut file = hub_records::RecordFile::cutover(&mut card.fat, &mut card.facts, support::STATE).unwrap();
    assert!(journal::read::<_, hub_wire::Sha256>(&mut file, &mut work).is_none(),
        "torn non-empty NHC2 slot 1 must never read as Empty");
    drop(file);

    // 2b. Symmetric check: a torn NON-EMPTY NHC1 slot 1 (sector 10) alongside zero
    //     slot 0 and zero NHC2 slot 1 on a FILE_BYTES file must also fail closed.
    let v1_slot = (V1_FILE_BYTES - SECTOR) / 2;
    let mut dangerous_v1 = vec![0u8; FILE_BYTES];
    dangerous_v1[v1_slot..v1_slot + 4].copy_from_slice(b"NHC1");
    dangerous_v1[v1_slot + 12..v1_slot + 28].copy_from_slice(&TARGET);
    let mut card = support::card_with(NHC_PATH, dangerous_v1);
    let mut file = hub_records::RecordFile::cutover(&mut card.fat, &mut card.facts, support::STATE).unwrap();
    assert!(journal::read::<_, hub_wire::Sha256>(&mut file, &mut work).is_none(),
        "torn non-empty NHC1 slot 1 must never read as Empty");
    drop(file);

    // 3. In-flight NHC1 v3 Merkle Frontier migration via Frontier::save & Frontier::freeze,
    //    starting from a partial extension missing only the barrier sector (`2 * SLOT_BYTES`).
    let epoch_key = [0x31u8; 32];
    let mac = FrontierMac(&epoch_key);
    let inv = Inventory { fence: [3; 32], root: [4; 32], count: 2 };
    let mut frontier_bytes = [0u8; STATE_BYTES];
    {
        let mut scratch = Memory::new([None; 2], FILE_BYTES);
        let empty = journal::read::<_, hub_wire::Sha256>(&mut scratch, &mut work).unwrap();
        journal::prepare::<_, hub_wire::Sha256>(&mut scratch, &empty, &TARGET, &KEY, work.sector).held().unwrap();
        let mut staging = journal::read::<_, hub_wire::Sha256>(&mut scratch, &mut work).unwrap();
        let mut f = Frontier::start(&mut staging, &mut frontier_bytes, &inv, &mac).unwrap();
        f.push::<hub_wire::Sha256>(&[0; 16], leaf_hash::<hub_wire::Sha256>(&0u32.to_be_bytes())).unwrap();
    }
    let f_tag = mac.tag(&inv.fence, &frontier_bytes);
    let s0 = make_nhc1_slot(3, 2, 0x4000 | (STATE_BYTES as u16), &frontier_bytes, &f_tag);
    let mut partial_v1 = support::file_of([Some(&s0), None], V1_FILE_BYTES);
    partial_v1.resize(2 * journal::SLOT_BYTES, 0); // missing barrier sector
    let mut card = support::card_with(NHC_PATH, partial_v1);
    let mut file = hub_records::RecordFile::cutover(&mut card.fat, &mut card.facts, support::STATE).unwrap();
    let mut kept = journal::read::<_, hub_wire::Sha256>(&mut file, &mut work).unwrap();
    assert!(kept.is_frontier() && kept.phase() == Phase::Staging);
    let mut state_buf = *work.package.first_chunk_mut::<STATE_BYTES>().unwrap();
    let mut frontier = Frontier::resume(&mut kept, &mut state_buf, &inv, &mac).expect("resume NHC1 v3 frontier");
    assert_eq!(frontier.staged_count(), 1);
    frontier.push::<hub_wire::Sha256>(&[1; 16], leaf_hash::<hub_wire::Sha256>(&1u32.to_be_bytes())).unwrap();
    frontier.save::<_, hub_wire::Sha256>(&mut file, work.sector).held().expect("NHC1 Frontier::save -> NHC2");
    frontier.freeze::<_, hub_wire::Sha256>(&mut file, &PACKAGE[..24_000], &[0x88; 32], work.sector)
        .held().expect("Frontier::freeze 24,000 B in NHC2");
    drop(file);
    card.boot();
    let mut file = hub_records::RecordFile::cutover(&mut card.fat, &mut card.facts, support::STATE).unwrap();
    let frozen = journal::read::<_, hub_wire::Sha256>(&mut file, &mut work).unwrap();
    assert_eq!(frozen.phase(), Phase::Prepared(24_000));
    assert!(frozen.is_frontier() && frozen.can_sign());
    drop(file);

    // 4. Card-swap protection for Format::V2 empty prepare(): reading a missing file
    //    and swapping in a FILE_BYTES-sized card holding an intact Signed NHC1 record
    //    must return Saved::Changed with zero writes!
    let mut missing = support::card_with("/sd/Newt/State/other.tmp", vec![]);
    let mut mf = hub_records::RecordFile::cutover(&mut missing.fat, &mut missing.facts, support::STATE).unwrap();
    let empty_v2 = journal::read::<_, hub_wire::Sha256>(&mut mf, &mut work).unwrap();
    assert_eq!(empty_v2.phase(), Phase::Empty);
    drop(mf);
    let signed_v1 = make_nhc1_slot(3, 9, 128, &[0x99; 128], &[0xaa; 32]);
    let mut swapped_bytes = vec![0u8; FILE_BYTES];
    swapped_bytes[..V1_FILE_BYTES].copy_from_slice(&support::file_of([Some(&signed_v1), None], V1_FILE_BYTES));
    let mut swapped = support::card_with(NHC_PATH, swapped_bytes.clone());
    let mut sf = hub_records::RecordFile::cutover(&mut swapped.fat, &mut swapped.facts, support::STATE).unwrap();
    assert_eq!(
        journal::prepare::<_, hub_wire::Sha256>(&mut sf, &empty_v2, &TARGET, &KEY, work.sector),
        Saved::Changed,
    );
    drop(sf);
    assert_eq!(swapped.writes, 0, "swapped-in Signed NHC1 must not be overwritten");
    assert_eq!(swapped.model.files[NHC_PATH].durable, swapped_bytes);
}

#[path = "hub_cutover/frontier.rs"]
mod frontier;
#[path = "hub_cutover/streams.rs"]
mod streams;
