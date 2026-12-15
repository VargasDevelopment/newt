//! Fence packs and the lineage record: round trips, damage and refusal.
use std::collections::HashMap;

use newt_core::durable::{Backend, BlobRead, DurableWrite, StorageOpen};
use newt_core::reading_stats::{FIRST_MONTH, LAST_MONTH};
use newt_core::reading_stats_store::{StatsBackend, StatsLoad, StatsSave, StatsStore};
use newt_core::reading_stats_sync::fence::{ENTRY_BYTES, HEADER_BYTES, PackError, PackReader, PackWriter, TRAILER_BYTES};
use newt_core::reading_stats_sync::lineage::{self, HANDOFFS, Lineage, Mount};
use newt_core::reading_stats_sync::{CellKey, Creator, Kind, Origin, Shard, ShardFull, Unordered, native};
use newt_core::stats_clock::{STATS_FIRST_DAY, STATS_LAST_DAY};
use newt_core::wire::{fnv1a, put32};

use crate::world::{Cells, Rng, day_seconds, import_seconds, month_pages, read_pack, subject, turns, write_pack};

fn origin(id: u8) -> Origin {
    Origin::new([id; 16]).expect("non-zero origin")
}

fn creator(id: u8) -> Creator {
    Creator::new([id; 16]).expect("non-zero creator")
}

fn sample() -> Cells {
    Cells::from([
        (month_pages(1), 240),
        (day_seconds(1, 1), 600),
        (day_seconds(1, 2), 300),
        (turns(1), 9),
        (day_seconds(2, 1), 120),
        (turns(2), 4),
    ])
}

#[test]
fn a_pack_round_trips_its_cells_and_pins_itself() {
    let cells = sample();
    let (bytes, pack) = write_pack(origin(7), &cells);
    assert_eq!(read_pack(&bytes, &pack), Ok(cells.clone()));
    assert_eq!(bytes.len(), 24 + 24 * cells.len() + 8);
}

#[test]
fn a_writer_skips_zero_cells_and_refuses_unordered_ones() {
    let (mut writer, _) = PackWriter::new(origin(1));
    assert_eq!(writer.push(day_seconds(1, 1), 0), Ok(None));
    assert!(matches!(writer.push(day_seconds(1, 2), 5), Ok(Some(_))));
    assert_eq!(writer.push(import_seconds(1), 5000), Ok(None), "imports are never fenced");
    assert_eq!(writer.push(day_seconds(1, 2), 5), Err(PackError::Unordered));
    assert_eq!(writer.push(day_seconds(1, 1), 5), Err(PackError::Unordered));
}

#[test]
fn every_single_byte_corruption_of_a_pack_is_refused() {
    let (bytes, pack) = write_pack(origin(3), &sample());
    for at in 0..bytes.len() {
        for flip in [0x01, 0x80, 0xff] {
            let mut damaged = bytes.clone();
            damaged[at] ^= flip;
            assert!(read_pack(&damaged, &pack).is_err(), "byte {at} ^ {flip:#x} accepted");
        }
    }
    for length in 0..bytes.len() {
        assert!(read_pack(&bytes[..length], &pack).is_err(), "truncated to {length} accepted");
    }
}

