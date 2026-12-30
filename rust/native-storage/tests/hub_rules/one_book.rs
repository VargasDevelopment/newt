// SPDX-License-Identifier: MIT
//! One book's network pass over a fake Hub: the roster's catch-up, and what a
//! reader does after a write whose reply never came.
//!
//! The fake Hub keeps the real Hub's compare-and-set rule for records. This
//! build holds no P-256: a roster's signature verifies only as the fake Hub
//! issued it (`Issued`).
use super::*;
use std::{cell::RefCell, collections::BTreeMap};
use newt_core::hub_roster_state::Role;
use newt_hub_protocol::client::{Operation, Outcome as HubOutcome, Read as HubRead};
use newt_hub_protocol::crypto::{NetworkEntropy, TryCryptoRng, TryRng};
use newt_hub_protocol::device::credentials::{CollectionKeys, DeviceCredentials, DeviceSecrets, Trust as Endpoint};
use newt_hub_protocol::ecdsa::{Blinding, Nonces, P256Port, Unavailable};
use newt_hub_protocol::record::book_id;
use newt_hub_protocol::roster::{self as verified, P256};
use newt_native_storage::hub_one_book::{
    self, CHALLENGE, Link, Outcome, RECORD_CAS, RECORD_READ, REFUSED, ROSTER_COMMIT, ROSTER_READ,
};
use support::{Core, STATE, roster_form};
use zeroize::Zeroizing;

/// How [`Hub::sent`] counts requests for records of reading history.
const HISTORY_READ: &str = "history read";
const HISTORY_CAS: &str = "history cas";
const ID_KEY: [u8; 32] = [3; 32];
const CONTENT_KEY: [u8; 32] = [4; 32];

thread_local! {
    /// Each signature the fake Hub issued: its key, the head it signed, and
    /// the signature.
    static ISSUED: RefCell<Vec<([u8; 65], Hash, [u8; 64])>> = const { RefCell::new(Vec::new()) };
}

/// P-256 as the fake Hub signs: a signature verifies only for the key and
/// the head it was issued for. So a tampered signature, another key's, or
/// one issued for another head is refused, as the curve refuses it. Points
/// are not checked. It signs with the blinding it is given.
struct Issued;
impl Issued {
    /// The Hub signs `signed`'s body with `key`; the signature is its last bytes.
    fn issue(key: [u8; 65], signed: &[u8]) {
        let head = sha256(WIRE.successor(signed).unwrap());
        let signature = signed[signed.len() - 64..].try_into().unwrap();
        ISSUED.with(|issued| issued.borrow_mut().push((key, head, signature)));
    }
}
impl P256Port for Issued {
    fn point(_: &[u8; 65]) -> core::result::Result<bool, Unavailable> {
        Ok(true)
    }
    fn verify(public: &[u8; 65], digest: &[u8; 32], signature: &[u8; 64]) -> core::result::Result<bool, Unavailable> {
        Ok(ISSUED.with(|issued| issued.borrow().contains(&(*public, *digest, *signature))))
    }
    fn sign(
        _: &[u8; 32], _: &[u8; 32], _: &mut Nonces, blinding: &mut Blinding, signature: &mut [u8; 64],
    ) -> core::result::Result<(), Unavailable> {
        blinding.fill(&mut [0; 32]).map_err(|_| Unavailable)?;
        *signature = [1; 64];
        Ok(())
    }
    fn scrub() {}
}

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

#[derive(Clone, Copy, Debug, PartialEq)]
enum CasFault {
    Conflict,
    Pending,
    Malformed,
    WrongRequest,
    WrongDigest,
}

/// The Hub as one book's pass sees it: a roster chain and the book's live
/// record.
struct Hub {
    genesis: Vec<u8>,
    /// Signed successors after genesis.
    successors: Vec<Vec<u8>>,
    /// Revision and envelope.
    live: Option<(u32, Vec<u8>)>,
    stats: Option<(u32, Vec<u8>)>,
    /// Every other record by its opaque ID: months of reading, and counts.
    history: BTreeMap<[u8; 16], (u32, Vec<u8>)>,
    /// Replace the next HTTP 200 receipt for this record.
    cas_fault: Option<([u8; 16], CasFault)>,
    /// Answer every challenge with this status.
    challenge_status: Option<u16>,
    /// Answer every suffix with this status.
    suffix_status: Option<u16>,
    /// Send the genesis with a suffix too.
    genesis_with_suffix: bool,
    /// Cut power once a write is applied: its reply never comes.
    cut_after_write: bool,
    /// Answer every roster commit with this status instead of committing.
    commit_status: Option<u16>,
    /// Forge an HTTP 200 Committed(head) receipt without advancing `successors`.
    forge_commit_receipt: bool,
    /// Raw [signed_successor, [wraps...]] payloads received on /v1/roster/commit.
    commits: Vec<Vec<u8>>,
    /// The path of every request, as it came.
    sent: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Lost {
    Status(u16),
    /// HTTP error with `Connection: close` (`status == Some(s)`, `kept_refusal == false`).
    ClosingStatus(u16),
    Cut,
}

impl Hub {
    /// The chain of `successors`, each signed by the genesis's authority.
    fn new(successors: &[&str]) -> Self {
        let mut hub = Self {
            genesis: roster_form("genesis"),
            successors: Vec::new(),
            live: None,
            stats: None,
            history: BTreeMap::new(),
            cas_fault: None,
            challenge_status: None,
            suffix_status: None,
            genesis_with_suffix: false,
            cut_after_write: false,
            commit_status: None,
            forge_commit_receipt: false,
            commits: Vec::new(),
            sent: Vec::new(),
        };
        hub.serve(successors);
        hub
    }
    /// Serve `successors` after the genesis instead, each signed by its authority.
    fn serve(&mut self, successors: &[&str]) {
        self.successors = successors.iter().map(|name| roster_form(name)).collect();
        for signed in &self.successors {
            Issued::issue(point(&self.genesis, 0), signed);
        }
    }
    fn collection(&self) -> Hash {
        sha256(&self.genesis)
    }
    fn book(&self) -> [u8; 16] {
        book_id(&ID_KEY, &self.collection(), &DIGEST)
    }
    fn heads(&self) -> Vec<Hash> {
        let after = self.successors.iter().map(|signed| sha256(WIRE.successor(signed).unwrap()));
        core::iter::once(self.collection()).chain(after).collect()
    }

    fn sent(&self, path: &str) -> usize {
        self.sent.iter().filter(|sent| *sent == path).count()
    }

    fn answer(&mut self, path: &str, body: &[u8]) -> core::result::Result<Vec<u8>, Lost> {
        self.sent.push(path.to_owned());
        if path == CHALLENGE {
            return match self.challenge_status {
                Some(status) => Err(Lost::Status(status)),
                None => Ok([&[0x81, 0x58, 0x20][..], &[0xc4; 32]].concat()),
            };
        }
        // A signed body: [grant, challenge, request, signature].
        assert_eq!((body[0], body[1], &body[18..20]), (0x84, 0x50, &[0x58, 0x20][..]), "not a signed body");
        let request = &body[52..body.len() - 66];
        assert_eq!(body[body.len() - 66..][..2], [0x58, 0x40], "no signature");
        match path {
            ROSTER_READ => self.roster(request),
            ROSTER_COMMIT => self.roster_commit(&body[2..18], request),
            RECORD_READ => {
                if request == [&[0x81, 0x50][..], &stats::id(self)].concat() {
                    return Ok(self.stats.as_ref().map_or(vec![NULL], |(_, envelope)| envelope.clone()));
                }
                if request != [&[0x81, 0x50][..], &self.book()].concat() {
                    *self.sent.last_mut().unwrap() = HISTORY_READ.to_owned();
                    let id = request.strip_prefix(&[0x81, 0x50]).expect("a record ID");
                    return Ok(self.history.get(id).map_or(vec![NULL], |(_, envelope)| envelope.clone()));
                }
                Ok(self.live.as_ref().map_or(vec![NULL], |(_, envelope)| envelope.clone()))
            }
            RECORD_CAS => self.cas(&body[2..18], request),
            _ => panic!("no such path: {path}"),
        }
    }

