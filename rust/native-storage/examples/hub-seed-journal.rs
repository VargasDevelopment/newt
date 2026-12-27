// SPDX-License-Identifier: MIT
//! Development only: turn one reader of a `dev-seed` output (the private Hub
//! repository) into that reader's card files, for Virtual X3 and the bench
//! image. The journal is sealed, and the roster saved, by the reader's own
//! code, over a card in memory that keeps only what was synced. Every key is
//! a public test value.
//!
//! The roster's hashes are checked here, its signatures are not: `dev-seed`
//! verified them, and this build holds no P-256.
//!
//! With a book's digest and a place, it also writes that book's record with
//! another reader's offer of the place waiting, as a network pass leaves it,
//! for the Hub preview (tools/hub_preview.py), which has no Hub.
//!
//! cargo run -p newt-native-storage --features hub --example hub-seed-journal -- \
//!     SEED.txt 1|2 ca|pin:SHA256HEX OUT_DIR [BOOK_SHA256HEX SPINE CHARACTER [rival|gap] [model=N]]
use newt_hub_protocol::{
    crypto::{NetworkEntropy, TryCryptoRng, TryRng, sha256},
    device::{
        activation::{
            Activation, ForgetRole, KeyChange, KeyRead, Outcome, Radio, Saved, SealingKey, Status,
            boot_status, open_journal,
        },
        credentials::{CollectionKeys, DeviceCredentials, DeviceSecrets, Trust},
    },
    roster::Checkpoint,
};
use newt_core::{
    hub_book_state::{
        self as book, BookState, Envelope, Locator, Mark, Offer, Owner, PREFIX, Parts, Passage,
        Pending, RemoteVersion, Upload,
    },
    hub_roster_state::{self as roster, Change, Read, Roster, Stored},
    hub_slots::{SECTOR, Saved as Put},
    hub_wire::Wire,
    progress::{self, Progress},
};
use newt_native_storage::{
    Error, Kind, Native, Open, Result as CardResult, Stat, hub_journal::HubJournalFile, hub_reading::TEXT_MODEL,
    hub_records::RecordFile, hub_store::CardJournal, hub_wire::HubWire, reading_state::StateFacts,
};
use std::{collections::{BTreeMap, BTreeSet}, fmt::Debug, fs, num::NonZeroU32, path::Path, process::ExitCode};
use zeroize::Zeroizing;

const STATE: &str = "/sd/Newt/State";
const JOURNAL: &str = "/sd/Newt/State/newt-hub.nhj";
const ROSTER: &str = "/sd/Newt/State/newt-hub.nhr";
// No pairing ran, so the attempt and its approved core are arbitrary.
const ATTEMPT: [u8; 32] = [1; 32];
const CORE: [u8; 32] = [2; 32];

type Made<T> = core::result::Result<T, String>;

/// What goes on the reader's card: the journal, the roster it adopted, and
/// the sealing key that the `sim-hub-provision` boot moves to NVS.
pub struct Files {
    pub journal: Vec<u8>,
    pub roster: Vec<u8>,
    pub key: [u8; 32],
}

/// One reader's fields of a seed: reader 1's names have no suffix.
struct Fields<'a> {
    text: &'a str,
    suffix: &'a str,
}

impl<'a> Fields<'a> {
    fn text(&self, name: &str) -> Made<&'a str> {
        self.text
            .lines()
            .find_map(|line| line.split_once('=').filter(|(key, _)| *key == name))
            .map(|(_, value)| value)
            .ok_or(format!("the seed has no {name}"))
    }
    fn number(&self, name: &str) -> Made<u64> {
        self.text(name)?.parse().map_err(|_| format!("{name} is not a number"))
    }
    fn shared<const N: usize>(&self, name: &str) -> Made<[u8; N]> {
        bytes(self.text(name)?).ok_or(format!("{name} is not {N} bytes of hex"))
    }
    fn any(&self, name: &str) -> Made<Vec<u8>> {
        any_bytes(self.text(name)?).ok_or(format!("{name} is not hex"))
    }
    fn own<const N: usize>(&self, name: &str) -> Made<[u8; N]> {
        self.shared(&format!("{name}{}", self.suffix))
    }
}

