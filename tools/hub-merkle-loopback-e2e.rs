// SPDX-License-Identifier: MIT
//! End-to-end 2,000-book + 4-Newt removal, consecutive ManifestRoot removal,
//! and full power-cut fault-injection suite against the pinned 10c47ba server.
use super::model::{Effect, Fault, Op};
use super::*;
use std::{cell::Cell, rc::Rc};
use newt_core::{
    hub_cutover::{self as journal, Frontier as CutoverFrontier, MAX_PACKAGE, Phase, STATE_BYTES, Work},
    hub_slots::{SECTOR, Saved},
};
use newt_hub_protocol::{
    client::{
        cutover::{SavedCommit, VerifiedCommit},
    },
    device::seal::{CUTOVER_RECORD, open_cutover_key, seal_cutover_key},
    ecdsa,
    hub::storage::{Record, Storage, Transaction},
    roster::VerifiedRoster,
};
use newt_hub_server::sqlite::SqliteStorage;
use newt_native_storage::{
    hub_cutover::cleanup_observations,
    hub_one_book::removal::{self, FrontierMac, LocalScan, PassCursor, Removal, Stage},
    hub_records::RecordFile,
    hub_wire::Sha256,
};

const SEALING_KEY: [u8; 32] = [0x61; 32];

/// The fastest device batch is about 0.25 s, so at most one challenge per
/// 125 ms. Unpaced, the host spends the Hub's 1,024-challenge burst in seconds
/// and draws refusals that a device cannot.
const CHALLENGE_SPACING: std::time::Duration = std::time::Duration::from_millis(125);

thread_local! {
    static LAST_CHALLENGE: Cell<Option<std::time::Instant>> = const { Cell::new(None) };
}

/// Wait until the device could have sent the next challenge.
fn pace_challenge() {
    LAST_CHALLENGE.with(|last| {
        if let Some(at) = last.get() {
            std::thread::sleep(CHALLENGE_SPACING.saturating_sub(at.elapsed()));
        }
        last.set(Some(std::time::Instant::now()));
    });
}

fn make_credentials(reader: &seed::Reader, head: Checkpoint, content_key: [u8; 32]) -> DeviceCredentials {
    let mut creds = DeviceCredentials::new(
        ORIGIN,
        Trust::Pin([9; 32]),
        reader.device,
        reader.grant,
        DeviceSecrets {
            signing: Zeroizing::new(reader.signing),
            service: Zeroizing::new(reader.service),
            wrap: Zeroizing::new(reader.wrap),
        },
        head,
    ).unwrap();
    creds.keys = Some(CollectionKeys {
        id: Zeroizing::new(seed::ID_KEY),
        content: Zeroizing::new(content_key),
    });
    creds
}

fn seed_books_sqlite(db: &Path, at: Checkpoint, content_key: &[u8; 32], count: u32) -> Vec<[u8; 32]> {
    let mut digests = Vec::with_capacity(count as usize);
    let mut store = SqliteStorage::open(db, ORIGIN).unwrap();
    let locator = support::vector("Locator");
    store.transaction(|tx| {
        for i in 0..count {
            let mut digest = [0u8; 32];
            digest[..4].copy_from_slice(&i.to_be_bytes());
            digest[31] = 0x55;
            let book = book_id(&seed::ID_KEY, &at.collection, &digest);
            let mut buf = [0u8; 1024];
            let env = newt_hub_protocol::client::seal_position(
                &mut entropy(),
                content_key,
                &Position {
                    book,
                    revision: 1,
                    predecessor: None,
                    locator: &locator,
                    binding: Binding::Writer(at),
                },
                &mut buf,
            ).unwrap();
            let record = Record {
                revision: 1,
                digest: sha256(env),
                envelope: env.to_vec(),
            };
            tx.save_record(at.collection, book, record)?;
            digests.push(digest);
        }
        Ok(())
    }).unwrap();
    digests.sort_by_key(|d| book_id(&seed::ID_KEY, &at.collection, d));
    digests
}

/// One record written by `writer`, an earlier roster version than the head.
fn seed_book_at(db: &Path, writer: Checkpoint, content_key: &[u8; 32], digest: &[u8; 32]) {
    let mut store = SqliteStorage::open(db, ORIGIN).unwrap();
    let book = book_id(&seed::ID_KEY, &writer.collection, digest);
    let mut buf = [0u8; 1024];
    let env = newt_hub_protocol::client::seal_position(&mut entropy(), content_key, &Position {
        book, revision: 1, predecessor: None, locator: &support::vector("Locator"), binding: Binding::Writer(writer),
    }, &mut buf).unwrap();
    store.transaction(|tx| tx.save_record(writer.collection, book, Record { revision: 1, digest: sha256(env), envelope: env.to_vec() }))
        .unwrap();
}

fn adopt_on_card(card: &mut boot::Card, net: &mut ReaderNet, creds: &DeviceCredentials, digest: &[u8; 32]) {
    let (outcome, _) = pass(card, net, creds, digest);
    assert!(
        matches!(outcome, Pass::Desk(Turn::Done(Ended::Current | Ended::Waiting))),
        "expected sync pass to adopt roster and book, got {outcome:?}"
    );
}

fn assert_write_fault_on_file(trace: &[String], filename: &str) {
    let mut target_fds = Vec::new();
    let mut hit = false;
    for line in trace {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.first() == Some(&"open") && parts.len() >= 5 && parts[1].ends_with(filename) {
            if let Ok(fd) = parts[4].parse::<i32>() {
                target_fds.push(fd);
            }
        } else if parts.first() == Some(&"write") && parts.len() >= 6 && parts[5] == "EIO" {
            if let (Ok(fd), Ok(len)) = (parts[1].parse::<i32>(), parts[3].parse::<usize>()) {
                if target_fds.contains(&fd) && len > 0 {
                    hit = true;
                }
            }
        }
    }
    assert!(hit, "expected torn EIO write to {filename} in trace, trace tail: {:?}", &trace[trace.len().saturating_sub(20)..]);
}

