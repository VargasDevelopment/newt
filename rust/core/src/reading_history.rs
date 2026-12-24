// SPDX-License-Identifier: MIT
//! Reading history foundation: checked civil dates, reversible bounded window
//! cursor, and visit-local state. Query and coverage live in `query.rs`.
#![forbid(unsafe_code)]

mod activity;
mod book;
pub use book::*;
mod books;
pub use books::*;
mod title_search;
pub use title_search::{TITLE_SEARCH_BYTES, TitlePriority, TitleSearch};
mod calendar;
mod compare;
mod coverage;
mod days;
mod habits;
mod insights;
mod query;
mod retrospective;
mod stream;
pub use activity::*;
pub use compare::*;
use calendar::CalendarCursor;
pub use calendar::{CalendarDay, CalendarScope, HistoryCalendar};
pub use coverage::*;
pub use days::*;
pub use habits::*;
pub use insights::*;
pub use query::*;
pub use retrospective::*;

use crate::{
    app::Action,
    reading_stats::{DAY_UNSET, FIRST_DAY, FIRST_MONTH, LAST_DAY, LAST_MONTH},
    stats_clock::{StatsClock, days_from_civil, stats_date},
    stats_graph_data::STATS_GRAPH_MAX_DAYS,
};

// Keep the leap-year calculation out of each chart, cursor and reducer.
#[inline(never)]
fn days_in_month(month: u16) -> usize { crate::stats_clock::days_in_month(month) }

/// Explicit system Days window widths (independent of spare pixels).
pub const X3_SYSTEM_DAYS: u8 = 35;
pub const A4_SYSTEM_DAYS: u8 = 28;

/// Explicit system Reading history Days horizon for the current device class.
pub const fn system_history_days(touch_first: bool) -> u8 {
    if touch_first { A4_SYSTEM_DAYS } else { X3_SYSTEM_DAYS }
}

/// Strictly validated civil date within Newt's supported domain (`2026-01-01..=2099-12-31`).
/// Sentinels (`DAY_UNSET`, `DAY_UNDATED`, `DAY_UNKNOWN`) and impossible dates are unrepresentable.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct CivilDate {
    day: u16,
}

impl CivilDate {
    pub const MIN: Self = Self { day: FIRST_DAY };
    pub const MAX: Self = Self { day: LAST_DAY };

    #[inline]
    pub const fn from_day(day: u16) -> Option<Self> {
        if day >= FIRST_DAY && day <= LAST_DAY { Some(Self { day }) } else { None }
    }

    /// Strict civil date validation over `2026..=2099` without overflow normalization.
    #[inline(never)]
    pub fn from_ymd(year: u16, month: u8, day: u8) -> Option<Self> {
        if !(2026..=2099).contains(&year) || !(1..=12).contains(&month) || day < 1 {
            return None;
        }
        let month_key = year * 12 + u16::from(month) - 1;
        if usize::from(day) > days_in_month(month_key) { return None; }
        let epoch_day = days_from_civil(year, month, day) - 10957;
        u16::try_from(epoch_day).ok().and_then(Self::from_day)
    }

    #[inline]
    pub const fn from_clock(clock: StatsClock) -> Option<Self> {
        if clock.trusted() { Self::from_day(clock.day) } else { None }
    }

    #[inline(never)]
    pub fn first_of_month(month: u16) -> Option<Self> {
        if !(FIRST_MONTH..=LAST_MONTH).contains(&month) { return None; }
        Self::from_ymd(month / 12, (month % 12 + 1) as u8, 1)
    }

    #[inline(never)]
    pub fn last_of_month(month: u16) -> Option<Self> {
        Self::first_of_month(month)?.checked_add_days((days_in_month(month) - 1) as i32)
    }

    #[inline]
    pub const fn day(self) -> u16 { self.day }

    // Keep the civil conversion shared across calendar cells, headings and navigation.
    #[inline(never)]
    pub fn ymd(self) -> (u16, u8, u8) {
        let d = stats_date(self.day);
        (d.year, d.month, d.day)
    }

    #[inline(never)]
    pub fn month_key(self) -> u16 {
        let (year, month, _) = self.ymd();
        year * 12 + u16::from(month) - 1
    }

