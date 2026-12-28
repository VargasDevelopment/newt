// SPDX-License-Identifier: MIT
//! The Hub's roster record: the layout byte for byte, every rule that makes
//! one corrupt, what may replace it, Forget, and power cuts.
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
#[allow(dead_code)]
#[path = "hub_records/support.rs"]
mod support;

use boot::Card;
use hub_records::RecordFile;
use hub_wire::{HubWire, VerifyRemoval};
use model::{Effect, Fault, Op};
use newt_core::hub_roster_state::{
    Change, FILE_BYTES, Forget, LATEST_VERSION, MAX_BODY, MAX_BODY_V2, MAX_GENESIS,
    MAX_GENESIS_V2, MAX_SUCCESSOR, MAX_SUCCESSOR_V2, MAX_TRANSCRIPT, MAX_TRANSCRIPT_V2, MAX_WRAP,
    PART, Piece, Read, Role, Roster, Stored, V1_FILE_BYTES, V1_MAX_WRAP, V1_PART, V1_SLOT_BYTES,
    VERSIONS, Work, forget, heads, piece, read, save,
};
use newt_core::hub_slots::{Begin, Hash, SECTOR, Saved, Sector, SlotFile, Wrote};
use newt_hub_protocol::crypto::sha256;
use newt_hub_protocol::ecdsa::{Blinding, Nonces, P256Port, Unavailable};
use newt_hub_protocol::roster::{P256, VerifiedRoster};
use newt_hub_protocol::wire::{Codec, Form, Name, V1Bounds};
use newt_core::hub_wire::{PairStart, Wire};
use support::{
    Core, Memory, STATE, WIRE, bytes_at, card_with, faults, file_of, genesis, reseal, roster_form,
    seal, signed, transcript, wire_form, wrap,
};

const ROOT: &str = "/sd/Cache";
const SLOT: usize = (FILE_BYTES - SECTOR) / 2;
const NEWEST: usize = 2_144;
const STAGED: usize = NEWEST + PART;
const WRAPS: usize = STAGED + PART;
const WRAP_BYTES: usize = 2 + MAX_WRAP + 1;
const FIELDS_END: usize = WRAPS + 2 + 2 * WRAP_BYTES;
const PATH: &str = "/sd/Newt/State/newt-hub.nhr";

/// A chain from a genesis, each version's signed body after it.
#[derive(Clone)]
struct Chain {
    heads: Vec<Hash>,
    newest: Vec<u8>,
}
impl Chain {
    fn new(n: u8, versions: u64) -> Self {
        let newest = genesis(n);
        let mut chain = Self { heads: vec![sha256(&newest)], newest };
        for _ in 0..versions {
            chain.push(1);
        }
        chain
    }
    fn collection(&self) -> Hash {
        self.heads[0]
    }
    fn head(&self) -> Hash {
        *self.heads.last().unwrap()
    }
    fn next(&self, kind: u64) -> Core {
        Core::next(self.collection(), self.head(), kind, self.heads.len() as u64)
    }
    fn push(&mut self, kind: u64) {
        self.newest = self.next(kind).body();
        self.heads.push(sha256(&self.newest));
    }
    /// A successor to send, with the wraps it issues.
    fn stage(&self, kind: u64) -> (Vec<u8>, Vec<Vec<u8>>) {
        let version = self.heads.len() as u64;
        let wraps: Vec<_> = (1..=if kind == 3 { 2 } else { 1 }).map(|n| wrap(n, version)).collect();
        let mut core = self.next(kind);
        core.commitments =
            (1..).zip(&wraps).map(|(n, wrap)| (n, version, sha256(wrap))).collect();
        (signed(&core.body()), wraps)
    }
}

fn load(file: &mut (impl SlotFile + ?Sized), collection: &Hash) -> Read {
    read(file, &WIRE, collection, &mut Work { part: &mut [0xff; PART], sector: &mut [0; SECTOR] })
}

fn stored(file: &mut (impl SlotFile + ?Sized), collection: &Hash) -> Stored {
    match load(file, collection) {
        Read::Roster(stored) | Read::OtherCollection(stored) => stored,
        other => panic!("not stored: {other:?}"),
    }
}

fn apply(file: &mut (impl SlotFile + ?Sized), stored: &Stored, change: Change<'_>) -> Saved<()> {
    save::<_, HubWire>(file, stored, &change, &mut [0xff; SECTOR]).map(|_| ())
}

/// Save one change and read the record again.
fn step<'c>(
    file: &mut (impl SlotFile + ?Sized),
    collection: &Hash,
    change: impl FnOnce(&Roster) -> Option<Change<'c>>,
) -> Roster {
    let before = stored(file, collection);
    let change = change(before.roster()).expect("a valid change");
    assert_eq!(apply(file, &before, change), Saved::Saved(()));
    *stored(file, collection).roster()
}

fn begin_and_adopt(file: &mut (impl SlotFile + ?Sized), chain: &Chain, genesis: &[u8]) -> Roster {
    let collection = chain.collection();
    let roster = step(file, &collection, |from| Change::begin(&WIRE, from, genesis));
    if chain.heads.len() == 1 {
        return roster;
    }
    step(file, &collection, |from| Change::adopt(&WIRE, from, &chain.heads[1..], &chain.newest))
}

/// One slot of `chain`, resealed as `sequence`, after `then`.
fn slot_after(
    chain: &Chain,
    genesis: &[u8],
    sequence: u32,
    then: impl FnOnce(&mut Memory),
) -> Vec<u8> {
    let mut file = Memory::new([None; 2], FILE_BYTES);
    begin_and_adopt(&mut file, chain, genesis);
    then(&mut file);
    // Keep the chosen slot: the one with the newest sequence.
    let sequence_at = |slot: usize| {
        u32::from_le_bytes(file.bytes[slot * SLOT + 8..][..4].try_into().unwrap())
    };
    let newest = usize::from(sequence_at(1) > sequence_at(0));
    let mut slot = file.bytes[newest * SLOT..][..SLOT].to_vec();
    let version = u32::from_le_bytes(slot[4..8].try_into().unwrap());
    seal(&mut slot, b"NHR2", version, sequence);
    slot
}
fn slot_of(chain: &Chain, sequence: u32) -> Vec<u8> {
    // Chains here differ by their genesis device.
    let n = if chain.collection() == sha256(&genesis(1)) { 1 } else { 2 };
    slot_after(chain, &genesis(n), sequence, |_| {})
}
fn frozen_slot(chain: &Chain, sequence: u32) -> Vec<u8> {
    slot_after(chain, &genesis(1), sequence, |file| {
        step(file, &chain.collection(), Change::freeze);
    })
}
fn staged_slot(chain: &Chain, kind: u64, sequence: u32) -> Vec<u8> {
    slot_after(chain, &genesis(1), sequence, |file| {
        let (successor, wraps) = chain.stage(kind);
        let wraps: Vec<&[u8]> = wraps.iter().map(Vec::as_slice).collect();
        step(file, &chain.collection(), |from| Change::stage(&WIRE, from, &successor, &wraps));
    })
}
fn kept_slot(chain: &Chain, kind: u64, sequence: u32) -> Vec<u8> {
    slot_after(chain, &genesis(1), sequence, |file| {
        let (successor, wraps) = chain.stage(kind);
        let wraps: Vec<&[u8]> = wraps.iter().map(Vec::as_slice).collect();
        step(file, &chain.collection(), |from| Change::stage(&WIRE, from, &successor, &wraps));
        let body = WIRE.successor(&successor).unwrap();
        let heads = [sha256(body)];
        step(file, &chain.collection(), |from| Change::adopt(&WIRE, from, &heads, body));
    })
}
fn joining_slot(chain: &Chain, sequence: u32) -> Vec<u8> {
    slot_after(chain, &genesis(1), sequence, |file| {
        let start = transcript(&chain.collection(), 1, 0, 11);
        step(file, &chain.collection(), |from| Change::join(&WIRE, from, &start));
    })
}
fn newer(sequence: u32) -> Vec<u8> {
    let mut slot = vec![0xa5; SLOT];
    seal(&mut slot, b"NHR2", LATEST_VERSION + 1, sequence);
    slot
}
fn torn(mut slot: Vec<u8>) -> Vec<u8> {
    slot[3000] ^= 1;
    slot
}
/// Intact, and against a rule: a head past the newest version.
fn invalid(chain: &Chain, sequence: u32) -> Vec<u8> {
    let mut slot = slot_of(chain, sequence);
    slot[96 + 63 * 32] = 1;
    reseal(&mut slot);
    slot
}

/// What a read says, without the right to write.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Now {
    Empty,
    OtherCollection,
    Joining,
    Known(u8, Role),
    Newer,
    Ambiguous,
    Kept,
    Failed,
}
fn look(read: Read) -> Now {
    match read {
        Read::Roster(stored) => match stored.roster() {
            Roster::Empty => Now::Empty,
            Roster::Joining { .. } => Now::Joining,
            Roster::Known(chain) => Now::Known(chain.version(), chain.role()),
        },
        Read::OtherCollection(stored) => {
            assert_eq!(*stored.roster(), Roster::Empty, "another collection's record is used");
            Now::OtherCollection
        }
        Read::Newer(_) => Now::Newer,
        Read::Ambiguous => Now::Ambiguous,
        Read::Kept => Now::Kept,
        Read::Failed => Now::Failed,
    }
}
fn known(version: u8) -> Now {
    Now::Known(version, Role::None)
}

fn open(card: &mut Card) -> RecordFile<'_, card::Card> {
    RecordFile::roster(&mut card.fat, &mut card.facts, STATE).unwrap()
}
fn now(card: &mut Card, collection: &Hash) -> Now {
    look(load(&mut open(card), collection))
}
fn memory(slots: [&Option<Vec<u8>>; 2]) -> Memory {
    Memory::new(slots.map(|slot| slot.as_deref()), FILE_BYTES)
}

#[test]
fn a_record_has_the_frozen_layout() {
    let chain = Chain::new(1, 2);
    let (successor, wraps) = chain.stage(3);
    let mut want = vec![0; SLOT];
    let sized_at = |want: &mut Vec<u8>, at: usize, bytes: &[u8]| {
        want[at..at + 2].copy_from_slice(&(bytes.len() as u16).to_le_bytes());
        want[at + 2..at + 2 + bytes.len()].copy_from_slice(bytes);
    };
    want[16..48].copy_from_slice(&chain.collection());
    want[48] = 1;
    want[49] = 1;
    want[88] = 2;
    want[96..128].copy_from_slice(&chain.heads[1]);
    want[128..160].copy_from_slice(&chain.heads[2]);
    sized_at(&mut want, NEWEST, &chain.newest);
    sized_at(&mut want, STAGED, &successor);
    want[WRAPS] = 2;
    sized_at(&mut want, WRAPS + 2, &wraps[0]);
    sized_at(&mut want, WRAPS + 2 + WRAP_BYTES, &wraps[1]);
    seal(&mut want, b"NHR2", 1, 41);
    assert!(staged_slot(&chain, 3, 41) == want);
    assert_eq!(SLOT, 33_792);
    assert_eq!(FILE_BYTES, 68_096);
    assert_eq!(FIELDS_END, 33_640);

    want[49] = 0;
    want[50] = 1;
    want[STAGED..SLOT - 32].fill(0);
    seal(&mut want, b"NHR2", 1, 41);
    assert!(frozen_slot(&chain, 41) == want);
}

/// The bounds are the forms' own, with every integer at its largest.
#[test]
fn the_bounds_hold_the_largest_forms() {
    let mut core = Core::next([1; 32], [2; 32], 4, u64::MAX);
    (core.epoch, core.devices, core.recovery) = (u64::MAX, 8, true);
    core.commitments = (1..=8).chain([0x70]).map(|id| (id, u64::MAX, [3; 32])).collect();
    let body = core.body();
    assert_eq!((body.len(), signed(&body).len()), (MAX_BODY, MAX_SUCCESSOR));
    assert_eq!(genesis(1).len(), MAX_GENESIS);
    assert!(WIRE.genesis(&genesis(1)));
    // A wrap's two counters are 1 byte here and 9 at their largest.
    assert!(WIRE.wrap(&wrap(1, 1)));
    assert_eq!(wrap(1, 1).len() + 2 * 8, V1_MAX_WRAP);
    assert_eq!(MAX_WRAP, 1_408);
    assert_eq!((MAX_GENESIS_V2, MAX_BODY_V2, MAX_SUCCESSOR_V2, MAX_TRANSCRIPT_V2), (1_377, 12_993, 13_061, 3_596));
    // The same for a transcript's, and a host of 253 with a port.
    let start = transcript(&[7; 32], 1, 0, 253);
    let facts = PairStart { collection: [7; 32], version: 1, epoch: 0 };
    assert_eq!(WIRE.transcript(&start), Some(facts));
    assert!(WIRE.transcript(&wire_form("Transcript", 0)).is_some());
    assert_eq!(WIRE.transcript(&wire_form("PairStart", 0)), None);
    let port = 2 * ":65535".len();
    let short = 2 * 8;
    // The origin's length itself takes 3 bytes past 255 either way.
    assert_eq!(start.len() + port + short, MAX_TRANSCRIPT);
}

/// Its host verifier is not vendored here. The protocol's own tests check
/// these fixtures' points and signatures.
struct AnySignature;

impl P256Port for AnySignature {
    fn point(_: &[u8; 65]) -> core::result::Result<bool, Unavailable> {
        Ok(true)
    }
    fn verify(_: &[u8; 65], _: &[u8; 32], _: &[u8; 64]) -> core::result::Result<bool, Unavailable> {
        Ok(true)
    }
    fn sign(
        _: &[u8; 32], _: &[u8; 32], _: &mut Nonces, _: &mut Blinding, _: &mut [u8; 64],
    ) -> core::result::Result<(), Unavailable> {
        Err(Unavailable)
    }
    fn scrub() {}
}

// Only the signed removal vector uses this port. The protocol's host suite
// checks the vector and its wrong-signer twin with real P-256.
struct RemovalSignature;

impl P256Port for RemovalSignature {
    fn point(_: &[u8; 65]) -> core::result::Result<bool, Unavailable> {
        Ok(true)
    }

    fn verify(key: &[u8; 65], digest: &Hash, signature: &[u8; 64]) -> core::result::Result<bool, Unavailable> {
        let wire = Codec::new(&V1Bounds, |_| Ok(true));
        let signed = roster_form("signer-2-authority");
        let valid = wire.decode(Form::SignedSuccessor, &signed).unwrap();
        let exact = sha256(valid.field(0).unwrap().encoded());
        if *digest != exact {
            return Ok(false);
        }
        let parent = roster_form("provision");
        let body = WIRE.successor(&parent).unwrap();
        let core = wire.decode(Form::SignedBody, body).unwrap().field(0).unwrap();
        let devices = wire.decode(Form::Core, core.encoded()).unwrap();
        let mut rows = devices.named(Name::Devices).unwrap().items().unwrap();
        let authority = rows.find_map(|row| {
            let device = wire.decode(Form::Device, row.unwrap().encoded()).unwrap();
            (device.field(1).unwrap().uint().unwrap() == 1).then_some(device)
        }).unwrap();
        let signing = authority.named(Name::Signing).unwrap().bytes().unwrap();
        Ok(key == signing && signature == valid.field(1).unwrap().bytes().unwrap())
    }

