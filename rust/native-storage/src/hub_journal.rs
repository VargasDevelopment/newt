// SPDX-License-Identifier: MIT

//! The Hub enrollment journal's SD file, a durable `Backend` for one
//! RecordStore. The journal holds a sealed credential record of up to about
//! 1 KB, more than an SD reading-state record carries, so it has its own file.
//!
//! `<State>/newt-hub.nhj` is 4,096 bytes. Keys `slot0` and `slot1` own three
//! sectors each, at 0 and 1,536; sector 7 is the barrier (see `hub_file`). An
//! all-zero slot reads as missing. A writable open replaces a smaller file,
//! an unfinished creation: a missing or damaged journal means Off. A larger
//! one may be a newer firmware's, so it is unreadable and never written.
use crate::Native;
use crate::reading_state::StateFacts;
use crate::{
    hub_file::{CardFile, FileOpen, SECTOR},
    hub_store::JournalBackend,
};
use newt_core::durable::{Backend, BlobRead, DurableWrite, SLOT_KEYS, StorageOpen};

pub const NAMESPACE: &str = "newt_hub";
pub const FILE_BYTES: usize = 4096;
pub const SLOT_BYTES: usize = 1536;
const _: () = assert!(2 * SLOT_BYTES <= FILE_BYTES - SECTOR);

pub struct HubJournalFile<'n, N: Native> {
    file: CardFile<'n, N>,
    /// The last writable transaction wrote.
    wrote: bool,
}

impl<'n, N: Native> HubJournalFile<'n, N> {
    /// The journal under `state` (firmware: `reading_state::FIRMWARE_STATE`)
    /// on a mounted card. Nothing touches the card until `begin`.
    pub fn new(native: &'n mut N, facts: &'n mut StateFacts, state: &'static str) -> Option<Self> {
        let name = format_args!("newt-hub.nhj");
        let file = CardFile::new(native, facts, state, name, FILE_BYTES)?;
        Some(Self { file, wrote: false })
    }
}

fn slot(key: &str) -> Option<u32> {
    SLOT_KEYS.iter().position(|&k| k == key).map(|i| (i * SLOT_BYTES) as u32)
}

impl<N: Native> Backend for HubJournalFile<'_, N> {
    fn begin(&mut self, namespace: &str, readonly: bool) -> StorageOpen {
        if namespace != NAMESPACE {
            self.file.end();
            return StorageOpen::Failed;
        }
        self.wrote = false;
        match self.file.begin(readonly) {
            // Nothing to judge in it, so make it here, above the frame that
            // holds both slots.
            FileOpen::Ready if self.file.absent() => {
                self.wrote = true;
                if self.file.make(&[0; SECTOR]) { StorageOpen::Opened } else { StorageOpen::Failed }
            }
            FileOpen::Ready => StorageOpen::Opened,
            FileOpen::Missing => StorageOpen::Missing,
            FileOpen::WrongSize => StorageOpen::Damaged,
            FileOpen::Kept | FileOpen::Failed => StorageOpen::Failed,
        }
    }

    fn end(&mut self) {
        self.file.end();
    }

    fn read_blob(&mut self, key: &str, output: &mut [u8]) -> BlobRead {
        let Some(offset) = slot(key) else {
            return BlobRead::Failed;
        };
        if output.len() > SLOT_BYTES || !self.file.read(offset, output) {
            return BlobRead::Failed;
        }
        if output.iter().all(|&b| b == 0) {
            BlobRead::Missing
        } else {
            BlobRead::Present(output.len())
        }
    }

    fn put_bytes(&mut self, _permit: DurableWrite, key: &str, bytes: &[u8]) -> usize {
        let Some(offset) = slot(key) else {
            return 0;
        };
        if bytes.len() > SLOT_BYTES {
            return 0;
        }
        self.wrote = true;
        if !self.file.write(offset, bytes) || !self.file.commit() {
            return 0;
        }
        bytes.len()
    }

    fn readback_durable(&self) -> bool {
        self.file.durable()
    }
}

impl<N: Native> JournalBackend for HubJournalFile<'_, N> {
    fn may_have_changed(&self) -> bool {
        self.wrote
    }
}
