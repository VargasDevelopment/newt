// SPDX-License-Identifier: MIT

//! Focused fixtures for reading_state.rs on the in-memory FAT model. The
//! language-independent protocol (cases.json) carries C++ parity and the
//! independently encoded expectations; these pin the policy's key edges.
use super::model::{Effect, Fault, Model, Op};
use super::*;
use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec;
use alloc::vec::Vec;
use newt_core::durable::{Commit, SleepScreenCodec, commit_bytes, commit_publish};
use newt_core::stats_service_backend::NamespaceBackend;

const STATE: &str = "data/newt-sd/Newt/State";
const SELECTED: &str = "data/newt-sd/Newt/State/newt-selected.nrs";

struct Card(bool);

impl<N: crate::Native> StateMedium<N> for Card {
    const STATE: &'static str = STATE;
    const STATS: &'static str = "data/newt-sd/Newt/Stats";
    fn release_pages_for_state(&mut self) {}
    fn mount(&mut self, _: Option<&mut N>) -> bool {
        self.0
    }
}

/// The plain NVS backend's exact two-step read (nvs_blob_backend.h) over an
/// in-memory store, for fixtures only; the protocol driver runs the
/// production NvsBlobBackend instead. Every write is counted.
#[derive(Default)]
pub struct NvsStore {
    pub spaces: BTreeMap<String, BTreeMap<String, Vec<u8>>>,
    pub writes: u32,
}

pub struct Nvs<'a> {
    pub store: &'a mut NvsStore,
    open: Option<String>,
}

impl<'a> Nvs<'a> {
    pub fn new(store: &'a mut NvsStore) -> Self {
        Self { store, open: None }
    }
}

impl newt_core::durable::Backend for Nvs<'_> {
    fn begin(&mut self, namespace: &str, readonly: bool) -> newt_core::durable::StorageOpen {
        use newt_core::durable::StorageOpen;
        self.open = None;
        if readonly && !self.store.spaces.contains_key(namespace) {
            return StorageOpen::Missing;
        }
        self.store.spaces.entry(namespace.to_string()).or_default();
        self.open = Some(namespace.to_string());
        StorageOpen::Opened
    }

    fn end(&mut self) {
        self.open = None;
    }

    fn read_blob(&mut self, key: &str, output: &mut [u8]) -> newt_core::durable::BlobRead {
        use newt_core::durable::BlobRead;
        let Some(space) = self
            .open
            .as_ref()
            .and_then(|name| self.store.spaces.get(name))
        else {
            return BlobRead::Failed;
        };
        let Some(bytes) = space.get(key) else {
            return BlobRead::Missing;
        };
        if bytes.len() == output.len() {
            output.copy_from_slice(bytes);
        }
        BlobRead::Present(bytes.len())
    }

    fn put_bytes(
        &mut self,
        _permit: newt_core::durable::DurableWrite,
        key: &str,
        bytes: &[u8],
    ) -> usize {
        self.store.writes += 1;
        let Some(name) = self.open.clone() else {
            return 0;
        };
        self.store
            .spaces
            .entry(name)
            .or_default()
            .insert(key.to_string(), bytes.to_vec());
        bytes.len()
    }

    fn readback_durable(&self) -> bool {
        true
    }
}

struct Bench {
    facts: StateFacts,
    card: Card,
    model: Model,
    nvs: NvsStore,
}

type Router<'a> = ReadingStateRouter<'a, Nvs<'a>, Model, Card>;

impl Bench {
    fn new() -> Self {
        let mut model = Model::default();
        model
            .dirs
            .extend(["data".to_string(), "data/newt-sd".to_string()]);
        Self {
            facts: StateFacts::new(),
            card: Card(true),
            model,
            nvs: NvsStore::default(),
        }
    }

    fn router(&mut self) -> Router<'_> {
        ReadingStateRouter::new(
            Nvs::new(&mut self.nvs),
            &mut self.facts,
            &mut self.card,
            &mut self.model,
        )
    }

    fn no_card_router(&mut self) -> Router<'_> {
        ReadingStateRouter::new_unmounted(
            Nvs::new(&mut self.nvs),
            &mut self.facts,
            &mut self.card,
        )
    }

    fn fault(&mut self, op: Op, first: u32, count: u32, effect: Effect, min: usize) {
        self.model
            .faults
            .push(Fault::new(op, first, count, effect, min));
    }

    fn durable(&self, path: &str) -> &[u8] {
        &self.model.files[path].durable
    }
}