    pub fn checked_add_days(self, delta: i32) -> Option<Self> {
        let next = i32::from(self.day).checked_add(delta)?;
        u16::try_from(next).ok().and_then(Self::from_day)
    }

    pub fn checked_sub_days(self, days: u16) -> Option<Self> {
        self.day.checked_sub(days).and_then(Self::from_day)
    }

    /// Shift by whole calendar months, clamping the day to the target month's length.
    pub fn shift_month(self, delta_months: i32) -> Option<Self> {
        let (_, _, day) = self.ymd();
        let next = i32::from(self.month_key()).checked_add(delta_months)?;
        let month_key = u16::try_from(next).ok()?;
        if !(FIRST_MONTH..=LAST_MONTH).contains(&month_key) { return None; }
        let max_day = days_in_month(month_key) as u8;
        Self::from_ymd(month_key / 12, (month_key % 12 + 1) as u8, day.min(max_day))
    }

    /// Shift by whole calendar years, clamping 29 Feb to 28 Feb in non-leap years.
    pub fn shift_year(self, delta_years: i32) -> Option<Self> {
        self.shift_month(delta_years.checked_mul(12)?)
    }
}

/// Top-level Reading history tabs.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum HistoryTab {
    #[default]
    Stats,
    Insights,
    Retrospectives,
}

/// Reading order on the dedicated Reading history page.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum HistoryView {
    Days,
    Month,
    Year,
    #[default]
    AllTime,
    TimeOfDay,
    Habits,
    Activity,
    Compare,
    Annual,
    Monthly,
    ByBook,
}

impl HistoryView {
    pub const STATS: [Self; 5] = [Self::Days, Self::Month, Self::Year, Self::AllTime, Self::TimeOfDay];
    pub const INSIGHTS: [Self; 3] = [Self::Habits, Self::Activity, Self::Compare];

    pub const RETROSPECTIVES: [Self; 3] = [Self::Annual, Self::Monthly, Self::ByBook];

    pub const fn dated(self) -> bool {
        !matches!(self, Self::AllTime | Self::TimeOfDay | Self::Compare)
    }

    const fn annual(self) -> bool { matches!(self, Self::Year | Self::Annual) }

    #[inline]
    pub const fn tab(self) -> HistoryTab {
        match self {
            Self::Habits | Self::Activity | Self::Compare => HistoryTab::Insights,
            Self::Annual | Self::Monthly | Self::ByBook => HistoryTab::Retrospectives,
            _ => HistoryTab::Stats,
        }
    }

    /// The lower-row group this view browses within.
    pub const fn group(self) -> &'static [Self] {
        match self.tab() {
            HistoryTab::Stats => &Self::STATS,
            HistoryTab::Insights => &Self::INSIGHTS,
            HistoryTab::Retrospectives => &Self::RETROSPECTIVES,
        }
    }

    #[inline(never)]
    fn step(self, delta: isize) -> Option<Self> {
        let group = self.group();
        let at = group.iter().position(|&view| view == self)?;
        group.get(at.checked_add_signed(delta)?).copied()
    }

    pub fn previous(self) -> Option<Self> { self.step(-1) }

    pub fn next(self) -> Option<Self> { self.step(1) }
}

/// Navigation mode on X3: ordinary view browsing vs bounded date stepping.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum HistoryMode {
    #[default]
    Views,
    Dates,
}

/// Typed touch command emitted by the A4 Reading history navigation controls.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HistoryTap {
    View(HistoryView),
    Earlier,
    Later,
    ToggleYear,
    Books,
    Tab(HistoryTab),
}

impl HistoryTap {
    // Keep existing A4 command indices stable as new groups are added.
    pub const fn index(self) -> u8 {
        match self {
            Self::View(HistoryView::Habits) => 11,
            Self::View(HistoryView::Activity) => 8,
            Self::View(HistoryView::Compare) => 12,
            Self::View(HistoryView::Annual) => 13,
            Self::View(HistoryView::Monthly) => 14,
            Self::View(HistoryView::ByBook) => 16,
            Self::Books => 17,
            Self::View(view) => view as u8,
            Self::Earlier => 5,
            Self::Later => 6,
            Self::ToggleYear => 7,
            Self::Tab(HistoryTab::Stats) => 9,
            Self::Tab(HistoryTab::Insights) => 10,
            Self::Tab(HistoryTab::Retrospectives) => 15,
        }
    }

