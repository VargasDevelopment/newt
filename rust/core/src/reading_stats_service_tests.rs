// SPDX-License-Identifier: MIT
//! Focused tests for monthly archive rediscovery on NWTS ledger loss or corruption.
extern crate alloc;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::durable::{Backend, BlobRead, DurableWrite, StorageOpen};
use crate::external_progress_store::ExternalProgressStore;
use crate::progress::Progress;
use crate::reading_stats::*;
use crate::reading_stats_service::*;
use crate::reading_stats_store::*;
use crate::sleep_stats::sleep_seconds_before;
use crate::stats_clock::stats_clock_for_day;
use crate::stats_service_backend::NamespaceBackend;
use crate::wire::{fnv1a, put32};

#[derive(Default)]
struct MemStore {
    spaces: BTreeMap<String, BTreeMap<String, Vec<u8>>>,
    order: Vec<String>,
    opens: BTreeMap<String, StorageOpen>,
    current: String,
    unavailable: bool,
    aside_fail: bool,
    asides: Vec<String>,
    listed: Vec<String>,
    writes: Vec<String>,
}

impl MemStore {
    fn put_raw(&mut self, ns: &str, key: &str, bytes: &[u8]) {
        if !self.order.iter().any(|s| s == ns) {
            self.order.push(ns.into());
        }
        self.spaces
            .entry(ns.into())
            .or_default()
            .insert(key.into(), bytes.to_vec());
    }

    fn put_month(&mut self, block: &StatsMonth) {
        let ns = stats_month_namespace(block.month);
        self.put_raw(ns.as_str(), "slot0", &encode_month(block, 1));
    }

    fn put_progress(&mut self, digest: &StatsDigest, ms: u64, pages: u32, sessions: u32) {
        let mut progress = Progress::default();
        progress.book = u64::from_le_bytes(digest[..8].try_into().unwrap());
        progress.active_milliseconds = ms;
        progress.forward_pages = pages;
        progress.qualified_sessions = sessions;
        let saved = ExternalProgressStore::new(self, Some(digest)).save(
            &mut progress,
            None,
            None,
            false,
            None,
        );
        assert_eq!(saved, crate::durable::Commit::Saved);
    }

    fn put_book(&mut self, digest: &StatsDigest, facts: &BookFacts) {
        let ns = stats_book_namespace(digest);
        self.put_raw(ns.as_str(), "slot0", &encode_book_facts(digest, facts, 1));
    }
}

impl Backend for MemStore {
    fn begin(&mut self, namespace: &str, readonly: bool) -> StorageOpen {
        self.current = namespace.into();
        if let Some(&forced) = self.opens.get(namespace) {
            return forced;
        }
        if self.unavailable {
            return StorageOpen::Failed;
        }
        if readonly && !self.spaces.contains_key(namespace) {
            return StorageOpen::Missing;
        }
        if !self.spaces.contains_key(namespace) {
            self.order.push(namespace.into());
            self.spaces.insert(namespace.into(), BTreeMap::new());
        }
        StorageOpen::Opened
    }
    fn end(&mut self) {}
    fn read_blob(&mut self, key: &str, output: &mut [u8]) -> BlobRead {
        let Some(bytes) = self.spaces.get(&self.current).and_then(|m| m.get(key)) else {
            return BlobRead::Missing;
        };
        let n = bytes.len().min(output.len());
        output[..n].copy_from_slice(&bytes[..n]);
        BlobRead::Present(bytes.len())
    }
    fn put_bytes(&mut self, _: DurableWrite, key: &str, bytes: &[u8]) -> usize {
        self.writes.push(self.current.clone());
        self.spaces
            .entry(self.current.clone())
            .or_default()
            .insert(key.into(), bytes.to_vec());
        bytes.len()
    }
    fn readback_durable(&self) -> bool {
        true
    }
}

impl StatsBackend for MemStore {
    fn reading_state_unavailable(&self) -> bool {
        self.unavailable
    }
    fn set_aside(&mut self, name: &str) -> bool {
        self.asides.push(name.into());
        if self.aside_fail {
            return false;
        }
        self.spaces.remove(name);
        true
    }
    fn repair_in_place(&mut self, name: &str, payload: &[u8]) -> bool {
        self.put_raw(name, "slot0", payload);
        true
    }
}

