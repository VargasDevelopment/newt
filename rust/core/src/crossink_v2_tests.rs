// SPDX-License-Identifier: MIT
//! Synthetic little-endian CrossInk v2.0.0 snapshots.
use super::*;
use crate::reading_stats::CrossInkHistory;
use crate::wire::{crc32, fnv1a, fnv1a_seeded, get32, put32};

fn library(seconds: u32) -> Vec<u8> {
    let mut b = vec![0; 175];
    b[0] = 4;
    put32(&mut b, 5, seconds);
    put32(&mut b, 61, 9497);
    b[65] = 1;
    b[159..].fill(7);
    b
}

fn volume(version: u8, seconds: u32) -> Vec<u8> {
    let mut b = vec![0; if version == 6 { 75 } else { 91 }];
    b[0] = version;
    put32(&mut b, 3, seconds);
    b[11] = 1;
    b[73] = 99;
    b[75..].fill(8);
    b
}

fn slot(mut bytes: Vec<u8>, sequence: u32) -> Vec<u8> {
    bytes.extend_from_slice(&sequence.to_le_bytes());
    bytes.extend_from_slice(&crc32(&bytes).to_le_bytes());
    bytes
}

fn history(store: &mut Medium) -> CrossInkHistory {
    let mut history = CrossInkHistory::default();
    assert!(StatsStore::new(store).load_cross_ink(&mut history, None));
    history
}

#[test]
fn pairs_validate_before_comparing_wrapping_sequences() {
    for (a, b, corrupt, expected) in [
        (u32::MAX, 0, false, 22), (0, u32::MAX, false, 11),
        (9, 9, false, 11), (0, 1 << 31, false, 11), (4, 5, true, 11),
    ] {
        let mut card = Card::default();
        let mut backup = slot(library(22), b);
        let mut book_backup = slot(volume(7, 22), b);
        if corrupt {
            backup[182] ^= 1;
            book_backup[98] ^= 1;
        }
        card.file(b"/card/.crosspoint/global_stats_crossink-simulator.bin.bak", &backup);
        card.file(b"/card/.crosspoint/global_stats_crossink-simulator.bin", &slot(library(11), a));
        card.source(b"a_1", b"stats_v7_crossink-simulator.bin", &slot(volume(7, 11), a));
        card.source(b"a_1", b"stats_v7_crossink-simulator.bin.bak", &book_backup);
        let mut store = Medium::default();
        assert_eq!(run(&mut store, &mut card, &mut Factory::default()).result, ImportResult::Done);
        assert_eq!(history(&mut store).seconds, expected);
        assert_eq!(get32(&store.source(b"a_1").copy.bytes, 3), expected);
    }
}

fn claim(id: &[u8]) -> Vec<u8> {
    let mut b = vec![0; 33];
    b[0] = 1;
    b[1..1 + id.len()].copy_from_slice(id);
    b.extend_from_slice(&crc32(&b).to_le_bytes());
    b
}

#[test]
fn one_snapshot_per_family_survives_interruption_transfer_and_aliases() {
    let mut card = Card::default();
    card.file(b"/card/.crosspoint/global_stats.bin", &global(3));
    card.file(b"/card/.crosspoint/global_stats_crossink-000000000001.bin", &library(40));
    card.file(b"/card/.crosspoint/global_stats_crossink-000000000002.bin", &library(80));
    card.file(b"/card/.crosspoint/stats_origin.bin", &[1; 37]);
    card.file(b"/card/.crosspoint/stats_origin.bin.bak", &claim(b"crossink-000000000002"));
    card.file(b"/card/.crosspoint/synced_stats/device_000000000002.bin", &library(300));
    card.file(b"/card/.crossink-stats-backup/stats_123.bin", &library(400));
    card.file(b"/card/.crosspoint/reading_sessions_crossink-simulator/000.bin", &library(500));
    card.file(b"/card/b.epub", b"generated");
    let source = epub_source_name(b"/b.epub");
    let name = source.as_bytes();
    card.source(name, b"stats_origin.bin", &claim(b"crossink-000000000001"));
    card.source(name, b"stats_v7_crossink-000000000002.bin", &volume(7, 40));
    card.source(name, b"stats_v7_crossink-000000000001.bin", &volume(7, 80));
    card.source(name, b"stats_v6_crossink-000000000001.bin", &volume(6, 32));
    card.source(name, b"stats_v5.bin", &book(5));
    let before = card.files.clone();
    for cut in 1..=2 {
        let mut store = Medium { cut_after: Some(cut), ..Medium::default() };
        assert_eq!(run(&mut store, &mut card, &mut Factory::default()).result, ImportResult::Unavailable);
        assert!(!store.records.contains_key(IMPORT_NAMESPACE));
        let mut cold = Medium { records: store.records, ..Medium::default() };
        let report = run(&mut cold, &mut card, &mut Factory::default());
        assert_eq!((report.result, report.sources), (ImportResult::Done, 1));
        assert_eq!(history(&mut cold).seconds, 80);
        let source = cold.source(name);
        assert_eq!(source.digest, [7; 32]);
        assert_eq!(get32(&source.copy.bytes, 3), 80);
        assert!(ci::cross_ink_book_completed(&source.copy.bytes));
        let mut transfer = Medium { records: cold.records, ..Medium::default() };
        assert_eq!(run(&mut transfer, &mut card, &mut Factory::default()), ImportReport::default());
        assert!(transfer.writes.is_empty());
        assert_eq!(history(&mut transfer).seconds, 80);
    }
    assert_eq!(before, card.files);
}

