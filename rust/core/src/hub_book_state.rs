// SPDX-License-Identifier: MIT

//! One book's Hub record, `.nhb` version 1 (provisional): what this reader
//! last verified, the place it owes, and the offer or upload it has pending.
//! Two 4,096-byte slots and a barrier sector, 8,704 bytes, frozen. Fields are
//! little-endian. A record that breaks a rule here cannot be built, so it
//! cannot be written; read from a card, it is corrupt.
use crate::durable::Choice;
use crate::hub_slots::{
    Begin, Hash, Intact, Layout, SECTOR, Saved, Sector, Seen, Session, SlotFile, choose, overlay,
    put, scan, sized, unwritten, zero,
};
use crate::hub_wire::Wire;
use crate::progress::{self, Progress};
use crate::wire::{get32, put32};
use core::num::NonZeroU32;

pub const FILE_BYTES: usize = 2 * SLOT_BYTES + SECTOR;
const SLOT_BYTES: usize = 8 * SECTOR;
const LAYOUT: Layout = Layout { magic: *b"NHB1", sectors: SLOT_BYTES / SECTOR, latest: 1 };

/// The sectors that hold fields; the rest of a slot is zero.
pub const PREFIX: usize = 6 * SECTOR;
const FIELDS_END: usize = 2668;
const _: () = assert!(FIELDS_END <= PREFIX);

const COLLECTION: usize = 16;
const DIGEST: usize = 48;
const FLAGS: usize = 80;
const OBSERVED: usize = 96;
const MARK: usize = 180;
const OFFER: usize = 232;
const PASSAGE: usize = 828;
const UPLOAD: usize = 1392;
const VERSION_BYTES: usize = 84;
/// A length and the bytes.
const LOCATOR_BYTES: usize = 2 + Locator::MAX;
const ENVELOPE_BYTES: usize = 2 + Envelope::MAX;
const _: () = assert!(OFFER + VERSION_BYTES + LOCATOR_BYTES == PASSAGE);
const _: () = assert!(PASSAGE + progress::BYTES + LOCATOR_BYTES == UPLOAD);
const _: () = assert!(
    UPLOAD + progress::BYTES + 16 + LOCATOR_BYTES + ENVELOPE_BYTES == FIELDS_END
);

/// A Hub record version this reader verified.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RemoteVersion {
    pub revision: NonZeroU32,
    pub digest: Hash,
    pub roster_version: u64,
    pub epoch: u64,
    pub head: Hash,
}

/// A canonical locator.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Locator<'a>(&'a [u8]);

impl<'a> Locator<'a> {
    pub const MAX: usize = 510;

    pub fn new<W: Wire>(wire: &W, bytes: &'a [u8]) -> Option<Self> {
        (bytes.len() <= Self::MAX && wire.locator(bytes).is_some()).then_some(Self(bytes))
    }

    pub fn bytes(self) -> &'a [u8] {
        self.0
    }
}

/// A canonical envelope with an ordinary binding.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Envelope<'a> {
    bytes: &'a [u8],
    collection: Hash,
}

impl<'a> Envelope<'a> {
    pub const MAX: usize = 694;

    pub fn new<W: Wire>(wire: &W, bytes: &'a [u8]) -> Option<Self> {
        let header = (bytes.len() <= Self::MAX).then(|| wire.envelope(bytes))??;
        header.writer.map(|_| Self { bytes, collection: header.collection })
    }

    pub fn bytes(self) -> &'a [u8] {
        self.bytes
    }
}

/// The reader's last shown position that the Hub has or may get.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Mark {
    pub record: Progress,
    /// Not yet on the Hub.
    pub owed: bool,
}

/// The page a locator was captured on.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Passage<'a> {
    pub record: Progress,
    pub locator: Locator<'a>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Offer<'a> {
    pub version: RemoteVersion,
    pub locator: Locator<'a>,
    /// Offered without continuity, until it is answered or retired.
    pub gap: bool,
}

