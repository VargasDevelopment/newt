// SPDX-License-Identifier: MIT
use super::*;
use std::result::Result;
use newt_hub_protocol::{
    Encoder,
    client::{self, Binding, Position, cutover},
    merkle::{Frontier, Root, Row},
    wire::{Codec, Form, V1Bounds},
};

const PROOF: &str = "/v1/manifest/proof";

struct ProofHub<'a> {
    hub: &'a mut Hub,
    head: Hash,
    proof: Result<&'a [u8], Lost>,
    roster_failure: bool,
    asked: usize,
}

impl Link for ProofHub<'_> {
    type Failure = Lost;

    fn post(&mut self, path: &str, body: &[u8], reply: &mut [u8]) -> Result<usize, Lost> {
        let answer = match path {
            PROOF => {
                assert_eq!(&body[52..body.len() - 66], array(&[bstr(&self.head), bstr(&self.hub.book())]));
                self.asked += 1;
                self.proof?.to_vec()
            }
            ROSTER_READ if self.roster_failure && self.hub.sent(ROSTER_READ) == 1 => {
                return Err(Lost::Status(503));
            }
            _ => self.hub.answer(path, body)?,
        };
        reply[..answer.len()].copy_from_slice(&answer);
        Ok(answer.len())
    }

    fn status(failure: &Lost) -> Option<u16> { Connection::status(failure) }
    fn contacted(&self) -> bool { true }
}

struct Fixture {
    hub: Hub,
    at: verified::Checkpoint,
    rows: [Vec<u8>; 3],
    root: Root,
}

impl Fixture {
    fn new(migrated: bool, merkle: bool) -> Self {
        let mut hub = Hub::new(&["first-add"]);
        let collection = hub.collection();
        let parent = verified::Checkpoint { collection, version: 1, head: hub.heads()[1], epoch: 0 };
        let mut core = Core::next(collection, parent.head, 2, 2);
        core.epoch = 1;
        core.manifest = true;
        core.commitments = vec![(1, 2, [0x41; 32])];
        let base = core.body();
        let codec = Codec::new(&V1Bounds, |_| Ok(true));
        let fields = codec.decode(Form::SignedBody, &base).unwrap();
        let core = fields.field(0).unwrap().encoded();
        let mut at = verified::Checkpoint { version: 2, epoch: 1, ..parent };
        let book = hub.book();
        let source = cutover::Source { book, revision: 1, digest: [8; 32] };
        let live = client::seal_position(
            &mut NetworkEntropy::from_ready_source(Counter(0x34)),
            &CONTENT_KEY,
            &Position {
                book, revision: 2, predecessor: Some(source.digest),
                locator: &support::locator(12, 4, 2),
                binding: Binding::Migration { parent, target: at, core: sha256(core) },
            },
            &mut [0; 2048],
        ).unwrap().to_vec();
        let row = |source: cutover::Source, digest: Hash| {
            let mut bytes = [0; 93];
            let mut out = Encoder::new(&mut bytes);
            cutover::replacement(&mut out, &source, &digest).unwrap();
            out.finish().to_vec()
        };
        assert!([1; 16] < book && book < [255; 16]);
        let rows = [
            row(cutover::Source { book: [0; 16], ..source }, [2; 32]),
            if migrated { row(source, sha256(&live)) } else {
                row(cutover::Source { book: [1; 16], ..source }, [3; 32])
            },
            row(cutover::Source { book: [255; 16], ..source }, [4; 32]),
        ];
        let mut frontier = Frontier::new();
        for row in &rows {
            frontier.push(Row::manifest(row).unwrap()).unwrap();
        }
        let root = frontier.root();
        let manifest = if merkle {
            let mut bytes = [0; 43];
            let mut out = Encoder::new(&mut bytes);
            root.encode(&mut out).unwrap();
            out.finish().to_vec()
        } else {
            array(&[uint(Form::RotationManifest as u64), array(&rows)])
        };
        let body = array(&[
            uint(Form::SignedBody as u64), core.to_vec(), fields.field(1).unwrap().encoded().to_vec(), manifest,
        ]);
        at.head = sha256(&body);
        hub.successors.push(signed(&body));
        hub.live = migrated.then_some((2, live));
        Self { hub, at, rows, root }
    }

