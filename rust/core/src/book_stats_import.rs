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

pub(crate) enum CrossInkLookup {
    Loaded { imported: BookImported, completed: bool },
    Unavailable,
    Cancelled,
}

/// Both walks skip unusable sources. A missing, corrupt or newer record has
/// no trusted book binding, and a frozen Unrecoverable copy has no totals.
/// Only a storage failure stops the visitor.
#[inline(never)]
fn fold_cross_ink_source<B: StatsBackend>(
    store: &mut B,
    name: &str,
    digest: &StatsDigest,
    sha256: Sha256<'_>,
    out: &mut BookImported,
    completed: Option<&mut bool>,
) -> bool {
    load::<{ ci::SOURCE_RECORD_BYTES }>(
        store,
        name,
        ci::SOURCE_MAGIC,
        |bytes| valid_named_source(bytes, name, sha256),
        |bytes| {
            if let Some(source) = ci::decode_cross_ink_source(bytes)
                && source.copy.status == ci::CrossInkStatus::Imported
                && source.binding != ci::CrossInkBinding::None
                && source.digest == *digest
            {
                let payload = &source.copy.bytes[..usize::from(source.copy.size)];
                cross_ink_book_totals(payload, out);
                if let Some(done) = completed {
                    *done |= ci::cross_ink_book_completed(payload);
                }
            }
        },
    ) != StatsLoad::Unavailable
}

/// Book Details uses the bounded walk so even unrelated entries are cancellable.
#[inline(never)]
pub(crate) fn sum_book_cross_ink<B: NamespaceBackend>(
    store: &mut B,
    digest: &StatsDigest,
    cancelled: &mut dyn FnMut() -> bool,
    sha256: Sha256<'_>,
) -> CrossInkLookup {
    let mut imported = BookImported::default();
    let mut completed = false;
    let mut stopped = false;
    let mut check_cancel = || {
        stopped = cancelled();
        stopped
    };
    let listed = store.for_each_namespace_cancellable("ci", &mut check_cancel, &mut |store, name| {
        fold_cross_ink_source(store, name, digest, sha256, &mut imported, Some(&mut completed))
    });
    if stopped {
        CrossInkLookup::Cancelled
    } else if !listed {
        CrossInkLookup::Unavailable
    } else {
        CrossInkLookup::Loaded { imported, completed }
    }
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
        fold_cross_ink_source(store, name, digest, sha256, &mut sum, None)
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

/// The marker freezes the import. Its card-wide count cannot tell us
/// whether any missing source belonged to this book.
#[inline(never)]
pub(crate) fn load_cross_ink_import_marker<B: StatsBackend>(store: &mut B) -> StatsLoad {
    load::<{ ci::IMPORT_RECORD_BYTES }>(
        store,
        "newt_import",
        ci::IMPORT_MAGIC,
        |bytes| ci::decode_import(bytes).is_some(),
        |_| {},
    )
}

/// An earlier completed import lets a resumed reader sum frozen sources before Home.
pub fn cross_ink_import_frozen<B: StatsBackend>(store: &mut B) -> bool {
    load_cross_ink_import_marker(store) == StatsLoad::Loaded
}

#[cfg(test)]
#[path = "book_stats_import_tests.rs"]
mod tests;
