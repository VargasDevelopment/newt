// SPDX-License-Identifier: MIT

//! The Hub roster this reader verified, `.nhr` (`NHR2`, 68,096 B, with
//! transparent non-destructive read and atomic migration from `NHR1`, 16,896 B):
//! the head of every version from genesis to the newest, that head's signed
//! body, and one step in progress. Integers are little-endian.
//!
//! A whole record is never in memory. A write copies the chosen slot sector
//! by sector under one `Change`, which only exists when it keeps every rule.
use crate::durable::Choice;
use crate::hub_slots::migrate::put_migrated;
use crate::hub_slots::{
    Begin, Hash, Intact, SECTOR, Saved, Sector, Seen, Session, SlotFile, Target, Wrote, choose,
    overlay, put_with_legacy, scan, sized, unwritten, zero,
};
use crate::hub_wire::{Body, Wire};

#[path = "hub_roster_state/layout.rs"]
mod layout;
pub use layout::{
    FILE_BYTES, MAX_BODY, MAX_BODY_V2, MAX_GENESIS, MAX_GENESIS_V2, MAX_SUCCESSOR,
    MAX_SUCCESSOR_V2, MAX_TRANSCRIPT, MAX_TRANSCRIPT_V2, MAX_WRAP, PART, Part, V1_FILE_BYTES,
    V1_MAX_WRAP, V1_PART, V1_SLOT_BYTES, VERSIONS,
};
use layout::{
    COLLECTION, COUNT, EPOCH_START, FIELDS_END, FROZEN, Format, HEAD, NEWEST, ROLE, STAGED, Spec,
    TABLE, V1_SPEC, V2_SPEC, WRAP_BYTES, WRAPS, clear_step, draw_sized, draw_zero, map_v1_to_v2,
};

/// The newest `.nhr` slot format version this firmware reads.
/// Format 1 is epoch 0, format 2 is rotated epochs, and format 3 carries
/// `Role::Kept` and format 4 carries the file-free join envelope.
/// Older firmware fails closed with `Read::Newer` for these new steps.
pub const LATEST_VERSION: u32 = V2_SPEC.layout.latest;

/// A local envelope distinguishes a rendezvous ID from its signing grant.
/// Legacy entries begin with a canonical CBOR transcript, never 0xff.
pub const JOIN_PREFIX: usize = 17;
pub const MAX_JOIN_RECORD: usize = JOIN_PREFIX + MAX_TRANSCRIPT;
pub const MAX_JOIN_RECORD_V2: usize = JOIN_PREFIX + MAX_TRANSCRIPT_V2;

fn code_join(bytes: &[u8]) -> bool { bytes.first() == Some(&0xff) }

pub fn join_transcript(bytes: &[u8]) -> Option<(Option<[u8; 16]>, &[u8])> {
    if code_join(bytes) {
        let (header, transcript) = bytes.split_at_checked(JOIN_PREFIX)?;
        let id: [u8; 16] = header[1..].try_into().ok()?;
        (id != [0; 16]).then_some((Some(id), transcript))
    } else {
        Some((None, bytes))
    }
}

const ROLE_STAGED: u8 = 1;
const ROLE_JOINING: u8 = 2;
const ROLE_KEPT: u8 = 3;
const CODE_JOIN_FORMAT: u32 = 4;

/// The one step in progress.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Role {
    None,
    /// The Hub showed two histories. Nothing is sent or adopted again.
    Frozen,
    /// A signed successor of the newest head, with its wraps, to send.
    Staged,
    /// A pairing this reader approved and has not seen finished.
    Joining,
    /// The signed successor that produced the newest head, with its wraps,
    /// kept until a later verified state change supersedes it so the authority
    /// can re-send if the Hub is one version behind.
    Kept,
}

/// The verified chain.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Chain {
    collection: Hash,
    version: u8,
    epoch: u64,
    epoch_start: u8,
    head: Hash,
    role: Role,
    staged_head: Hash,
}