fn any_bytes(hex: &str) -> Option<Vec<u8>> {
    if !hex.len().is_multiple_of(2) || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    (0..hex.len()).step_by(2).map(|at| u8::from_str_radix(&hex[at..at + 2], 16).ok()).collect()
}

fn bytes<const N: usize>(hex: &str) -> Option<[u8; N]> {
    any_bytes(hex)?.try_into().ok()
}

pub fn files(seed: &str, reader: &str, trust: &str) -> Made<Files> {
    let suffix = match reader {
        "1" => "",
        "2" => "2",
        _ => return Err("the reader is 1 or 2".into()),
    };
    let trust = match trust.split_once(':') {
        None if trust == "ca" => Trust::Ca,
        Some(("pin", pin)) => Trust::Pin(bytes(pin).ok_or("the pin is not 32 bytes of hex")?),
        _ => return Err("the trust is ca or pin:SHA256HEX".into()),
    };
    let seed = Fields { text: seed, suffix };
    let head = Checkpoint {
        collection: seed.shared("collection")?,
        head: seed.shared("head")?,
        version: seed.number("version")?,
        epoch: seed.number("epoch")?,
    };
    let secrets = DeviceSecrets {
        signing: Zeroizing::new(seed.own("signing_key")?),
        service: Zeroizing::new(seed.own("device_key")?),
        wrap: Zeroizing::new(seed.own("wrap_key")?),
    };
    let keys = CollectionKeys {
        id: Zeroizing::new(seed.shared("id_key")?),
        content: Zeroizing::new(seed.shared("content_key")?),
    };
    let device = seed.own("device")?;
    let credentials =
        DeviceCredentials::new(seed.text("origin")?, trust, device, seed.own("grant")?, secrets, head).map_err(text)?;

    let mut card = Card::new(None);
    let mut key = Key(None);
    let mut entropy = NetworkEntropy::from_ready_source(PerDevice { device, draws: 0 });
    {
        let (mut activation, _) = Activation::restore(journal(&mut card)?, &mut key);
        let pending = activation.begin_pending(&mut Off, &mut entropy, &credentials, ATTEMPT, ForgetRole::Member);
        let active = activation.activate(&mut Off, &mut entropy, ATTEMPT, CORE, head, keys);
        if (pending, active) != (Outcome::Saved, Outcome::Saved) {
            return Err(format!("setup gave {pending:?}, activation {active:?}"));
        }
    }
    // Read it back the way the reader's Sync boot does, after a power cut.
    card.boot();
    if boot_status(&mut journal(&mut card)?) != (Status::Active { enabled: true }) {
        return Err("the journal does not boot as active".into());
    }
    let opened = open_journal(&mut journal(&mut card)?, &mut &mut key).map_err(text)?;
    if opened.device != device || opened.checkpoint != head || opened.keys.is_none() {
        return Err("the journal opens as another reader".into());
    }
    let chain = Chain { head, genesis: seed.any("genesis")?, successor: seed.any("successor")? };
    chain.save(&mut card)?;
    card.boot();
    let journal = card.fat.synced(JOURNAL).ok_or("no journal was written")?;
    let roster = card.fat.synced(ROSTER).ok_or("no roster was written")?;
    Ok(Files { journal, roster, key: key.0.ok_or("no sealing key was made")? })
}

/// The book's record, by its file name, with another reader's offer of
/// `spine` and `character` waiting: the place in the text this reader parses.
pub fn offer(seed: &str, digest: [u8; 32], spine: u32, character: u32) -> Made<(String, Vec<u8>)> {
    book_record(seed, digest, spine, character, TEXT_MODEL, false, false)
}

/// The same book record with a rival offer waiting beside this reader's own
/// owed upload and passage, as an in-flight upload collision leaves it.
pub fn rival(seed: &str, digest: [u8; 32], spine: u32, character: u32) -> Made<(String, Vec<u8>)> {
    book_record(seed, digest, spine, character, TEXT_MODEL, true, false)
}

/// The same book record with a gap offer waiting (the receiver missed a revision).
pub fn gap(seed: &str, digest: [u8; 32], spine: u32, character: u32) -> Made<(String, Vec<u8>)> {
    book_record(seed, digest, spine, character, TEXT_MODEL, false, true)
}

