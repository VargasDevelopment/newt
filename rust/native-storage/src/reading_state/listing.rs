// SPDX-License-Identifier: MIT

//! Directory enumeration for reading-state (`nb`) and statistics (`sb`, `ci`, `sm`)
//! namespaces on SD, with bounded entry caps and per-entry cancellation for recovery.
use super::namespace::numbered_namespace;
use super::{ReadingStateRouter, SdReadingState, StateMedium};
use crate::{Directory, Error, Native};
use newt_core::durable::Backend;
use newt_core::reading_stats_store::parse_stats_month_namespace;
use newt_core::stats_service_backend::NamespaceBackend;

/// Hard cap on directory entries walked in one bounded listing so a bloated or
/// malformed folder cannot stall the device indefinitely during recovery.
pub const MAX_LISTING_ENTRIES: usize = 16_384;

enum Listing<T> {
    Opened(T, [u8; 2]),
    Empty,
    Refused,
}

enum Entry {
    Name([u8; 15], u8),
    Skip,
    End,
    Failed,
}

impl<N: Native, M: StateMedium<N>> SdReadingState<'_, N, M> {
    fn open_listing(&mut self, prefix: &str) -> Listing<N::Listing>
    where
        N: Directory,
    {
        self.end();
        let stats = matches!(prefix, "sb" | "ci" | "sm");
        if (!stats && prefix != "nb") || !self.mounted() {
            return Listing::Refused;
        }
        // A pending durability barrier would turn readonly archive opens into
        // ReadWrite barrier writes, which must never touch unsupported or corrupt
        // smYYYYMM.nrs files. Defer archive recovery until the barrier clears.
        if prefix == "sm" && self.facts.sync_failed {
            return Listing::Refused;
        }
        match self
            .io
            .call(|n| n.open_dir(if stats { M::STATS } else { M::STATE }))
        {
            Ok(listing) => Listing::Opened(listing, [prefix.as_bytes()[0], prefix.as_bytes()[1]]),
            Err(Error::Missing) => Listing::Empty,
            Err(_) => {
                self.facts.note(self.io.errno);
                Listing::Refused
            }
        }
    }

    fn next_listed(&mut self, listing: &mut N::Listing, prefix: [u8; 2]) -> Entry
    where
        N: Directory,
    {
        self.io.errno = None;
        let mut entry = [0; 19];
        let stem_len = if prefix == *b"sm" { 8 } else { 15 };
        match self.io.call(|n| n.read_dir(listing, &mut entry)) {
            Err(_) => {
                self.facts.note(self.io.errno);
                Entry::Failed
            }
            Ok(None) => Entry::End,
            // `<prefix><13 hex>.nrs` or `smYYYYMM.nrs`; temps and set-aside files carry other suffixes.
            Ok(Some(length))
                if length == stem_len + 4 && &entry[stem_len..stem_len + 4] == b".nrs" =>
            {
                let mut stem = [0; 15];
                stem[..stem_len].copy_from_slice(&entry[..stem_len]);
                let valid = core::str::from_utf8(&stem[..stem_len]).is_ok_and(|name| {
                    if prefix == *b"sm" {
                        parse_stats_month_namespace(name).is_some()
                    } else {
                        numbered_namespace(name, prefix, 13, true)
                    }
                });
                if valid {
                    Entry::Name(stem, stem_len as u8)
                } else {
                    Entry::Skip
                }
            }
            Ok(Some(_)) => Entry::Skip,
        }
    }

    fn close_listing(&mut self, listing: N::Listing)
    where
        N: Directory,
    {
        let _ = self.io.call(|n| n.close_dir(listing));
    }
}

impl<L: Backend, N: Native + Directory, M: StateMedium<N>> ReadingStateRouter<'_, L, N, M> {
    fn list_namespaces(
        &mut self,
        prefix: &str,
        limit: Option<usize>,
        cancelled: &mut dyn FnMut() -> bool,
        visitor: &mut dyn FnMut(&mut Self, &str) -> bool,
    ) -> bool {
        self.end();
        let (mut listing, prefix) = match self.state.open_listing(prefix) {
            Listing::Opened(listing, prefix) => (listing, prefix),
            Listing::Empty => return true,
            Listing::Refused => return false,
        };
        let mut ok = true;
        let mut entries = 0usize;
        loop {
            let entry = self.state.next_listed(&mut listing, prefix);
            match entry {
                Entry::End => break,
                Entry::Failed => {
                    ok = false;
                    break;
                }
                Entry::Name(_, _) | Entry::Skip => {
                    entries += 1;
                    if cancelled() || limit.is_some_and(|cap| entries > cap) {
                        ok = false;
                        break;
                    }
                    if let Entry::Name(stem, len) = entry {
                        // next_listed admitted only valid ASCII namespace stems.
                        let Ok(name) = core::str::from_utf8(&stem[..usize::from(len)]) else {
                            continue;
                        };
                        if !visitor(self, name) {
                            ok = false;
                            break;
                        }
                    }
                }
            }
        }
        self.state.close_listing(listing);
        ok
    }
}

impl<L: Backend, N: Native + Directory, M: StateMedium<N>> NamespaceBackend
    for ReadingStateRouter<'_, L, N, M>
{
    fn for_each_namespace(
        &mut self,
        prefix: &str,
        visitor: &mut dyn FnMut(&mut Self, &str) -> bool,
    ) -> bool {
        let limit = (prefix == "sm").then_some(MAX_LISTING_ENTRIES);
        self.list_namespaces(prefix, limit, &mut || false, visitor)
    }

    fn for_each_namespace_cancellable(
        &mut self,
        prefix: &str,
        cancelled: &mut dyn FnMut() -> bool,
        visitor: &mut dyn FnMut(&mut Self, &str) -> bool,
    ) -> bool {
        self.list_namespaces(prefix, Some(MAX_LISTING_ENTRIES), cancelled, visitor)
    }
}
