// SPDX-License-Identifier: MIT
//! A sitting over one book's record: a turn of the network pass, and the
//! reading boot's answers, in one loan that navigation and a draw destroy.
use super::*;
use newt_core::hub_desk::{Answered, Asked, BUCKET, BookRoom, Cipher, Desk, Prompted, Records, Turn};
use newt_hub_protocol::roster::VerifiedRoster;
use newt_native_storage::hub_loan::{self, NETWORK, Network, READING, ROSTER};
use newt_native_storage::hub_records::CardRecords;
use newt_sdk_heap::{lent_size, with_lent};
use support::STATE;

/// A card, and one lent frame that comes back white.
struct Reader {
    card: boot::Card,
    group: Group,
    stored: Stored,
    /// Locators by the envelope's digest. One that is missing does not open.
    opens: Vec<(Hash, Locator<'static>)>,
    /// Bytes missing from a locator that opened.
    cut: usize,
    /// The envelope after a turn, and what may be sealed.
    sealed: Option<Sealed>,
    /// Expected locator bytes passed to `Cipher::seal` (defaults to `place_at(10)`).
    expected_locator: Option<Vec<u8>>,
    out: [u8; Envelope::MAX],
}

struct Keys<'k> {
    opens: &'k [(Hash, Locator<'static>)],
    cut: usize,
    sealed: Option<&'k Sealed>,
    expected_locator: Option<&'k [u8]>,
}
impl Cipher for Keys<'_> {
    fn open<'b>(&mut self, envelope: &[u8], bucket: &'b mut [u8; 512]) -> Option<&'b [u8]> {
        // Plain text may be there although the envelope did not open.
        bucket.fill(0x5a);
        let digest = sha256(envelope);
        let (_, locator) = self.opens.iter().find(|(opens, _)| *opens == digest)?;
        let out = &mut bucket[..locator.bytes().len() - self.cut];
        out.copy_from_slice(&locator.bytes()[..out.len()]);
        Some(out)
    }
    fn seal(&mut self, plan: &Plan<'_>, out: &mut [u8; Envelope::MAX]) -> Option<usize> {
        let sealed = self.sealed?;
        assert_eq!(plan.locator, self.expected_locator.unwrap_or_else(|| place_at(10).bytes()));
        assert_eq!(u64::from(plan.revision.get()), sealed.revision);
        let bytes = sealed.bytes();
        out[..bytes.len()].copy_from_slice(&bytes);
        Some(bytes.len())
    }
}