    fn sign(
        _: &[u8; 32], _: &[u8; 32], _: &mut Nonces, _: &mut Blinding, _: &mut [u8; 64],
    ) -> core::result::Result<(), Unavailable> {
        Err(Unavailable)
    }
    fn scrub() {}
}

fn before_removal() -> (Chain, Vec<u8>, Vec<u8>) {
    let genesis = roster_form("genesis");
    let heads = [sha256(&genesis)].into_iter().chain(
        ["first-add", "transfer", "provision"].map(|label| {
            sha256(WIRE.successor(&roster_form(label)).unwrap())
        }),
    ).collect::<Vec<_>>();
    let parent = roster_form("provision");
    let parent = WIRE.successor(&parent).unwrap();
    (Chain { heads, newest: parent.to_vec() }, genesis, roster_form("signer-2-authority"))
}

fn rotation<'a>(before: &Roster, signed: &'a [u8], head: &'a Hash, parent: &[u8]) -> Option<Change<'a>> {
    let Roster::Known(chain) = before else { return None };
    let mut state = None;
    let at = newt_hub_protocol::roster::Checkpoint {
        collection: *chain.collection(), head: *chain.head(),
        version: u64::from(chain.version()), epoch: chain.epoch(),
    };
    VerifiedRoster::from_body_into(&mut state, P256::of::<RemovalSignature>(), &at, parent).unwrap();
    Change::rotate(&WIRE, before, signed, head, &mut VerifyRemoval(state.as_mut().unwrap()))
}

#[test]
fn a_removal_requires_the_current_authoritys_exact_signature() {
    let (chain, genesis, signed) = before_removal();
    let mut file = Memory::new([None; 2], FILE_BYTES);
    let before = begin_and_adopt(&mut file, &chain, &genesis);
    let body = WIRE.successor(&signed).unwrap();
    let head = sha256(body);
    let wrong = roster_form("signer-2-recovery");
    assert_eq!(WIRE.successor(&wrong), Some(body));
    assert!(rotation(&before, &wrong, &head, &chain.newest).is_none(), "wrong signer");
    let mut damaged = signed.clone();
    *damaged.last_mut().unwrap() ^= 1;
    assert!(rotation(&before, &damaged, &head, &chain.newest).is_none(), "corrupted signature");
    assert!(rotation(&before, &signed[..signed.len() - 1], &head, &chain.newest).is_none(),
        "truncated signature");
    let change = rotation(&before, &signed, &head, &chain.newest).unwrap();
    let snapshot = stored(&mut file, &chain.collection());
    assert_eq!(apply(&mut file, &snapshot, change), Saved::Saved(()));
    let Roster::Known(rotated) = *stored(&mut file, &chain.collection()).roster() else { panic!() };
    assert_eq!((rotated.version(), rotated.epoch(), *rotated.head()), (4, 1, head));
}

#[test]
fn a_retiring_member_cannot_sign_its_removal() {
    let (chain, genesis, good) = before_removal();
    let mut file = Memory::new([None; 2], FILE_BYTES);
    let before = begin_and_adopt(&mut file, &chain, &genesis);
    let body = WIRE.successor(&good).unwrap();
    let retired = roster_form("signer-2-retiring");
    assert_eq!(WIRE.successor(&retired), Some(body));
    assert!(rotation(&before, &retired, &sha256(body), &chain.newest).is_none(), "retired signer");
}

struct AcceptRemoval;
impl newt_core::hub_roster_state::VerifyRemoval for AcceptRemoval {
    fn verify(&mut self, _: &newt_core::hub_roster_state::Chain, _: &[u8]) -> bool {
        true
    }
}

#[test]
fn a_removal_cannot_skip_or_replay_an_epoch_or_cross_a_collection() {
    let (chain, genesis, good) = before_removal();
    let mut file = Memory::new([None; 2], FILE_BYTES);
    let before = begin_and_adopt(&mut file, &chain, &genesis);
    let head = sha256(WIRE.successor(&good).unwrap());
    let check = |from: &Roster, body: &Core| {
        let body = body.body();
        Change::rotate(&WIRE, from, &signed(&body), &sha256(&body), &mut AcceptRemoval).is_some()
    };
    let mut next = chain.next(2);
    next.manifest = true;
    next.epoch = 2;
    assert!(!check(&before, &next), "epoch skip");
    next.epoch = 1;
    next.collection = [9; 32];
    assert!(!check(&before, &next), "other collection");
    next.collection = chain.collection();
    next.parent = [8; 32];
    assert!(!check(&before, &next), "other parent");
    next.parent = chain.head();
    next.version += 1;
    assert!(!check(&before, &next), "version skip");
    assert!(Change::rotate(&WIRE, &before, &good, &[6; 32], &mut AcceptRemoval).is_none(),
        "wrong digest");
    let adopted = step(&mut file, &chain.collection(), |from| {
        rotation(from, &good, &head, &chain.newest)
    });
    assert!(Change::rotate(&WIRE, &adopted, &good, &head, &mut AcceptRemoval).is_none(),
        "replay");
    next.parent = head;
    next.version = 5;
    assert!(!check(&adopted, &next), "epoch replay");
    assert!(check(&adopted, &Core { epoch: 2, ..next }), "exact next epoch");
}

#[test]
fn a_cut_during_removal_keeps_the_old_epoch_or_the_verified_successor() {
    let (chain, genesis, signed) = before_removal();
    let collection = chain.collection();
    let head = sha256(WIRE.successor(&signed).unwrap());
    let old = [Some(slot_after(&chain, &genesis, 9, |_| {})), None];
    let apply_rotation = |file: &mut dyn SlotFile, before| {
        let Read::Roster(before) = before else { panic!("{before:?}") };
        let change = rotation(before.roster(), &signed, &head, &chain.newest).unwrap();
        apply(file, &before, change)
    };
    sweep(&old, &collection, known(4), &|file, before| apply_rotation(file, before));
    tear(&old, &collection, known(4), &|file, before| apply_rotation(file, before));

    let mut file = memory([&old[0], &old[1]]);
    let before = load(&mut file, &collection);
    assert_eq!(apply_rotation(&mut file, before), Saved::Saved(()));
    assert_eq!(&file.bytes[..SLOT], old[0].as_ref().unwrap());
    assert_eq!(&file.bytes[SLOT + 4..SLOT + 8], &2u32.to_le_bytes());
    file.bytes[2 * SLOT - 1] ^= 1;
    let Roster::Known(restored) = *stored(&mut file, &collection).roster() else { panic!() };
    assert_eq!((restored.version(), restored.epoch(), *restored.head()), (3, 0, chain.head()));
}

/// Real signed fixtures: what the protocol verifies, the record keeps.
#[test]
fn a_verified_chain_is_kept_and_rebuilt() {
    let first = roster_form("genesis");
    let collection = sha256(&first);
    let mut file = Memory::new([None; 2], FILE_BYTES);
    assert_eq!(look(load(&mut file, &collection)), Now::Empty);
    step(&mut file, &collection, |from| Change::begin(&WIRE, from, &first));
    let host = P256::of::<AnySignature>();
    let mut state = VerifiedRoster::genesis(host, &collection, &first).unwrap();
    let mut want = vec![collection];
    for (version, name) in (1..).zip(["first-add", "transfer", "provision"]) {
        let successor = roster_form(name);
        state = state.advance(&successor).unwrap();
        let body = WIRE.successor(&successor).unwrap();
        want.push(sha256(body));
        let heads = [sha256(body)];
        let roster = step(&mut file, &collection, |from| Change::adopt(&WIRE, from, &heads, body));
        let Roster::Known(chain) = roster else { panic!("{roster:?}") };
        assert_eq!((chain.version(), *chain.head()), (version, state.checkpoint().head));
        let stored = stored(&mut file, &collection);
        let mut work = Work { part: &mut [0; PART], sector: &mut [0; SECTOR] };
        assert_eq!(piece::<_, HubWire>(&mut file, &stored, Piece::Newest, &mut work), Some(body));
    }
    // A rotation is past what this layout holds.
    let stored = stored(&mut file, &collection);
    let rotation = roster_form("replace");
    let body = WIRE.successor(&rotation).unwrap();
    assert!(state.advance(&rotation).is_ok());
    assert!(Change::adopt(&WIRE, stored.roster(), &[sha256(body)], body).is_none());
    for first in 0..=4 {
        let mut got = [[1; 32]; 4];
        assert!(heads::<_, HubWire>(&mut file, &stored, first, &mut got, &mut [0; SECTOR]));
        for (i, head) in got.iter().enumerate() {
            let want = want.get(usize::from(first) + i).copied().unwrap_or([0; 32]);
            assert_eq!(*head, want, "version {first} + {i}");
        }
    }
}

#[test]
fn a_real_add_and_hand_over_are_staged_whole() {
    let first = roster_form("genesis");
    let collection = sha256(&first);
    let mut file = Memory::new([None; 2], FILE_BYTES);
    step(&mut file, &collection, |from| Change::begin(&WIRE, from, &first));
    for (name, wraps) in
        [("first-add", &["first-wrap"][..]), ("transfer", &["transfer-wrap-a", "transfer-wrap-z"])]
    {
        let successor = roster_form(name);
        let wraps: Vec<_> = wraps.iter().map(|name| roster_form(name)).collect();
        let wraps: Vec<&[u8]> = wraps.iter().map(Vec::as_slice).collect();
        let before = stored(&mut file, &collection);
        assert!(Change::stage(&WIRE, before.roster(), &successor, &wraps[1..]).is_none());
        assert!(Change::stage(&WIRE, before.roster(), &successor, &[&wraps[..], &wraps[..1]].concat()).is_none());
        step(&mut file, &collection, |from| Change::stage(&WIRE, from, &successor, &wraps));
        let stored = stored(&mut file, &collection);
        let mut work = Work { part: &mut [0; PART], sector: &mut [0; SECTOR] };
        let got = piece::<_, HubWire>(&mut file, &stored, Piece::Staged, &mut work);
        assert_eq!(got, Some(&successor[..]));
        for (i, wrap) in wraps.iter().enumerate() {
            let got = piece::<_, HubWire>(&mut file, &stored, Piece::Wrap(i as u8), &mut work);
            assert_eq!(got, Some(*wrap));
        }
        // Adopting the exact staged successor keeps its signed bytes and wraps
        // (Role::Kept) so the authority can re-send if the Hub is one behind.
        // The next iteration stages the subsequent change directly over Role::Kept.
        let body = WIRE.successor(&successor).unwrap();
        let heads = [sha256(body)];
        let roster = step(&mut file, &collection, |from| Change::adopt(&WIRE, from, &heads, body));
        assert!(matches!(roster, Roster::Known(chain) if chain.role() == Role::Kept));
        assert!(Change::settle(&roster).is_none());
        let stored = self::stored(&mut file, &collection);
        assert_eq!(piece::<_, HubWire>(&mut file, &stored, Piece::Staged, &mut work), Some(&successor[..]));
        for (i, wrap) in wraps.iter().enumerate() {
            assert_eq!(piece::<_, HubWire>(&mut file, &stored, Piece::Wrap(i as u8), &mut work), Some(*wrap));
        }
    }
    // Adopting a later successor while Role::Kept, or a different successor
    // while Role::Staged, clears the step and wraps to Role::None.
    let mut alt_file = Memory::new([None; 2], FILE_BYTES);
    step(&mut alt_file, &collection, |from| Change::begin(&WIRE, from, &first));
    let first_add = roster_form("first-add");
    let first_wrap = roster_form("first-wrap");
    let wraps = [first_wrap.as_slice()];
    step(&mut alt_file, &collection, |from| Change::stage(&WIRE, from, &first_add, &wraps));
    let alt = roster_form("first-alternative");
    let alt_body = WIRE.successor(&alt).unwrap();
    let alt_heads = [sha256(alt_body)];
    let roster = step(&mut alt_file, &collection, |from| Change::adopt(&WIRE, from, &alt_heads, alt_body));
    assert!(matches!(roster, Roster::Known(chain) if chain.role() == Role::None));
    let stored = self::stored(&mut alt_file, &collection);
    let mut work = Work { part: &mut [0; PART], sector: &mut [0; SECTOR] };
    for gone in [Piece::Staged, Piece::Wrap(0), Piece::Wrap(1)] {
        assert_eq!(piece::<_, HubWire>(&mut alt_file, &stored, gone, &mut work), None);
    }

    // Adopting a later successor after Role::Kept also clears it to Role::None.
    let mut later_file = Memory::new([None; 2], FILE_BYTES);
    step(&mut later_file, &collection, |from| Change::begin(&WIRE, from, &first));
    step(&mut later_file, &collection, |from| Change::stage(&WIRE, from, &first_add, &wraps));
    let add_body = WIRE.successor(&first_add).unwrap();
    let add_heads = [sha256(add_body)];
    let kept = step(&mut later_file, &collection, |from| Change::adopt(&WIRE, from, &add_heads, add_body));
    assert!(matches!(kept, Roster::Known(chain) if chain.role() == Role::Kept));
    let transfer = roster_form("transfer");
    let transfer_body = WIRE.successor(&transfer).unwrap();
    let transfer_heads = [sha256(transfer_body)];
    let cleared = step(&mut later_file, &collection, |from| Change::adopt(&WIRE, from, &transfer_heads, transfer_body));
    assert!(matches!(cleared, Roster::Known(chain) if chain.role() == Role::None));
    let stored = self::stored(&mut later_file, &collection);
    for gone in [Piece::Staged, Piece::Wrap(0), Piece::Wrap(1)] {
        assert_eq!(piece::<_, HubWire>(&mut later_file, &stored, gone, &mut work), None);
    }
}

#[test]
fn a_shorter_body_leaves_nothing_of_the_last() {
    let mut chain = Chain::new(1, 0);
    let mut file = Memory::new([None; 2], FILE_BYTES);
    begin_and_adopt(&mut file, &chain, &genesis(1));
    for devices in [8, 2] {
        let body = Core { devices, ..chain.next(4) }.body();
        let heads = [sha256(&body)];
        let roster =
            step(&mut file, &chain.collection(), |from| Change::adopt(&WIRE, from, &heads, &body));
        assert!(matches!(roster, Roster::Known(known) if *known.head() == heads[0]));
        chain.heads.push(heads[0]);
    }
}

#[test]
fn a_pairing_that_ends_leaves_nothing() {
    let collection = Chain::new(1, 0).collection();
    let start = transcript(&collection, 1, 0, 11);
    let mut file = Memory::new([None; 2], FILE_BYTES);
    let joining = step(&mut file, &collection, |from| Change::join(&WIRE, from, &start));
    assert_eq!(joining, Roster::Joining { collection });
    assert_eq!(step(&mut file, &collection, Change::settle), Roster::Empty);
    // Not even its collection: another pairing may begin.
    assert_eq!(look(load(&mut file, &[9; 32])), Now::Empty);
}

