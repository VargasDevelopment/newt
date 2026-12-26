// SPDX-License-Identifier: MIT
//! Per-book reading statistics snapshot and bounded lazy view queries.
//! Never writes to storage; matched/checked books stay O(1) with zero
//! `/Newt/Stats` walks, while unopened CrossInk books do a bounded,
//! cancellable read-only `ci*` walk.
#![forbid(unsafe_code)]

use super::{
    ArchiveStatus, CivilDate, DayEvidence, DaysWindow, HistoryDays, HistoryHabits, HistoryVisit,
};
use crate::{
    book_days::{BOOK_BLOCK_DAYS, BOOK_IMPORT_CHECKED, BookDayBlock, BookDays, BookImported, book_block, book_window_end},
    book_days_store::load_book_days,
    book_stats_import::{CrossInkLookup, load_cross_ink_import_marker, sum_book_cross_ink},
    durable::Load,
    external_progress_store::{self, ExternalProgressStore},
    progress::Progress,
    reading_stats::{
        BookFacts, CROSS_INK_FINISHED, DAY_UNSET, FIRST_DAY, LAST_DAY, STREAK_SECONDS, StatsDigest,
        StatsState, finished,
    },
    reading_stats_once::Sha256,
    reading_stats_store::{StatsBackend, StatsLoad, StatsStore},
    stats_clock::StatsClock,
    stats_graph_data::{StatsDayKind, stats_unknown_seconds, stats_weekday},
    stats_service_backend::NamespaceBackend,
};

/// Weekday bars read at most the newest six archived 62-day blocks (~12 months).
pub const BOOK_WEEKDAY_MAX_ARCHIVE_BLOCKS: usize = 6;

/// Outcome of loading one archived 62-day block (`NWTE`) for a book.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BookArchiveLoad {
    Loaded,
    Absent,
    Newer,
    Unavailable,
    Cancelled,
    MountChanged,
}

/// Reason a bounded per-book view query stopped before finishing.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BookQueryStop {
    Newer,
    Unavailable,
    Cancelled,
    MountChanged,
}

impl BookArchiveLoad {
    pub(super) fn stop(self) -> Option<BookQueryStop> {
        match self {
            Self::Loaded | Self::Absent => None,
            Self::Newer => Some(BookQueryStop::Newer),
            Self::Unavailable => Some(BookQueryStop::Unavailable),
            Self::Cancelled => Some(BookQueryStop::Cancelled),
            Self::MountChanged => Some(BookQueryStop::MountChanged),
        }
    }
}

/// Dynamic archive block loader shared by Days, Month/Year, and Time of day without monomorphization.
pub type BookBlockLoader<'a> = dyn FnMut(u16, &mut BookDayBlock) -> BookArchiveLoad + 'a;

/// Single-slot cached reader over a book's current block and lazy `NWTE` archive blocks.
/// When `max_reads != 0`, stops before exceeding `max_reads` distinct archive block reads.
pub(super) struct BookDayReader<'a> {
    days: &'a BookDays,
    load: &'a mut BookBlockLoader<'a>,
    held: BookDayBlock,
    held_loaded: bool,
    reads: u8,
    max_reads: u8,
}

impl<'a> BookDayReader<'a> {
    #[inline(never)]
    pub(super) fn new(days: &'a BookDays, load: &'a mut BookBlockLoader<'a>, max_reads: u8) -> Self {
        Self { days, load, held: BookDayBlock::default(), held_loaded: false, reads: 0, max_reads }
    }

    #[inline(never)]
    pub(super) fn seconds(&mut self, day: u16) -> Result<Option<u16>, BookQueryStop> {
        let block = book_block(day);
        let slot = usize::from(day) % BOOK_BLOCK_DAYS;
        if block == self.days.current.block {
            return Ok(Some(self.days.current.seconds[slot]));
        }
        if !self.held_loaded || self.held.block != block {
            if self.max_reads != 0 && self.reads >= self.max_reads {
                return Ok(None);
            }
            self.reads = self.reads.saturating_add(1);
            self.held.block = block;
            self.held.seconds.fill(0);
            let res = (self.load)(block, &mut self.held);
            if let Some(stop) = res.stop() {
                return Err(stop);
            }
            self.held_loaded = true;
        }
        Ok(Some(self.held.seconds[slot]))
    }
}

/// Cached per-book head, facts and totals held for one Book stats visit.
/// All time and Back need zero card reads once this snapshot is loaded.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BookStatsSnapshot {
    pub digest: StatsDigest,
    pub facts: BookFacts,
    pub days: BookDays,
    pub total_seconds: u32,
    pub total_pages: u32,
    pub total_sessions: u32,
    /// True when a frozen CrossInk source marked this book completed and Newt
    /// has not recorded an explicit finish/not-finished state for it.
    pub cross_ink_completed: bool,
}

impl Default for BookStatsSnapshot {
    #[inline(never)]
    fn default() -> Self {
        Self {
            digest: [0; 32],
            facts: BookFacts::default(),
            days: BookDays::default(),
            total_seconds: 0,
            total_pages: 0,
            total_sessions: 0,
            cross_ink_completed: false,
        }
    }
}

/// Result of loading one book's cached snapshot on Book stats entry.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BookStatsLoad {
    Ready,
    Empty,
    Newer,
    Unavailable,
    Cancelled,
}

/// Per-book Time of day payload combining lifetime time-of-save ring and recent weekday bars.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct BookTimeOfDay {
    pub habits: HistoryHabits,
    pub unknown_seconds: u32,
    pub has_cross_ink: bool,
    pub truncated_to_year: bool,
    /// True when the 6-archive-block cap stopped before covering the full 365-day window
    /// (e.g. head rolled back >1 year so the newest 365 days span 7 archive blocks).
    pub budget_truncated: bool,
}

impl BookStatsSnapshot {
    /// True when any CrossInk reading data (time, pages, sessions, periods, or completion) was imported.
    #[inline(never)]
    pub fn has_cross_ink(&self) -> bool {
        let p = self.days.imported.periods;
        self.cross_ink_completed
            || (self.days.imported.seconds | self.days.imported.pages | self.days.imported.sessions
                | p[0] | p[1] | p[2] | p[3]) != 0
    }

