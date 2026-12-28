// SPDX-License-Identifier: MIT
//! The reading boot's sitting over a book's record: the gate from the
//! journal and the roster, then one `Desk` call. All of it in the book room,
//! each read done before the next. No key and no network.
use crate::hub_journal::HubJournalFile;
use crate::hub_loan::ReadingRoom;
use crate::hub_records::{CardRecords, RecordFile};
use crate::hub_store::CardJournal;
use crate::hub_wire::HubWire;
use crate::reading_state::StateFacts;
use crate::Native;
use newt_core::hub_book_state::Locator;
use newt_core::hub_desk::{BookRoom, Desk};
use newt_core::hub_roster_state as roster;
use newt_core::hub_rules::{Gate, Settled};
use newt_core::hub_slots::Hash;
use newt_core::update_mode_request::HubSyncResult;
use newt_hub_protocol::device::activation::{Journal, JournalLoad, MAX_JOURNAL, Status, decode_status};
use newt_hub_protocol::device::seal;

/// The one text model of this reader's places, shared with local reading
/// progress (`progress::COUNTING_MODEL`): a spine and a character offset into
/// the text the reader parsed from it.
pub const TEXT_MODEL: u64 = newt_core::progress::COUNTING_MODEL as u64;
const _: () = assert!(TEXT_MODEL <= 23);

/// The largest place `locator` writes.
pub const LOCATOR: usize = 24;

pub type Sitting<'d, 'n, N> = Desk<'d, HubWire, CardRecords<'n, N>>;

