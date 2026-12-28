// SPDX-License-Identifier: MIT

//! When this reader offers another Newt's place, moves to it, keeps its own,
//! and prepares a place to send: pure decisions over one book's record. A
//! decision takes the `Book` that was read and gives the one `Change` to save,
//! so nothing is decided from a record that a save has since replaced.
use crate::hub_book_state::{
    Base, BookState, Locator, Mark, Offer, Owner, Parts, Passage, Pending, Read, RemoteVersion, save_against,
};
use crate::hub_roster_state::{self, Role, Roster};
use crate::hub_slots::{Hash, Saved, Sector, SlotFile, unwritten};
use crate::hub_wire::Wire;
use crate::progress::{self, Progress};
use crate::save_notice::{ReadingSaveNotice, SaveOutcome};
use crate::selection_authority::flag;
use crate::sleep_intent::{SleepResumeIntent, progress_checkpoint};

/// Sync is on for a collection whose roster does not stop it. Every decision
/// and every save of a book's record needs one.
#[derive(Debug)]
pub struct Gate {
    collection: Hash,
}

impl Gate {
    /// `active` is the collection of an Active, enabled journal. An empty
    /// roster opens it: a lost one could not be rebuilt otherwise.
    pub fn open(active: Option<&Hash>, roster: &hub_roster_state::Read) -> Option<Self> {
        use hub_roster_state::Read;
        let collection = *active.filter(|collection| **collection != [0; 32])?;
        let (Read::Roster(stored) | Read::OtherCollection(stored)) = roster else { return None };
        let open = match stored.roster() {
            Roster::Empty => true,
            Roster::Joining { collection: joining } => *joining == collection,
            Roster::Known(chain) => {
                *chain.collection() == collection && chain.role() != Role::Frozen
            }
        };
        open.then_some(Self { collection })
    }

    pub(crate) fn covers(&self, collection: &Hash) -> bool {
        self.collection == *collection
    }

    pub fn owner(&self, digest: &Hash) -> Owner {
        Owner { collection: self.collection, digest: *digest }
    }
}

/// What the reading boot knows about the page it shows.
pub struct Facts<'f> {
    /// The raw digest of the open book's file.
    pub digest: &'f Hash,
    /// The book is open and its source is verified as `digest`'s.
    pub verified: bool,
    pub recovering: bool,
    pub notice: ReadingSaveNotice,
    /// `selection_authority::flag`.
    pub selection: u16,
    /// The newest record on the card, and the one this boot acknowledged.
    pub newest: Option<Progress>,
    pub acknowledged: Option<Progress>,
    pub resume: Option<SleepResumeIntent>,
    /// The live tracker's value.
    pub shown: &'f Progress,
    /// The shown page as the reader proved it, by turning to the next page
    /// and back. Given only for a kept exact place that is not the page's
    /// first character: a reopen keeps the saved character, while the
    /// tracker names the start of the page that holds it.
    pub page: Option<&'f Page>,
    /// The reader turned or jumped in this open. A record restored after a
    /// lost save looks the same as one the reader left, but cannot say this.
    pub navigated: bool,
}

/// The shown page holds the newest record, acknowledged by this boot and
/// named to reopen: a power cut shows the same page.
#[derive(Clone, Copy, Debug)]
pub struct Settled {
    digest: Hash,
    /// The saved place, which may lie inside the shown page. It is the place
    /// sent and marked, never moved back to the page's start.
    record: Progress,
    /// The shown page's first character.
    start: progress::Locator,
    exit_saved: bool,
    navigated: bool,
}

