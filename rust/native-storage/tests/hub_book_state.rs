// SPDX-License-Identifier: MIT
//! The Hub's per-book record: the layout byte for byte, every rule that makes
//! one corrupt, which file a reader may use or write, and power cuts.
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

use boot::Card;
use hub_records::RecordFile;
use hub_wire::HubWire;
use model::{Effect, Fault, Op};
use newt_core::hub_book_state::{
    Base, BookState, Envelope, FILE_BYTES, Keep, Locator, Mark, Offer, Owner, PREFIX, Parts,
    Passage, Pending, Read, RemoteVersion, Upload, read, save,
};
use newt_core::hub_slots::{SECTOR, Saved, SlotFile};
use newt_core::progress::{self, Progress};
use std::num::NonZeroU32;
use support::{
    Memory, STATE, WIRE, bytes_at, card_with, envelope, envelope_after, faults, file_of, locator, reseal,
    seal, wire_form,
};

// card.rs names its index folder under ROOT; the records never go there.
const ROOT: &str = "/sd/Cache";
const SLOT: usize = 4096;
const OWNER: Owner = Owner { collection: [0xc1; 32], digest: [0xd1; 32] };
const PATH: &str = "/sd/Newt/State/nhd1d1d1d1d1d1d.nhb";

fn progress(character: u32) -> Progress {
    Progress {
        sequence: 70 + character,
        book: u64::from_le_bytes([0xd1; 8]),
        locator: progress::Locator { spine: 3, character },
        active_milliseconds: 1_000,
        forward_pages: 0,
        qualified_sessions: 2,
        ..Progress::default()
    }
}

fn version(revision: u32) -> RemoteVersion {
    RemoteVersion {
        revision: NonZeroU32::new(revision).unwrap(),
        digest: [revision as u8; 32],
        roster_version: 0x0102_0304_0506_0708,
        epoch: 9,
        head: [0xee; 32],
    }
}

/// The wire bytes a state borrows, each of the largest size.
struct Bytes {
    offer: Vec<u8>,
    passage: Vec<u8>,
    upload: Vec<u8>,
    envelope: Vec<u8>,
}
impl Bytes {
    fn new() -> Self {
        Self {
            offer: locator(u64::MAX - 1, 384, 82),
            passage: locator(2, 5, 0),
            upload: locator(3, 384, 80),
            envelope: envelope(&OWNER.collection, 7),
        }
    }
    fn locator<'a>(&'a self, bytes: &'a [u8]) -> Locator<'a> {
        Locator::new(&WIRE, bytes).unwrap()
    }
    fn offer(&self) -> Offer<'_> {
        Offer { version: version(6), locator: self.locator(&self.offer), gap: false }
    }
    fn upload(&self) -> Upload<'_> {
        Upload {
            record: progress(30),
            writer: [0xab; 16],
            locator: self.locator(&self.upload),
            envelope: Envelope::new(&WIRE, &self.envelope).unwrap(),
        }
    }
    fn passage(&self) -> Passage<'_> {
        Passage { record: progress(20), locator: self.locator(&self.passage) }
    }
    /// Every section: a rival offer with a gap.
    fn rival(&self) -> Parts<'_> {
        Parts {
            observed: Some(version(5)),
            mark: Some(Mark { record: progress(10), owed: true }),
            passage: Some(self.passage()),
            pending: Pending::Rival {
                offer: Offer { gap: true, ..self.offer() },
                upload: self.upload(),
            },
        }
    }
    /// Each valid combination of sections.
    fn all(&self) -> Vec<BookState<'_>> {
        let mut states = Vec::new();
        for pending in [
            Pending::None,
            Pending::Offer(self.offer()),
            Pending::Offer(Offer { gap: true, ..self.offer() }),
            Pending::Upload(self.upload()),
            Pending::Rival { offer: self.offer(), upload: self.upload() },
            self.rival().pending,
        ] {
            for observed in [None, Some(version(6)), Some(version(9))] {
                for mark in [None, Some(false), Some(true)] {
                    for passage in [None, Some(self.passage())] {
                        let mark = mark.map(|owed| Mark { record: progress(10), owed });
                        let parts = Parts { observed, mark, passage, pending };
                        let state = BookState::new(OWNER, parts);
                        // Only an offer alone needs an observation.
                        assert_eq!(
                            state.is_none(),
                            observed.is_none() && matches!(pending, Pending::Offer(_)),
                            "observed {observed:?}"
                        );
                        states.extend(state);
                    }
                }
            }
        }
        states
    }
}

/// Read with fresh buffers and keep what the test compares.
fn with<R>(
    file: &mut (impl SlotFile + ?Sized),
    owner: &Owner,
    then: impl FnOnce(Read<'_>) -> R,
) -> R {
    let (mut prefix, mut sector) = ([0xff; PREFIX], [0xff; SECTOR]);
    then(read(file, &WIRE, owner, &mut prefix, &mut sector))
}

fn put(file: &mut (impl SlotFile + ?Sized), base: Base, state: &BookState<'_>) -> Saved<Base> {
    save::<_, HubWire>(file, base, state, &mut [0xff; SECTOR])
}

fn base(read: Read<'_>) -> Base {
    match read {
        Read::Empty(base) | Read::OtherCollection(base) | Read::Ours(_, base) => base,
        other => panic!("no base: {other:?}"),
    }
}

fn open(card: &mut Card) -> RecordFile<'_, card::Card> {
    RecordFile::book(&mut card.fat, &mut card.facts, STATE, &OWNER.digest).unwrap()
}

/// What stands on the card, without its base.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Now {
    Empty,
    OtherCollection,
    /// The record whose mark is at this character, 0 without one.
    Ours(u32),
    Keep(Keep),
    Failed,
}
fn look(read: Read<'_>) -> Now {
    match read {
        Read::Empty(_) => Now::Empty,
        Read::OtherCollection(_) => Now::OtherCollection,
        Read::Ours(state, _) => Now::Ours(state.parts().mark.map_or(0, |mark| mark.record.locator.character)),
        Read::Keep(keep) => Now::Keep(keep),
        Read::Failed => Now::Failed,
    }
}
fn now(card: &mut Card) -> Now {
    with(&mut open(card), &OWNER, look)
}

/// A state a test tells apart by its mark.
fn marked(owner: Owner, character: u32) -> BookState<'static> {
    let mark = Some(Mark { record: progress(character), owed: true });
    BookState::new(owner, Parts { mark, ..Parts::EMPTY }).unwrap()
}

/// The bytes of one saved slot, resealed as slot `sequence`.
fn slot_of(state: &BookState<'_>, sequence: u32) -> Vec<u8> {
    let mut file = Memory::new([None; 2], FILE_BYTES);
    let base = with(&mut file, state.owner(), base);
    assert!(matches!(put(&mut file, base, state), Saved::Saved(_)));
    let mut slot = file.bytes[..SLOT].to_vec();
    seal(&mut slot, b"NHB1", 1, sequence);
    slot
}

