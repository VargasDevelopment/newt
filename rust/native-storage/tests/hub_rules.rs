// SPDX-License-Identifier: MIT
//! The Hub's rules over one book's record: when a place is offered, moved to,
//! kept or prepared, and what one network pass does with what it saw.
#![cfg(feature = "hub")]
#[allow(dead_code)] // Reuse the wire forms.
#[path = "hub_records/support.rs"]
mod support;
#[allow(dead_code)]
#[path = "../../tests/sd_reading_state/model.rs"]
mod model;
#[allow(dead_code)]
#[path = "index_store/card.rs"]
mod card;
#[path = "hub_records/boot.rs"]
mod boot;
#[path = "hub_rules/desk.rs"]
mod desk;
#[path = "hub_rules/one_book.rs"]
mod one_book;
extern crate alloc;
pub use newt_native_storage::*;

use hub_wire::HubWire;
use newt_core::hub_book_state::{
    self, BookState, Envelope, Locator, Mark, Offer, Owner, PREFIX, Parts, Passage, Pending,
    RemoteVersion, Upload,
};
use newt_core::hub_pass::{Ended, Pass, Plan, Seal, Step};
use newt_core::hub_roster_state::{self as roster, Chain, PART, Roster, Stored, Work};
use newt_core::hub_rules::{
    Book, Change, Facts, Gate, Go, Lookup, Newest, Page, Press, Prompt, Settled, Verdict,
};
use newt_core::hub_scope::{
    Checkpoint, Live, MainReader, Pairing, Record, SUCCESSOR_PREFIX, Successor, Trust, Trusted,
    pairing, successor,
};
use newt_core::hub_slots::{Hash, SECTOR, Saved};
use newt_core::hub_wire::{Place, Wire};
use newt_core::preferences::ViewSettings;
use newt_core::progress::{self, Progress};
use newt_core::save_notice::ReadingSaveNotice;
use newt_core::selection_authority::flag;
use newt_core::sleep_intent::{SleepResumeIntent, progress_checkpoint};
use newt_hub_protocol::crypto::sha256;
use std::num::NonZeroU32;
use model::{Effect, Fault, Op};
use support::{
    Core, Memory, NULL, WIRE, array, bstr, genesis, seal, signed, transcript, tstr, uint,
    wire_form,
};

const ROOT: &str = "/sd/Cache";
const DIGEST: Hash = [0xd1; 32];
const BOOK: [u8; 16] = [6; 16];
const DEVICE: [u8; 16] = [1; 16];
const OTHER: [u8; 16] = [2; 16];
const MODEL: u64 = hub_reading::TEXT_MODEL;

fn leak(bytes: Vec<u8>) -> &'static [u8] {
    Box::leak(bytes.into_boxed_slice())
}
fn collection() -> Hash {
    sha256(&genesis(1))
}
fn owner() -> Owner {
    Owner { collection: collection(), digest: DIGEST }
}

/// A chain of `versions` after its genesis, and every head.
struct Group {
    file: Memory,
    heads: Vec<Hash>,
}
impl Group {
    fn new(versions: u64) -> Self {
        let mut group =
            Self { file: Memory::new([None; 2], roster::FILE_BYTES), heads: vec![collection()] };
        let mut newest = Vec::new();
        for version in 1..=versions {
            newest = Core::next(collection(), group.heads[version as usize - 1], 1, version).body();
            group.heads.push(sha256(&newest));
        }
        let genesis = genesis(1);
        group.step(|from| roster::Change::begin(&WIRE, from, &genesis));
        if versions > 0 {
            let heads = group.heads[1..].to_vec();
            group.step(|from| roster::Change::adopt(&WIRE, from, &heads, &newest));
        }
        group
    }
    fn read(&mut self) -> roster::Read {
        roster::read(&mut self.file, &WIRE, &collection(), &mut Work { part: &mut [0; PART], sector: &mut [0; SECTOR] })
    }
    fn roster(&mut self) -> Roster {
        let (roster::Read::Roster(stored) | roster::Read::OtherCollection(stored)) = self.read()
        else {
            panic!("no roster")
        };
        *stored.roster()
    }
    fn chain(&mut self) -> Chain {
        let Roster::Known(chain) = self.roster() else { panic!("no chain") };
        chain
    }
    fn step<'c>(&mut self, change: impl FnOnce(&Roster) -> Option<roster::Change<'c>>) {
        let (roster::Read::Roster(stored) | roster::Read::OtherCollection(stored)) = self.read()
        else {
            panic!("no roster")
        };
        let change = change(stored.roster()).expect("a valid change");
        let saved = roster::save::<_, HubWire>(&mut self.file, &stored, &change, &mut [0; SECTOR]);
        assert!(matches!(saved, Saved::Saved(_)), "{saved:?}");
    }
    fn trust(&mut self) -> Trust {
        let chain = self.chain();
        match Trust::check(&chain, &checkpoint(0, &collection()), None) {
            Trusted::Yes(trust) => trust,
            other => panic!("{other:?}"),
        }
    }
}
fn checkpoint(version: u64, head: &Hash) -> Checkpoint {
    Checkpoint { collection: collection(), version, epoch: 0, head: *head }
}
fn empty_roster() -> roster::Read {
    let mut file = Memory::new([None; 2], roster::FILE_BYTES);
    roster::read(&mut file, &WIRE, &collection(), &mut Work { part: &mut [0; PART], sector: &mut [0; SECTOR] })
}
fn gate() -> Gate {
    Gate::open(Some(&collection()), &empty_roster()).unwrap()
}

/// An envelope, before its bytes are made. Version 1 of `Group::new(1)` wrote
/// it, over nothing.
#[derive(Clone)]
struct Sealed {
    collection: Hash,
    book: [u8; 16],
    revision: u64,
    epoch: u64,
    over: Option<Hash>,
    binding: Vec<u8>,
    /// Tells records of one revision apart.
    fill: u8,
}
fn binding(version: u64, head: &Hash) -> Vec<u8> {
    array(&[uint(21), uint(version), bstr(head)])
}
fn record(revision: u64, over: Option<Hash>) -> Sealed {
    Sealed {
        collection: collection(),
        book: BOOK,
        revision,
        epoch: 0,
        over,
        binding: binding(1, &Group::new(1).heads[1]),
        fill: 2,
    }
}
/// A migration binding names the predecessor again.
fn migration() -> Sealed {
    let binding = wire_form("MigrationBinding", 0);
    let over = *binding.last_chunk().unwrap();
    Sealed { binding, ..record(2, Some(over)) }
}
impl Sealed {
    fn bytes(&self) -> Vec<u8> {
        let header = array(&[
            uint(20),
            uint(1),
            uint(1),
            bstr(&self.collection),
            bstr(&self.book),
            uint(self.revision),
            uint(self.epoch),
            self.over.map_or(vec![NULL], |over| bstr(&over)),
            self.binding.clone(),
        ]);
        array(&[header, bstr(&[1; 12]), bstr(&[self.fill; 512]), bstr(&[3; 16])])
    }
    fn digest(&self) -> Hash {
        sha256(&self.bytes())
    }
    /// The next record over this one.
    fn next(&self, fill: u8) -> Self {
        Self { revision: self.revision + 1, over: Some(self.digest()), fill, ..self.clone() }
    }
    fn version(&self) -> RemoteVersion {
        RemoteVersion {
            revision: NonZeroU32::new(self.revision as u32).unwrap(),
            digest: self.digest(),
            roster_version: 1,
            epoch: self.epoch,
            head: Group::new(1).heads[1],
        }
    }
    /// As the live record, at `place` in the offered text.
    fn live(&self, place: u64) -> Live<'static> {
        let mut group = Group::new(1);
        let heads = group.heads.clone();
        let row = |version: u64| heads.get(version as usize).copied();
        match group.trust().record(&WIRE, &gate(), &BOOK, &self.bytes(), row) {
            Record::Known(scoped) => scoped.opened(place_at(place)),
            other => panic!("{other:?}"),
        }
    }
}
/// Three records, each over the one before.
fn history() -> [Sealed; 3] {
    let first = record(1, None);
    let second = first.next(2);
    let third = second.next(2);
    [first, second, third]
}

/// Spine 3 of text model `model`.
fn located(model: u64, spine: u64, offset: u64) -> Locator<'static> {
    let bytes = array(&[
        uint(23),
        uint(1),
        uint(model),
        uint(spine),
        tstr("h"),
        uint(offset),
        uint(offset + 1),
        tstr("q"),
    ]);
    Locator::new(&WIRE, leak(bytes)).unwrap()
}
fn place_at(offset: u64) -> Locator<'static> {
    located(MODEL, 3, offset)
}

