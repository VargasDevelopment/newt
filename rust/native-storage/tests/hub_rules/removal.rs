// SPDX-License-Identifier: MIT
use newt_hub_protocol::wire::{Codec, RECORD_BUCKET, Suite, V1Bounds};
use super::*;
use newt_core::hub_cutover::{self as journal, Frontier, Inventory, MAX_PACKAGE, SEALED_KEY_BYTES, STATE_BYTES};
use newt_hub_protocol::{
    Encoder,
    client::{
        self, Binding, Operation, Position,
        cutover::{self, Source},
    },
    merkle::{Frontier as ProtoFrontier, Root as ProtoRoot, Row as ProtoRow},
    roster::VerifiedRoster,
};
use newt_native_storage::{
    hub_one_book::removal::{self, FrontierMac, PassCursor, Removal, Stage},
    hub_wire::Sha256,
};

const BEGIN_LEGACY: &str = "/v1/cutover/begin";
const BEGIN_MERKLE: &str = "/v1/cutover/begin_merkle";
const READ_BATCH: &str = "/v1/cutover/read_batch";
const STAGE_BATCH: &str = "/v1/cutover/stage_batch";
const ABORT: &str = "/v1/cutover/abort";
const PAIRING_PENDING: &str = "/v1/pairing/pending";
const MUTATION_STATUS: &str = "/v1/mutation/status";
const FENCE: Hash = [0x23; 32];
const LEGACY_FENCE: Hash = [0x29; 32];

fn source_leaf_hash(source: &Source) -> Hash {
    let mut buf = [0; 57];
    let mut out = Encoder::new(&mut buf);
    out.array(3).unwrap();
    out.bytes(&source.book).unwrap();
    out.uint(u64::from(source.revision)).unwrap();
    out.bytes(&source.digest).unwrap();
    ProtoRow::inventory(out.finish()).unwrap().hash()
}

fn inventory_root(sources: &[Source]) -> ProtoRoot {
    let mut frontier = ProtoFrontier::new();
    for source in sources {
        let mut buf = [0; 57];
        let mut out = Encoder::new(&mut buf);
        out.array(3).unwrap();
        out.bytes(&source.book).unwrap();
        out.uint(u64::from(source.revision)).unwrap();
        out.bytes(&source.digest).unwrap();
        frontier.push(ProtoRow::inventory(out.finish()).unwrap()).unwrap();
    }
    frontier.root()
}

struct RemovalHub<'a> {
    hub: &'a mut Hub,
    fence: bool,
    intent: Hash,
    inventory: Vec<Source>,
    envelopes: Vec<Vec<u8>>,
    staged: Vec<Vec<u8>>,
    tamper_batch_proof: bool,
    override_root: Option<ProtoRoot>,
    refuse_begin_merkle: bool,
    drop_begin_merkle_reply: bool,
    active_fence: Option<Hash>,
    refuse_pairing_pending: bool,
    closing_pairing_pending_403: bool,
    close_on_403: bool,
    pass_closed: bool,
    remaining_ms: u32,
    post_cost_ms: u32,
    refuse_pairing_pending_times: usize,
    refuse_read_batch: bool,
    refuse_roster_read: bool,
    refuse_abort: bool,
    legacy_fence: Option<Hash>,
    legacy_without_fence_id: bool,
    legacy_begin_committed: bool,
    merkle_begin_committed: bool,
    abort_committed_fence: Option<Hash>,
    roster_moved_raw: Option<Vec<u8>>,
    manifest_page_reply: Option<Vec<u8>>,
    merkle_begins: usize,
    legacy_begins: usize,
    pairing_pending_calls: usize,
    roster_reads: usize,
    manifest_pages: usize,
    read_batches: usize,
    stage_batches: usize,
    aborts: usize,
}

impl<'a> RemovalHub<'a> {
    fn new(hub: &'a mut Hub, fence: bool, intent: Hash, inventory: Vec<Source>) -> Self {
        Self {
            hub,
            fence,
            intent,
            inventory,
            envelopes: Vec::new(),
            staged: Vec::new(),
            tamper_batch_proof: false,
            override_root: None,
            refuse_begin_merkle: false,
            drop_begin_merkle_reply: false,
            active_fence: None,
            refuse_pairing_pending: false,
            closing_pairing_pending_403: false,
            close_on_403: false,
            pass_closed: false,
            remaining_ms: 60_000,
            post_cost_ms: 0,
            refuse_pairing_pending_times: 0,
            refuse_read_batch: false,
            refuse_roster_read: false,
            refuse_abort: false,
            legacy_fence: None,
            legacy_without_fence_id: false,
            legacy_begin_committed: false,
            merkle_begin_committed: false,
            abort_committed_fence: None,
            roster_moved_raw: None,
            manifest_page_reply: None,
            merkle_begins: 0,
            legacy_begins: 0,
            pairing_pending_calls: 0,
            roster_reads: 0,
            manifest_pages: 0,
            read_batches: 0,
            stage_batches: 0,
            aborts: 0,
        }
    }
}

impl<'a> RemovalHub<'a> {
    fn fresh_pass(&mut self) {
        self.pass_closed = false;
        self.remaining_ms = 60_000;
    }

    fn refuse(&mut self) -> Lost {
        if self.close_on_403 {
            self.pass_closed = true;
            Lost::ClosingStatus(403)
        } else {
            Lost::Status(403)
        }
    }
}

impl Link for RemovalHub<'_> {
    type Failure = Lost;

    fn post(&mut self, path: &str, body: &[u8], reply: &mut [u8]) -> core::result::Result<usize, Lost> {
        if self.pass_closed {
            return Err(Lost::Cut);
        }
        if self.post_cost_ms > 0 {
            if self.remaining_ms < self.post_cost_ms {
                self.remaining_ms = 0;
                return Err(Lost::Cut);
            }
            self.remaining_ms -= self.post_cost_ms;
        }
        let receipt = |operation, request: &[u8], id: &Hash| {
            array(&[
                uint(32), uint(1), uint(1), tstr("https://hub.example.com"), bstr(&body[2..18]),
                bstr(&self.hub.collection()), uint(operation as u64), bstr(&sha256(request)),
                uint(1), bstr(id),
            ])
        };
        let status_receipt = |op_code: u64, req_digest: &[u8], committed: Option<&Hash>| {
            let (outcome, id) = match committed {
                Some(hash) => (1u64, bstr(hash)),
                None => (3u64, vec![0xf6]),
            };
            array(&[
                uint(32), uint(1), uint(1), tstr("https://hub.example.com"), bstr(&body[2..18]),
                bstr(&self.hub.collection()), uint(op_code), bstr(req_digest),
                uint(outcome), id,
            ])
        };
        let answer = match path {
            MUTATION_STATUS => {
                // Inner request is `[op_code, bstr(32)]` right before the 66-byte signature tail.
                let inner = &body[52..body.len() - 66];
                let req_digest = &inner[inner.len() - 32..];
                let op_code = if inner[1] == 0x18 { u64::from(inner[2]) } else { u64::from(inner[1]) };
                let committed = if op_code == Operation::CutoverAbort as u64 {
                    self.abort_committed_fence.as_ref()
                } else if op_code == Operation::CutoverBegin as u64 && self.legacy_begin_committed {
                    Some(&self.intent)
                } else if op_code == Operation::CutoverBeginMerkle as u64 && self.merkle_begin_committed {
                    Some(&self.intent)
                } else {
                    None
                };
                status_receipt(op_code, req_digest, committed)
            }
            BEGIN_MERKLE => {
                self.merkle_begins += 1;
                if self.refuse_begin_merkle {
                    return Err(self.refuse());
                }
                self.fence = true;
                if self.drop_begin_merkle_reply {
                    let challenge: Hash = body[20..52].try_into().unwrap();
                    self.active_fence = Some(challenge);
                    return Err(Lost::Cut);
                }
                let request = &body[52..body.len() - 66];
                let root = self.override_root.unwrap_or_else(|| inventory_root(&self.inventory));
                array(&[
                    receipt(Operation::CutoverBeginMerkle, request, &self.intent),
                    bstr(&FENCE),
                    uint(u64::from(root.count)),
                    bstr(&root.hash),
                ])
            }
            BEGIN_LEGACY => {
                self.legacy_begins += 1;
                let request = &body[52..body.len() - 66];
                let empty_inventory = array(&[]);
                if self.legacy_without_fence_id {
                    self.fence = true;
                    array(&[
                        receipt(Operation::CutoverBegin, request, &self.intent),
                        empty_inventory,
                    ])
                } else if let Some(legacy) = self.legacy_fence {
                    self.fence = true;
                    array(&[
                        receipt(Operation::CutoverBegin, request, &self.intent),
                        empty_inventory,
                        bstr(&legacy),
                    ])
                } else {
                    return Err(Lost::Status(403));
                }
            }
            READ_BATCH => {
                self.read_batches += 1;
                if !self.fence || self.refuse_read_batch {
                    return Err(self.refuse());
                }
                // Parse `[intent, fence, start, count]` from the signed request body.
                let request = &body[52..body.len() - 66];
                let (start, count) = if self.envelopes.len() == 2 && request.len() >= 2 {
                    let s = request[request.len() - 2] as usize;
                    let c = request[request.len() - 1] as usize;
                    if s + c <= self.envelopes.len() && c > 0 { (s, c) } else { (0, self.envelopes.len()) }
                } else {
                    (0, self.envelopes.len())
                };
                let rows: Vec<_> = self.envelopes[start..start + count].iter().map(|env| {
                    array(&[env.clone(), vec![0xf6]])
                }).collect();
                let proof = if self.tamper_batch_proof {
                    array(&[bstr(&[0xaa; 32])])
                } else if self.envelopes.len() == 2 && count == 1 {
                    let sibling = source_leaf_hash(&self.inventory[1 - start]);
                    array(&[bstr(&sibling)])
                } else {
                    array(&[])
                };
                array(&[array(&rows), proof])
            }
            STAGE_BATCH => {
                self.stage_batches += 1;
                let request = &body[52..body.len() - 66];
                // Request is `[intent (34 B), fence (34 B), [envelope, ...]]`.
                let mut batch_hasher = Sha256::default();
                let mut rest = request.get(69..).unwrap_or(&[]);
                let count = match rest.first().copied() {
                    Some(b @ 0x80..=0x97) => {
                        rest = &rest[1..];
                        usize::from(b - 0x80)
                    }
                    _ => 0,
                };
                fn skip_cbor(mut s: &[u8]) -> Option<&[u8]> {
                    let b = *s.first()?;
                    s = &s[1..];
                    let major = b >> 5;
                    let ai = b & 0x1f;
                    let val: usize = match ai {
                        0..=23 => usize::from(ai),
                        24 => { let v = usize::from(*s.first()?); s = &s[1..]; v }
                        25 => { let v = usize::from(u16::from_be_bytes(s.get(..2)?.try_into().ok()?)); s = &s[2..]; v }
                        26 => { let v = u32::from_be_bytes(s.get(..4)?.try_into().ok()?) as usize; s = &s[4..]; v }
                        27 => { let v = u64::from_be_bytes(s.get(..8)?.try_into().ok()?) as usize; s = &s[8..]; v }
                        _ => return None,
                    };
                    match major {
                        0 | 1 | 7 => Some(s),
                        2 | 3 => s.get(val..),
                        4 => { for _ in 0..val { s = skip_cbor(s)?; } Some(s) }
                        5 => { for _ in 0..val { s = skip_cbor(s)?; s = skip_cbor(s)?; } Some(s) }
                        6 => skip_cbor(s),
                        _ => None,
                    }
                }
                let mut ok = count > 0;
                for _ in 0..count {
                    if let Some(after) = skip_cbor(rest) {
                        let item = &rest[..rest.len() - after.len()];
                        self.staged.push(item.to_vec());
                        let d = sha256(item);
                        <Sha256 as newt_core::hub_slots::Digest>::update(&mut batch_hasher, &d);
                        rest = after;
                    } else {
                        ok = false;
                        break;
                    }
                }
                let batch_id = if ok && rest.is_empty() {
                    <Sha256 as newt_core::hub_slots::Digest>::finish(&mut batch_hasher)
                } else {
                    [0x55; 32]
                };
                receipt(Operation::CutoverStageBatch, request, &batch_id)
            }
            PAIRING_PENDING => {
                self.pairing_pending_calls += 1;
                if self.closing_pairing_pending_403 {
                    self.pass_closed = true;
                    return Err(Lost::ClosingStatus(403));
                }
                if self.refuse_pairing_pending_times > 0 {
                    self.refuse_pairing_pending_times -= 1;
                    return Err(self.refuse());
                }
                if self.fence || self.refuse_pairing_pending {
                    return Err(self.refuse());
                }
                vec![0xf6]
            }
            ABORT => {
                self.aborts += 1;
                if !self.fence || self.refuse_abort {
                    return Err(Lost::Status(403));
                }
                let request = &body[52..body.len() - 66];
                let expected = self.active_fence.or(self.legacy_fence).unwrap_or(FENCE);
                if self.active_fence.is_some() && &request[37..69] != &expected {
                    return Err(Lost::Status(403));
                }
                self.fence = false;
                receipt(Operation::CutoverAbort, request, &expected)
            }
            "/v1/manifest/page" => {
                self.manifest_pages += 1;
                if let Some(raw) = &self.manifest_page_reply {
                    raw.clone()
                } else {
                    return Err(Lost::Status(403));
                }
            }
            "/v1/roster/read" => {
                self.roster_reads += 1;
                if self.refuse_roster_read {
                    return Err(Lost::Status(403));
                }
                if let Some(raw) = &self.roster_moved_raw {
                    raw.clone()
                } else {
                    self.hub.answer(path, body)?
                }
            }
            _ => self.hub.answer(path, body)?,
        };
        reply[..answer.len()].copy_from_slice(&answer);
        Ok(answer.len())
    }

    fn status(failure: &Lost) -> Option<u16> { Connection::status(failure) }
    fn kept_refusal(failure: &Lost) -> bool { matches!(failure, Lost::Status(403)) }
    fn remaining_ms(&mut self) -> u32 { self.remaining_ms }
    fn contacted(&self) -> bool { true }
}

fn prepare_journal(reader: &mut Newt, removal: &Removal) -> ([u8; MAX_PACKAGE], journal::Stored) {
    let mut package = [0; MAX_PACKAGE];
    let mut work = journal::Work { sector: &mut [0; SECTOR], key: &mut [0; SEALED_KEY_BYTES], package: &mut package };
    let mut file = hub_records::RecordFile::cutover(&mut reader.card.fat, &mut reader.card.facts, STATE).unwrap();
    let empty = journal::read::<_, Sha256>(&mut file, &mut work).unwrap();
    journal::prepare::<_, Sha256>(&mut file, &empty, &removal.target, &[0x24; SEALED_KEY_BYTES], work.sector)
        .held().unwrap();
    let stored = journal::read::<_, Sha256>(&mut file, &mut work).unwrap();
    (package, stored)
}

fn try_stage(reader: &mut Newt, hub: &mut RemovalHub<'_>, removal: &Removal, fresh: bool) -> Stage {
    let (mut package, mut stored) = prepare_journal(reader, removal);
    try_stage_with(reader, hub, removal, fresh, &mut package, &mut stored)
}

fn try_stage_with(
    reader: &mut Newt,
    hub: &mut RemovalHub<'_>,
    removal: &Removal,
    fresh: bool,
    package: &mut [u8; MAX_PACKAGE],
    stored: &mut journal::Stored,
) -> Stage {
    let id_key = *reader.credentials.keys.as_ref().unwrap().id;
    let collection = removal.parent.collection;
    let mut frame = vec![0; newt_core::frame::FRAME_BYTES];
    let local = {
        let mut card = hub_one_book::Card {
            native: &mut reader.card.fat, facts: &mut reader.card.facts, state: STATE, lost: || false,
            #[cfg(feature = "hub-adoption-bench")]
            after_rotation_sector: &mut || {},
        };
        match removal::scan_local(&mut card, &collection, &id_key, &mut frame, fresh, stored) {
            Ok(scan) => scan,
            Err(()) => return Stage::Retry,
        }
    };
    let mut card = hub_one_book::Card {
        native: &mut reader.card.fat, facts: &mut reader.card.facts, state: STATE, lost: || false,
        #[cfg(feature = "hub-adoption-bench")]
        after_rotation_sector: &mut || {},
    };
    let mut cursor: Option<PassCursor> = None;
    hub_loan::network_with(&mut frame, |room, scratch| {
        let mut entropy = NetworkEntropy::from_ready_source(Counter(0x50));
        let result = removal::stage::<_, _, Issued, _>(
            hub, &mut card, &reader.credentials, removal,
            &[0x25; 32], room, scratch, package, &mut None, &mut entropy, stored, fresh, &local, &mut cursor,
        );
        if let Stage::Abort(fence) = result {
            hub.fresh_pass();
            removal::abort::<_, Issued, _>(
                hub, &reader.credentials, &mut entropy, removal,
                &fence, room, scratch, stored,
            ).unwrap();
        }
        result
    }).unwrap()
}

fn joined_pair(hub: &Hub) -> (Newt, Removal) {
    let mut reader = Newt::new(hub, 1);
    reader.credentials.device = WIRE.authority(&hub.genesis).unwrap();
    let signed = stage_and_keep(&mut reader, hub, &[], "first-add", &["first-wrap"]);
    let p256 = P256::of::<Issued>();
    let mut at = VerifiedRoster::genesis(p256, &hub.collection(), &hub.genesis).unwrap();
    at.advance_in_place(&signed).unwrap();
    let target = [2; 16];
    let plan = Removal::new(&at, target, &mut [0; 4096]).unwrap();
    (reader, plan)
}

#[test]
fn kept_enrollment_can_stage_removal_after_sync() {
    let mut hub = Hub::new(&["first-add"]);
    let (mut reader, plan) = joined_pair(&hub);
    assert_eq!(reader.pass(&mut hub, None), CURRENT);
    assert_eq!(adopted(reader.roster()).2, Role::Kept);
    let mut link = RemovalHub::new(&mut hub, false, plan.intent, vec![]);
    let _ = try_stage(&mut reader, &mut link, &plan, true);
    assert!(link.fence, "a kept enrollment must reach begin");
}