/// One sealed upload whose outcome is unknown.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Upload<'a> {
    pub record: Progress,
    pub writer: [u8; 16],
    pub locator: Locator<'a>,
    pub envelope: Envelope<'a>,
}

/// What is not settled. An upload beside an offer is always a rival.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Pending<'a> {
    None,
    Offer(Offer<'a>),
    Upload(Upload<'a>),
    Rival { offer: Offer<'a>, upload: Upload<'a> },
}

impl<'a> Pending<'a> {
    fn offer(&self) -> Option<&Offer<'a>> {
        match self {
            Self::Offer(offer) | Self::Rival { offer, .. } => Some(offer),
            Self::None | Self::Upload(_) => None,
        }
    }

    fn upload(&self) -> Option<&Upload<'a>> {
        match self {
            Self::Upload(upload) | Self::Rival { upload, .. } => Some(upload),
            Self::None | Self::Offer(_) => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Parts<'a> {
    pub observed: Option<RemoteVersion>,
    pub mark: Option<Mark>,
    pub passage: Option<Passage<'a>>,
    pub pending: Pending<'a>,
}

impl Parts<'_> {
    pub const EMPTY: Self =
        Self { observed: None, mark: None, passage: None, pending: Pending::None };
}

/// Whose record it is.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Owner {
    pub collection: Hash,
    /// The raw digest of the book's file.
    pub digest: Hash,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BookState<'a> {
    owner: Owner,
    parts: Parts<'a>,
}

impl<'a> BookState<'a> {
    pub fn new(owner: Owner, parts: Parts<'a>) -> Option<Self> {
        let state = Self { owner, parts };
        state.stands().then_some(state)
    }

    /// The same record with its parts edited, if `edit` could.
    pub(crate) fn amend(mut self, edit: impl FnOnce(&mut Parts<'a>) -> bool) -> Option<Self> {
        if edit(&mut self.parts) && self.stands() { Some(self) } else { None }
    }

    /// Every rule that no record breaks.
    #[inline(never)]
    fn stands(&self) -> bool {
        let Self { owner, parts } = self;
        let [a, b, c, d, e, f, g, h, ..] = owner.digest;
        let book = u64::from_le_bytes([a, b, c, d, e, f, g, h]);
        let (offer, upload) = (parts.pending.offer(), parts.pending.upload());
        let records = [
            parts.mark.as_ref().map(|mark| &mark.record),
            parts.passage.as_ref().map(|passage| &passage.record),
            upload.map(|upload| &upload.record),
        ];
        // An offer waits beside what this reader observed; only a rival has none.
        let continues = match (&parts.pending, &parts.observed) {
            (Pending::Offer(offer), Some(seen)) => seen.revision >= offer.version.revision,
            (Pending::Offer(_), None) => false,
            _ => true,
        };
        let ours = |record: &&Progress| {
            record.book == book && book != 0 && record.session_milliseconds == 0 && record.counting_model == 0
        };
        owner.collection != [0; 32]
            && owner.digest != [0; 32]
            && records.iter().flatten().all(ours)
            && upload.is_none_or(|upload| upload.envelope.collection == owner.collection)
            && (offer.is_none() || continues)
    }

    pub fn owner(&self) -> &Owner {
        &self.owner
    }

    pub fn parts(&self) -> &Parts<'a> {
        &self.parts
    }

