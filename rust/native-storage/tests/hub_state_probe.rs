// SPDX-License-Identifier: MIT
//! `HUBSTATE` through the real DEV bridge: what a bench can learn about a
//! Newt Hub setup, that no secret leaves with it, and that nothing is written.
#![cfg(all(feature = "dev-usb", feature = "hub"))]

extern crate alloc;
pub use newt_native_storage::*;
#[allow(dead_code)] // Reuse the complete FAT model.
#[path = "../../tests/sd_reading_state/model.rs"]
mod model;
#[allow(dead_code, unused_imports)] // The firmware's own bridge.
#[path = "../../firmware/dev_usb.rs"]
mod dev_usb;

use dev_usb::{Bridge, ButtonEvent, Device, Diagnostics, FRAME_BYTES, HubPart, PanelRing};
use hub_journal::HubJournalFile;
use hub_state_probe::{SavedHub, Scratch, write_card};
use hub_store::CardJournal;
use model::{Effect, Fault, File, Model, Op};
use newt_core::dev_put::{Busy, Session};
use newt_hub_protocol::crypto::{NetworkEntropy, TryCryptoRng, TryRng};
use newt_hub_protocol::device::activation::{
    Activation, BEFORE_JOIN, ForgetRole, KeyChange, KeyRead, Outcome, Radio, Saved, SealingKey,
};
use newt_hub_protocol::device::credentials::{CollectionKeys, DeviceCredentials, DeviceSecrets, Trust};
use newt_hub_protocol::roster::Checkpoint;
use newt_hub_protocol::wire::MAX_ORIGIN;
use reading_state::{FIRMWARE_STATE, StateFacts};
use std::collections::VecDeque;
use zeroize::Zeroizing;

const PRODUCTION: &str = "https://hub.readnewt.com";
const LOCAL: &str = "https://192.168.4.25:18443";
const SETUP: &str = "/newt-sd/Newt/Sync/newt-sync.txt";
const STRAY: &str = "/newt-sd/Sync/newt-sync.txt";
const JOURNAL: &str = "/newt-sd/Newt/State/newt-hub.nhj";

// Every secret is one repeated byte, so a leak in any encoding is easy to see.
const INVITE: u8 = 0xb2;
const CARD_PIN: u8 = 0xa1;
const SAVED_PIN: u8 = 0x5e;
const GRANT: u8 = 0x64;
const DEVICE: u8 = 0x65;
const SIGNING: u8 = 0x71;
const SERVICE: u8 = 0x72;
const WRAP: u8 = 0x73;
const COLLECTION_ID: u8 = 0x76;
const CONTENT: u8 = 0x77;
const COLLECTION: u8 = 0xc1;
const ATTEMPT: u8 = 0xd1;
const SEALING: u8 = 0xe7;
const SECRETS: [u8; 13] = [INVITE, CARD_PIN, SAVED_PIN, GRANT, DEVICE, SIGNING, SERVICE, WRAP,
    COLLECTION_ID, CONTENT, COLLECTION, ATTEMPT, SEALING];

fn setup_file(purpose: &str, origin: &str, invite: &str) -> Vec<u8> {
    let trust = if origin == PRODUCTION { "ca".to_string() } else { hex(CARD_PIN, 32) };
    format!("newt-sync 1\n{purpose}\n{origin}\n{trust}\n{invite}\n").into_bytes()
}
fn hex(byte: u8, count: usize) -> String {
    format!("{byte:02x}").repeat(count)
}

/// The firmware NVS key slot. A probe that changed it would panic here.
struct Key { saved: Option<[u8; 32]>, writable: bool }
impl SealingKey for &mut Key {
    fn read(&mut self, key: &mut [u8; 32]) -> KeyRead {
        match self.saved {
            Some(saved) => { *key = saved; KeyRead::Present }
            None => KeyRead::Missing,
        }
    }
    fn create(&mut self, _: KeyChange, key: &[u8; 32]) -> Saved {
        assert!(self.writable, "the probe wrote the sealing key");
        self.saved = Some(*key);
        Saved::Saved
    }
    fn erase(&mut self, _: KeyChange) -> Saved {
        assert!(self.writable, "the probe erased the sealing key");
        self.saved = None;
        Saved::Saved
    }
}
struct Fenced;
impl Radio for Fenced { fn fenced(&mut self) -> bool { true } }
struct Fixed(u8);
impl TryRng for Fixed {
    type Error = core::convert::Infallible;
    fn try_next_u32(&mut self) -> core::result::Result<u32, Self::Error> { unreachable!() }
    fn try_next_u64(&mut self) -> core::result::Result<u64, Self::Error> { unreachable!() }
    fn try_fill_bytes(&mut self, out: &mut [u8]) -> core::result::Result<(), Self::Error> {
        out.fill(self.0);
        Ok(())
    }
}
impl TryCryptoRng for Fixed {}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Setup { Bootstrap, Joining, Pending, Active, Disabled }