    pub fn from_index(index: u8) -> Option<Self> {
        match index {
            5 => Some(Self::Earlier),
            6 => Some(Self::Later),
            7 => Some(Self::ToggleYear),
            8 => Some(Self::View(HistoryView::Activity)),
            9 => Some(Self::Tab(HistoryTab::Stats)),
            10 => Some(Self::Tab(HistoryTab::Insights)),
            11 => Some(Self::View(HistoryView::Habits)),
            12 => Some(Self::View(HistoryView::Compare)),
            13 => Some(Self::View(HistoryView::Annual)),
            14 => Some(Self::View(HistoryView::Monthly)),
            15 => Some(Self::Tab(HistoryTab::Retrospectives)),
            16 => Some(Self::View(HistoryView::ByBook)),
            17 => Some(Self::Books),
            _ => HistoryView::STATS.get(usize::from(index)).copied().map(Self::View),
        }
    }
}

/// Resolved, bounds-checked window for one Days step.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct DaysWindow {
    pub end: CivilDate,
    pub count: u8,
    pub has_earlier: bool,
    pub has_later: bool,
    pub clamped_index: i16,
}

/// The starting window may be historical. A short last step to today
/// must still reverse to the same previous window.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DaysWindowAnchor {
    anchor_end: u16,
    limit: u16,
    window_index: i16,
}

impl DaysWindowAnchor {
    pub const fn new(anchor_end: Option<CivilDate>) -> Self {
        Self {
            anchor_end: match anchor_end { Some(d) => d.day(), None => DAY_UNSET },
            limit: match anchor_end { Some(d) => d.day(), None => DAY_UNSET },
            window_index: 0,
        }
    }

    #[inline]
    pub const fn anchor_end(self) -> Option<CivilDate> { CivilDate::from_day(self.anchor_end) }

    #[inline]
    pub const fn window_index(self) -> i16 { self.window_index }

    /// Resolve the clamped window for `oldest` and `count` (`1..=42`).
    /// Shortens the leading edge if the step would extend before `CivilDate::MIN`.
    #[inline(never)]
    pub fn resolve(self, oldest: Option<CivilDate>, count: u8) -> Option<DaysWindow> {
        let anchor = self.anchor_end()?;
        let count = count.min(STATS_GRAPH_MAX_DAYS as u8);
        if count == 0 { return None; }
        let max_back: i16 = match oldest {
            Some(first) if first < anchor => {
                (u32::from(anchor.day() - first.day()) / u32::from(count)).min(i16::MAX as u32) as i16
            }
            _ => 0,
        };
        let min_index = -max_back;
        let limit = CivilDate::from_day(self.limit).unwrap_or(anchor);
        let forward = limit.day().saturating_sub(anchor.day()).div_ceil(u16::from(count));
        let max_index = forward as i16;
        let clamped_index = self.window_index.clamp(min_index, max_index);
        let end = if clamped_index == max_index && max_index > 0 {
            limit
        } else {
            anchor.checked_add_days(i32::from(clamped_index) * i32::from(count))?
        };
        let available = u32::from(end.day() - FIRST_DAY) + 1;
        Some(DaysWindow {
            end,
            count: u32::from(count).min(available) as u8,
            has_earlier: clamped_index > min_index,
            has_later: clamped_index < max_index,
            clamped_index,
        })
    }

    pub fn step_earlier(&mut self, oldest: Option<CivilDate>, count: u8) -> bool {
        let Some(current) = self.resolve(oldest, count) else { return false; };
        if !current.has_earlier {
            self.window_index = current.clamped_index;
            return false;
        }
        self.window_index = current.clamped_index.saturating_sub(1);
        true
    }