fn book_record(
    seed: &str, digest: [u8; 32], spine: u32, character: u32, model: u64, is_rival: bool, is_gap: bool,
) -> Made<(String, Vec<u8>)> {
    let seed = Fields { text: seed, suffix: "" };
    let collection = seed.shared("collection")?;
    let roster_version = seed.number("version")?;
    let epoch = seed.number("epoch")?;
    let head = seed.shared("head")?;
    let owner = Owner { collection, digest };
    let version = RemoteVersion {
        revision: NonZeroU32::MIN.saturating_add(if is_gap { 2 } else { u32::from(is_rival) }),
        // The other reader's sealed record, which a reading boot never opens.
        digest: [3; 32],
        roster_version,
        epoch,
        head,
    };
    let offered = place(model, spine, character);
    let locator = Locator::new(&HubWire, &offered).ok_or("the place does not encode")?;
    let offer = Offer { version, locator, gap: is_gap };
    let own = place(TEXT_MODEL, spine, 0);
    let sealed = envelope(&collection, roster_version, epoch, &head);
    let parts = if is_rival {
        let [a, b, c, d, e, f, g, h, ..] = digest;
        let record = Progress {
            sequence: 1,
            book: u64::from_le_bytes([a, b, c, d, e, f, g, h]),
            locator: progress::Locator { spine, character: 0 },
            ..Progress::default()
        };
        let own_locator = Locator::new(&HubWire, &own).ok_or("own place does not encode")?;
        let envelope = Envelope::new(&HubWire, &sealed).ok_or("the upload envelope does not encode")?;
        let observed = RemoteVersion { revision: NonZeroU32::MIN, digest: [4; 32], ..version };
        Parts {
            observed: Some(observed),
            mark: Some(Mark { record, owed: true }),
            passage: Some(Passage { record, locator: own_locator }),
            pending: Pending::Rival {
                offer,
                upload: Upload { record, writer: seed.own("device")?, locator: own_locator, envelope },
            },
        }
    } else {
        Parts { observed: Some(version), pending: Pending::Offer(offer), ..Parts::EMPTY }
    };
    let state = BookState::new(owner, parts).ok_or("the offer does not stand")?;
    let mut card = Card::new(None);
    {
        let file = &mut RecordFile::book(&mut card.fat, &mut card.facts, STATE, &digest).ok_or("the record path is too long")?;
        let (mut prefix, mut sector) = ([0; PREFIX], [0; SECTOR]);
        let base = match book::read(file, &HubWire, &owner, &mut prefix, &mut sector) {
            book::Read::Empty(base) => base,
            other => return Err(format!("a new card's record reads as {other:?}")),
        };
        if !matches!(book::save::<_, HubWire>(file, base, &state, &mut sector), Put::Saved(_)) {
            return Err("the record was not saved".into());
        }
    }
    card.boot();
    let (path, bytes) = card.fat.synced.pop_first().ok_or("no record was written")?;
    let name = path.rsplit('/').next().unwrap_or_default();
    Ok((name.into(), bytes))
}

fn cbor_head(major: u8, value: u64, bytes: &mut Vec<u8>) {
    let top = major << 5;
    match value {
        0..=23 => bytes.push(top | value as u8),
        24..=0xff => bytes.extend([top | 24, value as u8]),
        0x100..=0xffff => {
            bytes.push(top | 25);
            bytes.extend((value as u16).to_be_bytes());
        }
        0x1_0000..=0xffff_ffff => {
            bytes.push(top | 26);
            bytes.extend((value as u32).to_be_bytes());
        }
        _ => {
            bytes.push(top | 27);
            bytes.extend(value.to_be_bytes());
        }
    }
}

fn cbor_bstr(data: &[u8], bytes: &mut Vec<u8>) {
    cbor_head(2, data.len() as u64, bytes);
    bytes.extend_from_slice(data);
}