fn at(character: u32) -> Progress {
    Progress {
        sequence: 70 + character,
        book: u64::from_le_bytes([0xd1; 8]),
        locator: progress::Locator { spine: 3, character },
        active_milliseconds: 1_000,
        forward_pages: 2,
        qualified_sessions: 2,
        ..Progress::default()
    }
}
fn resume(record: &Progress) -> Option<SleepResumeIntent> {
    let checkpoint = progress_checkpoint(record);
    Some(SleepResumeIntent { book: record.book, checkpoint, settings: 4 | ViewSettings::default().packed() })
}
fn facts(record: &Progress) -> Facts<'_> {
    Facts {
        digest: &DIGEST,
        verified: true,
        recovering: false,
        notice: ReadingSaveNotice::default(),
        selection: flag::ACTIVE | flag::SAVED_PRESENT,
        newest: Some(*record),
        acknowledged: Some(*record),
        resume: resume(record),
        shown: record,
        page: None,
        navigated: true,
    }
}
fn settled(record: Progress) -> Settled {
    Settled::new(&facts(&record)).expect("settled")
}
/// Settled in another book.
fn elsewhere() -> Settled {
    let record = Progress { book: u64::from_le_bytes([0xd2; 8]), ..at(10) };
    Settled::new(&Facts { digest: &[0xd2; 32], ..facts(&record) }).expect("settled")
}

fn book(parts: Parts<'static>) -> Book<'static> {
    let mut file = Memory::new([None; 2], hub_book_state::FILE_BYTES);
    let hub_book_state::Read::Empty(base) = read(&mut file) else { panic!("not empty") };
    let state = BookState::new(owner(), parts).expect("a valid record");
    Book::open(&gate(), &DIGEST, hub_book_state::Read::Ours(state, base)).expect("a book")
}
fn read(file: &mut Memory) -> hub_book_state::Read<'static> {
    let prefix = Box::leak(Box::new([0; PREFIX]));
    hub_book_state::read(file, &WIRE, &owner(), prefix, &mut [0; SECTOR])
}

fn offer(record: &Sealed, place: Locator<'static>) -> Offer<'static> {
    Offer { version: record.version(), locator: place, gap: false }
}
fn offered(offer: Offer<'static>) -> Parts<'static> {
    Parts { observed: Some(offer.version), pending: Pending::Offer(offer), ..Parts::EMPTY }
}
fn upload(record: &Sealed, at: Progress) -> Upload<'static> {
    Upload {
        record: at,
        writer: DEVICE,
        locator: place_at(at.locator.character.into()),
        envelope: Envelope::new(&WIRE, leak(record.bytes())).unwrap(),
    }
}
fn passage(record: Progress) -> Passage<'static> {
    let progress::Locator { spine, character } = record.locator;
    Passage { record, locator: located(MODEL, spine.into(), character.into()) }
}
fn mark(record: Progress, owed: bool) -> Option<Mark> {
    Some(Mark { record, owed })
}

// The gate and what it lets through.

#[test]
fn the_gate_opens_only_for_the_active_collection() {
    let active = Some(collection());
    let opens = |active: Option<&Hash>, read: &roster::Read| Gate::open(active, read).is_some();
    assert!(opens(active.as_ref(), &empty_roster()));
    assert!(!opens(None, &empty_roster()), "no active journal");
    assert!(!opens(Some(&[0; 32]), &empty_roster()), "no collection");
    let mut group = Group::new(1);
    assert!(opens(active.as_ref(), &group.read()));
    assert!(!opens(Some(&[7; 32]), &group.read()), "another collection's chain");
    let start = transcript(&collection(), 1, 0, 11);
    group.step(|from| roster::Change::join(&WIRE, from, &start));
    assert!(opens(active.as_ref(), &group.read()), "a chain that is joining");
    group.step(roster::Change::settle);
    group.step(roster::Change::freeze);
    assert!(!opens(active.as_ref(), &group.read()), "a frozen chain");
    let mut joining = Group { file: Memory::new([None; 2], roster::FILE_BYTES), heads: vec![] };
    joining.step(|from| roster::Change::join(&WIRE, from, &start));
    assert!(opens(active.as_ref(), &joining.read()), "its own pairing");
    assert!(!opens(Some(&[7; 32]), &joining.read()), "another collection's pairing");
    for read in [roster::Read::Ambiguous, roster::Read::Kept, roster::Read::Failed, newer()] {
        assert!(!opens(active.as_ref(), &read), "{read:?}");
    }
}

fn newer() -> roster::Read {
    let mut slot = vec![0xa5; (roster::FILE_BYTES - SECTOR) / 2];
    seal(&mut slot, b"NHR2", roster::LATEST_VERSION + 1, 9);
    let mut file = Memory::new([Some(&slot), None], roster::FILE_BYTES);
    roster::read(&mut file, &WIRE, &collection(), &mut Work { part: &mut [0; PART], sector: &mut [0; SECTOR] })
}

#[test]
fn a_book_opens_only_for_its_gate_and_digest() {
    let opens = |gate: &Gate, digest: &Hash| {
        let mut file = Memory::new([None; 2], hub_book_state::FILE_BYTES);
        Book::open(gate, digest, read(&mut file)).is_some()
    };
    assert!(opens(&gate(), &DIGEST));
    assert!(!opens(&gate(), &[0xd2; 32]), "another book's record");
    let other = Gate::open(Some(&[7; 32]), &empty_roster()).unwrap();
    assert!(!opens(&other, &DIGEST), "another collection's record");
    let base = |owner: &Owner| {
        let mut file = Memory::new([None; 2], hub_book_state::FILE_BYTES);
        let hub_book_state::Read::Empty(base) =
            hub_book_state::read(&mut file, &WIRE, owner, &mut [0; PREFIX], &mut [0; SECTOR])
        else {
            panic!("not empty");
        };
        base
    };
    let ours = owner();
    let foreign = Owner { digest: [0xd2; 32], ..ours };
    let state = BookState::new(ours, Parts::EMPTY).unwrap();
    let foreign_state = BookState::new(foreign, Parts::EMPTY).unwrap();
    use hub_book_state::Read::{OtherCollection, Ours};
    assert!(Book::open(&gate(), &DIGEST, OtherCollection(base(&ours))).is_some());
    assert!(Book::open(&gate(), &DIGEST, OtherCollection(base(&foreign))).is_none());
    assert!(Book::open(&gate(), &DIGEST, Ours(state, base(&ours))).is_some());
    assert!(Book::open(&gate(), &DIGEST, Ours(state, base(&foreign))).is_none(), "another book's base");
    assert!(Book::open(&gate(), &DIGEST, Ours(foreign_state, base(&ours))).is_none(), "another book's state");
    let mut file = Memory::new([None; 2], hub_book_state::FILE_BYTES);
    file.left = Some(0);
    assert!(Book::open(&gate(), &DIGEST, read(&mut file)).is_none(), "an unread record");
}

#[test]
fn a_change_saves_once_over_what_it_was_decided_from() {
    let change = |file: &mut Memory| -> Change<'static> {
        let book = Book::open(&gate(), &DIGEST, read(file)).unwrap();
        match book.press(&settled(at(10)), Some(place_at(10))) {
            Press::Save(change) => change,
            other => panic!("{other:?}"),
        }
    };
    let save = |change: Change<'static>, gate: &Gate, file: &mut Memory| {
        change.save::<_, HubWire>(gate, file, &mut [0; SECTOR])
    };
    let mut file = Memory::new([None; 2], hub_book_state::FILE_BYTES);
    let other = Gate::open(Some(&[7; 32]), &empty_roster()).unwrap();
    let first = change(&mut file);
    assert!(matches!(save(first, &other, &mut file), Saved::NotSaved), "saved through another gate");
    assert!(file.bytes.iter().all(|&byte| byte == 0), "wrote through another gate");
    let (first, second) = (change(&mut file), change(&mut file));
    let Saved::Saved(book) = save(first, &gate(), &mut file) else { panic!("not saved") };
    assert_eq!(book.parts().passage, Some(passage(at(10))));
    assert!(matches!(save(second, &gate(), &mut file), Saved::Changed), "saved over another");
    // The saved book goes on without a read.
    let Press::Save(next) = book.press(&settled(at(20)), Some(place_at(20))) else { panic!() };
    let Saved::Saved(book) = save(next, &gate(), &mut file) else { panic!("not saved again") };
    let hub_book_state::Read::Ours(state, _) = read(&mut file) else { panic!("not stored") };
    assert_eq!(state.parts(), book.parts());
    let Press::Save(cut) = book.press(&settled(at(30)), Some(place_at(30))) else { panic!() };
    file.left = Some(3);
    assert!(matches!(save(cut, &gate(), &mut file), Saved::Unconfirmed));
    // While bytes may be unsynced, a refused save claims nothing of the old record.
    let [first, second] = [(); 2].map(|()| change(&mut Memory::new([None; 2], hub_book_state::FILE_BYTES)));
    let mut card = boot::Card::new();
    for op in [Op::Sync, Op::Close] {
        card.model.faults.push(Fault::new(op, 1, u32::MAX, Effect::Errno("EIO"), 0));
    }
    let mut file = hub_records::RecordFile::book(&mut card.fat, &mut card.facts, support::STATE, &DIGEST).unwrap();
    let saved = first.save::<_, HubWire>(&gate(), &mut file, &mut [0; SECTOR]);
    assert!(matches!(saved, Saved::Unconfirmed));
    let saved = second.save::<_, HubWire>(&other, &mut file, &mut [0; SECTOR]);
    assert!(matches!(saved, Saved::Unconfirmed), "another gate, unsynced: {saved:?}");
}

