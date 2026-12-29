// SPDX-License-Identifier: MIT
//! The Hub journal file and sealing key adapters on the crashable FAT model
//! and a scripted NVS: a write is Saved only when it survives power loss,
//! NotSaved only when the old state stands, and a cut never leaves a journal
//! that is neither the old nor the new one.
#![cfg(feature = "hub")]
extern crate alloc;
pub use newt_native_storage::*;
#[allow(dead_code)] // Reuse the complete existing FAT model.
#[path = "../../tests/sd_reading_state/model.rs"]
mod model;
#[allow(dead_code)]
#[path = "index_store/card.rs"]
mod card;
#[path = "hub_records/boot.rs"]
mod boot;

use boot::Card;
use model::{Effect, Fault, Op};
use newt_core::durable::{
    Backend, BlobRead, Choice, Codec, Commit, DurableWrite, Load, RecordStore, StorageOpen,
    choose_slot, commit_bytes,
};
use newt_core::hub_roster_state as roster;
use newt_core::hub_slots::{self, SECTOR};
use newt_core::wifi_network_store::workflow::KeyBackend;
use newt_hub_protocol::crypto::{NetworkEntropy, TryCryptoRng, TryRng};
use newt_hub_protocol::device::activation::{
    Activation, ApprovedTrust, ForgetRole, Journal, JournalLoad, KeyChange, KeyRead, Outcome, Radio,
    Refusal, Restored, Saved, SealingKey, Status, Unopened, boot_status, decode_status,
    open_journal,
};
use newt_hub_protocol::device::credentials::{CollectionKeys, DeviceCredentials, DeviceSecrets, MAX_PAYLOAD, Trust};
use newt_hub_protocol::device::seal::{self, MAX_RECORD, Purpose};
use newt_hub_protocol::roster::Checkpoint;
use hub_forget::{Off, Warned};
use hub_journal::{FILE_BYTES, HubJournalFile};
use hub_wire::HubWire;
use hub_store::{
    CardJournal, JournalBackend, JournalCodec, JournalSuite, NvsSealingKey, RECORD_BYTES, SUITE_1,
    SUITE_2, VERSION_V2,
};
use std::collections::BTreeMap;
use zeroize::Zeroizing;

// card.rs names its index folder under ROOT; the journal never goes there.
const ROOT: &str = "/sd/Cache";
const STATE: &str = "/sd/Newt/State";
const PATH: &str = "/sd/Newt/State/newt-hub.nhj";
const WARNED: ForgetRole = ForgetRole::SoleAuthority { warned_and_offered_transfer: true };

fn journal(card: &mut Card) -> CardJournal<HubJournalFile<'_, card::Card>> {
    CardJournal(HubJournalFile::new(&mut card.fat, &mut card.facts, STATE).unwrap())
}

type Loaded = core::result::Result<Vec<u8>, JournalLoad>;

fn load(card: &mut Card) -> Loaded {
    load_into(card, 2048)
}

fn load_into(card: &mut Card, room: usize) -> Loaded {
    let mut out = vec![0; room];
    match journal(card).load(&mut out) {
        JournalLoad::Loaded(len) => Ok(out[..len].to_vec()),
        other => Err(other),
    }
}

/// RecordStore's load, mapped as the card load maps it.
fn reference(card: &mut Card, room: usize) -> Loaded {
    let mut file = HubJournalFile::new(&mut card.fat, &mut card.facts, STATE).unwrap();
    match RecordStore::<_, JournalCodec, RECORD_BYTES>::new(&mut file).load() {
        Load::Loaded(record) if record.journal().len() <= room => Ok(record.journal().to_vec()),
        Load::Loaded(_) | Load::Corrupt => Err(JournalLoad::Corrupt),
        Load::Empty => Err(JournalLoad::Empty),
        Load::Failed | Load::Ambiguous => Err(JournalLoad::Failed),
    }
}

fn commit(card: &mut Card, bytes: &[u8]) -> Saved {
    journal(card).commit(bytes)
}

#[test]
fn forget_removes_hub_places_and_preserves_ordinary_reading_records() {
    let mut card = Card::new();
    card.model.dirs.insert(STATE.into());
    let stale = ["nh0123456789abc.nhb", "NH0123456789DEF.NHB", "newt-hub.nhh", "newt-hub.nht"];
    let keep = ["rp0000000000001.nrp", "nh0123456789xyz.nhb", "nh0123456789abcd.nhb", "newt-hub.nhe"];
    for leaf in stale.iter().chain(&keep) {
        card.model.files.insert(format!("{STATE}/{leaf}"), model::File {
            durable: vec![42; 32], readable: vec![42; 32],
        });
    }
    let off = Off::read(&mut journal(&mut card)).unwrap();
    hub_forget::books(&off, &mut card.fat, STATE).unwrap();
    card.boot();
    for leaf in stale {
        assert!(!card.model.files.contains_key(&format!("{STATE}/{leaf}")), "{leaf} survived Forget");
    }
    for leaf in keep {
        assert_eq!(card.model.files[&format!("{STATE}/{leaf}")].durable, vec![42; 32]);
    }
}

#[test]
fn interrupted_forget_does_not_confirm_stale_places_were_removed() {
    let mut card = Card::new();
    card.model.dirs.insert(STATE.into());
    let stale = format!("{STATE}/nh0123456789abc.nhb");
    card.model.files.insert(stale.clone(), model::File {
        durable: vec![42; 32], readable: vec![42; 32],
    });
    card.model.faults.push(Fault::new(Op::Unlink, 1, 1, Effect::Errno("EIO"), 0));
    let off = Off::read(&mut journal(&mut card)).unwrap();
    assert!(hub_forget::books(&off, &mut card.fat, STATE).is_err());
    assert!(card.model.files.contains_key(&stale));
    card.boot();
    let off = Off::read(&mut journal(&mut card)).unwrap();
    hub_forget::books(&off, &mut card.fat, STATE).unwrap();
    assert!(!card.model.files.contains_key(&stale));
}

/// A distinct journal of the largest size.
fn bytes(seed: u8) -> Vec<u8> {
    (0..newt_hub_protocol::device::activation::MAX_JOURNAL).map(|i| seed ^ i as u8).collect()
}

#[test]
fn a_journal_survives_a_cold_boot_and_a_missing_one_creates_nothing() {
    let mut card = Card::new();
    assert_eq!(load(&mut card), Err(JournalLoad::Empty));
    assert!(!card.model.dirs.contains("/sd/Newt"), "a read made a folder");
    assert!(!card.model.files.contains_key(PATH), "a read made the journal");

    assert_eq!(commit(&mut card, &bytes(1)), Saved::Saved);
    assert_eq!(commit(&mut card, &bytes(2)), Saved::Saved);
    card.boot();
    assert_eq!(load(&mut card), Ok(bytes(2)));
    assert_eq!(card.model.files[PATH].durable.len(), FILE_BYTES);
}

#[test]
fn a_smaller_journal_is_off_and_a_commit_replaces_it() {
    let mut card = sized(100);
    assert_eq!(load(&mut card), Err(JournalLoad::Corrupt));
    assert_eq!(boot_status(&mut journal(&mut card)), Status::Off);
    let file = &card.model.files[PATH];
    assert!([&file.durable, &file.readable].iter().all(|b| **b == [7; 100]), "a read changed it");
    assert_eq!(card.writes, 0, "a read wrote");

    assert_eq!(commit(&mut card, &bytes(3)), Saved::Saved);
    card.boot();
    assert_eq!(load(&mut card), Ok(bytes(3)));
}

/// It may be a newer firmware's, so it is not Off and not this one's to write.
#[test]
fn a_larger_journal_or_not_a_file_is_unreadable_and_never_written() {
    for size in [FILE_BYTES + 1, 2 * FILE_BYTES] {
        let mut card = sized(size);
        assert_eq!(load(&mut card), Err(JournalLoad::Failed));
        assert!(Off::read(&mut journal(&mut card)).is_none(), "a larger journal is Off");
        let (_, restored) = Activation::restore(journal(&mut card), sealing(&mut Nvs::default()));
        assert_eq!(restored, Restored::Unreadable);
        assert!(!boot_status(&mut journal(&mut card)).may_connect());
        assert_eq!(commit(&mut card, &bytes(3)), Saved::NotSaved);
        assert_eq!(journal(&mut card).commit_off(&bytes(3)), Saved::NotSaved);
        assert_eq!(journal(&mut card).commit_forget(&bytes(3)), Saved::NotSaved);
        assert!(card.model.files[PATH].durable == vec![7; size], "a larger journal changed");
        assert_eq!(card.writes, 0);
    }
    let mut card = sized(FILE_BYTES);
    card.irregular = true;
    assert_eq!(load(&mut card), Err(JournalLoad::Failed));
}

fn sized(size: usize) -> Card {
    let mut card = Card::new();
    card.model.dirs.extend(["/sd/Newt".into(), STATE.into()]);
    card.model.files.insert(PATH.into(), model::File { durable: vec![7; size], readable: vec![7; size] });
    card
}

#[test]
fn a_failed_sync_is_unconfirmed_and_never_reads_as_the_new_journal() {
    let mut card = Card::new();
    assert_eq!(commit(&mut card, &bytes(1)), Saved::Saved);
    // The card keeps every write in FAT's buffers and never syncs again,
    // through sync or close.
    for op in [Op::Sync, Op::Close] {
        card.model.faults.push(Fault::new(op, 1, u32::MAX, Effect::Errno("EIO"), 0));
    }
    let mut file = journal(&mut card);
    assert_eq!(file.commit(&bytes(2)), Saved::Unconfirmed);
    // The same owner refuses to read bytes that may exist only in a buffer.
    let mut out = [0; 2048];
    assert_eq!(file.load(&mut out), JournalLoad::Failed);
    drop(file);
    card.model.faults.clear();
    card.boot();
    assert_eq!(load(&mut card), Ok(bytes(1)));
}

#[test]
fn a_slot_left_in_the_buffer_never_reads_back_in_the_same_session() {
    let mut card = Card::new();
    assert_eq!(commit(&mut card, &bytes(1)), Saved::Saved);
    card.model.faults.push(Fault::new(Op::Sync, 1, u32::MAX, Effect::Errno("EIO"), 0));
    let mut file = HubJournalFile::new(&mut card.fat, &mut card.facts, STATE).unwrap();
    assert_eq!(file.begin(hub_journal::NAMESPACE, false), StorageOpen::Opened);
    let (written, mut readback) = ([0x3c; 512], [0; 512]);
    assert_eq!(commit_bytes(&mut file, "slot1", &written, &mut readback), Commit::Unconfirmed);
    let mut out = [0; 512];
    assert_eq!(file.read_blob("slot1", &mut out), BlobRead::Failed, "a buffered slot read back");
}

#[test]
fn one_failed_sync_is_drained_before_the_retry() {
    let mut card = Card::new();
    assert_eq!(commit(&mut card, &bytes(1)), Saved::Saved);
    card.model.faults.push(Fault::new(Op::Sync, 1, 1, Effect::Errno("EIO"), 0));
    assert_eq!(commit(&mut card, &bytes(2)), Saved::Saved);
    card.boot();
    assert_eq!(load(&mut card), Ok(bytes(2)));
}

#[test]
fn a_writable_reopen_settles_before_it_writes() {
    let mut card = Card::new();
    assert_eq!(commit(&mut card, &bytes(1)), Saved::Saved);
    card.model.faults.push(Fault::new(Op::Sync, 1, 2, Effect::Errno("EIO"), 0));
    let mut journal = journal(&mut card);
    assert_eq!(journal.commit(&bytes(2)), Saved::Unconfirmed);
    assert_eq!(journal.commit(&bytes(3)), Saved::Saved, "a writable reopen did not settle");
}

