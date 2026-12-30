// SPDX-License-Identifier: MIT
//! Reading history in opaque end-to-end encrypted records (NEWT-362), after
//! the All-time directory of the same Sync.
//!
//! `NWM1` holds five months of one origin, and only that origin's Newt writes
//! it: its reading since its history began (`OWN`), or what the card already
//! held then (`BEFORE`). `NWS2` is one shared record with a row for each
//! directory row: sessions, books finished, and which months that origin has
//! published. Its digests change only with the months, so a Sync after
//! ordinary page turns reads no unchanged month again. `NWI1` is an optional,
//! tag-addressed companion record carrying validated CrossInk v3 period and
//! weekday buckets beside `NWS2` when the winning import has them. `NWB1` is
//! the shared table of books, in the `books` module.
//!
//! Own reading adds up. Copied cards share their `BEFORE`, so there the
//! largest counts once, less the reading of any origin the card had held.
//! What this card itself held comes off last: it is on screen already.
use super::{Card, Link, Network, Outcome, P256Port, Place, Signer, Stored, TryCryptoRng, Version, Absence};
use super::{MIN_CLIENT, ROW as DIRECTORY_ROW, FIRST as DIRECTORY_FIRST, cas, fetch, record_id};
use crate::{Directory, Native, hub_stats::{self, months, pack}};
use newt_core::{
    reading_stats::{
        CrossInkHistory, MONTH_NONE, StatsLedger, StatsMonth, books::PARTS, empty_stats_month,
        peer::{self, CHUNKS, Chunk, IMPORT, IMPORT_BUCKETS, ImportBuckets, MONTH_WIRE, Since, chain, chunk_of, combine, first_month, seconds},
    },
    reading_stats_store::StatsLoad,
    reading_stats_sync::{Origin, lineage::Lineage},
    wire::{crc32, get32, put32},
};
use newt_hub_protocol::{roster::Checkpoint, wire::RECORD_BUCKET};
use newt_sdk_heap::{lent_size, with_lent};

#[path = "hub_books_pass.rs"]
mod books;

type Bucket = [u8; RECORD_BUCKET];

pub(super) const ORIGINS: usize = (RECORD_BUCKET - DIRECTORY_FIRST) / DIRECTORY_ROW;
// NWS2: magic, format, minimum client, reserved, the largest import, optional bucket tag, rows.
const SUMMARY: [u8; 8] = *b"NWS2\x01\x01\0\0";
const IMPORT_TAG: usize = 8 + IMPORT;
const IMPORT_MAGIC: [u8; 8] = *b"NWI1\x01\x01\0\0";
const ROWS: usize = 128;
const ROW: usize = 20;
const U24: u32 = 0xff_ffff;
/// Beside `inside`: the row is an origin's own, even with nothing read yet.
const PUBLISHED: u32 = 1 << 23;
const _: () = assert!(ORIGINS <= 23 && IMPORT_TAG + 4 <= ROWS && ROWS + ORIGINS * ROW <= RECORD_BUCKET);
const _: () = assert!(12 + IMPORT_BUCKETS <= RECORD_BUCKET && IMPORT_MAGIC[5] == MIN_CLIENT);
// NWM1: magic, format, minimum client, kind and chunk, reserved.
const MAGIC: [u8; 6] = *b"NWM1\x01\x01";
const MONTHS: usize = 40;
const CHUNK_WIRE: usize = peer::CHUNK_MONTHS * MONTH_WIRE;
const _: () = assert!(MONTHS + CHUNK_WIRE <= RECORD_BUCKET);
const _: () = assert!(MAGIC[5] == MIN_CLIENT && SUMMARY[5] == MIN_CLIENT);

type Kind = u16;
const OWN: Kind = 0;
const BEFORE: Kind = 0x8000;

/// What one origin has published.
#[derive(Clone, Copy, Default, Eq, PartialEq)]
struct Row {
    /// Directory rows whose reading `BEFORE` also holds, one bit each.
    inside: u32,
    /// How many chunks have a `BEFORE`. `OWN` begins with the last of them,
    /// since a history can begin inside a chunk.
    cut: u8,
    /// How many chunks reach the newest month.
    end: u8,
    sessions: u32,
    before_sessions: u32,
    /// Digests of the card's months: all but the last chunk, and that chunk.
    closed: u16,
    open: u16,
    /// Below zero when books finished before were marked unread since.
    finished: i16,
    before_finished: u16,
}