    /// One sector of the record, over zeros. The header and checksum are the
    /// slot's.
    fn paint(&self, index: usize, sector: &mut Sector) -> bool {
        let Parts { observed, mark, passage, pending } = &self.parts;
        let (offer, upload) = (pending.offer(), pending.upload());
        let mut flags = [0; 8];
        for (flag, on) in flags.iter_mut().zip([
            observed.is_some(),
            mark.is_some(),
            mark.is_some_and(|mark| mark.owed),
            passage.is_some(),
            upload.is_some(),
            offer.is_some(),
            offer.is_some() && upload.is_some(),
            offer.is_some_and(|offer| offer.gap),
        ]) {
            *flag = u8::from(on);
        }
        let mut draw = |at: usize, bytes: &[u8]| overlay(sector, index, at, bytes);
        draw(COLLECTION, &self.owner.collection);
        draw(DIGEST, &self.owner.digest);
        draw(FLAGS, &flags);
        if let Some(observed) = observed {
            draw(OBSERVED, &encode_version(observed));
        }
        if let Some(mark) = mark {
            let Some(record) = mark.record.encode() else { return false };
            draw(MARK, &record);
        }
        if let Some(offer) = offer {
            draw(OFFER, &encode_version(&offer.version));
            draw_sized(&mut draw, OFFER + VERSION_BYTES, offer.locator.0);
        }
        if let Some(passage) = passage {
            let Some(record) = passage.record.encode() else { return false };
            draw(PASSAGE, &record);
            draw_sized(&mut draw, PASSAGE + progress::BYTES, passage.locator.0);
        }
        if let Some(upload) = upload {
            let Some(record) = upload.record.encode() else { return false };
            let at = UPLOAD + progress::BYTES;
            draw(UPLOAD, &record);
            draw(at, &upload.writer);
            draw_sized(&mut draw, at + 16, upload.locator.0);
            draw_sized(&mut draw, at + 16 + LOCATOR_BYTES, upload.envelope.bytes);
        }
        true
    }

    /// The record in an intact slot's field sectors.
    fn decode<W: Wire>(wire: &W, bytes: &'a [u8; PREFIX]) -> Option<Self> {
        let [observed, mark, owed, passage, upload, offer, rival, gap] =
            decode_flags(bytes[FLAGS..].first_chunk()?)?;
        if !zero(&bytes[12..COLLECTION])
            || !zero(&bytes[FLAGS + 8..OBSERVED])
            || !zero(&bytes[FIELDS_END..])
            || (owed && !mark)
            || (gap && !offer)
            || rival != (offer && upload)
        {
            return None;
        }
        let owner = Owner {
            collection: *bytes[COLLECTION..].first_chunk()?,
            digest: *bytes[DIGEST..].first_chunk()?,
        };
        let observed = section(observed, &bytes[OBSERVED..MARK], decode_version)?;
        let mark = section(mark, &bytes[MARK..OFFER], |bytes| {
            Some(Mark { record: Progress::decode(bytes)?, owed })
        })?;
        let offer = section(offer, &bytes[OFFER..PASSAGE], |bytes| {
            let (version, locator) = bytes.split_at(VERSION_BYTES);
            let version = decode_version(version)?;
            Some(Offer { version, locator: Locator::new(wire, sized(locator)?)?, gap })
        })?;
        let passage = section(passage, &bytes[PASSAGE..UPLOAD], |bytes| {
            let (record, locator) = bytes.split_at(progress::BYTES);
            let record = Progress::decode(record)?;
            Some(Passage { record, locator: Locator::new(wire, sized(locator)?)? })
        })?;
        let upload = section(upload, &bytes[UPLOAD..FIELDS_END], |bytes| {
            let (record, rest) = bytes.split_at(progress::BYTES);
            let (writer, rest) = rest.split_at(16);
            let (locator, envelope) = rest.split_at(LOCATOR_BYTES);
            Some(Upload {
                record: Progress::decode(record)?,
                writer: *writer.first_chunk()?,
                locator: Locator::new(wire, sized(locator)?)?,
                envelope: Envelope::new(wire, sized(envelope)?)?,
            })
        })?;
        let pending = match (offer, upload) {
            (None, None) => Pending::None,
            (Some(offer), None) => Pending::Offer(offer),
            (None, Some(upload)) => Pending::Upload(upload),
            (Some(offer), Some(upload)) => Pending::Rival { offer, upload },
        };
        Self::new(owner, Parts { observed, mark, passage, pending })
    }
}