fn record(key: &str, generation: u32, payload: &[u8]) -> [u8; RECORD_BYTES] {
    let mut record = [0; RECORD_BYTES];
    record[HEADER_BYTES..HEADER_BYTES + payload.len()].copy_from_slice(payload);
    assert!(seal(
        &mut record,
        b"NRSK",
        key.as_bytes(),
        payload.len(),
        generation
    ));
    record
}

/// A State file: header plus (key index, copy, record) entries.
fn file(namespace: &str, records: &[(usize, usize, [u8; RECORD_BYTES])]) -> alloc::vec::Vec<u8> {
    let mut bytes = vec![0; FILE_BYTES];
    let mut first = [0; RECORD_BYTES];
    assert!(header(&mut first, namespace.as_bytes()));
    bytes[..RECORD_BYTES].copy_from_slice(&first);
    for (key, copy, record) in records {
        let at = copy_offset(*key, *copy) as usize;
        bytes[at..at + RECORD_BYTES].copy_from_slice(record);
    }
    bytes
}

fn plant(model: &mut Model, path: &str, bytes: Vec<u8>) {
    model.dirs.extend(
        path.match_indices('/')
            .map(|(at, _)| path[..at].to_string()),
    );
    model.files.insert(
        path.to_string(),
        model::File {
            durable: bytes.clone(),
            readable: bytes,
        },
    );
}

fn read(router: &mut Router<'_>, key: &str, capacity: usize) -> (BlobRead, Vec<u8>) {
    let mut output = vec![0xa5; capacity];
    let result = router.read_blob(key, &mut output);
    (result, output)
}

fn commit(router: &mut Router<'_>, key: &str, bytes: &[u8]) -> Commit {
    let mut readback = vec![0; bytes.len()];
    commit_bytes(router, key, bytes, &mut readback)
}

#[test]
fn fresh_namespace_is_created_and_read_back_without_nvs_writes() {
    let mut bench = Bench::new();
    {
        let mut router = bench.router();
        assert_eq!(router.begin("newt_selected", false), StorageOpen::Opened);
        assert_eq!(commit(&mut router, "slot0", b"book"), Commit::Saved);
        assert_eq!(
            read(&mut router, "slot0", 4),
            (BlobRead::Present(4), b"book".to_vec())
        );
        assert!(router.readback_durable());
        router.end();
    }
    assert_eq!(
        bench.durable(SELECTED),
        file("newt_selected", &[(1, 0, record("slot0", 1, b"book"))])
    );
    // The O_EXCL temp was renamed into place; nothing else was left behind.
    assert_eq!(bench.model.files.len(), 1);
    assert_eq!(bench.nvs.writes, 0);
}

#[test]
fn lost_sync_never_overwrites_the_only_durable_copy() {
    let mut bench = Bench::new();
    plant(
        &mut bench.model,
        SELECTED,
        file("newt_selected", &[(1, 0, record("slot0", 1, b"AAAA"))]),
    );
    // B's sync fails with its bytes readable; the retry's record write tears.
    bench.fault(Op::Sync, 1, 1, Effect::Errno("EIO"), 0);
    bench.fault(Op::Write, 2, 1, Effect::Tear(40), RECORD_BYTES);
    {
        let mut router = bench.router();
        assert_eq!(router.begin("newt_selected", false), StorageOpen::Opened);
        assert_eq!(commit(&mut router, "slot0", b"BBBB"), Commit::Unconfirmed);
        assert!(!router.readback_durable());
        // Power is lost mid-transaction: no close may drain buffered bytes.
        router.state.io.native.as_deref_mut().unwrap().power();
    }
    bench.facts = StateFacts::new();
    let mut router = bench.router();
    assert_eq!(router.begin("newt_selected", true), StorageOpen::Opened);
    // The barrier made B durable before the retry targeted A's copy.
    assert_eq!(
        read(&mut router, "slot0", 4),
        (BlobRead::Present(4), b"BBBB".to_vec())
    );
}