#[test]
fn durable_bad_book_record_refuses_fresh_removal_and_aborts_a_resumed_fence() {
    let mut hub = Hub::new(&["first-add"]);
    // Fresh removal with bad local `.nhb` -> Refused before begin, 0 begin_merkle calls.
    {
        let (mut reader, plan) = joined_pair(&hub);
        let bad = vec![0; hub_book_state::FILE_BYTES];
        reader.card.model.files.insert(format!("{STATE}/nhd1d1d1d1d1d1d.nhb"),
            model::File { durable: bad.clone(), readable: bad });
        let mut link = RemovalHub::new(&mut hub, false, plan.intent, vec![]);
        let staged = try_stage(&mut reader, &mut link, &plan, true);
        assert!(matches!(staged, Stage::Refused), "durable refusal before begin");
        assert_eq!(link.merkle_begins, 0);
        assert!(!link.fence, "a refused local record must leave the Hub unfenced");
    }

    // Resumed fenced removal (durable v3 frontier) with bad local `.nhb` -> Abort(FENCE)
    // using fence-bound abort, 0 begin_merkle calls.
    {
        let (mut reader, plan) = joined_pair(&hub);
        let (mut package, mut stored) = prepare_journal(&mut reader, &plan);
        let key = [0x25; 32];
        let mac = FrontierMac(&key);
        let expected = Inventory { fence: FENCE, root: [0x44; 32], count: 1 };
        {
            let mut file = hub_records::RecordFile::cutover(&mut reader.card.fat, &mut reader.card.facts, STATE).unwrap();
            let mut frontier = Frontier::start(&mut stored, package.first_chunk_mut::<STATE_BYTES>().unwrap(), &expected, &mac).unwrap();
            frontier.save::<_, Sha256>(&mut file, &mut [0; SECTOR]).held().unwrap();
        }
        let bad = vec![0; hub_book_state::FILE_BYTES];
        reader.card.model.files.insert(format!("{STATE}/nhd1d1d1d1d1d1d.nhb"),
            model::File { durable: bad.clone(), readable: bad });
        let mut link = RemovalHub::new(&mut hub, true, plan.intent, vec![]);
        let staged = try_stage_with(&mut reader, &mut link, &plan, false, &mut package, &mut stored);
        assert!(matches!(staged, Stage::Abort(FENCE)), "durable refusal after begin");
        assert_eq!(link.merkle_begins, 0);
        assert!(!link.fence, "a refused local record must leave the Hub unfenced");
    }

    // Power loss right after journal preparation (Hub unfenced, no begin committed)
    // followed by a refused local scan MUST NOT call begin_merkle or retire the target!
    {
        let (mut reader, plan) = joined_pair(&hub);
        let bad = vec![0; hub_book_state::FILE_BYTES];
        reader.card.model.files.insert(format!("{STATE}/nhd1d1d1d1d1d1d.nhb"),
            model::File { durable: bad.clone(), readable: bad });
        let mut link = RemovalHub::new(&mut hub, false, plan.intent, vec![]);
        let staged = try_stage(&mut reader, &mut link, &plan, false);
        assert!(matches!(staged, Stage::RestartRequired), "unfenced crash-after-prepare with bad local record must require restart without beginning");
        assert_eq!(link.merkle_begins, 0, "unfenced crash-after-prepare must never call begin_merkle");
        assert!(!link.fence);
    }
}

#[test]
fn staging_retries_if_the_sd_cannot_read_a_book_observation() {
    let mut hub = Hub::new(&["first-add"]);
    let (mut reader, plan) = joined_pair(&hub);
    reader.put(Parts::EMPTY);
    let (mut package, mut stored) = prepare_journal(&mut reader, &plan);
    let key = [0x25; 32];
    let mac = FrontierMac(&key);
    let expected = Inventory { fence: FENCE, root: [0x44; 32], count: 1 };
    {
        let mut file = hub_records::RecordFile::cutover(&mut reader.card.fat, &mut reader.card.facts, STATE).unwrap();
        let mut frontier = Frontier::start(&mut stored, package.first_chunk_mut::<STATE_BYTES>().unwrap(), &expected, &mac).unwrap();
        frontier.save::<_, Sha256>(&mut file, &mut [0; SECTOR]).held().unwrap();
    }
    reader.card.model.faults.push(Fault::new(Op::Readdir, 1, 1, Effect::Errno("EIO"), 0));
    let mut link = RemovalHub::new(&mut hub, true, plan.intent, vec![]);
    assert!(matches!(try_stage_with(&mut reader, &mut link, &plan, false, &mut package, &mut stored), Stage::Retry));
    assert!(link.fence, "a directory read error must preserve the fence for retry");

    // Empty v3 frontier (`count == 0`): a persistent directory read error MUST NOT
    // strand the live fence — firmware dispatches `NotNeeded` and Branch B aborts FENCE!
    let (mut reader2, plan2) = joined_pair(&hub);
    let (mut package2, mut stored2) = prepare_journal(&mut reader2, &plan2);
    let empty_inv = Inventory { fence: FENCE, root: [0; 32], count: 0 };
    {
        let mut file = hub_records::RecordFile::cutover(&mut reader2.card.fat, &mut reader2.card.facts, STATE).unwrap();
        let mut frontier = Frontier::start(&mut stored2, package2.first_chunk_mut::<STATE_BYTES>().unwrap(), &empty_inv, &mac).unwrap();
        frontier.save::<_, Sha256>(&mut file, &mut [0; SECTOR]).held().unwrap();
    }
    reader2.card.model.faults.push(Fault::new(Op::Readdir, 1, 10, Effect::Errno("EIO"), 0));
    let mut link2 = RemovalHub::new(&mut hub, true, plan2.intent, vec![]);
    let staged2 = try_stage_with(&mut reader2, &mut link2, &plan2, false, &mut package2, &mut stored2);
    assert!(matches!(staged2, Stage::Abort(FENCE)), "empty v3 frontier must abort even under persistent Readdir EIO");
    assert_eq!(link2.aborts, 1);
    assert!(!link2.fence, "empty v3 frontier abort must lift the live fence under persistent Readdir EIO");
}

#[test]
fn a_migration_proof_sd_read_failure_retries_with_the_fence() {
    use newt_hub_protocol::wire::{Codec, Form, V1Bounds};
    struct VerifyFixture<'a>(&'a [u8]);
    impl roster::VerifyRemoval for VerifyFixture<'_> {
        fn verify(&mut self, _: &Chain, signed: &[u8]) -> bool { signed == self.0 }
    }
    let mut hub = Hub::new(&["first-add"]);
    let collection = hub.collection();
    let parent = verified::Checkpoint { collection, version: 1, head: hub.heads()[1], epoch: 0 };
    let mut core = Core::next(collection, parent.head, 2, 2);
    core.epoch = 1;
    core.manifest = true;
    core.commitments = vec![(1, 2, [0x41; 32]), (2, 2, [0x42; 32])];
    let constructed = core.body();
    let codec = Codec::new(&V1Bounds, |_| Ok(true));
    let fields = codec.decode(Form::SignedBody, &constructed).unwrap();
    let empty_manifest = array(&[uint(Form::RotationManifest as u64), array(&[])]);
    let body = &array(&[uint(Form::SignedBody as u64), fields.field(0).unwrap().encoded().to_vec(),
        fields.field(1).unwrap().encoded().to_vec(), empty_manifest]);
    let at = verified::Checkpoint { version: 2, head: sha256(body), epoch: 1, ..parent };
    let rotation = signed(body);
    hub.successors.push(rotation.clone());
    let body_view = codec.decode(Form::SignedBody, body).unwrap();
    let core = sha256(body_view.field(0).unwrap().encoded());
    let live = client::seal_position(
        &mut NetworkEntropy::from_ready_source(Counter(0x34)), &CONTENT_KEY,
        &Position { book: hub.book(), revision: 2, predecessor: Some([8; 32]),
            locator: &support::locator(12, 4, 2),
            binding: Binding::Migration { parent, target: at, core } },
        &mut [0; 2048],
    ).unwrap().to_vec();
    let inventory = vec![Source { book: hub.book(), revision: 2, digest: sha256(&live) }];
    let mut current = None;
    VerifiedRoster::from_body_into(&mut current, P256::of::<Issued>(), &at, body).unwrap();
    let plan = (1..=8).find_map(|id| Removal::new(current.as_ref().unwrap(), [id; 16], &mut [0; 4096])).unwrap();
    let make_reader = |hub: &Hub| {
        let mut reader = Newt::new(hub, 1);
        reader.credentials.device = WIRE.authority(body).unwrap();
        reader.credentials.checkpoint = at;
        let mut file = hub_records::RecordFile::roster(&mut reader.card.fat, &mut reader.card.facts, STATE).unwrap();
        let mut work = Work { part: &mut [0; PART], sector: &mut [0; SECTOR] };
        apply_roster(&mut file, &collection, &mut work, |from| roster::Change::begin(&WIRE, from, &hub.genesis));
        let newest = WIRE.successor(&hub.successors[0]).unwrap();
        apply_roster(&mut file, &collection, &mut work, |from| roster::Change::adopt(&WIRE, from, core::slice::from_ref(&parent.head), newest));
        apply_roster(&mut file, &collection, &mut work, |from| roster::Change::rotate(&WIRE, from, &rotation, &at.head, &mut VerifyFixture(&rotation)));
        drop(file);
        reader.card.model.trace.clear();
        reader
    };
    // 1. Fresh removal when prior rotation's `/v1/roster/read` returns 403 MUST refuse
    // BEFORE calling `begin_merkle`, leaving the Hub unfenced and target unretired!
    {
        let mut reader = make_reader(&hub);
        let mut link = RemovalHub::new(&mut hub, false, plan.intent, inventory.clone());
        link.envelopes = vec![live.clone()];
        link.refuse_roster_read = true;
        let staged = try_stage(&mut reader, &mut link, &plan, true);
        assert!(matches!(staged, Stage::Refused), "refused prior roster read must return Refused");
        assert_eq!(link.merkle_begins, 0, "refused prior roster read must happen BEFORE begin_merkle");
        assert!(!link.fence, "refused prior roster read must leave the Hub unfenced");
    }

    let inv_root = inventory_root(&inventory);
    let make_fenced_journal = |reader: &mut Newt| {
        let (mut package, mut stored) = prepare_journal(reader, &plan);
        let key = [0x25; 32];
        let mac = FrontierMac(&key);
        let expected = Inventory { fence: FENCE, root: inv_root.hash, count: inv_root.count };
        {
            let mut file = hub_records::RecordFile::cutover(&mut reader.card.fat, &mut reader.card.facts, STATE).unwrap();
            let mut frontier = Frontier::start(&mut stored, package.first_chunk_mut::<STATE_BYTES>().unwrap(), &expected, &mac).unwrap();
            frontier.save::<_, Sha256>(&mut file, &mut [0; SECTOR]).held().unwrap();
        }
        (package, stored)
    };

    let mut reader = make_reader(&hub);
    let (mut package, mut stored) = make_fenced_journal(&mut reader);
    let mut link = RemovalHub::new(&mut hub, true, plan.intent, inventory.clone());
    link.envelopes = vec![live.clone()];
    // The frozen migration envelope is absent from the prior rotation's empty manifest -> must abort.
    let observed = try_stage_with(&mut reader, &mut link, &plan, false, &mut package, &mut stored);
    assert!(matches!(observed, Stage::Abort(FENCE)), "unproved migration must abort");
    assert!(!link.fence);

    // An SD card I/O error reading the prior rotation's head table row must retry with the fence intact.
    let mut reader = make_reader(link.hub);
    let (mut package, mut stored) = make_fenced_journal(&mut reader);
    reader.card.model.trace.clear();
    // Run once up to load_prior's table read to find the exact read count, then fault it.
    let mut probe = make_reader(link.hub);
    let (mut probe_pkg, mut probe_stored) = make_fenced_journal(&mut probe);
    probe.card.model.trace.clear();
    let mut probe_link = RemovalHub::new(link.hub, true, plan.intent, inventory.clone());
    probe_link.envelopes = vec![live.clone()];
    let _ = try_stage_with(&mut probe, &mut probe_link, &plan, false, &mut probe_pkg, &mut probe_stored);
    // Find the read ordinal of the last read against `newt-hub.nhr` (load_prior's table read).
    let mut nhr_fds = Vec::new();
    let mut read_ordinal = 0u32;
    let mut last_roster_read = 0u32;
    for line in &probe.card.model.trace {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.first() == Some(&"open") && parts.len() >= 5 && parts[1].ends_with("newt-hub.nhr") {
            if let Ok(fd) = parts[4].parse::<i32>() { nhr_fds.push(fd); }
        } else if parts.first() == Some(&"read") && parts.len() >= 2 {
            read_ordinal += 1;
            if let Ok(fd) = parts[1].parse::<i32>() && nhr_fds.contains(&fd) {
                last_roster_read = read_ordinal;
            }
        }
    }
    assert!(last_roster_read > 0);
    reader.card.model.faults.push(Fault::new(Op::Read, last_roster_read, 1, Effect::Errno("EIO"), 0));
    let mut retry_link = RemovalHub::new(probe_link.hub, true, plan.intent, inventory);
    retry_link.envelopes = vec![live];
    let staged = try_stage_with(&mut reader, &mut retry_link, &plan, false, &mut package, &mut stored);
    assert!(matches!(staged, Stage::Retry), "a prior-rotation table read error is retryable");
    assert!(retry_link.fence);
}

#[test]
fn staged_enrollment_cannot_start_removal() {
    let mut hub = Hub::new(&["first-add"]);
    let (mut reader, plan) = joined_pair(&hub);
    let mut work = Work { part: &mut [0; PART], sector: &mut [0; SECTOR] };
    let mut file = hub_records::RecordFile::roster(&mut reader.card.fat, &mut reader.card.facts, STATE).unwrap();
    let transfer = roster_form("transfer");
    let a = roster_form("transfer-wrap-a");
    let z = roster_form("transfer-wrap-z");
    let wraps: &[&[u8]] = &[&a, &z];
    apply_roster(&mut file, &hub.collection(), &mut work, |from| roster::Change::stage(&WIRE, from, &transfer, wraps));
    drop(file);
    assert_eq!(adopted(reader.roster()).2, Role::Staged);
    let mut link = RemovalHub::new(&mut hub, false, plan.intent, vec![]);
    assert!(matches!(try_stage(&mut reader, &mut link, &plan, true), Stage::Refused),
        "a staged enrollment must refuse removal");
    assert!(!link.fence);
}

#[test]
fn empty_inventory_still_drives_completeness_and_rejects_omitted_local_observation() {
    let mut hub = Hub::new(&["first-add"]);
    let (mut reader, plan) = joined_pair(&hub);
    let env = client::seal_position(
        &mut NetworkEntropy::from_ready_source(Counter(0x70)),
        &CONTENT_KEY,
        &Position {
            book: hub.book(),
            revision: 1,
            predecessor: None,
            locator: &support::locator(10, 1, 1),
            binding: Binding::Writer(plan.parent),
        },
        &mut [0; 1024],
    ).unwrap().to_vec();
    hub.live = Some((1, env));
    // Sync once so this Newt has a durable local `.nhb` observation for `hub.book()`.
    assert_eq!(reader.pass(&mut hub, None), WAITING);

    // Hub lies with an empty inventory (`count = 0, root = 0^32`). Must abort!
    let mut link = RemovalHub::new(&mut hub, false, plan.intent, vec![]);
    let staged = try_stage(&mut reader, &mut link, &plan, true);
    assert!(matches!(staged, Stage::Abort(FENCE)), "empty inventory cannot omit a local observation");
    assert!(!link.fence);
}

#[test]
fn bad_batch_merkle_proof_aborts_fence_before_staging() {
    let mut hub = Hub::new(&["first-add"]);
    let (mut reader, plan) = joined_pair(&hub);
    let env = client::seal_position(
        &mut NetworkEntropy::from_ready_source(Counter(0x71)),
        &CONTENT_KEY,
        &Position {
            book: hub.book(),
            revision: 1,
            predecessor: None,
            locator: &support::locator(10, 1, 1),
            binding: Binding::Writer(plan.parent),
        },
        &mut [0; 1024],
    ).unwrap().to_vec();
    let source = Source { book: hub.book(), revision: 1, digest: sha256(&env) };
    let mut link = RemovalHub::new(&mut hub, false, plan.intent, vec![source]);
    link.envelopes = vec![env];
    link.tamper_batch_proof = true;
    let staged = try_stage(&mut reader, &mut link, &plan, true);
    assert!(matches!(staged, Stage::Abort(FENCE)), "tampered batch subtree proof must abort");
    assert_eq!(link.stage_batches, 0, "tampered batch proof must abort before staging");
    assert!(!link.fence);
}

// A writer record for `book` at revision 1. With `payload`, the record is
// re-encrypted around that padded payload instead of the locator's.
fn writer_record(book: &[u8; 16], parent: verified::Checkpoint, payload: Option<&[u8; RECORD_BUCKET]>) -> Vec<u8> {
    let mut envelope = client::seal_position(
        &mut NetworkEntropy::from_ready_source(Counter(0x71)),
        &CONTENT_KEY,
        &Position {
            book: *book,
            revision: 1,
            predecessor: None,
            locator: &support::locator(10, 1, 1),
            binding: Binding::Writer(parent),
        },
        &mut [0; 1024],
    ).unwrap().to_vec();
    if let Some(payload) = payload {
        // Tail: nonce bstr (13), payload bstr header (3), payload, tag bstr (17).
        let sealed = envelope.len() - 17 - RECORD_BUCKET;
        let header = envelope[1..sealed - 3 - 13].to_vec();
        let mut bucket = *payload;
        let seal = newt_hub_protocol::crypto::seal_record(
            &mut NetworkEntropy::from_ready_source(Counter(0x72)), &CONTENT_KEY, &header, &mut bucket,
        ).unwrap();
        envelope[sealed - 3 - 12..sealed - 3].copy_from_slice(&seal.nonce);
        envelope[sealed..][..RECORD_BUCKET].copy_from_slice(&bucket);
        envelope[sealed + RECORD_BUCKET + 1..].copy_from_slice(&seal.tag);
    }
    envelope
}

fn padded(locator: &[u8]) -> [u8; RECORD_BUCKET] {
    let mut bucket = [0; RECORD_BUCKET];
    Codec::new(&V1Bounds, |_| Ok(true)).pad_locator(locator, &mut bucket).unwrap();
    bucket
}

// Stage a fresh one-book removal over the envelope `source` writes and
// return what it staged.
fn stage_one(source: impl FnOnce(&[u8; 16], verified::Checkpoint) -> Vec<u8>) -> (Stage, Vec<Vec<u8>>, Removal, [u8; 16]) {
    let mut hub = Hub::new(&["first-add"]);
    let (mut reader, plan) = joined_pair(&hub);
    let book = hub.book();
    let envelope = source(&book, plan.parent);
    let source = Source { book, revision: 1, digest: sha256(&envelope) };
    let mut link = RemovalHub::new(&mut hub, false, plan.intent, vec![source]);
    link.envelopes = vec![envelope];
    let staged = try_stage(&mut reader, &mut link, &plan, true);
    (staged, core::mem::take(&mut link.staged), plan, book)
}

// The replacement opens under the issued key to exactly `payload`.
fn assert_carried(staged: &[Vec<u8>], plan: &Removal, book: &[u8; 16], payload: &[u8; RECORD_BUCKET]) {
    let target = verified::Checkpoint { version: plan.parent.version + 1, epoch: plan.parent.epoch + 1, ..plan.parent };
    let [replacement] = staged else { panic!("one replacement must be staged, got {}", staged.len()) };
    cutover::verify_replacement(
        P256::of::<Issued>(), replacement, &target, book, &[0x25; 32], &sha256(payload), &mut [0; RECORD_BUCKET],
    ).expect("the replacement must open to the source's padded payload");
}

// A record form this firmware cannot read must not block removal or key
// rotation: its payload is resealed for the new key byte for byte.
#[test]
fn removal_reseals_an_authentic_record_it_cannot_read_unchanged() {
    let payload = [0xa5; RECORD_BUCKET];
    assert!(Codec::new(&V1Bounds, |_| Ok(true)).unpad_locator(&payload).is_err());
    let (staged, replacements, plan, book) = stage_one(|book, parent| writer_record(book, parent, Some(&payload)));
    assert!(matches!(staged, Stage::Draft { .. }), "an unreadable authentic record must reseal");
    assert_carried(&replacements, &plan, &book, &payload);
}