#[test]
fn a_full_chain_fits_and_no_more() {
    let chain = Chain::new(1, u64::from(VERSIONS));
    let mut file = Memory::new([None; 2], FILE_BYTES);
    let roster = begin_and_adopt(&mut file, &chain, &genesis(1));
    assert!(matches!(roster, Roster::Known(known) if known.version() == 64));
    let mut more = chain.clone();
    more.push(1);
    assert!(Change::adopt(&WIRE, &roster, &more.heads[65..], &more.newest).is_none());
    let (successor, wraps) = chain.stage(1);
    assert!(Change::stage(&WIRE, &roster, &successor, &[&wraps[0]]).is_none());
    // In one step from genesis, too.
    let mut file = Memory::new([None; 2], FILE_BYTES);
    let base = step(&mut file, &chain.collection(), |from| {
        Change::begin(&WIRE, from, Box::leak(genesis(1).into_boxed_slice()))
    });
    assert!(Change::adopt(&WIRE, &base, &more.heads[1..], &more.newest).is_none());
}

#[test]
fn a_change_against_the_rules_cannot_be_built() {
    let chain = Chain::new(1, 2);
    let collection = chain.collection();
    let mut file = Memory::new([None; 2], FILE_BYTES);
    let empty = *stored(&mut file, &collection).roster();
    let first = genesis(1);
    assert!(Change::begin(&WIRE, &empty, &first[1..]).is_none());
    for change in [Change::freeze(&empty), Change::settle(&empty)] {
        assert!(change.is_none());
    }
    let start = transcript(&collection, 1, 0, 11);
    assert!(Change::join(&WIRE, &empty, &transcript(&collection, 1, 1, 11)).is_none(), "epoch 1");
    assert!(Change::join(&WIRE, &empty, &transcript(&[0; 32], 1, 0, 11)).is_none(), "no collection");
    assert!(Change::join(&WIRE, &empty, &transcript(&collection, 63, 0, 11)).is_some());
    assert!(Change::join(&WIRE, &empty, &transcript(&collection, 64, 0, 11)).is_none(), "a full chain");
    // A joiner's chain is its pairing's.
    let joining = step(&mut file, &collection, |from| Change::join(&WIRE, from, &start));
    assert!(Change::begin(&WIRE, &joining, &genesis(2)).is_none());
    assert!(Change::join(&WIRE, &joining, &start).is_none());
    let roster = begin_and_adopt(&mut file, &chain, &first);
    assert!(matches!(roster, Roster::Known(chain) if chain.role() == Role::Joining));
    assert!(Change::join(&WIRE, &roster, &start).is_none());
    let roster = step(&mut file, &collection, Change::settle);
    assert!(Change::begin(&WIRE, &roster, &first).is_none());
    assert!(Change::settle(&roster).is_none());
    assert!(Change::join(&WIRE, &roster, &transcript(&[7; 32], 1, 0, 11)).is_none());

    let adopt = |rule: &str, edit: &dyn Fn(&mut Core)| {
        let mut core = chain.next(1);
        edit(&mut core);
        let body = core.body();
        assert!(Change::adopt(&WIRE, &roster, &[sha256(&body)], &body).is_none(), "{rule}");
    };
    adopt("another collection", &|core| core.collection = [7; 32]);
    adopt("another parent", &|core| core.parent = chain.heads[1]);
    adopt("a skipped version", &|core| core.version += 1);
    adopt("a repeated version", &|core| core.version -= 1);
    adopt("a later epoch", &|core| core.epoch = 1);
    adopt("a manifest", &|core| core.manifest = true);
    for kind in [2, 5, 6, 7] {
        adopt("a rotation", &|core| core.kind = kind);
    }
    let body = chain.next(1).body();
    assert!(Change::adopt(&WIRE, &roster, &[[1; 32]], &body).is_none(), "another head");
    assert!(Change::adopt(&WIRE, &roster, &[], &body).is_none());
    let skipped = Core { parent: [0; 32], version: 4, ..chain.next(1) }.body();
    let heads = [[0; 32], sha256(&skipped)];
    assert!(Change::adopt(&WIRE, &roster, &heads, &skipped).is_none(), "a missing head");
    assert!(Change::adopt(&WIRE, &roster, &[sha256(&body)], &[&body[..], &[0]].concat()).is_none());

    let (successor, wraps) = chain.stage(1);
    let stage = |successor: &[u8], wraps: &[&[u8]]| Change::stage(&WIRE, &roster, successor, wraps).is_some();
    assert!(stage(&successor, &[&wraps[0]]));
    assert!(!stage(&successor, &[]));
    assert!(!stage(&successor, &[&wrap(2, 3)]), "another wrap");
    assert!(!stage(&successor[1..], &[&wraps[0]]));
    let provision = Core { commitments: vec![(1, 3, sha256(&wraps[0]))], ..chain.next(4) };
    assert!(!stage(&signed(&provision.body()), &[&wraps[0]]), "kind 4 is not sent");
    let stale = Core { parent: chain.heads[1], commitments: vec![(1, 3, sha256(&wraps[0]))], ..chain.next(1) };
    assert!(!stage(&signed(&stale.body()), &[&wraps[0]]), "another parent");
    let (hand_over, both) = chain.stage(3);
    assert!(stage(&hand_over, &[&both[0], &both[1]]));
    assert!(!stage(&hand_over, &[&both[1], &both[0]]), "wraps out of order");

    // A change is for the roster it was checked against.
    let before = stored(&mut file, &collection);
    let stale = Change::freeze(&empty_known(&chain)).unwrap();
    let bytes = file.bytes.clone();
    assert_eq!(apply(&mut file, &before, stale), Saved::NotSaved);
    assert!(file.bytes == bytes);

    // A staged signed successor never settles without adopting a verified successor.
    let mut staged_file = Memory { bytes: file.bytes.clone(), left: None };
    let stage_wraps = [wraps[0].as_slice()];
    let staged = step(&mut staged_file, &collection, |from| Change::stage(&WIRE, from, &successor, &stage_wraps));
    assert!(Change::settle(&staged).is_none());
    // Adopting the exact staged successor transitions to Role::Kept; settle
    // never drops it, while staging the next valid successor supersedes it.
    let staged_body = WIRE.successor(&successor).unwrap();
    let staged_heads = [sha256(staged_body)];
    let kept = step(&mut staged_file, &collection, |from| Change::adopt(&WIRE, from, &staged_heads, staged_body));
    assert!(matches!(kept, Roster::Known(chain) if chain.role() == Role::Kept));
    assert!(Change::settle(&kept).is_none());
    assert!(Change::stage(&WIRE, &kept, &successor, &stage_wraps).is_none(), "stale parent");

    // Staging a 1-wrap add directly over a 2-wrap Role::Kept zeroes the old second wrap.
    let mut kept2_file = Memory { bytes: file.bytes.clone(), left: None };
    let both_slices = [both[0].as_slice(), both[1].as_slice()];
    step(&mut kept2_file, &collection, |from| Change::stage(&WIRE, from, &hand_over, &both_slices));
    let ho_body = WIRE.successor(&hand_over).unwrap();
    let ho_heads = [sha256(ho_body)];
    let kept2 = step(&mut kept2_file, &collection, |from| Change::adopt(&WIRE, from, &ho_heads, ho_body));
    assert!(matches!(kept2, Roster::Known(chain) if chain.role() == Role::Kept));
    let mut chain2 = Chain::new(1, 2);
    chain2.heads.push(ho_heads[0]);
    let (next_add, next_wraps) = chain2.stage(1);
    let next_slices = [next_wraps[0].as_slice()];
    let superseded = step(&mut kept2_file, &collection, |from| Change::stage(&WIRE, from, &next_add, &next_slices));
    assert!(matches!(superseded, Roster::Known(chain) if chain.role() == Role::Staged));
    let kept2_stored = stored(&mut kept2_file, &collection);
    let mut work = Work { part: &mut [0; PART], sector: &mut [0; SECTOR] };
    assert_eq!(piece::<_, HubWire>(&mut kept2_file, &kept2_stored, Piece::Wrap(0), &mut work), Some(next_wraps[0].as_slice()));
    assert_eq!(piece::<_, HubWire>(&mut kept2_file, &kept2_stored, Piece::Wrap(1), &mut work), None);

    // Frozen ends only with Forget.
    let frozen = step(&mut file, &collection, Change::freeze);
    assert!(Change::settle(&frozen).is_none());
    assert!(Change::join(&WIRE, &frozen, &start).is_none());
    assert!(Change::stage(&WIRE, &frozen, &successor, &[&wraps[0]]).is_none());
    assert!(Change::adopt(&WIRE, &frozen, &[sha256(&body)], &body).is_none());
}
fn empty_known(chain: &Chain) -> Roster {
    let mut file = Memory::new([None; 2], FILE_BYTES);
    step(&mut file, &chain.collection(), |from| {
        Change::begin(&WIRE, from, Box::leak(genesis(1).into_boxed_slice()))
    })
}

/// Every rule, broken one at a time in an intact slot.
#[test]
fn a_slot_against_the_rules_is_corrupt() {
    let chain = Chain::new(1, 2);
    let collection = chain.collection();
    let plain = slot_of(&chain, 1);
    let (staged, joining) = (staged_slot(&chain, 3, 1), joining_slot(&chain, 1));
    let kept = kept_slot(&chain, 3, 1);
    let start = slot_of(&Chain::new(1, 0), 1);
    let empty = {
        let mut slot = vec![0; SLOT];
        seal(&mut slot, b"NHR2", 1, 1);
        slot
    };
    let mut waiting = empty.clone();
    waiting[16..48].copy_from_slice(&collection);
    waiting[49] = 2;
    let pairing = transcript(&collection, 1, 0, 11);
    waiting[STAGED..STAGED + 2].copy_from_slice(&(pairing.len() as u16).to_le_bytes());
    waiting[STAGED + 2..STAGED + 2 + pairing.len()].copy_from_slice(&pairing);
    reseal(&mut waiting);
    let judge = |slot: &[u8]| {
        look(load(&mut Memory::new([None, Some(slot)], FILE_BYTES), &collection))
    };
    // Each is valid as it stands. A corrupt one reads as Empty, so the empty
    // record is told apart by being chosen.
    assert_eq!(judge(&plain), known(2));
    assert_eq!(judge(&staged), Now::Known(2, Role::Staged));
    assert_eq!(judge(&kept), Now::Known(3, Role::Kept));
    assert_eq!(judge(&joining), Now::Known(2, Role::Joining));
    assert_eq!(judge(&start), known(0));
    assert_eq!(judge(&waiting), Now::Joining);
    let fallback = slot_of(&chain, 0);
    let hides = |slot: &[u8]| {
        let mut file = Memory::new([Some(&fallback), Some(slot)], FILE_BYTES);
        look(load(&mut file, &collection)) == Now::Empty
    };
    assert!(hides(&empty));

    let corrupt = |rule: &str, slot: &[u8], edit: &dyn Fn(&mut [u8])| {
        let mut slot = slot.to_vec();
        edit(&mut slot);
        reseal(&mut slot);
        assert!(judge(&slot) == Now::Empty && !hides(&slot), "{rule}");
    };
    let put = |slot: &mut [u8], at: usize, width: usize, bytes: &[u8]| {
        slot[at..at + width].fill(0);
        slot[at..at + 2].copy_from_slice(&(bytes.len() as u16).to_le_bytes());
        slot[at + 2..at + 2 + bytes.len()].copy_from_slice(bytes);
    };
    for (flag, most) in [(48, 1), (49, 3), (50, 1)] {
        for slot in [&plain, &empty] {
            corrupt("an enum out of range", slot, &|slot| slot[flag] = most + 1);
        }
    }
    for spare in [12, 15, 51, 52, 87, 90, 95, FIELDS_END, SLOT - 33] {
        for slot in [&plain, &staged, &joining, &empty, &waiting] {
            corrupt("a spare byte", slot, &|slot| slot[spare] = 1);
        }
    }
    for at in [16, 50, 88, 96, NEWEST, NEWEST + 2, STAGED, WRAPS, WRAPS + 2] {
        corrupt("an empty record with something in it", &empty, &|slot| slot[at] = 1);
    }
    for at in [50, 88, 96, NEWEST, NEWEST + 2, WRAPS, WRAPS + 2] {
        corrupt("a pairing with a chain's bytes", &waiting, &|slot| slot[at] = 1);
    }
    corrupt("a head with no chain", &empty, &|slot| slot[48] = 1);
    corrupt("a chain with no head", &plain, &|slot| slot[48] = 0);
    corrupt("no collection", &plain, &|slot| slot[16..48].fill(0));
    corrupt("another genesis", &start, &|slot| slot[16] ^= 1);
    corrupt("more than 64 versions", &plain, &|slot| slot[88] = 65);
    corrupt("a count's high byte", &plain, &|slot| slot[89] = 1);
    corrupt("a count past the rows", &plain, &|slot| slot[88] = 3);
    corrupt("a row past the count", &plain, &|slot| slot[88] = 1);
    corrupt("a missing row", &plain, &|slot| slot[96..128].fill(0));
    corrupt("a missing row nothing else names", &slot_of(&Chain::new(1, 3), 1), &|slot| {
        slot[96..128].fill(0);
    });
    let full = slot_of(&Chain::new(1, u64::from(VERSIONS)), 1);
    corrupt("320 versions", &full, &|slot| slot[89] = 1);
    corrupt("another parent row", &plain, &|slot| slot[96] ^= 1);
    corrupt("another newest row", &plain, &|slot| slot[128] ^= 1);
    corrupt("a last row past the count", &plain, &|slot| slot[NEWEST - 1] = 1);
    corrupt("a length past the field", &plain, &|slot| slot[NEWEST..NEWEST + 2].fill(0xff));
    corrupt("no newest body", &plain, &|slot| slot[NEWEST..STAGED].fill(0));
    corrupt("a byte after the newest body", &plain, &|slot| slot[STAGED - 1] = 1);
    corrupt("a successor where a genesis is", &start, &|slot| {
        let body = chain.next(1).body();
        slot[16..48].copy_from_slice(&sha256(&body));
        put(slot, NEWEST, PART, &body);
    });
    corrupt("a genesis where a body is", &plain, &|slot| {
        slot[128..160].copy_from_slice(&collection);
        put(slot, NEWEST, PART, &genesis(1));
    });
    let body = |rule: &str, edit: &dyn Fn(&mut Core)| {
        let mut core = Chain::new(1, 1).next(1);
        edit(&mut core);
        let body = core.body();
        corrupt(rule, &plain, &|slot| {
            slot[128..160].copy_from_slice(&sha256(&body));
            put(slot, NEWEST, PART, &body);
        });
    };
    body("another collection's body", &|core| core.collection = [7; 32]);
    body("another parent's body", &|core| core.parent = [7; 32]);
    body("another version's body", &|core| core.version = 3);
    body("a later epoch's body", &|core| core.epoch = 1);
    body("a body with a manifest", &|core| core.manifest = true);
    for kind in [2, 5, 6, 7] {
        body("a rotation's body", &|core| core.kind = kind);
    }
    for slot in [&staged, &joining] {
        corrupt("frozen with a step", slot, &|slot| slot[50] = 1);
        corrupt("a step's bytes with no role", slot, &|slot| slot[49] = 0);
        corrupt("the other role's bytes", slot, &|slot| slot[49] = 3 - slot[49]);
        corrupt("no step bytes", slot, &|slot| slot[STAGED..WRAPS].fill(0));
        corrupt("a byte after the step", slot, &|slot| slot[WRAPS - 1] = 1);
        corrupt("a length past the step", slot, &|slot| slot[STAGED..STAGED + 2].fill(0xff));
        corrupt("bytes not canonical", slot, &|slot| slot[STAGED + 2] ^= 1);
    }
    corrupt("a role with no step", &plain, &|slot| slot[49] = 1);
    let step = |rule: &str, kind: u64, count: u8, edit: &dyn Fn(&mut Core)| {
        let version = chain.heads.len() as u64;
        let mut core = chain.next(kind);
        let wraps: Vec<_> = (1..=count).map(|n| wrap(n, version)).collect();
        core.commitments = (1..).zip(&wraps).map(|(n, w)| (n, version, sha256(w))).collect();
        edit(&mut core);
        let successor = signed(&core.body());
        corrupt(rule, &staged, &|slot| {
            put(slot, STAGED, PART, &successor);
            slot[WRAPS..FIELDS_END].fill(0);
            slot[WRAPS] = count;
            for (i, wrap) in wraps.iter().enumerate() {
                put(slot, WRAPS + 2 + i * WRAP_BYTES, WRAP_BYTES, wrap);
            }
        });
    };
    step("a staged rotation", 2, 1, &|_| {});
    step("a staged recovery", 4, 1, &|_| {});
    step("an add with two wraps", 1, 2, &|_| {});
    step("a hand-over with one wrap", 3, 1, &|_| {});
    step("an add that issues nothing", 1, 0, &|_| {});
    step("a staged step of another collection", 1, 1, &|core| core.collection = [7; 32]);
    step("a staged step of another head", 1, 1, &|core| core.parent = [7; 32]);
    step("a staged step past the next", 1, 1, &|core| core.version += 1);
    step("a staged step in a later epoch", 1, 1, &|core| core.epoch = 1);
    step("a staged step with a manifest", 1, 1, &|core| core.manifest = true);
    corrupt("a wrap count", &staged, &|slot| slot[WRAPS] = 1);
    corrupt("a byte after the wrap count", &staged, &|slot| slot[WRAPS + 1] = 1);
    corrupt("a byte after a wrap", &staged, &|slot| slot[WRAPS + 2 + WRAP_BYTES - 1] = 1);
    corrupt("a byte after the last wrap", &staged, &|slot| slot[FIELDS_END - 1] = 1);
    corrupt("another wrap", &staged, &|slot| put(slot, WRAPS + 2, WRAP_BYTES, &wrap(2, 3)));
    corrupt("wraps out of order", &staged, &|slot| {
        let first = slot[WRAPS + 2..WRAPS + 2 + WRAP_BYTES].to_vec();
        slot.copy_within(WRAPS + 2 + WRAP_BYTES..FIELDS_END, WRAPS + 2);
        slot[WRAPS + 2 + WRAP_BYTES..FIELDS_END].copy_from_slice(&first);
    });
    corrupt("a wrap beside a pairing", &joining, &|slot| slot[WRAPS] = 1);
    for pairing in [
        transcript(&[7; 32], 1, 0, 11),
        transcript(&collection, 1, 1, 11),
        transcript(&collection, 64, 0, 11),
    ] {
        for slot in [&joining, &waiting] {
            corrupt("another pairing", slot, &|slot| put(slot, STAGED, PART, &pairing));
        }
    }
    corrupt("a pairing with no collection", &waiting, &|slot| slot[16..48].fill(0));
    corrupt("a staged step with no chain", &staged, &|slot| slot[48] = 0);
    let added = staged_slot(&chain, 1, 1);
    corrupt("a second wrap of an add", &added, &|slot| put(slot, WRAPS + 2 + WRAP_BYTES, WRAP_BYTES, &wrap(2, 3)));
    corrupt("a staged step of no collection", &empty, &|slot| {
        let wrap = wrap(1, 1);
        let mut core = Core::next([0; 32], [0; 32], 1, 1);
        core.commitments = vec![(1, 1, sha256(&wrap))];
        slot[49] = 1;
        put(slot, STAGED, PART, &signed(&core.body()));
        slot[WRAPS] = 1;
        put(slot, WRAPS + 2, WRAP_BYTES, &wrap);
    });
    // Role::Kept rules: must use format 3, match the newest head, have version >= 1, and carry matching wraps.
    corrupt("a kept step with no chain", &kept, &|slot| slot[48] = 0);
    corrupt("a kept step at genesis", &start, &|slot| {
        slot[4..8].copy_from_slice(&3u32.to_le_bytes());
        slot[49] = 3;
    });
    corrupt("a kept step with format 1", &kept, &|slot| slot[4..8].copy_from_slice(&1u32.to_le_bytes()));
    corrupt("a kept step with format 2", &kept, &|slot| slot[4..8].copy_from_slice(&2u32.to_le_bytes()));
    corrupt("a plain slot with format 3", &plain, &|slot| slot[4..8].copy_from_slice(&3u32.to_le_bytes()));
    corrupt("frozen with a kept step", &kept, &|slot| slot[50] = 1);
    corrupt("a kept step with no bytes", &kept, &|slot| slot[STAGED..WRAPS].fill(0));
    corrupt("a kept step with wrong wraps", &kept, &|slot| put(slot, WRAPS + 2, WRAP_BYTES, &wrap(2, 3)));
    corrupt("a kept step for another head", &kept, &|slot| {
        let mut alt = chain.next(3);
        let w = [wrap(1, 3), wrap(2, 3)];
        alt.commitments = vec![(1, 3, sha256(&w[0])), (2, 3, sha256(&w[1]))];
        alt.devices = 3;
        put(slot, STAGED, PART, &signed(&alt.body()));
    });
}

