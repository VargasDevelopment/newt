// SPDX-License-Identifier: MIT
//! Months read on the other Newts of a Hub collection (NEWT-362).
//!
//! Each card history publishes two sets of months: what it read itself, and
//! what the card already held when that history began. The first set adds up.
//! Cards copied before sync share the second, so only the largest counts.
//! Peer months exist only beside the local ledger. They never enter it.
//!
//! The card keeps them in pages: one for the counts without a date, then one
//! for each chunk. A page is a signature of what it was made from, its body
//! and a CRC. The first signature also covers all the others, so a copy that
//! was only partly brought up to date counts as none.
use super::{
    CrossInkHistory, FIRST_DAY, FIRST_MONTH, ImportOrigin, MONTH_NONE, STREAK_SECONDS, StatsLedger, StatsMonth, StatsState,
    empty_stats_month, get16, get_month_body, put16, put_month_body,
};
use crate::{
    crosspoint_import::load_stats_imports,
    crossink_stats::CrossInkGlobalCopy,
    reading_history::{ArchiveStatus, CivilDate, detect_ledger_rollback},
    reading_stats_service::{SleepExtras, SleepScreenChoices},
    reading_stats_store::{StatsBackend, StatsLoad, StatsStore},
    reading_stats_sync::Origin,
    sleep_stats::{ReadingHabit, SleepWeek, month_of, reading_habit, sleep_archive_month, sleep_today_archived},
    stats_clock::{StatsClock, stats_date},
    wire::{crc32, get32, put32},
};

/// Five months are the most that fit one 512-byte Hub record.
pub const CHUNK_MONTHS: usize = 5;
/// Twenty years from the first trusted month.
pub const CHUNKS: u8 = 48;
/// A month number and its body.
pub const MONTH_WIRE: usize = 84;
pub type Chunk = [StatsMonth; CHUNK_MONTHS];

pub const PAGE: usize = 512;
pub const IMPORT: usize = 116;
/// Magic (`CIB1`) + `cross_ink_seconds` + `periods[4]` + `weekdays[7]`.
pub const IMPORT_BUCKETS: usize = 52;
const BODY: usize = 4;
const CHECK: usize = PAGE - 4;
const MAGIC: [u8; 4] = *b"NHH1";
const BUCKET_MAGIC: [u8; 4] = *b"CIB1";
const COLLECTION: usize = 16;
const IMPORTED: usize = 48;
const ORIGIN: usize = IMPORTED + IMPORT;
const BUCKETS: usize = ORIGIN + 16;
// Zeros from older firmware: no books.
const BOOKS: usize = BUCKETS + IMPORT_BUCKETS;
const _: () = assert!(BODY + CHUNK_MONTHS * MONTH_WIRE <= CHECK && BOOKS + size_of::<BookCopy>() <= CHECK);

/// The chunk holding `month`. None: no month, or past the last chunk.
pub fn chunk_of(month: u16) -> Option<u8> {
    let chunk = month.checked_sub(FIRST_MONTH)? / CHUNK_MONTHS as u16;
    (chunk < u16::from(CHUNKS)).then_some(chunk as u8)
}

pub fn first_month(chunk: u8) -> u16 {
    FIRST_MONTH + u16::from(chunk) * CHUNK_MONTHS as u16
}

/// Make `out` the months of `chunk`, with no reading.
#[inline(never)]
pub fn clear(out: &mut Chunk, chunk: u8) {
    for (number, month) in (first_month(chunk)..).zip(out) { *month = empty_stats_month(number); }
}

#[inline(never)]
pub fn put_months(bytes: &mut [u8], months: &Chunk) {
    for (month, wire) in months.iter().zip(bytes.as_chunks_mut::<MONTH_WIRE>().0) {
        put16(wire, 0, month.month);
        put_month_body(&mut wire[2..], month);
    }
}

/// Read month `number` from its place in a chunk written by [`put_months`].
#[inline(never)]
pub fn get_month(bytes: &[u8], number: u16, out: &mut StatsMonth) -> bool {
    let slot = usize::from(number - FIRST_MONTH) % CHUNK_MONTHS;
    let Some(wire) = bytes.as_chunks::<MONTH_WIRE>().0.get(slot) else { return false; };
    if get16(wire, 0) != number { return false; }
    let Some(month) = get_month_body(&wire[2..], number) else { return false; };
    *out = month;
    true
}