impl Settled {
    pub fn new(facts: &Facts<'_>) -> Option<Self> {
        const UNSETTLED: u16 = flag::COMMIT_OWED
            | flag::ACCEPTED_OPEN_OWED
            | flag::UNCONFIRMED
            | flag::SAVE_FAILED
            | flag::UNAVAILABLE
            | flag::CARD_MISSING
            | flag::SAMPLE_CHOSEN;
        let newest = durable(facts.newest?);
        let shown = facts.shown;
        (facts.verified
            && !facts.recovering
            && facts.notice.place_clear()
            && facts.selection & (UNSETTLED | flag::ACTIVE) == flag::ACTIVE
            && facts.acknowledged.map(durable) == Some(newest)
            && named(&newest, facts.resume)
            // Not the times: showing a prompt closes an interval.
            && (shown.book, shown.forward_pages) == (newest.book, newest.forward_pages)
            && (shown.locator == newest.locator || facts.page.is_some_and(|page| {
                newest.counting_model == progress::COUNTING_MODEL
                    && page.start == shown.locator
                    && page.holds(&newest.locator)
            }))
            && newest.book != 0
            && newest.book == book_number(facts.digest))
        .then_some(Self {
            digest: *facts.digest,
            record: newest,
            start: shown.locator,
            navigated: facts.navigated,
            exit_saved: facts.notice.exit_saved() == SaveOutcome::Verified,
        })
    }

    pub fn record(&self) -> &Progress {
        &self.record
    }

    pub fn start(&self) -> &progress::Locator {
        &self.start
    }

    fn of(&self, book: &Book<'_>) -> bool {
        self.digest == book.owner().digest
    }
}

/// Session time is RAM only, so no stored record has any.
fn durable(record: Progress) -> Progress {
    Progress { session_milliseconds: 0, ..record }
}

/// The durable checkpoint fields stored in a `.nhb` record: neither RAM
/// session time nor the SD envelope's counting model is encoded in NWTR.
fn checkpoint(record: Progress) -> Progress {
    Progress { session_milliseconds: 0, counting_model: 0, ..record }
}

fn book_number(digest: &Hash) -> u64 {
    let [a, b, c, d, e, f, g, h, ..] = *digest;
    u64::from_le_bytes([a, b, c, d, e, f, g, h])
}

fn named(record: &Progress, resume: Option<SleepResumeIntent>) -> bool {
    resume.is_some_and(|resume| {
        resume.valid()
            && resume.book == record.book
            && resume.checkpoint == progress_checkpoint(record)
    })
}

pub(crate) fn order(place: &progress::Locator) -> (u32, u32) {
    (place.spine, place.character)
}

/// Whether Sync sends `record` over `mark`, the place this reader last
/// agreed on with the Hub. It does when the reader moved since: a later record
/// at another place, in any direction and after any dwell. It does when a
/// Stay owes the marked place. It never sends a record that is neither the
/// mark nor later than it. With no mark it sends a record that read a page, so
/// opening a book and pressing Sync sends nothing.
pub(crate) fn sends(record: &Progress, mark: Option<&Mark>) -> bool {
    match mark {
        None => record.forward_pages > 0,
        Some(mark) => since(record, &mark.record) && (mark.owed || record.locator != mark.record.locator),
    }
}

/// `record` is at a place before `mark`'s.
pub(crate) fn earlier(record: &Progress, mark: Option<&Mark>) -> bool {
    mark.is_some_and(|mark| order(&record.locator) < order(&mark.record.locator))
}

/// `record` is `mark`, or was saved after it.
pub(crate) fn since(record: &Progress, mark: &Progress) -> bool {
    record.same_checkpoint(mark)
        || (1..1 << 31).contains(&record.sequence.wrapping_sub(mark.sequence))
}

/// The newest record on the card as the network boot reads it.
#[derive(Clone, Copy, Debug)]
pub struct Newest {
    pub(crate) record: Progress,
    pub(crate) named: bool,
}

impl Newest {
    pub fn new(record: Progress, resume: Option<SleepResumeIntent>) -> Self {
        let record = checkpoint(record);
        Self { record, named: named(&record, resume) }
    }
}

/// One book's record as it was last read or saved.
#[derive(Debug)]
pub struct Book<'a> {
    state: BookState<'a>,
    base: Base,
}

impl<'a> Book<'a> {
    /// None for a record this reader may not use or write.
    pub fn open(gate: &Gate, digest: &Hash, read: Read<'a>) -> Option<Self> {
        let owner = gate.owner(digest);
        match read {
            Read::Empty(base) | Read::OtherCollection(base) => {
                if *base.owner() != owner {
                    return None;
                }
                Some(Self { state: BookState::new(owner, Parts::EMPTY)?, base })
            }
            Read::Ours(state, base) => {
                if *state.owner() != owner || *base.owner() != owner {
                    return None;
                }
                Some(Self { state, base })
            }
            Read::Keep(_) | Read::Failed => None,
        }
    }

