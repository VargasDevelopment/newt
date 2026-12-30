//! Generic two-slot durable record commits and validated loads.
//! Fixed scratch is local to each operation. A backend write acknowledgement
//! means its durability barrier succeeded; readable bytes alone are not proof.
use crate::wire::{fnv1a, get32, put32};
use core::marker::PhantomData;

pub const SLOT_KEYS: [&str; 2] = ["slot0", "slot1"];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StorageOpen {
    Opened,
    Missing,
    Failed,
    Damaged,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BlobRead {
    Present(usize),
    Missing,
    Failed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[must_use]
pub enum Commit {
    Saved,
    Unconfirmed,
}

/// Only commit_bytes can create the capability used to write through Backend.
/// Its private field prevents external code from constructing a raw-write token.
///
/// ```compile_fail
/// use newt_core::durable::DurableWrite;
/// let raw_write = DurableWrite(());
/// ```
pub struct DurableWrite(());

pub trait Backend {
    fn begin(&mut self, namespace: &str, readonly: bool) -> StorageOpen;
    /// ProgressStore lends its sole two-slot snapshot for this call only.
    /// Some metadata means these exact buffers were filled during begin;
    /// None requests ordinary reads. A failed/missing open owns no session.
    fn begin_progress(
        &mut self,
        namespace: &str,
        readonly: bool,
        _slots: &mut [[u8; crate::progress::BYTES]; 2],
        _models: &mut [u32; 2],
    ) -> (StorageOpen, Option<[BlobRead; 2]>) {
        (self.begin(namespace, readonly), None)
    }
    /// Exact intended bytes are borrowed only during verification, never retained.
    fn readback_bytes(&mut self, key: &str, expected: &[u8], output: &mut [u8]) -> BlobRead {
        let _ = expected;
        self.read_blob(key, output)
    }
    fn end(&mut self);
    fn read_blob(&mut self, key: &str, output: &mut [u8]) -> BlobRead;
    /// Reads the model from the physical copy that supplied the payload.
    fn read_progress(&mut self, key: &str, output: &mut [u8], model: &mut u32) -> BlobRead {
        *model = 0;
        self.read_blob(key, output)
    }
    fn progress_write_model(&self) -> u32 { 0 }
    fn put_bytes(&mut self, permit: DurableWrite, key: &str, bytes: &[u8]) -> usize;
    /// True only if every currently readable byte is durable, not cached after
    /// a failed sync. There is deliberately no optimistic default.
    fn readback_durable(&self) -> bool;
}

pub fn commit_bytes<B: Backend + ?Sized>(
    store: &mut B,
    key: &str,
    bytes: &[u8],
    readback: &mut [u8],
) -> Commit {
    if readback.len() != bytes.len() {
        return Commit::Unconfirmed;
    }
    for _ in 0..2 {
        if store.put_bytes(DurableWrite(()), key, bytes) == bytes.len()
            && store.readback_bytes(key, bytes, readback) == BlobRead::Present(bytes.len())
            && readback == bytes
        {
            return Commit::Saved;
        }
        if store.readback_durable() {
            break;
        }
    }
    Commit::Unconfirmed
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Load<V> {
    Loaded(V),
    Empty,
    /// Recognised records were read, but failed validation.
    Corrupt,
    Ambiguous,
    /// The store or record could not be safely read.
    Failed,
}

/// A replacement may rely on a proven miss, but must preserve an unreadable record.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecordReadError {
    MissingOrInvalid,
    Unreadable,
}

pub trait Codec<const N: usize> {
    type Value: Copy;
    const NAMESPACE: &'static str;
    const REPLACE_DAMAGED: bool = false;
    const IGNORE_UNKNOWN: bool = false;
    fn known(bytes: &[u8]) -> bool;
    fn decode(bytes: &[u8]) -> Option<Self::Value>;
    fn encode(value: Self::Value, sequence: u32, bytes: &mut [u8; N]) -> bool;
    fn valid(bytes: &[u8]) -> bool {
        Self::decode(bytes).is_some()
    }
}

/// The save attempt cannot be cancelled once it entered durable work.
pub struct Admission<'a> {
    pub quiet: Option<&'a mut dyn FnMut() -> bool>,
    pub entered: bool,
    pub deferred: bool,
}

impl Admission<'_> {
    pub fn ready(&mut self) -> bool {
        self.entered || self.quiet.as_mut().is_none_or(|quiet| quiet())
    }
    pub fn enter(&mut self) -> bool {
        if !self.ready() {
            self.deferred = true;
            return false;
        }
        self.entered = true;
        true
    }
}

