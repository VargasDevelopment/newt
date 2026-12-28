// SPDX-License-Identifier: MIT

//! The Hub activation journal and sealing key over Newt's durable storage.
//! The journal is one two-slot RecordStore record (normally on
//! `hub_journal::HubJournalFile`); the key is one 32-byte NVS blob in its own
//! namespace, never the Wi-Fi key's. Both report a write as saved only after
//! a durable read-back, and as not saved only when nothing changed.
use newt_core::durable::{
    Backend, BlobRead, Choice, Codec, Commit, RecordStore, SLOT_KEYS, StorageOpen,
    choose_slot, commit_bytes,
};
use newt_core::wifi_network_store::workflow::KeyBackend;
use newt_core::wire::{fnv1a, get32, put32};
use newt_hub_protocol::device::activation::{Journal, JournalLoad, KeyChange, KeyRead, MAX_JOURNAL, Saved, SealingKey};
use zeroize::Zeroizing;

pub const KEY_NAMESPACE: &str = "newt_hub";
pub const KEY_NAME: &str = "key";

/// Magic, version, sequence, length (2), [v2: suite (1), min_suite (1)], journal, padding, checksum.
/// Keeping MAGIC = b"NHJ1" and RECORD_BYTES = 1040 while bumping slot version to 2 guarantees
/// older v1 firmware returns `Slot::Newer` fail-closed instead of treating the slot as `Corrupt`
/// and wiping it under `REPLACE_DAMAGED = true`.
pub const RECORD_BYTES: usize = 1040;
pub const VERSION_V1: u32 = 1;
pub const VERSION_V2: u32 = 2;
pub const LATEST_VERSION: u32 = VERSION_V2;
pub const SUITE_1: u8 = 1;
pub const SUITE_2: u8 = 2;
const HEAD_V1: usize = 14;
const HEAD_V2: usize = 16;
const MAGIC: u32 = u32::from_le_bytes(*b"NHJ1");
const _: () = assert!(HEAD_V2 + MAX_JOURNAL + 4 <= RECORD_BYTES);
const _: () = assert!(RECORD_BYTES <= super::hub_journal::SLOT_BYTES);

/// Cryptographic suite and monotonic downgrade floor carried in `NHJ1` v2 slots.
/// Existing `NHJ1` v1 records default to `(SUITE_1, SUITE_1)`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct JournalSuite {
    pub suite: u8,
    pub min_suite: u8,
}

impl JournalSuite {
    pub const DEFAULT: Self = Self { suite: SUITE_1, min_suite: SUITE_1 };

    pub const fn valid(self) -> bool {
        self.min_suite >= SUITE_1 && self.min_suite <= self.suite && self.suite <= SUITE_2
    }
}

#[derive(Clone, Copy)]
pub struct JournalRecord {
    len: u16,
    suite: JournalSuite,
    bytes: [u8; MAX_JOURNAL],
}

impl JournalRecord {
    fn new(journal: &[u8], suite: JournalSuite) -> Option<Self> {
        if !suite.valid() {
            return None;
        }
        let mut bytes = [0; MAX_JOURNAL];
        bytes.get_mut(..journal.len())?.copy_from_slice(journal);
        Some(Self { len: journal.len() as u16, suite, bytes })
    }

    pub fn journal(&self) -> &[u8] {
        &self.bytes[..usize::from(self.len)]
    }

    pub fn suite(&self) -> JournalSuite {
        self.suite
    }
}

pub struct JournalCodec;

impl Codec<RECORD_BYTES> for JournalCodec {
    type Value = JournalRecord;
    const NAMESPACE: &'static str = super::hub_journal::NAMESPACE;
    // Damaged slots already mean Off, so a commit may replace them.
    const REPLACE_DAMAGED: bool = true;

    fn known(bytes: &[u8]) -> bool {
        bytes.len() == RECORD_BYTES && classify_slot(bytes) != Slot::Newer
    }

    fn decode(bytes: &[u8]) -> Option<JournalRecord> {
        let Slot::Valid(valid) = classify_slot(bytes) else { return None };
        JournalRecord::new(&bytes[valid.head..valid.head + valid.len], valid.suite)
    }