impl Reader {
    fn new(parts: Parts<'static>) -> Self {
        let mut group = Group::new(1);
        let mut card = boot::Card::new();
        let mut file = hub_records::RecordFile::roster(&mut card.fat, &mut card.facts, STATE).unwrap();
        let roster = |file: &mut _| match roster::read(file, &WIRE, &collection(), &mut Work {
            part: &mut [0; PART], sector: &mut [0; SECTOR],
        }) {
            roster::Read::Roster(stored) => stored,
            other => panic!("{other:?}"),
        };
        let genesis = genesis(1);
        let (heads, body) = (group.heads.clone(), Core::next(collection(), group.heads[0], 1, 1).body());
        let stored = roster(&mut file);
        let change = roster::Change::begin(&WIRE, stored.roster(), &genesis).unwrap();
        assert!(matches!(roster::save::<_, HubWire>(&mut file, &stored, &change, &mut [0; SECTOR]), Saved::Saved(_)));
        let stored = roster(&mut file);
        let change = roster::Change::adopt(&WIRE, stored.roster(), &heads[1..], &body).unwrap();
        assert!(matches!(roster::save::<_, HubWire>(&mut file, &stored, &change, &mut [0; SECTOR]), Saved::Saved(_)));
        let stored = roster(&mut file);
        drop(file);
        group.heads = heads;
        let mut reader = Self {
            card, group, stored, opens: vec![], cut: 0, sealed: None, expected_locator: None, out: [0; Envelope::MAX],
        };
        if parts != Parts::EMPTY {
            reader.put(parts);
        }
        reader
    }
    /// Save `parts` over what the card holds.
    fn put(&mut self, parts: Parts<'static>) {
        let mut file = self.file();
        let (mut prefix, mut sector) = ([0; PREFIX], [0; SECTOR]);
        let base = match hub_book_state::read(&mut file, &WIRE, &owner(), &mut prefix, &mut sector) {
            hub_book_state::Read::Empty(base) | hub_book_state::Read::Ours(_, base) => base,
            other => panic!("{other:?}"),
        };
        let state = BookState::new(owner(), parts).unwrap();
        assert!(matches!(hub_book_state::save::<_, HubWire>(&mut file, base, &state, &mut sector), Saved::Saved(_)));
    }
    fn file(&mut self) -> hub_records::RecordFile<'_, card::Card> {
        hub_records::RecordFile::book(&mut self.card.fat, &mut self.card.facts, STATE, &DIGEST).unwrap()
    }
    /// What a cold boot reads.
    fn parts(&mut self) -> Parts<'static> {
        self.card.model.faults.clear();
        self.card.boot();
        let prefix = Box::leak(Box::new([0; PREFIX]));
        match hub_book_state::read(&mut self.file(), &WIRE, &owner(), prefix, &mut [0; SECTOR]) {
            hub_book_state::Read::Ours(state, _) => *state.parts(),
            hub_book_state::Read::Empty(_) => Parts::EMPTY,
            other => panic!("{other:?}"),
        }
    }
    /// `sit` over the card. No room is lent yet.
    fn desk<T>(&mut self, sit: impl FnOnce(&mut Desk<'_, HubWire, CardRecords<'_, card::Card>>) -> T) -> T {
        let mut sector = [0; SECTOR];
        let mut records = CardRecords {
            native: &mut self.card.fat,
            facts: &mut self.card.facts,
            state: STATE,
            digest: &DIGEST,
            roster: Some((&self.stored, &mut sector)),
        };
        sit(&mut Desk { wire: &WIRE, gate: &gate(), digest: &DIGEST, records: &mut records })
    }
    /// `sit` in the network boot's loan, which comes back wiped.
    fn network<T>(
        &mut self,
        sit: impl FnOnce(&mut Desk<'_, HubWire, CardRecords<'_, card::Card>>, &mut Network<'_>) -> T,
    ) -> T {
        let mut frame = vec![0xff; newt_core::frame::FRAME_BYTES];
        let result = self.desk(|desk| hub_loan::network(&mut frame, |room| sit(desk, room)));
        assert!(frame.iter().all(|byte| *byte == 0), "the network loan was not wiped");
        result.unwrap()
    }
    /// One sitting in the reading boot's loan, which comes back wiped.
    fn reading<T>(
        &mut self,
        sit: impl FnOnce(&mut Desk<'_, HubWire, CardRecords<'_, card::Card>>, BookRoom<'_>) -> T,
    ) -> T {
        let mut frame = vec![0xff; newt_core::frame::FRAME_BYTES];
        let result = self.desk(|desk| hub_loan::reading(&mut frame, |mut room| {
            let result = sit(desk, room.book.lend());
            assert!(*room.book.prefix == [0; PREFIX] && *room.book.sector == [0; SECTOR], "a sitting was not wiped");
            result
        }));
        assert!(frame.iter().all(|byte| *byte == 0), "the reading loan was not wiped");
        result.unwrap()
    }
    fn turn(&mut self, pass: &mut Pass<'_>, live: Option<&Sealed>) -> Turn {
        let (opens, cut, sealed, expected_locator) =
            (self.opens.clone(), self.cut, self.sealed.clone(), self.expected_locator.clone());
        let live = live.map(Sealed::bytes);
        let (turn, out) = self.network(|desk, room| {
            let mut keys = Keys {
                opens: &opens,
                cut,
                sealed: sealed.as_ref(),
                expected_locator: expected_locator.as_deref(),
            };
            let turn = desk.turn(pass, live.as_deref(), &mut keys, room.turn.lend(), hub_loan::SittingBody(room.body));
            let out = left(&turn, room);
            (turn, out)
        });
        self.out = out;
        turn
    }
    fn prompt(&mut self, settled: &Settled) -> Prompted {
        self.prompt_on(settled, None)
    }
    fn prompt_on(&mut self, settled: &Settled, shown: Option<&Page>) -> Prompted {
        self.reading(|desk, room| desk.prompt(settled, MODEL, shown, room))
    }
    fn landed(&mut self, settled: &Settled, asked: &Asked, target: u32, page: Page) -> Answered {
        let target = progress::Locator { spine: 3, character: target };
        self.reading(|desk, room| desk.landed(settled, MODEL, asked, target, &page, room))
    }
}
/// The envelope after a turn. Only that of a send is left, and nothing else.
fn left(turn: &Turn, room: &Network<'_>) -> [u8; Envelope::MAX] {
    let left = match *turn { Turn::Send { length, .. } => length, _ => 0 };
    if matches!(turn, Turn::Send { .. }) {
        assert!(room.body.iter().all(|byte| *byte == 0), "{turn:?} left the sitting");
    }
    let room = &room.turn;
    assert!(*room.book.prefix == [0; PREFIX], "{turn:?} left the record");
    assert!(*room.book.sector == [0; SECTOR], "{turn:?} left a sector");
    assert!(*room.bucket == [0; BUCKET], "{turn:?} left the opened record");
    assert!(room.envelope[left..].iter().all(|byte| *byte == 0), "{turn:?} left an envelope");
    *room.envelope
}
/// What the reader is asked about the first record, at 50.
fn asked() -> Asked {
    let [first, ..] = history();
    Asked { offer: first.digest(), place: WIRE.locator(place_at(50).bytes()), rival: false, gap: false }
}
fn page(start: u32, end: u32) -> Page {
    let at = |character| progress::Locator { spine: 3, character };
    Page { start: at(start), end: Some(at(end)) }
}
const SAVED: Answered = Answered::Saved(Saved::Saved(()));

#[test]
fn a_turn_sends_only_the_envelope_it_saved() {
    let [first, ..] = history();
    let trust = Group::new(1).trust();
    let prepared = Parts { passage: Some(passage(at(10))), ..Parts::EMPTY };
    let mut reader = Reader::new(prepared);
    reader.sealed = Some(first.clone());
    let mut pass = pass(&trust, newest(at(10)));
    let length = first.bytes().len();
    assert_eq!(reader.turn(&mut pass, None), Turn::Send { length, base: None });
    assert_eq!(reader.out[..length], first.bytes(), "not the sealed envelope");
    assert_eq!(reader.parts(), Parts { pending: Pending::Upload(upload(&first, at(10))), ..Parts::EMPTY });
    // The Hub has it: the same pass settles it, whatever the send answered.
    reader.opens = vec![(first.digest(), place_at(10))];
    assert_eq!(reader.turn(&mut pass, Some(&first)), Turn::Done(Ended::Current));
    let settled = Parts { observed: Some(first.version()), mark: mark(at(10), false), ..Parts::EMPTY };
    assert_eq!(reader.parts(), settled);
    // A save that did not hold, at every card call, sends nothing. Bytes that
    // were written but not synced may stand: that is never called unsaved.
    for (ops, least) in [(&[Op::Write, Op::Sync][..], 5), (&[Op::Sync], 1)] {
        let mut faults = 0;
        for call in 1.. {
            let mut reader = Reader::new(prepared);
            reader.sealed = Some(first.clone());
            for op in ops {
                reader.card.model.faults.push(Fault::new(*op, call, u32::MAX, Effect::Errno("EIO"), 0));
            }
            let turn = reader.turn(&mut super::pass(&trust, newest(at(10))), None);
            if turn == (Turn::Send { length, base: None }) { break; }
            assert_eq!(turn, Turn::Unsaved(Saved::Unconfirmed), "call {call} of {ops:?}");
            faults += 1;
        }
        assert!(faults >= least, "{faults} faults of {ops:?}");
    }
    // A card that let the turn read, then write nothing, is told apart.
    for (call, ended) in [(1, Turn::Unread), (2, Turn::Unread), (3, Turn::Unsaved(Saved::NotSaved))] {
        let mut reader = Reader::new(prepared);
        reader.sealed = Some(first.clone());
        reader.card.model.faults.push(Fault::new(Op::Open, call, 1, Effect::Errno("EIO"), 0));
        assert_eq!(reader.turn(&mut super::pass(&trust, newest(at(10))), None), ended);
        assert_eq!(reader.parts(), prepared);
    }
    // Nothing sealed, or not what was planned.
    let mut reader = Reader::new(prepared);
    assert_eq!(reader.turn(&mut super::pass(&trust, newest(at(10))), None), Turn::Unsealed);
    reader.sealed = Some(Sealed { book: [9; 16], ..first });
    assert_eq!(reader.turn(&mut super::pass(&trust, newest(at(10))), None), Turn::Unsealed);
    assert_eq!(reader.parts(), prepared);
}

/// A record that is another file at every reading but the first.
struct Swapped<'r> {
    first: CardRecords<'r, card::Card>,
    then: CardRecords<'r, card::Card>,
    reads: usize,
}
impl Records for Swapped<'_> {
    fn book(&mut self) -> Option<impl newt_core::hub_slots::SlotFile> {
        self.reads += 1;
        if self.reads == 1 { self.first.book() } else { self.then.book() }
    }
    fn row(&mut self, version: u64) -> Option<Hash> {
        self.first.row(version)
    }
}