#[test]
fn signed_wrapping_generations_pick_the_newest_copy() {
    let mut bench = Bench::new();
    let wrapped = [
        (1, 0, record("slot0", u32::MAX, b"old")),
        (1, 1, record("slot0", 0, b"new")),
    ];
    // A half-range gap is not newer: the tie-breaking first copy wins.
    let half = [
        (2, 0, record("slot1", 0, b"one")),
        (2, 1, record("slot1", 1 << 31, b"two")),
    ];
    let mut records = wrapped.to_vec();
    records.extend(half);
    plant(&mut bench.model, SELECTED, file("newt_selected", &records));
    let mut router = bench.router();
    assert_eq!(router.begin("newt_selected", true), StorageOpen::Opened);
    assert_eq!(read(&mut router, "slot0", 3).1, b"new");
    assert_eq!(read(&mut router, "slot1", 3).1, b"one");
}

#[test]
fn foreign_records_fail_closed_and_damaged_copies_are_ignored() {
    let mut bench = Bench::new();
    let mut torn = record("slot0", 9, b"torn");
    torn[RECORD_BYTES - 1] ^= 1;
    let records = [
        (1, 0, record("slot0", 2, b"good")),
        (1, 1, torn),
        (2, 1, record("slot0", 1, b"misfiled")),
    ];
    plant(&mut bench.model, SELECTED, file("newt_selected", &records));
    let mut router = bench.router();
    assert_eq!(router.begin("newt_selected", false), StorageOpen::Opened);
    assert_eq!(read(&mut router, "slot0", 4).1, b"good");
    assert_eq!(read(&mut router, "slot1", 8).0, BlobRead::Failed);
    assert_eq!(commit(&mut router, "slot1", b"x"), Commit::Unconfirmed);
}

#[test]
fn interrupted_reads_retry_at_most_four_calls() {
    for (interruptions, expected) in [(3, BlobRead::Present(4)), (4, BlobRead::Failed)] {
        let mut bench = Bench::new();
        plant(
            &mut bench.model,
            SELECTED,
            file("newt_selected", &[(1, 0, record("slot0", 1, b"page"))]),
        );
        let mut router = bench.router();
        assert_eq!(router.begin("newt_selected", true), StorageOpen::Opened);
        let model = router.state.io.native.as_deref_mut().unwrap();
        model.faults.push(Fault::new(
            Op::Read,
            1,
            interruptions,
            Effect::Errno("EINTR"),
            0,
        ));
        assert_eq!(read(&mut router, "slot0", 4).0, expected);
        assert!(!router.reading_state_unavailable());
    }
}

#[test]
fn only_medium_errors_mark_the_card_unavailable() {
    for (errno, unavailable) in [("EIO", true), ("ENODEV", true), ("ENFILE", false)] {
        let mut bench = Bench::new();
        plant(&mut bench.model, SELECTED, file("newt_selected", &[]));
        bench.fault(Op::Open, 1, 1, Effect::Errno(errno), 0);
        let mut router = bench.router();
        assert_eq!(router.begin("newt_selected", false), StorageOpen::Failed);
        assert_eq!(router.reading_state_unavailable(), unavailable, "{errno}");
    }
    let mut bench = Bench::new();
    bench.card.0 = false;
    let mut router = bench.router();
    assert_eq!(router.begin("newt_clock", true), StorageOpen::Missing);
    assert!(router.reading_state_unavailable());
}

#[test]
fn removing_a_record_answers_whether_the_card_still_holds_it() {
    let mut bench = Bench::new();
    plant(&mut bench.model, SELECTED, file("newt_selected", &[]));
    bench.fault(Op::Unlink, 1, 1, Effect::Errno("EISDIR"), 0);
    let mut router = bench.router();
    assert!(!router.remove("newt_selected") && !router.absent("newt_selected"));
    assert!(router.remove("newt_selected") && router.absent("newt_selected"));
    assert!(router.remove("newt_selected"), "a missing file is removed");
    assert!(!router.remove("newt_prefs"), "NVS names are not card files");
    drop(router);
    assert!(!bench.no_card_router().remove("newt_selected"));
}

