use newt_core::durable::*;
use std::cell::Cell;

#[cfg_attr(not(feature = "hub"), allow(dead_code))] // Full matrix needs save_encoded.
#[derive(Clone, Copy, Debug)]
enum Slot {
    Missing,
    Value(u32, u32),
    Torn,
    Unknown,
    Oversized,
    ReadError,
}
impl Slot {
    fn read(self, out: &mut [u8]) -> BlobRead {
        let encoded = out.try_into().unwrap();
        match self {
            Self::Missing => BlobRead::Missing,
            Self::Value(sequence, value) => {
                assert!(TimeZoneCodec::encode(value, sequence, encoded));
                BlobRead::Present(20)
            }
            Self::Torn => {
                assert!(TimeZoneCodec::encode(4, 7, encoded));
                out[16] ^= 1;
                BlobRead::Present(20)
            }
            Self::Unknown => BlobRead::Present(20),
            Self::Oversized => BlobRead::Present(21),
            Self::ReadError => BlobRead::Failed,
        }
    }
}

#[cfg_attr(not(feature = "hub"), allow(dead_code))] // Full matrix needs save_encoded.
#[derive(Clone, Copy, Debug)]
enum Writes {
    Normal,
    LostAck,
    Unsynced,
    BadReadback,
}

#[derive(Debug, PartialEq, Eq)]
enum Call {
    Begin,
    Read(usize),
    Put(usize, [u8; 20]),
    Verify(usize),
    Durable,
    End,
}

struct BackendTrace {
    slots: [Slot; 2],
    calls: std::cell::RefCell<Vec<Call>>,
    open: StorageOpen,
    durable: bool,
    writes: Writes,
}

impl BackendTrace {
    fn new(slots: [Slot; 2]) -> Self {
        Self {
            slots,
            calls: Default::default(),
            open: StorageOpen::Opened,
            durable: true,
            writes: Writes::Normal,
        }
    }

    fn record(&self, call: Call) {
        self.calls.borrow_mut().push(call);
    }
}

impl Backend for BackendTrace {
    fn begin(&mut self, namespace: &str, readonly: bool) -> StorageOpen {
        assert_eq!(namespace, TimeZoneCodec::NAMESPACE);
        assert!(!readonly);
        self.record(Call::Begin);
        self.open
    }
    fn end(&mut self) {
        self.record(Call::End);
    }
    fn read_blob(&mut self, key: &str, output: &mut [u8]) -> BlobRead {
        let i = SLOT_KEYS.iter().position(|k| *k == key).unwrap();
        self.record(Call::Read(i));
        self.slots[i].read(output)
    }
    fn put_bytes(&mut self, _: DurableWrite, key: &str, bytes: &[u8]) -> usize {
        let i = SLOT_KEYS.iter().position(|k| *k == key).unwrap();
        self.record(Call::Put(i, bytes.try_into().unwrap()));
        match self.writes {
            Writes::Normal | Writes::BadReadback => bytes.len(),
            Writes::LostAck | Writes::Unsynced => 0,
        }
    }
    fn readback_bytes(&mut self, key: &str, expected: &[u8], output: &mut [u8]) -> BlobRead {
        let i = SLOT_KEYS.iter().position(|k| *k == key).unwrap();
        self.record(Call::Verify(i));
        output.copy_from_slice(expected);
        if matches!(self.writes, Writes::BadReadback) {
            output[0] ^= 1;
        }
        BlobRead::Present(output.len())
    }
    fn readback_durable(&self) -> bool {
        self.record(Call::Durable);
        self.durable && !matches!(self.writes, Writes::Unsynced)
    }
}

#[test]
fn shipping_admission_and_write_order() {
    let mut backend = BackendTrace::new([Slot::Value(u32::MAX, 3), Slot::Torn]);
    let gate_calls = Cell::new(0);
    let quiet = Cell::new(false);
    let mut gate = || {
        gate_calls.set(gate_calls.get() + 1);
        quiet.get()
    };
    let mut admission = Admission { quiet: Some(&mut gate), entered: false, deferred: false };
    let mut save = |value| {
        RecordStore::<_, TimeZoneCodec, 20, false>::new(&mut backend)
            .save_admitted(value, &mut admission)
    };
    assert_eq!(save(15), Commit::Unconfirmed);
    assert_eq!(gate_calls.get(), 0, "invalid value bypasses admission");
    assert_eq!(save(3), Commit::Unconfirmed);
    assert_eq!(gate_calls.get(), 1);
    quiet.set(true);
    assert_eq!(save(3), Commit::Saved);
    assert_eq!(gate_calls.get(), 2);
    assert!(admission.entered && admission.deferred);
    let mut encoded = [0; 20];
    assert!(TimeZoneCodec::encode(3, 0, &mut encoded));
    assert_eq!(
        backend.calls.into_inner(),
        [Call::Begin, Call::Read(0), Call::Read(1), Call::Put(1, encoded), Call::Verify(1), Call::End],
        "strict shipping saves repair a torn companion and wrap the chosen sequence",
    );
}

#[cfg(feature = "hub")]
struct ReplaceDamaged;
#[cfg(feature = "hub")]
impl Codec<20> for ReplaceDamaged {
    type Value = u32;
    const NAMESPACE: &'static str = TimeZoneCodec::NAMESPACE;
    const REPLACE_DAMAGED: bool = true;
    fn known(bytes: &[u8]) -> bool { TimeZoneCodec::known(bytes) }
    fn decode(bytes: &[u8]) -> Option<u32> { TimeZoneCodec::decode(bytes) }
    fn encode(value: u32, sequence: u32, bytes: &mut [u8; 20]) -> bool {
        TimeZoneCodec::encode(value, sequence, bytes)
    }
}

#[cfg(feature = "hub")]
fn compare<C: Codec<20, Value = u32>, const ALLOW_TORN: bool>() {
    use Slot::*;
    let states = [
        Missing, Torn, Unknown, Oversized, ReadError, Value(0, 1), Value(0, 2),
        Value(1, 1), Value(u32::MAX, 2), Value(0x8000_0000, 1),
    ];
    for first in states {
        for second in states {
            for writes in [Writes::Normal, Writes::LostAck, Writes::Unsynced, Writes::BadReadback] {
                for (open, durable) in [
                    (StorageOpen::Opened, true), (StorageOpen::Opened, false),
                    (StorageOpen::Failed, true),
                ] {
                    let make = || BackendTrace { open, durable, writes, ..BackendTrace::new([first, second]) };
                    let mut previous = make();
                    let mut direct = make();
                    let expected = RecordStore::<_, C, 20, ALLOW_TORN>::new(&mut previous).save(1);
                    let actual = RecordStore::<_, C, 20, ALLOW_TORN>::new(&mut direct)
                        .save_encoded(|out| assert!(C::encode(1, 0, out)));
                    assert_eq!(actual, expected, "{first:?} {second:?} {writes:?}");
                    assert_eq!(direct.calls.into_inner(), previous.calls.into_inner(),
                        "{first:?} {second:?} {writes:?}: same calls and bytes");
                }
            }
        }
    }
}

#[cfg(feature = "hub")]
#[test]
fn prevalidated_save_matches_shipping_save() {
    compare::<TimeZoneCodec, true>();
    compare::<TimeZoneCodec, false>();
    compare::<ReplaceDamaged, true>();
    compare::<ReplaceDamaged, false>();
}