/// The firmware feeds entries itself; skipping or repeating one must not pass.
#[test]
fn a_reader_fed_too_few_or_too_many_entries_refuses_the_pack() {
    let (bytes, pack) = write_pack(origin(3), &sample());
    let header = bytes.first_chunk::<HEADER_BYTES>().expect("header");
    let trailer = bytes.last_chunk::<TRAILER_BYTES>().expect("trailer");
    let entries: Vec<&[u8; ENTRY_BYTES]> =
        bytes[HEADER_BYTES..bytes.len() - TRAILER_BYTES].chunks_exact(ENTRY_BYTES).map(|raw| raw.try_into().expect("entry")).collect();
    let mut short = PackReader::new(header, bytes.len()).expect("header");
    for raw in &entries[..entries.len() - 1] {
        short.entry(raw).expect("valid entry");
    }
    assert_eq!(short.finish(trailer, &pack), Err(PackError::Corrupt));
    let mut long = PackReader::new(header, bytes.len()).expect("header");
    for raw in &entries {
        long.entry(raw).expect("valid entry");
    }
    let mut past = *entries[entries.len() - 1];
    past[0] = 0xff; // a valid cell above every other
    assert_eq!(long.entry(&past), Err(PackError::Corrupt));
    assert_eq!(long.finish(trailer, &pack), Err(PackError::Corrupt));
    // A whole, pinned empty pack still fails when the file has room for more.
    let (empty, empty_pack) = write_pack(origin(3), &Cells::new());
    let header = empty.first_chunk::<HEADER_BYTES>().expect("header");
    let trailer = empty.last_chunk::<TRAILER_BYTES>().expect("trailer");
    let unread = PackReader::new(header, empty.len() + ENTRY_BYTES).expect("header");
    assert_eq!(unread.finish(trailer, &empty_pack), Err(PackError::Corrupt));
}

/// Re-seals a pack or a lineage slot after an edit, as a writer with a bug would.
fn reseal(bytes: &mut [u8]) {
    let end = bytes.len() - 4;
    let checksum = fnv1a(&bytes[..end]);
    put32(bytes, end, checksum);
}

#[test]
fn a_well_sealed_pack_with_an_invalid_cell_is_refused() {
    let (bytes, pack) = write_pack(origin(3), &sample());
    let entry = 48; // offsets count from day_seconds(1, 1); turns(1) is two entries on
    let late = (STATS_LAST_DAY + 1).to_le_bytes();
    for (at, edit, expected) in [
        (48 + 16, &[5][..], PackError::Corrupt), // an import is never fenced
        (48 + 16, &[6], PackError::Corrupt),     // an import is never fenced
        (16, &[0], PackError::Corrupt),          // unknown kind
        (16, &[99], PackError::Corrupt),         // unknown kind
        (17, &[1], PackError::Corrupt),          // reserved byte set
        (18, &late, PackError::Corrupt),         // a day past the trusted range
        (20, &[0; 4], PackError::Corrupt),       // a zero value is never written
        (0, &[0xff], PackError::Unordered),      // the first cell now sorts after the second
    ] {
        let mut edited = bytes.clone();
        edited[entry + at..entry + at + edit.len()].copy_from_slice(edit);
        reseal(&mut edited);
        assert_eq!(read_pack(&edited, &pack), Err(expected), "offset {at} = {edit:?}");
    }
}

#[test]
fn a_newer_pack_version_is_unsupported_not_corrupt() {
    let (mut bytes, pack) = write_pack(origin(3), &sample());
    put32(&mut bytes, 4, 2);
    reseal(&mut bytes);
    assert_eq!(read_pack(&bytes, &pack), Err(PackError::Unsupported));
}

#[test]
fn a_stale_or_swapped_pack_is_refused() {
    let mut cells = sample();
    let (old, old_pack) = write_pack(origin(3), &cells);
    *cells.get_mut(&turns(1)).expect("cell") += 1;
    let (new, new_pack) = write_pack(origin(3), &cells);
    let (other, _) = write_pack(origin(4), &cells);
    assert_eq!(read_pack(&old, &new_pack), Err(PackError::Mismatch));
    assert_eq!(read_pack(&new, &old_pack), Err(PackError::Mismatch));
    assert_eq!(read_pack(&other, &new_pack), Err(PackError::Mismatch));
    assert!(read_pack(&new, &new_pack).is_ok());
}

#[test]
fn arbitrary_bytes_never_panic_and_never_parse_as_a_pack() {
    let (_, pack) = write_pack(origin(3), &sample());
    let mut r = Rng::new(11);
    for _ in 0..20_000 {
        let length = r.below(200) as usize;
        let mut bytes: Vec<u8> = (0..length).map(|_| r.below(256) as u8).collect();
        if length >= 8 && r.below(2) == 0 {
            bytes[..4].copy_from_slice(b"NWTF"); // reach the deeper checks
            bytes[4..8].copy_from_slice(&1u32.to_le_bytes());
        }
        assert!(read_pack(&bytes, &pack).is_err());
    }
}