/// Change each byte of an intact slot: only bytes that mean something else
/// may stand, which is the frozen flag. A step's own bytes are left out: no hash
/// binds them, and the reader verifies them before use.
#[test]
fn nothing_else_in_a_valid_slot_is_free() {
    let chain = Chain::new(1, 2);
    for slot in [staged_slot(&chain, 3, 7), joining_slot(&chain, 7), slot_of(&chain, 7)] {
        let step = STAGED + 2..STAGED + 2 + usize::from(u16::from_le_bytes([slot[STAGED], slot[STAGED + 1]]));
        let newest_end = NEWEST + 2 + usize::from(u16::from_le_bytes([slot[NEWEST], slot[NEWEST + 1]]));
        // Check every non-padding byte, every field boundary, every sector boundary,
        // and a dense stride across zero-filled slack so the test stays fast at 33 KiB/slot.
        let interesting = |at: usize| {
            !step.contains(&at)
                && (at < newest_end + 8
                    || (STAGED - 8..step.end + 8).contains(&at)
                    || (WRAPS - 8..FIELDS_END + 8).contains(&at)
                    || at >= SLOT - 48
                    || at % SECTOR == 0
                    || at % SECTOR == SECTOR - 1
                    || at % 257 == 0)
        };
        for at in (12..SLOT - 32).filter(|&at| interesting(at)) {
            for mask in [1, 0xff] {
                let mut changed = slot.clone();
                changed[at] ^= mask;
                reseal(&mut changed);
                let mut file = Memory::new([Some(&changed), None], FILE_BYTES);
                let stands = look(load(&mut file, &chain.collection())) != Now::Empty;
                let free = match at {
                    50 => slot[49] == 0 && mask == 1,
                    _ => false,
                };
                assert_eq!(stands, free, "byte {at} mask {mask:#x}");
            }
        }
    }
}

#[test]
fn a_damaged_slot_is_never_newer() {
    let chain = Chain::new(1, 1);
    for at in [0, 7, 8, 3000, SLOT - 1] {
        let mut slot = newer(9);
        slot[at] ^= 1;
        let mut file = Memory::new([Some(&slot), Some(&slot_of(&chain, 3))], FILE_BYTES);
        assert_eq!(look(load(&mut file, &chain.collection())), known(1), "byte {at}");
    }
}

/// Damage that breaks no rule, only the checksum.
#[test]
fn a_damaged_slot_never_stands() {
    let chain = Chain::new(1, 2);
    let fallback = slot_of(&Chain::new(1, 1), 3);
    let mut slot = slot_of(&chain, 9);
    slot[50] = 1;
    let mut file = Memory::new([Some(&slot), Some(&fallback)], FILE_BYTES);
    assert_eq!(look(load(&mut file, &chain.collection())), known(1));
    reseal(&mut slot);
    let mut file = Memory::new([Some(&slot), Some(&fallback)], FILE_BYTES);
    let want = Now::Known(2, Role::Frozen);
    assert_eq!(look(load(&mut file, &chain.collection())), want);
}

#[test]
fn an_out_of_range_count_is_refused_before_reading_the_body() {
    let chain = Chain::new(1, 64);
    let mut slot = slot_of(&chain, 2);
    slot[88..90].copy_from_slice(&256u16.to_le_bytes());
    reseal(&mut slot);
    let mut file = Memory::new([Some(&slot), None], FILE_BYTES);
    assert_eq!(look(load(&mut file, &chain.collection())), Now::Empty);
}

#[test]
fn the_slots_decide_in_one_order() {
    let half = 0x8000_0000;
    let chains: Vec<_> = (0..=3).map(|n| Chain::new(1, n)).collect();
    let collection = chains[0].collection();
    let ours = |sequence: u32, version: usize| Some(slot_of(&chains[version], sequence));
    let others = |sequence: u32| Some(slot_of(&Chain::new(2, 1), sequence));
    for (first, second, want) in [
        (None, None, Now::Empty),
        (ours(1, 1).map(torn), ours(2, 2).map(torn), Now::Empty),
        (ours(1, 1), ours(2, 2), known(2)),
        (ours(0, 1), None, known(1)),
        (ours(u32::MAX, 1), ours(0, 2), known(2)),
        (ours(1, 1), ours(2, 2).map(torn), known(1)),
        (ours(1, 1), Some(invalid(&chains[2], 2)), known(1)),
        (ours(5, 1), ours(5, 1), known(1)),
        (ours(5, 1), ours(5, 2), Now::Ambiguous),
        (ours(1, 1), ours(1 + half, 2), Now::Ambiguous),
        (ours(5, 1), others(5), Now::Ambiguous),
        (others(1), ours(2, 2), known(2)),
        (ours(1, 1), others(2), Now::OtherCollection),
        (ours(1, 1), Some(newer(2)), Now::Newer),
        (ours(2, 1), Some(newer(1)), Now::Newer),
        (others(2), Some(newer(1)), Now::Newer),
        (Some(newer(5)), Some(newer(5 + half)), Now::Newer),
        (Some(torn(newer(2))), Some(newer(1)), Now::Newer),
    ] {
        for (first, second) in [(&first, &second), (&second, &first)] {
            let bytes = file_of([first.as_deref(), second.as_deref()], FILE_BYTES);
            let mut card = card_with(PATH, bytes.clone());
            assert_eq!(now(&mut card, &collection), want);
            assert_eq!(card.writes, 0, "a read wrote");
            assert!(bytes_at(&card, PATH) == bytes);
        }
    }
}

#[test]
fn a_larger_file_or_not_a_file_is_never_written() {
    let chain = Chain::new(1, 1);
    let collection = chain.collection();
    let mut bytes = file_of([Some(&slot_of(&chain, 1)), None], FILE_BYTES);
    bytes.resize(FILE_BYTES + 512, 0x77);
    let mut card = card_with(PATH, bytes.clone());
    assert_eq!(now(&mut card, &collection), Now::Kept);
    // Nor when it appears after the read, by a change or by Forget.
    card.model.files.remove(PATH);
    let mut file = open(&mut card);
    let early = stored(&mut file, &collection);
    drop(file);
    card.model.files.insert(
        PATH.into(),
        model::File { durable: bytes.clone(), readable: bytes.clone() },
    );
    let first = genesis(1);
    let change = Change::begin(&WIRE, early.roster(), &first).unwrap();
    let mut file = open(&mut card);
    assert_eq!(apply(&mut file, &early, change), Saved::NotSaved);
    let gone = forget::<_, HubWire>(&mut file, &Forget::Stored(early), &mut [0; SECTOR]);
    assert_eq!(gone, Saved::NotSaved);
    drop(file);
    assert!(bytes_at(&card, PATH) == bytes, "a larger file changed");
    let mut card = card_with(PATH, vec![0; FILE_BYTES]);
    card.irregular = true;
    assert_eq!(now(&mut card, &collection), Now::Kept);
}

/// The file a change or Forget meets is not the one that was read.
#[test]
fn a_write_never_lands_on_a_record_it_did_not_read() {
    let chain = Chain::new(1, 1);
    let collection = chain.collection();
    let read_bytes = file_of([Some(&slot_of(&chain, 1)), None], FILE_BYTES);
    for (first, second) in [
        (Some(slot_of(&chain, 1)), Some(newer(2))),
        (Some(newer(1)), None),
        (Some(slot_of(&chain, 1)), Some(slot_of(&chain, 2))),
        (None, None),
    ] {
        for forgets in [false, true] {
            let mut card = card_with(PATH, read_bytes.clone());
            let mut file = open(&mut card);
            let before = stored(&mut file, &collection);
            drop(file);
            let swapped = file_of([first.as_deref(), second.as_deref()], FILE_BYTES);
            card.model.files.insert(
                PATH.into(),
                model::File { durable: swapped.clone(), readable: swapped.clone() },
            );
            let mut file = open(&mut card);
            let saved = if forgets {
                forget::<_, HubWire>(&mut file, &Forget::Stored(before), &mut [0; SECTOR])
            } else {
                let change = Change::freeze(before.roster()).unwrap();
                apply(&mut file, &before, change)
            };
            assert_eq!(saved, Saved::Changed);
            drop(file);
            assert!(bytes_at(&card, PATH) == swapped, "a write changed a record it did not read");
        }
    }
    // Nor does a piece come from one.
    let mut file = Memory { bytes: read_bytes, left: None };
    let before = stored(&mut file, &collection);
    file.bytes[..SLOT].copy_from_slice(&slot_of(&Chain::new(1, 2), 1));
    let mut work = Work { part: &mut [0; PART], sector: &mut [0; SECTOR] };
    let piece = piece::<_, HubWire>(&mut file, &before, Piece::Newest, &mut work);
    assert_eq!(piece, None, "a piece of another record");
    assert!(!heads::<_, HubWire>(&mut file, &before, 0, &mut [[0; 32]], work.sector));
}

fn forgettable(read: Read) -> Forget {
    match read {
        Read::Roster(stored) | Read::OtherCollection(stored) => Forget::Stored(stored),
        Read::Newer(newer) => Forget::Newer(newer),
        other => panic!("{other:?}"),
    }
}

/// Every pair Forget may replace, in either order.
fn forgettable_pairs(chain: &Chain) -> Vec<[Option<Vec<u8>>; 2]> {
    let (frozen, plain) = (frozen_slot(chain, 4), slot_of(chain, 5));
    let mut pairs = Vec::new();
    for (first, second) in [
        (None, None),
        (Some(frozen.clone()), None),
        (Some(frozen.clone()), Some(plain.clone())),
        (Some(slot_of(chain, 0)), Some(slot_of(chain, u32::MAX))),
        (Some(slot_of(&Chain::new(2, 1), 6)), Some(plain.clone())),
        (Some(frozen.clone()), Some(newer(5))),
        (Some(frozen.clone()), Some(newer(3))),
        (Some(frozen), Some(newer(4))),
        (Some(newer(4)), Some(newer(5))),
        (Some(newer(4)), Some(newer(4))),
        (Some(newer(7)), Some(newer(0x8000_0007))),
        (Some(newer(u32::MAX)), Some(torn(plain))),
    ] {
        pairs.push([first.clone(), second.clone()]);
        pairs.push([second, first]);
    }
    pairs
}