// Settled.

#[test]
fn settled_needs_the_shown_page_durable_acknowledged_and_named() {
    let record = at(10);
    let older = Progress { sequence: 9, ..record };
    let notice = ReadingSaveNotice::from_bits;
    let is = |facts: Facts<'_>| Settled::new(&facts).is_some();
    assert!(is(facts(&record)));
    let wrong = |name: &str, facts: Facts<'_>| assert!(!is(facts), "settled with {name}");
    wrong("an unverified book", Facts { verified: false, ..facts(&record) });
    wrong("a recovery", Facts { recovering: true, ..facts(&record) });
    for bit in [1, 2, 4, 5, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18] {
        let facts = Facts { notice: notice(1 << bit), ..facts(&record) };
        wrong(&format!("notice bit {bit}"), facts);
    }
    for selection in [
        flag::COMMIT_OWED,
        flag::ACCEPTED_OPEN_OWED,
        flag::UNCONFIRMED,
        flag::SAVE_FAILED,
        flag::UNAVAILABLE,
        flag::CARD_MISSING,
        flag::SAMPLE_CHOSEN,
    ] {
        let facts = Facts { selection: flag::ACTIVE | selection, ..facts(&record) };
        wrong(&format!("selection {selection}"), facts);
    }
    wrong("no active selection", Facts { selection: flag::SAVED_PRESENT, ..facts(&record) });
    wrong("no record", Facts { newest: None, ..facts(&record) });
    wrong("no acknowledgement", Facts { acknowledged: None, ..facts(&record) });
    wrong("an older acknowledgement", Facts { acknowledged: Some(older), ..facts(&record) });
    wrong("no intent", Facts { resume: None, ..facts(&record) });
    wrong("an intent for another record", Facts { resume: resume(&older), ..facts(&record) });
    let other_book = resume(&record).map(|resume| SleepResumeIntent { book: 5, ..resume });
    wrong("another book's intent", Facts { resume: other_book, ..facts(&record) });
    for shown in [
        Progress { locator: progress::Locator { spine: 3, character: 11 }, ..record },
        Progress { locator: progress::Locator { spine: 4, character: 10 }, ..record },
        Progress { forward_pages: 3, ..record },
        Progress { book: 5, ..record },
    ] {
        wrong("another page", Facts { shown: &shown, ..facts(&record) });
    }
    let settings = resume(&record).map(|resume| SleepResumeIntent { settings: 0, ..resume });
    wrong("an intent that is not valid", Facts { resume: settings, ..facts(&record) });
    let none = Progress { book: 0, ..record };
    let unnamed = Some(SleepResumeIntent { book: 0, checkpoint: progress_checkpoint(&none), settings: 0 });
    wrong("no book", Facts { digest: &[0; 32], resume: unnamed, ..facts(&none) });
    wrong("another book's digest", Facts { digest: &[0xd2; 32], ..facts(&record) });
    // A prompt closes an interval; session time is RAM only; the fold, reader
    // preference, statistics and destination Home are not this place's.
    let shown = Progress {
        session_milliseconds: 5,
        active_milliseconds: 9_000,
        qualified_sessions: 3,
        ..record
    };
    let acknowledged = Some(Progress { session_milliseconds: 7, ..record });
    let notice = notice(1 | 1 << 3 | 1 << 19 | 7 << 20 | 1 << 23);
    assert!(is(Facts { shown: &shown, acknowledged, notice, ..facts(&record) }), "a stricter rule");
    let newest = Some(Progress { session_milliseconds: 7, ..record });
    let settled = Settled::new(&Facts { newest, ..facts(&record) }).expect("a stricter record");
    assert_eq!(*settled.record(), record, "session time in a record");
}

/// Chapter 3's page from character 100 to before 200, as the reader proved it.
const KEPT_PAGE: Page = Page {
    start: progress::Locator { spine: 3, character: 100 },
    end: Some(progress::Locator { spine: 3, character: 200 }),
};
/// A place saved in this reader's counting model, which a reopen keeps.
fn kept(character: u32) -> Progress {
    Progress { counting_model: progress::COUNTING_MODEL, ..at(character) }
}
/// The tracker on `KEPT_PAGE` after reopening at `record`.
fn on_kept_page(record: &Progress) -> Progress {
    Progress { locator: KEPT_PAGE.start, ..*record }
}
/// Settled at `record`, kept inside `KEPT_PAGE`.
fn settled_inside(record: Progress) -> Settled {
    let shown = on_kept_page(&record);
    Settled::new(&Facts { shown: &shown, page: Some(&KEPT_PAGE), ..facts(&record) }).expect("settled inside")
}

#[test]
fn a_kept_place_settles_only_on_the_page_the_reader_proved_holds_it() {
    for character in [100, 101, 199] {
        let record = kept(character);
        let settled = settled_inside(record);
        assert_eq!(*settled.record(), record, "{character}: the saved place, not the page's start");
        assert_eq!(*settled.start(), KEPT_PAGE.start, "{character}: the shown page's start");
    }
    let record = kept(150);
    let shown = on_kept_page(&record);
    let inside = |record: &Progress, page: Option<&Page>| {
        let shown = on_kept_page(record);
        Settled::new(&Facts { shown: &shown, page, ..facts(record) }).is_some()
    };
    assert!(!inside(&record, None), "no proof from the reader");
    let wrong = |name: &str, facts: Facts<'_>| assert!(Settled::new(&facts).is_none(), "settled {name}");
    for (name, record) in [
        ("the next page's first character", kept(200)),
        ("a place before the page", kept(99)),
        ("another chapter", Progress { locator: progress::Locator { spine: 4, character: 150 }, ..record }),
        ("a legacy place", Progress { counting_model: 0, ..record }),
        ("another counting model", Progress { counting_model: progress::COUNTING_MODEL + 1, ..record }),
    ] {
        wrong(name, Facts { shown: &shown, page: Some(&KEPT_PAGE), ..facts(&record) });
    }
    let elsewhere = Page { start: progress::Locator { spine: 3, character: 90 }, ..KEPT_PAGE };
    wrong("a page the tracker does not show", Facts { shown: &shown, page: Some(&elsewhere), ..facts(&record) });
    let turned = Progress { forward_pages: 3, ..shown };
    wrong("a page read since", Facts { shown: &turned, page: Some(&KEPT_PAGE), ..facts(&record) });
    let page = Some(&KEPT_PAGE);
    let older = Some(Progress { sequence: 9, ..record });
    wrong("an older acknowledgement", Facts { shown: &shown, page, acknowledged: older, ..facts(&record) });
    wrong("no intent", Facts { shown: &shown, page, resume: None, ..facts(&record) });
    wrong("another book's digest", Facts { shown: &shown, page, digest: &[0xd2; 32], ..facts(&record) });
    wrong("a save owed", Facts { shown: &shown, page, selection: flag::ACTIVE | flag::COMMIT_OWED, ..facts(&record) });
}

#[test]
fn a_kept_place_is_sent_marked_and_landed_as_saved() {
    let [first, ..] = history();
    let record = kept(150);
    let settled = settled_inside(record);
    let mut out = [0; hub_reading::LOCATOR];
    let sent = hub_reading::locator(&settled, &mut out).expect("a place to send");
    let want = Place { text_model: hub_reading::TEXT_MODEL, spine: 3, offset: 150 };
    assert_eq!(HubWire.locator(sent.bytes()), Some(want), "the saved character is sent, not the page's start");
    // The mark keeps the place as `.nhb` stores it.
    let marked = mark(Progress { counting_model: 0, ..record }, false);
    // An offer on the shown page, before or after the saved place, is already here.
    for character in [100, 120, 199] {
        let parts = offered(offer(&first, place_at(character)));
        match book(parts).prompt(&WIRE, &settled, MODEL, Some(&KEPT_PAGE)) {
            Prompt::AlreadyThere(change) => {
                assert_eq!(change.parts().mark, marked, "{character}: marked at the saved place");
            }
            other => panic!("{character}: {other:?}"),
        }
    }
    let next = offered(offer(&first, place_at(200)));
    assert!(matches!(book(next).prompt(&WIRE, &settled, MODEL, Some(&KEPT_PAGE)), Prompt::Ask(_)), "the next page");
    let target = progress::Locator { spine: 3, character: 120 };
    let parts = offered(offer(&first, place_at(120)));
    let Prompt::Ask(asked) = book(parts).prompt(&WIRE, &settled, MODEL, None) else { panic!("asked") };
    let Go::Move(moving) = asked.go(&settled, Lookup::Exact(target)) else { panic!("moving") };
    let landed = moving.landed(&settled, &KEPT_PAGE).expect("landed on the shown page");
    assert_eq!(landed.parts().mark, marked);
}

// The prompt.