#[test]
fn removal_reseals_a_locator_record_to_the_same_locator() {
    let (staged, replacements, plan, book) = stage_one(|book, parent| writer_record(book, parent, None));
    assert!(matches!(staged, Stage::Draft { .. }), "a locator record must reseal");
    let locator = padded(&support::locator(10, 1, 1));
    assert_carried(&replacements, &plan, &book, &locator);
}

// Authentication still gates the reseal: a changed ciphertext or tag aborts
// the fence before anything is staged.
#[test]
fn removal_aborts_on_a_changed_source_ciphertext_or_tag() {
    // First and last ciphertext bytes, then the last tag byte.
    for from_end in [17 + RECORD_BUCKET, 18, 1] {
        let (staged, replacements, _, _) = stage_one(|book, parent| {
            let mut envelope = writer_record(book, parent, Some(&[0xa5; RECORD_BUCKET]));
            let at = envelope.len() - from_end;
            envelope[at] ^= 1;
            envelope
        });
        assert!(matches!(staged, Stage::Abort(FENCE)), "a source tampered {from_end} bytes from its end must abort");
        assert!(replacements.is_empty(), "a tampered source must stage nothing");
    }
}

#[test]
fn resumed_frontier_mismatched_inventory_root_refuses_to_restart() {
    let mut hub = Hub::new(&["first-add"]);
    let (mut reader, plan) = joined_pair(&hub);
    let (mut package, mut stored) = prepare_journal(&mut reader, &plan);
    let key = [0x25; 32];
    let mac = FrontierMac(&key);
    let expected = Inventory { fence: FENCE, root: [0x44; 32], count: 2 };
    {
        let mut file = hub_records::RecordFile::cutover(&mut reader.card.fat, &mut reader.card.facts, STATE).unwrap();
        let mut frontier = Frontier::start(&mut stored, package.first_chunk_mut::<STATE_BYTES>().unwrap(), &expected, &mac).unwrap();
        frontier.push::<Sha256>(&[0x01; 16], [0xaa; 32]).unwrap();
        frontier.save::<_, Sha256>(&mut file, &mut [0; SECTOR]).held().unwrap();
    }
    // Tamper the saved inventory_root in the v3 frontier payload: must fail closed
    // (Retry) with 0 begin_merkle calls and 0 aborts, never restarting from zero.
    package[32] ^= 0xff;
    let mut link = RemovalHub::new(&mut hub, true, plan.intent, vec![]);
    let staged = try_stage_with(&mut reader, &mut link, &plan, false, &mut package, &mut stored);
    assert!(matches!(staged, Stage::Retry), "tampered v3 frontier on resume must fail closed");
    assert_eq!(link.pairing_pending_calls, 0, "tampered v3 frontier must fail closed before any network call");
    assert_eq!(link.merkle_begins, 0, "resumed v3 frontier must never call begin_merkle");
    assert!(link.fence, "tampered v3 frontier must not abort or restart");
    assert_eq!(link.aborts, 0, "tampered v3 frontier must send no abort");

    // Even when the local scan is refused (corrupt .nhb), a tampered v3 frontier
    // must still fail closed before acting on LocalScan::Refused (no abort, journal kept).
    let bad = vec![0; hub_book_state::FILE_BYTES];
    reader.card.model.files.insert(
        format!("{STATE}/nhd1d1d1d1d1d1d.nhb"),
        model::File { durable: bad.clone(), readable: bad },
    );
    let staged = try_stage_with(&mut reader, &mut link, &plan, false, &mut package, &mut stored);
    assert!(matches!(staged, Stage::Retry), "tampered v3 frontier + LocalScan::Refused must fail closed");
    assert_eq!(link.merkle_begins, 0);
    assert!(link.fence, "tampered v3 frontier + LocalScan::Refused must not abort");
    assert_eq!(link.aborts, 0, "tampered v3 frontier + LocalScan::Refused must send no abort");
}

#[test]
fn cold_boot_rejects_newer_local_revision_in_already_staged_prefix() {
    let mut hub = Hub::new(&["first-add"]);
    let (mut reader, plan) = joined_pair(&hub);
    let book_a = hub.book();
    let mut book_b = book_a;
    book_b[0] = book_b[0].wrapping_add(1);
    assert!(book_a < book_b);

    let seal_rev = |book: [u8; 16], rev: u32, pred: Option<Hash>, seed: u8| {
        client::seal_position(
            &mut NetworkEntropy::from_ready_source(Counter(seed)),
            &CONTENT_KEY,
            &Position {
                book,
                revision: rev,
                predecessor: pred,
                locator: &support::locator(10 + rev as u64, 1, 1),
                binding: Binding::Writer(plan.parent),
            },
            &mut [0; 1024],
        ).unwrap().to_vec()
    };

    let env_a7 = seal_rev(book_a, 7, Some([0x17; 32]), 0x91);
    let env_a8 = seal_rev(book_a, 8, Some(sha256(&env_a7)), 0x92);
    let env_b1 = seal_rev(book_b, 1, None, 0x93);

    // Sync book_a at rev 7 first.
    hub.live = Some((7, env_a7.clone()));
    assert_eq!(reader.pass(&mut hub, None), WAITING);

    // Checkpoint v3 frontier with book_a@7 already staged (staged_count = 1 of 2).
    let sources = vec![
        Source { book: book_a, revision: 7, digest: sha256(&env_a7) },
        Source { book: book_b, revision: 1, digest: sha256(&env_b1) },
    ];
    let inv_root = inventory_root(&sources);
    let (mut package, mut stored) = prepare_journal(&mut reader, &plan);
    let key = [0x25; 32];
    let mac = FrontierMac(&key);
    let expected = Inventory { fence: FENCE, root: inv_root.hash, count: inv_root.count };
    {
        let mut file = hub_records::RecordFile::cutover(&mut reader.card.fat, &mut reader.card.facts, STATE).unwrap();
        let mut frontier = Frontier::start(&mut stored, package.first_chunk_mut::<STATE_BYTES>().unwrap(), &expected, &mac).unwrap();
        frontier.push::<Sha256>(&book_a, [0xbb; 32]).unwrap();
        frontier.save::<_, Sha256>(&mut file, &mut [0; SECTOR]).held().unwrap();
    }

    // Now advance book_a on SD to rev 8 (SAME local book count = 1, still <= last_book!).
    hub.live = Some((8, env_a8));
    assert_eq!(reader.pass(&mut hub, None), WAITING);

    // Cold boot (cursor = None) must replay prefix [0..1) against proof-verified inventory
    // and abort because local rev 8 > frozen rev 7.
    let mut link = RemovalHub::new(&mut hub, true, plan.intent, sources);
    link.envelopes = vec![env_a7, env_b1];
    let staged = try_stage_with(&mut reader, &mut link, &plan, false, &mut package, &mut stored);
    assert!(matches!(staged, Stage::Abort(FENCE)), "newer local rev in staged prefix must abort");
    assert_eq!(link.stage_batches, 0, "must abort during prefix verification before staging");
    assert!(!link.fence);
}

#[test]
fn cold_boot_rejects_conflicting_predecessor_in_already_staged_prefix() {
    let mut hub = Hub::new(&["first-add"]);
    let (mut reader, plan) = joined_pair(&hub);
    let book_a = hub.book();
    let mut book_b = book_a;
    book_b[0] = book_b[0].wrapping_add(1);
    assert!(book_a < book_b);

    let seal_rev = |book: [u8; 16], rev: u32, pred: Option<Hash>, loc: u64, seed: u8| {
        client::seal_position(
            &mut NetworkEntropy::from_ready_source(Counter(seed)),
            &CONTENT_KEY,
            &Position {
                book,
                revision: rev,
                predecessor: pred,
                locator: &support::locator(loc, 1, 1),
                binding: Binding::Writer(plan.parent),
            },
            &mut [0; 1024],
        ).unwrap().to_vec()
    };

    // Frozen book_a is at rev 7 naming `good_pred`, while local SD holds rev 6 with a
    // DIFFERENT digest (`bad_pred != good_pred`). Prefix replay MUST check predecessor!
    let env_a6_good = seal_rev(book_a, 6, Some([0x16; 32]), 100, 0xa1);
    let env_a6_bad = seal_rev(book_a, 6, Some([0x16; 32]), 200, 0xa2);
    assert_ne!(sha256(&env_a6_good), sha256(&env_a6_bad));
    let env_a7 = seal_rev(book_a, 7, Some(sha256(&env_a6_good)), 101, 0xa3);
    let env_b1 = seal_rev(book_b, 1, None, 10, 0xa4);

    // Sync the conflicting rev 6 onto local SD `.nhb`.
    hub.live = Some((6, env_a6_bad));
    assert_eq!(reader.pass(&mut hub, None), WAITING);

    let sources = vec![
        Source { book: book_a, revision: 7, digest: sha256(&env_a7) },
        Source { book: book_b, revision: 1, digest: sha256(&env_b1) },
    ];
    let inv_root = inventory_root(&sources);
    let (mut package, mut stored) = prepare_journal(&mut reader, &plan);
    let key = [0x25; 32];
    let mac = FrontierMac(&key);
    let expected = Inventory { fence: FENCE, root: inv_root.hash, count: inv_root.count };
    {
        let mut file = hub_records::RecordFile::cutover(&mut reader.card.fat, &mut reader.card.facts, STATE).unwrap();
        let mut frontier = Frontier::start(&mut stored, package.first_chunk_mut::<STATE_BYTES>().unwrap(), &expected, &mac).unwrap();
        frontier.push::<Sha256>(&book_a, [0xbc; 32]).unwrap();
        frontier.save::<_, Sha256>(&mut file, &mut [0; SECTOR]).held().unwrap();
    }

    let mut link = RemovalHub::new(&mut hub, true, plan.intent, sources);
    link.envelopes = vec![env_a7, env_b1];
    let staged = try_stage_with(&mut reader, &mut link, &plan, false, &mut package, &mut stored);
    assert!(matches!(staged, Stage::Abort(FENCE)), "conflicting predecessor in staged prefix must abort");
    assert_eq!(link.stage_batches, 0, "conflicting predecessor must abort before staging");
    assert!(!link.fence);
}