#[test]
fn complete_temp_beats_plain_backup_and_torn_or_unknown_versions_fall_through() {
    let mut card = Card::default();
    card.file(b"/card/.crosspoint/global_stats_crossink-simulator.bin", &slot(library(1), 9)[..180]);
    card.file(b"/card/.crosspoint/global_stats_crossink-simulator.bin.tmp", &library(2));
    card.source(b"a_1", b"stats_v7_crossink-simulator.bin", &volume(7, 1)[..80]);
    card.source(b"a_1", b"stats_v7_crossink-simulator.bin.tmp", &volume(7, 2));
    card.source(b"a_1", b"stats_v7_crossink-simulator.bin.bak", &volume(7, 3));
    card.source(b"b_2", b"stats_v7_crossink-simulator.bin", &volume(6, 4));
    card.source(b"c_3", b"stats_v7_crossink-simulator.bin", &[8; 91]);
    card.source(b"c_3", b"stats_v5.bin", &book(5));
    let mut bad = volume(7, 9);
    bad[74] = 4;
    card.source(b"d_4", b"stats_v7_crossink-simulator.bin", &bad);
    card.source(b"d_4", b"stats_v4.bin", &book(4));
    let mut store = Medium::default();
    assert_eq!(run(&mut store, &mut card, &mut Factory::default()).sources, 4);
    assert_eq!(history(&mut store).seconds, 2);
    assert_eq!(get32(&store.source(b"a_1").copy.bytes, 3), 2);
    assert_eq!(get32(&store.source(b"b_2").copy.bytes, 3), 4);
    assert_eq!(store.source(b"c_3").copy.size, 73);
    assert_eq!(store.source(b"d_4").copy.size, 69);
}

fn month(generation: u32, index: usize, seconds: u32) -> Vec<u8> {
    let mut bytes = vec![0; 260];
    bytes[..4].copy_from_slice(b"\x02DR\0");
    put32(&mut bytes, 4, 9497);
    put32(&mut bytes, 8, generation);
    put32(&mut bytes, 12 + 8 * index, seconds);
    put32(&mut bytes, 16 + 8 * index, seconds);
    bytes.extend_from_slice(&fnv1a(&bytes).to_le_bytes());
    bytes
}

#[test]
fn daily_presence_unions_only_the_selected_month_and_valid_day_without_adding_time() {
    for (generation, corrupt, winner) in [(0, false, 2), (u32::MAX, false, 1), (0, true, 1)] {
        let mut card = Card::default();
        card.file(b"/card/.crosspoint/global_stats_crossink-simulator.bin", &library(120));
        let dir = b"daily_reading_crossink-simulator";
        let mut b = month(generation, 2, 60);
        if corrupt { b[260] ^= 1; }
        card.source(dir, b"2026-01.b.bin", &b);
        card.source(dir, b"2026-01.a.bin", &month(u32::MAX, 1, 60));
        card.source(dir, b"2026-02.a.bin", &month(1, 6, 60));
        let mut legacy = vec![1, 60, 0, 0, 0, 15, 0, 0, 0];
        legacy.extend_from_slice(&fnv1a_seeded(&legacy, 2_166_136_261 ^ 9500).to_le_bytes());
        card.source(dir, b"09500.bin.bak", &legacy);
        card.source(dir, b"09501.bin", &legacy);
        let mut store = Medium::default();
        assert_eq!(run(&mut store, &mut card, &mut Factory::default()).result, ImportResult::Done);
        let h = history(&mut store);
        assert_eq!((h.seconds, h.newest_day), (120, 9500));
        for i in 0..7 {
            assert_eq!(h.read(9497 + i), [0, winner, 3].contains(&i));
        }
    }
}