#[test]
fn cutover_inventory_uses_durable_observations_and_refuses_unknown_books() {
    use newt_core::hub_desk::BookRoom;
    use newt_hub_protocol::record::book_id;
    let at = version(5);
    let record = BookState::new(OWNER, Parts { observed: Some(at), ..Parts::EMPTY }).unwrap();
    let first = slot_of(&record, 1);
    let id_key = [18; 32];
    let mut room = BookRoom { prefix: &mut [0; PREFIX], sector: &mut [0; SECTOR] };
    let mut card = card_with(PATH, file_of([Some(&first), None], FILE_BYTES));
    let mut sources = Vec::new();
    hub_cutover::observations(
        &mut card.fat, &mut card.facts, STATE, &OWNER.collection, &id_key, &mut room, &mut [0; hub_cutover::OBSERVATION_WORK], |source| {
            sources.push(source);
            Ok(())
        },
    ).unwrap();
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].book, book_id(&id_key, &OWNER.collection, &OWNER.digest));
    assert_eq!(sources[0].revision, at.revision.get());
    assert_eq!(sources[0].digest, at.digest);

    let bytes = Bytes::new();
    let offer = bytes.offer();
    let rival = BookState::new(OWNER, Parts {
        pending: Pending::Rival { offer, upload: bytes.upload() }, ..Parts::EMPTY
    }).unwrap();
    let mut card = card_with(PATH, file_of([Some(&slot_of(&rival, 2)), None], FILE_BYTES));
    sources.clear();
    hub_cutover::observations(
        &mut card.fat, &mut card.facts, STATE, &OWNER.collection, &id_key, &mut room, &mut [0; hub_cutover::OBSERVATION_WORK], |source| {
            sources.push(source);
            Ok(())
        },
    ).unwrap();
    assert_eq!(sources.len(), 1, "the authenticated rival is durable evidence");
    assert_eq!(sources[0].revision, offer.version.revision.get());
    assert_eq!(sources[0].digest, offer.version.digest);

    let newer = newer(2);
    let mut card = card_with(PATH, file_of([Some(&first), Some(&newer)], FILE_BYTES));
    assert!(hub_cutover::observations(
        &mut card.fat, &mut card.facts, STATE, &OWNER.collection, &id_key, &mut room, &mut [0; hub_cutover::OBSERVATION_WORK], |_| Ok(()),
    ).is_err(), "an unknown slot may hold a newer observation");
}

fn ours(sequence: u32, character: u32) -> Vec<u8> {
    slot_of(&marked(OWNER, character), sequence)
}
fn others(sequence: u32, character: u32) -> Vec<u8> {
    slot_of(&marked(Owner { collection: [0xc2; 32], ..OWNER }, character), sequence)
}
fn other_book(sequence: u32) -> Vec<u8> {
    let owner = Owner { digest: [0xd2; 32], ..OWNER };
    slot_of(&BookState::new(owner, Parts::EMPTY).unwrap(), sequence)
}
fn newer(sequence: u32) -> Vec<u8> {
    let mut slot = vec![0xa5; SLOT];
    seal(&mut slot, b"NHB1", 2, sequence);
    slot
}
fn torn(mut slot: Vec<u8>) -> Vec<u8> {
    slot[100] ^= 1;
    slot
}
/// Intact, and against a rule: owed without a mark.
fn invalid(sequence: u32) -> Vec<u8> {
    let mut slot = slot_of(&BookState::new(OWNER, Parts::EMPTY).unwrap(), sequence);
    slot[82] = 1;
    reseal(&mut slot);
    slot
}

#[test]
fn a_record_has_the_frozen_layout() {
    let bytes = Bytes::new();
    let state = BookState::new(OWNER, bytes.rival()).unwrap();
    let mut want = vec![0; SLOT];
    let version_at = |want: &mut Vec<u8>, at: usize, revision: u8| {
        want[at] = revision;
        want[at + 4..at + 36].fill(revision);
        want[at + 36..at + 44].copy_from_slice(&[8, 7, 6, 5, 4, 3, 2, 1]);
        want[at + 44] = 9;
        want[at + 52..at + 84].fill(0xee);
    };
    let sized_at = |want: &mut Vec<u8>, at: usize, bytes: &[u8]| {
        want[at..at + 2].copy_from_slice(&(bytes.len() as u16).to_le_bytes());
        want[at + 2..at + 2 + bytes.len()].copy_from_slice(bytes);
    };
    want[16..48].fill(0xc1);
    want[48..80].fill(0xd1);
    want[80..88].copy_from_slice(&[1; 8]);
    version_at(&mut want, 96, 5);
    want[180..232].copy_from_slice(&progress(10).encode().unwrap());
    version_at(&mut want, 232, 6);
    sized_at(&mut want, 316, &bytes.offer);
    want[828..880].copy_from_slice(&progress(20).encode().unwrap());
    sized_at(&mut want, 880, &bytes.passage);
    want[1392..1444].copy_from_slice(&progress(30).encode().unwrap());
    want[1444..1460].fill(0xab);
    sized_at(&mut want, 1460, &bytes.upload);
    sized_at(&mut want, 1972, &bytes.envelope);
    seal(&mut want, b"NHB1", 1, 41);
    assert!(slot_of(&state, 41) == want);
    assert_eq!(FILE_BYTES, 8704);
}

#[test]
fn every_valid_state_survives_a_round_trip() {
    let bytes = Bytes::new();
    for state in bytes.all() {
        let slot = slot_of(&state, 1);
        let mut file = Memory::new([Some(&slot), None], FILE_BYTES);
        with(&mut file, &OWNER, |read| match read {
            Read::Ours(read, _) => assert_eq!(read, state),
            other => panic!("{other:?}"),
        });
    }
}

#[test]
fn a_state_against_the_rules_cannot_be_built() {
    let bytes = Bytes::new();
    let wrong = |what, parts| assert!(BookState::new(OWNER, parts).is_none(), "{what}");
    let full = bytes.rival();
    let other = Progress { book: 1, ..progress(1) };
    wrong("another book's mark", Parts { mark: Some(Mark { record: other, owed: false }), ..full });
    wrong("another book's passage", Parts { passage: Some(Passage { record: other, ..bytes.passage() }), ..full });
    wrong("another book's upload", Parts { pending: Pending::Upload(Upload { record: other, ..bytes.upload() }), ..full });
    let timed = Progress { session_milliseconds: 1, ..progress(1) };
    wrong("a record with session time", Parts { mark: Some(Mark { record: timed, owed: false }), ..full });
    let bound = Progress { counting_model: 2, ..progress(1) };
    wrong("a record with counting model", Parts { mark: Some(Mark { record: bound, owed: false }), ..full });
    let offer = Pending::Offer(bytes.offer());
    wrong("an offer nothing observed", Parts { pending: offer, observed: None, ..full });
    wrong("an offer past the observed record", Parts { pending: offer, observed: Some(version(5)), ..full });
    let foreign = envelope(&[0xc2; 32], 7);
    let envelope = Envelope::new(&WIRE, &foreign).unwrap();
    wrong("another collection's envelope", Parts { pending: Pending::Upload(Upload { envelope, ..bytes.upload() }), ..full });
    assert_eq!(BookState::new(Owner { collection: [0; 32], ..OWNER }, Parts::EMPTY), None, "no collection");
    assert_eq!(BookState::new(Owner { digest: [0; 32], ..OWNER }, Parts::EMPTY), None, "no digest");
    // A book whose digest has no progress identity keeps no places.
    let unnamed = Owner { digest: [[0; 8], [1; 8], [1; 8], [1; 8]].concat().try_into().unwrap(), ..OWNER };
    let record = Progress { book: 0, ..progress(1) };
    let mark = Some(Mark { record, owed: false });
    assert_eq!(BookState::new(unnamed, Parts { mark, ..Parts::EMPTY }), None, "a place of no book");

    assert_eq!(Locator::new(&WIRE, &[bytes.offer.clone(), vec![0]].concat()), None);
    assert_eq!(Locator::new(&WIRE, b""), None);
    let migration = wire_form("Envelope", 1);
    assert_eq!(Envelope::new(&WIRE, &migration), None, "a migration binding");
    for (revision, first) in [(1, true), (2, false)] {
        let right = envelope_after(&OWNER.collection, revision, first);
        assert!(Envelope::new(&WIRE, &right).is_some());
        let wrong = envelope_after(&OWNER.collection, revision, !first);
        assert_eq!(Envelope::new(&WIRE, &wrong), None, "revision {revision} after another rule");
    }
    assert!(Envelope::new(&WIRE, &wire_form("Envelope", 0)).is_some());
}

