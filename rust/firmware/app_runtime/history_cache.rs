// SPDX-License-Identifier: MIT
//! Read-through storage for one mounted Reading history snapshot.
use newt_core::{
    reading_history::{ArchiveStatus, BookLabel, BookResult},
    reading_stats::{StatsLedger, StatsMonth, StatsState},
    reading_stats_store::{StatsBackend, StatsLoad, StatsStore},
};
use newt_sdk_heap::Fixed;

// Keep three calendar years (including both sides of Compare). A month
// with at most one reading day can usually stay inline. Keep every counter
// exact for busier months, falling back to the card on allocation failure.
const MONTHS: usize = 36;
enum Entry {
    Empty,
    Missing(u16, ArchiveStatus),
    Sparse { month: u16, pages: u16, buckets: [u16; 4], day: u8, seconds: u16 },
    Full(Fixed<StatsMonth>),
}

impl Entry {
    fn store(block: &StatsMonth) -> Self {
        let mut days = block.day_seconds.iter().enumerate().filter(|(_, s)| **s != 0);
        let (day, &seconds) = days.next().unwrap_or((0, &0));
        if days.next().is_none() && block.pages <= u16::MAX.into()
            && block.bucket_seconds.iter().all(|&s| s <= u16::MAX.into())
        {
            return Self::Sparse { month: block.month, day: day as u8, seconds,
                pages: block.pages as u16, buckets: block.bucket_seconds.map(|s| s as u16) };
        }
        Fixed::try_new(*block).map_or(Self::Empty, Self::Full)
    }

    fn read(&self, key: u16, out: &mut StatsMonth) -> Option<ArchiveStatus> {
        match self {
            Self::Missing(month, status) if *month == key => return Some(*status),
            Self::Full(block) if block.month == key => *out = **block,
            Self::Sparse { month, pages, buckets, day, seconds } if *month == key => {
                *out = StatsMonth { month: key, pages: u32::from(*pages),
                    bucket_seconds: buckets.map(u32::from), day_seconds: [0; 31] };
                out.day_seconds[usize::from(*day)] = *seconds;
            }
            _ => return None,
        }
        Some(ArchiveStatus::Loaded)
    }
}

// A first-use count has no dated archives. Share one allocation with
// the normal month cache until Home can persist the initial ledger.
enum Source {
    Counted(StatsLedger),
    Dated([Entry; MONTHS]),
}

pub struct Archives(Option<Fixed<Source>>);

impl Archives {
    // An archive or import read error cannot invalidate a first-use count
    // derived from the progress and book records on this same mount.
    pub fn clear_months(&mut self) {
        if matches!(self.0.as_deref(), Some(Source::Dated(_))) { self.0 = None; }
    }

    #[inline(never)]
    pub fn load<B: StatsBackend>(&mut self, stats: &mut StatsStore<'_, B>,
        month: u16, out: &mut StatsMonth,
    ) -> ArchiveStatus {
        let index = usize::from(month) % MONTHS;
        if let Some(Source::Dated(slots)) = self.0.as_deref()
            && let Some(status) = slots[index].read(month, out) {
            return status;
        }
        let status = ArchiveStatus::from(stats.load_month(month, out));
        if status == ArchiveStatus::Unavailable {
            self.clear_months();
        } else if let Some(Source::Dated(slots)) = self.0.as_deref_mut() {
            slots[index] = if status == ArchiveStatus::Loaded {
                Entry::store(out)
            } else {
                Entry::Missing(month, status)
            };
        }
        status
    }
}

pub struct BookDetails {
    pub result: BookResult,
    pub titles: [BookLabel; 3],
}

pub struct HistoryCache {
    pub mount: u16,
    pub books: Option<Fixed<BookDetails>>,
    pub months: Archives,
}

impl HistoryCache {
    #[inline(never)]
    pub fn start(mount: u16) -> Self {
        let months = Archives(Fixed::try_new_with(|| Source::Dated([const { Entry::Empty }; MONTHS])));
        Self { mount, books: None, months }
    }

    pub fn counted(mount: u16, ledger: StatsLedger) -> Option<Self> {
        let months = Archives(Some(Fixed::try_new(Source::Counted(ledger))?));
        Some(Self { mount, books: None, months })
    }

    pub fn use_count(&self, loaded: StatsLoad, state: &mut StatsState) -> bool {
        if loaded != StatsLoad::Absent { return false; }
        let Some(Source::Counted(ledger)) = self.months.0.as_deref() else { return false; };
        *state = StatsState::Seeded(*ledger);
        true
    }
}