impl Chain {
    pub fn collection(&self) -> &Hash {
        &self.collection
    }
    pub fn version(&self) -> u8 {
        self.version
    }
    pub fn epoch(&self) -> u64 {
        self.epoch
    }
    pub fn epoch_start(&self) -> u8 {
        self.epoch_start
    }
    pub fn head(&self) -> &Hash {
        &self.head
    }
    pub fn role(&self) -> Role {
        self.role
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Roster {
    /// Nothing known: a fresh, forgotten, missing or corrupt record.
    Empty,
    /// A pairing in progress and no chain yet.
    Joining { collection: Hash },
    Known(Chain),
}

impl Roster {
    fn collection(&self) -> Option<&Hash> {
        match self {
            Self::Empty => None,
            Self::Joining { collection } => Some(collection),
            Self::Known(chain) => Some(&chain.collection),
        }
    }
}

/// Buffers a read or write borrows.
pub struct Work<'b> {
    pub part: &'b mut Part,
    pub sector: &'b mut Sector,
}

/// Scope and sequence common to every successor saved in this layout.
fn follows(body: &Body, collection: &Hash, version: u8, parent: &Hash) -> bool {
    body.collection == *collection
        && body.parent == *parent
        && body.version == u64::from(version) + 1
        && version < VERSIONS
}

fn regular(body: &Body, epoch: u64) -> bool {
    body.epoch == epoch && matches!(body.kind, 1 | 3 | 4) && !body.manifest
}

fn removal(body: &Body) -> bool {
    matches!(body.kind, 2 | 8) && body.epoch != 0 && body.manifest
}

/// Authenticate an exact signed removal against the current stored head.
pub trait VerifyRemoval {
    fn verify(&mut self, parent: &Chain, signed: &[u8]) -> bool;
}

/// A signed successor this reader may hold to send: an added device with its
/// wrap, or a hand-over with both.
fn staged<W: Wire>(wire: &W, bytes: &[u8], max_successor: usize, chain: (&Hash, u8, &Hash, u64)) -> Option<Body> {
    let (collection, version, head, epoch) = chain;
    let bytes = (bytes.len() <= max_successor).then(|| wire.successor(bytes))??;
    let body = wire.body(bytes)?;
    let wraps = match body.kind {
        1 => 1,
        3 => 2,
        _ => return None,
    };
    (follows(&body, collection, version, head) && regular(&body, epoch) && body.issued_count == wraps).then_some(body)
}

/// Each wrap is the one the successor commits to, in its order.
fn wraps_match<'b, W: Wire>(
    wire: &W,
    body: &Body,
    max_wrap: usize,
    mut wraps: impl ExactSizeIterator<Item = &'b [u8]>,
) -> bool {
    wraps.len() == body.issued_count
        && body.issued[..body.issued_count].iter().all(|issued| {
            wraps.next().is_some_and(|wrap| {
                wrap.len() <= max_wrap && wire.wrap(wrap) && wire.sha256(wrap) == *issued
            })
        })
}

/// The collection of a pairing that can end in this layout.
fn joins<W: Wire>(wire: &W, bytes: &[u8], max_transcript: usize) -> Option<Hash> {
    let (_, transcript) = join_transcript(bytes)?;
    let start = (transcript.len() <= max_transcript).then(|| wire.transcript(transcript))??;
    ((start.epoch == 0 || start.epoch < start.version) && start.version < u64::from(VERSIONS) && start.collection != [0; 32])
        .then_some(start.collection)
}

/// One slot's content, checked as its sectors go by.
struct Check<'w, W: Wire> {
    wire: &'w W,
    spec: &'static Spec,
    part: &'w mut Part,
    valid: bool,
    collection: Hash,
    flags: [u8; 3],
    version: u16,
    epoch: u64,
    epoch_start: u8,
    /// The newest head and the one before it.
    heads: [Hash; 2],
    body: Option<Body>,
    staged_head: Hash,
    code_join: bool,
}

impl<'w, W: Wire> Check<'w, W> {
    fn new(wire: &'w W, spec: &'static Spec, part: &'w mut Part) -> Self {
        Self {
            wire,
            spec,
            part,
            valid: true,
            collection: [0; 32],
            flags: [0; 3],
            version: 0,
            epoch: 0,
            epoch_start: 0,
            heads: [[0; 32]; 2],
            body: None,
            staged_head: [0; 32],
            code_join: false,
        }
    }

    fn sector(&mut self, index: usize, sector: &Sector) {
        let start = index * SECTOR;
        if index == 0 {
            self.header(sector);
        }
        for (at, row) in sector.as_chunks::<32>().0.iter().enumerate() {
            let at = start + at * 32;
            if (TABLE..NEWEST).contains(&at) {
                self.row((at - TABLE) / 32 + 1, row);
            }
        }
        // One buffer takes each part in turn, so a part is judged before the next begins.
        if self.collect(start, sector, self.spec.newest..self.spec.staged) {
            self.newest();
        }
        if self.collect(start, sector, self.spec.staged..self.spec.wraps) {
            self.staged();
        }
        if self.collect(start, sector, self.spec.wraps..self.spec.fields_end) {
            self.wraps();
        }
        let spare = self.spec.fields_end.max(start).min(start + SECTOR) - start;
        let end = self.spec.sum.max(start).min(start + SECTOR) - start;
        self.valid &= spare >= end || zero(&sector[spare..end]);
    }

