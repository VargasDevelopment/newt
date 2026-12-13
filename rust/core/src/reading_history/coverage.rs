// SPDX-License-Identifier: MIT
//! Coverage classification and snapshot revision primitives (evaluated before zero substitution).
#![forbid(unsafe_code)]

use crate::{
    crossink_stats::CrossInkStatus,
    reading_stats::{CrossInkHistory, MONTH_NONE, StatsLedger},
    reading_stats_service::StatsResult,
    reading_stats_store::StatsLoad,
};

/// Outcome of checking loaded monthly buckets against the ledger's lifetime total.
/// Separates full-ledger verification (`Verified`), failed reconciliation / observed fault
/// (`Disproved`, including legitimate undated reading residuals), and bounded slices (`Unknown`).
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum AccountingCheck {
    #[default]
    Unknown,
    Verified,
    Disproved,
}

/// Monthly archive or import load outcome preserved BEFORE any zero substitution.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ArchiveStatus {
    Loaded,
    #[default]
    Absent,
    Corrupt,
    Unsupported,
    Unavailable,
}

impl ArchiveStatus {
    #[inline]
    pub const fn is_error(self) -> bool {
        matches!(self, Self::Corrupt | Self::Unsupported | Self::Unavailable)
    }
}

impl From<StatsLoad> for ArchiveStatus {
    fn from(load: StatsLoad) -> Self {
        match load {
            StatsLoad::Loaded => Self::Loaded,
            StatsLoad::Absent => Self::Absent,
            StatsLoad::Corrupt => Self::Corrupt,
            StatsLoad::Unsupported => Self::Unsupported,
            StatsLoad::Unavailable => Self::Unavailable,
        }
    }
}

/// Per-day evidence evaluated BEFORE any arithmetic or bar rendering.
/// Kept 1 byte wide (`#[repr(u8)]`); exact seconds live in `StatsDaysGraph::seconds`.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum DayEvidence {
    VerifiedZero,
    Measured,
    Imported,
    #[default]
    PreStart,
    AbsentArchive,
    UnreadableArchive,
    NewerArchive,
    OutsideDomain,
}

/// Classify a ledger load for read-only Reading history without conflating
/// a corrupt ledger with an unseeded/counting state.
pub const fn classify_ledger_load(load: StatsLoad) -> StatsResult {
    match load {
        StatsLoad::Loaded => StatsResult::Done,
        StatsLoad::Absent => StatsResult::Unseeded,
        StatsLoad::Unsupported => StatsResult::Unsupported,
        StatsLoad::Corrupt | StatsLoad::Unavailable => StatsResult::Unavailable,
    }
}

/// Classify a CrossInk global copy load, preserving stored `Unrecoverable` and
/// `Newer` statuses instead of collapsing them into `Absent`.
pub const fn classify_cross_ink_load(load: StatsLoad, status: CrossInkStatus) -> ArchiveStatus {
    match load {
        StatsLoad::Loaded => match status {
            CrossInkStatus::Imported => ArchiveStatus::Loaded,
            CrossInkStatus::Unrecoverable => ArchiveStatus::Corrupt,
            CrossInkStatus::Newer => ArchiveStatus::Unsupported,
        },
        StatsLoad::Absent => ArchiveStatus::Absent,
        StatsLoad::Corrupt => ArchiveStatus::Corrupt,
        StatsLoad::Unsupported => ArchiveStatus::Unsupported,
        StatsLoad::Unavailable => ArchiveStatus::Unavailable,
    }
}

impl DayEvidence {
    #[inline]
    pub const fn is_missing_or_damaged(self) -> bool {
        matches!(self, Self::AbsentArchive | Self::UnreadableArchive | Self::NewerArchive)
    }

    #[inline]
    pub const fn is_native_covered(self) -> bool {
        matches!(self, Self::VerifiedZero | Self::Measured)
    }

    #[inline]
    pub const fn is_covered(self) -> bool {
        matches!(self, Self::VerifiedZero | Self::Measured | Self::Imported)
    }
}

