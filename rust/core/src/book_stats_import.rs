// SPDX-License-Identifier: MIT
//! CrossInk per-book statistics import (reader) and bounded read-only lookup (Book stats).
#![forbid(unsafe_code)]
use crate::book_days::{BOOK_IMPORT_CHECKED, BookDays, BookImported, cross_ink_book_totals};
use crate::book_days_store::{load_book_days, save_book_days, set_aside_book_days};
use crate::crossink_stats as ci;
use crate::reading_stats::StatsDigest;
use crate::reading_stats_once::Sha256;
use crate::reading_stats_service::{StatsResult, committed};
use crate::reading_stats_store::{StatsBackend, StatsLoad, StatsStore, load, valid_named_source};
use crate::stats_service_backend::NamespaceBackend;

/// Outcome of read-only CrossInk source lookup for one book.
/// Keeps genuine absence distinct from damaged, newer, unavailable, or cancelled
/// evidence until the caller chooses its UI state.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CrossInkLookup {
    Loaded,
    Corrupt,
    Unsupported,
    Unavailable,
    Cancelled,
}

/// Decode one listed `ci*` namespace and accumulate its totals (and optional
/// completion flag) when bound to `digest`. Preserves the underlying `StatsLoad`
/// classification so read-only lookup can distinguish corrupt/newer evidence
/// from absence without changing reader import policy.
#[inline(never)]
fn fold_cross_ink_source<B: StatsBackend>(
    store: &mut B,
    name: &str,
    digest: &StatsDigest,
    sha256: Sha256<'_>,
    out: &mut BookImported,
    mut completed: Option<&mut bool>,
) -> StatsLoad {
    let mut damaged = false;
    let loaded = load::<{ ci::SOURCE_RECORD_BYTES }>(
        store,
        name,
        ci::SOURCE_MAGIC,
        |bytes| valid_named_source(bytes, name, sha256),
        |bytes| {
            let Some(source) = ci::decode_cross_ink_source(bytes) else {
                damaged = true;
                return;
            };
            if source.binding != ci::CrossInkBinding::None && source.digest == *digest {
                if source.copy.status == ci::CrossInkStatus::Imported {
                    let payload = &source.copy.bytes[..usize::from(source.copy.size)];
                    cross_ink_book_totals(payload, out);
                    if let Some(done) = completed.as_deref_mut() {
                        *done |= ci::cross_ink_book_completed(payload);
                    }
                } else {
                    damaged = true;
                }
            }
        },
    );
    if loaded == StatsLoad::Loaded && damaged {
        StatsLoad::Corrupt
    } else {
        loaded
    }
}

/// Read-only bounded, cancellable sum of frozen CrossInk sources bound to `digest`.
/// Never writes to storage; checks `cancelled` on every listed directory entry and
/// rejects corrupt, newer, missing, or fewer-than-expected frozen sources rather
/// than reporting absence or partial totals.
#[inline(never)]
pub fn sum_book_cross_ink<B: NamespaceBackend>(
    store: &mut B,
    digest: &StatsDigest,
    expected_sources: u32,
    cancelled: &mut dyn FnMut() -> bool,
    sha256: Sha256<'_>,
    out: &mut BookImported,
    completed: &mut bool,
) -> CrossInkLookup {
    *out = BookImported::default();
    *completed = false;
    let mut stopped = false;
    let mut fault = None;
    let mut seen: u32 = 0;
    let mut check_cancel = || {
        if cancelled() {
            stopped = true;
            true
        } else {
            false
        }
    };
    let listed = store.for_each_namespace_cancellable("ci", &mut check_cancel, &mut |store, name| {
        match fold_cross_ink_source(store, name, digest, sha256, out, Some(completed)) {
            StatsLoad::Loaded => {
                seen = seen.saturating_add(1);
                true
            }
            StatsLoad::Unsupported => {
                fault = Some(CrossInkLookup::Unsupported);
                false
            }
            StatsLoad::Corrupt => {
                fault = Some(CrossInkLookup::Corrupt);
                false
            }
            StatsLoad::Absent | StatsLoad::Unavailable => {
                fault = Some(CrossInkLookup::Unavailable);
                false
            }
        }
    });
    if stopped {
        return CrossInkLookup::Cancelled;
    }
    if let Some(err) = fault {
        return err;
    }
    if !listed || seen < expected_sources {
        return CrossInkLookup::Unavailable;
    }
    CrossInkLookup::Loaded
}

/// Frozen sources bound to this book are summed once into its head. `wrote`
/// becomes true only after admission, including an attempted corrupt-head repair.
/// Preserves unbounded `for_each_namespace("ci", ...)` enumeration so large
/// `/Stats` directories never fail reader import.
#[inline(never)]
pub fn import_book_cross_ink<B: NamespaceBackend>(
    store: &mut B,
    digest: &StatsDigest,
    cancelled: &mut dyn FnMut() -> bool,
    sha256: Sha256<'_>,
    wrote: &mut bool,
) -> StatsResult {
    let mut stats = StatsStore::new(store);
    let mut days = BookDays::default();
    let loaded = load_book_days(&mut stats, digest, &mut days);
    if loaded == StatsLoad::Unavailable {
        return StatsResult::Unavailable;
    }
    if loaded == StatsLoad::Unsupported
        || (loaded == StatsLoad::Loaded && days.flags & BOOK_IMPORT_CHECKED != 0)
    {
        return StatsResult::Done;
    }
    let mut sum = BookImported::default();
    let mut stopped = false;
    let listed = stats.store().for_each_namespace("ci", &mut |store, name| {
        if cancelled() {
            stopped = true;
            return false;
        }
        fold_cross_ink_source(store, name, digest, sha256, &mut sum, None) != StatsLoad::Unavailable
    });
    if stopped {
        return StatsResult::Cancelled;
    }
    if !listed {
        return StatsResult::Unavailable;
    }
    let Some(effects) = StatsStore::<B>::begin_effects(Some(cancelled)) else {
        return StatsResult::Cancelled;
    };
    *wrote = true;
    if loaded == StatsLoad::Corrupt {
        if !set_aside_book_days(&effects, &mut stats, digest) {
            return StatsResult::Unavailable;
        }
        days = BookDays::default();
    }
    days.imported = sum;
    days.flags |= BOOK_IMPORT_CHECKED;
    committed(save_book_days(&effects, &mut stats, digest, &days))
}

/// Load classification of the frozen CrossInk import marker (`newt_import`),
/// populating `out` with its validated record when `StatsLoad::Loaded`.
#[inline(never)]
pub fn load_cross_ink_import_marker<B: StatsBackend>(
    store: &mut B,
    out: &mut ci::ImportRecord,
) -> StatsLoad {
    *out = ci::ImportRecord::default();
    let mut stats = StatsStore::new(store);
    load::<{ ci::IMPORT_RECORD_BYTES }>(
        stats.store(),
        "newt_import",
        ci::IMPORT_MAGIC,
        |bytes| ci::decode_import(bytes).is_some(),
        |bytes| {
            if let Some(record) = ci::decode_import(bytes) {
                *out = record;
            }
        },
    )
}

/// An earlier completed import lets a resumed reader sum frozen sources before Home.
pub fn cross_ink_import_frozen<B: StatsBackend>(store: &mut B) -> bool {
    let mut marker = ci::ImportRecord::default();
    load_cross_ink_import_marker(store, &mut marker) == StatsLoad::Loaded
}

#[cfg(test)]
#[path = "book_stats_import_tests.rs"]
mod tests;