    pub fn step_later(&mut self, oldest: Option<CivilDate>, count: u8) -> bool {
        let Some(current) = self.resolve(oldest, count) else { return false; };
        if !current.has_later {
            self.window_index = current.clamped_index;
            return false;
        }
        self.window_index = current.clamped_index.saturating_add(1);
        true
    }
}

/// Dispatch outcome for one action on `Screen::Stats`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HistoryDispatch {
    Ignored,
    Repaint,
    LeaveToHome,
    Sleep,
}

const FLAG_CLOCK_OBSERVED: u8 = 1 << 0;
const FLAG_CAN_EARLIER: u8 = 1 << 1;
const FLAG_CAN_LATER: u8 = 1 << 2;
const FLAG_TAP_APPLIED: u8 = 1 << 3;
const FLAG_FUTURE_SEEN: u8 = 1 << 4;
const FLAG_ACCOUNTING_VERIFIED: u8 = 1 << 5;
// Bits 6..=7 encode the four valid `(return_to_year, can_toggle, rings)` states so
// invalid combinations (`rings && !can_toggle`) are unrepresentable in 1 byte of flags.
const YEAR_STATE_SHIFT: u8 = 6;
const YEAR_STATE_MASK: u8 = 0b11 << YEAR_STATE_SHIFT;
const YEAR_RETURN_ALL_TIME: u8 = 0;
const YEAR_RETURN_YEAR: u8 = 1;
const YEAR_TOGGLE_MAP: u8 = 2;
const YEAR_TOGGLE_RINGS: u8 = 3;

/// Visit-local Reading history state. Never persisted; zeroed on visit exit.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HistoryVisit {
    pub view: HistoryView,
    pub mode: HistoryMode,
    pub lookup: Lookup,
    flags: u8,
    clock_digits: [u8; 4],
    pub clock: StatsClock,
    pub anchor: DaysWindowAnchor,
    calendar: CalendarCursor,
    oldest_day: u16,
    snapshot_rev: u32,
}

impl Default for HistoryVisit {
    fn default() -> Self {
        Self {
            view: HistoryView::AllTime,
            mode: HistoryMode::Views,
            lookup: Lookup::Hidden,
            flags: 0,
            clock_digits: *b"----",
            clock: StatsClock::default(),
            anchor: DaysWindowAnchor::default(),
            calendar: CalendarCursor::default(),
            oldest_day: DAY_UNSET,
            snapshot_rev: 0,
        }
    }
}

impl HistoryVisit {
    pub fn reset(&mut self) { *self = Self::default(); }

    #[inline]
    pub const fn ready(&self) -> bool { self.snapshot_rev != 0 }
    #[inline]
    pub const fn clock_observed(&self) -> bool { self.flags & FLAG_CLOCK_OBSERVED != 0 }
    #[inline]
    pub const fn can_step_earlier(&self) -> bool { self.flags & FLAG_CAN_EARLIER != 0 }
    #[inline]
    pub const fn can_step_later(&self) -> bool { self.flags & FLAG_CAN_LATER != 0 }
    #[inline]
    pub const fn can_enter_dates(&self) -> bool {
        self.ready() && (self.can_toggle() || self.can_step_earlier() || self.can_step_later()
            || matches!(self.view, HistoryView::Monthly | HistoryView::Annual) && self.can_request())
    }
    #[inline]
    pub const fn oldest(&self) -> Option<CivilDate> { CivilDate::from_day(self.oldest_day) }
    #[inline]
    pub const fn snapshot_rev(&self) -> u32 { self.snapshot_rev }
    #[inline]
    pub const fn future_activity_seen(&self) -> bool { self.flags & FLAG_FUTURE_SEEN != 0 }

    #[inline]
    const fn year_state(&self) -> u8 { (self.flags & YEAR_STATE_MASK) >> YEAR_STATE_SHIFT }
    #[inline]
    fn set_year_state(&mut self, state: u8) {
        self.flags = (self.flags & !YEAR_STATE_MASK) | ((state & 0b11) << YEAR_STATE_SHIFT);
    }
    #[inline]
    pub const fn tab(&self) -> HistoryTab { self.view.tab() }
    #[inline]
    pub const fn rings(&self) -> bool { self.year_state() == YEAR_TOGGLE_RINGS }
    #[inline]
    pub const fn can_toggle(&self) -> bool {
        matches!(self.year_state(), YEAR_TOGGLE_MAP | YEAR_TOGGLE_RINGS)
    }
    #[inline]
    const fn returns_to_year(&self) -> bool { self.year_state() != YEAR_RETURN_ALL_TIME }
    #[inline]
    pub const fn accounting_verified(&self) -> bool { self.flags & FLAG_ACCOUNTING_VERIFIED != 0 }

