// SPDX-License-Identifier: MIT

//! What this reader may look at: the roster it trusts, the records that cite
//! it, and where a rotation ends the book pass. Scope is checked before
//! signature verification. Also what Forget says, and the order of a pairing.
use crate::hub_book_state::{Locator, RemoteVersion};
use crate::hub_roster_state::{Change, Chain, Role, Roster};
use crate::hub_rules::Gate;
use crate::hub_slots::Hash;
use crate::hub_wire::{Wire, Writer};

/// The sealed credentials' roster checkpoint.
#[derive(Clone, Copy, Debug)]
pub struct Checkpoint {
    pub collection: Hash,
    pub version: u64,
    pub epoch: u64,
    pub head: Hash,
}

impl Checkpoint {
    /// The older sealed checkpoint remains on the exact adopted lineage.
    pub fn reaches(&self, chain: &Chain, row: Option<&Hash>) -> bool {
        chain.role() != Role::Frozen
            && self.collection == *chain.collection()
            && self.version <= u64::from(chain.version())
            && row == Some(&self.head)
    }

    /// Whether `chain` may adopt the verified `heads`. False if the version
    /// of the checkpoint would get another head. Ask before every adoption:
    /// nothing is written over a head the credentials do not know.
    pub fn admits(&self, chain: &Chain, heads: &[Hash]) -> bool {
        let first = u64::from(chain.version()) + 1;
        let head = match self.version.checked_sub(first) {
            Some(at) => usize::try_from(at).ok().and_then(|at| heads.get(at)),
            None if self.version + 1 == first => Some(chain.head()),
            None => None,
        };
        chain.role() != Role::Frozen
            && self.epoch == chain.epoch()
            && self.collection == *chain.collection()
            && head.is_none_or(|head| *head == self.head)
    }
}

/// The chain holds the sealed credentials' checkpoint. Nothing is decided
/// from a chain before that.
#[derive(Debug)]
pub struct Trust {
    collection: Hash,
    version: u64,
    epoch: u64,
    epoch_start: u64,
    head: Hash,
}

#[derive(Debug)]
pub enum Trusted {
    Yes(Trust),
    /// The chain ends before the checkpoint, or could not be read.
    NotYet,
    /// The chain has another head there: freeze.
    Fork,
    /// Never: a frozen chain, or a checkpoint this version does not read.
    Refused,
}

impl Trust {
    /// `row` is the chain's head at the checkpoint's version, if it has one.
    pub fn check(chain: &Chain, checkpoint: &Checkpoint, row: Option<&Hash>) -> Trusted {
        if chain.role() == Role::Frozen
            || checkpoint.epoch != chain.epoch()
            || checkpoint.version < u64::from(chain.epoch_start())
            || checkpoint.collection != *chain.collection()
        {
            return Trusted::Refused;
        }
        let trust = Self {
            collection: *chain.collection(),
            version: chain.version().into(),
            epoch: chain.epoch(),
            epoch_start: chain.epoch_start().into(),
            head: *chain.head(),
        };
        match trust.head_at(checkpoint.version, |_| row.copied()) {
            None => Trusted::NotYet,
            Some(head) if head != checkpoint.head => Trusted::Fork,
            Some(_) => Trusted::Yes(trust),
        }
    }

    /// The adopted head of a version. `row` is asked only for those between
    /// genesis and the newest.
    fn head_at(&self, version: u64, row: impl FnOnce(u64) -> Option<Hash>) -> Option<Hash> {
        match version {
            0 => Some(self.collection),
            _ if version == self.version => Some(self.head),
            _ if version < self.version => row(version),
            _ => None,
        }
    }

    /// Whether a record's writer is one this reader adopted.
    pub(crate) fn wrote(&self, writer: &Writer, row: impl FnOnce(u64) -> Option<Hash>) -> bool {
        writer.version >= self.epoch_start && self.head_at(writer.version, row) == Some(writer.head)
    }

    pub(crate) fn newest(&self) -> Writer {
        Writer { version: self.version, head: self.head }
    }

    pub(crate) fn epoch(&self) -> u64 {
        self.epoch
    }

    pub(crate) fn collection(&self) -> &Hash {
        &self.collection
    }

    /// Judge a record by its header. `row` gives the chain's head at a
    /// version this reader has adopted.
    pub fn record<W: Wire>(
        &self,
        wire: &W,
        gate: &Gate,
        book: &[u8; 16],
        envelope: &[u8],
        row: impl FnOnce(u64) -> Option<Hash>,
    ) -> Record {
        self.record_with_migration(wire, gate, book, envelope, None, row)
    }

    pub(crate) fn record_with_migration<W: Wire>(
        &self, wire: &W, gate: &Gate, book: &[u8; 16], envelope: &[u8],
        migration: Option<Migration>, row: impl FnOnce(u64) -> Option<Hash>,
    ) -> Record {
        let Some(header) = wire.envelope(envelope) else { return Record::Refused };
        if header.collection != self.collection
            || !gate.covers(&self.collection)
            || header.book != *book
        {
            return Record::Refused;
        }
        if header.epoch > self.epoch {
            return Record::Rotation;
        }
        if header.epoch != self.epoch {
            return Record::Refused;
        }
        let digest = wire.sha256(envelope);
        let writer = match (header.writer, migration) {
            (Some(writer), _) => writer,
            (None, Some(migration)) if migration.digest == digest => migration.writer,
            _ => return Record::Refused,
        };
        if !self.wrote(&writer, row) {
            return Record::Refused;
        }
        Record::Known(Scoped {
            version: RemoteVersion {
                revision: header.revision,
                digest,
                roster_version: writer.version,
                epoch: header.epoch,
                head: writer.head,
            },
            predecessor: header.predecessor,
        })
    }
}