/// A canonical rev-2 envelope with an ordinary binding for the seed's
/// collection, which a reading boot never opens.
fn envelope(collection: &[u8; 32], roster_version: u64, epoch: u64, head: &[u8; 32]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(680);
    cbor_head(4, 4, &mut bytes);
    cbor_head(4, 9, &mut bytes);
    for value in [20, 1, 1] {
        cbor_head(0, value, &mut bytes);
    }
    cbor_bstr(collection, &mut bytes);
    cbor_bstr(&[6; 16], &mut bytes);
    cbor_head(0, 2, &mut bytes);
    cbor_head(0, epoch, &mut bytes);
    cbor_bstr(&[4; 32], &mut bytes);
    cbor_head(4, 3, &mut bytes);
    cbor_head(0, 21, &mut bytes);
    cbor_head(0, roster_version, &mut bytes);
    cbor_bstr(head, &mut bytes);
    cbor_bstr(&[1; 12], &mut bytes);
    cbor_bstr(&[2; 512], &mut bytes);
    cbor_bstr(&[3; 16], &mut bytes);
    bytes
}

/// The place as a canonical locator (form 23) with no href or quote, as the
/// reader writes its own (`hub_reading::locator`).
fn place(model: u64, spine: u32, character: u32) -> Vec<u8> {
    // array(8), the form's tag, its version, then the text model.
    let mut bytes = vec![0x88, 0x17, 0x01];
    cbor_head(0, model, &mut bytes);
    cbor_head(0, u64::from(spine), &mut bytes);
    bytes.push(0x60);
    cbor_head(0, u64::from(character), &mut bytes);
    bytes.extend([0x00, 0x60]);
    bytes
}

/// The collection's roster as the Hub serves it.
struct Chain {
    head: Checkpoint,
    genesis: Vec<u8>,
    /// One signed successor of the genesis, or empty.
    successor: Vec<u8>,
}

impl Chain {
    /// Save it as the reader does, its genesis and then what it adopted, and
    /// read it back after a power cut.
    fn save(&self, card: &mut Card) -> Made<()> {
        let Checkpoint { collection, head, version, epoch } = self.head;
        // The reader's record holds no other epoch.
        if sha256(&self.genesis) != collection || epoch != 0 {
            return Err("the genesis is not the collection's".into());
        }
        let stored = card.roster(&collection)?;
        let change = Change::begin(&HubWire, stored.roster(), &self.genesis).ok_or("the genesis does not decode")?;
        card.put(&stored, &change)?;
        if !self.successor.is_empty() {
            let body = HubWire.successor(&self.successor).ok_or("the successor does not decode")?;
            let stored = card.roster(&collection)?;
            let heads = [sha256(body)];
            let change = Change::adopt(&HubWire, stored.roster(), &heads, body)
                .ok_or("the successor does not follow the genesis")?;
            card.put(&stored, &change)?;
        }
        card.boot();
        match card.roster(&collection)?.roster() {
            Roster::Known(chain) if (*chain.head(), u64::from(chain.version())) == (head, version) => Ok(()),
            _ => Err("the roster does not end at the seed's head".into()),
        }
    }
}

fn journal(card: &mut Card) -> Made<CardJournal<HubJournalFile<'_, Fat>>> {
    HubJournalFile::new(&mut card.fat, &mut card.facts, STATE).map(CardJournal).ok_or("the journal path is too long".into())
}

fn text(error: impl Debug) -> String {
    format!("{error:?}")
}

/// The card, and the one fact a boot keeps beside it.
struct Card {
    fat: Fat,
    facts: StateFacts,
}

impl Card {
    /// A card that holds no file but `journal`.
    fn new(journal: Option<Vec<u8>>) -> Self {
        let synced = journal.map(|bytes| (JOURNAL.into(), bytes)).into_iter().collect();
        let folders = BTreeSet::from(["/sd".into()]);
        let fat = Fat { folders, now: BTreeMap::new(), synced, open: String::new(), at: 0 };
        let mut card = Self { fat, facts: StateFacts::new() };
        card.boot();
        card
    }
    fn boot(&mut self) {
        self.fat.now.clone_from(&self.fat.synced);
        self.facts = StateFacts::new();
    }
    fn file(&mut self) -> Made<RecordFile<'_, Fat>> {
        RecordFile::roster(&mut self.fat, &mut self.facts, STATE).ok_or("the roster path is too long".into())
    }
    fn roster(&mut self, collection: &[u8; 32]) -> Made<Stored> {
        let mut work = roster::Work { part: &mut [0; roster::PART], sector: &mut [0; newt_core::hub_slots::SECTOR] };
        match roster::read(&mut self.file()?, &HubWire, collection, &mut work) {
            Read::Roster(stored) => Ok(stored),
            other => Err(format!("the roster reads as {other:?}")),
        }
    }
    fn put(&mut self, from: &Stored, change: &Change<'_>) -> Made<()> {
        match roster::save::<_, HubWire>(&mut self.file()?, from, change, &mut [0; newt_core::hub_slots::SECTOR]) {
            Put::Saved(_) => Ok(()),
            other => Err(format!("the roster's save gave {other:?}")),
        }
    }
}