fn draw_sized(draw: &mut dyn FnMut(usize, &[u8]), at: usize, bytes: &[u8]) {
    draw(at, &(bytes.len() as u16).to_le_bytes());
    draw(at + 2, bytes);
}

fn decode_flags(bytes: &[u8; 8]) -> Option<[bool; 8]> {
    bytes.iter().all(|&flag| flag <= 1).then(|| bytes.map(|flag| flag == 1))
}

/// Inner None: an absent section, which is all zero.
fn section<'a, T>(
    present: bool,
    bytes: &'a [u8],
    decode: impl FnOnce(&'a [u8]) -> Option<T>,
) -> Option<Option<T>> {
    if present { decode(bytes).map(Some) } else { zero(bytes).then_some(None) }
}

fn encode_version(version: &RemoteVersion) -> [u8; VERSION_BYTES] {
    let mut bytes = [0; VERSION_BYTES];
    put32(&mut bytes, 0, version.revision.get());
    bytes[4..36].copy_from_slice(&version.digest);
    bytes[36..44].copy_from_slice(&version.roster_version.to_le_bytes());
    bytes[44..52].copy_from_slice(&version.epoch.to_le_bytes());
    bytes[52..].copy_from_slice(&version.head);
    bytes
}

fn decode_version(bytes: &[u8]) -> Option<RemoteVersion> {
    Some(RemoteVersion {
        revision: NonZeroU32::new(get32(bytes, 0))?,
        digest: *bytes.get(4..)?.first_chunk()?,
        roster_version: u64::from_le_bytes(*bytes.get(36..)?.first_chunk()?),
        epoch: u64::from_le_bytes(*bytes.get(44..)?.first_chunk()?),
        head: *bytes.get(52..)?.first_chunk()?,
    })
}

/// Why the file is not this reader's to use or write.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Keep {
    Newer,
    OtherBook,
    /// Two valid records, neither provably the newer.
    Ambiguous,
    /// A larger file, or not a file.
    File,
}

/// What a save replaces: this owner's file as it was last read or saved.
#[derive(Debug, Eq, PartialEq)]
pub struct Base {
    owner: Owner,
    seen: Seen,
}

impl Base {
    pub fn owner(&self) -> &Owner {
        &self.owner
    }
}

#[derive(Debug, Eq, PartialEq)]
pub enum Read<'a> {
    /// Missing, or both slots corrupt.
    Empty(Base),
    /// Never used; the first save replaces both slots.
    OtherCollection(Base),
    Ours(BookState<'a>, Base),
    Keep(Keep),
    Failed,
}

#[derive(Clone, Copy, Default)]
struct Content {
    other_book: bool,
    other_collection: bool,
    valid: bool,
}

/// Read the book's record. `prefix` holds the chosen slot's fields.
pub fn read<'a, F: SlotFile + ?Sized, W: Wire>(
    file: &mut F,
    wire: &W,
    owner: &Owner,
    prefix: &'a mut [u8; PREFIX],
    sector: &mut Sector,
) -> Read<'a> {
    let selection = select(file, wire, owner, prefix, sector);
    let mut result = Read::Failed;
    selection.decode_into(wire, prefix, &mut result);
    result
}

/// Only the slot decision crosses from the card scan to the final decode.
pub(crate) struct Selection(Result<Base, Option<Keep>>);

impl Selection {
    #[inline(never)]
    pub(crate) fn decode_into<'a, W: Wire>(
        self,
        wire: &W,
        prefix: &'a [u8; PREFIX],
        result: &mut Read<'a>,
    ) {
        match self.0 {
            Ok(base) if base.seen.chosen.is_none() => *result = Read::Empty(base),
            Ok(base) if base.seen.replace => *result = Read::OtherCollection(base),
            Ok(base) => {
                if let Some(state) = BookState::decode(wire, prefix) {
                    *result = Read::Ours(state, base);
                } else {
                    *result = Read::Failed;
                }
            }
            Err(Some(why)) => *result = Read::Keep(why),
            Err(None) => *result = Read::Failed,
        }
    }
}