#[test]
fn resumed_frontier_reconciles_committed_abort_without_re_fencing() {
    // Subtest A: v3 frontier within 24h abort receipt TTL -> MutationStatus returns Committed(FENCE).
    {
        let mut hub = Hub::new(&["first-add"]);
        let (mut reader, plan) = joined_pair(&hub);
        let (mut package, mut stored) = prepare_journal(&mut reader, &plan);
        let key = [0x25; 32];
        let mac = FrontierMac(&key);
        let expected = Inventory { fence: FENCE, root: [0x44; 32], count: 2 };
        {
            let mut file = hub_records::RecordFile::cutover(&mut reader.card.fat, &mut reader.card.facts, STATE).unwrap();
            let mut frontier = Frontier::start(&mut stored, package.first_chunk_mut::<STATE_BYTES>().unwrap(), &expected, &mac).unwrap();
            frontier.push::<Sha256>(&[0x01; 16], [0xaa; 32]).unwrap();
            frontier.save::<_, Sha256>(&mut file, &mut [0; SECTOR]).held().unwrap();
        }
        let mut link = RemovalHub::new(&mut hub, false, plan.intent, vec![]);
        link.abort_committed_fence = Some(FENCE);
        let staged = try_stage_with(&mut reader, &mut link, &plan, false, &mut package, &mut stored);
        assert!(matches!(staged, Stage::AlreadyAborted), "committed abort receipt must reconcile to AlreadyAborted");
        assert_eq!(link.pairing_pending_calls, 0, "committed abort receipt must reconcile before pairing/pending probe");
        assert_eq!(link.merkle_begins, 0, "reconciling committed abort must not call begin_merkle");
        assert!(!link.fence, "reconciling committed abort must never re-fence");
    }

    // Subtest B: nonempty v3 frontier AFTER 24h abort receipt expiry (`MutationStatus` returns
    // Pending, Hub is unfenced) -> positive 200 OK `/v1/pairing/pending` reconciles to
    // AlreadyAborted WITHOUT calling `begin_merkle` or re-fencing.
    {
        let mut hub = Hub::new(&["first-add"]);
        let (mut reader, plan) = joined_pair(&hub);
        let (mut package, mut stored) = prepare_journal(&mut reader, &plan);
        let key = [0x25; 32];
        let mac = FrontierMac(&key);
        let expected = Inventory { fence: FENCE, root: [0x44; 32], count: 2 };
        {
            let mut file = hub_records::RecordFile::cutover(&mut reader.card.fat, &mut reader.card.facts, STATE).unwrap();
            let mut frontier = Frontier::start(&mut stored, package.first_chunk_mut::<STATE_BYTES>().unwrap(), &expected, &mac).unwrap();
            frontier.push::<Sha256>(&[0x01; 16], [0xaa; 32]).unwrap();
            frontier.save::<_, Sha256>(&mut file, &mut [0; SECTOR]).held().unwrap();
        }
        let mut link = RemovalHub::new(&mut hub, false, plan.intent, vec![]);
        link.abort_committed_fence = None;
        let staged = try_stage_with(&mut reader, &mut link, &plan, false, &mut package, &mut stored);
        assert!(matches!(staged, Stage::AlreadyAborted), "expired abort receipt on v3 frontier must reconcile via pairing/pending");
        assert_eq!(link.pairing_pending_calls, 1);
        assert_eq!(link.merkle_begins, 0, "expired abort receipt must not call begin_merkle");
        assert!(!link.fence, "expired abort receipt must never re-fence");
    }

    // Subtest B2: EMPTY v3 frontier (`saved_count == 0`, 0-book inventory) AFTER 24h abort
    // receipt expiry -> positive 200 OK `/v1/pairing/pending` reconciles to AlreadyAborted
    // WITHOUT calling `begin_merkle` or permanently re-fencing.
    {
        let mut hub = Hub::new(&["first-add"]);
        let (mut reader, plan) = joined_pair(&hub);
        let (mut package, mut stored) = prepare_journal(&mut reader, &plan);
        let key = [0x25; 32];
        let mac = FrontierMac(&key);
        let expected = Inventory { fence: FENCE, root: [0; 32], count: 0 };
        {
            let mut file = hub_records::RecordFile::cutover(&mut reader.card.fat, &mut reader.card.facts, STATE).unwrap();
            let mut frontier = Frontier::start(&mut stored, package.first_chunk_mut::<STATE_BYTES>().unwrap(), &expected, &mac).unwrap();
            frontier.save::<_, Sha256>(&mut file, &mut [0; SECTOR]).held().unwrap();
        }
        let mut link = RemovalHub::new(&mut hub, false, plan.intent, vec![]);
        link.abort_committed_fence = None;
        let staged = try_stage_with(&mut reader, &mut link, &plan, false, &mut package, &mut stored);
        assert!(matches!(staged, Stage::AlreadyAborted), "expired abort receipt on empty v3 frontier must reconcile via pairing/pending");
        assert_eq!(link.pairing_pending_calls, 1);
        assert_eq!(link.merkle_begins, 0, "expired abort receipt on empty v3 frontier must not call begin_merkle");
        assert!(!link.fence);
    }

    // Subtest C: nonempty v2 progress AFTER 24h abort receipt expiry (`MutationStatus` returns
    // Pending, Hub is unfenced) -> positive 200 OK `/v1/pairing/pending` reconciles to
    // AlreadyAborted cleanly with 0 abort retries!
    {
        let mut hub = Hub::new(&["first-add"]);
        let (mut reader, plan) = joined_pair(&hub);
        let (mut package, mut stored) = prepare_journal(&mut reader, &plan);
        let mut legacy_progress = [0u8; 32 + 84];
        legacy_progress[..32].copy_from_slice(&LEGACY_FENCE);
        let tag = removal::progress_tag(&[0x25; 32], &legacy_progress).unwrap();
        {
            let mut file = hub_records::RecordFile::cutover(&mut reader.card.fat, &mut reader.card.facts, STATE).unwrap();
            journal::save_progress::<_, Sha256>(&mut file, &stored, &legacy_progress, &tag, &mut [0; SECTOR])
                .held().unwrap();
            let mut work = journal::Work {
                sector: &mut [0; SECTOR],
                key: &mut [0; SEALED_KEY_BYTES],
                package: &mut package,
            };
            stored = journal::read::<_, Sha256>(&mut file, &mut work).unwrap();
        }
        let mut link = RemovalHub::new(&mut hub, false, plan.intent, vec![]);
        link.abort_committed_fence = None;
        link.legacy_fence = Some(LEGACY_FENCE);
        let id_key = *reader.credentials.keys.as_ref().unwrap().id;
        let mut frame = vec![0; newt_core::frame::FRAME_BYTES];
        let local = {
            let mut card = hub_one_book::Card {
                native: &mut reader.card.fat, facts: &mut reader.card.facts, state: STATE, lost: || false,
                #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
            };
            removal::sort_local(&mut card, &plan.parent.collection, &id_key, &mut frame).unwrap()
        };
        let mut cursor = None;
        let mut card = hub_one_book::Card {
            native: &mut reader.card.fat, facts: &mut reader.card.facts, state: STATE, lost: || false,
            #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
        };
        let staged = hub_loan::network_with(&mut frame, |room, scratch| {
            let mut entropy = NetworkEntropy::from_ready_source(Counter(0xc0));
            removal::stage::<_, _, Issued, _>(
                &mut link, &mut card, &reader.credentials, &plan, &[0x25; 32],
                room, scratch, &mut package, &mut None, &mut entropy, &mut stored, false, &local, &mut cursor,
            )
        }).unwrap();
        assert!(matches!(staged, Stage::AlreadyAborted), "expired abort receipt on v2 progress must reconcile via pairing/pending");
        assert_eq!(link.pairing_pending_calls, 1);
        assert_eq!(link.aborts, 0);
        assert_eq!(link.merkle_begins, 0);
        assert!(!link.fence);
    }

    // Subtest D: Two fast 403 refusals (superseded challenges) MUST NEVER clear an active fence
    // AND on an unfenced Hub with a healthy next request MUST NEVER call begin_merkle or re-fence!
    {
        // D1a: UNFENCED Hub (expired abort receipt), NONEMPTY v3 frontier, two refused
        // `/v1/pairing/pending` probes followed by a HEALTHY next request (`refuse_begin_merkle = false`)!
        // Must NOT call `begin_merkle` (0 re-fences), must fail closed via fence-bound `read_batch` -> Retry,
        // and the very next healthy attempt reconciles cleanly to AlreadyAborted!
        let mut hub = Hub::new(&["first-add"]);
        let (mut reader, plan) = joined_pair(&hub);
        let (mut package, mut stored) = prepare_journal(&mut reader, &plan);
        let key = [0x25; 32];
        let mac = FrontierMac(&key);
        let expected = Inventory { fence: FENCE, root: [0x44; 32], count: 2 };
        {
            let mut file = hub_records::RecordFile::cutover(&mut reader.card.fat, &mut reader.card.facts, STATE).unwrap();
            let mut frontier = Frontier::start(&mut stored, package.first_chunk_mut::<STATE_BYTES>().unwrap(), &expected, &mac).unwrap();
            frontier.push::<Sha256>(&[0x01; 16], [0xaa; 32]).unwrap();
            frontier.save::<_, Sha256>(&mut file, &mut [0; SECTOR]).held().unwrap();
        }
        let mut link = RemovalHub::new(&mut hub, false, plan.intent, vec![]);
        link.refuse_pairing_pending_times = 2;
        let staged = try_stage_with(&mut reader, &mut link, &plan, false, &mut package, &mut stored);
        assert!(matches!(staged, Stage::Retry), "nonempty v3 frontier after two refused probes on unfenced Hub must Retry via fence-bound read_batch");
        assert_eq!(link.merkle_begins, 0, "resumed nonempty v3 frontier must never call begin_merkle");
        assert_eq!(link.read_batches, 1, "must probe only with fence-bound read_batch");
        assert!(!link.fence, "unfenced Hub must stay unfenced");
        // Next healthy attempt sees 200 OK `/v1/pairing/pending` -> AlreadyAborted!
        let reconciled = try_stage_with(&mut reader, &mut link, &plan, false, &mut package, &mut stored);
        assert!(matches!(reconciled, Stage::AlreadyAborted));
        assert_eq!(link.merkle_begins, 0);

        // D1b: UNFENCED Hub (expired abort receipt), EMPTY v3 frontier (`count == 0`), two refused
        // `/v1/pairing/pending` probes followed by a HEALTHY next request (`refuse_begin_merkle = false`)!
        // Must NOT call `begin_merkle`, must NOT return `Draft`, must only attempt fence-bound abort
        // (which returns None on unfenced Hub), leaving Hub unfenced so next attempt reconciles!
        let mut hub = Hub::new(&["first-add"]);
        let (mut reader, plan) = joined_pair(&hub);
        let (mut package, mut stored) = prepare_journal(&mut reader, &plan);
        let expected = Inventory { fence: FENCE, root: [0; 32], count: 0 };
        {
            let mut file = hub_records::RecordFile::cutover(&mut reader.card.fat, &mut reader.card.facts, STATE).unwrap();
            let mut frontier = Frontier::start(&mut stored, package.first_chunk_mut::<STATE_BYTES>().unwrap(), &expected, &mac).unwrap();
            frontier.save::<_, Sha256>(&mut file, &mut [0; SECTOR]).held().unwrap();
        }
        let mut link = RemovalHub::new(&mut hub, false, plan.intent, vec![]);
        link.refuse_pairing_pending_times = 2;
        let id_key = *reader.credentials.keys.as_ref().unwrap().id;
        let mut frame = vec![0; newt_core::frame::FRAME_BYTES];
        let local = {
            let mut card = hub_one_book::Card {
                native: &mut reader.card.fat, facts: &mut reader.card.facts, state: STATE, lost: || false,
                #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
            };
            removal::sort_local(&mut card, &plan.parent.collection, &id_key, &mut frame).unwrap()
        };
        let mut cursor = None;
        let mut card = hub_one_book::Card {
            native: &mut reader.card.fat, facts: &mut reader.card.facts, state: STATE, lost: || false,
            #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
        };
        let (staged, aborted) = hub_loan::network_with(&mut frame, |room, scratch| {
            let mut entropy = NetworkEntropy::from_ready_source(Counter(0xc2));
            let s = removal::stage::<_, _, Issued, _>(
                &mut link, &mut card, &reader.credentials, &plan, &[0x25; 32],
                room, scratch, &mut package, &mut None, &mut entropy, &mut stored, false, &local, &mut cursor,
            );
            let a = removal::abort::<_, Issued, _>(
                &mut link, &reader.credentials, &mut entropy, &plan, &FENCE, room, scratch, &stored,
            );
            (s, a)
        }).unwrap();
        assert!(matches!(staged, Stage::Abort(FENCE)), "empty v3 frontier after two refused probes must only attempt fence-bound abort, never Draft");
        assert!(aborted.is_none(), "fence-bound abort on unfenced Hub must return None");
        assert_eq!(link.merkle_begins, 0, "resumed empty v3 frontier must never call begin_merkle");
        assert!(!link.fence, "unfenced Hub must stay unfenced");
        // Next healthy attempt sees 200 OK `/v1/pairing/pending` -> AlreadyAborted!
        let reconciled = try_stage_with(&mut reader, &mut link, &plan, false, &mut package, &mut stored);
        assert!(matches!(reconciled, Stage::AlreadyAborted));
        assert_eq!(link.merkle_begins, 0);

        // D1c: ACTIVE v3 frontier with 403s on pairing/pending -> Retry (never AlreadyAborted!).
        let mut hub = Hub::new(&["first-add"]);
        let (mut reader, plan) = joined_pair(&hub);
        let (mut package, mut stored) = prepare_journal(&mut reader, &plan);
        let expected = Inventory { fence: FENCE, root: [0x44; 32], count: 2 };
        {
            let mut file = hub_records::RecordFile::cutover(&mut reader.card.fat, &mut reader.card.facts, STATE).unwrap();
            let mut frontier = Frontier::start(&mut stored, package.first_chunk_mut::<STATE_BYTES>().unwrap(), &expected, &mac).unwrap();
            frontier.push::<Sha256>(&[0x01; 16], [0xaa; 32]).unwrap();
            frontier.save::<_, Sha256>(&mut file, &mut [0; SECTOR]).held().unwrap();
        }
        let mut link = RemovalHub::new(&mut hub, true, plan.intent, vec![]);
        link.refuse_pairing_pending = true;
        link.refuse_read_batch = true;
        let staged = try_stage_with(&mut reader, &mut link, &plan, false, &mut package, &mut stored);
        assert!(matches!(staged, Stage::Retry), "403 refusals while fence is active must never reconcile to AlreadyAborted");
        assert!(link.fence, "active fence must stay fenced");

        // D2: active v2/persisted abort fence with 403s on both pairing/pending and abort ->
        // `stage` returns Abort (not AlreadyAborted) and `removal::abort` returns None (never clears `.nhc`)!
        let mut hub = Hub::new(&["first-add"]);
        let (mut reader, plan) = joined_pair(&hub);
        let (mut package, mut stored) = prepare_journal(&mut reader, &plan);
        let tag = removal::progress_tag(&[0x25; 32], &LEGACY_FENCE).unwrap();
        {
            let mut file = hub_records::RecordFile::cutover(&mut reader.card.fat, &mut reader.card.facts, STATE).unwrap();
            journal::save_progress::<_, Sha256>(&mut file, &stored, &LEGACY_FENCE, &tag, &mut [0; SECTOR])
                .held().unwrap();
            let mut work = journal::Work {
                sector: &mut [0; SECTOR],
                key: &mut [0; SEALED_KEY_BYTES],
                package: &mut package,
            };
            stored = journal::read::<_, Sha256>(&mut file, &mut work).unwrap();
        }
        let mut link = RemovalHub::new(&mut hub, true, plan.intent, vec![]);
        link.refuse_pairing_pending = true;
        link.refuse_abort = true;
        link.legacy_fence = Some(LEGACY_FENCE);
        let id_key = *reader.credentials.keys.as_ref().unwrap().id;
        let mut frame = vec![0; newt_core::frame::FRAME_BYTES];
        let local = {
            let mut card = hub_one_book::Card {
                native: &mut reader.card.fat, facts: &mut reader.card.facts, state: STATE, lost: || false,
                #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
            };
            removal::sort_local(&mut card, &plan.parent.collection, &id_key, &mut frame).unwrap()
        };
        let mut cursor = None;
        let mut card = hub_one_book::Card {
            native: &mut reader.card.fat, facts: &mut reader.card.facts, state: STATE, lost: || false,
            #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
        };
        let (staged, aborted) = hub_loan::network_with(&mut frame, |room, scratch| {
            let mut entropy = NetworkEntropy::from_ready_source(Counter(0xc1));
            let s = removal::stage::<_, _, Issued, _>(
                &mut link, &mut card, &reader.credentials, &plan, &[0x25; 32],
                room, scratch, &mut package, &mut None, &mut entropy, &mut stored, false, &local, &mut cursor,
            );
            let a = removal::abort::<_, Issued, _>(
                &mut link, &reader.credentials, &mut entropy, &plan, &LEGACY_FENCE, room, scratch, &stored,
            );
            (s, a)
        }).unwrap();
        assert!(matches!(staged, Stage::Abort(LEGACY_FENCE)), "403s on pairing/pending must not claim AlreadyAborted");
        assert!(aborted.is_none(), "403 refusal on /v1/cutover/abort must never confirm fence lifted");
        assert!(link.fence, "active fence must stay fenced");

        // D3: Closing HTTP 403 (`Connection: close` -> `kept_refusal == false`) on
        // `/v1/pairing/pending` MUST NOT strand a live empty v3 frontier or a Branch A
        // saved fence: both hold an authenticated fence ID and must proceed to fence-bound
        // abort and lift the live fence on a fresh connection!
        {
            let mut hub = Hub::new(&["first-add"]);
            let (mut reader, plan) = joined_pair(&hub);
            let (mut package, mut stored) = prepare_journal(&mut reader, &plan);
            let expected = Inventory { fence: FENCE, root: [0; 32], count: 0 };
            {
                let mut file = hub_records::RecordFile::cutover(&mut reader.card.fat, &mut reader.card.facts, STATE).unwrap();
                let mut frontier = Frontier::start(&mut stored, package.first_chunk_mut::<STATE_BYTES>().unwrap(), &expected, &mac).unwrap();
                frontier.save::<_, Sha256>(&mut file, &mut [0; SECTOR]).held().unwrap();
            }
            let mut link = RemovalHub::new(&mut hub, true, plan.intent, vec![]);
            link.closing_pairing_pending_403 = true;
            let staged = try_stage_with(&mut reader, &mut link, &plan, false, &mut package, &mut stored);
            assert!(matches!(staged, Stage::Abort(FENCE)), "closing HTTP 403 on pairing/pending must not strand a live empty v3 frontier");
            assert_eq!(link.aborts, 1);
            assert!(!link.fence, "live empty v3 frontier must be lifted after closing 403 on pairing/pending");
        }
        {
            let mut hub = Hub::new(&["first-add"]);
            let (mut reader, plan) = joined_pair(&hub);
            let (mut package, mut stored) = prepare_journal(&mut reader, &plan);
            let tag = removal::progress_tag(&[0x25; 32], &LEGACY_FENCE).unwrap();
            {
                let mut file = hub_records::RecordFile::cutover(&mut reader.card.fat, &mut reader.card.facts, STATE).unwrap();
                journal::save_progress::<_, Sha256>(&mut file, &stored, &LEGACY_FENCE, &tag, &mut [0; SECTOR])
                    .held().unwrap();
                let mut work = journal::Work {
                    sector: &mut [0; SECTOR],
                    key: &mut [0; SEALED_KEY_BYTES],
                    package: &mut package,
                };
                stored = journal::read::<_, Sha256>(&mut file, &mut work).unwrap();
            }
            let mut link = RemovalHub::new(&mut hub, true, plan.intent, vec![]);
            link.closing_pairing_pending_403 = true;
            link.legacy_fence = Some(LEGACY_FENCE);
            let staged = try_stage_with(&mut reader, &mut link, &plan, false, &mut package, &mut stored);
            assert!(matches!(staged, Stage::Abort(LEGACY_FENCE)), "closing HTTP 403 on pairing/pending must not strand a live Branch A fence");
            assert_eq!(link.aborts, 1);
            assert!(!link.fence);
        }
    }
}

#[test]
fn zero_progress_abort_persists_fence_before_sending_abort() {
    // Path 1: fresh Merkle removal immediately saves its authenticated v3 frontier (with FENCE)
    // right after `begin_merkle` BEFORE batch 0 -> bad batch proof aborts with FENCE already durable!
    {
        let mut hub = Hub::new(&["first-add"]);
        let (mut reader, plan) = joined_pair(&hub);
        let env = client::seal_position(
            &mut NetworkEntropy::from_ready_source(Counter(0xb1)),
            &CONTENT_KEY,
            &Position {
                book: hub.book(),
                revision: 1,
                predecessor: None,
                locator: &support::locator(10, 1, 1),
                binding: Binding::Writer(plan.parent),
            },
            &mut [0; 1024],
        ).unwrap().to_vec();
        let source = Source { book: hub.book(), revision: 1, digest: sha256(&env) };
        let (mut package, mut stored) = prepare_journal(&mut reader, &plan);
        let id_key = *reader.credentials.keys.as_ref().unwrap().id;
        let mut frame = vec![0; newt_core::frame::FRAME_BYTES];
        let local = {
            let mut card = hub_one_book::Card {
                native: &mut reader.card.fat, facts: &mut reader.card.facts, state: STATE, lost: || false,
                #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
            };
            removal::sort_local(&mut card, &plan.parent.collection, &id_key, &mut frame).unwrap()
        };
        let mut link = RemovalHub::new(&mut hub, false, plan.intent, vec![source]);
        link.envelopes = vec![env];
        link.tamper_batch_proof = true;
        let mut cursor = None;
        let stage_out = {
            let mut card = hub_one_book::Card {
                native: &mut reader.card.fat, facts: &mut reader.card.facts, state: STATE, lost: || false,
                #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
            };
            hub_loan::network_with(&mut frame, |room, scratch| {
                let mut entropy = NetworkEntropy::from_ready_source(Counter(0xb2));
                removal::stage::<_, _, Issued, _>(
                    &mut link, &mut card, &reader.credentials, &plan, &[0x25; 32],
                    room, scratch, &mut package, &mut None, &mut entropy, &mut stored, true, &local, &mut cursor,
                )
            }).unwrap()
        };
        assert!(matches!(stage_out, Stage::Abort(FENCE)));
        // Before `/v1/cutover/abort` is even sent, `.nhc` on SD must already hold the authenticated v3 frontier with FENCE!
        let mut restored_pkg = [0; MAX_PACKAGE];
        let mut restored = {
            let mut file = hub_records::RecordFile::cutover(&mut reader.card.fat, &mut reader.card.facts, STATE).unwrap();
            let mut work = journal::Work {
                sector: &mut [0; SECTOR],
                key: &mut [0; SEALED_KEY_BYTES],
                package: &mut restored_pkg,
            };
            journal::read::<_, Sha256>(&mut file, &mut work).unwrap()
        };
        assert!(restored.is_frontier(), "fresh Merkle removal must persist v3 frontier immediately after begin_merkle");
        assert_eq!(&restored_pkg[..32], &FENCE);

        // Simulate lost abort reply + cold boot: next `stage` reconciles via AlreadyAborted (0 begin_merkle!).
        let mut link2 = RemovalHub::new(&mut hub, false, plan.intent, vec![]);
        link2.abort_committed_fence = Some(FENCE);
        let staged2 = try_stage_with(&mut reader, &mut link2, &plan, false, &mut restored_pkg, &mut restored);
        assert!(matches!(staged2, Stage::AlreadyAborted), "reboot after batch-0 Merkle abort must reconcile");
        assert_eq!(link2.merkle_begins, 0, "must not restart removal after batch-0 Merkle abort");
    }

    // Path 2: invalid `begin_merkle` inventory (`count == 0` with non-zero root -> `Frontier::start == None`)
    // persists a 32-byte authenticated abort fence record before sending abort!
    {
        let mut hub = Hub::new(&["first-add"]);
        let (mut reader, plan) = joined_pair(&hub);
        let (mut package, mut stored) = prepare_journal(&mut reader, &plan);
        let id_key = *reader.credentials.keys.as_ref().unwrap().id;
        let mut frame = vec![0; newt_core::frame::FRAME_BYTES];
        let local = {
            let mut card = hub_one_book::Card {
                native: &mut reader.card.fat, facts: &mut reader.card.facts, state: STATE, lost: || false,
                #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
            };
            removal::sort_local(&mut card, &plan.parent.collection, &id_key, &mut frame).unwrap()
        };
        let mut link = RemovalHub::new(&mut hub, false, plan.intent, vec![]);
        link.override_root = Some(ProtoRoot { count: 70_000, hash: [0x99; 32] });
        let mut cursor = None;
        let stage_out = {
            let mut card = hub_one_book::Card {
                native: &mut reader.card.fat, facts: &mut reader.card.facts, state: STATE, lost: || false,
                #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
            };
            hub_loan::network_with(&mut frame, |room, scratch| {
                let mut entropy = NetworkEntropy::from_ready_source(Counter(0xb3));
                removal::stage::<_, _, Issued, _>(
                    &mut link, &mut card, &reader.credentials, &plan, &[0x25; 32],
                    room, scratch, &mut package, &mut None, &mut entropy, &mut stored, true, &local, &mut cursor,
                )
            }).unwrap()
        };
        assert!(matches!(stage_out, Stage::Abort(FENCE)));
        let mut restored_pkg = [0; MAX_PACKAGE];
        let mut restored = {
            let mut file = hub_records::RecordFile::cutover(&mut reader.card.fat, &mut reader.card.facts, STATE).unwrap();
            let mut work = journal::Work {
                sector: &mut [0; SECTOR],
                key: &mut [0; SEALED_KEY_BYTES],
                package: &mut restored_pkg,
            };
            journal::read::<_, Sha256>(&mut file, &mut work).unwrap()
        };
        assert!(!restored.is_frontier() && restored.progress_len() == 32,
            "zero-progress Merkle abort must persist 32-byte fence record before sending abort");
        assert_eq!(&restored_pkg[..32], &FENCE);

        // Simulate lost abort reply + cold boot: next `stage` reconciles via AlreadyAborted (0 begin_merkle!).
        let mut link2 = RemovalHub::new(&mut hub, false, plan.intent, vec![]);
        link2.abort_committed_fence = Some(FENCE);
        let staged2 = try_stage_with(&mut reader, &mut link2, &plan, false, &mut restored_pkg, &mut restored);
        assert!(matches!(staged2, Stage::AlreadyAborted), "reboot after zero-progress Merkle abort must reconcile");
        assert_eq!(link2.merkle_begins, 0, "must not restart removal after zero-progress Merkle abort");
        assert_eq!(link2.legacy_begins, 0);
    }
}