    pub fn owner(&self) -> &Owner {
        self.state.owner()
    }

    pub fn parts(&self) -> &Parts<'a> {
        self.state.parts()
    }

    /// The change to `parts`, or the book as it was.
    pub(crate) fn change(self, parts: Parts<'a>) -> Result<Change<'a>, Self> {
        match BookState::new(*self.owner(), parts) {
            Some(state) => Ok(Change(Book { state, base: self.base })),
            None => Err(self),
        }
    }

    /// The change `edit` makes to the parts, if it could. It is made in
    /// place: the one record in memory.
    pub(crate) fn amend(self, edit: impl FnOnce(&mut Parts<'a>) -> bool) -> Option<Change<'a>> {
        let Self { state, base } = self;
        Some(Change(Book { state: state.amend(edit)?, base }))
    }

    /// Whether to ask about a waiting offer now, at most once per open.
    /// `text_model` is the one this reader's places are in. When `shown` is
    /// given for the settled page, an offer whose place falls inside that page
    /// retires silently (rival, gap or both), just as a landed Go retires it.
    pub fn prompt<W: Wire>(
        self,
        wire: &W,
        settled: &Settled,
        text_model: u64,
        shown: Option<&Page>,
    ) -> Prompt<'a> {
        let (offer, rival) = match self.parts().pending {
            Pending::Offer(offer) => (offer, false),
            Pending::Rival { offer, .. } => (offer, true),
            Pending::None | Pending::Upload(_) => return Prompt::Nothing(self),
        };
        if !settled.of(&self) {
            return Prompt::Nothing(self);
        }
        let ask = Ask { book: self, offer, rival };
        if let Some(place) = wire.locator(offer.locator.bytes())
            && place.text_model == text_model
            && let (Ok(spine), Ok(character)) = (u32::try_from(place.spine), u32::try_from(place.offset))
        {
            let offered = progress::Locator { spine, character };
            let on_page = match shown {
                Some(page) if page.start == settled.start => page.holds(&offered),
                _ => offered == settled.record.locator,
            };
            if on_page {
                return match ask.retire(settled, false) {
                    Ok(change) => Prompt::AlreadyThere(change),
                    Err(book) => Prompt::Nothing(book),
                };
            }
        }
        Prompt::Ask(ask)
    }

    /// What Sync saves before it leaves the reader: the place to send, or
    /// the end of an older one. The caller has paused the tracker, and
    /// resumes it unless this is Ready or its save lands.
    pub fn press(self, settled: &Settled, captured: Option<Locator<'a>>) -> Press<'a> {
        if !settled.of(&self) || !settled.exit_saved {
            return Press::Refused(self);
        }
        let parts = *self.parts();
        let record = checkpoint(settled.record);
        let mark = parts.mark.as_ref();
        // A save lost to the card can bring back an older record that is
        // still later than the mark. Its earlier place is sent only when this
        // open moved there, or an earlier press from such an open saved it
        // (a retry after a failed pass re-saves that place with a newer
        // sequence); otherwise the pass offers the Hub's place. A later place
        // is sent as it is: reading on offline and reopening needs no turn.
        let vouched = settled.navigated || parts.passage.is_some_and(|passage| {
            passage.record.locator == record.locator && since(&record, &passage.record)
        });
        let wanted = sends(&record, mark) && (vouched || !earlier(&record, mark));
        let passage = captured.filter(|_| wanted).map(|locator| Passage { record, locator });
        if passage == parts.passage {
            return Press::Ready(self);
        }
        match self.change(Parts { passage, ..parts }) {
            Ok(change) => Press::Save(change),
            Err(book) => Press::Refused(book),
        }
    }
}

#[derive(Debug)]
pub enum Press<'a> {
    /// Nothing starts.
    Refused(Book<'a>),
    /// The record already says it.
    Ready(Book<'a>),
    Save(Change<'a>),
}

/// The one save a decision came to.
#[derive(Debug)]
#[must_use]
pub struct Change<'a>(Book<'a>);

impl<'a> Change<'a> {
    pub fn parts(&self) -> &Parts<'a> {
        self.0.parts()
    }

    /// Save over exactly the record it was decided from. After any failure
    /// read again.
    pub fn save<F: SlotFile + ?Sized, W: Wire>(
        self,
        gate: &Gate,
        file: &mut F,
        sector: &mut Sector,
    ) -> Saved<Book<'a>> {
        let mut change = self;
        change.write::<F, W>(gate, file, sector).map(|()| change.into_book())
    }

    pub(crate) fn write<F: SlotFile + ?Sized, W: Wire>(
        &mut self, gate: &Gate, file: &mut F, sector: &mut Sector,
    ) -> Saved<()> {
        let Book { state, base } = &mut self.0;
        if !gate.covers(&state.owner().collection) {
            return unwritten(file);
        }
        save_against::<F, W>(file, base, state, sector).map(|saved| *base = saved)
    }

    pub(crate) fn into_book(self) -> Book<'a> {
        self.0
    }
}

