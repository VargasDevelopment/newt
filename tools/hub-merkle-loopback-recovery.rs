// SPDX-License-Identifier: MIT
//! Recovery and upgrade-path loopback tests against the pinned 10c47ba server.
use super::*;

struct NhoBatch2Fault<'a, N> {
    inner: &'a mut N,
    stage_batches: Rc<Cell<usize>>,
    nho_fd: Option<i32>,
    fired: bool,
}

impl<N: Native> Native for NhoBatch2Fault<'_, N> {
    fn open(&mut self, path: &str, mode: Open) -> Result<i32> {
        let fd = self.inner.open(path, mode)?;
        if path.ends_with("newt-hub.nho") {
            self.nho_fd = Some(fd);
        }
        Ok(fd)
    }
    fn close(&mut self, fd: i32) -> Result<()> {
        if self.nho_fd == Some(fd) {
            self.nho_fd = None;
        }
        self.inner.close(fd)
    }
    fn read(&mut self, fd: i32, out: &mut [u8]) -> Result<usize> {
        if self.nho_fd == Some(fd) && self.stage_batches.get() >= 1 && !self.fired {
            self.fired = true;
            return Err(Error::Other);
        }
        self.inner.read(fd, out)
    }
    fn write(&mut self, fd: i32, input: &[u8]) -> Result<usize> { self.inner.write(fd, input) }
    fn seek(&mut self, fd: i32, offset: u32) -> Result<u64> { self.inner.seek(fd, offset) }
    fn truncate(&mut self, fd: i32, bytes: u32) -> Result<()> { self.inner.truncate(fd, bytes) }
    fn sync(&mut self, fd: i32) -> Result<()> { self.inner.sync(fd) }
    fn fstat(&mut self, fd: i32) -> Result<Stat> { self.inner.fstat(fd) }
    fn stat(&mut self, path: &str, no_follow: bool) -> Result<Stat> { self.inner.stat(path, no_follow) }
    fn mkdir(&mut self, path: &str) -> Result<()> { self.inner.mkdir(path) }
    fn unlink(&mut self, path: &str) -> Result<()> { self.inner.unlink(path) }
    fn rename(&mut self, from: &str, to: &str) -> Result<()> { self.inner.rename(from, to) }
    fn next_nonce(&mut self) -> u32 { self.inner.next_nonce() }
}

impl<N: Directory> Directory for NhoBatch2Fault<'_, N> {
    type Listing = N::Listing;
    fn open_dir(&mut self, path: &str) -> Result<Self::Listing> { self.inner.open_dir(path) }
    fn read_dir(&mut self, listing: &mut Self::Listing, name: &mut [u8]) -> Result<Option<usize>> {
        self.inner.read_dir(listing, name)
    }
    fn close_dir(&mut self, listing: Self::Listing) -> Result<()> { self.inner.close_dir(listing) }
}

/// Retryable `.nho` read error during batch 2 with carried ManifestRoot rows:
/// saves only batch 1's frontier, discards the in-RAM cursor, and finishes cleanly.
fn test_retryable_local_read_in_batch_2_with_carried() {
    let dir = Scratch::new();
    let db = dir.0.join("hub.sqlite");
    let seeded = provision(&db, ORIGIN, |hub| seed::seed(hub, ORIGIN, 4).unwrap());
    let digests = seed_books_sqlite(&db, seeded.head, &seed::CONTENT_KEY, 40);
    let (server, addr, net) = start_addr(&dir.0);
    let ca = dir.0.join("ca.pem");
    drop(net);

    let mut main_creds = make_credentials(&seeded.readers[0], seeded.head, seed::CONTENT_KEY);
    let mut main_card = boot::Card::new();
    let mut rlink = ReaderNet { net: { let mut h = Https::new(addr, HOST, &ca); h.keep = true; h }, proofs: 0 };
    for &idx in &[0usize, 15, 16, 17, 39] {
        adopt_on_card(&mut main_card, &mut rlink, &main_creds, &digests[idx]);
    }
    let stats1 = run_main_removal(
        &mut main_card, addr, &ca, &main_creds, seeded.readers[1].device, RemovalConfig::default(),
    );
    assert_eq!(stats1.new_head.epoch, 1);

    let mut rlink = ReaderNet { net: { let mut h = Https::new(addr, HOST, &ca); h.keep = true; h }, proofs: 0 };
    main_card.boot();
    assert_eq!(pass(&mut main_card, &mut rlink, &main_creds, &digests[0]).0, Pass::Rotation);
    main_creds.checkpoint = stats1.new_head;
    main_creds.keys.as_mut().unwrap().content = Zeroizing::new(stats1.new_content_key);
    for &idx in &[0usize, 16, 17, 39] {
        main_card.boot();
        adopt_on_card(&mut main_card, &mut rlink, &main_creds, &digests[idx]);
    }

    let at = main_creds.checkpoint;
    let roster = read_card_roster(&mut main_card, &at);
    let plan = Removal::new(&roster, seeded.readers[2].device, &mut [0u8; 4096]).unwrap();
    let mut frame = vec![0u8; newt_core::frame::FRAME_BYTES];
    let mut key_record = [0u8; CUTOVER_RECORD];
    let mut package = vec![0u8; MAX_PACKAGE];
    let key_bytes = entropy().key().unwrap();
    seal_cutover_key(
        &mut entropy(), &SEALING_KEY, &at.collection, &plan.intent, &plan.core, &key_bytes, &mut key_record,
    ).unwrap();
    let mut stored = {
        let mut dummy_key = [0u8; CUTOVER_RECORD];
        let mut file = RecordFile::cutover(&mut main_card.fat, &mut main_card.facts, STATE).unwrap();
        let mut work = Work { sector: frame.first_chunk_mut::<SECTOR>().unwrap(), key: &mut dummy_key, package: &mut package };
        let empty = journal::read::<_, Sha256>(&mut file, &mut work).unwrap();
        journal::prepare::<_, Sha256>(&mut file, &empty, &plan.target, &key_record, work.sector).held().unwrap();
        journal::read::<_, Sha256>(&mut file, &mut work).unwrap()
    };
    let epoch_key = open_cutover_key(&SEALING_KEY, &at.collection, &plan.intent, &plan.core, &mut key_record).unwrap();
    let id_key = *main_creds.keys.as_ref().unwrap().id;
    let local = {
        let mut c = hub_one_book::Card { native: &mut main_card.fat, facts: &mut main_card.facts, state: STATE, lost: || false };
        removal::sort_local(&mut c, &at.collection, &id_key, &mut frame).unwrap()
    };

    let shared_batches = Rc::new(Cell::new(0usize));
    let mut cursor: Option<PassCursor> = None;
    let stage1 = {
        let mut h = Https::new(addr, HOST, &ca);
        h.keep = true;
        let mut link = FaultLink::new(h, LinkFaults::default());
        link.shared_stage_batches = Some(shared_batches.clone());
        let mut wrapped = NhoBatch2Fault {
            inner: &mut main_card.fat,
            stage_batches: shared_batches.clone(),
            nho_fd: None,
            fired: false,
        };
        let mut c = hub_one_book::Card { native: &mut wrapped, facts: &mut main_card.facts, state: STATE, lost: || false };
        let out = hub_loan::network_with(&mut frame, |room, scratch| {
            removal::stage::<_, _, HostPort, _>(
                &mut link, &mut c, &main_creds, &plan, &epoch_key,
                room, scratch, &mut package, &mut None, &mut entropy(),
                &mut stored, true, &local, &mut cursor,
            )
        }).unwrap();
        assert!(wrapped.fired, "expected `.nho` read fault to trigger during batch 2");
        out
    };
    assert!(matches!(stage1, Stage::Continue { staged: 8, total: 40 }));
    assert!(cursor.is_none(), "retryable batch-2 error must discard in-RAM PassCursor");

    let stats2 = run_main_removal(
        &mut main_card, addr, &ca, &main_creds, seeded.readers[2].device, RemovalConfig::default(),
    );
    assert_eq!(stats2.new_head.epoch, 2);
    drop(server);
    println!("PASS retryable batch-2 local read fault with carried ManifestRoot: cursor discarded & recovered to epoch 2");
}

fn expire_all_hub_receipts(db: &Path) {
    let status = Command::new("python3")
        .args(["-c", "import sqlite3, sys; c = sqlite3.connect(sys.argv[1]); c.execute('DELETE FROM receipts'); c.commit()"])
        .arg(db)
        .status()
        .unwrap();
    assert!(status.success(), "failed to expire receipts in Hub SQLite");
}