#[test]
fn legacy_upgrade_recovers_and_aborts_inline_fence() {
    // Case A: upgraded after legacy v2 staging progress was saved (`!frontier && progress_len > 0`).
    // Authenticates the saved fence ID directly (real 84-byte row), never calls begin_legacy!
    {
        let mut hub = Hub::new(&["first-add"]);
        let (mut reader, plan) = joined_pair(&hub);
        let (mut package, mut stored) = prepare_journal(&mut reader, &plan);
        let mut legacy_progress = [0u8; 32 + 84];
        legacy_progress[..32].copy_from_slice(&LEGACY_FENCE);
        legacy_progress[32..48].copy_from_slice(&[0x11; 16]);
        let tag = removal::progress_tag(&[0x25; 32], &legacy_progress).unwrap();
        {
            let mut file = hub_records::RecordFile::cutover(&mut reader.card.fat, &mut reader.card.facts, STATE).unwrap();
            journal::save_progress::<_, Sha256>(&mut file, &stored, &legacy_progress, &tag, &mut [0; SECTOR])
                .held().unwrap();
            let mut work = journal::Work {
                sector: &mut [0; SECTOR],
                key: &mut [0; SEALED_KEY_BYTES],
                package: &mut package,
            };
            stored = journal::read::<_, Sha256>(&mut file, &mut work).unwrap();
        }
        assert!(!stored.is_frontier() && stored.progress_len() == 32 + 84);
        // Even if reading `.nhb` observations fails with persistent SD EIO,
        // resumed non-frontier journals skip offline sorting and still lift the live fence!
        reader.card.model.faults.push(Fault::new(Op::Readdir, 1, 10, Effect::Errno("EIO"), 0));
        let mut link = RemovalHub::new(&mut hub, true, plan.intent, vec![]);
        link.refuse_begin_merkle = true;
        link.legacy_fence = Some(LEGACY_FENCE);
        let staged = try_stage_with(&mut reader, &mut link, &plan, false, &mut package, &mut stored);
        assert!(matches!(staged, Stage::Abort(LEGACY_FENCE)), "v2 progress upgrade must abort authenticated saved fence even when .nhb directory returns EIO");
        assert_eq!(link.legacy_begins, 0, "v2 progress upgrade must not call begin_legacy");
        assert_eq!(link.merkle_begins, 0);
        assert_eq!(link.aborts, 1);
        assert!(!link.fence);
    }

    // Case B: ALREADY-ABORTED zero-progress removal (retained legacy OR Merkle begin receipt,
    // UNFENCED Hub) with TWO refused `/v1/pairing/pending` probes followed by a HEALTHY next
    // request! MUST issue ZERO mutating begins (`merkle_begins == 0`, `legacy_begins == 0`),
    // returning LegacyFenceCheck on the refused probes (never mutating automatically) and
    // AlreadyAborted on the healthy next request!
    for is_legacy in [true, false] {
        let mut hub = Hub::new(&["first-add"]);
        let (mut reader, plan) = joined_pair(&hub);
        let (mut package, mut stored) = prepare_journal(&mut reader, &plan);
        let mut link = RemovalHub::new(&mut hub, false, plan.intent, vec![]);
        link.legacy_begin_committed = is_legacy;
        link.merkle_begin_committed = !is_legacy;
        link.legacy_fence = Some(LEGACY_FENCE);
        link.refuse_pairing_pending_times = 2;
        // Attempt 1: two refused probes -> LegacyFenceCheck, ZERO mutating begins!
        let staged = try_stage_with(&mut reader, &mut link, &plan, false, &mut package, &mut stored);
        assert!(matches!(staged, Stage::LegacyFenceCheck), "retained receipt + two refused probes on unfenced Hub must require confirmation with 0 begins");
        assert_eq!(link.merkle_begins, 0, "zero-progress recovery must never call begin_merkle");
        assert_eq!(link.legacy_begins, 0, "zero-progress recovery must never call begin_legacy");
        assert!(!link.fence, "unfenced Hub must stay unfenced");
        // Attempt 2: healthy next request -> AlreadyAborted, ZERO mutating begins!
        let reconciled = try_stage_with(&mut reader, &mut link, &plan, false, &mut package, &mut stored);
        assert!(matches!(reconciled, Stage::AlreadyAborted), "already-aborted zero-progress removal must reconcile to AlreadyAborted");
        assert_eq!(link.merkle_begins, 0);
        assert_eq!(link.legacy_begins, 0);
        assert!(!link.fence);
    }

    // Case C: ALREADY-ABORTED zero-progress removal AFTER >24h receipt expiry (both status
    // queries return Pending) on a HEALTHY UNFENCED Hub -> MUST clear via RestartRequired
    // requiring a fresh user decision without falsely claiming access did not change,
    // NEVER silently calling begin_merkle!
    {
        let mut hub = Hub::new(&["first-add"]);
        let (mut reader, plan) = joined_pair(&hub);
        let (mut package, mut stored) = prepare_journal(&mut reader, &plan);
        let mut link = RemovalHub::new(&mut hub, false, plan.intent, vec![]);
        let staged = try_stage_with(&mut reader, &mut link, &plan, false, &mut package, &mut stored);
        assert!(matches!(staged, Stage::RestartRequired), "ambiguous expired zero-progress journal on unfenced Hub must require fresh user decision");
        assert_eq!(link.merkle_begins, 0, "expired zero-progress journal must never silently call begin_merkle");
        assert_eq!(link.legacy_begins, 0);
        assert!(!link.fence);
    }

    // Case D1: zero-progress resumed journal when Hub is fenced / pairing/pending refused:
    // 1a. Unverified/forged signature on valid v2 body -> Retry (0 begins).
    // 1b. Cryptographically verified next v2 successor -> BeginRefused (0 begins).
    // 2. Replay of current head (`first-add`) -> Retry (0 begins).
    // 3. Malformed first suffix item -> Retry (0 begins).
    // 4. Unchanged roster `[null, []]` -> Retry (0 begins).
    {
        let mut hub = Hub::new(&["first-add"]);
        let (mut reader, plan) = joined_pair(&hub);
        let p256 = P256::of::<Issued>();
        let mut roster = VerifiedRoster::genesis(p256, &hub.collection(), &hub.genesis).unwrap();
        roster.advance_in_place(&hub.successors[0]).unwrap();
        let mut manifest = [0; 48];
        let mut out = Encoder::new(&mut manifest);
        ProtoRoot { count: 0, hash: [0; 32] }.encode(&mut out).unwrap();
        let mut wraps = [[0; newt_hub_protocol::roster::MAX_ROTATION_WRAP]; 1];
        let mut body_buf = [0; 2560];
        let mut entropy = NetworkEntropy::from_ready_source(Counter(0xd1));
        let rotated = roster.remove_device(
            &plan.target, out.finish(), &mut entropy, &ID_KEY, &[0x25; 32], &mut body_buf, &mut wraps,
        ).unwrap();
        let valid_v2 = signed(rotated.body);

        let (mut package, mut stored) = prepare_journal(&mut reader, &plan);

        // 1a. Unverified/forged signature on valid v2 body -> Retry (NEVER BeginRefused!)
        let mut link = RemovalHub::new(&mut hub, true, plan.intent, vec![]);
        link.roster_moved_raw = Some(array(&[vec![0xf6], array(&[valid_v2.clone()]), vec![0]]));
        let staged = try_stage_with(&mut reader, &mut link, &plan, false, &mut package, &mut stored);
        assert!(matches!(staged, Stage::Retry), "unverified successor signature must NOT clear journal via BeginRefused");
        assert_eq!(link.merkle_begins, 0);
        assert_eq!(link.legacy_begins, 0);

        // 1b. Cryptographically verified v2 successor (which may have removed target!) ->
        // RosterChanged (neutral copy, NEVER BeginRefused claiming access did not change).
        Issued::issue(point(&hub.genesis, 0), &valid_v2);
        let mut link = RemovalHub::new(&mut hub, true, plan.intent, vec![]);
        link.roster_moved_raw = Some(array(&[vec![0xf6], array(&[valid_v2]), vec![0]]));
        let staged = try_stage_with(&mut reader, &mut link, &plan, false, &mut package, &mut stored);
        assert!(matches!(staged, Stage::RosterChanged), "verified next successor must return neutral RosterChanged");
        assert_eq!(link.merkle_begins, 0);
        assert_eq!(link.legacy_begins, 0, "must not call mutating begin_legacy when roster moved");

        // 2. Replay of current head (`first-add`) -> Retry (NEVER RosterChanged!)
        let replay_first = hub.successors[0].clone();
        let mut link = RemovalHub::new(&mut hub, true, plan.intent, vec![]);
        link.roster_moved_raw = Some(array(&[vec![0xf6], array(&[replay_first]), vec![0]]));
        let staged = try_stage_with(&mut reader, &mut link, &plan, false, &mut package, &mut stored);
        assert!(matches!(staged, Stage::Retry), "replayed current head must NOT clear journal");
        assert_eq!(link.merkle_begins, 0);
        assert_eq!(link.legacy_begins, 0);

        // 3. Malformed first suffix item -> Retry (NEVER RosterChanged!)
        let mut link = RemovalHub::new(&mut hub, true, plan.intent, vec![]);
        link.roster_moved_raw = Some(array(&[vec![0xf6], array(&[uint(0)]), vec![0]]));
        let staged = try_stage_with(&mut reader, &mut link, &plan, false, &mut package, &mut stored);
        assert!(matches!(staged, Stage::Retry), "malformed roster suffix must NOT clear journal");
        assert_eq!(link.merkle_begins, 0);
        assert_eq!(link.legacy_begins, 0);

        // 4. Unchanged roster while fenced -> LegacyFenceCheck, 0 begins automatically!
        let mut link = RemovalHub::new(&mut hub, true, plan.intent, vec![]);
        link.legacy_fence = Some(LEGACY_FENCE);
        let staged = try_stage_with(&mut reader, &mut link, &plan, false, &mut package, &mut stored);
        assert!(matches!(staged, Stage::LegacyFenceCheck), "fenced zero-progress journal with unchanged roster must require confirmation via LegacyFenceCheck");
        assert_eq!(link.merkle_begins, 0);
        assert_eq!(link.legacy_begins, 0);

        // 5a. Confirmed `recover_legacy_fence` on an UNFENCED Hub re-probes first and exits
        // with RestartRequired and ZERO legacy begins!
        let mut frame = vec![0; newt_core::frame::FRAME_BYTES];
        let mut unfenced_link = RemovalHub::new(&mut hub, false, plan.intent, vec![]);
        unfenced_link.legacy_fence = Some(LEGACY_FENCE);
        let unfenced_out = {
            let mut card = hub_one_book::Card {
                native: &mut reader.card.fat, facts: &mut reader.card.facts, state: STATE, lost: || false,
                #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
            };
            hub_loan::network_with(&mut frame, |room, scratch| {
                let mut entropy = NetworkEntropy::from_ready_source(Counter(0xd2));
                removal::recover_legacy_fence::<_, _, Issued, _>(
                    &mut unfenced_link, &mut card, &reader.credentials, Suite::V1, &plan, &[0x25; 32],
                    room, scratch, &mut entropy, &mut stored, &mut None,
                )
            }).unwrap()
        };
        assert!(matches!(unfenced_out, Stage::RestartRequired), "confirmed legacy recovery must re-probe unfenced Hub before begin");
        assert_eq!(unfenced_link.legacy_begins, 0, "confirmed legacy recovery on unfenced Hub must send zero legacy begins");

        // 5b. Confirmed `recover_legacy_fence` on a LIVE legacy fence recovers LEGACY_FENCE,
        // persists it into `.nhc`, and aborts the live fence cleanly!
        let mut live_link = RemovalHub::new(&mut hub, true, plan.intent, vec![]);
        live_link.legacy_fence = Some(LEGACY_FENCE);
        let (recovered, aborted) = {
            let mut card = hub_one_book::Card {
                native: &mut reader.card.fat, facts: &mut reader.card.facts, state: STATE, lost: || false,
                #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
            };
            hub_loan::network_with(&mut frame, |room, scratch| {
                let mut entropy = NetworkEntropy::from_ready_source(Counter(0xd3));
                let s = removal::recover_legacy_fence::<_, _, Issued, _>(
                    &mut live_link, &mut card, &reader.credentials, Suite::V1, &plan, &[0x25; 32],
                    room, scratch, &mut entropy, &mut stored, &mut None,
                );
                let a = if let Stage::Abort(fence) = s {
                    removal::abort::<_, Issued, _>(
                        &mut live_link, &reader.credentials, &mut entropy, &plan, &fence, room, scratch, &stored,
                    )
                } else {
                    None
                };
                (s, a)
            }).unwrap()
        };
        assert!(matches!(recovered, Stage::Abort(LEGACY_FENCE)), "confirmed legacy recovery must recover live legacy fence");
        assert!(aborted.is_some());
        assert_eq!(live_link.legacy_begins, 1);
        assert_eq!(live_link.aborts, 1);
        assert!(!live_link.fence);
        assert!(!stored.is_frontier() && stored.progress_len() == 32);

        // 5c. Crash-after-prepare on an UNFENCED Hub whose pairing probe keeps returning 403
        // BOTH before confirmation AND after confirmation:
        // - Before user consent, `stage` MUST return `LegacyFenceCheck` with ZERO begins.
        // - Only AFTER explicit consent (warning that the target may lose Hub access),
        //   `recover_legacy_fence` issues `/v1/cutover/begin`, persists the returned fence,
        //   and returns `Stage::Abort(fence)` (mapping to `ABORTED`, never `REFUSED`/`STOPPED`),
        //   which `removal::abort` then lifts cleanly.
        let (mut reader5c, plan5c) = joined_pair(&hub);
        let (mut fresh_pkg, mut fresh_stored) = prepare_journal(&mut reader5c, &plan5c);
        let mut refused_unfenced = RemovalHub::new(&mut hub, false, plan5c.intent, vec![]);
        refused_unfenced.refuse_pairing_pending = true;
        refused_unfenced.legacy_fence = Some(LEGACY_FENCE);
        let before_consent = try_stage_with(
            &mut reader5c, &mut refused_unfenced, &plan5c, false, &mut fresh_pkg, &mut fresh_stored,
        );
        assert!(matches!(before_consent, Stage::LegacyFenceCheck),
            "repeated 403s on unfenced Hub must require explicit consent before legacy begin");
        assert_eq!(refused_unfenced.legacy_begins, 0, "must not issue legacy begin before consent");
        assert_eq!(refused_unfenced.merkle_begins, 0);
        assert!(!refused_unfenced.fence, "unfenced Hub must stay unfenced before consent");

        let (after_consent, after_abort) = {
            let mut card = hub_one_book::Card {
                native: &mut reader5c.card.fat, facts: &mut reader5c.card.facts, state: STATE, lost: || false,
                #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
            };
            hub_loan::network_with(&mut frame, |room, scratch| {
                let mut entropy = NetworkEntropy::from_ready_source(Counter(0xd4));
                let s = removal::recover_legacy_fence::<_, _, Issued, _>(
                    &mut refused_unfenced, &mut card, &reader5c.credentials, Suite::V1, &plan5c, &[0x25; 32],
                    room, scratch, &mut entropy, &mut fresh_stored, &mut None,
                );
                let a = if let Stage::Abort(fence) = s {
                    removal::abort::<_, Issued, _>(
                        &mut refused_unfenced, &reader5c.credentials, &mut entropy, &plan5c, &fence, room, scratch, &fresh_stored,
                    )
                } else {
                    None
                };
                (s, a)
            }).unwrap()
        };
        assert!(matches!(after_consent, Stage::Abort(LEGACY_FENCE)),
            "persistent 403 through confirmation must persist fence and return Abort (never Refused/RestartRequired)");
        assert!(after_abort.is_some());
        assert_eq!(refused_unfenced.legacy_begins, 1);
        assert_eq!(refused_unfenced.aborts, 1);
        assert!(!refused_unfenced.fence, "newly created fence must be lifted cleanly by abort");
        assert!(!fresh_stored.is_frontier() && fresh_stored.progress_len() == 32);
    }

    // Case E: fresh Merkle refusal MUST NEVER call legacy begin (0 legacy begins)!
    {
        let mut hub = Hub::new(&["first-add"]);
        let (mut reader, plan) = joined_pair(&hub);
        let (mut package, mut stored) = prepare_journal(&mut reader, &plan);
        let mut link = RemovalHub::new(&mut hub, false, plan.intent, vec![]);
        link.refuse_begin_merkle = true;
        link.legacy_begin_committed = true;
        link.legacy_fence = Some(LEGACY_FENCE);
        let staged = try_stage_with(&mut reader, &mut link, &plan, true, &mut package, &mut stored);
        assert!(matches!(staged, Stage::BeginRefused), "fresh Merkle refusal must return BeginRefused directly");
        assert_eq!(link.legacy_begins, 0, "fresh Merkle refusal must send zero legacy begin requests");
        assert_eq!(link.aborts, 0);
    }
}

#[test]
fn draft_matches_root_rejects_wrong_merkle_root_or_count() {
    let hub = Hub::new(&["first-add"]);
    let (_reader, plan) = joined_pair(&hub);
    let p256 = P256::of::<Issued>();
    let mut roster = VerifiedRoster::genesis(p256, &hub.collection(), &hub.genesis).unwrap();
    roster.advance_in_place(&hub.successors[0]).unwrap();
    let expected_root = ProtoRoot { count: 2, hash: [0x5a; 32] };
    let mut manifest = [0; 48];
    let mut out = Encoder::new(&mut manifest);
    expected_root.encode(&mut out).unwrap();
    let mut wraps = [[0; newt_hub_protocol::roster::MAX_ROTATION_WRAP]; 1];
    let mut body_buf = [0; 2560];
    let mut entropy = NetworkEntropy::from_ready_source(Counter(0x88));
    let rotated = roster.remove_device(
        &plan.target, out.finish(), &mut entropy, &ID_KEY, &[0x25; 32], &mut body_buf, &mut wraps,
    ).unwrap();
    let mut unsigned = [0; 64];
    unsigned[31] = 1;
    unsigned[63] = 1;
    let mut succ_buf = [0; 2490];
    let successor = newt_hub_protocol::roster::signed_successor(rotated.body, &unsigned, &mut succ_buf).unwrap();
    let mut req_buf = [0; 4096];
    let issued: Vec<&[u8]> = rotated.issued().collect();
    let commit = cutover::commit(p256, &plan.intent, successor, issued.iter().copied(), &mut req_buf).unwrap();
    let draft = commit.request();

    assert!(removal::draft_matches_root(p256, draft, &plan, 2, &[0x5a; 32]));
    assert!(!removal::draft_matches_root(p256, draft, &plan, 2, &[0x5b; 32]), "wrong merkle root must fail");
    assert!(!removal::draft_matches_root(p256, draft, &plan, 3, &[0x5a; 32]), "wrong row count must fail");
}

#[test]
fn lost_begin_merkle_reply_persists_challenge_and_aborts_without_rebegins() {
    let mut hub = Hub::new(&["first-add"]);
    let (mut reader, plan) = joined_pair(&hub);
    let (mut package, mut stored) = prepare_journal(&mut reader, &plan);
    let mut link = RemovalHub::new(&mut hub, false, plan.intent, vec![]);
    link.drop_begin_merkle_reply = true;

    let staged = try_stage_with(&mut reader, &mut link, &plan, true, &mut package, &mut stored);
    assert!(matches!(staged, Stage::Retry), "dropped begin_merkle reply must return Retry");
    assert!(link.fence, "Hub committed the fence before the reply was lost");
    let committed_fence = link.active_fence.expect("Hub must have captured the begin challenge as fence");
    assert_eq!(committed_fence, [0xc4; 32]);
    assert_eq!(link.merkle_begins, 1);

    // Cold boot: `.nhc` must already hold the authenticated 32-byte pre-begin challenge fence!
    let mut restored_pkg = [0; MAX_PACKAGE];
    let mut restored = {
        let mut file = hub_records::RecordFile::cutover(&mut reader.card.fat, &mut reader.card.facts, STATE).unwrap();
        let mut work = journal::Work {
            sector: &mut [0; SECTOR],
            key: &mut [0; SEALED_KEY_BYTES],
            package: &mut restored_pkg,
        };
        journal::read::<_, Sha256>(&mut file, &mut work).unwrap()
    };
    assert!(
        !restored.is_frontier() && restored.progress_len() == 32,
        "pre-begin challenge nonce must be persisted before posting begin_merkle"
    );
    assert_eq!(&restored_pkg[..32], &committed_fence);

    // Reboot against the live fenced Hub: Branch A authenticates the persisted challenge fence
    // and aborts that exact fence with ZERO begin_merkle calls!
    let mut link2 = RemovalHub::new(link.hub, true, plan.intent, vec![]);
    link2.active_fence = Some(committed_fence);
    let recovered = try_stage_with(&mut reader, &mut link2, &plan, false, &mut restored_pkg, &mut restored);
    assert!(matches!(recovered, Stage::Abort(fence) if fence == committed_fence),
        "cold boot after lost begin_merkle reply must abort the exact committed fence");
    assert_eq!(link2.merkle_begins, 0, "recovery after lost begin_merkle reply must never re-issue begin_merkle");
    assert_eq!(link2.aborts, 1);
    assert!(!link2.fence, "live fence must be lifted by fence-bound abort");

    // Branch A on an UNFENCED Hub with expired receipts (32-byte persisted pre-begin fence)
    // must return RestartRequired (never BeginRefused) so firmware never falsely claims access
    // did not change.
    let mut link3 = RemovalHub::new(link2.hub, false, plan.intent, vec![]);
    let unfenced = try_stage_with(&mut reader, &mut link3, &plan, false, &mut restored_pkg, &mut restored);
    assert!(matches!(unfenced, Stage::RestartRequired),
        "expired 32-byte persisted fence on unfenced Hub must return RestartRequired");
    assert_eq!(link3.merkle_begins, 0);
}