#[test]
fn a_late_global_read_error_keeps_frozen_books_available_and_retries_on_cold_boot() {
    let mut store = Medium::default();
    store.inject(IMPORT_NAMESPACE, &ci::encode_import(&ci::ImportRecord::default()));
    let mut card = Card::default();
    card.file(b"/card/.crosspoint/global_stats_crossink-simulator.bin", &library(90));
    card.source(b"daily_reading_crossink-simulator", b"2026-01.a.bin", &month(1, 1, 60));
    card.failed = Some(b"/card/.crosspoint/daily_reading_crossink-simulator/2026-01.a.bin".to_vec());
    assert_eq!(run(&mut store, &mut card, &mut Factory::default()).result, ImportResult::Done);
    assert!(store.writes.is_empty());
    let mut store = Medium { records: store.records, ..Medium::default() };
    card.failed = None;
    assert_eq!(run(&mut store, &mut card, &mut Factory::default()).result, ImportResult::Done);
    assert_eq!(history(&mut store).seconds, 90);
    assert!(history(&mut store).read(9498));
    assert_eq!(store.writes, [CROSS_INK_NAMESPACE]);
}

#[test]
fn damaged_pairs_and_invalid_daily_counters_cannot_publish_a_partial_snapshot() {
    let mut card = Card::default();
    let mut future = library(777);
    future[0] = 5;
    card.file(b"/card/.crosspoint/global_stats_crossink-simulator.bin", &future);
    card.file(b"/card/.crosspoint/global_stats_not-a-reader.bin", &library(555));
    card.source(b"a_1", b"stats_v7_crossink-simulator.bin", &slot(volume(7, 1), 4)[..98]);
    let mut store = Medium::default();
    assert_eq!(run(&mut store, &mut card, &mut Factory::default()).result, ImportResult::Nothing);
    assert!(store.writes.is_empty());

    card.file(b"/card/.crosspoint/global_stats_crossink-simulator.bin", &library(60));
    let mut invalid = month(5, 3, 60);
    put32(&mut invalid, 16 + 8 * 3, 61);
    let sum = fnv1a(&invalid[..260]);
    put32(&mut invalid, 260, sum);
    let dir = b"daily_reading_crossink-simulator";
    card.source(dir, b"2026-01.a.bin", &invalid);
    card.source(dir, b"2026-01.b.bin", &month(4, 1, 60));
    card.failed = Some(b"/card/.crosspoint/daily_reading_crossink-simulator/2026-01.b.bin".to_vec());
    assert_eq!(run(&mut store, &mut card, &mut Factory::default()).result, ImportResult::Unavailable);
    assert!(store.writes.is_empty());
    assert_eq!(card.directory_opens, card.directory_closes);
    card.failed = None;
    assert_eq!(run(&mut store, &mut card, &mut Factory::default()).result, ImportResult::Done);
    let h = history(&mut store);
    assert_eq!((h.newest_day, h.days[0]), (9498, 3));
}

#[test]
fn every_supported_book_temp_round_trips_through_the_frozen_record() {
    for version in 4..=7 {
        let mut card = Card::default();
        let name = std::format!("stats_v{version}_crossink-simulator.bin.tmp");
        let mut data = if version < 6 { book(version) } else { volume(version, 55) };
        put32(&mut data, 3, 55);
        card.source(b"a_1", name.as_bytes(), &data);
        let mut store = Medium::default();
        let report = run(&mut store, &mut card, &mut Factory::default());
        assert_eq!((report.result, report.sources), (ImportResult::Done, 1));
        let copy = store.source(b"a_1").copy;
        assert_eq!(get32(&copy.bytes, 3), 55);
        assert_eq!(copy.bytes[0], version.min(5));
    }
}