#[derive(Debug)]
pub enum Prompt<'a> {
    Nothing(Book<'a>),
    /// The offered place is this one: retire the offer without a word.
    AlreadyThere(Change<'a>),
    Ask(Ask<'a>),
}

/// A waiting offer and its three answers.
#[derive(Debug)]
pub struct Ask<'a> {
    book: Book<'a>,
    offer: Offer<'a>,
    rival: bool,
}

/// What looking the offered passage up in the whole book found.
#[derive(Clone, Copy, Debug)]
pub enum Lookup {
    Exact(progress::Locator),
    Approximate(progress::Locator),
    /// The whole book was searched and nothing matches.
    Missing,
    /// A read error, low memory or a cancel.
    Failed,
}

#[derive(Debug)]
pub enum Go<'a> {
    /// Move there like a Contents jump, save, then `landed`.
    Move(Move<'a>),
    /// Say so, and ask once more.
    Approximate(Approximate<'a>),
    /// Not in this book: say so, and stay.
    Missing(Change<'a>),
    Kept(Book<'a>),
}

impl<'a> Ask<'a> {
    pub fn offer(&self) -> &Offer<'a> {
        &self.offer
    }

    /// The offer competes with a place this reader tried to send.
    pub fn rival(&self) -> bool {
        self.rival
    }

    /// Nothing changes; the next open asks again.
    pub fn back(self) -> Book<'a> {
        self.book
    }

    /// Keep this place. It is owed to the Hub only if Sync would send it
    /// anyway: the reader moved since the mark. A place already agreed on is
    /// not sent again, so two readers who both stay are each asked once.
    pub fn stay(self, settled: &Settled) -> Result<Change<'a>, Book<'a>> {
        let owed = sends(&settled.record, self.book.parts().mark.as_ref());
        self.retire(settled, owed)
    }

    pub fn go(self, settled: &Settled, lookup: Lookup) -> Go<'a> {
        if !settled.of(&self.book) {
            return Go::Kept(self.book);
        }
        match lookup {
            Lookup::Exact(target) => Go::Move(Move { ask: self, target }),
            Lookup::Approximate(target) => Go::Approximate(Approximate(Move { ask: self, target })),
            Lookup::Missing => match self.stay(settled) {
                Ok(change) => Go::Missing(change),
                Err(book) => Go::Kept(book),
            },
            Lookup::Failed => Go::Kept(self.book),
        }
    }

    /// The only end of an offer: it goes with any saved upload and passage,
    /// and the settled record becomes the mark.
    fn retire(self, settled: &Settled, owed: bool) -> Result<Change<'a>, Book<'a>> {
        let Self { book, offer, .. } = self;
        if !settled.of(&book) {
            return Err(book);
        }
        let observed = book.parts().observed.filter(|seen| seen.revision >= offer.version.revision);
        let parts = Parts {
            observed: Some(observed.unwrap_or(offer.version)),
            mark: Some(Mark { record: checkpoint(settled.record), owed }),
            passage: None,
            pending: Pending::None,
        };
        book.change(parts)
    }
}

/// An approximate place the reader has not agreed to yet.
#[derive(Debug)]
pub struct Approximate<'a>(Move<'a>);

