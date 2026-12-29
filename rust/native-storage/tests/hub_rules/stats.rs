// SPDX-License-Identifier: MIT
//! Real SD router over crashable FAT and the signed one-book pass over the
//! model Hub. The fixture independently provisions the encrypted directory.
use super::*;
use newt_core::{
    reading_stats::{StatsSeed, seed_ledger, unknown_book_facts},
    reading_stats_store::{StatsSave, StatsStore, StatsTitle},
    reading_stats_sync::{Origin, lineage::Lineage},
};
use newt_hub_protocol::crypto::{hmac_sha256, seal_record};
use newt_native_storage::{hub_stats::{self, Mounted}, reading_state::{FIRMWARE_STATS, ReadingStateRouter}};

pub(super) fn id(hub: &Hub) -> [u8; 16] {
    let input = [b"newt-stats-dir-1".as_slice(), &hub.collection()].concat();
    hmac_sha256(&ID_KEY, &input)[..16].try_into().unwrap()
}

fn directory(hub: &mut Hub, min_client: u8, head: Hash) {
    let header = array(&[
        uint(20), uint(1), uint(1), bstr(&hub.collection()), bstr(&id(hub)), uint(1),
        uint(0), vec![NULL], array(&[uint(21), uint(0), bstr(&hub.collection())]),
    ]);
    let mut bytes = [0; 512];
    bytes[..5].copy_from_slice(b"NWSY\x01");
    bytes[5] = min_client;
    bytes[8..40].copy_from_slice(&head);
    let mut rng = NetworkEntropy::from_ready_source(Counter(0));
    let sealed = seal_record(&mut rng, &CONTENT_KEY, &header, &mut bytes).unwrap();
    hub.stats = Some((1, array(&[header, bstr(&sealed.nonce), bstr(&bytes), bstr(&sealed.tag)])));
}

pub(super) fn mount(reader: &mut Newt, origin: u8) -> Option<Lineage> {
    let creator = hub_stats::creator(&reader.credentials.device)?;
    hub_stats::mount(&mut reader.card.fat, &mut reader.card.facts, creator, |_| Origin::new([origin; 16]))
}

pub(super) fn display(reader: &mut Newt) -> Option<[u32; 2]> {
    let creator = hub_stats::creator(&reader.credentials.device)?;
    let mut medium = Mounted;
    let mut router = ReadingStateRouter::new(Mounted, &mut reader.card.facts, &mut medium, &mut reader.card.fat);
    let mut state = newt_core::reading_stats::StatsState::default();
    StatsStore::new(&mut router).load_ledger(&mut state);
    let ledger = state.seeded()?;
    let now = [ledger.total_seconds(), ledger.total_pages()];
    drop(router);
    hub_stats::display(&mut reader.card.fat, &mut reader.card.facts, STATE, &reader.credentials.checkpoint.collection,
        &mut vec![0; newt_core::frame::FRAME_BYTES], creator, now, [0; 2])
}

pub(super) fn local(reader: &mut Newt, seconds: u64, turns: u64) {
    let mut medium = Mounted;
    let mut router = ReadingStateRouter::new(Mounted, &mut reader.card.facts, &mut medium, &mut reader.card.fat);
    let token = StatsStore::<ReadingStateRouter<'_, Mounted, card::Card, Mounted>>::begin_effects(None).unwrap();
    let mut stats = StatsStore::new(&mut router);
    let ledger = seed_ledger(&StatsSeed { milliseconds: seconds * 1000, pages: turns, ..StatsSeed::default() });
    assert_eq!(stats.save_ledger(&token, &ledger), StatsSave::Saved);
    assert_eq!(stats.save_book(&token, &DIGEST, &unknown_book_facts()), StatsSave::Saved);
    let mut title = StatsTitle::new(&DIGEST, b"Fixture", b"");
    assert_eq!(stats.save_title(&token, &mut title), StatsSave::Saved);
}

fn records(reader: &Newt) -> Vec<Vec<u8>> {
    let mut copies = Vec::new();
    for (name, magic) in [("newt-stats.nrs", b"NWTS"), ("sbd1d1d1d1d1d1d.nrs", b"NWTB"),
                          ("std1d1d1d1d1d1d.nrs", b"NWTL")] {
        let file = &reader.card.model.files[&format!("{FIRMWARE_STATS}/{name}")].durable;
        assert!(file.windows(8).any(|bytes| bytes[..4] == *magic && bytes[4..] == 1u32.to_le_bytes()));
        copies.push(file.clone());
    }
    copies
}

#[test]
fn interrupted_rename_finishes_on_cold_mount() {
    let mut reader = Newt::new(&Hub::new(&[]), 1);
    local(&mut reader, 10, 3);
    reader.card.model.faults.push(Fault::new(Op::Rename, 2, 1, Effect::Errno("EIO"), 0));
    assert!(mount(&mut reader, 7).is_none());
    reader.boot();
    let temp = format!("{FIRMWARE_STATS}/sy-pack.tmp");
    let bytes = reader.card.model.files[&temp].durable.clone();
    let lineage = mount(&mut reader, 9).expect("recovery");
    assert_eq!(lineage.origin().bytes(), &[7; 16]);
    assert!(!reader.card.model.files.contains_key(&temp));
    let path = format!("{FIRMWARE_STATS}/sy0707070707070.bin");
    assert_eq!(reader.card.model.files.get(&path).map(|f| &f.durable), Some(&bytes), "rename was not finished");
    reader.boot();
    assert_eq!(mount(&mut reader, 3), Some(lineage));
    reader.card.model.files.remove(&format!("{FIRMWARE_STATS}/newt-stats-sy.nrs"));
    reader.boot();
    assert!(mount(&mut reader, 3).is_none(), "orphan pack must block reseeding");
}