    /// True when no reading time, pages, sessions, finish, or daily records exist for this book.
    pub fn is_empty(&self) -> bool {
        (self.total_seconds | self.total_pages | self.total_sessions) == 0
            && !finished(&self.facts)
            && (self.facts.first_day | self.facts.last_day | self.days.since_day) == DAY_UNSET
            && !self.has_cross_ink()
    }

    /// Start date witnessed directly by the daily record itself, without earlier unrecorded reading.
    /// Days before this date stay blank; otherwise days before `since_day` show `No data`.
    #[inline(never)]
    pub fn known_start(&self) -> Option<CivilDate> {
        if self.has_cross_ink() { return None; }
        CivilDate::from_day(self.facts.first_day).filter(|d| d.day() == self.days.since_day)
    }

    pub fn oldest_day(&self) -> Option<CivilDate> {
        let pick = |d| if (FIRST_DAY..=LAST_DAY).contains(&d) { d } else { u16::MAX };
        CivilDate::from_day(pick(self.facts.first_day).min(pick(self.days.since_day)))
    }

    #[inline(never)]
    pub fn newest_day(&self) -> Option<CivilDate> {
        let mut best = CivilDate::from_day(self.facts.last_day).map_or(0, CivilDate::day);
        if self.days.since_day != DAY_UNSET && self.days.current.block != 0
            && let Some(i) = self.days.current.seconds.iter().rposition(|&s| s != 0)
        {
            let d = self.days.current.block.saturating_mul(BOOK_BLOCK_DAYS as u16).saturating_add(i as u16);
            if d <= LAST_DAY && d > best { best = d; }
        }
        CivilDate::from_day(best)
    }

    /// Bind a `HistoryVisit` to this book's date bounds and clock snapshot.
    /// Opens on `HistoryView::AllTime` (the default) with Days and Calendar cursors ready.
    /// When the clock is trusted and newer than `facts.last_day` (e.g. after a clock rollback
    /// that overwrote `facts.last_day` while newer archived blocks remain on SD), Calendar and
    /// Days remain bounded through `today` so archived reading is still reachable.
    #[inline(never)]
    pub fn bind_visit(&self, visit: &mut HistoryVisit, clock: StatsClock, count: u8) {
        let oldest = self.oldest_day();
        let newest = self.newest_day();
        let today = CivilDate::from_clock(clock);
        let cal_end = match (oldest, newest, today) {
            (None, None, _) => None,
            (_, Some(n), Some(t)) => Some(n.max(t)),
            (_, Some(n), None) => Some(n),
            (Some(_), None, t) => t,
        };
        let end_day = book_window_end(
            clock.day, newest.map_or(DAY_UNSET, CivilDate::day), self.days.since_day, u32::from(count), 0,
        );
        visit.bind_book(oldest, cal_end, CivilDate::from_day(end_day), today, count);
    }
}

fn stats_err(load: StatsLoad) -> Option<BookStatsLoad> {
    match load {
        StatsLoad::Loaded | StatsLoad::Absent => None,
        StatsLoad::Unsupported => Some(BookStatsLoad::Newer),
        _ => Some(BookStatsLoad::Unavailable),
    }
}

/// Read-only O(1) entry load for one book: ledger, facts (only when not leased),
/// progress (`nb*`) and book days head (`sd*`). Writes directly into `out`.
/// When `nb*` returns `Load::Empty`, `progress_absent` distinguishes a genuinely
/// absent file from a damaged `nb*` envelope (which returns `Unavailable`).
#[inline(never)]
pub fn load_book_stats_snapshot_into<B: StatsBackend>(
    store: &mut B,
    digest: &StatsDigest,
    progress_absent: fn(&mut B, &str) -> bool,
    out: &mut BookStatsSnapshot,
) -> BookStatsLoad {
    *out = BookStatsSnapshot::default();
    out.digest = *digest;
    let mut stats = StatsStore::new(store);
    let mut state = StatsState::default();
    let ledger = stats.load_ledger(&mut state);
    if let Some(err) = stats_err(ledger) { return err; }
    let leased = ledger == StatsLoad::Loaded && state.seeded().is_some_and(|l| {
        let hit = l.leases(digest);
        if hit { out.facts = *l.lease_facts(); }
        hit
    });
    if !leased && let Some(err) = stats_err(stats.load_book(digest, &mut out.facts)) {
        return err;
    }
    let mut progress = Progress::default();
    let (prog_load, prog_status, prog_newer) = {
        let mut ps = ExternalProgressStore::new(stats.store(), Some(digest));
        (ps.load(&mut progress), ps.status(), ps.saw_newer_schema())
    };
    if prog_newer && (prog_load == Load::Loaded(()) || prog_status == external_progress_store::Status::InvalidRecord) {
        return BookStatsLoad::Newer;
    }
    if prog_load != Load::Loaded(()) {
        if prog_load == Load::Empty {
            let mut name = *crate::reading_stats_store::stats_book_namespace(digest).c_bytes();
            name[0] = b'n';
            let ns = crate::reading_stats_store::namespace_from_book_bytes(name);
            if !progress_absent(stats.store(), ns.as_str()) {
                return BookStatsLoad::Unavailable;
            }
        } else {
            return BookStatsLoad::Unavailable;
        }
    }
    if let Some(err) = stats_err(load_book_days(&mut stats, digest, &mut out.days)) {
        return err;
    }
    if prog_load == Load::Empty
        && (out.days.watermark != 0
            || (out.days.period_seconds[0] | out.days.period_seconds[1]
                | out.days.period_seconds[2] | out.days.period_seconds[3]) != 0
            || out.days.current.seconds.iter().fold(0, |a, &b| a | b) != 0)
    {
        return BookStatsLoad::Unavailable;
    }
    let newt_seconds = (progress.active_milliseconds / 1000).min(u64::from(u32::MAX)) as u32;
    out.total_seconds = newt_seconds.saturating_add(out.days.imported.seconds);
    out.total_pages = progress.forward_pages.saturating_add(out.days.imported.pages);
    out.total_sessions = progress.qualified_sessions.saturating_add(out.days.imported.sessions);
    if out.is_empty() { BookStatsLoad::Empty } else { BookStatsLoad::Ready }
}

