// SPDX-License-Identifier: MIT
//! Multi-device Stats sync: cells, the merge rules, fence packs and the
//! on-card lineage (NEWT-362). Pure and allocation-free. Only a device with
//! sync enabled runs any of it; with sync off nothing here is called.
//!
//! Every synced value is a cell: a cumulative counter that only grows. The
//! Hub holds shards of cells, each one origin's legacy, native or import
//! cells. One cell's merged value is
//! `max(legacy shards) + sum(native shards) + max(import shards)`:
//! - legacy is what a card held when its first origin started. Card copies
//!   made before sync share it, so it counts once (the max). Two copies read
//!   on the same cell before sync keep the larger side: a bounded under-count,
//!   never an over-count.
//! - native is an origin's own reading, the card minus its fence. Origins
//!   never share reading, so they add.
//! - import is a frozen foreign copy keyed by its source. A copy on several
//!   cards counts once and a newer re-import supersedes it.
//!
//! Hub writes are cell-wise max read-modify-writes ([`Shard::absorb`]), so a
//! stale copy that publishes late never lowers or doubles a value. Merged
//! values are a derived view and never enter local Stats records.
#![forbid(unsafe_code)]

#[path = "reading_stats_sync/fence.rs"]
pub mod fence;
#[path = "reading_stats_sync/lineage.rs"]
pub mod lineage;

use core::iter::Peekable;

use crate::reading_stats::{FIRST_MONTH, LAST_MONTH};
use crate::stats_clock::{STATS_FIRST_DAY, STATS_LAST_DAY};

/// One card history's identity: random, never zero.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Origin([u8; 16]);

impl Origin {
    pub fn new(bytes: [u8; 16]) -> Option<Self> {
        (bytes != [0; 16]).then_some(Self(bytes))
    }
    pub fn bytes(&self) -> &[u8; 16] {
        &self.0
    }
}

/// The device that started an origin, derived from its Hub device ID.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Creator([u8; 16]);

const CREATOR_DOMAIN: &[u8] = b"newt-stats-creator";
/// The Hub's device ID format is not fixed yet. 64 bytes bounds the stack
/// buffer and holds a UUID or a 256-bit hex token.
const MAX_DEVICE_ID: usize = 64;

impl Creator {
    pub fn new(bytes: [u8; 16]) -> Option<Self> {
        (bytes != [0; 16]).then_some(Self(bytes))
    }
    /// `SHA-256("newt-stats-creator" || device_id)[..16]`. The card then
    /// shows only a hash of the Hub device ID. None when the ID is empty or
    /// too long, or the SHA-256 provider fails.
    pub fn of_device(device_id: &[u8], sha256: impl FnOnce(&[u8], &mut [u8; 32]) -> bool) -> Option<Self> {
        if device_id.is_empty() || device_id.len() > MAX_DEVICE_ID {
            return None;
        }
        let mut input = [0; CREATOR_DOMAIN.len() + MAX_DEVICE_ID];
        let length = CREATOR_DOMAIN.len() + device_id.len();
        input[..CREATOR_DOMAIN.len()].copy_from_slice(CREATOR_DOMAIN);
        input[CREATOR_DOMAIN.len()..length].copy_from_slice(device_id);
        let mut digest = [0; 32];
        if !sha256(&input[..length], &mut digest) {
            return None;
        }
        let mut tag = [0; 16];
        tag.copy_from_slice(&digest[..16]);
        Self::new(tag)
    }
    pub fn bytes(&self) -> &[u8; 16] {
        &self.0
    }
}

/// What a cell counts. The wire value is the discriminant.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
#[repr(u8)]
pub enum Kind {
    /// Seconds read in one book on one trusted civil day.
    DaySeconds = 1,
    /// A book's lifetime seconds, dated or not. Day cells break part of it
    /// down by day and are never added to it, so a residual that one device
    /// can shrink never has to be published.
    BookSeconds = 2,
    /// Forward page turns. A turn covers different text on each screen and
    /// layout, so turns from several devices add as turns and are never
    /// converted to pages. Reading time is the cross-device headline.
    ForwardPageTurns = 3,
    Sessions = 4,
    /// Seconds in a frozen import; the subject is the source's digest.
    ImportSeconds = 5,
    ImportPageTurns = 6,
    /// Library-level month cells from `sm`, keyed by month on the library
    /// subject (all zeros). A clock set back can fold into a past month, so
    /// fences snapshot them too.
    MonthPages = 7,
    /// A month's seconds in one of the four time-of-day buckets.
    MonthBucket0Seconds = 8,
    MonthBucket1Seconds = 9,
    MonthBucket2Seconds = 10,
    MonthBucket3Seconds = 11,
}