pub(crate) fn select<F: SlotFile + ?Sized, W: Wire>(
    file: &mut F, wire: &W, owner: &Owner, prefix: &mut [u8; PREFIX], sector: &mut Sector,
) -> Selection {
    Selection(scan_record(file, wire, owner, prefix, sector).map(|seen| Base { owner: *owner, seen }))
}

/// Check a slot's content without carrying a decoded record into card I/O.
#[inline(never)]
fn valid_record<W: Wire>(wire: &W, prefix: &[u8; PREFIX]) -> bool {
    BookState::decode(wire, prefix).is_some()
}

#[inline(never)]
fn scan_record<F: SlotFile + ?Sized, W: Wire>(
    file: &mut F, wire: &W, owner: &Owner, prefix: &mut [u8; PREFIX], sector: &mut Sector,
) -> Result<Seen, Option<Keep>> {
    let session = Session(file);
    match session.0.begin(false) {
        Begin::Ready => {}
        Begin::Missing => return Ok(Seen::EMPTY),
        Begin::Kept => return Err(Some(Keep::File)),
        Begin::Failed => return Err(None),
    }
    let mut slots = [None; 2];
    let mut content = [Content::default(); 2];
    // Slot 0 last, so its fields are often already in `prefix`.
    for slot in [1, 0] {
        let Some((intact, tail)) = read_slot::<F, W>(session.0, slot, prefix, sector).ok_or(None)? else {
            continue;
        };
        slots[slot] = Some(intact);
        if intact.newer {
            continue;
        }
        content[slot] = Content {
            other_book: prefix[DIGEST..DIGEST + 32] != owner.digest,
            other_collection: prefix[COLLECTION..COLLECTION + 32] != owner.collection,
            valid: tail && valid_record(wire, prefix),
        };
    }
    if slots.iter().flatten().any(|slot| slot.newer) {
        return Err(Some(Keep::Newer));
    }
    if content.iter().any(|content| content.other_book) {
        return Err(Some(Keep::OtherBook));
    }
    let chosen = match choose(&slots, content.map(|content| content.valid)) {
        Choice::Empty => return Ok(Seen { slots, ..Seen::EMPTY }),
        Choice::Ambiguous => return Err(Some(Keep::Ambiguous)),
        Choice::Slot(slot) => slot,
    };
    let seen = Seen { slots, chosen: Some(chosen), replace: content[chosen].other_collection };
    if !seen.replace && chosen == 1 {
        match read_slot::<F, W>(session.0, chosen, prefix, sector) {
            Some(Some((intact, _))) if Some(intact) == slots[chosen] => {}
            _ => return Err(None),
        }
    }
    Ok(seen)
}

/// An authenticated revision the cutover inventory must account for.
#[derive(Clone, Copy)]
pub struct ObservedVersion {
    pub revision: NonZeroU32,
    pub digest: Hash,
}

#[derive(Clone, Copy)]
pub struct Observation {
    pub book: Hash,
    pub versions: [Option<ObservedVersion>; 2],
    same_collection: bool,
}

/// The two slot findings live beside the prefix and sector in the card loan.
#[derive(Default)]
pub struct ObservationWork {
    slots: [Option<Intact>; 2],
    facts: [Option<Observation>; 2],
}