#[test]
fn a_turn_reads_again_after_the_cipher() {
    let [first, ..] = history();
    let trust = Group::new(1).trust();
    let length = first.bytes().len();
    let sealing = Parts { passage: Some(passage(at(10))), ..Parts::EMPTY };
    // The cipher ran with no record in memory. What it sealed is saved, and
    // sent, only over a record that still asks for exactly that.
    let moved = Parts { passage: Some(Passage { locator: place_at(50), ..passage(at(10)) }), ..Parts::EMPTY };
    let later = Parts { passage: Some(passage(Progress { sequence: 99, ..at(10) })), ..Parts::EMPTY };
    let other = Sealed { fill: 7, ..first.clone() };
    let uploading = |sealed: &Sealed| Parts { pending: Pending::Upload(upload(sealed, at(10))), ..Parts::EMPTY };
    let send = || Turn::Send { length, base: None };
    for (name, then, ended) in [
        ("the same", sealing, send()),
        ("another place", moved, Turn::Unsealed),
        ("another record", later, Turn::Done(Ended::Unsent)),
        ("no place", Parts::EMPTY, Turn::Done(Ended::Unsent)),
        ("another upload", uploading(&other), Turn::Unsealed),
        ("the same upload, not sealed by this turn", uploading(&first), Turn::Unsealed),
        ("an offer", waiting(), Turn::Done(Ended::WaitingOld)),
    ] {
        let (mut reader, mut second) = (Reader::new(sealing), Reader::new(then));
        let (mut sector, mut spare) = ([0; SECTOR], [0; SECTOR]);
        let mut records = Swapped {
            first: CardRecords { native: &mut reader.card.fat, facts: &mut reader.card.facts, state: STATE,
                digest: &DIGEST, roster: Some((&reader.stored, &mut sector)) },
            then: CardRecords { native: &mut second.card.fat, facts: &mut second.card.facts, state: STATE,
                digest: &DIGEST, roster: Some((&second.stored, &mut spare)) },
            reads: 0,
        };
        let mut pass = pass(&trust, newest(at(10)));
        let mut frame = vec![0xff; newt_core::frame::FRAME_BYTES];
        let mut keys = Keys { opens: &[], cut: 0, sealed: Some(&first), expected_locator: None };
        let (turn, out) = hub_loan::network(&mut frame, |room| {
            let turn = Desk { wire: &WIRE, gate: &gate(), digest: &DIGEST, records: &mut records }
                .turn(&mut pass, None, &mut keys, room.turn.lend(), hub_loan::SittingBody(room.body));
            let out = left(&turn, room);
            (turn, out)
        }).unwrap();
        assert_eq!(turn, ended, "{name}");
        assert_eq!(reader.parts(), sealing, "{name}: the first record");
        let sent = ended == send();
        assert_eq!(second.parts(), if sent { uploading(&first) } else { then }, "{name}: the second record");
        if sent { assert_eq!(out[..length], first.bytes(), "{name}: the envelope"); }
        // A refused upload was not offered to the Hub: the pass sends it next.
        if let Pending::Upload(upload) = then.pending {
            assert_eq!(second.turn(&mut pass, None), send(), "{name}: counted as sent");
            assert_eq!(second.out[..length], *upload.envelope.bytes(), "{name}: sent");
        }
    }
}