#[derive(Debug, Eq, PartialEq)]
enum Asked {
    Nothing,
    AlreadyThere,
    Ask { rival: bool },
}
fn asked(parts: Parts<'static>, settled: &Settled) -> Asked {
    match book(parts).prompt(&WIRE, settled, MODEL, None) {
        Prompt::Nothing(kept) => {
            assert_eq!(*kept.parts(), parts);
            Asked::Nothing
        }
        Prompt::AlreadyThere(change) => {
            let Parts { mark, passage, pending, observed } = *change.parts();
            assert_eq!((mark, passage), (self::mark(*settled.record(), false), None));
            assert_eq!((pending, observed), (Pending::None, parts.observed));
            Asked::AlreadyThere
        }
        Prompt::Ask(ask) => Asked::Ask { rival: ask.rival() },
    }
}

#[test]
fn a_prompt_asks_unless_the_offer_is_exactly_here() {
    let [first, second, _] = history();
    let here = settled(at(10));
    let asks = Asked::Ask { rival: false };
    let there = |locator| offered(offer(&first, locator));
    assert_eq!(asked(there(place_at(10)), &here), Asked::AlreadyThere);
    assert_eq!(asked(there(place_at(11)), &here), asks, "another offset");
    assert_eq!(asked(there(located(MODEL, 4, 10)), &here), asks, "another spine");
    assert_eq!(asked(there(located(1, 3, 10)), &here), asks, "another text model (model 1)");
    assert_eq!(asked(there(located(MODEL + 1, 3, 10)), &here), asks, "another text model");
    let gap = Offer { gap: true, ..offer(&first, place_at(10)) };
    assert_eq!(asked(offered(gap), &here), Asked::AlreadyThere, "a gap here retires");
    let gap_away = Offer { gap: true, ..offer(&first, place_at(11)) };
    assert_eq!(asked(offered(gap_away), &here), asks, "a gap elsewhere");
    let rival = Pending::Rival {
        offer: offer(&first, place_at(10)),
        upload: upload(&second, at(10)),
    };
    let rival = Parts { pending: rival, observed: Some(first.version()), ..Parts::EMPTY };
    assert_eq!(asked(rival, &here), Asked::AlreadyThere, "a rival here retires");
    let rival_away = Pending::Rival {
        offer: offer(&first, place_at(11)),
        upload: upload(&second, at(10)),
    };
    let rival_away = Parts { pending: rival_away, observed: Some(first.version()), ..Parts::EMPTY };
    assert_eq!(asked(rival_away, &here), Asked::Ask { rival: true }, "a rival elsewhere");
    let rival_gap = Pending::Rival {
        offer: gap,
        upload: upload(&second, at(10)),
    };
    let rival_gap = Parts { pending: rival_gap, observed: Some(first.version()), ..Parts::EMPTY };
    assert_eq!(asked(rival_gap, &here), Asked::AlreadyThere, "a rival gap here retires");
    let rival_gap_away = Pending::Rival {
        offer: gap_away,
        upload: upload(&second, at(10)),
    };
    let rival_gap_away = Parts { pending: rival_gap_away, observed: Some(first.version()), ..Parts::EMPTY };
    assert_eq!(asked(rival_gap_away, &here), Asked::Ask { rival: true }, "a rival gap elsewhere");
    assert_eq!(asked(Parts::EMPTY, &here), Asked::Nothing);
    let sent = Parts { pending: Pending::Upload(upload(&first, at(10))), ..Parts::EMPTY };
    assert_eq!(asked(sent, &here), Asked::Nothing, "an upload is not an offer");
    assert_eq!(asked(there(place_at(11)), &elsewhere()), Asked::Nothing, "another book's page");
}