    fn known(&self) -> bool {
        self.flags[0] == 1
    }

    fn header(&mut self, sector: &Sector) {
        self.collection.copy_from_slice(&sector[COLLECTION..HEAD]);
        self.flags.copy_from_slice(&sector[HEAD..FROZEN + 1]);
        self.version = u16::from_le_bytes([sector[COUNT], sector[COUNT + 1]]);
        self.epoch_start = sector[EPOCH_START];
        let [head, role, frozen] = self.flags;
        let has_collection = self.collection != [0; 32];
        self.heads[0] = self.collection;
        self.valid = zero(&sector[12..COLLECTION])
            && zero(&sector[EPOCH_START + 1..COUNT])
            && zero(&sector[COUNT + 2..TABLE])
            && head <= 1
            && role <= ROLE_KEPT
            && frozen <= 1
            && self.version <= u16::from(VERSIONS)
            && u16::from(self.epoch_start) <= self.version
            && (frozen == 0 || role == 0)
            && if head == 1 {
                has_collection && (role != ROLE_KEPT || self.version >= 1)
            } else {
                self.version == 0
                    && frozen == 0
                    && role != ROLE_STAGED
                    && role != ROLE_KEPT
                    && has_collection == (role == ROLE_JOINING)
            };
    }

    fn row(&mut self, version: usize, row: &Hash) {
        let used = version <= usize::from(self.version);
        self.valid &= used == (*row != [0; 32]);
        if used {
            self.heads = [*row, self.heads[0]];
        }
    }

    /// Copy a part's bytes. True with its last one.
    fn collect(&mut self, start: usize, sector: &Sector, part: core::ops::Range<usize>) -> bool {
        let (from, to) = (part.start.max(start), part.end.min(start + SECTOR));
        if from >= to {
            return false;
        }
        self.part[from - part.start..to - part.start]
            .copy_from_slice(&sector[from - start..to - start]);
        to == part.end
    }

    fn newest(&mut self) {
        if !self.valid {
            return;
        }
        let ok = (|| {
            let part = &self.part[..self.spec.part];
            if !self.known() {
                return zero(part);
            }
            let Some(bytes) = sized(part) else { return false };
            let [head, parent] = &self.heads;
            self.wire.sha256(bytes) == *head
                && match self.version {
                    0 => bytes.len() <= self.spec.max_genesis && self.wire.genesis(bytes),
                    version => {
                        bytes.len() <= self.spec.max_body
                            && self.wire.body(bytes).is_some_and(|body| {
                                self.epoch = body.epoch;
                                follows(&body, &self.collection, version as u8 - 1, parent)
                                    && if self.epoch_start != 0 && u16::from(self.epoch_start) == version {
                                        removal(&body)
                                    } else {
                                        regular(&body, self.epoch)
                                    }
                            })
                    }
                }
        })();
        self.valid &= ok;
    }

    fn staged(&mut self) {
        if !self.valid {
            return;
        }
        let part = &self.part[..self.spec.part];
        match self.flags[1] {
            ROLE_STAGED => {
                let chain = (&self.collection, self.version as u8, &self.heads[0], self.epoch);
                let parsed = sized(part).and_then(|bytes| {
                    let body = staged(self.wire, bytes, self.spec.max_successor, chain)?;
                    let head = self.wire.sha256(self.wire.successor(bytes)?);
                    Some((body, head))
                });
                if let Some((body, head)) = parsed {
                    self.body = Some(body);
                    self.staged_head = head;
                } else {
                    self.valid = false;
                }
            }
            ROLE_KEPT => {
                let parent_chain = (&self.collection, self.version as u8 - 1, &self.heads[1], self.epoch);
                self.body = sized(part).and_then(|bytes| {
                    let body = staged(self.wire, bytes, self.spec.max_successor, parent_chain)?;
                    (self.wire.sha256(self.wire.successor(bytes)?) == self.heads[0]).then_some(body)
                });
                self.valid = self.body.is_some();
            }
            ROLE_JOINING => {
                let transcript = sized(part);
                self.code_join = transcript.is_some_and(code_join);
                self.valid = transcript.and_then(|bytes| joins(self.wire, bytes, self.spec.max_transcript))
                    == Some(self.collection);
            }
            _ => self.valid = zero(part),
        }
    }