#[test]
fn a_saved_upload_is_sent_once_as_it_is() {
    let [first, second, _] = history();
    let trust = Group::new(1).trust();
    let mut reader = Reader::new(sent());
    reader.opens = vec![(first.digest(), place_at(5))];
    let mut pass = pass(&trust, newest(at(10)));
    let length = second.bytes().len();
    let send = Turn::Send { length, base: NonZeroU32::new(1) };
    assert_eq!(reader.turn(&mut pass, Some(&first)), send);
    assert_eq!(reader.out[..length], second.bytes());
    assert_eq!(reader.turn(&mut pass, Some(&first)), Turn::Done(Ended::Unconfirmed), "sent twice");
    assert_eq!(reader.parts(), sent());
}

/// A moved card, with the place pressed beside the other reader's upload.
fn moved() -> Parts<'static> {
    let [_, second, _] = history();
    let foreign = Upload { writer: OTHER, ..upload(&second, at(10)) };
    Parts { passage: Some(passage(at(10))), pending: Pending::Upload(foreign), ..sent() }
}
/// It, and this reader's own upload: that differs from the one it ends.
fn moved_reader() -> (Reader, Sealed) {
    let [first, second, _] = history();
    let own = Sealed { fill: 9, ..second.clone() };
    let mut reader = Reader::new(moved());
    reader.opens = vec![(first.digest(), place_at(5)), (second.digest(), place_at(10)), (own.digest(), place_at(10))];
    reader.sealed = Some(own.clone());
    (reader, own)
}

#[test]
fn another_devices_upload_ends_and_the_hub_is_read_again() {
    let [first, second, _] = history();
    let trust = Group::new(1).trust();
    let cleared = Parts { pending: Pending::None, ..moved() };
    let moved = || moved_reader().0;
    let send = || Turn::Send { length: second.bytes().len(), base: NonZeroU32::new(1) };
    // The ordinary case: one pass.
    let mut reader = moved();
    let mut one = pass(&trust, newest(at(10)));
    assert_eq!(reader.turn(&mut one, Some(&first)), Turn::Again);
    assert_eq!(reader.parts(), cleared, "more was saved over a reply that is old");
    assert_eq!(reader.turn(&mut one, Some(&first)), send());
    // A cut after the save: the next pass sends the same place.
    let mut reader = moved();
    assert_eq!(reader.turn(&mut pass(&trust, newest(at(10))), Some(&first)), Turn::Again);
    reader.card.boot();
    assert_eq!(reader.turn(&mut pass(&trust, newest(at(10))), Some(&first)), send());
    // The reply was old and that upload is live: it is asked about, not sent over.
    let mut reader = moved();
    let mut one = pass(&trust, newest(at(10)));
    assert_eq!(reader.turn(&mut one, Some(&first)), Turn::Again);
    assert_eq!(reader.turn(&mut one, Some(&second)), Turn::Done(Ended::Waiting));
    assert!(matches!(reader.parts().pending, Pending::Offer(_)));
    // An end that did not hold is not a turn to go on from, and not the pass's one.
    let mut reader = moved();
    reader.card.model.faults.push(Fault::new(Op::Sync, 1, u32::MAX, Effect::Errno("EIO"), 0));
    let mut one = pass(&trust, newest(at(10)));
    assert_eq!(reader.turn(&mut one, Some(&first)), Turn::Unsaved(Saved::Unconfirmed));
    reader.card.boot();
    reader.card.model.faults.clear();
    assert_eq!(reader.turn(&mut one, Some(&first)), Turn::Again, "the end that did not hold was counted");
}

#[test]
fn the_hub_is_read_again_once_in_a_pass() {
    let [first, second, _] = history();
    let trust = Group::new(1).trust();
    let send = || Turn::Send { length: second.bytes().len(), base: NonZeroU32::new(1) };
    let next = || pass(&trust, newest(at(10)));
    // Another reader's upload once more in the pass: it stays, and so another
    // pass is owed. That one needs nothing special.
    let (mut reader, _) = moved_reader();
    let mut one = next();
    assert_eq!(reader.turn(&mut one, Some(&first)), Turn::Again);
    reader.put(moved());
    assert_eq!(reader.turn(&mut one, Some(&first)), Turn::Done(Ended::Unsettled), "a second read");
    assert_eq!(reader.turn(&mut one, Some(&first)), Turn::Done(Ended::Unsettled), "a later turn");
    assert_eq!(reader.parts(), moved(), "the end is not on the card");
    let mut one = next();
    assert_eq!(reader.turn(&mut one, Some(&first)), Turn::Again);
    assert_eq!(reader.turn(&mut one, Some(&first)), send());
    // Every reply of the pass is old: the upload is sent, and not seen.
    let (mut reader, own) = moved_reader();
    let mut one = next();
    assert_eq!(reader.turn(&mut one, Some(&first)), Turn::Again);
    assert_eq!(reader.turn(&mut one, Some(&first)), send());
    assert_eq!(reader.turn(&mut one, Some(&first)), Turn::Done(Ended::Unconfirmed));
    let Pending::Upload(owed) = reader.parts().pending else { panic!("the upload is not on the card") };
    assert_eq!(sha256(owed.envelope.bytes()), own.digest());
    // The next pass sees it landed, or asks about the one that did.
    assert_eq!(reader.turn(&mut next(), Some(&own)), Turn::Done(Ended::Current));
    let mark = reader.parts().mark.expect("a mark");
    assert!(!mark.owed && reader.parts().pending == Pending::None);
    let (mut reader, _) = moved_reader();
    let mut one = next();
    assert_eq!(reader.turn(&mut one, Some(&first)), Turn::Again);
    assert_eq!(reader.turn(&mut one, Some(&first)), send());
    assert_eq!(reader.turn(&mut one, Some(&first)), Turn::Done(Ended::Unconfirmed));
    assert_eq!(reader.turn(&mut next(), Some(&second)), Turn::Done(Ended::Waiting));
}

