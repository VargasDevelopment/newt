// SPDX-License-Identifier: MIT
//! Read-only v0.14.1 names. The caller still verifies the entire NTCC record.
use super::Operation;
use alloc::vec::Vec;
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
    pub const MAX_ROOT_BYTES: usize = crate::text::PATH_BYTES - (6 + 187 + 4 + 1);

    pub fn new(digest: &'a Digest, sdk: &'a [u8; 20]) -> Self {
        Self { digest, sdk, legacy: Cell::new(false) }
    }
    /// Retry a complete, closed lookup only after a confirmed miss. A stale
    /// short record can still exist after reading on the older firmware.
    pub fn with_legacy<T>(&self, read: impl FnOnce() -> T) -> T {
        self.legacy.set(true);
        let result = read();
        self.legacy.set(false);
        result
    }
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
    // Keep the trusted Meta prefix and replace only the short leaf.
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
            ShortKind::Progress if ShortName::for_progress(self.digest, Form::Canonical) == short => {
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
    // Short and long records can coexist. Only a long backup depends on
    // its long canonical still being absent.
    #[inline(never)]
    pub(super) fn legacy_name_current(&mut self) -> bool {
        self.io_state(|s, state| {
            let path = state.names.as_ref().and_then(|names| names.first()).ok_or(Error::Other)?;
            Ok(match path.strip_suffix(".bak") {
                Some(canonical) => matches!(s.stat(canonical, false), Err(Error::Missing)),
                None => true,
            })
        }).unwrap_or(false)
    }

    #[inline(never)]
    pub(super) fn open_legacy_meta(&mut self, home: &HomeMetadata<'_>) -> Result<i32> {
        let short = ShortName::parse(self.suffix().as_bytes()).ok_or(Error::Missing)?;
        let mut names = Vec::new();
        names.try_reserve_exact(1).map_err(|_| Error::Other)?;
        names.extend_from_slice(core::slice::from_ref(&self.port.state.path));
        let path = &mut names[0];
        home.replace_leaf(path, self.port.route.key_bytes(), short).ok_or(Error::Missing)?;
        let opened = match self.io(|s| s.open(path, Open::ReadNonblock)) {
            Err(Error::Missing) => {
                path.write_str(".bak").map_err(|_| Error::Missing)?;
                self.io(|s| s.open(path, Open::ReadNonblock))
            }
            opened => opened,
        };
        // Keep the logical short key for same_name and the physical path
        // for the descriptor snapshot and every freshness check.
        self.port.state.names = Some(names);
        opened
    }
}