pub fn seconds(month: &StatsMonth) -> u32 {
    month.bucket_seconds.iter().fold(0, |sum, &s| sum.saturating_add(s))
}

/// Add `value` to a digest of the values before it.
#[inline(never)]
pub fn chain(digest: u32, value: u32) -> u32 {
    let mut bytes = [0; 8];
    put32(&mut bytes, 0, digest);
    put32(&mut bytes, 4, value);
    crc32(&bytes)
}

/// Apply `op` to every counter, keeping `into`'s month number.
#[inline(never)]
pub fn combine(into: &mut StatsMonth, from: &StatsMonth, op: fn(u32, u32) -> u32) {
    into.pages = op(into.pages, from.pages);
    for (a, &b) in into.bucket_seconds.iter_mut().zip(&from.bucket_seconds) { *a = op(*a, b); }
    for (a, &b) in into.day_seconds.iter_mut().zip(&from.day_seconds) {
        *a = op((*a).into(), b.into()).min(u16::MAX.into()) as u16;
    }
}

/// Library seconds and forward turns read since a card history began, not yet
/// matched to months. Reading is dated in order, so the newest months hold it.
/// `month` and `buckets` hold the card's active-month time-of-day baseline from
/// the fence pack when present (`month != MONTH_NONE`), so splitting a copied
/// history preserves exact pre-fence buckets instead of trimming the largest.
pub struct Since {
    pub seconds: u32,
    pub pages: u32,
    pub month: u16,
    pub buckets: [u32; 4],
}

impl Since {
    /// Take this history's own reading out of `month`. Newer months go first.
    /// Days are exact; the fenced month uses its saved baseline buckets before
    /// `balance` reconciles any residual mismatch.
    #[inline(never)]
    pub fn take_from(&mut self, month: &mut StatsMonth) {
        let mut took = 0u32;
        for day in month.day_seconds.iter_mut().rev() {
            let taken = self.seconds.min((*day).into());
            *day -= taken as u16;
            self.seconds -= taken;
            took += taken;
        }
        if took > 0 && self.month != MONTH_NONE && month.month == self.month {
            for (bucket, &base) in month.bucket_seconds.iter_mut().zip(&self.buckets) {
                *bucket = (*bucket).min(base);
            }
        } else if took > 0 && month.day_seconds.contains(&u16::MAX) {
            trim(month, took);
        }
        balance(month);
        let pages = month.pages.min(self.pages);
        self.pages -= pages;
        month.pages -= pages;
    }
}

/// Subtract `excess` seconds from the largest buckets without underflowing.
fn trim(month: &mut StatsMonth, mut excess: u32) {
    while excess > 0 {
        let Some(largest) = month.bucket_seconds.iter_mut().max() else { return; };
        if *largest == 0 { return; }
        let take = (*largest).min(excess);
        *largest -= take;
        excess -= take;
    }
}

/// Make the buckets match `month_is_consistent` after cell-wise merges.
/// When any day saturates at `u16::MAX`, buckets may exceed the capped day sum.
#[inline(never)]
pub fn balance(month: &mut StatsMonth) {
    let days = month.day_seconds.iter().map(|&s| u32::from(s)).sum::<u32>();
    let capped = month.day_seconds.contains(&u16::MAX);
    let total = seconds(month);
    if total < days {
        if let Some(largest) = month.bucket_seconds.iter_mut().max() {
            *largest += days - total;
        }
    } else if !capped && total > days {
        trim(month, total - days);
    }
}

/// Imported history is one copy of another firmware's log. Copies never add
/// up: the larger one wins whole.
fn rank(import: &[u8]) -> (u32, u32) {
    (get32(import, 0), get32(import, 4))
}

#[inline(never)]
fn encode_import(import: &mut [u8], mine: &CrossInkHistory) {
    for (i, n) in [mine.seconds, mine.pages, mine.sessions, mine.finished, mine.newest_day].into_iter().enumerate() {
        put32(import, 4 * i, n);
    }
    put16(import, 20, mine.longest_streak);
    put16(import, 22, mine.origin as u16);
    import[24..IMPORT].copy_from_slice(&mine.days);
}