/// An offer of the first record at 50 over a passage and an older mark.
fn waiting() -> Parts<'static> {
    let [first, ..] = history();
    Parts {
        mark: mark(at(5), false),
        passage: Some(passage(at(10))),
        ..offered(offer(&first, place_at(50)))
    }
}
fn ask(parts: Parts<'static>) -> newt_core::hub_rules::Ask<'static> {
    match book(parts).prompt(&WIRE, &settled(at(10)), MODEL, None) {
        Prompt::Ask(ask) => ask,
        other => panic!("{other:?}"),
    }
}
fn retired(parts: Parts<'static>, record: Progress, owed: bool) -> Parts<'static> {
    let pending = Pending::None;
    Parts { observed: parts.observed, mark: mark(record, owed), passage: None, pending }
}

#[test]
fn a_stay_owes_its_place_only_if_the_reader_moved() {
    let parts = waiting();
    let stayed = ask(parts).stay(&settled(at(10))).unwrap();
    assert_eq!(*stayed.parts(), retired(parts, at(10), true), "moved since the mark");
    let here = Parts { mark: mark(at(10), false), ..parts };
    let stayed = ask(here).stay(&settled(at(10))).unwrap();
    assert_eq!(*stayed.parts(), retired(here, at(10), false), "the marked place");
    // A bound model-2 record matches its .nhb mark (counting_model 0) on Stay.
    let bound = Progress { counting_model: progress::COUNTING_MODEL, ..at(10) };
    let owed_here = Parts { mark: mark(at(10), true), ..parts };
    let stayed = ask(owed_here).stay(&settled(bound)).unwrap();
    assert_eq!(*stayed.parts(), retired(owed_here, at(10), true), "bound owed mark stays owed");
    let stayed = ask(here).stay(&settled(bound)).unwrap();
    assert_eq!(*stayed.parts(), retired(here, at(10), false), "bound settled mark stays unowed");
    let kept = ask(parts).stay(&elsewhere()).expect_err("stayed in another book");
    assert_eq!(*kept.parts(), parts);
    assert_eq!(*ask(parts).back().parts(), parts, "back changes nothing");
}

#[test]
fn an_answer_ends_the_upload_and_observes_the_offer() {
    let [first, second, third] = history();
    let rival = |observed: Option<&Sealed>| Parts {
        observed: observed.map(Sealed::version),
        pending: Pending::Rival {
            offer: offer(&second, place_at(50)),
            upload: upload(&second, at(10)),
        },
        ..waiting()
    };
    let after = |observed: Option<&Sealed>| {
        let stayed = ask(rival(observed)).stay(&settled(at(10))).unwrap();
        assert_eq!(stayed.parts().pending, Pending::None);
        stayed.parts().observed.unwrap()
    };
    assert_eq!(after(None), second.version(), "nothing observed");
    assert_eq!(after(Some(&first)), second.version(), "an older observation");
    assert_eq!(after(Some(&third)), third.version(), "a newer observation");
}

#[test]
fn go_moves_only_after_the_found_page_is_settled() {
    let parts = waiting();
    let target = progress::Locator { spine: 3, character: 50 };
    let page = |from: u32, to: Option<u32>| {
        let place = |character| progress::Locator { spine: 3, character };
        Page { start: place(from), end: to.map(place) }
    };
    let go = |lookup| ask(parts).go(&settled(at(10)), lookup);
    let moving = || match go(Lookup::Exact(target)) {
        Go::Move(moving) => {
            assert_eq!(*moving.target(), target);
            moving
        }
        other => panic!("{other:?}"),
    };
    for (record, page) in [(at(40), page(40, Some(60))), (at(50), page(50, None))] {
        let landed = moving().landed(&settled(record), &page).unwrap();
        assert_eq!(*landed.parts(), retired(parts, record, false));
    }
    let refuse = |name: &str, settled: &Settled, page: Page| {
        let kept = moving().landed(settled, &page).expect_err(name);
        assert_eq!(*kept.parts(), parts, "{name}");
    };
    refuse("landed on the page before", &settled(at(30)), page(30, Some(50)));
    refuse("landed on the page after", &settled(at(60)), page(60, Some(80)));
    refuse("landed on a page not settled", &settled(at(10)), page(40, Some(60)));
    refuse("landed in another book", &elsewhere(), page(10, None));
    match go(Lookup::Missing) {
        Go::Missing(change) => assert_eq!(*change.parts(), retired(parts, at(10), true)),
        other => panic!("{other:?}"),
    }
    match go(Lookup::Failed) {
        Go::Kept(kept) => assert_eq!(*kept.parts(), parts, "a failed search"),
        other => panic!("a failed search: {other:?}"),
    }
    match go(Lookup::Approximate(target)) {
        Go::Approximate(near) => assert_eq!(*near.back().parts(), parts),
        other => panic!("an approximate place moved unasked: {other:?}"),
    }
    let Go::Approximate(near) = go(Lookup::Approximate(target)) else { panic!() };
    assert_eq!(*near.target(), target);
    assert_eq!(*near.agree().target(), target);
    let Go::Approximate(near) = go(Lookup::Approximate(target)) else { panic!() };
    let stayed = near.stay(&settled(at(10))).unwrap();
    assert_eq!(*stayed.parts(), retired(parts, at(10), true), "stay at an approximate place");
    let other = ask(parts).go(&elsewhere(), Lookup::Exact(target));
    assert!(matches!(other, Go::Kept(_)), "moved from another book: {other:?}");
}

#[test]
fn sync_prepares_a_place_only_when_one_is_wanted() {
    let press = |parts: Parts<'static>, settled: &Settled, captured: Option<u64>| {
        match book(parts).press(settled, captured.map(place_at)) {
            Press::Refused(kept) => {
                assert_eq!(*kept.parts(), parts);
                None
            }
            Press::Ready(kept) => {
                assert_eq!(*kept.parts(), parts);
                Some(None)
            }
            Press::Save(change) => {
                let expected = Parts { passage: change.parts().passage, ..parts };
                assert_eq!(*change.parts(), expected, "only the passage changes");
                assert_ne!(*change.parts(), parts, "a save of the same record");
                Some(Some(change.parts().passage))
            }
        }
    };
    let (read, still) = (at(10), Progress { forward_pages: 0, ..at(10) });
    let stored = |passage, mark| Parts { passage, mark, ..Parts::EMPTY };
    let fresh = stored(None, mark(at(5), false));
    let bound = Some(passage(read));
    assert_eq!(press(fresh, &settled(read), Some(10)), Some(Some(bound)), "pages read");
    let jumped = Some(Some(Some(passage(still))));
    assert_eq!(press(fresh, &settled(still), Some(10)), jumped, "no page read");
    assert_eq!(press(stored(None, mark(read, false)), &settled(read), Some(10)), Some(None), "the marked place");
    assert_eq!(press(Parts::EMPTY, &settled(still), Some(10)), Some(None), "no mark and no page read");
    let owed = press(stored(None, mark(still, true)), &settled(still), Some(10));
    assert_eq!(owed, Some(Some(Some(passage(still)))), "an owed place");
    assert_eq!(press(stored(bound, mark(at(5), false)), &settled(read), Some(10)), Some(None), "unchanged");
    let older = Some(passage(at(9)));
    assert_eq!(press(stored(older, mark(at(5), false)), &settled(read), Some(10)), Some(Some(bound)));
    assert_eq!(press(stored(older, mark(at(5), false)), &settled(read), None), Some(Some(None)), "no capture");
    assert_eq!(press(stored(older, mark(read, false)), &settled(read), Some(10)), Some(Some(None)));
    assert_eq!(press(stored(older, mark(at(5), false)), &elsewhere(), None), None, "another book's page");
    let notice = ReadingSaveNotice::from_bits(1 << 23);
    let owing = Settled::new(&Facts { notice, ..facts(&read) }).unwrap();
    assert_eq!(press(fresh, &owing, Some(10)), None, "a fold is owed");
}

// One network pass.

/// What a step came to, and the parts it saves.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Did {
    Save(Parts<'static>),
    Clear(Parts<'static>),
    Seal(u32, Option<Hash>),
    Send,
    Done(Ended),
}
fn did(step: Step<'static>) -> Did {
    match step {
        Step::Save(change) => Did::Save(*change.parts()),
        Step::Clear(change) => Did::Clear(*change.parts()),
        Step::Seal(seal) => {
            let plan = seal.plan();
            Did::Seal(plan.revision.get(), plan.predecessor)
        },
        Step::Send(_) => Did::Send,
        Step::Done(ended) => Did::Done(ended),
    }
}
fn newest(record: Progress) -> Option<Newest> {
    Some(Newest::new(record, resume(&record)))
}
fn pass(trust: &Trust, newest: Option<Newest>) -> Pass<'_> {
    Pass::new(trust, BOOK, DEVICE, newest)
}
/// One step of a fresh pass whose newest record is at 10.
fn step(parts: Parts<'static>, live: Option<&Live<'static>>) -> Did {
    let trust = Group::new(1).trust();
    did(pass(&trust, newest(at(10))).step(&WIRE, book(parts), live, no_row))
}
/// `Group::new(1)` needs no row: its records cite genesis or the newest head.
fn no_row(version: u64) -> Option<Hash> {
    panic!("asked for the head of version {version}")
}
fn stopped(verdict: Verdict) -> Did {
    Did::Done(Ended::Stopped(verdict))
}

#[test]
fn every_observation_that_continues_becomes_an_offer() {
    let [first, second, third] = history();
    let seen = |record: &Sealed| Parts { observed: Some(record.version()), ..Parts::EMPTY };
    let saves = |record: &Sealed, gap| {
        Did::Save(Parts {
            observed: Some(record.version()),
            pending: Pending::Offer(Offer { gap, ..offer(record, place_at(50)) }),
            ..Parts::EMPTY
        })
    };
    let live = |record: &Sealed| record.live(50);
    assert_eq!(step(Parts::EMPTY, Some(&live(&first))), saves(&first, false), "new");
    assert_eq!(step(seen(&first), Some(&live(&second))), saves(&second, false), "a successor");
    assert_eq!(step(seen(&first), Some(&live(&third))), saves(&third, true), "a gap");
    assert_eq!(step(seen(&second), Some(&live(&first))), stopped(Verdict::Regression));
    assert_eq!(step(seen(&first), None), stopped(Verdict::Absent));
    let other = Sealed { fill: 9, ..first.clone() };
    assert_eq!(step(seen(&first), Some(&live(&other))), stopped(Verdict::Conflict), "same revision");
    assert_eq!(step(seen(&first), Some(&live(&other.next(2)))), stopped(Verdict::Conflict));
    assert_eq!(step(Parts::EMPTY, None), Did::Done(Ended::Unsent));
}

#[test]
fn a_waiting_offer_is_replaced_and_keeps_its_gap() {
    let [first, second, third] = history();
    let gap = Offer { gap: true, ..offer(&first, place_at(50)) };
    let replaced = |parts: Parts<'static>, live: &Sealed| match step(parts, Some(&live.live(60))) {
        Did::Save(parts) => {
            assert_eq!(parts.observed, Some(live.version()));
            assert_eq!(parts.passage, waiting().passage, "only an answer ends a passage");
            let Pending::Offer(offer) = parts.pending else { panic!("{parts:?}") };
            assert_eq!((offer.version, offer.locator), (live.version(), place_at(60)));
            offer.gap
        }
        other => panic!("{other:?}"),
    };
    assert!(!replaced(waiting(), &second), "a successor is no gap");
    assert!(replaced(waiting(), &third), "a gap");
    let after_gap = Parts { pending: Pending::Offer(gap), ..waiting() };
    assert!(replaced(after_gap, &second), "only an answer ends a gap");
    // Nothing is sent or compared while one waits.
    assert_eq!(step(waiting(), Some(&first.live(50))), Did::Done(Ended::Waiting));
    assert_eq!(step(waiting(), None), Did::Done(Ended::WaitingOld));
    let rival = Pending::Rival { offer: gap, upload: upload(&second, at(10)) };
    let rival = Parts { pending: rival, ..waiting() };
    assert_eq!(step(rival, Some(&third.live(60))), Did::Done(Ended::WaitingOld), "the Hub went past the offer");
    assert_eq!(step(rival, Some(&first.live(50))), Did::Done(Ended::Waiting));
}

#[test]
fn only_the_newest_named_moved_record_is_sealed() {
    let [first, ..] = history();
    let live = first.live(5);
    let ready = |mark: Option<Mark>, passage| Parts {
        observed: Some(first.version()),
        mark,
        passage,
        pending: Pending::None,
    };
    let trust = Group::new(1).trust();
    let with = |newest: Option<Newest>, parts, live: Option<&Live<'static>>| {
        did(pass(&trust, newest).step(&WIRE, book(parts), live, no_row))
    };
    let bound = Some(passage(at(10)));
    let moved = ready(mark(at(5), false), bound);
    let seals = Did::Seal(2, Some(first.digest()));
    let current = Did::Done(Ended::Current);
    // Only a place that needs no sending may end as current.
    let unsent = Did::Done(Ended::Unsent);
    assert_eq!(with(newest(at(10)), moved, Some(&live)), seals);
    let none = Parts { passage: bound, ..Parts::EMPTY };
    assert_eq!(with(newest(at(10)), none, None), Did::Seal(1, None), "the first record");
    assert_eq!(with(None, moved, Some(&live)), unsent, "no record");
    let unnamed = Some(Newest::new(at(10), None));
    assert_eq!(with(unnamed, moved, Some(&live)), unsent, "an unnamed record");
    let unbound = ready(mark(at(5), false), Some(passage(at(9))));
    assert_eq!(with(newest(at(10)), unbound, Some(&live)), unsent, "another record's passage");
    let missing = ready(mark(at(5), false), None);
    assert_eq!(with(newest(at(10)), missing, Some(&live)), unsent, "no passage");
    let still = Progress { forward_pages: 0, ..at(10) };
    let unread = ready(mark(at(5), false), Some(passage(still)));
    assert_eq!(with(newest(still), unread, Some(&live)), seals, "no page read");
    let opened = Parts { passage: Some(passage(still)), ..Parts::EMPTY };
    assert_eq!(with(newest(still), opened, None), current, "no mark and no page read");
    let same = ready(mark(at(10), false), bound);
    assert_eq!(with(newest(at(10)), same, Some(&live)), current, "the marked place");
    let owed = ready(mark(still, true), Some(passage(still)));
    assert_eq!(with(newest(still), owed, Some(&live)), seals, "an owed place");
    let mut last = first.clone();
    (last.revision, last.over) = (u32::MAX.into(), Some([5; 32]));
    let full = Parts { observed: Some(last.version()), ..moved };
    assert_eq!(with(newest(at(10)), full, Some(&last.live(5))), unsent, "no revision is left");
    // A record behind the mark, or unmarked, meets the live one first.
    let offers = |name: &str, newest, mark| match with(newest, ready(mark, bound), Some(&live)) {
        Did::Save(parts) => {
            assert_eq!(parts.pending, Pending::Offer(offer(&first, place_at(5))), "{name}");
            assert_eq!(parts.observed, Some(first.version()), "{name}");
        }
        other => panic!("{name}: {other:?}"),
    };
    offers("no mark", newest(at(10)), None);
    // A later record at an earlier place is the reader going back.
    let earlier = ready(mark(Progress { sequence: 1, ..at(11) }, false), bound);
    assert_eq!(with(newest(at(10)), earlier, Some(&live)), seals, "an earlier place");
    let spine = progress::Locator { spine: 4, character: 1 };
    let chapter = ready(mark(Progress { locator: spine, sequence: 1, ..at(11) }, false), bound);
    assert_eq!(with(newest(at(10)), chapter, Some(&live)), seals, "an earlier chapter");
    offers("an older record", newest(at(10)), mark(Progress { sequence: 99, ..at(5) }, false));
    offers("an older record than a kept place", newest(at(10)), mark(Progress { sequence: 99, ..at(10) }, true));
    offers("a reused sequence", newest(at(10)), mark(Progress { sequence: 80, ..at(5) }, false));
    offers("a record half round", newest(at(10)), mark(Progress { sequence: 80 + (1 << 31), ..at(5) }, false));
    let wrapped = Progress { sequence: 3, ..at(10) };
    let before = mark(Progress { sequence: u32::MAX, ..at(5) }, false);
    let parts = ready(before, Some(passage(wrapped)));
    assert_eq!(with(newest(wrapped), parts, Some(&live)), seals, "a wrapped sequence is later");
}