    fn roster_commit(&mut self, grant: &[u8], request: &[u8]) -> core::result::Result<Vec<u8>, Lost> {
        self.commits.push(request.to_vec());
        if let Some(status) = self.commit_status {
            return Err(Lost::Status(status));
        }
        use newt_hub_protocol::roster::VerifiedRoster;
        // request = [signed_successor, [wraps...]]
        fn cbor_item(bytes: &[u8]) -> (&[u8], &[u8]) {
            fn skip(bytes: &[u8], pos: &mut usize) {
                let head = bytes[*pos];
                let (major, ai) = (head >> 5, head & 0x1f);
                *pos += 1;
                let val: usize = match ai {
                    0..=23 => usize::from(ai),
                    24 => { let v = usize::from(bytes[*pos]); *pos += 1; v }
                    25 => { let v = usize::from(u16::from_be_bytes([bytes[*pos], bytes[*pos + 1]])); *pos += 2; v }
                    26 => { let v = u32::from_be_bytes(bytes[*pos..*pos + 4].try_into().unwrap()) as usize; *pos += 4; v }
                    27 => { let v = u64::from_be_bytes(bytes[*pos..*pos + 8].try_into().unwrap()) as usize; *pos += 8; v }
                    _ => panic!("unsupported cbor ai {ai}"),
                };
                match major {
                    0 | 1 | 7 => {}
                    2 | 3 => *pos += val,
                    4 => for _ in 0..val { skip(bytes, pos); },
                    5 => for _ in 0..val * 2 { skip(bytes, pos); },
                    _ => panic!("unsupported cbor major {major}"),
                }
            }
            let mut pos = 0;
            skip(bytes, &mut pos);
            (&bytes[..pos], &bytes[pos..])
        }
        assert_eq!(request[0], 0x82, "commit must be [signed, wraps]");
        let (signed_slice, rest) = cbor_item(&request[1..]);
        let signed = signed_slice.to_vec();
        let wrap_count = usize::from(rest[0] & 0x1f);
        assert_eq!(rest[0] >> 5, 4, "wraps must be array");
        let mut cursor = &rest[1..];
        let mut wraps = Vec::new();
        for _ in 0..wrap_count {
            let (wrap, next) = cbor_item(cursor);
            assert!(WIRE.wrap(wrap), "invalid wrap");
            wraps.push(wrap.to_vec());
            cursor = next;
        }
        assert!(cursor.is_empty(), "trailing commit bytes");
        let body = WIRE.successor(&signed).unwrap();
        let body_info = WIRE.body(body).unwrap();
        assert_eq!(wraps.len(), body_info.issued_count, "wrong wrap count");
        for (wrap, expected) in wraps.iter().zip(&body_info.issued[..body_info.issued_count]) {
            assert_eq!(sha256(wrap), *expected, "wrap digest mismatch");
        }
        let p256 = P256::of::<Issued>();
        let mut state = VerifiedRoster::genesis(p256, &self.collection(), &self.genesis).unwrap();
        for existing in &self.successors {
            state.advance_in_place(existing).unwrap();
        }
        state.advance_in_place(&signed).map_err(|_| Lost::Status(REFUSED))?;
        let head = state.checkpoint().head;
        if !self.forge_commit_receipt {
            self.successors.push(signed);
        }
        Ok(self.receipt(grant, Operation::RosterCommit, sha256(request), HubOutcome::Committed(head)))
    }

    fn receipt(&self, grant: &[u8], operation: Operation, request: Hash, outcome: HubOutcome) -> Vec<u8> {
        let (status, identity) = match outcome {
            HubOutcome::Committed(hash) => (1, bstr(&hash)),
            HubOutcome::Conflict => (2, vec![NULL]),
            HubOutcome::Pending => (3, vec![NULL]),
        };
        array(&[
            uint(32), uint(1), uint(1), tstr("https://hub.example.com"), bstr(grant), bstr(&self.collection()),
            uint(operation as u64), bstr(&request), uint(status), identity,
        ])
    }

    fn roster(&self, request: &[u8]) -> core::result::Result<Vec<u8>, Lost> {
        let (after, limit) = match request {
            [0x81, 0xf6] => (None, None),
            [0x81, 0x58, 0x20, head @ ..] if head.len() == 32 => (Some(head), None),
            [0x82, 0xf6, limit @ 0x01..=0x17] => (None, Some(usize::from(*limit))),
            [0x82, 0x58, 0x20, rest @ ..] if rest.len() == 33 && (1..=23).contains(&rest[32]) => {
                (Some(&rest[..32]), Some(usize::from(rest[32])))
            }
            _ => panic!("not a roster read: {request:02x?}"),
        };
        if let (Some(_), Some(status)) = (after, self.suffix_status) {
            return Err(Lost::Status(status));
        }
        let from = match after {
            None => 0,
            // A head this chain does not hold.
            Some(head) => self.heads().iter().position(|at| at == head).ok_or(Lost::Status(REFUSED))?,
        };
        let genesis = if after.is_none() || self.genesis_with_suffix { self.genesis.clone() } else { vec![NULL] };
        let remaining = &self.successors[from..];
        match limit {
            None => Ok(array(&[genesis, array(remaining)])),
            Some(max) => {
                let take = remaining.len().min(max);
                let has_more = u8::from(remaining.len() > take);
                Ok(array(&[genesis, array(&remaining[..take]), vec![has_more]]))
            }
        }
    }

    /// The real Hub's rule: over the live revision and digest, or the first.
    fn cas(&mut self, grant: &[u8], request: &[u8]) -> core::result::Result<Vec<u8>, Lost> {
        let (base, envelope) = match request {
            [0x82, 0xf6, envelope @ ..] => (None, envelope),
            [0x82, base @ 0x01..=0x17, envelope @ ..] | [0x82, 0x18, base, envelope @ ..] => (Some(u32::from(*base)), envelope),
            _ => panic!("a base this test does not reach: {request:02x?}"),
        };
        // [[20, 1, 1, collection, ID, ..], ..]
        let id: [u8; 16] = envelope[40..56].try_into().unwrap();
        let Ok(HubRead::Record(record)) = HubRead::decode(P256::of::<Issued>(), envelope, &self.collection(), &id) else {
            panic!("unexpected record")
        };
        let book = id == self.book();
        let directory = id == stats::id(self);
        let live = if book { self.live.as_ref() } else if directory { self.stats.as_ref() } else {
            *self.sent.last_mut().unwrap() = HISTORY_CAS.to_owned();
            self.history.get(&id)
        };
        let fault = self.cas_fault.take_if(|(target, _)| *target == id).map(|(_, fault)| fault);
        let revision = record.revision().unwrap();
        let digest = sha256(request);
        if fault == Some(CasFault::Conflict) || base != live.map(|l| l.0)
            || record.predecessor().unwrap() != live.map(|l| sha256(&l.1)) || revision != base.unwrap_or(0) + 1
        {
            return Ok(self.receipt(grant, Operation::RecordCas, digest, HubOutcome::Conflict));
        }
        if fault == Some(CasFault::Pending) {
            return Ok(self.receipt(grant, Operation::RecordCas, digest, HubOutcome::Pending));
        }
        let next = (revision, envelope.to_vec());
        if book {
            self.live = Some(next);
        } else if directory {
            self.stats = Some(next);
        } else {
            self.history.insert(id, next);
        }
        if self.cut_after_write { return Err(Lost::Cut); }
        if fault == Some(CasFault::Malformed) { return Ok(vec![NULL]); }
        let request_digest = if fault == Some(CasFault::WrongRequest) { [0; 32] } else { digest };
        let identity = if fault == Some(CasFault::WrongDigest) { [0; 32] } else { sha256(envelope) };
        Ok(self.receipt(grant, Operation::RecordCas, request_digest, HubOutcome::Committed(identity)))
    }
}

struct Connection<'h> {
    hub: &'h mut Hub,
    contacted: bool,
    refuse_connect: bool,
    cut_after_calls: Option<usize>,
    calls: usize,
}
impl<'h> Connection<'h> {
    fn new(hub: &'h mut Hub) -> Self {
        Self { hub, contacted: false, refuse_connect: false, cut_after_calls: None, calls: 0 }
    }
}
impl Link for Connection<'_> {
    type Failure = Lost;
    fn post(&mut self, path: &str, body: &[u8], reply: &mut [u8]) -> core::result::Result<usize, Lost> {
        if self.refuse_connect {
            return Err(Lost::Cut);
        }
        self.contacted = true;
        self.calls += 1;
        if self.cut_after_calls.is_some_and(|limit| self.calls > limit) {
            return Err(Lost::Cut);
        }
        let answer = self.hub.answer(path, body)?;
        reply.get_mut(..answer.len()).expect("a reply that fits").copy_from_slice(&answer);
        Ok(answer.len())
    }
    fn status(failure: &Lost) -> Option<u16> {
        match failure {
            Lost::Status(status) | Lost::ClosingStatus(status) => Some(*status),
            Lost::Cut => None,
        }
    }
    fn contacted(&self) -> bool {
        self.contacted
    }
}

