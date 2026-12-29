// SPDX-License-Identifier: MIT
//! Read-only import of CrossPoint 2.1 reading sessions (NEWT-402).
//!
//! CrossPoint appends one JSON line per reading session to
//! `/.crosspoint/reading_sessions.jsonl` and never trims it. Newt only opens
//! that file for reading. Each line gives a start, a duration and a time zone
//! offset. Its positions are hints only, so Newt counts time, sessions and the
//! start day. It never counts page turns or finished books. Every counted line
//! adds its time and day; only lines of a minute or more add a session, as
//! Stats counts "Sessions (1 min+)".
//!
//! Newt keeps one record, `Newt/Stats/newt-stats-cp.nrs` (`NWTP` v1). It holds
//! the totals of exactly one log's complete lines, with their length and
//! SHA-256. The record holds absolute totals, not a running sum. A retry, a
//! re-import or a card transfer can only write the same totals again, so
//! nothing counts twice. A log that still starts with the saved lines extends
//! them. Any other log (truncated, reordered or from another reader) is
//! ignored, preserving the saved totals. Older Newt never lists this file,
//! and NWTS, NWTM and NWTB stay v1, so a downgrade keeps native Stats.
//!
//! Record layout, 156 bytes:
//! - 0..12: magic `NWTP`, version 1, generation;
//! - 12..48: complete-line length and its SHA-256;
//! - 48..60: seconds, sessions, newest recorded day;
//! - 60..152: recorded days, bit k is `newest - k` (the CrossInk layout);
//! - 152..156: FNV-1a.
#![forbid(unsafe_code)]
use core::ffi::CStr;

use crate::crossink_import::io::{Path, read_chunk};
use crate::json::Json;
use crate::crossink_import::{
    BookHasher, Files, HashFactory, ImportResult, IoError, clear_streak_cache, freeze,
};
use crate::crossink_stats::{CrossInkGlobalCopy, cross_ink_history};
use crate::reading_history::{ArchiveStatus, classify_cross_ink_load, snapshot_revision};
use crate::reading_stats::{
    CROSS_INK_HISTORY_DAYS, CrossInkHistory, ImportOrigin, LEDGER_BYTES, LEDGER_MAGIC, STREAK_SECONDS, StatsDecode,
    StatsDigest, StatsLedger, classify_stats_record,
};
use crate::reading_stats_store::{LEDGER_NAMESPACE, StatsBackend, StatsLoad, StatsStore, load, valid_ledger};
use crate::stats_clock::{STATS_FIRST_DAY, STATS_LAST_DAY};
use crate::wire::{fnv1a, get32, put32};

pub const NAMESPACE: &str = "newt_stats_cp";
const MAGIC: u32 = u32::from_le_bytes(*b"NWTP");
const RECORD_BYTES: usize = 156;
const DAY_BYTES: usize = CROSS_INK_HISTORY_DAYS.div_ceil(8);
const LOG: &[u8] = b"/.crosspoint/reading_sessions.jsonl";
/// CrossPoint's line buffer: at most 511 bytes of JSON, then LF.
const LINE_BYTES: usize = 512;
/// About 24,000 sessions. A longer log is refused, not read in part.
const LOG_MAX_BYTES: u64 = 4 * 1024 * 1024;
/// Unix time of 2000-01-01, where Newt's clock counts from.
pub const UNIX_2000: u32 = 946_684_800;
// Upload bounds from CrossPoint 2.1's ReadingSessionLog.cpp.
const MIN_START: u32 = UNIX_2000;
const MIN_SECONDS: u32 = 10;
const MAX_SECONDS: u32 = 7 * 86_400;
/// Newt's own session threshold (the tracker's `SESSION`).
const SESSION_SECONDS: u32 = 60;
const FUTURE_SECONDS: u32 = 300;
/// Days a scan holds under a minute at once; see `Tally::partial`.
const PARTIAL_DAYS: usize = 4;
/// CrossPoint drops a repeated start within one upload batch of 20.
const RECENT_STARTS: usize = 20;
/// Newt's calendar ends with 2099; no CrossPoint clock goes past it either.
const END_START: u32 = 4_102_444_800;
const UNIX_DAYS_TO_2000: i64 = 10_957;