#[inline(never)]
pub fn keep_larger_import(import: &mut [u8], mine: &CrossInkHistory) {
    if (mine.seconds, mine.pages) <= rank(import) { return; }
    encode_import(import, mine);
}

/// True when `import` holds the exact 116-byte encoding of `mine`.
#[inline(never)]
pub fn import_matches(import: &[u8], mine: &CrossInkHistory) -> bool {
    let mut encoded = [0u8; IMPORT];
    encode_import(&mut encoded, mine);
    import == encoded
}

/// Optional CrossInk v3 period and weekday buckets carried beside the winning
/// `IMPORT` block without inventing timestamps.
/// Layout matches CrossInk v3 little-endian words directly:
/// `0..4`: `cross_ink_seconds`, `4..20`: `periods[4]`, `20..48`: `weekdays[7]`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ImportBuckets([u8; 48]);

impl ImportBuckets {
    /// Construct from explicit fields (used by tests).
    pub fn from_parts(cross_ink_seconds: u32, periods: [u32; 4], weekdays: [u32; 7]) -> Self {
        let mut raw = [0u8; 48];
        put32(&mut raw, 0, cross_ink_seconds);
        for (i, v) in periods.into_iter().enumerate() { put32(&mut raw, 4 + 4 * i, v); }
        for (i, v) in weekdays.into_iter().enumerate() { put32(&mut raw, 20 + 4 * i, v); }
        Self(raw)
    }

    pub fn cross_ink_seconds(&self) -> u32 { get32(&self.0, 0) }

    pub fn periods(&self) -> [u32; 4] {
        let mut out = [0u32; 4];
        for (i, slot) in out.iter_mut().enumerate() { *slot = get32(&self.0, 4 + 4 * i); }
        out
    }

    pub fn weekdays(&self) -> [u32; 7] {
        let mut out = [0u32; 7];
        for (i, slot) in out.iter_mut().enumerate() { *slot = get32(&self.0, 20 + 4 * i); }
        out
    }

    /// Extract validated CrossInk v3 buckets from a global copy.
    #[inline(never)]
    pub fn from_global(bytes: &[u8], cross_ink_seconds: u32) -> Option<Self> {
        use crate::crossink_stats::{CrossInkFile, GLOBAL_BYTES, classify_cross_ink_global};
        if bytes.len() != GLOBAL_BYTES || classify_cross_ink_global(bytes) != CrossInkFile::Valid {
            return None;
        }
        let mut raw = [0u8; 48];
        put32(&mut raw, 0, cross_ink_seconds);
        raw[4..48].copy_from_slice(&bytes[17..61]);
        let out = Self(raw);
        out.consistent_with(cross_ink_seconds, ImportOrigin::CrossInk).then_some(out)
    }

    /// True when period and weekday totals stay within `cross_ink_seconds` and
    /// match the winning import's origin and lifetime total.
    #[inline(never)]
    pub fn consistent_with(&self, import_seconds: u32, origin: ImportOrigin) -> bool {
        if origin == ImportOrigin::CrossPoint { return false; }
        let ink = self.cross_ink_seconds();
        let total_ok = if origin == ImportOrigin::CrossInk {
            ink == import_seconds
        } else {
            ink <= import_seconds
        };
        let cap = u64::from(ink);
        let sum = |slice: &[u8]| slice.chunks_exact(4).fold(0u64, |acc, c| acc + u64::from(get32(c, 0)));
        let (ps, ws) = (sum(&self.0[4..20]), sum(&self.0[20..48]));
        total_ok && (ps != 0 || ws != 0) && ps <= cap && ws <= cap
    }

    #[inline(never)]
    pub fn encode(&self, out: &mut [u8]) {
        let Some(dst) = out.get_mut(..IMPORT_BUCKETS) else { return; };
        dst[..4].copy_from_slice(&BUCKET_MAGIC);
        dst[4..IMPORT_BUCKETS].copy_from_slice(&self.0);
    }