/// `update`: the Update page's boot, the only one that may open the saved origin.
struct Reader { card: Model, key: Key, busy: bool, update: bool }

impl Reader {
    fn new() -> Self {
        let mut card = Model::default();
        for path in ["/newt-sd", "/newt-sd/Newt", "/newt-sd/Newt/State", "/newt-sd/Newt/Sync", "/newt-sd/Sync"] {
            card.dirs.insert(path.into());
        }
        Self { card, key: Key { saved: None, writable: false }, busy: false, update: false }
    }
    fn with_file(mut self, path: &str, bytes: &[u8]) -> Self {
        self.card.files.insert(path.into(), File { durable: bytes.into(), readable: bytes.into() });
        self
    }
    /// Saves a setup through the same activation the firmware uses.
    fn with_saved(mut self, setup: Setup, origin: &str) -> Self {
        let trust = if origin == PRODUCTION { Trust::Ca } else { Trust::Pin([SAVED_PIN; 32]) };
        let secrets = DeviceSecrets { signing: Zeroizing::new([SIGNING; 32]),
            service: Zeroizing::new([SERVICE; 32]), wrap: Zeroizing::new([WRAP; 32]) };
        let at = |version| Checkpoint { collection: [COLLECTION; 32], head: [COLLECTION; 32], version, epoch: 0 };
        let keys = || CollectionKeys { id: Zeroizing::new([COLLECTION_ID; 32]), content: Zeroizing::new([CONTENT; 32]) };
        let start = match setup { Setup::Bootstrap => at(0), Setup::Joining => BEFORE_JOIN, _ => at(1) };
        let mut credentials = DeviceCredentials::new(origin, trust, [GRANT; 16], [DEVICE; 16], secrets, start).unwrap();
        if setup == Setup::Bootstrap { credentials.keys = Some(keys()); }
        let mut entropy = NetworkEntropy::from_ready_source(Fixed(SEALING));
        self.key.writable = true;
        let mut facts = StateFacts::new();
        let file = HubJournalFile::new(&mut self.card, &mut facts, FIRMWARE_STATE).unwrap();
        let (mut device, _) = Activation::restore(CardJournal(file), &mut self.key);
        let radio = &mut Fenced;
        let saved = match setup {
            Setup::Bootstrap => device.begin_bootstrap(radio, &mut entropy, &credentials),
            Setup::Joining => device.begin_joining(radio, &mut entropy, &credentials),
            _ => device.begin_pending(radio, &mut entropy, &credentials, [ATTEMPT; 32], ForgetRole::Member),
        };
        assert_eq!(saved, Outcome::Saved, "{setup:?}");
        if matches!(setup, Setup::Active | Setup::Disabled) {
            assert_eq!(device.activate(radio, &mut entropy, [ATTEMPT; 32], [ATTEMPT; 32], at(2), keys()), Outcome::Saved);
        }
        if setup == Setup::Disabled {
            assert_eq!(device.set_enabled(radio, false), Outcome::Saved);
        }
        drop(device);
        self.key.writable = false;
        assert_eq!(self.key.saved, Some([SEALING; 32]));
        self
    }
    fn in_update_boot(mut self) -> Self {
        self.update = true;
        self
    }
    fn fault(mut self, op: Op) -> Self {
        self.card.faults.push(Fault::new(op, 1, 99, Effect::Errno("EIO"), 0));
        self
    }
    /// One session's replies to `HUBSTATE <part>`, over the real wire.
    fn ask(&mut self, part: &str) -> String {
        let (files, dirs) = (self.card.files.clone().into_iter().map(|(path, file)| (path, file.readable, file.durable))
            .collect::<Vec<_>>(), self.card.dirs.clone());
        self.card.trace.clear();
        let mut bridge = Bridge::new(7);
        let mut wire = Wire::default();
        wire.say(&mut bridge, self, "N1 HELLO");
        wire.say(&mut bridge, self, &format!("N1 7 1 1 HUBSTATE {part}"));
        for secret in SECRETS {
            assert_no_secret(&wire.sent, secret);
        }
        assert_eq!(files, self.card.files.clone().into_iter().map(|(path, file)| (path, file.readable, file.durable))
            .collect::<Vec<_>>());
        assert_eq!(dirs, self.card.dirs);
        for call in &self.card.trace {
            let read_only = ["close ", "read ", "seek ", "fstat ", "stat "].iter().any(|op| call.starts_with(op))
                || call.starts_with("open ") && (call.contains(" r = ") || call.contains(" rn = "));
            assert!(read_only, "the probe changed the card: {call}");
        }
        let text = String::from_utf8(wire.sent).unwrap();
        let reply = text.lines().last().unwrap();
        reply.strip_prefix("!N1 7 1 1 ").unwrap().rsplit_once(" *").unwrap().0.to_string()
    }
}

