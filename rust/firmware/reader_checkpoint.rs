// SPDX-License-Identifier: MIT
//! Durable reader checkpoint and recovery policy. The caller supplies a
//! verified source digest and the mounted State backend; this owner never opens
//! a native handle.
use newt_core::{
    durable::{Admission, Backend, Commit, Load},
    external_progress_store::ExternalProgressStore,
    preferences::ViewSettings,
    progress::Progress,
    progress_store::PeerLocators,
    selected_book::SelectedBookStore,
    sleep_intent::{SleepResumeIntent, SleepResumeStore},
};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Outcome {
    #[default]
    Unchanged,
    Verified,
    Unconfirmed,
}

#[cfg(test)]
#[path = "reader_checkpoint_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "reader_sample_checkpoint_tests.rs"]
mod sample_tests;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct CheckpointResult {
    pub progress: Outcome,
    pub destination: Outcome,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CheckpointRestore {
    /// An explicit ordinary book open uses the newest valid progress record.
    Latest,
    /// The cold component route resolves the checkpoint named by NWBR.
    Committed,
}

#[derive(Clone, Copy)]
pub struct ReaderCheckpoint {
    acknowledged: Option<Progress>,
    acknowledged_digest: Option<[u8; 32]>,
    attempted_book: u64,
    attempted_sequence: Option<u32>,
    restore: CheckpointRestore,
    loaded: Load<()>,
    result: CheckpointResult,
    uncertain: u8,
}

impl ReaderCheckpoint {
    pub const fn new(restore: CheckpointRestore) -> Self {
        Self {
            acknowledged: None,
            acknowledged_digest: None,
            attempted_book: 0,
            attempted_sequence: None,
            restore,
            loaded: Load::Failed,
            result: CheckpointResult {
                progress: Outcome::Unchanged,
                destination: Outcome::Unchanged,
            },
            uncertain: 0,
        }
    }

    pub fn acknowledged(&self) -> Option<Progress> {
        self.acknowledged
    }

    /// Statistics must not accept another digest with the same shortened key.
    pub fn acknowledged_for(&self, digest: &[u8; 32]) -> Option<Progress> {
        self.acknowledged
            .filter(|_| self.acknowledged_digest.as_ref() == Some(digest))
    }

    /// The ROM sample has its own NVS progress namespace, with no selected-book
    /// digest. Never borrow an external acknowledgement through a short key.
    pub fn acknowledged_sample(&self, identity: u64) -> Option<Progress> {
        self.acknowledged.filter(|saved|
            self.acknowledged_digest.is_none() && saved.book == identity)
    }

    pub fn page_unconfirmed(&self) -> bool {
        self.uncertain & 1 != 0
    }

    pub fn loaded(&self) -> Load<()> {
        self.loaded
    }

    pub fn result(&self) -> CheckpointResult {
        self.result
    }

    /// A result describes this operation; acknowledgement and uncertainty
    /// survive turns which perform no save.
    pub(crate) fn begin_operation(&mut self) {
        self.result = CheckpointResult {
            progress: Outcome::Unchanged,
            destination: Outcome::Unchanged,
        };
    }

    /// A fallback can link the already verified card record without writing it.
    pub(crate) fn keep_loaded_place(&mut self, digest: &[u8; 32]) {
        if self.loaded == Load::Loaded(()) && self.acknowledged_for(digest).is_some() {
            self.observe(CheckpointResult { progress: Outcome::Verified, destination: Outcome::Unchanged });
        }
    }

    pub(crate) fn restore_uncertainty(&mut self, page: bool, destination: bool) {
        self.uncertain = u8::from(page) | (u8::from(destination) << 1);
    }

    fn note_attempted(&mut self, book: u64, sequence: u32) {
        if book == 0 {
            return;
        }
        if self.attempted_book == book
            && let Some(current) = self.attempted_sequence
            && sequence.wrapping_sub(current) >= 0x8000_0000
        {
            return;
        }
        self.attempted_book = book;
        self.attempted_sequence = Some(sequence);
    }

    pub(crate) fn restore_attempted(&mut self, book: u64, sequence: u32) {
        self.note_attempted(book, sequence);
    }