/// After Forget neither slot alone brings anything back.
#[test]
fn forget_empties_both_slots() {
    let chain = Chain::new(1, 1);
    for slots in forgettable_pairs(&chain) {
        let mut file = memory([&slots[0], &slots[1]]);
        let gone = forgettable(load(&mut file, &chain.collection()));
        assert_eq!(forget::<_, HubWire>(&mut file, &gone, &mut [0; SECTOR]), Saved::Saved(()));
        for damaged in [None, Some(0), Some(1)] {
            let mut file = Memory { bytes: file.bytes.clone(), left: None };
            if let Some(slot) = damaged {
                file.bytes[slot * SLOT + 200] ^= 1;
            }
            assert_eq!(look(load(&mut file, &chain.collection())), Now::Empty);
            assert_eq!(look(load(&mut file, &[9; 32])), Now::Empty, "any collection");
        }
        // Both are valid records, not just damage, and Set up can follow.
        for slot in file.bytes[..2 * SLOT].chunks_exact(SLOT) {
            assert!(slot[..4] == *b"NHR2" && slot[12..SLOT - 32].iter().all(|&b| b == 0));
        }
        begin_and_adopt(&mut file, &chain, &genesis(1));
    }
}

/// Frozen is in both slots, so no single damaged slot thaws it.
#[test]
fn frozen_survives_either_slot() {
    let chain = Chain::new(1, 2);
    for slots in [[Some(slot_of(&chain, 4)), None], [Some(staged_slot(&chain, 1, 9)), Some(slot_of(&chain, 8))]] {
        let mut file = memory([&slots[0], &slots[1]]);
        step(&mut file, &chain.collection(), Change::freeze);
        for damaged in [None, Some(0), Some(1)] {
            let mut file = Memory { bytes: file.bytes.clone(), left: None };
            if let Some(slot) = damaged {
                file.bytes[slot * SLOT + 200] ^= 1;
            }
            let want = Now::Known(2, Role::Frozen);
            assert_eq!(look(load(&mut file, &chain.collection())), want, "{damaged:?} damaged");
        }
    }
}

#[test]
fn another_collections_record_is_replaced_in_both_slots() {
    let (chain, other) = (Chain::new(1, 0), Chain::new(2, 1));
    for slots in [
        [Some(slot_of(&other, 1)), None],
        [Some(slot_of(&other, 1)), Some(slot_of(&other, 2))],
        [Some(slot_of(&chain, 1)), Some(slot_of(&other, 2))],
    ] {
        let mut file = memory([&slots[0], &slots[1]]);
        assert_eq!(look(load(&mut file, &chain.collection())), Now::OtherCollection);
        begin_and_adopt(&mut file, &chain, &genesis(1));
        for damaged in [None, Some(0), Some(1)] {
            let mut file = Memory { bytes: file.bytes.clone(), left: None };
            if let Some(slot) = damaged {
                file.bytes[slot * SLOT + 200] ^= 1;
            }
            assert_eq!(look(load(&mut file, &chain.collection())), known(0), "{damaged:?} damaged");
        }
    }
}

/// Run one write with a cut after each card call, then boot on what was
/// durable: the old record, or the new one, never a third.
fn sweep(
    slots: &[Option<Vec<u8>>; 2],
    collection: &Hash,
    new: Now,
    write: &dyn Fn(&mut RecordFile<'_, card::Card>, Read) -> Saved<()>,
) {
    let exists = slots.iter().any(Option::is_some);
    let bytes = file_of([slots[0].as_deref(), slots[1].as_deref()], FILE_BYTES);
    for steps in 1.. {
        let mut card = if exists { card_with(PATH, bytes.clone()) } else { Card::new() };
        let old = now(&mut card, collection);
        let mut file = open(&mut card);
        let before = load(&mut file, collection);
        drop(file);
        card.cut_in(steps);
        let mut file = open(&mut card);
        let saved = write(&mut file, before);
        drop(file);
        if !card.off {
            assert_eq!(saved, Saved::Saved(()), "an uncut write");
            return;
        }
        card.boot();
        let after = now(&mut card, collection);
        match saved {
            Saved::Saved(()) => assert_eq!(after, new, "cut after {steps}: Saved was lost"),
            Saved::NotSaved => assert_eq!(after, old, "cut after {steps}: NotSaved"),
            Saved::Unconfirmed => {
                assert!(after == old || after == new, "cut after {steps}: {after:?}");
            }
            Saved::Changed => panic!("cut after {steps}: nothing else writes"),
        }
        if after == old && after != new {
            let mut file = open(&mut card);
            let before = load(&mut file, collection);
            assert_eq!(write(&mut file, before), Saved::Saved(()), "cut after {steps}: no recovery");
            drop(file);
            card.boot();
            assert_eq!(now(&mut card, collection), new);
        }
    }
}

/// What the firmware that owns the Newer records reads: the newest intact
/// slot of either version. None: an empty one.
fn newest_for_v3(bytes: &[u8]) -> Option<u32> {
    let slots = [&bytes[..SLOT], &bytes[SLOT..2 * SLOT]].map(|slot| {
        (slot[..4] == *b"NHR2" && sha256(&slot[..SLOT - 32]) == slot[SLOT - 32..]).then(|| {
            let word = |at: usize| u32::from_le_bytes(slot[at..at + 4].try_into().unwrap());
            (word(8), word(4) == 1)
        })
    });
    let (sequence, empty) = match slots {
        [Some(a), Some(b)] if (a.0.wrapping_sub(b.0) as i32) < 0 => b,
        [Some(a), _] => a,
        [None, b] => b.expect("nothing stands"),
    };
    (!empty).then_some(sequence)
}

/// Torn anywhere, Forget over records of a newer firmware leaves that
/// firmware its newest one or none, never an older one.
#[test]
fn forget_never_revives_a_newer_firmwares_older_record() {
    let chain = Chain::new(1, 1);
    for (first, second, newest) in [(4, 5, 5), (5, 4, 5), (u32::MAX, 0, 0), (0, u32::MAX, 0), (9, 9, 9)] {
        for left in 0.. {
            let mut file = memory([&Some(newer(first)), &Some(newer(second))]);
            let gone = forgettable(load(&mut file, &chain.collection()));
            file.left = Some(left);
            let saved = forget::<_, HubWire>(&mut file, &gone, &mut [0; SECTOR]);
            let stands = newest_for_v3(&file.bytes);
            assert!(stands.is_none_or(|stands| stands == newest), "{first} {second}, {left} writes: {stands:?}");
            if saved == Saved::Saved(()) {
                assert_eq!(stands, None);
                // One damaged slot changes nothing.
                for slot in [0, 1] {
                    let mut bytes = file.bytes.clone();
                    bytes[slot * SLOT + 200] ^= 1;
                    assert_eq!(newest_for_v3(&bytes), None);
                }
                break;
            }
        }
    }
    for (older, newest) in [(4, 5), (u32::MAX, 0)] {
        for first in [true, false] {
            let (a, b) = if first { (older, newest) } else { (newest, older) };
            let mut file = memory([&Some(newer(a)), &Some(newer(b))]);
            let gone = forgettable(load(&mut file, &chain.collection()));
            assert_eq!(forget::<_, HubWire>(&mut file, &gone, &mut [0; SECTOR]), Saved::Saved(()));
            let at = |slot: usize| u32::from_le_bytes(file.bytes[slot * SLOT + 8..][..4].try_into().unwrap());
            let (next, last) = if first { (at(0), at(1)) } else { (at(1), at(0)) };
            assert_eq!((next, last), (newest.wrapping_add(1), newest.wrapping_add(2)), "not past the newest");
        }
    }
}

/// The same with every sector durable as it is written: a half-written slot.
fn tear(
    slots: &[Option<Vec<u8>>; 2],
    collection: &Hash,
    new: Now,
    write: &dyn Fn(&mut Memory, Read) -> Saved<()>,
) {
    for left in 1.. {
        let mut file = memory([&slots[0], &slots[1]]);
        let old = look(load(&mut file, collection));
        let before = load(&mut file, collection);
        file.left = Some(left);
        let saved = write(&mut file, before);
        file.left = None;
        let after = look(load(&mut file, collection));
        if saved == Saved::Saved(()) {
            assert_eq!(after, new);
            return;
        }
        assert!(after == old || after == new, "{left} writes: {after:?}");
    }
}

#[test]
fn a_cut_during_a_change_leaves_the_old_record_or_the_new_one() {
    fn change<'c>(
        file: &mut (impl SlotFile + ?Sized),
        before: Read,
        make: impl FnOnce(&Roster) -> Option<Change<'c>>,
    ) -> Saved<()> {
        let (Read::Roster(stored) | Read::OtherCollection(stored)) = before else {
            panic!("{before:?}")
        };
        let change = make(stored.roster()).unwrap();
        apply(file, &stored, change)
    }
    let mut chain = Chain::new(1, 2);
    let collection = chain.collection();
    let old = [Some(slot_of(&chain, u32::MAX)), Some(slot_of(&Chain::new(1, 1), u32::MAX - 1))];
    chain.push(4);
    let heads = [chain.head()];
    sweep(&old, &collection, known(3), &|file, read| {
        change(file, read, |from| Change::adopt(&WIRE, from, &heads, &chain.newest))
    });
    tear(&old, &collection, known(3), &|file, read| {
        change(file, read, |from| Change::adopt(&WIRE, from, &heads, &chain.newest))
    });
    let frozen = Now::Known(2, Role::Frozen);
    sweep(&old, &collection, frozen, &|file, read| change(file, read, Change::freeze));
    tear(&old, &collection, frozen, &|file, read| change(file, read, Change::freeze));
    let first = genesis(1);
    for old in [[None, None], [Some(slot_of(&Chain::new(2, 1), 3)), Some(slot_of(&Chain::new(2, 0), 2))]] {
        sweep(&old, &collection, known(0), &|file, read| {
            change(file, read, |from| Change::begin(&WIRE, from, &first))
        });
        tear(&old, &collection, known(0), &|file, read| {
            change(file, read, |from| Change::begin(&WIRE, from, &first))
        });
    }
}

#[test]
fn a_cut_during_forget_leaves_what_stood_or_nothing() {
    let chain = Chain::new(1, 1);
    let collection = chain.collection();
    for slots in forgettable_pairs(&chain).into_iter().step_by(2) {
        let wipe = |file: &mut RecordFile<'_, card::Card>, read| {
            forget::<_, HubWire>(file, &forgettable(read), &mut [0; SECTOR])
        };
        sweep(&slots, &collection, Now::Empty, &wipe);
    }
    for slots in forgettable_pairs(&chain) {
        tear(&slots, &collection, Now::Empty, &|file, read| {
            forget::<_, HubWire>(file, &forgettable(read), &mut [0; SECTOR])
        });
    }
}

#[test]
fn a_failed_sync_is_unconfirmed_and_never_reads_as_the_new_record() {
    let chain = Chain::new(1, 1);
    let collection = chain.collection();
    let mut card = card_with(PATH, file_of([Some(&slot_of(&chain, 1)), None], FILE_BYTES));
    for op in [Op::Sync, Op::Close] {
        card.model.faults.push(Fault::new(op, 1, u32::MAX, Effect::Errno("EIO"), 0));
    }
    let mut file = open(&mut card);
    let before = stored(&mut file, &collection);
    let frozen = Change::freeze(before.roster()).unwrap();
    assert_eq!(apply(&mut file, &before, frozen), Saved::Unconfirmed);
    assert_eq!(look(load(&mut file, &collection)), Now::Failed);
    drop(file);
    card.model.faults.clear();
    card.boot();
    assert_eq!(now(&mut card, &collection), known(1));
}

/// Every failed call of a change that copies the old slot, and of Forget over
/// records of this firmware and a newer one: no read shows it half done.
#[test]
fn a_failed_call_never_lets_unsynced_bytes_be_read() {
    let chain = Chain::new(1, 1);
    let collection = chain.collection();
    let card = |slots: &[Option<Vec<u8>>; 2]| {
        card_with(PATH, file_of([slots[0].as_deref(), slots[1].as_deref()], FILE_BYTES))
    };
    let frozen = Now::Known(1, Role::Frozen);
    let plain = [Some(slot_of(&chain, 1)), None];
    let now = |card: &mut Card| now(card, &collection);
    faults(&|| card(&plain), &now, Now::Failed, frozen, &|card, arm| {
        let before = stored(&mut open(card), &collection);
        arm(card);
        apply(&mut open(card), &before, Change::freeze(before.roster()).unwrap())
    });
    for slots in [plain.clone(), [Some(slot_of(&chain, 4)), Some(newer(5))], [Some(newer(5)), Some(newer(4))]] {
        faults(&|| card(&slots), &now, Now::Failed, Now::Empty, &|card, arm| {
            let gone = forgettable(load(&mut open(card), &collection));
            arm(card);
            forget::<_, HubWire>(&mut open(card), &gone, &mut [0; SECTOR])
        });
    }
}

/// The same owner, after its copy failed part way and its close too.
#[test]
fn an_unfinished_copy_is_not_read_by_its_own_owner() {
    let chain = Chain::new(1, 1);
    let collection = chain.collection();
    let mut card = card_with(PATH, file_of([Some(&newer(1)), Some(&newer(2))], FILE_BYTES));
    let gone = forgettable(load(&mut open(&mut card), &collection));
    // Both slots take 2*66 reads, the first copy 67 with its barrier, the second
    // copy two before this; its retry fails at once.
    let read_at = 3 * (SLOT / SECTOR) + 4;
    card.model.faults.push(Fault::new(Op::Read, read_at as u32, 2, Effect::Errno("EIO"), 0));
    card.model.faults.push(Fault::new(Op::Close, 1, u32::MAX, Effect::Errno("EIO"), 0));
    let mut file = open(&mut card);
    assert_eq!(forget::<_, HubWire>(&mut file, &gone, &mut [0; SECTOR]), Saved::Unconfirmed);
    assert_eq!(look(load(&mut file, &collection)), Now::Failed);
}

/// Wherever one sync fails, the retry still reads the record it copies.
#[test]
fn one_failed_sync_is_settled_before_the_retry() {
    let chain = Chain::new(1, 1);
    let collection = chain.collection();
    for failed in 1..=2 {
        let mut card = card_with(PATH, file_of([Some(&slot_of(&chain, 1)), None], FILE_BYTES));
        card.model.faults.push(Fault::new(Op::Sync, failed, 1, Effect::Errno("EIO"), 0));
        let mut file = open(&mut card);
        let before = stored(&mut file, &collection);
        let frozen = Change::freeze(before.roster()).unwrap();
        assert_eq!(apply(&mut file, &before, frozen), Saved::Saved(()), "sync {failed}");
        drop(file);
        card.boot();
        let want = Now::Known(1, Role::Frozen);
        assert_eq!(now(&mut card, &collection), want);
    }
}