/// Files by path, with one handle at a time: their bytes, and those a power
/// cut leaves.
struct Fat {
    folders: BTreeSet<String>,
    now: BTreeMap<String, Vec<u8>>,
    synced: BTreeMap<String, Vec<u8>>,
    open: String,
    at: usize,
}

impl Fat {
    fn file(&mut self) -> CardResult<&mut Vec<u8>> {
        self.now.get_mut(&self.open).ok_or(Error::Missing)
    }
    fn synced(&self, path: &str) -> Option<Vec<u8>> {
        self.synced.get(path).cloned()
    }
    fn info(kind: Kind, size: usize) -> Stat {
        Stat { kind, size: size as i64, inode: 0, device: 0, seconds: 0, nanos: 0 }
    }
}

impl Native for Fat {
    fn open(&mut self, path: &str, mode: Open) -> CardResult<i32> {
        if path.rsplit_once('/').map(|(folder, _)| folder) != Some(STATE) {
            return Err(Error::Missing);
        }
        self.open = path.into();
        match mode {
            Open::CreateExclusive if self.now.contains_key(path) => return Err(Error::Exists),
            Open::CreateExclusive if self.folders.contains(STATE) => _ = self.now.insert(path.into(), Vec::new()),
            _ => _ = self.file()?,
        }
        self.at = 0;
        Ok(0)
    }
    fn close(&mut self, _fd: i32) -> CardResult<()> {
        Ok(())
    }
    fn read(&mut self, _fd: i32, out: &mut [u8]) -> CardResult<usize> {
        let at = self.at;
        let rest = self.file()?.get(at..).unwrap_or_default();
        let read = out.len().min(rest.len());
        out[..read].copy_from_slice(&rest[..read]);
        self.at += read;
        Ok(read)
    }
    fn write(&mut self, _fd: i32, input: &[u8]) -> CardResult<usize> {
        let (at, end) = (self.at, self.at + input.len());
        let file = self.file()?;
        file.resize(file.len().max(end), 0);
        file[at..end].copy_from_slice(input);
        self.at = end;
        Ok(input.len())
    }
    fn seek(&mut self, _fd: i32, offset: u32) -> CardResult<u64> {
        self.at = offset as usize;
        Ok(offset.into())
    }
    fn truncate(&mut self, _fd: i32, bytes: u32) -> CardResult<()> {
        self.file()?.resize(bytes as usize, 0);
        Ok(())
    }
    fn sync(&mut self, _fd: i32) -> CardResult<()> {
        let bytes = self.file()?.clone();
        self.synced.insert(self.open.clone(), bytes);
        Ok(())
    }
    fn fstat(&mut self, _fd: i32) -> CardResult<Stat> {
        Ok(Self::info(Kind::Regular, self.file()?.len()))
    }
    fn stat(&mut self, path: &str, _no_follow: bool) -> CardResult<Stat> {
        match self.now.get(path) {
            Some(file) => Ok(Self::info(Kind::Regular, file.len())),
            None if self.folders.contains(path) => Ok(Self::info(Kind::Directory, 0)),
            None => Err(Error::Missing),
        }
    }
    fn mkdir(&mut self, path: &str) -> CardResult<()> {
        if self.folders.insert(path.into()) { Ok(()) } else { Err(Error::Exists) }
    }
    fn unlink(&mut self, _path: &str) -> CardResult<()> {
        Err(Error::Other)
    }
    fn rename(&mut self, _from: &str, _to: &str) -> CardResult<()> {
        Err(Error::Other)
    }
    fn next_nonce(&mut self) -> u32 {
        1
    }
}

/// Stands for the reader's NVS key.
struct Key(Option<[u8; 32]>);