    pub fn set_accounting_verified(&mut self, ok: bool) {
        self.set_flag(FLAG_ACCOUNTING_VERIFIED, ok && !self.future_activity_seen());
    }

    pub fn note_year_landed(&mut self) {
        if !self.returns_to_year() {
            self.set_year_state(YEAR_RETURN_YEAR);
        }
    }

    pub fn note_future_activity(&mut self, seen: bool) {
        if seen {
            self.set_flag(FLAG_FUTURE_SEEN, true);
            self.set_flag(FLAG_ACCOUNTING_VERIFIED, false);
        }
    }

    fn clear_year_toggle(&mut self) {
        if self.can_toggle() {
            self.set_year_state(YEAR_RETURN_YEAR);
        }
    }

    fn set_flag(&mut self, bit: u8, on: bool) {
        if on { self.flags |= bit; } else { self.flags &= !bit; }
    }

    /// Observe both the system-header clock text and the stats session clock from
    /// ONE single RTC snapshot per visit so header and history never disagree.
    pub fn observe_clock_with_bar(
        &mut self,
        read_both: impl FnOnce(&mut [u8; 5]) -> StatsClock,
    ) -> (StatsClock, [u8; 5]) {
        if !self.clock_observed() {
            let mut text = *b"--:--";
            self.clock = read_both(&mut text);
            self.clock_digits = [text[0], text[1], text[3], text[4]];
            self.set_flag(FLAG_CLOCK_OBSERVED, true);
        }
        (self.clock, self.clock_bar())
    }

    pub const fn clock_bar(&self) -> [u8; 5] {
        let [h, hh, m, mm] = self.clock_digits;
        [h, hh, b':', m, mm]
    }

    /// Observe the clock at most once per visit so midnight or drift never splits one visit.
    pub fn observe_clock(&mut self, read_clock: impl FnOnce() -> StatsClock) -> StatsClock {
        if !self.clock_observed() {
            self.clock = read_clock();
            self.set_flag(FLAG_CLOCK_OBSERVED, true);
        }
        self.clock
    }

    /// Bind or refresh the visit against a snapshot revision.
    /// A revision change or unavailable snapshot discards dependent cursor state.
    #[inline(never)]
    pub fn observe_snapshot(
        &mut self, revision: u32, ready: bool, anchor_end: Option<CivilDate>,
        oldest: Option<CivilDate>, count: u8,
    ) {
        let next_rev = if ready { revision.max(1) } else { 0 };
        if !ready || next_rev != self.snapshot_rev {
            self.snapshot_rev = next_rev;
            self.lookup = Lookup::Hidden;
            self.anchor = DaysWindowAnchor::new(if ready { anchor_end } else { None });
            self.oldest_day = if ready { oldest.map_or(DAY_UNSET, CivilDate::day) } else { DAY_UNSET };
            self.mode = HistoryMode::Views;
            self.set_flag(FLAG_FUTURE_SEEN, false);
            self.set_year_state(YEAR_RETURN_ALL_TIME);
            self.set_flag(FLAG_ACCOUNTING_VERIFIED, false);
        } else {
            if anchor_end.is_some() && (self.anchor.anchor_end().is_none()
                || (self.view == HistoryView::Days && self.anchor.anchor_end() > anchor_end)) {
                self.anchor = DaysWindowAnchor::new(anchor_end);
            }
            if self.view == HistoryView::Days && self.anchor.limit == DAY_UNSET {
                self.anchor.limit = anchor_end.map_or(DAY_UNSET, CivilDate::day);
            }
            if oldest.is_some() {
                self.oldest_day = oldest.map_or(DAY_UNSET, CivilDate::day);
            }
        }
        self.sync_step_bounds(count);
    }