/// The newer slot may be only in the buffer, so a retry that overwrote the
/// older one first could lose both.
#[test]
fn a_retry_settles_before_it_overwrites_the_only_synced_copy() {
    for nth in 1..=2 {
        let mut card = Card::new();
        assert_eq!(commit(&mut card, &bytes(1)), Saved::Saved);
        for op in [Op::Sync, Op::Close] {
            card.model.faults.push(Fault::new(op, 1, u32::MAX, Effect::Errno("EIO"), 0));
        }
        assert_eq!(commit(&mut card, &bytes(2)), Saved::Unconfirmed);
        card.model.faults.remove(0);
        card.model.faults.push(Fault::new(Op::Write, nth, u32::MAX, Effect::Tear(200), 0));
        assert_eq!(commit(&mut card, &bytes(3)), Saved::Unconfirmed);
        card.boot();
        let stands = load(&mut card);
        assert!(stands == Ok(bytes(1)) || stands == Ok(bytes(2)), "write {nth} lost both: {stands:?}");
    }
}

/// Cut power after each card call of one commit, then boot on what was
/// durable. `old` is the journal before the commit, if any.
fn sweep(old: Option<Vec<u8>>) {
    let new = bytes(9);
    for steps in 1.. {
        let mut card = Card::new();
        if let Some(old) = &old {
            assert_eq!(commit(&mut card, &bytes(3)), Saved::Saved);
            assert_eq!(commit(&mut card, old), Saved::Saved);
        }
        card.cut_in(steps);
        let saved = commit(&mut card, &new);
        if !card.off {
            assert_eq!(saved, Saved::Saved, "an uncut commit");
            return;
        }
        card.boot();
        let after = load(&mut card);
        let stood = match &old {
            Some(old) => after.as_ref() == Ok(old),
            // Off: missing, or a creation that never finished.
            None => matches!(after, Err(JournalLoad::Empty | JournalLoad::Corrupt)),
        };
        match saved {
            Saved::Saved => assert_eq!(after, Ok(new.clone()), "cut after {steps}: Saved was lost"),
            Saved::NotSaved => assert!(stood, "cut after {steps}: NotSaved but {after:?}"),
            Saved::Unconfirmed => assert!(stood || after == Ok(new.clone()), "cut after {steps}: {after:?}"),
        }
        // Whatever the cut left, the next commit saves.
        assert_eq!(commit(&mut card, &new), Saved::Saved, "cut after {steps}: no recovery");
        card.boot();
        assert_eq!(load(&mut card), Ok(new.clone()));
    }
}

#[test]
fn a_cut_during_the_first_commit_leaves_off_or_the_journal() {
    sweep(None);
}

#[test]
fn a_cut_during_a_later_commit_leaves_the_old_or_the_new_journal() {
    sweep(Some(bytes(4)));
}

/// One journal record, built by hand so a test can choose every field.
fn record(sequence: u32, journal: &[u8]) -> Vec<u8> {
    let mut bytes = vec![0; RECORD_BYTES];
    bytes[..4].copy_from_slice(b"NHJ1");
    bytes[4..8].copy_from_slice(&1u32.to_le_bytes());
    bytes[8..12].copy_from_slice(&sequence.to_le_bytes());
    bytes[12..14].copy_from_slice(&(journal.len() as u16).to_le_bytes());
    bytes[14..14 + journal.len()].copy_from_slice(journal);
    reseal(&mut bytes);
    bytes
}

fn reseal(bytes: &mut [u8]) {
    let checksum = newt_core::wire::fnv1a(&bytes[..RECORD_BYTES - 4]);
    bytes[RECORD_BYTES - 4..].copy_from_slice(&checksum.to_le_bytes());
}

/// A card whose journal file holds exactly these slots.
fn card_with(first: Option<Vec<u8>>, second: Option<Vec<u8>>) -> Card {
    let mut file = vec![0; FILE_BYTES];
    for (at, slot) in [(0, first), (hub_journal::SLOT_BYTES, second)] {
        if let Some(slot) = slot {
            file[at..at + slot.len()].copy_from_slice(&slot);
        }
    }
    let mut card = Card::new();
    card.model.dirs.extend(["/sd/Newt".into(), STATE.into()]);
    card.model.files.insert(PATH.into(), model::File { durable: file.clone(), readable: file });
    card
}

/// One NHJ1 outer record with an unknown version and arbitrary body, sealed
/// with the trailing FNV-1a checksum so the outer integrity check proves `version`.
fn newer_record(version: u32, sequence: u32, payload: &[u8]) -> Vec<u8> {
    let mut bytes = vec![0xa5; RECORD_BYTES];
    bytes[..4].copy_from_slice(b"NHJ1");
    bytes[4..8].copy_from_slice(&version.to_le_bytes());
    bytes[8..12].copy_from_slice(&sequence.to_le_bytes());
    bytes[12..14].copy_from_slice(&u16::MAX.to_le_bytes());
    let take = payload.len().min(RECORD_BYTES - 18);
    bytes[14..14 + take].copy_from_slice(&payload[..take]);
    reseal(&mut bytes);
    bytes
}

#[test]
fn the_card_load_picks_the_slot_record_store_picks() {
    let (a, b) = (bytes(1), bytes(2));
    let corrupt = |mut slot: Vec<u8>, at: usize| {
        slot[at] ^= 1;
        slot
    };
    let resealed = |mut slot: Vec<u8>, at: usize| {
        slot[at] ^= 1;
        reseal(&mut slot);
        slot
    };
    let mut long = record(1, &a);
    long[12..14].copy_from_slice(&u16::MAX.to_le_bytes());
    reseal(&mut long);
    let cases: Vec<(&str, Option<Vec<u8>>, Option<Vec<u8>>, Loaded)> = vec![
        ("no slots", None, None, Err(JournalLoad::Empty)),
        ("first only", Some(record(1, &a)), None, Ok(a.clone())),
        ("second only", None, Some(record(1, &b)), Ok(b.clone())),
        ("second newer", Some(record(1, &a)), Some(record(2, &b)), Ok(b.clone())),
        ("first newer", Some(record(2, &a)), Some(record(1, &b)), Ok(a.clone())),
        ("sequence wraps", Some(record(u32::MAX, &a)), Some(record(0, &b)), Ok(b.clone())),
        ("same sequence, same bytes", Some(record(5, &a)), Some(record(5, &a)), Ok(a.clone())),
        ("same sequence, other bytes", Some(record(5, &a)), Some(record(5, &b)), Err(JournalLoad::Failed)),
        ("half the sequence space apart", Some(record(0, &a)), Some(record(0x8000_0000, &b)), Err(JournalLoad::Failed)),
        ("empty journal", Some(record(1, &[])), None, Ok(vec![])),
        ("first checksum bad", Some(corrupt(record(3, &a), 20)), Some(record(1, &b)), Ok(b.clone())),
        ("second checksum bad", Some(record(1, &a)), Some(corrupt(record(3, &b), 20)), Ok(a.clone())),
        ("both checksums bad", Some(corrupt(record(1, &a), 20)), Some(corrupt(record(2, &b), 20)), Err(JournalLoad::Corrupt)),
        ("bad magic", Some(resealed(record(4, &a), 0)), Some(record(1, &b)), Ok(b.clone())),
        ("damaged version byte", Some(corrupt(record(4, &a), 4)), Some(record(1, &b)), Ok(b.clone())),
        ("unknown version 0 with valid checksum", Some(resealed(record(4, &a), 4)), Some(record(1, &b)), Err(JournalLoad::Newer)),
        ("newer version 3 in slot 0", Some(newer_record(3, 1, &a)), Some(record(99, &b)), Err(JournalLoad::Newer)),
        ("newer version 3 in slot 1", Some(record(99, &a)), Some(newer_record(3, 1, &b)), Err(JournalLoad::Newer)),
        ("bytes past the journal", Some(record(1, &a)), Some(resealed(record(4, &b[..8]), 30)), Ok(a.clone())),
        ("length past the record", Some(long), Some(record(1, &b)), Ok(b.clone())),
    ];
    for (name, first, second, expected) in cases {
        let mut card = card_with(first, second);
        assert_eq!(load(&mut card), expected, "{name}");
        let is_newer = expected == Err(JournalLoad::Newer);
        let reference_full = if is_newer {
            Err(JournalLoad::Failed)
        } else {
            expected
        };
        assert_eq!(reference(&mut card, 2048), reference_full, "{name}");
        if name == "same sequence, same bytes" {
            // The streaming load cannot compare a tie if the first payload
            // did not fit in the caller's output.
            assert_eq!(load_into(&mut card, 8), Err(JournalLoad::Failed));
        } else if !is_newer {
            assert_eq!(load_into(&mut card, 8), reference(&mut card, 8), "{name}, small output");
        }
    }
    // The Hub distinguishes a readable file of the wrong size from failed I/O.
    let mut card = Card::new();
    card.model.dirs.extend(["/sd/Newt".into(), STATE.into()]);
    card.model.files.insert(PATH.into(), model::File { durable: vec![7; 100], readable: vec![7; 100] });
    assert_eq!(load(&mut card), Err(JournalLoad::Corrupt));
    assert_eq!(reference(&mut card, 2048), Err(JournalLoad::Failed));
}

/// The load writes slot 0 into the caller's buffer before it has chosen, so
/// room for only one of the two is its own case.
#[test]
fn a_slot_too_large_for_the_room_never_blocks_the_newer_one_that_fits() {
    let (long, short) = (bytes(1), bytes(2)[..8].to_vec());
    let cases = [
        ("a newer slot 1 fits", record(1, &long), record(2, &short), Ok(short.clone())),
        ("a newer slot 0 does not fit", record(2, &long), record(1, &short), Err(JournalLoad::Corrupt)),
        ("a newer slot 0 fits", record(2, &short), record(1, &long), Ok(short.clone())),
        ("a newer slot 1 does not fit", record(1, &short), record(2, &long), Err(JournalLoad::Corrupt)),
        ("a same-sequence slot 0 does not fit", record(1, &long), record(1, &short), Err(JournalLoad::Failed)),
        ("the same record twice does not fit", record(1, &long), record(1, &long), Err(JournalLoad::Failed)),
    ];
    for (name, first, second, expected) in cases {
        assert_eq!(load_into(&mut card_with(Some(first), Some(second)), 8), expected, "{name}");
    }
}

#[test]
fn a_journal_that_is_not_a_regular_file_is_off_and_is_never_zeroed() {
    let mut card = card_with(Some(record(1, &bytes(1))), None);
    let before = card.model.files[PATH].durable.clone();
    card.irregular = true;
    assert_eq!(load(&mut card), Err(JournalLoad::Failed), "read");
    assert_eq!(commit(&mut card, &bytes(2)), Saved::NotSaved, "commit");
    card.model.files.get_mut(PATH).unwrap().readable.truncate(100);
    assert_eq!(commit(&mut card, &bytes(2)), Saved::NotSaved, "commit over a wrong size");
    assert_eq!(card.model.files[PATH].durable, before, "nothing was written");
}

// ---- The sealing key -------------------------------------------------------