/// While bytes may be unsynced, a refused change claims nothing of the old record.
#[test]
fn a_change_for_another_roster_is_unconfirmed_while_bytes_may_be_unsynced() {
    let chain = Chain::new(1, 1);
    let mut card = card_with(PATH, file_of([Some(&slot_of(&chain, 1)), None], FILE_BYTES));
    let before = stored(&mut open(&mut card), &chain.collection());
    for op in [Op::Sync, Op::Close] {
        card.model.faults.push(Fault::new(op, 1, u32::MAX, Effect::Errno("EIO"), 0));
    }
    let frozen = Change::freeze(before.roster()).unwrap();
    assert_eq!(apply(&mut open(&mut card), &before, frozen), Saved::Unconfirmed);
    let stale = Change::freeze(&empty_known(&Chain::new(1, 0))).unwrap();
    assert_eq!(apply(&mut open(&mut card), &before, stale), Saved::Unconfirmed, "another roster's");
}

#[test]
fn forget_reports_a_second_slot_it_could_not_write() {
    let chain = Chain::new(1, 1);
    let mut file = memory([&Some(newer(3)), &Some(newer(4))]);
    let gone = forgettable(load(&mut file, &chain.collection()));
    // The first slot's sectors, and one of the second's.
    file.left = Some(SLOT / SECTOR + 1);
    assert_eq!(forget::<_, HubWire>(&mut file, &gone, &mut [0; SECTOR]), Saved::Unconfirmed);
}

/// Write a record with a hand-over in progress, by the real store, under
/// HUB_RECORD_OUT.
#[test]
#[ignore = "tools/hub-upgrade-check.py writes its card with this"]
fn write_the_upgrade_record() {
    let chain = Chain::new(1, 2);
    let (successor, wraps) = chain.stage(3);
    let wraps: Vec<&[u8]> = wraps.iter().map(Vec::as_slice).collect();
    let mut card = Card::new();
    let mut file = open(&mut card);
    begin_and_adopt(&mut file, &chain, &genesis(1));
    step(&mut file, &chain.collection(), |from| Change::stage(&WIRE, from, &successor, &wraps));
    drop(file);
    support::export(&card, "nhr");
}

/// Save one change over what `file` holds: what a read must hold to be it.
fn wrote<'c>(
    file: &mut Memory,
    collection: &Hash,
    change: impl FnOnce(&Roster) -> Option<Change<'c>>,
) -> Wrote {
    let before = stored(file, collection);
    match save::<_, HubWire>(file, &before, &change(before.roster()).expect("a valid change"), &mut [0xff; SECTOR]) {
        Saved::Saved(wrote) => wrote,
        other => panic!("{other:?}"),
    }
}

/// Each save's sequence, by slot, from the file's bytes.
fn sequences(file: &Memory) -> [u32; 2] {
    [0, 1].map(|slot| u32::from_le_bytes(file.bytes[slot * SLOT + 8..][..4].try_into().unwrap()))
}

/// A read after a held save is that save's record only on the slot it chose:
/// not an older or empty record, nor a later save beside it, for one slot or
/// a mirrored two.
#[test]
fn a_read_after_a_save_is_that_save_only_where_it_chose() {
    let chains: Vec<Chain> = (0..4).map(|versions| Chain::new(1, versions)).collect();
    let adopt = |version: usize| {
        let chain = &chains[version];
        move |from: &Roster| Change::adopt(&WIRE, from, &chain.heads[version..], &chain.newest)
    };
    let collection = chains[0].collection();
    let mut file = Memory::new([None, None], FILE_BYTES);
    begin_and_adopt(&mut file, &chains[1], &genesis(1));
    let mut first = None;
    for (name, mirrored) in [("one slot", false), ("mirrored", true)] {
        let mut older = Memory { bytes: file.bytes.clone(), left: None };
        let saved = if mirrored { wrote(&mut file, &collection, Change::freeze) } else { wrote(&mut file, &collection, adopt(2)) };
        assert!(stored(&mut file, &collection).holds(saved), "{name}: the save's own record");
        assert!(!stored(&mut older, &collection).holds(saved), "{name}: an older record");
        let mut empty = Memory::new([None, None], FILE_BYTES);
        assert!(!stored(&mut empty, &collection).holds(saved), "{name}: an empty record");
        if !mirrored {
            // The next save goes to the other slot and leaves this one whole.
            let mut beside = Memory { bytes: file.bytes.clone(), left: None };
            wrote(&mut beside, &collection, adopt(3));
            assert!(!stored(&mut beside, &collection).holds(saved), "a later save beside it");
            first = Some(saved);
        }
    }
    assert!(!stored(&mut file, &collection).holds(first.unwrap()), "a save the Freeze replaced");
}

/// A Freeze mirrored from slot 0 at sequence 1 ends on slot 0 at 3. Another
/// path to slot 0 at 3, two adopts, leaves an unfrozen roster of the same
/// collection there. That record is not the Freeze.
#[test]
fn another_roster_where_a_mirrored_freeze_ended_is_not_that_freeze() {
    let chains: Vec<Chain> = (0..3).map(|versions| Chain::new(1, versions)).collect();
    let collection = chains[0].collection();
    let mut frozen = Memory::new([None, None], FILE_BYTES);
    begin_and_adopt(&mut frozen, &chains[0], &genesis(1));
    let mut adopted = Memory { bytes: frozen.bytes.clone(), left: None };
    assert_eq!(sequences(&frozen), [1, 0]);
    let freeze = wrote(&mut frozen, &collection, Change::freeze);
    for version in [1, 2] {
        let chain = &chains[version];
        wrote(&mut adopted, &collection, |from| Change::adopt(&WIRE, from, &chain.heads[version..], &chain.newest));
    }
    assert_eq!((sequences(&frozen), sequences(&adopted)), ([3, 2], [3, 2]));
    assert!(stored(&mut frozen, &collection).holds(freeze), "the Freeze's own record");
    assert!(!stored(&mut adopted, &collection).holds(freeze), "another roster where the Freeze ended");
}

/// Reads of the sector that holds byte `at` flip it, past the first `clean`:
/// once, or on every read from then on. The card's bytes stay whole.
struct Flips {
    file: Memory,
    at: usize,
    clean: usize,
    once: bool,
    reads: usize,
}

impl SlotFile for Flips {
    fn begin(&mut self, write: bool) -> Begin {
        self.file.begin(write)
    }
    fn end(&mut self) {
        self.file.end();
    }
    fn read(&mut self, sector: usize, output: &mut Sector) -> bool {
        let read = self.file.read(sector, output);
        if sector == self.at / SECTOR {
            self.reads += 1;
            if self.reads > self.clean && !(self.once && self.reads > self.clean + 1) {
                output[self.at % SECTOR] ^= 1;
            }
        }
        read
    }
    fn make(&mut self, zeros: &Sector) -> bool {
        self.file.make(zeros)
    }
    fn write(&mut self, sector: usize, bytes: &Sector) -> bool {
        self.file.write(sector, bytes)
    }
    fn commit(&mut self) -> bool {
        self.file.commit()
    }
    fn durable(&self) -> bool {
        self.file.durable()
    }
}

/// A Freeze writes slot 0 and mirrors it into slot 1 from what slot 0 reads
/// back. One byte flipped in that copy, the frozen flag or a head the read
/// does not cross-check, is not saved: the copy is tried again and holds the
/// Freeze, or, flipped on every read, the save is unconfirmed and slot 0
/// still reads as the Freeze.
#[test]
fn a_mirror_holds_only_the_bytes_its_first_slot_confirmed() {
    let chain = Chain::new(1, 3);
    let collection = chain.collection();
    let mut file = Memory::new([None, None], FILE_BYTES);
    begin_and_adopt(&mut file, &chain, &genesis(1));
    assert_eq!(sequences(&file), [1, 2]);
    // Slot 0 against slot 1, apart from the sequence and the checksum.
    let fields = |bytes: &[u8]| [bytes[..8].to_vec(), bytes[12..SLOT - 32].to_vec()];
    let frozen = |file: &mut Memory| matches!(stored(file, &collection).roster(),
        Roster::Known(known) if known.role() == Role::Frozen);
    for (field, at) in [("the frozen flag", 50), ("the first head", 96)] {
        for once in [true, false] {
            let name = format!("{field}, {}", if once { "once" } else { "on every read" });
            // Sector 0 of slot 0 is read clean twice: before the write, and back after it.
            let mut flips = Flips { file: Memory { bytes: file.bytes.clone(), left: None }, at, clean: 2, once, reads: 0 };
            let before = stored(&mut flips.file, &collection);
            let freeze = Change::freeze(before.roster()).expect("a known roster");
            let saved = save::<_, HubWire>(&mut flips, &before, &freeze, &mut [0xff; SECTOR]);
            assert!(flips.reads > 2, "{name}: the copy did not read slot 0");
            let mut card = flips.file;
            if once {
                let Saved::Saved(wrote) = saved else { panic!("{name}: {saved:?}") };
                assert!(stored(&mut card, &collection).holds(wrote), "{name}: the save's own record");
                assert_eq!(fields(&card.bytes[SLOT..2 * SLOT]), fields(&card.bytes[..SLOT]), "{name}: the mirror is the Freeze");
            } else {
                assert_eq!(saved, Saved::Unconfirmed, "{name}: unconfirmed");
            }
            assert!(frozen(&mut card), "{name}: the card holds the Freeze");
        }
    }
}

/// A change is built on the slot that was read. One byte flipped in reading
/// that slot, in the newest body or in a head the read does not cross-check,
/// is never saved: the copy is tried again and the card holds what a clean
/// save holds, or, flipped on every read, the save is unconfirmed and the
/// record that was read still stands.
#[test]
fn a_change_is_built_only_on_the_bytes_its_slot_confirmed() {
    let chain = Chain::new(1, 3);
    let collection = chain.collection();
    let mut next = chain.clone();
    next.push(1);
    let (successor, wraps) = chain.stage(1);
    let wraps: Vec<&[u8]> = wraps.iter().map(Vec::as_slice).collect();
    let start = transcript(&collection, 1, 0, 11);
    let mut known = Memory::new([None, None], FILE_BYTES);
    begin_and_adopt(&mut known, &chain, &genesis(1));
    let mut joining = Memory { bytes: known.bytes.clone(), left: None };
    step(&mut joining, &collection, |from| Change::join(&WIRE, from, &start));
    let cases = [
        ("a Freeze, the newest body", 2226),
        ("a Freeze, the first head", 96),
        ("an Adopt, the first head", 96),
        ("a Stage, the first head", 96),
        ("a Join, the first head", 96),
        ("a Settle, the first head", 96),
    ];
    for (name, at) in cases {
        let change = |from: &Roster| match &name[..5] {
            "a Fre" => Change::freeze(from),
            "an Ad" => Change::adopt(&WIRE, from, &next.heads[4..], &next.newest),
            "a Sta" => Change::stage(&WIRE, from, &successor, &wraps),
            "a Joi" => Change::join(&WIRE, from, &start),
            _ => Change::settle(from),
        };
        let file = if name.starts_with("a Settle") { &joining } else { &known };
        let [first, second] = sequences(file);
        let base = usize::from(second > first) * SLOT;
        let mut clean = Memory { bytes: file.bytes.clone(), left: None };
        let before = stored(&mut clean, &collection);
        assert_eq!(apply(&mut clean, &before, change(before.roster()).expect(name)), Saved::Saved(()), "{name}");
        for once in [true, false] {
            let case = format!("{name}, {}", if once { "once" } else { "on every read" });
            // The slot is read clean once, before the write.
            let mut flips = Flips { file: Memory { bytes: file.bytes.clone(), left: None }, at: base + at, clean: 1, once, reads: 0 };
            let before = stored(&mut flips.file, &collection);
            let saved = save::<_, HubWire>(&mut flips, &before, &change(before.roster()).expect(name), &mut [0xff; SECTOR]);
            assert!(flips.reads > 1, "{case}: the change did not read its slot");
            let mut card = flips.file;
            if once {
                assert!(card.bytes == clean.bytes, "{case}: the card holds the clean save");
                let Saved::Saved(wrote) = saved else { panic!("{case}: {saved:?}") };
                assert!(stored(&mut card, &collection).holds(wrote), "{case}: the save's own record");
            } else {
                assert_eq!(saved, Saved::Unconfirmed, "{case}: unconfirmed");
                assert!(card.bytes[base..][..SLOT] == file.bytes[base..][..SLOT], "{case}: the slot that was read");
                assert_eq!(stored(&mut card, &collection).roster(), before.roster(), "{case}: the record that was read");
            }
        }
    }
}