pub(crate) struct Transaction<'a, B: Backend>(pub(crate) &'a mut B);
impl<B: Backend> Drop for Transaction<'_, B> {
    fn drop(&mut self) {
        self.0.end();
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Choice {
    Empty,
    Slot(usize),
    Ambiguous,
}

/// Choose between valid records. Compare exact bytes only on a tied sequence.
pub fn choose_slot(sequence: [Option<u32>; 2], equal: impl FnOnce() -> bool) -> Choice {
    match sequence {
        [None, None] => Choice::Empty,
        [Some(_), None] => Choice::Slot(0),
        [None, Some(_)] => Choice::Slot(1),
        [Some(first), Some(second)] => {
            let delta = first.wrapping_sub(second);
            if delta == 0x8000_0000 || (delta == 0 && !equal()) {
                Choice::Ambiguous
            } else {
                Choice::Slot(usize::from(delta >= 0x8000_0000))
            }
        }
    }
}

struct Slots<const N: usize> {
    bytes: [[u8; N]; 2],
    valid: [bool; 2],
    present: bool,
    invalid: bool,
}

impl<const N: usize> Slots<N> {
    #[cfg(feature = "hub")]
    const EMPTY: Self = Self {
        bytes: [[0; N]; 2],
        valid: [false; 2],
        present: false,
        invalid: false,
    };

    fn read<B: Backend, C: Codec<N>>(store: &mut B) -> Option<Self> {
        let mut slots = Self {
            bytes: [[0; N]; 2],
            valid: [false; 2],
            present: false,
            invalid: false,
        };
        for (i, key) in SLOT_KEYS.iter().enumerate() {
            match store.read_blob(key, &mut slots.bytes[i]) {
                BlobRead::Failed => return None,
                BlobRead::Missing => {}
                BlobRead::Present(observed) => {
                    // A reported extent beyond capacity is unknown, never a
                    // reason to slice beyond the caller-owned buffer.
                    if observed > N || !C::known(&slots.bytes[i][..observed]) {
                        if C::IGNORE_UNKNOWN { continue; }
                        return None;
                    }
                    slots.present = true;
                    slots.valid[i] = C::decode(&slots.bytes[i][..observed]).is_some();
                    slots.invalid |= !slots.valid[i];
                }
            }
        }
        Some(slots)
    }

    #[cfg(feature = "hub")]
    fn read_into<B: Backend, C: Codec<N>>(&mut self, store: &mut B) -> bool {
        self.read_into_inner::<B, C, false>(store).is_some()
    }

    #[cfg(feature = "hub")]
    fn read_into_allowing_unknown<B: Backend, C: Codec<N>>(
        &mut self,
        store: &mut B,
    ) -> Option<[bool; 2]> {
        self.read_into_inner::<B, C, true>(store)
    }

    #[cfg(feature = "hub")]
    fn read_into_inner<B: Backend, C: Codec<N>, const ALLOW_UNKNOWN: bool>(
        &mut self,
        store: &mut B,
    ) -> Option<[bool; 2]> {
        let mut unknown = [false; 2];
        for (i, key) in SLOT_KEYS.iter().enumerate() {
            match store.read_blob(key, &mut self.bytes[i]) {
                BlobRead::Failed => return None,
                BlobRead::Missing => {}
                BlobRead::Present(observed) => {
                    // A reported extent beyond capacity is unknown, never a
                    // reason to slice beyond the caller-owned buffer.
                    if observed > N || !C::known(&self.bytes[i][..observed]) {
                        if C::IGNORE_UNKNOWN {
                            continue;
                        }
                        if observed > N || !ALLOW_UNKNOWN {
                            return None;
                        }
                        self.present = true;
                        unknown[i] = true;
                        self.invalid = true;
                    } else {
                        self.present = true;
                        self.valid[i] = C::valid(&self.bytes[i][..observed]);
                        self.invalid |= !self.valid[i];
                    }
                }
            }
        }
        Some(unknown)
    }

    fn choose(&self) -> Choice {
        match self.valid {
            [false, false] => Choice::Empty,
            [true, false] => Choice::Slot(0),
            [false, true] => Choice::Slot(1),
            [true, true] => {
                let delta = get32(&self.bytes[0], 8).wrapping_sub(get32(&self.bytes[1], 8));
                if delta == 0x8000_0000 || (delta == 0 && self.bytes[0] != self.bytes[1]) {
                    Choice::Ambiguous
                } else {
                    Choice::Slot(usize::from(delta >= 0x8000_0000))
                }
            }
        }
    }

    #[cfg(feature = "hub")]
    fn selected<C: Codec<N>>(&self) -> Result<Option<usize>, Commit> {
        match self.choose() {
            Choice::Ambiguous => Err(Commit::Unconfirmed),
            Choice::Empty if self.present && !C::REPLACE_DAMAGED => Err(Commit::Unconfirmed),
            Choice::Empty => Ok(None),
            Choice::Slot(i) => Ok(Some(i)),
        }
    }
}

/// Pick the first slot to overwrite when at least one slot holds a newer
/// version, and stamp past the kept newer slot's sequence at offset 8 (part of
/// the frozen record envelope) with u32 wraparound.
#[cfg(feature = "hub")]
fn unknown_write_plan<const N: usize>(slots: &Slots<N>, unknown: [bool; 2]) -> (usize, u32) {
    let target = if unknown[0] && unknown[1] {
        let seq = [Some(get32(&slots.bytes[0], 8)), Some(get32(&slots.bytes[1], 8))];
        usize::from(!matches!(choose_slot(seq, || true), Choice::Slot(1)))
    } else {
        usize::from(unknown[0])
    };
    (target, get32(&slots.bytes[1 - target], 8).wrapping_add(1))
}

#[cfg(feature = "hub")]
fn target_slot(selected: Option<usize>) -> usize {
    usize::from(selected == Some(0))
}

#[cfg(feature = "hub")]
fn prepare<const N: usize>(
    encoded: &mut [u8; N],
    selected: Option<&[u8; N]>,
    may_keep: bool,
    durable: impl FnOnce() -> bool,
) -> bool {
    let sequence = selected.map_or(1, |bytes| get32(bytes, 8));
    stamp(encoded, sequence);
    if selected == Some(encoded) && may_keep && durable() {
        return false;
    }
    if selected.is_some() {
        stamp(encoded, sequence.wrapping_add(1));
    }
    true
}

fn stamp<const N: usize>(bytes: &mut [u8; N], sequence: u32) {
    put32(bytes, 8, sequence);
    let checksum = fnv1a(&bytes[..N - 4]);
    put32(bytes, N - 4, checksum);
}

/// Observed state of both A/B slots inside a single read-write transaction.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SlotSnapshot<V> {
    pub current: Option<V>,
    pub present: bool,
    /// True only when both A/B slots are valid, non-ambiguous, decode to `current`,
    /// and the backend reports durable readback.
    pub both_match_durable: bool,
    /// Sequence number of the selected newest valid slot, if any.
    pub selected_sequence: Option<u32>,
}