#[test]
fn cells_check_their_day_against_their_kind() {
    assert!(CellKey::new(subject(1), Kind::DaySeconds, STATS_FIRST_DAY).is_some());
    assert!(CellKey::new(subject(1), Kind::DaySeconds, STATS_FIRST_DAY - 1).is_none());
    assert!(CellKey::new(subject(1), Kind::DaySeconds, 0).is_none());
    assert!(CellKey::new(subject(1), Kind::ForwardPageTurns, 0).is_some());
    assert!(CellKey::new(subject(1), Kind::Sessions, STATS_FIRST_DAY).is_none());
    assert!(CellKey::new(subject(1), Kind::BookSeconds, 0).is_some());
    assert!(CellKey::new(subject(1), Kind::BookSeconds, STATS_FIRST_DAY).is_none());
    // Month cells sit on the library subject, within the trusted months.
    assert!(CellKey::new([0; 16], Kind::MonthBucket3Seconds, LAST_MONTH).is_some());
    assert!(CellKey::new([0; 16], Kind::MonthPages, FIRST_MONTH - 1).is_none());
    assert!(CellKey::new(subject(1), Kind::MonthPages, FIRST_MONTH).is_none());
}

#[test]
fn a_shard_keeps_each_cells_max_and_reports_when_full() {
    let mut shard = Shard::<2>::default();
    assert_eq!(shard.absorb(turns(1), 5), Ok(()));
    assert_eq!(shard.absorb(turns(1), 3), Ok(()), "a stale publish never lowers");
    assert_eq!(shard.absorb(day_seconds(1, 1), 0), Ok(()), "a zero cell takes no room");
    assert_eq!(shard.absorb(day_seconds(1, 1), 60), Ok(()));
    assert_eq!(shard.absorb(turns(2), 1), Err(ShardFull));
    assert_eq!(shard.cells(), [(day_seconds(1, 1), 60), (turns(1), 5)]);
    assert_eq!(shard.get(&turns(2)), 0);
}

#[test]
fn native_reading_is_the_card_above_its_fence() {
    let fence = sample();
    let mut now = fence.clone();
    *now.get_mut(&day_seconds(1, 2)).expect("cell") += 50;
    now.insert(day_seconds(3, 1), 70);
    *now.get_mut(&turns(2)).expect("cell") -= 1; // below its fence: nothing
    now.insert(import_seconds(1), 5000); // imports publish to their own shards
    let reading: Cells = native(now, fence).map(|cell| cell.expect("ascending")).collect();
    assert_eq!(reading, Cells::from([(day_seconds(1, 2), 50), (day_seconds(3, 1), 70)]));
}

#[test]
fn unordered_cells_are_refused_rather_than_read_past_their_fence() {
    let fence = sample();
    let local = [(turns(1), 10), (day_seconds(1, 1), 700)];
    let result: Vec<_> = native(local, fence.clone()).collect();
    assert_eq!(result.last(), Some(&Err(Unordered)));
    let unordered_fence = [(turns(1), 9), (day_seconds(1, 1), 600)];
    let result: Vec<_> = native(fence, unordered_fence).collect();
    assert!(result.contains(&Err(Unordered)));
    // An unordered fence tail past the last local cell still fails the stream.
    let result: Vec<_> = native([(day_seconds(1, 1), 600)], unordered_fence).collect();
    assert_eq!(result.last(), Some(&Err(Unordered)));
}

