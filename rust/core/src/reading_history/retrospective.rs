// SPDX-License-Identifier: MIT
//! Retrospectives use the same trusted calendar dates as Insights. The chart and
//! its single observation are reduced together, before any book lookup.
#![forbid(unsafe_code)]

use super::{
    days_in_month,
    AccountingCheck, ArchiveStatus, BookRows, CivilDate, CoverageCounts, InsightCandidate, InsightScope,
    insights::{BaselinePlan, TOPIC_DAY_RECORD, TOPIC_VOLUME},
    stream::{MonthLoad, MonthStream, legacy_proof},
};
use crate::{
    reading_stats::{CrossInkHistory, FIRST_MONTH, MONTH_NONE, STREAK_SECONDS, StatsLedger, StatsMonth},
};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Retrospective {
    pub month: u16,
    pub annual: bool,
    pub in_progress: bool,
    pub clock_unset: bool,
    pub coverage: CoverageCounts,
    pub partial: bool,
    pub capped: bool,
    pub future_activity_seen: bool,
    pub inconsistent_totals: bool,
    pub accounting: AccountingCheck,
    pub seconds: u32,
    pub days_read: u16,
    pub lead: Option<InsightCandidate>,
    /// A month has at most 31 daily bars. A year uses the first twelve slots.
    values: [u32; 31],
    observed: u32,
    elapsed: u8,
    peak: Option<u8>,
}

const _: () = assert!(core::mem::size_of::<Retrospective>() <= 200);

impl Retrospective {
    pub fn slots(&self) -> usize {
        if self.annual { 12 } else { days_in_month(self.month) }
    }

    /// Only elapsed slots can be missing. Leave the rest of the axis blank.
    pub fn bars(&self) -> impl ExactSizeIterator<Item = Option<u32>> + '_ {
        self.values[..usize::from(self.elapsed)].iter().enumerate().map(|(i, &v)| {
            (self.observed & (1 << i) != 0).then_some(v)
        })
    }

    pub fn peak(&self) -> Option<usize> { self.peak.map(usize::from) }

    /// A single labelled bar is still an exact fact without enough coverage for a pattern.
    pub fn featured_bar(&self) -> Option<(usize, u32)> {
        let i = self.peak().or_else(|| self.values.iter().rposition(|&s| s > 0))?;
        Some((i, self.values[i]))
    }

    pub fn available(&self) -> bool {
        !self.future_activity_seen && !self.inconsistent_totals && self.observed != 0
    }

    /// Never single out a month that ties at the displayed minute precision.
    fn unique_peak(&self) -> Option<u8> {
        let mut best = 0;
        let mut index = None;
        for (i, &s) in self.values[..12].iter().enumerate() {
            let minutes = s / 60;
            if minutes > best {
                best = minutes;
                index = Some(i as u8);
            } else if minutes == best {
                index = None;
            }
        }
        index
    }
}