impl Row {
    fn holds(&self, index: usize) -> bool { self.inside & 1 << index != 0 }

    fn covers(&self, kind: Kind, chunk: u8) -> bool {
        if kind == OWN { chunk < self.end && chunk + 1 >= self.cut } else { chunk < self.cut }
    }

    fn digest(&self, chunk: u8) -> u16 { if chunk + 1 == self.end { self.open } else { self.closed } }
}

/// Places in [`Work::months`].
const SUM: usize = 0;
const SHARED: usize = 1;
const REST: usize = 2;
const ONE: usize = 3;

struct Work {
    directory: Bucket,
    summary: Bucket,
    ledger: Option<StatsLedger>,
    imports: CrossInkHistory,
    buckets: Option<ImportBuckets>,
    months: [Chunk; 4],
    /// How many parts the shared table of books has, and the version on the
    /// Hub of each when it came from there.
    versions: [Option<Version>; PARTS],
    used: usize,
    fetched: bool,
    /// The origins whose finishes count from there and not from their rows.
    spoken: u32,
    /// What the first page on the card says, or will say, of its copy.
    books: peer::BookCopy,
    /// Everything asked of the card so far could be read.
    whole: bool,
}

// Both displays leave this much of the lent frame free beside `Network`.
const _: () = assert!(lent_size::<Work>() <= newt_core::frame::FRAME_BYTES - crate::hub_loan::NETWORK);
const _: () = assert!(hub_stats::LEDGER_SCRATCH <= crate::hub_loan::REPLY);

impl Work {
    // Out of line, so the new value leaves the stack before any request.
    #[inline(never)]
    fn start<'w>(slot: &'w mut Option<Self>, directory: &Bucket) -> &'w mut Self {
        slot.insert(Self {
            directory: *directory, summary: [0; RECORD_BUCKET], ledger: None,
            imports: CrossInkHistory::default(), buckets: None,
            months: [[StatsMonth::default(); peer::CHUNK_MONTHS]; 4],
            versions: Default::default(), used: 0, fetched: false, spoken: 0, books: [0; 3],
            whole: true,
        })
    }

    fn origin(&self, index: usize) -> &[u8] {
        &self.directory[DIRECTORY_FIRST + index * DIRECTORY_ROW..][..16]
    }

    /// None: this origin has published nothing that can be found. The two
    /// chunk counts share a word with the 24-bit value before them.
    #[inline(never)]
    fn row(&self, index: usize) -> Option<Row> {
        let row = &self.summary[ROWS + index * ROW..][..ROW];
        let (inside, digests, finished) = (get32(row, 0) & U24, get32(row, 12), get32(row, 16));
        // The rows are read after the directory. A newer one can belong to an
        // origin that is not known yet, so its months cannot be found.
        if inside & PUBLISHED == 0 || self.origin(index) == [0; 16] { return None; }
        Some(Row {
            inside: inside & !PUBLISHED, cut: row[3].min(CHUNKS), sessions: get32(row, 4) & U24, end: row[7].min(CHUNKS),
            before_sessions: get32(row, 8), closed: digests as u16, open: (digests >> 16) as u16,
            finished: finished as i16, before_finished: (finished >> 16) as u16,
        })
    }

    fn set_row(&mut self, index: usize, row: Row) {
        let bytes = &mut self.summary[ROWS + index * ROW..][..ROW];
        put32(bytes, 0, row.inside | PUBLISHED);
        bytes[3] = row.cut;
        put32(bytes, 4, row.sessions.min(U24));
        bytes[7] = row.end;
        put32(bytes, 8, row.before_sessions);
        put32(bytes, 12, u32::from(row.closed) | u32::from(row.open) << 16);
        put32(bytes, 16, u32::from(row.finished as u16) | u32::from(row.before_finished) << 16);
    }

    #[inline(never)]
    fn apply(&mut self, into: usize, from: usize, op: fn(u32, u32) -> u32) {
        for i in 0..peer::CHUNK_MONTHS {
            let month = self.months[from][i];
            combine(&mut self.months[into][i], &month, op);
        }
    }
}

