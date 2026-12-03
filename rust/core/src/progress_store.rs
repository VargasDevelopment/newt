//! The reading-progress store, including protected checkpoints and peer locators.
//! Source: firmware/progress_store.h. Opening may borrow the sole snapshot
//! synchronously; adapters return metadata, never retain pointers or slot copies.
use crate::durable::{
    Backend, BlobRead, Commit, Load, SLOT_KEYS, StorageOpen, Transaction, commit_bytes,
};
use crate::progress::{self, BYTES, Locator, Progress, Selection};
use crate::wire::get32;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PeerLocators {
    pub slots: [Locator; 2],
    pub present: u8,
}

struct Slots {
    bytes: [[u8; BYTES]; 2],
    sizes: [usize; 2],
    models: [u32; 2],
    snapshot: Option<[BlobRead; 2]>,
    unknown_schema: bool,
}

impl Default for Slots {
    fn default() -> Self {
        Self {
            bytes: [[0; BYTES]; 2],
            sizes: [0; 2],
            models: [0; 2],
            snapshot: None,
            unknown_schema: false,
        }
    }
}

impl Slots {
    fn read<B: Backend>(&mut self, backend: &mut B, strict: bool) -> Option<bool> {
        let snapshot = self.snapshot.take();
        if snapshot.is_none() { self.models = [0; 2]; }
        let mut present = false;
        self.unknown_schema = false;
        for (index, key) in SLOT_KEYS.iter().enumerate() {
            self.sizes[index] = 0;
            match snapshot.map_or_else(
                || backend.read_progress(key, &mut self.bytes[index], &mut self.models[index]),
                |reads| reads[index],
            ) {
                BlobRead::Failed => return None,
                BlobRead::Missing => {}
                BlobRead::Present(observed) => {
                    present = true;
                    if observed == BYTES {
                        self.sizes[index] = BYTES;
                    }
                    if observed < 8
                            || observed > BYTES
                            || &self.bytes[index][..4] != b"NWTR"
                            || get32(&self.bytes[index], 4) != 1
                            || (observed >= 48 && get32(&self.bytes[index], 44) != 0)
                    {
                        if strict { return None; }
                        self.unknown_schema = true;
                    }
                }
            }
        }
        Some(present)
    }

    fn slot(&self, index: usize) -> &[u8] {
        &self.bytes[index][..self.sizes[index]]
    }
    fn select(&self) -> Selection {
        progress::select_with_models(self.slot(0), self.slot(1), self.models)
    }
    fn checkpoint(&self, checkpoint: u32) -> Result<Option<usize>, ()> {
        let mut found = None;
        for index in 0..2 {
            if Progress::decode(self.slot(index)).is_none()
                || get32(&self.bytes[index], 48) != checkpoint
            {
                continue;
            }
            if found.is_some_and(|previous| self.bytes[previous] != self.bytes[index]
                || self.models[previous] != self.models[index]) {
                return Err(());
            }
            found = Some(index);
        }
        Ok(found)
    }
    fn peers(&self) -> PeerLocators {
        let mut peers = PeerLocators::default();
        for index in 0..2 {
            if let Some(value) = Progress::decode(self.slot(index)) {
                peers.slots[index] = value.locator;
                peers.present |= 1 << index;
            }
        }
        peers
    }
}

pub struct ProgressStore<'a, B: Backend> {
    backend: &'a mut B,
    namespace: &'a str,
    slots: Slots,
    attempted_sequence: Option<u32>,
}

impl<'a, B: Backend> ProgressStore<'a, B> {
    pub fn new(backend: &'a mut B) -> Self {
        Self::in_namespace(backend, progress::NAMESPACE)
    }
    pub fn in_namespace(backend: &'a mut B, namespace: &'a str) -> Self {
        Self {
            backend,
            namespace,
            slots: Slots::default(),
            attempted_sequence: None,
        }
    }

    /// Sequence passed to `commit_bytes` (or confirmed active) by the last save.
    /// `None` when the save stopped before attempting a durable write.
    pub fn attempted_sequence(&self) -> Option<u32> {
        self.attempted_sequence
    }

    fn begin(&mut self, readonly: bool) -> StorageOpen {
        let (opened, snapshot) =
            self.backend
                .begin_progress(self.namespace, readonly, &mut self.slots.bytes, &mut self.slots.models);
        self.slots.snapshot = snapshot;
        opened
    }

    pub fn load(&mut self) -> Load<Progress> {
        self.load_snapshot(None, None)
    }

    pub fn load_checkpoint(&mut self, checkpoint: u32) -> Load<Progress> {
        self.load_snapshot(Some(checkpoint), None)
    }

    /// Boot needs the tolerant latest position and the strict acknowledged
    /// peer from the same checked transaction. A refused peer cannot replace
    /// the latest position.
    pub fn load_peers(&mut self, checkpoint: u32, peer: &mut Option<Progress>) -> Load<Progress> {
        self.load_snapshot(Some(checkpoint), Some(peer))
    }