#[test]
fn damaged_temp_and_failed_sync_never_publish() {
    let mut hub = Hub::new(&["first-add"]);
    let head = hub.heads()[1];
    directory(&mut hub, 1, head);
    let mut reader = Newt::new(&hub, 1);
    local(&mut reader, 80, 6);
    reader.fail_syncs();
    assert!(mount(&mut reader, 1).is_none());
    assert!(reader.card.facts.barrier_owed(), "unsynced pack lost the volume barrier");
    reader.boot();
    reader.card.model.faults.push(Fault::new(Op::Rename, 2, 1, Effect::Errno("EIO"), 0));
    assert!(mount(&mut reader, 2).is_none());
    reader.boot();
    let file = reader.card.model.files.get_mut(&format!("{FIRMWARE_STATS}/sy-pack.tmp")).unwrap();
    file.durable[20] ^= 1;
    reader.boot();
    assert!(mount(&mut reader, 3).is_none(), "unverified pack renamed");
    assert_eq!(reader.pass(&mut hub, None), UNSENT, "damaged pack hid settled book");
    assert_eq!(hub.sent(RECORD_CAS), 0);
}

#[test]
fn x3_and_a4_merge_offline_once_without_writeback() {
    let mut hub = Hub::new(&["first-add"]);
    let head = hub.heads()[1];
    directory(&mut hub, 1, head);
    let (mut x3, mut a4) = (Newt::new(&hub, 1), Newt::new(&hub, 2));
    for (index, reader) in [&mut x3, &mut a4].into_iter().enumerate() {
        local(reader, 60, 2);
        mount(reader, index as u8 + 3).unwrap();
    }
    local(&mut x3, 180, 11);
    local(&mut a4, 360, 15);
    let before = [records(&x3), records(&a4)];
    let mut report = hub_one_book::PassReport::default();
    assert_eq!(x3.pass_reported(&mut hub, None, &mut || 0, &mut report), UNSENT);
    assert!(!report.history, "Suite 1 totals without the months");
    assert_eq!(records(&x3), before[0], "merged data entered local records");
    hub.cut_after_write = true;
    assert_eq!(a4.pass(&mut hub, None), UNSENT, "lost Stats reply hid settled book");
    assert_eq!(display(&mut a4), None, "no unconfirmed view");
    hub.cut_after_write = false;
    for reader in [&mut a4, &mut x3] {
        reader.boot();
        assert_eq!(reader.pass(&mut hub, None), UNSENT);
        reader.boot();
        assert_eq!(display(reader), Some([480, 24]), "shared 60 seconds and 2 turns count once");
    }
    assert_eq!([records(&x3), records(&a4)], before, "merged data entered local records");
    assert_eq!(hub.sent(RECORD_CAS), 2, "stale or repeated upload");
    assert!(!hub.stats.as_ref().unwrap().1.windows(4).any(|w| w == b"NWSY"));
    local(&mut x3, 200, 13);
    assert_eq!(display(&mut x3), Some([500, 26]));
}

#[test]
fn no_stats_without_current_opaque_directory() {
    let mut hub = Hub::new(&["first-add"]);
    let head = hub.heads()[1];
    let mut reader = Newt::new(&hub, 1);
    local(&mut reader, 0, 0);
    mount(&mut reader, 2).unwrap();
    local(&mut reader, 120, 12);
    assert_eq!(reader.pass(&mut hub, None), UNSENT);
    for (min, roster) in [(0, head), (2, head), (1, [0; 32])] {
        directory(&mut hub, min, roster);
        assert_eq!(reader.pass(&mut hub, None), UNSENT);
        assert_eq!(hub.sent(RECORD_CAS), 0, "unsafe Stats publish");
    }
    directory(&mut hub, 1, head);
    *hub.stats.as_mut().unwrap().1.last_mut().unwrap() ^= 1;
    assert_eq!(reader.pass(&mut hub, None), UNSENT, "corrupt Stats hid settled book");
    assert_eq!(hub.sent(RECORD_CAS), 0);
}