    pub fn bind_calendar(&mut self, oldest: u16, newest: u16) {
        let last = CivilDate::from_clock(self.clock).map_or(newest, CivilDate::month_key);
        self.calendar = CalendarCursor::new(oldest, last);
    }

    pub fn bind_book(
        &mut self, oldest: Option<CivilDate>, cal_end: Option<CivilDate>,
        anchor_end: Option<CivilDate>, later_limit: Option<CivilDate>, count: u8,
    ) {
        #[inline(never)]
        fn month_or_none(d: Option<CivilDate>) -> u16 {
            d.map_or(crate::reading_stats::MONTH_NONE, CivilDate::month_key)
        }
        self.calendar = CalendarCursor::new(month_or_none(oldest), month_or_none(cal_end));
        self.observe_snapshot(1, true, anchor_end, oldest, count);
        if let Some(day) = later_limit
            && (self.anchor.limit == DAY_UNSET || day.day() > self.anchor.limit)
        {
            self.anchor.limit = day.day();
            self.sync_step_bounds(count);
        }
    }

    pub fn calendar_date(&self) -> Option<CivilDate> { self.calendar.date() }

    #[inline(never)]
    pub fn show_calendar(&mut self, calendar: &HistoryCalendar, count: u8) {
        self.view = if calendar.annual { HistoryView::Year } else { HistoryView::Month };
        self.note_future_activity(calendar.future_activity_seen);
        let toggle = calendar.allows_rings() && !self.future_activity_seen();
        if toggle {
            if !self.rings() {
                self.set_year_state(YEAR_TOGGLE_MAP);
            }
        } else {
            self.clear_year_toggle();
            self.note_year_landed();
        }
        self.sync_step_bounds(count);
    }

    #[inline(never)]
    fn sync_step_bounds(&mut self, count: u8) {
        let (earlier, later) = match self.view {
            HistoryView::Days => self.anchor.resolve(self.oldest(), count).map_or((false, false), |w| {
                self.anchor.window_index = w.clamped_index;
                self.calendar.select(w.end);
                (w.has_earlier, w.has_later)
            }),
            view if view.dated() => self.calendar.bounds(view.annual()),
            _ => (false, false),
        };
        self.set_flag(FLAG_CAN_EARLIER, self.ready() && earlier);
        self.set_flag(FLAG_CAN_LATER, self.ready() && later);
        if !self.can_enter_dates() { self.mode = HistoryMode::Views; }
    }

    #[inline(never)]
    fn apply(&mut self, command: HistoryTap, count: u8) -> bool {
        if self.counting() { return false; }
        match command {
            HistoryTap::Books if self.can_request() => {
                self.lookup = Lookup::Counting;
                return true;
            }
            HistoryTap::Tab(next_tab) if next_tab != self.view.tab() => {
                self.view = match next_tab {
                    HistoryTab::Insights => HistoryView::Activity,
                    HistoryTab::Retrospectives => HistoryView::Monthly,
                    HistoryTab::Stats => {
                        if self.calendar.date().is_some() && self.returns_to_year() {
                            HistoryView::Year
                        } else {
                            HistoryView::AllTime
                        }
                    }
                };
                self.mode = HistoryMode::Views;
                self.clear_year_toggle();
            }
            HistoryTap::View(next) if next != self.view => {
                self.view = next;
                self.mode = HistoryMode::Views;
                self.clear_year_toggle();
                if matches!(next, HistoryView::Days | HistoryView::Month | HistoryView::Year) {
                    self.note_year_landed();
                }
            }
            HistoryTap::ToggleYear if self.can_toggle() => {
                let next = if self.rings() { YEAR_TOGGLE_MAP } else { YEAR_TOGGLE_RINGS };
                self.set_year_state(next);
            }
            HistoryTap::Earlier | HistoryTap::Later => {
                let later = command == HistoryTap::Later;
                if self.view == HistoryView::Days {
                    let moved = if later { self.anchor.step_later(self.oldest(), count) }
                        else { self.anchor.step_earlier(self.oldest(), count) };
                    if !moved { return false; }
                    self.note_year_landed();
                } else if self.view.dated() && self.calendar.step(self.view.annual(), later) {
                    let end = self.calendar_date().and_then(|d| CivilDate::last_of_month(d.month_key()));
                    let limit = CivilDate::from_clock(self.clock).or_else(|| CivilDate::from_day(self.anchor.limit));
                    self.anchor = DaysWindowAnchor::new(end.map(|d| limit.map_or(d, |l| d.min(l))));
                    self.anchor.limit = limit.map_or(DAY_UNSET, CivilDate::day);
                    self.note_year_landed();
                } else { return false; }
            }
            _ => return false,
        }
        self.lookup = Lookup::Hidden;
        self.sync_step_bounds(count);
        true
    }