/// One Desk call over the book's record. None, with nothing read past the
/// gate: sync is not on and enabled here, or the roster does not open it.
pub fn sit<N: Native, R>(
    native: &mut N,
    facts: &mut StateFacts,
    state: &'static str,
    digest: &Hash,
    room: ReadingRoom<'_>,
    call: impl for<'d, 'n> FnOnce(&mut Sitting<'d, 'n, N>, BookRoom<'_>) -> R,
) -> Option<R> {
    try_sit(native, facts, state, digest, room, call).ok()
}

/// The same loan, with a start failure for an explicit Sync press.
pub fn try_sit<N: Native, R>(
    native: &mut N,
    facts: &mut StateFacts,
    state: &'static str,
    digest: &Hash,
    room: ReadingRoom<'_>,
    call: impl for<'d, 'n> FnOnce(&mut Sitting<'d, 'n, N>, BookRoom<'_>) -> R,
) -> Result<R, HubSyncResult> {
    let mut call = Some(call);
    let mut out = None;
    try_sit_dyn(native, facts, state, digest, room, &mut |desk, book| {
        if let Some(call) = call.take() {
            out = Some(call(desk, book));
        }
    })?;
    out.ok_or(HubSyncResult::CouldNotStart)
}

#[inline(never)]
fn try_sit_dyn<N: Native>(
    native: &mut N,
    facts: &mut StateFacts,
    state: &'static str,
    digest: &Hash,
    mut room: ReadingRoom<'_>,
    call: &mut dyn for<'d, 'n> FnMut(&mut Sitting<'d, 'n, N>, BookRoom<'_>),
) -> Result<(), HubSyncResult> {
    let gate = gate(native, facts, state, &mut room)?;
    let mut records = CardRecords { native, facts, state, digest, roster: None };
    let mut desk = Desk { wire: &HubWire, gate: &gate, digest, records: &mut records };
    call(&mut desk, room.book);
    Ok(())
}

/// Keyless check shared by reading positions and Stats.
/// When `bytes` has room for both the slot scratch and the decoded journal
/// (`RECORD_BYTES + MAX_JOURNAL`), the slot buffer stays off the stack.
#[inline(never)]
pub fn active_collection<N: Native>(native: &mut N, facts: &mut StateFacts, state: &'static str,
    bytes: &mut [u8],
) -> Result<Hash, HubSyncResult> {
    use HubSyncResult::{CouldNotStart, SetupNeeded};
    let (loaded, journal) = if let Some((slot, out)) = bytes.split_first_chunk_mut::<{ crate::hub_store::RECORD_BYTES }>()
        && out.len() >= MAX_JOURNAL
    {
        let file = HubJournalFile::new(native, facts, state).ok_or(CouldNotStart)?;
        let (loaded, _) = CardJournal(file).load_with_suite_in(out, slot);
        (loaded, &out[..])
    } else {
        let file = HubJournalFile::new(native, facts, state).ok_or(CouldNotStart)?;
        (CardJournal(file).load(bytes), &bytes[..])
    };
    let len = match loaded {
        JournalLoad::Loaded(len) => len,
        JournalLoad::Empty => return Err(SetupNeeded),
        _ => return Err(CouldNotStart),
    };
    let (status, sealed) = journal.get(..len).and_then(decode_status).ok_or(CouldNotStart)?;
    Ok(match status {
        Status::Active { enabled: true } => seal::collection(sealed).map_err(|_| CouldNotStart)?,
        Status::Newer => return Err(CouldNotStart),
        _ => return Err(SetupNeeded),
    })
}

/// The journal names the collection; the roster must open it. The roster's
/// part lives in `room.part`, separate from the book prefix.
#[inline(never)]
fn gate<N: Native>(native: &mut N, facts: &mut StateFacts, state: &'static str, room: &mut ReadingRoom<'_>)
    -> Result<Gate, HubSyncResult>
{
    use HubSyncResult::CouldNotStart;
    let collection = active_collection(native, facts, state,
        room.book.prefix.get_mut(..MAX_JOURNAL).ok_or(CouldNotStart)?)?;
    let read = {
        let mut file = RecordFile::roster(native, facts, state).ok_or(CouldNotStart)?;
        roster::read(&mut file, &HubWire, &collection, &mut roster::Work { part: room.part, sector: room.book.sector })
    };
    Gate::open(Some(&collection), &read).ok_or(CouldNotStart)
}

/// The settled place as a locator (form 23) in `out`, only when exact under
/// the current counting model (`progress::is_exact_model`). Unbound non-zero
/// and foreign-model places return None so model 2 is never stamped on an
/// unproved offset. Its href and quote are empty and its length is 0: lookup
/// by passage comes later, and this reader reads only the spine and offset
/// back.
pub fn locator<'o>(settled: &Settled, out: &'o mut [u8; LOCATOR]) -> Option<Locator<'o>> {
    let record = settled.record();
    if !newt_core::progress::is_exact_model(record.counting_model, record.locator.character) {
        return None;
    }
    let place = record.locator;
    let mut at = 0;
    let mut put = |bytes: &[u8]| -> Option<()> {
        out.get_mut(at..at + bytes.len())?.copy_from_slice(bytes);
        at += bytes.len();
        Some(())
    };
    // array(8), the form's tag, its version, the text model.
    put(&[0x88, 0x17, 0x01, TEXT_MODEL as u8])?;
    put(uint(u64::from(place.spine), &mut [0; 9]))?;
    put(&[0x60])?;
    put(uint(u64::from(place.character), &mut [0; 9]))?;
    put(&[0x00, 0x60])?;
    Locator::new(&HubWire, &out[..at])
}

/// A CBOR unsigned integer, shortest form.
fn uint(value: u64, out: &mut [u8; 9]) -> &[u8] {
    let bytes = value.to_be_bytes();
    let (head, size) = match value {
        0..=23 => return { out[0] = value as u8; &out[..1] },
        24..=0xff => (0x18, 1),
        0x100..=0xffff => (0x19, 2),
        0x1_0000..=0xffff_ffff => (0x1a, 4),
        _ => (0x1b, 8),
    };
    out[0] = head;
    out[1..=size].copy_from_slice(&bytes[8 - size..]);
    &out[..=size]
}