    #[inline(never)]
    fn load_snapshot(&mut self, checkpoint: Option<u32>, mut peer: Option<&mut Option<Progress>>) -> Load<Progress> {
        if let Some(out) = peer.as_deref_mut() { *out = None; }
        match self.begin(true) {
            StorageOpen::Missing => return Load::Empty,
            StorageOpen::Opened => {}
            _ => return Load::Failed,
        }
        let transaction = Transaction(self.backend);
        let strict = checkpoint.is_some() && peer.is_none();
        let Some(present) = self.slots.read(transaction.0, strict) else {
            return Load::Failed;
        };
        let value = match self.slots.select() {
            Selection::Ambiguous => return Load::Ambiguous,
            Selection::None => return if present { Load::Failed } else { Load::Empty },
            Selection::First(value) | Selection::Second(value) => value,
        };
        if let Some(checkpoint) = checkpoint {
            let acknowledged = if self.slots.unknown_schema { Load::Failed } else {
                match self.slots.checkpoint(checkpoint) {
                    Err(()) => Load::Ambiguous,
                    Ok(None) => Load::Empty,
                    Ok(Some(index)) => Progress::decode(self.slots.slot(index))
                        .map_or(Load::Failed, |value| Load::Loaded(Progress {
                            counting_model: self.slots.models[index],
                            ..value
                        })),
                }
            };
            if let Some(out) = peer {
                if let Load::Loaded(value) = acknowledged { *out = Some(value); }
            } else {
                return acknowledged;
            }
        }
        Load::Loaded(value)
    }

    pub fn load_peer_locators(&mut self, out: &mut PeerLocators) -> Load<()> {
        match self.begin(true) {
            StorageOpen::Missing => {
                *out = PeerLocators::default();
                return Load::Empty;
            }
            StorageOpen::Opened => {}
            _ => return Load::Failed,
        }
        let transaction = Transaction(self.backend);
        let Some(present) = self.slots.read(transaction.0, false) else {
            return Load::Failed;
        };
        if self.slots.select() == Selection::Ambiguous {
            return Load::Ambiguous;
        }
        let peers = self.slots.peers();
        if peers.present == 0 {
            return if present { Load::Failed } else { Load::Empty };
        }
        *out = peers;
        Load::Loaded(())
    }

    pub fn save(&mut self, value: &mut Progress, protected: Option<u32>, strict: bool) -> Commit {
        self.save_inner(value, protected, strict, None)
    }

    pub fn save_with_peers(
        &mut self,
        value: &mut Progress,
        peers: &mut PeerLocators,
        protected: Option<u32>,
        strict: bool,
    ) -> Commit {
        self.save_inner(value, protected, strict, Some(peers))
    }