#[test]
fn the_creator_is_a_domain_separated_hash_of_the_device_id() {
    let mut seen = Vec::new();
    let tag = Creator::of_device(b"device-1", |input, digest| {
        seen = input.to_vec();
        digest.fill(0xab);
        true
    });
    assert_eq!(seen, b"newt-stats-creatordevice-1".to_vec());
    assert_eq!(tag.map(|t| *t.bytes()), Some([0xab; 16]));
    assert_eq!(Creator::of_device(b"device-1", |_, _| false), None);
    assert_eq!(Creator::of_device(b"", |_, _| true), None);
    assert_eq!(Creator::of_device(&[1; 65], |_, _| true), None);
}

#[test]
fn a_pack_is_named_by_its_origin() {
    let origin = Origin::new([0x12, 0x34, 0x56, 0x78, 0x9a, 0xbc, 0xde, 0xf0, 0, 0, 0, 0, 0, 0, 0, 1]).expect("origin");
    assert_eq!(lineage::pack_namespace(&origin).as_str(), "sy123456789abcd");
}

/// One Stats namespace per name, two slots each, like the card's NRS files.
#[derive(Default)]
struct Medium {
    records: HashMap<String, HashMap<String, Vec<u8>>>,
    current: String,
    unavailable: bool,
}

impl Backend for Medium {
    fn begin(&mut self, name: &str, readonly: bool) -> StorageOpen {
        self.current = name.to_string();
        if self.unavailable {
            return StorageOpen::Failed;
        }
        if readonly && !self.records.contains_key(name) {
            return StorageOpen::Missing;
        }
        self.records.entry(name.to_string()).or_default();
        StorageOpen::Opened
    }
    fn end(&mut self) {}
    fn read_blob(&mut self, key: &str, output: &mut [u8]) -> BlobRead {
        let Some(bytes) = self.records.get(&self.current).and_then(|record| record.get(key)) else {
            return BlobRead::Missing;
        };
        let size = bytes.len().min(output.len());
        output[..size].copy_from_slice(&bytes[..size]);
        BlobRead::Present(bytes.len())
    }
    fn put_bytes(&mut self, _: DurableWrite, key: &str, bytes: &[u8]) -> usize {
        self.records.entry(self.current.clone()).or_default().insert(key.to_string(), bytes.to_vec());
        bytes.len()
    }
    fn readback_durable(&self) -> bool {
        true
    }
}

impl StatsBackend for Medium {
    fn reading_state_unavailable(&self) -> bool {
        false
    }
    fn set_aside(&mut self, _: &str) -> bool {
        false
    }
    fn repair_in_place(&mut self, _: &str, _: &[u8]) -> bool {
        false
    }
}

fn save(medium: &mut Medium, lineage: &Lineage) -> StatsSave {
    let effects = StatsStore::<Medium>::begin_effects(None).expect("effects");
    StatsStore::new(medium).save_lineage(&effects, lineage)
}

fn load(medium: &mut Medium) -> Result<Option<Lineage>, StatsLoad> {
    StatsStore::new(medium).load_lineage()
}

fn slot<'a>(medium: &'a mut Medium, name: &str) -> &'a mut Vec<u8> {
    medium.records.get_mut(lineage::NAMESPACE).and_then(|record| record.get_mut(name)).expect("slot")
}

fn slot0(medium: &mut Medium) -> &mut Vec<u8> {
    slot(medium, "slot0")
}

fn forked() -> Lineage {
    let (_, first) = write_pack(origin(1), &sample());
    let (_, second) = write_pack(origin(2), &sample());
    let seeded = Lineage::start(None, creator(1), first).expect("seed");
    Lineage::start(Some(&seeded), creator(2), second).expect("fork")
}

#[test]
fn a_lineage_round_trips_through_its_two_slot_record() {
    let mut medium = Medium::default();
    assert_eq!(load(&mut medium), Ok(None));
    let lineage = forked();
    assert_eq!(save(&mut medium, &lineage), StatsSave::Saved);
    assert_eq!(load(&mut medium), Ok(Some(lineage)));
    let published = lineage.without_handoffs();
    assert_eq!(save(&mut medium, &published), StatsSave::Saved);
    assert_eq!(load(&mut medium), Ok(Some(published)));
}