    fn wraps(&mut self) {
        let width = self.spec.fields_end - self.spec.wraps;
        let Some(body) = self.body.filter(|_| self.valid) else {
            self.valid = self.valid && zero(&self.part[..width]);
            return;
        };
        let count = body.issued_count;
        let used = 2 + count * self.spec.wrap_bytes;
        let mut wraps = [&[][..]; 2];
        for (wrap, bytes) in wraps.iter_mut().zip(self.part[2..used].chunks_exact(self.spec.wrap_bytes)) {
            let Some(bytes) = sized(bytes) else {
                self.valid = false;
                return;
            };
            *wrap = bytes;
        }
        self.valid = self.part[..2] == [count as u8, 0]
            && zero(&self.part[used..width])
            && wraps_match(self.wire, &body, self.spec.max_wrap, wraps[..count].iter().copied());
    }

    fn finish(&self, format: u32) -> Option<Roster> {
        let [head, role, frozen] = self.flags;
        let role = match (frozen, role) {
            (1, _) => Role::Frozen,
            (_, ROLE_STAGED) => Role::Staged,
            (_, ROLE_JOINING) => Role::Joining,
            (_, ROLE_KEPT) => Role::Kept,
            _ => Role::None,
        };
        let expected = if self.code_join { CODE_JOIN_FORMAT }
            else if role == Role::Kept { 3 } else if self.epoch != 0 { 2 } else { 1 };
        // The pairing-only preview wrote the same envelope in the epoch's format.
        let compatible = self.code_join && format == if self.epoch != 0 { 2 } else { 1 };
        (self.valid && (format == expected || compatible)
            && (self.epoch_start != 0) == (self.epoch != 0))
        .then(|| match (head, role) {
            (0, Role::Joining) => Roster::Joining { collection: self.collection },
            (0, _) => Roster::Empty,
            _ => Roster::Known(Chain {
                collection: self.collection,
                version: self.version as u8,
                epoch: self.epoch,
                epoch_start: self.epoch_start,
                head: self.heads[0],
                role,
                staged_head: self.staged_head,
            }),
        })
    }
}

/// Stream one slot straight into `slot_out` and `roster_out` so no intermediate
/// copy of `(Intact, Roster)` sits in `scan_format`'s frame. Returns false on card I/O failure.
fn read_slot<F: SlotFile + ?Sized, W: Wire>(
    file: &mut F,
    wire: &W,
    spec: &'static Spec,
    slot: usize,
    work: &mut Work<'_>,
    slot_out: &mut Option<Intact>,
    roster_out: &mut Option<(Roster, bool)>,
) -> bool {
    let mut check = Check::new(wire, spec, work.part);
    let Some(read) = scan::<F, W::Digest>(file, spec.layout, slot, work.sector, &mut |index, sector| {
        check.sector(index, sector);
    }) else {
        return false;
    };
    if let Some(intact) = read {
        *slot_out = Some(intact);
        *roster_out = check.finish(intact.version).filter(|_| !intact.newer).map(|roster| (roster, check.code_join));
    }
    true
}

/// A record that was read. A save replaces exactly this one.
#[derive(Debug, Eq, PartialEq)]
pub struct Stored {
    roster: Roster,
    seen: Seen,
    code_join: bool,
    format: Format,
}

impl Stored {
    pub fn roster(&self) -> &Roster {
        &self.roster
    }

    /// Whether this record, read again after a save, is the one that save
    /// wrote: its chosen slot, with the checksum the save computed. Any other
    /// record is not, whatever it holds.
    pub fn holds(&self, wrote: Wrote) -> bool {
        self.seen.chose(wrote)
    }
}

/// A record only a warned Forget may replace.
#[derive(Debug, Eq, PartialEq)]
pub struct Newer(Seen, Format);

#[derive(Debug, Eq, PartialEq)]
pub enum Read {
    Roster(Stored),
    /// Never used, so it reads as empty; the first save replaces both slots.
    OtherCollection(Stored),
    /// No connection, set-up or pairing.
    Newer(Newer),
    /// Two valid records, neither provably the newer.
    Ambiguous,
    /// A larger file, or not a file: never written.
    Kept,
    Failed,
}

struct RosterScan {
    slots: [Option<Intact>; 2],
    rosters: [Option<(Roster, bool)>; 2],
}

fn scan_format<F: SlotFile + ?Sized, W: Wire>(
    file: &mut F,
    wire: &W,
    format: Format,
    work: &mut Work<'_>,
    out: &mut RosterScan,
) -> bool {
    let spec = format.spec();
    out.slots = [None; 2];
    out.rosters = [None; 2];
    for slot in [0, 1] {
        if !read_slot::<F, W>(file, wire, spec, slot, work, &mut out.slots[slot], &mut out.rosters[slot]) {
            return false;
        }
    }
    true
}