    /// Decode and validate `ImportBuckets` against a 116-byte wire `IMPORT` block.
    #[inline(never)]
    pub fn decode(bytes: &[u8], import: &[u8]) -> Option<Self> {
        if bytes.len() < IMPORT_BUCKETS || bytes[..4] != BUCKET_MAGIC
            || import.len() < IMPORT || import[23] != 0
        {
            return None;
        }
        let origin = match import[22] {
            0 => ImportOrigin::CrossInk,
            1 => ImportOrigin::CrossPoint,
            2 => ImportOrigin::Both,
            _ => return None,
        };
        let mut raw = [0u8; 48];
        raw.copy_from_slice(&bytes[4..IMPORT_BUCKETS]);
        let out = Self(raw);
        out.consistent_with(get32(import, 0), origin).then_some(out)
    }

    /// Non-zero digest binding these buckets to the exact 116-byte `IMPORT`.
    #[inline(never)]
    pub fn tag(&self, import: &[u8]) -> u32 {
        chain(crc32(import), crc32(&self.0)).max(1)
    }
}

/// Reuse preserved buckets from an already verified `NHH1` page 0 when they
/// match the `IMPORT` block and `tag`.
#[inline(never)]
pub fn cached_buckets(page: &[u8; PAGE], import: &[u8], tag: u32) -> Option<ImportBuckets> {
    if tag == 0 || page[BODY..8] != MAGIC { return None; }
    ImportBuckets::decode(&page[BUCKETS..], import).filter(|b| b.tag(import) == tag)
}

/// Which copy of the shared book table goes with these pages: the table's
/// digest, the ledger that its rows of this card were read beside, the mark
/// of this card's origin, and how many parts it has.
pub type BookCopy = [u32; 4];

/// The book copy beside `origin` in an undamaged first page.
#[inline(never)]
pub fn books(page: &[u8; PAGE], collection: &[u8; 32], origin: Origin) -> Option<BookCopy> {
    (page[BODY..8] == MAGIC && page[COLLECTION..IMPORTED] == *collection && beside(page, origin))
        .then(|| core::array::from_fn(|i| get32(page, BOOKS + 4 * i)))
}

/// Fill the first page, beside the history of `origin` and before `chunks` more whose signatures [`chain`] to
/// `whole`. Returns its own signature.
#[inline(never)]
pub fn put_counts(
    page: &mut [u8; PAGE], collection: &[u8; 32], origin: Origin, chunks: u8, whole: u32,
    sessions: u32, finished: i32, import: &[u8], buckets: Option<&ImportBuckets>, books: BookCopy,
) -> u32 {
    page.fill(0);
    page[BODY..8].copy_from_slice(&MAGIC);
    put32(page, 8, u32::from(chunks));
    // Below zero when a copy of a card marked books unread again.
    put16(page, 9, finished.clamp(i16::MIN.into(), i16::MAX.into()) as i16 as u16);
    put32(page, 12, sessions);
    page[COLLECTION..IMPORTED].copy_from_slice(collection);
    page[IMPORTED..ORIGIN].copy_from_slice(import);
    page[ORIGIN..][..16].copy_from_slice(origin.bytes());
    if let Some(buckets) = buckets {
        buckets.encode(&mut page[BUCKETS..]);
    }
    for (i, value) in books.into_iter().enumerate() { put32(page, BOOKS + 4 * i, value); }
    chain(whole, crc32(&page[BODY..CHECK]))
}

/// Fill the page of one chunk.
pub fn put_chunk(page: &mut [u8; PAGE], months: &Chunk) {
    page.fill(0);
    put_months(&mut page[BODY..], months);
}

pub fn seal(page: &mut [u8; PAGE], signature: u32) {
    put32(page, 0, signature);
    let check = crc32(&page[..CHECK]);
    put32(page, CHECK, check);
}

/// The signature of an undamaged page.
#[inline(never)]
pub fn signature(page: &[u8; PAGE]) -> Option<u32> {
    (crc32(&page[..CHECK]) == get32(page, CHECK)).then(|| get32(page, 0))
}

/// Whether the pages were made beside the history of `origin`. Beside any
/// other, what they leave out as already held may not be there, or be more.
pub fn beside(page: &[u8; PAGE], origin: Origin) -> bool {
    page[ORIGIN..][..16] == *origin.bytes()
}

/// How many pages follow the first one.
pub fn chunks(page: &[u8; PAGE]) -> u8 {
    page[8].min(CHUNKS)
}

type Load<'a> = &'a mut dyn FnMut(u16, &mut StatsMonth) -> ArchiveStatus;

