// SPDX-License-Identifier: MIT

//! One sitting over a book's record, in buffers the caller lends: read it,
//! decide, save. Each is a frame of its own, so none runs under another's, and
//! what comes back is small and borrows nothing. The network boot calls `turn`
//! between two requests; the reading boot calls the rest between two draws,
//! and reads again after every navigation, which needs the same memory. A
//! place is plain text only in here: the buffers are wiped on every way out.
use crate::hub_book_state::{Envelope, Locator, Offer, PREFIX, Pending, Read, Selection, select};
use crate::hub_pass::{Ended, Next, Pass, Plan, Seal, Send, Step};
use crate::hub_rules::{Ask, Book, Change, Gate, Go, Lookup, Page, Press, Prompt, Settled};
use crate::hub_scope::{Live, Record, Scoped};
use crate::hub_slots::{Hash, Saved, Sector, SlotFile, Unsaved};
use crate::hub_wire::{Place, Wire};
use crate::progress;
use core::num::NonZeroU32;
use zeroize::Zeroize;

/// An opened record's plain text.
pub const BUCKET: usize = 512;

/// The card's records, one open at a time.
pub trait Records {
    /// The book's record file. None if the card cannot name one.
    fn book(&mut self) -> Option<impl SlotFile>;
    /// The chain's head at a version this reader has adopted.
    fn row(&mut self, version: u64) -> Option<Hash>;
}

/// The collection's content key at work. `Desk::turn` calls it with no record
/// above it.
pub trait Cipher {
    /// The locator, only if the whole envelope opened as it was sealed.
    fn open<'b>(&mut self, envelope: &[u8], bucket: &'b mut [u8; BUCKET]) -> Option<&'b [u8]>;
    /// The sealed envelope's length in `out`.
    fn seal(&mut self, plan: &Plan<'_>, out: &mut [u8; Envelope::MAX]) -> Option<usize>;
}

/// What a read of the record needs. Wiped when it is dropped.
pub struct BookRoom<'a> {
    pub prefix: &'a mut [u8; PREFIX],
    pub sector: &'a mut Sector,
}

impl BookRoom<'_> {
    /// The same buffers for one sitting, after which they are wiped.
    pub fn lend(&mut self) -> BookRoom<'_> {
        BookRoom { prefix: self.prefix, sector: self.sector }
    }
}

impl Drop for BookRoom<'_> {
    fn drop(&mut self) {
        self.prefix.zeroize();
        self.sector.zeroize();
    }
}

/// What a turn of the pass needs. Wiped when it is dropped, but for the
/// upload a turn ended with.
pub struct TurnRoom<'a> {
    pub book: BookRoom<'a>,
    pub bucket: &'a mut [u8; BUCKET],
    /// Holds the upload after `Turn::Send`.
    pub envelope: &'a mut [u8; Envelope::MAX],
    upload: usize,
}

impl<'a> TurnRoom<'a> {
    pub fn new(
        book: BookRoom<'a>,
        bucket: &'a mut [u8; BUCKET],
        envelope: &'a mut [u8; Envelope::MAX],
    ) -> Self {
        Self { book, bucket, envelope, upload: 0 }
    }

    /// The same buffers for one turn.
    pub fn lend(&mut self) -> TurnRoom<'_> {
        TurnRoom::new(self.book.lend(), self.bucket, self.envelope)
    }
}

impl Drop for TurnRoom<'_> {
    fn drop(&mut self) {
        self.bucket.zeroize();
        if let Some(rest) = self.envelope.get_mut(self.upload..) {
            rest.zeroize();
        }
    }
}

/// What the pass does next.
#[derive(Debug, Eq, PartialEq)]
pub enum Turn {
    /// Send the saved upload, over `base` or as the first, then read the
    /// live record and take another turn. Whatever the Hub answers.
    Send { length: usize, base: Option<NonZeroU32> },
    /// Nothing to send yet: read the live record, then take another turn. At
    /// most once in a pass, and never an end: the book is not synced.
    Again,
    Done(Ended),
    /// The Hub's record is of an epoch this version does not read.
    Rotation,
    /// The Hub's record is not one this reader may use.
    Refused,
    /// The card's record is not one this reader may use.
    Unread,
    Unsealed,
    /// The last save of the turn did not hold, and this is how.
    Unsaved(Unsaved),
}

/// What the reader is asked. An answer gives it back, and ends only exactly
/// that.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Asked {
    /// The offer's record.
    pub offer: Hash,
    /// Another reader's place. None in a form this version does not read.
    pub place: Option<Place>,
    pub rival: bool,
    pub gap: bool,
}