#[derive(Clone, Copy)]
struct LinkFaults {
    drop_after_stage_batches: Option<usize>,
    /// The Hub stops answering once it has acknowledged this many stage batches.
    down_after_stage_batches: Option<usize>,
    drop_begin_merkle_reply: bool,
    drop_commit_reply: bool,
    drop_abort_reply: bool,
}

impl Default for LinkFaults {
    fn default() -> Self {
        Self {
            drop_after_stage_batches: None,
            down_after_stage_batches: None,
            drop_begin_merkle_reply: false,
            drop_commit_reply: false,
            drop_abort_reply: false,
        }
    }
}

struct FaultLink {
    net: Https,
    faults: LinkFaults,
    stage_batches_seen: usize,
    merkle_begins_seen: usize,
    legacy_begins_seen: usize,
    shared_stage_batches: Option<Rc<Cell<usize>>>,
    begin_merkle_sent: bool,
    commit_sent: bool,
    abort_sent: bool,
    remaining: u32,
}

impl FaultLink {
    fn new(net: Https, faults: LinkFaults) -> Self {
        Self {
            net,
            faults,
            stage_batches_seen: 0,
            merkle_begins_seen: 0,
            legacy_begins_seen: 0,
            shared_stage_batches: None,
            begin_merkle_sent: false,
            commit_sent: false,
            abort_sent: false,
            remaining: 90_000,
        }
    }
}

impl Link for FaultLink {
    type Failure = Option<u16>;

    fn post(&mut self, path: &str, body: &[u8], reply: &mut [u8]) -> StdResult<usize, Self::Failure> {
        if (self.faults.drop_commit_reply && self.commit_sent)
            || (self.faults.drop_abort_reply && self.abort_sent)
            || self.faults.down_after_stage_batches.is_some_and(|n| self.stage_batches_seen >= n)
        {
            return Err(None);
        }
        if path == "/v1/challenge" {
            pace_challenge();
        }
        if path == "/v1/cutover/begin_merkle" {
            self.merkle_begins_seen += 1;
        }
        if path == "/v1/cutover/begin" {
            self.legacy_begins_seen += 1;
        }
        let (status, bytes) = self.net
            .send(path.strip_prefix("/v1/").unwrap(), &["application/cbor"], body.to_vec())
            .map_err(|_| None)?;
        if path == "/v1/cutover/commit" {
            self.commit_sent = true;
            if self.faults.drop_commit_reply {
                return Err(None);
            }
        }
        if path == "/v1/cutover/abort" {
            self.abort_sent = true;
            if self.faults.drop_abort_reply {
                return Err(None);
            }
        }
        if status.as_u16() != 200 {
            return Err(Some(status.as_u16()));
        }
        if path == "/v1/cutover/begin_merkle" {
            self.begin_merkle_sent = true;
            if self.faults.drop_begin_merkle_reply {
                return Err(None);
            }
        }
        if path == "/v1/cutover/stage_batch" {
            self.stage_batches_seen += 1;
            if let Some(counter) = &self.shared_stage_batches {
                counter.set(self.stage_batches_seen);
            }
            if self.faults.drop_after_stage_batches == Some(self.stage_batches_seen) {
                return Err(None);
            }
        }
        reply[..bytes.len()].copy_from_slice(&bytes);
        Ok(bytes.len())
    }

    fn status(failure: &Self::Failure) -> Option<u16> { *failure }
    fn kept_refusal(failure: &Self::Failure) -> bool { *failure == Some(403) }
    fn remaining_ms(&mut self) -> u32 { self.remaining }
    fn contacted(&self) -> bool { true }
}

fn read_card_roster(card: &mut boot::Card, at: &Checkpoint) -> VerifiedRoster {
    let mut part = [0u8; newt_core::hub_roster_state::PART];
    let mut sector = [0u8; SECTOR];
    let mut work = newt_core::hub_roster_state::Work { part: &mut part, sector: &mut sector };
    let mut file = RecordFile::roster(&mut card.fat, &mut card.facts, STATE).unwrap();
    let newt_core::hub_roster_state::Read::Roster(stored) =
        newt_core::hub_roster_state::read(&mut file, &newt_native_storage::hub_wire::HubWire, &at.collection, &mut work)
    else { panic!("expected saved roster"); };
    let newest = newt_core::hub_roster_state::piece::<_, newt_native_storage::hub_wire::HubWire>(
        &mut file, &stored, newt_core::hub_roster_state::Piece::Newest, &mut work,
    ).unwrap();
    let mut slot = None;
    VerifiedRoster::from_body_into(&mut slot, P256::of::<HostPort>(), at, newest).unwrap();
    slot.unwrap()
}

struct RemovalConfig {
    cold_boot_at_staged: Option<u32>,
    cut_during_sort: bool,
    drop_after_stage_batches: Option<usize>,
    down_after_stage_batches: Option<usize>,
    cut_during_frontier_save: bool,
    cut_during_prepared_mirror: bool,
    cut_during_signed_mirror: bool,
    drop_commit_reply: bool,
    expected_max_package: Option<usize>,
}

impl Default for RemovalConfig {
    fn default() -> Self {
        Self {
            cold_boot_at_staged: None,
            cut_during_sort: false,
            drop_after_stage_batches: None,
            down_after_stage_batches: None,
            cut_during_frontier_save: false,
            cut_during_prepared_mirror: false,
            cut_during_signed_mirror: false,
            drop_commit_reply: false,
            expected_max_package: None,
        }
    }
}