/// Newt's trusted clock: UTC Unix time, and the day it is in Newt's zone
/// (days from 2000-01-01, as Stats counts them).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Clock {
    pub unix: u32,
    pub today: u32,
}

/// A log's complete lines: their byte length and SHA-256.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct Prefix {
    len: u32,
    digest: StatsDigest,
}

/// The saved import: one log's prefix and the totals read from it. Only
/// seconds, sessions, `newest_day` and `days` of `history` are used.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct Record {
    prefix: Prefix,
    history: CrossInkHistory,
}

/// What one log holds, with the lines Newt could not count.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct Scan {
    size: u64,
    record: Record,
    /// Lines that are malformed, out of bounds, repeated, or not yet ended.
    skipped: u32,
}

fn encode_record(record: &Record) -> [u8; RECORD_BYTES] {
    let mut b = [0; RECORD_BYTES];
    put32(&mut b, 0, MAGIC);
    put32(&mut b, 4, 1);
    put32(&mut b, 12, record.prefix.len);
    b[16..48].copy_from_slice(&record.prefix.digest);
    let h = &record.history;
    put32(&mut b, 48, h.seconds);
    put32(&mut b, 52, h.sessions);
    put32(&mut b, 56, h.newest_day);
    b[60..152].copy_from_slice(&h.days);
    let sum = fnv1a(&b[..152]);
    put32(&mut b, 152, sum);
    b
}

fn decode_record(b: &[u8]) -> Option<Record> {
    if b.len() != RECORD_BYTES || classify_stats_record(b, MAGIC) != StatsDecode::Valid {
        return None;
    }
    let mut history = CrossInkHistory {
        seconds: get32(b, 48),
        sessions: get32(b, 52),
        newest_day: get32(b, 56),
        origin: ImportOrigin::CrossPoint,
        ..CrossInkHistory::default()
    };
    history.days.copy_from_slice(&b[60..152]);
    let unused_bits = history.days[DAY_BYTES - 1] >> (CROSS_INK_HISTORY_DAYS % 8);
    // The newest day is the last session's, read for a minute or not.
    let dated = (u32::from(STATS_FIRST_DAY)..=u32::from(STATS_LAST_DAY)).contains(&history.newest_day);
    let undated = history.newest_day == 0 && history.days.iter().all(|&d| d == 0);
    // Each read day has a minute of the time, and none is before Stats begin.
    let read_days = history.days.iter().map(|d| u64::from(d.count_ones())).sum::<u64>();
    let first_back = history.newest_day.saturating_sub(u32::from(STATS_FIRST_DAY)) as usize + 1;
    let early = (first_back..CROSS_INK_HISTORY_DAYS).any(|back| history.bit(back));
    // Older v1 writers can leave an empty import.
    let consistent = (history.seconds > 0 || undated)
        && u64::from(history.sessions) * u64::from(SESSION_SECONDS) <= u64::from(history.seconds)
        && read_days * u64::from(STREAK_SECONDS) <= u64::from(history.seconds)
        && unused_bits == 0
        && !early
        && (dated || undated);
    let mut digest = [0; 32];
    digest.copy_from_slice(&b[16..48]);
    consistent.then_some(Record {
        prefix: Prefix { len: get32(b, 12), digest },
        history,
    })
}

// Out of line, so both slots leave the stack before the merge.
#[cfg_attr(feature = "hub", inline(never))]
fn load_record<B: StatsBackend>(store: &mut B, out: &mut Record) -> StatsLoad {
    load::<RECORD_BYTES>(
        store,
        NAMESPACE,
        MAGIC,
        |b| decode_record(b).is_some(),
        |b| {
            if let Some(record) = decode_record(b) {
                *out = record;
            }
        },
    )
}