/// Both slots hold the newest lineage, so one damaged slot never rolls a
/// fork back to the seed it replaced.
#[test]
fn a_lineage_survives_either_slot_damaged() {
    let (_, first) = write_pack(origin(1), &sample());
    let seeded = Lineage::start(None, creator(1), first).expect("seed");
    for damaged in ["slot0", "slot1"] {
        let mut medium = Medium::default();
        assert_eq!(save(&mut medium, &seeded), StatsSave::Saved);
        assert_eq!(save(&mut medium, &forked()), StatsSave::Saved);
        slot(&mut medium, damaged)[40] ^= 1;
        assert_eq!(load(&mut medium), Ok(Some(forked())), "{damaged} damaged");
    }
}

/// Reseeding would fence history an origin already published as new legacy.
#[test]
fn a_damaged_lineage_blocks_sync_instead_of_reseeding() {
    let mut medium = Medium::default();
    assert_eq!(save(&mut medium, &forked()), StatsSave::Saved);
    slot(&mut medium, "slot0")[40] ^= 1;
    slot(&mut medium, "slot1")[40] ^= 1;
    assert_eq!(load(&mut medium), Err(StatsLoad::Corrupt));
    medium.unavailable = true;
    assert_eq!(load(&mut medium), Err(StatsLoad::Unavailable));
}

#[test]
fn a_newer_lineage_is_unsupported_and_blocks_sync() {
    let mut medium = Medium::default();
    assert_eq!(save(&mut medium, &forked()), StatsSave::Saved);
    for name in ["slot0", "slot1"] {
        let record = slot(&mut medium, name);
        put32(record, 4, 2);
        reseal(record);
    }
    assert_eq!(load(&mut medium), Err(StatsLoad::Unsupported));
}

#[test]
fn a_well_sealed_lineage_that_repeats_an_origin_is_corrupt() {
    let mut medium = Medium::default();
    let lineage = forked();
    assert_eq!(save(&mut medium, &lineage), StatsSave::Saved);
    let record = slot0(&mut medium);
    // The hand-off names the current origin: its reading would publish twice.
    let current: Vec<u8> = record[28..52].to_vec();
    record[80..104].copy_from_slice(&current);
    reseal(record);
    slot(&mut medium, "slot1")[40] ^= 1;
    assert_eq!(load(&mut medium), Err(StatsLoad::Corrupt));
}

#[test]
fn a_well_sealed_lineage_with_legacy_after_the_first_origin_is_corrupt() {
    let mut medium = Medium::default();
    assert_eq!(save(&mut medium, &forked()), StatsSave::Saved);
    let record = slot0(&mut medium);
    // Swap the hand-off and the fence: legacy's origin is now the fence.
    let (fence, handoff): (Vec<u8>, Vec<u8>) = (record[28..52].to_vec(), record[80..104].to_vec());
    record[28..52].copy_from_slice(&handoff);
    record[80..104].copy_from_slice(&fence);
    reseal(record);
    slot(&mut medium, "slot1")[40] ^= 1;
    assert_eq!(load(&mut medium), Err(StatsLoad::Corrupt));
}

#[test]
fn a_well_sealed_lineage_with_a_malformed_field_is_corrupt() {
    for (at, edit) in [
        (76, &[HANDOFFS as u8 + 1][..]), // more hand-offs than the record holds
        (77, &[1]),                      // reserved byte set
        (104, &[1]),                     // a hand-off slot past the count
        (68, &[9]),                      // legacy's origin opens the chain as another pack
    ] {
        let mut medium = Medium::default();
        assert_eq!(save(&mut medium, &forked()), StatsSave::Saved);
        let record = slot0(&mut medium);
        record[at..at + edit.len()].copy_from_slice(edit);
        reseal(record);
        slot(&mut medium, "slot1")[40] ^= 1;
        assert_eq!(load(&mut medium), Err(StatsLoad::Corrupt), "offset {at} = {edit:?}");
    }
}

