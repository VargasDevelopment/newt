// SPDX-License-Identifier: MIT
//! Optional display metadata for one exact EPUB revision. Book facts stay
//! NWTB v1 so older firmware can still hand over the active Stats lease.
use super::{StatsBackend, StatsEffects, StatsLoad, StatsSave, StatsStore, digest_namespace, load, save};
use crate::{reading_stats::StatsDigest, wire::put32};

const MAGIC: u32 = u32::from_le_bytes(*b"NWTL");
const BYTES: usize = 232;
const TITLE: usize = 80;
const AUTHOR: usize = 176;
const END: usize = BYTES - 4;

fn text(bytes: &[u8]) -> Option<&str> {
    let value = core::str::from_utf8(bytes).ok()?.trim();
    (!value.chars().any(char::is_control)).then_some(value)
}

fn field(bytes: &[u8], length: u8) -> Option<&[u8]> {
    let (value, padding) = bytes.split_at_checked(usize::from(length))?;
    (padding.iter().all(|&b| b == 0) && text(value)?.len() == value.len()).then_some(value)
}

// The shared slot reader checks size, version, magic and FNV before this.
fn decode<'a>(bytes: &'a [u8], digest: &StatsDigest) -> Option<(&'a [u8], &'a [u8])> {
    // Model, flags and the reserved content_id_v2 are absent in this writer.
    if *digest == [0; 32] || bytes[12..44] != *digest || bytes[44] != 0 || bytes[45] == 0
        || bytes[47..TITLE].iter().any(|&b| b != 0) {
        return None;
    }
    Some((field(&bytes[TITLE..AUTHOR], bytes[45])?, field(&bytes[AUTHOR..END], bytes[46])?))
}

fn copy(out: &mut [u8], bytes: &[u8]) -> u8 {
    let Some(value) = text(bytes) else { return 0 };
    let part = value[..value.floor_char_boundary(out.len())].trim_end().as_bytes();
    out[..part.len()].copy_from_slice(part);
    part.len() as u8
}

impl<B: StatsBackend> StatsStore<'_, B> {
    pub fn load_title(&mut self, digest: &StatsDigest, show: impl FnOnce(&[u8], &[u8])) -> StatsLoad {
        load::<BYTES>(
            self.store, digest_namespace(digest, *b"st").as_str(), MAGIC,
            |bytes| decode(bytes, digest).is_some(),
            |bytes| {
                let (title, author) = decode(bytes, digest).expect("validated title");
                show(title, author);
            },
        )
    }

    pub fn save_title(&mut self, effects: &StatsEffects, digest: &StatsDigest,
        title: &[u8], author: &[u8],
    ) -> StatsSave {
        let mut bytes = [0; BYTES];
        put32(&mut bytes, 0, MAGIC);
        put32(&mut bytes, 4, 1);
        bytes[12..44].copy_from_slice(digest);
        bytes[45] = copy(&mut bytes[TITLE..AUTHOR], title);
        bytes[46] = copy(&mut bytes[AUTHOR..END], author);
        if *digest == [0; 32] || bytes[45] == 0 { return StatsSave::Corrupt; }
        save(effects, self.store, digest_namespace(digest, *b"st").as_str(), MAGIC,
            |bytes| decode(bytes, digest).is_some(), bytes)
    }
}