impl Kind {
    fn from_wire(byte: u8) -> Option<Self> {
        Some(match byte {
            1 => Self::DaySeconds,
            2 => Self::BookSeconds,
            3 => Self::ForwardPageTurns,
            4 => Self::Sessions,
            5 => Self::ImportSeconds,
            6 => Self::ImportPageTurns,
            7 => Self::MonthPages,
            8 => Self::MonthBucket0Seconds,
            9 => Self::MonthBucket1Seconds,
            10 => Self::MonthBucket2Seconds,
            11 => Self::MonthBucket3Seconds,
            _ => return None,
        })
    }

    /// Imports are frozen foreign copies: they publish to import shards and
    /// never enter a fence or an origin's native reading.
    pub fn is_import(self) -> bool {
        matches!(self, Self::ImportSeconds | Self::ImportPageTurns)
    }

    pub fn is_month(self) -> bool {
        matches!(
            self,
            Self::MonthPages
                | Self::MonthBucket0Seconds
                | Self::MonthBucket1Seconds
                | Self::MonthBucket2Seconds
                | Self::MonthBucket3Seconds
        )
    }
}

/// A cell's identity: a book (or import source) digest prefix, a kind and,
/// for [`Kind::DaySeconds`], a trusted day, or for a month kind, a month on
/// the library subject. Keys order by subject, kind then day; fence packs and
/// shards keep that order.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct CellKey {
    subject: [u8; 16],
    kind: Kind,
    /// The day, the month for a month kind, or zero.
    day: u16,
}

impl CellKey {
    /// None when `day` is outside the trusted range for a dated kind, a
    /// month kind is not on the library subject or outside the trusted
    /// months, or `day` is not zero for any other kind.
    pub fn new(subject: [u8; 16], kind: Kind, day: u16) -> Option<Self> {
        let valid = match kind {
            Kind::DaySeconds => (STATS_FIRST_DAY..=STATS_LAST_DAY).contains(&day),
            _ if kind.is_month() => subject == [0; 16] && (FIRST_MONTH..=LAST_MONTH).contains(&day),
            _ => day == 0,
        };
        valid.then_some(Self { subject, kind, day })
    }
    pub fn subject(&self) -> &[u8; 16] {
        &self.subject
    }
    pub fn kind(&self) -> Kind {
        self.kind
    }
    pub fn day(&self) -> u16 {
        self.day
    }
}

/// Which merge rule a Hub shard's cells follow.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Class {
    Legacy,
    Native,
    Import,
}

/// One cell's merged value, folded over every shard that holds it.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CellTotal {
    legacy: u32,
    native: u32,
    imported: u32,
}

impl CellTotal {
    /// The Hub page codec checks that import kinds arrive only in import
    /// shards; this keeps only the arithmetic.
    pub fn add(&mut self, class: Class, value: u32) {
        match class {
            Class::Legacy => self.legacy = self.legacy.max(value),
            Class::Native => self.native = self.native.saturating_add(value),
            Class::Import => self.imported = self.imported.max(value),
        }
    }
    pub fn total(&self) -> u32 {
        self.legacy.saturating_add(self.native).saturating_add(self.imported)
    }
}

/// A shard is full; the transport splits it before it publishes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ShardFull;

/// One origin's cells of one class, ascending by key, merged cell-wise
/// before a Hub record's compare-and-swap. The Hub page codec decides how
/// shards split into on-wire pages; this keeps only the merge rule.
#[derive(Clone, Debug)]
pub struct Shard<const N: usize> {
    cells: [(CellKey, u32); N],
    len: usize,
}

const EMPTY_CELL: (CellKey, u32) = (CellKey { subject: [0; 16], kind: Kind::DaySeconds, day: 0 }, 0);