/// Read the record of `collection`.
pub fn read<F: SlotFile + ?Sized, W: Wire>(
    file: &mut F,
    wire: &W,
    collection: &Hash,
    work: &mut Work<'_>,
) -> Read {
    let session = Session(file);
    let empty = |seen, format| Stored { roster: Roster::Empty, seen, code_join: false, format };
    match session.0.begin(false) {
        Begin::Ready => {}
        Begin::Missing => return Read::Roster(empty(Seen::EMPTY, Format::V2)),
        Begin::Kept => return Read::Kept,
        Begin::Failed => return Read::Failed,
    }
    // Require the full v2 file (two slots plus trailing barrier sector) before
    // treating the file as v2, matching CardFile's Session::Legacy boundary.
    let has_v2 = session.0.sectors() >= 2 * V2_SPEC.layout.sectors + 1;
    let mut scan_out = RosterScan { slots: [None; 2], rosters: [None; 2] };
    let format = if has_v2 {
        if !scan_format::<F, W>(session.0, wire, Format::V2, work, &mut scan_out) {
            return Read::Failed;
        }
        if scan_out.slots != [None; 2] {
            Format::V2
        } else {
            if !scan_format::<F, W>(session.0, wire, Format::V1, work, &mut scan_out) {
                return Read::Failed;
            }
            if scan_out.slots != [None; 2] { Format::V1 } else { Format::V2 }
        }
    } else {
        if !scan_format::<F, W>(session.0, wire, Format::V1, work, &mut scan_out) {
            return Read::Failed;
        }
        Format::V1
    };
    let RosterScan { slots, rosters } = scan_out;
    let newer = slots.map(|slot| slot.is_some_and(|slot: Intact| slot.newer));
    if newer != [false; 2] {
        // Forget writes the Newer slot last, and the newest of two: the
        // firmware that owns them must never find the older one standing.
        let kept = usize::from(choose(&slots, newer) == Choice::Slot(1));
        return Read::Newer(Newer(Seen { slots, chosen: Some(kept), replace: true }, format));
    }
    match choose(&slots, rosters.map(|roster| roster.is_some())) {
        Choice::Ambiguous => Read::Ambiguous,
        Choice::Empty => Read::Roster(empty(Seen { slots, ..Seen::EMPTY }, format)),
        Choice::Slot(chosen) => {
            let (roster, code_join) = rosters[chosen].unwrap_or((Roster::Empty, false));
            let other = roster.collection().is_some_and(|stored| stored != collection);
            let seen = Seen { slots, chosen: Some(chosen), replace: other };
            if other {
                Read::OtherCollection(empty(seen, format))
            } else {
                Read::Roster(Stored { roster, seen, code_join, format })
            }
        }
    }
}

/// A part of the chosen record.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Piece {
    /// The newest head's signed body, or genesis.
    Newest,
    /// The staged signed successor, or the pairing's transcript.
    Staged,
    Wrap(u8),
}

/// Stream the stored slot again. False unless it is still what was read.
fn stream<F: SlotFile + ?Sized, W: Wire>(
    file: &mut F,
    stored: &Stored,
    sector: &mut Sector,
    each: &mut dyn FnMut(usize, &Sector),
) -> bool {
    let session = Session(file);
    let Some(chosen) = stored.seen.chosen.filter(|_| !stored.seen.replace) else {
        return false;
    };
    let Some(expected) = stored.seen.slots[chosen].as_ref() else {
        return false;
    };
    session.0.begin(false) == Begin::Ready
        && matches!(
            scan::<F, W::Digest>(session.0, stored.format.spec().layout, chosen, sector, each),
            Some(Some(ref read)) if read == expected
        )
}

/// One part of the record that was read, into `work`. None if it is absent or
/// the card changed.
pub fn piece<'w, F: SlotFile + ?Sized, W: Wire>(
    file: &mut F,
    stored: &Stored,
    piece: Piece,
    work: &'w mut Work<'_>,
) -> Option<&'w [u8]> {
    let spec = stored.format.spec();
    let (at, bytes) = match piece {
        Piece::Newest => (spec.newest, spec.part),
        Piece::Staged => (spec.staged, spec.part),
        Piece::Wrap(i @ 0..=1) => (spec.wraps + 2 + usize::from(i) * spec.wrap_bytes, spec.wrap_bytes),
        Piece::Wrap(_) => return None,
    };
    let part = &mut work.part[..bytes];
    let same = stream::<F, W>(file, stored, work.sector, &mut |index, sector| {
        let start = index * SECTOR;
        let (from, to) = (at.max(start), (at + bytes).min(start + SECTOR));
        if from < to {
            part[from - at..to - at].copy_from_slice(&sector[from - start..to - start]);
        }
    });
    sized(&work.part[..bytes]).filter(|bytes| same && !bytes.is_empty())
}