#[test]
fn every_seed_and_fork_cut_recovers_before_more_reading() {
    let hub = Hub::new(&["first-add"]);
    for fork in [false, true] {
        let prepare = || {
            let mut reader = Newt::new(&hub, 1);
            local(&mut reader, 10, 3);
            if fork {
                mount(&mut reader, 1).unwrap();
                local(&mut reader, 40, 9);
                reader.credentials.device = [2; 16];
            }
            reader
        };
        let mut probe = prepare();
        let start = probe.card.model.steps;
        mount(&mut probe, 2).unwrap();
        let mut repeated_cut = false;
        for step in 1..=probe.card.model.steps - start {
            let mut reader = prepare();
            reader.card.cut_in(step);
            let _ = mount(&mut reader, 2);
            reader.boot();
            // A second cut after discarding the old temp can leave just
            // the empty container. A populated lineage must keep its temp.
            if !fork && reader.card.model.files.get(&format!("{FIRMWARE_STATS}/newt-stats-sy.nrs"))
                .is_some_and(|file| !file.durable.windows(4).any(|word| word == b"NWTY"))
            {
                repeated_cut = true;
                reader.card.model.files.remove(&format!("{FIRMWARE_STATS}/sy-pack.tmp"));
                reader.boot();
            }
            let lineage = mount(&mut reader, 3).unwrap_or_else(|| panic!("fork={fork} cut={step}"));
            assert_eq!(lineage.handoffs().count(), usize::from(fork));
            assert_eq!(lineage.creator(), &hub_stats::creator(&reader.credentials.device).unwrap());
            reader.boot();
            assert_eq!(mount(&mut reader, 4), Some(lineage));
        }
        assert_eq!(repeated_cut, !fork);
    }
}

#[test]
fn fork_hands_off_unpublished_reading_even_if_the_old_card_syncs_later() {
    let mut hub = Hub::new(&["first-add"]);
    let head = hub.heads()[1];
    directory(&mut hub, 1, head);
    let (mut a, mut b) = (Newt::new(&hub, 1), Newt::new(&hub, 2));
    local(&mut a, 10, 1);
    mount(&mut a, 1).unwrap();
    local(&mut a, 40, 5);
    b.card.model.dirs = a.card.model.dirs.clone();
    b.card.model.files = a.card.model.files.clone();
    b.boot();
    assert_eq!(mount(&mut b, 2).unwrap().handoffs().count(), 1);
    local(&mut a, 70, 12);
    local(&mut b, 80, 11);
    assert_eq!(b.pass(&mut hub, None), UNSENT);
    assert_eq!(display(&mut b), Some([80, 11]));
    assert_eq!(mount(&mut b, 3).unwrap().handoffs().count(), 1);
    assert_eq!(a.pass(&mut hub, None), UNSENT);
    assert_eq!(display(&mut a), Some([110, 18]));
    assert_eq!(b.pass(&mut hub, None), UNSENT);
    assert_eq!(display(&mut b), Some([110, 18]));
    assert_eq!(hub.sent(RECORD_CAS), 2);
}

#[test]
fn origin_is_distinct_even_with_identical_offline_random_words() {
    let a = hub_stats::creator(&[1; 16]).unwrap();
    let b = hub_stats::creator(&[2; 16]).unwrap();
    let first = hub_stats::origin(a, None, [42; 16]).unwrap();
    assert_ne!(Some(first), hub_stats::origin(b, None, [42; 16]));
    assert_ne!(Some(first), hub_stats::origin(a, Some(first), [42; 16]));
}

#[test]
fn cloned_unfolded_checkpoint_is_counted_once() {
    use newt_core::{durable::Commit, external_progress_store::ExternalProgressStore,
        reading_stats::{StatsCounters, StatsLease}};
    let mut hub = Hub::new(&["first-add"]);
    let head = hub.heads()[1];
    directory(&mut hub, 1, head);
    let (mut a, mut b) = (Newt::new(&hub, 1), Newt::new(&hub, 2));
    local(&mut a, 10, 1);
    mount(&mut a, 1).unwrap();
    {
        let mut medium = Mounted;
        let mut router = ReadingStateRouter::new(Mounted, &mut a.card.facts, &mut medium, &mut a.card.fat);
        let token = StatsStore::<ReadingStateRouter<'_, Mounted, card::Card, Mounted>>::begin_effects(None).unwrap();
        let lease = StatsLease { digest: DIGEST, counters: StatsCounters {
            milliseconds: 10000, pages: 1, sessions: 0,
        }, ..StatsLease::default() };
        let ledger = seed_ledger(&StatsSeed { open: true, lease, milliseconds: 10000, pages: 1, ..StatsSeed::default() });
        assert_eq!(StatsStore::new(&mut router).save_ledger(&token, &ledger), StatsSave::Saved);
        let mut progress = Progress { active_milliseconds: 40999, forward_pages: 5, ..at(5) };
        assert_eq!(ExternalProgressStore::new(&mut router, Some(&DIGEST)).save(
            &mut progress, None, None, true, None,
        ), Commit::Saved);
    }
    b.card.model.dirs = a.card.model.dirs.clone();
    b.card.model.files = a.card.model.files.clone();
    b.boot();
    mount(&mut b, 2).unwrap();
    // Both readers subsequently fold the same checkpoint, then read independently.
    local(&mut a, 70, 12);
    local(&mut b, 80, 11);
    assert_eq!(a.pass(&mut hub, None), UNSENT);
    assert_eq!(b.pass(&mut hub, None), UNSENT);
    assert_eq!(display(&mut b), Some([110, 18]), "leased checkpoint counted twice");
}