struct RemovalStats {
    continues: Vec<(u32, u32)>,
    draft_len: usize,
    new_head: Checkpoint,
    new_content_key: [u8; 32],
    verified_fault: bool,
}

fn run_main_removal(
    card: &mut boot::Card,
    addr: std::net::SocketAddr,
    ca: &Path,
    creds: &DeviceCredentials,
    target: [u8; 16],
    cfg: RemovalConfig,
) -> RemovalStats {
    let at = creds.checkpoint;
    let roster = read_card_roster(card, &at);
    let plan = Removal::new(&roster, target, &mut [0; 4096]).unwrap();
    let mut continues = Vec::new();
    let mut verified_fault = false;
    let mut cold_booted_at = false;
    let mut did_sort_cut = false;
    let mut did_batch_drop = false;
    let mut did_hub_down = false;
    let mut did_frontier_cut = false;
    let mut did_prepared_cut = false;
    let mut did_signed_cut = false;
    let mut did_commit_drop = false;

    let mut frame = vec![0u8; newt_core::frame::FRAME_BYTES];
    let mut key_record = [0u8; CUTOVER_RECORD];
    let mut package = vec![0u8; MAX_PACKAGE];
    let mut draft_len = 0usize;

    let open_https = || {
        let mut h = Https::new(addr, HOST, ca);
        h.keep = true;
        h
    };

    for attempt in 0..32 {
        assert!(attempt < 31, "removal did not finish in 31 boots");
        let mut stored = {
            let mut file = RecordFile::cutover(&mut card.fat, &mut card.facts, STATE).unwrap();
            let mut work = Work {
                sector: frame.first_chunk_mut::<SECTOR>().unwrap(),
                key: &mut key_record,
                package: &mut package,
            };
            journal::read::<_, Sha256>(&mut file, &mut work).unwrap()
        };

        if let Phase::Signed(len) = stored.phase() {
            if !stored.can_publish() {
                // Verify post-signing immutability: cannot re-sign and cannot abort.
                assert!(!stored.can_abort());
                let mut file = RecordFile::cutover(&mut card.fat, &mut card.facts, STATE).unwrap();
                assert_eq!(
                    journal::sign::<_, Sha256>(&mut file, &stored, 50, &[0x77; 64], frame.first_chunk_mut().unwrap()),
                    Saved::NotSaved
                );
                journal::mirror_package::<_, Sha256>(&mut file, &stored, frame.first_chunk_mut().unwrap())
                    .held().unwrap();
                drop(file);
                stored = {
                    let mut file = RecordFile::cutover(&mut card.fat, &mut card.facts, STATE).unwrap();
                    let mut work = Work {
                        sector: frame.first_chunk_mut::<SECTOR>().unwrap(),
                        key: &mut key_record,
                        package: &mut package,
                    };
                    journal::read::<_, Sha256>(&mut file, &mut work).unwrap()
                };
                assert!(stored.can_publish());
                verified_fault = true;
            }
            let mut r = read_card_roster(card, &at);
            let epoch_key = open_cutover_key(&SEALING_KEY, &at.collection, &plan.intent, &plan.core, &mut key_record).unwrap();
            let saved = SavedCommit::decode(P256::of::<HostPort>(), &package[..len]).unwrap();
            let next_cp = saved.checkpoint().unwrap();
            let verified: VerifiedCommit<'_> = saved.verify(&mut r, &plan.intent, &plan.core).unwrap();
            let drop_reply = cfg.drop_commit_reply && !did_commit_drop;
            let mut link = FaultLink::new(open_https(), LinkFaults { drop_commit_reply: drop_reply, ..Default::default() });
            let published = hub_loan::network_with(&mut frame, |room, scratch| {
                removal::publish::<_, HostPort, _>(&mut link, creds, &at, &verified, room, scratch, &mut entropy())
            }).unwrap();
            if drop_reply {
                assert!(link.commit_sent);
                assert!(published.is_none(), "dropped commit reply must trigger cold-boot retry");
                did_commit_drop = true;
                card.boot();
                continue;
            }
            assert_eq!(published, Some(next_cp.head));
            if cfg.drop_commit_reply {
                verified_fault = true;
            }
            // Cleanup `.nho` and `.nhc` just like `cutover_finished`.
            cleanup_observations(&mut card.fat, STATE).unwrap();
            let _ = card.fat.unlink(&format!("{STATE}/newt-hub.nhc"));
            return RemovalStats {
                continues,
                draft_len,
                new_head: next_cp,
                new_content_key: *epoch_key,
                verified_fault,
            };
        }

        if let Phase::Prepared(len) = stored.phase() {
            if !stored.can_sign() {
                assert!(!stored.can_abort());
                let mut file = RecordFile::cutover(&mut card.fat, &mut card.facts, STATE).unwrap();
                journal::mirror_package::<_, Sha256>(&mut file, &stored, frame.first_chunk_mut().unwrap())
                    .held().unwrap();
                drop(file);
                stored = {
                    let mut file = RecordFile::cutover(&mut card.fat, &mut card.facts, STATE).unwrap();
                    let mut work = Work {
                        sector: frame.first_chunk_mut::<SECTOR>().unwrap(),
                        key: &mut key_record,
                        package: &mut package,
                    };
                    journal::read::<_, Sha256>(&mut file, &mut work).unwrap()
                };
                assert!(stored.can_sign());
                verified_fault = true;
            }
            let epoch_key = open_cutover_key(&SEALING_KEY, &at.collection, &plan.intent, &plan.core, &mut key_record).unwrap();
            assert!(removal::authentic_draft(&SEALING_KEY, &epoch_key, &package[..len], stored.tag()));
            let (offset, digest) = removal::draft_signature(P256::of::<HostPort>(), &package[..len], &plan).unwrap();
            let sig = ecdsa::sign::<HostPort>(&creds.secrets.signing, &digest, &mut entropy()).unwrap();
            if cfg.cut_during_signed_mirror && !did_signed_cut {
                // Sweep cuts to hit the exact torn-mirror Signed state (1 slot durable, !can_publish()).
                let nhc_path = format!("{STATE}/newt-hub.nhc");
                let base_nhc = card.model.files.get(&nhc_path).unwrap().durable.clone();
                let mut found = None;
                let max_cut = ((journal::SLOT_BYTES / SECTOR) * 30) as u32;
                for cut in 1..max_cut {
                    let mut probe = boot::Card::new();
                    probe.fat.model.files.insert(
                        nhc_path.clone(),
                        model::File { durable: base_nhc.clone(), readable: base_nhc.clone() },
                    );
                    probe.cut_in(cut);
                    {
                        let mut file = RecordFile::cutover(&mut probe.fat, &mut probe.facts, STATE).unwrap();
                        let _ = journal::sign::<_, Sha256>(&mut file, &stored, offset, &sig, frame.first_chunk_mut().unwrap());
                    }
                    probe.boot();
                    probe.model.cut_after = None;
                    let mut k = [0u8; CUTOVER_RECORD];
                    let mut p = vec![0u8; MAX_PACKAGE];
                    let read = {
                        let mut file = RecordFile::cutover(&mut probe.fat, &mut probe.facts, STATE).unwrap();
                        let mut work = Work { sector: frame.first_chunk_mut::<SECTOR>().unwrap(), key: &mut k, package: &mut p };
                        journal::read::<_, Sha256>(&mut file, &mut work)
                    };
                    if let Some(s) = read
                        && matches!(s.phase(), Phase::Signed(_))
                        && !s.can_publish()
                    {
                        found = Some(probe.fat.model.files.get(&nhc_path).unwrap().durable.clone());
                        break;
                    }
                }
                let torn = found.expect("must hit torn-mirror Signed state");
                card.fat.model.files.insert(nhc_path, model::File { durable: torn.clone(), readable: torn });
                did_signed_cut = true;
                card.boot();
                card.model.cut_after = None;
                continue;
            }
            let mut file = RecordFile::cutover(&mut card.fat, &mut card.facts, STATE).unwrap();
            journal::sign::<_, Sha256>(&mut file, &stored, offset, &sig, frame.first_chunk_mut().unwrap())
                .held().unwrap();
            continue;
        }

        let id_key = *creds.keys.as_ref().unwrap().id;

        if cfg.cut_during_sort && !did_sort_cut {
            card.model.trace.clear();
            // Tear 24 bytes into `newt-hub.nho`, then keep the card unavailable through
            // error-path `cleanup_observations` (Unlink #2, after open_run's pre-unlink #1)
            // so the damaged 24-byte `.nho` actually survives until reboot!
            card.model.faults.push(Fault::new(Op::Write, 1, 1, Effect::Tear(24), 1));
            card.model.faults.push(Fault::new(Op::Unlink, 2, 10, Effect::Errno("ENODEV"), 0));
            let mut c = hub_one_book::Card { native: &mut card.fat, facts: &mut card.facts, state: STATE, lost: || false };
            let res = removal::sort_local(&mut c, &at.collection, &id_key, &mut frame);
            assert!(res.is_err(), "power cut during sort_local write must fail with transient IO error");
            assert_write_fault_on_file(&card.model.trace, "newt-hub.nho");
            did_sort_cut = true;
            verified_fault = true;
            card.model.power();
            card.boot();
            card.model.faults.clear();
            let torn_nho = card.model.files.get(&format!("{STATE}/newt-hub.nho"))
                .expect("torn newt-hub.nho must still exist on card after power cut during sort");
            assert_eq!(torn_nho.durable.len(), 24, "expected 24-byte torn .nho on reboot");
            continue;
        }

        let local = {
            let mut c = hub_one_book::Card { native: &mut card.fat, facts: &mut card.facts, state: STATE, lost: || false };
            removal::sort_local(&mut c, &at.collection, &id_key, &mut frame).unwrap()
        };
        assert!(matches!(local, LocalScan::Sorted(_)));

        let fresh = stored.phase() == Phase::Empty;
        if fresh {
            let key_bytes = entropy().key().unwrap();
            seal_cutover_key(
                &mut entropy(), &SEALING_KEY, &at.collection, &plan.intent, &plan.core, &key_bytes, &mut key_record,
            ).unwrap();
            let mut file = RecordFile::cutover(&mut card.fat, &mut card.facts, STATE).unwrap();
            journal::prepare::<_, Sha256>(&mut file, &stored, &target, &key_record, frame.first_chunk_mut().unwrap())
                .held().unwrap();
            drop(file);
            stored = {
                let mut file = RecordFile::cutover(&mut card.fat, &mut card.facts, STATE).unwrap();
                let mut work = Work {
                    sector: frame.first_chunk_mut::<SECTOR>().unwrap(),
                    key: &mut key_record,
                    package: &mut package,
                };
                journal::read::<_, Sha256>(&mut file, &mut work).unwrap()
            };
        }

        let epoch_key = open_cutover_key(&SEALING_KEY, &at.collection, &plan.intent, &plan.core, &mut key_record).unwrap();

        let mut cursor: Option<PassCursor> = None;
        let mut pass_fresh = fresh;
        let mut drafted = None;
        let mut draft = None;
        let mut need_cold_boot = false;

        for _ in 0..64 {
            let drop_batch = if cfg.drop_after_stage_batches.is_some() && !did_batch_drop {
                cfg.drop_after_stage_batches
            } else {
                None
            };
            if cfg.cut_during_frontier_save && !did_frontier_cut {
                // Pre-begin `persist_abort_fence` writes `slot_sectors` sectors and
                // initial post-`begin_merkle` `save_frontier` writes `slot_sectors` more;
                // batch 8's `save_frontier` (after 64 books) starts at `2 * slot_sectors + 1`.
                // Tear sector 0 of batch 8's write, then fail subsequent writes (ENODEV)
                // across write_slot's retry!
                let slot_sectors = (journal::SLOT_BYTES / SECTOR) as u32;
                let batch8_write = 2 * slot_sectors + 1;
                card.model.trace.clear();
                card.model.faults.push(Fault::new(Op::Write, batch8_write, 1, Effect::Tear(256), 1));
                card.model.faults.push(Fault::new(
                    Op::Write,
                    batch8_write + 1,
                    2 * slot_sectors + 16,
                    Effect::Errno("ENODEV"),
                    0,
                ));
            }
            let down = cfg.down_after_stage_batches.filter(|_| !did_hub_down);
            let mut link = FaultLink::new(
                open_https(),
                LinkFaults {
                    drop_after_stage_batches: drop_batch,
                    down_after_stage_batches: down,
                    ..Default::default()
                },
            );
            let mut c = hub_one_book::Card { native: &mut card.fat, facts: &mut card.facts, state: STATE, lost: || false };
            let stage_out = hub_loan::network_with(&mut frame, |room, scratch| {
                removal::stage::<_, _, HostPort, _>(
                    &mut link, &mut c, creds, &plan, &epoch_key,
                    room, scratch, &mut package, &mut draft, &mut entropy(),
                    &mut stored, pass_fresh, &local, &mut cursor,
                )
            }).unwrap();

            if cfg.cut_during_frontier_save && !did_frontier_cut {
                assert!(
                    link.stage_batches_seen >= 8,
                    "frontier save cut must fire only after Hub acknowledged at least 8 batches, saw {}",
                    link.stage_batches_seen,
                );
                assert_write_fault_on_file(&card.model.trace, "newt-hub.nhc");
                assert!(matches!(stage_out, Stage::Retry), "torn frontier write must return Retry");
                did_frontier_cut = true;
                verified_fault = true;
                card.model.power();
                card.model.faults.clear();
                need_cold_boot = true;
                break;
            }
            if down.is_some_and(|n| link.stage_batches_seen >= n) {
                // The Hub went away after acknowledging these batches; the
                // reader restarts before it comes back. The pass keeps every
                // acknowledged batch (8 books each) and must not end the
                // removal: an abort here would send cutover/abort on the device.
                let kept = down.unwrap() as u32 * 8;
                assert!(matches!(stage_out, Stage::Continue { staged, .. } if staged == kept),
                    "a Hub outage must keep {kept} staged books and continue");
                did_hub_down = true;
                verified_fault = true;
                need_cold_boot = true;
                break;
            }
            if drop_batch.is_some() && !did_batch_drop && link.stage_batches_seen >= drop_batch.unwrap() {
                did_batch_drop = true;
                verified_fault = true;
                need_cold_boot = true;
                break;
            }

            match stage_out {
                Stage::Continue { staged, total } => {
                    pass_fresh = false;
                    continues.push((staged, total));
                    if cfg.cold_boot_at_staged == Some(staged) && !cold_booted_at {
                        cold_booted_at = true;
                        verified_fault = true;
                        need_cold_boot = true;
                        break;
                    }
                }
                Stage::Draft { inventory } => {
                    let draft = draft.take().expect("Draft fills the draft buffer");
                    let draft = draft.as_ref();
                    package[..draft.len()].copy_from_slice(draft);
                    drafted = Some((draft.len(), inventory));
                    break;
                }
                Stage::Retry => {
                    need_cold_boot = true;
                    break;
                }
                other => panic!("unexpected stage outcome: {}", match other {
                    Stage::Abort(_) => "Abort",
                    Stage::Refused => "Refused",
                    Stage::BeginRefused => "BeginRefused",
                    _ => "Other",
                }),
            }
        }

        if need_cold_boot {
            card.boot();
            card.model.cut_after = None;
            continue;
        }

        let (len, inventory) = drafted.expect("staging must reach Draft");
        draft_len = len;
        if let Some(max_pkg) = cfg.expected_max_package {
            assert!(len <= max_pkg, "draft length {len} exceeded the compact draft bound {max_pkg}");
        }
        let tag = removal::draft_tag(&SEALING_KEY, &epoch_key, &package[..len]);

        // Verify durable frontier matches assembled draft root before freezing (same as hub_remove.rs).
        let mut frontier_bytes = [0u8; STATE_BYTES];
        let mut key_tmp = [0u8; CUTOVER_RECORD];
        let mut sector = [0u8; SECTOR];
        let mut persisted = {
            let mut file = RecordFile::cutover(&mut card.fat, &mut card.facts, STATE).unwrap();
            let mut work = Work { sector: &mut sector, key: &mut key_tmp, package: &mut frontier_bytes };
            journal::read::<_, Sha256>(&mut file, &mut work).unwrap()
        };
        let mac = FrontierMac(&epoch_key);
        let frontier = CutoverFrontier::resume(&mut persisted, &mut frontier_bytes, &inventory, &mac).unwrap();
        let root = frontier.root::<Sha256>().unwrap();
        assert!(removal::draft_matches_root(P256::of::<HostPort>(), &package[..len], &plan, inventory.count, &root));

        if cfg.cut_during_prepared_mirror && !did_prepared_cut {
            // Sweep cuts to hit the exact torn-mirror Prepared state (1 slot durable, !can_sign()).
            let nhc_path = format!("{STATE}/newt-hub.nhc");
            let base_nhc = card.model.files.get(&nhc_path).unwrap().durable.clone();
            let mut found = None;
            let max_cut = ((journal::SLOT_BYTES / SECTOR) * 30) as u32;
            for cut in 1..max_cut {
                let mut probe = boot::Card::new();
                probe.fat.model.files.insert(
                    nhc_path.clone(),
                    model::File { durable: base_nhc.clone(), readable: base_nhc.clone() },
                );
                probe.cut_in(cut);
                {
                    let mut file = RecordFile::cutover(&mut probe.fat, &mut probe.facts, STATE).unwrap();
                    let _ = frontier.freeze::<_, Sha256>(&mut file, &package[..len], &tag, &mut sector);
                }
                probe.boot();
                probe.model.cut_after = None;
                let mut k = [0u8; CUTOVER_RECORD];
                let mut p = vec![0u8; MAX_PACKAGE];
                let read = {
                    let mut file = RecordFile::cutover(&mut probe.fat, &mut probe.facts, STATE).unwrap();
                    let mut work = Work { sector: &mut sector, key: &mut k, package: &mut p };
                    journal::read::<_, Sha256>(&mut file, &mut work)
                };
                if let Some(s) = read
                    && matches!(s.phase(), Phase::Prepared(_))
                    && !s.can_sign()
                {
                    found = Some(probe.fat.model.files.get(&nhc_path).unwrap().durable.clone());
                    break;
                }
            }
            let torn = found.expect("must hit torn-mirror Prepared state");
            card.fat.model.files.insert(nhc_path, model::File { durable: torn.clone(), readable: torn });
            did_prepared_cut = true;
            card.boot();
            card.model.cut_after = None;
            continue;
        }

        let mut file = RecordFile::cutover(&mut card.fat, &mut card.facts, STATE).unwrap();
        frontier.freeze::<_, Sha256>(&mut file, &package[..len], &tag, &mut sector).held().unwrap();
        drop(file);
        cleanup_observations(&mut card.fat, STATE).unwrap();
    }
    unreachable!()
}