#[test]
fn no_card_fails_state_closed_keeps_nvs_and_hands_its_facts_to_the_mounted_router() {
    let mut bench = Bench::new();
    bench.card.0 = false;
    let mut published = 0;
    {
        let mut router = bench.no_card_router();
        assert_eq!(router.begin("newt_selected", true), StorageOpen::Missing);
        // The failed commit leaves the published Sleep screen choice alone.
        assert_eq!(
            commit_publish::<_, SleepScreenCodec, 20>(&mut router, 7, &mut published),
            Commit::Unconfirmed
        );
        assert_eq!(router.begin("newt_stats", false), StorageOpen::Failed);
        assert!(!router.repair_in_place("newt_stats", b"ledger"));
        assert!(!router.for_each_namespace("nb", &mut |_, _| true));
        assert_eq!(router.state_folder(), StorageOpen::Failed);
        assert_eq!(router.begin("newt_reader", false), StorageOpen::Opened);
        assert_eq!(commit(&mut router, "slot0", b"nvs"), Commit::Saved);
        assert!(router.reading_state_unavailable());
    }
    assert_eq!(published, 0);
    assert_eq!(bench.nvs.writes, 1);
    assert!(bench.nvs.spaces.keys().eq(["newt_reader"]));
    // Board mounted the card: the mounted router keeps the boot's facts and
    // does no I/O until asked.
    bench.card.0 = true;
    let mut router = bench.router();
    assert!(router.reading_state_unavailable());
    assert!(
        router
            .state
            .io
            .native
            .as_deref()
            .is_some_and(|model| model.trace.is_empty())
    );
    assert_eq!(router.begin("newt_sleep", true), StorageOpen::Missing);
    assert!(!router.reading_state_unavailable());
}

#[test]
fn missing_native_io_is_an_unavailable_medium_even_if_a_mount_is_claimed() {
    let mut bench = Bench::new();
    let mut space = BTreeMap::new();
    space.insert("slot0".to_string(), b"old".to_vec());
    bench.nvs.spaces.insert("newt_zone".to_string(), space);
    {
        // Card(true) without native I/O: a medium that misreports a mount.
        let mut router = bench.no_card_router();
        assert_eq!(router.begin("newt_zone", true), StorageOpen::Failed);
        assert!(router.reading_state_unavailable());
        assert_eq!(router.begin("newt_zone", false), StorageOpen::Failed);
        assert_eq!(router.state_folder(), StorageOpen::Failed);
        assert!(!router.for_each_namespace("nb", &mut |_, _| true));
    }
    assert_eq!(bench.nvs.writes, 0);
    assert!(bench.model.trace.is_empty());
}

#[test]
fn damaged_progress_can_be_replaced_but_damaged_acknowledgements_are_preserved() {
    let mut bench = Bench::new();
    let progress = "nb0000000000001";
    let acknowledgement = "na0000000000000000000000000001";
    let progress_path = alloc::format!("{STATE}/{progress}.nrs");
    let ack_path = alloc::format!("{STATE}/{acknowledgement}.nrs");
    let damaged = vec![3; FILE_BYTES];
    plant(&mut bench.model, &progress_path, damaged.clone());
    plant(&mut bench.model, &ack_path, damaged.clone());
    {
        let mut router = bench.router();
        assert_eq!(router.begin(progress, true), StorageOpen::Missing);
        assert_eq!(router.begin(progress, false), StorageOpen::Opened);
        assert_eq!(commit(&mut router, "slot0", b"place"), Commit::Saved);
        assert_eq!(router.begin(acknowledgement, false), StorageOpen::Damaged);
    }
    let evidence = alloc::format!("{progress_path}.00000002.bad");
    assert_eq!(bench.durable(&evidence), damaged);
    assert_eq!(bench.durable(&ack_path), damaged);
}

#[test]
fn damaged_statistics_wait_for_an_explicit_repair_with_evidence() {
    let mut bench = Bench::new();
    let stats = "data/newt-sd/Newt/Stats/newt-stats.nrs";
    plant(&mut bench.model, stats, vec![3; 100]);
    bench.model.dirs.insert(STATE.to_string());
    {
        let mut router = bench.router();
        assert_eq!(router.begin("newt_stats", false), StorageOpen::Damaged);
        assert!(router.repair_in_place("newt_stats", b"ledger"));
    }
    assert_eq!(
        bench.durable(stats),
        file("newt_stats", &[(1, 0, record("slot0", 1, b"ledger"))])
    );
    let evidence = "data/newt-sd/Newt/Stats/newt-stats.nrs.00000001.bad";
    assert_eq!(bench.durable(evidence), vec![3; 100]);
}

