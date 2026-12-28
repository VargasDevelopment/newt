//! Wire bytes, an in-memory record file and card helpers for the Hub's
//! record tests. The protocol crate's own fixtures supply the wire forms.
use super::boot::Card;
use super::model;
use super::model::{Effect, Fault, Op};
use newt_core::hub_slots::{Begin, Hash, SECTOR, Saved, Sector, SlotFile};
use newt_native_storage::hub_wire::HubWire;
use newt_hub_protocol::crypto::sha256;

pub const STATE: &str = "/sd/Newt/State";
pub const WIRE: HubWire = HubWire;

macro_rules! fixture {
    ($file:literal) => {
        include_str!(concat!(
            env!("NEWT_HUB_CHECKOUT"),
            "/crates/hub-protocol/tests/fixtures/",
            $file
        ))
    };
}

fn lines(file: &'static str, name: &str) -> Vec<Vec<u8>> {
    let found: Vec<_> = file
        .lines()
        .filter_map(|line| {
            let mut words = line.split(' ');
            (words.next() == Some(name)).then(|| words.next().unwrap())
        })
        .map(|hex| {
            hex.as_bytes()
                .chunks_exact(2)
                .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
                .collect()
        })
        .collect();
    assert!(!found.is_empty(), "no fixture {name}");
    found
}

pub fn wire_form(name: &str, index: usize) -> Vec<u8> {
    lines(fixture!("wire.txt"), name)[index].clone()
}

pub fn roster_form(name: &str) -> Vec<u8> {
    lines(fixture!("roster.txt"), name).remove(0)
}

/// Canonical CBOR, as far as these forms need.
pub fn head(major: u8, value: u64) -> Vec<u8> {
    let top = major << 5;
    match value {
        0..24 => vec![top | value as u8],
        24..256 => vec![top | 24, value as u8],
        256..65536 => [&[top | 25][..], &(value as u16).to_be_bytes()].concat(),
        65536..0x1_0000_0000 => [&[top | 26][..], &(value as u32).to_be_bytes()].concat(),
        _ => [&[top | 27][..], &value.to_be_bytes()].concat(),
    }
}
pub fn uint(value: u64) -> Vec<u8> {
    head(0, value)
}
pub fn bstr(bytes: &[u8]) -> Vec<u8> {
    [head(2, bytes.len() as u64), bytes.to_vec()].concat()
}
pub fn tstr(text: &str) -> Vec<u8> {
    [head(3, text.len() as u64), text.as_bytes().to_vec()].concat()
}
pub fn array(items: &[Vec<u8>]) -> Vec<u8> {
    [head(4, items.len() as u64), items.concat()].concat()
}
pub const NULL: u8 = 0xf6;

/// A locator of any size up to the form's limit.
pub fn locator(position: u64, href: usize, quote: usize) -> Vec<u8> {
    let bytes = array(&[
        uint(23),
        uint(1),
        uint(position),
        uint(0),
        tstr(&"h".repeat(href)),
        uint(position),
        uint(position + 1),
        tstr(&"q".repeat(quote)),
    ]);
    assert!(newt_core::hub_wire::Wire::locator(&WIRE, &bytes).is_some(), "not a locator");
    bytes
}

pub fn envelope(collection: &Hash, revision: u64) -> Vec<u8> {
    envelope_after(collection, revision, revision == 1)
}

/// `first`: with no predecessor.
pub fn envelope_after(collection: &Hash, revision: u64, first: bool) -> Vec<u8> {
    let header = array(&[
        uint(20),
        uint(1),
        uint(1),
        bstr(collection),
        bstr(&[6; 16]),
        uint(revision),
        uint(0),
        if first { vec![NULL] } else { bstr(&[5; 32]) },
        array(&[uint(21), uint(2), bstr(&[4; 32])]),
    ]);
    array(&[header, bstr(&[1; 12]), bstr(&[2; 512]), bstr(&[3; 16])])
}

/// One slot's outer envelope: magic, version, sequence and checksum.
pub fn seal(slot: &mut [u8], magic: &[u8; 4], version: u32, sequence: u32) {
    slot[..4].copy_from_slice(magic);
    slot[4..8].copy_from_slice(&version.to_le_bytes());
    slot[8..12].copy_from_slice(&sequence.to_le_bytes());
    reseal(slot);
}
pub fn reseal(slot: &mut [u8]) {
    let body = slot.len() - 32;
    let sum = sha256(&slot[..body]);
    slot[body..].copy_from_slice(&sum);
}