#[inline(never)]
fn observation_from_prefix<W: Wire>(wire: &W, collection: &Hash, prefix: &[u8; PREFIX]) -> Option<Observation> {
    let book = BookState::decode(wire, prefix)?;
    let selected = |version: &RemoteVersion| ObservedVersion { revision: version.revision, digest: version.digest };
    Some(Observation {
        book: book.owner.digest,
        same_collection: *collection == book.owner.collection,
        versions: [book.parts.observed.as_ref().map(selected),
            book.parts.pending.offer().map(|offer| selected(&offer.version))],
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ObservationError {
    Io,
    Refused(Keep),
}

/// Read an observation during cutover, when the book's raw digest is not
/// known until the card record is opened. Refuse unreadable or ambiguous
/// records rather than letting an inventory silently omit their observations.
#[inline(never)]
pub fn observation<'work, F: SlotFile + ?Sized, W: Wire>(
    file: &mut F, wire: &W, collection: &Hash, prefix: &mut [u8; PREFIX], sector: &mut Sector,
    work: &'work mut ObservationWork,
) -> Result<Option<&'work Observation>, ObservationError> {
    use ObservationError::{Io, Refused};
    let session = Session(file);
    match session.0.begin(false) {
        Begin::Ready => {}
        Begin::Failed => return Err(Io),
        Begin::Missing | Begin::Kept => return Err(Refused(Keep::File)),
    }
    let ObservationWork { slots, facts } = work;
    for slot in [1, 0] {
        let read = read_slot::<F, W>(session.0, slot, prefix, sector).ok_or(Io)?;
        slots[slot] = None;
        facts[slot] = None;
        let Some((envelope, tail)) = read else { continue };
        if envelope.newer {
            return Err(Refused(Keep::Newer));
        }
        if !tail {
            return Err(Refused(Keep::File));
        }
        facts[slot] = Some(observation_from_prefix(wire, collection, prefix).ok_or(Refused(Keep::File))?);
        slots[slot] = Some(envelope);
    }
    if let [Some(a), Some(b)] = facts && a.book != b.book {
        return Err(Refused(Keep::OtherBook));
    }
    match choose(slots, [facts[0].is_some(), facts[1].is_some()]) {
        Choice::Slot(slot) => Ok(facts[slot].as_ref().filter(|found| found.same_collection)),
        Choice::Ambiguous => Err(Refused(Keep::Ambiguous)),
        Choice::Empty => Err(Refused(Keep::File)),
    }
}

/// One slot's fields, and whether the rest of it is zero.
#[expect(clippy::type_complexity, reason = "outer None is a card failure, inner a damaged slot")]
fn read_slot<F: SlotFile + ?Sized, W: Wire>(
    file: &mut F,
    slot: usize,
    prefix: &mut [u8; PREFIX],
    sector: &mut Sector,
) -> Option<Option<(Intact, bool)>> {
    let mut tail = true;
    let read = scan::<F, W::Digest>(file, LAYOUT, slot, sector, &mut |i, sector| {
        let at = i * SECTOR;
        if let Some(part) = prefix.get_mut(at..at + SECTOR) {
            part.copy_from_slice(sector);
        } else {
            let end = if i == LAYOUT.sectors - 1 { SECTOR - 32 } else { SECTOR };
            tail &= zero(&sector[..end]);
        }
    })?;
    Some(read.map(|intact| (intact, tail)))
}

/// Save over exactly what was read. Another owner's state is not saved.
pub fn save<F: SlotFile + ?Sized, W: Wire>(
    file: &mut F,
    base: Base,
    state: &BookState<'_>,
    sector: &mut Sector,
) -> Saved<Base> {
    save_against::<F, W>(file, &base, state, sector)
}

pub(crate) fn save_against<F: SlotFile + ?Sized, W: Wire>(
    file: &mut F,
    base: &Base,
    state: &BookState<'_>,
    sector: &mut Sector,
) -> Saved<Base> {
    let Base { owner, seen } = *base;
    if state.owner != owner {
        return unwritten(file);
    }
    let target = seen.target(seen.replace);
    put::<F, W::Digest>(file, LAYOUT, seen, target, sector, &mut |index, sector| state.paint(index, sector))
    .map(|(seen, _)| Base { owner, seen })
}