#[test]
fn closing_403_transport_recovers_nonempty_frontier_and_legacy_fence() {
    // Every HTTP 403 closes the current TLS pass (`pass_closed = true`), rejecting
    // every subsequent POST on that pass (exact `hub_http.rs` semantics).

    // 1. Live nonempty v3 frontier (`count == 2`, `staged_count == 1`) on a closing-403
    // transport: skips `/v1/pairing/pending` and advances straight through `read_batch` /
    // `stage_batch` to `Stage::Draft` without ever closing the connection!
    {
        let mut hub = Hub::new(&["first-add"]);
        let (mut reader, plan) = joined_pair(&hub);
        let book_a = hub.book();
        let mut book_b = book_a;
        book_b[0] = book_b[0].wrapping_add(1);
        let seal_rev = |book: [u8; 16], seed: u8| {
            client::seal_position(
                &mut NetworkEntropy::from_ready_source(Counter(seed)),
                &CONTENT_KEY,
                &Position {
                    book,
                    revision: 1,
                    predecessor: None,
                    locator: &support::locator(10, 1, 1),
                    binding: Binding::Writer(plan.parent),
                },
                &mut [0; 1024],
            ).unwrap().to_vec()
        };
        let env_a = seal_rev(book_a, 0xe1);
        let env_b = seal_rev(book_b, 0xe2);
        let sources = vec![
            Source { book: book_a, revision: 1, digest: sha256(&env_a) },
            Source { book: book_b, revision: 1, digest: sha256(&env_b) },
        ];
        let inv_root = inventory_root(&sources);
        let (mut package, mut stored) = prepare_journal(&mut reader, &plan);
        let key = [0x25; 32];
        let mac = FrontierMac(&key);
        let expected = Inventory { fence: FENCE, root: inv_root.hash, count: inv_root.count };
        {
            let mut file = hub_records::RecordFile::cutover(&mut reader.card.fat, &mut reader.card.facts, STATE).unwrap();
            let mut frontier = Frontier::start(&mut stored, package.first_chunk_mut::<STATE_BYTES>().unwrap(), &expected, &mac).unwrap();
            frontier.push::<Sha256>(&book_a, [0xbb; 32]).unwrap();
            frontier.save::<_, Sha256>(&mut file, &mut [0; SECTOR]).held().unwrap();
        }
        let mut link = RemovalHub::new(&mut hub, true, plan.intent, sources);
        link.envelopes = vec![env_a, env_b];
        link.close_on_403 = true;
        let staged = try_stage_with(&mut reader, &mut link, &plan, false, &mut package, &mut stored);
        assert!(matches!(staged, Stage::Draft { .. }), "live nonempty v3 frontier must advance to Draft on closing-403 transport");
        assert!(!link.pass_closed, "live nonempty v3 frontier must not trigger a closing 403");
        assert_eq!(link.pairing_pending_calls, 0);
        assert_eq!(link.stage_batches, 1);
    }

    // 2. Expired-abort UNFENCED nonempty v3 frontier on a closing-403 transport:
    // Pass 1: `read_batch` gets closing 403 (closes pass) -> returns `Stage::ProbeFence`.
    // Pass 2 (fresh pass): `removal::probe_unfenced` gets 200 OK -> `Stage::AlreadyAborted`!
    {
        let mut hub = Hub::new(&["first-add"]);
        let (mut reader, plan) = joined_pair(&hub);
        let (mut package, mut stored) = prepare_journal(&mut reader, &plan);
        let key = [0x25; 32];
        let mac = FrontierMac(&key);
        let expected = Inventory { fence: FENCE, root: [0x44; 32], count: 2 };
        {
            let mut file = hub_records::RecordFile::cutover(&mut reader.card.fat, &mut reader.card.facts, STATE).unwrap();
            let mut frontier = Frontier::start(&mut stored, package.first_chunk_mut::<STATE_BYTES>().unwrap(), &expected, &mac).unwrap();
            frontier.push::<Sha256>(&[0x01; 16], [0xaa; 32]).unwrap();
            frontier.save::<_, Sha256>(&mut file, &mut [0; SECTOR]).held().unwrap();
        }
        let mut link = RemovalHub::new(&mut hub, false, plan.intent, vec![]);
        link.close_on_403 = true;
        let staged = try_stage_with(&mut reader, &mut link, &plan, false, &mut package, &mut stored);
        assert!(matches!(staged, Stage::ProbeFence), "closing 403 on read_batch must request a fresh-pass fence probe");
        assert!(link.pass_closed);
        assert_eq!(link.merkle_begins, 0);

        link.fresh_pass();
        let mut frame = vec![0; newt_core::frame::FRAME_BYTES];
        let mut card = hub_one_book::Card {
            native: &mut reader.card.fat, facts: &mut reader.card.facts, state: STATE, lost: || false,
            #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
        };
        let probed = hub_loan::network_with(&mut frame, |room, scratch| {
            let mut entropy = NetworkEntropy::from_ready_source(Counter(0xe3));
            removal::probe_unfenced::<_, _, Issued, _>(
                &mut link, &mut card, &reader.credentials, Suite::V1, &plan, room, scratch, &mut entropy,
            )
        }).unwrap();
        assert!(matches!(probed, Stage::AlreadyAborted), "fresh-pass probe on unfenced Hub must reconcile to AlreadyAborted");
        assert_eq!(link.merkle_begins, 0);
    }

    // 3. Live zero-progress legacy fence on a closing-403 transport:
    // Pass 1 & 2 (`stage`): `roster_moved` (200 OK) then closing 403 -> `Stage::ProbeFence` (0 begins).
    // Pass 3 (confirmed `recover_legacy_fence`): `roster_moved` (200 OK) then closing 403 -> `Stage::LegacyBeginReady` (0 begins).
    // Pass 4 (fresh `begin_legacy_recovery`): `/v1/cutover/begin` (200 OK) -> persists fence -> `Stage::Abort(LEGACY_FENCE)`.
    // Pass 5 (fresh `removal::abort`): lifts the live legacy fence (`!link.fence`)!
    {
        let mut hub = Hub::new(&["first-add"]);
        let (mut reader, plan) = joined_pair(&hub);
        let (mut package, mut stored) = prepare_journal(&mut reader, &plan);
        let mut link = RemovalHub::new(&mut hub, true, plan.intent, vec![]);
        link.legacy_fence = Some(LEGACY_FENCE);
        link.close_on_403 = true;

        for attempt in 1..=2 {
            link.fresh_pass();
            let s = try_stage_with(&mut reader, &mut link, &plan, false, &mut package, &mut stored);
            assert!(matches!(s, Stage::ProbeFence), "Branch C closing 403 pass {attempt} must yield ProbeFence");
            assert!(link.pass_closed);
            assert_eq!(link.merkle_begins, 0);
            assert_eq!(link.legacy_begins, 0);
        }

        let mut frame = vec![0; newt_core::frame::FRAME_BYTES];
        link.fresh_pass();
        let recovered = {
            let mut card = hub_one_book::Card {
                native: &mut reader.card.fat, facts: &mut reader.card.facts, state: STATE, lost: || false,
                #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
            };
            hub_loan::network_with(&mut frame, |room, scratch| {
                let mut entropy = NetworkEntropy::from_ready_source(Counter(0xe4));
                removal::recover_legacy_fence::<_, _, Issued, _>(
                    &mut link, &mut card, &reader.credentials, Suite::V1, &plan, &[0x25; 32],
                    room, scratch, &mut entropy, &mut stored, &mut None,
                )
            }).unwrap()
        };
        assert!(matches!(recovered, Stage::LegacyBeginReady), "closing 403 in recover_legacy_fence must yield LegacyBeginReady");
        assert!(link.pass_closed);
        assert_eq!(link.legacy_begins, 0);

        link.fresh_pass();
        let began = {
            let mut card = hub_one_book::Card {
                native: &mut reader.card.fat, facts: &mut reader.card.facts, state: STATE, lost: || false,
                #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
            };
            hub_loan::network_with(&mut frame, |room, scratch| {
                let mut entropy = NetworkEntropy::from_ready_source(Counter(0xe5));
                removal::begin_legacy_recovery::<_, _, Issued, _>(
                    &mut link, &mut card, &reader.credentials, Suite::V1, &plan, &[0x25; 32],
                    room, scratch, &mut entropy, &mut stored,
                )
            }).unwrap()
        };
        assert!(matches!(began, Stage::Abort(LEGACY_FENCE)), "fresh-pass begin_legacy_recovery must recover LEGACY_FENCE");
        assert_eq!(link.legacy_begins, 1);
        assert!(!stored.is_frontier() && stored.progress_len() == 32);

        link.fresh_pass();
        let aborted = hub_loan::network_with(&mut frame, |room, scratch| {
            let mut entropy = NetworkEntropy::from_ready_source(Counter(0xe6));
            removal::abort::<_, Issued, _>(
                &mut link, &reader.credentials, &mut entropy, &plan, &LEGACY_FENCE, room, scratch, &stored,
            )
        }).unwrap();
        assert!(aborted.is_some());
        assert_eq!(link.aborts, 1);
        assert!(!link.fence, "live legacy fence must be lifted across closing-403 transport");
    }
}

#[test]
fn slow_link_deadline_preserves_verified_prefix_cursor_and_reaches_draft() {
    // Reproduce slow-link timing: 1 book already staged, 60 s per pass, 8 s per POST.
    // Pass 1 verifies prefix batch 0 (16 s) and reads batch 1 (16 s), then times out
    // submitting batch 1 (needs 16 s > 12 s left). Preserving the verified boundary
    // cursor lets Pass 2 skip batch 0 replay and commit batch 1 to reach `Stage::Draft`!
    let mut hub = Hub::new(&["first-add"]);
    let (mut reader, plan) = joined_pair(&hub);
    let book_a = hub.book();
    let mut book_b = book_a;
    book_b[0] = book_b[0].wrapping_add(1);
    assert!(book_a < book_b);
    let seal_rev = |book: [u8; 16], seed: u8| {
        client::seal_position(
            &mut NetworkEntropy::from_ready_source(Counter(seed)),
            &CONTENT_KEY,
            &Position {
                book,
                revision: 1,
                predecessor: None,
                locator: &support::locator(10, 1, 1),
                binding: Binding::Writer(plan.parent),
            },
            &mut [0; 1024],
        ).unwrap().to_vec()
    };
    let env_a = seal_rev(book_a, 0xf1);
    let env_b = seal_rev(book_b, 0xf2);
    let sources = vec![
        Source { book: book_a, revision: 1, digest: sha256(&env_a) },
        Source { book: book_b, revision: 1, digest: sha256(&env_b) },
    ];
    let inv_root = inventory_root(&sources);
    let (mut package, mut stored) = prepare_journal(&mut reader, &plan);
    let key = [0x25; 32];
    let mac = FrontierMac(&key);
    let expected = Inventory { fence: FENCE, root: inv_root.hash, count: inv_root.count };
    {
        let mut file = hub_records::RecordFile::cutover(&mut reader.card.fat, &mut reader.card.facts, STATE).unwrap();
        let mut frontier = Frontier::start(&mut stored, package.first_chunk_mut::<STATE_BYTES>().unwrap(), &expected, &mac).unwrap();
        frontier.push::<Sha256>(&book_a, [0xbb; 32]).unwrap();
        frontier.save::<_, Sha256>(&mut file, &mut [0; SECTOR]).held().unwrap();
    }

    let id_key = *reader.credentials.keys.as_ref().unwrap().id;
    let mut frame = vec![0; newt_core::frame::FRAME_BYTES];
    let local = {
        let mut card = hub_one_book::Card {
            native: &mut reader.card.fat, facts: &mut reader.card.facts, state: STATE, lost: || false,
            #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
        };
        removal::scan_local(&mut card, &plan.parent.collection, &id_key, &mut frame, false, &stored).unwrap()
    };

    let mut link = RemovalHub::new(&mut hub, true, plan.intent, sources);
    link.envelopes = vec![env_a, env_b];
    link.post_cost_ms = 8_000;
    let mut cursor: Option<PassCursor> = None;
    // Firmware keeps only the journal's progress prefix across staging passes.
    let mut draft = None;

    // Pass 1 (60 s): verifies batch 0, reads batch 1, times out submitting batch 1.
    // Must preserve the clean verified boundary cursor (1, 1) and return Continue!
    let pass1 = {
        let mut card = hub_one_book::Card {
            native: &mut reader.card.fat, facts: &mut reader.card.facts, state: STATE, lost: || false,
            #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
        };
        hub_loan::network_with(&mut frame, |room, scratch| {
            let mut entropy = NetworkEntropy::from_ready_source(Counter(0xf3));
            removal::stage::<_, _, Issued, _>(
                &mut link, &mut card, &reader.credentials, &plan, &key,
                room, scratch, &mut package[..STATE_BYTES], &mut draft, &mut entropy, &mut stored, false, &local, &mut cursor,
            )
        }).unwrap()
    };
    assert!(matches!(pass1, Stage::Continue { staged: 1, total: 2 }),
        "slow-link timeout after verifying prefix must preserve verified boundary cursor");
    assert_eq!(cursor.as_ref().map(PassCursor::progress), Some((1, 1, 0)),
        "verified prefix cursor must advance to (1, 1, 0)");
    assert_eq!(link.read_batches, 2);
    assert_eq!(link.stage_batches, 0);
    assert!(draft.is_none(), "a continuing pass must not allocate the draft");

    // Pass 2 (fresh 60 s pass with preserved cursor): skips batch 0 replay, commits batch 1 -> Draft!
    link.fresh_pass();
    let pass2 = {
        let mut card = hub_one_book::Card {
            native: &mut reader.card.fat, facts: &mut reader.card.facts, state: STATE, lost: || false,
            #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
        };
        hub_loan::network_with(&mut frame, |room, scratch| {
            let mut entropy = NetworkEntropy::from_ready_source(Counter(0xf4));
            removal::stage::<_, _, Issued, _>(
                &mut link, &mut card, &reader.credentials, &plan, &key,
                room, scratch, &mut package[..STATE_BYTES], &mut draft, &mut entropy, &mut stored, false, &local, &mut cursor,
            )
        }).unwrap()
    };
    assert!(matches!(pass2, Stage::Draft { .. }), "Pass 2 with preserved verified cursor must reach Draft");
    assert_eq!(link.read_batches, 3, "Pass 2 must not replay already-verified batch 0");
    assert_eq!(link.stage_batches, 1);
    let draft = draft.expect("Draft fills the draft buffer");
    assert!(draft.as_ref().len() > STATE_BYTES, "the draft must not need the staging buffer to hold it");
}

#[test]
fn slow_link_zero_staged_reconciles_and_reaches_draft() {
    // Valid 2-book v3 frontier with 0 staged books, firmware's 90 s deadline, and 16 s per POST.
    // Pass 1: `abort_committed` (32 s) + `read_batch` (32 s) + `stage_batch` (needs 32 s > 26 s left)
    // times out before batch 0 commits. Carrying the successful reconciliation into Pass 2 skips
    // `abort_committed`, so Pass 2 fits `read_batch` (32 s) + `stage_batch` (32 s) = 64 s <= 90 s
    // and reaches `Stage::Draft`!
    let mut hub = Hub::new(&["first-add"]);
    let (mut reader, plan) = joined_pair(&hub);
    let book_a = hub.book();
    let mut book_b = book_a;
    book_b[0] = book_b[0].wrapping_add(1);
    assert!(book_a < book_b);
    let seal_rev = |book: [u8; 16], seed: u8| {
        client::seal_position(
            &mut NetworkEntropy::from_ready_source(Counter(seed)),
            &CONTENT_KEY,
            &Position {
                book,
                revision: 1,
                predecessor: None,
                locator: &support::locator(10, 1, 1),
                binding: Binding::Writer(plan.parent),
            },
            &mut [0; 1024],
        ).unwrap().to_vec()
    };
    let env_a = seal_rev(book_a, 0xf5);
    let env_b = seal_rev(book_b, 0xf6);
    let sources = vec![
        Source { book: book_a, revision: 1, digest: sha256(&env_a) },
        Source { book: book_b, revision: 1, digest: sha256(&env_b) },
    ];
    let inv_root = inventory_root(&sources);
    let (mut package, mut stored) = prepare_journal(&mut reader, &plan);
    let key = [0x25; 32];
    let mac = FrontierMac(&key);
    let expected = Inventory { fence: FENCE, root: inv_root.hash, count: inv_root.count };
    {
        let mut file = hub_records::RecordFile::cutover(&mut reader.card.fat, &mut reader.card.facts, STATE).unwrap();
        let mut frontier = Frontier::start(&mut stored, package.first_chunk_mut::<STATE_BYTES>().unwrap(), &expected, &mac).unwrap();
        frontier.save::<_, Sha256>(&mut file, &mut [0; SECTOR]).held().unwrap();
    }

    let id_key = *reader.credentials.keys.as_ref().unwrap().id;
    let mut frame = vec![0; newt_core::frame::FRAME_BYTES];
    let local = {
        let mut card = hub_one_book::Card {
            native: &mut reader.card.fat, facts: &mut reader.card.facts, state: STATE, lost: || false,
            #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
        };
        removal::scan_local(&mut card, &plan.parent.collection, &id_key, &mut frame, false, &stored).unwrap()
    };

    // Part 1: 90 s pass, 16 s/POST -> Pass 1 reconciles and yields Continue(0, 2); Pass 2 reaches Draft.
    {
        let mut link = RemovalHub::new(&mut hub, true, plan.intent, sources.clone());
        link.envelopes = vec![env_a.clone(), env_b.clone()];
        link.remaining_ms = 90_000;
        link.post_cost_ms = 16_000;
        let mut cursor: Option<PassCursor> = None;

        let pass1 = {
            let mut card = hub_one_book::Card {
                native: &mut reader.card.fat, facts: &mut reader.card.facts, state: STATE, lost: || false,
                #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
            };
            hub_loan::network_with(&mut frame, |room, scratch| {
                let mut entropy = NetworkEntropy::from_ready_source(Counter(0xf7));
                removal::stage::<_, _, Issued, _>(
                    &mut link, &mut card, &reader.credentials, &plan, &key,
                    room, scratch, &mut package, &mut None, &mut entropy, &mut stored, false, &local, &mut cursor,
                )
            }).unwrap()
        };
        assert!(matches!(pass1, Stage::Continue { staged: 0, total: 2 }),
            "zero-staged slow-link timeout after abort_committed must carry reconciled cursor into Pass 2");
        assert_eq!(cursor.as_ref().map(PassCursor::progress), Some((0, 0, 0)));
        assert_eq!(link.read_batches, 1);
        assert_eq!(link.stage_batches, 0);

        link.fresh_pass();
        link.remaining_ms = 90_000;
        let pass2 = {
            let mut card = hub_one_book::Card {
                native: &mut reader.card.fat, facts: &mut reader.card.facts, state: STATE, lost: || false,
                #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
            };
            hub_loan::network_with(&mut frame, |room, scratch| {
                let mut entropy = NetworkEntropy::from_ready_source(Counter(0xf8));
                removal::stage::<_, _, Issued, _>(
                    &mut link, &mut card, &reader.credentials, &plan, &key,
                    room, scratch, &mut package, &mut None, &mut entropy, &mut stored, false, &local, &mut cursor,
                )
            }).unwrap()
        };
        assert!(matches!(pass2, Stage::Draft { .. }),
            "Pass 2 skipping abort_committed must complete batch 0 and reach Draft");
        assert_eq!(link.read_batches, 2);
        assert_eq!(link.stage_batches, 1);
    }

    // Part 2: Termination guard — if Pass 2 ALSO times out with zero batch progress (30 s/POST,
    // so 4 POSTs = 120 s > 90 s), Pass 2 must clear `cursor` and return `Stage::Retry` (no loop!).
    {
        let (mut reader2, plan2) = joined_pair(&hub);
        let (mut pkg2, mut stored2) = prepare_journal(&mut reader2, &plan2);
        {
            let mut file = hub_records::RecordFile::cutover(&mut reader2.card.fat, &mut reader2.card.facts, STATE).unwrap();
            let mut frontier = Frontier::start(&mut stored2, pkg2.first_chunk_mut::<STATE_BYTES>().unwrap(), &expected, &mac).unwrap();
            frontier.save::<_, Sha256>(&mut file, &mut [0; SECTOR]).held().unwrap();
        }
        let id_key2 = *reader2.credentials.keys.as_ref().unwrap().id;
        let local2 = {
            let mut card = hub_one_book::Card {
                native: &mut reader2.card.fat, facts: &mut reader2.card.facts, state: STATE, lost: || false,
                #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
            };
            removal::scan_local(&mut card, &plan2.parent.collection, &id_key2, &mut frame, false, &stored2).unwrap()
        };
        let mut link = RemovalHub::new(&mut hub, true, plan2.intent, sources);
        link.envelopes = vec![env_a, env_b];
        link.remaining_ms = 90_000;
        link.post_cost_ms = 30_000;
        let mut cursor: Option<PassCursor> = None;

        let pass1 = {
            let mut card = hub_one_book::Card {
                native: &mut reader2.card.fat, facts: &mut reader2.card.facts, state: STATE, lost: || false,
                #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
            };
            hub_loan::network_with(&mut frame, |room, scratch| {
                let mut entropy = NetworkEntropy::from_ready_source(Counter(0xf9));
                removal::stage::<_, _, Issued, _>(
                    &mut link, &mut card, &reader2.credentials, &plan2, &key,
                    room, scratch, &mut pkg2, &mut None, &mut entropy, &mut stored2, false, &local2, &mut cursor,
                )
            }).unwrap()
        };
        assert!(matches!(pass1, Stage::Continue { staged: 0, total: 2 }));
        assert!(cursor.is_some());

        link.fresh_pass();
        link.remaining_ms = 90_000;
        let pass2 = {
            let mut card = hub_one_book::Card {
                native: &mut reader2.card.fat, facts: &mut reader2.card.facts, state: STATE, lost: || false,
                #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
            };
            hub_loan::network_with(&mut frame, |room, scratch| {
                let mut entropy = NetworkEntropy::from_ready_source(Counter(0xfa));
                removal::stage::<_, _, Issued, _>(
                    &mut link, &mut card, &reader2.credentials, &plan2, &key,
                    room, scratch, &mut pkg2, &mut None, &mut entropy, &mut stored2, false, &local2, &mut cursor,
                )
            }).unwrap()
        };
        assert!(matches!(pass2, Stage::Retry), "second pass with zero batch progress must terminate with Retry");
        assert!(cursor.is_none(), "terminated retry must clear PassCursor");
    }
}

