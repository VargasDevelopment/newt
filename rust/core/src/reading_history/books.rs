// SPDX-License-Identifier: MIT
//! One explicit book lookup. The caller supplies the whole workspace and the
//! storage walk. Nothing here survives cancellation except the previous view.
use super::{
    CivilDate, HistoryView, HistoryVisit, InsightScope,
    insights::{BaselinePlan, math::{frac_diff_ge, ratio_band, share_band_u64}},
    stream::{MonthLoad, MonthStream, legacy_proof},
};
use crate::{
    book_days::{BOOK_BLOCK_DAYS, BookDayBlock, BookDays, book_block},
    reading_stats::{BookFacts, BookFinish, CROSS_INK_FINISHED, DAY_UNDATED, DAY_UNSET, FIRST_MONTH,
        StatsDigest, StatsLedger, StatsMonth, book_finish, counts_finished},
    reading_stats_store::StatsLoad,
};
#[cfg(feature = "hub")]
use crate::reading_stats::books::PeerBooks;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Lookup {
    #[default]
    Hidden,
    Offered,
    Counting,
    Interrupted,
    Ready,
    Failed,
    Refused,
}

impl HistoryVisit {
    #[inline(never)]
    pub fn offer_books(&mut self, available: bool) {
        if !available {
            self.lookup = Lookup::Hidden;
        } else if self.lookup == Lookup::Hidden {
            self.lookup = Lookup::Offered;
        }
    }

    pub const fn can_request(&self) -> bool {
        matches!(self.lookup, Lookup::Offered | Lookup::Failed | Lookup::Refused)
    }

    #[inline(never)]
    pub fn books_button(&self) -> bool {
        self.can_request() && (self.mode == super::HistoryMode::Dates
            || !matches!(self.view, HistoryView::Monthly | HistoryView::Annual))
    }

