// SPDX-License-Identifier: MIT
//! Retrospectives use the same trusted calendar dates as Insights. The chart and
//! its single observation are reduced together, before any book lookup.
#![forbid(unsafe_code)]

use super::{
    AccountingCheck, CivilDate, CoverageCounts, InsightCandidate, InsightScope,
    insights::{BaselinePlan, TOPIC_DAY_RECORD, TOPIC_VOLUME},
    stream::{MonthLoad, MonthStream, legacy_proof},
};
use crate::{
    reading_stats::{CrossInkHistory, FIRST_MONTH, MONTH_NONE, STREAK_SECONDS, StatsLedger, StatsMonth},
    stats_clock::days_in_month,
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