/// Scripted NVS: namespaces of blobs. `unsynced` leaves a write readable but
/// not durable until `power`.
#[derive(Default)]
struct Nvs {
    blobs: BTreeMap<(String, String), Vec<u8>>,
    durable: BTreeMap<(String, String), Vec<u8>>,
    opened: Vec<String>,
    session: Option<(String, bool)>,
    changed: bool,
    full: bool,
    unsynced: bool,
    erase_fails: bool,
    /// An erase reads back as gone, but stays in flash until a later commit.
    erase_unsynced: bool,
}

impl Nvs {
    fn power(&mut self) {
        self.blobs.clone_from(&self.durable);
        self.session = None;
    }
    fn key(&self) -> Option<&Vec<u8>> {
        self.blobs.get(&("newt_hub".to_string(), "key".to_string()))
    }
}

struct Port<'a>(&'a mut Nvs);

impl Backend for Port<'_> {
    fn begin(&mut self, namespace: &str, readonly: bool) -> StorageOpen {
        self.0.changed = false;
        self.0.opened.push(namespace.to_string());
        if readonly && !self.0.blobs.keys().any(|(n, _)| n == namespace) {
            return StorageOpen::Missing;
        }
        self.0.session = Some((namespace.to_string(), readonly));
        StorageOpen::Opened
    }
    fn end(&mut self) {
        self.0.session = None;
    }
    fn read_blob(&mut self, key: &str, output: &mut [u8]) -> BlobRead {
        let Some((namespace, _)) = &self.0.session else { return BlobRead::Failed };
        match self.0.blobs.get(&(namespace.clone(), key.to_string())) {
            None => BlobRead::Missing,
            Some(blob) if blob.len() != output.len() => BlobRead::Failed,
            Some(blob) => {
                output.copy_from_slice(blob);
                BlobRead::Present(blob.len())
            }
        }
    }
    fn put_bytes(&mut self, _permit: DurableWrite, key: &str, bytes: &[u8]) -> usize {
        self.0.changed = true;
        let Some((namespace, false)) = self.0.session.clone() else { return 0 };
        if self.0.full {
            return 0;
        }
        let name = (namespace, key.to_string());
        self.0.blobs.insert(name.clone(), bytes.to_vec());
        if self.0.unsynced {
            return 0;
        }
        self.0.durable.insert(name, bytes.to_vec());
        bytes.len()
    }
    fn readback_durable(&self) -> bool {
        self.0.blobs == self.0.durable
    }
}

impl JournalBackend for Port<'_> {
    fn may_have_changed(&self) -> bool { self.0.changed }
}

impl KeyBackend for Port<'_> {
    fn backend(&mut self) -> &mut dyn Backend {
        self
    }
    fn erase_key(&mut self) -> bool {
        let Some((namespace, false)) = self.0.session.clone() else { return false };
        if self.0.erase_fails {
            return false;
        }
        let name = (namespace, "key".to_string());
        self.0.blobs.remove(&name);
        if !self.0.erase_unsynced {
            self.0.durable.remove(&name);
        }
        true
    }
}

fn sealing(nvs: &mut Nvs) -> NvsSealingKey<Port<'_>> {
    NvsSealingKey(Port(nvs))
}

/// The permit shows an empty key. It isn't tied to the key it read.
fn permit() -> KeyChange {
    KeyChange::for_empty_key(&mut sealing(&mut Nvs::default())).unwrap()
}

fn with_wifi_key() -> Nvs {
    let mut nvs = Nvs::default();
    let wifi = (("newt_wifi".to_string(), "key".to_string()), vec![0x77; 32]);
    nvs.blobs.insert(wifi.0.clone(), wifi.1.clone());
    nvs.durable.insert(wifi.0, wifi.1);
    nvs
}

#[test]
fn the_sealing_key_round_trips_and_erases_only_its_own_blob() {
    let mut nvs = with_wifi_key();
    let mut key = [0; 32];
    assert_eq!(sealing(&mut nvs).read(&mut key), KeyRead::Missing);
    assert_eq!(sealing(&mut nvs).create(permit(), &[0x5a; 32]), Saved::Saved);
    nvs.power();
    assert_eq!(sealing(&mut nvs).read(&mut key), KeyRead::Present);
    assert_eq!(key, [0x5a; 32]);
    assert_eq!(sealing(&mut nvs).erase(permit()), Saved::Saved);
    nvs.power();
    assert_eq!(sealing(&mut nvs).read(&mut key), KeyRead::Missing);
    assert_eq!(key, [0; 32], "a missing key leaves no stale bytes");
    assert_eq!(nvs.blobs.get(&("newt_wifi".to_string(), "key".to_string())), Some(&vec![0x77; 32]));
    assert!(nvs.opened.iter().all(|namespace| namespace == "newt_hub"), "{:?}", nvs.opened);
}

/// The file refuses reads while its buffers are dirty; a backend that lets
/// them through must not turn an undurable read-back into Saved.
#[test]
fn a_journal_that_reads_back_but_is_not_durable_is_unconfirmed() {
    let mut nvs = Nvs { unsynced: true, ..Nvs::default() };
    assert_eq!(CardJournal(Port(&mut nvs)).commit(&bytes(1)), Saved::Unconfirmed);
    assert!(nvs.blobs.len() == 1 && nvs.durable.is_empty());
}

#[test]
fn a_key_write_is_unconfirmed_when_nvs_is_full_or_unsynced() {
    let mut nvs = Nvs { full: true, ..Nvs::default() };
    assert_eq!(sealing(&mut nvs).create(permit(), &[1; 32]), Saved::Unconfirmed);
    assert_eq!(nvs.key(), None);

    let mut nvs = Nvs { unsynced: true, ..Nvs::default() };
    assert_eq!(sealing(&mut nvs).create(permit(), &[1; 32]), Saved::Unconfirmed);
    nvs.power();
    assert_eq!(nvs.key(), None);
}

#[test]
fn a_different_durable_key_cannot_confirm_creation() {
    let mut nvs = Nvs::default();
    assert_eq!(sealing(&mut nvs).create(permit(), &[1; 32]), Saved::Saved);
    nvs.full = true;
    assert_eq!(sealing(&mut nvs).create(permit(), &[2; 32]), Saved::Unconfirmed,
        "reconciliation accepted a different durable key");
    assert_eq!(nvs.key(), Some(&vec![1; 32]));
}

#[test]
fn an_erase_that_is_not_durable_is_unconfirmed_however_often_it_is_asked() {
    let mut nvs = Nvs::default();
    assert_eq!(sealing(&mut nvs).create(permit(), &[2; 32]), Saved::Saved);
    nvs.erase_unsynced = true;
    assert_eq!(sealing(&mut nvs).erase(permit()), Saved::Unconfirmed, "erase");
    // The key now reads as missing, and that is still not an erase.
    assert_eq!(sealing(&mut nvs).erase(permit()), Saved::Unconfirmed, "a missing key");
    nvs.power();
    assert_eq!(nvs.key(), Some(&vec![2; 32]));
    nvs.erase_unsynced = false;
    assert_eq!(sealing(&mut nvs).erase(permit()), Saved::Saved);
}

#[test]
fn a_failed_erase_is_unconfirmed_and_the_key_stays() {
    let mut nvs = Nvs::default();
    assert_eq!(sealing(&mut nvs).create(permit(), &[2; 32]), Saved::Saved);
    nvs.erase_fails = true;
    assert_eq!(sealing(&mut nvs).erase(permit()), Saved::Unconfirmed);
    assert_eq!(nvs.key(), Some(&vec![2; 32]));
}

// ---- One activation through both adapters ---------------------------------

struct Counter(u8);
impl TryRng for Counter {
    type Error = core::convert::Infallible;
    fn try_next_u32(&mut self) -> core::result::Result<u32, Self::Error> {
        unreachable!("byte draws only")
    }
    fn try_next_u64(&mut self) -> core::result::Result<u64, Self::Error> {
        unreachable!("byte draws only")
    }
    fn try_fill_bytes(&mut self, dst: &mut [u8]) -> core::result::Result<(), Self::Error> {
        for byte in dst {
            self.0 = self.0.wrapping_add(1);
            *byte = self.0;
        }
        Ok(())
    }
}
impl TryCryptoRng for Counter {}

struct Fenced;
impl Radio for Fenced {
    fn fenced(&mut self) -> bool {
        true
    }
}

const COLLECTION: [u8; 32] = [0xc1; 32];

fn checkpoint(version: u64) -> Checkpoint {
    Checkpoint { collection: COLLECTION, head: [version as u8; 32], version, epoch: 0 }
}

/// Restore an activation over the card and NVS, as a cold boot does.
fn with_device<R>(
    card: &mut Card,
    nvs: &mut Nvs,
    work: impl FnOnce(&mut Activation<CardJournal<HubJournalFile<'_, card::Card>>, NvsSealingKey<Port<'_>>>, Restored) -> R,
) -> R {
    let (mut activation, restored) = Activation::restore(journal(card), sealing(nvs));
    work(&mut activation, restored)
}

#[test]
fn an_activation_restores_from_card_and_nvs_and_forget_turns_it_off() {
    let mut card = Card::new();
    let mut nvs = with_wifi_key();
    let mut entropy = NetworkEntropy::from_ready_source(Counter(0x40));
    let secrets = DeviceSecrets {
        signing: Zeroizing::new([1; 32]),
        service: Zeroizing::new([2; 32]),
        wrap: Zeroizing::new([3; 32]),
    };
    let credentials = DeviceCredentials::new(
        "https://hub.example.com:8443", Trust::Pin([0x5e; 32]), [4; 16], [5; 16], secrets, checkpoint(1),
    )
    .unwrap();
    let (attempt, core) = ([0xa1; 32], [0xc0; 32]);
    with_device(&mut card, &mut nvs, |device, restored| {
        assert_eq!(restored, Restored::Missing);
        assert_eq!(device.begin_pending(&mut Fenced, &mut entropy, &credentials, attempt, ForgetRole::Member), Outcome::Saved);
        let keys = CollectionKeys { id: Zeroizing::new([6; 32]), content: Zeroizing::new([7; 32]) };
        assert_eq!(device.activate(&mut Fenced, &mut entropy, attempt, core, checkpoint(2), keys), Outcome::Saved);
    });
    card.boot();
    nvs.power();
    assert_eq!(boot_status(&mut journal(&mut card)), Status::Active { enabled: true });
    let mut large = [0u8; 4096];
    assert_eq!(
        newt_native_storage::hub_reading::active_collection(&mut card.fat, &mut card.facts, STATE, &mut large),
        Ok(checkpoint(2).collection),
    );
    let mut exact = [0u8; newt_hub_protocol::device::activation::MAX_JOURNAL];
    assert_eq!(
        newt_native_storage::hub_reading::active_collection(&mut card.fat, &mut card.facts, STATE, &mut exact),
        Ok(checkpoint(2).collection),
    );
    let mut tiny = [0u8; 32];
    assert!(newt_native_storage::hub_reading::active_collection(&mut card.fat, &mut card.facts, STATE, &mut tiny).is_err());
    with_device(&mut card, &mut nvs, |device, restored| {
        assert_eq!(restored, Restored::Loaded);
        let opened = device.open().unwrap();
        assert_eq!(opened.checkpoint.version, 2);
        assert_eq!(*opened.keys.unwrap().content, [7; 32]);
        let report = device.forget(&mut Fenced, ForgetRole::Member).unwrap();
        assert!(report.verified());
    });
    card.boot();
    nvs.power();
    assert_eq!(boot_status(&mut journal(&mut card)), Status::Off);
    assert_eq!(nvs.key(), None);
    assert_eq!(nvs.blobs.get(&("newt_wifi".to_string(), "key".to_string())), Some(&vec![0x77; 32]));
}