    pub(crate) fn reset_attempted(&mut self, book: u64, sequence: u32) {
        self.attempted_book = book;
        self.attempted_sequence = (book != 0).then_some(sequence);
    }

    pub fn attempted_sequence_for(&self, progress: &Progress) -> u32 {
        if progress.book != 0
            && self.attempted_book == progress.book
            && let Some(attempted) = self.attempted_sequence
            && attempted.wrapping_sub(progress.sequence) < 0x8000_0000
        {
            attempted
        } else {
            progress.sequence
        }
    }

    /// A committed selection starts its digest-specific checkpoint epoch,
    /// including commits completed after verification or storage retries.
    pub fn selection_committed<B: Backend>(&mut self, store: &mut B,
        digest: &[u8; 32], page_uncertain: bool, destination_uncertain: bool,
    ) {
        let book = u64::from_le_bytes([
            digest[0], digest[1], digest[2], digest[3],
            digest[4], digest[5], digest[6], digest[7],
        ]);
        let prior = (page_uncertain && self.attempted_book == book)
            .then_some(self.attempted_sequence)
            .flatten();
        *self = Self::new(CheckpointRestore::Latest);
        self.restore_uncertainty(page_uncertain, destination_uncertain);
        if let Some(sequence) = prior {
            self.restore_attempted(book, sequence);
        }
        self.restore(store, digest);
    }

    /// Frozen ReadingSaveNotice copy; uncertainty is never called unsaved.
    pub fn notice(&self) -> Option<&'static str> {
        (self.uncertain != 0).then_some("Save unconfirmed. Restart may use old or new page.")
    }

    pub(crate) fn observe(&mut self, result: CheckpointResult) {
        if result.progress != Outcome::Unchanged {
            self.uncertain =
                (self.uncertain & !1) | u8::from(result.progress == Outcome::Unconfirmed);
        }
        if result.destination != Outcome::Unchanged {
            self.uncertain =
                (self.uncertain & !2) | (u8::from(result.destination == Outcome::Unconfirmed) << 1);
        }
        self.result = result;
    }

    /// The frozen not-ready route performs no durable work.
    pub fn refuse(&mut self) -> CheckpointResult {
        let result = CheckpointResult {
            progress: Outcome::Unconfirmed,
            destination: Outcome::Unchanged,
        };
        self.observe(result);
        result
    }

    /// Frozen checkpointReadingCore's inactive-selection arm writes only the
    /// existing embedded ProgressStore. It does not publish an SD selection or
    /// NWBR destination, even when the caller is preparing reading sleep.
    pub fn save_sample<B: Backend>(&mut self, store: &mut B, candidate: Progress,
        progress_ready: bool,
    ) -> CheckpointResult {
        let mut result = CheckpointResult {
            progress: Outcome::Unconfirmed, destination: Outcome::Unchanged,
        };
        if progress_ready {
            let mut proposed = candidate;
            let mut progress_store = newt_core::progress_store::ProgressStore::new(store);
            let commit = progress_store.save(&mut proposed, None, false);
            let attempted = progress_store.attempted_sequence();
            if commit == Commit::Saved {
                self.acknowledged = Some(proposed);
                self.acknowledged_digest = None;
                self.reset_attempted(proposed.book, proposed.sequence);
                result.progress = Outcome::Verified;
            } else if let Some(attempted) = attempted {
                self.note_attempted(candidate.book, attempted);
            }
        }
        self.observe(result);
        result
    }

    /// Selection's shortened key is not authority: compare every digest byte.
    pub(crate) fn selection_matches<B: Backend>(store: &mut B, digest: &[u8; 32]) -> bool {
        let book = u64::from_le_bytes(digest[..8].try_into().expect("SHA prefix"));
        matches!(SelectedBookStore::new(store).load_book(book),
            Load::Loaded(selected) if selected.digest == *digest)
    }

    pub(crate) fn store_destination<B: Backend>(store: &mut B, intent: SleepResumeIntent) -> bool {
        SleepResumeStore::new(store).save(intent) == Commit::Saved
            || (store.readback_durable()
                && SleepResumeStore::new(store).load() == Load::Loaded(intent))
    }