/// Adds CrossPoint time, sessions and recorded days to imported history.
/// Page turns and finished books stay CrossInk's: CrossPoint keeps neither.
fn merge(into: &mut CrossInkHistory, from: &CrossInkHistory, cross_ink: bool) {
    into.seconds = into.seconds.saturating_add(from.seconds);
    into.sessions = into.sessions.saturating_add(from.sessions);
    if !from.empty() {
        into.advance(from.newest_day);
        let oldest = from.newest_day.saturating_sub(CROSS_INK_HISTORY_DAYS as u32 - 1);
        for day in oldest..=from.newest_day {
            if from.read(day) {
                into.mark(day);
            }
        }
    }
    into.origin = if cross_ink { ImportOrigin::Both } else { ImportOrigin::CrossPoint };
}

/// The imported history Stats shows and how well it loaded.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Imported {
    /// The worse of both sources.
    pub status: ArchiveStatus,
    /// CrossInk's copy alone: only it holds weekday totals and book facts.
    pub cross_ink: ArchiveStatus,
    /// CrossInk's own lifetime seconds, which its time-of-day buckets split.
    pub cross_ink_seconds: u32,
    pub present: bool,
}
impl Imported {
    /// The revision Stats binds its views and book lookups to.
    pub fn revision(&self, ledger: &StatsLedger, history: &CrossInkHistory) -> u32 {
        snapshot_revision(ledger, self.present.then_some(history), self.status)
    }
}

/// Loads what the Stats screen shows from other firmware: CrossInk's copy,
/// which its graphs also decode, and `history` with the CrossPoint import
/// merged in. The screen and its book lookup both load through here, so
/// they agree on the revision.
pub fn load_stats_imports<B: StatsBackend>(
    store: &mut B,
    copy: &mut CrossInkGlobalCopy,
    history: &mut CrossInkHistory,
) -> Imported {
    let loaded = StatsStore::new(&mut *store).load_cross_ink_copy(copy);
    *history = cross_ink_history(copy);
    with_cross_point(store, history, classify_cross_ink_load(loaded, copy.status))
}

/// Merges the saved CrossPoint import into an already loaded CrossInk
/// history. Either source still shows when the other cannot be read; the
/// status then reports the failure.
fn with_cross_point<B: StatsBackend>(
    store: &mut B,
    history: &mut CrossInkHistory,
    cross_ink: ArchiveStatus,
) -> Imported {
    let mut record = Record::default();
    let mut cross_point = ArchiveStatus::from(load_record(store, &mut record));

    if cross_point == ArchiveStatus::Loaded && record.history.seconds == 0 {
        cross_point = ArchiveStatus::Absent;
    }
    let ink = cross_ink == ArchiveStatus::Loaded;
    if !ink {
        *history = CrossInkHistory::default();
    }
    let cross_ink_seconds = history.seconds;
    if cross_point == ArchiveStatus::Loaded {
        merge(history, &record.history, ink);
    }
    let worst = |a: ArchiveStatus, b: ArchiveStatus| {
        [ArchiveStatus::Unavailable, ArchiveStatus::Corrupt, ArchiveStatus::Unsupported]
            .into_iter()
            .find(|&s| s == a || s == b)
    };
    let present = ink || cross_point == ArchiveStatus::Loaded;
    let status = worst(cross_ink, cross_point).unwrap_or(if present {
        ArchiveStatus::Loaded
    } else {
        ArchiveStatus::Absent
    });
    Imported { status, cross_ink, cross_ink_seconds, present }
}

/// Hub import loader: preserves the raw `CrossInkGlobalCopy` for v3 bucket
/// extraction while keeping [`load_imported`]'s readability semantics (a
/// readable `Unrecoverable`/`Newer` CrossInk record does not fail `whole`).
#[cfg(feature = "hub")]
#[inline(never)]
pub fn load_imported_copy<B: StatsBackend>(
    store: &mut B,
    copy: &mut CrossInkGlobalCopy,
    history: &mut CrossInkHistory,
) -> (u32, bool, bool) {
    let loaded = crate::reading_stats_store::load_cross_ink_copy_dyn(store, copy);
    let ink_unreadable = loaded != StatsLoad::Loaded && loaded != StatsLoad::Absent;
    let ink = loaded == StatsLoad::Loaded && copy.status == crate::crossink_stats::CrossInkStatus::Imported;
    *history = if ink { cross_ink_history(copy) } else { CrossInkHistory::default() };
    let imported = with_cross_point(
        store,
        history,
        if ink { ArchiveStatus::Loaded } else { ArchiveStatus::Absent },
    );
    (imported.cross_ink_seconds, !(ink_unreadable || imported.status.is_error()), imported.present)
}