impl<const N: usize> Default for Shard<N> {
    fn default() -> Self {
        Self { cells: [EMPTY_CELL; N], len: 0 }
    }
}

impl<const N: usize> Shard<N> {
    pub fn cells(&self) -> &[(CellKey, u32)] {
        &self.cells[..self.len]
    }
    pub fn get(&self, key: &CellKey) -> u32 {
        let cells = self.cells();
        cells.binary_search_by(|(k, _)| k.cmp(key)).map_or(0, |at| cells[at].1)
    }
    /// Cell-wise max, never last-writer-wins: any holder of an origin's
    /// state may publish it, so a stale or repeated publish must not lower
    /// or double what another holder published.
    pub fn absorb(&mut self, key: CellKey, value: u32) -> Result<(), ShardFull> {
        match self.cells().binary_search_by(|(k, _)| k.cmp(&key)) {
            Ok(at) => {
                let stored = &mut self.cells[at].1;
                *stored = (*stored).max(value);
                Ok(())
            }
            Err(_) if value == 0 => Ok(()),
            Err(_) if self.len == N => Err(ShardFull),
            Err(at) => {
                self.cells.copy_within(at..self.len, at + 1);
                self.cells[at] = (key, value);
                self.len += 1;
                Ok(())
            }
        }
    }
}

/// A cell stream that did not ascend strictly by key.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Unordered;

/// An origin's own reading on a card: each non-import local cell above its
/// fence. Both streams must ascend strictly by key (a verified fence pack
/// always does). A stream that does not yields `Err(Unordered)` once and
/// ends, because a missed fence would publish fenced history as new reading.
/// The fence's tail is checked once the local cells end, so the cells are
/// provisional until the iterator ends without an error (and the pack's
/// reader finishes).
pub fn native<L, F>(local: L, fence: F) -> Native<L::IntoIter, F::IntoIter>
where
    L: IntoIterator<Item = (CellKey, u32)>,
    F: IntoIterator<Item = (CellKey, u32)>,
{
    Native { local: local.into_iter(), fence: fence.into_iter().peekable(), last: None, fenced: None, done: false }
}

pub struct Native<L, F: Iterator> {
    local: L,
    fence: Peekable<F>,
    last: Option<CellKey>,
    fenced: Option<CellKey>,
    done: bool,
}

impl<L, F> Native<L, F>
where
    F: Iterator<Item = (CellKey, u32)>,
{
    /// The fence value at `key`, passing smaller fence cells. A fence cell
    /// above `key` stays for a later key.
    fn fence_at(&mut self, key: &CellKey) -> Result<u32, Unordered> {
        while let Some((at, value)) = self.fence.next_if(|(at, _)| at <= key) {
            if self.fenced.is_some_and(|previous| previous >= at) {
                return Err(Unordered);
            }
            self.fenced = Some(at);
            if at == *key {
                return Ok(value);
            }
        }
        Ok(0)
    }

    /// Checks the fence cells no local cell reached.
    fn drain(&mut self) -> Result<(), Unordered> {
        for (at, _) in self.fence.by_ref() {
            if self.fenced.is_some_and(|previous| previous >= at) {
                return Err(Unordered);
            }
            self.fenced = Some(at);
        }
        Ok(())
    }
}

impl<L, F> Iterator for Native<L, F>
where
    L: Iterator<Item = (CellKey, u32)>,
    F: Iterator<Item = (CellKey, u32)>,
{
    type Item = Result<(CellKey, u32), Unordered>;

    fn next(&mut self) -> Option<Self::Item> {
        while !self.done {
            let Some((key, value)) = self.local.next() else {
                self.done = true;
                return self.drain().err().map(Err);
            };
            let fenced = if self.last.is_some_and(|previous| previous >= key) {
                Err(Unordered)
            } else {
                self.fence_at(&key)
            };
            self.last = Some(key);
            match fenced {
                Err(error) => {
                    self.done = true;
                    return Some(Err(error));
                }
                Ok(_) if key.kind.is_import() => {}
                Ok(fence) if value > fence => return Some(Ok((key, value - fence))),
                Ok(_) => {}
            }
        }
        None
    }
}
