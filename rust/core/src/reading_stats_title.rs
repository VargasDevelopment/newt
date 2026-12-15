// SPDX-License-Identifier: MIT
//! Optional label and content identity for an exact EPUB revision.
//! Book facts stay NWTB v1 so older firmware can hand over the Stats lease.
use super::{StatsBackend, StatsEffects, StatsLoad, StatsSave, StatsStore, Slots, digest_namespace, load, save_slots};
use crate::{reading_stats::StatsDigest, wire::put32};

const MAGIC: u32 = u32::from_le_bytes(*b"NWTL");
const BYTES: usize = 232;
const TITLE: usize = 80;
const AUTHOR: usize = 176;
const END: usize = BYTES - 4;

// Keep a complete UTF-8 prefix. Track its last non-space character so
// truncation at a word boundary cannot leave trailing whitespace.
fn text(bytes: &[u8], capacity: usize) -> Option<&[u8]> {
    // The XML capture can end inside a scalar. The wire reader additionally
    // requires the returned length to match the entire declared field.
    let value = match core::str::from_utf8(bytes) {
        Ok(value) => value,
        Err(e) if e.error_len().is_none() => core::str::from_utf8(&bytes[..e.valid_up_to()]).ok()?,
        Err(_) => return None,
    };
    let mut start = 0;
    let mut end = 0;
    for (at, c) in value.char_indices() {
        if c.is_control() && !matches!(c, '\n' | '\r' | '\t') { return None; }
        if c.is_whitespace() { continue; }
        if end == 0 { start = at; }
        let next = at + c.len_utf8();
        if next - start > capacity { break; }
        end = next;
    }
    bytes.get(start..end)
}

fn field(bytes: &[u8], length: u8) -> Option<&[u8]> {
    let (value, padding) = bytes.split_at_checked(usize::from(length))?;
    (padding.iter().all(|&b| b == 0) && !value.iter().any(|&b| b < 32)
        && text(value, bytes.len())?.len() == value.len()).then_some(value)
}

// The shared slot reader checks size, version, magic and FNV before this.
fn decode<'a>(bytes: &'a [u8], digest: &StatsDigest) -> Option<(&'a [u8], &'a [u8])> {
    // Unknown model/ID pairs remain opaque and still supply a display label.
    if *digest == [0; 32] || bytes[12..44] != *digest || bytes[45] == 0 || bytes[47] != 0
        || (bytes[44] == 0) != bytes[48..TITLE].iter().all(|&b| b == 0) {
        return None;
    }
    Some((field(&bytes[TITLE..AUTHOR], bytes[45])?, field(&bytes[AUTHOR..END], bytes[46])?))
}

fn copy(out: &mut [u8], bytes: &[u8]) -> u8 {
    let Some(part) = text(bytes, out.len()) else { return 0 };
    // OPF fields can span lines. Keep the wire and the displayed label single-line.
    for (to, &from) in out.iter_mut().zip(part) {
        *to = if from < 32 { b' ' } else { from };
    }
    part.len() as u8
}

/// A title can outlive the XML scratch loan. Keep the original display
/// fields verbatim when backfilling a model-zero record.
pub struct StatsTitle([u8; BYTES]);

impl StatsTitle {
    pub fn new(digest: &StatsDigest, title: &[u8], author: &[u8]) -> Self {
        let mut bytes = [0; BYTES];
        put32(&mut bytes, 0, MAGIC);
        put32(&mut bytes, 4, 1);
        bytes[12..44].copy_from_slice(digest);
        bytes[45] = copy(&mut bytes[TITLE..AUTHOR], title);
        bytes[46] = copy(&mut bytes[AUTHOR..END], author);
        Self(bytes)
    }
    pub fn has_title(&self) -> bool { self.0[45] != 0 }
    pub fn has_identity(&self) -> bool { self.0[44] != 0 }

    pub fn set_content_id_v2(&mut self, id: &StatsDigest) {
        if !self.has_identity() && *id != [0; 32] {
            self.0[44] = crate::progress::COUNTING_MODEL as u8;
            self.0[48..TITLE].copy_from_slice(id);
        }
    }
}

impl<B: StatsBackend> StatsStore<'_, B> {
    // Keep the slot buffers out of both the live lookup and the parser frames.
    #[inline(never)]
    fn read_title(&mut self, digest: &StatsDigest, loaded: &mut dyn FnMut(&[u8])) -> StatsLoad {
        load::<BYTES>(
            self.store, digest_namespace(digest, *b"st").as_str(), MAGIC,
            |bytes| decode(bytes, digest).is_some(), loaded,
        )
    }

    pub fn load_title_record(&mut self, digest: &StatsDigest, out: &mut StatsTitle) -> StatsLoad {
        self.read_title(digest, &mut |bytes| out.0.copy_from_slice(bytes))
    }

    pub fn load_title(&mut self, digest: &StatsDigest, show: &mut dyn FnMut(&[u8], &[u8])) -> StatsLoad {
        self.read_title(digest, &mut |bytes| {
            if let Some((title, author)) = decode(bytes, digest) { show(title, author); }
        })
    }

    #[inline(never)]
    pub fn save_title(&mut self, _effects: &StatsEffects, title: &mut StatsTitle) -> StatsSave {
        let bytes = &mut title.0;
        let Some(&digest) = bytes[12..44].first_chunk::<32>() else { return StatsSave::Corrupt; };
        if digest == [0; 32] || bytes[45] == 0 { return StatsSave::Corrupt; }
        let mut slots = [[0; BYTES]; 2];
        save_slots(self.store, digest_namespace(&digest, *b"st").as_str(), MAGIC,
            &|bytes| decode(bytes, &digest).is_some(), bytes, Slots::new(&mut slots))
    }
}