impl Asked {
    fn new<W: Wire>(wire: &W, offer: &Offer<'_>, rival: bool) -> Self {
        let Offer { version, locator, gap } = offer;
        Self { offer: version.digest, place: wire.locator(locator.bytes()), rival, gap: *gap }
    }
}

#[derive(Debug, Eq, PartialEq)]
pub enum Prompted {
    Nothing,
    /// The offer was this place already, and this is how its end was saved.
    Retired(Saved<()>),
    Ask(Asked),
}

/// How an answer or a press ended.
#[derive(Debug, Eq, PartialEq)]
#[must_use]
pub enum Answered {
    /// Nothing was saved: the record is not the one answered, or the reader
    /// is not settled where the answer needs it.
    Refused,
    /// The record already says it.
    Ready,
    Saved(Saved<()>),
}

/// The upload's room in a turn, and what is in it. Only a saved upload that
/// the room holds is ever sent.
enum Out<'o, 'a> {
    /// Nothing. A saved upload is copied here to be sent.
    Room(&'o mut [u8; Envelope::MAX]),
    /// One that is sealed and not saved, and the SHA-256 of the place it was
    /// sealed over.
    Sealed { place: Hash, envelope: &'a [u8] },
    /// The one this sitting saves.
    Saved(&'a [u8]),
}

/// How one reading of the record ended.
enum Sat<'a> {
    Ended(Turn),
    /// Seal this, then sit again.
    Seal(Plan<'a>),
}

pub struct Desk<'d, W, R> {
    pub wire: &'d W,
    pub gate: &'d Gate,
    /// The raw digest of the book's file.
    pub digest: &'d Hash,
    pub records: &'d mut R,
}

/// The one record of a sitting, in one place. Each move below is a frame of
/// its own that takes it out and puts the next back, so no two are nested.
#[derive(Default)]
enum Held<'a> {
    #[default]
    Nothing,
    Read(Read<'a>),
    Book(Book<'a>),
    Ask(Ask<'a>),
    Change(Change<'a>),
    /// A change that ends the turn once it is saved.
    Clear(Change<'a>),
    Seal(Seal<'a>),
    Send(Send<'a>),
}

/// State for a single record sitting in memory lent by the network boot.
pub struct Sitting<'a>(Held<'a>);

pub trait SittingStorage {
    fn with_sitting<'a, R>(&mut self, sit: impl FnOnce(&mut Option<Sitting<'a>>) -> R) -> Option<R>;
}

impl<'a> Held<'a> {
    /// The record that was read, if this reader may use it.
    #[inline(never)]
    fn open(&mut self, gate: &Gate, digest: &Hash) {
        let Held::Read(read) = core::mem::take(self) else { return };
        if let Some(book) = Book::open(gate, digest, read) {
            *self = Held::Book(book);
        }
    }

    /// Ask about the waiting offer, or retire it.
    #[inline(never)]
    fn prompt<W: Wire>(&mut self, wire: &W, settled: &Settled, text_model: u64, shown: Option<&Page>) {
        let Held::Book(book) = core::mem::take(self) else { return };
        match book.prompt(wire, settled, text_model, shown) {
            Prompt::Nothing(_) => {}
            Prompt::AlreadyThere(change) => *self = Held::Change(change),
            Prompt::Ask(ask) => *self = Held::Ask(ask),
        }
    }

    #[inline(never)]
    fn stay(&mut self, settled: &Settled) {
        let Held::Ask(ask) = core::mem::take(self) else { return };
        if let Ok(change) = ask.stay(settled) {
            *self = Held::Change(change);
        }
    }

    /// The reader is there already, or on the page that holds the target.
    #[inline(never)]
    fn landed(&mut self, settled: &Settled, target: progress::Locator, page: &Page) {
        let ask = match core::mem::take(self) {
            Held::Ask(ask) => ask,
            there @ Held::Change(_) => return *self = there,
            _ => return,
        };
        if let Go::Move(to) = ask.go(settled, Lookup::Exact(target))
            && let Ok(change) = to.landed(settled, page)
        {
            *self = Held::Change(change);
        }
    }

    /// Whether the record already says it.
    #[inline(never)]
    fn press(&mut self, settled: &Settled, captured: Option<Locator<'a>>) -> bool {
        let Held::Book(book) = core::mem::take(self) else { return false };
        match book.press(settled, captured) {
            Press::Refused(_) => {}
            Press::Ready(_) => return true,
            Press::Save(change) => *self = Held::Change(change),
        }
        false
    }

    /// The pass's next step, unless the turn ends. It is decided, card and
    /// all, before the book moves.
    #[inline(never)]
    fn step<W: Wire>(
        &mut self,
        wire: &W,
        pass: &Pass<'_>,
        live: Option<&Live<'a>>,
        row: impl FnOnce(u64) -> Option<Hash>,
    ) -> Option<Turn> {
        let Held::Book(book) = self else { return Some(Turn::Unread) };
        let next = pass.next(wire, book, live, row);
        self.take(next)
    }

    #[inline(never)]
    fn take(&mut self, next: Next<'a>) -> Option<Turn> {
        let Held::Book(book) = core::mem::take(self) else { return Some(Turn::Unread) };
        // Write the next state directly into the sitting's slot.
        match next.of(book) {
            Step::Save(change) => *self = Held::Change(change),
            Step::Clear(change) => *self = Held::Clear(change),
            Step::Seal(seal) => *self = Held::Seal(seal),
            Step::Send(send) => *self = Held::Send(send),
            Step::Done(ended) => return Some(Turn::Done(ended)),
        }
        None
    }

    /// Move the saved book only after the card write returns.
    #[inline(never)]
    fn resume_saved(&mut self) {
        if let Held::Change(change) | Held::Clear(change) = core::mem::take(self) {
            *self = Held::Book(change.into_book());
        }
    }

    /// The upload, unless the envelope is not what was planned.
    #[inline(never)]
    fn sealed<W: Wire>(&mut self, wire: &W, pass: &Pass<'_>, envelope: &'a [u8]) -> bool {
        let Held::Seal(seal) = self else { return false };
        let Some(envelope) = seal.check_envelope(wire, pass, envelope) else {
            *self = Held::Nothing;
            return false;
        };
        self.finish_sealed(pass, envelope)
    }

    #[inline(never)]
    fn finish_sealed(&mut self, pass: &Pass<'_>, envelope: Envelope<'a>) -> bool {
        let Held::Seal(seal) = core::mem::take(self) else { return false };
        let Some(change) = seal.commit_sealed(pass, envelope) else { return false };
        *self = Held::Change(change);
        true
    }

    /// Whether the record's pending offer is what was asked.
    #[inline(never)]
    fn is<W: Wire>(&self, wire: &W, asked: &Asked) -> bool {
        let Held::Book(book) = self else { return false };
        let (offer, rival) = match &book.parts().pending {
            Pending::Offer(offer) => (offer, false),
            Pending::Rival { offer, .. } => (offer, true),
            Pending::None | Pending::Upload(_) => return false,
        };
        Asked::new(wire, offer, rival) == *asked
    }
}

/// Out of line, as is `sealed`: no cipher at work is in a frame that a sitting
/// runs under.
#[inline(never)]
fn opened<'b, C: Cipher>(cipher: &mut C, envelope: &[u8], bucket: &'b mut [u8; BUCKET]) -> Option<&'b [u8]> {
    cipher.open(envelope, bucket)
}

#[inline(never)]
fn sealed<C: Cipher>(cipher: &mut C, plan: &Plan<'_>, out: &mut [u8; Envelope::MAX]) -> Option<usize> {
    cipher.seal(plan, out)
}

impl<W: Wire, R: Records> Desk<'_, W, R> {
    /// One turn. `live` is the envelope this pass read last, if the Hub has
    /// a record.
    #[inline(never)]
    pub fn turn<C: Cipher>(
        &mut self,
        pass: &mut Pass<'_>,
        live: Option<&[u8]>,
        cipher: &mut C,
        mut room: TurnRoom<'_>,
        mut scratch: impl SittingStorage,
    ) -> Turn {
        let live = match live {
            None => None,
            Some(envelope) => match self.scope(pass, envelope) {
                Err(turn) => return turn,
                Ok(scoped) => {
                    let opened = opened(cipher, envelope, room.bucket);
                    let Some(locator) = opened.and_then(|locator| Locator::new(self.wire, locator)) else {
                        return Turn::Refused;
                    };
                    Some(scoped.opened(locator))
                }
            },
        };
        let out = Out::Room(room.envelope);
        let turn = match self.sit_with(&mut scratch, pass, live.as_ref(), out, &mut room.book) {
            Sat::Ended(turn) => turn,
            Sat::Seal(plan) => {
                let Some(length) = sealed(cipher, &plan, room.envelope) else { return Turn::Unsealed };
                let Some(envelope) = room.envelope.get(..length) else { return Turn::Unsealed };
                let out = Out::Sealed { place: self.place(&plan), envelope };
                match self.sit_with(&mut scratch, pass, live.as_ref(), out, &mut room.book) {
                    Sat::Ended(turn) => turn,
                    Sat::Seal(_) => Turn::Unsealed,
                }
            }
        };
        if let Turn::Send { length, .. } = turn {
            room.upload = length;
        }
        turn
    }

    /// Out of line: no digest at work is in a frame that a sitting runs under.
    #[inline(never)]
    fn place(&self, plan: &Plan<'_>) -> Hash {
        self.wire.sha256(plan.locator)
    }

    fn sit_with<'a>(
        &mut self,
        scratch: &mut impl SittingStorage,
        pass: &mut Pass<'_>,
        live: Option<&Live<'a>>,
        out: Out<'_, 'a>,
        book: &'a mut BookRoom<'_>,
    ) -> Sat<'a> {
        scratch.with_sitting(|slot| self.sit(pass, live, out, book.prefix, book.sector, slot))
            .unwrap_or(Sat::Ended(Turn::Unsaved(Saved::NotSaved)))
    }