/// Neither the raw bytes nor hex, base64 or decimal text of a secret.
fn assert_no_secret(sent: &[u8], secret: u8) {
    let text = String::from_utf8_lossy(sent).to_ascii_lowercase();
    assert!(!sent.windows(4).any(|run| run == [secret; 4]), "raw {secret:#x} in {text}");
    assert!(!text.contains(&hex(secret, 4)), "hex {secret:#x} in {text}");
    assert!(!text.contains(&format!("{secret}, {secret}, {secret}")), "list {secret:#x} in {text}");
    const BASE64: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let word = u32::from_be_bytes([0, secret, secret, secret]);
    let quad: String = (0..4).rev().map(|at| BASE64[(word >> (6 * at) & 63) as usize] as char).collect();
    assert!(!String::from_utf8_lossy(sent).contains(&quad.repeat(2)), "base64 {secret:#x} in {text}");
}

impl Device for Reader {
    fn status(&mut self) -> dev_usb::Status { dev_usb::Status::default() }
    fn frame(&mut self) -> Option<&[u8; FRAME_BYTES]> { None }
    fn enqueue(&mut self, _: ButtonEvent) -> bool { false }
    fn panel_ring(&mut self) -> Option<&PanelRing> { None }
    fn diagnostics(&mut self) -> Diagnostics { Diagnostics::default() }
    fn put(&mut self, _: Session) -> core::result::Result<(), Busy> { Err(Busy::NotHome) }
    fn hub_state(&mut self, part: HubPart, output: &mut dyn core::fmt::Write) -> bool {
        if self.busy { return false; }
        let mut scratch = Scratch::new();
        let mut facts = StateFacts::new();
        match part {
            HubPart::Card => write_card(&mut self.card, &mut scratch, output),
            HubPart::Hub => {
                let mut journal = CardJournal(HubJournalFile::new(&mut self.card, &mut facts, FIRMWARE_STATE).unwrap());
                let saved = if self.update { SavedHub::open(journal, &mut self.key, &mut scratch) }
                    else { SavedHub::read_status(&mut journal, &mut scratch) };
                write!(output, "{saved}")
            }
        }.is_ok()
    }
}

#[derive(Default)]
struct Wire { rx: VecDeque<u8>, sent: Vec<u8>, now: u32 }
impl Wire {
    fn say(&mut self, bridge: &mut Bridge, reader: &mut Reader, line: &str) {
        self.rx.extend(line.bytes().chain([b'\n']));
        for _ in 0..200 {
            self.now += 1;
            bridge.poll(&mut serial_console::DevChannel(self), reader, "test", true);
        }
    }
}
/// The bridge's transport attaches the firmware's serial loan by this name.
mod serial_console {
    pub struct DevChannel<'a>(pub &'a mut super::Wire);
    impl DevChannel<'_> {
        pub fn connected(&mut self) -> bool { true }
        pub fn read_byte(&mut self) -> i32 { self.0.rx.pop_front().map_or(-1, i32::from) }
        pub fn write(&mut self, bytes: &[u8]) -> usize { self.0.sent.extend_from_slice(bytes); bytes.len() }
        pub fn flush_tx_tail(&mut self) -> bool { true }
        pub fn now(&mut self) -> u32 { self.0.now }
    }
}

fn hub(status: &str, origin: &str) -> String {
    format!("HUBSTATE part=hub version=1 status={status} origin={origin}")
}
fn card(probe: &str, size: &str, purpose: &str, stray: &str, origin: &str) -> String {
    format!("HUBSTATE part=card version=1 probe={probe} size={size} purpose={purpose} stray={stray} origin={origin}")
}

#[test]
fn a_saved_production_setup_shows_over_a_valid_local_setup_file() {
    let file = setup_file("first", LOCAL, &hex(INVITE, 32));
    let mut reader = Reader::new().with_saved(Setup::Bootstrap, PRODUCTION).with_file(SETUP, &file);
    assert_eq!(reader.ask("hub"), hub("bootstrap", "sealed"));
    assert_eq!(reader.ask("card"), card("ok", &file.len().to_string(), "first", "no", LOCAL));
    assert_eq!(reader.in_update_boot().ask("hub"), hub("bootstrap", PRODUCTION));
}

