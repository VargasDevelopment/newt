// SPDX-License-Identifier: MIT
//! Private host reader journeys through the pinned Hub's HTTPS routes.
#[path = "@HUB@/crates/hub-server/tests/support/mod.rs"]
mod support;
#[path = "@HUB@/crates/hub-server/examples/dev-seed/seed.rs"]
mod seed;
#[path = "@FIRMWARE@/rust/tests/sd_reading_state/model.rs"]
mod model;
#[path = "@FIRMWARE@/rust/native-storage/tests/index_store/card.rs"]
mod card;
#[path = "@FIRMWARE@/rust/native-storage/tests/hub_records/boot.rs"]
mod boot;
extern crate alloc;
pub use newt_native_storage::{Directory, Error, Kind, Native, Open, Stat, Result};
use std::result::Result as StdResult;

use std::{io::{BufRead, BufReader}, path::Path, process::{Child, Command, Stdio}};
use newt_core::{hub_desk::Turn, hub_pass::Ended};
use newt_hub_protocol::{
    Encoder,
    client::{Binding, Body, Position, Service, cutover, merkle as wire},
    crypto::{NetworkEntropy, TryCryptoRng, TryRng, sha256},
    device::{credentials::{CollectionKeys, DeviceCredentials, DeviceSecrets, Trust}, pairing::EpochKeys},
    hub::{Operation, client::{self, Client, Outcome, Signer}},
    merkle::{Frontier, Row},
    record::book_id,
    roster::{Checkpoint, MAX_ROTATION_WRAP, P256, VerifiedRoster, signed_successor},
    verify::HostPort,
};
use newt_native_storage::{hub_loan, hub_one_book::{self, Link, Outcome as Pass}};
use support::{Https, Key, Scratch, ca_trust, provision, seal};
use zeroize::Zeroizing;

const ROOT: &str = "/sd/Cache";
const STATE: &str = "/sd/Newt/State";
const HOST: &str = "hub.example.com";
const ORIGIN: &str = "https://hub.example.com";