/// Read a chunk written by [`peer::put_months`].
#[inline(never)]
fn get_months(bytes: &[u8], chunk: u8, out: &mut Chunk) -> bool {
    (first_month(chunk)..).zip(out).all(|(number, month)| peer::get_month(bytes, number, month))
}

/// What the shared record holds of this card's own reading.
#[derive(Clone, Copy, Eq, PartialEq)]
enum Own {
    Current,
    /// Only what an earlier Sync published: the card cannot say more now.
    Earlier,
    /// Not known yet, and peer months beside it could count twice.
    Unknown,
}

/// Runs after the directory in `room.turn.bucket` was confirmed. Ok only when
/// all of this card's own reading could be read, and is up to date there.
#[inline(never)]
pub(super) fn update<L: Link, N: Native + Directory, P: P256Port, R: TryCryptoRng>(
    link: &mut L, card: &mut Card<'_, N>, stored: &Stored, sign: &mut Signer<'_, P, R>,
    head: &Checkpoint, lineage: &Lineage, place: Place, room: &mut Network<'_>,
) -> Result<(), Outcome<L::Failure>> {
    let fence = pack::read_fence(card.native, lineage.fence()).ok_or(Outcome::Unsaved)?;
    let spare = core::mem::take(&mut room.spare);
    let done = with_lent::<Work, _>(spare, |slot| {
        let work = Work::start(slot, room.turn.bucket);
        let mut pass = Pass { link, card, stored, sign, head, origin: lineage.origin(), place, room, work };
        let own = pass.publish(fence)?;
        if own != Own::Unknown { pass.refresh()?; }
        if own == Own::Current && pass.work.whole { Ok(()) } else { Err(Outcome::Unsaved) }
    });
    room.spare = spare;
    done.unwrap_or(Err(Outcome::Unavailable))
}

struct Pass<'p, 'c, 's, 'r, L, N: Native, P, R> {
    link: &'p mut L,
    card: &'p mut Card<'c, N>,
    stored: &'p Stored,
    sign: &'p mut Signer<'s, P, R>,
    head: &'p Checkpoint,
    origin: Origin,
    place: Place,
    room: &'p mut Network<'r>,
    work: &'p mut Work,
}

impl<L: Link, N: Native + Directory, P: P256Port, R: TryCryptoRng> Pass<'_, '_, '_, '_, L, N, P, R> {
    #[inline(never)]
    fn id(&self, parts: &[&[u8]]) -> Option<[u8; 16]> {
        let keys = self.sign.credentials.keys.as_ref()?;
        Some(record_id(&keys.id, parts))
    }

    #[inline(never)]
    fn fetch(&mut self, id: &[u8; 16], absence: Absence) -> Result<Option<Version>, Outcome<L::Failure>> {
        if (self.card.lost)() { return Err(Outcome::CardLost); }
        fetch(self.link, self.card, self.stored, self.sign, self.head, id, absence, self.room)
    }

    /// The commit receipt suffices here. Stop before publishing dependent
    /// records if the write is unconfirmed, even for optional buckets.
    #[inline(never)]
    fn send(&mut self, id: &[u8; 16], base: Option<&Version>) -> Result<(), Outcome<L::Failure>> {
        cas(self.link, self.sign, self.head, id, base, self.room).map(|_| ())
    }

    /// Read one record into `work.months[out]`. Its id names the origin and
    /// chunk, and the seal binds the id. A missing record is empty: its
    /// writer had nothing to say. Only the chunk a history divides must exist,
    /// since without it all of the card's reading would count as its own.
    #[inline(never)]
    fn months(&mut self, index: usize, kind: Kind, chunk: u8, out: usize,
    ) -> Result<([u8; 16], Option<Version>), Outcome<L::Failure>> {
        let code = (kind | u16::from(chunk)).to_le_bytes();
        let id = self.id(&[b"newt-stats-month-1\0", &self.head.collection, self.work.origin(index), &code])
            .ok_or(Outcome::Keyless)?;
        let version = self.fetch(&id, Absence::ReadOnly)?;
        let divides = kind == BEFORE && self.work.row(index).is_some_and(|row| chunk + 1 == row.cut);
        if version.is_none() && divides { return Err(Outcome::Refused); }
        let out = &mut self.work.months[out];
        peer::clear(out, chunk);
        let bytes = &*self.room.turn.bucket;
        if version.is_some() && !(bytes[..6] == MAGIC && get_months(&bytes[MONTHS..], chunk, out)) {
            return Err(Outcome::Refused);
        }
        Ok((id, version))
    }