/// Lost `/v1/cutover/abort` reply, failed local `.nhc` cleanup after confirmed abort,
/// AND >24h expired abort receipt on a durable v3 frontier: reboot reconciles to
/// `Stage::AlreadyAborted` without calling `begin_merkle` or re-fencing the Hub.
fn test_lost_abort_reply_and_failed_local_cleanup_on_v3_frontier() {
    for (label, drop_abort_reply, expire_receipt) in [
        ("lost-abort-reply", true, false),
        ("failed-local-cleanup-after-abort", false, false),
        ("expired-abort-receipt-v3", false, true),
    ] {
        let dir = Scratch::new();
        let db = dir.0.join("hub.sqlite");
        let seeded = provision(&db, ORIGIN, |hub| seed::seed(hub, ORIGIN, 3).unwrap());
        let digests = seed_books_sqlite(&db, seeded.head, &seed::CONTENT_KEY, 32);
        let (server, addr, net) = start_addr(&dir.0);
        let ca = dir.0.join("ca.pem");
        drop(net);

        let main_creds = make_credentials(&seeded.readers[0], seeded.head, seed::CONTENT_KEY);
        let mut main_card = boot::Card::new();
        let mut rlink = ReaderNet { net: { let mut h = Https::new(addr, HOST, &ca); h.keep = true; h }, proofs: 0 };
        adopt_on_card(&mut main_card, &mut rlink, &main_creds, &digests[0]);

        let at = main_creds.checkpoint;
        let roster = read_card_roster(&mut main_card, &at);
        let plan = Removal::new(&roster, seeded.readers[1].device, &mut [0u8; 4096]).unwrap();
        let mut frame = vec![0u8; newt_core::frame::FRAME_BYTES];
        let mut key_record = [0u8; CUTOVER_RECORD];
        let mut package = vec![0u8; MAX_PACKAGE];
        let key_bytes = entropy().key().unwrap();
        seal_cutover_key(
            &mut entropy(), &SEALING_KEY, &at.collection, &plan.intent, &plan.core, &key_bytes, &mut key_record,
        ).unwrap();
        let epoch_key = open_cutover_key(&SEALING_KEY, &at.collection, &plan.intent, &plan.core, &mut key_record).unwrap();
        let mut stored = {
            let mut dummy_key = [0u8; CUTOVER_RECORD];
            let mut file = RecordFile::cutover(&mut main_card.fat, &mut main_card.facts, STATE).unwrap();
            let mut work = Work { sector: frame.first_chunk_mut::<SECTOR>().unwrap(), key: &mut dummy_key, package: &mut package };
            let empty = journal::read::<_, Sha256>(&mut file, &mut work).unwrap();
            journal::prepare::<_, Sha256>(&mut file, &empty, &plan.target, &key_record, work.sector).held().unwrap();
            journal::read::<_, Sha256>(&mut file, &mut work).unwrap()
        };
        let id_key = *main_creds.keys.as_ref().unwrap().id;
        let local = {
            let mut c = hub_one_book::Card { native: &mut main_card.fat, facts: &mut main_card.facts, state: STATE, lost: || false };
            removal::sort_local(&mut c, &at.collection, &id_key, &mut frame).unwrap()
        };

        // Stage batch 1 (8 books), then inject a network drop on batch 2 so a durable
        // v3 frontier with `staged_count = 8` is persisted in `.nhc`!
        let mut cursor = None;
        let stage1 = {
            let mut h = Https::new(addr, HOST, &ca);
            h.keep = true;
            let mut link = FaultLink::new(h, LinkFaults { drop_after_stage_batches: Some(2), ..Default::default() });
            let mut c = hub_one_book::Card { native: &mut main_card.fat, facts: &mut main_card.facts, state: STATE, lost: || false };
            hub_loan::network_with(&mut frame, |room, scratch| {
                removal::stage::<_, _, HostPort, _>(
                    &mut link, &mut c, &main_creds, &plan, &epoch_key,
                    room, scratch, &mut package, &mut None, &mut entropy(),
                    &mut stored, true, &local, &mut cursor,
                )
            }).unwrap()
        };
        assert!(matches!(stage1, Stage::Continue { staged: 8, total: 32 }));
        assert!(stored.is_frontier());

        // Read back the durable v3 frontier fence from `.nhc` and issue `/v1/cutover/abort`.
        main_card.boot();
        let stored_after = {
            let mut file = RecordFile::cutover(&mut main_card.fat, &mut main_card.facts, STATE).unwrap();
            let mut work = Work { sector: frame.first_chunk_mut::<SECTOR>().unwrap(), key: &mut key_record, package: &mut package };
            journal::read::<_, Sha256>(&mut file, &mut work).unwrap()
        };
        assert!(stored_after.is_frontier());
        let saved_fence: [u8; 32] = package[..32].try_into().unwrap();
        let abort_res = {
            let mut h = Https::new(addr, HOST, &ca);
            h.keep = true;
            let mut link = FaultLink::new(h, LinkFaults { drop_abort_reply, ..Default::default() });
            let res = hub_loan::network_with(&mut frame, |room, scratch| {
                removal::abort::<_, HostPort, _>(
                    &mut link, &main_creds, &mut entropy(), &plan, &saved_fence, room, scratch, &stored_after,
                )
            }).unwrap();
            assert!(link.abort_sent, "abort must have reached the pinned Hub");
            res
        };
        if drop_abort_reply {
            assert!(abort_res.is_none(), "dropped abort reply must look unconfirmed locally");
        } else {
            assert!(abort_res.is_some(), "confirmed abort reply received before simulated local cleanup failure");
        }
        if expire_receipt {
            expire_all_hub_receipts(&db);
        }

        // Simulate power loss before local `.nhc` could be cleared!
        main_card.boot();
        let mut stored_reboot = {
            let mut file = RecordFile::cutover(&mut main_card.fat, &mut main_card.facts, STATE).unwrap();
            let mut work = Work { sector: frame.first_chunk_mut::<SECTOR>().unwrap(), key: &mut key_record, package: &mut package };
            journal::read::<_, Sha256>(&mut file, &mut work).unwrap()
        };
        assert!(stored_reboot.is_frontier());
        let local_reboot = {
            let mut c = hub_one_book::Card { native: &mut main_card.fat, facts: &mut main_card.facts, state: STATE, lost: || false };
            removal::sort_local(&mut c, &at.collection, &id_key, &mut frame).unwrap()
        };
        let mut cursor_reboot = None;
        let mut h = Https::new(addr, HOST, &ca);
        h.keep = true;
        let mut link = FaultLink::new(h, LinkFaults::default());
        let mut c = hub_one_book::Card { native: &mut main_card.fat, facts: &mut main_card.facts, state: STATE, lost: || false };
        let reconciled = hub_loan::network_with(&mut frame, |room, scratch| {
            removal::stage::<_, _, HostPort, _>(
                &mut link, &mut c, &main_creds, &plan, &epoch_key,
                room, scratch, &mut package, &mut None, &mut entropy(),
                &mut stored_reboot, false, &local_reboot, &mut cursor_reboot,
            )
        }).unwrap();
        assert!(matches!(reconciled, Stage::AlreadyAborted), "{label}: expected Stage::AlreadyAborted");
        assert_eq!(link.merkle_begins_seen, 0, "{label}: reconciliation must not call begin_merkle");

        // Clear local `.nhc`, then verify the collection is unfenced by completing a fresh Merkle removal!
        main_card.fat.unlink(&format!("{STATE}/newt-hub.nhc")).unwrap();
        cleanup_observations(&mut main_card.fat, STATE).unwrap();
        let stats = run_main_removal(
            &mut main_card, addr, &ca, &main_creds, seeded.readers[1].device, RemovalConfig::default(),
        );
        assert_eq!(stats.new_head.epoch, 1);
        drop(server);
        println!("PASS v3 frontier abort reconciliation [{label}]: 0 begin_merkle re-fences, clean recovery to epoch 1");
    }
}

