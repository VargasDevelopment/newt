// SPDX-License-Identifier: MIT
//! Reading history foundation: checked civil dates, reversible bounded window
//! cursor, and visit-local state. Query and coverage live in `query.rs`.
#![forbid(unsafe_code)]

mod coverage;
mod days;
mod query;
pub use coverage::*;
pub use days::*;
pub use query::*;

use crate::{
    app::Action,
    reading_stats::{DAY_UNSET, FIRST_DAY, FIRST_MONTH, LAST_DAY, LAST_MONTH},
    stats_clock::{StatsClock, days_from_civil, days_in_month, stats_date},
    stats_graph_data::STATS_GRAPH_MAX_DAYS,
};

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

    pub fn first_of_month(month: u16) -> Option<Self> {
        if !(FIRST_MONTH..=LAST_MONTH).contains(&month) { return None; }
        Self::from_ymd(month / 12, (month % 12 + 1) as u8, 1)
    }

    pub fn last_of_month(month: u16) -> Option<Self> {
        Self::first_of_month(month)?.checked_add_days((days_in_month(month) - 1) as i32)
    }

    #[inline]
    pub const fn day(self) -> u16 { self.day }

    pub fn ymd(self) -> (u16, u8, u8) {
        let d = stats_date(self.day);
        (d.year, d.month, d.day)
    }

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

/// Phase 1C views exposed on the dedicated Reading history page, in spec
/// Section 2 reading order: `Days ↔ All time (landing) ↔ Time of day`.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum HistoryView {
    Days,
    #[default]
    AllTime,
    TimeOfDay,
}

impl HistoryView {
    pub const ALL: [Self; 3] = [Self::Days, Self::AllTime, Self::TimeOfDay];

    pub const fn previous(self) -> Option<Self> {
        match self {
            Self::Days => None,
            Self::AllTime => Some(Self::Days),
            Self::TimeOfDay => Some(Self::AllTime),
        }
    }

    pub const fn next(self) -> Option<Self> {
        match self {
            Self::Days => Some(Self::AllTime),
            Self::AllTime => Some(Self::TimeOfDay),
            Self::TimeOfDay => None,
        }
    }
}

/// Navigation mode on X3: ordinary view browsing vs bounded date stepping.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum HistoryMode {
    #[default]
    Views,
    Dates,
}

/// Typed touch command emitted by the A4 Reading history lower navigation bar.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HistoryTap {
    View(HistoryView),
    Earlier,
    Later,
}

impl HistoryTap {
    pub const fn index(self) -> u8 {
        match self {
            Self::View(HistoryView::AllTime) => 0,
            Self::View(HistoryView::Days) => 1,
            Self::View(HistoryView::TimeOfDay) => 2,
            Self::Earlier => 3,
            Self::Later => 4,
        }
    }

