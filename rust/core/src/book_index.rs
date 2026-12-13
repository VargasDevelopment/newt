//! Book index codec (NEWT-166). One block-envelope payload per verified book
//! revision: a header, every ZIP member sorted by name hash, then the spine in
//! reading order. Records have fixed sizes so a reader fetches one by position
//! instead of parsing the ZIP directory and OPF again.
#![forbid(unsafe_code)]

use crate::cache_names::Digest;
use crate::page_cache::CacheStorage;
use crate::page_envelope::MAX_PAYLOAD;
use crate::phased_metadata::BookLanguage;
use crate::zip_record_rules::EPUB_MAX_EXPANDED_BYTES;

#[path = "book_index_name.rs"]
mod file_name;
pub use file_name::{FileKind,FileName};

/// Name hashing is fixed by `SCHEMA`: FNV-1a 64 followed by fmix64.
/// Bytes after the first NUL do not participate.
pub fn name_hash(name: &[u8]) -> u64 {
    let mut hash = NameHash::new();
    hash.add(name);
    hash.finish()
}

pub(crate) struct NameHash(u64);
impl NameHash {
    pub(crate) fn new() -> Self { Self(0xcbf29ce484222325) }
    pub(crate) fn add(&mut self, bytes: &[u8]) {
        for &byte in bytes.iter().take_while(|&&b| b != 0) {
            self.0 = (self.0 ^ u64::from(byte)).wrapping_mul(0x100000001b3);
        }
    }
    pub(crate) fn finish(self) -> u64 {
        let mut h = self.0;
        h ^= h >> 33;
        h = h.wrapping_mul(0xff51afd7ed558ccd);
        h ^= h >> 33;
        h = h.wrapping_mul(0xc4ceb9fe1a85ec53);
        h ^ (h >> 33)
    }
}

/// Bump when the payload layout or meaning changes; older indexes rebuild.
pub const SCHEMA: u32 = 2;
/// ZIP bit 5 is refused by admission, so it is available in an index record.
/// Strip it before comparing with a local ZIP header.
pub const STYLESHEET: u16 = 1 << 5;
pub const HEADER_BYTES: u32 = 384;
/// Full digest position in the fixed payload header (also the envelope route).
pub const DIGEST_AT:u32=12;
/// The display title as the reader keeps it: at most 255 bytes, cut on a
/// UTF-8 boundary, NUL-terminated (`copy_display_title`).
pub const TITLE_BYTES: usize = 256;
pub const MEMBER_BYTES: u32 = 32;
/// Members one checked read scope may scan in order. A native scope allows 128
/// reads of one 4 KiB window each; 8,192 members span about 65 windows, which
/// leaves room for the scope's attach and header reads at any member count.
pub const SCAN_SCOPE_MEMBERS: u32 = 8192;
pub const SPINE_BYTES: u32 = 16;
/// 65,535 is the classic ZIP count sentinel for ZIP64.
pub const MAX_MEMBERS: u32 = 65_534;
pub const MAX_SPINE: u32 = 32_768;
/// An absent optional member or spine reference.
pub const NONE: u32 = u32::MAX;
const MAGIC: [u8; 4] = *b"NBIX";

// The largest index always fits one envelope, so no book reaches a separate
// "index too large" refusal under these limits.
const _: () = assert!(
    HEADER_BYTES as u64 + MAX_MEMBERS as u64 * MEMBER_BYTES as u64
        + MAX_SPINE as u64 * SPINE_BYTES as u64
        <= MAX_PAYLOAD as u64
);

/// What the index was built from. A mismatch means rebuild, never repair.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Identity {
    pub digest: Digest,
    /// Admission policy the book passed; bump with any admission rule change.
    pub policy: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    pub identity: Identity,
    pub members: u32,
    pub spine: u32,
    /// Sum of expanded spine member bytes, counting repeats.
    pub spine_bytes: u64,
    /// Today's navigation choice: the EPUB 3 nav when the manifest lists
    /// one, else the NCX. At most one is set; NONE for both when the chosen
    /// file is missing from the ZIP.
    pub nav: u32,
    pub ncx: u32,
    pub cover: u32,
    pub language: BookLanguage,
    pub stylesheets: bool,
    pub navigation_declared: bool,
    pub title: [u8; TITLE_BYTES],
}

/// One ZIP member, keyed by the 64-bit hash of its normalized path.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Member {
    pub hash: u64,
    pub local_offset: u32,
    pub compressed: u32,
    pub uncompressed: u32,
    pub method: u16,
    pub flags: u16,
    /// Unique readable text spine item for Contents, or NONE.
    pub contents_spine: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SpineItem {
    /// The member this item reads, or NONE when its manifest file is missing
    /// from the ZIP: the item keeps its number and fails when it opens.
    pub member: u32,
    /// Expanded spine bytes before this item; drives estimated progress.
    pub before: u64,
}