    /// Read the record, and save what the pass asks for, until it needs the
    /// cipher or ends.
    #[inline(never)]
    fn sit<'a>(
        &mut self,
        pass: &mut Pass<'_>,
        live: Option<&Live<'a>>,
        out: Out<'_, 'a>,
        prefix: &'a mut [u8; PREFIX],
        sector: &mut Sector,
        slot: &mut Option<Sitting<'a>>,
    ) -> Sat<'a> {
        let held = &mut slot.insert(Sitting(Held::Nothing)).0;
        self.read(held, prefix, sector);
        if let Held::Nothing = held {
            return Sat::Ended(Turn::Unread);
        }
        let mut out = out;
        loop {
            if let Some(sat) = self.step(held, pass, live, &mut out) {
                return sat;
            }
            let clears = matches!(held, Held::Clear(_));
            if let Err(unsaved) = self.save(held, sector).held() {
                return Sat::Ended(Turn::Unsaved(unsaved));
            }
            if clears {
                pass.cleared();
                return Sat::Ended(Turn::Again);
            }
        }
    }

    /// Whether to ask about a waiting offer. `text_model` is the one this
    /// reader's places are in. `shown` is the shown page when known.
    #[inline(never)]
    pub fn prompt(
        &mut self,
        settled: &Settled,
        text_model: u64,
        shown: Option<&Page>,
        room: BookRoom<'_>,
    ) -> Prompted {
        let mut held = Held::Nothing;
        self.read(&mut held, room.prefix, room.sector);
        held.prompt(self.wire, settled, text_model, shown);
        match &held {
            Held::Change(_) => Prompted::Retired(self.save(&mut held, room.sector)),
            Held::Ask(ask) => Prompted::Ask(Asked::new(self.wire, ask.offer(), ask.rival())),
            _ => Prompted::Nothing,
        }
    }

    /// Stay, for exactly what was asked.
    #[inline(never)]
    pub fn stay(&mut self, settled: &Settled, text_model: u64, asked: &Asked, room: BookRoom<'_>) -> Answered {
        let mut held = Held::Nothing;
        if !self.asked(&mut held, settled, text_model, asked, room.prefix, room.sector) {
            return Answered::Refused;
        }
        held.stay(settled);
        self.finish(&mut held, room.sector)
    }

    /// The end of Go, after the reader drew and saved the place: `settled` and
    /// `page` are of that page. The saved place usually is the offer's own.
    #[inline(never)]
    pub fn landed(
        &mut self,
        settled: &Settled,
        text_model: u64,
        asked: &Asked,
        target: progress::Locator,
        page: &Page,
        room: BookRoom<'_>,
    ) -> Answered {
        let mut held = Held::Nothing;
        if asked.place.is_none_or(|place| place.text_model != text_model)
            || !self.asked(&mut held, settled, text_model, asked, room.prefix, room.sector)
        {
            return Answered::Refused;
        }
        held.landed(settled, target, page);
        self.finish(&mut held, room.sector)
    }

    /// What Sync saves before it leaves the reader.
    #[inline(never)]
    pub fn press<'a>(&mut self, settled: &Settled, captured: Option<Locator<'a>>, room: BookRoom<'a>) -> Answered {
        let mut held = Held::Nothing;
        self.read(&mut held, room.prefix, room.sector);
        if held.press(settled, captured) {
            return Answered::Ready;
        }
        self.finish(&mut held, room.sector)
    }

    /// Read the record and ask again, if it still holds what was asked.
    fn asked<'a>(
        &mut self,
        held: &mut Held<'a>,
        settled: &Settled,
        text_model: u64,
        asked: &Asked,
        prefix: &'a mut [u8; PREFIX],
        sector: &mut Sector,
    ) -> bool {
        self.read(held, prefix, sector);
        if !held.is(self.wire, asked) {
            return false;
        }
        held.prompt(self.wire, settled, text_model, None);
        true
    }

    fn finish(&mut self, held: &mut Held<'_>, sector: &mut Sector) -> Answered {
        match held {
            Held::Change(_) => Answered::Saved(self.save(held, sector)),
            _ => Answered::Refused,
        }
    }

    fn read<'a>(&mut self, held: &mut Held<'a>, prefix: &'a mut [u8; PREFIX], sector: &mut Sector) {
        if let Some(selection) = self.find(prefix, sector) {
            *held = Held::Read(Read::Failed);
            if let Held::Read(result) = held {
                selection.decode_into(self.wire, prefix, result);
            }
            held.open(self.gate, self.digest);
        }
    }

    #[inline(never)]
    fn find(&mut self, prefix: &mut [u8; PREFIX], sector: &mut Sector) -> Option<Selection> {
        let owner = self.gate.owner(self.digest);
        let mut file = self.records.book()?;
        Some(select(&mut file, self.wire, &owner, prefix, sector))
    }

    /// Save the change, and hold what was saved.
    #[inline(never)]
    fn save(&mut self, held: &mut Held<'_>, sector: &mut Sector) -> Saved<()> {
        let (Held::Change(change) | Held::Clear(change)) = held else { return Saved::NotSaved };
        let Some(mut file) = self.records.book() else {
            *held = Held::Nothing;
            return Saved::NotSaved;
        };
        let saved = change.write::<_, W>(self.gate, &mut file, sector);
        if matches!(saved, Saved::Saved(())) {
            held.resume_saved();
        } else {
            *held = Held::Nothing;
        }
        saved
    }

    /// Whether a live record may be opened.
    #[inline(never)]
    fn scope(&mut self, pass: &Pass<'_>, envelope: &[u8]) -> Result<Scoped, Turn> {
        match pass.record(self.wire, self.gate, envelope, |version| self.records.row(version)) {
            Record::Known(scoped) => Ok(scoped),
            Record::Rotation => Err(Turn::Rotation),
            Record::Refused => Err(Turn::Refused),
        }
    }

    /// Hold the next change, or end the sitting.
    #[inline(never)]
    fn step<'a>(
        &mut self,
        held: &mut Held<'a>,
        pass: &mut Pass<'_>,
        live: Option<&Live<'a>>,
        out: &mut Out<'_, 'a>,
    ) -> Option<Sat<'a>> {
        if let Some(turn) = held.step(self.wire, pass, live, |version| self.records.row(version)) {
            return Some(Sat::Ended(turn));
        }
        match (&*held, &mut *out) {
            (Held::Seal(seal), Out::Room(_)) => return Some(Sat::Seal(seal.plan())),
            (Held::Seal(seal), Out::Sealed { place, envelope }) => {
                let envelope = *envelope;
                // Only over the place that was sealed.
                if self.place(&seal.plan()) != *place || !held.sealed(self.wire, pass, envelope) {
                    return Some(Sat::Ended(Turn::Unsealed));
                }
                *out = Out::Saved(envelope);
            }
            (Held::Seal(_), Out::Saved(_)) => return Some(Sat::Ended(Turn::Unsealed)),
            (Held::Send(_), _) => return Some(Sat::Ended(self.send(pass, held, out))),
            _ => {}
        }
        None
    }

    /// The upload is sent only if it is what the room holds.
    #[inline(never)]
    fn send(&mut self, pass: &mut Pass<'_>, held: &mut Held<'_>, out: &mut Out<'_, '_>) -> Turn {
        let Held::Send(send) = core::mem::take(held) else { return Turn::Unread };
        let envelope = send.envelope();
        let (length, header) = (envelope.len(), self.wire.envelope(envelope));
        let Some(header) = header else { return Turn::Unread };
        match out {
            Out::Room(out) => {
                let Some(out) = out.get_mut(..length) else { return Turn::Unread };
                out.copy_from_slice(envelope);
            }
            Out::Saved(saved) if *saved == envelope => {}
            // Another upload than the one in the room.
            Out::Saved(_) | Out::Sealed { .. } => return Turn::Unsealed,
        }
        pass.sent(send);
        Turn::Send { length, base: NonZeroU32::new(header.revision.get() - 1) }
    }
}