/// Downgrade protection against founder build 268efe6d (`LAYOUT.latest = 2`,
/// `role <= 2`): any slot carrying `Role::Kept` must be written with format
/// version 3 so 268efe6d takes its `Read::Newer` fail-closed path rather than
/// rejecting role 3 as corrupt (which with a torn alternate slot would read
/// `Empty` and allow genesis reset without Forget). Non-Kept slots keep format
/// 1 (epoch 0) or 2 (rotated), and a torn follow-up write after Kept never
/// reads as `Empty` on the new firmware.
#[test]
fn kept_slot_uses_format_3_so_founder_fails_closed_and_torn_follow_up_keeps_kept() {
    #[derive(Debug, Eq, PartialEq)]
    enum FounderRead {
        Newer,
        ValidSlot(usize),
        Empty,
    }
    // Mirrors 268efe6d hub_slots::scan (latest = 2) + hub_roster_state::read:
    // intact slot with version not in 1..=2 => Newer; intact slot with role > 2 => corrupt.
    let founder_read = |bytes: &[u8]| -> FounderRead {
        let mut newer = [false; 2];
        let mut valid = [false; 2];
        let mut seqs = [0u32; 2];
        for i in 0..2 {
            let slot = &bytes[i * SLOT..(i + 1) * SLOT];
            if &slot[..4] != b"NHR2" || sha256(&slot[..SLOT - 32]) != slot[SLOT - 32..] {
                continue;
            }
            let version = u32::from_le_bytes(slot[4..8].try_into().unwrap());
            seqs[i] = u32::from_le_bytes(slot[8..12].try_into().unwrap());
            if !(1..=2).contains(&version) {
                newer[i] = true;
            } else if slot[49] <= 2 {
                valid[i] = true;
            }
        }
        if newer != [false; 2] {
            return FounderRead::Newer;
        }
        match (valid[0], valid[1]) {
            (false, false) => FounderRead::Empty,
            (true, false) => FounderRead::ValidSlot(0),
            (false, true) => FounderRead::ValidSlot(1),
            (true, true) => FounderRead::ValidSlot(usize::from(seqs[1].wrapping_sub(seqs[0]) < 0x8000_0000)),
        }
    };
    let slot_version = |bytes: &[u8], idx: usize| -> u32 {
        u32::from_le_bytes(bytes[idx * SLOT + 4..idx * SLOT + 8].try_into().unwrap())
    };
    let active_slot = |file: &Memory| -> usize {
        let [s0, s1] = sequences(file);
        usize::from(s1 > s0)
    };

    let chain = Chain::new(1, 0);
    let collection = chain.collection();
    let mut file = Memory::new([None; 2], FILE_BYTES);
    let first = genesis(1);
    step(&mut file, &collection, |from| Change::begin(&WIRE, from, &first));
    assert_eq!(slot_version(&file.bytes, active_slot(&file)), 1, "genesis stays format 1");

    let (s1, w1) = chain.stage(1);
    let w1_refs = [w1[0].as_slice()];
    step(&mut file, &collection, |from| Change::stage(&WIRE, from, &s1, &w1_refs));
    assert_eq!(slot_version(&file.bytes, active_slot(&file)), 1, "staged stays format 1");

    let b1 = WIRE.successor(&s1).unwrap();
    let h1 = [sha256(b1)];
    step(&mut file, &collection, |from| Change::adopt(&WIRE, from, &h1, b1));
    let kept_idx = active_slot(&file);
    let other_idx = 1 - kept_idx;
    assert_eq!(slot_version(&file.bytes, kept_idx), 3, "Kept slot must use format 3");
    assert!(matches!(stored(&mut file, &collection).roster(), Roster::Known(c) if c.version() == 1 && c.role() == Role::Kept));

    // 1. Both slots intact ([Kept v3, Staged v1]): founder 268efe6d fails closed with Newer
    //    (must NOT fall back to the older Staged slot).
    assert_eq!(founder_read(&file.bytes), FounderRead::Newer, "founder must fail closed with Newer");

    // 2. Inactive slot torn (exact downgrade repro): new firmware keeps Kept v1, and
    //    founder 268efe6d fails closed with Newer (never Empty).
    let mut torn_inactive = Memory { bytes: file.bytes.clone(), left: None };
    torn_inactive.bytes[other_idx * SLOT + 128] ^= 1;
    assert!(matches!(stored(&mut torn_inactive, &collection).roster(), Roster::Known(c) if c.version() == 1 && c.role() == Role::Kept));
    assert_eq!(founder_read(&torn_inactive.bytes), FounderRead::Newer, "founder must fail closed with Newer when alternate slot is torn");

    // 3. Interrupted next stage after Kept tears the alternate slot: new firmware
    //    still reads Kept v1 (never Empty), and founder still fails closed with Newer.
    let mut chain1 = Chain::new(1, 0);
    chain1.heads.push(h1[0]);
    let (s2, w2) = chain1.stage(1);
    let w2_refs = [w2[0].as_slice()];
    let mut cut_after = Memory { bytes: file.bytes.clone(), left: Some(5) };
    let before_cut = stored(&mut Memory { bytes: file.bytes.clone(), left: None }, &collection);
    let stage2 = Change::stage(&WIRE, before_cut.roster(), &s2, &w2_refs).unwrap();
    assert_ne!(apply(&mut cut_after, &before_cut, stage2), Saved::Saved(()));
    cut_after.left = None;
    assert!(matches!(stored(&mut cut_after, &collection).roster(), Roster::Known(c) if c.version() == 1 && c.role() == Role::Kept));
    assert_eq!(founder_read(&cut_after.bytes), FounderRead::Newer);

    // 4. Non-Kept saves keep founder-compatible versions: staging s2 writes format 1;
    //    a non-staged adopt writes format 1; rotating to epoch 1 writes format 2.
    step(&mut file, &collection, |from| Change::stage(&WIRE, from, &s2, &w2_refs));
    assert_eq!(slot_version(&file.bytes, active_slot(&file)), 1, "staging over Kept writes format 1");
    let mut alt_core = chain1.next(1);
    alt_core.devices = 3;
    let alt_body = alt_core.body();
    let alt_head = [sha256(&alt_body)];
    step(&mut file, &collection, |from| Change::adopt(&WIRE, from, &alt_head, &alt_body));
    assert_eq!(slot_version(&file.bytes, active_slot(&file)), 1, "plain epoch-0 adopt writes format 1");

    // Rotate to epoch 1 -> format 2, then stage & adopt in epoch 1 -> Kept uses format 3.
    let mut rot_core = Core::next(collection, alt_head[0], 2, 3);
    rot_core.manifest = true;
    rot_core.epoch = 1;
    rot_core.devices = 1;
    let rot_signed = signed(&rot_core.body());
    let rot_head = sha256(WIRE.successor(&rot_signed).unwrap());
    step(&mut file, &collection, |from| Change::rotate(&WIRE, from, &rot_signed, &rot_head, &mut AcceptRemoval));
    assert_eq!(slot_version(&file.bytes, active_slot(&file)), 2, "rotated non-Kept slot writes format 2");

    let wrap_rot = wrap(1, 4);
    let mut ep1_add = Core::next(collection, rot_head, 1, 4);
    ep1_add.epoch = 1;
    ep1_add.commitments = vec![(1, 4, sha256(&wrap_rot))];
    let ep1_signed = signed(&ep1_add.body());
    let ep1_wraps = [wrap_rot.as_slice()];
    step(&mut file, &collection, |from| Change::stage(&WIRE, from, &ep1_signed, &ep1_wraps));
    assert_eq!(slot_version(&file.bytes, active_slot(&file)), 2, "rotated staged slot writes format 2");
    let ep1_body = WIRE.successor(&ep1_signed).unwrap();
    let ep1_head = [sha256(ep1_body)];
    step(&mut file, &collection, |from| Change::adopt(&WIRE, from, &ep1_head, ep1_body));
    let ep1_kept = active_slot(&file);
    assert_eq!(slot_version(&file.bytes, ep1_kept), 3, "rotated Kept slot must use format 3");
    assert!(matches!(stored(&mut file, &collection).roster(), Roster::Known(c) if c.version() == 4 && c.epoch() == 1 && c.role() == Role::Kept));
    file.bytes[(1 - ep1_kept) * SLOT + 128] ^= 1;
    assert_eq!(founder_read(&file.bytes), FounderRead::Newer, "founder fails closed on rotated Kept v3 too");
    assert!(matches!(stored(&mut file, &collection).roster(), Roster::Known(c) if c.version() == 4 && c.epoch() == 1 && c.role() == Role::Kept));
}

#[test]
fn code_join_cannot_look_empty_to_the_previous_reader() {
    let first = genesis(1);
    let collection = sha256(&first);
    let mut envelope = vec![0xff];
    envelope.extend_from_slice(&[9; 16]);
    envelope.extend_from_slice(&transcript(&collection, 0, 0, 9));
    let mut file = Memory::new([None; 2], FILE_BYTES);
    step(&mut file, &collection, |from| Change::join(&WIRE, from, &envelope));

    for next in [false, true] {
        if next {
            // Resume from the pairing-only preview's older envelope.
            let [a, b] = sequences(&file);
            let active = usize::from(b > a);
            let slot = &mut file.bytes[active * SLOT..(active + 1) * SLOT];
            seal(slot, b"NHR2", 1, [a, b][active]);
            step(&mut file, &collection, |from| Change::begin(&WIRE, from, &first));
        }
        let [a, b] = sequences(&file);
        let active = usize::from(b > a);
        let mut torn = Memory { bytes: file.bytes.clone(), left: None };
        torn.bytes[(1 - active) * SLOT] ^= 1;
        let slot = &torn.bytes[active * SLOT..(active + 1) * SLOT];
        assert_eq!(sha256(&slot[..SLOT - 32]), slot[SLOT - 32..]);
        let version = u32::from_le_bytes(slot[4..8].try_into().unwrap());
        // The previous reader checks the intact slot's version before parsing its payload.
        assert!(version > 3, "older reader must refuse the intact join");
        let state = stored(&mut torn, &collection);
        let mut work = Work { part: &mut [0; PART], sector: &mut [0; SECTOR] };
        assert_eq!(piece::<_, HubWire>(&mut torn, &state, Piece::Staged, &mut work), Some(envelope.as_slice()));
    }
}

/// Build an authentic 16,896 B `NHR1` slot (v1 geometry: 8,192 B/slot, PART=2,560, MAX_WRAP=265)
/// from an `NHR2` slot generated by our helpers, proving exact v1 backward compatibility.
fn nhr2_slot_to_nhr1(nhr2: &[u8], sequence: u32) -> Vec<u8> {
    let mut v1 = vec![0u8; V1_SLOT_BYTES];
    v1[12..NEWEST].copy_from_slice(&nhr2[12..NEWEST]);
    v1[NEWEST..NEWEST + V1_PART].copy_from_slice(&nhr2[NEWEST..NEWEST + V1_PART]);
    let v1_staged = NEWEST + V1_PART;
    v1[v1_staged..v1_staged + V1_PART].copy_from_slice(&nhr2[STAGED..STAGED + V1_PART]);
    let v1_wraps = v1_staged + V1_PART;
    let v1_wrap_bytes = 2 + V1_MAX_WRAP + 1;
    v1[v1_wraps..v1_wraps + 2].copy_from_slice(&nhr2[WRAPS..WRAPS + 2]);
    for i in 0..2 {
        v1[v1_wraps + 2 + i * v1_wrap_bytes..][..v1_wrap_bytes]
            .copy_from_slice(&nhr2[WRAPS + 2 + i * WRAP_BYTES..][..v1_wrap_bytes]);
    }
    let version = u32::from_le_bytes(nhr2[4..8].try_into().unwrap());
    seal(&mut v1, b"NHR1", version, sequence);
    v1
}

/// Suite 2 wire adapter accepting full Suite 2 payload sizes up to `MAX_*_V2`
/// and `MAX_WRAP = 1,408` to prove `NHR2` stores and restores them cleanly.
struct Suite2Wire {
    collection: Hash,
    heads: Vec<Hash>,
    wraps: [Vec<u8>; 2],
}

impl Wire for Suite2Wire {
    type Digest = hub_wire::Sha256;

    fn locator(&self, _: &[u8]) -> Option<newt_core::hub_wire::Place> { None }
    fn envelope(&self, _: &[u8]) -> Option<newt_core::hub_wire::Header> { None }
    fn authority(&self, _: &[u8]) -> Option<[u8; 16]> { Some([1; 16]) }

    fn genesis(&self, bytes: &[u8]) -> bool {
        bytes.len() == MAX_GENESIS_V2 && bytes[0] == 0xa1
    }

    fn body(&self, bytes: &[u8]) -> Option<newt_core::hub_wire::Body> {
        if bytes.len() != MAX_BODY_V2 || bytes[0] != 0xa2 {
            return None;
        }
        let version = u64::from(bytes[1]);
        let kind = u64::from(bytes[2]);
        let mut parent = [0u8; 32];
        parent.copy_from_slice(&bytes[4..36]);
        let count = usize::from(bytes[3]);
        let mut issued = [[0u8; 32]; 2];
        for (i, slot) in issued.iter_mut().enumerate().take(count) {
            *slot = sha256(&self.wraps[i]);
        }
        Some(newt_core::hub_wire::Body {
            collection: self.collection,
            parent,
            kind,
            version,
            epoch: 0,
            manifest: false,
            issued,
            issued_count: count,
        })
    }

    fn successor<'a>(&self, bytes: &'a [u8]) -> Option<&'a [u8]> {
        (bytes.len() == MAX_SUCCESSOR_V2 && bytes[0] == 0xa3).then(|| &bytes[68..])
    }

    fn wrap(&self, bytes: &[u8]) -> bool {
        bytes.len() == MAX_WRAP && (bytes == self.wraps[0].as_slice() || bytes == self.wraps[1].as_slice())
    }

    fn transcript(&self, bytes: &[u8]) -> Option<PairStart> {
        (bytes.len() == MAX_TRANSCRIPT_V2 && bytes[0] == 0xa4).then_some(PairStart {
            collection: self.collection,
            version: 1,
            epoch: 0,
        })
    }
}

#[test]
fn nhr2_stores_full_suite2_wire_sizes_and_wraps_through_power_cuts() {
    let mut genesis_bytes = vec![0x11u8; MAX_GENESIS_V2];
    genesis_bytes[0] = 0xa1;
    let collection = sha256(&genesis_bytes);
    let mut wrap0 = vec![0x31u8; MAX_WRAP];
    wrap0[0] = 0x50;
    let mut wrap1 = vec![0x32u8; MAX_WRAP];
    wrap1[0] = 0x51;

    let make_body = |version: u8, kind: u8, parent: Hash, wraps: u8| {
        let mut b = vec![0x22u8; MAX_BODY_V2];
        b[0] = 0xa2;
        b[1] = version;
        b[2] = kind;
        b[3] = wraps;
        b[4..36].copy_from_slice(&parent);
        b
    };
    let b1 = make_body(1, 1, collection, 0);
    let h1 = sha256(&b1);
    let b2 = make_body(2, 3, h1, 2);
    let h2 = sha256(&b2);
    let mut succ2 = vec![0x44u8; MAX_SUCCESSOR_V2];
    succ2[0] = 0xa3;
    succ2[68..].copy_from_slice(&b2);
    let mut xscript = vec![0x55u8; MAX_TRANSCRIPT_V2];
    xscript[0] = 0xa4;

    let wire = Suite2Wire { collection, heads: vec![collection, h1, h2], wraps: [wrap0.clone(), wrap1.clone()] };
    let mut file = Memory::new([None; 2], FILE_BYTES);
    let read_s2 = |file: &mut Memory| {
        let Read::Roster(stored) = read(file, &wire, &collection, &mut Work { part: &mut [0; PART], sector: &mut [0; SECTOR] }) else {
            panic!("expected Roster");
        };
        stored
    };

    // 1. Begin with 1,377 B genesis, adopt 12,993 B body.
    let s0 = read_s2(&mut file);
    let c0 = Change::begin(&wire, s0.roster(), &genesis_bytes).expect("suite 2 genesis");
    assert!(matches!(save::<_, Suite2Wire>(&mut file, &s0, &c0, &mut [0; SECTOR]), Saved::Saved(_)));
    let s1 = read_s2(&mut file);
    let h1s = [h1];
    let c1 = Change::adopt(&wire, s1.roster(), &h1s, &b1).expect("suite 2 body");
    assert!(matches!(save::<_, Suite2Wire>(&mut file, &s1, &c1, &mut [0; SECTOR]), Saved::Saved(_)));

    // 2. Stage 13,061 B successor + two 1,408 B wraps through a power-cut sweep.
    let base = file.bytes.clone();
    let s2_before = read_s2(&mut file);
    let wrap_refs = [wrap0.as_slice(), wrap1.as_slice()];
    let stage = Change::stage(&wire, s2_before.roster(), &succ2, &wrap_refs).expect("suite 2 stage");
    let mut completed = false;
    for left in 0..=70 {
        let mut cut = Memory { bytes: base.clone(), left: Some(left) };
        let outcome = save::<_, Suite2Wire>(&mut cut, &s2_before, &stage, &mut [0; SECTOR]);
        cut.left = None;
        let after = read_s2(&mut cut);
        let mut work = Work { part: &mut [0; PART], sector: &mut [0; SECTOR] };
        match after.roster() {
            Roster::Known(c) if c.version() == 1 && c.role() == Role::None => {
                assert_eq!(piece::<_, Suite2Wire>(&mut cut, &after, Piece::Newest, &mut work), Some(b1.as_slice()));
            }
            Roster::Known(c) if c.version() == 1 && c.role() == Role::Staged => {
                assert_eq!(piece::<_, Suite2Wire>(&mut cut, &after, Piece::Newest, &mut work), Some(b1.as_slice()));
                assert_eq!(piece::<_, Suite2Wire>(&mut cut, &after, Piece::Staged, &mut work), Some(succ2.as_slice()));
                assert_eq!(piece::<_, Suite2Wire>(&mut cut, &after, Piece::Wrap(0), &mut work), Some(wrap0.as_slice()));
                assert_eq!(piece::<_, Suite2Wire>(&mut cut, &after, Piece::Wrap(1), &mut work), Some(wrap1.as_slice()));
                if let Saved::Saved(wrote) = outcome {
                    assert!(after.holds(wrote));
                    file = cut;
                    completed = true;
                    break;
                }
            }
            other => panic!("unexpected state at cut {left}: {other:?}"),
        }
    }
    assert!(completed, "suite 2 stage must complete");

    // 3. Adopt staged -> Kept (holds 12,993 B newest + 13,061 B kept + two 1,408 B wraps simultaneously!),
    //    then join with 3,596 B transcript, then settle.
    let s3 = read_s2(&mut file);
    let h2s = [h2];
    let c_keep = Change::adopt(&wire, s3.roster(), &h2s, &b2).expect("suite 2 kept");
    assert!(matches!(save::<_, Suite2Wire>(&mut file, &s3, &c_keep, &mut [0; SECTOR]), Saved::Saved(_)));
    let s4 = read_s2(&mut file);
    assert!(matches!(s4.roster(), Roster::Known(c) if c.version() == 2 && c.role() == Role::Kept));
    let mut work = Work { part: &mut [0; PART], sector: &mut [0; SECTOR] };
    assert_eq!(piece::<_, Suite2Wire>(&mut file, &s4, Piece::Newest, &mut work), Some(b2.as_slice()));
    assert_eq!(piece::<_, Suite2Wire>(&mut file, &s4, Piece::Staged, &mut work), Some(succ2.as_slice()));
    assert_eq!(piece::<_, Suite2Wire>(&mut file, &s4, Piece::Wrap(0), &mut work), Some(wrap0.as_slice()));
    assert_eq!(piece::<_, Suite2Wire>(&mut file, &s4, Piece::Wrap(1), &mut work), Some(wrap1.as_slice()));

    let mut joining_file = Memory::new([None; 2], FILE_BYTES);
    let empty = read_s2(&mut joining_file);
    let c_join = Change::join(&wire, empty.roster(), &xscript).expect("suite 2 transcript");
    assert!(matches!(save::<_, Suite2Wire>(&mut joining_file, &empty, &c_join, &mut [0; SECTOR]), Saved::Saved(_)));
    let joined = read_s2(&mut joining_file);
    assert_eq!(piece::<_, Suite2Wire>(&mut joining_file, &joined, Piece::Staged, &mut work), Some(xscript.as_slice()));
    assert_eq!(wire.heads.len(), 3);
}