/// A record file in memory. Every write is durable at once, the opposite of
/// the card model, where none is before a sync; `left` writes are allowed.
pub struct Memory {
    pub bytes: Vec<u8>,
    pub left: Option<usize>,
}
impl Memory {
    pub fn new(slots: [Option<&[u8]>; 2], file: usize) -> Self {
        Self { bytes: file_of(slots, file), left: None }
    }
}
impl SlotFile for Memory {
    fn begin(&mut self, _write: bool) -> Begin {
        Begin::Ready
    }
    fn end(&mut self) {}
    fn read(&mut self, sector: usize, output: &mut Sector) -> bool {
        output.copy_from_slice(&self.bytes[sector * SECTOR..][..SECTOR]);
        self.left != Some(0)
    }
    fn make(&mut self, zeros: &Sector) -> bool {
        assert_eq!(*zeros, [0; SECTOR], "a file was made from lent bytes");
        true
    }
    fn write(&mut self, sector: usize, bytes: &Sector) -> bool {
        if self.left == Some(0) {
            return false;
        }
        self.left = self.left.map(|left| left - 1);
        self.bytes[sector * SECTOR..][..SECTOR].copy_from_slice(bytes);
        true
    }
    fn commit(&mut self) -> bool {
        self.left != Some(0)
    }
    fn durable(&self) -> bool {
        true
    }
}

pub fn file_of(slots: [Option<&[u8]>; 2], file: usize) -> Vec<u8> {
    let mut bytes = vec![0; file];
    let width = (file - SECTOR) / 2;
    for (i, slot) in slots.iter().enumerate() {
        if let Some(slot) = slot {
            bytes[i * width..][..width].copy_from_slice(slot);
        }
    }
    bytes
}

pub(super) fn card_with(path: &str, bytes: Vec<u8>) -> Card {
    let mut card = Card::new();
    card.model.dirs.extend(["/sd/Newt".into(), STATE.into()]);
    card.model.files.insert(path.into(), model::File { durable: bytes.clone(), readable: bytes });
    card
}

/// The file's bytes, and that both of the model's copies agree.
pub(super) fn bytes_at(card: &Card, path: &str) -> Vec<u8> {
    let file = &card.model.files[path];
    assert!(file.durable == file.readable, "unsynced bytes");
    file.durable.clone()
}

/// Fail each card call of one write, once or from then on, with every close
/// failing too. The outcome must be true after a cold boot, and whatever a
/// later owner reads this boot must be what the cold boot reads, or Failed.
/// `write` reads what it needs, arms the faults and writes.
pub(super) fn faults<N: Copy + PartialEq + std::fmt::Debug>(
    card: &dyn Fn() -> Card,
    now: &dyn Fn(&mut Card) -> N,
    failed: N,
    new: N,
    write: &dyn Fn(&mut Card, &dyn Fn(&mut Card)) -> Saved<()>,
) {
    let once = |op, effect| (op, effect, 1);
    let mut kinds = vec![once(Op::Write, Effect::Tear(200)), once(Op::Write, Effect::Short(200))];
    for op in [Op::Open, Op::Read, Op::Write, Op::Seek, Op::Truncate, Op::Sync, Op::Fstat, Op::Stat, Op::Mkdir] {
        let effect = Effect::Errno("EIO");
        kinds.extend([once(op, effect), (op, effect, u32::MAX)]);
    }
    let files = |card: &Card| -> Vec<_> {
        let files = card.model.files.iter();
        files.map(|(path, file)| (path.clone(), file.durable.clone(), file.readable.clone())).collect()
    };
    let mut unconfirmed = 0;
    for (op, effect, count) in kinds {
        for nth in 1.. {
            let mut card = card();
            let old = now(&mut card);
            let saved = write(&mut card, &|card| {
                card.model.faults.push(Fault::new(op, nth, count, effect, 0));
                card.model.faults.push(Fault::new(Op::Close, 1, u32::MAX, Effect::Errno("EIO"), 0));
                card.model.trace.clear();
            });
            let fired = match effect {
                Effect::Short(_) => card.model.trace.iter().any(|line| line.starts_with("write") && line.ends_with("= 200")),
                _ => card.model.trace.iter().any(|line| !line.starts_with("close") && line.ends_with("= EIO")),
            };
            card.model.faults.clear();
            let before = files(&card);
            let later = now(&mut card);
            assert!(files(&card) == before, "{op:?} {nth}: a read changed the card");
            card.boot();
            let cold = now(&mut card);
            let at = format!("{op:?} {effect:?} {nth} times {count}: {saved:?}, later {later:?}, cold {cold:?}");
            assert!(later == cold || later == failed, "unsynced bytes were read: {at}");
            match saved {
                Saved::Saved(()) => assert!(cold == new, "Saved was lost: {at}"),
                Saved::NotSaved => assert!(cold == old && later == old, "not NotSaved: {at}"),
                Saved::Unconfirmed => assert!(cold == old || cold == new, "neither record: {at}"),
                Saved::Changed => panic!("nothing else writes: {at}"),
            }
            unconfirmed += u32::from(saved == Saved::Unconfirmed);
            if !fired {
                assert!(saved == Saved::Saved(()), "{at}");
                break;
            }
        }
    }
    assert!(unconfirmed > 0);
}