/// Loads CrossInk and CrossPoint imports for summaries; true when either is
/// present. `unreadable` is set when either saved record cannot be read.
#[cfg(feature = "hub")]
pub fn load_imported<B: StatsBackend>(
    store: &mut B,
    history: &mut CrossInkHistory,
    unreadable: Option<&mut bool>,
) -> bool {
    let mut copy = CrossInkGlobalCopy::default();
    let (_, whole, present) = load_imported_copy(store, &mut copy, history);
    if let Some(flag) = unreadable {
        *flag |= !whole;
    }
    present
}

/// Loads CrossInk and CrossPoint imports for summaries; true when either is
/// present. `unreadable` is set when either saved record cannot be read.
#[cfg(not(feature = "hub"))]
pub fn load_imported<B: StatsBackend>(
    store: &mut B,
    history: &mut CrossInkHistory,
    unreadable: Option<&mut bool>,
) -> bool {
    let mut ink_unreadable = false;
    let ink = StatsStore::new(&mut *store).load_cross_ink(history, Some(&mut ink_unreadable));
    let status = if ink { ArchiveStatus::Loaded } else { ArchiveStatus::Absent };
    let imported = with_cross_point(store, history, status);
    if let Some(flag) = unreadable {
        *flag |= ink_unreadable || imported.status.is_error();
    }
    imported.present
}

/// Idle import. The source is read-only. A previous import is authoritative
/// unless the same log grew and the new totals preserve the saved reading.
pub fn import_cross_point<B: StatsBackend, F: Files, H: HashFactory>(
    store: &mut B,
    files: &mut F,
    hash: &mut H,
    card_root: &CStr,
    clock: Option<Clock>,
    cancelled: &mut dyn FnMut() -> bool,
) -> ImportResult {
    let log = Path::new(&[card_root.to_bytes(), LOG]);
    let Ok(log) = log.c_str() else { return ImportResult::Unavailable };
    if cancelled() { return ImportResult::Cancelled; }
    let mut file = match files.open(log) {
        Ok(file) => file,
        Err(IoError::Missing) => return ImportResult::Nothing,
        Err(_) => return ImportResult::Unavailable,
    };
    let mut saved = Record::default();
    let read = (|| {
        let size = files.size(&mut file).map_err(|_| ImportResult::Unavailable)?;
        if size == 0 { return Err(ImportResult::Nothing); }
        if size > LOG_MAX_BYTES { return Err(ImportResult::Unsupported); }
        match load_record(store, &mut saved) {
            StatsLoad::Loaded if saved.history.seconds > 0 => {}
            StatsLoad::Loaded | StatsLoad::Absent | StatsLoad::Corrupt => saved = Record::default(),
            StatsLoad::Unsupported => return Err(ImportResult::Unsupported),
            StatsLoad::Unavailable => return Err(ImportResult::Unavailable),
        }
        if size <= u64::from(saved.prefix.len) { return Err(ImportResult::Nothing); }
        scan_log(files, hash, &mut file, size, clock, &saved.prefix, cancelled)
    })();
    let _ = files.close(file);
    let mut scan = match read { Ok(scan) => scan, Err(result) => return result };
    let record = &mut scan.record;
    let new = &record.history;
    let old = &saved.history;
    if record.prefix.len <= saved.prefix.len || !covers(new, old)
        || (new.seconds == old.seconds && new.sessions == old.sessions
            && !recorded(new).any(|day| !old.read(day))) {
        return ImportResult::Nothing;
    }
    // A torn tail or a saved prefix means the first hash did not cover
    // exactly the complete lines. Hash those bytes before any write.
    if saved.prefix.len != 0 || u64::from(record.prefix.len) != scan.size {
        record.prefix.digest = match digest_prefix(files, hash, log, record.prefix.len, scan.size, cancelled) {
            Ok(digest) => digest,
            Err(result) => return result,
        };
    }
    match ledger_load(store) {
        StatsLoad::Unsupported => return ImportResult::Unsupported,
        StatsLoad::Unavailable => return ImportResult::Unavailable,
        _ => {}
    }
    // As in CrossInk, cancellation ends at admission to the durable writes.
    let Some(effects) = StatsStore::<B>::begin_effects(Some(cancelled)) else {
        return ImportResult::Cancelled;
    };
    match clear_streak_cache(&effects, store) {
        ImportResult::Done => freeze(&effects, store, NAMESPACE, MAGIC, |b| decode_record(b).is_some(), encode_record(record)),
        other => other,
    }
}