impl NamespaceBackend for MemStore {
    fn for_each_namespace(
        &mut self,
        prefix: &str,
        visitor: &mut dyn FnMut(&mut Self, &str) -> bool,
    ) -> bool {
        self.listed.push(prefix.into());
        let names = self.order.clone();
        for name in names {
            if name.starts_with(prefix) && self.spaces.contains_key(&name) && !visitor(self, &name) {
                return false;
            }
        }
        true
    }
}

fn month_block(month: u16, day: usize, seconds: u16, bucket: usize, pages: u32) -> StatsMonth {
    let mut block = empty_stats_month(month);
    block.day_seconds[day - 1] = seconds;
    block.bucket_seconds[bucket] = u32::from(seconds);
    block.pages = pages;
    block
}

fn sha_unused(_: &[u8], _: &mut StatsDigest) -> bool {
    false
}

#[test]
fn parse_stats_month_namespace_round_trips_and_rejects_invalid() {
    for month in FIRST_MONTH..=LAST_MONTH {
        let ns = stats_month_namespace(month);
        assert_eq!(parse_stats_month_namespace(ns.as_str()), Some(month));
    }
    for bad in [
        "",
        "sm",
        "sm202512",
        "sm210001",
        "sm202600",
        "sm202613",
        "sm20261a",
        "SM202601",
        "sm20261",
        "sm2026010",
        "sm202601.nrs",
        "sb0000000000001",
    ] {
        assert_eq!(parse_stats_month_namespace(bad), None, "{bad}");
    }
}

#[test]
fn recovered_archives_accumulator_enforces_decode_invariants() {
    let valid_block = month_block(FIRST_MONTH + 2, 5, 300, 1, 7);
    let mut archives = RecoveredArchives::default();
    archives.observe(valid_block);
    archives.observe(month_block(FIRST_MONTH, 1, 120, 0, 3));
    let ledger = seed_ledger_with_archives(&StatsSeed::default(), &archives);
    let encoded = encode_ledger(&ledger, 1);
    let mut state = StatsState::default();
    assert!(decode_ledger(&encoded, &mut state));
    assert_eq!(state.seeded(), Some(&ledger));
    assert_eq!(ledger.oldest_month(), FIRST_MONTH);
    assert_eq!(ledger.newest_month(), FIRST_MONTH + 2);
    assert_eq!(*ledger.month(), valid_block);
    assert_eq!((ledger.total_seconds(), ledger.total_pages()), (420, 10));

    // Invalid blocks (out-of-range month or impossible Feb 29) are ignored by observe()
    // so seed_ledger_with_archives always yields a decode_ledger-valid ledger.
    let mut bad_feb = empty_stats_month(FIRST_MONTH + 1); // Feb 2026 (28 days)
    bad_feb.day_seconds[28] = 60;
    let mut bad = RecoveredArchives::default();
    bad.observe(empty_stats_month(MONTH_NONE));
    bad.observe(empty_stats_month(FIRST_MONTH - 1));
    bad.observe(bad_feb);
    let fallback = seed_ledger_with_archives(&StatsSeed::default(), &bad);
    assert_eq!(fallback.oldest_month(), MONTH_NONE);
    assert_eq!(fallback.newest_month(), MONTH_NONE);
    assert_eq!(fallback.month().month, MONTH_NONE);
    assert!(decode_ledger(&encode_ledger(&fallback, 1), &mut state));
}

#[test]
fn read_only_count_saved_stats_never_scans_sm_archives() {
    let mut store = MemStore::default();
    let digest = [0x44; 32];
    store.put_progress(&digest, 180_000, 5, 2);
    store.put_month(&month_block(FIRST_MONTH, 3, 600, 0, 10));
    let ledger = count_saved_stats(&mut store, None, None).expect("read-only count");
    assert_eq!(store.listed, vec!["nb", "sb"]);
    assert_eq!(ledger.oldest_month(), MONTH_NONE);
    assert_eq!(ledger.newest_month(), MONTH_NONE);
    assert_eq!((ledger.total_seconds(), ledger.total_pages()), (180, 5));
}