impl SealingKey for &mut Key {
    fn read(&mut self, key: &mut [u8; 32]) -> KeyRead {
        match self.0 {
            Some(saved) => {
                *key = saved;
                KeyRead::Present
            }
            None => KeyRead::Missing,
        }
    }
    fn create(&mut self, _permit: KeyChange, key: &[u8; 32]) -> Saved {
        self.0 = Some(*key);
        Saved::Saved
    }
    fn erase(&mut self, _permit: KeyChange) -> Saved {
        self.0 = None;
        Saved::Saved
    }
}

/// There is no radio here.
struct Off;

impl Radio for Off {
    fn fenced(&mut self) -> bool {
        true
    }
}

/// Repeatable draws that differ between readers, so their sealing keys do.
struct PerDevice {
    device: [u8; 16],
    draws: u64,
}

impl TryRng for PerDevice {
    type Error = core::convert::Infallible;

    fn try_next_u32(&mut self) -> core::result::Result<u32, Self::Error> {
        let mut out = [0; 4];
        self.try_fill_bytes(&mut out)?;
        Ok(u32::from_be_bytes(out))
    }
    fn try_next_u64(&mut self) -> core::result::Result<u64, Self::Error> {
        let mut out = [0; 8];
        self.try_fill_bytes(&mut out)?;
        Ok(u64::from_be_bytes(out))
    }
    fn try_fill_bytes(&mut self, output: &mut [u8]) -> core::result::Result<(), Self::Error> {
        for part in output.chunks_mut(32) {
            self.draws += 1;
            let mut input = [0; 24];
            input[..16].copy_from_slice(&self.device);
            input[16..].copy_from_slice(&self.draws.to_be_bytes());
            part.copy_from_slice(&sha256(&input)[..part.len()]);
        }
        Ok(())
    }
}

impl TryCryptoRng for PerDevice {}