pub struct RecordStore<'a, B: Backend, C: Codec<N>, const N: usize, const ALLOW_TORN: bool = true> {
    backend: &'a mut B,
    codec: PhantomData<C>,
}

impl<'a, B: Backend, C: Codec<N>, const N: usize, const ALLOW_TORN: bool>
    RecordStore<'a, B, C, N, ALLOW_TORN>
{
    pub fn new(backend: &'a mut B) -> Self {
        const {
            assert!(
                N >= 16,
                "durable records require header, generation and checksum"
            );
        }
        Self {
            backend,
            codec: PhantomData,
        }
    }

    pub fn load(&mut self) -> Load<C::Value> {
        match self.backend.begin(C::NAMESPACE, true) {
            StorageOpen::Missing => return Load::Empty,
            StorageOpen::Opened => {}
            _ => return Load::Failed,
        }
        let slots = {
            let transaction = Transaction(self.backend);
            let Some(slots) = Slots::<N>::read::<B, C>(transaction.0) else {
                return Load::Failed;
            };
            slots
        };
        if !ALLOW_TORN && slots.invalid {
            return Load::Corrupt;
        }
        match slots.choose() {
            Choice::Ambiguous => Load::Ambiguous,
            Choice::Empty => {
                if slots.present {
                    Load::Corrupt
                } else {
                    Load::Empty
                }
            }
            Choice::Slot(index) => {
                C::decode(&slots.bytes[index]).map_or(Load::Corrupt, Load::Loaded)
            }
        }
    }

    pub fn load_matching(
        &mut self,
        mut matches: impl FnMut(C::Value) -> bool,
        mut same: impl FnMut(C::Value, C::Value) -> bool,
    ) -> Load<C::Value> {
        match self.backend.begin(C::NAMESPACE, true) {
            StorageOpen::Missing => return Load::Empty,
            StorageOpen::Opened => {}
            _ => return Load::Failed,
        }
        let slots = {
            let transaction = Transaction(self.backend);
            let Some(slots) = Slots::<N>::read::<B, C>(transaction.0) else {
                return Load::Failed;
            };
            slots
        };
        if !ALLOW_TORN && slots.invalid {
            return Load::Corrupt;
        }
        let newest = slots.choose();
        if newest == Choice::Ambiguous {
            return Load::Ambiguous;
        }
        let mut found = None;
        for i in 0..2 {
            let Some(candidate) = slots.valid[i].then(|| C::decode(&slots.bytes[i])).flatten()
            else {
                continue;
            };
            if !matches(candidate) {
                continue;
            }
            if found.is_some_and(|chosen| !same(chosen, candidate)) {
                return Load::Ambiguous;
            }
            if found.is_none() || newest == Choice::Slot(i) {
                found = Some(candidate);
            }
        }
        found.map_or_else(
            || {
                if newest != Choice::Empty || !slots.present {
                    Load::Empty
                } else {
                    Load::Corrupt
                }
            },
            Load::Loaded,
        )
    }

    pub fn save(&mut self, value: C::Value) -> Commit {
        self.save_inner(value, None)
    }

    pub fn save_admitted(&mut self, value: C::Value, admission: &mut Admission<'_>) -> Commit {
        self.save_inner(value, Some(admission))
    }

    /// Save `value` only if `allow(snapshot)` returns true inside the single
    /// read-write transaction before any write occurs.
    pub fn save_if(
        &mut self,
        value: C::Value,
        allow: impl FnOnce(SlotSnapshot<C::Value>) -> bool,
    ) -> Commit
    where
        C::Value: PartialEq,
    {
        let mut encoded = [0; N];
        if !C::encode(value, 0, &mut encoded)
            || self.backend.begin(C::NAMESPACE, false) != StorageOpen::Opened
        {
            return Commit::Unconfirmed;
        }
        let transaction = Transaction(self.backend);
        let Some(mut slots) = Slots::<N>::read::<B, C>(transaction.0) else {
            return Commit::Unconfirmed;
        };
        let selected = match slots.choose() {
            Choice::Ambiguous => return Commit::Unconfirmed,
            Choice::Empty if slots.present && !C::REPLACE_DAMAGED => return Commit::Unconfirmed,
            Choice::Empty => None,
            Choice::Slot(i) => Some(i),
        };
        let current = selected.and_then(|i| C::decode(&slots.bytes[i]));
        let selected_sequence = selected.map(|i| get32(&slots.bytes[i], 8));
        let both_match_durable = current.is_some()
            && slots.valid[0]
            && slots.valid[1]
            && transaction.0.readback_durable()
            && C::decode(&slots.bytes[0]) == current
            && C::decode(&slots.bytes[1]) == current;
        if !allow(SlotSnapshot {
            current,
            present: slots.present,
            both_match_durable,
            selected_sequence,
        }) {
            return Commit::Unconfirmed;
        }
        let sequence = selected.map_or(1, |i| get32(&slots.bytes[i], 8));
        stamp(&mut encoded, sequence);
        if selected.is_some_and(|i| encoded == slots.bytes[i])
            && (ALLOW_TORN || !slots.invalid)
            && transaction.0.readback_durable()
        {
            return Commit::Saved;
        }
        if selected.is_some() {
            stamp(&mut encoded, sequence.wrapping_add(1));
        }
        let target = if selected == Some(0) { 1 } else { 0 };
        commit_bytes(
            transaction.0,
            SLOT_KEYS[target],
            &encoded,
            &mut slots.bytes[target],
        )
    }

    /// Write `value` to one A/B slot and mirror it to the peer slot before
    /// confirming `Commit::Saved`, so a damaged newest slot cannot revive an
    /// older value. Skips writes only when both slots already durably match.
    pub fn save_mirrored(&mut self, value: C::Value) -> Commit
    where
        C::Value: PartialEq,
    {
        self.save_mirrored_if(value, |_| true)
    }

    /// Mirrored variant of `save_if`: validates `allow(snapshot)` inside the
    /// single read-write transaction before writing either A/B slot.
    pub fn save_mirrored_if(
        &mut self,
        value: C::Value,
        allow: impl FnOnce(SlotSnapshot<C::Value>) -> bool,
    ) -> Commit
    where
        C::Value: PartialEq,
    {
        let mut encoded = [0; N];
        if !C::encode(value, 0, &mut encoded)
            || self.backend.begin(C::NAMESPACE, false) != StorageOpen::Opened
        {
            return Commit::Unconfirmed;
        }
        let transaction = Transaction(self.backend);
        let Some(mut slots) = Slots::<N>::read::<B, C>(transaction.0) else {
            return Commit::Unconfirmed;
        };
        let selected = match slots.choose() {
            Choice::Ambiguous => return Commit::Unconfirmed,
            Choice::Empty if slots.present && !C::REPLACE_DAMAGED => return Commit::Unconfirmed,
            Choice::Empty => None,
            Choice::Slot(i) => Some(i),
        };
        let current = selected.and_then(|i| C::decode(&slots.bytes[i]));
        let selected_sequence = selected.map(|i| get32(&slots.bytes[i], 8));
        let durable_before = transaction.0.readback_durable();
        let both_match_durable = current.is_some()
            && slots.valid[0]
            && slots.valid[1]
            && durable_before
            && C::decode(&slots.bytes[0]) == current
            && C::decode(&slots.bytes[1]) == current;
        if !allow(SlotSnapshot {
            current,
            present: slots.present,
            both_match_durable,
            selected_sequence,
        }) {
            return Commit::Unconfirmed;
        }
        let mut matches = [false; 2];
        for i in 0..2 {
            if slots.valid[i] {
                stamp(&mut encoded, get32(&slots.bytes[i], 8));
                matches[i] = encoded == slots.bytes[i];
            }
        }
        if matches[0] && matches[1] && durable_before {
            return Commit::Saved;
        }
        let (first_target, first_seq, mirror_target) = match selected {
            Some(s) => (
                1 - s,
                get32(&slots.bytes[s], 8).wrapping_add(1),
                (!(matches[s] && durable_before)).then_some(s),
            ),
            None => (0, 1, Some(1)),
        };
        stamp(&mut encoded, first_seq);
        let saved = commit_bytes(
            transaction.0,
            SLOT_KEYS[first_target],
            &encoded,
            &mut slots.bytes[first_target],
        );
        if saved != Commit::Saved {
            return saved;
        }
        let Some(second_target) = mirror_target else {
            return Commit::Saved;
        };
        stamp(&mut encoded, first_seq.wrapping_add(1));
        commit_bytes(
            transaction.0,
            SLOT_KEYS[second_target],
            &encoded,
            &mut slots.bytes[second_target],
        )
    }

    /// True only when both durable A/B slots are intact, non-ambiguous, and
    /// decode to `expected`, and the backend reports durable readback.
    pub fn load_both_match(&mut self, expected: C::Value) -> bool
    where
        C::Value: PartialEq,
    {
        self.load_both_match_sequence(expected).is_some()
    }

    /// Returns the newest sequence number when both durable A/B slots are intact,
    /// non-ambiguous, decode to `expected`, and the backend reports durable readback.
    pub fn load_both_match_sequence(&mut self, expected: C::Value) -> Option<u32>
    where
        C::Value: PartialEq,
    {
        if self.backend.begin(C::NAMESPACE, true) != StorageOpen::Opened {
            return None;
        }
        let (slots, durable) = {
            let transaction = Transaction(self.backend);
            let slots = Slots::<N>::read::<B, C>(transaction.0)?;
            (slots, transaction.0.readback_durable())
        };
        if !durable || !slots.valid[0] || !slots.valid[1] {
            return None;
        }
        let Choice::Slot(selected) = slots.choose() else {
            return None;
        };
        if C::decode(&slots.bytes[0]) == Some(expected)
            && C::decode(&slots.bytes[1]) == Some(expected)
        {
            Some(get32(&slots.bytes[selected], 8))
        } else {
            None
        }
    }

    fn save_inner(&mut self, value: C::Value, admission: Option<&mut Admission<'_>>) -> Commit {
        let mut encoded = [0; N];
        if !C::encode(value, 0, &mut encoded)
            || admission.is_some_and(|gate| !gate.enter())
            || self.backend.begin(C::NAMESPACE, false) != StorageOpen::Opened
        {
            return Commit::Unconfirmed;
        }
        let transaction = Transaction(self.backend);
        let Some(mut slots) = Slots::<N>::read::<B, C>(transaction.0) else {
            return Commit::Unconfirmed;
        };
        let selected = match slots.choose() {
            Choice::Ambiguous => return Commit::Unconfirmed,
            Choice::Empty if slots.present && !C::REPLACE_DAMAGED => return Commit::Unconfirmed,
            Choice::Empty => None,
            Choice::Slot(i) => Some(i),
        };
        let sequence = selected.map_or(1, |i| get32(&slots.bytes[i], 8));
        stamp(&mut encoded, sequence);
        if selected.is_some_and(|i| encoded == slots.bytes[i])
            && (ALLOW_TORN || !slots.invalid)
            && transaction.0.readback_durable()
        {
            return Commit::Saved;
        }
        if selected.is_some() {
            stamp(&mut encoded, sequence.wrapping_add(1));
        }
        let target = if selected == Some(0) { 1 } else { 0 };
        commit_bytes(
            transaction.0,
            SLOT_KEYS[target],
            &encoded,
            &mut slots.bytes[target],
        )
    }

    /// Save a prevalidated value using only the two slot buffers. The encoder
    /// must fill the whole record as Codec::encode would at sequence zero.
    #[cfg(feature = "hub")]
    pub fn save_encoded(&mut self, encode: impl FnOnce(&mut [u8; N])) -> Commit {
        self.save_encoded_inner(|_, out, _| { encode(out); true }, false, false)
    }

    /// Confirm the new record in both slots. A cut during the mirror
    /// preserves the first confirmed copy.
    #[cfg(feature = "hub")]
    pub fn save_encoded_mirrored(&mut self, encode: impl FnOnce(&mut [u8; N])) -> Commit {
        self.save_encoded_inner(|_, out, _| { encode(out); true }, true, false)
    }

    /// Confirm the new record in both slots, replacing unknown (newer-format) slots too, but none
    /// over N bytes: that is Unconfirmed, with nothing written. Writes any non-unknown slot first
    /// so a cut cannot revive an older valid slot before the newer one is replaced.
    #[cfg(feature = "hub")]
    pub fn save_encoded_replace_mirrored(&mut self, encode: impl FnOnce(&mut [u8; N])) -> Commit {
        self.save_encoded_inner(|_, out, _| { encode(out); true }, true, true)
    }

    /// Save a prevalidated value after inspecting the active slot inside the
    /// same transaction. Returning `false` refuses with nothing written; setting
    /// `*mirror = true` promotes the transaction to a mirrored write.
    #[cfg(feature = "hub")]
    pub fn save_encoded_checked(
        &mut self,
        encode: impl FnOnce(Option<&[u8; N]>, &mut [u8; N], &mut bool) -> bool,
    ) -> Commit {
        self.save_encoded_inner(encode, false, false)
    }

    /// Mirrored variant of `save_encoded_checked`.
    #[cfg(feature = "hub")]
    pub fn save_encoded_mirrored_checked(
        &mut self,
        encode: impl FnOnce(Option<&[u8; N]>, &mut [u8; N], &mut bool) -> bool,
    ) -> Commit {
        self.save_encoded_inner(encode, true, false)
    }

    /// Mirrored replace-unknown variant of `save_encoded_checked`.
    #[cfg(feature = "hub")]
    pub fn save_encoded_replace_mirrored_checked(
        &mut self,
        encode: impl FnOnce(Option<&[u8; N]>, &mut [u8; N], &mut bool) -> bool,
    ) -> Commit {
        self.save_encoded_inner(encode, true, true)
    }

    #[cfg(feature = "hub")]
    fn save_encoded_inner(
        &mut self,
        encode: impl FnOnce(Option<&[u8; N]>, &mut [u8; N], &mut bool) -> bool,
        mirror: bool,
        replace_unknown: bool,
    ) -> Commit {
        if self.backend.begin(C::NAMESPACE, false) != StorageOpen::Opened {
            return Commit::Unconfirmed;
        }
        Self::save_encoded_opened(Transaction(self.backend), encode, mirror, replace_unknown)
    }

    // A writable open can create and sync the journal. Keep that work above
    // the frame that holds both slots.
    #[cfg(feature = "hub")]
    #[inline(never)]
    fn save_encoded_opened(
        transaction: Transaction<'_, B>,
        encode: impl FnOnce(Option<&[u8; N]>, &mut [u8; N], &mut bool) -> bool,
        mut mirror: bool,
        replace_unknown: bool,
    ) -> Commit {
        let mut slots = Slots::<N>::EMPTY;
        let unknown = if replace_unknown {
            let Some(unknown) = slots.read_into_allowing_unknown::<B, C>(transaction.0) else {
                return Commit::Unconfirmed;
            };
            unknown
        } else {
            if !slots.read_into::<B, C>(transaction.0) {
                return Commit::Unconfirmed;
            }
            [false; 2]
        };
        let (target, selected, override_seq) = if unknown[0] || unknown[1] {
            let (target, seq) = unknown_write_plan(&slots, unknown);
            (target, None, Some(seq))
        } else {
            let Ok(selected) = slots.selected::<C>() else {
                return Commit::Unconfirmed;
            };
            (target_slot(selected), selected, None)
        };
        let [first, second] = &mut slots.bytes;
        let (encoded, readback) = if target == 0 { (first, second) } else { (second, first) };
        if !encode(selected.map(|_| &*readback), encoded, &mut mirror) {
            return Commit::Unconfirmed;
        }
        if let Some(seq) = override_seq {
            stamp(encoded, seq);
        } else if !prepare(
            encoded,
            selected.map(|_| &*readback),
            !mirror && (ALLOW_TORN || !slots.invalid),
            || transaction.0.readback_durable(),
        ) {
            return Commit::Saved;
        }
        // The selected copy stays on disk while its scratch verifies the write.
        let saved = commit_bytes(transaction.0, SLOT_KEYS[target], encoded, readback);
        if !mirror || saved != Commit::Saved {
            return saved;
        }
        let sequence = get32(encoded, 8).wrapping_add(1);
        stamp(encoded, sequence);
        commit_bytes(transaction.0, SLOT_KEYS[1 - target], encoded, readback)
    }

    pub fn save_protected(&mut self, value: C::Value, protected: C::Value) -> Commit {
        let mut encoded = [0; N];
        let mut protected_bytes = [0; N];
        if !C::encode(value, 0, &mut encoded)
            || !C::encode(protected, 0, &mut protected_bytes)
            || self.backend.begin(C::NAMESPACE, false) != StorageOpen::Opened
        {
            return Commit::Unconfirmed;
        }
        let transaction = Transaction(self.backend);
        let Some(mut slots) = Slots::<N>::read::<B, C>(transaction.0) else {
            return Commit::Unconfirmed;
        };
        let Choice::Slot(newest) = slots.choose() else {
            return Commit::Unconfirmed;
        };
        let mut protected_slot = None;
        for i in 0..2 {
            if !slots.valid[i] {
                continue;
            }
            stamp(&mut protected_bytes, get32(&slots.bytes[i], 8));
            if protected_bytes == slots.bytes[i] && (protected_slot.is_none() || i == newest) {
                protected_slot = Some(i);
            }
        }
        let Some(kept) = protected_slot else {
            return Commit::Unconfirmed;
        };
        let sequence = get32(&slots.bytes[newest], 8);
        stamp(&mut encoded, sequence);
        if encoded == slots.bytes[newest] && transaction.0.readback_durable() {
            return Commit::Saved;
        }
        stamp(&mut encoded, sequence.wrapping_add(1));
        let target = 1 - kept;
        commit_bytes(
            transaction.0,
            SLOT_KEYS[target],
            &encoded,
            &mut slots.bytes[target],
        )
    }
}