    /// Raise one of this origin's records to the months in `SUM`. A restored
    /// older card never lowers what the Hub has.
    #[inline(never)]
    fn raise(&mut self, me: usize, kind: Kind, chunk: u8) -> Result<(), Outcome<L::Failure>> {
        peer::clear(&mut self.work.months[ONE], chunk);
        if self.work.months[SUM] == self.work.months[ONE] { return Ok(()); }
        let (id, base) = self.months(me, kind, chunk, ONE)?;
        self.work.apply(SUM, ONE, u32::max);
        if self.work.months[SUM] == self.work.months[ONE] { return Ok(()); }
        self.write(&id, base.as_ref(), kind, chunk)
    }

    /// Write the months in `SUM` as one record.
    #[inline(never)]
    fn write(&mut self, id: &[u8; 16], base: Option<&Version>, kind: Kind, chunk: u8) -> Result<(), Outcome<L::Failure>> {
        let bytes = &mut *self.room.turn.bucket;
        bytes.fill(0);
        bytes[..6].copy_from_slice(&MAGIC);
        bytes[6..8].copy_from_slice(&(kind | u16::from(chunk)).to_le_bytes());
        peer::put_months(&mut bytes[MONTHS..], &self.work.months[SUM]);
        self.send(id, base)
    }

    /// Read one chunk of the card's own archives into `SUM`. A damaged or
    /// missing month has nothing to publish. Any month between the first and
    /// the last may have had no reading. False: the card cannot say now.
    #[inline(never)]
    fn local(&mut self, chunk: u8) -> bool {
        let Work { ledger, months, whole, .. } = &mut *self.work;
        let Some(ledger) = ledger else { return false; };
        peer::clear(&mut months[SUM], chunk);
        for month in &mut months[SUM] {
            let number = month.month;
            if number == ledger.month().month {
                *month = *ledger.month();
                continue;
            }
            let (oldest, newest) = (ledger.oldest_month(), ledger.newest_month());
            if (oldest..=newest).contains(&number) {
                match hub_stats::load_month(self.card.native, self.card.facts, number, &mut self.room.reply[..], month) {
                    StatsLoad::Loaded => {}
                    load @ (StatsLoad::Absent | StatsLoad::Corrupt) => {
                        *whole &= load == StatsLoad::Absent && number != oldest && number != newest;
                        *month = empty_stats_month(number);
                    }
                    StatsLoad::Unsupported | StatsLoad::Unavailable => return false,
                }
            }
        }
        true
    }

    /// Months go first and the shared record last, so after a cut the next
    /// Sync compares them again.
    #[inline(never)]
    fn publish(&mut self, fence: pack::Fence) -> Result<Own, Outcome<L::Failure>> {
        let id = self.id(&[b"newt-stats-sum-1", &self.head.collection]).ok_or(Outcome::Keyless)?;
        let base = self.fetch(&id, Absence::Prove)?;
        let bytes = &mut *self.room.turn.bucket;
        if base.is_none() {
            bytes.fill(0);
            bytes[..8].copy_from_slice(&SUMMARY);
        }
        if bytes[..8] != SUMMARY { return Err(Outcome::Refused); }
        let work = &mut *self.work;
        work.summary = *bytes;
        let was = crc32(bytes);
        work.whole &= hub_stats::load_imports(self.card.native, self.card.facts, &mut work.imports, Some(&mut work.buckets));
        peer::keep_larger_import(&mut work.summary[8..], &work.imports);
        let import_changed = crc32(&work.summary) != was;
        self.publish_import_buckets(import_changed)?;
        let ledger = &mut self.work.ledger;
        let stamp = hub_stats::load_seeded_ledger(self.card.native, self.card.facts, &mut self.room.reply[..], ledger);
        // A lease still open can hold part of what the fence counted. Its
        // reading has no month before the next fold.
        if ledger.as_ref().is_some_and(|ledger| ledger.total_seconds() < fence.counts[0]) { *ledger = None; }
        self.publish_books(stamp)?;

        let own = match self.place.me {
            Some(me) => if self.publish_months(me, fence)? { Own::Current }
                else if self.work.row(me).is_some() { Own::Earlier }
                else { Own::Unknown },
            // No row: nothing counted yet. A book marked finished has no row
            // to hang from before the first reading.
            None if fence.counts == [0; 2] => {
                if self.work.ledger.as_ref().is_some_and(|ledger| ledger.books_finished() == 0) { Own::Current } else { Own::Earlier }
            }
            None => Own::Unknown,
        };
        if crc32(&self.work.summary) != was {
            *self.room.turn.bucket = self.work.summary;
            self.send(&id, base.as_ref())?;
        }
        Ok(own)
    }