#[test]
fn a_retry_that_cannot_settle_the_buffered_write_stays_unconfirmed() {
    let mut card = Card::new();
    assert_eq!(commit(&mut card, &bytes(1)), Saved::Saved);
    for op in [Op::Sync, Op::Close] {
        card.model.faults.push(Fault::new(op, 1, u32::MAX, Effect::Errno("EIO"), 0));
    }
    let mut file = journal(&mut card);
    assert_eq!(file.commit(&bytes(2)), Saved::Unconfirmed);
    assert_eq!(
        file.commit(&bytes(2)),
        Saved::Unconfirmed,
        "a failed begin cannot turn an earlier uncertain write into NotSaved",
    );
}

#[test]
fn a_later_owner_neither_reads_nor_settles_unsynced_bytes_into_a_newer_journal() {
    let mut card = card_with(Some(record(1, &bytes(1))), None);
    for op in [Op::Sync, Op::Close] {
        card.model.faults.push(Fault::new(op, 1, u32::MAX, Effect::Errno("EIO"), 0));
    }
    assert_eq!(commit(&mut card, &bytes(2)), Saved::Unconfirmed);
    card.model.faults.clear();
    assert_eq!(load(&mut card), Err(JournalLoad::Failed), "a later owner read unsynced bytes");

    let newer = card_with(Some(newer_record(3, 1, &bytes(7))), None).model.files[PATH].clone();
    card.model.files.insert(PATH.into(), newer.clone());
    let written = card.writes;
    let saved = commit(&mut card, &bytes(3));
    assert_eq!(card.writes, written, "the barrier was written to a newer journal");
    assert_eq!(saved, Saved::Unconfirmed);
    card.model.files.insert(PATH.into(), card_with(Some(record(1, &bytes(1))), None).model.files[PATH].clone());
    assert_eq!(commit(&mut card, &bytes(3)), Saved::Saved);
    assert_eq!(load(&mut card), Ok(bytes(3)), "a successful sync did not end it");
}

#[test]
fn failed_creation_never_settles_an_unopened_journal() {
    let mut card = Card::new();
    card.model.faults.push(Fault::new(Op::Truncate, 1, 1, Effect::Errno("EIO"), 0));
    assert_eq!(commit(&mut card, &bytes(1)), Saved::Unconfirmed);
    assert_eq!(card.writes, 0, "failed open wrote the sector barrier");
    card.boot();
    assert_eq!(load(&mut card), Err(JournalLoad::Corrupt));
}

#[test]
fn creation_is_a_change_even_if_slot_selection_fails() {
    let mut card = Card::new();
    card.model.faults.push(Fault::new(Op::Read, 1, 1, Effect::Errno("EIO"), 0));
    assert_eq!(commit(&mut card, &bytes(1)), Saved::Unconfirmed,
        "NotSaved after a verified file creation");
    card.boot();
    assert_eq!(card.model.files[PATH].durable.len(), FILE_BYTES);
}

#[test]
fn resizing_is_a_change_even_if_slot_selection_fails() {
    let mut card = card_with(None, None);
    let file = card.model.files.get_mut(PATH).unwrap();
    file.durable.truncate(4);
    file.readable.truncate(4);
    card.model.faults.push(Fault::new(Op::Read, 1, 1, Effect::Errno("EIO"), 0));
    assert_eq!(commit(&mut card, &bytes(1)), Saved::Unconfirmed, "NotSaved after resizing");
    assert_eq!(card.model.files[PATH].durable.len(), FILE_BYTES);
}

#[test]
fn settling_is_a_change_even_if_slot_selection_fails() {
    let mut card = card_with(Some(record(1, &bytes(1))), None);
    card.model.faults.push(Fault::new(Op::Sync, 1, 2, Effect::Errno("EIO"), 0));
    card.model.faults.push(Fault::new(Op::Read, 3, 1, Effect::Errno("EIO"), RECORD_BYTES));
    let mut owner = journal(&mut card);
    assert_eq!(owner.commit(&bytes(2)), Saved::Unconfirmed);
    assert_eq!(owner.commit(&bytes(3)), Saved::Unconfirmed, "NotSaved after settling");
}

#[test]
fn a_cached_file_shape_cannot_authorize_setup() {
    for missing in [false, true] {
        let mut card = Card::new();
        card.model.faults.push(Fault::new(Op::Truncate, 1, 1, Effect::Errno("EIO"), 0));
        if missing {
            card.model.faults.push(Fault::new(Op::Open, 3, 1, Effect::Errno("ENOENT"), 0));
        }
        let mut file = journal(&mut card);
        assert_eq!(file.commit(&bytes(3)), Saved::Unconfirmed);
        let mut out = [0; 2048];
        assert_eq!(file.load(&mut out), JournalLoad::Failed, "cached shape was trusted: missing={missing}");
    }
}

#[test]
fn an_attempted_write_with_only_the_old_durable_record_is_unconfirmed() {
    let mut nvs = Nvs::default();
    assert_eq!(CardJournal(Port(&mut nvs)).commit(&bytes(1)), Saved::Saved);
    nvs.full = true;
    assert_eq!(CardJournal(Port(&mut nvs)).commit(&bytes(2)), Saved::Unconfirmed);
}

#[test]
fn restoring_the_same_buffered_port_does_not_open_setup() {
    let mut card = Card::new();
    let mut nvs = Nvs::default();
    for op in [Op::Sync, Op::Close] {
        // The failed commit leaves reads fenced on the same file instance.
        card.model.faults.push(Fault::new(op, 2, u32::MAX, Effect::Errno("EIO"), 0));
    }
    let mut journal = journal(&mut card);
    assert_eq!(journal.commit(&bytes(1)), Saved::Unconfirmed);
    let (device, restored) = Activation::restore(journal, sealing(&mut nvs));
    assert_eq!(restored, Restored::Unreadable);
    let (journal, key) = device.into_parts();
    let (mut device, restored) = Activation::restore(journal, key);
    assert_eq!(restored, Restored::Unreadable);
    assert_eq!(device.activate(&mut Fenced, &mut NetworkEntropy::from_ready_source(Counter(0x40)),
        [1; 32], [2; 32], checkpoint(2), CollectionKeys {
            id: Zeroizing::new([6; 32]), content: Zeroizing::new([7; 32]),
        }), Outcome::Refused(Refusal::Uncertain));
}


#[derive(Clone, Copy, Debug)]
enum Change {
    Setup,
    Activate,
    Off,
    Forget,
}

impl Change {
    fn outcome(
        self, card: &mut Card, nvs: &mut Nvs, credentials: &DeviceCredentials,
    ) -> (Saved, Status) {
        let mut entropy = NetworkEntropy::from_ready_source(Counter(0x40));
        with_device(card, nvs, |device, restored| {
            let result = match self {
                Self::Setup => device.begin_pending(&mut Fenced, &mut entropy, credentials, [1; 32], ForgetRole::Member),
                Self::Activate => device.activate(&mut Fenced, &mut entropy, [1; 32], [2; 32],
                    checkpoint(2), CollectionKeys {
                        id: Zeroizing::new([6; 32]), content: Zeroizing::new([7; 32]),
                    }),
                Self::Off => device.set_enabled(&mut Fenced, false),
                Self::Forget => {
                    let report = device.forget(&mut Fenced, ForgetRole::Member);
                    if restored == Restored::Unreadable {
                        assert_eq!(report, Err(Refusal::WarnSoleAuthority));
                    }
                    let report = match report {
                        Err(Refusal::WarnSoleAuthority) => device.forget(&mut Fenced, WARNED),
                        _ => report,
                    }.unwrap();
                    let saved = match report {
                        report if report.verified() => Saved::Saved,
                        report if report.journal == Saved::NotSaved && report.key == Saved::NotSaved => Saved::NotSaved,
                        _ => Saved::Unconfirmed,
                    };
                    return (saved, device.status());
                }
            };
            if restored == Restored::Unreadable {
                assert_eq!(result, Outcome::Refused(Refusal::Uncertain), "unreadable restore gave write authority");
            }
            let saved = match result {
                Outcome::Saved => Saved::Saved,
                Outcome::NotSaved => Saved::NotSaved,
                Outcome::Unconfirmed => Saved::Unconfirmed,
                Outcome::Refused(_) => return (Saved::Unconfirmed, Status::Off),
            };
            (saved, device.status())
        })
    }
}

fn test_credentials() -> DeviceCredentials {
    DeviceCredentials::new(
        "https://hub.example.com:8443", Trust::Ca, [4; 16], [5; 16],
        DeviceSecrets {
            signing: Zeroizing::new([1; 32]), service: Zeroizing::new([2; 32]),
            wrap: Zeroizing::new([3; 32]),
        }, checkpoint(1),
    ).unwrap()
}

#[test]
fn activation_claims_only_what_a_cold_read_can_establish() {
    let enabled = Status::Active { enabled: true };
    let disabled = Status::Active { enabled: false };
    let credentials = test_credentials();
    let mut seed = Card::new();
    let mut key = Nvs::default();
    assert_eq!(Change::Setup.outcome(&mut seed, &mut key, &credentials).0, Saved::Saved);
    let pending = load(&mut seed).unwrap();
    assert_eq!(Change::Activate.outcome(&mut seed, &mut key, &credentials).0, Saved::Saved);
    let active = load(&mut seed).unwrap();
    let setup = Status::Pending { attempt: [1; 32], candidate: None };
    let cases = [
        (Change::Setup, None, Status::Off, setup),
        (Change::Setup, Some(&[1, 0][..]), Status::Off, setup),
        (Change::Activate, Some(&pending[..]), decode_status(&pending).unwrap().0, enabled),
        (Change::Off, Some(&active[..]), enabled, disabled),
        (Change::Forget, Some(&active[..]), enabled, Status::Off),
    ];

    for (change, bytes, before, intended) in cases {
        for selected in 0..if bytes.is_some() { 2 } else { 1 } {
            let make_card = || bytes.map_or_else(Card::new, |bytes| {
                card_with(Some(record(5 + u32::from(selected == 0), bytes)),
                          Some(record(5 + u32::from(selected == 1), bytes)))
            });
            let make_nvs = || if matches!(change, Change::Setup) {
                Nvs::default()
            } else {
                Nvs { blobs: key.durable.clone(), durable: key.durable.clone(), ..Nvs::default() }
            };
            let mut clean = make_card();
            assert_eq!(change.outcome(&mut clean, &mut make_nvs(), &credentials).0, Saved::Saved);
            let calls = clean.model.steps;
            let io_faults = [Op::Open, Op::Read, Op::Write, Op::Sync, Op::Close, Op::Seek,
                             Op::Fstat, Op::Mkdir, Op::Stat, Op::Truncate]
                .map(|op| Some((op, Effect::Errno("EIO"))));
            for fault in [None, Some((Op::Write, Effect::Tear(300)))].into_iter().chain(io_faults) {
                for at in 1..=calls + 1 {
                    let mut card = make_card();
                    let mut nvs = make_nvs();
                    let before_disk = card.model.files.get(PATH).map(|file| file.durable.clone());
                    let before_dirs = card.model.dirs.clone();
                    let before_key = nvs.key().cloned();
                    match fault {
                        None => card.cut_in(at),
                        Some((op, effect)) => card.model.faults.push(Fault::new(op, at, 1, effect, 0)),
                    }
                    let (outcome, volatile) = change.outcome(&mut card, &mut nvs, &credentials);
                    if outcome == Saved::NotSaved {
                        assert_eq!(card.writes, 0, "NotSaved after a write attempt");
                    }
                    if outcome == Saved::Unconfirmed {
                        assert!(!volatile.may_connect(), "{change:?}: unconfirmed can connect");
                    }
                    card.model.faults.clear();
                    // A cut beyond the operation must not fire in the cold-reader probe.
                    card.model.cut_after = None;
                    card.boot();
                    nvs.power();
                    if outcome == Saved::NotSaved {
                        assert_eq!(card.model.files.get(PATH).map(|file| file.durable.clone()), before_disk,
                            "NotSaved changed the journal file");
                        assert_eq!(card.model.dirs, before_dirs, "NotSaved changed the journal directory");
                        assert_eq!(nvs.key().cloned(), before_key, "NotSaved changed the key");
                    }
                    let durable = boot_status(&mut journal(&mut card));
                    assert!(durable == before || durable == intended, "{change:?} {selected} {fault:?} {at}: {durable:?}");
                    if outcome == Saved::Saved {
                        assert_eq!(durable, intended, "{change:?} {selected} {fault:?} {at}");
                        if matches!(change, Change::Off | Change::Forget) {
                            let disk = &card.model.files[PATH].durable;
                            for offset in [0, hub_journal::SLOT_BYTES] {
                                let record = JournalCodec::decode(&disk[offset..offset + RECORD_BYTES]).unwrap();
                                assert_eq!(decode_status(record.journal()).unwrap().0, intended,
                                    "revocation left an enabled fallback slot");
                            }
                        }
                        if matches!(change, Change::Forget) {
                            assert!(nvs.key().is_none());
                        } else {
                            assert!(nvs.key().is_some());
                        }
                    }
                }
            }
        }
    }
}