    /// Apply exactly one command before the paired touch Activate.
    pub fn select_tap(&mut self, index: u8, count: u8) -> bool {
        let Some(tap) = HistoryTap::from_index(index) else { return false; };
        let changed = self.ready() && self.apply(tap, count);
        self.set_flag(FLAG_TAP_APPLIED, changed);
        changed
    }

    /// Dispatch a logical action on `Screen::Stats` (front/touch input; `vertical = false`).
    pub fn dispatch(&mut self, action: Action, touch_first: bool, count: u8) -> HistoryDispatch {
        self.dispatch_with_input(action, touch_first, false, count)
    }

    /// Dispatch a logical action on `Screen::Stats`, preserving X3 side-rocker origin
    /// (`vertical == true`) for top-level tab switching.
    pub fn dispatch_with_input(
        &mut self,
        action: Action,
        touch_first: bool,
        vertical: bool,
        count: u8,
    ) -> HistoryDispatch {
        let tap_applied = self.flags & FLAG_TAP_APPLIED != 0;
        self.set_flag(FLAG_TAP_APPLIED, false);
        match action {
            Action::Sleep => { self.reset(); return HistoryDispatch::Sleep; }
            Action::Activate if touch_first && tap_applied => return HistoryDispatch::Repaint,
            _ if self.counting() => {
                self.lookup = Lookup::Offered;
                return HistoryDispatch::Repaint;
            }
            Action::Back => {
                if self.mode == HistoryMode::Dates {
                    self.mode = HistoryMode::Views;
                    return HistoryDispatch::Repaint;
                }
                self.reset();
                return HistoryDispatch::LeaveToHome;
            }
            _ => {}
        }
        if !self.ready() { return HistoryDispatch::Ignored; }
        // On X3, side keys (Up/Down) switch top-level tabs and leave Dates mode.
        if !touch_first && vertical && matches!(action, Action::Previous | Action::Next) {
            use HistoryTab::*;
            let next_tab = match (self.tab(), action == Action::Next) {
                (Stats, true) | (Retrospectives, false) => Insights,
                (Insights, true) | (Stats, false) => Retrospectives,
                (Retrospectives, true) | (Insights, false) => Stats,
            };
            if self.apply(HistoryTap::Tab(next_tab), count) {
                return HistoryDispatch::Repaint;
            }
            return HistoryDispatch::Ignored;
        }
        let command = match (self.mode, action) {
            (_, Action::Activate) if !touch_first && self.books_button() => Some(HistoryTap::Books),
            (HistoryMode::Dates, Action::Previous) => Some(HistoryTap::Earlier),
            (HistoryMode::Dates, Action::Next) => Some(HistoryTap::Later),
            (HistoryMode::Dates, Action::Activate) => Some(HistoryTap::ToggleYear),
            (HistoryMode::Views, Action::Previous) => self.view.previous().map(HistoryTap::View),
            (HistoryMode::Views, Action::Next) => self.view.next().map(HistoryTap::View),
            (HistoryMode::Views, Action::Activate) if !touch_first && self.can_enter_dates() => {
                self.mode = HistoryMode::Dates;
                return HistoryDispatch::Repaint;
            }
            _ => None,
        };
        if command.is_some_and(|cmd| self.apply(cmd, count)) {
            HistoryDispatch::Repaint
        } else { HistoryDispatch::Ignored }
    }
}

#[cfg(test)]
#[path = "reading_history_tests.rs"]
mod tests;