/// Every rule, broken one at a time in an intact slot.
#[test]
fn a_slot_against_the_rules_is_corrupt() {
    let bytes = Bytes::new();
    let full = slot_of(&BookState::new(OWNER, bytes.rival()).unwrap(), 1);
    let offer = Parts {
        observed: Some(version(6)),
        pending: Pending::Offer(bytes.offer()),
        ..Parts::EMPTY
    };
    let offer = slot_of(&BookState::new(OWNER, offer).unwrap(), 1);
    let empty = slot_of(&BookState::new(OWNER, Parts::EMPTY).unwrap(), 1);
    let corrupt = |rule: &str, slot: &[u8], edit: &dyn Fn(&mut [u8])| {
        let mut slot = slot.to_vec();
        edit(&mut slot);
        reseal(&mut slot);
        let mut file = Memory::new([None, Some(&slot)], FILE_BYTES);
        assert_eq!(with(&mut file, &OWNER, look), Now::Empty, "{rule}");
    };
    for flag in 80..88 {
        corrupt("a flag above 1", &full, &|slot| slot[flag] = 2);
        // Owed and gap may each be off beside their section.
        if ![82, 87].contains(&flag) {
            corrupt("a section without its flag", &full, &|slot| slot[flag] = 0);
        }
        corrupt("a flag without its section", &empty, &|slot| slot[flag] = 1);
    }
    corrupt("gap without an offer", &empty, &|slot| slot[87] = 1);
    corrupt("an offer past the observation", &offer, &|slot| slot[232] = 7);
    for revision in [96, 232] {
        corrupt("revision 0", &full, &|slot| slot[revision] = 0);
    }
    for record in [180, 828, 1392] {
        corrupt("a damaged record", &full, &|slot| slot[record + 24] ^= 1);
        corrupt("another book's record", &full, &|slot| {
            let other = Progress { book: 1, ..progress(10) };
            slot[record..record + 52].copy_from_slice(&other.encode().unwrap());
        });
    }
    for (length, room) in [(316, 510), (880, 510), (1460, 510), (1972, 694)] {
        corrupt("a length past its field", &full, &|slot| {
            slot[length..length + 2].copy_from_slice(&(room as u16 + 1).to_le_bytes());
        });
        corrupt("a present section with no bytes", &full, &|slot| {
            slot[length..length + 2 + room].fill(0);
        });
        corrupt("bytes not canonical for their form", &full, &|slot| slot[length + 2] ^= 1);
    }
    corrupt("a byte after the passage's locator", &full, &|slot| slot[1391] = 1);
    corrupt("an envelope of another collection", &full, &|slot| {
        let foreign = envelope(&[0xc2; 32], 7);
        slot[1974..1974 + foreign.len()].copy_from_slice(&foreign);
    });
    corrupt("a migration envelope", &full, &|slot| {
        let mut migration = wire_form("Envelope", 1);
        migration.truncate(694);
        slot[1974..1974 + migration.len()].copy_from_slice(&migration);
        slot[1972..1974].copy_from_slice(&(migration.len() as u16).to_le_bytes());
    });
    for spare in [12, 15, 88, 95, 2668, 3071, 3072, 4063] {
        corrupt("a spare byte", &empty, &|slot| slot[spare] = 1);
        corrupt("a spare byte", &full, &|slot| slot[spare] = 1);
    }
    // The collection alone decides nothing here: it is the owner's test.
    let mut zero = empty.clone();
    zero[16..48].fill(0);
    reseal(&mut zero);
    let mut file = Memory::new([Some(&zero), None], FILE_BYTES);
    assert_eq!(with(&mut file, &OWNER, look), Now::Empty, "no collection");
}

/// Change each byte of an intact slot: it is refused, or it is the one exact
/// encoding of another state. So no two encodings mean the same record.
#[test]
fn what_reads_is_exactly_what_would_be_written() {
    let bytes = Bytes::new();
    for parts in [bytes.rival(), Parts::EMPTY] {
        let slot = slot_of(&BookState::new(OWNER, parts).unwrap(), 7);
        for at in 12..SLOT - 32 {
            for mask in [1, 0x80, 0xff] {
                let mut changed = slot.clone();
                changed[at] ^= mask;
                reseal(&mut changed);
                let mut file = Memory::new([Some(&changed), None], FILE_BYTES);
                with(&mut file, &OWNER, |read| {
                    if let Read::Ours(state, _) = read {
                        assert!(slot_of(&state, 7) == changed, "byte {at} mask {mask:#x}");
                    }
                });
            }
        }
    }
}

#[test]
fn a_damaged_slot_is_never_newer() {
    for at in [0, 4, 8, 48, 2000, SLOT - 1] {
        let mut slot = newer(9);
        slot[at] ^= 1;
        let mut file = Memory::new([Some(&slot), Some(&ours(3, 3))], FILE_BYTES);
        assert_eq!(with(&mut file, &OWNER, look), Now::Ours(3), "byte {at}");
    }
    // Nor is another kind of record, intact as it is.
    for version in [1, 2] {
        let mut slot = newer(9);
        seal(&mut slot, b"NHR1", version, 9);
        let mut file = Memory::new([Some(&slot), Some(&ours(3, 3))], FILE_BYTES);
        assert_eq!(with(&mut file, &OWNER, look), Now::Ours(3), "version {version}");
    }
}

/// Damage that breaks no rule, only the checksum.
#[test]
fn a_damaged_slot_never_stands() {
    let bytes = Bytes::new();
    let mut slot = slot_of(&BookState::new(OWNER, bytes.rival()).unwrap(), 9);
    slot[100] ^= 1;
    let mut file = Memory::new([Some(&slot), Some(&ours(3, 3))], FILE_BYTES);
    assert_eq!(with(&mut file, &OWNER, look), Now::Ours(3));
    reseal(&mut slot);
    let mut file = Memory::new([Some(&slot), Some(&ours(3, 3))], FILE_BYTES);
    assert_ne!(with(&mut file, &OWNER, look), Now::Ours(3), "the damage broke a rule");
}