    fn witness(&self, index: usize, change: impl FnOnce(&mut [Hash])) -> Vec<u8> {
        let hashes = self.rows.each_ref().map(|row| Row::manifest(row).unwrap().hash());
        let mut left = [0; 65];
        left[0] = 1;
        left[1..33].copy_from_slice(&hashes[0]);
        left[33..].copy_from_slice(&hashes[1]);
        let mut siblings = match index {
            0 => vec![hashes[1], hashes[2]],
            1 => vec![hashes[0], hashes[2]],
            2 => vec![sha256(&left)],
            _ => unreachable!(),
        };
        change(&mut siblings);
        array(&[self.rows[index].clone(), uint(index as u64),
            array(&siblings.iter().map(|hash| bstr(hash)).collect::<Vec<_>>())])
    }

    fn reader(&self) -> Newt {
        struct Adopted;
        impl roster::VerifyRemoval for Adopted {
            fn verify(&mut self, _: &Chain, _: &[u8]) -> bool { true }
        }
        let mut reader = Newt::new(&self.hub, 1);
        reader.credentials.checkpoint = self.at;
        let mut file = hub_records::RecordFile::roster(&mut reader.card.fat, &mut reader.card.facts, STATE).unwrap();
        let mut work = Work { part: &mut [0; PART], sector: &mut [0; SECTOR] };
        let heads = self.hub.heads();
        let parents = &self.hub.successors;
        let collection = &self.at.collection;
        apply_roster(&mut file, collection, &mut work,
            |from| roster::Change::begin(&WIRE, from, &self.hub.genesis));
        apply_roster(&mut file, collection, &mut work, |from|
            roster::Change::adopt(&WIRE, from, &heads[1..2], WIRE.successor(&parents[0]).unwrap()));
        apply_roster(&mut file, collection, &mut work, |from|
            roster::Change::rotate(&WIRE, from, &parents[1], &self.at.head, &mut Adopted));
        drop(file);
        reader.boot();
        reader.card.model.trace.clear();
        reader
    }

    fn pass(&mut self, reader: &mut Newt, proof: Result<&[u8], Lost>, roster_failure: bool)
        -> (Outcome<Lost>, usize)
    {
        self.hub.sent.clear();
        let mut hub = ProofHub { hub: &mut self.hub, head: self.at.head, proof, roster_failure, asked: 0 };
        let result = reader.pass_with_link(&mut hub, None, &mut || 0, &mut Default::default());
        (result, hub.asked)
    }
}

#[test]
fn a_migration_requires_its_inclusion_proof() {
    let mut fixture = Fixture::new(true, true);
    let good = array(&[uint(1), fixture.witness(1, |_| {})]);
    let changed = array(&[uint(1), fixture.witness(1, |proof| proof[0][0] ^= 1)]);
    let reordered = array(&[uint(1), fixture.witness(1, |proof| proof.swap(0, 1))]);
    for proof in [&changed[..], &reordered, &good[..good.len()-1], &[NULL]] {
        let mut reader = fixture.reader();
        assert_eq!(fixture.pass(&mut reader, Ok(proof), false), (Outcome::Refused, 1));
        assert_eq!(reader.parts(), Parts::EMPTY);
    }
    let mut reader = fixture.reader();
    assert_eq!(fixture.pass(&mut reader, Ok(&good), false), (WAITING, 1));
    assert!(matches!(reader.parts().pending, Pending::Offer(_)));
}