#[test]
fn listing_visits_only_numbered_records_and_stops_on_request() {
    let mut bench = Bench::new();
    for name in ["nb0000000000001", "nb0000000000002", "sb0000000000003"] {
        plant(
            &mut bench.model,
            &alloc::format!("{STATE}/{name}.nrs"),
            vec![],
        );
    }
    for other in [
        "nb0000000000004.nrs.0000000a.tmp",
        "nb000000000000X.nrs",
        "newt-selected.nrs",
    ] {
        plant(&mut bench.model, &alloc::format!("{STATE}/{other}"), vec![]);
    }
    let mut router = bench.router();
    let mut seen = Vec::new();
    assert!(router.for_each_namespace("nb", &mut |_, name| {
        seen.push(name.to_string());
        true
    }));
    assert_eq!(seen, ["nb0000000000001", "nb0000000000002"]);
    assert!(!router.for_each_namespace("nb", &mut |_, _| false));
    assert!(!router.for_each_namespace("st", &mut |_, _| true));
    assert!(!router.for_each_namespace("xx", &mut |_, _| true));
    // No Stats folder yet: an empty listing for sb and sm.
    assert!(router.for_each_namespace("sb", &mut |_, _| false));
    assert!(router.for_each_namespace("sm", &mut |_, _| false));
}

#[test]
fn sm_listing_admits_only_valid_month_archives_and_checks_cancel_on_every_entry() {
    const STATS: &str = "data/newt-sd/Newt/Stats";
    let mut bench = Bench::new();
    for valid in ["sm202601.nrs", "sm202706.nrs", "sm209912.nrs"] {
        plant(&mut bench.model, &alloc::format!("{STATS}/{valid}"), vec![]);
    }
    for rejected in [
        "sm202512.nrs",
        "sm210001.nrs",
        "sm202600.nrs",
        "sm202613.nrs",
        "sm20261a.nrs",
        "SM202601.nrs",
        "sm202601.NRS",
        "sm202601.nrs.00000001.tmp",
        "sm202601.nrs.00000001.bad",
        "sm20261.nrs",
        "sm2026010.nrs",
        "sb0000000000001.nrs",
        "newt-stats.nrs",
    ] {
        plant(&mut bench.model, &alloc::format!("{STATS}/{rejected}"), vec![]);
    }

    let mut router = bench.router();
    let mut seen = Vec::new();
    assert!(router.for_each_namespace("sm", &mut |_, name| {
        seen.push(name.to_string());
        true
    }));
    assert_eq!(seen, ["sm202601", "sm202706", "sm209912"]);

    // Cancellation must fire on skipped non-matching entries (before reaching sm202601)
    // and still close the directory listing cleanly.
    let mut cancel_checks = 0usize;
    let mut visited = 0usize;
    assert!(!router.for_each_namespace_cancellable(
        "sm",
        &mut || {
            cancel_checks += 1;
            cancel_checks >= 2
        },
        &mut |_, _| {
            visited += 1;
            true
        },
    ));
    assert_eq!(cancel_checks, 2);
    assert_eq!(visited, 0);
    drop(router);
    assert!(
        bench
            .model
            .trace
            .last()
            .is_some_and(|line| line.starts_with("closedir "))
    );
}