#[test]
fn a_turn_uses_only_a_record_that_opened() {
    let [first, ..] = history();
    let trust = Group::new(1).trust();
    let mut reader = Reader::new(Parts::EMPTY);
    let turn = |reader: &mut Reader, live: &Sealed| reader.turn(&mut pass(&trust, newest(at(10))), Some(live));
    assert_eq!(turn(&mut reader, &first), Turn::Refused, "it did not open");
    let other = Sealed { book: [9; 16], ..first.clone() };
    let epoch = Sealed { epoch: 1, ..first.clone() };
    // Writers that no adopted head vouches for.
    let gone = Sealed { binding: binding(0, &[9; 32]), ..first.clone() };
    let all = [&first, &other, &epoch, &gone];
    reader.opens = all.map(|sealed| (sealed.digest(), place_at(50))).to_vec();
    assert_eq!(turn(&mut reader, &other), Turn::Refused, "another book's");
    assert_eq!(turn(&mut reader, &gone), Turn::Refused, "an unknown writer's");
    assert_eq!(turn(&mut reader, &epoch), Turn::Rotation);
    reader.cut = 1;
    assert_eq!(turn(&mut reader, &first), Turn::Refused, "a locator cut short");
    reader.cut = 0;
    assert_eq!(reader.parts(), Parts::EMPTY);
    assert_eq!(turn(&mut reader, &first), Turn::Done(Ended::Waiting));
    assert_eq!(reader.parts(), offered(offer(&first, place_at(50))));
}

#[test]
fn a_heads_row_comes_from_the_roster_that_was_read() {
    let mut reader = Reader::new(Parts::EMPTY);
    let heads = reader.group.heads.clone();
    reader.desk(|desk| {
        assert_eq!(desk.records.row(1), Some(heads[1]));
        assert_eq!(desk.records.row(2), None, "a version past the newest");
        assert_eq!(desk.records.row(257), None, "a version that wraps");
    });
}

#[test]
fn go_ends_exactly_the_offer_it_was_asked_about() {
    let [first, second, _] = history();
    let mut reader = Reader::new(waiting());
    assert_eq!(reader.prompt(&settled(at(10))), Prompted::Ask(asked()));
    // Navigation destroyed the loan; the place is drawn and saved. The saved
    // place is the offer's own, so nothing is left to ask.
    let there = settled(at(50));
    assert_eq!(reader.landed(&there, &Asked { offer: second.digest(), ..asked() }, 50, page(50, 90)), Answered::Refused, "another offer");
    assert_eq!(reader.landed(&elsewhere(), &asked(), 50, page(50, 90)), Answered::Refused);
    assert_eq!(reader.parts(), waiting());
    assert_eq!(reader.landed(&there, &asked(), 50, page(50, 90)), SAVED);
    assert_eq!(reader.parts(), retired(waiting(), at(50), false));
    assert_eq!(reader.landed(&there, &asked(), 50, page(50, 90)), Answered::Refused, "answered twice");
    // A target inside the landed page (gap or not) is retired only by a page holding it.
    let gap = offered(Offer { gap: true, ..offer(&first, place_at(50)) });
    for parts in [waiting(), gap] {
        let asked = Asked { gap: parts == gap, ..asked() };
        let mut reader = Reader::new(parts);
        let there = settled(at(40));
        assert_eq!(reader.landed(&there, &asked, 50, page(60, 90)), Answered::Refused, "another page");
        assert_eq!(reader.parts(), parts);
        assert_eq!(reader.landed(&there, &asked, 50, page(40, 90)), SAVED);
        assert_eq!(reader.parts(), retired(parts, at(40), false));
    }
    // Foreign-model offers (e.g. model 1) never land via Go, even if target and page match.
    let foreign_loc = located(1, 3, 50);
    let foreign_parts = offered(offer(&first, foreign_loc));
    let foreign_asked = Asked { place: WIRE.locator(foreign_loc.bytes()), ..asked() };
    let mut reader = Reader::new(foreign_parts);
    assert_eq!(reader.landed(&there, &foreign_asked, 50, page(50, 90)), Answered::Refused, "foreign model cannot land");
    assert_eq!(reader.parts(), foreign_parts);
    // Unconfirmed is said, and a cold boot finds the old offer or its end.
    let mut reader = Reader::new(waiting());
    reader.card.model.faults.push(Fault::new(Op::Sync, 1, u32::MAX, Effect::Errno("EIO"), 0));
    assert_eq!(reader.landed(&there, &asked(), 50, page(50, 90)), Answered::Saved(Saved::Unconfirmed));
}