#[test]
fn stats_waits_for_the_local_ledger() {
    let mut hub = Hub::new(&["first-add"]);
    let head = hub.heads()[1];
    directory(&mut hub, 1, head);
    let mut reader = Newt::new(&hub, 1);
    assert!(mount(&mut reader, 1).is_none(), "only the normal seed may count the library");
    local(&mut reader, 80, 2);
    mount(&mut reader, 2).unwrap();
    reader.card.model.files.remove(&format!("{FIRMWARE_STATS}/newt-stats.nrs"));
    reader.boot();
    assert_eq!(reader.pass(&mut hub, None), UNSENT);
    assert_eq!(hub.sent(RECORD_CAS), 0, "missing ledger published a partial seed");
}

#[test]
fn distinct_pre_enrollment_histories_share_one_legacy_maximum_per_counter() {
    let mut hub = Hub::new(&["first-add"]);
    let head = hub.heads()[1];
    directory(&mut hub, 1, head);
    let (mut x3, mut a4) = (Newt::new(&hub, 1), Newt::new(&hub, 2));
    local(&mut x3, 36_000, 10);
    local(&mut a4, 14_400, 30);
    mount(&mut x3, 3).unwrap();
    mount(&mut a4, 4).unwrap();
    assert_eq!(x3.pass(&mut hub, None), UNSENT);
    assert_eq!(a4.pass(&mut hub, None), UNSENT);
    assert_eq!(display(&mut a4), Some([36_000, 30]));
    local(&mut x3, 36_100, 12);
    local(&mut a4, 14_460, 33);
    assert_eq!(x3.pass(&mut hub, None), UNSENT);
    assert_eq!(a4.pass(&mut hub, None), UNSENT);
    assert_eq!(display(&mut a4), Some([36_160, 35]));
}

#[test]
fn forget_then_fresh_setup_keeps_previously_published_handoffs() {
    let mut old = Hub::new(&["first-add"]);
    let head = old.heads()[1];
    directory(&mut old, 1, head);
    let mut reader = Newt::new(&old, 1);
    local(&mut reader, 600, 10);
    mount(&mut reader, 1).unwrap();
    local(&mut reader, 2400, 45);
    // The card moved to another member, which published the first origin.
    reader.credentials.device = [2; 16];
    mount(&mut reader, 2).unwrap();
    assert_eq!(reader.pass(&mut old, None), UNSENT);
    assert_eq!(display(&mut reader), Some([2400, 45]));
    let saved = records(&reader);

    // Forget removes Hub state. Only the card's Stats tree follows into Set up.
    let mut fresh = Hub::new(&[]);
    *fresh.genesis.last_mut().unwrap() ^= 1;
    let head = fresh.collection();
    assert_ne!(head, old.collection());
    directory(&mut fresh, 1, head);
    let mut main = Newt::new(&fresh, 3);
    main.card.model.dirs = reader.card.model.dirs.clone();
    main.card.model.files = reader.card.model.files.clone().into_iter()
        .filter(|(name, _)| name.starts_with(FIRMWARE_STATS)).collect();
    main.boot();
    mount(&mut main, 3).unwrap();
    assert_eq!(main.pass(&mut fresh, None), UNSENT);
    main.boot();
    assert_eq!(display(&mut main), Some([2400, 45]), "fresh collection lost local reading");
    assert_eq!(records(&main), saved);
    // A peer with the original card snapshot and more reading claims the
    // same first origin. Its high water replaces, rather than adds to, ours.
    let mut peer = Newt::new(&fresh, 4);
    local(&mut peer, 600, 10);
    mount(&mut peer, 1).unwrap();
    local(&mut peer, 2700, 52);
    local(&mut main, 2520, 48);
    assert_eq!(peer.pass(&mut fresh, None), UNSENT);
    assert_eq!(main.pass(&mut fresh, None), UNSENT);
    for device in [&mut main, &mut peer] {
        device.boot();
        assert_eq!(device.pass(&mut fresh, None), UNSENT);
        assert_eq!(display(device), Some([2820, 55]));
    }
    assert_eq!(fresh.sent(RECORD_CAS), 3);
}

fn maintain(reader: &mut Newt, hub: &mut Hub) -> core::result::Result<(), Outcome<Lost>> {
    let mut frame = vec![0; newt_core::frame::FRAME_BYTES];
    hub_loan::network(&mut frame, |room| {
        let mut card = hub_one_book::Card {
            native: &mut reader.card.fat, facts: &mut reader.card.facts, state: STATE, lost: || false,
            #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
        };
        hub_one_book::maintain_directory::<_, _, Issued, _>(&mut Connection::new(hub), &mut card,
            &reader.credentials, room, &mut NetworkEntropy::from_ready_source(Counter(0x40)))
    }).unwrap()
}