/// The one place local and peer months meet. Every history view and the Sleep
/// screen read through it.
#[derive(Default)]
pub struct Overlay<'a> {
    /// The first page. None: no peer reading that can be trusted whole.
    counts: Option<&'a [u8; PAGE]>,
    pages: &'a [[u8; PAGE]],
    today: StatsClock,
    seconds: u32,
    turns: u32,
    oldest: u16,
    newest: u16,
}

impl<'a> Overlay<'a> {
    /// `bytes` is the card's copy, or anything else, which counts as none.
    #[inline(never)]
    pub fn new(bytes: &'a [u8], collection: &[u8; 32], today: StatsClock) -> Self {
        let mut all = Self { today, ..Self::default() };
        let Some((counts, rest)) = bytes.as_chunks().0.split_first() else { return all; };
        let Some(pages) = rest.get(..chunks(counts).into()) else { return all; };
        let mut whole = 0;
        for page in pages {
            let Some(signature) = signature(page) else { return all; };
            whole = chain(whole, signature);
        }
        if signature(counts) != Some(chain(whole, crc32(&counts[BODY..CHECK])))
            || counts[BODY..8] != MAGIC || counts[COLLECTION..IMPORTED] != *collection
        {
            return all;
        }
        (all.counts, all.pages) = (Some(counts), pages);
        let mut month = StatsMonth::default();
        for number in FIRST_MONTH..first_month(chunks(counts)) {
            if !all.month(number, &mut month) { continue; }
            all.seconds = all.seconds.saturating_add(seconds(&month));
            all.turns = all.turns.saturating_add(month.pages);
            all.newest = number;
            if all.oldest == MONTH_NONE { all.oldest = number; }
        }
        all
    }

    pub fn present(&self) -> bool { self.counts.is_some() }

    /// False: no peer read in this month, as for a month with no archive.
    ///
    /// A Newt whose clock or time zone is ahead can already hold tomorrow.
    /// Leave such days out: a day after today would look like a clock set back.
    #[inline(never)]
    fn month(&self, number: u16, out: &mut StatsMonth) -> bool {
        let today = self.today;
        if today.trusted() && number > today.month { return false; }
        let Some(page) = chunk_of(number).and_then(|chunk| self.pages.get(usize::from(chunk))) else { return false; };
        if !get_month(&page[BODY..], number, out) { return false; }
        if today.trusted() && number == today.month {
            let future: u32 = out.day_seconds[usize::from(today.day_of_month)..].iter().map(|&s| u32::from(s)).sum();
            out.day_seconds[usize::from(today.day_of_month)..].fill(0);
            if future > 0 {
                trim(out, future);
                balance(out);
                // Turns carry no day. Keep them only beside kept reading.
                if seconds(out) == 0 { out.pages = 0; }
            }
        }
        out.pages != 0 || seconds(out) != 0
    }

    /// Show the published import unless `mine` holds more or is already
    /// identical. Two imports of one size can differ, and every Newt must show
    /// the same one; when `mine` is byte-for-byte identical, keep local copy
    /// ownership so the source reader preserves its local buckets even before
    /// its first upgraded Sync.
    #[inline(never)]
    pub fn larger_import(&self, mine: &mut CrossInkHistory) -> bool {
        let Some(import) = self.counts.map(|page| &page[IMPORTED..][..IMPORT]) else { return false; };
        if rank(import) == (0, 0) || rank(import) < (mine.seconds, mine.pages) || import_matches(import, mine) {
            return false;
        }
        for (i, n) in [&mut mine.seconds, &mut mine.pages, &mut mine.sessions, &mut mine.finished, &mut mine.newest_day]
            .into_iter().enumerate()
        {
            *n = get32(import, 4 * i);
        }
        mine.longest_streak = get16(import, 20);
        mine.origin = match import[22] { 0 => ImportOrigin::CrossInk, 1 => ImportOrigin::CrossPoint, _ => ImportOrigin::Both };
        mine.days.copy_from_slice(&import[24..]);
        true
    }

    /// Validated CrossInk v3 buckets carried in `NHH1` page 0, or `None` when
    /// absent (legacy `NHH1`), CrossPoint-only, or inconsistent with `IMPORT`.
    /// Call only when [`Self::larger_import`] won.
    pub fn import_buckets(&self) -> Option<ImportBuckets> {
        let page = self.counts?;
        ImportBuckets::decode(&page[BUCKETS..], &page[IMPORTED..][..IMPORT])
    }