/// Read-only complete Book stats entry load: O(1) snapshot load plus optional
/// bounded cancellable read-only CrossInk `ci*` fold when `BOOK_IMPORT_CHECKED`
/// is unset and `newt_import` is present on storage. Never writes to storage.
/// Stays strictly O(1) (0 `/Stats` walks) whenever `newt_import` is absent or
/// `BOOK_IMPORT_CHECKED` is already set.
#[inline(never)]
pub fn load_book_stats_with_cross_ink_into<B: NamespaceBackend>(
    store: &mut B,
    digest: &StatsDigest,
    progress_absent: fn(&mut B, &str) -> bool,
    cancelled: &mut dyn FnMut() -> bool,
    sha256: Sha256<'_>,
    out: &mut BookStatsSnapshot,
) -> BookStatsLoad {
    let loaded = load_book_stats_snapshot_into(store, digest, progress_absent, out);
    if !matches!(loaded, BookStatsLoad::Ready | BookStatsLoad::Empty) {
        return loaded;
    }
    // Keeping BOOK_IMPORT_CHECKED as the O(1) cutover avoids walking /Stats on
    // every opened book (NWTD v1 flags only define BOOK_IMPORT_CHECKED).
    if out.days.flags & BOOK_IMPORT_CHECKED == 0 && !out.has_cross_ink() {
        if cancelled() {
            return BookStatsLoad::Cancelled;
        }
        let mut import_record = crate::crossink_stats::ImportRecord::default();
        let marker = load_cross_ink_import_marker(store, &mut import_record);
        if let Some(err) = stats_err(marker) {
            return err;
        }
        if marker == StatsLoad::Loaded {
            if cancelled() {
                return BookStatsLoad::Cancelled;
            }
            let mut imported = BookImported::default();
            let mut completed = false;
            match sum_book_cross_ink(
                store,
                &out.digest,
                import_record.sources,
                cancelled,
                sha256,
                &mut imported,
                &mut completed,
            ) {
                CrossInkLookup::Loaded => {
                    out.days.imported = imported;
                    out.total_seconds = out.total_seconds.saturating_add(imported.seconds);
                    out.total_pages = out.total_pages.saturating_add(imported.pages);
                    out.total_sessions = out.total_sessions.saturating_add(imported.sessions);
                    if completed && !finished(&out.facts) && out.facts.flags & CROSS_INK_FINISHED == 0 {
                        out.cross_ink_completed = true;
                    }
                }
                CrossInkLookup::Unsupported => return BookStatsLoad::Newer,
                CrossInkLookup::Cancelled => return BookStatsLoad::Cancelled,
                CrossInkLookup::Corrupt | CrossInkLookup::Unavailable => {
                    return BookStatsLoad::Unavailable;
                }
            }
        }
    }
    if out.is_empty() { BookStatsLoad::Empty } else { BookStatsLoad::Ready }
}

/// Build `HistoryDays` in place for one book's resolved window, reading at most 2 archive blocks.
#[inline(never)]
pub fn query_book_days_into(
    snap: &BookStatsSnapshot,
    clock: StatsClock,
    window: DaysWindow,
    load: &mut BookBlockLoader<'_>,
    out: &mut HistoryDays,
) -> Result<(), BookQueryStop> {
    let today = CivilDate::from_clock(clock).map_or(0, CivilDate::day);
    let newest = snap.newest_day().map_or(0, CivilDate::day);
    // When the clock is unset, never invent verified zeros past the newest observed day.
    let upper = if today != 0 { today } else { newest };
    let known_start = snap.known_start().map_or(0, CivilDate::day);
    let end = window.end.day();
    let count = window.count;
    let start_day = end.saturating_sub(u16::from(count).saturating_sub(1));
    out.clock_trusted = today != 0;
    out.has_earlier = window.has_earlier;
    out.has_later = window.has_later;
    out.graph.last_day = end;
    out.graph.count = count;
    out.window_includes_today = today >= start_day && today <= end;
    if today != 0 && newest > today {
        out.future_activity_seen = true;
    }

    let mut reader = BookDayReader::new(&snap.days, load, 0);
    let n = usize::from(count).min(out.evidence.len());
    for slot in 0..n {
        let day = start_day + slot as u16;
        if upper != 0 && day > upper {
            out.evidence[slot] = DayEvidence::OutsideDomain;
            out.graph.kinds[slot] = StatsDayKind::Blank;
            continue;
        }
        if snap.days.since_day == DAY_UNSET || day < snap.days.since_day {
            if known_start != 0 && day < known_start {
                out.graph.kinds[slot] = StatsDayKind::Blank;
            } else {
                out.evidence[slot] = DayEvidence::AbsentArchive;
                out.missing_days += 1;
            }
            continue;
        }
        let seconds = reader.seconds(day)?.unwrap_or(0);
        out.covered_days += 1;
        out.graph.kinds[slot] = StatsDayKind::Timed;
        let secs32 = u32::from(seconds);
        out.graph.seconds[slot] = secs32;
        if seconds == 0 {
            out.evidence[slot] = DayEvidence::VerifiedZero;
            continue;
        }
        out.evidence[slot] = DayEvidence::Measured;
        out.total_native_seconds += secs32;
        if seconds >= STREAK_SECONDS { out.qualifying_days += 1; } else { out.all_positive_qualifying = false; }
        if seconds == u16::MAX {
            out.total_capped = true;
            out.longest_capped = true;
        }
        if secs32 > out.longest_seconds {
            out.longest_seconds = secs32;
            out.longest_slot = slot as u8;
            out.longest_tied = false;
        } else if secs32 == out.longest_seconds {
            out.longest_tied = true;
        }
    }
    out.native_covered_days = out.covered_days;
    Ok(())
}