fn active_journal() -> (Card, Nvs, Vec<u8>) {
    let mut card = Card::new();
    let mut nvs = Nvs::default();
    let credentials = test_credentials();
    for change in [Change::Setup, Change::Activate] {
        assert_eq!(change.outcome(&mut card, &mut nvs, &credentials).0, Saved::Saved);
    }
    let active = load(&mut card).unwrap();
    (card, nvs, active)
}

#[test]
fn setup_cuts_leave_off_or_new_pending_and_the_old_copy_cannot_reopen() {
    let (mut seed, mut initial, _) = active_journal();
    let old_card = seed.model.files[PATH].durable.clone();
    let old_key = initial.key().cloned().unwrap();
    initial.erase_fails = true;
    let forget = with_device(&mut seed, &mut initial, |device, _| {
        device.forget(&mut Fenced, ForgetRole::Member).unwrap()
    });
    assert_eq!(forget.journal, Saved::Saved);
    assert_ne!(forget.key, Saved::Saved);
    let off = load(&mut seed).unwrap();
    let credentials = test_credentials();

    for start in [Restored::Loaded, Restored::Missing, Restored::Corrupt] {
        for cut in 1.. {
            let mut card = match start {
                Restored::Loaded => card_with(Some(record(5, &off)), Some(record(6, &off))),
                Restored::Missing => Card::new(),
                Restored::Corrupt => card_with(Some(vec![0xa5; RECORD_BYTES]), None),
                _ => unreachable!(),
            };
            let mut nvs = Nvs { blobs: initial.durable.clone(), durable: initial.durable.clone(), ..Nvs::default() };
            card.cut_in(cut);
            let saved = with_device(&mut card, &mut nvs, |device, restored| {
                let mut fresh = NetworkEntropy::from_ready_source(Counter(0xe0));
                assert!(restored == start || restored == Restored::Unreadable);
                device.begin_pending(&mut Fenced, &mut fresh, &credentials, [3; 32], WARNED)
            });
            let cut_landed = card.off;
            card.model.cut_after = None;
            card.boot();
            nvs.power();
            let rotated = nvs.key() != Some(&old_key);
            with_device(&mut card, &mut nvs, |device, restored| {
                assert_ne!(restored, Restored::Unreadable, "{start:?} cut {cut}");
                match device.status() {
                    Status::Off => assert_ne!(saved, Outcome::Saved),
                    Status::Pending { attempt, .. } => {
                        assert_eq!(attempt, [3; 32]);
                        assert!(rotated && device.open().is_ok());
                    }
                    status => panic!("{start:?} cut {cut} loaded {status:?}"),
                }
            });
            if rotated {
                card.model.files.insert(PATH.into(), model::File { durable: old_card.clone(), readable: old_card.clone() });
                card.model.dirs.extend(["/sd/Newt".into(), STATE.into()]);
                assert_eq!(with_device(&mut card, &mut nvs, |device, _| device.open().err()),
                    Some(Refusal::Sealed), "{start:?} cut {cut} opened the old copy with a new key");
            }
            if !cut_landed {
                assert_eq!(saved, Outcome::Saved);
                assert!(rotated, "Setup reused the old key");
                break;
            }
        }
    }
}

#[test]
fn an_ambiguous_journal_never_authorizes_setup() {
    let mut card = card_with(Some(record(5, &[1, 0])), Some(record(5, &[1, 9])));
    let mut nvs = Nvs::default();
    with_device(&mut card, &mut nvs, |device, restored| {
        assert_eq!(restored, Restored::Unreadable, "ambiguous journal looked writable");
        let mut entropy = NetworkEntropy::from_ready_source(Counter(1));
        assert_eq!(device.begin_pending(&mut Fenced, &mut entropy, &test_credentials(), [1; 32], WARNED),
            Outcome::Refused(Refusal::Uncertain));
    });
    assert!(nvs.opened.is_empty());
    assert_eq!(card.writes, 0);
}

#[test]
fn mirror_requires_verification_of_the_second_copy() {
    let (mut card, mut nvs, _) = active_journal();
    // Two restore reads, two selection reads and the first slot verify pass.
    // The second copy lands but its record read-back fails.
    card.model.faults.push(Fault::new(Op::Read, 6, 1, Effect::Errno("EIO"), RECORD_BYTES));
    assert_eq!(with_device(&mut card, &mut nvs, |device, _| device.set_enabled(&mut Fenced, false)),
        Outcome::Unconfirmed, "the newest disabled record alone was accepted as verified revocation");
}

#[test]
fn an_unconfirmed_first_copy_never_writes_the_selected_slot() {
    let (_, mut nvs, active) = active_journal();
    let selected = record(6, &active);
    let mut card = card_with(None, Some(selected.clone()));
    card.model.faults.push(Fault::new(Op::Write, 1, 2, Effect::Tear(300), RECORD_BYTES));
    let outcome = with_device(&mut card, &mut nvs, |device, _| device.set_enabled(&mut Fenced, false));
    let file = &card.model.files[PATH].durable;
    assert_eq!(&file[hub_journal::SLOT_BYTES..][..RECORD_BYTES], selected,
        "mirror touched the selected slot after failing the first write");
    assert_eq!(outcome, Outcome::Unconfirmed);
}

#[test]
fn off_retry_and_trust_replacement_revoke_an_enabled_fallback() {
    let (mut seed, mut nvs, active) = active_journal();
    assert_eq!(with_device(&mut seed, &mut nvs, |device, _| device.set_enabled(&mut Fenced, false)), Outcome::Saved);
    let disabled = load(&mut seed).unwrap();
    let pin = Trust::Pin([0x51; 32]);
    for replace in [false, true] {
        let mut card = card_with(Some(record(5, &active)), Some(record(6, &disabled)));
        with_device(&mut card, &mut nvs, |device, _| {
            let outcome = if replace {
                let mut fresh = NetworkEntropy::from_ready_source(Counter(0xe0));
                device.replace_trust(&mut Fenced, &mut fresh, ApprovedTrust(pin))
            } else {
                device.set_enabled(&mut Fenced, false)
            };
            assert_eq!(outcome, Outcome::Saved);
        });
        card.boot();
        let latest = load(&mut card).unwrap();
        let disk = &card.model.files[PATH].durable;
        for offset in [0, hub_journal::SLOT_BYTES] {
            let copy = JournalCodec::decode(&disk[offset..][..RECORD_BYTES]).unwrap();
            assert_eq!(copy.journal(), latest, "replace={replace}: revocation left an older fallback");
        }
        if replace {
            with_device(&mut card, &mut nvs, |device, _| assert_eq!(device.open().unwrap().trust, pin));
        }
    }
}

// ---- Newer format records (outer, inner, mixed slots, damaged vs newer) ---

#[test]
fn outer_newer_slot_wins_over_valid_v1_and_keeps_disk_and_key_byte_identical() {
    let (_, seed_nvs, active) = active_journal();
    let v3 = newer_record(3, 1, b"future-v3-layout");
    let v0 = newer_record(0, 1, b"unknown-v0-layout");
    let layouts: Vec<(&str, Option<Vec<u8>>, Option<Vec<u8>>)> = vec![
        ("v3 slot 0 alone", Some(v3.clone()), None),
        ("v3 slot 1 alone", None, Some(v3.clone())),
        ("v3 both slots", Some(v3.clone()), Some(newer_record(4, 2, b"v4"))),
        ("v0 slot 0 alone", Some(v0.clone()), None),
        ("v3 slot 0 + valid v1 higher seq slot 1", Some(v3.clone()), Some(record(99, &active))),
        ("valid v1 higher seq slot 0 + v3 slot 1", Some(record(99, &active)), Some(v3.clone())),
        ("v3 slot 0 + valid v1 lower seq slot 1", Some(v3.clone()), Some(record(0, &active))),
        ("valid v1 lower seq slot 0 + v3 slot 1", Some(record(0, &active)), Some(v3.clone())),
    ];

    for (name, first, second) in layouts {
        let mut card = card_with(first, second);
        let mut nvs = Nvs { blobs: seed_nvs.durable.clone(), durable: seed_nvs.durable.clone(), ..Nvs::default() };
        let before_disk = card.model.files[PATH].durable.clone();
        let before_key = nvs.key().cloned();

        assert_eq!(load(&mut card), Err(JournalLoad::Newer), "{name}: load");
        assert_eq!(boot_status(&mut journal(&mut card)), Status::Newer, "{name}: boot_status");
        assert!(!boot_status(&mut journal(&mut card)).may_connect(), "{name}: may_connect");
        assert_eq!(
            open_journal(&mut journal(&mut card), &mut sealing(&mut nvs)).err(),
            Some(Unopened::Restored(Restored::Newer)),
            "{name}: open_journal",
        );

        // Even direct CardJournal::commit and commit_off refuse to overwrite a Newer slot.
        assert_eq!(journal(&mut card).commit(&[1, 0]), Saved::NotSaved, "{name}: direct commit");
        assert_eq!(journal(&mut card).commit_off(&active), Saved::NotSaved, "{name}: direct commit_off");

        let creds = test_credentials();
        let mut entropy = NetworkEntropy::from_ready_source(Counter(0x55));
        with_device(&mut card, &mut nvs, |device, restored| {
            assert_eq!(restored, Restored::Newer, "{name}: restore");
            assert_eq!(device.status(), Status::Newer, "{name}: status");
            assert_eq!(device.open().err(), Some(Refusal::Newer), "{name}: open");
            assert_eq!(
                device.begin_pending(&mut Fenced, &mut entropy, &creds, [1; 32], ForgetRole::Member),
                Outcome::Refused(Refusal::Newer), "{name}: setup member",
            );
            assert_eq!(
                device.begin_pending(&mut Fenced, &mut entropy, &creds, [1; 32], WARNED),
                Outcome::Refused(Refusal::Newer), "{name}: setup warned",
            );
            assert_eq!(device.set_enabled(&mut Fenced, false), Outcome::Refused(Refusal::Newer), "{name}: off");
            assert_eq!(device.set_enabled(&mut Fenced, true), Outcome::Refused(Refusal::Newer), "{name}: on");
            assert_eq!(
                device.replace_trust(&mut Fenced, &mut entropy, ApprovedTrust(Trust::Pin([7; 32]))),
                Outcome::Refused(Refusal::Newer), "{name}: replace_trust",
            );
            assert_eq!(
                device.forget(&mut Fenced, ForgetRole::Member),
                Err(Refusal::WarnSoleAuthority), "{name}: unwarned forget",
            );
        });

        assert_eq!(card.writes, 0, "{name}: card writes must be zero");
        assert_eq!(card.model.files[PATH].durable, before_disk, "{name}: journal file must be byte-identical");
        assert_eq!(nvs.key().cloned(), before_key, "{name}: NVS key must be byte-identical");
        assert!(nvs.opened.is_empty(), "{name}: outer Newer must not read NVS");

        // Warned Forget succeeds, clears both slots to Off, and erases the key.
        with_device(&mut card, &mut nvs, |device, _| {
            assert!(device.forget(&mut Fenced, WARNED).unwrap().verified(), "{name}: warned forget");
        });
        card.boot();
        nvs.power();
        assert_eq!(boot_status(&mut journal(&mut card)), Status::Off, "{name}: off after forget");
        assert_eq!(nvs.key(), None, "{name}: key erased after forget");
        let disk = &card.model.files[PATH].durable;
        for offset in [0, hub_journal::SLOT_BYTES] {
            let copy = JournalCodec::decode(&disk[offset..][..RECORD_BYTES]).unwrap();
            assert_eq!(copy.journal(), &[1, 0], "{name}: both slots must be Off");
        }
    }
}