/// One reader: its card, and the credentials sealed for `hub`.
struct Newt {
    card: boot::Card,
    credentials: DeviceCredentials,
}

impl Newt {
    fn new(hub: &Hub, device: u8) -> Self {
        let secrets = DeviceSecrets {
            signing: Zeroizing::new([5; 32]),
            service: Zeroizing::new([6; 32]),
            wrap: Zeroizing::new([7; 32]),
        };
        let collection = hub.collection();
        // Sealed at genesis: any chain from it is trusted.
        let sealed = verified::Checkpoint { collection, head: collection, version: 0, epoch: 0 };
        let mut credentials = DeviceCredentials::new(
            "https://hub.example.com", Endpoint::Pin([8; 32]), [device; 16], [10; 16], secrets, sealed,
        )
        .unwrap();
        credentials.keys =
            Some(CollectionKeys { id: Zeroizing::new(ID_KEY), content: Zeroizing::new(CONTENT_KEY) });
        Self { card: boot::Card::new(), credentials }
    }
    fn owner(&self) -> Owner {
        Owner { collection: self.credentials.checkpoint.collection, digest: DIGEST }
    }

    /// One network boot's pass, as the firmware runs it.
    fn pass(&mut self, hub: &mut Hub, newest: Option<Newest>) -> Outcome<Lost> {
        let mut report = hub_one_book::PassReport::default();
        self.pass_reported(hub, newest, &mut || 0, &mut report)
    }

    fn pass_reported(
        &mut self,
        hub: &mut Hub,
        newest: Option<Newest>,
        clock: &mut dyn FnMut() -> u32,
        report: &mut hub_one_book::PassReport,
    ) -> Outcome<Lost> {
        self.pass_with_link(&mut Connection::new(hub), newest, clock, report)
    }

    fn pass_with_link(
        &mut self,
        link: &mut impl Link<Failure = Lost>,
        newest: Option<Newest>,
        clock: &mut dyn FnMut() -> u32,
        report: &mut hub_one_book::PassReport,
    ) -> Outcome<Lost> {
        let collection = self.credentials.checkpoint.collection;
        let credentials = &self.credentials;
        let mut card = hub_one_book::Card {
            native: &mut self.card.fat,
            facts: &mut self.card.facts,
            state: STATE,
            lost: card::close_lost,
            #[cfg(feature = "hub-adoption-bench")] after_rotation_sector: &mut || {},
        };
        let mut frame = vec![0xff; newt_core::frame::FRAME_BYTES];
        hub_loan::network(&mut frame, |room| {
            let mut ready = hub_one_book::ready(&mut card, &collection, &DIGEST, room).expect("ready");
            let mut entropy = NetworkEntropy::from_ready_source(Counter(0x40));
            hub_one_book::run_reported::<_, _, Issued, _>(
                link, &mut card, credentials, &DIGEST, newest, &mut ready, room, &mut entropy,
                clock, report, &mut None,
            )
        })
        .unwrap()
    }

    /// Save `parts` as the book's record, as a reading boot does.
    fn put(&mut self, parts: Parts<'static>) {
        let owner = self.owner();
        let mut file = hub_records::RecordFile::book(&mut self.card.fat, &mut self.card.facts, STATE, &DIGEST).unwrap();
        let (mut prefix, mut sector) = ([0; PREFIX], [0; SECTOR]);
        let base = match hub_book_state::read(&mut file, &WIRE, &owner, &mut prefix, &mut sector) {
            hub_book_state::Read::Empty(base) | hub_book_state::Read::Ours(_, base) => base,
            other => panic!("{other:?}"),
        };
        let state = BookState::new(owner, parts).unwrap();
        assert!(matches!(hub_book_state::save::<_, HubWire>(&mut file, base, &state, &mut sector), Saved::Saved(_)));
    }

    /// Power off: what a cold boot reads.
    fn boot(&mut self) {
        self.card.model.faults.clear();
        self.card.boot();
    }
    fn parts(&mut self) -> Parts<'static> {
        self.boot();
        let owner = self.owner();
        let mut file = hub_records::RecordFile::book(&mut self.card.fat, &mut self.card.facts, STATE, &DIGEST).unwrap();
        let prefix = Box::leak(Box::new([0; PREFIX]));
        match hub_book_state::read(&mut file, &WIRE, &owner, prefix, &mut [0; SECTOR]) {
            hub_book_state::Read::Ours(state, _) => *state.parts(),
            hub_book_state::Read::Empty(_) => Parts::EMPTY,
            other => panic!("{other:?}"),
        }
    }
    fn roster(&mut self) -> Roster {
        self.boot();
        let collection = self.credentials.checkpoint.collection;
        let mut file = hub_records::RecordFile::roster(&mut self.card.fat, &mut self.card.facts, STATE).unwrap();
        let mut work = Work { part: &mut [0; PART], sector: &mut [0; SECTOR] };
        match roster::read(&mut file, &WIRE, &collection, &mut work) {
            roster::Read::Roster(stored) => *stored.roster(),
            other => panic!("{other:?}"),
        }
    }
    /// Answer the waiting offer with Stay on the page at `here`, by the reading
    /// boot's rules, after a cold boot.
    fn stay(&mut self, here: Progress) {
        let Prompt::Ask(ask) = book(self.parts()).prompt(&WIRE, &settled(here), MODEL, None) else {
            panic!("no offer to answer")
        };
        let stayed = ask.stay(&settled(here)).expect("settled here");
        self.put(*stayed.parts());
    }
    /// Answer the waiting offer on the page at `here`: the whole book was
    /// searched and the place is not in it.
    fn missing(&mut self, here: Progress) {
        let Prompt::Ask(ask) = book(self.parts()).prompt(&WIRE, &settled(here), MODEL, None) else {
            panic!("no offer to answer")
        };
        let Go::Missing(declined) = ask.go(&settled(here), Lookup::Missing) else { panic!("not declined") };
        self.put(*declined.parts());
    }
    /// Reopen on the page at `here`, which the waiting offer names.
    fn already_there(&mut self, here: Progress) {
        let Prompt::AlreadyThere(there) = book(self.parts()).prompt(&WIRE, &settled(here), MODEL, None) else {
            panic!("not the offered place")
        };
        self.put(*there.parts());
    }
    /// Reopen on a shown page that holds the offered place inside it.
    fn already_on_page(&mut self, here: Progress, page: Page) {
        let Prompt::AlreadyThere(there) = book(self.parts()).prompt(&WIRE, &settled(here), MODEL, Some(&page)) else {
            panic!("not held by shown page")
        };
        self.put(*there.parts());
    }
    /// Sync pressed on the page at `here`, by the reading boot's rules: its
    /// place, if it is one to send.
    fn press(&mut self, here: Progress) {
        self.press_settled(settled(here));
    }
    fn press_settled(&mut self, here: Settled) {
        match book(self.parts()).press(&here, Some(passage(*here.record()).locator)) {
            Press::Save(change) => self.put(*change.parts()),
            Press::Ready(_) => {}
            Press::Refused(book) => panic!("refused: {:?}", book.parts()),
        }
    }
    /// A saved chain of `versions` over `hub`'s genesis, made up here: no Hub
    /// holds its heads.
    fn saved_chain(&mut self, hub: &Hub, versions: u64) {
        let collection = hub.collection();
        let mut heads = vec![collection];
        let mut newest = Vec::new();
        for version in 1..=versions {
            newest = Core::next(collection, *heads.last().unwrap(), 1, version).body();
            heads.push(sha256(&newest));
        }
        let mut file = hub_records::RecordFile::roster(&mut self.card.fat, &mut self.card.facts, STATE).unwrap();
        let mut work = Work { part: &mut [0; PART], sector: &mut [0; SECTOR] };
        for adopt in [false, true] {
            let roster::Read::Roster(stored) = roster::read(&mut file, &WIRE, &collection, &mut work) else { panic!() };
            let change = match adopt {
                false => roster::Change::begin(&WIRE, stored.roster(), &hub.genesis),
                true => roster::Change::adopt(&WIRE, stored.roster(), &heads[1..], &newest),
            };
            let saved = roster::save::<_, HubWire>(&mut file, &stored, &change.expect("a valid change"), work.sector);
            assert!(matches!(saved, Saved::Saved(_)), "{saved:?}");
        }
    }
    fn fail_syncs(&mut self) {
        self.card.model.faults.push(Fault::new(Op::Sync, 1, u32::MAX, Effect::Errno("EIO"), 0));
    }
}