/// Build per-book Time of day in place: lifetime 4-part ring plus weekday bars capped
/// at the newest 365 days and at most `BOOK_WEEKDAY_MAX_ARCHIVE_BLOCKS` (6) archive blocks.
#[inline(never)]
pub fn query_book_time_of_day_into(
    snap: &BookStatsSnapshot,
    clock: StatsClock,
    load: &mut BookBlockLoader<'_>,
    out: &mut BookTimeOfDay,
) -> Result<(), BookQueryStop> {
    let today = CivilDate::from_clock(clock).map_or(0, CivilDate::day);
    out.habits.status = ArchiveStatus::Loaded;
    out.habits.clock_trusted = today != 0;
    out.has_cross_ink = snap.has_cross_ink();
    for i in 0..4 {
        out.habits.buckets[i] = snap.days.period_seconds[i].saturating_add(snap.days.imported.periods[i]);
    }
    out.unknown_seconds = stats_unknown_seconds(&out.habits.buckets, u64::from(snap.total_seconds));

    let since = snap.days.since_day;
    let cur_block = snap.days.current.block;
    if since != DAY_UNSET && cur_block != 0 {
        let newest = snap.newest_day().map_or(since, CivilDate::day);
        out.habits.future_activity_seen = today != 0 && newest > today;
        // When clock is unset, stop strictly at `newest` (never invent days through block end).
        // When clock is trusted, anchor the 12-month window at `today` so archived reading in the
        // last 12 months stays reachable even after a rollback of more than a year.
        let hi = if today != 0 { today } else { newest }.min(LAST_DAY);
        let year_lo = hi.saturating_sub(364);
        let lo = since.max(year_lo).max(FIRST_DAY);
        out.truncated_to_year = lo > since;
        let mut reader = BookDayReader::new(&snap.days, load, BOOK_WEEKDAY_MAX_ARCHIVE_BLOCKS as u8);
        let h = &mut out.habits;
        if lo <= hi {
            let mut day = hi;
            loop {
                let Some(sec) = reader.seconds(day)? else {
                    out.truncated_to_year = true;
                    out.budget_truncated = true;
                    break;
                };
                let w = stats_weekday(day);
                // At most 365 days (~53 days/weekday) * 65,535 s < 3.5M s << u32::MAX.
                h.weekday_seconds[w] += u32::from(sec);
                h.weekday_days[w] += 1;
                h.covered_days = h.covered_days.saturating_add(1);
                if sec == u16::MAX { h.capped_weekdays |= 1 << w; }
                if day == lo { break; }
                day -= 1;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::reading_history::{CalendarDay, CalendarScope, HistoryCalendar};

    fn make_snap(since: CivilDate, last: CivilDate, first_day: u16, imported_sec: u32) -> BookStatsSnapshot {
        let cur_block = book_block(last.day());
        let mut days = BookDays {
            since_day: since.day(),
            period_seconds: [1200, 1800, 3600, 600],
            current: BookDayBlock { block: cur_block, seconds: [0; BOOK_BLOCK_DAYS] },
            ..BookDays::default()
        };
        days.imported.seconds = imported_sec;
        days.current.seconds[usize::from(last.day()) % BOOK_BLOCK_DAYS] = 1800;
        BookStatsSnapshot {
            digest: [7; 32],
            facts: BookFacts {
                first_day,
                last_day: last.day(),
                ..BookFacts::default()
            },
            days,
            total_seconds: 7200 + imported_sec,
            total_pages: 90,
            total_sessions: 4,
            cross_ink_completed: false,
        }
    }

    #[test]
    fn calendar_honest_blanks_vs_pre_start_and_crossink() {
        let start = CivilDate::from_ymd(2026, 9, 9).unwrap();
        let today = CivilDate::from_ymd(2026, 9, 20).unwrap();
        let snap = make_snap(start, today, start.day(), 0);
        assert_eq!(snap.known_start(), Some(start));
        let mut absent = |_: u16, _: &mut BookDayBlock| BookArchiveLoad::Absent;
        let mut cal = HistoryCalendar::empty_book(today, false, Some(today));
        HistoryCalendar::book_into(&snap, &mut absent, &mut cal).unwrap();
        assert_eq!(cal.scope, CalendarScope::Book { start: Some(start) });
        let sep: [CalendarDay; 31] = core::array::from_fn(|i| cal.rows[8].days().nth(i).unwrap());
        assert_eq!(sep[0], CalendarDay::Blank);
        assert_eq!(sep[7], CalendarDay::Blank);
        assert_eq!(sep[8], CalendarDay::VerifiedZero);
        assert_eq!(sep[19], CalendarDay::Medium);

        let pre = make_snap(start, today, crate::reading_stats::DAY_UNKNOWN, 0);
        assert_eq!(pre.known_start(), None);
        let mut cal_pre = HistoryCalendar::empty_book(today, false, Some(today));
        HistoryCalendar::book_into(&pre, &mut absent, &mut cal_pre).unwrap();
        assert_eq!(cal_pre.scope, CalendarScope::Book { start: None });
        assert_eq!(cal_pre.rows[8].days().next().unwrap(), CalendarDay::PreStart);

        // Pre-daily book with no sd* leaves loaded_months == 0 so summary suppresses "0 min · 0 days read".
        let mut no_sd = pre;
        no_sd.days = BookDays::default();
        let mut cal_nosd = HistoryCalendar::empty_book(today, false, Some(today));
        HistoryCalendar::book_into(&no_sd, &mut absent, &mut cal_nosd).unwrap();
        assert_eq!(cal_nosd.coverage.loaded_months, 0);
        assert!(cal_nosd.partial);
    }

    #[test]
    fn time_of_day_caps_at_six_archive_blocks_and_aborts_on_cancel() {
        let since = CivilDate::from_ymd(2026, 1, 1).unwrap();
        let today = since.checked_add_days((8 * BOOK_BLOCK_DAYS + 5) as i32).unwrap();
        let snap = make_snap(since, today, since.day(), 0);
        let clock = crate::stats_clock::stats_clock_for_day(today.day(), 14);
        let mut loaded = 0usize;
        let mut tod = BookTimeOfDay::default();
        query_book_time_of_day_into(&snap, clock, &mut |block, out| {
            loaded += 1;
            out.block = block;
            out.seconds[0] = 600;
            BookArchiveLoad::Loaded
        }, &mut tod).unwrap();
        assert_eq!(loaded, BOOK_WEEKDAY_MAX_ARCHIVE_BLOCKS);
        assert!(tod.truncated_to_year);

        let mut seen = 0usize;
        let stopped = query_book_time_of_day_into(&snap, clock, &mut |_, _| {
            seen += 1;
            if seen == 2 { BookArchiveLoad::Cancelled } else { BookArchiveLoad::Loaded }
        }, &mut tod);
        assert_eq!(stopped, Err(BookQueryStop::Cancelled));
        assert_eq!(seen, 2);
    }

    #[test]
    fn cross_device_core_parity_on_identical_snapshot() {
        let start = CivilDate::from_ymd(2026, 9, 9).unwrap();
        let today = CivilDate::from_ymd(2026, 11, 3).unwrap();
        let snap = make_snap(start, today, start.day(), 3600);
        let clock = crate::stats_clock::stats_clock_for_day(today.day(), 14);
        let mut x3_visit = HistoryVisit::default();
        let mut a4_visit = HistoryVisit::default();
        snap.bind_visit(&mut x3_visit, clock, super::super::X3_SYSTEM_DAYS);
        snap.bind_visit(&mut a4_visit, clock, super::super::A4_SYSTEM_DAYS);
        assert_eq!(x3_visit.view, super::super::HistoryView::AllTime);
        assert_eq!(a4_visit.view, super::super::HistoryView::AllTime);
        assert_eq!(x3_visit.calendar_date(), a4_visit.calendar_date());
        assert_eq!(x3_visit.oldest(), a4_visit.oldest());

        // Overlapping 28 days match byte-for-byte between X3 (35-day) and A4 (28-day) windows.
        let mut absent = |_: u16, _: &mut BookDayBlock| BookArchiveLoad::Absent;
        let x3_win = x3_visit.anchor.resolve(x3_visit.oldest(), super::super::X3_SYSTEM_DAYS).unwrap();
        let a4_win = a4_visit.anchor.resolve(a4_visit.oldest(), super::super::A4_SYSTEM_DAYS).unwrap();
        let (mut x3_days, mut a4_days) = (HistoryDays::default(), HistoryDays::default());
        query_book_days_into(&snap, clock, x3_win, &mut absent, &mut x3_days).unwrap();
        query_book_days_into(&snap, clock, a4_win, &mut absent, &mut a4_days).unwrap();
        assert_eq!(x3_days.graph.last_day, a4_days.graph.last_day);
        assert_eq!(&x3_days.graph.seconds[7..35], &a4_days.graph.seconds[0..28]);
        assert_eq!(&x3_days.graph.kinds[7..35], &a4_days.graph.kinds[0..28]);

        // Calendar and Time of day are completely identical across X3 and A4.
        let mut x3_cal = HistoryCalendar::empty_book(today, true, Some(today));
        let mut a4_cal = HistoryCalendar::empty_book(today, true, Some(today));
        HistoryCalendar::book_into(&snap, &mut absent, &mut x3_cal).unwrap();
        HistoryCalendar::book_into(&snap, &mut absent, &mut a4_cal).unwrap();
        assert_eq!(x3_cal, a4_cal);

        let (mut x3_tod, mut a4_tod) = (BookTimeOfDay::default(), BookTimeOfDay::default());
        query_book_time_of_day_into(&snap, clock, &mut absent, &mut x3_tod).unwrap();
        query_book_time_of_day_into(&snap, clock, &mut absent, &mut a4_tod).unwrap();
        assert_eq!(x3_tod, a4_tod);
        assert!(x3_tod.has_cross_ink);
    }

    #[test]
    fn snapshot_loader_handles_leased_nonleased_empty_newer_and_corrupt() {
        extern crate alloc;
        use alloc::collections::BTreeMap;
        use alloc::string::String;
        use alloc::vec::Vec;
        use crate::book_days::encode_book_days;
        use crate::book_days_store::book_days_namespace;
        use crate::durable::{Backend, BlobRead, DurableWrite, StorageOpen};
        use crate::reading_stats::{BookFacts, StatsCounters, StatsLease, StatsSeed, encode_book_facts, encode_ledger, seed_ledger};
        use crate::reading_stats_store::{LEDGER_NAMESPACE, stats_book_namespace};

        struct MemStore {
            blobs: BTreeMap<(String, String), Vec<u8>>,
            ns: Option<String>,
            opens: Vec<String>,
        }
        impl MemStore {
            fn new() -> Self { Self { blobs: BTreeMap::new(), ns: None, opens: Vec::new() } }
            fn put(&mut self, ns: &str, key: &str, data: &[u8]) {
                self.blobs.insert((ns.into(), key.into()), data.to_vec());
            }
        }
        impl Backend for MemStore {
            fn begin(&mut self, namespace: &str, _readonly: bool) -> StorageOpen {
                self.opens.push(namespace.into());
                if self.blobs.keys().any(|(n, _)| n == namespace) {
                    self.ns = Some(namespace.into());
                    StorageOpen::Opened
                } else {
                    StorageOpen::Missing
                }
            }
            fn end(&mut self) { self.ns = None; }
            fn read_blob(&mut self, key: &str, output: &mut [u8]) -> BlobRead {
                let Some(ns) = &self.ns else { return BlobRead::Failed };
                match self.blobs.get(&(ns.clone(), key.into())) {
                    Some(v) if v.len() <= output.len() => {
                        output[..v.len()].copy_from_slice(v);
                        BlobRead::Present(v.len())
                    }
                    Some(v) => BlobRead::Present(v.len()),
                    None => BlobRead::Missing,
                }
            }
            fn put_bytes(&mut self, _: DurableWrite, _: &str, _: &[u8]) -> usize { panic!("read-only") }
            fn readback_durable(&self) -> bool { true }
        }
        impl StatsBackend for MemStore {
            fn set_aside(&mut self, _: &str) -> bool { panic!("read-only") }
            fn repair_in_place(&mut self, _: &str, _: &[u8]) -> bool { panic!("read-only") }
            fn reading_state_unavailable(&self) -> bool { false }
        }

        let digest = [0x42u8; 32];
        let mut snap = BookStatsSnapshot::default();
        fn always_absent(_: &mut MemStore, _: &str) -> bool { true }
        fn damaged_nb_absent(_: &mut MemStore, _: &str) -> bool { false }
        let mut empty_store = MemStore::new();
        // Verify derived nb* namespace matches ExternalProgressStore::storage_namespace byte-for-byte.
        let mut nb_bytes = *stats_book_namespace(&digest).c_bytes();
        nb_bytes[0] = b'n';
        let derived_nb = crate::reading_stats_store::namespace_from_book_bytes(nb_bytes);
        assert_eq!(derived_nb.as_str(), ExternalProgressStore::new(&mut empty_store, Some(&digest)).storage_namespace());

        // Absent records -> Empty (hint matched, no records yet).
        assert_eq!(load_book_stats_snapshot_into(&mut empty_store, &digest, always_absent, &mut snap), BookStatsLoad::Empty);

        // Leased facts come from ledger without opening sb*.
        let mut leased_store = MemStore::new();
        let d_first = CivilDate::from_ymd(2026, 9, 9).unwrap().day();
        let d_last = CivilDate::from_ymd(2026, 9, 19).unwrap().day();
        let lease = StatsLease {
            digest,
            counters: StatsCounters { milliseconds: 180_000, pages: 12, sessions: 2 },
            facts: BookFacts { first_day: d_first, last_day: d_last, ..BookFacts::default() },
        };
        let ledger = seed_ledger(&StatsSeed { open: true, lease, ..StatsSeed::default() });
        let led_bytes = encode_ledger(&ledger, 1);
        leased_store.put(LEDGER_NAMESPACE, "slot0", &led_bytes);
        let mut days = BookDays { since_day: d_first, ..BookDays::default() };
        days.current.block = book_block(d_last);
        days.imported.seconds = 600;
        let days_bytes = encode_book_days(&digest, &days, 1);
        leased_store.put(book_days_namespace(&digest).as_str(), "slot0", &days_bytes);
        assert_eq!(load_book_stats_snapshot_into(&mut leased_store, &digest, always_absent, &mut snap), BookStatsLoad::Ready);
        assert_eq!(snap.facts.first_day, d_first);
        assert_eq!(snap.facts.last_day, d_last);
        assert_eq!(snap.total_seconds, 600);
        assert!(!leased_store.opens.iter().any(|n| n == stats_book_namespace(&digest).as_str()),
            "leased book must not open sb*");

        // Missing nb* when sd* holds native Newt reading time contradicts zero native totals -> Unavailable!
        let mut missing_nb = MemStore::new();
        let mut native_days = BookDays { since_day: d_first, watermark: 180_000, ..BookDays::default() };
        native_days.period_seconds[2] = 180;
        native_days.current.block = book_block(d_last);
        native_days.current.seconds[usize::from(d_last) % BOOK_BLOCK_DAYS] = 180;
        let native_days_bytes = encode_book_days(&digest, &native_days, 1);
        missing_nb.put(book_days_namespace(&digest).as_str(), "slot0", &native_days_bytes);
        assert_eq!(load_book_stats_snapshot_into(&mut missing_nb, &digest, always_absent, &mut snap), BookStatsLoad::Unavailable);

        // Damaged nb* envelope (Load::Empty with file still present -> progress_absent=false) -> Unavailable!
        assert_eq!(
            load_book_stats_snapshot_into(&mut leased_store, &digest, damaged_nb_absent, &mut snap),
            BookStatsLoad::Unavailable
        );

        // Newer version in book days -> Newer.
        let mut newer_store = MemStore::new();
        let mut newer_days = days_bytes;
        newer_days[4..8].copy_from_slice(&99u32.to_le_bytes());
        let sum = crate::wire::fnv1a(&newer_days[..newer_days.len() - 4]);
        let end = newer_days.len();
        newer_days[end - 4..end].copy_from_slice(&sum.to_le_bytes());
        newer_store.put(book_days_namespace(&digest).as_str(), "slot0", &newer_days);
        assert_eq!(load_book_stats_snapshot_into(&mut newer_store, &digest, always_absent, &mut snap), BookStatsLoad::Newer);

        // Corrupt sb* record -> Unavailable (never silently empty).
        let mut corrupt_store = MemStore::new();
        let mut bad_facts = encode_book_facts(&digest, &lease.facts, 1);
        bad_facts[20] ^= 0xff;
        corrupt_store.put(stats_book_namespace(&digest).as_str(), "slot0", &bad_facts);
        assert_eq!(load_book_stats_snapshot_into(&mut corrupt_store, &digest, always_absent, &mut snap), BookStatsLoad::Unavailable);

        // Newer NWTR v2 progress record (all-v2, mixed v1+v2, and oversized) -> Newer; corrupt v1 -> Unavailable.
        let mut newer_nb = MemStore::new();
        let nb_ns: String = ExternalProgressStore::new(&mut newer_nb, Some(&digest)).storage_namespace().into();
        newer_nb.put(nb_ns.as_str(), "digest", &digest);
        let v1_prog = Progress {
            sequence: 1,
            book: u64::from_le_bytes(digest[..8].try_into().unwrap()),
            active_milliseconds: 120_000,
            ..Progress::default()
        }.encode().unwrap();
        let mut v2_prog = v1_prog;
        v2_prog[4..8].copy_from_slice(&2u32.to_le_bytes());
        let sum = crate::wire::crc32(&v2_prog[..48]);
        v2_prog[48..52].copy_from_slice(&sum.to_le_bytes());
        newer_nb.put(nb_ns.as_str(), "slot0", &v2_prog);
        assert_eq!(load_book_stats_snapshot_into(&mut newer_nb, &digest, always_absent, &mut snap), BookStatsLoad::Newer);

        // Mixed v1 (slot0) + v2 (slot1) must report Newer instead of showing stale v1 totals!
        let mut mixed_nb = MemStore::new();
        mixed_nb.put(nb_ns.as_str(), "digest", &digest);
        mixed_nb.put(nb_ns.as_str(), "slot0", &v1_prog);
        mixed_nb.put(nb_ns.as_str(), "slot1", &v2_prog);
        assert_eq!(load_book_stats_snapshot_into(&mut mixed_nb, &digest, always_absent, &mut snap), BookStatsLoad::Newer);

        let mut larger_nb = MemStore::new();
        larger_nb.put(nb_ns.as_str(), "digest", &digest);
        larger_nb.put(nb_ns.as_str(), "slot0", &[0x55u8; crate::progress::BYTES + 12]);
        assert_eq!(load_book_stats_snapshot_into(&mut larger_nb, &digest, always_absent, &mut snap), BookStatsLoad::Newer);

        let mut corrupt_nb = MemStore::new();
        corrupt_nb.put(nb_ns.as_str(), "digest", &digest);
        let mut bad_v1 = Progress {
            sequence: 1,
            book: u64::from_le_bytes(digest[..8].try_into().unwrap()),
            ..Progress::default()
        }.encode().unwrap();
        bad_v1[20] ^= 0xff;
        corrupt_nb.put(nb_ns.as_str(), "slot0", &bad_v1);
        assert_eq!(load_book_stats_snapshot_into(&mut corrupt_nb, &digest, always_absent, &mut snap), BookStatsLoad::Unavailable);
    }

    #[test]
    fn round1_adversarial_regressions_days_unset_clock_rollback_and_crossink() {
        // 1. Days distinguishes known pre-start blanks (PreStart, missing_days=0) from pre-daily missing history.
        let start = CivilDate::from_ymd(2026, 10, 20).unwrap();
        let today = CivilDate::from_ymd(2026, 11, 3).unwrap();
        let clock = crate::stats_clock::stats_clock_for_day(today.day(), 12);
        let mut absent = |_: u16, _: &mut BookDayBlock| BookArchiveLoad::Absent;

        let fresh = make_snap(start, today, start.day(), 0);
        let win = super::super::DaysWindowAnchor::new(Some(today)).resolve(fresh.oldest_day(), 28).unwrap();
        let mut fresh_days = HistoryDays::default();
        query_book_days_into(&fresh, clock, win, &mut absent, &mut fresh_days).unwrap();
        assert_eq!(fresh_days.missing_days, 0);
        assert_eq!(fresh_days.evidence[0], DayEvidence::PreStart);
        assert_eq!(fresh_days.graph.kinds[0], StatsDayKind::Blank);

        let predaily = make_snap(start, today, CivilDate::from_ymd(2026, 9, 1).unwrap().day(), 0);
        let mut predaily_days = HistoryDays::default();
        query_book_days_into(&predaily, clock, win, &mut absent, &mut predaily_days).unwrap();
        assert!(predaily_days.missing_days > 0);
        assert_eq!(predaily_days.evidence[0], DayEvidence::AbsentArchive);
        assert_eq!(predaily_days.graph.kinds[0], StatsDayKind::Unrecorded);

        // 2. Unset clock: stepping Month Nov -> Oct -> Nov -> Days must NEVER invent VerifiedZero for Nov 4..30.
        let unset = StatsClock::default();
        let mut visit = HistoryVisit::default();
        fresh.bind_visit(&mut visit, unset, 28);
        assert!(visit.select_tap(super::super::HistoryTap::View(super::super::HistoryView::Month).index(), 28));
        assert!(visit.select_tap(super::super::HistoryTap::Earlier.index(), 28));
        assert!(visit.select_tap(super::super::HistoryTap::Later.index(), 28));
        assert_eq!(visit.anchor.anchor_end(), Some(today));
        // Even if resolved against month-end (Nov 30), query_book_days_into marks Nov 4..30 OutsideDomain + Blank.
        let nov30 = CivilDate::from_ymd(2026, 11, 30).unwrap();
        let extended = super::super::DaysWindowAnchor::new(Some(nov30)).resolve(fresh.oldest_day(), 28).unwrap();
        let mut unset_days = HistoryDays::default();
        query_book_days_into(&fresh, unset, extended, &mut absent, &mut unset_days).unwrap();
        assert_eq!(unset_days.evidence[27], DayEvidence::OutsideDomain);
        assert_eq!(unset_days.graph.kinds[27], StatsDayKind::Blank);

        // 2b. Unset clock weekday bars stop strictly at `newest` (Nov 3), never inventing Nov 4..Dec 27!
        let mut unset_tod = BookTimeOfDay::default();
        query_book_time_of_day_into(&fresh, unset, &mut absent, &mut unset_tod).unwrap();
        let expected_span = u32::from(today.day() - start.day()) + 1;
        assert_eq!(unset_tod.habits.weekday_days.iter().map(|&d| u32::from(d)).sum::<u32>(), expected_span);

        // 3. Real clock-rollback sequence via `fold_book_days` where `facts.last_day` is overwritten
        //    with Jan 16 after May 10 was already archived: once clock is restored to May 15,
        //    Calendar, Days, and Time of day all still reach May 10 (<= 6 archive reads, <= 365 days).
        use crate::book_days::fold_book_days;
        use crate::reading_stats::{StatsCounters, StatsFold};
        let jan15 = CivilDate::from_ymd(2026, 1, 15).unwrap();
        let jan16 = CivilDate::from_ymd(2026, 1, 16).unwrap();
        let may10 = CivilDate::from_ymd(2026, 5, 10).unwrap();
        let may15 = CivilDate::from_ymd(2026, 5, 15).unwrap();
        let mut days = BookDays::default();
        let mut c0 = StatsCounters::default();
        let f1 = StatsFold { counters: StatsCounters { milliseconds: 600_000, pages: 5, sessions: 1 }, clock: crate::stats_clock::stats_clock_for_day(jan15.day(), 10), ..StatsFold::default() };
        assert!(fold_book_days(&mut days, &c0, &f1, None));
        let jan_archived = days.current;
        c0 = f1.counters;
        let may_target = BookDayBlock { block: book_block(may10.day()), ..BookDayBlock::default() };
        let f2 = StatsFold { counters: StatsCounters { milliseconds: 2_400_000, pages: 20, sessions: 2 }, clock: crate::stats_clock::stats_clock_for_day(may10.day(), 14), ..StatsFold::default() };
        assert!(fold_book_days(&mut days, &c0, &f2, Some(&may_target)));
        let may_archived = days.current;
        c0 = f2.counters;
        // Clock rolls back to Jan 16: head switches back to Jan block AND facts.last_day becomes Jan 16!
        let f3 = StatsFold { counters: StatsCounters { milliseconds: 3_000_000, pages: 25, sessions: 3 }, clock: crate::stats_clock::stats_clock_for_day(jan16.day(), 11), ..StatsFold::default() };
        assert!(fold_book_days(&mut days, &c0, &f3, Some(&jan_archived)));
        let rb_snap = BookStatsSnapshot {
            digest: [9; 32],
            facts: BookFacts { first_day: jan15.day(), last_day: jan16.day(), ..BookFacts::default() },
            days,
            total_seconds: 3000,
            total_pages: 25,
            total_sessions: 3,
            cross_ink_completed: false,
        };
        let restored_clock = crate::stats_clock::stats_clock_for_day(may15.day(), 12);
        let mut rb_visit = HistoryVisit::default();
        rb_snap.bind_visit(&mut rb_visit, restored_clock, 28);
        assert_eq!(rb_visit.calendar_date().map(CivilDate::month_key), Some(may15.month_key()));
        let mut seen_blocks = 0usize;
        let mut tod = BookTimeOfDay::default();
        query_book_time_of_day_into(&rb_snap, restored_clock, &mut |blk, out| {
            seen_blocks += 1;
            if blk == may_archived.block {
                *out = may_archived;
                BookArchiveLoad::Loaded
            } else {
                BookArchiveLoad::Absent
            }
        }, &mut tod).unwrap();
        assert!(seen_blocks <= BOOK_WEEKDAY_MAX_ARCHIVE_BLOCKS);
        assert_eq!(tod.habits.weekday_seconds[stats_weekday(may10.day())], 1800);
        let total_days: u32 = tod.habits.weekday_days.iter().map(|&d| u32::from(d)).sum();
        assert!(total_days <= 365);

        // 3a. >365-day rollback (Jan 2026 -> Oct 2027 -> rolled back to Jan 2026 -> restored Nov 2027):
        //     Oct 2027 archived reading must remain visible in the last 12 months within <= 6 reads.
        let jan25 = CivilDate::from_ymd(2026, 1, 15).unwrap();
        let jan25_2 = CivilDate::from_ymd(2026, 1, 16).unwrap();
        let oct26 = CivilDate::from_ymd(2027, 10, 10).unwrap();
        let nov26 = CivilDate::from_ymd(2027, 11, 15).unwrap();
        let mut rb_long = BookDays::default();
        let mut lc = StatsCounters::default();
        let lf1 = StatsFold { counters: StatsCounters { milliseconds: 600_000, pages: 4, sessions: 1 }, clock: crate::stats_clock::stats_clock_for_day(jan25.day(), 10), ..StatsFold::default() };
        assert!(fold_book_days(&mut rb_long, &lc, &lf1, None));
        let jan25_blk = rb_long.current;
        lc = lf1.counters;
        let oct26_target = BookDayBlock { block: book_block(oct26.day()), ..BookDayBlock::default() };
        let lf2 = StatsFold { counters: StatsCounters { milliseconds: 3_000_000, pages: 20, sessions: 2 }, clock: crate::stats_clock::stats_clock_for_day(oct26.day(), 15), ..StatsFold::default() };
        assert!(fold_book_days(&mut rb_long, &lc, &lf2, Some(&oct26_target)));
        let oct26_blk = rb_long.current;
        lc = lf2.counters;
        let lf3 = StatsFold { counters: StatsCounters { milliseconds: 3_600_000, pages: 24, sessions: 3 }, clock: crate::stats_clock::stats_clock_for_day(jan25_2.day(), 11), ..StatsFold::default() };
        assert!(fold_book_days(&mut rb_long, &lc, &lf3, Some(&jan25_blk)));
        let rb_long_snap = BookStatsSnapshot {
            digest: [10; 32],
            facts: BookFacts { first_day: jan25.day(), last_day: jan25_2.day(), ..BookFacts::default() },
            days: rb_long,
            total_seconds: 3600,
            total_pages: 24,
            total_sessions: 3,
            cross_ink_completed: false,
        };
        let mut rb_long_reads = 0usize;
        let mut rb_long_tod = BookTimeOfDay::default();
        query_book_time_of_day_into(&rb_long_snap, crate::stats_clock::stats_clock_for_day(nov26.day(), 12), &mut |blk, out| {
            rb_long_reads += 1;
            if blk == oct26_blk.block { *out = oct26_blk; BookArchiveLoad::Loaded } else { BookArchiveLoad::Absent }
        }, &mut rb_long_tod).unwrap();
        assert!(rb_long_reads <= BOOK_WEEKDAY_MAX_ARCHIVE_BLOCKS);
        assert!(rb_long_tod.truncated_to_year);
        assert!(rb_long_tod.budget_truncated, "7-block rollback window capped at 6 reads must disclose budget truncation");
        assert_eq!(rb_long_tod.habits.weekday_seconds[stats_weekday(oct26.day())], 2400);

        // 3b. >365-day span caps at exact 365 days ("last 12 months") and <= 6 archive block reads.
        let old_start = CivilDate::from_ymd(2026, 1, 1).unwrap();
        let far_end = CivilDate::from_ymd(2027, 6, 15).unwrap();
        let long_snap = make_snap(old_start, far_end, old_start.day(), 0);
        let mut long_reads = 0usize;
        let mut long_tod = BookTimeOfDay::default();
        query_book_time_of_day_into(&long_snap, crate::stats_clock::stats_clock_for_day(far_end.day(), 12), &mut |blk, out| {
            long_reads += 1;
            out.block = blk;
            BookArchiveLoad::Loaded
        }, &mut long_tod).unwrap();
        assert!(long_tod.truncated_to_year);
        assert!(long_reads <= BOOK_WEEKDAY_MAX_ARCHIVE_BLOCKS);
        assert_eq!(long_tod.habits.weekday_days.iter().map(|&d| u32::from(d)).sum::<u32>(), 365);

        // 4. Zero-second CrossInk import with pages/sessions still counts as has_cross_ink() and clears known_start().
        let mut pages_only = make_snap(start, today, start.day(), 0);
        pages_only.days.imported.pages = 42;
        assert!(pages_only.has_cross_ink());
        assert_eq!(pages_only.known_start(), None);
        let mut ci_tod = BookTimeOfDay::default();
        query_book_time_of_day_into(&pages_only, clock, &mut absent, &mut ci_tod).unwrap();
        assert!(ci_tod.has_cross_ink);
    }
}