#[test]
fn damaged_header_with_intact_magic_stays_corrupt_not_newer() {
    let (_, _, active) = active_journal();
    // Flip a bit in the version field of a valid v1 record without updating FNV-1a:
    // magic "NHJ1" is still intact, version is 0 or 3, checksum fails -> Corrupt, never Newer.
    for mask in [0x01u8, 0x02u8, 0x03u8] {
        let mut damaged = record(5, &active);
        damaged[4] ^= mask;
        assert_eq!(&damaged[..4], b"NHJ1");
        assert_ne!(u32::from_le_bytes(damaged[4..8].try_into().unwrap()), 1);

        let mut card = card_with(Some(damaged.clone()), None);
        assert_eq!(load(&mut card), Err(JournalLoad::Corrupt), "damaged version (mask {mask}) looked Newer");
        let mut nvs = Nvs::default();
        with_device(&mut card, &mut nvs, |device, restored| {
            assert_eq!((device.status(), restored), (Status::Off, Restored::Corrupt));
        });

        // Alongside a valid v1 slot, the damaged slot must fall back to the valid v1 slot.
        let mut mixed = card_with(Some(damaged), Some(record(4, &active)));
        assert_eq!(load(&mut mixed), Ok(active.clone()), "damaged version blocked valid companion slot");
    }

    // Unknown magic ("NHJ2") with version 3 and valid FNV-1a is Corrupt, not Newer.
    let mut wrong_magic = newer_record(3, 1, b"future");
    wrong_magic[..4].copy_from_slice(b"NHJ2");
    reseal(&mut wrong_magic);
    let mut card = card_with(Some(wrong_magic), None);
    assert_eq!(load(&mut card), Err(JournalLoad::Corrupt), "unknown magic looked Newer");

    // Known version 1 with non-zero padding and valid FNV-1a is Corrupt, not Newer.
    let mut bad_pad = record(1, &[1, 0]);
    bad_pad[40] = 1;
    reseal(&mut bad_pad);
    let mut card = card_with(Some(bad_pad), None);
    assert_eq!(load(&mut card), Err(JournalLoad::Corrupt), "bad v1 padding looked Newer");
}

#[test]
fn inner_newer_records_on_card_stay_byte_identical_until_warned_forget() {
    let (_, seed_nvs, active) = active_journal();
    let key: [u8; 32] = seed_nvs.key().unwrap().as_slice().try_into().unwrap();
    let mut entropy = NetworkEntropy::from_ready_source(Counter(0x90));

    // 1. Inner activation journal v2.
    let inner_v2 = vec![2, 0];

    // 2. Inner LocalSealingHeader v2.
    let mut sealed_hdr_v2 = decode_status(&active).unwrap().1.to_vec();
    sealed_hdr_v2[6] = 2;
    let mut inner_hdr_v2 = vec![1, 2, 1];
    inner_hdr_v2.extend_from_slice(&(sealed_hdr_v2.len() as u16).to_be_bytes());
    inner_hdr_v2.extend_from_slice(&sealed_hdr_v2);

    // 3. Inner DeviceCredentials v2 sealed under the real NVS key (AEAD-authenticated).
    let mut cbor = [0; MAX_PAYLOAD];
    let mut enc = newt_hub_protocol::Encoder::new(&mut cbor);
    enc.array(3).unwrap();
    enc.uint(36).unwrap();
    enc.uint(2).unwrap();
    enc.text("https://hub.example.com:8443").unwrap();
    let mut plain = enc.finish().to_vec();
    let mut sealed_buf = [0; MAX_RECORD];
    let sealed_creds_v2 = seal::seal(&mut entropy, &key, &COLLECTION, Purpose::Credentials, &mut plain, &mut sealed_buf)
        .unwrap()
        .to_vec();
    let mut inner_creds_v2 = vec![1, 2, 1];
    inner_creds_v2.extend_from_slice(&(sealed_creds_v2.len() as u16).to_be_bytes());
    inner_creds_v2.extend_from_slice(&sealed_creds_v2);

    let cases: [(&str, Vec<u8>, bool); 3] = [
        ("activation v2", inner_v2, true),
        ("sealing header v2", inner_hdr_v2, true),
        ("credentials v2 inside AEAD", inner_creds_v2, false),
    ];

    for (name, payload, readable_before_key) in cases {
        // Mixed slots: old valid v1 at seq 5, newer inner record at seq 6.
        let mut card = card_with(Some(record(5, &active)), Some(record(6, &payload)));
        let mut nvs = Nvs { blobs: seed_nvs.durable.clone(), durable: seed_nvs.durable.clone(), ..Nvs::default() };
        let before_disk = card.model.files[PATH].durable.clone();
        let before_key = nvs.key().cloned();

        let expected_unopened = if readable_before_key {
            Unopened::Restored(Restored::Newer)
        } else {
            Unopened::Refused(Refusal::Newer)
        };
        assert_eq!(
            open_journal(&mut journal(&mut card), &mut sealing(&mut nvs)).err(),
            Some(expected_unopened), "{name}: open_journal",
        );

        let creds = test_credentials();
        with_device(&mut card, &mut nvs, |device, restored| {
            if readable_before_key {
                assert_eq!((device.status(), restored), (Status::Newer, Restored::Newer), "{name}");
            } else {
                assert_eq!(restored, Restored::Loaded, "{name}");
            }
            // Off WITHOUT calling open() first must still refuse Newer and leave disk untouched.
            assert_eq!(device.set_enabled(&mut Fenced, false), Outcome::Refused(Refusal::Newer), "{name}: off");
            assert_eq!(device.status(), Status::Newer, "{name}: status after refusal");
            assert_eq!(device.open().err(), Some(Refusal::Newer), "{name}: open");
            assert_eq!(
                device.begin_pending(&mut Fenced, &mut entropy, &creds, [1; 32], WARNED),
                Outcome::Refused(Refusal::Newer), "{name}: setup",
            );
            assert_eq!(
                device.forget(&mut Fenced, ForgetRole::Member),
                Err(Refusal::WarnSoleAuthority), "{name}: unwarned forget",
            );
        });

        assert_eq!(card.writes, 0, "{name}: card writes must be zero");
        assert_eq!(card.model.files[PATH].durable, before_disk, "{name}: disk must be byte-identical");
        assert_eq!(nvs.key().cloned(), before_key, "{name}: key must be byte-identical");

        with_device(&mut card, &mut nvs, |device, _| {
            assert!(device.forget(&mut Fenced, WARNED).unwrap().verified(), "{name}: warned forget");
        });
        card.boot();
        nvs.power();
        assert_eq!(boot_status(&mut journal(&mut card)), Status::Off, "{name}: off after forget");
        assert_eq!(nvs.key(), None, "{name}: key erased");
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum V2View {
    Newer,
    Off,
    OtherV1,
    Ambiguous,
    Empty,
}

/// Model an image that understands v1, v2, and future v3 NHJ1 envelopes, using
/// the frozen offset-8 sequence and trailing FNV-1a checksum.
fn load_v3_aware(card: &Card) -> V2View {
    let Some(file) = card.model.files.get(PATH) else { return V2View::Empty };
    let disk = &file.durable;
    if disk.len() != FILE_BYTES {
        return V2View::Empty;
    }
    let slots = [0, hub_journal::SLOT_BYTES].map(|off| &disk[off..off + RECORD_BYTES]);
    let mut seq = [None; 2];
    let mut kind = [V2View::Empty; 2];
    for (i, slot) in slots.iter().enumerate() {
        let body = &slot[..RECORD_BYTES - 4];
        let crc = u32::from_le_bytes(slot[RECORD_BYTES - 4..].try_into().unwrap());
        if &slot[..4] != b"NHJ1" || crc != newt_core::wire::fnv1a(body) {
            continue;
        }
        let version = u32::from_le_bytes(slot[4..8].try_into().unwrap());
        let sequence = u32::from_le_bytes(slot[8..12].try_into().unwrap());
        if version == 1 || version == 2 {
            if let Some(rec) = JournalCodec::decode(slot) {
                seq[i] = Some(sequence);
                kind[i] = if rec.journal() == &[1, 0] { V2View::Off } else { V2View::OtherV1 };
            }
        } else {
            seq[i] = Some(sequence);
            kind[i] = V2View::Newer;
        }
    }
    match choose_slot(seq, || slots[0] == slots[1]) {
        Choice::Empty => V2View::Empty,
        Choice::Ambiguous => V2View::Ambiguous,
        Choice::Slot(i) => kind[i],
    }
}

#[test]
fn member_forget_on_swapped_in_newer_card_writes_nothing() {
    let (mut card, mut nvs, _) = active_journal();
    let v3 = newer_record(3, 6, b"swapped-in-newer");
    let swapped = card_with(Some(v3), None).model.files[PATH].durable.clone();

    // Hold a restored Active activation over the original card, then swap in a
    // Newer card right before member Forget writes.
    struct SwapJournal<'a> {
        card: &'a mut Card,
        swap_on_write: Option<Vec<u8>>,
    }
    impl Journal for SwapJournal<'_> {
        fn load(&mut self, output: &mut [u8]) -> JournalLoad {
            journal(self.card).load(output)
        }
        fn commit(&mut self, bytes: &[u8]) -> Saved {
            self.swap();
            journal(self.card).commit(bytes)
        }
        fn commit_off(&mut self, bytes: &[u8]) -> Saved {
            self.swap();
            journal(self.card).commit_off(bytes)
        }
        fn commit_forget(&mut self, bytes: &[u8]) -> Saved {
            self.swap();
            journal(self.card).commit_forget(bytes)
        }
    }
    impl SwapJournal<'_> {
        fn swap(&mut self) {
            if let Some(bytes) = self.swap_on_write.take() {
                self.card.model.files.insert(
                    PATH.into(),
                    model::File { durable: bytes.clone(), readable: bytes },
                );
                self.card.writes = 0;
            }
        }
    }

    let (mut device, restored) = Activation::restore(
        SwapJournal { card: &mut card, swap_on_write: Some(swapped.clone()) },
        sealing(&mut nvs),
    );
    assert_eq!(restored, Restored::Loaded);
    let report = device.forget(&mut Fenced, ForgetRole::Member).unwrap();
    drop(device);
    assert_eq!(report.journal, Saved::NotSaved, "member Forget overwrote a swapped-in Newer card");
    assert_eq!(card.writes, 0, "member Forget wrote to a swapped-in Newer card");
    assert_eq!(card.model.files[PATH].durable, swapped, "swapped-in Newer card changed");
}