/// Zero-progress lost abort replies (BOTH Merkle zero-progress AND legacy zero-progress)
/// plus >24h expired legacy begin receipt and >24h expired v2 abort receipt on the pinned Hub.
fn test_zero_progress_lost_abort_and_expired_legacy_receipts() {
    let dir = Scratch::new();
    let db = dir.0.join("hub.sqlite");
    let seeded = provision(&db, ORIGIN, |hub| seed::seed(hub, ORIGIN, 3).unwrap());
    let digests = seed_books_sqlite(&db, seeded.head, &seed::CONTENT_KEY, 4);
    let (server, addr, net) = start_addr(&dir.0);
    let ca = dir.0.join("ca.pem");
    drop(net);

    let main_creds = make_credentials(&seeded.readers[0], seeded.head, seed::CONTENT_KEY);
    let mut main_card = boot::Card::new();
    let mut rlink = ReaderNet { net: { let mut h = Https::new(addr, HOST, &ca); h.keep = true; h }, proofs: 0 };
    adopt_on_card(&mut main_card, &mut rlink, &main_creds, &digests[0]);

    let at = main_creds.checkpoint;
    let roster = read_card_roster(&mut main_card, &at);
    let (_, limit) = roster.removal_capacity(&seeded.readers[1].device, newt_core::hub_roster_state::MAX_BODY, &mut [0u8; 4096]).unwrap();
    let plan = Removal::new(&roster, seeded.readers[1].device, &mut [0u8; 4096]).unwrap();
    let main_client = Client::new(
        ORIGIN, &ca_trust(HOST), seeded.readers[0].grant, at.collection, Key::new(2),
    ).unwrap();
    let mut intent_buf = [0u8; 256];
    let intent = cutover::intent(&plan.parent, &plan.core, &mut intent_buf).unwrap();
    let sig = ecdsa::sign::<HostPort>(&main_creds.secrets.signing, &plan.intent, &mut entropy()).unwrap();
    let id_key = *main_creds.keys.as_ref().unwrap().id;

    // 1. Crash-after-prepare (Hub UNFENCED, no begin committed) + `LocalScan::Refused` AND
    // `LocalScan::Sorted`: MUST clear `.nhc` via `Stage::BeginRefused` with 0 `begin_merkle`
    // calls and WITHOUT fencing or retiring the target!
    {
        let mut frame = vec![0u8; newt_core::frame::FRAME_BYTES];
        let mut key_record = [0u8; CUTOVER_RECORD];
        let mut package = vec![0u8; MAX_PACKAGE];
        let key_bytes = entropy().key().unwrap();
        seal_cutover_key(
            &mut entropy(), &SEALING_KEY, &at.collection, &plan.intent, &plan.core, &key_bytes, &mut key_record,
        ).unwrap();
        let epoch_key = open_cutover_key(&SEALING_KEY, &at.collection, &plan.intent, &plan.core, &mut key_record).unwrap();
        let mut stored = {
            let mut dummy_key = [0u8; CUTOVER_RECORD];
            let mut file = RecordFile::cutover(&mut main_card.fat, &mut main_card.facts, STATE).unwrap();
            let mut work = Work { sector: frame.first_chunk_mut::<SECTOR>().unwrap(), key: &mut dummy_key, package: &mut package };
            let empty = journal::read::<_, Sha256>(&mut file, &mut work).unwrap();
            journal::prepare::<_, Sha256>(&mut file, &empty, &plan.target, &key_record, work.sector).held().unwrap();
            journal::read::<_, Sha256>(&mut file, &mut work).unwrap()
        };
        let mut cursor = None;
        let mut h = Https::new(addr, HOST, &ca);
        h.keep = true;
        let mut link = FaultLink::new(h, LinkFaults::default());
        let mut c = hub_one_book::Card { native: &mut main_card.fat, facts: &mut main_card.facts, state: STATE, lost: || false };
        let out = hub_loan::network_with(&mut frame, |room, scratch| {
            removal::stage::<_, _, HostPort, _>(
                &mut link, &mut c, &main_creds, &plan, &epoch_key,
                room, scratch, &mut package, &mut None, &mut entropy(),
                &mut stored, false, &LocalScan::Refused, &mut cursor,
            )
        }).unwrap();
        assert!(matches!(out, Stage::RestartRequired), "unfenced crash-after-prepare with LocalScan::Refused must require restart without beginning");
        assert_eq!(link.merkle_begins_seen, 0, "must never call begin_merkle on unfenced crash-after-prepare");
        main_card.fat.unlink(&format!("{STATE}/newt-hub.nhc")).unwrap();
    }

    // 2. Legacy firmware sent `begin_bounded` AND already aborted BEFORE power loss (Hub is
    // UNFENCED) — BOTH with receipt retained (<24h -> AlreadyAborted) AND with receipt
    // expired (>24h -> BeginRefused requiring a fresh user decision)! 0 begin_merkle in both!
    for expire_receipt in [false, true] {
        let mut req_buf = [0u8; 512];
        let body = cutover::begin_bounded(intent, &sig, limit, &mut req_buf).unwrap();
        let mut h = Https::new(addr, HOST, &ca);
        let reply = main_client.call(&mut h, Operation::CutoverBegin, body.request()).unwrap();
        let service = Service { origin: ORIGIN, grant: &main_creds.grant, collection: &at.collection };
        let expected_fence = cutover::began(&service, body.digest(), intent, &reply).unwrap().fence().unwrap();
        let abort_dig = cutover::abort_digest(&plan.intent, &expected_fence).unwrap();
        let abort_sig = ecdsa::sign::<HostPort>(&main_creds.secrets.signing, &abort_dig, &mut entropy()).unwrap();
        let mut abort_buf = [0u8; 256];
        let abort_body = cutover::abort(&plan.intent, &expected_fence, &abort_sig, &mut abort_buf).unwrap();
        let mut h = Https::new(addr, HOST, &ca);
        let _ = main_client.call(&mut h, Operation::CutoverAbort, abort_body.request()).unwrap();
        if expire_receipt {
            expire_all_hub_receipts(&db);
        }

        let mut frame = vec![0u8; newt_core::frame::FRAME_BYTES];
        let mut key_record = [0u8; CUTOVER_RECORD];
        let mut package = vec![0u8; MAX_PACKAGE];
        let key_bytes = entropy().key().unwrap();
        seal_cutover_key(
            &mut entropy(), &SEALING_KEY, &at.collection, &plan.intent, &plan.core, &key_bytes, &mut key_record,
        ).unwrap();
        let epoch_key = open_cutover_key(&SEALING_KEY, &at.collection, &plan.intent, &plan.core, &mut key_record).unwrap();
        let mut stored = {
            let mut dummy_key = [0u8; CUTOVER_RECORD];
            let mut file = RecordFile::cutover(&mut main_card.fat, &mut main_card.facts, STATE).unwrap();
            let mut work = Work { sector: frame.first_chunk_mut::<SECTOR>().unwrap(), key: &mut dummy_key, package: &mut package };
            let empty = journal::read::<_, Sha256>(&mut file, &mut work).unwrap();
            journal::prepare::<_, Sha256>(&mut file, &empty, &plan.target, &key_record, work.sector).held().unwrap();
            journal::read::<_, Sha256>(&mut file, &mut work).unwrap()
        };
        let local = {
            let mut c = hub_one_book::Card { native: &mut main_card.fat, facts: &mut main_card.facts, state: STATE, lost: || false };
            removal::sort_local(&mut c, &at.collection, &id_key, &mut frame).unwrap()
        };
        let mut cursor = None;
        let mut h = Https::new(addr, HOST, &ca);
        h.keep = true;
        let mut link = FaultLink::new(h, LinkFaults::default());
        let mut c = hub_one_book::Card { native: &mut main_card.fat, facts: &mut main_card.facts, state: STATE, lost: || false };
        let out = hub_loan::network_with(&mut frame, |room, scratch| {
            removal::stage::<_, _, HostPort, _>(
                &mut link, &mut c, &main_creds, &plan, &epoch_key,
                room, scratch, &mut package, &mut None, &mut entropy(),
                &mut stored, false, &local, &mut cursor,
            )
        }).unwrap();
        if expire_receipt {
            assert!(matches!(out, Stage::RestartRequired), "already-aborted expired zero-progress legacy removal must require fresh user decision");
        } else {
            assert!(matches!(out, Stage::AlreadyAborted), "already-aborted zero-progress legacy removal with receipt must reconcile to AlreadyAborted");
        }
        assert_eq!(link.merkle_begins_seen, 0, "must never silently restart an already-aborted legacy removal (expire={expire_receipt})");
        main_card.fat.unlink(&format!("{STATE}/newt-hub.nhc")).unwrap();
        cleanup_observations(&mut main_card.fat, STATE).unwrap();
        expire_all_hub_receipts(&db);
    }

    // 3. Live legacy inline fence (PR 4 `begin_bounded`, both <24h retained AND >24h expired
    // receipt): automatic `stage` returns `Stage::LegacyFenceCheck` with ZERO mutating begins
    // (`merkle_begins == 0`, `legacy_begins == 0`). After explicit user confirmation,
    // `recover_legacy_fence` recovers the exact PR 4 fence ID, persists it in `.nhc`, and
    // `removal::abort` lifts the live fence so live Sync AND a fresh Merkle removal succeed!
    for expire_receipt in [false, true] {
        let mut req_buf = [0u8; 512];
        let body = cutover::begin_bounded(intent, &sig, limit, &mut req_buf).unwrap();
        let mut h = Https::new(addr, HOST, &ca);
        let reply = main_client.call(&mut h, Operation::CutoverBegin, body.request()).unwrap();
        let service = Service { origin: ORIGIN, grant: &main_creds.grant, collection: &at.collection };
        let expected_fence = cutover::began(&service, body.digest(), intent, &reply).unwrap().fence().unwrap();
        if expire_receipt {
            expire_all_hub_receipts(&db);
        }

        let mut frame = vec![0u8; newt_core::frame::FRAME_BYTES];
        let mut key_record = [0u8; CUTOVER_RECORD];
        let mut package = vec![0u8; MAX_PACKAGE];
        let key_bytes = entropy().key().unwrap();
        seal_cutover_key(
            &mut entropy(), &SEALING_KEY, &at.collection, &plan.intent, &plan.core, &key_bytes, &mut key_record,
        ).unwrap();
        let epoch_key = open_cutover_key(&SEALING_KEY, &at.collection, &plan.intent, &plan.core, &mut key_record).unwrap();
        let mut stored = {
            let mut dummy_key = [0u8; CUTOVER_RECORD];
            let mut file = RecordFile::cutover(&mut main_card.fat, &mut main_card.facts, STATE).unwrap();
            let mut work = Work { sector: frame.first_chunk_mut::<SECTOR>().unwrap(), key: &mut dummy_key, package: &mut package };
            let empty = journal::read::<_, Sha256>(&mut file, &mut work).unwrap();
            journal::prepare::<_, Sha256>(&mut file, &empty, &plan.target, &key_record, work.sector).held().unwrap();
            journal::read::<_, Sha256>(&mut file, &mut work).unwrap()
        };
        let local = {
            let mut c = hub_one_book::Card { native: &mut main_card.fat, facts: &mut main_card.facts, state: STATE, lost: || false };
            removal::sort_local(&mut c, &at.collection, &id_key, &mut frame).unwrap()
        };
        let mut cursor = None;
        let mut h = Https::new(addr, HOST, &ca);
        h.keep = true;
        let mut link = FaultLink::new(h, LinkFaults::default());
        let mut c = hub_one_book::Card { native: &mut main_card.fat, facts: &mut main_card.facts, state: STATE, lost: || false };
        let out = hub_loan::network_with(&mut frame, |room, scratch| {
            removal::stage::<_, _, HostPort, _>(
                &mut link, &mut c, &main_creds, &plan, &epoch_key,
                room, scratch, &mut package, &mut None, &mut entropy(),
                &mut stored, false, &local, &mut cursor,
            )
        }).unwrap();
        assert!(matches!(out, Stage::LegacyFenceCheck),
            "live inline fence with zero progress must require user confirmation via LegacyFenceCheck (expire={expire_receipt})");
        assert_eq!(link.merkle_begins_seen, 0);
        assert_eq!(link.legacy_begins_seen, 0, "automatic stage must never call legacy begin");

        // User confirms stopping the earlier removal -> `recover_legacy_fence` recovers the exact
        // PR 4 fence ID, persists it into `.nhc`, and `removal::abort` lifts the fence on the Hub!
        let mut h = Https::new(addr, HOST, &ca);
        h.keep = true;
        let mut link2 = FaultLink::new(h, LinkFaults::default());
        let mut c = hub_one_book::Card { native: &mut main_card.fat, facts: &mut main_card.facts, state: STATE, lost: || false };
        let mut legacy_cursor = None;
        let recovered = hub_loan::network_with(&mut frame, |room, scratch| {
            removal::recover_legacy_fence::<_, _, HostPort, _>(
                &mut link2, &mut c, &main_creds, newt_hub_protocol::wire::Suite::V1, &plan, &epoch_key,
                room, scratch, &mut entropy(), &mut stored, &mut legacy_cursor,
            )
        }).unwrap();
        let Stage::Abort(recovered_fence) = recovered else {
            panic!("confirmed legacy recovery must return Stage::Abort(fence)");
        };
        assert_eq!(recovered_fence, expected_fence);
        assert_eq!(link2.legacy_begins_seen, 1);
        assert!(!stored.is_frontier() && stored.progress_len() == 32,
            "recovered legacy fence must be persisted in .nhc before abort");

        let mut h = Https::new(addr, HOST, &ca);
        h.keep = true;
        let mut link3 = FaultLink::new(h, LinkFaults::default());
        let aborted = hub_loan::network_with(&mut frame, |room, scratch| {
            removal::abort::<_, HostPort, _>(
                &mut link3, &main_creds, &mut entropy(), &plan, &recovered_fence, room, scratch, &stored,
            )
        }).unwrap();
        assert!(aborted.is_some(), "pinned 10c47ba Hub must lift the live PR 4 legacy fence");

        main_card.fat.unlink(&format!("{STATE}/newt-hub.nhc")).unwrap();
        cleanup_observations(&mut main_card.fat, STATE).unwrap();
        // Verify Sync works again on the unfenced collection!
        let mut rlink = ReaderNet { net: { let mut h = Https::new(addr, HOST, &ca); h.keep = true; h }, proofs: 0 };
        adopt_on_card(&mut main_card, &mut rlink, &main_creds, &digests[1]);
        expire_all_hub_receipts(&db);
    }

    // And verify a fresh Merkle removal completes cleanly to epoch 1 after lifting the legacy fence!
    let stats = run_main_removal(
        &mut main_card, addr, &ca, &main_creds, seeded.readers[1].device, RemovalConfig::default(),
    );
    assert_eq!(stats.new_head.epoch, 1);

    drop(server);
    println!("PASS zero-progress crash-after-prepare, already-aborted legacy, & live PR4 legacy fence recovery (<24h & >24h) -> sync + epoch 1");
}

