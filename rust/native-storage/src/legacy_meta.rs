//! Read-only v0.14.1 names. The caller still verifies the entire NTCC record.
use super::Operation;
use crate::{Error, Native, Open, Result, text::Path};
use core::{cell::Cell, fmt::Write};
use newt_core::cache_names::{Digest, identity, namespace::Form, short_name::{ShortKind, ShortName}};
use newt_core::book_semantic_index::{POLICY_VERSION, PRE_PICTURE_POLICY_VERSION};

/// One non-cancellable, closed-book read. No fallback state survives this loan.
pub struct HomeMetadata<'a> {
    pub digest: &'a Digest,
    sdk: &'a [u8; 20],
    legacy: Cell<bool>,
}

impl<'a> HomeMetadata<'a> {
    pub fn new(digest: &'a Digest, sdk: &'a [u8; 20]) -> Self {
        Self { digest, sdk, legacy: Cell::new(false) }
    }
    pub fn allow_legacy(&self) { self.legacy.set(true); }
}

impl crate::Authority for HomeMetadata<'_> {
    fn cancelled(&self) -> bool { false }
    fn legacy_metadata(&self) -> Option<&HomeMetadata<'_>> {
        self.legacy.get().then_some(self)
    }
}

fn hex(dst: &mut [u8], bytes: &[u8]) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for (pair, &byte) in dst.chunks_exact_mut(2).zip(bytes) {
        pair[0] = HEX[usize::from(byte >> 4)];
        pair[1] = HEX[usize::from(byte & 15)];
    }
}

fn base32hex(dst: &mut [u8; identity::DIGEST_KEY_BYTES], digest: &Digest) {
    const ALPHABET: &[u8; 32] = b"0123456789abcdefghijklmnopqrstuv";
    let (mut value, mut bits, mut at) = (0u32, 0u32, 0usize);
    for &byte in digest {
        value = (value << 8) | u32::from(byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            dst[at] = ALPHABET[((value >> bits) & 31) as usize];
            at += 1;
        }
    }
    dst[at] = ALPHABET[((value << (5 - bits)) & 31) as usize];
}

impl HomeMetadata<'_> {
    // Reuse the missed backup's path allocation, including its trusted Meta prefix.
    #[inline(never)]
    fn replace_leaf(&self, path: &mut Path, route: &Digest, short: ShortName) -> Option<()> {
        let start = path.len().checked_sub(12)?;
        let leaf = path.bytes_mut().get_mut(start..)?;
        let (prefix, tail) = leaf.split_at_mut_checked(64)?;
        hex(prefix, route);
        match short.kind() {
            ShortKind::Identity => {
                let slot = (0..identity::SLOTS).find(|&slot|
                    ShortName::for_identity(self.digest, slot, Form::Canonical) == Some(short))?;
                let tail = tail.first_chunk_mut::<62>()?;
                tail[..4].copy_from_slice(&[b'-', b'c', b'0' + slot as u8, b'-']);
                base32hex(tail[4..].first_chunk_mut()?, self.digest);
                tail[56..].copy_from_slice(b".ntci\0");
            }
            ShortKind::Semantic => {
                let policy = [POLICY_VERSION, PRE_PICTURE_POLICY_VERSION].into_iter().find(|&policy|
                    ShortName::for_semantic(self.digest, self.sdk, policy, Form::Canonical) == short)?;
                let tail = tail.first_chunk_mut::<124>()?;
                tail[..4].copy_from_slice(b"-sm-");
                hex(&mut tail[4..68], self.digest);
                tail[68] = b'-';
                hex(&mut tail[69..109], self.sdk);
                tail[109] = b'-';
                hex(&mut tail[110..118], &policy.to_be_bytes());
                tail[118..].copy_from_slice(b".ntsm\0");
            }
            ShortKind::Progress => {
                let tail = tail.first_chunk_mut::<74>()?;
                tail[..4].copy_from_slice(b"-pe-");
                hex(&mut tail[4..68], self.digest);
                tail[68..].copy_from_slice(b".ntpe\0");
            }
            _ => return None,
        }
        Some(())
    }
}

impl<S: Native> Operation<'_, '_, S> {
    #[inline(never)]
    pub(super) fn open_legacy_meta(&mut self, path: &mut Path) -> Result<i32> {
        let home = self.port.route.cancel().legacy_metadata().ok_or(Error::Missing)?;
        let short = ShortName::parse(self.suffix().as_bytes()).ok_or(Error::Other)?;
        home.replace_leaf(path, self.port.route.key_bytes(), short).ok_or(Error::Other)?;
        match self.io(|s| s.open(path, Open::ReadNonblock)) {
            Err(Error::Missing) => {
                path.write_str(".bak").map_err(|_| Error::Other)?;
                self.io(|s| s.open(path, Open::ReadNonblock))
            }
            opened => opened,
        }
    }
}