    /// Exit destinations follow the statistics fold. An unacknowledged reading
    /// checkpoint cannot replace the old intent. Home is an explicit tombstone.
    pub fn publish_destination<B: Backend>(
        &mut self,
        store: &mut B,
        digest: &[u8; 32],
        settings: ViewSettings,
        reading: bool,
        anchor: bool,
        source_verified: bool,
    ) -> CheckpointResult {
        if !source_verified {
            return self.result;
        }
        let intent = if reading {
            let Some(saved) = self.acknowledged_for(digest) else {
                return self.result;
            };
            if self.result.progress != Outcome::Verified || !Self::selection_matches(store, digest)
            {
                return self.result;
            }
            SleepResumeIntent::reading(&saved, settings.packed(), anchor)
        } else {
            SleepResumeIntent::default()
        };
        self.commit_destination(store, intent)
    }

    /// Index recovery can link the previous verified place after a failed
    /// save. Preserve any reading destination already on the card.
    pub(crate) fn publish_index_reopen_destination<B: Backend>(
        &mut self, store: &mut B, digest: &[u8; 32], settings: ViewSettings,
    ) -> CheckpointResult {
        let Some(saved) = self.acknowledged_for(digest) else { return self.result; };
        if !matches!(SleepResumeStore::new(store).load(),
            Load::Empty | Load::Loaded(SleepResumeIntent { book: 0, .. }))
            || !Self::selection_matches(store, digest)
        {
            return self.result;
        }
        self.commit_destination(store, SleepResumeIntent::reading(&saved, settings.packed(), true))
    }

    fn commit_destination<B: Backend>(&mut self, store: &mut B, intent: SleepResumeIntent) -> CheckpointResult {
        // checkpointSleepDestination makes one bounded retry of the same
        // intended value. Readable unsynced SD bytes are never confirmation.
        let confirmed =
            Self::store_destination(store, intent) || Self::store_destination(store, intent);
        let result = CheckpointResult {
            progress: self.result.progress,
            destination: if confirmed {
                Outcome::Verified
            } else {
                Outcome::Unconfirmed
            },
        };
        self.observe(result);
        result
    }

    /// Source verification precedes this call. A failed read never applies
    /// caller/RTC progress or replaces the previously acknowledged value.
    pub fn restore<B: Backend>(&mut self, store: &mut B, digest: &[u8; 32]) -> Progress {
        let book = u64::from_le_bytes(digest[..8].try_into().expect("SHA prefix"));
        let initial = Progress {
            book,
            ..Progress::default()
        };
        if book == 0 || !Self::selection_matches(store, digest) {
            self.loaded = Load::Failed;
            return initial;
        }
        let mut restored = initial;
        self.loaded = ExternalProgressStore::new(store, Some(digest)).load(&mut restored);
        // A validated selection with no progress has a known zero base. Failed
        // reads cannot manufacture an acknowledgement from caller/RTC data.
        if self.loaded == Load::Empty {
            self.acknowledged = Some(initial);
            self.acknowledged_digest = Some(*digest);
            if self.attempted_book != book || !self.page_unconfirmed() {
                self.reset_attempted(book, 0);
            }
        }
        if self.loaded != Load::Loaded(()) {
            return initial;
        }
        if self.restore == CheckpointRestore::Committed {
            let intent = match SleepResumeStore::new(store).load() {
                Load::Loaded(intent) if intent.book == book => intent,
                Load::Loaded(_) | Load::Empty => {
                    self.loaded = Load::Empty;
                    return initial;
                }
                _ => {
                    self.loaded = Load::Failed;
                    return initial;
                }
            };
            self.loaded = ExternalProgressStore::new(store, Some(digest))
                .load_checkpoint(&mut restored, intent.checkpoint);
            if self.loaded != Load::Loaded(()) {
                return initial;
            }
        }
        self.remember_loaded(digest, restored);
        restored
    }

    pub(crate) fn remember_loaded(&mut self, digest: &[u8; 32], progress: Progress) {
        self.loaded = Load::Loaded(());
        self.acknowledged = Some(progress);
        self.acknowledged_digest = Some(*digest);
        if self.attempted_book == progress.book && self.page_unconfirmed() {
            self.note_attempted(progress.book, progress.sequence);
        } else {
            self.reset_attempted(progress.book, progress.sequence);
        }
    }