fn test_2000_book_4_newt_and_consecutive_removal() {
    let dir = Scratch::new();
    let db = dir.0.join("hub.sqlite");
    let seeded = provision(&db, ORIGIN, |hub| seed::seed(hub, ORIGIN, 4).unwrap());
    assert_eq!(seeded.readers.len(), 4);
    let digests = seed_books_sqlite(&db, seeded.head, &seed::CONTENT_KEY, 2_000);
    let (server, addr, net) = start_addr(&dir.0);
    let ca = dir.0.join("ca.pem");
    drop(net);

    let open_reader_net = || {
        let mut h = Https::new(addr, HOST, &ca);
        h.keep = true;
        ReaderNet { net: h, proofs: 0 }
    };

    let mut main_creds = make_credentials(&seeded.readers[0], seeded.head, seed::CONTENT_KEY);
    let mut surv3_creds = make_credentials(&seeded.readers[2], seeded.head, seed::CONTENT_KEY);
    let mut surv4_creds = make_credentials(&seeded.readers[3], seeded.head, seed::CONTENT_KEY);

    let mut main_card = boot::Card::new();
    let mut surv3_card = boot::Card::new();
    let mut surv4_card = boot::Card::new();
    let mut link = open_reader_net();

    // Sync 5 books across the 2,000-book range on Main Newt so `.nho` has real `.nhb` observations.
    for &idx in &[0usize, 15, 512, 1024, 1999] {
        adopt_on_card(&mut main_card, &mut link, &main_creds, &digests[idx]);
    }
    adopt_on_card(&mut surv3_card, &mut link, &surv3_creds, &digests[0]);
    adopt_on_card(&mut surv4_card, &mut link, &surv4_creds, &digests[1999]);

    // Compact ManifestRoot draft bound for 4 Newts (3 surviving, no recovery) = 1,794 B.
    let tightened_4_newts = 1_794usize;
    let stats1 = run_main_removal(
        &mut main_card,
        addr,
        &ca,
        &main_creds,
        seeded.readers[1].device,
        RemovalConfig {
            expected_max_package: Some(tightened_4_newts),
            ..Default::default()
        },
    );
    assert_eq!(stats1.continues, vec![
        (256, 2000), (512, 2000), (768, 2000), (1024, 2000),
        (1280, 2000), (1536, 2000), (1792, 2000),
    ]);
    assert_eq!(stats1.new_head.epoch, 1);

    // Removed Newt 2 must be denied access immediately.
    let removed_client = Client::new(
        ORIGIN, &ca_trust(HOST), seeded.readers[1].grant, seeded.head.collection,
        Key::new(4), // reader 2's service key scalar = 2*2 = 4
    ).unwrap();
    let mut removed_net = Https::new(addr, HOST, &ca);
    let b0 = book_id(&seed::ID_KEY, &seeded.head.collection, &digests[0]);
    assert!(removed_client.call(&mut removed_net, Operation::RecordRead, &client::record_read(&b0)).is_err());

    // Main Newt and surviving Newts 3 & 4 adopt epoch 1 and verify migrated books + absent proof.
    let mut link = open_reader_net();
    for (card, creds) in [(&mut main_card, &mut main_creds), (&mut surv3_card, &mut surv3_creds), (&mut surv4_card, &mut surv4_creds)] {
        card.boot();
        let (outcome, keys) = pass(card, &mut link, creds, &digests[0]);
        assert_eq!(outcome, Pass::Rotation);
        let keys = keys.unwrap();
        assert_eq!(keys.checkpoint(), stats1.new_head);
        creds.checkpoint = stats1.new_head;
        creds.keys.as_mut().unwrap().content = Zeroizing::new(stats1.new_content_key);
        card.boot();
        assert_eq!(pass(card, &mut link, creds, &digests[0]).0, Pass::Desk(Turn::Done(Ended::Waiting)));
        card.boot();
        assert_eq!(pass(card, &mut link, creds, &digests[1999]).0, Pass::Desk(Turn::Done(Ended::Waiting)));
    }
    let absent_digest = [0xee; 32];
    surv3_card.boot();
    assert_eq!(pass(&mut surv3_card, &mut link, &surv3_creds, &absent_digest).0, Pass::Desk(Turn::Done(Ended::Current)));
    assert!(link.proofs >= 7, "expected Merkle proofs on migrated + absent reads, got {}", link.proofs);

    // Prepare SECOND consecutive removal (epoch 1 -> epoch 2, removing Newt 3) over 2,000 carried ManifestRoot rows!
    // Add 1 brand-new book (total 2,001 books) so carried_sources (2,000) is a strict subset of inventory (2,001).
    let extra_digest = [0xdd; 32];
    let extra_book = book_id(&seed::ID_KEY, &stats1.new_head.collection, &extra_digest);
    let mut buf = [0u8; 1024];
    let extra_env = newt_hub_protocol::client::seal_position(
        &mut entropy(),
        &stats1.new_content_key,
        &Position {
            book: extra_book,
            revision: 1,
            predecessor: None,
            locator: &support::vector("Locator"),
            binding: Binding::Writer(stats1.new_head),
        },
        &mut buf,
    ).unwrap();
    let main_client = Client::new(
        ORIGIN, &ca_trust(HOST), seeded.readers[0].grant, stats1.new_head.collection,
        Key::new(2),
    ).unwrap();
    let upload = client::record_cas(None, extra_env).unwrap();
    assert!(matches!(main_client.mutate(&mut link.net, Operation::RecordCas, &upload), Ok(Outcome::Committed(_))));
    adopt_on_card(&mut main_card, &mut link, &main_creds, &extra_digest);

    // Run second consecutive removal with a cold boot right at staged_count = 512 to exercise
    // `seek_prefix` over authenticated `manifest/page` + `.nho` on 2,000 ManifestRoot rows!
    let stats2 = run_main_removal(
        &mut main_card,
        addr,
        &ca,
        &main_creds,
        seeded.readers[2].device,
        RemovalConfig {
            cold_boot_at_staged: Some(512),
            ..Default::default()
        },
    );
    assert!(stats2.verified_fault, "expected cold boot at 512 during second consecutive removal");
    assert_eq!(stats2.new_head.epoch, 2);

    // Surviving Newt 4 adopts epoch 2 and reads migrated books from both epoch 1->2 and the new book!
    let mut link = open_reader_net();
    surv4_card.boot();
    let (outcome, keys) = pass(&mut surv4_card, &mut link, &surv4_creds, &digests[0]);
    assert_eq!(outcome, Pass::Rotation);
    assert_eq!(keys.unwrap().checkpoint(), stats2.new_head);
    surv4_creds.checkpoint = stats2.new_head;
    surv4_creds.keys.as_mut().unwrap().content = Zeroizing::new(stats2.new_content_key);
    for d in [&digests[0], &digests[1024], &digests[1999], &extra_digest] {
        surv4_card.boot();
        assert_eq!(pass(&mut surv4_card, &mut link, &surv4_creds, d).0, Pass::Desk(Turn::Done(Ended::Waiting)));
    }
    drop(server);
    println!(
        "PASS 2000-book 4-Newt E2E + consecutive removal: epoch 0->1 (2000 books, draft {} B <= {} B, {} passes) + epoch 1->2 (2001 books over 2000 carried ManifestRoot rows + cold-boot resume at 512)",
        stats1.draft_len, tightened_4_newts, stats1.continues.len() + 1
    );
}