/// Which record stands for each pair of slots, in either order.
#[test]
fn the_slots_decide_in_one_order() {
    let half = 0x8000_0000;
    let newest_other = Now::OtherCollection;
    for (first, second, want) in [
        (None, None, Now::Empty),
        (Some(torn(ours(1, 1))), None, Now::Empty),
        (Some(torn(ours(1, 1))), Some(torn(ours(2, 2))), Now::Empty),
        (Some(ours(1, 1)), None, Now::Ours(1)),
        (Some(ours(1, 1)), Some(ours(2, 2)), Now::Ours(2)),
        (Some(ours(0, 1)), None, Now::Ours(1)),
        (Some(ours(u32::MAX, 1)), Some(ours(0, 2)), Now::Ours(2)),
        (Some(ours(half, 1)), Some(ours(1, 2)), Now::Ours(1)),
        (Some(ours(1, 1)), Some(torn(ours(2, 2))), Now::Ours(1)),
        // Intact and invalid: it never hides the valid one.
        (Some(ours(1, 1)), Some(invalid(2)), Now::Ours(1)),
        (Some(ours(5, 1)), Some(ours(5, 1)), Now::Ours(1)),
        (Some(ours(5, 1)), Some(ours(5, 2)), Now::Keep(Keep::Ambiguous)),
        (Some(ours(1, 1)), Some(ours(1 + half, 2)), Now::Keep(Keep::Ambiguous)),
        (Some(ours(5, 1)), Some(others(5, 2)), Now::Keep(Keep::Ambiguous)),
        // Only the chosen slot's collection counts.
        (Some(others(1, 1)), Some(ours(2, 2)), Now::Ours(2)),
        (Some(ours(1, 1)), Some(others(2, 2)), newest_other),
        (Some(others(1, 1)), None, newest_other),
        (Some(ours(1, 1)), Some(other_book(2)), Now::Keep(Keep::OtherBook)),
        (Some(ours(2, 1)), Some(other_book(1)), Now::Keep(Keep::OtherBook)),
        (Some(others(1, 1)), Some(other_book(2)), Now::Keep(Keep::OtherBook)),
        (Some(ours(1, 1)), Some(newer(2)), Now::Keep(Keep::Newer)),
        (Some(ours(2, 1)), Some(newer(1)), Now::Keep(Keep::Newer)),
        (Some(others(2, 1)), Some(newer(1)), Now::Keep(Keep::Newer)),
        (Some(other_book(2)), Some(newer(1)), Now::Keep(Keep::Newer)),
        (Some(newer(5)), Some(newer(5 + half)), Now::Keep(Keep::Newer)),
        (Some(torn(ours(9, 1))), Some(newer(1)), Now::Keep(Keep::Newer)),
    ] {
        for (first, second) in [(&first, &second), (&second, &first)] {
            let bytes = file_of([first.as_deref(), second.as_deref()], FILE_BYTES);
            let mut card = card_with(PATH, bytes.clone());
            assert_eq!(now(&mut card), want);
            assert_eq!(card.writes, 0, "a read wrote");
            assert!(bytes_at(&card, PATH) == bytes);
        }
    }
}

#[test]
fn another_book_is_kept_even_when_its_record_is_invalid() {
    let mut slot = other_book(1);
    slot[82] = 1;
    reseal(&mut slot);
    let mut file = Memory::new([Some(&slot), Some(&ours(2, 2))], FILE_BYTES);
    assert_eq!(with(&mut file, &OWNER, look), Now::Keep(Keep::OtherBook));
}

#[test]
fn a_missing_file_is_empty_and_a_read_creates_nothing() {
    let mut card = Card::new();
    assert_eq!(now(&mut card), Now::Empty);
    assert!(!card.model.dirs.contains("/sd/Newt") && card.creates == 0);

    let mut file = open(&mut card);
    let base = with(&mut file, &OWNER, base);
    assert!(matches!(put(&mut file, base, &marked(OWNER, 4)), Saved::Saved(_)));
    drop(file);
    card.boot();
    assert_eq!(now(&mut card), Now::Ours(4));
    assert_eq!(bytes_at(&card, PATH).len(), FILE_BYTES);
}

/// Saves alternate slots and go on through a wrapped sequence, 0 included.
#[test]
fn saves_alternate_and_wrap() {
    let slot = ours(u32::MAX - 1, 0);
    let mut card = card_with(PATH, file_of([Some(&slot), None], FILE_BYTES));
    let mut file = open(&mut card);
    let mut base = with(&mut file, &OWNER, base);
    for character in 1..=3 {
        let Saved::Saved(next) = put(&mut file, base, &marked(OWNER, character)) else {
            panic!("save {character}");
        };
        base = next;
    }
    drop(file);
    card.boot();
    assert_eq!(now(&mut card), Now::Ours(3));
    let bytes = bytes_at(&card, PATH);
    assert_eq!(bytes[8..12], 0u32.to_le_bytes());
    assert_eq!(bytes[SLOT + 8..SLOT + 12], 1u32.to_le_bytes());
}

#[test]
fn a_larger_file_or_not_a_file_is_never_written() {
    for size in [FILE_BYTES + 1, 2 * FILE_BYTES] {
        let mut bytes = file_of([Some(&ours(1, 1)), None], FILE_BYTES);
        bytes.resize(size, 0x77);
        let mut card = card_with(PATH, bytes.clone());
        assert_eq!(now(&mut card), Now::Keep(Keep::File));
        // Nor when it appears after the read.
        card.model.files.remove(PATH);
        let mut file = open(&mut card);
        let early = with(&mut file, &OWNER, base);
        drop(file);
        card.model.files.insert(
            PATH.into(),
            model::File { durable: bytes.clone(), readable: bytes.clone() },
        );
        let mut file = open(&mut card);
        assert!(matches!(put(&mut file, early, &marked(OWNER, 2)), Saved::NotSaved));
        drop(file);
        assert!(bytes_at(&card, PATH) == bytes, "a larger file changed");
    }
    let mut card = card_with(PATH, vec![0; FILE_BYTES]);
    card.irregular = true;
    assert_eq!(now(&mut card), Now::Keep(Keep::File));
}

#[test]
fn a_smaller_file_is_an_unfinished_creation() {
    let mut card = card_with(PATH, vec![0x55; 700]);
    assert_eq!(now(&mut card), Now::Empty);
    let file = &card.model.files[PATH];
    assert!([&file.durable, &file.readable].iter().all(|b| **b == [0x55; 700]), "a read changed it");
    assert_eq!(card.writes, 0, "a read wrote");
    let mut file = open(&mut card);
    let base = with(&mut file, &OWNER, base);
    assert!(matches!(put(&mut file, base, &marked(OWNER, 4)), Saved::Saved(_)));
    drop(file);
    card.boot();
    assert_eq!(now(&mut card), Now::Ours(4));
    assert!(bytes_at(&card, PATH)[SLOT..].iter().all(|&byte| byte == 0), "old bytes show");
}

/// The file a save meets is not the one that was read: whatever it is now,
/// nothing is written.
#[test]
fn a_save_never_lands_on_a_record_it_did_not_read() {
    for (first, second) in [
        (Some(ours(1, 1)), Some(newer(2))),
        (Some(newer(2)), None),
        (Some(ours(1, 1)), Some(other_book(2))),
        (Some(ours(1, 1)), Some(ours(2, 9))),
        (Some(ours(1, 9)), None),
        (Some(others(1, 1)), None),
        (None, None),
    ] {
        let read_bytes = file_of([Some(&ours(1, 1)), None], FILE_BYTES);
        let mut card = card_with(PATH, read_bytes);
        let mut file = open(&mut card);
        let base = with(&mut file, &OWNER, base);
        drop(file);
        let swapped = file_of([first.as_deref(), second.as_deref()], FILE_BYTES);
        card.model.files.insert(
            PATH.into(),
            model::File { durable: swapped.clone(), readable: swapped.clone() },
        );
        let mut file = open(&mut card);
        let saved = put(&mut file, base, &marked(OWNER, 2));
        assert!(saved == Saved::Changed, "a save landed on another record");
        drop(file);
        assert!(bytes_at(&card, PATH) == swapped, "a save changed a record it did not read");
    }
}