    /// Validated peer CrossInk buckets when `NHH1`'s `IMPORT` matches `history`.
    fn peer_buckets_for(&self, history: &CrossInkHistory) -> Option<ImportBuckets> {
        let page = self.counts?;
        let import = &page[IMPORTED..][..IMPORT];
        if !import_matches(import, history) { return None; }
        ImportBuckets::decode(&page[BUCKETS..], import)
    }

    /// Weekday seconds for the Days screen: uses peer buckets when the peer
    /// import won (never mixing a smaller local copy), else the local copy,
    /// falling back to validated peer buckets when an identical local copy has
    /// none.
    #[inline(never)]
    pub fn weekdays(
        &self, peer_import: bool, local_loaded: bool, local_bytes: &[u8], history: &CrossInkHistory,
    ) -> [u32; 7] {
        let mut out = [0; 7];
        if peer_import {
            if let Some(b) = self.import_buckets() { out = b.weekdays(); }
        } else {
            if local_loaded {
                crate::stats_graph_data::cross_ink_global_weekdays(local_bytes, &mut out);
            }
            if out == [0; 7] {
                if let Some(b) = self.peer_buckets_for(history) { out = b.weekdays(); }
            }
        }
        out
    }

    /// Period seconds, CrossInk total, and whether Time of Day should omit the
    /// CrossInk inclusion note (true when a peer CrossInk import won without
    /// preserved buckets).
    #[inline(never)]
    pub fn periods(
        &self, peer_import: bool, local_loaded: bool, local_bytes: &[u8],
        local_seconds: u32, history: &CrossInkHistory,
    ) -> ([u32; 4], u32, bool) {
        if peer_import {
            return match self.import_buckets() {
                Some(b) => (b.periods(), b.cross_ink_seconds(), false),
                None => ([0; 4], 0, history.origin != ImportOrigin::CrossPoint),
            };
        }
        let mut out = [0; 4];
        if local_loaded {
            crate::stats_graph_data::cross_ink_global_periods(local_bytes, &mut out);
        }
        if out == [0; 4] {
            if let Some(b) = self.peer_buckets_for(history) {
                let p = b.periods();
                if p != [0; 4] {
                    return (p, b.cross_ink_seconds(), false);
                }
            }
        }
        (out, local_seconds, false)
    }

    /// The local ledger with the peers' totals, span and newest month.
    #[inline(never)]
    pub fn ledger(&self, local: &StatsLedger) -> StatsLedger {
        let mut all = *local;
        let Some(counts) = self.counts else { return all; };
        all.seconds = all.seconds.saturating_add(self.seconds);
        all.pages = all.pages.saturating_add(self.turns);
        all.sessions = all.sessions.saturating_add(get32(counts, 12));
        all.books_finished = all.books_finished.saturating_add_signed(get16(counts, 9) as i16);
        if self.newest == MONTH_NONE { return all; }
        if all.oldest == MONTH_NONE || self.oldest < all.oldest { all.oldest = self.oldest; }
        if self.newest > all.newest {
            all.newest = self.newest;
            all.month = empty_stats_month(self.newest);
        }
        let mut month = StatsMonth::default();
        if self.month(all.month.month, &mut month) { combine(&mut all.month, &month, u32::saturating_add); }
        all
    }

    /// One month of [`Self::ledger`]. A local archive that cannot be read
    /// stays an error: peers must not hide it.
    #[inline(never)]
    pub fn load(&self, local: &StatsLedger, number: u16, out: &mut StatsMonth, archive: Load<'_>) -> ArchiveStatus {
        let status = if number == local.month.month {
            *out = local.month;
            ArchiveStatus::Loaded
        } else if number >= local.oldest && number <= local.newest {
            archive(number, out)
        } else {
            ArchiveStatus::Absent
        };
        let mut month = StatsMonth::default();
        if status.is_error() || !self.month(number, &mut month) { return status; }
        if status == ArchiveStatus::Absent { *out = empty_stats_month(number); }
        combine(out, &month, u32::saturating_add);
        ArchiveStatus::Loaded
    }