const CURRENT: Outcome<Lost> = Outcome::Desk(newt_core::hub_desk::Turn::Done(Ended::Current));
/// How a pass without a newest record ends once the book itself is settled.
const UNSENT: Outcome<Lost> = Outcome::Desk(newt_core::hub_desk::Turn::Done(Ended::Unsent));
const WAITING_OLD: Outcome<Lost> = Outcome::Desk(newt_core::hub_desk::Turn::Done(Ended::WaitingOld));
const WAITING: Outcome<Lost> = Outcome::Desk(newt_core::hub_desk::Turn::Done(Ended::Waiting));

/// The live record's revision.
fn revision(hub: &Hub) -> Option<u32> {
    hub.live.as_ref().map(|(revision, _)| *revision)
}

/// The `n`th public point in `bytes`. A genesis's first is its authority's
/// signing key; in "first-add", the second is the joining device's.
fn point(bytes: &[u8], n: usize) -> [u8; 65] {
    let (at, _) = bytes.windows(3).enumerate().filter(|(_, form)| *form == [0x58, 0x41, 0x04]).nth(n).unwrap();
    bytes[at + 2..at + 67].try_into().unwrap()
}

/// The version and head the reader adopted.
fn adopted(roster: Roster) -> (u8, Hash, Role) {
    let Roster::Known(chain) = roster else { panic!("{roster:?}") };
    (chain.version(), *chain.head(), chain.role())
}

#[test]
fn a_genesis_after_an_adopted_head_is_refused() {
    let mut hub = Hub::new(&["first-add"]);
    let mut reader = Newt::new(&hub, 1);
    assert_eq!(reader.pass(&mut hub, None), UNSENT);
    let kept = adopted(reader.roster());
    assert_eq!(kept, (1, hub.heads()[1], Role::None));
    hub.genesis_with_suffix = true;
    assert_eq!(reader.pass(&mut hub, None), Outcome::Refused, "a suffix came with a genesis");
    assert_eq!(adopted(reader.roster()), kept);
}

#[test]
fn a_refused_suffix_asks_the_whole_chain_and_freezes_only_on_another_history() {
    // The same chain: nothing is proved, and nothing is saved.
    let mut hub = Hub::new(&["first-add"]);
    let mut reader = Newt::new(&hub, 1);
    assert_eq!(reader.pass(&mut hub, None), UNSENT);
    let kept = adopted(reader.roster());
    hub.suffix_status = Some(REFUSED);
    assert_eq!(reader.pass(&mut hub, None), Outcome::Refused, "the same chain proves nothing");
    assert_eq!(adopted(reader.roster()), kept);

    // Another version 1 from the same genesis: the Hub does not know the
    // saved head, and its whole chain differs there.
    let mut fork = Hub::new(&["first-alternative"]);
    assert_eq!(reader.pass(&mut fork, None), Outcome::Frozen, "another history");
    assert_eq!(adopted(reader.roster()), (kept.0, kept.1, Role::Frozen));
}

/// A successor is adopted only with the signature its authority issued for
/// it: tampered, made with another member's key, or issued for another body,
/// it is refused, and the roster stays where it was.
#[test]
fn a_successor_is_adopted_only_with_its_authoritys_signature() {
    let refused = |hub: &mut Hub, why: &str| {
        let mut reader = Newt::new(hub, 1);
        assert_eq!(reader.pass(hub, None), Outcome::Refused, "{why}");
        assert_eq!(adopted(reader.roster()).0, 0, "{why}: adopted");
    };
    let mut hub = Hub::new(&["first-add"]);
    assert_eq!(Newt::new(&hub, 1).pass(&mut hub, None), UNSENT, "the authority's signature");
    let last = hub.successors[0].len() - 1;
    hub.successors[0][last] ^= 1;
    refused(&mut hub, "a tampered signature");
    // Signed by the member that "first-add" adds, which is not the authority.
    let mut hub = Hub::new(&[]);
    hub.successors = vec![roster_form("wrong-signer")];
    Issued::issue(point(&roster_form("first-add"), 1), &hub.successors[0]);
    refused(&mut hub, "another member's key");
    // "first-add"'s signature, again, on another body of version 1.
    let mut hub = Hub::new(&["first-add"]);
    let signature = hub.successors[0][last - 63..].to_vec();
    hub.successors = vec![roster_form("first-alternative")];
    let end = hub.successors[0].len() - 64;
    hub.successors[0][end..].copy_from_slice(&signature);
    refused(&mut hub, "a replayed signature");
}

/// Only the Hub's refusal of the saved head asks the whole chain. A failed
/// challenge or a busy Hub says nothing of that head, and ends the pass.
#[test]
fn only_a_refused_suffix_asks_the_whole_chain() {
    let mut hub = Hub::new(&["first-add"]);
    let mut reader = Newt::new(&hub, 1);
    assert_eq!(reader.pass(&mut hub, None), UNSENT);
    let kept = adopted(reader.roster());
    let mut asked = |hub: &mut Hub, challenge, suffix| {
        (hub.challenge_status, hub.suffix_status) = (challenge, suffix);
        hub.sent.clear();
        let outcome = reader.pass(hub, None);
        (outcome, hub.sent(CHALLENGE), hub.sent(ROSTER_READ))
    };
    assert_eq!(asked(&mut hub, Some(REFUSED), None), (Outcome::UnknownNewt, 1, 0),
        "a failed challenge asked the whole chain");
    assert_eq!(asked(&mut hub, None, Some(503)), (Outcome::Link(Lost::Status(503)), 1, 1),
        "a busy Hub asked the whole chain");
    assert_eq!(asked(&mut hub, None, Some(REFUSED)), (Outcome::Refused, 2, 2), "the whole chain, once");
    assert_eq!(adopted(reader.roster()), kept);
}

/// A suffix that does not start at the saved head asks the whole chain once,
/// as a refused one does.
#[test]
fn a_wrong_parent_suffix_asks_the_whole_chain_once() {
    let mut hub = Hub::new(&[]);
    let mut reader = Newt::new(&hub, 1);
    assert_eq!(reader.pass(&mut hub, None), UNSENT);
    let kept = adopted(reader.roster());
    assert_eq!(kept.0, 0);
    hub.serve(&["wrong-parent"]);
    hub.sent.clear();
    assert_eq!(reader.pass(&mut hub, None), Outcome::Refused);
    assert_eq!(hub.sent(ROSTER_READ), 2, "the wrong parent did not ask the whole chain once");
    assert_eq!(adopted(reader.roster()), kept);
}

/// A pass that starts from genesis has read the whole chain: a successor of
/// another parent, or without its authority's signature, is refused there,
/// and the chain is not asked again.
#[test]
fn a_whole_chain_read_is_not_asked_again() {
    let mut hub = Hub::new(&["wrong-parent"]);
    assert_eq!(Newt::new(&hub, 1).pass(&mut hub, None), Outcome::Refused, "another parent");
    assert_eq!(hub.sent(ROSTER_READ), 1, "another parent: roster reads");
    let mut hub = Hub::new(&["first-add"]);
    let last = hub.successors[0].len() - 1;
    hub.successors[0][last] ^= 1;
    assert_eq!(Newt::new(&hub, 1).pass(&mut hub, None), Outcome::Refused, "a tampered signature");
    assert_eq!(hub.sent(ROSTER_READ), 1, "a tampered signature: roster reads");
}

/// The whole chain is checked against at most ten saved versions. Past that
/// a refused suffix fails closed, and the chain is not asked.
#[test]
fn the_whole_chain_is_asked_only_up_to_ten_saved_versions() {
    for (versions, outcome, reads) in [(10, Outcome::Frozen, 2), (11, Outcome::Refused, 1)] {
        let mut hub = Hub::new(&["first-add"]);
        let mut reader = Newt::new(&hub, 1);
        reader.saved_chain(&hub, versions);
        assert_eq!(reader.pass(&mut hub, None), outcome, "{versions} saved versions");
        assert_eq!(hub.sent(ROSTER_READ), reads, "{versions} saved versions: roster reads");
    }
}