#[test]
fn nhr1_reads_transparently_and_migrates_atomically_to_nhr2_through_every_cut() {
    let chain = Chain::new(1, 2);
    let collection = chain.collection();
    let (successor, wraps) = chain.stage(3);
    let wrap_refs: Vec<&[u8]> = wraps.iter().map(Vec::as_slice).collect();

    // 1. Transparent read of authentic 16,896 B NHR1 files in plain, staged, kept, joining, and frozen states.
    for (name, nhr2_slot, expected_now) in [
        ("plain", slot_of(&chain, 5), Now::Known(2, Role::None)),
        ("staged", staged_slot(&chain, 3, 6), Now::Known(2, Role::Staged)),
        ("kept", kept_slot(&chain, 3, 7), Now::Known(3, Role::Kept)),
        ("joining", joining_slot(&chain, 8), Now::Known(2, Role::Joining)),
        ("frozen", frozen_slot(&chain, 9), Now::Known(2, Role::Frozen)),
    ] {
        let v1_slot = nhr2_slot_to_nhr1(&nhr2_slot, 5);
        let v1_bytes = file_of([Some(&v1_slot), None], V1_FILE_BYTES);
        assert_eq!(v1_bytes.len(), 16_896);
        let mut card = card_with(PATH, v1_bytes.clone());
        let state = stored(&mut open(&mut card), &collection);
        let observed = match state.roster() {
            Roster::Known(c) => Now::Known(c.version(), c.role()),
            Roster::Joining { .. } => Now::Joining,
            Roster::Empty => Now::Empty,
        };
        assert_eq!(observed, expected_now, "{name}");
        assert_eq!(card.writes, 0, "{name}: reading NHR1 must not write");
        assert_eq!(card.model.files[PATH].durable, v1_bytes, "{name}: NHR1 stays byte-identical on read");

        let mut work = Work { part: &mut [0; PART], sector: &mut [0; SECTOR] };
        let mut h = [[0u8; 32]; 4];
        assert!(heads::<_, HubWire>(&mut open(&mut card), &state, 0, &mut h, work.sector), "{name}: heads");
        assert_eq!(h[0], collection, "{name}: collection head");
        assert_eq!(h[1], chain.heads[1], "{name}: head 1");
        assert_eq!(h[2], chain.heads[2], "{name}: head 2");
        if name == "staged" {
            assert_eq!(piece::<_, HubWire>(&mut open(&mut card), &state, Piece::Staged, &mut work), Some(successor.as_slice()));
            assert_eq!(piece::<_, HubWire>(&mut open(&mut card), &state, Piece::Wrap(0), &mut work), Some(wraps[0].as_slice()));
            assert_eq!(piece::<_, HubWire>(&mut open(&mut card), &state, Piece::Wrap(1), &mut work), Some(wraps[1].as_slice()));
        }
    }

    // 2. Exhaustive power-cut sweep during atomic NHR1 (16,896 B) -> NHR2 (68,096 B) migration:
    //    every single I/O cut (during extension, disjoint slot 1 write, or slot 0 mirror)
    //    must cold-boot cleanly to EITHER the intact NHR1 pre-migration state OR the complete NHR2 post-migration state.
    let v1_slot = nhr2_slot_to_nhr1(&slot_of(&chain, 5), 5);
    let v1_bytes = file_of([Some(&v1_slot), None], V1_FILE_BYTES);
    let mut saw_before = false;
    let mut saw_after = false;
    let mut completed = false;
    for cut in 1..2000 {
        let mut card = card_with(PATH, v1_bytes.clone());
        let before = stored(&mut open(&mut card), &collection);
        let stage = Change::stage(&WIRE, before.roster(), &successor, &wrap_refs).unwrap();
        card.cut_in(cut);
        let outcome = apply(&mut open(&mut card), &before, stage);
        let clean = !card.off;
        card.model.cut_after = None;
        card.boot();
        let after = stored(&mut open(&mut card), &collection);
        let mut work = Work { part: &mut [0; PART], sector: &mut [0; SECTOR] };
        let observed = match after.roster() {
            Roster::Known(c) => Now::Known(c.version(), c.role()),
            Roster::Joining { .. } => Now::Joining,
            Roster::Empty => Now::Empty,
        };
        match observed {
            Now::Known(2, Role::None) => {
                saw_before = true;
                assert_eq!(piece::<_, HubWire>(&mut open(&mut card), &after, Piece::Newest, &mut work), Some(chain.newest.as_slice()));
                assert_ne!(outcome, Saved::Saved(()), "cut {cut} confirmed migration without saving it");
            }
            Now::Known(2, Role::Staged) => {
                saw_after = true;
                assert_eq!(piece::<_, HubWire>(&mut open(&mut card), &after, Piece::Newest, &mut work), Some(chain.newest.as_slice()));
                assert_eq!(piece::<_, HubWire>(&mut open(&mut card), &after, Piece::Staged, &mut work), Some(successor.as_slice()));
                assert_eq!(piece::<_, HubWire>(&mut open(&mut card), &after, Piece::Wrap(0), &mut work), Some(wraps[0].as_slice()));
                assert_eq!(piece::<_, HubWire>(&mut open(&mut card), &after, Piece::Wrap(1), &mut work), Some(wraps[1].as_slice()));
                if clean {
                    assert_eq!(outcome, Saved::Saved(()));
                    let disk = bytes_at(&card, PATH);
                    assert_eq!(disk.len(), FILE_BYTES);
                    // Both NHR2 slots are valid and mirrored so NHR1 is completely superseded.
                    for slot in disk[..2 * SLOT].chunks_exact(SLOT) {
                        assert_eq!(&slot[..4], b"NHR2");
                        assert_eq!(sha256(&slot[..SLOT - 32]), slot[SLOT - 32..]);
                    }
                    completed = true;
                    break;
                }
            }
            other => panic!("migration cut {cut} left invalid state: {other:?}"),
        }
    }
    assert!(saw_before && saw_after && completed, "cut sweep must cross the atomic migration point");

    // 2b. Sector-tear sweep during NHR1 -> NHR2 migration (after extend's 100 zero sectors,
    //     tearing the first slot writes must never clobber NHR1 before NHR2 slot 1 is durable).
    for nth in [101u32, 102, 105, 166, 167, 170] {
        let mut card = card_with(PATH, v1_bytes.clone());
        let before = stored(&mut open(&mut card), &collection);
        let stage = Change::stage(&WIRE, before.roster(), &successor, &wrap_refs).unwrap();
        card.model.faults.push(Fault::new(Op::Write, nth, u32::MAX, Effect::Tear(200), 0));
        let _ = apply(&mut open(&mut card), &before, stage);
        card.model.faults.clear();
        card.boot();
        let after = stored(&mut open(&mut card), &collection);
        let observed = match after.roster() {
            Roster::Known(c) => Now::Known(c.version(), c.role()),
            _ => Now::Empty,
        };
        assert!(
            matches!(observed, Now::Known(2, Role::None) | Now::Known(2, Role::Staged)),
            "migration cut tear at write {nth} left invalid state: {observed:?}",
        );
    }

    // 3. Forget over a legacy 16,896 B NHR1 file also migrates cleanly to mirrored empty NHR2.
    let mut card = card_with(PATH, v1_bytes);
    let gone = forgettable(load(&mut open(&mut card), &collection));
    assert_eq!(forget::<_, HubWire>(&mut open(&mut card), &gone, &mut [0; SECTOR]), Saved::Saved(()));
    card.boot();
    assert_eq!(now(&mut card, &collection), Now::Empty);
    assert_eq!(bytes_at(&card, PATH).len(), FILE_BYTES);
}

#[test]
fn nhr1_staged_migrates_to_nhr2_kept_preserving_wraps_and_recovers_from_partial_extension() {
    let chain = Chain::new(1, 2);
    let collection = chain.collection();
    let (successor, wraps) = chain.stage(3);
    let body = WIRE.successor(&successor).unwrap();
    let next_head = [sha256(body)];

    // 1. Migrate a non-zero NHR1 Staged slot (carrying successor + 2 wraps in V1_STAGED/V1_WRAPS)
    //    via Change::adopt -> Role::Kept, proving map_v1_to_v2 preserves STAGED + both WRAPS byte-for-byte.
    let v1_staged = nhr2_slot_to_nhr1(&staged_slot(&chain, 3, 7), 7);
    let v1_bytes = file_of([Some(&v1_staged), None], V1_FILE_BYTES);
    let mut card = card_with(PATH, v1_bytes.clone());
    let before = stored(&mut open(&mut card), &collection);
    let adopt = Change::adopt(&WIRE, before.roster(), &next_head, body).expect("adopt staged -> kept");
    assert_eq!(apply(&mut open(&mut card), &before, adopt), Saved::Saved(()));
    card.boot();
    let after = stored(&mut open(&mut card), &collection);
    assert!(matches!(after.roster(), Roster::Known(c) if c.version() == 3 && c.role() == Role::Kept));
    let mut work = Work { part: &mut [0; PART], sector: &mut [0; SECTOR] };
    assert_eq!(piece::<_, HubWire>(&mut open(&mut card), &after, Piece::Newest, &mut work), Some(body));
    assert_eq!(piece::<_, HubWire>(&mut open(&mut card), &after, Piece::Staged, &mut work), Some(successor.as_slice()));
    assert_eq!(piece::<_, HubWire>(&mut open(&mut card), &after, Piece::Wrap(0), &mut work), Some(wraps[0].as_slice()));
    assert_eq!(piece::<_, HubWire>(&mut open(&mut card), &after, Piece::Wrap(1), &mut work), Some(wraps[1].as_slice()));

    // 2. Partial-extension crash recovery (including 2 * SLOT missing only the barrier sector)
    //    and same-boot sync_failed recovery must still read NHR1 and complete migration to NHR2.
    for partial_len in [V1_FILE_BYTES + 1024, 2 * SLOT] {
        let mut partial = v1_bytes.clone();
        partial.resize(partial_len, 0);
        let mut card = card_with(PATH, partial);
        let state = stored(&mut open(&mut card), &collection);
        assert!(matches!(state.roster(), Roster::Known(c) if c.version() == 2 && c.role() == Role::Staged));
        // Trigger a real same-boot sync failure before retrying the migration save.
        card.model.faults.push(Fault::new(Op::Sync, 1, 1, Effect::Errno("EIO"), 0));
        let adopt_fail = Change::adopt(&WIRE, state.roster(), &next_head, body).unwrap();
        assert_eq!(apply(&mut open(&mut card), &state, adopt_fail), Saved::Unconfirmed);
        card.model.faults.clear();
        let adopt = Change::adopt(&WIRE, state.roster(), &next_head, body).unwrap();
        assert_eq!(apply(&mut open(&mut card), &state, adopt), Saved::Saved(()));
        card.boot();
        let after = stored(&mut open(&mut card), &collection);
        assert!(matches!(after.roster(), Roster::Known(c) if c.version() == 3 && c.role() == Role::Kept));
        assert_eq!(bytes_at(&card, PATH).len(), FILE_BYTES);
    }

    // 3. Corrupted v1 read during migration (V1Reader::verify_all): flipping a v1 byte
    //    mid-migration must abort without writing a valid NHR2 slot.
    let mut mem = Memory { bytes: vec![0; FILE_BYTES], left: None };
    mem.bytes[..V1_FILE_BYTES].copy_from_slice(&v1_bytes);
    let before = stored(&mut mem, &collection);
    let adopt = Change::adopt(&WIRE, before.roster(), &next_head, body).unwrap();
    // Clean during put_migrated's initial scan_both(NHR2) and scan_both(NHR1) (2 reads of sector 0),
    // then flipped on every read inside fill_migrated().
    let mut fl = Flips { file: mem, at: 96, clean: 2, once: false, reads: 0 };
    assert_eq!(save::<_, HubWire>(&mut fl, &before, &adopt, &mut [0; SECTOR]), Saved::Unconfirmed);
    assert_ne!(
        sha256(&fl.file.bytes[SLOT..2 * SLOT - 32]),
        fl.file.bytes[2 * SLOT - 32..2 * SLOT],
        "V1Reader::verify_all must prevent valid NHR2",
    );

    // 4. Card-swap protection for Format::V2 empty writes: reading a missing file
    //    and then swapping in a FILE_BYTES-sized card holding an intact NHR1 record
    //    (e.g., after extend() before V2 slot 1 committed) must return Saved::Changed
    //    with zero writes, never overwriting the unjudged NHR1 record!
    let mut missing = Card::new();
    let empty_v2 = stored(&mut open(&mut missing), &collection);
    let mut swapped_bytes = vec![0u8; FILE_BYTES];
    swapped_bytes[..V1_FILE_BYTES].copy_from_slice(&v1_bytes);
    let mut swapped = card_with(PATH, swapped_bytes.clone());
    let gen1 = genesis(1);
    let begin = Change::begin(&WIRE, empty_v2.roster(), &gen1).unwrap();
    assert_eq!(
        apply(&mut open(&mut swapped), &empty_v2, begin),
        Saved::Changed,
        "swapped-in NHR1 must not be overwritten"
    );
    assert_eq!(swapped.writes, 0, "swapped-in NHR1 must not be overwritten");
    assert_eq!(swapped.model.files[PATH].durable, swapped_bytes);
}