#[test]
fn a_replaced_origin_keeps_legacy_and_hand_offs_and_round_trips() {
    let packs: Vec<_> = (1..=3).map(|id| write_pack(origin(id), &sample()).1).collect();
    let seeded = Lineage::start(None, creator(1), packs[0]).expect("seed");
    assert_eq!(seeded.replace(creator(2), packs[0]), None, "an origin in use is refused");
    let replaced = seeded.replace(creator(2), packs[1]).expect("replace");
    assert_eq!((replaced.legacy(), replaced.fence(), replaced.handoffs().count()), (&packs[0], &packs[1], 0));
    let mut medium = Medium::default();
    assert_eq!(save(&mut medium, &replaced), StatsSave::Saved);
    assert_eq!(load(&mut medium), Ok(Some(replaced)));
    // A pending hand-off now ends at the new fence, which holds the same cells.
    let moved = forked().replace(creator(3), packs[2]).expect("replace");
    assert_eq!(moved.handoffs().map(|h| (h.from, h.to)).collect::<Vec<_>>(), [(packs[0], packs[2])]);
}

#[test]
fn mount_keeps_only_the_creators_own_origin() {
    let (_, pack) = write_pack(origin(1), &sample());
    let lineage = Lineage::start(None, creator(1), pack).expect("seed");
    assert_eq!(lineage::mount(None, &creator(1), false), Mount::Start);
    assert_eq!(lineage::mount(None, &creator(1), true), Mount::Blocked, "packs without a lineage");
    assert_eq!(lineage::mount(Some(&lineage), &creator(1), true), Mount::Keep);
    assert_eq!(lineage::mount(Some(&lineage), &creator(2), true), Mount::Start);
    assert_eq!(lineage.legacy(), lineage.fence());
    assert_eq!(Lineage::start(Some(&lineage), creator(2), pack), None, "an origin in use is refused");
}

#[test]
fn a_fork_keeps_legacy_and_chains_its_hand_offs() {
    // One fork more than the card holds: the oldest hand-off drops.
    let packs: Vec<_> = (1..=HANDOFFS as u8 + 2).map(|id| write_pack(origin(id), &sample()).1).collect();
    let mut lineage = Lineage::start(None, creator(1), packs[0]).expect("seed");
    for (at, pack) in packs.iter().enumerate().skip(1) {
        lineage = Lineage::start(Some(&lineage), creator(at as u8 + 1), *pack).expect("fork");
        assert_eq!(lineage.legacy(), &packs[0]);
    }
    let handoffs: Vec<_> = lineage.handoffs().map(|h| (h.from, h.to)).collect();
    let chained: Vec<_> = packs[1..].windows(2).map(|pair| (pair[0], pair[1])).collect();
    assert_eq!(handoffs.len(), HANDOFFS);
    assert_eq!(handoffs, chained);
    assert_eq!(lineage.without_handoffs().handoffs().count(), 0);
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Readers outside Rust pin these bytes too; changing them is a format change.
#[test]
fn a_pack_and_a_lineage_keep_their_wire_bytes() {
    let (pack, _) = write_pack(origin(7), &sample());
    let mut medium = Medium::default();
    assert_eq!(save(&mut medium, &forked()), StatsSave::Saved);
    let record = &medium.records[lineage::NAMESPACE]["slot0"];
    assert_eq!(hex(&pack), "4e5754460100000007070707070707070707070707070707000000000000000000000000000000000700f95ef00000000100000000000000000000000000000001001a25580200000100000000000000000000000000000001001b252c0100000100000000000000000000000000000003000000090000000200000000000000000000000000000001001a257800000002000000000000000000000000000000030000000400000006000000eb419f2f");
    assert_eq!(hex(record), "4e5754590100000001000000020202020202020202020202020202020202020202020202020202020202020206000000db25b75901010101010101010101010101010101060000006bb9fa180100000001010101010101010101010101010101060000006bb9fa180000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000009a76cc38");
}