#[test]
fn hub_absence_requires_authenticated_adjacent_neighbors() {
    let mut fixture = Fixture::new(false, true);
    let right = fixture.witness(2, |_| {});
    let skipped = array(&[uint(0), fixture.witness(0, |_| {}), right.clone()]);
    let valid = array(&[uint(0), fixture.witness(1, |_| {}), right]);
    let corrupt = array(&[uint(0), fixture.witness(1, |_| {}),
        fixture.witness(2, |proof| proof[0][0] ^= 1)]);
    let mut reader = fixture.reader();
    assert_eq!(fixture.pass(&mut reader, Ok(&skipped), false), (Outcome::Refused, 1),
        "nonconsecutive neighbors");
    assert_eq!(fixture.pass(&mut reader, Ok(&corrupt), false), (Outcome::Refused, 1),
        "corrupt neighbor");
    assert_eq!(fixture.pass(&mut reader, Ok(&valid), false), (CURRENT, 1));
    assert_eq!(reader.parts(), Parts::EMPTY);
}

#[test]
fn withheld_migration_and_unavailable_evidence_are_distinct() {
    let mut fixture = Fixture::new(true, true);
    let good = array(&[uint(1), fixture.witness(1, |_| {})]);
    let live = fixture.hub.live.take();
    let mut reader = fixture.reader();
    assert_eq!(fixture.pass(&mut reader, Ok(&good), false), (Outcome::Refused, 1));
    fixture.hub.live = live;
    assert_eq!(fixture.pass(&mut reader, Err(Lost::Cut), false), (Outcome::Unsaved, 1));
    assert_eq!(fixture.pass(&mut reader, Err(Lost::Status(403)), false), (Outcome::Refused, 1));
    assert_eq!(fixture.pass(&mut reader, Ok(&good), true), (Outcome::Unsaved, 0));
    assert_eq!(reader.parts(), Parts::EMPTY);

    // Change the returned successor while keeping the already certified card.
    let root = fixture.root.hash;
    let served = &mut fixture.hub.successors[1];
    let pos = served.windows(root.len()).position(|bytes| bytes == root).unwrap();
    served[pos] ^= 1;
    assert_eq!(fixture.pass(&mut reader, Ok(&good), false), (Outcome::Refused, 0));
}

#[test]
fn an_unreadable_rotation_parent_is_retryable() {
    let mut fixture = Fixture::new(true, true);
    let mut reader = fixture.reader();
    assert_eq!(fixture.pass(&mut reader, Err(Lost::Cut), false), (Outcome::Unsaved, 1));
    // The proof request ends this pass. Its last SD read belongs to the
    // rotation's parent lookup, before either network evidence request.
    let parent_read = reader.card.model.trace.iter().filter(|entry| entry.starts_with("read ")).count();
    let mut reader = fixture.reader();
    reader.card.model.faults.push(Fault::new(Op::Read, parent_read.try_into().unwrap(), 1, Effect::Errno("EIO"), 0));
    assert_eq!(fixture.pass(&mut reader, Err(Lost::Cut), false), (Outcome::Unsaved, 0));
    assert_eq!(fixture.hub.sent(ROSTER_READ), 1);
    assert_eq!(reader.parts(), Parts::EMPTY);
}

#[test]
fn legacy_inline_migrations_need_no_proof_route() {
    let mut fixture = Fixture::new(true, false);
    let mut reader = fixture.reader();
    assert_eq!(fixture.pass(&mut reader, Err(Lost::Cut), false), (WAITING, 0));
    assert!(matches!(reader.parts().pending, Pending::Offer(_)));
}

#[test]
fn absent_stats_after_rotation_needs_no_proof_or_extra_roster_read() {
    let mut fixture = Fixture::new(true, true);
    let good = array(&[uint(1), fixture.witness(1, |_| {})]);
    let mut reader = fixture.reader();
    super::stats::local(&mut reader, 10, 2);
    super::stats::mount(&mut reader, 3).unwrap();
    assert_eq!(fixture.pass(&mut reader, Ok(&good), false), (WAITING, 1));
    assert_eq!(fixture.hub.sent(RECORD_READ), 2);
    assert_eq!(fixture.hub.sent(ROSTER_READ), 2);
    assert_eq!(fixture.hub.sent(RECORD_CAS), 0);
}