    /// False: the ledger or an archive cannot say now. Nothing changed.
    #[inline(never)]
    fn publish_months(&mut self, me: usize, fence: pack::Fence) -> Result<bool, Outcome<L::Failure>> {
        let Some(ledger) = &self.work.ledger else { return Ok(false); };
        let (sessions, finished) = (ledger.total_sessions(), ledger.books_finished());
        // A wrong date past the last chunk must not hide the months before it.
        let end = match ledger.newest_month() { MONTH_NONE => 0, month => chunk_of(month).map_or(CHUNKS, |chunk| chunk + 1) };
        let oldest = chunk_of(ledger.oldest_month()).unwrap_or(CHUNKS);
        // The Hub has no place for a month outside the chunks.
        self.work.whole &= ledger.newest_month() == MONTH_NONE
            || chunk_of(ledger.oldest_month()).is_some() && chunk_of(ledger.newest_month()).is_some();

        let published = self.work.row(me);
        let mut row = published.unwrap_or_default();
        // A restored older card can end before the months already published.
        let last = row.end.max(end);

        let (mut dated, mut dated_pages, mut closed, mut open) = (0u32, 0u32, 0, 0);
        for chunk in oldest..end {
            if !self.local(chunk) { return Ok(false); }
            let months = &self.work.months[SUM];
            peer::put_months(&mut self.room.turn.bucket[..], months);
            let digest = crc32(&self.room.turn.bucket[..CHUNK_WIRE]);
            if chunk + 1 == last { open = digest; } else { closed = chain(closed, digest); }
            for month in months {
                dated = dated.saturating_add(seconds(month));
                dated_pages = dated_pages.saturating_add(month.pages);
            }
        }
        let (closed, open) = (closed as u16, open as u16);
        let from = if row.end != last || row.closed != closed { oldest }
            else if row.open != open { last - 1 }
            else { end };

        // A published row without months says that no reading had a date when
        // this history began, so all that has one now is its own.
        if published.is_none() && fence.counts != [0; 2] {
            // No date says which came before this history. Counting all of
            // them there can leave some out on copied cards, but never twice.
            row.before_sessions = sessions;
            row.before_finished = finished;
            if end != 0 {
                let since = Since {
                    seconds: dated.saturating_sub(fence.counts[0]),
                    pages: dated_pages.saturating_sub(fence.counts[1]),
                    month: fence.month,
                    buckets: fence.buckets,
                };
                let Some(cut) = self.split(me, since, oldest, end)? else { return Ok(false); };
                row.cut = cut;
            }
        }
        for chunk in from..end {
            if !self.local(chunk) { return Ok(false); }
            // A clock set back can still date reading before the history began.
            if chunk + 1 < row.cut {
                self.raise(me, BEFORE, chunk)?;
                continue;
            }
            if chunk < row.cut {
                self.months(me, BEFORE, chunk, ONE)?;
                self.work.apply(SUM, ONE, u32::saturating_sub);
            }
            self.raise(me, OWN, chunk)?;
        }
        let read_since = i32::from(finished) - i32::from(row.before_finished);
        self.work.set_row(me, Row {
            inside: self.place.inside, end: last, closed, open,
            sessions: row.sessions.max(sessions.saturating_sub(row.before_sessions)),
            finished: read_since.clamp(i16::MIN.into(), i16::MAX.into()) as i16,
            ..row
        });
        Ok(true)
    }