struct Server(Child);
impl Drop for Server {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn start(dir: &Path) -> (Server, Https) {
    let (server, _, net) = start_addr(dir);
    (server, net)
}

fn start_addr(dir: &Path) -> (Server, std::net::SocketAddr, Https) {
    let status = Command::new("sh")
        .arg("@HUB@/tools/dev-tls.sh")
        .arg(dir).arg(HOST).status().unwrap();
    assert!(status.success());
    let mut server = Server(Command::new(std::env::var_os("NEWT_HUB_BIN").unwrap())
        .args(["--origin", ORIGIN, "--bind", "127.0.0.1:0", "--cert"])
        .arg(dir.join(format!("{HOST}.pem"))).arg("--key").arg(dir.join(format!("{HOST}.key")))
        .arg("--db").arg(dir.join("hub.sqlite")).stdout(Stdio::null()).stderr(Stdio::piped())
        .spawn().unwrap());
    let mut line = String::new();
    BufReader::new(server.0.stderr.as_mut().unwrap()).read_line(&mut line).unwrap();
    let address: std::net::SocketAddr = line.trim().strip_prefix("newt-hub: serving on ").expect(&line).parse().unwrap();
    // Keep stderr open so the Hub can write its audit log.
    // The server is short-lived and its log fits in the pipe.
    let mut net = Https::new(address, HOST, &dir.join("ca.pem"));
    net.keep = true;
    (server, address, net)
}

struct Entropy;
impl TryRng for Entropy {
    type Error = getrandom::Error;
    fn try_next_u32(&mut self) -> StdResult<u32, Self::Error> { getrandom::u32() }
    fn try_next_u64(&mut self) -> StdResult<u64, Self::Error> { getrandom::u64() }
    fn try_fill_bytes(&mut self, bytes: &mut [u8]) -> StdResult<(), Self::Error> { getrandom::fill(bytes) }
}
impl TryCryptoRng for Entropy {}
fn entropy() -> NetworkEntropy<Entropy> { NetworkEntropy::from_ready_source(Entropy) }

struct ReaderNet {
    net: Https,
    proofs: usize,
}
impl Link for ReaderNet {
    type Failure = Option<u16>;
    fn post(&mut self, path: &str, body: &[u8], reply: &mut [u8]) -> StdResult<usize, Self::Failure> {
        if path == "/v1/manifest/proof" {
            self.proofs += 1;
        }
        let (status, bytes) = self.net.send(path.strip_prefix("/v1/").unwrap(), &["application/cbor"], body.to_vec())
            .map_err(|error| { eprintln!("{error}"); None })?;
        if status.as_u16() != 200 {
            return Err(Some(status.as_u16()));
        }
        reply[..bytes.len()].copy_from_slice(&bytes);
        Ok(bytes.len())
    }
    fn status(failure: &Self::Failure) -> Option<u16> { *failure }
    fn contacted(&self) -> bool { true }
}

fn pass(
    card: &mut boot::Card, net: &mut ReaderNet, credentials: &DeviceCredentials, digest: &[u8; 32],
) -> (Pass<Option<u16>>, Option<EpochKeys>) {
    let mut card = hub_one_book::Card { native: &mut card.fat, facts: &mut card.facts, state: STATE, lost: || false };
    let mut epoch = None;
    let mut frame = vec![0xff; newt_core::frame::FRAME_BYTES];
    let outcome = hub_loan::network(&mut frame, |room| {
        let mut ready = hub_one_book::ready(&mut card, &credentials.checkpoint.collection, digest, room).unwrap();
        hub_one_book::run_reported::<_, _, HostPort, _>(
            net, &mut card, credentials, digest, None, &mut ready, room, &mut entropy(),
            &mut || 0, &mut Default::default(), &mut epoch,
        )
    }).unwrap();
    (outcome, epoch)
}

fn replace(net: &mut Https, parent: &VerifiedRoster, grant: [u8; 16], merkle: bool, origin: &str, host: &str) -> Checkpoint {
    let main = Client::new(origin, &ca_trust(host), grant, parent.checkpoint().collection, Key::new(2)).unwrap();
    let at = parent.checkpoint();
    let key = Key::new(1);
    let core = sha256(parent.remove_core(&[2; 16], &mut [0; 2048]).unwrap());
    let mut intent_buf = [0; 150];
    let intent = cutover::intent(&at, &core, &mut intent_buf).unwrap();
    let sig = key.sign_prehash(&sha256(intent));
    let mut req = [0; 512];
    let begin = if merkle { wire::begin(intent, &sig, &mut req) } else { cutover::begin(intent, &sig, &mut req) }.unwrap();
    let reply = main.call(net, begin.operation(), begin.request()).unwrap();
    let service = Service { origin, grant: &grant, collection: &at.collection };
    let mut batch_fence = None;
    let sources = if merkle {
        let (fence, inventory) = wire::began(&service, begin.digest(), intent, &reply).unwrap();
        batch_fence = Some(fence);
        let reply = send(&main, net, wire::read_batch(fence, 0, 2, &mut [0; 256]).unwrap());
        wire::read(inventory, 0, 2, &reply).unwrap().map(|row| row.unwrap().source().unwrap()).collect::<Vec<_>>()
    } else {
        cutover::began(&service, begin.digest(), intent, &reply).unwrap().sources().unwrap()
            .collect::<StdResult<Vec<_>, _>>().unwrap()
    };
    assert_eq!(sources.len(), 2);
    let mut frontier = Frontier::new();
    let mut rows = Vec::new();
    let mut replacements = Vec::new();
    for source in sources {
        let target = Checkpoint { version: at.version + 1, epoch: at.epoch + 1, ..at };
        let replacement = client::seal_position(&mut entropy(), &[3; 32], &Position {
            book: source.book, revision: source.revision + 1, predecessor: Some(source.digest),
            binding: Binding::Migration { parent: at, target, core },
            locator: &support::vector("Locator"),
        }).unwrap();
        let mut bytes = [0; 93];
        let mut out = Encoder::new(&mut bytes);
        cutover::replacement(&mut out, &source, &sha256(&replacement)).unwrap();
        rows.push(out.finish().to_vec());
        frontier.push(Row::manifest(rows.last().unwrap()).unwrap()).unwrap();
        replacements.push(replacement);
    }
    let mut work = [0; 4096];
    let mut manifest = [0; 512];
    let mut out = Encoder::new(&mut manifest);
    if let Some(fence) = batch_fence {
        let stage = wire::stage_batch(fence, replacements.iter().map(Vec::as_slice), &mut work).unwrap();
        assert!(matches!(main.mutate(net, stage.operation(), stage.request()), Ok(Outcome::Committed(_))));
        frontier.root().encode(&mut out).unwrap();
    } else {
        for replacement in &replacements {
            let stage = cutover::stage(&sha256(intent), replacement, &mut work).unwrap();
            assert!(matches!(main.mutate(net, stage.operation(), stage.request()), Ok(Outcome::Committed(_))));
        }
        out.array(2).unwrap();
        out.uint(24).unwrap();
        out.array(rows.len()).unwrap();
        for row in &rows { out.raw(row).unwrap(); }
    }
    let mut wraps = [[0; MAX_ROTATION_WRAP]; 1];
    let removal = parent.remove_device(&[2; 16], out.finish(), &mut entropy(), &seed::ID_KEY,
        &[3; 32], &mut work, &mut wraps).unwrap();
    let mut signed_buf = [0; 2490];
    let signed = signed_successor(removal.body, &key.sign_prehash(&sha256(removal.body)), &mut signed_buf).unwrap();
    let next = parent.clone().advance(signed).unwrap().checkpoint();
    let wraps = removal.issued().map(<[u8]>::to_vec).collect::<Vec<_>>();
    let commit = client::cutover_commit(&sha256(intent), signed, &wraps).unwrap();
    assert_eq!(main.mutate(net, Operation::CutoverCommit, &commit), Ok(Outcome::Committed(next.head)));
    next
}

fn send(main: &Client<Key>, net: &mut Https, request: Body<'_>) -> Vec<u8> {
    main.call(net, request.operation(), request.request()).unwrap()
}

fn journey(merkle: bool) {
    let dir = Scratch::new();
    let seeded = provision(&dir.0.join("hub.sqlite"), ORIGIN, |hub| seed::seed(hub, ORIGIN, 2).unwrap());
    let (_server, net) = start(&dir.0);
    let main = &seeded.readers[0];
    let mut credentials = DeviceCredentials::new(ORIGIN, Trust::Pin([9; 32]), main.device, main.grant,
        DeviceSecrets {
            signing: Zeroizing::new(main.signing), service: Zeroizing::new(main.service),
            wrap: Zeroizing::new(main.wrap),
        }, seeded.head).unwrap();
    credentials.keys = Some(CollectionKeys { id: Zeroizing::new(seed::ID_KEY), content: Zeroizing::new(seed::CONTENT_KEY) });
    let parent = VerifiedRoster::genesis(P256::HOST, &seeded.head.collection, &seeded.genesis).unwrap()
        .advance(&seeded.successors[0]).unwrap();
    let transport = |net: Https| ReaderNet { net, proofs: 0 };
    let mut card = boot::Card::new();
    let mut link = transport(net);
    let mut digests = [[33; 32], [42; 32], [56; 32]];
    digests.sort_by_key(|digest| book_id(&seed::ID_KEY, &seeded.head.collection, digest));
    let [first, absent, last] = digests;
    assert_eq!(pass(&mut card, &mut link, &credentials, &absent).0, Pass::Desk(Turn::Done(Ended::Current)));
    let client = Client::new(ORIGIN, &ca_trust(HOST), main.grant, seeded.head.collection, Key::new(2)).unwrap();
    for (digest, nonce) in [(first, 1), (last, 2)] {
        let book = book_id(&seed::ID_KEY, &seeded.head.collection, &digest);
        let envelope = seal(seeded.head, book, nonce);
        let upload = client::record_cas(None, &envelope).unwrap();
        assert!(matches!(client.mutate(&mut link.net, Operation::RecordCas, &upload), Ok(Outcome::Committed(_))));
    }
    let next = replace(&mut link.net, &parent, main.grant, merkle, ORIGIN, HOST);
    card.boot();
    let (rotation, keys) = pass(&mut card, &mut link, &credentials, &first);
    assert_eq!(rotation, Pass::Rotation);
    assert_eq!(keys.unwrap().checkpoint(), next);
    // The shipping pass verified and opened the wrap. Resume with the keys
    // the authority put in it, simulating the network boot boundary.
    credentials.checkpoint = next;
    credentials.keys.as_mut().unwrap().content = Zeroizing::new([3; 32]);
    for digest in [first, last] {
        card.boot();
        assert_eq!(pass(&mut card, &mut link, &credentials, &digest).0, Pass::Desk(Turn::Done(Ended::Waiting)));
    }
    card.boot();
    assert_eq!(pass(&mut card, &mut link, &credentials, &absent).0, Pass::Desk(Turn::Done(Ended::Current)));
    assert_eq!(link.proofs, if merkle { 3 } else { 0 });
    println!("PASS {}: survivor adopted epoch {}, read 2 migrations and 1 absence, got {} manifest proofs",
        if merkle { "tag-50" } else { "tag-24" }, next.epoch, link.proofs);
}

#[path = "@FIRMWARE@/tools/hub-merkle-loopback-e2e.rs"]
mod e2e;

fn main() {
    journey(true);
    journey(false);
    e2e::run();
}