/// Empty (0-book) collection saves a v3 frontier (`saved_count == 0`), loses power before
/// `freeze_draft`, aborts on refused local scan, fails local cleanup, and the 24h abort
/// receipt expires -> reboot reconciles via positive 200 OK `/v1/pairing/pending` with
/// 0 `begin_merkle` calls, then completes a fresh 0-book Merkle removal cleanly!
fn test_empty_v3_frontier_expired_abort_receipt() {
    let dir = Scratch::new();
    let db = dir.0.join("hub.sqlite");
    let seeded = provision(&db, ORIGIN, |hub| seed::seed(hub, ORIGIN, 3).unwrap());
    let (server, addr, net) = start_addr(&dir.0);
    let ca = dir.0.join("ca.pem");
    drop(net);

    let main_creds = make_credentials(&seeded.readers[0], seeded.head, seed::CONTENT_KEY);
    let mut main_card = boot::Card::new();
    let mut rlink = ReaderNet { net: { let mut h = Https::new(addr, HOST, &ca); h.keep = true; h }, proofs: 0 };
    // Sync roster onto the SD card (0 books in collection).
    let dummy_digest = [0x99u8; 32];
    let _ = pass(&mut main_card, &mut rlink, &main_creds, &dummy_digest);

    let at = main_creds.checkpoint;
    let roster = read_card_roster(&mut main_card, &at);
    let plan = Removal::new(&roster, seeded.readers[1].device, &mut [0u8; 4096]).unwrap();
    let mut frame = vec![0u8; newt_core::frame::FRAME_BYTES];
    let mut key_record = [0u8; CUTOVER_RECORD];
    let mut package = vec![0u8; MAX_PACKAGE];
    let key_bytes = entropy().key().unwrap();
    seal_cutover_key(
        &mut entropy(), &SEALING_KEY, &at.collection, &plan.intent, &plan.core, &key_bytes, &mut key_record,
    ).unwrap();
    let mut stored = {
        let mut dummy_key = [0u8; CUTOVER_RECORD];
        let mut file = RecordFile::cutover(&mut main_card.fat, &mut main_card.facts, STATE).unwrap();
        let mut work = Work { sector: frame.first_chunk_mut::<SECTOR>().unwrap(), key: &mut dummy_key, package: &mut package };
        let empty = journal::read::<_, Sha256>(&mut file, &mut work).unwrap();
        journal::prepare::<_, Sha256>(&mut file, &empty, &plan.target, &key_record, work.sector).held().unwrap();
        journal::read::<_, Sha256>(&mut file, &mut work).unwrap()
    };
    let epoch_key = open_cutover_key(&SEALING_KEY, &at.collection, &plan.intent, &plan.core, &mut key_record).unwrap();
    let id_key = *main_creds.keys.as_ref().unwrap().id;
    let local = {
        let mut c = hub_one_book::Card { native: &mut main_card.fat, facts: &mut main_card.facts, state: STATE, lost: || false };
        removal::sort_local(&mut c, &at.collection, &id_key, &mut frame).unwrap()
    };

    // Stage 0-book inventory: saves valid empty v3 frontier (`saved_count == 0`) to `.nhc` and returns Draft.
    // Simulate power cut BEFORE `freeze_draft` runs!
    let mut cursor = None;
    let staged = {
        let mut h = Https::new(addr, HOST, &ca);
        h.keep = true;
        let mut link = FaultLink::new(h, LinkFaults::default());
        let mut c = hub_one_book::Card { native: &mut main_card.fat, facts: &mut main_card.facts, state: STATE, lost: || false };
        hub_loan::network_with(&mut frame, |room, scratch| {
            removal::stage::<_, _, HostPort, _>(
                &mut link, &mut c, &main_creds, &plan, &epoch_key,
                room, scratch, &mut package, &mut None, &mut entropy(),
                &mut stored, true, &local, &mut cursor,
            )
        }).unwrap()
    };
    assert!(matches!(staged, Stage::Draft { .. }));
    assert!(stored.is_frontier(), "0-book removal saves an empty v3 frontier before freeze_draft");

    // Reboot with a persistent `Readdir` EIO fault: `removal::scan_local` (the exact
    // production dispatch) falls back to `NotNeeded`, and Branch B still aborts the
    // empty v3 frontier's live fence, then fail local cleanup & expire receipt!
    main_card.boot();
    let mut stored_abort = {
        let mut file = RecordFile::cutover(&mut main_card.fat, &mut main_card.facts, STATE).unwrap();
        let mut work = Work { sector: frame.first_chunk_mut::<SECTOR>().unwrap(), key: &mut key_record, package: &mut package };
        journal::read::<_, Sha256>(&mut file, &mut work).unwrap()
    };
    assert!(stored_abort.is_frontier());
    main_card.model.faults.push(Fault::new(Op::Readdir, 1, 10, Effect::Errno("EIO"), 0));
    let local_under_eio = {
        let mut c = hub_one_book::Card { native: &mut main_card.fat, facts: &mut main_card.facts, state: STATE, lost: || false };
        removal::scan_local(&mut c, &at.collection, &id_key, &mut frame, false, &stored_abort).unwrap()
    };
    assert!(matches!(local_under_eio, LocalScan::NotNeeded));
    let mut cursor = None;
    let stage_abort = {
        let mut h = Https::new(addr, HOST, &ca);
        h.keep = true;
        let mut link = FaultLink::new(h, LinkFaults::default());
        let mut c = hub_one_book::Card { native: &mut main_card.fat, facts: &mut main_card.facts, state: STATE, lost: || false };
        hub_loan::network_with(&mut frame, |room, scratch| {
            removal::stage::<_, _, HostPort, _>(
                &mut link, &mut c, &main_creds, &plan, &epoch_key,
                room, scratch, &mut package, &mut None, &mut entropy(),
                &mut stored_abort, false, &local_under_eio, &mut cursor,
            )
        }).unwrap()
    };
    main_card.model.faults.clear();
    let Stage::Abort(empty_fence) = stage_abort else {
        panic!("expected Stage::Abort on empty v3 frontier even under persistent Readdir EIO");
    };
    let aborted = {
        let mut h = Https::new(addr, HOST, &ca);
        h.keep = true;
        let mut link = FaultLink::new(h, LinkFaults::default());
        hub_loan::network_with(&mut frame, |room, scratch| {
            removal::abort::<_, HostPort, _>(
                &mut link, &main_creds, &mut entropy(), &plan, &empty_fence, room, scratch, &stored_abort,
            )
        }).unwrap()
    };
    assert!(aborted.is_some());
    expire_all_hub_receipts(&db);

    // Reboot with `.nhc` still holding the empty v3 frontier after receipt expiry ->
    // MUST reconcile to AlreadyAborted via positive 200 OK `/v1/pairing/pending` (0 begin_merkle!).
    main_card.boot();
    let mut stored_reboot = {
        let mut file = RecordFile::cutover(&mut main_card.fat, &mut main_card.facts, STATE).unwrap();
        let mut work = Work { sector: frame.first_chunk_mut::<SECTOR>().unwrap(), key: &mut key_record, package: &mut package };
        journal::read::<_, Sha256>(&mut file, &mut work).unwrap()
    };
    assert!(stored_reboot.is_frontier());
    let mut cursor = None;
    let mut h = Https::new(addr, HOST, &ca);
    h.keep = true;
    let mut link = FaultLink::new(h, LinkFaults::default());
    let mut c = hub_one_book::Card { native: &mut main_card.fat, facts: &mut main_card.facts, state: STATE, lost: || false };
    let reconciled = hub_loan::network_with(&mut frame, |room, scratch| {
        removal::stage::<_, _, HostPort, _>(
            &mut link, &mut c, &main_creds, &plan, &epoch_key,
            room, scratch, &mut package, &mut None, &mut entropy(),
            &mut stored_reboot, false, &local, &mut cursor,
        )
    }).unwrap();
    assert!(matches!(reconciled, Stage::AlreadyAborted), "empty v3 frontier with expired abort receipt must reconcile to AlreadyAborted");
    assert_eq!(link.merkle_begins_seen, 0, "empty v3 frontier reconciliation must not call begin_merkle");

    main_card.fat.unlink(&format!("{STATE}/newt-hub.nhc")).unwrap();
    cleanup_observations(&mut main_card.fat, STATE).unwrap();
    let stats = run_main_removal(
        &mut main_card, addr, &ca, &main_creds, seeded.readers[1].device, RemovalConfig::default(),
    );
    assert_eq!(stats.new_head.epoch, 1);
    drop(server);
    println!("PASS empty v3 frontier expired abort receipt: 0 begin_merkle re-fences, clean 0-book recovery to epoch 1");
}