    /// Find where this history begins and publish the chunk it divides,
    /// before any other. Returns [`Row::cut`]. After a cut, more reading
    /// would move the place, so the chunk already published decides.
    #[inline(never)]
    fn split(&mut self, me: usize, mut since: Since, oldest: u8, end: u8) -> Result<Option<u8>, Outcome<L::Failure>> {
        let mut cut = end;
        loop {
            let (id, base) = self.months(me, BEFORE, cut - 1, ONE)?;
            if base.is_some() { return Ok(Some(cut)); }
            if !self.local(cut - 1) { return Ok(None); }
            for month in self.work.months[SUM].iter_mut().rev() { since.take_from(month); }
            if since.seconds == 0 || cut - 1 <= oldest {
                // Written even when empty, so that a retry finds it.
                self.write(&id, None, BEFORE, cut - 1)?;
                return Ok(Some(cut));
            }
            cut -= 1;
        }
    }

    /// Definitive refusal of an optional bucket record (4xx other than 408/429,
    /// AEAD/auth refusal, or dropped record) degrades to "buckets absent"
    /// instead of blocking reading-history sync.
    fn optional_refused(error: &Outcome<L::Failure>) -> bool {
        match error {
            Outcome::Refused | Outcome::Rotation => true,
            Outcome::Link(failure) => matches!(L::status(failure), Some(400..=499))
                && !matches!(L::status(failure), Some(408 | 429)),
            _ => false,
        }
    }

    /// Content-addressed record ID per `(collection, tag)` so an uncommitted
    /// larger import never overwrites the currently committed winner's buckets.
    #[inline(never)]
    fn import_record_id(&self, tag: u32) -> Option<[u8; 16]> {
        self.id(&[b"newt-stats-imp-1\0", &self.head.collection, &tag.to_le_bytes()])
    }

    /// Publish optional CrossInk v3 buckets beside `NWS2` when this card holds
    /// the winning import; clear the tag when the winning import changed or an
    /// existing tag does not validate against the unchanged import.
    #[inline(never)]
    fn publish_import_buckets(&mut self, import_changed: bool) -> Result<(), Outcome<L::Failure>> {
        let import = &self.work.summary[8..][..IMPORT];
        if !peer::import_matches(import, &self.work.imports) { return Ok(()); }
        let Some(buckets) = self.work.buckets else {
            if import_changed || self.resolve_import_buckets()?.is_none() {
                put32(&mut self.work.summary, IMPORT_TAG, 0);
            }
            return Ok(());
        };
        let tag = buckets.tag(import);
        if get32(&self.work.summary, IMPORT_TAG) == tag { return Ok(()); }
        let mut head = [0u8; 8 + IMPORT_BUCKETS];
        head[..8].copy_from_slice(&IMPORT_MAGIC);
        buckets.encode(&mut head[8..]);
        // Clear any prior winner's or stale tag before attempting optional publish
        // so every refused/mismatched early exit commits cleanly without a stale tag.
        put32(&mut self.work.summary, IMPORT_TAG, 0);
        let id = self.import_record_id(tag).ok_or(Outcome::Keyless)?;
        let base = match self.fetch(&id, Absence::ReadOnly) {
            Ok(base) => base,
            Err(err) if Self::optional_refused(&err) => return Ok(()),
            Err(err) => return Err(err),
        };
        if base.is_some() {
            // Do not overwrite an unexpected or future-format record at this id.
            if self.room.turn.bucket[..head.len()] != head { return Ok(()); }
        } else {
            self.room.turn.bucket.fill(0);
            self.room.turn.bucket[..head.len()].copy_from_slice(&head);
            match self.send(&id, None) {
                Ok(()) => {}
                Err(err) if Self::optional_refused(&err) => return Ok(()),
                Err(err) => return Err(err),
            }
        }
        put32(&mut self.work.summary, IMPORT_TAG, tag);
        Ok(())
    }