#[test]
fn suite2_directory_survives_lost_replies_and_roster_changes() {
    let (mut hub, add) = suite2::stats_roster();
    let mut main = Newt::new(&hub, 1);
    // Setup precedes the first reading boot. A lost reply must not be
    // acknowledged, and repeating setup must not replace the directory.
    hub.cut_after_write = true;
    assert!(maintain(&mut main, &mut hub).is_err(), "unconfirmed creation");
    assert_eq!(hub.stats.as_ref().map(|v| v.0), Some(1), "missing initial directory");
    hub.cut_after_write = false;
    main.boot();
    maintain(&mut main, &mut hub).unwrap();
    assert_eq!(hub.sent(RECORD_CAS), 1);
    local(&mut main, 0, 0);
    mount(&mut main, 1).unwrap();
    local(&mut main, 90, 4);
    assert_eq!(main.pass(&mut hub, None), UNSENT);
    assert_eq!(display(&mut main), Some([90, 4]));
    let saved = records(&main);
    hub.successors.push(add);
    hub.cut_after_write = true;
    assert!(maintain(&mut main, &mut hub).is_err(), "unconfirmed renewal");
    assert_eq!(hub.stats.as_ref().unwrap().0, 3, "no renewal after add");
    main.boot();
    assert_eq!(display(&mut main), None, "older roster totals still visible");
    hub.cut_after_write = false;
    assert_eq!(main.pass(&mut hub, None), UNSENT);
    assert_eq!(hub.sent(RECORD_CAS), 3, "retry rewrote confirmed counters");
    assert_eq!(display(&mut main), Some([90, 4]));
    assert_eq!(records(&main), saved);
    let mut peer = Newt::new(&hub, 2);
    local(&mut peer, 0, 0);
    mount(&mut peer, 2).unwrap();
    assert_eq!(peer.pass(&mut hub, None), UNSENT);
    assert_eq!(display(&mut peer), Some([90, 4]), "renewal dropped another origin");
}

#[test]
fn sync_retries_missing_and_stale_directories_but_refuses_unknown_heads() {
    let (mut hub, add) = suite2::stats_roster();
    let mut reader = Newt::new(&hub, 1);
    local(&mut reader, 5, 1);
    mount(&mut reader, 1).unwrap();
    assert_eq!(reader.pass(&mut hub, None), UNSENT);
    assert_eq!(hub.sent(RECORD_CAS), 1, "missing setup retry");
    hub.successors.push(add);
    reader.boot();
    assert_eq!(reader.pass(&mut hub, None), UNSENT);
    assert_eq!(hub.sent(RECORD_CAS), 2, "missing renewal retry");
    for (min, head) in [(1, [42; 32]), (0, hub.collection()), (2, hub.collection())] {
        directory(&mut hub, min, head);
        assert!(maintain(&mut reader, &mut hub).is_err(), "unsafe renewal");
        assert_eq!(hub.sent(RECORD_CAS), 2);
    }
}

#[test]
fn confirmed_add_refreshes_the_view_without_a_book_sync() {
    let (mut hub, add) = suite2::stats_roster();
    let mut main = Newt::new(&hub, 1);
    local(&mut main, 0, 0);
    mount(&mut main, 1).unwrap();
    local(&mut main, 120, 6);
    assert_eq!(main.pass(&mut hub, None), UNSENT);
    hub.successors.push(add);
    let mut peer = Newt::new(&hub, 2);
    local(&mut peer, 0, 0);
    mount(&mut peer, 2).unwrap();
    local(&mut peer, 90, 4);
    assert_eq!(peer.pass(&mut hub, None), UNSENT);
    local(&mut main, 130, 7);
    maintain(&mut main, &mut hub).unwrap();
    main.boot();
    assert_eq!(display(&mut main), Some([220, 11]), "confirmed membership lost merged view");
    assert_eq!(hub.sent(RECORD_CAS), 2, "membership uploaded unrequested reading");
}

#[test]
fn peer_reading_survives_eviction_and_repeat_sync() {
    let (mut hub, add) = suite2::stats_roster();
    let mut main = Newt::new(&hub, 1);
    // Two evictions drop 318 seconds and six turns. Six retained intervals
    // and legacy still publish 126162 seconds and 5349 turns.
    for i in 0..=8u8 {
        main.credentials.device = [9 - i; 16];
        let evicted = u64::from(i.min(2));
        let retained = u64::from(i.saturating_sub(2));
        local(&mut main, 125_802 + 159 * evicted + 60 * retained, 5343 + 3 * evicted + retained);
        mount(&mut main, 10 + i).unwrap();
    }
    let saved = records(&main);
    maintain(&mut main, &mut hub).unwrap();
    assert_eq!(main.pass(&mut hub, None), UNSENT);
    hub.successors.push(add);
    maintain(&mut main, &mut hub).unwrap();
    let mut peer = Newt::new(&hub, 2);
    local(&mut peer, 0, 0);
    mount(&mut peer, 30).unwrap();
    local(&mut peer, 418, 5);
    assert_eq!(peer.pass(&mut hub, None), UNSENT);
    assert_eq!(display(&mut peer), Some([126_580, 5354]), "changed the shared directory");
    for _ in 0..2 {
        let mut report = hub_one_book::PassReport::default();
        assert_eq!(main.pass_reported(&mut hub, None, &mut || 0, &mut report), UNSENT);
        assert!(!report.history, "another Newt's reading hid reading that never reached the Hub");
        main.boot();
        assert_eq!(display(&mut main), Some([126_898, 5360]), "peer reading lost to eviction");
    }
    assert_eq!(hub.sent(RECORD_CAS), 4, "repeat Sync published the display");
    assert_eq!(records(&main), saved);
    local(&mut main, 126_540, 5356);
    assert_eq!(display(&mut main), Some([126_958, 5361]));
}