/// Upgrading mid-legacy-staging (after v2 84-byte progress save) authenticates the
/// saved fence directly, lifts the real legacy fence (even across a lost abort reply
/// + >24h receipt expiry), and finishes a fresh Merkle removal cleanly to epoch 1.
fn test_legacy_inline_upgrade_recovery() {
    let dir = Scratch::new();
    let db = dir.0.join("hub.sqlite");
    let seeded = provision(&db, ORIGIN, |hub| seed::seed(hub, ORIGIN, 3).unwrap());
    let digests = seed_books_sqlite(&db, seeded.head, &seed::CONTENT_KEY, 4);
    let (server, addr, net) = start_addr(&dir.0);
    let ca = dir.0.join("ca.pem");
    drop(net);

    let main_creds = make_credentials(&seeded.readers[0], seeded.head, seed::CONTENT_KEY);
    let mut main_card = boot::Card::new();
    let mut rlink = ReaderNet { net: { let mut h = Https::new(addr, HOST, &ca); h.keep = true; h }, proofs: 0 };
    adopt_on_card(&mut main_card, &mut rlink, &main_creds, &digests[0]);

    let at = main_creds.checkpoint;
    let roster = read_card_roster(&mut main_card, &at);
    let (_, limit) = roster.removal_capacity(&seeded.readers[1].device, newt_core::hub_roster_state::MAX_BODY, &mut [0u8; 4096]).unwrap();
    let plan = Removal::new(&roster, seeded.readers[1].device, &mut [0u8; 4096]).unwrap();
    let main_client = Client::new(
        ORIGIN, &ca_trust(HOST), seeded.readers[0].grant, at.collection, Key::new(2),
    ).unwrap();
    let mut intent_buf = [0u8; 256];
    let intent = cutover::intent(&plan.parent, &plan.core, &mut intent_buf).unwrap();
    let sig = ecdsa::sign::<HostPort>(&main_creds.secrets.signing, &plan.intent, &mut entropy()).unwrap();

    for drop_and_expire in [false, true] {
        let mut req_buf = [0u8; 512];
        let body = cutover::begin_bounded(intent, &sig, limit, &mut req_buf).unwrap();
        let mut h = Https::new(addr, HOST, &ca);
        let reply = main_client.call(&mut h, Operation::CutoverBegin, body.request()).unwrap();
        let service = Service { origin: ORIGIN, grant: &main_creds.grant, collection: &at.collection };
        let inv = cutover::began(&service, body.digest(), intent, &reply).unwrap();
        let expected_fence = inv.fence().unwrap();

        let mut frame = vec![0u8; newt_core::frame::FRAME_BYTES];
        let mut key_record = [0u8; CUTOVER_RECORD];
        let mut package = vec![0u8; MAX_PACKAGE];
        let key_bytes = entropy().key().unwrap();
        seal_cutover_key(
            &mut entropy(), &SEALING_KEY, &at.collection, &plan.intent, &plan.core, &key_bytes, &mut key_record,
        ).unwrap();
        let epoch_key = open_cutover_key(&SEALING_KEY, &at.collection, &plan.intent, &plan.core, &mut key_record).unwrap();
        let mut stored = {
            let mut dummy_key = [0u8; CUTOVER_RECORD];
            let mut file = RecordFile::cutover(&mut main_card.fat, &mut main_card.facts, STATE).unwrap();
            let mut work = Work { sector: frame.first_chunk_mut::<SECTOR>().unwrap(), key: &mut dummy_key, package: &mut package };
            let empty = journal::read::<_, Sha256>(&mut file, &mut work).unwrap();
            journal::prepare::<_, Sha256>(&mut file, &empty, &plan.target, &key_record, work.sector).held().unwrap();
            let s = journal::read::<_, Sha256>(&mut file, &mut work).unwrap();
            // Real v2 layout: 32-byte authenticated fence + 84-byte staged row!
            let mut prog = [0u8; 32 + 84];
            prog[..32].copy_from_slice(&expected_fence);
            prog[32..48].copy_from_slice(&book_id(&seed::ID_KEY, &at.collection, &digests[0]));
            let tag = removal::progress_tag(&epoch_key, &prog).unwrap();
            journal::save_progress::<_, Sha256>(&mut file, &s, &prog, &tag, work.sector).held().unwrap();
            journal::read::<_, Sha256>(&mut file, &mut work).unwrap()
        };
        // `removal::scan_local` (the exact production dispatch) skips `.nhb` scanning for
        // resumed non-frontier journals, so persistent `.nhb` EIO cannot block lifting a live fence!
        let id_key = *main_creds.keys.as_ref().unwrap().id;
        main_card.model.faults.push(Fault::new(Op::Readdir, 1, 10, Effect::Errno("EIO"), 0));
        let local = {
            let mut c = hub_one_book::Card { native: &mut main_card.fat, facts: &mut main_card.facts, state: STATE, lost: || false };
            removal::scan_local(&mut c, &at.collection, &id_key, &mut frame, false, &stored).unwrap()
        };
        assert!(matches!(local, LocalScan::NotNeeded));
        let mut cursor = None;
        let mut h = Https::new(addr, HOST, &ca);
        h.keep = true;
        let mut link = FaultLink::new(h, LinkFaults::default());
        let mut c = hub_one_book::Card { native: &mut main_card.fat, facts: &mut main_card.facts, state: STATE, lost: || false };
        let stage_out = hub_loan::network_with(&mut frame, |room, scratch| {
            removal::stage::<_, _, HostPort, _>(
                &mut link, &mut c, &main_creds, &plan, &epoch_key,
                room, scratch, &mut package, &mut None, &mut entropy(),
                &mut stored, false, &local, &mut cursor,
            )
        }).unwrap();
        main_card.model.faults.clear();
        let Stage::Abort(recovered_fence) = stage_out else {
            panic!("legacy v2 progress upgrade must recover Abort(fence)");
        };
        assert_eq!(recovered_fence, expected_fence);
        assert_eq!(link.merkle_begins_seen, 0);

        let mut h = Https::new(addr, HOST, &ca);
        h.keep = true;
        let mut link = FaultLink::new(h, LinkFaults { drop_abort_reply: drop_and_expire, ..Default::default() });
        let aborted = hub_loan::network_with(&mut frame, |room, scratch| {
            removal::abort::<_, HostPort, _>(
                &mut link, &main_creds, &mut entropy(), &plan, &recovered_fence, room, scratch, &stored,
            )
        }).unwrap();
        if drop_and_expire {
            assert!(aborted.is_none() && link.abort_sent);
            expire_all_hub_receipts(&db);
            main_card.boot();
            let mut stored_reboot = {
                let mut file = RecordFile::cutover(&mut main_card.fat, &mut main_card.facts, STATE).unwrap();
                let mut work = Work { sector: frame.first_chunk_mut::<SECTOR>().unwrap(), key: &mut key_record, package: &mut package };
                journal::read::<_, Sha256>(&mut file, &mut work).unwrap()
            };
            let mut h = Https::new(addr, HOST, &ca);
            h.keep = true;
            let mut link2 = FaultLink::new(h, LinkFaults::default());
            let mut c = hub_one_book::Card { native: &mut main_card.fat, facts: &mut main_card.facts, state: STATE, lost: || false };
            let reconciled = hub_loan::network_with(&mut frame, |room, scratch| {
                removal::stage::<_, _, HostPort, _>(
                    &mut link2, &mut c, &main_creds, &plan, &epoch_key,
                    room, scratch, &mut package, &mut None, &mut entropy(),
                    &mut stored_reboot, false, &LocalScan::NotNeeded, &mut cursor,
                )
            }).unwrap();
            assert!(matches!(reconciled, Stage::AlreadyAborted), "v2 progress with expired abort receipt must reconcile via pairing/pending");
            assert_eq!(link2.merkle_begins_seen, 0);
        } else {
            assert!(aborted.is_some(), "confirmed abort must lift real legacy fence");
        }
        main_card.fat.unlink(&format!("{STATE}/newt-hub.nhc")).unwrap();
        cleanup_observations(&mut main_card.fat, STATE).unwrap();
    }

    let stats = run_main_removal(
        &mut main_card, addr, &ca, &main_creds, seeded.readers[1].device, RemovalConfig::default(),
    );
    assert_eq!(stats.new_head.epoch, 1);
    drop(server);
    println!("PASS legacy v2-progress upgrade recovery (normal + lost abort reply & >24h expired receipt) -> clean Merkle removal to epoch 1");
}