/// Payload bytes for these counts, or None outside the supported envelope.
pub const fn payload_bytes(members: u32, spine: u32) -> Option<u32> {
    if members == 0 || members > MAX_MEMBERS || spine == 0 || spine > MAX_SPINE {
        return None;
    }
    Some(HEADER_BYTES + members * MEMBER_BYTES + spine * SPINE_BYTES)
}

/// Legacy bench name, retained for migration fixtures. Product readers and
/// writers use FileName; identity comes from the full digest, never this name.
pub fn name(digest: &Digest, out: &mut [u8; 69]) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for (i, byte) in digest.iter().enumerate() {
        out[2 * i] = HEX[usize::from(byte >> 4)];
        out[2 * i + 1] = HEX[usize::from(byte & 15)];
    }
    out[64..].copy_from_slice(b".fibx");
}

pub(crate) fn get16(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}
pub(crate) fn get32(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}
pub(crate) fn get64(b: &[u8], at: usize) -> u64 {
    u64::from(get32(b, at)) | (u64::from(get32(b, at + 4)) << 32)
}
fn language_code(language: BookLanguage) -> u8 {
    BookLanguage::ALL.iter().position(|&l| l == language).unwrap_or(0) as u8
}

fn optional(value: u32, count: u32) -> bool {
    value == NONE || value < count
}

impl Header {
    pub fn payload_bytes(&self) -> Option<u32> {
        payload_bytes(self.members, self.spine)
    }
    /// Payload offset of member `index`.
    pub fn member_offset(&self, index: u32) -> Option<u32> {
        (index < self.members).then(|| HEADER_BYTES + index * MEMBER_BYTES)
    }
    /// Payload offset of spine item `index`.
    pub fn spine_offset(&self, index: u32) -> Option<u32> {
        (index < self.spine)
            .then(|| HEADER_BYTES + self.members * MEMBER_BYTES + index * SPINE_BYTES)
    }
    pub fn encode(&self, out: &mut [u8; HEADER_BYTES as usize]) {
        out.fill(0);
        out[..4].copy_from_slice(&MAGIC);
        out[4..8].copy_from_slice(&SCHEMA.to_le_bytes());
        out[8..12].copy_from_slice(&self.identity.policy.to_le_bytes());
        out[12..44].copy_from_slice(&self.identity.digest);
        out[44..48].copy_from_slice(&self.members.to_le_bytes());
        out[48..52].copy_from_slice(&self.spine.to_le_bytes());
        out[52..60].copy_from_slice(&self.spine_bytes.to_le_bytes());
        out[60..64].copy_from_slice(&self.nav.to_le_bytes());
        out[64..68].copy_from_slice(&self.ncx.to_le_bytes());
        out[68..72].copy_from_slice(&self.cover.to_le_bytes());
        out[72] = language_code(self.language);
        out[73] = u8::from(self.stylesheets) | (u8::from(self.navigation_declared) << 1);
        out[80..80 + TITLE_BYTES].copy_from_slice(&self.title);
    }
    /// The title bytes before its NUL.
    pub fn title(&self) -> &[u8] {
        let end = self.title.iter().position(|&b| b == 0).unwrap_or(TITLE_BYTES);
        &self.title[..end]
    }
    /// None unless the header is this schema, built for `expected`, and its
    /// counts describe exactly `payload` bytes.
    #[inline(always)]
    pub fn decode(input: &[u8; HEADER_BYTES as usize], expected: &Identity, payload: u32) -> Option<Self> {
        let members = get32(input, 44);
        let spine = get32(input, 48);
        let spine_bytes = get64(input, 52);
        let nav = get32(input, 60);
        let ncx = get32(input, 64);
        let cover = get32(input, 68);
        let language = BookLanguage::ALL.get(usize::from(input[72])).copied()?;
        // Validate the encoded title before copying it into the returned header.
        let title = &input[80..80 + TITLE_BYTES];
        let end = title.iter().position(|&b| b == 0).unwrap_or(TITLE_BYTES);
        let title_valid = end != 0 && end < TITLE_BYTES
            && core::str::from_utf8(&title[..end]).is_ok()
            && title[end..].iter().all(|&b| b == 0);
        let valid = input[..4] == MAGIC
            && get32(input, 4) == SCHEMA
            && input[12..44] == expected.digest
            && get32(input, 8) == expected.policy
            && payload_bytes(members, spine) == Some(payload)
            && spine_bytes <= EPUB_MAX_EXPANDED_BYTES
            && [nav, ncx, cover].iter().all(|&m| optional(m, members))
            && (nav == NONE || ncx == NONE)
            && title_valid
            && input[73] & !3 == 0
            && input[74..80].iter().all(|&b| b == 0)
            && input[80 + TITLE_BYTES..].iter().all(|&b| b == 0);
        if !valid { return None; }
        Some(Self {
            identity: *expected, members, spine, spine_bytes, nav, ncx, cover, language,
            stylesheets: input[73] & 1 != 0,
            navigation_declared: input[73] & 2 != 0,
            title: title.try_into().ok()?,
        })
    }
}