fn run(args: &[String]) -> Made<()> {
    let usage = "usage: hub-seed-journal SEED.txt 1|2 ca|pin:SHA256HEX OUT_DIR [BOOK_SHA256HEX SPINE CHARACTER [rival|gap] [model=N]]";
    let (seed, reader, trust, out, book) = match args {
        [seed, reader, trust, out] => (seed, reader, trust, out, None),
        [seed, reader, trust, out, digest, spine, character, rest @ ..] => {
            let (mut is_rival, mut is_gap, mut model) = (false, false, TEXT_MODEL);
            for opt in rest {
                if opt == "rival" && !is_rival && !is_gap {
                    is_rival = true;
                } else if opt == "gap" && !is_rival && !is_gap {
                    is_gap = true;
                } else if let Some(value) = opt.strip_prefix("model=") {
                    model = value.parse().map_err(|_| format!("{value} is not a model"))?;
                } else {
                    return Err(usage.into());
                }
            }
            (seed, reader, trust, out, Some((digest, spine, character, model, is_rival, is_gap)))
        }
        _ => return Err(usage.into()),
    };
    let seed = fs::read_to_string(seed).map_err(text)?;
    let made = files(&seed, reader, trust)?;
    let out = Path::new(out);
    fs::create_dir_all(out).map_err(text)?;
    fs::write(out.join("newt-hub.nhj"), made.journal).map_err(text)?;
    fs::write(out.join("newt-hub.nhr"), made.roster).map_err(text)?;
    fs::write(out.join("newt-hub-sim.provision"), made.key).map_err(text)?;
    if let Some((digest, spine, character, model, is_rival, is_gap)) = book {
        let digest = bytes(digest).ok_or("the book's digest is not 32 bytes of hex")?;
        let number = |value: &str| value.parse().map_err(|_| format!("{value} is not a place"));
        let (name, record) = book_record(&seed, digest, number(spine)?, number(character)?, model, is_rival, is_gap)?;
        fs::write(out.join(name), record).map_err(text)?;
    }
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("hub-seed-journal: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use newt_native_storage::hub_journal::FILE_BYTES;

    /// What `dev-seed --readers 2` printed for hub.example.com.
    fn seed() -> String {
        include_str!("hub-seed.txt").into()
    }

    /// The same seed with `name`'s value changed.
    fn with(name: &str, change: impl Fn(&str) -> String) -> String {
        seed().lines().map(|line| match line.split_once('=') {
            Some((key, value)) if key == name => format!("{key}={}\n", change(value)),
            _ => format!("{line}\n"),
        }).collect()
    }

    fn field(name: &str) -> String {
        seed().lines().find_map(|line| line.strip_prefix(&format!("{name}="))).unwrap().into()
    }

    /// One reader's seed: the roster is still its genesis.
    fn single() -> String {
        with("head", |_| field("collection")).lines()
            .filter(|line| !line.contains("2=") && !line.starts_with("successor=") && !line.starts_with("version="))
            .map(|line| format!("{line}\n")).collect::<String>() + "version=0\nsuccessor=\n"
    }

    /// The roster a reader's card holds, as its next boot reads it.
    fn saved(made: &Files) -> (u8, [u8; 32]) {
        let mut card = Card::new(None);
        card.fat.synced.insert(ROSTER.into(), made.roster.clone());
        card.boot();
        match card.roster(&bytes(&field("collection")).unwrap()).unwrap().roster() {
            Roster::Known(chain) => (chain.version(), *chain.head()),
            other => panic!("{other:?}"),
        }
    }

    /// Open a reader's files with a given key, as that reader would.
    fn open(made: &Files, key: [u8; 32]) -> Option<DeviceCredentials> {
        let mut card = Card::new(Some(made.journal.clone()));
        open_journal(&mut journal(&mut card).unwrap(), &mut &mut Key(Some(key))).ok()
    }

    #[test]
    fn each_reader_opens_its_own_journal_with_its_own_key() {
        let [one, two] = ["1", "2"].map(|reader| files(&seed(), reader, "ca").unwrap());
        assert_ne!(one.key, two.key);
        for (suffix, made) in [("", &one), ("2", &two)] {
            let own = |name: &str| field(&format!("{name}{suffix}"));
            assert_eq!(made.journal.len(), FILE_BYTES);
            let opened = open(made, made.key).unwrap();
            assert_eq!((Some(opened.device), Some(opened.grant)), (bytes(&own("device")), bytes(&own("grant"))));
            assert_eq!(Some(*opened.secrets.service), bytes(&own("device_key")));
            assert_eq!(Some(*opened.secrets.signing), bytes(&own("signing_key")));
            assert_eq!(Some(*opened.secrets.wrap), bytes(&own("wrap_key")));
            let [collection, head] = ["collection", "head"].map(|name| bytes(&field(name)).unwrap());
            assert_eq!(opened.checkpoint, Checkpoint { collection, head, version: 1, epoch: 0 });
            let keys = opened.keys.unwrap();
            assert_eq!((*keys.id, *keys.content), ([1; 32], [2; 32]));
        }
        assert!(open(&one, two.key).is_none(), "one reader's key opened the other's journal");
    }

    #[test]
    fn each_reader_holds_the_roster_its_journal_names() {
        for reader in ["1", "2"] {
            let made = files(&seed(), reader, "ca").unwrap();
            assert_eq!(made.roster.len(), roster::FILE_BYTES);
            assert_eq!(Some(saved(&made)), bytes(&field("head")).map(|head| (1, head)));
        }
        // One reader: the genesis is the whole roster.
        let made = files(&single(), "1", "ca").unwrap();
        assert_eq!(Some(saved(&made)), bytes(&field("collection")).map(|head| (0, head)));
    }

    #[test]
    fn a_roster_that_is_not_the_seeds_makes_no_files() {
        let made = |seed: &str| files(seed, "1", "ca").err();
        let flip = |hex: &str| {
            let (first, rest) = hex.split_at(hex.len() - 1);
            format!("{first}{}", if rest == "0" { '1' } else { '0' })
        };
        assert!(made(&seed()).is_none());
        assert_eq!(made(&with("genesis", flip)).as_deref(), Some("the genesis is not the collection's"));
        // The head is of other bytes than the successor's, or of another version.
        assert!(made(&with("head", flip)).is_some());
        assert!(made(&with("version", |_| "2".into())).is_some());
        assert!(made(&with("successor", |_| String::new())).is_some(), "a missing successor");
        assert!(made(&with("successor", |hex| hex[..hex.len() - 2].into())).is_some(), "a cut successor");
        assert!(made(&with("epoch", |_| "1".into())).is_some());
        assert!(made(&single().replace("version=0", "version=1")).is_some(), "a successor that never came");
    }

    #[test]
    fn the_files_repeat_and_hold_the_given_trust() {
        let pin = format!("pin:{}", "0c".repeat(32));
        let [made, again] = [0; 2].map(|_| files(&seed(), "2", &pin).unwrap());
        assert!(made.journal == again.journal && made.roster == again.roster && made.key == again.key);
        assert_eq!(open(&made, made.key).unwrap().trust, Trust::Pin([0x0c; 32]));
    }

    #[test]
    fn a_book_record_holds_the_offered_place_for_that_book() {
        let digest = [9; 32];
        let (name, record) = offer(&seed(), digest, 2, 300).unwrap();
        let path = format!("{STATE}/{name}");
        let collection = bytes(&field("collection")).unwrap();
        let mut card = Card::new(None);
        card.fat.folders.extend(["/sd/Newt".into(), STATE.into()]);
        card.fat.synced.insert(path, record);
        card.boot();
        let read = |card: &mut Card, owner: Owner| {
            let file = &mut RecordFile::book(&mut card.fat, &mut card.facts, STATE, &digest).unwrap();
            let mut prefix = [0; PREFIX];
            match book::read(file, &HubWire, &owner, &mut prefix, &mut [0; SECTOR]) {
                book::Read::Ours(state, _) => match state.parts().pending {
                    Pending::Offer(offer) => HubWire.locator(offer.locator.bytes())
                        .map(|place| (place.text_model, place.spine, place.offset, offer.version.head)),
                    _ => None,
                },
                _ => None,
            }
        };
        let head = bytes(&field("head")).unwrap();
        assert_eq!(read(&mut card, Owner { collection, digest }), Some((TEXT_MODEL, 2, 300, head)));
        // The file is that book's: another book's owner does not read it.
        assert_eq!(read(&mut card, Owner { collection, digest: [8; 32] }), None);
        assert!(offer(&seed(), [0; 32], 2, 300).is_err(), "a record of no book");

        // Rival mode writes Pending::Rival beside this reader's owed mark and passage.
        let (rname, rrecord) = rival(&seed(), digest, 2, 300).unwrap();
        let mut rcard = Card::new(None);
        rcard.fat.folders.extend(["/sd/Newt".into(), STATE.into()]);
        rcard.fat.synced.insert(format!("{STATE}/{rname}"), rrecord);
        rcard.boot();
        let file = &mut RecordFile::book(&mut rcard.fat, &mut rcard.facts, STATE, &digest).unwrap();
        let mut prefix = [0; PREFIX];
        let book::Read::Ours(state, _) =
            book::read(file, &HubWire, &Owner { collection, digest }, &mut prefix, &mut [0; SECTOR])
        else {
            panic!("rival record did not read back");
        };
        assert!(state.parts().mark.is_some_and(|mark| mark.owed));
        assert!(state.parts().passage.is_some());
        assert!(matches!(state.parts().pending, Pending::Rival { offer, .. } if !offer.gap));

        // Gap mode writes Pending::Offer with gap=true.
        let (gname, grecord) = gap(&seed(), digest, 2, 300).unwrap();
        let mut gcard = Card::new(None);
        gcard.fat.folders.extend(["/sd/Newt".into(), STATE.into()]);
        gcard.fat.synced.insert(format!("{STATE}/{gname}"), grecord);
        gcard.boot();
        let file = &mut RecordFile::book(&mut gcard.fat, &mut gcard.facts, STATE, &digest).unwrap();
        let mut prefix = [0; PREFIX];
        let book::Read::Ours(state, _) =
            book::read(file, &HubWire, &Owner { collection, digest }, &mut prefix, &mut [0; SECTOR])
        else {
            panic!("gap record did not read back");
        };
        assert!(matches!(
            state.parts().pending,
            Pending::Offer(offer) if offer.gap && offer.version.revision.get() == 3
        ));
    }

    #[test]
    fn a_seed_without_the_reader_or_with_a_bad_field_makes_no_files() {
        assert!(files(&single(), "1", "ca").is_ok());
        assert_eq!(files(&single(), "2", "ca").err().as_deref(), Some("the seed has no signing_key2"));
        assert!(files(&with("grant", |_| "x".repeat(32)), "1", "ca").is_err());
        assert!(files(&seed(), "1", "pin:00").is_err());
        assert!(files(&seed(), "3", "ca").is_err());
    }
}