#[test]
fn a_clone_can_replay_an_evicted_origin_alongside_new_reading() {
    let (mut hub, add) = suite2::stats_roster();
    hub.successors.push(add);
    let (mut main, mut peer) = (Newt::new(&hub, 1), Newt::new(&hub, 2));
    for i in 0..=8u8 {
        main.credentials.device = [9 - i; 16];
        local(&mut main, 60 * u64::from(i), u64::from(i));
        mount(&mut main, 10 + i).unwrap();
        if i == 2 {
            // The clone can supply both dropped origins, including one
            // no longer named by either legacy or the retained chain.
            peer.card.model.dirs = main.card.model.dirs.clone();
            peer.card.model.files = main.card.model.files.clone();
            peer.boot();
            mount(&mut peer, 30).unwrap();
            local(&mut peer, 150, 3);
        }
    }
    assert_eq!(main.pass(&mut hub, None), UNSENT);
    assert_eq!(peer.pass(&mut hub, None), UNSENT);
    assert_eq!(main.pass(&mut hub, None), UNSENT);
    assert_eq!(display(&mut main), Some([510, 9]), "counted a replayed origin twice");
    assert_eq!(display(&mut peer), Some([510, 9]));
    // Its published row still belongs to this card if a retained file is lost.
    main.card.model.files.remove(&format!("{FIRMWARE_STATS}/sy0d0d0d0d0d0d0.bin")).unwrap();
    main.boot();
    assert_eq!(main.pass(&mut hub, None), UNSENT);
    assert_eq!(display(&mut main), Some([510, 9]), "missing pinned pack counted as a peer");
}

#[test]
fn a_clone_sees_new_reading_on_the_original_after_eviction() {
    for before in [0, 1] {
        let (mut hub, add) = suite2::stats_roster();
        hub.successors.push(add);
        let (mut main, mut clone) = (Newt::new(&hub, 1), Newt::new(&hub, 2));
        for i in 0..=8u8 {
            main.credentials.device = [9 - i; 16];
            local(&mut main, 60 * u64::from(i), u64::from(i));
            mount(&mut main, 10 + i).unwrap();
        }
        // A clone before the first turn replaces the idle origin. After
        // that turn it keeps the shared prefix as a hand-off.
        local(&mut main, 480 + before, 8 + before);
        clone.card.model.dirs = main.card.model.dirs.clone();
        clone.card.model.files = main.card.model.files.clone();
        clone.boot();
        mount(&mut clone, 30).unwrap();
        local(&mut main, 898 + before, 13 + before);
        assert_eq!(main.pass(&mut hub, None), UNSENT);
        for _ in 0..2 {
            assert_eq!(clone.pass(&mut hub, None), UNSENT);
            clone.boot();
            assert_eq!(display(&mut clone), Some([898 + before as u32, 13 + before as u32]),
                "clone missed original reading, shared turns {before}");
        }
        // The clone's fence moves into its hand-offs on the next enrollment.
        local(&mut clone, 500 + before, 9 + before);
        clone.credentials.device = [3; 16];
        mount(&mut clone, 31).unwrap();
        clone.credentials.device = [2; 16];
        mount(&mut clone, 32).unwrap();
        assert_eq!(clone.pass(&mut hub, None), UNSENT);
        assert_eq!(display(&mut clone), Some([918 + before as u32, 14 + before as u32]),
            "re-enrollment lost original reading, shared turns {before}");
    }
}

#[test]
fn missing_oldest_handoff_falls_back_to_local_all_time() {
    let (mut hub, _) = suite2::stats_roster();
    let mut reader = Newt::new(&hub, 1);
    for i in 1..=8 {
        reader.credentials.device = [i; 16];
        local(&mut reader, u64::from(i)*60, u64::from(i));
        mount(&mut reader, i).unwrap();
    }
    let mut report = hub_one_book::PassReport::default();
    assert_eq!(reader.pass_reported(&mut hub, None, &mut || 0, &mut report), UNSENT);
    assert!(!report.history, "reading that never reached the Hub was reported as synced");
    reader.boot();
    assert_eq!(display(&mut reader), None, "incomplete view displaced local All time");
}

#[test]
fn a_larger_legacy_of_another_newt_does_not_hide_a_lost_handoff() {
    let (mut hub, _) = suite2::stats_roster();
    let mut peer = Newt::new(&hub, 2);
    local(&mut peer, 600, 10);
    mount(&mut peer, 9).unwrap();
    let mut report = hub_one_book::PassReport::default();
    assert_eq!(peer.pass_reported(&mut hub, None, &mut || 0, &mut report), UNSENT);
    assert!(report.history, "the larger legacy did not reach the Hub");
    let mut reader = Newt::new(&hub, 1);
    for i in 1..=3 {
        reader.credentials.device = [i; 16];
        local(&mut reader, u64::from(i)*60, u64::from(i));
        mount(&mut reader, i).unwrap();
    }
    let middle = format!("{FIRMWARE_STATS}/sy0202020202020.bin");
    let intact = reader.card.model.files[&middle].clone();
    reader.card.model.files.get_mut(&middle).unwrap().durable[20] ^= 1;
    reader.boot();
    for (whole, why) in [(false, "a larger legacy hid the lost hand-off"), (true, "every hand-off reached the Hub")] {
        let mut report = hub_one_book::PassReport::default();
        assert_eq!(reader.pass_reported(&mut hub, None, &mut || 0, &mut report), UNSENT);
        assert_eq!(report.history, whole, "{why}");
        reader.card.model.files.insert(middle.clone(), intact.clone());
        reader.boot();
    }
}