    fn save_inner(
        &mut self,
        value: &mut Progress,
        protected: Option<u32>,
        strict: bool,
        peers: Option<&mut PeerLocators>,
    ) -> Commit {
        self.attempted_sequence = None;
        if self.begin(false) != StorageOpen::Opened {
            return Commit::Unconfirmed;
        }
        let session = value.session_milliseconds;
        let model = self.backend.progress_write_model();
        let mut encoded = [0; BYTES];
        let mut decoded = None;
        let mut attempted = None;
        let mut saved;
        {
            let transaction = Transaction(self.backend);
            let slots = &mut self.slots;
            saved = (|| {
                let Some(present) = slots.read(transaction.0, strict || protected.is_some()) else {
                    return false;
                };
                let selected = slots.select();
                if selected == Selection::Ambiguous || (selected == Selection::None && present) {
                    return false;
                }
                let protected_slot = if let Some(checkpoint) = protected {
                    match slots.checkpoint(checkpoint) {
                        Ok(Some(index)) => Some(index),
                        _ => return false,
                    }
                } else {
                    None
                };
                let active = match selected {
                    Selection::First(value) => Some((0, value)),
                    Selection::Second(value) => Some((1, value)),
                    _ => None,
                };
                if let Some((index, active)) = active {
                    let proposed = Progress {
                        sequence: active.sequence,
                        ..*value
                    };
                    if proposed
                        .encode()
                        .is_some_and(|current| current == slots.bytes[index])
                        && active.counting_model == model
                        && transaction.0.readback_durable()
                    {
                        decoded = Some(active);
                        attempted = Some(active.sequence);
                        return true;
                    }
                }
                let Some(mut plan) = progress::plan(slots.slot(0), slots.slot(1), *value) else {
                    return false;
                };
                if let Some(kept) = protected_slot {
                    plan.target_slot = 1 - kept;
                }
                let Some(bytes) = plan.value.encode() else {
                    return false;
                };
                encoded = bytes;
                attempted = Some(plan.value.sequence);
                let mut verified = [0; BYTES];
                if commit_bytes(
                    transaction.0,
                    SLOT_KEYS[plan.target_slot],
                    &encoded,
                    &mut verified,
                ) != Commit::Saved
                {
                    return false;
                }
                decoded = Progress::decode(&verified);
                if decoded.is_none() {
                    return false;
                }
                slots.bytes[plan.target_slot] = verified;
                slots.sizes[plan.target_slot] = BYTES;
                true
            })();
        }
        self.attempted_sequence = attempted;
        // Reconcile through the same namespace boundary, only from durable
        // readback of the complete planned bytes, never from cached visibility.
        if !saved
            && self.backend.readback_durable()
            && Progress::decode(&encoded).is_some()
            && let Load::Loaded(observed) = self.load()
            && observed.counting_model == model
            && observed.encode() == Some(encoded)
        {
            decoded = Some(observed);
            self.attempted_sequence = Some(observed.sequence);
            saved = true;
        }
        if saved {
            *value = Progress {
                counting_model: model,
                session_milliseconds: session,
                ..decoded.expect("verified progress")
            };
            if let Some(peers) = peers {
                *peers = self.slots.peers();
            }
            Commit::Saved
        } else {
            Commit::Unconfirmed
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::durable::DurableWrite;

    #[derive(Default)]
    struct FakeBackend {
        slots: [Option<[u8; BYTES]>; 2],
        fail_open: bool,
        drop_ack: bool,
        models: [u32; 2],
    }
    impl Backend for FakeBackend {
        fn begin(&mut self, _: &str, _: bool) -> StorageOpen {
            if self.fail_open { StorageOpen::Failed } else { StorageOpen::Opened }
        }
        fn end(&mut self) {}
        fn read_blob(&mut self, key: &str, out: &mut [u8]) -> BlobRead {
            let slot = usize::from(key == SLOT_KEYS[1]);
            match self.slots[slot] {
                None => BlobRead::Missing,
                Some(bytes) => {
                    out[..BYTES].copy_from_slice(&bytes);
                    BlobRead::Present(BYTES)
                }
            }
        }
        fn read_progress(&mut self, key: &str, out: &mut [u8], model: &mut u32) -> BlobRead {
            *model = self.models[usize::from(key == SLOT_KEYS[1])];
            self.read_blob(key, out)
        }
        fn put_bytes(&mut self, _: DurableWrite, key: &str, bytes: &[u8]) -> usize {
            let slot = usize::from(key == SLOT_KEYS[1]);
            self.slots[slot] = Some(bytes.try_into().expect("NWTR size"));
            if self.drop_ack { 0 } else { bytes.len() }
        }
        fn readback_durable(&self) -> bool {
            !self.drop_ack
        }
    }

    fn record(sequence: u32, character: u32) -> Progress {
        Progress {
            sequence,
            session_milliseconds: 0,
            counting_model: 0,
            book: 0x1122_3344_5566_7788,
            locator: Locator { spine: 0, character },
            active_milliseconds: 1000,
            forward_pages: 1,
            qualified_sessions: 1,
        }
    }

    #[test]
    fn conflicting_models_for_one_snapshot_refuse_load_and_save() {
        let slots = [record(4, 100).encode(); 2];
        let mut backend = FakeBackend { slots, models: [2, 3], ..FakeBackend::default() };
        let mut store = ProgressStore::new(&mut backend);
        assert_eq!(store.load(), Load::Ambiguous);
        assert_eq!(store.save(&mut record(4, 200), None, false), Commit::Unconfirmed);
        assert_eq!(store.attempted_sequence(), None);
        assert_eq!(backend.slots, slots);
    }

    #[test]
    fn save_reports_attempted_sequence_only_when_commit_is_entered() {
        let mut backend = FakeBackend::default();
        backend.slots[0] = record(u32::MAX, 100).encode();
        backend.fail_open = true;
        let mut store = ProgressStore::new(&mut backend);
        let mut proposed = record(u32::MAX, 200);
        assert_eq!(store.save(&mut proposed, None, false), Commit::Unconfirmed);
        assert_eq!(store.attempted_sequence(), None);

        backend.fail_open = false;
        backend.drop_ack = true;
        let mut store = ProgressStore::new(&mut backend);
        assert_eq!(store.save(&mut proposed, None, false), Commit::Unconfirmed);
        assert_eq!(store.attempted_sequence(), Some(0));
        assert_eq!(proposed.sequence, u32::MAX);

        backend.drop_ack = false;
        let mut store = ProgressStore::new(&mut backend);
        assert_eq!(store.save(&mut proposed, None, false), Commit::Saved);
        assert_eq!(store.attempted_sequence(), Some(0));
        assert_eq!(proposed.sequence, 0);
    }
}