#[test]
fn listing_enforces_bounded_entry_cap_and_closes_handle() {
    const STATS: &str = "data/newt-sd/Newt/Stats";
    let mut bench = Bench::new();
    bench.model.dirs.insert(STATS.to_string());
    for i in 0..MAX_LISTING_ENTRIES {
        let path = alloc::format!("{STATS}/skip-{i:05}");
        bench.model.files.insert(path, model::File::default());
    }
    {
        let mut router = bench.router();
        assert!(router.for_each_namespace_cancellable("sm", &mut || false, &mut |_, _| true));
    }
    bench.model.files.insert(
        alloc::format!("{STATS}/skip-{MAX_LISTING_ENTRIES:05}"),
        model::File::default(),
    );
    bench.model.trace.clear();
    {
        let mut router = bench.router();
        assert!(!router.for_each_namespace_cancellable("sm", &mut || false, &mut |_, _| true));
        // Ordinary "sm" listing is also bounded by the archive cap.
        assert!(!router.for_each_namespace("sm", &mut |_, _| true));
        // Cancellation is checked before the cap on the overflow entry itself.
        let mut checks = 0usize;
        let mut cancelled_on_overflow = false;
        assert!(!router.for_each_namespace_cancellable(
            "sm",
            &mut || {
                checks += 1;
                if checks > MAX_LISTING_ENTRIES {
                    cancelled_on_overflow = true;
                    true
                } else {
                    false
                }
            },
            &mut |_, _| true,
        ));
        assert!(cancelled_on_overflow);
        assert_eq!(checks, MAX_LISTING_ENTRIES + 1);
        // Existing unbounded listing (e.g. CrossInk "ci") is unaffected by the recovery cap.
        assert!(router.for_each_namespace("ci", &mut |_, _| true));
    }
    assert!(
        bench
            .model
            .trace
            .last()
            .is_some_and(|line| line.starts_with("closedir "))
    );
}

#[test]
fn corrupt_ledger_recovers_archives_across_cold_boot_via_sd_router() {
    use newt_core::reading_stats::{
        FIRST_MONTH, LEDGER_BYTES, StatsMonth, StatsState, empty_stats_month, encode_month,
    };
    use newt_core::reading_stats_service::{StatsResult, seed_stats};
    use newt_core::reading_stats_store::{StatsLoad, StatsStore};

    const STATS: &str = "data/newt-sd/Newt/Stats";
    let mut bench = Bench::new();
    let mut jan = empty_stats_month(FIRST_MONTH);
    jan.day_seconds[3] = 300;
    jan.bucket_seconds[0] = 300;
    jan.pages = 5;
    let mut mar = empty_stats_month(FIRST_MONTH + 2);
    mar.day_seconds[9] = 600;
    mar.bucket_seconds[2] = 600;
    mar.pages = 12;
    plant(
        &mut bench.model,
        &alloc::format!("{STATS}/sm202601.nrs"),
        file("sm202601", &[(1, 0, record("slot0", 1, &encode_month(&jan, 1)))]),
    );
    let corrupt_feb = vec![0x77; FILE_BYTES];
    plant(
        &mut bench.model,
        &alloc::format!("{STATS}/sm202602.nrs"),
        corrupt_feb.clone(),
    );
    plant(
        &mut bench.model,
        &alloc::format!("{STATS}/sm202603.nrs"),
        file("sm202603", &[(1, 0, record("slot0", 1, &encode_month(&mar, 1)))]),
    );
    let bad_ledger = [0xee; LEDGER_BYTES];
    plant(
        &mut bench.model,
        &alloc::format!("{STATS}/newt-stats.nrs"),
        file(
            "newt_stats",
            &[
                (1, 0, record("slot0", 1, &bad_ledger)),
                (2, 0, record("slot1", 2, &bad_ledger)),
            ],
        ),
    );
    {
        let mut router = bench.router();
        let report = seed_stats(&mut router, None, None);
        assert_eq!((report.result, report.seconds, report.pages), (StatsResult::Done, 900, 17));
    }
    // Cold boot: drop RAM state and buffered writes.
    bench.model.power();
    bench.facts = StateFacts::new();
    // Corrupt ledger was preserved as .bad; corrupt sm202602.nrs was left untouched.
    assert!(
        bench
            .model
            .files
            .keys()
            .any(|k| k.starts_with(&alloc::format!("{STATS}/newt-stats.nrs.")) && k.ends_with(".bad"))
    );
    assert_eq!(bench.durable(&alloc::format!("{STATS}/sm202602.nrs")), corrupt_feb);
    let mut router = bench.router();
    let mut state = StatsState::default();
    assert_eq!(StatsStore::new(&mut router).load_ledger(&mut state), StatsLoad::Loaded);
    let ledger = *state.seeded().unwrap();
    assert_eq!(ledger.oldest_month(), FIRST_MONTH);
    assert_eq!(ledger.newest_month(), FIRST_MONTH + 2);
    assert_eq!(*ledger.month(), mar);
    assert_eq!((ledger.total_seconds(), ledger.total_pages()), (900, 17));
    let mut restored_jan = StatsMonth::default();
    assert_eq!(
        StatsStore::new(&mut router).load_month(FIRST_MONTH, &mut restored_jan),
        StatsLoad::Loaded
    );
    assert_eq!(restored_jan, jan);
}