/// Dropping the committed `/v1/cutover/begin_merkle` reply (after the pinned 10c47ba Hub
/// created the live fence and retired the target) leaves the pre-begin challenge nonce
/// persisted in `.nhc`. Cold-booting aborts that exact live fence with ZERO re-begins and
/// lets a fresh removal complete cleanly to epoch 1.
fn test_lost_begin_merkle_reply_recovers_and_lifts_fence() {
    let dir = Scratch::new();
    let db = dir.0.join("hub.sqlite");
    let seeded = provision(&db, ORIGIN, |hub| seed::seed(hub, ORIGIN, 3).unwrap());
    let digests = seed_books_sqlite(&db, seeded.head, &seed::CONTENT_KEY, 8);
    let (server, addr, net) = start_addr(&dir.0);
    let ca = dir.0.join("ca.pem");
    drop(net);

    let main_creds = make_credentials(&seeded.readers[0], seeded.head, seed::CONTENT_KEY);
    let mut main_card = boot::Card::new();
    let mut rlink = ReaderNet { net: { let mut h = Https::new(addr, HOST, &ca); h.keep = true; h }, proofs: 0 };
    adopt_on_card(&mut main_card, &mut rlink, &main_creds, &digests[0]);

    let at = main_creds.checkpoint;
    let roster = read_card_roster(&mut main_card, &at);
    let plan = Removal::new(&roster, seeded.readers[1].device, &mut [0u8; 4096]).unwrap();
    let mut frame = vec![0u8; newt_core::frame::FRAME_BYTES];
    let mut key_record = [0u8; CUTOVER_RECORD];
    let mut package = vec![0u8; MAX_PACKAGE];
    let key_bytes = entropy().key().unwrap();
    seal_cutover_key(
        &mut entropy(), &SEALING_KEY, &at.collection, &plan.intent, &plan.core, &key_bytes, &mut key_record,
    ).unwrap();
    let mut stored = {
        let mut dummy_key = [0u8; CUTOVER_RECORD];
        let mut file = RecordFile::cutover(&mut main_card.fat, &mut main_card.facts, STATE).unwrap();
        let mut work = Work { sector: frame.first_chunk_mut::<SECTOR>().unwrap(), key: &mut dummy_key, package: &mut package };
        let empty = journal::read::<_, Sha256>(&mut file, &mut work).unwrap();
        journal::prepare::<_, Sha256>(&mut file, &empty, &plan.target, &key_record, work.sector).held().unwrap();
        journal::read::<_, Sha256>(&mut file, &mut work).unwrap()
    };
    let epoch_key = open_cutover_key(&SEALING_KEY, &at.collection, &plan.intent, &plan.core, &mut key_record).unwrap();
    let id_key = *main_creds.keys.as_ref().unwrap().id;
    let local = {
        let mut c = hub_one_book::Card { native: &mut main_card.fat, facts: &mut main_card.facts, state: STATE, lost: || false };
        removal::sort_local(&mut c, &at.collection, &id_key, &mut frame).unwrap()
    };

    // Fresh removal: Hub commits `/v1/cutover/begin_merkle` (creating the live fence),
    // then the reply is dropped before the client can parse it or save the v3 frontier.
    let mut cursor = None;
    let stage1 = {
        let mut h = Https::new(addr, HOST, &ca);
        h.keep = true;
        let mut link = FaultLink::new(h, LinkFaults { drop_begin_merkle_reply: true, ..Default::default() });
        let mut c = hub_one_book::Card { native: &mut main_card.fat, facts: &mut main_card.facts, state: STATE, lost: || false };
        let out = hub_loan::network_with(&mut frame, |room, scratch| {
            removal::stage::<_, _, HostPort, _>(
                &mut link, &mut c, &main_creds, &plan, &epoch_key,
                room, scratch, &mut package, &mut None, &mut entropy(),
                &mut stored, true, &local, &mut cursor,
            )
        }).unwrap();
        assert!(link.begin_merkle_sent, "Hub must have committed begin_merkle before reply drop");
        out
    };
    assert!(matches!(stage1, Stage::Retry), "dropped begin_merkle reply must return Retry");

    // Cold boot: `.nhc` holds the 32-byte authenticated pre-begin challenge fence.
    main_card.boot();
    let mut stored_reboot = {
        let mut file = RecordFile::cutover(&mut main_card.fat, &mut main_card.facts, STATE).unwrap();
        let mut work = Work { sector: frame.first_chunk_mut::<SECTOR>().unwrap(), key: &mut key_record, package: &mut package };
        journal::read::<_, Sha256>(&mut file, &mut work).unwrap()
    };
    assert!(!stored_reboot.is_frontier() && stored_reboot.progress_len() == 32,
        "cold boot after lost begin_merkle reply must restore the 32-byte pre-begin challenge fence");

    let local_reboot = {
        let mut c = hub_one_book::Card { native: &mut main_card.fat, facts: &mut main_card.facts, state: STATE, lost: || false };
        removal::sort_local(&mut c, &at.collection, &id_key, &mut frame).unwrap()
    };
    let mut cursor_reboot = None;
    let mut h = Https::new(addr, HOST, &ca);
    h.keep = true;
    let mut link2 = FaultLink::new(h, LinkFaults::default());
    let mut c = hub_one_book::Card { native: &mut main_card.fat, facts: &mut main_card.facts, state: STATE, lost: || false };
    let recovered = hub_loan::network_with(&mut frame, |room, scratch| {
        removal::stage::<_, _, HostPort, _>(
            &mut link2, &mut c, &main_creds, &plan, &epoch_key,
            room, scratch, &mut package, &mut None, &mut entropy(),
            &mut stored_reboot, false, &local_reboot, &mut cursor_reboot,
        )
    }).unwrap();
    let Stage::Abort(recovered_fence) = recovered else {
        panic!("expected Stage::Abort(committed_fence) after lost begin_merkle reply");
    };
    assert_eq!(link2.merkle_begins_seen, 0, "recovery after lost begin_merkle reply must not issue another begin");

    let aborted = {
        let mut h = Https::new(addr, HOST, &ca);
        h.keep = true;
        let mut link3 = FaultLink::new(h, LinkFaults::default());
        hub_loan::network_with(&mut frame, |room, scratch| {
            removal::abort::<_, HostPort, _>(
                &mut link3, &main_creds, &mut entropy(), &plan, &recovered_fence, room, scratch, &stored_reboot,
            )
        }).unwrap()
    };
    assert!(aborted.is_some(), "pinned 10c47ba Hub must accept fence-bound abort using the persisted challenge nonce");

    // Clear `.nhc` and verify the collection is unfenced by completing a fresh Merkle removal to epoch 1!
    main_card.fat.unlink(&format!("{STATE}/newt-hub.nhc")).unwrap();
    cleanup_observations(&mut main_card.fat, STATE).unwrap();
    let stats = run_main_removal(
        &mut main_card, addr, &ca, &main_creds, seeded.readers[1].device, RemovalConfig::default(),
    );
    assert_eq!(stats.new_head.epoch, 1);
    drop(server);
    println!("PASS lost begin_merkle reply recovery: persisted challenge aborted live fence with 0 re-begins, recovered to epoch 1");
}