impl Member {
    pub fn stylesheet(&self) -> bool { self.flags & STYLESHEET != 0 }
    pub fn zip_flags(&self) -> u16 { self.flags & !STYLESHEET }
    pub fn encode(&self, out: &mut [u8; MEMBER_BYTES as usize]) {
        out.fill(0);
        out[..8].copy_from_slice(&self.hash.to_le_bytes());
        out[8..12].copy_from_slice(&self.local_offset.to_le_bytes());
        out[12..16].copy_from_slice(&self.compressed.to_le_bytes());
        out[16..20].copy_from_slice(&self.uncompressed.to_le_bytes());
        out[20..22].copy_from_slice(&self.method.to_le_bytes());
        out[22..24].copy_from_slice(&self.flags.to_le_bytes());
        out[24..28].copy_from_slice(&self.contents_spine.to_le_bytes());
    }
    pub fn decode(input: &[u8; MEMBER_BYTES as usize], header: &Header) -> Option<Self> {
        let member = Self {
            hash: get64(input, 0),
            local_offset: get32(input, 8),
            compressed: get32(input, 12),
            uncompressed: get32(input, 16),
            method: get16(input, 20),
            flags: get16(input, 22),
            contents_spine: get32(input, 24),
        };
        (optional(member.contents_spine, header.spine) && input[28..].iter().all(|&b| b == 0))
            .then_some(member)
    }
}

impl SpineItem {
    pub fn encode(&self, out: &mut [u8; SPINE_BYTES as usize]) {
        out.fill(0);
        out[..4].copy_from_slice(&self.member.to_le_bytes());
        out[4..12].copy_from_slice(&self.before.to_le_bytes());
    }
    /// Empty chapters may sit at the end, so `before` may equal the total.
    pub fn decode(input: &[u8; SPINE_BYTES as usize], header: &Header) -> Option<Self> {
        let item = Self { member: get32(input, 0), before: get64(input, 4) };
        (optional(item.member, header.members) && item.before <= header.spine_bytes
            && input[12..].iter().all(|&b| b == 0))
            .then_some(item)
    }
}

/// Why a write stopped. Only `Storage` is a card fault: `Collision` refuses
/// the book, and `Invalid` is a builder bug the writer will not publish.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WriteError {
    Storage,
    /// Two members share a name hash: a duplicate ZIP name or a 64-bit collision.
    Collision,
    /// A record out of order, outside its bounds, or beyond the header counts.
    Invalid,
}

/// Streams one index in payload order (header, members by ascending hash,
/// spine) and publishes it at `finish`. Every record passes the reader's own
/// decode first, so a published index never fails it. A failed writer is
/// consumed; the store releases its temporary on the next write or close,
/// and the census sweeps any leftover.
pub struct Writer<'b> {
    header: Header,
    buffer: &'b mut [u8],
    used: usize,
    members: u32,
    spine: u32,
    last_hash: u64,
    last_before: u64,
}