#[test]
fn pending_barrier_defers_sm_archive_recovery_with_zero_archive_writes() {
    use newt_core::reading_stats::{FIRST_MONTH, MONTH_BYTES, empty_stats_month, encode_month};
    use newt_core::reading_stats_service::{StatsResult, seed_stats};
    use newt_core::wire::{fnv1a, put32};

    const STATS: &str = "data/newt-sd/Newt/Stats";
    let mut bench = Bench::new();
    // Plant an unrelated State file and trigger a failed sync so barrier_owed() is true.
    plant(
        &mut bench.model,
        SELECTED,
        file("newt_selected", &[(1, 0, record("slot0", 1, b"AAAA"))]),
    );
    bench.fault(Op::Sync, 1, 3, Effect::Errno("EIO"), 0);
    {
        let mut router = bench.router();
        assert_eq!(router.begin("newt_selected", false), StorageOpen::Opened);
        assert_eq!(commit(&mut router, "slot0", b"BBBB"), Commit::Unconfirmed);
        router.end();
    }
    bench.model.faults.clear();
    assert!(bench.facts.barrier_owed());

    // Plant an Unsupported (v2) archive and a valid-header corrupt-payload archive.
    let mut v2 = encode_month(&empty_stats_month(FIRST_MONTH), 1);
    put32(&mut v2, 4, 2);
    let sum = fnv1a(&v2[..MONTH_BYTES - 4]);
    put32(&mut v2, MONTH_BYTES - 4, sum);
    let v2_path = alloc::format!("{STATS}/sm202601.nrs");
    let v2_bytes = file("sm202601", &[(1, 0, record("slot0", 1, &v2))]);
    plant(&mut bench.model, &v2_path, v2_bytes.clone());

    let corrupt_path = alloc::format!("{STATS}/sm202602.nrs");
    let corrupt_bytes = file("sm202602", &[(1, 0, record("slot0", 1, &[0xaa; MONTH_BYTES]))]);
    plant(&mut bench.model, &corrupt_path, corrupt_bytes.clone());

    bench.model.trace.clear();
    {
        let mut router = bench.router();
        let report = seed_stats(&mut router, None, None);
        assert_eq!(report.result, StatsResult::Unavailable);
    }
    assert!(
        !bench.model.trace.iter().any(|line| {
            (line.starts_with("open ") && (line.contains("sm202601") || line.contains("sm202602")))
                || line.starts_with("write ")
                || line.starts_with("sync ")
        }),
        "pending barrier opened or wrote sm archives: {:?}",
        bench.model.trace
    );
    assert_eq!(bench.durable(&v2_path), v2_bytes);
    assert_eq!(bench.durable(&corrupt_path), corrupt_bytes);
}