#[test]
fn every_saved_status_reports_its_origin_only_while_it_can_connect() {
    assert_eq!(Reader::new().ask("hub"), hub("off", "none"));
    assert_eq!(Reader::new().in_update_boot().ask("hub"), hub("off", "none"));
    for origin in [LOCAL, PRODUCTION] {
        for (setup, status) in [(Setup::Bootstrap, "bootstrap"), (Setup::Joining, "joining"),
            (Setup::Pending, "pending"), (Setup::Active, "active")] {
            let mut reader = Reader::new().with_saved(setup, origin);
            assert_eq!(reader.ask("hub"), hub(status, "sealed"));
            assert_eq!(reader.in_update_boot().ask("hub"), hub(status, origin));
        }
        let mut disabled = Reader::new().with_saved(Setup::Disabled, origin);
        assert_eq!(disabled.ask("hub"), hub("disabled", "none"));
        assert_eq!(disabled.in_update_boot().ask("hub"), hub("disabled", "none"));
    }
}

#[test]
fn an_unreadable_or_sealed_setup_never_looks_off() {
    let mut damaged = Reader::new().with_saved(Setup::Bootstrap, PRODUCTION);
    for file in damaged.card.files.values_mut() {
        file.readable[20] ^= 1;
        file.readable[hub_journal::SLOT_BYTES + 20] ^= 1;
        file.durable.clone_from(&file.readable);
    }
    assert_eq!(damaged.ask("hub"), hub("unreadable", "none"));
    assert_eq!(damaged.in_update_boot().ask("hub"), hub("unreadable", "none"));
    let failing = || Reader::new().with_saved(Setup::Bootstrap, LOCAL).fault(Op::Read);
    assert_eq!(failing().ask("hub"), hub("unreadable", "none"));
    assert_eq!(failing().in_update_boot().ask("hub"), hub("unreadable", "none"));
    let mut lost = Reader::new().with_saved(Setup::Bootstrap, PRODUCTION);
    lost.key.saved = None;
    assert_eq!(lost.in_update_boot().ask("hub"), hub("bootstrap", "sealed"));
    let mut newer = Reader::new().with_saved(Setup::Bootstrap, PRODUCTION);
    let file = newer.card.files.get_mut(JOURNAL).unwrap();
    for at in [0, hub_journal::SLOT_BYTES] {
        let slot = &mut file.readable[at..at + hub_store::RECORD_BYTES];
        if slot.iter().all(|&byte| byte == 0) { continue; }
        slot[4] = 9;
        let sum = newt_core::wire::fnv1a(&slot[..hub_store::RECORD_BYTES - 4]);
        slot[hub_store::RECORD_BYTES - 4..].copy_from_slice(&sum.to_le_bytes());
    }
    file.durable.clone_from(&file.readable);
    assert_eq!(newer.ask("hub"), hub("newer", "none"));
    assert_eq!(newer.in_update_boot().ask("hub"), hub("newer", "none"));
}

#[test]
fn a_missing_a_misplaced_and_an_invalid_setup_file_differ() {
    let file = setup_file("first", LOCAL, &hex(INVITE, 32));
    assert_eq!(Reader::new().ask("card"), card("missing", "none", "none", "no", "none"));
    assert_eq!(Reader::new().with_file(STRAY, &file).ask("card"), card("missing", "none", "none", "yes", "none"));
    // One digit short: the owner's hand copy, with a pin and an invite in it.
    let short = setup_file("first", LOCAL, &hex(INVITE, 32)[..63]);
    assert_eq!(Reader::new().with_file(SETUP, &short).ask("card"),
        card("invalid", &short.len().to_string(), "none", "no", "none"));
    assert_eq!(Reader::new().with_file(SETUP, b"").ask("card"), card("invalid", "0", "none", "no", "none"));
    assert_eq!(Reader::new().with_file(SETUP, &file).fault(Op::Read).ask("card"),
        card("card_error", &file.len().to_string(), "none", "no", "none"));
    assert_eq!(Reader::new().with_file(SETUP, &file).fault(Op::Stat).ask("card"),
        card("ok", "none", "first", "unreadable", LOCAL));
}

#[test]
fn the_longest_origin_fits_and_other_requests_are_refused() {
    let label = "a".repeat(63);
    let mut origin = format!("https://{label}.{label}.{label}.");
    origin.push_str(&"b".repeat(253 - (origin.len() - 8)));
    origin.push_str(":65535");
    assert_eq!(origin.len(), MAX_ORIGIN);
    let file = setup_file("join", &origin, &hex(INVITE, 32));
    let mut reader = Reader::new().with_saved(Setup::Joining, &origin).with_file(SETUP, &file).with_file(STRAY, &file);
    assert_eq!(reader.ask("card"), card("ok", &file.len().to_string(), "join", "yes", &origin));
    assert_eq!(reader.ask("key"), "ERROR hubstate-part");
    let mut reader = reader.in_update_boot();
    assert_eq!(reader.ask("hub"), hub("joining", &origin));
    reader.busy = true;
    assert_eq!(reader.ask("hub"), "ERROR hubstate-unavailable");
}