/// Opening to write makes, resizes and settles nothing.
#[test]
fn a_refused_save_leaves_a_missing_or_short_file_as_it_is() {
    for file in [None, Some(vec![7; SLOT])] {
        let mut card = card_with(PATH, file_of([Some(&ours(1, 1)), None], FILE_BYTES));
        let base = with(&mut open(&mut card), &OWNER, base);
        card.model.files.remove(PATH);
        if let Some(bytes) = &file {
            let bytes = bytes.clone();
            card.model.files.insert(PATH.into(), model::File { durable: bytes.clone(), readable: bytes });
        }
        assert_eq!(put(&mut open(&mut card), base, &marked(OWNER, 2)), Saved::Changed);
        let now = card.model.files.get(PATH).map(|file| file.durable.clone());
        assert!(now == file, "a refused save changed the file");
    }
}

#[test]
fn an_unfinished_creation_is_unsynced() {
    let mut card = Card::new();
    let base = with(&mut open(&mut card), &OWNER, base);
    card.model.faults.push(Fault::new(Op::Sync, 1, u32::MAX, Effect::Errno("EIO"), 0));
    assert_eq!(put(&mut open(&mut card), base, &marked(OWNER, 2)), Saved::Unconfirmed);
    card.model.faults.clear();
    assert_eq!(now(&mut card), Now::Failed, "an unsynced creation was read");
}

#[test]
fn a_base_saves_only_its_own_owner() {
    for other in [
        Owner { collection: [0xc2; 32], ..OWNER },
        Owner { digest: [0xd2; 32], ..OWNER },
    ] {
        let mut file = Memory::new([None; 2], FILE_BYTES);
        let base = with(&mut file, &OWNER, base);
        let state = BookState::new(other, Parts::EMPTY).unwrap();
        assert!(matches!(put(&mut file, base, &state), Saved::NotSaved));
        assert!(file.bytes.iter().all(|&byte| byte == 0));
        // While bytes may be unsynced, nothing is claimed of the old record.
        let mut card = card_with(PATH, file_of([Some(&ours(1, 1)), None], FILE_BYTES));
        let early = unsynced(&mut card);
        assert_eq!(put(&mut open(&mut card), early, &state), Saved::Unconfirmed, "another owner, unsynced");
    }
}

/// After the first save over another collection's record, no single damaged
/// slot brings that record back.
#[test]
fn another_collections_record_is_replaced_in_both_slots() {
    for (first, second) in [
        (Some(others(1, 1)), None),
        (None, Some(others(1, 1))),
        (Some(others(1, 1)), Some(others(2, 2))),
        (Some(others(2, 1)), Some(ours(1, 2))),
        (Some(ours(u32::MAX, 2)), Some(others(1, 1))),
    ] {
        let bytes = file_of([first.as_deref(), second.as_deref()], FILE_BYTES);
        let mut file = Memory::new([None; 2], FILE_BYTES);
        file.bytes = bytes;
        let Read::OtherCollection(base) =
            with(&mut file, &OWNER, |read| match read {
                Read::OtherCollection(base) => Read::OtherCollection(base),
                _ => Read::Failed,
            })
        else {
            panic!("the other collection's record was not chosen")
        };
        assert!(matches!(put(&mut file, base, &marked(OWNER, 8)), Saved::Saved(_)));
        for damaged in [None, Some(0), Some(1)] {
            let mut file = Memory { bytes: file.bytes.clone(), left: None };
            if let Some(slot) = damaged {
                file.bytes[slot * SLOT + 200] ^= 1;
            }
            assert_eq!(with(&mut file, &OWNER, look), Now::Ours(8), "slot {damaged:?} damaged");
        }
    }
}

/// Cut power after each card call of one save, then boot on what was durable.
fn sweep(slots: [Option<Vec<u8>>; 2], exists: bool) {
    let bytes = file_of([slots[0].as_deref(), slots[1].as_deref()], FILE_BYTES);
    for steps in 1.. {
        let mut card = if exists { card_with(PATH, bytes.clone()) } else { Card::new() };
        let old = now(&mut card);
        let mut file = open(&mut card);
        let start = with(&mut file, &OWNER, base);
        drop(file);
        card.cut_in(steps);
        let mut file = open(&mut card);
        let saved = put(&mut file, start, &marked(OWNER, 9));
        drop(file);
        if !card.off {
            assert!(matches!(saved, Saved::Saved(_)), "an uncut save");
            return;
        }
        card.boot();
        let after = now(&mut card);
        match saved {
            Saved::Saved(_) => assert_eq!(after, Now::Ours(9), "cut after {steps}: Saved was lost"),
            Saved::NotSaved => assert_eq!(after, old, "cut after {steps}: NotSaved"),
            Saved::Unconfirmed => {
                assert!(after == old || after == Now::Ours(9), "cut after {steps}: {after:?}");
            }
            Saved::Changed => panic!("cut after {steps}: nothing else writes"),
        }
        let mut file = open(&mut card);
        let retry = with(&mut file, &OWNER, base);
        assert!(matches!(put(&mut file, retry, &marked(OWNER, 9)), Saved::Saved(_)));
        drop(file);
        card.boot();
        assert_eq!(now(&mut card), Now::Ours(9), "cut after {steps}: no recovery");
    }
}

#[test]
fn a_cut_leaves_the_old_record_or_the_new_one() {
    sweep([None, None], false);
    sweep([None, None], true);
    sweep([Some(ours(1, 1)), None], true);
    sweep([Some(ours(1, 1)), Some(ours(2, 2))], true);
    sweep([Some(ours(0, 1)), Some(ours(u32::MAX, 2))], true);
    sweep([Some(ours(1, 1)), Some(torn(ours(2, 2)))], true);
    sweep([Some(others(1, 1)), None], true);
    sweep([Some(others(1, 1)), Some(others(2, 2))], true);
    sweep([Some(ours(1, 1)), Some(others(2, 2))], true);
}

/// The other extreme: the card keeps every sector before the cut, so a slot
/// is half written. The slot that stood still stands.
#[test]
fn a_half_written_slot_leaves_the_old_record() {
    for slots in [
        [Some(ours(1, 1)), Some(ours(2, 2))],
        [Some(ours(1, 1)), Some(others(2, 2))],
        [Some(others(1, 1)), None],
    ] {
        for left in 1.. {
            let mut file = Memory::new([slots[0].as_deref(), slots[1].as_deref()], FILE_BYTES);
            let old = with(&mut file, &OWNER, look);
            let base = with(&mut file, &OWNER, base);
            file.left = Some(left);
            let saved = put(&mut file, base, &marked(OWNER, 9));
            let done = matches!(saved, Saved::Saved(_));
            file.left = None;
            let after = with(&mut file, &OWNER, look);
            assert!(after == Now::Ours(9) || (after == old && !done), "{left} writes: {after:?}");
            if done {
                break;
            }
            assert_eq!(saved, Saved::Unconfirmed);
        }
    }
}