#[test]
fn stay_answers_only_the_offer_it_was_asked_about() {
    let [_, second, _] = history();
    let mut reader = Reader::new(waiting());
    let mut stay = |settled: &Settled, asked: Asked| {
        let answered = reader.reading(|desk, room| desk.stay(settled, MODEL, &asked, room));
        (answered, reader.parts())
    };
    for (name, other) in [
        ("another offer", Asked { offer: second.digest(), ..asked() }),
        ("another place", Asked { place: None, ..asked() }),
        ("a rival", Asked { rival: true, ..asked() }),
        ("a gap", Asked { gap: true, ..asked() }),
    ] {
        assert_eq!(stay(&settled(at(10)), other), (Answered::Refused, waiting()), "{name}");
    }
    assert_eq!(stay(&elsewhere(), asked()), (Answered::Refused, waiting()));
    assert_eq!(stay(&settled(at(10)), asked()), (SAVED, retired(waiting(), at(10), true)));
}

#[test]
fn a_prompt_retires_an_offer_of_the_shown_place() {
    let mut reader = Reader::new(waiting());
    assert_eq!(reader.prompt(&elsewhere()), Prompted::Nothing);
    assert_eq!(reader.parts(), waiting());
    assert_eq!(reader.prompt(&settled(at(50))), Prompted::Retired(Saved::Saved(())));
    assert_eq!(reader.parts(), retired(waiting(), at(50), false));
    assert_eq!(reader.prompt(&settled(at(50))), Prompted::Nothing);
}

#[test]
fn a_prompt_retires_an_offer_inside_the_shown_page_but_asks_at_page_end() {
    let [first, _, _] = history();
    // Place 50 falls strictly inside the shown page [40, 90) -> retired silently,
    // recording observed + mark(at(40), owed=false) the same way Go::landed does.
    let mut reader = Reader::new(waiting());
    let shown = page(40, 90);
    assert_eq!(reader.prompt_on(&settled(at(40)), Some(&shown)), Prompted::Retired(Saved::Saved(())));
    assert_eq!(reader.parts(), retired(waiting(), at(40), false));
    assert_eq!(reader.prompt_on(&settled(at(40)), Some(&shown)), Prompted::Nothing);

    // Place 50 is exactly at the shown page's end [40, 50) -> still Ask.
    let mut reader = Reader::new(waiting());
    let boundary = page(40, 50);
    assert_eq!(reader.prompt_on(&settled(at(40)), Some(&boundary)), Prompted::Ask(asked()));
    assert_eq!(reader.parts(), waiting());

    // A mismatched shown page (start != settled) never retires the offer.
    let wrong_start = page(30, 90);
    assert_eq!(reader.prompt_on(&settled(at(40)), Some(&wrong_start)), Prompted::Ask(asked()));

    // A gap inside the shown page retires silently like a landed Go, leaving
    // observed, mark (not owed), and no pending/passage; reopening is Nothing.
    let gap = Parts {
        mark: mark(at(5), true),
        passage: Some(passage(at(40))),
        ..offered(Offer { gap: true, ..offer(&first, place_at(50)) })
    };
    let mut reader = Reader::new(gap);
    assert_eq!(
        reader.prompt_on(&settled(at(40)), Some(&shown)),
        Prompted::Retired(Saved::Saved(())),
        "inside-page gap must retire silently"
    );
    assert_eq!(reader.parts(), retired(gap, at(40), false));
    assert_eq!(reader.prompt_on(&settled(at(40)), Some(&shown)), Prompted::Nothing);

    // A gap outside the shown page (at boundary, another spine or text model) still asks.
    let mut reader = Reader::new(gap);
    assert_eq!(
        reader.prompt_on(&settled(at(40)), Some(&boundary)),
        Prompted::Ask(Asked { gap: true, ..asked() }),
        "gap at page end must ask"
    );
    assert_eq!(reader.parts(), gap);
    for (label, locator) in [
        ("gap in model 1", located(1, 3, 50)),
        ("gap in another text model", located(MODEL + 1, 3, 50)),
        ("gap in another spine", located(MODEL, 4, 50)),
    ] {
        let parts = offered(Offer { gap: true, ..offer(&first, locator) });
        let mut reader = Reader::new(parts);
        assert_eq!(
            reader.prompt_on(&settled(at(40)), Some(&shown)),
            Prompted::Ask(Asked { place: WIRE.locator(locator.bytes()), gap: true, ..asked() }),
            "{label}"
        );
        assert_eq!(reader.parts(), parts);
    }
}