/// A device descriptor. Every key differs from every other device's.
pub fn device(n: u8, role: u64) -> Vec<u8> {
    let point = |fill: u8| bstr(&[&[4][..], &[fill; 32], &[n; 32]].concat());
    array(&[bstr(&[n; 16]), uint(role), point(0x51), point(0x52), bstr(&[n; 32])])
}

pub struct Core {
    pub collection: Hash,
    pub parent: Hash,
    pub kind: u64,
    pub version: u64,
    pub epoch: u64,
    /// Recipient, issuing version, wrap digest.
    pub commitments: Vec<(u8, u64, Hash)>,
    pub devices: u8,
    pub recovery: bool,
    pub manifest: bool,
}
impl Core {
    pub fn next(collection: Hash, parent: Hash, kind: u64, version: u64) -> Self {
        Self {
            collection,
            parent,
            kind,
            version,
            epoch: 0,
            commitments: Vec::new(),
            devices: 2,
            recovery: false,
            manifest: false,
        }
    }
    pub fn body(&self) -> Vec<u8> {
        let devices: Vec<_> =
            (1..=self.devices).map(|n| device(n, if n == 1 { 1 } else { 2 })).collect();
        let point = |fill: u8| bstr(&[&[4][..], &[fill; 32], &[0x70; 32]].concat());
        let recovery = array(&[bstr(&[0x70; 16]), point(0x51), point(0x52), bstr(&[0x70; 32])]);
        let core = array(&[
            uint(2),
            uint(1),
            uint(1),
            bstr(&self.collection),
            bstr(&self.parent),
            uint(self.kind),
            uint(self.version),
            uint(self.epoch),
            array(&devices),
            if self.recovery { recovery } else { vec![NULL] },
        ]);
        let rows: Vec<_> = self
            .commitments
            .iter()
            .map(|(id, version, digest)| array(&[bstr(&[*id; 16]), uint(*version), bstr(digest)]))
            .collect();
        let manifest = if self.manifest { wire_form("RotationManifest", 0) } else { vec![NULL] };
        let body = array(&[uint(3), core, array(&rows), manifest]);
        assert!(newt_core::hub_wire::Wire::body(&WIRE, &body).is_some(), "not a signed body");
        body
    }
}
pub fn signed(body: &[u8]) -> Vec<u8> {
    array(&[uint(4), body.to_vec(), bstr(&[8; 64])])
}
pub fn genesis(n: u8) -> Vec<u8> {
    array(&[uint(1), uint(1), uint(1), device(n, 1)])
}
pub fn wrap(recipient: u8, version: u64) -> Vec<u8> {
    let header = array(&[
        uint(5),
        bstr(&[9; 32]),
        uint(version),
        uint(0),
        bstr(&[7; 32]),
        uint(1),
        bstr(&[recipient; 16]),
        uint(2),
        bstr(&[recipient; 32]),
    ]);
    array(&[uint(7), header, bstr(&[0x21; 32]), bstr(&[0x22; 86])])
}
pub fn transcript(collection: &Hash, version: u64, epoch: u64, host: usize) -> Vec<u8> {
    let label = "a".repeat(63);
    let host = [label.as_str(); 4].join(".")[..host].to_string();
    let origin = format!("https://{host}");
    let start = array(&[
        uint(9),
        uint(1),
        uint(1),
        bstr(&[0x31; 32]),
        bstr(&[0x32; 32]),
        uint(1),
        uint(2),
        tstr(&origin),
        array(&[uint(27), tstr(&origin), bstr(&[0x33; 32])]),
        bstr(collection),
        bstr(&[0x34; 32]),
        uint(version),
        uint(epoch),
        device(1, 1),
        device(2, 2),
    ]);
    array(&[start, bstr(&[0x35; 32]), bstr(&[0x36; 32]), bstr(&[0x37; 32])])
}

/// Copy the one `extension` file off the card, under its own name.
pub(super) fn export(card: &Card, extension: &str) {
    let paths: Vec<_> = card.model.files.keys().filter(|path| path.ends_with(extension)).collect();
    let [path] = paths[..] else { panic!("{paths:?}") };
    let out = std::path::PathBuf::from(std::env::var("HUB_RECORD_OUT").unwrap());
    std::fs::write(out.join(path.rsplit('/').next().unwrap()), bytes_at(card, path)).unwrap();
}