    fn encode(value: JournalRecord, sequence: u32, bytes: &mut [u8; RECORD_BYTES]) -> bool {
        if !value.suite.valid() {
            return false;
        }
        encode_record_v2(value.journal(), value.suite, sequence, bytes);
        true
    }

    fn valid(bytes: &[u8]) -> bool {
        matches!(classify_slot(bytes), Slot::Valid(_))
    }
}

fn encode_record_v2(journal: &[u8], suite: JournalSuite, sequence: u32, bytes: &mut [u8; RECORD_BYTES]) {
    bytes.fill(0);
    put32(bytes, 0, MAGIC);
    put32(bytes, 4, VERSION_V2);
    put32(bytes, 8, sequence);
    bytes[12..14].copy_from_slice(&(journal.len() as u16).to_le_bytes());
    bytes[14] = suite.suite;
    bytes[15] = suite.min_suite;
    bytes[HEAD_V2..HEAD_V2 + journal.len()].copy_from_slice(journal);
    let checksum = fnv1a(&bytes[..RECORD_BYTES - 4]);
    put32(bytes, RECORD_BYTES - 4, checksum);
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct Valid {
    version: u32,
    sequence: u32,
    head: usize,
    len: usize,
    suite: JournalSuite,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Slot {
    Valid(Valid),
    Newer,
    Corrupt,
}

/// Own the NHJ1 outer-envelope rule in one place: known magic (`NHJ1`) with an
/// intact FNV-1a checksum and any version or v2 suite this image does not know
/// is `Newer`. Damaged bytes (including a damaged version field whose checksum
/// fails, or an invalid v2 suite floor) stay `Corrupt`. Decode, `JournalCodec::known`
/// and `CardJournal::load` share this.
fn classify_slot(bytes: &[u8]) -> Slot {
    let Some((body, checksum)) = bytes.split_last_chunk::<4>() else {
        return Slot::Corrupt;
    };
    if bytes.len() != RECORD_BYTES
        || get32(bytes, 0) != MAGIC
        || u32::from_le_bytes(*checksum) != fnv1a(body)
    {
        return Slot::Corrupt;
    }
    let version = get32(bytes, 4);
    let (head, suite) = match version {
        VERSION_V1 => (HEAD_V1, JournalSuite::DEFAULT),
        VERSION_V2 => {
            let suite = JournalSuite { suite: bytes[14], min_suite: bytes[15] };
            if suite.min_suite == 0 || suite.suite == 0 || suite.suite < suite.min_suite {
                return Slot::Corrupt;
            }
            if suite.suite > SUITE_2 || suite.min_suite > SUITE_2 {
                return Slot::Newer;
            }
            (HEAD_V2, suite)
        }
        _ => return Slot::Newer,
    };
    let len = usize::from(u16::from_le_bytes([bytes[12], bytes[13]]));
    if len <= MAX_JOURNAL && body[head + len..].iter().all(|&b| b == 0) {
        Slot::Valid(Valid { version, sequence: get32(bytes, 8), head, len, suite })
    } else {
        Slot::Corrupt
    }
}

struct SlotsRead {
    present: bool,
    newer: bool,
    valid: [Option<Valid>; 2],
    first_fits: bool,
}

/// Read both slots. Slot 0's journal goes straight into `output` when it
/// fits; `slot` keeps slot 1's bytes. None means the load failed.
fn read_slots<B: Backend>(
    backend: &mut B,
    slot: &mut [u8; RECORD_BYTES],
    output: &mut [u8],
) -> Option<SlotsRead> {
    let mut read = SlotsRead { present: false, newer: false, valid: [None; 2], first_fits: false };
    for (i, key) in SLOT_KEYS.iter().enumerate() {
        match backend.read_blob(key, slot) {
            BlobRead::Failed => return None,
            BlobRead::Missing => {}
            BlobRead::Present(observed) => {
                read.present = true;
                let bytes = slot.get(..observed)?;
                match classify_slot(bytes) {
                    Slot::Newer => read.newer = true,
                    Slot::Corrupt => {}
                    Slot::Valid(v) => {
                        read.valid[i] = Some(v);
                        if i == 0 {
                            if let Some(out) = output.get_mut(..v.len) {
                                out.copy_from_slice(&slot[v.head..v.head + v.len]);
                                read.first_fits = true;
                            }
                        }
                    }
                }
            }
        }
    }
    Some(read)
}

// A short or failed native write does not prove that no byte reached media.
fn write_outcome(durable: bool, attempted: bool, matches: impl FnOnce() -> bool) -> Saved {
    if !durable {
        Saved::Unconfirmed
    } else if matches() {
        Saved::Saved
    } else if attempted {
        Saved::Unconfirmed
    } else {
        Saved::NotSaved
    }
}

/// While written bytes may be unsynced its read-only `begin` is Failed.
pub trait JournalBackend: Backend {
    /// The last writable transaction may have changed the medium.
    fn may_have_changed(&self) -> bool;
}

pub struct CardJournal<B: JournalBackend>(pub B);

/// Journal adapter that captures the exact `(suite, min_suite)` from the same
/// `NHJ1` slot read (zero TOCTOU) and optionally commits explicit `(suite,
/// min_suite)` metadata into `NHJ1` v2 slots with monotonic `min_suite` ratcheting.
pub struct SuiteCardJournal<B: JournalBackend> {
    pub inner: CardJournal<B>,
    pub suite: Option<JournalSuite>,
    pub loaded_suite: Option<JournalSuite>,
}

impl<B: JournalBackend> SuiteCardJournal<B> {
    pub fn new(backend: B, suite: JournalSuite) -> Self {
        Self { inner: CardJournal(backend), suite: Some(suite), loaded_suite: None }
    }

    pub fn preserve(backend: B) -> Self {
        Self { inner: CardJournal(backend), suite: None, loaded_suite: None }
    }
}

impl<B: JournalBackend> Journal for SuiteCardJournal<B> {
    #[inline(never)]
    fn load(&mut self, output: &mut [u8]) -> JournalLoad {
        let (load, suite) = self.inner.load_with_suite(output);
        self.loaded_suite = matches!(load, JournalLoad::Loaded(_)).then_some(suite);
        load
    }

    fn commit(&mut self, journal: &[u8]) -> Saved {
        self.inner.commit_record(journal, self.suite, false, false)
    }

    fn commit_off(&mut self, journal: &[u8]) -> Saved {
        self.inner.commit_record(journal, self.suite, true, false)
    }

    fn commit_forget(&mut self, journal: &[u8]) -> Saved {
        self.inner.commit_record(journal, self.suite, true, true)
    }
}

impl<B: JournalBackend> Journal for CardJournal<B> {
    /// Hold one slot buffer and keep the first journal in the caller's output.
    #[inline(never)]
    fn load(&mut self, output: &mut [u8]) -> JournalLoad {
        self.load_with_suite(output).0
    }

    fn commit(&mut self, journal: &[u8]) -> Saved {
        self.commit_record(journal, None, false, false)
    }

    fn commit_off(&mut self, journal: &[u8]) -> Saved {
        self.commit_record(journal, None, true, false)
    }

    fn commit_forget(&mut self, journal: &[u8]) -> Saved {
        self.commit_record(journal, None, true, true)
    }
}

impl<B: JournalBackend> CardJournal<B> {
    /// Load the journal bytes and its persisted `(suite, min_suite)`. Missing or
    /// corrupt records report `JournalSuite::DEFAULT` (`suite = 1, min_suite = 1`).
    #[inline(never)]
    pub fn load_with_suite(&mut self, output: &mut [u8]) -> (JournalLoad, JournalSuite) {
        let mut slot = [0; RECORD_BYTES];
        self.load_with_suite_in(output, &mut slot)
    }

    /// Same as [`Self::load_with_suite`], using caller-supplied slot scratch so
    /// the 1,040-byte slot buffer stays off the call stack.
    #[inline(never)]
    pub fn load_with_suite_in(
        &mut self,
        output: &mut [u8],
        slot: &mut [u8; RECORD_BYTES],
    ) -> (JournalLoad, JournalSuite) {
        match self.0.begin(JournalCodec::NAMESPACE, true) {
            StorageOpen::Missing => return (JournalLoad::Empty, JournalSuite::DEFAULT),
            StorageOpen::Damaged => return (JournalLoad::Corrupt, JournalSuite::DEFAULT),
            StorageOpen::Opened => {}
            _ => return (JournalLoad::Failed, JournalSuite::DEFAULT),
        }
        let read = read_slots(&mut self.0, slot, output);
        self.0.end();
        let Some(read) = read else {
            return (JournalLoad::Failed, JournalSuite::DEFAULT);
        };
        if read.newer {
            return (JournalLoad::Newer, JournalSuite::DEFAULT);
        }
        let (present, valid, first_fits) = (read.present, read.valid, read.first_fits);
        // On a tied sequence, equal version, suite and journal bytes imply equal record bytes:
        // magic, version, suite fields, length, zero padding and checksum are canonical.
        let chosen = choose_slot(valid.map(|slot| slot.map(|v| v.sequence)), || {
            let [Some(first), Some(second)] = valid else { return false };
            first.version == second.version
                && first.suite == second.suite
                && first_fits
                && output[..first.len] == slot[second.head..second.head + second.len]
        });
        match (chosen, valid) {
            (Choice::Ambiguous, _) => (JournalLoad::Failed, JournalSuite::DEFAULT),
            (Choice::Empty, _) if present => (JournalLoad::Corrupt, JournalSuite::DEFAULT),
            (Choice::Empty, _) => (JournalLoad::Empty, JournalSuite::DEFAULT),
            (Choice::Slot(0), [Some(first), _]) if first_fits => {
                (JournalLoad::Loaded(first.len), first.suite)
            }
            (Choice::Slot(1), [_, Some(second)]) => {
                let Some(out) = output.get_mut(..second.len) else {
                    return (JournalLoad::Corrupt, JournalSuite::DEFAULT);
                };
                out.copy_from_slice(&slot[second.head..second.head + second.len]);
                (JournalLoad::Loaded(second.len), second.suite)
            }
            _ => (JournalLoad::Corrupt, JournalSuite::DEFAULT),
        }
    }

    /// Commit `NHJ1` v2 with explicit `(suite, min_suite)`, refusing any
    /// `min_suite` decrease against the active durable slot.
    pub fn commit_suite(&mut self, journal: &[u8], suite: JournalSuite) -> Saved {
        self.commit_record(journal, Some(suite), false, false)
    }

    /// Mirrored `NHJ1` v2 commit enforcing monotonic `min_suite`.
    pub fn commit_off_suite(&mut self, journal: &[u8], suite: JournalSuite) -> Saved {
        self.commit_record(journal, Some(suite), true, false)
    }

    /// Warned Forget mirrored `NHJ1` v2 commit replacing even newer-format slots.
    pub fn commit_forget_suite(&mut self, journal: &[u8], suite: JournalSuite) -> Saved {
        self.commit_record(journal, Some(suite), true, true)
    }

    #[inline(never)]
    fn commit_record(
        &mut self,
        journal: &[u8],
        requested: Option<JournalSuite>,
        mirror: bool,
        replace_unknown: bool,
    ) -> Saved {
        if journal.len() > MAX_JOURNAL || requested.is_some_and(|s| !s.valid()) {
            return write_outcome(self.0.readback_durable(), false, || false);
        }
        let mut effective = None;
        let mut mirrored = mirror;
        let mut store = RecordStore::<_, JournalCodec, RECORD_BYTES>::new(&mut self.0);
        let encode = |current: Option<&[u8; RECORD_BYTES]>,
                      out: &mut [u8; RECORD_BYTES],
                      mirror_slot: &mut bool| {
            let current_suite = current.and_then(|slot| match classify_slot(slot) {
                Slot::Valid(v) => Some(v.suite),
                _ => None,
            });
            let other_suite = match classify_slot(out) {
                Slot::Valid(v) => Some(v.suite),
                _ => None,
            };
            let chosen = if replace_unknown {
                requested.unwrap_or(JournalSuite::DEFAULT)
            } else if let Some(req) = requested {
                if current_suite.is_some_and(|cur| req.min_suite < cur.min_suite) {
                    return false;
                }
                req
            } else {
                current_suite.unwrap_or(JournalSuite::DEFAULT)
            };
            // Raising min_suite (or healing an unmirrored slot below the active
            // min_suite floor) must mirror both slots so a single-slot fault can
            // never silently revive an older min_suite = 1 slot.
            if !replace_unknown
                && (chosen.min_suite > current_suite.map_or(SUITE_1, |cur| cur.min_suite)
                    || (chosen.min_suite > SUITE_1
                        && other_suite.map_or(0, |other| other.min_suite) < chosen.min_suite))
            {
                *mirror_slot = true;
                mirrored = true;
            }
            effective = Some(chosen);
            encode_record_v2(journal, chosen, 0, out);
            true
        };
        let saved = if replace_unknown {
            store.save_encoded_replace_mirrored_checked(encode)
        } else if mirror {
            store.save_encoded_mirrored_checked(encode)
        } else {
            store.save_encoded_checked(encode)
        };
        if saved == Commit::Saved {
            return Saved::Saved;
        }
        let changed = self.0.may_have_changed();
        write_outcome(self.0.readback_durable(), changed, || {
            changed && !mirrored && effective.is_some_and(|suite| self.reconcile(journal, suite))
        })
    }

    #[inline(never)]
    fn reconcile(&mut self, intended: &[u8], expected_suite: JournalSuite) -> bool {
        let mut observed = [0; MAX_JOURNAL];
        matches!(
            self.load_with_suite(&mut observed),
            (JournalLoad::Loaded(len), suite) if &observed[..len] == intended && suite == expected_suite
        )
    }
}

/// The dedicated sealing key in NVS namespace `newt_hub`.
pub struct NvsSealingKey<K: KeyBackend>(pub K);

impl<K: KeyBackend> SealingKey for NvsSealingKey<K> {
    fn read(&mut self, key: &mut [u8; 32]) -> KeyRead {
        let backend = self.0.backend();
        let read = if !backend.readback_durable() {
            BlobRead::Failed
        } else {
            match backend.begin(KEY_NAMESPACE, true) {
                StorageOpen::Missing => BlobRead::Missing,
                StorageOpen::Opened => {
                    let read = backend.read_blob(KEY_NAME, key);
                    backend.end();
                    read
                }
                _ => BlobRead::Failed,
            }
        };
        if read == BlobRead::Present(32) {
            return KeyRead::Present;
        }
        // No stale or partial key survives a miss.
        key.fill(0);
        if read == BlobRead::Missing { KeyRead::Missing } else { KeyRead::Failed }
    }

    fn create(&mut self, _permit: KeyChange, key: &[u8; 32]) -> Saved {
        let backend = self.0.backend();
        if backend.begin(KEY_NAMESPACE, false) != StorageOpen::Opened {
            return write_outcome(backend.readback_durable(), false, || false);
        }
        let mut readback = Zeroizing::new([0; 32]);
        let commit = commit_bytes(backend, KEY_NAME, key, &mut readback[..]);
        self.0.backend().end();
        if commit == Commit::Saved {
            return Saved::Saved;
        }
        write_outcome(self.0.backend().readback_durable(), true, || {
            self.read(&mut readback) == KeyRead::Present && *readback == *key
        })
    }

    fn erase(&mut self, _permit: KeyChange) -> Saved {
        let mut observed = Zeroizing::new([0; 32]);
        if self.read(&mut observed) == KeyRead::Missing {
            return Saved::Saved;
        }
        if self.0.backend().begin(KEY_NAMESPACE, false) != StorageOpen::Opened {
            return write_outcome(self.0.backend().readback_durable(), false, || false);
        }
        let _ = self.0.erase_key();
        self.0.backend().end();
        write_outcome(self.0.backend().readback_durable(), true, || {
            self.read(&mut observed) == KeyRead::Missing
        })
    }
}