#[test]
fn only_the_planned_envelope_is_sealed() {
    let [first, second, _] = history();
    let trust = Group::new(1).trust();
    let parts = Parts {
        observed: Some(first.version()),
        mark: mark(at(5), false),
        passage: Some(passage(at(10))),
        pending: Pending::None,
    };
    let seal = || -> Seal<'static> {
        match pass(&trust, newest(at(10))).step(&WIRE, book(parts), Some(&first.live(5)), no_row) {
            Step::Seal(seal) => seal,
            other => panic!("{other:?}"),
        }
    };
    assert_eq!(seal().plan().locator, place_at(10).bytes());
    let sealed = |envelope: &Sealed| {
        seal().sealed(&WIRE, &pass(&trust, None), leak(envelope.bytes())).map(|change| *change.parts())
    };
    let pending = Pending::Upload(upload(&second, at(10)));
    assert_eq!(sealed(&second), Some(Parts { passage: None, pending, ..parts }));
    let head = Group::new(1).heads[1];
    for (name, envelope) in [
        ("another collection", Sealed { collection: [7; 32], ..second.clone() }),
        ("another book", Sealed { book: [7; 16], ..second.clone() }),
        ("another revision", Sealed { revision: 3, ..second.clone() }),
        ("a later epoch", Sealed { epoch: 1, ..second.clone() }),
        ("another predecessor", Sealed { over: Some([7; 32]), ..second.clone() }),
        ("another version", Sealed { binding: binding(0, &head), ..second.clone() }),
        ("another head", Sealed { binding: binding(1, &[7; 32]), ..second.clone() }),
        ("a migration", migration()),
    ] {
        assert_eq!(sealed(&envelope), None, "{name}");
    }
    assert!(seal().sealed(&WIRE, &pass(&trust, None), &[0]).is_none(), "no envelope");
}

/// The second record, sealed over the first and sent at 10.
fn sent() -> Parts<'static> {
    let [first, second, _] = history();
    Parts {
        observed: Some(first.version()),
        mark: mark(at(5), true),
        passage: None,
        pending: Pending::Upload(upload(&second, at(10))),
    }
}

#[test]
fn an_upload_is_confirmed_only_by_the_hub() {
    let [first, second, third] = history();
    let confirmed = |observed: &Sealed| {
        let mark = mark(at(10), false);
        let observed = Some(observed.version());
        Did::Save(Parts { observed, mark, pending: Pending::None, ..sent() })
    };
    assert_eq!(step(sent(), Some(&second.live(10))), confirmed(&second), "it is live");
    assert_eq!(step(sent(), Some(&third.live(70))), confirmed(&second), "its successor is live");
    // A proof this reader saved itself holds whatever the Hub says now.
    let seen = Parts { observed: Some(second.version()), ..sent() };
    let proved = confirmed(&second);
    assert_eq!(step(seen, None), proved, "it was observed");
    assert_eq!(step(seen, Some(&first.live(5))), proved, "it was observed");
    // Over a record this reader observed differently, nothing is confirmed.
    let other = Sealed { fill: 9, ..first.clone() };
    let against = Parts { observed: Some(other.version()), ..sent() };
    assert_eq!(step(against, Some(&second.live(10))), stopped(Verdict::Conflict));
    assert_eq!(step(against, Some(&third.live(70))), Did::Done(Ended::Unsettled), "its successor, against");
    // An observed successor proves it, and one that skips a revision does not.
    let later = Parts { observed: Some(third.version()), ..sent() };
    assert_eq!(step(later, Some(&third.live(70))), confirmed(&third), "its successor was observed");
    let skipped = Sealed { revision: 4, ..third.clone() };
    let later = Parts { observed: Some(skipped.version()), ..sent() };
    assert_eq!(step(later, Some(&skipped.live(70))), Did::Done(Ended::Unsettled), "a skipped revision");
}

#[test]
fn an_upload_is_sent_once_over_the_record_it_was_sealed_on() {
    let [first, second, third] = history();
    let live = first.live(5);
    assert_eq!(step(sent(), Some(&live)), Did::Send);
    let alone = Pending::Upload(upload(&first, at(10)));
    assert_eq!(step(Parts { pending: alone, ..Parts::EMPTY }, None), Did::Send, "the first record");
    let trust = Group::new(1).trust();
    let mut pass = pass(&trust, newest(at(10)));
    let Step::Send(send) = pass.step(&WIRE, book(sent()), Some(&live), no_row) else { panic!("not sent") };
    assert_eq!(send.envelope(), second.bytes());
    let again = pass.sent(send);
    assert_eq!(did(pass.step(&WIRE, again, Some(&live), no_row)), Did::Done(Ended::Unconfirmed));
    // Another upload in the same pass has not been sent.
    let next = Parts {
        observed: Some(second.version()),
        pending: Pending::Upload(upload(&third, at(20))),
        ..sent()
    };
    assert_eq!(did(pass.step(&WIRE, book(next), Some(&second.live(10)), no_row)), Did::Send, "a new upload");
    // Never under another epoch, though one that was sent still settles.
    let rotated = Sealed { epoch: 1, ..second.clone() };
    let epoch = Parts { pending: Pending::Upload(upload(&rotated, at(10))), ..sent() };
    assert_eq!(step(epoch, Some(&live)), Did::Done(Ended::Unsettled), "a later epoch");
    let third = Sealed { revision: 3, ..second.clone() };
    let skips = Parts { pending: Pending::Upload(upload(&third, at(10))), ..sent() };
    assert_eq!(step(skips, Some(&live)), Did::Done(Ended::Unsettled), "a skipped revision");
}

/// Neither confirmed, sent nor cleared, whatever the Hub shows.
#[test]
fn an_upload_of_another_book_or_chain_is_never_settled() {
    let [first, second, _] = history();
    let trust = Group::new(2).trust();
    let heads = Group::new(2).heads;
    let step = |upload: &Sealed, writer, observed: &Sealed, live: Option<&Live<'static>>, row: &dyn Fn(u64) -> Option<Hash>| {
        let upload = Upload { writer, ..self::upload(upload, at(10)) };
        let parts = Parts { observed: Some(observed.version()), pending: Pending::Upload(upload), ..sent() };
        did(Pass::new(&trust, BOOK, DEVICE, newest(at(10))).step(&WIRE, book(parts), live, row))
    };
    let adopted = |version: u64| heads.get(version as usize).copied();
    for (name, upload) in [
        ("another book", Sealed { book: [7; 16], ..second.clone() }),
        ("another writer's head", Sealed { binding: binding(1, &heads[2]), ..second.clone() }),
        ("another newest head", Sealed { binding: binding(2, &heads[1]), ..second.clone() }),
        ("another genesis", Sealed { binding: binding(0, &heads[1]), ..second.clone() }),
        ("a version not adopted", Sealed { binding: binding(3, &heads[2]), ..second.clone() }),
    ] {
        let successor = Sealed { over: Some(upload.digest()), revision: 3, ..second.clone() };
        for writer in [DEVICE, OTHER] {
            let unsettled = |observed: &Sealed, live: Option<&Live<'static>>, shows: &str| {
                let did = step(&upload, writer, observed, live, &adopted);
                assert_eq!(did, Did::Done(Ended::Unsettled), "{name}, {shows}");
            };
            unsettled(&first, Some(&first.live(5)), "over its base");
            unsettled(&first, Some(&successor.live(70)), "its successor is live");
            unsettled(&upload, None, "it was observed");
        }
    }
    let base = first.live(5);
    assert_eq!(step(&second, DEVICE, &first, Some(&base), &adopted), Did::Send, "an older version's");
    let unread = step(&second, DEVICE, &first, Some(&base), &|_| None);
    assert_eq!(unread, Did::Done(Ended::Unsettled), "an unread row");
}