fn test_power_cut_fault_injection() {
    let cases: &[(&str, RemovalConfig)] = &[
        ("mid-nho-sort", RemovalConfig { cut_during_sort: true, ..Default::default() }),
        ("mid-stage-batch-uncheckpointed", RemovalConfig { drop_after_stage_batches: Some(2), ..Default::default() }),
        ("mid-nhc-frontier-save", RemovalConfig { cut_during_frontier_save: true, ..Default::default() }),
        ("mid-prepared-mirror", RemovalConfig { cut_during_prepared_mirror: true, ..Default::default() }),
        ("mid-signed-mirror", RemovalConfig { cut_during_signed_mirror: true, ..Default::default() }),
        ("lost-commit-reply", RemovalConfig { drop_commit_reply: true, ..Default::default() }),
    ];

    for (name, cfg_template) in cases {
        let dir = Scratch::new();
        let db = dir.0.join("hub.sqlite");
        let seeded = provision(&db, ORIGIN, |hub| seed::seed(hub, ORIGIN, 3).unwrap());
        // 80 books -> 10 batches (8 checkpointed at 64 + 2 final batches at 80).
        let digests = seed_books_sqlite(&db, seeded.head, &seed::CONTENT_KEY, 80);
        let (server, addr, net) = start_addr(&dir.0);
        let ca = dir.0.join("ca.pem");
        drop(net);

        let main_creds = make_credentials(&seeded.readers[0], seeded.head, seed::CONTENT_KEY);
        let mut surv_creds = make_credentials(&seeded.readers[2], seeded.head, seed::CONTENT_KEY);
        let mut main_card = boot::Card::new();
        let mut surv_card = boot::Card::new();
        let mut link = ReaderNet { net: { let mut h = Https::new(addr, HOST, &ca); h.keep = true; h }, proofs: 0 };
        adopt_on_card(&mut main_card, &mut link, &main_creds, &digests[0]);
        adopt_on_card(&mut main_card, &mut link, &main_creds, &digests[79]);
        adopt_on_card(&mut surv_card, &mut link, &surv_creds, &digests[0]);

        let cfg = RemovalConfig {
            cold_boot_at_staged: cfg_template.cold_boot_at_staged,
            cut_during_sort: cfg_template.cut_during_sort,
            drop_after_stage_batches: cfg_template.drop_after_stage_batches,
            down_after_stage_batches: cfg_template.down_after_stage_batches,
            cut_during_frontier_save: cfg_template.cut_during_frontier_save,
            cut_during_prepared_mirror: cfg_template.cut_during_prepared_mirror,
            cut_during_signed_mirror: cfg_template.cut_during_signed_mirror,
            drop_commit_reply: cfg_template.drop_commit_reply,
            expected_max_package: None,
        };
        let stats = run_main_removal(&mut main_card, addr, &ca, &main_creds, seeded.readers[1].device, cfg);
        assert!(stats.verified_fault, "fault {name} was not actually triggered and recovered");
        assert_eq!(stats.new_head.epoch, 1);

        // Surviving Newt 3 adopts epoch 1 and opens migrated book 0 and book 39.
        let mut link = ReaderNet { net: { let mut h = Https::new(addr, HOST, &ca); h.keep = true; h }, proofs: 0 };
        surv_card.boot();
        let (outcome, keys) = pass(&mut surv_card, &mut link, &surv_creds, &digests[0]);
        assert_eq!(outcome, Pass::Rotation);
        assert_eq!(keys.unwrap().checkpoint(), stats.new_head);
        surv_creds.checkpoint = stats.new_head;
        surv_creds.keys.as_mut().unwrap().content = Zeroizing::new(stats.new_content_key);
        for d in [&digests[0], &digests[79]] {
            surv_card.boot();
            assert_eq!(pass(&mut surv_card, &mut link, &surv_creds, d).0, Pass::Desk(Turn::Done(Ended::Waiting)));
        }
        drop(server);
        println!("PASS power-cut fault injection [{name}]: recovered cleanly to epoch 1 (zero H1 fork)");
    }
}

