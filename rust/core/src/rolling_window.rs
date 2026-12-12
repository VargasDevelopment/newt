// SPDX-License-Identifier: MIT
//! Zero-day-honest `no_std` rolling window helper for daily reading activity.
//!
//! A measured zero (`Some(0)`) is a valid observation that advances the window and
//! participates in the fixed-denominator mean. An absent or untrusted day (`None`)
//! resets the run completely and never bridges gaps or substitutes zero.

/// Maximum rolling window width supported in fixed-size storage.
pub const MAX_ROLLING_DAYS: usize = 14;

/// Supported calendar-day rolling window widths.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum RollingSpan {
    Days7 = 7,
    Days14 = 14,
}

impl RollingSpan {
    /// Returns the fixed calendar-day denominator (`7` or `14`).
    #[inline]
    pub const fn days(self) -> u8 {
        self as u8
    }

    /// Converts a day count into a supported rolling span, rejecting unsupported widths.
    #[inline]
    pub const fn from_days(days: u8) -> Option<Self> {
        match days {
            7 => Some(Self::Days7),
            14 => Some(Self::Days14),
            _ => None,
        }
    }
}

/// Exact rolling-window numerator and fixed calendar-day denominator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RollingAverage {
    numerator_seconds: u32,
    span: RollingSpan,
}

impl RollingAverage {
    /// Exact sum of confirmed daily seconds across the full window (max `14 * 65,535 = 917,490`).
    #[inline]
    pub const fn numerator_seconds(self) -> u32 {
        self.numerator_seconds
    }

    /// Fixed calendar-day span (`Days7` or `Days14`).
    #[inline]
    pub const fn span(self) -> RollingSpan {
        self.span
    }

    /// Fixed calendar-day denominator (`7` or `14`).
    #[inline]
    pub const fn days(self) -> u8 {
        self.span.days()
    }

    /// Floor integer mean in seconds per calendar day (`numerator / days`).
    #[inline]
    pub const fn mean_seconds_floor(self) -> u32 {
        self.numerator_seconds / (self.span.days() as u32)
    }

    /// Half-up rounded integer mean in seconds per calendar day.
    #[inline]
    pub const fn mean_seconds_rounded(self) -> u32 {
        let d = self.span.days() as u32;
        (self.numerator_seconds + (d / 2)) / d
    }

    /// Floor integer mean in whole minutes per calendar day (`numerator / (60 * days)`).
    #[inline]
    pub const fn mean_minutes_floor(self) -> u32 {
        self.numerator_seconds / (60 * self.span.days() as u32)
    }

    /// Half-up rounded integer mean in whole minutes per calendar day.
    #[inline]
    pub const fn mean_minutes_rounded(self) -> u32 {
        let denom = 60 * (self.span.days() as u32);
        (self.numerator_seconds + (denom / 2)) / denom
    }
}

/// Fixed-size (`36 B`) `no_std` rolling sum over 7 or 14 consecutive trusted calendar days.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RollingWindow {
    ring: [u16; MAX_ROLLING_DAYS],
    sum: u32,
    span: RollingSpan,
    used: u8,
    cursor: u8,
}

impl RollingWindow {
    /// Creates an empty rolling window for the given `span` (`Days7` or `Days14`).
    pub const fn new(span: RollingSpan) -> Self {
        Self {
            ring: [0; MAX_ROLLING_DAYS],
            sum: 0,
            span,
            used: 0,
            cursor: 0,
        }
    }

    /// Clears accumulated samples while preserving the configured [`RollingSpan`].
    pub fn reset(&mut self) {
        *self = Self::new(self.span);
    }

    /// Switches the rolling span (`Days7` or `Days14`) and resets all accumulated samples.
    pub fn reconfigure(&mut self, span: RollingSpan) {
        *self = Self::new(span);
    }

    /// Returns the configured [`RollingSpan`].
    #[inline]
    pub const fn span(&self) -> RollingSpan {
        self.span
    }

    /// Returns the fixed calendar-day denominator (`7` or `14`).
    #[inline]
    pub const fn window_days(&self) -> u8 {
        self.span.days()
    }

    /// Returns the number of consecutive trusted days currently buffered (`0..=window_days`).
    #[inline]
    pub const fn filled_days(&self) -> u8 {
        self.used
    }

    /// Returns whether all `window_days` consecutive slots hold trusted observations.
    #[inline]
    pub const fn is_ready(&self) -> bool {
        self.used == self.span.days()
    }

    /// Returns the exact rolling average when the window is full, or `None` while warming up.
    #[inline]
    pub const fn current(&self) -> Option<RollingAverage> {
        if self.used == self.span.days() {
            Some(RollingAverage {
                numerator_seconds: self.sum,
                span: self.span,
            })
        } else {
            None
        }
    }

    /// Pushes one calendar day's observation in chronological order.
    ///
    /// - `Some(seconds)` (including `Some(0)` and `1..=59` sub-minute days) evicts the
    ///   oldest slot, inserts `seconds`, and returns `Some(RollingAverage)` once
    ///   `window_days` consecutive trusted days are present.
    /// - `None` (missing, unavailable, or untrusted day) resets the window and returns `None`.
    pub fn push(&mut self, seconds: Option<u16>) -> Option<RollingAverage> {
        let Some(value) = seconds else {
            self.reset();
            return None;
        };
        let n = self.span.days();
        let Some(cell) = self.ring.get_mut(self.cursor as usize) else {
            self.reset();
            return None;
        };
        // Ring slots start at 0, so subtracting before inserting is exact both during warm-up
        // and once full. Max sum is 14 * 65,535 = 917,490 << u32::MAX.
        self.sum = self.sum - u32::from(*cell) + u32::from(value);
        *cell = value;
        self.cursor += 1;
        if self.cursor == n {
            self.cursor = 0;
        }
        if self.used < n {
            self.used += 1;
        }
        self.current()
    }
}