    /// Resolve optional CrossInk v3 buckets for `NHH1` page 0 from local state,
    /// the existing verified card cache, or the tag-addressed `NWI1` record.
    /// Fails closed to `None` on missing, refused, or mismatched payloads.
    #[inline(never)]
    fn resolve_import_buckets(&mut self) -> Result<Option<ImportBuckets>, Outcome<L::Failure>> {
        let tag = get32(&self.work.summary, IMPORT_TAG);
        let import = &self.work.summary[8..][..IMPORT];
        if tag == 0 || import[22] == 1 { return Ok(None); }
        if let Some(b) = self.work.buckets.filter(|b| b.tag(import) == tag) { return Ok(Some(b)); }
        if months::read_page(self.card.native, self.card.facts, &months::FILE, 0, self.room.roster.sector).is_some()
            && let Some(b) = peer::cached_buckets(self.room.roster.sector, import, tag)
        {
            return Ok(Some(b));
        }
        let id = self.import_record_id(tag).ok_or(Outcome::Keyless)?;
        match self.fetch(&id, Absence::ReadOnly) {
            Ok(Some(_)) => {}
            Ok(None) => return Ok(None),
            Err(err) if Self::optional_refused(&err) => return Ok(None),
            Err(err) => return Err(err),
        }
        let bytes = &*self.room.turn.bucket;
        let import = &self.work.summary[8..][..IMPORT];
        if bytes[..8] != IMPORT_MAGIC { return Ok(None); }
        Ok(ImportBuckets::decode(&bytes[8..], import).filter(|b| b.tag(import) == tag))
    }

    /// Bring the card's copy of the other Newts' months up to the rows.
    #[inline(never)]
    fn refresh(&mut self) -> Result<(), Outcome<L::Failure>> {
        // Resolve optional buckets before storing any month page so a transient
        // fetch error leaves the card's previous complete `NHH1` intact.
        let buckets = self.resolve_import_buckets()?;
        let mut chunks = 0;
        for index in 0..ORIGINS {
            if Some(index) == self.place.me { continue; }
            if let Some(row) = self.work.row(index) { chunks = chunks.max(row.end).max(row.cut); }
        }
        let mut whole = 0;
        for chunk in 0..chunks {
            let made_from = self.signature(chunk);
            whole = chain(whole, made_from);
            if self.holds(chunk + 1, made_from) { continue; }
            self.others(Some(chunk))?;
            let sum = &mut self.work.months[SUM];
            sum.iter_mut().for_each(peer::balance);
            peer::put_chunk(self.room.turn.bucket, sum);
            self.store(&months::FILE, chunk + 1, made_from)?;
        }
        // The counts alone cannot tell that two Newts finished one book.
        let elsewhere = self.finished_elsewhere();
        self.others(None)?;
        let counts = &self.work.months[SUM][0];
        let [all, all_back, told, told_back] = counts.bucket_seconds.map(|count| count as i32);
        let (sessions, finished) = (counts.pages, all - all_back - told + told_back + elsewhere);
        self.store_books();
        let made_from = peer::put_counts(self.room.turn.bucket, &self.head.collection, self.origin, chunks, whole,
            sessions, finished, &self.work.summary[8..][..IMPORT], buckets.as_ref(), self.work.books);
        if self.holds(0, made_from) { return Ok(()); }
        self.store(&months::FILE, 0, made_from)
    }

    fn holds(&mut self, page: u8, made_from: u32) -> bool {
        months::holds(self.card.native, self.card.facts, page, made_from, self.room.roster.sector)
    }

    #[inline(never)]
    fn store(&mut self, file: &months::Pages, page: u8, made_from: u32) -> Result<(), Outcome<L::Failure>> {
        months::store(self.card.native, self.card.facts, file, page, made_from, self.room.turn.bucket, self.room.roster.sector)
            .ok_or(Outcome::Unconfirmed)
    }

    /// The origins whose reading the `BEFORE` of any row also holds, one bit
    /// each: in one chunk, or with None in the counts without a date.
    #[inline(never)]
    fn held(&self, chunk: Option<u8>) -> u32 {
        (0..ORIGINS).filter_map(|index| self.work.row(index))
            .filter(|row| chunk.is_none_or(|chunk| row.covers(BEFORE, chunk)))
            .fold(0, |held, row| held | row.inside)
    }

    /// Everything that decides the merged chunk. This card's own reading does
    /// only where another card's `BEFORE` holds it.
    #[inline(never)]
    fn signature(&self, chunk: u8) -> u32 {
        let mut all = chunk.into();
        let held = self.held(Some(chunk));
        for index in 0..ORIGINS {
            let Some(row) = self.work.row(index) else { continue; };
            let me = Some(index) == self.place.me;
            let digest = row.digest(chunk).into();
            if (!me || held & 1 << index != 0) && row.covers(OWN, chunk) { all = chain(chain(all, index as u32), digest); }
            if row.covers(BEFORE, chunk) {
                all = chain(all, u32::from(BEFORE) | index as u32 | u32::from(me) << 8);
                all = chain(all, row.inside);
                if chunk + 1 < row.cut { all = chain(all, digest); }
            }
        }
        all
    }