    /// Frozen authority -> protected peer -> strict progress commit ordering.
    /// Destination publication follows verified progress and has its own result.
    pub fn save<B: Backend>(
        &mut self,
        store: &mut B,
        digest: &[u8; 32],
        candidate: Progress,
        settings: ViewSettings,
        commit_reading: bool,
        accepted_open: bool,
    ) -> CheckpointResult {
        self.save_with_peers(store, digest, candidate, settings, commit_reading, accepted_open, None)
    }

    /// The caller may capture the SAME peers resolved by this progress commit;
    /// no second transaction or load is introduced for derived identity work.
    pub fn save_with_peers<B: Backend>(
        &mut self,
        store: &mut B,
        digest: &[u8; 32],
        candidate: Progress,
        settings: ViewSettings,
        commit_reading: bool,
        accepted_open: bool,
        peers: Option<&mut PeerLocators>,
    ) -> CheckpointResult {
        self.save_admitted(store, digest, candidate, settings, commit_reading,
            accepted_open, peers, None)
    }

    /// Idle cancellation stops before the first durable mutation, then the
    /// same admitted transaction finishes atomically despite later input.
    pub fn save_admitted<B: Backend>(
        &mut self, store: &mut B, digest: &[u8; 32], candidate: Progress,
        settings: ViewSettings, commit_reading: bool, accepted_open: bool,
        peers: Option<&mut PeerLocators>, mut admission: Option<&mut Admission<'_>>,
    ) -> CheckpointResult {
        let deferred = |admission: &mut Option<&mut Admission<'_>>| {
            admission.as_deref_mut().is_some_and(|admission| {
                if admission.ready() { false } else { admission.deferred = true; true }
            })
        };
        if deferred(&mut admission) { return CheckpointResult::default(); }
        let mut result = CheckpointResult {
            progress: Outcome::Unconfirmed,
            destination: Outcome::Unchanged,
        };
        // Frozen checkpointReadingCore's progressReady guard precedes every
        // transaction. A failed restore is not a known empty checkpoint.
        if !matches!(self.loaded, Load::Loaded(()) | Load::Empty) {
            self.observe(result);
            return result;
        }
        let book = u64::from_le_bytes(digest[..8].try_into().expect("SHA prefix"));
        let protected = (|| {
            let authority = SleepResumeStore::new(store).load();
            if book == 0 || candidate.book != book
                || !matches!(authority, Load::Loaded(_) | Load::Empty)
                || !Self::selection_matches(store, digest) { return None; }
            let mut protected = match authority {
                Load::Loaded(intent) if intent.book == book => Some(intent.checkpoint),
                _ => None,
            };
            if let Some(checkpoint) = protected {
                let mut previous = candidate;
                match ExternalProgressStore::new(store, Some(digest)).load_checkpoint(&mut previous, checkpoint) {
                    Load::Loaded(()) => {}
                    Load::Empty if accepted_open => protected = None,
                    _ => return None,
                }
            }
            Some(protected)
        })();
        // A failed read is still preparation: newly arrived input wins until
        // enter, before any notice or recovery is published.
        if deferred(&mut admission) { return CheckpointResult::default(); }
        let Some(protected) = protected else { self.observe(result); return result; };
        let mut proposed = candidate;
        let mut progress_store = ExternalProgressStore::new(store, Some(digest));
        let commit = progress_store.save(
            &mut proposed,
            peers,
            protected,
            true,
            admission.as_deref_mut(),
        );
        let attempted = progress_store.attempted_sequence();
        if commit != Commit::Saved {
            if admission.as_ref().is_some_and(|admission| admission.deferred) {
                return CheckpointResult::default();
            }
            if let Some(attempted) = attempted {
                self.note_attempted(candidate.book, attempted);
            }
            self.observe(result);
            return result;
        }
        // The durable store may stamp sequence; runtime session time stays live.
        self.acknowledged = Some(proposed);
        self.acknowledged_digest = Some(*digest);
        self.reset_attempted(proposed.book, proposed.sequence);
        result.progress = Outcome::Verified;
        if commit_reading {
            let intent = SleepResumeIntent::reading(&proposed, settings.packed(), false);
            let confirmed = Self::store_destination(store, intent);
            result.destination = if confirmed {
                Outcome::Verified
            } else {
                Outcome::Unconfirmed
            };
        }
        self.observe(result);
        result
    }
}