/// Aggregate month-level coverage facts for a single query pass.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CoverageCounts {
    pub loaded_months: u16,
    pub absent_months: u16,
    pub corrupt_months: u16,
    pub unreadable_months: u16,
    pub newer_months: u16,
    pub first_missing_month: u16,
    pub first_unreadable_month: u16,
}

impl CoverageCounts {
    #[inline(never)]
    pub fn record(&mut self, month: u16, status: ArchiveStatus) {
        match status {
            ArchiveStatus::Loaded => self.loaded_months = self.loaded_months.saturating_add(1),
            ArchiveStatus::Absent => {
                self.absent_months = self.absent_months.saturating_add(1);
                if self.first_missing_month == MONTH_NONE || month < self.first_missing_month {
                    self.first_missing_month = month;
                }
            }
            ArchiveStatus::Corrupt => {
                self.corrupt_months = self.corrupt_months.saturating_add(1);
                self.note_unreadable(month);
            }
            ArchiveStatus::Unavailable => {
                self.unreadable_months = self.unreadable_months.saturating_add(1);
                self.note_unreadable(month);
            }
            ArchiveStatus::Unsupported => {
                self.newer_months = self.newer_months.saturating_add(1);
                self.note_unreadable(month);
            }
        }
    }

    fn note_unreadable(&mut self, month: u16) {
        if self.first_unreadable_month == MONTH_NONE || month < self.first_unreadable_month {
            self.first_unreadable_month = month;
        }
    }

    #[inline]
    pub const fn has_errors(&self) -> bool {
        self.corrupt_months != 0 || self.unreadable_months != 0 || self.newer_months != 0
    }

    #[inline]
    pub const fn is_complete(&self) -> bool { self.absent_months == 0 && !self.has_errors() }
}

#[inline(never)]
fn fnv_u32(hash: &mut u32, v: u32) {
    for b in v.to_le_bytes() {
        *hash ^= u32::from(b);
        *hash = hash.wrapping_mul(16777619);
    }
}

/// Deterministic non-zero snapshot revision for one loaded ledger + import state.
pub fn snapshot_revision(
    ledger: &StatsLedger,
    cross_ink: Option<&CrossInkHistory>,
    import_status: ArchiveStatus,
) -> u32 {
    let mut hash = 2166136261u32;
    fnv_u32(&mut hash, ledger.total_seconds());
    fnv_u32(&mut hash, ledger.total_pages());
    fnv_u32(&mut hash, ledger.total_sessions());
    fnv_u32(&mut hash, u32::from(ledger.books_finished()));
    fnv_u32(&mut hash, u32::from(ledger.oldest_month()));
    fnv_u32(&mut hash, u32::from(ledger.newest_month()));
    fnv_u32(&mut hash, u32::from(ledger.month().month));
    fnv_u32(&mut hash, ledger.month().pages);
    for &b in &ledger.month().bucket_seconds { fnv_u32(&mut hash, b); }
    for &d in &ledger.month().day_seconds { fnv_u32(&mut hash, u32::from(d)); }
    for word in ledger.lease_digest().as_chunks::<4>().0 {
        fnv_u32(&mut hash, u32::from_le_bytes(*word));
    }
    let f = ledger.lease_facts();
    for value in [f.first_day, f.last_day, f.end_day, f.manual_finish_day, f.start_permille, f.flags] {
        fnv_u32(&mut hash, value.into());
    }
    fnv_u32(&mut hash, import_status as u32);
    if let Some(cross) = cross_ink {
        fnv_u32(&mut hash, 1);
        fnv_u32(&mut hash, cross.seconds);
        fnv_u32(&mut hash, cross.pages);
        fnv_u32(&mut hash, cross.sessions);
        fnv_u32(&mut hash, cross.finished);
        fnv_u32(&mut hash, cross.newest_day);
    }
    if hash == 0 { 1 } else { hash }
}