#[test]
fn daily_counters_must_individually_qualify_for_a_streak() {
    for seconds in [59u8, 60] {
        let mut card = Card::default();
        card.file(b"/card/.crosspoint/global_stats_crossink-simulator.bin", &library(240));
        let dir = b"daily_reading_crossink-simulator";
        card.source(dir, b"2026-01.a.bin", &month(1, 1, u32::from(seconds)));
        let mut day = vec![1, seconds, 0, 0, 0, seconds, 0, 0, 0];
        day.extend_from_slice(&fnv1a_seeded(&day, 2_166_136_261 ^ 9499).to_le_bytes());
        card.source(dir, b"09499.bin.tmp", &day);
        let mut store = Medium::default();
        assert_eq!(run(&mut store, &mut card, &mut Factory::default()).result, ImportResult::Done);
        let h = history(&mut store);
        assert!(h.read(9497));
        assert_eq!((h.read(9498), h.read(9499)), (seconds == 60, seconds == 60));
        assert_eq!(h.seconds, 240);
    }
}

#[test]
fn interrupted_migration_includes_owner_legacy_recovery_slots_for_global_and_books() {
    let mut card = Card::default();
    let owner_id = b"crossink-001122334455";
    card.file(b"/card/.crosspoint/stats_origin.bin", &claim(owner_id));
    // Global: qualified primary at seq 10, unrenamed legacy backup at seq 11 (no legacy primary).
    card.file(b"/card/.crosspoint/global_stats_crossink-001122334455.bin", &slot(library(100), 10));
    card.file(b"/card/.crosspoint/global_stats.bin.bak", &slot(library(220), 11));
    // Book a_1: qualified primary at seq 10, unrenamed legacy backup at seq 11 (root claim applies).
    card.source(b"a_1", b"stats_v7_crossink-001122334455.bin", &slot(volume(7, 100), 10));
    card.source(b"a_1", b"stats_v7.bin.bak", &slot(volume(7, 250), 11));
    // Book b_2: corrupt qualified primary + valid legacy backup beats another reader.
    let mut corrupt = slot(volume(7, 999), 12);
    corrupt[10] ^= 0xff;
    card.source(b"b_2", b"stats_v7_crossink-001122334455.bin", &corrupt);
    card.source(b"b_2", b"stats_v7.bin.bak", &slot(volume(7, 330), 11));
    card.source(b"b_2", b"stats_v7_crossink-000000000001.bin", &slot(volume(7, 10), 99));
    // Book c_3: corrupt qualified primary + valid legacy temp only (no legacy backup).
    card.source(b"c_3", b"stats_v7_crossink-001122334455.bin", &corrupt);
    card.source(b"c_3", b"stats_v7.bin.tmp", &volume(7, 440));

    let mut store = Medium::default();
    let report = run(&mut store, &mut card, &mut Factory::default());
    assert_eq!((report.result, report.sources), (ImportResult::Done, 3));
    assert_eq!(history(&mut store).seconds, 220);
    assert_eq!(get32(&store.source(b"a_1").copy.bytes, 3), 250);
    assert_eq!(get32(&store.source(b"b_2").copy.bytes, 3), 330);
    assert_eq!(get32(&store.source(b"c_3").copy.bytes, 3), 440);
}

#[test]
fn legacy_recovery_slots_are_excluded_when_legacy_primary_exists_or_owner_differs() {
    let mut card = Card::default();
    card.file(b"/card/.crosspoint/stats_origin.bin", &claim(b"crossink-001122334455"));
    // Legacy primary present alongside qualified primary -> separate family, do not mix .bak.
    card.file(b"/card/.crosspoint/global_stats_crossink-001122334455.bin", &slot(library(100), 10));
    card.file(b"/card/.crosspoint/global_stats.bin", &slot(library(50), 9));
    card.file(b"/card/.crosspoint/global_stats.bin.bak", &slot(library(999), 11));
    // Book with per-book origin naming a different reader -> do not attribute legacy .bak to simulator.
    card.source(b"a_1", b"stats_origin.bin", &claim(b"crossink-aabbccddeeff"));
    card.source(b"a_1", b"stats_v7_crossink-simulator.bin", &slot(volume(7, 120), 10));
    card.source(b"a_1", b"stats_v7.bin.bak", &slot(volume(7, 888), 11));

    let mut store = Medium::default();
    let report = run(&mut store, &mut card, &mut Factory::default());
    assert_eq!((report.result, report.sources), (ImportResult::Done, 1));
    assert_eq!(history(&mut store).seconds, 100);
    assert_eq!(get32(&store.source(b"a_1").copy.bytes, 3), 120);
}
