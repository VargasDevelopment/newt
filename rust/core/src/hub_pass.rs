// SPDX-License-Identifier: MIT

//! The order of one network pass over one book: settle a saved upload,
//! observe the live record, then compare this reader's newest record. A pass
//! asks for one step at a time and starts again from what that step saved,
//! so a cut between any two steps meets the same rules.
use crate::hub_book_state::{Mark, Offer, Parts, Passage, Pending, RemoteVersion, Upload, Envelope};
use crate::hub_rules::{Book, Change, Gate, Newest, Verdict, earlier, sends, since};
use crate::hub_scope::{Live, Record, Trust};
use crate::hub_slots::Hash;
use crate::hub_wire::{Header, Wire};
use crate::progress::Progress;
use core::num::NonZeroU32;

/// One pass over one book.
pub struct Pass<'p> {
    trust: &'p Trust,
    device: [u8; 16],
    book: [u8; 16],
    newest: Option<Newest>,
    /// The upload this pass has offered to the Hub.
    sent: Option<Hash>,
    migration: Option<crate::hub_scope::Migration>,
    /// This pass ended another reader's upload, and read the Hub again for it.
    cleared: bool,
}

#[derive(Debug)]
pub enum Step<'a> {
    /// Save, then ask again about the same reply.
    Save(Change<'a>),
    /// Save, call `cleared`, then read the live record again, then ask again:
    /// another reader's upload ended here, so this reply is as old as its card.
    /// At most once in a pass.
    Clear(Change<'a>),
    /// Seal the passage, then `sealed` and save.
    Seal(Seal<'a>),
    /// Send the saved envelope, read the book again, then ask again. The
    /// answer to the send proves nothing.
    Send(Send<'a>),
    Done(Ended),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Ended {
    /// The reader has an offer to answer, and it is the Hub's live record.
    Waiting,
    /// As `Waiting`, but the Hub's live record is not the offered one.
    WaitingOld,
    /// The reply is refused.
    Stopped(Verdict),
    /// The saved upload was sent and is not seen on the Hub.
    Unconfirmed,
    /// A saved upload this reply does not settle.
    Unsettled,
    /// The newest record was read, and Sync has nothing of it to send.
    Current,
    /// This reader's place is not on the Hub, and this pass cannot send it: its
    /// record could not be read, or no press names it.
    Unsent,
}

/// What a step comes to. It is decided from a borrowed book, so that no copy
/// of one is in a frame the decision runs in.
pub(crate) enum Next<'a> {
    Save(Edit<'a>),
    Seal { passage: Passage<'a>, revision: NonZeroU32, predecessor: Option<Hash> },
    Send { envelope: Envelope<'a>, digest: Hash },
    Done(Ended),
}

pub(crate) enum Edit<'a> {
    /// The saved upload is on the Hub.
    Accepted { observed: Option<RemoteVersion>, mark: Option<Mark> },
    /// The saved upload is not this reader's.
    Dropped,
    /// The offer competes with the saved upload.
    Rival(Offer<'a>),
    /// `observed`: its version becomes the observation.
    Offer { offer: Offer<'a>, observed: bool },
}

impl<'a> Next<'a> {
    /// The step it is for the book it was decided from.
    pub(crate) fn of(self, book: Book<'a>) -> Step<'a> {
        match self {
            Next::Save(edit) => if edit.clears() {
                clear(book).map_or(Step::Done(Ended::Unsettled), Step::Clear)
            } else {
                save(book, &edit)
            },
            Next::Seal { passage, revision, predecessor } => {
                Step::Seal(Seal { book, passage, revision, predecessor })
            }
            Next::Send { envelope, digest } => Step::Send(Send { book, envelope, digest }),
            Next::Done(ended) => Step::Done(ended),
        }
    }
}

impl<'a> Edit<'a> {
    #[inline(never)]
    fn clears(&self) -> bool {
        matches!(self, Self::Dropped)
    }

    /// Apply the edit through borrowed parts, before validating the new state.
    #[inline(never)]
    fn make(&self, parts: &mut Parts<'a>) -> bool {
        match self {
            Self::Accepted { observed, mark } => {
                parts.observed = *observed;
                parts.mark = *mark;
                parts.pending = Pending::None;
            }
            Self::Dropped => parts.pending = Pending::None,
            Self::Rival(offer) => {
                let Pending::Upload(upload) = parts.pending else { return false };
                parts.pending = Pending::Rival { offer: *offer, upload };
            }
            Self::Offer { offer, observed } => {
                if *observed {
                    parts.observed = Some(offer.version);
                }
                parts.pending = Pending::Offer(*offer);
            }
        }
        true
    }
}

/// What the cipher seals. It borrows the record's lent bytes and nothing
/// else, so no book is in memory while the cipher runs.
#[derive(Clone, Copy, Debug)]
pub struct Plan<'a> {
    pub locator: &'a [u8],
    pub revision: NonZeroU32,
    pub predecessor: Option<Hash>,
}

/// A place to seal. Its passage is of the newest record.
#[derive(Debug)]
pub struct Seal<'a> {
    book: Book<'a>,
    passage: Passage<'a>,
    revision: NonZeroU32,
    predecessor: Option<Hash>,
}

/// A saved upload to send exactly as it is.
#[derive(Debug)]
pub struct Send<'a> {
    book: Book<'a>,
    envelope: Envelope<'a>,
    digest: Hash,
}

impl<'a> Send<'a> {
    pub fn envelope(&self) -> &'a [u8] {
        self.envelope.bytes()
    }
}

impl<'a> Seal<'a> {
    pub fn plan(&self) -> Plan<'a> {
        Plan {
            locator: self.passage.locator.bytes(),
            revision: self.revision,
            predecessor: self.predecessor,
        }
    }

    /// Verify the sealed envelope against the planned header before moving `Book`.
    #[inline(never)]
    pub(crate) fn check_envelope<W: Wire>(
        &self,
        wire: &W,
        pass: &Pass<'_>,
        envelope: &'a [u8],
    ) -> Option<Envelope<'a>> {
        let Header { collection: _, book: id, revision: sealed, epoch, predecessor: over, writer } =
            wire.envelope(envelope)?;
        let writer = writer?;
        // The record takes no other collection's upload.
        if (id, sealed, over, epoch) != (pass.book, self.revision, self.predecessor, pass.trust.epoch())
            || writer != pass.trust.newest()
        {
            return None;
        }
        Envelope::new(wire, envelope)
    }

    /// The save that moves the passage into an upload, before its first send.
    /// None unless the envelope is exactly what was planned.
    pub fn sealed<W: Wire>(self, wire: &W, pass: &Pass<'_>, envelope: &'a [u8]) -> Option<Change<'a>> {
        let envelope = self.check_envelope(wire, pass, envelope)?;
        self.commit_sealed(pass, envelope)
    }

    pub(crate) fn commit_sealed(self, pass: &Pass<'_>, envelope: Envelope<'a>) -> Option<Change<'a>> {
        let Self { book, passage: Passage { record, locator }, .. } = self;
        let upload = Upload { record, writer: pass.device, locator, envelope };
        book.amend(|parts| {
            (parts.passage, parts.pending) = (None, Pending::Upload(upload));
            true
        })
    }
}