impl<'b> Writer<'b> {
    /// `buffer` batches records into fewer card writes; it must hold a header.
    pub fn begin<S: CacheStorage + ?Sized>(
        s: &mut S,
        header: Header,
        buffer: &'b mut [u8],
    ) -> Result<Self, WriteError> {
        let mut bytes = [0; HEADER_BYTES as usize];
        header.encode(&mut bytes);
        let payload = header.payload_bytes().ok_or(WriteError::Invalid)?;
        if buffer.len() < bytes.len() || Header::decode(&bytes, &header.identity, payload) != Some(header) {
            return Err(WriteError::Invalid);
        }
        let file=*FileName::new(&header.identity.digest,FileKind::Index).as_bytes();
        if !s.begin_write_sized(&file, payload) {
            return Err(WriteError::Storage);
        }
        buffer[..bytes.len()].copy_from_slice(&bytes);
        Ok(Self { header, buffer, used: bytes.len(), members: 0, spine: 0, last_hash: 0, last_before: 0 })
    }
    pub fn member<S: CacheStorage + ?Sized>(mut self, s: &mut S, member: Member) -> Result<Self, WriteError> {
        let mut bytes = [0; MEMBER_BYTES as usize];
        member.encode(&mut bytes);
        if self.members == self.header.members || Member::decode(&bytes, &self.header) != Some(member) {
            return Err(WriteError::Invalid);
        }
        if self.members > 0 && member.hash <= self.last_hash {
            return Err(if member.hash == self.last_hash { WriteError::Collision } else { WriteError::Invalid });
        }
        self.last_hash = member.hash;
        self.members += 1;
        self.put(s, &bytes)
    }
    /// Spine items follow every member; `before` never decreases.
    pub fn spine<S: CacheStorage + ?Sized>(mut self, s: &mut S, item: SpineItem) -> Result<Self, WriteError> {
        let mut bytes = [0; SPINE_BYTES as usize];
        item.encode(&mut bytes);
        if self.members != self.header.members
            || self.spine == self.header.spine
            || item.before < self.last_before
            || SpineItem::decode(&bytes, &self.header) != Some(item)
        {
            return Err(WriteError::Invalid);
        }
        self.last_before = item.before;
        self.spine += 1;
        self.put(s, &bytes)
    }
    /// `receipt_live` is the store's final destination check before publication.
    pub fn finish<S: CacheStorage + ?Sized>(
        mut self,
        s: &mut S,
        receipt_live: &mut dyn FnMut() -> bool,
    ) -> Result<(), WriteError> {
        if self.members != self.header.members || self.spine != self.header.spine {
            return Err(WriteError::Invalid);
        }
        self.flush(s)?;
        if s.end_write_checked(receipt_live, None) { Ok(()) } else { Err(WriteError::Storage) }
    }
    fn put<S: CacheStorage + ?Sized>(mut self, s: &mut S, bytes: &[u8]) -> Result<Self, WriteError> {
        if self.buffer.len() - self.used < bytes.len() {
            self.flush(s)?;
        }
        self.buffer[self.used..self.used + bytes.len()].copy_from_slice(bytes);
        self.used += bytes.len();
        Ok(self)
    }
    fn flush<S: CacheStorage + ?Sized>(&mut self, s: &mut S) -> Result<(), WriteError> {
        let written = self.used == 0 || s.write(&self.buffer[..self.used]);
        self.used = 0;
        if written { Ok(()) } else { Err(WriteError::Storage) }
    }
}

/// The store could not return a record the header promised; on a verified
/// envelope that means a card fault or damage, so the caller rebuilds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Unreadable;

/// A checked header; records are read on demand through the same store.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reader {
    header: Header,
    name: [u8; 12],
}

impl Reader {
    /// None for a missing, damaged, stale or foreign index: rebuild it.
    #[inline(never)]
    pub fn open<S: CacheStorage + ?Sized>(s: &mut S, identity: &Identity) -> Option<Self> {
        let file=*FileName::new(&identity.digest,FileKind::Index).as_bytes();
        let payload = u32::try_from(s.file_size(&file)).ok()?;
        let mut bytes = [0; HEADER_BYTES as usize];
        read_exact(s, &file, 0, &mut bytes)?;
        let header = Header::decode(&bytes, identity, payload)?;
        Some(Self { header, name: file })
    }
    pub fn header(&self) -> &Header {
        &self.header
    }
    /// None when unreadable or past the header's member count.
    pub fn member<S: CacheStorage + ?Sized>(&self, s: &mut S, index: u32) -> Option<Member> {
        let mut bytes = [0; MEMBER_BYTES as usize];
        read_exact(s, &self.name, self.header.member_offset(index)?, &mut bytes)?;
        Member::decode(&bytes, &self.header)
    }
    /// None when unreadable or past the header's spine count.
    pub fn spine<S: CacheStorage + ?Sized>(&self, s: &mut S, index: u32) -> Option<SpineItem> {
        let mut bytes = [0; SPINE_BYTES as usize];
        read_exact(s, &self.name, self.header.spine_offset(index)?, &mut bytes)?;
        SpineItem::decode(&bytes, &self.header)
    }
    /// Binary search by name hash. A hit only matches the hash; the caller
    /// still compares the member's local name before trusting it.
    pub fn find<S: CacheStorage + ?Sized>(&self, s: &mut S, hash: u64) -> Result<Option<(u32, Member)>, Unreadable> {
        let (mut low, mut high) = (0, self.header.members);
        while low < high {
            let middle = low + (high - low) / 2;
            let member = self.member(s, middle).ok_or(Unreadable)?;
            match member.hash.cmp(&hash) {
                core::cmp::Ordering::Less => low = middle + 1,
                core::cmp::Ordering::Greater => high = middle,
                core::cmp::Ordering::Equal => return Ok(Some((middle, member))),
            }
        }
        Ok(None)
    }
}

fn read_exact<S: CacheStorage + ?Sized>(s: &mut S, file: &[u8], offset: u32, out: &mut [u8]) -> Option<()> {
    (s.read_at(file, offset, out) == out.len() as i32).then_some(())
}

#[cfg(test)]
#[path = "book_index_tests.rs"]
mod tests;
