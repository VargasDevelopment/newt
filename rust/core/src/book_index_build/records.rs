//! Stream codecs; wire sizes do not inherit the host's alignment.
use crate::book_index::{Member, get16, get32, get64};

/// One little-endian unsigned key field, `bits` wide at byte `at`; zero bits
/// is an absent field that reads as 0.
#[derive(Clone, Copy)]
pub(super) struct Field { at: u8, bits: u8 }
impl Field {
    const ABSENT: Self = Self { at: 0, bits: 0 };
    const fn u64(at: u8) -> Self { Self { at, bits: 64 } }
    const fn u32(at: u8) -> Self { Self { at, bits: 32 } }
    // One bounds check per field: with a runtime offset the compiler cannot
    // fold get32's per-byte checks, which made sort and merge ~30% slower.
    fn read(self, b: &[u8]) -> u64 {
        let at = usize::from(self.at);
        match self.bits {
            0 => 0,
            64 => { let mut w = [0; 8]; w.copy_from_slice(&b[at..at + 8]); u64::from_le_bytes(w) }
            bits => { let mut w = [0; 4]; w.copy_from_slice(&b[at..at + 4]); u64::from(u32::from_le_bytes(w)) & (u64::MAX >> (64 - bits)) }
        }
    }
}
/// One encoded form: its width and where its (primary, secondary) key sits.
#[derive(Clone, Copy)]
pub(super) struct Shape { pub bytes: usize, key: [Field; 2] }
impl Shape {
    pub fn key(self, b: &[u8]) -> (u64, u64) { (self.key[0].read(b), self.key[1].read(b)) }
}
/// A stream's run tag and its wire and resident forms. Sort and merge read
/// keys through this at run time, so they are compiled once for every stream.
#[derive(Clone, Copy)]
pub(super) struct Layout { pub kind: u32, pub wire: Shape, pub memory: Shape }
impl Layout {
    const fn new(kind: u32, bytes: usize, key: [Field; 2]) -> Self {
        let shape = Shape { bytes, key };
        Self { kind, wire: shape, memory: shape }
    }
    pub fn shape(self, memory: bool) -> Shape { if memory { self.memory } else { self.wire } }
}