impl<'p> Pass<'p> {
    /// `book` is the book's id in the collection, `device` this reader's.
    pub fn new(trust: &'p Trust, book: [u8; 16], device: [u8; 16], newest: Option<Newest>) -> Self {
        Self { trust, device, book, newest, sent: None, migration: None, cleared: false }
    }

    pub fn migration(&mut self, migration: Option<crate::hub_scope::Migration>) {
        self.migration = migration;
    }

    /// Judge the record the Hub gave for this pass's book, by its header.
    pub fn record<W: Wire>(
        &self,
        wire: &W,
        gate: &Gate,
        envelope: &[u8],
        row: impl FnOnce(u64) -> Option<Hash>,
    ) -> Record {
        self.trust.record_with_migration(wire, gate, &self.book, envelope, self.migration, row)
    }

    /// The upload was offered to the Hub, whatever it said.
    pub fn sent<'a>(&mut self, send: Send<'a>) -> Book<'a> {
        self.sent = Some(send.digest);
        send.book
    }

    /// Another reader's upload was ended, and that is saved.
    pub fn cleared(&mut self) {
        self.cleared = true;
    }

    /// The next step for `book`, given the live record this pass read last.
    /// `row` gives the chain's head at a version this reader has adopted.
    pub fn step<'a, W: Wire>(
        &self,
        wire: &W,
        book: Book<'a>,
        live: Option<&Live<'a>>,
        row: impl FnOnce(u64) -> Option<Hash>,
    ) -> Step<'a> {
        self.next(wire, &book, live, row).of(book)
    }

    /// Out of line, as are its branches, `version` and `save`, so that
    /// `tools/hub-desk-stack.py` sees each frame.
    #[inline(never)]
    pub(crate) fn next<'a, W: Wire>(
        &self,
        wire: &W,
        book: &Book<'a>,
        live: Option<&Live<'a>>,
        row: impl FnOnce(u64) -> Option<Hash>,
    ) -> Next<'a> {
        match &book.parts().pending {
            Pending::Rival { offer, .. } => Next::Done(waits(offer, live)),
            Pending::Upload(upload) => match self.version(wire, upload, row) {
                Some((own, base)) => self.settle(book, upload, own, base, live),
                None if self.stale_upload(wire, upload) => Next::Save(Edit::Dropped),
                None => Next::Done(Ended::Unsettled),
            },
            Pending::Offer(offer) => self.observe(book, Some(offer), live),
            Pending::None => self.observe(book, None, live),
        }
    }

    /// Out of line so `Pass::next` never holds a decoded `Header` across `version`.
    #[inline(never)]
    fn stale_upload<W: Wire>(&self, wire: &W, upload: &Upload<'_>) -> bool {
        !self.cleared
            && wire.envelope(upload.envelope.bytes()).is_some_and(|header| {
                header.collection == *self.trust.collection()
                    && header.book == self.book
                    && header.epoch < self.trust.epoch()
            })
    }

    /// The record a saved upload becomes, and the one it was sealed over.
    /// None for another book's, or one whose writer is not in the chain.
    #[inline(never)]
    fn version<W: Wire>(
        &self,
        wire: &W,
        upload: &Upload<'_>,
        row: impl FnOnce(u64) -> Option<Hash>,
    ) -> Option<(RemoteVersion, Option<Hash>)> {
        let header = wire.envelope(upload.envelope.bytes())?;
        let writer = header.writer?;
        if header.collection != *self.trust.collection()
            || header.book != self.book
            || !self.trust.wrote(&writer, row)
        {
            return None;
        }
        let version = RemoteVersion {
            revision: header.revision,
            digest: wire.sha256(upload.envelope.bytes()),
            roster_version: writer.version,
            epoch: header.epoch,
            head: writer.head,
        };
        Some((version, header.predecessor))
    }

    #[inline(never)]
    fn settle<'a>(
        &self,
        book: &Book<'a>,
        upload: &Upload<'a>,
        own: RemoteVersion,
        base: Option<Hash>,
        live: Option<&Live<'a>>,
    ) -> Next<'a> {
        let parts = book.parts();
        let verdict = weigh(parts.observed.as_ref(), live);
        // What was observed once this upload counts as accepted, judged like
        // any record.
        let accept_own = Verdict::of(parts.observed.as_ref(), Some((&own, base.as_ref()))).observes();
        let accepted_ref = if accept_own { Some(&own) } else { parts.observed.as_ref() };
        let ours = live.is_some_and(|live| {
            live.version.digest == own.digest
                || (live.predecessor.as_ref() == Some(&own.digest)
                    && live.version.revision.get() == own.revision.get().wrapping_add(1)
                    && own.revision.get() < u32::MAX)
        });
        let observed_it = parts.observed.as_ref().is_some_and(|seen| seen.digest == own.digest);
        let shown = ours
            && matches!(weigh(accepted_ref, live), Verdict::Repeat | Verdict::Successor);
        if observed_it || shown {
            let observed = if accept_own { Some(own) } else { parts.observed };
            let mark = Some(Mark { record: upload.record, owed: false });
            return Next::Save(Edit::Accepted { observed, mark });
        }
        if verdict.stops() {
            return Next::Done(Ended::Stopped(verdict));
        }
        let before = live.map(|live| live.version.revision.get()).unwrap_or(0);
        let stands = live.map(|live| &live.version.digest) == base.as_ref()
            && before.checked_add(1) == Some(own.revision.get());
        if stands {
            // Another device ID never wrote it, so this one can never send it.
            if upload.writer != self.device {
                // Once in a pass, and the Hub is read again for it. A second one stays
                // on the card, so another pass is owed.
                return if self.cleared { Next::Done(Ended::Unsettled) } else { Next::Save(Edit::Dropped) };
            }
            // Only an upload sealed in this epoch can be sent.
            return if self.sent.as_ref() == Some(&own.digest) {
                Next::Done(Ended::Unconfirmed)
            } else if own.epoch != self.trust.epoch() {
                Next::Done(Ended::Unsettled)
            } else {
                Next::Send { envelope: upload.envelope, digest: own.digest }
            };
        }
        match live {
            Some(live)
                if !ours && live.version.revision >= own.revision && verdict.observes() =>
            {
                let offer = offer(live, verdict == Verdict::Gap);
                Next::Save(Edit::Rival(offer))
            }
            _ => Next::Done(Ended::Unsettled),
        }
    }

    #[inline(never)]
    fn observe<'a>(
        &self,
        book: &Book<'a>,
        waiting: Option<&Offer<'a>>,
        live: Option<&Live<'a>>,
    ) -> Next<'a> {
        let parts = book.parts();
        let verdict = weigh(parts.observed.as_ref(), live);
        if let Some(live) = live.filter(|_| verdict.observes()) {
            // Only an answer or silent retire ends a gap.
            let gap = verdict == Verdict::Gap || waiting.is_some_and(|offer| offer.gap);
            return Next::Save(Edit::Offer { offer: offer(live, gap), observed: true });
        }
        if let Some(offer) = waiting {
            return Next::Done(waits(offer, live));
        }
        if verdict.stops() {
            return Next::Done(Ended::Stopped(verdict));
        }
        let Some(Newest { record, named }) = self.newest.as_ref() else {
            return Next::Done(Ended::Unsent);
        };
        let mark = parts.mark.as_ref();
        let passage = parts
            .passage
            .as_ref()
            .filter(|passage| passage.record == *record && *named && sends(record, mark));
        // Behind its mark the history may be broken, and an earlier place no
        // press vouched for may be a record restored after a lost save. Either
        // way the live record is offered again, and nothing is sent.
        let unvouched = passage.is_none() && earlier(record, mark);
        if let Some(live) = live.filter(|_| behind(record, mark) || unvouched) {
            return Next::Save(Edit::Offer { offer: offer(live, false), observed: false });
        }
        let revision = live.map_or(Some(NonZeroU32::MIN), |live| live.version.revision.checked_add(1));
        match (passage, revision) {
            (Some(passage), Some(revision)) => {
                let predecessor = live.map(|live| live.version.digest);
                Next::Seal { passage: *passage, revision, predecessor }
            }
            _ => Next::Done(if sends(record, mark) { Ended::Unsent } else { Ended::Current }),
        }
    }
}