#[test]
fn another_devices_upload_ends_only_where_it_never_landed() {
    let [first, second, _] = history();
    let foreign = Upload { writer: OTHER, ..upload(&second, at(10)) };
    let parts = Parts { pending: Pending::Upload(foreign), ..sent() };
    let cleared = Did::Clear(Parts { pending: Pending::None, ..parts });
    assert_eq!(step(parts, Some(&first.live(5))), cleared);
    let confirmed = step(parts, Some(&second.live(10)));
    assert!(matches!(confirmed, Did::Save(Parts { mark: Some(Mark { owed: false, .. }), .. })), "{confirmed:?}");
    assert_eq!(step(parts, None), stopped(Verdict::Absent), "no record");
}

#[test]
fn a_record_that_took_its_place_is_a_rival_to_answer() {
    let [first, second, third] = history();
    let other = Sealed { fill: 9, ..second.clone() };
    let rival = |record: &Sealed, gap| {
        let offer = Offer { gap, ..offer(record, place_at(70)) };
        let pending = Pending::Rival { offer, upload: upload(&second, at(10)) };
        Did::Save(Parts { pending, ..sent() })
    };
    assert_eq!(step(sent(), Some(&other.live(70))), rival(&other, false), "at its revision");
    let far = other.next(2);
    assert_eq!(step(sent(), Some(&far.live(70))), rival(&far, true), "past it");
    let seen = Parts { observed: Some(other.version()), ..sent() };
    assert_eq!(step(seen, Some(&other.live(70))), Did::Done(Ended::Unsettled), "already observed");
    let regressed = Parts { observed: Some(third.version()), ..sent() };
    assert_eq!(step(regressed, Some(&first.live(70))), stopped(Verdict::Regression));
    assert_eq!(step(sent(), None), stopped(Verdict::Absent));
    let unseen = Parts { observed: None, ..sent() };
    let base = Sealed { fill: 9, ..first.clone() };
    assert_eq!(step(unseen, Some(&base.live(70))), Did::Done(Ended::Unsettled), "another base");
    // A live record before the upload's base proves nothing.
    let far = Parts {
        observed: None,
        pending: Pending::Upload(upload(&third, at(10))),
        ..sent()
    };
    assert_eq!(step(far, Some(&first.live(70))), Did::Done(Ended::Unsettled), "an earlier record");
}

// What may be looked at.

#[test]
fn a_chain_is_trusted_only_from_the_sealed_checkpoint() {
    let mut group = Group::new(2);
    let (chain, heads) = (group.chain(), group.heads.clone());
    let judge = |chain: &Chain, checkpoint: &Checkpoint, row: Option<&Hash>| {
        match Trust::check(chain, checkpoint, row) {
            Trusted::Yes(_) => "yes",
            Trusted::NotYet => "not yet",
            Trusted::Fork => "fork",
            Trusted::Refused => "refused",
        }
    };
    let check = |version, head: &Hash, row: Option<&Hash>| judge(&chain, &checkpoint(version, head), row);
    assert_eq!(check(0, &heads[0], None), "yes");
    assert_eq!(check(1, &heads[1], Some(&heads[1])), "yes");
    assert_eq!(check(2, &heads[2], None), "yes");
    assert_eq!(check(3, &heads[2], Some(&heads[2])), "not yet", "past the chain");
    assert_eq!(check(1, &heads[1], None), "not yet", "an unread row");
    assert_eq!(check(1, &heads[1], Some(&heads[2])), "fork", "another row");
    assert_eq!(check(0, &heads[1], Some(&heads[1])), "fork", "another genesis");
    assert_eq!(check(2, &heads[1], Some(&heads[1])), "fork", "another newest head");
    let good = checkpoint(2, &heads[2]);
    let rotated = Checkpoint { epoch: 1, ..good };
    let other = Checkpoint { collection: [7; 32], ..good };
    assert_eq!(judge(&chain, &rotated, None), "refused", "a rotated checkpoint");
    assert_eq!(judge(&chain, &other, None), "refused", "another collection's checkpoint");
    group.step(roster::Change::freeze);
    assert_eq!(judge(&group.chain(), &good, None), "refused", "a frozen chain");
}

#[test]
fn no_head_is_adopted_against_the_sealed_checkpoint() {
    let mut group = Group::new(1);
    let heads = Group::new(4).heads;
    let (next, forked) = (&heads[2..4], [heads[2], [9; 32]]);
    let chain = group.chain();
    let admits = |version, head: &Hash, next: &[Hash]| checkpoint(version, head).admits(&chain, next);
    for version in 0..=4 {
        assert!(admits(version, &heads[version as usize], next), "the checkpoint at {version}");
    }
    assert!(!admits(2, &[9; 32], next), "another first head");
    assert!(!admits(3, &heads[3], &forked), "another last head");
    assert!(!admits(1, &[9; 32], next), "over another newest head");
    assert!(admits(4, &heads[4], &forked), "a checkpoint not reached yet");
    assert!(admits(u64::MAX, &heads[4], next), "the largest version");
    let good = checkpoint(3, &heads[3]);
    assert!(!Checkpoint { epoch: 1, ..good }.admits(&chain, next), "a rotated checkpoint");
    assert!(!Checkpoint { collection: [7; 32], ..good }.admits(&chain, next), "another collection");
    group.step(roster::Change::freeze);
    assert!(!good.admits(&group.chain(), next), "a frozen chain");
}

#[test]
fn a_records_scope_is_judged_before_its_epoch() {
    let mut group = Group::new(2);
    let heads = group.heads.clone();
    let trust = group.trust();
    let judge_at = |gate: &Gate, bytes: &[u8]| {
        // A row past the trusted chain is not adopted.
        let row = |version: u64| heads.get(version.min(2) as usize).copied();
        match trust.record(&WIRE, gate, &BOOK, bytes, row) {
            Record::Known(_) => "known",
            Record::Rotation => "rotation",
            Record::Refused => "refused",
        }
    };
    let judge = |record: &Sealed| {
        assert!(WIRE.envelope(&record.bytes()).is_some(), "not an envelope");
        judge_at(&gate(), &record.bytes())
    };
    let good = record(1, None);
    assert_eq!(judge(&good), "known");
    for (name, record, rotated) in [
        ("another collection", Sealed { collection: [7; 32], ..good.clone() }, "refused"),
        ("another book", Sealed { book: [7; 16], ..good.clone() }, "refused"),
        ("a later version", Sealed { binding: binding(3, &heads[2]), ..good.clone() }, "rotation"),
        ("another head", Sealed { binding: binding(1, &heads[2]), ..good.clone() }, "rotation"),
        ("a migration", migration(), "rotation"),
    ] {
        assert_eq!(judge(&record), "refused", "{name}");
        assert_eq!(judge(&Sealed { epoch: 1, ..record }), rotated, "{name}, rotated");
    }
    assert_eq!(judge(&Sealed { epoch: 1, ..good.clone() }), "rotation");
    assert_eq!(judge_at(&gate(), &good.bytes()[1..]), "refused", "not an envelope");
    let other = Gate::open(Some(&[7; 32]), &empty_roster()).unwrap();
    assert_eq!(judge_at(&other, &good.bytes()), "refused", "another gate");
}