/// Dense local observation fixture (700 locally observed books spanning 2 sorted `.nho`
/// runs across 3 clean TLS passes): verifies `PassCursor`'s `MergePosition` keeps `.nho`
/// seeks strictly linear (O(N + passes*runs)), never re-reading already-consumed rows,
/// and verifies cold-boot (`cursor = None`) still revalidates cleanly to epoch 1.
fn test_dense_local_observations_linear_seeks_across_clean_passes() {
    use core::num::NonZeroU32;
    use newt_core::hub_book_state::{self as book_state, BookState, Owner, Parts, RemoteVersion};

    let dir = Scratch::new();
    let db = dir.0.join("hub.sqlite");
    let seeded = provision(&db, ORIGIN, |hub| seed::seed(hub, ORIGIN, 3).unwrap());
    let digests = seed_books_sqlite(&db, seeded.head, &seed::CONTENT_KEY, 700);
    let (server, addr, net) = start_addr(&dir.0);
    let ca = dir.0.join("ca.pem");
    drop(net);

    let main_creds = make_credentials(&seeded.readers[0], seeded.head, seed::CONTENT_KEY);
    let mut main_card = boot::Card::new();
    let mut rlink = ReaderNet { net: { let mut h = Https::new(addr, HOST, &ca); h.keep = true; h }, proofs: 0 };
    adopt_on_card(&mut main_card, &mut rlink, &main_creds, &digests[0]);

    // Populate durable `.nhb` observations for all 700 books (> RUN_ROWS = 600 -> 2 runs).
    let mut store = SqliteStorage::open(&db, ORIGIN).unwrap();
    let mut sector = [0u8; SECTOR];
    let mut prefix = [0u8; book_state::PREFIX];
    let wire = newt_native_storage::hub_wire::HubWire;
    store.transaction(|tx| {
        for &digest in &digests[1..] {
            let book = book_id(&seed::ID_KEY, &seeded.head.collection, &digest);
            let rec = tx.record(&seeded.head.collection, &book)?.unwrap();
            let owner = Owner { collection: seeded.head.collection, digest };
            let state = BookState::new(owner, Parts {
                observed: Some(RemoteVersion {
                    revision: NonZeroU32::new(rec.revision).unwrap(),
                    digest: rec.digest,
                    roster_version: seeded.head.version,
                    epoch: seeded.head.epoch,
                    head: seeded.head.head,
                }),
                ..Parts::EMPTY
            }).unwrap();
            let mut file = RecordFile::book(&mut main_card.fat, &mut main_card.facts, STATE, &digest).unwrap();
            let book_state::Read::Empty(base) = book_state::read(&mut file, &wire, &owner, &mut prefix, &mut sector) else {
                panic!("expected fresh book slot");
            };
            book_state::save::<_, newt_native_storage::hub_wire::HubWire>(&mut file, base, &state, &mut sector)
                .held().unwrap();
        }
        Ok(())
    }).unwrap();

    let at = main_creds.checkpoint;
    let roster = read_card_roster(&mut main_card, &at);
    let plan = Removal::new(&roster, seeded.readers[1].device, &mut [0u8; 4096]).unwrap();
    let mut frame = vec![0u8; newt_core::frame::FRAME_BYTES];
    let mut key_record = [0u8; CUTOVER_RECORD];
    let mut package = vec![0u8; MAX_PACKAGE];
    let key_bytes = entropy().key().unwrap();
    seal_cutover_key(
        &mut entropy(), &SEALING_KEY, &at.collection, &plan.intent, &plan.core, &key_bytes, &mut key_record,
    ).unwrap();
    let mut stored = {
        let mut dummy_key = [0u8; CUTOVER_RECORD];
        let mut file = RecordFile::cutover(&mut main_card.fat, &mut main_card.facts, STATE).unwrap();
        let mut work = Work { sector: frame.first_chunk_mut::<SECTOR>().unwrap(), key: &mut dummy_key, package: &mut package };
        let empty = journal::read::<_, Sha256>(&mut file, &mut work).unwrap();
        journal::prepare::<_, Sha256>(&mut file, &empty, &plan.target, &key_record, work.sector).held().unwrap();
        journal::read::<_, Sha256>(&mut file, &mut work).unwrap()
    };
    let epoch_key = open_cutover_key(&SEALING_KEY, &at.collection, &plan.intent, &plan.core, &mut key_record).unwrap();
    let id_key = *main_creds.keys.as_ref().unwrap().id;
    let local = {
        let mut c = hub_one_book::Card { native: &mut main_card.fat, facts: &mut main_card.facts, state: STATE, lost: || false };
        removal::sort_local(&mut c, &at.collection, &id_key, &mut frame).unwrap()
    };

    // Count BOTH `seek` calls AND bytes read on `newt-hub.nho` across all 3 clean passes (256 + 256 + 188 = 700).
    let mut cursor: Option<PassCursor> = None;
    let mut pass_fresh = true;
    let mut passes = 0usize;
    let mut total_nho_seeks = 0usize;
    let mut total_nho_bytes_read = 0usize;
    loop {
        main_card.model.trace.clear();
        let mut h = Https::new(addr, HOST, &ca);
        h.keep = true;
        let mut link = FaultLink::new(h, LinkFaults::default());
        let mut c = hub_one_book::Card { native: &mut main_card.fat, facts: &mut main_card.facts, state: STATE, lost: || false };
        let out = hub_loan::network_with(&mut frame, |room, scratch| {
            removal::stage::<_, _, HostPort, _>(
                &mut link, &mut c, &main_creds, &plan, &epoch_key,
                room, scratch, &mut package, &mut None, &mut entropy(),
                &mut stored, pass_fresh, &local, &mut cursor,
            )
        }).unwrap();
        passes += 1;
        // Count seeks and bytes read specifically on `newt-hub.nho` fds opened during this pass.
        let mut nho_fds = Vec::new();
        for line in &main_card.model.trace {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.first() == Some(&"open") && parts.len() >= 5 && parts[1].ends_with("newt-hub.nho") {
                if let Ok(fd) = parts[4].parse::<i32>() { nho_fds.push(fd); }
            } else if parts.first() == Some(&"seek") && parts.len() >= 2 {
                if let Ok(fd) = parts[1].parse::<i32>() && nho_fds.contains(&fd) {
                    total_nho_seeks += 1;
                }
            } else if parts.first() == Some(&"read") && parts.len() >= 4 {
                if let (Ok(fd), Ok(len)) = (parts[1].parse::<i32>(), parts[3].parse::<usize>())
                    && nho_fds.contains(&fd)
                {
                    total_nho_bytes_read += len;
                }
            }
        }
        match out {
            Stage::Continue { staged, total } => {
                assert_eq!(total, 700);
                assert!(staged > 0);
                pass_fresh = false;
            }
            Stage::Draft { .. } => break,
            _ => panic!("unexpected stage outcome during dense local pass"),
        }
    }
    assert_eq!(passes, 3, "700 books at 256/pass must take 3 clean passes");
    // Linear O(N + passes*runs) seeks (~704) AND bytes (~704 * 84 B = ~59 KB), zero full-file re-reads!
    assert!(
        total_nho_seeks < 760,
        "expected linear .nho seeks across 3 clean passes for 700 local books, got {total_nho_seeks}",
    );
    assert!(
        total_nho_bytes_read < 760 * 84,
        "expected zero full-file .nho re-reads across 3 clean passes, got {total_nho_bytes_read} B",
    );

    // Cold boot (`cursor = None`) after Draft is NOT frozen yet -> full prefix revalidation
    // replays from row 0 and finishes removal cleanly to epoch 1!
    main_card.boot();
    let stats = run_main_removal(
        &mut main_card, addr, &ca, &main_creds, seeded.readers[1].device, RemovalConfig::default(),
    );
    assert_eq!(stats.new_head.epoch, 1);
    drop(server);
    println!("PASS dense local observations (700 books, 2 runs, {passes} clean passes): {total_nho_seeks} .nho seeks, {total_nho_bytes_read} B read (linear, zero full-file re-reads), cold-boot revalidation -> epoch 1");
}