#[test]
fn missing_ledger_recovers_single_and_multi_month_with_gaps_and_floor() {
    let mut store = MemStore::default();
    let digest = [0x11; 32];
    let jan = month_block(FIRST_MONTH, 10, 600, 0, 12);
    let mar = month_block(FIRST_MONTH + 2, 15, 900, 2, 18);
    let jun = month_block(FIRST_MONTH + 5, 20, 420, 3, 9);
    // Insert out of chronological order and with gap months (Feb, Apr, May missing).
    store.put_month(&mar);
    store.put_month(&jun);
    store.put_month(&jan);
    // Deleted nb* scenario: surviving nb* has fewer ms/pages than archived sm*,
    // while sessions and finished_books come from surviving nb* and sb*.
    store.put_progress(&digest, 120_000, 3, 4);
    store.put_book(
        &digest,
        &BookFacts {
            end_day: FIRST_DAY + 10,
            ..BookFacts::default()
        },
    );

    let report = seed_stats(&mut store, Some(&digest), None);
    assert_eq!(report.result, StatsResult::Done);
    assert_eq!(report.seconds, 1920);
    assert_eq!(report.pages, 39);

    let mut state = StatsState::default();
    assert_eq!(StatsStore::new(&mut store).load_ledger(&mut state), StatsLoad::Loaded);
    let ledger = *state.seeded().unwrap();
    assert_eq!(ledger.oldest_month(), FIRST_MONTH);
    assert_eq!(ledger.newest_month(), FIRST_MONTH + 5);
    assert_eq!(*ledger.month(), jun);
    assert_eq!(ledger.total_seconds(), 1920);
    assert_eq!(ledger.total_pages(), 39);
    assert_eq!(ledger.total_sessions(), 4);
    assert_eq!(ledger.books_finished(), 1);
    // Floor prevents checked_sub underflow even when nb* had smaller totals than sm*.
    let jun20 = FIRST_DAY + 31 + 28 + 31 + 30 + 31 + 19;
    assert_eq!(sleep_seconds_before(&ledger, None, jun20), Some(1500));

    let mut summary = StatsSummary::default();
    assert_eq!(
        summarize_stored_stats(&mut store, stats_clock_for_day(jun20, 12), &mut summary),
        StatsResult::Done
    );
    assert_eq!(summary.total_seconds, 1920);
    assert_eq!(summary.pages, 39);
    assert_eq!(summary.sessions, 4);
    assert_eq!(summary.books_finished, 1);
    assert_eq!(summary.today_seconds, 420);
    assert_eq!(summary.current_streak, 1);
}

#[test]
fn both_slot_corrupt_ledger_is_set_aside_and_rebuilt_from_archives() {
    let mut store = MemStore::default();
    let jan = month_block(FIRST_MONTH, 4, 300, 1, 5);
    let feb = month_block(FIRST_MONTH + 1, 8, 600, 2, 10);
    store.put_month(&jan);
    store.put_month(&feb);
    let corrupt = vec![0xaa; LEDGER_BYTES];
    store.put_raw(LEDGER_NAMESPACE, "slot0", &corrupt);
    store.put_raw(LEDGER_NAMESPACE, "slot1", &corrupt);

    let report = seed_stats(&mut store, None, None);
    assert_eq!(report.result, StatsResult::Done);
    assert_eq!(store.asides, vec![LEDGER_NAMESPACE]);
    let mut state = StatsState::default();
    assert_eq!(StatsStore::new(&mut store).load_ledger(&mut state), StatsLoad::Loaded);
    let ledger = *state.seeded().unwrap();
    assert_eq!(ledger.oldest_month(), FIRST_MONTH);
    assert_eq!(ledger.newest_month(), FIRST_MONTH + 1);
    assert_eq!(*ledger.month(), feb);
    assert_eq!(ledger.total_seconds(), 900);
    assert_eq!(ledger.total_pages(), 15);
}