/// No mark, or a record that is neither the mark nor later than it. An
/// earlier place in a later record is not behind: the reader went back.
fn behind(record: &Progress, mark: Option<&Mark>) -> bool {
    mark.is_none_or(|mark| !since(record, &mark.record))
}

fn weigh(observed: Option<&RemoteVersion>, live: Option<&Live<'_>>) -> Verdict {
    Verdict::of(observed, live.map(|live| (&live.version, live.predecessor.as_ref())))
}

/// How a pass ends with an offer: only the live record is the Hub's place.
fn waits(offer: &Offer<'_>, live: Option<&Live<'_>>) -> Ended {
    if live.is_some_and(|live| live.version.digest == offer.version.digest) { Ended::Waiting } else { Ended::WaitingOld }
}

fn offer<'a>(live: &Live<'a>, gap: bool) -> Offer<'a> {
    Offer { version: live.version, locator: live.locator, gap }
}

#[inline(never)]
fn clear<'a>(book: Book<'a>) -> Option<Change<'a>> {
    book.amend(|parts| {
        parts.pending = Pending::None;
        true
    })
}

#[inline(never)]
fn save<'a>(book: Book<'a>, edit: &Edit<'a>) -> Step<'a> {
    match book.amend(|parts| edit.make(parts)) {
        Some(change) => Step::Save(change),
        None => Step::Done(Ended::Unsettled),
    }
}