/// The card loses `.nhc` outright (both copies) after `begin_merkle` fenced the
/// collection and retired the target. The intent is a pure function of the parent
/// head and the target, and a fence stops every roster commit, so removing the same
/// Newt again rebuilds the same intent: the Hub hands back the live fence and the
/// removal finishes. Another Newt is refused without touching the fence.
fn test_total_cutover_loss_under_live_fence_resumes_same_target() {
    let dir = Scratch::new();
    let db = dir.0.join("hub.sqlite");
    let seeded = provision(&db, ORIGIN, |hub| seed::seed(hub, ORIGIN, 3).unwrap());
    let digests = seed_books_sqlite(&db, seeded.head, &seed::CONTENT_KEY, 24);
    let (server, addr, net) = start_addr(&dir.0);
    let ca = dir.0.join("ca.pem");
    drop(net);

    let main_creds = make_credentials(&seeded.readers[0], seeded.head, seed::CONTENT_KEY);
    let mut main_card = boot::Card::new();
    let mut rlink = ReaderNet { net: { let mut h = Https::new(addr, HOST, &ca); h.keep = true; h }, proofs: 0 };
    adopt_on_card(&mut main_card, &mut rlink, &main_creds, &digests[0]);
    let mut surv_creds = make_credentials(&seeded.readers[2], seeded.head, seed::CONTENT_KEY);
    let mut surv_card = boot::Card::new();
    adopt_on_card(&mut surv_card, &mut rlink, &surv_creds, &digests[23]);
    let removed_creds = make_credentials(&seeded.readers[1], seeded.head, seed::CONTENT_KEY);
    let mut removed_card = boot::Card::new();
    adopt_on_card(&mut removed_card, &mut rlink, &removed_creds, &digests[23]);
    // The Hub's own record of the fence: (fenced, intent, fence).
    let fence = || {
        let mut store = SqliteStorage::open(&db, ORIGIN).unwrap();
        store.transaction(|tx| {
            let fenced = tx.collection(&main_creds.checkpoint.collection)?.is_some_and(|c| c.fenced);
            Ok((fenced, tx.cutover(&main_creds.checkpoint.collection)?.map(|c| (c.intent, c.fence))))
        }).unwrap()
    };
    let mut removed_sync = |card: &mut boot::Card| {
        card.boot();
        pass(card, &mut rlink, &removed_creds, &digests[23]).0
    };

    let at = main_creds.checkpoint;
    let target = seeded.readers[1].device;
    let other = seeded.readers[2].device;
    let roster = read_card_roster(&mut main_card, &at);
    let plan = Removal::new(&roster, target, &mut [0u8; 4096]).unwrap();
    let id_key = *main_creds.keys.as_ref().unwrap().id;
    let mut frame = vec![0u8; newt_core::frame::FRAME_BYTES];
    let mut package = vec![0u8; MAX_PACKAGE];

    // A fresh removal of `target` as `remove()` runs it, until the link drops
    // after the Hub acknowledged its first stage batch.
    let fresh_stage = |card: &mut boot::Card, plan: &Removal, faults: LinkFaults, frame: &mut Vec<u8>,
                       package: &mut Vec<u8>| {
        let mut key_record = [0u8; CUTOVER_RECORD];
        let key_bytes = entropy().key().unwrap();
        seal_cutover_key(
            &mut entropy(), &SEALING_KEY, &at.collection, &plan.intent, &plan.core, &key_bytes, &mut key_record,
        ).unwrap();
        let mut stored = {
            let mut dummy = [0u8; CUTOVER_RECORD];
            let mut file = RecordFile::cutover(&mut card.fat, &mut card.facts, STATE).unwrap();
            let mut work = Work { sector: frame.first_chunk_mut::<SECTOR>().unwrap(), key: &mut dummy, package };
            let empty = journal::read::<_, Sha256>(&mut file, &mut work).unwrap();
            assert_eq!(empty.phase(), Phase::Empty, "a lost .nhc must read as no removal");
            journal::prepare::<_, Sha256>(&mut file, &empty, &plan.target, &key_record, work.sector).held().unwrap();
            journal::read::<_, Sha256>(&mut file, &mut work).unwrap()
        };
        let epoch_key = open_cutover_key(&SEALING_KEY, &at.collection, &plan.intent, &plan.core, &mut key_record)
            .unwrap();
        let local = {
            let mut c = hub_one_book::Card { native: &mut card.fat, facts: &mut card.facts, state: STATE, lost: || false };
            removal::sort_local(&mut c, &at.collection, &id_key, frame).unwrap()
        };
        let mut h = Https::new(addr, HOST, &ca);
        h.keep = true;
        let mut link = FaultLink::new(h, faults);
        let mut c = hub_one_book::Card { native: &mut card.fat, facts: &mut card.facts, state: STATE, lost: || false };
        let out = hub_loan::network_with(frame, |room, scratch| {
            removal::stage::<_, _, HostPort, _>(
                &mut link, &mut c, &main_creds, plan, &epoch_key,
                room, scratch, package, &mut None, &mut entropy(),
                &mut stored, true, &local, &mut None,
            )
        }).unwrap();
        (out, link.merkle_begins_seen, link.stage_batches_seen)
    };

    let faults = LinkFaults { drop_after_stage_batches: Some(1), ..Default::default() };
    let (_, begins, batches) = fresh_stage(&mut main_card, &plan, faults, &mut frame, &mut package);
    assert!(begins == 1 && batches >= 1, "the Hub must fence and stage before the card is lost");
    let (fenced, Some((intent, live))) = fence() else { panic!("begin_merkle left no fence") };
    assert!(fenced && intent == plan.intent);

    // Both copies damaged: no state, so `remove()` retries, and nothing repairs
    // or clears the file. The owner moves it aside before going on.
    main_card.boot();
    let nhc = format!("{STATE}/newt-hub.nhc");
    let size = main_card.model.files.get(&nhc).unwrap().durable.len();
    let damaged = vec![0xa5u8; size];
    main_card.fat.model.files.insert(nhc.clone(), model::File { durable: damaged.clone(), readable: damaged.clone() });
    {
        let mut key = [0u8; CUTOVER_RECORD];
        let mut file = RecordFile::cutover(&mut main_card.fat, &mut main_card.facts, STATE).unwrap();
        let mut work = Work { sector: frame.first_chunk_mut::<SECTOR>().unwrap(), key: &mut key, package: &mut package };
        assert!(journal::read::<_, Sha256>(&mut file, &mut work).is_none(), "damaged copies must not read as a removal");
    }
    assert_eq!(main_card.model.files.get(&nhc).unwrap().durable, damaged, "a damaged .nhc was rewritten");

    // Both copies gone: the whole file, as moving it aside or a reformatted State folder leaves it.
    main_card.fat.unlink(&nhc).unwrap();
    cleanup_observations(&mut main_card.fat, STATE).unwrap();

    // Another Newt: the live fence refuses its begin and stays in place.
    let wrong = Removal::new(&roster, other, &mut [0u8; 4096]).unwrap();
    assert_ne!(wrong.intent, plan.intent);
    let (refused, begins, _) = fresh_stage(&mut main_card, &wrong, LinkFaults::default(), &mut frame, &mut package);
    assert!(matches!(refused, Stage::BeginRefused), "a different removal must be refused under the live fence");
    assert_eq!(begins, 1);
    assert_eq!(fence(), (true, Some((plan.intent, live))), "the refused removal moved the fence");
    assert!(matches!(removed_sync(&mut removed_card), Pass::UnknownNewt), "the fenced removal's Newt kept access");
    // `remove()` clears the refused attempt's `.nhc` (`cutover_finished`).
    main_card.fat.unlink(&nhc).unwrap();
    cleanup_observations(&mut main_card.fat, STATE).unwrap();
    assert_eq!(Removal::new(&roster, target, &mut [0u8; 4096]).unwrap().intent, plan.intent,
        "the same Newt must rebuild the fenced intent");

    // The same Newt, interrupted: the begin reply is lost after `.nhc` saved its
    // challenge, which is not the live fence. Every retry asks to abort that
    // challenge and is refused, so the owner removes `.nhc` again (as the doc says).
    let faults = LinkFaults { drop_begin_merkle_reply: true, ..Default::default() };
    let (lost, begins, _) = fresh_stage(&mut main_card, &plan, faults, &mut frame, &mut package);
    assert!(matches!(lost, Stage::Retry) && begins == 1, "a lost begin reply must retry");
    main_card.boot();
    let mut key_record = [0u8; CUTOVER_RECORD];
    let mut stored = {
        let mut file = RecordFile::cutover(&mut main_card.fat, &mut main_card.facts, STATE).unwrap();
        let mut work = Work { sector: frame.first_chunk_mut::<SECTOR>().unwrap(), key: &mut key_record, package: &mut package };
        journal::read::<_, Sha256>(&mut file, &mut work).unwrap()
    };
    assert!(!stored.is_frontier() && stored.progress_len() == 32, "the challenge was not saved before begin");
    let epoch_key = open_cutover_key(&SEALING_KEY, &at.collection, &plan.intent, &plan.core, &mut key_record).unwrap();
    let local = {
        let mut c = hub_one_book::Card { native: &mut main_card.fat, facts: &mut main_card.facts, state: STATE, lost: || false };
        removal::sort_local(&mut c, &at.collection, &id_key, &mut frame).unwrap()
    };
    let resumed = {
        let mut h = Https::new(addr, HOST, &ca);
        h.keep = true;
        let mut link = FaultLink::new(h, LinkFaults::default());
        let mut c = hub_one_book::Card { native: &mut main_card.fat, facts: &mut main_card.facts, state: STATE, lost: || false };
        hub_loan::network_with(&mut frame, |room, scratch| {
            removal::stage::<_, _, HostPort, _>(
                &mut link, &mut c, &main_creds, &plan, &epoch_key,
                room, scratch, &mut package, &mut None, &mut entropy(),
                &mut stored, false, &local, &mut None,
            )
        }).unwrap()
    };
    let Stage::Abort(challenge) = resumed else { panic!("the resumed try must ask to abort its saved challenge") };
    assert_ne!(challenge, live, "the saved challenge must not be the live fence");
    let aborted = {
        let mut h = Https::new(addr, HOST, &ca);
        h.keep = true;
        let mut link = FaultLink::new(h, LinkFaults::default());
        hub_loan::network_with(&mut frame, |room, scratch| {
            removal::abort::<_, HostPort, _>(&mut link, &main_creds, &mut entropy(), &plan, &challenge, room, scratch, &stored)
        }).unwrap()
    };
    assert!(aborted.is_none(), "an abort of a challenge that is not the live fence succeeded");
    assert_eq!(fence(), (true, Some((plan.intent, live))), "the interrupted try moved the fence");
    assert!(matches!(removed_sync(&mut removed_card), Pass::UnknownNewt), "the fenced removal's Newt kept access");
    main_card.fat.unlink(&nhc).unwrap();
    cleanup_observations(&mut main_card.fat, STATE).unwrap();

    // The same Newt: the Hub returns the live fence and the removal finishes.
    let stats = run_main_removal(&mut main_card, addr, &ca, &main_creds, target, RemovalConfig::default());
    assert_eq!(stats.new_head.epoch, 1, "removing the same Newt again must finish the fenced removal");
    assert_eq!(fence(), (false, None), "the finished removal left the collection fenced");
    assert!(matches!(removed_sync(&mut removed_card), Pass::UnknownNewt), "the removed Newt got access back");

    // The lost key's staged batch was staged again under the new one: a
    // survivor rotates and reads books from both sides of the loss.
    let mut link = ReaderNet { net: { let mut h = Https::new(addr, HOST, &ca); h.keep = true; h }, proofs: 0 };
    surv_card.boot();
    let (outcome, keys) = pass(&mut surv_card, &mut link, &surv_creds, &digests[23]);
    assert_eq!(outcome, Pass::Rotation);
    assert_eq!(keys.unwrap().checkpoint(), stats.new_head);
    surv_creds.checkpoint = stats.new_head;
    surv_creds.keys.as_mut().unwrap().content = Zeroizing::new(stats.new_content_key);
    for d in [&digests[0], &digests[5], &digests[23]] {
        surv_card.boot();
        assert_eq!(pass(&mut surv_card, &mut link, &surv_creds, d).0, Pass::Desk(Turn::Done(Ended::Waiting)),
            "a survivor must read every book after the resumed removal");
    }
    drop(server);
    println!("PASS total .nhc loss under a live fence: another Newt refused, an interrupted try kept the fence, the same Newt resumed to epoch 1 and a survivor read its books");
}

pub fn run() {
    test_retryable_local_read_in_batch_2_with_carried();
    test_lost_abort_reply_and_failed_local_cleanup_on_v3_frontier();
    test_empty_v3_frontier_expired_abort_receipt();
    test_zero_progress_lost_abort_and_expired_legacy_receipts();
    test_legacy_inline_upgrade_recovery();
    test_lost_begin_merkle_reply_recovers_and_lifts_fence();
    test_total_cutover_loss_under_live_fence_resumes_same_target();
    test_dense_local_observations_linear_seeks_across_clean_passes();
}