#[test]
fn slow_link_second_removal_caches_prior_and_reaches_draft() {
    // Round 15 + 16 repro: 1-book inventory after a prior rotation with a NONEMPTY
    // Merkle manifest (1 carried row), 90 s pass deadline, 16 s per POST.
    // Pass 1: `abort_committed` (32 s) + `load_prior` (`/v1/roster/read`, 32 s, caches
    // verified `newt-hub.nhp`) + `refill_carried` times out -> Continue(0, 1).
    // Pass 2: skips `abort_committed`, reuses `newt-hub.nhp` (0 roster reads),
    // fetches & caches `/v1/manifest/page` into `newt-hub.nhm` (32 s), `read_batch` (32 s),
    // `stage_batch` times out -> Continue(0, 1) with `probe_step == 1`.
    // Pass 3: skips `abort_committed`, reuses `newt-hub.nhp` AND `newt-hub.nhm` (0 roster/page
    // reads), completes `read_batch` (32 s) + `stage_batch` (32 s) = 64 s <= 90 s -> Draft!
    // Part 2: corrupt BOTH `newt-hub.nhp` and `newt-hub.nhm` BEFORE a resumed staging call and
    // assert both fall back over the network (`roster_reads == 1`, `manifest_pages == 1`) -> Draft,
    // then `cleanup_observations` removes both files.
    use newt_hub_protocol::wire::{Codec, Form, V1Bounds};
    struct VerifyFixture<'a>(&'a [u8]);
    impl roster::VerifyRemoval for VerifyFixture<'_> {
        fn verify(&mut self, _: &Chain, signed: &[u8]) -> bool { signed == self.0 }
    }
    let mut hub = Hub::new(&["first-add"]);
    let collection = hub.collection();
    let book = hub.book();
    let parent = verified::Checkpoint { collection, version: 1, head: hub.heads()[1], epoch: 0 };

    // Build a 1-row Merkle manifest for the prior rotation: `[book, rev 1, [0x11; 32]] -> rep_digest`.
    let prior_src = Source { book, revision: 1, digest: [0x11; 32] };
    let rep_digest = [0x22; 32];
    let mut row_buf = [0u8; 128];
    let manifest_row = {
        let mut out = Encoder::new(&mut row_buf);
        cutover::replacement(&mut out, &prior_src, &rep_digest).unwrap();
        out.finish().to_vec()
    };
    let prior_root = ProtoRoot { count: 1, hash: ProtoRow::manifest(&manifest_row).unwrap().hash() };
    let mut root_buf = [0u8; 48];
    let prior_manifest_cbor = {
        let mut out = Encoder::new(&mut root_buf);
        prior_root.encode(&mut out).unwrap();
        out.finish().to_vec()
    };
    let manifest_page_reply = array(&[array(&[manifest_row]), array(&[])]);

    let mut core = Core::next(collection, parent.head, 2, 2);
    core.epoch = 1;
    core.manifest = true;
    core.commitments = vec![(1, 2, [0x41; 32]), (2, 2, [0x42; 32])];
    let constructed = core.body();
    let codec = Codec::new(&V1Bounds, |_| Ok(true));
    let fields = codec.decode(Form::SignedBody, &constructed).unwrap();
    let body = &array(&[uint(Form::SignedBody as u64), fields.field(0).unwrap().encoded().to_vec(),
        fields.field(1).unwrap().encoded().to_vec(), prior_manifest_cbor]);
    let at = verified::Checkpoint { version: 2, head: sha256(body), epoch: 1, ..parent };
    let rotation = signed(body);
    hub.successors.push(rotation.clone());

    // Book advanced to rev 3 on epoch 1 over the carried rev-2 replacement `rep_digest`.
    let live = client::seal_position(
        &mut NetworkEntropy::from_ready_source(Counter(0xd9)), &CONTENT_KEY,
        &Position {
            book, revision: 3, predecessor: Some(rep_digest),
            locator: &support::locator(12, 4, 2),
            binding: Binding::Writer(at),
        },
        &mut [0; 1024],
    ).unwrap().to_vec();
    let sources = vec![Source { book, revision: 3, digest: sha256(&live) }];
    let inv_root = inventory_root(&sources);

    let mut current = None;
    VerifiedRoster::from_body_into(&mut current, P256::of::<Issued>(), &at, body).unwrap();
    let plan = (1..=8).find_map(|id| Removal::new(current.as_ref().unwrap(), [id; 16], &mut [0; 4096])).unwrap();

    let make_epoch1_reader = |hub: &Hub| {
        let mut reader = Newt::new(hub, 1);
        reader.credentials.device = WIRE.authority(body).unwrap();
        reader.credentials.checkpoint = at;
        {
            let mut file = hub_records::RecordFile::roster(&mut reader.card.fat, &mut reader.card.facts, STATE).unwrap();
            let mut work = Work { part: &mut [0; PART], sector: &mut [0; SECTOR] };
            apply_roster(&mut file, &collection, &mut work, |from| roster::Change::begin(&WIRE, from, &hub.genesis));
            let newest = WIRE.successor(&hub.successors[0]).unwrap();
            apply_roster(&mut file, &collection, &mut work, |from| roster::Change::adopt(&WIRE, from, core::slice::from_ref(&parent.head), newest));
            apply_roster(&mut file, &collection, &mut work, |from| roster::Change::rotate(&WIRE, from, &rotation, &at.head, &mut VerifyFixture(&rotation)));
        }
        let (mut package, mut stored) = prepare_journal(&mut reader, &plan);
        let key = [0x25; 32];
        let mac = FrontierMac(&key);
        let expected = Inventory { fence: FENCE, root: inv_root.hash, count: inv_root.count };
        {
            let mut file = hub_records::RecordFile::cutover(&mut reader.card.fat, &mut reader.card.facts, STATE).unwrap();
            let mut frontier = Frontier::start(&mut stored, package.first_chunk_mut::<STATE_BYTES>().unwrap(), &expected, &mac).unwrap();
            frontier.save::<_, Sha256>(&mut file, &mut [0; SECTOR]).held().unwrap();
        }
        (reader, package, stored)
    };

    let key = [0x25; 32];
    let mut frame = vec![0; newt_core::frame::FRAME_BYTES];

    // Part 1: 90 s pass deadline, 16 s/POST with nonempty Merkle prior manifest (1 carried row).
    let (mut reader, mut package, mut stored) = make_epoch1_reader(&hub);
    let id_key = *reader.credentials.keys.as_ref().unwrap().id;
    let local = {
        let mut card = hub_one_book::Card {
            native: &mut reader.card.fat, facts: &mut reader.card.facts, state: STATE, lost: || false,
            #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
        };
        removal::scan_local(&mut card, &plan.parent.collection, &id_key, &mut frame, false, &stored).unwrap()
    };

    let mut link = RemovalHub::new(&mut hub, true, plan.intent, sources.clone());
    link.envelopes = vec![live.clone()];
    link.manifest_page_reply = Some(manifest_page_reply.clone());
    link.remaining_ms = 90_000;
    link.post_cost_ms = 16_000;
    let mut cursor: Option<PassCursor> = None;

    let pass1 = {
        let mut card = hub_one_book::Card {
            native: &mut reader.card.fat, facts: &mut reader.card.facts, state: STATE, lost: || false,
            #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
        };
        hub_loan::network_with(&mut frame, |room, scratch| {
            let mut entropy = NetworkEntropy::from_ready_source(Counter(0xdb));
            removal::stage::<_, _, Issued, _>(
                &mut link, &mut card, &reader.credentials, &plan, &key,
                room, scratch, &mut package, &mut None, &mut entropy, &mut stored, false, &local, &mut cursor,
            )
        }).unwrap()
    };
    assert!(matches!(pass1, Stage::Continue { staged: 0, total: 1 }));
    assert_eq!(cursor.as_ref().map(PassCursor::progress), Some((0, 0, 0)));
    assert_eq!(link.roster_reads, 1, "Pass 1 must fetch and cache the prior rotation once");
    assert_eq!(link.manifest_pages, 0);
    assert_eq!(link.stage_batches, 0);

    // Pass 2 (fresh 90 s pass): reuses `newt-hub.nhp`, fetches & caches `newt-hub.nhm`,
    // times out on `stage_batch`, carries `(0, 0, 1)` into Pass 3.
    link.fresh_pass();
    link.remaining_ms = 90_000;
    let pass2 = {
        let mut card = hub_one_book::Card {
            native: &mut reader.card.fat, facts: &mut reader.card.facts, state: STATE, lost: || false,
            #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
        };
        hub_loan::network_with(&mut frame, |room, scratch| {
            let mut entropy = NetworkEntropy::from_ready_source(Counter(0xdc));
            removal::stage::<_, _, Issued, _>(
                &mut link, &mut card, &reader.credentials, &plan, &key,
                room, scratch, &mut package, &mut None, &mut entropy, &mut stored, false, &local, &mut cursor,
            )
        }).unwrap()
    };
    assert!(matches!(pass2, Stage::Continue { staged: 0, total: 1 }),
        "Pass 2 after caching carried manifest page must carry progress (0, 0, 1) into Pass 3");
    assert_eq!(cursor.as_ref().map(PassCursor::progress), Some((0, 0, 1)));
    assert_eq!(link.roster_reads, 1, "Pass 2 must not re-fetch cached prior rotation over network");
    assert_eq!(link.manifest_pages, 1, "Pass 2 must fetch and cache the carried manifest page once");
    assert_eq!(link.stage_batches, 0);

    // Pass 3 (fresh 90 s pass): reuses BOTH `newt-hub.nhp` and `newt-hub.nhm` (0 roster/page reads)
    // and completes `read_batch` (32 s) + `stage_batch` (32 s) = 64 s <= 90 s -> Draft!
    link.fresh_pass();
    link.remaining_ms = 90_000;
    let pass3 = {
        let mut card = hub_one_book::Card {
            native: &mut reader.card.fat, facts: &mut reader.card.facts, state: STATE, lost: || false,
            #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
        };
        hub_loan::network_with(&mut frame, |room, scratch| {
            let mut entropy = NetworkEntropy::from_ready_source(Counter(0xdd));
            removal::stage::<_, _, Issued, _>(
                &mut link, &mut card, &reader.credentials, &plan, &key,
                room, scratch, &mut package, &mut None, &mut entropy, &mut stored, false, &local, &mut cursor,
            )
        }).unwrap()
    };
    assert!(matches!(pass3, Stage::Draft { .. }),
        "second removal on slow link must reuse cached prior rotation and manifest page to reach Draft");
    assert_eq!(link.roster_reads, 1, "Pass 3 must not re-fetch cached prior rotation");
    assert_eq!(link.manifest_pages, 1, "Pass 3 must not re-fetch cached carried manifest page");
    assert_eq!(link.stage_batches, 1);

    let nhp_path = format!("{STATE}/newt-hub.nhp");
    let nhm_path = format!("{STATE}/newt-hub.nhm");
    let cached_nhp = reader.card.model.files.get(&nhp_path).expect("newt-hub.nhp must exist").clone();
    let cached_nhm = reader.card.model.files.get(&nhm_path).expect("newt-hub.nhm must exist").clone();

    // Part 2: Corrupt BOTH `newt-hub.nhp` and `newt-hub.nhm` BEFORE a resumed staging call and
    // assert that BOTH fall back to network fetches (`roster_reads == 1`, `manifest_pages == 1`)
    // and still reach `Stage::Draft`, then `cleanup_observations` removes both files.
    let (mut reader2, mut pkg2, mut stored2) = make_epoch1_reader(link.hub);
    let mut bad_nhp = cached_nhp;
    bad_nhp.readable[0] ^= 0xff;
    bad_nhp.durable[0] ^= 0xff;
    let mut bad_nhm = cached_nhm;
    let last_nhm = bad_nhm.readable.len() - 1;
    bad_nhm.readable[last_nhm] ^= 0xff;
    bad_nhm.durable[last_nhm] ^= 0xff;
    reader2.card.model.files.insert(nhp_path.clone(), bad_nhp);
    reader2.card.model.files.insert(nhm_path.clone(), bad_nhm);

    let id_key2 = *reader2.credentials.keys.as_ref().unwrap().id;
    let local2 = {
        let mut card = hub_one_book::Card {
            native: &mut reader2.card.fat, facts: &mut reader2.card.facts, state: STATE, lost: || false,
            #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
        };
        removal::scan_local(&mut card, &plan.parent.collection, &id_key2, &mut frame, false, &stored2).unwrap()
    };
    let mut fallback_link = RemovalHub::new(link.hub, true, plan.intent, sources);
    fallback_link.envelopes = vec![live];
    fallback_link.manifest_page_reply = Some(manifest_page_reply);
    let mut cursor2: Option<PassCursor> = None;
    let fallback = {
        let mut card = hub_one_book::Card {
            native: &mut reader2.card.fat, facts: &mut reader2.card.facts, state: STATE, lost: || false,
            #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
        };
        hub_loan::network_with(&mut frame, |room, scratch| {
            let mut entropy = NetworkEntropy::from_ready_source(Counter(0xde));
            removal::stage::<_, _, Issued, _>(
                &mut fallback_link, &mut card, &reader2.credentials, &plan, &key,
                room, scratch, &mut pkg2, &mut None, &mut entropy, &mut stored2, false, &local2, &mut cursor2,
            )
        }).unwrap()
    };
    assert!(matches!(fallback, Stage::Draft { .. }), "corrupt prior/page caches must fall back cleanly to Draft");
    assert_eq!(fallback_link.roster_reads, 1, "corrupt newt-hub.nhp must be rejected and refetched over /v1/roster/read");
    assert_eq!(fallback_link.manifest_pages, 1, "corrupt newt-hub.nhm must be rejected and refetched over /v1/manifest/page");

    newt_native_storage::hub_cutover::cleanup_observations(&mut reader2.card.fat, STATE).unwrap();
    assert!(!reader2.card.model.files.contains_key(&nhp_path), "cleanup_observations must unlink newt-hub.nhp");
    assert!(!reader2.card.model.files.contains_key(&nhm_path), "cleanup_observations must unlink newt-hub.nhm");
}