// Keep the ledger slot buffers off the stack while scanning or committing.
#[inline(never)]
fn ledger_load<B: StatsBackend>(store: &mut B) -> StatsLoad {
    load::<LEDGER_BYTES>(store, LEDGER_NAMESPACE, LEDGER_MAGIC, valid_ledger, |_| {})
}

/// Each recorded day, newest first.
fn recorded(history: &CrossInkHistory) -> impl Iterator<Item = u32> + '_ {
    (0..CROSS_INK_HISTORY_DAYS as u32)
        .map_while(|back| history.newest_day.checked_sub(back))
        .filter(|&day| history.read(day))
}

/// True when `new` keeps all of `saved`: its time, its sessions, its newest
/// day and every recorded day still inside `new`'s window. A newest day that
/// moves back drops time saved on a later day, even when the totals match.
fn covers(new: &CrossInkHistory, saved: &CrossInkHistory) -> bool {
    let window = CROSS_INK_HISTORY_DAYS as u32;
    new.seconds >= saved.seconds
        && new.sessions >= saved.sessions
        && new.newest_day >= saved.newest_day
        && recorded(saved).all(|day| new.read(day) || day.saturating_add(window) <= new.newest_day)
}

/// One counted session from a complete line.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Session {
    start: u32,
    seconds: u32,
    offset_minutes: i32,
}

/// Starts already counted, newest last, to drop CrossPoint's repeats.
struct Recent {
    starts: [u32; RECENT_STARTS],
    len: usize,
    next: usize,
}
impl Recent {
    fn seen(&mut self, start: u32) -> bool {
        if self.starts[..self.len].contains(&start) {
            return true;
        }
        self.starts[self.next] = start;
        self.next = (self.next + 1) % RECENT_STARTS;
        self.len = (self.len + 1).min(RECENT_STARTS);
        false
    }
}

struct Tally {
    history: CrossInkHistory,
    skipped: u32,
    recent: Recent,
    clock: Option<Clock>,
    /// Days not yet read, with their seconds so far: a day is read from one
    /// minute, as Newt's own days. Sessions in different zones interleave
    /// their dates, but a date spans 50 hours of UTC, so a log in time order
    /// interleaves at most three; the oldest day leaves first. A log out of
    /// time order may so read fewer days, never more.
    partial: [(u16, u8); PARTIAL_DAYS],
}
impl Tally {
    fn line(&mut self, line: &[u8]) {
        match parse_line(line).filter(|s| self.counts(s)) {
            Some(session) => {
                let h = &mut self.history;
                h.seconds = h.seconds.saturating_add(session.seconds);
                h.sessions = h.sessions.saturating_add(u32::from(session.seconds >= SESSION_SECONDS));
                let local = i64::from(session.start) + i64::from(session.offset_minutes) * 60;
                let day = local.div_euclid(86_400) - UNIX_DAYS_TO_2000;
                // Only days Stats shows. CrossPoint dates a session in its own
                // zone, so its day can be after Newt's today: it can count
                // on a later append once Newt reaches that day. The newest day, read or not,
                // says when imported time ends.
                let last = self.clock.map_or(STATS_LAST_DAY.into(), |c| c.today.min(STATS_LAST_DAY.into()));
                let shown = day.min(i64::from(last));
                if shown >= i64::from(STATS_FIRST_DAY) {
                    let shown = shown as u16;
                    if i64::from(shown) == day && self.reads(shown, session.seconds) {
                        self.history.mark(shown.into());
                    } else {
                        self.history.advance(shown.into());
                    }
                }
            }
            None => self.skipped += 1,
        }
    }
    /// Adds `seconds` to `day`; true once the day has a minute.
    fn reads(&mut self, day: u16, seconds: u32) -> bool {
        let minute = u32::from(STREAK_SECONDS);
        if seconds >= minute || self.history.read(day.into()) {
            return true;
        }
        let slot = match self.partial.iter().position(|&(d, _)| d == day) {
            Some(slot) => slot,
            None => {
                // An unused slot is day 0, so it goes before any day.
                let oldest = (0..PARTIAL_DAYS).min_by_key(|&i| self.partial[i].0).unwrap_or(0);
                self.partial[oldest] = (day, 0);
                oldest
            }
        };
        let total = u32::from(self.partial[slot].1) + seconds;
        if total >= minute {
            self.partial[slot] = (0, 0);
            return true;
        }
        self.partial[slot].1 = total as u8;
        false
    }
    fn counts(&mut self, s: &Session) -> bool {
        (MIN_START..END_START).contains(&s.start)
            && (MIN_SECONDS..=MAX_SECONDS).contains(&s.seconds)
            // A future session was timed by a wrong clock. One may end a
            // little ahead of Newt's clock, but it starts before it, so its
            // day is never after Newt's today.
            && self.clock.is_none_or(|clock| {
                s.start <= clock.unix
                    && u64::from(s.start) + u64::from(s.seconds) <= u64::from(clock.unix) + u64::from(FUTURE_SECONDS)
            })
            && !self.recent.seen(s.start)
    }
}