/// Scope of an envelope the platform authenticated against the manifest
/// of a rotation already in this reader's roster.
#[derive(Clone, Copy)]
pub struct Migration {
    pub writer: Writer,
    pub digest: Hash,
}

#[derive(Debug)]
pub enum Record {
    Known(Scoped),
    /// End the pass; save nothing.
    Rotation,
    Refused,
}

/// A record of this book that cites a head this reader adopted. Its
/// signature and text are not checked yet.
#[derive(Debug)]
pub struct Scoped {
    version: RemoteVersion,
    predecessor: Option<Hash>,
}

impl Scoped {
    /// `locator` is what the record opened to under its writer's key.
    pub fn opened(self, locator: Locator<'_>) -> Live<'_> {
        Live { version: self.version, predecessor: self.predecessor, locator }
    }
}

/// The verified live record of a book.
#[derive(Clone, Copy, Debug)]
pub struct Live<'a> {
    pub(crate) version: RemoteVersion,
    pub(crate) predecessor: Option<Hash>,
    pub(crate) locator: Locator<'a>,
}

/// How a signed successor's first bytes stand to the newest adopted head.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Successor {
    /// Verify it, and adopt it before the one after it is looked at.
    Next,
    /// End the pass; save nothing. Not verified.
    Rotation,
    Refused,
}

/// The most bytes `successor` reads.
pub const SUCCESSOR_PREFIX: usize = 8 + 34 + 34 + 1 + 9 + 9;

/// Judge a successor by its core's scope and kind. Its parent must be the
/// newest head, so a fork before a rotation is found first.
pub fn successor(chain: &Chain, bytes: &[u8]) -> Successor {
    let Some((collection, parent, [kind, version, epoch])) = core(bytes) else {
        return Successor::Refused;
    };
    if collection != chain.collection()
        || parent != chain.head()
        || version != u64::from(chain.version()) + 1
    {
        return Successor::Refused;
    }
    match kind {
        1 | 3 | 4 if epoch == chain.epoch() => Successor::Next,
        1..=8 => Successor::Rotation,
        _ => Successor::Refused,
    }
}

/// The collection, the parent, and the kind, version and epoch, of a
/// canonical signed successor's core.
fn core(bytes: &[u8]) -> Option<(&Hash, &Hash, [u64; 3])> {
    // Each array opens with its form's tag. Suite 1 Core has 10 items (suite 1);
    // Suite 2 Core has 11 items (suite 2, trailing min_suite).
    let mut rest = bytes
        .strip_prefix(&[0x83, 4, 0x84, 3, 0x8a, 2, 1, 1])
        .or_else(|| bytes.strip_prefix(&[0x83, 4, 0x84, 3, 0x8b, 2, 1, 2]))?;
    let mut hash = || {
        let (hash, after) = rest.strip_prefix(&[0x58, 0x20])?.split_first_chunk()?;
        rest = after;
        Some(hash)
    };
    let (collection, parent) = (hash()?, hash()?);
    let mut numbers = [0; 3];
    for number in &mut numbers {
        (*number, rest) = uint(rest)?;
    }
    Some((collection, parent, numbers))
}

/// A canonical unsigned integer.
fn uint(bytes: &[u8]) -> Option<(u64, &[u8])> {
    let (&head, rest) = bytes.split_first()?;
    let (width, least) = match head {
        0..=23 => return Some((head.into(), rest)),
        24 => (1, 24),
        25 => (2, 1 << 8),
        26 => (4, 1 << 16),
        27 => (8, 1 << 32),
        _ => return None,
    };
    let (bytes, rest) = rest.split_at_checked(width)?;
    let value = bytes.iter().fold(0, |value, &byte| value << 8 | u64::from(byte));
    (value >= least).then_some((value, rest))
}

/// What the Forget page says of this reader. Forget always warns: the card's
/// roster may be older than a hand-over, and nothing sealed would show it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MainReader {
    This,
    Another,
    /// Missing or unreadable.
    Unknown,
}

impl MainReader {
    /// `newest` is the roster's newest body or genesis, `device` this
    /// reader's sealed ID.
    pub fn of<W: Wire>(wire: &W, newest: Option<&[u8]>, device: &[u8; 16]) -> Self {
        match newest.and_then(|newest| wire.authority(newest)) {
            Some(authority) if authority == *device => Self::This,
            Some(_) => Self::Another,
            None => Self::Unknown,
        }
    }
}

#[derive(Clone, Copy)]
pub enum Pairing {
    None,
    Continue,
    /// The journal no longer waits: clear the step at the next save.
    Clear(Change<'static>),
    /// Set up starts again, after this clears the step the chain holds.
    Restart(Option<Change<'static>>),
    /// The chain is frozen: only Forget ends that.
    Frozen,
}

/// The journal decides a pairing; the roster only holds its transcript.
/// `attempt` is the one a Pending journal waits for, and `held` the SHA-256
/// of the stored transcript, if there is one.
pub fn pairing(attempt: Option<&Hash>, roster: &Roster, held: Option<&Hash>) -> Pairing {
    let (joining, frozen) = match roster {
        Roster::Empty => (false, false),
        Roster::Joining { .. } => (true, false),
        Roster::Known(chain) => (chain.role() == Role::Joining, chain.role() == Role::Frozen),
    };
    match (attempt, joining) {
        (None, false) => Pairing::None,
        (None, true) => Change::settle(roster).map_or(Pairing::None, Pairing::Clear),
        (Some(_), _) if frozen => Pairing::Frozen,
        (Some(_), true) if attempt == held => Pairing::Continue,
        (Some(_), _) => Pairing::Restart(Change::settle(roster)),
    }
}