/// The heads of versions `first` on, into `heads`, from the record that was
/// read. Version 0 is the collection; a version past the newest reads as zero.
pub fn heads<F: SlotFile + ?Sized, W: Wire>(
    file: &mut F,
    stored: &Stored,
    first: u8,
    heads: &mut [Hash],
    sector: &mut Sector,
) -> bool {
    heads.fill([0; 32]);
    let Roster::Known(chain) = stored.roster else { return false };
    if let (0, Some(genesis)) = (first, heads.first_mut()) {
        *genesis = chain.collection;
    }
    stream::<F, W>(file, stored, sector, &mut |index, sector| {
        for (at, row) in sector.as_chunks::<32>().0.iter().enumerate() {
            let at = index * SECTOR + at * 32;
            if (TABLE..NEWEST).contains(&at)
                && let Some(slot) = ((at - TABLE) / 32 + 1).checked_sub(usize::from(first))
                && let Some(head) = heads.get_mut(slot)
            {
                *head = *row;
            }
        }
    })
}

/// One edit of the record that was read. Only `Change::…` constructors make
/// one, each for exactly the roster it was checked against.
#[derive(Clone, Copy)]
pub struct Change<'a> {
    from: Roster,
    edit: Edit<'a>,
}

#[derive(Clone, Copy)]
enum StepEdit {
    Keep,
    MarkKept,
    Clear,
}