#[test]
fn history_title_survives_power_loss_and_never_aliases_a_digest_prefix() {
    use newt_core::reading_stats_store::{StatsLoad, StatsSave, StatsStore, StatsTitle};
    let mut bench = Bench::new();
    let digest = [0xab; 32];
    let mut other = digest;
    other[31] ^= 1;
    let effects = StatsStore::<Router<'_>>::begin_effects(None).unwrap();
    // A 255-byte OPF capture can cut through the final character too.
    let title = alloc::format!("  A\n{}{}", "a".repeat(93), "界".repeat(60));
    let author = alloc::format!("A\t{}{}", "é".repeat(24), "😀".repeat(60));
    {
        let mut router = bench.router();
        let mut stats = StatsStore::new(&mut router);
        assert_eq!(stats.load_title(&digest, &mut |_, _| panic!()), StatsLoad::Absent);
        for invalid in [&b"  "[..], b"a\0b", b"\xff"] {
            assert_eq!(stats.save_title(&effects, &mut StatsTitle::new(&digest, invalid, b"")), StatsSave::Corrupt);
        }
        assert_eq!(stats.save_title(&effects, &mut StatsTitle::new(&[0; 32], b"A", b"")), StatsSave::Corrupt);
        assert_eq!(stats.save_title(&effects, &mut StatsTitle::new(&digest, &title.as_bytes()[..255],
            &author.as_bytes()[..255])), StatsSave::Saved);
    }
    bench.model.power();
    bench.facts = StateFacts::new();
    let path = "data/newt-sd/Newt/Stats/stababababababa.nrs";
    let first = bench.durable(path).to_vec();
    let at = copy_offset(1, 0) as usize + HEADER_BYTES;
    let bytes = &first[at..at + 232];
    assert_eq!(&bytes[..8], b"NWTL\x01\0\0\0");
    assert_eq!(&bytes[44..48], &[0, 95, 50, 0]);
    assert_eq!(&bytes[48..80], &[0; 32]);
    {
        let mut router = bench.router();
        let mut stats = StatsStore::new(&mut router);
        assert_eq!(stats.load_title(&digest, &mut |t, a| {
            assert_eq!(&t[..2], b"A ");
            assert_eq!(&t[2..], &[b'a'; 93]);
            assert_eq!(&a[..2], b"A ");
            assert_eq!(&a[2..], "é".repeat(24).as_bytes());
        }), StatsLoad::Loaded);
        assert_eq!(stats.load_title(&other, &mut |_, _| panic!()), StatsLoad::Corrupt);
        assert_eq!(stats.save_title(&effects, &mut StatsTitle::new(&other, b"Other", b"")), StatsSave::Corrupt);
    }
    assert_eq!(bench.durable(path), first);
    assert_eq!(bench.nvs.writes, 0);

    // The model and its identifier are opaque to the title reader.
    let mut future = bytes.to_vec();
    future[44] = 1;
    future[48..80].fill(0x42);
    let checksum = newt_core::wire::fnv1a(&future[..228]);
    newt_core::wire::put32(&mut future, 228, checksum);
    plant(&mut bench.model, path, file("stababababababa", &[(1, 0, record("slot0", 1, &future))]));
    assert_eq!(StatsStore::new(&mut bench.router()).load_title(&digest, &mut |t, a| {
        assert_eq!((t.len(), a.len()), (95, 50));
    }), StatsLoad::Loaded);
}

#[test]
fn malformed_or_future_titles_cannot_block_v1_book_facts() {
    use newt_core::reading_stats::{BookFacts, encode_book_facts};
    use newt_core::reading_stats_store::{StatsLoad, StatsSave, StatsStore};
    use newt_core::wire::{fnv1a, put32};
    let mut bench = Bench::new();
    let digest = [0x11; 32];
    let effects = StatsStore::<Router<'_>>::begin_effects(None).unwrap();
    let facts = BookFacts { first_day: 9500, ..BookFacts::default() };
    let sb = encode_book_facts(&digest, &facts, 1);
    assert_eq!(sb.len(), 64);
    assert_eq!(&sb[..8], b"NWTB\x01\0\0\0");
    plant(&mut bench.model, "data/newt-sd/Newt/Stats/sb1111111111111.nrs",
        file("sb1111111111111", &[(1, 0, record("slot0", 1, &sb))]));
    for (index, value) in [(4, 2), (44, 2), (45, 97), (46, 53), (47, 1), (79, 1),
                           (80, 0xff), (80, 0xc2), (80, 0), (80, 9), (81, 1), (227, 1), (228, 1)] {
        let mut bytes = [0; 232];
        bytes[..8].copy_from_slice(b"NWTL\x01\0\0\0");
        bytes[12..44].copy_from_slice(&digest);
        bytes[45] = 1;
        bytes[80] = b'A';
        bytes[index] = value;
        let checksum = fnv1a(&bytes[..228]);
        put32(&mut bytes, 228, checksum ^ u32::from(index == 228));
        plant(&mut bench.model, "data/newt-sd/Newt/Stats/st1111111111111.nrs",
            file("st1111111111111", &[(1, 0, record("slot0", 1, &bytes))]));
        let mut router = bench.router();
        let mut stats = StatsStore::new(&mut router);
        let expected = if index == 4 { StatsLoad::Unsupported } else { StatsLoad::Corrupt };
        assert_eq!(stats.load_title(&digest, &mut |_, _| panic!()), expected);
        let mut restored = BookFacts::default();
        assert!(stats.book_facts(&effects, &digest, &mut restored));
        assert_eq!(restored, facts);
        assert_eq!(stats.store_book_facts(&effects, &digest, &facts), StatsSave::Saved);
    }
}