    /// Everything the card does not hold, into `SUM`: one chunk, or with None
    /// the counts without a date.
    #[inline(never)]
    fn others(&mut self, chunk: Option<u8>) -> Result<(), Outcome<L::Failure>> {
        for part in [SUM, SHARED] { peer::clear(&mut self.work.months[part], chunk.unwrap_or(0)); }
        // Several cards can have held one origin. The book is done, so its
        // buffer keeps the first of those origins' `OWN` from a second read.
        let held = self.held(chunk);
        let slot = |index: usize| (held & ((1 << index) - 1)).count_ones() as usize;
        for index in 0..ORIGINS {
            let (me, kept) = (Some(index) == self.place.me, held & 1 << index != 0);
            if me && !kept { continue; }
            let any = self.part(index, OWN, chunk, ONE)?;
            if any && !me { self.work.apply(SUM, ONE, u32::saturating_add); }
            let buffer = self.room.turn.book.prefix.as_chunks_mut::<CHUNK_WIRE>().0;
            if kept && let Some(own) = buffer.get_mut(slot(index)) { peer::put_months(own, &self.work.months[ONE]); }
        }
        for index in 0..ORIGINS {
            if !self.part(index, BEFORE, chunk, REST)? { continue; }
            let row = self.work.row(index).unwrap_or_default();
            for held in (0..ORIGINS).filter(|&held| row.holds(held)) {
                let own = self.room.turn.book.prefix.as_chunks::<CHUNK_WIRE>().0.get(slot(held));
                let one = &mut self.work.months[ONE];
                if !own.is_some_and(|own| get_months(own, chunk.unwrap_or(0), one)) {
                    self.part(held, OWN, chunk, ONE)?;
                }
                self.work.apply(REST, ONE, u32::saturating_sub);
            }
            self.work.apply(SHARED, REST, u32::max);
        }
        if let Some(me) = self.place.me && self.part(me, BEFORE, chunk, REST)? {
            // Cancel `me.BEFORE` against `SHARED` first so `SUM + SHARED` cannot
            // saturate `day_seconds` at u16::MAX before subtracting `me.BEFORE`.
            let [sum, shared, rest, one] = &mut self.work.months;
            *one = *shared;
            for ((s, r), o) in shared.iter_mut().zip(rest.iter_mut()).zip(one.iter()) {
                combine(s, r, u32::saturating_sub);
                combine(r, o, u32::saturating_sub);
            }
            for (s, r) in sum.iter_mut().zip(rest.iter()) {
                combine(s, r, u32::saturating_sub);
            }
        }
        self.work.apply(SUM, SHARED, u32::saturating_add);
        Ok(())
    }

    /// One origin's part, if it has any. The counts without a date come as
    /// one month, so that [`Self::others`] merges both alike: sessions as its
    /// pages, then books finished and books marked unread again as seconds,
    /// and both once more for the origins that the shared table counts.
    #[inline(never)]
    fn part(&mut self, index: usize, kind: Kind, chunk: Option<u8>, out: usize) -> Result<bool, Outcome<L::Failure>> {
        let row = self.work.row(index).unwrap_or_default();
        if let Some(chunk) = chunk && row.covers(kind, chunk) {
            return self.months(index, kind, chunk, out).map(|_| true);
        }
        peer::clear(&mut self.work.months[out], chunk.unwrap_or(0));
        if chunk.is_some() { return Ok(false); }
        let (sessions, finished) = if kind == OWN { (row.sessions, i32::from(row.finished)) }
            else { (row.before_sessions, row.before_finished.into()) };
        let out = &mut self.work.months[out][0];
        out.pages = sessions;
        let counts = [finished, -finished].map(|count| count.max(0) as u32);
        out.bucket_seconds[..2].copy_from_slice(&counts);
        if self.work.spoken & 1 << index != 0 { out.bucket_seconds[2..].copy_from_slice(&counts); }
        Ok(true)
    }
}