#[test]
fn begin_merkle_refusal_requires_fresh_kept_403_within_challenge_window() {
    let mut frame = vec![0; newt_core::frame::FRAME_BYTES];

    // 1. Fresh `begin_merkle` kept 403 at 44,000 ms (< 45,000 ms window) -> `Stage::BeginRefused`.
    {
        let mut hub = Hub::new(&["first-add"]);
        let (mut reader, plan) = joined_pair(&hub);
        let (mut package, mut stored) = prepare_journal(&mut reader, &plan);
        let mut link = RemovalHub::new(&mut hub, false, plan.intent, vec![]);
        link.refuse_begin_merkle = true;
        link.remaining_ms = 90_000;
        link.post_cost_ms = 22_000; // 2 POSTs = 44,000 ms < 45,000 ms
        let staged = try_stage_with(&mut reader, &mut link, &plan, true, &mut package, &mut stored);
        assert!(matches!(staged, Stage::BeginRefused), "kept 403 at 44 s must return BeginRefused");
    }

    // 2. Fresh `begin_merkle` kept 403 at EXACT 45,000 ms boundary -> `Stage::Retry` (never BeginRefused).
    {
        let mut hub = Hub::new(&["first-add"]);
        let (mut reader, plan) = joined_pair(&hub);
        let (mut package, mut stored) = prepare_journal(&mut reader, &plan);
        let mut link = RemovalHub::new(&mut hub, false, plan.intent, vec![]);
        link.refuse_begin_merkle = true;
        link.remaining_ms = 90_000;
        link.post_cost_ms = 22_500; // 2 POSTs = exact 45,000 ms boundary
        let staged = try_stage_with(&mut reader, &mut link, &plan, true, &mut package, &mut stored);
        assert!(matches!(staged, Stage::Retry), "kept 403 at exact 45 s boundary must return Retry");
    }

    // 3. Fresh `begin_merkle` CLOSING 403 (`kept_refusal == false`) -> `Stage::Retry` (never BeginRefused).
    {
        let mut hub = Hub::new(&["first-add"]);
        let (mut reader, plan) = joined_pair(&hub);
        let (mut package, mut stored) = prepare_journal(&mut reader, &plan);
        let mut link = RemovalHub::new(&mut hub, false, plan.intent, vec![]);
        link.refuse_begin_merkle = true;
        link.close_on_403 = true;
        link.remaining_ms = 90_000;
        link.post_cost_ms = 1_000;
        let staged = try_stage_with(&mut reader, &mut link, &plan, true, &mut package, &mut stored);
        assert!(matches!(staged, Stage::Retry), "closing 403 on begin_merkle must return Retry");
    }

    // 4. Fresh `begin_merkle` after 50 s of prior TLS/roster overhead (`remaining_ms == 40_000`,
    // elapsed == 2,000 ms < 45,000 ms, while `90_000 - 38_000 = 52_000 >= 45_000`):
    // proves `before` measures only challenge + begin_merkle, NOT from 90,000 ms!
    {
        let mut hub = Hub::new(&["first-add"]);
        let (mut reader, plan) = joined_pair(&hub);
        let (mut package, mut stored) = prepare_journal(&mut reader, &plan);
        let mut link = RemovalHub::new(&mut hub, false, plan.intent, vec![]);
        link.refuse_begin_merkle = true;
        link.remaining_ms = 40_000;
        link.post_cost_ms = 1_000;
        let staged = try_stage_with(&mut reader, &mut link, &plan, true, &mut package, &mut stored);
        assert!(matches!(staged, Stage::BeginRefused),
            "fresh kept 403 after prior TLS overhead must measure elapsed from challenge, not 90 s");
    }

    // 5. `probe_fence_once` at EXACT 45,000 ms boundary -> rejects 403 and returns Retry (never FenceRefusedOnce).
    {
        let mut hub = Hub::new(&["first-add"]);
        let (mut reader, plan) = joined_pair(&hub);
        let (mut package, mut stored) = prepare_journal(&mut reader, &plan);
        let mut link = RemovalHub::new(&mut hub, true, plan.intent, vec![]);
        link.legacy_fence = Some(LEGACY_FENCE);
        link.remaining_ms = 90_000;
        link.post_cost_ms = 22_500; // roster_moved (45 s) succeeds, then probe_fence_once takes exact 45,000 ms
        let mut cursor: Option<PassCursor> = None;
        let pass1 = {
            let mut card = hub_one_book::Card {
                native: &mut reader.card.fat, facts: &mut reader.card.facts, state: STATE, lost: || false,
                #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
            };
            hub_loan::network_with(&mut frame, |room, scratch| {
                let mut entropy = NetworkEntropy::from_ready_source(Counter(0xcb));
                removal::stage::<_, _, Issued, _>(
                    &mut link, &mut card, &reader.credentials, &plan, &[0x25; 32],
                    room, scratch, &mut package, &mut None, &mut entropy, &mut stored, false,
                    &removal::LocalScan::NotNeeded, &mut cursor,
                )
            }).unwrap()
        };
        assert_eq!(cursor.as_ref().map(PassCursor::progress), Some((0, 0, 1)),
            "probe_fence_once at exact 45 s boundary must reject 403 and stop at RosterUnchanged (1)");
        assert!(matches!(pass1, Stage::Continue { staged: 0, total: 0 }));
    }
}

#[test]
fn slow_link_pre_begin_fence_and_empty_frontier_reconcile_unfenced() {
    // Round 17 repro: 60 s remaining after TLS setup, 16 s per POST.
    let mut frame = vec![0; newt_core::frame::FRAME_BYTES];
    let key = [0x25; 32];

    // Part A: Power cut after persisting the 32-byte challenge nonce before `begin_merkle`
    // reached the Hub (Hub is still UNFENCED). Pass 1 runs `abort_committed` (32 s), leaving
    // 28 s < 32 s for `probe_fence_once`; preserving the completed receipt check across passes
    // lets Pass 2 probe `/v1/pairing/pending` cleanly and reach `Stage::RestartRequired`
    // with ZERO begins and ZERO refused aborts!
    {
        let mut hub = Hub::new(&["first-add"]);
        let (mut reader, plan) = joined_pair(&hub);
        let (mut package, mut stored) = prepare_journal(&mut reader, &plan);
        // Persist a 32-byte pre-begin challenge fence (simulating power cut before POST),
        // then cold-boot reload `.nhc` from SD just like firmware after power loss.
        {
            let mut link_cut = RemovalHub::new(&mut hub, false, plan.intent, vec![]);
            link_cut.drop_begin_merkle_reply = true;
            let s = try_stage_with(&mut reader, &mut link_cut, &plan, true, &mut package, &mut stored);
            assert!(matches!(s, Stage::Retry));
        }
        let mut restored_pkg = [0; MAX_PACKAGE];
        let mut restored = {
            let mut file = hub_records::RecordFile::cutover(&mut reader.card.fat, &mut reader.card.facts, STATE).unwrap();
            let mut work = journal::Work {
                sector: &mut [0; SECTOR],
                key: &mut [0; SEALED_KEY_BYTES],
                package: &mut restored_pkg,
            };
            journal::read::<_, Sha256>(&mut file, &mut work).unwrap()
        };
        assert!(!restored.is_frontier() && restored.progress_len() == 32);

        // Hub is UNFENCED (the POST never arrived before power cut), AND Pass 2's first
        // `/v1/pairing/pending` hits a superseded challenge 403 (`refuse_pairing_pending_times = 1`):
        // Pass 1 checks `abort_committed`, Pass 2 preserves the first kept 403 (`step = 2`),
        // Pass 3's confirmation probe sees `200 OK` -> reaches `Stage::RestartRequired` (0 begins, 0 aborts)!
        let mut link = RemovalHub::new(&mut hub, false, plan.intent, vec![]);
        link.post_cost_ms = 16_000;
        link.refuse_pairing_pending_times = 1;
        let mut cursor: Option<PassCursor> = None;
        let mut final_stage = Stage::Retry;
        let mut passes = 0;
        for seed in 0xb1u8..0xbau8 {
            passes += 1;
            link.fresh_pass(); // 60_000 ms remaining after TLS setup
            let s = {
                let mut card = hub_one_book::Card {
                    native: &mut reader.card.fat, facts: &mut reader.card.facts, state: STATE, lost: || false,
                    #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
                };
                hub_loan::network_with(&mut frame, |room, scratch| {
                    let mut entropy = NetworkEntropy::from_ready_source(Counter(seed));
                    removal::stage::<_, _, Issued, _>(
                        &mut link, &mut card, &reader.credentials, &plan, &key,
                        room, scratch, &mut restored_pkg, &mut None, &mut entropy, &mut restored, false,
                        &removal::LocalScan::NotNeeded, &mut cursor,
                    )
                }).unwrap()
            };
            if !matches!(s, Stage::Continue { .. }) {
                final_stage = s;
                break;
            }
        }
        assert!(matches!(final_stage, Stage::RestartRequired),
            "slow-link 32-byte pre-begin fence on unfenced Hub must reconcile to RestartRequired");
        assert!(passes <= 6, "must finish within 6 passes, took {passes}");
        assert!(cursor.is_none());
        assert_eq!(link.merkle_begins, 0);
        assert_eq!(link.legacy_begins, 0);
        assert_eq!(link.aborts, 0);
        assert_eq!(link.pairing_pending_calls, 2, "must retry once after superseded 403 across pass boundary");
    }

    // Part B: Empty v3 frontier (`count == 0`) with expired abort receipt on an UNFENCED Hub,
    // 60 s remaining after TLS setup, 16 s per POST, AND `refuse_pairing_pending_times = 1`:
    // Pass 1 checks `abort_committed`, Pass 2 preserves first kept 403 (`step = 2`),
    // Pass 3's confirmation probe sees `200 OK` -> `Stage::AlreadyAborted` (0 begins, 0 aborts)!
    {
        let mut hub = Hub::new(&["first-add"]);
        let (mut reader, plan) = joined_pair(&hub);
        let (mut package, mut stored) = prepare_journal(&mut reader, &plan);
        let mac = FrontierMac(&key);
        let expected = Inventory { fence: FENCE, root: newt_hub_protocol::merkle::EMPTY, count: 0 };
        {
            let mut file = hub_records::RecordFile::cutover(&mut reader.card.fat, &mut reader.card.facts, STATE).unwrap();
            let mut frontier = Frontier::start(&mut stored, package.first_chunk_mut::<STATE_BYTES>().unwrap(), &expected, &mac).unwrap();
            frontier.save::<_, Sha256>(&mut file, &mut [0; SECTOR]).held().unwrap();
        }
        let mut link = RemovalHub::new(&mut hub, false, plan.intent, vec![]);
        link.post_cost_ms = 16_000;
        link.refuse_pairing_pending_times = 1;
        let mut cursor: Option<PassCursor> = None;

        link.fresh_pass();
        let pass1 = {
            let mut card = hub_one_book::Card {
                native: &mut reader.card.fat, facts: &mut reader.card.facts, state: STATE, lost: || false,
                #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
            };
            hub_loan::network_with(&mut frame, |room, scratch| {
                let mut entropy = NetworkEntropy::from_ready_source(Counter(0xba));
                removal::stage::<_, _, Issued, _>(
                    &mut link, &mut card, &reader.credentials, &plan, &key,
                    room, scratch, &mut package, &mut None, &mut entropy, &mut stored, false,
                    &removal::LocalScan::NotNeeded, &mut cursor,
                )
            }).unwrap()
        };
        assert!(matches!(pass1, Stage::Continue { staged: 0, total: 0 }),
            "slow-link empty v3 frontier Pass 1 must preserve abort_committed check");
        assert_eq!(cursor.as_ref().map(PassCursor::progress), Some((0, 0, 1)));

        link.fresh_pass();
        let pass2 = {
            let mut card = hub_one_book::Card {
                native: &mut reader.card.fat, facts: &mut reader.card.facts, state: STATE, lost: || false,
                #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
            };
            hub_loan::network_with(&mut frame, |room, scratch| {
                let mut entropy = NetworkEntropy::from_ready_source(Counter(0xbb));
                removal::stage::<_, _, Issued, _>(
                    &mut link, &mut card, &reader.credentials, &plan, &key,
                    room, scratch, &mut package, &mut None, &mut entropy, &mut stored, false,
                    &removal::LocalScan::NotNeeded, &mut cursor,
                )
            }).unwrap()
        };
        assert!(matches!(pass2, Stage::Continue { staged: 0, total: 0 }),
            "slow-link empty v3 frontier Pass 2 must preserve first kept 403 across deadline");
        assert_eq!(cursor.as_ref().map(PassCursor::progress), Some((0, 0, 2)));

        link.fresh_pass();
        let pass3 = {
            let mut card = hub_one_book::Card {
                native: &mut reader.card.fat, facts: &mut reader.card.facts, state: STATE, lost: || false,
                #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
            };
            hub_loan::network_with(&mut frame, |room, scratch| {
                let mut entropy = NetworkEntropy::from_ready_source(Counter(0xbc));
                removal::stage::<_, _, Issued, _>(
                    &mut link, &mut card, &reader.credentials, &plan, &key,
                    room, scratch, &mut package, &mut None, &mut entropy, &mut stored, false,
                    &removal::LocalScan::NotNeeded, &mut cursor,
                )
            }).unwrap()
        };
        assert!(matches!(pass3, Stage::AlreadyAborted),
            "slow-link empty v3 frontier Pass 3 must reconcile to AlreadyAborted after superseded 403");
        assert!(cursor.is_none());
        assert_eq!(link.merkle_begins, 0);
        assert_eq!(link.aborts, 0);
        assert_eq!(link.pairing_pending_calls, 2);
    }
}

#[test]
fn slow_link_zero_progress_legacy_recovery_reaches_consent_and_unfenced_restart() {
    // Exact Round 15 Finding 2 repro: 90 s pass deadline, 16 s per POST.
    let mut frame = vec![0; newt_core::frame::FRAME_BYTES];

    // Part A: Live legacy fence -> Pass 1 advances to FenceRefusedOnce (32 s < 45 s window),
    // Pass 2 reaches `Stage::LegacyFenceCheck` (0 begins); post-consent `recover_legacy_fence`
    // advances across 2 passes -> `Stage::Abort(LEGACY_FENCE)` -> `removal::abort` lifts fence!
    {
        let mut hub = Hub::new(&["first-add"]);
        let (mut reader, plan) = joined_pair(&hub);
        let (mut package, mut stored) = prepare_journal(&mut reader, &plan);
        let mut link = RemovalHub::new(&mut hub, true, plan.intent, vec![]);
        link.legacy_fence = Some(LEGACY_FENCE);
        link.remaining_ms = 90_000;
        link.post_cost_ms = 16_000;
        let mut cursor: Option<PassCursor> = None;

        let pass1 = {
            let mut card = hub_one_book::Card {
                native: &mut reader.card.fat, facts: &mut reader.card.facts, state: STATE, lost: || false,
                #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
            };
            hub_loan::network_with(&mut frame, |room, scratch| {
                let mut entropy = NetworkEntropy::from_ready_source(Counter(0xc1));
                removal::stage::<_, _, Issued, _>(
                    &mut link, &mut card, &reader.credentials, &plan, &[0x25; 32],
                    room, scratch, &mut package, &mut None, &mut entropy, &mut stored, false,
                    &removal::LocalScan::NotNeeded, &mut cursor,
                )
            }).unwrap()
        };
        assert!(matches!(pass1, Stage::Continue { staged: 0, total: 0 }),
            "slow-link Branch C Pass 1 must accept 32 s fresh 403 and carry FenceRefusedOnce");
        assert_eq!(cursor.as_ref().map(PassCursor::progress), Some((0, 0, 2)),
            "Pass 1 must advance to FenceRefusedOnce (0, 0, 2)");
        assert_eq!(link.legacy_begins, 0);

        link.fresh_pass();
        link.remaining_ms = 90_000;
        let pass2 = {
            let mut card = hub_one_book::Card {
                native: &mut reader.card.fat, facts: &mut reader.card.facts, state: STATE, lost: || false,
                #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
            };
            hub_loan::network_with(&mut frame, |room, scratch| {
                let mut entropy = NetworkEntropy::from_ready_source(Counter(0xc2));
                removal::stage::<_, _, Issued, _>(
                    &mut link, &mut card, &reader.credentials, &plan, &[0x25; 32],
                    room, scratch, &mut package, &mut None, &mut entropy, &mut stored, false,
                    &removal::LocalScan::NotNeeded, &mut cursor,
                )
            }).unwrap()
        };
        assert!(matches!(pass2, Stage::LegacyFenceCheck),
            "slow-link Branch C Pass 2 must reach consent screen with zero begins");
        assert!(cursor.is_none());
        assert_eq!(link.legacy_begins, 0);

        // Post-consent `recover_legacy_fence` on the same slow link (90 s, 16 s/POST):
        let mut legacy_cursor: Option<PassCursor> = None;
        link.fresh_pass();
        link.remaining_ms = 90_000;
        let rec1 = {
            let mut card = hub_one_book::Card {
                native: &mut reader.card.fat, facts: &mut reader.card.facts, state: STATE, lost: || false,
                #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
            };
            hub_loan::network_with(&mut frame, |room, scratch| {
                let mut entropy = NetworkEntropy::from_ready_source(Counter(0xc3));
                removal::recover_legacy_fence::<_, _, Issued, _>(
                    &mut link, &mut card, &reader.credentials, Suite::V1, &plan, &[0x25; 32],
                    room, scratch, &mut entropy, &mut stored, &mut legacy_cursor,
                )
            }).unwrap()
        };
        assert!(matches!(rec1, Stage::Continue { staged: 0, total: 0 }));
        assert_eq!(link.legacy_begins, 0);

        link.fresh_pass();
        link.remaining_ms = 90_000;
        let rec2 = {
            let mut card = hub_one_book::Card {
                native: &mut reader.card.fat, facts: &mut reader.card.facts, state: STATE, lost: || false,
                #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
            };
            hub_loan::network_with(&mut frame, |room, scratch| {
                let mut entropy = NetworkEntropy::from_ready_source(Counter(0xc4));
                removal::recover_legacy_fence::<_, _, Issued, _>(
                    &mut link, &mut card, &reader.credentials, Suite::V1, &plan, &[0x25; 32],
                    room, scratch, &mut entropy, &mut stored, &mut legacy_cursor,
                )
            }).unwrap()
        };
        assert!(matches!(rec2, Stage::Abort(LEGACY_FENCE)));
        assert_eq!(link.legacy_begins, 1);

        link.fresh_pass();
        link.remaining_ms = 90_000;
        let aborted = hub_loan::network_with(&mut frame, |room, scratch| {
            let mut entropy = NetworkEntropy::from_ready_source(Counter(0xc5));
            removal::abort::<_, Issued, _>(
                &mut link, &reader.credentials, &mut entropy, &plan, &LEGACY_FENCE, room, scratch, &stored,
            )
        }).unwrap();
        assert!(aborted.is_some());
        assert!(!link.fence, "slow-link legacy abort must lift the live fence");
    }

    // Part B: Unfenced Hub after crash-after-prepare at 90 s / 16 s-per-POST:
    // Carries read-only checks cleanly across 3 passes -> `Stage::RestartRequired` (0 begins).
    {
        let mut hub = Hub::new(&["first-add"]);
        let (mut reader, plan) = joined_pair(&hub);
        let (mut package, mut stored) = prepare_journal(&mut reader, &plan);
        let mut link = RemovalHub::new(&mut hub, false, plan.intent, vec![]);
        link.remaining_ms = 90_000;
        link.post_cost_ms = 16_000;
        let mut cursor: Option<PassCursor> = None;

        let mut final_stage = Stage::Retry;
        let mut passes = 0;
        for seed in 0xc6u8..0xcau8 {
            passes += 1;
            link.fresh_pass();
            link.remaining_ms = 90_000;
            let s = {
                let mut card = hub_one_book::Card {
                    native: &mut reader.card.fat, facts: &mut reader.card.facts, state: STATE, lost: || false,
                    #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
                };
                hub_loan::network_with(&mut frame, |room, scratch| {
                    let mut entropy = NetworkEntropy::from_ready_source(Counter(seed));
                    removal::stage::<_, _, Issued, _>(
                        &mut link, &mut card, &reader.credentials, &plan, &[0x25; 32],
                        room, scratch, &mut package, &mut None, &mut entropy, &mut stored, false,
                        &removal::LocalScan::NotNeeded, &mut cursor,
                    )
                }).unwrap()
            };
            if !matches!(s, Stage::Continue { .. }) {
                final_stage = s;
                break;
            }
        }
        assert!(matches!(final_stage, Stage::RestartRequired),
            "unfenced crash-after-prepare on slow link must carry read-only checks to RestartRequired");
        assert!(passes <= 3, "must finish within 3 passes, took {passes}");
        assert!(cursor.is_none());
        assert_eq!(link.legacy_begins, 0);
        assert_eq!(link.merkle_begins, 0);
    }
}