    pub const fn from_index(index: u8) -> Option<Self> {
        match index {
            0 => Some(Self::View(HistoryView::AllTime)),
            1 => Some(Self::View(HistoryView::Days)),
            2 => Some(Self::View(HistoryView::TimeOfDay)),
            3 => Some(Self::Earlier),
            4 => Some(Self::Later),
            _ => None,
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

/// Reversible bounded Days cursor: starting end date + signed window index (`<= 0`).
/// Never wraps; clamps at the first window intersecting `oldest` and at `anchor_end`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct DaysWindowAnchor {
    anchor_end: u16,
    window_index: i16,
}

impl DaysWindowAnchor {
    pub const fn new(anchor_end: Option<CivilDate>) -> Self {
        Self {
            anchor_end: match anchor_end { Some(d) => d.day(), None => DAY_UNSET },
            window_index: 0,
        }
    }

    #[inline]
    pub const fn anchor_end(self) -> Option<CivilDate> { CivilDate::from_day(self.anchor_end) }

    #[inline]
    pub const fn window_index(self) -> i16 { self.window_index }

    /// Resolve the clamped window for `oldest` and `count` (`1..=42`).
    /// Shortens the leading edge if the step would extend before `CivilDate::MIN`.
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
        let clamped_index = self.window_index.clamp(min_index, 0);
        let shift = u32::from(clamped_index.unsigned_abs()).saturating_mul(u32::from(count));
        let end_day = u32::from(anchor.day()).checked_sub(shift)?;
        let end = u16::try_from(end_day).ok().and_then(CivilDate::from_day)?;
        let available = u32::from(end.day() - FIRST_DAY) + 1;
        Some(DaysWindow {
            end,
            count: u32::from(count).min(available) as u8,
            has_earlier: clamped_index > min_index,
            has_later: clamped_index < 0,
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
        self.window_index = current.clamped_index.saturating_add(1).min(0);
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
const FLAG_READY: u8 = 1 << 1;
const FLAG_CAN_EARLIER: u8 = 1 << 2;
const FLAG_CAN_LATER: u8 = 1 << 3;
const FLAG_TAP_APPLIED: u8 = 1 << 4;
const FLAG_FUTURE_SEEN: u8 = 1 << 5;

/// Visit-local Reading history state. Never persisted; zeroed on visit exit.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HistoryVisit {
    pub view: HistoryView,
    pub mode: HistoryMode,
    flags: u8,
    pub bar_clock: [u8; 5],
    pub clock: StatsClock,
    pub anchor: DaysWindowAnchor,
    oldest_day: u16,
    snapshot_rev: u32,
}

impl Default for HistoryVisit {
    fn default() -> Self {
        Self {
            view: HistoryView::AllTime,
            mode: HistoryMode::Views,
            flags: 0,
            bar_clock: *b"--:--",
            clock: StatsClock::default(),
            anchor: DaysWindowAnchor::default(),
            oldest_day: DAY_UNSET,
            snapshot_rev: 0,
        }
    }
}

impl HistoryVisit {
    pub fn reset(&mut self) { *self = Self::default(); }

    #[inline]
    pub const fn ready(&self) -> bool { self.flags & FLAG_READY != 0 }
    #[inline]
    pub const fn clock_observed(&self) -> bool { self.flags & FLAG_CLOCK_OBSERVED != 0 }
    #[inline]
    pub const fn can_step_earlier(&self) -> bool { self.flags & FLAG_CAN_EARLIER != 0 }
    #[inline]
    pub const fn can_step_later(&self) -> bool { self.flags & FLAG_CAN_LATER != 0 }
    #[inline]
    pub const fn can_enter_dates(&self) -> bool {
        self.ready() && matches!(self.view, HistoryView::Days)
            && (self.can_step_earlier() || self.can_step_later())
    }
    #[inline]
    pub const fn oldest(&self) -> Option<CivilDate> { CivilDate::from_day(self.oldest_day) }
    #[inline]
    pub const fn snapshot_rev(&self) -> u32 { self.snapshot_rev }
    #[inline]
    pub const fn future_activity_seen(&self) -> bool { self.flags & FLAG_FUTURE_SEEN != 0 }

    pub fn note_future_activity(&mut self, seen: bool) {
        if seen { self.set_flag(FLAG_FUTURE_SEEN, true); }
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
            self.bar_clock = text;
            self.set_flag(FLAG_CLOCK_OBSERVED, true);
        }
        (self.clock, self.bar_clock)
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
    pub fn observe_snapshot(
        &mut self, revision: u32, ready: bool, anchor_end: Option<CivilDate>,
        oldest: Option<CivilDate>, count: u8,
    ) {
        self.set_flag(FLAG_READY, ready);
        if !ready || revision != self.snapshot_rev {
            self.snapshot_rev = if ready { revision } else { 0 };
            self.anchor = DaysWindowAnchor::new(if ready { anchor_end } else { None });
            self.oldest_day = if ready { oldest.map_or(DAY_UNSET, CivilDate::day) } else { DAY_UNSET };
            self.mode = HistoryMode::Views;
            self.set_flag(FLAG_FUTURE_SEEN, false);
        } else {
            if self.anchor.anchor_end().is_none() && anchor_end.is_some() {
                self.anchor = DaysWindowAnchor::new(anchor_end);
            }
            if oldest.is_some() {
                self.oldest_day = oldest.map_or(DAY_UNSET, CivilDate::day);
            }
        }
        self.sync_step_bounds(count);
    }

    fn sync_step_bounds(&mut self, count: u8) {
        if self.ready() && self.view == HistoryView::Days {
            if let Some(window) = self.anchor.resolve(self.oldest(), count) {
                self.anchor.window_index = window.clamped_index;
                self.set_flag(FLAG_CAN_EARLIER, window.has_earlier);
                self.set_flag(FLAG_CAN_LATER, window.has_later);
            } else {
                self.set_flag(FLAG_CAN_EARLIER, false);
                self.set_flag(FLAG_CAN_LATER, false);
            }
        } else {
            self.set_flag(FLAG_CAN_EARLIER, false);
            self.set_flag(FLAG_CAN_LATER, false);
        }
        if !self.can_enter_dates() { self.mode = HistoryMode::Views; }
    }

    /// Apply a typed A4 touch control directly, before the paired `Action::Activate`.
    pub fn select_tap(&mut self, index: u8, count: u8) -> bool {
        if !self.ready() { return false; }
        let Some(tap) = HistoryTap::from_index(index) else { return false; };
        let changed = match tap {
            HistoryTap::View(next) if next != self.view => {
                self.view = next;
                self.mode = HistoryMode::Views;
                true
            }
            HistoryTap::Earlier if self.view == HistoryView::Days => {
                self.anchor.step_earlier(self.oldest(), count)
            }
            HistoryTap::Later if self.view == HistoryView::Days => {
                self.anchor.step_later(self.oldest(), count)
            }
            _ => false,
        };
        if changed {
            self.sync_step_bounds(count);
            self.set_flag(FLAG_TAP_APPLIED, true);
        }
        changed
    }

    /// Dispatch a logical action on `Screen::Stats`.
    pub fn dispatch(&mut self, action: Action, touch_first: bool, count: u8) -> HistoryDispatch {
        let tap_applied = self.flags & FLAG_TAP_APPLIED != 0;
        self.set_flag(FLAG_TAP_APPLIED, false);
        match action {
            Action::Sleep => { self.reset(); return HistoryDispatch::Sleep; }
            Action::Back => {
                if self.mode == HistoryMode::Dates {
                    self.mode = HistoryMode::Views;
                    return HistoryDispatch::Repaint;
                }
                self.reset();
                return HistoryDispatch::LeaveToHome;
            }
            Action::Activate if touch_first && tap_applied => return HistoryDispatch::Repaint,
            _ => {}
        }
        if !self.ready() { return HistoryDispatch::Ignored; }
        if self.mode == HistoryMode::Dates {
            let moved = match action {
                Action::Previous => self.anchor.step_earlier(self.oldest(), count),
                Action::Next => self.anchor.step_later(self.oldest(), count),
                _ => false,
            };
            if moved {
                self.sync_step_bounds(count);
                return HistoryDispatch::Repaint;
            }
            return HistoryDispatch::Ignored;
        }
        match action {
            Action::Previous => {
                let Some(prev) = self.view.previous() else { return HistoryDispatch::Ignored; };
                self.view = prev;
                self.sync_step_bounds(count);
                HistoryDispatch::Repaint
            }
            Action::Next => {
                let Some(next) = self.view.next() else { return HistoryDispatch::Ignored; };
                self.view = next;
                self.sync_step_bounds(count);
                HistoryDispatch::Repaint
            }
            Action::Activate if !touch_first && self.can_enter_dates() => {
                self.mode = HistoryMode::Dates;
                HistoryDispatch::Repaint
            }
            _ => HistoryDispatch::Ignored,
        }
    }
}

#[cfg(test)]
#[path = "reading_history_tests.rs"]
mod tests;