#[test]
fn a_roster_save_that_may_be_on_the_card_is_unconfirmed() {
    let mut hub = Hub::new(&["first-add"]);
    let mut reader = Newt::new(&hub, 1);
    reader.fail_syncs();
    assert_eq!(reader.pass(&mut hub, None), Outcome::Unconfirmed, "an unsynced save");

    // A freeze that did not sync is not Frozen.
    let mut reader = Newt::new(&hub, 1);
    assert_eq!(reader.pass(&mut hub, None), UNSENT);
    let mut fork = Hub::new(&["first-alternative"]);
    reader.fail_syncs();
    assert_eq!(reader.pass(&mut fork, None), Outcome::Unconfirmed, "a freeze that did not sync");
}

/// B moves and syncs; the Hub takes the write, and power goes before its
/// reply. B's card still holds the upload, B's next pass settles it without
/// a second write, and A is offered exactly B's place.
#[test]
fn a_write_whose_reply_was_lost_is_settled_and_offered_as_written() {
    let mut hub = Hub::new(&["first-add"]);
    let (mut a, mut b) = (Newt::new(&hub, 1), Newt::new(&hub, 2));
    b.put(Parts { passage: Some(passage(at(10))), ..Parts::EMPTY });
    hub.cut_after_write = true;
    let cut = b.pass(&mut hub, newest(at(10)));
    // Every write asked for counts, not only one the Hub applied.
    assert_eq!(hub.sent(RECORD_CAS), 1, "the upload was sent again");
    assert_eq!(cut, Outcome::Link(Lost::Cut));
    let (_, live) = hub.live.clone().expect("the Hub took the write");

    let parts = b.parts();
    let Pending::Upload(upload) = parts.pending else { panic!("{parts:?}") };
    assert_eq!(parts.passage, None, "the passage became the upload");
    assert_eq!((upload.record, upload.writer, upload.locator), (at(10), [2; 16], place_at(10)));
    assert_eq!(upload.envelope.bytes(), live, "the upload is what the Hub holds");

    hub.cut_after_write = false;
    assert_eq!(b.pass(&mut hub, newest(at(10))), CURRENT, "the live upload settles");
    assert_eq!(hub.sent(RECORD_CAS), 1, "the live upload was sent again");
    let parts = b.parts();
    assert_eq!((parts.pending, parts.mark), (Pending::None, Some(Mark { record: at(10), owed: false })));

    assert_eq!(a.pass(&mut hub, None), WAITING);
    let parts = a.parts();
    let Pending::Offer(offer) = parts.pending else { panic!("{parts:?}") };
    assert_eq!(offer.locator, place_at(10), "A is offered B's place");
    assert_eq!((offer.version.revision.get(), offer.version.digest), (1, sha256(&live)));
    assert_eq!(parts.observed, Some(offer.version));
}

/// A Stay answers the live record for good: a cold reopen, and a reader who
/// then goes back before the place they kept, are not asked again. Only a
/// newer record asks, once.
#[test]
fn a_stay_is_not_asked_again_until_a_newer_record() {
    let mut hub = Hub::new(&["first-add"]);
    let (mut a, mut b) = (Newt::new(&hub, 1), Newt::new(&hub, 2));
    b.press(at(10));
    assert_eq!(b.pass(&mut hub, newest(at(10))), CURRENT);
    assert_eq!(a.pass(&mut hub, newest(at(30))), WAITING);
    a.stay(at(30));
    assert_eq!(a.pass(&mut hub, newest(at(30))), UNSENT, "a cold reopen after Stay: no press sends the kept place yet");
    assert_eq!(a.parts().pending, Pending::None);

    // Back before the kept place, and Sync: that place is sent, not asked about.
    let back = Progress { sequence: at(30).sequence + 1, ..at(20) };
    a.press(back);
    assert_eq!(a.pass(&mut hub, newest(back)), CURRENT, "asked again after going back");
    assert_eq!(a.parts().pending, Pending::None);
    assert_eq!(hub.live.as_ref().map(|(revision, _)| *revision), Some(2), "the place A went back to is sent");

    // B answers that, moves on and sends: one new record, asked about once.
    assert_eq!(b.pass(&mut hub, newest(at(10))), WAITING);
    b.stay(at(40));
    b.press(at(40));
    assert_eq!(b.pass(&mut hub, newest(at(40))), CURRENT);
    assert_eq!(a.pass(&mut hub, newest(back)), WAITING, "a newer record");
    let Pending::Offer(offer) = a.parts().pending else { panic!("no offer") };
    assert_eq!((offer.version.revision.get(), offer.locator), (3, place_at(40)));
    a.stay(back);
    assert_eq!(a.pass(&mut hub, newest(back)), CURRENT);
    assert_eq!(a.parts().pending, Pending::None, "the newer record is asked about once");
}

/// A Stay owes the kept place, and Sync sends only that record or a later
/// one. A reading record older than the kept one, as after a lost save, is
/// never sent, even when the reader answers again.
#[test]
fn an_older_reading_record_is_never_sent_over_a_stay() {
    let mut hub = Hub::new(&["first-add"]);
    let (mut a, mut b) = (Newt::new(&hub, 1), Newt::new(&hub, 2));
    a.press(at(10));
    assert_eq!(a.pass(&mut hub, newest(at(10))), CURRENT);
    b.press(at(30));
    assert_eq!(b.pass(&mut hub, newest(at(30))), WAITING);
    b.stay(at(30));
    assert!(b.parts().mark.is_some_and(|mark| mark.owed), "the kept place is owed");

    let older = Progress { sequence: at(30).sequence - 1, ..at(20) };
    let live = hub.live.clone();
    b.press(older);
    let offered = b.pass(&mut hub, newest(older));
    assert_eq!(hub.live, live, "the older record was sent");
    assert_eq!(offered, WAITING, "the live record is offered again");
    b.stay(older);
    b.press(older);
    assert_eq!(b.pass(&mut hub, newest(older)), CURRENT);
    assert_eq!(hub.live, live, "the older record was sent after the answer");
}

/// A place this reader cannot find is declined, and the decline owes
/// nothing: the other reader's record stays the Hub's on every later Sync.
#[test]
fn a_place_this_reader_cannot_find_is_never_written_over() {
    let mut hub = Hub::new(&["first-add"]);
    let (mut a, mut b) = (Newt::new(&hub, 1), Newt::new(&hub, 2));
    b.press(at(10));
    assert_eq!(b.pass(&mut hub, newest(at(10))), CURRENT);
    a.press(at(40));
    assert_eq!(a.pass(&mut hub, newest(at(40))), WAITING);
    a.stay(at(40));
    a.press(at(40));
    assert_eq!(a.pass(&mut hub, newest(at(40))), CURRENT);
    let live = hub.live.clone();
    assert_eq!(revision(&hub), Some(2), "A's place is the Hub's");

    assert_eq!(b.pass(&mut hub, newest(at(10))), WAITING);
    b.missing(at(10));
    for _ in 0..3 {
        b.press(at(10));
        assert_eq!(b.pass(&mut hub, newest(at(10))), CURRENT);
    }
    assert_eq!(hub.live, live, "B's place was written over A's");
}

/// Two readers who both keep their own place, and read nothing, are each
/// asked once. Then Sync is quiet.
#[test]
fn two_readers_who_both_stay_are_each_asked_once() {
    let mut hub = Hub::new(&["first-add"]);
    let (mut a, mut b) = (Newt::new(&hub, 1), Newt::new(&hub, 2));
    a.press(at(10));
    assert_eq!(a.pass(&mut hub, newest(at(10))), CURRENT);
    let (mut asked_a, mut asked_b) = (0, 0);
    for _ in 0..4 {
        for (newt, here, asked) in [(&mut b, at(30), &mut asked_b), (&mut a, at(10), &mut asked_a)] {
            newt.press(here);
            if newt.pass(&mut hub, newest(here)) == WAITING {
                *asked += 1;
                newt.stay(here);
            }
        }
    }
    assert_eq!((asked_a, asked_b), (1, 1), "asks of A and B");
    assert_eq!(revision(&hub), Some(2), "only B's kept place was sent");
}