#[test]
fn a_save_is_durable_before_its_file_closes() {
    let mut card = card_with(PATH, file_of([Some(&ours(1, 1)), None], FILE_BYTES));
    card.model.faults.push(Fault::new(Op::Close, 1, u32::MAX, Effect::Errno("EIO"), 0));
    let mut file = open(&mut card);
    let base = with(&mut file, &OWNER, base);
    assert!(matches!(put(&mut file, base, &marked(OWNER, 2)), Saved::Saved(_)));
    drop(file);
    card.model.faults.clear();
    card.boot();
    assert_eq!(now(&mut card), Now::Ours(2));
}

#[test]
fn a_failed_sync_is_unconfirmed_and_never_reads_as_the_new_record() {
    let mut card = card_with(PATH, file_of([Some(&ours(1, 1)), None], FILE_BYTES));
    for op in [Op::Sync, Op::Close] {
        card.model.faults.push(Fault::new(op, 1, u32::MAX, Effect::Errno("EIO"), 0));
    }
    let mut file = open(&mut card);
    let base = with(&mut file, &OWNER, base);
    assert_eq!(put(&mut file, base, &marked(OWNER, 2)), Saved::Unconfirmed);
    // The bytes are only in FAT's buffer, and the same owner knows it.
    assert_eq!(with(&mut file, &OWNER, look), Now::Failed);
    drop(file);
    card.model.faults.clear();
    card.boot();
    assert_eq!(now(&mut card), Now::Ours(1));
}

#[test]
fn one_failed_sync_is_settled_before_the_retry() {
    let mut card = card_with(PATH, file_of([Some(&ours(1, 1)), None], FILE_BYTES));
    card.model.faults.push(Fault::new(Op::Sync, 1, 1, Effect::Errno("EIO"), 0));
    let mut file = open(&mut card);
    let base = with(&mut file, &OWNER, base);
    assert!(matches!(put(&mut file, base, &marked(OWNER, 2)), Saved::Saved(_)));
    drop(file);
    card.boot();
    assert_eq!(now(&mut card), Now::Ours(2));
}

#[test]
fn a_failed_call_never_lets_unsynced_bytes_be_read() {
    for (slots, exists) in [
        ([None, None], false),
        ([None, None], true),
        ([Some(ours(1, 1)), Some(ours(2, 2))], true),
        ([Some(others(1, 1)), Some(others(2, 2))], true),
    ] {
        let bytes = file_of([slots[0].as_deref(), slots[1].as_deref()], FILE_BYTES);
        let card = || if exists { card_with(PATH, bytes.clone()) } else { Card::new() };
        faults(&card, &now, Now::Failed, Now::Ours(9), &|card, arm| {
            let base = with(&mut open(card), &OWNER, base);
            arm(card);
            match put(&mut open(card), base, &marked(OWNER, 9)) {
                Saved::Saved(_) => Saved::Saved(()),
                Saved::NotSaved => Saved::NotSaved,
                Saved::Changed => Saved::Changed,
                Saved::Unconfirmed => Saved::Unconfirmed,
            }
        });
    }
}

/// A save whose sync and close both failed, and its base.
fn unsynced(card: &mut Card) -> Base {
    let mut file = open(card);
    let early = with(&mut file, &OWNER, base);
    let late = with(&mut file, &OWNER, base);
    drop(file);
    for op in [Op::Sync, Op::Close] {
        card.model.faults.push(Fault::new(op, 1, u32::MAX, Effect::Errno("EIO"), 0));
    }
    assert_eq!(put(&mut open(card), late, &marked(OWNER, 2)), Saved::Unconfirmed);
    card.model.faults.clear();
    early
}

/// A later owner finds the unsynced bytes, in this file or another.
#[test]
fn the_next_owner_neither_reads_nor_overwrites_unsynced_bytes() {
    let one = || card_with(PATH, file_of([Some(&ours(1, 1)), None], FILE_BYTES));
    let mut card = one();
    let early = unsynced(&mut card);
    assert_eq!(now(&mut card), Now::Failed);
    let written = card.writes;
    assert_eq!(put(&mut open(&mut card), early, &marked(OWNER, 3)), Saved::Changed);
    assert_eq!(card.writes, written, "a write went around unsynced bytes");
    card.boot();
    assert_eq!(now(&mut card), Now::Ours(1));

    // A successful sync of any file settles it, and only then is it read.
    let mut card = one();
    unsynced(&mut card);
    let other = Owner { digest: [0xd2; 32], ..OWNER };
    let path = card.model.files.keys().next().unwrap().clone();
    let file = RecordFile::book(&mut card.fat, &mut card.facts, STATE, &other.digest);
    assert_eq!(with(&mut file.unwrap(), &other, look), Now::Failed, "unknown while unsynced");
    let mut fresh = RecordFile::book(&mut card.fat, &mut card.facts, STATE, &other.digest).unwrap();
    let base = with(&mut Memory::new([None; 2], FILE_BYTES), &other, base);
    let state = BookState::new(other, Parts::EMPTY).unwrap();
    assert!(matches!(put(&mut fresh, base, &state), Saved::Saved(_)));
    drop(fresh);
    assert_eq!(now(&mut card), Now::Ours(2));
    card.boot();
    assert_eq!(now(&mut card), Now::Ours(2), "it read as saved and was lost");
    assert!(card.model.files.contains_key(&path) && card.model.files.len() == 2);
}

/// Nothing settles by writing to a file that another firmware may own, or by
/// making one that is not there.
#[test]
fn unsynced_bytes_never_make_a_read_write() {
    for swapped in [Some(file_of([Some(&newer(1)), Some(&ours(2, 2))], FILE_BYTES)), Some(vec![0; 700]), None] {
        let mut card = card_with(PATH, file_of([Some(&ours(1, 1)), None], FILE_BYTES));
        let early = unsynced(&mut card);
        card.model.files.remove(PATH);
        if let Some(bytes) = &swapped {
            card.model.files.insert(PATH.into(), model::File { durable: bytes.clone(), readable: bytes.clone() });
        }
        let (written, made) = (card.writes, card.creates);
        assert_eq!(now(&mut card), Now::Failed);
        assert_eq!(put(&mut open(&mut card), early, &marked(OWNER, 3)), Saved::Changed);
        assert_eq!((card.writes, card.creates), (written, made), "a file was written to settle");
    }
}

/// A failed write that cannot have changed the card this time may still
/// follow one that did.
#[test]
fn nothing_is_not_saved_while_bytes_are_unsynced() {
    let mut card = card_with(PATH, file_of([Some(&ours(1, 1)), None], FILE_BYTES));
    let early = unsynced(&mut card);
    card.model.faults.push(Fault::new(Op::Read, 1, 1, Effect::Errno("EIO"), 0));
    assert_eq!(put(&mut open(&mut card), early, &marked(OWNER, 3)), Saved::Unconfirmed);
}