#[test]
fn an_evicted_original_does_not_vouch_for_a_copy() {
    let (mut hub, add) = suite2::stats_roster();
    hub.successors.push(add);
    let (mut main, mut copy) = (Newt::new(&hub, 1), Newt::new(&hub, 2));
    local(&mut main, 0, 0);
    mount(&mut main, 1).unwrap();
    local(&mut main, 60, 1);
    copy.card.model.dirs = main.card.model.dirs.clone();
    copy.card.model.files = main.card.model.files.clone();
    copy.boot();
    // Reading after the copy: as much as the hand-off that the copy loses.
    local(&mut main, 120, 2);
    let mut report = hub_one_book::PassReport::default();
    assert_eq!(main.pass_reported(&mut hub, None, &mut || 0, &mut report), UNSENT);
    assert!(report.history, "the original did not reach the Hub");
    for i in 1..=8u8 {
        copy.credentials.device = [20 + i; 16];
        local(&mut copy, 60 * u64::from(i), u64::from(i));
        mount(&mut copy, 20 + i).unwrap();
    }
    copy.credentials.device = [2; 16];
    mount(&mut copy, 40).unwrap();
    let mut report = hub_one_book::PassReport::default();
    assert_eq!(copy.pass_reported(&mut hub, None, &mut || 0, &mut report), UNSENT);
    assert!(!report.history, "the original's reading stood in for a hand-off that never reached the Hub");
}

#[test]
fn damaged_middle_fence_does_not_freeze_published_history() {
    let mut hub = Hub::new(&["first-add"]);
    let head = hub.heads()[1];
    directory(&mut hub, 1, head);
    let mut reader = Newt::new(&hub, 1);
    for i in 1..=3 {
        reader.credentials.device = [i; 16];
        local(&mut reader, u64::from(i-1)*60, u64::from(i-1));
        mount(&mut reader, i).unwrap();
    }
    assert_eq!(reader.pass(&mut hub, None), UNSENT);
    let middle = format!("{FIRMWARE_STATS}/sy0202020202020.bin");
    reader.card.model.files.get_mut(&middle).unwrap().durable[20] ^= 1;
    reader.boot();
    local(&mut reader, 180, 3);
    assert_eq!(reader.pass(&mut hub, None), UNSENT);
    let mut peer = Newt::new(&hub, 2);
    local(&mut peer, 0, 0);
    mount(&mut peer, 4).unwrap();
    assert_eq!(peer.pass(&mut hub, None), UNSENT);
    assert_eq!(display(&mut peer), Some([180, 3]), "damaged hand-off froze intact reading");
    assert_eq!(hub.sent(RECORD_CAS), 2);
}

#[test]
fn lent_scratch_paths_match_and_reject_undersized_buffers() {
    let (mut hub, _) = suite2::stats_roster();
    let mut reader = Newt::new(&hub, 1);
    local(&mut reader, 180, 5);
    let creator = hub_stats::creator(&reader.credentials.device).unwrap();
    let snapshot = |card: &Newt| -> Vec<(String, Vec<u8>, Vec<u8>)> {
        card.card.model.files.iter()
            .map(|(k, f)| (k.clone(), f.durable.clone(), f.readable.clone()))
            .collect()
    };
    let before = snapshot(&reader);
    let mut almost = vec![0u8; hub_stats::MOUNT_SCRATCH - 1];
    assert_eq!(
        hub_stats::mount_in(&mut reader.card.fat, &mut reader.card.facts, creator, &mut almost, |_| Origin::new([9; 16])),
        None,
        "mount_in scratch 1 byte below requirement must fail closed without touching the card",
    );
    assert_eq!(snapshot(&reader), before, "undersized mount_in modified the card");
    let mut tiny = [0u8; 128];
    assert_eq!(
        hub_stats::mount_in(&mut reader.card.fat, &mut reader.card.facts, creator, &mut tiny, |_| Origin::new([9; 16])),
        None,
        "undersized mount_in scratch must fail closed",
    );
    let mut scratch = [0u8; 4096];
    assert_eq!(
        hub_stats::mount_in(&mut reader.card.fat, &mut reader.card.facts, creator, &mut scratch, |_| Origin::new([9; 16])),
        Some(()),
    );
    assert_eq!(reader.pass(&mut hub, None), UNSENT);
    local(&mut reader, 240, 8);
    let mut room = [0u8; newt_core::hub_roster_state::PART + newt_core::hub_slots::SECTOR];
    assert_eq!(
        hub_stats::load_view(&mut reader.card.fat, &mut reader.card.facts, STATE,
            &reader.credentials.checkpoint.collection, &mut tiny, creator),
        None,
        "undersized load_view scratch must fail closed",
    );
    let view = hub_stats::load_view(&mut reader.card.fat, &mut reader.card.facts, STATE,
        &reader.credentials.checkpoint.collection, &mut room, creator).unwrap();
    assert_eq!(view.apply([240, 8], [0, 0]), [240, 8]);
    assert_eq!(display(&mut reader), Some([240, 8]));
}