/// Going back is reading too: Sync sends the earlier place, and does not
/// offer the reader its own last one.
#[test]
fn a_reader_who_goes_back_sends_the_earlier_place() {
    let mut hub = Hub::new(&["first-add"]);
    let mut a = Newt::new(&hub, 1);
    a.press(at(30));
    assert_eq!(a.pass(&mut hub, newest(at(30))), CURRENT);
    let back = Progress { sequence: at(30).sequence + 1, ..at(20) };
    a.press(back);
    assert_eq!(a.pass(&mut hub, newest(back)), CURRENT, "offered its own last place");
    assert_eq!(revision(&hub), Some(2), "the earlier place was not sent");
    assert_eq!(a.parts().mark, Some(Mark { record: back, owed: false }));
}

/// A jump through Contents moves the reader as reading does: Sync sends the
/// new place though no page was turned.
#[test]
fn a_jump_with_no_page_read_is_sent() {
    let mut hub = Hub::new(&["first-add"]);
    let (mut a, mut b) = (Newt::new(&hub, 1), Newt::new(&hub, 2));
    a.press(at(10));
    assert_eq!(a.pass(&mut hub, newest(at(10))), CURRENT);
    let opened = Progress { forward_pages: 0, ..at(10) };
    assert_eq!(b.pass(&mut hub, newest(opened)), WAITING);
    b.already_there(opened);
    let chapter = progress::Locator { spine: 4, character: 0 };
    let jumped = Progress { sequence: opened.sequence + 1, locator: chapter, ..opened };
    b.press(jumped);
    assert_eq!(b.pass(&mut hub, newest(jumped)), CURRENT);
    assert_eq!(revision(&hub), Some(2), "the jump was not sent");
    assert_eq!(b.parts().mark, Some(Mark { record: jumped, owed: false }));
}

/// Every Hub outcome maps to an honest user-facing result: success only when
/// `Done(Ended::Current)` held with confirmed saves, `Unreachable` only when
/// nothing could have reached the Hub, `SyncUnconfirmed` when the Hub was
/// reached or a state-changing request was sent without confirmation, Absent
/// named separately, and unconfirmed local saves kept distinct.
#[test]
fn classify_outcome_maps_every_result_including_absent_and_unconfirmed_save() {
    use newt_core::hub_desk::Turn;
    use newt_core::hub_pass::Ended;
    use newt_core::hub_rules::Verdict;
    use newt_core::hub_slots::Saved;
    use newt_core::update_mode_request::HubSyncResult as R;
    use newt_native_storage::hub_one_book::{self, Outcome, PassReport};
    fn classify_outcome<F>(outcome: Option<&Outcome<F>>, sent: bool, contacted: bool) -> R {
        hub_one_book::classify_outcome(outcome, &PassReport { sent, contacted, ..PassReport::default() })
    }

    // A no-op Sync is as complete as one that sent something, and an
    // unfinished history is named in both.
    for sent in [false, true] {
        for (outcome, history, result) in [
            (&CURRENT, true, R::Synced),
            (&CURRENT, false, R::HistoryUnconfirmed),
            (&UNSENT, true, R::PlaceUnconfirmed),
            (&UNSENT, false, R::SyncUnconfirmed),
            (&WAITING, true, R::OfferWaiting),
            (&WAITING, false, R::OfferHistoryUnconfirmed),
            (&WAITING_OLD, true, R::OldOfferWaiting),
            (&WAITING_OLD, false, R::OldOfferHistoryUnconfirmed),
        ] {
            let report = PassReport { sent, contacted: true, history, ..PassReport::default() };
            assert_eq!(hub_one_book::classify_outcome(Some(outcome), &report), result, "sent: {sent}, history: {history}");
        }
    }
    assert_eq!(
        classify_outcome::<Lost>(Some(&Outcome::Desk(Turn::Done(Ended::Stopped(Verdict::Absent)))), false, true),
        R::Absent,
    );
    for other_stop in [Verdict::Conflict, Verdict::Regression] {
        assert_eq!(
            classify_outcome::<Lost>(Some(&Outcome::Desk(Turn::Done(Ended::Stopped(other_stop)))), false, true),
            R::Stopped,
        );
    }
    assert_eq!(
        classify_outcome::<Lost>(Some(&Outcome::Desk(Turn::Done(Ended::Unconfirmed))), true, true),
        R::SyncUnconfirmed,
        "an unconfirmed upload on the Hub must report SyncUnconfirmed, not Unreachable",
    );
    assert_eq!(
        classify_outcome::<Lost>(Some(&Outcome::Desk(Turn::Unsaved(Saved::Unconfirmed))), true, true),
        R::SaveUnconfirmed,
        "an unconfirmed book save must report SaveUnconfirmed",
    );
    assert_eq!(
        classify_outcome::<Lost>(Some(&Outcome::Unconfirmed), true, true),
        R::SaveUnconfirmed,
        "an unconfirmed roster save must report SaveUnconfirmed",
    );
    assert_eq!(
        classify_outcome::<Lost>(Some(&Outcome::CardLost), true, true),
        R::SaveUnconfirmed,
        "a lost card close must report SaveUnconfirmed, never success",
    );
    assert_eq!(
        classify_outcome::<Lost>(Some(&Outcome::Desk(Turn::Unsaved(Saved::NotSaved))), false, true),
        R::Stopped,
    );
    assert_eq!(classify_outcome::<Lost>(Some(&Outcome::UnknownNewt), false, true), R::UnknownNewt);
    assert_eq!(classify_outcome::<Lost>(Some(&Outcome::UnknownNewt), true, true), R::SyncUnconfirmed);
    // Unreachable only when nothing could have reached the Hub.
    assert_eq!(classify_outcome::<Lost>(None, false, false), R::Unreachable);
    assert_eq!(classify_outcome(Some(&Outcome::Link(Lost::Cut)), false, false), R::Unreachable);
    // Link failure after any request was offered -> SyncUnconfirmed (never Unreachable).
    assert_eq!(classify_outcome(Some(&Outcome::Link(Lost::Cut)), false, true), R::SyncUnconfirmed);
    assert_eq!(classify_outcome(Some(&Outcome::Link(Lost::Cut)), true, true), R::SyncUnconfirmed);
    assert_eq!(classify_outcome(Some(&Outcome::Link(Lost::Status(503))), false, true), R::SyncUnconfirmed);
    assert_eq!(classify_outcome::<Lost>(Some(&Outcome::Turns), true, true), R::SyncUnconfirmed);
    assert_eq!(classify_outcome::<Lost>(Some(&Outcome::Unavailable), false, true), R::SyncUnconfirmed);
    assert_eq!(classify_outcome::<Lost>(Some(&Outcome::Unavailable), false, false), R::CouldNotStart);
    assert_eq!(classify_outcome::<Lost>(Some(&Outcome::Refused), true, true), R::SyncUnconfirmed);
    assert_eq!(classify_outcome::<Lost>(Some(&Outcome::Refused), false, true), R::Stopped);
    assert_eq!(classify_outcome::<Lost>(Some(&Outcome::Frozen), false, true), R::Stopped);

    // End-to-end: pre-connect failure -> contacted=false -> Unreachable.
    let mut hub = Hub::new(&["first-add"]);
    let mut a = Newt::new(&hub, 1);
    a.press(at(10));
    let mut pre = Connection::new(&mut hub);
    pre.refuse_connect = true;
    let mut pre_report = PassReport::default();
    let pre_out = a.pass_with_link(&mut pre, newest(at(10)), &mut || 0, &mut pre_report);
    assert_eq!(pre_out, Outcome::Link(Lost::Cut));
    assert!(!pre_report.contacted && !pre_report.sent);
    assert_eq!(hub_one_book::classify_outcome(Some(&pre_out), &pre_report), R::Unreachable);

    // End-to-end: first calls finish, then a later call stalls/cuts while a
    // place waits -> contacted=true -> SyncUnconfirmed (the device case).
    let mut mid = Connection::new(&mut hub);
    mid.cut_after_calls = Some(2); // challenge + roster/read succeed, next call cuts
    let mut mid_report = PassReport::default();
    let mid_out = a.pass_with_link(&mut mid, newest(at(10)), &mut || 0, &mut mid_report);
    assert_eq!(mid_out, Outcome::Link(Lost::Cut));
    assert!(mid_report.contacted);
    assert_eq!(hub_one_book::classify_outcome(Some(&mid_out), &mid_report), R::SyncUnconfirmed);

    // End-to-end: CAS sent and link cuts before reply -> sent=true, contacted=true -> SyncUnconfirmed.
    hub.cut_after_write = true;
    let mut cas_report = PassReport::default();
    let cas_out = a.pass_reported(&mut hub, newest(at(10)), &mut || 0, &mut cas_report);
    hub.cut_after_write = false;
    assert_eq!(cas_out, Outcome::Link(Lost::Cut));
    assert!(cas_report.sent && cas_report.contacted);
    assert_eq!(hub_one_book::classify_outcome(Some(&cas_out), &cas_report), R::SyncUnconfirmed);

    // End-to-end the report records timestamps. This Hub keeps no history.
    let mut hub2 = Hub::new(&["first-add"]);
    let mut c = Newt::new(&hub2, 1);
    c.press(at(10));
    let mut now_ms = 100u32;
    let mut report = PassReport::default();
    let outcome = c.pass_reported(&mut hub2, newest(at(10)), &mut || {
        now_ms += 10;
        now_ms
    }, &mut report);
    assert_eq!(outcome, CURRENT);
    assert!(report.sent && report.contacted);
    assert!(report.call_done_ms.is_some() && report.card_save_done_ms.is_some());
    assert_eq!(hub_one_book::classify_outcome(Some(&outcome), &report), R::HistoryUnconfirmed);

    // A second pass at the same place sends nothing and says the same.
    let mut report2 = PassReport::default();
    let outcome2 = c.pass_reported(&mut hub2, newest(at(10)), &mut || {
        now_ms += 10;
        now_ms
    }, &mut report2);
    assert_eq!(outcome2, CURRENT);
    assert!(!report2.sent && report2.contacted);
    assert_eq!(hub_one_book::classify_outcome(Some(&outcome2), &report2), R::HistoryUnconfirmed);

    // Hub reset clears the book record -> Absent.
    hub2.live = None;
    let mut report3 = PassReport::default();
    let outcome3 = c.pass_reported(&mut hub2, newest(at(10)), &mut || {
        now_ms += 10;
        now_ms
    }, &mut report3);
    assert_eq!(hub_one_book::classify_outcome(Some(&outcome3), &report3), R::Absent);
}