    pub const fn counting(&self) -> bool {
        matches!(self.lookup, Lookup::Counting | Lookup::Interrupted)
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Observation {
    #[default]
    None,
    FinishTime,
    Finishes,
    Shared,
    OneBook,
    TwoDates,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct BookSummary {
    pub count: u16,
    pub latest: [u16; 2],
    pub markers: u32,
    pub observation: Observation,
    pub values: [u32; 2],
    pub counts: [u16; 2],
    pub partial: bool,
}

pub const UNKNOWN: u16 = u16::MAX;
pub type BookRows = [[u16; 31]; 3];

#[derive(Clone, Copy)]
pub enum BookResult {
    Summary(BookSummary),
    Examples(BookRows, bool),
}

#[derive(Default)]
struct Window {
    seconds: u32,
    days: u16,
    finishes: u16,
    involved: u32,
    shared: u16,
}

/// Only validated dates leave the facts decoder for a head or block lookup.
pub struct BookSpan {
    first: CivilDate,
    last: CivilDate,
    finish: Option<CivilDate>,
}

#[derive(Default)]
struct Example {
    last: u16,
    digest: StatsDigest,
    row: [u16; 31],
}

/// At most two consecutive years. Native seconds are u16 and capped dates
/// are ineligible, so subtraction needs no wider storage.
pub struct BookScan<'a> {
    // Little-endian remainder, then positive and qualifying contributors.
    // Byte alignment permits a direct frame loan with no array temporary.
    cells: &'a mut [[u8; 4]],
    examples: [Example; 3],
    summary: BookSummary,
    windows: [Window; 2],
    first: u16,
    split: u16,
    end: u16,
    focal: u16,
    quarter: u16,
    quarter_end: u16,
    today: u16,
    finished: u16,
    kinds: u16,
    leader: u32,
    second: u32,
    total: u32,
    period_days: u16,
    leader_supported: bool,
    eligible: bool,
    pair: bool,
    exact: bool,
    placed: bool,
    cohort: bool,
    view: HistoryView,
}

pub const BOOK_LOAN: usize = 731 * 4;
const _: () = assert!(BOOK_LOAN + size_of::<BookScan<'_>>() <= 4096);

impl<'a> BookScan<'a> {
    pub fn new(bytes: &'a mut [u8; BOOK_LOAN]) -> Self {
        bytes.fill(0);
        Self {
            cells: bytes.as_chunks_mut().0,
            examples: [const { Example { last: 0, digest: [0; 32], row: [0; 31] } }; 3],
            summary: BookSummary::default(), windows: [Window::default(), Window::default()],
            first: 0, split: 0, end: 0, focal: 0, quarter: 0, quarter_end: 0, today: 0,
            finished: 0, kinds: 0, leader: 0, second: 0, total: 0, period_days: 0,
            leader_supported: false, eligible: false, pair: false, exact: true, placed: true,
            cohort: true, view: HistoryView::Monthly,
        }
    }

    #[inline(never)]
    pub fn prepare(&mut self, visit: &HistoryVisit, ledger: &StatsLedger, native: bool,
        load: MonthLoad<'_>,
    ) {
        let today = CivilDate::from_clock(visit.clock);
        self.today = today.map_or(CivilDate::MAX.day(), CivilDate::day);
        self.view = visit.view;
        if self.view == HistoryView::AllTime { return; }
        let key = visit.calendar_date().map_or(0, CivilDate::month_key);
        let annual = visit.view == HistoryView::Annual;
        let compare = visit.view == HistoryView::Compare;
        let (start, n) = if compare {
            ((visit.clock.month / 12).saturating_sub(2) * 12, 24)
        } else if annual {
            (key - key % 12, 12)
        } else {
            (key, 1)
        };
        let first = if n == 1 && self.view != HistoryView::ByBook && start > FIRST_MONTH { start - 1 } else { start };
        let last = start + n - 1;
        let (Some(begin), Some(end), Some(split)) = (
            CivilDate::first_of_month(first), CivilDate::last_of_month(last),
            CivilDate::first_of_month(start + n / 2),
        ) else { return };
        self.first = begin.day();
        self.end = end.day().min(self.today);
        self.split = split.day();
        self.focal = if n == 1 { self.split } else { self.first };
        if self.view == HistoryView::ByBook { return; }
        if !native || today.is_none() || last >= visit.clock.month || visit.future_activity_seen() {
            return;
        }
        let scope = if compare { InsightScope::AllTime } else if annual {
            InsightScope::Year { focal_year: key / 12 }
        } else { InsightScope::Month { focal_month: key } };
        let plan = BaselinePlan::lock_full(scope, today, 0);
        let (proof, all) = legacy_proof(ledger, first, last, visit.accounting_verified());
        let mut stream = MonthStream::new(ledger, today, None, proof, plan);
        let mut block = StatsMonth::default();
        for m in first..=last {
            let Some(month) = stream.visit(m, true, load, &mut block) else { return };
            if month.status.is_error() { return; }
            for i in month.trusted {
                let day = month.first_day + i as u16;
                self.cells[usize::from(day - self.first)][..2].copy_from_slice(&block.day_seconds[i].to_le_bytes());
            }
        }
        let check = stream.finish(all, 0);
        let r = &stream.reducer;
        if check.inconsistent_totals || !r.accounting_ok() { return; }
        for (w, source) in self.windows.iter_mut().zip([&r.a, &r.b]) {
            w.seconds = source.total_seconds;
            w.days = source.qual_days;
        }
        self.pair = r.a.base_supported(n > 1) && r.b.base_supported(n > 1)
            && !r.a.has_day_cap && !r.b.has_day_cap;
        self.eligible = !compare && r.p.base_supported(annual) && !r.p.has_day_cap;
        if self.eligible {
            let q = if annual { key - key % 3 } else { key };
            let (Some(begin), Some(end)) = (
                CivilDate::first_of_month(q), CivilDate::last_of_month(if annual { q + 2 } else { q }),
            ) else { return };
            self.quarter = begin.day();
            self.quarter_end = end.day();
            for day in self.quarter..=self.quarter_end {
                let [lo, hi, ..] = self.cells[usize::from(day - self.first)];
                let seconds = u16::from_le_bytes([lo, hi]);
                self.total += u32::from(seconds);
                self.period_days += u16::from(seconds >= 60);
            }
            // A supported closed year already proves four qualifying days per month.
            self.eligible = self.total >= 3600;
        }
    }

    /// Returns whether this digest needs its own dated records. Consume the
    /// lease first and skip its stale standalone copy by full digest.
    #[inline(never)]
    pub fn facts(&mut self, digest: &StatsDigest, facts: &BookFacts) -> Option<BookSpan> {
        let first = CivilDate::from_day(facts.first_day);
        let last = CivilDate::from_day(facts.last_day);
        let status = book_finish(facts);
        if self.view == HistoryView::AllTime {
            // Reading before the clock was set began the book too.
            if (first.is_some_and(|d| d.day() <= self.today) || facts.first_day == DAY_UNDATED) && status == BookFinish::No
                && facts.flags & CROSS_INK_FINISHED == 0 {
                self.summary.count = self.summary.count.saturating_add(1);
            }
            return None;
        }

        let mut finish = None;
        if counts_finished(facts) {
            self.finished = self.finished.saturating_add(1);
            // An unknown or undated automatic end never falls back to a manual mark.
            let manual = facts.end_day == DAY_UNSET;
            finish = CivilDate::from_day(if manual { facts.manual_finish_day } else { facts.end_day });
            if let Some(date) = finish.filter(|d| d.day() <= self.today) {
                let day = date.day();
                if (self.first..=self.end).contains(&day) {
                    let later = day >= self.split;
                    let w = &mut self.windows[usize::from(later)];
                    w.finishes = w.finishes.saturating_add(1);
                    let start = if later { self.split } else { self.first };
                    self.cohort &= first.is_some_and(|d| (start..=day).contains(&d.day()))
                        && facts.start_permille <= 100;
                }
                if (self.focal..=self.end).contains(&day) {
                    let r = &mut self.summary;
                    r.count = r.count.saturating_add(1);
                    r.markers |= 1u32.checked_shl(u32::from(day - self.focal)).unwrap_or(0);
                    self.kinds |= if manual { 2 } else { 1 };
                    if self.view != HistoryView::ByBook {
                        self.rank(Example { last: day, digest: *digest, row: [0; 31] });
                    }
                }
            } else {
                self.placed = false;
            }
        }
        if self.view != HistoryView::ByBook && !self.pair && !self.eligible { return None; }
        // An undated-only history has no dated contribution. A partly dated
        // span cannot prove attribution inside an overlapping window.
        if first.is_none() && last.is_none() { return None; }
        if let (Some(a), Some(b)) = (first, last) && a > b {
            self.exact = false;
            return None;
        }
        if last.is_some_and(|d| d.day() < self.first) || first.is_some_and(|d| d.day() > self.end) {
            return None;
        }
        if let (Some(first), Some(last)) = (first, last) && last.day() <= self.today {
            return Some(BookSpan { first, last, finish });
        }
        self.exact = false;
        None
    }

    #[inline(never)]
    pub fn book(&mut self, digest: &StatsDigest, lease: bool, span: BookSpan,
        head: &BookDays, load: &mut dyn FnMut(u16, &mut BookDayBlock) -> StatsLoad,
    ) {
        let start = self.first.max(span.first.day());
        let end = self.end.min(span.last.day());
        let finish = span.finish.map_or(0, CivilDate::day);
        // A later start leaves part of the attribution window unproved.
        // Examples can still show a verified suffix after crosses.
        if head.since_day < span.first.day() || head.since_day > span.last.day()
            || head.current.block > book_block(span.last.day()) || head.imported.seconds != 0
            || self.view != HistoryView::ByBook && head.since_day > start {
            self.exact = false;
            return;
        }
        let mut row = [0; 31];
        let mut block = BookDayBlock::default();
        let mut last = 0;
        let mut involved = 0;
        let mut qualified = 0;
        let mut total = 0;
        let mut q_days = 0;
        let mut weeks = 0u16;
        let mut months = 0u16;
        for day in start..=end {
            let index = usize::from(day - self.first);
            if day < head.since_day {
                row[index] = UNKNOWN;
                continue;
            }
            let key = book_block(day);
            if key != head.current.block && key != block.block {
                if load(key, &mut block) != StatsLoad::Loaded {
                    self.exact = false;
                    return;
                }
            }
            let data = if key == head.current.block { &head.current } else { &block };
            let seconds = data.seconds[usize::from(day) % BOOK_BLOCK_DAYS];
            if self.view == HistoryView::ByBook {
                row[index] = seconds;
                if seconds != 0 && seconds != UNKNOWN { last = day; }
                continue;
            }
            let [lo, hi, positive, qualifying] = &mut self.cells[index];
            let Some(left) = u16::from_le_bytes([*lo, *hi]).checked_sub(seconds) else {
                self.exact = false;
                return;
            };
            [*lo, *hi] = left.to_le_bytes();
            *positive = (*positive + u8::from(seconds != 0)).min(3);
            if seconds >= 60 {
                *qualifying = (*qualifying + 1).min(3);
                if *qualifying == 2 {
                    self.windows[usize::from(day >= self.split)].shared += 1;
                }
            }
            if day <= finish {
                involved += u32::from(seconds);
                qualified += u16::from(seconds >= 60);
            }
            if (self.quarter..=self.quarter_end).contains(&day) {
                total += u32::from(seconds);
                if seconds != 0 { months |= 1 << (CivilDate { day }.month_key() % 12); }
                if seconds >= 60 {
                    q_days += 1;
                    // A quarter spans at most 14 Monday-based weeks.
                    weeks |= 1 << (((day + 5) / 7) % 16);
                }
            }
        }
        if last > 0 {
            self.rank(Example { row, last: if lease { u16::MAX } else { last }, digest: *digest });
        }
        if finish >= self.first && finish <= self.end {
            self.cohort &= qualified >= 2;
            self.windows[usize::from(finish >= self.split)].involved += involved;
        }
        if total > self.leader {
            self.second = self.leader;
            self.leader = total;
            self.leader_supported = q_days >= 4 && weeks.count_ones() >= 2
                && (self.view == HistoryView::Monthly || months.count_ones() == 3);
        } else {
            self.second = self.second.max(total);
        }
    }

    // Keep the identity with the row or finish date, even for same-day ties.
    fn rank(&mut self, mut next: Example) {
        for e in &mut self.examples {
            if next.last > e.last || next.last == e.last && next.digest < e.digest {
                core::mem::swap(e, &mut next);
            }
        }
    }

    pub fn title_digests(&self) -> [StatsDigest; 3] {
        let count = match self.view {
            HistoryView::ByBook => 3,
            HistoryView::Annual | HistoryView::Monthly => 2,
            _ => 0,
        };
        core::array::from_fn(|i| if i < count { self.examples[i].digest } else { [0; 32] })
    }

    pub fn unreadable(&mut self) {
        self.placed = false;
        self.exact = false;
    }

    /// [`Self::facts`] with what the other Newts say of the book.
    #[cfg(feature = "hub")]
    #[inline(never)]
    pub fn shared_facts(&mut self, peers: &mut Option<PeerBooks<'_>>, digest: &StatsDigest, facts: &mut BookFacts) -> Option<BookSpan> {
        // All that a join can change.
        let told = |facts: &BookFacts| (u32::from(facts.first_day) << 16 | u32::from(facts.end_day),
            u32::from(facts.manual_finish_day) << 16 | u32::from(facts.flags));
        let own = told(facts);
        let elsewhere = peers.as_mut().is_some_and(|peers| peers.books.join(peers.mine, digest, facts));
        if told(facts) != own { self.unproved(); }
        let span = self.facts(digest, facts);
        self.finished_elsewhere(elsewhere);
        span
    }

    /// The books this card has never read. They have no title here.
    #[cfg(feature = "hub")]
    #[inline(never)]
    pub fn shared_rest(&mut self, peers: &PeerBooks<'_>) {
        peers.books.rest(peers.mine, &mut |facts, finished| {
            self.facts(&[0; 32], facts);
            if finished { self.unproved(); }
            self.finished_elsewhere(finished);
        });
    }

    /// The finish just counted can be another Newt's, which this card's
    /// ledger does not have.
    #[cfg(feature = "hub")]
    fn finished_elsewhere(&mut self, elsewhere: bool) { self.finished = self.finished.saturating_sub(elsewhere.into()); }

    /// The observations compare books with this card's own reading, and say
    /// how a book was finished here. Another Newt's dates fit neither.
    #[cfg(feature = "hub")]
    fn unproved(&mut self) { (self.pair, self.eligible) = (false, false); }

    pub fn missing_days(&mut self) { self.exact = false; }

    pub fn finish(&mut self, ledger: &StatsLedger) -> BookResult {
        if self.view == HistoryView::ByBook {
            return BookResult::Examples(core::array::from_fn(|i| self.examples[i].row), !self.exact);
        }
        let out = &mut self.summary;
        out.latest = [self.examples[0].last, self.examples[1].last];
        if self.view == HistoryView::AllTime {
            out.partial = !self.placed || out.count == u16::MAX;
            return BookResult::Summary(*out);
        }
        out.partial = !self.placed || self.finished == u16::MAX || self.finished != ledger.books_finished();
        if out.partial { return BookResult::Summary(*out); }
        // Strict improvement preserves the tie order R1, R2, R3, M3, M4.
        let [a, b] = &self.windows;
        let mut best = 0;
        let mut choose = |rule, effect: u8, days: u16| {
            // Rank one lead, with no supporting-slot cutoff. All five rules score
            // specificity on top of the base. Only M4 lacks a comparator.
            let score = 30 + effect + 10 * u8::from(rule != Observation::TwoDates) + 5 * u8::from(days >= 16);
            if effect == 0 || score <= best { return false; }
            best = score;
            out.observation = rule;
            true
        };
        let exact = self.exact && self.cells.iter().all(|[lo, hi, ..]| *lo == 0 && *hi == 0);
        if self.pair {
            let (na, nb) = (u32::from(a.finishes), u32::from(b.finishes));
            let (ta, tb) = (a.seconds, b.seconds);
            let support = a.days.min(b.days);
            if na.min(nb) >= 3 {
                if exact && self.cohort {
                    let (x, y) = (u64::from(a.involved) * u64::from(nb), u64::from(b.involved) * u64::from(na));
                    let (hi, hn, lo, ln) = if x > y { (a.involved, na, b.involved, nb) }
                        else { (b.involved, nb, a.involved, na) };
                    if frac_diff_ge(hi, hn, lo, ln, 3600, 1)
                        && choose(Observation::FinishTime, ratio_band(hi, hn, lo, ln), support) {
                        out.values = [a.involved / na, b.involved / nb];
                    }
                }
                if ta.max(tb) * 10 <= ta.min(tb) * 11 && na.abs_diff(nb) >= 2 {
                    let band = ratio_band(na.max(nb), 1, na.min(nb), 1);
                    if choose(Observation::Finishes, band, support) {
                        out.values = [ta, tb];
                    }
                }
                out.counts = [a.finishes, b.finishes];
            }
            if exact {
                let x = u32::from(a.shared) * u32::from(b.days);
                let y = u32::from(b.shared) * u32::from(a.days);
                let band = share_band_u64(x.abs_diff(y).into(), u64::from(a.days) * u64::from(b.days));
                let higher = if x > y { a } else { b };
                if higher.shared >= 6 && choose(Observation::Shared, band, support) {
                    out.counts = [a.shared, b.shared];
                    out.values = [a.days.into(), b.days.into()];
                }
            }
        }
        if self.eligible {
            let lead = self.leader - self.second;
            let band = share_band_u64(lead.into(), self.total.into());
            if exact && self.leader_supported && self.leader * 2 >= self.total
                && choose(Observation::OneBook, band, self.period_days) {
                out.values = [self.leader, self.total];
                out.counts[0] = self.quarter;
            }
            let delta = out.latest[0] - out.latest[1];
            if self.view == HistoryView::Monthly && out.count == 2
                && matches!(delta, 7 | 14 | 21 | 28)
                && choose(Observation::TwoDates, if delta >= 21 { 25 } else { 15 }, self.period_days) {
                out.counts = [self.kinds, delta];
            }
        }
        BookResult::Summary(*out)
    }
}

#[cfg(test)]
#[path = "book_tests.rs"]
mod tests;