#[test]
fn a_successors_scope_is_judged_before_its_kind() {
    let mut group = Group::new(2);
    let (chain, head) = (group.chain(), group.heads[2]);
    let judge = |core: &Core| successor(&chain, &signed(&core.body()));
    let next = |kind| Core::next(collection(), head, kind, 3);
    for kind in 1..=7 {
        let expected = if matches!(kind, 1 | 3 | 4) { Successor::Next } else { Successor::Rotation };
        for epoch in [0, 1] {
            let core = Core { epoch, ..next(kind) };
            let expected = if epoch == 0 { expected } else { Successor::Rotation };
            assert_eq!(judge(&core), expected, "kind {kind} epoch {epoch}");
            for (name, core) in [
                ("another collection", Core { collection: [7; 32], ..core }),
                ("another parent", Core { parent: [7; 32], epoch, ..next(kind) }),
                ("the version before", Core { version: 2, epoch, ..next(kind) }),
                ("the version after", Core { version: 4, epoch, ..next(kind) }),
            ] {
                assert_eq!(judge(&core), Successor::Refused, "{name}, kind {kind} epoch {epoch}");
            }
        }
    }
    let bytes = signed(&next(1).body());
    let prefix = 8 + 34 + 34 + 3;
    for end in 0..prefix {
        assert_eq!(successor(&chain, &bytes[..end]), Successor::Refused, "{end} bytes");
    }
    assert_eq!(successor(&chain, &bytes[..prefix]), Successor::Next, "only the prefix is read");
    let mut widest = bytes[..8 + 68].to_vec();
    for number in [1u64, 3, u64::MAX] {
        widest.extend(support::head(0, number));
    }
    assert!(widest.len() <= SUCCESSOR_PREFIX);
    assert_eq!(successor(&chain, &widest), Successor::Rotation, "a huge epoch");
    // Kind 8 is Suite 1 -> Suite 2 atomic upgrade rotation (treated as Rotation).
    let kind8 = [&bytes[..8 + 68], &[8][..], &bytes[8 + 69..]].concat();
    assert_eq!(successor(&chain, &kind8), Successor::Rotation, "kind 8 suite upgrade");
    // Suite 2 canonical Core prefix (`0x8b, 2, 1, 2`) is also accepted.
    let mut suite2_next = bytes.clone();
    suite2_next[4] = 0x8b;
    suite2_next[7] = 2;
    assert_eq!(successor(&chain, &suite2_next), Successor::Next, "suite 2 next");
    for (name, kind) in [("kind 0", &[0][..]), ("kind 9", &[9]), ("a padded kind", &[0x18, 1]), ("no number", &[0x41, 1])] {
        let bytes = [&bytes[..8 + 68], kind, &bytes[8 + 69..]].concat();
        assert_eq!(successor(&chain, &bytes), Successor::Refused, "{name}");
    }
    for at in 0..8 {
        if at == 4 || at == 7 {
            // Byte 4 toggles 0x8a <-> 0x8b (only valid together with byte 7 == 2);
            // test invalid values explicitly instead of flipping into the other suite.
            let mut bytes = bytes.clone();
            bytes[at] ^= 2;
            assert_eq!(successor(&chain, &bytes), Successor::Refused, "byte {at}");
        } else {
            let mut bytes = bytes.clone();
            bytes[at] ^= 1;
            assert_eq!(successor(&chain, &bytes), Successor::Refused, "byte {at}");
        }
    }
}

/// What the card says only chooses the words: Forget always warns.
#[test]
fn the_main_reader_is_the_newest_authority() {
    let of = |newest: &[u8]| MainReader::of(&WIRE, Some(newest), &DEVICE);
    assert_eq!(of(&genesis(1)), MainReader::This);
    assert_eq!(of(&genesis(2)), MainReader::Another);
    let body = Core::next(collection(), collection(), 1, 1).body();
    assert_eq!(of(&body), MainReader::This);
    assert_eq!(MainReader::of(&WIRE, Some(&body), &OTHER), MainReader::Another, "a member");
    for (name, newest) in [("nothing", None), ("bytes not canonical", Some(&body[1..]))] {
        assert_eq!(MainReader::of(&WIRE, newest, &DEVICE), MainReader::Unknown, "{name}");
    }
}

#[test]
fn the_journal_decides_a_pairing() {
    let start = transcript(&collection(), 1, 0, 11);
    let held = sha256(&start);
    let attempt = |attempt: Option<&Hash>, roster: &Roster, held: Option<&Hash>| {
        match pairing(attempt, roster, held) {
            Pairing::None => "none",
            Pairing::Continue => "continue",
            Pairing::Clear(_) => "clear",
            Pairing::Restart(None) => "restart",
            Pairing::Restart(Some(_)) => "clear and restart",
            Pairing::Frozen => "frozen",
        }
    };
    let mut known = Group::new(1);
    let mut joining = Group { file: Memory::new([None; 2], roster::FILE_BYTES), heads: vec![] };
    let other = transcript(&collection(), 1, 0, 12);
    for group in [&mut known, &mut joining] {
        let before = group.roster();
        assert_eq!(attempt(None, &before, None), "none");
        assert_eq!(attempt(Some(&held), &before, None), "restart", "nothing is held");
        assert_eq!(attempt(Some(&held), &before, Some(&held)), "restart", "no step is held");
        group.step(|from| roster::Change::join(&WIRE, from, &start));
        let after = group.roster();
        assert_eq!(attempt(Some(&held), &after, Some(&held)), "continue");
        for (name, held_now) in [("another attempt", Some([7; 32])), ("an unread transcript", None)] {
            assert_eq!(attempt(Some(&held), &after, held_now.as_ref()), "clear and restart", "{name}");
        }
        assert_eq!(attempt(None, &after, Some(&held)), "clear", "the journal no longer waits");
        // The change a restart carries leaves the chain free to join again.
        group.step(|from| match pairing(Some(&sha256(&other)), from, Some(&held)) {
            Pairing::Restart(clear) => clear,
            _ => panic!("no restart"),
        });
        assert_eq!(group.roster(), before);
        group.step(|from| roster::Change::join(&WIRE, from, &other));
        assert_eq!(attempt(Some(&sha256(&other)), &group.roster(), Some(&sha256(&other))), "continue");
    }
    known.step(roster::Change::settle);
    let wrap = support::wrap(1, 2);
    let mut core = Core::next(collection(), known.heads[1], 1, 2);
    core.commitments = vec![(1, 2, sha256(&wrap))];
    let successor = signed(&core.body());
    known.step(|from| roster::Change::stage(&WIRE, from, leak(successor), leak_wraps(wrap)));
    assert_eq!(attempt(Some(&held), &known.roster(), None), "restart", "a staged step");
    assert_eq!(attempt(None, &known.roster(), None), "none", "a staged step");
    known.step(roster::Change::freeze);
    assert_eq!(attempt(Some(&held), &known.roster(), None), "frozen");
    assert_eq!(attempt(None, &known.roster(), None), "none", "frozen with nothing awaited");
}
fn leak_wraps(wrap: Vec<u8>) -> &'static [&'static [u8]] {
    Box::leak(Box::new([leak(wrap)]))
}

#[test]
fn a_page_ends_where_the_next_page_or_chapter_begins() {
    let start = |character| progress::Locator { spine: 3, character };
    // Page n of the chapter starts at 10 * n; 300 pages, so 128 starts a segment.
    let shown = |page, count, next_text| Page::shown(start(page * 10), page, count, next_text, |n| n * 10);
    let end = |page: Option<Page>| page.expect("a known end").end;
    for page in [126, 127, 128] {
        assert_eq!(end(shown(page, 300, Some(4))), Some(start((page + 1) * 10)), "page {page}");
    }
    let next = progress::Locator { spine: 4, character: 0 };
    assert_eq!(end(shown(299, 300, Some(4))), Some(next), "a chapter's last page");
    assert_eq!(end(shown(299, 300, None)), None, "the book's last page");
    let unknown = Page::shown(start(1260), 126, 300, Some(4), |_| 0);
    assert!(unknown.is_none(), "a 0 that means no page became an end: {unknown:?}");
}

#[test]
fn a_settled_place_is_written_as_a_locator_this_reader_reads_back() {
    assert_eq!(hub_reading::TEXT_MODEL, u64::from(progress::COUNTING_MODEL), "Hub send uses model 2");
    let edges = [0, 23, 24, 0xff, 0x100, 0xffff, 0x1_0000, u32::MAX];
    for spine in edges {
        for character in edges {
            let record = Progress {
                counting_model: progress::COUNTING_MODEL,
                locator: progress::Locator { spine, character },
                ..at(0)
            };
            let mut out = [0; hub_reading::LOCATOR];
            let locator = hub_reading::locator(&settled(record), &mut out).expect("a canonical locator");
            let place = HubWire.locator(locator.bytes());
            let want = Place { text_model: hub_reading::TEXT_MODEL, spine: spine.into(), offset: character.into() };
            assert_eq!(place, Some(want), "spine {spine}, character {character}");
        }
        // Unbound chapter start (model 0, character 0) is exact under model 2.
        let zero = Progress { counting_model: 0, locator: progress::Locator { spine, character: 0 }, ..at(0) };
        let mut out = [0; hub_reading::LOCATOR];
        let locator = hub_reading::locator(&settled(zero), &mut out).expect("unbound chapter start encodes model 2");
        assert_eq!(
            HubWire.locator(locator.bytes()),
            Some(Place { text_model: hub_reading::TEXT_MODEL, spine: spine.into(), offset: 0 }),
            "unbound zero at spine {spine}"
        );
    }
    // Unbound non-zero and foreign-model records send nothing.
    for (label, model, character) in [
        ("unbound non-zero", 0, 1),
        ("unbound mid-chapter", 0, 23),
        ("model-1 chapter start", 1, 0),
        ("model-1 non-zero", 1, 10),
        ("future model chapter start", progress::COUNTING_MODEL + 1, 0),
        ("future model non-zero", progress::COUNTING_MODEL + 1, 10),
    ] {
        let record = Progress {
            counting_model: model,
            locator: progress::Locator { spine: 3, character },
            ..at(0)
        };
        let mut out = [0; hub_reading::LOCATOR];
        assert!(hub_reading::locator(&settled(record), &mut out).is_none(), "{label} must send nothing");
    }
}