/// Suppress the interaction, not the information: when B silently retires A's
/// offer because B's shown page holds A's place, observed is recorded just like
/// a landed Go, a later Sync does not re-offer or overwrite A's place, a newer
/// remote place from A is still offered, and a newer local move by B is sent.
#[test]
fn retiring_an_offer_held_by_the_shown_page_keeps_sync_state_and_newer_places() {
    let mut hub = Hub::new(&["first-add"]);
    let (mut a, mut b) = (Newt::new(&hub, 1), Newt::new(&hub, 2));
    // A sends character 50 (e.g. landscape page start).
    a.press(at(50));
    assert_eq!(a.pass(&mut hub, newest(at(50))), CURRENT);
    let rev1 = hub.live.clone();
    assert_eq!(revision(&hub), Some(1));

    // B is on portrait page [40, 90), which already holds 50.
    let b_here = at(40);
    assert_eq!(b.pass(&mut hub, newest(b_here)), WAITING);
    let shown = Page {
        start: progress::Locator { spine: 3, character: 40 },
        end: Some(progress::Locator { spine: 3, character: 90 }),
    };
    b.already_on_page(b_here, shown);
    let retired = b.parts();
    assert!(retired.observed.is_some_and(|v| v.revision.get() == 1), "received version recorded");
    assert_eq!(retired.mark, Some(Mark { record: b_here, owed: false }), "mark matches landed Go");
    assert_eq!(retired.pending, Pending::None);

    // A later Sync on B neither re-offers 50 nor overwrites A's record on Hub.
    b.press(b_here);
    assert_eq!(b.pass(&mut hub, newest(b_here)), CURRENT);
    assert_eq!(b.parts().pending, Pending::None, "must not re-offer the same place");
    assert_eq!(hub.live, rev1, "must not overwrite A's place on the Hub");

    // A advances to a newer remote place -> B is offered it (not suppressed).
    let a_later = Progress { sequence: at(50).sequence + 1, ..at(200) };
    a.press(a_later);
    assert_eq!(a.pass(&mut hub, newest(a_later)), CURRENT);
    assert_eq!(revision(&hub), Some(2));
    assert_eq!(b.pass(&mut hub, newest(b_here)), WAITING, "newer remote place is offered");

    // Retire rev 2 on a page holding 200, then B moves locally -> B's newer local
    // place is sent cleanly without being blocked.
    let b_at_180 = Progress { sequence: b_here.sequence + 1, ..at(180) };
    let shown2 = Page {
        start: progress::Locator { spine: 3, character: 180 },
        end: Some(progress::Locator { spine: 3, character: 240 }),
    };
    b.already_on_page(b_at_180, shown2);
    let b_moved = Progress { sequence: b_at_180.sequence + 1, ..at(300) };
    b.press(b_moved);
    assert_eq!(b.pass(&mut hub, newest(b_moved)), CURRENT);
    assert_eq!(revision(&hub), Some(3), "newer local place was sent");
}

fn apply_roster<'c, N: newt_native_storage::Native>(
    file: &mut hub_records::RecordFile<'_, N>,
    collection: &Hash,
    work: &mut Work<'_>,
    make: impl FnOnce(&Roster) -> Option<roster::Change<'c>>,
) {
    let roster::Read::Roster(stored) = roster::read(file, &WIRE, collection, work) else { panic!() };
    let change = make(stored.roster()).expect("valid roster change");
    assert!(matches!(roster::save::<_, HubWire>(file, &stored, &change, work.sector), Saved::Saved(_)));
}

/// Helper: put `reader` at `before` adopted, then stage and adopt `kept_name`
/// with `wrap_names` so `reader` holds `Role::Kept` for `kept_name` (as after
/// a forged Committed(S1) receipt or echoed S1 while the Hub stayed behind).
fn stage_and_keep(reader: &mut Newt, hub: &Hub, before: &[&str], kept_name: &str, wrap_names: &[&str]) -> Vec<u8> {
    let collection = hub.collection();
    let mut file = hub_records::RecordFile::roster(&mut reader.card.fat, &mut reader.card.facts, STATE).unwrap();
    let mut work = Work { part: &mut [0; PART], sector: &mut [0; SECTOR] };
    apply_roster(&mut file, &collection, &mut work, |from| roster::Change::begin(&WIRE, from, &hub.genesis));
    for name in before {
        let signed = roster_form(name);
        Issued::issue(point(&hub.genesis, 0), &signed);
        let body = WIRE.successor(&signed).unwrap();
        let head = [sha256(body)];
        apply_roster(&mut file, &collection, &mut work, |from| roster::Change::adopt(&WIRE, from, &head, body));
    }
    let signed = roster_form(kept_name);
    Issued::issue(point(&hub.genesis, 0), &signed);
    let wraps: Vec<Vec<u8>> = wrap_names.iter().map(|name| roster_form(name)).collect();
    let wrap_slices: Vec<&[u8]> = wraps.iter().map(Vec::as_slice).collect();
    apply_roster(&mut file, &collection, &mut work, |from| roster::Change::stage(&WIRE, from, &signed, &wrap_slices));
    let body = WIRE.successor(&signed).unwrap();
    let head = [sha256(body)];
    apply_roster(&mut file, &collection, &mut work, |from| roster::Change::adopt(&WIRE, from, &head, body));
    signed
}