#[test]
fn trigger_guards_never_scan_sm_on_loaded_unsupported_unavailable_or_failed_set_aside() {
    let jan = month_block(FIRST_MONTH, 1, 600, 0, 5);

    // 1. Valid loaded ledger: never scans "sm".
    let mut loaded = MemStore::default();
    loaded.put_month(&jan);
    let existing = seed_ledger(&StatsSeed { milliseconds: 60_000, ..StatsSeed::default() });
    loaded.put_raw(LEDGER_NAMESPACE, "slot0", &encode_ledger(&existing, 1));
    assert_eq!(seed_stats(&mut loaded, None, None).result, StatsResult::Done);
    assert!(loaded.listed.is_empty());
    assert!(loaded.writes.is_empty());

    // 2. Unsupported (v2) ledger: fails closed, never sets aside, never scans "sm".
    let mut unsupported = MemStore::default();
    unsupported.put_month(&jan);
    let mut v2 = encode_ledger(&existing, 1);
    put32(&mut v2, 4, 2);
    let sum = fnv1a(&v2[..LEDGER_BYTES - 4]);
    put32(&mut v2, LEDGER_BYTES - 4, sum);
    unsupported.put_raw(LEDGER_NAMESPACE, "slot0", &v2);
    assert_eq!(seed_stats(&mut unsupported, None, None).result, StatsResult::Unsupported);
    assert!(unsupported.asides.is_empty());
    assert!(unsupported.listed.is_empty());
    assert!(unsupported.writes.is_empty());

    // 3. Unavailable ledger: fails closed, never sets aside, never scans "sm".
    let mut unavailable = MemStore::default();
    unavailable.put_month(&jan);
    unavailable.opens.insert(LEDGER_NAMESPACE.into(), StorageOpen::Failed);
    assert_eq!(seed_stats(&mut unavailable, None, None).result, StatsResult::Unavailable);
    assert!(unavailable.asides.is_empty());
    assert!(unavailable.listed.is_empty());

    // 4. Corrupt ledger where set_aside fails: never scans "sm" or overwrites ledger.
    let mut aside_failed = MemStore::default();
    aside_failed.put_month(&jan);
    aside_failed.put_raw(LEDGER_NAMESPACE, "slot0", &[0x55; LEDGER_BYTES]);
    aside_failed.aside_fail = true;
    assert_eq!(seed_stats(&mut aside_failed, None, None).result, StatsResult::Unavailable);
    assert!(aside_failed.listed.is_empty());
    assert!(aside_failed.writes.is_empty());
}

#[test]
fn corrupt_month_archive_is_left_untouched_while_valid_months_recover() {
    let mut store = MemStore::default();
    let jan = month_block(FIRST_MONTH, 2, 180, 0, 4);
    let mar = month_block(FIRST_MONTH + 2, 7, 240, 1, 6);
    let feb_ns = stats_month_namespace(FIRST_MONTH + 1);
    let corrupt_feb = vec![0xde; MONTH_BYTES];
    store.put_month(&jan);
    store.put_raw(feb_ns.as_str(), "slot0", &corrupt_feb);
    store.put_month(&mar);

    let report = seed_stats(&mut store, None, None);
    assert_eq!(report.result, StatsResult::Done);
    assert!(store.asides.is_empty());
    assert_eq!(store.spaces[feb_ns.as_str()]["slot0"], corrupt_feb);
    let mut state = StatsState::default();
    assert_eq!(StatsStore::new(&mut store).load_ledger(&mut state), StatsLoad::Loaded);
    let ledger = *state.seeded().unwrap();
    assert_eq!(ledger.oldest_month(), FIRST_MONTH);
    assert_eq!(ledger.newest_month(), FIRST_MONTH + 2);
    assert_eq!(*ledger.month(), mar);
    assert_eq!(ledger.total_seconds(), 420);
}