/// `LAYOUT`'s keys must order records exactly as their fields do; the codec
/// tests pin each offset.
pub(super) trait Record: Copy {
    const LAYOUT: Layout;
    const BYTES: usize = Self::LAYOUT.wire.bytes;
    fn decode(bytes: &[u8]) -> Self;
    fn encode(self, bytes: &mut [u8]);
    fn memory_decode(bytes: &[u8]) -> Self { Self::decode(bytes) }
    fn memory_encode(self, bytes: &mut [u8]) { self.encode(bytes); }
    fn read(bytes: &[u8], memory: bool) -> Self { if memory { Self::memory_decode(bytes) } else { Self::decode(bytes) } }
}
impl Record for Member {
    const LAYOUT: Layout = Layout::new(0, 24, [Field::u64(0), Field::ABSENT]);
    fn decode(b: &[u8]) -> Self {
        Self { hash: get64(b, 0), local_offset: get32(b, 8), compressed: get32(b, 12),
            uncompressed: get32(b, 16), method: get16(b, 20),
            flags: get16(b, 22), contents_spine: crate::book_index::NONE }
    }
    fn encode(self, b: &mut [u8]) {
        b[..8].copy_from_slice(&self.hash.to_le_bytes()); b[8..12].copy_from_slice(&self.local_offset.to_le_bytes());
        b[12..16].copy_from_slice(&self.compressed.to_le_bytes()); b[16..20].copy_from_slice(&self.uncompressed.to_le_bytes());
        b[20..22].copy_from_slice(&self.method.to_le_bytes()); b[22..24].copy_from_slice(&self.flags.to_le_bytes());
    }
}
#[derive(Clone, Copy)]
pub(super) struct Item { pub id: u64, pub href: u64, pub sequence: u32, pub flags: u32 }
impl Record for Item {
    const LAYOUT: Layout = Layout::new(1, 24, [Field::u64(0), Field::u32(16)]);
    fn decode(b: &[u8]) -> Self { Self { id: get64(b, 0), href: get64(b, 8), sequence: get32(b, 16), flags: get32(b, 20) } }
    fn encode(self, b: &mut [u8]) {
        b[..8].copy_from_slice(&self.id.to_le_bytes()); b[8..16].copy_from_slice(&self.href.to_le_bytes());
        b[16..20].copy_from_slice(&self.sequence.to_le_bytes()); b[20..24].copy_from_slice(&self.flags.to_le_bytes());
    }
}
/// Same 24-byte items, re-sorted by href after the idref join ends.
#[derive(Clone, Copy)]
pub(super) struct StyleItem(pub Item);
impl Record for StyleItem {
    const LAYOUT: Layout = Layout::new(Item::LAYOUT.kind, Item::BYTES, [Field::u64(8), Field::u32(16)]);
    fn decode(b: &[u8]) -> Self { Self(Item::decode(b)) }
    fn encode(self, b: &mut [u8]) { self.0.encode(b); }
}
#[derive(Clone, Copy)]
pub(super) struct Reference { pub id: u64, pub position: u32 }
impl Record for Reference {
    const LAYOUT: Layout = Layout::new(2, 12, [Field::u64(0), Field::u32(8)]);
    fn decode(b: &[u8]) -> Self { Self { id: get64(b, 0), position: get32(b, 8) } }
    fn encode(self, b: &mut [u8]) { b[..8].copy_from_slice(&self.id.to_le_bytes()); b[8..12].copy_from_slice(&self.position.to_le_bytes()); }
}
#[derive(Clone, Copy)]
pub(super) struct Joined { pub href: u64, pub position: u32, pub text: bool }
impl Record for Joined {
    // The raw position is bounded to 15 bits, leaving a bit for text. Keeping
    // resident J1 the size of R lets an in-place join handle arbitrary repeats.
    // Its resident key masks the text bit off, so both forms sort alike.
    const LAYOUT: Layout = Layout {
        memory: Shape { bytes: 12, key: [Field::u64(0), Field { at: 8, bits: 31 }] },
        ..Layout::new(3, 16, [Field::u64(0), Field::u32(8)])
    };
    fn decode(b: &[u8]) -> Self { Self { href: get64(b, 0), position: get32(b, 8), text: get32(b, 12) != 0 } }
    fn encode(self, b: &mut [u8]) {
        b[..8].copy_from_slice(&self.href.to_le_bytes()); b[8..12].copy_from_slice(&self.position.to_le_bytes());
        b[12..16].copy_from_slice(&u32::from(self.text).to_le_bytes());
    }
    fn memory_decode(b: &[u8]) -> Self {
        let packed = get32(b, 8);
        Self { href: get64(b, 0), position: packed & 0x7fff_ffff, text: packed >> 31 != 0 }
    }
    fn memory_encode(self, b: &mut [u8]) {
        b[..8].copy_from_slice(&self.href.to_le_bytes());
        b[8..12].copy_from_slice(&(self.position | u32::from(self.text) << 31).to_le_bytes());
    }
}
#[derive(Clone, Copy)]
pub(super) struct First { pub rank: u32, pub position: u32 }
impl Record for First {
    const LAYOUT: Layout = Layout::new(4, 8, [Field::u32(0), Field::ABSENT]);
    fn decode(b: &[u8]) -> Self { Self { rank: get32(b, 0), position: get32(b, 4) } }
    fn encode(self, b: &mut [u8]) { b[..4].copy_from_slice(&self.rank.to_le_bytes()); b[4..8].copy_from_slice(&self.position.to_le_bytes()); }
}
#[derive(Clone, Copy)]
pub(super) struct Spine { pub position: u32, pub member: u32, pub weight: u32 }
impl Record for Spine {
    const LAYOUT: Layout = Layout::new(5, 12, [Field::u32(0), Field::ABSENT]);
    fn decode(b: &[u8]) -> Self { Self { position: get32(b, 0), member: get32(b, 4), weight: get32(b, 8) } }
    fn encode(self, b: &mut [u8]) {
        b[..4].copy_from_slice(&self.position.to_le_bytes()); b[4..8].copy_from_slice(&self.member.to_le_bytes());
        b[8..12].copy_from_slice(&self.weight.to_le_bytes());
    }
}
/// Each run tag indexes its stream's layout, so header checks and forward
/// scans size runs exactly as the codecs write them.
const STREAMS: [Layout; 6] = [Member::LAYOUT, Item::LAYOUT, Reference::LAYOUT, Joined::LAYOUT, First::LAYOUT, Spine::LAYOUT];
const _: () = {
    let mut kind = 0;
    while kind < STREAMS.len() { assert!(STREAMS[kind].kind as usize == kind); kind += 1; }
};
pub(super) fn wire_bytes(kind: u32) -> Option<usize> { STREAMS.get(kind as usize).map(|layout| layout.wire.bytes) }