#[test]
fn warned_forget_stamps_past_newer_slot_sequence() {
    let (_, seed_nvs, active) = active_journal();
    let cases: [(&str, Option<Vec<u8>>, Option<Vec<u8>>, u32); 7] = [
        ("fresh v3 at seq 1 alone", Some(newer_record(3, 1, b"v3")), None, 2),
        ("v1 seq 5 + v3 seq 6", Some(record(5, &active)), Some(newer_record(3, 6, b"v3")), 7),
        ("v3 seq 6 + v1 seq 5", Some(newer_record(3, 6, b"v3")), Some(record(5, &active)), 7),
        ("v3 seq 6 + v3 seq 7", Some(newer_record(3, 6, b"v3a")), Some(newer_record(3, 7, b"v3b")), 8),
        ("v3 seq 7 + v3 seq 6", Some(newer_record(3, 7, b"v3a")), Some(newer_record(3, 6, b"v3b")), 8),
        ("v3 at u32::MAX alone", Some(newer_record(3, u32::MAX, b"v3")), None, 0),
        ("v1 at u32::MAX + v3 at 0", Some(record(u32::MAX, &active)), Some(newer_record(3, 0, b"v3")), 1),
    ];
    for (name, first, second, expected_first_off_seq) in cases {
        let mut card = card_with(first, second);
        let mut nvs = Nvs {
            blobs: seed_nvs.durable.clone(),
            durable: seed_nvs.durable.clone(),
            ..Nvs::default()
        };
        // Fail the second slot's write so only the first Off copy lands,
        // letting us inspect its exact sequence and check for ties against v3.
        card.model.faults.push(Fault::new(Op::Write, 2, u32::MAX, Effect::Errno("EIO"), 0));
        let report = with_device(&mut card, &mut nvs, |device, restored| {
            assert_eq!(restored, Restored::Newer, "{name}");
            device.forget(&mut Fenced, WARNED).unwrap()
        });
        assert_eq!(report.journal, Saved::Unconfirmed, "{name}");
        card.model.faults.clear();
        card.boot();
        assert_eq!(load_v3_aware(&card), V2View::Off, "{name}: first Off copy tied or lost to v3");
        let disk = &card.model.files[PATH].durable;
        let off_seq = [0, hub_journal::SLOT_BYTES]
            .into_iter()
            .filter_map(|off| {
                let s = &disk[off..off + RECORD_BYTES];
                JournalCodec::decode(s)
                    .filter(|r| r.journal() == &[1, 0])
                    .map(|_| u32::from_le_bytes(s[8..12].try_into().unwrap()))
            })
            .next()
            .expect("first Off copy must be durable");
        assert_eq!(off_seq, expected_first_off_seq, "{name}: wrong Off sequence");
    }
}

#[test]
fn warned_forget_cut_sweep_over_mixed_newer_and_valid_v1_never_revives_v1() {
    let (_, seed_nvs, active) = active_journal();
    let mut torn = record(4, &active);
    torn[20] ^= 1;
    let layouts: Vec<(&str, Option<Vec<u8>>, Option<Vec<u8>>)> = vec![
        ("newer (seq 6) + Active (seq 5)", Some(newer_record(3, 6, b"v3")), Some(record(5, &active))),
        ("Active (seq 5) + newer (seq 6)", Some(record(5, &active)), Some(newer_record(3, 6, b"v3"))),
        ("newer alone slot 0 (seq 1)", Some(newer_record(3, 1, b"v3")), None),
        ("newer alone slot 1 (seq 1)", None, Some(newer_record(3, 1, b"v3"))),
        ("newer + newer (seq 6, 7)", Some(newer_record(3, 6, b"v3a")), Some(newer_record(3, 7, b"v3b"))),
        ("newer + torn", Some(newer_record(3, 4, b"v3")), Some(torn)),
        ("wrap: Active (u32::MAX) + newer (0)", Some(record(u32::MAX, &active)), Some(newer_record(3, 0, b"v3"))),
        ("wrap: newer (0) + Active (u32::MAX)", Some(newer_record(3, 0, b"v3")), Some(record(u32::MAX, &active))),
        ("wrap: newer (u32::MAX) alone", Some(newer_record(3, u32::MAX, b"v3")), None),
        ("wrap: newer (u32::MAX) + newer (0)", Some(newer_record(3, u32::MAX, b"v3a")), Some(newer_record(3, 0, b"v3b"))),
    ];
    for (name, first, second) in layouts {
        let make_card = || card_with(first.clone(), second.clone());
        let make_nvs = || Nvs {
            blobs: seed_nvs.durable.clone(),
            durable: seed_nvs.durable.clone(),
            ..Nvs::default()
        };
        let mut clean = make_card();
        let mut clean_nvs = make_nvs();
        with_device(&mut clean, &mut clean_nvs, |device, restored| {
            assert_eq!(restored, Restored::Newer, "{name}");
            assert!(device.forget(&mut Fenced, WARNED).unwrap().verified(), "{name}");
        });
        let calls = clean.model.steps;
        for fault in [
            None,
            Some((Op::Write, Effect::Tear(300), 1u32, 0usize)),
            Some((Op::Write, Effect::Tear(300), 2u32, RECORD_BYTES)),
        ] {
            for at in 1..=calls + 1 {
                let mut card = make_card();
                let mut nvs = make_nvs();
                match fault {
                    None => card.cut_in(at),
                    Some((op, effect, count, min)) => {
                        card.model.faults.push(Fault::new(op, at, count, effect, min));
                    }
                }
                let report = with_device(&mut card, &mut nvs, |device, _| {
                    device.forget(&mut Fenced, WARNED).unwrap()
                });
                card.model.faults.clear();
                card.model.cut_after = None;
                card.boot();
                nvs.power();
                let durable = boot_status(&mut journal(&mut card));
                assert!(
                    durable == Status::Newer || durable == Status::Off,
                    "{name} fault={fault:?} at={at}: revived old v1 as {durable:?}",
                );
                let v3_view = load_v3_aware(&card);
                assert!(
                    v3_view == V2View::Newer || v3_view == V2View::Off,
                    "{name} fault={fault:?} at={at}: v3-aware reader saw {v3_view:?}",
                );
                if report.verified() {
                    assert_eq!(durable, Status::Off, "{name}: verified forget did not leave Off");
                    assert_eq!(v3_view, V2View::Off, "{name}: v3-aware reader did not see Off");
                    assert_eq!(nvs.key(), None, "{name}: verified forget left key");
                }
            }
        }
    }
}

#[test]
fn only_the_journals_own_result_lets_forget_empty_the_roster() {
    let newer = newer_record(3, 1, &bytes(7));
    let (active, _, _) = active_journal();
    let mut off_record = card_with(None, None);
    assert_eq!(commit(&mut off_record, &[1, 0]), Saved::Saved);
    for (name, mut card, expected) in [
        ("missing", Card::new(), true),
        ("Off", off_record, true),
        ("damaged", sized(100), true),
        ("Active", active, false),
        ("a newer version's", card_with(Some(newer.clone()), None), false),
        ("larger", sized(FILE_BYTES + 1), false),
    ] {
        assert_eq!(Off::read(&mut journal(&mut card)).is_some(), expected, "{name}");
    }

    // Forget gives one exactly when its journal save is durable.
    let forgets = |fail: Option<Op>| {
        let (mut card, mut nvs, _) = active_journal();
        if let Some(op) = fail {
            card.model.faults.push(Fault::new(op, 1, u32::MAX, Effect::Errno("EIO"), 0));
        }
        let (report, off) = with_device(&mut card, &mut nvs, |device, _| {
            hub_forget::journal(device, &mut Fenced, &Warned).unwrap()
        });
        assert_eq!(report.key, Saved::Saved);
        (report.journal, off)
    };
    assert!(matches!(forgets(None), (Saved::Saved, Some(_))));
    assert!(matches!(forgets(Some(Op::Sync)), (Saved::Unconfirmed, None)), "an unconfirmed save");
    // It carries the sole-authority warning: without it a journal this
    // firmware cannot read keeps both the journal and the key.
    for (name, mut card) in [
        ("a newer version's", card_with(Some(newer.clone()), None)),
        ("damaged", card_with(Some(vec![0xa5; RECORD_BYTES]), None)),
    ] {
        let (_, mut nvs, _) = active_journal();
        with_device(&mut card, &mut nvs, |device, _| {
            let forgotten = hub_forget::journal(device, &mut Fenced, &Warned);
            let verified = matches!(&forgotten, Ok((report, Some(_))) if report.verified());
            assert!(verified, "a warned Forget of {name} journal: {forgotten:?}");
        });
        assert_eq!(nvs.key(), None, "{name}");
    }
    // A roster save that held says nothing of the journal.
    let (mut card, _, _) = active_journal();
    assert!(Off::read(&mut journal(&mut card)).is_none());
    let mut sector = [0; SECTOR];
    let mut file = hub_records::RecordFile::roster(&mut card.fat, &mut card.facts, STATE).unwrap();
    let roster::Read::Roster(stored) = empty_roster(&mut file) else { panic!("no empty roster") };
    let saved = roster::forget::<_, HubWire>(&mut file, &roster::Forget::Stored(stored), &mut sector);
    assert_eq!(saved, hub_slots::Saved::Saved(()));
    drop(file);
    assert!(Off::read(&mut journal(&mut card)).is_none(), "a roster save turned the journal off");

    let off = || Off::read(&mut journal(&mut Card::new())).unwrap();
    for warned in [None, Some(&Warned)] {
        let mut card = Card::new();
        let mut file = hub_records::RecordFile::roster(&mut card.fat, &mut card.facts, STATE).unwrap();
        assert!(hub_forget::roster(off(), empty_roster(&mut file), warned).is_some());
        for read in [roster::Read::Ambiguous, roster::Read::Kept, roster::Read::Failed] {
            assert!(hub_forget::roster(off(), read, warned).is_none(), "never called forgotten");
        }
        let slot_bytes = (roster::FILE_BYTES - SECTOR) / 2;
        let mut slot = vec![0xa5; slot_bytes];
        slot[..4].copy_from_slice(b"NHR2");
        slot[4..8].copy_from_slice(&(roster::LATEST_VERSION + 1).to_le_bytes());
        let sum = newt_hub_protocol::crypto::sha256(&slot[..slot_bytes - 32]);
        slot[slot_bytes - 32..].copy_from_slice(&sum);
        slot.resize(roster::FILE_BYTES, 0);
        drop(file);
        card.model.dirs.extend(["/sd/Newt".into(), STATE.into()]);
        let path = format!("{STATE}/newt-hub.nhr");
        card.model.files.insert(path, model::File { durable: slot.clone(), readable: slot });
        let mut file = hub_records::RecordFile::roster(&mut card.fat, &mut card.facts, STATE).unwrap();
        let newer = empty_roster(&mut file);
        assert!(matches!(newer, roster::Read::Newer(_)));
        let forgets = hub_forget::roster(off(), newer, warned).is_some();
        assert_eq!(forgets, warned.is_some(), "a newer firmware's");
    }
}