#[test]
fn unsupported_or_unavailable_month_archive_aborts_without_writing_ledger() {
    let jan = month_block(FIRST_MONTH, 2, 180, 0, 4);

    // Unsupported v2 month archive must abort with Unsupported and write nothing.
    let mut unsupported = MemStore::default();
    unsupported.put_month(&jan);
    let mut v2 = encode_month(&month_block(FIRST_MONTH + 1, 3, 120, 0, 2), 1);
    put32(&mut v2, 4, 2);
    let sum = fnv1a(&v2[..MONTH_BYTES - 4]);
    put32(&mut v2, MONTH_BYTES - 4, sum);
    unsupported.put_raw(stats_month_namespace(FIRST_MONTH + 1).as_str(), "slot0", &v2);
    assert_eq!(seed_stats(&mut unsupported, None, None).result, StatsResult::Unsupported);
    assert!(unsupported.writes.is_empty());
    assert!(!unsupported.spaces.contains_key(LEDGER_NAMESPACE));

    // Transient Unavailable I/O on a month archive aborts cleanly; retry succeeds.
    let mut transient = MemStore::default();
    transient.put_month(&jan);
    let feb_ns = stats_month_namespace(FIRST_MONTH + 1);
    transient.put_month(&month_block(FIRST_MONTH + 1, 3, 120, 0, 2));
    transient.opens.insert(feb_ns.as_str().into(), StorageOpen::Failed);
    assert_eq!(seed_stats(&mut transient, None, None).result, StatsResult::Unavailable);
    assert!(transient.writes.is_empty());
    transient.opens.remove(feb_ns.as_str());
    assert_eq!(seed_stats(&mut transient, None, None).result, StatsResult::Done);
    assert_eq!(transient.spaces.contains_key(LEDGER_NAMESPACE), true);
}

#[test]
fn rollover_after_recovery_in_same_or_later_month_never_double_counts() {
    let digest = [0x33; 32];
    let jan = month_block(FIRST_MONTH, 10, 600, 0, 10);
    let feb = month_block(FIRST_MONTH + 1, 5, 300, 1, 5);
    let feb_day10 = FIRST_DAY + 31 + 9; // 2026-02-10 (same month as newest)
    let mar_day05 = FIRST_DAY + 31 + 28 + 4; // 2026-03-05 (later month than newest)

    // Case A: next fold occurs in today.month == newest (Feb 2026).
    let mut same = MemStore::default();
    same.put_month(&jan);
    same.put_month(&feb);
    same.put_progress(&digest, 900_000, 15, 2);
    assert_eq!(seed_stats(&mut same, Some(&digest), None).result, StatsResult::Done);
    let fold_same = StatsBook {
        digest,
        counters: StatsCounters {
            milliseconds: 960_000,
            pages: 17,
            sessions: 2,
        },
        ..StatsBook::default()
    };
    let r = fold_stats(&mut same, &fold_same, stats_clock_for_day(feb_day10, 14), None, &sha_unused);
    assert_eq!((r.result, r.seconds, r.pages), (StatsResult::Done, 60, 2));
    let mut summary = StatsSummary::default();
    assert_eq!(
        summarize_stored_stats(&mut same, stats_clock_for_day(feb_day10, 14), &mut summary),
        StatsResult::Done
    );
    assert_eq!((summary.total_seconds, summary.pages, summary.today_seconds), (960, 17, 60));
    assert_eq!(summary.week_seconds, 360); // Feb 5 (300s) + Feb 10 (60s), zero double-count

    // Case B: next fold occurs in today.month > newest (Mar 2026).
    let mut later = MemStore::default();
    later.put_month(&jan);
    later.put_month(&feb);
    later.put_progress(&digest, 900_000, 15, 2);
    assert_eq!(seed_stats(&mut later, Some(&digest), None).result, StatsResult::Done);
    let fold_later = StatsBook {
        digest,
        counters: StatsCounters {
            milliseconds: 1_020_000,
            pages: 19,
            sessions: 3,
        },
        ..StatsBook::default()
    };
    let r = fold_stats(&mut later, &fold_later, stats_clock_for_day(mar_day05, 10), None, &sha_unused);
    assert_eq!((r.result, r.seconds, r.pages), (StatsResult::Done, 120, 4));
    let mut state = StatsState::default();
    assert_eq!(StatsStore::new(&mut later).load_ledger(&mut state), StatsLoad::Loaded);
    let ledger = *state.seeded().unwrap();
    assert_eq!(ledger.oldest_month(), FIRST_MONTH);
    assert_eq!(ledger.newest_month(), FIRST_MONTH + 2);
    assert_eq!(ledger.month().month, FIRST_MONTH + 2);
    assert_eq!(ledger.month().pages, 4);
    assert_eq!(ledger.total_seconds(), 1020);
    assert_eq!(ledger.total_pages(), 19);
    // Archived Feb block stays intact without double-counting.
    let mut archived_feb = StatsMonth::default();
    assert_eq!(
        StatsStore::new(&mut later).load_month(FIRST_MONTH + 1, &mut archived_feb),
        StatsLoad::Loaded
    );
    assert_eq!(archived_feb, feb);
}