/// Hash the saved prefix from the very bytes being counted. On a first
/// import with a complete last line, one pass also gives the final digest.
#[inline(never)]
fn scan_log<F: Files, H: HashFactory>(
    files: &mut F,
    hash: &mut H,
    file: &mut F::File,
    size: u64,
    clock: Option<Clock>,
    saved: &Prefix,
    cancelled: &mut dyn FnMut() -> bool,
) -> Result<Scan, ImportResult> {
    let mut tally = Tally {
        history: CrossInkHistory { origin: ImportOrigin::CrossPoint, ..CrossInkHistory::default() },
        skipped: 0,
        recent: Recent { starts: [0; RECENT_STARTS], len: 0, next: 0 },
        clock,
        partial: [(0, 0); PARTIAL_DAYS],
    };
    let limit = if saved.len == 0 { size } else { u64::from(saved.len) };
    let mut digest = [0; 32];
    let len = hash.with_hasher(|hasher| {
        if !hasher.begin() { return Err(ImportResult::Unavailable); }
        let (len, read) = count_lines(files, file, &mut tally, hasher, limit, cancelled)?;
        if read != size || !hasher.finish(&mut digest) { return Err(ImportResult::Unavailable); }
        Ok(len)
    })?;
    if saved.len != 0 && saved.digest != digest {
        return Err(ImportResult::Nothing);
    }
    Ok(Scan {
        record: Record { prefix: Prefix { len, digest }, history: tally.history },
        skipped: tally.skipped,
        size,
    })
}

/// Splits the log into lines in one 512-byte buffer and returns the length
/// of its complete lines and of all it read. A line with no LF in 512 bytes
/// is overlong.
#[inline(never)]
fn count_lines<F: Files>(files: &mut F, file: &mut F::File, tally: &mut Tally,
    hasher: &mut impl BookHasher, limit: u64, cancelled: &mut dyn FnMut() -> bool,
) -> Result<(u32, u64), ImportResult> {
    let mut buf = [0u8; LINE_BYTES];
    let (mut have, mut base, mut prefix, mut read) = (0usize, 0u64, 0u64, 0u64);
    let mut overlong = false;
    let mut interrupted = 0;
    loop {
        if cancelled() { return Err(ImportResult::Cancelled); }
        let n = match read_chunk(files, file, &mut buf[have..], &mut interrupted) {
            Err(IoError::Interrupted) => continue,
            Err(_) => return Err(ImportResult::Unavailable),
            Ok(0) => break,
            Ok(n) => n,
        };
        read += n as u64;
        if n > LINE_BYTES - have || read > LOG_MAX_BYTES {
            return Err(ImportResult::Unavailable);
        }
        let end = have + n;
        let skip = read.saturating_sub(limit).min(n as u64) as usize;
        if skip < n && !hasher.update(&buf[have..end - skip]) {
            return Err(ImportResult::Unavailable);
        }
        let mut start = 0;
        for i in have..end {
            if buf[i] != b'\n' {
                continue;
            }
            if overlong {
                tally.skipped += 1;
                overlong = false;
            } else {
                tally.line(&buf[start..i]);
            }
            prefix = base + i as u64 + 1;
            start = i + 1;
        }
        if overlong {
            base += end as u64;
            have = 0;
        } else {
            buf.copy_within(start..end, 0);
            base += start as u64;
            have = end - start;
            if have == LINE_BYTES {
                overlong = true;
                base += have as u64;
                have = 0;
            }
        }
    }
    if have > 0 || overlong {
        tally.skipped += 1;
    }
    Ok((prefix as u32, read))
}