fn empty_roster(file: &mut hub_records::RecordFile<'_, card::Card>) -> roster::Read {
    roster::read(file, &HubWire, &COLLECTION, &mut roster::Work { part: &mut [0; roster::PART], sector: &mut [0; SECTOR] })
}

#[test]
fn nhj1_v2_reads_v1_as_suite1_persists_suite_and_enforces_monotonic_min_suite() {
    let payload_v1 = bytes(0x21);
    let payload_v2 = bytes(0x22);
    let payload_v2b = bytes(0x23);

    // 1. Existing NHJ1 v1 slot loads transparently as (suite=1, min_suite=1).
    let mut card = card_with(Some(record(3, &payload_v1)), None);
    let mut out = [0u8; newt_hub_protocol::device::activation::MAX_JOURNAL];
    let (loaded, suite) = journal(&mut card).load_with_suite(&mut out);
    assert_eq!(loaded, JournalLoad::Loaded(payload_v1.len()));
    assert_eq!(&out[..payload_v1.len()], &payload_v1[..]);
    assert_eq!(suite, JournalSuite::DEFAULT);

    // 2. Committing Suite 2 over v1 (1, 1) writes MAGIC=NHJ1, version=2, RECORD_BYTES=1040,
    //    FILE_BYTES=4096, mirrors BOTH slots so no single-slot fault can revive (1, 1),
    //    and survives cold boot.
    let s2 = JournalSuite { suite: SUITE_2, min_suite: SUITE_2 };
    assert_eq!(journal(&mut card).commit_suite(&payload_v2, s2), Saved::Saved);
    card.boot();
    let disk = &card.model.files[PATH].durable;
    assert_eq!(disk.len(), FILE_BYTES);
    let slot0 = disk[..RECORD_BYTES].to_vec();
    let slot1 = disk[hub_journal::SLOT_BYTES..hub_journal::SLOT_BYTES + RECORD_BYTES].to_vec();
    for (idx, slot) in [&slot0, &slot1].into_iter().enumerate() {
        assert_eq!(&slot[..4], b"NHJ1", "slot {idx} magic");
        assert_eq!(u32::from_le_bytes(slot[4..8].try_into().unwrap()), VERSION_V2, "slot {idx} version");
        assert_eq!((slot[14], slot[15]), (SUITE_2, SUITE_2), "slot {idx} min_suite must be mirrored");
    }
    for damaged in [0usize, 1] {
        let mut torn = card_with(Some(slot0.clone()), Some(slot1.clone()));
        let off = damaged * hub_journal::SLOT_BYTES + 20;
        torn.model.files.get_mut(PATH).unwrap().durable[off] ^= 1;
        torn.model.files.get_mut(PATH).unwrap().readable[off] ^= 1;
        let (loaded, suite) = journal(&mut torn).load_with_suite(&mut out);
        assert_eq!(loaded, JournalLoad::Loaded(payload_v2.len()), "corrupting slot {damaged}");
        assert_eq!(suite, s2, "corrupting slot {damaged} must never downgrade min_suite");
    }
    // Interrupted ratchet: slot 1 holds (2, 2) while slot 0 still holds v1 (1, 1).
    // Retrying commit_suite even with identical payload must mirror slot 0 to (2, 2).
    let mut half_ratchet = card_with(Some(record(3, &payload_v1)), Some(slot1.clone()));
    assert_eq!(journal(&mut half_ratchet).commit_suite(&payload_v2, s2), Saved::Saved);
    half_ratchet.boot();
    let healed = &half_ratchet.model.files[PATH].durable;
    assert_eq!((healed[14], healed[15]), (SUITE_2, SUITE_2), "retried ratchet must overwrite v1 slot 0");
    let (loaded, suite) = journal(&mut card).load_with_suite(&mut out);
    assert_eq!(loaded, JournalLoad::Loaded(payload_v2.len()));
    assert_eq!(&out[..payload_v2.len()], &payload_v2[..]);
    assert_eq!(suite, s2);

    // 3. Plain commit() and commit_off() preserve persisted (suite, min_suite).
    assert_eq!(journal(&mut card).commit(&payload_v2b), Saved::Saved);
    card.boot();
    assert_eq!(journal(&mut card).load_with_suite(&mut out).1, s2);
    assert_eq!(journal(&mut card).commit_off(&[1, 0]), Saved::Saved);
    card.boot();
    assert_eq!(journal(&mut card).load_with_suite(&mut out).1, s2);

    // 4. Decreasing min_suite (2 -> 1) or invalid suites refuse with zero writes.
    let before = card.model.files[PATH].durable.clone();
    card.writes = 0;
    for bad in [
        JournalSuite { suite: SUITE_1, min_suite: SUITE_1 },
        JournalSuite { suite: SUITE_2, min_suite: SUITE_1 },
        JournalSuite { suite: 0, min_suite: 1 },
        JournalSuite { suite: 1, min_suite: 0 },
        JournalSuite { suite: 1, min_suite: 2 },
        JournalSuite { suite: 3, min_suite: 2 },
    ] {
        assert_eq!(journal(&mut card).commit_suite(&payload_v1, bad), Saved::NotSaved, "{bad:?}");
        assert_eq!(journal(&mut card).commit_off_suite(&payload_v1, bad), Saved::NotSaved, "{bad:?}");
    }
    assert_eq!(card.writes, 0, "rejected suite downgrade must not touch disk");
    assert_eq!(card.model.files[PATH].durable, before);

    // 5. Corrupt or missing records default to (1, 1); invalid v2 suites are Corrupt;
    //    future v2 suites (> SUITE_2) with intact checksum are Newer.
    assert_eq!(journal(&mut Card::new()).load_with_suite(&mut out), (JournalLoad::Empty, JournalSuite::DEFAULT));
    let mut bad_suite = slot1.to_vec();
    bad_suite[14] = 1;
    bad_suite[15] = 2; // suite < min_suite
    reseal(&mut bad_suite);
    assert_eq!(
        journal(&mut card_with(Some(bad_suite), None)).load_with_suite(&mut out),
        (JournalLoad::Corrupt, JournalSuite::DEFAULT),
    );
    let mut future_suite = slot1.to_vec();
    future_suite[14] = 3;
    future_suite[15] = 2;
    reseal(&mut future_suite);
    assert_eq!(
        journal(&mut card_with(Some(future_suite), None)).load_with_suite(&mut out),
        (JournalLoad::Newer, JournalSuite::DEFAULT),
    );

    // 6. Warned Forget resets cleanly to Off with default suite (1, 1).
    assert_eq!(journal(&mut card).commit_forget(&[1, 0]), Saved::Saved);
    card.boot();
    assert_eq!(journal(&mut card).load_with_suite(&mut out), (JournalLoad::Loaded(2), JournalSuite::DEFAULT));
}

/// Negative control: prove old v1 firmware (which knows only VERSION == 1 and
/// has REPLACE_DAMAGED = true) classifies our real NHJ1-v2 slot as Slot::Newer
/// (NOT Corrupt) and refuses to overwrite it, whereas changing MAGIC to NHJ2
/// would cause old v1 firmware to classify it as Corrupt and wipe it!
#[test]
fn old_v1_parser_refuses_nhj1_v2_as_newer_without_wiping() {
    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    enum V1Slot { Valid, Newer, Corrupt }
    fn v1_classify(bytes: &[u8]) -> V1Slot {
        let Some((body, checksum)) = bytes.split_last_chunk::<4>() else { return V1Slot::Corrupt };
        if bytes.len() != RECORD_BYTES
            || &bytes[..4] != b"NHJ1"
            || u32::from_le_bytes(*checksum) != newt_core::wire::fnv1a(body)
        {
            return V1Slot::Corrupt;
        }
        if u32::from_le_bytes(bytes[4..8].try_into().unwrap()) != 1 {
            return V1Slot::Newer;
        }
        let len = usize::from(u16::from_le_bytes([bytes[12], bytes[13]]));
        if len <= newt_hub_protocol::device::activation::MAX_JOURNAL && body[14 + len..].iter().all(|&b| b == 0) {
            V1Slot::Valid
        } else {
            V1Slot::Corrupt
        }
    }
    struct V1Codec;
    impl Codec<RECORD_BYTES> for V1Codec {
        type Value = [u8; 2];
        const NAMESPACE: &'static str = hub_journal::NAMESPACE;
        const REPLACE_DAMAGED: bool = true;
        fn known(bytes: &[u8]) -> bool {
            bytes.len() == RECORD_BYTES && v1_classify(bytes) != V1Slot::Newer
        }
        fn decode(bytes: &[u8]) -> Option<Self::Value> {
            (v1_classify(bytes) == V1Slot::Valid).then_some([bytes[14], bytes[15]])
        }
        fn encode(value: Self::Value, sequence: u32, bytes: &mut [u8; RECORD_BYTES]) -> bool {
            bytes.fill(0);
            bytes[..4].copy_from_slice(b"NHJ1");
            bytes[4..8].copy_from_slice(&1u32.to_le_bytes());
            bytes[8..12].copy_from_slice(&sequence.to_le_bytes());
            bytes[12..14].copy_from_slice(&2u16.to_le_bytes());
            bytes[14..16].copy_from_slice(&value);
            let sum = newt_core::wire::fnv1a(&bytes[..RECORD_BYTES - 4]);
            bytes[RECORD_BYTES - 4..].copy_from_slice(&sum.to_le_bytes());
            true
        }
    }

    let mut card = Card::new();
    let payload = bytes(0x66);
    assert_eq!(
        journal(&mut card).commit_suite(&payload, JournalSuite { suite: SUITE_2, min_suite: SUITE_2 }),
        Saved::Saved,
    );
    card.boot();
    let before = card.model.files[PATH].durable.clone();
    let v2_slot = &before[..RECORD_BYTES];
    assert_eq!(v1_classify(v2_slot), V1Slot::Newer, "v1 must classify NHJ1-v2 as Newer, not Corrupt");

    // Old v1 RecordStore (with REPLACE_DAMAGED = true) must refuse to write and leave disk untouched.
    card.writes = 0;
    {
        let mut backend = HubJournalFile::new(&mut card.fat, &mut card.facts, STATE).unwrap();
        let mut v1_store = RecordStore::<_, V1Codec, RECORD_BYTES>::new(&mut backend);
        assert_eq!(v1_store.save([1, 0]), Commit::Unconfirmed);
    }
    assert_eq!(card.writes, 0, "v1 firmware must write zero bytes to an NHJ1-v2 file");
    assert_eq!(card.model.files[PATH].durable, before, "NHJ1-v2 file must stay byte-identical");

    // Control proof: if magic had been changed to NHJ2, v1 would see Corrupt and wipe it!
    let mut bad_magic_slot = v2_slot.to_vec();
    bad_magic_slot[..4].copy_from_slice(b"NHJ2");
    reseal(&mut bad_magic_slot);
    assert_eq!(v1_classify(&bad_magic_slot), V1Slot::Corrupt, "NHJ2 magic breaks v1 sentinel");
    let mut bad_card = card_with(Some(bad_magic_slot), None);
    {
        let mut backend = HubJournalFile::new(&mut bad_card.fat, &mut bad_card.facts, STATE).unwrap();
        let mut v1_store = RecordStore::<_, V1Codec, RECORD_BYTES>::new(&mut backend);
        assert_eq!(v1_store.save([1, 0]), Commit::Saved, "v1 REPLACE_DAMAGED wipes NHJ2");
    }
}