/// Slot 217 silicon: the Hub went down after acknowledging 9 of 16 batches
/// (72 of 128 books), and the reader restarted before it came back. The
/// resumed removal must stage the rest and commit, never abort.
fn test_hub_down_after_9_batches_then_reboot_resume() {
    let dir = Scratch::new();
    let db = dir.0.join("hub.sqlite");
    let seeded = provision(&db, ORIGIN, |hub| seed::seed(hub, ORIGIN, 3).unwrap());
    let mut digests = seed_books_sqlite(&db, seeded.head, &seed::CONTENT_KEY, 126);
    // Reader A's own books were written before its peers joined.
    let genesis = VerifiedRoster::genesis(P256::HOST, &seeded.head.collection, &seeded.genesis).unwrap();
    let first_add = genesis.clone().advance(&seeded.successors[0]).unwrap();
    let early = [[0xa0; 32], [0xa1; 32]];
    for (digest, writer) in early.iter().zip([genesis.checkpoint(), first_add.checkpoint()]) {
        seed_book_at(&db, writer, &seed::CONTENT_KEY, digest);
    }
    digests.extend(early);
    digests.sort_by_key(|d| book_id(&seed::ID_KEY, &seeded.head.collection, d));
    let (server, addr, net) = start_addr(&dir.0);
    let ca = dir.0.join("ca.pem");
    drop(net);

    let main_creds = make_credentials(&seeded.readers[0], seeded.head, seed::CONTENT_KEY);
    let mut surv_creds = make_credentials(&seeded.readers[2], seeded.head, seed::CONTENT_KEY);
    let mut main_card = boot::Card::new();
    let mut surv_card = boot::Card::new();
    let mut link = ReaderNet { net: { let mut h = Https::new(addr, HOST, &ca); h.keep = true; h }, proofs: 0 };
    for digest in [&digests[0], &digests[64], &digests[127], &early[0], &early[1]] {
        adopt_on_card(&mut main_card, &mut link, &main_creds, digest);
    }
    adopt_on_card(&mut surv_card, &mut link, &surv_creds, &digests[127]);

    let stats = run_main_removal(&mut main_card, addr, &ca, &main_creds, seeded.readers[1].device, RemovalConfig {
        down_after_stage_batches: Some(9),
        ..Default::default()
    });
    assert!(stats.verified_fault, "the Hub never went down after batch 9");
    assert_eq!(stats.new_head.epoch, 1);

    let mut link = ReaderNet { net: { let mut h = Https::new(addr, HOST, &ca); h.keep = true; h }, proofs: 0 };
    surv_card.boot();
    let (outcome, keys) = pass(&mut surv_card, &mut link, &surv_creds, &digests[127]);
    assert_eq!(outcome, Pass::Rotation);
    assert_eq!(keys.unwrap().checkpoint(), stats.new_head);
    surv_creds.checkpoint = stats.new_head;
    surv_creds.keys.as_mut().unwrap().content = Zeroizing::new(stats.new_content_key);
    for d in [&digests[0], &digests[127]] {
        surv_card.boot();
        assert_eq!(pass(&mut surv_card, &mut link, &surv_creds, d).0, Pass::Desk(Turn::Done(Ended::Waiting)));
    }
    drop(server);
    println!("PASS Hub down after 9 of 16 batches (72 of 128 staged), reboot, resume: committed epoch 1, no abort");
}

#[path = "hub-merkle-loopback-recovery.rs"]
mod recovery;

pub fn run() {
    test_hub_down_after_9_batches_then_reboot_resume();
    test_2000_book_4_newt_and_consecutive_removal();
    test_power_cut_fault_injection();
    recovery::run();
}