#[test]
fn cancellation_mid_sm_scan_aborts_cleanly_and_retry_is_idempotent() {
    let mut store = MemStore::default();
    store.put_month(&month_block(FIRST_MONTH, 1, 100, 0, 1));
    store.put_month(&month_block(FIRST_MONTH + 1, 1, 200, 1, 2));
    store.put_month(&month_block(FIRST_MONTH + 2, 1, 300, 2, 3));

    let mut calls = 0u32;
    let mut cancel_on_second = || {
        calls += 1;
        calls >= 2
    };
    let report = seed_stats(&mut store, None, Some(&mut cancel_on_second));
    assert_eq!(report.result, StatsResult::Cancelled);
    assert_eq!(calls, 2);
    assert!(store.writes.is_empty());
    assert!(!store.spaces.contains_key(LEDGER_NAMESPACE));

    let retry = seed_stats(&mut store, None, None);
    assert_eq!(retry.result, StatsResult::Done);
    assert_eq!((retry.seconds, retry.pages), (600, 6));
}

#[test]
fn floor_handles_day_sum_exceeding_bucket_sum_and_u32_saturation() {
    let mut store = MemStore::default();
    let mut skewed = empty_stats_month(FIRST_MONTH);
    skewed.day_seconds[0] = 500;
    skewed.day_seconds[1] = 400;
    skewed.bucket_seconds = [200, 0, 0, 0];
    store.put_month(&skewed);

    let mut huge = empty_stats_month(FIRST_MONTH + 1);
    huge.bucket_seconds = [u32::MAX, u32::MAX, 0, 0];
    huge.pages = u32::MAX;
    store.put_month(&huge);

    let report = seed_stats(&mut store, None, None);
    assert_eq!(report.result, StatsResult::Done);
    assert_eq!((report.seconds, report.pages), (u32::MAX, u32::MAX));

    // Isolated skewed-only case verifies day_sum >= bucket_sum floor directly.
    let mut skewed_only = MemStore::default();
    skewed_only.put_month(&skewed);
    let r = seed_stats(&mut skewed_only, None, None);
    assert_eq!((r.result, r.seconds), (StatsResult::Done, 900));
    let mut state = StatsState::default();
    assert_eq!(StatsStore::new(&mut skewed_only).load_ledger(&mut state), StatsLoad::Loaded);
    assert_eq!(sleep_seconds_before(state.seeded().unwrap(), None, FIRST_DAY), Some(0));
}

#[test]
fn duplicate_sm_directory_entries_are_counted_once() {
    let mut store = MemStore::default();
    let jan = month_block(FIRST_MONTH, 4, 300, 0, 5);
    let feb = month_block(FIRST_MONTH + 1, 8, 600, 2, 10);
    store.put_month(&jan);
    store.put_month(&feb);
    // Simulate a damaged FAT directory yielding the same sm202601 entry twice.
    store.order.push(stats_month_namespace(FIRST_MONTH).as_str().into());

    let report = seed_stats(&mut store, None, None);
    assert_eq!(report.result, StatsResult::Done);
    assert_eq!((report.seconds, report.pages), (900, 15));
}