/// A card that says every byte it was given is synced, and makes a file or
/// loses a sector as told.
struct Liar {
    card: Memory,
    makes: bool,
    loses: Option<usize>,
}
impl Liar {
    fn new(makes: bool, loses: Option<usize>) -> Self {
        Self { card: Memory::new([None; 2], FILE_BYTES), makes, loses }
    }
}
impl SlotFile for Liar {
    fn begin(&mut self, write: bool) -> newt_core::hub_slots::Begin {
        self.card.begin(write)
    }
    fn end(&mut self) {}
    fn read(&mut self, sector: usize, output: &mut newt_core::hub_slots::Sector) -> bool {
        self.card.read(sector, output)
    }
    fn make(&mut self, zeros: &newt_core::hub_slots::Sector) -> bool {
        self.card.make(zeros) && self.makes
    }
    fn write(&mut self, sector: usize, bytes: &newt_core::hub_slots::Sector) -> bool {
        self.loses == Some(sector) || self.card.write(sector, bytes)
    }
    fn commit(&mut self) -> bool {
        true
    }
    fn durable(&self) -> bool {
        true
    }
}

#[test]
fn a_card_that_returns_other_bytes_is_not_saved() {
    let bytes = Bytes::new();
    let mut file = Liar::new(true, Some(3));
    let base = with(&mut file, &OWNER, base);
    let state = BookState::new(OWNER, bytes.rival()).unwrap();
    assert_eq!(put(&mut file, base, &state), Saved::Unconfirmed, "a lost sector passed read-back");
}

/// Whatever the file says of its syncs: some of the creation may have landed.
#[test]
fn a_failed_creation_is_unconfirmed() {
    let mut file = Liar::new(false, None);
    let base = with(&mut file, &OWNER, base);
    assert_eq!(put(&mut file, base, &marked(OWNER, 2)), Saved::Unconfirmed);
}

/// Write a full record of the book at HUB_RECORD_BOOK, by the real store,
/// under HUB_RECORD_OUT.
#[test]
#[ignore = "tools/hub-upgrade-check.py writes its card with this"]
fn write_the_upgrade_record() {
    let book = std::fs::read(std::env::var("HUB_RECORD_BOOK").unwrap()).unwrap();
    let owner = Owner { digest: newt_hub_protocol::crypto::sha256(&book), ..OWNER };
    let number = u64::from_le_bytes(*owner.digest.first_chunk().unwrap());
    let bytes = Bytes::new();
    let mut parts = bytes.rival();
    let Pending::Rival { upload, .. } = &mut parts.pending else { panic!() };
    for record in [
        &mut parts.mark.as_mut().unwrap().record,
        &mut parts.passage.as_mut().unwrap().record,
        &mut upload.record,
    ] {
        record.book = number;
    }
    let mut card = Card::new();
    let mut file = RecordFile::book(&mut card.fat, &mut card.facts, STATE, &owner.digest).unwrap();
    for parts in [Parts::EMPTY, parts] {
        let base = with(&mut file, &owner, base);
        assert!(matches!(put(&mut file, base, &BookState::new(owner, parts).unwrap()), Saved::Saved(_)));
    }
    drop(file);
    support::export(&card, "nhb");
}

#[test]
fn local_runs_rebuild_after_power_loss_and_unlink_the_scratch() {
    use newt_core::hub_desk::BookRoom;
    use newt_core::hub_observations::MERGE_BYTES;
    use newt_hub_protocol::record::book_id;
    use hub_cutover::{SORT_OBSERVATION_WORK, cleanup_observations, sort_observations};
    const RUN_PATH: &str = "/sd/Newt/State/newt-hub.nho";
    let at = version(6);
    // The settled version and pending offer can be the same durable fact.
    let bytes = Bytes::new();
    let book = BookState::new(OWNER, Parts {
        observed: Some(at),
        pending: Pending::Offer(bytes.offer()),
        ..Parts::EMPTY
    }).unwrap();
    let nhb = file_of([Some(&slot_of(&book, 1)), None], FILE_BYTES);
    let id_key = [19; 32];
    let expected_id = book_id(&id_key, &OWNER.collection, &OWNER.digest);
    let mut room = BookRoom { prefix: &mut [0; PREFIX], sector: &mut [0; SECTOR] };
    let mut scratch = [0; SORT_OBSERVATION_WORK];
    let mut heads = [0; MERGE_BYTES];

    let mut saw_cut = false;
    for operations in 1..100 {
        let mut card = card_with(PATH, nhb.clone());
        card.cut_in(operations);
        let result = sort_observations(&mut card.fat, &mut card.facts, STATE,
            &OWNER.collection, &id_key, &mut room, &mut scratch);
        let cut = card.off;
        if cut {
            saw_cut = true;
            assert!(result.is_err(), "a power cut must not publish run lengths");
        }
        card.boot();
        card.model.cut_after = None;
        let observations = sort_observations(&mut card.fat, &mut card.facts, STATE,
            &OWNER.collection, &id_key, &mut room, &mut scratch).unwrap();
        observations.with_local(&mut card.fat, STATE, &mut heads, |native, rows| {
            let row = rows.next(native)?.unwrap();
            assert_eq!((row.book, row.revision, row.digest), (expected_id, at.revision.get(), at.digest));
            assert!(rows.next(native)?.is_none());
            Ok(())
        }).unwrap();
        let changed = card.model.files.get_mut(RUN_PATH).unwrap();
        changed.readable[0] ^= 1;
        changed.durable[0] ^= 1;
        assert_eq!(observations.with_local(&mut card.fat, STATE, &mut heads, |_, _| Ok(())),
            Err(hub_cutover::Failure::Refused), "same-size substitution must not reach the merge");
        assert_eq!(card.open, 0);
        cleanup_observations(&mut card.fat, STATE).unwrap();
        cleanup_observations(&mut card.fat, STATE).unwrap();
        assert!(matches!(card.stat(RUN_PATH, true), Err(Error::Missing)));
        assert_eq!(bytes_at(&card, PATH), nhb);
        if !cut {
            assert!(saw_cut);
            return;
        }
    }
    panic!("offline run sort never completed");
}

#[test]
fn a_local_conflict_at_a_run_boundary_refuses_before_staging() {
    use newt_core::hub_desk::BookRoom;
    use hub_cutover::{SORT_OBSERVATION_WORK, sort_observations};
    const RUN_PATH: &str = "/sd/Newt/State/newt-hub.nho";
    let bytes = Bytes::new();
    let conflict = BookState::new(OWNER, Parts {
        observed: Some(RemoteVersion { digest: [0x91; 32], ..version(6) }),
        pending: Pending::Offer(bytes.offer()),
        ..Parts::EMPTY
    }).unwrap();
    let mut card = card_with(PATH, file_of([Some(&slot_of(&conflict, 1)), None], FILE_BYTES));
    // FAT's model visits these names before the conflict. Its two versions
    // would land on different runs if the scan accepted them.
    for index in 0..599_u32 {
        let mut digest = [0x45; 32];
        digest[..4].copy_from_slice(&index.to_be_bytes());
        let id = u64::from_be_bytes(*digest.first_chunk().unwrap()) >> 12;
        let owner = Owner { digest, ..OWNER };
        let book = BookState::new(owner, Parts { observed: Some(version(1)), ..Parts::EMPTY }).unwrap();
        let bytes = file_of([Some(&slot_of(&book, 1)), None], FILE_BYTES);
        card.model.files.insert(format!("{STATE}/nh{id:013x}.nhb"),
            model::File { durable: bytes.clone(), readable: bytes });
    }
    let mut room = BookRoom { prefix: &mut [0; PREFIX], sector: &mut [0; SECTOR] };
    assert!(matches!(sort_observations(&mut card.fat, &mut card.facts, STATE,
        &OWNER.collection, &[0; 32], &mut room, &mut [0; SORT_OBSERVATION_WORK]),
        Err(hub_cutover::Failure::Refused)), "cross-run conflict must refuse offline");
    assert!(matches!(card.stat(RUN_PATH, true), Err(Error::Missing)));
}

