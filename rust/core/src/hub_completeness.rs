// SPDX-License-Identifier: MIT

//! Check a frozen inventory against the prior rotation and the local scan.
use crate::hub_observations::{Book, Observation};
use crate::hub_slots::Hash;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Carried {
    pub source: Observation,
    pub replacement: Hash,
}

/// The network streams expose only rows whose page proofs have been verified.
/// Each stream ends with None only when its authenticated range is exhausted.
pub trait Streams {
    type Error;
    fn inventory(&mut self) -> Result<Option<Observation>, Self::Error>;
    fn carried(&mut self) -> Result<Option<Carried>, Self::Error>;
    fn local(&mut self) -> Result<Option<Observation>, Self::Error>;
}

#[derive(Debug, Eq, PartialEq)]
pub enum Error<E> {
    Stream(E),
    Count,
    Order,
    Omitted,
    Regression,
    Conflict,
    Failed,
}

#[derive(Debug, Eq, PartialEq)]
pub struct Covered {
    pub source: Observation,
    /// A one-step advance must open with this exact predecessor.
    pub predecessor: Option<Hash>,
}

#[derive(Clone)]
enum Head<T> {
    Unread,
    Row(T),
    End,
}

impl<T> Head<T> {
    fn fill<E>(&mut self, fetch: impl FnOnce() -> Result<Option<T>, E>) -> Result<(), Error<E>> {
        if matches!(self, Self::Unread) {
            *self = match fetch().map_err(Error::Stream)? {
                Some(row) => Self::Row(row),
                None => Self::End,
            };
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum State {
    Reading,
    Done,
    Failed,
}

#[derive(Clone)]
pub struct Completeness {
    inventory_left: u32,
    carried_left: u32,
    last: Option<Book>,
    carried: Head<Carried>,
    local_head: Head<Observation>,
    state: State,
}

impl Completeness {
    /// At resume, the caller has verified the skipped page ranges and seeks
    /// both evidence streams strictly past the authenticated last book.
    pub fn new(inventory_left: u32, carried_left: u32, last: Option<Book>) -> Self {
        Self { inventory_left, carried_left, last, carried: Head::Unread, local_head: Head::Unread, state: State::Reading }
    }

    pub fn carried_left(&self) -> u32 {
        self.carried_left
    }

    #[inline(never)]
    pub fn next<S: Streams>(&mut self, streams: &mut S) -> Result<Option<Covered>, Error<S::Error>> {
        match self.state {
            State::Done => return Ok(None),
            State::Failed => return Err(Error::Failed),
            State::Reading => {}
        }
        let result = self.advance(streams);
        if result.is_err() {
            self.state = State::Failed;
        }
        result
    }

    fn advance<S: Streams>(&mut self, streams: &mut S) -> Result<Option<Covered>, Error<S::Error>> {
        if self.inventory_left == 0 {
            self.end(streams)?;
            return Ok(None);
        }
        self.carried.fill(|| streams.carried())?;
        self.local_head.fill(|| streams.local())?;
        if matches!(self.carried, Head::End) && self.carried_left != 0 {
            return Err(Error::Count);
        }
        let source = streams.inventory().map_err(Error::Stream)?.ok_or(Error::Count)?;
        self.inventory_left -= 1;
        if source.revision == 0 || self.last.is_some_and(|last| last >= source.book) {
            return Err(Error::Order);
        }
        if let Head::Row(row) = &self.carried && row.source.book < source.book {
            return Err(Error::Omitted);
        }
        if let Head::Row(row) = &self.local_head && row.book < source.book {
            return Err(Error::Omitted);
        }

        let mut evidence = Evidence { versions: [(0, [0; 32]); 4], len: 0 };
        if let Head::Row(row) = &self.carried && row.source.book == source.book {
            self.carried_left = self.carried_left.checked_sub(1).ok_or(Error::Count)?;
            let revision = row.source.revision.checked_add(1).ok_or(Error::Regression)?;
            evidence.observe(&source, &row.source)?;
            evidence.observe(&source, &Observation { revision, digest: row.replacement, ..row.source })?;
            self.carried = Head::Unread;
        }
        let mut local_revision = 0;
        let mut local_count = 0;
        while let Head::Row(row) = &self.local_head {
            if row.book > source.book { break; }
            if row.book < source.book || row.revision <= local_revision || local_count == 2 {
                return Err(Error::Order);
            }
            evidence.observe(&source, row)?;
            local_revision = row.revision;
            local_count += 1;
            self.local_head = Head::Unread;
            self.local_head.fill(|| streams.local())?;
        }
        // Check the tail before the last source can be staged and checkpointed.
        // Otherwise a caller could reach the source count with unmerged evidence.
        if self.inventory_left == 0 {
            self.end(streams)?;
        }
        self.last = Some(source.book);
        Ok(Some(Covered { source, predecessor: evidence.predecessor(source.revision) }))
    }

    fn end<S: Streams>(&mut self, streams: &mut S) -> Result<(), Error<S::Error>> {
        if self.carried_left != 0 || streams.inventory().map_err(Error::Stream)?.is_some() {
            return Err(Error::Count);
        }
        self.carried.fill(|| streams.carried())?;
        self.local_head.fill(|| streams.local())?;
        if matches!(self.carried, Head::Row(_)) || matches!(self.local_head, Head::Row(_)) {
            return Err(Error::Omitted);
        }
        self.state = State::Done;
        Ok(())
    }
}

struct Evidence {
    versions: [(u32, Hash); 4],
    len: usize,
}

impl Evidence {
    fn observe<E>(&mut self, source: &Observation, old: &Observation) -> Result<(), Error<E>> {
        if old.revision == 0 || old.revision > source.revision {
            return Err(Error::Regression);
        }
        if old.revision == source.revision && old.digest != source.digest
            || self.versions[..self.len].iter().any(|&(rev, digest)| rev == old.revision && digest != old.digest)
        {
            return Err(Error::Conflict);
        }
        self.versions[self.len] = (old.revision, old.digest);
        self.len += 1;
        Ok(())
    }

    fn predecessor(&self, rev: u32) -> Option<Hash> {
        self.versions[..self.len].iter().find_map(|&(seen, digest)| (seen == rev - 1).then_some(digest))
    }
}