/// Monthly also visits its predecessor for the locked comparison. Annual visits
/// January through the last elapsed month. Neither query needs per-book records.
#[inline(never)]
pub fn query_retrospective_into(
    date: CivilDate, annual: bool, today: Option<CivilDate>, ledger: &StatsLedger,
    cross: Option<&CrossInkHistory>, reconciled: bool, load: MonthLoad<'_>, out: &mut Retrospective,
) {
    let key = date.month_key();
    let first = if annual { key - key % 12 } else { key };
    let last = today.map_or(ledger.newest_month(), CivilDate::month_key);
    let end = last.min(if annual { first + 11 } else { first });
    *out = Retrospective {
        month: key, annual, clock_unset: today.is_none(),
        in_progress: today.is_some() && (first..=end).contains(&last),
        ..Retrospective::default()
    };
    let (start, plan) = if annual {
        let scope = InsightScope::Year { focal_year: key / 12 };
        (first, BaselinePlan::lock_full(scope, today, MONTH_NONE))
    } else {
        ((first - 1).max(FIRST_MONTH), BaselinePlan::lock_month(key, today))
    };
    let (proof, all) = legacy_proof(ledger, start, end, reconciled);
    let mut stream = MonthStream::new(ledger, today, cross, proof, plan);
    let mut block = StatsMonth::default();
    for month in start..=end {
        let Some(m) = stream.visit(month, month >= first, load, &mut block) else { break };
        if month < first { continue; }
        let idx = usize::from(month - first);
        // For a loaded month the stream has already cut off unplaceable dates
        // after the last saved reading when there is no trusted clock.
        let elapsed = if m.trusted.is_empty() { m.elapsed } else { m.trusted.end };
        out.elapsed = if annual { idx + 1 } else { elapsed } as u8;
        out.partial |= m.trusted.len() != elapsed;
        for day in m.trusted {
            let s = block.day_seconds[day];
            let i = if annual { idx } else { day };
            out.observed |= 1 << i;
            out.values[i] += u32::from(s);
            out.seconds += u32::from(s);
            out.days_read += u16::from(s >= STREAK_SECONDS);
            out.capped |= s == u16::MAX;
        }
    }
    out.coverage = stream.coverage;
    out.future_activity_seen = stream.future_activity_seen;
    let topics = if annual { TOPIC_VOLUME } else { TOPIC_VOLUME | TOPIC_DAY_RECORD };
    let result = stream.finish(all, topics);
    out.accounting = result.accounting;
    out.inconsistent_totals = result.inconsistent_totals;
    if !out.partial && !out.capped && out.available() {
        out.lead = result.insights.lead;
        if stream.year_supported() {
            out.peak = out.unique_peak();
        }
    }
}

/// A bounded UTF-8 display line. The canvas applies the final pixel limit.
#[derive(Clone, Copy)]
pub struct BookLabel([u8; 128]);

impl BookLabel {
    pub fn text(&self) -> Option<&[u8]> {
        (self.0[0] != 0).then_some(&self.0)
    }

    pub fn set(&mut self, title: &[u8], author: &[u8]) {
        let mut used = 0;
        for part in [title, if author.is_empty() { b"" } else { " · ".as_bytes() }, author] {
            let n = part.len().min(self.0.len() - 1 - used);
            let n = core::str::from_utf8(&part[..n]).err().map_or(n, |e| e.valid_up_to());
            self.0[used..used + n].copy_from_slice(&part[..n]);
            used += n;
            if n != part.len() { break; }
        }
        self.0[used] = 0;
    }
}

impl Default for BookLabel {
    fn default() -> Self { Self([0; 128]) }
}

#[derive(Default)]
pub struct BookChart {
    pub month: u16,
    pub elapsed: u8,
    pub rows: BookRows,
    pub titles: [BookLabel; 3],
    pub partial: bool,
    /// Missing library months break the connecting line.
    pub library: [Option<u32>; 6],
}

impl BookChart {
    pub fn query(&mut self, key: u16, today: Option<CivilDate>, ledger: &StatsLedger, load: MonthLoad<'_>) {
        self.month = key;
        let Some(start) = CivilDate::first_of_month(key) else { return };
        let first = start.day();
        self.elapsed = today.map_or(days_in_month(key), |t| usize::from((t.day() + 1).saturating_sub(first)).min(days_in_month(key))) as u8;
        let mut block = StatsMonth::default();
        let mut remaining = ledger.total_seconds();
        for (i, slot) in self.library.iter_mut().enumerate() {
            let m = key - 5 + i as u16;
            if !(ledger.oldest_month()..=ledger.newest_month()).contains(&m)
                || super::query::load_verified_month_dyn(ledger, m, load, &mut block) != ArchiveStatus::Loaded
                || block.day_seconds.contains(&u16::MAX) { continue; }
            if m == key {
                if block.day_seconds[usize::from(self.elapsed)..].iter().any(|&s| s != 0) {
                    self.elapsed = 0;
                    return;
                }
                if today.is_none() && m == ledger.newest_month() {
                    self.elapsed = block.day_seconds.iter().rposition(|&s| s > 0).map_or(0, |i| i as u8 + 1);
                }
            }
            let seconds = block.day_seconds.iter().map(|&s| u32::from(s)).sum();
            let Some(rest) = remaining.checked_sub(seconds) else {
                self.library.fill(None);
                return;
            };
            remaining = rest;
            *slot = Some(seconds);
        }
    }
}