#[test]
fn a_prompt_retires_a_rival_on_the_shown_page_including_a_gap() {
    let [first, second, _] = history();
    let other_rev2 = Sealed { fill: 9, ..second.clone() };
    let shown = page(40, 90);
    let make_rival = |locator, gap| Parts {
        observed: Some(first.version()),
        mark: mark(at(10), true),
        passage: Some(passage(at(40))),
        pending: Pending::Rival {
            offer: Offer { gap, ..offer(&other_rev2, locator) },
            upload: upload(&second, at(40)),
        },
    };
    let expected_retired = Parts {
        observed: Some(other_rev2.version()),
        mark: mark(at(40), false),
        passage: None,
        pending: Pending::None,
    };

    // 1. Rival strictly inside the shown page [40, 90) -> Retired; upload and
    //    passage are gone, observed becomes the offer, mark is settled and not
    //    owed, and a later sync neither sends nor offers again.
    let rival_inside = make_rival(place_at(50), false);
    let mut reader = Reader::new(rival_inside);
    assert_eq!(
        reader.prompt_on(&settled(at(40)), Some(&shown)),
        Prompted::Retired(Saved::Saved(())),
        "inside-page rival must retire silently"
    );
    assert_eq!(reader.parts(), expected_retired);
    assert_eq!(reader.prompt_on(&settled(at(40)), Some(&shown)), Prompted::Nothing);
    let trust = Group::new(1).trust();
    reader.opens = vec![(other_rev2.digest(), place_at(50))];
    assert_eq!(
        reader.turn(&mut pass(&trust, newest(at(40))), Some(&other_rev2)),
        Turn::Done(Ended::Current),
        "later sync neither sends nor offers again"
    );
    assert_eq!(reader.parts(), expected_retired);
    assert_eq!(reader.prompt_on(&settled(at(40)), Some(&shown)), Prompted::Nothing);

    // 2. Rival at the shown page's exact start -> Retired (with or without `shown`).
    let rival_start = make_rival(place_at(40), false);
    for with_page in [None, Some(shown)] {
        let mut reader = Reader::new(rival_start);
        assert_eq!(
            reader.prompt_on(&settled(at(40)), with_page.as_ref()),
            Prompted::Retired(Saved::Saved(()))
        );
        assert_eq!(reader.parts(), expected_retired);
    }

    // 3. Rival at the next page's start [40, 50) -> still Ask.
    let mut reader = Reader::new(rival_inside);
    let boundary = page(40, 50);
    let expected_ask = Asked {
        offer: other_rev2.digest(),
        place: WIRE.locator(place_at(50).bytes()),
        rival: true,
        gap: false,
    };
    assert_eq!(reader.prompt_on(&settled(at(40)), Some(&boundary)), Prompted::Ask(expected_ask));
    assert_eq!(reader.parts(), rival_inside);

    // 4. Rival with a gap inside the shown page -> retires silently like a
    //    landed Go; outside the shown page -> still Ask.
    let rival_gap = make_rival(place_at(50), true);
    let mut reader = Reader::new(rival_gap);
    assert_eq!(
        reader.prompt_on(&settled(at(40)), Some(&shown)),
        Prompted::Retired(Saved::Saved(())),
        "inside-page rival gap must retire silently"
    );
    assert_eq!(reader.parts(), expected_retired);
    assert_eq!(reader.prompt_on(&settled(at(40)), Some(&shown)), Prompted::Nothing);
    reader.opens = vec![(other_rev2.digest(), place_at(50))];
    assert_eq!(
        reader.turn(&mut pass(&trust, newest(at(40))), Some(&other_rev2)),
        Turn::Done(Ended::Current),
        "later sync after rival gap retire neither sends nor offers again"
    );
    let mut reader = Reader::new(rival_gap);
    assert_eq!(
        reader.prompt_on(&settled(at(40)), Some(&boundary)),
        Prompted::Ask(Asked { gap: true, ..expected_ask }),
        "rival gap at page boundary must ask"
    );
    assert_eq!(reader.parts(), rival_gap);

    // 5. Rival in another text model or another spine -> still Ask.
    for (label, locator) in [
        ("model 1", located(1, 3, 50)),
        ("another text model", located(MODEL + 1, 3, 50)),
        ("another spine", located(MODEL, 4, 50)),
    ] {
        let parts = make_rival(locator, false);
        let mut reader = Reader::new(parts);
        assert_eq!(
            reader.prompt_on(&settled(at(40)), Some(&shown)),
            Prompted::Ask(Asked { place: WIRE.locator(locator.bytes()), ..expected_ask }),
            "{label}"
        );
        assert_eq!(reader.parts(), parts);
    }

    // 6. Power loss / sync failure during the retire save reports Unconfirmed
    //    (the same atomic slot save as Go landed).
    let mut reader = Reader::new(rival_inside);
    reader.card.model.faults.push(Fault::new(Op::Sync, 1, u32::MAX, Effect::Errno("EIO"), 0));
    assert_eq!(
        reader.prompt_on(&settled(at(40)), Some(&shown)),
        Prompted::Retired(Saved::Unconfirmed)
    );
}