pub(crate) fn scalar_known(bytes: &[u8], magic: u32) -> bool {
    bytes.len() == 20 && get32(bytes, 0) == magic && get32(bytes, 4) == 1
}

// Keep one copy of the scalar record validation in the firmware image.
#[inline(never)]
pub(crate) fn scalar_decode(bytes: &[u8], magic: u32, max: u32) -> Option<u32> {
    if !scalar_known(bytes, magic) || get32(bytes, 16) != fnv1a(&bytes[..16]) {
        return None;
    }
    let value = get32(bytes, 12);
    (value <= max).then_some(value)
}

#[inline(never)]
pub(crate) fn scalar_encode(bytes: &mut [u8; 20], magic: u32, max: u32, value: u32, sequence: u32) -> bool {
    if value > max {
        return false;
    }
    put32(bytes, 0, magic);
    put32(bytes, 4, 1);
    put32(bytes, 8, sequence);
    put32(bytes, 12, value);
    let checksum = fnv1a(&bytes[..16]);
    put32(bytes, 16, checksum);
    true
}

// Only the actual schemas are public. Callers cannot pair a known magic and
// value range with a different namespace.
macro_rules! scalar_codec {
    ($name:ident, $namespace:literal, $magic:literal, $max:literal $(, $policy:ident)*) => {
        pub struct $name;
        impl Codec<20> for $name {
            type Value = u32;
            const NAMESPACE: &'static str = $namespace;
            $(const $policy: bool = true;)*
            fn known(bytes: &[u8]) -> bool {
                scalar_known(bytes, $magic)
            }
            fn decode(bytes: &[u8]) -> Option<u32> {
                scalar_decode(bytes, $magic, $max)
            }
            fn encode(value: u32, sequence: u32, bytes: &mut [u8; 20]) -> bool {
                scalar_encode(bytes, $magic, $max, value, sequence)
            }
        }
    };
}
// A downgrade can use Lexend and save other choices even with a future font
// record. An explicit font change may supersede that unrecognised record.
scalar_codec!(ReadingFontCodec, "newt_font", 0x4654_574e, 1, REPLACE_DAMAGED, IGNORE_UNKNOWN);
scalar_codec!(ClockFormatCodec, "newt_clock", 0x4354_574e, 1);
scalar_codec!(TimeZoneCodec, "newt_zone", 0x5a54_574e, 14);
scalar_codec!(SleepScreenCodec, "newt_sleep", 0x5054_574e, 7);
// Developer page "Test builds": 0 Off, 1 On. Update mode reads it too.
scalar_codec!(TestBuildsCodec, "newt_builds", 0x5554_574e, 1);
// Sleep screen "Holiday outfits": bit 0 Halloween, bit 1 Thanksgiving, bit 2 Christmas.
scalar_codec!(HolidayOutfitsCodec, "newt_holiday", 0x4854_574e, 7);

/// Restore the durable preference independently of reading/resume state. The
/// caller supplies the product default; missing or corrupt storage is not repaired.
pub fn restore<B: Backend, C: Codec<N>, const N: usize>(
    backend: &mut B,
    default: C::Value,
) -> C::Value {
    match RecordStore::<B, C, N>::new(backend).load() {
        Load::Loaded(value) => value,
        _ => default,
    }
}

/// Publish only a verified commit. A lost acknowledgement may be reconciled
/// from exact durable readback; a buffered readback cannot authorize publication.
pub fn commit_publish<B: Backend, C: Codec<N>, const N: usize>(
    backend: &mut B,
    intended: C::Value,
    published: &mut C::Value,
) -> Commit
where
    C::Value: PartialEq,
{
    let result = RecordStore::<B, C, N>::new(backend).save(intended);
    let reconciled = result == Commit::Unconfirmed
        && backend.readback_durable()
        && RecordStore::<B, C, N>::new(backend).load() == Load::Loaded(intended);
    if result == Commit::Saved || reconciled {
        *published = intended;
        Commit::Saved
    } else {
        Commit::Unconfirmed
    }
}