/// R3: after a forged Committed(S1) or echoed S1 leaves main at S1 (Role::Kept)
/// while the Hub is still at v (one behind), the next sync pass re-sends the
/// exact signed S1 with its wraps without re-signing. An unsigned Committed
/// receipt never drops Role::Kept (even if an edge forges Committed on the
/// resend too): a later honest pass still lands S1, subsequent passes do not
/// resend once Hub is at S1, and a later verified successor supersedes Kept.
#[test]
fn r3_kept_successor_is_resent_until_hub_advances_and_survives_forged_receipt() {
    let mut hub = Hub::new(&[]);
    let mut main = Newt::new(&hub, 1);
    main.credentials.device = WIRE.authority(&hub.genesis).unwrap();
    let s1 = stage_and_keep(&mut main, &hub, &[], "first-add", &["first-wrap"]);
    assert_eq!(adopted(main.roster()).2, Role::Kept, "adopting staged S1 keeps wraps");

    // 1. If the resend commit fails transiently, the kept copy stays.
    hub.commit_status = Some(503);
    assert_eq!(main.pass(&mut hub, None), Outcome::Link(Lost::Status(503)));
    assert_eq!(hub.sent(ROSTER_COMMIT), 1);
    assert_eq!(adopted(main.roster()).2, Role::Kept, "failed commit must not drop kept copy");
    assert!(hub.successors.is_empty());

    // 2. Two-pass active edge: the edge forges Committed(S1) on the resend too,
    //    leaving the Hub at v=0. Main MUST keep Role::Kept so a later honest pass recovers.
    hub.commit_status = None;
    hub.forge_commit_receipt = true;
    hub.commits.clear();
    assert_eq!(main.pass(&mut hub, None), UNSENT);
    assert_eq!(hub.commits.len(), 1, "expected resend commit attempt");
    assert!(hub.successors.is_empty(), "Hub stayed at v=0 under forged resend receipt");
    assert_eq!(adopted(main.roster()).2, Role::Kept, "unsigned Committed receipt must not drop Role::Kept");

    // 3. Honest pass: Hub is still at v=0, so main resends exact S1 + wrap,
    //    Hub reaches S1, and book sync finishes in the same pass.
    hub.forge_commit_receipt = false;
    hub.commits.clear();
    main.press(at(10));
    assert_eq!(main.pass(&mut hub, newest(at(10))), CURRENT, "sync must resume after resending S1");
    assert_eq!(hub.commits.len(), 1, "expected exactly one resend commit");
    assert_eq!(hub.successors, vec![s1], "Hub must hold the exact original signed S1");
    assert_eq!(adopted(main.roster()), (1, hub.heads()[1], Role::Kept), "Role::Kept stays until superseded");
    assert_eq!(revision(&hub), Some(1), "book sync succeeded on the healed Hub");

    // 4. Next pass sees Hub already at S1: must not resend again.
    hub.commits.clear();
    assert_eq!(main.pass(&mut hub, newest(at(10))), CURRENT);
    assert!(hub.commits.is_empty(), "must not resend once Hub holds S1");
    assert_eq!(adopted(main.roster()).2, Role::Kept);

    // 5. Adopting a newer verified successor (v=2) supersedes Role::Kept and clears pieces.
    hub.serve(&["first-add", "transfer"]);
    assert_eq!(main.pass(&mut hub, newest(at(10))), CURRENT);
    assert_eq!(adopted(main.roster()), (2, hub.heads()[2], Role::None), "later adopt clears Role::Kept");
    let collection = hub.collection();
    let mut file = hub_records::RecordFile::roster(&mut main.card.fat, &mut main.card.facts, STATE).unwrap();
    let mut work = Work { part: &mut [0; PART], sector: &mut [0; SECTOR] };
    let roster::Read::Roster(stored) = roster::read(&mut file, &WIRE, &collection, &mut work) else { panic!() };
    assert_eq!(roster::piece::<_, HubWire>(&mut file, &stored, roster::Piece::Staged, &mut work), None);
    assert_eq!(roster::piece::<_, HubWire>(&mut file, &stored, roster::Piece::Wrap(0), &mut work), None);

    // 6. Also works for a 2-wrap hand-over (kind 3) at v+1 -> v+2.
    let mut hub2 = Hub::new(&["first-add"]);
    let mut main2 = Newt::new(&hub2, 1);
    main2.credentials.device = WIRE.authority(&hub2.genesis).unwrap();
    let s2 = stage_and_keep(&mut main2, &hub2, &["first-add"], "transfer", &["transfer-wrap-a", "transfer-wrap-z"]);
    assert_eq!(adopted(main2.roster()).2, Role::Kept);
    assert_eq!(main2.pass(&mut hub2, None), UNSENT, "2-wrap handover resend must succeed");
    assert_eq!(hub2.successors.len(), 2);
    assert_eq!(hub2.successors[1], s2);
    assert_eq!(adopted(main2.roster()), (2, hub2.heads()[2], Role::Kept));
    hub2.commits.clear();
    assert_eq!(main2.pass(&mut hub2, None), UNSENT);
    assert!(hub2.commits.is_empty(), "2-wrap handover must not resend once Hub holds S2");
}

/// R3 boundaries: main never re-sends when the Hub is two behind, when the head
/// is not main's own (or this device is not the parent authority), or after Forget.
#[test]
fn r3_never_resends_when_two_behind_not_authority_or_after_forget() {
    // 1. Hub is two behind (Hub at v=0, main at v=2 with Role::Kept for v=2).
    let mut hub_two_behind = Hub::new(&[]);
    let mut main = Newt::new(&hub_two_behind, 1);
    main.credentials.device = WIRE.authority(&hub_two_behind.genesis).unwrap();
    stage_and_keep(&mut main, &hub_two_behind, &["first-add"], "transfer", &["transfer-wrap-a", "transfer-wrap-z"]);
    assert_eq!(adopted(main.roster()).0, 2);
    main.card.model.trace.clear();
    assert_eq!(main.pass(&mut hub_two_behind, None), Outcome::Refused, "two behind must refuse");
    assert_eq!(hub_two_behind.sent(ROSTER_COMMIT), 0, "two behind must never resend");
    let nhr_opens = main.card.model.trace.iter()
        .filter(|line| line.contains("newt-hub.nhr") && line.contains("open"))
        .count();
    assert_eq!(nhr_opens, 1, "two behind must stop before reading kept pieces");
    assert_eq!(adopted(main.roster()).2, Role::Kept, "refusal leaves kept copy intact");

    // 2. A head this device did not sign (Role::None on main, Hub 1 behind).
    let mut hub_one_behind = Hub::new(&[]);
    let mut member = Newt::new(&hub_one_behind, 2);
    // Member adopted first-add from a Hub without staging it (Role::None).
    let mut hub_with_add = Hub::new(&["first-add"]);
    assert_eq!(member.pass(&mut hub_with_add, None), UNSENT);
    assert_eq!(adopted(member.roster()).2, Role::None);
    assert_eq!(member.pass(&mut hub_one_behind, None), Outcome::Refused, "non-kept head must refuse");
    assert_eq!(hub_one_behind.sent(ROSTER_COMMIT), 0, "non-kept head must never resend");

    // 3. Even if a non-authority device somehow held Role::Kept, authority mismatch refuses.
    let mut hub_other = Hub::new(&[]);
    let mut non_auth = Newt::new(&hub_other, 2);
    assert_ne!(non_auth.credentials.device, WIRE.authority(&hub_other.genesis).unwrap());
    stage_and_keep(&mut non_auth, &hub_other, &[], "first-add", &["first-wrap"]);
    assert_eq!(non_auth.pass(&mut hub_other, None), Outcome::Refused, "non-authority must refuse");
    assert_eq!(hub_other.sent(ROSTER_COMMIT), 0, "non-authority must never resend");

    // 4. After Forget, the roster is empty and nothing is ever re-sent.
    let mut hub_forgot = Hub::new(&[]);
    let mut forgot = Newt::new(&hub_forgot, 1);
    forgot.credentials.device = WIRE.authority(&hub_forgot.genesis).unwrap();
    stage_and_keep(&mut forgot, &hub_forgot, &[], "first-add", &["first-wrap"]);
    assert_eq!(adopted(forgot.roster()).2, Role::Kept);
    {
        let collection = hub_forgot.collection();
        let mut file = hub_records::RecordFile::roster(&mut forgot.card.fat, &mut forgot.card.facts, STATE).unwrap();
        let mut work = Work { part: &mut [0; PART], sector: &mut [0; SECTOR] };
        let roster::Read::Roster(stored) = roster::read(&mut file, &WIRE, &collection, &mut work) else { panic!() };
        assert_eq!(roster::forget::<_, HubWire>(&mut file, &roster::Forget::Stored(stored), work.sector), Saved::Saved(()));
    }
    assert_eq!(forgot.roster(), Roster::Empty, "Forget clears kept roster");
    assert_eq!(forgot.pass(&mut hub_forgot, None), UNSENT, "post-Forget starts clean from genesis");
    assert_eq!(hub_forgot.sent(ROSTER_COMMIT), 0, "post-Forget must never resend");
    assert!(hub_forgot.successors.is_empty());
}

#[path = "removal.rs"]
mod removal;
#[path = "rollback.rs"]
mod rollback;

#[path = "manifest.rs"]
mod manifest;

#[path = "suite2.rs"]
mod suite2;


#[path = "stats.rs"]
mod stats;
#[path = "history.rs"]
mod history;