#[test]
fn a_press_saves_the_shown_place_once() {
    let mut reader = Reader::new(Parts::EMPTY);
    let mut press = |settled: &Settled| {
        reader.reading(|desk, room| desk.press(settled, Some(place_at(10)), room))
    };
    assert_eq!(press(&elsewhere()), Answered::Refused);
    assert_eq!(press(&settled(at(10))), SAVED);
    assert_eq!(press(&settled(at(10))), Answered::Ready);
    assert_eq!(reader.parts(), Parts { passage: Some(passage(at(10))), ..Parts::EMPTY });

    // A bound model-2 settled record round-trips through .nhb (whose NWTR payload
    // omits counting_model), matches on a second press, seals in Pass::observe,
    // and stays owed after Stay on a foreign-model offer.
    let [first, ..] = history();
    let trust = Group::new(1).trust();
    let bound = Progress { counting_model: progress::COUNTING_MODEL, ..at(10) };
    let mut reader = Reader::new(Parts::EMPTY);
    let mut press_bound = |record: Progress| {
        let s = settled(record);
        let mut out = [0; hub_reading::LOCATOR];
        let captured = hub_reading::locator(&s, &mut out);
        reader.reading(|desk, room| desk.press(&s, captured, room))
    };
    assert_eq!(press_bound(bound), SAVED, "bound model-2 press saves passage");
    assert_eq!(press_bound(bound), Answered::Ready, "bound model-2 second press is Ready");
    let mut out = [0; hub_reading::LOCATOR];
    let want_loc = hub_reading::locator(&settled(bound), &mut out).unwrap();
    reader.expected_locator = Some(want_loc.bytes().to_vec());
    reader.sealed = Some(first.clone());
    let mut pass = pass(&trust, newest(bound));
    let turn = reader.turn(&mut pass, None);
    assert!(matches!(turn, Turn::Send { .. }), "bound model-2 passage must seal and send, got {turn:?}");

    // A model-1 offer at the bound model-2 page's exact numbers is never retired;
    // Stay retires it and keeps owed=true so the bound model-2 record sends next.
    let model1_here = located(1, 3, 10);
    let model1_parts = offered(offer(&first, model1_here));
    let mut reader = Reader::new(model1_parts);
    let shown = page(10, 50);
    let Prompted::Ask(asked_m1) = reader.prompt_on(&settled(bound), Some(&shown)) else {
        panic!("model-1 offer on shown page's exact numbers must Ask, never retire");
    };
    assert_eq!(asked_m1.place, WIRE.locator(model1_here.bytes()));
    assert_eq!(reader.reading(|desk, room| desk.stay(&settled(bound), MODEL, &asked_m1, room)), SAVED);
    assert_eq!(reader.parts(), retired(model1_parts, at(10), true), "Stay records owed mark");
    // Unbound non-zero record clears any passage and sends nothing.
    let unbound = Progress { counting_model: 0, ..at(10) };
    let mut reader = Reader::new(Parts { passage: Some(passage(at(10))), ..Parts::EMPTY });
    let s = settled(unbound);
    let mut out = [0; hub_reading::LOCATOR];
    let captured = hub_reading::locator(&s, &mut out);
    assert!(captured.is_none(), "unbound non-zero record must capture nothing");
    assert_eq!(reader.reading(|desk, room| desk.press(&s, captured, room)), SAVED);
    assert_eq!(reader.parts(), Parts::EMPTY, "unbound press clears prior passage");
    assert_eq!(reader.turn(&mut super::pass(&trust, newest(unbound)), None), Turn::Done(Ended::Unsent), "never told as synced");
}

#[test]
fn a_lent_value_fits_wherever_the_loan_starts_and_leaves_zeros() {
    #[derive(Clone, Copy)]
    struct Value(u64, u8);
    const SIZE: usize = lent_size::<Value>();
    for start in 0..8 {
        let mut frame: Vec<u8> = vec![0xff; SIZE + 8];
        let held = with_lent(&mut frame[start..start + SIZE], |slot: &mut Option<Value>| {
            assert!(slot.is_none(), "not empty");
            assert_eq!(core::ptr::from_ref(slot).addr() % align_of::<Option<Value>>(), 0, "start {start}");
            let value = slot.insert(Value(7, start as u8));
            (value.0, value.1)
        });
        assert_eq!(held, Some((7, start as u8)));
        let left = |frame: &[u8]| frame.iter().enumerate().all(|(at, byte)| {
            *byte == if (start..start + SIZE).contains(&at) { 0 } else { 0xff }
        });
        assert!(left(&frame), "start {start}: the value was not wiped");
        frame[start..start + SIZE].fill(0xff);
        let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            with_lent(&mut frame[start..start + SIZE], |slot| { *slot = Some(Value(7, 7)); panic!("unwinds") })
        }));
        assert!(unwound.is_err() && left(&frame), "start {start}: an unwound value was not wiped");
        assert!(with_lent(&mut frame[start..start + SIZE - 1], |_: &mut Option<Value>| ()).is_none(), "a byte short");
    }
}

#[test]
fn the_loan_holds_every_part_apart() {
    let mut frame = [0u8; NETWORK];
    let lent = frame.as_ptr_range();
    let mut parts = hub_loan::network(&mut frame, |room| {
        assert!(room.verified.is_none());
        let roster = core::slice::from_ref(room.verified).as_ptr_range();
        [
            room.turn.book.prefix.as_ptr_range(),
            room.turn.book.sector.as_ptr_range(),
            room.roster.part.as_ptr_range(),
            room.roster.sector.as_ptr_range(),
            roster.start.cast()..roster.end.cast(),
            room.body.as_ptr_range(),
            room.turn.bucket.as_ptr_range(),
            room.turn.envelope.as_ptr_range(),
            room.reply.as_ptr_range(),
        ]
    })
    .expect("the network layout does not fit");
    parts.sort_by_key(|part| part.start);
    assert!(lent.start <= parts[0].start && parts[8].end == lent.end, "outside the loan");
    assert!(parts.windows(2).all(|pair| pair[0].end <= pair[1].start), "parts overlap");
    let bytes = parts.map(|part| part.end.addr() - part.start.addr());
    let slack = align_of::<Option<VerifiedRoster>>() - 1;
    assert_eq!(bytes.iter().sum::<usize>() + slack, NETWORK);
    // The sizes the frame was planned for, whatever a roster takes here.
    assert_eq!(NETWORK - ROSTER, 45_032);
    assert_eq!(READING, 17_920);
    assert!(hub_loan::network(&mut [0; NETWORK - 1], |_| ()).is_none(), "one byte short");
    assert!(hub_loan::reading(&mut [0; READING], |_| ()).is_some());
    assert!(hub_loan::reading(&mut [0; READING - 1], |_| ()).is_none(), "one byte short");
}