/// SHA-256 of the log's first `len` bytes; fails unless the log is still
/// `size` bytes.
#[inline(never)]
fn digest_prefix<F: Files, H: HashFactory>(
    files: &mut F,
    hash: &mut H,
    path: &CStr,
    len: u32,
    size: u64,
    cancelled: &mut dyn FnMut() -> bool,
) -> Result<StatsDigest, ImportResult> {
    let mut file = files.open(path).map_err(|_| ImportResult::Unavailable)?;
    let mut digest = [0; 32];
    let same = files.size(&mut file).is_ok_and(|now| now == size);
    let result = hash.with_hasher(|hasher| {
        if !same || !hasher.begin() { return Err(ImportResult::Unavailable); }
        let mut chunk = [0u8; LINE_BYTES];
        let (mut at, mut interrupted) = (0u64, 0);
        while at < u64::from(len) {
            if cancelled() { return Err(ImportResult::Cancelled); }
            let want = (u64::from(len) - at).min(LINE_BYTES as u64) as usize;
            match read_chunk(files, &mut file, &mut chunk[..want], &mut interrupted) {
                Err(IoError::Interrupted) => continue,
                Ok(n) if n > 0 && n <= want && hasher.update(&chunk[..n]) => at += n as u64,
                _ => return Err(ImportResult::Unavailable),
            }
        }
        hasher.finish(&mut digest).then_some(digest).ok_or(ImportResult::Unavailable)
    });
    let _ = files.close(file);
    result
}

/// Parses one line the way CrossPoint's uploader reads it: a JSON object
/// (nesting up to 4) whose `doc` is 32 hex digits, with integer `start` and
/// `secs`. `tz` defaults to 0 and is clamped to −720..840 minutes. Other
/// keys, including the position hints `from` and `to`, are skipped. JSON is
/// strict: CrossPoint never writes a leading zero, so such a line is skipped.
fn parse_line(line: &[u8]) -> Option<Session> {
    let mut json = Json::new(line);
    let (mut doc, mut start, mut seconds, mut tz) = (None, None, None, None);
    json.object(|json, key| {
        let slot = match key {
            b"doc" => &mut doc,
            b"start" => &mut start,
            b"secs" => &mut seconds,
            b"tz" => &mut tz,
            _ => return json.skip(3),
        };
        // A repeated key is ambiguous; CrossPoint never writes one.
        slot.replace(json.raw(3)?).is_none().then_some(())
    })?;
    json.space().is_empty().then_some(())?;
    // Keys and values match byte for byte, so an escaped one never does.
    let hex = doc?.strip_prefix(b"\"").and_then(|d| d.strip_suffix(b"\""))?;
    (hex.len() == 32 && hex.iter().all(u8::is_ascii_hexdigit)).then_some(())?;
    // A fraction, an exponent or an integer too large for i64 is a float to the uploader.
    let integer = |raw: Option<&[u8]>| core::str::from_utf8(raw?).ok()?.parse::<i64>().ok();
    let offset = integer(tz).and_then(|n| i32::try_from(n).ok()).unwrap_or(0).clamp(-720, 840);
    Some(Session {
        start: u32::try_from(integer(start)?).ok()?,
        seconds: u32::try_from(integer(seconds)?).ok()?,
        offset_minutes: offset,
    })
}

#[cfg(test)]
#[path = "crosspoint_import_tests.rs"]
mod tests;