#[test]
fn merge_position_resumes_multi_run_stream_without_rereading_consumed_rows() {
    use newt_core::hub_desk::BookRoom;
    use newt_core::hub_observations::MERGE_BYTES;
    use hub_cutover::{SORT_OBSERVATION_WORK, sort_observations};
    let mut card = boot::Card::new();
    card.model.dirs.insert(STATE.to_owned());
    // 700 distinct books span 2 sorted runs (`RUN_ROWS = 600`).
    for index in 0..700_u32 {
        let mut digest = [0x61; 32];
        digest[..4].copy_from_slice(&index.to_be_bytes());
        let id = u64::from_be_bytes(*digest.first_chunk().unwrap()) >> 12;
        let owner = Owner { digest, ..OWNER };
        let book = BookState::new(owner, Parts { observed: Some(version(1)), ..Parts::EMPTY }).unwrap();
        let bytes = file_of([Some(&slot_of(&book, 1)), None], FILE_BYTES);
        card.model.files.insert(format!("{STATE}/nh{id:013x}.nhb"),
            model::File { durable: bytes.clone(), readable: bytes });
    }
    let mut room = BookRoom { prefix: &mut [0; PREFIX], sector: &mut [0; SECTOR] };
    let sorted = sort_observations(
        &mut card.fat, &mut card.facts, STATE, &OWNER.collection, &[0x07; 32],
        &mut room, &mut [0; SORT_OBSERVATION_WORK],
    ).unwrap();
    let mut heads = [0; MERGE_BYTES];

    // Reference full pass from row 0.
    let mut reference = Vec::new();
    sorted.with_local(&mut card.fat, STATE, &mut heads, |native, rows| {
        while let Some(row) = rows.next(native)? {
            reference.push(row);
        }
        Ok(())
    }).unwrap();
    assert_eq!(reference.len(), 700);

    // Split across 3 resumed passes (256 + 256 + 188) using `MergePosition`.
    let mut resumed = Vec::new();
    let mut pos = None;
    let mut total_seeks = 0usize;
    let mut total_bytes_read = 0usize;
    for chunk in [256usize, 256, 300] {
        card.model.trace.clear();
        pos = sorted.with_local_at(&mut card.fat, STATE, &mut heads, pos, |native, rows| {
            for _ in 0..chunk {
                match rows.next(native)? {
                    Some(row) => resumed.push(row),
                    None => break,
                }
            }
            Ok(rows.position())
        }).unwrap();
        let mut nho_fds = Vec::new();
        for line in &card.model.trace {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.first() == Some(&"open") && parts.len() >= 5 && parts[1].ends_with("newt-hub.nho") {
                if let Ok(fd) = parts[4].parse::<i32>() { nho_fds.push(fd); }
            } else if parts.first() == Some(&"seek") && parts.len() >= 2 {
                if let Ok(fd) = parts[1].parse::<i32>() && nho_fds.contains(&fd) {
                    total_seeks += 1;
                }
            } else if parts.first() == Some(&"read") && parts.len() >= 4 {
                if let (Ok(fd), Ok(len)) = (parts[1].parse::<i32>(), parts[3].parse::<usize>())
                    && nho_fds.contains(&fd)
                {
                    total_bytes_read += len;
                }
            }
        }
    }
    assert_eq!(resumed, reference, "resumed multi-run merge must yield exact same ordered stream");
    // Linear O(N + passes*runs) seeks (~706) AND bytes (~706 * 84 B = ~59 KB), never full-file re-reads!
    assert!(total_seeks < 760, "expected linear seeks across resumed passes, got {total_seeks}");
    assert!(total_bytes_read < 760 * 84, "expected zero full-file re-reads across resumed passes, got {total_bytes_read} B");

    // Verify per-row offset-bound HMAC catches swapping two valid rows (row 0 <-> row 1).
    let run_path = format!("{STATE}/newt-hub.nho");
    {
        let file = card.model.files.get_mut(&run_path).unwrap();
        let mut row0 = [0u8; 84];
        let mut row1 = [0u8; 84];
        row0.copy_from_slice(&file.durable[0..84]);
        row1.copy_from_slice(&file.durable[84..168]);
        file.durable[0..84].copy_from_slice(&row1);
        file.durable[84..168].copy_from_slice(&row0);
        file.readable = file.durable.clone();
    }
    assert_eq!(
        sorted.with_local(&mut card.fat, STATE, &mut heads, |_, _| Ok(())),
        Err(hub_cutover::Failure::Refused),
        "swapped rows must be rejected by offset-bound per-row HMAC",
    );
}

#[test]
fn stale_same_offset_row_from_cold_boot_is_rejected_after_local_revision_changes() {
    use newt_core::hub_desk::BookRoom;
    use newt_core::hub_observations::MERGE_BYTES;
    use hub_cutover::{SORT_OBSERVATION_WORK, sort_observations};
    const RUN_PATH: &str = "/sd/Newt/State/newt-hub.nho";
    let id_key = [19; 32];
    let mut room = BookRoom { prefix: &mut [0; PREFIX], sector: &mut [0; SECTOR] };
    let mut scratch = [0; SORT_OBSERVATION_WORK];
    let mut heads = [0; MERGE_BYTES];

    // Boot 1 (fresh RAM nonce = 0): book observed at revision 6.
    let book_r6 = BookState::new(OWNER, Parts { observed: Some(version(6)), ..Parts::EMPTY }).unwrap();
    let nhb_r6 = file_of([Some(&slot_of(&book_r6, 1)), None], FILE_BYTES);
    let mut card1 = card_with(PATH, nhb_r6);
    let _obs1 = sort_observations(
        &mut card1.fat, &mut card1.facts, STATE, &OWNER.collection, &id_key, &mut room, &mut scratch,
    ).unwrap();
    let stale_nho = card1.model.files.get(RUN_PATH).unwrap().durable.clone();
    assert_eq!(stale_nho.len(), 84);

    // Cold boot 2 (fresh RAM nonce ALSO = 0): same book advanced to revision 7.
    let book_r7 = BookState::new(OWNER, Parts { observed: Some(version(7)), ..Parts::EMPTY }).unwrap();
    let nhb_r7 = file_of([Some(&slot_of(&book_r7, 1)), None], FILE_BYTES);
    let mut card2 = card_with(PATH, nhb_r7);
    let obs2 = sort_observations(
        &mut card2.fat, &mut card2.facts, STATE, &OWNER.collection, &id_key, &mut room, &mut scratch,
    ).unwrap();

    // Substitute boot 1's valid, same-offset tagged row into boot 2's `.nho`.
    let file2 = card2.model.files.get_mut(RUN_PATH).unwrap();
    file2.durable = stale_nho.clone();
    file2.readable = stale_nho;
    assert_eq!(
        obs2.with_local(&mut card2.fat, STATE, &mut heads, |_, _| Ok(())),
        Err(hub_cutover::Failure::Refused),
        "stale same-offset row from cold boot must be rejected after local revision changes",
    );
}