pub(super) fn import_record(reader: &mut Newt, namespace: &str, bytes: &[u8]) {
    use newt_core::durable::{Backend, Commit, StorageOpen, commit_bytes};
    let mut medium = Mounted;
    let mut router = ReadingStateRouter::new(Mounted, &mut reader.card.facts, &mut medium, &mut reader.card.fat);
    assert_eq!(router.begin(namespace, false), StorageOpen::Opened);
    assert_eq!(commit_bytes(&mut router, "slot0", bytes, &mut vec![0; bytes.len()]), Commit::Saved);
    router.end();
}

#[test]
fn peers_receive_the_readable_imports_once() {
    use newt_core::{
        crossink_stats::{CrossInkCandidate, CrossInkGlobalCopy, CrossInkStatus, encode_cross_ink_global},
        crosspoint_import, reading_stats_store::CROSS_INK_NAMESPACE, wire::{fnv1a, put32},
    };
    // Undated NWTP v1. CrossPoint records time but no page turns.
    let mut point = [0; 156];
    point[..4].copy_from_slice(b"NWTP");
    put32(&mut point, 4, 1);
    put32(&mut point, 48, 120);
    let sum = fnv1a(&point[..152]);
    put32(&mut point, 152, sum);
    let mut copy = CrossInkGlobalCopy {
        status: CrossInkStatus::Imported, candidate: CrossInkCandidate::Primary, size: 13,
        ..CrossInkGlobalCopy::default()
    };
    copy.bytes[0] = 1;
    put32(&mut copy.bytes, 5, 60);
    put32(&mut copy.bytes, 9, 7);
    let ink = encode_cross_ink_global(&copy).unwrap();
    for (cp, ci, expected) in [
        (point.as_slice(), None, [120, 0]),
        (&point, Some(ink.as_slice()), [180, 7]),
        (b"bad", Some(&ink), [60, 7]),
        (&point, Some(b"bad"), [120, 0]),
        (b"bad", None, [0, 0]),
    ] {
        let mut hub = Hub::new(&["first-add"]);
        let head = hub.heads()[1];
        directory(&mut hub, 1, head);
        let (mut reader, mut peer) = (Newt::new(&hub, 1), Newt::new(&hub, 2));
        for (device, origin) in [(&mut reader, 3), (&mut peer, 4)] {
            local(device, 0, 0);
            mount(device, origin).unwrap();
        }
        import_record(&mut reader, crosspoint_import::NAMESPACE, cp);
        if let Some(bytes) = ci {
            import_record(&mut reader, CROSS_INK_NAMESPACE, bytes);
        }
        for _ in 0..2 {
            assert_eq!(reader.pass(&mut hub, None), UNSENT);
            assert_eq!(peer.pass(&mut hub, None), UNSENT);
            assert_eq!(display(&mut peer), Some(expected));
        }
    }
}

#[test]
fn a_rebuilt_ledger_keeps_the_shared_high_water_mark() {
    use newt_core::{
        reading_stats::{FIRST_MONTH, empty_stats_month},
        reading_stats_service::{StatsResult, seed_stats},
    };
    let mut hub = Hub::new(&["first-add"]);
    let head = hub.heads()[1];
    directory(&mut hub, 1, head);
    let mut reader = Newt::new(&hub, 1);
    local(&mut reader, 0, 0);
    let lineage = mount(&mut reader, 3).unwrap();
    local(&mut reader, 180, 9);
    assert_eq!(reader.pass(&mut hub, None), UNSENT);
    let mut medium = Mounted;
    {
        let mut router = ReadingStateRouter::new(Mounted, &mut reader.card.facts, &mut medium, &mut reader.card.fat);
        let token = StatsStore::<ReadingStateRouter<'_, Mounted, card::Card, Mounted>>::begin_effects(None).unwrap();
        let mut block = empty_stats_month(FIRST_MONTH);
        block.day_seconds[0] = 120;
        block.pages = 6;
        assert_eq!(StatsStore::new(&mut router).save_month(&token, &block), StatsSave::Saved);
    }
    reader.card.model.files.remove(&format!("{FIRMWARE_STATS}/newt-stats.nrs")).unwrap();
    reader.boot();
    let mut router = ReadingStateRouter::new(Mounted, &mut reader.card.facts, &mut medium, &mut reader.card.fat);
    let rebuilt = seed_stats(&mut router, None, None);
    drop(router);
    assert_eq!((rebuilt.result, rebuilt.seconds, rebuilt.pages), (StatsResult::Done, 120, 6));
    assert_eq!(mount(&mut reader, 4), Some(lineage));
    assert_eq!(reader.pass(&mut hub, None), UNSENT);
    assert_eq!(display(&mut reader), Some([180, 9]));
    assert_eq!(hub.sent(RECORD_CAS), 1);
    local(&mut reader, 200, 10);
    assert_eq!(reader.pass(&mut hub, None), UNSENT);
    assert_eq!(display(&mut reader), Some([200, 10]));
}
