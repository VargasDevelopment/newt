// SPDX-License-Identifier: MIT
//! Bounded O(1) monthly-archive accumulator for rebuilding a lost NWTS ledger.
use super::{
    FIRST_MONTH, LAST_MONTH, MONTH_NONE, StatsLedger, StatsMonth, StatsSeed, seed_ledger,
    valid_month,
};
use crate::stats_clock::days_in_month;

const MONTH_COUNT: usize = (LAST_MONTH - FIRST_MONTH) as usize + 1;
const SEEN_BYTES: usize = MONTH_COUNT.div_ceil(8);

/// Bounded O(1) accumulator for monthly archives rediscovered during
/// `seed_stats`. Owns deduplication, range selection, newest block, and total floors.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RecoveredArchives {
    oldest: u16,
    newest: StatsMonth,
    seconds: u64,
    pages: u64,
    seen: [u8; SEEN_BYTES],
}

impl Default for RecoveredArchives {
    fn default() -> Self {
        Self {
            oldest: MONTH_NONE,
            newest: StatsMonth::default(),
            seconds: 0,
            pages: 0,
            seen: [0; SEEN_BYTES],
        }
    }
}

impl RecoveredArchives {
    pub fn observe(&mut self, block: StatsMonth) {
        if !valid_month(block.month)
            || block.day_seconds[days_in_month(block.month)..]
                .iter()
                .any(|&v| v != 0)
        {
            return;
        }
        let index = usize::from(block.month - FIRST_MONTH);
        let mask = 1u8 << (index & 7);
        if self.seen[index >> 3] & mask != 0 {
            return;
        }
        self.seen[index >> 3] |= mask;
        let bucket_sum: u64 = block.bucket_seconds.iter().map(|&s| u64::from(s)).sum();
        let day_sum: u64 = block.day_seconds.iter().map(|&s| u64::from(s)).sum();
        self.seconds = self.seconds.saturating_add(bucket_sum.max(day_sum));
        self.pages = self.pages.saturating_add(u64::from(block.pages));
        if self.oldest == MONTH_NONE || block.month < self.oldest {
            self.oldest = block.month;
        }
        if block.month >= self.newest.month {
            self.newest = block;
        }
    }
}

pub fn seed_ledger_with_archives(seed: &StatsSeed, archives: &RecoveredArchives) -> StatsLedger {
    let mut floored = *seed;
    floored.milliseconds = floored
        .milliseconds
        .max(archives.seconds.saturating_mul(1000));
    floored.pages = floored.pages.max(archives.pages);
    let mut ledger = seed_ledger(&floored);
    if archives.oldest != MONTH_NONE {
        ledger.oldest = archives.oldest;
        ledger.newest = archives.newest.month;
        ledger.month = archives.newest;
    }
    ledger
}