#[derive(Clone, Copy)]
enum Edit<'a> {
    Begin { collection: Hash, genesis: &'a [u8] },
    Adopt { first: u8, epoch_start: u8, heads: &'a [Hash], body: &'a [u8], step: StepEdit },
    Freeze,
    Stage { successor: &'a [u8], wraps: &'a [&'a [u8]] },
    Join { collection: Hash, transcript: &'a [u8] },
    Settle,
}

impl<'a> Change<'a> {
    /// Start a chain at its genesis. A pairing in progress goes on.
    pub fn begin<W: Wire>(wire: &W, from: &Roster, genesis: &'a [u8]) -> Option<Self> {
        let collection = wire.sha256(genesis);
        let fits = match from {
            Roster::Empty => true,
            Roster::Joining { collection: joining } => *joining == collection,
            Roster::Known(_) => false,
        };
        (fits && collection != [0; 32] && genesis.len() <= MAX_GENESIS_V2 && wire.genesis(genesis))
            .then_some(Self { from: *from, edit: Edit::Begin { collection, genesis } })
    }

    /// Adopt verified successors: their heads in order, and the last one's
    /// signed body. Adopting the exact staged successor keeps its signed bytes
    /// and wraps (`Role::Kept`) so the authority can re-send if the Hub is one
    /// version behind; any other adoption clears an older staged or kept step.
    pub fn adopt<W: Wire>(
        wire: &W,
        from: &Roster,
        heads: &'a [Hash],
        body: &'a [u8],
    ) -> Option<Self> {
        let Roster::Known(chain) = from else { return None };
        let (last, before) = heads.split_last()?;
        let parent = before.last().unwrap_or(&chain.head);
        let version = chain.version.checked_add(u8::try_from(before.len()).ok()?)?;
        let step = match chain.role {
            Role::Staged if heads == [chain.staged_head] => StepEdit::MarkKept,
            Role::Staged | Role::Kept => StepEdit::Clear,
            Role::None | Role::Joining | Role::Frozen => StepEdit::Keep,
        };
        (chain.role != Role::Frozen
            && body.len() <= MAX_BODY_V2
            && heads.iter().all(|head| *head != [0; 32])
            && wire.sha256(body) == *last
            && wire.body(body).is_some_and(|b| follows(&b, &chain.collection, version, parent) && regular(&b, chain.epoch)))
        .then_some(Self {
            from: *from,
            edit: Edit::Adopt {
                first: chain.version + 1,
                epoch_start: chain.epoch_start,
                heads,
                body,
                step,
            },
        })
    }

    /// A fully verified enrollment chain starts at genesis and ends at the
    /// compared peer's signed add. Only a pending join can initialize it.
    pub fn enroll_rotated<W: Wire>(
        wire: &W, from: &Roster, heads: &'a [Hash], body: &'a [u8],
        epoch_start: u8,
    ) -> Option<Self> {
        let Roster::Known(chain) = from else { return None };
        if chain.role != Role::Joining || chain.version != 0 || epoch_start == 0
            || usize::from(epoch_start) >= heads.len() || heads.len() > usize::from(VERSIONS)
            || body.len() > MAX_BODY_V2
        {
            return None;
        }
        let (last, before) = heads.split_last()?;
        let parent = before.last()?;
        let next = wire.body(body)?;
        (heads.iter().all(|head| *head != [0; 32])
            && wire.sha256(body) == *last
            && follows(&next, &chain.collection, before.len() as u8, parent)
            && next.kind == 1 && next.epoch != 0 && !next.manifest)
        .then_some(Self { from: *from, edit: Edit::Adopt {
            first: 1, epoch_start, heads, body, step: StepEdit::Keep,
        } })
    }

    /// Adopt exactly one removal. Authentication runs only after local
    /// scope, sequence and epoch checks. The old slot survives the write.
    pub fn rotate<W: Wire>(
        wire: &W, from: &Roster, signed: &'a [u8], head: &'a Hash,
        verifier: &mut impl VerifyRemoval,
    ) -> Option<Self> {
        let Roster::Known(chain) = from else { return None };
        if !matches!(chain.role, Role::None | Role::Kept) || signed.len() > MAX_SUCCESSOR_V2 {
            return None;
        }
        let body = wire.successor(signed)?;
        let next = wire.body(body)?;
        let epoch = chain.epoch.checked_add(1)?;
        let step = if chain.role == Role::Kept { StepEdit::Clear } else { StepEdit::Keep };
        (follows(&next, &chain.collection, chain.version, &chain.head)
            && body.len() <= MAX_BODY_V2
            && removal(&next) && next.epoch == epoch
            && wire.sha256(body) == *head
            && verifier.verify(chain, signed))
        .then_some(Self { from: *from, edit: Edit::Adopt {
            first: chain.version + 1, epoch_start: chain.version + 1,
            heads: core::slice::from_ref(head), body, step,
        } })
    }

    /// Stop for good: the Hub showed another history. Drops any step in progress.
    pub fn freeze(from: &Roster) -> Option<Self> {
        matches!(from, Roster::Known(_)).then_some(Self { from: *from, edit: Edit::Freeze })
    }

    /// Hold a signed successor of the newest head before sending it.
    /// Supersedes a kept copy of the previous change once the next change is staged.
    pub fn stage<W: Wire>(
        wire: &W,
        from: &Roster,
        successor: &'a [u8],
        wraps: &'a [&'a [u8]],
    ) -> Option<Self> {
        let Roster::Known(chain) = from else { return None };
        let place = (&chain.collection, chain.version, &chain.head, chain.epoch);
        let body = staged(wire, successor, MAX_SUCCESSOR_V2, place)?;
        (matches!(chain.role, Role::None | Role::Kept)
            && wraps_match(wire, &body, MAX_WRAP, wraps.iter().copied()))
            .then_some(Self { from: *from, edit: Edit::Stage { successor, wraps } })
    }

    /// Hold an approved pairing by its transcript, whose SHA-256 is the
    /// journal's attempt.
    pub fn join<W: Wire>(wire: &W, from: &Roster, transcript: &'a [u8]) -> Option<Self> {
        let collection = joins(wire, transcript, MAX_TRANSCRIPT_V2)?;
        let fits = match from {
            Roster::Empty => true,
            Roster::Joining { .. } => false,
            Roster::Known(chain) => {
                chain.role == Role::None && chain.collection == collection
            }
        };
        fits.then_some(Self { from: *from, edit: Edit::Join { collection, transcript } })
    }

    /// End a join in progress. A staged signed successor ends only by adopting
    /// a verified successor, freezing, or Forget. Frozen never ends this way.
    pub fn settle(from: &Roster) -> Option<Self> {
        let open = match from {
            Roster::Empty => false,
            Roster::Joining { .. } => true,
            Roster::Known(chain) => chain.role == Role::Joining,
        };
        open.then_some(Self { from: *from, edit: Edit::Settle })
    }

    /// Edit one sector that already holds the old record.
    fn edit(&self, index: usize, sector: &mut Sector) {
        let mut draw = |at: usize, bytes: &[u8]| overlay(sector, index, at, bytes);
        match self.edit {
            Edit::Begin { collection, genesis } => {
                draw(COLLECTION, &collection);
                draw(HEAD, &[1]);
                draw_sized(&mut draw, NEWEST, PART, genesis);
            }
            Edit::Adopt { first, epoch_start, heads, body, step } => {
                draw(EPOCH_START, &[epoch_start]);
                let table = TABLE + usize::from(first - 1) * 32;
                draw(COUNT, &(u16::from(first - 1) + heads.len() as u16).to_le_bytes());
                draw(table, heads.as_flattened());
                draw_sized(&mut draw, NEWEST, PART, body);
                match step {
                    StepEdit::Keep => {}
                    StepEdit::MarkKept => draw(ROLE, &[ROLE_KEPT]),
                    StepEdit::Clear => clear_step(&mut draw),
                }
            }
            Edit::Freeze => {
                clear_step(&mut draw);
                draw(FROZEN, &[1]);
            }
            Edit::Stage { successor, wraps } => {
                draw(ROLE, &[ROLE_STAGED]);
                draw_sized(&mut draw, STAGED, PART, successor);
                draw(WRAPS, &[wraps.len() as u8]);
                for (i, wrap) in wraps.iter().enumerate() {
                    draw_sized(&mut draw, WRAPS + 2 + i * WRAP_BYTES, WRAP_BYTES, wrap);
                }
                draw_zero(&mut draw, WRAPS + 2 + wraps.len() * WRAP_BYTES, FIELDS_END);
            }
            Edit::Join { collection, transcript } => {
                draw(COLLECTION, &collection);
                draw(ROLE, &[ROLE_JOINING]);
                draw_sized(&mut draw, STAGED, PART, transcript);
            }
            Edit::Settle => {
                clear_step(&mut draw);
                if matches!(self.from, Roster::Joining { .. }) {
                    draw(COLLECTION, &[0; 32]);
                }
            }
        }
    }
}

/// Write one change over exactly what was read. Frozen, and the first record
/// over another collection's, go to both slots, so one bad slot cannot bring
/// the old one back. Saved: the record that a read must hold to be this one.
pub fn save<F: SlotFile + ?Sized, W: Wire>(
    file: &mut F,
    stored: &Stored,
    change: &Change<'_>,
    sector: &mut Sector,
) -> Saved<Wrote> {
    let Stored { roster, seen, format, .. } = *stored;
    if roster != change.from {
        return unwritten(file);
    }
    let write = target(stored, change);
    let mut paint = |index: usize, sector: &mut Sector| {
        change.edit(index, sector);
        true
    };
    let saved = match format {
        Format::V2 => put_with_legacy::<F, W::Digest>(
            file, V1_SPEC.layout, V2_SPEC.layout, seen, write, sector, &mut paint,
        ),
        Format::V1 => put_migrated::<F, W::Digest>(
            file,
            V1_SPEC.layout,
            V2_SPEC.layout,
            seen,
            write,
            sector,
            &mut map_v1_to_v2::<F, W::Digest>,
            &mut paint,
        ),
    };
    saved.map(|(_, wrote)| wrote)
}

/// A change edits the record it was read from; over another collection's, it
/// starts from zeros.
fn target(stored: &Stored, change: &Change<'_>) -> Target {
    let replace = stored.seen.replace;
    let kept = matches!(change.edit, Edit::Adopt { step: StepEdit::MarkKept, .. });
    let rotated = match change.edit {
        Edit::Adopt { epoch_start, .. } => epoch_start != 0,
        _ => matches!(change.from, Roster::Known(chain) if chain.epoch != 0),
    };
    let code = match change.edit {
        Edit::Join { transcript, .. } => code_join(transcript),
        Edit::Begin { .. } | Edit::Adopt { step: StepEdit::Keep, .. } => stored.code_join,
        _ => false,
    };
    let version = if code { CODE_JOIN_FORMAT } else if kept { 3 } else if rotated { 2 } else { 1 };
    Target { base: !replace, version,
        ..stored.seen.target(replace || matches!(change.edit, Edit::Freeze)) }
}

/// What Forget may replace: never an ambiguous record or a kept file.
#[derive(Debug, Eq, PartialEq)]
pub enum Forget {
    Stored(Stored),
    /// Only after its warning.
    Newer(Newer),
}

/// Replace both slots with an empty record.
pub fn forget<F: SlotFile + ?Sized, W: Wire>(
    file: &mut F,
    forget: &Forget,
    sector: &mut Sector,
) -> Saved<()> {
    let (seen, format) = match forget {
        Forget::Stored(Stored { seen, format, .. }) | Forget::Newer(Newer(seen, format)) => (*seen, *format),
    };
    let write = seen.target(true);
    match format {
        Format::V2 => put_with_legacy::<F, W::Digest>(
            file, V1_SPEC.layout, V2_SPEC.layout, seen, write, sector, &mut |_, _| true,
        ),
        Format::V1 => put_migrated::<F, W::Digest>(
            file,
            V1_SPEC.layout,
            V2_SPEC.layout,
            seen,
            write,
            sector,
            &mut |_, _, _| true,
            &mut |_, _| true,
        ),
    }
    .map(|_| ())
}