    fn habit(&self, local: &StatsLedger, unsaved_today: u32, archive: Load<'_>) -> Option<ReadingHabit> {
        let all = self.ledger(local);
        let number = sleep_archive_month(&all, self.today, true);
        let mut last = StatsMonth::default();
        let read = match self.load(local, number, &mut last, archive) {
            ArchiveStatus::Loaded => Some(&last),
            ArchiveStatus::Absent => {
                last = empty_stats_month(number);
                Some(&last)
            }
            _ => return None,
        };
        Some(reading_habit(&all, read, self.today, unsaved_today))
    }

    /// The month as far as it can be read. False: some of it is missing.
    fn readable(&self, local: &StatsLedger, number: u16, out: &mut StatsMonth, archive: Load<'_>) -> bool {
        let mut whole = true;
        let status = self.load(local, number, out, &mut |number, out| {
            let status = archive(number, out);
            whole = status == ArchiveStatus::Loaded;
            status
        });
        if status != ArchiveStatus::Loaded {
            *out = empty_stats_month(number);
            self.month(number, out);
        }
        whole && status == ArchiveStatus::Loaded
    }

    /// The last seven days, and once all were read, how long the streak is.
    /// Local rings survive gaps in the card history, but a count needs
    /// every month Stats would read, even those before the streak.
    #[inline(never)]
    fn week(
        &self, local: &StatsLedger, import: &CrossInkHistory, mut known: bool, local_days: u8, unsaved_today: u32,
        archive: Load<'_>,
    ) -> SleepWeek {
        let mut month = StatsMonth::default();
        let all = self.ledger(local);
        let held = all.oldest..=all.newest;
        known &= !detect_ledger_rollback(&all, CivilDate::from_clock(self.today), Some(import));
        let (mut days, mut streak) = (local_days, 0u16);
        for (back, day) in (0u16..).zip((FIRST_DAY..=self.today.day).rev()) {
            if back >= 7 && streak < back { break; }
            let number = month_of(day);
            if month.month != number {
                known &= self.readable(local, number, &mut month, archive) || !held.contains(&number);
            }
            let mut seconds = u32::from(month.day_seconds[usize::from(stats_date(day).day - 1)]);
            if back == 0 { seconds = seconds.saturating_add(unsaved_today); }
            if seconds < STREAK_SECONDS.into() && !import.read(day.into()) { continue; }
            if back < 7 { days |= 1 << back; }
            if streak == back { streak += 1; }
        }
        if known && streak >= 7 && all.oldest != MONTH_NONE {
            // Imported days can extend past the newest recorded month.
            let mut older = all.oldest..month.month.min(all.newest + 1);
            known = older.all(|number| self.readable(local, number, &mut month, archive));
        }
        SleepWeek { days, streak: if known && streak >= 7 { streak } else { 0 } }
    }

    /// Bring what the Sleep screen shows of this card up to every Newt.
    /// `extras` stays as it is where peers have nothing to add, or the card
    /// cannot supply its part.
    #[inline(never)]
    pub fn sleep_extras<B: StatsBackend>(
        &self, store: &mut B, choices: SleepScreenChoices, unsaved_today: u32, extras: &mut SleepExtras,
    ) {
        if !self.present() || !self.today.trusted() { return; }
        let mut stats = StatsStore::new(store);
        let mut state = StatsState::default();
        if stats.load_ledger(&mut state) != StatsLoad::Loaded {
            // This card's own count would be short of the peers' days.
            extras.streak = 0;
            return;
        }
        let Some(ledger) = state.seeded().filter(|l| !sleep_today_archived(l, self.today)) else { return; };
        if choices.habit && let Some(habit) =
            self.habit(ledger, unsaved_today, &mut |month, out| stats.load_month(month, out).into())
        {
            extras.habit = habit;
        }
        if choices.week {
            let mut import = CrossInkHistory::default();
            let status = load_stats_imports(stats.store(), &mut CrossInkGlobalCopy::default(), &mut import).status;
            let known = !status.is_error();
            if known { self.larger_import(&mut import); }
            let week = self.week(ledger, &import, known, extras.days, unsaved_today,
                &mut |month, out| stats.load_month(month, out).into());
            extras.week = true;
            (extras.days, extras.streak) = (week.days, week.streak);
        }
    }
}

#[cfg(test)]
#[path = "reading_stats_peer_tests.rs"]
mod tests;