impl<'a> Approximate<'a> {
    pub fn target(&self) -> &progress::Locator {
        self.0.target()
    }

    pub fn agree(self) -> Move<'a> {
        self.0
    }

    pub fn stay(self, settled: &Settled) -> Result<Change<'a>, Book<'a>> {
        self.0.ask.stay(settled)
    }

    pub fn back(self) -> Book<'a> {
        self.0.ask.back()
    }
}

/// A move in progress. Until `landed` the offer stands.
#[derive(Debug)]
pub struct Move<'a> {
    ask: Ask<'a>,
    target: progress::Locator,
}

/// The page the reader shows: from `start` to before `end`, or to the end of
/// the book.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Page {
    pub start: progress::Locator,
    pub end: Option<progress::Locator>,
}

impl Page {
    /// The shown page of a chapter, if its end is known. `start_of(n)` is
    /// page `n`'s first character in the chapter, read from the next segment
    /// when `n` starts one, or 0 when there is no such page: a 0 is never an
    /// end. `next_text` is the next chapter with text; None after the last.
    pub fn shown(
        start: progress::Locator,
        page: u32,
        page_count: u32,
        next_text: Option<u32>,
        start_of: impl FnOnce(u32) -> u32,
    ) -> Option<Self> {
        let next = page.checked_add(1)?;
        let end = if next < page_count {
            let character = start_of(next);
            if character == 0 {
                return None;
            }
            Some(progress::Locator { spine: start.spine, character })
        } else {
            next_text.map(|spine| progress::Locator { spine, character: 0 })
        };
        Some(Self { start, end })
    }

    /// Whether `place` falls on this page: at or after `start`, and before `end`.
    pub fn holds(&self, place: &progress::Locator) -> bool {
        order(&self.start) <= order(place)
            && self.end.is_none_or(|end| order(place) < order(&end))
    }
}

impl<'a> Move<'a> {
    pub fn target(&self) -> &progress::Locator {
        &self.target
    }

    /// Settled on the page that holds the found place.
    pub fn landed(self, settled: &Settled, page: &Page) -> Result<Change<'a>, Book<'a>> {
        let Self { ask, target } = self;
        if settled.start != page.start || !page.holds(&target) {
            return Err(ask.book);
        }
        ask.retire(settled, false)
    }
}

/// How a record compares with what was observed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Verdict {
    /// Nothing there and nothing observed.
    Nothing,
    /// What was observed.
    Repeat,
    New,
    Successor,
    /// A later record without continuity.
    Gap,
    /// Stop: another record at the observed revision, or the next one over another.
    Conflict,
    /// Stop: an earlier record.
    Regression,
    /// Stop: none, after one was observed.
    Absent,
}

impl Verdict {
    /// Whether the record becomes the observation. A gap does, with an offer
    /// that says so.
    pub fn observes(self) -> bool {
        matches!(self, Self::New | Self::Successor | Self::Gap)
    }

    pub fn stops(self) -> bool {
        matches!(self, Self::Conflict | Self::Regression | Self::Absent)
    }

    pub(crate) fn of(
        observed: Option<&RemoteVersion>,
        record: Option<(&RemoteVersion, Option<&Hash>)>,
    ) -> Self {
        let (seen, (record, predecessor)) = match (observed, record) {
            (None, None) => return Self::Nothing,
            (None, Some(_)) => return Self::New,
            (Some(_), None) => return Self::Absent,
            (Some(seen), Some(record)) => (seen, record),
        };
        match record.revision.get().checked_sub(seen.revision.get()) {
            None => Self::Regression,
            Some(0) if record.digest == seen.digest => Self::Repeat,
            Some(1) if predecessor == Some(&seen.digest) => Self::Successor,
            Some(0 | 1) => Self::Conflict,
            Some(_) => Self::Gap,
        }
    }
}
